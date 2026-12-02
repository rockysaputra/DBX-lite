//! `mysqlExplainCompatibilityHint` (`mysqlExplainCompatibility.ts:12-40`): MySQL-compatible warehouses
//! that reject `EXPLAIN FORMAT=JSON` say which formats they accept; the hint carries the SQL to retry.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::{NoExpand, Regex};

use crate::grid::edit::coercion::js_trim;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MysqlExplainCompatibilityHint {
    pub fallback_sql: Option<String>,
    pub supports_json: bool,
}

static INVALID_EXPLAIN_OPTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)invalid\s+explain\s+option").unwrap());
static VALID_EXPLAIN_OPTIONS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)valid\s+options\s+are\s*:\s*\[([^\]]+)\]").unwrap());
static EXPLAIN_FORMAT_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^EXPLAIN\s+FORMAT\s*=\s*[A-Z_]+\s+").unwrap());

/// MEC:12-40 over the error text the UI shows (`executor::error_message`).
pub fn mysql_explain_compatibility_hint(
    error_message: &str,
    explain_sql: &str,
) -> Option<MysqlExplainCompatibilityHint> {
    if !INVALID_EXPLAIN_OPTION.is_match(error_message) {
        return None;
    }
    let options = VALID_EXPLAIN_OPTIONS.captures(error_message)?;
    let valid_formats: HashSet<String> = options[1]
        .split(',')
        .map(|format| {
            // `.replace(/^['"`]|['"`]$/g, "")`: one leading and one trailing quote.
            let format = js_trim(format);
            let format = format.strip_prefix(['\'', '"', '`']).unwrap_or(format);
            format.strip_suffix(['\'', '"', '`']).unwrap_or(format).to_uppercase()
        })
        .filter(|format| !format.is_empty())
        .collect();
    let supports_json = valid_formats.contains("JSON");
    if !EXPLAIN_FORMAT_PREFIX.is_match(explain_sql) {
        return Some(MysqlExplainCompatibilityHint { fallback_sql: None, supports_json });
    }
    // MySQL-compatible warehouses often expose TEXT as their tabular EXPLAIN format instead of TRADITIONAL.
    let prefix = if valid_formats.contains("TEXT") { "EXPLAIN FORMAT=TEXT " } else { "EXPLAIN " };
    let fallback = EXPLAIN_FORMAT_PREFIX.replace(explain_sql, NoExpand(prefix)).into_owned();
    Some(MysqlExplainCompatibilityHint { fallback_sql: (fallback != explain_sql).then_some(fallback), supports_json })
}
