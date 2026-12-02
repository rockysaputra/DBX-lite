//! What the tab context menu asks of the workspace beyond the store: Duplicate Tab, Locate in
//! sidebar and the closes that leave a given tab in front (P2.7 Task 3).

use gpui_kit::{AppContext as _, Context, Window};

use super::editor_group::TabContent;
use super::tab_host::now_ms;
use super::Workspace;
use crate::query::{QuerySurface, QuerySurfaceEvent};
use crate::tabs::menu::{sidebar_target, SidebarTarget};
use crate::tabs::model::TabId;

impl Workspace {
    /// `queryStore.duplicateTab` for a query tab (`QS:3730-3818`): a new editor with the same
    /// target and text, right after the original and active. The store makes the record (no file or
    /// library link, `originalSql` empty, unpinned); the surface is a fresh one with its own
    /// session, so it holds no results.
    pub(super) fn duplicate_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(TabContent::Query(original)) = self.contents.get(id).cloned() else { return };
        let (target, sql) = {
            let original = original.read(cx);
            (original.target().clone(), original.sql(cx))
        };
        let (title, custom) = match self.tab_store.read(cx).tab(id) {
            Some(tab) => (tab.title.clone(), tab.custom_title),
            None => return,
        };
        let executor = self.executor_for(cx);
        let surface = cx.new(|cx| QuerySurface::new(target, executor, &sql, window, cx));
        let new_id = surface.read(cx).tab_id().to_string();

        let connection = self.saved_config(&surface.read(cx).target().connection_id);
        let (configs, layout) = (self.saved_configs.clone(), self.sidebar_layout.clone());
        surface.update(cx, |surface, cx| {
            surface.set_connection_list(&configs, layout.as_ref(), cx);
            if connection.is_some() {
                surface.set_connection(connection, cx);
            }
            if custom {
                surface.set_custom_title(Some(title), cx);
            }
        });
        let observe = cx.observe(&surface, |this, surface, cx| this.sync_query_tab(&surface, cx));
        let events = cx.subscribe_in(&surface, window, |this, surface, event: &QuerySurfaceEvent, window, cx| {
            this.on_surface_event(surface, event, window, cx)
        });

        self.flush_before_switch(cx);
        let created = self.tab_store.update(cx, |store, cx| {
            let created = store.duplicate(id, new_id.clone(), now_ms());
            cx.notify();
            created
        });
        if created.is_none() {
            return;
        }
        surface.update(cx, |surface, cx| surface.set_shared_results(true, cx));
        self.contents.insert(new_id.clone(), TabContent::Query(surface.clone()));
        self.tab_subscriptions.insert(new_id, vec![observe, events]);
        self.settings.active = false;
        self.sync_query_tab(&surface, cx);
        self.repaint_tabs(cx);
    }

    /// `locateTabInSidebar(tab)` (`App.vue:2701-2705`): the sidebar opens, then scrolls to the tab's
    /// target. A saved SQL file's row belongs to the SQL Library (Task 9).
    pub(super) fn locate_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        let target = self.tab_store.read(cx).tab(id).and_then(sidebar_target);
        let Some(target) = target else { return };
        self.set_sidebar_open(true, cx);
        match target {
            SidebarTarget::Locate(target) => self.sidebar_tree.update(cx, |tree, cx| tree.locate(target, cx)),
            // A saved SQL file locates its row under the Queries node of its database (`sidebarActiveTabTarget.ts:228`).
            SidebarTarget::SavedSqlFile(file_id) => {
                let file = self.saved_sql.read(cx).file(&file_id).cloned();
                if let Some(file) = file {
                    let target = crate::sidebar::search::LocateTarget {
                        connection_id: file.connection_id,
                        database: Some(file.database),
                        schema: None,
                        table: None,
                        saved_sql_id: Some(file.id),
                    };
                    self.sidebar_tree.update(cx, |tree, cx| tree.locate(target, cx));
                }
            }
        }
    }

    /// `closeTabsByIds(ids, finalActiveTabId)`: the close goes through the dirty prompt; when it
    /// finishes at once, `active` is left in front. A close that waits on the prompt keeps the
    /// store's own choice of the next tab.
    pub(super) fn close_tabs_keeping(
        &mut self,
        ids: Vec<TabId>,
        active: Option<TabId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_close_tabs(ids, window, cx);
        if self.close_in_progress() || self.settings.active {
            return;
        }
        if let Some(active) = active.filter(|id| self.contents.contains_key(id)) {
            self.focus_tab(&active, cx);
        }
    }
}
