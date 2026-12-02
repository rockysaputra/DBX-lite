//! Panel width bounds and drag state (`composables/usePanelResize.ts`).

use super::metrics::{PANEL_DEFAULT_MAX_WIDTH, PANEL_MIN_WIDTH};

/// Width kept free for the main pane when a stored panel width is fitted to
/// the window. Vue renders the stored width as is and only bounds it while
/// dragging (`[180, 800]`); the plan's Review Focus 4 asks the render to clamp
/// to the window too, so the editor pane keeps at least one panel minimum.
/// At the 900 px minimum window this caps the sidebar at 720 px; from a
/// 980 px window up the bound is Vue's 800.
pub const MAIN_PANE_RESERVED: f32 = PANEL_MIN_WIDTH;

/// `usePanelResize` bounds: at least [`PANEL_MIN_WIDTH`], at most
/// `min(PANEL_DEFAULT_MAX_WIDTH, window_width - reserved)` (never below the
/// minimum). A non-finite `stored` value gives the minimum.
pub fn clamp_panel_width(stored: f32, window_width: f32, reserved: f32) -> f32 {
    let upper = PANEL_DEFAULT_MAX_WIDTH.min(window_width - reserved).max(PANEL_MIN_WIDTH);
    if !stored.is_finite() {
        return PANEL_MIN_WIDTH;
    }
    stored.clamp(PANEL_MIN_WIDTH, upper)
}

/// An active drag of a panel's resize handle (`startPanelResize`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelDrag {
    /// Pointer x when the drag started.
    pub start_x: f32,
    /// Rendered width when the drag started, already within bounds.
    pub start_width: f32,
    /// Upper bound for this drag.
    pub upper: f32,
}

/// The edge a panel's resize handle sits on (`startPanelResize`'s `direction`): a handle on the
/// right edge grows the panel when dragged right (`"right"`), one on the left edge when dragged left
/// (`"left"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEdge {
    Left,
    Right,
}

impl PanelDrag {
    /// Width for pointer `x`, growing to the right (`direction === "right"`).
    pub fn width_at(&self, x: f32) -> f32 {
        self.width_at_edge(x, PanelEdge::Right)
    }

    /// Width for pointer `x` with the handle on `edge` (`startLeftTabBarResize` is `Right`,
    /// `startRightTabBarResize` and the right panels are `Left`).
    pub fn width_at_edge(&self, x: f32, edge: PanelEdge) -> f32 {
        let delta = match edge {
            PanelEdge::Right => x - self.start_x,
            PanelEdge::Left => self.start_x - x,
        };
        (self.start_width + delta).clamp(PANEL_MIN_WIDTH, self.upper.max(PANEL_MIN_WIDTH))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_width_stays_in_bounds() {
        let drag = PanelDrag { start_x: 100., start_width: 260., upper: 800. };
        assert_eq!(drag.width_at(140.), 300.);
        assert_eq!(drag.width_at(-1000.), PANEL_MIN_WIDTH);
        assert_eq!(drag.width_at(5000.), 800.);
    }

    #[test]
    fn left_edge_grows_when_dragged_left() {
        let drag = PanelDrag { start_x: 900., start_width: 288., upper: 800. };
        assert_eq!(drag.width_at_edge(800., PanelEdge::Left), 388.);
        assert_eq!(drag.width_at_edge(1000., PanelEdge::Left), 188.);
        assert_eq!(drag.width_at_edge(5000., PanelEdge::Left), PANEL_MIN_WIDTH);
        assert_eq!(drag.width_at_edge(-5000., PanelEdge::Left), 800.);
        assert_eq!(drag.width_at_edge(1000., PanelEdge::Right), drag.width_at(1000.));
    }
}
