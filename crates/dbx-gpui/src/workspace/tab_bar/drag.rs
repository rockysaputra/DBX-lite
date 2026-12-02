//! Tab drag reorder (`EditorGroupTabBar.vue:954-991`, `:1203-1327`, `lib/tabs/tabDrag.ts`).
//!
//! As in Vue, one drag session is shared by every group's bar (module scope there, a thread local
//! here: each GPUI window runs on the main thread): the source bar starts it, the insertion line
//! shows on the pill under the pointer, which may be in another group.
//!
//! - A left press on a pill (mouse only; buttons and inputs inside it stop the press) arms the drag.
//! - It starts after 24 px of horizontal travel (`TAB_DRAG_HORIZONTAL_THRESHOLD`, `TB:26`); before
//!   that the press stays a click. A release of the button (a move without it) ends it.
//! - While it runs: a ghost pill follows the pointer (`createTabDragGhost`), the dragged pill is at
//!   40 % opacity and the hovered pill shows a 3 px `--ring` line on the side the drop lands
//!   (`tabDropStyle`, `TB:898-912`: left half `before`, right half `after`, by x in every layout).
//! - The drop target is the group pane under the pointer (`closest("[data-group-id]")`: the bar and
//!   the content of a group both carry it), and the pill under it, if any. The drop validates the
//!   payload against the store (both groups exist, the tab is still in its source group) and calls
//!   [`TabStore::move_to_group`] with the index of the target in the group's `tabIds`, or none (the
//!   end of another group; within the same group nothing happens).
//! - A click that ends a drag does not activate the tab (`suppressNextTabClick`).
//!
//! Vue has no drop into a new split, so there is none here.
//!
//! GPUI: the pointer is followed with window-level listeners that the editor workspace registers
//! while a drag is armed (as the splitter's probe does), and the hit test uses the bounds every pill
//! and group pane recorded in the frame (clipped to what is visible). No entity is updated while the
//! state is borrowed, so a drop that re-renders a group cannot re-enter it.

use crate::workspace::metrics::{ds, ds_px_cx};
use std::cell::RefCell;
use std::collections::HashMap;

use gpui_kit::{
    canvas, div, prelude::*, px, AnyElement, App, Bounds, EntityId, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, SharedString, WeakEntity,
};

use crate::tabs::model::{TabId, TabStore};
use crate::theme::DbxTheme;

/// `TAB_DRAG_HORIZONTAL_THRESHOLD` (`TB:26`).
pub const TAB_DRAG_HORIZONTAL_THRESHOLD: f32 = 24.;
/// The insertion line: `inset 3px 0 0 0 var(--ring)` / `inset -3px ...`.
pub const DROP_INDICATOR_WIDTH: f32 = 3.;
/// `{ opacity: 0.4 }` on the dragged pill.
pub const DRAGGED_OPACITY: f32 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    After,
}

/// The drag session (`groupTabDrag`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DragSession {
    pub tab_id: Option<TabId>,
    pub source_group: Option<String>,
    pub start: Point<Pixels>,
    pub pointer: Point<Pixels>,
    pub active: bool,
    /// The ghost's text (the pill's title).
    pub title: SharedString,
    pub target_group: Option<String>,
    pub target_tab: Option<TabId>,
    pub position: Option<DropPosition>,
}

/// What a pill shows while a drag runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PillDrag {
    pub dimmed: bool,
    pub indicator: Option<DropPosition>,
}

#[derive(Default)]
struct DragState {
    session: DragSession,
    /// `suppressNextTabClick`: the click that follows a drag does not activate.
    suppress_click: bool,
    /// Visible bounds of each pill this frame, with the group view that drew it.
    pills: HashMap<TabId, (EntityId, Bounds<Pixels>)>,
    /// Bounds of each group pane this frame.
    groups: HashMap<String, (EntityId, Bounds<Pixels>)>,
    /// Bounds of each group's bar slot drawn outside its pane this frame (the left / right column
    /// and the settings page's navigation): Vue's teleported bar still carries `data-group-id`.
    bars: HashMap<String, (EntityId, Bounds<Pixels>)>,
}

thread_local! {
    static STATE: RefCell<DragState> = RefCell::new(DragState::default());
}

fn with_state<R>(f: impl FnOnce(&mut DragState) -> R) -> R {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

/// The session as it is now.
pub fn session() -> DragSession {
    with_state(|state| state.session.clone())
}

/// A drag is armed (pressed on a pill, maybe not past the threshold yet).
pub fn is_armed() -> bool {
    with_state(|state| state.session.tab_id.is_some())
}

/// The drag passed the threshold.
pub fn is_active() -> bool {
    with_state(|state| state.session.active)
}

/// `handleTabPointerDown` (`TB:954-991`): arms a drag of `tab_id` from `group`. Ignored while one
/// runs (a second pointer). Every press resets the click suppression.
pub fn arm(tab_id: &str, group: &str, title: SharedString, at: Point<Pixels>) {
    with_state(|state| {
        if state.session.active {
            return;
        }
        state.suppress_click = false;
        state.session = DragSession {
            tab_id: Some(tab_id.to_string()),
            source_group: Some(group.to_string()),
            start: at,
            pointer: at,
            title,
            ..DragSession::default()
        };
    });
}

/// `cleanupTabDrag`.
pub fn cancel() {
    with_state(|state| state.session = DragSession::default());
}

/// The click after a drag: `true` (and reset) when it must not activate.
pub fn take_click_suppression() -> bool {
    with_state(|state| std::mem::take(&mut state.suppress_click))
}

/// The horizontal travel that starts a drag (`Math.abs(clientX - startX) < 24` keeps waiting).
/// The 24 is CSS px, so window coordinates compare against it times the UI scale (Ruling R1).
pub fn crosses_threshold(start_x: f32, x: f32, scale: f32) -> bool {
    (x - start_x).abs() >= TAB_DRAG_HORIZONTAL_THRESHOLD * scale
}

/// `event.clientX < rect.left + rect.width / 2 ? "before" : "after"`.
pub fn position_in(bounds: Bounds<Pixels>, x: Pixels) -> DropPosition {
    if x < bounds.origin.x + bounds.size.width / 2. {
        DropPosition::Before
    } else {
        DropPosition::After
    }
}

/// Forgets the bounds of the previous frame (the editor workspace calls it before its groups draw).
pub fn begin_frame() {
    with_state(|state| {
        state.pills.clear();
        state.groups.clear();
        state.bars.clear();
    });
}

/// An invisible full-size child that records a pill's visible bounds.
pub fn pill_probe(tab_id: TabId, group_view: EntityId) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width > px(0.) && visible.size.height > px(0.) {
                with_state(|state| {
                    state.pills.insert(tab_id.clone(), (group_view, visible));
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// An invisible full-size child that records a group pane's bounds (`data-group-id`).
pub fn group_probe(group_id: String, group_view: EntityId) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let visible = bounds.intersect(&window.content_mask().bounds);
            with_state(|state| {
                state.groups.insert(group_id.clone(), (group_view, visible));
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// An invisible full-size child that records the bounds of a group's bar slot outside its pane.
pub fn bar_probe(group_id: String, group_view: EntityId) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let visible = bounds.intersect(&window.content_mask().bounds);
            with_state(|state| {
                state.bars.insert(group_id.clone(), (group_view, visible));
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// [`hit_test`] over the group panes, then over the bar slots drawn outside them.
fn hit_test_all(point: Point<Pixels>, state: &DragState) -> (Option<String>, Option<(TabId, DropPosition)>) {
    match hit_test(point, &state.groups, &state.pills) {
        (None, _) => hit_test(point, &state.bars, &state.pills),
        found => found,
    }
}

/// `elementFromPoint` + `closest`: the group pane under `point`, and the pill under it inside that
/// group with the side of the drop.
pub fn hit_test(
    point: Point<Pixels>,
    groups: &HashMap<String, (EntityId, Bounds<Pixels>)>,
    pills: &HashMap<TabId, (EntityId, Bounds<Pixels>)>,
) -> (Option<String>, Option<(TabId, DropPosition)>) {
    let Some((group, view)) =
        groups.iter().find(|(_, (_, bounds))| bounds.contains(&point)).map(|(id, (view, _))| (id.clone(), *view))
    else {
        return (None, None);
    };
    let pill = pills
        .iter()
        .find(|(_, (owner, bounds))| *owner == view && bounds.contains(&point))
        .map(|(id, (_, bounds))| (id.clone(), position_in(*bounds, point.x)));
    (Some(group), pill)
}

/// `handleTabPointerMove` (`TB:1230-1272`). Returns whether anything visible changed.
pub fn pointer_moved(point: Point<Pixels>, left_pressed: bool, scale: f32) -> bool {
    with_state(|state| {
        if state.session.tab_id.is_none() {
            return false;
        }
        // A trackpad tap reports no held button: not a drag (`(event.buttons & 1) !== 1`).
        if !left_pressed {
            let was_active = state.session.active;
            state.session = DragSession::default();
            return was_active;
        }
        if !state.session.active {
            if !crosses_threshold(f32::from(state.session.start.x), f32::from(point.x), scale) {
                return false;
            }
            state.session.active = true;
            state.suppress_click = true;
        }
        state.session.pointer = point;
        let (group, pill) = hit_test_all(point, state);
        state.session.target_group = group;
        state.session.target_tab = pill.as_ref().map(|(id, _)| id.clone());
        state.session.position = pill.map(|(_, position)| position);
        true
    })
}

/// What a finished drag asks of the store: the tab, the target group and the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropRequest {
    pub tab: TabId,
    pub group: String,
    pub index: Option<usize>,
}

/// `handleTabPointerUp` (`TB:1274-1322`) without the store write: ends the session and, for a drag
/// that ran, validates it against the store.
pub fn finish(store: &TabStore) -> Option<DropRequest> {
    let drag = with_state(|state| std::mem::take(&mut state.session));
    if !drag.active {
        return None;
    }
    resolve_drop(&drag, store)
}

/// The validation of `handleTabPointerUp`: both groups exist and the tab is still in its source
/// group. The index is the target pill's place in the group's `tabIds` (open tabs only), plus one
/// after it.
pub fn resolve_drop(drag: &DragSession, store: &TabStore) -> Option<DropRequest> {
    let tab = drag.tab_id.clone()?;
    let source = drag.source_group.as_deref()?;
    let target = drag.target_group.clone()?;
    let groups = store.groups();
    if !groups.iter().any(|group| group.id == source) {
        return None;
    }
    let target_group = groups.iter().find(|group| group.id == target)?;
    if store.group_of(&tab).map(|group| group.id.as_str()) != Some(source) {
        return None;
    }
    let index = drag.target_tab.as_deref().and_then(|target_tab| {
        let open: Vec<&TabId> = target_group.tab_ids.iter().filter(|id| store.tab(id).is_some()).collect();
        let at = open.iter().position(|id| id.as_str() == target_tab)?;
        Some(if drag.position == Some(DropPosition::Before) { at } else { at + 1 })
    });
    Some(DropRequest { tab, group: target, index })
}

/// How `tab_id`'s pill looks now (`tabDropStyle`).
pub fn pill_drag(tab_id: &str) -> PillDrag {
    with_state(|state| {
        let session = &state.session;
        if !session.active {
            return PillDrag::default();
        }
        if session.tab_id.as_deref() == Some(tab_id) {
            return PillDrag { dimmed: true, indicator: None };
        }
        if session.target_tab.as_deref() != Some(tab_id) {
            return PillDrag::default();
        }
        PillDrag { dimmed: false, indicator: session.position }
    })
}

/// The insertion line on a pill (`tab-drop-indicator`), drawn as the inset ring of Vue.
pub fn drop_indicator(position: DropPosition, theme: &DbxTheme) -> impl IntoElement {
    let line = div()
        .debug_selector(|| "tab-drop-indicator".into())
        .absolute()
        .top_0()
        .bottom_0()
        .w(ds(DROP_INDICATOR_WIDTH))
        .bg(theme.ring);
    match position {
        DropPosition::Before => line.left_0(),
        DropPosition::After => line.right_0(),
    }
}

/// `createTabDragGhost` / `moveTabDragGhost` (`TB:914-928`): a 28 px pill at (x + 8, y - 14), at most
/// 200 px wide, `px 12`, 12 px text, the background and border, a soft shadow, opacity 0.9.
pub fn render_ghost(theme: &DbxTheme, cx: &gpui_kit::App) -> Option<AnyElement> {
    let session = session();
    if !session.active {
        return None;
    }
    let at = gpui_kit::point(session.pointer.x + ds_px_cx(8., cx), session.pointer.y - ds_px_cx(14., cx));
    let ghost = div()
        .debug_selector(|| "tab-drag-ghost".into())
        .h(ds(28.))
        .max_w(ds(200.))
        .px(ds(12.))
        .rounded(ds(6.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_color(theme.foreground)
        .text_size(ds(12.))
        .line_height(ds(28.))
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .opacity(0.9)
        .shadow(vec![gpui_kit::BoxShadow {
            color: Hsla { h: 0., s: 0., l: 0., a: 0.15 },
            offset: gpui_kit::point(px(0.), ds_px_cx(2., cx)),
            blur_radius: ds_px_cx(8., cx),
            spread_radius: px(0.),
            inset: false,
        }])
        .child(session.title.clone());
    Some(gpui_kit::deferred(gpui_kit::anchored().position(at).child(ghost)).with_priority(2).into_any_element())
}

/// Registers the window-level listeners while a drag is armed (`window.addEventListener` of
/// `pointermove` / `pointerup`); `store` receives the drop. An invisible element of the workspace.
pub fn window_listeners(store: WeakEntity<TabStore>) -> impl IntoElement {
    let armed = is_armed();
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            if !armed {
                return;
            }
            if is_active() {
                window.set_window_cursor_style(gpui_kit::CursorStyle::ClosedHand);
            }
            // A press that was never released over the app (the up went elsewhere) leaves a stale
            // armed drag: any later press clears it first; a press on a pill arms a fresh one after.
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                if phase.capture() && !is_active() {
                    cancel();
                }
            });
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx: &mut App| {
                let scale = crate::workspace::metrics::rem_scale(cx);
                if phase.capture()
                    && pointer_moved(event.position, event.pressed_button == Some(MouseButton::Left), scale)
                {
                    window.refresh();
                }
            });
            let store = store.clone();
            window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx: &mut App| {
                if !phase.capture() || !is_armed() {
                    return;
                }
                let request = store.upgrade().and_then(|store| finish(store.read(cx)));
                if let (Some(request), Some(store)) = (request, store.upgrade()) {
                    store.update(cx, |store, cx| {
                        if store.move_to_group(&request.tab, &request.group, request.index) {
                            cx.notify();
                        }
                    });
                }
                window.refresh();
            });
        },
    )
    .absolute()
    .size_0()
}

/// Test hook: the bounds recorded this frame.
#[cfg(test)]
pub(crate) fn recorded_groups() -> Vec<String> {
    with_state(|state| state.groups.keys().cloned().collect())
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    with_state(|state| *state = DragState::default());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::groups::SplitDirection;
    use crate::tabs::model::{RegisterOptions, TabMode, TabRecord};
    use gpui_kit::{point, size};

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn store(n: usize) -> TabStore {
        let mut store = TabStore::new();
        for i in 1..=n {
            store.register(TabRecord::blank(format!("t{i}"), 0, "c", "db", TabMode::Query), RegisterOptions::default());
        }
        store
    }

    #[test]
    fn threshold_is_24px_horizontal() {
        assert!(!crosses_threshold(100., 123.9, 1.));
        assert!(crosses_threshold(100., 124., 1.));
        assert!(crosses_threshold(100., 76., 1.));
        // At 125 % the 24 CSS px are 30 window px.
        assert!(!crosses_threshold(100., 129.9, 1.25));
        assert!(crosses_threshold(100., 130., 1.25));
    }

    #[test]
    fn drop_indicator_before_after() {
        let pill = bounds(100., 0., 80., 28.);
        assert_eq!(position_in(pill, px(139.)), DropPosition::Before);
        assert_eq!(position_in(pill, px(140.)), DropPosition::After);
    }

    #[test]
    fn hit_test_needs_the_pill_inside_the_group_under_the_pointer() {
        let a = EntityId::from(1u64);
        let b = EntityId::from(2u64);
        let groups = HashMap::from([
            ("main".to_string(), (a, bounds(0., 0., 500., 400.))),
            ("g2".to_string(), (b, bounds(500., 0., 500., 400.))),
        ]);
        // A pill of `main` scrolled out of view reported bounds over `g2`: it never matches there.
        let pills = HashMap::from([
            ("t1".to_string(), (a, bounds(510., 0., 80., 28.))),
            ("t2".to_string(), (b, bounds(600., 0., 80., 28.))),
        ]);
        assert_eq!(hit_test(point(px(520.), px(10.)), &groups, &pills), (Some("g2".into()), None));
        assert_eq!(
            hit_test(point(px(670.), px(10.)), &groups, &pills),
            (Some("g2".into()), Some(("t2".into(), DropPosition::After)))
        );
        assert_eq!(hit_test(point(px(1200.), px(10.)), &groups, &pills), (None, None));
    }

    /// A drop on a pill: index before / after it in the group's `tabIds`; on the pane: none.
    #[test]
    fn drag_starts_after_24px_and_drops_across_groups() {
        let mut store = store(3);
        store.split("t3", SplitDirection::Right, "g2".into());
        let drag = |tab: &str, source: &str, group: &str, target: Option<(&str, DropPosition)>| DragSession {
            tab_id: Some(tab.into()),
            source_group: Some(source.into()),
            active: true,
            target_group: Some(group.into()),
            target_tab: target.map(|(id, _)| id.into()),
            position: target.map(|(_, position)| position),
            ..DragSession::default()
        };
        assert_eq!(
            resolve_drop(&drag("t1", "main", "g2", Some(("t3", DropPosition::Before))), &store),
            Some(DropRequest { tab: "t1".into(), group: "g2".into(), index: Some(0) })
        );
        assert_eq!(
            resolve_drop(&drag("t1", "main", "g2", Some(("t3", DropPosition::After))), &store),
            Some(DropRequest { tab: "t1".into(), group: "g2".into(), index: Some(1) })
        );
        assert_eq!(
            resolve_drop(&drag("t1", "main", "g2", None), &store),
            Some(DropRequest { tab: "t1".into(), group: "g2".into(), index: None })
        );
        // Stale payloads: the tab left its source group, or a group is gone.
        assert_eq!(resolve_drop(&drag("t3", "main", "g2", None), &store), None);
        assert_eq!(resolve_drop(&drag("t1", "main", "gone", None), &store), None);
        assert_eq!(resolve_drop(&DragSession { target_group: None, ..drag("t1", "main", "g2", None) }, &store), None);

        // The session: armed, then active past 24 px only.
        reset_for_test();
        with_state(|state| {
            state.groups.insert("main".into(), (EntityId::from(1u64), bounds(0., 0., 500., 400.)));
        });
        arm("t1", "main", "query_1".into(), point(px(10.), px(10.)));
        assert!(is_armed() && !is_active());
        assert!(!pointer_moved(point(px(33.), px(200.)), true, 1.), "23 px across, any distance down: still a click");
        assert!(pointer_moved(point(px(34.), px(10.)), true, 1.));
        assert!(is_active());
        assert_eq!(session().target_group.as_deref(), Some("main"));
        assert_eq!(pill_drag("t1"), PillDrag { dimmed: true, indicator: None });
        // The button went up elsewhere: the drag ends without a drop.
        assert!(pointer_moved(point(px(40.), px(10.)), false, 1.));
        assert!(!is_armed());
        assert!(take_click_suppression(), "the click after a drag does not activate");
        assert!(!take_click_suppression());
    }

    #[test]
    fn drag_cannot_cross_pinned_boundary() {
        let mut store = store(3);
        store.toggle_pinned("t1");
        // Dropping the unpinned t3 before the pinned t1 lands after the pinned block.
        let drag = DragSession {
            tab_id: Some("t3".into()),
            source_group: Some("main".into()),
            active: true,
            target_group: Some("main".into()),
            target_tab: Some("t1".into()),
            position: Some(DropPosition::Before),
            ..DragSession::default()
        };
        let request = resolve_drop(&drag, &store).unwrap();
        assert_eq!(request.index, Some(0));
        assert!(store.move_to_group(&request.tab, &request.group, request.index));
        assert_eq!(store.groups()[0].tab_ids, ["t1", "t3", "t2"]);
        // A pinned tab dropped after the regular ones stays in the pinned block.
        let drag = DragSession {
            tab_id: Some("t1".into()),
            target_tab: Some("t2".into()),
            position: Some(DropPosition::After),
            ..drag
        };
        let request = resolve_drop(&drag, &store).unwrap();
        assert!(store.move_to_group(&request.tab, &request.group, request.index));
        assert_eq!(store.groups()[0].tab_ids, ["t1", "t3", "t2"]);
    }
}
