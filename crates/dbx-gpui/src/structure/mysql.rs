//! MySQL table engine, table collation and auto-increment counter helpers
//! (`lib/table/mysqlTableEngine.ts` "MTE", `mysqlTableCollation.ts` "MTC",
//! `mysqlAutoIncrementCounter.ts` "MAC").

use dbx_core::db_admin_sql::{build_mysql_auto_increment_sql, MysqlAutoIncrementSqlOptions};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::types::QueryResult;
use serde_json::Value;

use super::draft::{js_trim, ColumnDraft};
use crate::objects::ops::supports_native_mysql_auto_increment;

/// `MYSQL_STORAGE_ENGINES_SQL` (MTE:15).
pub const MYSQL_STORAGE_ENGINES_SQL: &str = "SHOW ENGINES";

/// `mysqlUtf8Literal` (MTE:19-23): the name as a byte literal, so non-ASCII names survive whatever
/// charset the session uses.
pub fn mysql_utf8_literal(v: &str) -> String {
    let hex: String = v.bytes().map(|byte| format!("{byte:02x}")).collect();
    format!("CONVERT(X'{hex}' USING utf8mb4)")
}

/// `mysqlTableEngineSql` (MTE:25-27).
pub fn mysql_table_engine_sql(database: &str, table: &str) -> String {
    [
        "SELECT ENGINE AS engine".to_string(),
        "FROM information_schema.TABLES".to_string(),
        format!("WHERE TABLE_SCHEMA = {}", mysql_utf8_literal(database)),
        format!("  AND TABLE_NAME = {}", mysql_utf8_literal(table)),
        "LIMIT 1".to_string(),
    ]
    .join("\n")
}

/// `columnIndex` (MTE:29-31): case-insensitive, trimmed header lookup; `None` for Vue's `-1`.
fn column_index(result: &QueryResult, name: &str) -> Option<usize> {
    result.columns.iter().position(|column| js_trim(column).to_lowercase() == name.to_lowercase())
}

/// `String(value).trim()` for one cell; null, missing and a missing column are `""` (MTE:33-37).
fn cell_text(result: &QueryResult, row: usize, index: Option<usize>) -> String {
    let Some(index) = index else { return String::new() };
    match result.rows.get(row).and_then(|cells| cells.get(index)) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => js_trim(text).to_string(),
        Some(other) => js_trim(&other.to_string()).to_string(),
    }
}

/// `MysqlTableEngineMetadata` (MTE:3-7). Vue's `currentEngine` is `table_engine` and
/// `defaultEngine` is `default_engine`; an `undefined` there is `""` here (every consumer tests truthiness).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MysqlTableEngineMetadata {
    pub engines: Vec<String>,
    pub default_engine: String,
    pub table_engine: String,
}

/// `parseMysqlTableEngineMetadata` (MTE:39-65).
pub fn parse_mysql_table_engine_metadata(
    engines: &QueryResult,
    table: Option<&QueryResult>,
) -> MysqlTableEngineMetadata {
    let engine_index = column_index(engines, "Engine");
    let support_index = column_index(engines, "Support");
    let mut list: Vec<String> = Vec::new();
    let mut default_engine = String::new();
    let mut seen = std::collections::HashSet::new();

    for row in 0..engines.rows.len() {
        let engine = cell_text(engines, row, engine_index);
        let support = cell_text(engines, row, support_index).to_uppercase();
        if engine.is_empty() || (support != "YES" && support != "DEFAULT") {
            continue;
        }
        if seen.insert(engine.to_lowercase()) {
            list.push(engine.clone());
        }
        if support == "DEFAULT" {
            default_engine = engine;
        }
    }

    let mut table_engine = String::new();
    if let Some(table) = table {
        table_engine = cell_text(table, 0, column_index(table, "engine"));
        if !table_engine.is_empty() && !seen.contains(&table_engine.to_lowercase()) {
            list.insert(0, table_engine.clone());
        }
    }

    MysqlTableEngineMetadata { engines: list, default_engine, table_engine }
}

/// `MysqlTableEngineDraft` (MTE:9-12).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MysqlTableEngineDraft {
    pub value: String,
    pub original_value: String,
}

/// `mysqlTableEngineDraft` (MTE:67-70): the server default for a new table, the table's own engine otherwise.
pub fn mysql_table_engine_draft(meta: &MysqlTableEngineMetadata, create_mode: bool) -> MysqlTableEngineDraft {
    let current = if create_mode {
        if meta.default_engine.is_empty() {
            meta.engines.first().cloned().unwrap_or_default()
        } else {
            meta.default_engine.clone()
        }
    } else {
        meta.table_engine.clone()
    };
    MysqlTableEngineDraft { value: current.clone(), original_value: current }
}

/// `refreshMysqlTableEngineDraft` (MTE:72-76): a dirty edit survives a refresh when `preserve`.
pub fn refresh_mysql_table_engine_draft(
    meta: &MysqlTableEngineMetadata,
    current: &MysqlTableEngineDraft,
    create_mode: bool,
    preserve: bool,
) -> MysqlTableEngineDraft {
    let server = mysql_table_engine_draft(meta, create_mode);
    if !preserve || current.value == current.original_value {
        return server;
    }
    MysqlTableEngineDraft { value: current.value.clone(), original_value: server.original_value }
}

/// `mysqlTableEngineSqlOption` (MTE:78-83): the engine to emit, `None` when unsupported, blank, or
/// (on an existing table) unchanged ignoring case.
pub fn mysql_table_engine_sql_option(d: &MysqlTableEngineDraft, create_mode: bool, supported: bool) -> Option<String> {
    let value = js_trim(&d.value);
    if !supported || value.is_empty() {
        return None;
    }
    if !create_mode && value.to_lowercase() == js_trim(&d.original_value).to_lowercase() {
        return None;
    }
    Some(value.to_string())
}

/// `supportsMysqlTableEngine` (MTE:85-88): native MySQL connections only (profile empty or `mysql`).
pub fn supports_mysql_table_engine(config: &ConnectionConfig) -> bool {
    supports_native_mysql_auto_increment(config.db_type, config.driver_profile.as_deref())
}

/// `mysqlTableCollationSql` (MTC:11-13).
pub fn mysql_table_collation_sql(database: &str, table: &str) -> String {
    [
        "SELECT TABLE_COLLATION AS table_collation".to_string(),
        "FROM information_schema.TABLES".to_string(),
        format!("WHERE TABLE_SCHEMA = {}", mysql_utf8_literal(database)),
        format!("  AND TABLE_NAME = {}", mysql_utf8_literal(table)),
        "LIMIT 1".to_string(),
    ]
    .join("\n")
}

/// `parseMysqlTableCollation` (MTC:16-22): `""` when the server reported nothing usable (NULL for views).
pub fn parse_mysql_table_collation(r: Option<&QueryResult>) -> String {
    let Some(result) = r else { return String::new() };
    cell_text(result, 0, column_index(result, "table_collation"))
}

/// `MysqlAutoIncrementCounterDraft` (MAC:5-8): `None` is the server's NULL (no counter).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MysqlAutoIncrementCounterDraft {
    pub value: Option<String>,
    pub original_value: Option<String>,
}

/// `mysqlAutoIncrementCounterDraft` (MAC:10-13). The value stays text: no numeric conversion.
pub fn mysql_auto_increment_counter_draft(v: Option<&str>) -> MysqlAutoIncrementCounterDraft {
    let current = v.map(str::to_string);
    MysqlAutoIncrementCounterDraft { value: current.clone(), original_value: current }
}

/// `refreshMysqlAutoIncrementCounterDraft` (MAC:15-19).
pub fn refresh_mysql_auto_increment_counter_draft(
    server: Option<&str>,
    current: &MysqlAutoIncrementCounterDraft,
    preserve: bool,
) -> MysqlAutoIncrementCounterDraft {
    let server_draft = mysql_auto_increment_counter_draft(server);
    if !preserve || current.value == current.original_value {
        return server_draft;
    }
    MysqlAutoIncrementCounterDraft { value: current.value.clone(), original_value: server_draft.original_value }
}

/// `canEditMysqlAutoIncrementCounter` (MAC:21-24): an existing native-MySQL table with a live
/// auto-increment column.
pub fn can_edit_mysql_auto_increment_counter(
    config: &ConnectionConfig,
    create_mode: bool,
    columns: &[ColumnDraft],
) -> bool {
    if create_mode || !supports_native_mysql_auto_increment(config.db_type, config.driver_profile.as_deref()) {
        return false;
    }
    columns.iter().any(|column| !column.marked_for_drop && column.extra.auto_increment == Some(true))
}

/// `buildMysqlAutoIncrementCounterStatement` (MAC:34-40), synchronous: the Vue `buildSql` callback
/// is the core `build_mysql_auto_increment_sql`. `Ok(None)` when disabled, unchanged, or the
/// server metadata is missing (`original_value` or the database type); a core error is returned unchanged.
pub fn build_mysql_auto_increment_counter_statement(
    enabled: bool,
    draft: &MysqlAutoIncrementCounterDraft,
    db: Option<DatabaseType>,
    driver_profile: Option<&str>,
    schema: Option<&str>,
    table: &str,
) -> Result<Option<String>, String> {
    let (Some(database_type), Some(original), Some(value)) = (db, draft.original_value.as_ref(), draft.value.as_ref())
    else {
        return Ok(None);
    };
    if !enabled || value == original {
        return Ok(None);
    }
    build_mysql_auto_increment_sql(MysqlAutoIncrementSqlOptions {
        database_type: Some(database_type),
        driver_profile: driver_profile.map(str::to_string),
        schema: schema.map(str::to_string),
        table_name: table.to_string(),
        value: value.clone(),
    })
    .map(Some)
}
