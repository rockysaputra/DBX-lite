//! Table-data tabs of the workspace (P2.6 Task 2): `openData` (`useSidebarDataOpenRuntime.ts`,
//! `SO`) from the sidebar's single click, double click, the `openDataInNewTab` modifier click
//! (`Alt` by default, `lib/editor/shortcutRegistry.ts:588`) and the View Data / View in New Tab
//! menu entries.
//!
//! A data tab opens (or is reused) at once; the connection opens through the tree
//! ([`Workspace::when_connected`], with its password and SSH prompts), then the surface loads
//! its metadata and page one ([`TableDataSurface::open`]).
//!
//! P2.7: the tabs live in the tab store; the reuse rules read the store's records
//! (`TabStore::data_tab_infos`, which carry the pin and the grid's pending edit count).

use gpui_kit::{AppContext as _, Context, Entity, Window};

use super::editor_group::TabContent;
use super::Workspace;
use crate::sidebar::actions::Activation;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::table_data::open_policy::{
    can_activate_existing_data_tab, double_click_action, find_existing_data_tab, DataTabReuseMode, DoubleClickAction,
    ExistingMatch, OpenMode,
};
use crate::table_data::surface::data_tab_target;
use crate::table_data::{TableDataEvent, TableDataSurface};
use crate::tabs::model::RegisterOptions;

impl Workspace {
    /// What a data tab asks (`ContentArea` emits, `App.vue:2527-2539`): the store follows its state,
    /// Edit Structure opens the table's structure tab, View DDL runs the P3.5 [`ViewDdlHook`] handler
    /// (a button without a hook is drawn disabled, so no event arrives without one).
    ///
    /// [`ViewDdlHook`]: crate::structure_editor::ddl_hook::ViewDdlHook
    pub(super) fn on_table_data_event(
        &mut self,
        surface: &Entity<TableDataSurface>,
        event: &TableDataEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_data_tab(surface, cx);
        match event {
            TableDataEvent::ExecutionStateChanged => {}
            TableDataEvent::EditStructure(request) => {
                self.open_table_structure(request.clone(), window, cx);
            }
            TableDataEvent::OpenTableImport(prefill) => {
                self.open_table_import(prefill.clone(), window, cx);
            }
            TableDataEvent::ViewDdl(request) => {
                if let Some(handler) = crate::structure_editor::ddl_hook::view_ddl_handler(cx) {
                    handler(self, request.clone(), window, cx);
                }
            }
        }
    }
}

fn is_data_node(node: &TreeNode) -> bool {
    matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView)
}

impl Workspace {
    /// Every open data tab with its index in the store's tab list.
    pub fn data_surfaces(&self, cx: &gpui_kit::App) -> Vec<(usize, Entity<TableDataSurface>)> {
        self.tab_store
            .read(cx)
            .tabs()
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| {
                self.contents.get(&tab.id).and_then(|content| content.data().cloned()).map(|surface| (index, surface))
            })
            .collect()
    }

    /// The data tab in front, if one is.
    pub fn active_data_surface(&self, cx: &gpui_kit::App) -> Option<Entity<TableDataSurface>> {
        self.active_content(cx).and_then(|content| content.data().cloned())
    }

    fn data_content(&self, id: &str) -> Option<Entity<TableDataSurface>> {
        self.contents.get(id).and_then(|content| content.data().cloned())
    }

    /// `SidebarEvent::OpenData` (`TreeItem` click, double click, the new-tab modifier, the menu).
    /// In `double` activation a plain double click on a table goes through
    /// `activateDataTableFromDoubleClick` (`SidebarTreeRuntimeHost.vue:1490-1505`): an available
    /// tab of the table is only activated.
    pub(super) fn on_open_data(&mut self, node: TreeNode, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let settings = cx.try_global::<crate::settings::editor::EditorSettingsView>().cloned();
        let reuse = settings.as_ref().map(|settings| settings.data_tab_reuse_mode()).unwrap_or_default();
        let activation = settings
            .as_ref()
            .map(|settings| Activation::parse(settings.get("sidebarActivation").and_then(serde_json::Value::as_str)))
            .unwrap_or_default();
        if !new_tab && activation == Activation::Double && node.node_type == NodeType::Table {
            let config = node.connection_id.as_deref().and_then(|id| self.saved_config(id));
            let Some(target) = data_tab_target(&node, config.as_ref()) else { return };
            let infos = self.tab_store.read(cx).data_tab_infos();
            let same = find_existing_data_tab(&infos, &target, OpenMode::Reuse, DataTabReuseMode::SameTable, None)
                .filter(|(_, matched)| *matched == ExistingMatch::SameTable);
            match double_click_action(same.map(|(index, _)| &infos[index]), activation, reuse) {
                DoubleClickAction::None => return,
                DoubleClickAction::Activate => {
                    if let Some((position, _)) = same {
                        let id = infos[position].id.clone();
                        self.focus_tab(&id, cx);
                    }
                    return;
                }
                DoubleClickAction::Open => {}
            }
        }
        let mode = if new_tab { OpenMode::NewTab } else { OpenMode::Reuse };
        self.open_table_data(node, mode, window, cx);
    }

    /// `openData(node, request, openMode)` (`SO:31-409`): find the tab to reuse
    /// (`findExistingDataTabCandidate`), else open one; then connect and load page one.
    /// - A same-table tab that is loading or shows a result is only activated (its metadata is
    ///   refreshed in the background when stale, `SO:175-198`).
    /// - Any other candidate is activated and reset for the new table (`SO:200-206`).
    /// - HBase opens its own tab kind in Vue (`SO:35-43`): not built (parity-gaps).
    pub fn open_table_data(&mut self, node: TreeNode, mode: OpenMode, window: &mut Window, cx: &mut Context<Self>) {
        if !is_data_node(&node) {
            return;
        }
        let Some(connection_id) = node.connection_id.clone() else { return };
        let config = self.saved_config(&connection_id);
        if config.as_ref().is_some_and(|config| config.db_type.as_str() == "hbase") {
            if std::env::var_os("DBX_GPUI_DEBUG").is_some() {
                eprintln!("DBX_GPUI hbase data tab without a target yet");
            }
            return;
        }
        let Some(target) = data_tab_target(&node, config.as_ref()) else { return };
        let reuse = cx
            .try_global::<crate::settings::editor::EditorSettingsView>()
            .map(|settings| settings.data_tab_reuse_mode())
            .unwrap_or_default();
        let (candidate, infos) = {
            let store = self.tab_store.read(cx);
            (store.find_reusable_data_tab(&target, mode, reuse), store.data_tab_infos())
        };
        let candidate = candidate.and_then(|(id, why)| self.data_content(&id).map(|surface| (id, why, surface)));

        let surface = match candidate {
            Some((id, ExistingMatch::SameTable, surface))
                if infos
                    .iter()
                    .find(|info| info.id == id)
                    .is_some_and(|info| info.is_executing || can_activate_existing_data_tab(info, false)) =>
            {
                self.focus_tab(&id, cx);
                surface.update(cx, |surface, cx| {
                    if surface.metadata_needs_refresh() {
                        surface.refresh_metadata_in_background(cx);
                    }
                });
                return;
            }
            Some((id, _, surface)) => {
                self.focus_tab(&id, cx);
                surface.update(cx, |surface, cx| {
                    surface.set_connection(config.clone(), cx);
                    surface.retarget(target, node.clone(), cx);
                });
                surface
            }
            None => self.new_data_tab(target, node.clone(), config.clone(), window, cx),
        };
        self.connect_and_open_data(surface, &connection_id, window, cx);
    }

    /// The connection opens through the tree, then the surface loads its metadata and page one
    /// (`SO:380-405`); a connection that did not open shows the error result. Also the first load of a
    /// restored data tab, once it is in front (P2.7 Task 6).
    pub(super) fn connect_and_open_data(
        &mut self,
        surface: Entity<TableDataSurface>,
        connection_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = surface.downgrade();
        self.when_connected(
            connection_id,
            move |_, result, _, cx| {
                let _ = weak.update(cx, |surface, cx| match result {
                    Ok(()) => surface.open(cx).detach(),
                    Err(message) => {
                        let text = match cx.try_global::<crate::i18n::I18n>().cloned() {
                            Some(i18n) => crate::i18n::backend_errors::translate_backend_error(
                                &|key: &str, args: &[(&str, &str)]| i18n.translate(key, args),
                                &message,
                            ),
                            None => message,
                        };
                        surface.show_error(&text, cx);
                    }
                });
            },
            window,
            cx,
        );
    }

    /// `queryStore.createTab(.., "data", ..)` with `forceNew` (`SO:207-213`): at the end of the
    /// strip, or after the active tab with `openDataTabsNextToActive` (`insertAfterActive`).
    fn new_data_tab(
        &mut self,
        target: crate::table_data::DataTabTarget,
        node: TreeNode,
        config: Option<dbx_core::models::connection::ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TableDataSurface> {
        let executor = self.executor_for(cx);
        let surface = cx.new(|cx| TableDataSurface::new(target, node, executor, window, cx));
        surface.update(cx, |surface, cx| surface.set_connection(config, cx));
        // The store follows the surface's table, loading state and pending edits.
        let observe = cx.observe(&surface, |this, surface, cx| this.sync_data_tab(&surface, cx));
        let events = cx.subscribe_in(&surface, window, |this, surface, event: &TableDataEvent, window, cx| {
            this.on_table_data_event(surface, event, window, cx)
        });
        let next_to_active = cx
            .try_global::<crate::settings::editor::EditorSettingsView>()
            .is_some_and(|settings| settings.strict_true("openDataTabsNextToActive"));
        let insert_after =
            if next_to_active { self.tab_store.read(cx).active_tab_id().map(str::to_string) } else { None };
        let record = self.data_record(&surface, cx);
        self.register_tab(
            record,
            TabContent::Data(surface.clone()),
            RegisterOptions { activate: true, insert_after },
            vec![observe, events],
            cx,
        );
        self.sync_data_tab(&surface, cx);
        surface
    }
}
