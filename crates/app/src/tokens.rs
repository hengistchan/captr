//! Shared semantic surface tokens, concentric nested radius geometry, and
//! fast-out motion helpers for Captr's floating macOS surfaces (inline capture
//! capsule, dimension badge, toasts, and Smart Pin micro-chrome).
//!
//! Follows Apple / Linear / Raycast neutral monochrome restraint:
//! - Deep neutral graphite surfaces + 1px translucent hairline borders
//! - Zero saturated gradients or "AI purple/blue" chrome
//! - Exact concentric nested radii (`outer_radius = inner_radius + padding`)
//! - Fast-out 140–150ms animations for floating entrances; 0ms for high-frequency
//!   keyboard and scroll actions.

use std::time::Duration;

use gpui_kit::{Animation, BoxShadow, point, px, rgba};

/// Neutral monochrome surface palette for floating dark macOS chrome.
pub mod surface {
    /// Primary frosted dark graphite surface (`#18181B` @ 92% alpha).
    pub const BG: u32 = 0x18181BEB;
    /// Subtle translucent trigger surface (`#18181B` @ 72% alpha).
    pub const BG_SUBTLE: u32 = 0x18181BB8;
    /// 1px outer hairline highlight (`white` @ 14% alpha).
    pub const HAIRLINE: u32 = 0xFFFFFF24;
    /// 1px inner active hairline (`white` @ 16% alpha).
    pub const HAIRLINE_ACTIVE: u32 = 0xFFFFFF29;
    /// 1px vertical toolbar divider (`white` @ 12% alpha).
    pub const DIVIDER: u32 = 0xFFFFFF1F;

    /// Primary icon & label ink (`#F4F4F5`).
    pub const INK_PRIMARY: u32 = 0xF4F4F5FF;
    /// Pure white ink for active states.
    pub const INK_STRONG: u32 = 0xFFFFFFFF;
    /// Secondary muted ink (`#A1A1AA`).
    pub const INK_MUTED: u32 = 0xA1A1AAFF;
    /// Disabled icon ink (`white` @ 24% alpha).
    pub const INK_DISABLED: u32 = 0xFFFFFF3D;

    /// Subtle neutral hover fill (`white` @ 9% alpha).
    pub const HOVER_BG: u32 = 0xFFFFFF17;
    /// Tactile `:active` press fill (`white` @ 18% alpha).
    pub const PRESS_BG: u32 = 0xFFFFFF2E;
    /// Selected tool fill (`white` @ 16% alpha).
    pub const ACTIVE_BG: u32 = 0xFFFFFF29;

    /// Restrained macOS system blue primary CTA surface (`#0A84FF`).
    pub const CTA_BG: u32 = 0x0A84FFFF;
    /// Primary CTA hover surface (`#2292FF`).
    pub const CTA_HOVER_BG: u32 = 0x2292FFFF;
    /// Primary CTA `:active` press surface (`#0071E3`).
    pub const CTA_PRESS_BG: u32 = 0x0071E3FF;
    /// Primary CTA pure white ink (`#FFFFFF`).
    pub const CTA_INK: u32 = 0xFFFFFFFF;

    /// Neutral 1px Smart Pin outer hairline (`white` @ 16% alpha).
    pub const PIN_BORDER: u32 = 0xFFFFFF29;
    /// Semantic warning border when Smart Pin click-through is enabled.
    pub const PIN_PASS_THROUGH_BORDER: u32 = 0xF59E0B99;
}

/// Exact concentric nested radius and compact desktop density constants.
pub mod metrics {
    /// Capture capsule inner padding (`4px`).
    pub const CAPSULE_PAD: f32 = 4.0;
    /// Capture capsule inner button radius (`6px`).
    pub const CAPSULE_INNER_RADIUS: f32 = 6.0;
    /// Capture capsule outer radius (`6 + 4 = 10px`).
    pub const CAPSULE_OUTER_RADIUS: f32 = CAPSULE_INNER_RADIUS + CAPSULE_PAD;
    /// Capture capsule desktop button size (`30×30px`, within 28–32px range).
    pub const CAPSULE_BTN_SIZE: f32 = 30.0;

    /// Smart Pin floating window outer radius (`10px`).
    pub const PIN_WINDOW_RADIUS: f32 = 10.0;
    /// Smart Pin micro-toolbar inner padding (`4px`).
    pub const PIN_BAR_PAD: f32 = 4.0;
    /// Smart Pin micro-toolbar inner button radius (`6px`).
    pub const PIN_BAR_INNER_RADIUS: f32 = 6.0;
    /// Smart Pin micro-toolbar outer radius (`6 + 4 = 10px`).
    pub const PIN_BAR_OUTER_RADIUS: f32 = PIN_BAR_INNER_RADIUS + PIN_BAR_PAD;
    /// Smart Pin micro-toolbar button size (`28×28px`).
    pub const PIN_BAR_BTN_SIZE: f32 = 28.0;
    /// Smart Pin hover `⋯` trigger diameter (`26×26px`).
    pub const PIN_TRIGGER_SIZE: f32 = 26.0;
}

/// Motion timing constants (strictly within 120–180ms fast-out budget).
pub mod motion {
    /// Inline capture capsule entrance duration (`150ms`).
    pub const TOOLBAR_ENTER_MS: u64 = 150;
    /// Secondary attribute strip (colors / mosaic modes) reveal duration (`120ms`).
    pub const SUBBAR_ENTER_MS: u64 = 120;
    /// Smart Pin micro-toolbar entrance duration (`140ms`).
    pub const PIN_MENU_ENTER_MS: u64 = 140;
}

/// Soft diffused dark drop shadow giving floating capsules crisp depth over dark wallpapers.
#[must_use]
pub fn floating_capsule_shadow() -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: rgba(0x00000073).into(),
            offset: point(px(0.0), px(8.0)),
            blur_radius: px(20.0),
            spread_radius: px(0.0),
            inset: false,
        },
        BoxShadow {
            color: rgba(0x00000040).into(),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(6.0),
            spread_radius: px(0.0),
            inset: false,
        },
    ]
}

/// Strong quartic fast-out easing curve approximating `cubic-bezier(0.23, 1, 0.32, 1)`.
#[must_use]
pub fn fast_out_ease(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv * inv
}

/// Creates a oneshot fast-out GPUI [`Animation`] with the specified millisecond duration.
#[must_use]
pub fn fast_out_animation(duration_ms: u64) -> Animation {
    Animation::new(Duration::from_millis(duration_ms)).with_easing(fast_out_ease)
}
