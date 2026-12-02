//! Result and table exports, moved out of the Tauri commands (`table_export.rs`,
//! `query_result_export.rs`, `csv_export.rs`, `text_export.rs`, `xlsx_export.rs`) so the GPUI app
//! runs the same code. The bodies are unchanged: the Tauri commands call these functions and emit
//! the same events (`table-export-progress`, `query-result-export-progress`) from the progress
//! callback, with the same payloads ([`TableExportProgress`]).
//!
//! Threading: [`start_table_export`] and [`start_query_result_export`] must be called inside a
//! tokio runtime (a Tauri command, or `services::runtime()` in GPUI). They return at once; the
//! export runs on the blocking pool through `dbx_core::export_runtime::spawn_export_task`, and
//! progress arrives through the callback on that task.

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};

use dbx_core::connection::AppState;
use dbx_core::csv_export::{
    export_table_data_csv_core, format_query_result_csv_with_quote_mode, CsvQuoteMode, TableCsvExportOptions,
};
use dbx_core::query_cancel::RunningTaskMetadata;
use dbx_core::query_result_export::StagedExportTarget;
use dbx_core::text_export::{format_json, format_markdown, QueryResultTextExportData};
use dbx_core::xlsx_export::{
    build_xlsx_workbook_multi_with_auto_filter, build_xlsx_workbook_with_auto_filter, XlsxWorksheetData,
};
use serde::Deserialize;
use serde_json::Value;

pub use dbx_core::query_result_export::QueryResultExportRequest;
pub use dbx_core::table_export::{ExportStatus, TableExportProgress, TableExportRequest};

/// The event the Tauri command emits table export progress on.
pub const TABLE_EXPORT_PROGRESS_EVENT: &str = "table-export-progress";
/// The event the Tauri command emits query result export progress on.
pub const QUERY_RESULT_EXPORT_PROGRESS_EVENT: &str = "query-result-export-progress";

// ---------------------------------------------------------------- table export

async fn remove_incomplete_export(file_path: &str, failed: bool, cancelled: bool) {
    // A cancelled core export returns Ok, so cleanup must also follow the emitted terminal status.
    if failed || cancelled {
        // tokio's `fs` feature comes with dbx-core's `tokio/full`.
        let _ = tokio::fs::remove_file(file_path).await;
    }
}

/// `start_table_export`: streams a whole table to `request.file_path`. Returns at once.
pub fn start_table_export(
    state: Arc<AppState>,
    request: TableExportRequest,
    progress: impl Fn(TableExportProgress) + Send + Sync + 'static,
) {
    let progress = Arc::new(progress);
    let export_id = request.export_id.clone();
    let file_path = request.file_path.clone();

    // Exports interleave async fetches with synchronous row formatting and
    // buffered disk writes; run them off the async workers (see spawn_export_task).
    dbx_core::export_runtime::spawn_export_task(async move {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_progress = cancelled.clone();
        let progress_core = progress.clone();
        let result = dbx_core::table_export::export_table_data_core(&state, &request, move |event| {
            if matches!(event.status, ExportStatus::Cancelled) {
                cancelled_progress.store(true, Ordering::SeqCst);
            }
            progress_core(event);
        })
        .await;

        let client_session_id = dbx_core::table_export::table_export_client_session_id(&export_id);
        let _ =
            state.close_client_session_pool(&request.connection_id, Some(&request.database), &client_session_id).await;

        let failed = result.is_err();
        let was_cancelled = cancelled.load(Ordering::SeqCst);
        remove_incomplete_export(&file_path, failed, was_cancelled).await;

        if let Err(e) = result {
            progress(TableExportProgress {
                export_id: export_id.clone(),
                table_name: String::new(),
                rows_exported: 0,
                total_rows: None,
                status: ExportStatus::Error,
                error_message: Some(e),
            });
        }

        dbx_core::database_export::clear_export_cancelled(&export_id).await;
    });
}

/// `cancel_table_export`.
pub async fn cancel_table_export(export_id: &str) {
    dbx_core::database_export::set_export_cancelled(export_id).await;
}

// ---------------------------------------------------------------- query result export

#[derive(Default)]
struct RoutedExportProgress {
    terminal: Mutex<Option<TableExportProgress>>,
    rows_exported: AtomicU64,
}

impl RoutedExportProgress {
    fn take_terminal(&self) -> Option<TableExportProgress> {
        self.terminal.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take()
    }

    fn rows_exported(&self) -> u64 {
        self.rows_exported.load(Ordering::SeqCst)
    }
}

fn route_core_progress(
    progress: TableExportProgress,
    routed: &RoutedExportProgress,
    emit: impl FnOnce(TableExportProgress),
) {
    routed.rows_exported.store(progress.rows_exported, Ordering::SeqCst);
    match progress.status {
        ExportStatus::Done => {
            let mut terminal = routed.terminal.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if !terminal.as_ref().is_some_and(|progress| matches!(progress.status, ExportStatus::Cancelled)) {
                *terminal = Some(progress);
            }
        }
        ExportStatus::Cancelled => {
            *routed.terminal.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(progress);
        }
        _ => emit(progress),
    }
}

fn export_error_progress(export_id: &str, rows_exported: u64, error: String) -> TableExportProgress {
    TableExportProgress {
        export_id: export_id.to_string(),
        table_name: String::new(),
        rows_exported,
        total_rows: None,
        status: ExportStatus::Error,
        error_message: Some(error),
    }
}

fn finalize_staged_export(
    target: StagedExportTarget,
    export_id: &str,
    result: Result<(), String>,
    terminal: Option<TableExportProgress>,
    cancellation_requested: bool,
    rows_exported: u64,
    emit: impl Fn(TableExportProgress),
) {
    if cancellation_requested
        || terminal.as_ref().is_some_and(|progress| matches!(progress.status, ExportStatus::Cancelled))
    {
        drop(target);
        let cancelled =
            terminal.filter(|progress| matches!(progress.status, ExportStatus::Cancelled)).unwrap_or_else(|| {
                TableExportProgress {
                    export_id: export_id.to_string(),
                    table_name: String::new(),
                    rows_exported,
                    total_rows: None,
                    status: ExportStatus::Cancelled,
                    error_message: Some("Export cancelled".to_string()),
                }
            });
        emit(cancelled);
        return;
    }

    if let Err(error) = result {
        drop(target);
        emit(export_error_progress(export_id, rows_exported, error));
        return;
    }

    let Some(done) = terminal.filter(|progress| matches!(progress.status, ExportStatus::Done)) else {
        drop(target);
        emit(export_error_progress(
            export_id,
            rows_exported,
            "Export finished without a completion status".to_string(),
        ));
        return;
    };

    match target.commit() {
        Ok(()) => emit(done),
        Err(error) => emit(export_error_progress(export_id, rows_exported, error)),
    }
}

/// `start_query_result_export`: re-runs the statement and streams it to a staged file that
/// replaces `request.file_path` only on success (a failed or cancelled export leaves the old file
/// and no partial one). Returns at once; `Err` only when the staging file cannot be created.
pub fn start_query_result_export(
    state: Arc<AppState>,
    mut request: QueryResultExportRequest,
    progress: impl Fn(TableExportProgress) + Send + Sync + 'static,
) -> Result<(), String> {
    let progress = Arc::new(progress);
    let export_id = request.export_id.clone();
    let target = StagedExportTarget::new(&request.file_path)?;
    request.file_path = target.path_string()?;

    // Exports interleave async fetches with synchronous row formatting and
    // buffered disk writes; run them off the async workers (see spawn_export_task).
    dbx_core::export_runtime::spawn_export_task(async move {
        let execution_id = request.execution_id.clone().filter(|id| !id.trim().is_empty());
        let registered_query = execution_id.as_ref().map(|id| {
            state.running_queries.register_task(
                id.clone(),
                RunningTaskMetadata::query(
                    request.connection_id.clone(),
                    request.database.clone(),
                    request.client_session_id.clone(),
                ),
            )
        });
        let cancel_token = registered_query.as_ref().map(|query| query.token());
        let routed_progress = Arc::new(RoutedExportProgress::default());
        let routed_progress_handler = routed_progress.clone();
        let progress_core = progress.clone();
        let result = dbx_core::query_result_export::export_query_result_core(
            &state,
            &request,
            cancel_token.clone(),
            move |event| {
                route_core_progress(event, &routed_progress_handler, |event| progress_core(event));
            },
        )
        .await;
        drop(registered_query);
        let terminal = routed_progress.take_terminal();
        let cancellation_requested =
            terminal.as_ref().is_some_and(|progress| matches!(progress.status, ExportStatus::Cancelled))
                || cancel_token.as_ref().is_some_and(|token| token.is_cancelled())
                || dbx_core::database_export::is_export_cancelled(&export_id).await;
        finalize_staged_export(
            target,
            &export_id,
            result,
            terminal,
            cancellation_requested,
            routed_progress.rows_exported(),
            |event| progress(event),
        );

        dbx_core::database_export::clear_export_cancelled(&export_id).await;
    });

    Ok(())
}

/// `cancel_query_result_export`.
pub async fn cancel_query_result_export(state: &AppState, export_id: &str, execution_id: Option<&str>) {
    dbx_core::database_export::set_export_cancelled(export_id).await;
    if let Some(execution_id) = execution_id.filter(|id| !id.trim().is_empty()) {
        state.running_queries.cancel(execution_id);
    }
}

// ---------------------------------------------------------------- local rows: CSV

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultCsvExportRequest {
    pub file_path: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    #[serde(default)]
    pub csv_quote_mode: CsvQuoteMode,
}

/// The CSV bytes of the request: a UTF-8 BOM, then the formatted result.
pub fn query_result_csv_content(request: &QueryResultCsvExportRequest) -> String {
    let csv = format_query_result_csv_with_quote_mode(&request.columns, &request.rows, request.csv_quote_mode);
    format!("\u{FEFF}{csv}")
}

/// `export_query_result_csv`.
pub async fn export_query_result_csv(request: QueryResultCsvExportRequest) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        std::fs::write(&request.file_path, query_result_csv_content(&request)).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

/// `export_table_data_csv`.
pub async fn export_table_data_csv(state: &AppState, request: TableCsvExportOptions) -> Result<u64, String> {
    export_table_data_csv_core(state, request).await
}

// ---------------------------------------------------------------- local rows: JSON / Markdown

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultTextExportRequest {
    pub file_path: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

impl QueryResultTextExportRequest {
    fn into_data(self) -> QueryResultTextExportData {
        QueryResultTextExportData { columns: self.columns, rows: self.rows }
    }
}

pub fn write_query_result_json(request: QueryResultTextExportRequest) -> Result<(), String> {
    let file_path = request.file_path.clone();
    let content = format_json(&request.into_data())?;
    std::fs::write(file_path, content).map_err(|err| err.to_string())
}

/// `export_query_result_json` (no BOM).
pub async fn export_query_result_json(request: QueryResultTextExportRequest) -> Result<(), String> {
    tokio::task::spawn_blocking(move || write_query_result_json(request)).await.map_err(|err| err.to_string())?
}

/// `export_query_result_markdown` (UTF-8 BOM).
pub async fn export_query_result_markdown(request: QueryResultTextExportRequest) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let file_path = request.file_path.clone();
        let content = format_markdown(&request.into_data());
        std::fs::write(file_path, format!("\u{FEFF}{content}")).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

// ---------------------------------------------------------------- local rows: XLSX

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultXlsxExportRequest {
    pub file_path: String,
    pub sheet_name: Option<String>,
    pub columns: Vec<String>,
    #[serde(default)]
    pub column_types: Vec<String>,
    #[serde(default)]
    pub column_comments: Vec<Option<String>>,
    pub rows: Vec<Vec<Value>>,
    #[serde(default)]
    pub numeric_column_right_align: bool,
    #[serde(default)]
    pub auto_filter: Option<bool>,
    /// Global export date/time pattern (Day.js syntax). Drives the workbook's
    /// `numFmt`, so a pattern carrying `SSS` keeps milliseconds visible instead
    /// of falling back to the `yyyy-mm-dd hh:mm:ss` default.
    #[serde(default)]
    pub date_time_format: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResultsXlsxExportRequest {
    pub file_path: String,
    pub worksheets: Vec<XlsxWorksheetData>,
    #[serde(default)]
    pub auto_filter: Option<bool>,
    #[serde(default)]
    pub date_time_format: Option<String>,
}

/// `export_query_result_xlsx`.
pub async fn export_query_result_xlsx(request: QueryResultXlsxExportRequest) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let mut data = XlsxWorksheetData {
            sheet_name: request.sheet_name,
            columns: request.columns,
            column_types: request.column_types,
            column_comments: request.column_comments,
            rows: request.rows,
            numeric_column_right_align: request.numeric_column_right_align,
        };
        // Ensure consistency: if the feature is disabled, clear the flag.
        if !data.numeric_column_right_align {
            data.numeric_column_right_align = false;
        }
        let workbook = build_xlsx_workbook_with_auto_filter(
            &data,
            request.auto_filter.unwrap_or(true),
            request.date_time_format.as_deref(),
        )?;
        std::fs::write(&request.file_path, workbook).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

/// `export_query_results_xlsx`.
pub async fn export_query_results_xlsx(request: QueryResultsXlsxExportRequest) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let workbook = build_xlsx_workbook_multi_with_auto_filter(
            &request.worksheets,
            request.auto_filter.unwrap_or(true),
            request.date_time_format.as_deref(),
        )?;
        std::fs::write(&request.file_path, workbook).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::json;

    use super::*;

    static NEXT_TEST_DIR: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "dbx-app-export-{}-{}",
                std::process::id(),
                NEXT_TEST_DIR.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::create_dir_all(&path).expect("create test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn terminal_progress(status: ExportStatus, rows_exported: u64) -> TableExportProgress {
        TableExportProgress {
            export_id: "export-1".to_string(),
            table_name: String::new(),
            rows_exported,
            total_rows: Some(rows_exported),
            status,
            error_message: None,
        }
    }

    #[tokio::test]
    async fn removes_export_file_after_cancellation_or_error_and_keeps_a_success() {
        let dir = TestDir::new();
        for (name, failed, cancelled, kept) in
            [("cancelled", false, true, false), ("failed", true, false, false), ("done", false, false, true)]
        {
            let path = dir.path().join(name);
            std::fs::write(&path, b"partial export").unwrap();
            remove_incomplete_export(path.to_str().unwrap(), failed, cancelled).await;
            assert_eq!(path.exists(), kept, "{name}");
        }
    }

    #[test]
    fn writes_json_without_utf8_bom() {
        let dir = TestDir::new();
        let path = dir.path().join("out.json");
        write_query_result_json(QueryResultTextExportRequest {
            file_path: path.to_string_lossy().into_owned(),
            columns: vec!["id".to_string(), "name".to_string()],
            rows: vec![vec![json!(1), json!("Ada")]],
        })
        .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.starts_with(b"\xEF\xBB\xBF"));
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!([{ "id": 1, "name": "Ada" }]));
    }

    /// `tauri_body_moved_unchanged`: the former `export_query_result_csv` body was
    /// `format_query_result_csv_with_quote_mode` behind a U+FEFF; the module's output is the same.
    #[test]
    fn csv_has_bom_like_tauri_and_equals_the_former_body() {
        let request = QueryResultCsvExportRequest {
            file_path: String::new(),
            columns: vec!["id".to_string(), "note".to_string()],
            rows: vec![vec![json!(1), json!("a,\"b\"")], vec![json!(2), Value::Null]],
            csv_quote_mode: CsvQuoteMode::default(),
        };
        let former = format!(
            "\u{FEFF}{}",
            format_query_result_csv_with_quote_mode(&request.columns, &request.rows, request.csv_quote_mode)
        );
        let content = query_result_csv_content(&request);
        assert_eq!(content, former);
        assert!(content.as_bytes().starts_with(b"\xEF\xBB\xBF"));
    }

    #[test]
    fn route_core_progress_buffers_terminal_status_until_finalization() {
        let routed = RoutedExportProgress::default();
        let emitted = Mutex::new(Vec::new());
        route_core_progress(terminal_progress(ExportStatus::Done, 42), &routed, |progress| {
            emitted.lock().expect("emitted lock").push(progress);
        });
        assert!(emitted.lock().expect("emitted lock").is_empty());
        assert_eq!(routed.rows_exported(), 42);
        assert!(matches!(routed.take_terminal(), Some(TableExportProgress { status: ExportStatus::Done, .. })));
    }

    #[test]
    fn native_stream_cancellation_emits_one_cancelled_terminal() {
        let dir = TestDir::new();
        let destination = dir.path().join("result.csv");
        std::fs::write(&destination, "original").expect("write destination");
        let target = StagedExportTarget::new(destination.to_str().expect("destination path")).expect("target");
        std::fs::write(target.path(), "partial").expect("write partial export");
        let routed = RoutedExportProgress::default();
        let emitted = Mutex::new(Vec::new());
        route_core_progress(terminal_progress(ExportStatus::Cancelled, 7), &routed, |progress| {
            emitted.lock().expect("emitted lock").push(progress);
        });
        route_core_progress(terminal_progress(ExportStatus::Done, 7), &routed, |progress| {
            emitted.lock().expect("emitted lock").push(progress);
        });
        finalize_staged_export(
            target,
            "export-1",
            Err("native stream cancelled".to_string()),
            routed.take_terminal(),
            true,
            routed.rows_exported(),
            |progress| emitted.lock().expect("emitted lock").push(progress),
        );
        assert!(matches!(
            emitted.lock().expect("emitted lock").as_slice(),
            [TableExportProgress { status: ExportStatus::Cancelled, .. }]
        ));
        assert_eq!(std::fs::read_to_string(destination).expect("read destination"), "original");
    }

    #[test]
    fn export_failure_preserves_existing_destination_and_emits_one_error() {
        let dir = TestDir::new();
        let destination = dir.path().join("result.csv");
        std::fs::write(&destination, "original").expect("write destination");
        let target = StagedExportTarget::new(destination.to_str().expect("destination path")).expect("target");
        std::fs::write(target.path(), "partial").expect("write partial export");
        let emitted = Mutex::new(Vec::new());
        finalize_staged_export(target, "export-1", Err("write failed".to_string()), None, false, 3, |progress| {
            emitted.lock().expect("emitted lock").push(progress);
        });
        assert!(matches!(
            emitted.lock().expect("emitted lock").as_slice(),
            [TableExportProgress { status: ExportStatus::Error, .. }]
        ));
        assert_eq!(std::fs::read_to_string(destination).expect("read destination"), "original");
    }

    #[test]
    fn replace_failure_preserves_existing_destination_and_suppresses_done() {
        let dir = TestDir::new();
        let destination = dir.path().join("result.csv");
        std::fs::write(&destination, "original").expect("write destination");
        let target = StagedExportTarget::new(destination.to_str().expect("destination path")).expect("target");
        std::fs::write(target.path(), "replacement").expect("write replacement");
        std::fs::remove_file(target.path()).expect("remove staged path");
        let emitted = Mutex::new(Vec::new());
        finalize_staged_export(
            target,
            "export-1",
            Ok(()),
            Some(terminal_progress(ExportStatus::Done, 4)),
            false,
            4,
            |progress| emitted.lock().expect("emitted lock").push(progress),
        );
        assert!(matches!(
            emitted.lock().expect("emitted lock").as_slice(),
            [TableExportProgress { status: ExportStatus::Error, .. }]
        ));
        assert_eq!(std::fs::read_to_string(destination).expect("read destination"), "original");
    }
}
