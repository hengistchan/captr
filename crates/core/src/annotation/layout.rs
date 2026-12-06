//! Pure display-local layout math for the inline toolbar and pixel loupe.

use crate::coords::{LogicalPoint, LogicalRect, LogicalSize, SafeAreaInsets};

/// Vertical placement mode for the primary and secondary inline toolbars.
///
/// The secondary options bar always expands **away from the selection** so it
/// never covers the user's selected capture area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarPlacement {
    /// Default: `[Selection] -> gap(8) -> [Primary] -> gap(6) -> [Secondary]`.
    BelowSelection,
    /// Flipped above when near the bottom display edge:
    /// `[Secondary] -> gap(6) -> [Primary] -> gap(8) -> [Selection]`.
    AboveSelection,
    /// Fallback for full-screen or tall selections when neither below nor above
    /// fits: docked inside the bottom edge of the selection (`12px` inset) as
    /// `[Secondary] -> gap(6) -> [Primary]`.
    InsideBottom,
}

/// Computed display-local geometry for both the primary capture capsule and
/// its detached secondary options capsule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarLayout {
    /// Active vertical placement mode.
    pub placement: ToolbarPlacement,
    /// Bounding rectangle of the primary toolbar.
    pub primary: LogicalRect,
    /// Bounding rectangle of the secondary toolbar (left-aligned to `primary`,
    /// clamped within display bounds).
    pub secondary: LogicalRect,
}

/// Computes non-overlapping, anti-jump layout rectangles for the primary and
/// secondary toolbars relative to `selection` inside `display_size`.
///
/// Always reserves the combined height (`primary + 6px + secondary + gaps`)
/// when choosing [`ToolbarPlacement`] so expanding a secondary tool bar never
/// causes the primary bar to jump between below and above.
#[must_use]
pub fn compute_toolbar_layout(
    selection: LogicalRect,
    display_size: LogicalSize,
    primary_size: LogicalSize,
    secondary_size: LogicalSize,
) -> ToolbarLayout {
    compute_toolbar_layout_with_insets(
        selection,
        display_size,
        primary_size,
        secondary_size,
        SafeAreaInsets::ZERO,
    )
}

/// Computes non-overlapping, anti-jump layout rectangles for the primary and
/// secondary toolbars while respecting display [`SafeAreaInsets`] (e.g. notch).
#[must_use]
pub fn compute_toolbar_layout_with_insets(
    selection: LogicalRect,
    display_size: LogicalSize,
    primary_size: LogicalSize,
    secondary_size: LogicalSize,
    insets: SafeAreaInsets,
) -> ToolbarLayout {
    const SELECTION_GAP: f64 = 8.0;
    const SUBBAR_GAP: f64 = 6.0;
    const SCREEN_MARGIN: f64 = 8.0;
    const INSIDE_BOTTOM_PAD: f64 = 12.0;

    let top_margin = SCREEN_MARGIN.max(insets.top + 4.0);
    let bottom_limit = (display_size.height - insets.bottom).max(top_margin);
    let left_margin = SCREEN_MARGIN.max(insets.left + 4.0);
    let right_limit = (display_size.width - insets.right).max(left_margin);

    // Right-align primary toolbar to selection by default, clamped strictly inside display.
    let preferred_primary_x = selection.max_x() - primary_size.width;
    let max_primary_x = (right_limit - primary_size.width - SCREEN_MARGIN).max(left_margin);
    let primary_x = preferred_primary_x.clamp(left_margin, max_primary_x);

    // Left-align secondary toolbar to primary toolbar (where Arrow/Rect/Mosaic live),
    // clamped inside display bounds so it never clips off the right edge.
    let max_secondary_x = (right_limit - secondary_size.width - SCREEN_MARGIN).max(left_margin);
    let secondary_x = primary_x.clamp(left_margin, max_secondary_x);

    let reserved_stack_h = primary_size.height + SUBBAR_GAP + secondary_size.height;

    let below_primary_y = selection.max_y() + SELECTION_GAP;
    let above_secondary_y = selection.y - SELECTION_GAP - reserved_stack_h;

    let (placement, primary_y, secondary_y) =
        if below_primary_y + reserved_stack_h + SCREEN_MARGIN <= bottom_limit {
            let sec_y = below_primary_y + primary_size.height + SUBBAR_GAP;
            (ToolbarPlacement::BelowSelection, below_primary_y, sec_y)
        } else if above_secondary_y >= top_margin {
            let pri_y = selection.y - SELECTION_GAP - primary_size.height;
            let sec_y = pri_y - SUBBAR_GAP - secondary_size.height;
            (ToolbarPlacement::AboveSelection, pri_y, sec_y)
        } else {
            let anchor_bottom = selection.max_y().min(bottom_limit) - INSIDE_BOTTOM_PAD;
            let max_pri_y = (bottom_limit - primary_size.height - SCREEN_MARGIN).max(top_margin);
            let pri_y = (anchor_bottom - primary_size.height).clamp(top_margin, max_pri_y);
            let sec_y = (pri_y - SUBBAR_GAP - secondary_size.height).max(top_margin);
            (ToolbarPlacement::InsideBottom, pri_y, sec_y)
        };

    ToolbarLayout {
        placement,
        primary: LogicalRect::new(
            primary_x,
            primary_y,
            primary_size.width,
            primary_size.height,
        ),
        secondary: LogicalRect::new(
            secondary_x,
            secondary_y,
            secondary_size.width,
            secondary_size.height,
        ),
    }
}

/// Computes the display-local top-left origin for the primary inline toolbar
/// beneath `selection` (convenience wrapper around [`compute_toolbar_layout`]).
#[must_use]
pub fn compute_toolbar_origin(
    selection: LogicalRect,
    display_size: LogicalSize,
    toolbar_size: LogicalSize,
) -> LogicalPoint {
    let layout = compute_toolbar_layout(selection, display_size, toolbar_size, toolbar_size);
    LogicalPoint::new(layout.primary.x, layout.primary.y)
}

/// Which quadrant around the cursor the pixel magnifier (loupe) is placed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoupeQuadrant {
    /// Default: below-right of cursor.
    BottomRight,
    /// Flipped left when near the right display edge.
    BottomLeft,
    /// Flipped above when near the bottom display edge.
    TopRight,
    /// Flipped both left and above when near the bottom-right corner.
    TopLeft,
}

/// Computed display-local placement for the circular pixel loupe and its
/// attached HEX/coordinate pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoupeLayout {
    /// Active quadrant relative to the cursor.
    pub quadrant: LoupeQuadrant,
    /// Display-local bounding rectangle of the loupe + color pill widget.
    pub rect: LogicalRect,
}

/// Computes the four-quadrant anti-clipping placement for the pixel magnifier
/// widget around `cursor`, keeping a tight `16px` gap from the cursor center
/// to the outer edge of the widget.
#[must_use]
pub fn compute_loupe_layout(
    cursor: LogicalPoint,
    display_size: LogicalSize,
    widget_size: LogicalSize,
) -> LoupeLayout {
    compute_loupe_layout_with_insets(cursor, display_size, widget_size, SafeAreaInsets::ZERO)
}

/// Computes the four-quadrant anti-clipping placement for the pixel magnifier
/// widget around `cursor` while respecting display [`SafeAreaInsets`] (e.g.
/// avoiding the MacBook camera notch at the top edge).
#[must_use]
pub fn compute_loupe_layout_with_insets(
    cursor: LogicalPoint,
    display_size: LogicalSize,
    widget_size: LogicalSize,
    insets: SafeAreaInsets,
) -> LoupeLayout {
    const CURSOR_OFFSET: f64 = 16.0;
    const EDGE_MARGIN: f64 = 8.0;

    let top_margin = EDGE_MARGIN.max(insets.top + 4.0);
    let left_margin = EDGE_MARGIN.max(insets.left + 4.0);
    let right_limit = (display_size.width - insets.right).max(left_margin);
    let bottom_limit = (display_size.height - insets.bottom).max(top_margin);

    let flip_left = cursor.x + CURSOR_OFFSET + widget_size.width + EDGE_MARGIN > right_limit;
    let flip_top = cursor.y + CURSOR_OFFSET + widget_size.height + EDGE_MARGIN > bottom_limit;

    let raw_x = if flip_left {
        cursor.x - CURSOR_OFFSET - widget_size.width
    } else {
        cursor.x + CURSOR_OFFSET
    };
    let raw_y = if flip_top {
        cursor.y - CURSOR_OFFSET - widget_size.height
    } else {
        cursor.y + CURSOR_OFFSET
    };

    let max_x = (right_limit - widget_size.width - EDGE_MARGIN).max(left_margin);
    let max_y = (bottom_limit - widget_size.height - EDGE_MARGIN).max(top_margin);
    let x = raw_x.clamp(left_margin, max_x);
    let y = raw_y.clamp(top_margin, max_y);

    let quadrant = match (flip_left, flip_top) {
        (false, false) => LoupeQuadrant::BottomRight,
        (true, false) => LoupeQuadrant::BottomLeft,
        (false, true) => LoupeQuadrant::TopRight,
        (true, true) => LoupeQuadrant::TopLeft,
    };

    LoupeLayout {
        quadrant,
        rect: LogicalRect::new(x, y, widget_size.width, widget_size.height),
    }
}
