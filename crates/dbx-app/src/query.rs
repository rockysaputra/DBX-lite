//! Query execution, moved from `src-tauri/src/commands/query.rs`
//! (`execute_query`, `execute_multi`, `cancel_query`).

// `BackendError` is returned unboxed because it is the Tauri commands' wire error.
#![allow(clippy::result_large_err)]

use std::sync::Arc;
use std::time::Instant;

use dbx_core::backend_error::BackendError;
use dbx_core::connection::AppState;
use dbx_core::db;
use dbx_core::query::{ExecuteMultiResult, QueryExecutionMode};
use dbx_core::query_cancel::RunningTaskMetadata;

use crate::events::{AppEvent, EventSink, QueryBatchProgress};

/// Arguments of the Tauri `execute_query` command.
#[derive(Default)]
pub struct ExecuteQueryRequest {
    pub connection_id: String,
    pub database: String,
    pub sql: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub execution_id: Option<String>,
    pub max_rows: Option<usize>,
    pub fetch_size: Option<usize>,
    pub page_size: Option<usize>,
    pub row_offset: Option<usize>,
    pub result_session_id: Option<String>,
    pub client_session_id: Option<String>,
    pub timeout_secs: Option<u64>,
    pub execution_mode: Option<QueryExecutionMode>,
}

/// Arguments of the Tauri `execute_multi` command.
#[derive(Default)]
pub struct ExecuteMultiRequest {
    pub connection_id: String,
    pub database: String,
    pub sql: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub execution_id: Option<String>,
    pub max_rows: Option<usize>,
    pub fetch_size: Option<usize>,
    pub page_size: Option<usize>,
    pub row_offset: Option<usize>,
    pub max_result_bytes: Option<usize>,
    pub result_key_columns: Option<Vec<String>>,
    pub table_data_preview: Option<bool>,
    pub result_session_id: Option<String>,
    pub client_session_id: Option<String>,
    pub timeout_secs: Option<u64>,
    pub use_transaction: Option<bool>,
    pub continue_on_error: Option<bool>,
    pub execution_mode: Option<QueryExecutionMode>,
}

pub async fn execute_query(state: &AppState, req: ExecuteQueryRequest) -> Result<db::QueryResult, BackendError> {
    let ExecuteQueryRequest {
        connection_id,
        database,
        sql,
        schema,
        catalog,
        execution_id,
        max_rows,
        fetch_size,
        page_size,
        row_offset,
        result_session_id,
        client_session_id,
        timeout_secs,
        execution_mode,
    } = req;
    let execution_id = execution_id.filter(|id| !id.trim().is_empty());
    let registered_query = execution_id.as_ref().map(|id| {
        state.running_queries.register_task(
            id.clone(),
            RunningTaskMetadata::query(connection_id.clone(), database.clone(), client_session_id.clone()),
        )
    });
    let cancel_token = registered_query.as_ref().map(|query| query.token());

    let result = dbx_core::query::execute_sql_statement_with_options_typed(
        state,
        &connection_id,
        &database,
        &sql,
        schema.as_deref(),
        cancel_token,
        dbx_core::query::QueryExecutionOptions {
            max_rows,
            fetch_size,
            page_size,
            row_offset,
            catalog,
            result_session_id,
            client_session_id,
            timeout_secs,
            execution_id,
            execution_mode: execution_mode.unwrap_or_default(),
            ..Default::default()
        },
    )
    .await;

    if let Some(registered_query) = registered_query {
        registered_query.finish(&result);
    }

    result.map_err(dbx_core::query::QueryExecutionError::into_backend_error)
}

/// Emits one `query-batch-progress` event per statement, only when
/// `execution_id` is set.
pub async fn execute_multi(
    state: &AppState,
    req: ExecuteMultiRequest,
    events: Arc<dyn EventSink>,
) -> Result<Vec<ExecuteMultiResult>, BackendError> {
    let ExecuteMultiRequest {
        connection_id,
        database,
        sql,
        schema,
        catalog,
        execution_id,
        max_rows,
        fetch_size,
        page_size,
        row_offset,
        max_result_bytes,
        result_key_columns,
        table_data_preview,
        result_session_id,
        client_session_id,
        timeout_secs,
        use_transaction,
        continue_on_error,
        execution_mode,
    } = req;
    let execution_id = execution_id.filter(|id| !id.trim().is_empty());
    let registered_query = execution_id.as_ref().map(|id| {
        state.running_queries.register_task(
            id.clone(),
            RunningTaskMetadata::query(connection_id.clone(), database.clone(), client_session_id.clone()),
        )
    });
    let cancel_token = registered_query.as_ref().map(|query| query.token());
    let progress = execution_id.as_ref().map(|execution_id| {
        let events = events.clone();
        let execution_id = execution_id.clone();
        Arc::new(move |progress: dbx_core::query::ExecuteMultiProgress| {
            events.emit(AppEvent::QueryBatchProgress(QueryBatchProgress {
                execution_id: execution_id.clone(),
                statement_index: progress.statement_index,
                completed: progress.completed,
                total: progress.total,
                success: progress.success,
                execution_time_ms: progress.execution_time_ms,
                affected_rows: progress.affected_rows,
                error: progress.error,
            }));
        }) as dbx_core::query::ExecuteMultiProgressCallback
    });
    let trace_id = execution_id.as_deref().unwrap_or("no-execution-id").to_string();
    let started_at = Instant::now();
    dbx_core::sql_diagnostics::debug_sql("query:execute_multi:start", &sql);
    log::info!(
        "[query][execute_multi:start] trace_id={} connection_id={} database={} schema={:?}",
        trace_id,
        connection_id,
        database,
        schema
    );

    let result = dbx_core::query::execute_multi_core_with_options_for_client_and_progress_typed(
        state,
        &connection_id,
        &database,
        &sql,
        schema.as_deref(),
        cancel_token,
        dbx_core::query::QueryExecutionOptions {
            max_rows,
            fetch_size,
            page_size,
            row_offset,
            max_result_bytes,
            result_key_columns: result_key_columns.unwrap_or_default(),
            table_data_preview: table_data_preview.unwrap_or(false),
            catalog,
            result_session_id,
            client_session_id,
            timeout_secs,
            await_cancel_completion: false,
            execution_id,
            use_transaction,
            continue_on_error: continue_on_error.unwrap_or(false),
            execution_mode: execution_mode.unwrap_or_default(),
        },
        progress,
    )
    .await;
    match &result {
        Ok(results) => log::info!(
            "[query][execute_multi:done] trace_id={} elapsed_ms={} result_count={} row_counts={:?} backend_execution_times_ms={:?}",
            trace_id,
            started_at.elapsed().as_millis(),
            results.len(),
            results.iter().map(|result| result.result.rows.len()).collect::<Vec<_>>(),
            results.iter().map(|result| result.result.execution_time_ms).collect::<Vec<_>>()
        ),
        Err(error) => log::error!(
            "[query][execute_multi:error] trace_id={} elapsed_ms={} error={}",
            trace_id,
            started_at.elapsed().as_millis(),
            error
        ),
    }

    if let Some(registered_query) = registered_query {
        registered_query.finish(&result);
    }

    result.map_err(dbx_core::query::QueryExecutionError::into_backend_error)
}

/// The Tauri `cancel_query` command: `true` when the execution was registered and is now
/// cancelled, `false` when it is unknown or already finished.
pub async fn cancel_query(state: &AppState, execution_id: &str) -> bool {
    state.running_queries.cancel(execution_id)
}
