//! MySQL, PostgreSQL and SQLite data-type help keys (`lib/table/mysqlDataTypeHelp.ts` "MH",
//! `postgresDataTypeHelp.ts` "PH", `sqliteDataTypeHelp.ts` "SH") and the editor's tooltip
//! assembly (`components/structure/TableStructureEditor.vue:1563-1590`, "TSE").
//!
//! Everything here returns locale keys (`structureEditor.<dialect>DataTypeHelp.<key>`); the UI
//! translates them. No regex uses Unicode `\s`/`\b`/`\d`: after `collapse_ws` only plain spaces
//! remain, and the digit and word-boundary classes are ASCII, as in JavaScript without `u`.

use std::sync::LazyLock;

use dbx_core::models::connection::DatabaseType;
use regex::Regex;

use super::draft::{collapse_ws, js_trim, regex};

/// `MysqlDataTypeHelpOptions.product` (MH:77).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MysqlProduct {
    Mysql,
    Mariadb,
}

/// `MysqlDataTypeHelp` (MH:68-71): the main key and the warning keys that follow it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MysqlTypeHelp {
    pub key: &'static str,
    pub warning_keys: Vec<&'static str>,
}

/// `MYSQL_TYPE_HELP_KEYS` (MH:80-129): every entry maps a name to itself, so the table is the
/// list of names (and the `&'static str` each lookup returns).
const MYSQL_TYPE_HELP_KEYS: [&str; 46] = [
    "tinyint",
    "smallint",
    "mediumint",
    "int",
    "bigint",
    "decimal",
    "float",
    "double",
    "real",
    "bit",
    "boolean",
    "nationalCharacter",
    "serial",
    "date",
    "datetime",
    "timestamp",
    "time",
    "year",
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
    "json",
    "geometry",
    "point",
    "linestring",
    "polygon",
    "multipoint",
    "multilinestring",
    "multipolygon",
    "geometrycollection",
    "inet4",
    "inet6",
    "uuid",
    "vector",
    "xmltype",
];

/// `MYSQL_TYPE_ALIASES` (MH:131-158).
fn mysql_type_alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "integer" => "int",
        "numeric" | "dec" | "fixed" => "decimal",
        "bool" => "boolean",
        "character varying" | "char varying" => "varchar",
        "character" | "char byte" => "char",
        "nchar"
        | "nvarchar"
        | "nchar varying"
        | "national char"
        | "national character"
        | "national varchar"
        | "national char varying"
        | "national character varying" => "nationalCharacter",
        "double precision" | "float8" => "double",
        "float4" => "float",
        "int1" => "tinyint",
        "int2" => "smallint",
        "int3" | "middleint" => "mediumint",
        "int4" => "int",
        "int8" => "bigint",
        "long" | "long varchar" => "mediumtext",
        "long varbinary" => "mediumblob",
        "geomcollection" => "geometrycollection",
        _ => return None,
    })
}

static PARENS: LazyLock<Regex> = LazyLock::new(|| regex(r"\([^)]*\)"));
static MYSQL_ATTRIBUTES: LazyLock<Regex> = LazyLock::new(|| regex(r"(?-u:\b)(?:unsigned|signed|zerofill)(?-u:\b)"));
static INTEGER_DISPLAY_WIDTH: LazyLock<Regex> = LazyLock::new(|| regex(r"\( ?[0-9]+ ?\)"));
static ZEROFILL: LazyLock<Regex> = LazyLock::new(|| regex(r"(?-u:\b)zerofill(?-u:\b)"));
static UNSIGNED: LazyLock<Regex> = LazyLock::new(|| regex(r"(?-u:\b)unsigned(?-u:\b)"));
static PARENS_CAPTURE: LazyLock<Regex> = LazyLock::new(|| regex(r"\(([^)]*)\)"));
static DIGITS: LazyLock<Regex> = LazyLock::new(|| regex(r"^[0-9]+$"));
static FLOAT_PAIR: LazyLock<Regex> = LazyLock::new(|| regex(r"^[0-9]+ ?, ?[0-9]+$"));

/// `normalizeMysqlType` (MH:189-198).
fn normalize_mysql_type(raw: &str) -> String {
    let lowered = js_trim(raw).to_lowercase();
    let without_parens = PARENS.replace_all(&lowered, " ");
    let without_attributes = MYSQL_ATTRIBUTES.replace_all(&without_parens, " ");
    js_trim(&collapse_ws(&without_attributes)).to_string()
}

/// `getMysqlDataTypeHelp` (MH:154-163). The caller limits this to MySQL-semantics connections.
pub fn mysql_data_type_help(raw: &str, product: Option<MysqlProduct>) -> Option<MysqlTypeHelp> {
    let normalized = normalize_mysql_type(raw);
    let resolved = mysql_type_alias(&normalized).map(str::to_string).unwrap_or(normalized);
    let base_key = MYSQL_TYPE_HELP_KEYS.iter().copied().find(|key| *key == resolved)?;
    let key = if resolved == "json" {
        match product {
            Some(MysqlProduct::Mysql) => "jsonMysql",
            Some(MysqlProduct::Mariadb) => "jsonMariaDb",
            None => "json",
        }
    } else {
        base_key
    };
    Some(MysqlTypeHelp { key, warning_keys: mysql_data_type_warning_keys(raw, &resolved) })
}

/// `mysqlDataTypeWarningKeys` (MH:172-187).
fn mysql_data_type_warning_keys(raw: &str, resolved: &str) -> Vec<&'static str> {
    let lowered = collapse_ws(js_trim(raw)).to_lowercase();
    let mut warnings = Vec::new();
    let is_integer = ["tinyint", "smallint", "mediumint", "int", "bigint"].contains(&resolved);
    let is_floating = ["decimal", "float", "double", "real"].contains(&resolved);
    let is_numeric = is_integer || is_floating;

    if is_integer && INTEGER_DISPLAY_WIDTH.is_match(&lowered) {
        warnings.push("integerDisplayWidth");
    }
    if is_numeric && ZEROFILL.is_match(&lowered) {
        warnings.push("zerofill");
    }
    if is_floating && UNSIGNED.is_match(&lowered) {
        warnings.push("unsignedNumeric");
    }

    let parameters =
        PARENS_CAPTURE.captures(&lowered).map_or("", |caps| js_trim(caps.get(1).map_or("", |m| m.as_str())));
    if resolved == "float" && DIGITS.is_match(parameters) {
        // An overflowing number is above 53 either way.
        if parameters.parse::<u64>().is_ok_and(|precision| (25..=53).contains(&precision)) {
            warnings.push("floatPrecision");
        }
    }
    if (resolved == "float" || resolved == "double") && FLOAT_PAIR.is_match(parameters) {
        warnings.push("floatingPointDisplay");
    }
    warnings
}

// ---------------------------------------------------------------------------------------------
// PostgreSQL (PH)
// ---------------------------------------------------------------------------------------------

/// `POSTGRES_TYPE_HELP_KEYS` (PH:51-102).
fn postgres_type_help_key(name: &str) -> Option<&'static str> {
    Some(match name {
        "smallint" => "smallint",
        "integer" => "integer",
        "bigint" => "bigint",
        "smallserial" | "serial" | "bigserial" => "serial",
        "numeric" => "numeric",
        "real" => "real",
        "double precision" => "double",
        "money" => "money",
        "boolean" => "boolean",
        "char" => "char",
        "varchar" => "varchar",
        "text" => "text",
        "bytea" => "bytea",
        "date" => "date",
        "time" => "time",
        "timetz" => "timetz",
        "timestamp" => "timestamp",
        "timestamptz" => "timestamptz",
        "interval" => "interval",
        "uuid" => "uuid",
        "json" => "json",
        "jsonb" => "jsonb",
        "xml" => "xml",
        "bit" | "bit varying" => "bit",
        "tsvector" => "tsvector",
        "tsquery" => "tsquery",
        "cidr" => "cidr",
        "inet" => "inet",
        "macaddr" | "macaddr8" => "macaddr",
        "point" | "line" | "lseg" | "box" | "path" | "polygon" | "circle" => "geometry",
        "int4range" | "int8range" | "numrange" | "tsrange" | "tstzrange" | "daterange" => "range",
        "oid" => "oid",
        "jsonpath" => "jsonpath",
        "pg_lsn" => "pgLsn",
        "pg_snapshot" => "pgSnapshot",
        _ => return None,
    })
}

/// `POSTGRES_TYPE_ALIASES` (PH:104-117).
fn postgres_type_alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "int2" => "smallint",
        "int" | "int4" => "integer",
        "int8" => "bigint",
        "decimal" => "numeric",
        "float4" => "real",
        "float8" => "double precision",
        "bool" => "boolean",
        "character" => "char",
        "character varying" => "varchar",
        "time without time zone" => "time",
        "time with time zone" => "timetz",
        "timestamp without time zone" => "timestamp",
        "timestamp with time zone" => "timestamptz",
        "varbit" => "bit varying",
        _ => return None,
    })
}

/// `POSTGRES_MULTIRANGE_TYPES` (PH:119).
const POSTGRES_MULTIRANGE_TYPES: [&str; 6] =
    ["int4multirange", "int8multirange", "nummultirange", "tsmultirange", "tstzmultirange", "datemultirange"];

static POSTGRES_ARRAY_SUFFIX: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:\[ ?\] ?)+$"));
static FLOAT_PRECISION: LazyLock<Regex> = LazyLock::new(|| regex(r"^float\( ?([0-9]+) ?\)$"));

/// `normalizePostgresType` (PH:140-142).
fn normalize_postgres_type(raw: &str) -> String {
    collapse_ws(js_trim(raw)).to_lowercase()
}

/// `floatHelpKey` (PH:148-156).
fn float_help_key(normalized: &str) -> Option<&'static str> {
    if normalized == "float" {
        return Some("double");
    }
    let precision: u64 = FLOAT_PRECISION.captures(normalized)?.get(1)?.as_str().parse().ok()?;
    match precision {
        1..=24 => Some("real"),
        25..=53 => Some("double"),
        _ => None,
    }
}

/// `getPostgresDataTypeHelp` (PH:121-138): static help only; extension and user types stay undocumented.
pub fn postgres_data_type_help(raw: &str) -> Option<&'static str> {
    let normalized = normalize_postgres_type(raw);
    if POSTGRES_ARRAY_SUFFIX.is_match(&normalized) {
        return Some("array");
    }
    let base = PARENS.replace_all(&normalized, " ");
    let base = js_trim(&collapse_ws(&base)).to_string();
    if base == "float" {
        return float_help_key(&normalized);
    }
    if POSTGRES_MULTIRANGE_TYPES.contains(&base.as_str()) {
        return Some("multirange");
    }
    let canonical = postgres_type_alias(&base).unwrap_or(base.as_str());
    postgres_type_help_key(canonical)
}

/// `gaussdbMTypeDisplayName` (PH:164-178): the MySQL-style name of a GaussDB M internal type; the
/// input unchanged when no conversion applies.
pub fn gaussdb_m_type_display_name(name: &str) -> String {
    let lowered = js_trim(name).to_lowercase();
    match lowered.as_str() {
        "bpchar" | "character" => "char",
        "int4" | "integer" => "int",
        "int2" | "smallint" => "smallint",
        "int8" | "bigint" => "bigint",
        "int1" => "tinyint",
        "numeric" => "decimal",
        "float4" | "real" => "float",
        "float8" | "double precision" => "double",
        "bool" | "boolean" => "boolean",
        "character varying" => "varchar",
        _ => return name.to_string(),
    }
    .to_string()
}

// ---------------------------------------------------------------------------------------------
// SQLite (SH)
// ---------------------------------------------------------------------------------------------

/// `getSqliteDataTypeHelp` (SH:11-23): SQLite's ordered affinity rules (so `FLOATING POINT` is
/// INTEGER, it contains "INT"). Always `Some`.
pub fn sqlite_data_type_help(raw: &str) -> Option<&'static str> {
    let lowered = js_trim(raw).to_lowercase();
    let without_parens = PARENS.replace_all(&lowered, " ");
    let normalized = js_trim(&collapse_ws(&without_parens)).to_string();
    if normalized.is_empty() {
        return Some("blob");
    }
    let has = |part: &str| normalized.contains(part);
    Some(if has("int") {
        "integer"
    } else if has("char") || has("clob") || has("text") {
        "text"
    } else if has("blob") {
        "blob"
    } else if has("real") || has("floa") || has("doub") {
        "real"
    } else {
        "numeric"
    })
}

// ---------------------------------------------------------------------------------------------
// Tooltips (TSE:1563-1590)
// ---------------------------------------------------------------------------------------------

/// `dataTypeTooltip` (TSE:1584-1589): the locale keys of the tooltip paragraphs, which the caller
/// joins with `"\n\n"`. `None` outside mysql, postgres and sqlite, or when the type has no help.
/// The MySQL product comes from the exact `driver_profile` (`"mysql"` / `"mariadb"`).
pub fn data_type_tooltip_keys(
    db: Option<DatabaseType>,
    driver_profile: Option<&str>,
    option: &str,
) -> Option<Vec<String>> {
    match db? {
        DatabaseType::Mysql => {
            let product = match driver_profile {
                Some("mariadb") => Some(MysqlProduct::Mariadb),
                Some("mysql") => Some(MysqlProduct::Mysql),
                _ => None,
            };
            let help = mysql_data_type_help(option, product)?;
            Some(
                std::iter::once(help.key)
                    .chain(help.warning_keys)
                    .map(|key| format!("structureEditor.mysqlDataTypeHelp.{key}"))
                    .collect(),
            )
        }
        DatabaseType::Postgres => {
            postgres_data_type_help(option).map(|key| vec![format!("structureEditor.postgresDataTypeHelp.{key}")])
        }
        DatabaseType::Sqlite => {
            sqlite_data_type_help(option).map(|key| vec![format!("structureEditor.sqliteDataTypeHelp.{key}")])
        }
        _ => None,
    }
}
