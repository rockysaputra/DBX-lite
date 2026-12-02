//! `Splitter`: the draggable divider between two panes (the `splitpanes` package, as `globals.css`
//! styles it, with `SqlEditorWorkspace.vue`'s min/max sizes).
//!
//! The owner view keeps the pane sizes. This type holds what a drag needs (the measured bounds of
//! the container and of the divider, the grab offset, the live fraction, the focus handle) and does
//! the splitpanes arithmetic:
//!
//! - The tracked value is the **second** pane's fraction of the container, in `[min, max]`
//!   (`Pane :min-size / :max-size`: the result pane is 12..80 %, so the editor pane is 20..100 %).
//! - Dragging puts the divider's top (left) edge under the pointer, minus the offset the pointer had
//!   inside the divider at mouse down (`cursorOffset`): `first = (pointer - offset - container_origin)
//!   / container_len`, `second = 1 - first`, clamped (`I`, `F`, `R` in splitpanes).
//! - Double click maximizes the second pane (`maximizePanes`): it gets its max minus the first pane's
//!   min (`max - (1 - max)`; splitpanes subtracts the other pane's min once more, so 80 % gives 60 %).
//! - The divider takes the keyboard focus; arrow keys move it by 5 % (`keyboardStep`). A press focuses
//!   it (so arrows work while the button is held), a drag or double click that ends hands the focus
//!   back with [`Splitter::return_focus`]; Tab keeps it (a deliberate focus).
//! - Look (`globals.css`): 3 px thick including a 1 px `--border` line on the side of the first pane,
//!   transparent, `--ring` on hover and while dragging, `row-resize` / `col-resize` cursor.
//!
//! The owner wires the events. Mouse down and keys go to the divider; move and up come from window
//! level listeners that [`Splitter::probe`] registers while a drag runs (splitpanes listens on
//! `document`), so the drag follows the pointer over any other view and ends on any release:
//!
//! ```ignore
//! container.child(splitter.probe(on_move, on_up))         // inside a `relative` container
//!          .child(splitter.divider(id, selector, theme, on_down, on_key))
//! ```

use crate::workspace::metrics::ds;
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    canvas, div, prelude::*, App, Bounds, CursorStyle, ElementId, FocusHandle, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Stateful, Window,
};

use crate::theme::DbxTheme;

/// `globals.css` `.splitpanes--horizontal > .splitpanes__splitter { height: 3px !important }`
/// (and `width: 3px` for the vertical one): the whole hit area, border included.
pub const THICKNESS: f32 = 3.;
/// The divider's `--border` line, on the side of the first pane (`border-top` / `border-left`).
pub const BORDER: f32 = 1.;
/// Splitpanes `keyboardStep` (5 %), as a fraction.
pub const KEYBOARD_STEP: f32 = 0.05;

/// How the two panes sit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitAxis {
    /// One above the other, a horizontal divider that moves up and down
    /// (`<Splitpanes horizontal>`, cursor `row-resize`).
    Rows,
    /// Side by side, a vertical divider that moves left and right (cursor `col-resize`).
    Columns,
}

/// An active drag.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    /// Pointer offset inside the divider along the axis at mouse down (`cursorOffset`).
    grab: f32,
    /// The second pane's fraction now.
    fraction: f32,
    /// A move arrived: only then does the drag count as a resize (`resized` fires if `dragging`).
    moved: bool,
}

pub struct Splitter {
    axis: SplitAxis,
    min: f32,
    max: f32,
    /// The container the panes and the divider share, measured by [`Splitter::probe`].
    container: Rc<Cell<Bounds<Pixels>>>,
    /// The divider, measured by its own probe.
    handle: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Drag>,
    focus: FocusHandle,
}

impl Splitter {
    /// A splitter that keeps the second pane between `min` and `max` of the container (fractions).
    pub fn new(axis: SplitAxis, min: f32, max: f32, cx: &App) -> Self {
        debug_assert!(0. <= min && min <= max && max <= 1.);
        Self {
            axis,
            min,
            max,
            container: Rc::new(Cell::new(Bounds::default())),
            handle: Rc::new(Cell::new(Bounds::default())),
            drag: None,
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    pub fn axis(&self) -> SplitAxis {
        self.axis
    }

    pub fn min(&self) -> f32 {
        self.min
    }

    pub fn max(&self) -> f32 {
        self.max
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Gives the keyboard focus to `target` once the event being dispatched is done, if the divider
    /// has it then. The press on the divider focuses it (Vue's does too); the owner calls this when a
    /// drag or a double click ends, so the focus does not stay on a 3 px strip. A divider the user
    /// reached with Tab keeps its arrow keys, since nothing calls this for it. The check runs after
    /// the dispatch (`Window::defer`), so it comes after the divider's own focus on the press.
    pub fn return_focus(&self, target: &FocusHandle, window: &mut Window, cx: &mut App) {
        let (divider, target) = (self.focus.clone(), target.clone());
        window.defer(cx, move |window, cx| {
            if divider.is_focused(window) {
                window.focus(&target, cx);
            }
        });
    }

    /// `fraction` kept within `[min, max]`; a non-finite value gives `min`.
    pub fn clamp(&self, fraction: f32) -> f32 {
        if fraction.is_finite() {
            fraction.clamp(self.min, self.max)
        } else {
            self.min
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// The second pane's fraction while dragging.
    pub fn live_fraction(&self) -> Option<f32> {
        self.drag.map(|drag| drag.fraction)
    }

    /// The pointer's coordinate along the axis.
    fn along(&self, point: Point<Pixels>) -> f32 {
        f32::from(match self.axis {
            SplitAxis::Rows => point.y,
            SplitAxis::Columns => point.x,
        })
    }

    fn origin_and_len(&self, bounds: Bounds<Pixels>) -> (f32, f32) {
        match self.axis {
            SplitAxis::Rows => (f32::from(bounds.origin.y), f32::from(bounds.size.height)),
            SplitAxis::Columns => (f32::from(bounds.origin.x), f32::from(bounds.size.width)),
        }
    }

    /// Mouse down on the divider (`onMouseDown`): remembers where inside the divider the pointer is.
    /// `current` is the second pane's fraction before the drag.
    pub fn begin_drag(&mut self, pointer: Point<Pixels>, current: f32) {
        // The measured divider length follows the UI scale; `THICKNESS` (design px) until measured.
        let (handle_origin, handle_len) = self.origin_and_len(self.handle.get());
        let thickness = if handle_len > 0. { handle_len } else { THICKNESS };
        let grab = (self.along(pointer) - handle_origin).clamp(0., thickness);

        self.drag = Some(Drag { grab, fraction: self.clamp(current), moved: false });
    }

    /// The second pane's fraction for a pointer at `pointer` (`getCurrentMouseDrag` + `calculatePercentage`
    /// + the clamp of `calculatePanesSize`). `None` before the container is measured.
    pub fn fraction_at(&self, pointer: Point<Pixels>, grab: f32) -> Option<f32> {
        let (origin, len) = self.origin_and_len(self.container.get());
        if len <= 0. {
            return None;
        }
        let first = (self.along(pointer) - grab - origin) / len;
        Some(self.clamp(1. - first))
    }

    /// Mouse move during a drag (`onMouseMove`): the new fraction, `None` when no drag runs.
    pub fn drag_to(&mut self, pointer: Point<Pixels>) -> Option<f32> {
        let drag = self.drag?;
        let fraction = self.fraction_at(pointer, drag.grab)?;
        self.drag = Some(Drag { fraction, moved: true, ..drag });
        Some(fraction)
    }

    /// Mouse up (`onMouseUp`): the fraction to save when the pointer moved since mouse down (a plain
    /// click is no resize, so nothing is saved).
    pub fn end_drag(&mut self) -> Option<f32> {
        let drag = self.drag.take()?;
        drag.moved.then_some(drag.fraction)
    }

    /// Double click (`maximizePanes`): the second pane grows to its max less the first pane's min,
    /// which is `1 - max` as the owner sets it.
    pub fn maximized_fraction(&self) -> f32 {
        self.clamp(self.max - (1. - self.max))
    }

    /// Arrow key on the focused divider (`onKeyboardDown`): the divider moves 5 % towards the key
    /// (down / right makes the first pane larger, so the second one smaller).
    pub fn key_fraction(&self, key: &str, current: f32) -> Option<f32> {
        let towards_end = match (self.axis, key) {
            (SplitAxis::Rows, "down") | (SplitAxis::Columns, "right") => true,
            (SplitAxis::Rows, "up") | (SplitAxis::Columns, "left") => false,
            _ => return None,
        };
        let sign = if towards_end { -1. } else { 1. };
        Some(self.clamp(current + sign * KEYBOARD_STEP))
    }

    /// The background of the divider: `--ring` on hover (`.splitpanes__splitter:hover`) and while
    /// dragging, else transparent.
    pub fn fill(dragging: bool, hovered: bool, theme: &DbxTheme) -> Option<gpui_kit::Rgba> {
        (dragging || hovered).then_some(theme.ring)
    }

    /// An invisible full-size child of the (`relative`) container: measures it. While a drag runs it also
    /// keeps the resize cursor over the whole window (splitpanes sets it on `<html>`) and routes every
    /// mouse move and release of the window to `on_move` / `on_up`, wherever the pointer is.
    pub fn probe(
        &self,
        on_move: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
        on_up: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let container = self.container.clone();
        let cursor = self.drag.is_some().then_some(match self.axis {
            SplitAxis::Rows => CursorStyle::ResizeRow,
            SplitAxis::Columns => CursorStyle::ResizeColumn,
        });
        canvas(
            move |bounds, _, _| container.set(bounds),
            move |_, _, window, _| {
                let Some(cursor) = cursor else { return };
                window.set_window_cursor_style(cursor);
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture() {
                        on_move(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase.capture() {
                        on_up(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// The divider. `selector` names it for tests. `on_mouse_down` and `on_key_down` go to the
    /// owner, which starts the drag, applies a double click or a key step.
    pub fn divider(
        &self,
        id: impl Into<ElementId>,
        selector: &'static str,
        theme: &DbxTheme,
        on_mouse_down: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
        on_key_down: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<gpui_kit::Div> {
        let ring = theme.ring;
        let handle = self.handle.clone();
        let rows = self.axis == SplitAxis::Rows;
        div()
            .id(id)
            .debug_selector(move || selector.to_string())
            .track_focus(&self.focus)
            .flex_none()
            .when(rows, |d| d.w_full().h(ds(THICKNESS)).border_t_1().cursor_row_resize())
            .when(!rows, |d| d.h_full().w(ds(THICKNESS)).border_l_1().cursor_col_resize())
            .border_color(theme.border)
            .hover(move |style| style.bg(ring))
            .when_some(Self::fill(self.drag.is_some(), false, theme), |d, fill| d.bg(fill))
            .child(
                canvas(move |bounds, _, _| handle.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full(),
            )
            .on_mouse_down(MouseButton::Left, on_mouse_down)
            .on_key_down(on_key_down)
    }

    /// The hidden divider of a collapsed pane (`.result-pane-collapsed .splitpanes__splitter`): it
    /// keeps its [`THICKNESS`] in the flow but is invisible and takes no events.
    pub fn collapsed_divider(axis: SplitAxis) -> gpui_kit::Div {
        let d = div().flex_none().opacity(0.);
        match axis {
            SplitAxis::Rows => d.w_full().h(ds(THICKNESS)),
            SplitAxis::Columns => d.h_full().w(ds(THICKNESS)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui_kit::{point, relative, size, Context, Modifiers, Render, TestAppContext, VisualTestContext};

    use super::*;
    use gpui_kit::px;

    fn splitter(axis: SplitAxis, cx: &mut TestAppContext) -> Splitter {
        cx.update(|cx| Splitter::new(axis, 0.12, 0.80, cx))
    }

    fn measured(splitter: &Splitter, container: Bounds<Pixels>, handle: Bounds<Pixels>) {
        splitter.container.set(container);
        splitter.handle.set(handle);
    }

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[gpui_kit::test]
    fn clamps_to_vue_min_and_max(cx: &mut TestAppContext) {
        let s = splitter(SplitAxis::Rows, cx);
        assert_eq!(s.clamp(0.5), 0.5);
        assert_eq!(s.clamp(0.0), 0.12);
        assert_eq!(s.clamp(0.11), 0.12);
        assert_eq!(s.clamp(0.81), 0.80);
        assert_eq!(s.clamp(7.0), 0.80);
        assert_eq!(s.clamp(f32::NAN), 0.12);
    }

    #[gpui_kit::test]
    fn drag_moves_the_divider_with_the_pointer(cx: &mut TestAppContext) {
        let mut s = splitter(SplitAxis::Rows, cx);
        // Container 1000 px tall at y 100; the divider sits at y 700 (the second pane is 32 % + the divider).
        measured(&s, bounds(0., 100., 800., 1000.), bounds(0., 700., 800., THICKNESS));
        s.begin_drag(point(px(10.), px(701.)), 0.32);
        assert_eq!(s.live_fraction(), Some(0.32));
        // The pointer keeps its 1 px offset inside the divider: the divider top goes to y 600,
        // 500 px below the container top, so the first pane is 50 %.
        let f = s.drag_to(point(px(10.), px(601.))).unwrap();
        assert!((f - 0.5).abs() < 1e-6, "{f}");
        assert_eq!(s.live_fraction(), Some(f));
        assert_eq!(s.end_drag(), Some(f));
        assert!(!s.is_dragging());
    }

    #[gpui_kit::test]
    fn drag_clamps_at_12_and_80_percent(cx: &mut TestAppContext) {
        let mut s = splitter(SplitAxis::Rows, cx);
        measured(&s, bounds(0., 0., 800., 1000.), bounds(0., 680., 800., THICKNESS));
        s.begin_drag(point(px(0.), px(680.)), 0.32);
        // Far above the container: the second pane would be larger than 80 %.
        assert_eq!(s.drag_to(point(px(0.), px(-5000.))), Some(0.80));
        // The editor keeps its 20 %.
        assert_eq!(s.drag_to(point(px(0.), px(200.))), Some(0.80));
        assert_eq!(s.drag_to(point(px(0.), px(201.))).map(|f| (f * 1000.).round()), Some(799.));
        // Far below: the second pane stays 12 %.
        assert_eq!(s.drag_to(point(px(0.), px(5000.))), Some(0.12));
        // 1 - 880 / 1000 in f32 is 0.120000005: Vue's `100 - 88` is no exact 12 either, so the
        // fraction is compared with a tolerance and not rounded.
        let near = |got: Option<f32>, want: f32| assert!(got.is_some_and(|f| (f - want).abs() < 1e-6), "{got:?}");
        near(s.drag_to(point(px(0.), px(880.))), 0.12);
        near(s.end_drag(), 0.12);
    }

    #[gpui_kit::test]
    fn a_click_without_a_move_saves_nothing(cx: &mut TestAppContext) {
        let mut s = splitter(SplitAxis::Rows, cx);
        measured(&s, bounds(0., 0., 800., 1000.), bounds(0., 680., 800., THICKNESS));
        s.begin_drag(point(px(0.), px(681.)), 0.32);
        assert_eq!(s.end_drag(), None);
        assert_eq!(s.end_drag(), None, "no drag");
        assert_eq!(s.drag_to(point(px(0.), px(10.))), None, "moves without a drag do nothing");
    }

    #[gpui_kit::test]
    fn unmeasured_container_gives_no_fraction(cx: &mut TestAppContext) {
        let mut s = splitter(SplitAxis::Rows, cx);
        s.begin_drag(point(px(0.), px(5.)), 0.4);
        assert_eq!(s.drag_to(point(px(0.), px(50.))), None);
    }

    #[gpui_kit::test]
    fn columns_follow_x(cx: &mut TestAppContext) {
        let mut s = splitter(SplitAxis::Columns, cx);
        measured(&s, bounds(50., 0., 1000., 400.), bounds(650., 0., THICKNESS, 400.));
        s.begin_drag(point(px(651.), px(10.)), 0.35);
        // Divider left edge to x 250: first pane 20 %.
        let f = s.drag_to(point(px(251.), px(300.))).unwrap();
        assert!((f - 0.8).abs() < 1e-6, "{f}");
    }

    #[gpui_kit::test]
    fn double_click_maximizes_to_sixty(cx: &mut TestAppContext) {
        // `maximizePanes`: max 80 minus the editor pane's min 20 (splitpanes' own arithmetic).
        let s = splitter(SplitAxis::Rows, cx);
        assert!((s.maximized_fraction() - 0.60).abs() < 1e-6);
    }

    #[gpui_kit::test]
    fn arrow_keys_step_five_percent(cx: &mut TestAppContext) {
        let rows = splitter(SplitAxis::Rows, cx);
        assert!((rows.key_fraction("down", 0.32).unwrap() - 0.27).abs() < 1e-6);
        assert!((rows.key_fraction("up", 0.32).unwrap() - 0.37).abs() < 1e-6);
        assert_eq!(rows.key_fraction("up", 0.78), Some(0.80));
        assert_eq!(rows.key_fraction("down", 0.14), Some(0.12));
        assert_eq!(rows.key_fraction("left", 0.32), None);
        assert_eq!(rows.key_fraction("enter", 0.32), None);
        let columns = splitter(SplitAxis::Columns, cx);
        assert!((columns.key_fraction("right", 0.32).unwrap() - 0.27).abs() < 1e-6);
        assert!((columns.key_fraction("left", 0.32).unwrap() - 0.37).abs() < 1e-6);
        assert_eq!(columns.key_fraction("down", 0.32), None);
    }

    #[gpui_kit::test]
    fn ring_fill_on_hover_and_drag_only(cx: &mut TestAppContext) {
        let theme = cx.update(|cx| DbxTheme::get(cx));
        assert_eq!(Splitter::fill(false, false, &theme), None);
        assert_eq!(Splitter::fill(false, true, &theme), Some(theme.ring));
        assert_eq!(Splitter::fill(true, false, &theme), Some(theme.ring));
    }

    /// Two panes around a divider, as the owners lay them out.
    struct Host {
        splitter: Splitter,
        fraction: f32,
        committed: Rc<RefCell<Vec<f32>>>,
        /// Where the focus goes when a drag or double click ends (the editor of the real owner).
        target: FocusHandle,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = DbxTheme::get(cx);
            let fraction = self.splitter.live_fraction().unwrap_or(self.fraction);
            let rows = self.splitter.axis() == SplitAxis::Rows;
            let divider = self.splitter.divider(
                "host-divider",
                "host-divider",
                &theme,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if event.click_count == 2 {
                        this.fraction = this.splitter.maximized_fraction();
                        this.committed.borrow_mut().push(this.fraction);
                        this.splitter.return_focus(&this.target, window, cx);
                    } else {
                        this.splitter.begin_drag(event.position, this.fraction);
                    }
                    cx.notify();
                }),
                |_, _, _| {},
            );
            let first = div().debug_selector(|| "host-first".into()).track_focus(&self.target).min_h_0().min_w_0();
            let second = div().debug_selector(|| "host-second".into()).min_h_0().min_w_0();
            let (first, second) = if rows {
                (first.h(relative(1. - fraction)), second.h(relative(fraction)))
            } else {
                (first.w(relative(1. - fraction)), second.w(relative(fraction)))
            };
            div()
                .relative()
                .size_full()
                .flex()
                .when(rows, |d| d.flex_col())
                .child(self.splitter.probe(
                    cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        if this.splitter.drag_to(event.position).is_some() {
                            cx.notify();
                        }
                    }),
                    cx.listener(|this, _: &MouseUpEvent, window, cx| {
                        if let Some(fraction) = this.splitter.end_drag() {
                            this.fraction = fraction;
                            this.committed.borrow_mut().push(fraction);
                            this.splitter.return_focus(&this.target, window, cx);
                        }
                        cx.notify();
                    }),
                ))
                .child(first)
                .child(divider)
                .child(second)
        }
    }

    fn host(
        cx: &mut TestAppContext,
        axis: SplitAxis,
    ) -> (gpui_kit::Entity<Host>, VisualTestContext, Rc<RefCell<Vec<f32>>>) {
        let committed = Rc::new(RefCell::new(Vec::new()));
        let out = committed.clone();
        let window = cx.add_window(move |_, cx| Host {
            splitter: Splitter::new(axis, 0.12, 0.80, cx),
            fraction: 0.32,
            committed: out,
            target: cx.focus_handle(),
        });
        let view = window.root(cx).unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(1000.), px(803.)));
        (view, cx, committed)
    }

    #[gpui_kit::test]
    fn divider_hit_area_is_three_px(cx: &mut TestAppContext) {
        let (view, mut cx, _) = host(cx, SplitAxis::Rows);
        let divider = cx.debug_bounds("host-divider").expect("divider");
        assert_eq!(f32::from(divider.size.height), THICKNESS, "3 px thick");
        assert_eq!(f32::from(divider.size.width), 1000., "full width");
        // 803 = 3 + 800: the panes share the 800 px around the divider.
        let first = cx.debug_bounds("host-first").unwrap();
        let second = cx.debug_bounds("host-second").unwrap();
        assert!((f32::from(second.size.height) - 0.32 * 800.).abs() < 1., "{:?}", second.size);
        assert!((f32::from(first.size.height) - 0.68 * 800.).abs() < 1., "{:?}", first.size);
        // A press on each of the 3 px starts the drag, one px above and below does not.
        let top = f32::from(divider.origin.y);
        for (dy, hit) in [(-1., false), (0.5, true), (1.5, true), (2.5, true), (3.5, false)] {
            view.update(&mut cx, |host, _| host.splitter.drag = None);
            cx.simulate_mouse_down(point(px(100.), px(top + dy)), MouseButton::Left, Modifiers::none());
            let dragging = view.read_with(&cx, |host, _| host.splitter.is_dragging());
            assert_eq!(dragging, hit, "press at {dy} px from the divider top");
            cx.simulate_mouse_up(point(px(100.), px(top + dy)), MouseButton::Left, Modifiers::none());
        }
    }

    #[gpui_kit::test]
    fn dragging_the_divider_resizes_the_panes(cx: &mut TestAppContext) {
        let (view, mut cx, committed) = host(cx, SplitAxis::Rows);
        let divider = cx.debug_bounds("host-divider").unwrap();
        let start = point(px(100.), divider.origin.y + px(1.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(point(px(100.), start.y - px(200.)), MouseButton::Left, Modifiers::none());
        let live = view.read_with(&cx, |host, _| host.splitter.live_fraction().unwrap());
        // 200 px up of 803: the second pane grows by 200 / 803.
        assert!((live - (0.32 + 200. / 803.)).abs() < 0.01, "{live}");
        cx.simulate_mouse_up(point(px(100.), start.y - px(200.)), MouseButton::Left, Modifiers::none());
        assert_eq!(committed.borrow().len(), 1, "one commit, on mouse up");
        let second = cx.debug_bounds("host-second").unwrap().size.height;
        assert!(f32::from(second) > 0.5 * 800., "the second pane grew: {second:?}");
    }

    #[gpui_kit::test]
    fn double_click_applies_the_maximized_fraction(cx: &mut TestAppContext) {
        let (view, mut cx, committed) = host(cx, SplitAxis::Rows);
        let divider = cx.debug_bounds("host-divider").unwrap();
        cx.simulate_event(MouseDownEvent {
            position: point(px(100.), divider.origin.y + px(1.)),
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        assert_eq!(*committed.borrow(), vec![0.60]);
        assert!(!view.read_with(&cx, |host, _| host.splitter.is_dragging()));
    }

    /// The press focuses the divider; when the drag ends the focus goes back to the target. A divider
    /// focused with an explicit `focus` (the Tab case) is not touched by anything but a drag.
    #[gpui_kit::test]
    fn a_drag_gives_the_focus_back(cx: &mut TestAppContext) {
        let (view, mut cx, _) = host(cx, SplitAxis::Rows);
        let (divider_focus, target) =
            view.read_with(&cx, |host, _| (host.splitter.focus_handle().clone(), host.target.clone()));
        cx.update(|window, cx| window.focus(&target, cx));
        let divider = cx.debug_bounds("host-divider").unwrap();
        let start = point(px(100.), divider.origin.y + px(1.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        // Held: the divider may keep the focus, and arrow keys reach it.
        cx.update(|window, cx| window.focus(&divider_focus, cx));
        assert!(cx.update(|window, _| divider_focus.is_focused(window)));
        cx.simulate_mouse_move(point(px(100.), start.y - px(100.)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(point(px(100.), start.y - px(100.)), MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|window, _| target.is_focused(window)), "the focus is back after the drag");
        assert!(!cx.update(|window, _| divider_focus.is_focused(window)));
    }

    #[gpui_kit::test]
    fn a_double_click_gives_the_focus_back(cx: &mut TestAppContext) {
        let (view, mut cx, _) = host(cx, SplitAxis::Rows);
        let (divider_focus, target) =
            view.read_with(&cx, |host, _| (host.splitter.focus_handle().clone(), host.target.clone()));
        cx.update(|window, cx| window.focus(&divider_focus, cx));
        let divider = cx.debug_bounds("host-divider").unwrap();
        cx.simulate_event(MouseDownEvent {
            position: point(px(100.), divider.origin.y + px(1.)),
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.run_until_parked();
        assert!(cx.update(|window, _| target.is_focused(window)));
    }

    /// Nothing moves the focus when the divider does not have it (the user is typing elsewhere).
    #[gpui_kit::test]
    fn a_focus_elsewhere_stays(cx: &mut TestAppContext) {
        let (view, mut cx, _) = host(cx, SplitAxis::Rows);
        let other = cx.update(|_, cx| cx.focus_handle());
        let target = view.read_with(&cx, |host, _| host.target.clone());
        cx.update(|window, cx| window.focus(&other, cx));
        view.update_in(&mut cx, |host, window, cx| host.splitter.return_focus(&target, window, cx));
        cx.run_until_parked();
        assert!(cx.update(|window, _| other.is_focused(window)));
    }

    #[gpui_kit::test]
    fn columns_divider_is_three_px_wide(cx: &mut TestAppContext) {
        let (_view, mut cx, _) = host(cx, SplitAxis::Columns);
        let divider = cx.debug_bounds("host-divider").expect("divider");
        assert_eq!(f32::from(divider.size.width), THICKNESS);
        assert_eq!(f32::from(divider.size.height), 803.);
    }
}
