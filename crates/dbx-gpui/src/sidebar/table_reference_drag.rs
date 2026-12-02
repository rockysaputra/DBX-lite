//! Dragging a table, view, database or column row into the SQL editor.
//!
//! Mirrors `lib/editor/queryEditorTableDrop.ts` (the payload, `parseTableReferencePayload`,
//! `tableReferenceInsertText`) and `components/sidebar/TreeItem.vue` `canDragTableReference`,
//! `tableReferenceDragPayload` :1222-1290. The payload is the value a GPUI drag carries (Vue puts
//! it in a window-level slot, `activeTableReferencePayload`); the editor's drop handler turns it
//! into text with [`table_reference_insert_text`]. `tests/connection_transfer.rs` replays the
//! fixture's `tableReferenceDrop` cases.

use dbx_core::models::connection::DatabaseType;
use serde_json::Value;

use super::node::{NodeType, TreeNode};
use crate::connections::js;
use crate::query::target::{qualified_table_name, quote_table_identifier, TableTemplateOptions};
use crate::sql::completion::quoting::{requires_mysql_quote, requires_postgres_quote};

/// `DBX_TABLE_REFERENCE_MIME`.
pub const TABLE_REFERENCE_MIME: &str = "application/x-dbx-table-reference";
/// `TABLE_REFERENCE_DRAG_THRESHOLD`: the pointer moves this far (px) before the drag starts.
pub const DRAG_THRESHOLD: f32 = 5.;

/// `referenceType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceType {
    Database,
    Table,
    Column,
}

/// `QueryEditorTableReferenceEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableReferenceEntry {
    pub schema: Option<String>,
    pub table_name: String,
}

/// `QueryEditorTableReferencePayload`.
#[derive(Clone, Debug, PartialEq)]
pub struct TableReferencePayload {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub table_name: Option<String>,
    pub table_references: Vec<TableReferenceEntry>,
    pub column_name: Option<String>,
    pub column_names: Vec<String>,
    pub reference_type: Option<ReferenceType>,
    pub database_type: Option<DatabaseType>,
    pub driver_profile: Option<String>,
    pub column_name_separator: Option<String>,
    pub table_name_separator: Option<String>,
    pub include_table_schema: Option<bool>,
}

impl TableReferencePayload {
    fn new(connection_id: &str, database: &str) -> TableReferencePayload {
        TableReferencePayload {
            connection_id: connection_id.to_string(),
            database: database.to_string(),
            schema: None,
            table_name: None,
            table_references: Vec::new(),
            column_name: None,
            column_names: Vec::new(),
            reference_type: None,
            database_type: None,
            driver_profile: None,
            column_name_separator: None,
            table_name_separator: None,
            include_table_schema: None,
        }
    }

    /// The names a column drag carries (`columnNames`, else the single `columnName`).
    pub fn dragged_column_names(&self) -> Vec<String> {
        if !self.column_names.is_empty() {
            self.column_names.clone()
        } else {
            self.column_name.clone().into_iter().collect()
        }
    }

    /// `tableReferenceDragLabel`: the chip's text: up to three names, else the first two and a count.
    pub fn chip_label(&self, many: impl Fn(&str, usize) -> String) -> String {
        let join = |names: &[String]| -> String {
            if names.len() <= 3 {
                names.join(", ")
            } else {
                many(&names[..2].join(", "), names.len())
            }
        };
        if self.reference_type == Some(ReferenceType::Column) {
            return join(&self.dragged_column_names());
        }
        let tables: Vec<String> = if self.table_references.is_empty() {
            self.table_name.clone().into_iter().collect()
        } else {
            self.table_references.iter().map(|entry| entry.table_name.clone()).collect()
        };
        // `tableNames.length <= 3` also covers a database reference (no names): an empty label.
        join(&tables)
    }
}

/// `COLUMN_NAME_COPY_SEPARATOR_VALUES`; an unknown name is not a separator.
pub fn separator_text(name: &str) -> Option<&'static str> {
    match name {
        "tab" => Some("\t"),
        "comma" => Some(","),
        "newline" => Some("\n"),
        "comma-newline" => Some(",\n"),
        _ => None,
    }
}

/// `TableReferenceInsertOptions` plus the column-separator fallback (`loadColumnNameCopySeparator`).
#[derive(Clone, Debug, Default)]
pub struct InsertOptions {
    pub table_name_separator: Option<String>,
    pub include_table_schema: Option<bool>,
    pub column_name_separator: Option<String>,
    /// `loadColumnNameCopySeparator()`: the grid's remembered copy separator; `tab` when unset.
    pub column_fallback: Option<String>,
}

fn is_separator_name(name: &Option<String>) -> Option<String> {
    name.clone().filter(|name| separator_text(name).is_some())
}

/// `createTableReferencePayload` for a row, as `tableReferenceDragPayload` builds it (the single
/// table / view / materialized view, database and column cases; `selected_columns` are the column
/// names `resolveSidebarColumnDragNames` yields, `table_targets` the tables
/// `resolveSidebarTableCopyTargets` yields, both from the tree selection).
#[allow(clippy::too_many_arguments)]
pub fn payload_for_node(
    node: &TreeNode,
    database_type: Option<DatabaseType>,
    driver_profile: Option<&str>,
    copy_separator: &str,
    include_schema: bool,
    selected_columns: &[String],
    table_targets: &[(Option<String>, String)],
) -> Option<TableReferencePayload> {
    if !can_drag(node) {
        return None;
    }
    let connection_id = node.connection_id.as_deref()?;
    let database = node.database.as_deref()?;
    let mut payload = TableReferencePayload::new(connection_id, database);
    payload.database_type = database_type;
    payload.driver_profile = driver_profile.map(str::to_string).filter(|profile| !profile.is_empty());
    match node.node_type.as_str() {
        "database" => {
            payload.reference_type = Some(ReferenceType::Database);
            Some(payload)
        }
        "column" => {
            let names: Vec<String> = selected_columns
                .iter()
                .map(|name| js::trim(name).to_string())
                .filter(|name| !name.is_empty())
                .collect();
            if names.is_empty() {
                return None;
            }
            payload.reference_type = Some(ReferenceType::Column);
            payload.column_names = names;
            payload.schema = node.schema.clone().filter(|schema| !schema.is_empty());
            // Column drags carry no driver profile (`createColumnReferencePayload` options).
            payload.driver_profile = None;
            payload.column_name_separator =
                Some(copy_separator.to_string()).filter(|name| separator_text(name).is_some());
            Some(payload)
        }
        _ => {
            payload.reference_type = Some(ReferenceType::Table);
            if table_targets.len() > 1 {
                payload.table_references = table_targets
                    .iter()
                    .filter(|(_, name)| !js::trim(name).is_empty())
                    .map(|(schema, name)| TableReferenceEntry {
                        schema: schema.clone().filter(|schema| !schema.is_empty()),
                        table_name: js::trim(name).to_string(),
                    })
                    .collect();
                payload.table_name_separator =
                    Some(copy_separator.to_string()).filter(|name| separator_text(name).is_some());
                payload.include_table_schema = include_schema.then_some(true);
                return (!payload.table_references.is_empty()).then_some(payload);
            }
            payload.table_name = Some(node.label.clone());
            payload.schema = node.schema.clone().filter(|schema| !schema.is_empty());
            if include_schema {
                payload.include_table_schema = Some(true);
                payload.table_name_separator =
                    Some(copy_separator.to_string()).filter(|name| separator_text(name).is_some());
            }
            Some(payload)
        }
    }
}

/// `canDragTableReference` (TreeItem.vue :1222-1228), without `props.referenceDragDisabled`.
pub fn can_drag(node: &TreeNode) -> bool {
    if node.connection_id.as_deref().is_none_or(str::is_empty) {
        return false;
    }
    match &node.node_type {
        NodeType::Database => node.database.as_deref().is_some_and(|database| !js::trim(database).is_empty()),
        other => {
            if node.database.is_none() {
                return false;
            }
            match other.as_str() {
                "table" | "view" | "materialized_view" => true,
                "column" => node.table_name.as_deref().is_some_and(|name| !name.is_empty()),
                _ => false,
            }
        }
    }
}

fn normalize_names(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(|name| js::trim(name).to_string()).unwrap_or_default())
            .filter(|name| !name.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

fn normalize_entries(value: Option<&Value>) -> Vec<TableReferenceEntry> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let object = item.as_object()?;
            let table_name = object.get("tableName").and_then(Value::as_str).map(|name| js::trim(name).to_string())?;
            if table_name.is_empty() {
                return None;
            }
            let schema = object.get("schema").and_then(Value::as_str).filter(|schema| !schema.is_empty());
            Some(TableReferenceEntry { schema: schema.map(str::to_string), table_name })
        })
        .collect()
}

/// `applyOptionalReferenceMeta`.
fn apply_meta(payload: &mut TableReferencePayload, source: &Value) {
    if let Some(schema) = source.get("schema").and_then(Value::as_str).filter(|schema| !schema.is_empty()) {
        payload.schema = Some(schema.to_string());
    }
    if let Some(kind) = source.get("databaseType").and_then(Value::as_str).filter(|kind| !kind.is_empty()) {
        if let Ok(db_type) = serde_json::from_value::<DatabaseType>(Value::String(kind.to_string())) {
            payload.database_type = Some(db_type);
        }
    }
    if let Some(profile) = source.get("driverProfile").and_then(Value::as_str).filter(|profile| !profile.is_empty()) {
        payload.driver_profile = Some(profile.to_string());
    }
    if let Some(name) =
        source.get("columnNameSeparator").and_then(Value::as_str).filter(|n| separator_text(n).is_some())
    {
        payload.column_name_separator = Some(name.to_string());
    }
    if let Some(name) = source.get("tableNameSeparator").and_then(Value::as_str).filter(|n| separator_text(n).is_some())
    {
        payload.table_name_separator = Some(name.to_string());
    }
    if source.get("includeTableSchema") == Some(&Value::Bool(true)) {
        payload.include_table_schema = Some(true);
    }
}

/// `parseTableReferencePayload`: `None` for anything that is not a payload.
pub fn parse_table_reference_payload(value: Option<&str>) -> Option<TableReferencePayload> {
    let text = value.filter(|text| !text.is_empty())?;
    let parsed: Value = serde_json::from_str(text).ok()?;
    let object = parsed.as_object()?;
    if object.get("kind").and_then(Value::as_str) != Some("dbx-table-reference") {
        return None;
    }
    let connection_id = object.get("connectionId").and_then(Value::as_str).filter(|id| !id.is_empty())?;
    let database = object.get("database").and_then(Value::as_str)?;
    let reference_type = object.get("referenceType").and_then(Value::as_str);
    let mut payload = TableReferencePayload::new(connection_id, database);
    if reference_type == Some("database") {
        payload.reference_type = Some(ReferenceType::Database);
        if let Some(kind) = object.get("databaseType").and_then(Value::as_str).filter(|kind| !kind.is_empty()) {
            payload.database_type = serde_json::from_value(Value::String(kind.to_string())).ok();
        }
        payload.driver_profile =
            object.get("driverProfile").and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_string);
        return Some(payload);
    }
    let table_name = object.get("tableName").and_then(Value::as_str).filter(|name| !name.is_empty());
    let column_names = normalize_names(object.get("columnNames"));
    if !column_names.is_empty() && (reference_type == Some("column") || table_name.is_none()) {
        payload.reference_type = Some(ReferenceType::Column);
        payload.column_names = column_names;
        apply_meta(&mut payload, &parsed);
        return Some(payload);
    }
    let table_references = normalize_entries(object.get("tableReferences"));
    if table_references.len() > 1 {
        payload.reference_type = Some(ReferenceType::Table);
        payload.table_references = table_references;
        apply_meta(&mut payload, &parsed);
        return Some(payload);
    }
    let table_name = table_name?;
    let column_name = object.get("columnName").and_then(Value::as_str).filter(|name| !name.is_empty());
    let is_column = reference_type == Some("column") || column_name.is_some() || !column_names.is_empty();
    payload.table_name = Some(table_name.to_string());
    if is_column {
        payload.reference_type = Some(ReferenceType::Column);
        if !column_names.is_empty() {
            payload.column_names = column_names;
        } else if let Some(name) = column_name {
            payload.column_name = Some(name.to_string());
        } else {
            return None;
        }
    }
    apply_meta(&mut payload, &parsed);
    Some(payload)
}

/// `hasTableReferencePayloadType`: the exact MIME type among `types`.
pub fn has_table_reference_type<'a>(types: impl IntoIterator<Item = &'a str>) -> bool {
    types.into_iter().any(|kind| kind == TABLE_REFERENCE_MIME)
}

const BACKTICK_TYPES: &[&str] = &[
    "mysql",
    "clickhouse",
    "hive",
    "argo",
    "kyuubi",
    "impala",
    "spark",
    "databricks",
    "databend",
    "tdengine",
    "access",
    "doris",
    "starrocks",
    "goldendb",
];
const DOUBLE_QUOTE_TYPES: &[&str] = &["postgres", "gaussdb", "opengauss"];

/// `quoteColumnReferenceName`: a column name is quoted only when it needs it.
fn quote_column_name(db: Option<DatabaseType>, name: &str) -> String {
    let kind = db.map(DatabaseType::as_str);
    if kind.is_some_and(|kind| BACKTICK_TYPES.contains(&kind)) {
        return if requires_mysql_quote(name, None) {
            format!("`{}`", name.replace('`', "``"))
        } else {
            name.to_string()
        };
    }
    if kind.is_some_and(|kind| DOUBLE_QUOTE_TYPES.contains(&kind)) {
        return if requires_postgres_quote(name, None) {
            format!("\"{}\"", name.replace('"', "\"\""))
        } else {
            name.to_string()
        };
    }
    if kind == Some("sqlserver") {
        return if requires_postgres_quote(name, None) {
            format!("[{}]", name.replace(']', "]]"))
        } else {
            name.to_string()
        };
    }
    if requires_mysql_quote(name, None) {
        quote_table_identifier(db, name)
    } else {
        name.to_string()
    }
}

fn separator_value(payload: &TableReferencePayload, options: &InsertOptions, column: bool) -> &'static str {
    let (from_payload, from_options, fallback) = if column {
        (
            &payload.column_name_separator,
            &options.column_name_separator,
            options.column_fallback.clone().unwrap_or_else(|| "tab".to_string()),
        )
    } else {
        (&payload.table_name_separator, &options.table_name_separator, "comma".to_string())
    };
    let name = is_separator_name(from_options).or_else(|| is_separator_name(from_payload)).unwrap_or(fallback);
    separator_text(&name).unwrap_or(if column { "\t" } else { "," })
}

/// `tableReferenceInsertText(payload, fallbackDatabaseType, options)`.
pub fn table_reference_insert_text(
    payload: &TableReferencePayload,
    fallback_database_type: Option<DatabaseType>,
    options: &InsertOptions,
) -> String {
    let db = payload.database_type.or(fallback_database_type);
    if payload.reference_type == Some(ReferenceType::Database) {
        return quote_table_identifier(db, &payload.database);
    }
    let column_names = payload.dragged_column_names();
    if payload.reference_type == Some(ReferenceType::Column) && !column_names.is_empty() {
        let separator = separator_value(payload, options, true);
        return column_names.iter().map(|name| quote_column_name(db, name)).collect::<Vec<_>>().join(separator);
    }
    let include_schema = payload.include_table_schema.or(options.include_table_schema).unwrap_or(false);
    let separator = separator_value(payload, options, false);
    let references: Vec<TableReferenceEntry> = if !payload.table_references.is_empty() {
        payload.table_references.clone()
    } else if let Some(name) = payload.table_name.as_deref().filter(|name| !name.is_empty()) {
        vec![TableReferenceEntry { schema: payload.schema.clone(), table_name: name.to_string() }]
    } else {
        Vec::new()
    };
    let qualify = |schema: Option<&str>, table: &str| {
        let mut table_options = TableTemplateOptions::new(db, table);
        table_options.driver_profile = payload.driver_profile.clone();
        table_options.schema = schema.map(str::to_string);
        table_options.database = Some(payload.database.clone());
        qualified_table_name(&table_options)
    };
    if references.len() > 1 || (references.len() == 1 && include_schema) {
        return references
            .iter()
            .map(|entry| {
                if include_schema {
                    qualify(entry.schema.as_deref(), &entry.table_name)
                } else {
                    entry.table_name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(separator);
    }
    let table_name =
        payload.table_name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| payload.database.clone());
    // `qualifiedTableName({databaseType, driverProfile, schema, tableName})`: no database.
    let mut table_options = TableTemplateOptions::new(db, table_name);
    table_options.driver_profile = payload.driver_profile.clone();
    table_options.schema = payload.schema.clone();
    qualified_table_name(&table_options)
}
