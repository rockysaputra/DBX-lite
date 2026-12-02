//! P2.7 against real servers. All `#[ignore]`: they read `DBX_GPUI_TEST_PG_URL` (a throwaway
//! container on 127.0.0.1) and skip when it is unset. Nothing here touches a live or remote database.
//!
//! Task 8: the History rows a run writes carry the database the statement ran on and the failure
//! text, and the panel's row view shows them (`pg_history_rows_show_database_and_failed`).

use std::sync::{Arc, Mutex};

use dbx_core::history::HistorySearchRequest;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::i18n::backend_errors::translate_structured_backend_error;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::panels::history::model::row_view;
use dbx_gpui::query::executor::{first_failure, history_entry, ExecuteRequest, Executor, QueryTarget, TxnMode};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::BoxFuture;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn english(key: &str, args: &[(&str, &str)]) -> String {
    I18n::new(Locale::En).translate(key, args)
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

fn request(database: &str, sql: &str) -> ExecuteRequest {
    ExecuteRequest {
        tab_id: "history-tab".into(),
        target: QueryTarget { connection_id: "c1".into(), database: database.into(), schema: None, catalog: None },
        sql: sql.into(),
        source_offset: None,
        page_limit: 100,
        page_offset: 0,
        max_rows: Some(100_000),
        global_timeout_secs: 120,
        timeout_inherit: false,
        continue_on_error: false,
        txn: TxnMode::Auto,
    }
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_history_rows_show_database_and_failed() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services: Services =
        services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url;
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = || 7u32;
    let config = connection_config_for_submit(&form, "c1", &mut random)
        .unwrap_or_else(|error| panic!("submit: {error:?}"))
        .config;
    block(services.connections().upsert(config.clone())).expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    let database = config.database.clone().filter(|database| !database.is_empty()).unwrap_or_else(|| "postgres".into());
    let target = QueryTarget { connection_id: "c1".into(), database: database.clone(), schema: None, catalog: None };

    let ok = block(executor.execute(Executor::execution_id(), request(&database, "select 1"), |_| {}));
    assert!(first_failure(&ok.outcome).is_none());
    block(executor.save_history(history_entry(&target, &config.name, "select 1", ok.elapsed_ms, None, None)));

    let bad_sql = "select * from dbx_p27_history_missing";
    let bad = block(executor.execute(Executor::execution_id(), request(&database, bad_sql), |_| {}));
    let failure = first_failure(&bad.outcome).expect("the missing table fails");
    let message = translate_structured_backend_error(&english, &failure.error.unwrap(), Some(&failure.raw));
    block(executor.save_history(history_entry(&target, &config.name, bad_sql, bad.elapsed_ms, Some(message), None)));

    let found =
        block(services.storage.search_history_entries(HistorySearchRequest { limit: 100, ..Default::default() }))
            .expect("history search");
    assert_eq!(found.total, 2);
    let rows: Vec<_> = found.entries.iter().map(|entry| row_view(entry, &english, &|_| 0)).collect();
    for row in &rows {
        assert!(row.meta.ends_with(&format!(" / {database}")), "meta shows the database: {}", row.meta);
    }
    let failed: Vec<_> = rows.iter().filter(|row| row.failed).collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].elapsed, "Failed");
    assert!(rows.iter().any(|row| !row.failed && row.elapsed.ends_with("ms")));
}

/// Task 9: a saved file on PostgreSQL keeps its schema: the stored row, the execution target built
/// from it and a statement run on that target (`search_path` follows the schema).
#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_saved_file_keeps_schema_target() {
    use dbx_core::saved_sql::SavedSqlFile;
    use dbx_gpui::saved_sql::rules::{resolve_execution_target, target_from_file, OpenTargetMode};

    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services: Services =
        services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url;
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = || 9u32;
    let config = connection_config_for_submit(&form, "c1", &mut random)
        .unwrap_or_else(|error| panic!("submit: {error:?}"))
        .config;
    block(services.connections().upsert(config.clone())).expect("save connection");
    let database = config.database.clone().filter(|database| !database.is_empty()).unwrap_or_else(|| "postgres".into());

    let file = SavedSqlFile {
        id: "pg-file".into(),
        connection_id: "c1".into(),
        folder_id: None,
        name: "schema.sql".into(),
        database: database.clone(),
        catalog: None,
        schema: Some("public".into()),
        sql: "select current_schema()".into(),
        sql_loaded: true,
        order_index: 0,
        open_count: 0,
        opened_at: None,
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:00Z".into(),
    };
    block(services.storage.save_saved_sql_file(&file)).expect("save file");
    let stored = block(services.storage.load_saved_sql_file("pg-file")).expect("load").expect("the row");
    assert_eq!(stored.schema.as_deref(), Some("public"));
    // Saved mode keeps the file's own target, schema included.
    let target = resolve_execution_target(&stored, OpenTargetMode::Saved, None);
    assert_eq!(target, target_from_file(&stored));
    assert_eq!(target.schema.as_deref(), Some("public"));

    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    let mut run = request(&database, &stored.sql);
    run.target.schema = target.schema.clone();
    let done = block(executor.execute(Executor::execution_id(), run, |_| {}));
    assert!(first_failure(&done.outcome).is_none());
}

/// Task 6: a tab saved with a schema restores with the same target and runs on it
/// (`search_path` follows the schema). The tab goes through the payload the app writes.
fn tab_target_after_restart(schema: &str) -> QueryTarget {
    use dbx_gpui::tabs::model::{RegisterOptions, TabMode, TabRecord, TabStore};
    use dbx_gpui::tabs::persist::{restore_with, serialize_open_tabs, RestoreOptions};

    let mut record = TabRecord::blank("p27-tab".into(), 1, "c1", "app", TabMode::Query);
    record.schema = Some(schema.to_string());
    record.sql = "select 1".into();
    let mut store = TabStore::new();
    store.register(record, RegisterOptions::default());
    let written = serialize_open_tabs(&store, &|_| None).to_value();
    let restored = restore_with(&written, &RestoreOptions::default()).expect("the payload restores");
    let tab = restored.store.tab("p27-tab").expect("the tab");
    assert_eq!(tab.schema.as_deref(), Some(schema));
    QueryTarget {
        connection_id: tab.connection_id.clone(),
        database: tab.database.clone(),
        schema: tab.schema.clone(),
        catalog: tab.catalog.clone(),
    }
}

fn run_on_restored_target(var: &str, default_database: &str, schema: &str, sql: &str, seed: u32) {
    let Some(url) = server_url(var) else { return };
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services: Services =
        services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url;
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = move || seed;
    let config = connection_config_for_submit(&form, "c1", &mut random)
        .unwrap_or_else(|error| panic!("submit: {error:?}"))
        .config;
    block(services.connections().upsert(config.clone())).expect("save connection");
    let database =
        config.database.clone().filter(|database| !database.is_empty()).unwrap_or_else(|| default_database.into());

    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    let mut run = request(&database, sql);
    run.target.schema = tab_target_after_restart(schema).schema;
    let done = block(executor.execute(Executor::execution_id(), run, |_| {}));
    assert!(first_failure(&done.outcome).is_none(), "{:?}", first_failure(&done.outcome).map(|f| f.raw.clone()));
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_tab_with_schema_restores_target() {
    run_on_restored_target("DBX_GPUI_TEST_PG_URL", "postgres", "public", "select current_schema()", 11);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_tab_with_schema_restores_target() {
    run_on_restored_target("DBX_GPUI_TEST_MSSQL_URL", "master", "dbo", "select schema_name()", 12);
}
