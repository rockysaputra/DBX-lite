//! The workspace side of the right panels (`App.vue:1316-1368`, `:744-760`, `:3781-3842`).
//!
//! The [`RightPanelHost`] owns which panels are open and how wide; the workspace owns what a panel
//! needs from the rest of the app. For History that is restore (`restoreHistorySql`: replace the SQL of
//! the active query tab, else open a tab on the resolved target) and rollback (the guards, then the
//! script through P2.4's `Executor`, then a history row with `rollback_of`).
//!
//! Tasks 9 and 10 mount their panels here: create the view, `register` it on the host in
//! [`Workspace::new`], and add the toolbar item to `ToolbarItem::built`. The toggle, the active state
//! and the exclusivity come with the host.

use std::time::Instant;

use gpui_kit::{AppContext as _, Context, Entity, Window};

use super::editor_group::TabContent;
use super::Workspace;
use crate::i18n::t;
use crate::panels::history::model::{restore_target, rollback_entry};
use crate::panels::history::{notify_saved, HistoryEvent, HistoryPanel, RollbackOutcome};
use crate::panels::host::{RightPanel, RightPanelEvent, RightPanelHost};
use crate::query::executor::QueryTarget;
use crate::query::guards::{check_production_sql_guard, GuardDecision, GuardRequest};

impl Workspace {
    /// The right panel host (the toolbar toggles and the welcome screen go through it).
    pub fn right_panels(&self) -> &Entity<RightPanelHost> {
        &self.right_panels
    }

    /// The SQL Files panel view.
    pub fn sql_files_panel(&self) -> &Entity<crate::panels::sql_files::SqlFilesPanel> {
        &self.sql_files_panel
    }

    /// The History panel view.
    pub fn history_panel(&self) -> &Entity<HistoryPanel> {
        &self.history_panel
    }

    /// Mouse up: the sidebar's and a right panel's resize drags end and persist their widths.
    pub(super) fn end_drags(&mut self, cx: &mut Context<Self>) {
        self.end_sidebar_drag(cx);
        self.right_panels.update(cx, |host, cx| host.end_drag(cx));
    }

    /// `toggleRightSidebarPanel`.
    pub fn toggle_right_panel(&mut self, panel: RightPanel, cx: &mut Context<Self>) {
        self.right_panels.update(cx, |host, cx| host.toggle(panel, cx));
    }

    /// `openRightSidebarPanel` (the welcome screen's History button).
    pub fn open_right_panel(&mut self, panel: RightPanel, cx: &mut Context<Self>) {
        self.right_panels.update(cx, |host, cx| host.open(panel, cx));
    }

    /// A panel opened or closed: History mounts and unmounts like Vue's `v-if` component.
    pub(super) fn on_right_panel_event(
        &mut self,
        event: &RightPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            RightPanelEvent::Opened(RightPanel::History) => {
                self.sync_history_context(cx);
                self.history_panel.update(cx, |panel, cx| panel.activate(window, cx));
            }
            RightPanelEvent::Closed(RightPanel::History) => {
                self.history_panel.update(cx, |panel, cx| panel.deactivate(cx));
            }
            // SQL Files mounts like Vue's `v-if` component: its folders load on open and go on close.
            RightPanelEvent::Opened(RightPanel::SqlFile) => {
                self.sql_files_panel.update(cx, |panel, cx| panel.activate(cx))
            }
            RightPanelEvent::Closed(RightPanel::SqlFile) => {
                self.sql_files_panel.update(cx, |panel, cx| panel.deactivate(cx))
            }
            // The SQL Library reads the tabs and connections: it gets a fresh snapshot when it opens.
            RightPanelEvent::Opened(RightPanel::SqlLibrary) => self.refresh_library_panel_context(cx),
            _ => {}
        }
        cx.notify();
    }

    /// `:current-connection-id="activeTab?.connectionId" :current-database="activeTab?.database"`.
    pub(super) fn sync_history_context(&mut self, cx: &mut Context<Self>) {
        let (connection, database) = {
            let store = self.tab_store.read(cx);
            match store.active_tab_id().and_then(|id| store.tab(id)) {
                Some(tab) => (
                    Some(tab.connection_id.clone()).filter(|id| !id.is_empty()),
                    Some(tab.database.clone()).filter(|database| !database.is_empty()),
                ),
                None => (None, None),
            }
        };
        self.history_panel.update(cx, |panel, cx| panel.set_context(connection, database, cx));
    }

    pub(super) fn on_history_event(&mut self, event: &HistoryEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            HistoryEvent::Close => self.right_panels.update(cx, |host, cx| host.close(RightPanel::History, cx)),
            HistoryEvent::Restore(entry) => self.restore_history_sql(entry.clone(), window, cx),
            HistoryEvent::Rollback(entry) => self.run_history_rollback(entry.clone(), window, cx),
        }
    }

    /// `restoreHistorySql` (`App.vue:744-760`): a query tab in front takes the SQL; otherwise a tab
    /// titled `tabs.sql` opens on [`restore_target`] (the entry's connection and database, then the
    /// active tab's, then the first saved connection's) and gets the SQL.
    pub fn restore_history_sql(
        &mut self,
        entry: dbx_core::history::HistoryEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_id = self.tab_store.read(cx).active_tab_id().map(str::to_string);
        if let Some(TabContent::Query(surface)) = active_id.as_ref().and_then(|id| self.contents.get(id)) {
            let surface = surface.clone();
            surface.update(cx, |surface, cx| surface.set_sql(&entry.sql, window, cx));
            return;
        }
        let active_target = {
            let store = self.tab_store.read(cx);
            active_id.as_deref().and_then(|id| store.tab(id)).map(|tab| QueryTarget {
                connection_id: tab.connection_id.clone(),
                database: tab.database.clone(),
                schema: tab.schema.clone(),
                catalog: None,
            })
        };
        let first = self.saved_configs.first().map(|config| config.id.clone());
        let target = {
            let configs = &self.saved_configs;
            let config_of = |id: &str| configs.iter().find(|config| config.id == id).cloned();
            restore_target(&entry, active_target.as_ref(), first.as_deref(), &config_of)
        };
        let Some(target) = target else {
            return;
        };
        let title = t(cx, "tabs.sql").to_string();
        let surface = self.open_query_tab(target, None, Some(title), window, cx);
        surface.update(cx, |surface, cx| surface.set_sql(&entry.sql, window, cx));
    }

    /// The rollback of a history row (`QH:359-397`, after the confirm): the guards judge the stored
    /// script on the row's connection and database (`production.sourceQueryHistory`); a "no" runs
    /// nothing. The script goes through `Executor::execute_script`; its row (`ROLLBACK`,
    /// `details_json {rollback_of}`) is saved and the panel answers with a toast.
    fn run_history_rollback(
        &mut self,
        entry: dbx_core::history::HistoryEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sql = entry.rollback_sql.clone().unwrap_or_default();
        let target = QueryTarget {
            connection_id: entry.connection_id.clone(),
            database: entry.database.clone(),
            schema: None,
            catalog: None,
        };
        let request = GuardRequest {
            sql: sql.clone(),
            config: self.saved_config(&entry.connection_id),
            database: entry.database.clone(),
        };
        let executor = self.executor_for(cx);
        let panel = self.history_panel.clone();
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let outcome = if check_production_sql_guard(request, "production.sourceQueryHistory", cx).await
                != GuardDecision::Proceed
            {
                RollbackOutcome::Cancelled
            } else {
                let started = Instant::now();
                match executor.execute_script(&target, sql).await {
                    Ok(affected) => {
                        let row = rollback_entry(&entry, started.elapsed().as_millis(), affected);
                        executor.save_history(row.clone()).await;
                        cx.update(|cx| notify_saved(&row, cx));
                        RollbackOutcome::Done
                    }
                    // The text may carry the connection's secrets: it is scrubbed before it is shown.
                    Err(error) => RollbackOutcome::Failed(executor.scrub_error(&target.connection_id, error).await),
                }
            };
            let _ = cx.update_window(handle, |_, window, cx| {
                panel.update(cx, |panel, cx| panel.rollback_finished(outcome, window, cx))
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px, Modifiers, MouseButton, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::settings::keys::HISTORY_WIDTH;
    use crate::settings::SettingsStore;
    use crate::workspace::metrics::{PANEL_GUTTER, RESIZE_HANDLE_WIDTH, SEPARATED_RESIZE_HANDLE_WIDTH};
    use crate::workspace::tests::{put_editor_settings, setup};

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn open_history(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        click(cx, "toolbar-history");
        assert!(cx.update(|_, cx| workspace.read(cx).right_panels().read(cx).is_open(RightPanel::History)));
    }

    /// `AppToolbar.vue:673-681`: the toggle is `bg-accent` with the 3 px dot while the panel is open.
    #[gpui_kit::test]
    fn toolbar_toggle_active_state_and_dot(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        assert!(cx.debug_bounds("toolbar-history-status").is_none());
        assert!(cx.debug_bounds("right-panel-history").is_none());
        open_history(&workspace, &mut cx);
        let dot = cx.debug_bounds("toolbar-history-status").expect("status dot");
        assert_eq!((dot.size.width, dot.size.height), (px(3.), px(3.)));
        // The panel follows the main pane, at the stored width (288).
        let main = cx.debug_bounds("main-pane").unwrap();
        let panel = cx.debug_bounds("right-panel-history").expect("History panel");
        assert_eq!(panel.size.width, px(288.));
        assert_eq!(main.right(), panel.left());
        click(&mut cx, "toolbar-history");
        assert!(
            cx.debug_bounds("toolbar-history-status").is_none() && cx.debug_bounds("right-panel-history").is_none()
        );
        // The close button of the panel closes it too.
        open_history(&workspace, &mut cx);
        click(&mut cx, "history-close");
        assert!(cx.debug_bounds("right-panel-history").is_none());
    }

    #[gpui_kit::test]
    fn welcome_history_opens_panel(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        click(&mut cx, "welcome-history");
        assert!(cx.update(|_, cx| workspace.read(cx).right_panels().read(cx).is_open(RightPanel::History)));
        assert!(cx.debug_bounds("right-panel-history").is_some());
    }

    #[gpui_kit::test]
    fn width_resize_clamps_180_800_and_persists(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        open_history(&workspace, &mut cx);
        let stored = |cx: &mut VisualTestContext| cx.update(|_, cx| cx.global::<SettingsStore>().get(HISTORY_WIDTH));
        let drag = |cx: &mut VisualTestContext, dx: f32| {
            let handle = cx.debug_bounds("right-panel-history-resize").expect("resize handle");
            let start = handle.center();
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
            let end = point(start.x + px(dx), start.y);
            cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
            let live = cx.debug_bounds("right-panel-history").unwrap().size.width;
            cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            live
        };
        // Dragging the left edge to the left widens the panel (`direction: "left"`).
        assert_eq!(drag(&mut cx, -100.), px(388.));
        assert_eq!(stored(&mut cx), 388.);
        // The pointer stays inside the 1280 px window: a move outside it never reaches the root.
        assert_eq!(drag(&mut cx, -600.), px(800.));
        assert_eq!(stored(&mut cx), 800.);
        assert_eq!(drag(&mut cx, 790.), px(180.));
        assert_eq!(stored(&mut cx), 180.);
    }

    /// `globals.css:2503-2533`: the classic handle is 3 px, the separated one 7 px; the separated
    /// wrapper sits in the gutter grid.
    #[gpui_kit::test]
    fn separated_chrome(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| {
            put_editor_settings(services, json!({ "appLayout": "separated" }));
        });
        open_history(&workspace, &mut cx);
        let handle = cx.debug_bounds("right-panel-history-resize").unwrap();
        assert_eq!(handle.size.width, px(SEPARATED_RESIZE_HANDLE_WIDTH));
        let toolbar = cx.debug_bounds("app-toolbar").unwrap();
        let main = cx.debug_bounds("main-pane").unwrap();
        let panel = cx.debug_bounds("right-panel-history").unwrap();
        assert_eq!(panel.origin.y, toolbar.bottom() + px(PANEL_GUTTER));
        assert_eq!(panel.right(), px(1280. - PANEL_GUTTER));
        assert_eq!(panel.left(), main.right() + px(PANEL_GUTTER));
        assert_eq!(panel.bottom(), px(800. - PANEL_GUTTER));
    }

    #[gpui_kit::test]
    fn classic_chrome(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        open_history(&workspace, &mut cx);
        let handle = cx.debug_bounds("right-panel-history-resize").unwrap();
        let panel = cx.debug_bounds("right-panel-history").unwrap();
        assert_eq!((handle.size.width, handle.left()), (px(RESIZE_HANDLE_WIDTH), panel.left()));
        assert_eq!(panel.right(), px(1280.));
    }
}
