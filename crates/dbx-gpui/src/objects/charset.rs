//! MySQL character set and collation options (`lib/database/createDatabaseCharsetOptions.ts`):
//! the server metadata parsed from `SHOW CHARACTER SET` / `SHOW COLLATION`, the built-in fallback,
//! and the collation follow-up when the charset changes. The structure editor's column charset
//! cells and the Create Database dialog share it.

use std::collections::BTreeMap;

use dbx_core::types::QueryResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `CREATE_DATABASE_CHARSET_OPTIONS` (`CDC:11`).
pub const CREATE_DATABASE_CHARSET_OPTIONS: [&str; 9] =
    ["utf8mb4", "utf8", "gbk", "latin1", "ascii", "big5", "gb2312", "utf16", "utf32"];

/// `FALLBACK_COLLATION_OPTIONS` (`CDC:13-24`).
const FALLBACK_COLLATION_OPTIONS: [(&str, &[&str]); 10] = [
    ("ascii", &["ascii_general_ci", "ascii_bin"]),
    ("big5", &["big5_chinese_ci", "big5_bin"]),
    ("gb2312", &["gb2312_chinese_ci", "gb2312_bin"]),
    ("gbk", &["gbk_chinese_ci", "gbk_bin"]),
    ("latin1", &["latin1_swedish_ci", "latin1_general_ci", "latin1_bin"]),
    ("utf16", &["utf16_general_ci", "utf16_unicode_ci", "utf16_bin"]),
    ("utf32", &["utf32_general_ci", "utf32_unicode_ci", "utf32_bin"]),
    ("utf8", &["utf8mb3_general_ci", "utf8mb3_unicode_ci", "utf8mb3_bin"]),
    ("utf8mb3", &["utf8mb3_general_ci", "utf8mb3_unicode_ci", "utf8mb3_bin"]),
    ("utf8mb4", &["utf8mb4_unicode_ci", "utf8mb4_general_ci", "utf8mb4_bin"]),
];

/// Vue `CreateDatabaseCharsetMetadata` (`CDC:6-9`). The collation lists are keyed by
/// [`normalize_create_database_charset_key`]; the first entry of a list is the charset's default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharsetMetadata {
    pub charsets: Vec<String>,
    pub collations_by_charset: BTreeMap<String, Vec<String>>,
}

fn fallback_collations() -> BTreeMap<String, Vec<String>> {
    FALLBACK_COLLATION_OPTIONS
        .iter()
        .map(|(charset, collations)| (charset.to_string(), collations.iter().map(|c| c.to_string()).collect()))
        .collect()
}

/// `normalizeCreateDatabaseCharset` (`CDC:26`): trimmed, case kept.
pub fn normalize_create_database_charset(value: &str) -> String {
    js_trim(value).to_string()
}

/// `normalizeCreateDatabaseCharsetKey` (`CDC:30`): lower case, `utf8` read as `utf8mb3`.
pub fn normalize_create_database_charset_key(value: &str) -> String {
    let normalized = normalize_create_database_charset(value).to_lowercase();
    if normalized == "utf8" {
        "utf8mb3".to_string()
    } else {
        normalized
    }
}

/// `fallbackCreateDatabaseCharsetMetadata` (`CDC:49`).
pub fn fallback_create_database_charset_metadata() -> CharsetMetadata {
    CharsetMetadata {
        charsets: CREATE_DATABASE_CHARSET_OPTIONS.iter().map(|c| c.to_string()).collect(),
        collations_by_charset: fallback_collations(),
    }
}

/// The collations of `charset`: the server's when `meta` is loaded (TSE `collationOptionsForCharset`,
/// `TSE:984-990`), else `createDatabaseCollationOptionsForCharset` over the fallback (`CDC:35`).
pub fn collation_options_for_charset(meta: Option<&CharsetMetadata>, charset: &str) -> Vec<String> {
    let key = normalize_create_database_charset_key(charset);
    match meta {
        Some(meta) => meta.collations_by_charset.get(&key).cloned().unwrap_or_default(),
        None => FALLBACK_COLLATION_OPTIONS
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, collations)| collations.iter().map(|c| c.to_string()).collect())
            .unwrap_or_default(),
    }
}

/// `defaultCreateDatabaseCollationForCharset` (`CDC:39`): the first collation, or "".
pub fn default_create_database_collation_for_charset(meta: Option<&CharsetMetadata>, charset: &str) -> String {
    collation_options_for_charset(meta, charset).into_iter().next().unwrap_or_default()
}

/// `nextCreateDatabaseCollation` (`CDC:43-47`): a collation the user chose survives a charset
/// change; the previous charset's default (or none) follows the new charset's default.
pub fn next_create_database_collation(
    next: &str,
    previous: &str,
    current: &str,
    meta: Option<&CharsetMetadata>,
) -> String {
    let previous_default = default_create_database_collation_for_charset(meta, previous);
    if !current.is_empty() && current != previous_default {
        return current.to_string();
    }
    let next_default = default_create_database_collation_for_charset(meta, next);
    if next_default.is_empty() {
        current.to_string()
    } else {
        next_default
    }
}

/// `parseCreateDatabaseCharsetMetadata` (`CDC:56-92`).
pub fn parse_create_database_charset_metadata(charsets: &QueryResult, collations: &QueryResult) -> CharsetMetadata {
    let charset_name = column_index(&charsets.columns, &["charset", "character set", "character_set_name"]);
    let charset_default =
        column_index(&charsets.columns, &["default collation", "default_collate_name", "default_collation_name"]);
    let collation_name = column_index(&collations.columns, &["collation", "collation_name"]);
    let collation_charset = column_index(&collations.columns, &["charset", "character_set_name"]);
    let collation_default = column_index(&collations.columns, &["default", "is_default"]);

    let mut names: Vec<String> = Vec::new();
    for row in &charsets.rows {
        let name = cell_string(row.get(charset_name));
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }

    let mut by_charset: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in &collations.rows {
        let collation = cell_string(row.get(collation_name));
        let charset = normalize_create_database_charset_key(&cell_string(row.get(collation_charset)));
        if collation.is_empty() || charset.is_empty() {
            continue;
        }
        let list = by_charset.entry(charset).or_default();
        if is_default_flag(row.get(collation_default)) {
            list.insert(0, collation);
        } else if !list.contains(&collation) {
            list.push(collation);
        }
    }

    for row in &charsets.rows {
        let charset = normalize_create_database_charset_key(&cell_string(row.get(charset_name)));
        let default = cell_string(row.get(charset_default));
        if charset.is_empty() || default.is_empty() {
            continue;
        }
        let list = by_charset.entry(charset).or_default();
        let existing = list.iter().position(|collation| *collation == default);
        if let Some(at) = existing.filter(|at| *at > 0) {
            list.remove(at);
        }
        if existing != Some(0) {
            list.insert(0, default);
        }
    }

    CharsetMetadata {
        charsets: if names.is_empty() {
            CREATE_DATABASE_CHARSET_OPTIONS.iter().map(|c| c.to_string()).collect()
        } else {
            names
        },
        collations_by_charset: if by_charset.is_empty() { fallback_collations() } else { by_charset },
    }
}

/// `columnIndex` (`CDC:94-98`): the first column whose trimmed lower-case name is listed, else 0.
fn column_index(columns: &[String], names: &[&str]) -> usize {
    columns.iter().position(|column| names.contains(&js_trim(column).to_lowercase().as_str())).unwrap_or(0)
}

/// `cellString` (`CDC:100-102`): `String(value).trim()`, `null`/missing as "".
fn cell_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => js_trim(text).to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(other) => js_trim(&other.to_string()).to_string(),
    }
}

/// `isDefaultFlag` (`CDC:108-112`).
fn is_default_flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => matches!(js_trim(text).to_lowercase().as_str(), "yes" | "y" | "1" | "true"),
        _ => false,
    }
}

/// `String.prototype.trim`: JavaScript's whitespace set (Rust's `trim` plus U+FEFF).
fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}
