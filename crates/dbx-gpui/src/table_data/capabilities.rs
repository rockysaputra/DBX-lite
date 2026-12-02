//! Table-data editing capabilities: `lib/database/databaseTableDataCapabilities.ts` (`TC`) and
//! the helpers of `lib/table/tableEditing.ts` (`TE`). Pure functions over `Option<DatabaseType>`
//! (Vue's `DatabaseType | undefined`); replayed against `tests/fixtures/edit-parity.json`.

use dbx_core::db::{ColumnInfo, IndexInfo};
use dbx_core::models::connection::DatabaseType;

/// `DBX_ROWID_COLUMN` (`TE:4`).
pub const DBX_ROWID_COLUMN: &str = "__DBX_ROWID";
/// `DBX_NEO4J_ELEMENT_ID_COLUMN` (`TE:5`).
pub const DBX_NEO4J_ELEMENT_ID_COLUMN: &str = "__DBX_ELEMENT_ID";
/// `DBX_TDENGINE_TBNAME_COLUMN` (`TE:6`).
pub const DBX_TDENGINE_TBNAME_COLUMN: &str = "tbname";

/// `SyntheticEditKey` (`TC:4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyntheticKey {
    OracleRowid,
    XuguRowid,
    Neo4jElementId,
}

impl SyntheticKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OracleRowid => "oracle-rowid",
            Self::XuguRowid => "xugu-rowid",
            Self::Neo4jElementId => "neo4j-element-id",
        }
    }
}

/// `TableDataCapability` (`TC:6-15`); the optional Vue flags read `false` when absent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableDataCapability {
    pub insert: bool,
    pub update_requires_primary_key: bool,
    pub delete_requires_primary_key: bool,
    pub keyless_row_predicate: bool,
    pub requires_transactional_table_for_existing_rows: bool,
    pub existing_rows_readonly: bool,
    pub transaction: bool,
    pub readonly: bool,
}

/// `DEFAULT_TABLE_DATA_CAPABILITY` (`TC:24-31`).
const DEFAULT: TableDataCapability = TableDataCapability {
    insert: false,
    update_requires_primary_key: true,
    delete_requires_primary_key: true,
    keyless_row_predicate: false,
    requires_transactional_table_for_existing_rows: false,
    existing_rows_readonly: false,
    transaction: true,
    readonly: false,
};

/// `NAVICAT_STYLE_TABLE_DATA_CAPABILITY` (`TC:33-40`).
const NAVICAT: TableDataCapability = TableDataCapability {
    insert: true,
    update_requires_primary_key: false,
    delete_requires_primary_key: false,
    keyless_row_predicate: true,
    requires_transactional_table_for_existing_rows: false,
    existing_rows_readonly: false,
    transaction: true,
    readonly: false,
};

/// `NAVICAT_STYLE_TABLE_DATA_TYPES` (`TC:48-91`).
const NAVICAT_STYLE_TYPES: &[&str] = &[
    "mysql",
    "manticoresearch",
    "postgres",
    "sqlite",
    "rqlite",
    "turso",
    "cloudflare-d1",
    "duckdb",
    "sqlserver",
    "oracle",
    "doris",
    "starrocks",
    "redshift",
    "dameng",
    "gaussdb",
    "kwdb",
    "kingbase",
    "highgo",
    "uxdb",
    "vastbase",
    "goldendb",
    "yashandb",
    "databricks",
    "saphana",
    "teradata",
    "vertica",
    "firebird",
    "exasol",
    "opengauss",
    "questdb",
    "oceanbase-oracle",
    "gbase",
    "access",
    "h2",
    "snowflake",
    "db2",
    "informix",
    "bigquery",
    "spanner",
    "sundb",
    "oscar",
    "databend",
];

const fn cap(
    insert: bool,
    update_requires_primary_key: bool,
    delete_requires_primary_key: bool,
    keyless_row_predicate: bool,
    requires_transactional_table_for_existing_rows: bool,
    existing_rows_readonly: bool,
    transaction: bool,
    readonly: bool,
) -> TableDataCapability {
    TableDataCapability {
        insert,
        update_requires_primary_key,
        delete_requires_primary_key,
        keyless_row_predicate,
        requires_transactional_table_for_existing_rows,
        existing_rows_readonly,
        transaction,
        readonly,
    }
}

fn name(db: Option<DatabaseType>) -> Option<&'static str> {
    db.map(DatabaseType::as_str)
}

/// `getDatabaseCapability(dbType).tableData` (`TC:245-258`): the override's `tableData` replaces
/// the defaults key by key; an override object lists every flag it sets (absent = the default).
pub fn table_data_capability(db: Option<DatabaseType>) -> TableDataCapability {
    let db = name(db);
    let base = match db {
        Some(db) if NAVICAT_STYLE_TYPES.contains(&db) => NAVICAT,
        _ => DEFAULT,
    };
    // `DATABASE_CAPABILITY_OVERRIDES` (`TC:93-240`). Flags an override omits keep `base`.
    match db {
        Some("kyuubi" | "impala") => cap(false, false, false, base.keyless_row_predicate, false, true, false, true),
        Some("hive" | "argo") => cap(true, false, false, true, true, base.existing_rows_readonly, false, base.readonly),
        Some("jdbc") => {
            cap(false, true, true, base.keyless_row_predicate, false, base.existing_rows_readonly, false, base.readonly)
        }
        Some("manticoresearch") => {
            cap(true, false, false, true, false, base.existing_rows_readonly, false, base.readonly)
        }
        Some("xugu") => cap(true, false, false, true, false, base.existing_rows_readonly, true, base.readonly),
        Some("trino" | "prestosql" | "clickhouse" | "tdengine") => {
            cap(true, true, true, base.keyless_row_predicate, false, base.existing_rows_readonly, false, base.readonly)
        }
        Some("influxdb" | "victoriametrics") => cap(false, false, true, false, false, true, false, true),
        _ => base,
    }
}

/// `getDatabaseCapability(dbType).syntheticKey` (`TC:150-165`).
pub fn synthetic_key(db: Option<DatabaseType>) -> Option<SyntheticKey> {
    match name(db) {
        Some("neo4j") => Some(SyntheticKey::Neo4jElementId),
        Some("oracle" | "oceanbase-oracle") => Some(SyntheticKey::OracleRowid),
        Some("xugu") => Some(SyntheticKey::XuguRowid),
        _ => None,
    }
}

/// `isViewTableType` (`TE:8-10`).
fn is_view(table_type: Option<&str>) -> bool {
    table_type.is_some_and(|t| t.to_uppercase().contains("VIEW"))
}

/// `isKnownOracleBaseTableType` (`TE:12-14`).
fn is_known_oracle_base_table(table_type: Option<&str>) -> bool {
    table_type.is_some_and(|t| t.trim().to_uppercase() == "TABLE")
}

/// `isTdengineStableTableType` (`TE:16-19`).
pub fn is_tdengine_stable_table_type(table_type: Option<&str>) -> bool {
    table_type.is_some_and(|t| matches!(t.trim().to_uppercase().as_str(), "STABLE" | "SUPER TABLE" | "SUPERTABLE"))
}

fn is_db(db: Option<DatabaseType>, expected: &str) -> bool {
    name(db) == Some(expected)
}

/// `editablePrimaryKeys` (`TE:21-30`).
pub fn editable_primary_keys(
    db: Option<DatabaseType>,
    columns: &[ColumnInfo],
    table_type: Option<&str>,
) -> Vec<String> {
    let primary_keys: Vec<String> =
        columns.iter().filter(|column| column.is_primary_key).map(|column| column.name.clone()).collect();
    if is_view(table_type) {
        return primary_keys;
    }
    if is_db(db, "tdengine") && !primary_keys.is_empty() && is_tdengine_stable_table_type(table_type) {
        return std::iter::once(DBX_TDENGINE_TBNAME_COLUMN.to_owned()).chain(primary_keys).collect();
    }
    match synthetic_key(db) {
        Some(SyntheticKey::OracleRowid) if primary_keys.is_empty() && is_known_oracle_base_table(table_type) => {
            vec![DBX_ROWID_COLUMN.to_owned()]
        }
        Some(SyntheticKey::XuguRowid) if primary_keys.is_empty() => vec![DBX_ROWID_COLUMN.to_owned()],
        Some(SyntheticKey::Neo4jElementId) if primary_keys.is_empty() => vec![DBX_NEO4J_ELEMENT_ID_COLUMN.to_owned()],
        _ => primary_keys,
    }
}

/// `editableRowIdentifierColumns` (`TE:32-38`): the primary keys, else the best unfiltered unique
/// index (primary first, then the fewest columns; a stable sort keeps the declaration order).
pub fn editable_row_identifier_columns(
    db: Option<DatabaseType>,
    columns: &[ColumnInfo],
    indexes: &[IndexInfo],
    table_type: Option<&str>,
) -> Vec<String> {
    let primary_keys = editable_primary_keys(db, columns, table_type);
    let oracle_row_id_fallback = synthetic_key(db) == Some(SyntheticKey::OracleRowid)
        && primary_keys.len() == 1
        && primary_keys[0].to_uppercase() == DBX_ROWID_COLUMN;
    if !primary_keys.is_empty() && !oracle_row_id_fallback {
        return primary_keys;
    }
    let mut candidates: Vec<&IndexInfo> = indexes
        .iter()
        .filter(|index| {
            index.filter.as_deref().is_none_or(str::is_empty)
                && !index.columns.is_empty()
                && (index.is_primary || index.is_unique)
        })
        .collect();
    candidates.sort_by(|left, right| {
        right.is_primary.cmp(&left.is_primary).then(left.columns.len().cmp(&right.columns.len()))
    });
    candidates.first().map(|index| index.columns.clone()).unwrap_or(primary_keys)
}

/// `isTableDataEditable` (`TE:40-46`).
pub fn is_table_data_editable(db: Option<DatabaseType>, primary_keys: &[String], table_type: Option<&str>) -> bool {
    if is_view(table_type) {
        return false;
    }
    let cap = table_data_capability(db);
    if cap.readonly {
        return false;
    }
    cap.insert || !primary_keys.is_empty()
}

/// `canInsertTableRows` (`TE:48-50`).
pub fn can_insert_rows(db: Option<DatabaseType>) -> bool {
    table_data_capability(db).insert
}

/// `supportsDataGridTransaction` (`TE:52-54`).
pub fn supports_grid_transaction(db: Option<DatabaseType>) -> bool {
    table_data_capability(db).transaction
}

/// `usesKeylessRowPredicate` (`TE:56-58`).
pub fn uses_keyless_row_predicate(db: Option<DatabaseType>) -> bool {
    table_data_capability(db).keyless_row_predicate
}

/// `canUseKeylessRowPredicate` (`TE:60-62`).
pub fn can_use_keyless_row_predicate(db: Option<DatabaseType>, primary_keys: &[String]) -> bool {
    primary_keys.is_empty() && uses_keyless_row_predicate(db)
}

/// `canEditExistingTableRows` (`TE:64-71`).
pub fn can_edit_existing_rows(
    db: Option<DatabaseType>,
    hive_transactional: Option<bool>,
    primary_keys: Option<&[String]>,
) -> bool {
    let cap = table_data_capability(db);
    if cap.readonly || cap.existing_rows_readonly {
        return false;
    }
    if cap.requires_transactional_table_for_existing_rows && hive_transactional != Some(true) {
        return false;
    }
    !(cap.update_requires_primary_key && primary_keys.is_some_and(<[String]>::is_empty))
}

/// `hasCompleteTdengineRowIdentity` (`TE:73-78`).
pub fn has_complete_tdengine_row_identity(
    db: Option<DatabaseType>,
    primary_keys: &[String],
    result_columns: &[Option<String>],
) -> bool {
    if !is_db(db, "tdengine") {
        return true;
    }
    if primary_keys.is_empty() {
        return false;
    }
    let available: Vec<String> = result_columns
        .iter()
        .flatten()
        .filter(|column| !column.is_empty())
        .map(|column| column.to_lowercase())
        .collect();
    primary_keys.iter().all(|key| available.contains(&key.to_lowercase()))
}

/// `canDeleteExistingTdengineRows` (`TE:80-84`).
pub fn can_delete_existing_tdengine_rows(db: Option<DatabaseType>, primary_keys: &[String]) -> bool {
    if !is_db(db, "tdengine") {
        return true;
    }
    primary_keys.iter().filter(|key| key.to_lowercase() != DBX_TDENGINE_TBNAME_COLUMN).count() <= 1
}

/// `usesSyntheticRowIdKey` (`TE:99-105`).
pub fn uses_synthetic_row_id_key(db: Option<DatabaseType>, primary_keys: &[String], table_type: Option<&str>) -> bool {
    if is_view(table_type) || primary_keys.len() != 1 {
        return false;
    }
    match synthetic_key(db) {
        Some(SyntheticKey::OracleRowid | SyntheticKey::XuguRowid) => primary_keys[0].to_uppercase() == DBX_ROWID_COLUMN,
        Some(SyntheticKey::Neo4jElementId) => primary_keys[0] == DBX_NEO4J_ELEMENT_ID_COLUMN,
        None => false,
    }
}

/// `shouldIncludeSyntheticRowId` (`TE:112-117`).
pub fn should_include_synthetic_row_id(
    db: Option<DatabaseType>,
    primary_keys: &[String],
    table_type: Option<&str>,
) -> bool {
    if is_view(table_type) {
        return false;
    }
    if synthetic_key(db) == Some(SyntheticKey::OracleRowid) && !is_known_oracle_base_table(table_type) {
        return false;
    }
    if uses_synthetic_row_id_key(db, primary_keys, table_type) {
        return true;
    }
    is_db(db, "xugu") && primary_keys.is_empty()
}

/// `isHiddenGridColumn` (`TE:119-122`).
pub fn is_hidden_grid_column(
    db: Option<DatabaseType>,
    column: &str,
    primary_keys: &[String],
    table_type: Option<&str>,
) -> bool {
    if is_db(db, "neo4j") && column == DBX_NEO4J_ELEMENT_ID_COLUMN {
        return true;
    }
    should_include_synthetic_row_id(db, primary_keys, table_type) && column.to_uppercase() == DBX_ROWID_COLUMN
}

/// `/\b<word>\b/i` over an optional `extra`.
fn extra_has_word(extra: Option<&str>, word: &str) -> bool {
    let Some(extra) = extra else { return false };
    let lower = extra.to_lowercase();
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    lower.match_indices(word).any(|(at, _)| {
        let before = lower[..at].chars().next_back().is_none_or(|c| !is_word(c));
        let after = lower[at + word.len()..].chars().next().is_none_or(|c| !is_word(c));
        before && after
    })
}

fn find_column<'a>(columns: &'a [ColumnInfo], column: &str) -> Option<&'a ColumnInfo> {
    let lower = column.to_lowercase();
    columns.iter().find(|info| info.name.to_lowercase() == lower)
}

/// `isTdengineExistingRowReadonlyColumn` (`TE:124-129`).
pub fn is_tdengine_existing_row_readonly_column(
    db: Option<DatabaseType>,
    column: &str,
    columns: &[ColumnInfo],
) -> bool {
    if !is_db(db, "tdengine") {
        return false;
    }
    if column.to_lowercase() == DBX_TDENGINE_TBNAME_COLUMN {
        return true;
    }
    find_column(columns, column).is_some_and(|info| info.is_primary_key || extra_has_word(info.extra.as_deref(), "tag"))
}

/// `isClickHouseExistingRowReadonlyColumn` (`TE:131-135`).
pub fn is_clickhouse_existing_row_readonly_column(
    db: Option<DatabaseType>,
    column: &str,
    primary_keys: &[String],
    columns: &[ColumnInfo],
) -> bool {
    if !is_db(db, "clickhouse") {
        return false;
    }
    let lower = column.to_lowercase();
    if primary_keys.iter().any(|key| key.to_lowercase() == lower) {
        return true;
    }
    find_column(columns, column).is_some_and(|info| extra_has_word(info.extra.as_deref(), "partition_key"))
}

/// Either existing-row read-only rule (TDengine or ClickHouse): the cell of an existing row
/// cannot be edited.
pub fn is_existing_row_readonly_column(
    db: Option<DatabaseType>,
    column: &str,
    primary_keys: &[String],
    columns: &[ColumnInfo],
) -> bool {
    is_tdengine_existing_row_readonly_column(db, column, columns)
        || is_clickhouse_existing_row_readonly_column(db, column, primary_keys, columns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(name: &str) -> Option<DatabaseType> {
        Some(serde_json::from_value(serde_json::json!(name)).expect("db type"))
    }

    #[test]
    fn capability_overrides_keep_unset_base_flags() {
        assert_eq!(table_data_capability(None), DEFAULT);
        assert_eq!(table_data_capability(db("mysql")), NAVICAT);
        let manticore = table_data_capability(db("manticoresearch"));
        assert!(manticore.insert && manticore.keyless_row_predicate && !manticore.transaction);
        let clickhouse = table_data_capability(db("clickhouse"));
        assert!(clickhouse.update_requires_primary_key && !clickhouse.keyless_row_predicate);
        assert!(table_data_capability(db("influxdb")).readonly);
        assert_eq!(synthetic_key(db("oceanbase-oracle")), Some(SyntheticKey::OracleRowid));
    }

    #[test]
    fn word_boundary_matches_vue_regex() {
        assert!(extra_has_word(Some("TAG"), "tag"));
        assert!(extra_has_word(Some("x tag y"), "tag"));
        assert!(!extra_has_word(Some("tags"), "tag"));
        assert!(!extra_has_word(Some("my_tag"), "tag"));
        assert!(extra_has_word(Some("partition_key sorting_key"), "partition_key"));
        assert!(!extra_has_word(None, "tag"));
    }
}
