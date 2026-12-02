//! `components/sql-file/SqlFileExecutionDialog.vue` (SFD): the Execute SQL File dialog.
//!
//! The workspace keeps the entity for the app's lifetime (Vue's always-mounted dialog), so a run
//! outlives a closed dialog ("Run in background") and a reopen shows it. The run is one GPUI task
//! stored on the dialog ([`SqlFileDialog::start`]); the backend's own run is a runtime task that is
//! never dropped or aborted (`backend.rs`). Progress comes through a channel and updates the
//! [`RunState`] and the tracker task (`updateSqlFileTask`) for every event.
//!
//! Layout (SFD:641-943): `sm:max-w-[860px]`, header, a scrolling body (file, target, restore scope,
//! options, progress) and the pinned footer.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use dbx_app::sql_file_exec::{SqlFilePreview, SqlFileProgress, SqlFileRequest, SqlFileStatus, SqlFileTable};
use dbx_core::models::connection::ConnectionConfig;
use futures::channel::mpsc;
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, rgb, svg, AnyElement, App, AsyncApp, Context, Entity, EventEmitter, FontWeight, HighlightStyle,
    IntoElement, Render, Rgba, SharedString, Stateful, StyledText, Subscription, Task, WeakEntity, Window,
};

use super::backend::SqlFileBackend;
use super::model::{
    can_select_tables, can_start, choose_database, display_file_names, display_name, execute_request,
    file_path_display, format_elapsed, format_preview_bytes, initial_connection_id, is_sql_dialog_connection,
    preview_is_truncated, preview_line_count, production_review_text, progress_percent, status_label_key, task_label,
    tooltip_text, unlisted_terminal_error, CancelStep, RestoreTables, RunState, SqlFilePrefill, StartInputs,
    TerminalStatus,
};
use crate::connection_dialog::widgets::{button_frame, native_checkbox, native_radio, text_input, ButtonVariant};
use crate::editor::themes::{EditorLook, ResolvedEditorTheme};
use crate::i18n::backend_errors::translate_backend_error;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::executor::Executor;
use crate::query::guarded::{run_guarded, WriteGuard};
use crate::query::guards::ContextGuardRequest;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::layout::SidebarLayout;
use crate::tasks::model::SqlFileFailure;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::connection_select::{ConnectionSelect, ConnectionSelectEvent, GAP_SQL_FILE};
use crate::widgets::danger_confirm::highlight_runs;
use crate::widgets::progress_bar::{progress_bar, BarTone};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent};
use crate::workspace::metrics::{ds, ds_px};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// `sm:max-w-[860px]`.
pub const SQL_FILE_DIALOG_WIDTH: f32 = 860.;
/// `toast(.., 5000)`.
const TOAST_MS: u64 = 5_000;
/// SFD:600: the literal Vue throws (no i18n key).
pub const CANCEL_NOT_ACCEPTED: &str = "Cancel request was not accepted";
/// SFD:563: `terminal.error || "SQL file execution failed"`.
const EXECUTION_FAILED: &str = "SQL file execution failed";
/// Tailwind `yellow-600` (`oklch(68.1% 0.162 75.834)`), `text-yellow-600` of a cancelled run.
const YELLOW_600: u32 = 0xd08700;
/// Tailwind `green-600`.
const GREEN_600: u32 = 0x00a63e;
/// `max-h-[min(46vh,420px)]` of the file list and the preview.
const PREVIEW_MAX_PX: f32 = 420.;
/// `min-h-56` of a single file's preview.
const PREVIEW_MIN_HEIGHT: f32 = 224.;
/// `max-h-[min(22vh,200px)]` of the per-file table.
const TABLE_MAX_PX: f32 = 200.;
/// `max-h-[min(30vh,280px)]` of the failure details.
const FAILURES_MAX_PX: f32 = 280.;

/// What the dialog asks of the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlFileDialogEvent {
    /// Close or "Run in background" (`open = false`).
    Close,
    /// `refreshTargetAfterImport` (SFD:427-435): `refreshDatabaseTreeNode(connectionId, database.trim())`.
    RefreshTarget { connection_id: String, database: String },
}

/// The highlighted runs of the active preview, for the theme appearance they were computed with.
struct PreviewHighlight {
    path: String,
    dark: bool,
    runs: Vec<(Range<usize>, HighlightStyle)>,
}

pub struct SqlFileDialog {
    backend: Rc<dyn SqlFileBackend>,
    /// The saved connections (`store.connections`); [`is_sql_dialog_connection`] lists them.
    connections: Vec<ConnectionConfig>,
    layout: SidebarLayout,
    prefill: SqlFilePrefill,
    /// `open` (the dialog is shown).
    open: bool,
    previews: Vec<SqlFilePreview>,
    names: HashMap<String, String>,
    /// `activePreviewPath`.
    active_path: String,
    highlight: Option<PreviewHighlight>,
    selecting_file: bool,
    loading_preview: bool,
    /// Bumped by every preview load; an older load's result is dropped.
    preview_generation: u64,
    connection_id: String,
    database: String,
    database_options: Vec<String>,
    loading_databases: bool,
    /// `databaseLoadToken`.
    database_load_token: u64,
    continue_on_error: bool,
    /// `restoreSelectedTables`.
    restore_selected: bool,
    restore: RestoreTables,
    run: RunState,
    /// The run (guards, connect, execute, drain). Kept, never dropped while it runs.
    run_task: Option<Task<()>>,
    connection_select: Entity<ConnectionSelect>,
    database_select: Entity<SearchableSelect>,
    database_input: Entity<InputState>,
    table_search: Entity<InputState>,
    /// The inputs take the model's text on the next render (they need the window).
    sync_inputs: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SqlFileDialogEvent> for SqlFileDialog {}

impl SqlFileDialog {
    /// A dialog opened with `prefill` (Vue's `watch(open, .., { immediate: true })`).
    pub fn new(
        connections: Vec<ConnectionConfig>,
        layout: SidebarLayout,
        prefill: SqlFilePrefill,
        backend: Rc<dyn SqlFileBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let connection_select = cx.new(|cx| {
            let mut select = ConnectionSelect::new(
                "sql-file-connection",
                connections.clone(),
                &layout,
                String::new(),
                GAP_SQL_FILE,
                window,
                cx,
            );
            select.set_placeholder(t(cx, "sqlFile.selectConnection"));
            select
        });
        let database_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "sql-file-database-select",
                t(cx, "sqlFile.selectDatabase"),
                SharedString::default(),
                t(cx, "common.noResults"),
                t(cx, "common.loading"),
                window,
                cx,
            );
            select.set_searchable(false);
            select.set_outline(true);
            select
        });
        let database_input = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "sqlFile.databasePlaceholder")));
        let table_search = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "sqlFile.searchBackupTables")));
        let subscriptions = vec![
            cx.subscribe_in(&connection_select, window, |this, _, event: &ConnectionSelectEvent, _, cx| {
                let ConnectionSelectEvent::Changed(id) = event;
                this.select_connection(id.clone(), cx);
            }),
            cx.subscribe(&database_select, |this, _, event: &SearchableSelectEvent, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    this.set_database(value.clone(), cx);
                }
            }),
            cx.subscribe(&database_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    // A change the dialog made itself carries the model's text already.
                    if text != this.database {
                        this.database = text;
                        cx.notify();
                    }
                }
            }),
            cx.subscribe(&table_search, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    if text != this.restore.search() {
                        this.restore.set_search(text);
                        cx.notify();
                    }
                }
            }),
        ];
        let mut dialog = Self {
            backend,
            connections: Vec::new(),
            layout,
            prefill: SqlFilePrefill::default(),
            open: false,
            previews: Vec::new(),
            names: HashMap::new(),
            active_path: String::new(),
            highlight: None,
            selecting_file: false,
            loading_preview: false,
            preview_generation: 0,
            connection_id: String::new(),
            database: String::new(),
            database_options: Vec::new(),
            loading_databases: false,
            database_load_token: 0,
            continue_on_error: false,
            restore_selected: false,
            restore: RestoreTables::default(),
            run: RunState::default(),
            run_task: None,
            connection_select,
            database_select,
            database_input,
            table_search,
            sync_inputs: false,
            _subscriptions: subscriptions,
        };
        dialog.reopen(prefill, connections, window, cx);
        dialog
    }

    // ------------------------------------------------------------------ open, close, reset

    /// `running`.
    pub fn is_running(&self) -> bool {
        self.run.running
    }

    pub fn run_state(&self) -> &RunState {
        &self.run
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `watch(open)` true (SFD:622-638, `DS:186-207`): ignored while running (the run's progress
    /// stays); else the form resets with `prefill`, the databases load and the prefilled file's
    /// preview loads.
    pub fn reopen(
        &mut self,
        prefill: SqlFilePrefill,
        connections: Vec<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = true;
        self.set_connections_inner(connections, window, cx);
        if self.run.running {
            // The restore watcher includes `open` (SFD:166).
            self.sync_restore_scan(cx);
            cx.notify();
            return;
        }
        self.prefill = prefill;
        self.reset_state(window, cx);
        if !self.connection_id.is_empty() {
            self.load_databases(self.connection_id.clone(), cx);
        }
        let file = self.prefill.file_path.clone().filter(|path| !path.is_empty());
        if let Some(path) = file {
            self.load_previews(vec![path], cx);
        }
        self.sync_restore_scan(cx);
        cx.notify();
    }

    /// `open = false`: the watcher of SFD:166 resets the restore selection; a run keeps going.
    pub fn closed(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.sync_restore_scan(cx);
        cx.notify();
    }

    /// Close and "Run in background" (`open = false`): the workspace closes the dialog layer.
    pub fn request_close(&mut self, cx: &mut Context<Self>) {
        cx.emit(SqlFileDialogEvent::Close);
    }

    /// `watch(sqlConnections)` (SFD:617-620): an open idle dialog without a listed connection takes
    /// the initial one.
    pub fn set_connections(&mut self, connections: Vec<ConnectionConfig>, window: &mut Window, cx: &mut Context<Self>) {
        self.set_connections_inner(connections, window, cx);
        if self.open && !self.run.running && self.selected_config().is_none() {
            let id = initial_connection_id(&self.connections, &self.prefill);
            if id != self.connection_id {
                self.connection_select.update(cx, |select, cx| select.set_value(&id, window, cx));
                self.select_connection(id, cx);
            }
        }
        cx.notify();
    }

    /// The sidebar layout changed (the group badges follow it).
    pub fn set_layout(&mut self, layout: SidebarLayout, window: &mut Window, cx: &mut Context<Self>) {
        self.layout = layout;
        let connections = self.connections.clone();
        self.set_connections_inner(connections, window, cx);
    }

    fn set_connections_inner(
        &mut self,
        connections: Vec<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connections = connections.clone();
        let layout = self.layout.clone();
        self.connection_select.update(cx, |select, cx| select.set_connections(connections, &layout, window, cx));
    }

    /// `resetState` (SFD:303-314) with `resetExecution` (SFD:288-301).
    fn reset_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.previews.clear();
        self.names.clear();
        self.active_path.clear();
        self.highlight = None;
        self.selecting_file = false;
        self.loading_preview = false;
        self.preview_generation += 1;
        self.connection_id = initial_connection_id(&self.connections, &self.prefill);
        let id = self.connection_id.clone();
        self.connection_select.update(cx, |select, cx| select.set_value(&id, window, cx));
        self.database.clear();
        self.database_options.clear();
        self.loading_databases = false;
        // A load still in flight for the previous form is dropped.
        self.database_load_token += 1;
        self.continue_on_error = false;
        self.restore_selected = false;
        self.run.reset();
        self.sync_database_widgets(cx);
    }

    /// The database select and input follow `database` / `databaseOptions`.
    fn sync_database_widgets(&mut self, cx: &mut Context<Self>) {
        let (options, value, disabled) =
            (self.database_options.clone(), self.database.clone(), self.run.running || self.loading_databases);
        self.database_select.update(cx, |select, cx| {
            select.set_options(options, cx);
            select.set_value(value, cx);
            select.set_disabled(disabled, cx);
        });
        self.sync_inputs = true;
    }

    // ------------------------------------------------------------------ target

    /// `selectedConnection`: the selected id's config, when listed.
    pub fn selected_config(&self) -> Option<&ConnectionConfig> {
        self.connections.iter().find(|config| config.id == self.connection_id && is_sql_dialog_connection(config))
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn database(&self) -> &str {
        &self.database
    }

    pub fn database_options(&self) -> &[String] {
        &self.database_options
    }

    pub fn loading_databases(&self) -> bool {
        self.loading_databases
    }

    /// `v-model="connectionId"` then `watch(connectionId)`: the databases load (SFD:613-615).
    pub fn select_connection(&mut self, id: String, cx: &mut Context<Self>) {
        if self.run.running || id == self.connection_id {
            return;
        }
        self.connection_id = id.clone();
        self.load_databases(id, cx);
        self.sync_restore_scan(cx);
        cx.notify();
    }

    /// `v-model="database"`.
    pub fn set_database(&mut self, database: String, cx: &mut Context<Self>) {
        if self.run.running {
            return;
        }
        self.database = database;
        self.sync_database_widgets(cx);
        cx.notify();
    }

    /// `loadDatabasesForConnection` (SFD:318-346): `ensureConnected`, then the target options; a
    /// newer load supersedes this one.
    fn load_databases(&mut self, id: String, cx: &mut Context<Self>) {
        self.database_load_token += 1;
        let token = self.database_load_token;
        self.database_options.clear();
        let Some(config) = self.selected_config().cloned().filter(|config| config.id == id) else {
            self.database.clear();
            self.sync_database_widgets(cx);
            return;
        };
        self.loading_databases = true;
        self.sync_database_widgets(cx);
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = match backend.ensure_connected(config.clone()).await {
                Ok(()) => backend.target_options(config.clone()).await,
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                if token != this.database_load_token {
                    return;
                }
                let names = result.unwrap_or_default();
                let prefill = this.prefill.database.clone();
                this.database = choose_database(&names, config.database.as_deref(), prefill.as_deref());
                this.database_options = names;
                this.loading_databases = false;
                this.sync_database_widgets(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ files

    pub fn previews(&self) -> &[SqlFilePreview] {
        &self.previews
    }

    pub fn loading_preview(&self) -> bool {
        self.loading_preview
    }

    /// `activePreview` (SFD:57-59).
    fn active_preview(&self) -> Option<&SqlFilePreview> {
        self.previews.iter().find(|item| item.file_path == self.active_path).or_else(|| self.previews.first())
    }

    /// `loadPreviews` (SFD:361-377): every path in order; a failure toasts and leaves no previews.
    pub fn load_previews(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        self.preview_generation += 1;
        let generation = self.preview_generation;
        self.loading_preview = true;
        self.set_previews(Vec::new(), cx);
        self.run.reset();
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let mut loaded = Vec::new();
            let mut failure = None;
            for path in paths {
                match backend.preview(path).await {
                    Ok(preview) => loaded.push(preview),
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                if generation != this.preview_generation {
                    return;
                }
                match failure {
                    Some(error) => Toast::show(error.into(), Duration::from_millis(TOAST_MS), cx),
                    None => this.set_previews(loaded, cx),
                }
                this.loading_preview = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// `previews.value = ..` plus `watch(previews)` (SFD:48-55) and the restore watcher.
    fn set_previews(&mut self, previews: Vec<SqlFilePreview>, cx: &mut Context<Self>) {
        let first_changed = self.previews.first().map(|p| &p.file_path) != previews.first().map(|p| &p.file_path)
            || self.previews.len() != previews.len();
        self.names = display_file_names(&previews);
        self.previews = previews;
        if self.previews.is_empty() {
            self.active_path.clear();
        } else if !self.previews.iter().any(|item| item.file_path == self.active_path) {
            self.active_path = self.previews[0].file_path.clone();
        }
        self.highlight = None;
        if first_changed {
            self.sync_restore_scan(cx);
        }
        cx.notify();
    }

    /// `selectFile` (SFD:379-400): the native Open panel, several `.sql` / `.gz` files. GPUI's
    /// panel has no extension filter (`parity-gaps.md`).
    pub fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.run.running || self.selecting_file {
            return;
        }
        self.selecting_file = true;
        cx.notify();
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = receiver.await;
            let _ = this.update(cx, |this, cx| {
                this.selecting_file = false;
                match picked {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        let paths = paths.into_iter().map(|path| path.to_string_lossy().into_owned()).collect();
                        this.load_previews(paths, cx);
                    }
                    Ok(Err(error)) => Toast::show(error.to_string().into(), Duration::from_millis(TOAST_MS), cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A file of the multi-file list (`activePreviewPath = item.filePath`).
    pub fn set_active_preview(&mut self, path: String, cx: &mut Context<Self>) {
        self.active_path = path;
        cx.notify();
    }

    // ------------------------------------------------------------------ restore scope and options

    pub fn restore_selected(&self) -> bool {
        self.restore_selected
    }

    pub fn restore(&self) -> &RestoreTables {
        &self.restore
    }

    /// `canSelectTables` (SFD:145).
    pub fn can_select_tables(&self) -> bool {
        can_select_tables(self.previews.len(), self.selected_config())
    }

    /// The restore scope radios (SFD:760-761).
    pub fn set_restore_selected(&mut self, selected: bool, cx: &mut Context<Self>) {
        if self.run.running || self.restore_selected == selected {
            return;
        }
        self.restore_selected = selected;
        self.sync_restore_scan(cx);
        cx.notify();
    }

    /// `toggleTable` (SFD:152-156).
    pub fn toggle_table(&mut self, table: &SqlFileTable, cx: &mut Context<Self>) {
        if !self.run.running {
            self.restore.toggle(table);
            cx.notify();
        }
    }

    /// `toggleFilteredTables` (SFD:158-164).
    pub fn toggle_filtered_tables(&mut self, cx: &mut Context<Self>) {
        if !self.run.running {
            self.restore.toggle_filtered();
            cx.notify();
        }
    }

    pub fn set_continue_on_error(&mut self, on: bool, cx: &mut Context<Self>) {
        if !self.run.running {
            self.continue_on_error = on;
            cx.notify();
        }
    }

    pub fn continue_on_error(&self) -> bool {
        self.continue_on_error
    }

    /// The restore watcher (SFD:166-185) for `[restoreSelectedTables, canSelectTables,
    /// previews[0].filePath, connectionId, open]`: reset, clear the radio when tables cannot be
    /// selected, then scan the single file when the dialog is open and the radio is on.
    fn sync_restore_scan(&mut self, cx: &mut Context<Self>) {
        let can_select = self.can_select_tables();
        if !can_select {
            self.restore_selected = false;
        }
        self.sync_inputs = true;
        if !(self.open && self.restore_selected && can_select) {
            self.restore.reset();
            return;
        }
        let generation = self.restore.begin_scan();
        let scan = self.backend.inspect_tables(self.previews[0].file_path.clone());
        cx.spawn(async move |this, cx| {
            let result = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.restore.finish_scan(generation, result);
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ the run

    /// `canStart` (SFD:187-198).
    pub fn can_start(&self) -> bool {
        can_start(&StartInputs {
            previews: &self.previews,
            config: self.selected_config(),
            database: &self.database,
            running: self.run.running,
            loading_preview: self.loading_preview,
            loading_databases: self.loading_databases,
            restore_selected: self.restore_selected,
            restore: &self.restore,
        })
    }

    /// `startExecution` (SFD:437-590). The guard (SFD:442-459) runs first through the guarded
    /// executor: the read-only unlock (no SQL shown) and, for a production target, the review of the
    /// joined previews. Nothing is tracked or connected unless both pass.
    pub fn start(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_start() {
            return;
        }
        let Some(config) = self.selected_config().cloned() else { return };
        let request = ContextGuardRequest {
            config: Some(config),
            database: self.database.clone(),
            review_text: production_review_text(&self.previews),
            read_only_source_key: Some("readOnlyUnlock.sourceSqlFile"),
            production_source_key: "production.sourceSqlFile",
            unlock_shows_review: false,
        };
        let backend = self.backend.clone();
        self.run_task = Some(cx.spawn(async move |this, cx| {
            let (run_this, run_cx) = (this.clone(), cx.clone());
            // `Guarded::Cancelled`: a refused prompt leaves the dialog idle (`if (!confirmed) return`);
            // everything after the guard reports through the dialog itself.
            let _ = run_guarded(WriteGuard::Context(request), None, cx, move || {
                run_after_guard(run_this, backend, run_cx).map(Ok).boxed_local()
            })
            .await;
        }));
    }

    /// The start of a run after the guard (SFD:461-475). `None` when the connection went away.
    fn begin_run(&mut self, cx: &mut Context<Self>) -> Option<(String, ConnectionConfig)> {
        let config = self.selected_config()?.clone();
        let id = Executor::execution_id();
        self.run.begin(id.clone());
        let (label, path) = (task_label(&self.previews), file_path_display(&self.previews));
        if let Some(tracker) = crate::tasks::tracker(cx) {
            // The popover's Cancel goes through the dialog (like the Cancel button), so a cancel
            // during the connect phase, before the backend registered the run, still stops it.
            let dialog = cx.weak_entity();
            let handler: Rc<dyn Fn(&mut App)> = Rc::new(move |cx: &mut App| {
                let _ = dialog.update(cx, |dialog, cx| dialog.cancel(cx));
            });
            tracker.update(cx, |view, cx| {
                view.update_model(cx, |model| model.add_sql_file(&id, &label, &path));
                view.set_cancel_handler(&id, Some(handler), cx);
            });
        }
        self.sync_database_widgets(cx);
        cx.notify();
        Some((id, config))
    }

    /// After `ensureConnected` (SFD:478-481): a Cancel pressed meanwhile stops the run before
    /// `executeSqlFiles`; otherwise the request is built (SFD:541-552).
    fn after_connect(&mut self, cx: &mut Context<Self>) -> Option<(SqlFileRequest, Vec<String>)> {
        if self.run.cancel_requested {
            self.run.terminal = TerminalStatus::Status(SqlFileStatus::Cancelled);
            // Vue returns without `updateSqlFileTask`, leaving the tracker row running forever; the row
            // is marked cancelled here (parity-gaps.md).
            let progress = SqlFileProgress {
                execution_id: self.run.execution_id.clone(),
                status: SqlFileStatus::Cancelled,
                statement_index: 0,
                success_count: 0,
                failure_count: 0,
                affected_rows: 0,
                elapsed_ms: 0,
                statement_summary: String::new(),
                error: None,
                file_index: None,
                file_name: None,
            };
            self.update_tracker(&progress, None, cx);
            self.finish_run(cx);
            return None;
        }
        self.run.execution_started = true;
        cx.notify();
        let restore = self.restore_selected.then_some(&self.restore);
        Some(execute_request(
            &self.run.execution_id,
            &self.connection_id,
            &self.database,
            &self.previews,
            self.continue_on_error,
            restore,
        ))
    }

    /// One progress event (SFD:494-531). Whether it belonged to this run.
    fn apply_event(&mut self, progress: &SqlFileProgress, cx: &mut Context<Self>) -> bool {
        let Some(context) = self.run.apply_progress(progress, &self.previews, &self.names) else { return false };
        self.update_tracker(progress, Some(&context), cx);
        // A cancel the backend refused before this run was registered: the first event proves it
        // is, so the cancel goes again. A terminal first event leaves nothing to cancel.
        if std::mem::take(&mut self.run.cancel_resend) {
            let terminal =
                matches!(progress.status, SqlFileStatus::Done | SqlFileStatus::Error | SqlFileStatus::Cancelled);
            if terminal {
                self.run.cancel_rejected();
            } else {
                self.send_cancel(cx);
            }
        }
        cx.notify();
        true
    }

    fn update_tracker(
        &self,
        progress: &SqlFileProgress,
        context: Option<&crate::tasks::model::SqlFileFailureContext>,
        cx: &mut Context<Self>,
    ) {
        let Some(tracker) = crate::tasks::tracker(cx) else { return };
        let id = self.run.execution_id.clone();
        tracker.update(cx, |view, cx| view.update_model(cx, |model| model.update_sql_file(&id, progress, context)));
    }

    /// The catch path (SFD:567-584): the tracker row takes the terminal state; a failure that was
    /// not a cancel toasts.
    fn fail_run(&mut self, message: String, cx: &mut Context<Self>) {
        let progress = self.run.fail(message);
        self.update_tracker(&progress, None, cx);
        if !self.run.cancel_requested {
            Toast::show(self.run.terminal_error.clone().into(), Duration::from_millis(TOAST_MS), cx);
        }
    }

    /// The end of `executeSqlFiles` (SFD:553-566): the first terminal event decides.
    fn end_run(&mut self, result: Result<(), String>, terminal: Option<SqlFileProgress>, cx: &mut Context<Self>) {
        let mut completed = false;
        match result {
            Err(error) => self.fail_run(error, cx),
            Ok(()) => match terminal {
                Some(progress) if progress.status == SqlFileStatus::Error => {
                    let message =
                        progress.error.filter(|error| !error.is_empty()).unwrap_or_else(|| EXECUTION_FAILED.into());
                    self.fail_run(message, cx);
                }
                Some(progress) if progress.status == SqlFileStatus::Cancelled => self.run.cancel_requested = true,
                Some(progress) if progress.status == SqlFileStatus::Done => completed = true,
                // The run ended without a terminal event (a backend regression, or an event dropped
                // for its `execution_id`). Vue waits forever; the dialog leaves the running state and
                // the tracker row ends too, so it neither spins nor keeps a dead cancel (parity-gaps.md).
                _ => self.fail_run(EXECUTION_FAILED.into(), cx),
            },
        }
        self.run.kept_failures = Some(self.live_failures(cx));
        self.run.execution_started = false;
        if completed && !self.run.refreshed_target {
            self.run.refreshed_target = true;
            cx.emit(SqlFileDialogEvent::RefreshTarget {
                connection_id: self.connection_id.clone(),
                database: self.database.trim().to_string(),
            });
        }
        self.finish_run(cx);
    }

    /// The `finally` of `startExecution` (SFD:585-589).
    fn finish_run(&mut self, cx: &mut Context<Self>) {
        self.run.finish();
        if let (Some(tracker), false) = (crate::tasks::tracker(cx), self.run.execution_id.is_empty()) {
            let id = self.run.execution_id.clone();
            tracker.update(cx, |view, cx| view.set_cancel_handler(&id, None, cx));
        }
        self.sync_database_widgets(cx);
        cx.notify();
    }

    /// `cancelExecution` (SFD:592-607): before the backend call the run stops after its connect;
    /// after it, `cancel_sql_file_execution`; a cancel the backend did not take restores the running
    /// state and toasts.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        match self.run.request_cancel() {
            CancelStep::Ignore => {}
            CancelStep::Deferred => cx.notify(),
            CancelStep::SendBackend => {
                cx.notify();
                self.send_cancel(cx);
            }
        }
    }

    /// `cancel_sql_file_execution` for the current run. A refusal before any event has arrived keeps
    /// the cancel for the first event ([`RunState::defer_rejected_cancel`]); any other refusal restores
    /// the running state and toasts (SFD:602-604).
    fn send_cancel(&mut self, cx: &mut Context<Self>) {
        let cancel = self.backend.cancel(self.run.execution_id.clone());
        cx.spawn(async move |this, cx| {
            if cancel.await {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if !this.run.defer_rejected_cancel() {
                    this.run.cancel_rejected();
                    Toast::show(CANCEL_NOT_ACCEPTED.into(), Duration::from_millis(TOAST_MS), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The failures of the run's tracker task (`activeExecutionTask.sqlFileFailures`) and the
    /// omitted count.
    pub fn failures(&self, cx: &App) -> (Vec<SqlFileFailure>, usize) {
        // Once the run has ended its details are the copy taken then: clearing the finished task
        // from the tracker must not empty them (Vue holds the task object, SFD:223-224).
        match &self.run.kept_failures {
            Some(kept) => kept.clone(),
            None => self.live_failures(cx),
        }
    }

    fn live_failures(&self, cx: &App) -> (Vec<SqlFileFailure>, usize) {
        if self.run.execution_id.is_empty() {
            return (Vec::new(), 0);
        }
        crate::tasks::tracker(cx)
            .and_then(|tracker| {
                tracker
                    .read(cx)
                    .model
                    .task(&self.run.execution_id)
                    .map(|task| (task.sql_file_failures.as_ref().clone(), task.sql_file_failures_omitted))
            })
            .unwrap_or_default()
    }

    /// The failure details toggle (SFD:880).
    pub fn toggle_failure_details(&mut self, cx: &mut Context<Self>) {
        self.run.failure_details_expanded = !self.run.failure_details_expanded;
        cx.notify();
    }
}

/// Everything after the guard (SFD:461-584): begin, connect, the deferred cancel, execute and the
/// drain. The backend's run is a runtime task, so this future may be dropped without dropping it.
async fn run_after_guard(this: WeakEntity<SqlFileDialog>, backend: Rc<dyn SqlFileBackend>, mut cx: AsyncApp) {
    let Ok(Some((_, config))) = this.update(&mut cx, |this, cx| this.begin_run(cx)) else { return };
    if let Err(error) = backend.ensure_connected(config).await {
        let _ = this.update(&mut cx, |this, cx| {
            this.fail_run(error, cx);
            this.finish_run(cx);
        });
        return;
    }
    let Ok(Some((request, paths))) = this.update(&mut cx, |this, cx| this.after_connect(cx)) else { return };
    let (sender, mut receiver) = mpsc::unbounded();
    let execute = backend.execute(request, paths, sender);
    let execute = cx.spawn(async move |_| execute.await);
    // The sender drops with the run: draining to `None` sees every event, the terminal one included.
    let mut terminal: Option<SqlFileProgress> = None;
    while let Some(progress) = receiver.next().await {
        let applied = this.update(&mut cx, |this, cx| this.apply_event(&progress, cx)).unwrap_or(false);
        let is_terminal =
            matches!(progress.status, SqlFileStatus::Done | SqlFileStatus::Error | SqlFileStatus::Cancelled);
        if applied && is_terminal && terminal.is_none() {
            terminal = Some(progress);
        }
    }
    let result = execute.await;
    let _ = this.update(&mut cx, |this, cx| this.end_run(result, terminal, cx));
}

// ---------------------------------------------------------------------- rendering

/// `Number#toLocaleString()` (en-US grouping).
fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// `text-xs` (12 px / 16 px).
fn xs<E: Styled>(element: E) -> E {
    element.text_size(ds(12.)).line_height(ds(16.))
}

/// `Button size="sm"`: `h-7 gap-1 px-2.5 text-[0.8rem]`.
fn sm_button(id: &'static str, variant: ButtonVariant, disabled: bool, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    button_frame(id, variant, disabled, theme)
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(4.))
        .text_size(ds(12.8))
        .line_height(ds(16.))
}

fn lucide(name: IconName, size: f32, color: impl Into<gpui_kit::Hsla>) -> gpui_kit::Svg {
    svg().path(name.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

/// The section caption (`text-xs font-medium text-muted-foreground uppercase tracking-wider`).
fn caption(text: SharedString, theme: &DbxTheme) -> gpui_kit::Div {
    xs(div()).font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(text.to_uppercase())
}

/// `Label class="text-xs"` (`leading-none font-medium`).
fn label(text: SharedString) -> gpui_kit::Div {
    div().text_size(ds(12.)).line_height(ds(12.)).font_weight(FontWeight::MEDIUM).child(text)
}

impl SqlFileDialog {
    fn render_file_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let running = self.run.running;
        let display = file_path_display(&self.previews);
        let path_box = xs(div())
            .debug_selector(|| "sql-file-path".into())
            .flex_1()
            .min_w_0()
            .h(ds(32.))
            .px(ds(10.))
            .flex()
            .items_center()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.input)
            .font_family(cx.theme().mono_font_family.clone())
            .map(|this| {
                if display.is_empty() {
                    this.text_color(theme.muted_foreground).child(t(cx, "sqlFile.selectSqlFile"))
                } else {
                    this.child(div().truncate().child(display.clone()))
                }
            });
        let browse_disabled = running || self.selecting_file;
        let browse_icon: AnyElement = if self.selecting_file || self.loading_preview {
            crate::query::result_pane::spinner("sql-file-browse-spinner", 14., theme.foreground).into_any_element()
        } else {
            lucide(IconName::FolderOpen, 14., theme.foreground).into_any_element()
        };
        let browse = sm_button("sql-file-browse", ButtonVariant::Outline, browse_disabled, &theme)
            .h(ds(32.))
            .child(div().mr(ds(6.)).child(browse_icon))
            .child(t(cx, "sqlFile.browse"))
            .when(!browse_disabled, |button| {
                button.on_click(cx.listener(|this, _, window, cx| this.browse(window, cx)))
            });
        let mut section = v_flex()
            .min_w_0()
            .gap(ds(12.))
            .child(caption(t(cx, "sqlFile.file"), &theme))
            .child(h_flex().items_center().gap(ds(8.)).child(path_box).child(browse));
        if !self.previews.is_empty() {
            section = section.child(self.render_previews(window, cx));
        }
        section.into_any_element()
    }

    fn render_previews(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let viewport = window.viewport_size().height;
        let max_height = (viewport * 0.46).min(ds_px(PREVIEW_MAX_PX, window));
        let multi = self.previews.len() > 1;
        let mut row = h_flex().min_w_0().items_start().gap(ds(12.));
        if multi {
            let items = self.previews.iter().map(|item| {
                let active = item.file_path == self.active_path;
                let path = item.file_path.clone();
                let name = display_name(&self.names, item);
                let selector = format!("sql-file-list-item-{}", item.file_path);
                let primary = theme.primary;
                let hover = theme.muted;
                let element = xs(h_flex())
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .w_full()
                    .items_center()
                    .gap(ds(8.))
                    .rounded(ds(4.))
                    .px(ds(8.))
                    .py(ds(6.))
                    .cursor_pointer()
                    .map(|this| {
                        if active {
                            this.bg(with_opacity(primary, 0.1)).text_color(primary).font_weight(FontWeight::MEDIUM)
                        } else {
                            this.text_color(theme.muted_foreground).hover(move |style| style.bg(hover))
                        }
                    })
                    .child(lucide(IconName::FileCode, 14., if active { primary } else { theme.muted_foreground }))
                    .child(div().min_w_0().flex_1().truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_active_preview(path.clone(), cx)));
                with_tooltip(element, true, tooltip_text(item).to_string().into()).into_any_element()
            });
            let list = v_flex()
                .w(ds(192.))
                .flex_shrink_0()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.2))
                .child(
                    xs(h_flex())
                        .flex_shrink_0()
                        .items_center()
                        .gap(ds(8.))
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(with_opacity(theme.muted, 0.4))
                        .px(ds(12.))
                        .py(ds(8.))
                        .text_color(theme.muted_foreground)
                        .child(lucide(IconName::FileCode, 14., theme.muted_foreground))
                        .child(div().font_weight(FontWeight::MEDIUM).child(self.previews.len().to_string())),
                )
                .child(
                    v_flex()
                        .id("sql-file-list")
                        .debug_selector(|| "sql-file-list".into())
                        .max_h(max_height)
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(ds(4.))
                        .children(items),
                );
            row = row.child(list);
        }
        let Some(active) = self.active_preview().cloned() else { return row.into_any_element() };
        let dark = theme.dark;
        if self.highlight.as_ref().is_none_or(|h| h.path != active.file_path || h.dark != dark) {
            let look =
                cx.try_global::<EditorSettingsView>().map_or_else(EditorLook::defaults, EditorLook::from_settings);
            let editor_theme = ResolvedEditorTheme::current(&look, None, cx);
            self.highlight = Some(PreviewHighlight {
                path: active.file_path.clone(),
                dark,
                runs: highlight_runs(&active.preview, &editor_theme.highlight),
            });
        }
        let runs = self.highlight.as_ref().map(|h| h.runs.clone()).unwrap_or_default();
        let lines = preview_line_count(&active.preview);
        let summary_key =
            if preview_is_truncated(&active) { "sqlFile.previewingFirstLines" } else { "sqlFile.previewingLines" };
        let summary = t_args(cx, summary_key, &[("count", &lines.to_string())]);
        let gutter: String = (1..=lines).map(|n| n.to_string()).collect::<Vec<_>>().join("\n");
        let mono = cx.theme().mono_font_family.clone();
        let header = xs(h_flex())
            .debug_selector(|| "sql-file-preview-header".into())
            .items_center()
            .justify_between()
            .gap(ds(12.))
            .rounded_t(theme.radius_md)
            .border_1()
            .border_b_0()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.4))
            .px(ds(12.))
            .py(ds(8.))
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(ds(8.))
                    .child(lucide(IconName::FileCode, 14., theme.muted_foreground))
                    .child(div().font_weight(FontWeight::MEDIUM).truncate().child(display_name(&self.names, &active))),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(8.))
                    .text_color(theme.muted_foreground)
                    .child(div().debug_selector(|| "sql-file-preview-lines".into()).child(summary))
                    .child(div().h(ds(12.)).w(ds(1.)).bg(theme.border))
                    .child(format_preview_bytes(active.size_bytes)),
            );
        // The gutter stays put while the code scrolls sideways (Vue's `sticky left-0`).
        let viewer = h_flex()
            .id("sql-file-preview")
            .debug_selector(|| "sql-file-preview".into())
            .items_start()
            .max_w_full()
            .when(!multi, |this| this.min_h(ds(PREVIEW_MIN_HEIGHT)))
            .max_h(max_height)
            .overflow_y_scroll()
            .bg(with_opacity(theme.muted, 0.15))
            .rounded_b(theme.radius_md)
            .border_1()
            .border_t_0()
            .border_color(theme.border)
            .text_size(ds(12.))
            .line_height(ds(20.))
            .font_family(mono)
            .child(
                div()
                    .debug_selector(|| "sql-file-preview-gutter".into())
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.background, 0.95))
                    .px(ds(8.))
                    .py(ds(12.))
                    .text_right()
                    .text_color(with_opacity(theme.muted_foreground, 0.7))
                    .whitespace_nowrap()
                    .child(gutter),
            )
            .child(
                div()
                    .id("sql-file-preview-code")
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .p(ds(12.))
                    .whitespace_nowrap()
                    .child(StyledText::new(active.preview.clone()).with_highlights(runs)),
            );
        row.child(v_flex().min_w_0().flex_1().child(header).child(viewer)).into_any_element()
    }

    fn render_target_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let running = self.run.running;
        self.connection_select.update(cx, |select, cx| select.set_disabled(running, cx));
        let database: AnyElement = if !self.database_options.is_empty() {
            div()
                .debug_selector(|| "sql-file-database-select-field".into())
                .child(self.database_select.clone())
                .into_any_element()
        } else {
            let disabled = running || self.loading_databases;
            div()
                .debug_selector(|| "sql-file-database-input".into())
                .relative()
                .child(text_input(&self.database_input).text_size(ds(12.)).disabled(disabled))
                .when(self.loading_databases, |this| {
                    this.child(div().absolute().right(ds(8.)).top(ds(8.)).child(crate::query::result_pane::spinner(
                        "sql-file-database-spinner",
                        14.,
                        theme.muted_foreground,
                    )))
                })
                .into_any_element()
        };
        v_flex()
            .min_w_0()
            .gap(ds(12.))
            .child(caption(t(cx, "sqlFile.target"), &theme))
            .child(
                h_flex()
                    .items_start()
                    .gap(ds(12.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(ds(6.))
                            .child(label(t(cx, "sqlFile.connection")))
                            .child(self.connection_select.clone()),
                    )
                    .child(
                        v_flex().flex_1().min_w_0().gap(ds(6.)).child(label(t(cx, "sqlFile.database"))).child(database),
                    ),
            )
            .into_any_element()
    }

    fn render_restore_section(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.can_select_tables() {
            return None;
        }
        let theme = DbxTheme::get(cx);
        let running = self.run.running;
        let radio = |id: &'static str, value: bool, text: SharedString, this: &Self, cx: &Context<Self>| {
            xs(h_flex())
                .id(id)
                .debug_selector(move || id.to_string())
                .items_center()
                .gap(ds(8.))
                .child(native_radio(this.restore_selected == value, &theme).when(running, |r| r.opacity(0.5)))
                .child(text)
                .when(!running, |row| {
                    row.cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.set_restore_selected(value, cx)))
                })
        };
        let mut section = v_flex()
            .debug_selector(|| "sql-file-restore".into())
            .min_w_0()
            .gap(ds(10.))
            .child(label(t(cx, "sqlFile.restoreScope")))
            .child(
                h_flex()
                    .items_center()
                    .gap(ds(16.))
                    .child(radio("sql-file-restore-all", false, t(cx, "sqlFile.restoreAll"), self, cx))
                    .child(radio("sql-file-restore-selected", true, t(cx, "sqlFile.restoreSelectedTables"), self, cx)),
            );
        if self.restore_selected {
            section =
                section.child(xs(div()).text_color(theme.muted_foreground).child(t(cx, "sqlFile.restoreTablesOnly")));
            if self.restore.loading() {
                section = section.child(
                    xs(h_flex())
                        .debug_selector(|| "sql-file-restore-scanning".into())
                        .items_center()
                        .gap(ds(8.))
                        .child(crate::query::result_pane::spinner("sql-file-restore-spinner", 14., theme.foreground))
                        .child(t(cx, "sqlFile.scanningTables")),
                );
            } else if let Some(error) = self.restore.error() {
                section = section.child(
                    xs(div())
                        .debug_selector(|| "sql-file-restore-error".into())
                        .text_color(theme.destructive)
                        .child(error.to_string()),
                );
            } else {
                let filtered: Vec<SqlFileTable> = self.restore.filtered().into_iter().cloned().collect();
                let all_selected = self.restore.all_filtered_selected();
                let toggle_disabled = running || filtered.is_empty();
                let counts = t_args(
                    cx,
                    "sqlFile.selectedTableCount",
                    &[
                        ("selected", &self.restore.selected_tables().len().to_string()),
                        ("total", &self.restore.total().to_string()),
                    ],
                );
                let rows = filtered.iter().enumerate().map(|(index, table)| {
                    let table_for_click = table.clone();
                    let id = SharedString::from(format!("sql-file-restore-table-{index}"));
                    let selector = id.to_string();
                    xs(h_flex())
                        .id(id)
                        .debug_selector(move || selector.clone())
                        .min_w_0()
                        .items_center()
                        .gap(ds(8.))
                        .py(ds(4.))
                        .child(native_checkbox(self.restore.is_selected(table), running, &theme))
                        .child(div().min_w_0().child(RestoreTables::label(table)))
                        .when(!running, |row| {
                            row.cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle_table(&table_for_click, cx)))
                        })
                });
                let empty = filtered
                    .is_empty()
                    .then(|| div().text_color(theme.muted_foreground).child(t(cx, "sqlFile.noBackupTables")));
                section = section
                    .child(div().child(text_input(&self.table_search).text_size(ds(12.)).disabled(running)))
                    .child(
                        xs(h_flex())
                            .items_center()
                            .justify_between()
                            .gap(ds(12.))
                            .child(
                                h_flex()
                                    .id("sql-file-restore-toggle-visible")
                                    .debug_selector(|| "sql-file-restore-toggle-visible".into())
                                    .items_center()
                                    .gap(ds(8.))
                                    .child(native_checkbox(all_selected, toggle_disabled, &theme))
                                    .child(t(cx, "sqlFile.selectVisibleTables"))
                                    .when(!toggle_disabled, |row| {
                                        row.cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| this.toggle_filtered_tables(cx)))
                                    }),
                            )
                            .child(div().child(counts)),
                    )
                    .child(
                        xs(v_flex())
                            .id("sql-file-restore-tables")
                            .debug_selector(|| "sql-file-restore-tables".into())
                            .max_h(ds(176.))
                            .overflow_y_scroll()
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(theme.border)
                            .p(ds(8.))
                            .children(rows)
                            .children(empty),
                    );
            }
        }
        Some(section.into_any_element())
    }

    fn render_options(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let running = self.run.running;
        let on = self.continue_on_error;
        let icon = if on {
            lucide(IconName::SquareCheckBig, 14., theme.primary)
        } else {
            lucide(IconName::Square, 14., with_opacity(theme.muted_foreground, 0.4))
        };
        v_flex()
            .min_w_0()
            .gap(ds(10.))
            .child(caption(t(cx, "sqlFile.options"), &theme))
            .child(
                xs(h_flex())
                    .id("sql-file-continue-on-error")
                    .debug_selector(|| "sql-file-continue-on-error".into())
                    .items_center()
                    .gap(ds(8.))
                    .when(running, |row| row.opacity(0.5))
                    .child(icon)
                    .child(t(cx, "sqlFile.continueOnError"))
                    .when(!running, |row| {
                        row.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.set_continue_on_error(!on, cx)))
                    }),
            )
            .into_any_element()
    }

    fn render_progress(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let run = &self.run;
        if !(run.running || run.terminal != TerminalStatus::Idle || run.progress.is_some()) {
            return None;
        }
        let theme = DbxTheme::get(cx);
        let status = match run.terminal {
            TerminalStatus::Status(status) => Some(status),
            TerminalStatus::Idle => None,
        };
        // `statusTone` (SFD:200-206) and `statusIcon` (SFD:208-213).
        let tone: Rgba = match status {
            Some(SqlFileStatus::Done) => rgb(GREEN_600),
            Some(SqlFileStatus::Error) => theme.destructive,
            Some(SqlFileStatus::Cancelled) => rgb(YELLOW_600),
            _ if run.running => theme.primary,
            _ => theme.muted_foreground,
        };
        let icon: AnyElement = if run.running {
            crate::query::result_pane::spinner("sql-file-status-spinner", 14., tone).into_any_element()
        } else {
            let name = match status {
                Some(SqlFileStatus::Done) => IconName::Check,
                Some(SqlFileStatus::Error | SqlFileStatus::Cancelled) => IconName::X,
                _ => IconName::FileCode,
            };
            lucide(name, 14., tone).into_any_element()
        };
        let status_text =
            if run.cancelling { t(cx, "sqlFile.cancelling") } else { t(cx, status_label_key(run.terminal)) };
        let bar_tone = match status {
            Some(SqlFileStatus::Error) => BarTone::Destructive,
            Some(SqlFileStatus::Cancelled) => BarTone::Warning,
            _ => BarTone::Primary,
        };
        let progress = run.progress.clone();
        let mut section = xs(v_flex()).debug_selector(|| "sql-file-progress".into()).min_w_0().gap(ds(12.)).child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(ds(12.))
                .child(
                    h_flex().min_w_0().items_center().gap(ds(6.)).text_color(tone).child(icon).child(
                        div()
                            .debug_selector(|| "sql-file-status".into())
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(status_text),
                    ),
                )
                .children(progress.as_ref().map(|p| {
                    div().flex_shrink_0().text_color(theme.muted_foreground).child(format_elapsed(p.elapsed_ms))
                })),
        );
        section = section.child(progress_bar("sql-file-progress-bar", Some(progress_percent(run)), bar_tone, &theme));
        let multi = self.previews.len() > 1;
        if let Some(index) = run.current_file_index.filter(|_| run.running && multi) {
            let text = format!(
                "{} — {}",
                t_args(
                    cx,
                    "sqlFile.fileProgress",
                    &[("current", &(index + 1).to_string()), ("total", &self.previews.len().to_string())]
                ),
                run.current_file_name
            );
            section = section.child(
                h_flex()
                    .debug_selector(|| "sql-file-current-file".into())
                    .items_center()
                    .gap(ds(6.))
                    .text_color(theme.muted_foreground)
                    .child(lucide(IconName::FileCode, 14., theme.muted_foreground))
                    .child(div().truncate().child(text)),
            );
        }
        let rows = run.per_file_rows();
        let window_height = window.viewport_size().height;
        if !run.running && multi && !rows.is_empty() {
            section = section.child(self.render_per_file_table(window_height, window, cx));
        } else {
            let counter = |label_key: &'static str, value: String, color: Option<Rgba>, cx: &App| {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .px(ds(8.))
                    .py(ds(6.))
                    .child(div().text_color(theme.muted_foreground).truncate().child(t(cx, label_key)))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .when_some(color, |this, color| this.text_color(color))
                            .child(value),
                    )
            };
            let p = progress.clone().unwrap_or_else(|| empty_progress(&run.execution_id));
            section = section.child(
                h_flex()
                    .debug_selector(|| "sql-file-counters".into())
                    .gap(ds(8.))
                    .child(counter("sqlFile.statement", p.statement_index.to_string(), None, cx))
                    .child(counter("sqlFile.succeeded", p.success_count.to_string(), Some(rgb(GREEN_600)), cx))
                    .child(counter("sqlFile.failed", p.failure_count.to_string(), Some(theme.destructive), cx))
                    .child(counter("sqlFile.affectedRows", group_digits(p.affected_rows), None, cx)),
            );
        }
        if let Some(summary) = progress.as_ref().map(|p| p.statement_summary.clone()).filter(|s| !s.is_empty()) {
            section = section.child(
                v_flex().gap(ds(4.)).child(label(t(cx, "sqlFile.currentStatement"))).child(
                    div()
                        .id("sql-file-current-statement")
                        .debug_selector(|| "sql-file-current-statement".into())
                        .max_h(ds(80.))
                        .max_w_full()
                        .overflow_scroll()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(theme.border)
                        .bg(with_opacity(theme.muted, 0.15))
                        .p(ds(8.))
                        .font_family(cx.theme().mono_font_family.clone())
                        .whitespace_nowrap()
                        .child(summary),
                ),
            );
        }
        let (failures, omitted) = self.failures(cx);
        let count = failures.len() + omitted;
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        if count > 0 {
            let expanded = self.run.failure_details_expanded;
            let toggle_text = if expanded {
                t(cx, "exportProgress.hideFailureDetails")
            } else {
                t_args(cx, "exportProgress.showFailureDetails", &[("count", &count.to_string())])
            };
            let mut block = v_flex().min_w_0().gap(ds(6.)).child(
                h_flex()
                    .id("sql-file-failure-toggle")
                    .debug_selector(|| "sql-file-failure-toggle".into())
                    .items_center()
                    .gap(ds(4.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(move |style| style.text_color(theme.primary))
                    .child(lucide(
                        if expanded { IconName::ChevronDown } else { IconName::ChevronRight },
                        14.,
                        theme.foreground,
                    ))
                    .child(toggle_text)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_failure_details(cx))),
            );
            if expanded {
                let max_h = (window_height * 0.3).min(ds_px(FAILURES_MAX_PX, window));
                let items =
                    failures.iter().enumerate().map(|(index, failure)| {
                        let selector = format!("sql-file-failure-{index}");
                        v_flex()
                            .debug_selector(move || selector.clone())
                            .p(ds(10.))
                            .when(index + 1 < failures.len() || omitted > 0, |row| {
                                row.border_b_1().border_color(with_opacity(theme.destructive, 0.15))
                            })
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap(ds(6.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(div().flex_shrink_0().child(format!("#{}", failure.statement_index)))
                                    .children(
                                        failure.file_name.clone().filter(|name| !name.is_empty()).map(|name| {
                                            div().truncate().text_color(theme.muted_foreground).child(name)
                                        }),
                                    ),
                            )
                            .when(!failure.statement_summary.is_empty(), |row| {
                                row.child(
                                    div()
                                        .mt(ds(4.))
                                        .max_w_full()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .child(failure.statement_summary.clone()),
                                )
                            })
                            .child(
                                div()
                                    .mt(ds(4.))
                                    .text_color(theme.destructive)
                                    .child(translate_backend_error(&translate, &failure.error)),
                            )
                            .when(failure.truncated, |row| {
                                row.child(
                                    div()
                                        .mt(ds(4.))
                                        .text_color(theme.muted_foreground)
                                        .child(t(cx, "exportProgress.failureDetailTruncated")),
                                )
                            })
                    });
                let omitted_row = (omitted > 0).then(|| {
                    div().p(ds(10.)).text_color(theme.muted_foreground).child(t_args(
                        cx,
                        "exportProgress.failureDetailsOmitted",
                        &[("count", &omitted.to_string())],
                    ))
                });
                block = block.child(
                    v_flex()
                        .id("sql-file-failures")
                        .debug_selector(|| "sql-file-failures".into())
                        .max_h(max_h)
                        .min_w_0()
                        .overflow_y_scroll()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(with_opacity(theme.destructive, 0.2))
                        .bg(with_opacity(theme.destructive, 0.05))
                        .children(items)
                        .children(omitted_row),
                );
            }
            section = section.child(block);
        }
        if let Some(error) = unlisted_terminal_error(&self.run, &failures) {
            section = section.child(
                div()
                    .id("sql-file-unlisted-error")
                    .debug_selector(|| "sql-file-unlisted-error".into())
                    .max_w_full()
                    .overflow_scroll()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.destructive, 0.05))
                    .p(ds(8.))
                    .text_color(theme.destructive)
                    .child(translate_backend_error(&translate, &error)),
            );
        }
        Some(section.into_any_element())
    }

    /// The per-file table (SFD:810-856): a fixed header and total row around the scrolling body
    /// (Vue's sticky `thead` and `tfoot`).
    fn render_per_file_table(&self, window_height: gpui_kit::Pixels, window: &Window, cx: &App) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let run = &self.run;
        let total = run.progress.clone().unwrap_or_else(|| empty_progress(&run.execution_id));
        let max_h = (window_height * 0.22).min(ds_px(TABLE_MAX_PX, window));
        let cell = |width: Option<f32>| {
            let base = div().flex_shrink_0().px(ds(8.)).text_right().whitespace_nowrap();
            match width {
                Some(width) => base.w(ds(width)),
                None => div().flex_1().min_w_0().px(ds(10.)).truncate(),
            }
        };
        let header = h_flex()
            .py(ds(8.))
            .bg(theme.muted)
            .border_b_1()
            .border_color(theme.border)
            .font_weight(FontWeight::SEMIBOLD)
            .child(cell(None).child(t(cx, "sqlFile.fileColumn")))
            .child(cell(Some(72.)).child(t(cx, "sqlFile.statement")))
            .child(cell(Some(72.)).child(t(cx, "sqlFile.succeeded")))
            .child(cell(Some(72.)).child(t(cx, "sqlFile.failed")))
            .child(cell(Some(88.)).child(t(cx, "sqlFile.affectedRows")));
        let rows = run.per_file_rows().into_iter().enumerate().map(|(index, item)| {
            let selector = format!("sql-file-per-file-{index}");
            h_flex()
                .debug_selector(move || selector.clone())
                .py(ds(6.))
                .border_t_1()
                .border_color(theme.border)
                .child(cell(None).child(item.file_name.clone()))
                .child(cell(Some(72.)).child(item.statement_index.to_string()))
                .child(cell(Some(72.)).text_color(rgb(GREEN_600)).child(item.success_count.to_string()))
                .child(
                    cell(Some(72.))
                        .when(item.failure_count > 0, |c| c.text_color(theme.destructive))
                        .child(item.failure_count.to_string()),
                )
                .child(cell(Some(88.)).child(group_digits(item.affected_rows)))
        });
        let footer = h_flex()
            .py(ds(8.))
            .bg(theme.muted)
            .border_t_2()
            .border_color(with_opacity(theme.primary, 0.35))
            .font_weight(FontWeight::BOLD)
            .child(cell(None).font_weight(FontWeight::SEMIBOLD).child(t_args(
                cx,
                "sqlFile.totalFiles",
                &[("count", &run.per_file_rows().len().to_string())],
            )))
            .child(cell(Some(72.)).child(total.statement_index.to_string()))
            .child(cell(Some(72.)).text_color(rgb(GREEN_600)).child(total.success_count.to_string()))
            .child(
                cell(Some(72.))
                    .when(total.failure_count > 0, |c| c.text_color(theme.destructive))
                    .child(total.failure_count.to_string()),
            )
            .child(cell(Some(88.)).child(group_digits(total.affected_rows)));
        v_flex()
            .debug_selector(|| "sql-file-per-file".into())
            .max_h(max_h)
            .min_w_0()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(header)
            .child(v_flex().id("sql-file-per-file-body").flex_1().min_h_0().overflow_y_scroll().children(rows))
            .child(footer)
            .into_any_element()
    }

    fn render_footer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let mut footer = h_flex()
            .debug_selector(|| "sql-file-footer".into())
            .flex_shrink_0()
            .w_full()
            .flex_wrap()
            .justify_end()
            .gap(ds(8.))
            .p(ds(16.))
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .rounded_b(theme.radius_lg);
        if self.run.running {
            let cancelling = self.run.cancelling;
            let cancel_icon: AnyElement = if cancelling {
                crate::query::result_pane::spinner("sql-file-cancel-spinner", 14., theme.destructive).into_any_element()
            } else {
                lucide(IconName::X, 14., theme.destructive).into_any_element()
            };
            footer = footer
                .child(
                    sm_button("sql-file-background", ButtonVariant::Outline, false, &theme)
                        .child(t(cx, "sqlFile.runInBackground"))
                        .on_click(cx.listener(|this, _, _, cx| this.request_close(cx))),
                )
                .child(
                    sm_button("sql-file-cancel", ButtonVariant::Destructive, cancelling, &theme)
                        .child(div().mr(ds(6.)).child(cancel_icon))
                        .child(if cancelling { t(cx, "sqlFile.cancelling") } else { t(cx, "sqlFile.cancel") })
                        .when(!cancelling, |button| button.on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))),
                );
        } else {
            let disabled = !self.can_start();
            footer = footer
                .child(
                    sm_button("sql-file-close", ButtonVariant::Outline, false, &theme)
                        .child(t(cx, "common.close"))
                        .on_click(cx.listener(|this, _, _, cx| this.request_close(cx))),
                )
                .child(
                    sm_button("sql-file-execute", ButtonVariant::Default, disabled, &theme)
                        .child(lucide(IconName::Play, 14., theme.primary_foreground).mr(ds(6.)))
                        .child(t(cx, "sqlFile.execute"))
                        .when(!disabled, |button| {
                            button.on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
                        }),
                );
        }
        footer.into_any_element()
    }
}

/// A progress of zeros (`progress?.x ?? 0`).
fn empty_progress(execution_id: &str) -> SqlFileProgress {
    SqlFileProgress {
        execution_id: execution_id.to_string(),
        status: SqlFileStatus::Running,
        statement_index: 0,
        success_count: 0,
        failure_count: 0,
        affected_rows: 0,
        elapsed_ms: 0,
        statement_summary: String::new(),
        error: None,
        file_index: None,
        file_name: None,
    }
}

impl Render for SqlFileDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.sync_inputs) {
            let database = self.database.clone();
            self.database_input.update(cx, |input, cx| {
                if input.value().as_ref() != database.as_str() {
                    input.set_value(database, window, cx);
                }
            });
            let search = self.restore.search().to_string();
            self.table_search.update(cx, |input, cx| {
                if input.value().as_ref() != search.as_str() {
                    input.set_value(search, window, cx);
                }
            });
        }
        let theme = DbxTheme::get(cx);
        let max_height = window.viewport_size().height - ds_px(96., window);
        let file = self.render_file_section(window, cx);
        let target = self.render_target_section(cx);
        let restore = self.render_restore_section(cx);
        let options = self.render_options(cx);
        let progress = self.render_progress(window, cx);
        let footer = self.render_footer(cx);
        v_flex()
            .debug_selector(|| "sql-file-dialog".into())
            .relative()
            .w_full()
            .min_w_0()
            .max_h(max_height)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .px(ds(16.))
                    .pt(ds(16.))
                    .gap(ds(16.))
                    .child(
                        h_flex()
                            .debug_selector(|| "sql-file-title".into())
                            .flex_shrink_0()
                            .items_center()
                            .gap(ds(8.))
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(lucide(IconName::FileCode, 16., theme.foreground))
                            .child(t(cx, "sqlFile.title")),
                    )
                    .child(
                        v_flex()
                            .id("sql-file-body")
                            .debug_selector(|| "sql-file-body".into())
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_y_scroll()
                            .py(ds(12.))
                            .gap(ds(16.))
                            .child(file)
                            .child(target)
                            .children(restore)
                            .child(options)
                            .children(progress),
                    ),
            )
            .child(div().mt(ds(16.)).child(footer))
            .child(
                div().absolute().top(ds(16.)).right(ds(16.)).child(
                    div()
                        .id("sql-file-x")
                        .debug_selector(|| "sql-file-x".into())
                        .p(ds(2.))
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover(move |style| style.bg(theme.secondary))
                        .child(lucide(IconName::X, 16., theme.foreground))
                        .on_click(cx.listener(|this, _, _, cx| this.request_close(cx))),
                ),
            )
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
pub(crate) mod tests;
