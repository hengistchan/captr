//! Native macOS 15+ screen recording via `ScreenCaptureKit`:
//! - **MP4**: Hardware-accelerated H.264 via `SCStream` + `SCRecordingOutput`
//!   (VideoToolbox hardware encoding, optional system audio & microphone,
//!   zero `ffmpeg` dependency).
//! - **GIF**: `SCStream` region frame stream encoded on a background thread via
//!   `gif` (fast NeuQuant quantization, capped at 960px max width for crisp,
//!   lightweight animated GIFs).

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use block2::RcBlock;
use captr_core::coords::PhysicalSize;
use captr_core::gif_quant::{
    GIF_PALETTE_DRIFT_THRESHOLD, GIF_TRANSPARENT_INDEX, GifPaletteQuantizer,
};
use captr_core::image::swap_red_blue_in_place;
use captr_core::recording::{
    RecordingFormat, VideoCodec, compute_gif_delta_patch, compute_gif_output_size,
    even_physical_dimensions,
};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAsset, AVAssetImageGenerator, AVURLAsset, AVVideoCodecTypeH264, AVVideoCodecTypeHEVC,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGImage, kCGColorSpaceSRGB};
use objc2_core_media::{CMTime, CMTimeFlags};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCRecordingOutput, SCRecordingOutputConfiguration,
    SCRecordingOutputDelegate, SCStream, SCStreamConfiguration,
};

use crate::error::PlatformError;
use crate::macos::capture::{
    MacScreenCapturer, cg_image_to_bgra, compute_display_signature, excluding_windows_for_pid,
};
use crate::macos::stream::MacRegionStream;
use crate::traits::{
    ActiveRecording, PreviewFrame, RecordingRequest, RegionFrameStream, ScreenCapturer,
    ScreenRecorder,
};

/// Maximum output width (in pixels) for animated GIF recordings.
///
/// Paired with [`compute_gif_output_size`], small/medium Retina captures stay
/// at 1:1 native physical resolution, larger Retina windows snap to an exact
/// 2:1 integer downscale, and full-screen captures cap at 1600px wide.
const MAX_GIF_WIDTH: u32 = 1600;

/// Per-channel delta threshold for skipping visually identical GIF pixels.
const GIF_DELTA_THRESHOLD: u8 = 2;

/// Maps an RGBA8 keyframe or delta patch onto `global_quant` in `O(1)` per
/// pixel via its 32 KB 5-bit 3D LUT. If a scene change causes mean squared
/// RGB error to exceed [`GIF_PALETTE_DRIFT_THRESHOLD`], falls back to a fresh
/// local Median-Cut palette for that frame so colors remain accurate.
fn build_quantized_gif_frame(
    global_quant: &mut GifPaletteQuantizer,
    rgba: &[u8],
    width: u16,
    height: u16,
    left: u16,
    top: u16,
) -> gif::Frame<'static> {
    let mapped = global_quant.map_rgba(rgba, width, height);
    let (indices, local_palette, has_trans) = if mapped.mean_sq_error > GIF_PALETTE_DRIFT_THRESHOLD
    {
        let mut local = GifPaletteQuantizer::from_rgba(rgba);
        let remapped = local.map_rgba(rgba, width, height);
        (
            remapped.indices,
            Some(local.palette_rgb().to_vec()),
            remapped.has_transparency,
        )
    } else {
        (mapped.indices, None, mapped.has_transparency)
    };

    let transparent = has_trans.then_some(GIF_TRANSPARENT_INDEX);
    let mut frame = gif::Frame::from_indexed_pixels(width, height, indices, transparent);
    frame.left = left;
    frame.top = top;
    frame.palette = local_palette;
    frame.dispose = gif::DisposalMethod::Keep;
    frame
}

struct RecordingDelegateIvars {
    finished_tx: Mutex<Option<mpsc::Sender<Result<(), String>>>>,
}

define_class!(
    // SAFETY: `RecordingOutputDelegate` subclasses `NSObject` cleanly and only
    // accesses a `Mutex`-protected Rust channel from ScreenCaptureKit's delegate
    // callbacks.
    #[unsafe(super(NSObject))]
    #[ivars = RecordingDelegateIvars]
    struct RecordingOutputDelegate;

    // SAFETY: Standard `NSObjectProtocol` conformance for `NSObject` subclass.
    unsafe impl NSObjectProtocol for RecordingOutputDelegate {}

    // SAFETY: `SCRecordingOutputDelegate` callbacks receive valid Objective-C
    // references for the duration of each callback.
    unsafe impl SCRecordingOutputDelegate for RecordingOutputDelegate {
        #[unsafe(method(recordingOutputDidStartRecording:))]
        fn recording_output_did_start(&self, _output: &SCRecordingOutput) {
            tracing::info!(target: "captr::record", "SCRecordingOutput started recording");
        }

        #[unsafe(method(recordingOutputDidFinishRecording:))]
        fn recording_output_did_finish(&self, _output: &SCRecordingOutput) {
            tracing::info!(target: "captr::record", "SCRecordingOutput finished flushing MP4");
            if let Ok(mut guard) = self.ivars().finished_tx.lock()
                && let Some(tx) = guard.take()
            {
                let _ = tx.send(Ok(()));
            }
        }

        #[unsafe(method(recordingOutput:didFailWithError:))]
        fn recording_output_did_fail(&self, _output: &SCRecordingOutput, error: &NSError) {
            let msg = error.localizedDescription().to_string();
            tracing::error!(target: "captr::record", error = %msg, "SCRecordingOutput failed");
            if let Ok(mut guard) = self.ivars().finished_tx.lock()
                && let Some(tx) = guard.take()
            {
                let _ = tx.send(Err(msg));
            }
        }
    }
);

impl RecordingOutputDelegate {
    fn new(tx: mpsc::Sender<Result<(), String>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(RecordingDelegateIvars {
            finished_tx: Mutex::new(Some(tx)),
        });
        // SAFETY: `NSObject::init` on a freshly allocated subclass instance.
        unsafe { msg_send![super(this), init] }
    }
}

/// macOS 15+ [`ScreenRecorder`] backed by `ScreenCaptureKit`.
pub struct MacScreenRecorder {
    capturer: Arc<MacScreenCapturer>,
}

impl MacScreenRecorder {
    /// Creates a new macOS screen recorder sharing display metadata with `capturer`.
    #[must_use]
    pub fn new(capturer: Arc<MacScreenCapturer>) -> Self {
        Self { capturer }
    }
}

impl ScreenRecorder for MacScreenRecorder {
    fn start_recording(
        &self,
        request: RecordingRequest,
    ) -> Result<Box<dyn ActiveRecording>, PlatformError> {
        objc2::rc::autoreleasepool(|_| self.start_recording_inner(request))
    }
}

impl MacScreenRecorder {
    fn start_recording_inner(
        &self,
        request: RecordingRequest,
    ) -> Result<Box<dyn ActiveRecording>, PlatformError> {
        if request.phys_rect.width < 4 || request.phys_rect.height < 4 {
            return Err(PlatformError::Backend(
                "recording region is too small".to_string(),
            ));
        }
        if let Some(parent) = request.output_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                PlatformError::Backend(format!(
                    "failed to create recording directory {}: {e}",
                    parent.display()
                ))
            })?;
        }

        let displays = self.capturer.list_displays()?;
        let info = displays
            .iter()
            .find(|d| d.id == request.display_id)
            .copied()
            .ok_or_else(|| {
                PlatformError::Backend(format!("display {} not found", request.display_id))
            })?;
        // Force a fresh shareable snapshot so newly spawned Recording HUD and
        // border windows owned by `exclude_pid` are present in `windows()`.
        let signature = compute_display_signature(&displays)?;
        let (shareable, _) = self.capturer.get_or_fetch_shareable(&signature, true)?;

        // SAFETY: `SCShareableContent::displays` returns a valid `NSArray<SCDisplay>`.
        let sc_displays = unsafe { shareable.displays() };
        let sc_display = sc_displays
            .iter()
            // SAFETY: `SCDisplay::displayID` is a read-only getter.
            .find(|d| unsafe { d.displayID() } == request.display_id)
            .ok_or_else(|| {
                PlatformError::Backend(format!("SCDisplay {} not found", request.display_id))
            })?;

        let excluding = excluding_windows_for_pid(&shareable, request.exclude_pid);

        match request.options.format {
            RecordingFormat::Mp4 => {
                let rec =
                    start_mp4_recording(&sc_display, &excluding, &request, info.scale_factor)?;
                Ok(Box::new(rec))
            }
            RecordingFormat::Gif => {
                let rec =
                    start_gif_recording(&sc_display, &excluding, &request, info.scale_factor)?;
                Ok(Box::new(rec))
            }
        }
    }
}

struct MacMp4Recording {
    stream: Retained<SCStream>,
    _output: Retained<SCRecordingOutput>,
    _delegate: Retained<RecordingOutputDelegate>,
    finished_rx: mpsc::Receiver<Result<(), String>>,
    output_path: PathBuf,
    stopped: bool,
}

// SAFETY: `SCStream` and `SCRecordingOutput` are retained Objective-C objects
// stopped on demand; `MacMp4Recording` has exclusive ownership (`Box<Self>`).
unsafe impl Send for MacMp4Recording {}

fn start_mp4_recording(
    display: &objc2_screen_capture_kit::SCDisplay,
    excluding: &objc2_foundation::NSArray<objc2_screen_capture_kit::SCWindow>,
    request: &RecordingRequest,
    scale_factor: f64,
) -> Result<MacMp4Recording, PlatformError> {
    let scale = scale_factor.max(1.0);
    let source_rect = CGRect::new(
        CGPoint::new(
            f64::from(request.phys_rect.x) / scale,
            f64::from(request.phys_rect.y) / scale,
        ),
        CGSize::new(
            f64::from(request.phys_rect.width) / scale,
            f64::from(request.phys_rect.height) / scale,
        ),
    );
    let even_size = even_physical_dimensions(PhysicalSize::new(
        request.phys_rect.width,
        request.phys_rect.height,
    ));
    let fps = request.options.fps.clamp(15, 60) as i32;
    let audio = request.options.effective_audio();

    let (finished_tx, finished_rx) = mpsc::channel::<Result<(), String>>();
    let delegate = RecordingOutputDelegate::new(finished_tx);

    let path_str = request.output_path.to_string_lossy();
    let ns_path = NSString::from_str(&path_str);
    let output_url = NSURL::fileURLWithPath(&ns_path);

    // SAFETY: Initializes `SCContentFilter`, `SCStreamConfiguration`,
    // `SCRecordingOutputConfiguration`, `SCRecordingOutput`, and `SCStream`
    // with valid Objective-C objects and positive even pixel dimensions.
    let (stream, recording_output) = unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            excluding,
        );
        let config = SCStreamConfiguration::new();
        config.setSourceRect(source_rect);
        config.setWidth(even_size.width as usize);
        config.setHeight(even_size.height as usize);
        config.setScalesToFit(false);
        config.setCaptureResolution(SCCaptureResolutionType::Best);
        config.setShowsCursor(request.options.shows_cursor);
        config.setCapturesAudio(audio.capture_system_audio);
        config.setExcludesCurrentProcessAudio(true);
        config.setCaptureMicrophone(audio.capture_microphone);
        config.setColorSpaceName(kCGColorSpaceSRGB);
        config.setMinimumFrameInterval(CMTime {
            value: 1,
            timescale: fps,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });

        let rec_cfg = SCRecordingOutputConfiguration::new();
        rec_cfg.setOutputURL(&output_url);
        let codec_opt = match request.options.codec {
            VideoCodec::H264 => AVVideoCodecTypeH264,
            VideoCodec::Hevc => AVVideoCodecTypeHEVC,
        };
        if let Some(codec) = codec_opt {
            rec_cfg.setVideoCodecType(codec);
        }

        let proto: &ProtocolObject<dyn SCRecordingOutputDelegate> =
            ProtocolObject::from_ref(&*delegate);
        let rec_out = SCRecordingOutput::initWithConfiguration_delegate(
            SCRecordingOutput::alloc(),
            &rec_cfg,
            proto,
        );

        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &config,
            None,
        );
        stream.addRecordingOutput_error(&rec_out).map_err(|err| {
            PlatformError::Backend(format!(
                "SCStream addRecordingOutput failed: {}",
                err.localizedDescription()
            ))
        })?;
        (stream, rec_out)
    };

    let (start_tx, start_rx) = mpsc::channel::<Result<(), String>>();
    let start_block = RcBlock::new(move |error: *mut NSError| {
        let res = if error.is_null() {
            Ok(())
        } else {
            // SAFETY: `error` is non-null and valid for this completion callback.
            let err_ref = unsafe { &*error };
            Err(err_ref.localizedDescription().to_string())
        };
        let _ = start_tx.send(res);
    });

    // SAFETY: `stream` and `start_block` are valid for the async start call.
    unsafe {
        stream.startCaptureWithCompletionHandler(Some(&start_block));
    }

    start_rx
        .recv_timeout(Duration::from_secs(4))
        .map_err(|_| PlatformError::Backend("MP4 recording startCapture timed out".to_string()))?
        .map_err(|msg| {
            PlatformError::Backend(format!("MP4 recording startCapture failed: {msg}"))
        })?;

    Ok(MacMp4Recording {
        stream,
        _output: recording_output,
        _delegate: delegate,
        finished_rx,
        output_path: request.output_path.clone(),
        stopped: false,
    })
}

impl MacMp4Recording {
    fn stop_stream_internal(&mut self) -> Result<(), PlatformError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        let (stop_tx, stop_rx) = mpsc::channel::<Result<(), String>>();
        let stop_block = RcBlock::new(move |error: *mut NSError| {
            let res = if error.is_null() {
                Ok(())
            } else {
                // SAFETY: `error` is non-null and valid for this completion callback.
                let err_ref = unsafe { &*error };
                Err(err_ref.localizedDescription().to_string())
            };
            let _ = stop_tx.send(res);
        });
        // SAFETY: `stream` and `stop_block` are valid for the async stop call.
        unsafe {
            self.stream
                .stopCaptureWithCompletionHandler(Some(&stop_block));
        }
        let _ = stop_rx.recv_timeout(Duration::from_secs(3));
        // Wait for `SCRecordingOutputDelegate::recordingOutputDidFinishRecording:`
        // so the MP4 moov atom is completely flushed to disk.
        match self.finished_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(msg)) => Err(PlatformError::Backend(format!(
                "MP4 recording failed to finalize: {msg}"
            ))),
            Err(_) => Err(PlatformError::Backend(
                "MP4 recording timed out while flushing moov atom to disk".to_string(),
            )),
        }
    }
}

impl ActiveRecording for MacMp4Recording {
    fn stop(mut self: Box<Self>) -> Result<PathBuf, PlatformError> {
        self.stop_stream_internal()?;
        Ok(self.output_path.clone())
    }

    fn cancel(mut self: Box<Self>) {
        let _ = self.stop_stream_internal();
        let _ = std::fs::remove_file(&self.output_path);
    }
}

impl Drop for MacMp4Recording {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.stop_stream_internal();
        }
    }
}

struct MacGifRecording {
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<(), String>>>,
    output_path: PathBuf,
}

fn start_gif_recording(
    display: &objc2_screen_capture_kit::SCDisplay,
    excluding: &objc2_foundation::NSArray<objc2_screen_capture_kit::SCWindow>,
    request: &RecordingRequest,
    scale_factor: f64,
) -> Result<MacGifRecording, PlatformError> {
    let fps = request.options.fps.clamp(5, 20);
    let frame_interval = Duration::from_millis(1000 / u64::from(fps));
    let output_path = request.output_path.clone();

    // Compute crisp Retina-aware GIF dimensions (up to 1600px wide, snapping
    // oversized 2x Retina windows to an exact 2:1 integer downscale) and
    // offload scaling + FPS throttling + cursor compositing to SCStream's GPU.
    let out_size = compute_gif_output_size(
        PhysicalSize::new(request.phys_rect.width, request.phys_rect.height),
        scale_factor,
        MAX_GIF_WIDTH,
    );
    let (out_w, out_h) = (out_size.width, out_size.height);

    let stream = MacRegionStream::start_configured(
        display,
        excluding,
        request.phys_rect,
        scale_factor,
        PhysicalSize::new(out_w, out_h),
        fps,
        request.options.shows_cursor,
    )?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop_flag);
    let path_bg = output_path.clone();

    let worker = std::thread::Builder::new()
        .name("captr-gif-encoder".to_string())
        .spawn(move || -> Result<(), String> {
            // Defer `gif::Encoder` creation until Frame 0 arrives so the file
            // receives a real Median-Cut Global Color Table trained on the
            // actual scene (subsequent frames reuse it in O(1) via 3D LUT with
            // zero per-frame 768-byte local palette overhead).
            let mut encoder: Option<gif::Encoder<BufWriter<File>>> = None;
            let mut global_quant: Option<GifPaletteQuantizer> = None;

            // 1-frame pending buffer so every frame receives its true display
            // duration (in centiseconds) and static frames merge into the
            // previous frame's delay with zero bytes written.
            let mut pending: Option<(gif::Frame<'static>, Instant)> = None;
            let mut prev_full_rgba: Option<Vec<u8>> = None;

            while !stop_bg.load(Ordering::Relaxed) {
                let Some(raw) = stream.recv_timeout(Duration::from_millis(60)) else {
                    continue;
                };
                if raw.size.width != out_w || raw.size.height != out_h {
                    continue;
                }
                if let Some((_, started_at)) = &pending
                    && started_at.elapsed() < frame_interval
                {
                    continue;
                }

                let now = Instant::now();
                let next_frame = if let (Some(prev), Some(quant)) =
                    (prev_full_rgba.as_ref(), global_quant.as_mut())
                {
                    match compute_gif_delta_patch(
                        prev,
                        &raw.rgba,
                        out_w,
                        out_h,
                        GIF_DELTA_THRESHOLD,
                    ) {
                        None => {
                            // Visually identical frame: skip writing and let
                            // `pending`'s elapsed time continue accumulating.
                            continue;
                        }
                        Some(patch) => build_quantized_gif_frame(
                            quant,
                            &patch.rgba,
                            patch.width,
                            patch.height,
                            patch.left,
                            patch.top,
                        ),
                    }
                } else {
                    let mut quant = GifPaletteQuantizer::from_rgba(&raw.rgba);
                    let file = File::create(&path_bg).map_err(|e| e.to_string())?;
                    let writer = BufWriter::new(file);
                    let mut enc =
                        gif::Encoder::new(writer, out_w as u16, out_h as u16, quant.palette_rgb())
                            .map_err(|e| e.to_string())?;
                    enc.set_repeat(gif::Repeat::Infinite)
                        .map_err(|e| e.to_string())?;
                    let first_frame = build_quantized_gif_frame(
                        &mut quant,
                        &raw.rgba,
                        out_w as u16,
                        out_h as u16,
                        0,
                        0,
                    );
                    encoder = Some(enc);
                    global_quant = Some(quant);
                    first_frame
                };

                if let Some((mut prev_frame, started_at)) = pending.take()
                    && let Some(enc) = encoder.as_mut()
                {
                    let cs =
                        (now.duration_since(started_at).as_millis() / 10).clamp(4, 6000) as u16;
                    prev_frame.delay = cs;
                    enc.write_frame(&prev_frame).map_err(|e| e.to_string())?;
                }

                prev_full_rgba = Some(raw.rgba);
                pending = Some((next_frame, now));
            }

            // Flush final pending frame with its true hold duration.
            if let Some((mut last_frame, started_at)) = pending.take()
                && let Some(enc) = encoder.as_mut()
            {
                let cs = (started_at.elapsed().as_millis() / 10).clamp(6, 6000) as u16;
                last_frame.delay = cs;
                enc.write_frame(&last_frame).map_err(|e| e.to_string())?;
            }

            stream.stop();
            if encoder.is_none() {
                return Err("no GIF frames captured".to_string());
            }
            Ok(())
        })
        .map_err(|e| PlatformError::Backend(format!("failed to spawn GIF encoder thread: {e}")))?;

    Ok(MacGifRecording {
        stop_flag,
        worker: Some(worker),
        output_path,
    })
}

impl ActiveRecording for MacGifRecording {
    fn stop(mut self: Box<Self>) -> Result<PathBuf, PlatformError> {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(msg)) => {
                    return Err(PlatformError::Backend(format!("GIF encoder failed: {msg}")));
                }
                Err(_) => {
                    return Err(PlatformError::Backend(
                        "GIF encoder thread panicked".to_string(),
                    ));
                }
            }
        }
        Ok(self.output_path.clone())
    }

    fn cancel(mut self: Box<Self>) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.output_path);
    }
}

impl Drop for MacGifRecording {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// Decodes up to `max_frames` RGBA8 preview frames from a recorded `.mp4` or
/// `.gif` file, invoking `on_frame` immediately as each frame is decoded so
/// Frame 0 appears on screen in < 100ms while remaining frames stream in.
///
/// Returns the exact total media duration in milliseconds (from `AVAsset` for
/// MP4, or summed frame delays across all frames for GIF) so the preview
/// timeline and Trim handles stay accurately calibrated.
pub fn load_recording_preview_stream(
    path: &Path,
    max_width: u32,
    max_frames: usize,
    mut on_frame: impl FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "gif" {
        decode_gif_preview_stream(path, max_frames, &mut on_frame)
    } else {
        decode_mp4_preview_stream(path, max_width, max_frames, &mut on_frame)
    }
}

/// Convenience wrapper collecting all decoded preview frames into a `Vec`.
pub fn load_recording_preview_frames(
    path: &Path,
    max_width: u32,
    max_frames: usize,
) -> Result<Vec<PreviewFrame>, PlatformError> {
    let mut frames = Vec::new();
    load_recording_preview_stream(path, max_width, max_frames, |frame| {
        frames.push(frame);
        true
    })?;
    Ok(frames)
}

fn decode_gif_preview_stream(
    path: &Path,
    max_frames: usize,
    on_frame: &mut dyn FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    let file = File::open(path)
        .map_err(|e| PlatformError::Backend(format!("failed to open GIF for preview: {e}")))?;
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = opts
        .read_info(file)
        .map_err(|e| PlatformError::Backend(format!("failed to decode GIF header: {e}")))?;

    let w = u32::from(decoder.width());
    let h = u32::from(decoder.height());
    if w == 0 || h == 0 {
        return Ok(0);
    }

    let mut canvas = vec![0u8; (w as usize) * (h as usize) * 4];
    let mut count = 0usize;
    let mut total_ms = 0u64;
    let mut consumer_alive = true;

    while let Some(frame) = decoder
        .read_next_frame()
        .map_err(|e| PlatformError::Backend(format!("failed to decode GIF frame: {e}")))?
    {
        let delay_ms = (u64::from(frame.delay) * 10).max(20);
        total_ms = total_ms.saturating_add(delay_ms);

        if !consumer_alive {
            break;
        }
        if count >= max_frames {
            continue;
        }
        let fw = usize::from(frame.width);
        let fh = usize::from(frame.height);
        let fl = usize::from(frame.left);
        let ft = usize::from(frame.top);
        for y in 0..fh {
            let dst_y = ft + y;
            if dst_y >= h as usize {
                break;
            }
            for x in 0..fw {
                let dst_x = fl + x;
                if dst_x >= w as usize {
                    break;
                }
                let src_idx = (y * fw + x) * 4;
                let dst_idx = (dst_y * (w as usize) + dst_x) * 4;
                if frame.buffer[src_idx + 3] > 0 {
                    canvas[dst_idx..dst_idx + 4]
                        .copy_from_slice(&frame.buffer[src_idx..src_idx + 4]);
                }
            }
        }
        let keep_going = on_frame(PreviewFrame {
            size: PhysicalSize::new(w, h),
            rgba: canvas.clone(),
            delay_ms: delay_ms.max(20),
        });
        count += 1;
        if !keep_going {
            consumer_alive = false;
        }
    }
    Ok(total_ms)
}

fn decode_mp4_preview_stream(
    path: &Path,
    max_width: u32,
    max_frames: usize,
    on_frame: &mut dyn FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    objc2::rc::autoreleasepool(|_| {
        decode_mp4_preview_stream_inner(path, max_width, max_frames, on_frame)
    })
}

fn decode_mp4_preview_stream_inner(
    path: &Path,
    max_width: u32,
    max_frames: usize,
    on_frame: &mut dyn FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    let ns_path = NSString::from_str(&path.to_string_lossy());
    let url = NSURL::fileURLWithPath(&ns_path);
    let max_dim = f64::from(max_width.max(320));

    // SAFETY: `AVURLAsset` and `AVAssetImageGenerator` are standard thread-safe
    // AVFoundation classes; `copyCGImageAtTime_actualTime_error` returns a
    // retained `CGImage` when successful.
    unsafe {
        let asset = AVURLAsset::assetWithURL(&url);
        let asset_ref: &AVAsset = &asset;
        #[allow(deprecated)]
        let duration_cm = asset_ref.duration();
        let duration_secs = if duration_cm.timescale > 0 {
            (duration_cm.value as f64 / f64::from(duration_cm.timescale)).max(0.1)
        } else {
            1.0
        };

        let generator = AVAssetImageGenerator::assetImageGeneratorWithAsset(asset_ref);
        generator.setAppliesPreferredTrackTransform(true);
        generator.setMaximumSize(CGSize::new(max_dim, max_dim));
        let tolerance = CMTime {
            value: 60, // ±0.1s at timescale 600 for fast keyframe-assisted preview seeking
            timescale: 600,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        generator.setRequestedTimeToleranceBefore(tolerance);
        generator.setRequestedTimeToleranceAfter(tolerance);

        let target_count = ((duration_secs * 8.0).ceil() as usize).clamp(1, max_frames.max(1));
        let step_secs = if target_count > 1 {
            duration_secs / (target_count as f64)
        } else {
            0.0
        };
        let delay_ms = ((step_secs * 1000.0).round() as u64).clamp(80, 500);

        for i in 0..target_count {
            let t_secs = (i as f64) * step_secs;
            let req_time = CMTime {
                value: (t_secs * 600.0).round() as i64,
                timescale: 600,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            };
            let keep_going = objc2::rc::autoreleasepool(|_| {
                #[allow(deprecated)]
                let cg_res =
                    generator.copyCGImageAtTime_actualTime_error(req_time, std::ptr::null_mut());
                let Ok(cg_img) = cg_res else {
                    return true;
                };
                let w = CGImage::width(Some(&cg_img)) as u32;
                let h = CGImage::height(Some(&cg_img)) as u32;
                if w == 0 || h == 0 {
                    return true;
                }
                let phys = PhysicalSize::new(w, h);
                if let Ok((mut pixels, _)) = cg_image_to_bgra(&cg_img, phys) {
                    swap_red_blue_in_place(&mut pixels);
                    return on_frame(PreviewFrame {
                        size: phys,
                        rgba: pixels,
                        delay_ms,
                    });
                }
                true
            });
            if !keep_going {
                break;
            }
        }
        Ok((duration_secs * 1_000.0).round().max(1.0) as u64)
    }
}

/// Trims a recorded `.mp4` or `.gif` file to `[start_ms, end_ms]` and writes
/// the result to `dst_path`.
///
/// - **MP4**: Uses `AVAssetExportSession` with `AVAssetExportPresetPassthrough`
///   for near-instant, lossless remux trimming (falling back to
///   `AVAssetExportPresetHighestQuality` if needed).
/// - **GIF**: Composites full canvas frames so delta-encoded GIFs never corrupt
///   at cut boundaries, then re-encodes frames overlapping `[start_ms, end_ms]`
///   using `compute_gif_delta_patch`.
pub fn trim_recording(
    src_path: &Path,
    dst_path: &Path,
    format: RecordingFormat,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    if end_ms <= start_ms {
        return Err(PlatformError::Backend(
            "invalid trim range: end must exceed start".into(),
        ));
    }
    match format {
        RecordingFormat::Mp4 => trim_mp4(src_path, dst_path, start_ms, end_ms),
        RecordingFormat::Gif => trim_gif(src_path, dst_path, start_ms, end_ms),
    }
}

fn trim_mp4(
    src_path: &Path,
    dst_path: &Path,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    objc2::rc::autoreleasepool(|_| trim_mp4_inner(src_path, dst_path, start_ms, end_ms))
}

fn trim_mp4_inner(
    src_path: &Path,
    dst_path: &Path,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    use objc2_av_foundation::{
        AVAsset, AVAssetExportPresetHighestQuality, AVAssetExportPresetPassthrough,
        AVAssetExportSession, AVAssetExportSessionStatus, AVFileTypeMPEG4, AVURLAsset,
    };
    use objc2_core_media::{CMTime, CMTimeFlags, CMTimeRange};

    let src_ns = NSString::from_str(&src_path.to_string_lossy());
    let src_url = NSURL::fileURLWithPath(&src_ns);
    let dst_ns = NSString::from_str(&dst_path.to_string_lossy());
    let dst_url = NSURL::fileURLWithPath(&dst_ns);

    let start = CMTime {
        value: (start_ms as i64) * 600 / 1000,
        timescale: 600,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    };
    let duration = CMTime {
        value: ((end_ms - start_ms) as i64) * 600 / 1000,
        timescale: 600,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    };
    let range = CMTimeRange { start, duration };

    let run_export = |asset_ref: &AVAsset, preset: &NSString| -> Result<(), PlatformError> {
        if dst_path.exists() {
            let _ = std::fs::remove_file(dst_path);
        }
        // SAFETY: Standard AVFoundation `AVAssetExportSession` usage on a
        // background thread; completion block signals via `sync_channel`.
        unsafe {
            let session =
                AVAssetExportSession::exportSessionWithAsset_presetName(asset_ref, preset)
                    .ok_or_else(|| {
                        PlatformError::Backend(
                            "failed to create AVAssetExportSession for MP4 trim".into(),
                        )
                    })?;

            session.setOutputURL(Some(&dst_url));
            session.setOutputFileType(AVFileTypeMPEG4);
            session.setShouldOptimizeForNetworkUse(true);
            session.setTimeRange(range);

            let (tx, rx) = mpsc::sync_channel::<()>(1);
            let tx_slot = Mutex::new(Some(tx));
            let block = RcBlock::new(move || {
                if let Ok(mut guard) = tx_slot.lock()
                    && let Some(sender) = guard.take()
                {
                    let _ = sender.send(());
                }
            });
            #[allow(deprecated)]
            session.exportAsynchronouslyWithCompletionHandler(&block);

            rx.recv_timeout(Duration::from_secs(60))
                .map_err(|_| PlatformError::Backend("MP4 trim export timed out".into()))?;

            let status = session.status();
            if status == AVAssetExportSessionStatus::Completed {
                Ok(())
            } else {
                let reason = session
                    .error()
                    .map_or_else(|| format!("status {:?}", status), |e| e.to_string());
                Err(PlatformError::Backend(format!("MP4 trim failed: {reason}")))
            }
        }
    };

    // SAFETY: `AVURLAsset` creation is safe on a background thread.
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&src_url, None) };
    let asset_ref: &AVAsset = &asset;

    // Try fast lossless Passthrough first; if async export fails at runtime,
    // fall back to hardware-accelerated re-encoding (`HighestQuality`).
    // SAFETY: `AVAssetExportPreset*` are immutable AVFoundation string constants.
    let (passthrough, highest) = unsafe {
        (
            AVAssetExportPresetPassthrough,
            AVAssetExportPresetHighestQuality,
        )
    };
    match run_export(asset_ref, passthrough) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            tracing::warn!(
                error = %first_err,
                "MP4 passthrough trim failed; falling back to HighestQuality re-encode"
            );
            run_export(asset_ref, highest)
        }
    }
}

fn trim_gif(
    src_path: &Path,
    dst_path: &Path,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    let file = File::open(src_path)
        .map_err(|e| PlatformError::Backend(format!("failed to open GIF for trim: {e}")))?;
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = opts
        .read_info(file)
        .map_err(|e| PlatformError::Backend(format!("failed to decode GIF header: {e}")))?;

    let w = decoder.width();
    let h = decoder.height();
    if w == 0 || h == 0 {
        return Err(PlatformError::Backend("empty GIF dimensions".into()));
    }

    let mut canvas = vec![0u8; usize::from(w) * usize::from(h) * 4];
    let mut kept: Vec<(Vec<u8>, u16)> = Vec::new();
    let mut cursor_ms = 0u64;

    while let Some(frame) = decoder
        .read_next_frame()
        .map_err(|e| PlatformError::Backend(format!("failed to decode GIF frame: {e}")))?
    {
        let fw = usize::from(frame.width);
        let fh = usize::from(frame.height);
        let fl = usize::from(frame.left);
        let ft = usize::from(frame.top);
        for y in 0..fh {
            let dst_y = ft + y;
            if dst_y >= usize::from(h) {
                break;
            }
            for x in 0..fw {
                let dst_x = fl + x;
                if dst_x >= usize::from(w) {
                    break;
                }
                let src_idx = (y * fw + x) * 4;
                let dst_idx = (dst_y * usize::from(w) + dst_x) * 4;
                if frame.buffer[src_idx + 3] > 0 {
                    canvas[dst_idx..dst_idx + 4]
                        .copy_from_slice(&frame.buffer[src_idx..src_idx + 4]);
                }
            }
        }
        let delay_cs = frame.delay.max(2);
        let frame_dur_ms = u64::from(delay_cs) * 10;
        let frame_end_ms = cursor_ms + frame_dur_ms;
        if frame_end_ms > start_ms && cursor_ms < end_ms {
            kept.push((canvas.clone(), delay_cs));
        }
        cursor_ms = frame_end_ms;
    }

    if kept.is_empty() {
        return Err(PlatformError::Backend(
            "no GIF frames remained in selected trim range".into(),
        ));
    }

    let mut global_quant = GifPaletteQuantizer::from_rgba(&kept[0].0);
    let out_file = File::create(dst_path)
        .map_err(|e| PlatformError::Backend(format!("failed to create trimmed GIF: {e}")))?;
    let mut encoder = gif::Encoder::new(out_file, w, h, global_quant.palette_rgb())
        .map_err(|e| PlatformError::Backend(format!("failed to create GIF encoder: {e}")))?;
    encoder
        .set_repeat(gif::Repeat::Infinite)
        .map_err(|e| PlatformError::Backend(format!("failed to set GIF repeat: {e}")))?;

    let mut prev_full: Option<Vec<u8>> = None;
    let mut pending: Option<gif::Frame<'static>> = None;
    for (rgba, delay_cs) in kept {
        if let Some(ref prev) = prev_full {
            let Some(patch) = compute_gif_delta_patch(prev, &rgba, u32::from(w), u32::from(h), 4)
            else {
                // Static frame: merge its duration into the pending frame so
                // trimmed GIFs never speed up across unchanged regions.
                if let Some(p) = pending.as_mut() {
                    p.delay = p.delay.saturating_add(delay_cs).min(6_000);
                }
                continue;
            };
            if let Some(prev_out) = pending.take() {
                encoder.write_frame(&prev_out).map_err(|e| {
                    PlatformError::Backend(format!("failed to write trimmed GIF: {e}"))
                })?;
            }
            let mut gframe = build_quantized_gif_frame(
                &mut global_quant,
                &patch.rgba,
                patch.width,
                patch.height,
                patch.left,
                patch.top,
            );
            gframe.delay = delay_cs;
            pending = Some(gframe);
            prev_full = Some(rgba);
        } else {
            let mut gframe = build_quantized_gif_frame(&mut global_quant, &rgba, w, h, 0, 0);
            gframe.delay = delay_cs;
            pending = Some(gframe);
            prev_full = Some(rgba);
        }
    }
    if let Some(last_frame) = pending {
        encoder
            .write_frame(&last_frame)
            .map_err(|e| PlatformError::Backend(format!("failed to write trimmed GIF: {e}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_trim_and_preview_decode_round_trip() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let src = dir.join(format!("captr-test-src-{pid}.gif"));
        let dst = dir.join(format!("captr-test-dst-{pid}.gif"));

        // Write a 4-frame delta-encoded GIF (each frame 500ms = 50cs, total 2000ms).
        {
            let file = File::create(&src).expect("create test gif");
            let mut enc = gif::Encoder::new(file, 8, 8, &[]).expect("gif encoder");
            let mut prev: Option<Vec<u8>> = None;
            for step in 0..4u8 {
                let mut rgba = vec![40u8; 8 * 8 * 4];
                for px in rgba.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
                // Paint a distinct colored pixel per frame.
                let i = (usize::from(step) * 8 + usize::from(step)) * 4;
                rgba[i] = 250;
                rgba[i + 1] = step * 60;
                rgba[i + 2] = 20;

                if let Some(ref p) = prev {
                    let mut patch = compute_gif_delta_patch(p, &rgba, 8, 8, 2).expect("patch");
                    let mut f =
                        gif::Frame::from_rgba_speed(patch.width, patch.height, &mut patch.rgba, 10);
                    f.left = patch.left;
                    f.top = patch.top;
                    f.delay = 50;
                    f.dispose = gif::DisposalMethod::Keep;
                    enc.write_frame(&f).expect("write delta frame");
                } else {
                    let mut first = rgba.clone();
                    let mut f = gif::Frame::from_rgba_speed(8, 8, &mut first, 10);
                    f.delay = 50;
                    f.dispose = gif::DisposalMethod::Keep;
                    enc.write_frame(&f).expect("write first frame");
                }
                prev = Some(rgba);
            }
        }

        // Trim middle window [500ms, 1500ms] -> should keep frames 1 and 2 (2 frames, 1000ms).
        trim_recording(&src, &dst, RecordingFormat::Gif, 500, 1500).expect("trim gif");
        let mut decoded_frames = Vec::new();
        let total_ms = load_recording_preview_stream(&dst, 960, 16, |f| {
            decoded_frames.push(f);
            true
        })
        .expect("decode trimmed gif");
        assert_eq!(decoded_frames.len(), 2);
        assert_eq!(decoded_frames[0].size, PhysicalSize::new(8, 8));
        assert_eq!(total_ms, 1_000);

        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dst);
    }

    #[test]
    fn gif_trim_preserves_static_frame_duration() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let src = dir.join(format!("captr-test-static-src-{pid}.gif"));
        let dst = dir.join(format!("captr-test-static-dst-{pid}.gif"));

        // Write 3 identical frames of 400ms (40cs) each -> total 1200ms.
        {
            let file = File::create(&src).expect("create static gif");
            let mut enc = gif::Encoder::new(file, 8, 8, &[]).expect("gif encoder");
            for _ in 0..3 {
                let mut rgba = vec![80u8; 8 * 8 * 4];
                for px in rgba.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
                let mut f = gif::Frame::from_rgba_speed(8, 8, &mut rgba, 10);
                f.delay = 40;
                f.dispose = gif::DisposalMethod::Keep;
                enc.write_frame(&f).expect("write frame");
            }
        }

        trim_recording(&src, &dst, RecordingFormat::Gif, 0, 1200).expect("trim static gif");
        let total_ms = load_recording_preview_stream(&dst, 960, 16, |_| true)
            .expect("decode trimmed static gif");
        assert_eq!(total_ms, 1_200);

        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&dst);
    }
}
