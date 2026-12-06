//! Micro-benchmarks for Captr's pixel hot paths (run with `cargo bench -p captr-core`).

use std::hint::black_box;

use captr_core::coords::{PhysicalRect, PhysicalSize};
use captr_core::image::{PixelFormat, RgbaImageData, crop_to_rgba, rgba_to_bgra};
use captr_core::scroll::ScrollStitcher;
use criterion::{Criterion, criterion_group, criterion_main};

/// Deterministic pseudo-random RGBA buffer (no `rand` dependency).
fn noise(width: u32, height: u32, seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761).max(1);
    (0..width as usize * height as usize * 4)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state & 0xFF) as u8
        })
        .collect()
}

fn bench_pixels(c: &mut Criterion) {
    // 2560x1600 ≈ a Retina 1280x800 selection frame.
    let (w, h) = (2560, 1600);
    let frame = noise(w, h, 7);
    let size = PhysicalSize::new(w, h);

    c.bench_function("rgba_to_bgra_2560x1600", |b| {
        b.iter(|| rgba_to_bgra(black_box(&frame)));
    });

    c.bench_function("crop_to_rgba_1200x800_from_2560x1600", |b| {
        let rect = PhysicalRect::new(200, 100, 1200, 800);
        b.iter(|| crop_to_rgba(black_box(&frame), size, PixelFormat::Bgra8, rect));
    });

    c.bench_function("scroll_append_frame_1200x800", |b| {
        let (fw, fh) = (1200, 800);
        let first = RgbaImageData {
            size: PhysicalSize::new(fw, fh),
            rgba: noise(fw, fh, 1),
        };
        let next = RgbaImageData {
            size: PhysicalSize::new(fw, fh),
            rgba: noise(fw, fh, 2),
        };
        b.iter_batched(
            || ScrollStitcher::new(&first),
            |mut stitcher| stitcher.append_frame(black_box(&next)),
            criterion::BatchSize::LargeInput,
        );
    });
}

criterion_group!(benches, bench_pixels);
criterion_main!(benches);
