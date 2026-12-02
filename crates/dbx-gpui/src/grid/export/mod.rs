//! The grid's Export menu (`DataGridExportMenu.vue`, the context submenu `exportSubmenu`,
//! `DG:11253-11295`) and the export itself (`composables/useDataGridExport.ts`, "UX").
//!
//! One click runs: the question dialogs (SQL INSERT mode, XLSX options), the native save panel
//! (`App::prompt_for_new_path`, the `NSSavePanel` Vue's `save()` opens), then the write:
//!
//! - [`ExportPath::TableFull`] / [`ExportPath::QueryResultFull`]: `dbx_app::export::start_*`
//!   streams on the runtime (the same code the Tauri commands run). Progress reaches the UI
//!   through a channel into [`progress::ExportProgressDialog`]; Cancel calls the matching
//!   `cancel_*`, and a cancelled or failed export leaves no partial file (`remove_incomplete_export`
//!   for tables, the staged file for query results).
//! - [`ExportPath::LocalRows`]: the grid's own rows (selected rows, the page on screen, a complete
//!   result) are encoded on the runtime's blocking pool from the shared `Arc<CompactResult>`; the
//!   foreground thread never formats or writes.
//!
//! - [`ExportPath::FullResult`]: a [`FullResultSource`] fetches every row on the runtime behind the progress dialog
//!   alone (no tracker row, no Minimize, Cancel disabled), then the save panel opens and the local path writes.
//!
//! Nothing here reads connection secrets: requests carry ids, names and SQL only.

pub mod dialogs;
pub mod plan;
pub mod progress;
#[cfg(test)]
mod tracker_tests;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use crate::workspace::metrics::ds;
use dbx_app::export::{
    ExportStatus, QueryResultCsvExportRequest, QueryResultExportRequest, QueryResultTextExportRequest,
    QueryResultXlsxExportRequest, QueryResultsXlsxExportRequest, TableExportProgress, TableExportRequest,
};
use dbx_core::csv_export::CsvQuoteMode;
use dbx_core::database_export::{BuildExportInsertStatementsOptions, BuildExportSqlInsertOptions};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::xlsx_export::XlsxWorksheetData;
use futures::channel::mpsc;
use futures::future::BoxFuture;
use futures::StreamExt as _;
use gpui_kit::{prelude::*, App, Context, Entity, FocusHandle, Subscription, Window};
use serde_json::Value;

use self::dialogs::{
    build_xlsx_header_overrides, SqlExportOptions, SqlInsertEvent, SqlInsertModeDialog, XlsxExportOptions,
    XlsxHeaderDialog, XlsxHeaderEvent, SQL_INSERT_DIALOG_WIDTH, XLSX_DIALOG_WIDTH,
};
use self::plan::{
    allows_sql_split, export_path_with, file_filter, plan_file_name, with_extension, with_full_result, ExportFacts,
    ExportFormat, ExportItem, ExportPath, ExportScope, NameFacts,
};
use self::progress::{
    translated_error, ExportProgressDialog, ExportProgressEvent, ExportProgressState, EXPORT_PROGRESS_WIDTH,
};
use super::compact::CompactResult;
use super::data_grid::{DataGrid, GridContext};
use crate::connection_dialog::overlay;
use crate::i18n::{t, t_args};
use crate::query::executor::scrub_secrets;
use crate::services::{self, Services};
use crate::settings::editor::EditorSettingsView;
use crate::tasks;
use crate::workspace::title_bar::Toast;

/// `toast(t("grid.exported"))`.
const EXPORTED_TOAST: Duration = Duration::from_millis(2_000);
/// `toast(t("grid.exportFailed", ...), 5000)`.
const EXPORT_FAILED_TOAST: Duration = Duration::from_millis(5_000);

// ---------------------------------------------------------------- what a tab tells the export

/// `tableMeta` as the export reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportTable {
    pub schema: Option<String>,
    pub name: String,
    pub primary_keys: Vec<String>,
}

/// What `queryResultExportRequest` (`ContentArea.vue:1933`, `queryStore.ts:7888`) rebuilds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportQuery {
    /// `queryResultExecutionSql(tab)`: the statement as the user wrote it.
    pub statement: String,
    /// `queryResultBaseSql(tab)`.
    pub base_sql: String,
    /// The statements that must run first on the same session (`setupSql`).
    pub setup_sql: Vec<String>,
    /// `tabClientSessionId(tab, "export")`, the prefix of the export's own session.
    pub session_prefix: String,
}

/// One worksheet of "Export All Results".
#[derive(Clone)]
pub struct ExportSheet {
    pub name: String,
    pub result: Arc<CompactResult>,
    pub sql: String,
}

/// The cancel token a [`FullResultSource`] checks between pages. Vue gives the full fetch no cancel handler
/// (`exportCancelHandler` stays null), so the grid hands the source a token nothing sets.
pub type ExportCancel = Arc<AtomicBool>;

/// `onProgress({ rowsExported, totalRows })`.
pub type FullResultProgress = Arc<dyn Fn(u64, Option<u64>) + Send + Sync>;

/// What a full-result fetch returns: the source rows (never the grid's marker-encoded ones,
/// `UX:395-400`) and, for MongoDB, the extended-JSON documents the JSON export reads (`UX:354-362`).
pub struct FullResult {
    pub result: Arc<CompactResult>,
    pub documents: Option<Arc<Vec<Value>>>,
}

/// `fullExportResult` (`UX:115`): the owner fetches every row of the export. Runs on the runtime;
/// the future is never dropped, a cancel only sets `cancel`. `Ok(None)` is "no full result" (Vue's
/// `undefined`: the export falls back to the rows on screen) or a cancel.
pub trait FullResultSource: Send + Sync {
    fn fetch(
        &self,
        settings: ExportSettings,
        progress: FullResultProgress,
        cancel: ExportCancel,
    ) -> BoxFuture<'static, Result<Option<FullResult>, String>>;
}

/// The `DataGrid` props the export reads (`connectionId`, `database`, `tableMeta`, `sql`,
/// `exportFileBaseName`, `queryResultExportRequest`, `hasCompleteLocalResult`, `allExportResults`).
#[derive(Clone, Default)]
pub struct ExportSetup {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub db_type: Option<DatabaseType>,
    pub identifier_quote: Option<String>,
    /// `usesAgentCursorForQuery(conn.db_type, conn.driver_profile)` of a streamed query export
    /// (`queryStore.ts:7903`), from the owner's connection: see [`uses_agent_cursor_for_query`].
    pub use_agent_cursor: bool,
    /// `exportFileBaseName`: the tab title or the result label.
    pub file_base_name: Option<String>,
    pub table: Option<ExportTable>,
    /// `Some` when the tab can rebuild the statement (results only).
    pub query: Option<ExportQuery>,
    /// `hasCompleteLocalResult`.
    pub complete_local: bool,
    /// `resultTotalRowCount`.
    pub total_rows: Option<u64>,
    /// `result.sourceLabel` (`currentResultLabel`): the XLSX sheet name.
    pub result_label: Option<String>,
    pub all_results: Vec<ExportSheet>,
    /// `fullExportResult`: `None` for every grid but a MongoDB collection's.
    pub full_result: Option<Arc<dyn FullResultSource>>,
}

impl ExportSetup {
    fn facts(&self) -> ExportFacts {
        ExportFacts {
            catalog: self.catalog.as_deref().is_some_and(|c| !c.is_empty()),
            has_query_request: self.query.is_some(),
            mongodb: self.db_type == Some(DatabaseType::MongoDb),
        }
    }
}

/// The editor settings an export reads.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportSettings {
    pub csv_quote_mode: CsvQuoteMode,
    pub batch_size: usize,
    pub row_limit: Option<usize>,
    pub date_time_format: Option<String>,
    pub numeric_right_align: bool,
    pub keyset_optimization: bool,
    pub timeout_secs: Option<u64>,
}

impl ExportSettings {
    /// `editorSettings` with Vue's defaults (`exportBatchSize` 2000, `csvQuoteMode` "all").
    pub fn from_view(view: &EditorSettingsView) -> Self {
        let number = |key: &str| view.get(key).and_then(Value::as_u64);
        let flag = |key: &str, default: bool| view.get(key).and_then(Value::as_bool).unwrap_or(default);
        let row_limit_enabled = flag("exportRowLimitEnabled", false);
        Self {
            csv_quote_mode: match view.get("csvQuoteMode").and_then(Value::as_str) {
                Some("necessary") => CsvQuoteMode::Necessary,
                _ => CsvQuoteMode::All,
            },
            batch_size: number("exportBatchSize").filter(|size| *size > 0).unwrap_or(2000) as usize,
            row_limit: row_limit_enabled.then(|| number("exportRowLimit").unwrap_or(100_000) as usize),
            date_time_format: view
                .get("globalDateTimeExportFormat")
                .and_then(Value::as_str)
                .filter(|pattern| !pattern.trim().is_empty())
                .map(str::to_owned),
            numeric_right_align: flag("numericColumnRightAlign", true),
            keyset_optimization: flag("queryExportKeysetOptimizationEnabled", true),
            timeout_secs: number("globalQueryTimeoutSecs").filter(|secs| *secs > 0),
        }
    }

    pub(crate) fn current(cx: &App) -> Self {
        match cx.try_global::<EditorSettingsView>() {
            Some(view) => Self::from_view(view),
            None => Self::from_view(&EditorSettingsView::defaults()),
        }
    }
}

// ---------------------------------------------------------------- requests (pure)

/// Everything one export resolved before it writes.
#[derive(Clone)]
pub struct ExportRun {
    pub item: ExportItem,
    pub context: GridContext,
    pub path: ExportPath,
    pub setup: Option<Arc<ExportSetup>>,
    pub result: Arc<CompactResult>,
    /// Result columns shown, in display order (`columns.value`).
    pub columns: Vec<usize>,
    /// Source rows to write for a local export, in display order. `None` = every source row.
    pub rows: Option<Vec<u32>>,
    pub sql: String,
    pub where_input: Option<String>,
    pub order_by: Option<String>,
    /// `resolvedColumnComment` per result column.
    pub comments: Vec<Option<String>>,
    pub settings: ExportSettings,
    /// `mongoCollectionGrid`: cells leave through `grid_external_value` (`DG:7419`).
    pub mongo: bool,
}

/// The options the dialogs gave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportOptions {
    pub sql: SqlExportOptions,
    pub xlsx: XlsxExportOptions,
}

fn visible_names(run: &ExportRun) -> Vec<String> {
    run.columns.iter().map(|col| run.result.columns[*col].clone()).collect()
}

fn visible_types(run: &ExportRun) -> Vec<String> {
    run.columns.iter().map(|col| run.result.column_types.get(*col).cloned().unwrap_or_default()).collect()
}

fn visible_comments(run: &ExportRun) -> Vec<Option<String>> {
    run.columns.iter().map(|col| run.comments.get(*col).cloned().flatten()).collect()
}

/// The `startTableExport` request (`UX:1217-1241`).
pub fn table_export_request(
    run: &ExportRun,
    options: &ExportOptions,
    export_id: &str,
    file_path: &str,
) -> Option<TableExportRequest> {
    let setup = run.setup.as_ref()?;
    let table = setup.table.as_ref()?;
    let format = run.item.format;
    let split = format == ExportFormat::Sql && options.sql.split_max_mb.is_some();
    let _ = split;
    Some(TableExportRequest {
        export_id: export_id.to_string(),
        connection_id: setup.connection_id.clone(),
        database: setup.database.clone(),
        schema: table.schema.clone(),
        identifier_quote: setup.identifier_quote.clone(),
        table_name: table.name.clone(),
        file_path: file_path.to_string(),
        format: format.core_name().to_string(),
        insert_mode: if format == ExportFormat::Sql { options.sql.insert_mode.core() } else { Default::default() },
        csv_quote_mode: run.settings.csv_quote_mode,
        columns: Some(visible_names(run)),
        column_types: Some(visible_types(run).into_iter().map(|ty| Some(ty).filter(|ty| !ty.is_empty())).collect()),
        primary_keys: Some(table.primary_keys.clone()),
        where_input: run.where_input.clone().filter(|text| !text.trim().is_empty()),
        order_by: run.order_by.clone().filter(|text| !text.trim().is_empty()),
        skip_count: false,
        batch_size: Some(run.settings.batch_size),
        row_limit: run.settings.row_limit,
        date_time_format: run.settings.date_time_format.clone(),
        numeric_column_right_align: run.settings.numeric_right_align,
        column_comments: (format == ExportFormat::Xlsx)
            .then(|| build_xlsx_header_overrides(&visible_names(run), &visible_comments(run), options.xlsx.header_mode))
            .flatten(),
        auto_filter: (format == ExportFormat::Xlsx).then_some(options.xlsx.auto_filter),
        split_max_mb: if format == ExportFormat::Sql { options.sql.split_max_mb } else { None },
    })
}

/// `usesAgentCursorForQuery(dbType, driverProfile)` (`databaseDriverManifest.ts:156-160`), called
/// with the connection's own `db_type` (not the effective one): SQL Server's legacy profile, or
/// an agent / external runtime.
pub fn uses_agent_cursor_for_query(db_type: Option<&DatabaseType>, driver_profile: Option<&str>) -> bool {
    use dbx_core::database_manifest::{entry, DatabaseRuntimeMode};
    if db_type == Some(&DatabaseType::SqlServer)
        && driver_profile.is_some_and(|profile| profile.trim().eq_ignore_ascii_case("sqlserver-legacy"))
    {
        return true;
    }
    db_type
        .and_then(entry)
        .is_some_and(|entry| matches!(entry.runtime_mode, DatabaseRuntimeMode::Agent | DatabaseRuntimeMode::External))
}

/// The `startQueryResultExport` request (`queryStore.buildQueryResultExportRequest` plus the
/// settings `UX:1302-1311` adds).
pub fn query_export_request(
    run: &ExportRun,
    options: &ExportOptions,
    export_id: &str,
    execution_id: &str,
    file_path: &str,
) -> Option<QueryResultExportRequest> {
    let setup = run.setup.as_ref()?;
    let query = setup.query.as_ref()?;
    if query.statement.trim().is_empty() {
        return None;
    }
    let format = run.item.format;
    let row_limit = run.settings.row_limit;
    let all_types: Vec<Option<String>> =
        run.result.column_types.iter().map(|ty| Some(ty.clone()).filter(|ty| !ty.is_empty())).collect();
    Some(QueryResultExportRequest {
        export_id: export_id.to_string(),
        connection_id: setup.connection_id.clone(),
        database: setup.database.clone(),
        schema: setup.schema.clone(),
        catalog: setup.catalog.clone(),
        sql: query.statement.clone(),
        query_base_sql: query.base_sql.clone(),
        setup_sql: query.setup_sql.clone(),
        database_type: setup.db_type?,
        use_agent_cursor: setup.use_agent_cursor,
        file_path: file_path.to_string(),
        format: format.core_name().to_string(),
        insert_mode: if format == ExportFormat::Sql { options.sql.insert_mode.core() } else { Default::default() },
        csv_quote_mode: run.settings.csv_quote_mode,
        include_sql_sheet: format == ExportFormat::Xlsx && run.item.with_sql,
        page_size: run.settings.batch_size,
        row_limit,
        total_rows: setup.total_rows.map(|total| row_limit.map_or(total, |limit| total.min(limit as u64))),
        timeout_secs: run.settings.timeout_secs,
        keyset_optimization_enabled: run.settings.keyset_optimization,
        client_session_id: Some(format!("{}:{export_id}", query.session_prefix)),
        execution_id: Some(execution_id.to_string()),
        date_time_format: run.settings.date_time_format.clone(),
        export_table_name: (format == ExportFormat::Sql)
            .then(|| setup.table.as_ref().map(|table| table.name.clone()))
            .flatten(),
        export_column_types: (format == ExportFormat::Sql).then_some(all_types),
        numeric_column_right_align: run.settings.numeric_right_align,
        column_comments: (format == ExportFormat::Xlsx)
            .then(|| build_xlsx_header_overrides(&run.result.columns, &run.comments, options.xlsx.header_mode))
            .flatten(),
        auto_filter: (format == ExportFormat::Xlsx).then_some(options.xlsx.auto_filter),
        identifier_quote: setup.identifier_quote.clone(),
    })
}

// ---------------------------------------------------------------- local rows (blocking pool)

/// `formatTsv` (`lib/export/exportFormats.ts:18-29`).
pub fn format_tsv(columns: &[String], rows: &[Vec<Value>]) -> String {
    fn escape(value: &Value) -> String {
        let text = match value {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        if text.contains(['\t', '\n', '\r', '"']) {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text
        }
    }
    let header = columns.iter().map(|c| escape(&Value::String(c.clone()))).collect::<Vec<_>>().join("\t");
    let body =
        rows.iter().map(|row| row.iter().map(escape).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n");
    format!("{header}\n{body}")
}

/// Cells of `run`'s rows and columns as owned values, formatted with the global export pattern
/// when `format_date_time` (and `force_csv_text` for CSV, `forceCsvTextForTemporalColumns`).
/// Only the rows being written are expanded.
pub fn collect_rows(run: &ExportRun, format_date_time: bool, force_csv_text: bool) -> Vec<Vec<Value>> {
    let types = visible_types(run);
    let pattern = if format_date_time { run.settings.date_time_format.as_deref() } else { None };
    let sources: Box<dyn Iterator<Item = usize> + '_> = match &run.rows {
        Some(rows) => Box::new(rows.iter().map(|row| *row as usize)),
        None => Box::new(0..run.result.rows.len()),
    };
    sources
        .map(|source| {
            let row: Vec<Value> = run
                .columns
                .iter()
                .map(|col| run.result.rows.cell(source, *col).map_or(Value::Null, |cell| cell.to_value()))
                .map(|value| if run.mongo { crate::document::values::grid_external_value(&value) } else { value })
                .collect();
            dbx_core::temporal_format::format_temporal_export_row_with_string_types_for_csv_cow(
                &row,
                &types,
                pattern,
                force_csv_text,
            )
            .into_owned()
        })
        .collect()
}

/// `buildXlsxSqlWorksheet` for one statement: a `SQL` sheet, the text cut at Excel's cell limit.
pub fn sql_worksheet(sql: &str) -> Option<XlsxWorksheetData> {
    const LIMIT: usize = 32_767;
    if sql.trim().is_empty() {
        return None;
    }
    let units: Vec<u16> = sql.encode_utf16().collect();
    let mut rows = Vec::new();
    let mut start = 0;
    while start < units.len() {
        let mut end = (start + LIMIT).min(units.len());
        if end < units.len() && (0xd800..=0xdbff).contains(&units[end - 1]) && (0xdc00..=0xdfff).contains(&units[end]) {
            end -= 1;
        }
        rows.push(vec![Value::String(String::from_utf16_lossy(&units[start..end]))]);
        start = end;
    }
    Some(XlsxWorksheetData {
        sheet_name: Some("SQL".to_string()),
        columns: vec!["SQL".to_string()],
        column_types: Vec::new(),
        column_comments: Vec::new(),
        rows,
        numeric_column_right_align: false,
    })
}

/// Writes `run` from the grid's own rows. Runs on the runtime; the encoding runs on its blocking
/// pool (`spawn_blocking`), the write goes through the `dbx_app::export` commands.
pub async fn write_local(run: ExportRun, options: ExportOptions, file_path: String) -> Result<(), String> {
    use ExportFormat::*;
    let item = run.item;
    let names = visible_names(&run);
    let types = visible_types(&run);
    match item.format {
        Csv => {
            let job = run.clone();
            let rows = blocking(move || collect_rows(&job, true, true)).await?;
            dbx_app::export::export_query_result_csv(QueryResultCsvExportRequest {
                file_path,
                columns: names,
                rows,
                csv_quote_mode: run.settings.csv_quote_mode,
            })
            .await
        }
        // `resultToExport(.., preserveMongoExtendedJson = true)` skips the date pattern for JSON.
        Json => {
            let job = run.clone();
            let rows = blocking(move || collect_rows(&job, false, false)).await?;
            dbx_app::export::export_query_result_json(QueryResultTextExportRequest { file_path, columns: names, rows })
                .await
        }
        Markdown => {
            let job = run.clone();
            let rows = blocking(move || collect_rows(&job, true, false)).await?;
            dbx_app::export::export_query_result_markdown(QueryResultTextExportRequest {
                file_path,
                columns: names,
                rows,
            })
            .await
        }
        Txt => {
            let job = run.clone();
            blocking(move || {
                let rows = collect_rows(&job, true, false);
                std::fs::write(&file_path, format_tsv(&visible_names(&job), &rows)).map_err(|error| error.to_string())
            })
            .await?
        }
        Sql => {
            let job = run.clone();
            blocking(move || {
                let rows = collect_rows(&job, false, false);
                let setup = job.setup.as_deref();
                let table = setup.and_then(|setup| setup.table.as_ref());
                let content = dbx_core::database_export::build_export_sql_insert(BuildExportSqlInsertOptions {
                    insert: BuildExportInsertStatementsOptions {
                        database_type: setup.and_then(|setup| setup.db_type),
                        identifier_quote: setup.and_then(|setup| setup.identifier_quote.clone()),
                        schema: table.and_then(|table| table.schema.clone()),
                        table_name: Some(
                            table
                                .map(|table| table.name.clone())
                                .filter(|name| !name.is_empty())
                                .unwrap_or_else(|| "table_name".to_string()),
                        ),
                        qualified_table_name: None,
                        columns: visible_names(&job),
                        column_types: visible_types(&job)
                            .into_iter()
                            .map(|ty| Some(ty).filter(|ty| !ty.is_empty()))
                            .collect(),
                        column_extras: Vec::new(),
                        spatial_columns: Vec::new(),
                        spatial_values: Vec::new(),
                        rows,
                        batch_size: (options.sql.insert_mode == dialogs::SqlInsertMode::Single).then_some(1),
                    },
                })?;
                std::fs::write(&file_path, content).map_err(|error| error.to_string())
            })
            .await?
        }
        Xlsx if item.scope == ExportScope::AllResults => {
            let job = run.clone();
            let worksheets = blocking(move || all_results_worksheets(&job, &options)).await??;
            dbx_app::export::export_query_results_xlsx(QueryResultsXlsxExportRequest {
                file_path,
                worksheets,
                auto_filter: Some(options.xlsx.auto_filter),
                date_time_format: run.settings.date_time_format.clone(),
            })
            .await
        }
        Xlsx => {
            let job = run.clone();
            let rows = blocking(move || collect_rows(&job, true, false)).await?;
            let comments = build_xlsx_header_overrides(&names, &visible_comments(&run), options.xlsx.header_mode);
            // `currentResultLabel || tableMeta.tableName || "Export"` (`UX:448`).
            let sheet_name = run
                .setup
                .as_ref()
                .and_then(|setup| setup.result_label.clone())
                .or_else(|| run.setup.as_ref().and_then(|setup| setup.table.as_ref().map(|table| table.name.clone())))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Export".to_string());
            let sql_sheet = item.with_sql.then(|| sql_worksheet(&run.sql)).flatten();
            match sql_sheet {
                None => {
                    dbx_app::export::export_query_result_xlsx(QueryResultXlsxExportRequest {
                        file_path,
                        sheet_name: Some(sheet_name),
                        columns: names,
                        column_types: types,
                        column_comments: comments.unwrap_or_default(),
                        rows,
                        numeric_column_right_align: run.settings.numeric_right_align,
                        auto_filter: Some(options.xlsx.auto_filter),
                        date_time_format: run.settings.date_time_format.clone(),
                    })
                    .await
                }
                Some(sql_sheet) => {
                    let data = XlsxWorksheetData {
                        sheet_name: Some(sheet_name),
                        columns: names,
                        column_types: types,
                        column_comments: comments.unwrap_or_default(),
                        rows,
                        numeric_column_right_align: run.settings.numeric_right_align,
                    };
                    dbx_app::export::export_query_results_xlsx(QueryResultsXlsxExportRequest {
                        file_path,
                        worksheets: vec![data, sql_sheet],
                        auto_filter: Some(options.xlsx.auto_filter),
                        date_time_format: run.settings.date_time_format.clone(),
                    })
                    .await
                }
            }
        }
    }
}

/// `exportAllResultsXlsxResult` (`UX:1119-1157`): one sheet per result with columns, plus the
/// `SQL` sheet for "With SQL".
fn all_results_worksheets(run: &ExportRun, options: &ExportOptions) -> Result<Vec<XlsxWorksheetData>, String> {
    let setup = run.setup.as_ref().ok_or_else(|| "No result sets to export".to_string())?;
    let pattern = run.settings.date_time_format.as_deref();
    let mut sheets = Vec::new();
    for sheet in setup.all_results.iter().filter(|sheet| !sheet.result.columns.is_empty()) {
        let result = &sheet.result;
        let rows: Vec<Vec<Value>> = (0..result.rows.len())
            .map(|row| {
                let cells: Vec<Value> = (0..result.columns.len())
                    .map(|col| result.rows.cell(row, col).map_or(Value::Null, |cell| cell.to_value()))
                    .collect();
                dbx_core::temporal_format::format_temporal_export_row_with_string_types(
                    &cells,
                    &result.column_types,
                    pattern,
                )
            })
            .collect();
        sheets.push(XlsxWorksheetData {
            sheet_name: Some(sheet.name.clone()),
            columns: result.columns.clone(),
            column_types: result.column_types.clone(),
            column_comments: build_xlsx_header_overrides(&result.columns, &[], options.xlsx.header_mode)
                .unwrap_or_default(),
            rows,
            numeric_column_right_align: run.settings.numeric_right_align,
        });
    }
    if sheets.is_empty() {
        return Err("No result sets to export".to_string());
    }
    if run.item.with_sql {
        let sql = setup.all_results.iter().map(|sheet| sheet.sql.as_str()).filter(|sql| !sql.trim().is_empty());
        let sql: Vec<&str> = sql.collect();
        if let Some(mut sheet) = sql_worksheet(&sql.join("\n\n")) {
            if sql.len() > 1 {
                sheet.columns = vec!["Result".to_string(), "SQL".to_string()];
                sheet.rows = setup
                    .all_results
                    .iter()
                    .enumerate()
                    .filter(|(_, sheet)| !sheet.sql.trim().is_empty())
                    .flat_map(|(index, sheet)| {
                        let name =
                            if sheet.name.is_empty() { format!("Result {}", index + 1) } else { sheet.name.clone() };
                        sql_worksheet(&sheet.sql)
                            .map(|w| w.rows)
                            .unwrap_or_default()
                            .into_iter()
                            .map(move |row| vec![Value::String(name.clone()), row[0].clone()])
                    })
                    .collect();
            }
            sheets.push(sheet);
        }
    }
    Ok(sheets)
}

/// The run a fetched full result writes: every row of `full`, every column, no row subset, the
/// source cells as they are (`mongo` off: a real string in the reserved grid prefix must stay,
/// `UX:395-400`). The JSON export reads the extended-JSON documents instead (`UX:354-362`,
/// `mongoDocumentRowsForJson`).
pub fn full_result_run(base: &ExportRun, full: FullResult) -> ExportRun {
    let FullResult { result, documents } = full;
    let result = match documents {
        Some(documents) if base.item.format == ExportFormat::Json && documents.len() == result.rows.len() => {
            Arc::new(extended_document_rows(&result, &documents))
        }
        _ => result,
    };
    ExportRun {
        path: ExportPath::LocalRows,
        columns: (0..result.columns.len()).collect(),
        result,
        rows: None,
        comments: Vec::new(),
        mongo: false,
        ..base.clone()
    }
}

/// `mongoDocumentRowsForJson`: each row's cells read by column name from its extended document (a
/// missing key is null); a row whose document is not an object stays as it is.
fn extended_document_rows(result: &CompactResult, documents: &[Value]) -> CompactResult {
    let rows: Vec<Vec<Value>> = documents
        .iter()
        .enumerate()
        .map(|(row, document)| match document.as_object() {
            Some(map) => result.columns.iter().map(|column| map.get(column).cloned().unwrap_or(Value::Null)).collect(),
            None => (0..result.columns.len()).map(|col| result.rows.value(row, col).unwrap_or(Value::Null)).collect(),
        })
        .collect();
    CompactResult {
        columns: result.columns.clone(),
        column_types: result.column_types.clone(),
        column_sortables: Vec::new(),
        spatial_columns: Vec::new(),
        spatial_values: Vec::new(),
        rows: super::compact::CompactRows::from_values(rows),
        affected_rows: result.affected_rows,
        execution_time_ms: result.execution_time_ms,
        truncated: result.truncated,
        session_id: None,
        has_more: false,
        elasticsearch_raw_body: None,
        messages: Vec::new(),
    }
}

/// The progress events of one full-result export, keyed by its export id.
#[derive(Clone)]
pub struct FullResultEvents {
    export_id: String,
    table_name: String,
    tx: mpsc::UnboundedSender<TableExportProgress>,
    /// Scrubs error texts of the connection's secrets, reading them only when an error arrives.
    scrub: Option<crate::secrets::LazyScrub>,
}

impl FullResultEvents {
    pub fn new(export_id: String, table_name: String, tx: mpsc::UnboundedSender<TableExportProgress>) -> Self {
        Self { export_id, table_name, tx, scrub: None }
    }

    /// The same events, with an error text scrubbed of the connection's secrets (read on the first error).
    pub(crate) fn scrubbing(mut self, scrub: crate::secrets::LazyScrub) -> Self {
        self.scrub = Some(scrub);
        self
    }

    /// An `Error` event. The text is scrubbed of the connection's secrets first; the vault is read here,
    /// only because a failure arrived.
    async fn fail(&self, rows: u64, total: Option<u64>, error: String) {
        let error = match &self.scrub {
            Some(scrub) => scrub.scrub(&error).await,
            None => error,
        };
        self.send(ExportStatus::Error, rows, total, Some(error));
    }

    fn send(&self, status: ExportStatus, rows: u64, total: Option<u64>, error: Option<String>) {
        let _ = self.tx.unbounded_send(TableExportProgress {
            export_id: self.export_id.clone(),
            table_name: self.table_name.clone(),
            rows_exported: rows,
            total_rows: total,
            status,
            error_message: error.map(|text| scrub_secrets(&text, &[])),
        });
    }
}

/// `progress` with the connection's secrets (`configs`, plus any URL password or secret-named
/// parameter the text carries) removed from its error text: an export error can echo the connection
/// URL, and the dialog, the toast and the tracker row all show it (`Executor::scrub_error`'s rule).
pub(crate) fn scrub_progress(mut progress: TableExportProgress, configs: &[ConnectionConfig]) -> TableExportProgress {
    progress.error_message = progress.error_message.map(|text| scrub_secrets(&text, configs));
    progress
}

/// The fetch half of a full-result export (`exportCsv` and friends with `needsFullExport`, `UX:770-795`): every
/// row of the result on the runtime, with `Running` events, then one `Writing` event. Vue fetches first and asks
/// where to save after, and its fetch has no cancel handler (`exportCancelHandler` stays null), so nothing here can
/// cancel: the token handed to the source is never set. `None` after an `Error` event; otherwise the run to write
/// and its row count.
pub async fn fetch_full_result(
    run: ExportRun,
    source: Arc<dyn FullResultSource>,
    events: FullResultEvents,
) -> Option<(ExportRun, u64)> {
    let progress: FullResultProgress = {
        let events = events.clone();
        Arc::new(move |rows, total| {
            // The count may be an estimate that is too low: the bar never passes 100% (`UX:786-793`).
            let total = total.map(|total| total.max(rows));
            events.send(ExportStatus::Running, rows, total, None);
        })
    };
    let never_cancelled: ExportCancel = Arc::new(AtomicBool::new(false));
    let fetched = source.fetch(run.settings.clone(), progress, never_cancelled).await;
    match fetched {
        Err(error) => {
            events.fail(0, None, error).await;
            None
        }
        Ok(Some(full)) => {
            let written = full.result.rows.len() as u64;
            events.send(ExportStatus::Writing, written, Some(written), None);
            Some((full_result_run(&run, full), written))
        }
        // No full result: the rows on screen (`UX:393`, the code after the `if (result)`).
        Ok(None) => {
            let written = run.rows.as_ref().map_or(run.result.rows.len(), Vec::len) as u64;
            events.send(ExportStatus::Writing, written, Some(written), None);
            Some((ExportRun { path: ExportPath::LocalRows, ..run }, written))
        }
    }
}

/// The write half: the fetched result through the local path, then `Done` or `Error` (`UX:830-845`).
pub async fn write_full_result(
    run: ExportRun,
    written: u64,
    options: ExportOptions,
    file_path: String,
    events: FullResultEvents,
) {
    match write_local(run, options, file_path).await {
        Ok(()) => events.send(ExportStatus::Done, written, Some(written), None),
        Err(error) => events.fail(written, Some(written), error).await,
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|error| error.to_string())
}

// ---------------------------------------------------------------- the grid side

/// The export state of one grid.
#[derive(Default)]
pub struct ExportState {
    setup: Option<Arc<ExportSetup>>,
    /// One export dialog at a time: set from the menu click until the export ends, or until its
    /// progress dialog is minimized (Vue has no guard after Minimize: the next export starts and both
    /// run as tracker rows, Ruling R9).
    busy: bool,
    /// The pre-start dialogs (SQL insert mode, XLSX header) of the export being set up.
    _subscriptions: Vec<Subscription>,
    /// Each started backend export's progress dialog subscription, by export id, so one export
    /// ending never drops another's Cancel / Minimize / Close.
    progress_subscriptions: HashMap<String, Subscription>,
}

impl ExportState {
    pub fn busy(&self) -> bool {
        self.busy
    }
}

/// Vue's literal label of a query-result export (`UX:1316,1330,1342`), not translated there either.
const QUERY_RESULT_LABEL: &str = "Query Result";

/// The tracker row's label: the table for a table export (`UX:1207`), always "Query Result" for a
/// query-result export (`UX:1330`), whatever table the grid shows.
fn tracker_label(table_path: bool, table_name: &str) -> String {
    if table_path {
        table_name.to_string()
    } else {
        QUERY_RESULT_LABEL.to_string()
    }
}

/// The save panel's folder and suggested name (`save({ defaultPath, filters })`, `UX:816`).
fn save_panel_target(run: &ExportRun, options: &ExportOptions) -> (PathBuf, String) {
    let names = NameFacts {
        table_name: run.setup.as_ref().and_then(|s| s.table.as_ref()).map(|t| t.name.as_str()),
        base_name: run.setup.as_ref().and_then(|s| s.file_base_name.as_deref()),
    };
    let split_zip = options.sql.split_max_mb.is_some();
    let mut name = plan_file_name(run.item, run.path, names, &dbx_core::export_runtime::compact_local_timestamp());
    let (_, extension) = file_filter(run.item, run.path, split_zip);
    if extension != run.item.format.extension() {
        name = with_extension(&name, extension);
    }
    (dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default(), name)
}

/// What a started backend export tells [`DataGrid::export_attach`].
struct ExportTracking {
    table_name: String,
    format: String,
    file_path: String,
    export_id: String,
    /// `taskCancelHandlers` / `exportCancelHandler`: cancels this export only.
    cancel: Rc<dyn Fn(&mut App)>,
    /// A failed query-result export toasts; a table export shows its error in the dialog (`UX`).
    toast_on_error: bool,
    /// The message when the run ends without a terminal event.
    stopped_message: String,
}

fn show_prompt<T: gpui_kit::Render>(
    view: &Entity<T>,
    width: f32,
    focus: &FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let shown = overlay::show_prompt(view.clone().into(), ds(width), window, cx);
    if shown {
        focus.focus(window, cx);
    }
    shown
}

impl DataGrid {
    /// An export is in flight (`runExclusiveExport`).
    pub fn export_busy(&self) -> bool {
        self.export.busy()
    }

    /// The props the export reads, set by the grid's owner (a result pane, a table tab).
    pub fn set_export_setup(&mut self, setup: Option<Arc<ExportSetup>>) {
        self.export.setup = setup;
    }

    /// The setup the owner gave, else the table the edit target names (a table data tab).
    pub(crate) fn effective_export_setup(&self) -> Option<Arc<ExportSetup>> {
        if let Some(setup) = &self.export.setup {
            return Some(setup.clone());
        }
        let target = self.edit.target.as_ref()?;
        let meta = &target.table_meta;
        Some(Arc::new(ExportSetup {
            connection_id: target.connection_id.clone(),
            database: target.database.clone(),
            schema: target.schema.clone(),
            catalog: target.catalog.clone().or_else(|| meta.catalog.clone()),
            db_type: target.db_type,
            identifier_quote: target.identifier_quote.clone(),
            use_agent_cursor: false,
            file_base_name: None,
            table: Some(ExportTable {
                schema: meta.schema.clone(),
                name: meta.table_name.clone(),
                primary_keys: meta.primary_keys.clone(),
            }),
            query: None,
            complete_local: false,
            total_rows: None,
            result_label: None,
            all_results: Vec::new(),
            full_result: None,
        }))
    }

    /// The source rows `affectedRowIds()` names (`DG:5438-5448`): the selected rows, else the rows
    /// of a multi-row range, else none. Display order.
    fn export_selected_rows(&self) -> Vec<u32> {
        let selection = self.selection();
        let order = self.row_order();
        let to_source = |display: usize| -> Option<u32> {
            match &order {
                Some(order) => order.get(display).copied(),
                None => u32::try_from(display).ok().filter(|row| (*row as usize) < self.result().rows.len()),
            }
        };
        let displays: Vec<usize> = if selection.has_row_selection() {
            selection.selected_rows().iter().copied().collect()
        } else {
            match selection.range() {
                Some(range) if range.start.row != range.end.row => (range.start.row..=range.end.row).collect(),
                _ => Vec::new(),
            }
        };
        displays.into_iter().filter_map(to_source).collect()
    }

    /// Everything one export of `item` reads off the grid, or `None` when it cannot run.
    pub fn export_run(&self, item: ExportItem, cx: &App) -> Option<ExportRun> {
        let setup = self.effective_export_setup();
        let context = self.context();
        let selected = item.scope == ExportScope::SelectedRows;
        let facts =
            setup.as_ref().map_or(ExportFacts { has_query_request: false, ..Default::default() }, |s| s.facts());
        let complete = setup.as_ref().is_some_and(|setup| setup.complete_local);
        let mut path = export_path_with(context, selected, complete, item, facts);
        // Without the target the backend paths cannot run: write the rows on screen.
        if (path == ExportPath::TableFull && setup.as_ref().is_none_or(|s| s.table.is_none()))
            || (path == ExportPath::QueryResultFull && setup.is_none())
        {
            path = ExportPath::LocalRows;
        }
        let has_full_result = setup.as_ref().is_some_and(|setup| setup.full_result.is_some());
        path = with_full_result(path, item, has_full_result, complete);
        let rows = match item.scope {
            ExportScope::SelectedRows => {
                let rows = self.export_selected_rows();
                if rows.is_empty() {
                    return None;
                }
                Some(rows)
            }
            // The rows on screen: the composed view (search filter, local sort), one page.
            ExportScope::CurrentPage => Some((0..self.display_rows()).filter_map(|d| self.source_row(d)).collect()),
            // A full-result export keeps the rows on screen as its fallback (`undefined` result, `UX:393`).
            ExportScope::All if matches!(path, ExportPath::LocalRows | ExportPath::FullResult) && !complete => {
                Some((0..self.display_rows()).filter_map(|d| self.source_row(d)).collect())
            }
            // A complete result: every source row, whatever the filter (`completeLocalResult`).
            ExportScope::All | ExportScope::AllResults => None,
        };
        let (where_input, order_by) = {
            let (w, o) = self.condition_inputs(cx);
            (Some(w).filter(|t| !t.trim().is_empty()), Some(o).filter(|t| !t.trim().is_empty()))
        };
        Some(ExportRun {
            item,
            context,
            path,
            setup,
            result: self.result().clone(),
            columns: self.columns().visible().to_vec(),
            rows,
            sql: self.sql().to_string(),
            where_input,
            order_by,
            comments: self.data.header_comments.iter().map(|c| Some(c.clone()).filter(|c| !c.is_empty())).collect(),
            settings: ExportSettings::current(cx),
            mongo: self.mongo_collection_grid(),
        })
    }

    fn source_row(&self, display: usize) -> Option<u32> {
        match self.row_order() {
            Some(order) => order.get(display).copied(),
            None => u32::try_from(display).ok().filter(|row| (*row as usize) < self.result().rows.len()),
        }
    }

    /// Runs the Export menu row `key` from code that has no window (a context-menu action):
    /// the work moves into the window on the next turn.
    pub fn request_export(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let Some(window) = cx.active_window() else { return };
        let this = cx.entity();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |grid, cx| grid.run_export(key, window, cx));
            });
        });
    }

    /// `selectExportMenuItem` / the context submenu action.
    pub fn run_export(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.export.busy {
            return;
        }
        let Some(item) = ExportItem::from_menu_key(key) else { return };
        let Some(run) = self.export_run(item, cx) else { return };
        self.export.busy = true;
        self.export_ask_sql(run, window, cx);
    }

    /// Ends the export being set up (a pre-start dialog cancelled, the save panel dismissed, a local
    /// write done).
    fn export_finish(&mut self, cx: &mut Context<Self>) {
        self.export.busy = false;
        self.export._subscriptions.clear();
        cx.notify();
    }

    /// Ends the started backend export `export_id`: drops its own dialog subscription only, and
    /// releases the grid unless its dialog was minimized (which released it already, and another
    /// export may hold it now).
    fn export_end(&mut self, export_id: &str, minimized: bool, cx: &mut Context<Self>) {
        self.export.progress_subscriptions.remove(export_id);
        if !minimized {
            self.export.busy = false;
        }
        cx.notify();
    }

    /// `showSqlInsertModeDialog` (`UX:1413`) for the SQL formats, then the XLSX question.
    fn export_ask_sql(&mut self, run: ExportRun, window: &mut Window, cx: &mut Context<Self>) {
        if !run.item.asks_sql_mode() {
            return self.export_ask_xlsx(run, ExportOptions::default(), window, cx);
        }
        let allow_split = allows_sql_split(run.context, run.item);
        let dialog = cx.new(|cx| SqlInsertModeDialog::new(allow_split, window, cx));
        let focus = dialog.read(cx).focus_handle().clone();
        if !show_prompt(&dialog, SQL_INSERT_DIALOG_WIDTH, &focus, window, cx) {
            return self.export_finish(cx);
        }
        let subscription =
            cx.subscribe_in(&dialog, window, move |this, _, event: &SqlInsertEvent, window, cx| match event {
                SqlInsertEvent::Confirm(sql) => {
                    let options = ExportOptions { sql: *sql, ..Default::default() };
                    this.export_pick_path(run.clone(), options, window, cx);
                }
                SqlInsertEvent::Cancel => this.export_finish(cx),
            });
        self.export._subscriptions.push(subscription);
    }

    /// `showXlsxHeaderDialog` for every XLSX item.
    fn export_ask_xlsx(&mut self, run: ExportRun, options: ExportOptions, window: &mut Window, cx: &mut Context<Self>) {
        if !run.item.asks_xlsx_options() {
            return self.export_pick_path(run, options, window, cx);
        }
        // `showHeaderOptions` stays true: the dialog always asks for the header format.
        let dialog = cx.new(|cx| XlsxHeaderDialog::new(true, cx));
        let focus = dialog.read(cx).focus_handle().clone();
        if !show_prompt(&dialog, XLSX_DIALOG_WIDTH, &focus, window, cx) {
            return self.export_finish(cx);
        }
        let subscription =
            cx.subscribe_in(&dialog, window, move |this, _, event: &XlsxHeaderEvent, window, cx| match event {
                XlsxHeaderEvent::Confirm(xlsx) => {
                    let options = ExportOptions { xlsx: *xlsx, ..options };
                    this.export_pick_path(run.clone(), options, window, cx);
                }
                XlsxHeaderEvent::Cancel => this.export_finish(cx),
            });
        self.export._subscriptions.push(subscription);
    }

    /// The native save panel (`save({ defaultPath, filters })`, `UX:816`). Cancelling it ends the
    /// export without a trace.
    fn export_pick_path(
        &mut self,
        run: ExportRun,
        options: ExportOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.export._subscriptions.clear();
        // `needsFullExport` fetches first and asks for the path afterwards (`UX:796-825`).
        if run.path == ExportPath::FullResult {
            return self.export_fetch_full_result(run, options, window, cx);
        }
        let (directory, name) = save_panel_target(&run, &options);
        let receiver = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let chosen = receiver.await;
            let _ = this.update_in(cx, |grid, window, cx| match chosen {
                Ok(Ok(Some(path))) => grid.export_start(run, options, path, window, cx),
                // The panel was cancelled (or could not open): nothing happens.
                _ => grid.export_finish(cx),
            });
        })
        .detach();
    }

    fn export_start(
        &mut self,
        run: ExportRun,
        options: ExportOptions,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file_path = path.to_string_lossy().into_owned();
        match run.path {
            ExportPath::LocalRows => self.export_start_local(run, options, file_path, window, cx),
            // A full result asks for its path after the fetch: `export_fetch_full_result` never comes here.
            ExportPath::FullResult => self.export_finish(cx),
            ExportPath::TableFull | ExportPath::QueryResultFull => {
                self.export_start_backend(run, options, file_path, window, cx)
            }
        }
    }

    fn export_toast_ok(cx: &mut App) {
        Toast::show(t(cx, "grid.exported"), EXPORTED_TOAST, cx);
    }

    fn export_toast_failed(message: &str, cx: &mut App) {
        let text = translated_error(cx, message);
        Toast::show(t_args(cx, "grid.exportFailed", &[("message", &text)]), EXPORT_FAILED_TOAST, cx);
    }

    fn export_start_local(
        &mut self,
        run: ExportRun,
        options: ExportOptions,
        file_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let runtime = match services::runtime() {
            Ok(runtime) => runtime,
            Err(error) => {
                Self::export_toast_failed(&error, cx);
                return self.export_finish(cx);
            }
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        runtime.spawn(async move {
            let _ = tx.send(write_local(run, options, file_path).await);
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await.ok();
            let _ = this.update_in(cx, |grid, _, cx| {
                match result {
                    Some(Ok(())) => Self::export_toast_ok(cx),
                    Some(Err(error)) => Self::export_toast_failed(&error, cx),
                    // The write task went away without an answer: `exportProgress.error`.
                    None => Self::export_toast_failed(&t(cx, "exportProgress.error"), cx),
                }
                grid.export_finish(cx);
            });
        })
        .detach();
    }

    fn export_start_backend(
        &mut self,
        run: ExportRun,
        options: ExportOptions,
        file_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(services), Ok(runtime)) = (cx.try_global::<Services>().cloned(), services::runtime()) else {
            Self::export_toast_failed("dbx-core runtime is not running", cx);
            return self.export_finish(cx);
        };
        let table_path = run.path == ExportPath::TableFull;
        let export_id = uuid::Uuid::new_v4().to_string();
        let execution_id = uuid::Uuid::new_v4().to_string();
        let table_name = run
            .setup
            .as_ref()
            .and_then(|s| s.table.as_ref())
            .map(|t| t.name.clone())
            .unwrap_or_else(|| QUERY_RESULT_LABEL.to_string());
        let title = t(cx, "exportProgress.title");
        let mut state = ExportProgressState::running(title, &table_name, run.item.format.core_name(), &file_path);
        // `exportCanMinimize.value = true` (`UX:1205`, `1329`): the tracker carries a minimized export.
        state.can_minimize = true;
        let dialog = cx.new(|cx| ExportProgressDialog::new(state, cx));
        let focus = dialog.read(cx).focus_handle().clone();
        let shown = show_prompt(&dialog, EXPORT_PROGRESS_WIDTH, &focus, window, cx);

        let (tx, rx) = mpsc::unbounded::<TableExportProgress>();
        let connection_id = run.setup.as_ref().map(|setup| setup.connection_id.clone()).unwrap_or_default();
        // Both exports start at once; their error texts are scrubbed lazily (`secrets::start_scrubbed`).
        let scrub = crate::secrets::LazyScrub::new(services.clone(), connection_id);
        let error_texts: fn(&mut TableExportProgress) -> Vec<&mut String> =
            |progress| progress.error_message.iter_mut().collect();
        let started = if table_path {
            match table_export_request(&run, &options, &export_id, &file_path) {
                Some(request) => {
                    let state = services.state.clone();
                    crate::secrets::start_scrubbed(runtime, scrub, tx.clone(), error_texts, move |callback| {
                        dbx_app::export::start_table_export(state, request, callback)
                    });
                    Ok(())
                }
                None => Err("Unable to build table export request".to_string()),
            }
        } else {
            match query_export_request(&run, &options, &export_id, &execution_id, &file_path) {
                Some(request) => {
                    let state = services.state.clone();
                    let failed = (tx.clone(), scrub.clone(), export_id.clone());
                    crate::secrets::start_scrubbed(runtime, scrub, tx.clone(), error_texts, move |callback| {
                        // A staging file that cannot be created fails the export at once.
                        if let Err(error) = dbx_app::export::start_query_result_export(state, request, callback) {
                            let (failed, scrub, export_id) = failed;
                            runtime.spawn(async move {
                                let error_message = Some(scrub.scrub(&error).await);
                                let _ = failed.unbounded_send(TableExportProgress {
                                    export_id,
                                    table_name: String::new(),
                                    rows_exported: 0,
                                    total_rows: None,
                                    status: ExportStatus::Error,
                                    error_message,
                                });
                            });
                        }
                    });
                    Ok(())
                }
                None => Err("Unable to build query result export request".to_string()),
            }
        };
        // A run that ends without a terminal event: `exportProgress.error` unless a start error is known.
        let mut stopped_message = t(cx, "exportProgress.error").to_string();
        if let Err(error) = started {
            dialog.update(cx, |dialog, cx| dialog.fail(error.clone(), cx));
            Self::export_toast_failed(&error, cx);
            stopped_message = error;
        }
        drop(tx);

        // `UX:1207-1213`, `1330-1335`: the tracker row and its cancel handler.
        let cancel = tasks::table_export_cancel_handler(
            services.state.clone(),
            export_id.clone(),
            (!table_path).then(|| execution_id.clone()),
        );
        let tracking = ExportTracking {
            // `addTask(meta.tableName, ...)` (`UX:1207`) vs `addTask("Query Result", ...)` (`UX:1330`):
            // the query-result row is always "Query Result"; the dialog keeps the table name.
            table_name: tracker_label(table_path, &table_name),
            format: run.item.format.core_name().to_string(),
            file_path,
            export_id,
            cancel,
            toast_on_error: !table_path,
            stopped_message,
        };
        self.export_attach(dialog, shown, rx, tracking, window, cx);
    }

    /// `needsFullExport` (`UX:770-825`). Vue opens the progress dialog, fetches every row, and only then asks where
    /// to save; the dialog stays on Writing behind the save panel. There is no tracker row, no Minimize
    /// (`exportCanMinimize` is only set by the backend paths) and Cancel is disabled (`exportCancelHandler` is null,
    /// `DataGrid.vue:13589`). The [`FullResultSource`] fetches on the runtime; the panel and the write follow.
    fn export_fetch_full_result(
        &mut self,
        run: ExportRun,
        options: ExportOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = run.setup.as_ref().and_then(|setup| setup.full_result.clone());
        let (Some(source), Ok(runtime)) = (source, services::runtime()) else {
            Self::export_toast_failed("dbx-core runtime is not running", cx);
            return self.export_finish(cx);
        };
        let table_name = run
            .setup
            .as_ref()
            .and_then(|s| s.table.as_ref())
            .map(|t| t.name.clone())
            .unwrap_or_else(|| QUERY_RESULT_LABEL.to_string());
        let title = t(cx, "exportProgress.title");
        let mut state = ExportProgressState::running(title, &table_name, run.item.format.core_name(), "");
        state.file_path = None;
        state.can_cancel = false;
        let dialog = cx.new(|cx| ExportProgressDialog::new(state, cx));
        let focus = dialog.read(cx).focus_handle().clone();
        let shown = show_prompt(&dialog, EXPORT_PROGRESS_WIDTH, &focus, window, cx);
        // The dialog's Close ends the export; a dialog that never showed is ended by the task below.
        let subscription = cx.subscribe_in(&dialog, window, |this, _, event: &ExportProgressEvent, _, cx| {
            if matches!(event, ExportProgressEvent::Closed) {
                this.export_finish(cx);
            }
        });
        self.export._subscriptions.push(subscription);

        let export_id = uuid::Uuid::new_v4().to_string();
        let (tx, mut rx) = mpsc::unbounded::<TableExportProgress>();
        let (done_tx, done_rx) = futures::channel::oneshot::channel();
        let fetch_events = FullResultEvents::new(export_id.clone(), table_name.clone(), tx);
        let write_events = (export_id, table_name.clone());
        let (directory, name) = save_panel_target(&run, &options);
        // The connection's secrets are read only if the fetch fails (`FullResultEvents::fail`).
        let fetch_events = match cx.try_global::<Services>().cloned().zip(run.setup.as_ref()) {
            Some((services, setup)) => {
                fetch_events.scrubbing(crate::secrets::LazyScrub::new(services, setup.connection_id.clone()))
            }
            None => fetch_events,
        };
        runtime.spawn(async move {
            let fetched = fetch_full_result(run, source, fetch_events).await;
            let _ = done_tx.send(fetched);
        });
        cx.spawn_in(window, async move |this, cx| {
            // The sender is dropped with the fetch, which ends this loop.
            while let Some(progress) = rx.next().await {
                let _ = dialog.update(cx, |dialog, cx| dialog.update(&progress, &table_name, cx));
            }
            let fetched = done_rx.await.ok().flatten();
            let Some((write_run, written)) = fetched else {
                // The dialog shows the error; Close ends the export.
                let _ = this.update_in(cx, |grid, _, cx| {
                    if let Some(message) = dialog.read(cx).state().error_message.clone() {
                        Self::export_toast_failed(&message, cx);
                    }
                    if !shown {
                        grid.export_finish(cx);
                    }
                });
                return;
            };
            // `save({ defaultPath, filters })` after the fetch (`UX:808-825`).
            let panel = cx.update(|_, cx| cx.prompt_for_new_path(&directory, Some(&name)));
            let Ok(receiver) = panel else { return };
            let path = match receiver.await {
                Ok(Ok(Some(path))) => path.to_string_lossy().into_owned(),
                // `if (!path) { exportProgressDialog.value = false; return; }`: nothing is written.
                _ => {
                    let _ = this.update_in(cx, |grid, window, cx| {
                        dialog.update(cx, |dialog, cx| dialog.dismiss(window, cx));
                        grid.export_finish(cx);
                    });
                    return;
                }
            };
            let _ = dialog.update(cx, |dialog, cx| dialog.set_file_path(path.clone(), cx));
            let (tx, mut rx) = mpsc::unbounded::<TableExportProgress>();
            let events = FullResultEvents::new(write_events.0, write_events.1, tx);
            let wrote = runtime.spawn(write_full_result(write_run, written, options, path, events));
            while let Some(progress) = rx.next().await {
                let terminal = !matches!(progress.status, ExportStatus::Running | ExportStatus::Writing);
                let _ = dialog.update(cx, |dialog, cx| dialog.update(&progress, &table_name, cx));
                if terminal {
                    let _ = this.update_in(cx, |_, _, cx| match progress.status {
                        ExportStatus::Done => Self::export_toast_ok(cx),
                        _ => Self::export_toast_failed(progress.error_message.as_deref().unwrap_or_default(), cx),
                    });
                    if !shown {
                        let _ = this.update_in(cx, |grid, _, cx| grid.export_finish(cx));
                    }
                }
            }
            let _ = wrote.await;
        })
        .detach();
    }

    /// Follows a started backend export: registers its tracker row at the start (Ruling R9: keyed by the
    /// export id, so two exports to one file stay two rows), carries every progress event into the
    /// dialog and the tracker, and ends the export on the terminal event. Cancel (the dialog's button
    /// or the popover's) runs `tracking.cancel`; Minimize only hides the dialog
    /// (`DataGrid.vue:13592`), so a minimized export finishes like one whose dialog never showed.
    fn export_attach(
        &mut self,
        dialog: Entity<ExportProgressDialog>,
        shown: bool,
        mut rx: mpsc::UnboundedReceiver<TableExportProgress>,
        tracking: ExportTracking,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ExportTracking { table_name, format, file_path, export_id, cancel, toast_on_error, stopped_message } =
            tracking;
        tasks::track_table_export(cx, &table_name, &format, &file_path, &export_id, cancel.clone());
        let minimized = Rc::new(Cell::new(false));

        // Cancel button -> the same handler the popover calls; Minimize -> the tracker carries on and
        // the grid is free for another export (Vue has no guard after Minimize); Close -> the export
        // is over. Keyed by the export id: another export ending leaves this one's subscription alone.
        let minimize_flag = minimized.clone();
        let closed_id = export_id.clone();
        let subscription =
            cx.subscribe_in(&dialog, window, move |this, _, event: &ExportProgressEvent, _, cx| match event {
                ExportProgressEvent::Cancel => cancel(&mut **cx),
                ExportProgressEvent::Minimized => {
                    minimize_flag.set(true);
                    this.export.busy = false;
                    cx.notify();
                }
                ExportProgressEvent::Closed => this.export_end(&closed_id, minimize_flag.get(), cx),
            });
        self.export.progress_subscriptions.insert(export_id.clone(), subscription);

        cx.spawn_in(window, async move |this, cx| {
            let mut last = None;
            while let Some(progress) = rx.next().await {
                // The producers scrub with the connection's secrets; this catches any URL password left.
                let progress = scrub_progress(progress, &[]);
                let terminal = !matches!(progress.status, ExportStatus::Running | ExportStatus::Writing);
                let done = matches!(progress.status, ExportStatus::Done);
                let failure = matches!(progress.status, ExportStatus::Error)
                    .then(|| progress.error_message.clone().unwrap_or_default());
                let table_name = table_name.clone();
                let _ = cx.update(|_, cx| tasks::track_table_export_progress(cx, &export_id, &progress));
                let _ = dialog.update(cx, |dialog, cx| dialog.update(&progress, &table_name, cx));
                if terminal {
                    let _ = this.update_in(cx, |grid, _, cx| {
                        if done {
                            Self::export_toast_ok(cx);
                        } else if let (Some(error), true) = (failure.as_deref(), toast_on_error) {
                            Self::export_toast_failed(error, cx);
                        }
                        // A hidden dialog (never shown, or minimized) cannot send `Closed`.
                        if !shown || minimized.get() {
                            grid.export_end(&export_id, minimized.get(), cx);
                        }
                    });
                    last = Some(progress);
                    break;
                }
            }
            if last.is_none() {
                // The task ended without a terminal status: do not leave the dialog or the tracker row
                // spinning.
                let stopped = TableExportProgress {
                    export_id: export_id.clone(),
                    table_name: String::new(),
                    rows_exported: 0,
                    total_rows: None,
                    status: ExportStatus::Error,
                    error_message: Some(stopped_message.clone()),
                };
                let _ = cx.update(|_, cx| tasks::track_table_export_progress(cx, &export_id, &stopped));
                let _ = dialog.update(cx, |dialog, cx| dialog.fail(stopped_message, cx));
                let _ = this.update_in(cx, |grid, _, cx| {
                    if !shown || minimized.get() {
                        grid.export_end(&export_id, minimized.get(), cx);
                    }
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::dialogs::XlsxHeaderMode;
    use super::*;
    use crate::grid::compact::CompactResult;

    fn run_for(path: ExportPath, item: ExportItem) -> ExportRun {
        let result: dbx_core::db::QueryResult = serde_json::from_value(json!({
            "columns": ["id", "name"], "column_types": ["int", "varchar"],
            "rows": [[1, "a"], [2, null]], "affected_rows": 0, "execution_time_ms": 1,
        }))
        .expect("result");
        let result = CompactResult::from(result);
        ExportRun {
            item,
            context: GridContext::TableData,
            path,
            setup: Some(Arc::new(ExportSetup {
                connection_id: "c1".into(),
                database: "app".into(),
                db_type: Some(DatabaseType::Postgres),
                table: Some(ExportTable {
                    schema: Some("public".into()),
                    name: "users".into(),
                    primary_keys: vec!["id".into()],
                }),
                query: Some(ExportQuery {
                    statement: "select id, name from users".into(),
                    base_sql: "select id, name from users".into(),
                    setup_sql: vec![],
                    session_prefix: "tab".into(),
                }),
                ..Default::default()
            })),
            result: Arc::new(result),
            columns: vec![0, 1],
            rows: None,
            sql: "select id, name from users".into(),
            where_input: Some("id > 0".into()),
            order_by: Some("id".into()),
            comments: vec![],
            settings: ExportSettings::from_view(&EditorSettingsView::defaults()),
            mongo: false,
        }
    }

    fn item(key: &str) -> ExportItem {
        ExportItem::from_menu_key(key).expect("item")
    }

    #[test]
    fn table_request_follows_vue() {
        let run = run_for(ExportPath::TableFull, item("grid.exportSql"));
        let options = ExportOptions {
            sql: SqlExportOptions { insert_mode: dialogs::SqlInsertMode::Single, split_max_mb: Some(50) },
            ..Default::default()
        };
        let request = table_export_request(&run, &options, "e1", "/tmp/users.zip").expect("request");
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["tableName"], "users");
        assert_eq!(json["schema"], "public");
        assert_eq!(json["primaryKeys"], json!(["id"]));
        assert_eq!(json["whereInput"], "id > 0");
        assert_eq!(json["orderBy"], "id");
        assert_eq!(json["format"], "sql");
        assert_eq!(json["insertMode"], "single");
        assert_eq!(json["splitMaxMb"], 50);
        assert_eq!(json["skipCount"], false);
        assert_eq!(json["batchSize"], 2000);
        assert!(json.get("autoFilter").is_none() || json["autoFilter"].is_null());
        // Split only applies to SQL.
        let csv = run_for(ExportPath::TableFull, item("grid.exportCsv"));
        assert_eq!(table_export_request(&csv, &options, "e1", "/tmp/a.csv").unwrap().split_max_mb, None);
    }

    #[test]
    fn query_request_carries_statement_and_session_without_secrets() {
        let run = run_for(ExportPath::QueryResultFull, item("grid.exportXlsxWithSql"));
        let options = ExportOptions {
            xlsx: XlsxExportOptions { header_mode: XlsxHeaderMode::Name, auto_filter: true },
            ..Default::default()
        };
        let request = query_export_request(&run, &options, "e1", "x1", "/tmp/q.xlsx").expect("request");
        assert_eq!(request.sql, "select id, name from users");
        assert!(request.include_sql_sheet);
        assert_eq!(request.auto_filter, Some(true));
        assert_eq!(request.client_session_id.as_deref(), Some("tab:e1"));
        assert_eq!(request.execution_id.as_deref(), Some("x1"));
        let text = serde_json::to_string(&request).unwrap();
        assert!(!text.to_lowercase().contains("password"));
    }

    /// Review A9: `usesAgentCursorForQuery(conn.db_type, conn.driver_profile)`
    /// (`databaseDriverManifest.ts:156-160`), carried by the setup into the request.
    #[test]
    fn agent_cursor_follows_the_connection_type_and_profile() {
        assert!(uses_agent_cursor_for_query(Some(&DatabaseType::SqlServer), Some(" SQLServer-Legacy ")));
        assert!(!uses_agent_cursor_for_query(Some(&DatabaseType::SqlServer), None));
        assert!(!uses_agent_cursor_for_query(Some(&DatabaseType::Postgres), None));
        assert!(!uses_agent_cursor_for_query(None, Some("sqlserver-legacy")));
        let mut run = run_for(ExportPath::QueryResultFull, item("grid.exportCsv"));
        let options = ExportOptions::default();
        assert!(!query_export_request(&run, &options, "e1", "x1", "/tmp/q.csv").unwrap().use_agent_cursor);
        let mut setup = (**run.setup.as_ref().unwrap()).clone();
        setup.use_agent_cursor = true;
        run.setup = Some(Arc::new(setup));
        assert!(query_export_request(&run, &options, "e1", "x1", "/tmp/q.csv").unwrap().use_agent_cursor);
    }

    #[test]
    fn csv_has_bom_like_tauri() {
        let run = run_for(ExportPath::LocalRows, item("grid.exportCsv"));
        let rows = collect_rows(&run, true, true);
        let request = QueryResultCsvExportRequest {
            file_path: String::new(),
            columns: visible_names(&run),
            rows,
            csv_quote_mode: CsvQuoteMode::All,
        };
        assert!(dbx_app::export::query_result_csv_content(&request).starts_with('\u{FEFF}'));
    }

    #[test]
    fn collect_rows_expands_only_the_selected_rows() {
        let mut run = run_for(ExportPath::LocalRows, item("grid.exportSelectedRowsCsv"));
        run.rows = Some(vec![1]);
        run.columns = vec![1, 0];
        assert_eq!(collect_rows(&run, false, false), vec![vec![Value::Null, json!(2)]]);
    }

    #[test]
    fn tsv_quotes_like_format_tsv() {
        let columns = vec!["a".to_string(), "b\"c".to_string()];
        let rows = vec![vec![json!("x\ty"), Value::Null], vec![json!(1), json!(true)]];
        assert_eq!(format_tsv(&columns, &rows), "a\t\"b\"\"c\"\n\"x\ty\"\t\n1\ttrue");
    }

    #[test]
    fn sql_sheet_splits_long_text() {
        assert!(sql_worksheet("  ").is_none());
        let sheet = sql_worksheet(&"x".repeat(40_000)).unwrap();
        assert_eq!(sheet.rows.len(), 2);
        assert_eq!(sheet.columns, vec!["SQL".to_string()]);
    }

    #[test]
    fn settings_default_to_vue() {
        let settings = ExportSettings::from_view(&EditorSettingsView::defaults());
        assert_eq!(settings.batch_size, 2000);
        assert_eq!(settings.row_limit, None);
        assert!(settings.numeric_right_align);
        assert_eq!(settings.csv_quote_mode, CsvQuoteMode::All);
    }
}
