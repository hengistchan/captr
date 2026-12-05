//! Inline frosted-glass capsule toolbar docked beneath the active selection.
//!
//! Uses uniform `15×15px` Lucide vector SVG icons inside `28×28px` rounded
//! buttons for crisp visual weight across Retina displays.

use captr_core::annotation::{AnnotationStyle, AnnotationTool, compute_toolbar_origin};
use captr_core::coords::{LogicalRect, LogicalSize};
use captr_core::image::RgbaColor;
use captr_core::settings::ResolvedLanguage;
use gpui_kit::{
    App, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, rgba, svg,
};

use super::CaptureOverlayView;
use super::canvas::pack_rgba;
use crate::i18n::{fmt_copy_count, strings};

const PRESET_COLORS: [RgbaColor; 5] = [
    RgbaColor::new(239, 68, 68, 255),   // Red
    RgbaColor::new(245, 158, 11, 255),  // Amber
    RgbaColor::new(56, 189, 248, 255),  // Sky
    RgbaColor::new(34, 197, 94, 255),   // Emerald
    RgbaColor::new(248, 250, 252, 255), // White
];

/// Renders the compact frosted-glass capsule toolbar docked flush-right beneath
/// `selection` (flipping cleanly above or inside when near screen edges).
#[allow(clippy::too_many_arguments)]
pub fn render_inline_toolbar(
    selection: LogicalRect,
    display_size: LogicalSize,
    active_tool: AnnotationTool,
    style: AnnotationStyle,
    can_undo: bool,
    can_redo: bool,
    ocr_active: bool,
    ocr_has_results: bool,
    ocr_selected_count: usize,
    lang: ResolvedLanguage,
    cx: &mut Context<CaptureOverlayView>,
) -> impl IntoElement {
    let t = strings(lang);
    let show_style_row = !ocr_active
        && matches!(
            active_tool,
            AnnotationTool::Arrow | AnnotationTool::Rectangle
        );
    let toolbar_h = 40.0;
    let est_w = if show_style_row { 510.0 } else { 360.0 };
    let origin =
        compute_toolbar_origin(selection, display_size, LogicalSize::new(est_w, toolbar_h));

    // Pin the capsule's right edge flush with `selection.max_x()` (clamped to
    // screen edges) so it aligns pixel-perfectly regardless of label width.
    let right_edge = selection
        .max_x()
        .clamp(est_w + 8.0, (display_size.width - 8.0).max(est_w + 8.0));
    let right_inset = (display_size.width - right_edge).max(8.0) as f32;

    let stroke_label = if style.stroke_width < 2.5 {
        "S"
    } else if style.stroke_width < 4.5 {
        "M"
    } else {
        "L"
    };

    let mut capsule = div()
        .id("captr-inline-toolbar")
        .absolute()
        .right(px(right_inset))
        .top(px(origin.y as f32))
        .flex()
        .items_center()
        .gap(px(3.0))
        .px(px(7.0))
        .py(px(5.0))
        .rounded(px(12.0))
        .bg(rgba(0x0F172AE8))
        .border_1()
        .border_color(rgba(0xFFFFFF2E))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(toolbar_icon_btn(
            "tool-arrow",
            "icons/arrow-up-right.svg",
            active_tool == AnnotationTool::Arrow,
            true,
            cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Arrow, cx)),
        ))
        .child(toolbar_icon_btn(
            "tool-rect",
            "icons/square.svg",
            active_tool == AnnotationTool::Rectangle,
            true,
            cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Rectangle, cx)),
        ))
        .child(toolbar_mosaic_btn(
            active_tool == AnnotationTool::Mosaic,
            cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Mosaic, cx)),
        ));

    if show_style_row {
        capsule = capsule.child(toolbar_divider());
        for (idx, preset) in PRESET_COLORS.iter().copied().enumerate() {
            let active = style.color == preset;
            capsule = capsule.child(
                div()
                    .id(("color-swatch", idx))
                    .w(px(20.0))
                    .h(px(20.0))
                    .rounded(px(10.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(if active {
                        rgba(0xFFFFFFFF)
                    } else {
                        rgba(0x00000000)
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_color(preset, cx)))
                    .child(
                        div()
                            .w(px(13.0))
                            .h(px(13.0))
                            .rounded(px(7.0))
                            .bg(rgba(pack_rgba(preset)))
                            .border_1()
                            .border_color(rgba(0xFFFFFF29)),
                    ),
            );
        }
        capsule = capsule.child(toolbar_text_btn(
            "tool-stroke",
            stroke_label,
            false,
            true,
            cx.listener(|this, _, _, cx| this.cycle_stroke_width(cx)),
        ));
    }

    capsule
        .child(toolbar_divider())
        .child(toolbar_icon_btn(
            "action-undo",
            "icons/undo-2.svg",
            false,
            can_undo,
            cx.listener(|this, _, _, cx| this.undo(cx)),
        ))
        .child(toolbar_icon_btn(
            "action-redo",
            "icons/redo-2.svg",
            false,
            can_redo,
            cx.listener(|this, _, _, cx| this.redo(cx)),
        ))
        .child(toolbar_divider())
        .child(toolbar_icon_label_btn(
            "action-ocr",
            "icons/scan-text.svg",
            t.tb_ocr,
            ocr_active,
            cx.listener(|this, _, _, cx| this.toggle_ocr(cx)),
        ))
        .child(toolbar_icon_btn(
            "action-pin",
            "icons/pin.svg",
            false,
            true,
            cx.listener(|this, _, _, cx| this.pin_selection_and_close(cx)),
        ))
        .child(toolbar_icon_btn(
            "action-save",
            "icons/download.svg",
            false,
            true,
            cx.listener(|this, _, _, cx| this.save_selection_and_close(cx)),
        ))
        .child({
            let copy_label = if ocr_active && ocr_has_results {
                if ocr_selected_count > 0 {
                    fmt_copy_count(lang, ocr_selected_count)
                } else {
                    t.tb_copy_text.to_string()
                }
            } else {
                t.tb_copy.to_string()
            };
            div()
                .id("action-copy")
                .h(px(28.0))
                .px(px(10.0))
                .rounded(px(8.0))
                .bg(rgba(0x0284C7FF))
                .hover(|s| s.bg(rgba(0x0EA5E9FF)))
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_color(rgba(0xFFFFFFFF))
                .text_xs()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if ocr_active && ocr_has_results {
                        this.copy_ocr_text(false, cx);
                    } else {
                        this.copy_selection_and_close(cx);
                    }
                }))
                .child(
                    svg()
                        .path("icons/copy.svg")
                        .size(px(13.0))
                        .text_color(rgba(0xFFFFFFFF)),
                )
                .child(copy_label)
        })
}

fn toolbar_mosaic_btn(
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(0x38BDF848)
    } else {
        rgba(0x00000000)
    };
    let solid = if active {
        rgba(0x7DD3FCFF)
    } else {
        rgba(0xF3F4F6FF)
    };
    let faint = if active {
        rgba(0x7DD3FC44)
    } else {
        rgba(0xF3F4F63D)
    };

    // Classic 3×3 checkerboard mosaic icon (14×14px: three 4px cells + two 1px gaps).
    let mut grid = div().w(px(14.0)).h(px(14.0)).flex().flex_col().gap(px(1.0));
    for row in 0..3 {
        let mut r = div().flex().gap(px(1.0));
        for col in 0..3 {
            let color = if (row + col) % 2 == 0 { solid } else { faint };
            r = r.child(div().w(px(4.0)).h(px(4.0)).rounded(px(0.75)).bg(color));
        }
        grid = grid.child(r);
    }

    div()
        .id("tool-mosaic")
        .w(px(28.0))
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .bg(bg)
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0xFFFFFF1A)))
        .on_click(on_click)
        .child(grid)
}

fn toolbar_icon_btn(
    id: &'static str,
    icon_path: &'static str,
    active: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(0x38BDF848)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(0x9CA3AF4D)
    } else if active {
        rgba(0x7DD3FCFF)
    } else {
        rgba(0xF3F4F6FF)
    };

    let mut el = div()
        .id(id)
        .w(px(28.0))
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .bg(bg)
        .child(svg().path(icon_path).size(px(15.0)).text_color(fg));

    if enabled {
        el = el
            .cursor_pointer()
            .hover(|s| s.bg(rgba(0xFFFFFF1A)))
            .on_click(on_click);
    }
    el
}

fn toolbar_icon_label_btn(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(0x38BDF848)
    } else {
        rgba(0x00000000)
    };
    let fg = if active {
        rgba(0x7DD3FCFF)
    } else {
        rgba(0xF3F4F6FF)
    };

    div()
        .id(id)
        .h(px(28.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .rounded(px(7.0))
        .bg(bg)
        .hover(|s| s.bg(rgba(0xFFFFFF1A)))
        .text_color(fg)
        .text_xs()
        .cursor_pointer()
        .on_click(on_click)
        .child(svg().path(icon_path).size(px(14.0)).text_color(fg))
        .child(label)
}

fn toolbar_text_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(0x38BDF848)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(0x9CA3AF4D)
    } else if active {
        rgba(0x7DD3FCFF)
    } else {
        rgba(0xF3F4F6FF)
    };

    let mut el = div()
        .id(id)
        .h(px(28.0))
        .px(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .child(label);

    if enabled {
        el = el
            .cursor_pointer()
            .hover(|s| s.bg(rgba(0xFFFFFF1A)))
            .on_click(on_click);
    }
    el
}

fn toolbar_divider() -> impl IntoElement {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(2.0))
        .bg(rgba(0xFFFFFF22))
}
