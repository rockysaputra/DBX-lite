//! Identifier quoting for completion apply text (SC:3558-3629) and `requiresPostgresIdentifierQuote` /
//! `requiresMysqlIdentifierQuote` (`lib/sql/sqlIdentifier.ts:541-550`).

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

use super::data::data;

/// `SqlCompletionApplyDialect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyDialect {
    Mysql,
    Postgres,
    Sqlserver,
    Oracle,
    Upper,
}

impl ApplyDialect {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "mysql" => ApplyDialect::Mysql,
            "postgres" => ApplyDialect::Postgres,
            "sqlserver" => ApplyDialect::Sqlserver,
            "oracle" => ApplyDialect::Oracle,
            "upper" => ApplyDialect::Upper,
            _ => return None,
        })
    }
}

/// `sqlCompletionApplyDialect(databaseType, fallback)`.
pub fn apply_dialect(database_type: Option<&str>, fallback: Option<&str>) -> Option<ApplyDialect> {
    let Some(db) = database_type else { return fallback.and_then(ApplyDialect::parse) };
    Some(match db {
        "mysql" | "clickhouse" | "hive" | "argo" | "kyuubi" | "impala" | "spark" | "databend" | "tdengine"
        | "access" | "doris" | "starrocks" => ApplyDialect::Mysql,
        "postgres" | "redshift" | "gaussdb" | "kingbase" | "highgo" | "uxdb" | "vastbase" | "kwdb" | "opengauss" => {
            ApplyDialect::Postgres
        }
        "oracle" | "oceanbase-oracle" | "yashandb" | "oscar" | "xugu" => ApplyDialect::Oracle,
        "dameng" | "db2" => ApplyDialect::Upper,
        "sqlserver" => ApplyDialect::Sqlserver,
        _ => return fallback.and_then(ApplyDialect::parse),
    })
}

fn is_simple_lower(identifier: &str) -> bool {
    let mut chars = identifier.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '$')
}

fn is_mysql_identifier_char(c: char, first: bool) -> bool {
    let wide = ('\u{80}'..='\u{ffff}').contains(&c);
    c.is_ascii_alphabetic() || c == '_' || c == '$' || wide || (!first && c.is_ascii_digit())
}

/// `requiresPostgresIdentifierQuote`.
pub fn requires_postgres_quote(identifier: &str, additional: Option<&HashSet<String>>) -> bool {
    if !is_simple_lower(identifier) {
        return true;
    }
    data().postgres_reserved_identifier_keywords.contains(identifier)
        || additional.is_some_and(|set| set.contains(identifier))
}

/// `requiresMysqlIdentifierQuote`.
pub fn requires_mysql_quote(identifier: &str, additional: Option<&HashSet<String>>) -> bool {
    let mut chars = identifier.chars();
    let simple = chars.next().is_some_and(|c| is_mysql_identifier_char(c, true))
        && chars.all(|c| is_mysql_identifier_char(c, false));
    if !simple {
        return true;
    }
    let normalized = identifier.to_lowercase();
    let d = data();
    d.postgres_reserved_identifier_keywords.contains(&normalized)
        || additional.is_some_and(|set| set.contains(&normalized))
        || d.mysql_only_reserved_identifier_keywords.contains(&normalized)
}

fn quote_double(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn is_oracle_simple(identifier: &str) -> bool {
    let mut chars = identifier.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '#'))
}

/// `quoteSqlIdentifier(identifier, dialect)`.
pub fn quote_sql_identifier(identifier: &str, dialect: Option<ApplyDialect>) -> String {
    let keywords = &data().postgres_identifier_keywords;
    match dialect {
        Some(ApplyDialect::Oracle) => {
            if is_oracle_simple(identifier) && !keywords.contains(&identifier.to_lowercase()) {
                identifier.to_string()
            } else {
                quote_double(identifier)
            }
        }
        Some(ApplyDialect::Upper) => {
            let mut chars = identifier.chars();
            let simple = chars.next().is_some_and(|c| c.is_ascii_uppercase())
                && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '$' | '#'));
            if simple && !keywords.contains(&identifier.to_lowercase()) {
                identifier.to_string()
            } else {
                quote_double(identifier)
            }
        }
        Some(ApplyDialect::Postgres) if requires_postgres_quote(identifier, Some(keywords)) => quote_double(identifier),
        _ => identifier.to_string(),
    }
}

fn sqlserver_regular(identifier: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\p{L}_][\p{L}\p{Nd}_@$#]*$").expect("valid regex")).is_match(identifier)
}

/// `quoteCompletionApplyIdentifier`.
pub fn quote_apply_identifier(identifier: &str, dialect: Option<ApplyDialect>) -> String {
    let d = data();
    match dialect {
        Some(ApplyDialect::Mysql) => {
            if !requires_mysql_quote(identifier, Some(&d.postgres_identifier_keywords)) {
                identifier.to_string()
            } else {
                format!("`{}`", identifier.replace('`', "``"))
            }
        }
        Some(ApplyDialect::Sqlserver) => {
            if sqlserver_regular(identifier)
                && !requires_mysql_quote(&identifier.to_lowercase(), Some(&d.sqlserver_identifier_keywords))
            {
                identifier.to_string()
            } else {
                format!("[{}]", identifier.replace(']', "]]"))
            }
        }
        _ => quote_sql_identifier(identifier, dialect),
    }
}

/// `isQuotedIdentifier`.
pub fn is_quoted_identifier(value: &str) -> bool {
    value.chars().count() >= 1
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('`') && value.ends_with('`'))
            || (value.starts_with('[') && value.ends_with(']')))
}

/// `unquoteIdentifier`.
pub fn unquote_identifier(value: &str) -> String {
    if is_quoted_identifier(value) {
        super::super::tokens::js_slice(value, 1, -1).to_string()
    } else {
        value.to_string()
    }
}

/// `splitQualifiedNameRawParts`.
pub fn split_qualified_name_raw_parts(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let (mut in_double, mut in_backtick, mut in_bracket) = (false, false, false);
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' && !in_backtick && !in_bracket {
            in_double = !in_double;
            current.push(ch);
            i += 1;
            continue;
        }
        if ch == '`' && !in_double && !in_bracket {
            in_backtick = !in_backtick;
            current.push(ch);
            i += 1;
            continue;
        }
        if ch == '[' && !in_double && !in_backtick {
            in_bracket = true;
        }
        if ch == ']' && in_bracket {
            current.push(ch);
            if chars.get(i + 1) == Some(&']') {
                current.push(']');
                i += 1;
            } else {
                in_bracket = false;
            }
            i += 1;
            continue;
        }
        if ch == '.' && !in_double && !in_backtick && !in_bracket {
            parts.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
        i += 1;
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

/// `splitQualifiedNameParts`.
pub fn split_qualified_name_parts(input: &str) -> Vec<String> {
    split_qualified_name_raw_parts(input)
        .iter()
        .map(|part| unquote_identifier(part))
        .filter(|part| !part.is_empty())
        .collect()
}

/// `splitQualifiedName`: `[schema?, table]` as `(first, second)`.
pub fn split_qualified_name(input: &str) -> (Option<String>, Option<String>) {
    let parts = split_qualified_name_parts(input);
    if parts.len() >= 2 {
        (Some(parts[parts.len() - 2].clone()), Some(parts[parts.len() - 1].clone()))
    } else {
        (parts.first().cloned(), None)
    }
}

/// `quoteCompletionApplyName`.
pub fn quote_apply_name(apply_name: &str, dialect: Option<ApplyDialect>) -> String {
    if !matches!(dialect, Some(ApplyDialect::Mysql | ApplyDialect::Oracle | ApplyDialect::Sqlserver)) {
        return apply_name.to_string();
    }
    let parts = split_qualified_name_raw_parts(apply_name);
    if parts.is_empty() {
        return apply_name.to_string();
    }
    parts
        .iter()
        .map(|part| {
            if (dialect == Some(ApplyDialect::Sqlserver) && part.is_empty()) || is_quoted_identifier(part) {
                part.clone()
            } else {
                quote_apply_identifier(part, dialect)
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// `quoteCompletionRoutineIdentifier`.
pub fn quote_routine_identifier(identifier: &str, dialect: Option<ApplyDialect>) -> String {
    if dialect == Some(ApplyDialect::Oracle)
        && is_oracle_simple(identifier)
        && !data().postgres_identifier_keywords.contains(&identifier.to_lowercase())
    {
        return identifier.to_string();
    }
    quote_apply_identifier(identifier, dialect)
}

/// `quoteCompletionRoutineName`.
pub fn quote_routine_name(apply_name: &str, dialect: Option<ApplyDialect>) -> String {
    if dialect != Some(ApplyDialect::Oracle) {
        return quote_apply_name(apply_name, dialect);
    }
    let parts = split_qualified_name_raw_parts(apply_name);
    if parts.is_empty() {
        return apply_name.to_string();
    }
    parts
        .iter()
        .map(|part| if is_quoted_identifier(part) { part.clone() } else { quote_routine_identifier(part, dialect) })
        .collect::<Vec<_>>()
        .join(".")
}

/// `quoteSelectStarColumnIdentifier`.
pub fn quote_select_star_column(
    identifier: &str,
    dialect: Option<ApplyDialect>,
    database_type: Option<&str>,
) -> String {
    if !requires_postgres_quote(identifier, Some(&data().postgres_identifier_keywords)) {
        return identifier.to_string();
    }
    if let Some(db) = database_type {
        return crate::query::target::quote_table_identifier(super::parse_database_type(db), identifier);
    }
    match dialect {
        Some(ApplyDialect::Mysql) => format!("`{}`", identifier.replace('`', "``")),
        Some(ApplyDialect::Sqlserver) => format!("[{}]", identifier.replace(']', "]]")),
        _ => quote_sql_identifier(identifier, dialect),
    }
}

/// `normalizeIdentifierPart`: one leading and one trailing quote character dropped, lowercased.
pub fn normalize_identifier_part(name: &str) -> String {
    let mut text = name;
    if let Some(first) = text.chars().next() {
        if matches!(first, '"' | '`' | '[') {
            text = &text[first.len_utf8()..];
        }
    }
    if let Some(last) = text.chars().next_back() {
        if matches!(last, '"' | '`' | ']') {
            text = &text[..text.len() - last.len_utf8()];
        }
    }
    text.to_lowercase()
}
