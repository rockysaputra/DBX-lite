//! What the Data Transfer dialog asks of the app (`DataTransferDialog.vue` `api.*` calls, the
//! connection store and `useDatabaseOptions`), behind a trait so the dialog is tested with a fake.
//!
//! [`AppTransferBackend`] runs every `dbx-core` / `dbx-app` call on `services::runtime()` and hands
//! back futures the GPUI foreground awaits. No lock is held across an await. [`start`] spawns the
//! transfer on the runtime when it is called; the run is never dropped or aborted from the GPUI side
//! (P3.1 run contract), only `cancel_transfer` ends it early. Progress goes through the channel and
//! the callback only sends.
//!
//! [`start`]: TransferBackend::start

use std::rc::Rc;
use std::sync::Arc;

use dbx_app::transfer::{TransferOwnershipPreview, TransferProgress, TransferRequest};
use dbx_core::connection::AppState;
use dbx_core::db::{CatalogInfo, TableInfo};
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::transfer::TransferObjectKind;
use futures::channel::mpsc;
use futures::future::LocalBoxFuture;

use super::library::kind_name;
use crate::query::executor::{scrub_secrets, Executor};
use crate::services::{self, boxed_future, Services};
use crate::sidebar::template_data::{database_options_for_connection, namespace_options};

pub trait TransferBackend: 'static {
    /// `connectionStore.ensureConnected(id)` (with the password prompt).
    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `api.listDorisCatalogs(connectionId)` (DTD:276).
    fn catalogs(&self, connection_id: String) -> LocalBoxFuture<'static, Result<Vec<CatalogInfo>, String>>;
    /// `loadDatabases`' name list (DTD:305): `mongoListDatabases` + `databaseOptionsForConnection` for
    /// MongoDB, `fetchNamespaceOptionsForConnection` (P3.8's `namespace_options`, which does not
    /// connect: callers connect first) for every other type. The names are not yet option-encoded.
    fn namespace_options(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `fetchCatalogNamespaceOptions` (UDO:65-71): the catalog's databases through
    /// `databaseOptionsForConnection`.
    fn catalog_namespace_options(
        &self,
        config: ConnectionConfig,
        catalog: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.listSchemas(connectionId, database)` (DTD:371), unfiltered.
    fn schemas(&self, connection_id: String, database: String) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.listTables(.., catalog)` (DTD:450), through the external Doris catalog branch of
    /// `T:schema.rs:160-190`.
    fn tables(
        &self,
        connection_id: String,
        database: String,
        schema: String,
        catalog: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>>;
    /// `api.listObjects(.., [kind], .., catalog)` (DTD:453): the object names.
    fn objects(
        &self,
        connection_id: String,
        database: String,
        schema: String,
        kind: TransferObjectKind,
        catalog: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.mongoListCollections(connectionId, database)` (DTD:435): the collection names.
    fn mongo_collections(
        &self,
        connection_id: String,
        database: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.previewTransferOwnership` (Task 7).
    fn preview_ownership(
        &self,
        request: TransferRequest,
    ) -> LocalBoxFuture<'static, Result<TransferOwnershipPreview, String>>;
    /// `api.startTransfer` (Task 7): the run spawns now on the runtime, events go to `progress`. The
    /// sender drops with the run, so a receiver drained to `None` has seen every event.
    fn start(
        &self,
        request: TransferRequest,
        progress: mpsc::UnboundedSender<TransferProgress>,
    ) -> LocalBoxFuture<'static, Result<(), String>>;
}

/// The backend over `dbx-core` / `dbx-app`. Errors are scrubbed of the connection's secrets.
#[derive(Clone)]
pub struct AppTransferBackend {
    services: Services,
    executor: Executor,
}

impl AppTransferBackend {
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

/// Every copy of the connection that may hold a secret (the live one and the saved, vault-hydrated
/// one), for scrubbing text only. Runs on the runtime.
async fn secret_configs(services: &Services, connection_id: &str) -> Vec<ConnectionConfig> {
    let mut configs: Vec<ConnectionConfig> =
        services.state.configs.read().await.get(connection_id).cloned().into_iter().collect();
    if let Ok(Some(saved)) = services.connections().get(connection_id).await {
        configs.push(saved);
    }
    configs
}

/// A progress event with the secrets of `configs` removed from its error text.
fn scrub_progress(mut event: TransferProgress, configs: &[ConnectionConfig]) -> TransferProgress {
    event.error = event.error.map(|text| scrub_secrets(&text, configs));
    event
}

impl TransferBackend for AppTransferBackend {
    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>> {
        // `Executor::ensure_connected` runs on the runtime itself.
        let executor = self.executor.clone();
        Box::pin(async move {
            match executor.ensure_connected(&config.id).await {
                Ok(()) => Ok(()),
                Err(text) => Err(executor.scrub_error(&config.id, text).await),
            }
        })
    }

    fn catalogs(&self, connection_id: String) -> LocalBoxFuture<'static, Result<Vec<CatalogInfo>, String>> {
        let state = self.state();
        let id = connection_id.clone();
        self.on_runtime(&connection_id, move || async move {
            boxed_future(|| dbx_core::schema::list_doris_catalogs_core(&state, &id)).await
        })
    }

    fn namespace_options(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let services = self.services.clone();
        let id = config.id.clone();
        self.on_runtime(&id, move || async move {
            if config.db_type.as_str() == "mongodb" {
                let names =
                    boxed_future(|| dbx_core::mongo_ops::mongo_list_databases_core(&services.state, &config.id))
                        .await?;
                return Ok(database_options_for_connection(names, &config));
            }
            boxed_future(|| namespace_options(&services, &config)).await
        })
    }

    fn catalog_namespace_options(
        &self,
        config: ConnectionConfig,
        catalog: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.state();
        let id = config.id.clone();
        self.on_runtime(&id, move || async move {
            let databases =
                boxed_future(|| dbx_core::schema::list_doris_catalog_databases_core(&state, &config.id, &catalog))
                    .await?;
            Ok(database_options_for_connection(databases.into_iter().map(|database| database.name).collect(), &config))
        })
    }

    fn schemas(&self, connection_id: String, database: String) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.state();
        let id = connection_id.clone();
        self.on_runtime(&connection_id, move || async move {
            boxed_future(|| dbx_core::schema::list_schemas_core(&state, &id, &database)).await
        })
    }

    fn tables(
        &self,
        connection_id: String,
        database: String,
        schema: String,
        catalog: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        let state = self.state();
        let id = connection_id.clone();
        self.on_runtime(&connection_id, move || async move {
            if let Some(catalog) =
                boxed_future(|| dbx_core::schema::resolve_external_doris_catalog(&state, &id, catalog.as_deref())).await
            {
                return boxed_future(|| {
                    dbx_core::schema::list_doris_catalog_tables_core(
                        &state, &id, &catalog, &database, None, None, None, None, None,
                    )
                })
                .await;
            }
            boxed_future(|| {
                dbx_core::schema::list_tables_core(&state, &id, &database, &schema, None, None, None, None, None)
            })
            .await
        })
    }

    fn objects(
        &self,
        connection_id: String,
        database: String,
        schema: String,
        kind: TransferObjectKind,
        catalog: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.state();
        let id = connection_id.clone();
        self.on_runtime(&connection_id, move || async move {
            let object_types = vec![kind_name(kind).to_string()];
            // `T:schema.rs:240-265`: an external catalog lists through its table listing.
            if let Some(catalog) =
                boxed_future(|| dbx_core::schema::resolve_external_doris_catalog(&state, &id, catalog.as_deref())).await
            {
                let tables = boxed_future(|| {
                    dbx_core::schema::list_doris_catalog_tables_core(
                        &state,
                        &id,
                        &catalog,
                        &database,
                        None,
                        None,
                        None,
                        Some(object_types.as_slice()),
                        None,
                    )
                })
                .await?;
                return Ok(tables.into_iter().map(|table| table.name).collect());
            }
            let objects = boxed_future(|| {
                dbx_core::schema::list_objects_core(
                    &state,
                    &id,
                    &database,
                    &schema,
                    None,
                    None,
                    None,
                    Some(object_types.as_slice()),
                    None,
                )
            })
            .await?;
            Ok(objects.into_iter().map(|object| object.name).collect())
        })
    }

    fn mongo_collections(
        &self,
        connection_id: String,
        database: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.state();
        let id = connection_id.clone();
        self.on_runtime(&connection_id, move || async move {
            let collections =
                boxed_future(|| dbx_core::mongo_ops::mongo_list_collections_core(&state, &id, &database)).await?;
            Ok(collections.into_iter().map(|collection| collection.name).collect())
        })
    }

    fn preview_ownership(
        &self,
        request: TransferRequest,
    ) -> LocalBoxFuture<'static, Result<TransferOwnershipPreview, String>> {
        let state = self.state();
        let target = request.target_connection_id.clone();
        self.on_runtime(&target, move || async move {
            boxed_future(|| dbx_app::transfer::preview_transfer_ownership(state, request)).await
        })
    }

    fn start(
        &self,
        request: TransferRequest,
        progress: mpsc::UnboundedSender<TransferProgress>,
    ) -> LocalBoxFuture<'static, Result<(), String>> {
        let state = self.state();
        let services = self.services.clone();
        // Spawned now, not on the first poll: once called, the run goes on to its end.
        let job = services::runtime().map(|runtime| {
            runtime.spawn(boxed_future(|| async move {
                let mut configs = secret_configs(&services, &request.source_connection_id).await;
                configs.extend(secret_configs(&services, &request.target_connection_id).await);
                let for_events = configs.clone();
                // The sender moves into the callback and drops with the run.
                dbx_app::transfer::start_transfer(state, request, move |event| {
                    let _ = progress.unbounded_send(scrub_progress(event, &for_events));
                })
                .await
                .map_err(|text| scrub_secrets(&text, &configs))
            }))
        });
        Box::pin(async move { job?.await.map_err(|error| format!("dbx-core task failed: {error}"))? })
    }
}

/// Test seam: when this global is set, the workspace opens the dialog over this backend instead of
/// [`AppTransferBackend`].
#[derive(Clone)]
pub struct TransferTestBackend(pub Rc<dyn TransferBackend>);

impl gpui_kit::Global for TransferTestBackend {}
