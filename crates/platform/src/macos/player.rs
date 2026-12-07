//! Native macOS `AVPlayer` + `AVPlayerLayer` video player attached directly to
//! a GPUI preview window's `NSView` stage area.
//!
//! Provides native 60fps hardware-decoded MP4 playback with full audio support
//! (system audio + microphone) and zero GPUI Metal Texture Atlas uploads.

use std::cell::Cell;
use std::path::Path;

use captr_core::coords::LogicalRect;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_av_foundation::{
    AVAsset, AVLayerVideoGravityResizeAspect, AVPlayer, AVPlayerItem, AVPlayerLayer, AVURLAsset,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_media::{CMTime, CMTimeFlags};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_quartz_core::CATransaction;
use raw_window_handle::RawWindowHandle;

use crate::error::PlatformError;
use crate::traits::NativeVideoPlayer;

/// macOS `AVPlayer` + `AVPlayerLayer` subview player.
pub struct MacNativeVideoPlayer {
    host_view: Retained<NSView>,
    container: Retained<NSView>,
    player_layer: Retained<AVPlayerLayer>,
    player: Retained<AVPlayer>,
    duration_ms: u64,
    last_bounds: Cell<LogicalRect>,
    detached: Cell<bool>,
}

impl Drop for MacNativeVideoPlayer {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Attaches a hardware-accelerated `AVPlayer` + `AVPlayerLayer` subview to
/// `raw_window`'s AppKit `NSView` at `initial_bounds` (top-left logical points).
pub fn attach_native_video_player(
    raw_window: RawWindowHandle,
    path: &Path,
    initial_bounds: LogicalRect,
) -> Result<Box<dyn NativeVideoPlayer>, PlatformError> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

    let RawWindowHandle::AppKit(handle) = raw_window else {
        return Err(PlatformError::Backend(
            "expected AppKit RawWindowHandle for native video player".into(),
        ));
    };

    // SAFETY: `handle.ns_view` is a valid non-null `NSView*` owned by GPUI's
    // open preview window on the macOS main thread.
    let host_view = unsafe {
        Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()).ok_or_else(|| {
            PlatformError::Backend("failed to retain AppKit NSView for video player".into())
        })?
    };

    let ns_path = NSString::from_str(&path.to_string_lossy());
    let url = NSURL::fileURLWithPath(&ns_path);

    // SAFETY: `AVURLAsset`, `AVPlayerItem`, `AVPlayer`, `AVPlayerLayer`, and
    // `NSView` are standard AppKit/AVFoundation classes invoked on the main thread.
    unsafe {
        let asset = AVURLAsset::assetWithURL(&url);
        let asset_ref: &AVAsset = &asset;
        #[allow(deprecated)]
        let duration_cm = asset_ref.duration();
        let duration_ms = cmtime_to_ms(duration_cm).max(200);

        let item = AVPlayerItem::playerItemWithAsset(asset_ref, mtm);
        let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
        let player_layer = AVPlayerLayer::playerLayerWithPlayer(Some(&player));
        if let Some(gravity) = AVLayerVideoGravityResizeAspect {
            player_layer.setVideoGravity(gravity);
        }

        let frame = to_appkit_view_rect(&host_view, initial_bounds);
        let container = NSView::initWithFrame(mtm.alloc(), frame);
        container.setWantsLayer(true);

        if let Some(root_layer) = container.layer() {
            root_layer.setCornerRadius(10.0);
            root_layer.setMasksToBounds(true);
            player_layer.setFrame(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(frame.size.width.max(1.0), frame.size.height.max(1.0)),
            ));
            root_layer.addSublayer(&player_layer);
        }

        host_view.addSubview(&container);
        player.play();

        Ok(Box::new(MacNativeVideoPlayer {
            host_view,
            container,
            player_layer,
            player,
            duration_ms,
            last_bounds: Cell::new(initial_bounds),
            detached: Cell::new(false),
        }))
    }
}

impl NativeVideoPlayer for MacNativeVideoPlayer {
    fn set_stage_bounds(&self, bounds: LogicalRect) {
        if self.detached.get() || bounds.width < 4.0 || bounds.height < 4.0 {
            return;
        }
        let prev = self.last_bounds.get();
        if (prev.x - bounds.x).abs() < 0.5
            && (prev.y - bounds.y).abs() < 0.5
            && (prev.width - bounds.width).abs() < 0.5
            && (prev.height - bounds.height).abs() < 0.5
        {
            return;
        }
        self.last_bounds.set(bounds);

        if MainThreadMarker::new().is_none() {
            return;
        }
        let frame = to_appkit_view_rect(&self.host_view, bounds);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.container.setFrame(frame);
        self.player_layer.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(frame.size.width.max(1.0), frame.size.height.max(1.0)),
        ));
        CATransaction::commit();
    }

    fn play(&self) {
        if self.detached.get() || MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `self.player` is a live `AVPlayer` on the main thread.
        unsafe {
            self.player.play();
        }
    }

    fn pause(&self) {
        if self.detached.get() || MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `self.player` is a live `AVPlayer` on the main thread.
        unsafe {
            self.player.pause();
        }
    }

    fn seek_ms(&self, position_ms: u64) {
        if self.detached.get() || MainThreadMarker::new().is_none() {
            return;
        }
        let target = CMTime {
            value: position_ms as i64,
            timescale: 1_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        let zero = CMTime {
            value: 0,
            timescale: 1_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        // SAFETY: `seekToTime:toleranceBefore:toleranceAfter:` with zero
        // tolerance gives frame-accurate scrubbing and trim-loop restarts.
        unsafe {
            self.player
                .seekToTime_toleranceBefore_toleranceAfter(target, zero, zero);
        }
    }

    fn current_time_ms(&self) -> u64 {
        if self.detached.get() || MainThreadMarker::new().is_none() {
            return 0;
        }
        // SAFETY: `currentTime` is a safe read-only getter on `AVPlayer`.
        let cm = unsafe { self.player.currentTime() };
        cmtime_to_ms(cm).min(self.duration_ms)
    }

    fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    fn detach(&self) {
        if self.detached.replace(true) {
            return;
        }
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: Tears down playback, releases media decoder resources, and
        // detaches the native subview on the main thread.
        unsafe {
            self.player.pause();
            self.player.replaceCurrentItemWithPlayerItem(None);
            self.player_layer.removeFromSuperlayer();
            self.container.removeFromSuperview();
        }
    }
}

fn to_appkit_view_rect(host_view: &NSView, bounds: LogicalRect) -> NSRect {
    let y = if host_view.isFlipped() {
        bounds.y
    } else {
        let host_h = host_view.bounds().size.height;
        (host_h - (bounds.y + bounds.height)).max(0.0)
    };
    NSRect::new(
        NSPoint::new(bounds.x, y),
        NSSize::new(bounds.width.max(1.0), bounds.height.max(1.0)),
    )
}

fn cmtime_to_ms(t: CMTime) -> u64 {
    if t.timescale <= 0 || t.value <= 0 {
        return 0;
    }
    ((t.value as f64 / f64::from(t.timescale)) * 1_000.0).round() as u64
}
