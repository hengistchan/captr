//! Inline frosted-glass capsule toolbar docked beneath the active selection.

use captr_core::annotation::{AnnotationStyle, AnnotationTool, compute_toolbar_origin};
use captr_core::coords::{LogicalRect, LogicalSize};
use captr_core::image::RgbaColor;
use gpui_kit::{
    App, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, rgba,
};

use super::CaptureOverlayView;
use super::canvas::pack_rgba;

const PRESET_COLORS: [RgbaColor; 5] = [
    RgbaColor::new(239, 68, 68, 255),   // Red
    RgbaColor::new(245, 158, 11, 255),  // Amber
    RgbaColor::new(56, 189, 248, 255),  // Sky
    RgbaColor::new(34, 197, 94, 255),   // Emerald
    RgbaColor::new(248, 250, 252, 255), // White
];

/// Renders the compact frosted-glass capsule toolbar docked flush-right beneath
/// `selection` (flipping cleanly above or inside when near screen edges).
pub fn render_inline_toolbar(
    selection: LogicalRect,
    display_size: LogicalSize,
    active_tool: AnnotationTool,
    style: AnnotationStyle,
    can_undo: bool,
    can_redo: bool,
    cx: &mut Context<CaptureOverlayView>,
) -> impl IntoElement {
    let show_style_row = matches!(
        active_tool,
        AnnotationTool::Arrow | AnnotationTool::Rectangle
    );
    let toolbar_h = 40.0;
    let est_w = if show_style_row { 520.0 } else { 370.0 };
    let origin =
        compute_toolbar_origin(selection, display_size, LogicalSize::new(est_w, toolbar_h));

    // Pin the capsule's right edge flush with `selection.max_x()` (clamped to
    // screen edges) so it aligns pixel-perfectly regardless of text width.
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
        .gap(px(4.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(12.0))
        .bg(rgba(0x111827E6))
        .border_1()
        .border_color(rgba(0xFFFFFF33))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(toolbar_btn(
            "tool-arrow",
            "↗",
            active_tool == AnnotationTool::Arrow,
            true,
            cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Arrow, cx)),
        ))
        .child(toolbar_btn(
            "tool-rect",
            "□",
            active_tool == AnnotationTool::Rectangle,
            true,
            cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Rectangle, cx)),
        ))
        .child(toolbar_btn(
            "tool-mosaic",
            "▦",
            active_tool == AnnotationTool::Mosaic,
            true,
            cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Mosaic, cx)),
        ));

    if show_style_row {
        capsule = capsule.child(toolbar_divider());
        for (idx, preset) in PRESET_COLORS.iter().copied().enumerate() {
            let active = style.color == preset;
            capsule = capsule.child(
                div()
                    .id(("color-swatch", idx))
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(8.0))
                    .bg(rgba(pack_rgba(preset)))
                    .border_2()
                    .border_color(if active {
                        rgba(0xFFFFFFFF)
                    } else {
                        rgba(0xFFFFFF33)
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_color(preset, cx))),
            );
        }
        capsule = capsule.child(toolbar_btn(
            "tool-stroke",
            stroke_label,
            false,
            true,
            cx.listener(|this, _, _, cx| this.cycle_stroke_width(cx)),
        ));
    }

    capsule
        .child(toolbar_divider())
        .child(toolbar_btn(
            "action-undo",
            "↩",
            false,
            can_undo,
            cx.listener(|this, _, _, cx| this.undo(cx)),
        ))
        .child(toolbar_btn(
            "action-redo",
            "↪",
            false,
            can_redo,
            cx.listener(|this, _, _, cx| this.redo(cx)),
        ))
        .child(toolbar_divider())
        .child(toolbar_btn(
            "action-ocr",
            "OCR",
            false,
            true,
            cx.listener(|this, _, _, cx| {
                this.show_toast("In-selection Apple Vision OCR lands in Stage 4", cx);
            }),
        ))
        .child(toolbar_btn(
            "action-pin",
            "Pin",
            false,
            true,
            cx.listener(|this, _, _, cx| {
                this.show_toast("Smart Pin window lands in Stage 4", cx);
            }),
        ))
        .child(toolbar_btn(
            "action-save",
            "Save",
            false,
            true,
            cx.listener(|this, _, _, cx| this.save_selection_and_close(cx)),
        ))
        .child(
            div()
                .id("action-copy")
                .px(px(12.0))
                .py(px(5.0))
                .rounded(px(8.0))
                .bg(rgba(0x0284C7FF))
                .hover(|s| s.bg(rgba(0x0EA5E9FF)))
                .text_color(rgba(0xFFFFFFFF))
                .text_xs()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.copy_selection_and_close(cx)))
                .child("Copy"),
        )
}

fn toolbar_btn(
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
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(8.0))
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
        .h(px(18.0))
        .mx(px(2.0))
        .bg(rgba(0xFFFFFF24))
}
