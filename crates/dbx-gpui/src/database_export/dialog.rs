//! `components/export/DatabaseExportDialog.vue` (`DED`): the form (DED:803-977), the progress view
//! (DED:980-1022) and the footer (DED:1025-1049). The form state is `model::ExportForm`, the run
//! state `model::ExportView`; the runs are `run::run_single` / `run::run_all`, detached, and only
//! watch this dialog through a weak handle (R4).
//!
//! The dialog opens on the Root dialog layer (`Workspace::open_database_export`), `sm:max-w-[480px]
//! max-h-[80vh]`. A load result applies only while the form still has the context it was started
//! for (the connection, the database, the schema) and no later load of its kind was started.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use dbx_app::database_export::{should_use_database_backup_snapshot, BackupSnapshotOptions};
use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, percentage, prelude::*, svg, Animation, AnimationExt as _, AnyElement, App, ClickEvent, Context, Entity,
    EventEmitter, FontWeight, IntoElement, PathPromptOptions, Render, Rgba, SharedString, Stateful, Subscription, Task,
    Transformation, Window,
};

use super::backend::DatabaseExportBackend;
use super::model::{
    database_split_mb, export_file_name, is_preparing, progress_percent, status_text, DatabaseExportPrefill,
    ExportForm, ExportView, Load, StatusText, POSTGRES_ALL_SCHEMAS,
};
use super::run::{now_ms, run_all, run_single, AllDatabasesJob, BatchCancel, SingleJob};
use crate::connection_dialog::widgets::{button_frame, dialog_close_slot, icon, icon_button, ButtonVariant};
use crate::grid::export::dialogs::{MAX_SPLIT_SQL_PART_MB, MIN_SPLIT_SQL_PART_MB};
use crate::grid::export::progress::group_digits;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::sidebar::layout::SidebarLayout;
use crate::tasks::model::format_elapsed_ms;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::connection_select::{ConnectionSelect, ConnectionSelectEvent, GAP_DATABASE_EXPORT};
use crate::widgets::progress_bar::{progress_bar, BarTone};
use crate::workspace::metrics::ds;

/// `sm:max-w-[480px]`.
pub const DATABASE_EXPORT_DIALOG_WIDTH: f32 = 480.;
/// `max-h-[80vh]`.
const MAX_HEIGHT_FRACTION: f32 = 0.8;
/// `max-h-44` of the database checklist.
const DATABASE_LIST_MAX_HEIGHT: f32 = 176.;
/// `max-h-40` of the table checklist.
const TABLE_LIST_MAX_HEIGHT: f32 = 160.;
/// `toast(e?.message || String(e), 5000)` (DED:350, :466) and the schema load catch (DED:748).
const ERROR_TOAST_MS: u64 = 5_000;
/// The elapsed text's `setInterval(.., 1000)` (DED:100-104).
const ELAPSED_TICK: Duration = Duration::from_secs(1);
/// Tailwind v4 `yellow-600` (`oklch(68.1% 0.162 75.834)`), not in the generated palette.
const YELLOW_600: u32 = 0xd08700;

/// What the dialog asks of the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatabaseExportDialogEvent {
    /// `open = false` (Cancel, "Run in background", Close).
    Close,
    /// `emit("openConnectionSettings", connectionId)` (DED:1011): the connection's Advanced tab.
    OpenConnectionSettings(String),
}

/// A database or schema in its select.
#[derive(Clone, Debug, PartialEq)]
pub struct NameItem {
    value: String,
    label: SharedString,
}

impl SelectItem for NameItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }
}

type NameSelect = Entity<SelectState<Vec<NameItem>>>;

pub struct DatabaseExportDialog {
    pub(super) form: ExportForm,
    pub(super) view: ExportView,
    connections: Vec<ConnectionConfig>,
    backend: Rc<dyn DatabaseExportBackend>,
    /// `exportId` (DED:83): the single run's id or the batch id.
    export_id: String,
    /// The all-databases run's cancel state, shared with its tracker handler (R5).
    batch_cancel: Option<Rc<BatchCancel>>,
    connection_select: Entity<ConnectionSelect>,
    database_select: NameSelect,
    database_items: Vec<NameItem>,
    schema_select: NameSelect,
    schema_items: Vec<NameItem>,
    database_filter: Entity<InputState>,
    table_filter: Entity<InputState>,
    split_input: Entity<InputState>,
    /// The latest load of each kind; an older result is dropped.
    databases_load: u64,
    schemas_load: u64,
    tables_load: u64,
    /// The 1 s repaint of the elapsed text, only while exporting.
    ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DatabaseExportDialogEvent> for DatabaseExportDialog {}

impl DatabaseExportDialog {
    /// The open watcher (DED:768-788) on a fresh form: the prefill, then the loads it starts.
    /// `layout` labels the connection select's groups.
    pub fn new(
        connections: Vec<ConnectionConfig>,
        layout: &SidebarLayout,
        prefill: DatabaseExportPrefill,
        backend: Rc<dyn DatabaseExportBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let db_type = prefill
            .connection_id
            .as_deref()
            .and_then(|id| connections.iter().find(|config| config.id == id))
            .map(|config| config.db_type.as_str().to_string());
        let (form, load) = ExportForm::opened(&prefill, db_type);

        let connection_select = {
            let (connections, value) = (connections.clone(), form.connection_id.clone());
            cx.new(|cx| {
                let mut select = ConnectionSelect::new(
                    "database-export-connection",
                    connections,
                    layout,
                    value,
                    GAP_DATABASE_EXPORT,
                    window,
                    cx,
                );
                select.set_placeholder(t(cx, "diff.selectConnection"));
                select
            })
        };
        let database_select = cx.new(|cx| SelectState::new(Vec::<NameItem>::new(), None, window, cx));
        let schema_select = cx.new(|cx| SelectState::new(Vec::<NameItem>::new(), None, window, cx));
        let placeholder = |key: &str, window: &mut Window, cx: &mut Context<Self>| {
            let text = t(cx, key);
            cx.new(|cx| InputState::new(window, cx).placeholder(text))
        };
        let database_filter = placeholder("databaseExport.filterDatabases", window, cx);
        let table_filter = placeholder("databaseExport.filterTables", window, cx);
        let split_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(form.options.split_part_mb_text.clone(), window, cx);
            state
        });

        let subscriptions = vec![
            cx.subscribe_in(&connection_select, window, |this, _, event: &ConnectionSelectEvent, window, cx| {
                let ConnectionSelectEvent::Changed(id) = event;
                this.select_connection(id.clone(), window, cx);
            }),
            cx.subscribe_in(&database_select, window, |this, _, event: &SelectEvent<Vec<NameItem>>, window, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.select_database(value.clone(), window, cx);
                }
            }),
            cx.subscribe_in(&schema_select, window, |this, _, event: &SelectEvent<Vec<NameItem>>, window, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.select_schema(value.clone(), window, cx);
                }
            }),
            cx.subscribe(&database_filter, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.form.database_filter = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            cx.subscribe(&table_filter, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.form.table_filter = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            cx.subscribe_in(&split_input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.form.options.split_part_mb_text = input.read(cx).value().to_string();
                }
                // `@blur="splitSqlPartMaxMb = normalizedSplitSqlPartMaxMb()"` (DED:970).
                InputEvent::Blur => this.normalize_split_mb(window, cx),
                _ => {}
            }),
        ];

        let mut dialog = Self {
            form,
            view: ExportView::default(),
            connections,
            backend,
            export_id: String::new(),
            batch_cancel: None,
            connection_select,
            database_select,
            database_items: Vec::new(),
            schema_select,
            schema_items: Vec::new(),
            database_filter,
            table_filter,
            split_input,
            databases_load: 0,
            schemas_load: 0,
            tables_load: 0,
            ticker: None,
            _subscriptions: subscriptions,
        };
        dialog.perform(load, window, cx);
        dialog
    }

    pub fn form(&self) -> &ExportForm {
        &self.form
    }

    pub fn view(&self) -> &ExportView {
        &self.view
    }

    /// The elapsed text repaints every second (only while exporting).
    pub fn is_ticking(&self) -> bool {
        self.ticker.is_some()
    }

    /// The running all-databases batch's cancel state.
    pub fn batch_cancel(&self) -> Option<Rc<BatchCancel>> {
        self.batch_cancel.clone()
    }

    /// `exportId`: the last run's id (the batch id for all databases), `""` before a run.
    pub fn export_id(&self) -> &str {
        &self.export_id
    }

    /// The Export button's label key (DED:1032).
    pub fn export_label_key(&self) -> &'static str {
        if self.form.all_databases {
            "databaseExport.exportAllDatabases"
        } else {
            "databaseExport.export"
        }
    }

    /// The Export button is enabled (`:disabled="!canExport"`, DED:120-137, DED:1030).
    pub fn can_start(&self) -> bool {
        self.form.can_export() && !self.view.exporting
    }

    /// The form shows (DED:803): no run started yet.
    fn shows_form(&self) -> bool {
        !self.view.exporting && !self.view.done && self.view.error.is_none() && !self.view.cancelled
    }

    fn config(&self, connection_id: &str) -> Option<ConnectionConfig> {
        self.connections.iter().find(|config| config.id == connection_id).cloned()
    }

    /// A run's change to the export state; the elapsed ticker follows `exporting`.
    pub(super) fn apply_view(&mut self, f: impl FnOnce(&mut ExportView), cx: &mut Context<Self>) {
        f(&mut self.view);
        self.sync_ticker(cx);
        cx.notify();
    }

    fn sync_ticker(&mut self, cx: &mut Context<Self>) {
        if !self.view.exporting {
            self.ticker = None;
            return;
        }
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(ELAPSED_TICK).await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }));
    }

    // ---------------------------------------------------------------- form transitions

    /// The connection select (DED:806); the connection watcher (DED:723-737) follows.
    fn select_connection(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let db_type = self.config(&id).map(|config| config.db_type.as_str().to_string());
        let load = self.form.set_connection(id, db_type);
        self.after_transition(window, cx);
        self.perform(load, window, cx);
    }

    fn select_database(&mut self, database: String, window: &mut Window, cx: &mut Context<Self>) {
        let load = self.form.set_database(database);
        self.after_transition(window, cx);
        self.perform(load, window, cx);
    }

    fn select_schema(&mut self, schema: String, window: &mut Window, cx: &mut Context<Self>) {
        let load = self.form.set_schema(schema);
        self.after_transition(window, cx);
        self.perform(load, window, cx);
    }

    fn after_transition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_selects(window, cx);
        cx.notify();
    }

    /// Pushes the form's lists and values into the database and schema selects.
    fn sync_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let databases: Vec<NameItem> = self
            .form
            .databases
            .iter()
            .map(|name| NameItem { value: name.clone(), label: name.clone().into() })
            .collect();
        if databases != self.database_items {
            self.database_items = databases.clone();
            self.database_select.update(cx, |select, cx| select.set_items(databases, window, cx));
        }
        let mut schemas = Vec::new();
        if self.form.shows_all_schemas_option() && !self.form.schemas.is_empty() {
            // DED:874: "All schemas" first, for PostgreSQL.
            schemas.push(NameItem { value: POSTGRES_ALL_SCHEMAS.into(), label: t(cx, "databaseExport.allSchemas") });
        }
        schemas
            .extend(self.form.schemas.iter().map(|name| NameItem { value: name.clone(), label: name.clone().into() }));
        if schemas != self.schema_items {
            self.schema_items = schemas.clone();
            self.schema_select.update(cx, |select, cx| select.set_items(schemas, window, cx));
        }
        let database = self.form.database.clone();
        let known = self.database_items.iter().any(|item| item.value == database);
        sync_value(&self.database_select, &database, known, window, cx);
        let schema = self.form.schema.clone();
        let known = self.schema_items.iter().any(|item| item.value == schema);
        sync_value(&self.schema_select, &schema, known, window, cx);
    }

    /// Performs a load the form asked for; its result applies only while still current.
    fn perform(&mut self, load: Load, window: &mut Window, cx: &mut Context<Self>) {
        let connection_id = self.form.connection_id.clone();
        let Some(config) = self.config(&connection_id) else { return };
        match load {
            Load::None => {}
            Load::Databases => {
                self.databases_load += 1;
                let generation = self.databases_load;
                let list = self.backend.list_databases(config);
                cx.spawn_in(window, async move |this, cx| {
                    let result = list.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        if this.databases_load != generation || this.form.connection_id != connection_id {
                            return;
                        }
                        let loads = this.form.apply_databases(result);
                        this.after_transition(window, cx);
                        // Every load still current, in order (`apply_databases`).
                        for load in loads {
                            this.perform(load, window, cx);
                        }
                    });
                })
                .detach();
            }
            Load::Schemas { preferred } => {
                self.schemas_load += 1;
                let generation = self.schemas_load;
                let database = self.form.database.clone();
                let list = self.backend.list_schemas(config, database.clone());
                cx.spawn_in(window, async move |this, cx| {
                    let result = list.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        let current = this.schemas_load == generation
                            && this.form.connection_id == connection_id
                            && this.form.database == database;
                        if !current {
                            return;
                        }
                        match result {
                            Ok(schemas) => {
                                let next = this.form.apply_schemas(schemas, preferred.as_deref());
                                this.after_transition(window, cx);
                                this.perform(next, window, cx);
                            }
                            // `.catch((e) => toast(String(e), 5000))` (DED:748): the form stays.
                            Err(error) => error_toast(error, cx),
                        }
                    });
                })
                .detach();
            }
            Load::Tables { preferred, preferred_many } => {
                self.tables_load += 1;
                let generation = self.tables_load;
                let (database, schema) = (self.form.database.clone(), self.form.schema.clone());
                let list = self.backend.list_tables(config, database.clone(), schema.clone());
                cx.spawn_in(window, async move |this, cx| {
                    let result = list.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        let current = this.tables_load == generation
                            && this.form.connection_id == connection_id
                            && this.form.database == database
                            && this.form.schema == schema;
                        if !current {
                            return;
                        }
                        this.form.apply_tables(result, preferred.as_deref(), &preferred_many);
                        this.after_transition(window, cx);
                    });
                })
                .detach();
            }
        }
    }

    // ---------------------------------------------------------------- checklists and options

    fn toggle_database(&mut self, name: &str, cx: &mut Context<Self>) {
        self.form.toggle_database(name);
        cx.notify();
    }

    fn toggle_table(&mut self, name: &str, cx: &mut Context<Self>) {
        self.form.toggle_table(name);
        cx.notify();
    }

    fn update_options(&mut self, f: impl FnOnce(&mut ExportForm), cx: &mut Context<Self>) {
        f(&mut self.form);
        cx.notify();
    }

    /// `splitSqlPartMaxMb = normalizedSplitSqlPartMaxMb()` on blur (DED:970).
    fn normalize_split_mb(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let normalized = database_split_mb(&self.form.options.split_part_mb_text).to_string();
        if normalized != self.form.options.split_part_mb_text {
            self.form.options.split_part_mb_text = normalized.clone();
            self.split_input.update(cx, |input, cx| input.set_value(normalized, window, cx));
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- runs

    /// `startExport` (DED:326-356) / `startAllDatabasesExport` (DED:450-469): the panel, the
    /// destination record, then the detached run. A cancelled panel starts nothing.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_start() {
            return;
        }
        if self.form.all_databases {
            self.start_all_databases(window, cx);
            return;
        }
        // `exportId.value = generateDatabaseExportId()` (DED:333).
        let export_id = uuid::Uuid::new_v4().to_string();
        self.export_id = export_id.clone();
        let split = self.form.options.split_sql_output;
        let name = export_file_name(&self.form.database, split);
        let receiver = cx.prompt_for_new_path(&panel_directory(), Some(&name));
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let path = match receiver.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    cx.update(|cx| error_toast(error.to_string(), cx));
                    return;
                }
            };
            // `api.recordDatabaseExportDestination(await dirname(path))` (DED:347-348).
            let directory = path.parent().map(PathBuf::from).unwrap_or_default();
            if let Err(error) = backend.record_destination(directory).await {
                cx.update(|cx| error_toast(error, cx));
                return;
            }
            let Ok(Some((form, config))) =
                this.read_with(cx, |this, _| this.config(&this.form.connection_id).map(|c| (this.form.clone(), c)))
            else {
                return;
            };
            let file_path = path.to_string_lossy().into_owned();
            let snapshot = BackupSnapshotOptions {
                connection_id: form.connection_id.clone(),
                database: form.database.clone(),
                enabled: should_use_database_backup_snapshot(Some(config.db_type), form.options.include_data),
            };
            let label = if form.database.is_empty() { "database".to_string() } else { form.database.clone() };
            let job =
                SingleJob { request: form.single_request(&export_id, &file_path, None), export_id, snapshot, label };
            run_single(job, backend, this, cx).await;
        })
        .detach();
    }

    fn start_all_databases(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        // `open({ directory: true, multiple: false, title })`: gpui's panel takes no title.
        let receiver =
            cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let directory = match receiver.await {
                Ok(Ok(Some(paths))) if paths.len() == 1 => paths.into_iter().next().unwrap_or_default(),
                Ok(Ok(_)) | Err(_) => return,
                Ok(Err(error)) => {
                    cx.update(|cx| error_toast(error.to_string(), cx));
                    return;
                }
            };
            if let Err(error) = backend.record_destination(directory.clone()).await {
                cx.update(|cx| error_toast(error, cx));
                return;
            }
            let batch_id = uuid::Uuid::new_v4().to_string();
            let cancel = Rc::new(BatchCancel::default());
            let started = this.update(cx, |this, _| {
                let config = this.config(&this.form.connection_id)?;
                this.export_id = batch_id.clone();
                this.batch_cancel = Some(cancel.clone());
                Some((this.form.clone(), config))
            });
            let Ok(Some((form, config))) = started else { return };
            let job = AllDatabasesJob {
                batch_id,
                databases: form.selected_databases.clone(),
                directory: directory.to_string_lossy().into_owned(),
                snapshot_enabled: should_use_database_backup_snapshot(Some(config.db_type), form.options.include_data),
                form,
                config,
            };
            run_all(job, cancel, backend, this, cx).await;
        })
        .detach();
    }

    /// `cancelExport` (DED:631-644).
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.export_id.is_empty() {
            return;
        }
        if self.form.all_databases {
            let now = now_ms(cx);
            self.apply_view(
                |view| {
                    view.cancelled = true;
                    view.finish_timing(now);
                    view.exporting = false;
                },
                cx,
            );
            if let Some(cancel) = self.batch_cancel.clone() {
                cancel.cancel(&self.backend, cx);
            }
        } else {
            let cancel = self.backend.cancel(self.export_id.clone());
            cx.spawn(async move |_, _| cancel.await).detach();
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(DatabaseExportDialogEvent::Close);
    }
}

/// The save panel's folder: Downloads, else home (as the SQLite backup panel).
fn panel_directory() -> PathBuf {
    dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."))
}

fn error_toast(message: String, cx: &mut App) {
    crate::workspace::title_bar::Toast::show(message.into(), Duration::from_millis(ERROR_TOAST_MS), cx);
}

/// Selects `value` when listed, else clears the selection (Reka shows no value it lacks).
fn sync_value(select: &NameSelect, value: &str, known: bool, window: &mut Window, cx: &mut App) {
    let current = select.read(cx).selected_value().cloned();
    let desired = (known && !value.is_empty()).then(|| value.to_string());
    if current == desired {
        return;
    }
    select.update(cx, |select, cx| match desired {
        Some(value) => select.set_selected_value(&value, window, cx),
        None => select.set_selected_index(None, window, cx),
    });
}

// -------------------------------------------------------------------- rendering helpers

/// `Label class="text-xs"`: `text-xs leading-none font-medium`.
fn label(text: SharedString) -> gpui_kit::Div {
    div().text_size(ds(12.)).line_height(ds(12.)).font_weight(FontWeight::MEDIUM).child(text)
}

/// `CheckSquare` (`text-primary`) or `Square` (`text-muted-foreground/40`), `w-3.5 h-3.5 shrink-0`.
fn check_icon(checked: bool, theme: &DbxTheme) -> gpui_kit::Svg {
    if checked {
        icon(IconName::SquareCheckBig, 14., theme.primary)
    } else {
        icon(IconName::Square, 14., with_opacity(theme.muted_foreground, 0.4))
    }
}

/// `Button variant=.. size="sm"`: `h-7 gap-1 px-2.5 text-[0.8rem]`, an optional 14 px leading
/// icon at `mr-1.5` (`mr-1` for the Wrench, DED:1012).
fn sm_button(
    id: &'static str,
    variant: ButtonVariant,
    leading: Option<(IconName, f32)>,
    label: SharedString,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    let color = match variant {
        ButtonVariant::Default => theme.primary_foreground,
        ButtonVariant::Destructive => theme.destructive,
        _ => theme.foreground,
    };
    button_frame(id, variant, disabled, theme)
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(4.))
        .text_size(ds(12.8))
        .line_height(ds(16.))
        .when_some(leading, |button, (name, margin)| button.child(icon(name, 14., color).mr(ds(margin))))
        .child(label)
}

/// The checklist's filter: `Input class="h-7 pl-7 text-xs"` behind a 14 px `Search` icon.
fn filter_input(state: &Entity<InputState>, theme: &DbxTheme) -> impl IntoElement {
    Styled::h(Input::new(state), ds(28.)).text_size(ds(12.)).rounded(theme.radius_md).prefix(icon(
        IconName::Search,
        14.,
        theme.muted_foreground,
    ))
}

/// One checklist row (DED:846-850, :908-912): `flex w-full min-w-0 items-center gap-2 rounded
/// px-1.5 py-1 text-left text-xs hover:bg-muted`.
fn check_list_row(id: String, checked: bool, name: &str, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    let hover = theme.muted;
    let selector = id.clone();
    h_flex()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w_0()
        .items_center()
        .gap(ds(8.))
        .rounded(ds(4.))
        .px(ds(6.))
        .py(ds(4.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(check_icon(checked, theme))
        .child(div().min_w_0().truncate().child(name.to_string()))
}

/// An option row (DED:925-954): `flex items-center gap-2 cursor-pointer text-xs`.
fn option_row(
    id: &'static str,
    checked: bool,
    enabled: bool,
    text: SharedString,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .items_center()
        .gap(ds(8.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .map(|row| {
            if enabled {
                row.cursor_pointer()
            } else {
                // `cursor-not-allowed text-muted-foreground/50`.
                row.text_color(with_opacity(theme.muted_foreground, 0.5))
            }
        })
        .child(check_icon(checked, theme))
        .child(text)
}

/// The spinning `Loader2 h-3.5 w-3.5 text-primary` of the status line (DED:986).
fn spinner(color: Rgba) -> impl IntoElement {
    svg().path(IconName::LoaderCircle.path()).size(ds(14.)).flex_shrink_0().text_color(color).with_animation(
        "database-export-spinner",
        Animation::new(Duration::from_secs(1)).repeat(),
        |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
    )
}

fn muted_xs(text: SharedString, theme: &DbxTheme) -> gpui_kit::Div {
    div().text_size(ds(12.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(text)
}

/// A select trigger `h-8 text-xs` (DED:857, :869).
fn name_select(id: &'static str, state: &NameSelect, placeholder: SharedString) -> impl IntoElement {
    div()
        .debug_selector(move || id.to_string())
        .w_full()
        .min_w_0()
        .text_size(ds(12.))
        .line_height(ds(16.))
        .child(Styled::h(Select::new(state).placeholder(placeholder), ds(32.)).w_full().text_size(ds(12.)))
}

impl DatabaseExportDialog {
    /// The checklist box (DED:832-852, :894-914).
    #[allow(clippy::too_many_arguments)]
    fn checklist(
        &self,
        prefix: &'static str,
        filter: &Entity<InputState>,
        select_all: SharedString,
        clear: SharedString,
        rows: Vec<AnyElement>,
        max_height: f32,
        on_select_all: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        on_clear: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        theme: &DbxTheme,
    ) -> impl IntoElement {
        let link_button = |id: &'static str, text: SharedString| {
            // `variant="outline" size="sm" class="h-7 px-2 text-xs"`.
            button_frame(id, ButtonVariant::Outline, false, theme)
                .h(ds(28.))
                .px(ds(8.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .child(text)
        };
        let (select_id, clear_id, list_id) = match prefix {
            "database" => (
                "database-export-select-all-databases",
                "database-export-clear-databases",
                "database-export-database-list",
            ),
            _ => ("database-export-select-all-tables", "database-export-clear-tables", "database-export-table-list"),
        };
        v_flex()
            .gap(ds(8.))
            .rounded(ds(4.))
            .border_1()
            .border_color(with_opacity(theme.border, 0.6))
            .p(ds(8.))
            .child(filter_input(filter, theme))
            .child(
                h_flex()
                    .items_center()
                    .gap(ds(8.))
                    .child(link_button(select_id, select_all).on_click(on_select_all))
                    .child(link_button(clear_id, clear).on_click(on_clear)),
            )
            .child(
                v_flex()
                    .id(list_id)
                    .debug_selector(move || list_id.to_string())
                    .max_h(ds(max_height))
                    .overflow_y_scroll()
                    .gap(ds(4.))
                    .pr(ds(4.))
                    .children(rows),
            )
    }

    /// The connection, database, schema and table selection and the options (DED:803-977).
    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let form = &self.form;
        let mut section = v_flex().gap(ds(12.)).child(
            v_flex().gap(ds(6.)).child(label(t(cx, "transfer.sourceConnection"))).child(self.connection_select.clone()),
        );

        if form.shows_database_checklist() {
            let selected = form.selected_databases.len().to_string();
            let rows: Vec<AnyElement> = form
                .filtered_databases()
                .into_iter()
                .map(|name| {
                    let checked = form.selected_databases.contains(name);
                    let target = name.clone();
                    check_list_row(format!("database-export-database-{name}"), checked, name, &theme)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_database(&target, cx)))
                        .into_any_element()
                })
                .collect();
            section = section.child(
                v_flex()
                    .gap(ds(8.))
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap(ds(8.))
                            .child(label(t(cx, "databaseExport.databaseSelection")))
                            .child(
                                div().text_size(ds(11.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(
                                    t_args(
                                        cx,
                                        "databaseExport.selectedDatabases",
                                        &[("selected", &selected), ("total", &form.databases.len().to_string())],
                                    ),
                                ),
                            ),
                    )
                    .child(self.checklist(
                        "database",
                        &self.database_filter,
                        t(cx, "databaseExport.selectAllDatabases"),
                        t(cx, "databaseExport.clearDatabases"),
                        rows,
                        DATABASE_LIST_MAX_HEIGHT,
                        cx.listener(|this, _, _, cx| this.update_options(ExportForm::select_filtered_databases, cx)),
                        cx.listener(|this, _, _, cx| this.update_options(ExportForm::clear_filtered_databases, cx)),
                        &theme,
                    )),
            );
        } else if form.shows_database_select() {
            section =
                section.child(v_flex().gap(ds(6.)).child(label(t(cx, "transfer.sourceDatabase"))).child(name_select(
                    "database-export-database",
                    &self.database_select,
                    t(cx, "diff.selectDatabase"),
                )));
        }

        if form.shows_schema_select() {
            section = section.child(v_flex().gap(ds(6.)).child(label(t(cx, "diff.selectSchema"))).child(name_select(
                "database-export-schema",
                &self.schema_select,
                t(cx, "diff.selectSchema"),
            )));
        }

        if form.shows_table_selection() {
            let mut tables = v_flex().gap(ds(8.)).child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(ds(8.))
                    .child(label(t(cx, "databaseExport.tableSelection")))
                    .when(!form.tables.is_empty(), |row| {
                        row.child(
                            div().text_size(ds(11.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(
                                t_args(
                                    cx,
                                    "databaseExport.selectedTables",
                                    &[
                                        ("selected", &form.selected_tables.len().to_string()),
                                        ("total", &form.tables.len().to_string()),
                                    ],
                                ),
                            ),
                        )
                    }),
            );
            tables = if form.loading_tables {
                tables.child(
                    muted_xs(t(cx, "databaseExport.loadingTables"), &theme)
                        .debug_selector(|| "database-export-tables-loading".into()),
                )
            } else if let Some(error) = &form.table_error {
                tables.child(
                    div()
                        .debug_selector(|| "database-export-table-error".into())
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.destructive)
                        .child(t_args(cx, "databaseExport.tableLoadError", &[("error", error)])),
                )
            } else if !form.tables.is_empty() {
                let rows: Vec<AnyElement> = form
                    .filtered_tables()
                    .into_iter()
                    .map(|name| {
                        let checked = form.selected_tables.contains(name);
                        let target = name.clone();
                        check_list_row(format!("database-export-table-{name}"), checked, name, &theme)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_table(&target, cx)))
                            .into_any_element()
                    })
                    .collect();
                tables.child(self.checklist(
                    "table",
                    &self.table_filter,
                    t(cx, "databaseExport.selectAllTables"),
                    t(cx, "databaseExport.clearTables"),
                    rows,
                    TABLE_LIST_MAX_HEIGHT,
                    cx.listener(|this, _, _, cx| this.update_options(ExportForm::select_filtered_tables, cx)),
                    cx.listener(|this, _, _, cx| this.update_options(ExportForm::clear_filtered_tables, cx)),
                    &theme,
                ))
            } else {
                tables.child(muted_xs(t(cx, "databaseExport.noTables"), &theme))
            };
            section = section.child(tables);
        }

        section.child(self.render_options(cx))
    }

    /// The options (DED:921-976).
    fn render_options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let form = &self.form;
        let options = &form.options;
        let toggle = |f: fn(&mut ExportForm)| cx.listener(move |this, _, _, cx| this.update_options(f, cx));
        let mut rows = v_flex()
            .gap(ds(10.))
            .pt(ds(4.))
            .child(
                // `text-xs font-medium text-muted-foreground uppercase tracking-wider`.
                div()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "databaseExport.options").to_uppercase()),
            )
            .child(
                option_row(
                    "database-export-include-structure",
                    options.include_structure,
                    true,
                    t(cx, "databaseExport.includeStructure"),
                    &theme,
                )
                .on_click(toggle(|form| form.options.include_structure = !form.options.include_structure)),
            );
        if form.shows_create_database() {
            rows = rows.child(
                option_row(
                    "database-export-include-create-database",
                    options.include_create_database,
                    true,
                    t(cx, "databaseExport.includeCreateDatabase"),
                    &theme,
                )
                .on_click(toggle(|form| form.options.include_create_database = !form.options.include_create_database)),
            );
        }
        rows = rows.child(
            option_row(
                "database-export-drop-table",
                form.drop_table_checked(),
                form.drop_table_enabled(),
                t(cx, "databaseExport.dropTableIfExists"),
                &theme,
            )
            .on_click(toggle(ExportForm::toggle_drop_table_if_exists)),
        );
        if form.shows_omit_auto_increment() {
            rows = rows.child(
                option_row(
                    "database-export-omit-auto-increment",
                    options.omit_auto_increment,
                    true,
                    t(cx, "databaseExport.omitAutoIncrement"),
                    &theme,
                )
                .on_click(toggle(|form| form.options.omit_auto_increment = !form.options.omit_auto_increment)),
            );
        }
        rows = rows
            .child(
                option_row(
                    "database-export-include-data",
                    options.include_data,
                    true,
                    t(cx, "databaseExport.includeData"),
                    &theme,
                )
                .on_click(toggle(|form| form.options.include_data = !form.options.include_data)),
            )
            .child(
                option_row(
                    "database-export-include-objects",
                    options.include_objects,
                    true,
                    t(cx, "databaseExport.includeObjects"),
                    &theme,
                )
                .on_click(toggle(|form| form.options.include_objects = !form.options.include_objects)),
            )
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(ds(8.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .child(
                        option_row(
                            "database-export-split",
                            options.split_sql_output,
                            true,
                            t(cx, "databaseExport.splitSqlOutput"),
                            &theme,
                        )
                        .min_w_0()
                        .on_click(toggle(|form| form.options.split_sql_output = !form.options.split_sql_output)),
                    )
                    .when(options.split_sql_output, |row| {
                        // `Input class="h-7 w-24 text-xs"` (DED:961-971).
                        row.child(
                            div()
                                .debug_selector(|| "database-export-split-mb".into())
                                .w(ds(96.))
                                .flex_shrink_0()
                                .child(
                                    Styled::h(Input::new(&self.split_input), ds(28.))
                                        .text_size(ds(12.))
                                        .rounded(theme.radius_md),
                                ),
                        )
                    }),
            );
        if options.split_sql_output {
            rows = rows.child(
                div().pl(ds(20.)).text_size(ds(11.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(
                    t_args(
                        cx,
                        "databaseExport.splitSqlOutputDescription",
                        &[("min", &MIN_SPLIT_SQL_PART_MB.to_string()), ("max", &MAX_SPLIT_SQL_PART_MB.to_string())],
                    ),
                ),
            );
        }
        rows
    }

    /// The progress view (DED:980-1022).
    fn render_progress(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let view = &self.view;
        let all = self.form.all_databases;
        let preparing = is_preparing(view);
        let mut column = v_flex().debug_selector(|| "database-export-progress-view".into()).py(ds(12.)).gap(ds(12.));
        if all && view.batch_total > 0 {
            column = column.child(
                muted_xs(
                    t_args(
                        cx,
                        "databaseExport.currentDatabase",
                        &[("current", &view.batch_index.to_string()), ("total", &view.batch_total.to_string())],
                    ),
                    &theme,
                )
                .debug_selector(|| "database-export-batch-line".into()),
            );
        }

        let mut details = v_flex().gap(ds(8.));
        if !all || !view.done {
            let running = view.exporting && !view.done && view.error.is_none() && !view.cancelled;
            let text = match status_text(view) {
                StatusText::Preparing => t(cx, "databaseExport.preparing"),
                StatusText::PreparingObject(object) => {
                    t_args(cx, "databaseExport.preparingObject", &[("object", &object)])
                }
                StatusText::Exporting => t(cx, "databaseExport.exporting"),
                StatusText::CurrentTable { table, current, total } => t_args(
                    cx,
                    "databaseExport.currentTable",
                    &[("table", &table), ("current", &current.to_string()), ("total", &total.to_string())],
                ),
            };
            details = details.child(
                h_flex()
                    .debug_selector(|| "database-export-status".into())
                    .items_center()
                    .gap(ds(8.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .when(running, |row| row.child(spinner(theme.primary)))
                    .child(text),
            );
        }
        let tone = if view.error.is_some() {
            BarTone::Destructive
        } else if view.cancelled {
            BarTone::Warning
        } else if view.done {
            BarTone::Success
        } else {
            BarTone::Primary
        };
        let percent = if preparing { None } else { Some(if view.done { 100 } else { progress_percent(view, all) }) };
        details = details.child(progress_bar("database-export-bar", percent, tone, &theme));
        if let Some(progress) = view.progress.as_ref().filter(|_| !preparing) {
            let count = group_digits(progress.rows_exported);
            let text = if all {
                t_args(cx, "databaseExport.allRowsExported", &[("count", &count)])
            } else {
                t_args(
                    cx,
                    "databaseExport.rowsExported",
                    &[
                        ("current", &progress.object_index.to_string()),
                        ("total", &progress.total_objects.to_string()),
                        ("count", &count),
                    ],
                )
            };
            details = details.child(muted_xs(text, &theme).debug_selector(|| "database-export-rows".into()));
        }
        if let Some(elapsed) = view.elapsed_ms(now_ms(cx)) {
            let duration = format_elapsed_ms(i64::try_from(elapsed).unwrap_or(i64::MAX));
            details = details.child(
                muted_xs(t_args(cx, "exportProgress.elapsed", &[("duration", &duration)]), &theme)
                    .debug_selector(|| "database-export-elapsed".into()),
            );
        }
        column = column.child(details);

        // The status messages (DED:1004-1021).
        if view.done {
            column = column.child(
                div()
                    .debug_selector(|| "database-export-success".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tailwind("green-600"))
                    .child(t(cx, "databaseExport.exportSuccess")),
            );
        }
        let warning = view.warning.as_deref().filter(|warning| !warning.is_empty());
        if let (true, Some(warning)) = (view.done, warning) {
            let amber = if theme.dark { tailwind("amber-400") } else { tailwind("amber-600") };
            let mut block = v_flex().gap(ds(8.)).child(
                div()
                    .debug_selector(|| "database-export-warning".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(amber)
                    .child(warning.to_string()),
            );
            if self.form.can_change_query_timeout(Some(warning)) {
                block = block.child(
                    h_flex().child(
                        sm_button(
                            "database-export-change-timeout",
                            ButtonVariant::Outline,
                            Some((IconName::Wrench, 4.)),
                            t(cx, "editor.changeQueryTimeout"),
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let id = this.form.connection_id.clone();
                            cx.emit(DatabaseExportDialogEvent::OpenConnectionSettings(id));
                        })),
                    ),
                );
            }
            column = column.child(block);
        } else if let Some(error) = &view.error {
            column = column.child(
                div()
                    .debug_selector(|| "database-export-error".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.destructive)
                    .child(t_args(cx, "databaseExport.exportError", &[("error", error)])),
            );
        } else if view.cancelled {
            column = column.child(
                div()
                    .debug_selector(|| "database-export-cancelled".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(gpui_kit::rgb(YELLOW_600))
                    .child(t(cx, "databaseExport.exportCancelled")),
            );
        }
        column
    }

    /// The footer (DED:1025-1049).
    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let row = h_flex()
            .w_full()
            .justify_end()
            .gap(ds(8.))
            .p(ds(16.))
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5));
        if self.shows_form() {
            let label = t(cx, self.export_label_key());
            let enabled = self.can_start();
            row.child(
                sm_button(
                    "database-export-cancel-form",
                    ButtonVariant::Outline,
                    None,
                    t(cx, "transfer.cancel"),
                    false,
                    &theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(
                sm_button(
                    "database-export-start",
                    ButtonVariant::Default,
                    Some((IconName::Download, 6.)),
                    label,
                    !enabled,
                    &theme,
                )
                .when(enabled, |button| button.on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))),
            )
        } else if self.view.exporting {
            row.child(
                sm_button(
                    "database-export-background",
                    ButtonVariant::Outline,
                    None,
                    t(cx, "databaseExport.runInBackground"),
                    false,
                    &theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(
                sm_button(
                    "database-export-cancel",
                    ButtonVariant::Destructive,
                    Some((IconName::X, 6.)),
                    t(cx, "transfer.cancel"),
                    false,
                    &theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
        } else {
            row.child(
                sm_button("database-export-close", ButtonVariant::Default, None, t(cx, "common.close"), false, &theme)
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
        }
    }
}

impl Render for DatabaseExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let max_height = window.viewport_size().height * MAX_HEIGHT_FRACTION;
        // `DialogTitle class="flex items-center gap-2"` with `Download w-4 h-4`.
        let title = h_flex()
            .debug_selector(|| "database-export-title".into())
            .items_center()
            .gap(ds(8.))
            .text_size(ds(16.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(icon(IconName::Download, 16., theme.foreground))
            .child(t(cx, "databaseExport.title"));
        // `flex-1 min-h-0 overflow-auto space-y-4 py-2`.
        let mut body = v_flex().gap(ds(16.));
        if self.shows_form() {
            body = body.child(self.render_form(cx));
        } else {
            body = body.child(self.render_progress(cx));
        }
        let close = dialog_close_slot(
            "database-export-x-slot",
            icon_button("database-export-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        v_flex()
            .id("database-export-dialog")
            .debug_selector(|| "database-export-dialog".into())
            .relative()
            .w_full()
            .min_w_0()
            .max_h(max_height)
            .overflow_hidden()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .child(
                v_flex().flex_1().min_h_0().p(ds(16.)).gap(ds(16.)).child(title).child(
                    div().id("database-export-body").flex_1().min_h_0().overflow_y_scroll().py(ds(8.)).child(body),
                ),
            )
            .child(self.render_footer(cx))
            .child(div().absolute().top(ds(8.)).right(ds(8.)).child(close))
    }
}

/// The fake backend and the workspace harness the dialog and run tests share.
#[cfg(test)]
pub(super) mod test_support {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::Arc;

    use dbx_app::database_export::{BackupSnapshotOptions, DatabaseExportRequest, ExportProgress, ExportStatus};
    use dbx_core::models::connection::ConnectionConfig;
    use futures::channel::{mpsc, oneshot};
    use futures::future::LocalBoxFuture;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::DatabaseExportDialog;
    use crate::database_export::backend::DatabaseExportBackend;
    use crate::database_export::model::DatabaseExportPrefill;
    use crate::query::guards::tests::ManualClock;
    use crate::query::query_surface::tests::wait_until;
    use crate::services;
    use crate::tasks::{self, TaskTrackerView};
    use crate::workspace::title_bar::Toast;
    use crate::workspace::Workspace;

    /// One `run_export` call: what it was given, and the ends the test drives.
    pub(crate) struct FakeRun {
        pub(crate) request: DatabaseExportRequest,
        pub(crate) snapshot: BackupSnapshotOptions,
        progress: Option<mpsc::UnboundedSender<ExportProgress>>,
        finish: Option<oneshot::Sender<Result<ExportProgress, String>>>,
    }

    #[derive(Default)]
    pub(crate) struct FakeState {
        /// `list_databases` by connection id.
        pub(crate) databases: HashMap<String, Result<Vec<String>, String>>,
        /// `list_schemas` by database.
        pub(crate) schemas: HashMap<String, Result<Vec<String>, String>>,
        /// `list_tables` by `(database, schema)`.
        pub(crate) tables: HashMap<(String, String), Result<Vec<String>, String>>,
        pub(crate) record_error: Option<String>,
        pub(crate) recorded: Vec<PathBuf>,
        pub(crate) runs: Vec<FakeRun>,
        /// The snapshot sessions opened and rolled back (as `run_with_database_backup_snapshot`:
        /// opened when the run is called, rolled back once the export settled).
        pub(crate) snapshot_begins: usize,
        pub(crate) snapshot_ends: usize,
        pub(crate) cancelled: Vec<String>,
        /// A cancel is recorded but the run goes on (it finished before it saw the flag).
        pub(crate) ignore_cancel: bool,
    }

    /// A [`DatabaseExportBackend`] on the GPUI executor only (no tokio): every list answers at
    /// once from [`FakeState`], every run waits for the test ([`Self::emit`], [`Self::finish`]),
    /// and a cancel of a pending run ends it `Cancelled`, as the core does (unless
    /// `ignore_cancel`).
    #[derive(Default)]
    pub(crate) struct FakeExportBackend {
        pub(crate) state: Rc<RefCell<FakeState>>,
    }

    pub(crate) fn progress(status: ExportStatus, index: usize, total: usize, rows: u64) -> ExportProgress {
        ExportProgress {
            export_id: String::new(),
            current_object: if total > 0 { format!("t{index}") } else { String::new() },
            object_index: index,
            total_objects: total,
            rows_exported: rows,
            total_rows: None,
            status,
            error: None,
            preparing: false,
            error_count: 0,
            error_summary: None,
        }
    }

    impl FakeExportBackend {
        pub(crate) fn run_count(&self) -> usize {
            self.state.borrow().runs.len()
        }

        pub(crate) fn request(&self, index: usize) -> DatabaseExportRequest {
            self.state.borrow().runs[index].request.clone()
        }

        pub(crate) fn snapshot(&self, index: usize) -> BackupSnapshotOptions {
            self.state.borrow().runs[index].snapshot.clone()
        }

        /// Sends one progress event of run `index` (its export id filled in).
        pub(crate) fn emit(&self, index: usize, mut event: ExportProgress) {
            let state = self.state.borrow();
            let run = &state.runs[index];
            event.export_id = run.request.export_id.clone();
            if let Some(sender) = run.progress.as_ref() {
                let _ = sender.unbounded_send(event);
            }
        }

        /// Ends run `index`: the progress channel closes, then the run resolves with `result`.
        pub(crate) fn finish(&self, index: usize, result: Result<ExportProgress, String>) {
            let mut state = self.state.borrow_mut();
            let run = &mut state.runs[index];
            let export_id = run.request.export_id.clone();
            run.progress = None;
            if let Some(finish) = run.finish.take() {
                let _ = finish.send(result.map(|mut terminal| {
                    terminal.export_id = export_id;
                    terminal
                }));
            }
        }

        /// Emits `event` and ends the run with it (`Ok` unless it is an `Error` event).
        pub(crate) fn complete(&self, index: usize, event: ExportProgress) {
            self.emit(index, event.clone());
            let result = match event.status {
                ExportStatus::Error => Err(event.error.clone().unwrap_or_else(|| "Export failed".into())),
                _ => Ok(event),
            };
            self.finish(index, result);
        }
    }

    impl DatabaseExportBackend for FakeExportBackend {
        fn list_databases(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
            let result = self.state.borrow().databases.get(&config.id).cloned().unwrap_or(Ok(Vec::new()));
            Box::pin(futures::future::ready(result))
        }

        fn list_schemas(
            &self,
            _config: ConnectionConfig,
            database: String,
        ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
            let result = self.state.borrow().schemas.get(&database).cloned().unwrap_or(Ok(Vec::new()));
            Box::pin(futures::future::ready(result))
        }

        fn list_tables(
            &self,
            _config: ConnectionConfig,
            database: String,
            schema: String,
        ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
            let result = self.state.borrow().tables.get(&(database, schema)).cloned().unwrap_or(Ok(Vec::new()));
            Box::pin(futures::future::ready(result))
        }

        fn record_destination(&self, directory: PathBuf) -> LocalBoxFuture<'static, Result<(), String>> {
            let mut state = self.state.borrow_mut();
            state.recorded.push(directory);
            let result = state.record_error.clone().map_or(Ok(()), Err);
            Box::pin(futures::future::ready(result))
        }

        fn run_export(
            &self,
            request: DatabaseExportRequest,
            snapshot: BackupSnapshotOptions,
            progress: mpsc::UnboundedSender<ExportProgress>,
        ) -> LocalBoxFuture<'static, Result<ExportProgress, String>> {
            let (finish, finished) = oneshot::channel();
            let enabled = snapshot.enabled;
            {
                let mut state = self.state.borrow_mut();
                if enabled {
                    state.snapshot_begins += 1;
                }
                state.runs.push(FakeRun { request, snapshot, progress: Some(progress), finish: Some(finish) });
            }
            let state = self.state.clone();
            Box::pin(async move {
                let result = finished.await.unwrap_or_else(|_| Err("fake run dropped".into()));
                if enabled {
                    state.borrow_mut().snapshot_ends += 1;
                }
                result
            })
        }

        fn cancel(&self, export_id: String) -> LocalBoxFuture<'static, ()> {
            self.state.borrow_mut().cancelled.push(export_id.clone());
            if self.state.borrow().ignore_cancel {
                return Box::pin(futures::future::ready(()));
            }
            let pending = self
                .state
                .borrow()
                .runs
                .iter()
                .position(|run| run.request.export_id == export_id && run.finish.is_some());
            if let Some(index) = pending {
                self.complete(index, progress(ExportStatus::Cancelled, 0, 0, 0));
            }
            Box::pin(futures::future::ready(()))
        }
    }

    pub(crate) struct Harness {
        pub(crate) workspace: Entity<Workspace>,
        pub(crate) cx: VisualTestContext,
        pub(crate) fake: Rc<FakeExportBackend>,
        pub(crate) clock: Arc<ManualClock>,
        pub(crate) toasts: Rc<RefCell<Vec<String>>>,
        pub(crate) dir: tempfile::TempDir,
    }

    fn config(value: serde_json::Value) -> ConnectionConfig {
        serde_json::from_value(value).expect("config")
    }

    /// The workspace with three saved connections: SQLite `c1`, PostgreSQL `c2` (database
    /// `app`), MySQL `c3`; the tracker on a manual clock; every toast recorded.
    pub(crate) fn harness(cx: &mut TestAppContext) -> Harness {
        let dir = tempfile::tempdir().expect("temp dir");
        let clock = Arc::new(ManualClock::default());
        {
            let clock = clock.clone();
            cx.update(|cx| tasks::install_with_clock(cx, Arc::new(clock)));
        }
        let sqlite_file = dir.path().join("local.db");
        // The sidebar-event test opens the dialog on the real backend, which connects to this file.
        rusqlite::Connection::open(&sqlite_file).unwrap().execute_batch("CREATE TABLE t (id INTEGER);").unwrap();
        let configs = vec![
            config(json!({
                "id": "c1", "name": "Local", "db_type": "sqlite", "host": sqlite_file.to_string_lossy(), "port": 0,
                "username": "", "password": "",
            })),
            config(json!({
                "id": "c2", "name": "Pg", "db_type": "postgres", "host": "127.0.0.1", "port": 5432,
                "username": "u", "password": "", "database": "app",
            })),
            config(json!({
                "id": "c3", "name": "My", "db_type": "mysql", "host": "127.0.0.1", "port": 3306,
                "username": "u", "password": "", "database": "shop",
            })),
        ];
        let (workspace, mut cx) = crate::workspace::tests::setup(cx, &dir, |services| {
            let runtime = services::runtime().unwrap();
            for config in configs {
                runtime.block_on(services.connections().upsert(config)).unwrap();
            }
        });
        wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).saved_connections().len() == 3));
        cx.update(|window, cx| {
            crate::connection_dialog::dialog::init(cx);
            crate::connection_dialog::config::init(cx);
            // Closed Root dialogs leave the tree at once (the test clock does not advance).
            cx.set_reduce_motion(true);
            window.activate_window();
        });
        let toasts: Rc<RefCell<Vec<String>>> = Rc::default();
        let sink = toasts.clone();
        cx.update(|_, cx| {
            cx.observe_global::<Toast>(move |cx| {
                if let Some(message) = Toast::message(cx) {
                    sink.borrow_mut().push(message.to_string());
                }
            })
            .detach()
        });
        Harness { workspace, cx, fake: Rc::new(FakeExportBackend::default()), clock, toasts, dir }
    }

    impl Harness {
        /// `Workspace::open_database_export` over the fake; the loads it starts have answered.
        pub(crate) fn open(&mut self, prefill: DatabaseExportPrefill) -> Entity<DatabaseExportDialog> {
            let backend: Rc<dyn DatabaseExportBackend> = self.fake.clone();
            let workspace = self.workspace.clone();
            let dialog = self.cx.update(|window, cx| {
                workspace.update(cx, |workspace, cx| workspace.open_database_export_with(prefill, backend, window, cx))
            });
            self.cx.run_until_parked();
            dialog
        }

        /// The fake's answers for MySQL `c3`: databases `shop` and `crm`, tables of `shop`.
        pub(crate) fn mysql_lists(&self) {
            let mut state = self.fake.state.borrow_mut();
            state.databases.insert("c3".into(), Ok(vec!["shop".into(), "crm".into()]));
            state
                .tables
                .insert(("shop".into(), "shop".into()), Ok(vec!["users".into(), "orders".into(), "items".into()]));
        }

        pub(crate) fn tracker(&mut self) -> Entity<TaskTrackerView> {
            self.cx.update(|_, cx| tasks::tracker(cx).expect("tracker installed"))
        }

        /// Clicks the Export button's action and answers the save panel with `file`.
        pub(crate) fn start_single(&mut self, dialog: &Entity<DatabaseExportDialog>, file: &Path) {
            self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.start(window, cx)));
            self.cx.run_until_parked();
            assert!(self.cx.did_prompt_for_new_path(), "the save panel opens");
            let chosen = file.to_path_buf();
            self.cx.simulate_new_path_selection(move |_| Some(chosen));
            self.cx.run_until_parked();
        }

        /// Starts an all-databases run into `directory`.
        pub(crate) fn start_all(&mut self, dialog: &Entity<DatabaseExportDialog>, directory: &Path) {
            self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.start(window, cx)));
            self.cx.run_until_parked();
            assert!(self.cx.did_prompt_for_paths(), "the directory panel opens");
            let chosen = directory.to_path_buf();
            self.cx.simulate_path_prompt_response(move |options| {
                assert!(options.directories && !options.files && !options.multiple);
                Some(vec![chosen])
            });
            self.cx.run_until_parked();
        }

        pub(crate) fn t(&mut self, key: &str) -> String {
            self.cx.update(|_, cx| crate::i18n::t(cx, key).to_string())
        }

        pub(crate) fn t_args(&mut self, key: &str, args: &[(&str, &str)]) -> String {
            self.cx.update(|_, cx| crate::i18n::t_args(cx, key, args).to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use dbx_app::database_export::ExportStatus;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Modifiers, TestAppContext};

    use super::test_support::{harness, progress};
    use super::*;
    use crate::tasks::model::{DatabaseExportSource, TaskKind, TaskStatus};

    fn mysql_prefill(database: Option<&str>, table: Option<&str>) -> DatabaseExportPrefill {
        DatabaseExportPrefill {
            connection_id: Some("c3".into()),
            database: database.map(str::to_string),
            table: table.map(str::to_string),
            ..DatabaseExportPrefill::default()
        }
    }

    /// DED:768-788: the prefilled connection lists its databases, the prefilled database (MySQL:
    /// no schemas, the schema is the database) lists its tables, and the prefilled table is the
    /// only one selected.
    #[gpui_kit::test]
    fn opens_with_prefill_and_selects_prefilled_table(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(mysql_prefill(Some("shop"), Some("orders")));
        h.cx.update(|_, cx| {
            let dialog = dialog.read(cx);
            assert_eq!(dialog.form().connection_id, "c3");
            assert_eq!(dialog.form().databases, vec!["shop", "crm"]);
            assert_eq!(dialog.form().database, "shop");
            assert_eq!(dialog.form().schema, "shop");
            assert_eq!(dialog.form().tables, vec!["users", "orders", "items"]);
            assert_eq!(dialog.form().selected_tables, vec!["orders"]);
            assert_eq!(dialog.database_select.read(cx).selected_value().map(String::as_str), Some("shop"));
            assert!(dialog.can_start());
        });
        assert!(h.cx.debug_bounds("database-export-table-orders").is_some(), "the table checklist shows");
        assert!(h.cx.debug_bounds("database-export-database").is_some(), "the database select shows");
    }

    /// `selectedDatabases = exportAllDatabases ? [...names] : []` (DED:206).
    #[gpui_kit::test]
    fn all_databases_prefill_selects_every_database(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(DatabaseExportPrefill {
            connection_id: Some("c3".into()),
            all_databases: true,
            ..DatabaseExportPrefill::default()
        });
        h.cx.update(|_, cx| {
            let form = dialog.read(cx).form();
            assert_eq!(form.selected_databases, vec!["shop", "crm"]);
            assert!(form.shows_database_checklist());
            assert!(!form.shows_table_selection(), "no table selection for all databases (DED:880)");
        });
        assert!(h.cx.debug_bounds("database-export-database-shop").is_some());
        assert!(h.cx.debug_bounds("database-export-database-crm").is_some());
        assert!(h.cx.debug_bounds("database-export-database").is_none(), "no source database select");
    }

    /// DED:1032.
    #[gpui_kit::test]
    fn export_button_label_follows_mode(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let single = h.open(mysql_prefill(Some("shop"), None));
        assert_eq!(h.cx.update(|_, cx| single.read(cx).export_label_key()), "databaseExport.export");
        h.cx.update(|window, cx| window.close_dialog(cx));
        let all = h.open(DatabaseExportPrefill {
            connection_id: Some("c3".into()),
            all_databases: true,
            ..DatabaseExportPrefill::default()
        });
        assert_eq!(h.cx.update(|_, cx| all.read(cx).export_label_key()), "databaseExport.exportAllDatabases");
        assert!(h.cx.debug_bounds("database-export-start").is_some());
    }

    /// DED:345: `if (!path) return`.
    #[gpui_kit::test]
    fn cancelled_save_panel_starts_nothing(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(mysql_prefill(Some("shop"), None));
        h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.start(window, cx)));
        h.cx.run_until_parked();
        assert!(h.cx.did_prompt_for_new_path());
        h.cx.simulate_new_path_selection(|_| None);
        h.cx.run_until_parked();
        assert!(h.fake.state.borrow().recorded.is_empty());
        assert_eq!(h.fake.run_count(), 0);
        let tracker = h.tracker();
        assert!(h.cx.update(|_, cx| tracker.read(cx).model.tasks().is_empty()));
        assert!(h.cx.update(|_, cx| dialog.read(cx).shows_form()));
    }

    /// DED:347-379: the destination's folder is recorded, the task is the database, at the
    /// chosen file, `Manual`, under the run's export id.
    #[gpui_kit::test]
    fn single_export_records_destination_and_registers_task(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(mysql_prefill(Some("shop"), None));
        let file = h.dir.path().join("shop.sql");
        h.start_single(&dialog, &file);

        assert_eq!(h.fake.state.borrow().recorded, vec![h.dir.path().to_path_buf()]);
        assert_eq!(h.fake.run_count(), 1);
        let request = h.fake.request(0);
        assert_eq!(request.file_path, file.to_string_lossy());
        assert_eq!(request.database, "shop");
        assert_eq!(request.schema, "shop");
        assert!(request.selected_tables.is_empty(), "every table selected sends none (DES:1-8)");
        let tracker = h.tracker();
        h.cx.update(|_, cx| {
            let task = tracker.read(cx).model.task(&request.export_id).cloned().expect("task registered");
            assert_eq!(task.kind, TaskKind::DatabaseExport);
            assert_eq!(task.label, "shop");
            assert_eq!(task.file_path, file.to_string_lossy());
            assert_eq!(task.database_export_source, Some(DatabaseExportSource::Manual));
            assert_eq!(task.status, TaskStatus::Running);
            let dialog = dialog.read(cx);
            assert_eq!(dialog.export_id(), request.export_id);
            assert!(dialog.view().exporting);
            assert!(is_preparing(dialog.view()), "the preparing seed (DED:367-377)");
        });
        assert!(h.cx.debug_bounds("database-export-progress-view").is_some());
        assert!(h.cx.debug_bounds("database-export-background").is_some());
    }

    /// DED:410-415, :1007-1014: a lenient Done warns, toasts the error count, and a query
    /// timeout warning offers "Change query timeout", which asks for the connection settings.
    #[gpui_kit::test]
    fn done_with_lenient_errors_toasts_warning_and_shows_timeout_button(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(mysql_prefill(Some("shop"), None));
        let events: Rc<RefCell<Vec<DatabaseExportDialogEvent>>> = Rc::default();
        {
            let sink = events.clone();
            h.cx.update(|_, cx| {
                cx.subscribe(&dialog, move |_, event: &DatabaseExportDialogEvent, _| {
                    sink.borrow_mut().push(event.clone())
                })
                .detach()
            });
        }
        h.start_single(&dialog, &h.dir.path().join("shop.sql"));
        let mut done = progress(ExportStatus::Done, 3, 3, 10);
        done.error_count = 2;
        done.error_summary = Some("Query timed out".into());
        h.fake.complete(0, done);
        h.cx.run_until_parked();

        h.cx.update(|_, cx| {
            let view = dialog.read(cx).view();
            assert!(view.done && !view.exporting);
            assert_eq!(view.warning.as_deref(), Some("Query timed out"));
        });
        let expected =
            h.t_args("databaseExport.exportSuccessWithErrors", &[("count", "2"), ("firstError", "Query timed out")]);
        assert_eq!(h.toasts.borrow().last(), Some(&expected));
        assert!(h.cx.debug_bounds("database-export-warning").is_some());
        let button = h.cx.debug_bounds("database-export-change-timeout").expect("the timeout button shows");
        h.cx.simulate_click(button.center(), Modifiers::none());
        h.cx.run_until_parked();
        assert_eq!(events.borrow().as_slice(), &[DatabaseExportDialogEvent::OpenConnectionSettings("c3".into())]);
    }

    /// DED:416-420, :430-446: the error shows and the task ends `Error` with it.
    #[gpui_kit::test]
    fn error_terminal_shows_error_and_marks_task_error(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(mysql_prefill(Some("shop"), None));
        h.start_single(&dialog, &h.dir.path().join("shop.sql"));
        let export_id = h.fake.request(0).export_id;
        let mut failed = progress(ExportStatus::Error, 1, 3, 4);
        failed.error = Some("boom".into());
        h.fake.complete(0, failed);
        h.cx.run_until_parked();

        let tracker = h.tracker();
        h.cx.update(|_, cx| {
            let view = dialog.read(cx).view();
            assert_eq!(view.error.as_deref(), Some("boom"));
            assert!(!view.exporting && !view.done);
            let task = tracker.read(cx).model.task(&export_id).cloned().expect("task");
            assert_eq!(task.status, TaskStatus::Error);
            assert_eq!(task.error_message.as_deref(), Some("boom"));
            assert_eq!(task.current_object, "shop", "the catch's fallback names the database (DED:436)");
        });
        assert!(h.cx.debug_bounds("database-export-error").is_some());
        assert!(h.cx.debug_bounds("database-export-close").is_some());
        assert!(h.toasts.borrow().is_empty(), "no completion toast");
    }

    /// `shouldUseDatabaseBackupSnapshot` (DE:119-121): MySQL and PostgreSQL with data only.
    #[gpui_kit::test]
    fn snapshot_used_only_for_mysql_postgres_with_data(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        {
            let mut state = h.fake.state.borrow_mut();
            state.databases.insert("c1".into(), Ok(vec!["main".into()]));
            state.tables.insert(("main".into(), "main".into()), Ok(vec!["t".into()]));
            state.databases.insert("c2".into(), Ok(vec!["app".into()]));
            state.schemas.insert("app".into(), Ok(vec!["public".into()]));
            state.tables.insert(("app".into(), "public".into()), Ok(vec!["t".into()]));
        }
        let run = |h: &mut test_support::Harness, connection: &str, database: &str, data: bool| {
            let dialog = h.open(DatabaseExportPrefill {
                connection_id: Some(connection.into()),
                database: Some(database.into()),
                ..DatabaseExportPrefill::default()
            });
            if !data {
                h.cx.update(|_, cx| {
                    dialog.update(cx, |dialog, cx| dialog.update_options(|form| form.options.include_data = false, cx))
                });
            }
            let index = h.fake.run_count();
            h.start_single(&dialog, &h.dir.path().join(format!("{connection}.sql")));
            h.fake.complete(index, progress(ExportStatus::Done, 1, 1, 1));
            h.cx.run_until_parked();
            h.cx.update(|window, cx| window.close_dialog(cx));
            h.cx.run_until_parked();
            h.fake.snapshot(index)
        };
        let mysql = run(&mut h, "c3", "shop", true);
        assert!(mysql.enabled);
        assert_eq!((mysql.connection_id.as_str(), mysql.database.as_str()), ("c3", "shop"));
        assert!(run(&mut h, "c2", "app", true).enabled, "PostgreSQL with data");
        assert!(!run(&mut h, "c3", "shop", false).enabled, "no data, no snapshot");
        assert!(!run(&mut h, "c1", "main", true).enabled, "SQLite never");
        let state = h.fake.state.borrow();
        assert_eq!((state.snapshot_begins, state.snapshot_ends), (2, 2));
    }

    /// DED:99-116: the elapsed text follows the clock while exporting and freezes at the end;
    /// the 1 s repaint runs only then.
    #[gpui_kit::test]
    fn elapsed_ticks_only_while_open_and_exporting(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(mysql_prefill(Some("shop"), None));
        assert!(!h.cx.update(|_, cx| dialog.read(cx).is_ticking()), "no tick before a run");
        h.start_single(&dialog, &h.dir.path().join("shop.sql"));
        assert!(h.cx.update(|_, cx| dialog.read(cx).is_ticking()));
        h.clock.advance(2_500);
        h.cx.run_until_parked();
        let elapsed = h.cx.update(|_, cx| dialog.read(cx).view().elapsed_ms(now_ms(cx)));
        assert_eq!(elapsed, Some(2_500));
        // The element's text is `exportProgress.elapsed` over `format_elapsed_ms(elapsed)`.
        assert_eq!(crate::tasks::model::format_elapsed_ms(2_500), "2.5 s");
        assert!(h.cx.debug_bounds("database-export-elapsed").is_some(), "the elapsed line shows");

        h.fake.complete(0, progress(ExportStatus::Done, 1, 1, 1));
        h.cx.run_until_parked();
        assert!(!h.cx.update(|_, cx| dialog.read(cx).is_ticking()), "the tick stops with the run");
        h.clock.advance(10_000);
        let frozen = h.cx.update(|_, cx| dialog.read(cx).view().elapsed_ms(now_ms(cx)));
        assert_eq!(frozen, Some(2_500), "finishExportTiming freezes the text");
    }

    /// Review Focus 3, R4: "Run in background" at the first event drops the dialog; the run goes
    /// on to `Done`, its task and its completion toast.
    #[gpui_kit::test]
    fn closing_dialog_keeps_export_running_to_done(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(mysql_prefill(Some("shop"), None));
        h.start_single(&dialog, &h.dir.path().join("shop.sql"));
        let export_id = h.fake.request(0).export_id;
        h.fake.emit(0, progress(ExportStatus::Running, 1, 3, 5));
        h.cx.run_until_parked();
        let background = h.cx.debug_bounds("database-export-background").expect("Run in background");
        h.cx.simulate_click(background.center(), Modifiers::none());
        h.cx.run_until_parked();
        let weak = dialog.downgrade();
        drop(dialog);
        h.cx.run_until_parked();
        assert!(weak.upgrade().is_none(), "the closed dialog is dropped, nothing keeps it");
        assert!(h.cx.debug_bounds("database-export-dialog").is_none());

        h.fake.emit(0, progress(ExportStatus::Running, 2, 3, 9));
        h.fake.complete(0, progress(ExportStatus::Done, 3, 3, 12));
        h.cx.run_until_parked();
        let tracker = h.tracker();
        h.cx.update(|_, cx| {
            let task = tracker.read(cx).model.task(&export_id).cloned().expect("task");
            assert_eq!(task.status, TaskStatus::Done);
            assert_eq!(task.rows_exported, 12);
        });
        let success = h.t("databaseExport.exportSuccess");
        assert_eq!(h.toasts.borrow().last(), Some(&success));
    }

    /// Review Focus 3: one snapshot begin and one rollback per run, after an error and after a
    /// cancel too.
    #[gpui_kit::test]
    fn snapshot_ends_after_error_and_cancel(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(mysql_prefill(Some("shop"), None));
        h.start_single(&dialog, &h.dir.path().join("a.sql"));
        let mut failed = progress(ExportStatus::Error, 0, 0, 0);
        failed.error = Some("boom".into());
        h.fake.complete(0, failed);
        h.cx.run_until_parked();
        assert_eq!((h.fake.state.borrow().snapshot_begins, h.fake.state.borrow().snapshot_ends), (1, 1));
        h.cx.update(|window, cx| window.close_dialog(cx));

        let dialog = h.open(mysql_prefill(Some("shop"), None));
        h.start_single(&dialog, &h.dir.path().join("b.sql"));
        assert_eq!((h.fake.state.borrow().snapshot_begins, h.fake.state.borrow().snapshot_ends), (2, 1));
        // DED:641: the dialog's Cancel cancels the export id; the core ends it `Cancelled`.
        h.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.cancel(cx)));
        h.cx.run_until_parked();
        let export_id = h.fake.request(1).export_id;
        assert_eq!(h.fake.state.borrow().cancelled, vec![export_id]);
        assert_eq!((h.fake.state.borrow().snapshot_begins, h.fake.state.borrow().snapshot_ends), (2, 2));
        assert!(h.cx.update(|_, cx| dialog.read(cx).view().cancelled));
        assert!(h.cx.debug_bounds("database-export-cancelled").is_some());
    }

    /// R4: a reopen while a background run goes on is a fresh form, and the old run never
    /// reaches it.
    #[gpui_kit::test]
    fn reopen_after_background_close_is_a_fresh_form(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let first = h.open(mysql_prefill(Some("shop"), Some("orders")));
        h.start_single(&first, &h.dir.path().join("shop.sql"));
        h.cx.update(|_, cx| first.update(cx, |dialog, cx| dialog.close(cx)));
        h.cx.run_until_parked();
        drop(first);

        let second = h.open(mysql_prefill(None, None));
        h.cx.update(|_, cx| {
            let dialog = second.read(cx);
            assert!(dialog.shows_form());
            assert!(!dialog.view().exporting);
            assert_eq!(dialog.export_id(), "");
            assert_eq!(dialog.form().database, "", "two databases: none preselected");
            assert!(dialog.form().selected_tables.is_empty());
        });
        h.fake.complete(0, progress(ExportStatus::Done, 3, 3, 3));
        h.cx.run_until_parked();
        h.cx.update(|_, cx| {
            let view = second.read(cx).view();
            assert!(!view.done && view.progress.is_none(), "the old run reports to the tracker only");
        });
        assert!(h.cx.debug_bounds("database-export-start").is_some());
    }

    /// Review B 7: the workspace turns the sidebar's `ExportDatabase` event into an open dialog.
    /// The real backend lists the local SQLite connection's databases; an all-databases prefill
    /// shows the database checklist, so the prefill reached the dialog too.
    #[gpui_kit::test]
    fn sidebar_export_database_event_opens_dialog(cx: &mut TestAppContext) {
        use crate::query::query_surface::tests::wait_until;
        use crate::sidebar::view::SidebarEvent;

        let mut h = harness(cx);
        assert!(h.cx.debug_bounds("database-export-connection").is_none(), "closed before the event");
        let tree = h.cx.update(|_, cx| h.workspace.read(cx).sidebar_tree().clone());
        let prefill = DatabaseExportPrefill {
            connection_id: Some("c1".into()),
            all_databases: true,
            ..DatabaseExportPrefill::default()
        };
        h.cx.update(|_, cx| tree.update(cx, |_, cx| cx.emit(SidebarEvent::ExportDatabase { prefill })));
        h.cx.run_until_parked();
        assert!(h.cx.debug_bounds("database-export-connection").is_some(), "the dialog opened");
        wait_until(&mut h.cx, |cx| cx.debug_bounds("database-export-database-list").is_some());
    }

    /// Review B 7: `ExportTableData` starts the flow: a single target asks for its save path.
    #[gpui_kit::test]
    fn sidebar_export_table_data_event_starts_flow(cx: &mut TestAppContext) {
        use crate::sidebar::export_targets::{ExportDataFormat, TableExportTarget};
        use crate::sidebar::view::SidebarEvent;
        use dbx_core::csv_export::CsvQuoteMode;

        let mut h = harness(cx);
        let target = TableExportTarget {
            node_id: "c1:main:t".into(),
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            metadata_schema: "main".into(),
            catalog: None,
            table_name: "t".into(),
            table_type: None,
            database_type: "sqlite".into(),
            identifier_quote: None,
            batch_size: 1000,
            row_limit: None,
            csv_quote_mode: CsvQuoteMode::All,
            date_time_format: None,
            file_name_base: "t".into(),
        };
        let tree = h.cx.update(|_, cx| h.workspace.read(cx).sidebar_tree().clone());
        let event = SidebarEvent::ExportTableData { format: ExportDataFormat::Csv, targets: vec![target] };
        h.cx.update(|_, cx| tree.update(cx, |_, cx| cx.emit(event)));
        h.cx.run_until_parked();
        assert!(h.cx.did_prompt_for_new_path(), "the save panel is asked for the single table");
    }
}
