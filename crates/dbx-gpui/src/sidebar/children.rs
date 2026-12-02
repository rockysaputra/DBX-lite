//! Pure children builders: what each backend answer becomes in the tree. Ports of
//! `lib/database/databaseTree.ts`, `sqlServerTree.ts`, `lib/table/tableTree.ts`,
//! `lib/savedSql/savedSqlDatabaseTree.ts` and the node factories in `connectionStore.ts`
//! (loadDatabases, loadSchemas, loadTableGroups, loadColumns and the other leaf loaders, linked
//! servers, load-more). Labels that Vue keeps as i18n keys (`tree.tables`, …) stay keys here; the
//! row renderer translates them. `loader.rs` fetches from dbx-core and calls these.

use std::collections::{HashMap, HashSet};

use dbx_core::db::{
    ColumnInfo, ConstraintInfo, ExtensionInfo, ForeignKeyInfo, IndexInfo, LinkedServerInfo, ObjectInfo, TableInfo,
    TriggerInfo,
};
use dbx_core::models::connection::ConnectionConfig;
use serde_json::{json, Value};

use super::node::{NodeType, TreeNode};
use super::ordering::{sidebar_collator_cmp, sort_children_for_parent};
use super::tables::{
    folder_defs, is_schema_aware, normalize_sidebar_object_kind, table_metadata_capabilities,
    uses_database_object_tree_mode, uses_tree_schema_mode,
};
use crate::connections::js;
use crate::connections::rules::{effective_database_type, infer_jdbc_dialect};

/// `DEFAULT_DATABASE_TREE_LABEL` (treeNodeContext.ts:3).
pub const DEFAULT_DATABASE_TREE_LABEL: &str = "tree.defaultDatabase";
/// `SPANNER_DEFAULT_SCHEMA_LABEL`.
pub const SPANNER_DEFAULT_SCHEMA_LABEL: &str = "(default)";
const SQLSERVER_LINKED_SCHEMA_PREFIX: &str = "__dbx_sqlserver_linked__:";

// ---------------------------------------------------------------------------------------------
// Node factories
// ---------------------------------------------------------------------------------------------

/// A container node as the store builds them: collapsed, empty children, tied to a connection.
fn container(id: impl Into<String>, label: impl Into<String>, node_type: NodeType, connection_id: &str) -> TreeNode {
    let mut node = TreeNode::new(id, label, node_type);
    node.connection_id = Some(connection_id.to_string());
    node.is_expanded = Some(false);
    node.is_expanded = Some(false);
    node.children = Some(Vec::new());
    node
}

/// A leaf as the store builds them: no `isExpanded`, no `children`.
fn leaf(id: impl Into<String>, label: impl Into<String>, node_type: NodeType, connection_id: &str) -> TreeNode {
    let mut node = TreeNode::new(id, label, node_type);
    node.connection_id = Some(connection_id.to_string());
    node
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// The connection row after a successful connect (connectionStore.ts:3932-3950, new-row branch).
pub fn connection_node(connection_id: &str, config: &ConnectionConfig) -> TreeNode {
    let mut node = container(connection_id, config.name.clone(), NodeType::Connection, connection_id);
    node.search_aliases = Some(super::layout::connection_search_aliases(&config.host, &config.username));
    node.comment = Some(config.note.clone()).filter(|note| !note.is_empty());
    node
}

/// `buildDatabaseTreeNodes` (databaseTree.ts:26-62). `names` are the database names as the
/// backend reports them; blank ones are dropped, the rest sorted by the sidebar collator.
pub fn database_nodes(
    connection_id: &str,
    names: &[String],
    include_default_when_empty: bool,
    display_label: Option<&dyn Fn(&str) -> String>,
) -> Vec<TreeNode> {
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort_by(|a, b| sidebar_collator_cmp(a, b));
    let nodes: Vec<TreeNode> = sorted
        .into_iter()
        .filter(|name| !js::trim(name).is_empty())
        .map(|name| {
            let label = display_label
                .map(|label| label(name))
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| name.clone());
            let mut node = container(format!("{connection_id}:{name}"), label, NodeType::Database, connection_id);
            node.database = Some(name.clone());
            node
        })
        .collect();
    if !nodes.is_empty() || !include_default_when_empty {
        return nodes;
    }
    let mut node =
        container(format!("{connection_id}:"), DEFAULT_DATABASE_TREE_LABEL, NodeType::Database, connection_id);
    node.database = Some(String::new());
    vec![node]
}

/// `buildSqlServerDatabaseTreeNodes` (sqlServerTree.ts): one schema row per schema.
pub fn sql_server_schema_nodes(connection_id: &str, database: &str, schemas: &[String]) -> Vec<TreeNode> {
    let mut sorted: Vec<&String> = schemas.iter().collect();
    sorted.sort_by(|a, b| sidebar_collator_cmp(a, b));
    sorted
        .into_iter()
        .map(|schema| {
            let mut node = container(
                format!("{connection_id}:{database}:{schema}"),
                schema.clone(),
                NodeType::Schema,
                connection_id,
            );
            node.database = Some(database.to_string());
            node.schema = Some(schema.clone());
            node
        })
        .collect()
}

/// Oracle / Dameng: schemas sit directly under the connection (connectionStore.ts:4457-4480).
/// `schemas` are the visible names; the node id is `${connectionId}:${s}:${s}`.
pub fn connection_root_schema_nodes(connection_id: &str, schemas: &[String]) -> Vec<TreeNode> {
    let mut sorted: Vec<&String> = schemas.iter().collect();
    sorted.sort_by(|a, b| sidebar_collator_cmp(a, b));
    sorted
        .into_iter()
        .map(|schema| {
            let mut node = container(
                format!("{connection_id}:{schema}:{schema}"),
                schema.clone(),
                NodeType::Schema,
                connection_id,
            );
            node.database = Some(schema.clone());
            node.schema = Some(schema.clone());
            node
        })
        .collect()
}

/// A schema as the backend reports it (`SchemaInfo`).
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaEntry {
    pub name: String,
    pub comment: Option<String>,
}

/// `sortSidebarSchemaInfos` (connectionStore.ts:1887-1895): names trimmed, blank ones dropped
/// (kept for Cloud Spanner, whose user schema is the empty string), repeats collapse to the
/// last one, then sorted by the sidebar collator.
pub fn sort_schema_entries(schemas: Vec<SchemaEntry>, keep_blank: bool) -> Vec<SchemaEntry> {
    let mut by_name: Vec<SchemaEntry> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for schema in schemas {
        let name = js::trim(&schema.name).to_string();
        if name.is_empty() && !keep_blank {
            continue;
        }
        let entry = SchemaEntry { name: name.clone(), comment: schema.comment };
        match positions.get(&name) {
            Some(&at) => by_name[at] = entry,
            None => {
                positions.insert(name, by_name.len());
                by_name.push(entry);
            }
        }
    }
    by_name.sort_by(|a, b| sidebar_collator_cmp(&a.name, &b.name));
    by_name
}

/// `loadSchemas` rows (connectionStore.ts:5225-5240), for the schemas that passed the visible
/// filter. A PostgreSQL-family database also gets the Extensions row (:5248).
pub fn schema_nodes(connection_id: &str, database: &str, schemas: &[SchemaEntry], db_type: &str) -> Vec<TreeNode> {
    schemas
        .iter()
        .map(|schema| {
            let label = if db_type == "spanner" && schema.name.is_empty() {
                SPANNER_DEFAULT_SCHEMA_LABEL
            } else {
                &schema.name
            };
            let mut node = container(
                format!("{connection_id}:{database}:{}", schema.name),
                label,
                NodeType::Schema,
                connection_id,
            );
            node.database = Some(database.to_string());
            node.schema = Some(schema.name.clone());
            node.comment = schema.comment.clone();
            node
        })
        .collect()
}

/// `isPostgresLikeForExtensions` (connectionStore.ts:6939).
pub fn is_postgres_like_for_extensions(db_type: &str) -> bool {
    matches!(db_type, "postgres" | "gaussdb" | "kwdb" | "opengauss" | "highgo" | "uxdb" | "vastbase" | "kingbase")
}

/// `buildExtensionManagementNode` (connectionStore.ts:1897).
pub fn extension_node(connection_id: &str, database: &str) -> TreeNode {
    let mut node = container(
        format!("{connection_id}:{database}:__extensions"),
        "tree.extensions",
        NodeType::GroupExtensions,
        connection_id,
    );
    node.database = Some(database.to_string());
    node
}

/// `loadExtensions` children (connectionStore.ts:6036-6046).
pub fn extension_nodes(group: &TreeNode, extensions: &[ExtensionInfo]) -> Vec<TreeNode> {
    let connection_id = group.connection_id.clone().unwrap_or_default();
    extensions
        .iter()
        .map(|ext| {
            let mut node = leaf(
                format!("{}:{}:{}", group.id, ext.schema.as_deref().unwrap_or(""), ext.name),
                ext.name.clone(),
                NodeType::Extension,
                &connection_id,
            );
            node.is_expanded = Some(false);
            node.database = group.database.clone();
            node.schema = ext.schema.clone();
            node.comment = ext.comment.clone();
            node.meta = serde_json::to_value(ext).ok();
            node
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Utility rows: Queries, user admin, SQL Server linked servers
// ---------------------------------------------------------------------------------------------

/// `buildDatabaseSavedSqlRootNode` (savedSqlDatabaseTree.ts:64-83): the "Queries" row under a
/// database. Vue puts it under every database, even when the library is empty. `files` are the
/// saved-SQL file rows (P2.4 fills them); `expanded` keeps an existing row's state.
pub fn queries_root(database_node: &TreeNode, files: Vec<TreeNode>, expanded: bool) -> Option<TreeNode> {
    let connection_id = database_node.connection_id.as_deref()?;
    let database = database_node.database.as_deref()?;
    let mut root = container(
        format!("{}:__queries", database_node.id),
        "tree.queries",
        NodeType::Other("saved-sql-root".into()),
        connection_id,
    );
    root.catalog = database_node.catalog.clone();
    root.database = Some(database.to_string());
    root.is_expanded = Some(expanded);
    root.children = Some(files);
    Some(root)
}

/// `withDatabaseSavedSqlRoot`: the metadata children plus the Queries row at the end. An
/// existing row (same id) keeps its expanded state and files.
pub fn with_queries_root(database_node: &TreeNode, children: Vec<TreeNode>) -> Vec<TreeNode> {
    let is_root = |node: &TreeNode| node.node_type.as_str() == "saved-sql-root";
    let existing = database_node.children.as_deref().and_then(|existing| existing.iter().find(|node| is_root(node)));
    let mut metadata: Vec<TreeNode> = children.into_iter().filter(|node| !is_root(node)).collect();
    let root = match existing {
        Some(existing) => Some(existing.clone()),
        None => queries_root(database_node, Vec::new(), false),
    };
    metadata.extend(root);
    metadata
}

/// `decorateDatabaseSavedSqlTreeNodes` for freshly built rows: every `database` row (at any
/// depth) gets its Queries row.
pub fn decorate_databases_with_queries(nodes: Vec<TreeNode>) -> Vec<TreeNode> {
    nodes
        .into_iter()
        .map(|mut node| {
            if let Some(children) = node.children.take() {
                node.children = Some(decorate_databases_with_queries(children));
            }
            if node.node_type == NodeType::Database {
                let children = node.children.take().unwrap_or_default();
                node.children = Some(with_queries_root(&node, children));
            }
            node
        })
        .collect()
}

/// `buildUserAdminNode` (connectionStore.ts:1746-1758).
pub fn user_admin_node(connection_id: &str, config: &ConnectionConfig, existing_expanded: bool) -> Option<TreeNode> {
    if !super::tables::supports_user_admin(config) {
        return None;
    }
    let mut node = leaf(format!("{connection_id}:__user_admin"), "tree.userAdmin", NodeType::UserAdmin, connection_id);
    node.database = Some(String::new());
    node.is_expanded = Some(existing_expanded);
    Some(node)
}

/// `withConnectionUtilityNodes` for the Lite types: the metadata rows, then the user-admin row.
/// (Dameng and Xugu rows belong to types the Lite build does not offer.)
pub fn with_connection_utility_nodes(
    connection_id: &str,
    config: &ConnectionConfig,
    children: Vec<TreeNode>,
) -> Vec<TreeNode> {
    let mut nodes: Vec<TreeNode> = children
        .into_iter()
        .filter(|node| !matches!(node.node_type, NodeType::UserAdmin) && node.node_type.as_str() != "saved-sql-root")
        .collect();
    nodes.extend(user_admin_node(connection_id, config, false));
    nodes
}

pub fn linked_server_root_id(connection_id: &str) -> String {
    format!("{connection_id}:__linked_servers")
}

fn node_id_part(value: &str) -> String {
    js::encode_uri_component(value)
}

pub fn linked_server_id(connection_id: &str, server: &str) -> String {
    format!("{}:{}", linked_server_root_id(connection_id), node_id_part(server))
}

fn linked_catalog_id(connection_id: &str, server: &str, catalog: &str) -> String {
    format!("{}:{}", linked_server_id(connection_id, server), node_id_part(catalog))
}

/// `sqlServerLinkedRuntimeDatabase`.
pub fn linked_runtime_database(config: &ConnectionConfig) -> String {
    let database = js::trim(config.database.as_deref().unwrap_or(""));
    if database.is_empty() {
        "master".to_string()
    } else {
        database.to_string()
    }
}

/// `sqlServerLinkedRootNode`.
pub fn linked_server_root_node(connection_id: &str, database: &str) -> TreeNode {
    let mut node = container(
        linked_server_root_id(connection_id),
        "tree.linkedServers",
        NodeType::LinkedServerRoot,
        connection_id,
    );
    node.database = Some(database.to_string());
    node
}

/// The `linked-server` rows (connectionStore.ts:4542-4552, 5321-5331).
pub fn linked_server_nodes(connection_id: &str, database: &str, servers: &[LinkedServerInfo]) -> Vec<TreeNode> {
    servers
        .iter()
        .map(|server| {
            let mut node = container(
                linked_server_id(connection_id, &server.name),
                server.name.clone(),
                NodeType::LinkedServer,
                connection_id,
            );
            node.database = Some(database.to_string());
            node.linked_server = Some(server.name.clone());
            let details: Vec<&str> = [&server.product, &server.provider, &server.data_source]
                .into_iter()
                .flatten()
                .map(String::as_str)
                .filter(|part| !part.is_empty())
                .collect();
            node.comment = Some(details.join(" / ")).filter(|comment| !comment.is_empty());
            node
        })
        .collect()
}

/// `linked-server-catalog` rows (connectionStore.ts:5348-5365).
pub fn linked_catalog_nodes(server_node: &TreeNode, catalogs: &[String], runtime_database: &str) -> Vec<TreeNode> {
    let connection_id = server_node.connection_id.clone().unwrap_or_default();
    let server = server_node.linked_server.clone().unwrap_or_default();
    let database = server_node
        .database
        .clone()
        .filter(|database| !database.is_empty())
        .unwrap_or_else(|| runtime_database.to_string());
    catalogs
        .iter()
        .filter(|catalog| !js::trim(catalog).is_empty())
        .map(|catalog| {
            let mut node = container(
                linked_catalog_id(&connection_id, &server, catalog),
                catalog.clone(),
                NodeType::Other("linked-server-catalog".into()),
                &connection_id,
            );
            node.database = Some(database.clone());
            node.linked_server = Some(server.clone());
            node.linked_catalog = Some(catalog.clone());
            node
        })
        .collect()
}

/// `encodeSqlServerLinkedSchema` (sqlServerLinkedServers.ts:11).
pub fn encode_linked_schema(server: &str, catalog: &str, schema: &str) -> String {
    let parts: Vec<String> = [server, catalog, schema].into_iter().map(js::encode_uri_component).collect();
    format!("{SQLSERVER_LINKED_SCHEMA_PREFIX}{}", parts.join("|"))
}

/// `parseSqlServerLinkedSchema`: `(server, catalog, schema)` of a linked-schema key.
pub fn parse_linked_schema(schema: &str) -> Option<(String, String, String)> {
    let rest = schema.strip_prefix(SQLSERVER_LINKED_SCHEMA_PREFIX)?;
    let parts: Vec<String> =
        rest.split('|').map(|part| js::decode_uri_component(part).unwrap_or_else(|| part.to_string())).collect();
    if parts.len() != 3 || parts.iter().any(|part| js::trim(part).is_empty()) {
        return None;
    }
    Some((parts[0].clone(), parts[1].clone(), parts[2].clone()))
}

/// `linked-server-schema` rows (connectionStore.ts:5390-5413).
pub fn linked_schema_nodes(catalog_node: &TreeNode, schemas: &[String], runtime_database: &str) -> Vec<TreeNode> {
    let connection_id = catalog_node.connection_id.clone().unwrap_or_default();
    let server = catalog_node.linked_server.clone().unwrap_or_default();
    let catalog = catalog_node.linked_catalog.clone().unwrap_or_default();
    let database = catalog_node
        .database
        .clone()
        .filter(|database| !database.is_empty())
        .unwrap_or_else(|| runtime_database.to_string());
    let mut sorted: Vec<&String> = schemas.iter().collect();
    sorted.sort_by(|a, b| sidebar_collator_cmp(a, b));
    sorted
        .into_iter()
        .filter(|schema| !js::trim(schema).is_empty())
        .map(|schema| {
            let encoded = encode_linked_schema(&server, &catalog, schema);
            let mut node = container(
                format!("{connection_id}:{database}:{encoded}"),
                schema.clone(),
                NodeType::Other("linked-server-schema".into()),
                &connection_id,
            );
            node.database = Some(database.clone());
            node.schema = Some(encoded);
            node.linked_server = Some(server.clone());
            node.linked_catalog = Some(catalog.clone());
            node.linked_schema = Some(schema.clone());
            node
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Schema rules (lib/database/jdbcDialect.ts, databaseFeatureSupport.ts)
// ---------------------------------------------------------------------------------------------

/// `spannerObjectTreeSchema`: a named schema passes, anything with `/` (a resource path) becomes
/// the blank GoogleSQL schema.
pub fn spanner_object_tree_schema(schema: Option<&str>) -> String {
    match schema {
        Some(schema) if !schema.is_empty() && !schema.contains('/') => schema.to_string(),
        _ => String::new(),
    }
}

/// `spannerDisplayDatabase`: the database ID of a resource path, else the trimmed value.
pub fn spanner_display_database(database: &str) -> String {
    let trimmed = js::trim(database).trim_start_matches('/').trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    let keyword = |part: &str, word: &str| part.eq_ignore_ascii_case(word);
    if parts.len() == 6
        && keyword(parts[0], "projects")
        && keyword(parts[2], "instances")
        && keyword(parts[4], "databases")
        && !parts[1].is_empty()
        && !parts[3].is_empty()
        && !parts[5].is_empty()
    {
        return parts[5].to_string();
    }
    js::trim(database).to_string()
}

fn database_name_is_not_a_schema(db_type: &str) -> bool {
    is_schema_aware(db_type) && uses_tree_schema_mode(db_type)
}

fn is_databend_jdbc(config: &ConnectionConfig) -> bool {
    config.db_type.as_str() == "jdbc" && infer_jdbc_dialect(config) == Some("databend")
}

/// `connectionObjectTreeQuerySchema` (jdbcDialect.ts:256-270): the schema sent with list
/// requests.
pub fn object_tree_query_schema(config: &ConnectionConfig, database: &str, schema: Option<&str>) -> String {
    let schema = non_empty(schema);
    if is_databend_jdbc(config) {
        return schema.unwrap_or(database).to_string();
    }
    if uses_database_object_tree_mode(config) {
        return String::new();
    }
    let db_type = effective_database_type(config);
    if db_type == "informix" {
        return schema.unwrap_or("").to_string();
    }
    if db_type == "spanner" {
        return spanner_object_tree_schema(schema);
    }
    if schema.is_none() && database_name_is_not_a_schema(db_type) {
        return String::new();
    }
    schema.unwrap_or(database).to_string()
}

/// `metadataSchemaForConnection` (jdbcDialect.ts:297-301): SQL Server's default schema is `dbo`;
/// every other type sends the object-tree query schema.
pub fn metadata_schema_for_connection(config: &ConnectionConfig, database: &str, schema: Option<&str>) -> String {
    if effective_database_type(config) == "sqlserver" {
        return non_empty(schema).unwrap_or("dbo").to_string();
    }
    object_tree_query_schema(config, database, schema)
}

/// `connectionObjectTreeNodeSchema` (jdbcDialect.ts:303-314): the `schema` the folder and table
/// rows carry.
pub fn object_tree_node_schema(config: &ConnectionConfig, database: &str, schema: Option<&str>) -> Option<String> {
    let schema = non_empty(schema);
    if is_databend_jdbc(config) {
        return Some(schema.unwrap_or(database).to_string());
    }
    if uses_database_object_tree_mode(config) {
        return None;
    }
    let db_type = effective_database_type(config);
    if db_type == "informix" {
        return schema.map(str::to_string);
    }
    if db_type == "sqlite" {
        return Some(schema.unwrap_or(database).to_string());
    }
    if db_type == "spanner" {
        return Some(spanner_object_tree_schema(schema));
    }
    if schema.is_none() && database_name_is_not_a_schema(db_type) {
        return None;
    }
    if is_schema_aware(db_type) {
        Some(schema.unwrap_or(database).to_string())
    } else {
        None
    }
}

/// `connectionShouldDiscoverJdbcSchemas` (jdbcDialect.ts:224-229) for the Lite types.
pub fn should_discover_jdbc_schemas(config: &ConnectionConfig) -> bool {
    config.db_type.as_str() == "jdbc" && infer_jdbc_dialect(config).is_none()
}

/// `schemaNodeHasLoadableName` (databaseFeatureSupport.ts:96).
pub fn schema_node_has_loadable_name(db_type: &str, schema: Option<&str>) -> bool {
    if db_type == "spanner" {
        schema.is_some()
    } else {
        non_empty(schema).is_some()
    }
}

// ---------------------------------------------------------------------------------------------
// Table and object rows (lib/table/tableTree.ts)
// ---------------------------------------------------------------------------------------------

fn exact_key(object_type: &str, schema: Option<&str>, name: &str, signature: &str) -> String {
    format!("{object_type}\0{}\0{name}\0{signature}", schema.unwrap_or(""))
}

fn folded_key(object_type: &str, schema: Option<&str>, name: &str) -> String {
    format!("{object_type}\0{}\0{}", schema.unwrap_or("").to_lowercase(), name.to_lowercase())
}

/// `sortDatabaseObjectsByName`: a stable sort by the sidebar collator.
fn sort_nodes_by_label(mut nodes: Vec<TreeNode>) -> Vec<TreeNode> {
    nodes.sort_by(|a, b| sidebar_collator_cmp(&a.label, &b.label));
    nodes
}

fn is_super_table(node: &TreeNode) -> bool {
    node.table_type.as_deref().is_some_and(|table_type| js::trim(table_type).eq_ignore_ascii_case("STABLE"))
}

fn child_table_group_label(parent: &TreeNode) -> &'static str {
    if is_super_table(parent) {
        "tree.childTables"
    } else {
        "tree.partitions"
    }
}

struct TableEntry {
    key: String,
    object_type: &'static str,
    schema: Option<String>,
    parent_schema: Option<String>,
    parent_name: Option<String>,
    node: TreeNode,
}

struct EntryArgs<'a> {
    node_id: &'a str,
    connection_id: &'a str,
    database: &'a str,
    schema: Option<&'a str>,
    include_schema_in_id: bool,
    name: &'a str,
    object_type: &'static str,
    table_type: &'a str,
    comment: Option<&'a str>,
    parent_schema: Option<&'a str>,
    parent_name: Option<&'a str>,
    catalog: Option<&'a str>,
}

/// `makeTableTreeEntry` (tableTree.ts:46-100).
fn make_table_entry(args: EntryArgs) -> TableEntry {
    let parent_schema = args.parent_schema.map(js::trim).filter(|value| !value.is_empty()).map(str::to_string);
    let parent_name = args.parent_name.map(js::trim).filter(|value| !value.is_empty()).map(str::to_string);
    let schema_suffix = match non_empty(args.schema) {
        Some(schema) if args.include_schema_in_id => format!("{schema}:"),
        _ => String::new(),
    };
    let node_type = match args.object_type {
        "VIEW" => NodeType::View,
        "MATERIALIZED_VIEW" => NodeType::MaterializedView,
        _ => NodeType::Table,
    };
    let mut node =
        container(format!("{}:{schema_suffix}{}", args.node_id, args.name), args.name, node_type, args.connection_id);
    node.table_type = Some(args.table_type.to_string());
    node.comment = args.comment.map(str::to_string);
    node.database = Some(args.database.to_string());
    node.schema = args.schema.map(str::to_string);
    node.catalog = args.catalog.map(str::to_string);
    if let Some(parent_schema) = &parent_schema {
        node.extra.insert("partitionParentSchema".into(), json!(parent_schema));
    }
    if let Some(parent_name) = &parent_name {
        node.extra.insert("partitionParentName".into(), json!(parent_name));
    }
    TableEntry {
        key: exact_key(args.object_type, args.schema, args.name, ""),
        object_type: args.object_type,
        schema: args.schema.map(str::to_string),
        parent_schema,
        parent_name,
        node,
    }
}

const MAX_PARTITION_DEPTH: usize = 64;

/// `buildPartitionTree` (tableTree.ts:278-329): partitions nest under their parent table in a
/// `group-partitions` row (also kept in `hiddenChildren`, as Vue does).
fn build_partition_tree(entries: Vec<TableEntry>, connection_id: &str, database: &str) -> Vec<TreeNode> {
    let mut entries = entries;
    entries.sort_by(|a, b| sidebar_collator_cmp(&a.node.label, &b.node.label));
    let mut by_key: HashMap<&str, usize> = HashMap::new();
    let mut unique_by_folded: HashMap<String, Option<usize>> = HashMap::new();
    for (at, entry) in entries.iter().enumerate() {
        by_key.insert(&entry.key, at);
        let folded = folded_key(entry.object_type, entry.schema.as_deref(), &entry.node.label);
        match unique_by_folded.get(&folded) {
            None => {
                unique_by_folded.insert(folded, Some(at));
            }
            Some(existing) => {
                if existing.is_none_or(|existing| entries[existing].key != entry.key) {
                    unique_by_folded.insert(folded, None);
                }
            }
        }
    }

    let mut children_by_parent: HashMap<String, Vec<usize>> = HashMap::new();
    let mut child_keys: HashSet<&str> = HashSet::new();
    for (at, entry) in entries.iter().enumerate() {
        let Some(parent_name) = entry.parent_name.as_deref() else { continue };
        if entry.object_type != "TABLE" {
            continue;
        }
        let parent_schema = entry.parent_schema.as_deref().or(entry.schema.as_deref());
        let parent_key = exact_key("TABLE", parent_schema, parent_name, "");
        let parent = by_key
            .get(parent_key.as_str())
            .copied()
            .or_else(|| unique_by_folded.get(&folded_key("TABLE", parent_schema, parent_name)).copied().flatten());
        let Some(parent) = parent else { continue };
        if entries[parent].key == entry.key {
            continue;
        }
        children_by_parent.entry(entries[parent].key.clone()).or_default().push(at);
        child_keys.insert(&entry.key);
    }

    fn materialize(
        at: usize,
        entries: &[TableEntry],
        children_by_parent: &HashMap<String, Vec<usize>>,
        connection_id: &str,
        database: &str,
        depth: usize,
    ) -> TreeNode {
        let entry = &entries[at];
        let mut node = entry.node.clone();
        let Some(partitions) = children_by_parent.get(&entry.key).filter(|_| depth < MAX_PARTITION_DEPTH) else {
            return node;
        };
        let mut group = container(
            format!("{}:__partitions", node.id),
            child_table_group_label(&node),
            NodeType::GroupPartitions,
            connection_id,
        );
        group.database = Some(database.to_string());
        group.schema = entry.schema.clone();
        group.catalog = node.catalog.clone();
        group.table_name = Some(node.label.clone());
        group.object_count = Some(partitions.len() as u64);
        group.is_expanded = Some(is_super_table(&node));
        group.children = Some(
            partitions
                .iter()
                .map(|&child| materialize(child, entries, children_by_parent, connection_id, database, depth + 1))
                .collect(),
        );
        node.extra.insert("hiddenChildren".into(), json!([serde_json::to_value(&group).unwrap_or(Value::Null)]));
        node.children = Some(vec![group]);
        node
    }

    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| !child_keys.contains(entry.key.as_str()))
        .map(|(at, _)| materialize(at, &entries, &children_by_parent, connection_id, database, 0))
        .collect()
}

/// Where a table list is being built.
pub struct TableTreeScope<'a> {
    pub node_id: &'a str,
    pub connection_id: &'a str,
    pub database: &'a str,
    pub schema: Option<&'a str>,
    pub catalog: Option<&'a str>,
}

/// `buildTableTreeNodes` (tableTree.ts:10-35).
pub fn build_table_tree_nodes(scope: &TableTreeScope, tables: &[TableInfo]) -> Vec<TreeNode> {
    let entries = tables
        .iter()
        .filter_map(|table| {
            let name = js::trim(&table.name);
            if name.is_empty() {
                return None;
            }
            Some(make_table_entry(EntryArgs {
                node_id: scope.node_id,
                connection_id: scope.connection_id,
                database: scope.database,
                schema: scope.schema,
                include_schema_in_id: false,
                name,
                object_type: normalize_sidebar_object_kind(&table.table_type),
                table_type: &table.table_type,
                comment: table.comment.as_deref(),
                parent_schema: table.parent_schema.as_deref(),
                parent_name: table.parent_name.as_deref(),
                catalog: scope.catalog,
            }))
        })
        .collect();
    build_partition_tree(entries, scope.connection_id, scope.database)
}

/// `mergeTableInfosIntoObjects([], tables, schema)` (tableTree.ts:224-269): the table rows of a
/// page as object rows (only TABLE / VIEW / MATERIALIZED_VIEW, de-duplicated).
pub fn table_infos_as_objects(tables: &[TableInfo], schema: Option<&str>) -> Vec<ObjectInfo> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut objects = Vec::new();
    for table in tables {
        let object_type = normalize_sidebar_object_kind(&table.table_type);
        if !matches!(object_type, "TABLE" | "VIEW" | "MATERIALIZED_VIEW") {
            continue;
        }
        let name = js::trim(&table.name);
        if name.is_empty() {
            continue;
        }
        if !seen.insert(exact_key(object_type, schema, name, "")) {
            continue;
        }
        objects.push(ObjectInfo {
            name: name.to_string(),
            object_type: table.table_type.clone(),
            schema: schema.map(str::to_string),
            valid: None,
            signature: None,
            custom_type_kind: None,
            has_members: None,
            comment: table.comment.clone(),
            created_at: None,
            updated_at: None,
            parent_schema: table.parent_schema.clone(),
            parent_name: table.parent_name.clone(),
            trigger: None,
            xugu_type_members_expandable: None,
        });
    }
    objects
}

/// Where a grouped object list is being built.
pub struct GroupedScope<'a> {
    /// The database or schema row id (`parentNodeId`); folders hang under it.
    pub node_id: &'a str,
    pub connection_id: &'a str,
    pub database: &'a str,
    pub schema: Option<&'a str>,
    /// Build only this folder (`groupNodeType`).
    pub group_node_type: Option<&'a NodeType>,
}

/// The row type of an object inside a folder (`groupDefs[].childType`).
fn child_node_type(group: &NodeType, object_type: &str) -> NodeType {
    match group {
        NodeType::GroupTables => NodeType::Table,
        NodeType::GroupViews => NodeType::View,
        NodeType::GroupMaterializedViews => NodeType::MaterializedView,
        NodeType::GroupProcedures => NodeType::Procedure,
        NodeType::GroupFunctions => NodeType::Function,
        NodeType::GroupTriggers => NodeType::Trigger,
        NodeType::GroupEvents => NodeType::Event,
        NodeType::GroupSequences => NodeType::Sequence,
        NodeType::GroupSynonyms => NodeType::Synonym,
        NodeType::GroupPackages if object_type == "PACKAGE_BODY" => NodeType::PackageBody,
        NodeType::GroupPackages => NodeType::Package,
        NodeType::GroupTypes if object_type == "TYPE_BODY" => NodeType::TypeBody,
        NodeType::GroupTypes => NodeType::Type,
        NodeType::GroupJobs => NodeType::Other("job".into()),
        _ => NodeType::Table,
    }
}

/// `buildGroupedObjectTreeNodes` (tableTree.ts:847-926). Xugu package coalescing is left out
/// (Xugu is not a Lite type).
pub fn build_grouped_object_nodes(scope: &GroupedScope, objects: &[ObjectInfo]) -> Vec<TreeNode> {
    let mut buckets: HashMap<&'static str, Vec<ObjectInfo>> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    for object in objects {
        let name = js::trim(&object.name);
        if name.is_empty() {
            continue;
        }
        let kind = normalize_sidebar_object_kind(&object.object_type);
        let normalized_schema = object.schema.as_deref().map(|schema| js::trim(schema).to_string());
        let object_schema =
            normalized_schema.clone().filter(|schema| !schema.is_empty()).or_else(|| scope.schema.map(str::to_string));
        let signature = js::trim(object.signature.as_deref().unwrap_or(""));
        let trigger_parent =
            if kind == "TRIGGER" { object.parent_name.as_deref().map(js::trim).unwrap_or("") } else { "" };
        let key = format!(
            "{}\0{trigger_parent}",
            exact_key(kind, Some(object_schema.as_deref().unwrap_or("")), name, signature)
        );
        if !seen.insert(key) {
            continue;
        }
        let mut object = object.clone();
        object.name = name.to_string();
        object.schema = normalized_schema;
        buckets.entry(kind).or_default().push(object);
    }

    let mut groups = Vec::new();
    for def in folder_defs() {
        match scope.group_node_type {
            Some(group) => {
                if def.node_type != *group {
                    continue;
                }
            }
            None => {
                if def.profile_only {
                    continue;
                }
            }
        }
        let items: Vec<&ObjectInfo> =
            def.kinds.iter().flat_map(|kind| buckets.get(kind).into_iter().flatten()).collect();
        if items.is_empty() {
            continue;
        }
        let folder_id = format!("{}:{}", scope.node_id, def.id_suffix);
        let expandable =
            matches!(def.node_type, NodeType::GroupTables | NodeType::GroupViews | NodeType::GroupMaterializedViews)
                || def.node_type.as_str() == "group-dolt-system-tables";
        let children = if expandable {
            let entries = items
                .iter()
                .map(|object| {
                    let child_schema = object.schema.as_deref().filter(|schema| !schema.is_empty()).or(scope.schema);
                    make_table_entry(EntryArgs {
                        node_id: &folder_id,
                        connection_id: scope.connection_id,
                        database: scope.database,
                        schema: child_schema,
                        include_schema_in_id: true,
                        name: &object.name,
                        object_type: def.kinds[0],
                        table_type: &object.object_type,
                        comment: object.comment.as_deref(),
                        parent_schema: object.parent_schema.as_deref(),
                        parent_name: object.parent_name.as_deref(),
                        catalog: None,
                    })
                })
                .collect();
            build_partition_tree(entries, scope.connection_id, scope.database)
        } else {
            let mut sorted = items.clone();
            sorted.sort_by(|a, b| sidebar_collator_cmp(&a.name, &b.name));
            sorted.into_iter().map(|object| object_leaf(scope, &folder_id, &def.node_type, object)).collect()
        };
        let mut folder = container(folder_id, def.label_key, def.node_type.clone(), scope.connection_id);
        folder.database = Some(scope.database.to_string());
        folder.schema = scope.schema.map(str::to_string);
        folder.object_count = Some(items.len() as u64);
        folder.children = Some(children);
        groups.push(folder);
    }
    groups
}

/// One routine / trigger / sequence / … row of a folder (tableTree.ts:880-911).
fn object_leaf(scope: &GroupedScope, folder_id: &str, group: &NodeType, object: &ObjectInfo) -> TreeNode {
    let child_schema = object.schema.as_deref().filter(|schema| !schema.is_empty()).or(scope.schema);
    let kind = normalize_sidebar_object_kind(&object.object_type);
    let signature = js::trim(object.signature.as_deref().unwrap_or(""));
    let routine = kind == "FUNCTION" || kind == "PROCEDURE";
    let type_suffix = if matches!(kind, "PACKAGE" | "PACKAGE_BODY" | "TYPE" | "TYPE_BODY") {
        format!(":{kind}")
    } else {
        String::new()
    };
    let signature_part = if !signature.is_empty() && routine { format!(":{signature}") } else { String::new() };
    let trigger_parent = (kind == "TRIGGER")
        .then(|| object.parent_name.as_deref().map(|name| js::trim(name).to_string()).filter(|name| !name.is_empty()))
        .flatten();
    let trigger_parent_schema = (kind == "TRIGGER")
        .then(|| object.parent_schema.as_deref().map(|name| js::trim(name).to_string()).filter(|name| !name.is_empty()))
        .flatten();
    let schema_part = child_schema.map(|schema| format!("{schema}:")).unwrap_or_default();
    let parent_part = trigger_parent.as_ref().map(|parent| format!(":{parent}")).unwrap_or_default();
    let id = format!("{folder_id}:{schema_part}{}{signature_part}{parent_part}{type_suffix}", object.name);
    let label = if !signature.is_empty() && routine {
        format!("{}({signature})", object.name)
    } else if let Some(parent) = &trigger_parent {
        format!("{} ({parent})", object.name)
    } else {
        object.name.clone()
    };
    let mut node = leaf(id, label, child_node_type(group, kind), scope.connection_id);
    node.object_name = Some(object.name.clone());
    if !signature.is_empty() {
        node.extra.insert("signature".into(), json!(signature));
    }
    if let Some(kind) = &object.custom_type_kind {
        node.extra.insert("customTypeKind".into(), json!(kind));
    }
    if let Some(has_members) = object.has_members {
        node.extra.insert("hasMembers".into(), json!(has_members));
    }
    node.comment = object.comment.clone();
    node.valid = object.valid;
    if kind == "TRIGGER" {
        node.meta = object.trigger.as_ref().and_then(|trigger| serde_json::to_value(trigger).ok());
    }
    node.extra.insert(
        "xuguTypeMembersExpandable".into(),
        json!(kind == "TYPE" && object.xugu_type_members_expandable == Some(true)),
    );
    node.database = Some(scope.database.to_string());
    node.schema = child_schema.map(str::to_string);
    if let Some(parent_schema) = &trigger_parent_schema {
        node.extra.insert("parentSchema".into(), json!(parent_schema));
    }
    if let Some(parent) = &trigger_parent {
        node.extra.insert("parentName".into(), json!(parent));
        node.table_name = Some(parent.clone());
    }
    node.is_expanded = Some(false);
    node.is_expanded = Some(false);
    node
}

/// `objectTypesForGroupNode`: the object kinds a folder lists.
pub fn object_kinds_for_group(node_type: &NodeType) -> Option<&'static [&'static str]> {
    folder_defs().iter().find(|def| def.node_type == *node_type).map(|def| def.kinds)
}

/// `objectGroupRefreshParentId`: a folder's parent row id (the id up to the last `:__`).
pub fn object_group_parent_id(folder: &TreeNode) -> Option<String> {
    object_kinds_for_group(&folder.node_type)?;
    folder.id.rfind(":__").map(|at| folder.id[..at].to_string())
}

/// `buildLoadMoreNode` (connectionStore.ts:2119-2134).
pub fn load_more_node(parent: &TreeNode, offset: usize, page_size: usize) -> TreeNode {
    let mut node = TreeNode::new(format!("{}:__load_more:{offset}", parent.id), "tree.loadMore", NodeType::LoadMore);
    node.connection_id = parent.connection_id.clone();
    node.database = parent.database.clone();
    node.schema = parent.schema.clone();
    node.extra.insert("loadMore".into(), json!({ "parentId": parent.id, "offset": offset, "pageSize": page_size }));
    node
}

/// A `load-more` row's `(offset, page_size)`.
pub fn load_more_target(node: &TreeNode) -> Option<(usize, usize)> {
    if node.node_type != NodeType::LoadMore {
        return None;
    }
    let meta = node.extra.get("loadMore")?;
    Some((meta.get("offset")?.as_u64()? as usize, meta.get("pageSize")?.as_u64()? as usize))
}

/// `withoutLoadMoreNodes`.
pub fn without_load_more_nodes(children: &[TreeNode]) -> Vec<TreeNode> {
    children.iter().filter(|child| child.node_type != NodeType::LoadMore).cloned().collect()
}

/// `objectCount` of a folder: its rows without the `load-more` row.
pub fn object_count(children: &[TreeNode]) -> u64 {
    children.iter().filter(|child| child.node_type != NodeType::LoadMore).count() as u64
}

fn without_load_more_deep(nodes: Vec<TreeNode>) -> Vec<TreeNode> {
    nodes
        .into_iter()
        .filter(|node| node.node_type != NodeType::LoadMore)
        .map(|mut node| {
            if let Some(children) = node.children.take() {
                node.children = Some(without_load_more_deep(children));
            }
            node
        })
        .collect()
}

fn table_key(node: &TreeNode) -> String {
    exact_key("TABLE", node.schema.as_deref(), &node.label, "")
}

fn collect_table_keys(nodes: &[TreeNode], keys: &mut HashSet<String>) {
    for node in nodes {
        if node.node_type == NodeType::Table {
            keys.insert(table_key(node));
        }
        collect_table_keys(node.children.as_deref().unwrap_or_default(), keys);
    }
}

fn find_table_mut<'a>(nodes: &'a mut [TreeNode], key: &str) -> Option<&'a mut TreeNode> {
    for node in nodes.iter_mut() {
        if node.node_type == NodeType::Table && table_key(node) == key {
            return Some(node);
        }
        if let Some(children) = node.children.as_deref_mut() {
            if let Some(found) = find_table_mut(children, key) {
                return Some(found);
            }
        }
    }
    None
}

fn partition_group_index(node: &TreeNode) -> Option<usize> {
    node.children.as_deref()?.iter().position(|child| child.node_type == NodeType::GroupPartitions)
}

/// `partitionGroupChildren`: the partition groups of a table row (`children`, else the
/// `hiddenChildren` copy).
pub fn partition_groups(node: &TreeNode) -> Vec<TreeNode> {
    let from_children: Vec<TreeNode> =
        node.children.iter().flatten().filter(|child| child.node_type == NodeType::GroupPartitions).cloned().collect();
    if !from_children.is_empty() {
        return from_children;
    }
    node.extra
        .get("hiddenChildren")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|value| serde_json::from_value::<TreeNode>(value.clone()).ok())
        .filter(|child| child.node_type == NodeType::GroupPartitions)
        .collect()
}

/// Keeps `hiddenChildren` equal to the table's partition group (Vue shares one object between
/// `children` and `hiddenChildren`; here the copy is refreshed after a merge).
fn refresh_hidden_partition_groups(nodes: &mut [TreeNode]) {
    for node in nodes.iter_mut() {
        if let Some(children) = node.children.as_deref_mut() {
            refresh_hidden_partition_groups(children);
        }
        if node.node_type == NodeType::Table {
            if let Some(at) = partition_group_index(node) {
                let group = node.children.as_ref().expect("has a group")[at].clone();
                node.extra
                    .insert("hiddenChildren".into(), json!([serde_json::to_value(&group).unwrap_or(Value::Null)]));
            }
        }
    }
}

/// `mergeTableTreePageChildren` (tableTree.ts:409-525): the next page's tables join the current
/// rows. A partition whose parent is on an earlier page lands in that parent's group. The
/// result is sorted by name.
pub fn merge_table_tree_page_children(
    current: Vec<TreeNode>,
    page: Vec<TreeNode>,
    connection_id: &str,
    database: &str,
) -> Vec<TreeNode> {
    let mut roots = current;
    let mut existing_keys: HashSet<String> = HashSet::new();
    collect_table_keys(&roots, &mut existing_keys);
    let mut root_keys: HashSet<String> =
        roots.iter().filter(|node| node.node_type == NodeType::Table).map(table_key).collect();
    let mut root_ids: HashSet<String> = roots.iter().map(|node| node.id.clone()).collect();

    // `flattenIncomingTables`: partitions come out of their groups; every table row ends with an
    // empty `hiddenChildren`.
    fn flatten(node: TreeNode, out: &mut Vec<TreeNode>) {
        if node.node_type != NodeType::Table {
            out.push(node);
            return;
        }
        let mut node = node;
        let descendants: Vec<TreeNode> =
            partition_groups(&node).into_iter().flat_map(|group| group.children.unwrap_or_default()).collect();
        if let Some(children) = node.children.take() {
            node.children =
                Some(children.into_iter().filter(|child| child.node_type != NodeType::GroupPartitions).collect());
        }
        node.extra.insert("hiddenChildren".into(), json!([]));
        out.push(node);
        for descendant in descendants {
            flatten(descendant, out);
        }
    }
    let mut incoming: Vec<Option<TreeNode>> = Vec::new();
    {
        let mut flat = Vec::new();
        for node in page {
            flatten(node, &mut flat);
        }
        incoming.extend(flat.into_iter().map(Some));
    }

    let mut incoming_by_key: HashMap<String, usize> = HashMap::new();
    for (at, node) in incoming.iter().enumerate() {
        let node = node.as_ref().expect("just built");
        if node.node_type == NodeType::Table {
            let key = table_key(node);
            if !existing_keys.contains(&key) {
                incoming_by_key.entry(key).or_insert(at);
            }
        }
    }
    // `uniqueByFoldedKey`: a folded name that two different rows share is ambiguous.
    let mut unique_by_folded: HashMap<String, Option<String>> = HashMap::new();
    let all_keys: Vec<String> = existing_keys.iter().cloned().chain(incoming_by_key.keys().cloned()).collect();
    for key in all_keys {
        let mut parts = key.split('\0');
        let (kind, schema, name) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let folded = folded_key(kind, Some(schema), name);
        match unique_by_folded.get(&folded) {
            None => {
                unique_by_folded.insert(folded, Some(key));
            }
            Some(Some(existing)) if *existing == key => {}
            Some(_) => {
                unique_by_folded.insert(folded, None);
            }
        }
    }

    struct Merge<'a> {
        roots: &'a mut Vec<TreeNode>,
        incoming: &'a mut Vec<Option<TreeNode>>,
        incoming_by_key: &'a HashMap<String, usize>,
        existing_keys: &'a HashSet<String>,
        unique_by_folded: &'a HashMap<String, Option<String>>,
        placed: HashSet<String>,
        root_keys: &'a mut HashSet<String>,
        root_ids: &'a mut HashSet<String>,
        in_progress: HashSet<String>,
    }
    impl Merge<'_> {
        fn parent_key(&self, node: &TreeNode) -> Option<String> {
            let parent_name = node.extra.get("partitionParentName").and_then(Value::as_str)?;
            let parent_schema = node
                .extra
                .get("partitionParentSchema")
                .and_then(Value::as_str)
                .filter(|schema| !schema.is_empty())
                .or(node.schema.as_deref());
            let exact = exact_key("TABLE", parent_schema, parent_name, "");
            if self.existing_keys.contains(&exact) || self.incoming_by_key.contains_key(&exact) {
                return Some(exact);
            }
            self.unique_by_folded.get(&folded_key("TABLE", parent_schema, parent_name)).cloned().flatten()
        }

        fn add(&mut self, at: usize) {
            let Some(node) = self.incoming[at].take() else { return };
            if node.node_type != NodeType::Table {
                if self.root_ids.insert(node.id.clone()) {
                    self.roots.push(node);
                }
                return;
            }
            let key = table_key(&node);
            if self.existing_keys.contains(&key) || self.placed.contains(&key) {
                return;
            }
            let parent_key = self.parent_key(&node).filter(|parent| *parent != key);
            self.placed.insert(key.clone());
            self.in_progress.insert(key.clone());
            if let Some(parent_key) = parent_key {
                if let Some(&parent_at) = self.incoming_by_key.get(&parent_key) {
                    if !self.placed.contains(&parent_key) && !self.in_progress.contains(&parent_key) {
                        self.add(parent_at);
                    }
                }
                if let Some(parent) = find_table_mut(self.roots, &parent_key) {
                    add_to_parent(parent, node);
                    self.in_progress.remove(&key);
                    return;
                }
            }
            self.in_progress.remove(&key);
            if self.root_keys.insert(key) {
                self.roots.push(node);
            }
        }
    }

    // `addToParent` / `ensurePartitionGroup` (tableTree.ts:460-487).
    fn add_to_parent(parent: &mut TreeNode, child: TreeNode) {
        let at = match partition_group_index(parent) {
            Some(at) => at,
            None => {
                let mut group = container(
                    format!("{}:__partitions", parent.id),
                    child_table_group_label(parent),
                    NodeType::GroupPartitions,
                    parent.connection_id.as_deref().unwrap_or_default(),
                );
                group.database = parent.database.clone();
                group.schema = parent.schema.clone();
                group.table_name = Some(parent.label.clone());
                group.object_count = Some(0);
                group.is_expanded = Some(is_super_table(parent));
                let mut children = parent.children.take().unwrap_or_default();
                children.push(group);
                let at = children.len() - 1;
                parent.children = Some(children);
                at
            }
        };
        let group = &mut parent.children.as_mut().expect("has a group")[at];
        let existing = group.children.take().unwrap_or_default();
        let key = table_key(&child);
        if existing.iter().any(|node| table_key(node) == key) {
            group.children = Some(existing);
            return;
        }
        let mut merged = existing;
        merged.push(child);
        let merged = sort_nodes_by_label(merged);
        group.object_count = Some(merged.len() as u64);
        group.children = Some(merged);
    }

    let count = incoming.len();
    let mut merge = Merge {
        roots: &mut roots,
        incoming: &mut incoming,
        incoming_by_key: &incoming_by_key,
        existing_keys: &existing_keys,
        unique_by_folded: &unique_by_folded,
        placed: HashSet::new(),
        root_keys: &mut root_keys,
        root_ids: &mut root_ids,
        in_progress: HashSet::new(),
    };
    for at in 0..count {
        merge.add(at);
    }
    let _ = (connection_id, database);
    refresh_hidden_partition_groups(&mut roots);
    sort_nodes_by_label(roots)
}

/// `mergeLocatedTreeChildren` (connectionStore.ts:2188-2214) as the next page of a routine /
/// trigger folder uses it: tables merge by partition, other rows join when their
/// `type + schema + label` is new, then everything is sorted for the parent.
pub fn merge_located_tree_children(
    parent: &TreeNode,
    current: Vec<TreeNode>,
    page: Vec<TreeNode>,
    connection_id: &str,
    database: &str,
    db_type: Option<&str>,
) -> Vec<TreeNode> {
    let (tables, others): (Vec<TreeNode>, Vec<TreeNode>) =
        page.into_iter().partition(|child| child.node_type == NodeType::Table);
    let mut merged = if tables.is_empty() {
        current
    } else {
        merge_table_tree_page_children(current, tables, connection_id, database)
    };
    let identity = |node: &TreeNode| {
        format!("{}\0{}\0{}", node.node_type.as_str(), node.schema.as_deref().unwrap_or(""), node.label)
    };
    let mut existing: HashSet<String> = merged.iter().map(identity).collect();
    for child in others {
        if existing.insert(identity(&child)) {
            merged.push(child);
        }
    }
    sort_children_for_parent(&parent.node_type, sort_nodes_by_label(merged), db_type)
}

/// The folder's rows after a next page: the current rows without `load-more`, merged with the
/// page, plus a fresh `load-more` row when the backend has more.
pub fn merge_folder_page(
    folder: &TreeNode,
    page: Vec<TreeNode>,
    tables_or_views_only: bool,
    has_more: Option<usize>,
    page_size: usize,
    db_type: Option<&str>,
) -> Vec<TreeNode> {
    let connection_id = folder.connection_id.clone().unwrap_or_default();
    let database = folder.database.clone().unwrap_or_default();
    let current = without_load_more_deep(folder.children.clone().unwrap_or_default());
    let merged = if tables_or_views_only {
        merge_table_tree_page_children(current, page, &connection_id, &database)
    } else {
        merge_located_tree_children(folder, current, page, &connection_id, &database, db_type)
    };
    let mut next = merged;
    if let Some(next_offset) = has_more {
        next.push(load_more_node(folder, next_offset, page_size));
    }
    next
}

// ---------------------------------------------------------------------------------------------
// Table rows: child groups and leaves
// ---------------------------------------------------------------------------------------------

fn table_group(parent: &TreeNode, suffix: &str, label: &str, node_type: NodeType) -> TreeNode {
    let connection_id = parent.connection_id.clone().unwrap_or_default();
    let mut group = container(format!("{}:{suffix}", parent.id), label, node_type, &connection_id);
    group.database = parent.database.clone();
    group.schema = parent.schema.clone();
    group.catalog = parent.catalog.clone();
    group.table_name = Some(parent.label.clone());
    group
}

/// `loadTableGroups` (connectionStore.ts:6267-6412), a local step: a table's partition groups,
/// then Columns, and for a real table Indexes, Foreign Keys and Triggers where the database type
/// supports them. Views and materialized views only get Columns; SQL Server linked tables have
/// no Indexes, Foreign Keys or Triggers.
pub fn table_child_groups(node: &TreeNode, config: &ConnectionConfig) -> Vec<TreeNode> {
    let mut children = partition_groups(node);
    children.push(table_group(node, "__columns", "tree.columns", NodeType::GroupColumns));
    let capabilities = table_metadata_capabilities(effective_database_type(config));
    let linked = node.schema.as_deref().and_then(parse_linked_schema).is_some();
    if node.node_type == NodeType::Table && !linked {
        if capabilities.indexes {
            children.push(table_group(node, "__indexes", "tree.indexes", NodeType::GroupIndexes));
        }
        if capabilities.foreign_keys {
            children.push(table_group(node, "__fkeys", "tree.foreignKeys", NodeType::GroupFkeys));
        }
        if capabilities.triggers {
            children.push(table_group(node, "__triggers", "tree.triggers", NodeType::GroupTriggers));
        }
    }
    children
}

fn metadata_leaf(group: &TreeNode, name: &str, label: String, node_type: NodeType, meta: Option<Value>) -> TreeNode {
    let connection_id = group.connection_id.clone().unwrap_or_default();
    let mut node = leaf(format!("{}:{name}", group.id), label, node_type, &connection_id);
    node.database = group.database.clone();
    node.schema = group.schema.clone();
    node.table_name = group.table_name.clone();
    node.meta = meta;
    node
}

/// `loadColumns` rows (connectionStore.ts:6458-6467): label `<name> (<data_type>)`, the column
/// (comment, primary key, …) as `meta`.
pub fn column_nodes(group: &TreeNode, columns: &[ColumnInfo]) -> Vec<TreeNode> {
    columns
        .iter()
        .map(|column| {
            metadata_leaf(
                group,
                &column.name,
                format!("{} ({})", column.name, column.data_type),
                NodeType::Column,
                serde_json::to_value(column).ok(),
            )
        })
        .collect()
}

/// `loadIndexes` rows (:6502-6511): `<name> (<columns>)`.
pub fn index_nodes(group: &TreeNode, indexes: &[IndexInfo]) -> Vec<TreeNode> {
    indexes
        .iter()
        .map(|index| {
            metadata_leaf(
                group,
                &index.name,
                format!("{} ({})", index.name, index.columns.join(", ")),
                NodeType::Index,
                serde_json::to_value(index).ok(),
            )
        })
        .collect()
}

/// `loadForeignKeys` rows (:6547-6556): `<column> → <ref_table>.<ref_column>`.
pub fn foreign_key_nodes(group: &TreeNode, keys: &[ForeignKeyInfo]) -> Vec<TreeNode> {
    keys.iter()
        .map(|key| {
            let label = format!("{} → {}.{}", key.column, key.ref_table, key.ref_column);
            metadata_leaf(group, &key.name, label, NodeType::Fkey, serde_json::to_value(key).ok())
        })
        .collect()
}

/// `loadTriggers` rows (:6589-6603): `<name> (<timing> <event>)`.
pub fn trigger_nodes(group: &TreeNode, triggers: &[TriggerInfo]) -> Vec<TreeNode> {
    triggers
        .iter()
        .map(|trigger| {
            let label = format!("{} ({} {})", trigger.name, trigger.timing, trigger.event);
            let mut node =
                metadata_leaf(group, &trigger.name, label, NodeType::Trigger, serde_json::to_value(trigger).ok());
            node.object_name = Some(trigger.name.clone());
            node
        })
        .collect()
}

/// `loadConstraints` rows (:6626-6635): `<name> (<type>)`, plus ` · INVALID`.
pub fn constraint_nodes(group: &TreeNode, constraints: &[ConstraintInfo]) -> Vec<TreeNode> {
    constraints
        .iter()
        .map(|constraint| {
            let label = format!(
                "{} ({}){}",
                constraint.name,
                constraint.constraint_type,
                if constraint.valid { "" } else { " · INVALID" }
            );
            metadata_leaf(group, &constraint.name, label, NodeType::Constraint, serde_json::to_value(constraint).ok())
        })
        .collect()
}

/// A column row's primary-key flag, for the key icon.
pub fn is_primary_key_column(node: &TreeNode) -> bool {
    node.node_type == NodeType::Column
        && node.meta.as_ref().and_then(|meta| meta.get("is_primary_key")).and_then(Value::as_bool) == Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str, table_type: &str, parent: Option<&str>) -> TableInfo {
        TableInfo {
            name: name.into(),
            table_type: table_type.into(),
            comment: None,
            parent_schema: None,
            parent_name: parent.map(str::to_string),
        }
    }

    #[test]
    fn schema_rules_for_the_lite_types() {
        let config = |db_type: &str| -> ConnectionConfig {
            serde_json::from_value(json!({ "id": "c", "name": "n", "host": "", "port": 0, "username": "", "password": "", "db_type": db_type })).unwrap()
        };
        // mysql: the database is the schema for queries; folders carry no schema.
        assert_eq!(object_tree_query_schema(&config("mysql"), "shop", None), "shop");
        assert_eq!(object_tree_node_schema(&config("mysql"), "shop", None), None);
        // sqlite: `main` is both.
        assert_eq!(object_tree_query_schema(&config("sqlite"), "main", None), "main");
        assert_eq!(object_tree_node_schema(&config("sqlite"), "main", None).as_deref(), Some("main"));
        // postgres and sqlserver: a schema row's schema, blank when absent.
        assert_eq!(object_tree_query_schema(&config("postgres"), "db", Some("public")), "public");
        assert_eq!(object_tree_query_schema(&config("postgres"), "db", None), "");
        assert_eq!(object_tree_node_schema(&config("sqlserver"), "db", Some("dbo")).as_deref(), Some("dbo"));
        // oracle: the schema row carries database = schema.
        assert_eq!(object_tree_query_schema(&config("oracle"), "HR", Some("HR")), "HR");
        assert_eq!(spanner_object_tree_schema(Some("projects/p/instances/i/databases/d")), "");
        assert_eq!(spanner_display_database("projects/p/instances/i/databases/d"), "d");
        assert_eq!(spanner_display_database(" plain "), "plain");
    }

    #[test]
    fn linked_schema_keys_round_trip() {
        let encoded = encode_linked_schema("srv 1", "cat", "dbo");
        assert_eq!(parse_linked_schema(&encoded), Some(("srv 1".into(), "cat".into(), "dbo".into())));
        assert_eq!(parse_linked_schema("dbo"), None);
        assert_eq!(parse_linked_schema(&format!("{SQLSERVER_LINKED_SCHEMA_PREFIX}a|b")), None);
    }

    #[test]
    fn partitions_nest_and_pages_merge() {
        let scope = TableTreeScope {
            node_id: "c1:db:__tables",
            connection_id: "c1",
            database: "db",
            schema: None,
            catalog: None,
        };
        let first =
            build_table_tree_nodes(&scope, &[table("events", "BASE TABLE", None), table("a", "BASE TABLE", None)]);
        assert_eq!(first.iter().map(|node| node.label.as_str()).collect::<Vec<_>>(), ["a", "events"]);
        let page = build_table_tree_nodes(
            &scope,
            &[table("events_2024", "BASE TABLE", Some("events")), table("z", "BASE TABLE", None)],
        );
        let merged = merge_table_tree_page_children(first, page, "c1", "db");
        let labels: Vec<&str> = merged.iter().map(|node| node.label.as_str()).collect();
        assert_eq!(labels, ["a", "events", "z"]);
        let events = merged.iter().find(|node| node.label == "events").unwrap();
        let group = &events.children.as_ref().unwrap()[0];
        assert_eq!(group.node_type, NodeType::GroupPartitions);
        assert_eq!(group.object_count, Some(1));
        assert_eq!(group.children.as_ref().unwrap()[0].label, "events_2024");
        assert_eq!(events.extra["hiddenChildren"][0]["id"], json!("c1:db:__tables:events:__partitions"));
    }

    #[test]
    fn queries_row_is_added_even_with_no_files() {
        let mut database = container("c1:main", "main", NodeType::Database, "c1");
        database.database = Some("main".into());
        let children =
            with_queries_root(&database, vec![TreeNode::new("c1:main:__tables", "tree.tables", NodeType::GroupTables)]);
        assert_eq!(children.len(), 2);
        assert_eq!(children[1].id, "c1:main:__queries");
        assert_eq!(children[1].node_type.as_str(), "saved-sql-root");
        assert_eq!(children[1].label, "tree.queries");
        // An existing row keeps its expanded state.
        database.children = Some(vec![TreeNode { is_expanded: Some(true), ..children[1].clone() }]);
        let again = with_queries_root(&database, Vec::new());
        assert_eq!(again[0].is_expanded, Some(true));
    }
}
