//! Pure Rust state machine for the interactive per-display capture overlay.

use crate::coords::{
    DisplayInfo, LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect,
    display_local_to_physical,
};
use crate::selection::{ResizeHandle, SelectionHit, SelectionRect};
use crate::window::WindowSnapshot;

/// Minimum pointer movement (in logical points) to treat a press-and-move as
/// a freeform drag rather than a single click-to-snap.
pub const DRAG_THRESHOLD: f64 = 4.0;

/// Hit-test radius (in logical points) around each of the 8 resize handles.
pub const HANDLE_HIT_RADIUS: f64 = 7.0;

/// Current interaction phase of a capture overlay session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CapturePhase {
    /// Hovering over the frozen desktop with live Smart Snap highlight.
    HoverSnap,
    /// Pointer is pressed and dragging a new freeform selection from `origin`.
    DraggingNew {
        /// Display-local starting point of the drag.
        origin: LogicalPoint,
        /// Whether the pointer has moved beyond [`DRAG_THRESHOLD`].
        crossed_threshold: bool,
    },
    /// A selection rectangle is locked in and ready for adjustment or action.
    Selected,
    /// Dragging the interior of an existing selection to reposition it.
    MovingSelection {
        /// Pointer position at the start of the move.
        start_pointer: LogicalPoint,
        /// Selection rectangle at the start of the move.
        initial_selection: SelectionRect,
    },
    /// Dragging one of the 8 resize handles on an existing selection.
    ResizingSelection {
        /// Active resize handle.
        handle: ResizeHandle,
    },
}

/// Interactive state for a single display's capture overlay.
#[derive(Debug, Clone)]
pub struct CaptureSessionState {
    display: DisplayInfo,
    phase: CapturePhase,
    cursor: LogicalPoint,
    hovered_snap: Option<LogicalRect>,
    selection: Option<SelectionRect>,
}

impl CaptureSessionState {
    /// Creates a new capture session in [`CapturePhase::HoverSnap`].
    #[must_use]
    pub fn new(display: DisplayInfo) -> Self {
        Self {
            display,
            phase: CapturePhase::HoverSnap,
            cursor: LogicalPoint::default(),
            hovered_snap: None,
            selection: None,
        }
    }

    /// Returns the display associated with this overlay session.
    #[must_use]
    pub const fn display(&self) -> &DisplayInfo {
        &self.display
    }

    /// Returns the current interaction phase.
    #[must_use]
    pub const fn phase(&self) -> CapturePhase {
        self.phase
    }

    /// Returns the latest display-local cursor position.
    #[must_use]
    pub const fn cursor(&self) -> LogicalPoint {
        self.cursor
    }

    /// Returns the cursor position in physical pixels for loupe sampling.
    #[must_use]
    pub fn cursor_physical(&self) -> PhysicalPoint {
        PhysicalPoint::new(
            (self.cursor.x * self.display.scale_factor).round() as i32,
            (self.cursor.y * self.display.scale_factor).round() as i32,
        )
    }

    /// Returns the currently highlighted Smart Snap rectangle (when hovering).
    #[must_use]
    pub const fn hovered_snap(&self) -> Option<LogicalRect> {
        self.hovered_snap
    }

    /// Returns the active selection rectangle, if any.
    #[must_use]
    pub const fn selection(&self) -> Option<SelectionRect> {
        self.selection
    }

    /// Returns the rectangle currently cut out from the dimmed backdrop:
    /// either the active selection or the hovered Smart Snap target.
    #[must_use]
    pub fn active_highlight_rect(&self) -> Option<LogicalRect> {
        self.selection.map(|sel| sel.rect()).or(self.hovered_snap)
    }

    /// Returns the active selection converted to physical pixel coordinates
    /// for Retina-accurate cropping.
    #[must_use]
    pub fn selection_physical_rect(&self) -> Option<PhysicalRect> {
        let sel = self.selection?;
        display_local_to_physical(sel.rect(), self.display.scale_factor).ok()
    }

    /// Handles a pointer move in display-local logical coordinates.
    ///
    /// In [`CapturePhase::HoverSnap`], `ui_element_override` (if provided by
    /// optional Accessibility detection) takes precedence over `window_snapshot`.
    pub fn on_pointer_move(
        &mut self,
        point: LogicalPoint,
        window_snapshot: &WindowSnapshot,
        exclude_pid: Option<i32>,
        ui_element_override: Option<LogicalRect>,
    ) {
        self.cursor = point;
        let display_size = LogicalSize::new(self.display.bounds.width, self.display.bounds.height);

        match self.phase {
            CapturePhase::HoverSnap => {
                self.hovered_snap = ui_element_override
                    .and_then(|r| {
                        let local = SelectionRect::from_rect_clamped(r, display_size).rect();
                        (!local.is_empty()).then_some(local)
                    })
                    .or_else(|| {
                        window_snapshot
                            .hit_test(point, &self.display, exclude_pid)
                            .map(|target| target.local_bounds)
                    });
            }
            CapturePhase::DraggingNew {
                origin,
                mut crossed_threshold,
            } => {
                if !crossed_threshold
                    && ((point.x - origin.x).abs() >= DRAG_THRESHOLD
                        || (point.y - origin.y).abs() >= DRAG_THRESHOLD)
                {
                    crossed_threshold = true;
                    self.phase = CapturePhase::DraggingNew {
                        origin,
                        crossed_threshold,
                    };
                }
                if crossed_threshold {
                    self.selection = Some(SelectionRect::from_drag(origin, point, display_size));
                }
            }
            CapturePhase::MovingSelection {
                start_pointer,
                initial_selection,
            } => {
                let dx = point.x - start_pointer.x;
                let dy = point.y - start_pointer.y;
                self.selection = Some(initial_selection.moved_by(dx, dy, display_size));
            }
            CapturePhase::ResizingSelection { handle } => {
                if let Some(sel) = self.selection {
                    self.selection = Some(sel.resized_by(handle, point, display_size));
                }
            }
            CapturePhase::Selected => {}
        }
    }

    /// Handles primary mouse button press in display-local logical coordinates.
    pub fn on_pointer_down(&mut self, point: LogicalPoint) {
        self.cursor = point;
        match self.phase {
            CapturePhase::HoverSnap => {
                self.phase = CapturePhase::DraggingNew {
                    origin: point,
                    crossed_threshold: false,
                };
            }
            CapturePhase::Selected => {
                if let Some(sel) = self.selection {
                    match sel.hit_test(point, HANDLE_HIT_RADIUS) {
                        SelectionHit::Handle(handle) => {
                            self.phase = CapturePhase::ResizingSelection { handle };
                        }
                        SelectionHit::Interior => {
                            self.phase = CapturePhase::MovingSelection {
                                start_pointer: point,
                                initial_selection: sel,
                            };
                        }
                        SelectionHit::Outside => {
                            // Clicking outside starts a fresh freeform selection.
                            self.selection = None;
                            self.phase = CapturePhase::DraggingNew {
                                origin: point,
                                crossed_threshold: false,
                            };
                        }
                    }
                }
            }
            CapturePhase::DraggingNew { .. }
            | CapturePhase::MovingSelection { .. }
            | CapturePhase::ResizingSelection { .. } => {}
        }
    }

    /// Handles primary mouse button release in display-local logical coordinates.
    pub fn on_pointer_up(&mut self, point: LogicalPoint) {
        self.cursor = point;
        let display_size = LogicalSize::new(self.display.bounds.width, self.display.bounds.height);

        match self.phase {
            CapturePhase::DraggingNew {
                origin,
                crossed_threshold,
            } => {
                if crossed_threshold {
                    let sel = SelectionRect::from_drag(origin, point, display_size);
                    if !sel.rect().is_empty() {
                        self.selection = Some(sel);
                        self.phase = CapturePhase::Selected;
                    } else {
                        self.selection = None;
                        self.phase = CapturePhase::HoverSnap;
                    }
                } else if let Some(snap) = self.hovered_snap {
                    // Single click without dragging locks in the Smart Snap target.
                    self.selection = Some(SelectionRect::from_rect_clamped(snap, display_size));
                    self.phase = CapturePhase::Selected;
                } else {
                    self.phase = CapturePhase::HoverSnap;
                }
            }
            CapturePhase::MovingSelection { .. } | CapturePhase::ResizingSelection { .. } => {
                self.phase = CapturePhase::Selected;
            }
            CapturePhase::HoverSnap | CapturePhase::Selected => {}
        }
    }

    /// Resets an active selection back to [`CapturePhase::HoverSnap`].
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.phase = CapturePhase::HoverSnap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::WindowInfo;

    fn sample_display() -> DisplayInfo {
        DisplayInfo {
            id: 1,
            bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
            scale_factor: 2.0,
            is_primary: true,
        }
    }

    fn sample_snapshot() -> WindowSnapshot {
        WindowSnapshot::new(vec![WindowInfo {
            id: 42,
            owner_pid: 123,
            owner_name: "Finder".to_string(),
            title: "Desktop".to_string(),
            bounds: LogicalRect::new(100.0, 80.0, 600.0, 400.0),
            layer: 0,
            is_on_screen: true,
        }])
    }

    #[test]
    fn single_click_locks_smart_snap_target() {
        let mut session = CaptureSessionState::new(sample_display());
        let snapshot = sample_snapshot();

        session.on_pointer_move(LogicalPoint::new(200.0, 200.0), &snapshot, None, None);
        assert_eq!(
            session.hovered_snap(),
            Some(LogicalRect::new(100.0, 80.0, 600.0, 400.0))
        );

        session.on_pointer_down(LogicalPoint::new(200.0, 200.0));
        session.on_pointer_up(LogicalPoint::new(201.0, 201.0));

        assert_eq!(session.phase(), CapturePhase::Selected);
        assert_eq!(
            session.selection().map(|s| s.rect()),
            Some(LogicalRect::new(100.0, 80.0, 600.0, 400.0))
        );
        assert_eq!(
            session.selection_physical_rect(),
            Some(PhysicalRect::new(200, 160, 1200, 800))
        );
    }

    #[test]
    fn drag_beyond_threshold_creates_freeform_selection_and_resizes() {
        let mut session = CaptureSessionState::new(sample_display());
        let snapshot = sample_snapshot();

        session.on_pointer_down(LogicalPoint::new(50.0, 50.0));
        session.on_pointer_move(LogicalPoint::new(250.0, 150.0), &snapshot, None, None);
        session.on_pointer_up(LogicalPoint::new(250.0, 150.0));

        assert_eq!(session.phase(), CapturePhase::Selected);
        assert_eq!(
            session.selection().map(|s| s.rect()),
            Some(LogicalRect::new(50.0, 50.0, 200.0, 100.0))
        );

        // Drag bottom-right handle to (300, 200)
        session.on_pointer_down(LogicalPoint::new(250.0, 150.0));
        session.on_pointer_move(LogicalPoint::new(300.0, 200.0), &snapshot, None, None);
        session.on_pointer_up(LogicalPoint::new(300.0, 200.0));

        assert_eq!(
            session.selection().map(|s| s.rect()),
            Some(LogicalRect::new(50.0, 50.0, 250.0, 150.0))
        );
    }
}
