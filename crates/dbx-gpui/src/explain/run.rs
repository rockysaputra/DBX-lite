//! The per-type explain run over an `ExplainBackend` (plan P4.1 Task 5): a port of every branch of
//! `explainTabSql` (`QS:6951-7291`).
//!
//! Rules that hold for every branch:
//! - The caller has already called [`ExplainState::begin`] (through its sink) with
//!   `ExplainRequest::execution_id`; the run never begins itself, so a cancel that lands before the
//!   run starts is not undone.
//! - State is written only while `ExplainSink::is_current(execution_id)` holds. A superseded,
//!   cancelled or closed run writes nothing, and a cancel that lands after completion finds no
//!   execution id and does nothing.
//! - A per-execution session (`<tab>:explain:<id>`) is closed on every exit path of the run.

use std::rc::Rc;
use std::sync::Arc;

use dbx_core::db::QueryResult;
use dbx_core::models::connection::DatabaseType;
use dbx_core::query::{ExecuteMultiResult, QueryExecutionMode};
use dbx_core::query_execution_sql::{build_explain_sql, ExplainFormat, ExplainSqlOptions};
use futures::future::BoxFuture;
use serde_json::Value;

use super::model::{ExplainDbType, SKIPPED_EXPLAIN_TYPES};
use super::mysql_compat::mysql_explain_compatibility_hint;
use super::oracle::parse_oracle_explain_text;
use super::parse::parse_json_explain;
use super::sqlserver::{parse_sql_server_explain, sql_server_explain_result, SqlServerExplainOutcome};
use super::state::{ExplainMode, ExplainState};
use crate::i18n::backend_errors::BackendErrorOrString;
use crate::query::executor::{error_message, Executor, QueryTarget};
use crate::services;

/// "No explain plan returned" (QS:7018).
const NO_PLAN_RETURNED: &str = "No explain plan returned";

/// Why an explain was not started: the `reason` of `{ ok: false, reason }` (`buildExplainSql`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplainRefusal {
    Unsupported,
    Empty,
    Unsafe,
    /// Any other reason text: an unknown `buildExplainSql` reason, or a connect failure (which the run
    /// returns as `Ok`, not as a refusal).
    Other(String),
}

impl ExplainRefusal {
    /// What Vue stores in `explainError` (the raw reason, so the viewer shows it as is).
    pub fn reason(&self) -> &str {
        match self {
            Self::Unsupported => "unsupported",
            Self::Empty => "empty",
            Self::Unsafe => "unsafe",
            Self::Other(reason) => reason,
        }
    }

    /// `explainReasonMessage` (SE:650-658): the i18n key of the toast.
    pub fn toast_key(&self) -> &'static str {
        match self {
            Self::Unsupported => "explain.unsupported",
            Self::Unsafe => "explain.unsafe",
            Self::Empty | Self::Other(_) => "explain.emptySql",
        }
    }

    fn from_reason(reason: &str) -> Self {
        match reason {
            "unsupported" => Self::Unsupported,
            "empty" => Self::Empty,
            "unsafe" => Self::Unsafe,
            other => Self::Other(other.to_string()),
        }
    }
}

/// One `api.executeQuery` / `api.executeMulti` call of the run.
#[derive(Clone, Debug)]
pub struct ExplainCall {
    pub target: QueryTarget,
    pub sql: String,
    pub execution_id: Option<String>,
    pub client_session: String,
    pub timeout_secs: u64,
    pub mode: Option<QueryExecutionMode>,
    /// Whether `target.catalog` is passed (SQL Server's plan-capture calls pass none).
    pub with_catalog: bool,
}

/// The backend half of an explain run. Every future is `'static` and starts its work when the
/// method is called (not when first polled), so a future that is dropped without being awaited
/// (the detached session close) still does its job.
pub trait ExplainBackend {
    /// `api.buildExplainSql` (sync core call).
    fn build(
        &self,
        db_type: &str,
        sql: &str,
        format: Option<ExplainFormat>,
        analyze: bool,
    ) -> Result<String, ExplainRefusal>;
    /// R12: `connectionStore.ensureConnected`.
    fn ensure_connected(&self, connection_id: &str) -> BoxFuture<'static, Result<(), String>>;
    fn execute_query(&self, call: ExplainCall) -> BoxFuture<'static, Result<QueryResult, String>>;
    fn execute_multi(&self, call: ExplainCall) -> BoxFuture<'static, Result<Vec<ExecuteMultiResult>, String>>;
    /// `api.getExplainInfo(..., "explain")` (Oracle).
    fn agent_explain(&self, target: &QueryTarget, sql: &str) -> BoxFuture<'static, Result<String, String>>;
    fn close_session(&self, target: &QueryTarget, client_session: &str) -> BoxFuture<'static, ()>;
    fn cancel(&self, execution_id: &str) -> BoxFuture<'static, Result<bool, String>>;
}

/// Runs `future` on the dbx-core runtime. It is spawned right away; the returned future only
/// waits for its answer.
fn on_core<T: Send + 'static>(
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> BoxFuture<'static, Result<T, String>> {
    match services::runtime() {
        Ok(runtime) => {
            let handle = runtime.spawn(future);
            Box::pin(async move { handle.await.map_err(|error| format!("dbx-core task failed: {error}")) })
        }
        Err(error) => Box::pin(async move { Err(error) }),
    }
}

/// `api.buildExplainSql` over `dbx_core::query_execution_sql::build_explain_sql` (the sync core call).
pub fn build_explain(
    db_type: &str,
    sql: &str,
    format: Option<ExplainFormat>,
    analyze: bool,
) -> Result<String, ExplainRefusal> {
    let database_type: Option<DatabaseType> = serde_json::from_value(Value::String(db_type.to_string())).ok();
    let built = build_explain_sql(ExplainSqlOptions {
        database_type,
        format,
        analyze: analyze.then_some(true),
        sql: sql.to_string(),
    });
    if built.ok {
        Ok(built.sql.unwrap_or_default())
    } else {
        Err(ExplainRefusal::from_reason(built.reason.as_deref().unwrap_or("unsupported")))
    }
}

/// The production backend: `dbx-app` / `dbx-core` calls through the query `Executor`.
pub struct CoreExplainBackend {
    executor: Executor,
}

impl CoreExplainBackend {
    pub fn new(executor: Executor) -> Self {
        Self { executor }
    }

    /// The database a client-session pool is keyed by (`query_session_database` of the Tauri
    /// `close_client_connection_session` command).
    fn session_database<'a>(database: &'a str, catalog: Option<&str>) -> Option<&'a str> {
        if database.trim().is_empty() || catalog.is_some() {
            None
        } else {
            Some(database)
        }
    }

    /// Scrubs the connection's secrets from an error text (`Executor::scrub_error`).
    fn scrubbed<T: Send + 'static>(
        &self,
        connection_id: &str,
        outcome: BoxFuture<'static, Result<Result<T, String>, String>>,
    ) -> BoxFuture<'static, Result<T, String>> {
        let (executor, connection_id) = (self.executor.clone(), connection_id.to_string());
        Box::pin(async move {
            match outcome.await.and_then(|inner| inner) {
                Ok(value) => Ok(value),
                Err(text) => Err(executor.scrub_error(&connection_id, text).await),
            }
        })
    }
}

impl ExplainBackend for CoreExplainBackend {
    fn build(
        &self,
        db_type: &str,
        sql: &str,
        format: Option<ExplainFormat>,
        analyze: bool,
    ) -> Result<String, ExplainRefusal> {
        build_explain(db_type, sql, format, analyze)
    }

    fn ensure_connected(&self, connection_id: &str) -> BoxFuture<'static, Result<(), String>> {
        let (executor, id) = (self.executor.clone(), connection_id.to_string());
        // Scrubbed like the query calls: the error is shown and toasted.
        Box::pin(async move {
            match executor.ensure_connected(&id).await {
                Ok(()) => Ok(()),
                Err(text) => Err(executor.scrub_error(&id, text).await),
            }
        })
    }

    fn execute_query(&self, call: ExplainCall) -> BoxFuture<'static, Result<QueryResult, String>> {
        let state = self.executor.state().clone();
        let connection_id = call.target.connection_id.clone();
        let request = dbx_app::query::ExecuteQueryRequest {
            connection_id: call.target.connection_id,
            database: call.target.database,
            sql: call.sql,
            schema: call.target.schema,
            catalog: if call.with_catalog { call.target.catalog } else { None },
            execution_id: call.execution_id,
            client_session_id: Some(call.client_session),
            timeout_secs: Some(call.timeout_secs),
            execution_mode: call.mode,
            ..Default::default()
        };
        let outcome = on_core(async move {
            dbx_app::query::execute_query(&state, request)
                .await
                .map_err(|error| error_message(&BackendErrorOrString::Structured(error)))
        });
        self.scrubbed(&connection_id, outcome)
    }

    fn execute_multi(&self, call: ExplainCall) -> BoxFuture<'static, Result<Vec<ExecuteMultiResult>, String>> {
        let state = self.executor.state().clone();
        let connection_id = call.target.connection_id.clone();
        let request = dbx_app::query::ExecuteMultiRequest {
            connection_id: call.target.connection_id,
            database: call.target.database,
            sql: call.sql,
            schema: call.target.schema,
            catalog: if call.with_catalog { call.target.catalog } else { None },
            execution_id: call.execution_id,
            client_session_id: Some(call.client_session),
            timeout_secs: Some(call.timeout_secs),
            execution_mode: call.mode,
            ..Default::default()
        };
        let outcome = on_core(async move {
            dbx_app::query::execute_multi(&state, request, Arc::new(dbx_app::events::NoopEventSink))
                .await
                .map_err(|error| error_message(&BackendErrorOrString::Structured(error)))
        });
        self.scrubbed(&connection_id, outcome)
    }

    fn agent_explain(&self, target: &QueryTarget, sql: &str) -> BoxFuture<'static, Result<String, String>> {
        let state = self.executor.state().clone();
        let (target, sql) = (target.clone(), sql.to_string());
        let connection_id = target.connection_id.clone();
        let outcome = on_core(async move {
            dbx_core::agent_explain::get_agent_explain_info_core(
                &state,
                &target.connection_id,
                Some(&target.database),
                target.schema.as_deref(),
                &sql,
                Some("explain"),
            )
            .await
        });
        self.scrubbed(&connection_id, outcome)
    }

    fn close_session(&self, target: &QueryTarget, client_session: &str) -> BoxFuture<'static, ()> {
        let state = self.executor.state().clone();
        let (target, session) = (target.clone(), client_session.to_string());
        let closing = on_core(async move {
            let database = Self::session_database(&target.database, target.catalog.as_deref());
            // Failures are only logged in Vue (`closeClientSessionId`).
            let _ = state.close_client_session_pool(&target.connection_id, database, &session).await;
        });
        Box::pin(async move {
            let _ = closing.await;
        })
    }

    fn cancel(&self, execution_id: &str) -> BoxFuture<'static, Result<bool, String>> {
        let (executor, id) = (self.executor.clone(), execution_id.to_string());
        Box::pin(async move { executor.cancel(&id).await })
    }
}

/// Where the run reads and writes the tab (`tabs.find(id)`). A tab that is gone is never current.
pub trait ExplainSink {
    fn is_current(&mut self, execution_id: &str) -> bool;
    fn update(&mut self, f: &mut dyn FnMut(&mut ExplainState));
}

#[derive(Clone, Debug)]
pub struct ExplainRequest {
    pub tab_id: String,
    pub target: QueryTarget,
    /// The effective database type.
    pub db_type: String,
    pub sql: String,
    pub mode: ExplainMode,
    pub timeout_secs: u64,
    pub execution_id: String,
}

/// `tabClientSessionId(tab, "explain")` (`<tab>:explain`), with `:<id>` for a per-execution session.
pub fn explain_session_id(tab_id: &str, execution_id: Option<&str>) -> String {
    match execution_id {
        Some(id) => format!("{tab_id}:explain:{id}"),
        None => format!("{tab_id}:explain"),
    }
}

/// Writes through `f` only while `execution_id` is current.
fn write(sink: &mut dyn ExplainSink, id: &str, mut f: impl FnMut(&mut ExplainState)) -> bool {
    if sink.is_current(id) {
        sink.update(&mut f);
        true
    } else {
        false
    }
}

/// `current.isExplaining = false; current.explainExecutionId = undefined`.
fn finish(sink: &mut dyn ExplainSink, id: &str) {
    write(sink, id, |state| {
        state.explaining = false;
        state.execution_id = None;
    });
}

/// A refusal or a failure before any plan: the reason becomes the error text.
fn refuse(sink: &mut dyn ExplainSink, id: &str, reason: &ExplainRefusal) {
    write(sink, id, |state| {
        state.explaining = false;
        state.execution_id = None;
        state.set_plan(None);
        state.error = Some(reason.reason().to_string());
    });
}

/// `current.explainPlan = undefined; current.explainError = message`.
fn fail_plan(sink: &mut dyn ExplainSink, id: &str, message: &str) {
    write(sink, id, |state| {
        state.set_plan(None);
        state.error = Some(message.to_string());
    });
}

/// `if (current?.explainClientSessionId === clientSessionId) ... = undefined`: only this run's own id.
fn release_session(sink: &mut dyn ExplainSink, session: &str) {
    sink.update(&mut |state| {
        if state.client_session.as_deref() == Some(session) {
            state.client_session = None;
        }
    });
}

fn call_for(
    req: &ExplainRequest,
    sql: &str,
    execution_id: Option<&str>,
    session: &str,
    mode: Option<QueryExecutionMode>,
    with_catalog: bool,
) -> ExplainCall {
    ExplainCall {
        target: req.target.clone(),
        sql: sql.to_string(),
        execution_id: execution_id.map(str::to_string),
        client_session: session.to_string(),
        timeout_secs: req.timeout_secs,
        mode,
        with_catalog,
    }
}

/// `explainTabSql` (QS:6951-7291) after `begin`. `Ok(sql)` is `{ ok: true, sql }`, `Err` is
/// `{ ok: false, reason }`. Every `await` of a backend call runs on the dbx-core runtime (inside the
/// backend); only the writes into the tab happen on the caller's thread.
pub async fn run_explain(
    req: ExplainRequest,
    backend: Rc<dyn ExplainBackend>,
    sink: &mut dyn ExplainSink,
) -> Result<String, ExplainRefusal> {
    let id = req.execution_id.clone();

    // R3: Doris, Dameng and QuestDB have no plan parser in Lite; refused before any backend call.
    if SKIPPED_EXPLAIN_TYPES.contains(&req.db_type.as_str()) {
        let refusal = ExplainRefusal::Unsupported;
        refuse(sink, &id, &refusal);
        return Err(refusal);
    }

    match req.db_type.as_str() {
        "oracle" => run_oracle(&req, &*backend, sink).await,
        "mysql" => run_mysql(&req, &*backend, sink).await,
        "sqlserver" => run_sql_server(&req, &*backend, sink).await,
        _ => run_other(&req, &*backend, sink).await,
    }
}

/// R12: a restored tab may not be connected yet. Each branch calls this after `buildExplainSql` has
/// accepted the SQL, because `empty`, `unsafe` and `unsupported` are answered without a connection (a
/// connect that could time out never delays them). A connect failure is not a refusal: as in Vue's
/// `try/catch` it becomes the plan error, and the run returns `Ok` so the surface toasts that error
/// (SE:677-680) instead of "No SQL to explain". False when the run must stop (failed or superseded).
async fn connect(req: &ExplainRequest, backend: &dyn ExplainBackend, sink: &mut dyn ExplainSink) -> bool {
    let id = req.execution_id.as_str();
    if let Err(message) = backend.ensure_connected(&req.target.connection_id).await {
        refuse(sink, id, &ExplainRefusal::Other(message));
        return false;
    }
    sink.is_current(id)
}

/// QS:6980-7036 (Oracle; the Dameng half is a skipped type).
async fn run_oracle(
    req: &ExplainRequest,
    backend: &dyn ExplainBackend,
    sink: &mut dyn ExplainSink,
) -> Result<String, ExplainRefusal> {
    let id = req.execution_id.as_str();
    let built = match backend.build("oracle", &req.sql, None, false) {
        Ok(sql) => sql,
        Err(refusal) => {
            refuse(sink, id, &refusal);
            return Err(refusal);
        }
    };
    if !connect(req, backend, sink).await {
        return Ok(String::new());
    }
    // The agent explains the source SQL, not the built `EXPLAIN PLAN FOR` (QS:7009).
    match backend.agent_explain(&req.target, &req.sql).await {
        Ok(text) => {
            write(sink, id, |state| {
                if text.is_empty() {
                    state.set_plan(None);
                    state.error = Some(NO_PLAN_RETURNED.to_string());
                } else {
                    state.set_plan(Some(Rc::new(parse_oracle_explain_text(&text))));
                    state.explain_sql = Some(built.clone());
                    state.error = None;
                }
            });
        }
        // Backend rejections carry the real ORA/agent diagnostic (QS:7022-7024).
        Err(message) => fail_plan(sink, id, &message),
    }
    finish(sink, id);
    Ok(built)
}

/// QS:7038-7160 (MySQL): the traditional table, then the JSON plan, on one session.
async fn run_mysql(
    req: &ExplainRequest,
    backend: &dyn ExplainBackend,
    sink: &mut dyn ExplainSink,
) -> Result<String, ExplainRefusal> {
    let id = req.execution_id.as_str();
    let table_built = backend.build("mysql", &req.sql, Some(ExplainFormat::Standard), false);
    let json_built = backend.build("mysql", &req.sql, Some(ExplainFormat::Json), false);
    let (mut table_sql, json_sql) = match (table_built, json_built) {
        (Ok(table), Ok(json)) => (table, json),
        (Err(refusal), _) | (_, Err(refusal)) => {
            refuse(sink, id, &refusal);
            return Err(refusal);
        }
    };

    if !connect(req, backend, sink).await {
        return Ok(String::new());
    }
    let session = explain_session_id(&req.tab_id, Some(id));
    {
        let (table_sql, session) = (table_sql.clone(), session.clone());
        write(sink, id, move |state| {
            state.table_sql = Some(table_sql.clone());
            state.explain_sql = None;
            state.client_session = Some(session.clone());
        });
    }

    let mut json_phase = false;
    let answered_sql = async {
        let mut table_result: Option<QueryResult> = None;
        let mut table_error: Option<String> = None;
        let mut json_supported: Option<bool> = None;
        let call = |sql: &str| call_for(req, sql, Some(id), &session, None, true);

        match backend.execute_query(call(&table_sql)).await {
            Ok(result) => table_result = Some(result),
            Err(error) => {
                let hint = mysql_explain_compatibility_hint(&error, &table_sql);
                json_supported = hint.as_ref().map(|hint| hint.supports_json);
                let fallback = hint.and_then(|hint| hint.fallback_sql);
                match fallback {
                    // The fallback only starts while the run is still current (QS:7083).
                    Some(fallback_sql) if sink.is_current(id) => {
                        table_sql = fallback_sql;
                        let shown = table_sql.clone();
                        write(sink, id, |state| state.table_sql = Some(shown.clone()));
                        match backend.execute_query(call(&table_sql)).await {
                            Ok(result) => table_result = Some(result),
                            Err(fallback_error) => table_error = Some(fallback_error),
                        }
                    }
                    _ => table_error = Some(error),
                }
            }
        }

        let have_table = table_result.is_some();
        let table_result = table_result.map(Rc::new);
        write(sink, id, |state| {
            if let Some(result) = &table_result {
                state.table_result = Some(result.clone());
                state.table_error = None;
            } else if let Some(error) = &table_error {
                state.table_result = None;
                state.table_error = Some(error.clone());
            }
        });

        // A canceled or superseded standard request starts neither a fallback nor the JSON request.
        if !sink.is_current(id) {
            return table_sql.clone();
        }

        // ADB MySQL names its accepted formats in the first error: no second invalid request.
        if json_supported == Some(false) {
            write(sink, id, |state| {
                state.set_plan(None);
                state.error = if have_table { None } else { table_error.clone() };
            });
            return table_sql.clone();
        }

        json_phase = true;
        write(sink, id, |state| state.explain_sql = Some(json_sql.clone()));
        match backend.execute_query(call(&json_sql)).await {
            Ok(result) => {
                write(sink, id, |state| {
                    state.set_plan(Some(Rc::new(parse_json_explain(ExplainDbType::Mysql, &result))));
                    state.error = None;
                });
            }
            Err(error) => {
                write(sink, id, |state| {
                    state.set_plan(None);
                    // A usable tabular plan stays visible when the server explicitly rejects JSON.
                    let rejected =
                        mysql_explain_compatibility_hint(&error, &json_sql).is_some_and(|hint| !hint.supports_json);
                    state.error = if rejected && have_table { None } else { Some(error.clone()) };
                });
            }
        }
        table_sql.clone()
    }
    .await;

    // finally (QS:7140-7158)
    finish(sink, id);
    release_session(sink, &session);
    // `void closeClientSessionId(...)`: started now, never awaited.
    drop(backend.close_session(&req.target, &session));
    Ok(if json_phase { json_sql } else { answered_sql })
}

/// QS:7162-7246 (SQL Server): plan capture ON, the source SQL, plan capture OFF, on one session.
async fn run_sql_server(
    req: &ExplainRequest,
    backend: &dyn ExplainBackend,
    sink: &mut dyn ExplainSink,
) -> Result<String, ExplainRefusal> {
    let id = req.execution_id.as_str();
    // The Autotrace toggle asks for the actual plan (STATISTICS XML runs the statement).
    let actual = req.mode == ExplainMode::Autotrace;
    let (capture_on, capture_off) = if actual {
        ("SET STATISTICS XML ON;", "SET STATISTICS XML OFF;")
    } else {
        ("SET SHOWPLAN_XML ON;", "SET SHOWPLAN_XML OFF;")
    };
    let built = if actual {
        backend.build("sqlserver", &req.sql, Some(ExplainFormat::Json), true)
    } else {
        backend.build("sqlserver", &req.sql, None, false)
    };
    let built = match built {
        Ok(sql) => sql,
        Err(refusal) => {
            refuse(sink, id, &refusal);
            return Err(refusal);
        }
    };

    if !connect(req, backend, sink).await {
        return Ok(String::new());
    }
    let session = explain_session_id(&req.tab_id, Some(id));
    {
        let (built, session) = (built.clone(), session.clone());
        write(sink, id, move |state| {
            state.explain_sql = Some(built.clone());
            state.client_session = Some(session.clone());
        });
    }

    let mut capture_enabled = false;
    let outcome: Result<(), String> = async {
        // No catalog on any of the three calls (QS:7200-7219).
        let simple = |sql: &str, execution_id: Option<&str>| {
            call_for(req, sql, execution_id, &session, Some(QueryExecutionMode::Simple), false)
        };
        backend.execute_query(simple(capture_on, Some(id))).await?;
        capture_enabled = true;
        if !sink.is_current(id) {
            return Ok(());
        }
        let results = backend.execute_multi(simple(&req.sql, Some(id))).await?;
        if sink.is_current(id) {
            match sql_server_explain_result(&results) {
                SqlServerExplainOutcome::Error(message) => fail_plan(sink, id, &message),
                SqlServerExplainOutcome::Plan(at) => match parse_sql_server_explain(&results[at].result) {
                    Ok(plan) => {
                        let plan = Rc::new(plan);
                        write(sink, id, |state| {
                            state.set_plan(Some(plan.clone()));
                            state.error = None;
                        });
                    }
                    Err(message) => fail_plan(sink, id, &message),
                },
            }
        }
        Ok(())
    }
    .await;
    if let Err(message) = outcome {
        fail_plan(sink, id, &message);
    }

    // finally (QS:7222-7243): OFF only when ON succeeded, with no execution id and a short timeout.
    if capture_enabled {
        let mut off = call_for(req, capture_off, None, &session, Some(QueryExecutionMode::Simple), false);
        off.timeout_secs = if req.timeout_secs > 0 { req.timeout_secs.min(5) } else { 5 };
        // A failed OFF is only logged in Vue.
        let _ = backend.execute_query(off).await;
    }
    finish(sink, id);
    release_session(sink, &session);
    backend.close_session(&req.target, &session).await;
    Ok(built)
}

/// QS:7248-7290: PostgreSQL (plain or ANALYZE) and every other type `build_explain_sql` accepts.
async fn run_other(
    req: &ExplainRequest,
    backend: &dyn ExplainBackend,
    sink: &mut dyn ExplainSink,
) -> Result<String, ExplainRefusal> {
    let id = req.execution_id.as_str();
    let analyze = req.db_type == "postgres" && req.mode == ExplainMode::Autotrace;
    let built = if analyze {
        backend.build(&req.db_type, &req.sql, Some(ExplainFormat::Json), true)
    } else {
        backend.build(&req.db_type, &req.sql, None, false)
    };
    let built = match built {
        Ok(sql) => sql,
        Err(refusal) => {
            refuse(sink, id, &refusal);
            return Err(refusal);
        }
    };
    // `build_explain_sql` accepts only the four Lite types here (R3 removed the rest).
    let Some(plan_type) = ExplainDbType::from_effective(&req.db_type) else {
        let refusal = ExplainRefusal::Unsupported;
        refuse(sink, id, &refusal);
        return Err(refusal);
    };

    if !connect(req, backend, sink).await {
        return Ok(String::new());
    }
    let session =
        if analyze { explain_session_id(&req.tab_id, Some(id)) } else { explain_session_id(&req.tab_id, None) };
    {
        let (built, session) = (built.clone(), session.clone());
        write(sink, id, move |state| {
            state.explain_sql = Some(built.clone());
            if analyze {
                state.client_session = Some(session.clone());
            }
        });
    }

    let mode = analyze.then_some(QueryExecutionMode::PostgresReadOnlyTransaction);
    match backend.execute_query(call_for(req, &built, Some(id), &session, mode, true)).await {
        Ok(result) => {
            write(sink, id, |state| {
                state.set_plan(Some(Rc::new(parse_json_explain(plan_type, &result))));
                state.error = None;
            });
        }
        Err(message) => fail_plan(sink, id, &message),
    }

    finish(sink, id);
    release_session(sink, &session);
    let closing = backend.close_session(&req.target, &session);
    if analyze {
        closing.await;
    }
    Ok(built)
}
