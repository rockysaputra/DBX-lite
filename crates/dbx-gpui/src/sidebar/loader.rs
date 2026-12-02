//! The tree's children over dbx-core: connect, disconnect and "load the children of this row".
//! Async work belongs on [`crate::services::runtime`], never the foreground executor.
//!
//! Mirrors `connectionStore.ts` (`loadDatabases` :4386, `loadSchemas` :5175,
//! `loadSqlServerDatabaseObjects` :5269, `loadTables` :5569, `loadObjectGroupChildren` :5724,
//! `loadMoreObjectGroupChildren` :5889, `loadAllObjectGroupChildren` :6186, `loadTableGroups`
//! :6267 and the leaf loaders :6414-6644) and the dispatch in `SidebarTreeRuntimeHost.vue`
//! :738-1048. The schema cache (Task 4) sits in front of these calls; here every load asks the
//! backend.
//!
//! Loads of one connection run one at a time (`runTreeMetadataLoad`), so a 10k-table refresh
//! cannot starve the others. A backend call that outlives `withMetadataLoadTimeout` fails with
//! the same message as Vue.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use dbx_core::db::{LinkedServerInfo, ObjectInfo, TableInfo};
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema as core;

use super::children::{
    self, column_nodes, connection_root_schema_nodes, constraint_nodes, database_nodes,
    decorate_databases_with_queries, extension_node, extension_nodes, foreign_key_nodes, index_nodes,
    linked_catalog_nodes, linked_runtime_database, linked_schema_nodes, linked_server_nodes, linked_server_root_node,
    load_more_node, load_more_target, object_group_parent_id, object_kinds_for_group, object_tree_node_schema,
    object_tree_query_schema, schema_node_has_loadable_name, schema_nodes, should_discover_jdbc_schemas,
    sort_schema_entries, spanner_display_database, sql_server_schema_nodes, table_child_groups, table_infos_as_objects,
    trigger_nodes, with_connection_utility_nodes, with_queries_root, GroupedScope, SchemaEntry,
};
use super::node::{NodeType, TreeNode};
use super::tables::{
    folder_placeholders, should_include_default_database_node, sidebar_object_kinds, table_metadata_capabilities,
    uses_database_object_tree_mode, uses_tree_schema_mode,
};
use super::visible::{filter_database_names, filter_schema_names};
use crate::connections::connect_flow::{connect_with_prompt, PasswordPrompter};
use crate::connections::rules::{connection_uses_connection_root_schema_mode, effective_database_type};
use crate::services::{boxed_future as boxed, Services};

/// `METADATA_LOAD_MIN_TIMEOUT_MS` (connectionStore.ts:183).
const METADATA_LOAD_MIN_TIMEOUT_MS: u64 = 15_000;
/// `METADATA_LOAD_DISABLED_QUERY_TIMEOUT_MS` (:184): the limit when the connection's query timeout is 0.
const METADATA_LOAD_DISABLED_QUERY_TIMEOUT_MS: u64 = 60_000;
/// The page size when the setting is missing or not positive (`sidebarObjectGroupPageSize`, :254-258).
pub const FALLBACK_PAGE_SIZE: usize = 500;

/// What a load needs besides the services: the connection and two settings.
#[derive(Clone)]
pub struct LoadContext {
    pub config: ConnectionConfig,
    /// `desktopSettings.sidebar_table_page_size`, see [`page_size_from_setting`].
    pub page_size: usize,
    pub show_system_schemas: bool,
    /// The sidebar search query (`activeTreeLoadSearchFilter`): an object folder then lists only
    /// the objects whose name matches, in one request without paging, and nothing is cached.
    pub search_filter: Option<String>,
    /// The user's table-name filters (`sidebarTableNameFilters`, "Filters…" in a folder's menu):
    /// a folder lists only the names its scope's filter lets through.
    pub table_name_filters: Arc<super::table_name_filter::TableNameFilters>,
    /// `sidebarObjectDisplay === "simple"`: database and schema rows list their tables directly
    /// (no object folders).
    pub simple_display: bool,
}

/// What a row loads: its rows, or nothing (a leaf, or a type this phase does not load).
#[derive(Clone, Debug, PartialEq)]
pub enum Children {
    Nodes(Vec<TreeNode>),
    None,
}

impl Children {
    pub fn nodes(self) -> Option<Vec<TreeNode>> {
        match self {
            Children::Nodes(nodes) => Some(nodes),
            Children::None => None,
        }
    }
}

/// `sidebarObjectGroupPageSize`: the setting when positive, else 500.
pub fn page_size_from_setting(setting: Option<usize>) -> usize {
    setting.filter(|size| *size > 0).unwrap_or(FALLBACK_PAGE_SIZE)
}

/// `metadataLoadTimeoutMs`.
pub fn metadata_load_timeout(config: &ConnectionConfig) -> Duration {
    let secs = config.query_timeout_secs;
    if secs == 0 {
        return Duration::from_millis(METADATA_LOAD_DISABLED_QUERY_TIMEOUT_MS);
    }
    Duration::from_millis(((secs + 5) * 1000).max(METADATA_LOAD_MIN_TIMEOUT_MS))
}

/// `withMetadataLoadTimeout`. `work` builds the request on the heap (`services::boxed_future`:
/// every awaited future in this file is built that way to keep debug poll frames small).
async fn with_timeout<T, F>(ctx: &LoadContext, label: &str, work: impl FnOnce() -> F) -> Result<T, String>
where
    F: Future<Output = Result<T, String>>,
{
    with_limit(metadata_load_timeout(&ctx.config), label, work).await
}

async fn with_limit<T, F>(limit: Duration, label: &str, work: impl FnOnce() -> F) -> Result<T, String>
where
    F: Future<Output = Result<T, String>>,
{
    match tokio::time::timeout(limit, boxed(work)).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "Connection timed out while loading {label} after {}s. Please check the network or VPN and try again.",
            limit.as_millis().div_ceil(1000)
        )),
    }
}

/// One queue per connection (`runTreeMetadataLoad`).
fn load_queue(connection_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static QUEUES: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let mut queues = QUEUES.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    queues.entry(connection_id.to_string()).or_default().clone()
}

/// Whether the tree loads children for this connection in this phase. The Lite SQL types do;
/// the non-SQL Lite types (Redis, MongoDB, DynamoDB, Elasticsearch, Cassandra, VictoriaMetrics)
/// and types the Lite picker does not offer return no children (P5).
pub fn is_sql_loadable(config: &ConnectionConfig) -> bool {
    matches!(
        config.db_type.as_str(),
        "mysql"
            | "postgres"
            | "sqlite"
            | "clickhouse"
            | "sqlserver"
            | "oracle"
            | "databricks"
            | "firebird"
            | "snowflake"
            | "db2"
            | "informix"
            | "jdbc"
            | "spanner"
            | "iris"
    )
}

// ---------------------------------------------------------------------------------------------
// Connect and disconnect
// ---------------------------------------------------------------------------------------------

/// `connectionStore.connect` without the tree bookkeeping, which the view keeps (its attempt
/// counters, `view/tree.rs`): the password prompt, the
/// retry for a missing password and "Remember password" are in `connect_with_prompt`. Returns
/// the connection id.
pub async fn connect(
    services: &Services,
    config: ConnectionConfig,
    prompter: &dyn PasswordPrompter,
) -> Result<String, String> {
    connect_with_prompt(services, config, prompter).await
}

/// `ensureConnected` (connectionStore.ts:4106): a live, healthy pool is kept, otherwise the
/// connection is opened again (with the prompt).
pub async fn ensure_connected(
    services: &Services,
    config: ConnectionConfig,
    prompter: &dyn PasswordPrompter,
) -> Result<String, String> {
    ensure_connected_while(services, config, prompter, &|| true).await
}

/// [`ensure_connected`] for a background load: `still_current` says whether the user has not
/// disconnected since the load was asked for. A load that finds its pool gone after a disconnect
/// fails as a cancelled attempt instead of reconnecting (Vue: `isCurrentConnectionStateRevision`,
/// CS:4106-4135).
pub async fn ensure_connected_while(
    services: &Services,
    config: ConnectionConfig,
    prompter: &dyn PasswordPrompter,
    still_current: &(dyn Fn() -> bool + Send + Sync),
) -> Result<String, String> {
    if services.state.check_connection_health(&config.id).await.is_ok() {
        return Ok(config.id);
    }
    if !still_current() {
        return Err(crate::connection_dialog::footer::CONNECTION_ATTEMPT_CANCELLED_MESSAGE.to_string());
    }
    let outcome = connect_with_prompt(services, config.clone(), prompter).await;
    scrub_connect_outcome(services, &config, outcome).await
}

/// A connect error with the connection's secrets replaced (the live config, the saved one hydrated
/// from the vault, and any URL password the text carries): the toast, the banner and the load row
/// all show this text. `Executor::scrub_error` does the same for the Run path.
pub async fn scrub_connect_outcome<T>(
    services: &Services,
    config: &ConnectionConfig,
    outcome: Result<T, String>,
) -> Result<T, String> {
    let text = match outcome {
        Ok(value) => return Ok(value),
        Err(text) => text,
    };
    let mut configs: Vec<ConnectionConfig> = vec![config.clone()];
    configs.extend(crate::secrets::secret_configs(services, &config.id).await);
    Err(crate::query::executor::scrub_secrets(&text, &configs))
}

/// `connectionStore.disconnect`'s backend half. It also supersedes a connect still in flight
/// (`dbx_app::connect::disconnect` without a client attempt), which is how "cancel connecting"
/// stops the backend; a late `Ok` is then dropped by the view's attempt counter.
pub async fn disconnect(services: &Services, connection_id: &str) -> Result<(), String> {
    dbx_app::connect::disconnect(&services.state, connection_id, None).await
}

/// `disconnectAndForgetConnectionPassword` (connectionStore.ts:4063): disconnect, then forget the
/// password typed for this run. Fails when no such password was kept.
pub async fn disconnect_and_forget_password(services: &Services, connection_id: &str) -> Result<(), String> {
    disconnect(services, connection_id).await?;
    dbx_app::connect::forget_session_credential(&services.state, connection_id).await
}

// ---------------------------------------------------------------------------------------------
// Children
// ---------------------------------------------------------------------------------------------

/// `loadTreeNodeChildren`: the rows under `node`, dispatched on its type and the connection's
/// effective type (SidebarTreeRuntimeHost.vue:738-1048). The connection must be open
/// (see [`ensure_connected`]); the Queries row is part of every database's children.
pub async fn load_children(services: &Services, ctx: &LoadContext, node: &TreeNode) -> Result<Children, String> {
    let Some(connection_id) = node.connection_id.as_deref() else { return Ok(Children::None) };
    if is_redis(&ctx.config) {
        // Only the connection row lists anything (its databases); the rest of the Redis tree is
        // the key browser. Redis never reads or writes the tree cache (`is_sql_loadable` is false).
        if node.node_type != NodeType::Connection {
            return Ok(Children::None);
        }
        let queue = load_queue(connection_id);
        let _turn = queue.lock().await;
        return boxed(|| redis_connection_children(services, ctx, node)).await.map(Children::Nodes);
    }
    if is_mongo(&ctx.config) {
        // Never the tree cache (`is_sql_loadable` is false); the legacy driver profile loads the same way.
        let queue = load_queue(connection_id);
        let _turn = queue.lock().await;
        return boxed(|| mongo_children(services, ctx, node)).await;
    }
    if !is_sql_loadable(&ctx.config) {
        return Ok(Children::None);
    }
    let queue = load_queue(connection_id);
    let _turn = queue.lock().await;
    boxed(|| load_children_unqueued(services, ctx, node)).await
}

/// The label `loadRedisDatabases` gives `withMetadataLoadTimeout` (connectionStore.ts:4609).
const REDIS_DATABASES_LABEL: &str = "Redis databases";

fn is_redis(config: &ConnectionConfig) -> bool {
    config.db_type.as_str() == "redis"
}

/// `loadRedisDatabases` (connectionStore.ts:4607-4640): `list_databases`, then one row per visible database.
async fn redis_connection_children(
    services: &Services,
    ctx: &LoadContext,
    node: &TreeNode,
) -> Result<Vec<TreeNode>, String> {
    let connection_id = connection_id_of(node)?;
    let dbs =
        with_timeout(ctx, REDIS_DATABASES_LABEL, || dbx_app::redis::list_databases(&services.state, connection_id))
            .await?;
    Ok(crate::redis::sidebar::redis_database_nodes(connection_id, &ctx.config, &dbs))
}

/// The label `loadMongoDatabases` gives `withMetadataLoadTimeout` (connectionStore.ts:4914).
const MONGO_DATABASES_LABEL: &str = "MongoDB databases";

fn is_mongo(config: &ConnectionConfig) -> bool {
    config.db_type.as_str() == "mongodb"
}

/// The MongoDB branch of `loadTreeNodeChildren`: a connection row lists its databases
/// (`loadMongoDatabases`, with the metadata timeout) and a `mongo-db` row its collections
/// (`loadMongoCollections`, no timeout in Vue). P5.8 T2 extends this function with the
/// `mongo-collection` groups.
async fn mongo_children(services: &Services, ctx: &LoadContext, node: &TreeNode) -> Result<Children, String> {
    let connection_id = connection_id_of(node)?;
    match &node.node_type {
        NodeType::Connection => {
            let names = with_timeout(ctx, MONGO_DATABASES_LABEL, || {
                dbx_app::documents::list_databases(&services.state, connection_id)
            })
            .await?;
            Ok(Children::Nodes(crate::document::sidebar::mongo_database_nodes(connection_id, &ctx.config, names)))
        }
        NodeType::Other(name) if name == "mongo-db" => {
            let Some(database) = node.database.as_deref() else { return Ok(Children::None) };
            let infos = dbx_app::documents::list_collections(&services.state, connection_id, database).await?;
            Ok(Children::Nodes(crate::document::sidebar::mongo_collection_nodes(connection_id, database, infos)))
        }
        // R10 (temporary): a collection row is a leaf until P5.8 T2 loads its groups here.
        _ => Ok(Children::None),
    }
}

async fn load_children_unqueued(services: &Services, ctx: &LoadContext, node: &TreeNode) -> Result<Children, String> {
    let has_database = node.database.is_some();
    let nodes = match &node.node_type {
        NodeType::Connection => boxed(|| connection_children(services, ctx, node)).await?,
        NodeType::Database if has_database => boxed(|| database_children(services, ctx, node)).await?,
        NodeType::Schema if has_database => {
            let effective = effective_database_type(&ctx.config);
            if !schema_node_has_loadable_name(effective, node.schema.as_deref()) {
                return Ok(Children::None);
            }
            if ctx.simple_display {
                boxed(|| simple_children(services, ctx, node)).await?
            } else {
                schema_children_from(ctx, node)
            }
        }
        NodeType::Other(name) if name == "linked-server-schema" && has_database && node.schema.is_some() => {
            if ctx.simple_display {
                boxed(|| simple_children(services, ctx, node)).await?
            } else {
                schema_children_from(ctx, node)
            }
        }
        NodeType::LinkedServerRoot => boxed(|| linked_server_root_children(services, ctx, node)).await?,
        NodeType::LinkedServer => boxed(|| linked_catalog_children(services, ctx, node)).await?,
        NodeType::Other(name) if name == "linked-server-catalog" => {
            boxed(|| linked_schema_children(services, ctx, node)).await?
        }
        NodeType::Table | NodeType::View | NodeType::MaterializedView if has_database => {
            table_child_groups(node, &ctx.config)
        }
        NodeType::GroupColumns | NodeType::GroupIndexes | NodeType::GroupFkeys | NodeType::GroupConstraints
            if has_database && node.table_name.is_some() =>
        {
            boxed(|| table_leaf_children(services, ctx, node)).await?
        }
        NodeType::GroupTriggers if has_database && node.table_name.is_some() => {
            boxed(|| table_leaf_children(services, ctx, node)).await?
        }
        NodeType::GroupExtensions if has_database => boxed(|| extension_children(services, ctx, node)).await?,
        other if object_kinds_for_group(other).is_some() && has_database => {
            boxed(|| object_group_children(services, ctx, node)).await?
        }
        _ => return Ok(Children::None),
    };
    Ok(Children::Nodes(nodes))
}

fn connection_id_of(node: &TreeNode) -> Result<&str, String> {
    node.connection_id.as_deref().ok_or_else(|| "The row has no connection".to_string())
}

/// What `loadDatabases` lists under a connection, for the Lite SQL types
/// (connectionStore.ts:4444-4566), from what the backend answered: the schemas directly under
/// an Oracle-style connection, else the databases (default-database fallback, SQL Server's
/// "Linked Servers" row), then the user-admin row.
pub enum ConnectionData {
    /// `list_schemas` for a connection-root-schema type.
    RootSchemas(Vec<String>),
    /// `list_databases`, and SQL Server's `list_sqlserver_linked_servers`.
    Databases { names: Vec<String>, linked_servers: Vec<LinkedServerInfo> },
}

/// Whether the connection lists schemas (not databases) at its root.
pub fn connection_lists_root_schemas(config: &ConnectionConfig) -> bool {
    connection_uses_connection_root_schema_mode(config)
}

/// The rows under a connection row.
pub fn connection_children_from(ctx: &LoadContext, connection_id: &str, data: ConnectionData) -> Vec<TreeNode> {
    let config = &ctx.config;
    match data {
        ConnectionData::RootSchemas(schemas) => {
            let database = config.database.clone().unwrap_or_default();
            let visible = filter_schema_names(schemas, config, &database, ctx.show_system_schemas);
            with_connection_utility_nodes(connection_id, config, connection_root_schema_nodes(connection_id, &visible))
        }
        ConnectionData::Databases { names, linked_servers } => {
            let visible = filter_database_names(names, config);
            let effective = effective_database_type(config);
            let visible_refs: Vec<&str> = visible.iter().map(String::as_str).collect();
            let include_default = uses_tree_schema_mode(effective)
                || should_include_default_database_node(config.db_type.as_str(), &visible_refs);
            let spanner_label = |name: &str| spanner_display_database(name);
            let display: Option<&dyn Fn(&str) -> String> =
                if effective == "spanner" { Some(&spanner_label) } else { None };
            let mut nodes = database_nodes(connection_id, &visible, include_default, display);
            if config.db_type.as_str() == "sqlserver" {
                let database = linked_runtime_database(config);
                let mut root = linked_server_root_node(connection_id, &database);
                root.children = Some(linked_server_nodes(connection_id, &database, &linked_servers));
                nodes.push(root);
            }
            with_connection_utility_nodes(connection_id, config, decorate_databases_with_queries(nodes))
        }
    }
}

async fn connection_children(services: &Services, ctx: &LoadContext, node: &TreeNode) -> Result<Vec<TreeNode>, String> {
    let config = &ctx.config;
    let connection_id = connection_id_of(node)?;
    let state = &services.state;
    let data = if connection_lists_root_schemas(config) {
        let database = config.database.clone().unwrap_or_default();
        ConnectionData::RootSchemas(
            with_timeout(ctx, "schemas", || core::list_schemas_core(state, connection_id, &database)).await?,
        )
    } else {
        let databases = with_timeout(ctx, "databases", || core::list_databases_core(state, connection_id)).await?;
        let linked_servers = if config.db_type.as_str() == "sqlserver" {
            with_timeout(ctx, "linked servers", || core::list_sqlserver_linked_servers_core(state, connection_id))
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        ConnectionData::Databases {
            names: databases.into_iter().map(|database| database.name).collect(),
            linked_servers,
        }
    };
    Ok(connection_children_from(ctx, connection_id, data))
}

/// What a database row lists (RH:993-1006): SQL Server and the schema-tree types list schemas,
/// everything else puts the object folders straight under the database.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseLevel {
    SqlServerSchemas,
    Schemas,
    Folders,
}

pub fn database_level(config: &ConnectionConfig) -> DatabaseLevel {
    if config.db_type.as_str() == "sqlserver" {
        DatabaseLevel::SqlServerSchemas
    } else if uses_tree_schema_mode(effective_database_type(config)) && !uses_database_object_tree_mode(config) {
        DatabaseLevel::Schemas
    } else {
        DatabaseLevel::Folders
    }
}

/// What the backend answered for a database row.
pub enum DatabaseData {
    /// `loadSqlServerDatabaseObjects`: `list_schemas`.
    SqlServerSchemas(Vec<String>),
    /// `loadSchemas`: `list_schema_infos`.
    Schemas(Vec<SchemaEntry>),
    /// `loadTables`: nothing to ask.
    Folders,
}

/// The rows under a database row, with its Queries row. Every database has one, even with an
/// empty library.
pub fn database_children_from(ctx: &LoadContext, node: &TreeNode, data: DatabaseData) -> Vec<TreeNode> {
    let config = &ctx.config;
    let connection_id = node.connection_id.as_deref().unwrap_or_default();
    let database = node.database.as_deref().unwrap_or_default();
    let children = match data {
        DatabaseData::SqlServerSchemas(schemas) => {
            let visible = filter_schema_names(schemas, config, database, ctx.show_system_schemas);
            sql_server_schema_nodes(connection_id, database, &visible)
        }
        DatabaseData::Schemas(infos) => {
            let entries = sort_schema_entries(infos, effective_database_type(config) == "spanner");
            if entries.is_empty() && should_discover_jdbc_schemas(config) {
                // A generic JDBC driver that reports no schemas keeps the flat object tree (:5241-5247).
                folders_for(ctx, node)
            } else {
                let names: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
                let visible: std::collections::HashSet<String> =
                    filter_schema_names(names, config, database, ctx.show_system_schemas).into_iter().collect();
                let shown: Vec<SchemaEntry> =
                    entries.into_iter().filter(|entry| visible.contains(&entry.name)).collect();
                let mut nodes = schema_nodes(connection_id, database, &shown, config.db_type.as_str());
                if children::is_postgres_like_for_extensions(config.db_type.as_str()) {
                    nodes.push(extension_node(connection_id, database));
                }
                nodes
            }
        }
        DatabaseData::Folders => folders_for(ctx, node),
    };
    with_queries_root(node, children)
}

async fn database_children(services: &Services, ctx: &LoadContext, node: &TreeNode) -> Result<Vec<TreeNode>, String> {
    let connection_id = connection_id_of(node)?;
    let database = node.database.as_deref().unwrap_or_default();
    // Doris / StarRocks external catalogs are not loaded in this phase.
    if node.catalog.as_deref().is_some_and(|catalog| catalog != "internal") {
        return Ok(Vec::new());
    }
    let state = &services.state;
    let data = match database_level(&ctx.config) {
        DatabaseLevel::SqlServerSchemas => DatabaseData::SqlServerSchemas(
            with_timeout(ctx, "schemas", || core::list_schemas_core(state, connection_id, database)).await?,
        ),
        DatabaseLevel::Schemas => {
            let infos =
                with_timeout(ctx, "schemas", || core::list_schema_infos_core(state, connection_id, database)).await?;
            DatabaseData::Schemas(
                infos.into_iter().map(|info| SchemaEntry { name: info.name, comment: info.comment }).collect(),
            )
        }
        DatabaseLevel::Folders if ctx.simple_display => return boxed(|| simple_children(services, ctx, node)).await,
        DatabaseLevel::Folders => DatabaseData::Folders,
    };
    Ok(database_children_from(ctx, node, data))
}

/// The rows of a schema row: the object folders (`loadTables`).
pub fn schema_children_from(ctx: &LoadContext, node: &TreeNode) -> Vec<TreeNode> {
    folders_for(ctx, node)
}

/// `loadTables` in grouped mode (connectionStore.ts:5674-5686): the object folders for the
/// database or schema row, no backend call.
pub fn folders_for(ctx: &LoadContext, node: &TreeNode) -> Vec<TreeNode> {
    let config = &ctx.config;
    let connection_id = node.connection_id.clone().unwrap_or_default();
    let database = node.database.as_deref().unwrap_or_default();
    let schema = if node.node_type == NodeType::Database { None } else { node.schema.as_deref() };
    let effective_schema = object_tree_node_schema(config, database, schema);
    let kinds = sidebar_object_kinds(Some(effective_database_type(config)));
    let mut nodes = folder_placeholders(&node.id, &connection_id, database, effective_schema.as_deref(), kinds);
    if schema.is_none_or(str::is_empty) && children::is_postgres_like_for_extensions(config.db_type.as_str()) {
        nodes.push(extension_node(&connection_id, database));
    }
    nodes
}

/// One page of a folder: its rows, and the offset of the next page when the backend has more.
pub struct FolderPage {
    pub children: Vec<TreeNode>,
    pub next_offset: Option<usize>,
    pub tables_only: bool,
}

/// What the backend answered for a folder page: `list_tables` for TABLE / VIEW /
/// MATERIALIZED_VIEW folders, `list_objects` for routines and the rest.
pub enum FolderData {
    Tables(Vec<TableInfo>),
    Objects(Vec<ObjectInfo>),
}

/// Whether a folder lists tables / views only (so `list_tables` serves it).
pub fn folder_lists_tables(folder: &TreeNode) -> bool {
    object_kinds_for_group(&folder.node_type)
        .is_some_and(|kinds| kinds.iter().all(|kind| matches!(*kind, "TABLE" | "VIEW" | "MATERIALIZED_VIEW")))
}

/// `loadPagedTableGroupChildren` / `loadPagedObjectGroupChildren` (connectionStore.ts:2226-2340)
/// after the fetch (`limit = page + 1` was asked for): the page's rows and the next offset.
pub fn folder_page_from(
    ctx: &LoadContext,
    folder: &TreeNode,
    offset: usize,
    data: FolderData,
) -> Result<FolderPage, String> {
    let config = &ctx.config;
    let connection_id = connection_id_of(folder)?;
    let kinds =
        object_kinds_for_group(&folder.node_type).ok_or_else(|| "The row is not an object folder".to_string())?;
    let parent_id = object_group_parent_id(folder).ok_or_else(|| "The folder id has no parent".to_string())?;
    let database = folder.database.as_deref().unwrap_or_default();
    let effective_schema = object_tree_node_schema(config, database, folder.schema.as_deref());
    let page_size = ctx.page_size;
    let (objects, next_offset) = match data {
        FolderData::Tables(tables) => {
            let has_more = tables.len() > page_size;
            let page: Vec<_> = tables.into_iter().take(page_size).collect();
            let count = page.len();
            (table_infos_as_objects(&page, effective_schema.as_deref()), has_more.then_some(offset + count))
        }
        FolderData::Objects(objects) => {
            let has_more = objects.len() > page_size;
            let page: Vec<_> = objects.into_iter().take(page_size).collect();
            let count = page.len();
            (page, has_more.then_some(offset + count))
        }
    };
    // `objectGroupChildrenFromObjects`: only the folder's own kinds, built as the folder.
    let wanted: Vec<_> = objects
        .into_iter()
        .filter(|object| kinds.contains(&super::tables::normalize_sidebar_object_kind(&object.object_type)))
        .collect();
    let grouped = children::build_grouped_object_nodes(
        &GroupedScope {
            node_id: &parent_id,
            connection_id,
            database,
            schema: effective_schema.as_deref(),
            group_node_type: Some(&folder.node_type),
        },
        &wanted,
    );
    let mut rows = grouped
        .into_iter()
        .find(|group| group.node_type == folder.node_type)
        .and_then(|group| group.children)
        .unwrap_or_default();
    // `markPackageNodesExpandable` (packageMembers.ts:12): Oracle packages show an expander. Their
    // members (`loadPackageMembers`) are not loaded in this phase.
    if effective_database_type(config) == "oracle" {
        for row in rows.iter_mut().filter(|row| row.node_type == NodeType::Package) {
            row.children.get_or_insert_with(Vec::new);
        }
    }
    Ok(FolderPage { children: rows, next_offset, tables_only: folder_lists_tables(folder) })
}

async fn folder_page(
    services: &Services,
    ctx: &LoadContext,
    folder: &TreeNode,
    offset: usize,
) -> Result<FolderPage, String> {
    let config = &ctx.config;
    let connection_id = connection_id_of(folder)?;
    let kinds =
        object_kinds_for_group(&folder.node_type).ok_or_else(|| "The row is not an object folder".to_string())?;
    let database = folder.database.as_deref().unwrap_or_default();
    let query_schema = object_tree_query_schema(config, database, folder.schema.as_deref());
    let object_types: Vec<String> = kinds.iter().map(|kind| kind.to_string()).collect();
    // A search filter (loadPagedTableGroupChildren :2254-2257, loadPagedObjectGroupChildren
    // :2320-2342): one request with no offset, tables capped by the budget, objects unlimited,
    // and no further page.
    let filter = ctx.search_filter.as_deref().filter(|filter| !filter.is_empty());
    let (limit, fetch_offset) = match filter {
        Some(_) if folder_lists_tables(folder) => (Some(SEARCH_RESULT_BUDGET), None),
        Some(_) => (None, None),
        None => (Some(ctx.page_size + 1), Some(offset)),
    };
    // `activeTableNameFilterForScope` (the scope is the folder: connection, catalog, database,
    // schema and kind). The driver profile's own group filters (`effectiveTableNameFilterForNode`)
    // are not applied (parity-gaps "Table-name filters").
    let name_filter = super::table_name_filter::scope_key_for_node(folder)
        .and_then(|key| ctx.table_name_filters.active(&key).and_then(|filter| filter.to_core()));
    let data = if folder_lists_tables(folder) {
        FolderData::Tables(
            with_timeout(ctx, "tables", || {
                core::list_tables_core(
                    &services.state,
                    connection_id,
                    database,
                    &query_schema,
                    filter,
                    limit,
                    fetch_offset,
                    Some(&object_types),
                    name_filter.as_ref(),
                )
            })
            .await?,
        )
    } else {
        FolderData::Objects(
            with_timeout(ctx, "objects", || {
                core::list_objects_core(
                    &services.state,
                    connection_id,
                    database,
                    &query_schema,
                    filter,
                    limit,
                    fetch_offset,
                    Some(&object_types),
                    name_filter.as_ref(),
                )
            })
            .await?,
        )
    };
    if filter.is_some() {
        // Everything came in one request: no page is left.
        let unpaged = LoadContext { page_size: usize::MAX / 2, ..ctx.clone() };
        return folder_page_from(&unpaged, folder, 0, data);
    }
    folder_page_from(ctx, folder, offset, data)
}

/// `SIDEBAR_TABLE_SEARCH_RESULT_BUDGET` (connectionStore.ts:271): a filtered table listing asks
/// for this many rows in one request.
pub const SEARCH_RESULT_BUDGET: usize = 2000;

/// A fresh load of one row with the search filter applied: object folders list only the matches
/// (no cache read, nothing stored); every other row loads as usual
/// (`loadObjectGroupChildren` with `searchFilter`).
pub async fn load_filtered(
    services: &Services,
    ctx: &LoadContext,
    node: &TreeNode,
    filter: &str,
) -> Result<Children, String> {
    let ctx = LoadContext { search_filter: Some(filter.to_string()), ..ctx.clone() };
    load_children(services, &ctx, node).await
}

/// The first page of a folder with its `load-more` row (`loadObjectGroupChildren`).
pub fn first_page_rows(ctx: &LoadContext, folder: &TreeNode, page: FolderPage) -> Vec<TreeNode> {
    let mut rows = page.children;
    if let Some(next) = page.next_offset {
        rows.push(load_more_node(folder, next, ctx.page_size));
    }
    rows
}

/// The folder's rows after the page at `offset` joined them (`loadMoreObjectGroupChildren`).
pub fn next_page_rows(ctx: &LoadContext, folder: &TreeNode, page: FolderPage) -> Vec<TreeNode> {
    children::merge_folder_page(
        folder,
        page.children,
        page.tables_only,
        page.next_offset,
        ctx.page_size,
        Some(effective_database_type(&ctx.config)),
    )
}

/// `loadObjectGroupChildren` (connectionStore.ts:5724-5863): the first page, with a `load-more`
/// row when another follows.
async fn object_group_children(
    services: &Services,
    ctx: &LoadContext,
    folder: &TreeNode,
) -> Result<Vec<TreeNode>, String> {
    let page = boxed(|| folder_page(services, ctx, folder, 0)).await?;
    Ok(first_page_rows(ctx, folder, page))
}

/// `loadMoreObjectGroupChildren` (connectionStore.ts:5889-6025): the rows of the folder after the
/// page at `offset` (the `load-more` row's offset), merged into the folder's current rows, with a
/// fresh `load-more` row when more follow. The caller replaces the folder's children with it.
pub async fn load_next_page(
    services: &Services,
    ctx: &LoadContext,
    folder: &TreeNode,
    offset: usize,
) -> Result<Vec<TreeNode>, String> {
    let queue = load_queue(connection_id_of(folder)?);
    let _turn = queue.lock().await;
    boxed(|| next_page_unqueued(services, ctx, folder, offset)).await
}

async fn next_page_unqueued(
    services: &Services,
    ctx: &LoadContext,
    folder: &TreeNode,
    offset: usize,
) -> Result<Vec<TreeNode>, String> {
    if ctx.simple_display && is_simple_parent(folder) {
        return boxed(|| simple_next_page(services, ctx, folder, offset)).await;
    }
    let page = boxed(|| folder_page(services, ctx, folder, offset)).await?;
    Ok(next_page_rows(ctx, folder, page))
}

/// `loadAllObjectGroupChildren` (connectionStore.ts:6186-6228), "Expand All": follows the
/// `load-more` row until none is left and returns all the folder's rows.
pub async fn load_all_pages(
    services: &Services,
    ctx: &LoadContext,
    folder: &TreeNode,
) -> Result<Vec<TreeNode>, String> {
    let queue = load_queue(connection_id_of(folder)?);
    let _turn = queue.lock().await;
    let mut current = folder.clone();
    let mut last_offset = None;
    while let Some((offset, _)) = current.children.iter().flatten().find_map(load_more_target) {
        // A page that does not advance would loop forever.
        if last_offset.is_some_and(|last| offset <= last) {
            break;
        }
        last_offset = Some(offset);
        let rows = boxed(|| next_page_unqueued(services, ctx, &current, offset)).await?;
        current.children = Some(rows);
    }
    Ok(current.children.unwrap_or_default())
}

/// `loadColumns` / `loadIndexes` / `loadForeignKeys` / `loadTriggers` / `loadConstraints`.
async fn table_leaf_children(
    services: &Services,
    ctx: &LoadContext,
    group: &TreeNode,
) -> Result<Vec<TreeNode>, String> {
    let config = &ctx.config;
    let connection_id = connection_id_of(group)?;
    let database = group.database.as_deref().unwrap_or_default();
    let table = group.table_name.as_deref().unwrap_or_default();
    let schema = object_tree_query_schema(config, database, group.schema.as_deref());
    let capabilities = table_metadata_capabilities(effective_database_type(config));
    let state = &services.state;
    Ok(match &group.node_type {
        NodeType::GroupColumns => {
            let columns =
                with_timeout(ctx, "columns", || core::get_columns_core(state, connection_id, database, &schema, table))
                    .await?;
            column_nodes(group, &columns)
        }
        NodeType::GroupIndexes if !capabilities.indexes => Vec::new(),
        NodeType::GroupIndexes => {
            let indexes = with_timeout(ctx, "indexes", || {
                core::list_indexes_core(state, connection_id, database, &schema, table)
            })
            .await?;
            index_nodes(group, &indexes)
        }
        NodeType::GroupFkeys if !capabilities.foreign_keys => Vec::new(),
        NodeType::GroupFkeys => {
            let keys = with_timeout(ctx, "foreign keys", || {
                core::list_foreign_keys_core(state, connection_id, database, &schema, table)
            })
            .await?;
            foreign_key_nodes(group, &keys)
        }
        NodeType::GroupTriggers if !capabilities.triggers => Vec::new(),
        NodeType::GroupTriggers => {
            let triggers = with_timeout(ctx, "triggers", || {
                core::list_triggers_core(state, connection_id, database, &schema, table)
            })
            .await?;
            trigger_nodes(group, &triggers)
        }
        NodeType::GroupConstraints => {
            let constraints = with_timeout(ctx, "constraints", || {
                core::list_constraints_core(state, connection_id, database, &schema, table)
            })
            .await?;
            constraint_nodes(group, &constraints)
        }
        _ => Vec::new(),
    })
}

/// `loadExtensions` (connectionStore.ts:6027-6058).
async fn extension_children(services: &Services, ctx: &LoadContext, node: &TreeNode) -> Result<Vec<TreeNode>, String> {
    let connection_id = connection_id_of(node)?;
    let database = node.database.as_deref().unwrap_or_default();
    let extensions =
        with_timeout(ctx, "extensions", || core::list_extensions_core(&services.state, connection_id, database, None))
            .await?;
    Ok(extension_nodes(node, &extensions))
}

/// `loadSqlServerLinkedServers` (connectionStore.ts:5306-5340).
async fn linked_server_root_children(
    services: &Services,
    ctx: &LoadContext,
    node: &TreeNode,
) -> Result<Vec<TreeNode>, String> {
    let connection_id = connection_id_of(node)?;
    let servers = with_timeout(ctx, "linked servers", || {
        core::list_sqlserver_linked_servers_core(&services.state, connection_id)
    })
    .await?;
    Ok(linked_server_nodes(connection_id, &linked_runtime_database(&ctx.config), &servers))
}

/// `loadSqlServerLinkedServerCatalogs` (connectionStore.ts:5342-5380).
async fn linked_catalog_children(
    services: &Services,
    ctx: &LoadContext,
    node: &TreeNode,
) -> Result<Vec<TreeNode>, String> {
    let connection_id = connection_id_of(node)?;
    let Some(server) = node.linked_server.as_deref() else { return Ok(Vec::new()) };
    let catalogs = with_timeout(ctx, "catalogs", || {
        core::list_sqlserver_linked_server_catalogs_core(&services.state, connection_id, server)
    })
    .await?;
    let names: Vec<String> = catalogs.into_iter().map(|catalog| catalog.name).collect();
    Ok(linked_catalog_nodes(node, &names, &linked_runtime_database(&ctx.config)))
}

/// `loadSqlServerLinkedServerSchemas` (connectionStore.ts:5382-5428).
async fn linked_schema_children(
    services: &Services,
    ctx: &LoadContext,
    node: &TreeNode,
) -> Result<Vec<TreeNode>, String> {
    let connection_id = connection_id_of(node)?;
    let (Some(server), Some(catalog)) = (node.linked_server.as_deref(), node.linked_catalog.as_deref()) else {
        return Ok(Vec::new());
    };
    let schemas = with_timeout(ctx, "schemas", || {
        core::list_sqlserver_linked_server_schemas_core(&services.state, connection_id, server, catalog)
    })
    .await?;
    Ok(linked_schema_nodes(node, &schemas, &linked_runtime_database(&ctx.config)))
}

// ---------------------------------------------------------------------------------------------
// Persisted cache in front of the loads (stale-while-revalidate)
// ---------------------------------------------------------------------------------------------

/// What [`load_through_cache`] returns: the rows (`None`: nothing to show here), whether they came
/// from the persisted cache, and whether the caller should now load again with `force` and apply
/// that result (Vue's background refresh).
#[derive(Clone, Debug, PartialEq)]
pub struct Cached {
    pub children: Option<Vec<TreeNode>>,
    pub from_cache: bool,
    pub revalidate: bool,
}

/// `loadDatabases` / `loadSchemas` / `loadTables` / `loadObjectGroupChildren` with the persisted
/// tree cache:
/// - without `force`, a stored row for the node renders at once (expansion cleared); the load is
///   then repeated in the background when the row is stale, or always for the connection root and
///   object folders (CS:2488-2504, 4389-4396, 5749-5753);
/// - a miss, or `force`, runs `fetch` (which must connect first) and stores what it returns.
///
/// A cache read or write error is a miss, never a failure.
pub async fn load_through_cache<F, Fut>(
    services: &Services,
    config: &ConnectionConfig,
    node: &TreeNode,
    force: bool,
    fetch: F,
) -> Result<Cached, String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Children, String>>,
{
    load_through_cache_for(services, config, node, force, false, fetch).await
}

/// [`load_through_cache`] for the display mode (`simple_display`: the simple display's cache keys).
pub async fn load_through_cache_for<F, Fut>(
    services: &Services,
    config: &ConnectionConfig,
    node: &TreeNode,
    force: bool,
    simple_display: bool,
    fetch: F,
) -> Result<Cached, String>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Children, String>>,
{
    let key = if is_sql_loadable(config) { super::cache::cache_key_for(node, config, simple_display) } else { None };
    if let (Some(key), false) = (&key, force) {
        if let Some(hit) = super::cache::read(services, key).await {
            let stale = hit.stale;
            if let Some(children) = super::cache::hydrate(node, config, hit.children) {
                return Ok(Cached {
                    children: Some(children),
                    from_cache: true,
                    revalidate: stale || super::cache::always_revalidates(node),
                });
            }
        }
    }
    let loaded = fetch().await?;
    if let (Some(key), Children::Nodes(rows)) = (&key, &loaded) {
        super::cache::write_for_node(services, key, node, rows).await;
    }
    Ok(Cached { children: loaded.nodes(), from_cache: false, revalidate: false })
}

/// Stores a folder's rows after "load more" / "Expand All" (CS:6002-6013).
pub async fn cache_folder_rows(
    services: &Services,
    config: &ConnectionConfig,
    folder: &TreeNode,
    rows: &[TreeNode],
    simple_display: bool,
) {
    if let Some(key) = super::cache::cache_key_for(folder, config, simple_display) {
        super::cache::write_for_node(services, &key, folder, rows).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Simple object display (`sidebarObjectDisplay = "simple"`)
// ---------------------------------------------------------------------------------------------

/// A database or schema row lists its tables directly in the simple display.
pub fn is_simple_parent(node: &TreeNode) -> bool {
    matches!(node.node_type, NodeType::Database | NodeType::Schema)
        || matches!(&node.node_type, NodeType::Other(kind) if kind == "linked-server-schema")
}

/// One page of tables under a database or schema row: its rows and the next offset.
struct SimplePage {
    nodes: Vec<TreeNode>,
    next_offset: Option<usize>,
}

/// `loadPagedSimpleTableChildren` (connectionStore.ts:2359-2420): the tables of the row's scope,
/// `page_size + 1` asked for, with the `simple-tables` name filter. A search is one request of
/// at most [`SEARCH_RESULT_BUDGET`] rows with no further page.
async fn simple_page(
    services: &Services,
    ctx: &LoadContext,
    node: &TreeNode,
    offset: usize,
) -> Result<SimplePage, String> {
    let config = &ctx.config;
    let connection_id = connection_id_of(node)?;
    let database = node.database.as_deref().unwrap_or_default();
    let schema = if node.node_type == NodeType::Database { None } else { node.schema.as_deref() };
    let query_schema = object_tree_query_schema(config, database, schema);
    let effective_schema = object_tree_node_schema(config, database, schema);
    let filter = ctx.search_filter.as_deref().filter(|filter| !filter.is_empty());
    let (limit, fetch_offset) = match filter {
        Some(_) => (Some(SEARCH_RESULT_BUDGET), None),
        None => (Some(ctx.page_size + 1), Some(offset)),
    };
    let name_filter_key = super::table_name_filter::scope_key(&super::table_name_filter::ScopeParts {
        connection_id: Some(connection_id),
        database: Some(database),
        schema: Some(effective_schema.as_deref().unwrap_or(&query_schema)),
        node_kind: Some("simple-tables"),
        catalog: None,
    });
    let name_filter = ctx.table_name_filters.active(&name_filter_key).and_then(|filter| filter.to_core());
    let tables = with_timeout(ctx, "tables", || {
        core::list_tables_core(
            &services.state,
            connection_id,
            database,
            &query_schema,
            filter,
            limit,
            fetch_offset,
            None,
            name_filter.as_ref(),
        )
    })
    .await?;
    let has_more = filter.is_none() && tables.len() > ctx.page_size;
    let page_tables: Vec<TableInfo> = if has_more { tables.into_iter().take(ctx.page_size).collect() } else { tables };
    let count = page_tables.len();
    let nodes = children::build_table_tree_nodes(
        &children::TableTreeScope {
            node_id: &node.id,
            connection_id,
            database,
            schema: effective_schema.as_deref(),
            catalog: node.catalog.as_deref(),
        },
        &page_tables,
    );
    Ok(SimplePage { nodes, next_offset: has_more.then_some(offset + count) })
}

/// The rows of a database or schema row in the simple display (`loadTables` :5651-5666): its
/// tables, a `load-more` row when another page follows, and for a database row its Queries row.
/// The supplemental object rows (procedures, functions, ... Vue appends after the tables,
/// `loadSimpleSupplementalObjectChildren`) are not listed (parity-gaps "Simple object display").
async fn simple_children(services: &Services, ctx: &LoadContext, node: &TreeNode) -> Result<Vec<TreeNode>, String> {
    let page = boxed(|| simple_page(services, ctx, node, 0)).await?;
    let mut rows = page.nodes;
    if let Some(next) = page.next_offset {
        rows.push(load_more_node(node, next, ctx.page_size));
    }
    Ok(if node.node_type == NodeType::Database { with_queries_root(node, rows) } else { rows })
}

/// "Load more" under a simple parent: the next page joins the current rows (the Queries row stays
/// last).
async fn simple_next_page(
    services: &Services,
    ctx: &LoadContext,
    parent: &TreeNode,
    offset: usize,
) -> Result<Vec<TreeNode>, String> {
    let page = boxed(|| simple_page(services, ctx, parent, offset)).await?;
    let connection_id = connection_id_of(parent)?;
    let database = parent.database.as_deref().unwrap_or_default();
    let current: Vec<TreeNode> = children::without_load_more_nodes(parent.children.as_deref().unwrap_or_default())
        .into_iter()
        .filter(|node| node.node_type.as_str() != "saved-sql-root")
        .collect();
    let mut merged = children::merge_table_tree_page_children(current, page.nodes, connection_id, database);
    if let Some(next) = page.next_offset {
        merged.push(load_more_node(parent, next, ctx.page_size));
    }
    Ok(if parent.node_type == NodeType::Database { with_queries_root(parent, merged) } else { merged })
}

#[cfg(test)]
mod mongo_tests {
    use super::*;

    #[test]
    fn load_timeout_message_names_mongodb_databases() {
        let result: Result<(), String> = crate::services::runtime().expect("runtime").block_on(with_limit(
            Duration::from_millis(5),
            MONGO_DATABASES_LABEL,
            || std::future::pending::<Result<(), String>>(),
        ));
        assert_eq!(
            result.unwrap_err(),
            "Connection timed out while loading MongoDB databases after 1s. Please check the network or VPN and try again."
        );
    }
}

#[cfg(test)]
mod redis_tests {
    use super::*;

    #[test]
    fn load_timeout_message_names_redis_databases() {
        let result: Result<(), String> = crate::services::runtime().expect("runtime").block_on(with_limit(
            Duration::from_millis(5),
            REDIS_DATABASES_LABEL,
            || std::future::pending::<Result<(), String>>(),
        ));
        assert_eq!(
            result.unwrap_err(),
            "Connection timed out while loading Redis databases after 1s. Please check the network or VPN and try again."
        );
    }
}

#[cfg(test)]
mod connect_scrub_tests {
    use super::*;
    use crate::app_paths::AppPaths;

    fn config(password: &str) -> ConnectionConfig {
        serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "c1", "db_type": "mysql", "host": "db.internal", "port": 3306,
            "username": "root", "password": password,
        }))
        .expect("config")
    }

    #[test]
    fn connect_errors_are_scrubbed_of_the_password_and_url_userinfo() {
        let dir = tempfile::tempdir().expect("temp dir");
        let services = crate::services::open(AppPaths::at(dir.path().join("data"))).expect("services");
        let config = config("fake-pw-7731");
        let raw = "connect failed: mysql://root:fake-pw-7731@db.internal:3306/app (password fake-pw-7731)";
        let outcome: Result<String, String> = Err(raw.to_string());
        let scrubbed = crate::services::runtime()
            .expect("runtime")
            .block_on(scrub_connect_outcome(&services, &config, outcome))
            .unwrap_err();
        assert!(!scrubbed.contains("fake-pw-7731"), "secret leaked: {scrubbed}");
        assert!(scrubbed.contains("db.internal"));
        // Success passes through untouched.
        let ok = crate::services::runtime().expect("runtime").block_on(scrub_connect_outcome(
            &services,
            &config,
            Ok::<_, String>("c1".to_string()),
        ));
        assert_eq!(ok, Ok("c1".to_string()));
    }
}
