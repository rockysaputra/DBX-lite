//! Zen mode (`App.vue:336`, `:681-700`, `:3150-3155`).
//!
//! `isZenMode` is a plain `ref(false)`: it is not stored, so every start is out of zen mode. It
//! hides the sidebar (`:3558`), the toolbar's expand-sidebar button (`:3516`) and the four right
//! panels (`:3783-3834`); the toolbar and the tab strip stay. The mode only exists for `data` and
//! `nacos` tabs (`supportsZenMode`, `:687`); the GPUI app has no Nacos tab, so only `data` counts.
//! A tab switch to another kind, or no tab at all, clears the flag (`watch(activeTab.mode)`,
//! `:681-685`): the flag is cleared, not just hidden at render time, so coming back to a data tab
//! does not resume zen mode.

use gpui_kit::{Context, Entity, Subscription};

use super::editor_group::TabContent;
use super::Workspace;
use crate::tabs::model::{TabMode, TabStore};

/// `supportsZenMode(mode)`.
pub fn supports_zen_mode(mode: Option<&TabMode>) -> bool {
    matches!(mode, Some(TabMode::Data))
}

/// The flag and the observer that implements `watch(activeTab.mode)`.
pub(super) struct ZenMode {
    on: bool,
    _observer: Subscription,
}

impl ZenMode {
    pub fn new(store: &Entity<TabStore>, cx: &mut Context<Workspace>) -> Self {
        let observer = cx.observe(store, |this: &mut Workspace, _, cx| {
            if this.zen.on && !supports_zen_mode(this.store_active_mode(cx).as_ref()) {
                this.zen.on = false;
                cx.notify();
            }
        });
        ZenMode { on: false, _observer: observer }
    }
}

impl Workspace {
    /// The mode of the store's active tab (`activeTab.value?.mode`). The settings page is not a tab,
    /// so it does not change it.
    fn store_active_mode(&self, cx: &gpui_kit::App) -> Option<TabMode> {
        let store = self.tab_store.read(cx);
        store.active_tab_id().and_then(|id| store.tab(id)).map(|tab| tab.mode.clone())
    }

    /// `isZenMode`.
    pub fn zen_mode(&self) -> bool {
        self.zen.on
    }

    /// `supportsZenMode(activeTab.value?.mode)`.
    pub fn zen_mode_supported(&self, cx: &gpui_kit::App) -> bool {
        supports_zen_mode(self.store_active_mode(cx).as_ref())
    }

    /// `toggleZenMode`: nothing happens unless the tab in front supports it. Returns whether the
    /// key was taken (`App.vue:3150`).
    pub fn toggle_zen_mode(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.zen_mode_supported(cx) {
            return false;
        }
        self.zen.on = !self.zen.on;
        cx.notify();
        true
    }

    /// `toggleResultsPane` (`App.vue:3133`, `ContentArea.vue:686-690`): a query tab in front flips its
    /// result pane when it has output. Returns whether the key was taken.
    pub fn toggle_results_pane(&mut self, cx: &mut Context<Self>) -> bool {
        match self.active_content(cx) {
            Some(TabContent::Query(surface)) => surface.update(cx, |surface, cx| surface.toggle_results_pane(cx)),
            _ => false,
        }
    }

    /// The sidebar is drawn: open (`sidebarOpen`) and not hidden by zen mode.
    pub fn sidebar_visible(&self, cx: &gpui_kit::App) -> bool {
        self.sidebar_open(cx) && !self.zen.on
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};

    use super::*;
    use crate::panels::host::RightPanel;
    use crate::query::executor::QueryTarget;
    use crate::query::results::{Outcome, ResultSet};
    use crate::query::QuerySurface;
    use crate::settings::keys::SIDEBAR_OPEN;
    use crate::settings::SettingsStore;
    use crate::shortcuts::actions::{ToggleResultsPane, ToggleZenMode};
    use crate::sidebar::node::{NodeType, TreeNode};
    use crate::table_data::open_policy::OpenMode;
    use crate::workspace::tests::{put_editor_settings, setup};

    fn open_data(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, table: &str) -> String {
        let mut node = TreeNode::new(format!("c1:main:__tables:{table}"), table, NodeType::Table);
        node.connection_id = Some("c1".into());
        node.database = Some("main".into());
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_table_data(node, OpenMode::NewTab, window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| workspace.read(cx).active_tab_id(cx)).expect("data tab")
    }

    fn open_query(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<QuerySurface> {
        let target = QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None };
        let surface = cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_query_tab(target, None, None, window, cx))
        });
        cx.run_until_parked();
        surface
    }

    fn give_result(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            let model = surface.read(cx).result_model().clone();
            let ticket =
                model.update(cx, |model, cx| model.update_results(cx, |results| results.begin("select 1", true, None)));
            model.update(cx, |model, cx| {
                model.update_results(cx, |results| {
                    results
                        .finish(&ticket, Outcome::Error(ResultSet::error_result("x", None)), &|key, _| key.to_string());
                })
            })
        });
        cx.run_until_parked();
    }

    fn zen(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| workspace.read(cx).zen_mode())
    }

    fn setup_with_keys(cx: &mut TestAppContext, dir: &tempfile::TempDir) -> (Entity<Workspace>, VisualTestContext) {
        let (workspace, mut cx) = setup(cx, dir, |_| {});
        cx.update(|_, cx| crate::workspace::init(cx));
        (workspace, cx)
    }

    #[test]
    fn only_data_tabs_support_zen_mode() {
        assert!(supports_zen_mode(Some(&TabMode::Data)));
        for mode in [TabMode::Query, TabMode::Structure, TabMode::Other("redis".into())] {
            assert!(!supports_zen_mode(Some(&mode)));
        }
        assert!(!supports_zen_mode(None));
    }

    #[gpui_kit::test]
    fn zen_mode_hides_the_panels_and_leaves_the_stored_sidebar_alone(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_with_keys(cx, &dir);
        let tab = open_data(&workspace, &mut cx, "users");
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.toggle_right_panel(RightPanel::History, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("app-sidebar").is_some());
        assert!(cx.debug_bounds("right-panels").is_some());
        assert!(cx.debug_bounds("toolbar-expand-sidebar").is_none());

        cx.dispatch_action(ToggleZenMode);
        cx.run_until_parked();
        assert!(zen(&workspace, &mut cx));
        assert!(cx.debug_bounds("app-sidebar").is_none(), "the sidebar hides");
        assert!(cx.debug_bounds("right-panels").is_none(), "the right panels hide");
        assert!(cx.update(|_, cx| cx.global::<SettingsStore>().get(SIDEBAR_OPEN)), "dbx-sidebar-open is not written");
        // The tab strip stays.
        assert!(cx.debug_bounds(Box::leak(format!("tab-pill-{tab}").into_boxed_str())).is_some());

        cx.dispatch_action(ToggleZenMode);
        cx.run_until_parked();
        assert!(!zen(&workspace, &mut cx));
        assert!(cx.debug_bounds("app-sidebar").is_some());
        assert!(cx.debug_bounds("right-panels").is_some());
    }

    /// `:show-sidebar-expand="!sidebarOpen && !isZenMode"`, and `Mod+B` keeps flipping the stored value.
    #[gpui_kit::test]
    fn zen_mode_hides_the_expand_button_and_the_toggle_sidebar_key_still_stores(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_with_keys(cx, &dir);
        open_data(&workspace, &mut cx, "users");
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.set_sidebar_open(false, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("toolbar-expand-sidebar").is_some());
        cx.dispatch_action(ToggleZenMode);
        cx.run_until_parked();
        assert!(cx.debug_bounds("toolbar-expand-sidebar").is_none(), "no expand button in zen mode");
        cx.dispatch_action(crate::workspace::shortcuts::ToggleSidebar);
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.global::<SettingsStore>().get(SIDEBAR_OPEN)));
        assert!(cx.debug_bounds("app-sidebar").is_none(), "still zen");
        cx.dispatch_action(ToggleZenMode);
        cx.run_until_parked();
        assert!(cx.debug_bounds("app-sidebar").is_some());
    }

    /// Only a data tab takes the key; a query tab or an empty workspace leave zen mode off.
    #[gpui_kit::test]
    fn zen_mode_needs_a_data_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_with_keys(cx, &dir);
        cx.dispatch_action(ToggleZenMode);
        assert!(!zen(&workspace, &mut cx), "no tab");
        open_query(&workspace, &mut cx);
        cx.dispatch_action(ToggleZenMode);
        cx.run_until_parked();
        assert!(!zen(&workspace, &mut cx), "a query tab");
        assert!(cx.debug_bounds("app-sidebar").is_some());
        assert!(!cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.toggle_zen_mode(cx))));
    }

    /// `watch(activeTab.mode)`: leaving a data tab for a query tab clears the flag, so coming back
    /// does not resume it; a move to another data tab keeps it; closing the tabs clears it.
    #[gpui_kit::test]
    fn leaving_a_data_tab_clears_zen_mode(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_with_keys(cx, &dir);
        let first = open_data(&workspace, &mut cx, "users");
        let second = open_data(&workspace, &mut cx, "orders");
        cx.dispatch_action(ToggleZenMode);
        cx.run_until_parked();
        assert!(zen(&workspace, &mut cx));
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.focus_tab(&first, cx)));
        cx.run_until_parked();
        assert!(zen(&workspace, &mut cx), "another data tab keeps zen mode");

        let query = open_query(&workspace, &mut cx);
        assert!(!zen(&workspace, &mut cx), "a query tab clears it");
        assert!(cx.debug_bounds("app-sidebar").is_some());
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.focus_tab(&second, cx)));
        cx.run_until_parked();
        assert!(!zen(&workspace, &mut cx), "coming back does not resume it");
        drop(query);

        cx.dispatch_action(ToggleZenMode);
        cx.run_until_parked();
        assert!(zen(&workspace, &mut cx));
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                let ids = workspace.tab_store().read(cx).tabs().iter().map(|tab| tab.id.clone()).collect();
                workspace.request_close_tabs(ids, window, cx)
            })
        });
        cx.run_until_parked();
        assert!(!zen(&workspace, &mut cx), "no tab clears it");
    }

    /// `handleTabDoubleClick`: a double click on a data pill activates it and toggles zen mode; a query
    /// pill does not.
    #[gpui_kit::test]
    fn double_click_on_a_data_pill_toggles_zen_mode(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_with_keys(cx, &dir);
        let data = open_data(&workspace, &mut cx, "users");
        let query = open_query(&workspace, &mut cx);
        let query_id = cx.update(|_, cx| query.read(cx).tab_id().to_string());
        let pill = |cx: &mut VisualTestContext, id: &str| {
            cx.debug_bounds(Box::leak(format!("tab-pill-{id}").into_boxed_str())).expect("pill").center()
        };
        let double = |cx: &mut VisualTestContext, at| {
            cx.simulate_event(gpui_kit::MouseDownEvent {
                position: at,
                modifiers: Modifiers::none(),
                button: MouseButton::Left,
                click_count: 1,
                first_mouse: false,
            });
            cx.simulate_event(gpui_kit::MouseUpEvent {
                position: at,
                modifiers: Modifiers::none(),
                button: MouseButton::Left,
                click_count: 1,
            });
            cx.simulate_event(gpui_kit::MouseDownEvent {
                position: at,
                modifiers: Modifiers::none(),
                button: MouseButton::Left,
                click_count: 2,
                first_mouse: false,
            });
            cx.simulate_event(gpui_kit::MouseUpEvent {
                position: at,
                modifiers: Modifiers::none(),
                button: MouseButton::Left,
                click_count: 2,
            });
            cx.run_until_parked();
        };
        let at = pill(&mut cx, &query_id);
        double(&mut cx, at);
        assert!(!zen(&workspace, &mut cx), "a query pill renames, it does not toggle zen mode");
        let at = pill(&mut cx, &data);
        double(&mut cx, at);
        assert!(zen(&workspace, &mut cx));
        assert_eq!(cx.update(|_, cx| workspace.read(cx).active_tab_id(cx)), Some(data), "the pill was activated");
    }

    #[gpui_kit::test]
    fn toggle_results_pane_flips_a_query_tab_with_output(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_with_keys(cx, &dir);
        let surface = open_query(&workspace, &mut cx);
        // No output: the key is not taken and nothing flips.
        let before = cx.update(|_, cx| surface.read(cx).result_model().read(cx).pane_open());
        assert!(!cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.toggle_results_pane(cx))));
        assert_eq!(cx.update(|_, cx| surface.read(cx).result_model().read(cx).pane_open()), before);

        give_result(&surface, &mut cx);
        assert!(cx.debug_bounds("shared-result-pane").is_some());
        assert!(cx.debug_bounds("result-show-pane").is_none());
        cx.dispatch_action(ToggleResultsPane);
        cx.run_until_parked();
        assert!(cx.debug_bounds("shared-result-pane").is_none(), "the pane hides");
        assert!(cx.debug_bounds("result-show-pane").is_some(), "the show button appears");
        cx.dispatch_action(ToggleResultsPane);
        cx.run_until_parked();
        assert!(cx.debug_bounds("shared-result-pane").is_some(), "the pane shows again");
    }

    /// A data tab in front does not take the key (`ContentArea.toggleResultsPane` needs `mode === "query"`).
    #[gpui_kit::test]
    fn toggle_results_pane_is_not_taken_by_a_data_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_with_keys(cx, &dir);
        let query = open_query(&workspace, &mut cx);
        give_result(&query, &mut cx);
        open_data(&workspace, &mut cx, "users");
        assert!(!cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.toggle_results_pane(cx))));
        assert!(cx.update(|_, cx| query.read(cx).result_model().read(cx).pane_open()), "the query tab is untouched");
    }

    /// The registry default is empty, so the key comes from a binding.
    #[gpui_kit::test]
    fn toggle_results_pane_follows_a_rebinding(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = {
            let (workspace, mut cx) = setup(cx, &dir, |services| {
                put_editor_settings(services, serde_json::json!({ "shortcuts": { "toggleResultsPane": "Mod+Alt+J" } }));
            });
            cx.update(|_, cx| crate::workspace::init(cx));
            (workspace, cx)
        };
        let surface = open_query(&workspace, &mut cx);
        give_result(&surface, &mut cx);
        cx.simulate_keystrokes("cmd-alt-j");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| surface.read(cx).result_model().read(cx).pane_open()));
    }

    /// The keymap result of `chord`: true when something took the key, false when it went on.
    fn press(cx: &mut VisualTestContext, chord: &'static str) -> bool {
        let keystroke = gpui_kit::Keystroke::parse(chord).expect("chord");
        cx.update(|window, cx| window.dispatch_keystroke(keystroke, cx))
    }

    fn setup_bound(cx: &mut TestAppContext, dir: &tempfile::TempDir) -> (Entity<Workspace>, VisualTestContext) {
        let (workspace, mut cx) = setup(cx, dir, |services| {
            put_editor_settings(
                services,
                serde_json::json!({ "shortcuts": { "toggleZenMode": "Mod+Alt+Z", "toggleResultsPane": "Mod+Alt+J" } }),
            );
        });
        cx.update(|_, cx| crate::workspace::init(cx));
        (workspace, cx)
    }

    /// `App.vue:3150`: Vue consumes `toggleZenMode` only when a data tab takes it; on any other tab the
    /// key goes on (`cx.propagate()`), so the keymap reports it as not taken.
    #[gpui_kit::test]
    fn the_zen_key_goes_on_when_the_tab_does_not_take_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_bound(cx, &dir);
        open_query(&workspace, &mut cx);
        assert!(!press(&mut cx, "cmd-alt-z"), "a query tab leaves the key alone");
        assert!(!zen(&workspace, &mut cx));
        open_data(&workspace, &mut cx, "users");
        assert!(press(&mut cx, "cmd-alt-z"), "a data tab takes it");
        assert!(zen(&workspace, &mut cx));
    }

    /// `App.vue:3133`: `toggleResultsPane` is taken by a query tab with output only.
    #[gpui_kit::test]
    fn the_results_pane_key_goes_on_when_the_tab_does_not_take_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup_bound(cx, &dir);
        let surface = open_query(&workspace, &mut cx);
        assert!(!press(&mut cx, "cmd-alt-j"), "a query tab without output leaves the key alone");
        give_result(&surface, &mut cx);
        assert!(press(&mut cx, "cmd-alt-j"), "with output the pane toggles");
        assert!(!cx.update(|_, cx| surface.read(cx).result_model().read(cx).pane_open()));
        open_data(&workspace, &mut cx, "users");
        assert!(!press(&mut cx, "cmd-alt-j"), "a data tab leaves the key alone");
    }
}
