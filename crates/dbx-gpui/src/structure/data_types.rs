//! Static data-type lists, aliases and the type split / combine / length helpers
//! (`lib/table/tableStructureEditorState.ts:63-650`, `:1129-1530`, "TSS"), plus the
//! TableStructureEditor constants that belong with them (`components/structure/TableStructureEditor.vue`
//! `:874`, `:884-960`, `:1549-1559`, "TSE").
//!
//! Ruling R6: lists are ported for the Q1 dialects only. dameng, manticoresearch, questdb, xugu,
//! duckdb and h2 (and every type that aliases to nothing) have an empty static list; the dynamic
//! `list_data_types` result still applies to them. Vue also has a static `postgres` list, so the
//! postgres family (and firebird) get it through the alias map, unlike the plan text that listed
//! them as empty.

use std::collections::HashMap;
use std::sync::LazyLock;

use dbx_core::models::connection::DatabaseType;
use regex::Regex;

use super::capabilities::StructureCaps;
use super::draft::{collapse_ws, is_js_space, js_slice, js_trim, regex, ColumnDraft};

// ---------------------------------------------------------------------------------------------
// Static type lists (TSS:63-446)
// ---------------------------------------------------------------------------------------------

/// `DATA_TYPE_OPTIONS.mysql` (TSS:64-115).
const MYSQL_TYPES: [&str; 50] = [
    "tinyint",
    "tinyint unsigned",
    "smallint",
    "smallint unsigned",
    "mediumint",
    "mediumint unsigned",
    "int",
    "int unsigned",
    "integer",
    "integer unsigned",
    "bigint",
    "bigint unsigned",
    "float",
    "double",
    "double precision",
    "real",
    "decimal",
    "numeric",
    "bit",
    "boolean",
    "bool",
    "serial",
    "char",
    "varchar",
    "tinytext",
    "text",
    "mediumtext",
    "longtext",
    "binary",
    "varbinary",
    "tinyblob",
    "blob",
    "mediumblob",
    "longblob",
    "enum",
    "set",
    "date",
    "datetime",
    "timestamp",
    "time",
    "year",
    "json",
    "geometry",
    "point",
    "linestring",
    "polygon",
    "multipoint",
    "multilinestring",
    "multipolygon",
    "geometrycollection",
];

/// `POSTGRES_SERIAL_PSEUDO_TYPES` (TSS:57).
const POSTGRES_SERIAL_PSEUDO_TYPES: [&str; 3] = ["smallserial", "serial", "bigserial"];

/// The base list inside `withPostgresArrayTypes([...])` (TSS:116-180).
const POSTGRES_BASE_TYPES: [&str; 61] = [
    "smallint",
    "int2",
    "integer",
    "int",
    "int4",
    "bigint",
    "int8",
    "smallserial",
    "serial",
    "bigserial",
    "decimal",
    "numeric",
    "real",
    "float",
    "float4",
    "double precision",
    "float8",
    "money",
    "boolean",
    "bool",
    "char",
    "character",
    "varchar",
    "character varying",
    "text",
    "bytea",
    "date",
    "time",
    "time without time zone",
    "time with time zone",
    "timetz",
    "timestamp",
    "timestamp without time zone",
    "timestamp with time zone",
    "timestamptz",
    "interval",
    "uuid",
    "json",
    "jsonb",
    "xml",
    "bit",
    "bit varying",
    "varbit",
    "tsvector",
    "tsquery",
    "cidr",
    "inet",
    "macaddr",
    "macaddr8",
    "point",
    "line",
    "lseg",
    "box",
    "path",
    "polygon",
    "circle",
    "int4range",
    "int8range",
    "numrange",
    "tsrange",
    "tstzrange",
];
/// The tail of the same list (TSS:178-179); kept apart only so the array literal stays readable.
const POSTGRES_TAIL_TYPES: [&str; 2] = ["daterange", "oid"];

/// `withPostgresArrayTypes` (TSS:59-61): the base list, then `type[]` for every non-serial type.
/// Built once; the array spellings are leaked so the list can be `&'static [&'static str]`.
static POSTGRES_TYPES: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let base: Vec<&'static str> = POSTGRES_BASE_TYPES.iter().chain(POSTGRES_TAIL_TYPES.iter()).copied().collect();
    let arrays: Vec<&'static str> = base
        .iter()
        .filter(|name| !POSTGRES_SERIAL_PSEUDO_TYPES.contains(name))
        .map(|name| &*Box::leak(format!("{name}[]").into_boxed_str()))
        .collect();
    base.into_iter().chain(arrays).collect()
});

/// `DATA_TYPE_OPTIONS.sqlite` / `rqlite` / `turso` (TSS:181-183).
const SQLITE_TYPES: [&str; 5] = ["integer", "real", "text", "blob", "numeric"];

/// `DATA_TYPE_OPTIONS.sqlserver` (TSS:184-219).
const SQLSERVER_TYPES: [&str; 34] = [
    "bit",
    "tinyint",
    "smallint",
    "int",
    "integer",
    "bigint",
    "decimal",
    "numeric",
    "float",
    "real",
    "money",
    "smallmoney",
    "char",
    "nchar",
    "varchar",
    "nvarchar",
    "text",
    "ntext",
    "date",
    "time",
    "datetime",
    "datetime2",
    "smalldatetime",
    "datetimeoffset",
    "timestamp",
    "binary",
    "varbinary",
    "image",
    "uniqueidentifier",
    "xml",
    "sql_variant",
    "hierarchyid",
    "geography",
    "geometry",
];

/// `DATA_TYPE_OPTIONS.oracle` (TSS:220-250).
const ORACLE_TYPES: [&str; 29] = [
    "number",
    "integer",
    "float",
    "binary_float",
    "binary_double",
    "char",
    "nchar",
    "varchar2",
    "nvarchar2",
    "clob",
    "nclob",
    "long",
    "date",
    "timestamp",
    "timestamp with time zone",
    "timestamp with local time zone",
    "interval year to month",
    "interval day to second",
    "raw",
    "long raw",
    "blob",
    "bfile",
    "boolean",
    "json",
    "vector",
    "rowid",
    "urowid",
    "xmltype",
    "sdo_geometry",
];

/// `DATA_TYPE_OPTIONS.clickhouse` (TSS:308-354).
const CLICKHOUSE_TYPES: [&str; 45] = [
    "Int8",
    "Int16",
    "Int32",
    "Int64",
    "Int128",
    "Int256",
    "UInt8",
    "UInt16",
    "UInt32",
    "UInt64",
    "UInt128",
    "UInt256",
    "Float16",
    "Float32",
    "Float64",
    "Decimal",
    "Decimal32",
    "Decimal64",
    "Decimal128",
    "Decimal256",
    "Bool",
    "String",
    "FixedString",
    "Date",
    "Date32",
    "DateTime",
    "DateTime64",
    "UUID",
    "IPv4",
    "IPv6",
    "Enum8",
    "Enum16",
    "Array",
    "Map",
    "Tuple",
    "Nested",
    "Nullable",
    "LowCardinality",
    "SimpleAggregateFunction",
    "AggregateFunction",
    "Point",
    "Ring",
    "Polygon",
    "MultiPolygon",
    "JSON",
];

/// `DATA_TYPE_OPTIONS.informix` (TSS:356-385).
const INFORMIX_TYPES: [&str; 28] = [
    "smallint",
    "integer",
    "int",
    "bigint",
    "int8",
    "serial",
    "serial8",
    "bigserial",
    "decimal",
    "numeric",
    "money",
    "smallfloat",
    "float",
    "real",
    "char",
    "varchar",
    "lvarchar",
    "nchar",
    "nvarchar",
    "text",
    "clob",
    "byte",
    "blob",
    "boolean",
    "date",
    "datetime year to second",
    "datetime year to fraction",
    "interval day to second",
];

/// `DATA_TYPE_OPTION_ALIASES` (TSS:448-473) resolved to a `DATA_TYPE_OPTIONS` key. Keys whose
/// target is `questdb`, `dameng`, `manticoresearch`, `xugu`, `duckdb` or `h2` have no static list (R6).
fn data_type_option_key(db: Option<DatabaseType>) -> &'static str {
    let Some(db) = db else { return "" };
    match db.as_str() {
        "doris" | "starrocks" | "goldendb" | "sundb" | "gbase" => "mysql",
        "oscar" | "oceanbase-oracle" | "iris" | "yashandb" => "oracle",
        "gaussdb" | "kwdb" | "opengauss" | "redshift" | "vertica" | "highgo" | "uxdb" | "vastbase" | "kingbase"
        | "firebird" => "postgres",
        "rqlite" | "turso" | "cloudflare-d1" => "sqlite",
        "access" => "h2",
        other => other,
    }
}

/// `getDataTypeOptions` (TSS:475-478) for the R6 subset and the aliases; `&[]` otherwise.
pub fn data_type_options(db: Option<DatabaseType>) -> &'static [&'static str] {
    match data_type_option_key(db) {
        "mysql" => &MYSQL_TYPES,
        "postgres" => POSTGRES_TYPES.as_slice(),
        "sqlite" => &SQLITE_TYPES,
        "sqlserver" => &SQLSERVER_TYPES,
        "oracle" => &ORACLE_TYPES,
        "clickhouse" => &CLICKHOUSE_TYPES,
        "informix" => &INFORMIX_TYPES,
        _ => &[],
    }
}

/// `mergeDataTypeOptions` (TSE:1549-1559): trim, drop empties, dedupe case-insensitively, keeping
/// the first spelling; `primary` first.
pub fn merge_data_type_options(primary: &[String], fallback: &[&str]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for option in primary.iter().map(String::as_str).chain(fallback.iter().copied()) {
        let trimmed = js_trim(option);
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_lowercase()) {
            result.push(trimmed.to_string());
        }
    }
    result
}

// ---------------------------------------------------------------------------------------------
// Split / combine (TSS:1129-1300)
// ---------------------------------------------------------------------------------------------

/// `{ baseType, params }` of `splitDataType` (TSS:1129).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataTypeParts {
    pub base_type: String,
    pub params: String,
}

static UNSIGNED_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)^(?:signed|unsigned|zerofill)(?:\s+(?:signed|unsigned|zerofill))*$"));
static XUGU_SPLIT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)^(TIME|TIMESTAMP)\s*\(([^()]*)\)\s+WITH\s+TIME\s+ZONE$"));
static XUGU_COMBINE: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^(TIME|TIMESTAMP)\s+WITH\s+TIME\s+ZONE$"));

/// `splitDataType` (TSS:1129-1142).
pub fn split_data_type(raw: &str) -> DataTypeParts {
    let trimmed = js_trim(raw);
    let chars: Vec<char> = trimmed.chars().collect();
    let Some(paren) = chars.iter().position(|&c| c == '(') else {
        return DataTypeParts { base_type: trimmed.to_string(), params: String::new() };
    };
    let close = chars.iter().rposition(|&c| c == ')').map_or(-1, |index| index as isize);
    let prefix = js_trim(&js_slice(&chars, 0, Some(paren as isize))).to_string();
    let params = js_trim(&js_slice(&chars, paren as isize + 1, Some(close))).to_string();
    let suffix = collapse_ws(js_trim(&js_slice(&chars, close + 1, None)));
    let base_type =
        if UNSIGNED_SUFFIX.is_match(&suffix) { js_trim(&format!("{prefix} {suffix}")).to_string() } else { prefix };
    DataTypeParts { base_type, params }
}

/// `splitDataTypeForDatabase` (TSS:1144-1155).
pub fn split_data_type_for_database(db: Option<DatabaseType>, raw: &str) -> DataTypeParts {
    if db == Some(DatabaseType::Xugu) {
        if let Some(caps) = XUGU_SPLIT.captures(js_trim(raw)) {
            return DataTypeParts {
                base_type: format!("{} WITH TIME ZONE", &caps[1]),
                params: js_trim(&caps[2]).to_string(),
            };
        }
    }
    split_data_type(raw)
}

/// `isMysqlEnumDataType` (TSS:480-482).
pub fn is_mysql_enum_data_type(db: Option<DatabaseType>, data_type: &str) -> bool {
    db == Some(DatabaseType::Mysql) && js_trim(&split_data_type(data_type).base_type).to_lowercase() == "enum"
}

/// `mysqlEnumDataType` (TSS:484-488).
pub fn mysql_enum_data_type(values: &[String]) -> String {
    let literals: Vec<String> =
        values.iter().map(|value| format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))).collect();
    format!("enum({})", literals.join(","))
}

/// `isMysqlCharacterDataType` (TSS:1222-1227).
pub fn is_mysql_character_data_type(data_type: &str) -> bool {
    const MYSQL_CHARACTER_DATA_TYPES: [&str; 8] =
        ["char", "varchar", "tinytext", "text", "mediumtext", "longtext", "enum", "set"];
    let normalized = collapse_ws(js_trim(&split_data_type(data_type).base_type)).to_lowercase();
    MYSQL_CHARACTER_DATA_TYPES.contains(&normalized.as_str())
}

const POSTGRES_TYPE_LENGTH_DISABLES: [&str; 44] = [
    "bigint",
    "int8",
    "bigserial",
    "serial8",
    "boolean",
    "bool",
    "box",
    "bytea",
    "cidr",
    "circle",
    "date",
    "double precision",
    "float",
    "float8",
    "inet",
    "integer",
    "int",
    "int4",
    "json",
    "jsonb",
    "line",
    "lseg",
    "macaddr",
    "macaddr8",
    "money",
    "path",
    "pg_lsn",
    "pg_snapshot",
    "point",
    "polygon",
    "real",
    "float4",
    "smallint",
    "int2",
    "smallserial",
    "serial2",
    "serial",
    "serial4",
    "text",
    "tsquery",
    "tsvector",
    "txid_snapshot",
    "uuid",
    "xml",
];
const ORACLE_LIKE_TYPE_LENGTH_DISABLES: [&str; 19] = [
    "binary_double",
    "binary_float",
    "bigint",
    "boolean",
    "bool",
    "byte",
    "date",
    "double",
    "double precision",
    "float",
    "integer",
    "int",
    "long",
    "long raw",
    "nclob",
    "real",
    "smallint",
    "text",
    "tinyint",
];
const XUGU_EXTRA_TYPE_LENGTH_DISABLES: [&str; 10] =
    ["blob", "clob", "datetime", "datetime with time zone", "guid", "json", "longint", "rowid", "short", "xml"];
const SQLSERVER_TYPE_LENGTH_DISABLES: [&str; 19] = [
    "bigint",
    "bit",
    "date",
    "datetime",
    "image",
    "int",
    "integer",
    "money",
    "ntext",
    "real",
    "smalldatetime",
    "smallint",
    "smallmoney",
    "sql_variant",
    "text",
    "timestamp",
    "tinyint",
    "uniqueidentifier",
    "xml",
];

fn is_postgres_length_family(db: Option<DatabaseType>) -> bool {
    use DatabaseType::*;
    matches!(db, Some(Postgres | Gaussdb | Kwdb | OpenGauss | Highgo | Uxdb | Vastbase | Kingbase))
}

/// `isMysqlLikeStructureType` (TSS:1341-1343).
fn is_mysql_like_structure_type(db: Option<DatabaseType>) -> bool {
    use DatabaseType::*;
    matches!(db, Some(Mysql | Doris | StarRocks | Goldendb | Sundb | Databend))
}

/// `isOracleLikeStructureType` (TSS:1345-1347).
fn is_oracle_like_structure_type(db: Option<DatabaseType>) -> bool {
    use DatabaseType::*;
    matches!(db, Some(Oracle | Dameng | OceanbaseOracle | Iris | Yashandb | Xugu))
}

/// `isDataTypeLengthDisabled` (TSS:1442-1465).
pub fn is_data_type_length_disabled(db: Option<DatabaseType>, base_type: &str) -> bool {
    let key = js_trim(base_type).to_lowercase();
    let key = key.as_str();
    match db {
        Some(DatabaseType::Questdb) => key != "geohash" && key != "decimal",
        Some(DatabaseType::ManticoreSearch) => key != "bit" && key != "float_vector",
        _ if is_postgres_length_family(db) => key.ends_with("[]") || POSTGRES_TYPE_LENGTH_DISABLES.contains(&key),
        Some(DatabaseType::Xugu) => {
            key.ends_with("[]")
                || key.starts_with("interval ")
                || ORACLE_LIKE_TYPE_LENGTH_DISABLES.contains(&key)
                || XUGU_EXTRA_TYPE_LENGTH_DISABLES.contains(&key)
        }
        _ if is_oracle_like_structure_type(db) => ORACLE_LIKE_TYPE_LENGTH_DISABLES.contains(&key),
        Some(DatabaseType::SqlServer) => SQLSERVER_TYPE_LENGTH_DISABLES.contains(&key),
        _ if is_mysql_like_structure_type(db) => key == "enum" || key == "set",
        _ => false,
    }
}

/// `isTemporalPrecisionType` (TSS:1296-1328).
fn is_temporal_precision_type(db: Option<DatabaseType>, base_type: &str) -> bool {
    use DatabaseType::*;
    let normalized = collapse_ws(js_trim(base_type)).to_lowercase();
    let types: &[&str] = match db {
        Some(Mysql | Doris | StarRocks | Goldendb | Sundb) => &["time", "datetime", "timestamp"],
        Some(Postgres | Gaussdb | Kwdb | OpenGauss | Highgo | Uxdb | Vastbase | Kingbase | Redshift) => &[
            "time",
            "time without time zone",
            "time with time zone",
            "timestamp",
            "timestamp without time zone",
            "timestamp with time zone",
        ],
        Some(SqlServer) => &["time", "datetime2", "datetimeoffset"],
        Some(Oracle | Dameng | OceanbaseOracle) => {
            &["timestamp", "timestamp with time zone", "timestamp with local time zone"]
        }
        Some(Questdb) => &["timestamp"],
        Some(Xugu) => &["time", "time with time zone", "timestamp", "timestamp with time zone"],
        _ => &[],
    };
    types.contains(&normalized.as_str())
}

/// `isValidTemporalPrecision` (TSS:1349-1355).
fn is_valid_temporal_precision(db: Option<DatabaseType>, base_type: &str, params: &str) -> bool {
    if params.is_empty() || !params.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let normalized = collapse_ws(js_trim(base_type)).to_lowercase();
    let max = if db == Some(DatabaseType::Xugu) && (normalized == "time" || normalized == "time with time zone") {
        3
    } else if matches!(db, Some(DatabaseType::Oracle | DatabaseType::Dameng | DatabaseType::OceanbaseOracle)) {
        9
    } else {
        6
    };
    // `String(value) === params` rejects leading zeros; an overflowing value is above `max` anyway.
    params.parse::<u64>().is_ok_and(|value| value <= max && value.to_string() == params)
}

/// `normalizeDataTypeParams` (TSS:1289-1294).
pub fn normalize_data_type_params(db: Option<DatabaseType>, base_type: &str, params: &str) -> String {
    let params = js_trim(params);
    if params.is_empty() {
        return String::new();
    }
    if !is_temporal_precision_type(db, base_type) || is_valid_temporal_precision(db, base_type, params) {
        params.to_string()
    } else {
        String::new()
    }
}

/// `combineMysqlNumericAttributeType` (TSS:1330-1339).
fn combine_mysql_numeric_attribute_type(db: Option<DatabaseType>, base_type: &str, params: &str) -> Option<String> {
    const NUMERIC: [&str; 11] = [
        "tinyint",
        "smallint",
        "mediumint",
        "int",
        "integer",
        "bigint",
        "real",
        "double",
        "float",
        "decimal",
        "numeric",
    ];
    const ATTRIBUTES: [&str; 3] = ["signed", "unsigned", "zerofill"];
    if params.is_empty() || !is_mysql_like_structure_type(db) {
        return None;
    }
    let collapsed = collapse_ws(js_trim(base_type));
    let parts: Vec<&str> = collapsed.split(' ').filter(|part| !part.is_empty()).collect();
    let type_name = parts.first()?.to_lowercase();
    if !NUMERIC.contains(&type_name.as_str()) {
        return None;
    }
    let is_attribute = |part: &&str| ATTRIBUTES.contains(&part.to_lowercase().as_str());
    let attr_index = parts.iter().position(|part| is_attribute(part))?;
    if !parts[attr_index..].iter().all(is_attribute) {
        return None;
    }
    Some(format!("{}({params}) {}", parts[..attr_index].join(" "), parts[attr_index..].join(" ")))
}

/// `combineXuguTemporalType` (TSS:1282-1287).
fn combine_xugu_temporal_type(base_type: &str, params: &str, db: Option<DatabaseType>) -> Option<String> {
    if db != Some(DatabaseType::Xugu) {
        return None;
    }
    let trimmed = js_trim(base_type);
    let caps = XUGU_COMBINE.captures(trimmed)?;
    Some(if params.is_empty() { trimmed.to_string() } else { format!("{}({params}) WITH TIME ZONE", &caps[1]) })
}

/// `combineDataType` (TSS:1257-1263).
pub fn combine_data_type(base_type: &str, params: &str) -> String {
    let base = js_trim(base_type);
    let params = js_trim(params);
    if base.is_empty() {
        String::new()
    } else if params.is_empty() {
        base.to_string()
    } else {
        format!("{base}({params})")
    }
}

/// `combineDataTypeForDatabase` (TSS:1265-1275).
pub fn combine_data_type_for_database(db: Option<DatabaseType>, base_type: &str, params: &str) -> String {
    if is_data_type_length_disabled(db, base_type) {
        return base_type.to_string();
    }
    let params = normalize_data_type_params(db, base_type, params);
    if let Some(mysql) = combine_mysql_numeric_attribute_type(db, base_type, &params) {
        return mysql;
    }
    if let Some(xugu) = combine_xugu_temporal_type(base_type, &params, db) {
        return xugu;
    }
    combine_data_type(base_type, &params)
}

/// `dataTypeBaseInputValue` (TSS:1157).
pub fn data_type_base_input_value(db: Option<DatabaseType>, raw: &str) -> String {
    split_data_type_for_database(db, raw).base_type
}

/// `DataTypeLengthUnit` (TSS:1160).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LengthUnit {
    Byte,
    Char,
}

impl LengthUnit {
    /// `"BYTE"` / `"CHAR"`, as written in the SQL type.
    pub fn as_str(self) -> &'static str {
        match self {
            LengthUnit::Byte => "BYTE",
            LengthUnit::Char => "CHAR",
        }
    }
}

/// `CHARACTER_LENGTH_UNITS` (TSS:1163).
const CHARACTER_LENGTH_UNITS: [LengthUnit; 2] = [LengthUnit::Byte, LengthUnit::Char];

/// `normalizedDataTypeName` (TSS:1165-1167).
fn normalized_data_type_name(raw: &str) -> String {
    collapse_ws(js_trim(&split_data_type(raw).base_type)).to_lowercase()
}

/// `getDataTypeLengthUnitOptions` (TSS:1169-1172): BYTE/CHAR for char/varchar/varchar2 on dameng and oracle.
pub fn data_type_length_unit_options(db: Option<DatabaseType>, raw: &str) -> &'static [LengthUnit] {
    if !matches!(db, Some(DatabaseType::Dameng | DatabaseType::Oracle)) {
        return &[];
    }
    if matches!(normalized_data_type_name(raw).as_str(), "char" | "varchar" | "varchar2") {
        &CHARACTER_LENGTH_UNITS
    } else {
        &[]
    }
}

/// `splitDataTypeLengthParams` (TSS:1174-1186): `(length, unit)` with `^(.*\S)\s+(BYTE|CHAR)$`.
fn split_data_type_length_params(db: Option<DatabaseType>, raw: &str) -> (String, Option<LengthUnit>) {
    let params = split_data_type_for_database(db, raw).params;
    if params.is_empty() || data_type_length_unit_options(db, raw).is_empty() {
        return (params, None);
    }
    // `BYTE` and `CHAR` are both four ASCII letters.
    let len = params.len();
    let unit = if len >= 4 && params.is_char_boundary(len - 4) {
        let tail = &params[len - 4..];
        if tail.eq_ignore_ascii_case("BYTE") {
            Some(LengthUnit::Byte)
        } else if tail.eq_ignore_ascii_case("CHAR") {
            Some(LengthUnit::Char)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(unit) = unit {
        let head = &params[..len - 4];
        let length = head.trim_end_matches(is_js_space);
        // `\s+` needs at least one space before the unit; `(.*\S)` needs a non-space start and no line break.
        if length.len() < head.len() && !length.is_empty() && !length.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            return (js_trim(length).to_string(), Some(unit));
        }
    }
    (params, None)
}

/// `dataTypeLengthUnitValue` (TSS:1188-1190): `None` for the empty string.
pub fn data_type_length_unit_value(db: Option<DatabaseType>, raw: &str) -> Option<LengthUnit> {
    split_data_type_length_params(db, raw).1
}

/// `combineDataTypeForDatabaseWithLengthUnit` (TSS:1192-1202). The unit counts only when the type allows it.
pub fn combine_data_type_for_database_with_length_unit(
    db: Option<DatabaseType>,
    base: &str,
    length: &str,
    unit: Option<LengthUnit>,
) -> String {
    let length = js_trim(length);
    if length.is_empty() {
        return combine_data_type_for_database(db, base, "");
    }
    let params = match unit {
        Some(unit) if data_type_length_unit_options(db, base).contains(&unit) => format!("{length} {}", unit.as_str()),
        _ => length.to_string(),
    };
    combine_data_type_for_database(db, base, &params)
}

/// `restoreCharacterLengthUnitsAfterSave` (TSS:1204-1220). `saved` maps the lowercased, trimmed
/// column name to the data type the user saved.
pub fn restore_character_length_units_after_save(
    db: Option<DatabaseType>,
    columns: Vec<ColumnDraft>,
    saved: &HashMap<String, String>,
) -> Vec<ColumnDraft> {
    if saved.is_empty() {
        return columns;
    }
    columns
        .into_iter()
        .map(|mut column| {
            if data_type_length_unit_value(db, &column.data_type).is_some() {
                return column;
            }
            let Some(saved_type) = saved.get(&js_trim(&column.name).to_lowercase()).filter(|value| !value.is_empty())
            else {
                return column;
            };
            if data_type_length_unit_value(db, saved_type).is_none()
                || normalized_data_type_name(saved_type) != normalized_data_type_name(&column.data_type)
            {
                return column;
            }
            column.data_type = saved_type.clone();
            if let Some(original) = column.original.as_mut() {
                original.data_type = saved_type.clone();
            }
            column
        })
        .collect()
}

/// `dataTypeLengthInputValue` (TSS:1277-1280).
pub fn data_type_length_input_value(db: Option<DatabaseType>, raw: &str) -> String {
    let parsed = split_data_type_for_database(db, raw);
    if is_data_type_length_disabled(db, &parsed.base_type) {
        String::new()
    } else {
        split_data_type_length_params(db, raw).0
    }
}

/// `supportsCharacterLengthUnits` (TSE:874).
pub fn supports_character_length_units(db: Option<DatabaseType>) -> bool {
    matches!(db, Some(DatabaseType::Dameng | DatabaseType::Oracle))
}

// ---------------------------------------------------------------------------------------------
// Identity compatibility (TSS:1229-1255)
// ---------------------------------------------------------------------------------------------

/// The shared body of the two identity checks: an integer type, or an exact numeric type whose
/// precision has no scale.
fn is_identity_compatible(raw: &str, numeric_types: &[&str]) -> bool {
    let parts = split_data_type(raw);
    let normalized = collapse_ws(js_trim(&parts.base_type)).to_lowercase();
    if ["tinyint", "smallint", "int", "integer", "bigint"].contains(&normalized.as_str()) {
        return true;
    }
    if !numeric_types.contains(&normalized.as_str()) {
        return false;
    }
    let params: String = parts.params.chars().filter(|c| !is_js_space(*c)).collect();
    if params.is_empty() {
        return true;
    }
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    let pieces: Vec<&str> = params.split(',').collect();
    match pieces.as_slice() {
        [single] => digits(single),
        [precision, scale] => digits(precision) && *scale == "0",
        _ => false,
    }
}

/// `isSqlServerIdentityCompatibleDataType` (TSS:1229-1241).
pub fn is_sql_server_identity_compatible_data_type(raw: &str) -> bool {
    is_identity_compatible(raw, &["decimal", "numeric"])
}

/// `isDamengIdentityCompatibleDataType` (TSS:1243-1255).
pub fn is_dameng_identity_compatible_data_type(raw: &str) -> bool {
    is_identity_compatible(raw, &["number", "numeric", "decimal", "dec"])
}

// ---------------------------------------------------------------------------------------------
// Default lengths and the default new column type (TSS:1357-1407)
// ---------------------------------------------------------------------------------------------

/// `DataTypeDefaultOptions` (TSS:1357): `omitMysqlDeprecatedDefaults`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DataTypeDefaultOptions {
    pub mysql8_safe: bool,
}

/// `DEFAULT_TYPE_LENGTHS` (TSS:527-562).
fn default_type_length(key: &str) -> &'static str {
    match key {
        "tinyint" | "tinyint unsigned" => "4",
        "smallint" | "smallint unsigned" => "6",
        "mediumint" | "mediumint unsigned" => "9",
        "int" | "int unsigned" | "integer" | "integer unsigned" | "int4" => "11",
        "bigint" | "bigint unsigned" | "int8" => "20",
        "float" | "real" | "double precision" | "double" => "10,2",
        "decimal" | "numeric" | "number" => "10,0",
        "char" | "character" | "nchar" | "binary" | "bit" => "1",
        "varchar" | "character varying" | "varchar2" | "nvarchar2" | "nvarchar" | "varbinary" => "255",
        "year" => "4",
        _ => "",
    }
}

/// `QUESTDB_TYPE_LENGTHS` (TSS:564-567).
fn questdb_type_length(key: &str) -> &'static str {
    match key {
        "geohash" => "8c",
        "decimal" => "10,2",
        _ => "",
    }
}

/// `SQLSERVER_TYPE_LENGTHS` (TSS:569-579).
fn sqlserver_type_length(key: &str) -> &'static str {
    match key {
        "decimal" | "numeric" => "10,0",
        "float" => "53",
        "char" | "nchar" => "1",
        "varchar" | "nvarchar" => "255",
        "binary" => "1",
        "varbinary" => "255",
        _ => "",
    }
}

/// `isMysqlDeprecatedDefaultParameterType` (TSS:1428-1431).
fn is_mysql_deprecated_default_parameter_type(key: &str) -> bool {
    let type_name = key.split(is_js_space).next().unwrap_or("");
    ["tinyint", "smallint", "mediumint", "int", "integer", "bigint", "float", "double", "real"].contains(&type_name)
}

/// `getDefaultLengthForType` (TSS:1357-1378).
pub fn get_default_length_for_type(db: Option<DatabaseType>, base: &str, opts: DataTypeDefaultOptions) -> String {
    let key = js_trim(base).to_lowercase();
    let key = key.as_str();
    if db == Some(DatabaseType::Mysql) && opts.mysql8_safe && is_mysql_deprecated_default_parameter_type(key) {
        return String::new();
    }
    let length = match db {
        Some(DatabaseType::Sqlite | DatabaseType::Rqlite | DatabaseType::Turso) => "",
        Some(DatabaseType::Questdb) => questdb_type_length(key),
        Some(DatabaseType::SqlServer) => sqlserver_type_length(key),
        _ => default_type_length(key),
    };
    length.to_string()
}

/// `defaultNewColumnDataType` (TSS:1380-1407): the default data type of a newly added column.
/// `options` is the merged option list; empty falls back to the static list.
pub fn default_new_column_data_type(db: Option<DatabaseType>, options: &[String]) -> String {
    let default_length = |base: &str| get_default_length_for_type(db, base, DataTypeDefaultOptions::default());
    if db == Some(DatabaseType::ManticoreSearch) {
        let base = options.first().map_or("text", String::as_str);
        return combine_data_type_for_database(db, base, &default_length(base));
    }

    let options: Vec<&str> =
        if options.is_empty() { data_type_options(db).to_vec() } else { options.iter().map(String::as_str).collect() };
    let dialect_key = data_type_option_key(db);

    if dialect_key == "sqlite" || dialect_key == "duckdb" {
        let text = options.iter().find(|option| js_trim(option).eq_ignore_ascii_case("text"));
        return text.map_or("text", |option| *option).to_string();
    }

    if !options.is_empty() {
        let find = |matches: &dyn Fn(&str) -> bool| options.iter().find(|option| matches(js_trim(option))).copied();
        let preferred =
            (if db == Some(DatabaseType::Dameng) { find(&|o| o.eq_ignore_ascii_case("varchar2")) } else { None })
                .or_else(|| {
                    find(&|o| {
                        o.eq_ignore_ascii_case("varchar")
                            || o.eq_ignore_ascii_case("character varying")
                            || o.eq_ignore_ascii_case("nvarchar")
                    })
                })
                .or_else(|| {
                    find(&|o| ["string", "clob", "lvarchar", "text"].iter().any(|name| o.eq_ignore_ascii_case(name)))
                })
                .or_else(|| find(&|o| o.to_lowercase().starts_with("varchar")));
        if let Some(preferred) = preferred {
            return combine_data_type_for_database(db, preferred, &default_length(preferred));
        }
    }

    if db == Some(DatabaseType::Sqlite) { "text" } else { "varchar(255)" }.to_string()
}

// ---------------------------------------------------------------------------------------------
// Editor controls, geometry types, extended properties (TSS:490-526, :1476-1530, :635)
// ---------------------------------------------------------------------------------------------

/// `ColumnEditorControls` (TSS:490-496).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColumnEditorControls {
    pub length: bool,
    pub nullable: bool,
    pub primary_key: bool,
    pub default_value: bool,
    pub comment: bool,
}

/// `getColumnEditorControls` (TSS:505-516): Manticore hides everything but the length.
pub fn column_editor_controls(db: Option<DatabaseType>) -> ColumnEditorControls {
    if db == Some(DatabaseType::ManticoreSearch) {
        ColumnEditorControls { length: true, nullable: false, primary_key: false, default_value: false, comment: false }
    } else {
        ColumnEditorControls { length: true, nullable: true, primary_key: true, default_value: true, comment: true }
    }
}

/// `POSTGRES_GEOMETRY_TYPES` (TSS:1476).
pub const POSTGRES_GEOMETRY_TYPES: [&str; 15] = [
    "Point",
    "LineString",
    "Polygon",
    "MultiPoint",
    "MultiLineString",
    "MultiPolygon",
    "GeometryCollection",
    "CircularString",
    "CompoundCurve",
    "CurvePolygon",
    "MultiCurve",
    "MultiSurface",
    "PolyhedralSurface",
    "TIN",
    "Triangle",
];

/// `isPostgresGeometryDataType` (TSS:1481-1485): PostGIS `geometry` / `geography` on the postgres family
/// (`POSTGRES_LIKE_DATABASES`, TSS:1479, which has no redshift).
pub fn is_postgres_geometry_data_type(db: Option<DatabaseType>, raw: &str) -> bool {
    if !is_postgres_length_family(db) {
        return false;
    }
    matches!(js_trim(&split_data_type(raw).base_type).to_lowercase().as_str(), "geometry" | "geography")
}

/// `splitPostgresGeometryParams` (TSS:1514-1519).
fn split_postgres_geometry_params(params: &str) -> (String, String) {
    let trimmed = js_trim(params);
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    match trimmed.find(',') {
        None => (trimmed.to_string(), String::new()),
        Some(comma) => (js_trim(&trimmed[..comma]).to_string(), js_trim(&trimmed[comma + 1..]).to_string()),
    }
}

/// `postgresGeometryTypeValue` (TSS:1495-1498): the sub-type, with the storage form `GEOMETRY` read as blank.
pub fn postgres_geometry_type_value(raw: &str) -> String {
    let geom = split_postgres_geometry_params(&split_data_type(raw).params).0;
    if geom.to_lowercase() == "geometry" {
        String::new()
    } else {
        geom
    }
}

/// `postgresGeometrySridValue` (TSS:1501-1504).
pub fn postgres_geometry_srid_value(raw: &str) -> String {
    split_postgres_geometry_params(&split_data_type(raw).params).1
}

/// `combinePostgresGeometryType` (TSS:1521-1530). A SRID without a sub-type uses `GEOMETRY`, the
/// only spelling PostGIS accepts there.
pub fn combine_postgres_geometry_type(base: &str, geom: &str, srid: &str) -> String {
    let base = js_trim(base);
    let geom = js_trim(geom);
    let srid = js_trim(srid);
    if base.is_empty() {
        return String::new();
    }
    if geom.is_empty() && srid.is_empty() {
        return base.to_string();
    }
    if geom.is_empty() {
        return format!("{base}(GEOMETRY,{srid})");
    }
    if srid.is_empty() {
        return format!("{base}({geom})");
    }
    format!("{base}({geom},{srid})")
}

/// `supportsTableStructureExtendedProperties` (TSS:635-649).
pub fn supports_table_structure_extended_properties(db: Option<DatabaseType>) -> bool {
    use DatabaseType::*;
    matches!(
        db,
        Some(
            Mysql
                | Dameng
                | ManticoreSearch
                | SqlServer
                | Postgres
                | Gaussdb
                | Kwdb
                | Highgo
                | Uxdb
                | Vastbase
                | Kingbase
        )
    )
}

// ---------------------------------------------------------------------------------------------
// Default-value presets, index types, option lists (TSE:884-960, :1114-1116)
// ---------------------------------------------------------------------------------------------

/// `DefaultValuePreset` (TSE:900-903).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultValuePreset {
    pub label: &'static str,
    pub value: &'static str,
}

const fn preset(text: &'static str) -> DefaultValuePreset {
    DefaultValuePreset { label: text, value: text }
}

/// `defaultValuePresets` (TSE:905-960): the four universal presets, then the dialect's own.
/// `ui_dialect` is the Vue `TableStructureDialect` (`StructureCaps::dialect`).
pub fn default_value_presets(ui_dialect: &str) -> Vec<DefaultValuePreset> {
    let universal = [preset("''"), preset("NULL"), preset("0"), preset("1")];
    let dialect: &[DefaultValuePreset] = match ui_dialect {
        "mysql" | "sqlite" => &[preset("CURRENT_TIMESTAMP"), preset("CURRENT_DATE"), preset("CURRENT_TIME")],
        "postgres" => {
            &[preset("CURRENT_TIMESTAMP"), preset("CURRENT_DATE"), preset("now()"), preset("gen_random_uuid()")]
        }
        "duckdb" | "h2" => &[preset("CURRENT_TIMESTAMP"), preset("CURRENT_DATE")],
        "sqlserver" => &[preset("GETDATE()"), preset("GETUTCDATE()"), preset("CURRENT_TIMESTAMP"), preset("NEWID()")],
        "oracle" => &[preset("SYSDATE"), preset("SYSTIMESTAMP"), preset("CURRENT_TIMESTAMP")],
        "clickhouse" => &[preset("now()"), preset("today()")],
        "informix" => &[preset("CURRENT"), preset("TODAY")],
        _ => &[],
    };
    universal.iter().chain(dialect).copied().collect()
}

/// `indexTypesByDb` (TSE:884-891).
fn index_types_for_dialect(dialect: &str) -> &'static [&'static str] {
    match dialect {
        "postgres" => &["BTREE", "HASH", "GIST", "SPGIST", "GIN", "BRIN"],
        "mysql" => &["BTREE", "HASH", "FULLTEXT", "SPATIAL", "RTREE"],
        "sqlserver" => &["CLUSTERED", "NONCLUSTERED", "COLUMNSTORE", "NONCLUSTERED COLUMNSTORE", "XML", "SPATIAL"],
        "oracle" => &["NORMAL", "BITMAP", "FUNCTION-BASED NORMAL", "FUNCTION-BASED DOMAIN", "DOMAIN", "CLUSTER"],
        "sqlite" => &["BTREE"],
        "gaussdb-m" => &["UBTREE"],
        _ => &[],
    }
}

/// `indexTypeOptions` (TSE:892-898): none when the dialect has no index type; the GaussDB M
/// profile has its own list.
pub fn index_type_options(caps: &StructureCaps, driver_profile: Option<&str>) -> &'static [&'static str] {
    if !caps.caps.index_type {
        return &[];
    }
    if driver_profile.is_some_and(|profile| profile.to_lowercase() == "gaussdb-m") {
        return index_types_for_dialect("gaussdb-m");
    }
    index_types_for_dialect(caps.dialect)
}

/// `foreignKeyActionOptions` (TSE:1543).
pub const FOREIGN_KEY_ACTION_OPTIONS: [&str; 5] = ["", "CASCADE", "SET NULL", "RESTRICT", "NO ACTION"];
/// `triggerEventOptions` (TSE:1545).
pub const TRIGGER_EVENT_OPTIONS: [&str; 3] = ["INSERT", "UPDATE", "DELETE"];

/// `triggerTimingOptions` (TSE:1544).
pub fn trigger_timing_options(db: Option<DatabaseType>) -> [&'static str; 2] {
    if db == Some(DatabaseType::SqlServer) {
        ["AFTER", "INSTEAD OF"]
    } else {
        ["BEFORE", "AFTER"]
    }
}
