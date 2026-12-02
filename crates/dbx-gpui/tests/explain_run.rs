//! The explain run (plan P4.1 Task 5) over a fake `ExplainBackend`: the per-type branches of
//! `explainTabSql` (`queryStore.ts:6951-7291`), sessions, cancel and stale answers. The Vue specs
//! are `queryStore.{postgres,mysql,oracle,sqlserver}Explain.spec.ts`. No network, no runtime: the
//! fake answers with ready futures and `futures::executor::block_on` drives the run.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use dbx_core::db::QueryResult;
use dbx_core::query::{ExecuteMultiResult, QueryExecutionMode};
use dbx_core::query_execution_sql::ExplainFormat;
use dbx_gpui::explain::run::{
    build_explain, explain_session_id, run_explain, ExplainBackend, ExplainCall, ExplainRefusal, ExplainRequest,
    ExplainSink,
};
use dbx_gpui::explain::state::{ExplainMode, ExplainState};
use dbx_gpui::query::executor::QueryTarget;
use futures::future::BoxFuture;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct CallRec {
    sql: String,
    execution_id: Option<String>,
    session: String,
    mode: Option<QueryExecutionMode>,
    catalog: bool,
    timeout: u64,
    database: String,
    schema: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Rec {
    Build { db: String, format: Option<ExplainFormat>, analyze: bool },
    Ensure(String),
    Query(CallRec),
    Multi(CallRec),
    Agent { sql: String },
    Close { session: String, database: String },
    Cancel(String),
}

fn call_rec(call: &ExplainCall) -> CallRec {
    CallRec {
        sql: call.sql.clone(),
        execution_id: call.execution_id.clone(),
        session: call.client_session.clone(),
        mode: call.mode,
        catalog: call.with_catalog,
        timeout: call.timeout_secs,
        database: call.target.database.clone(),
        schema: call.target.schema.clone(),
    }
}

type Hook = Box<dyn FnMut(usize)>;

struct Fake {
    log: RefCell<Vec<Rec>>,
    queries: RefCell<VecDeque<Result<QueryResult, String>>>,
    multis: RefCell<VecDeque<Result<Vec<ExecuteMultiResult>, String>>>,
    agent: RefCell<Option<Result<String, String>>>,
    ensure: Result<(), String>,
    /// Runs when `execute_query` is called (0-based call index), before its answer is returned.
    hook: RefCell<Option<Hook>>,
    queries_seen: RefCell<usize>,
    /// How many `close_session` futures were polled (awaited), as opposed to dropped.
    closes_awaited: Arc<AtomicUsize>,
}

impl Fake {
    fn new() -> Self {
        Self {
            log: RefCell::new(Vec::new()),
            queries: RefCell::new(VecDeque::new()),
            multis: RefCell::new(VecDeque::new()),
            agent: RefCell::new(None),
            ensure: Ok(()),
            hook: RefCell::new(None),
            queries_seen: RefCell::new(0),
            closes_awaited: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn query(self, answer: Result<QueryResult, String>) -> Self {
        self.queries.borrow_mut().push_back(answer);
        self
    }

    fn multi(self, answer: Result<Vec<ExecuteMultiResult>, String>) -> Self {
        self.multis.borrow_mut().push_back(answer);
        self
    }

    fn agent(self, answer: Result<String, String>) -> Self {
        *self.agent.borrow_mut() = Some(answer);
        self
    }

    fn on_query(self, hook: impl FnMut(usize) + 'static) -> Self {
        *self.hook.borrow_mut() = Some(Box::new(hook));
        self
    }

    fn log(&self) -> Vec<Rec> {
        self.log.borrow().clone()
    }

    fn queries_logged(&self) -> Vec<CallRec> {
        self.log().into_iter().filter_map(|rec| if let Rec::Query(call) = rec { Some(call) } else { None }).collect()
    }

    fn multis_logged(&self) -> Vec<CallRec> {
        self.log().into_iter().filter_map(|rec| if let Rec::Multi(call) = rec { Some(call) } else { None }).collect()
    }

    fn closes(&self) -> Vec<String> {
        self.log()
            .into_iter()
            .filter_map(|rec| if let Rec::Close { session, .. } = rec { Some(session) } else { None })
            .collect()
    }

    fn builds(&self) -> Vec<(String, Option<ExplainFormat>, bool)> {
        self.log()
            .into_iter()
            .filter_map(
                |rec| if let Rec::Build { db, format, analyze } = rec { Some((db, format, analyze)) } else { None },
            )
            .collect()
    }
}

impl ExplainBackend for Fake {
    fn build(
        &self,
        db_type: &str,
        sql: &str,
        format: Option<ExplainFormat>,
        analyze: bool,
    ) -> Result<String, ExplainRefusal> {
        self.log.borrow_mut().push(Rec::Build { db: db_type.to_string(), format, analyze });
        build_explain(db_type, sql, format, analyze)
    }

    fn ensure_connected(&self, connection_id: &str) -> BoxFuture<'static, Result<(), String>> {
        self.log.borrow_mut().push(Rec::Ensure(connection_id.to_string()));
        Box::pin(std::future::ready(self.ensure.clone()))
    }

    fn execute_query(&self, call: ExplainCall) -> BoxFuture<'static, Result<QueryResult, String>> {
        self.log.borrow_mut().push(Rec::Query(call_rec(&call)));
        let index = {
            let mut seen = self.queries_seen.borrow_mut();
            *seen += 1;
            *seen - 1
        };
        if let Some(hook) = self.hook.borrow_mut().as_mut() {
            hook(index);
        }
        let answer = self.queries.borrow_mut().pop_front().unwrap_or_else(|| Ok(result(json!({}))));
        Box::pin(std::future::ready(answer))
    }

    fn execute_multi(&self, call: ExplainCall) -> BoxFuture<'static, Result<Vec<ExecuteMultiResult>, String>> {
        self.log.borrow_mut().push(Rec::Multi(call_rec(&call)));
        let answer = self.multis.borrow_mut().pop_front().unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(std::future::ready(answer))
    }

    fn agent_explain(&self, _target: &QueryTarget, sql: &str) -> BoxFuture<'static, Result<String, String>> {
        self.log.borrow_mut().push(Rec::Agent { sql: sql.to_string() });
        let answer = self.agent.borrow().clone().unwrap_or_else(|| Ok(String::new()));
        Box::pin(std::future::ready(answer))
    }

    fn close_session(&self, target: &QueryTarget, client_session: &str) -> BoxFuture<'static, ()> {
        self.log
            .borrow_mut()
            .push(Rec::Close { session: client_session.to_string(), database: target.database.clone() });
        let polled = self.closes_awaited.clone();
        Box::pin(async move {
            polled.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn cancel(&self, execution_id: &str) -> BoxFuture<'static, Result<bool, String>> {
        self.log.borrow_mut().push(Rec::Cancel(execution_id.to_string()));
        Box::pin(std::future::ready(Ok(true)))
    }
}

/// The tab: `tabs.find(id)` over one shared state.
#[derive(Clone)]
struct TabSink(Rc<RefCell<ExplainState>>);

impl ExplainSink for TabSink {
    fn is_current(&mut self, execution_id: &str) -> bool {
        self.0.borrow().is_current(execution_id)
    }
    fn update(&mut self, f: &mut dyn FnMut(&mut ExplainState)) {
        f(&mut self.0.borrow_mut());
    }
}

fn result(value: Value) -> QueryResult {
    let mut base = json!({"columns": [], "rows": [], "affected_rows": 0, "execution_time_ms": 1});
    for (key, item) in value.as_object().cloned().unwrap_or_default() {
        base[key] = item;
    }
    serde_json::from_value(base).expect("query result")
}

fn plan_result(plan_json: &str) -> QueryResult {
    result(json!({"columns": ["QUERY PLAN"], "rows": [[plan_json]]}))
}

const PG_PLAN: &str =
    r#"[{"Plan":{"Node Type":"Sort","Startup Cost":1.0,"Total Cost":10.5,"Plan Rows":5,"Plan Width":8}}]"#;
const MYSQL_PLAN: &str = r#"{"query_block":{"select_id":1,"table":{"table_name":"t","access_type":"ALL"}}}"#;
const ADB_ERROR: &str = "TRADITIONAL is an INVALID EXPLAIN option, valid options are: [TEXT, GRAPHVIZ, DETAIL, SIMPLE]";
const JSON_REJECTED: &str = "JSON is an INVALID EXPLAIN option, valid options are: [TEXT, GRAPHVIZ, DETAIL, SIMPLE]";
const SHOWPLAN: &str = r#"<ShowPlanXML><RelOp NodeId="0" PhysicalOp="Sort" LogicalOp="Sort"/></ShowPlanXML>"#;

fn multi_result(value: QueryResult, execution_error: bool) -> ExecuteMultiResult {
    ExecuteMultiResult {
        result: value,
        large_value_cells: Vec::new(),
        execution_error,
        statement_index: None,
        error: None,
        server_message: false,
        manual_transaction_proven_read_only: false,
        manual_transaction_no_statement: false,
    }
}

fn showplan_result() -> ExecuteMultiResult {
    multi_result(result(json!({"columns": ["plan"], "rows": [[SHOWPLAN]]})), false)
}

fn target() -> QueryTarget {
    QueryTarget {
        connection_id: "c1".into(),
        database: "shop".into(),
        schema: Some("public".into()),
        catalog: Some("cat".into()),
    }
}

fn request(db: &str, sql: &str, mode: ExplainMode) -> ExplainRequest {
    ExplainRequest {
        tab_id: "t1".into(),
        target: target(),
        db_type: db.into(),
        sql: sql.into(),
        mode,
        timeout_secs: 30,
        execution_id: "x1".into(),
    }
}

struct Out {
    outcome: Result<String, ExplainRefusal>,
    state: ExplainState,
}

/// `begin` then `run_explain`, the way the surface starts a run.
fn run_with(fake: &Rc<Fake>, state: &Rc<RefCell<ExplainState>>, req: ExplainRequest) -> Out {
    state.borrow_mut().begin(req.execution_id.clone(), &req.sql);
    let mut sink = TabSink(state.clone());
    let outcome = futures::executor::block_on(run_explain(req, fake.clone() as Rc<dyn ExplainBackend>, &mut sink));
    Out { outcome, state: state.borrow().clone() }
}

fn run(db: &str, sql: &str, mode: ExplainMode, fake: Fake) -> (Out, Rc<Fake>) {
    let fake = Rc::new(fake);
    let state = Rc::new(RefCell::new(ExplainState::default()));
    let out = run_with(&fake, &state, request(db, sql, mode));
    (out, fake)
}

fn assert_idle(state: &ExplainState) {
    assert!(!state.explaining, "explaining flag must be cleared");
    assert_eq!(state.execution_id, None, "execution id must be cleared");
    assert_eq!(state.client_session, None, "per-execution session must be released");
}

// ---------------------------------------------------------------------------------------------
// PostgreSQL (queryStore.postgresExplain.spec.ts)
// ---------------------------------------------------------------------------------------------

#[test]
fn pg_autotrace_requests_analyze() {
    // :72-77
    let (_, fake) =
        run("postgres", "SELECT * FROM orders", ExplainMode::Autotrace, Fake::new().query(Ok(plan_result(PG_PLAN))));
    assert_eq!(fake.builds(), vec![("postgres".to_string(), Some(ExplainFormat::Json), true)]);
}

#[test]
fn pg_plain_by_default() {
    // :79-91
    for mode in [ExplainMode::Explain] {
        let (out, fake) = run("postgres", "SELECT * FROM orders", mode, Fake::new().query(Ok(plan_result(PG_PLAN))));
        assert_eq!(fake.builds(), vec![("postgres".to_string(), None, false)]);
        let queries = fake.queries_logged();
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].session, "t1:explain");
        assert_eq!(queries[0].mode, None);
        assert_eq!(queries[0].execution_id.as_deref(), Some("x1"));
        assert_eq!(queries[0].sql, "EXPLAIN (FORMAT JSON) SELECT * FROM orders");
        assert!(queries[0].catalog);
        assert_eq!(queries[0].timeout, 30);
        assert_eq!(queries[0].database, "shop");
        assert_eq!(queries[0].schema.as_deref(), Some("public"));
        // The fixed session is closed detached: called, never awaited.
        assert_eq!(fake.closes(), vec!["t1:explain".to_string()]);
        assert_eq!(fake.closes_awaited.load(Ordering::SeqCst), 0);
        assert_idle(&out.state);
        // The plain session is not a per-execution session, so the tab keeps no handle on it.
        assert_eq!(out.state.client_session, None);
    }
}

#[test]
fn pg_analyze_runs_built_sql_in_read_only_mode_and_parses() {
    // :93-114
    let (out, fake) =
        run("postgres", "SELECT * FROM orders", ExplainMode::Autotrace, Fake::new().query(Ok(plan_result(PG_PLAN))));
    let queries = fake.queries_logged();
    assert_eq!(queries.len(), 1);
    assert_eq!(queries[0].sql, "EXPLAIN (ANALYZE, FORMAT JSON) SELECT * FROM orders");
    assert_eq!(queries[0].mode, Some(QueryExecutionMode::PostgresReadOnlyTransaction));
    assert_eq!(queries[0].session, explain_session_id("t1", Some("x1")));
    assert_eq!(queries[0].session, "t1:explain:x1");
    // The per-execution session is closed and the close is awaited.
    assert_eq!(fake.closes(), vec!["t1:explain:x1".to_string()]);
    assert_eq!(fake.closes_awaited.load(Ordering::SeqCst), 1);
    assert_eq!(out.outcome.as_deref(), Ok("EXPLAIN (ANALYZE, FORMAT JSON) SELECT * FROM orders"));
    let plan = out.state.plan.as_ref().expect("plan");
    assert_eq!(plan.nodes[0].node_type, "Sort");
    assert_eq!(out.state.explain_sql.as_deref(), Some("EXPLAIN (ANALYZE, FORMAT JSON) SELECT * FROM orders"));
    assert_eq!(out.state.error, None);
    assert_idle(&out.state);
}

#[test]
fn pg_analyze_error_surfaces() {
    // :116-127: a build refusal ("unsafe": ANALYZE would execute a write) runs nothing.
    let (out, fake) = run("postgres", "DELETE FROM orders", ExplainMode::Autotrace, Fake::new());
    assert!(fake.queries_logged().is_empty());
    assert!(fake.closes().is_empty());
    assert_eq!(out.outcome, Err(ExplainRefusal::Unsafe));
    assert_eq!(out.state.plan.as_ref().map(|_| ()), None);
    assert_eq!(out.state.error.as_deref(), Some("unsafe"));
    assert_idle(&out.state);
}

#[test]
fn pg_analyze_closes_session_after_error() {
    // :129-143
    let (out, fake) =
        run("postgres", "SELECT * FROM orders", ExplainMode::Autotrace, Fake::new().query(Err("query failed".into())));
    let session = fake.queries_logged()[0].session.clone();
    assert_eq!(fake.closes(), vec![session]);
    assert_eq!(fake.closes_awaited.load(Ordering::SeqCst), 1);
    assert!(out.state.plan.is_none());
    assert_eq!(out.state.error.as_deref(), Some("query failed"));
    assert_idle(&out.state);
}

#[test]
fn analyze_flag_only_for_postgres() {
    // :145-153, adapted: QuestDB is refused by R3, so the shared path is shown with Oracle/MySQL.
    for db in ["oracle", "mysql"] {
        let fake = Fake::new().agent(Ok("Plan hash value: 1".into())).query(Ok(result(json!({}))));
        let (_, fake) = run(db, "SELECT * FROM dual", ExplainMode::Autotrace, fake);
        assert!(fake.builds().iter().all(|(_, _, analyze)| !analyze), "{db} must not request analyze");
    }
}

#[test]
fn resolved_sql_is_wrapped() {
    // :155-175: a statement whose variables were substituted is wrapped like any other.
    let (_, fake) = run("postgres", "SELECT 123", ExplainMode::Explain, Fake::new().query(Ok(plan_result(PG_PLAN))));
    assert_eq!(fake.queries_logged()[0].sql, "EXPLAIN (FORMAT JSON) SELECT 123");
    let (_, fake) = run("postgres", "SELECT 123", ExplainMode::Autotrace, Fake::new().query(Ok(plan_result(PG_PLAN))));
    assert_eq!(fake.builds(), vec![("postgres".to_string(), Some(ExplainFormat::Json), true)]);
    assert_eq!(fake.queries_logged()[0].sql, "EXPLAIN (ANALYZE, FORMAT JSON) SELECT 123");
}

// ---------------------------------------------------------------------------------------------
// MySQL (queryStore.mysqlExplain.spec.ts)
// ---------------------------------------------------------------------------------------------

const MYSQL_SOURCE: &str = "SELECT * FROM t";
const STANDARD_SQL: &str = "EXPLAIN FORMAT=TRADITIONAL SELECT * FROM t";
const JSON_SQL: &str = "EXPLAIN FORMAT=JSON SELECT * FROM t";
const TEXT_SQL: &str = "EXPLAIN FORMAT=TEXT SELECT * FROM t";

fn table_result() -> QueryResult {
    result(json!({"columns": ["id", "select_type"], "rows": [[1, "SIMPLE"]]}))
}

#[test]
fn mysql_standard_then_json_same_execution_and_session() {
    // :120-161
    let fake = Fake::new().query(Ok(table_result())).query(Ok(plan_result(MYSQL_PLAN)));
    let (out, fake) = run("mysql", MYSQL_SOURCE, ExplainMode::Explain, fake);
    assert_eq!(
        fake.builds(),
        vec![
            ("mysql".to_string(), Some(ExplainFormat::Standard), false),
            ("mysql".to_string(), Some(ExplainFormat::Json), false),
        ]
    );
    let queries = fake.queries_logged();
    assert_eq!(queries.len(), 2);
    assert_eq!(queries[0].sql, STANDARD_SQL);
    assert_eq!(queries[1].sql, JSON_SQL);
    for call in &queries {
        assert_eq!(call.execution_id.as_deref(), Some("x1"));
        assert_eq!(call.session, "t1:explain:x1");
        assert_eq!(call.mode, None);
        assert!(call.catalog);
        assert_eq!(call.timeout, 30);
        assert_eq!(call.database, "shop");
        assert_eq!(call.schema.as_deref(), Some("public"));
    }
    assert!(out.state.table_result.is_some());
    assert!(out.state.plan.is_some());
    assert_eq!(out.state.table_sql.as_deref(), Some(STANDARD_SQL));
    assert_eq!(out.state.explain_sql.as_deref(), Some(JSON_SQL));
    assert_eq!(out.outcome.as_deref(), Ok(JSON_SQL));
    assert_idle(&out.state);
    // `void closeClientSessionId`: detached.
    assert_eq!(fake.closes(), vec!["t1:explain:x1".to_string()]);
    assert_eq!(fake.closes_awaited.load(Ordering::SeqCst), 0);
}

#[test]
fn mysql_keeps_json_plan_when_table_fails() {
    // :163-180
    let fake = Fake::new().query(Err("standard EXPLAIN failed".into())).query(Ok(plan_result(MYSQL_PLAN)));
    let (out, fake) = run("mysql", MYSQL_SOURCE, ExplainMode::Explain, fake);
    assert_eq!(fake.queries_logged().len(), 2);
    assert!(out.state.table_result.is_none());
    assert_eq!(out.state.table_error.as_deref(), Some("standard EXPLAIN failed"));
    assert!(out.state.plan.is_some());
    assert_eq!(out.state.error, None);
    assert_idle(&out.state);
}

#[test]
fn mysql_adb_retries_text_and_skips_json() {
    // :182-205
    let fake = Fake::new().query(Err(ADB_ERROR.into())).query(Ok(table_result()));
    let (out, fake) = run("mysql", MYSQL_SOURCE, ExplainMode::Explain, fake);
    let queries = fake.queries_logged();
    assert_eq!(queries.len(), 2, "the JSON request is skipped");
    assert_eq!(queries[0].sql, STANDARD_SQL);
    assert_eq!(queries[1].sql, TEXT_SQL);
    assert_eq!(queries[1].session, queries[0].session);
    assert!(out.state.table_result.is_some());
    assert_eq!(out.state.table_sql.as_deref(), Some(TEXT_SQL));
    assert_eq!(out.state.table_error, None);
    assert!(out.state.plan.is_none());
    assert_eq!(out.state.explain_sql, None);
    assert_eq!(out.state.error, None);
    assert_eq!(out.outcome.as_deref(), Ok(TEXT_SQL));
    assert_idle(&out.state);
}

#[test]
fn mysql_adb_without_a_table_shows_the_table_error() {
    // QS:7101-7107: both table requests failed and JSON is known to be rejected.
    let fake = Fake::new().query(Err(ADB_ERROR.into())).query(Err("text failed".into()));
    let (out, fake) = run("mysql", MYSQL_SOURCE, ExplainMode::Explain, fake);
    assert_eq!(fake.queries_logged().len(), 2);
    assert_eq!(out.state.table_error.as_deref(), Some("text failed"));
    assert_eq!(out.state.error.as_deref(), Some("text failed"));
    assert_idle(&out.state);
}

#[test]
fn mysql_keeps_table_when_json_rejected() {
    // :207-222
    let fake = Fake::new().query(Ok(table_result())).query(Err(JSON_REJECTED.into()));
    let (out, fake) = run("mysql", MYSQL_SOURCE, ExplainMode::Explain, fake);
    assert_eq!(fake.queries_logged().len(), 2);
    assert!(out.state.table_result.is_some());
    assert!(out.state.plan.is_none());
    assert_eq!(out.state.explain_sql.as_deref(), Some(JSON_SQL));
    assert_eq!(out.state.error, None);
    assert_idle(&out.state);
}

#[test]
fn mysql_plain_json_error_shown_even_with_table() {
    // QS:7134-7138: a plain JSON failure is the error even when the table is there.
    let fake = Fake::new().query(Ok(table_result())).query(Err("boom".into()));
    let (out, _) = run("mysql", MYSQL_SOURCE, ExplainMode::Explain, fake);
    assert!(out.state.table_result.is_some());
    assert_eq!(out.state.error.as_deref(), Some("boom"));
}

#[test]
fn mysql_json_error_without_table_is_shown() {
    // QS:7134-7138: the table query fails with a non-hint error, then the JSON query fails too.
    let fake = Fake::new().query(Err("denied".into())).query(Err("boom".into()));
    let (out, _) = run("mysql", MYSQL_SOURCE, ExplainMode::Explain, fake);
    assert!(out.state.table_result.is_none());
    assert_eq!(out.state.table_error.as_deref(), Some("denied"));
    assert_eq!(out.state.error.as_deref(), Some("boom"));
    assert!(out.state.plan.is_none());
    assert_idle(&out.state);
}

#[test]
fn mysql_refusal_clears_loading() {
    // :280-296, adapted: the build is sync here, so a refusal (not a rejection) clears the flags.
    let (out, fake) = run("mysql", "   ", ExplainMode::Explain, Fake::new());
    assert!(fake.queries_logged().is_empty());
    assert_eq!(out.outcome, Err(ExplainRefusal::Empty));
    assert_eq!(out.state.error.as_deref(), Some("empty"));
    assert_idle(&out.state);
    assert!(fake.closes().is_empty(), "no session was opened");
}

// ---------------------------------------------------------------------------------------------
// Oracle (queryStore.oracleExplain.spec.ts)
// ---------------------------------------------------------------------------------------------

#[test]
fn oracle_shows_backend_error() {
    // :57-70
    let fake = Fake::new().agent(Err("ORA-01031: insufficient privileges".into()));
    let (out, _) = run("oracle", "SELECT * FROM DUAL", ExplainMode::Explain, fake);
    assert!(out.state.plan.is_none());
    assert_eq!(out.state.error.as_deref(), Some("ORA-01031: insufficient privileges"));
    assert_idle(&out.state);
}

#[test]
fn oracle_string_agent_error() {
    // :72-81
    let fake = Fake::new().agent(Err("Agent error: DBMS_XPLAN execution failed".into()));
    let (out, _) = run("oracle", "SELECT * FROM DUAL", ExplainMode::Explain, fake);
    assert_eq!(out.state.error.as_deref(), Some("Agent error: DBMS_XPLAN execution failed"));
}

#[test]
fn oracle_empty_plan_message() {
    // :83-93
    let fake = Fake::new().agent(Ok(String::new()));
    let (out, _) = run("oracle", "SELECT * FROM DUAL", ExplainMode::Explain, fake);
    assert_eq!(out.state.error.as_deref(), Some("No explain plan returned"));
    assert!(out.state.plan.is_none());
    assert_idle(&out.state);
}

#[test]
fn oracle_success_sends_source_sql() {
    // :95-111 and QS:7009: the agent gets the source SQL, `explain_sql` is the built one.
    let fake = Fake::new().agent(Ok("Plan hash value: 123".into()));
    let (out, fake) = run("oracle", "SELECT * FROM DUAL", ExplainMode::Explain, fake);
    assert!(fake.log().contains(&Rec::Agent { sql: "SELECT * FROM DUAL".into() }));
    assert!(fake.queries_logged().is_empty());
    assert!(fake.closes().is_empty(), "Oracle uses no explain session");
    let plan = out.state.plan.as_ref().expect("plan");
    assert_eq!(plan.raw, Value::String("Plan hash value: 123".into()));
    assert_eq!(out.state.explain_sql.as_deref(), Some("EXPLAIN PLAN FOR SELECT * FROM DUAL"));
    assert_eq!(out.state.error, None);
    assert_eq!(out.outcome.as_deref(), Ok("EXPLAIN PLAN FOR SELECT * FROM DUAL"));
    assert_idle(&out.state);
}

// ---------------------------------------------------------------------------------------------
// SQL Server (queryStore.sqlserverExplain.spec.ts)
// ---------------------------------------------------------------------------------------------

const SS_SOURCE: &str = "SELECT * FROM orders";

#[test]
fn sqlserver_showplan_isolated_session_closed() {
    // :84-111
    let fake = Fake::new().multi(Ok(vec![showplan_result()]));
    let (out, fake) = run("sqlserver", SS_SOURCE, ExplainMode::Explain, fake);
    let queries = fake.queries_logged();
    let multis = fake.multis_logged();
    assert_eq!(queries.len(), 2);
    assert_eq!(multis.len(), 1);
    assert_eq!(queries[0].sql, "SET SHOWPLAN_XML ON;");
    assert_eq!(multis[0].sql, SS_SOURCE, "the source SQL, not the built one");
    assert_eq!(queries[1].sql, "SET SHOWPLAN_XML OFF;");
    assert_eq!(queries[0].execution_id.as_deref(), Some("x1"));
    assert_eq!(multis[0].execution_id.as_deref(), Some("x1"));
    assert_eq!(queries[1].execution_id, None);
    for call in queries.iter().chain(multis.iter()) {
        assert_eq!(call.session, "t1:explain:x1");
        assert_eq!(call.mode, Some(QueryExecutionMode::Simple));
        assert!(!call.catalog, "SQL Server passes no catalog");
        assert_eq!(call.database, "shop");
        assert_eq!(call.schema.as_deref(), Some("public"));
    }
    assert_eq!(queries[0].timeout, 30);
    assert_eq!(multis[0].timeout, 30);
    assert_eq!(queries[1].timeout, 5);
    assert!(out.state.plan.is_some());
    assert_eq!(out.state.error, None);
    assert_eq!(fake.closes(), vec!["t1:explain:x1".to_string()]);
    assert_eq!(fake.closes_awaited.load(Ordering::SeqCst), 1, "SQL Server awaits the close");
    assert_idle(&out.state);
}

#[test]
fn sqlserver_statistics_xml_in_autotrace() {
    // :113-135: the rows come first, the plan second.
    let rows = multi_result(result(json!({"columns": ["id"], "rows": [[1]]})), false);
    let fake = Fake::new().multi(Ok(vec![rows, showplan_result()]));
    let (out, fake) = run("sqlserver", SS_SOURCE, ExplainMode::Autotrace, fake);
    assert_eq!(fake.builds(), vec![("sqlserver".to_string(), Some(ExplainFormat::Json), true)]);
    let queries = fake.queries_logged();
    assert_eq!(queries[0].sql, "SET STATISTICS XML ON;");
    assert_eq!(queries[1].sql, "SET STATISTICS XML OFF;");
    assert_eq!(queries[1].timeout, 5);
    assert_eq!(fake.multis_logged()[0].sql, SS_SOURCE);
    assert!(out.state.explain_sql.as_deref().is_some_and(|sql| sql.starts_with("SET STATISTICS XML ON;")));
    assert!(out.state.plan.is_some());
    assert_eq!(out.state.error, None);
}

#[test]
fn sqlserver_showplan_when_off() {
    // :137-147
    let fake = Fake::new().multi(Ok(vec![showplan_result()]));
    let (_, fake) = run("sqlserver", SS_SOURCE, ExplainMode::Explain, fake);
    assert_eq!(fake.builds(), vec![("sqlserver".to_string(), None, false)]);
    let queries = fake.queries_logged();
    assert_eq!(queries[0].sql, "SET SHOWPLAN_XML ON;");
    assert_eq!(queries[1].sql, "SET SHOWPLAN_XML OFF;");
}

#[test]
fn sqlserver_error_still_closes() {
    // :149-165: a flagged failed statement is the error; OFF and the close still happen.
    let failed =
        multi_result(result(json!({"columns": ["Error"], "rows": [["Invalid object name 'missing_table'"]]})), true);
    let fake = Fake::new().multi(Ok(vec![failed]));
    let (out, fake) = run("sqlserver", SS_SOURCE, ExplainMode::Explain, fake);
    assert!(out.state.plan.is_none());
    assert_eq!(out.state.error.as_deref(), Some("Invalid object name 'missing_table'"));
    assert_eq!(fake.multis_logged().len(), 1);
    assert_eq!(fake.queries_logged().len(), 2);
    assert_eq!(fake.queries_logged()[1].sql, "SET SHOWPLAN_XML OFF;");
    assert_eq!(fake.closes().len(), 1);
    assert_idle(&out.state);
}

#[test]
fn sqlserver_parse_error_becomes_error() {
    // QS:7189-7198 with a result that holds a ShowPlan document the parser rejects.
    let broken = multi_result(result(json!({"columns": ["plan"], "rows": [["<ShowPlanXML><RelOp>"]]})), false);
    let fake = Fake::new().multi(Ok(vec![broken]));
    let (out, _) = run("sqlserver", SS_SOURCE, ExplainMode::Explain, fake);
    assert!(out.state.plan.is_none());
    assert_eq!(out.state.error.as_deref(), Some("Invalid SQL Server ShowPlan XML"));
    assert_idle(&out.state);
}

#[test]
fn sqlserver_on_failure_never_runs_source() {
    // :167-181: OFF is not sent when ON failed, the session is still closed.
    let fake = Fake::new().query(Err("SHOWPLAN permission denied".into()));
    let (out, fake) = run("sqlserver", SS_SOURCE, ExplainMode::Explain, fake);
    assert_eq!(out.state.error.as_deref(), Some("SHOWPLAN permission denied"));
    assert_eq!(fake.queries_logged().len(), 1);
    assert!(fake.multis_logged().is_empty());
    assert_eq!(fake.queries_logged()[0].sql, "SET SHOWPLAN_XML ON;");
    assert_eq!(fake.closes().len(), 1);
    assert_idle(&out.state);
}

#[test]
fn sqlserver_off_timeout_without_a_query_timeout_is_five() {
    // QS:7228: `t > 0 ? min(t, 5) : 5`.
    for (timeout, expected) in [(0, 5), (3, 3), (45, 5)] {
        let fake = Rc::new(Fake::new().multi(Ok(vec![showplan_result()])));
        let state = Rc::new(RefCell::new(ExplainState::default()));
        let mut req = request("sqlserver", SS_SOURCE, ExplainMode::Explain);
        req.timeout_secs = timeout;
        run_with(&fake, &state, req);
        assert_eq!(fake.queries_logged()[1].timeout, expected, "timeout {timeout}");
    }
}

// ---------------------------------------------------------------------------------------------
// Cross-type
// ---------------------------------------------------------------------------------------------

#[test]
fn cancelled_explain_drops_late_answer() {
    // R14 / QS:7371-7373: Stop invalidates locally, the late answer writes nothing, the session
    // is still released and closed.
    let state = Rc::new(RefCell::new(ExplainState::default()));
    let hook_state = state.clone();
    let fake = Fake::new().query(Ok(plan_result(PG_PLAN))).on_query(move |_| {
        let id = hook_state.borrow_mut().invalidate();
        assert_eq!(id.as_deref(), Some("x1"));
    });
    let fake = Rc::new(fake);
    let out = run_with(&fake, &state, request("postgres", "SELECT * FROM orders", ExplainMode::Autotrace));
    assert!(out.state.plan.is_none());
    assert_eq!(out.state.error, None);
    assert!(out.state.explain_sql.is_some(), "the pre-await write came before the cancel");
    assert_idle(&out.state);
    assert_eq!(fake.closes(), vec!["t1:explain:x1".to_string()]);
}

#[test]
fn cancel_after_completion_is_a_no_op() {
    let (out, _) =
        run("postgres", "SELECT * FROM orders", ExplainMode::Explain, Fake::new().query(Ok(plan_result(PG_PLAN))));
    let mut state = out.state;
    let before = state.plan.clone();
    assert_eq!(state.invalidate(), None);
    assert_eq!(state.plan, before);
    assert!(!state.explaining);
}

#[test]
fn superseded_standard_skips_json_and_fallback() {
    // QS:7113-7116: a new explain started while the standard request ran. The old run's answer is
    // an ADB error (it would fall back) and writes nothing; no fallback and no JSON request start.
    let state = Rc::new(RefCell::new(ExplainState::default()));
    let hook_state = state.clone();
    let fake = Fake::new().query(Err(ADB_ERROR.into())).on_query(move |_| {
        hook_state.borrow_mut().begin("x2".into(), "SELECT 2");
    });
    let fake = Rc::new(fake);
    let out = run_with(&fake, &state, request("mysql", MYSQL_SOURCE, ExplainMode::Explain));
    assert_eq!(fake.queries_logged().len(), 1);
    // The newer run owns the tab: nothing of the old run leaked in.
    assert!(out.state.explaining);
    assert_eq!(out.state.execution_id.as_deref(), Some("x2"));
    assert!(out.state.table_result.is_none());
    assert_eq!(out.state.table_error, None);
    assert!(out.state.plan.is_none());
    assert_eq!(out.state.error, None);
    assert_eq!(out.state.last_explained_sql.as_deref(), Some("SELECT 2"));
    // The old run still closes its own session.
    assert_eq!(fake.closes(), vec!["t1:explain:x1".to_string()]);
    assert_eq!(out.state.client_session, None);
}

#[test]
fn skipped_types_refused_before_any_call() {
    // R3: Doris, Dameng and QuestDB are refused with no backend call at all.
    for db in ["doris", "dameng", "questdb"] {
        let (out, fake) = run(db, "SELECT 1", ExplainMode::Explain, Fake::new());
        assert_eq!(out.outcome, Err(ExplainRefusal::Unsupported), "{db}");
        assert!(fake.log().is_empty(), "{db} must not reach the backend");
        assert_eq!(out.state.error.as_deref(), Some("unsupported"));
        assert_idle(&out.state);
    }
}

#[test]
fn other_unsupported_types_are_refused_by_the_build() {
    // `mariadb`, `starrocks`... keep their type and `build_explain_sql` refuses them as in Vue.
    let (out, fake) = run("starrocks", "SELECT 1", ExplainMode::Explain, Fake::new());
    assert_eq!(out.outcome, Err(ExplainRefusal::Unsupported));
    assert!(fake.queries_logged().is_empty());
    assert_idle(&out.state);
}

#[test]
fn refusal_sets_reason_as_error_text() {
    // QS:6985-6988, :7059-7062, :7178-7181, :7250-7254.
    for (db, sql, reason, key) in [
        ("postgres", "DROP TABLE t", "unsafe", "explain.unsafe"),
        ("mysql", "", "empty", "explain.emptySql"),
        ("sqlserver", "   ", "empty", "explain.emptySql"),
        ("oracle", "DROP TABLE t", "unsafe", "explain.unsafe"),
    ] {
        let (out, fake) = run(db, sql, ExplainMode::Explain, Fake::new());
        let refusal = out.outcome.clone().expect_err(db);
        assert_eq!(refusal.reason(), reason, "{db}");
        assert_eq!(refusal.toast_key(), key, "{db}");
        assert_eq!(out.state.error.as_deref(), Some(reason), "{db}");
        assert!(out.state.plan.is_none());
        assert_idle(&out.state);
        assert!(fake.queries_logged().is_empty() && fake.multis_logged().is_empty(), "{db}");
    }
    assert_eq!(ExplainRefusal::Unsupported.reason(), "unsupported");
    assert_eq!(ExplainRefusal::Unsupported.toast_key(), "explain.unsupported");
    let other = ExplainRefusal::Other("boom".into());
    assert_eq!((other.reason(), other.toast_key()), ("boom", "explain.emptySql"));
}

#[test]
fn connect_failure_becomes_the_error() {
    // R12: `ensure_connected` runs after the build accepted the SQL; its error is the tab's error and
    // nothing else runs. The run is `Ok` (Vue's try/catch), so the surface toasts that error and not
    // "No SQL to explain".
    let mut fake = Fake::new();
    fake.ensure = Err("Connection refused".into());
    let (out, fake) = run("postgres", "SELECT 1", ExplainMode::Explain, fake);
    assert_eq!(out.outcome, Ok(String::new()));
    assert_eq!(out.state.error.as_deref(), Some("Connection refused"));
    assert!(out.state.plan.is_none());
    assert_eq!(
        fake.log(),
        vec![Rec::Build { db: "postgres".into(), format: None, analyze: false }, Rec::Ensure("c1".into())],
        "no query before the connect"
    );
    assert_idle(&out.state);
}

#[test]
fn refusal_never_connects() {
    // `buildExplainSql` never touches the connection: `unsafe`, `empty` and `unsupported` are answered
    // at once, even for a tab whose server is down.
    for (db, sql, refusal) in [
        ("postgres", "DROP TABLE t", ExplainRefusal::Unsafe),
        ("mysql", "", ExplainRefusal::Empty),
        ("sqlserver", "   ", ExplainRefusal::Empty),
        ("oracle", "DROP TABLE t", ExplainRefusal::Unsafe),
        ("starrocks", "SELECT 1", ExplainRefusal::Unsupported),
    ] {
        let mut fake = Fake::new();
        fake.ensure = Err("Connection refused".into());
        let (out, fake) = run(db, sql, ExplainMode::Explain, fake);
        assert_eq!(out.outcome, Err(refusal.clone()), "{db}");
        assert_eq!(out.state.error.as_deref(), Some(refusal.reason()), "{db}");
        assert!(!fake.log().iter().any(|rec| matches!(rec, Rec::Ensure(_))), "{db} must not connect");
        assert_idle(&out.state);
    }
}

#[test]
fn oracle_dml_is_explained() {
    // dbx-core explains Oracle DML (INSERT, UPDATE, DELETE, MERGE) through `EXPLAIN PLAN FOR`.
    let fake = Fake::new().agent(Ok("Plan hash value: 1".into()));
    let (out, fake) = run("oracle", "DELETE FROM t", ExplainMode::Explain, fake);
    assert_eq!(out.outcome.as_deref(), Ok("EXPLAIN PLAN FOR DELETE FROM t"));
    assert!(fake.log().contains(&Rec::Agent { sql: "DELETE FROM t".into() }));
    assert!(out.state.plan.is_some());
    assert_eq!(out.state.error, None);
    assert_idle(&out.state);
}

#[test]
fn state_invalidate_returns_running_id() {
    let mut state = ExplainState::default();
    assert_eq!(state.invalidate(), None);
    state.begin("x1".into(), "SELECT 1");
    assert!(state.is_current("x1"));
    assert!(!state.is_current("x2"));
    assert_eq!(state.last_explained_sql.as_deref(), Some("SELECT 1"));
    assert_eq!(state.invalidate().as_deref(), Some("x1"));
    assert!(!state.explaining);
    assert_eq!(state.execution_id, None);
    assert!(!state.is_current("x1"));
    assert_eq!(state.invalidate(), None);
    // `clearExplain` resets everything, `begin` bumps the plan generation.
    state.begin("x3".into(), "SELECT 3");
    let generation = state.plan_generation;
    state.error = Some("e".into());
    state.client_session = Some("t1:explain:x3".into());
    state.clear();
    assert!(!state.explaining && state.execution_id.is_none() && state.client_session.is_none());
    assert_eq!(state.error, None);
    assert_eq!(state.last_explained_sql, None);
    assert!(state.plan_generation > generation);
}

#[test]
fn can_show_and_has_output_follow_vue() {
    // CA:575 / QO:6: plan, error, table result, table error, or still explaining.
    let mut state = ExplainState::default();
    assert!(!state.can_show() && !state.has_output());
    state.explaining = true;
    assert!(state.can_show() && state.has_output());
    state.explaining = false;
    state.error = Some("e".into());
    assert!(state.can_show() && state.has_output());
    state.error = None;
    state.table_error = Some("e".into());
    assert!(state.can_show() && state.has_output());
    state.table_error = None;
    state.table_result = Some(Rc::new(table_result()));
    assert!(state.can_show() && state.has_output());
    state.table_result = None;
    // `explainSql`, `explainTableSql` and `lastExplainedSql` alone show nothing.
    state.explain_sql = Some("x".into());
    state.table_sql = Some("x".into());
    state.last_explained_sql = Some("x".into());
    assert!(!state.can_show() && !state.has_output());
}

#[test]
fn session_ids() {
    assert_eq!(explain_session_id("t1", None), "t1:explain");
    assert_eq!(explain_session_id("t1", Some("x9")), "t1:explain:x9");
}
