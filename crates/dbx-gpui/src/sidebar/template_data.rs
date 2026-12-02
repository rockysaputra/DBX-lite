//! What a query tab needs from the connection tree's side (P2.4 Task 4): the database names a new
//! query defaults from (`getDatabaseOptions`, `useDatabaseOptions.ts`) and the columns a Generate SQL
//! template lists (`loadTemplateContext`, `SidebarTreeRuntimeHost.vue:1893-1920`). The connection must
//! be open (`loader::ensure_connected`).

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema as core;

use super::children::object_tree_query_schema;
use super::loader::is_sql_loadable;
use super::node::TreeNode;
use super::tables::uses_tree_schema_mode;
use super::visible::{filter_database_names, filter_schema_names};
use crate::connections::js;
use crate::connections::rules::connection_uses_connection_root_schema_mode;
use crate::services::Services;

/// `databaseOptionsForConnection`: the visible database names; an empty list falls back to the
/// connection's configured database, or to `[""]` for the schema-tree types.
pub fn database_options_for_connection(names: Vec<String>, config: &ConnectionConfig) -> Vec<String> {
    let names = filter_database_names(names, config);
    let configured = config.database.as_deref().map(js::trim).filter(|database| !database.is_empty());
    if names.is_empty() {
        if let Some(configured) = configured {
            return vec![configured.to_string()];
        }
        if uses_tree_schema_mode(config.db_type.as_str()) {
            return vec![String::new()];
        }
    }
    names
}

/// `getDatabaseOptions` for the SQL types. The other families (Redis, MongoDB, documents, Doris
/// catalogs) list nothing until their phases: the tab keeps the default database it was given.
pub async fn database_options(services: &Services, config: &ConnectionConfig) -> Result<Vec<String>, String> {
    if !is_sql_loadable(config) {
        return Ok(Vec::new());
    }
    let databases = core::list_databases_core(&services.state, &config.id).await?;
    Ok(database_options_for_connection(databases.into_iter().map(|database| database.name).collect(), config))
}

/// `namespaceOptionsAreSchemas` (UDO:44-46): the connection-root-schema types (Oracle, Dameng and
/// the JDBC connections inferred as one) list schemas, the others databases.
pub fn namespace_options_are_schemas(config: &ConnectionConfig) -> bool {
    connection_uses_connection_root_schema_mode(config)
}

/// The visibility filters of `fetchNamespaceOptionsForConnection` (UDO:48-63) over the raw names:
/// `filterSchemaNamesForConnection(schemas, connection, connection.database || "")` for the schema
/// types, `databaseOptionsForConnection` for the others.
pub fn filter_namespace_names(names: Vec<String>, config: &ConnectionConfig) -> Vec<String> {
    if namespace_options_are_schemas(config) {
        let database = config.database.clone().unwrap_or_default();
        return filter_schema_names(names, config, &database, config.show_system_schemas);
    }
    database_options_for_connection(names, config)
}

/// `fetchNamespaceOptionsForConnection` (UDO:48-63), which `fetchSqlFileTargetOptions` (UDO:72-74)
/// and the transfer target (P3.9) call: the schemas of a connection-root-schema type
/// (`listSchemas(id, database, true)`), else the databases, through the visibility filters.
///
/// The connection must be open: callers run `ensureConnected` first, as Vue does
/// (`loadDatabasesForConnection`, SFD:330-333). Run it on the runtime (`services::runtime()`).
pub async fn namespace_options(services: &Services, config: &ConnectionConfig) -> Result<Vec<String>, String> {
    let names = if namespace_options_are_schemas(config) {
        let database = config.database.clone().unwrap_or_default();
        core::list_schemas_core_with_visible_filter(&services.state, &config.id, &database, true).await?
    } else {
        core::list_databases_core(&services.state, &config.id)
            .await?
            .into_iter()
            .map(|database| database.name)
            .collect()
    };
    Ok(filter_namespace_names(names, config))
}

/// The columns of a table, view or materialized view row. A failure gives no columns, as Vue
/// (`console.warn` and an empty list): the template then falls back to `*` / placeholders.
pub async fn template_columns(services: &Services, config: &ConnectionConfig, node: &TreeNode) -> Vec<ColumnInfo> {
    let (Some(connection_id), Some(database)) = (node.connection_id.as_deref(), node.database.as_deref()) else {
        return Vec::new();
    };
    let table_schema = node.schema.as_deref().filter(|schema| !schema.is_empty()).unwrap_or(database);
    let query_schema = object_tree_query_schema(config, database, Some(table_schema));
    match core::get_columns_core(&services.state, connection_id, database, &query_schema, &node.label).await {
        Ok(columns) => columns,
        Err(error) => {
            eprintln!("DBX_GPUI template-columns-error {error}");
            Vec::new()
        }
    }
}

/// The DDL of one table, view or materialized view row for Generate SQL > DDL
/// (`openSidebarMultiTableDdlTab`'s `loadDdl`, `SidebarTreeRuntimeHost.vue:2093-2108`): tables and
/// materialized views come from `getTableDisplayDdl`, views from their source through `buildViewDdl`.
/// The connection must be open. Run it on the runtime (`services::runtime()`).
pub async fn node_display_ddl(
    services: &Services,
    config: &ConnectionConfig,
    node: &TreeNode,
) -> Result<String, String> {
    use super::node::NodeType;
    use dbx_core::types::ObjectSourceKind;

    let (Some(connection_id), Some(database)) = (node.connection_id.as_deref(), node.database.as_deref()) else {
        return Err("missing connection".into());
    };
    // `target.schema || target.database`.
    let schema = node.schema.as_deref().filter(|schema| !schema.is_empty()).unwrap_or(database);
    // `getTableDisplayDdl(..., target.catalog)`: the `get_table_ddl` command reads an external
    // Doris / StarRocks catalog's DDL from that catalog (`src-tauri/src/commands/schema.rs:571-574`).
    if node.node_type != NodeType::View {
        if let Some(catalog) =
            core::resolve_external_doris_catalog(&services.state, connection_id, node.catalog.as_deref()).await
        {
            return core::get_doris_catalog_table_ddl_core(
                &services.state,
                connection_id,
                &catalog,
                database,
                &node.label,
            )
            .await;
        }
    }
    match node.node_type {
        NodeType::MaterializedView => {
            core::get_table_display_ddl_core(
                &services.state,
                connection_id,
                database,
                schema,
                &node.label,
                Some(ObjectSourceKind::MaterializedView),
            )
            .await
        }
        NodeType::View => {
            let source = core::get_object_source_core(
                &services.state,
                connection_id,
                database,
                schema,
                &node.label,
                ObjectSourceKind::View,
                None,
                None,
            )
            .await?;
            Ok(dbx_core::object_source_sql::build_view_ddl_sql(dbx_core::object_source_sql::BuildViewDdlInput {
                database_type: Some(config.db_type),
                schema: Some(schema.to_string()),
                name: node.label.clone(),
                source: source.source,
                identifier_quote: None,
            }))
        }
        _ => {
            core::get_table_display_ddl_core(&services.state, connection_id, database, schema, &node.label, None).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn config(fields: Value) -> ConnectionConfig {
        let mut fields = fields;
        for (key, value) in [
            ("id", json!("c")),
            ("name", json!("n")),
            ("host", json!("db.example.com")),
            ("port", json!(1)),
            ("username", json!("app")),
            ("password", json!("")),
        ] {
            fields.as_object_mut().unwrap().entry(key).or_insert(value);
        }
        serde_json::from_value(fields).unwrap()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    /// UDO:48-63: a connection-root-schema type lists schemas through the schema filter; the
    /// others list databases through `databaseOptionsForConnection`; hidden names are dropped.
    #[test]
    fn namespace_options_lists_root_schemas_or_databases() {
        let oracle = config(json!({ "db_type": "oracle", "database": "ORCL" }));
        assert!(namespace_options_are_schemas(&oracle));
        // `filterSchemaNamesForVisiblePicker`: system schemas go, the login schema stays.
        assert_eq!(filter_namespace_names(names(&["APP", "CTXSYS", "HR"]), &oracle), ["APP", "HR"]);
        // The visible-databases filter of a root-schema type filters the schemas (#7164).
        let filtered = config(json!({ "db_type": "oracle", "visible_databases": ["HR"] }));
        assert_eq!(filter_namespace_names(names(&["APP", "HR"]), &filtered), ["HR"]);

        let mysql = config(json!({ "db_type": "mysql" }));
        assert!(!namespace_options_are_schemas(&mysql));
        assert_eq!(filter_namespace_names(names(&["information_schema", "shop", "mysql"]), &mysql), ["shop"]);
        let visible = config(json!({ "db_type": "mysql", "visible_databases": ["crm"] }));
        assert_eq!(filter_namespace_names(names(&["shop", "crm"]), &visible), ["crm"]);
        // Nothing listed: the configured database (`databaseOptionsForConnection`).
        let configured = config(json!({ "db_type": "mysql", "database": "shop" }));
        assert_eq!(filter_namespace_names(Vec::new(), &configured), ["shop"]);
    }
}
