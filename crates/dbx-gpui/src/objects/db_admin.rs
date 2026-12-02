//! The pure decisions of the sidebar database and schema actions (P3.2 Task 7): which namespace a
//! connection row creates, which database properties a row edits, the rename maintenance database
//! and preflight, the comment loads, the SQLite attach names and the create-database plan.
//!
//! | piece | Vue |
//! |---|---|
//! | namespace creation | `databaseNamespaceCreation.ts:18-124` |
//! | property groups | `databasePropertyEditing.ts:19-117` |
//! | maintenance database | `objectRenameSql.ts:44-47` |
//! | preflight row | `RH:3142-3150` |
//! | comment SQL | `dbAdminSql.ts:358-378` (`DA`) |
//! | first cell by column | `resultColumnValue` `RH:3594-3608` |
//! | error hint | `createDatabaseErrorHints.ts:1-13` |
//! | attach names | `createDatabaseSql.ts:31-51` |
//! | plan SQL and step status | `databaseAuthorizationPlan.ts:210-250` (one step, ruling R6) |
//!
//! The charset metadata and collation helpers are P3.3's [`super::charset`].

use std::sync::LazyLock;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::types::QueryResult;
use regex::Regex;
use serde_json::Value;

use super::batch::StatementOutcome;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::tables::menu_cap;

/// `connectionNamespaceCreationTarget` (`databaseNamespaceCreation.ts:104-113`), with the connection
/// type the "attach" and "special" targets stand for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceCreation {
    /// `"database"`: the Create Database dialog.
    Database,
    /// `"schema"` (Dameng): the Create Schema dialog at connection level, run on `""`.
    Schema,
    /// `"attach"` on SQLite: the file picker, then `ATTACH DATABASE`.
    AttachSqlite,
    /// `"attach"` on DuckDB: "Create DuckDB file" (ruling R8: not in Lite).
    AttachDuckDb,
    /// `"special"` (MongoDB): P5.
    MongoDatabase,
}

/// `connectionNamespaceCreationTarget`: `None` for a read-only connection, a legacy MongoDB driver, an
/// in-memory or password-protected SQLite file, and every type the matrix defers. The matrix is the
/// generated `raw.createNamespace` / `raw.namespaceAttach` / `raw.namespaceSchema` gates the menu uses.
pub fn connection_namespace_creation(config: &ConnectionConfig) -> Option<NamespaceCreation> {
    if config.read_only {
        return None;
    }
    let db_type = config.db_type.as_str();
    let legacy_mongo = db_type == "mongodb"
        && matches!(
            config.driver_profile.as_deref().map(|profile| profile.trim().to_lowercase()).as_deref(),
            Some("mongodb-legacy" | "mongodb_legacy" | "legacy")
        );
    let memory_or_secret =
        db_type == "sqlite" && (config.host.trim().eq_ignore_ascii_case(":memory:") || !config.password.is_empty());
    if legacy_mongo || memory_or_secret || !menu_cap("raw.createNamespace", db_type) {
        return None;
    }
    Some(if menu_cap("raw.namespaceAttach", db_type) {
        if db_type == "duckdb" {
            NamespaceCreation::AttachDuckDb
        } else {
            NamespaceCreation::AttachSqlite
        }
    } else if menu_cap("raw.namespaceSchema", db_type) {
        NamespaceCreation::Schema
    } else if db_type == "mongodb" {
        NamespaceCreation::MongoDatabase
    } else {
        NamespaceCreation::Database
    })
}

/// `supportsCreateDatabaseCharset` of the frontend (`createDatabaseSql.ts:19-21`): whether the Create
/// Database dialog shows the charset and collation selects (`canSetCreateDatabaseCharset`, `RH:3502-3505`)
/// and the property editor keeps its charset group. Wider than the core builder's gate (Doris and
/// StarRocks are listed); the core builder still decides the SQL, as it does behind Vue.
pub fn shows_create_database_charset(db_type: &str, driver_profile: Option<&str>) -> bool {
    const TYPES: [&str; 4] = ["mysql", "doris", "starrocks", "goldendb"];
    const PROFILES: [&str; 7] = ["mysql", "mariadb", "tidb", "oceanbase", "doris", "starrocks", "custom_mysql"];
    TYPES.contains(&db_type)
        || driver_profile.is_some_and(|profile| PROFILES.contains(&profile.to_lowercase().as_str()))
}

/// `DatabasePropertyEditGroup` of a database row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabasePropertyGroup {
    CharsetCollation,
    DatabaseComment,
}

/// The `database` groups of `DATABASE_PROPERTY_EDITING_MATRIX` (`databasePropertyEditing.ts:19-102`),
/// keyed by `config.db_type`. Every other type is deferred.
fn property_groups_for(db_type: &str) -> &'static [DatabasePropertyGroup] {
    match db_type {
        "mysql" | "goldendb" => &[DatabasePropertyGroup::CharsetCollation],
        "postgres" | "gaussdb" | "kingbase" | "highgo" | "uxdb" | "vastbase" | "kwdb" | "yashandb" | "opengauss" => {
            &[DatabasePropertyGroup::DatabaseComment]
        }
        _ => &[],
    }
}

/// `editableDatabasePropertyGroups` (`databasePropertyEditing.ts:109-113`): a named database row of a
/// writable connection; the charset group only where the dialog offers charsets.
pub fn editable_database_property_groups(config: &ConnectionConfig, node: &TreeNode) -> Vec<DatabasePropertyGroup> {
    if node.node_type != NodeType::Database || node.database.as_deref().is_none_or(str::is_empty) || config.read_only {
        return Vec::new();
    }
    property_groups_for(config.db_type.as_str())
        .iter()
        .copied()
        .filter(|group| {
            *group != DatabasePropertyGroup::CharsetCollation
                || shows_create_database_charset(config.db_type.as_str(), config.driver_profile.as_deref())
        })
        .collect()
}

/// `databaseRenameMaintenanceDatabase` (`objectRenameSql.ts:44-47`): the configured database when it is
/// not the one renamed, else `postgres` (`template1` when `postgres` itself is renamed).
pub fn database_rename_maintenance_database(configured: Option<&str>, target: &str) -> String {
    match configured {
        Some(configured) if !configured.is_empty() && configured != target => configured.to_string(),
        _ if target == "postgres" => "template1".to_string(),
        _ => "postgres".to_string(),
    }
}

/// `supportsSchemaComment` (`DA:358-360`).
pub fn supports_schema_comment(db_type: Option<DatabaseType>) -> bool {
    db_type.is_some_and(|db_type| {
        ["postgres", "gaussdb", "kwdb", "kingbase", "highgo", "uxdb", "vastbase", "opengauss", "yashandb"]
            .contains(&db_type.as_str())
    })
}

/// `quoteSqlLiteral` (`DA:405-407`).
fn quote_sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// `buildGetDatabaseCommentSql` (`DA:366-371`).
pub fn build_get_database_comment_sql(db_type: Option<DatabaseType>, name: &str) -> Result<String, String> {
    if !supports_schema_comment(db_type) {
        return Err("Database comments are not supported by this database".to_string());
    }
    Ok([
        "SELECT pg_catalog.shobj_description(db.oid, 'pg_database') AS comment".to_string(),
        "FROM pg_catalog.pg_database db".to_string(),
        format!("WHERE db.datname = {};", quote_sql_literal(name)),
    ]
    .join("\n"))
}

/// `buildGetSchemaCommentSql` (`DA:373-378`).
pub fn build_get_schema_comment_sql(db_type: Option<DatabaseType>, name: &str) -> Result<String, String> {
    if !supports_schema_comment(db_type) {
        return Err("Schema comments are not supported by this database".to_string());
    }
    Ok([
        "SELECT d.description AS comment".to_string(),
        "FROM pg_catalog.pg_namespace n".to_string(),
        "LEFT JOIN pg_catalog.pg_description d ON d.objoid = n.oid AND d.objsubid = 0 AND d.classoid = 'pg_namespace'::regclass"
            .to_string(),
        format!("WHERE n.nspname = {};", quote_sql_literal(name)),
    ]
    .join("\n"))
}

/// The MySQL `information_schema.SCHEMATA` read of `loadDatabaseCharsetProperties` (`RH:3644`).
pub fn database_charset_properties_sql(name: &str) -> String {
    format!(
        "SELECT DEFAULT_CHARACTER_SET_NAME AS charset, DEFAULT_COLLATION_NAME AS collation FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = '{}';",
        name.replace('\'', "''")
    )
}

/// JavaScript `String(value)` of a result cell (`null` handled by the callers).
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

/// `resultColumnValue` (`RH:3594-3608`) for the array rows the backend returns: the first row's cell of
/// the first column named in `names` (any case), else the first cell; `""` for no row or a null cell.
pub fn result_column_value(result: &QueryResult, names: &[&str]) -> String {
    let Some(row) = result.rows.first() else { return String::new() };
    let lower: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
    let index = result.columns.iter().position(|column| lower.contains(&column.to_lowercase())).unwrap_or(0);
    match row.get(index) {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string(value),
    }
}

/// The rename preflight's one row (`build_rename_database_preflight_sql`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenamePreflight {
    pub active_connections: u64,
    pub prepared_transactions: u64,
    pub is_owner: bool,
}

/// `Number(value) || 0` for a count.
fn js_count(value: Option<&Value>) -> u64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.),
        Some(Value::String(text)) => {
            let text = text.trim();
            if text.is_empty() {
                0.
            } else {
                text.parse::<f64>().unwrap_or(0.)
            }
        }
        Some(Value::Bool(true)) => 1.,
        _ => 0.,
    };
    if number.is_finite() && number > 0. {
        number as u64
    } else {
        0
    }
}

/// `RH:3142-3150`: the counts and the owner flag by position. The owner flag is `true`, `"t"` or a
/// value whose text is `"true"`; no row reads as "not owner".
pub fn parse_rename_preflight(result: &QueryResult) -> RenamePreflight {
    let Some(row) = result.rows.first() else { return RenamePreflight::default() };
    let is_owner = match row.get(2) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text == "t" || text == "true",
        Some(other) => js_string(other) == "true",
        None => false,
    };
    RenamePreflight { active_connections: js_count(row.first()), prepared_transactions: js_count(row.get(1)), is_owner }
}

static MYSQL_ERROR_1044: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b1044\b").expect("regex"));
static MYSQL_ACCESS_DENIED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)access denied for user.*to database").expect("regex"));

/// `appendCreateDatabaseErrorHint` (`createDatabaseErrorHints.ts:9-13`): a MySQL access-denied failure
/// (error 1044, or the text without the code) gets `hint` once, after a blank line. `db_type` is the
/// connection's `db_type`.
pub fn append_create_database_error_hint(db_type: Option<&str>, message: &str, hint: &str) -> String {
    let denied = MYSQL_ERROR_1044.is_match(message) || MYSQL_ACCESS_DENIED.is_match(message);
    if db_type != Some("mysql") || !denied || message.contains(hint) {
        return message.to_string();
    }
    format!("{message}\n\n{hint}")
}

static ATTACH_NAME_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}_]+").expect("regex"));

/// `attachedDatabaseNameFromPath` (`createDatabaseSql.ts:31-39`): the file name without its last
/// extension, every run of characters other than letters, digits and `_` turned into `_`, outer `_`
/// trimmed; `fallback` when nothing is left.
pub fn attached_database_name_from_path(path: &str, fallback: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
    // `/\.[^.\\/]+$/`: the last dot with at least one character after it.
    let stem = match file.rfind('.') {
        Some(at) if at + 1 < file.len() => &file[..at],
        _ => file,
    };
    let trimmed = stem.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    // `/[^\p{L}\p{N}_]+/gu`: combining marks (Mn/Mc) are not letters, unlike `char::is_alphanumeric`.
    let normalized = ATTACH_NAME_RUN.replace_all(trimmed, "_");
    let normalized = normalized.trim_matches('_');
    if normalized.is_empty() {
        fallback.to_string()
    } else {
        normalized.to_string()
    }
}

/// `uniqueAttachedDatabaseName` (`createDatabaseSql.ts:41-51`): `base`, else the first free
/// `base_<n>` from 2, compared without case against the existing and reserved names.
pub fn unique_attached_database_name(base: &str, existing: &[String], reserved: &[&str]) -> String {
    let taken: std::collections::HashSet<String> = existing
        .iter()
        .map(|name| name.to_lowercase())
        .chain(reserved.iter().map(|name| name.to_lowercase()))
        .collect();
    if !taken.contains(&base.to_lowercase()) {
        return base.to_string();
    }
    (2u64..)
        .map(|index| format!("{base}_{index}"))
        .find(|candidate| !taken.contains(&candidate.to_lowercase()))
        .expect("a finite set leaves a free suffix")
}

/// `authorizationPlanSql` (`databaseAuthorizationPlan.ts:210-217`) of the one-step plan (ruling R6):
/// `create database <name>` on the connection scope.
pub fn create_database_plan_sql(name: &str, sql: &str) -> String {
    format!("-- create database {name} (connection scope)\n{sql}")
}

/// `AuthorizationStepResult.status` of the one step (no step can be skipped).
#[derive(Clone, Debug, PartialEq)]
pub enum StepStatus {
    Success,
    /// The message shown under the step.
    Failed(String),
}

/// `executeAuthorizationPlan` (`databaseAuthorizationPlan.ts:228-236`) for the outcomes of the step's
/// `executeMulti`: the first failed statement's message (`queryResultMessage`: its first cell, else
/// "Execution failed").
pub fn step_status(outcomes: &[StatementOutcome]) -> StepStatus {
    match outcomes.iter().find(|outcome| outcome.execution_error) {
        Some(failed) => StepStatus::Failed(failed.message.clone().unwrap_or_else(|| "Execution failed".to_string())),
        None => StepStatus::Success,
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::db_admin_sql::supports_database_rename;
    use serde_json::json;

    use super::*;

    fn config(value: Value) -> ConnectionConfig {
        let mut base = json!({
            "id": "c1", "name": "Conn", "db_type": "mysql", "host": "127.0.0.1", "port": 1,
            "username": "u", "password": "",
        });
        for (key, entry) in value.as_object().unwrap() {
            base[key] = entry.clone();
        }
        serde_json::from_value(base).unwrap()
    }

    fn typed(db_type: &str) -> ConnectionConfig {
        config(json!({ "db_type": db_type }))
    }

    fn database_row(database: Option<&str>) -> TreeNode {
        let mut node = TreeNode::new("c1:app", "app", NodeType::Database);
        node.connection_id = Some("c1".into());
        node.database = database.map(str::to_string);
        node
    }

    fn result(columns: &[&str], rows: Vec<Vec<Value>>) -> QueryResult {
        serde_json::from_value(json!({
            "columns": columns, "rows": rows, "affected_rows": 0, "execution_time_ms": 0,
        }))
        .unwrap()
    }

    const HINT: &str = "Use an account with GRANT OPTION to grant CREATE permission.";

    /// `createDatabaseErrorHints.spec.ts:8-13`.
    #[test]
    fn adds_guidance_for_mysql_error_1044() {
        let message = append_create_database_error_hint(
            Some("mysql"),
            "ERROR 1044 (42000): Access denied for user 'root'@'%' to database 'pro'",
            HINT,
        );
        assert!(message.contains("ERROR 1044"));
        assert!(message.contains(HINT));
        assert!(message.ends_with(&format!("\n\n{HINT}")));
    }

    /// `createDatabaseErrorHints.spec.ts:15-19`.
    #[test]
    fn recognizes_access_denied_without_the_code() {
        let message = append_create_database_error_hint(
            Some("mysql"),
            "Access denied for user 'app'@'%' to database 'pro'",
            HINT,
        );
        assert!(message.contains(HINT));
    }

    /// `createDatabaseErrorHints.spec.ts:21-24`.
    #[test]
    fn leaves_unrelated_and_non_mysql_errors() {
        assert_eq!(
            append_create_database_error_hint(
                Some("mysql"),
                "ERROR 1007: Can't create database; database exists",
                HINT
            ),
            "ERROR 1007: Can't create database; database exists"
        );
        assert_eq!(
            append_create_database_error_hint(Some("postgres"), "ERROR 1044: permission denied", HINT),
            "ERROR 1044: permission denied"
        );
        assert_eq!(append_create_database_error_hint(None, "ERROR 1044", HINT), "ERROR 1044");
    }

    /// `createDatabaseErrorHints.spec.ts:26-31`.
    #[test]
    fn does_not_append_the_hint_twice() {
        let original = format!("ERROR 1044: Access denied\n\n{HINT}");
        assert_eq!(append_create_database_error_hint(Some("mysql"), &original, HINT), original);
    }

    /// `createDatabaseSql.spec.ts:5-12`.
    #[test]
    fn reserved_aliases_move_to_the_next_suffix() {
        let base = attached_database_name_from_path("/tmp/temp.sqlite", "sqlite_database");
        assert_eq!(base, "temp");
        assert_eq!(unique_attached_database_name(&base, &["main".into()], &["main", "temp"]), "temp_2");
        assert_eq!(unique_attached_database_name("MAIN", &[], &["main", "temp"]), "MAIN_2");
    }

    /// `createDatabaseSql.spec.ts:14-16`.
    #[test]
    fn keeps_checking_existing_aliases_after_a_reserved_collision() {
        assert_eq!(
            unique_attached_database_name("temp", &["temp_2".into(), "temp_3".into()], &["main", "temp"]),
            "temp_4"
        );
        assert_eq!(unique_attached_database_name("analytics", &["main".into()], &["main", "temp"]), "analytics");
    }

    /// `attachedDatabaseNameFromPath` over the path shapes `sqliteNamespace.spec.ts` lists.
    #[test]
    fn attached_names_follow_the_file_name() {
        assert_eq!(attached_database_name_from_path("/tmp/app.sqlite", "sqlite_database"), "app");
        assert_eq!(attached_database_name_from_path("C:\\data\\app.db", "sqlite_database"), "app");
        assert_eq!(attached_database_name_from_path("./relative.db3", "sqlite_database"), "relative");
        assert_eq!(attached_database_name_from_path("/tmp/my sales-2024.v2.db", "x"), "my_sales_2024_v2");
        assert_eq!(attached_database_name_from_path("/tmp/__data__.db", "x"), "data");
        assert_eq!(attached_database_name_from_path("/tmp/数据.db", "x"), "数据");
        // Review A m5: combining marks are not `\p{L}`; Vue turns each run of them into `_`.
        // "हिंदी" = ह, ि (Mc), ं (Mn), द, ी (Mc).
        assert_eq!(attached_database_name_from_path("/data/हिंदी.db", "x"), "ह_द");
        // Thai "น้ำ" = น, ้ (Mn), ำ (Lo). Both expectations come from Vue's regex under Node.
        assert_eq!(attached_database_name_from_path("/data/น้ำ.db", "x"), "น_ำ");
        assert_eq!(attached_database_name_from_path("/tmp/.db", "sqlite_database"), "sqlite_database");
        assert_eq!(attached_database_name_from_path("/tmp/---.db", "sqlite_database"), "sqlite_database");
        assert_eq!(attached_database_name_from_path("/tmp/noext", "x"), "noext");
        assert_eq!(attached_database_name_from_path("/tmp/trailing.", "x"), "trailing");
        assert_eq!(attached_database_name_from_path("", "sqlite_database"), "sqlite_database");
    }

    /// `objectRenameSql.spec.ts:6-14`.
    #[test]
    fn maintenance_database_avoids_the_target() {
        assert_eq!(database_rename_maintenance_database(Some("admin"), "application"), "admin");
        assert_eq!(database_rename_maintenance_database(Some("application"), "application"), "postgres");
        assert_eq!(database_rename_maintenance_database(None, "application"), "postgres");
        assert_eq!(database_rename_maintenance_database(Some(""), "application"), "postgres");
        assert_eq!(database_rename_maintenance_database(Some("postgres"), "postgres"), "template1");
        assert_eq!(database_rename_maintenance_database(Some("template1"), "postgres"), "template1");
        assert!(supports_database_rename(Some(DatabaseType::Postgres)));
        assert!(!supports_database_rename(Some(DatabaseType::Yashandb)), "YashanDB does not rename databases");
    }

    /// `DATABASE_NAMESPACE_CREATION_MATRIX` and `connectionNamespaceCreationTarget`.
    #[test]
    fn namespace_creation_matrix() {
        assert_eq!(connection_namespace_creation(&typed("mysql")), Some(NamespaceCreation::Database));
        assert_eq!(connection_namespace_creation(&typed("postgres")), Some(NamespaceCreation::Database));
        assert_eq!(connection_namespace_creation(&typed("sqlserver")), Some(NamespaceCreation::Database));
        assert_eq!(connection_namespace_creation(&typed("dameng")), Some(NamespaceCreation::Schema));
        assert_eq!(connection_namespace_creation(&typed("duckdb")), Some(NamespaceCreation::AttachDuckDb));
        assert_eq!(connection_namespace_creation(&typed("mongodb")), Some(NamespaceCreation::MongoDatabase));
        let file = config(json!({ "db_type": "sqlite", "host": "/tmp/app.db" }));
        assert_eq!(connection_namespace_creation(&file), Some(NamespaceCreation::AttachSqlite));
        let memory = config(json!({ "db_type": "sqlite", "host": ":memory:" }));
        assert_eq!(connection_namespace_creation(&memory), None);
        let secret = config(json!({ "db_type": "sqlite", "host": "/tmp/app.db", "password": "pw" }));
        assert_eq!(connection_namespace_creation(&secret), None);
        let read_only = config(json!({ "db_type": "mysql", "read_only": true }));
        assert_eq!(connection_namespace_creation(&read_only), None);
        assert_eq!(connection_namespace_creation(&typed("oracle")), None);
        assert_eq!(connection_namespace_creation(&typed("uxdb")), None, "uxdb creates schemas on database rows only");
        let legacy = config(json!({ "db_type": "mongodb", "driver_profile": "mongodb-legacy" }));
        assert_eq!(connection_namespace_creation(&legacy), None);
    }

    /// `DATABASE_PROPERTY_EDITING_MATRIX` and `editableDatabasePropertyGroups`.
    #[test]
    fn property_groups() {
        let row = database_row(Some("app"));
        assert_eq!(editable_database_property_groups(&typed("mysql"), &row), [DatabasePropertyGroup::CharsetCollation]);
        assert_eq!(
            editable_database_property_groups(&typed("goldendb"), &row),
            [DatabasePropertyGroup::CharsetCollation]
        );
        assert_eq!(
            editable_database_property_groups(&typed("postgres"), &row),
            [DatabasePropertyGroup::DatabaseComment]
        );
        assert!(editable_database_property_groups(&typed("doris"), &row).is_empty());
        assert!(editable_database_property_groups(&typed("redshift"), &row).is_empty());
        let read_only = config(json!({ "db_type": "postgres", "read_only": true }));
        assert!(editable_database_property_groups(&read_only, &row).is_empty());
        assert!(editable_database_property_groups(&typed("postgres"), &database_row(None)).is_empty());
        let mut schema = database_row(Some("app"));
        schema.node_type = NodeType::Schema;
        assert!(editable_database_property_groups(&typed("postgres"), &schema).is_empty());
    }

    /// `RH:3142-3150`: the owner flag as PostgreSQL drivers report it.
    #[test]
    fn parse_rename_preflight_accepts_t_and_true() {
        let columns = ["active_connections", "prepared_transactions", "is_owner"];
        let parsed = parse_rename_preflight(&result(&columns, vec![vec![json!(2), json!("0"), json!("t")]]));
        assert_eq!(parsed, RenamePreflight { active_connections: 2, prepared_transactions: 0, is_owner: true });
        let parsed = parse_rename_preflight(&result(&columns, vec![vec![json!("3"), json!(1), json!(true)]]));
        assert_eq!(parsed, RenamePreflight { active_connections: 3, prepared_transactions: 1, is_owner: true });
        let parsed = parse_rename_preflight(&result(&columns, vec![vec![json!(0), json!(0), json!("true")]]));
        assert!(parsed.is_owner);
        let parsed = parse_rename_preflight(&result(&columns, vec![vec![json!(null), json!("x"), json!("f")]]));
        assert_eq!(parsed, RenamePreflight { active_connections: 0, prepared_transactions: 0, is_owner: false });
        let parsed = parse_rename_preflight(&result(&columns, vec![vec![json!(1), json!(0), json!(false)]]));
        assert!(!parsed.is_owner);
        assert_eq!(parse_rename_preflight(&result(&columns, Vec::new())), RenamePreflight::default());
    }

    /// `resultColumnValue` (`RH:3594-3608`).
    #[test]
    fn result_column_value_reads_the_named_column() {
        let charset = result(&["CHARSET", "COLLATION"], vec![vec![json!("latin1"), json!("latin1_bin")]]);
        assert_eq!(result_column_value(&charset, &["collation", "DEFAULT_COLLATION_NAME"]), "latin1_bin");
        assert_eq!(result_column_value(&charset, &["charset"]), "latin1");
        assert_eq!(result_column_value(&charset, &["missing"]), "latin1", "the first cell");
        let comment = result(&["comment"], vec![vec![json!(null)]]);
        assert_eq!(result_column_value(&comment, &["comment"]), "");
        assert_eq!(result_column_value(&result(&["comment"], Vec::new()), &["comment"]), "");
        assert_eq!(result_column_value(&result(&["n"], vec![vec![json!(7)]]), &["n"]), "7");
    }

    /// `DA:358-378`.
    #[test]
    fn comment_sql_matches_vue() {
        assert_eq!(
            build_get_database_comment_sql(Some(DatabaseType::Postgres), "o'neil").unwrap(),
            "SELECT pg_catalog.shobj_description(db.oid, 'pg_database') AS comment\nFROM pg_catalog.pg_database db\nWHERE db.datname = 'o''neil';"
        );
        assert_eq!(
            build_get_schema_comment_sql(Some(DatabaseType::OpenGauss), "public").unwrap(),
            "SELECT d.description AS comment\nFROM pg_catalog.pg_namespace n\nLEFT JOIN pg_catalog.pg_description d ON d.objoid = n.oid AND d.objsubid = 0 AND d.classoid = 'pg_namespace'::regclass\nWHERE n.nspname = 'public';"
        );
        assert_eq!(
            build_get_schema_comment_sql(Some(DatabaseType::Mysql), "x"),
            Err("Schema comments are not supported by this database".to_string())
        );
        assert!(build_get_database_comment_sql(None, "x").is_err());
    }

    /// The plan text and the step status of the one-step plan (R6).
    #[test]
    fn plan_sql_and_step_status() {
        assert_eq!(
            create_database_plan_sql("shop", "CREATE DATABASE `shop`;"),
            "-- create database shop (connection scope)\nCREATE DATABASE `shop`;"
        );
        let ok = StatementOutcome { statement_index: Some(0), execution_error: false, message: None };
        assert_eq!(step_status(std::slice::from_ref(&ok)), StepStatus::Success);
        let failed =
            StatementOutcome { statement_index: Some(0), execution_error: true, message: Some("denied".into()) };
        assert_eq!(step_status(&[ok.clone(), failed]), StepStatus::Failed("denied".into()));
        let bare = StatementOutcome { statement_index: None, execution_error: true, message: None };
        assert_eq!(step_status(&[bare]), StepStatus::Failed("Execution failed".into()));
        assert_eq!(step_status(&[]), StepStatus::Success);
    }

    /// `supportsCreateDatabaseCharset` of the frontend (`createDatabaseSql.ts:19-21`).
    #[test]
    fn charset_selects_follow_the_frontend_gate() {
        assert!(shows_create_database_charset("mysql", None));
        assert!(shows_create_database_charset("doris", None));
        assert!(shows_create_database_charset("postgres", Some("MariaDB")));
        assert!(!shows_create_database_charset("postgres", None));
        assert!(!shows_create_database_charset("sqlserver", Some("custom")));
    }
}
