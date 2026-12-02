//! The tree's context menu (`ConnectionTree.vue` `openSidebarContextMenu` :1904-1911,
//! `TreeItem.vue` `onTreeItemContextMenu` :1464-1469): a right click selects the row (unless it is
//! already part of the selection), builds the menu from `sidebar::menus` and opens it at the
//! pointer; an activated entry runs here.
//!
//! The entries are the data of `menus.rs`; every action either calls the entry point that already
//! exists (P2.2 connection actions through [`SidebarEvent`]s, Task 8 groups and pins, Task 4 refresh
//! and paging, Task 6 copy), asks the workspace for a query tab (New Query, Generate SQL: P2.4) or
//! does nothing because a later plan builds its target ([`MenuAction::Unbuilt`]).

use std::collections::HashSet;
use std::time::Duration;

use gpui_kit::{AppContext as _, ClipboardItem, Context, Entity, Pixels, Point, Subscription, Window};

use super::backend::{DefaultEdit, LoadMode};
use super::selection::{connection_action_targets, is_group_label};
use super::tree::{Restore, SidebarEvent, SidebarTree, TreeClipboard};
use crate::grid::export::ExportSettings;
use crate::i18n::{t, t_args};
use crate::objects::sidebar::ObjectAction;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::actions::copy_display_path;
use crate::sidebar::export_targets::{
    all_databases_export_prefill, apply_file_base_names, database_export_prefill, table_data_export_targets,
    table_export_target, TableExportTarget,
};
use crate::sidebar::menus::{
    group_connected_connections, menu_for, DocumentMenuAction, MenuAction, MenuContext, MenuEntry, MenuLabel,
    ShortcutLabels,
};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};
use crate::workspace::title_bar::Toast;

/// `toast(…, 2000)` of the connection actions.
const SHORT_TOAST_MS: u64 = 2_000;
const FAILURE_TOAST_MS: u64 = 5_000;

/// The menu entity and the row it was opened for (`sidebarContextMenuTarget`).
pub(super) struct MenuState {
    pub(super) menu: Entity<ContextMenu<MenuAction>>,
    pub(super) target: Option<String>,
    /// Folders whose "Expand All" waits for their first page.
    expand_all_pending: HashSet<String>,
    _subscription: Subscription,
}

impl MenuState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SidebarTree>) -> MenuState {
        let menu = cx.new(|_| ContextMenu::<MenuAction>::new());
        let subscription =
            cx.subscribe_in(&menu, window, |this, _, event: &ContextMenuEvent<MenuAction>, window, cx| {
                if let ContextMenuEvent::Activated(action) = event {
                    this.menu_activated(action.clone(), window, cx);
                }
            });
        MenuState { menu, target: None, expand_all_pending: HashSet::new(), _subscription: subscription }
    }
}

/// The shortcut texts from the settings (`settingsStore.editorSettings.shortcuts`).
fn shortcut_labels(cx: &gpui_kit::App) -> ShortcutLabels {
    let defaults = ShortcutLabels::default();
    let read = |id: &str, fallback: &str| {
        cx.try_global::<EditorSettingsView>().and_then(|view| view.shortcut(id)).unwrap_or_else(|| fallback.to_string())
    };
    ShortcutLabels {
        copy_selection: read("copySidebarSelection", &defaults.copy_selection),
        paste_selection: read("pasteSidebarSelection", &defaults.paste_selection),
        edit_connection: read("editSidebarConnection", &defaults.edit_connection),
        open_data_in_new_tab: read("openDataInNewTab", &defaults.open_data_in_new_tab),
    }
}

/// `MenuEntry` → the widget's `MenuItem` (labels through i18n).
pub(super) fn entries_to_items(entries: Vec<MenuEntry>, cx: &gpui_kit::App) -> Vec<MenuItem<MenuAction>> {
    entries
        .into_iter()
        .map(|entry| {
            let label = match &entry.key {
                MenuLabel::Key(key) if key.is_empty() => gpui_kit::SharedString::default(),
                MenuLabel::Key(key) => t(cx, key),
                MenuLabel::KeyArgs(key, args) => {
                    let args: Vec<(&str, &str)> = args.iter().map(|(name, value)| (*name, value.as_str())).collect();
                    t_args(cx, key, &args)
                }
                MenuLabel::Literal(text) => text.clone().into(),
            };
            let mut item = MenuItem::new(label);
            item.disabled = !entry.is_enabled();
            item.separator = entry.separator;
            item.icon = entry.icon;
            item.shortcut = entry.shortcut;
            item.action = (!entry.separator && entry.action != MenuAction::None).then_some(entry.action);
            item.destructive = entry.destructive;
            item.indent = entry.indent;
            item.title = entry.title.map(Into::into);
            item.children = entries_to_items(entry.children, cx);
            item
        })
        .collect()
}

impl SidebarTree {
    /// The entries of `id`'s menu for the current selection (`buildContextMenu`).
    pub fn menu_entries(&self, id: &str, cx: &gpui_kit::App) -> Vec<MenuEntry> {
        let Some(node) = self.model.node(id) else { return Vec::new() };
        let config = node.connection_id.as_deref().and_then(|connection_id| self.config(connection_id));
        let selection: Vec<TreeNode> = self.selected_nodes().into_iter().cloned().collect();
        let layout = self.current_layout();
        let shortcuts = shortcut_labels(cx);
        menu_for(&MenuContext {
            node,
            config,
            state: &self.state,
            layout: &layout,
            selection: &selection,
            pinned: self.is_pinned(node),
            shortcuts: &shortcuts,
            // `treeClipboard.kind === "saved-sql-copy"` (R9: the slot holds a saved SQL or a table copy).
            clipboard: matches!(&self.tree_clipboard, Some(TreeClipboard::SavedSql(ids)) if !ids.is_empty()),
            table_paste: self.table_paste_menu(node, cx),
        })
    }

    /// A right click on row `id` (`onTreeItemContextMenu`): the row becomes the selection unless it
    /// is part of it, then the menu opens at `position`. A node with no entries opens nothing.
    pub fn open_context_menu(
        &mut self,
        id: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.node(id).is_none() {
            return;
        }
        if self.state.selection.iter().any(|selected| selected == id) {
            self.state.selected = Some(id.to_string());
        } else {
            self.select_from_keyboard(id, cx);
        }
        window.focus(&self.focus, cx);
        let items = entries_to_items(self.menu_entries(id, cx), cx);
        self.menu.target = Some(id.to_string());
        let menu = self.menu.menu.clone();
        menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
        cx.notify();
    }

    /// The row the open menu belongs to.
    pub fn menu_target(&self) -> Option<&str> {
        self.menu.target.as_deref()
    }

    /// The menu entity (tests drive it).
    pub fn context_menu(&self) -> Entity<ContextMenu<MenuAction>> {
        self.menu.menu.clone()
    }

    fn selected_refs(&self) -> Vec<&TreeNode> {
        self.selected_nodes()
    }

    /// The connection rows an action acts on (`selectedConnectionActionTargets`).
    fn connection_targets(&self, node: &TreeNode) -> Vec<TreeNode> {
        connection_action_targets(node, &self.selected_refs()).into_iter().cloned().collect()
    }

    fn short_toast(&self, key: &str, args: &[(&str, &str)], cx: &mut Context<Self>) {
        Toast::show(t_args(cx, key, args), Duration::from_millis(SHORT_TOAST_MS), cx);
    }

    fn failure_toast(&self, message: &str, cx: &mut Context<Self>) {
        let text = t_args(cx, "connection.saveFailed", &[("message", message)]);
        Toast::show(text, Duration::from_millis(FAILURE_TOAST_MS), cx);
    }

    /// `disconnectConnectionIds` (useSidebarConnectionMutationRuntime.ts:236-250).
    fn disconnect_all(&mut self, connection_ids: Vec<String>, cx: &mut Context<Self>) {
        if connection_ids.is_empty() {
            return;
        }
        for id in &connection_ids {
            self.disconnect(id, cx);
        }
        if connection_ids.len() > 1 {
            self.short_toast("connection.disconnectedSelected", &[("count", &connection_ids.len().to_string())], cx);
        } else {
            self.short_toast("connection.disconnected", &[], cx);
        }
    }

    /// An entry was activated (the menu is closed). The match lists every action; those of later
    /// plans do nothing.
    pub(super) fn menu_activated(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.menu.target.clone() else { return };
        let Some(node) = self.model.node(&id).cloned() else { return };
        let connection_id = node.connection_id.clone().unwrap_or_else(|| node.id.clone());
        match action {
            MenuAction::None => {}
            MenuAction::Unbuilt(tag) => {
                if std::env::var_os("DBX_GPUI_DEBUG").is_some() {
                    eprintln!("DBX_GPUI sidebar menu entry without a target yet: {tag}");
                }
            }
            // P5.2 Task 3: Set Database Alias, Flush DB and Instance Info; the workspace runs them.
            MenuAction::Redis(action) => cx.emit(SidebarEvent::RedisMenu { action, node: node.clone() }),
            // P5.5 Task 2: View Data on a `mongo-collection` row.
            MenuAction::Document(DocumentMenuAction::ViewData) => {
                cx.emit(SidebarEvent::OpenDocument { node: node.clone() })
            }
            // P3.2 (R1): the workspace runs it, with the rows selected when the menu opened.
            MenuAction::Object(action) => {
                let selection = self.selected_nodes().into_iter().cloned().collect();
                cx.emit(SidebarEvent::ObjectAction { action, node: node.clone(), selection });
            }
            // STR:60-66: `connectionStore.sqlFileSource = { connectionId, database: database ?? "" }`.
            MenuAction::RunSqlFile => {
                if let Some(connection_id) = node.connection_id.clone().filter(|id| !id.is_empty()) {
                    let database = node.database.clone().unwrap_or_default();
                    cx.emit(SidebarEvent::RunSqlFile { connection_id, database });
                }
            }
            // STR:108-125 (P3.8 Task 7): the workspace opens the dialog on the prefill.
            MenuAction::ExportDatabase => {
                let selection = self.selected_tree_nodes();
                if let Some(prefill) = database_export_prefill(&node, &selection) {
                    cx.emit(SidebarEvent::ExportDatabase { prefill });
                }
            }
            MenuAction::ExportAllDatabases => {
                if let Some(prefill) = all_databases_export_prefill(&node) {
                    cx.emit(SidebarEvent::ExportDatabase { prefill });
                }
            }
            // STR:130-139 (P3.9 Task 4): a connection and a database are required; the table name
            // only comes from a `table` row.
            MenuAction::OpenTableImport => {
                if let Some(prefill) = table_import_prefill(&node) {
                    cx.emit(SidebarEvent::OpenTableImport(prefill));
                }
            }
            // STR:21-28: the row's connection, database and catalog; no schema.
            MenuAction::OpenDataTransfer => {
                if let Some(prefill) = data_transfer_prefill(&node) {
                    cx.emit(SidebarEvent::OpenDataTransfer(prefill));
                }
            }
            // RH:4447-4456 / RH:1266-1283: the copied tables and the target context; the clipboard stays.
            // The row's action is `openPasteTableDialog` (RH:6346): the transfer predicate is read again at
            // click time (RH:4453), and a row that no longer qualifies takes the paste path and its toast.
            MenuAction::TransferTreeClipboard => {
                let prefill = self
                    .table_paste_menu(&node, cx)
                    .can_transfer
                    .then(|| self.transfer_prefill_from_clipboard(&node, cx))
                    .flatten();
                match prefill {
                    Some(prefill) => cx.emit(SidebarEvent::OpenDataTransfer(prefill)),
                    None => {
                        let selection = self.selected_nodes().into_iter().cloned().collect();
                        cx.emit(SidebarEvent::ObjectAction {
                            action: ObjectAction::PasteTable,
                            node: node.clone(),
                            selection,
                        });
                    }
                }
            }
            // `openDiagram` (`useSidebarTreeToolRuntime.ts:68-84`): the multi-select is read when the entry runs.
            MenuAction::OpenDiagram => {
                let selection = self.selected_tree_nodes();
                if let Some(prefill) = diagram_prefill(&node, &selection) {
                    cx.emit(SidebarEvent::OpenDiagram { prefill });
                }
            }
            // `openFieldLineage` (`useSidebarTreeToolRuntime.ts:171-184`).
            MenuAction::OpenFieldLineage => {
                if let Some(prefill) = field_lineage_prefill(&node) {
                    cx.emit(SidebarEvent::OpenFieldLineage { prefill });
                }
            }
            MenuAction::ExportData(format) => {
                let targets = self.table_export_targets(&node, cx);
                if !targets.is_empty() {
                    cx.emit(SidebarEvent::ExportTableData { format, targets });
                }
            }
            MenuAction::OpenConnection => self.toggle(&id, cx),
            MenuAction::CancelConnecting => {
                if self.state.connecting.contains(&connection_id) {
                    self.cancel_connecting(&connection_id, cx);
                    self.short_toast("connection.connectCancelled", &[], cx);
                }
            }
            MenuAction::Disconnect => {
                let ids: Vec<String> = self
                    .connection_targets(&node)
                    .iter()
                    .filter_map(|target| target.connection_id.clone())
                    .filter(|connection| self.state.connected.contains(connection))
                    .collect();
                self.disconnect_all(ids, cx);
            }
            MenuAction::DisconnectGroup => {
                let ids = group_connected_connections(&self.current_layout(), &self.state, &node.id);
                self.disconnect_all(ids, cx);
            }
            MenuAction::DisconnectAndForget => {
                self.disconnect(&connection_id, cx);
                let forget = self.backend.forget_session_credential(connection_id);
                cx.spawn(async move |this, cx| {
                    let result = forget.await;
                    let _ = this.update(cx, |this, cx| match result {
                        Ok(()) => this.short_toast("connection.passwordForgotten", &[], cx),
                        Err(message) => this.failure_toast(&message, cx),
                    });
                })
                .detach();
            }
            // `copyName` (RH:2182) leaves the tree clipboard alone; Copy Table (`copySelectedNames`) fills it.
            MenuAction::CopyName => self.copy_selection(false, cx),
            MenuAction::CopySelection => self.copy_selection(true, cx),
            MenuAction::CopyDisplayPath => {
                let connection_name = self.config(&connection_id).map(|config| config.name.clone()).unwrap_or_default();
                if let Some(path) = copy_display_path(&node, &connection_name) {
                    cx.write_to_clipboard(ClipboardItem::new_string(path));
                    self.short_toast("connection.copied", &[], cx);
                }
            }
            MenuAction::Refresh => self.refresh_selected(&id, cx),
            MenuAction::EditConnection => cx.emit(SidebarEvent::EditConnection { connection_id }),
            MenuAction::DuplicateConnection => {
                let ids = self.connection_target_ids(&node);
                if !ids.is_empty() {
                    cx.emit(SidebarEvent::DuplicateConnections { connection_ids: ids });
                }
            }
            MenuAction::DeleteConnection => {
                let ids = self.connection_target_ids(&node);
                if !ids.is_empty() {
                    cx.emit(SidebarEvent::DeleteConnections { connection_ids: ids });
                }
            }
            MenuAction::MoveToGroup(group) => {
                let ids = self.connection_target_ids(&node);
                self.move_to_group(ids, group, cx);
            }
            MenuAction::MoveToNewGroup => {
                let ids = self.connection_target_ids(&node);
                self.open_new_group_dialog(ids, false, window, cx);
            }
            MenuAction::NewConnectionInGroup => {
                cx.emit(SidebarEvent::NewConnection { group_id: Some(node.id.clone()) })
            }
            MenuAction::NewSubgroup => {
                self.create_group(Some(node.id.clone()), window, cx);
            }
            MenuAction::RenameGroup => {
                self.start_rename(&id, window, cx);
            }
            MenuAction::DeleteGroup => {
                // `selectedConnectionGroupDeleteTargets` (sidebarConnectionSelection.ts:32-39).
                let selected = self.selected_refs();
                let all_groups = selected.len() > 1
                    && selected.iter().any(|target| target.id == node.id)
                    && selected.iter().all(|target| target.node_type == NodeType::ConnectionGroup);
                let ids: Vec<String> = if all_groups {
                    selected.iter().map(|target| target.id.clone()).collect()
                } else {
                    vec![node.id.clone()]
                };
                cx.emit(SidebarEvent::DeleteGroups { group_ids: ids });
            }
            MenuAction::TogglePin => self.toggle_pin(&id, cx),
            MenuAction::CloseDatabaseConnection => self.close_database_connection(&node, cx),
            MenuAction::SetDefaultDatabase => self.set_default(&node, DefaultEdit::Database(node.database.clone()), cx),
            MenuAction::ClearDefaultDatabase => self.set_default(&node, DefaultEdit::Database(None), cx),
            MenuAction::SetDefaultSchema => self.set_default(&node, DefaultEdit::Schema(node.schema.clone()), cx),
            MenuAction::ClearDefaultSchema => self.set_default(&node, DefaultEdit::Schema(None), cx),
            MenuAction::ExpandAll => self.expand_all(&id, cx),
            // Queries files (P2.7 Task 9).
            MenuAction::SavedSqlOpen => cx.emit(SidebarEvent::OpenSavedSql { node: node.clone() }),
            MenuAction::SavedSqlCopy => {
                self.copy_saved_sql(cx);
            }
            MenuAction::SavedSqlPaste => {
                self.paste_saved_sql(cx);
            }
            MenuAction::SavedSqlRename => cx.emit(SidebarEvent::RenameRequested { node_id: node.id.clone() }),
            // RH:1584-1595: the workspace loads the SQL and runs the save panel.
            MenuAction::SavedSqlExport => {
                if let Some(file_id) = crate::saved_sql::rules::node_saved_sql_id(&node).map(str::to_string) {
                    cx.emit(SidebarEvent::ExportSavedSql { file_id });
                }
            }
            MenuAction::SavedSqlDelete => {
                self.request_delete_saved_sql(&node.id, cx);
            }
            // The workspace owns the tabs: it connects, then opens the query (RH:1809 `newQuery`).
            MenuAction::NewQuery => cx.emit(SidebarEvent::NewQuery { node: node.clone() }),
            // The workspace owns the data tabs (RH:1801 / 1805, P2.6).
            MenuAction::ViewData => {
                cx.emit(SidebarEvent::OpenData { node: node.clone(), new_tab: false, preview: false })
            }
            MenuAction::ViewDataInNewTab => {
                cx.emit(SidebarEvent::OpenData { node: node.clone(), new_tab: true, preview: false })
            }
            // P2.8 Task 10b.
            MenuAction::CopyConnectionInfo { format, database } => {
                self.copy_connection_info(&connection_id, format, database, window, cx)
            }
            MenuAction::RevealDatabaseFile => self.reveal_database_file(&connection_id, cx),
            MenuAction::CopyFinalProxyPort => self.copy_final_proxy_port(&connection_id, cx),
            MenuAction::VisibleSchemas => {
                self.open_visible_schemas_dialog(&id, window, cx);
            }
            MenuAction::VisibleObjects => {
                self.open_visible_objects_dialog(&connection_id, window, cx);
            }
            MenuAction::TableNameFilters => {
                self.open_table_name_filter_dialog(&id, window, cx);
            }
            MenuAction::GenerateSql(kind) => {
                let targets = self.template_targets(&node, kind);
                if !targets.is_empty() {
                    cx.emit(SidebarEvent::GenerateSql { kind, active: node.clone(), targets });
                }
            }
        }
    }

    /// `currentTableExportTargets` (STE:381-387): the data export targets of `node` among the
    /// selected rows, frozen with the export settings of this moment, with their file names settled.
    pub(crate) fn table_export_targets(&self, node: &TreeNode, cx: &gpui_kit::App) -> Vec<TableExportTarget> {
        let selection = self.selected_tree_nodes();
        let settings = ExportSettings::current(cx);
        let mut targets: Vec<TableExportTarget> = table_data_export_targets(node, &selection)
            .iter()
            .filter_map(|target| {
                let config = target.connection_id.as_deref().and_then(|id| self.config(id))?;
                table_export_target(target, config, &settings)
            })
            .collect();
        apply_file_base_names(&mut targets);
        targets
    }

    /// `revealDatabaseFile` (useSidebarConnectionMutationRuntime.ts:170-178): the SQLite / DuckDB /
    /// Access file shows in the platform file manager (`cx.reveal_path`; GPUI reports no failure,
    /// so Vue's `translateBackendError` toast has no counterpart). A missing file reveals nothing.
    fn reveal_database_file(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        let Some(config) = self.config(connection_id) else { return };
        let Some(path) = crate::sidebar::menus::connection_file_path(config) else { return };
        cx.reveal_path(std::path::Path::new(&path));
    }

    fn connection_target_ids(&self, node: &TreeNode) -> Vec<String> {
        self.connection_targets(node).iter().filter_map(|target| target.connection_id.clone()).collect()
    }

    /// `closeDatabaseConnection` (CS:4068-4106) for a database row: the pool closes, the row
    /// collapses and forgets its children, a toast says so.
    fn close_database_connection(&mut self, node: &TreeNode, cx: &mut Context<Self>) {
        let (Some(connection_id), Some(database)) = (node.connection_id.clone(), node.database.clone()) else { return };
        // `cancelObjectDdlLoadsForDatabase` + `cancelObjectMetadataLoadsForDatabase` (CS:4070-4071),
        // before the pool closes.
        crate::ddl::cancel_object_metadata_for_database(&connection_id, &database, cx);
        let close = self.backend.close_database_connection(connection_id, database);
        let (id, label) = (node.id.clone(), node.label.clone());
        cx.spawn(async move |this, cx| {
            let result = close.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.forget_database_rows(&id, cx);
                    this.short_toast("connection.databaseConnectionClosed", &[("name", &label)], cx);
                }
                Err(message) => this.failure_toast(&message, cx),
            });
        })
        .detach();
    }

    /// `node.isExpanded = false; node.children = []; clearLoadedChildrenCache(node.id)` of
    /// `closeDatabaseConnection` (CS:4091-4095), with the row's loads stopped (CS:4070-4071).
    pub(super) fn forget_database_rows(&mut self, id: &str, cx: &mut Context<Self>) {
        self.cancel_load(id);
        self.forget_below(id, &HashSet::new());
        self.collapse_node(id);
        self.model.set_children(id, Vec::new());
        self.state.loaded.remove(id);
        self.changed(cx);
    }

    /// `connectionStore.setRedisDatabaseAlias` (`CS:3614-3641`) over the tree's backend; the Redis alias
    /// dialog saves through it (P5.2 Task 3).
    pub fn set_redis_database_alias(
        &self,
        connection_id: String,
        db: u32,
        alias: Option<String>,
    ) -> futures::future::BoxFuture<'static, Result<crate::redis::alias::Aliases, String>> {
        self.backend.set_redis_database_alias(connection_id, db, alias)
    }

    /// `setDefaultDatabase` / `clearDefaultDatabase` / `setDefaultSchema` / `clearDefaultSchema`:
    /// the saved connection changes; the badge follows at once, and a runtime-relevant change
    /// (the default database) drops the loaded rows and reloads an open connection.
    fn set_default(&mut self, node: &TreeNode, edit: DefaultEdit, cx: &mut Context<Self>) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let save = self.backend.set_connection_default(connection_id.clone(), edit.clone());
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(outcome) if outcome.changed => {
                    if let Some(config) = this.configs.iter_mut().find(|config| config.id == connection_id) {
                        match &edit {
                            DefaultEdit::Database(database) => config.database = database.clone(),
                            DefaultEdit::Schema(schema) => {
                                config.default_schema =
                                    schema.as_deref().map(|s| crate::connections::js::trim(s).to_string())
                            }
                        }
                    }
                    cx.emit(SidebarEvent::ConnectionsChanged);
                    if outcome.fingerprint_changed {
                        // `clearLoadedChildrenCache` + `reloadConnectionDatabaseChildren` when open.
                        if this.state.expanded.contains(&connection_id) {
                            this.refresh_node(&connection_id, cx);
                        } else {
                            this.forget_below(&connection_id, &HashSet::new());
                            this.state.loaded.remove(&connection_id);
                        }
                    }
                    this.changed(cx);
                }
                Ok(_) => {}
                Err(message) => this.failure_toast(&message, cx),
            });
        })
        .detach();
    }

    /// "Expand All" of an object folder (`loadAllObjectGroupChildren`, CS:6186-6228): a folder that
    /// is not loaded yet loads its first page (forced), then every remaining page follows and the
    /// folder opens.
    pub fn expand_all(&mut self, folder_id: &str, cx: &mut Context<Self>) {
        let Some(folder) = self.model.node(folder_id) else { return };
        if folder.connection_id.is_none() || folder.database.is_none() || !is_group_label_or_dolt(&folder.node_type) {
            return;
        }
        if crate::sidebar::children::object_kinds_for_group(&folder.node_type).is_none()
            || self.state.loading.contains(folder_id)
        {
            return;
        }
        if !self.state.loaded.contains(folder_id) {
            self.menu.expand_all_pending.insert(folder_id.to_string());
            self.load_node(folder_id, true, LoadMode::Force, Restore::None, cx);
            return;
        }
        self.state.expanded.insert(folder_id.to_string());
        self.load_all_pages(folder_id, cx);
    }

    /// After a folder's first page arrived: the pages that "Expand All" was waiting for.
    pub(super) fn expand_all_continue(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.menu.expand_all_pending.remove(id) {
            self.state.expanded.insert(id.to_string());
            self.load_all_pages(id, cx);
        }
    }
}

/// Folders `canLoadAllObjectGroup` accepts (RH:6335): the object folders with paged rows.
fn is_group_label_or_dolt(node_type: &NodeType) -> bool {
    is_group_label(node_type) || node_type.as_str() == "group-dolt-system-tables"
}

/// `openTableImport` (`STR:130-139`): `{ connectionId, database, schema, tableName }`, `None` without a
/// connection or a database. The table name is the label of a `table` row only.
pub fn table_import_prefill(node: &TreeNode) -> Option<crate::table_import::model::TableImportPrefill> {
    let connection_id = node.connection_id.clone().filter(|id| !id.is_empty())?;
    let database = node.database.clone().filter(|database| !database.is_empty())?;
    Some(crate::table_import::model::TableImportPrefill {
        connection_id,
        database,
        schema: node.schema.clone(),
        table: (node.node_type == NodeType::Table).then(|| node.label.clone()),
    })
}

/// `openTransfer` (`STR:21-28`): `{ connectionId, database: database ?? "", catalog }`, `None` without a
/// connection. No schema and no tables, so the dialog opens on the row's database.
pub fn data_transfer_prefill(node: &TreeNode) -> Option<crate::data_transfer::dialog::TransferPrefill> {
    let connection_id = node.connection_id.clone().filter(|id| !id.is_empty())?;
    Some(crate::data_transfer::dialog::TransferPrefill {
        connection_id: Some(connection_id),
        database: node.database.clone().filter(|database| !database.is_empty()),
        catalog: node.catalog.clone().filter(|catalog| !catalog.is_empty()),
        ..Default::default()
    })
}

/// `openDiagram` (`useSidebarTreeToolRuntime.ts:68-84`): needs a connection and a database. The focus tables
/// are the same-schema structure targets of type `table`; with more than one they are all the focus
/// (`table_names`, the first is `table_name`), else `table_name` is the label of a `table` row only.
pub fn diagram_prefill(node: &TreeNode, selection: &[TreeNode]) -> Option<crate::diagram::dialog::DiagramPrefill> {
    let connection_id = node.connection_id.clone().filter(|id| !id.is_empty())?;
    let database = node.database.clone().filter(|database| !database.is_empty())?;
    let tables: Vec<String> = crate::sidebar::export_targets::same_schema_structure_targets(node, selection)
        .into_iter()
        .filter(|target| target.node_type == NodeType::Table)
        .map(|target| target.label)
        .collect();
    let table_names = if tables.len() > 1 { tables } else { Vec::new() };
    let table_name = match table_names.first() {
        Some(first) => Some(first.clone()),
        None => (node.node_type == NodeType::Table).then(|| node.label.clone()),
    };
    Some(crate::diagram::dialog::DiagramPrefill {
        connection_id,
        database,
        schema: node.schema.clone(),
        table_name,
        table_names,
    })
}

/// `openFieldLineage` (`useSidebarTreeToolRuntime.ts:171-184`): a `column` row with a connection, a database
/// and a table name; the column is `meta.name`, else the label.
pub fn field_lineage_prefill(node: &TreeNode) -> Option<crate::diagram::lineage_dialog::LineagePrefill> {
    if node.node_type != NodeType::Column {
        return None;
    }
    let column_name = node
        .meta
        .as_ref()
        .and_then(|meta| meta.get("name"))
        .and_then(|name| name.as_str().map(str::to_string))
        .unwrap_or_else(|| node.label.clone());
    let connection_id = node.connection_id.clone().filter(|id| !id.is_empty())?;
    let database = node.database.clone().filter(|database| !database.is_empty())?;
    let table_name = node.table_name.clone().filter(|name| !name.is_empty())?;
    if column_name.is_empty() {
        return None;
    }
    Some(crate::diagram::lineage_dialog::LineagePrefill {
        connection_id,
        database,
        schema: node.schema.clone(),
        table_name,
        column_name,
    })
}

#[cfg(test)]
mod import_prefill_tests {
    use super::*;

    fn node(node_type: NodeType, label: &str) -> TreeNode {
        let mut node = TreeNode::new("c1:db:s:x", label, node_type);
        node.connection_id = Some("c1".into());
        node.database = Some("db".into());
        node.schema = Some("s".into());
        node
    }

    /// `openTableImport` (`STR:130-139`): the table name only for a `table` row.
    #[test]
    fn table_row_prefills_table_name() {
        let prefill = table_import_prefill(&node(NodeType::Table, "users")).expect("prefill");
        assert_eq!(prefill.table.as_deref(), Some("users"));
        assert_eq!(prefill.schema.as_deref(), Some("s"));
        assert_eq!((prefill.connection_id.as_str(), prefill.database.as_str()), ("c1", "db"));
        let schema = table_import_prefill(&node(NodeType::Schema, "s")).expect("prefill");
        assert_eq!(schema.table, None, "a schema row prefills no table");
    }

    #[test]
    fn missing_connection_or_database_opens_nothing() {
        let mut row = node(NodeType::Table, "users");
        row.database = None;
        assert_eq!(table_import_prefill(&row), None);
        let mut row = node(NodeType::Table, "users");
        row.connection_id = None;
        assert_eq!(table_import_prefill(&row), None);
    }
}
