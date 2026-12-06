//! Post-recording Preview modal window (`RecordingPreviewView`).
//!
//! Opens automatically when the user stops a screen recording, plays back the
//! recorded MP4 or GIF cleanly inside GPUI, and lets the user decide whether to
//! **Save to Disk** (`⌘S`), **Copy to Clipboard** (`⌘C`), **Open in Player**, or
//! **Discard** (`Esc`).

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use captr_core::recording::{
    RecordingFormat, default_recording_filename, format_recording_duration,
};
use captr_core::settings::ResolvedLanguage;
use captr_platform::{PlatformServices, load_recording_preview_stream, open_file_in_default_app};
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    App, AppContext, AsyncApp, Bounds, Context, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit,
    ParentElement, Pixels, Render, RenderImage, StatefulInteractiveElement, Styled, StyledImage,
    TitlebarOptions, Window, WindowBounds, WindowOptions, canvas as gpui_canvas, div, img, point,
    px, rgba, size, svg,
};

use crate::i18n::strings;
use crate::overlay::canvas::build_render_image;
use crate::settings::{SharedSettings, apply_theme_preference};
use crate::tokens::SurfaceTheme;

const PREVIEW_W: f32 = 660.0;
const PREVIEW_H: f32 = 500.0;

struct DecodedFrame {
    image: Arc<RenderImage>,
    delay_ms: u64,
}

/// Interactive post-recording preview & export decision window.
pub struct RecordingPreviewView {
    temp_path: PathBuf,
    format: RecordingFormat,
    duration_secs: u64,
    file_size_bytes: u64,
    services: PlatformServices,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    focus_handle: FocusHandle,
    frames: Vec<DecodedFrame>,
    loading: bool,
    playing: bool,
    current_frame: usize,
    alive: Arc<AtomicBool>,
    /// Live painted bounds of the playback progress track for click scrubbing.
    track_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Set to `true` once saved or copied so `Drop` preserves the file.
    keep_temp_file: bool,
    status_note: Option<String>,
}

impl Drop for RecordingPreviewView {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        if !self.keep_temp_file {
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

impl RecordingPreviewView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        temp_path: PathBuf,
        format: RecordingFormat,
        duration_secs: u64,
        services: PlatformServices,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let file_size_bytes = std::fs::metadata(&temp_path).map_or(0, |m| m.len());
        let alive = Arc::new(AtomicBool::new(true));

        let view = Self {
            temp_path: temp_path.clone(),
            format,
            duration_secs,
            file_size_bytes,
            services,
            settings,
            lang,
            focus_handle,
            frames: Vec::new(),
            loading: true,
            playing: true,
            current_frame: 0,
            alive: Arc::clone(&alive),
            track_bounds: Rc::new(Cell::new(Bounds::default())),
            keep_temp_file: false,
            status_note: None,
        };

        // Stream decoded preview frames off the main thread so Frame 0 appears
        // immediately (< 100ms) while remaining frames arrive asynchronously.
        let (frame_tx, frame_rx) = async_channel::bounded::<DecodedFrame>(8);
        let alive_decode = Arc::clone(&alive);
        let path_bg = temp_path;
        cx.background_executor()
            .spawn(async move {
                let res = load_recording_preview_stream(&path_bg, 960, 48, |f| {
                    if !alive_decode.load(Ordering::Relaxed) {
                        return false;
                    }
                    let img = build_render_image(&f.rgba, f.size);
                    frame_tx
                        .send_blocking(DecodedFrame {
                            image: img,
                            delay_ms: f.delay_ms,
                        })
                        .is_ok()
                });
                if let Err(err) = res {
                    tracing::warn!(error = %err, "recording preview stream ended with error");
                }
            })
            .detach();

        cx.spawn(async move |weak, cx| {
            while let Ok(frame) = frame_rx.recv().await {
                let ok = weak
                    .update(cx, |preview, cx| {
                        let was_empty = preview.frames.is_empty();
                        preview.loading = false;
                        preview.frames.push(frame);
                        if was_empty {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
            let _ = weak.update(cx, |preview, cx| {
                if preview.loading {
                    preview.loading = false;
                    cx.notify();
                }
            });
        })
        .detach();

        // Smooth looping playback timer driven by each frame's actual delay.
        let alive_play = Arc::clone(&alive);
        cx.spawn(async move |weak, cx| {
            while alive_play.load(Ordering::Relaxed) {
                let (playing, delay_ms, count) = weak
                    .read_with(cx, |p, _| {
                        let d = p
                            .frames
                            .get(p.current_frame)
                            .map_or(100, |f| f.delay_ms)
                            .clamp(40, 500);
                        (p.playing, d, p.frames.len())
                    })
                    .unwrap_or((false, 120, 0));

                cx.background_executor()
                    .timer(Duration::from_millis(if playing && count > 1 {
                        delay_ms
                    } else {
                        120
                    }))
                    .await;

                if !alive_play.load(Ordering::Relaxed) {
                    break;
                }

                let ok = weak
                    .update(cx, |p, cx| {
                        if p.playing && p.frames.len() > 1 {
                            p.current_frame = (p.current_frame + 1) % p.frames.len();
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();

        view
    }

    fn evict_gpu_frames_and_close(&mut self, window: &mut Window) {
        self.alive.store(false, Ordering::SeqCst);
        for frame in self.frames.drain(..) {
            let _ = window.drop_image(frame.image);
        }
        window.remove_window();
    }

    fn scrub_to_x(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if self.frames.len() <= 1 {
            return;
        }
        let bounds = self.track_bounds.get();
        let width = f32::from(bounds.size.width);
        if width <= 1.0 {
            return;
        }
        let rel =
            ((f32::from(event.position.x) - f32::from(bounds.origin.x)) / width).clamp(0.0, 1.0);
        let idx =
            ((rel * (self.frames.len() - 1) as f32).round() as usize).min(self.frames.len() - 1);
        self.current_frame = idx;
        cx.notify();
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.playing = !self.playing;
        cx.notify();
    }

    fn copy_to_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.services.clipboard.write_file_url(&self.temp_path) {
            Ok(()) => {
                // Keep temp file alive on disk so pasted file URLs remain valid.
                self.keep_temp_file = true;
                self.evict_gpu_frames_and_close(window);
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to copy recording to clipboard");
                self.status_note = Some(err.to_string());
                cx.notify();
            }
        }
    }

    fn save_to_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let save_dir = self.settings.save_directory();
        let _ = std::fs::create_dir_all(&save_dir);
        let dest = save_dir.join(default_recording_filename(self.format, ts));

        let moved = std::fs::rename(&self.temp_path, &dest).or_else(|_| {
            std::fs::copy(&self.temp_path, &dest)?;
            let _ = std::fs::remove_file(&self.temp_path);
            Ok::<_, std::io::Error>(())
        });

        match moved {
            Ok(()) => {
                tracing::info!(path = %dest.display(), "saved screen recording to disk");
                self.keep_temp_file = true;
                self.evict_gpu_frames_and_close(window);
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to save recording to disk");
                self.status_note = Some(err.to_string());
                cx.notify();
            }
        }
    }

    fn discard_and_close(&mut self, window: &mut Window) {
        self.keep_temp_file = false;
        self.evict_gpu_frames_and_close(window);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        match key {
            "escape" => self.discard_and_close(window),
            "space" => self.toggle_play(cx),
            "c" if cmd => self.copy_to_clipboard(window, cx),
            "s" if cmd => self.save_to_disk(window, cx),
            "enter" => self.save_to_disk(window, cx),
            _ => {}
        }
    }
}

impl Focusable for RecordingPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RecordingPreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = strings(self.lang);
        let is_dark = cx.theme().is_dark();
        let theme = SurfaceTheme::from_is_dark(is_dark);

        let window_bg = if is_dark { 0x141416FF } else { 0xFAFAFAFF };
        let bar_bg = if is_dark { 0x18181BFF } else { 0xF4F4F5FF };
        let stage_bg = if is_dark { 0x0B0B0DFF } else { 0xE4E4E7FF };
        let divider = if is_dark { 0xFFFFFF12 } else { 0x18181B14 };
        let subtle_border = if is_dark { 0xFFFFFF1A } else { 0x18181B1C };
        let btn_bg = if is_dark { 0xFFFFFF14 } else { 0x18181B0D };
        let btn_hover = if is_dark { 0xFFFFFF22 } else { 0x18181B18 };
        let badge_bg = if is_dark { 0xFFFFFF10 } else { 0x18181B0B };

        let size_label = format_file_size(self.file_size_bytes);
        let duration_label = format_recording_duration(self.duration_secs);
        let progress_ratio = if self.frames.len() > 1 {
            (self.current_frame as f32) / ((self.frames.len() - 1) as f32)
        } else {
            1.0
        };

        // 1. Native macOS unified titlebar header (traffic lights left, centered title, metadata & player right).
        let header = div()
            .flex_shrink_0()
            .w_full()
            .h(px(40.0))
            .px(px(14.0))
            .bg(rgba(bar_bg))
            .border_b_1()
            .border_color(rgba(divider))
            .flex()
            .items_center()
            .justify_between()
            .child(div().w(px(140.0)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgba(theme.ink_primary))
                            .child(t.rec_preview_title),
                    )
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(5.0))
                            .bg(rgba(badge_bg))
                            .border_1()
                            .border_color(rgba(divider))
                            .text_size(px(10.5))
                            .text_color(rgba(theme.ink_muted))
                            .child(format!(
                                "{} · {} · {}",
                                self.format.label(),
                                duration_label,
                                size_label
                            )),
                    ),
            )
            .child(
                div().w(px(140.0)).flex().justify_end().child(
                    div()
                        .id("rec-preview-open-player")
                        .px(px(9.0))
                        .h(px(24.0))
                        .rounded(px(6.0))
                        .bg(rgba(btn_bg))
                        .border_1()
                        .border_color(rgba(subtle_border))
                        .hover(move |s| s.bg(rgba(btn_hover)))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .text_color(rgba(theme.ink_primary))
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, _| {
                            let _ = open_file_in_default_app(&this.temp_path);
                        }))
                        .child(t.rec_open_player),
                ),
            );

        // 2. Centered video/GIF preview stage.
        let stage = if let Some(frame) = self.frames.get(self.current_frame) {
            div()
                .flex_1()
                .w_full()
                .min_h_0()
                .rounded(px(10.0))
                .overflow_hidden()
                .bg(rgba(stage_bg))
                .border_1()
                .border_color(rgba(subtle_border))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(Arc::clone(&frame.image))
                        .w_full()
                        .h_full()
                        .object_fit(ObjectFit::Contain),
                )
        } else {
            let msg = if self.loading {
                t.rec_preview_loading
            } else {
                t.rec_preview_ready
            };
            div()
                .flex_1()
                .w_full()
                .min_h_0()
                .rounded(px(10.0))
                .bg(rgba(stage_bg))
                .border_1()
                .border_color(rgba(subtle_border))
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgba(theme.ink_muted))
                .child(msg)
        };

        // 3. Compact playback control bar beneath the video stage.
        let playback_row = div()
            .flex_shrink_0()
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(8.0))
            .bg(rgba(bar_bg))
            .border_1()
            .border_color(rgba(divider))
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .id("rec-preview-play-toggle")
                    .px(px(10.0))
                    .h(px(24.0))
                    .rounded(px(6.0))
                    .bg(rgba(btn_bg))
                    .border_1()
                    .border_color(rgba(subtle_border))
                    .hover(move |s| s.bg(rgba(btn_hover)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .text_color(rgba(theme.ink_primary))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx)))
                    .child(if self.playing {
                        t.rec_pause
                    } else {
                        t.rec_play
                    }),
            )
            .child({
                let track_bounds_cell = Rc::clone(&self.track_bounds);
                div()
                    .id("rec-preview-scrubber")
                    .relative()
                    .flex_1()
                    .h(px(16.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event, _, cx| this.scrub_to_x(event, cx)),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(5.0))
                            .rounded_full()
                            .bg(rgba(subtle_border))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui_kit::relative(progress_ratio.clamp(0.0, 1.0)))
                                    .rounded_full()
                                    .bg(rgba(theme.cta_bg)),
                            ),
                    )
                    .child(
                        gpui_canvas(
                            |_, _, _| (),
                            move |bounds, _, _, _| {
                                track_bounds_cell.set(bounds);
                            },
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
            })
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgba(theme.ink_muted))
                    .whitespace_nowrap()
                    .child(duration_label),
            );

        // 4. Native action footer (Discard left, Copy + Save right with shortcut hints).
        let mut footer = div()
            .flex_shrink_0()
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .bg(rgba(bar_bg))
            .border_t_1()
            .border_color(rgba(divider))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("rec-preview-discard")
                    .h(px(30.0))
                    .px(px(12.0))
                    .rounded(px(7.0))
                    .bg(rgba(btn_bg))
                    .border_1()
                    .border_color(rgba(subtle_border))
                    .hover(move |s| s.bg(rgba(btn_hover)))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_xs()
                    .text_color(rgba(theme.ink_muted))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, _| {
                        this.discard_and_close(window);
                    }))
                    .child(
                        svg()
                            .path("icons/x.svg")
                            .size(px(12.0))
                            .text_color(rgba(theme.ink_muted)),
                    )
                    .child(format!("{} (Esc)", t.rec_discard)),
            );

        if let Some(note) = &self.status_note {
            footer = footer.child(
                div()
                    .text_xs()
                    .text_color(rgba(0xF59E0BFF))
                    .child(note.clone()),
            );
        }

        footer = footer.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("rec-preview-copy")
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(7.0))
                        .bg(rgba(btn_bg))
                        .border_1()
                        .border_color(rgba(subtle_border))
                        .hover(move |s| s.bg(rgba(btn_hover)))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_xs()
                        .text_color(rgba(theme.ink_primary))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.copy_to_clipboard(window, cx);
                        }))
                        .child(
                            svg()
                                .path("icons/copy.svg")
                                .size(px(13.0))
                                .text_color(rgba(theme.ink_primary)),
                        )
                        .child(format!("{} (⌘C)", t.rec_copy_file)),
                )
                .child(
                    div()
                        .id("rec-preview-save")
                        .h(px(30.0))
                        .px(px(14.0))
                        .rounded(px(7.0))
                        .bg(rgba(theme.cta_bg))
                        .hover(move |s| s.bg(rgba(theme.cta_hover_bg)))
                        .active(move |s| s.bg(rgba(theme.cta_press_bg)))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgba(theme.cta_ink))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_to_disk(window, cx);
                        }))
                        .child(
                            svg()
                                .path("icons/download.svg")
                                .size(px(13.0))
                                .text_color(rgba(theme.cta_ink)),
                        )
                        .child(format!("{} (⌘S)", t.rec_save_local)),
                ),
        );

        div()
            .id("captr-recording-preview")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .bg(rgba(window_bg))
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(stage)
                    .child(playback_row),
            )
            .child(footer)
    }
}

fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Opens the centered post-recording Preview modal window.
pub fn open_recording_preview(
    temp_path: PathBuf,
    format: RecordingFormat,
    duration_secs: u64,
    services: PlatformServices,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    cx: &mut AsyncApp,
) {
    let t = strings(lang);
    cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(PREVIEW_W), px(PREVIEW_H)),
                cx,
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some(t.rec_preview_title.into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.0), px(12.0))),
            }),
            focus: true,
            show: true,
            is_resizable: true,
            is_minimizable: true,
            ..WindowOptions::default()
        };
        let _ = cx.open_window(options, |window, cx| {
            apply_theme_preference(settings.get().theme, Some(window), cx);
            cx.new(|cx| {
                RecordingPreviewView::new(
                    temp_path,
                    format,
                    duration_secs,
                    services,
                    settings,
                    lang,
                    window,
                    cx,
                )
            })
        });
    });
}
