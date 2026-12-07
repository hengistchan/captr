use super::*;

fn synthetic_tall_page(w: u32, h: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(w as usize * h as usize * 4);
    for y in 0..h {
        // Unique non-repeating pattern per row so alignment is unambiguous.
        let r = ((y * 7) % 251) as u8;
        let g = ((y * 13 + 40) % 251) as u8;
        let b = ((y * 19 + 90) % 251) as u8;
        for x in 0..w {
            let dx = (x % 17) as u8;
            buf.extend_from_slice(&[r.wrapping_add(dx), g, b, 255]);
        }
    }
    buf
}

fn slice_frame(tall: &[u8], w: u32, y_offset: u32, frame_h: u32) -> RgbaImageData {
    let row_bytes = w as usize * 4;
    let start = y_offset as usize * row_bytes;
    let end = start + frame_h as usize * row_bytes;
    RgbaImageData {
        size: PhysicalSize::new(w, frame_h),
        rgba: tall[start..end].to_vec(),
    }
}

/// Creates a realistic white-background document page (~80% white with dark
/// text-like horizontal bars at irregular heights).
fn synthetic_document_page(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![255_u8; w as usize * h as usize * 4];
    for y in 0..h {
        if (y % 28) < 6 {
            let line_id = y / 28;
            let line_start = ((line_id * 17) % (w / 4).max(1)).min(w - 1);
            let line_end = (w * 3 / 4 + (line_id * 29) % (w / 4).max(1)).min(w);
            for x in line_start..line_end {
                if ((x + line_id * 11) % 23) < 16 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    let shade = (30 + (line_id * 19 + x * 3) % 70) as u8;
                    buf[idx] = shade;
                    buf[idx + 1] = shade;
                    buf[idx + 2] = shade;
                }
            }
        }
    }
    buf
}

#[test]
fn scroll_stitcher_aligns_overlapping_frames_and_rejects_duplicates() {
    let tall = synthetic_tall_page(80, 260);
    let f0 = slice_frame(&tall, 80, 0, 120);
    let f1 = slice_frame(&tall, 80, 50, 120);
    let f2 = slice_frame(&tall, 80, 110, 120);

    let mut stitcher = ScrollStitcher::new(&f0);
    assert_eq!(stitcher.append_frame(&f0), ScrollAppendOutcome::NoScroll);
    assert_eq!(
        stitcher.append_frame(&f1),
        ScrollAppendOutcome::Stitched {
            added_rows: 50,
            total_height: 170,
        }
    );
    assert_eq!(
        stitcher.append_frame(&f2),
        ScrollAppendOutcome::Stitched {
            added_rows: 60,
            total_height: 230,
        }
    );
    assert_eq!(stitcher.frame_count(), 3);

    let stitched = stitcher.into_image();
    assert_eq!(stitched.size, PhysicalSize::new(80, 230));
    assert_eq!(stitched.rgba, tall[..(230 * 80 * 4)]);
}

#[test]
fn scroll_stitcher_supports_upward_and_downward_scrolling() {
    let tall = synthetic_tall_page(80, 260);
    // Start in the middle (y = 60..180), then scroll UP to y = 10..130 and DOWN to y = 110..230.
    let mid = slice_frame(&tall, 80, 60, 120);
    let up = slice_frame(&tall, 80, 10, 120);
    let down = slice_frame(&tall, 80, 110, 120);

    let mut stitcher = ScrollStitcher::new(&mid);
    assert_eq!(
        stitcher.append_frame(&up),
        ScrollAppendOutcome::Stitched {
            added_rows: 50,
            total_height: 170,
        }
    );
    assert_eq!(
        stitcher.append_frame(&down),
        ScrollAppendOutcome::Stitched {
            added_rows: 50,
            total_height: 220,
        }
    );

    let stitched = stitcher.into_image();
    assert_eq!(stitched.size, PhysicalSize::new(80, 220));
    assert_eq!(stitched.rgba, tall[(10 * 80 * 4)..(230 * 80 * 4)]);
}

#[test]
fn stationary_hover_or_cursor_blink_never_triggers_duplicate_stitch() {
    let doc = synthetic_document_page(400, 800);
    let f0 = slice_frame(&doc, 400, 0, 400);
    let mut f_blink = f0.clone();

    for y in 160..180 {
        for x in 120..180 {
            let idx = (y * 400 + x) * 4;
            f_blink.rgba[idx] = 40;
            f_blink.rgba[idx + 1] = 120;
            f_blink.rgba[idx + 2] = 240;
        }
    }

    let mut stitcher = ScrollStitcher::new(&f0);
    let outcome = stitcher.append_frame(&f_blink);
    assert!(
        !matches!(outcome, ScrollAppendOutcome::Stitched { .. }),
        "stationary blink must not stitch duplicates, got {outcome:?}"
    );
    assert_eq!(stitcher.size().height, 400);
}

#[test]
fn trackpad_bounce_back_never_duplicates_already_captured_rows() {
    let doc = synthetic_document_page(400, 1000);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, 400, 0, 300));

    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 120, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 120,
            total_height: 420,
        }
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 240, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 120,
            total_height: 540,
        }
    );

    // Trackpad inertia bounces back inside [0, 240].
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 200, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 170, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(stitcher.size().height, 540);

    // Resume scrolling down to y = 220 (still inside) then y = 300 (60 new rows).
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 220, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 300, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 60,
            total_height: 600,
        }
    );
}

#[test]
fn consecutive_downward_scrolls_preserve_exact_row_invariant_with_sticky_footer() {
    let w = 400_u32;
    let fh = 300_u32;
    let doc = synthetic_document_page(w, 1200);

    let make_frame = |y_offset: u32, footer_h: u32| -> RgbaImageData {
        let mut f = slice_frame(&doc, w, y_offset, fh);
        for y in 0..fh {
            for x in 0..100 {
                let idx = (y as usize * w as usize + x as usize) * 4;
                f.rgba[idx] = 32;
                f.rgba[idx + 1] = 36;
                f.rgba[idx + 2] = 44;
            }
        }
        for y in (fh - footer_h)..fh {
            for x in 0..w {
                let idx = (y as usize * w as usize + x as usize) * 4;
                let stripe = if (x / 16) % 2 == 0 { 50 } else { 210 };
                f.rgba[idx] = stripe;
                f.rgba[idx + 1] = 70;
                f.rgba[idx + 2] = 180;
            }
        }
        f
    };

    let mut stitcher = ScrollStitcher::new(&make_frame(0, 32));
    // Multiple consecutive downward scrolls (even if footer detection varies
    // slightly due to adjacent blank rows or disappears at the page bottom).
    for (step, y_off) in [80_u32, 160, 240, 320, 400].into_iter().enumerate() {
        let footer_h = if step == 3 { 40 } else { 32 };
        let res = stitcher.append_frame(&make_frame(y_off, footer_h));
        assert_eq!(
            res,
            ScrollAppendOutcome::Stitched {
                added_rows: 80,
                total_height: fh + (step as u32 + 1) * 80,
            }
        );
        let snap = stitcher.to_image();
        assert_eq!(
            snap.rgba.len(),
            snap.size.width as usize * snap.size.height as usize * 4,
            "byte length must always match declared physical dimensions"
        );
    }

    let stitched = stitcher.into_image();
    assert_eq!(stitched.size, PhysicalSize::new(w, 700));
    assert_eq!(stitched.rgba.len(), w as usize * 700 * 4);

    // Footer must not be stamped in the middle and must appear once at bottom.
    let mid_idx = (280 * w as usize + 200) * 4;
    assert_ne!(
        (stitched.rgba[mid_idx + 1], stitched.rgba[mid_idx + 2]),
        (70, 180)
    );
    let bot_idx = (690 * w as usize + 200) * 4;
    assert_eq!(
        (stitched.rgba[bot_idx + 1], stitched.rgba[bot_idx + 2]),
        (70, 180)
    );
}

#[test]
fn scroll_down_then_scroll_up_past_origin_stitches_cleanly() {
    let doc = synthetic_document_page(400, 1200);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, 400, 300, 300));

    // Scroll down twice (300 -> 400 -> 500), then smoothly scroll back up past 300 to 200.
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 400, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 100,
            total_height: 400,
        }
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 500, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 100,
            total_height: 500,
        }
    );
    // Scroll back up through already-captured range -> NoScroll.
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 400, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 300, 300)),
        ScrollAppendOutcome::NoScroll
    );
    // Scroll above original start (300 -> 200) -> prepends 100 rows cleanly.
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 200, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 100,
            total_height: 600,
        }
    );

    let stitched = stitcher.into_image();
    assert_eq!(stitched.size, PhysicalSize::new(400, 600));
    assert_eq!(stitched.rgba, doc[(200 * 400 * 4)..(800 * 400 * 4)]);
}

#[test]
fn slow_sub_threshold_scroll_accumulates_without_mismatch() {
    let doc = synthetic_document_page(400, 800);
    let mut stitcher = ScrollStitcher::new(&slice_frame(&doc, 400, 0, 300));

    // 6px per frame: first two frames wait, third frame (18px >= 16px) stitches.
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 6, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 12, 300)),
        ScrollAppendOutcome::NoScroll
    );
    assert_eq!(stitcher.mismatch_count(), 0);
    assert_eq!(
        stitcher.append_frame(&slice_frame(&doc, 400, 18, 300)),
        ScrollAppendOutcome::Stitched {
            added_rows: 18,
            total_height: 318,
        }
    );
}
