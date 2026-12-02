//! The Redis branch of `executeTabSql` (`queryStore.ts:5817-5931`, minus MONITOR): the query tab's text is
//! split into commands, run in order on the dbx-core runtime, and answered as one [`ExecuteResponse`] with a
//! result per command, so history, views and the toolbar state follow the SQL path (R9).
//!
//! Nothing here runs on the foreground thread: the whole batch is one runtime task whose answer the caller
//! awaits. Dropping the awaiting future does not stop the batch, and nothing aborts it: Vue registers no
//! execution id for a Redis batch, so Stop has nothing to interrupt.

use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use dbx_core::connection::AppState;
use dbx_core::types::QueryResult;
use futures::future::BoxFuture;
use serde_json::{json, Value};

use super::{
    execution_database, failed_response, scrub_secrets, BackendErrorOrString, ExecuteRequest, ExecuteResponse,
    ExecutedResult, Executor, SourceAnnotation, SourceAnnotations,
};
use crate::grid::CompactResult;
use crate::redis::query_run::{first_non_error_index, initial_db, run_batch, split_commands, BatchExec, BatchStep};
use crate::services;

/// `dbx_app::redis::execute_command` over the app state (the console's backend does the same).
pub(crate) struct CoreBatchExec(pub Arc<AppState>);

impl BatchExec for CoreBatchExec {
    fn run(
        &self,
        connection_id: &str,
        db: u32,
        command: &str,
        skip_safety_check: bool,
    ) -> BoxFuture<'static, Result<Value, String>> {
        let (state, id, command) = (self.0.clone(), connection_id.to_string(), command.to_string());
        Box::pin(async move {
            dbx_app::redis::execute_command(&state, &id, db, &command, skip_safety_check)
                .await
                .map(|result| result.value)
        })
    }
}

/// `toErrorResult(e)`: one `Error` column with the message.
fn error_result(message: &str) -> QueryResult {
    serde_json::from_value(json!({
        "columns": ["Error"],
        "rows": [[message]],
        "affected_rows": 0,
        "execution_time_ms": 0,
    }))
    .expect("error result shape")
}

impl Executor {
    /// Runs the Redis commands of `request.sql`. `sources[i]` is the range of command `i` inside the SQL
    /// (`executableStatementRanges`), shifted by `request.source_offset` for the result's editor range.
    /// `skip_safety_check` is `!blockDangerousRedisCommands` and never bypasses a read-only connection.
    pub async fn execute_redis(
        &self,
        _execution_id: &str,
        request: &ExecuteRequest,
        skip_safety_check: bool,
        sources: &[Option<Range<usize>>],
    ) -> ExecuteResponse {
        let runtime = match services::runtime() {
            Ok(runtime) => runtime,
            Err(error) => return failed_response(request, error),
        };
        let (this, req, sources) = (self.clone(), request.clone(), sources.to_vec());
        let fallback = failed_response(request, "The query task stopped unexpectedly".to_string());
        let task = runtime.spawn(async move { this.run_redis(req, skip_safety_check, sources).await });
        task.await.unwrap_or(fallback)
    }

    async fn run_redis(
        &self,
        req: ExecuteRequest,
        skip_safety_check: bool,
        sources: Vec<Option<Range<usize>>>,
    ) -> ExecuteResponse {
        let started = Instant::now();
        let target = &req.target;
        let Some(config) = self.access.config(&target.connection_id).await else {
            return failed_response(&req, format!("Connection not found: {}", target.connection_id));
        };
        // `connStore.ensureConnected` (`QS:5819`).
        if let Err(error) = self.access.ensure_connected(config.clone()).await {
            return failed_response(&req, error);
        }
        let commands = split_commands(&req.sql);
        if commands.is_empty() {
            return failed_response(&req, "There is no Redis command to run".to_string());
        }
        let database = execution_database(&config, &target.database, target.catalog.as_deref());
        let start_db = initial_db(&database, &target.database);
        let exec: Arc<dyn BatchExec> =
            self.batch_exec.clone().unwrap_or_else(|| Arc::new(CoreBatchExec(self.state.clone())));
        let batch =
            run_batch(exec.as_ref(), &target.connection_id, start_db, &commands, skip_safety_check, started).await;

        // A backend error may quote the connection's secret.
        let secrets = self.access.secret_configs(&target.connection_id).await;
        let offset = req.source_offset;
        let annotations: Vec<Option<SourceAnnotation>> = batch
            .steps
            .iter()
            .enumerate()
            .map(|(index, step)| {
                let range = sources.get(index).cloned().flatten();
                Some(SourceAnnotation {
                    source_statement: step.command.clone(),
                    source_label: None,
                    source_from: offset.zip(range.as_ref()).map(|(offset, range)| offset + range.start),
                    source_to: offset.zip(range.as_ref()).map(|(offset, range)| offset + range.end),
                })
            })
            .collect();

        let mut resp = ExecuteResponse::new(&req);
        resp.dispatched = true;
        resp.sources = SourceAnnotations { items: annotations, sql_server_use_database: None };
        // `current.database = String(currentDb)` whenever it differs from the tab's (`QS:5920-5922`); the tab compares.
        resp.final_database = Some(batch.final_db.to_string());
        resp.redis_invalidated_dbs = batch.invalidated_dbs;
        let steps = batch.steps;
        let errors: Vec<bool> = steps.iter().map(|step| step.outcome.is_err()).collect();
        let (results, displayed_affected) = compact_steps(steps, secrets, &errors).await;
        if !errors.iter().any(|error| *error) {
            resp.displayed_affected_rows = displayed_affected;
        }
        resp.outcome = results;
        resp.elapsed_ms = started.elapsed().as_millis();
        resp
    }
}

/// The steps as compact results, on the blocking pool (a 5 MB `LRANGE` reply is one big array); the
/// `QueryResult` rows are dropped there. Also the affected rows of the displayed (first non-error) result.
async fn compact_steps(
    steps: Vec<BatchStep>,
    secrets: Vec<dbx_core::models::connection::ConnectionConfig>,
    errors: &[bool],
) -> (Result<Vec<ExecutedResult>, BackendErrorOrString>, Option<i64>) {
    let displayed = first_non_error_index(errors);
    let converted = tokio::task::spawn_blocking(move || {
        let mut affected = None;
        let results: Vec<ExecutedResult> = steps
            .into_iter()
            .enumerate()
            .map(|(index, step)| {
                let (result, execution_error) = match step.outcome {
                    Ok(result) => (result, false),
                    Err(message) => (error_result(&scrub_secrets(&message, &secrets)), true),
                };
                if index == displayed {
                    affected = Some(result.affected_rows as i64);
                }
                ExecutedResult {
                    result: Arc::new(CompactResult::from(result)),
                    execution_error,
                    statement_index: None,
                    error: None,
                    server_message: false,
                }
            })
            .collect();
        (results, affected)
    })
    .await;
    match converted {
        Ok((results, affected)) => (Ok(results), affected),
        Err(error) => {
            (Err(BackendErrorOrString::Plain(format!("The result conversion stopped unexpectedly: {error}"))), None)
        }
    }
}
