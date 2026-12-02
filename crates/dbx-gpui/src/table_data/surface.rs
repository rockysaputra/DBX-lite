//! A table-data tab (`QueryTab` with `mode === "data"`): the data header row (`header.rs`) over a
//! [`DataGrid`] in the `table-data` context (`ContentArea.vue:2033-2400`).
//!
//! The open flow is `useSidebarDataOpenRuntime.ts:20-409` (`SO`), paging and refresh are
//! `useDataGridActions.ts:209-316, 369-501` (`UA`), and the execution is `executeTabSql`'s data
//! branch (`queryStore.ts:6442-6496`) through the P2.4 [`Executor`] ([`Executor::execute_table_data`]).
//!
//! Threading: every metadata load, page and count runs on `services::runtime()` (the executor and
//! the [`TableMetaCache`] spawn there); the foreground only awaits. Each answer carries the
//! generation it was started under and is dropped when the tab was closed, retargeted, or a newer
//! load started (`isActive`, `SO:303`; `canApplyDataTabMetadata`, `SO:81-86`).

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dbx_core::data_grid_sql::{build_data_grid_count_sql, DataGridCountSqlOptions};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use gpui_kit::component::v_flex;
use gpui_kit::{div, prelude::*, App, Context, Entity, EventEmitter, SharedString, Subscription, Task, Window};

use super::capabilities::is_table_data_editable;
use super::conditions::{database_sort_order_by, OwnedConditionScope};
use super::keyset::{next_request, window_for, PageWindow};
use super::meta::{
    to_data_tab_meta, CacheStatus, TableMeta, TableMetaCache, TableMetaRequest, TABLE_METADATA_CACHE_TTL_MS,
};
use super::open_policy::{DataTabInfo, DataTabTarget, TabMetaIdentity};
use super::sql::{build_page_sql, keyset_key, uses_keyset, KeysetKey, PageCursor, PageRequest, TableSelectInput};
use crate::connections::timeout_inheritance::{global_timeouts, inheritance_for};
use crate::grid::edit::EditTarget;
use crate::grid::{CompactResult, CountProvider, DataGrid, DataGridEvent, FooterProps, GridContext, GridSource};
use crate::i18n::I18n;
use crate::query::executor::{ExecuteRequest, ExecuteResponse, Executor, QueryTarget, TableDataPage, TxnMode};
use crate::query::results::ResultSet;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::children::{object_tree_node_schema, object_tree_query_schema};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::structure::capabilities::TableInfoTab;
use crate::structure_editor::ddl_hook::ViewDdlRequest;
use crate::theme::DbxTheme;
use crate::workspace::title_bar::Toast;

/// `toast(e?.message || String(e), 5000)` of a failed metadata refresh (`UA:265`).
const META_FAILED_TOAST: Duration = Duration::from_millis(5_000);

/// Why a page is loaded (`DataGridReloadIntent` plus the open and paging paths).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadIntent {
    /// The first page after the tab opened or was reused (`SO:386-390`): the total is dropped.
    Open,
    /// A footer page (`onPaginate`, `UA:486-500`): the total is kept
    /// (`preserveTotalRowCountDuringExecution`).
    Page,
    /// Refresh, `Mod+R`, `F5`, the context menu and the auto-refresh tick (`onReloadData`,
    /// `UA:215-315`): the page on screen again, the total dropped.
    Refresh,
    /// New WHERE / ORDER BY inputs (Task 3): page one, the total dropped.
    Conditions,
}

/// What a data tab tells the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableDataEvent {
    /// The tab started or finished a load (the P2.7 tab spinner follows it).
    ExecutionStateChanged,
    /// The Edit Structure button, overflow row (`CA:925-940`) or grid shortcut (`DG:10747-10750`): the
    /// workspace opens this structure tab. The button and the shortcut build different targets (see
    /// `structure_request` and `grid_structure_request`); the shortcut opens on `activeTableInfoTab`.
    EditStructure(crate::structure_editor::tab::StructureTabRequest),
    /// The View DDL button or overflow row (`emit("viewTableDdl")`); the P3.5 [`ViewDdlHook`] runs it.
    ///
    /// [`ViewDdlHook`]: crate::structure_editor::ddl_hook::ViewDdlHook
    ViewDdl(ViewDdlRequest),
    /// The toolbox's Import Data row (`handleTableImport`, `CA:839-849`): the workspace opens the
    /// import wizard on this table.
    OpenTableImport(crate::table_import::model::TableImportPrefill),
}

/// `tableMetaForDataTab`'s placeholder (`SO:268-279`): the table's identity without columns.
fn placeholder_meta(target: &DataTabTarget, table_type: &str) -> TableMeta {
    TableMeta {
        catalog: target.catalog.clone(),
        database: target.database.clone(),
        schema: target.schema.clone(),
        table_name: target.table_name.clone(),
        table_type: table_type.to_owned(),
        columns: Vec::new(),
        indexes: Vec::new(),
        primary_keys: Vec::new(),
    }
}

/// The table type of a tree node (`SO:70`).
pub fn node_table_type(node: &TreeNode) -> String {
    match node.node_type {
        NodeType::View => "VIEW".to_owned(),
        NodeType::MaterializedView => "MATERIALIZED_VIEW".to_owned(),
        _ => node.table_type.clone().unwrap_or_else(|| "TABLE".to_owned()),
    }
}

/// The data-tab target of a tree node on `config` (`dataTabTarget`, `SO:69-80`): the schema is
/// `connectionObjectTreeNodeSchema`.
pub fn data_tab_target(node: &TreeNode, config: Option<&ConnectionConfig>) -> Option<DataTabTarget> {
    let connection_id = node.connection_id.clone()?;
    let database = node.database.clone()?;
    let schema = match config {
        Some(config) => object_tree_node_schema(config, &database, node.schema.as_deref()),
        None => node.schema.clone(),
    };
    Some(DataTabTarget {
        connection_id,
        database,
        schema,
        catalog: node.catalog.clone(),
        table_name: node.label.clone(),
    })
}

fn effective_db_type(config: Option<&ConnectionConfig>) -> Option<DatabaseType> {
    config.and_then(crate::workspace::query_tabs::effective_type)
}

/// `settingsStore.editorSettings.tableInfoActiveTab` (`settingsStore.ts:1390`): an unknown or missing
/// value is the default, `ddl`.
pub fn table_info_active_tab(cx: &App) -> TableInfoTab {
    editor_settings(cx)
        .get("tableInfoActiveTab")
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or(TableInfoTab::Ddl)
}

fn editor_settings(cx: &App) -> EditorSettingsView {
    cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults)
}

fn translate(cx: &App, key: &str, args: &[(&str, &str)]) -> String {
    match cx.try_global::<I18n>() {
        Some(i18n) => i18n.translate(key, args),
        None => key.to_owned(),
    }
}

pub struct TableDataSurface {
    /// The tab id: also the client session the pages run on (`tabClientSessionId`).
    tab_id: String,
    target: DataTabTarget,
    node: TreeNode,
    executor: Executor,
    connection: Option<ConnectionConfig>,
    /// `tableType` of the tree node.
    table_type: String,
    /// `tab.tableMeta`: the loaded metadata, or the placeholder without columns.
    meta: Arc<TableMeta>,
    /// `tableMetaPending`: the row identity is unknown, so the grid stays read-only (`CA:2341`).
    meta_pending: bool,
    /// `tableMetaUpdatedAt`.
    meta_loaded_at: Option<Instant>,
    /// Bumped by a retarget / reuse: a metadata answer started before it is dropped.
    meta_generation: u64,
    meta_task: Option<Task<()>>,
    grid: Option<Entity<DataGrid>>,
    /// The next result for a grid that does not exist yet (made on the next frame, with a window).
    pending_source: Option<GridSource>,
    _grid_subscription: Option<Subscription>,
    /// `tab.whereInput` / `tab.orderByInput` (filled by Task 3).
    where_input: Option<String>,
    order_by_input: Option<String>,
    /// The page on screen and how it was fetched.
    window: Option<PageWindow>,
    /// `resultPageLimit`.
    page_limit: usize,
    /// Bumped by every load: only the newest answer is applied.
    load_generation: u64,
    /// Keyset or OFFSET, fixed when page 1 of a load is fetched and kept for its later pages: on a
    /// dialect whose metadata arrives in the background the key may appear between two pages.
    paging_keyset: Option<bool>,
    /// `isExecuting`.
    loading: bool,
    /// `resultTotalRowCount` / `resultTotalRowCountLoading`.
    total_rows: Option<u64>,
    total_loading: bool,
    count_generation: u64,
    /// `resultGridRevision`: a data grid is keyed by the tab (`CA:2330`), so it only changes when
    /// the tab shows another table.
    revision: u64,
    /// The SQL of the page on screen (`tab.sql`).
    sql: String,
    /// The last result was `toErrorResult` (`QS:4625-4638`).
    error: bool,
    closed: bool,
    count_provider: CountProvider,
    /// The distinct-values query of the column filter (`loadServerFilterValues`, P2.6 Task 8).
    filter_values: crate::grid::filter::ColumnValueProvider,
    /// The data header's measured tier (`useToolbarOverflow`).
    pub(super) header: super::header::HeaderState,
    /// `connectionIdentifierQuote(connectionId)`: resolved by [`Self::open`] before page one is
    /// built, used by every statement this tab builds (page, count, filters, save, export).
    identifier_quote: Option<String>,
    /// The grid and metadata the export setup was last handed to (it follows the metadata).
    export_for: Option<(gpui_kit::EntityId, Arc<TableMeta>)>,
    /// How many forced metadata reloads a structure save asked for ([`Self::reload_metadata_forced`]).
    forced_meta_reloads: usize,
}

impl EventEmitter<TableDataEvent> for TableDataSurface {}

impl TableDataSurface {
    pub fn new(
        target: DataTabTarget,
        node: TreeNode,
        executor: Executor,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let table_type = node_table_type(&node);
        let weak = cx.weak_entity();
        let count_provider: CountProvider = Rc::new(move |cx: &mut App| {
            weak.update(cx, |this, cx| this.count_total_rows(cx)).unwrap_or_else(|_| Task::ready(Ok(None)))
        });
        let weak = cx.weak_entity();
        let filter_values: crate::grid::filter::ColumnValueProvider = Rc::new(move |sql: String, cx: &mut App| {
            weak.update(cx, |this, cx| this.distinct_values(sql, cx))
                .unwrap_or_else(|_| Task::ready(Err(String::new())))
        });
        let page_limit = editor_settings(cx).table_open_page_size();
        Self {
            tab_id: Executor::execution_id(),
            meta: Arc::new(placeholder_meta(&target, &table_type)),
            target,
            node,
            executor,
            connection: None,
            table_type,
            meta_pending: false,
            meta_loaded_at: None,
            meta_generation: 0,
            meta_task: None,
            grid: None,
            pending_source: None,
            _grid_subscription: None,
            where_input: None,
            order_by_input: None,
            window: None,
            page_limit,
            load_generation: 0,
            paging_keyset: None,
            loading: false,
            total_rows: None,
            total_loading: false,
            count_generation: 0,
            revision: 0,
            sql: String::new(),
            error: false,
            closed: false,
            count_provider,
            filter_values,
            header: Default::default(),
            export_for: None,
            identifier_quote: None,
            forced_meta_reloads: 0,
        }
    }

    /// The identifier quote this tab's statements use.
    pub fn identifier_quote(&self) -> Option<&str> {
        self.identifier_quote.as_deref()
    }

    // ---- reads ----

    pub fn tab_id(&self) -> &str {
        &self.tab_id
    }

    /// A restored tab keeps its saved id (P2.7 Task 6): it is also the client session id and the key of
    /// the grid's column-width cache. Only valid before the tab loads anything.
    pub fn restore_tab_id(&mut self, id: String) {
        self.tab_id = id;
    }

    /// `tab.whereInput` / `tab.orderByInput` read back from the open-tabs payload: the next
    /// [`Self::open`] loads page one with them (`applyWhereFilter`, `applyOrderBySearch`).
    pub fn restore_conditions(&mut self, where_input: Option<String>, order_by: Option<String>) {
        self.where_input = where_input.filter(|text| !text.trim().is_empty());
        self.order_by_input = order_by.filter(|text| !text.trim().is_empty());
    }

    pub fn target(&self) -> &DataTabTarget {
        &self.target
    }

    pub fn node(&self) -> &TreeNode {
        &self.node
    }

    pub fn connection(&self) -> Option<&ConnectionConfig> {
        self.connection.as_ref()
    }

    /// `tab.tableMeta` when it holds real metadata (columns); `None` for the placeholder.
    pub fn table_meta(&self) -> Option<&Arc<TableMeta>> {
        (!self.meta.columns.is_empty()).then_some(&self.meta)
    }

    /// `tableMetaForDataTab(tab)`: the metadata or the placeholder (identity only).
    pub fn data_tab_meta(&self) -> &Arc<TableMeta> {
        &self.meta
    }

    pub fn meta_pending(&self) -> bool {
        self.meta_pending
    }

    /// The grid, once the tab has a result (`<DataGrid v-if="activeTab.result">`, `CA:2326`).
    pub fn grid(&self) -> Option<&Entity<DataGrid>> {
        self.grid.as_ref()
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// How many loads were started (tests: a refresh reached this tab).
    #[cfg(test)]
    pub(crate) fn load_generation(&self) -> u64 {
        self.load_generation
    }

    /// The page on screen: its offset, size and cursor.
    pub fn page_window(&self) -> Option<&PageWindow> {
        self.window.as_ref()
    }

    pub fn page_limit(&self) -> usize {
        self.page_limit
    }

    pub fn total_rows(&self) -> Option<u64> {
        self.total_rows
    }

    /// The SQL of the page on screen (`tab.sql`).
    pub fn sql(&self) -> &str {
        &self.sql
    }

    pub fn where_input(&self) -> Option<&str> {
        self.where_input.as_deref()
    }

    pub fn order_by_input(&self) -> Option<&str> {
        self.order_by_input.as_deref()
    }

    pub fn db_type(&self) -> Option<DatabaseType> {
        effective_db_type(self.connection.as_ref())
    }

    /// The key the pages seek by, when keyset paging applies to this table.
    pub fn keyset_key(&self) -> Option<KeysetKey> {
        let config = self.connection.as_ref();
        keyset_key(self.db_type(), config.and_then(|c| c.driver_profile.as_deref()), None, &self.meta)
    }

    /// Whether the pages are fetched with keyset ordering now (a key and no custom ORDER BY).
    pub fn uses_keyset(&self) -> bool {
        uses_keyset(self.keyset_key().as_ref(), self.order_by_input.as_deref())
    }

    /// Whether the page at `offset` is fetched by keyset. The mode is chosen when page 1 of a load
    /// is fetched (a fresh load: open, new conditions, offset 0, i.e. also a Refresh of page 1 and a
    /// new page size) and kept for the later pages of that load, so a key that arrives with the
    /// background metadata never switches the ordering between two pages.
    fn keyset_for(&self, offset: usize, intent: LoadIntent) -> bool {
        let fresh = matches!(intent, LoadIntent::Open | LoadIntent::Conditions) || offset == 0;
        match self.paging_keyset {
            Some(mode) if !fresh => mode && self.keyset_key().is_some(),
            _ => self.uses_keyset(),
        }
    }

    /// `:editable` of the data grid (`CA:2341`): `!tableMetaPending && isTableDataEditable(...)`.
    pub fn editable(&self) -> bool {
        !self.meta_pending && is_table_data_editable(self.db_type(), &self.meta.primary_keys, self.meta.table_type())
    }

    /// `pendingDataChangeCount` for the P2.7 tab marker (`DG:3750-3758`): the grid's
    /// `pendingChangeCount` (the surface re-renders on every `PendingChanged`).
    pub fn pending_data_change_count(&self, cx: &App) -> usize {
        self.grid.as_ref().map_or(0, |grid| grid.read(cx).pending().count())
    }

    /// `tabDisplayTitle`'s data branch (`tabPresentation.ts:87-91`): the table name, with
    /// `@database` (and `.schema` when it differs from the database) unless titles are compact.
    pub fn title(&self, compact: bool, cx: &App) -> SharedString {
        let table = &self.meta.table_name;
        if compact {
            return table.clone().into();
        }
        let database = self.database_display_name(cx);
        match self.meta.schema.as_deref().filter(|schema| !schema.is_empty() && *schema != self.target.database) {
            Some(schema) => format!("{table}@{database}.{schema}").into(),
            None => format!("{table}@{database}").into(),
        }
    }

    /// `databaseDisplayNameForTab` (`tabPresentation.ts:56-62`).
    pub fn database_display_name(&self, cx: &App) -> String {
        let database = &self.target.database;
        match self.connection.as_ref().map(|config| config.db_type.as_str()) {
            Some("redis") if !database.is_empty() => format!("db{database}"),
            Some("jdbc") if database.is_empty() => self
                .connection
                .as_ref()
                .and_then(|config| config.driver_label.clone())
                .unwrap_or_else(|| "JDBC".to_owned()),
            _ if database.is_empty() => translate(cx, "editor.noDatabase", &[]),
            _ => database.clone(),
        }
    }

    /// What the open policy reads of this tab.
    pub fn tab_info(&self) -> DataTabInfo {
        DataTabInfo {
            id: self.tab_id.clone(),
            is_data: true,
            connection_id: self.target.connection_id.clone(),
            database: self.target.database.clone(),
            catalog: self.target.catalog.clone(),
            schema: self.target.schema.clone(),
            title: self.target.table_name.clone(),
            meta: Some(TabMetaIdentity {
                table_name: self.meta.table_name.clone(),
                schema: self.meta.schema.clone(),
                catalog: self.meta.catalog.clone(),
            }),
            pinned: false,
            is_executing: self.loading,
            is_cancelling: false,
            is_explaining: false,
            has_txn_session: false,
            pending_changes: 0,
            has_draft: false,
            has_result: self.grid.is_some() || self.pending_source.is_some(),
            result_is_error: self.error,
            has_results: false,
        }
    }

    // ---- setup ----

    /// The tab's saved connection (name, dialect, driver profile).
    pub fn set_connection(&mut self, connection: Option<ConnectionConfig>, cx: &mut Context<Self>) {
        self.connection = connection;
        cx.notify();
    }

    /// `resetReusedDataTabState` (`SO:150-173`): the WHERE and ORDER BY inputs, the sort, the
    /// page and the total go; a load in flight is dropped.
    pub fn reset_for_reuse(&mut self, cx: &mut Context<Self>) {
        self.where_input = None;
        self.order_by_input = None;
        self.window = None;
        self.paging_keyset = None;
        if let Some(grid) = self.grid.clone() {
            grid.update(cx, |grid, cx| grid.reset_condition_inputs(cx));
        }
        self.page_limit = editor_settings(cx).table_open_page_size();
        self.total_rows = None;
        self.total_loading = false;
        self.count_generation += 1;
        self.load_generation += 1;
        self.set_loading(false, cx);
        cx.notify();
    }

    /// Points a reused tab at another table (`SO:200-206`): reset, new identity and placeholder
    /// metadata; a metadata answer for the old table is dropped.
    pub fn retarget(&mut self, target: DataTabTarget, node: TreeNode, cx: &mut Context<Self>) {
        self.reset_for_reuse(cx);
        self.table_type = node_table_type(&node);
        self.meta = Arc::new(placeholder_meta(&target, &self.table_type));
        self.meta_loaded_at = None;
        self.meta_generation += 1;
        self.meta_task = None;
        self.target = target;
        self.node = node;
        self.revision += 1;
        cx.notify();
    }

    /// Whether a tab of the same table that is activated again needs its metadata refreshed
    /// (`dataTabMetadataNeedsRefresh`, `SO:190`).
    pub fn metadata_needs_refresh(&self) -> bool {
        match self.meta_loaded_at {
            Some(at) if !self.meta.columns.is_empty() => {
                at.elapsed() >= Duration::from_millis(TABLE_METADATA_CACHE_TTL_MS)
            }
            _ => true,
        }
    }

    /// An activated same-table tab with stale metadata (`SO:187-196`): refresh it in the
    /// background, pending while there are no real columns.
    pub fn refresh_metadata_in_background(&mut self, cx: &mut Context<Self>) {
        if self.meta.columns.is_empty() {
            self.meta_pending = true;
        }
        let task = self.load_meta(false, cx);
        self.meta_task = Some(task);
    }

    /// The `force: true` metadata load of `onStructureEditorSaved` (`NT:403-427`) after another tab
    /// changed this table's structure: the columns and keys load again and land without reloading the
    /// page (a failure toasts, `NT:428-430`). The caller has already invalidated the table's cached
    /// metadata (R11), so tabs of the same scope share one load. Resolves when the answer was applied.
    pub fn reload_metadata_forced(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.forced_meta_reloads += 1;
        self.load_meta(true, cx)
    }

    /// How many [`Self::reload_metadata_forced`] calls this tab had.
    pub fn forced_metadata_reloads(&self) -> usize {
        self.forced_meta_reloads
    }

    // ---- metadata ----

    fn meta_request(&self) -> Option<TableMetaRequest> {
        let config = self.connection.as_ref()?;
        let db_type = self.db_type();
        let schema = object_tree_query_schema(config, &self.target.database, self.target.schema.as_deref());
        let driver_profile = config
            .driver_profile
            .clone()
            .filter(|profile| !profile.is_empty())
            .unwrap_or_else(|| config.db_type.as_str().to_owned());
        Some(TableMetaRequest {
            connection_id: self.target.connection_id.clone(),
            database: self.target.database.clone(),
            schema,
            table_name: self.target.table_name.clone(),
            table_type: Some(self.table_type.clone()),
            db_type,
            driver_profile: Some(driver_profile),
            catalog: self.target.catalog.clone(),
        })
    }

    /// `refreshTableMetaInBackground` (`SO:87-147`): loads through the shared cache on the
    /// runtime; the answer lands only if the tab still shows the table (`canApplyDataTabMetadata`)
    /// under the same generation. A failure keeps the row identity unknown (pending stays) and,
    /// for a refresh, toasts (`UA:263-266`). The task resolves when the answer was applied.
    fn load_meta(&mut self, toast_failure: bool, cx: &mut Context<Self>) -> Task<()> {
        let Some(request) = self.meta_request() else { return Task::ready(()) };
        let Some(services) = cx.try_global::<Services>().cloned() else { return Task::ready(()) };
        let cache = cx.default_global::<TableMetaCache>().clone();
        let generation = self.meta_generation;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let answer = cache.load(&services, request).await;
            let _ = this.update(cx, |this, cx| this.apply_meta(generation, &target, answer, toast_failure, cx));
        })
    }

    fn apply_meta(
        &mut self,
        generation: u64,
        target: &DataTabTarget,
        answer: Result<(Arc<TableMeta>, CacheStatus), String>,
        toast_failure: bool,
        cx: &mut Context<Self>,
    ) {
        if self.closed || generation != self.meta_generation || &self.target != target {
            return;
        }
        match answer {
            Ok((loaded, _)) => {
                let meta = to_data_tab_meta(&loaded, Some(self.target.schema.clone()));
                self.meta = Arc::new(meta);
                self.meta_pending = false;
                self.meta_loaded_at = Some(Instant::now());
                self.push_source_meta(cx);
            }
            Err(message) => {
                if toast_failure {
                    Toast::show(message.into(), META_FAILED_TOAST, cx);
                }
            }
        }
        cx.notify();
    }

    /// The grid's header metadata follows newly landed table metadata (`columnTypeMap`, comments,
    /// index icons) without reloading the rows.
    fn push_source_meta(&mut self, cx: &mut Context<Self>) {
        let Some(grid) = self.grid.clone() else { return };
        let source = {
            let grid = grid.read(cx);
            self.grid_source(grid.result().clone())
        };
        grid.update(cx, |grid, cx| grid.set_source(source, cx));
    }

    // ---- open ----

    /// The open flow after `ensureConnected` (`SO:237-396`): cached metadata first (shared cache,
    /// 30 s); without it the placeholder and `tableMetaPending`; MySQL and PostgreSQL wait for
    /// the metadata before the SQL is built, Dameng loads it after the page, every other type in
    /// the background. Then page one at `tableOpenPageSize`.
    ///
    /// First the connection's identifier quote: Vue awaits `refreshConnectionIdentifierQuote`
    /// inside `connect` (`connectionStore.ts:3924`, `:4181`), so no statement of the tab is built
    /// before it is known. A connection that needs the server's answer (Kingbase, Spanner,
    /// GBase 8s, auto-style GaussDB, some JDBC) asks it here; a failed answer leaves the dialect
    /// default (`.catch(() => undefined)`, `connectionStore.ts:800`).
    pub fn open(&mut self, cx: &mut Context<Self>) -> Task<()> {
        use crate::connections::identifier_quote::{
            connection_identifier_quote, resolve_identifier_quote, should_load_identifier_quote,
        };
        let config = self.connection.clone();
        let services = cx.try_global::<Services>().cloned();
        let fetch = config.as_ref().is_some_and(should_load_identifier_quote);
        let (Some(services), true) = (services, fetch) else {
            self.identifier_quote = connection_identifier_quote(config.as_ref());
            return self.open_page(cx);
        };
        self.load_generation += 1;
        let generation = self.load_generation;
        self.set_loading(true, cx);
        cx.spawn(async move |this, cx| {
            let quote = resolve_identifier_quote(services, config).await;
            let page = this.update(cx, |this, cx| {
                if this.closed || generation != this.load_generation {
                    return None;
                }
                this.identifier_quote = quote;
                Some(this.open_page(cx))
            });
            if let Ok(Some(page)) = page {
                page.await;
            }
        })
    }

    fn open_page(&mut self, cx: &mut Context<Self>) -> Task<()> {
        // `tab.result = undefined` (`SO:238-243`): the grid unmounts until the page arrives.
        self.grid = None;
        self._grid_subscription = None;
        self.pending_source = None;
        self.error = false;
        self.meta_generation += 1;
        self.page_limit = editor_settings(cx).table_open_page_size();
        let cached = self
            .meta_request()
            .and_then(|request| {
                cx.try_global::<TableMetaCache>().and_then(|cache| cache.cached(&request, Instant::now()))
            })
            .filter(|meta| !meta.columns.is_empty());
        let reuse_tab_meta = cached.is_none()
            && !self.meta.columns.is_empty()
            && self.meta.table_name == self.target.table_name
            && self.meta.schema == self.target.schema
            && !self.metadata_needs_refresh();
        if let Some(meta) = cached {
            self.meta = Arc::new(to_data_tab_meta(&meta, Some(self.target.schema.clone())));
            self.meta_loaded_at = Some(Instant::now());
            self.meta_pending = false;
        } else if !reuse_tab_meta {
            self.meta = Arc::new(placeholder_meta(&self.target, &self.table_type));
            self.meta_pending = true;
        }
        let has_meta = !self.meta_pending;
        let effective = self.db_type();
        let limit = self.page_limit;
        if has_meta {
            return self.load(0, limit, LoadIntent::Open, cx);
        }
        match effective {
            Some(DatabaseType::Mysql | DatabaseType::Postgres) => {
                // `await metadataRefresh` (`SO:337-339`), then build the SQL with the columns.
                self.set_loading(true, cx);
                let meta = self.load_meta(false, cx);
                let generation = self.meta_generation;
                cx.spawn(async move |this, cx| {
                    meta.await;
                    let task = this.update(cx, |this, cx| {
                        (generation == this.meta_generation).then(|| this.load(0, limit, LoadIntent::Open, cx))
                    });
                    if let Ok(Some(task)) = task {
                        task.await;
                    }
                })
            }
            Some(DatabaseType::Dameng) => {
                // Dameng metadata calls stay serialized behind the table query (`SO:318-319, 393-396`).
                let page = self.load(0, limit, LoadIntent::Open, cx);
                cx.spawn(async move |this, cx| {
                    page.await;
                    let meta = this.update(cx, |this, cx| this.load_meta(false, cx));
                    if let Ok(meta) = meta {
                        meta.await;
                    }
                })
            }
            _ => {
                let meta = self.load_meta(false, cx);
                self.meta_task = Some(meta);
                self.load(0, limit, LoadIntent::Open, cx)
            }
        }
    }

    /// The connection did not open (`ensureConnected` threw, `SO:397-405`): the error result.
    pub fn show_error(&mut self, message: &str, cx: &mut Context<Self>) {
        self.load_generation += 1;
        self.set_loading(false, cx);
        self.apply_error(message, cx);
    }

    // ---- paging ----

    fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.loading != loading {
            self.loading = loading;
            cx.emit(TableDataEvent::ExecutionStateChanged);
            cx.notify();
        }
    }

    fn select_input<'a>(
        &'a self,
        config: Option<&'a ConnectionConfig>,
        include_database_name: bool,
    ) -> TableSelectInput<'a> {
        TableSelectInput {
            db_type: self.db_type(),
            driver_profile: config.and_then(|config| config.driver_profile.as_deref()),
            identifier_quote: self.identifier_quote.as_deref(),
            meta: &self.meta,
            include_database_name,
            where_input: self.where_input.as_deref(),
            order_by: self.order_by_input.as_deref(),
        }
    }

    /// The SQL of the page at `offset` / `limit` as [`Self::load`] would send it, and its request.
    pub fn page_sql(&self, offset: usize, limit: usize, intent: LoadIntent, cx: &App) -> (String, PageRequest) {
        let keyset = self.keyset_for(offset, intent);
        let key = self.keyset_key().filter(|_| keyset);
        let request = match intent {
            LoadIntent::Open | LoadIntent::Conditions => PageRequest::offset(0, limit),
            LoadIntent::Page | LoadIntent::Refresh => next_request(self.window.as_ref(), offset, limit, keyset),
        };
        let include_database_name = editor_settings(cx).strict_true("generateSqlIncludeDatabaseName");
        let input = self.select_input(self.connection.as_ref(), include_database_name);
        (build_page_sql(&input, key.as_ref(), &request), request)
    }

    /// Builds the SQL of the page and executes it (`buildTableSql` + `executeTabSql` with
    /// `pagination { limit, offset }`, `UA:299-306, 488-500`). A newer load, a retarget or a
    /// close drops the answer. The task resolves when the answer was applied (or dropped).
    pub fn load(&mut self, offset: usize, limit: usize, intent: LoadIntent, cx: &mut Context<Self>) -> Task<()> {
        if self.closed {
            return Task::ready(());
        }
        let limit = limit.max(1);
        let (sql, request) = self.page_sql(offset, limit, intent, cx);
        self.paging_keyset = Some(self.keyset_for(offset, intent));
        self.load_generation += 1;
        let generation = self.load_generation;
        self.page_limit = limit;
        self.sql = sql.clone();
        if intent != LoadIntent::Page {
            // No `preserveTotalRowCountDuringExecution` outside paging (`QS:6705-6707`).
            self.total_rows = None;
            self.total_loading = false;
            self.count_generation += 1;
        }
        self.set_loading(true, cx);
        let settings = editor_settings(cx);
        let req = ExecuteRequest {
            tab_id: self.tab_id.clone(),
            target: QueryTarget {
                connection_id: self.target.connection_id.clone(),
                database: self.target.database.clone(),
                schema: None,
                catalog: self.meta.catalog.clone().or_else(|| self.target.catalog.clone()),
            },
            sql,
            source_offset: None,
            page_limit: limit,
            page_offset: request.offset,
            max_rows: None,
            global_timeout_secs: global_timeouts(&settings).query_secs,
            timeout_inherit: inheritance_for(&self.target.connection_id, &settings).query,
            continue_on_error: false,
            txn: TxnMode::Auto,
        };
        let page = TableDataPage { key_columns: self.meta.primary_keys.clone() };
        let executor = self.executor.clone();
        // Callers detach the task (dropping it would stop waiting for the answer, not the query).
        cx.spawn(async move |this, cx| {
            let response = executor.execute_table_data(Executor::execution_id(), req, page).await;
            let _ = this.update(cx, |this, cx| this.finish_load(generation, request, response, cx));
        })
    }

    /// The grid footer's page (`onPaginate`).
    pub fn paginate(&mut self, offset: usize, limit: usize, cx: &mut Context<Self>) -> Task<()> {
        self.load(offset, limit, LoadIntent::Page, cx)
    }

    /// `onToolbarRefresh` -> `onReloadData` for a data tab (`DG:4102-4114`, `UA:215-315`): the
    /// page on screen again at its offset and size (pending edits are dropped by Task 6, dirty
    /// inputs reset to page one in Task 3). Stale or missing metadata is reloaded in the background
    /// (`UA:252-296`).
    pub fn refresh(&mut self, cx: &mut Context<Self>) -> Task<()> {
        if self.metadata_needs_refresh() {
            if self.meta.columns.is_empty() {
                self.meta_pending = true;
            }
            let task = self.load_meta(true, cx);
            self.meta_task = Some(task);
        }
        let (offset, limit) = match &self.window {
            Some(window) => (window.offset(), window.limit()),
            None => (0, self.page_limit),
        };
        self.load(offset, limit, LoadIntent::Refresh, cx)
    }

    /// `refreshData` (`F5`, `ContentArea.vue:987-1010`): the grid's `onToolbarRefresh` (which keeps
    /// the selection over the new rows and emits the reload), or before a grid exists
    /// `reloadUnavailableDataTab`.
    pub fn refresh_data(&mut self, cx: &mut Context<Self>) {
        match self.grid.clone() {
            Some(grid) => grid.update(cx, |grid, cx| grid.refresh(cx)),
            None => self.refresh(cx).detach(),
        }
    }

    /// New WHERE / ORDER BY inputs (`applyWhereFilter` / `applyOrderBySearch`): page one. A
    /// custom ORDER BY switches the tab to Vue's OFFSET paging; clearing it returns to keyset.
    /// The WHERE input is combined with the keyset predicate as `(<where>) AND (<seek>)`.
    pub fn apply_conditions(
        &mut self,
        where_input: Option<String>,
        order_by: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        self.where_input = where_input.filter(|text| !text.trim().is_empty());
        self.order_by_input = order_by.filter(|text| !text.trim().is_empty());
        self.window = None;
        let limit = self.page_limit;
        self.load(0, limit, LoadIntent::Conditions, cx)
    }

    /// Sort Database Ascending / Descending / Clear Sort on a data tab (`onSort`, mode `database`,
    /// `useDataGridActions.ts:520-536`): `ORDER BY <quoted column> ASC|DESC` (Neo4j `n.` prefix), page
    /// one, and the ORDER BY input shows the clause (empty again on Clear). The WHERE input stays as
    /// typed. Like any custom ORDER BY it switches paging to OFFSET.
    pub fn sort_database(
        &mut self,
        column: &str,
        direction: Option<crate::grid::SortDir>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        // `quoteTableDataIdentifier(.., connectionIdentifierQuote(tab.connectionId))` (`useDataGridActions.ts:73`).
        let clause = database_sort_order_by(self.db_type(), column, direction, self.identifier_quote.as_deref());
        let where_input = self.grid.as_ref().map(|grid| grid.read(cx).condition_inputs(cx).0);
        if let Some(grid) = self.grid.clone() {
            let text = clause.clone().unwrap_or_default();
            grid.update(cx, |grid, cx| {
                grid.sync_condition_inputs(None, Some(&text), cx);
                // The tab's own run: the inputs count as applied.
                grid.mark_conditions_applied();
            });
        }
        let where_input = where_input.or_else(|| self.where_input.clone());
        self.apply_conditions(where_input, clause, cx)
    }

    /// `executeTabSql`'s answer for a data tab (`QS:6690-6787`): the page goes into the grid with
    /// its offset and size; a short page proves the total (`exactTotalFromIncompletePage`),
    /// otherwise `autoCalculateTotalRows` counts in the background; a failure is `toErrorResult`.
    fn finish_load(
        &mut self,
        generation: u64,
        request: PageRequest,
        response: ExecuteResponse,
        cx: &mut Context<Self>,
    ) {
        if self.closed || generation != self.load_generation {
            return;
        }
        self.set_loading(false, cx);
        let i18n = cx.try_global::<I18n>().cloned();
        let t = move |key: &str, args: &[(&str, &str)]| match &i18n {
            Some(i18n) => i18n.translate(key, args),
            None => key.to_owned(),
        };
        if response.missing_database {
            self.apply_error(&t("editor.selectDatabaseRequired", &[]), cx);
            return;
        }
        let ExecuteResponse { outcome, exact_total, frontend_timeout_secs, .. } = response;
        let results = match outcome {
            Ok(results) => results,
            Err(error) => {
                let message = match frontend_timeout_secs {
                    Some(seconds) => t("editor.queryTimeoutError", &[("seconds", &seconds.to_string())]),
                    None => crate::i18n::backend_errors::translate_any_backend_error(&t, &error, None),
                };
                self.apply_error(&message, cx);
                return;
            }
        };
        if let Some(failed) = results.iter().find(|item| item.execution_error) {
            let raw = failed.result.rows.cell(0, 0).map(|cell| match cell {
                crate::grid::CellRef::Str(text) => text.to_owned(),
                crate::grid::CellRef::Null => String::new(),
                other => other.to_value().to_string(),
            });
            let message = match &failed.error {
                Some(error) => {
                    crate::i18n::backend_errors::translate_structured_backend_error(&t, error, raw.as_deref())
                }
                None => raw.unwrap_or_default(),
            };
            self.apply_error(&message, cx);
            return;
        }
        let Some(item) = results.into_iter().next() else {
            self.apply_error(&t("grid.queryError", &[]), cx);
            return;
        };
        let result = item.result;
        // A Previous seek that finds fewer than a page before the first key (rows there were
        // deleted, perhaps by this tab's own save): those are the table's first rows, not page
        // `offset / limit`, and the short page proves no total. Page 1 again, by OFFSET.
        if matches!(request.cursor, PageCursor::Before(_)) && result.rows.len() < request.limit {
            self.load(0, request.limit, LoadIntent::Page, cx).detach();
            return;
        }
        self.error = false;
        let key = self.keyset_key().filter(|_| self.paging_keyset.unwrap_or_else(|| self.uses_keyset()));
        self.window = Some(window_for(&result, key.as_ref(), request));
        match exact_total {
            Some(total) => {
                self.count_generation += 1;
                self.total_loading = false;
                self.total_rows = Some(total as u64);
            }
            None => self.auto_count(result.rows.len(), cx),
        }
        self.show_result(result, cx);
    }

    fn apply_error(&mut self, message: &str, cx: &mut Context<Self>) {
        self.error = true;
        self.window = None;
        let set = ResultSet::error_result(message, None);
        self.show_result(set.result.clone(), cx);
    }

    fn grid_source(&self, result: Arc<CompactResult>) -> GridSource {
        let header_meta =
            (!self.meta.columns.is_empty() && !self.error).then(|| self.meta.header_meta(&result.columns));
        let layout_scope = crate::grid::scope_key(&crate::grid::LayoutScope {
            connection_id: &self.target.connection_id,
            database: &self.target.database,
            schema: "",
            context: GridContext::TableData.as_str(),
            table_schema: self.meta.schema.as_deref().unwrap_or(""),
            table_name: &self.meta.table_name,
            sql: &self.sql,
            columns: &result.columns,
            source_columns: &[],
        });
        let (offset, limit) = match &self.window {
            Some(window) => (window.offset(), window.limit()),
            None => (0, self.page_limit),
        };
        // `:editable` + `:table-meta` (`CA:2341-2343`): the save target once the row identity is known.
        let edit = (self.editable() && !self.error).then(|| {
            EditTarget::new(
                self.meta.clone(),
                self.db_type(),
                self.connection.as_ref().and_then(|config| config.driver_profile.clone()),
                self.identifier_quote.clone(),
                self.target.connection_id.clone(),
                &result.columns,
                None,
                true,
                true,
            )
        });
        GridSource {
            edit,
            db_type: self.db_type(),
            header_meta,
            page_offset: offset,
            page_size: limit,
            all_rows_loaded: false,
            layout_scope: Some(layout_scope),
            width_cache_key: Some(self.tab_id.clone()),
            sql: self.sql.clone(),
            context: GridContext::TableData,
            revision: self.revision,
            ..GridSource::new(result)
        }
    }

    /// The new result goes into the grid (`set_source` keeps its column state), or waits for the
    /// next frame when the grid has to be made.
    fn show_result(&mut self, result: Arc<CompactResult>, cx: &mut Context<Self>) {
        let source = self.grid_source(result);
        match self.grid.clone() {
            Some(grid) => grid.update(cx, |grid, cx| grid.set_source(source, cx)),
            None => self.pending_source = Some(source),
        }
        cx.notify();
    }

    // ---- count ----

    /// `buildDataGridCountSql` of the table with the WHERE input (`DG:3420-3438`, `QS:6725-6740`).
    pub fn count_sql(&self) -> String {
        build_data_grid_count_sql(DataGridCountSqlOptions {
            database_type: self.db_type(),
            identifier_quote: self.identifier_quote.clone(),
            catalog: self.meta.catalog.clone(),
            database: Some(self.meta.database.clone()),
            schema: self.meta.schema.clone(),
            table_name: self.meta.table_name.clone(),
            where_input: self.where_input.as_deref().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned),
            count_hint: None,
        })
    }

    fn count_target(&self) -> QueryTarget {
        // `schema: props.context === "table-data" ? undefined : ...` (`DG:3436`).
        QueryTarget {
            connection_id: self.target.connection_id.clone(),
            database: self.target.database.clone(),
            schema: None,
            catalog: self.meta.catalog.clone().or_else(|| self.target.catalog.clone()),
        }
    }

    /// The footer's "(count total rows)" and the last-page count (`calculateTotalRowCount`,
    /// `lastPage`, `DG:3342-3469`) through P2.4's [`Executor::count`] on its isolated session.
    pub fn count_total_rows(&mut self, cx: &mut Context<Self>) -> Task<Result<Option<u64>, String>> {
        if self.closed {
            return Task::ready(Ok(None));
        }
        let (sql, target, tab_id) = (self.count_sql(), self.count_target(), self.tab_id.clone());
        let settings = editor_settings(cx);
        let (timeout, inherit) =
            (global_timeouts(&settings).query_secs, inheritance_for(&self.target.connection_id, &settings).query);
        let executor = self.executor.clone();
        cx.spawn(async move |this, cx| {
            let answer = executor.count(&target, &sql, &tab_id, None, timeout, inherit).await;
            match this.read_with(cx, |this, _| this.closed) {
                Ok(false) => answer,
                _ => Ok(None),
            }
        })
    }

    /// `loadServerFilterValues`' query (`CF:248-252`): the distinct values SQL runs as written with
    /// `maxRows = fetchSize = pageSize = 1000`, on the tab's connection.
    pub fn distinct_values(
        &mut self,
        sql: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<crate::grid::filter::ColumnValues, String>> {
        if self.closed {
            return Task::ready(Err(String::new()));
        }
        let settings = editor_settings(cx);
        let limit = crate::grid::filter::column_popover::SERVER_VALUE_LIMIT;
        let req = ExecuteRequest {
            tab_id: self.tab_id.clone(),
            target: self.count_target(),
            sql,
            source_offset: None,
            page_limit: limit,
            page_offset: 0,
            max_rows: Some(limit),
            global_timeout_secs: global_timeouts(&settings).query_secs,
            timeout_inherit: inheritance_for(&self.target.connection_id, &settings).query,
            continue_on_error: false,
            txn: TxnMode::Auto,
        };
        let executor = self.executor.clone();
        let missing_database = translate(cx, "editor.selectDatabaseRequired", &[]);
        cx.spawn(async move |_, _| {
            let response = executor.execute_table_data(Executor::execution_id(), req, TableDataPage::default()).await;
            if response.missing_database {
                return Err(missing_database);
            }
            let mut results = response.outcome.map_err(|error| crate::query::executor::error_message(&error))?;
            let first = results.drain(..).next().ok_or_else(String::new)?;
            if first.execution_error {
                return Err(first
                    .error
                    .map(|error| error.detail().unwrap_or(error.code()).to_string())
                    .unwrap_or_default());
            }
            let result = first.result;
            let rows = (0..result.rows.len())
                .map(|row| {
                    let value = result.rows.value(row, 0).unwrap_or(serde_json::Value::Null);
                    let count = result.rows.value(row, 1).and_then(|count| match count {
                        serde_json::Value::Number(number) => {
                            number.as_i64().or_else(|| number.as_f64().map(|f| f as i64))
                        }
                        serde_json::Value::String(text) => {
                            text.parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| f as i64)
                        }
                        _ => None,
                    });
                    (value, count)
                })
                .collect();
            Ok(crate::grid::filter::ColumnValues { rows, limited: result.truncated || result.rows.len() >= limit })
        })
    }

    /// What the grid's filters need of this table (`tableMeta`, `connectionId`, `cacheKey`).
    fn filter_setup(&self) -> crate::grid::filter::FilterSetup {
        use crate::grid::filter::{persistence, rules::FilterColumn, FilterSetup, FilterTable};
        let meta = &self.meta;
        let columns: Vec<FilterColumn> = meta
            .columns
            .iter()
            .map(|column| FilterColumn {
                name: column.name.clone(),
                info: Some(dbx_core::data_grid_sql::DataGridColumnInfo {
                    name: column.name.clone(),
                    data_type: column.data_type.clone(),
                    is_nullable: column.is_nullable,
                    is_primary_key: column.is_primary_key,
                    column_default: column.column_default.clone(),
                    extra: column.extra.clone(),
                }),
            })
            .collect();
        let names: Vec<&str> = columns.iter().map(|column| column.name.as_str()).collect();
        let table_schema = meta.schema.as_deref().unwrap_or("");
        FilterSetup {
            db_type: self.db_type(),
            driver_profile: self.connection.as_ref().and_then(|config| config.driver_profile.clone()),
            identifier_quote: self.identifier_quote.clone(),
            cache_key: persistence::cache_key(
                Some(&self.tab_id),
                &self.target.connection_id,
                &self.target.database,
                "table-data",
                table_schema,
                &meta.table_name,
            ),
            scope_key: persistence::scope_key(
                &self.target.connection_id,
                &self.target.database,
                "",
                "table-data",
                table_schema,
                &meta.table_name,
                &names,
            ),
            table: Some(FilterTable {
                catalog: meta.catalog.clone(),
                database: Some(meta.database.clone()),
                schema: meta.schema.clone(),
                table_name: meta.table_name.clone(),
            }),
            values: self.table_meta().is_some().then(|| self.filter_values.clone()),
            columns,
        }
    }

    /// `countQueryTotalRowsInBackground` for a data tab (`QS:6742-6787`): with
    /// `autoCalculateTotalRows` on, after a page whose total is not known yet.
    fn auto_count(&mut self, rows: usize, cx: &mut Context<Self>) {
        if rows == 0 || !editor_settings(cx).auto_calculate_total_rows() {
            return;
        }
        self.count_generation += 1;
        let generation = self.count_generation;
        self.total_loading = true;
        let count = self.count_total_rows(cx);
        cx.spawn(async move |this, cx| {
            let answer = count.await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.count_generation {
                    return;
                }
                this.total_loading = false;
                if let Ok(Some(total)) = answer {
                    this.total_rows = Some(total);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- close ----

    /// `closeTab`: answers in flight are dropped and the tab's client sessions closed.
    pub fn close(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.closed = true;
        self.load_generation += 1;
        self.meta_generation += 1;
        self.count_generation += 1;
        self.meta_task = None;
        let executor = self.executor.clone();
        let tab_id = self.tab_id.clone();
        let target = self.count_target();
        cx.spawn(async move |_, _| executor.close_client_sessions(&tab_id, &target).await)
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    // ---- grid ----

    /// Makes the grid for a result that arrived before it existed (the render does this; tests
    /// may call it without drawing).
    pub fn ensure_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.pending_source.take() else { return };
        // A data tab saves through the tab's executor and never has a manual transaction
        // (`CA:2330-2362` passes no `manual-transaction-session-id`).
        let binding = crate::grid::edit::save::SaveBinding::new(self.executor.clone());
        let grid = cx.new(|cx| {
            let mut grid = DataGrid::new(source, window, cx);
            grid.set_save_binding(Some(binding));
            grid
        });
        let subscription = cx.subscribe(&grid, |this, emitter, event: &DataGridEvent, cx| match event {
            DataGridEvent::Paginate { offset, limit } => this.paginate(*offset, *limit, cx).detach(),
            // Refresh, Mod+R and the auto-refresh tick: the grid emits the page on screen, or page
            // one when the WHERE / ORDER BY were edited and not applied (`DG:4106-4111`); then the
            // edited inputs are what loads (`currentWhereInput()`, `currentOrderBy()`).
            DataGridEvent::Reload { offset, .. } => {
                let (where_input, order_by) = emitter.read(cx).condition_inputs(cx);
                let same = |typed: &str, kept: &Option<String>| typed.trim() == kept.as_deref().unwrap_or("").trim();
                let edited = !same(&where_input, &this.where_input) || !same(&order_by, &this.order_by_input);
                let page_one_asked = *offset == 0 && this.window.as_ref().is_some_and(|window| window.offset() != 0);
                if edited || page_one_asked {
                    this.apply_conditions(Some(where_input), Some(order_by.trim().to_owned()), cx).detach()
                } else {
                    this.refresh(cx).detach()
                }
            }
            DataGridEvent::ApplyConditions { where_input, order_by } => {
                this.apply_conditions(Some(where_input.clone()), Some(order_by.trim().to_owned()), cx).detach()
            }
            // `onSort` for a data tab (`UA:520-536`).
            DataGridEvent::SortDatabase { column, direction, .. } => {
                this.sort_database(column, *direction, cx).detach()
            }
            // The footer counts through the count provider; the views are not a data tab's.
            // `tab.pendingDataChangeCount` follows (`DG:3750-3758`): the tab marker re-reads it.
            DataGridEvent::PendingChanged { .. } => cx.notify(),
            // `openTableStructureEditor` (`DG:10747-10750`): its own target, on `activeTableInfoTab`,
            // which starts as the `tableInfoActiveTab` setting (`DG:10045`); no table-info panel
            // changes it here (owner scope cut), so the setting is the value.
            DataGridEvent::EditTableStructure => this.request_grid_edit_structure(Some(table_info_active_tab(cx)), cx),
            DataGridEvent::CountTotalRows | DataGridEvent::SelectView(_) => {}
        });
        self.grid = Some(grid);
        self._grid_subscription = Some(subscription);
    }

    /// What the grid's Export menu reads of this tab (`connectionId`, `database`, `tableMeta`,
    /// `exportFileBaseName`).
    fn export_setup(&self) -> Arc<crate::grid::export::ExportSetup> {
        use crate::grid::export::{ExportSetup, ExportTable};
        let schema = self.meta.schema.clone().or_else(|| self.target.schema.clone());
        Arc::new(ExportSetup {
            connection_id: self.target.connection_id.clone(),
            database: self.target.database.clone(),
            schema: schema.clone(),
            catalog: self.meta.catalog.clone().or_else(|| self.target.catalog.clone()),
            db_type: self.db_type(),
            identifier_quote: self.identifier_quote.clone(),
            file_base_name: Some(self.target.table_name.clone()),
            table: Some(ExportTable {
                schema,
                name: self.meta.table_name.clone(),
                primary_keys: self.meta.primary_keys.clone(),
            }),
            ..ExportSetup::default()
        })
    }

    fn footer_props(&self) -> FooterProps {
        FooterProps {
            revision: self.revision,
            total_rows: self.total_rows,
            total_loading: self.total_loading,
            count: (!self.error).then(|| self.count_provider.clone()),
            has_page: !self.error,
            all_results: false,
            ..FooterProps::default()
        }
    }
}

impl Render for TableDataSurface {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_grid(window, cx);
        let theme = DbxTheme::get(cx);
        if let Some(grid) = self.grid.clone() {
            let (loading, footer) = (self.loading, self.footer_props());
            // `conditionHistoryScope` (`DG:1063-1068`) and `canUseWhereSearch` (the metadata is there).
            let usable = self.table_meta().is_some();
            let scope = OwnedConditionScope {
                connection_id: self.target.connection_id.clone(),
                database: self.target.database.clone(),
                schema: self.meta.schema.clone().or_else(|| self.target.schema.clone()).unwrap_or_default(),
                table: self.meta.table_name.clone(),
            };
            // `:export-file-base-name="activeTab.title"` and the table the whole-table export reads
            // (`CA:2358`): handed over again only when the metadata or the grid changed, so a view or
            // a keyless table exports the whole table too, not the rows on screen (P2.6 Task 7).
            let stale = self
                .export_for
                .as_ref()
                .is_none_or(|(id, meta)| *id != grid.entity_id() || !Arc::ptr_eq(meta, &self.meta));
            let export = stale.then(|| self.export_setup());
            let filter = self.filter_setup();
            if export.is_some() {
                self.export_for = Some((grid.entity_id(), self.meta.clone()));
            }
            grid.update(cx, |grid, cx| {
                grid.set_loading(loading, cx);
                grid.set_footer_props(footer, cx);
                grid.set_conditions(usable, scope, cx);
                grid.set_filter_setup(Some(filter), cx);
                if let Some(export) = export {
                    grid.set_export_setup(Some(export));
                }
            });
        }
        let header = self.render_header(window, cx);
        let body = match self.grid.clone() {
            Some(grid) => div().flex_1().min_h_0().child(grid).into_any_element(),
            None if self.loading => super::header::loading_state(&theme, cx).flex_1().min_h_0().into_any_element(),
            None => super::header::unavailable_state(&theme, cx).flex_1().min_h_0().into_any_element(),
        };
        v_flex()
            .id("table-data-surface")
            .debug_selector(|| "table-data-surface".into())
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .child(header)
            .child(body)
            // The header's overflow menu (`ToolbarOverflowMenu`, `CA:2311`) draws itself as an overlay.
            .children(self.overflow_menu_overlay())
    }
}

#[cfg(test)]
pub(crate) fn test_meta(keys: &[&str]) -> TableMeta {
    let columns = keys
        .iter()
        .map(|key| dbx_core::db::ColumnInfo {
            name: (*key).to_owned(),
            data_type: "integer".into(),
            is_primary_key: true,
            ..Default::default()
        })
        .chain(std::iter::once(dbx_core::db::ColumnInfo {
            name: "name".into(),
            data_type: "text".into(),
            is_nullable: true,
            ..Default::default()
        }))
        .collect();
    TableMeta {
        catalog: None,
        database: "main".into(),
        schema: Some("main".into()),
        table_name: "items".into(),
        table_type: "TABLE".into(),
        columns,
        indexes: Vec::new(),
        primary_keys: keys.iter().map(|key| (*key).to_owned()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_are_read_only() {
        let mut meta = test_meta(&["id"]);
        assert!(is_table_data_editable(Some(DatabaseType::Sqlite), &meta.primary_keys, meta.table_type()));
        meta.table_type = "VIEW".into();
        assert!(!is_table_data_editable(Some(DatabaseType::Sqlite), &meta.primary_keys, meta.table_type()));
    }

    #[test]
    fn node_table_type_follows_the_node() {
        let mut node: TreeNode =
            serde_json::from_value(serde_json::json!({"id": "t", "label": "t", "type": "view"})).unwrap();
        assert_eq!(node_table_type(&node), "VIEW");
        node.node_type = NodeType::Table;
        assert_eq!(node_table_type(&node), "TABLE");
        node.table_type = Some("SYSTEM TABLE".into());
        assert_eq!(node_table_type(&node), "SYSTEM TABLE");
    }
}
