//! What the Execute SQL File dialog asks of the backend (`lib/backend/api.ts` `previewSqlFile`,
//! `inspectSqlFileTables`, `executeSqlFiles`, `cancelSqlFileExecution`, plus
//! `connectionStore.ensureConnected` and `fetchSqlFileTargetOptions`), behind a trait so tests drive
//! the dialog with a fake.
//!
//! [`AppSqlFileBackend`] runs every call on `services::runtime()`. `execute` spawns
//! `dbx_app::sql_file_exec::execute_sql_files` as a runtime task that owns the run: dropping the
//! returned future (or the GPUI task awaiting it) never drops or aborts the run, which ends only by
//! itself or through `cancel_sql_file_execution` (the P3.1 contract). Progress is forwarded through
//! an unbounded channel; the callback only sends.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use dbx_app::sql_file_exec::{SqlFilePreview, SqlFileProgress, SqlFileRequest, SqlFileTable};
use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;
use futures::channel::mpsc;
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;

use crate::query::executor::{scrub_secrets, Executor};
use crate::services::{self, Services};

pub trait SqlFileBackend: 'static {
    /// `previewSqlFile(path)`.
    fn preview(&self, path: String) -> LocalBoxFuture<'static, Result<SqlFilePreview, String>>;
    /// `inspectSqlFileTables(path)`.
    fn inspect_tables(&self, path: String) -> LocalBoxFuture<'static, Result<Vec<SqlFileTable>, String>>;
    /// `connectionStore.ensureConnected(config.id)` (with the password prompt).
    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `fetchSqlFileTargetOptions`: `sidebar::template_data::namespace_options` on the runtime.
    fn target_options(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `execute_sql_files` on the runtime; events go to `progress`. The sender is dropped when the
    /// run ends, so a receiver drained to `None` has seen every event, the terminal one included.
    fn execute(
        &self,
        request: SqlFileRequest,
        paths: Vec<String>,
        progress: mpsc::UnboundedSender<SqlFileProgress>,
    ) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `cancel_sql_file_execution(id)`: whether a running execution took the cancel.
    fn cancel(&self, execution_id: String) -> LocalBoxFuture<'static, bool>;
}

/// The app's backend: dbx-app through the executor's connection access.
pub struct AppSqlFileBackend {
    executor: Executor,
    state: Arc<AppState>,
    services: Services,
}

impl AppSqlFileBackend {
    pub fn new(executor: Executor, services: Services) -> Self {
        let state = services.state.clone();
        Self { executor, state, services }
    }
}

/// `runtime.spawn(future)` awaited from the GPUI side. The task keeps running if the awaiting future
/// is dropped (a tokio `JoinHandle` does not abort on drop).
fn on_runtime<T: Send + 'static>(
    future: impl std::future::Future<Output = Result<T, String>> + Send + 'static,
) -> LocalBoxFuture<'static, Result<T, String>> {
    let handle = services::runtime().map(|runtime| runtime.spawn(future));
    async move {
        match handle {
            Ok(handle) => handle.await.map_err(|error| format!("dbx-core task failed: {error}"))?,
            Err(error) => Err(error),
        }
    }
    .boxed_local()
}

/// An executor call's error with the connection's secrets replaced, as the sibling backends do
/// (`database_export/backend.rs`): the toast, the dialog and the tracker row all show this text.
async fn scrubbed<T>(executor: &Executor, connection_id: &str, result: Result<T, String>) -> Result<T, String> {
    match result {
        Ok(value) => Ok(value),
        Err(text) => Err(executor.scrub_error(connection_id, text).await),
    }
}

/// A progress event with the secrets of `configs` removed from its error text (a statement error can
/// echo credentials). The statement summary is the user's own SQL and is left alone.
fn scrub_progress(mut event: SqlFileProgress, configs: &[ConnectionConfig]) -> SqlFileProgress {
    event.error = event.error.map(|text| scrub_secrets(&text, configs));
    event
}

impl SqlFileBackend for AppSqlFileBackend {
    fn preview(&self, path: String) -> LocalBoxFuture<'static, Result<SqlFilePreview, String>> {
        on_runtime(dbx_app::sql_file_exec::preview_sql_file(path))
    }

    fn inspect_tables(&self, path: String) -> LocalBoxFuture<'static, Result<Vec<SqlFileTable>, String>> {
        on_runtime(async move { dbx_app::sql_file_exec::inspect_sql_file_tables(&PathBuf::from(path)).await })
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>> {
        // `Executor::ensure_connected` runs on the runtime itself.
        let executor = self.executor.clone();
        async move {
            let result = executor.ensure_connected(&config.id).await;
            scrubbed(&executor, &config.id, result).await
        }
        .boxed_local()
    }

    fn target_options(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let services = self.services.clone();
        let executor = self.executor.clone();
        let id = config.id.clone();
        let options =
            on_runtime(async move { crate::sidebar::template_data::namespace_options(&services, &config).await });
        async move { scrubbed(&executor, &id, options.await).await }.boxed_local()
    }

    fn execute(
        &self,
        request: SqlFileRequest,
        paths: Vec<String>,
        progress: mpsc::UnboundedSender<SqlFileProgress>,
    ) -> LocalBoxFuture<'static, Result<(), String>> {
        let state = self.state.clone();
        let services = self.services.clone();
        on_runtime(async move {
            // The connection's secrets, read once: the callback is synchronous and touches no entity.
            let configs = crate::secrets::secret_configs(&services, &request.connection_id).await;
            let for_events = configs.clone();
            // The sender moves into the run and drops with it.
            dbx_app::sql_file_exec::execute_sql_files(&state, request, paths, move |event| {
                let _ = progress.unbounded_send(scrub_progress(event, &for_events));
            })
            .await
            .map_err(|text| scrub_secrets(&text, &configs))
        })
    }

    fn cancel(&self, execution_id: String) -> LocalBoxFuture<'static, bool> {
        on_runtime(async move { Ok(dbx_app::sql_file_exec::cancel_sql_file_execution(&execution_id).await) })
            .map(|result| result.unwrap_or(false))
            .boxed_local()
    }
}

/// Test seam: when this global is set, the workspace opens the dialog over this backend instead of
/// [`AppSqlFileBackend`].
#[derive(Clone)]
pub struct SqlFileTestBackend(pub Rc<dyn SqlFileBackend>);

impl gpui_kit::Global for SqlFileTestBackend {}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use dbx_app::sql_file_exec::SqlFileStatus;
    use futures::future::BoxFuture;
    use serde_json::json;

    use super::*;
    use crate::query::executor::ConnectionAccess;
    use crate::secrets::{MemorySecretStore, SecretStore};

    const PASSWORD: &str = "S3cr3t-p24";

    fn config() -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1", "name": "n", "db_type": "postgres", "host": "h", "port": 1,
            "username": "u", "password": PASSWORD,
        }))
        .expect("config")
    }

    /// A connection whose connect fails with a message that echoes its password.
    struct FailingConnect(ConnectionConfig);

    impl ConnectionAccess for FailingConnect {
        fn config(&self, _: &str) -> BoxFuture<'static, Option<ConnectionConfig>> {
            let config = self.0.clone();
            Box::pin(async move { Some(config) })
        }

        fn secret_configs(&self, _: &str) -> BoxFuture<'static, Vec<ConnectionConfig>> {
            let config = self.0.clone();
            Box::pin(async move { vec![config] })
        }

        fn ensure_connected(&self, _: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
            Box::pin(async { Err(format!("login failed for u (password={PASSWORD})")) })
        }
    }

    fn event(error: &str) -> SqlFileProgress {
        SqlFileProgress {
            execution_id: "e1".into(),
            status: SqlFileStatus::Error,
            statement_index: 1,
            success_count: 0,
            failure_count: 1,
            affected_rows: 0,
            elapsed_ms: 1,
            statement_summary: format!("SELECT '{PASSWORD}'"),
            error: Some(error.into()),
            file_index: None,
            file_name: None,
        }
    }

    /// Review A 1: the connect error, an `execute` error and a statement error event carry no password,
    /// so the toast, the dialog and the tracker row (all fed by these) cannot show it.
    #[test]
    fn backend_errors_are_scrubbed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let secrets: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
        let services = services::open_with_secrets(crate::app_paths::AppPaths::at(dir.path().join("data")), secrets)
            .expect("services");
        let executor =
            Executor::with_access(services.state.clone(), services.storage.clone(), Arc::new(FailingConnect(config())));
        let backend = AppSqlFileBackend::new(executor, services);
        let runtime = services::runtime().expect("runtime");

        let error = runtime.block_on(backend.ensure_connected(config())).expect_err("the connect fails");
        assert!(!error.contains(PASSWORD), "{error}");
        assert!(error.starts_with("login failed for u"), "{error}");

        // The event's error text is scrubbed, the user's SQL summary is not.
        let scrubbed = scrub_progress(event(&format!("denied (password={PASSWORD})")), &[config()]);
        assert!(!scrubbed.error.as_deref().unwrap_or_default().contains(PASSWORD), "{scrubbed:?}");
        assert!(scrubbed.statement_summary.contains(PASSWORD), "the summary is the user's SQL");

        // An `execute` that fails (no such connection in the state) reaches the caller scrubbed too.
        let (sender, _receiver) = mpsc::unbounded();
        let request = SqlFileRequest {
            execution_id: "e1".into(),
            connection_id: "c1".into(),
            database: String::new(),
            file_path: "/nonexistent.sql".into(),
            continue_on_error: false,
            selected_tables: None,
        };
        let error = runtime
            .block_on(backend.execute(request, vec!["/nonexistent.sql".into()], sender))
            .expect_err("no such connection");
        assert!(!error.contains(PASSWORD), "{error}");
    }
}
