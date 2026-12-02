//! Vue-shaped structure drafts (`EditableStructureColumn`, `…Index`, `…ForeignKey`, `…Trigger`;
//! `lib/table/tableStructureEditorSql.ts:1-129`, "TSQ"), the draft builders and selection helpers of
//! `lib/table/tableStructureEditorState.ts` ("TSS"), and change detection
//! (`components/structure/TableStructureEditor.vue:437-511`, `:1514-1529`, "TSE").
//!
//! The drafts are GPUI-owned (plan ruling R3): camelCase like Vue, with a `#[serde(flatten)] rest`
//! map so keys this port does not know survive a round trip. "Lossless" means JSON-equal after
//! dropping null-valued keys (R4): Vue reads null and missing alike, and the optional fields here
//! skip `None`. The SQL builders take the `dbx_core::table_structure_sql` types; `to_sql_*` converts
//! through `serde_json::Value`, exactly as the Tauri IPC boundary does.

use std::sync::LazyLock;

use dbx_core::models::connection::{DatabaseConnectionInfo, DatabaseType, IdentifierCase};
use dbx_core::table_structure_sql::{
    EditableStructureColumn, EditableStructureForeignKey, EditableStructureIndex, EditableStructureTrigger,
    TableStructureCapabilities,
};
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

pub use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, TriggerInfo};
use serde_json::Number;

use super::capabilities::is_physical_table_column_order_change;
use super::data_types::{
    combine_data_type_for_database, is_mysql_character_data_type, is_mysql_enum_data_type, mysql_enum_data_type,
    split_data_type_for_database,
};

/// Reads a JSON `null` as the field's default (R4: Vue treats null like a missing key).
pub(crate) fn null_as_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Serializes `value` and reads it back as `U`, the way a value crosses the Tauri IPC boundary.
/// Every draft and metadata type here always carries the fields the target requires, so this does
/// not fail for values built by this module or read from a Vue draft.
fn through_json<T: Serialize, U: DeserializeOwned>(value: &T) -> U {
    serde_json::to_value(value).and_then(serde_json::from_value).expect("structure draft converts to its IPC shape")
}

/// Removes `key` from `map` and reads it as `T`. A null reads as `None`; a value that is not a `T`
/// stays in `map`, so it is written back unchanged instead of failing the whole draft (R4).
fn take_typed<T: DeserializeOwned>(map: &mut Map<String, Value>, key: &str) -> Option<T> {
    match map.get(key) {
        None => None,
        Some(Value::Null) => {
            map.remove(key);
            None
        }
        Some(value) => {
            let typed = serde_json::from_value(value.clone()).ok()?;
            map.remove(key);
            Some(typed)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Column extended properties (Vue `ColumnExtra`, TSQ:1-17)
// ---------------------------------------------------------------------------------------------

/// Vue `ColumnExtra` as kept in a column draft (R3, R4). GPUI-owned rather than the core type so a
/// key this port does not know survives, and so a value of an unexpected type (a fractional
/// identity seed typed into Tauri) stays in `rest` instead of failing the draft. `to_sql_columns`
/// converts it to the core `ColumnExtra`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnExtra {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_increment: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_update_current_timestamp: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<ColumnIdentity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manticore_indexed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manticore_stored: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manticore_attribute: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manticore_secondary_index: Option<bool>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl<'de> Deserialize<'de> for ColumnExtra {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut rest = Map::<String, Value>::deserialize(deserializer)?;
        Ok(Self {
            auto_increment: take_typed(&mut rest, "autoIncrement"),
            on_update_current_timestamp: take_typed(&mut rest, "onUpdateCurrentTimestamp"),
            identity: take_typed(&mut rest, "identity"),
            manticore_indexed: take_typed(&mut rest, "manticoreIndexed"),
            manticore_stored: take_typed(&mut rest, "manticoreStored"),
            manticore_attribute: take_typed(&mut rest, "manticoreAttribute"),
            manticore_secondary_index: take_typed(&mut rest, "manticoreSecondaryIndex"),
            rest,
        })
    }
}

impl ColumnExtra {
    /// The core type the SQL builders take. Unknown keys are dropped, and a seed or increment that
    /// is not an `i64` becomes `None`, as the Tauri IPC `Option<i64>` would not accept it either.
    pub fn to_core(&self) -> dbx_core::table_structure_sql::ColumnExtra {
        dbx_core::table_structure_sql::ColumnExtra {
            auto_increment: self.auto_increment,
            on_update_current_timestamp: self.on_update_current_timestamp,
            identity: self.identity.as_ref().map(|identity| dbx_core::table_structure_sql::ColumnIdentity {
                generation: identity.generation.clone(),
                seed: identity.seed_i64(),
                increment: identity.increment_i64(),
            }),
            manticore_indexed: self.manticore_indexed,
            manticore_stored: self.manticore_stored,
            manticore_attribute: self.manticore_attribute,
            manticore_secondary_index: self.manticore_secondary_index,
        }
    }
}

/// Vue `ColumnExtra.identity`. The UI stores `Number(v)` (`TSE:4806`), so `seed` and `increment`
/// are any JSON number; `seed_i64`/`increment_i64` give the integer the SQL builders accept.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnIdentity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub increment: Option<Number>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl<'de> Deserialize<'de> for ColumnIdentity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut rest = Map::<String, Value>::deserialize(deserializer)?;
        Ok(Self {
            generation: take_typed(&mut rest, "generation"),
            seed: take_typed(&mut rest, "seed"),
            increment: take_typed(&mut rest, "increment"),
            rest,
        })
    }
}

impl ColumnIdentity {
    pub fn seed_i64(&self) -> Option<i64> {
        self.seed.as_ref().and_then(Number::as_i64)
    }

    pub fn increment_i64(&self) -> Option<i64> {
        self.increment.as_ref().and_then(Number::as_i64)
    }
}

/// JavaScript `Number(text)` for the `-?[0-9]+` captures of `parseExtraToColumnExtra`: an `i64`
/// when it fits, else the nearest double.
fn js_integer_number(text: &str) -> Option<Number> {
    match text.parse::<i64>() {
        Ok(value) => Some(Number::from(value)),
        Err(_) => text.parse::<f64>().ok().and_then(Number::from_f64),
    }
}

// ---------------------------------------------------------------------------------------------
// Metadata snapshots kept in `original` (Vue `ColumnInfo`, `IndexInfo`, … in `types/database.ts`)
// ---------------------------------------------------------------------------------------------

/// Vue `ColumnInfo` (`types/database.ts:520-536`) as kept in a column draft's `original` (R3, R4).
/// Vue-required fields are plain; Vue-optional ones are `Option` and skipped when `None`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ColumnMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub data_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_schema: Option<String>,
    #[serde(default)]
    pub is_nullable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_default: Option<String>,
    #[serde(default)]
    pub is_primary_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_unique: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric_precision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric_scale: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_maximum_length: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enum_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_set: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collation: Option<String>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl From<&ColumnInfo> for ColumnMeta {
    /// Through serde. The core `is_unique` is `#[serde(default)]`, so its `false` cannot tell
    /// "absent" from "false"; it is kept absent (Vue only tests it for truthiness).
    fn from(column: &ColumnInfo) -> Self {
        let mut meta: ColumnMeta = through_json(column);
        if meta.is_unique == Some(false) {
            meta.is_unique = None;
        }
        meta
    }
}

/// Vue `IndexInfo` (`types/database.ts:545-564`) as kept in an index draft's `original`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IndexMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub is_unique: bool,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub included_columns: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_is_expression: Option<Vec<bool>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_opclasses: Option<Vec<Option<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint_backed: Option<bool>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl From<&IndexInfo> for IndexMeta {
    fn from(index: &IndexInfo) -> Self {
        through_json(index)
    }
}

/// Vue `ForeignKeyInfo` (`types/database.ts:570-578`) as kept in a foreign key draft's `original`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ForeignKeyMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub column: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_schema: Option<String>,
    #[serde(default)]
    pub ref_table: String,
    #[serde(default)]
    pub ref_column: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_update: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_delete: Option<String>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl From<&ForeignKeyInfo> for ForeignKeyMeta {
    fn from(foreign_key: &ForeignKeyInfo) -> Self {
        through_json(foreign_key)
    }
}

/// Vue `TriggerInfo` (`types/database.ts:580-592`) as kept in a trigger draft's `original`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TriggerMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub event: String,
    #[serde(default)]
    pub timing: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl From<&TriggerInfo> for TriggerMeta {
    fn from(trigger: &TriggerInfo) -> Self {
        through_json(trigger)
    }
}

// ---------------------------------------------------------------------------------------------
// Drafts (TSQ:19-76)
// ---------------------------------------------------------------------------------------------

/// Vue `EditableStructureColumn` (TSQ:19-34).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnDraft {
    pub id: String,
    pub name: String,
    pub data_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enum_values: Option<Vec<String>>,
    pub is_nullable: bool,
    /// Vue reads a null `defaultValue` / `comment` as empty (`|| ""`), so null does not fail.
    #[serde(default, deserialize_with = "null_as_default")]
    pub default_value: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub comment: String,
    pub is_primary_key: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub extra: ColumnExtra,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_set: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<ColumnMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_position: Option<usize>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub marked_for_drop: bool,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// Vue `EditableStructureIndex` (TSQ:36-53).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexDraft {
    pub id: String,
    pub name: String,
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_edited: Option<bool>,
    pub is_unique: bool,
    pub is_primary: bool,
    pub filter: String,
    pub index_type: String,
    pub included_columns: Vec<String>,
    pub comment: String,
    /// PostgreSQL `CREATE INDEX CONCURRENTLY` (TSQ:47-48).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrently: Option<bool>,
    /// Parallel to `columns`; `None` is the default operator class (TSQ:49-50).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_opclasses: Option<Vec<Option<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<IndexMeta>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub marked_for_drop: bool,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// Vue `EditableStructureForeignKey` (TSQ:55-66).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignKeyDraft {
    pub id: String,
    pub name: String,
    pub column: String,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_column: String,
    pub on_update: String,
    pub on_delete: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<ForeignKeyMeta>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub marked_for_drop: bool,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// Vue `EditableStructureTrigger` (TSQ:68-76).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerDraft {
    pub id: String,
    pub name: String,
    pub timing: String,
    pub event: String,
    pub statement: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<TriggerMeta>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub marked_for_drop: bool,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// The Tauri IPC conversion (R3): `serde_json::to_value` then `from_value`. Vue-only keys
/// (`enumValues`, `nameEdited`, `rest`) are dropped by the core types, as on the Tauri side. The
/// GPUI-owned `extra` goes through `ColumnExtra::to_core` first, so a non-integer identity value
/// becomes `None` instead of failing the conversion.
pub fn to_sql_columns(columns: &[ColumnDraft]) -> Vec<EditableStructureColumn> {
    columns
        .iter()
        .map(|column| {
            let mut value = serde_json::to_value(column).expect("column draft serializes");
            if let Value::Object(map) = &mut value {
                map.insert(
                    "extra".to_string(),
                    serde_json::to_value(column.extra.to_core()).expect("column extra serializes"),
                );
            }
            serde_json::from_value(value).expect("structure draft converts to its IPC shape")
        })
        .collect()
}

pub fn to_sql_indexes(indexes: &[IndexDraft]) -> Vec<EditableStructureIndex> {
    indexes.iter().map(through_json).collect()
}

pub fn to_sql_foreign_keys(foreign_keys: &[ForeignKeyDraft]) -> Vec<EditableStructureForeignKey> {
    foreign_keys.iter().map(through_json).collect()
}

pub fn to_sql_triggers(triggers: &[TriggerDraft]) -> Vec<EditableStructureTrigger> {
    triggers.iter().map(through_json).collect()
}

// ---------------------------------------------------------------------------------------------
// JavaScript string helpers (the TSS functions rely on JS `trim`, `/\s+/` and `slice`)
// ---------------------------------------------------------------------------------------------

/// JavaScript `WhiteSpace` + `LineTerminator` (what `String.prototype.trim` and `\s` match).
pub(crate) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_space)
}

/// `.replace(/\s+/g, " ")`.
pub(crate) fn collapse_ws(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_space = false;
    for c in value.chars() {
        if is_js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// JavaScript `Array/String.prototype.slice(start, end)` index resolution over `len` units.
fn js_range(len: usize, start: isize, end: Option<isize>) -> (usize, usize) {
    let resolve = |index: isize| -> usize {
        if index < 0 {
            (len as isize + index).max(0) as usize
        } else {
            (index as usize).min(len)
        }
    };
    let from = resolve(start);
    let to = end.map_or(len, resolve);
    (from, to.max(from))
}

/// `slice` over characters (the TSS callers only locate ASCII delimiters).
pub(crate) fn js_slice(chars: &[char], start: isize, end: Option<isize>) -> String {
    let (from, to) = js_range(chars.len(), start, end);
    chars[from..to].iter().collect()
}

/// `slice` over an ASCII string (generated index names).
fn ascii_slice(value: &str, start: isize, end: Option<isize>) -> &str {
    let (from, to) = js_range(value.len(), start, end);
    &value[from..to]
}

/// `.replace(/_+$/g, "")`.
fn trim_trailing_underscores(value: &str) -> &str {
    value.trim_end_matches('_')
}

pub(crate) fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid structure regex")
}

// ---------------------------------------------------------------------------------------------
// Column builders (TSS:651-998)
// ---------------------------------------------------------------------------------------------

static PG_IDENTITY: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)generated\s+(by\s+default|always)\s+as\s+identity"));
static PG_IDENTITY_SEQUENCE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)start\s+with\s*(-?[0-9]+)\s+increment\s+by\s*(-?[0-9]+)"));
static IDENTITY_SEED_INCREMENT: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)identity\s*\(\s*(-?[0-9]+)\s*,\s*(-?[0-9]+)\s*\)"));
static MANTICORE_SECONDARY_INDEX: LazyLock<Regex> = LazyLock::new(|| regex(r#"secondary_index\s*=\s*['"]?1['"]?"#));

/// `IDENTITY(seed, increment)` (TSS:677-684, :689-695, :700-706).
fn seed_increment_identity(lower: &str) -> Option<ColumnIdentity> {
    let caps = IDENTITY_SEED_INCREMENT.captures(lower)?;
    Some(ColumnIdentity {
        seed: js_integer_number(&caps[1]),
        increment: js_integer_number(&caps[2]),
        ..ColumnIdentity::default()
    })
}

/// `parseExtraToColumnExtra` (TSS:651-717).
pub fn parse_extra_to_column_extra(extra: Option<&str>, db: Option<DatabaseType>) -> ColumnExtra {
    use DatabaseType::*;
    let mut result = ColumnExtra::default();
    let Some(extra) = extra.filter(|extra| !extra.is_empty()) else {
        return result;
    };
    let lower = extra.to_lowercase();
    let lower = js_trim(&lower);
    if lower.is_empty() {
        return result;
    }

    match db {
        Some(Mysql) => {
            if lower.contains("auto_increment") {
                result.auto_increment = Some(true);
            }
            if lower.contains("on update current_timestamp") {
                result.on_update_current_timestamp = Some(true);
            }
        }
        Some(Postgres | Gaussdb | Kwdb | Questdb | Highgo | Uxdb | Vastbase | Kingbase) => {
            if let Some(identity) = PG_IDENTITY.captures(lower) {
                // TSS:669 compares the raw capture, so `by  default` (two spaces) reads as ALWAYS.
                let generation = if identity[1].to_uppercase() == "BY DEFAULT" { "BY DEFAULT" } else { "ALWAYS" };
                let mut column_identity =
                    ColumnIdentity { generation: Some(generation.to_string()), ..ColumnIdentity::default() };
                if let Some(sequence) = PG_IDENTITY_SEQUENCE.captures(lower) {
                    column_identity.seed = js_integer_number(&sequence[1]);
                    column_identity.increment = js_integer_number(&sequence[2]);
                }
                result.identity = Some(column_identity);
            } else if db == Some(Kingbase) {
                // SQL Server compatibility reports IDENTITY(seed, increment) (TSS:675-684).
                if let Some(identity) = seed_increment_identity(lower) {
                    result.auto_increment = Some(true);
                    result.identity = Some(identity);
                }
            }
        }
        Some(SqlServer | Dameng) => {
            if lower.contains("identity") {
                result.auto_increment = Some(true);
                if let Some(identity) = seed_increment_identity(lower) {
                    result.identity = Some(identity);
                }
            }
        }
        Some(ManticoreSearch) => {
            let tokens: Vec<&str> = lower.split(is_js_space).filter(|token| !token.is_empty()).collect();
            if tokens.contains(&"indexed") {
                result.manticore_indexed = Some(true);
            }
            if tokens.contains(&"stored") {
                result.manticore_stored = Some(true);
            }
            if tokens.contains(&"attribute") {
                result.manticore_attribute = Some(true);
            }
            if MANTICORE_SECONDARY_INDEX.is_match(lower) {
                result.manticore_secondary_index = Some(true);
            }
        }
        _ => {}
    }
    result
}

static PG_STRING_DEFAULT_CAST: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^('(?:''|[^'])*')::\s*((?:character\s+varying)|character|varchar|char|text|bpchar|name|jsonb?|xml|bytea|uuid)(?:\s*\(\s*[0-9]+\s*\))?$",
    )
});

/// `isPostgresTextualType` (TSS:770-773).
fn is_postgres_textual_type(data_type: &str) -> bool {
    const TEXTUAL: [&str; 12] = [
        "char",
        "character",
        "varchar",
        "character varying",
        "text",
        "bpchar",
        "name",
        "json",
        "jsonb",
        "xml",
        "bytea",
        "uuid",
    ];
    let base = data_type.split('(').next().unwrap_or_default();
    TEXTUAL.contains(&collapse_ws(js_trim(base)).to_lowercase().as_str())
}

/// `stripPostgresStringDefaultCast` (TSS:775-780).
fn strip_postgres_string_default_cast(default_value: &str, data_type: &str) -> String {
    if !is_postgres_textual_type(data_type) {
        return default_value.to_string();
    }
    match PG_STRING_DEFAULT_CAST.captures(js_trim(default_value)) {
        Some(caps) => caps[1].to_string(),
        None => default_value.to_string(),
    }
}

/// `isWrappedByOuterParens` (TSS:782-819).
fn is_wrapped_by_outer_parens(value: &[char]) -> bool {
    if value.len() < 2 || value[0] != '(' || value[value.len() - 1] != ')' {
        return false;
    }
    let mut depth = 0i64;
    let mut in_string = false;
    let mut in_bracket_identifier = false;
    let mut index = 0;
    while index < value.len() {
        let c = value[index];
        if in_string {
            if c == '\'' && value.get(index + 1) == Some(&'\'') {
                index += 1;
            } else if c == '\'' {
                in_string = false;
            }
        } else if in_bracket_identifier {
            if c == ']' {
                in_bracket_identifier = false;
            }
        } else if c == '\'' {
            in_string = true;
        } else if c == '[' {
            in_bracket_identifier = true;
        } else if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
            if depth < 0 || (depth == 0 && index < value.len() - 1) {
                return false;
            }
        }
        index += 1;
    }
    depth == 0
}

/// `stripSqlServerDefaultOuterParens` (TSS:821-827).
fn strip_sql_server_default_outer_parens(default_value: &str) -> String {
    let mut value = js_trim(default_value).to_string();
    loop {
        let chars: Vec<char> = value.chars().collect();
        if !is_wrapped_by_outer_parens(&chars) {
            return value;
        }
        value = js_trim(&js_slice(&chars, 1, Some(-1))).to_string();
    }
}

/// `columnDefaultForEditor` (TSS:829-839).
fn column_default_for_editor(column: &ColumnInfo, db: Option<DatabaseType>) -> String {
    let Some(default_value) = column.column_default.as_deref() else {
        return String::new();
    };
    match db {
        // MySQL metadata reports `DEFAULT ''` as an empty string; keep it distinct from no default.
        Some(DatabaseType::Mysql) if default_value.is_empty() && is_mysql_character_data_type(&column.data_type) => {
            "''".to_string()
        }
        Some(DatabaseType::Postgres) => strip_postgres_string_default_cast(default_value, &column.data_type),
        Some(DatabaseType::SqlServer) => strip_sql_server_default_outer_parens(default_value),
        _ => default_value.to_string(),
    }
}

/// `columnDataTypeForEditor` (TSS:841-864).
fn column_data_type_for_editor(column: &ColumnInfo, db: Option<DatabaseType>) -> String {
    const CHARACTER_LENGTH_METADATA_TYPES: [&str; 11] = [
        "binary",
        "bpchar",
        "char",
        "character",
        "character varying",
        "nchar",
        "nvarchar",
        "nvarchar2",
        "varbinary",
        "varchar",
        "varchar2",
    ];
    const NUMERIC_PRECISION_METADATA_TYPES: [&str; 3] = ["decimal", "number", "numeric"];
    const XUGU_SINGLE_PRECISION_METADATA_TYPES: [&str; 6] =
        ["bit", "time", "time with time zone", "timestamp", "timestamp with time zone", "varbit"];

    let parsed = split_data_type_for_database(db, &column.data_type);
    if !parsed.params.is_empty() {
        return column.data_type.clone();
    }
    let base_type = collapse_ws(js_trim(&parsed.base_type));
    let normalized = base_type.to_lowercase();
    let normalized = normalized.as_str();
    if CHARACTER_LENGTH_METADATA_TYPES.contains(&normalized) {
        if let Some(length) = column.character_maximum_length.filter(|length| *length > 0) {
            return combine_data_type_for_database(db, &base_type, &length.to_string());
        }
    }
    if db == Some(DatabaseType::Xugu) && XUGU_SINGLE_PRECISION_METADATA_TYPES.contains(&normalized) {
        if let Some(precision) = column.numeric_precision {
            let minimum = if normalized == "bit" || normalized == "varbit" { 1 } else { 0 };
            if precision >= minimum {
                return combine_data_type_for_database(db, &base_type, &precision.to_string());
            }
        }
    }
    if NUMERIC_PRECISION_METADATA_TYPES.contains(&normalized) {
        if let Some(precision) = column.numeric_precision.filter(|precision| *precision > 0) {
            let scale =
                column.numeric_scale.filter(|scale| *scale >= 0).map(|scale| format!(",{scale}")).unwrap_or_default();
            return combine_data_type_for_database(db, &base_type, &format!("{precision}{scale}"));
        }
    }
    column.data_type.clone()
}

/// `createColumnDrafts` (TSS:866-888).
pub fn create_column_drafts(columns: &[ColumnInfo], db: Option<DatabaseType>) -> Vec<ColumnDraft> {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let default_value = column_default_for_editor(column, db);
            let enum_values =
                is_mysql_enum_data_type(db, &column.data_type).then(|| column.enum_values.clone().unwrap_or_default());
            let data_type = match enum_values.as_deref() {
                Some(values) if !values.is_empty() => mysql_enum_data_type(values),
                _ => column_data_type_for_editor(column, db),
            };
            let mut original = ColumnMeta::from(column);
            original.data_type = data_type.clone();
            original.column_default = column.column_default.as_ref().map(|_| default_value.clone());
            ColumnDraft {
                id: format!("existing:{}", column.name),
                name: column.name.clone(),
                data_type,
                enum_values,
                is_nullable: column.is_nullable,
                default_value,
                comment: column.comment.clone().unwrap_or_default(),
                is_primary_key: column.is_primary_key,
                extra: parse_extra_to_column_extra(column.extra.as_deref(), db),
                character_set: Some(column.character_set.clone().unwrap_or_default()),
                collation: Some(column.collation.clone().unwrap_or_default()),
                original: Some(original),
                original_position: Some(index),
                marked_for_drop: false,
                rest: Map::new(),
            }
        })
        .collect()
}

/// `copyableColumnExtra` (TSS:905-909): keys and generated-value state are table-level concerns.
fn copyable_column_extra(extra: &ColumnExtra) -> ColumnExtra {
    ColumnExtra { auto_increment: None, identity: None, ..extra.clone() }
}

/// `createCopiedColumnDrafts` (TSS:890-903): another table's columns become new columns, with no
/// `original` (the SQL builder would otherwise alter them as existing columns).
pub fn create_copied_column_drafts(
    columns: &[ColumnInfo],
    db: Option<DatabaseType>,
    create_id: &mut dyn FnMut() -> String,
) -> Vec<ColumnDraft> {
    create_column_drafts(columns, db)
        .into_iter()
        .map(|column| ColumnDraft {
            id: format!("new:{}", create_id()),
            is_primary_key: false,
            extra: copyable_column_extra(&column.extra),
            original: None,
            original_position: None,
            ..column
        })
        .collect()
}

/// `cloneColumnDraftAsNew` (TSS:911-927): a new column not linked to metadata or key state.
pub fn clone_column_draft_as_new(column: &ColumnDraft, create_id: &mut dyn FnMut() -> String) -> ColumnDraft {
    ColumnDraft {
        id: format!("new:{}", create_id()),
        name: column.name.clone(),
        data_type: column.data_type.clone(),
        enum_values: column.enum_values.clone(),
        is_nullable: column.is_nullable,
        default_value: column.default_value.clone(),
        comment: column.comment.clone(),
        is_primary_key: false,
        extra: copyable_column_extra(&column.extra),
        character_set: column.character_set.clone(),
        collation: column.collation.clone(),
        original: None,
        original_position: None,
        marked_for_drop: false,
        rest: Map::new(),
    }
}

/// `findColumnDraftByName` (TSS:950-963): exact name first, then a unique case-insensitive match.
fn find_column_draft_by_name(columns: &[ColumnDraft], names: &[&str], used: &[bool]) -> Option<usize> {
    for name in names {
        if let Some(index) = columns.iter().enumerate().position(|(index, column)| !used[index] && column.name == *name)
        {
            return Some(index);
        }
    }
    for name in names {
        let lower = name.to_lowercase();
        let matches: Vec<usize> = columns
            .iter()
            .enumerate()
            .filter(|(index, column)| !used[*index] && column.name.to_lowercase() == lower)
            .map(|(index, _)| index)
            .collect();
        if let [only] = matches.as_slice() {
            return Some(*only);
        }
    }
    None
}

/// `rehydrateColumnDraftsFromMetadata` (TSS:965-998).
pub fn rehydrate_column_drafts_from_metadata(
    drafts: &[ColumnDraft],
    columns: &[ColumnInfo],
    db: Option<DatabaseType>,
) -> Vec<ColumnDraft> {
    let metadata = create_column_drafts(columns, db);
    if metadata.is_empty() {
        return drafts.to_vec();
    }
    if drafts.is_empty() {
        return metadata;
    }

    let mut used = vec![false; metadata.len()];
    let mut next_columns = Vec::with_capacity(drafts.len());
    for column in drafts {
        if column.original.is_none() && column.id.starts_with("new:") {
            next_columns.push(column.clone());
            continue;
        }
        let needs_hydration = column.original.is_none() || column.original_position.is_none();
        // `uniqueNames` (TSS:938-948): falsy names skipped, first occurrence kept.
        let mut candidates: Vec<&str> = Vec::new();
        let candidate_names = [
            column.original.as_ref().map(|original| original.name.as_str()),
            column.id.strip_prefix("existing:"),
            Some(column.name.as_str()),
        ];
        for name in candidate_names.into_iter().flatten() {
            if !name.is_empty() && !candidates.contains(&name) {
                candidates.push(name);
            }
        }
        let Some(metadata_index) = find_column_draft_by_name(&metadata, &candidates, &used) else {
            next_columns.push(column.clone());
            continue;
        };
        used[metadata_index] = true;
        let metadata_draft = &metadata[metadata_index];
        let hydrate_enum = is_mysql_enum_data_type(db, &column.data_type)
            && column.enum_values.is_none()
            && metadata_draft.enum_values.is_some();
        if !needs_hydration && !hydrate_enum {
            next_columns.push(column.clone());
            continue;
        }
        let mut next = column.clone();
        if hydrate_enum {
            next.data_type = metadata_draft.data_type.clone();
        }
        next.enum_values = column.enum_values.clone().or_else(|| metadata_draft.enum_values.clone());
        next.original = if hydrate_enum {
            metadata_draft.original.clone()
        } else {
            column.original.clone().or_else(|| metadata_draft.original.clone())
        };
        next.original_position = column.original_position.or(metadata_draft.original_position);
        next_columns.push(next);
    }

    if !used.contains(&true) {
        return metadata.into_iter().chain(drafts.iter().cloned()).collect();
    }
    let missing = metadata.into_iter().zip(used).filter(|(_, used)| !used).map(|(draft, _)| draft);
    next_columns.into_iter().chain(missing).collect()
}

// ---------------------------------------------------------------------------------------------
// Selection helpers (TSS:4-55, :1409-1435)
// ---------------------------------------------------------------------------------------------

/// `hasExistingColumnTypeChange` (TSS:4-6).
pub fn has_existing_column_type_change(columns: &[ColumnDraft]) -> bool {
    columns.iter().any(|column| {
        column
            .original
            .as_ref()
            .is_some_and(|original| !column.marked_for_drop && column.data_type != original.data_type)
    })
}

/// `resolveColumnSelectionActiveId` (TSS:8-15). `selected` is the selection set in insertion order.
pub fn resolve_column_selection_active_id(
    columns: &[ColumnDraft],
    selected: &[String],
    preferred: &str,
) -> Option<String> {
    if selected.iter().any(|id| id == preferred) {
        return Some(preferred.to_string());
    }
    columns
        .iter()
        .rev()
        .find(|column| !column.marked_for_drop && selected.contains(&column.id))
        .map(|column| column.id.clone())
}

/// Vue `Pick<DatabaseConnectionInfo, "unquotedIdentifierCase" | "quotedIdentifierCase">` (TSS:21).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentifierCaseInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unquoted_identifier_case: Option<IdentifierCase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted_identifier_case: Option<IdentifierCase>,
}

impl From<&DatabaseConnectionInfo> for IdentifierCaseInfo {
    fn from(info: &DatabaseConnectionInfo) -> Self {
        Self {
            unquoted_identifier_case: info.unquoted_identifier_case,
            quoted_identifier_case: info.quoted_identifier_case,
        }
    }
}

/// `defaultTableStructureIdentifierCaseInfo` (TSS:23-37): (unquoted, quoted).
fn default_identifier_case(db: Option<DatabaseType>) -> (IdentifierCase, IdentifierCase) {
    use DatabaseType::*;
    match db {
        Some(Postgres | Redshift | OpenGauss | Gaussdb | Highgo | Uxdb) => {
            (IdentifierCase::Lower, IdentifierCase::Mixed)
        }
        Some(Oracle | OceanbaseOracle | Dameng | Kingbase | Vastbase | Goldendb | Yashandb) => {
            (IdentifierCase::Upper, IdentifierCase::Mixed)
        }
        Some(ClickHouse) => (IdentifierCase::Mixed, IdentifierCase::Mixed),
        _ => (IdentifierCase::Lower, IdentifierCase::Lower),
    }
}

/// `tableStructureIdentifierComparisonKey` (TSS:45-55).
pub fn table_structure_identifier_comparison_key(
    name: &str,
    db: Option<DatabaseType>,
    info: Option<&IdentifierCaseInfo>,
) -> String {
    let value = js_trim(name);
    let (default_unquoted, default_quoted) = default_identifier_case(db);
    let unquoted = info.and_then(|info| info.unquoted_identifier_case).unwrap_or(default_unquoted);
    let quoted = info.and_then(|info| info.quoted_identifier_case).unwrap_or(default_quoted);
    let normalized_unquoted = match unquoted {
        IdentifierCase::Lower => value.to_lowercase(),
        IdentifierCase::Upper => value.to_uppercase(),
        IdentifierCase::Mixed => value.to_string(),
    };
    if unquoted == IdentifierCase::Mixed {
        return format!("exact:{value}");
    }
    if quoted == IdentifierCase::Mixed && value != normalized_unquoted {
        return format!("quoted:{value}");
    }
    format!("unquoted:{normalized_unquoted}")
}

/// `resolveInsertColumnIndex` (TSS:1408-1414): after the selected row, else append. Dropped rows
/// are not insertion anchors.
pub fn resolve_insert_column_index(columns: &[ColumnDraft], selected: Option<&str>) -> usize {
    let Some(selected) = selected.filter(|selected| !selected.is_empty()) else {
        return columns.len();
    };
    columns
        .iter()
        .position(|column| column.id == selected && !column.marked_for_drop)
        .map_or(columns.len(), |index| index + 1)
}

/// `structureColumnSelectionRange` (TSS:1416-1435): the shift-click range in visible order, without
/// rows marked for drop.
pub fn structure_column_selection_range(columns: &[ColumnDraft], anchor: &str, current: &str) -> Vec<String> {
    let anchor_index = columns.iter().position(|column| column.id == anchor);
    let current_index = columns.iter().position(|column| column.id == current);
    let (Some(anchor_index), Some(current_index)) = (anchor_index, current_index) else {
        return if columns.iter().any(|column| column.id == current && !column.marked_for_drop) {
            vec![current.to_string()]
        } else {
            Vec::new()
        };
    };
    let (start, end) = (anchor_index.min(current_index), anchor_index.max(current_index));
    columns[start..=end].iter().filter(|column| !column.marked_for_drop).map(|column| column.id.clone()).collect()
}

/// `hasLocalTableColumnOrderChange` (TSC:403-409). Databases without physical reorder keep existing
/// columns in ordinal order and append new ones; compare against that post-save layout.
pub fn has_local_table_column_order_change(columns: &[ColumnDraft]) -> bool {
    let active: Vec<usize> = (0..columns.len()).filter(|&index| !columns[index].marked_for_drop).collect();
    let mut existing: Vec<usize> = active.iter().copied().filter(|&index| columns[index].original.is_some()).collect();
    // Stable, like `Array.prototype.sort`; a missing position sorts as `Number.MAX_SAFE_INTEGER`.
    existing.sort_by_key(|&index| columns[index].original_position.unwrap_or(usize::MAX));
    let database_order =
        existing.into_iter().chain(active.iter().copied().filter(|&index| columns[index].original.is_none()));
    active.iter().zip(database_order).any(|(current, database)| *current != database)
}

// ---------------------------------------------------------------------------------------------
// Index, foreign key and trigger builders (TSS:1000-1127, TSC:384-387)
// ---------------------------------------------------------------------------------------------

/// `normalizeStructureIndexType` (TSS:1000-1003): Postgres `btree` → `BTREE`.
pub fn normalize_structure_index_type(index_type: Option<&str>) -> String {
    js_trim(index_type.unwrap_or_default()).to_uppercase()
}

/// `sameStructureIndexType` (TSS:1005-1008).
pub fn same_structure_index_type(left: Option<&str>, right: Option<&str>) -> bool {
    normalize_structure_index_type(left) == normalize_structure_index_type(right)
}

/// `filterStructureIndexColumnOptions` (TSS:1010-1017): selected columns stay removable after they
/// leave the table.
pub fn filter_structure_index_column_options(available: &[String], selected: &[String], search: &str) -> Vec<String> {
    let mut options: Vec<String> = Vec::new();
    let unavailable_selected =
        selected.iter().filter(|column| !js_trim(column).is_empty() && !available.contains(column));
    for column in unavailable_selected.chain(available.iter()) {
        if !options.contains(column) {
            options.push(column.clone());
        }
    }
    let query = js_trim(search).to_lowercase();
    if query.is_empty() {
        return options;
    }
    options.into_iter().filter(|column| column.to_lowercase().contains(&query)).collect()
}

/// `createIndexDrafts` (TSS:1019-1036).
pub fn create_index_drafts(indexes: &[IndexInfo]) -> Vec<IndexDraft> {
    indexes
        .iter()
        .map(|index| IndexDraft {
            id: format!("existing:{}", index.name),
            name: index.name.clone(),
            columns: index.columns.clone(),
            name_edited: Some(true),
            is_unique: index.is_unique,
            is_primary: index.is_primary,
            filter: index.filter.clone().unwrap_or_default(),
            // Match the select options (BTREE/GIN/…); Postgres `pg_am.amname` is lowercase.
            index_type: normalize_structure_index_type(index.index_type.as_deref()),
            included_columns: index.included_columns.clone().unwrap_or_default(),
            comment: index.comment.clone().unwrap_or_default(),
            concurrently: None,
            column_opclasses: Some(index.column_opclasses.clone()),
            original: Some(IndexMeta::from(index)),
            marked_for_drop: false,
            rest: Map::new(),
        })
        .collect()
}

/// `createForeignKeyDrafts` (TSS:1038-1065): rows of one multi-column key are grouped by name,
/// referenced table and actions, in first-seen order.
pub fn create_foreign_key_drafts(foreign_keys: &[ForeignKeyInfo]) -> Vec<ForeignKeyDraft> {
    let mut groups: Vec<(String, Vec<&ForeignKeyInfo>)> = Vec::new();
    for foreign_key in foreign_keys {
        let key = [
            foreign_key.name.as_str(),
            foreign_key.ref_schema.as_deref().unwrap_or_default(),
            foreign_key.ref_table.as_str(),
            foreign_key.on_update.as_deref().unwrap_or_default(),
            foreign_key.on_delete.as_deref().unwrap_or_default(),
        ]
        .join("\u{0}");
        match groups.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, group)) => group.push(foreign_key),
            None => groups.push((key, vec![foreign_key])),
        }
    }

    groups
        .into_iter()
        .enumerate()
        .map(|(index, (_, group))| {
            let first = group[0];
            let mut original = ForeignKeyMeta::from(first);
            original.column =
                group.iter().map(|foreign_key| foreign_key.column.as_str()).collect::<Vec<_>>().join(", ");
            original.ref_column =
                group.iter().map(|foreign_key| foreign_key.ref_column.as_str()).collect::<Vec<_>>().join(", ");
            ForeignKeyDraft {
                id: format!("existing:{}:{index}", first.name),
                name: first.name.clone(),
                column: original.column.clone(),
                ref_schema: first.ref_schema.clone().unwrap_or_default(),
                ref_table: first.ref_table.clone(),
                ref_column: original.ref_column.clone(),
                on_update: first.on_update.clone().unwrap_or_default(),
                on_delete: first.on_delete.clone().unwrap_or_default(),
                original: Some(original),
                marked_for_drop: false,
                rest: Map::new(),
            }
        })
        .collect()
}

/// `createTriggerDrafts` (TSS:1067-1077).
pub fn create_trigger_drafts(triggers: &[TriggerInfo]) -> Vec<TriggerDraft> {
    triggers
        .iter()
        .map(|trigger| TriggerDraft {
            id: format!("existing:{}", trigger.name),
            name: trigger.name.clone(),
            timing: trigger.timing.clone(),
            event: trigger.event.clone(),
            statement: trigger.statement.clone().unwrap_or_default(),
            original: Some(TriggerMeta::from(trigger)),
            marked_for_drop: false,
            rest: Map::new(),
        })
        .collect()
}

/// `canEditStructuredTriggerDraft` (TSS:1079-1081): existing Oracle triggers stay read-only.
pub fn can_edit_structured_trigger_draft(db: Option<DatabaseType>, trigger: &TriggerDraft) -> bool {
    trigger.original.is_none() || db.is_some_and(|db| db != DatabaseType::Oracle)
}

/// `toColumnNames` (TSS:1083-1085).
pub fn to_column_names(columns: &[String]) -> String {
    columns.join(", ")
}

/// `AUTO_INDEX_NAME_MAX_LENGTH` (TSS:1087).
pub const AUTO_INDEX_NAME_MAX_LENGTH: usize = 63;

/// `normalizeIndexNamePart` (TSS:1089-1098).
fn normalize_index_name_part(value: &str) -> String {
    let trimmed = js_trim(value);
    let quoted = [('[', ']'), ('`', '`'), ('"', '"')]
        .iter()
        .any(|(open, close)| trimmed.starts_with(*open) && trimmed.ends_with(*close));
    let unquoted = if quoted {
        let chars: Vec<char> = trimmed.chars().collect();
        js_slice(&chars, 1, Some(-1))
    } else {
        trimmed.to_string()
    };
    // `.replace(/[^a-zA-Z0-9]+/g, "_").replace(/_+/g, "_")`, then trim `_` and upper-case.
    let mut out = String::new();
    for c in js_trim(&unquoted).chars() {
        let c = if c.is_ascii_alphanumeric() { c } else { '_' };
        if !(c == '_' && out.ends_with('_')) {
            out.push(c);
        }
    }
    out.trim_matches('_').to_ascii_uppercase()
}

/// `truncateIndexName` (TSS:1100-1105).
fn truncate_index_name(value: &str, max_len: usize) -> String {
    const SUFFIX: &str = "_IDX";
    if value.len() <= max_len {
        return value.to_string();
    }
    let max = max_len as isize;
    if !value.ends_with(SUFFIX) {
        return trim_trailing_underscores(ascii_slice(value, 0, Some(max))).to_string();
    }
    format!("{}{SUFFIX}", trim_trailing_underscores(ascii_slice(value, 0, Some(max - SUFFIX.len() as isize))))
}

/// `generateIndexName` (TSS:1107-1111).
pub fn generate_index_name(table: &str, columns: &[String], max_len: usize) -> String {
    let parts: Vec<String> = std::iter::once(table)
        .chain(columns.iter().map(String::as_str))
        .map(normalize_index_name_part)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    truncate_index_name(&format!("{}_IDX", parts.join("_")), max_len)
}

/// `generateUniqueIndexName` (TSS:1113-1127): `_2`, `_3`, … until the name is free.
pub fn generate_unique_index_name(table: &str, columns: &[String], existing: &[String], max_len: usize) -> String {
    let base = generate_index_name(table, columns, max_len);
    if base.is_empty() {
        return String::new();
    }
    let taken: Vec<String> =
        existing.iter().map(|name| js_trim(name).to_lowercase()).filter(|name| !name.is_empty()).collect();
    if !taken.contains(&base.to_lowercase()) {
        return base;
    }
    for counter in 2..10_000 {
        let suffix = format!("_{counter}");
        let stem = if base.len() + suffix.len() <= max_len {
            base.as_str()
        } else {
            trim_trailing_underscores(ascii_slice(&base, 0, Some(max_len as isize - suffix.len() as isize)))
        };
        let candidate = format!("{stem}{suffix}");
        if !taken.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    base
}

/// `buildStructureTargetLabel` (TSS:1467-1472).
pub fn build_structure_target_label(
    connection: Option<&str>,
    database: Option<&str>,
    schema: Option<&str>,
    table: Option<&str>,
) -> String {
    let mut parts = vec![connection, database];
    if schema.is_some_and(|schema| !schema.is_empty()) && schema != database {
        parts.push(schema);
    }
    if table.is_some_and(|table| !table.is_empty()) {
        parts.push(table);
    }
    parts.into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" / ")
}

/// `sanitizeStructureIndexesForCapabilities` (TSC:384-387): drop INCLUDE columns the dialect cannot
/// build.
pub fn sanitize_structure_indexes_for_capabilities(
    indexes: Vec<IndexDraft>,
    caps: &TableStructureCapabilities,
) -> Vec<IndexDraft> {
    if caps.index_include || indexes.iter().all(|index| index.included_columns.is_empty()) {
        return indexes;
    }
    indexes
        .into_iter()
        .map(|mut index| {
            index.included_columns.clear();
            index
        })
        .collect()
}

/// `isForeignKeyConstraint` (`lib/table/constraintPresentation.ts:9-12`): trimmed, upper-cased,
/// and PostgreSQL's bare `F` contype.
pub fn is_foreign_key_constraint(constraint: &ConstraintInfo) -> bool {
    let constraint_type = js_trim(&constraint.constraint_type).to_uppercase();
    constraint_type == "FOREIGN KEY" || constraint_type == "F"
}

/// `constraintsForConstraintsTab` (`constraintPresentation.ts:23-26`): foreign keys move to their
/// own tab when it is shown.
pub fn constraints_for_constraints_tab(
    constraints: &[ConstraintInfo],
    has_foreign_keys_tab: bool,
) -> Vec<ConstraintInfo> {
    if !has_foreign_keys_tab {
        return constraints.to_vec();
    }
    constraints.iter().filter(|constraint| !is_foreign_key_constraint(constraint)).cloned().collect()
}

// ---------------------------------------------------------------------------------------------
// Change detection (TSE:437-511, :1514-1529)
// ---------------------------------------------------------------------------------------------

/// Vue `TableStructureRefreshScope` (TSL:4-11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshScope {
    pub columns: bool,
    pub indexes: bool,
    pub foreign_keys: bool,
    pub constraints: bool,
    pub triggers: bool,
    pub table_comment: bool,
}

impl RefreshScope {
    pub const ALL: Self = Self {
        columns: true,
        indexes: true,
        foreign_keys: true,
        constraints: true,
        triggers: true,
        table_comment: true,
    };
}

/// What `columnChanged` reads from the editor: `databaseType`, `connection.db_type` and
/// `showExtendedProperties` (TSE:873, :962).
#[derive(Clone, Copy, Debug)]
pub struct ChangeContext {
    pub db: Option<DatabaseType>,
    pub connection_db: Option<DatabaseType>,
    pub show_extended_properties: bool,
}

/// `sameText` (TSE:443-445): null and missing read as "".
pub fn same_text(left: Option<&str>, right: Option<&str>) -> bool {
    left.unwrap_or_default() == right.unwrap_or_default()
}

/// `sameList` (TSE:437-441): null and missing read as `[]`.
pub fn same_list(left: Option<&[String]>, right: Option<&[String]>) -> bool {
    left.unwrap_or_default() == right.unwrap_or_default()
}

/// `columnChanged` (TSE:447-462). `index` is the row's current position. The extended-property
/// check compares the parsed extras (`JSON.stringify` equality in Vue, which is also key-order
/// sensitive; see the Task 2 report).
pub fn column_changed(column: &ColumnDraft, index: usize, ctx: &ChangeContext) -> bool {
    let Some(original) = column.original.as_ref().filter(|_| !column.marked_for_drop) else {
        return true;
    };
    is_physical_table_column_order_change(ctx.db, ctx.connection_db, column.original_position, index)
        || column.name != original.name
        || column.data_type != original.data_type
        || column.is_nullable != original.is_nullable
        || !same_text(Some(column.default_value.as_str()), original.column_default.as_deref())
        || !same_text(Some(column.comment.as_str()), original.comment.as_deref())
        || column.is_primary_key != original.is_primary_key
        || !same_text(column.character_set.as_deref(), original.character_set.as_deref())
        || !same_text(column.collation.as_deref(), original.collation.as_deref())
        || (ctx.show_extended_properties
            && column.extra != parse_extra_to_column_extra(original.extra.as_deref(), ctx.db))
}

/// `indexChanged` (TSE:464-477). A set `concurrently` flag always counts as a change.
pub fn index_changed(index: &IndexDraft) -> bool {
    let Some(original) = index.original.as_ref().filter(|_| !index.marked_for_drop) else {
        return true;
    };
    index.name != original.name
        || !same_list(Some(index.columns.as_slice()), Some(original.columns.as_slice()))
        || index.is_unique != original.is_unique
        || !same_text(Some(index.filter.as_str()), original.filter.as_deref())
        || !same_structure_index_type(Some(index.index_type.as_str()), original.index_type.as_deref())
        || !same_list(Some(index.included_columns.as_slice()), original.included_columns.as_deref())
        || !same_text(Some(index.comment.as_str()), original.comment.as_deref())
        || index.concurrently.unwrap_or(false)
}

/// `foreignKeyChanged` (TSE:479-491).
pub fn foreign_key_changed(foreign_key: &ForeignKeyDraft) -> bool {
    let Some(original) = foreign_key.original.as_ref().filter(|_| !foreign_key.marked_for_drop) else {
        return true;
    };
    foreign_key.name != original.name
        || foreign_key.column != original.column
        || !same_text(Some(foreign_key.ref_schema.as_str()), original.ref_schema.as_deref())
        || foreign_key.ref_table != original.ref_table
        || foreign_key.ref_column != original.ref_column
        || !same_text(Some(foreign_key.on_update.as_str()), original.on_update.as_deref())
        || !same_text(Some(foreign_key.on_delete.as_str()), original.on_delete.as_deref())
}

/// `triggerChanged` (TSE:493-497).
pub fn trigger_changed(trigger: &TriggerDraft) -> bool {
    let Some(original) = trigger.original.as_ref().filter(|_| !trigger.marked_for_drop) else {
        return true;
    };
    trigger.name != original.name
        || trigger.timing != original.timing
        || trigger.event != original.event
        || !same_text(Some(trigger.statement.as_str()), original.statement.as_deref())
}

/// The editor's draft-level state (the TSE:1123-1141 refs plus the draft lists), shared by
/// preview, apply and persist.
#[derive(Clone, Debug, Default)]
pub struct StructureDraftState {
    pub create_mode: bool,
    pub new_table_name: String,
    pub table_comment: String,
    pub original_table_comment: String,
    pub mysql_table_engine: String,
    pub original_mysql_table_engine: String,
    pub mysql_auto_increment_value: Option<String>,
    pub original_mysql_auto_increment_value: Option<String>,
    pub table_owner: String,
    pub original_table_owner: String,
    pub columns: Vec<ColumnDraft>,
    pub indexes: Vec<IndexDraft>,
    pub foreign_keys: Vec<ForeignKeyDraft>,
    pub constraints: Vec<ConstraintInfo>,
    pub constraints_loaded: bool,
    pub triggers: Vec<TriggerDraft>,
    pub triggers_loaded: bool,
}

/// Field-wise; the core `ConstraintInfo` has no `PartialEq`, so constraints compare as JSON.
impl PartialEq for StructureDraftState {
    fn eq(&self, other: &Self) -> bool {
        let constraints_json = |constraints: &[ConstraintInfo]| -> Vec<Value> {
            constraints.iter().map(|constraint| serde_json::to_value(constraint).unwrap_or(Value::Null)).collect()
        };
        self.create_mode == other.create_mode
            && self.new_table_name == other.new_table_name
            && self.table_comment == other.table_comment
            && self.original_table_comment == other.original_table_comment
            && self.mysql_table_engine == other.mysql_table_engine
            && self.original_mysql_table_engine == other.original_mysql_table_engine
            && self.mysql_auto_increment_value == other.mysql_auto_increment_value
            && self.original_mysql_auto_increment_value == other.original_mysql_auto_increment_value
            && self.table_owner == other.table_owner
            && self.original_table_owner == other.original_table_owner
            && self.columns == other.columns
            && self.indexes == other.indexes
            && self.foreign_keys == other.foreign_keys
            && self.constraints_loaded == other.constraints_loaded
            && self.triggers == other.triggers
            && self.triggers_loaded == other.triggers_loaded
            && constraints_json(&self.constraints) == constraints_json(&other.constraints)
    }
}

/// What `hasPendingStructureChanges` reads besides the drafts (TSE:1142-1144).
#[derive(Clone, Copy, Debug)]
pub struct PendingContext {
    pub change: ChangeContext,
    pub can_build_mysql_auto_increment: bool,
    pub supports_table_owner: bool,
}

impl StructureDraftState {
    /// `captureStructureRefreshScope` (TSE:499-511). Constraints have no draft of their own but a
    /// save can change them, so a loaded Constraints tab is always refreshed (TSE:504-507).
    pub fn capture_refresh_scope(&self, ctx: &ChangeContext) -> RefreshScope {
        RefreshScope {
            columns: self.columns.iter().enumerate().any(|(index, column)| column_changed(column, index, ctx)),
            indexes: self.indexes.iter().any(index_changed),
            foreign_keys: self.foreign_keys.iter().any(foreign_key_changed),
            constraints: self.constraints_loaded,
            triggers: self.triggers.iter().any(trigger_changed),
            table_comment: self.table_comment != self.original_table_comment,
        }
    }

    /// `hasPendingStructureChanges` (TSE:1514-1529). In create mode any draft row, a non-blank name
    /// or comment, or an engine change is pending; otherwise the refresh scope (without
    /// constraints), a case-insensitive engine change, the buildable auto-increment counter and the
    /// trimmed owner.
    pub fn has_pending_changes(&self, ctx: &PendingContext) -> bool {
        if self.create_mode {
            return !js_trim(&self.new_table_name).is_empty()
                || !js_trim(&self.table_comment).is_empty()
                || self.mysql_table_engine != self.original_mysql_table_engine
                || !self.columns.is_empty()
                || !self.indexes.is_empty()
                || !self.foreign_keys.is_empty()
                || !self.triggers.is_empty();
        }
        let scope = self.capture_refresh_scope(&ctx.change);
        scope.columns
            || scope.indexes
            || scope.foreign_keys
            || scope.triggers
            || scope.table_comment
            || self.mysql_table_engine.to_lowercase() != self.original_mysql_table_engine.to_lowercase()
            || (ctx.can_build_mysql_auto_increment
                && self.mysql_auto_increment_value != self.original_mysql_auto_increment_value)
            || (ctx.supports_table_owner && js_trim(&self.table_owner) != js_trim(&self.original_table_owner))
    }
}
