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
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::coords::LogicalRect;
use captr_core::recording::{
    RecordingFormat, TrimRange, default_recording_filename, format_recording_duration,
    format_trim_time_ms,
};
use captr_core::settings::ResolvedLanguage;
use captr_platform::{
    NativeVideoPlayer, PlatformServices, attach_native_video_player, load_recording_preview_stream,
    open_file_in_default_app, trim_recording,
};
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    App, AppContext, AsyncApp, Bounds, Context, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, ParentElement, Pixels, Render, RenderImage,
    StatefulInteractiveElement, Styled, StyledImage, TitlebarOptions, Window, WindowBounds,
    WindowOptions, canvas as gpui_canvas, div, img, point, px, rgba, size, svg,
};
use raw_window_handle::HasWindowHandle;

use crate::i18n::strings;
use crate::overlay::canvas::build_render_image_bounded;
use crate::settings::{SharedSettings, apply_theme_preference};
use crate::tokens::SurfaceTheme;

const PREVIEW_W: f32 = 660.0;
const PREVIEW_H: f32 = 500.0;
/// Maximum GIF frames decoded into the preview buffer (up to ~40–60s at 10–15fps).
const MAX_GIF_PREVIEW_FRAMES: usize = 600;
/// Maximum preview texture edge for GIF frames (matches Retina 660×500pt stage).
const MAX_GIF_PREVIEW_DIM: u32 = 960;
/// Hard decoded pixel-buffer memory budget for long GIF previews (128 MiB).
const MAX_GIF_PREVIEW_BYTES: usize = 128 * 1024 * 1024;
/// Cooldown after a trim-loop `AVPlayer::seekToTime` so 33ms polling never
/// interrupts an in-flight zero-tolerance async seek on 4K/HEVC clips.
const LOOP_SEEK_COOLDOWN: Duration = Duration::from_millis(150);

struct DecodedFrame {
    image: Arc<RenderImage>,
    delay_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrimDragTarget {
    Start,
    End,
    Scrub,
}

/// Interactive post-recording preview & export decision window.
pub struct RecordingPreviewView {
    temp_path: PathBuf,
    format: RecordingFormat,
    duration_secs: u64,
    total_ms: u64,
    trim: TrimRange,
    drag_target: Option<TrimDragTarget>,
    exporting: bool,
    file_size_bytes: u64,
    services: PlatformServices,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    focus_handle: FocusHandle,
    frames: Vec<DecodedFrame>,
    /// Native hardware-accelerated video player (`AVPlayerLayer` on macOS) used
    /// for MP4 playback (60fps, audio, zero GPU atlas uploads).
    native_player: Option<Rc<Box<dyn NativeVideoPlayer>>>,
    /// Current playback timestamp (ms) when driven by `native_player`.
    native_pos_ms: u64,
    loading: bool,
    decoding_done: bool,
    playing: bool,
    current_frame: usize,
    alive: Arc<AtomicBool>,
    /// Live painted bounds of the playback progress track for click scrubbing
    /// and trim handle dragging.
    track_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Set to `true` once saved or copied so `Drop` preserves the file.
    keep_temp_file: bool,
    status_note: Option<String>,
}

impl Drop for RecordingPreviewView {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(player) = self.native_player.take() {
            player.detach();
        }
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
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak_close.update(cx, |preview, _| preview.evict_gpu_frames(window));
            true
        });
        let file_size_bytes = std::fs::metadata(&temp_path).map_or(0, |m| m.len());
        let alive = Arc::new(AtomicBool::new(true));

        // Plan A for MP4: attach native hardware-accelerated `AVPlayerLayer`
        // (60fps + system/mic audio + zero GPU atlas uploads).
        let native_player = if format == RecordingFormat::Mp4 {
            HasWindowHandle::window_handle(window)
                .ok()
                .and_then(|h| {
                    let initial = LogicalRect::new(14.0, 52.0, f64::from(PREVIEW_W) - 28.0, 320.0);
                    match attach_native_video_player(h.as_raw(), &temp_path, initial) {
                        Ok(player) => Some(Rc::new(player)),
                        Err(err) => {
                            tracing::warn!(error = %err, "native MP4 player unavailable, falling back to frame stream");
                            None
                        }
                    }
                })
        } else {
            None
        };

        let total_ms = native_player.as_ref().map_or_else(
            || duration_secs.max(1) * 1_000,
            |p| p.duration_ms().max(200),
        );
        let effective_duration_secs = (total_ms / 1_000).max(1);
        let has_native = native_player.is_some();

        let view = Self {
            temp_path: temp_path.clone(),
            format,
            duration_secs: effective_duration_secs,
            total_ms,
            trim: TrimRange::full(total_ms),
            drag_target: None,
            exporting: false,
            file_size_bytes,
            services,
            settings,
            lang,
            focus_handle,
            frames: Vec::new(),
            native_player,
            native_pos_ms: 0,
            loading: !has_native,
            decoding_done: has_native,
            playing: true,
            current_frame: 0,
            alive: Arc::clone(&alive),
            track_bounds: Rc::new(Cell::new(Bounds::default())),
            keep_temp_file: false,
            status_note: None,
        };

        if has_native {
            // 30Hz lightweight UI sync loop: updates scrubber playhead and
            // loops seamlessly within `[trim.start_ms, trim.end_ms]`.
            let alive_sync = Arc::clone(&alive);
            cx.spawn(async move |weak, cx| {
                let mut last_loop_seek: Option<Instant> = None;
                while alive_sync.load(Ordering::Relaxed) {
                    cx.background_executor()
                        .timer(Duration::from_millis(33))
                        .await;
                    if !alive_sync.load(Ordering::Relaxed) {
                        break;
                    }
                    let ok = weak
                        .update(cx, |p, cx| {
                            let Some(player) = p.native_player.as_ref() else {
                                return;
                            };
                            let mut pos = player.current_time_ms();
                            if p.playing && p.drag_target.is_none() {
                                let end_bound = p.trim.end_ms.saturating_sub(25);
                                let cooling_down = last_loop_seek
                                    .is_some_and(|t| t.elapsed() < LOOP_SEEK_COOLDOWN);
                                if pos >= end_bound || pos + 60 < p.trim.start_ms {
                                    if !cooling_down {
                                        player.seek_ms(p.trim.start_ms);
                                        player.play();
                                        last_loop_seek = Some(Instant::now());
                                    }
                                    pos = p.trim.start_ms;
                                }
                            }
                            if p.native_pos_ms != pos {
                                p.native_pos_ms = pos;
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
            return view;
        }

        // Plan B (GIF + non-macOS fallback): stream full-length decoded frames
        // off the main thread without the old 48-frame truncation, capped by a
        // 128 MiB decoded pixel budget so 30–40s 1600px GIFs never blow RAM.
        let (frame_tx, frame_rx) = async_channel::bounded::<DecodedFrame>(12);
        let (dur_tx, dur_rx) = async_channel::bounded::<u64>(1);
        let alive_decode = Arc::clone(&alive);
        let path_bg = temp_path;
        cx.background_executor()
            .spawn(async move {
                let mut decoded_bytes = 0_usize;
                let mut sent_frames = 0_usize;
                let res = load_recording_preview_stream(
                    &path_bg,
                    MAX_GIF_PREVIEW_DIM,
                    MAX_GIF_PREVIEW_FRAMES,
                    |f| {
                        if !alive_decode.load(Ordering::Relaxed) {
                            return false;
                        }
                        let img = build_render_image_bounded(&f.rgba, f.size, MAX_GIF_PREVIEW_DIM);
                        let frame_bytes = img.as_bytes(0).map_or(0, <[u8]>::len);
                        if sent_frames > 0
                            && decoded_bytes.saturating_add(frame_bytes) > MAX_GIF_PREVIEW_BYTES
                        {
                            return false;
                        }
                        decoded_bytes = decoded_bytes.saturating_add(frame_bytes);
                        sent_frames += 1;
                        frame_tx
                            .send_blocking(DecodedFrame {
                                image: img,
                                delay_ms: f.delay_ms,
                            })
                            .is_ok()
                    },
                );
                match res {
                    Ok(actual_ms) if actual_ms > 0 => {
                        let _ = dur_tx.try_send(actual_ms);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(error = %err, "recording preview stream ended with error");
                    }
                }
            })
            .detach();

        cx.spawn(async move |weak, cx| {
            while let Ok(frame) = frame_rx.recv().await {
                let keep_going = weak
                    .update(cx, |preview, cx| {
                        if !preview.alive.load(Ordering::Relaxed) {
                            return false;
                        }
                        let was_empty = preview.frames.is_empty();
                        preview.loading = false;
                        preview.frames.push(frame);
                        if was_empty {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
            let actual_ms = dur_rx.recv().await.ok();
            let _ = weak.update(cx, |preview, cx| {
                preview.decoding_done = true;
                if let Some(ms) = actual_ms {
                    let was_trimmed = preview.trim.is_trimmed(preview.total_ms);
                    preview.total_ms = ms;
                    preview.duration_secs = (ms / 1_000).max(1);
                    if !was_trimmed {
                        preview.trim = TrimRange::full(ms);
                    } else {
                        preview.trim.end_ms = preview.trim.end_ms.min(ms);
                        preview.trim.set_start_ms(preview.trim.start_ms, ms);
                    }
                    cx.notify();
                }
                if preview.loading {
                    preview.loading = false;
                    cx.notify();
                }
            });
        })
        .detach();

        // Smooth looping playback timer driven by each frame's true delay.
        // While streaming is still in progress (`!decoding_done`), hold at the
        // latest decoded frame instead of snapping back to frame 0 mid-load.
        let alive_play = Arc::clone(&alive);
        cx.spawn(async move |weak, cx| {
            while alive_play.load(Ordering::Relaxed) {
                let (playing, delay_ms, count) = weak
                    .read_with(cx, |p, _| {
                        let d = p
                            .frames
                            .get(p.current_frame)
                            .map_or(80, |f| f.delay_ms)
                            .clamp(20, 2_000);
                        (p.playing, d, p.frames.len())
                    })
                    .unwrap_or((false, 80, 0));

                cx.background_executor()
                    .timer(Duration::from_millis(if playing && count > 1 {
                        delay_ms
                    } else {
                        80
                    }))
                    .await;

                if !alive_play.load(Ordering::Relaxed) {
                    break;
                }

                let ok = weak
                    .update(cx, |p, cx| {
                        if p.playing && p.frames.len() > 1 {
                            let (lo, hi) = p.trim_frame_bounds();
                            let next = p.current_frame + 1;
                            if next <= hi {
                                p.current_frame = next.max(lo);
                                cx.notify();
                            } else if p.decoding_done {
                                p.current_frame = lo;
                                cx.notify();
                            }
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

    fn evict_gpu_frames(&mut self, window: &mut Window) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(player) = self.native_player.take() {
            player.detach();
        }
        for frame in self.frames.drain(..) {
            let _ = window.drop_image(frame.image);
        }
    }

    fn evict_gpu_frames_and_close(&mut self, window: &mut Window) {
        self.evict_gpu_frames(window);
        window.remove_window();
    }

    fn trim_frame_bounds(&self) -> (usize, usize) {
        let len = self.frames.len();
        if len <= 1 || self.total_ms == 0 {
            return (0, len.saturating_sub(1));
        }
        let max_idx = len - 1;
        let start_f =
            ((self.trim.start_ms as f64 / self.total_ms as f64) * max_idx as f64).floor() as usize;
        let end_f =
            ((self.trim.end_ms as f64 / self.total_ms as f64) * max_idx as f64).ceil() as usize;
        let lo = start_f.min(max_idx);
        let hi = end_f.clamp(lo, max_idx);
        (lo, hi)
    }

    fn ratio_for_x(&self, x: Pixels) -> Option<(f32, f32)> {
        let bounds = self.track_bounds.get();
        let width = f32::from(bounds.size.width);
        if width <= 1.0 {
            return None;
        }
        let rel = ((f32::from(x) - f32::from(bounds.origin.x)) / width).clamp(0.0, 1.0);
        Some((rel, width))
    }

    fn apply_track_ratio(&mut self, target: TrimDragTarget, rel: f32, cx: &mut Context<Self>) {
        let ms = ((f64::from(rel) * self.total_ms as f64).round() as u64).min(self.total_ms);
        match target {
            TrimDragTarget::Start => {
                self.trim.set_start_ms(ms, self.total_ms);
                if let Some(player) = self.native_player.as_ref() {
                    self.native_pos_ms = self.trim.start_ms;
                    player.seek_ms(self.trim.start_ms);
                } else {
                    let (lo, _) = self.trim_frame_bounds();
                    self.current_frame = lo;
                }
            }
            TrimDragTarget::End => {
                self.trim.set_end_ms(ms, self.total_ms);
                if let Some(player) = self.native_player.as_ref() {
                    self.native_pos_ms = self.trim.end_ms;
                    player.seek_ms(self.trim.end_ms);
                } else {
                    let (_, hi) = self.trim_frame_bounds();
                    self.current_frame = hi;
                }
            }
            TrimDragTarget::Scrub => {
                if let Some(player) = self.native_player.as_ref() {
                    let clamped = ms.clamp(self.trim.start_ms, self.trim.end_ms);
                    self.native_pos_ms = clamped;
                    player.seek_ms(clamped);
                } else if self.frames.len() > 1 {
                    let (lo, hi) = self.trim_frame_bounds();
                    let idx =
                        ((rel * (self.frames.len() - 1) as f32).round() as usize).clamp(lo, hi);
                    self.current_frame = idx;
                }
            }
        }
        cx.notify();
    }

    fn on_track_mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some((rel, width)) = self.ratio_for_x(event.position.x) else {
            return;
        };
        let start_rel = (self.trim.start_ms as f32) / (self.total_ms.max(1) as f32);
        let end_rel = (self.trim.end_ms as f32) / (self.total_ms.max(1) as f32);
        let dist_start = (rel - start_rel).abs() * width;
        let dist_end = (rel - end_rel).abs() * width;

        let target = if dist_start <= 12.0 && dist_start <= dist_end {
            TrimDragTarget::Start
        } else if dist_end <= 12.0 {
            TrimDragTarget::End
        } else {
            TrimDragTarget::Scrub
        };
        self.drag_target = Some(target);
        if matches!(target, TrimDragTarget::Start | TrimDragTarget::End) {
            self.playing = false;
            if let Some(player) = self.native_player.as_ref() {
                player.pause();
            }
        }
        self.apply_track_ratio(target, rel, cx);
    }

    fn on_root_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(target) = self.drag_target else {
            return;
        };
        if let Some((rel, _)) = self.ratio_for_x(event.position.x) {
            self.apply_track_ratio(target, rel, cx);
        }
    }

    fn on_root_mouse_up(&mut self, _event: &MouseUpEvent, _cx: &mut Context<Self>) {
        self.drag_target = None;
    }

    fn reset_trim(&mut self, cx: &mut Context<Self>) {
        self.trim = TrimRange::full(self.total_ms);
        self.current_frame = 0;
        self.native_pos_ms = 0;
        if let Some(player) = self.native_player.as_ref() {
            player.seek_ms(0);
        }
        cx.notify();
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.playing = !self.playing;
        if let Some(player) = self.native_player.as_ref() {
            if self.playing {
                if self.native_pos_ms >= self.trim.end_ms.saturating_sub(25)
                    || self.native_pos_ms < self.trim.start_ms
                {
                    player.seek_ms(self.trim.start_ms);
                    self.native_pos_ms = self.trim.start_ms;
                }
                player.play();
            } else {
                player.pause();
            }
        }
        cx.notify();
    }

    fn copy_to_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        if !self.trim.is_trimmed(self.total_ms) {
            match self.services.clipboard.write_file_url(&self.temp_path) {
                Ok(()) => {
                    self.keep_temp_file = true;
                    self.evict_gpu_frames_and_close(window);
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to copy recording to clipboard");
                    self.status_note = Some(err.to_string());
                    cx.notify();
                }
            }
            return;
        }

        self.exporting = true;
        self.status_note = Some(strings(self.lang).rec_trimming.to_string());
        cx.notify();

        let src = self.temp_path.clone();
        let format = self.format;
        let trim = self.trim;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let trimmed_path =
            std::env::temp_dir().join(format!("captr-trimmed-{ts}.{}", format.extension()));
        let clipboard = Arc::clone(&self.services.clipboard);
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let trimmed_bg = trimmed_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    trim_recording(&src, &trimmed_bg, format, trim.start_ms, trim.end_ms)
                })
                .await;
            match res {
                Ok(()) => {
                    let clip_res = clipboard.write_file_url(&trimmed_path);
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.exporting = false;
                            match clip_res {
                                Ok(()) => {
                                    view.evict_gpu_frames_and_close(win);
                                }
                                Err(err) => {
                                    view.status_note = Some(err.to_string());
                                    cx.notify();
                                }
                            }
                        });
                    });
                }
                Err(err) => {
                    let _ = weak.update(cx, |view, cx| {
                        view.exporting = false;
                        view.status_note = Some(err.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn save_to_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let save_dir = self.settings.save_directory();
        if let Err(err) = std::fs::create_dir_all(&save_dir) {
            tracing::error!(error = %err, dir = %save_dir.display(), "failed to create save directory");
            self.status_note = Some(err.to_string());
            cx.notify();
            return;
        }
        let dest = save_dir.join(default_recording_filename(self.format, ts));

        if !self.trim.is_trimmed(self.total_ms) {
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
            return;
        }

        self.exporting = true;
        self.status_note = Some(strings(self.lang).rec_trimming.to_string());
        cx.notify();

        let src = self.temp_path.clone();
        let format = self.format;
        let trim = self.trim;
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let dest_bg = dest.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    trim_recording(&src, &dest_bg, format, trim.start_ms, trim.end_ms)
                })
                .await;
            match res {
                Ok(()) => {
                    tracing::info!(path = %dest.display(), "saved trimmed screen recording to disk");
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |view, _| {
                            view.exporting = false;
                            view.evict_gpu_frames_and_close(win);
                        });
                    });
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to save trimmed recording");
                    let _ = weak.update(cx, |view, cx| {
                        view.exporting = false;
                        view.status_note = Some(err.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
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
        let progress_ratio = if self.native_player.is_some() {
            (self.native_pos_ms as f32 / self.total_ms.max(1) as f32).clamp(0.0, 1.0)
        } else if self.frames.len() > 1 {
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
        let stage = if let Some(player) = self.native_player.as_ref().map(Rc::clone) {
            // Native `AVPlayerLayer` subview tracks the exact painted stage
            // bounds on every layout/resize pass (60fps + audio, zero atlas).
            div()
                .flex_1()
                .w_full()
                .min_h_0()
                .rounded(px(10.0))
                .overflow_hidden()
                .bg(rgba(stage_bg))
                .border_1()
                .border_color(rgba(subtle_border))
                .child(
                    gpui_canvas(
                        move |bounds, _, _| {
                            let inset = 1.0_f64;
                            let rect = LogicalRect::new(
                                f64::from(f32::from(bounds.origin.x)) + inset,
                                f64::from(f32::from(bounds.origin.y)) + inset,
                                (f64::from(f32::from(bounds.size.width)) - inset * 2.0).max(1.0),
                                (f64::from(f32::from(bounds.size.height)) - inset * 2.0).max(1.0),
                            );
                            player.set_stage_bounds(rect);
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                )
        } else if let Some(frame) = self.frames.get(self.current_frame) {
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
                let start_ratio = (self.trim.start_ms as f32) / (self.total_ms.max(1) as f32);
                let end_ratio = (self.trim.end_ms as f32) / (self.total_ms.max(1) as f32);
                let span_ratio = (end_ratio - start_ratio).clamp(0.0, 1.0);
                let is_trimmed = self.trim.is_trimmed(self.total_ms);
                let handle_color = if is_trimmed { 0xF59E0BFF } else { 0xA1A1AAFF };
                let range_fill = if is_trimmed { 0xF59E0B38 } else { 0xFFFFFF16 };
                div()
                    .id("rec-preview-scrubber")
                    .relative()
                    .flex_1()
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event, _, cx| this.on_track_mouse_down(event, cx)),
                    )
                    // Base full-length track
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .rounded_full()
                            .bg(rgba(subtle_border)),
                    )
                    // Active trimmed region highlight
                    .child(
                        div()
                            .absolute()
                            .top(px(4.0))
                            .h(px(14.0))
                            .left(gpui_kit::relative(start_ratio.clamp(0.0, 1.0)))
                            .w(gpui_kit::relative(span_ratio))
                            .rounded(px(3.0))
                            .bg(rgba(range_fill))
                            .border_y_1()
                            .border_color(rgba(handle_color)),
                    )
                    // Playhead marker
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .h(px(18.0))
                            .w(px(2.5))
                            .left(gpui_kit::relative(progress_ratio.clamp(0.0, 1.0)))
                            .rounded_full()
                            .bg(rgba(theme.cta_bg)),
                    )
                    // Left trim handle
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .h(px(18.0))
                            .w(px(7.0))
                            .left(gpui_kit::relative(start_ratio.clamp(0.0, 1.0)))
                            .rounded(px(3.0))
                            .bg(rgba(handle_color)),
                    )
                    // Right trim handle
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .h(px(18.0))
                            .w(px(7.0))
                            .left(gpui_kit::relative((end_ratio - 0.014).clamp(0.0, 0.986)))
                            .rounded(px(3.0))
                            .bg(rgba(handle_color)),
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
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgba(if self.trim.is_trimmed(self.total_ms) {
                                0xF59E0BFF
                            } else {
                                theme.ink_muted
                            }))
                            .whitespace_nowrap()
                            .child(if self.trim.is_trimmed(self.total_ms) {
                                format!(
                                    "{} – {}",
                                    format_trim_time_ms(self.trim.start_ms),
                                    format_trim_time_ms(self.trim.end_ms)
                                )
                            } else {
                                duration_label
                            }),
                    )
                    .children(self.trim.is_trimmed(self.total_ms).then(|| {
                        div()
                            .id("rec-preview-reset-trim")
                            .px(px(6.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .bg(rgba(btn_bg))
                            .hover(move |s| s.bg(rgba(btn_hover)))
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .text_color(rgba(theme.ink_muted))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| this.reset_trim(cx)))
                            .child(t.rec_trim_reset)
                    })),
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
            .on_mouse_move(cx.listener(|this, event, _, cx| this.on_root_mouse_move(event, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| this.on_root_mouse_up(event, cx)),
            )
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
