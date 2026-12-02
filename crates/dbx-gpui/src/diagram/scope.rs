//! The diagram's scope data: the database and schema pickers (`loadDatabases`, `loadSchemas`,
//! `SDD:1236-1292`), and [`CoreDiagramBackend`], the dbx-core backend of the whole dialog.
//! Every call runs on `services::runtime()` through `CoreStructureBackend::run`.

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use futures::future::LocalBoxFuture;

use crate::query::executor::Executor;
use crate::services::{boxed_future, Services};
use crate::sidebar::template_data::{database_options, namespace_options};
use crate::structure::metadata::{StructureMetadataBackend, StructureTarget};
use crate::structure::runtime::CoreStructureBackend;

/// The pickers' data.
pub trait DiagramScopeBackend {
    /// `loadDatabases` (`SDD:1236-1262`): ensure connected, then the visible database names.
    fn databases(&self, config: &ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.listSchemas(connectionId, database)` (`SDD:1277`).
    fn schemas(&self, connection_id: &str, database: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
}

/// Everything the diagram dialog asks of the app.
pub trait DiagramBackend: StructureMetadataBackend + DiagramScopeBackend {}
impl<T: StructureMetadataBackend + DiagramScopeBackend> DiagramBackend for T {}

#[derive(Clone)]
pub struct CoreDiagramBackend {
    inner: CoreStructureBackend,
    services: Services,
    executor: Executor,
}

impl CoreDiagramBackend {
    pub fn new(services: Services, executor: Executor) -> Self {
        Self { inner: CoreStructureBackend::new(services.clone(), executor.clone()), services, executor }
    }
}

impl DiagramScopeBackend for CoreDiagramBackend {
    fn databases(&self, config: &ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let (executor, services, config) = (self.executor.clone(), self.services.clone(), config.clone());
        let id = config.id.clone();
        let list = self.inner.run(&id, move |_| async move {
            // A Dameng "database" is a schema (`SDD:1245-1247`); the lite build has no Dameng, kept for parity.
            if config.db_type.as_str() == "dameng" {
                return namespace_options(&services, &config).await;
            }
            database_options(&services, &config).await
        });
        Box::pin(async move {
            // `await store.ensureConnected(id)` (`SDD:1243`).
            executor.ensure_connected(&id).await?;
            list.await
        })
    }

    fn schemas(&self, connection_id: &str, database: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let (id, database) = (connection_id.to_string(), database.to_string());
        self.inner.run(connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::list_schemas_core(&state, &id, &database)).await
        })
    }
}

impl StructureMetadataBackend for CoreDiagramBackend {
    fn ensure_connected(&self, connection_id: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        self.inner.ensure_connected(connection_id)
    }
    fn columns(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        self.inner.columns(t)
    }
    fn indexes(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        self.inner.indexes(t)
    }
    fn foreign_keys(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        self.inner.foreign_keys(t)
    }
    fn constraints(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        self.inner.constraints(t)
    }
    fn triggers(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        self.inner.triggers(t)
    }
    fn table_comment(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.inner.table_comment(t)
    }
    fn list_tables(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        self.inner.list_tables(t)
    }
    fn list_source_tables(
        &self,
        t: &StructureTarget,
        filter: Option<String>,
        limit: usize,
        offset: usize,
    ) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        self.inner.list_source_tables(t, filter, limit, offset)
    }
    fn table_owner(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.inner.table_owner(t)
    }
    fn partition_status(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        self.inner.partition_status(t)
    }
    fn mysql_auto_increment(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.inner.mysql_auto_increment(t)
    }
    fn data_types(&self, connection_id: &str, database: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.inner.data_types(connection_id, database)
    }
    fn query(
        &self,
        connection_id: &str,
        database: &str,
        sql: String,
        max_rows: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        self.inner.query(connection_id, database, sql, max_rows)
    }
}
