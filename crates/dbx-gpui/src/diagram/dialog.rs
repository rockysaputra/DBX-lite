//! The ER diagram dialog (`SchemaDiagramDialog.vue`, "SDD"; plan P4.5 Task 5): the state, the load flow, the
//! derived sets, the actions and the shell. The toolbar is `toolbar.rs`, the schema multi-select
//! `schema_select.rs`; the canvas is [`DiagramCanvas`] (Task 4). Tasks 6 and 7 fill the slots in
//! `layers_panel.rs`, `minimap.rs`, `zoom_controls.rs` and `export_save.rs`.
//!
//! The load chain (`initialize` -> databases -> schemas -> `loadDiagram`, `SDD:1240-1346`, `:1381-1471`,
//! `:1613-1648`) is one task per start: every start begins a [`Sequencer`] id, the metadata calls run on
//! `services::runtime()` through the backend, and a result is applied only while its id is current.
//! Closing the dialog bumps the sequencer, so a running load issues no further batch and lands nowhere.
//! Logs carry ids and counts only.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, AnyElement, AnyWindowHandle, App, AsyncWindowContext, Bounds, ClipboardItem, Context, Entity,
    EventEmitter, FontWeight, Pixels, SharedString, Subscription, Task, WeakEntity, Window,
};

use super::canvas::{DiagramCanvas, DiagramCanvasEvent, DiagramScene};
use super::history::DiagramHistory;
use super::layers_panel::LayersUi;
use super::layout::{
    apply_initial_layout, dialog_table_heights, fill_missing_table_positions, is_canvas_visible_table,
    is_table_canvas_visible, size_layer_to_fit, InitialLayoutInput, Positions,
};
use super::loader::{load_diagram, DiagramLoadRequest, LoadEnd, LoadProgress, LoadedDiagram};
use super::minimap::MinimapState;
use super::model::{
    build_diagram_join_sql, build_diagram_relationships, filter_diagram_tables, CustomRelationship, DiagramLayer,
    DiagramRelationship, DiagramTable, JoinSqlOptions,
};
use super::schema_select::{SchemaSelect, SchemaSelectEvent};
use super::scope::DiagramBackend;
use super::storage::{
    effective_schema_key, has_usable_persisted_positions, load_custom_relationships, load_layers, load_positions,
    rewrite_layer_table_names_for_multi_schema, save_layers, save_positions, DiagramScope,
};
use super::zoom_controls::FullscreenState;
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::spinner;
use crate::settings::SettingsStore;
use crate::sidebar::layout::SidebarLayout;
use crate::sidebar::tables::is_schema_aware;
use crate::structure::metadata::Sequencer;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::connection_select::{ConnectionSelect, ConnectionSelectEvent, GAP_DATABASE_EXPORT};
use crate::widgets::danger_confirm::{enqueue_danger_confirm, DangerConfirm, DangerConfirmEvent};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::metrics::{ds, ds_px};
use crate::workspace::title_bar::Toast;

/// `width: 94vw`, `height: 86vh` (`SDD:1680-1685`).
const WIDTH_SHARE: f32 = 0.94;
const HEIGHT_SHARE: f32 = 0.86;
/// `toast(.., 5000)`: every error and `diagram.partialError`.
const ERROR_TOAST_MS: u64 = 5_000;
/// `toast(t("diagram.noJoinSql"), 3000)`.
const NO_JOIN_SQL_TOAST_MS: u64 = 3_000;
/// `toast(t("grid.copied"))`: the default duration (`useToast`).
const DEFAULT_TOAST_MS: u64 = 2_000;
/// `diagramPaneWidth` fallbacks (`SDD:85-93`).
const PANE_WIDTH_SIDE_MARGIN: f64 = 360.;
const PANE_WIDTH_FALLBACK: f64 = 1400.;

/// The props the dialog opens with (`prefillConnectionId`, `prefillDatabase`, `prefillSchema`,
/// `focusTableName`, `focusTableNames`; `useDialogSources.ts:213-222`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiagramPrefill {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub table_name: Option<String>,
    pub table_names: Vec<String>,
}

/// The `open-target` payload (`SDD:679-685`, `NavigationTarget`) and the workspace's open-table request.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenTableTarget {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub table_name: String,
    pub table_type: String,
    pub column_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiagramDialogEvent {
    /// `emit("open-target")`: the workspace closes the dialog and opens a new data tab (R8).
    OpenTable(OpenTableTarget),
    Closed,
}

/// `DiagramExportFormat` (`diagramFormats.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagramExportFormat {
    Svg,
    Png,
    Json,
    Dbml,
    Mermaid,
}

/// How the chain continues after the databases load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Initial {
    /// `initialize` with a prefill connection (`SDD:1637-1643`).
    Prefill,
    /// `setConnection` (`SDD:1294-1309`): a single database is selected at once.
    OnConnect,
}

/// The next IO step of the chain.
enum Phase {
    Done,
    Databases { config: ConnectionConfig, initial: Initial },
    Schemas { connection_id: String, database: String },
    Diagram(DiagramLoadRequest),
}

pub struct DiagramDialog {
    backend: Rc<dyn DiagramBackend>,
    pub(super) window_handle: AnyWindowHandle,
    /// Every saved connection; `sql_connections` lists the diagram ones.
    connections: Vec<ConnectionConfig>,
    layout: SidebarLayout,
    prefill: DiagramPrefill,
    open: bool,

    connection_id: String,
    database: String,
    schema: String,
    selected_schemas: Vec<String>,
    databases: Vec<String>,
    schemas: Vec<String>,
    pub(super) tables: Vec<DiagramTable>,
    custom: Vec<CustomRelationship>,
    pub(super) positions: Positions,
    pub(super) layers: Vec<DiagramLayer>,
    search: String,
    show_all_tables: bool,
    show_layers_panel: bool,
    loading_databases: bool,
    loading_schemas: bool,
    loading_diagram: bool,
    progress: LoadProgress,
    failed_table_count: usize,
    refresh_confirm_pending: bool,
    export_menu_open: bool,
    pub(super) export_trigger_bounds: Rc<Cell<Bounds<Pixels>>>,

    sequencer: Rc<Sequencer>,
    task: Task<()>,
    refresh_task: Task<()>,
    /// The canvas scene is rebuilt on the next frame (`Some(fit)`), where the window is at hand.
    scene_pending: Option<bool>,
    fit_requests: usize,
    layout_runs: usize,
    /// The pane width the last initial layout wrapped at.
    last_pane_width: f64,
    last_toast: Option<(String, u64)>,

    pub(super) canvas: Entity<DiagramCanvas>,
    pub(super) connection_select: Entity<ConnectionSelect>,
    pub(super) database_select: Entity<SearchableSelect>,
    pub(super) schema_select: Entity<SchemaSelect>,
    pub(super) search_input: Entity<InputState>,
    sync_inputs: bool,
    /// Task 6: undo and redo, fullscreen, the layers panel and the minimap.
    pub(super) history: DiagramHistory,
    pub(super) fullscreen: FullscreenState,
    pub(super) layers_ui: LayersUi,
    pub(super) minimap: MinimapState,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DiagramDialogEvent> for DiagramDialog {}

/// `sqlConnections` (`SDD:392`): the saved connections whose type has the manifest trait `diagramSql`.
pub fn diagram_connections(connections: &[ConnectionConfig]) -> Vec<ConnectionConfig> {
    let types = crate::sidebar::tables::trait_set("DIAGRAM_SQL_TYPES");
    connections.iter().filter(|config| types.contains(&config.db_type.as_str())).cloned().collect()
}

/// The dialog's size in window px: `94vw x 86vh`, `100% x 100%` in fullscreen (`SDD:1670-1685`).
pub fn dialog_size(window: &Window, fullscreen: bool) -> (Pixels, Pixels) {
    let viewport = window.viewport_size();
    if fullscreen {
        (viewport.width, viewport.height)
    } else {
        (viewport.width * WIDTH_SHARE, viewport.height * HEIGHT_SHARE)
    }
}

impl DiagramDialog {
    pub fn new(
        prefill: DiagramPrefill,
        connections: Vec<ConnectionConfig>,
        backend: Rc<dyn DiagramBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let layout = SidebarLayout::default();
        let canvas = cx.new(|cx| DiagramCanvas::new(window, cx));
        let connection_select = cx.new(|cx| {
            let mut select = ConnectionSelect::new(
                "diagram-connection",
                diagram_connections(&connections),
                &layout,
                String::new(),
                GAP_DATABASE_EXPORT,
                window,
                cx,
            );
            select.set_placeholder(t(cx, "diagram.selectConnection"));
            select
        });
        let database_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "diagram-database",
                t(cx, "diagram.selectDatabase"),
                SharedString::default(),
                t(cx, "common.noResults"),
                t(cx, "common.loading"),
                window,
                cx,
            );
            select.set_searchable(false);
            select.set_outline(true);
            // `SelectTrigger class="h-8 w-44 text-xs"`.
            select.set_trigger_style(Some(TriggerStyle {
                height: 32.,
                width: 176.,
                padding_x: 10.,
                text_size: 12.,
                radius: 6.,
                mono: false,
            }));
            select
        });
        let schema_select = cx.new(|cx| SchemaSelect::new(window, cx));
        let search_placeholder = t(cx, "diagram.searchTables");
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder));
        let subscriptions = vec![
            cx.subscribe_in(&connection_select, window, |this, _, event: &ConnectionSelectEvent, window, cx| {
                let ConnectionSelectEvent::Changed(id) = event;
                this.select_connection(id.clone(), window, cx);
            }),
            cx.subscribe_in(&database_select, window, |this, _, event: &SearchableSelectEvent, window, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    this.select_database(value.clone(), window, cx);
                }
            }),
            cx.subscribe_in(&schema_select, window, |this, _, event: &SchemaSelectEvent, window, cx| {
                let SchemaSelectEvent::Changed(values) = event;
                this.set_selected_schemas(values.clone(), window, cx);
            }),
            cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    if text != this.search {
                        this.set_search(&text, cx);
                    }
                }
            }),
            cx.subscribe_in(&canvas, window, |this, _, event: &DiagramCanvasEvent, window, cx| {
                this.on_canvas_event(event, window, cx)
            }),
        ];
        let layers_ui = LayersUi::new(window, cx);
        let mut dialog = Self {
            backend,
            window_handle: window.window_handle(),
            connections: Vec::new(),
            layout,
            prefill: DiagramPrefill::default(),
            open: false,
            connection_id: String::new(),
            database: String::new(),
            schema: String::new(),
            selected_schemas: Vec::new(),
            databases: Vec::new(),
            schemas: Vec::new(),
            tables: Vec::new(),
            custom: Vec::new(),
            positions: Positions::new(),
            layers: Vec::new(),
            search: String::new(),
            show_all_tables: false,
            // `const showLayersPanel = ref(true)` (`SDD:334`).
            show_layers_panel: true,
            loading_databases: false,
            loading_schemas: false,
            loading_diagram: false,
            progress: LoadProgress { loaded: 0, total: 0 },
            failed_table_count: 0,
            refresh_confirm_pending: false,
            export_menu_open: false,
            export_trigger_bounds: Rc::default(),
            sequencer: Rc::new(Sequencer::default()),
            task: Task::ready(()),
            refresh_task: Task::ready(()),
            scene_pending: None,
            fit_requests: 0,
            layout_runs: 0,
            last_pane_width: 0.,
            last_toast: None,
            canvas,
            connection_select,
            database_select,
            schema_select,
            search_input,
            sync_inputs: false,
            history: DiagramHistory::default(),
            fullscreen: FullscreenState::default(),
            layers_ui,
            minimap: MinimapState::default(),
            _subscriptions: subscriptions,
        };
        dialog.reopen(prefill, connections, window, cx);
        dialog
    }

    // ------------------------------------------------------------------------------ open and close

    /// `watch(open)` true (`SDD:1996-2008`): `initialize()` on the new props.
    pub fn reopen(
        &mut self,
        prefill: DiagramPrefill,
        connections: Vec<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.prefill = prefill;
        self.set_connections_inner(connections, window, cx);
        self.focus_canvas(window, cx);
        self.start(|this, cx| this.begin_initialize(cx), window, cx);
    }

    /// The saved connections changed while the dialog is open.
    pub fn set_connections(&mut self, connections: Vec<ConnectionConfig>, window: &mut Window, cx: &mut Context<Self>) {
        self.set_connections_inner(connections, window, cx);
        cx.notify();
    }

    fn set_connections_inner(
        &mut self,
        connections: Vec<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connections = connections;
        let listed = diagram_connections(&self.connections);
        let layout = self.layout.clone();
        self.connection_select.update(cx, |select, cx| select.set_connections(listed, &layout, window, cx));
    }

    pub fn set_layout(&mut self, layout: SidebarLayout, window: &mut Window, cx: &mut Context<Self>) {
        self.layout = layout;
        self.set_connections_inner(self.connections.clone(), window, cx);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Closes the dialog and its layer: cancels the load (the sequencer moves on, so no batch is issued
    /// and no late result lands), leaves fullscreen when this dialog entered it (R9).
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.exit_fullscreen_if_owned(window, cx);
        self.deactivate(cx);
        gpui_kit::component::WindowExt::close_dialog(window, cx);
        cx.emit(DiagramDialogEvent::Closed);
    }

    /// The layer closed on its own (Escape, the overlay): the same state change as [`Self::close`].
    pub fn closed(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.exit_fullscreen_if_owned_deferred(cx);
            self.deactivate(cx);
            cx.emit(DiagramDialogEvent::Closed);
        }
    }

    fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.sequencer.bump();
        self.task = Task::ready(());
        self.refresh_task = Task::ready(());
        self.loading_databases = false;
        self.loading_schemas = false;
        self.loading_diagram = false;
        self.refresh_confirm_pending = false;
        self.export_menu_open = false;
        self.schema_select.update(cx, |select, cx| select.close(cx));
        cx.notify();
    }

    // ------------------------------------------------------------------------------ derived state

    fn config(&self) -> Option<&ConnectionConfig> {
        self.connections.iter().find(|config| config.id == self.connection_id)
    }

    /// `canCreateDraftTable` (`SDD:690`): the structure capability `createTable` of the connection's raw type.
    fn can_create_draft_table(&self) -> bool {
        let db = self.config().and_then(|config| crate::sql::completion::parse_database_type(config.db_type.as_str()));
        crate::structure::capabilities::can_add_table_structure_column(db, true)
    }

    /// `isSchemaAware` of the selected connection (`SDD:396`).
    fn schema_aware(&self) -> bool {
        self.config().is_some_and(|config| is_schema_aware(config.db_type.as_str()))
    }

    /// `isAllSchemasSelected` (`SDD:398`).
    fn all_schemas_selected(&self) -> bool {
        self.schema_aware()
            && !self.schemas.is_empty()
            && self.schemas.iter().all(|schema| self.selected_schemas.contains(schema))
    }

    /// `isMultiSchema` (`SDD:400`).
    pub(super) fn multi_schema(&self) -> bool {
        self.schema_aware() && (self.selected_schemas.len() > 1 || self.all_schemas_selected())
    }

    fn schema_key(&self) -> String {
        effective_schema_key(self.schema_aware(), &self.database, &self.schema, &self.selected_schemas, &self.schemas)
    }

    /// The scope the rows are keyed by; `None` without a connection or a database (`DS:34`).
    pub fn scope_key(&self) -> Option<DiagramScope> {
        let scope = DiagramScope {
            connection_id: self.connection_id.clone(),
            database: self.database.clone(),
            schema_key: self.schema_key(),
        };
        scope.is_usable().then_some(scope)
    }

    /// An owned copy of what `exportDiagram` reads (`SDD:1897-1955`), for `export_save.rs`.
    pub(super) fn export_parts(&self) -> super::export_save::ExportParts {
        let visible = self.visible_tables();
        let relationships = self.visible_relationships(&visible);
        let canvas_tables = self.canvas_visible_tables(&visible);
        let canvas_relationships = self.canvas_visible_relationships(&relationships);
        super::export_save::ExportParts {
            connection_name: self.config().map(|config| config.name.clone()).unwrap_or_default(),
            database: self.database.clone(),
            schema_aware: self.schema_aware(),
            schema_key: self.schema_key(),
            multi_schema: self.multi_schema(),
            all_tables: self.tables.clone(),
            tables: visible,
            relationships,
            canvas_tables,
            canvas_relationships,
            positions: self.positions.clone(),
            layers: self.layers.clone(),
            custom: self.custom.clone(),
            scope: self.scope_key(),
        }
    }

    /// `diagramReady` (`SDD:516`).
    pub fn diagram_ready(&self) -> bool {
        !self.connection_id.is_empty()
            && !self.database.is_empty()
            && (!self.schema_aware() || !self.selected_schemas.is_empty())
    }

    /// The focus names: `focusTableNames`, else the single `focusTableName` (`useDialogSources.ts:218`).
    fn focus_names(&self) -> Vec<String> {
        if !self.prefill.table_names.is_empty() {
            self.prefill.table_names.clone()
        } else {
            self.prefill.table_name.clone().filter(|name| !name.is_empty()).into_iter().collect()
        }
    }

    fn focus_table_name(&self) -> String {
        self.prefill.table_name.clone().unwrap_or_default()
    }

    /// Whether the Related / All Tables button shows (`focusTableName && tablesCount > 0`, `DT:182`).
    pub fn has_focus_table(&self) -> bool {
        !self.focus_table_name().is_empty()
    }

    pub fn show_all_tables(&self) -> bool {
        self.show_all_tables
    }

    /// `relatedTableNames` (`SDD:429-441`).
    fn related_table_names(&self) -> BTreeSet<String> {
        let selected: Vec<String> = self.focus_names().into_iter().filter(|name| !name.trim().is_empty()).collect();
        if selected.len() > 1 {
            return selected.into_iter().collect();
        }
        let focus = self.focus_table_name();
        let mut names = BTreeSet::new();
        if focus.is_empty() {
            return names;
        }
        names.insert(focus.clone());
        let multi = self.multi_schema();
        for relationship in build_diagram_relationships(&self.tables, &self.custom, multi) {
            if relationship.source_table == focus {
                names.insert(relationship.target_table.clone());
            }
            if relationship.target_table == focus {
                names.insert(relationship.source_table.clone());
            }
        }
        names
    }

    /// `visibleTables` (`SDD:443-455`).
    fn visible_tables(&self) -> Vec<DiagramTable> {
        let filtered = filter_diagram_tables(&self.tables, &self.search);
        let narrowed = (self.focus_names().len() > 1 || !self.focus_table_name().is_empty())
            && !self.show_all_tables
            && self.search.trim().is_empty();
        if !narrowed {
            return filtered.into_iter().cloned().collect();
        }
        let related = self.related_table_names();
        let multi = self.multi_schema();
        filtered
            .into_iter()
            .filter(|table| related.contains(&table.name) || related.contains(&table.id(multi)))
            .cloned()
            .collect()
    }

    /// `visibleRelationships` (`SDD:457-478`) without the inferred ones (R4).
    fn visible_relationships(&self, visible: &[DiagramTable]) -> Vec<DiagramRelationship> {
        build_diagram_relationships(visible, &self.custom, self.multi_schema())
    }

    /// `canvasVisibleTables` (`SDD:481`).
    fn canvas_visible_tables(&self, visible: &[DiagramTable]) -> Vec<DiagramTable> {
        let multi = self.multi_schema();
        visible.iter().filter(|table| is_canvas_visible_table(table, &self.layers, multi)).cloned().collect()
    }

    /// `canvasVisibleTables.value.length > 0` (`applyAutoLayout`'s early return, `SDD:572-574`).
    pub(super) fn has_canvas_visible_tables(&self) -> bool {
        let visible = self.visible_tables();
        !self.canvas_visible_tables(&visible).is_empty()
    }

    /// `canvasVisibleRelationships` (`SDD:483`).
    fn canvas_visible_relationships(&self, relationships: &[DiagramRelationship]) -> Vec<DiagramRelationship> {
        relationships
            .iter()
            .filter(|rel| {
                is_table_canvas_visible(&rel.source_table, &self.layers, None)
                    && is_table_canvas_visible(&rel.target_table, &self.layers, None)
            })
            .cloned()
            .collect()
    }

    fn scene(&self) -> DiagramScene {
        let visible = self.visible_tables();
        let relationships = self.visible_relationships(&visible);
        DiagramScene {
            tables: visible,
            positions: self.positions.clone(),
            layers: self.layers.clone(),
            relationships,
            multi_schema: self.multi_schema(),
            stored_waypoints: BTreeMap::new(),
        }
    }

    // ---- accessors for the toolbar, the slots and the tests

    pub fn tables_count(&self) -> usize {
        self.visible_tables().len()
    }

    pub fn relationships_count(&self) -> usize {
        let visible = self.visible_tables();
        self.visible_relationships(&visible).len()
    }

    pub fn custom_relationship_count(&self) -> usize {
        self.custom.len()
    }

    pub fn loaded_tables_count(&self) -> usize {
        self.tables.len()
    }

    pub fn visible_table_ids(&self) -> Vec<String> {
        let multi = self.multi_schema();
        self.visible_tables().iter().map(|table| table.id(multi)).collect()
    }

    /// `generatedJoinSql` (`SDD:526`).
    pub fn join_sql(&self) -> String {
        let visible = self.visible_tables();
        build_diagram_join_sql(&self.visible_relationships(&visible), &JoinSqlOptions::default())
    }

    /// `loadingText` (`SDD:520`).
    pub fn loading_text(&self, cx: &App) -> Option<String> {
        if !self.loading_diagram {
            return None;
        }
        Some(if self.progress.total > 0 {
            t_args(
                cx,
                "diagram.loadingProgress",
                &[("loaded", &self.progress.loaded.to_string()), ("total", &self.progress.total.to_string())],
            )
            .to_string()
        } else {
            t(cx, "diagram.loading").to_string()
        })
    }

    pub fn canvas(&self) -> &Entity<DiagramCanvas> {
        &self.canvas
    }

    /// Gives the canvas the keyboard focus: Vue's Space listener is on `window` (`SDD:2042`), so Space
    /// arms the pan key as soon as the dialog is open.
    pub fn focus_canvas(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |canvas, cx| canvas.focus(window, cx));
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn database(&self) -> &str {
        &self.database
    }

    pub fn schemas(&self) -> &[String] {
        &self.schemas
    }

    pub fn databases(&self) -> &[String] {
        &self.databases
    }

    pub fn selected_schemas(&self) -> &[String] {
        &self.selected_schemas
    }

    pub fn is_loading(&self) -> bool {
        self.loading_diagram
    }

    pub fn is_loading_scope(&self) -> bool {
        self.loading_databases || self.loading_schemas
    }

    pub fn search_text(&self) -> &str {
        &self.search
    }

    pub fn positions(&self) -> &Positions {
        &self.positions
    }

    pub fn layers(&self) -> &[DiagramLayer] {
        &self.layers
    }

    pub fn failed_table_count(&self) -> usize {
        self.failed_table_count
    }

    /// The query schemas of the last request: the selected schemas, else `[database]` (`SDD:1392`).
    pub fn query_schemas(&self) -> Vec<String> {
        if self.schema_aware() {
            self.selected_schemas.clone()
        } else {
            vec![self.database.clone()]
        }
    }

    pub fn is_schema_aware_selected(&self) -> bool {
        self.schema_aware()
    }

    /// Supersedes the running load without dropping its task, as a newer load does: the loader's per-await
    /// `is_current` checks are what stop it. Test seam.
    pub fn supersede_load(&self) {
        self.sequencer.bump();
    }

    pub fn refresh_confirm_pending(&self) -> bool {
        self.refresh_confirm_pending
    }

    /// How many times a fit was asked of the canvas (a restored or a new layout).
    pub fn fit_requests(&self) -> usize {
        self.fit_requests
    }

    /// The text of the connection select's trigger.
    pub fn connection_trigger_text(&self, cx: &App) -> String {
        self.connection_select.read(cx).trigger_text().to_string()
    }

    /// The pane width the last initial layout used (`diagramPaneWidth`).
    pub fn last_pane_width(&self) -> f64 {
        self.last_pane_width
    }

    /// How many times the initial layout ran.
    pub fn layout_runs(&self) -> usize {
        self.layout_runs
    }

    /// The last toast the dialog showed and its duration in ms.
    pub fn last_toast(&self) -> Option<&(String, u64)> {
        self.last_toast.as_ref()
    }

    pub fn show_layers_panel(&self) -> bool {
        self.show_layers_panel
    }

    pub fn toggle_layers_panel(&mut self, cx: &mut Context<Self>) {
        self.show_layers_panel = !self.show_layers_panel;
        cx.notify();
    }

    pub fn export_menu_open(&self) -> bool {
        self.export_menu_open
    }

    pub fn toggle_export_menu(&mut self, cx: &mut Context<Self>) {
        self.export_menu_open = !self.export_menu_open;
        cx.notify();
    }

    pub fn close_export_menu(&mut self, cx: &mut Context<Self>) {
        if self.export_menu_open {
            self.export_menu_open = false;
            cx.notify();
        }
    }

    pub(super) fn toast(&mut self, message: impl Into<String>, ms: u64, cx: &mut App) {
        let message = message.into();
        self.last_toast = Some((message.clone(), ms));
        Toast::show(message.into(), Duration::from_millis(ms), cx);
    }

    // ------------------------------------------------------------------------------ actions

    /// `tableSearch` (`SDD:303`).
    pub fn set_search(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.search != text {
            self.search = text.to_string();
            self.sync_inputs = true;
            self.mark_scene(false, cx);
        }
    }

    /// `showAllTables = !showAllTables` (`SDD:2104`).
    pub fn toggle_show_all_tables(&mut self, cx: &mut Context<Self>) {
        self.show_all_tables = !self.show_all_tables;
        self.mark_scene(false, cx);
    }

    /// `copyJoinSql` (`SDD:1227-1238`). The clipboard cannot fail in gpui, so `grid.copyFailed` has no path.
    pub fn copy_join_sql(&mut self, cx: &mut Context<Self>) {
        let sql = self.join_sql();
        if sql.trim().is_empty() {
            let message = t(cx, "diagram.noJoinSql").to_string();
            self.toast(message, NO_JOIN_SQL_TOAST_MS, cx);
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(sql));
        let message = t(cx, "grid.copied").to_string();
        self.toast(message, DEFAULT_TOAST_MS, cx);
    }

    /// `openTableData` (`SDD:672-686`, R8): the table by id or bare name; a schema only for a schema-aware
    /// connection. Vue has no control that calls this in Table View.
    pub fn open_table(&mut self, table_id: &str, cx: &mut Context<Self>) {
        if self.connection_id.is_empty() || self.database.is_empty() || table_id.is_empty() {
            return;
        }
        let multi = self.multi_schema();
        let table = self.tables.iter().find(|table| table.id(multi) == table_id || table.name == table_id);
        let schema = if self.schema_aware() {
            table
                .and_then(|table| table.schema.clone())
                .filter(|schema| !schema.is_empty())
                .or_else(|| Some(self.schema.clone()).filter(|schema| !schema.is_empty()))
        } else {
            None
        };
        let table_name = table.map(|table| table.name.clone()).unwrap_or_else(|| table_id.to_string());
        cx.emit(DiagramDialogEvent::OpenTable(OpenTableTarget {
            connection_id: self.connection_id.clone(),
            database: self.database.clone(),
            schema,
            catalog: None,
            table_name,
            table_type: "TABLE".into(),
            column_name: None,
        }));
    }

    /// `requestRefreshDiagram` (`SDD:1603-1606`): asks `diagram.refreshConfirm`; ignored while loading or not
    /// ready.
    pub fn request_refresh(&mut self, cx: &mut Context<Self>) {
        if !self.diagram_ready() || self.loading_diagram || self.refresh_confirm_pending {
            return;
        }
        self.refresh_confirm_pending = true;
        let mut spec = DangerConfirm::new("");
        spec.title = Some(t(cx, "diagram.refresh"));
        spec.message = Some(t(cx, "diagram.refreshConfirm"));
        spec.confirm_label = Some(t(cx, "diagram.refresh"));
        let mut ticket = enqueue_danger_confirm(spec, cx);
        let handle = self.window_handle;
        self.refresh_task = cx.spawn(async move |this, cx| {
            let confirmed = matches!(ticket.next().await, Some(DangerConfirmEvent::Confirmed { .. }));
            let _ = this.update(cx, |this, cx| {
                this.refresh_confirm_pending = false;
                cx.notify();
            });
            if confirmed {
                let _ = cx.update(|cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.confirm_refresh(window, cx));
                    });
                });
            }
        });
        cx.notify();
    }

    /// `confirmRefreshDiagram` (`SDD:1608-1611`).
    pub fn confirm_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_confirm_pending = false;
        self.start(|this, cx| this.begin_diagram(cx), window, cx);
    }

    /// `setSelectedSchemas` (`SDD:1336-1346`): the scope resets and the diagram reloads when ready.
    pub fn set_selected_schemas(&mut self, schemas: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_schemas = schemas.clone();
        self.schema = if schemas.len() == 1 { schemas[0].clone() } else { String::new() };
        self.reset_results();
        self.start(|this, cx| this.begin_diagram(cx), window, cx);
    }

    /// A connection chosen in the toolbar (`setConnection`).
    pub fn select_connection(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.start(move |this, cx| this.begin_connection(id, cx), window, cx);
    }

    /// A database chosen in the toolbar (`setDatabase`).
    pub fn select_database(&mut self, database: String, window: &mut Window, cx: &mut Context<Self>) {
        self.start(move |this, cx| this.begin_database(database, cx), window, cx);
    }

    // ------------------------------------------------------------------------------ the chain

    /// Begins a chain: a new sequencer id supersedes every earlier one, `first` resets the state and says
    /// what to run first.
    fn start(
        &mut self,
        first: impl FnOnce(&mut Self, &mut Context<Self>) -> Phase,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.sequencer.begin();
        self.refresh_task = Task::ready(());
        self.refresh_confirm_pending = false;
        let phase = first(self, cx);
        let (backend, sequencer) = (self.backend.clone(), self.sequencer.clone());
        self.task = if matches!(phase, Phase::Done) {
            Task::ready(())
        } else {
            cx.spawn_in(window, async move |this, cx| Self::run(this, cx, backend, sequencer, id, phase).await)
        };
        cx.notify();
    }

    async fn run(
        this: WeakEntity<Self>,
        cx: &mut AsyncWindowContext,
        backend: Rc<dyn DiagramBackend>,
        sequencer: Rc<Sequencer>,
        id: u64,
        first: Phase,
    ) {
        let mut phase = first;
        loop {
            phase = match phase {
                Phase::Done => return,
                Phase::Databases { config, initial } => {
                    let result = backend.databases(&config).await;
                    if !sequencer.is_current(id) {
                        return;
                    }
                    match this.update(cx, |this, cx| this.after_databases(result, initial, cx)) {
                        Ok(next) => next,
                        Err(_) => return,
                    }
                }
                Phase::Schemas { connection_id, database } => {
                    let result = backend.schemas(&connection_id, &database).await;
                    if !sequencer.is_current(id) {
                        return;
                    }
                    match this.update(cx, |this, cx| this.after_schemas(result, cx)) {
                        Ok(next) => next,
                        Err(_) => return,
                    }
                }
                Phase::Diagram(request) => {
                    let outcome = {
                        let mut on_progress = |progress: LoadProgress| {
                            let _ = this.update(cx, |this, cx| {
                                if this.sequencer.is_current(id) {
                                    this.progress = progress;
                                    cx.notify();
                                }
                            });
                        };
                        load_diagram(backend.as_ref(), &request, &sequencer, id, &mut on_progress).await
                    };
                    match outcome {
                        Ok(LoadEnd::Stale) => return,
                        Err(message) => {
                            let _ = this.update(cx, |this, cx| {
                                if this.sequencer.is_current(id) {
                                    this.load_failed(message, cx);
                                }
                            });
                            return;
                        }
                        Ok(LoadEnd::Done(done)) => {
                            let rows = this.update(cx, |this, cx| {
                                this.sequencer.is_current(id).then(|| {
                                    this.scope_key().map(|scope| {
                                        (
                                            load_positions(&scope, cx),
                                            load_layers(&scope, cx),
                                            load_custom_relationships(&scope, cx),
                                        )
                                    })
                                })
                            });
                            let Ok(Some(rows)) = rows else { return };
                            let (positions, layers, custom) = match rows {
                                Some((positions, layers, custom)) => futures::join!(positions, layers, custom),
                                None => Default::default(),
                            };
                            if !sequencer.is_current(id) {
                                return;
                            }
                            let _ = this.update_in(cx, |this, window, cx| {
                                if this.sequencer.is_current(id) {
                                    this.finish_diagram(done, positions, layers, custom, window, cx);
                                }
                            });
                            return;
                        }
                    }
                }
            };
        }
    }

    fn reset_results(&mut self) {
        self.tables.clear();
        self.custom.clear();
        self.positions.clear();
        self.progress = LoadProgress { loaded: 0, total: 0 };
        self.failed_table_count = 0;
        // `graphStore.clearHistory()` (`SDD:1633`).
        self.history.clear();
        self.layers_ui.reset();
    }

    /// `initialize` (`SDD:1613-1648`), the synchronous part.
    fn begin_initialize(&mut self, cx: &mut Context<Self>) -> Phase {
        self.connection_id.clear();
        self.database.clear();
        self.schema.clear();
        self.databases.clear();
        self.schemas.clear();
        self.selected_schemas.clear();
        self.search.clear();
        self.sync_inputs = true;
        self.show_all_tables = false;
        self.loading_databases = false;
        self.loading_schemas = false;
        self.loading_diagram = false;
        self.layers.clear();
        self.reset_results();
        self.sync_selects(cx);
        self.mark_scene(false, cx);

        if !self.prefill.connection_id.is_empty() {
            let id = self.prefill.connection_id.clone();
            return self.begin_databases(id, Initial::Prefill, cx);
        }
        let listed = diagram_connections(&self.connections);
        if let [only] = listed.as_slice() {
            return self.begin_connection(only.id.clone(), cx);
        }
        Phase::Done
    }

    /// `setConnection` (`SDD:1294-1309`), the synchronous part.
    fn begin_connection(&mut self, id: String, cx: &mut Context<Self>) -> Phase {
        self.database.clear();
        self.schema.clear();
        self.selected_schemas.clear();
        self.schemas.clear();
        self.reset_results();
        self.begin_databases(id, Initial::OnConnect, cx)
    }

    fn begin_databases(&mut self, connection_id: String, initial: Initial, cx: &mut Context<Self>) -> Phase {
        self.connection_id = connection_id;
        self.databases.clear();
        self.loading_diagram = false;
        self.loading_schemas = false;
        self.sync_selects(cx);
        self.mark_scene(false, cx);
        let Some(config) = self.config().cloned() else { return Phase::Done };
        self.loading_databases = true;
        self.sync_selects(cx);
        Phase::Databases { config, initial }
    }

    /// The end of `loadDatabases` and what `initialize` / `setConnection` do next.
    fn after_databases(
        &mut self,
        result: Result<Vec<String>, String>,
        initial: Initial,
        cx: &mut Context<Self>,
    ) -> Phase {
        self.loading_databases = false;
        match result {
            Ok(names) => self.databases = names,
            Err(message) => {
                self.databases.clear();
                self.toast(message, ERROR_TOAST_MS, cx);
            }
        }
        self.sync_selects(cx);
        let database = match initial {
            // `prefillDatabase || databases[0] || ""` (`SDD:1640`).
            Initial::Prefill => {
                if self.prefill.database.is_empty() {
                    self.databases.first().cloned().unwrap_or_default()
                } else {
                    self.prefill.database.clone()
                }
            }
            Initial::OnConnect => match self.databases.as_slice() {
                [only] => only.clone(),
                _ => String::new(),
            },
        };
        if database.is_empty() {
            return Phase::Done;
        }
        self.begin_database(database, cx)
    }

    /// `setDatabase` (`SDD:1311-1322`) and the first half of `loadSchemas` (`SDD:1264-1275`).
    fn begin_database(&mut self, database: String, cx: &mut Context<Self>) -> Phase {
        self.database = database;
        self.selected_schemas.clear();
        self.schemas.clear();
        self.schema.clear();
        self.reset_results();
        self.loading_diagram = false;
        if self.connection_id.is_empty() || self.database.is_empty() {
            self.sync_selects(cx);
            return Phase::Done;
        }
        if !self.schema_aware() {
            self.schema = self.database.clone();
            self.selected_schemas = vec![self.database.clone()];
            self.sync_selects(cx);
            return self.begin_diagram(cx);
        }
        self.loading_schemas = true;
        self.sync_selects(cx);
        self.mark_scene(false, cx);
        Phase::Schemas { connection_id: self.connection_id.clone(), database: self.database.clone() }
    }

    /// The end of `loadSchemas` (`SDD:1277-1291`): the prefill schema, else `public`, else the first.
    fn after_schemas(&mut self, result: Result<Vec<String>, String>, cx: &mut Context<Self>) -> Phase {
        self.loading_schemas = false;
        match result {
            Ok(names) => {
                let prefill = self.prefill.schema.clone().filter(|schema| !schema.is_empty());
                let chosen = match prefill {
                    Some(schema) if names.contains(&schema) => schema,
                    _ if names.iter().any(|name| name == "public") => "public".to_string(),
                    _ => names.first().cloned().unwrap_or_default(),
                };
                self.schemas = names;
                self.schema = chosen.clone();
                self.selected_schemas = if chosen.is_empty() { Vec::new() } else { vec![chosen] };
            }
            Err(message) => self.toast(message, ERROR_TOAST_MS, cx),
        }
        self.sync_selects(cx);
        self.begin_diagram(cx)
    }

    /// `loadDiagram` (`SDD:1381-1392`), the synchronous part.
    fn begin_diagram(&mut self, cx: &mut Context<Self>) -> Phase {
        if !self.diagram_ready() {
            self.loading_diagram = false;
            self.mark_scene(false, cx);
            return Phase::Done;
        }
        let Some(config) = self.config().cloned() else { return Phase::Done };
        self.loading_diagram = true;
        self.tables.clear();
        self.positions.clear();
        self.progress = LoadProgress { loaded: 0, total: 0 };
        self.failed_table_count = 0;
        self.sync_selects(cx);
        self.mark_scene(false, cx);
        Phase::Diagram(DiagramLoadRequest {
            config,
            database: self.database.clone(),
            query_schemas: self.query_schemas(),
        })
    }

    /// The `catch` of `loadDiagram` (`SDD:1459-1462`).
    fn load_failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.loading_diagram = false;
        self.toast(message, ERROR_TOAST_MS, cx);
        self.mark_scene(false, cx);
        cx.notify();
    }

    /// The tail of `loadDiagram` (`SDD:1419-1470`) over the loaded tables and the saved rows.
    fn finish_diagram(
        &mut self,
        done: LoadedDiagram,
        saved_positions: Positions,
        saved_layers: Vec<DiagramLayer>,
        custom: Vec<CustomRelationship>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loading_diagram = false;
        // `graphStore.clearHistory()` after a load (`SDD:1467`).
        self.history.clear();
        self.tables = done.tables;
        self.failed_table_count = done.failed_table_count;
        if !saved_layers.is_empty() {
            self.layers = saved_layers;
            if self.multi_schema() {
                rewrite_layer_table_names_for_multi_schema(&mut self.layers, &self.tables);
            }
        }
        self.custom = custom;
        self.show_all_tables = false;
        if done.failed_table_count > 0 {
            let message =
                t_args(cx, "diagram.partialError", &[("count", &done.failed_table_count.to_string())]).to_string();
            self.toast(message, ERROR_TOAST_MS, cx);
        }
        if self.tables.is_empty() {
            self.mark_scene(false, cx);
        } else {
            self.restore_or_initialize_layout(saved_positions, window, cx);
        }
        self.sync_selects(cx);
        cx.notify();
    }

    // ------------------------------------------------------------------------------ layout

    pub(super) fn heights(&self) -> super::layout::Heights {
        dialog_table_heights(&self.tables, self.multi_schema())
    }

    /// `fitAllLayers` (`SDD:213-218`): every layer, free or not.
    pub(super) fn fit_all_layers(&mut self) {
        let heights = self.heights();
        for layer in &mut self.layers {
            size_layer_to_fit(layer, &self.positions, &heights);
        }
    }

    /// `diagramPaneWidth` (`SDD:85-93`): the canvas width, else the window width less 360, else 1400.
    ///
    /// The canvas is not mounted while the first load shows its message, so its width is 0 then. Vue awaits
    /// `nextTick` and reads the mounted pane (`SDD:1547`): the dialog width less the open Layers panel.
    fn pane_width(&self, window: &Window, cx: &App) -> f64 {
        let (width, _) = self.canvas.read(cx).canvas().read(cx).viewport().viewport_size();
        if width > 0. {
            return f64::from(width);
        }
        let (dialog_width, _) = dialog_size(window, self.is_fullscreen());
        let panel = if self.show_layers_panel { ds_px(self.layers_panel_width(), window) } else { gpui_kit::px(0.) };
        let mounted = f64::from(f32::from(dialog_width - panel));
        if mounted > 0. {
            return mounted;
        }
        let fallback = f64::from(f32::from(window.viewport_size().width)) - PANE_WIDTH_SIDE_MARGIN;
        if fallback > 0. {
            fallback
        } else {
            PANE_WIDTH_FALLBACK
        }
    }

    /// `restoreOrInitializeLayout` (`SDD:1474-1498`).
    fn restore_or_initialize_layout(&mut self, saved: Positions, window: &mut Window, cx: &mut Context<Self>) {
        let multi = self.multi_schema();
        let keys: Vec<String> = self.tables.iter().map(|table| table.id(multi)).collect();
        let names: Vec<String> = self.tables.iter().map(|table| table.name.clone()).collect();
        if has_usable_persisted_positions(&saved, &keys) || has_usable_persisted_positions(&saved, &names) {
            let mut next = Positions::new();
            for table in &self.tables {
                let key = table.id(multi);
                if let Some(position) = saved.get(&key).or_else(|| saved.get(&table.name)) {
                    next.insert(key, *position);
                }
            }
            self.positions = next;
            fill_missing_table_positions(&self.tables, &mut self.positions, &self.layers, multi);
            self.fit_all_layers();
            self.persist(cx);
            self.mark_scene(true, cx);
            return;
        }
        self.apply_initial_layout(window, cx);
    }

    /// `applyInitialLayerAwareLayout` (`SDD:1546-1601`).
    fn apply_initial_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let multi = self.multi_schema();
        let visible = self.visible_tables();
        let layout_tables = self.canvas_visible_tables(&visible);
        if layout_tables.is_empty() {
            self.mark_scene(false, cx);
            return;
        }
        let relationships = self.visible_relationships(&visible);
        let pairs: Vec<(String, String)> = self
            .canvas_visible_relationships(&relationships)
            .into_iter()
            .map(|rel| (rel.source_table, rel.target_table))
            .collect();
        let pane_width = self.pane_width(window, cx);
        self.last_pane_width = pane_width;
        let (positions, layers) = apply_initial_layout(&InitialLayoutInput {
            all_tables: &self.tables,
            layout_tables: &layout_tables,
            positions: &self.positions,
            layers: &self.layers,
            pane_width,
            relationships: &pairs,
            multi_schema: multi,
        });
        self.positions = positions;
        self.layers = layers;
        self.layout_runs += 1;
        self.persist(cx);
        self.mark_scene(true, cx);
    }

    /// `persistDraftAndLayers` (`SDD:693-700`) without the draft rows (R4): positions and layers only.
    pub(super) fn persist(&self, cx: &mut App) {
        let Some(scope) = self.scope_key() else { return };
        if cx.try_global::<SettingsStore>().is_none() {
            return;
        }
        save_positions(&scope, &self.positions, cx);
        save_layers(&scope, &self.layers, cx);
    }

    // ------------------------------------------------------------------------------ canvas

    /// Rebuilds the canvas scene on the next frame; `fit` asks for a fit (the view fits after a layout).
    pub(super) fn mark_scene(&mut self, fit: bool, cx: &mut Context<Self>) {
        if fit {
            self.fit_requests += 1;
        }
        self.scene_pending = Some(self.scene_pending.unwrap_or(false) || fit);
        cx.notify();
    }

    /// `syncVueFlowNodes` plus an optional `fitView`, now: the host calls it where the window is at hand.
    pub(super) fn push_scene(&mut self, fit: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.scene_pending = None;
        let scene = self.scene();
        self.canvas.update(cx, |canvas, cx| canvas.set_scene(scene, fit, window, cx));
    }

    fn on_canvas_event(&mut self, event: &DiagramCanvasEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            // `handleNodeDragStart` records the history (`SDD:228-230`).
            DiagramCanvasEvent::TableDragStarted | DiagramCanvasEvent::LayerDragStarted => self.drag_started(cx),
            // `handleNodeDragStop` for a table (`SDD:249-269`).
            DiagramCanvasEvent::TableDropped { id, top_left } => {
                let heights = self.heights();
                super::layout::apply_table_drop(&mut self.positions, &mut self.layers, &heights, id, *top_left);
                self.persist(cx);
                self.push_scene(false, window, cx);
            }
            // `handleNodeDragStop` for a layer (`SDD:237-245`): the canvas holds the moved geometry.
            DiagramCanvasEvent::LayerDropped { .. } => {
                let scene = self.canvas.read(cx).scene().clone();
                self.positions = scene.positions;
                self.layers = scene.layers;
                self.persist(cx);
                self.push_scene(false, window, cx);
            }
            DiagramCanvasEvent::SelectionChanged(_) | DiagramCanvasEvent::ViewportChanged => {}
        }
    }

    /// `handleNodeDragStart` (`SDD:228-230`): `recordHistory()`.
    fn drag_started(&mut self, cx: &mut Context<Self>) {
        self.record_history(cx);
    }

    /// Keeps the selects and the search box in step with the state (they take no events back).
    fn sync_selects(&mut self, cx: &mut Context<Self>) {
        let (database, databases) = (self.database.clone(), self.databases.clone());
        let loading_databases = self.loading_databases;
        self.database_select.update(cx, |select, cx| {
            select.set_options(databases, cx);
            select.set_value(database.clone(), cx);
            select.set_loading(loading_databases && database.is_empty(), cx);
        });
        let disabled = self.databases.is_empty() || self.loading_databases;
        self.database_select.update(cx, |select, cx| select.set_disabled(disabled, cx));
        let (schemas, selected, loading) = (self.schemas.clone(), self.selected_schemas.clone(), self.loading_schemas);
        self.schema_select.update(cx, |select, cx| select.set_state(schemas, selected, loading, cx));
    }
}

// ----------------------------------------------------------------------------------------------
// Drawing
// ----------------------------------------------------------------------------------------------

impl Render for DiagramDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(fit) = self.scene_pending {
            self.push_scene(fit, window, cx);
        }
        if std::mem::take(&mut self.sync_inputs) {
            let search = self.search.clone();
            self.search_input.update(cx, |input, cx| {
                if input.value().as_ref() != search.as_str() {
                    input.set_value(search, window, cx);
                }
            });
        }
        // The connection select follows the dialog's connection (a prefill or a reset).
        let connection_id = self.connection_id.clone();
        // `selectedConnection?.name` reads the store (`DT:95-99`): a connection the select does not list still
        // shows its name in the trigger.
        let unlisted_name = self.config().map(|config| SharedString::from(config.name.clone()));
        self.connection_select.update(cx, |select, cx| {
            if select.value() != connection_id {
                select.set_value(&connection_id, window, cx);
            }
            select.set_unlisted_name(unlisted_name, cx);
        });

        // `syncFullscreenState` (`SDD:1688-1704`): the window decides, a started transition wins until it lands.
        self.sync_fullscreen(window, cx);

        let theme = DbxTheme::get(cx);
        let (_, height) = dialog_size(window, self.is_fullscreen());
        let toolbar = self.render_toolbar(window, cx);
        let body = self.render_body(window, &theme, cx);
        let export_menu = self.render_export_menu(window, &theme, cx);
        let close = cx.entity().downgrade();

        let keys = cx.entity().downgrade();
        v_flex()
            .debug_selector(|| "diagram-dialog".into())
            // `handleKeydown` (`SDD:1957-1975`): Mod+Z, Mod+Y and Mod+Shift+Z.
            .on_key_down(move |event, window, cx| {
                let _ = keys.update(cx, |dialog, cx| dialog.handle_key_down(event, window, cx));
            })
            .relative()
            .w_full()
            .h(height)
            .min_w_0()
            .overflow_hidden()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.foreground)
            .child(
                // `DialogHeader class="px-4 py-3 border-b"`, the title `text-base` with a 16 px icon.
                h_flex()
                    .debug_selector(|| "diagram-title".into())
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(8.))
                    .px(ds(16.))
                    .py(ds(12.))
                    .border_b_1()
                    .border_color(theme.border)
                    .text_size(ds(16.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(icon(IconName::Network, 16., theme.foreground))
                    .child(t(cx, "diagram.title")),
            )
            .child(toolbar)
            .child(body)
            .children(export_menu)
            .child(
                div().absolute().top(ds(12.)).right(ds(16.)).child(
                    div()
                        .id("diagram-x")
                        .debug_selector(|| "diagram-x".into())
                        .p(ds(2.))
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover(move |style| style.bg(theme.secondary))
                        .child(icon(IconName::X, 16., theme.foreground))
                        .on_click(move |_, window, cx| {
                            let _ = close.update(cx, |dialog, cx| dialog.close(window, cx));
                        }),
                ),
            )
    }
}

impl DiagramDialog {
    /// The panels and the canvas area (`SDD:2115-2175`).
    fn render_body(&mut self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let ready = self.diagram_ready();
        let layers_panel = if self.show_layers_panel && ready { self.render_layers_panel(window, cx) } else { None };
        let message = |id: &'static str, content: AnyElement| {
            div()
                .debug_selector(move || id.to_string())
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(theme.muted_foreground)
                .child(content)
                .into_any_element()
        };
        let main: AnyElement = if self.loading_diagram {
            let text = self.loading_text(cx).unwrap_or_default();
            message(
                "diagram-loading",
                h_flex()
                    .items_center()
                    .child(div().mr(ds(8.)).child(spinner("diagram-loading-spinner", 16., theme.muted_foreground)))
                    .child(text)
                    .into_any_element(),
            )
        } else if !ready {
            message("diagram-select-target", t(cx, "diagram.selectTarget").into_any_element())
        } else if self.tables_count() == 0 && !self.tables.is_empty() {
            message("diagram-no-matches", t(cx, "diagram.noMatches").into_any_element())
        } else {
            let overlays = self.render_canvas_overlays(window, cx);
            let can_create = self.can_create_draft_table();
            let empty_hint = self.tables.is_empty().then(|| {
                // `absolute inset-0 z-10 flex-col items-center justify-center gap-3 bg-muted/30` (`SDD:2144`).
                v_flex()
                    .debug_selector(|| "diagram-empty-hint".into())
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap(ds(12.))
                    .bg(with_opacity(theme.muted, 0.3))
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(theme.muted_foreground)
                    .child(div().max_w(ds(448.)).px(ds(16.)).child(t(cx, "diagram.emptyDesignHint")))
                    .child(if can_create {
                        // `Button v-if="canCreateDraftTable" size="sm"`: drawn disabled, the create dialog is P4.6 (R4).
                        button_frame("diagram-empty-create-table", ButtonVariant::Default, true, &theme)
                            .h(ds(32.))
                            .px(ds(12.))
                            .gap(ds(4.))
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .child(icon(IconName::Plus, 14., theme.primary_foreground))
                            .child(t(cx, "diagram.createTable"))
                            .into_any_element()
                    } else {
                        div()
                            .debug_selector(|| "diagram-empty-create-unsupported".into())
                            .max_w(ds(448.))
                            .px(ds(16.))
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .child(t(cx, "diagram.createTableNotSupported"))
                            .into_any_element()
                    })
            });
            div()
                .debug_selector(|| "diagram-pane".into())
                .relative()
                .size_full()
                .child(self.canvas.clone())
                .children(empty_hint)
                .children(overlays)
                .into_any_element()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(with_opacity(theme.muted, 0.2))
            .child(
                h_flex()
                    .min_h_0()
                    .flex_1()
                    .overflow_hidden()
                    .children(layers_panel)
                    // `h_flex` centres its items: the pane needs the full height, and is absolute so `size_full`
                    // has a definite parent.
                    .child(
                        div()
                            .relative()
                            .h_full()
                            .min_h_0()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .child(div().absolute().top_0().left_0().size_full().child(main)),
                    ),
            )
            .into_any_element()
    }

    /// The export dropdown (`DT:199-210`, `DropdownMenuContent align="end" class="w-44"`).
    fn render_export_menu(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.export_menu_open {
            return None;
        }
        let anchor = self.export_trigger_bounds.get();
        let viewport = window.viewport_size();
        let width = ds_px(176., window);
        let mut anchor_right = anchor;
        // `align="end"`: the card's right edge meets the trigger's.
        anchor_right.origin.x = (anchor.right() - width).max(Pixels::ZERO);
        let accent = theme.accent;
        let mut menu = v_flex().gap(ds(2.));
        for (index, (format, key)) in EXPORT_ROWS.iter().enumerate() {
            let (format, weak) = (*format, cx.entity().downgrade());
            menu = menu.child(
                div()
                    .id(SharedString::from(format!("diagram-export-{index}")))
                    .debug_selector(move || format!("diagram-export-{index}"))
                    .px(ds(8.))
                    .py(ds(6.))
                    .rounded(ds(4.))
                    .cursor_pointer()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .hover(move |style| style.bg(accent))
                    .child(t(cx, key))
                    .on_click(move |_, window, cx| {
                        let _ = weak.update(cx, |dialog, cx| {
                            dialog.close_export_menu(cx);
                            dialog.export_diagram(format, window, cx);
                        });
                    }),
            );
        }
        Some(
            crate::widgets::searchable_select::popover_layer(
                "diagram-export-popover",
                anchor_right,
                viewport,
                Some(176.),
                176.,
                theme,
                cx,
                |this: &mut Self, _, cx| this.close_export_menu(cx),
                |this: &mut Self, event, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_export_menu(cx);
                        cx.stop_propagation();
                    }
                },
                |_, _, _, _| false,
                menu,
            )
            .into_any_element(),
        )
    }
}

/// `EXPORT_FORMATS` (`DT:69`) with the label keys of `exportFormatLabel` (`DT:71-84`).
pub(super) const EXPORT_ROWS: [(DiagramExportFormat, &str); 5] = [
    (DiagramExportFormat::Svg, "diagram.exportSvg"),
    (DiagramExportFormat::Png, "diagram.exportPng"),
    (DiagramExportFormat::Json, "diagram.exportJson"),
    (DiagramExportFormat::Dbml, "diagram.exportDbml"),
    (DiagramExportFormat::Mermaid, "diagram.exportMermaid"),
];
