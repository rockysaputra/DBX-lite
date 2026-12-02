//! The editor groups and the shared result pane (`components/layout/SqlEditorWorkspace.vue`, `SEW`).
//!
//! Layout (`SEW:252-330`):
//! - `Splitpanes horizontal`: the group area above the shared result pane. The result pane shows the
//!   query tab in front's [`ResultPane`](crate::query::result_pane::ResultPane), with that tab's own
//!   divider ([`QuerySurface::shared_results_parts`]: the FB7 splitter, 12..80 %, default 32 %,
//!   `dbx-shared-results-pane-size`, written only when valid). It is open per tab
//!   (`uiState.resultPaneOpen`, the result model's `pane_open`) and a run reopens it. With a data
//!   tab, the settings page, or no output in front, the pane is collapsed and its divider hidden
//!   (`.result-pane-collapsed`). The "Show results pane" button sits at the bottom right.
//! - The group area is a `Splitpanes` along the store's orientation (`vertical`: side by side): one
//!   pane per group (`group-pane-<id>`), each at least 10 %, sized by the store's `sizes`; dragging a
//!   divider (`group-divider-<n>`) writes `sizes` on release (`@resized`). Arrow keys on a focused
//!   divider move it by 5 % (splitpanes `keyboardStep`).
//! - A group created by a split fades in from 12 px on its owner's side over 220 ms
//!   (`workspace-pane-enter`, `sqlEditorWorkspace.css`); the groups present when the workspace
//!   first draws do not.
//!
//! Each [`EditorGroup`] shows its own active tab. The group panes follow the [`TabStore`]'s groups:
//! a split creates one, a group emptied by a close or a move is pruned by the store and its view is
//! dropped here (the tab contents live on the workspace, so nothing else is held).
//!
//! The tab drag ([`tab_bar::drag`](super::tab_bar::drag)) is followed from here: its window
//! listeners and the ghost pill.

use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, relative, Animation, AnimationExt as _, AnyElement, App, Context, Entity, EventEmitter,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Subscription, WeakEntity, Window,
};

use super::editor_group::{EditorGroup, EditorGroupEvent, TabContent};
use super::tab_bar::drag;
use super::welcome::WelcomeScreen;
use super::Workspace;
use crate::settings::editor::TabPlacement;
use crate::tabs::model::{Orientation, TabStore};
use crate::theme::DbxTheme;
use crate::widgets::splitter::{SplitAxis, Splitter};

/// `Pane :min-size="10"` of each group (percent).
pub const GROUP_MIN_SIZE: f64 = 10.;
/// `dbx-workspace-pane-in` (`sqlEditorWorkspace.css`): 220 ms, from 12 px off.
pub const PANE_ENTER: Duration = Duration::from_millis(220);
pub const PANE_ENTER_OFFSET: f32 = 12.;

const DIVIDER_SELECTORS: [&str; 3] = ["group-divider-0", "group-divider-1", "group-divider-2"];

/// What the groups ask of the workspace (forwarded [`EditorGroupEvent`]s).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorWorkspaceEvent {
    Group(EditorGroupEvent),
}

struct GroupPane {
    id: String,
    view: Entity<EditorGroup>,
    /// Created by a split after the first draw: it animates in.
    animate: bool,
    _subscriptions: Vec<Subscription>,
}

/// A group divider drag: which divider, and the sizes at its start.
struct DividerDrag {
    index: usize,
    base: Vec<f64>,
    live: Vec<f64>,
}

pub struct EditorWorkspace {
    store: Entity<TabStore>,
    workspace: WeakEntity<Workspace>,
    welcome: Option<Entity<WelcomeScreen>>,
    panes: Vec<GroupPane>,
    /// One splitter per group divider (the FB7 [`Splitter`] with 0..1 bounds; the 10 % minimum of
    /// each pane is applied by [`resize_pair`]).
    dividers: Vec<Splitter>,
    divider_axis: SplitAxis,
    divider_drag: Option<DividerDrag>,
    /// `initialGroupIds` and `hydrated` (`SEW:181-196`).
    initial_groups: HashSet<String>,
    hydrated: bool,
    _store_observer: Subscription,
}

impl EventEmitter<EditorWorkspaceEvent> for EditorWorkspace {}

/// The split axis of the group dividers: side by side for `vertical`.
pub fn divider_axis(orientation: Orientation) -> SplitAxis {
    match orientation {
        Orientation::Vertical => SplitAxis::Columns,
        Orientation::Horizontal => SplitAxis::Rows,
    }
}

/// The sizes after divider `index` (between panes `index` and `index + 1`) moved so that the
/// boundary sits at `boundary` percent of the group area: only the two neighbours change, and each
/// keeps at least [`GROUP_MIN_SIZE`] (splitpanes without pushing other panes).
pub fn resize_pair(sizes: &[f64], index: usize, boundary: f64) -> Vec<f64> {
    let mut next = sizes.to_vec();
    if index + 1 >= next.len() || !boundary.is_finite() {
        return next;
    }
    let before: f64 = next[..index].iter().sum();
    let pair = next[index] + next[index + 1];
    let first = (boundary - before).clamp(GROUP_MIN_SIZE.min(pair / 2.), (pair - GROUP_MIN_SIZE).max(pair / 2.));
    next[index] = first;
    next[index + 1] = pair - first;
    next
}

/// The boundary (percent from the area's start) after divider `index`.
fn boundary_of(sizes: &[f64], index: usize) -> f64 {
    sizes[..=index.min(sizes.len().saturating_sub(1))].iter().sum()
}

/// `cubic-bezier(0.25, 1, 0.5, 1)` (`--sql-workspace-ease-out`), solved for x by bisection.
pub fn ease_out(t: f32) -> f32 {
    let (x1, y1, x2, y2) = (0.25f32, 1f32, 0.5f32, 1f32);
    let bezier = |p1: f32, p2: f32, s: f32| 3. * (1. - s) * (1. - s) * s * p1 + 3. * (1. - s) * s * s * p2 + s * s * s;
    let t = t.clamp(0., 1.);
    let (mut lo, mut hi) = (0f32, 1f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.;
        if bezier(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bezier(y1, y2, (lo + hi) / 2.)
}

impl EditorWorkspace {
    pub fn new(
        store: Entity<TabStore>,
        workspace: WeakEntity<Workspace>,
        welcome: Option<Entity<WelcomeScreen>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observer = cx.observe(&store, |this, _, cx| {
            this.sync_groups(cx);
            cx.notify();
        });
        let initial_groups = store.read(cx).groups().iter().map(|group| group.id.clone()).collect();
        let axis = divider_axis(store.read(cx).orientation());
        let mut this = EditorWorkspace {
            store,
            workspace,
            welcome,
            panes: Vec::new(),
            dividers: Vec::new(),
            divider_axis: axis,
            divider_drag: None,
            initial_groups,
            hydrated: false,
            _store_observer: observer,
        };
        this.sync_groups(cx);
        this
    }

    pub fn store(&self) -> &Entity<TabStore> {
        &self.store
    }

    /// Groups about to enter the store from a restore count as present at the first draw: they do not
    /// play the split animation (`initialGroupIds`, `SEW:181-196`). Call before the store changes.
    pub fn expect_groups(&mut self, ids: impl IntoIterator<Item = String>) {
        self.initial_groups.extend(ids);
    }

    /// The group views, in the store's order.
    pub fn groups(&self) -> impl Iterator<Item = &Entity<EditorGroup>> {
        self.panes.iter().map(|pane| &pane.view)
    }

    pub fn group(&self, id: &str) -> Option<&Entity<EditorGroup>> {
        self.panes.iter().find(|pane| pane.id == id).map(|pane| &pane.view)
    }

    /// The focused group's view (`activeEditorGroup()`), else the first.
    pub fn focused_group(&self, cx: &App) -> Option<Entity<EditorGroup>> {
        let focused = self.store.read(cx).focused_group_id().to_string();
        self.group(&focused).or_else(|| self.panes.first().map(|pane| &pane.view)).cloned()
    }

    /// Repaints every group (settings, locale or theme changed).
    pub fn notify_groups(&self, cx: &mut App) {
        for pane in &self.panes {
            pane.view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Runs `f` on every group.
    pub fn update_groups(&self, cx: &mut App, mut f: impl FnMut(&mut EditorGroup, &mut Context<EditorGroup>)) {
        for pane in &self.panes {
            pane.view.update(cx, |group, cx| f(group, cx));
        }
    }

    /// The group views follow the store's groups: kept by id, created for a new group, dropped for a
    /// pruned one. The dividers follow the count and the orientation.
    pub fn sync_groups(&mut self, cx: &mut Context<Self>) {
        let (ids, orientation): (Vec<String>, Orientation) = {
            let store = self.store.read(cx);
            (store.groups().iter().map(|group| group.id.clone()).collect(), store.orientation())
        };
        let same = ids.len() == self.panes.len() && ids.iter().zip(&self.panes).all(|(id, pane)| *id == pane.id);
        if !same {
            let mut old = std::mem::take(&mut self.panes);
            for id in ids {
                match old.iter().position(|pane| pane.id == id) {
                    Some(at) => self.panes.push(old.remove(at)),
                    None => {
                        let pane = self.new_pane(&id, cx);
                        self.panes.push(pane);
                    }
                }
            }
            // A group drag in progress ends with the layout it was measured for.
            self.divider_drag = None;
        }
        let axis = divider_axis(orientation);
        let wanted = self.panes.len().saturating_sub(1);
        if self.dividers.len() != wanted || self.divider_axis != axis {
            self.divider_axis = axis;
            self.dividers = (0..wanted).map(|_| Splitter::new(axis, 0., 1., cx)).collect();
            self.divider_drag = None;
        }
    }

    fn new_pane(&mut self, id: &str, cx: &mut Context<Self>) -> GroupPane {
        let (store, workspace, welcome) = (self.store.clone(), self.workspace.clone(), self.welcome.clone());
        let view = cx.new(|cx| EditorGroup::new(id, store, workspace, welcome, cx));
        let subscriptions = vec![
            cx.subscribe(&view, |_, _, event: &EditorGroupEvent, cx| {
                cx.emit(EditorWorkspaceEvent::Group(event.clone()));
            }),
            // The workspace observes this entity (new query context source, toolbar state).
            cx.observe(&view, |_, _, cx| cx.notify()),
        ];
        GroupPane {
            id: id.to_string(),
            view,
            animate: self.hydrated && !self.initial_groups.contains(id),
            _subscriptions: subscriptions,
        }
    }

    /// The sizes drawn now: the live ones while a divider drags.
    pub fn sizes(&self, cx: &App) -> Vec<f64> {
        match &self.divider_drag {
            Some(drag) => drag.live.clone(),
            None => self.store.read(cx).sizes().to_vec(),
        }
    }

    // ---- group dividers ----

    fn divider_down(&mut self, index: usize, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(splitter) = self.dividers.get_mut(index) else { return };
        let sizes = self.store.read(cx).sizes().to_vec();
        if index + 1 >= sizes.len() {
            return;
        }
        let current = 1. - boundary_of(&sizes, index) as f32 / 100.;
        splitter.begin_drag(event.position, current);
        self.divider_drag = Some(DividerDrag { index, live: sizes.clone(), base: sizes });
        cx.notify();
    }

    fn divider_moved(&mut self, index: usize, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(splitter) = self.dividers.get_mut(index) else { return };
        if !splitter.is_dragging() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.divider_up(index, window, cx);
            return;
        }
        if let (Some(fraction), Some(drag)) = (splitter.drag_to(event.position), self.divider_drag.as_mut()) {
            drag.live = resize_pair(&drag.base, drag.index, (1. - fraction as f64) * 100.);
            cx.notify();
        }
    }

    /// `@resized`: `queryStore.sizes = panes.map(size)`, only after a real move; the focus goes back
    /// to the editor in front (FB7).
    fn divider_up(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(splitter) = self.dividers.get_mut(index) else { return };
        let was_dragging = splitter.is_dragging();
        let moved = splitter.end_drag().is_some();
        let drag = self.divider_drag.take();
        if let (true, Some(drag)) = (moved, drag) {
            self.store.update(cx, |store, cx| {
                store.set_sizes(drag.live);
                cx.notify();
            });
        }
        if was_dragging {
            self.return_focus(index, window, cx);
        }
        cx.notify();
    }

    fn return_focus(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(surface) = self.active_query_surface(cx) else { return };
        let target = surface.read(cx).editor_focus_handle(cx);
        if let Some(splitter) = self.dividers.get(index) {
            splitter.return_focus(&target, window, cx);
        }
    }

    fn divider_key(&mut self, index: usize, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let sizes = self.store.read(cx).sizes().to_vec();
        let Some(splitter) = self.dividers.get(index) else { return };
        if index + 1 >= sizes.len() {
            return;
        }
        let current = 1. - boundary_of(&sizes, index) as f32 / 100.;
        if let Some(fraction) = splitter.key_fraction(&event.keystroke.key, current) {
            let next = resize_pair(&sizes, index, (1. - fraction as f64) * 100.);
            self.store.update(cx, |store, cx| {
                store.set_sizes(next);
                cx.notify();
            });
            cx.stop_propagation();
        }
    }

    // ---- the shared result pane ----

    /// The query tab in front (`activeTab.mode === "query"`); none while the settings page is.
    fn active_query_surface(&self, cx: &App) -> Option<Entity<crate::query::QuerySurface>> {
        let workspace = self.workspace.upgrade()?;
        match workspace.read(cx).active_content(cx) {
            Some(TabContent::Query(surface)) => Some(surface),
            _ => None,
        }
    }

    fn render_groups(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let sizes = self.sizes(cx);
        let columns = self.divider_axis == SplitAxis::Columns;
        let count = self.panes.len();
        let mut area = (if columns { gpui_kit::component::h_flex() } else { v_flex() })
            .id("editor-groups")
            .debug_selector(|| "editor-groups".into())
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden();
        // The divider probes measure the whole group area (the `Splitpanes` container).
        for index in 0..self.dividers.len() {
            let probe = self.dividers[index].probe(
                cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                    this.divider_moved(index, event, window, cx)
                }),
                cx.listener(move |this, _: &MouseUpEvent, window, cx| this.divider_up(index, window, cx)),
            );
            area = area.child(probe);
        }
        let orientation_rows = !columns;
        for (index, pane) in self.panes.iter().enumerate() {
            let size = sizes.get(index).copied().unwrap_or(100. / count.max(1) as f64);
            let fraction = (size / 100.) as f32;
            let id = pane.id.clone();
            let selector = format!("group-pane-{id}");
            let element = div()
                .id(gpui_kit::ElementId::Name(format!("group-pane-{id}").into()))
                .debug_selector(move || selector.clone())
                .relative()
                .flex_shrink_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .when(columns, |pane| pane.h_full().w(relative(fraction)))
                .when(orientation_rows, |pane| pane.w_full().h(relative(fraction)))
                .child(pane.view.clone());
            let element = if pane.animate {
                element
                    .with_animation(
                        gpui_kit::ElementId::Name(format!("group-pane-enter-{id}").into()),
                        Animation::new(PANE_ENTER).with_easing(ease_out),
                        move |pane, delta| {
                            let offset = crate::workspace::metrics::ds(-PANE_ENTER_OFFSET * (1. - delta));
                            let pane = pane.opacity(delta);
                            if orientation_rows {
                                pane.top(offset)
                            } else {
                                pane.left(offset)
                            }
                        },
                    )
                    .into_any_element()
            } else {
                element.into_any_element()
            };
            area = area.child(element);
            if let Some(splitter) = self.dividers.get(index) {
                let divider = splitter.divider(
                    gpui_kit::ElementId::Name(DIVIDER_SELECTORS[index].into()),
                    DIVIDER_SELECTORS[index],
                    theme,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| this.divider_down(index, event, cx)),
                    cx.listener(move |this, event: &KeyDownEvent, _, cx| this.divider_key(index, event, cx)),
                );
                area = area.child(divider);
            }
        }
        area.into_any_element()
    }
}

impl EditorWorkspace {
    /// `(settingsPageTabOpen, settingsPageActive)`.
    fn settings_flags(&self, cx: &App) -> (bool, bool) {
        self.workspace.upgrade().map_or((false, false), |workspace| workspace.read(cx).settings_flags())
    }

    /// One bar slot per group, in the store's order: the left / right column
    /// (`data-workspace-tab-navigation`, each slot `flex-1`, a press focuses the group) or the
    /// settings page's navigation (`data-special-page-navigation`: slots `flex-1` beside the page,
    /// `shrink-0` above or below it within `max-height: 50%`; no focus handler there).
    fn render_bar_column(
        &mut self,
        special_page: bool,
        vertical: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let mut slots = Vec::new();
        for pane in &self.panes {
            let view = pane.view.clone();
            let id = pane.id.clone();
            let bar = view.update(cx, |group, cx| group.render_hoisted_bar(window, cx));
            let selector = format!("group-tab-slot-{id}");
            let slot = div()
                .id(gpui_kit::ElementId::Name(selector.clone().into()))
                .debug_selector(move || selector.clone())
                .relative()
                .flex()
                .min_h_0()
                .min_w_0()
                .when(vertical, |slot| slot.flex_1())
                .when(!vertical, |slot| slot.w_full().flex_shrink_0())
                .children(bar)
                .child(drag::bar_probe(id.clone(), view.entity_id()));
            let slot = if special_page {
                slot
            } else {
                // `@pointerdown.capture="queryStore.focusGroup(group.id)"`.
                slot.capture_any_mouse_down(move |_, _, cx| {
                    let id = id.clone();
                    view.update(cx, |_, cx| cx.emit(EditorGroupEvent::Focus(id)));
                })
            };
            slots.push(slot.into_any_element());
        }
        v_flex()
            .id("tab-navigation")
            .debug_selector(|| "tab-navigation".into())
            .min_h_0()
            .min_w_0()
            .flex_shrink_0()
            .when(vertical, |column| column.h_full().overflow_hidden())
            .when(!vertical, |column| column.w_full().max_h(relative(0.5)).overflow_y_scroll())
            .children(slots)
            .into_any_element()
    }

    /// A vertical bar's resize drag follows the pointer over the whole editor area (the bars sit
    /// outside their groups) and ends on release.
    fn drag_bars(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let pressed = event.pressed_button == Some(MouseButton::Left);
        // Design px (R1), as the bar's stored width.
        let x = f32::from(event.position.x) / crate::workspace::metrics::rem_scale(cx);
        for pane in &self.panes {
            if pane.view.read(cx).bar().is_dragging() {
                pane.view.update(cx, |group, cx| {
                    if pressed {
                        group.drag_bar(x, cx);
                    } else {
                        group.end_bar_drag(cx);
                    }
                });
            }
        }
    }

    fn end_bar_drags(&mut self, cx: &mut Context<Self>) {
        for pane in &self.panes {
            if pane.view.read(cx).bar().is_dragging() {
                pane.view.update(cx, |group, cx| group.end_bar_drag(cx));
            }
        }
    }

    /// `AppTabBar.vue`'s special-page workspace (`App.vue:3597-3638`): while the settings page is in
    /// front the whole editor area (groups and shared result pane, `v-show`) gives way to the page,
    /// with every group's bar moved into the navigation beside it (`createGroupTabBarPortal`).
    fn render_settings_page(
        &mut self,
        placement: TabPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let vertical = matches!(placement, TabPlacement::Left | TabPlacement::Right);
        let nav = self.render_bar_column(true, vertical, window, cx);
        let page =
            self.focused_group(cx).map(|group| group.update(cx, |group, cx| group.settings_page_entity(window, cx)));
        let content = v_flex()
            .debug_selector(|| "special-page-content".into())
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .children(page.map(|page| div().size_full().child(page)));
        // `layoutClass`: `flex-col`, `flex-col-reverse`, `flex-row`, `flex-row-reverse`.
        let root = match placement {
            TabPlacement::Top => v_flex().child(nav).child(content),
            TabPlacement::Bottom => v_flex().child(content).child(nav),
            TabPlacement::Left => gpui_kit::component::h_flex().child(nav).child(content),
            TabPlacement::Right => gpui_kit::component::h_flex().child(content).child(nav),
        };
        root.id("special-page-workspace")
            .debug_selector(|| "special-page-workspace".into())
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| this.drag_bars(event, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_bar_drags(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_bar_drags(cx)))
            .child(drag::window_listeners(self.store.downgrade()))
            .children(drag::render_ghost(&DbxTheme::get(cx), cx))
            .into_any_element()
    }
}

impl Render for EditorWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        drag::begin_frame();
        let placement = super::tab_bar::placement(cx);
        let (settings_open, settings_active) = self.settings_flags(cx);
        if settings_active {
            return self.render_settings_page(placement, window, cx);
        }
        // `showTabNavigation`: some tab, or the settings page open.
        let vertical = matches!(placement, TabPlacement::Left | TabPlacement::Right);
        let navigation = (vertical && (!self.store.read(cx).tabs().is_empty() || settings_open))
            .then(|| self.render_bar_column(false, true, window, cx));
        let groups = self.render_groups(&theme, cx);
        let shared = self
            .active_query_surface(cx)
            .map(|surface| surface.update(cx, |surface, cx| surface.shared_results_parts(cx)));
        let visible = shared.as_ref().is_some_and(|parts| parts.visible);
        let fraction = shared.as_ref().map_or(0., |parts| parts.fraction);
        let (probe, divider, pane, pill) = match shared {
            Some(parts) => (Some(parts.probe), parts.divider, parts.pane, parts.pill),
            // `.result-pane-collapsed`: the hidden divider keeps its place.
            None => (None, Splitter::collapsed_divider(SplitAxis::Rows).into_any_element(), None, None),
        };
        if !self.hydrated {
            self.hydrated = true;
        }
        // `data-workspace-content`: the groups above the shared result pane.
        let content = v_flex()
            .id("workspace-content")
            .debug_selector(|| "workspace-content".into())
            .relative()
            .flex_1()
            .h_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .children(probe)
            .child(
                div()
                    .relative()
                    .w_full()
                    .min_h_0()
                    .when(visible, |area| area.h(relative(1. - fraction)))
                    .when(!visible, |area| area.flex_1())
                    .child(groups),
            )
            .child(divider)
            .children(pane.map(|pane| {
                v_flex()
                    .debug_selector(|| "shared-result-pane".into())
                    .w_full()
                    .h(relative(fraction))
                    .min_h_0()
                    .overflow_hidden()
                    .child(pane)
            }))
            .children(pill);
        // `.sql-editor-workspace`: `flex-row`, or `flex-row-reverse` for the right placement.
        let root = gpui_kit::component::h_flex();
        let root = if placement == TabPlacement::Right {
            root.child(content).children(navigation)
        } else {
            root.children(navigation).child(content)
        };
        root.id("editor-workspace")
            .debug_selector(|| "editor-workspace".into())
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| this.drag_bars(event, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_bar_drags(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_bar_drags(cx)))
            .child(drag::window_listeners(self.store.downgrade()))
            .children(drag::render_ghost(&theme, cx))
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "editor_workspace_tests.rs"]
mod tests;
