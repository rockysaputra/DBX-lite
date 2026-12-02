//! The sidebar's Export Data (P3.8 Task 7): one table to CSV, JSON, SQL INSERT or XLSX, and a batch
//! of selected tables into one directory.
//!
//! Mirrors `composables/useSidebarTreeExportRuntime.ts` (`STE`): `exportData` and `exportDataXlsx`
//! (`:518-580`), `exportTableData` (`:389-467`), the JSON legacy path (`:301-328`) and the output
//! paths (`:266-299`, `:469-473`). The targets arrive frozen at click time (`:355-387`), so a
//! setting changed while the XLSX columns load does not reach the request.
//!
//! The run contract (`dispatch-notes.md`): the export itself is spawned on `services::runtime()` by
//! [`TableExportBackend::start_table_export`] and runs to its end whatever the foreground does; the
//! GPUI side only follows its progress, which reaches it through a channel (the callback never
//! touches an entity). A cancel goes through the tracker's default route, `cancel_table_export`.
//! Targets are exported strictly one after the other, each awaiting its terminal event
//! (`tauri.ts:5214-5252`): Done and Cancelled count as exported, an Error does not.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_app::export::{
    ExportStatus, QueryResultCsvExportRequest, QueryResultTextExportRequest, QueryResultXlsxExportRequest,
    TableExportProgress, TableExportRequest,
};
use dbx_core::connection::AppState;
use dbx_core::csv_export::CsvQuoteMode;
use dbx_core::temporal_format::format_temporal_export_row_with_string_types_for_csv_cow;
use dbx_core::types::{ColumnInfo, QueryResult};
use futures::channel::{mpsc, oneshot};
use futures::future::LocalBoxFuture;
use futures::StreamExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, AsyncApp, Context, PathPromptOptions, Window};
use serde_json::Value;

use super::metrics::ds;
use super::title_bar::Toast;
use super::Workspace;
use crate::connection_dialog::overlay;
use crate::grid::export::dialogs::{
    build_xlsx_header_overrides, XlsxExportOptions, XlsxHeaderDialog, XlsxHeaderEvent, XLSX_DIALOG_WIDTH,
};
use crate::grid::export::progress::translated_error;
use crate::i18n::{t, t_args};
use crate::query::executor::Executor;
use crate::services::{self, boxed_future, Services};
use crate::sidebar::export_targets::{
    fetch_table_data_for_export, has_xlsx_header_comments, join_export_file_path, table_export_request,
    ExportDataFormat, TableExportTarget,
};
use crate::tasks;

/// `toast(t("grid.exported"))`.
const EXPORTED_TOAST: Duration = Duration::from_millis(2_000);
/// `toast(t("grid.exportFailed", ...), 5000)`.
const EXPORT_FAILED_TOAST: Duration = Duration::from_millis(5_000);
/// The error of an export that ended without a message.
const EXPORT_FAILED_MESSAGE: &str = "Export failed";

// ---------------------------------------------------------------------------------------- backend

/// What the sidebar export asks of the app (`api.*` and the native panels), behind a trait so the
/// flow can be tested with a fake. [`AppTableExportBackend`] is the real one.
pub trait TableExportBackend: 'static {
    /// `connectionStore.ensureConnected(connectionId)`.
    fn ensure_connected(&self, connection_id: String) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `api.getColumns(connectionId, database, metadataSchema, tableName, catalog)`.
    fn get_columns(&self, target: &TableExportTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>>;
    /// `api.executeQuery(connectionId, database, sql)`: one page of the legacy and VictoriaMetrics paths.
    fn run_page(
        &self,
        connection_id: String,
        database: String,
        sql: String,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>>;
    /// `api.startTableExport(request, onProgress)`: spawns the export on the runtime now and sends
    /// every event to `progress`; the sender drops when the export ends. An error means it never started.
    fn start_table_export(
        &self,
        request: TableExportRequest,
        progress: mpsc::UnboundedSender<TableExportProgress>,
    ) -> Result<(), String>;
    /// `api.exportQueryResultJson`.
    fn write_json(
        &self,
        file_path: String,
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
    ) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `api.exportQueryResultCsv`.
    fn write_csv(
        &self,
        file_path: String,
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
        csv_quote_mode: CsvQuoteMode,
    ) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `api.exportQueryResultXlsx`.
    fn write_xlsx(&self, request: QueryResultXlsxExportRequest) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `open({ directory: true, multiple: false, title })`: `None` when the panel is cancelled.
    fn pick_directory(&self, title: String) -> LocalBoxFuture<'static, Option<String>>;
    /// `save({ defaultPath: fileName, filters })`: `None` when the panel is cancelled.
    fn pick_save_path(&self, file_name: String, format: ExportDataFormat) -> LocalBoxFuture<'static, Option<String>>;
    /// `showSidebarTreeXlsxHeaderDialog(hasComments)`: `None` when it is cancelled.
    fn ask_xlsx_options(&self, show_header_options: bool) -> LocalBoxFuture<'static, Option<XlsxExportOptions>>;
    /// Replaces the connection's secrets in an error text before it reaches a toast or the tracker.
    fn scrub(&self, connection_id: String, text: String) -> LocalBoxFuture<'static, String>;
}

/// The app's [`TableExportBackend`]: every `dbx-core` / `dbx-app` call on `services::runtime()`, errors
/// scrubbed of the connection's secrets, the panels and the XLSX question on the window.
pub struct AppTableExportBackend {
    services: Services,
    executor: Executor,
    app: AsyncApp,
    window: AnyWindowHandle,
}

impl AppTableExportBackend {
    pub fn new(services: Services, executor: Executor, app: AsyncApp, window: AnyWindowHandle) -> Self {
        Self { services, executor, app, window }
    }

    fn state(&self) -> Arc<AppState> {
        self.services.state.clone()
    }

    /// Runs `make()` on the runtime; an error is scrubbed through the executor.
    fn on_runtime<T, F>(
        &self,
        connection_id: &str,
        make: impl FnOnce() -> F + 'static,
    ) -> LocalBoxFuture<'static, Result<T, String>>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, String>> + Send + 'static,
    {
        let executor = self.executor.clone();
        let id = connection_id.to_string();
        Box::pin(async move {
            let runtime = services::runtime()?;
            let outcome = runtime.spawn(make()).await.map_err(|error| format!("dbx-core task failed: {error}"))?;
            match outcome {
                Ok(value) => Ok(value),
                Err(text) => Err(executor.scrub_error(&id, text).await),
            }
        })
    }

    /// A file write on the runtime (the writers use `spawn_blocking`, which needs its context).
    fn write<F>(&self, make: impl FnOnce() -> F + 'static) -> LocalBoxFuture<'static, Result<(), String>>
    where
        F: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        Box::pin(async move {
            let runtime = services::runtime()?;
            runtime.spawn(make()).await.map_err(|error| format!("dbx-core task failed: {error}"))?
        })
    }
}

impl TableExportBackend for AppTableExportBackend {
    fn ensure_connected(&self, connection_id: String) -> LocalBoxFuture<'static, Result<(), String>> {
        let executor = self.executor.clone();
        Box::pin(async move { executor.ensure_connected(&connection_id).await })
    }

    fn get_columns(&self, target: &TableExportTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        let state = self.state();
        let target = target.clone();
        let connection_id = target.connection_id.clone();
        self.on_runtime(&connection_id, move || async move {
            use dbx_core::schema as core;
            if let Some(catalog) =
                core::resolve_external_doris_catalog(&state, &target.connection_id, target.catalog.as_deref()).await
            {
                return boxed_future(|| {
                    core::get_doris_catalog_columns_core(
                        &state,
                        &target.connection_id,
                        &catalog,
                        &target.database,
                        &target.table_name,
                    )
                })
                .await;
            }
            boxed_future(|| {
                core::get_columns_core(
                    &state,
                    &target.connection_id,
                    &target.database,
                    &target.metadata_schema,
                    &target.table_name,
                )
            })
            .await
        })
    }

    fn run_page(
        &self,
        connection_id: String,
        database: String,
        sql: String,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        let state = self.state();
        let id = connection_id.clone();
        self.on_runtime(&id, move || async move {
            let request = dbx_app::query::ExecuteQueryRequest { connection_id, database, sql, ..Default::default() };
            boxed_future(|| dbx_app::query::execute_query(&state, request))
                .await
                .map_err(|error| error.detail().unwrap_or(error.code()).to_string())
        })
    }

    fn start_table_export(
        &self,
        request: TableExportRequest,
        progress: mpsc::UnboundedSender<TableExportProgress>,
    ) -> Result<(), String> {
        let runtime = services::runtime()?;
        let state = self.state();
        // Spawned now: the export runs to its end whatever the foreground does (dispatch-notes contract).
        runtime.spawn(async move {
            dbx_app::export::start_table_export(state, request, move |event| {
                let _ = progress.unbounded_send(event);
            });
        });
        Ok(())
    }

    fn write_json(
        &self,
        file_path: String,
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
    ) -> LocalBoxFuture<'static, Result<(), String>> {
        self.write(move || {
            dbx_app::export::export_query_result_json(QueryResultTextExportRequest { file_path, columns, rows })
        })
    }

    fn write_csv(
        &self,
        file_path: String,
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
        csv_quote_mode: CsvQuoteMode,
    ) -> LocalBoxFuture<'static, Result<(), String>> {
        self.write(move || {
            dbx_app::export::export_query_result_csv(QueryResultCsvExportRequest {
                file_path,
                columns,
                rows,
                csv_quote_mode,
            })
        })
    }

    fn write_xlsx(&self, request: QueryResultXlsxExportRequest) -> LocalBoxFuture<'static, Result<(), String>> {
        self.write(move || dbx_app::export::export_query_result_xlsx(request))
    }

    fn pick_directory(&self, title: String) -> LocalBoxFuture<'static, Option<String>> {
        let receiver = self.app.update(|cx| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(title.into()),
            })
        });
        Box::pin(async move {
            match receiver.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next().map(|path| path.to_string_lossy().into_owned()),
                _ => None,
            }
        })
    }

    fn pick_save_path(&self, file_name: String, _format: ExportDataFormat) -> LocalBoxFuture<'static, Option<String>> {
        // The panel has no file-type filter (parity-gaps), and starts in Downloads like the grid export.
        let directory = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
        let receiver = self.app.update(|cx| cx.prompt_for_new_path(&directory, Some(&file_name)));
        Box::pin(async move {
            match receiver.await {
                Ok(Ok(Some(path))) => Some(path.to_string_lossy().into_owned()),
                _ => None,
            }
        })
    }

    fn ask_xlsx_options(&self, show_header_options: bool) -> LocalBoxFuture<'static, Option<XlsxExportOptions>> {
        let (sender, receiver) = oneshot::channel::<Option<XlsxExportOptions>>();
        let sender = Rc::new(RefCell::new(Some(sender)));
        let mut app = self.app.clone();
        let shown = app
            .update_window(self.window, |_, window, cx| {
                let dialog = cx.new(|cx| XlsxHeaderDialog::new(show_header_options, cx));
                let focus = dialog.read(cx).focus_handle().clone();
                if !overlay::show_prompt(dialog.clone().into(), ds(XLSX_DIALOG_WIDTH), window, cx) {
                    return false;
                }
                focus.focus(window, cx);
                let sender = sender.clone();
                window
                    .subscribe(&dialog, cx, move |_, event: &XlsxHeaderEvent, _, _| {
                        let answer = match event {
                            XlsxHeaderEvent::Confirm(options) => Some(*options),
                            XlsxHeaderEvent::Cancel => None,
                        };
                        if let Some(sender) = sender.borrow_mut().take() {
                            let _ = sender.send(answer);
                        }
                    })
                    .detach();
                true
            })
            .unwrap_or(false);
        Box::pin(async move {
            // No prompt layer (or another prompt is open): nothing is asked, so nothing is exported.
            if !shown {
                return None;
            }
            receiver.await.ok().flatten()
        })
    }

    fn scrub(&self, connection_id: String, text: String) -> LocalBoxFuture<'static, String> {
        let executor = self.executor.clone();
        Box::pin(async move { executor.scrub_error(&connection_id, text).await })
    }
}

// ------------------------------------------------------------------------------------------ flow

fn toast_exported(cx: &mut AsyncApp) {
    cx.update(|cx| Toast::show(t(cx, "grid.exported"), EXPORTED_TOAST, cx));
}

/// `toast(t("grid.exportFailed", { message: translateBackendError(t, error) }), 5000)`.
fn toast_failed(message: &str, cx: &mut AsyncApp) {
    cx.update(|cx| {
        let text = translated_error(cx, message);
        Toast::show(t_args(cx, "grid.exportFailed", &[("message", &text)]), EXPORT_FAILED_TOAST, cx);
    });
}

/// Where a target's file goes: the save panel (one target) or a file in the chosen directory.
enum Output {
    Panel,
    Directory(String),
}

/// `resolveMultiTableExportDirectory` (`STE:469-473`): a single target uses the save panel; several
/// ask for one directory. `None` when that panel is cancelled.
async fn resolve_output(backend: &Rc<dyn TableExportBackend>, count: usize, cx: &mut AsyncApp) -> Option<Output> {
    if count <= 1 {
        return Some(Output::Panel);
    }
    let title = cx.update(|cx| t(cx, "contextMenu.exportDataSelectDirectory").to_string());
    backend.pick_directory(title).await.map(Output::Directory)
}

/// `resolveTableExportOutputPath` (`STE:281-299`).
async fn output_path(
    backend: &Rc<dyn TableExportBackend>,
    target: &TableExportTarget,
    format: ExportDataFormat,
    output: &Output,
) -> Option<String> {
    let file_name = format!("{}.{}", target.file_name_base, format.extension());
    match output {
        Output::Directory(directory) => Some(join_export_file_path(directory, &file_name)),
        Output::Panel => backend.pick_save_path(file_name, format).await,
    }
}

/// What one table's export reads besides its target.
struct Job {
    format: ExportDataFormat,
    /// The columns loaded for the XLSX question (`columnInfos`), when they could be loaded.
    columns: Option<Vec<ColumnInfo>>,
    xlsx: XlsxExportOptions,
    /// A batch shows one summary toast instead of one per table (`suppressDoneToast`).
    suppress_done_toast: bool,
}

/// `exportData` / `exportDataXlsx` (`STE:518-580`). `targets` are frozen (`STE:381-387`); nothing runs
/// without one.
pub async fn run_table_exports(
    format: ExportDataFormat,
    targets: Vec<TableExportTarget>,
    backend: Rc<dyn TableExportBackend>,
    cx: &mut AsyncApp,
) {
    if targets.is_empty() {
        return;
    }
    let batch = targets.len() > 1;
    let mut loaded: Vec<Option<Vec<ColumnInfo>>> = Vec::new();
    let mut xlsx = XlsxExportOptions::default();
    if format == ExportDataFormat::Xlsx {
        // The column load comes first, so the question knows whether any column has a comment
        // (`STE:545-557`). A failed load (`catch`) leaves the field-name headers.
        let mut has_comments = false;
        for target in &targets {
            let columns = load_columns(&backend, target).await;
            if let Some(columns) = &columns {
                if has_xlsx_header_comments(columns.iter().map(|column| column.comment.as_deref())) {
                    has_comments = true;
                }
            }
            loaded.push(columns);
        }
        match backend.ask_xlsx_options(has_comments).await {
            Some(options) => xlsx = options,
            None => return,
        }
    }
    let Some(output) = resolve_output(&backend, targets.len(), cx).await else { return };

    let mut exported = 0;
    for (index, target) in targets.iter().enumerate() {
        let job =
            Job { format, columns: loaded.get_mut(index).and_then(Option::take), xlsx, suppress_done_toast: batch };
        let done = if format == ExportDataFormat::Json {
            export_json(&backend, target, &output, batch, cx).await
        } else {
            export_table(&backend, target, job, &output, cx).await
        };
        if done {
            exported += 1;
        }
    }
    if batch && exported > 0 {
        cx.update(|cx| {
            let count = exported.to_string();
            Toast::show(t_args(cx, "contextMenu.exportDataMultipleSuccess", &[("count", &count)]), EXPORTED_TOAST, cx);
        });
    }
}

async fn load_columns(backend: &Rc<dyn TableExportBackend>, target: &TableExportTarget) -> Option<Vec<ColumnInfo>> {
    backend.ensure_connected(target.connection_id.clone()).await.ok()?;
    backend.get_columns(target).await.ok()
}

/// The page runner `fetchTableDataForExport` takes (`executePage: (sql) => api.executeQuery(...)`).
fn fetch_runner(
    backend: &Rc<dyn TableExportBackend>,
    target: &TableExportTarget,
) -> impl Fn(String) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
    let (backend, connection_id, database) = (backend.clone(), target.connection_id.clone(), target.database.clone());
    move |sql| backend.run_page(connection_id.clone(), database.clone(), sql)
}

/// `exportDataLegacyForTarget` (`STE:301-328`): every row is fetched, then the save panel (or the
/// directory), then the JSON is written. No tracker row.
async fn export_json(
    backend: &Rc<dyn TableExportBackend>,
    target: &TableExportTarget,
    output: &Output,
    batch: bool,
    cx: &mut AsyncApp,
) -> bool {
    let outcome: Result<bool, String> = async {
        backend.ensure_connected(target.connection_id.clone()).await?;
        let runner = fetch_runner(backend, target);
        let result = fetch_table_data_for_export(target, None, &runner).await?;
        let Some(path) = output_path(backend, target, ExportDataFormat::Json, output).await else {
            return Ok(false);
        };
        backend.write_json(path, result.columns, result.rows).await?;
        Ok(true)
    }
    .await;
    match outcome {
        Ok(true) => {
            if !batch {
                toast_exported(cx);
            }
            true
        }
        Ok(false) => false,
        Err(message) => {
            let message = backend.scrub(target.connection_id.clone(), message).await;
            toast_failed(&message, cx);
            false
        }
    }
}

/// Registers the tracker row (`addTask(target.tableName, format, outputPath)`, with the export id):
/// its cancel is the default route.
fn track_start(target: &TableExportTarget, format: ExportDataFormat, path: &str, export_id: &str, cx: &mut AsyncApp) {
    cx.update(|cx| {
        let Some(tracker) = tasks::tracker(cx) else { return };
        tracker.update(cx, |view, cx| {
            view.update_model(cx, |model| {
                model.add_table_export(&target.table_name, format.extension(), path, Some(export_id.to_string()));
            });
        });
    });
}

fn progress_event(
    export_id: &str,
    status: ExportStatus,
    rows: u64,
    total: Option<u64>,
    error: Option<String>,
) -> TableExportProgress {
    TableExportProgress {
        export_id: export_id.to_string(),
        table_name: String::new(),
        rows_exported: rows,
        total_rows: total,
        status,
        error_message: error,
    }
}

fn track_progress(export_id: &str, progress: &TableExportProgress, cx: &mut AsyncApp) {
    cx.update(|cx| tasks::track_table_export_progress(cx, export_id, progress));
}

/// `task.status = "Error"; task.errorMessage = ...` of the catch (`STE:459-465`).
fn track_failure(export_id: &str, message: &str, rows: (u64, Option<u64>), cx: &mut AsyncApp) {
    let progress = progress_event(export_id, ExportStatus::Error, rows.0, rows.1, Some(message.to_string()));
    track_progress(export_id, &progress, cx);
}

/// `exportTableData` (`STE:389-467`). Returns whether the table counts as exported.
async fn export_table(
    backend: &Rc<dyn TableExportBackend>,
    target: &TableExportTarget,
    job: Job,
    output: &Output,
    cx: &mut AsyncApp,
) -> bool {
    let Some(path) = output_path(backend, target, job.format, output).await else { return false };
    if let Err(message) = backend.ensure_connected(target.connection_id.clone()).await {
        let message = backend.scrub(target.connection_id.clone(), message).await;
        toast_failed(&message, cx);
        return false;
    }
    let export_id = uuid::Uuid::new_v4().to_string();
    track_start(target, job.format, &path, &export_id, cx);

    let outcome = if target.database_type == "victoriametrics" {
        export_victoriametrics(backend, target, &job, &path, &export_id, cx).await
    } else {
        let request = table_export_request(target, job.format, &export_id, &path, job.columns.as_deref(), job.xlsx);
        run_backend_export(backend, request, &target.connection_id, &export_id, cx).await
    };
    match outcome {
        // Done and Cancelled both resolve the promise: the table counts as exported.
        Ok(ExportStatus::Done) => {
            if !job.suppress_done_toast {
                toast_exported(cx);
            }
            true
        }
        Ok(_) => true,
        Err(message) => {
            // Vue toasts from the progress callback and again from the catch; the second replaces the
            // first, so one toast shows the same text.
            toast_failed(&message, cx);
            false
        }
    }
}

/// `api.startTableExport`, awaited to its terminal event (`tauri.ts:5214-5252`): every event goes to the
/// tracker row; Done and Cancelled return their status, an Error (or a run that ends with no terminal
/// event) the message, after marking the row failed. The error text is scrubbed of the connection's
/// secrets before the row or the toast sees it: the raw `Error` event reaches neither.
async fn run_backend_export(
    backend: &Rc<dyn TableExportBackend>,
    request: TableExportRequest,
    connection_id: &str,
    export_id: &str,
    cx: &mut AsyncApp,
) -> Result<ExportStatus, String> {
    let (sender, mut receiver) = mpsc::unbounded::<TableExportProgress>();
    let mut rows = (0, None);
    if let Err(message) = backend.start_table_export(request, sender) {
        let message = backend.scrub(connection_id.to_string(), message).await;
        track_failure(export_id, &message, rows, cx);
        return Err(message);
    }
    while let Some(progress) = receiver.next().await {
        let terminal = !matches!(progress.status, ExportStatus::Running | ExportStatus::Writing);
        track_progress(export_id, &TableExportProgress { error_message: None, ..progress.clone() }, cx);
        rows = (progress.rows_exported, progress.total_rows);
        if !terminal {
            continue;
        }
        return match progress.status {
            ExportStatus::Error => {
                let message = progress
                    .error_message
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| EXPORT_FAILED_MESSAGE.to_string());
                let message = backend.scrub(connection_id.to_string(), message).await;
                track_failure(export_id, &message, rows, cx);
                Err(message)
            }
            status => Ok(status),
        };
    }
    // The task ended with no terminal event: the row must not spin.
    track_failure(export_id, EXPORT_FAILED_MESSAGE, rows, cx);
    Err(EXPORT_FAILED_MESSAGE.to_string())
}

/// The VictoriaMetrics branch (`STE:404-424`, R8): one page through the query path, written locally
/// as CSV or XLSX, and the row finished by hand.
async fn export_victoriametrics(
    backend: &Rc<dyn TableExportBackend>,
    target: &TableExportTarget,
    job: &Job,
    path: &str,
    export_id: &str,
    cx: &mut AsyncApp,
) -> Result<ExportStatus, String> {
    let written: Result<u64, String> = async {
        let runner = fetch_runner(backend, target);
        let result = fetch_table_data_for_export(target, None, &runner).await?;
        let total = result.rows.len() as u64;
        if job.format == ExportDataFormat::Csv {
            // `forceCsvTextForTemporalColumns(rows, columnTypes)`.
            let rows: Vec<Vec<Value>> = result
                .rows
                .iter()
                .map(|row| {
                    format_temporal_export_row_with_string_types_for_csv_cow(row, &result.column_types, None, true)
                        .into_owned()
                })
                .collect();
            backend.write_csv(path.to_string(), result.columns, rows, target.csv_quote_mode).await?;
        } else {
            let comments: Vec<Option<String>> = result
                .columns
                .iter()
                .map(|name| {
                    job.columns.as_ref().and_then(|columns| {
                        columns
                            .iter()
                            .find(|column| column.name.to_lowercase() == name.to_lowercase())
                            .and_then(|column| column.comment.clone())
                    })
                })
                .collect();
            let overrides = build_xlsx_header_overrides(&result.columns, &comments, job.xlsx.header_mode);
            let column_types = if result.column_types.is_empty() {
                result.columns.iter().map(|_| String::new()).collect()
            } else {
                result.column_types.clone()
            };
            backend
                .write_xlsx(QueryResultXlsxExportRequest {
                    file_path: path.to_string(),
                    sheet_name: Some(target.table_name.clone()),
                    columns: result.columns,
                    column_types,
                    column_comments: overrides.unwrap_or_default(),
                    rows: result.rows,
                    numeric_column_right_align: false,
                    auto_filter: Some(job.xlsx.auto_filter),
                    date_time_format: target.date_time_format.clone(),
                })
                .await?;
        }
        Ok(total)
    }
    .await;
    match written {
        Ok(total) => {
            // `currentTask.status = "Done"; rowsExported = totalRows = rows.length`.
            track_progress(export_id, &progress_event(export_id, ExportStatus::Done, total, Some(total), None), cx);
            Ok(ExportStatus::Done)
        }
        Err(message) => {
            let message = backend.scrub(target.connection_id.clone(), message).await;
            track_failure(export_id, &message, (0, None), cx);
            Err(message)
        }
    }
}

// -------------------------------------------------------------------------------------- workspace

impl Workspace {
    /// The Export Data submenu (`exportData`, `exportDataXlsx`): `targets` are the rows frozen at the
    /// click (`SidebarEvent::ExportTableData`).
    pub fn export_table_data(
        &mut self,
        format: ExportDataFormat,
        targets: Vec<TableExportTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let backend: Rc<dyn TableExportBackend> =
            Rc::new(AppTableExportBackend::new(services, self.executor_for(cx), cx.to_async(), window.window_handle()));
        self.export_table_data_with(format, targets, backend, cx);
    }

    /// [`Self::export_table_data`] over any backend (tests pass a fake).
    pub(crate) fn export_table_data_with(
        &mut self,
        format: ExportDataFormat,
        targets: Vec<TableExportTarget>,
        backend: Rc<dyn TableExportBackend>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |_, cx| run_table_exports(format, targets, backend, cx).await).detach();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::Duration;

    use gpui_kit::TestAppContext;
    use serde_json::json;

    use super::*;
    use crate::grid::export::dialogs::XlsxHeaderMode;
    use crate::grid::export::ExportSettings;
    use crate::i18n::{I18n, Locale};
    use crate::settings::editor::{EditorSettingsView, Platform};
    use crate::sidebar::export_targets::{apply_file_base_names, table_export_target};
    use crate::sidebar::node::{NodeType, TreeNode};
    use crate::tasks::model::TaskStatus;

    /// A scripted backend: it answers from queues, records every call in order and runs nothing.
    #[derive(Default)]
    struct Fake {
        log: RefCell<Vec<String>>,
        columns: RefCell<Option<Vec<ColumnInfo>>>,
        /// Runs when the columns are asked for (a setting changes meanwhile).
        on_columns: RefCell<Option<Box<dyn Fn()>>>,
        pages: RefCell<VecDeque<Result<QueryResult, String>>>,
        /// One script per started export: its events (status, error).
        scripts: RefCell<VecDeque<Vec<(ExportStatus, Option<String>)>>>,
        requests: RefCell<Vec<TableExportRequest>>,
        json: RefCell<Vec<(String, Vec<String>, usize)>>,
        csv: RefCell<Vec<(String, usize)>>,
        xlsx: RefCell<Vec<QueryResultXlsxExportRequest>>,
        directory: RefCell<Option<String>>,
        saves: RefCell<VecDeque<Option<String>>>,
        answer: RefCell<Option<XlsxExportOptions>>,
        asked: RefCell<Vec<bool>>,
        save_names: RefCell<Vec<String>>,
        pages_asked: RefCell<Vec<String>>,
        /// Every toast shown, in order.
        toasts: RefCell<Vec<String>>,
        /// A secret `scrub` replaces with `***` (identity when `None`).
        secret: RefCell<Option<String>>,
    }

    struct Backend(Rc<Fake>);

    impl TableExportBackend for Backend {
        fn ensure_connected(&self, id: String) -> LocalBoxFuture<'static, Result<(), String>> {
            self.0.log.borrow_mut().push(format!("connect {id}"));
            Box::pin(async { Ok(()) })
        }

        fn get_columns(&self, target: &TableExportTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
            self.0.log.borrow_mut().push(format!("columns {}", target.table_name));
            if let Some(hook) = &*self.0.on_columns.borrow() {
                hook();
            }
            let columns = self.0.columns.borrow().clone();
            Box::pin(async move { columns.ok_or_else(|| "no metadata".to_string()) })
        }

        fn run_page(&self, _: String, _: String, sql: String) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
            self.0.log.borrow_mut().push("page".to_string());
            self.0.pages_asked.borrow_mut().push(sql);
            let page = self.0.pages.borrow_mut().pop_front().unwrap_or_else(|| Ok(page(0)));
            Box::pin(async move { page })
        }

        fn start_table_export(
            &self,
            request: TableExportRequest,
            progress: mpsc::UnboundedSender<TableExportProgress>,
        ) -> Result<(), String> {
            self.0.log.borrow_mut().push(format!("start {}", request.table_name));
            let script = self
                .0
                .scripts
                .borrow_mut()
                .pop_front()
                .unwrap_or_else(|| vec![(ExportStatus::Running, None), (ExportStatus::Done, None)]);
            for (status, error) in script {
                let _ = progress.unbounded_send(progress_event(&request.export_id, status, 5, Some(10), error));
            }
            self.0.requests.borrow_mut().push(request);
            Ok(())
        }

        fn write_json(
            &self,
            path: String,
            columns: Vec<String>,
            rows: Vec<Vec<Value>>,
        ) -> LocalBoxFuture<'static, Result<(), String>> {
            self.0.log.borrow_mut().push("write json".to_string());
            self.0.json.borrow_mut().push((path, columns, rows.len()));
            Box::pin(async { Ok(()) })
        }

        fn write_csv(
            &self,
            path: String,
            _: Vec<String>,
            rows: Vec<Vec<Value>>,
            _: CsvQuoteMode,
        ) -> LocalBoxFuture<'static, Result<(), String>> {
            self.0.log.borrow_mut().push("write csv".to_string());
            self.0.csv.borrow_mut().push((path, rows.len()));
            Box::pin(async { Ok(()) })
        }

        fn write_xlsx(&self, request: QueryResultXlsxExportRequest) -> LocalBoxFuture<'static, Result<(), String>> {
            self.0.log.borrow_mut().push("write xlsx".to_string());
            self.0.xlsx.borrow_mut().push(request);
            Box::pin(async { Ok(()) })
        }

        fn pick_directory(&self, _: String) -> LocalBoxFuture<'static, Option<String>> {
            self.0.log.borrow_mut().push("directory panel".to_string());
            let directory = self.0.directory.borrow().clone();
            Box::pin(async move { directory })
        }

        fn pick_save_path(&self, file_name: String, _: ExportDataFormat) -> LocalBoxFuture<'static, Option<String>> {
            self.0.log.borrow_mut().push("save panel".to_string());
            self.0.save_names.borrow_mut().push(file_name.clone());
            let answer = self.0.saves.borrow_mut().pop_front().unwrap_or_else(|| Some(format!("/out/{file_name}")));
            Box::pin(async move { answer })
        }

        fn ask_xlsx_options(&self, show_header_options: bool) -> LocalBoxFuture<'static, Option<XlsxExportOptions>> {
            self.0.log.borrow_mut().push("xlsx question".to_string());
            self.0.asked.borrow_mut().push(show_header_options);
            let answer = *self.0.answer.borrow();
            Box::pin(async move { answer })
        }

        fn scrub(&self, _: String, text: String) -> LocalBoxFuture<'static, String> {
            let secret = self.0.secret.borrow().clone();
            Box::pin(async move {
                match secret {
                    Some(secret) => text.replace(&secret, "***"),
                    None => text,
                }
            })
        }
    }

    fn page(rows: usize) -> QueryResult {
        serde_json::from_value(json!({
            "columns": ["id"], "rows": (0..rows).map(|row| json!([row])).collect::<Vec<_>>(),
            "affected_rows": 0, "execution_time_ms": 1,
        }))
        .expect("page")
    }

    fn column(name: &str, key: bool, comment: Option<&str>) -> ColumnInfo {
        serde_json::from_value(json!({
            "name": name, "data_type": "int4", "is_nullable": false, "column_default": null,
            "is_primary_key": key, "extra": null, "comment": comment,
            "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")
    }

    fn config(db_type: &str) -> dbx_core::models::connection::ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1", "name": "Conn", "db_type": db_type, "host": "h", "port": 1,
            "username": "u", "password": "", "database": null
        }))
        .unwrap()
    }

    fn targets(db_type: &str, names: &[(&str, &str)]) -> Vec<TableExportTarget> {
        let settings = ExportSettings {
            csv_quote_mode: CsvQuoteMode::All,
            batch_size: 2000,
            row_limit: None,
            date_time_format: None,
            numeric_right_align: true,
            keyset_optimization: true,
            timeout_secs: None,
        };
        let mut targets: Vec<TableExportTarget> = names
            .iter()
            .map(|(schema, name)| {
                let mut node = TreeNode::new(format!("{schema}.{name}"), *name, NodeType::Table);
                node.connection_id = Some("c1".into());
                node.database = Some("db".into());
                node.schema = Some(schema.to_string()).filter(|schema| !schema.is_empty());
                table_export_target(&node, &config(db_type), &settings).expect("target")
            })
            .collect();
        apply_file_base_names(&mut targets);
        targets
    }

    fn setup(cx: &mut TestAppContext) -> Rc<Fake> {
        cx.update(|cx| {
            cx.set_global(I18n::new(Locale::En));
            cx.set_global(EditorSettingsView::from_stored(Some(&json!({})), Platform::current()));
            tasks::install(cx);
        });
        let fake = Rc::new(Fake::default());
        let sink = fake.clone();
        cx.update(|cx| {
            cx.observe_global::<Toast>(move |cx| {
                if let Some(message) = Toast::message(cx) {
                    sink.toasts.borrow_mut().push(message.to_string());
                }
            })
            .detach()
        });
        fake
    }

    fn run(cx: &mut TestAppContext, fake: &Rc<Fake>, format: ExportDataFormat, targets: Vec<TableExportTarget>) {
        let backend: Rc<dyn TableExportBackend> = Rc::new(Backend(fake.clone()));
        cx.update(|cx| {
            cx.spawn(async move |cx| run_table_exports(format, targets, backend, cx).await).detach();
        });
        cx.run_until_parked();
    }

    fn toast(cx: &mut TestAppContext) -> Option<String> {
        cx.update(|cx| Toast::message(cx).map(|message| message.to_string()))
    }

    fn text(cx: &mut TestAppContext, key: &str, args: &[(&str, &str)]) -> String {
        cx.update(|cx| t_args(cx, key, args).to_string())
    }

    fn status_of(cx: &mut TestAppContext, id: &str) -> Option<TaskStatus> {
        cx.update(|cx| tasks::tracker(cx).and_then(|tracker| tracker.read(cx).model.task(id).map(|task| task.status)))
    }

    fn task_labels(cx: &mut TestAppContext) -> Vec<(String, String, String, String)> {
        cx.update(|cx| {
            let tracker = tasks::tracker(cx).expect("tracker");
            tracker
                .read(cx)
                .model
                .tasks()
                .iter()
                .map(|task| (task.id.clone(), task.label.clone(), task.format.clone(), task.file_path.clone()))
                .collect()
        })
    }

    /// `single_table_keeps_single_flow`: the save panel, no directory panel, one toast.
    #[gpui_kit::test]
    fn single_table_keeps_single_flow(cx: &mut TestAppContext) {
        let fake = setup(cx);
        run(cx, &fake, ExportDataFormat::Csv, targets("postgres", &[("public", "users")]));
        assert_eq!(fake.log.borrow().as_slice(), ["save panel", "connect c1", "start users"]);
        assert_eq!(fake.save_names.borrow().as_slice(), ["users.csv"]);
        let request = fake.requests.borrow()[0].clone();
        assert_eq!(request.file_path, "/out/users.csv");
        assert_eq!(request.format, "csv");
        assert_eq!(toast(cx), Some(text(cx, "grid.exported", &[])));
    }

    /// `exports_every_selected_table_in_order`: `users.csv`, then `orders.csv`, in one directory, one
    /// summary toast and no per-table toast.
    #[gpui_kit::test]
    fn exports_every_selected_table_in_order(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.directory.borrow_mut() = Some("/data".into());
        run(cx, &fake, ExportDataFormat::Csv, targets("postgres", &[("public", "users"), ("public", "orders")]));
        let paths: Vec<String> = fake.requests.borrow().iter().map(|request| request.file_path.clone()).collect();
        assert_eq!(paths, ["/data/users.csv", "/data/orders.csv"]);
        assert_eq!(
            fake.log.borrow().as_slice(),
            ["directory panel", "connect c1", "start users", "connect c1", "start orders"],
            "strictly one after the other, no save panel"
        );
        let summary = text(cx, "contextMenu.exportDataMultipleSuccess", &[("count", "2")]);
        assert_eq!(*fake.toasts.borrow(), [summary], "the summary only, no per-table toast");
    }

    #[gpui_kit::test]
    fn cancelled_directory_panel_exports_nothing(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.directory.borrow_mut() = None;
        run(cx, &fake, ExportDataFormat::Csv, targets("postgres", &[("public", "users"), ("public", "orders")]));
        assert_eq!(fake.log.borrow().as_slice(), ["directory panel"]);
        assert!(task_labels(cx).is_empty());
        assert_eq!(toast(cx), None);
    }

    /// A cancelled save panel exports nothing and says nothing.
    #[gpui_kit::test]
    fn cancelled_save_panel_exports_nothing(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.saves.borrow_mut().push_back(None);
        run(cx, &fake, ExportDataFormat::Csv, targets("postgres", &[("public", "users")]));
        assert_eq!(fake.log.borrow().as_slice(), ["save panel"]);
        assert!(task_labels(cx).is_empty() && toast(cx).is_none());
    }

    /// `table_export_registers_tracker_task_per_table`: one row per table, keyed by the request's
    /// export id, in the order exported, finished by the terminal event.
    #[gpui_kit::test]
    fn table_export_registers_tracker_task_per_table(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.directory.borrow_mut() = Some("/data".into());
        run(cx, &fake, ExportDataFormat::Sql, targets("postgres", &[("public", "users"), ("public", "orders")]));
        let ids: Vec<String> = fake.requests.borrow().iter().map(|request| request.export_id.clone()).collect();
        let labels = task_labels(cx);
        assert_eq!(labels.iter().map(|(id, ..)| id.clone()).collect::<Vec<_>>(), ids, "the export id is the task id");
        assert_eq!(labels[0].1, "users");
        assert_eq!((labels[0].2.as_str(), labels[0].3.as_str()), ("sql", "/data/users.sql"));
        assert_eq!((labels[1].1.as_str(), labels[1].3.as_str()), ("orders", "/data/orders.sql"));
        for id in &ids {
            assert_eq!(status_of(cx, id), Some(TaskStatus::Done));
        }
        assert!(fake.requests.borrow().iter().all(|request| request.skip_count && request.format == "sql"));
    }

    /// `multi_table_counts_done_and_cancelled_not_error`: Done + Cancelled + Error toasts `{count: 2}`.
    #[gpui_kit::test]
    fn multi_table_counts_done_and_cancelled_not_error(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.directory.borrow_mut() = Some("/data".into());
        fake.scripts.borrow_mut().extend([
            vec![(ExportStatus::Running, None), (ExportStatus::Done, None)],
            vec![(ExportStatus::Cancelled, None)],
            vec![(ExportStatus::Error, Some("disk full".into()))],
        ]);
        run(
            cx,
            &fake,
            ExportDataFormat::Csv,
            targets("postgres", &[("public", "a"), ("public", "b"), ("public", "c")]),
        );
        assert_eq!(fake.requests.borrow().len(), 3, "an error does not stop the batch");
        let ids: Vec<String> = fake.requests.borrow().iter().map(|request| request.export_id.clone()).collect();
        assert_eq!(status_of(cx, &ids[0]), Some(TaskStatus::Done));
        assert_eq!(status_of(cx, &ids[1]), Some(TaskStatus::Cancelled));
        assert_eq!(status_of(cx, &ids[2]), Some(TaskStatus::Error));
        assert_eq!(toast(cx), Some(text(cx, "contextMenu.exportDataMultipleSuccess", &[("count", "2")])));
    }

    /// An Error toasts `grid.exportFailed` with the message (5000 ms) and counts nothing; with no
    /// success in a batch there is no summary toast.
    #[gpui_kit::test]
    fn failed_export_toasts_the_message_and_marks_the_row(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.scripts.borrow_mut().push_back(vec![(ExportStatus::Error, Some("disk full".into()))]);
        run(cx, &fake, ExportDataFormat::Csv, targets("postgres", &[("public", "users")]));
        let message = cx.update(|cx| translated_error(cx, "disk full"));
        assert_eq!(toast(cx), Some(text(cx, "grid.exportFailed", &[("message", &message)])));
        let id = fake.requests.borrow()[0].export_id.clone();
        assert_eq!(status_of(cx, &id), Some(TaskStatus::Error));
        cx.update(|cx| {
            let tracker = tasks::tracker(cx).expect("tracker");
            assert_eq!(
                tracker.read(cx).model.task(&id).and_then(|task| task.error_message.clone()).as_deref(),
                Some("disk full")
            );
        });
        // The toast lives 5 s, the success toast 2 s.
        cx.executor().advance_clock(Duration::from_millis(2_500));
        cx.run_until_parked();
        assert!(toast(cx).is_some());
        cx.executor().advance_clock(Duration::from_millis(2_600));
        cx.run_until_parked();
        assert_eq!(toast(cx), None);
    }

    /// Review B 3: an export error is scrubbed of the connection's secrets before the toast and the
    /// row (the raw `Error` event text reaches neither).
    #[gpui_kit::test]
    fn export_error_is_scrubbed_before_toast_and_row(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.secret.borrow_mut() = Some("S3cr3t".into());
        fake.scripts.borrow_mut().push_back(vec![(ExportStatus::Error, Some("login failed for S3cr3t".into()))]);
        run(cx, &fake, ExportDataFormat::Csv, targets("postgres", &[("public", "users")]));
        let toasts = fake.toasts.borrow().clone();
        assert!(!toasts.is_empty() && toasts.iter().all(|toast| !toast.contains("S3cr3t")), "{toasts:?}");
        let id = fake.requests.borrow()[0].export_id.clone();
        cx.update(|cx| {
            let tracker = tasks::tracker(cx).expect("tracker");
            let error = tracker.read(cx).model.task(&id).and_then(|task| task.error_message.clone());
            assert_eq!(error.as_deref(), Some("login failed for ***"));
        });
    }

    /// A run that ends with no terminal event must not leave its row spinning.
    #[gpui_kit::test]
    fn export_without_terminal_event_fails_the_row(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.scripts.borrow_mut().push_back(vec![(ExportStatus::Running, None)]);
        run(cx, &fake, ExportDataFormat::Csv, targets("postgres", &[("public", "users")]));
        let id = fake.requests.borrow()[0].export_id.clone();
        assert_eq!(status_of(cx, &id), Some(TaskStatus::Error));
        let message = cx.update(|cx| translated_error(cx, EXPORT_FAILED_MESSAGE));
        assert_eq!(toast(cx), Some(text(cx, "grid.exportFailed", &[("message", &message)])));
    }

    /// `json_export_translates_execute_errors`: a page error toasts `grid.exportFailed` with the
    /// translated message, and no panel opens.
    #[gpui_kit::test]
    fn json_export_translates_execute_errors(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.pages.borrow_mut().push_back(Err("connection refused".into()));
        run(cx, &fake, ExportDataFormat::Json, targets("postgres", &[("public", "users")]));
        let message = cx.update(|cx| translated_error(cx, "connection refused"));
        assert_eq!(toast(cx), Some(text(cx, "grid.exportFailed", &[("message", &message)])));
        assert!(!fake.log.borrow().contains(&"save panel".to_string()), "the fetch comes before the panel");
        assert!(task_labels(cx).is_empty(), "the JSON path has no tracker row");
    }

    /// The JSON path fetches first, then asks for the file, then writes (`STE:309-322`).
    #[gpui_kit::test]
    fn json_export_fetches_then_asks_then_writes(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.pages.borrow_mut().push_back(Ok(page(3)));
        run(cx, &fake, ExportDataFormat::Json, targets("postgres", &[("public", "users")]));
        assert_eq!(fake.log.borrow().as_slice(), ["connect c1", "page", "save panel", "write json"]);
        assert_eq!(fake.json.borrow()[0], ("/out/users.json".to_string(), vec!["id".to_string()], 3));
        assert_eq!(toast(cx), Some(text(cx, "grid.exported", &[])));
    }

    /// `page_loop_stops_on_short_page` over the whole flow: a short first page is one query.
    #[gpui_kit::test]
    fn json_export_stops_at_a_short_page(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.pages.borrow_mut().push_back(Ok(page(2)));
        run(cx, &fake, ExportDataFormat::Json, targets("postgres", &[("public", "users")]));
        assert_eq!(fake.pages_asked.borrow().len(), 1);
    }

    /// A batch of JSON files shows one summary toast, not one per file.
    #[gpui_kit::test]
    fn json_batch_shows_one_summary_toast(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.directory.borrow_mut() = Some("/data".into());
        run(cx, &fake, ExportDataFormat::Json, targets("postgres", &[("public", "users"), ("sales", "users")]));
        let paths: Vec<String> = fake.json.borrow().iter().map(|(path, ..)| path.clone()).collect();
        assert_eq!(paths, ["/data/public.users.json", "/data/sales.users.json"]);
        let summary = text(cx, "contextMenu.exportDataMultipleSuccess", &[("count", "2")]);
        assert_eq!(*fake.toasts.borrow(), [summary], "the summary only, no per-file toast");
    }

    /// `xlsx_asks_options_before_save_panel`: columns, the question, then the panel, then the export.
    #[gpui_kit::test]
    fn xlsx_asks_options_before_save_panel(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.columns.borrow_mut() = Some(vec![column("id", true, None)]);
        *fake.answer.borrow_mut() = Some(XlsxExportOptions::default());
        run(cx, &fake, ExportDataFormat::Xlsx, targets("postgres", &[("public", "users")]));
        assert_eq!(
            fake.log.borrow().as_slice(),
            ["connect c1", "columns users", "xlsx question", "save panel", "connect c1", "start users"]
        );
        // The question is always asked; the header options show only with a comment.
        assert_eq!(fake.asked.borrow().as_slice(), [false]);
        *fake.columns.borrow_mut() = Some(vec![column("id", true, Some("Key"))]);
        run(cx, &fake, ExportDataFormat::Xlsx, targets("postgres", &[("public", "users")]));
        assert_eq!(fake.asked.borrow().as_slice(), [false, true]);
    }

    /// A cancelled question exports nothing.
    #[gpui_kit::test]
    fn cancelled_xlsx_question_exports_nothing(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.columns.borrow_mut() = Some(vec![column("id", true, None)]);
        *fake.answer.borrow_mut() = None;
        run(cx, &fake, ExportDataFormat::Xlsx, targets("postgres", &[("public", "users")]));
        assert!(!fake.log.borrow().iter().any(|entry| entry == "save panel" || entry.starts_with("start")));
        assert!(task_labels(cx).is_empty());
    }

    /// `xlsx_header_falls_back_without_metadata`: a failed column load asks without header options and
    /// exports with the field names.
    #[gpui_kit::test]
    fn xlsx_header_falls_back_without_metadata(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.columns.borrow_mut() = None;
        *fake.answer.borrow_mut() =
            Some(XlsxExportOptions { header_mode: XlsxHeaderMode::NameAndComment, auto_filter: true });
        run(cx, &fake, ExportDataFormat::Xlsx, targets("postgres", &[("public", "users")]));
        assert_eq!(fake.asked.borrow().as_slice(), [false]);
        let request = fake.requests.borrow()[0].clone();
        assert_eq!((request.columns, request.primary_keys, request.column_comments), (None, None, None));
        assert_eq!(request.auto_filter, Some(true));
    }

    /// `xlsx_header_overrides_reach_request` and `xlsx_keeps_column_order_and_primary_keys`.
    #[gpui_kit::test]
    fn xlsx_header_overrides_reach_request(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.columns.borrow_mut() =
            Some(vec![column("name", false, Some("Full name")), column("id", true, None), column("age", false, None)]);
        *fake.answer.borrow_mut() =
            Some(XlsxExportOptions { header_mode: XlsxHeaderMode::Comment, auto_filter: false });
        run(cx, &fake, ExportDataFormat::Xlsx, targets("postgres", &[("public", "users")]));
        let request = fake.requests.borrow()[0].clone();
        assert_eq!(request.format, "xlsx");
        assert_eq!(request.columns.as_deref(), Some(&["name".to_string(), "id".into(), "age".into()][..]));
        assert_eq!(request.primary_keys.as_deref(), Some(&["id".to_string()][..]));
        assert_eq!(request.column_comments, Some(vec![Some("Full name".to_string()), None, None]));
        assert_eq!(request.auto_filter, Some(false));
    }

    /// `xlsx_passes_frozen_target_values`: the request carries the batch size 128 and row limit 500 of
    /// the frozen target, whatever the settings say when the flow runs. (The flow takes its targets by
    /// value; it has no settings to re-read, so this checks the values are passed through.)
    #[gpui_kit::test]
    fn xlsx_passes_frozen_target_values(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.columns.borrow_mut() = Some(vec![column("id", true, None)]);
        *fake.answer.borrow_mut() = Some(XlsxExportOptions::default());
        let mut frozen = targets("postgres", &[("public", "users")]);
        frozen[0].batch_size = 128;
        frozen[0].row_limit = Some(500);
        cx.update(|cx| {
            cx.set_global(EditorSettingsView::from_stored(
                Some(&json!({ "exportBatchSize": 9999, "exportRowLimitEnabled": true, "exportRowLimit": 7 })),
                Platform::current(),
            ));
        });
        run(cx, &fake, ExportDataFormat::Xlsx, frozen);
        let request = fake.requests.borrow()[0].clone();
        assert_eq!((request.batch_size, request.row_limit), (Some(128), Some(500)));
    }

    /// A batch of XLSX files asks the question once, then the directory, then exports each in order.
    #[gpui_kit::test]
    fn xlsx_batch_asks_once_then_the_directory(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.columns.borrow_mut() = Some(vec![column("id", true, None)]);
        *fake.answer.borrow_mut() = Some(XlsxExportOptions::default());
        *fake.directory.borrow_mut() = Some("/data".into());
        run(cx, &fake, ExportDataFormat::Xlsx, targets("postgres", &[("public", "users"), ("public", "orders")]));
        assert_eq!(fake.asked.borrow().len(), 1);
        let log = fake.log.borrow().clone();
        let question = log.iter().position(|entry| entry == "xlsx question").expect("question");
        let panel = log.iter().position(|entry| entry == "directory panel").expect("directory");
        assert!(question < panel);
        let paths: Vec<String> = fake.requests.borrow().iter().map(|request| request.file_path.clone()).collect();
        assert_eq!(paths, ["/data/users.xlsx", "/data/orders.xlsx"]);
    }

    /// `victoriametrics_csv_fetches_one_page_and_marks_task_done` (R8): one query, a local CSV write,
    /// no backend export, and the row finished with the row count.
    #[gpui_kit::test]
    fn victoriametrics_csv_fetches_one_page_and_marks_task_done(cx: &mut TestAppContext) {
        let fake = setup(cx);
        fake.pages.borrow_mut().push_back(Ok(page(20_000)));
        run(cx, &fake, ExportDataFormat::Csv, targets("victoriametrics", &[("", "up")]));
        assert_eq!(fake.pages_asked.borrow().len(), 1, "one page whatever its length");
        assert_eq!(fake.csv.borrow().as_slice(), [("/out/up.csv".to_string(), 20_000)]);
        assert!(fake.requests.borrow().is_empty(), "no backend export");
        let (id, label, format, _) = task_labels(cx).remove(0);
        assert_eq!((label.as_str(), format.as_str()), ("up", "csv"));
        assert_eq!(status_of(cx, &id), Some(TaskStatus::Done));
        cx.update(|cx| {
            let tracker = tasks::tracker(cx).expect("tracker");
            let task = tracker.read(cx).model.task(&id).cloned().expect("task");
            assert_eq!((task.rows_exported, task.total_rows), (20_000, Some(20_000)));
        });
        assert_eq!(toast(cx), Some(text(cx, "grid.exported", &[])));
    }

    /// The VictoriaMetrics XLSX branch writes the sheet named after the table and stays off the backend.
    #[gpui_kit::test]
    fn victoriametrics_xlsx_writes_locally(cx: &mut TestAppContext) {
        let fake = setup(cx);
        *fake.answer.borrow_mut() = Some(XlsxExportOptions { header_mode: XlsxHeaderMode::Name, auto_filter: true });
        fake.pages.borrow_mut().push_back(Ok(page(2)));
        run(cx, &fake, ExportDataFormat::Xlsx, targets("victoriametrics", &[("", "up")]));
        let written = fake.xlsx.borrow()[0].clone();
        assert_eq!(written.sheet_name.as_deref(), Some("up"));
        assert_eq!((written.rows.len(), written.auto_filter), (2, Some(true)));
        assert_eq!(written.column_types, [String::new()], "no types: one empty type per column");
        assert!(fake.requests.borrow().is_empty());
    }

    /// An empty target list runs nothing (`if (!targets.length) return`).
    #[gpui_kit::test]
    fn no_targets_run_nothing(cx: &mut TestAppContext) {
        let fake = setup(cx);
        run(cx, &fake, ExportDataFormat::Csv, Vec::new());
        assert!(fake.log.borrow().is_empty());
    }
}
