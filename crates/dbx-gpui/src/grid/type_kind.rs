//! Column type kinds and the cell text role, as the Vue data grid resolves them.
//!
//! - `resolve_type_kind`: `lib/dataGrid/dataGridColumnType.ts:297` `resolveDataGridTypeVisualKind`.
//! - `is_numeric_column_type`: the same file's `isNumericColumnType` (`:156`), which decides
//!   right alignment (`DataGrid.vue:2013-2017`).
//! - `cell_text_role`: `lib/dataGrid/dataGridCellTextVisual.ts:37` `resolveDataGridCellTextRole`.
//!
//! `tests/grid_parity.rs` replays the cases `scripts/gpui/grid-parity.mjs` records from Vue.

use dbx_core::models::connection::DatabaseType;

/// `DATA_GRID_TYPE_VISUAL_KINDS`, in Vue's order (the index of [`GridPaint::type_fg`](crate::theme::GridPaint)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypeKind {
    Integer,
    Numeric,
    String,
    Boolean,
    Temporal,
    Structured,
    Identifier,
    Binary,
    Spatial,
    Unknown,
}

impl TypeKind {
    pub const ALL: [TypeKind; 10] = [
        TypeKind::Integer,
        TypeKind::Numeric,
        TypeKind::String,
        TypeKind::Boolean,
        TypeKind::Temporal,
        TypeKind::Structured,
        TypeKind::Identifier,
        TypeKind::Binary,
        TypeKind::Spatial,
        TypeKind::Unknown,
    ];

    /// Vue's kind name (`"integer"`, ..., `"unknown"`).
    pub fn as_str(self) -> &'static str {
        match self {
            TypeKind::Integer => "integer",
            TypeKind::Numeric => "numeric",
            TypeKind::String => "string",
            TypeKind::Boolean => "boolean",
            TypeKind::Temporal => "temporal",
            TypeKind::Structured => "structured",
            TypeKind::Identifier => "identifier",
            TypeKind::Binary => "binary",
            TypeKind::Spatial => "spatial",
            TypeKind::Unknown => "unknown",
        }
    }
}

const TRANSPARENT_WRAPPERS: [&str; 2] = ["nullable", "lowcardinality"];

const NUMERIC_BASES: &[&str] = &[
    "tinyint",
    "smallint",
    "mediumint",
    "int",
    "integer",
    "bigint",
    "serial",
    "smallserial",
    "bigserial",
    "int2",
    "int4",
    "int8",
    "int1",
    "int16",
    "int32",
    "int64",
    "int128",
    "int256",
    "intn",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uint128",
    "uint256",
    "float",
    "float4",
    "float8",
    "float16",
    "float32",
    "float64",
    "floatn",
    "real",
    "double",
    "decimal",
    "decimal32",
    "decimal64",
    "decimal128",
    "decimal256",
    "decimaln",
    "numeric",
    "numericn",
    "number",
    "dec",
    "fixed",
    "money",
    "money4",
    "moneyn",
    "smallmoney",
    "smallmoneyn",
    "binary_float",
    "binary_double",
    "half_float",
    "scaled_float",
];

const INTEGER_BASES: &[&str] = &[
    "tinyint",
    "smallint",
    "mediumint",
    "int",
    "integer",
    "bigint",
    "serial",
    "smallserial",
    "bigserial",
    "int1",
    "int2",
    "int4",
    "int8",
    "int16",
    "int32",
    "int64",
    "int128",
    "int256",
    "intn",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uint128",
    "uint256",
    "year",
    "unsigned_long",
    "token_count",
];

/// Elasticsearch integer names that mean something else elsewhere (Oracle LONG, Informix BYTE).
const ELASTICSEARCH_ONLY_INTEGER_BASES: &[&str] = &["byte", "short", "long"];

const STRING_BASES: &[&str] = &[
    "varchar",
    "varchar2",
    "nvarchar",
    "nvarchar2",
    "text",
    "char",
    "nchar",
    "ntext",
    "string",
    "fixedstring",
    "tinytext",
    "mediumtext",
    "longtext",
    "clob",
    "nclob",
    "long",
    "enum",
    "enum8",
    "enum16",
    "set",
    "character",
    "character varying",
    "national character",
    "national character varying",
    "keyword",
    "constant_keyword",
    "wildcard",
    "match_only_text",
    "search_as_you_type",
    "completion",
    "ip",
    "version",
];

const BOOLEAN_BASES: &[&str] = &["bool", "boolean", "bit"];
const TEMPORAL_BASES: &[&str] = &[
    "date",
    "date_nanos",
    "date32",
    "daten",
    "time",
    "time64",
    "timen",
    "timetz",
    "datetime",
    "datetime2",
    "datetime4",
    "datetime64",
    "datetimen",
    "datetimeoffset",
    "datetimeoffsetn",
    "smalldatetime",
    "timestamp",
    "timestampdty",
    "timestamptz",
    "interval",
];
const STRUCTURED_BASES: &[&str] = &[
    "json",
    "jsonb",
    "jsonpath",
    "xml",
    "xmltype",
    "array",
    "map",
    "tuple",
    "struct",
    "row",
    "object",
    "nested",
    "flattened",
    "document",
    "variant",
];
const IDENTIFIER_BASES: &[&str] = &["uuid", "uniqueidentifier", "rowid", "urowid"];
const BINARY_BASES: &[&str] = &[
    "bytea",
    "blob",
    "tinyblob",
    "mediumblob",
    "longblob",
    "binary",
    "varbinary",
    "image",
    "raw",
    "long raw",
    "bfile",
];
const SPATIAL_BASES: &[&str] = &[
    "geometry",
    "geography",
    "sdo_geometry",
    "point",
    "linestring",
    "polygon",
    "multipoint",
    "multilinestring",
    "multipolygon",
    "geometrycollection",
];

/// JS `String.prototype.trim` whitespace, as far as type names go (ASCII and Unicode spaces).
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `isNumericColumnType` (CT:156): strips `Nullable(...)` / `LowCardinality(...)`, then looks up
/// the name before the first space, `(` or `[`.
pub fn is_numeric_column_type(column_type: Option<&str>) -> bool {
    let Some(column_type) = column_type.filter(|ty| !ty.is_empty()) else {
        return false;
    };
    let lower = js_trim(column_type).to_lowercase();
    let mut normalized = lower.as_str();
    while normalized.ends_with(')') {
        let Some(open) = normalized.find('(').filter(|&open| open > 0) else {
            break;
        };
        if !TRANSPARENT_WRAPPERS.contains(&js_trim(&normalized[..open])) {
            break;
        }
        normalized = js_trim(&normalized[open + 1..normalized.len() - 1]);
    }
    // `split(/[\s([]/, 1)[0]`
    let base = normalized.split(|c: char| c.is_whitespace() || c == '(' || c == '[').next().unwrap_or("");
    NUMERIC_BASES.contains(&base)
}

/// `unwrapDataGridColumnType`: lower-cased, whitespace collapsed, wrappers and array markers removed.
fn unwrap_column_type(column_type: &str) -> (String, bool) {
    let mut normalized = js_trim(column_type).to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    let mut array = false;
    while !normalized.is_empty() {
        // `/\[\s*\]$/` then strip `(?:\[\s*\])+$`
        if let Some(stripped) = strip_array_suffixes(&normalized) {
            array = true;
            normalized = js_trim(stripped).to_owned();
            continue;
        }
        // `/^([a-z][a-z0-9_]*)\s*\((.*)\)$/s`
        let Some((name, inner)) = wrapper_parts(&normalized) else {
            break;
        };
        if name == "array" {
            array = true;
            normalized = js_trim(inner).to_owned();
            continue;
        }
        if !TRANSPARENT_WRAPPERS.contains(&name) {
            break;
        }
        normalized = js_trim(inner).to_owned();
    }
    // PostgreSQL array type names (`_int4`, `_text`).
    if normalized.len() > 1 && normalized.starts_with('_') {
        array = true;
    }
    (normalized, array)
}

/// The text before one or more trailing `[ ]` pairs, if there is at least one.
fn strip_array_suffixes(text: &str) -> Option<&str> {
    let mut rest = text;
    let mut stripped = false;
    loop {
        let Some(before_close) = rest.strip_suffix(']') else { break };
        let before_spaces = before_close.trim_end_matches(char::is_whitespace);
        let Some(before_open) = before_spaces.strip_suffix('[') else { break };
        rest = before_open;
        stripped = true;
    }
    stripped.then_some(rest)
}

/// `^([a-z][a-z0-9_]*)\s*\((.*)\)$` on a lower-cased string.
fn wrapper_parts(text: &str) -> Option<(&str, &str)> {
    let name_end =
        text.find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')).unwrap_or(text.len());
    let name = &text[..name_end];
    if !name.starts_with(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    let rest = text[name_end..].trim_start_matches(char::is_whitespace);
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
    Some((name, inner))
}

/// `dataGridColumnTypeBase`.
fn column_type_base(column_type: &str) -> (String, bool) {
    let (normalized, array) = unwrap_column_type(column_type);
    let mut base = remove_unsigned(&normalized);
    if let Some(open) = base.find('(') {
        base = js_trim(&base[..open]).to_owned();
    }
    let base = if base.starts_with("timestamp with ") {
        "timestamptz".to_owned()
    } else if base.starts_with("timestamp without ") {
        "timestamp".to_owned()
    } else if base.starts_with("time with ") {
        "timetz".to_owned()
    } else if base.starts_with("time without ") {
        "time".to_owned()
    } else if base == "double precision" {
        "double".to_owned()
    } else {
        base
    };
    (base, array)
}

/// `.replace(/\s+unsigned\b/g, "").trim()`.
fn remove_unsigned(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if bytes[i].is_ascii_whitespace() {
            let mut j = i;
            while j < text.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let word_end = j + "unsigned".len();
            let boundary = |k: usize| k >= text.len() || !(bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_');
            if text[j..].starts_with("unsigned") && boundary(word_end) {
                i = word_end;
                continue;
            }
            out.push_str(&text[i..j]);
            i = j;
            continue;
        }
        let ch = text[i..].chars().next().expect("char at boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    js_trim(&out).to_owned()
}

/// `resolveDataGridTypeVisualKind(type, dbType)` (CT:297).
pub fn resolve_type_kind(column_type: Option<&str>, db_type: Option<DatabaseType>) -> TypeKind {
    let Some(column_type) = column_type.filter(|ty| !js_trim(ty).is_empty()) else {
        return TypeKind::Unknown;
    };
    let (base, array) = column_type_base(column_type);
    let base = base.as_str();
    if array {
        return TypeKind::Structured;
    }
    if db_type == Some(DatabaseType::SqlServer) && matches!(base, "timestamp" | "rowversion") {
        return TypeKind::Binary;
    }
    if db_type == Some(DatabaseType::Postgres) && matches!(base, "bit" | "bit varying") {
        return TypeKind::Binary;
    }
    let elasticsearch = matches!(db_type, Some(DatabaseType::Elasticsearch | DatabaseType::Easysearch));
    if elasticsearch && ELASTICSEARCH_ONLY_INTEGER_BASES.contains(&base) {
        return TypeKind::Integer;
    }
    if INTEGER_BASES.contains(&base) {
        return TypeKind::Integer;
    }
    if is_numeric_column_type(Some(column_type)) {
        return TypeKind::Numeric;
    }
    if BOOLEAN_BASES.contains(&base) {
        return TypeKind::Boolean;
    }
    if TEMPORAL_BASES.contains(&base) || base.starts_with("timestamp_") {
        return TypeKind::Temporal;
    }
    let sets: [(&[&str], TypeKind); 5] = [
        (STRUCTURED_BASES, TypeKind::Structured),
        (IDENTIFIER_BASES, TypeKind::Identifier),
        (BINARY_BASES, TypeKind::Binary),
        (SPATIAL_BASES, TypeKind::Spatial),
        (STRING_BASES, TypeKind::String),
    ];
    sets.into_iter().find(|(names, _)| names.contains(&base)).map_or(TypeKind::Unknown, |(_, kind)| kind)
}

/// `DataGridCellTextRole`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellTextRole {
    /// `text-muted-foreground italic` (NULL).
    Muted,
    /// `text-foreground`.
    Neutral,
    /// The kind's type colour.
    Type,
}

/// The `DataGridCellTextVisualState` fields the read-only grid has. Draft, editing, dirty and
/// deleted come with editing (P2.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellTextState {
    /// `colorizeDataGridCellTypes`.
    pub colorize: bool,
    pub kind: TypeKind,
    pub is_null: bool,
    /// A boolean rendered as a checkbox.
    pub is_control: bool,
    pub is_selected: bool,
    pub is_search_match: bool,
    pub is_current_search_match: bool,
}

/// `resolveDataGridCellTextRole` (dataGridCellTextVisual.ts:37): edit and interaction states win
/// over the optional type cue.
pub fn cell_text_role(s: &CellTextState) -> CellTextRole {
    if s.is_null {
        return CellTextRole::Muted;
    }
    if !s.colorize
        || s.kind == TypeKind::Unknown
        || s.is_control
        || s.is_selected
        || s.is_current_search_match
        || s.is_search_match
    {
        return CellTextRole::Neutral;
    }
    CellTextRole::Type
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(ty: &str) -> TypeKind {
        resolve_type_kind(Some(ty), None)
    }

    #[test]
    fn wrappers_and_arrays() {
        assert_eq!(kind("Nullable(Int64)"), TypeKind::Integer);
        assert_eq!(kind("LowCardinality(String)"), TypeKind::String);
        assert_eq!(kind("Array(UInt8)"), TypeKind::Structured);
        assert_eq!(kind("int4[]"), TypeKind::Structured);
        assert_eq!(kind("text [ ] [ ]"), TypeKind::Structured);
        assert_eq!(kind("_int4"), TypeKind::Structured);
        assert_eq!(kind("_"), TypeKind::Unknown);
    }

    #[test]
    fn normalised_names() {
        assert_eq!(kind("timestamp(3) without time zone"), TypeKind::Temporal);
        assert_eq!(kind("TIMESTAMP   WITH TIME ZONE"), TypeKind::Temporal);
        assert_eq!(kind("double precision"), TypeKind::Numeric);
        assert_eq!(kind("int unsigned"), TypeKind::Integer);
        assert_eq!(kind("bigint(20) unsigned"), TypeKind::Integer);
        assert_eq!(kind("decimal(10,2)"), TypeKind::Numeric);
        assert_eq!(kind("enum('a','b')"), TypeKind::String);
        assert_eq!(kind("character varying(64)"), TypeKind::String);
        assert_eq!(kind("timestamp_ltz"), TypeKind::Temporal);
        assert_eq!(kind("geometry(Point, 4326)"), TypeKind::Spatial);
        assert_eq!(kind("user_defined_type"), TypeKind::Unknown);
        assert_eq!(resolve_type_kind(Some("  "), None), TypeKind::Unknown);
        assert_eq!(resolve_type_kind(None, None), TypeKind::Unknown);
    }

    #[test]
    fn database_specific_kinds() {
        let with = |ty: &str, db| resolve_type_kind(Some(ty), Some(db));
        assert_eq!(with("timestamp", DatabaseType::SqlServer), TypeKind::Binary);
        assert_eq!(with("rowversion", DatabaseType::SqlServer), TypeKind::Binary);
        assert_eq!(with("bit", DatabaseType::Postgres), TypeKind::Binary);
        assert_eq!(with("bit varying", DatabaseType::Postgres), TypeKind::Binary);
        assert_eq!(with("timestamp", DatabaseType::Postgres), TypeKind::Temporal);
        assert_eq!(with("bit", DatabaseType::Mysql), TypeKind::Boolean);
        assert_eq!(with("long", DatabaseType::Elasticsearch), TypeKind::Integer);
        assert_eq!(with("long", DatabaseType::Oracle), TypeKind::String);
        assert_eq!(kind("byte"), TypeKind::Unknown);
    }

    #[test]
    fn numeric_check_unwraps_only_transparent_wrappers() {
        assert!(is_numeric_column_type(Some("Nullable(Decimal(18, 4))")));
        assert!(is_numeric_column_type(Some("BIGINT UNSIGNED")));
        assert!(is_numeric_column_type(Some("int4[]")));
        assert!(!is_numeric_column_type(Some("Array(UInt8)")));
        assert!(!is_numeric_column_type(Some("varchar(20)")));
        assert!(!is_numeric_column_type(Some("")));
        assert!(!is_numeric_column_type(None));
    }

    #[test]
    fn text_role_prefers_state_over_type() {
        let base = CellTextState {
            colorize: true,
            kind: TypeKind::Integer,
            is_null: false,
            is_control: false,
            is_selected: false,
            is_search_match: false,
            is_current_search_match: false,
        };
        assert_eq!(cell_text_role(&base), CellTextRole::Type);
        assert_eq!(cell_text_role(&CellTextState { is_null: true, is_selected: true, ..base }), CellTextRole::Muted);
        assert_eq!(cell_text_role(&CellTextState { colorize: false, ..base }), CellTextRole::Neutral);
        assert_eq!(cell_text_role(&CellTextState { kind: TypeKind::Unknown, ..base }), CellTextRole::Neutral);
        assert_eq!(cell_text_role(&CellTextState { is_selected: true, ..base }), CellTextRole::Neutral);
    }
}
