//! In-process bridge from the GPUI app to `dbx-core`'s `AppState` (no IPC).
//!
//! All dbx-core work runs on one shared tokio runtime owned by this module.
//! The async methods spawn onto that runtime and await the `JoinHandle`, so
//! their futures can be polled by any executor (GPUI's foreground/background
//! executor, `futures::executor::block_on`, ...) without a tokio context.

use std::path::Path;
use std::sync::Arc;

use dbx_core::connection::AppState;
use dbx_core::db::QueryResult;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::storage::Storage;
use tokio::runtime::Handle;

/// Connection id of the single SQLite connection a session registers.
const CONNECTION_ID: &str = "dbx-gpui-sqlite";
/// SQLite exposes the opened file as database and schema `main`.
const SQLITE_MAIN: &str = "main";

/// 10,000 rows x 20 columns: `i` plus `c1..c19`, each an 80-char run of `x`
/// (`hex(zeroblob(40))` is 80 `0`s). Used by tests and the memory gate.
pub const WIDE_FIXTURE_SQL: &str =
    "WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM seq WHERE i < 10000) \
SELECT i, \
replace(hex(zeroblob(40)),'0','x') AS c1, replace(hex(zeroblob(40)),'0','x') AS c2, \
replace(hex(zeroblob(40)),'0','x') AS c3, replace(hex(zeroblob(40)),'0','x') AS c4, \
replace(hex(zeroblob(40)),'0','x') AS c5, replace(hex(zeroblob(40)),'0','x') AS c6, \
replace(hex(zeroblob(40)),'0','x') AS c7, replace(hex(zeroblob(40)),'0','x') AS c8, \
replace(hex(zeroblob(40)),'0','x') AS c9, replace(hex(zeroblob(40)),'0','x') AS c10, \
replace(hex(zeroblob(40)),'0','x') AS c11, replace(hex(zeroblob(40)),'0','x') AS c12, \
replace(hex(zeroblob(40)),'0','x') AS c13, replace(hex(zeroblob(40)),'0','x') AS c14, \
replace(hex(zeroblob(40)),'0','x') AS c15, replace(hex(zeroblob(40)),'0','x') AS c16, \
replace(hex(zeroblob(40)),'0','x') AS c17, replace(hex(zeroblob(40)),'0','x') AS c18, \
replace(hex(zeroblob(40)),'0','x') AS c19 \
FROM seq";

#[derive(Clone)]
pub struct CoreSession {
    pub state: Arc<AppState>,
    pub runtime: Handle,
    pub connection_id: String,
    pub database: String,
}

impl CoreSession {
    /// Opens `Storage` in `data_dir` and connects to `sqlite_file` (created if
    /// missing). Every path is explicit: nothing is derived from env vars or HOME.
    /// Blocking; must not be called from inside a tokio runtime.
    pub fn open_sqlite(data_dir: &Path, sqlite_file: &Path) -> Result<CoreSession, String> {
        let runtime = crate::services::runtime()?;
        std::fs::create_dir_all(data_dir).map_err(|error| format!("Failed to create data dir: {error}"))?;
        let data_dir = data_dir.to_path_buf();
        let sqlite_file = sqlite_file.to_path_buf();
        runtime.block_on(async move {
            // Same AppState construction as src-tauri/src/lib.rs setup, minus Tauri.
            dbx_core::sql_dialect::dialect_loader::register_core_dialects();
            let storage = Storage::open(&data_dir.join("dbx.db")).await?;
            let state = Arc::new(AppState::new_with_plugin_and_agent_dir_and_app_version(
                storage,
                data_dir.join("plugins"),
                data_dir.join("agents"),
                env!("CARGO_PKG_VERSION"),
            ));

            ensure_sqlite_file(&sqlite_file)?;
            // In-memory only (not saved to storage), like a one-off connection.
            let config = sqlite_config(&sqlite_file)?;
            state.configs.write().await.insert(CONNECTION_ID.to_string(), config);
            state.get_or_create_pool(CONNECTION_ID, Some(SQLITE_MAIN)).await?;

            Ok(CoreSession {
                state,
                runtime: Handle::current(),
                connection_id: CONNECTION_ID.to_string(),
                database: SQLITE_MAIN.to_string(),
            })
        })
    }

    /// Runs `sql` through `dbx_app::query::execute_query`, the same path as the
    /// Tauri `execute_query` command (no execution id, so nothing is registered).
    /// The error string is the `BackendError` detail, or its code when it has none.
    pub async fn execute(&self, sql: &str, max_rows: usize) -> Result<Arc<QueryResult>, String> {
        let session = self.clone();
        let sql = sql.to_string();
        self.spawn(async move {
            dbx_app::query::execute_query(
                &session.state,
                dbx_app::query::ExecuteQueryRequest {
                    connection_id: session.connection_id.clone(),
                    database: session.database.clone(),
                    sql,
                    max_rows: Some(max_rows),
                    ..Default::default()
                },
            )
            .await
            .map(Arc::new)
            .map_err(|error| error.detail().unwrap_or(error.code()).to_string())
        })
        .await
    }

    pub async fn tables(&self) -> Result<Vec<String>, String> {
        let session = self.clone();
        self.spawn(async move {
            let tables = dbx_core::schema::list_tables_core(
                &session.state,
                &session.connection_id,
                &session.database,
                SQLITE_MAIN,
                None,
                None,
                None,
                None,
                None,
            )
            .await?;
            Ok(tables.into_iter().map(|table| table.name).collect())
        })
        .await
    }

    pub async fn columns(&self, table: &str) -> Result<Vec<String>, String> {
        let session = self.clone();
        let table = table.to_string();
        self.spawn(async move {
            let columns = dbx_core::schema::get_columns_core(
                &session.state,
                &session.connection_id,
                &session.database,
                SQLITE_MAIN,
                &table,
            )
            .await?;
            Ok(columns.into_iter().map(|column| column.name).collect())
        })
        .await
    }

    /// Runs `task` on the session runtime; a panic inside dbx-core becomes `Err`.
    async fn spawn<T, F>(&self, task: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, String>> + Send + 'static,
    {
        self.runtime.spawn(task).await.map_err(|error| format!("dbx-core task failed: {error}"))?
    }
}

fn ensure_sqlite_file(path: &Path) -> Result<(), String> {
    // An empty file is a valid empty SQLite database.
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map(drop)
        .map_err(|error| format!("Failed to create SQLite file {}: {error}", path.display()))
}

fn sqlite_config(path: &Path) -> Result<ConnectionConfig, String> {
    // Deserialize so every optional field takes its serde default.
    serde_json::from_value(serde_json::json!({
        "id": CONNECTION_ID,
        "name": "SQLite",
        "db_type": "sqlite",
        "host": path.to_string_lossy(),
        "port": 0,
        "username": "",
        "password": "",
        "save_password": false,
    }))
    .map_err(|error| format!("Invalid SQLite connection config: {error}"))
}
