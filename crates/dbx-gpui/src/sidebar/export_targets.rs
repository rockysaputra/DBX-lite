//! What the sidebar's Export Database, Export All Databases and Export Data entries act on, and the
//! request one table export sends (P3.8 Task 7).
//!
//! Pure. Mirrors `lib/sidebar/sidebarExportRuntime.ts` (`SER`), `sidebarDdlTemplate.ts`,
//! `useSidebarTreeToolRuntime.ts:108-125` (`STR`), `useSidebarTreeExportRuntime.ts` (`STE`) and
//! `lib/table/tableDataExport.ts`. The target rules take the selected rows in tree order (R10).

use std::collections::{HashMap, HashSet};

use dbx_app::export::TableExportRequest;
use dbx_core::csv_export::CsvQuoteMode;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::sql_dialect::{build_table_data_select_sql, TableDataSelectSqlOptions};
use dbx_core::types::{ColumnInfo, QueryResult};
use futures::future::LocalBoxFuture;
use serde_json::{json, Value};

use crate::connections::identifier_quote::connection_identifier_quote;
use crate::connections::rules::effective_database_type;
use crate::database_export::model::DatabaseExportPrefill;
use crate::ddl::export_structure::structure_export_targets;
use crate::grid::export::dialogs::{build_xlsx_header_overrides, XlsxExportOptions};
use crate::grid::export::ExportSettings;
use crate::sidebar::node::{NodeType, TreeNode};

/// `TABLE_DATA_EXPORT_PAGE_SIZE` (`tableDataExport.ts:4`).
pub const TABLE_DATA_EXPORT_PAGE_SIZE: usize = 10_000;

/// The Export Data submenu's formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportDataFormat {
    Csv,
    Json,
    Sql,
    Xlsx,
}

impl ExportDataFormat {
    /// The file extension, which is also the Vue `format` string (`exportData("csv" | "json" | "sql")`).
    pub fn extension(self) -> &'static str {
        match self {
            ExportDataFormat::Csv => "csv",
            ExportDataFormat::Json => "json",
            ExportDataFormat::Sql => "sql",
            ExportDataFormat::Xlsx => "xlsx",
        }
    }

    /// `exportFilterName` (`STE:273-279`).
    pub fn filter_name(self) -> &'static str {
        match self {
            ExportDataFormat::Csv => "CSV",
            ExportDataFormat::Json => "JSON",
            ExportDataFormat::Xlsx => "Excel",
            ExportDataFormat::Sql => "SQL",
        }
    }
}

// ---------------------------------------------------------------------------------------- targets

fn non_empty(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|value| !value.is_empty())
}

fn is_object_node(node: &TreeNode) -> bool {
    matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView)
}

/// `canStructureExport` (`SER:33-35`): a table, view or materialized view with a connection and a
/// database.
pub fn is_structure_export_object(node: &TreeNode) -> bool {
    is_object_node(node) && non_empty(&node.connection_id) && non_empty(&node.database)
}

/// `sidebarStructureTargetSchemaContext` (`SER:37-40`): connection, database, catalog and schema.
fn schema_context(node: &TreeNode) -> Option<String> {
    if !non_empty(&node.connection_id) || !non_empty(&node.database) {
        return None;
    }
    Some(format!(
        "{}\0{}\0{}\0{}",
        node.connection_id.as_deref().unwrap_or_default(),
        node.database.as_deref().unwrap_or_default(),
        node.catalog.as_deref().unwrap_or_default(),
        node.schema.as_deref().unwrap_or_default()
    ))
}

/// `sidebarSameSchemaStructureTargets` (`SER:57-67`): P3.5's structure targets, kept as a multi-select
/// only when every one shares the active row's schema context. `selected` is the selected rows in tree
/// order (R10).
pub fn same_schema_structure_targets(active: &TreeNode, selected: &[TreeNode]) -> Vec<TreeNode> {
    if !is_structure_export_object(active) {
        return Vec::new();
    }
    let targets = structure_export_targets(active, selected);
    if targets.len() <= 1 {
        return targets;
    }
    let active_context = schema_context(active);
    let same: Vec<TreeNode> = targets.into_iter().filter(|target| schema_context(target) == active_context).collect();
    if same.len() > 1 && same.iter().any(|target| target.id == active.id) {
        same
    } else {
        vec![active.clone()]
    }
}

/// `sidebarTableDataExportTargets` (`SER:69-77`) over `sidebarDdlTargetsForExecutionContext`
/// (`sidebarDdlTemplate.ts:9-11`): the batch is tables only and stays inside the active row's
/// connection, database and catalog; a single view or materialized view still exports alone. This
/// is also what the menu's batch count counts (R11).
pub fn table_data_export_targets(active: &TreeNode, selected: &[TreeNode]) -> Vec<TreeNode> {
    let targets: Vec<TreeNode> = if is_structure_export_object(active) {
        structure_export_targets(active, selected)
            .into_iter()
            .filter(|target| {
                target.connection_id == active.connection_id
                    && target.database == active.database
                    && target.catalog.as_deref().unwrap_or_default() == active.catalog.as_deref().unwrap_or_default()
            })
            .collect()
    } else {
        Vec::new()
    };
    let tables: Vec<TreeNode> = targets.iter().filter(|node| node.node_type == NodeType::Table).cloned().collect();
    if tables.len() > 1 && tables.iter().any(|node| node.id == active.id) {
        return tables;
    }
    if active.node_type == NodeType::Table && is_structure_export_object(active) {
        return vec![active.clone()];
    }
    if is_structure_export_object(active) && targets.iter().any(|node| node.id == active.id) {
        return vec![active.clone()];
    }
    tables
}

// -------------------------------------------------------------------------------------- prefills

/// `databaseExportSourceForNode` (`SER:13-24`).
fn database_export_source_for_node(node: &TreeNode) -> Option<DatabaseExportPrefill> {
    if !non_empty(&node.connection_id) || !non_empty(&node.database) {
        return None;
    }
    let object = is_object_node(node);
    Some(DatabaseExportPrefill {
        connection_id: node.connection_id.clone(),
        database: node.database.clone(),
        schema: (node.node_type == NodeType::Schema || object).then(|| node.schema.clone()).flatten(),
        table: object.then(|| node.label.clone()),
        tables: Vec::new(),
        all_databases: false,
    })
}

/// `openDatabaseExport` (`STR:108-121`): two or more selected tables of the active row's schema
/// prefill `tableNames`, else the row's own source.
pub fn database_export_prefill(active: &TreeNode, selected: &[TreeNode]) -> Option<DatabaseExportPrefill> {
    let tables: Vec<TreeNode> = same_schema_structure_targets(active, selected)
        .into_iter()
        .filter(|target| target.node_type == NodeType::Table)
        .collect();
    if tables.len() > 1 && non_empty(&active.connection_id) && non_empty(&active.database) {
        return Some(DatabaseExportPrefill {
            connection_id: active.connection_id.clone(),
            database: active.database.clone(),
            schema: active.schema.clone(),
            table: None,
            tables: tables.into_iter().map(|target| target.label).collect(),
            all_databases: false,
        });
    }
    database_export_source_for_node(active)
}

/// `allDatabasesExportSourceForNode` (`SER:26-29`); Vue's empty `database` is `None` here (the
/// dialog's `non_empty` reads both alike).
pub fn all_databases_export_prefill(node: &TreeNode) -> Option<DatabaseExportPrefill> {
    if node.node_type != NodeType::Connection || !non_empty(&node.connection_id) {
        return None;
    }
    Some(DatabaseExportPrefill {
        connection_id: node.connection_id.clone(),
        all_databases: true,
        ..DatabaseExportPrefill::default()
    })
}

// ------------------------------------------------------------------------------------ one export

/// `SidebarTableExportTarget` (`STE:33-49`), frozen when the entry is clicked (`STE:355-387`). The
/// column-metadata flag of the Neo4j probe is not carried (R9: Neo4j is not a Lite type).
#[derive(Clone, Debug, PartialEq)]
pub struct TableExportTarget {
    pub node_id: String,
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub metadata_schema: String,
    pub catalog: Option<String>,
    pub table_name: String,
    pub table_type: Option<String>,
    /// `effectiveDatabaseTypeForConnection(config)`.
    pub database_type: String,
    pub identifier_quote: Option<String>,
    pub batch_size: usize,
    pub row_limit: Option<usize>,
    pub csv_quote_mode: CsvQuoteMode,
    /// `globalDateTimeExportFormat`, read by the VictoriaMetrics XLSX write only (`STE:417`); the table
    /// export request sends none.
    pub date_time_format: Option<String>,
    pub file_name_base: String,
}

/// `tableExportTargetFromNode` (`STE:355-379`): `None` without a connection and a database.
pub fn table_export_target(
    node: &TreeNode,
    config: &ConnectionConfig,
    settings: &ExportSettings,
) -> Option<TableExportTarget> {
    if !non_empty(&node.connection_id) || !non_empty(&node.database) {
        return None;
    }
    let connection_id = node.connection_id.clone()?;
    let database = node.database.clone()?;
    let schema = node.schema.clone().filter(|schema| !schema.is_empty());
    Some(TableExportTarget {
        node_id: node.id.clone(),
        connection_id,
        metadata_schema: schema.clone().unwrap_or_else(|| database.clone()),
        database,
        schema,
        catalog: node.catalog.clone(),
        table_name: node.label.clone(),
        table_type: node.table_type.clone(),
        database_type: effective_database_type(config).to_string(),
        identifier_quote: connection_identifier_quote(Some(config)),
        batch_size: settings.batch_size,
        row_limit: settings.row_limit,
        csv_quote_mode: settings.csv_quote_mode,
        date_time_format: settings.date_time_format.clone(),
        file_name_base: node.label.clone(),
    })
}

/// `applyTableExportFileBaseNames` (`STE:55-73`): a batch shares one directory, so same-name tables
/// of different schemas are qualified with their schema and any remaining collision gets `-2`, `-3`.
pub fn apply_file_base_names(targets: &mut [TableExportTarget]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for target in targets.iter() {
        *counts.entry(target.table_name.clone()).or_default() += 1;
    }
    let mut used: HashSet<String> = HashSet::new();
    for target in targets.iter_mut() {
        let repeated = counts.get(&target.table_name).copied().unwrap_or(0) > 1;
        let base = match (&target.schema, repeated) {
            (Some(schema), true) => format!("{schema}.{}", target.table_name),
            _ => target.table_name.clone(),
        };
        let mut name = base.clone();
        let mut suffix = 2;
        while used.contains(&name) {
            name = format!("{base}-{suffix}");
            suffix += 1;
        }
        used.insert(name.clone());
        target.file_name_base = name;
    }
}

/// `joinExportFilePath` (`STE:83-86`): the separator is `\` when the directory has one.
pub fn join_export_file_path(directory: &str, file_name: &str) -> String {
    let separator = if directory.contains('\\') { "\\" } else { "/" };
    if directory.ends_with(separator) {
        format!("{directory}{file_name}")
    } else {
        format!("{directory}{separator}{file_name}")
    }
}

/// `hasXlsxHeaderComments` (`xlsxHeader.ts:8-10`).
pub fn has_xlsx_header_comments<'a>(comments: impl IntoIterator<Item = Option<&'a str>>) -> bool {
    comments.into_iter().any(|comment| comment.is_some_and(|comment| !comment.trim().is_empty()))
}

/// The `startTableExport` request (`STE:433-450`). `format` is csv, sql or xlsx. Nothing but what Vue
/// sends is set: no insert mode (the core default), no types, filters or split, and the column names,
/// keys and header overrides only when the columns were loaded.
pub fn table_export_request(
    target: &TableExportTarget,
    format: ExportDataFormat,
    export_id: &str,
    file_path: &str,
    columns: Option<&[ColumnInfo]>,
    xlsx: XlsxExportOptions,
) -> TableExportRequest {
    let names: Option<Vec<String>> = columns.map(|columns| columns.iter().map(|column| column.name.clone()).collect());
    let primary_keys: Option<Vec<String>> = columns.map(|columns| {
        columns.iter().filter(|column| column.is_primary_key).map(|column| column.name.clone()).collect()
    });
    let column_comments = match (format, columns, &names) {
        (ExportDataFormat::Xlsx, Some(columns), Some(names)) => {
            let comments: Vec<Option<String>> = columns.iter().map(|column| column.comment.clone()).collect();
            build_xlsx_header_overrides(names, &comments, xlsx.header_mode)
        }
        _ => None,
    };
    TableExportRequest {
        export_id: export_id.to_string(),
        connection_id: target.connection_id.clone(),
        database: target.database.clone(),
        schema: target.schema.clone(),
        identifier_quote: target.identifier_quote.clone(),
        table_name: target.table_name.clone(),
        file_path: file_path.to_string(),
        format: format.extension().to_string(),
        insert_mode: Default::default(),
        csv_quote_mode: target.csv_quote_mode,
        columns: names,
        column_types: None,
        primary_keys,
        where_input: None,
        order_by: None,
        skip_count: format == ExportDataFormat::Sql,
        batch_size: Some(target.batch_size),
        row_limit: target.row_limit,
        date_time_format: None,
        numeric_column_right_align: false,
        column_comments,
        auto_filter: (format == ExportDataFormat::Xlsx).then_some(xlsx.auto_filter),
        split_max_mb: None,
    }
}

// ------------------------------------------------------------------------------------ page loop

fn parse_database_type(name: &str) -> Option<DatabaseType> {
    serde_json::from_value(Value::String(name.to_string())).ok()
}

fn page_sql(target: &TableExportTarget, columns: &Option<Vec<String>>, limit: usize, offset: usize) -> String {
    let victoriametrics = target.database_type == "victoriametrics";
    build_table_data_select_sql(TableDataSelectSqlOptions {
        database_type: parse_database_type(&target.database_type),
        // `tableDataExport.ts:21-30`: VictoriaMetrics sends no identifier quote.
        identifier_quote: if victoriametrics { None } else { target.identifier_quote.clone() },
        schema: target.schema.clone(),
        table_name: target.table_name.clone(),
        table_type: target.table_type.clone(),
        columns: columns.clone().unwrap_or_default(),
        limit: Some(limit),
        offset: Some(offset),
        ..TableDataSelectSqlOptions::default()
    })
}

/// One page of the table over the caller's query runner.
pub type PageRunner<'a> = &'a dyn Fn(String) -> LocalBoxFuture<'static, Result<QueryResult, String>>;

/// `fetchTableDataForExport` (`tableDataExport.ts:18-65`) over an injected page runner: 10,000 rows a
/// page until a short page; VictoriaMetrics is one page.
pub async fn fetch_table_data_for_export(
    target: &TableExportTarget,
    columns: Option<Vec<String>>,
    run_page: PageRunner<'_>,
) -> Result<QueryResult, String> {
    fetch_table_data_paged(target, columns, TABLE_DATA_EXPORT_PAGE_SIZE, run_page).await
}

/// [`fetch_table_data_for_export`] with the page size as a parameter (the tests use a small one).
pub async fn fetch_table_data_paged(
    target: &TableExportTarget,
    columns: Option<Vec<String>>,
    page_size: usize,
    run_page: PageRunner<'_>,
) -> Result<QueryResult, String> {
    let page_size = page_size.max(1);
    if target.database_type == "victoriametrics" {
        return run_page(page_sql(target, &columns, page_size, 0)).await;
    }
    let mut offset = 0;
    let mut rows: Vec<Vec<Value>> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut elapsed: u128 = 0;
    loop {
        let result = run_page(page_sql(target, &columns, page_size, offset)).await?;
        if names.is_empty() {
            names = result.columns.clone();
        }
        let fetched = result.rows.len();
        elapsed += result.execution_time_ms;
        rows.extend(result.rows);
        if fetched < page_size {
            return serde_json::from_value(json!({
                "columns": names,
                "rows": rows,
                "affected_rows": 0,
                "execution_time_ms": elapsed as u64,
            }))
            .map_err(|error| error.to_string());
        }
        offset += fetched;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;
    use crate::grid::export::dialogs::XlsxHeaderMode;

    fn object(id: &str, label: &str, kind: NodeType, connection: &str, database: &str, schema: &str) -> TreeNode {
        let mut node = TreeNode::new(id, label, kind);
        node.connection_id = Some(connection.into());
        node.database = Some(database.into());
        if !schema.is_empty() {
            node.schema = Some(schema.into());
        }
        node
    }

    fn table(id: &str, label: &str, schema: &str) -> TreeNode {
        object(id, label, NodeType::Table, "c1", "db", schema)
    }

    fn ids(nodes: &[TreeNode]) -> Vec<&str> {
        nodes.iter().map(|node| node.id.as_str()).collect()
    }

    fn settings() -> ExportSettings {
        ExportSettings {
            csv_quote_mode: CsvQuoteMode::All,
            batch_size: 2000,
            row_limit: None,
            date_time_format: None,
            numeric_right_align: true,
            keyset_optimization: true,
            timeout_secs: None,
        }
    }

    fn config(db_type: &str) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1", "name": "Conn", "db_type": db_type, "host": "h", "port": 1,
            "username": "u", "password": "", "database": null
        }))
        .unwrap()
    }

    fn target(schema: Option<&str>, name: &str) -> TableExportTarget {
        let mut node = table(&format!("{}.{name}", schema.unwrap_or("")), name, schema.unwrap_or(""));
        node.schema = schema.map(str::to_string);
        table_export_target(&node, &config("postgres"), &settings()).expect("target")
    }

    fn column(name: &str, key: bool, comment: Option<&str>) -> ColumnInfo {
        serde_json::from_value(json!({
            "name": name, "data_type": "int4", "is_nullable": false, "column_default": null,
            "is_primary_key": key, "extra": null, "comment": comment,
            "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")
    }

    /// `sidebarExportRuntime.spec.ts` "prepares database and table export sources".
    #[test]
    fn prepares_database_and_table_export_prefills() {
        let schema = object("schema", "public", NodeType::Schema, "c1", "db", "public");
        let prefill = database_export_prefill(&schema, std::slice::from_ref(&schema)).expect("schema");
        assert_eq!(prefill.connection_id.as_deref(), Some("c1"));
        assert_eq!(prefill.database.as_deref(), Some("db"));
        assert_eq!(prefill.schema.as_deref(), Some("public"));
        assert_eq!(prefill.table, None);
        assert!(prefill.tables.is_empty() && !prefill.all_databases);

        let users = table("table", "users", "public");
        let prefill = database_export_prefill(&users, std::slice::from_ref(&users)).expect("table");
        assert_eq!(prefill.schema.as_deref(), Some("public"));
        assert_eq!(prefill.table.as_deref(), Some("users"));

        let database = object("db", "db", NodeType::Database, "c1", "db", "public");
        // A database row carries no schema (`SER:19`).
        assert_eq!(database_export_prefill(&database, &[]).expect("database").schema, None);

        let connection = TreeNode::new("c1", "Connection", NodeType::Connection);
        assert_eq!(all_databases_export_prefill(&connection), None, "no connection id");
        let mut connection = connection;
        connection.connection_id = Some("c1".into());
        let prefill = all_databases_export_prefill(&connection).expect("connection");
        assert!(prefill.all_databases);
        assert_eq!(prefill.connection_id.as_deref(), Some("c1"));
        assert_eq!(prefill.database.as_deref().unwrap_or_default(), "");
        // Only a connection row prefills the all-databases dialog.
        assert_eq!(all_databases_export_prefill(&database), None);
    }

    /// `sidebarExportRuntime.spec.ts` "freezes the accepted structure selection": through P3.5's rule.
    #[test]
    fn structure_targets_follow_tree_order_and_require_active() {
        let first = table("t1", "one", "");
        let second = object("t2", "two", NodeType::View, "c1", "db", "");
        let third = object("t3", "three", NodeType::MaterializedView, "c1", "db", "");
        let selected = [first.clone(), second.clone(), third.clone()];
        assert_eq!(ids(&same_schema_structure_targets(&first, &selected)), ["t1", "t2", "t3"]);
        assert_eq!(ids(&same_schema_structure_targets(&first, std::slice::from_ref(&second))), ["t1"]);
        // A column is not an export object.
        let column = object("col", "id", NodeType::Column, "c1", "db", "");
        assert!(same_schema_structure_targets(&column, std::slice::from_ref(&column)).is_empty());
        assert!(!is_structure_export_object(&column));
    }

    /// "limits multi-select diagram and database export prefills to the active schema context".
    #[test]
    fn same_schema_targets_drop_other_schemas() {
        let public_users = table("t1", "users", "public");
        let public_orders = table("t2", "orders", "public");
        let sales_users = table("t3", "users", "sales");
        let selected = [public_users.clone(), public_orders.clone(), sales_users.clone()];
        assert_eq!(ids(&same_schema_structure_targets(&public_users, &selected)), ["t1", "t2"]);
        let two = [public_users.clone(), sales_users.clone()];
        assert_eq!(ids(&same_schema_structure_targets(&public_users, &two)), ["t1"]);
        // The Export Database prefill follows: both public tables, then the single table.
        let prefill = database_export_prefill(&public_users, &selected).expect("prefill");
        assert_eq!(prefill.tables, ["users", "orders"]);
        assert_eq!(prefill.schema.as_deref(), Some("public"));
        assert_eq!(prefill.table, None);
        let single = database_export_prefill(&public_users, &two).expect("prefill");
        assert_eq!(single.table.as_deref(), Some("users"));
        assert!(single.tables.is_empty());
    }

    /// "counts batch data export targets as tables only".
    #[test]
    fn data_export_targets_are_tables_only() {
        let users = table("t1", "users", "public");
        let view = object("v1", "active_users", NodeType::View, "c1", "db", "public");
        let orders = table("t2", "orders", "public");
        let selected = [users.clone(), view.clone(), orders.clone()];
        assert_eq!(ids(&table_data_export_targets(&users, &selected)), ["t1", "t2"]);
        assert_eq!(ids(&table_data_export_targets(&view, &selected)), ["v1"]);
        assert_eq!(ids(&table_data_export_targets(&users, std::slice::from_ref(&view))), ["t1"]);
        // Not exportable: nothing, so the menu count is 0 and the label is the plain one.
        let group = TreeNode::new("g", "Tables", NodeType::GroupTables);
        assert!(table_data_export_targets(&group, &selected).is_empty());
    }

    /// "scopes batch data export targets to the active execution context".
    #[test]
    fn data_export_targets_stay_in_active_execution_context() {
        let local_users = table("t1", "users", "public");
        let local_orders = table("t2", "orders", "public");
        let other_connection = object("t3", "orders", NodeType::Table, "c2", "db", "public");
        let other_database = object("t4", "users", NodeType::Table, "c1", "other", "public");
        let selected = [local_users.clone(), local_orders.clone(), other_connection, other_database];
        assert_eq!(ids(&table_data_export_targets(&local_users, &selected)), ["t1", "t2"]);
        assert_eq!(ids(&table_data_export_targets(&local_orders, &selected)), ["t1", "t2"]);
        // A schema is not part of the context: `public.users` and `sales.users` export together.
        let sales_users = table("t5", "users", "sales");
        let both = [local_users.clone(), sales_users];
        assert_eq!(ids(&table_data_export_targets(&local_users, &both)), ["t1", "t5"]);
        // A catalog is.
        let mut catalog = table("t6", "orders", "public");
        catalog.catalog = Some("hive".into());
        let mixed = [local_users.clone(), catalog];
        assert_eq!(ids(&table_data_export_targets(&local_users, &mixed)), ["t1"]);
    }

    #[test]
    fn target_freezes_the_settings_and_node() {
        let mut node = table("t1", "users", "public");
        node.table_type = Some("BASE TABLE".into());
        let mut custom = settings();
        custom.batch_size = 128;
        custom.row_limit = Some(500);
        custom.csv_quote_mode = CsvQuoteMode::Necessary;
        let target = table_export_target(&node, &config("postgres"), &custom).expect("target");
        assert_eq!(target.batch_size, 128);
        assert_eq!(target.row_limit, Some(500));
        assert_eq!(target.csv_quote_mode, CsvQuoteMode::Necessary);
        assert_eq!(target.schema.as_deref(), Some("public"));
        assert_eq!(target.metadata_schema, "public");
        assert_eq!(target.table_type.as_deref(), Some("BASE TABLE"));
        assert_eq!(target.database_type, "postgres");
        // No schema: the metadata schema is the database (`STE:367`).
        let bare = table_export_target(&table("t2", "orders", ""), &config("mysql"), &settings()).expect("target");
        assert_eq!((bare.schema, bare.metadata_schema.as_str()), (None, "db"));
        // No database: no target.
        let mut no_database = table("t3", "x", "");
        no_database.database = None;
        assert_eq!(table_export_target(&no_database, &config("mysql"), &settings()), None);
    }

    /// Review Focus 5.
    #[test]
    fn same_table_names_get_schema_qualified_file_names() {
        let mut targets =
            [target(Some("public"), "users"), target(Some("sales"), "users"), target(Some("public"), "orders")];
        apply_file_base_names(&mut targets);
        let names: Vec<&str> = targets.iter().map(|target| target.file_name_base.as_str()).collect();
        assert_eq!(names, ["public.users", "sales.users", "orders"]);
    }

    #[test]
    fn unique_names_stay_unqualified() {
        let mut targets = [target(Some("public"), "users"), target(Some("public"), "orders")];
        apply_file_base_names(&mut targets);
        assert_eq!(targets[0].file_name_base, "users");
        assert_eq!(targets[1].file_name_base, "orders");
    }

    #[test]
    fn remaining_collisions_get_numeric_suffixes() {
        // Same name, no schema: nothing to qualify with, so the second becomes `users-2`, the third `users-3`.
        let mut targets = [target(None, "users"), target(None, "users"), target(None, "users")];
        apply_file_base_names(&mut targets);
        let names: Vec<&str> = targets.iter().map(|target| target.file_name_base.as_str()).collect();
        assert_eq!(names, ["users", "users-2", "users-3"]);
        // Two schemas with the same qualified name keep colliding after the qualification.
        let mut targets = [target(Some("a"), "t"), target(Some("a"), "t")];
        apply_file_base_names(&mut targets);
        assert_eq!((targets[0].file_name_base.as_str(), targets[1].file_name_base.as_str()), ("a.t", "a.t-2"));
    }

    #[test]
    fn file_path_join_follows_the_directory_separator() {
        assert_eq!(join_export_file_path("/out", "users.csv"), "/out/users.csv");
        assert_eq!(join_export_file_path("/out/", "users.csv"), "/out/users.csv");
        assert_eq!(join_export_file_path("C:\\out", "users.csv"), "C:\\out\\users.csv");
        assert_eq!(join_export_file_path("C:\\out\\", "users.csv"), "C:\\out\\users.csv");
    }

    #[test]
    fn format_names_and_extensions() {
        let all = [
            (ExportDataFormat::Csv, "csv", "CSV"),
            (ExportDataFormat::Json, "json", "JSON"),
            (ExportDataFormat::Sql, "sql", "SQL"),
            (ExportDataFormat::Xlsx, "xlsx", "Excel"),
        ];
        for (format, extension, name) in all {
            assert_eq!((format.extension(), format.filter_name()), (extension, name));
        }
    }

    /// `sql_insert_export_sets_skip_count_and_default_insert_mode`: no SQL INSERT mode dialog (`STE:440-457`).
    #[test]
    fn sql_insert_export_sets_skip_count_and_default_insert_mode() {
        let target = target(Some("public"), "users");
        let sql = table_export_request(&target, ExportDataFormat::Sql, "e1", "/o/users.sql", None, Default::default());
        assert!(sql.skip_count);
        assert_eq!(sql.format, "sql");
        assert_eq!(sql.insert_mode, Default::default());
        assert_eq!((sql.split_max_mb, sql.auto_filter, sql.columns.clone()), (None, None, None));
        assert_eq!(sql.batch_size, Some(2000));
        let csv = table_export_request(&target, ExportDataFormat::Csv, "e2", "/o/users.csv", None, Default::default());
        assert!(!csv.skip_count);
        assert_eq!(csv.format, "csv");
        assert_eq!((csv.where_input, csv.order_by, csv.date_time_format), (None, None, None));
    }

    /// `xlsx_keeps_column_order_and_primary_keys`, `xlsx_header_overrides_reach_request`,
    /// `xlsx_header_falls_back_without_metadata`.
    #[test]
    fn xlsx_request_carries_columns_keys_and_header_overrides() {
        let target = target(Some("public"), "users");
        let columns = [column("name", false, Some("Full name")), column("id", true, None), column("age", false, None)];
        let options = XlsxExportOptions { header_mode: XlsxHeaderMode::NameAndComment, auto_filter: true };
        let request = table_export_request(&target, ExportDataFormat::Xlsx, "e", "/o/u.xlsx", Some(&columns), options);
        assert_eq!(request.columns.as_deref(), Some(&["name".to_string(), "id".into(), "age".into()][..]));
        assert_eq!(request.primary_keys.as_deref(), Some(&["id".to_string()][..]));
        assert_eq!(
            request.column_comments,
            Some(vec![Some("name (Full name)".to_string()), None, None]),
            "header overrides per column"
        );
        assert_eq!(request.auto_filter, Some(true));
        // Name mode sends no overrides.
        let name_only = XlsxExportOptions { header_mode: XlsxHeaderMode::Name, auto_filter: false };
        let request =
            table_export_request(&target, ExportDataFormat::Xlsx, "e", "/o/u.xlsx", Some(&columns), name_only);
        assert_eq!((request.column_comments, request.auto_filter), (None, Some(false)));
        // Without metadata: no columns, no keys, no overrides, and the export still runs.
        let request = table_export_request(&target, ExportDataFormat::Xlsx, "e", "/o/u.xlsx", None, options);
        assert_eq!((request.columns, request.primary_keys, request.column_comments), (None, None, None));
        // CSV never sends header overrides.
        let request = table_export_request(&target, ExportDataFormat::Csv, "e", "/o/u.csv", Some(&columns), options);
        assert_eq!((request.column_comments, request.auto_filter), (None, None));
    }

    #[test]
    fn header_comments_ignore_blank_text() {
        assert!(has_xlsx_header_comments([None, Some("  "), Some("note")]));
        assert!(!has_xlsx_header_comments([None, Some(" \t")]));
        assert!(!has_xlsx_header_comments(Vec::new()));
    }

    fn page_result(rows: usize, columns: &[&str]) -> QueryResult {
        serde_json::from_value(json!({
            "columns": columns,
            "rows": (0..rows).map(|row| json!([row])).collect::<Vec<_>>(),
            "affected_rows": 0,
            "execution_time_ms": 3,
        }))
        .expect("page")
    }

    /// `tableDataExport.ts:46-62`: a page shorter than the page size ends the loop.
    #[test]
    fn page_loop_stops_on_short_page() {
        let target = target(Some("public"), "users");
        let calls: Rc<RefCell<Vec<String>>> = Rc::default();
        let pages =
            Rc::new(RefCell::new(vec![page_result(2, &["id"]), page_result(2, &["id"]), page_result(1, &["id"])]));
        let (seen, queue) = (calls.clone(), pages.clone());
        let runner = move |sql: String| -> LocalBoxFuture<'static, Result<QueryResult, String>> {
            seen.borrow_mut().push(sql);
            let page = queue.borrow_mut().remove(0);
            Box::pin(async move { Ok(page) })
        };
        let result = futures::executor::block_on(fetch_table_data_paged(&target, None, 2, &runner)).expect("rows");
        assert_eq!(result.rows.len(), 5);
        assert_eq!(result.columns, ["id"]);
        assert_eq!(result.execution_time_ms, 9);
        let calls = calls.borrow();
        assert_eq!(calls.len(), 3, "full, full, short");
        assert!(calls[0].to_lowercase().contains("limit 2"), "{}", calls[0]);
        assert!(calls[1].to_lowercase().contains("offset 2"), "{}", calls[1]);
        assert!(calls[2].to_lowercase().contains("offset 4"), "{}", calls[2]);
    }

    #[test]
    fn page_loop_propagates_a_page_error() {
        let target = target(Some("public"), "users");
        let runner = |_: String| -> LocalBoxFuture<'static, Result<QueryResult, String>> {
            Box::pin(async { Err("boom".to_string()) })
        };
        let error = futures::executor::block_on(fetch_table_data_paged(&target, None, 2, &runner)).unwrap_err();
        assert_eq!(error, "boom");
    }

    /// R8 (`tableDataExport.ts:21-34`): VictoriaMetrics is one page, whatever its length.
    #[test]
    fn victoriametrics_fetches_one_page() {
        let node = table("t1", "up", "");
        let target = table_export_target(&node, &config("victoriametrics"), &settings()).expect("target");
        assert_eq!(target.database_type, "victoriametrics");
        let count = Rc::new(Cell::new(0));
        let seen = count.clone();
        let runner = move |sql: String| -> LocalBoxFuture<'static, Result<QueryResult, String>> {
            seen.set(seen.get() + 1);
            assert!(sql.ends_with("[1h]"), "{sql}");
            Box::pin(async { Ok(page_result(3, &["ts"])) })
        };
        let result = futures::executor::block_on(fetch_table_data_for_export(&target, None, &runner)).expect("rows");
        assert_eq!((count.get(), result.rows.len()), (1, 3));
    }
}
