//! Where a new query tab points, what it starts with and how it is titled (P2.4 Task 4, pure).
//!
//! Mirrors `lib/sql/newQueryContext.ts` (`resolveNewQueryTarget`, `resolveNewQueryInitialSql`,
//! `buildSelectAllSql`), `lib/connection/connectionOpenTarget.ts`, `lib/database/defaultDatabase.ts`
//! and `sqliteNamespace.ts`, `lib/table/tableSqlTemplates.ts` over the table-name part of
//! `lib/table/tableSelectSql.ts`, `lib/export/ddlExport.ts` (`joinExportedDdls`), and the query branch
//! of `lib/tabs/tabPresentation.ts` (`tabDisplayTitle`). The fixture replay is `tests/query_parity.rs`
//! (`newQueryTarget`, `newQueryInitialSql`, `tableTemplates`, `joinTemplates`, `tabTitle`,
//! `openTarget`).

use std::sync::OnceLock;

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use regex::Regex;

use super::executor::QueryTarget;
use super::rules::js_trim;
use crate::i18n::Translate;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::tables as sidebar_tables;

// ---------------------------------------------------------------------------------------------
// Default database
// ---------------------------------------------------------------------------------------------

/// `isSqliteFileNamespace`: a path, a `file:` / `sqlite:` URL, `:memory:` or the connection's own host.
pub fn is_sqlite_file_namespace(value: &str, host: &str) -> bool {
    static DRIVE: OnceLock<Regex> = OnceLock::new();
    let normalized = js_trim(value);
    if normalized.is_empty() {
        return false;
    }
    let lower = normalized.to_lowercase();
    let drive = DRIVE.get_or_init(|| Regex::new(r"(?i)^[a-z]:[\\/]").expect("valid regex"));
    lower == ":memory:"
        || lower.starts_with("file:")
        || lower.starts_with("sqlite:")
        || drive.is_match(normalized)
        || normalized.starts_with('/')
        || normalized.starts_with('\\')
        || normalized.starts_with("~/")
        || normalized.starts_with("./")
        || normalized.starts_with("../")
        || normalized.contains('/')
        || normalized.contains('\\')
        || normalized == js_trim(host)
}

/// `normalizeSqliteNamespace`: a file namespace (or nothing) is `main`.
pub fn normalize_sqlite_namespace(value: Option<&str>, host: &str) -> String {
    let normalized = js_trim(value.unwrap_or(""));
    if normalized.is_empty() || is_sqlite_file_namespace(normalized, host) {
        "main".to_string()
    } else {
        normalized.to_string()
    }
}

/// `resolveDefaultDatabase(connection, options)`.
pub fn resolve_default_database(connection: &ConnectionConfig, options: &[String]) -> String {
    let first = options.first().map(String::as_str);
    let database = connection.database.as_deref();
    match connection.db_type.as_str() {
        "cloudflare-d1" => return "main".to_string(),
        // `connection.database || options[0]`: an empty database falls through to the options.
        "sqlite" => {
            return normalize_sqlite_namespace(
                database.filter(|database| !database.is_empty()).or(first),
                &connection.host,
            )
        }
        _ => {}
    }
    if let Some(database) = database.filter(|database| !js_trim(database).is_empty()) {
        return database.to_string();
    }
    if connection.db_type.as_str() == "postgres" {
        let cockroach = connection.driver_profile.as_deref() == Some("cockroachdb");
        return if cockroach { "defaultdb" } else { "postgres" }.to_string();
    }
    first.unwrap_or("").to_string()
}

// ---------------------------------------------------------------------------------------------
// New query target
// ---------------------------------------------------------------------------------------------

/// `newQueryContextSource`: which context wins (`"tab"` after a tab switch, `"sidebar"` after a tree selection).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContextSource {
    #[default]
    Tab,
    Sidebar,
}

/// What kind of tab is active (`tab.mode`), as far as the new-query rules read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabMode {
    #[default]
    Query,
    Data,
    Structure,
    Other,
}

/// The active tab as `resolveNewQueryTarget` / `resolveNewQueryTable` read it. A query tab is
/// [`ActiveTab::query`]; data and structure tabs (P2.6 / P3) fill the other fields.
#[derive(Clone, Debug)]
pub struct ActiveTab {
    pub target: QueryTarget,
    pub mode: TabMode,
    /// `tab.objectBrowser` `(schema, catalog)`.
    pub object_browser: Option<(Option<String>, Option<String>)>,
    /// `tab.tableMeta`.
    pub table_meta: Option<TableMeta>,
    /// `tab.structureTableName`.
    pub structure_table_name: Option<String>,
}

/// `tab.tableMeta`.
#[derive(Clone, Debug, Default)]
pub struct TableMeta {
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub table_name: Option<String>,
}

impl ActiveTab {
    pub fn query(target: QueryTarget) -> ActiveTab {
        ActiveTab { target, mode: TabMode::Query, object_browser: None, table_meta: None, structure_table_name: None }
    }
}

pub struct NewQueryContext<'a> {
    pub active_tab: Option<&'a ActiveTab>,
    pub selected_node: Option<&'a TreeNode>,
    pub active_connection_id: Option<&'a str>,
    pub connections: &'a [ConnectionConfig],
    pub preferred: ContextSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewQueryTarget {
    pub target: QueryTarget,
    /// The database was not named: the tab updates it from the connection's database list once connected.
    pub refresh_default_database: bool,
}

/// One context (tab or tree node) as `targetFromContext` sees it.
struct Scope<'a> {
    connection_id: &'a str,
    database: &'a str,
    schema: Option<&'a str>,
    catalog: Option<&'a str>,
    object_browser: Option<&'a (Option<String>, Option<String>)>,
    table_meta: Option<&'a TableMeta>,
}

fn scope_of_tab(tab: &ActiveTab) -> Scope<'_> {
    Scope {
        connection_id: &tab.target.connection_id,
        database: &tab.target.database,
        schema: tab.target.schema.as_deref(),
        catalog: tab.target.catalog.as_deref(),
        object_browser: tab.object_browser.as_ref(),
        table_meta: tab.table_meta.as_ref(),
    }
}

fn scope_of_node(node: &TreeNode) -> Option<Scope<'_>> {
    Some(Scope {
        connection_id: node.connection_id.as_deref()?,
        database: node.database.as_deref().unwrap_or(""),
        schema: node.schema.as_deref(),
        catalog: node.catalog.as_deref(),
        object_browser: None,
        table_meta: None,
    })
}

fn target_from_scope(scope: Option<Scope<'_>>, connections: &[ConnectionConfig]) -> Option<NewQueryTarget> {
    let scope = scope.filter(|scope| !scope.connection_id.is_empty())?;
    let connection = connections.iter().find(|item| item.id == scope.connection_id)?;
    let context_database =
        if scope.database.is_empty() { resolve_default_database(connection, &[]) } else { scope.database.to_string() };
    let database = if connection.db_type.as_str() == "sqlite" {
        normalize_sqlite_namespace(Some(&context_database), &connection.host)
    } else {
        context_database
    };
    let schema = scope
        .schema
        .or(scope.object_browser.and_then(|(schema, _)| schema.as_deref()))
        .or(scope.table_meta.and_then(|meta| meta.schema.as_deref()))
        .or(connection.default_schema.as_deref());
    let catalog = scope
        .catalog
        .or(scope.object_browser.and_then(|(_, catalog)| catalog.as_deref()))
        .or(scope.table_meta.and_then(|meta| meta.catalog.as_deref()));
    Some(NewQueryTarget {
        target: QueryTarget {
            connection_id: scope.connection_id.to_string(),
            database,
            schema: schema.map(str::to_string),
            catalog: catalog.map(str::to_string),
        },
        refresh_default_database: scope.database.is_empty(),
    })
}

/// `resolveNewQueryTarget`: the preferred context, then the other one, then the active connection,
/// then the first connection.
pub fn resolve_new_query_target(ctx: &NewQueryContext) -> Option<NewQueryTarget> {
    let tab = || ctx.active_tab.map(scope_of_tab);
    let node = || ctx.selected_node.and_then(scope_of_node);
    let (primary, secondary) = match ctx.preferred {
        ContextSource::Sidebar => (node(), tab()),
        ContextSource::Tab => (tab(), node()),
    };
    if let Some(found) = target_from_scope(primary, ctx.connections) {
        return Some(found);
    }
    if let Some(found) = target_from_scope(secondary, ctx.connections) {
        return Some(found);
    }
    let active = ctx.active_connection_id.and_then(|id| ctx.connections.iter().find(|connection| connection.id == id));
    let fallback = active.or_else(|| ctx.connections.first())?;
    Some(NewQueryTarget {
        target: QueryTarget {
            connection_id: fallback.id.clone(),
            database: resolve_default_database(fallback, &[]),
            schema: fallback.default_schema.clone(),
            catalog: None,
        },
        refresh_default_database: true,
    })
}

// ---------------------------------------------------------------------------------------------
// Quick connection open target
// ---------------------------------------------------------------------------------------------

/// `quickConnectionOpenTarget`: what the welcome quick start (and New Query) opens for a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Query {
        database: String,
    },
    /// An admin surface of a later phase (`mq-admin`, `nacos-admin`, `etcd`, `zookeeper`, `consul`).
    Other(&'static str),
}

pub fn quick_connection_open_target(connection: &ConnectionConfig, database_options: &[String]) -> OpenTarget {
    match connection.db_type.as_str() {
        "mq" => OpenTarget::Other("mq-admin"),
        "nacos" => OpenTarget::Other("nacos-admin"),
        "etcd" => OpenTarget::Other("etcd"),
        "zookeeper" => OpenTarget::Other("zookeeper"),
        "consul" => OpenTarget::Other("consul"),
        _ => OpenTarget::Query { database: resolve_default_database(connection, database_options) },
    }
}

// ---------------------------------------------------------------------------------------------
// Identifier quoting and table names (`tableSelectSql.ts`)
// ---------------------------------------------------------------------------------------------

fn type_name(db: Option<DatabaseType>) -> Option<&'static str> {
    db.map(DatabaseType::as_str)
}

fn is_explicitly_quoted(value: &str) -> bool {
    let chars = value.chars().count();
    chars >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('`') && value.ends_with('`'))
            || (value.starts_with('[') && value.ends_with(']')))
}

fn is_simple_informix_identifier(name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_$]*$").expect("valid regex")).is_match(name)
}

/// `quoteTableIdentifier`.
pub fn quote_table_identifier(db: Option<DatabaseType>, name: &str) -> String {
    let kind = type_name(db);
    if matches!(kind, Some("gaussdb" | "opengauss")) && is_explicitly_quoted(name) {
        return name.to_string();
    }
    match kind {
        Some("iotdb" | "jdbc") => name.to_string(),
        Some("bigquery" | "spanner") => format!("`{}`", name.replace('`', "\\`")),
        Some(
            "mysql" | "clickhouse" | "hive" | "argo" | "kyuubi" | "impala" | "spark" | "databricks" | "databend"
            | "tdengine" | "access" | "doris" | "starrocks" | "goldendb",
        ) => format!("`{}`", name.replace('`', "``")),
        Some("informix") if is_simple_informix_identifier(name) => name.to_string(),
        Some("neo4j") => format!("`{}`", name.replace('`', "``")),
        Some("sqlserver") => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

fn quote_with(quote: &str, name: &str) -> String {
    if quote.is_empty() {
        return name.to_string();
    }
    format!("{quote}{}{quote}", name.replace(quote, &format!("{quote}{quote}")))
}

/// `quoteGaussDbJdbcIdentifier` with the keyword lists left out: a name is quoted when it is not
/// a simple lowercase identifier (see the parity-gaps row "Identifier quote").
fn quote_gaussdb_jdbc_identifier(name: &str, quote: &str) -> String {
    static SIMPLE: OnceLock<Regex> = OnceLock::new();
    if is_explicitly_quoted(name) {
        return name.to_string();
    }
    let quote = js_trim(quote);
    if quote.is_empty() {
        return name.to_string();
    }
    let simple = SIMPLE.get_or_init(|| Regex::new(r"^[a-z_][a-z0-9_$]*$").expect("valid regex"));
    if simple.is_match(name) {
        return name.to_string();
    }
    quote_with(quote, name)
}

/// `quoteTableDataIdentifier`.
pub fn quote_table_data_identifier(db: Option<DatabaseType>, name: &str, identifier_quote: Option<&str>) -> String {
    let kind = type_name(db);
    if let Some(quote) = identifier_quote {
        match kind {
            Some("jdbc" | "kingbase" | "informix" | "spanner") => return quote_with(quote, name),
            Some("gaussdb" | "opengauss" | "postgres") => return quote_gaussdb_jdbc_identifier(name, quote),
            _ => {}
        }
    }
    quote_table_identifier(db, name)
}

/// The options both `qualifiedTableName` and the SQL templates read.
#[derive(Clone, Debug)]
pub struct TableTemplateOptions {
    pub database_type: Option<DatabaseType>,
    pub driver_profile: Option<String>,
    pub identifier_quote: Option<String>,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub database: Option<String>,
    pub include_database_name: bool,
    /// `quoteIdentifiers !== false`.
    pub quote_identifiers: bool,
    pub table_name: String,
    pub columns: Vec<ColumnInfo>,
    pub table_type: Option<String>,
}

impl TableTemplateOptions {
    pub fn new(database_type: Option<DatabaseType>, table_name: impl Into<String>) -> Self {
        TableTemplateOptions {
            database_type,
            driver_profile: None,
            identifier_quote: None,
            schema: None,
            catalog: None,
            database: None,
            include_database_name: false,
            quote_identifiers: true,
            table_name: table_name.into(),
            columns: Vec::new(),
            table_type: None,
        }
    }
}

const DATABASE_QUALIFIED_TABLE_TYPES: [&str; 5] = ["mysql", "clickhouse", "doris", "starrocks", "goldendb"];

fn jdbc_profile_uses_schema_qualification(driver_profile: Option<&str>) -> bool {
    let mut config = serde_json::json!({
        "id": "", "name": "", "db_type": "jdbc", "host": "", "port": 0, "username": "", "password": "",
    });
    if let Some(profile) = driver_profile {
        config["driver_profile"] = serde_json::Value::String(profile.to_string());
    }
    serde_json::from_value::<ConnectionConfig>(config)
        .map(|config| crate::connections::rules::infer_jdbc_dialect(&config).is_none())
        .unwrap_or(true)
}

/// `qualifiedTableName`. The SQL Server linked-server schema form and Spanner's resource path are
/// handled; see the parity-gaps row for what is simplified.
pub fn qualified_table_name(options: &TableTemplateOptions) -> String {
    let db = options.database_type;
    let kind = type_name(db);
    let quote_table = |name: &str| {
        if options.quote_identifiers {
            quote_table_identifier(db, name)
        } else {
            name.to_string()
        }
    };
    let identifier_quote = options.identifier_quote.as_deref();
    let quote_data = |name: &str| {
        if options.quote_identifiers {
            quote_table_data_identifier(db, name, identifier_quote)
        } else {
            name.to_string()
        }
    };
    let table = options.table_name.as_str();
    let schema = options.schema.as_deref();
    let trimmed_schema = schema.map(js_trim).filter(|schema| !schema.is_empty());
    let database = options.database.as_deref().map(js_trim).filter(|database| !database.is_empty());
    if kind == Some("informix")
        && options.driver_profile.as_deref().map(|p| js_trim(p).to_lowercase()).as_deref() == Some("gbase8s")
    {
        return quote_data(table);
    }
    // Doris / StarRocks external catalogs: `catalog.database.table`.
    if let (Some(catalog), Some("doris" | "starrocks")) = (options.catalog.as_deref(), kind) {
        if !catalog.is_empty() && catalog != "internal" {
            let quoted_catalog = quote_table(catalog);
            let quoted_table = quote_table(table);
            return match trimmed_schema.or(database) {
                Some(middle) => format!("{quoted_catalog}.{}.{quoted_table}", quote_table(middle)),
                None => format!("{quoted_catalog}.{quoted_table}"),
            };
        }
    }
    if kind == Some("iotdb") {
        return match trimmed_schema {
            Some(schema) if table != schema && !table.starts_with(&format!("{schema}.")) => {
                format!("{}.{}", quote_table(schema), quote_table(table))
            }
            _ => quote_table(table),
        };
    }
    if matches!(kind, Some("gaussdb" | "opengauss" | "postgres" | "kingbase")) && identifier_quote.is_some() {
        let quoted_table = quote_data(table);
        return match trimmed_schema {
            Some(schema) => format!("{}.{quoted_table}", quote_data(schema)),
            None => quoted_table,
        };
    }
    if kind == Some("jdbc") && jdbc_profile_uses_schema_qualification(options.driver_profile.as_deref()) {
        let quoted_table = quote_data(table);
        return match trimmed_schema {
            Some(schema) => format!("{}.{quoted_table}", quote_data(schema)),
            None => quoted_table,
        };
    }
    if kind == Some("spanner") {
        let quoted_table = quote_data(table);
        let qualifier = trimmed_schema.filter(|schema| !schema.contains('/'));
        return match qualifier {
            Some(schema) => format!("{}.{quoted_table}", quote_data(schema)),
            None => quoted_table,
        };
    }
    if kind == Some("informix") && identifier_quote.is_some() {
        let quoted_table = quote_data(table);
        return match trimmed_schema {
            Some(schema) => format!("{}.{quoted_table}", quote_data(schema)),
            None => quoted_table,
        };
    }
    let schema_aware = kind.is_some_and(|kind| sidebar_tables::is_schema_aware(kind) || kind == "sqlite");
    let object_tree = kind.is_some_and(sidebar_tables::uses_database_object_tree_type);
    if schema_aware && !object_tree {
        if let Some(schema) = schema.filter(|schema| !schema.is_empty()) {
            if kind == Some("sqlserver") {
                if let Some(linked) = linked_schema(schema) {
                    return if options.quote_identifiers {
                        linked_table_name(&linked, table)
                    } else {
                        [linked.0.as_str(), linked.1.as_str(), linked.2.as_str(), table].join(".")
                    };
                }
            }
            return format!("{}.{}", quote_table(schema), quote_table(table));
        }
    }
    // MySQL-style engines use the selected database as their table namespace (opt in).
    if let (true, Some(database), Some(kind)) = (options.include_database_name, database, kind) {
        if DATABASE_QUALIFIED_TABLE_TYPES.contains(&kind) {
            return format!("{}.{}", quote_table(database), quote_table(table));
        }
    }
    quote_table(table)
}

const SQLSERVER_LINKED_PREFIX: &str = "__dbx_sqlserver_linked__:";

/// `parseSqlServerLinkedSchema`: `__dbx_sqlserver_linked__:<server>|<catalog>|<schema>`, percent-encoded.
fn linked_schema(schema: &str) -> Option<(String, String, String)> {
    let payload = schema.strip_prefix(SQLSERVER_LINKED_PREFIX)?;
    let mut parts = payload.split('|').map(percent_decode);
    let server = parts.next()??;
    let catalog = parts.next()??;
    let schema = parts.next()??;
    if parts.next().is_some() || [&server, &catalog, &schema].iter().any(|part| js_trim(part).is_empty()) {
        return None;
    }
    Some((server, catalog, schema))
}

/// `decodeURIComponent`: `None` for a malformed escape or invalid UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn linked_table_name(linked: &(String, String, String), table: &str) -> String {
    [linked.0.as_str(), linked.1.as_str(), linked.2.as_str(), table]
        .iter()
        .map(|part| quote_table_identifier(Some(DatabaseType::SqlServer), part))
        .collect::<Vec<_>>()
        .join(".")
}

// ---------------------------------------------------------------------------------------------
// Select all prefill
// ---------------------------------------------------------------------------------------------

/// The three editor settings the templates read (`prefillNewQueryWithSelect`, `generateSqlIncludeDatabaseName`,
/// `generateSqlQuoteIdentifiers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemplateSettings {
    pub prefill: bool,
    pub include_database_name: bool,
    pub quote_identifiers: bool,
}

impl Default for TemplateSettings {
    fn default() -> Self {
        TemplateSettings { prefill: true, include_database_name: false, quote_identifiers: true }
    }
}

impl TemplateSettings {
    /// `prefillNewQueryWithSelect` (boolean, default true), `generateSqlIncludeDatabaseName` (`=== true`),
    /// `generateSqlQuoteIdentifiers` (boolean, default true).
    pub fn from_settings(settings: &crate::settings::editor::EditorSettingsView) -> TemplateSettings {
        TemplateSettings {
            prefill: settings.bool_or_default("prefillNewQueryWithSelect"),
            include_database_name: settings.strict_true("generateSqlIncludeDatabaseName"),
            quote_identifiers: settings.bool_or_default("generateSqlQuoteIdentifiers"),
        }
    }

    /// The settings of the app (defaults when the global is not installed).
    pub fn read(cx: &gpui_kit::App) -> TemplateSettings {
        cx.try_global::<crate::settings::editor::EditorSettingsView>()
            .map_or_else(TemplateSettings::default, TemplateSettings::from_settings)
    }
}

/// A table for the prefill (`NewQueryTable`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewQueryTable {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub table_name: String,
}

fn table_from_tab(tab: Option<&ActiveTab>) -> Option<NewQueryTable> {
    let tab = tab.filter(|tab| !tab.target.connection_id.is_empty())?;
    match tab.mode {
        TabMode::Data => {
            let meta = tab.table_meta.as_ref()?;
            let table_name = js_trim(meta.table_name.as_deref()?);
            if table_name.is_empty() {
                return None;
            }
            Some(NewQueryTable {
                connection_id: tab.target.connection_id.clone(),
                database: tab.target.database.clone(),
                schema: meta.schema.clone().or_else(|| tab.target.schema.clone()),
                catalog: meta.catalog.clone(),
                table_name: table_name.to_string(),
            })
        }
        TabMode::Structure => {
            let table_name = js_trim(tab.structure_table_name.as_deref().unwrap_or(""));
            if table_name.is_empty() {
                return None;
            }
            Some(NewQueryTable {
                connection_id: tab.target.connection_id.clone(),
                database: tab.target.database.clone(),
                schema: tab.target.schema.clone(),
                catalog: tab.target.catalog.clone(),
                table_name: table_name.to_string(),
            })
        }
        TabMode::Query | TabMode::Other => None,
    }
}

fn table_from_node(node: Option<&TreeNode>) -> Option<NewQueryTable> {
    let node = node?;
    let connection_id = node.connection_id.as_deref().filter(|id| !id.is_empty())?;
    if !matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView) {
        return None;
    }
    let name = node.table_name.as_deref().filter(|name| !name.is_empty()).unwrap_or(&node.label);
    let table_name = js_trim(name);
    if table_name.is_empty() {
        return None;
    }
    Some(NewQueryTable {
        connection_id: connection_id.to_string(),
        database: node.database.clone().unwrap_or_default(),
        schema: node.schema.clone(),
        catalog: node.catalog.clone(),
        table_name: table_name.to_string(),
    })
}

/// `resolveNewQueryTable`.
pub fn resolve_new_query_table(ctx: &NewQueryContext) -> Option<NewQueryTable> {
    let tab_first = ctx.preferred != ContextSource::Sidebar;
    let primary = if tab_first { table_from_tab(ctx.active_tab) } else { table_from_node(ctx.selected_node) };
    if primary.is_some() {
        return primary;
    }
    if tab_first {
        table_from_node(ctx.selected_node)
    } else {
        table_from_tab(ctx.active_tab)
    }
}

/// `buildSelectAllSql`.
pub fn build_select_all_sql(
    db: Option<DatabaseType>,
    table: &NewQueryTable,
    identifier_quote: Option<&str>,
    driver_profile: Option<&str>,
    settings: &TemplateSettings,
) -> String {
    if type_name(db) == Some("victoriametrics") {
        return metric_range_query(&table.table_name);
    }
    let mut options = TableTemplateOptions::new(db, table.table_name.clone());
    options.driver_profile = driver_profile.map(str::to_string);
    options.identifier_quote = identifier_quote.map(str::to_string);
    options.database = Some(table.database.clone());
    options.schema = table.schema.clone();
    options.catalog = table.catalog.clone();
    options.include_database_name = settings.include_database_name;
    options.quote_identifiers = settings.quote_identifiers;
    let reference = qualified_table_name(&options);
    match type_name(db) {
        Some("influxdb") => format!("SELECT * FROM {reference} WHERE time > now() - 5m ORDER BY time DESC LIMIT 100"),
        Some("influxdb3") => {
            format!("SELECT * FROM {reference} WHERE time > now() - INTERVAL '5 minutes' ORDER BY time DESC LIMIT 100")
        }
        _ => format!("SELECT * FROM {reference}"),
    }
}

/// `metricRangeQuery` (`tableSelectSql.ts`): the VictoriaMetrics range query of a metric.
pub fn metric_range_query(metric: &str) -> String {
    let escaped = metric.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    format!("{{__name__=\"{escaped}\"}}[1h]")
}

/// `isNewQueryPrefillSupported`: Neo4j has no `SELECT * FROM`.
pub fn is_new_query_prefill_supported(db: Option<DatabaseType>) -> bool {
    type_name(db) != Some("neo4j")
}

/// `resolveNewQueryInitialSql`: `SELECT * FROM <focused table>` when the setting is on and the table
/// belongs to the target's connection and database.
pub fn resolve_new_query_initial_sql(
    ctx: &NewQueryContext,
    target: &NewQueryTarget,
    settings: &TemplateSettings,
    db: Option<DatabaseType>,
    quote: Option<&str>,
) -> Option<String> {
    if !settings.prefill || !is_new_query_prefill_supported(db) {
        return None;
    }
    let table = resolve_new_query_table(ctx)?;
    if table.connection_id != target.target.connection_id || table.database != target.target.database {
        return None;
    }
    Some(build_select_all_sql(db, &table, quote, None, settings))
}

// ---------------------------------------------------------------------------------------------
// SQL templates (`tableSqlTemplates.ts`)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateKind {
    Select,
    Insert,
    Update,
    Delete,
}

fn template_table_name(options: &TableTemplateOptions) -> String {
    qualified_table_name(options)
}

/// `templateIdentifier`: column names always go through `quoteTableDataIdentifier`, whatever `quoteIdentifiers` says.
fn template_identifier(options: &TableTemplateOptions, name: &str) -> String {
    quote_table_data_identifier(options.database_type, name, options.identifier_quote.as_deref())
}

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

fn type_looks(cell: &'static OnceLock<Regex>, pattern: &str, data_type: &str) -> bool {
    regex(cell, pattern).is_match(js_trim(data_type))
}

fn type_looks_numeric(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(
        &RE,
        r"(?i)^(tinyint|smallint|mediumint|int\d*|integer\d*|bigint|smallserial|serial\d*|bigserial|number|numeric|decimal|dec|float\d*|double|real|double\s+precision|money|smallmoney|fixed)",
        data_type,
    )
}

fn type_looks_boolean(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(&RE, r"(?i)^(bool|boolean|bit\s*\(\s*1\s*\))$", data_type)
}

fn type_looks_date_only(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(&RE, r"(?i)^date$", data_type)
}

/// `/^time\b(?!stamp|stamptz|with|without)/i`: after the word boundary the next character is not a
/// letter, so the lookahead never rejects.
fn type_looks_time_only(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(&RE, r"(?i)^time\b", data_type)
}

fn type_looks_timestamp(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(
        &RE,
        r"(?i)^(datetime|timestamp|timestamptz|timestamp\s+with\s+time\s+zone|timestamp\s+without\s+time\s+zone|smalldatetime|datetime2|datetimeoffset)",
        data_type,
    )
}

fn type_looks_json(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(&RE, r"(?i)^(json|jsonb)$", data_type)
}

fn type_looks_binary(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(
        &RE,
        r"(?i)^(bytea|blob|binary|varbinary|image|raw|longblob|mediumblob|tinyblob|long\s+raw|bfile)$",
        data_type,
    )
}

fn type_looks_uuid(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(&RE, r"(?i)^uuid$", data_type)
}

fn type_looks_xml(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(&RE, r"(?i)^xml$", data_type)
}

fn type_looks_spatial(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(&RE, r"(?i)^(geometry|geography|point|polygon|linestring|box|circle|path|line|lseg)", data_type)
}

fn type_looks_array(data_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    type_looks(&RE, r"(?i)^(array|vector|_float\d*|_int\d*|_text|_varchar|_bool|_uuid)", data_type)
}

fn type_looks_postgres_text_search_vector(data_type: &str) -> bool {
    let trimmed = js_trim(data_type);
    let trimmed = trimmed.trim_start_matches('"').trim_end_matches('"').to_lowercase();
    trimmed == "tsvector" || trimmed.ends_with(".tsvector")
}

fn is_auto_generated_column(column: &ColumnInfo) -> bool {
    let extra = js_trim(column.extra.as_deref().unwrap_or("")).to_lowercase();
    let default = js_trim(column.column_default.as_deref().unwrap_or("")).to_lowercase();
    let data_type = js_trim(&column.data_type);
    type_looks_postgres_text_search_vector(data_type)
        || extra.contains("auto_increment")
        || extra.contains("autoincrement")
        || extra.contains("identity")
        || (extra.contains("generated") && (extra.contains("as identity") || extra.contains("always as")))
        || default.contains("nextval(")
        || default.contains(".nextval")
        || ((extra.contains("virtual") || extra.contains("computed")) && extra.contains("generated"))
}

fn column_placeholder_value(column: &ColumnInfo, db: Option<DatabaseType>) -> String {
    let kind = type_name(db);
    let data_type = js_trim(&column.data_type);
    let is = |names: &[&str]| kind.is_some_and(|kind| names.contains(&kind));
    if type_looks_numeric(data_type) {
        return "0".into();
    }
    if type_looks_boolean(data_type) {
        return if is(&["mysql", "sqlite", "rqlite", "cloudflare-d1"]) { "1" } else { "TRUE" }.into();
    }
    if type_looks_date_only(data_type) {
        return "'2024-01-01'".into();
    }
    if type_looks_time_only(data_type) {
        return "'12:00:00'".into();
    }
    if type_looks_timestamp(data_type) {
        return if kind == Some("tdengine") { "NOW" } else { "CURRENT_TIMESTAMP" }.into();
    }
    if type_looks_json(data_type) {
        return if is(&["postgres", "redshift"]) { "'{}'::jsonb" } else { "'{}'" }.into();
    }
    if type_looks_binary(data_type) {
        return "''".into();
    }
    if type_looks_uuid(data_type) {
        return if is(&["postgres", "redshift"]) {
            "'00000000-0000-0000-0000-000000000000'::uuid"
        } else {
            "'00000000-0000-0000-0000-000000000000'"
        }
        .into();
    }
    if type_looks_xml(data_type) {
        return "'<root/>'".into();
    }
    if type_looks_spatial(data_type) {
        return "NULL".into();
    }
    if type_looks_array(data_type) {
        return "'{}'".into();
    }
    format!("'{}_value'", column.name)
}

fn build_select_template(options: &TableTemplateOptions) -> String {
    if type_name(options.database_type) == Some("victoriametrics") {
        return metric_range_query(&options.table_name);
    }
    let table = template_table_name(options);
    if options.columns.is_empty() {
        return format!("SELECT *\nFROM {table};");
    }
    let columns: Vec<String> =
        options.columns.iter().map(|column| template_identifier(options, &column.name)).collect();
    format!("SELECT {}\nFROM {table};", columns.join(", "))
}

fn build_default_insert_template(options: &TableTemplateOptions) -> String {
    let table = template_table_name(options);
    let columns: Vec<&ColumnInfo> = options.columns.iter().filter(|column| !is_auto_generated_column(column)).collect();
    let db = options.database_type;
    if type_name(db) == Some("tdengine") {
        let values: Vec<String> = columns.iter().map(|column| column_placeholder_value(column, db)).collect();
        if values.is_empty() {
            return format!("INSERT INTO {table}\nVALUES (/* TODO: add values */);");
        }
        return format!("INSERT INTO {table}\nVALUES ({});", values.join(", "));
    }
    if columns.is_empty() {
        return format!("INSERT INTO {table}\n/* TODO: add column values */\nVALUES ();");
    }
    let names: Vec<String> = columns.iter().map(|column| template_identifier(options, &column.name)).collect();
    let values: Vec<String> = columns.iter().map(|column| column_placeholder_value(column, db)).collect();
    format!("INSERT INTO {table} ({})\nVALUES ({});", names.join(", "), values.join(", "))
}

fn build_tdengine_insert_template(options: &TableTemplateOptions) -> String {
    let db = options.database_type;
    let is_tag = |column: &&ColumnInfo| {
        column.comment.as_deref().unwrap_or("").to_uppercase() == "TAG"
            || column.extra.as_deref().unwrap_or("").to_uppercase().contains("TAG")
    };
    let tag_columns: Vec<&ColumnInfo> = options.columns.iter().filter(is_tag).collect();
    let table_type = options.table_type.as_deref().unwrap_or("").to_uppercase();
    let stable = table_type == "STABLE" || (table_type.is_empty() && !tag_columns.is_empty());
    if !stable {
        return build_default_insert_template(options);
    }
    let value_columns: Vec<&ColumnInfo> = options
        .columns
        .iter()
        .filter(|column| !is_tag(column))
        .filter(|column| !is_auto_generated_column(column))
        .collect();
    let tag_placeholders: Vec<String> = tag_columns.iter().map(|column| column_placeholder_value(column, db)).collect();
    let tags_sql = if tag_placeholders.is_empty() {
        "TAGS (/* TODO: add tag values */)".to_string()
    } else {
        format!("TAGS ({})", tag_placeholders.join(", "))
    };
    let table = template_table_name(options);
    let stable_name = table.strip_prefix('`').unwrap_or(&table);
    let stable_name = stable_name.strip_suffix('`').unwrap_or(stable_name);
    let value_placeholders: Vec<String> =
        value_columns.iter().map(|column| column_placeholder_value(column, db)).collect();
    if value_columns.is_empty() {
        return format!(
            "INSERT INTO /* child_table_name */ USING {stable_name}\n{tags_sql}\nVALUES (/* TODO: add values */);"
        );
    }
    format!(
        "INSERT INTO /* child_table_name */ USING {stable_name}\n{tags_sql}\nVALUES ({});",
        value_placeholders.join(", ")
    )
}

fn build_insert_template(options: &TableTemplateOptions) -> String {
    if type_name(options.database_type) == Some("tdengine") {
        build_tdengine_insert_template(options)
    } else {
        build_default_insert_template(options)
    }
}

fn build_where_clause(options: &TableTemplateOptions, primary_keys: &[&ColumnInfo]) -> String {
    if primary_keys.is_empty() {
        return "WHERE /* TODO: add WHERE clause */".to_string();
    }
    let conditions: Vec<String> = primary_keys
        .iter()
        .map(|column| {
            format!(
                "{} = {}",
                template_identifier(options, &column.name),
                column_placeholder_value(column, options.database_type)
            )
        })
        .collect();
    format!("WHERE {}", conditions.join(" AND "))
}

fn build_update_template(options: &TableTemplateOptions) -> String {
    let table = template_table_name(options);
    let primary_keys: Vec<&ColumnInfo> = options.columns.iter().filter(|column| column.is_primary_key).collect();
    let key_names: Vec<&str> = primary_keys.iter().map(|column| column.name.as_str()).collect();
    let update_columns: Vec<&ColumnInfo> =
        options.columns.iter().filter(|column| !key_names.contains(&column.name.as_str())).collect();
    let set_clause = if update_columns.is_empty() {
        "/* TODO: set column = value */".to_string()
    } else {
        update_columns
            .iter()
            .map(|column| {
                format!(
                    "{} = {}",
                    template_identifier(options, &column.name),
                    column_placeholder_value(column, options.database_type)
                )
            })
            .collect::<Vec<_>>()
            .join(",\n    ")
    };
    format!("UPDATE {table}\nSET {set_clause}\n{};", build_where_clause(options, &primary_keys))
}

fn build_delete_template(options: &TableTemplateOptions) -> String {
    let table = template_table_name(options);
    let primary_keys: Vec<&ColumnInfo> = options.columns.iter().filter(|column| column.is_primary_key).collect();
    format!("DELETE FROM {table}\n{};", build_where_clause(options, &primary_keys))
}

/// `buildTableSelectTemplate` / `buildTableInsertTemplate` / `buildTableUpdateTemplate` /
/// `buildTableDeleteTemplate`.
pub fn table_template(kind: TemplateKind, options: &TableTemplateOptions) -> String {
    match kind {
        TemplateKind::Select => build_select_template(options),
        TemplateKind::Insert => build_insert_template(options),
        TemplateKind::Update => build_update_template(options),
        TemplateKind::Delete => build_delete_template(options),
    }
}

/// `ensureSqlStatementTerminator`.
fn ensure_statement_terminator(sql: &str) -> String {
    let trimmed = js_trim(sql);
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.ends_with(';') {
        trimmed.to_string()
    } else {
        format!("{trimmed};")
    }
}

/// `joinExportedDdls`: every part ends with `;`, parts are separated by a blank line, the whole ends with a newline.
pub fn join_templates(parts: &[String]) -> String {
    let statements: Vec<String> =
        parts.iter().map(|part| ensure_statement_terminator(part)).filter(|statement| !statement.is_empty()).collect();
    if statements.is_empty() {
        String::new()
    } else {
        format!("{}\n", statements.join("\n\n"))
    }
}

/// The tab title of a multi-table template (`"<PREFIX> - a, b"`).
pub fn multi_template_title(prefix: &str, labels: &[String]) -> String {
    format!("{prefix} - {}", labels.join(", "))
}

// ---------------------------------------------------------------------------------------------
// Tab title
// ---------------------------------------------------------------------------------------------

fn jdbc_target_label(connection: &ConnectionConfig) -> String {
    static SERVICE: OnceLock<Regex> = OnceLock::new();
    static SID: OnceLock<Regex> = OnceLock::new();
    static PATH: OnceLock<Regex> = OnceLock::new();
    let url = js_trim(connection.connection_string.as_deref().unwrap_or(""));
    let service = regex(&SERVICE, r"@//[^/?;]+/([^?;]+)");
    let sid = regex(&SID, r"@[^:]+:\d+:([^?;]+)");
    let path = regex(&PATH, r"^jdbc:[^:]+://[^/?;]+/([^?;]+)");
    for re in [service, sid, path] {
        if let Some(found) = re.captures(url).and_then(|caps| caps.get(1)).filter(|found| !found.as_str().is_empty()) {
            return found.as_str().to_string();
        }
    }
    connection.driver_label.clone().filter(|label| !label.is_empty()).unwrap_or_else(|| "JDBC".to_string())
}

/// `databaseDisplayNameForTab`.
pub fn database_display_name(connection: Option<&ConnectionConfig>, database: &str, t: Translate) -> String {
    let kind = connection.map(|connection| connection.db_type.as_str());
    if kind == Some("redis") && !database.is_empty() {
        return format!("db{database}");
    }
    if let (Some("jdbc"), Some(connection), true) = (kind, connection, database.is_empty()) {
        return jdbc_target_label(connection);
    }
    if database.is_empty() {
        t("editor.noDatabase", &[])
    } else {
        database.to_string()
    }
}

/// `connectionDisplayName`: the saved name, else the id.
pub fn connection_display_name(connection: Option<&ConnectionConfig>, connection_id: &str) -> String {
    connection
        .map(|connection| connection.name.as_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(connection_id)
        .to_string()
}

/// `tabDisplayTitle` for a query tab, through `tabs::presentation::display_title`. `custom_title` is
/// the tab's own title when it has one (`customTitle`, a saved SQL file, an object source) and, for a
/// `[Preview]` connection, the tab's title in any case.
pub fn tab_title(
    target: &QueryTarget,
    connection: Option<&ConnectionConfig>,
    custom_title: Option<&str>,
    compact: bool,
    t: Translate,
) -> String {
    use crate::tabs::model::{TabMode, TabRecord};
    use crate::tabs::presentation::{display_title, TabCtx};
    let mut tab = TabRecord::blank(String::new(), 0, &target.connection_id, &target.database, TabMode::Query);
    tab.title = custom_title.unwrap_or("").to_string();
    tab.custom_title = custom_title.is_some();
    display_title(&TabCtx { tab: &tab, connection, group_path: None }, compact, t)
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(fields: serde_json::Value) -> ConnectionConfig {
        let mut base = json!({ "id": "c1", "name": "C", "db_type": "mysql", "host": "h", "port": 1, "username": "u", "password": "" });
        for (key, value) in fields.as_object().expect("object") {
            base[key] = value.clone();
        }
        serde_json::from_value(base).expect("config")
    }

    fn target(connection: &str, database: &str) -> QueryTarget {
        QueryTarget { connection_id: connection.into(), database: database.into(), schema: None, catalog: None }
    }

    fn english(key: &str, _: &[(&str, &str)]) -> String {
        match key {
            "editor.noDatabase" => "No database selected".to_string(),
            other => other.to_string(),
        }
    }

    #[test]
    fn sqlite_file_namespace_becomes_main() {
        assert_eq!(normalize_sqlite_namespace(Some("/tmp/a.db"), "h"), "main");
        assert_eq!(normalize_sqlite_namespace(Some("C:\\data\\a.db"), "h"), "main");
        assert_eq!(normalize_sqlite_namespace(Some("temp"), "h"), "temp");
        assert_eq!(normalize_sqlite_namespace(None, "h"), "main");
        assert_eq!(normalize_sqlite_namespace(Some("x"), "x"), "main");
    }

    #[test]
    fn default_database_follows_vue() {
        assert_eq!(resolve_default_database(&config(json!({ "database": "shop" })), &[]), "shop");
        assert_eq!(resolve_default_database(&config(json!({})), &["a".into(), "b".into()]), "a");
        assert_eq!(resolve_default_database(&config(json!({ "db_type": "postgres" })), &[]), "postgres");
        assert_eq!(
            resolve_default_database(&config(json!({ "db_type": "postgres", "driver_profile": "cockroachdb" })), &[]),
            "defaultdb"
        );
        assert_eq!(resolve_default_database(&config(json!({ "db_type": "sqlite", "host": "/x.db" })), &[]), "main");
        assert_eq!(resolve_default_database(&config(json!({ "db_type": "oracle", "database": "" })), &[]), "");
    }

    #[test]
    fn target_prefers_the_tab_unless_the_sidebar_is_preferred() {
        let connections = vec![
            config(json!({ "id": "c1", "database": "shop" })),
            config(json!({ "id": "c2", "db_type": "postgres", "database": "app", "default_schema": "public" })),
        ];
        let tab = ActiveTab::query(target("c1", "shop"));
        let mut node = TreeNode::new("c2:app", "app", NodeType::Database);
        node.connection_id = Some("c2".into());
        node.database = Some("app".into());
        let mut ctx = NewQueryContext {
            active_tab: Some(&tab),
            selected_node: Some(&node),
            active_connection_id: None,
            connections: &connections,
            preferred: ContextSource::Tab,
        };
        assert_eq!(resolve_new_query_target(&ctx).unwrap().target.connection_id, "c1");
        ctx.preferred = ContextSource::Sidebar;
        let found = resolve_new_query_target(&ctx).unwrap();
        assert_eq!((found.target.connection_id.as_str(), found.target.schema.as_deref()), ("c2", Some("public")));
        assert!(!found.refresh_default_database);
    }

    #[test]
    fn no_connections_gives_no_target() {
        let ctx = NewQueryContext {
            active_tab: None,
            selected_node: None,
            active_connection_id: None,
            connections: &[],
            preferred: ContextSource::Tab,
        };
        assert_eq!(resolve_new_query_target(&ctx), None);
    }

    #[test]
    fn initial_sql_needs_a_table_of_the_target() {
        let connections = vec![config(json!({ "id": "c1", "database": "shop" }))];
        let mut node = TreeNode::new("t", "orders", NodeType::Table);
        node.connection_id = Some("c1".into());
        node.database = Some("shop".into());
        let ctx = NewQueryContext {
            active_tab: None,
            selected_node: Some(&node),
            active_connection_id: None,
            connections: &connections,
            preferred: ContextSource::Sidebar,
        };
        let found = resolve_new_query_target(&ctx).unwrap();
        let db = Some(DatabaseType::Mysql);
        assert_eq!(
            resolve_new_query_initial_sql(&ctx, &found, &TemplateSettings::default(), db, None).as_deref(),
            Some("SELECT * FROM `orders`")
        );
        let off = TemplateSettings { prefill: false, ..TemplateSettings::default() };
        assert_eq!(resolve_new_query_initial_sql(&ctx, &found, &off, db, None), None);
    }

    #[test]
    fn templates_without_columns_use_placeholders() {
        let mut options = TableTemplateOptions::new(Some(DatabaseType::Postgres), "t");
        options.schema = Some("public".into());
        assert_eq!(table_template(TemplateKind::Select, &options), "SELECT *\nFROM \"public\".\"t\";");
        assert_eq!(
            table_template(TemplateKind::Insert, &options),
            "INSERT INTO \"public\".\"t\"\n/* TODO: add column values */\nVALUES ();"
        );
        assert_eq!(
            table_template(TemplateKind::Delete, &options),
            "DELETE FROM \"public\".\"t\"\nWHERE /* TODO: add WHERE clause */;"
        );
    }

    #[test]
    fn join_terminates_and_separates() {
        assert_eq!(join_templates(&["a".into(), "b".into()]), "a;\n\nb;\n");
        assert_eq!(join_templates(&[]), "");
        assert_eq!(multi_template_title("SELECT", &["t1".into(), "t2".into()]), "SELECT - t1, t2");
    }

    #[test]
    fn titles_follow_the_query_branch() {
        let conn = config(json!({ "name": "Prod" }));
        assert_eq!(tab_title(&target("c1", "shop"), Some(&conn), None, false, &english), "Prod@shop");
        assert_eq!(tab_title(&target("c1", ""), Some(&conn), None, false, &english), "Prod@No database selected");
        assert_eq!(tab_title(&target("c1", "shop"), Some(&conn), None, true, &english), "Prod");
        assert_eq!(tab_title(&target("c1", "shop"), Some(&conn), Some(" Mine "), true, &english), "Mine");
        assert_eq!(tab_title(&target("c1", "shop"), Some(&conn), Some("  "), true, &english), "Prod");
        assert_eq!(tab_title(&target("zz", "x"), None, None, false, &english), "zz@x");
        let redis = config(json!({ "name": "Cache", "db_type": "redis" }));
        assert_eq!(tab_title(&target("c1", "3"), Some(&redis), None, false, &english), "db3");
        assert_eq!(tab_title(&target("c1", ""), Some(&redis), None, false, &english), "Cache");
    }

    #[test]
    fn quick_open_target_by_type() {
        assert_eq!(quick_connection_open_target(&config(json!({ "db_type": "etcd" })), &[]), OpenTarget::Other("etcd"));
        assert_eq!(
            quick_connection_open_target(&config(json!({ "database": "" })), &["a".into()]),
            OpenTarget::Query { database: "a".into() }
        );
    }
}
