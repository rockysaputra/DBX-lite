//! `SidebarTree`: the connection tree entity (`ConnectionTree.vue` template :2497-2712).
//!
//! It owns the model and the per-row state, runs connect / disconnect / lazy child loads through
//! a [`SidebarBackend`], and draws the visible rows with a fixed-height `uniform_list`, so a
//! 10,000-row folder paints only the rows in view. Database and schema rows stick to the top
//! while their children scroll (the virtual-mode overlay, CT:2621-2630).

use crate::workspace::metrics::{ds, rem_scale};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::v_flex;
use gpui_kit::{
    canvas, div, prelude::*, relative, uniform_list, AnyElement, App, Bounds, ClickEvent, Context, Entity,
    EventEmitter, FocusHandle, Focusable, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Subscription, Task,
    UniformListScrollHandle, Window,
};
use serde_json::Value;

use super::backend::{LoadMode, NoBackend, ServicesBackend, SidebarBackend, SwrLoad};
use super::row::{row_height, RowEnv};
use super::ViewSettings;
use crate::connection_dialog::footer::CONNECTION_ATTEMPT_CANCELLED_MESSAGE;
use crate::connection_dialog::password_prompt::PasswordPromptQueue;
use crate::connections::connect_flow::PasswordPrompter;
use crate::data_transfer::dialog::TransferPrefill;
use crate::i18n::backend_errors::translate_backend_error;
use crate::i18n::{t, t_args};
use crate::objects::clipboard::{
    table_clipboard_matches_target, table_clipboard_menu_state, table_clipboard_source_context, ClipboardContext,
    TableClipboardEntry,
};
use crate::objects::sidebar::ObjectAction;
use crate::services::Services;
use crate::sidebar::children::object_tree_node_schema;
use crate::sidebar::layout::{build_root_nodes, SidebarLayout};
use crate::sidebar::menus::{GenerateSql, TablePasteMenu};
use crate::sidebar::model::{FlatRow, TreeModel, TreeState};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::tables::supports_data_transfer;
use crate::theme::DbxTheme;
use crate::workspace::title_bar::Toast;

/// `connection.connectFailed` is shown for 5000 ms (App.vue / connection store toasts).
const FAILURE_TOAST_MS: u64 = 5_000;

/// What the tree asks its host to do. The host (the workspace) wires each one in its own phase.
#[derive(Clone, Debug)]
pub enum SidebarEvent {
    /// Open a table's data (P2.6). `preview` is the single-click (`scheduleOpenData`) flavour;
    /// a double click and the new-tab click open at once.
    OpenData { node: TreeNode, new_tab: bool, preview: bool },
    /// Open the object browser on a database, schema, folder or event row (P3).
    OpenObjectBrowser { node: TreeNode },
    /// Open an extension's details (P3).
    OpenExtensionDetails { node: TreeNode },
    /// Open a saved SQL file (P2.7 Task 9).
    OpenSavedSql { node: TreeNode },
    /// "Paste SQL" on a database, Queries or Queries-file row (`copyFilesToDatabase`).
    PasteSavedSql { file_ids: Vec<String>, target: crate::saved_sql::rules::SavedSqlTarget },
    /// The inline rename of a Queries file finished (`renameFile`).
    RenameSavedSql { file_id: String, name: String },
    /// Delete a Queries file (the menu, the Delete key): the host asks first.
    DeleteSavedSql { file_id: String, name: String },
    /// Edit a saved connection (Mod+E, `connectionStore.startEditing`).
    EditConnection { connection_id: String },
    /// Delete saved connections (the Delete key): the host opens the confirm.
    DeleteConnections { connection_ids: Vec<String> },
    /// Delete connection groups (the Delete key; Task 8).
    DeleteGroups { group_ids: Vec<String> },
    /// F2 on a connection or a group: start the inline rename (Task 8).
    RenameRequested { node_id: String },
    /// "New Query" on a row (`newQuery`, RH:1809): the host connects, then opens a query tab scoped to
    /// the row (a table, view or materialized view opens its SELECT template).
    NewQuery { node: TreeNode },
    /// "Generate SQL" > SELECT / INSERT / UPDATE / DELETE (RH:1992-2083). `active` is the row the menu
    /// opened on; `targets` are the rows the template covers (`selectedDdlTargets`, filtered by the
    /// kind): several give one tab.
    GenerateSql { kind: GenerateSql, active: TreeNode, targets: Vec<TreeNode> },
    /// Open an object's source (P3).
    OpenSource { node: TreeNode },
    /// Open the database browser (P3).
    OpenDatabaseBrowser { connection_id: String },
    /// Duplicate saved connections (the context menu; `duplicateConnection`).
    DuplicateConnections { connection_ids: Vec<String> },
    /// The "New Connection" entry of a group menu (`startCreatingConnectionInGroup`): the dialog
    /// opens and a Save places the connection in `group_id`.
    NewConnection { group_id: Option<String> },
    /// The layout or the saved configs changed; the workspace reloads.
    ConnectionsChanged,
    /// The layout (groups, order, collapsed flags) was edited and saved; the host refreshes what
    /// reads it. The saved connections did not change, so nothing is reloaded.
    LayoutChanged { layout: Value },
    /// A table, object, database or schema action (a menu row, F2, Delete; P3.2 ruling R1): the
    /// workspace runs it. `node` is the row it was asked on; `selection` the selected rows in
    /// visible order.
    ObjectAction { action: ObjectAction, node: TreeNode, selection: Vec<TreeNode> },
    /// "Execute SQL File" on a connection, database or schema row (`openSqlFileExecution`,
    /// STR:60-66): the dialog opens on the row's connection and database (`""` for none). P3.8.
    RunSqlFile { connection_id: String, database: String },
    /// "Export SQL" on a Queries file (`exportSavedSqlFile`, RH:1584-1595): the workspace loads the
    /// SQL, asks for the path and writes it. P3.8.
    ExportSavedSql { file_id: String },
    /// "Export Database" / "Export All Databases" (`openDatabaseExport`, `openAllDatabasesExport`,
    /// STR:108-125): the Export Database dialog opens with the prefill. P3.8 Task 7.
    ExportDatabase { prefill: crate::database_export::model::DatabaseExportPrefill },
    /// "Import Data" (`openTableImport`, STR:130-139): the import wizard opens on the prefill. P3.9 Task 4.
    OpenTableImport(crate::table_import::model::TableImportPrefill),
    /// "Data Transfer" on a database, schema or mongo-db row (`openTransfer`, STR:21-28), and Paste Table
    /// over a cross-context table copy (`openTransferFromTreeClipboard`, RH:1266-1283): the Data
    /// Transfer dialog opens on the prefill (`DS:126-141`). P3.9 Task 8.
    OpenDataTransfer(crate::data_transfer::dialog::TransferPrefill),
    /// "Export Data" > a format (`exportData`, `exportDataXlsx`): the targets are frozen when the
    /// entry is clicked, with the export settings of that moment (STE:355-387). P3.8 Task 7.
    ExportTableData {
        format: crate::sidebar::export_targets::ExportDataFormat,
        targets: Vec<crate::sidebar::export_targets::TableExportTarget>,
    },
    /// "View Diagram" (`openDiagram`, `useSidebarTreeToolRuntime.ts:68-84`): the ER diagram dialog opens on
    /// the prefill (`diagramSource`, `useDialogSources.ts:213-222`). P4.5 Task 5.
    OpenDiagram { prefill: crate::diagram::dialog::DiagramPrefill },
    /// "Field Lineage" on a column row (`openFieldLineage`, `useSidebarTreeToolRuntime.ts:171-184`): the
    /// lineage dialog opens on the prefill (`fieldLineageSource`). P4.5 Task 5.
    OpenFieldLineage { prefill: crate::diagram::lineage_dialog::LineagePrefill },
    /// Set Database Alias, Flush DB (a `redis-db` row) or Instance Info (a Redis connection row): the
    /// workspace runs it (P5.2 Task 3).
    RedisMenu { action: crate::sidebar::menus::RedisMenuAction, node: TreeNode },
    /// A click on a `redis-db` row (`RH:930-935`): the workspace opens its `redis` tab. The row never
    /// expands (P5.2 Task 3).
    OpenRedisDb { node: TreeNode },
    /// A `mongo-collection` row opened by a click, a double click, Enter or View Data (`openMongoTreeData`,
    /// `RH:1515-1553`): the workspace opens (or focuses) its `mongo` tab. The row never toggles (P5.5 Task 2).
    OpenDocument { node: TreeNode },
}

/// What a flat row is, for the sticky header (ConnectionTree.vue:488-490, 1004-1006).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowKind {
    /// `connection` and `connection-group` reset the sticky containers.
    Boundary,
    /// `database`, `redis-db`, `mq-tenant`, `nacos-namespace`, `consul-root`, `mongo-db`.
    Database,
    Schema,
    Other,
}

fn row_kind(node_type: &NodeType) -> RowKind {
    match node_type.as_str() {
        "connection" | "connection-group" => RowKind::Boundary,
        "database" | "redis-db" | "mq-tenant" | "nacos-namespace" | "consul-root" | "mongo-db" => RowKind::Database,
        "schema" => RowKind::Schema,
        _ => RowKind::Other,
    }
}

pub struct SidebarTree {
    pub(super) model: TreeModel,
    pub(super) state: TreeState,
    /// The visible rows (`flattenTree`), refreshed after every mutation.
    pub(super) rows: Vec<FlatRow>,
    kinds: Vec<RowKind>,
    pub(super) configs: Vec<ConnectionConfig>,
    /// The saved layout JSON as loaded, kept so the next save writes back what it read.
    pub(super) layout: Option<Value>,
    pub(super) pinned: Vec<String>,
    pub(super) pinned_set: HashSet<String>,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) focus: FocusHandle,
    pub(super) backend: Rc<dyn SidebarBackend>,
    /// Connect attempt counter per connection; a result from an older attempt is dropped.
    attempts: HashMap<String, u64>,
    /// Load generation per node (`beginTreeNodeLoad`); a stale or collapsed load is dropped.
    load_generation: HashMap<String, u64>,
    next_generation: u64,
    /// `connectionStore.activeConnectionId`.
    pub(super) active_connection: Option<String>,
    /// The locate highlight (`highlightedNodeId`).
    pub(super) highlighted: Option<String>,
    /// Whether each painted label overflowed its box in the last frame (drives the tooltip).
    pub(super) overflow: Rc<RefCell<HashMap<String, bool>>>,
    /// `connectionStore.connectionMultiSelectActive`.
    pub(super) multi_select_active: bool,
    /// `pointerInsideTree` (CT:111): type-to-search only reacts while the pointer is over the tree.
    pub(super) pointer_inside: bool,
    /// The query typed onto the tree (`searchQuery` before the search bar of Task 7 exists).
    pub(super) type_search: String,
    /// Connections being connected for the welcome quick start: they do not open their row.
    pub(super) quiet_connects: HashSet<String>,
    /// Drag reordering (`useDragSort` state).
    pub(super) drag: super::drag::DragState,
    /// The list area as last painted (drag hit-testing and auto-scroll).
    pub(super) list_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// `props.reorderDisabled`: the root list is filtered (Task 7 sets it).
    pub(super) reorder_disabled: bool,
    /// The row being renamed inline and the one input every rename uses.
    pub(super) renaming: Option<super::rename::Renaming>,
    pub(super) rename_input: Entity<gpui_kit::component::input::InputState>,
    /// A layout edit is waiting to be saved (or being saved); a reload keeps the tree's layout.
    pub(super) layout_dirty: bool,
    /// Bumped per edit: the debounced save of an older edit does nothing.
    pub(super) layout_generation: u64,
    /// Pin list saves in flight; a reload meanwhile keeps the tree's pins.
    pub(super) pins_in_flight: usize,
    /// The order a loaded list came in, so unpinning puts a row back where the backend put it.
    pub(super) natural_order: HashMap<String, Vec<String>>,
    /// The header's "Move to Group" menu is open, and where its button is.
    pub(super) move_menu_open: bool,
    pub(super) move_menu_anchor: Rc<Cell<Bounds<Pixels>>>,
    /// The search row, its filters and the filtered display tree (Task 7).
    pub(super) search: super::search_row::SearchState,
    /// The context menu (`menu_actions`).
    pub(super) menu: super::menu_actions::MenuState,
    /// The per-folder table search rows (`sidebarTableSearchEnabled`).
    pub(super) table_search: super::table_search::TableSearchState,
    /// The saved SQL rows under every Queries row.
    pub(super) saved_sql: super::saved_sql::SavedSqlRows,
    /// The one tree clipboard (`connectionStore.treeClipboard`, ruling R9): a saved SQL copy or a
    /// table copy, each replacing the other.
    pub(super) tree_clipboard: Option<TreeClipboard>,
    /// The last table copy's generation (`clear_table_clipboard_if`).
    clipboard_generation: u64,
    /// Settings Apply refreshes run so far: (whole tree, object pagination).
    settings_refreshes: (usize, usize),
    _subscriptions: Vec<Subscription>,
}

/// What the tree's one clipboard holds (`connectionStore.treeClipboard`, ruling R9). Each copy is a new
/// value, so a paste can tell whether the clipboard it started with is still there (`RH:4434`): a table
/// copy carries a generation that every copy bumps.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeClipboard {
    /// `kind: "saved-sql-copy"`: the copied file ids.
    SavedSql(Vec<String>),
    /// `kind: "table-copy"`.
    Tables { generation: u64, entries: Vec<TableClipboardEntry> },
}

/// What a failed load does to its row.
#[derive(Clone, Copy)]
pub(super) enum LoadFailure {
    /// An expand (RH:1032-1040): the row collapses and `connectFailed` shows.
    Toast,
    /// A follow-up refresh (`refreshTreeNode`'s catch, CS:6869-6883): the rows, the expansion and the
    /// `loaded` mark stay as they were, nothing shows, and the task resolves with the error.
    Restore { was_loaded: bool },
}

/// Which rows below a reloaded row open again (`restoreExpandedChildren`).
#[derive(Clone)]
pub(super) enum Restore {
    None,
    /// The rows open when the reload started.
    Ids(Rc<HashSet<String>>),
    /// The rows open when the result arrives (a background refresh of stored rows).
    Current,
}

impl EventEmitter<SidebarEvent> for SidebarTree {}

impl Focusable for SidebarTree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SidebarTree {
    /// A tree over the app's [`Services`] (connect through the P2.2 flow); without them (partial
    /// test setups) connecting fails.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend: Rc<dyn SidebarBackend> = match cx.try_global::<Services>().cloned() {
            Some(services) => {
                let prompter =
                    PasswordPromptQueue::global(cx).map(|queue| Arc::new(queue) as Arc<dyn PasswordPrompter>);
                Rc::new(ServicesBackend::new(services, prompter))
            }
            None => Rc::new(NoBackend),
        };
        Self::with_backend(backend, window, cx)
    }

    pub fn with_backend(backend: Rc<dyn SidebarBackend>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let (rename_input, rename_subscription) = super::rename::new_rename_input(window, cx);
        let subscriptions = vec![
            cx.on_focus_in(&focus, window, |_, _, cx| cx.notify()),
            cx.on_focus_out(&focus, window, |_, _, _, cx| cx.notify()),
            rename_subscription,
        ];
        let (search, search_subscription) = super::search_row::SearchState::new(window, cx);
        let mut subscriptions = subscriptions;
        subscriptions.push(search_subscription);
        // `updateRedisDbKeyStats` and the alias edits reach the `redis-db` rows through the bus.
        let bus = crate::redis::bus::redis_bus(cx);
        subscriptions.push(
            cx.subscribe(&bus, |tree, _, event: &crate::redis::bus::RedisBusEvent, cx| tree.on_redis_event(event, cx)),
        );
        // Settings Apply side effects (`persistSettings`, SD:1610-1614).
        subscriptions.push(cx.observe_global::<crate::settings::draft::AppliedSettings>(|tree, cx| {
            let effects = cx.global::<crate::settings::draft::AppliedSettings>().effects.clone();
            tree.apply_settings_effects(&effects, cx);
        }));
        SidebarTree {
            model: TreeModel::default(),
            state: TreeState::default(),
            rows: Vec::new(),
            kinds: Vec::new(),
            configs: Vec::new(),
            layout: None,
            pinned: Vec::new(),
            pinned_set: HashSet::new(),
            scroll: UniformListScrollHandle::new(),
            focus,
            backend,
            attempts: HashMap::new(),
            load_generation: HashMap::new(),
            next_generation: 0,
            active_connection: None,
            highlighted: None,
            overflow: Rc::new(RefCell::new(HashMap::new())),
            multi_select_active: false,
            pointer_inside: false,
            type_search: String::new(),
            quiet_connects: HashSet::new(),
            drag: Default::default(),
            list_bounds: Rc::default(),
            reorder_disabled: false,
            renaming: None,
            rename_input,
            layout_dirty: false,
            layout_generation: 0,
            pins_in_flight: 0,
            natural_order: HashMap::new(),
            move_menu_open: false,
            move_menu_anchor: Rc::default(),
            search,
            menu: super::menu_actions::MenuState::new(window, cx),
            table_search: Default::default(),
            saved_sql: Default::default(),
            tree_clipboard: None,
            clipboard_generation: 0,
            settings_refreshes: (0, 0),
            _subscriptions: subscriptions,
        }
    }

    /// Replaces the backend (the workspace wires the Task 3 loader here).
    pub fn set_backend(&mut self, backend: Rc<dyn SidebarBackend>) {
        self.backend = backend;
    }

    pub(super) fn config(&self, connection_id: &str) -> Option<&ConnectionConfig> {
        self.configs.iter().find(|config| config.id == connection_id)
    }

    /// Counts the layout edits made in the tree. A reload that started before an edit holds a
    /// layout older than the tree's own and must not replace it.
    pub fn layout_epoch(&self) -> u64 {
        self.layout_generation
    }

    /// The saved layout as loaded.
    pub fn layout(&self) -> Option<&Value> {
        self.layout.as_ref()
    }

    /// The connected connection ids (`connectionStore.connectedIds`).
    pub fn connected_ids(&self) -> &HashSet<String> {
        &self.state.connected
    }

    /// Marks a connection as open without connecting (test seam for the tab shells that wait on
    /// [`Self::connected_ids`]).
    #[doc(hidden)]
    pub fn mark_connected_for_test(&mut self, connection_id: &str) {
        self.state.connected.insert(connection_id.to_string());
    }

    /// `connectionStore.activeConnectionId`.
    pub fn active_connection(&self) -> Option<&str> {
        self.active_connection.as_deref()
    }

    /// The visible rows (test accessor).
    pub fn flat_rows(&self) -> Vec<FlatRow> {
        self.rows.clone()
    }

    /// The root rows (`connectionStore.treeNodes`): Quick Open indexes the loaded tree from them.
    pub fn roots(&self) -> &[TreeNode] {
        self.model.roots()
    }

    pub fn node(&self, id: &str) -> Option<&TreeNode> {
        self.model.node(id)
    }

    pub fn state(&self) -> &TreeState {
        &self.state
    }

    /// Whether a painted label overflowed its box in the last frame.
    pub fn label_overflowing(&self, id: &str) -> Option<bool> {
        self.overflow.borrow().get(id).copied()
    }

    fn refresh_rows(&mut self) {
        // The Queries rows follow the library (also after a load replaced them).
        self.fill_saved_sql();
        // A search, a type filter or the connected-only filter shows a filtered copy of the model.
        self.recompute_display();
        self.sync_reorder_disabled();
        self.rows = match self.search.display.as_mut() {
            Some(display) => display.model.flat_rows(&display.state).to_vec(),
            None => self.model.flat_rows(&self.state).to_vec(),
        };
        // `insertSidebarTableSearchControls`: not while the tree is being searched (`!isTreeSearchFiltering`).
        if self.table_search.enabled && self.search.display.is_none() {
            let rows = std::mem::take(&mut self.rows);
            self.rows = super::table_search::insert_controls(
                rows,
                |id| self.model.node(id).cloned(),
                |id| self.state.expanded.contains(id),
                &self.table_search,
            );
        }
        // Only the rows in the list can paint, so the overflow flags of the others are dropped.
        let listed: std::collections::HashSet<&str> = self.rows.iter().map(|row| row.id.as_str()).collect();
        self.overflow.borrow_mut().retain(|id, _| listed.contains(id.as_str()));
        self.kinds = self
            .rows
            .iter()
            .map(|row| self.display_node(&row.id).map_or(RowKind::Other, |node| row_kind(&node.node_type)))
            .collect();
    }

    /// A Redis bus event: key stats and alias edits relabel the `redis-db` rows by id (an unknown id
    /// is ignored). A flush is the browsers' and the sidebar mutation's business.
    fn on_redis_event(&mut self, event: &crate::redis::bus::RedisBusEvent, cx: &mut Context<Self>) {
        use crate::redis::bus::{apply_alias, apply_key_stats, RedisBusEvent};
        match event {
            RedisBusEvent::KeyStats { connection_id, db, stats } => {
                let id = crate::redis::sidebar::redis_db_node_id(connection_id, *db);
                self.model.edit_node(&id, |node| apply_key_stats(node, stats));
            }
            RedisBusEvent::AliasChanged { connection_id, aliases } => {
                let ids: Vec<String> = self
                    .model
                    .node(connection_id)
                    .and_then(|node| node.children.as_ref())
                    .map(|children| {
                        children
                            .iter()
                            .filter(|child| child.node_type.as_str() == "redis-db")
                            .map(|child| child.id.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                for id in ids {
                    self.model.edit_node(&id, |node| apply_alias(node, aliases));
                }
                // A later reload of the connection row builds its labels from this config.
                if let Some(config) = self.configs.iter_mut().find(|config| config.id == *connection_id) {
                    config.redis_database_aliases = aliases.clone();
                }
            }
            RedisBusEvent::DbFlushed { .. } => return,
        }
        self.changed(cx);
    }

    pub(super) fn changed(&mut self, cx: &mut Context<Self>) {
        self.table_search.enabled = Self::read_table_search_enabled(cx);
        // `sidebarObjectDisplay`: the loads and the search rows follow it.
        let simple = cx
            .try_global::<crate::settings::editor::EditorSettingsView>()
            .is_some_and(|view| view.sidebar_object_display() == "simple");
        self.table_search.simple = simple;
        self.backend.set_simple_display(simple);
        self.refresh_rows();
        cx.notify();
    }

    /// The saved connections arrived or changed: rebuild the root rows (groups from the layout,
    /// pins first), keeping the children already loaded under each connection and every row's
    /// state. Group expansion follows the layout's `collapsed` flag again (`rebuildTreeNodes`).
    pub fn set_connections(
        &mut self,
        configs: Vec<ConnectionConfig>,
        layout: Option<Value>,
        pinned: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        // An edit of the layout or the pins that is not saved yet is newer than what was loaded.
        let layout = if self.layout_dirty { self.layout.clone() } else { layout };
        let pinned = if self.pins_in_flight > 0 { self.pinned.clone() } else { pinned };

        let ids: HashSet<String> = configs.iter().map(|config| config.id.clone()).collect();
        self.state.connected.retain(|id| ids.contains(id));
        self.state.connecting.retain(|id| ids.contains(id.as_str()));
        self.state.errors.retain(|id, _| ids.contains(id) || self.model.node(id).is_some());

        self.pinned_set = pinned.iter().cloned().collect();
        self.pinned = pinned;
        self.layout = layout;
        self.configs = configs;
        self.rebuild_roots(cx);
        if self.active_connection.as_deref().is_some_and(|id| !ids.contains(id)) {
            self.active_connection = None;
        }
    }

    /// `rebuildTreeNodes` (CS:8412-8446): the root rows from the saved configs, the layout and the
    /// pins, keeping the children already loaded under each connection and every row's state.
    /// A group's expansion follows its `collapsed` flag again.
    pub(super) fn rebuild_roots(&mut self, cx: &mut Context<Self>) {
        fn collect_groups(nodes: &[TreeNode], groups: &mut Vec<String>, loaded: &mut HashMap<String, Vec<TreeNode>>) {
            for node in nodes {
                match node.node_type {
                    NodeType::ConnectionGroup => {
                        groups.push(node.id.clone());
                        collect_groups(node.children.as_deref().unwrap_or_default(), groups, loaded);
                    }
                    NodeType::Connection => {
                        if let Some(children) = node.children.as_ref().filter(|children| !children.is_empty()) {
                            loaded.insert(node.id.clone(), children.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
        fn graft(nodes: &mut [TreeNode], loaded: &mut HashMap<String, Vec<TreeNode>>) {
            for node in nodes {
                match node.node_type {
                    NodeType::ConnectionGroup => graft(node.children.as_deref_mut().unwrap_or_default(), loaded),
                    NodeType::Connection => {
                        if let Some(children) = loaded.remove(&node.id) {
                            node.children = Some(children);
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut old_groups = Vec::new();
        let mut loaded = HashMap::new();
        collect_groups(self.model.roots(), &mut old_groups, &mut loaded);

        let parsed = SidebarLayout::from_value(self.layout.as_ref());
        let sort = ViewSettings::read(cx).connection_sort_mode;
        let mut roots = build_root_nodes(&self.configs, &parsed, &self.pinned, sort);
        for group in &old_groups {
            self.state.expanded.remove(group);
        }
        self.state.expand_flagged(&roots);
        graft(&mut roots, &mut loaded);

        self.model.set_roots(roots);
        if self.state.selected.as_deref().is_some_and(|id| self.model.node(id).is_none()) {
            self.state.selected = None;
            self.state.selection.clear();
        }
        self.state.selection.retain(|id| self.model.node(id).is_some());
        if self.state.selection.is_empty() {
            self.multi_select_active = false;
        }
        self.changed(cx);
    }

    /// Expands or collapses a row (`onToggle`): a connection connects first, other rows load their
    /// children lazily. A collapse during a load rolls the expansion back.
    pub fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(node) = self.model.node(id) else { return };
        let node_type = node.node_type.clone();
        let connection_id = node.connection_id.clone();
        // Remote search descends into the active connection (RH:738-745): a toggle on a row of a
        // connected connection makes it the active one; a plain selection does not.
        if let Some(connected) = connection_id.as_deref().filter(|id| self.state.connected.contains(*id)) {
            self.active_connection = Some(connected.to_string());
        }
        // A `redis-db` row opens its tab and never expands (`RH:930-935`).
        if node_type.as_str() == "redis-db" {
            let node = node.clone();
            cx.emit(SidebarEvent::OpenRedisDb { node });
            return;
        }
        // A group's open state is its layout `collapsed` flag (`toggleConnectionGroupCollapsed`).
        if node_type == NodeType::ConnectionGroup {
            self.search_note_toggle(id);
            return self.toggle_group(id, cx);
        }
        // While a filter is on, the list decides what a click means (it may show a row open that
        // is closed in the model).
        if self.search_toggle(id, cx) {
            return;
        }
        if self.state.expanded.contains(id) {
            if self.state.loading.contains(id) {
                self.cancel_load(id);
            }
            self.collapse_node(id);
            return self.changed(cx);
        }
        if !self.model.node(id).is_some_and(super::row::can_show_expander) {
            return;
        }
        match node_type {
            NodeType::ConnectionGroup => {
                self.state.expanded.insert(id.to_string());
                self.changed(cx);
            }
            NodeType::Connection => {
                let connection_id = connection_id.unwrap_or_else(|| id.to_string());
                if self.state.connecting.contains(&connection_id) {
                    return;
                }
                if self.state.connected.contains(&connection_id) {
                    self.load_children(id, true, cx);
                } else {
                    self.start_connect(&connection_id, cx);
                }
            }
            _ => {
                // A node whose children were loaded this session opens at once (`canUseLoadedTreeNodeToggle`).
                let has_children = self
                    .model
                    .node(id)
                    .and_then(|node| node.children.as_ref())
                    .is_some_and(|c| c.iter().any(|n| n.node_type.as_str() != "saved-sql-root"));
                if self.state.loaded.contains(id) || has_children && node_type != NodeType::LoadMore {
                    self.state.expanded.insert(id.to_string());
                    self.changed(cx);
                } else if node_type != NodeType::LoadMore {
                    self.load_children(id, true, cx);
                }
            }
        }
    }

    pub(super) fn bump_generation(&mut self, id: &str) -> u64 {
        self.next_generation += 1;
        self.load_generation.insert(id.to_string(), self.next_generation);
        self.next_generation
    }

    /// Drops the load in flight for a row: its result will be ignored.
    pub(super) fn load_generation_is(&self, id: &str, generation: u64) -> bool {
        self.load_generation.get(id) == Some(&generation)
    }

    pub(super) fn cancel_load(&mut self, id: &str) {
        self.load_generation.remove(id);
        self.state.loading.remove(id);
    }

    /// `loadTreeNodeChildren` for a row: marks it loading (and expanded), asks the backend, and
    /// applies the result only if no newer load or collapse superseded it (`beginTreeNodeLoad`).
    /// A stored copy of the row's children (the persisted cache) shows at once and, when due, is
    /// replaced by a background load.
    pub(super) fn load_children(&mut self, id: &str, expand: bool, cx: &mut Context<Self>) {
        self.load_node(id, expand, LoadMode::Cached, Restore::None, cx);
    }

    /// `refreshTreeNode` on a closed row: a forced reload that leaves it closed.
    pub(super) fn reload_closed(&mut self, id: &str, cx: &mut Context<Self>) {
        self.load_node(id, false, LoadMode::Refresh, Restore::None, cx);
    }

    pub(super) fn load_node(
        &mut self,
        id: &str,
        expand: bool,
        mode: LoadMode,
        restore: Restore,
        cx: &mut Context<Self>,
    ) {
        self.load_node_task(id, expand, mode, restore, LoadFailure::Toast, cx).detach();
    }

    /// [`Self::load_node`] whose task resolves when the result was applied: `Err` with the load's
    /// message when it failed (the P3.2 follow-ups fall back on it, ruling R12).
    pub(super) fn load_node_task(
        &mut self,
        id: &str,
        expand: bool,
        mode: LoadMode,
        restore: Restore,
        failure: LoadFailure,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        // An object folder loads only what matches the sidebar search (`activeTreeLoadSearchFilter`).
        if let Some(filter) = self.search_filter_for(id) {
            self.load_filtered_node(id, filter, cx);
            return Task::ready(Ok(()));
        }
        let Some(node) = self.model.node(id).cloned() else { return Task::ready(Ok(())) };
        let connection_id = node.connection_id.clone().unwrap_or_else(|| node.id.clone());
        let Some(config) = self.config(&connection_id).cloned() else { return Task::ready(Ok(())) };
        let generation = self.bump_generation(id);
        self.state.loading.insert(id.to_string());
        if expand {
            self.state.expanded.insert(id.to_string());
        }
        self.changed(cx);
        let load = self.backend.load_children_swr(config, node, mode);
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let outcome = result.as_ref().map(|_| ()).map_err(Clone::clone);
            let _ = this.update(cx, |this, cx| this.swr_finished(&id, generation, result, restore, failure, cx));
            outcome
        })
    }

    fn swr_finished(
        &mut self,
        id: &str,
        generation: u64,
        result: Result<SwrLoad, String>,
        restore: Restore,
        failure: LoadFailure,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(SwrLoad { children, revalidate }) => {
                if self.load_finished(id, generation, Ok(children), restore, false, cx) {
                    if let Some(revalidate) = revalidate {
                        self.start_revalidate(id, revalidate, cx);
                    }
                }
            }
            Err(message) => match failure {
                LoadFailure::Toast => {
                    self.load_finished(id, generation, Err(message), restore, false, cx);
                }
                LoadFailure::Restore { was_loaded } => {
                    // Only the current load restores: a newer result must not be overwritten.
                    let current = self.load_generation_is(id, generation);
                    self.load_finished(id, generation, Err(message), restore, true, cx);
                    if current && was_loaded {
                        self.state.loaded.insert(id.to_string());
                        self.changed(cx);
                    }
                }
            },
        }
    }

    /// `refreshStaleTreeNode` (CS:2488-2504): the stored rows are on screen; load again with
    /// `force`, replace them and re-open what was open. A failure keeps the stored rows.
    fn start_revalidate(
        &mut self,
        id: &str,
        load: futures::future::BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>>,
        cx: &mut Context<Self>,
    ) {
        let generation = self.bump_generation(id);
        self.state.loading.insert(id.to_string());
        self.changed(cx);
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| this.load_finished(&id, generation, result, Restore::Current, true, cx));
        })
        .detach();
    }

    /// The ids below `id` that are open (`collectExpandedNodeIds`).
    pub(super) fn expanded_below(&self, id: &str) -> HashSet<String> {
        fn walk(nodes: &[TreeNode], expanded: &HashSet<String>, out: &mut HashSet<String>) {
            for node in nodes {
                if expanded.contains(&node.id) {
                    out.insert(node.id.clone());
                }
                walk(node.children.as_deref().unwrap_or_default(), expanded, out);
            }
        }
        let mut out = HashSet::new();
        if let Some(node) = self.model.node(id) {
            walk(node.children.as_deref().unwrap_or_default(), &self.state.expanded, &mut out);
        }
        out
    }

    /// The rows below `id` are about to be replaced: they are no longer loaded, and the ones not
    /// in `keep_open` come back closed (new nodes start collapsed; `restoreExpandedChildren`
    /// re-opens the others).
    pub(super) fn forget_below(&mut self, id: &str, keep_open: &HashSet<String>) {
        fn walk(nodes: &[TreeNode], out: &mut Vec<String>) {
            for node in nodes {
                out.push(node.id.clone());
                walk(node.children.as_deref().unwrap_or_default(), out);
            }
        }
        let mut below = Vec::new();
        if let Some(node) = self.model.node(id) {
            walk(node.children.as_deref().unwrap_or_default(), &mut below);
        }
        for below_id in below {
            self.state.loaded.remove(&below_id);
            if !keep_open.contains(&below_id) {
                self.state.expanded.remove(&below_id);
            }
        }
    }

    /// Applies a finished load. `background` is a revalidation: a failure changes nothing.
    /// Returns whether the result was current and not an error.
    pub(super) fn load_finished(
        &mut self,
        id: &str,
        generation: u64,
        result: Result<Option<Vec<TreeNode>>, String>,
        restore: Restore,
        background: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.load_generation.get(id) != Some(&generation) {
            return false;
        }
        self.load_generation.remove(id);
        self.state.loading.remove(id);
        let mut applied = true;
        let mut reopen = HashSet::new();
        match result {
            Ok(Some(children)) => {
                reopen = match &restore {
                    Restore::None => HashSet::new(),
                    Restore::Ids(ids) => (**ids).clone(),
                    Restore::Current => self.expanded_below(id),
                };
                self.forget_below(id, &reopen);
                let children = self.pin_loaded(id, children);
                self.model.set_children(id, children);
                self.state.loaded.insert(id.to_string());
            }
            Ok(None) => {
                self.state.loaded.insert(id.to_string());
            }
            Err(_) if background => applied = false,
            Err(message) => {
                // RH:1032-1040: the expansion rolls back and the failure is recorded and shown.
                applied = false;
                self.state.expanded.remove(id);
                // A cancelled connect prompt inside the load stays silent (RH:1039-1046).
                if !message.contains(CONNECTION_ATTEMPT_CANCELLED_MESSAGE) {
                    self.toast_failure(&message, cx);
                }
            }
        }
        self.changed(cx);
        if !reopen.is_empty() {
            self.restore_expanded(id, reopen, cx);
        }
        // The next step of a remote search or a locate run waits for this load.
        self.after_load(cx);
        // "Expand All" on a folder that had no rows yet continues with the remaining pages.
        if applied {
            self.expand_all_continue(id, cx);
        }
        applied
    }

    /// `restoreExpandedChildren` (CS:6814): the children of `id` that were open reload (with
    /// `force`) and open again, each restoring its own open children in turn.
    fn restore_expanded(&mut self, id: &str, open: HashSet<String>, cx: &mut Context<Self>) {
        let again: Vec<String> = self
            .model
            .node(id)
            .and_then(|node| node.children.as_deref())
            .unwrap_or_default()
            .iter()
            .filter(|child| open.contains(&child.id))
            .map(|child| child.id.clone())
            .collect();
        let open = Rc::new(open);
        for child in again {
            self.load_node(&child, true, LoadMode::Force, Restore::Ids(open.clone()), cx);
        }
    }

    /// "Load more" (the `load-more` row): the next page of its folder joins the folder's rows.
    pub fn load_more(&mut self, load_more_id: &str, cx: &mut Context<Self>) {
        let Some(row) = self.model.node(load_more_id) else { return };
        let Some((offset, _)) = crate::sidebar::children::load_more_target(row) else { return };
        let Some(folder_id) = self.model.parent_id(load_more_id).map(str::to_string) else { return };
        self.load_pages(&folder_id, load_more_id, Some(offset), cx);
    }

    /// "Expand All" on a folder: every remaining page.
    pub fn load_all_pages(&mut self, folder_id: &str, cx: &mut Context<Self>) {
        let Some(row) = self
            .model
            .node(folder_id)
            .and_then(|folder| folder.children.as_ref())
            .and_then(|rows| rows.iter().find(|row| row.node_type == NodeType::LoadMore))
        else {
            return;
        };
        let load_more_id = row.id.clone();
        self.load_pages(folder_id, &load_more_id, None, cx);
    }

    fn load_pages(&mut self, folder_id: &str, spinner_id: &str, offset: Option<usize>, cx: &mut Context<Self>) {
        let Some(folder) = self.model.node(folder_id).cloned() else { return };
        let connection_id = folder.connection_id.clone().unwrap_or_else(|| folder.id.clone());
        let Some(config) = self.config(&connection_id).cloned() else { return };
        if self.state.loading.contains(spinner_id) {
            return;
        }
        let generation = self.bump_generation(folder_id);
        self.state.loading.insert(spinner_id.to_string());
        self.changed(cx);
        let load = match offset {
            Some(offset) => self.backend.load_next_page(config, folder, offset),
            None => self.backend.load_all_pages(config, folder),
        };
        let (folder_id, spinner_id) = (folder_id.to_string(), spinner_id.to_string());
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                this.state.loading.remove(&spinner_id);
                if this.load_generation.get(&folder_id) != Some(&generation) {
                    return this.changed(cx);
                }
                this.load_generation.remove(&folder_id);
                match result {
                    Ok(rows) => {
                        let count = crate::sidebar::children::object_count(&rows);
                        let rows = this.pin_loaded(&folder_id, rows);
                        this.model.set_children(&folder_id, rows);
                        this.model.set_object_count(&folder_id, count);
                        this.state.loaded.insert(folder_id.clone());
                    }
                    Err(message) => this.toast_failure(&message, cx),
                }
                this.changed(cx);
            });
        })
        .detach();
    }

    pub(super) fn toast_failure(&self, message: &str, cx: &mut Context<Self>) {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let message = translate_backend_error(&translate, message);
        let text = t_args(cx, "connection.connectFailed", &[("message", &message)]);
        Toast::show(text, Duration::from_millis(FAILURE_TOAST_MS), cx);
    }

    /// `connectionStore.connect` for a saved connection: the row shows the spinner and the cancel
    /// button until the attempt resolves.
    pub(super) fn start_connect(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        self.connect_task(connection_id, cx).detach();
    }

    /// [`Self::start_connect`] whose task resolves once the attempt's result was applied.
    pub(super) fn connect_task(&mut self, connection_id: &str, cx: &mut Context<Self>) -> Task<()> {
        let Some(config) = self.config(connection_id).cloned() else { return Task::ready(()) };
        let attempt = self.attempts.get(connection_id).copied().unwrap_or(0) + 1;
        self.attempts.insert(connection_id.to_string(), attempt);
        self.state.connecting.insert(connection_id.to_string());
        self.state.loading.insert(connection_id.to_string());
        self.state.errors.remove(connection_id);
        self.changed(cx);
        let connect = self.backend.connect(config);
        let connection_id = connection_id.to_string();
        cx.spawn(async move |this, cx| {
            let result = connect.await;
            let _ = this.update(cx, |this, cx| this.connect_finished(&connection_id, attempt, result, cx));
        })
    }

    fn connect_finished(
        &mut self,
        connection_id: &str,
        attempt: u64,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if self.attempts.get(connection_id) != Some(&attempt) {
            self.quiet_connects.remove(connection_id);
            // Cancelled meanwhile: a late success is closed again, a late failure is ignored.
            if result.is_ok() {
                let disconnect = self.backend.disconnect(connection_id.to_string());
                cx.spawn(async move |_, _| {
                    let _ = disconnect.await;
                })
                .detach();
            }
            return;
        }
        self.state.connecting.remove(connection_id);
        self.state.loading.remove(connection_id);
        if result.is_err() {
            self.quiet_connects.remove(connection_id);
        }
        match result {
            Ok(_) => {
                self.state.connected.insert(connection_id.to_string());
                self.active_connection = Some(connection_id.to_string());
                // A quick start from the welcome screen connects without opening the row.
                if self.quiet_connects.remove(connection_id) {
                    self.changed(cx);
                } else {
                    self.load_children(connection_id, true, cx);
                }
            }
            Err(message) if message.contains(CONNECTION_ATTEMPT_CANCELLED_MESSAGE) => self.changed(cx),
            Err(message) => {
                self.state.errors.insert(connection_id.to_string(), message.clone());
                self.toast_failure(&message, cx);
                self.changed(cx);
            }
        }
        // A locate run that reconnected goes on, or ends when the connect failed.
        self.locate_advance(cx);
    }

    /// `cancelConnectionAttempt` (TI:1704-1716): ends the attempt; a late success is ignored.
    pub fn cancel_connecting(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        if !self.state.connecting.remove(connection_id) {
            return;
        }
        let attempt = self.attempts.get(connection_id).copied().unwrap_or(0) + 1;
        self.attempts.insert(connection_id.to_string(), attempt);
        self.state.loading.remove(connection_id);
        self.quiet_connects.remove(connection_id);
        // `cancelObjectDdlLoadsForConnection` + `cancelObjectMetadataLoadsForConnection` (`CS:3988`,
        // in `cancelConnecting`): a load waiting on this attempt fills nothing (review A3).
        crate::ddl::cancel_object_metadata_for_connection(connection_id, cx);
        let disconnect = self.backend.disconnect(connection_id.to_string());
        cx.spawn(async move |_, _| {
            let _ = disconnect.await;
        })
        .detach();
        self.changed(cx);
    }

    /// `connectionStore.disconnect` (CS:3994-4056): ends the session (and an attempt in flight),
    /// collapses the connection and drops its loaded children.
    pub fn disconnect(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        let attempt = self.attempts.get(connection_id).copied().unwrap_or(0) + 1;
        self.attempts.insert(connection_id.to_string(), attempt);
        self.state.connecting.remove(connection_id);
        self.state.connected.remove(connection_id);
        self.quiet_connects.remove(connection_id);
        self.state.errors.remove(connection_id);
        self.cancel_load(connection_id);
        // `cancelObjectDdlLoadsForConnection` + `cancelObjectMetadataLoadsForConnection` (CS:4015):
        // the old session's loads fill nothing; the persisted snapshot stays. Vue also cancels on
        // the dead-pool reconnect (CS:4127); GPUI has no such probe (N/A).
        crate::ddl::cancel_object_metadata_for_connection(connection_id, cx);
        let ids: Vec<String> = self
            .model
            .node(connection_id)
            .map(|node| {
                fn descendants(node: &TreeNode, out: &mut Vec<String>) {
                    for child in node.children.as_deref().unwrap_or_default() {
                        out.push(child.id.clone());
                        descendants(child, out);
                    }
                }
                let mut out = Vec::new();
                descendants(node, &mut out);
                out
            })
            .unwrap_or_default();
        for id in &ids {
            self.state.expanded.remove(id);
            self.state.loaded.remove(id);
            self.state.loading.remove(id);
            self.load_generation.remove(id);
        }
        self.state.expanded.remove(connection_id);
        self.state.loaded.remove(connection_id);
        self.model.set_children(connection_id, Vec::new());
        if self.active_connection.as_deref() == Some(connection_id) {
            self.active_connection = None;
        }
        let disconnect = self.backend.disconnect(connection_id.to_string());
        cx.spawn(async move |_, _| {
            let _ = disconnect.await;
        })
        .detach();
        self.changed(cx);
    }

    /// `invalidateMetadataCachesForNode` (`CS:2100-2110`): the row's table metadata, facets and DDL.
    /// Every tree refresh entry runs it first (`refresh_node`, `refresh_selected`).
    pub(super) fn invalidate_node_metadata(&self, id: &str, cx: &mut Context<Self>) {
        if let Some(m) = self.model.node(id).and_then(crate::ddl::cache::MetadataMatch::for_node) {
            crate::ddl::invalidate_object_metadata(m, cx).detach();
        }
    }

    /// Reloads one expanded row's children, bypassing what was loaded (RH:2172).
    pub fn refresh_node(&mut self, id: &str, cx: &mut Context<Self>) {
        // `invalidateMetadataCachesForNode` (CS:6828) comes first, whether or not the row reloads.
        self.invalidate_node_metadata(id, cx);
        if !self.state.expanded.contains(id) {
            return;
        }
        let connected = self
            .model
            .node(id)
            .and_then(|node| node.connection_id.clone())
            .is_none_or(|connection_id| self.state.connected.contains(&connection_id));
        if !connected {
            return;
        }
        self.state.loaded.remove(id);
        // An object folder reloads its page and keeps the persisted rows of its siblings;
        // every other row clears the stored rows under it, reloads with `force` and re-opens
        // what was open (`refreshTreeNode`, CS:6826-6889).
        let is_folder = self.model.node(id).is_some_and(|node| {
            node.node_type != NodeType::GroupExtensions
                && crate::sidebar::children::object_kinds_for_group(&node.node_type).is_some()
        });
        if is_folder {
            self.load_node(id, true, LoadMode::Force, Restore::None, cx);
        } else {
            let open = Rc::new(self.expanded_below(id));
            self.load_node(id, true, LoadMode::Refresh, Restore::Ids(open), cx);
        }
    }

    /// `refreshAllTree` (CS:8496-8513): every expanded row of a connected connection reloads.
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        fn expanded_rows(nodes: &[TreeNode], expanded: &HashSet<String>, out: &mut Vec<String>) {
            for node in nodes {
                if node.node_type == NodeType::ConnectionGroup {
                    expanded_rows(node.children.as_deref().unwrap_or_default(), expanded, out);
                } else if expanded.contains(&node.id) {
                    out.push(node.id.clone());
                }
            }
        }
        let mut ids = Vec::new();
        expanded_rows(self.model.roots(), &self.state.expanded, &mut ids);
        for id in ids {
            self.refresh_node(&id, cx);
        }
    }

    /// A settings Apply: `sidebarObjectDisplay` changed → `refreshAllTree`; else the sidebar page
    /// size changed → `refreshSidebarObjectPagination`.
    pub fn apply_settings_effects(&mut self, effects: &crate::settings::draft::ApplyEffects, cx: &mut Context<Self>) {
        if effects.refresh_tree {
            self.settings_refreshes.0 += 1;
            self.refresh_all(cx);
        } else if effects.refresh_pagination {
            self.settings_refreshes.1 += 1;
            self.refresh_object_pagination(cx);
        }
        // `sidebarTableSearchEnabled` may have changed: the search rows come or go.
        self.changed(cx);
    }

    /// How many settings Applies refreshed (the whole tree, the object pagination).
    pub fn settings_refreshes(&self) -> (usize, usize) {
        self.settings_refreshes
    }

    /// `refreshSidebarObjectPagination` (CS:8515-8558): every object folder of a connected
    /// connection forgets its loaded page; an open one reloads with the new page size. With the
    /// simple object display, a database or schema row that lists objects directly does the same.
    pub fn refresh_object_pagination(&mut self, cx: &mut Context<Self>) {
        let simple = cx
            .try_global::<crate::settings::editor::EditorSettingsView>()
            .is_some_and(|view| view.sidebar_object_display() == "simple");
        fn direct_object_parent(node: &TreeNode) -> bool {
            node.children.as_deref().unwrap_or_default().iter().any(|child| {
                matches!(
                    child.node_type,
                    NodeType::Table
                        | NodeType::View
                        | NodeType::MaterializedView
                        | NodeType::Procedure
                        | NodeType::Function
                        | NodeType::Sequence
                        | NodeType::Package
                        | NodeType::PackageBody
                        | NodeType::LoadMore
                )
            })
        }
        fn collect(nodes: &[TreeNode], simple: bool, out: &mut Vec<String>) {
            for node in nodes {
                // `objectTypesForGroupNode(node.type)`.
                let is_folder = crate::sidebar::children::object_kinds_for_group(&node.node_type).is_some();
                let is_container = matches!(node.node_type, NodeType::Database | NodeType::Schema)
                    || matches!(&node.node_type, NodeType::Other(kind) if kind == "linked-server-schema");
                if is_folder || (simple && is_container && direct_object_parent(node)) {
                    out.push(node.id.clone());
                } else {
                    collect(node.children.as_deref().unwrap_or_default(), simple, out);
                }
            }
        }
        let mut ids = Vec::new();
        collect(self.model.roots(), simple, &mut ids);
        for id in ids {
            let connected = self
                .model
                .node(&id)
                .and_then(|node| node.connection_id.clone())
                .is_some_and(|connection_id| self.state.connected.contains(&connection_id));
            if !connected {
                continue;
            }
            if self.state.expanded.contains(&id) {
                self.refresh_node(&id, cx);
            } else {
                // `clearLoadedChildrenCache`: the next expand loads the first page again.
                self.state.loaded.remove(&id);
            }
        }
    }

    /// `collapseAllTreeNodes` (CS:8491-8494): every group collapses in the layout (saved), then
    /// every other open row closes.
    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.edit_layout(cx, |layout| layout.collapse_all_groups());
        let expanded: Vec<String> = self.state.expanded.iter().cloned().collect();
        for id in expanded {
            if self.state.loading.contains(&id) {
                self.cancel_load(&id);
            }
            self.collapse_node(&id);
        }
        self.state.expanded.clear();
        // The filter would reopen every row otherwise (CT:2239-2246).
        self.search_collapse_all();
        self.changed(cx);
    }

    /// The sticky header for the current scroll offset: the nearest database (else schema) row
    /// above the top row, once the list has scrolled past it, and how far the next peer pushes it
    /// up (ConnectionTree.vue:1150-1176).
    fn sticky(&self, scroll_top: f32, row_h: f32) -> Option<(usize, f32)> {
        let last = self.rows.len().checked_sub(1)?;
        let top = ((scroll_top / row_h).floor().max(0.) as usize).min(last);
        let mut schema = None;
        let mut container = None;
        for ix in (0..=top).rev() {
            match self.kinds[ix] {
                RowKind::Boundary => break,
                RowKind::Database => {
                    container = Some(ix);
                    break;
                }
                RowKind::Schema if schema.is_none() => schema = Some(ix),
                _ => {}
            }
        }
        let ix = container.or(schema)?;
        if scroll_top <= ix as f32 * row_h {
            return None;
        }
        let level = self.kinds[ix];
        let pushed = match self.kinds.get(top + 1) {
            Some(next) if *next == level => ((top + 1) as f32 * row_h - scroll_top - row_h).min(0.),
            _ => 0.,
        };
        Some((ix, pushed))
    }

    fn render_rows(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let env = self.row_env(window, cx);
        let wanted: Vec<FlatRow> = range.filter_map(|ix| self.rows.get(ix).cloned()).collect();
        let indent = env.settings.indent;
        wanted
            .iter()
            .map(|row| match super::table_search::control_parent(&row.id) {
                Some(parent) => self.render_table_search_row(parent, row.depth, indent, window, cx),
                None => self.render_row(row, false, &env, cx),
            })
            .collect()
    }

    fn row_env(&self, window: &Window, cx: &App) -> RowEnv {
        let settings = ViewSettings::read(cx);
        RowEnv {
            theme: DbxTheme::get(cx),
            row_height: row_height(settings.font_size),
            settings,
            focused: self.focus.contains_focused(window, cx),
            selection_set: self.multi_select_active || self.state.selection.len() > 1,
        }
    }
}

/// The table clipboard (P3.2 Task 5): Copy Table fills it, Paste Table and Mod+V read it.
impl SidebarTree {
    /// The copied tables and their generation, each schema normalized for the current connection
    /// (`normalizedTreeClipboardTableEntries`, RH:1243-1250); `None` unless the slot holds a table copy.
    pub fn table_clipboard(&self) -> Option<(u64, Vec<TableClipboardEntry>)> {
        let Some(TreeClipboard::Tables { generation, entries }) = &self.tree_clipboard else { return None };
        let entries = entries
            .iter()
            .map(|entry| {
                let mut entry = entry.clone();
                entry.context.schema = self.normalized_clipboard_schema(
                    &entry.context.connection_id,
                    &entry.context.database,
                    entry.context.schema.as_deref(),
                );
                entry
            })
            .collect();
        Some((*generation, entries))
    }

    /// Fills the one slot (R9) with a new generation, replacing a saved SQL copy; no entries empty it.
    /// Mod+C in the tree and P3.6's Object Browser Copy both call it.
    pub fn set_table_clipboard(&mut self, entries: Vec<TableClipboardEntry>, cx: &mut Context<Self>) {
        self.clipboard_generation += 1;
        self.tree_clipboard =
            (!entries.is_empty()).then(|| TreeClipboard::Tables { generation: self.clipboard_generation, entries });
        cx.notify();
    }

    /// `if (connectionStore.treeClipboard === clipboardAtPasteStart) connectionStore.treeClipboard = null`
    /// (RH:4434-4436): only the table copy of `generation` is cleared; a newer copy, or a saved SQL copy
    /// made meanwhile, stays.
    pub fn clear_table_clipboard_if(&mut self, generation: u64, cx: &mut Context<Self>) {
        if matches!(&self.tree_clipboard, Some(TreeClipboard::Tables { generation: current, .. }) if *current == generation)
        {
            self.tree_clipboard = None;
            cx.notify();
        }
    }

    /// `normalizeTreeClipboardSchema` (RH:1239-1241): `connectionObjectTreeNodeSchema` of the saved config.
    fn normalized_clipboard_schema(&self, connection_id: &str, database: &str, schema: Option<&str>) -> Option<String> {
        match self.config(connection_id) {
            Some(config) => object_tree_node_schema(config, database, schema),
            None => schema.map(str::to_string),
        }
    }

    /// `pasteTableTargetContext` (RH:1230-1237): the normalized `conn/db/schema` a paste on `node`
    /// targets; the value [`TablePasteMenu`]'s `can_paste` / `can_transfer` are computed from. P3.9 Task 8
    /// builds the transfer prefill from it.
    pub fn paste_target_context(&self, node: &TreeNode) -> Option<ClipboardContext> {
        let connection_id = node.connection_id.as_deref().filter(|id| !id.is_empty())?;
        let database = node.database.as_deref().filter(|database| !database.is_empty())?;
        Some(ClipboardContext {
            connection_id: connection_id.to_string(),
            database: database.to_string(),
            schema: self.normalized_clipboard_schema(connection_id, database, node.schema.as_deref()),
        })
    }

    /// `openTransferFromTreeClipboard` (RH:1266-1283): the source context of the copied tables, their
    /// names and `target`'s context. `None` when the slot holds no table copy, `target` has no
    /// connection and database, the tables come from different contexts, or they are already in the
    /// target's context. The clipboard is not touched (Vue keeps it). Callers gate on
    /// `table_paste_menu(..).can_transfer`, as Vue's callers gate on `canTransferTreeClipboardToCurrentNode`.
    pub fn transfer_prefill_from_clipboard(&self, target: &TreeNode, _cx: &App) -> Option<TransferPrefill> {
        let (_, entries) = self.table_clipboard()?;
        let target = self.paste_target_context(target)?;
        let source = table_clipboard_source_context(&entries)?;
        if table_clipboard_matches_target(&entries, Some(&target)) {
            return None;
        }
        Some(TransferPrefill {
            connection_id: Some(source.connection_id),
            database: Some(source.database),
            catalog: None,
            schema: source.schema,
            tables: entries.into_iter().map(|entry| entry.table_name).collect(),
            target_connection_id: Some(target.connection_id),
            target_database: Some(target.database),
            target_schema: target.schema,
        })
    }

    /// The table clipboard against `node`: `canPasteTreeClipboardToCurrentNode` (RH:1252-1254),
    /// `canTransferTreeClipboardToCurrentNode` (RH:1256-1264) and the table row's
    /// `tableClipboardMenuState` (RH:6316-6325). `cx` reads the write-unlock windows.
    pub fn table_paste_menu(&self, node: &TreeNode, cx: &App) -> TablePasteMenu {
        let entries = self.table_clipboard().map(|(_, entries)| entries).unwrap_or_default();
        let target = self.paste_target_context(node);
        let effective = node
            .connection_id
            .as_deref()
            .and_then(|id| self.config(id))
            .map(crate::connections::rules::effective_database_type);
        let can_paste =
            effective != Some("victoriametrics") && table_clipboard_matches_target(&entries, target.as_ref());
        let can_transfer = self.can_transfer_table_clipboard(&entries, target.as_ref(), cx);
        let state = target.map(|context| {
            let row = TableClipboardEntry { context, table_name: node.label.clone(), table_comment: None };
            table_clipboard_menu_state(&entries, &row, can_transfer)
        });
        TablePasteMenu { state, can_paste, can_transfer }
    }

    /// `canTransferTreeClipboardToCurrentNode` (RH:1256-1264): one source context, both sides support a
    /// transfer (`supportsTransfer(config.db_type)`), the target is writable, and it is another context.
    fn can_transfer_table_clipboard(
        &self,
        entries: &[TableClipboardEntry],
        target: Option<&ClipboardContext>,
        cx: &App,
    ) -> bool {
        let Some(target) = target else { return false };
        if entries.is_empty() {
            return false;
        }
        let Some(source) = table_clipboard_source_context(entries) else { return false };
        let (Some(source_config), Some(target_config)) =
            (self.config(&source.connection_id), self.config(&target.connection_id))
        else {
            return false;
        };
        // `connectionIsEffectivelyReadOnly` (`readOnlyWriteAccess.ts:32-35`): read-only unless a
        // write-unlock window is open.
        let unlocked = || {
            cx.try_global::<crate::query::guards::ReadOnlyUnlocks>()
                .is_some_and(|unlocks| unlocks.is_unlocked(&target_config.id))
        };
        supports_data_transfer(source_config.db_type.as_str())
            && supports_data_transfer(target_config.db_type.as_str())
            && (!target_config.read_only || unlocked())
            && !table_clipboard_matches_target(entries, Some(target))
    }

    /// `updateTreeClipboardForNodes` (RH:2341-2361): the copied tables fill the slot; no table, or a
    /// VictoriaMetrics one, empties it.
    pub(super) fn update_tree_clipboard_for_nodes(&mut self, nodes: &[TreeNode], cx: &mut Context<Self>) {
        let tables: Vec<&TreeNode> = nodes
            .iter()
            .filter(|node| {
                node.node_type == NodeType::Table
                    && node.connection_id.as_deref().is_some_and(|id| !id.is_empty())
                    && node.database.as_deref().is_some_and(|database| !database.is_empty())
            })
            .collect();
        let victoriametrics = tables.iter().any(|node| {
            node.connection_id
                .as_deref()
                .and_then(|id| self.config(id))
                .is_some_and(|config| crate::connections::rules::effective_database_type(config) == "victoriametrics")
        });
        if tables.is_empty() || victoriametrics {
            self.tree_clipboard = None;
            cx.notify();
            return;
        }
        let entries = tables
            .iter()
            .filter_map(|node| {
                let context = self.paste_target_context(node)?;
                Some(TableClipboardEntry {
                    context,
                    table_name: node.label.clone(),
                    table_comment: node.comment.clone(),
                })
            })
            .collect();
        self.set_table_clipboard(entries, cx);
    }
}

impl Render for SidebarTree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let env = self.row_env(window, cx);
        let font_size = env.settings.font_size;
        let row_h = env.row_height;

        // The search row first: a text typed onto the tree reaches the filter here.
        let search_row = self.render_search_row(window, cx);
        let options_menu = self.render_list_options_menu(window, cx);
        let disconnect_all = self.render_disconnect_all(cx);

        let list = (!self.rows.is_empty()).then(|| {
            // Design px (R1): the window scroll offset over the UI scale, like the rows.
            let scroll_top = -f32::from(self.scroll.0.borrow().base_handle.offset().y) / rem_scale(cx);
            let sticky = self.sticky(scroll_top, row_h).map(|(ix, pushed)| {
                let row = self.rows[ix].clone();
                div()
                    .debug_selector(|| "sidebar-sticky-header".into())
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(ds(pushed))
                    .bg(theme.sidebar)
                    .child(self.render_row(&row, true, &env, cx))
            });
            div()
                // Row clicks stop propagation, so this only sees the blank area (CT:2596).
                .id("sidebar-tree-area")
                .debug_selector(|| "sidebar-tree-area".into())
                .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                    if event.standard_click() {
                        this.clear_selection(cx);
                    }
                }))
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    // `buttons: 1`: a pointer that is no longer pressed ends the drag.
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.drag_moved(event.position, cx);
                    } else if this.is_dragging() || this.drag_pending() {
                        this.drag_cancelled(cx);
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.drag_released(cx)))
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| this.drag_cancelled(cx)),
                )
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child({
                    let bounds = self.list_bounds.clone();
                    canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {}).absolute().size_full()
                })
                .child(
                    uniform_list(
                        "sidebar-tree-list",
                        self.rows.len(),
                        cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                )
                .children(sticky)
                .children(self.render_drag_ghost(&theme, cx))
        });

        // `store.treeNodes.length === 0`: `px-3 py-8 text-center text-muted-foreground text-xs`.
        let empty = self.model.roots().is_empty().then(|| {
            div()
                .debug_selector(|| "sidebar-empty".into())
                .px_3()
                .py_8()
                .text_center()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(theme.muted_foreground)
                .child(t(cx, "sidebar.noConnections"))
        });

        v_flex()
            .id("sidebar-tree-root")
            .debug_selector(|| "sidebar-tree-root".into())
            .size_full()
            .min_h_0()
            // The `sidebar` shortcut scope (shortcutRegistry.ts): Mod+C here is not the editor's.
            .key_context("Sidebar")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                // The search box types its own text: type-to-search must not see those keys.
                if !this.search_input_focused(window, cx) {
                    this.key_down(event, window, cx);
                }
            }))
            .on_action(cx.listener(Self::on_copy_action))
            .on_hover(cx.listener(|this, hovered: &bool, _, _| this.set_pointer_inside(*hovered)))
            // `sidebarRootStyle`: the root font size follows `sidebarFontSize` (CT:110).
            .text_size(ds(font_size))
            .line_height(relative(1.25))
            .child(search_row)
            .children(list)
            .children(empty)
            .children(disconnect_all)
            .children(options_menu)
            .child(self.menu.menu.clone())
    }
}
