//! Post-recording Preview modal window (`RecordingPreviewView`).
//!
//! Plays back every recorded clip natively at 60fps via `AVPlayerLayer`
//! (with full audio for MP4 and zero GPUI Metal Atlas uploads), lets the user
//! switch freely between **MP4** and **GIF** export formats, and runs a
//! background 2-Pass Oklab/Wu `PrebakedGifState` pipeline so Save (`⌘S`) and
//! Copy (`⌘C`) in GIF mode finish in 0ms once pre-transcoding completes.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::coords::LogicalRect;
use captr_core::recording::{
    DEFAULT_GIF_MAX_WIDTH, RecordingFormat, TrimRange, default_recording_filename,
    format_recording_duration, format_trim_time_ms,
};
use captr_core::settings::ResolvedLanguage;
use captr_platform::{
    GifExportOptions, NativeVideoPlayer, PlatformServices, attach_native_video_player,
    export_mp4_to_gif, open_file_in_default_app, trim_recording,
};
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Context, FocusHandle, Focusable,
    FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, StatefulInteractiveElement,
    Styled, TitlebarOptions, Window, WindowBounds, WindowOptions, canvas as gpui_canvas, div, px,
    rgba, size, svg,
};
use raw_window_handle::HasWindowHandle;

use crate::i18n::strings;
use crate::settings::{SharedSettings, apply_theme_preference};
use crate::tokens::SurfaceTheme;

const PREVIEW_W: f32 = 660.0;
const PREVIEW_H: f32 = 500.0;
/// Cooldown after a trim-loop `AVPlayer::seekToTime` so 33ms polling never
/// interrupts an in-flight zero-tolerance async seek on 4K/HEVC clips.
const LOOP_SEEK_COOLDOWN: Duration = Duration::from_millis(150);
/// Debounce delay after releasing a Trim handle before restarting GIF prebake.
const PREBAKE_DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrimDragTarget {
    Start,
    End,
    Scrub,
}

enum PrebakedGifState {
    Idle,
    Running {
        seq: u64,
        range: TrimRange,
        cancel: Arc<AtomicBool>,
        progress: f32,
    },
    Ready {
        range: TrimRange,
        path: PathBuf,
        file_size_bytes: u64,
    },
    Failed,
}

enum PendingGifAction {
    Save {
        dest: PathBuf,
        window: AnyWindowHandle,
    },
    Copy {
        window: AnyWindowHandle,
    },
}

/// Interactive post-recording preview & export decision window.
pub struct RecordingPreviewView {
    /// Always a hardware-encoded temporary `.mp4` file.
    temp_path: PathBuf,
    /// Selected export format (`MP4` or `GIF`, switchable live in the header).
    format: RecordingFormat,
    scale_factor: f64,
    duration_secs: u64,
    total_ms: u64,
    trim: TrimRange,
    drag_target: Option<TrimDragTarget>,
    exporting: bool,
    mp4_size_bytes: u64,
    services: PlatformServices,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    focus_handle: FocusHandle,
    native_player: Option<Rc<Box<dyn NativeVideoPlayer>>>,
    native_pos_ms: u64,
    playing: bool,
    alive: Arc<AtomicBool>,
    track_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Set to `true` once the temp MP4 itself is saved/copied so `Drop` keeps it.
    keep_temp_file: bool,
    /// Set to `true` once a prebaked GIF is saved/copied so `Drop` keeps it.
    keep_prebaked_gif: bool,
    prebaked_gif: PrebakedGifState,
    prebake_seq: u64,
    pending_gif_action: Option<PendingGifAction>,
    status_note: Option<String>,
}

impl Drop for RecordingPreviewView {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(player) = self.native_player.take() {
            player.detach();
        }
        self.cancel_and_cleanup_prebaked_gif();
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
        scale_factor: f64,
        services: PlatformServices,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak_close.update(cx, |preview, _| preview.teardown_resources());
            true
        });

        let mp4_size_bytes = std::fs::metadata(&temp_path).map_or(0, |m| m.len());
        let alive = Arc::new(AtomicBool::new(true));

        let native_player = HasWindowHandle::window_handle(window).ok().and_then(|h| {
            let initial = LogicalRect::new(14.0, 52.0, f64::from(PREVIEW_W) - 28.0, 320.0);
            match attach_native_video_player(h.as_raw(), &temp_path, initial) {
                Ok(player) => Some(Rc::new(player)),
                Err(err) => {
                    tracing::warn!(error = %err, "failed to attach native AVPlayerLayer");
                    None
                }
            }
        });

        let total_ms = native_player.as_ref().map_or_else(
            || duration_secs.max(1) * 1_000,
            |p| p.duration_ms().max(200),
        );
        let effective_duration_secs = (total_ms / 1_000).max(1);
        let trim = TrimRange::full(total_ms);

        let mut view = Self {
            temp_path,
            format,
            scale_factor: scale_factor.max(1.0),
            duration_secs: effective_duration_secs,
            total_ms,
            trim,
            drag_target: None,
            exporting: false,
            mp4_size_bytes,
            services,
            settings,
            lang,
            focus_handle,
            native_player,
            native_pos_ms: 0,
            playing: true,
            alive: Arc::clone(&alive),
            track_bounds: Rc::new(Cell::new(Bounds::default())),
            keep_temp_file: false,
            keep_prebaked_gif: false,
            prebaked_gif: PrebakedGifState::Idle,
            prebake_seq: 0,
            pending_gif_action: None,
            status_note: None,
        };

        // 30Hz lightweight UI sync loop: updates scrubber playhead and loops
        // seamlessly within `[trim.start_ms, trim.end_ms]`.
        if view.native_player.is_some() {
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
        }

        // If the user opened Preview in GIF mode, start background 2-Pass
        // pre-transcoding immediately so Save/Copy is instant.
        if view.format == RecordingFormat::Gif {
            view.start_prebake_gif(trim, cx);
        }

        view
    }

    fn teardown_resources(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(player) = self.native_player.take() {
            player.detach();
        }
        self.cancel_and_cleanup_prebaked_gif();
    }

    fn teardown_and_close(&mut self, window: &mut Window) {
        self.teardown_resources();
        window.remove_window();
    }

    fn cancel_and_cleanup_prebaked_gif(&mut self) {
        self.prebake_seq = self.prebake_seq.wrapping_add(1);
        self.pending_gif_action = None;
        let prev = std::mem::replace(&mut self.prebaked_gif, PrebakedGifState::Idle);
        match prev {
            PrebakedGifState::Running { cancel, .. } => {
                cancel.store(true, Ordering::SeqCst);
            }
            PrebakedGifState::Ready { path, .. } => {
                if !self.keep_prebaked_gif {
                    let _ = std::fs::remove_file(&path);
                }
            }
            PrebakedGifState::Idle | PrebakedGifState::Failed => {}
        }
    }

    fn set_export_format(&mut self, next: RecordingFormat, cx: &mut Context<Self>) {
        if self.format == next || self.exporting {
            return;
        }
        self.format = next;
        self.status_note = None;
        match next {
            RecordingFormat::Mp4 => {
                self.cancel_and_cleanup_prebaked_gif();
            }
            RecordingFormat::Gif => {
                self.start_prebake_gif(self.trim, cx);
            }
        }
        cx.notify();
    }

    fn schedule_debounced_prebake(&mut self, cx: &mut Context<Self>) {
        if self.format != RecordingFormat::Gif {
            return;
        }
        self.prebake_seq = self.prebake_seq.wrapping_add(1);
        let my_seq = self.prebake_seq;
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(PREBAKE_DEBOUNCE).await;
            let _ = weak.update(cx, |preview, cx| {
                if preview.prebake_seq == my_seq
                    && preview.format == RecordingFormat::Gif
                    && preview.drag_target.is_none()
                    && preview.alive.load(Ordering::Relaxed)
                {
                    preview.start_prebake_gif(preview.trim, cx);
                }
            });
        })
        .detach();
    }

    fn start_prebake_gif(&mut self, range: TrimRange, cx: &mut Context<Self>) {
        self.cancel_and_cleanup_prebaked_gif();
        self.keep_prebaked_gif = false;
        self.prebake_seq = self.prebake_seq.wrapping_add(1);
        let seq = self.prebake_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let pid = std::process::id();
        let dst = std::env::temp_dir().join(format!("captr-prebaked-{pid}-{ts}-{seq}.gif"));
        let src = self.temp_path.clone();
        let opts = GifExportOptions {
            start_ms: range.start_ms,
            end_ms: range.end_ms,
            fps: 15,
            max_width: DEFAULT_GIF_MAX_WIDTH,
            scale_factor: self.scale_factor,
        };

        self.prebaked_gif = PrebakedGifState::Running {
            seq,
            range,
            cancel,
            progress: 0.0,
        };
        cx.notify();

        let (prog_tx, prog_rx) = async_channel::bounded::<f32>(4);
        let (done_tx, done_rx) = async_channel::bounded::<Result<(PathBuf, u64), String>>(1);

        let dst_bg = dst.clone();
        cx.background_executor()
            .spawn(async move {
                let mut last_sent = -1.0_f32;
                let res = export_mp4_to_gif(&src, &dst_bg, opts, &cancel_bg, |p| {
                    if p - last_sent >= 0.04 || p >= 0.99 {
                        last_sent = p;
                        let _ = prog_tx.try_send(p);
                    }
                });
                drop(prog_tx);
                if cancel_bg.load(Ordering::Acquire) {
                    let _ = std::fs::remove_file(&dst_bg);
                    return;
                }
                let payload = match res {
                    Ok(bytes) => Ok((dst_bg, bytes)),
                    Err(err) => Err(err.to_string()),
                };
                if done_tx.send_blocking(payload).is_err() {
                    let _ = std::fs::remove_file(&dst);
                }
            })
            .detach();

        cx.spawn(async move |weak, cx| {
            while let Ok(p) = prog_rx.recv().await {
                let keep = weak
                    .update(cx, |preview, cx| {
                        if let PrebakedGifState::Running {
                            seq: cur_seq,
                            progress,
                            ..
                        } = &mut preview.prebaked_gif
                            && *cur_seq == seq
                        {
                            *progress = p;
                            cx.notify();
                            return true;
                        }
                        false
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }

            let Ok(result) = done_rx.recv().await else {
                return;
            };
            let fallback_cleanup = result.as_ref().ok().map(|(p, _)| p.clone());

            let update_res = weak.update(cx, |preview, cx| {
                let is_current = matches!(
                    &preview.prebaked_gif,
                    PrebakedGifState::Running { seq: cur_seq, .. } if *cur_seq == seq
                );
                if !is_current {
                    if let Ok((stale_path, _)) = &result {
                        let _ = std::fs::remove_file(stale_path);
                    }
                    return None;
                }
                match result {
                    Ok((path, file_size_bytes)) => {
                        preview.prebaked_gif = PrebakedGifState::Ready {
                            range,
                            path: path.clone(),
                            file_size_bytes,
                        };
                        cx.notify();
                        preview
                            .pending_gif_action
                            .take()
                            .map(|action| (action, path))
                    }
                    Err(message) => {
                        preview.exporting = false;
                        preview.pending_gif_action = None;
                        preview.status_note = Some(message);
                        preview.prebaked_gif = PrebakedGifState::Failed;
                        cx.notify();
                        None
                    }
                }
            });

            if update_res.is_err()
                && let Some(orphan_path) = fallback_cleanup
            {
                let _ = std::fs::remove_file(orphan_path);
                return;
            }
            let pending_action = update_res.ok().flatten();

            if let Some((action, gif_path)) = pending_action {
                match action {
                    PendingGifAction::Save { dest, window } => {
                        let _ = window.update(cx, |_, win, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.exporting = false;
                                view.finalize_save_prebaked_gif(&gif_path, &dest, win, cx);
                            });
                        });
                    }
                    PendingGifAction::Copy { window } => {
                        let _ = window.update(cx, |_, win, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.exporting = false;
                                view.finalize_copy_prebaked_gif(&gif_path, win, cx);
                            });
                        });
                    }
                }
            }
        })
        .detach();
    }

    fn finalize_save_prebaked_gif(
        &mut self,
        gif_path: &Path,
        dest: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = std::fs::rename(gif_path, dest).or_else(|_| {
            std::fs::copy(gif_path, dest)?;
            let _ = std::fs::remove_file(gif_path);
            Ok::<_, std::io::Error>(())
        });
        match moved {
            Ok(()) => {
                tracing::info!(path = %dest.display(), "saved prebaked GIF to disk (0ms)");
                self.keep_prebaked_gif = true;
                self.teardown_and_close(window);
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to save prebaked GIF to disk");
                self.status_note = Some(err.to_string());
                cx.notify();
            }
        }
    }

    fn finalize_copy_prebaked_gif(
        &mut self,
        gif_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.services.clipboard.write_file_url(gif_path) {
            Ok(()) => {
                tracing::info!(path = %gif_path.display(), "copied prebaked GIF to clipboard (0ms)");
                self.keep_prebaked_gif = true;
                self.teardown_and_close(window);
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to copy prebaked GIF to clipboard");
                self.status_note = Some(err.to_string());
                cx.notify();
            }
        }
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
                self.native_pos_ms = self.trim.start_ms;
                if let Some(player) = self.native_player.as_ref() {
                    player.seek_ms(self.trim.start_ms);
                }
            }
            TrimDragTarget::End => {
                self.trim.set_end_ms(ms, self.total_ms);
                self.native_pos_ms = self.trim.end_ms;
                if let Some(player) = self.native_player.as_ref() {
                    player.seek_ms(self.trim.end_ms);
                }
            }
            TrimDragTarget::Scrub => {
                let clamped = ms.clamp(self.trim.start_ms, self.trim.end_ms);
                self.native_pos_ms = clamped;
                if let Some(player) = self.native_player.as_ref() {
                    player.seek_ms(clamped);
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
            if self.format == RecordingFormat::Gif {
                self.cancel_and_cleanup_prebaked_gif();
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

    fn on_root_mouse_up(&mut self, _event: &MouseUpEvent, cx: &mut Context<Self>) {
        let prev = self.drag_target.take();
        if matches!(prev, Some(TrimDragTarget::Start | TrimDragTarget::End)) {
            self.schedule_debounced_prebake(cx);
        }
    }

    fn reset_trim(&mut self, cx: &mut Context<Self>) {
        self.trim = TrimRange::full(self.total_ms);
        self.native_pos_ms = 0;
        if let Some(player) = self.native_player.as_ref() {
            player.seek_ms(0);
        }
        if self.format == RecordingFormat::Gif {
            self.start_prebake_gif(self.trim, cx);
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
        if self.format == RecordingFormat::Gif {
            let win_handle = Window::window_handle(window);
            match &self.prebaked_gif {
                PrebakedGifState::Ready { range, path, .. } if *range == self.trim => {
                    let gif_path = path.clone();
                    self.finalize_copy_prebaked_gif(&gif_path, window, cx);
                    return;
                }
                PrebakedGifState::Running { range, .. } if *range == self.trim => {
                    self.exporting = true;
                    self.status_note = Some(strings(self.lang).rec_trimming.to_string());
                    self.pending_gif_action = Some(PendingGifAction::Copy { window: win_handle });
                    cx.notify();
                    return;
                }
                _ => {
                    self.exporting = true;
                    self.status_note = Some(strings(self.lang).rec_trimming.to_string());
                    self.start_prebake_gif(self.trim, cx);
                    self.pending_gif_action = Some(PendingGifAction::Copy { window: win_handle });
                    cx.notify();
                    return;
                }
            }
        }

        // MP4 copy path
        if !self.trim.is_trimmed(self.total_ms) {
            match self.services.clipboard.write_file_url(&self.temp_path) {
                Ok(()) => {
                    self.keep_temp_file = true;
                    self.teardown_and_close(window);
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to copy MP4 recording to clipboard");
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
        let trim = self.trim;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let trimmed_path = std::env::temp_dir().join(format!("captr-trimmed-{ts}.mp4"));
        let clipboard = Arc::clone(&self.services.clipboard);
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let trimmed_bg = trimmed_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    trim_recording(
                        &src,
                        &trimmed_bg,
                        RecordingFormat::Mp4,
                        trim.start_ms,
                        trim.end_ms,
                    )
                })
                .await;
            match res {
                Ok(()) => {
                    let clip_res = clipboard.write_file_url(&trimmed_path);
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.exporting = false;
                            match clip_res {
                                Ok(()) => view.teardown_and_close(win),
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

        if self.format == RecordingFormat::Gif {
            let win_handle = Window::window_handle(window);
            match &self.prebaked_gif {
                PrebakedGifState::Ready { range, path, .. } if *range == self.trim => {
                    let gif_path = path.clone();
                    self.finalize_save_prebaked_gif(&gif_path, &dest, window, cx);
                    return;
                }
                PrebakedGifState::Running { range, .. } if *range == self.trim => {
                    self.exporting = true;
                    self.status_note = Some(strings(self.lang).rec_trimming.to_string());
                    self.pending_gif_action = Some(PendingGifAction::Save {
                        dest,
                        window: win_handle,
                    });
                    cx.notify();
                    return;
                }
                _ => {
                    self.exporting = true;
                    self.status_note = Some(strings(self.lang).rec_trimming.to_string());
                    self.start_prebake_gif(self.trim, cx);
                    self.pending_gif_action = Some(PendingGifAction::Save {
                        dest,
                        window: win_handle,
                    });
                    cx.notify();
                    return;
                }
            }
        }

        // MP4 save path
        if !self.trim.is_trimmed(self.total_ms) {
            let moved = std::fs::rename(&self.temp_path, &dest).or_else(|_| {
                std::fs::copy(&self.temp_path, &dest)?;
                let _ = std::fs::remove_file(&self.temp_path);
                Ok::<_, std::io::Error>(())
            });
            match moved {
                Ok(()) => {
                    tracing::info!(path = %dest.display(), "saved MP4 recording to disk");
                    self.keep_temp_file = true;
                    self.teardown_and_close(window);
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to save MP4 recording to disk");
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
        let trim = self.trim;
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let dest_bg = dest.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    trim_recording(
                        &src,
                        &dest_bg,
                        RecordingFormat::Mp4,
                        trim.start_ms,
                        trim.end_ms,
                    )
                })
                .await;
            match res {
                Ok(()) => {
                    tracing::info!(path = %dest.display(), "saved trimmed MP4 recording to disk");
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |view, _| {
                            view.exporting = false;
                            view.teardown_and_close(win);
                        });
                    });
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to save trimmed MP4 recording");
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
        self.keep_prebaked_gif = false;
        self.teardown_and_close(window);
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
        let active_pill_bg = if is_dark { 0xFFFFFF26 } else { 0x18181B1E };

        let duration_label = format_recording_duration(self.duration_secs);
        let meta_badge = match self.format {
            RecordingFormat::Mp4 => format!(
                "MP4 · {} · {}",
                duration_label,
                format_file_size(self.mp4_size_bytes)
            ),
            RecordingFormat::Gif => match &self.prebaked_gif {
                PrebakedGifState::Ready {
                    file_size_bytes, ..
                } => format!(
                    "GIF · {} · {}",
                    duration_label,
                    format_file_size(*file_size_bytes)
                ),
                PrebakedGifState::Running { progress, .. } => {
                    let pct = (*progress * 100.0).round().clamp(0.0, 99.0) as u32;
                    format!("GIF · {duration_label} · {pct}%")
                }
                PrebakedGifState::Failed | PrebakedGifState::Idle => {
                    format!("GIF · {duration_label}")
                }
            },
        };

        let progress_ratio =
            (self.native_pos_ms as f32 / self.total_ms.max(1) as f32).clamp(0.0, 1.0);

        let is_mp4 = self.format == RecordingFormat::Mp4;
        let is_gif = self.format == RecordingFormat::Gif;

        // 1. Native macOS unified titlebar header (format switcher + metadata + player).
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
            .child(div().w(px(120.0)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        // Compact MP4 / GIF export format switcher capsule.
                        div()
                            .p(px(2.0))
                            .rounded(px(6.0))
                            .bg(rgba(badge_bg))
                            .border_1()
                            .border_color(rgba(divider))
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("rec-preview-fmt-mp4")
                                    .px(px(7.0))
                                    .h(px(20.0))
                                    .rounded(px(4.5))
                                    .bg(rgba(if is_mp4 { active_pill_bg } else { 0x00000000 }))
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.5))
                                    .font_weight(if is_mp4 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(rgba(if is_mp4 {
                                        theme.ink_primary
                                    } else {
                                        theme.ink_muted
                                    }))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_export_format(RecordingFormat::Mp4, cx);
                                    }))
                                    .child("MP4"),
                            )
                            .child(
                                div()
                                    .id("rec-preview-fmt-gif")
                                    .px(px(7.0))
                                    .h(px(20.0))
                                    .rounded(px(4.5))
                                    .bg(rgba(if is_gif { active_pill_bg } else { 0x00000000 }))
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.5))
                                    .font_weight(if is_gif {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(rgba(if is_gif {
                                        theme.ink_primary
                                    } else {
                                        theme.ink_muted
                                    }))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.set_export_format(RecordingFormat::Gif, cx);
                                    }))
                                    .child("GIF"),
                            ),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(rgba(badge_bg))
                            .border_1()
                            .border_color(rgba(divider))
                            .text_size(px(10.5))
                            .text_color(rgba(theme.ink_muted))
                            .whitespace_nowrap()
                            .child(meta_badge),
                    ),
            )
            .child(
                div().w(px(120.0)).flex().justify_end().child(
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
                            let target = match (this.format, &this.prebaked_gif) {
                                (RecordingFormat::Gif, PrebakedGifState::Ready { path, .. }) => {
                                    path
                                }
                                _ => &this.temp_path,
                            };
                            let _ = open_file_in_default_app(target);
                        }))
                        .child(t.rec_open_player),
                ),
            );

        // 2. Unified native 60fps `AVPlayerLayer` stage.
        let stage = if let Some(player) = self.native_player.as_ref().map(Rc::clone) {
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
        } else {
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
                .child(t.rec_preview_ready)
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
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .rounded_full()
                            .bg(rgba(subtle_border)),
                    )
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
                    .child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .h(px(18.0))
                            .w(px(2.5))
                            .left(gpui_kit::relative(progress_ratio))
                            .rounded_full()
                            .bg(rgba(theme.cta_bg)),
                    )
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

        // 4. Native action footer (Discard left, Copy + Save right).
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
#[allow(clippy::too_many_arguments)]
pub fn open_recording_preview(
    temp_path: PathBuf,
    format: RecordingFormat,
    duration_secs: u64,
    scale_factor: f64,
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
                traffic_light_position: Some(gpui_kit::point(px(12.0), px(12.0))),
            }),
            focus: true,
            show: true,
            is_movable: true,
            is_resizable: true,
            is_minimizable: true,
            ..WindowOptions::default()
        };

        let _ = cx.open_window(options, |window, cx| {
            apply_theme_preference(settings.get().theme, Some(window), cx);
            window.activate_window();
            cx.new(|cx| {
                RecordingPreviewView::new(
                    temp_path,
                    format,
                    duration_secs,
                    scale_factor,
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
