//! minimap: P4.5 Task 6 (`<MiniMap pannable zoomable class="!bg-background/95" />`, `SDD:2171`, over
//! `@vue-flow/minimap` 1.5.4 defaults, read from `node_modules/@vue-flow/minimap/dist/vue-flow-minimap.mjs`)
//! and the canvas overlays.
//!
//! 200 x 150 at the bottom right of the canvas pane (vue-flow's panel `margin: 15px`). It draws every table
//! card and layer box the canvas draws, the visible region of the main viewport as a window in a mask, and
//! pans (a press anywhere starts the drag, as d3-zoom does on the svg; no click-to-centre) and zooms (wheel) the
//! main viewport. The view box adds `offsetScale (5) x viewScale` on every side, so the content is fitted into
//! `200 / 1.05 x 150 / 1.05` and centred: an inset of about 4.76 x 3.57 px, not a flat 5 px.
//! Defaults checked against the package: size 200 x 150, `nodeColor` `#e2e2e2`, `maskColor`
//! `rgb(240, 240, 240, 0.6)`, `offsetScale` 5, `zoomStep` 1 (`SDD:2171` passes none).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    canvas, div, prelude::*, rgb, rgba, AnyElement, Bounds, Context, CursorStyle, MouseButton, MouseDownEvent, Pixels,
    Point, ScrollEvent, Window,
};

use super::canvas::ER_ZOOM;
use super::dialog::DiagramDialog;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::canvas::{minimap_geometry, window_drag, MinimapGeometry, ScenePoint, SceneRect, ViewPoint};
use crate::workspace::metrics::ds;

/// `MiniMap` default `width` / `height`.
pub const MINIMAP_WIDTH: f32 = 200.;
pub const MINIMAP_HEIGHT: f32 = 150.;
/// `offsetScale` (5): the view box is the fitted area plus `5 x viewScale` on each side, so the area is
/// `size / (1 + 2 x 5 / size)` (`vue-flow-minimap.mjs` `viewBox`) and the margin the rest, per axis.
const MINIMAP_OFFSET_SCALE: f32 = 5.;
pub const MINIMAP_PAD_X: f32 = MINIMAP_WIDTH / 2. * (1. - 1. / (1. + 2. * MINIMAP_OFFSET_SCALE / MINIMAP_WIDTH));
pub const MINIMAP_PAD_Y: f32 = MINIMAP_HEIGHT / 2. * (1. - 1. / (1. + 2. * MINIMAP_OFFSET_SCALE / MINIMAP_HEIGHT));
/// `.vue-flow__panel { margin: 15px }`.
const MINIMAP_MARGIN: f32 = 15.;
/// The zoom handler's `2 ** (-deltaY * 0.002 * zoomStep)` with `zoomStep` 1 (`vue-flow-minimap.mjs` `zoomHandler`).
const WHEEL_RATE: f32 = 0.002;
/// `nodeColor` default.
const NODE_COLOR: u32 = 0xe2e2e2;
/// `maskColor` default, `rgb(240, 240, 240, 0.6)`.
const MASK_COLOR: u32 = 0xf0f0f099;

/// The minimap's own state: where it was last laid out and the pointer of a running drag.
#[derive(Default)]
pub(super) struct MinimapState {
    bounds: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Point<Pixels>>,
}

/// The scene distance the viewport moves per minimap px, relative to `viewScale`: `max(1, zoom) / zoom`.
pub fn pan_gain(zoom: f32) -> f32 {
    zoom.max(1.) / zoom
}

impl DiagramDialog {
    /// The overlays on the canvas pane: the zoom controls (bottom left, `SDD:2173`) and the minimap (bottom
    /// right, `SDD:2171`).
    pub(super) fn render_canvas_overlays(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![self.render_zoom_controls(cx), self.render_minimap(cx)]
    }

    /// Whether a minimap drag is running.
    pub fn minimap_dragging(&self) -> bool {
        self.minimap.drag.is_some()
    }

    /// The geometry of the minimap now (`content` falls back to the visible rect for an empty canvas).
    pub fn minimap_geometry(&self, cx: &gpui_kit::App) -> MinimapGeometry {
        let diagram = self.canvas.read(cx);
        let visible = diagram.canvas().read(cx).viewport().visible_scene_rect();
        let content = diagram.content_rect().unwrap_or(visible);
        minimap_geometry(content, visible, (MINIMAP_WIDTH - 2. * MINIMAP_PAD_X, MINIMAP_HEIGHT - 2. * MINIMAP_PAD_Y))
    }

    /// A press anywhere starts the pan drag (`pannable`: d3-zoom on the svg). The `@click` of the package is
    /// not bound by Vue (`SDD:2171`), so a press outside the window box moves nothing by itself.
    pub fn minimap_press(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.minimap.drag = Some(position);
        cx.notify();
    }

    /// A move while dragging (`panHandler`): the translate moves by `movement x viewScale x max(1, zoom)`, so
    /// the viewport centre moves by the pointer delta over the minimap scale, times `max(1, zoom) / zoom`
    /// (the window box trails the pointer below zoom 1).
    pub fn minimap_drag_to(&mut self, position: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let Some(last) = self.minimap.drag else { return };
        let rem = f32::from(window.rem_size());
        let to_design = |px: Pixels| f32::from(px) * 16. / rem;
        let (dx, dy) = (to_design(position.x - last.x), to_design(position.y - last.y));
        self.minimap.drag = Some(position);
        let geometry = self.minimap_geometry(cx);
        let canvas = self.canvas.read(cx).canvas().clone();
        let centre = canvas.read(cx).viewport().visible_scene_rect().center();
        let zoom = canvas.read(cx).viewport().zoom();
        let gain = pan_gain(zoom) / geometry.scale;
        let target = ScenePoint { x: centre.x + dx * gain, y: centre.y + dy * gain };
        canvas.update(cx, |canvas, cx| canvas.center_on(target, cx));
    }

    pub fn minimap_release(&mut self, cx: &mut Context<Self>) {
        if self.minimap.drag.take().is_some() {
            cx.notify();
        }
    }

    /// The wheel zooms the main viewport around its centre (`d3Zoom.scaleTo`, `zoomStep` 10): `dy` is gpui's
    /// scroll y in design px (a positive y zooms in, as on the canvas).
    pub fn minimap_wheel(&mut self, dy: f32, cx: &mut Context<Self>) {
        let canvas = self.canvas.read(cx).canvas().clone();
        let (zoom, (width, height)) = {
            let viewport = canvas.read(cx).viewport();
            (viewport.zoom(), viewport.viewport_size())
        };
        let target = ER_ZOOM.clamp(zoom * (dy * WHEEL_RATE).exp2());
        let centre = ViewPoint { x: width / 2., y: height / 2. };
        canvas.update(cx, |canvas, cx| canvas.set_zoom(target, Some(centre), cx));
    }

    fn render_minimap(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let geometry = self.minimap_geometry(cx);
        let (cards, layers): (Vec<SceneRect>, Vec<SceneRect>) = {
            let diagram = self.canvas.read(cx);
            let cards = diagram.card_ids().iter().filter_map(|id| diagram.card_rect(id)).collect();
            let layers = diagram.scene().layers.iter().filter_map(|layer| diagram.layer_rect(&layer.id)).collect();
            (cards, layers)
        };
        let node = |rect: SceneRect| {
            let r = geometry.rect_to_minimap(rect);
            div()
                .absolute()
                .left(ds(r.x + MINIMAP_PAD_X))
                .top(ds(r.y + MINIMAP_PAD_Y))
                .w(ds(r.w))
                .h(ds(r.h))
                .rounded(ds(2.))
                .bg(rgb(NODE_COLOR))
        };

        // The mask: the minimap area minus the window, as four bands (an `evenodd` path in vue-flow).
        let full = SceneRect { x: 0., y: 0., w: MINIMAP_WIDTH, h: MINIMAP_HEIGHT };
        let window_box = {
            let v = geometry.viewport;
            let (x0, y0) = ((v.x + MINIMAP_PAD_X).clamp(0., full.w), (v.y + MINIMAP_PAD_Y).clamp(0., full.h));
            let (x1, y1) =
                ((v.right() + MINIMAP_PAD_X).clamp(0., full.w), (v.bottom() + MINIMAP_PAD_Y).clamp(0., full.h));
            SceneRect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
        };
        let band = |rect: SceneRect| {
            div()
                .absolute()
                .left(ds(rect.x))
                .top(ds(rect.y))
                .w(ds(rect.w.max(0.)))
                .h(ds(rect.h.max(0.)))
                .bg(rgba(MASK_COLOR))
        };
        let bands = [
            SceneRect { x: 0., y: 0., w: full.w, h: window_box.y },
            SceneRect { x: 0., y: window_box.bottom(), w: full.w, h: full.h - window_box.bottom() },
            SceneRect { x: 0., y: window_box.y, w: window_box.x, h: window_box.h },
            SceneRect { x: window_box.right(), y: window_box.y, w: full.w - window_box.right(), h: window_box.h },
        ];

        let weak = cx.entity().downgrade();
        let (down, wheel, moves, up) = (weak.clone(), weak.clone(), weak.clone(), weak);
        let measured = self.minimap.bounds.clone();
        let dragging = self.minimap.drag.is_some();
        div()
            .id("diagram-minimap")
            .debug_selector(|| "diagram-minimap".into())
            // The canvas is under it: a press or a wheel here is the minimap's alone.
            .occlude()
            .absolute()
            .bottom(ds(MINIMAP_MARGIN))
            .right(ds(MINIMAP_MARGIN))
            .w(ds(MINIMAP_WIDTH))
            .h(ds(MINIMAP_HEIGHT))
            .overflow_hidden()
            .bg(with_opacity(theme.background, 0.95))
            .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
                let _ = down.update(cx, |dialog, cx| dialog.minimap_press(event.position, cx));
                cx.stop_propagation();
            })
            .on_scroll(move |event: &ScrollEvent, window, cx| {
                let rem = f32::from(window.rem_size());
                let delta = event.delta.pixel_delta(window.line_height());
                let dy = f32::from(delta.y) * 16. / rem;
                let _ = wheel.update(cx, |dialog, cx| dialog.minimap_wheel(dy, cx));
                cx.stop_propagation();
            })
            .child(
                canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .children(layers.into_iter().map(&node))
            .children(cards.into_iter().map(&node))
            .children(bands.into_iter().map(band))
            .child(
                div()
                    .debug_selector(|| "diagram-minimap-viewport".into())
                    .absolute()
                    .left(ds(window_box.x))
                    .top(ds(window_box.y))
                    .w(ds(window_box.w))
                    .h(ds(window_box.h)),
            )
            .child(window_drag(
                dragging,
                CursorStyle::ClosedHand,
                move |event, window, cx| {
                    let _ = moves.update(cx, |dialog, cx| {
                        // A release outside the window may never reach us: a move with no button down ends it.
                        if event.pressed_button == Some(MouseButton::Left) {
                            dialog.minimap_drag_to(event.position, window, cx);
                        } else {
                            dialog.minimap_release(cx);
                        }
                    });
                },
                move |_, _, cx| {
                    let _ = up.update(cx, |dialog, cx| dialog.minimap_release(cx));
                },
            ))
            .into_any_element()
    }
}
