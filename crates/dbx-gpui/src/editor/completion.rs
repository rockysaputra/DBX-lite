//! The editor side of SQL completion: the schema metadata a query tab completes from
//! ([`SchemaCache`], loaded off the foreground thread on the dbx-core runtime) and the adapter from
//! [`crate::sql::completion`] to gpui-component's `CompletionProvider` (in `editor/mod.rs`).

use std::sync::Arc;

use dbx_core::connection::AppState;
use futures::stream::{self, StreamExt};

use super::insert_hints::MetadataSource;
use crate::core_session::CoreSession;
use crate::query::executor::QueryTarget;
use crate::sql::completion::namespace::{supports_database_name_completion, Request};
use crate::sql::completion::{Column, ForeignKey, OrderedMap, Routine, SchemaSnapshot, Table};
use dbx_core::models::connection::DatabaseType;

pub use crate::sql::completion::{CompletionItem, ItemKind};

/// Tables whose columns are loaded for column completion. A schema with more tables completes
/// the others' names only (parity-gaps: "Completion schema").
const COLUMN_LOAD_LIMIT: usize = 100;
/// Column queries in flight at once while the completion schema loads.
const COLUMN_LOAD_CONCURRENCY: usize = 4;

/// The completion metadata of one query target: tables and views, their columns, routines and
/// the database's schemas ([`SchemaSnapshot`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SchemaCache(pub SchemaSnapshot);

impl SchemaCache {
    /// The metadata of a query tab's target. Runs on the dbx-core runtime; the connection must be
    /// open (an unknown or closed one is an `Err`, and the editor keeps its old schema). Dropping
    /// the future aborts the load: a superseded load stops querying the server.
    pub async fn load(state: Arc<AppState>, target: &QueryTarget) -> Result<SchemaCache, String> {
        let target = target.clone();
        let runtime = crate::services::runtime()?;
        let task = AbortOnDrop(runtime.spawn(async move { load_from_state(&state, &target).await }));
        task.await.map_err(|error| format!("dbx-core task failed: {error}"))?
    }

    /// The fixture path: a `CoreSession`'s own connection and database.
    pub async fn load_for_session(session: &CoreSession) -> Result<SchemaCache, String> {
        let target = QueryTarget {
            connection_id: session.connection_id.clone(),
            database: session.database.clone(),
            schema: None,
            catalog: None,
        };
        Self::load(session.state.clone(), &target).await
    }

    /// A schema of bare table names and their column names (tests).
    #[cfg(test)]
    pub(crate) fn from_parts(tables: Vec<String>, columns: std::collections::HashMap<String, Vec<String>>) -> Self {
        let mut snapshot = SchemaSnapshot::default();
        for table in &tables {
            snapshot.tables.push(Table { name: table.clone(), kind: Some("table".into()), ..Default::default() });
            if let Some(names) = columns.get(table) {
                snapshot.columns_by_table.insert(
                    table.clone(),
                    names
                        .iter()
                        .map(|name| Column { name: name.clone(), table: table.clone(), ..Default::default() })
                        .collect(),
                );
            }
        }
        SchemaCache(snapshot)
    }
}

/// A runtime task that is aborted when its handle is dropped (it stops at its next await).
pub(super) struct AbortOnDrop<T>(pub(super) tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<T> std::future::Future for AbortOnDrop<T> {
    type Output = Result<T, tokio::task::JoinError>;

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.0).poll(cx)
    }
}

async fn load_from_state(state: &AppState, target: &QueryTarget) -> Result<SchemaCache, String> {
    let config = state.configs.read().await.get(&target.connection_id).cloned().ok_or("The connection is not open")?;
    let schema =
        crate::sidebar::children::object_tree_query_schema(&config, &target.database, target.schema.as_deref());
    let tables = dbx_core::schema::list_tables_core(
        state,
        &target.connection_id,
        &target.database,
        &schema,
        None,
        None,
        None,
        None,
        None,
    )
    .await?;
    let current_schema = (!schema.is_empty()).then(|| schema.clone());
    let table_items: Vec<Table> = tables
        .iter()
        .map(|table| Table {
            name: table.name.clone(),
            schema: current_schema.clone(),
            kind: Some(if table.table_type.eq_ignore_ascii_case("VIEW") { "view".into() } else { "table".into() }),
            table_type: Some(table.table_type.clone()),
            ..Default::default()
        })
        .collect();
    // A few column queries at a time, in table order. A table whose columns cannot be read (no
    // permission, a broken view) only loses its own column completion.
    let schema_ref = &schema;
    // A Doris / StarRocks external catalog: the generic object endpoints are catalogless and
    // would read the internal catalog (QE:5379 `shouldLoadCompletionObjects`).
    let external_catalog = target.catalog.as_deref().is_some_and(|catalog| !catalog.is_empty());
    let names: Vec<String> = tables.iter().take(COLUMN_LOAD_LIMIT).map(|table| table.name.clone()).collect();
    type TableLoad = (String, Result<Vec<dbx_core::db::ColumnInfo>, String>, Vec<dbx_core::db::ForeignKeyInfo>);
    let loads: Vec<TableLoad> = stream::iter(names)
        .map(|table| async move {
            let found =
                dbx_core::schema::get_columns_core(state, &target.connection_id, &target.database, schema_ref, &table)
                    .await;
            // The foreign keys behind the FK JOIN suggestions (QE:5642 `ensureForeignKeysForTables`).
            // A table whose keys cannot be read just has none.
            let foreign_keys = if external_catalog {
                Vec::new()
            } else {
                dbx_core::schema::list_foreign_keys_core(
                    state,
                    &target.connection_id,
                    &target.database,
                    schema_ref,
                    &table,
                )
                .await
                .unwrap_or_default()
            };
            (table, found, foreign_keys)
        })
        .buffered(COLUMN_LOAD_CONCURRENCY)
        .collect()
        .await;
    let mut columns_by_table: OrderedMap<Vec<Column>> = OrderedMap::new();
    let mut foreign_keys_by_table: OrderedMap<Vec<ForeignKey>> = OrderedMap::new();
    for (table, found, foreign_keys) in loads {
        if !foreign_keys.is_empty() {
            // `completionCacheKey`: `schema.table` with a schema, else the bare name.
            let key = match &current_schema {
                Some(schema) => format!("{schema}.{table}"),
                None => table.clone(),
            };
            let keys = foreign_keys
                .into_iter()
                .map(|fk| ForeignKey {
                    name: fk.name,
                    column: fk.column,
                    ref_schema: fk.ref_schema,
                    ref_table: fk.ref_table,
                    ref_column: fk.ref_column,
                })
                .collect();
            foreign_keys_by_table.insert(key, keys);
        }
        let Ok(found) = found else { continue };
        let columns: Vec<Column> = found
            .into_iter()
            .map(|column| Column {
                name: column.name,
                table: table.clone(),
                schema: current_schema.clone(),
                data_type: Some(column.data_type),
                is_nullable: Some(column.is_nullable),
                comment: column.comment,
                ..Default::default()
            })
            .collect();
        // `schema.table` and, in the current schema, the bare name (QE's `columnsByTable`).
        if let Some(schema) = &current_schema {
            columns_by_table.insert(format!("{schema}.{table}"), columns.clone());
        }
        columns_by_table.insert(table, columns);
    }
    let routine_types = ["FUNCTION".to_string(), "PROCEDURE".to_string()];
    let routines = if external_catalog {
        Vec::new()
    } else {
        load_routines(state, target, &schema, &current_schema, &routine_types).await
    };
    let schemas =
        dbx_core::schema::list_schemas_core(state, &target.connection_id, &target.database).await.unwrap_or_default();
    // Doris / StarRocks catalogs (the sidebar's catalog level). SC itself does not read them yet.
    let catalogs = if matches!(config.db_type, DatabaseType::Doris | DatabaseType::StarRocks) {
        dbx_core::schema::list_doris_catalogs_core(state, &target.connection_id)
            .await
            .map(|catalogs| catalogs.into_iter().map(|catalog| catalog.name).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // `listCompletionDatabases`: the other databases complete as qualifiers (QE:5477). A failure
    // only loses them.
    let databases = if supports_database_name_completion(Some(config.db_type.as_str())) {
        dbx_core::schema::list_databases_core(state, &target.connection_id)
            .await
            .map(|databases| {
                crate::sidebar::visible::filter_database_names(
                    databases.into_iter().map(|database| database.name).collect(),
                    &config,
                )
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(SchemaCache(SchemaSnapshot {
        tables: table_items,
        routines,
        columns_by_table,
        foreign_keys_by_table,
        schemas,
        catalogs,
        current_schema,
        databases,
        current_database: Some(target.database.clone()),
    }))
}

/// What one [`Request`] loaded.
#[derive(Debug, Clone, PartialEq)]
pub enum NamespaceLoad {
    Schemas(Vec<String>),
    Tables(Vec<Table>),
}

/// Loads the schemas of another database or the tables of another database or schema
/// (`listCompletionSchemas` / `listCompletionTables`) on the dbx-core runtime. Dropping the future
/// aborts the load.
pub async fn load_namespace(source: MetadataSource, request: Request) -> Result<NamespaceLoad, String> {
    let runtime = crate::services::runtime()?;
    let task = AbortOnDrop(runtime.spawn(async move { load_namespace_on_runtime(&source, &request).await }));
    task.await.map_err(|error| format!("dbx-core task failed: {error}"))?
}

async fn load_namespace_on_runtime(source: &MetadataSource, request: &Request) -> Result<NamespaceLoad, String> {
    let state = &source.state;
    let connection_id = &source.target.connection_id;
    match request {
        Request::Schemas { database } => {
            Ok(NamespaceLoad::Schemas(dbx_core::schema::list_schemas_core(state, connection_id, database).await?))
        }
        Request::Tables { database, schema } => {
            let config = state.configs.read().await.get(connection_id).cloned().ok_or("The connection is not open")?;
            let query_schema = crate::sidebar::children::object_tree_query_schema(&config, database, schema.as_deref());
            let tables = dbx_core::schema::list_tables_core(
                state,
                connection_id,
                database,
                &query_schema,
                None,
                None,
                None,
                None,
                None,
            )
            .await?;
            let table_schema = schema.clone().or_else(|| (!query_schema.is_empty()).then_some(query_schema));
            Ok(NamespaceLoad::Tables(
                tables
                    .into_iter()
                    .map(|table| Table {
                        kind: Some(if table.table_type.eq_ignore_ascii_case("VIEW") { "view" } else { "table" }.into()),
                        table_type: Some(table.table_type),
                        name: table.name,
                        database: Some(database.clone()),
                        schema: table_schema.clone(),
                        ..Default::default()
                    })
                    .collect(),
            ))
        }
    }
}

async fn load_routines(
    state: &AppState,
    target: &QueryTarget,
    schema: &str,
    current_schema: &Option<String>,
    routine_types: &[String],
) -> Vec<Routine> {
    dbx_core::schema::list_objects_core(
        state,
        &target.connection_id,
        &target.database,
        schema,
        None,
        None,
        None,
        Some(routine_types),
        None,
    )
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|object| Routine {
        name: object.name,
        schema: object.schema.or_else(|| current_schema.clone()),
        kind: object.object_type.to_lowercase(),
        signature: object.signature,
        comment: object.comment,
        ..Default::default()
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The foreign keys land per owner table (`completionCacheKey`), so SC's FK JOIN conditions
    /// and related-table suggestions have them.
    #[test]
    fn schema_cache_loads_foreign_keys() {
        let data_dir = tempfile::tempdir().unwrap();
        let db_dir = tempfile::tempdir().unwrap();
        let session = CoreSession::open_sqlite(data_dir.path(), &db_dir.path().join("fk.sqlite")).unwrap();
        futures::executor::block_on(async {
            session.execute("create table users (id integer primary key)", 10).await.unwrap();
            session
                .execute("create table orders (id integer, user_id integer references users(id))", 10)
                .await
                .unwrap();
            let cache = SchemaCache::load_for_session(&session).await.unwrap();
            let (key, keys) = cache
                .0
                .foreign_keys_by_table
                .iter()
                .find(|(key, _)| key.ends_with("orders"))
                .expect("orders has a foreign key");
            assert!(key == "orders" || key.ends_with(".orders"));
            assert_eq!(
                (keys[0].column.as_str(), keys[0].ref_table.as_str(), keys[0].ref_column.as_str()),
                ("user_id", "users", "id")
            );
            assert!(cache.0.catalogs.is_empty(), "catalogs are Doris / StarRocks only");
        });
    }

    #[test]
    fn schema_cache_loads_from_sqlite() {
        let data_dir = tempfile::tempdir().unwrap();
        let db_dir = tempfile::tempdir().unwrap();
        let session = CoreSession::open_sqlite(data_dir.path(), &db_dir.path().join("c.sqlite")).unwrap();
        futures::executor::block_on(async {
            session.execute("create table orders (id integer, user_id integer)", 10).await.unwrap();
            let cache = SchemaCache::load_for_session(&session).await.unwrap();
            assert!(cache.0.tables.iter().any(|t| t.name == "orders"));
            let columns = cache.0.columns_by_table.get("orders").expect("orders columns");
            assert_eq!(columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["id", "user_id"]);
        });
    }
}
