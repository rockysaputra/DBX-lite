//! `PanZoomCanvas` (the state entity) and `PanZoomSurface` (the element a host builds each frame).
//!
//! Layers, bottom to top: grid, `paint_below`, items (real elements, positioned and sized by the
//! zoom), `paint_above`. The root clips (`overflow_hidden`, and a content mask around each paint
//! layer, because a bare `canvas()` inherits the window-wide mask).
//!
//! Units. Window events arrive in window `Pixels`; the model works in design px. [`to_design`] is the
//! one place that converts (`px * 16 / rem`); wheel and drag deltas, zoom anchors and
//! [`PanZoomCanvas::scene_point`] all go through it, so a UI scale other than 100 % does not make a
//! drag drift away from the pointer.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    canvas, div, fill, point, prelude::*, px, size, AnyElement, App, Bounds, ContentMask, Context, CursorStyle,
    ElementId, Entity, EventEmitter, FocusHandle, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PinchEvent, Pixels, Point, Rems, RenderOnce, ScrollEvent, Subscription, TouchPhase,
    Window,
};

use super::model::{
    visible_items, CanvasTransform, CanvasViewport, PanClamp, ScenePoint, SceneRect, ViewPoint, ZoomLimits,
};
use super::paint::CanvasPaint;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `diagramZoom.ts` `WHEEL_ZOOM_SENSITIVITY`, the explain canvas's wheel rate.
const WHEEL_ZOOM_SENSITIVITY: f32 = 0.003;
/// Items this far (scene units) outside the viewport are not built.
const CULL_MARGIN: f32 = 64.;
/// Grids denser than this (design px between marks, after zoom) are skipped.
const MIN_GRID_STEP: f32 = 4.;

/// The one window-px to design-px conversion: `rem / 16` screen px per design px.
fn to_design(window_px: Pixels, rem: f32) -> f32 {
    f32::from(window_px) * 16. / rem
}

/// `diagramZoom.ts:zoomFromWheelDelta`; `delta_y` is the browser's (positive = content scrolls up).
/// `rate` is `CanvasConfig::wheel_zoom_rate`.
fn zoom_from_wheel_delta(zoom: f32, delta_y: f32, rate: f32) -> f32 {
    zoom * (-delta_y * rate).exp()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelMode {
    Pan,
    Zoom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridBackground {
    None,
    /// Fixed 1 px lines, the surface's background (EPD:219-226): they do not follow pan or zoom.
    Lines {
        spacing: f32,
    },
    /// Dots on a scene grid: they follow pan and zoom (vue-flow `Background`).
    Dots {
        spacing: f32,
    },
}

/// Bits of [`CanvasConfig::pan_buttons`].
pub const PAN_BUTTON_MIDDLE: u8 = 1;
pub const PAN_BUTTON_RIGHT: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasConfig {
    pub limits: ZoomLimits,
    pub clamp: PanClamp,
    pub wheel: WheelMode,
    pub pinch_zoom: bool,
    /// Left-drag on empty background pans (EPD:180-186).
    pub background_drag_pans: bool,
    /// Space held + drag pans anywhere (P4.5, r6 §3.6).
    pub space_drag_pans: bool,
    /// Middle and right drags pan too (Vue's `startPan` binds `@mousedown` with no button check,
    /// EPD:180-186). When false only the left button pans.
    pub pan_any_button: bool,
    /// Extra buttons that pan besides the left one when `pan_any_button` is false: a mask of
    /// [`PAN_BUTTON_MIDDLE`] and [`PAN_BUTTON_RIGHT`] (vue-flow's `panOnDrag = true` pans with the left
    /// and middle buttons, `buttonAllowed` in its d3 filter).
    pub pan_buttons: u8,
    /// `WheelMode::Zoom` scales the zoom by `exp(-delta_y * wheel_zoom_rate)`: 0.003 for explain
    /// (`diagramZoom.ts`), `0.002 * ln 2` for d3-zoom's `2^(-delta_y * 0.002)` (the ER canvas).
    pub wheel_zoom_rate: f32,
    pub grid: GridBackground,
}

impl CanvasConfig {
    /// Content clamp, wheel pans, no pinch, background drag, 28 px lines (EPD:219-226).
    pub const EXPLAIN: CanvasConfig = CanvasConfig {
        limits: ZoomLimits::EXPLAIN,
        clamp: PanClamp::Content,
        wheel: WheelMode::Pan,
        pinch_zoom: false,
        background_drag_pans: true,
        space_drag_pans: false,
        pan_any_button: true,
        pan_buttons: 0,
        wheel_zoom_rate: WHEEL_ZOOM_SENSITIVITY,
        grid: GridBackground::Lines { spacing: 28. },
    };
}

pub enum CanvasEvent {
    /// Zoom or scroll changed (the % label, a minimap).
    ViewportChanged,
    /// A press that hit no item; the point is where it landed.
    BackgroundPressed(ScenePoint),
}

/// What the surface's probe measured last frame.
#[derive(Clone, Copy, PartialEq)]
struct Measure {
    bounds: Bounds<Pixels>,
    rem: f32,
}

impl Default for Measure {
    fn default() -> Self {
        Self { bounds: Bounds::default(), rem: 16. }
    }
}

/// An active background / Space drag: the pointer and the scroll at the press (Vue's `panOrigin`).
#[derive(Clone, Copy)]
struct Drag {
    button: MouseButton,
    pointer: Point<Pixels>,
    scroll: ViewPoint,
}

/// A running pinch: the zoom at `TouchPhase::Started` and the product of the incremental deltas
/// (`zoomFromGestureScale`: `start * scale`).
#[derive(Clone, Copy)]
struct Pinch {
    start: f32,
    product: f32,
}

pub struct PanZoomCanvas {
    viewport: CanvasViewport,
    config: CanvasConfig,
    measure: Rc<Cell<Measure>>,
    hit_rects: Vec<SceneRect>,
    drag: Option<Drag>,
    pinch: Option<Pinch>,
    fit_pending: bool,
    space_down: bool,
    focus: FocusHandle,
    subscribed: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CanvasEvent> for PanZoomCanvas {}

impl PanZoomCanvas {
    pub fn new(config: CanvasConfig, cx: &mut Context<Self>) -> Self {
        Self {
            viewport: CanvasViewport::new(config.limits, config.clamp),
            config,
            measure: Rc::new(Cell::new(Measure::default())),
            hit_rects: Vec::new(),
            drag: None,
            pinch: None,
            fit_pending: false,
            space_down: false,
            focus: cx.focus_handle(),
            subscribed: false,
            _subscriptions: Vec::new(),
        }
    }

    pub fn viewport(&self) -> &CanvasViewport {
        &self.viewport
    }

    pub fn config(&self) -> &CanvasConfig {
        &self.config
    }

    /// Content rect and the item rects used for background hit-testing (EPD:182 `closest("[data-plan-node]")`).
    pub fn set_content(&mut self, rect: SceneRect, hit_rects: Vec<SceneRect>, cx: &mut Context<Self>) {
        if rect == self.viewport.content_rect() && hit_rects == self.hit_rects {
            return;
        }
        let before = self.viewport.transform();
        self.viewport.set_content_rect(rect);
        self.hit_rects = hit_rects;
        // The host rebuilds its items for new content anyway; the event is for a re-clamped scroll.
        self.changed(self.viewport.transform() != before, cx);
        cx.notify();
    }

    /// `nextTick(fit)` (EPD:194): fits once the surface has a measured size. Called with bounds already
    /// known it fits right after the current update; called before the first layout, the frame that
    /// measures the surface does it.
    pub fn request_fit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fit_pending = true;
        cx.defer_in(window, |this, window, cx| this.sync(window, cx));
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        let changed = self.viewport.zoom_in();
        self.changed(changed, cx);
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        let changed = self.viewport.zoom_out();
        self.changed(changed, cx);
    }

    pub fn fit(&mut self, cx: &mut Context<Self>) {
        let changed = self.viewport.fit();
        self.changed(changed, cx);
    }

    /// `anchor` is in view design px (see [`CanvasViewport::set_zoom`]).
    pub fn set_zoom(&mut self, zoom: f32, anchor: Option<ViewPoint>, cx: &mut Context<Self>) {
        let changed = self.viewport.set_zoom(zoom, anchor);
        self.changed(changed, cx);
    }

    pub fn center_on(&mut self, p: ScenePoint, cx: &mut Context<Self>) {
        let before = self.viewport.transform();
        self.viewport.center_on(p);
        self.changed(self.viewport.transform() != before, cx);
    }

    /// Sets the scroll offset (design px, re-clamped like a drag) and emits `ViewportChanged` when it moved:
    /// restores a saved viewport, or puts the view back after a reset (`ExplainDiagram::remount`).
    pub fn scroll_to(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        let before = self.viewport.transform();
        self.viewport.scroll_to(x, y);
        self.changed(self.viewport.transform() != before, cx);
    }

    pub fn is_panning(&self) -> bool {
        self.drag.is_some()
    }

    /// Whether a held Space is currently turning drags into pans (cleared on blur and deactivation).
    pub fn is_space_down(&self) -> bool {
        self.space_down
    }

    /// A window position as a scene point (P4.5 node drag, hosts' own hit tests). Uses the surface
    /// bounds and rem measured by the last frame, so `cx` is not needed.
    pub fn scene_point(&self, window_pos: Point<Pixels>, _cx: &App) -> ScenePoint {
        let measure = self.measure.get();
        self.viewport.transform().to_scene(Self::view_point(window_pos, &measure, measure.rem))
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// A window position in the surface's design px.
    fn view_point(window_pos: Point<Pixels>, measure: &Measure, rem: f32) -> ViewPoint {
        let local = window_pos - measure.bounds.origin;
        ViewPoint { x: to_design(local.x, rem), y: to_design(local.y, rem) }
    }

    fn changed(&mut self, changed: bool, cx: &mut Context<Self>) -> bool {
        if changed {
            cx.emit(CanvasEvent::ViewportChanged);
            cx.notify();
        }
        changed
    }

    /// The surface size last measured, in design px.
    fn measured_size(&self) -> (f32, f32) {
        let m = self.measure.get();
        (to_design(m.bounds.size.width, m.rem), to_design(m.bounds.size.height, m.rem))
    }

    fn needs_sync(&self) -> bool {
        let (w, h) = self.measured_size();
        !self.subscribed || self.viewport.viewport_size() != (w, h) || (self.fit_pending && w > 0. && h > 0.)
    }

    /// Copies the measured size into the model, runs a pending fit, and (once) hooks the focus loss and
    /// window deactivation that release a held Space.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.subscribed {
            self.subscribed = true;
            let focus = self.focus.clone();
            self._subscriptions.push(cx.on_blur(&focus, window, |this, _, cx| this.release_space(cx)));
            self._subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.release_space(cx);
                }
            }));
        }
        let (w, h) = self.measured_size();
        let mut changed = self.viewport.set_viewport_size(w, h);
        if self.fit_pending && w > 0. && h > 0. {
            self.fit_pending = false;
            changed |= self.viewport.fit();
        }
        if self.changed(changed, cx) {
            window.refresh();
        }
    }

    /// A Space key-up may never arrive (focus moved, window deactivated), so those clear it too.
    fn release_space(&mut self, cx: &mut Context<Self>) {
        if self.space_down {
            self.space_down = false;
            cx.notify();
        }
    }

    /// Mouse down on the surface, in the capture phase (so a Space-pan press never reaches the items).
    /// True when a pan started.
    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let left = event.button == MouseButton::Left;
        let other = match event.button {
            MouseButton::Middle => self.config.pan_any_button || self.config.pan_buttons & PAN_BUTTON_MIDDLE != 0,
            MouseButton::Right => self.config.pan_any_button || self.config.pan_buttons & PAN_BUTTON_RIGHT != 0,
            _ => false,
        };
        if !left && !other {
            return false;
        }
        let rem = f32::from(window.rem_size());
        let view = Self::view_point(event.position, &self.measure.get(), rem);
        let scene = self.viewport.transform().to_scene(view);
        let space = self.config.space_drag_pans && self.space_down;
        // A press on an item never starts a pan (EPD:182) and is not a background press.
        if !space && self.hit_rects.iter().any(|rect| rect.contains(scene)) {
            return false;
        }
        if self.config.space_drag_pans {
            window.focus(&self.focus, cx);
        }
        if !space && left {
            cx.emit(CanvasEvent::BackgroundPressed(scene));
        }
        if space || self.config.background_drag_pans {
            self.drag =
                Some(Drag { button: event.button, pointer: event.position, scroll: self.viewport.transform().scroll });
            cx.notify();
            return true;
        }
        false
    }

    /// A window mouse move while a drag runs (`onPanMove`, EPD:172-177). True when the view moved.
    fn drag_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.drag else { return false };
        // A release outside the window may never reach us: a move with no button down ends the drag.
        if event.pressed_button != Some(drag.button) {
            self.end_drag(cx);
            return false;
        }
        let rem = f32::from(window.rem_size());
        let delta = event.position - drag.pointer;
        let before = self.viewport.transform();
        self.viewport.scroll_to(drag.scroll.x - to_design(delta.x, rem), drag.scroll.y - to_design(delta.y, rem));
        self.changed(self.viewport.transform() != before, cx)
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let rem = f32::from(window.rem_size());
        let delta = event.delta.pixel_delta(window.line_height());
        let (dx, dy) = (to_design(delta.x, rem), to_design(delta.y, rem));
        match self.config.wheel {
            WheelMode::Pan => {
                let changed = self.viewport.pan_by(dx, dy);
                self.changed(changed, cx)
            }
            WheelMode::Zoom => {
                let anchor = Self::view_point(event.position, &self.measure.get(), rem);
                // gpui's y is the browser's `deltaY` negated (a negative y moves the content up).
                let zoom = zoom_from_wheel_delta(self.viewport.zoom(), -dy, self.config.wheel_zoom_rate);
                let changed = self.viewport.set_zoom(zoom, Some(anchor));
                self.changed(changed, cx)
            }
        }
    }

    fn pinch(&mut self, event: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.config.pinch_zoom {
            return false;
        }
        if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.pinch = None;
            return false;
        }
        let zoom = self.viewport.zoom();
        let mut pinch = match self.pinch {
            Some(pinch) if event.phase != TouchPhase::Started => pinch,
            _ => Pinch { start: zoom, product: 1. },
        };
        pinch.product *= 1. + event.delta;
        self.pinch = Some(pinch);
        let rem = f32::from(window.rem_size());
        let anchor = Self::view_point(event.position, &self.measure.get(), rem);
        let changed = self.viewport.set_zoom(pinch.start * pinch.product, Some(anchor));
        self.changed(changed, cx)
    }

    fn key(&mut self, event_key: &str, down: bool, cx: &mut Context<Self>) -> bool {
        if !self.config.space_drag_pans || event_key != "space" {
            return false;
        }
        if self.space_down != down {
            self.space_down = down;
            cx.notify();
        }
        true
    }
}

/// What item builders scale their own lengths with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasScale {
    pub zoom: f32,
}

impl CanvasScale {
    /// A design length at the zoom, as rems (the UI scale still applies).
    pub fn px(&self, design: f32) -> Rems {
        ds(design * self.zoom)
    }
}

type PaintFn = Rc<dyn Fn(&CanvasPaint, &mut Window, &mut App)>;

/// Built by the host each frame.
pub fn pan_zoom_surface(id: impl Into<ElementId>, canvas: &Entity<PanZoomCanvas>, cx: &App) -> PanZoomSurface {
    let state = canvas.read(cx);
    let (vw, vh) = state.viewport.viewport_size();
    PanZoomSurface {
        id: id.into(),
        canvas: canvas.clone(),
        transform: state.viewport.transform(),
        visible: state.viewport.visible_scene_rect(),
        // Until the surface is measured every item is built; the measuring frame re-renders the host.
        cull: vw > 0. && vh > 0.,
        measure: state.measure.clone(),
        config: state.config,
        panning: state.is_panning(),
        theme: DbxTheme::get(cx),
        below: Vec::new(),
        above: Vec::new(),
        items: Vec::new(),
        on_pointer_move: None,
        on_pointer_leave: None,
    }
}

#[derive(IntoElement)]
pub struct PanZoomSurface {
    id: ElementId,
    canvas: Entity<PanZoomCanvas>,
    transform: CanvasTransform,
    visible: SceneRect,
    cull: bool,
    measure: Rc<Cell<Measure>>,
    config: CanvasConfig,
    panning: bool,
    theme: DbxTheme,
    below: Vec<PaintFn>,
    above: Vec<PaintFn>,
    items: Vec<AnyElement>,
    on_pointer_move: Option<Rc<dyn Fn(ScenePoint, &mut Window, &mut App)>>,
    on_pointer_leave: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
}

impl PanZoomSurface {
    pub fn paint_below(mut self, f: impl Fn(&CanvasPaint, &mut Window, &mut App) + 'static) -> Self {
        self.below.push(Rc::new(f));
        self
    }

    /// One element at a scene rect: positioned and sized x zoom; skipped outside the viewport (64 px margin).
    pub fn item(mut self, rect: SceneRect, build: impl FnOnce(CanvasScale) -> AnyElement) -> Self {
        if self.cull && visible_items(&[((), rect)], self.visible, CULL_MARGIN).is_empty() {
            return self;
        }
        let v = self.transform.rect_to_view(rect);
        let element = div()
            .absolute()
            .left(ds(v.x))
            .top(ds(v.y))
            .w(ds(v.w))
            .h(ds(v.h))
            .child(build(CanvasScale { zoom: self.transform.zoom }))
            .into_any_element();
        self.items.push(element);
        self
    }

    pub fn paint_above(mut self, f: impl Fn(&CanvasPaint, &mut Window, &mut App) + 'static) -> Self {
        self.above.push(Rc::new(f));
        self
    }

    /// Pointer moves over the surface (not while panning), in scene coordinates; edge hover.
    pub fn on_pointer_move(mut self, f: impl Fn(ScenePoint, &mut Window, &mut App) + 'static) -> Self {
        self.on_pointer_move = Some(Rc::new(f));
        self
    }

    /// The pointer left the surface (the root's hover turned false): clears a host's edge hover.
    pub fn on_pointer_leave(mut self, f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_pointer_leave = Some(Rc::new(f));
        self
    }

    /// A paint layer: clipped to the surface, run with the transform of this frame.
    fn layer(&self, fns: &[PaintFn]) -> impl IntoElement {
        let fns = fns.to_vec();
        let transform = self.transform;
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let paint = CanvasPaint { bounds, transform, rem: f32::from(window.rem_size()) };
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for f in &fns {
                        f(&paint, window, cx);
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// Measures the surface, draws the grid, and asks the canvas to sync when the size changed.
    fn frame(&self) -> impl IntoElement {
        let (measure, canvas_entity) = (self.measure.clone(), self.canvas.clone());
        let (grid, transform, theme) = (self.config.grid, self.transform, self.theme);
        canvas(
            move |bounds, window, _| measure.set(Measure { bounds, rem: f32::from(window.rem_size()) }),
            move |bounds, _, window, cx| {
                let rem = f32::from(window.rem_size());
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint_grid(grid, transform, &theme, bounds, rem, window);
                });
                if canvas_entity.read(cx).needs_sync() {
                    let canvas_entity = canvas_entity.clone();
                    window.defer(cx, move |window, cx| {
                        canvas_entity.update(cx, |this, cx| this.sync(window, cx));
                    });
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

impl RenderOnce for PanZoomSurface {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let canvas_entity = self.canvas.clone();
        let config = self.config;
        let focus = canvas_entity.read(cx).focus.clone();
        let (frame, below, above) = (self.frame(), self.layer(&self.below), self.layer(&self.above));

        let on_wheel = canvas_entity.clone();
        let on_pinch = canvas_entity.clone();
        let on_down = canvas_entity.clone();
        let on_key_down = canvas_entity.clone();
        let on_key_up = canvas_entity.clone();
        let on_hover = canvas_entity.clone();
        let pointer_move = self.on_pointer_move.clone();
        let pointer_leave = self.on_pointer_leave.clone();

        let drag_move = canvas_entity.clone();
        let drag_up = canvas_entity.clone();

        div()
            .id(self.id)
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor(CursorStyle::OpenHand)
            .when(config.space_drag_pans, |d| {
                d.track_focus(&focus)
                    .on_key_down(move |event: &KeyDownEvent, _, cx| {
                        if on_key_down.update(cx, |this, cx| this.key(&event.keystroke.key, true, cx)) {
                            cx.stop_propagation();
                        }
                    })
                    .on_key_up(move |event: &KeyUpEvent, _, cx| {
                        on_key_up.update(cx, |this, cx| this.key(&event.keystroke.key, false, cx));
                    })
            })
            .on_scroll(move |event: &ScrollEvent, window, cx| {
                if on_wheel.update(cx, |this, cx| this.wheel(event, window, cx)) {
                    window.refresh();
                }
                cx.stop_propagation();
            })
            .on_pinch(move |event: &PinchEvent, window, cx| {
                if on_pinch.update(cx, |this, cx| this.pinch(event, window, cx)) {
                    window.refresh();
                }
            })
            .capture_any_mouse_down(move |event: &MouseDownEvent, window, cx| {
                if on_down.update(cx, |this, cx| this.press(event, window, cx)) {
                    // A pan press (background, or Space held) is not the items' press.
                    cx.stop_propagation();
                    window.refresh();
                }
            })
            .when_some(pointer_leave, |d, f| {
                d.on_hover(move |hovered: &bool, window, cx| {
                    if !*hovered {
                        f(window, cx);
                    }
                })
            })
            .when_some(pointer_move, |d, f| {
                d.on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                    if on_hover.read(cx).is_panning() {
                        return;
                    }
                    let scene = on_hover.read(cx).scene_point(event.position, cx);
                    f(scene, window, cx);
                })
            })
            .child(frame)
            .child(below)
            .children(self.items)
            .child(above)
            .when(self.panning, |d| {
                d.child(window_drag(
                    true,
                    CursorStyle::ClosedHand,
                    move |event, window, cx| {
                        if drag_move.update(cx, |this, cx| this.drag_move(event, window, cx)) {
                            window.refresh();
                        }
                    },
                    move |_, window, cx| {
                        drag_up.update(cx, |this, cx| this.end_drag(cx));
                        window.refresh();
                    },
                ))
            })
    }
}

/// `Splitter::probe`'s window-level listeners without the container measuring: an absolute, full-size,
/// invisible child. While `active` it sets `cursor` and routes every window mouse move and release to
/// the callbacks, wherever the pointer is (the pan, a card drag and a minimap drag all need that).
pub fn window_drag(
    active: bool,
    cursor: CursorStyle,
    on_move: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    on_up: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            if !active {
                return;
            }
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

/// The grid behind everything (EPD:219-226: 28 px lines, `--border` at 70 %, one 1 px line per cell).
fn paint_grid(
    grid: GridBackground,
    transform: CanvasTransform,
    theme: &DbxTheme,
    bounds: Bounds<Pixels>,
    rem: f32,
    window: &mut Window,
) {
    let scale = rem / 16.;
    let line = px(scale);
    match grid {
        GridBackground::None => {}
        GridBackground::Lines { spacing } => {
            let step = spacing * scale;
            if spacing < MIN_GRID_STEP {
                return;
            }
            let color = with_opacity(theme.border, 0.7);
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let mut x = 0.;
            while x < width {
                window.paint_quad(fill(
                    Bounds::new(bounds.origin + point(px(x), px(0.)), size(line, bounds.size.height)),
                    color,
                ));
                x += step;
            }
            let mut y = 0.;
            while y < height {
                window.paint_quad(fill(
                    Bounds::new(bounds.origin + point(px(0.), px(y)), size(bounds.size.width, line)),
                    color,
                ));
                y += step;
            }
        }
        GridBackground::Dots { spacing } => {
            let step = spacing * transform.zoom;
            if step < MIN_GRID_STEP {
                return;
            }
            let color = with_opacity(theme.muted_foreground, 0.4);
            let dot = px(transform.zoom.max(1.) * scale * 1.5);
            let (step_px, width, height) = (step * scale, f32::from(bounds.size.width), f32::from(bounds.size.height));
            // The first mark at or after the surface's left / top edge: marks sit on scene multiples of `spacing`.
            let first = |scroll: f32| (step - scroll.rem_euclid(step)).rem_euclid(step) * scale;
            let start = (first(transform.scroll.x), first(transform.scroll.y));
            let mut y = start.1;
            while y < height {
                let mut x = start.0;
                while x < width {
                    window.paint_quad(
                        fill(Bounds::new(bounds.origin + point(px(x), px(y)), size(dot, dot)), color)
                            .corner_radii(dot / 2.),
                    );
                    x += step_px;
                }
                y += step_px;
            }
        }
    }
}
