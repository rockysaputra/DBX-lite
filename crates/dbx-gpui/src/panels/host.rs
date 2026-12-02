//! The right-side panel host (`App.vue:3781-3842`, `usePanelResize.ts`, `stores/settingsStore.ts:932-949`).
//!
//! Four panels live to the right of the main pane, rendered in this order whatever the order they
//! opened in: AI, History, SQL Library, SQL Files. `ai`, `sqlLibrary` and `sqlFile` keep an open flag
//! in settings (`dbx-ai-panel-open`, `dbx-sql-library-open`, `dbx-sql-file-panel-open`); `history`
//! is session-only and starts closed (`App.vue:333-351`). With `toolbarItems.exclusiveRightSidebarPanels`
//! (default on) opening one panel closes the others ([`transition`]); the setting turned on later
//! keeps only the most recently opened one ([`enforce_exclusivity`]).
//!
//! # API for the panels (Tasks 8, 9, 10)
//!
//! ```ignore
//! host.update(cx, |host, cx| host.register(RightPanel::SqlLibrary, library_view, cx));
//! host.update(cx, |host, cx| host.toggle(RightPanel::SqlLibrary, cx));   // toolbar
//! cx.subscribe(&host, |_, _, event: &RightPanelEvent, cx| match event {
//!     RightPanelEvent::Opened(RightPanel::SqlLibrary) => { /* load */ }
//!     RightPanelEvent::Closed(RightPanel::SqlLibrary) => { /* stop */ }
//!     _ => {}
//! });
//! ```
//!
//! A panel is any view that fills its box (`h-full min-h-0 overflow-hidden rounded-[inherit]`); the
//! host draws the wrapper (width, resize handle, classic / separated chrome). A panel that is open
//! but has no registered view (AI until its phase) keeps its flag and draws nothing.
//!
//! The wrapper is `h-full shrink-0 relative z-30 isolate`: classic `bg-background`; separated
//! `rounded-md border border-border/80 bg-background`. The resize handle sits on the left edge
//! (`.panel-resize-handle--left`): classic 3 px with a 1 px left border, `--ring` on hover; separated
//! 7 px at `left: -4px`, invisible. Width: min 180, max 800, the start width is the rendered one,
//! persisted on mouse up.

use crate::workspace::metrics::{ds, rem_scale};
use gpui_kit::component::h_flex;
use gpui_kit::{
    div, prelude::*, AnyView, App, Context, EventEmitter, MouseButton, MouseDownEvent, Subscription, Window,
};

use crate::settings::editor::EditorSettingsView;
use crate::settings::keys::{
    AI_PANEL_OPEN, AI_PANEL_WIDTH, HISTORY_WIDTH, SQL_FILE_PANEL_OPEN, SQL_FILE_PANEL_WIDTH, SQL_LIBRARY_OPEN,
    SQL_LIBRARY_WIDTH,
};
use crate::settings::{Key, SettingsStore};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::{PANEL_GUTTER, RESIZE_HANDLE_WIDTH, SEPARATED_RESIZE_HANDLE_WIDTH};
use crate::workspace::resize::{clamp_panel_width, PanelDrag, MAIN_PANE_RESERVED};

/// `RIGHT_SIDEBAR_PANEL_IDS` (`ST:932`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum RightPanel {
    Ai,
    History,
    SqlLibrary,
    SqlFile,
}

/// The panels in render order (`RIGHT_SIDEBAR_PANEL_IDS`).
pub const RIGHT_PANELS: [RightPanel; 4] =
    [RightPanel::Ai, RightPanel::History, RightPanel::SqlLibrary, RightPanel::SqlFile];

impl RightPanel {
    /// The Vue id (`RightSidebarPanelId`).
    pub fn id(self) -> &'static str {
        match self {
            RightPanel::Ai => "ai",
            RightPanel::History => "history",
            RightPanel::SqlLibrary => "sqlLibrary",
            RightPanel::SqlFile => "sqlFile",
        }
    }

    /// Debug selector of the wrapper (`right-panel-<id>`).
    pub fn selector(self) -> String {
        format!("right-panel-{}", self.id())
    }

    /// The setting holding the open flag; `None` for the session-only History panel.
    fn open_key(self) -> Option<Key<bool>> {
        match self {
            RightPanel::Ai => Some(AI_PANEL_OPEN),
            RightPanel::History => None,
            RightPanel::SqlLibrary => Some(SQL_LIBRARY_OPEN),
            RightPanel::SqlFile => Some(SQL_FILE_PANEL_OPEN),
        }
    }

    fn width_key(self) -> Key<f32> {
        match self {
            RightPanel::Ai => AI_PANEL_WIDTH,
            RightPanel::History => HISTORY_WIDTH,
            RightPanel::SqlLibrary => SQL_LIBRARY_WIDTH,
            RightPanel::SqlFile => SQL_FILE_PANEL_WIDTH,
        }
    }

    /// `usePanelResize` defaults.
    fn default_width(self) -> f32 {
        match self {
            RightPanel::Ai => 360.,
            _ => 288.,
        }
    }
}

/// `RightSidebarPanelState`: which panels are open.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct RightPanelState {
    pub ai: bool,
    pub history: bool,
    pub sql_library: bool,
    pub sql_file: bool,
}

impl RightPanelState {
    pub fn get(&self, panel: RightPanel) -> bool {
        match panel {
            RightPanel::Ai => self.ai,
            RightPanel::History => self.history,
            RightPanel::SqlLibrary => self.sql_library,
            RightPanel::SqlFile => self.sql_file,
        }
    }

    pub fn set(&mut self, panel: RightPanel, open: bool) {
        match panel {
            RightPanel::Ai => self.ai = open,
            RightPanel::History => self.history = open,
            RightPanel::SqlLibrary => self.sql_library = open,
            RightPanel::SqlFile => self.sql_file = open,
        }
    }

    /// The first open panel in render order (`RIGHT_SIDEBAR_PANEL_IDS.find`).
    pub fn first_open(&self) -> Option<RightPanel> {
        RIGHT_PANELS.into_iter().find(|panel| self.get(*panel))
    }
}

/// `transitionRightSidebarPanels` (`ST:936-943`): opening a panel under exclusivity closes the others.
pub fn transition(current: RightPanelState, panel: RightPanel, open: bool, exclusive: bool) -> RightPanelState {
    let mut next = current;
    if open && exclusive {
        next = RightPanelState::default();
    }
    next.set(panel, open);
    next
}

/// `enforceRightSidebarPanelExclusivity` (`ST:944-949`): keeps `preferred` when it is open, else the
/// first open panel.
pub fn enforce_exclusivity(current: RightPanelState, preferred: Option<RightPanel>) -> RightPanelState {
    let keep = preferred.filter(|panel| current.get(*panel)).or_else(|| current.first_open());
    match keep {
        Some(panel) => transition(current, panel, true, true),
        None => current,
    }
}

/// What the host tells its panels and the toolbar.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RightPanelEvent {
    /// The panel's flag turned on (also through [`enforce_exclusivity`] at startup).
    Opened(RightPanel),
    /// The panel's flag turned off, by its own close button, the toolbar or another panel opening.
    Closed(RightPanel),
}

/// `toolbarItems.exclusiveRightSidebarPanels` (default on).
fn exclusive_setting(cx: &App) -> bool {
    cx.try_global::<EditorSettingsView>().is_none_or(|view| view.toolbar_items().exclusive_right_sidebar_panels)
}

pub struct RightPanelHost {
    state: RightPanelState,
    /// `lastOpenedRightSidebarPanel`.
    last_opened: Option<RightPanel>,
    views: Vec<(RightPanel, AnyView)>,
    /// A drag in progress and the width it shows (persisted on mouse up).
    drag: Option<(RightPanel, PanelDrag)>,
    live_width: Option<(RightPanel, f32)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RightPanelEvent> for RightPanelHost {}

impl RightPanelHost {
    /// The flags as persisted (`App.vue:333-338`), made exclusive when the setting asks for it
    /// (`:1317-1325`). History starts closed.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut state = RightPanelState::default();
        if let Some(store) = cx.try_global::<SettingsStore>() {
            state.ai = store.get(AI_PANEL_OPEN);
            state.sql_library = store.get(SQL_LIBRARY_OPEN);
            state.sql_file = store.get(SQL_FILE_PANEL_OPEN);
        }
        let last_opened = state.first_open();
        let mut host = RightPanelHost {
            state,
            last_opened,
            views: Vec::new(),
            drag: None,
            live_width: None,
            _subscriptions: Vec::new(),
        };
        if exclusive_setting(cx) {
            let next = enforce_exclusivity(host.state, host.last_opened);
            host.apply(next, cx);
        }
        if cx.has_global::<EditorSettingsView>() {
            // `watch(exclusiveRightSidebarPanels)`: turned on later, keep only the last opened.
            host._subscriptions.push(cx.observe_global::<EditorSettingsView>(|host, cx| {
                if exclusive_setting(cx) {
                    let next = enforce_exclusivity(host.state, host.last_opened);
                    host.apply(next, cx);
                }
                cx.notify();
            }));
        }
        host
    }

    /// Mounts `view` as `panel`'s content. Until then the panel draws nothing.
    pub fn register(&mut self, panel: RightPanel, view: impl Into<AnyView>, cx: &mut Context<Self>) {
        self.views.retain(|(registered, _)| *registered != panel);
        self.views.push((panel, view.into()));
        cx.notify();
    }

    pub fn is_registered(&self, panel: RightPanel) -> bool {
        self.views.iter().any(|(registered, _)| *registered == panel)
    }

    pub fn state(&self) -> RightPanelState {
        self.state
    }

    pub fn is_open(&self, panel: RightPanel) -> bool {
        self.state.get(panel)
    }

    /// The panels that take room: open and mounted, in render order.
    pub fn visible_panels(&self) -> Vec<RightPanel> {
        RIGHT_PANELS.into_iter().filter(|panel| self.state.get(*panel) && self.is_registered(*panel)).collect()
    }

    /// `toggleRightSidebarPanel`.
    pub fn toggle(&mut self, panel: RightPanel, cx: &mut Context<Self>) {
        let open = !self.state.get(panel);
        self.set_open(panel, open, cx);
    }

    /// `openRightSidebarPanel`.
    pub fn open(&mut self, panel: RightPanel, cx: &mut Context<Self>) {
        self.set_open(panel, true, cx);
    }

    /// `closeRightSidebarPanel`.
    pub fn close(&mut self, panel: RightPanel, cx: &mut Context<Self>) {
        self.set_open(panel, false, cx);
    }

    /// `setRightSidebarPanelOpen` (`App.vue:1341-1356`).
    fn set_open(&mut self, panel: RightPanel, open: bool, cx: &mut Context<Self>) {
        let next = transition(self.state, panel, open, exclusive_setting(cx));
        self.apply(next, cx);
        if open {
            self.last_opened = Some(panel);
        } else if self.last_opened == Some(panel) {
            self.last_opened = self.state.first_open();
        }
    }

    /// `applyRightSidebarPanelState`: stores each changed flag (not History's) and tells the panels.
    fn apply(&mut self, next: RightPanelState, cx: &mut Context<Self>) {
        for panel in RIGHT_PANELS {
            let open = next.get(panel);
            if self.state.get(panel) == open {
                continue;
            }
            self.state.set(panel, open);
            if let Some(key) = panel.open_key() {
                if cx.has_global::<SettingsStore>() {
                    cx.update_global::<SettingsStore, _>(|store, _| store.set(key, open));
                }
            }
            cx.emit(if open { RightPanelEvent::Opened(panel) } else { RightPanelEvent::Closed(panel) });
        }
        cx.notify();
    }

    /// The stored width (`dbx-*-width`), or the live one while dragging.
    pub fn stored_width(&self, panel: RightPanel, cx: &App) -> f32 {
        if let Some((live, width)) = self.live_width {
            if live == panel {
                return width;
            }
        }
        cx.try_global::<SettingsStore>().map_or(panel.default_width(), |store| store.get(panel.width_key()))
    }

    /// The width drawn: the stored one within `[180, 800]`, and within the window (the main pane keeps
    /// one panel minimum, as the left sidebar does).
    pub fn rendered_width(&self, panel: RightPanel, window: &Window, cx: &App) -> f32 {
        // Design px (R1): the window width over the UI scale.
        let viewport = f32::from(window.viewport_size().width) / rem_scale(cx);
        clamp_panel_width(self.stored_width(panel, cx), viewport, MAIN_PANE_RESERVED)
    }

    /// `startPanelResize` (`direction: "left"`): the start width is the rendered one, clamped.
    /// Widths and `x` are design px (R1).
    pub fn start_resize(&mut self, panel: RightPanel, x: f32, window: &Window, cx: &mut Context<Self>) {
        let start_width = self.rendered_width(panel, window, cx);
        let viewport = f32::from(window.viewport_size().width) / rem_scale(cx);
        let upper = clamp_panel_width(f32::MAX, viewport, MAIN_PANE_RESERVED);
        self.drag = Some((panel, PanelDrag { start_x: x, start_width, upper }));
        self.live_width = Some((panel, start_width));
        cx.notify();
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// `onMouseMove`: dragging left widens the panel.
    pub fn drag_to(&mut self, x: f32, cx: &mut Context<Self>) {
        if let Some((panel, drag)) = self.drag {
            self.live_width = Some((panel, drag.width_at(2. * drag.start_x - x)));
            cx.notify();
        }
    }

    /// `onMouseUp`: persists the width.
    pub fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_none() {
            return;
        }
        if let Some((panel, width)) = self.live_width.take() {
            if cx.has_global::<SettingsStore>() {
                cx.update_global::<SettingsStore, _>(|store, _| store.set(panel.width_key(), width));
            }
        }
        cx.notify();
    }
}

impl Render for RightPanelHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let classic = crate::workspace::is_classic(cx);
        let ring = theme.ring;
        let dragging = self.drag.map(|(panel, _)| panel);
        let wrappers: Vec<_> = self
            .visible_panels()
            .into_iter()
            .filter_map(|panel| {
                let view = self.views.iter().find(|(registered, _)| *registered == panel)?.1.clone();
                let width = self.rendered_width(panel, window, cx);
                let handle = div()
                    .id(format!("right-panel-{}-resize", panel.id()))
                    .debug_selector(move || format!("right-panel-{}-resize", panel.id()))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |host, event: &MouseDownEvent, window, cx| {
                            host.start_resize(panel, f32::from(event.position.x) / rem_scale(cx), window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    // Classic: 3 px at `left: 0`, `border-left: 1px var(--border)`, `--ring` on hover and drag.
                    .when(classic, |handle| {
                        handle
                            .left_0()
                            .w(ds(RESIZE_HANDLE_WIDTH))
                            .border_l_1()
                            .border_color(theme.border)
                            .hover(move |style| style.bg(ring))
                            .when(dragging == Some(panel), |handle| handle.bg(ring))
                    })
                    // Separated: 7 px at `left: -4px`, transparent (straddles the gutter).
                    .when(!classic, |handle| handle.left(ds(-4.)).w(ds(SEPARATED_RESIZE_HANDLE_WIDTH)));
                Some(
                    div()
                        .id(format!("right-panel-{}", panel.id()))
                        .debug_selector(move || panel.selector())
                        .relative()
                        .h_full()
                        .w(ds(width))
                        .flex_shrink_0()
                        .bg(theme.background)
                        .when(!classic, |wrapper| {
                            wrapper.rounded(theme.radius_md).border_1().border_color(with_opacity(theme.border, 0.8))
                        })
                        .child(handle)
                        .child(div().size_full().min_h_0().overflow_hidden().rounded(theme.radius_md).child(view)),
                )
            })
            .collect();
        h_flex()
            .id("right-panels")
            .debug_selector(|| "right-panels".into())
            .h_full()
            .flex_shrink_0()
            .when(!classic, |row| row.gap(ds(PANEL_GUTTER)))
            .children(wrappers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const FIXTURE: &str = include_str!("../../tests/fixtures/tabs-parity.json");

    fn panel_of(id: &str) -> RightPanel {
        RIGHT_PANELS.into_iter().find(|panel| panel.id() == id).unwrap_or_else(|| panic!("panel {id}"))
    }

    fn state_of(value: &Value) -> RightPanelState {
        let flag = |id: &str| value[id].as_bool().unwrap_or(false);
        RightPanelState {
            ai: flag("ai"),
            history: flag("history"),
            sql_library: flag("sqlLibrary"),
            sql_file: flag("sqlFile"),
        }
    }

    #[test]
    fn right_panel_transitions_match_vue() {
        let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
        let ids: Vec<&str> =
            fixture["rightSidebarPanelIds"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(ids, RIGHT_PANELS.map(RightPanel::id));
        let transitions = fixture["transitionRightSidebarPanels"].as_array().unwrap();
        assert!(!transitions.is_empty());
        for case in transitions {
            let panel = panel_of(case["panel"].as_str().unwrap());
            let got = transition(
                state_of(&case["current"]),
                panel,
                case["open"].as_bool().unwrap(),
                case["exclusive"].as_bool().unwrap(),
            );
            assert_eq!(got, state_of(&case["next"]), "transition {case}");
        }
        let enforced = fixture["enforceRightSidebarPanelExclusivity"].as_array().unwrap();
        assert!(!enforced.is_empty());
        for case in enforced {
            let preferred = case["preferred"].as_str().map(panel_of);
            assert_eq!(
                enforce_exclusivity(state_of(&case["current"]), preferred),
                state_of(&case["next"]),
                "enforce {case}"
            );
        }
    }

    #[test]
    fn exclusive_opening_closes_others() {
        let open_ai = transition(RightPanelState::default(), RightPanel::Ai, true, true);
        let next = transition(open_ai, RightPanel::History, true, true);
        assert_eq!(next, RightPanelState { history: true, ..RightPanelState::default() });
        // Closing never touches the others.
        let both = transition(open_ai, RightPanel::SqlFile, true, false);
        assert_eq!(
            transition(both, RightPanel::Ai, false, true),
            RightPanelState { sql_file: true, ..Default::default() }
        );
    }

    #[test]
    fn non_exclusive_allows_several() {
        let mut state = RightPanelState::default();
        for panel in RIGHT_PANELS {
            state = transition(state, panel, true, false);
        }
        assert!(RIGHT_PANELS.iter().all(|panel| state.get(*panel)));
        assert_eq!(state.first_open(), Some(RightPanel::Ai));
    }

    #[test]
    fn render_order_is_ai_history_library_files() {
        assert_eq!(RIGHT_PANELS.map(RightPanel::id), ["ai", "history", "sqlLibrary", "sqlFile"]);
    }

    #[test]
    fn history_not_persisted_others_are() {
        assert!(RightPanel::History.open_key().is_none());
        assert_eq!(RightPanel::Ai.open_key().unwrap().name, "dbx-ai-panel-open");
        assert_eq!(RightPanel::SqlLibrary.open_key().unwrap().name, "dbx-sql-library-open");
        assert_eq!(RightPanel::SqlFile.open_key().unwrap().name, "dbx-sql-file-panel-open");
        assert_eq!(RightPanel::Ai.width_key().name, "dbx-ai-panel-width");
        assert_eq!(RightPanel::History.width_key().name, "dbx-history-width");
        assert_eq!(RightPanel::SqlLibrary.default_width(), 288.);
        assert_eq!(RightPanel::Ai.default_width(), 360.);
    }

    #[test]
    fn width_resize_clamps_180_800() {
        // Dragging the left edge to the left widens the panel (`direction: "left"`).
        let drag = PanelDrag { start_x: 900., start_width: 288., upper: 800. };
        let at = |x: f32| drag.width_at(2. * drag.start_x - x);
        assert_eq!(at(800.), 388.);
        assert_eq!(at(1000.), 188.);
        assert_eq!(at(5000.), 180.);
        assert_eq!(at(-5000.), 800.);
    }
}
