//! What the table import wizard asks of the backend (`api.previewTableImportFile`,
//! `importTableFile`, `cancelTableImport`, `listTables`, `getColumns`, `listDataTypes` and
//! `connectionStore.ensureConnected`), behind a trait so tests drive the dialog with a fake.
//!
//! [`AppTableImportBackend`] runs every call on `services::runtime()`. `import` spawns
//! `dbx_app::table_import::import_table_file` as a runtime task that owns the run: dropping the
//! returned future (or the GPUI task awaiting it) never drops or aborts the import, which ends only by
//! itself or through `cancel_table_import` (the P3.1 contract). Progress is forwarded through an
//! unbounded channel; the callback only sends.

use std::sync::Arc;

use dbx_app::table_import::{
    TableImportPreview, TableImportPreviewRequest, TableImportProgress, TableImportRequest, TableImportSummary,
};
use dbx_core::connection::AppState;
use dbx_core::db;
use dbx_core::models::connection::ConnectionConfig;
use futures::channel::mpsc;
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;

use crate::query::executor::Executor;
use crate::services::{self, Services};

/// The object type the existing-table list asks for (TID:508).
const TABLE_TYPE: &str = "TABLE";

pub trait TableImportBackend: 'static {
    /// `previewTableImportFile`.
    fn preview(
        &self,
        request: TableImportPreviewRequest,
    ) -> LocalBoxFuture<'static, Result<TableImportPreview, String>>;
    /// `connectionStore.ensureConnected(config.id)`.
    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `listTables(.., ["TABLE"])`: the table names only.
    fn list_tables(
        &self,
        connection_id: String,
        database: String,
        schema: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `getColumns`.
    fn columns(
        &self,
        connection_id: String,
        database: String,
        schema: String,
        table: String,
    ) -> LocalBoxFuture<'static, Result<Vec<db::ColumnInfo>, String>>;
    /// `listDataTypes`.
    fn data_types(
        &self,
        connection_id: String,
        database: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `importTableFile`; events go to `progress`. The sender is dropped when the run ends, so a
    /// receiver drained to `None` has seen every event, the terminal one included.
    fn import(
        &self,
        request: TableImportRequest,
        progress: mpsc::UnboundedSender<TableImportProgress>,
    ) -> LocalBoxFuture<'static, Result<TableImportSummary, String>>;
    /// `cancelTableImport(id)`.
    fn cancel(&self, import_id: String) -> LocalBoxFuture<'static, bool>;
}

/// The app's backend: dbx-app and dbx-core through the executor's connection access.
pub struct AppTableImportBackend {
    executor: Executor,
    state: Arc<AppState>,
}

impl AppTableImportBackend {
    pub fn new(executor: Executor, services: &Services) -> Self {
        Self { executor, state: services.state.clone() }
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

impl TableImportBackend for AppTableImportBackend {
    fn preview(
        &self,
        request: TableImportPreviewRequest,
    ) -> LocalBoxFuture<'static, Result<TableImportPreview, String>> {
        on_runtime(dbx_app::table_import::preview_table_import_file(request))
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>> {
        // `Executor::ensure_connected` runs on the runtime itself.
        let executor = self.executor.clone();
        async move { executor.ensure_connected(&config.id).await }.boxed_local()
    }

    fn list_tables(
        &self,
        connection_id: String,
        database: String,
        schema: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.state.clone();
        on_runtime(async move {
            let types = [TABLE_TYPE.to_string()];
            let tables = dbx_core::schema::list_tables_core(
                &state,
                &connection_id,
                &database,
                &schema,
                None,
                None,
                None,
                Some(&types),
                None,
            )
            .await?;
            Ok(tables.into_iter().map(|table| table.name).collect())
        })
    }

    fn columns(
        &self,
        connection_id: String,
        database: String,
        schema: String,
        table: String,
    ) -> LocalBoxFuture<'static, Result<Vec<db::ColumnInfo>, String>> {
        let state = self.state.clone();
        on_runtime(async move {
            dbx_core::schema::get_columns_core(&state, &connection_id, &database, &schema, &table).await
        })
    }

    fn data_types(
        &self,
        connection_id: String,
        database: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.state.clone();
        on_runtime(async move { dbx_core::schema::list_data_types_core(&state, &connection_id, &database).await })
    }

    fn import(
        &self,
        request: TableImportRequest,
        progress: mpsc::UnboundedSender<TableImportProgress>,
    ) -> LocalBoxFuture<'static, Result<TableImportSummary, String>> {
        let state = self.state.clone();
        on_runtime(async move {
            // The sender moves into the run and drops with it.
            dbx_app::table_import::import_table_file(&state, request, move |event| {
                let _ = progress.unbounded_send(event);
            })
            .await
        })
    }

    fn cancel(&self, import_id: String) -> LocalBoxFuture<'static, bool> {
        on_runtime(async move { Ok(dbx_app::table_import::cancel_table_import(&import_id).await) })
            .map(|result| result.unwrap_or(false))
            .boxed_local()
    }
}
