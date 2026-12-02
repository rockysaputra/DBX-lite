//! The explain run against real servers (P4.1 Task 5): PostgreSQL, MySQL and SQL Server. All
//! `#[ignore]`: they read `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and
//! `DBX_GPUI_TEST_MSSQL_URL` (throwaway containers on 127.0.0.1) and skip when one is unset.
//! They explain `SELECT 1` through `CoreExplainBackend`, so nothing is created or dropped.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::rules::effective_database_type;
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::explain::run::{run_explain, CoreExplainBackend, ExplainBackend, ExplainRequest, ExplainSink};
use dbx_gpui::explain::state::{ExplainMode, ExplainState};
use dbx_gpui::query::executor::{Executor, QueryTarget};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::BoxFuture;
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

struct TabSink(Rc<RefCell<ExplainState>>);

impl ExplainSink for TabSink {
    fn is_current(&mut self, execution_id: &str) -> bool {
        self.0.borrow().is_current(execution_id)
    }
    fn update(&mut self, f: &mut dyn FnMut(&mut ExplainState)) {
        f(&mut self.0.borrow_mut());
    }
}

struct Fixture {
    _dir: TempDir,
    _services: Services,
    executor: Executor,
    config: ConnectionConfig,
}

fn server_url(var: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            eprintln!("skipped: {var} is not set");
            None
        }
    }
}

fn fixture(url: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url.to_string();
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = || 7u32;
    let config = connection_config_for_submit(&form, "c1", &mut random)
        .unwrap_or_else(|error| panic!("submit: {error:?}"))
        .config;
    services::runtime()
        .expect("runtime")
        .block_on(services.connections().upsert(config.clone()))
        .expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    Fixture { _dir: dir, _services: services, executor, config }
}

/// Explains `SELECT 1` in `database`; the finished tab state.
fn explain(f: &Fixture, database: &str, mode: ExplainMode) -> ExplainState {
    explain_sql(f, database, mode, "SELECT 1")
}

fn explain_sql(f: &Fixture, database: &str, mode: ExplainMode, sql: &str) -> ExplainState {
    let state = Rc::new(RefCell::new(ExplainState::default()));
    let req = ExplainRequest {
        tab_id: "t1".into(),
        target: QueryTarget {
            connection_id: f.config.id.clone(),
            database: database.into(),
            schema: None,
            catalog: None,
        },
        db_type: effective_database_type(&f.config).to_string(),
        sql: sql.into(),
        mode,
        timeout_secs: 30,
        execution_id: "x1".into(),
    };
    state.borrow_mut().begin(req.execution_id.clone(), &req.sql);
    let backend: Rc<dyn ExplainBackend> = Rc::new(CoreExplainBackend::new(f.executor.clone()));
    let mut sink = TabSink(state.clone());
    futures::executor::block_on(run_explain(req, backend, &mut sink))
        .unwrap_or_else(|refusal| panic!("refused: {refusal:?}"));
    let finished = state.borrow().clone();
    assert!(!finished.explaining && finished.execution_id.is_none() && finished.client_session.is_none());
    finished
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn explain_pg_plain_and_analyze() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture(&url);
    let plain = explain(&f, "postgres", ExplainMode::Explain);
    assert_eq!(plain.error, None);
    let plain_plan = plain.plan.expect("plain plan");
    assert!(!plain_plan.nodes.is_empty());
    assert_eq!(plain.explain_sql.as_deref(), Some("EXPLAIN (FORMAT JSON) SELECT 1"));

    let analyzed = explain(&f, "postgres", ExplainMode::Autotrace);
    assert_eq!(analyzed.error, None);
    let plan = analyzed.plan.expect("analyze plan");
    assert!(plan.nodes[0].details.iter().any(|line| line.starts_with("Execution Time")), "{:?}", plan.nodes[0].details);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
fn explain_mysql_dual() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = fixture(&url);
    let state = explain(&f, "mysql", ExplainMode::Explain);
    assert_eq!(state.error, None);
    assert!(state.table_result.is_some(), "the standard table: {:?}", state.table_error);
    assert!(state.plan.is_some(), "the JSON plan");
    assert_eq!(state.explain_sql.as_deref(), Some("EXPLAIN FORMAT=JSON SELECT 1"));
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn explain_sqlserver_showplan_and_actual() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture(&url);
    // `SELECT 1` has no RelOp in its ShowPlan (Vue throws the same error), so read a catalog view.
    let estimated = explain_sql(&f, "master", ExplainMode::Explain, "SELECT name FROM sys.databases");
    assert_eq!(estimated.error, None);
    assert!(estimated.plan.is_some_and(|plan| !plan.nodes.is_empty()));

    let actual = explain_sql(&f, "master", ExplainMode::Autotrace, "SELECT name FROM sys.databases");
    assert_eq!(actual.error, None);
    assert!(actual.plan.is_some_and(|plan| !plan.nodes.is_empty()));
}
