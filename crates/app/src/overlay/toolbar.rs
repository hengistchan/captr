//! Inline frosted-glass capsule toolbar docked beneath the active selection,
//! paired with a detached secondary options sub-pill when a drawing tool is
//! active (zero main-toolbar width jump, zero duplicate icons).
//!
//! Design tokens & craft invariants:
//! - Neutral dark graphite surface (`#18181B` @ 92%) + 1px translucent hairline
//! - Zero saturated gradients or "AI purple/blue" chrome; inverted white primary CTA
//! - Exact concentric nested radii: `outer (12px) = inner (8px) + padding (4px)`
//! - Compact desktop hit targets (`30×30px`) with explicit `:active` press feedback
//! - 150ms fast-out entrance and 140ms fast-out secondary sub-pill reveal

use captr_core::annotation::{
    AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle, compute_toolbar_origin,
};
use captr_core::coords::{LogicalRect, LogicalSize};
use captr_core::image::RgbaColor;
use captr_core::settings::ResolvedLanguage;
use gpui_kit::{
    AnimationExt, App, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px, rgba, svg,
};

use super::CaptureOverlayView;
use super::canvas::pack_rgba;
use crate::i18n::{fmt_copy_count, strings};
use crate::tokens::{fast_out_animation, metrics, motion, surface};

const PRESET_COLORS: [RgbaColor; 5] = [
    RgbaColor::new(239, 68, 68, 255),   // Red
    RgbaColor::new(245, 158, 11, 255),  // Amber
    RgbaColor::new(56, 189, 248, 255),  // Sky
    RgbaColor::new(34, 197, 94, 255),   // Emerald
    RgbaColor::new(248, 250, 252, 255), // White
];

/// Renders the compact frosted-glass capsule toolbar docked flush-right beneath
/// `selection`, plus an optional detached secondary options pill directly below
/// (or above when near the bottom display edge).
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
    let show_style_subbar = !ocr_active
        && matches!(
            active_tool,
            AnnotationTool::Arrow | AnnotationTool::Rectangle
        );
    let show_mosaic_subbar = !ocr_active && active_tool == AnnotationTool::Mosaic;
    let has_subbar = show_style_subbar || show_mosaic_subbar;

    let toolbar_h = f64::from(metrics::CAPSULE_BTN_SIZE + metrics::CAPSULE_PAD * 2.0 + 2.0);
    let est_w = 380.0;
    let origin =
        compute_toolbar_origin(selection, display_size, LogicalSize::new(est_w, toolbar_h));

    // Pin the capsule's right edge flush with `selection.max_x()` (clamped to
    // screen edges) so the main bar never jumps horizontally when switching tools.
    let right_edge = selection
        .max_x()
        .clamp(est_w + 8.0, (display_size.width - 8.0).max(est_w + 8.0));
    let right_inset = (display_size.width - right_edge).max(8.0) as f32;

    let copy_label = if ocr_active && ocr_has_results {
        if ocr_selected_count > 0 {
            fmt_copy_count(lang, ocr_selected_count)
        } else {
            t.tb_copy_text.to_string()
        }
    } else {
        t.tb_copy.to_string()
    };

    let main_capsule = div()
        .id("captr-inline-toolbar")
        .flex()
        .items_center()
        .gap(px(2.0))
        .p(px(metrics::CAPSULE_PAD))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .bg(rgba(surface::BG))
        .border_1()
        .border_color(rgba(surface::HAIRLINE))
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
        ))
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
        .child(
            div()
                .id("action-copy")
                .h(px(metrics::CAPSULE_BTN_SIZE))
                .px(px(11.0))
                .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                .bg(rgba(surface::CTA_BG))
                .hover(|s| s.bg(rgba(surface::CTA_HOVER_BG)))
                .active(|s| s.bg(rgba(surface::CTA_PRESS_BG)))
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_color(rgba(surface::CTA_INK))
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
                        .text_color(rgba(surface::CTA_INK)),
                )
                .child(copy_label),
        );

    let subbar_below = origin.y + toolbar_h + 46.0 <= display_size.height - 8.0;
    let mut stack = div()
        .absolute()
        .right(px(right_inset))
        .top(px(if has_subbar && !subbar_below {
            (origin.y - toolbar_h - 6.0).max(8.0) as f32
        } else {
            origin.y as f32
        }))
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.0));

    let subbar_el = if show_style_subbar {
        let stroke_label = if style.stroke_width < 2.5 {
            "S"
        } else if style.stroke_width < 4.5 {
            "M"
        } else {
            "L"
        };
        let mut pill = subbar_shell("captr-style-subbar");
        for (idx, preset) in PRESET_COLORS.iter().copied().enumerate() {
            let active = style.color == preset;
            pill = pill.child(
                div()
                    .id(("color-swatch", idx))
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(12.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(if active {
                        rgba(surface::INK_STRONG)
                    } else {
                        rgba(0x00000000)
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(rgba(surface::HOVER_BG)))
                    .active(|s| s.bg(rgba(surface::PRESS_BG)))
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
        pill = pill.child(toolbar_divider()).child(toolbar_text_btn(
            "tool-stroke",
            stroke_label,
            false,
            true,
            cx.listener(|this, _, _, cx| this.cycle_stroke_width(cx)),
        ));
        Some(pill.with_animation(
            "captr-style-subbar-anim",
            fast_out_animation(motion::SUBBAR_ENTER_MS),
            |el, delta| el.opacity(0.15 + 0.85 * delta),
        ))
    } else if show_mosaic_subbar {
        let size_label = match style.mosaic_draw_mode {
            MosaicDrawMode::Area => {
                if style.mosaic_block_size < 12 {
                    "S"
                } else if style.mosaic_block_size < 18 {
                    "M"
                } else {
                    "L"
                }
            }
            MosaicDrawMode::Brush => {
                if style.brush_radius < 14.0 {
                    "S"
                } else if style.brush_radius < 22.0 {
                    "M"
                } else {
                    "L"
                }
            }
        };
        let pill = subbar_shell("captr-mosaic-subbar")
            // Effect: Pixelate vs Gaussian Blur
            .child(toolbar_text_btn(
                "mosaic-effect-pixel",
                t.tb_mosaic_pixel,
                style.mosaic_style == MosaicStyle::Pixelate,
                true,
                cx.listener(|this, _, _, cx| this.set_mosaic_style(MosaicStyle::Pixelate, cx)),
            ))
            .child(toolbar_icon_label_btn(
                "mosaic-effect-blur",
                "icons/droplet.svg",
                t.tb_mosaic_blur,
                style.mosaic_style == MosaicStyle::GaussianBlur,
                cx.listener(|this, _, _, cx| this.set_mosaic_style(MosaicStyle::GaussianBlur, cx)),
            ))
            .child(toolbar_divider())
            // Draw shape: Area (rectangle) vs Brush (freehand)
            .child(toolbar_icon_label_btn(
                "mosaic-mode-area",
                "icons/square-dashed.svg",
                t.tb_mosaic_area,
                style.mosaic_draw_mode == MosaicDrawMode::Area,
                cx.listener(|this, _, _, cx| this.set_mosaic_draw_mode(MosaicDrawMode::Area, cx)),
            ))
            .child(toolbar_icon_label_btn(
                "mosaic-mode-brush",
                "icons/paintbrush.svg",
                t.tb_mosaic_brush,
                style.mosaic_draw_mode == MosaicDrawMode::Brush,
                cx.listener(|this, _, _, cx| this.set_mosaic_draw_mode(MosaicDrawMode::Brush, cx)),
            ))
            .child(toolbar_divider())
            .child(toolbar_text_btn(
                "mosaic-size",
                size_label,
                false,
                true,
                cx.listener(|this, _, _, cx| this.cycle_mosaic_size(cx)),
            ));
        Some(pill.with_animation(
            "captr-mosaic-subbar-anim",
            fast_out_animation(motion::SUBBAR_ENTER_MS),
            |el, delta| el.opacity(0.15 + 0.85 * delta),
        ))
    } else {
        None
    };

    let animated_main = main_capsule.with_animation(
        "captr-toolbar-enter",
        fast_out_animation(motion::TOOLBAR_ENTER_MS),
        |el, delta| el.opacity(0.15 + 0.85 * delta).mt(px((1.0 - delta) * 4.0)),
    );

    if subbar_below {
        stack = stack.child(animated_main);
        if let Some(sub) = subbar_el {
            stack = stack.child(sub);
        }
    } else {
        if let Some(sub) = subbar_el {
            stack = stack.child(sub);
        }
        stack = stack.child(animated_main);
    }

    stack
}

fn subbar_shell(id: &'static str) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(2.0))
        .p(px(metrics::CAPSULE_PAD))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .bg(rgba(surface::BG))
        .border_1()
        .border_color(rgba(surface::HAIRLINE))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
}

fn toolbar_mosaic_btn(
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(surface::ACTIVE_BG)
    } else {
        rgba(0x00000000)
    };
    let solid = if active {
        rgba(surface::INK_STRONG)
    } else {
        rgba(surface::INK_PRIMARY)
    };
    let faint = if active {
        rgba(0xFFFFFF4D)
    } else {
        rgba(0xF4F4F538)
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
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .border_1()
        .border_color(if active {
            rgba(surface::HAIRLINE_ACTIVE)
        } else {
            rgba(0x00000000)
        })
        .cursor_pointer()
        .hover(|s| s.bg(rgba(surface::HOVER_BG)))
        .active(|s| s.bg(rgba(surface::PRESS_BG)))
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
        rgba(surface::ACTIVE_BG)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(surface::INK_DISABLED)
    } else if active {
        rgba(surface::INK_STRONG)
    } else {
        rgba(surface::INK_PRIMARY)
    };

    let mut el = div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .border_1()
        .border_color(if active {
            rgba(surface::HAIRLINE_ACTIVE)
        } else {
            rgba(0x00000000)
        })
        .child(svg().path(icon_path).size(px(15.0)).text_color(fg));

    if enabled {
        el = el
            .cursor_pointer()
            .hover(|s| s.bg(rgba(surface::HOVER_BG)))
            .active(|s| s.bg(rgba(surface::PRESS_BG)))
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
        rgba(surface::ACTIVE_BG)
    } else {
        rgba(0x00000000)
    };
    let fg = if active {
        rgba(surface::INK_STRONG)
    } else {
        rgba(surface::INK_PRIMARY)
    };

    div()
        .id(id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .border_1()
        .border_color(if active {
            rgba(surface::HAIRLINE_ACTIVE)
        } else {
            rgba(0x00000000)
        })
        .hover(|s| s.bg(rgba(surface::HOVER_BG)))
        .active(|s| s.bg(rgba(surface::PRESS_BG)))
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
        rgba(surface::ACTIVE_BG)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(surface::INK_DISABLED)
    } else if active {
        rgba(surface::INK_STRONG)
    } else {
        rgba(surface::INK_PRIMARY)
    };

    let mut el = div()
        .id(id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .border_1()
        .border_color(if active {
            rgba(surface::HAIRLINE_ACTIVE)
        } else {
            rgba(0x00000000)
        })
        .text_color(fg)
        .text_xs()
        .child(label);

    if enabled {
        el = el
            .cursor_pointer()
            .hover(|s| s.bg(rgba(surface::HOVER_BG)))
            .active(|s| s.bg(rgba(surface::PRESS_BG)))
            .on_click(on_click);
    }
    el
}

fn toolbar_divider() -> impl IntoElement {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .bg(rgba(surface::DIVIDER))
}
