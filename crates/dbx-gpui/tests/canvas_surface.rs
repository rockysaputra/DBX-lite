//! The pan/zoom canvas surface (`widgets::canvas`) in a test window: a host with a 400 x 300 frame at
//! (100, 100) and a canvas entity whose items are plain divs. Layout is rounded to device pixels by
//! gpui (0.25 px at scale 2), so sizes are compared with a 0.26 px tolerance.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dbx_gpui::widgets::canvas::{
    pan_zoom_surface, CanvasConfig, CanvasEvent, PanClamp, PanZoomCanvas, ScenePoint, SceneRect, WheelMode, ZoomLimits,
};
use gpui_kit::{
    div, point, prelude::*, px, size, Context, Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    PinchEvent, Pixels, Point, Render, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, VisualTestContext, Window,
};

struct Host {
    canvas: Entity<PanZoomCanvas>,
    items: Vec<SceneRect>,
    /// Indices of the items whose builder ran, since the last `clear`.
    built: Rc<RefCell<Vec<usize>>>,
    /// Presses the items' own handlers saw.
    pressed: Rc<Cell<u32>>,
    /// False renders no surface (nothing to measure yet).
    show_surface: bool,
    /// Pointer-leave callbacks the surface reported.
    left: Rc<Cell<u32>>,
}

impl Host {
    fn new(config: CanvasConfig, content: SceneRect, items: Vec<SceneRect>, cx: &mut Context<Self>) -> Self {
        let canvas = cx.new(|cx| PanZoomCanvas::new(config, cx));
        canvas.update(cx, |canvas, cx| canvas.set_content(content, items.clone(), cx));
        // A real host re-renders when the viewport moves.
        cx.observe(&canvas, |_, _, cx| cx.notify()).detach();
        Self {
            canvas,
            items,
            built: Default::default(),
            pressed: Default::default(),
            show_surface: true,
            left: Default::default(),
        }
    }
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.show_surface {
            return div().size_full();
        }
        let left = self.left.clone();
        let mut surface =
            pan_zoom_surface("surface", &self.canvas, cx).on_pointer_leave(move |_, _| left.set(left.get() + 1));
        for (i, rect) in self.items.iter().copied().enumerate() {
            let (built, pressed) = (self.built.clone(), self.pressed.clone());
            surface = surface.item(rect, move |_scale| {
                built.borrow_mut().push(i);
                div()
                    .debug_selector(move || format!("item-{i}"))
                    .size_full()
                    .on_mouse_down(MouseButton::Left, move |_, _, _| pressed.set(pressed.get() + 1))
                    .into_any_element()
            });
        }
        div().size_full().child(
            div()
                .debug_selector(|| "frame".into())
                .absolute()
                .left(px(100.))
                .top(px(100.))
                .w(px(400.))
                .h(px(300.))
                .child(surface),
        )
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> SceneRect {
    SceneRect { x, y, w, h }
}

fn explain() -> CanvasConfig {
    CanvasConfig::EXPLAIN
}

fn settle(cx: &mut VisualTestContext) {
    // Paint measures the surface, a deferred sync copies the size, the host re-renders.
    for _ in 0..3 {
        cx.run_until_parked();
    }
}

fn setup(
    cx: &mut TestAppContext,
    config: CanvasConfig,
    content: SceneRect,
    items: Vec<SceneRect>,
) -> (Entity<Host>, Entity<PanZoomCanvas>, VisualTestContext) {
    let window = cx.add_window(move |_, cx| Host::new(config, content, items, cx));
    let host = window.root(cx).unwrap();
    let canvas = host.read_with(cx, |host, _| host.canvas.clone());
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1000.), px(800.)));
    settle(&mut cx);
    (host, canvas, cx)
}

fn redraw(host: &Entity<Host>, cx: &mut VisualTestContext) {
    host.update(cx, |_, cx| cx.notify());
    settle(cx);
}

fn scroll_of(canvas: &Entity<PanZoomCanvas>, cx: &VisualTestContext) -> (f32, f32) {
    canvas.read_with(cx, |canvas, _| {
        let s = canvas.viewport().transform().scroll;
        (s.x, s.y)
    })
}

fn zoom_of(canvas: &Entity<PanZoomCanvas>, cx: &VisualTestContext) -> f32 {
    canvas.read_with(cx, |canvas, _| canvas.viewport().zoom())
}

fn close(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn frame_origin(cx: &mut VisualTestContext) -> Point<Pixels> {
    cx.debug_bounds("frame").expect("frame").origin
}

fn wheel(cx: &mut VisualTestContext, at: Point<Pixels>, dx: f32, dy: f32) {
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
        source: Default::default(),
    });
}

fn pinch(cx: &mut VisualTestContext, at: Point<Pixels>, delta: f32, phase: TouchPhase) {
    cx.simulate_event(PinchEvent { position: at, delta, modifiers: Modifiers::none(), phase });
}

fn space(cx: &mut VisualTestContext, down: bool) {
    let keystroke = Keystroke::parse("space").unwrap();
    if down {
        cx.simulate_event(KeyDownEvent { keystroke, is_held: false, prefer_character_input: false });
    } else {
        cx.simulate_event(KeyUpEvent { keystroke });
    }
}

/// The canvas takes the keyboard focus (focus needs an active window).
fn focus_canvas(canvas: &Entity<PanZoomCanvas>, cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let handle = canvas.read_with(cx, |canvas, _| canvas.focus_handle().clone());
    cx.update(|window, cx| window.focus(&handle, cx));
    settle(cx);
}

/// Zoom 1.5: an item's laid-out box is its design rect x zoom x rem / 16 (`EPD:226`).
#[gpui_kit::test]
fn items_scale_with_zoom(cx: &mut TestAppContext) {
    let (host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 1000., 1000.), vec![rect(20., 10., 100., 50.)]);
    for rem in [16.0_f32, 20.] {
        cx.update(|window, _| window.set_rem_size(px(rem)));
        // set_rem_size does not invalidate the window: force the frame that re-measures.
        redraw(&host, &mut cx);
        canvas.update(&mut cx, |canvas, cx| canvas.set_zoom(1.5, None, cx));
        settle(&mut cx);
        let scale = rem / 16.;
        let item = cx.debug_bounds("item-0").expect("item-0");
        let frame = cx.debug_bounds("frame").expect("frame");
        let (w, h) = (f32::from(item.size.width), f32::from(item.size.height));
        assert!(close(w, 100. * 1.5 * scale, 0.26), "width {w} at rem {rem}");
        assert!(close(h, 50. * 1.5 * scale, 0.26), "height {h} at rem {rem}");
        let (x, y) = (f32::from(item.origin.x - frame.origin.x), f32::from(item.origin.y - frame.origin.y));
        assert!(close(x, 20. * 1.5 * scale, 0.26), "left {x} at rem {rem}");
        assert!(close(y, 10. * 1.5 * scale, 0.26), "top {y} at rem {rem}");
    }
}

/// `EPD:165-188`: a press on the background pans; a press on an item (`[data-plan-node]`) does not.
#[gpui_kit::test]
fn background_drag_pans_item_press_does_not(cx: &mut TestAppContext) {
    let (host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 3000., 3000.), vec![rect(1400., 1400., 200., 100.)]);
    canvas.update(&mut cx, |canvas, cx| canvas.center_on(ScenePoint { x: 1500., y: 1450. }, cx));
    settle(&mut cx);
    let item = cx.debug_bounds("item-0").expect("the item is on screen").center();

    cx.simulate_mouse_down(item, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(!canvas.read_with(&cx, |c, _| c.is_panning()), "an item press does not pan");
    assert_eq!(host.read_with(&cx, |h, _| h.pressed.get()), 1, "the item's own handler ran");
    cx.simulate_mouse_up(item, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();

    let start = scroll_of(&canvas, &cx);
    let background = frame_origin(&mut cx) + point(px(10.), px(10.));
    cx.simulate_mouse_down(background, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(canvas.read_with(&cx, |c, _| c.is_panning()));
    // The drag follows the window, so the pointer may leave the surface.
    cx.simulate_mouse_move(background + point(px(-30.), px(-20.)), MouseButton::Left, Modifiers::none());
    let moved = scroll_of(&canvas, &cx);
    assert!(close(moved.0, start.0 + 30., 0.01) && close(moved.1, start.1 + 20., 0.01), "{start:?} -> {moved:?}");
    cx.simulate_mouse_up(point(px(900.), px(700.)), MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(!canvas.read_with(&cx, |c, _| c.is_panning()), "a release outside the surface ends the pan");
}

/// At UI scale 125 % (rem 20) the pan still keeps the scene point under the pointer under it.
#[gpui_kit::test]
fn drag_pan_tracks_pointer_at_rem_20(cx: &mut TestAppContext) {
    let (host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 3000., 3000.), vec![]);
    cx.update(|window, _| window.set_rem_size(px(20.)));
    redraw(&host, &mut cx);
    canvas.update(&mut cx, |canvas, cx| canvas.center_on(ScenePoint { x: 1500., y: 1500. }, cx));
    settle(&mut cx);

    let from = frame_origin(&mut cx) + point(px(100.), px(100.));
    let to = from + point(px(40.), px(25.));
    let under = canvas.read_with(&cx, |c, cx| c.scene_point(from, cx));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    let now = canvas.read_with(&cx, |c, cx| c.scene_point(to, cx));
    assert!(close(now.x, under.x, 0.01) && close(now.y, under.y, 0.01), "{under:?} is now at {now:?}");
    // Pan distance in design px: 40 window px at rem 20 = 32.
    let moved = scroll_of(&canvas, &cx);
    let start = (1500. - 160., 1500. - 120.);
    assert!(close(moved.0, start.0 - 32., 0.05) && close(moved.1, start.1 - 20., 0.05), "{moved:?}");
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
}

#[gpui_kit::test]
fn wheel_pans_in_pan_mode(cx: &mut TestAppContext) {
    let (_host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 3000., 3000.), vec![]);
    canvas.update(&mut cx, |canvas, cx| canvas.center_on(ScenePoint { x: 1500., y: 1500. }, cx));
    settle(&mut cx);
    let before = scroll_of(&canvas, &cx);
    let at = cx.debug_bounds("frame").expect("frame").center();
    // A negative y moves the content up, so the scroll offset grows.
    wheel(&mut cx, at, 4., -30.);
    let after = scroll_of(&canvas, &cx);
    assert!(close(after.0, before.0 - 4., 0.01) && close(after.1, before.1 + 30., 0.01), "{before:?} -> {after:?}");
    assert_eq!(zoom_of(&canvas, &cx), 1.0, "pan mode never zooms");
}

#[gpui_kit::test]
fn wheel_zooms_in_zoom_mode_around_pointer(cx: &mut TestAppContext) {
    let config = CanvasConfig {
        limits: ZoomLimits { min: 0.6, max: 1.5, step: 0.1, fit_max: 1.5, fit_padding: 0.1, round_decimals: Some(2) },
        clamp: PanClamp::Free,
        wheel: WheelMode::Zoom,
        ..CanvasConfig::EXPLAIN
    };
    let (_host, canvas, mut cx) = setup(cx, config, rect(0., 0., 1000., 1000.), vec![]);
    let at = cx.debug_bounds("frame").expect("frame").center() + point(px(60.), px(-40.));
    let before = canvas.read_with(&cx, |c, cx| c.scene_point(at, cx));
    // The content moves down (a scroll-up gesture): zoom in, exp(60 x 0.003) = 1.197 -> 1.2.
    wheel(&mut cx, at, 0., 60.);
    let zoom = zoom_of(&canvas, &cx);
    assert!(close(zoom, 1.2, 0.001), "zoom {zoom}");
    let after = canvas.read_with(&cx, |c, cx| c.scene_point(at, cx));
    assert!(close(after.x, before.x, 0.05) && close(after.y, before.y, 0.05), "{before:?} -> {after:?}");
    wheel(&mut cx, at, 0., -400.);
    assert!(zoom_of(&canvas, &cx) < 1.2, "the other direction zooms out");
}

#[gpui_kit::test]
fn pinch_ignored_when_disabled(cx: &mut TestAppContext) {
    let (_host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 1000., 1000.), vec![]);
    let at = cx.debug_bounds("frame").expect("frame").center();
    pinch(&mut cx, at, 0.2, TouchPhase::Started);
    pinch(&mut cx, at, 0.2, TouchPhase::Moved);
    assert_eq!(zoom_of(&canvas, &cx), 1.0);
}

/// `zoomFromGestureScale`: `start x scale`, the scale being the product of the incremental deltas.
#[gpui_kit::test]
fn pinch_zooms_from_gesture_start(cx: &mut TestAppContext) {
    let config = CanvasConfig { pinch_zoom: true, clamp: PanClamp::Free, ..CanvasConfig::EXPLAIN };
    let (_host, canvas, mut cx) = setup(cx, config, rect(0., 0., 1000., 1000.), vec![]);
    let at = cx.debug_bounds("frame").expect("frame").center();
    pinch(&mut cx, at, 0.1, TouchPhase::Started);
    pinch(&mut cx, at, 0.1, TouchPhase::Moved);
    assert!(close(zoom_of(&canvas, &cx), 1.21, 0.001), "1.1 x 1.1");
    pinch(&mut cx, at, 0., TouchPhase::Ended);
    pinch(&mut cx, at, 0.1, TouchPhase::Started);
    assert!(close(zoom_of(&canvas, &cx), 1.33, 0.001), "a new gesture starts from the current zoom: 1.21 x 1.1");
}

/// `nextTick(fit)` (`EPD:194`): asked before the first layout, the fit runs in the frame that measures.
#[gpui_kit::test]
fn fit_waits_for_bounds(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| {
        let mut host = Host::new(explain(), rect(0., 0., 600., 300.), vec![], cx);
        host.show_surface = false;
        host.canvas.update(cx, |canvas, cx| canvas.request_fit(window, cx));
        host
    });
    let host = window.root(cx).unwrap();
    let canvas = host.read_with(cx, |host, _| host.canvas.clone());
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1000.), px(800.)));
    settle(&mut cx);
    assert_eq!(zoom_of(&canvas, &cx), 1.0, "no surface is mounted, so nothing is measured or fitted");
    // The surface mounts (the Canvas tab is shown): the frame that measures it runs the fit.
    host.update(&mut cx, |host, cx| {
        host.show_surface = true;
        cx.notify();
    });
    settle(&mut cx);
    // min(400 / 600, 300 / 300, 1.3) = 0.67.
    assert!(close(zoom_of(&canvas, &cx), 0.67, 0.001), "zoom {}", zoom_of(&canvas, &cx));
}

#[gpui_kit::test]
fn items_outside_viewport_are_not_built(cx: &mut TestAppContext) {
    let items = vec![rect(10., 10., 100., 50.), rect(2000., 2000., 100., 50.)];
    let (host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 3000., 3000.), items);
    let built = host.read_with(&cx, |h, _| h.built.clone());
    built.borrow_mut().clear();
    redraw(&host, &mut cx);
    assert_eq!(built.borrow().iter().copied().collect::<std::collections::BTreeSet<_>>(), [0].into());

    canvas.update(&mut cx, |canvas, cx| canvas.center_on(ScenePoint { x: 2050., y: 2025. }, cx));
    settle(&mut cx);
    built.borrow_mut().clear();
    redraw(&host, &mut cx);
    assert_eq!(built.borrow().iter().copied().collect::<std::collections::BTreeSet<_>>(), [1].into());
}

fn space_config() -> CanvasConfig {
    CanvasConfig { space_drag_pans: true, ..CanvasConfig::EXPLAIN }
}

/// Space held: a press anywhere pans, also on an item.
#[gpui_kit::test]
fn space_drag_pans_over_items(cx: &mut TestAppContext) {
    let (host, canvas, mut cx) =
        setup(cx, space_config(), rect(0., 0., 3000., 3000.), vec![rect(1400., 1400., 200., 100.)]);
    canvas.update(&mut cx, |canvas, cx| canvas.center_on(ScenePoint { x: 1500., y: 1450. }, cx));
    settle(&mut cx);
    focus_canvas(&canvas, &mut cx);
    let item = cx.debug_bounds("item-0").expect("item").center();

    space(&mut cx, true);
    assert!(canvas.read_with(&cx, |c, _| c.is_space_down()));
    let start = scroll_of(&canvas, &cx);
    cx.simulate_mouse_down(item, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(canvas.read_with(&cx, |c, _| c.is_panning()), "Space + press on an item pans");
    assert_eq!(host.read_with(&cx, |h, _| h.pressed.get()), 0, "the item never sees a Space-pan press");
    cx.simulate_mouse_move(item + point(px(20.), px(10.)), MouseButton::Left, Modifiers::none());
    let moved = scroll_of(&canvas, &cx);
    assert!(close(moved.0, start.0 - 20., 0.01) && close(moved.1, start.1 - 10., 0.01), "{start:?} -> {moved:?}");
    cx.simulate_mouse_up(item, MouseButton::Left, Modifiers::none());
    space(&mut cx, false);
    assert!(!canvas.read_with(&cx, |c, _| c.is_space_down()));
}

/// A held Space whose key-up never arrives must not leave the canvas in pan mode.
#[gpui_kit::test]
fn space_released_when_canvas_loses_focus(cx: &mut TestAppContext) {
    let (_host, canvas, mut cx) = setup(cx, space_config(), rect(0., 0., 3000., 3000.), vec![]);
    focus_canvas(&canvas, &mut cx);
    space(&mut cx, true);
    assert!(canvas.read_with(&cx, |c, _| c.is_space_down()));
    cx.update(|window, cx| window.blur(cx));
    settle(&mut cx);
    assert!(!canvas.read_with(&cx, |c, _| c.is_space_down()), "focus loss clears Space");
}

#[gpui_kit::test]
fn space_released_when_window_deactivates(cx: &mut TestAppContext) {
    let (_host, canvas, mut cx) = setup(cx, space_config(), rect(0., 0., 3000., 3000.), vec![]);
    focus_canvas(&canvas, &mut cx);
    space(&mut cx, true);
    assert!(canvas.read_with(&cx, |c, _| c.is_space_down()));
    cx.deactivate_window();
    settle(&mut cx);
    assert!(!canvas.read_with(&cx, |c, _| c.is_space_down()), "deactivation clears Space");
}

#[gpui_kit::test]
fn viewport_changed_emitted_on_zoom_and_pan(cx: &mut TestAppContext) {
    let (_host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 3000., 3000.), vec![]);
    canvas.update(&mut cx, |canvas, cx| canvas.center_on(ScenePoint { x: 1500., y: 1500. }, cx));
    settle(&mut cx);
    let (changed, pressed) = (Rc::new(Cell::new(0_u32)), Rc::new(RefCell::new(Vec::new())));
    let (c, p) = (changed.clone(), pressed.clone());
    cx.update(|_, cx| {
        cx.subscribe(&canvas, move |_, event: &CanvasEvent, _| match event {
            CanvasEvent::ViewportChanged => c.set(c.get() + 1),
            CanvasEvent::BackgroundPressed(at) => p.borrow_mut().push(*at),
        })
        .detach();
    });

    canvas.update(&mut cx, |canvas, cx| canvas.zoom_in(cx));
    assert_eq!(changed.get(), 1, "zoom");
    let at = cx.debug_bounds("frame").expect("frame").center();
    wheel(&mut cx, at, 0., -20.);
    assert_eq!(changed.get(), 2, "wheel pan");
    canvas.update(&mut cx, |canvas, cx| canvas.set_zoom(1.15, None, cx));
    assert_eq!(changed.get(), 2, "the same zoom again changes nothing");

    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(at + point(px(5.), px(5.)), MouseButton::Left, Modifiers::none());
    assert_eq!(changed.get(), 3, "drag pan");
    assert_eq!(pressed.borrow().len(), 1, "the press reached no item: a background press");
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
}

/// `EPD:180-186`: Vue pans on any button; the left-only config does not.
#[gpui_kit::test]
fn middle_drag_pans_in_explain(cx: &mut TestAppContext) {
    let (_host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 3000., 3000.), vec![]);
    canvas.update(&mut cx, |canvas, cx| canvas.center_on(ScenePoint { x: 1500., y: 1500. }, cx));
    settle(&mut cx);
    let start = scroll_of(&canvas, &cx);
    let at = frame_origin(&mut cx) + point(px(50.), px(50.));
    cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
    cx.run_until_parked();
    assert!(canvas.read_with(&cx, |c, _| c.is_panning()), "a middle press pans");
    cx.simulate_mouse_move(at + point(px(-10.), px(-6.)), MouseButton::Middle, Modifiers::none());
    let moved = scroll_of(&canvas, &cx);
    assert!(close(moved.0, start.0 + 10., 0.01) && close(moved.1, start.1 + 6., 0.01), "{start:?} -> {moved:?}");
    cx.simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
    cx.run_until_parked();
    assert!(!canvas.read_with(&cx, |c, _| c.is_panning()));
}

#[gpui_kit::test]
fn middle_drag_ignored_when_left_only(cx: &mut TestAppContext) {
    let config = CanvasConfig { pan_any_button: false, ..CanvasConfig::EXPLAIN };
    let (_host, canvas, mut cx) = setup(cx, config, rect(0., 0., 3000., 3000.), vec![]);
    let at = frame_origin(&mut cx) + point(px(50.), px(50.));
    cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
    cx.run_until_parked();
    assert!(!canvas.read_with(&cx, |c, _| c.is_panning()));
}

/// Ledger (a): the button mask lets the middle button pan beside the left one (vue-flow `panOnDrag`), not the right.
#[gpui_kit::test]
fn pan_button_mask_allows_middle_not_right(cx: &mut TestAppContext) {
    let config = CanvasConfig {
        pan_any_button: false,
        pan_buttons: dbx_gpui::widgets::canvas::PAN_BUTTON_MIDDLE,
        ..CanvasConfig::EXPLAIN
    };
    let (_host, canvas, mut cx) = setup(cx, config, rect(0., 0., 3000., 3000.), vec![]);
    let at = frame_origin(&mut cx) + point(px(50.), px(50.));
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(!canvas.read_with(&cx, |c, _| c.is_panning()), "the right button does not pan");
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
    cx.run_until_parked();
    assert!(canvas.read_with(&cx, |c, _| c.is_panning()), "the middle button pans");
    cx.simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
}

#[gpui_kit::test]
fn scroll_to_sets_and_clamps_the_offset(cx: &mut TestAppContext) {
    let (_host, canvas, mut cx) = setup(cx, explain(), rect(0., 0., 3000., 3000.), vec![]);
    let changed = Rc::new(Cell::new(0_u32));
    let c = changed.clone();
    cx.update(|_, cx| {
        cx.subscribe(&canvas, move |_, event: &CanvasEvent, _| {
            if matches!(event, CanvasEvent::ViewportChanged) {
                c.set(c.get() + 1);
            }
        })
        .detach();
    });
    canvas.update(&mut cx, |canvas, cx| canvas.scroll_to(120., 80., cx));
    assert_eq!(scroll_of(&canvas, &cx), (120., 80.));
    assert_eq!(changed.get(), 1);
    canvas.update(&mut cx, |canvas, cx| canvas.scroll_to(120., 80., cx));
    assert_eq!(changed.get(), 1, "the same offset changes nothing");
    canvas.update(&mut cx, |canvas, cx| canvas.scroll_to(-50., -50., cx));
    assert_eq!(scroll_of(&canvas, &cx), (0., 0.), "content clamp: no negative scroll");
}

/// The host learns when the pointer leaves the surface (clears an edge hover).
#[gpui_kit::test]
fn pointer_leave_reported(cx: &mut TestAppContext) {
    let (host, _canvas, mut cx) = setup(cx, explain(), rect(0., 0., 1000., 1000.), vec![]);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let left = host.read_with(&cx, |h, _| h.left.clone());
    let inside = frame_origin(&mut cx) + point(px(50.), px(50.));
    cx.simulate_mouse_move(inside, None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(left.get(), 0, "moving inside is not a leave");
    cx.simulate_mouse_move(point(px(900.), px(700.)), None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(left.get(), 1, "one leave callback");
}
