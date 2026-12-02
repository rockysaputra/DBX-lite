//! What Export Database asks of the app (`DED` `api.*` calls), behind a trait so the dialog and the
//! runs can be tested with a fake. [`AppDatabaseExportBackend`] runs every `dbx-core` / `dbx-app`
//! call on `services::runtime()` and hands back futures the GPUI foreground awaits.
//!
//! The run contract (P3.1 Task 4, `dispatch-notes.md`): [`DatabaseExportBackend::run_export`]
//! spawns the whole snapshot-wrapped export on the runtime when it is called, so the export and its
//! snapshot rollback always run to the end, even if the GPUI side stops awaiting. A cancel goes
//! through [`DatabaseExportBackend::cancel`] (`cancel_database_export`) only. Progress is sent
//! through the channel; the callback never touches an entity.

use std::path::PathBuf;
use std::sync::Arc;

use dbx_app::database_export::{
    cancel_database_export, record_destination, run_database_export_until_terminal, run_with_database_backup_snapshot,
    BackupSnapshotOptions, DatabaseExportRequest, ExportProgress, ExportStatus,
};
use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;
use futures::channel::mpsc;
use futures::future::LocalBoxFuture;

use crate::query::executor::Executor;
use crate::services::{self, boxed_future, Services};
use crate::sidebar::template_data::{database_options_for_connection, namespace_options};

/// The error texts of a progress event (a failing object can echo credentials): the dialog, the
/// tracker row and the toast all show them, so they are scrubbed.
fn error_texts(event: &mut ExportProgress) -> Vec<&mut String> {
    event.error.iter_mut().chain(event.error_summary.iter_mut()).collect()
}

pub trait DatabaseExportBackend: 'static {
    /// `loadDatabases` (DED:187-204): ensure connected, then Dameng's namespace schemas
    /// (`fetchNamespaceOptionsForConnection`), else `listDatabases` + `databaseOptionsForConnection`.
    fn list_databases(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.listSchemas(connectionId, database)` (DED:239, :320), unfiltered.
    fn list_schemas(
        &self,
        config: ConnectionConfig,
        database: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.listTables(connectionId, database, schema)` (DED:259): the names.
    fn list_tables(
        &self,
        config: ConnectionConfig,
        database: String,
        schema: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.recordDatabaseExportDestination(directory)` (DED:348, :464).
    fn record_destination(&self, directory: PathBuf) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `runWithDatabaseBackupSnapshot(snapshot, (id) => runDatabaseExportUntilTerminal({..request,
    /// snapshotSessionId: id}, progress), (terminal) => terminal.status === "Done")` (DED:383-429,
    /// :525-580), all on the runtime. Every event is sent to `progress`; the sender is dropped once
    /// the export settles, before the snapshot rollback.
    fn run_export(
        &self,
        request: DatabaseExportRequest,
        snapshot: BackupSnapshotOptions,
        progress: mpsc::UnboundedSender<ExportProgress>,
    ) -> LocalBoxFuture<'static, Result<ExportProgress, String>>;
    /// `api.cancelDatabaseExport(exportId)` (DED:638, :641).
    fn cancel(&self, export_id: String) -> LocalBoxFuture<'static, ()>;
}

/// The backend over `dbx-core` / `dbx-app`. Metadata errors are scrubbed of the connection's
/// secrets (as `CoreStructureBackend`), and so is a run's error.
#[derive(Clone)]
pub struct AppDatabaseExportBackend {
    services: Services,
    executor: Executor,
}

impl AppDatabaseExportBackend {
    pub fn new(services: Services, executor: Executor) -> Self {
        Self { services, executor }
    }

    fn state(&self) -> Arc<AppState> {
        self.services.state.clone()
    }

    /// Runs `make()` on the runtime; an error is scrubbed through the executor.
    fn on_runtime<T, F>(
        &self,
        connection_id: &str,
        make: impl FnOnce() -> F + 'static,
    ) -> LocalBoxFuture<'static, Result<T, String>>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, String>> + Send + 'static,
    {
        let executor = self.executor.clone();
        let id = connection_id.to_string();
        Box::pin(async move {
            let runtime = services::runtime()?;
            let outcome = runtime.spawn(make()).await.map_err(|error| format!("dbx-core task failed: {error}"))?;
            match outcome {
                Ok(value) => Ok(value),
                Err(text) => Err(executor.scrub_error(&id, text).await),
            }
        })
    }
}

impl DatabaseExportBackend for AppDatabaseExportBackend {
    fn list_databases(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let executor = self.executor.clone();
        let services = self.services.clone();
        let id = config.id.clone();
        let list = self.on_runtime(&id, move || async move {
            if config.db_type.as_str() == "dameng" {
                return namespace_options(&services, &config).await;
            }
            let databases = boxed_future(|| dbx_core::schema::list_databases_core(&services.state, &config.id)).await?;
            Ok(database_options_for_connection(databases.into_iter().map(|database| database.name).collect(), &config))
        });
        Box::pin(async move {
            // `await store.ensureConnected(connId)` (DED:191).
            if let Err(text) = executor.ensure_connected(&id).await {
                return Err(executor.scrub_error(&id, text).await);
            }
            list.await
        })
    }

    fn list_schemas(
        &self,
        config: ConnectionConfig,
        database: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.state();
        let id = config.id.clone();
        self.on_runtime(&config.id, move || async move {
            boxed_future(|| dbx_core::schema::list_schemas_core(&state, &id, &database)).await
        })
    }

    fn list_tables(
        &self,
        config: ConnectionConfig,
        database: String,
        schema: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.state();
        let id = config.id.clone();
        self.on_runtime(&config.id, move || async move {
            let tables = boxed_future(|| {
                dbx_core::schema::list_tables_core(&state, &id, &database, &schema, None, None, None, None, None)
            })
            .await?;
            Ok(tables.into_iter().map(|table| table.name).collect())
        })
    }

    fn record_destination(&self, directory: PathBuf) -> LocalBoxFuture<'static, Result<(), String>> {
        let state = self.state();
        Box::pin(async move {
            let runtime = services::runtime()?;
            runtime
                .spawn(async move { record_destination(&state, &directory).await })
                .await
                .map_err(|error| format!("dbx-core task failed: {error}"))?
        })
    }

    fn run_export(
        &self,
        request: DatabaseExportRequest,
        snapshot: BackupSnapshotOptions,
        progress: mpsc::UnboundedSender<ExportProgress>,
    ) -> LocalBoxFuture<'static, Result<ExportProgress, String>> {
        let state = self.state();
        let executor = self.executor.clone();
        let connection_id = request.connection_id.clone();
        let scrub = crate::secrets::LazyScrub::new(self.services.clone(), connection_id.clone());
        // Spawned now, not on the first poll: once called, the export and its rollback run to the end.
        // It starts at once; the connection's secrets are read only when an error text has to be scrubbed.
        let job = services::runtime().map(|runtime| {
            let callback = crate::secrets::scrub_relay(runtime, scrub.clone(), progress, error_texts);
            runtime.spawn(boxed_future(|| async move {
                let export_state = state.clone();
                let result = run_with_database_backup_snapshot(
                    &state,
                    snapshot,
                    move |snapshot_session_id| {
                        let request = DatabaseExportRequest { snapshot_session_id, ..request };
                        run_database_export_until_terminal(export_state, request, callback)
                    },
                    |terminal: &ExportProgress| matches!(terminal.status, ExportStatus::Done),
                )
                .await;
                match result {
                    Ok(mut terminal) => {
                        for text in error_texts(&mut terminal) {
                            *text = scrub.scrub(text).await;
                        }
                        Ok(terminal)
                    }
                    Err(text) => Err(text),
                }
            }))
        });
        Box::pin(async move {
            let outcome = job?.await.map_err(|error| format!("dbx-core task failed: {error}"))?;
            match outcome {
                Ok(terminal) => Ok(terminal),
                Err(text) => Err(executor.scrub_error(&connection_id, text).await),
            }
        })
    }

    fn cancel(&self, export_id: String) -> LocalBoxFuture<'static, ()> {
        Box::pin(async move {
            let Ok(runtime) = services::runtime() else { return };
            let _ = runtime.spawn(async move { cancel_database_export(&export_id).await }).await;
        })
    }
}

#[cfg(test)]
mod scrub_tests {
    use std::sync::atomic::Ordering;

    use futures::future::BoxFuture;
    use futures::StreamExt;

    use super::*;
    use crate::query::executor::ConnectionAccess;
    use crate::secrets::lookup_test_support::counting_services;

    fn config(id: &str, password: &str) -> ConnectionConfig {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "db_type": "mysql", "host": "db.internal", "port": 3306,
            "username": "root", "password": password,
        }))
        .expect("config")
    }

    /// A connection access whose connect fails (`connect`) or succeeds, and whose secrets are `config`'s.
    struct Access {
        config: ConnectionConfig,
        connect: Result<(), String>,
    }

    impl ConnectionAccess for Access {
        fn config(&self, _: &str) -> BoxFuture<'static, Option<ConnectionConfig>> {
            let config = self.config.clone();
            Box::pin(async move { Some(config) })
        }

        fn secret_configs(&self, _: &str) -> BoxFuture<'static, Vec<ConnectionConfig>> {
            let config = self.config.clone();
            Box::pin(async move { vec![config] })
        }

        fn ensure_connected(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
            let connect = self.connect.clone();
            Box::pin(async move { connect.map(|()| config.id) })
        }
    }

    fn backend(dir: &std::path::Path, access: Access) -> AppDatabaseExportBackend {
        let (services, _) = counting_services(dir);
        let executor = Executor::with_access(services.state.clone(), services.storage.clone(), Arc::new(access));
        AppDatabaseExportBackend::new(services, executor)
    }

    /// P2 polish review M1: the `ensure_connected` error of `list_databases` is scrubbed.
    #[test]
    fn list_databases_connect_error_is_scrubbed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let access = Access {
            config: config("c1", "List-Pw-2113"),
            connect: Err("could not connect to mysql://root:List-Pw-2113@db.internal/app".into()),
        };
        let backend = backend(dir.path(), access);
        let error = futures::executor::block_on(backend.list_databases(config("c1", "List-Pw-2113")))
            .expect_err("the connect fails");
        assert!(!error.contains("List-Pw-2113"), "{error}");
        assert!(error.starts_with("could not connect to "), "{error}");
    }

    fn request(id: &str, connection_id: &str, file: &std::path::Path) -> DatabaseExportRequest {
        serde_json::from_value(serde_json::json!({
            "exportId": id, "connectionId": connection_id, "database": "main", "schema": "",
            "filePath": file.to_string_lossy(), "includeStructure": true, "includeData": true,
            "includeObjects": false, "batchSize": 100,
        }))
        .expect("request")
    }

    fn snapshot(connection_id: &str) -> BackupSnapshotOptions {
        BackupSnapshotOptions { connection_id: connection_id.into(), database: "main".into(), enabled: false }
    }

    /// Runs the export through the backend; the events it reported and its outcome.
    fn run(
        backend: &AppDatabaseExportBackend,
        request: DatabaseExportRequest,
    ) -> (Vec<ExportProgress>, Result<ExportProgress, String>) {
        let (tx, rx) = mpsc::unbounded();
        let outcome =
            futures::executor::block_on(backend.run_export(request.clone(), snapshot(&request.connection_id), tx));
        (futures::executor::block_on(rx.collect()), outcome)
    }

    /// A connected SQLite connection holding one table, saved with `saved_password` in the vault (the live
    /// connection has none); the backend over it.
    fn sqlite_backend(
        dir: &std::path::Path,
        saved_password: &str,
    ) -> (AppDatabaseExportBackend, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let file = dir.join("shop.db");
        rusqlite::Connection::open(&file)
            .unwrap()
            .execute_batch("CREATE TABLE t(id integer primary key); INSERT INTO t VALUES (1), (2);")
            .unwrap();
        let (services, loads) = counting_services(dir);
        let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "s1", "name": "Shop", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
            "username": "", "password": "",
        }))
        .expect("config");
        let saved = ConnectionConfig { password: saved_password.into(), save_password: true, ..config.clone() };
        services::runtime().expect("runtime").block_on(services.connections().upsert(saved)).expect("saved");
        services::runtime()
            .expect("runtime")
            .block_on(dbx_app::connect::connect(&services.state, config, None))
            .expect("connected");
        let executor = Executor::new(services.state.clone(), services.storage.clone());
        (AppDatabaseExportBackend::new(services, executor), loads)
    }

    /// P2 polish review I1: a successful export never reads the vault, and the file is written.
    #[test]
    fn a_successful_export_reads_no_secrets() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (backend, loads) = sqlite_backend(dir.path(), "");
        let baseline = loads.load(Ordering::SeqCst);
        let file = dir.path().join("out.sql");
        let (events, outcome) = run(&backend, request("ok1", "s1", &file));
        let terminal = outcome.expect("the export succeeds");
        assert!(matches!(terminal.status, ExportStatus::Done), "{:?}", terminal.status);
        assert!(events.iter().any(|event| matches!(event.status, ExportStatus::Done)));
        assert!(file.exists(), "the file is written");
        assert_eq!(loads.load(Ordering::SeqCst), baseline, "no vault read for a successful export");
    }

    /// P2 polish review I1: a Cancel that lands while the export starts is honoured, and no file is written.
    #[test]
    fn a_cancel_during_startup_is_honoured() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (backend, _) = sqlite_backend(dir.path(), "");
        let file = dir.path().join("out.sql");
        let cancel = backend.cancel("cancel1".into());
        let request = request("cancel1", "s1", &file);
        futures::executor::block_on(cancel);
        let (events, outcome) = run(&backend, request);
        assert!(
            events.iter().any(|event| matches!(event.status, ExportStatus::Cancelled)),
            "a Cancelled event arrives: {:?}",
            events.iter().map(|event| format!("{:?}", event.status)).collect::<Vec<_>>()
        );
        assert!(!matches!(outcome.map(|terminal| terminal.status), Ok(ExportStatus::Done)));
        // dbx-core opens the destination before it first looks at the cancel flag, so its header can remain;
        // what a cancel must stop is the data.
        let written = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(
            !written.contains("CREATE TABLE") && !written.contains("INSERT"),
            "a cancelled export writes no data: {written:?}"
        );
    }

    /// P2 polish review I2: the export fails with a text that echoes the saved password in plain text (the
    /// destination exists and is named after it; `prevent_overwrite` makes dbx-core report its path). The
    /// events are scrubbed by the per-export relay, and the vault is read because an error
    /// arrived.
    #[test]
    fn a_failing_exports_echoed_password_is_scrubbed_in_the_events() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (backend, loads) = sqlite_backend(dir.path(), "Exp-Pw-4417");
        let baseline = loads.load(Ordering::SeqCst);
        let file = dir.path().join("Exp-Pw-4417.sql");
        std::fs::write(&file, "old").unwrap();
        let mut request = request("fail1", "s1", &file);
        request.prevent_overwrite = true;
        let (events, outcome) = run(&backend, request);
        // The events are the relay's (the outcome goes through the executor, whose test access sees only the live
        // config, not the vault copy).
        let shown = format!("{:?}", events.iter().map(|e| (&e.error, &e.error_summary)).collect::<Vec<_>>());
        assert!(outcome.is_err() && shown.contains("already exists"), "the export failed and named the path: {shown}");
        assert!(!shown.contains("Exp-Pw-4417"), "the password leaked: {shown}");
        assert!(loads.load(Ordering::SeqCst) > baseline, "the error read the vault");
    }
}
