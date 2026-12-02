//! Port of the Vue SQL safety checks that decide confirmations and the production banner:
//! `lib/sql/sqlRisk.ts` (`classifySqlRisk`, `sqlSafetyText`) and
//! `lib/database/productionSafety.ts` (`assessProductionSql`, `productionContextForDatabase`).
//!
//! dbx-core's `sql_risk` is sqlparser-based and does not return the TS levels (`unknown` and the
//! per-statement first keyword), so the tokenizer classifier is mirrored here. Simplified against
//! Vue (parity-gaps row "Safety classifier dialects"): the MongoDB shell, DynamoDB and
//! Elasticsearch REST branches of `classifySqlRisk` are not ported; those connections reach the
//! generic token classifier.

use std::collections::HashMap;
use std::sync::OnceLock;

use dbx_core::models::connection::ConnectionConfig;
use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskLevel {
    Read,
    Write,
    Ddl,
    Transaction,
    Unknown,
}

impl RiskLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            RiskLevel::Read => "read",
            RiskLevel::Write => "write",
            RiskLevel::Ddl => "ddl",
            RiskLevel::Transaction => "transaction",
            RiskLevel::Unknown => "unknown",
        }
    }

    fn order(self) -> u8 {
        match self {
            RiskLevel::Read => 0,
            RiskLevel::Write => 1,
            RiskLevel::Ddl => 2,
            RiskLevel::Transaction => 3,
            RiskLevel::Unknown => 4,
        }
    }

    /// `isSqlRiskMutation`.
    pub fn is_mutation(self) -> bool {
        self != RiskLevel::Read
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementRisk {
    pub risk: RiskLevel,
    pub first_keyword: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlRiskAssessment {
    pub risk: RiskLevel,
    pub first_keyword: Option<String>,
    pub statements: Vec<StatementRisk>,
}

const READ_KEYWORDS: &[&str] = &["select", "show", "describe", "desc", "values", "table"];
const WRITE_KEYWORDS: &[&str] =
    &["insert", "update", "delete", "merge", "replace", "upsert", "load", "call", "exec", "execute", "flush"];
const DDL_KEYWORDS: &[&str] = &[
    "create", "alter", "drop", "truncate", "rename", "grant", "revoke", "deny", "comment", "reindex", "vacuum",
    "optimize",
];
const TRANSACTION_KEYWORDS: &[&str] = &["begin", "start", "commit", "rollback", "abort", "savepoint", "release"];
const EXPLAIN_OPTION_KEYWORDS: &[&str] = &[
    "explain",
    "analyze",
    "analyse",
    "verbose",
    "query",
    "plan",
    "format",
    "type",
    "costs",
    "buffers",
    "timing",
    "summary",
    "settings",
    "wal",
    "generic_plan",
];
const SAFE_READ_PRAGMA_NAMES: &[&str] = &[
    "table_info",
    "table_xinfo",
    "index_list",
    "index_info",
    "foreign_key_list",
    "database_list",
    "compile_options",
    "data_version",
];

fn is_primary_statement_keyword(word: &str) -> bool {
    READ_KEYWORDS.contains(&word)
        || WRITE_KEYWORDS.contains(&word)
        || DDL_KEYWORDS.contains(&word)
        || TRANSACTION_KEYWORDS.contains(&word)
        || matches!(word, "with" | "copy" | "pragma" | "use" | "set")
}

// ---------------------------------------------------------------------------------------------
// Safety text
// ---------------------------------------------------------------------------------------------

fn executable_comment_prefix_len(sql: &[char], index: usize) -> usize {
    if sql.get(index) != Some(&'/') || sql.get(index + 1) != Some(&'*') {
        return 0;
    }
    if sql.get(index + 2) == Some(&'!') {
        return 3;
    }
    if sql.get(index + 2) == Some(&'M') && sql.get(index + 3) == Some(&'!') {
        return 4;
    }
    0
}

fn skip_executable_comment_version(sql: &[char], index: usize) -> usize {
    let mut cursor = index;
    while cursor < sql.len() && (sql[cursor].is_ascii_digit() || sql[cursor].is_whitespace()) {
        cursor += 1;
    }
    cursor
}

/// `sql.slice(index).match(/^\$[A-Za-z_][A-Za-z0-9_]*\$|^\$\$/)?.[0]`.
fn dollar_quote_tag_at(sql: &[char], index: usize) -> Option<String> {
    if sql.get(index) != Some(&'$') {
        return None;
    }
    if sql.get(index + 1) == Some(&'$') {
        // `^\$[A-Za-z_]...\$` cannot match here, so the second alternative gives `$$`.
        return Some("$$".to_string());
    }
    let mut j = index + 1;
    if !sql.get(j).is_some_and(|ch| ch.is_ascii_alphabetic() || *ch == '_') {
        return None;
    }
    while sql.get(j).is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '_') {
        j += 1;
    }
    if sql.get(j) == Some(&'$') {
        Some(sql[index..=j].iter().collect())
    } else {
        None
    }
}

fn starts_with_chars(sql: &[char], index: usize, needle: &str) -> bool {
    let n: Vec<char> = needle.chars().collect();
    sql.get(index..index + n.len()) == Some(n.as_slice())
}

fn index_of(sql: &[char], needle: &str, from: usize) -> Option<usize> {
    (from..sql.len()).find(|&i| starts_with_chars(sql, i, needle))
}

fn read_quoted_end(sql: &[char], start: usize, open: char, close: char) -> usize {
    let mut index = start + 1;
    let close_pair: String = [close, close].iter().collect();
    while index < sql.len() {
        if sql[index] == '\\' && (open == '\'' || open == '"') {
            index += 2;
            continue;
        }
        if sql[index] == close {
            if starts_with_chars(sql, index, &close_pair) {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    sql.len()
}

fn unquote_identifier(value: &str, open: char, close: char) -> String {
    if !value.starts_with(open) || !value.ends_with(close) {
        return value.to_string();
    }
    if value.chars().count() < 2 {
        return String::new();
    }
    let inner: String = value.chars().skip(1).take(value.chars().count() - 2).collect();
    let pair: String = [close, close].iter().collect();
    inner.replace(&pair, &close.to_string())
}

/// Shared walk of `sqlSafetyText` and `sqlTargetSafetyText`; `quoted` is `Some` for the target
/// variant, which replaces quoted identifiers by `__dbxq<n>__` tokens.
fn safety_text(sql: &[char], quoted: &mut Option<&mut HashMap<String, String>>) -> String {
    let mut output = String::new();
    let mut index = 0;
    while index < sql.len() {
        let ch = sql[index];
        let next = sql.get(index + 1).copied().unwrap_or('\0');

        if ch == '-' && next == '-' {
            index += 2;
            while index < sql.len() && sql[index] != '\n' && sql[index] != '\r' {
                index += 1;
            }
            output.push(' ');
            continue;
        }
        if ch == '#' {
            index += 1;
            while index < sql.len() && sql[index] != '\n' && sql[index] != '\r' {
                index += 1;
            }
            output.push(' ');
            continue;
        }
        if ch == '/' && next == '*' {
            let Some(close) = index_of(sql, "*/", index + 2) else { return output };
            let prefix = executable_comment_prefix_len(sql, index);
            if prefix > 0 {
                let body_start = skip_executable_comment_version(sql, index + prefix);
                let body: Vec<char> = sql[body_start.min(close)..close].to_vec();
                output.push(' ');
                output.push_str(&safety_text(&body, quoted));
                output.push(' ');
            } else {
                output.push(' ');
            }
            index = close + 2;
            continue;
        }
        if let Some(tag) = dollar_quote_tag_at(sql, index) {
            let tag_len = tag.chars().count();
            index = index_of(sql, &tag, index + tag_len).map_or(sql.len(), |close| close + tag_len);
            output.push(' ');
            continue;
        }
        if ch == '\'' {
            index = read_quoted_end(sql, index, '\'', '\'');
            output.push(' ');
            continue;
        }
        if ch == '"' || ch == '`' || ch == '[' {
            let close = if ch == '[' { ']' } else { ch };
            let end = read_quoted_end(sql, index, ch, close);
            let raw: String = sql[index..end].iter().collect();
            let identifier = unquote_identifier(&raw, ch, close).replace(';', " ");
            match quoted {
                Some(map) => {
                    let token = format!("__dbxq{}__", map.len());
                    map.insert(token.to_lowercase(), identifier);
                    output.push(' ');
                    output.push_str(&token);
                    output.push(' ');
                }
                None => {
                    output.push(' ');
                    output.push_str(&identifier);
                    output.push(' ');
                }
            }
            index = end;
            continue;
        }
        output.push(ch);
        index += 1;
    }
    output
}

/// `sqlSafetyText`.
pub fn sql_safety_text(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    safety_text(&chars, &mut None)
}

// ---------------------------------------------------------------------------------------------
// classifySqlRisk
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Tok {
    text: String,
    normalized: String,
}

fn tokenize_for_risk(sql: &str) -> Vec<Tok> {
    // /[A-Za-z_@$#][A-Za-z0-9_@$#-]*|[0-9]+|[(),.;*]|\S/g
    let chars: Vec<char> = sql.chars().collect();
    let is_start = |ch: char| ch.is_ascii_alphabetic() || matches!(ch, '_' | '@' | '$' | '#');
    let is_part = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '@' | '$' | '#' | '-');
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if is_start(ch) {
            let mut j = i + 1;
            while j < chars.len() && is_part(chars[j]) {
                j += 1;
            }
            let text: String = chars[i..j].iter().collect();
            tokens.push(Tok { normalized: text.to_lowercase(), text });
            i = j;
        } else if ch.is_ascii_digit() {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            let text: String = chars[i..j].iter().collect();
            tokens.push(Tok { normalized: text.clone(), text });
            i = j;
        } else if ch.is_whitespace() || ch == '\u{feff}' {
            i += 1;
        } else {
            tokens.push(Tok { text: ch.to_string(), normalized: ch.to_string() });
            i += 1;
        }
    }
    tokens
}

fn matching_paren_index(tokens: &[Tok], open_index: usize) -> Option<usize> {
    let mut depth = 0i64;
    for (index, token) in tokens.iter().enumerate().skip(open_index) {
        if token.text == "(" {
            depth += 1;
        }
        if token.text == ")" {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn trim_wrapping_parentheses(tokens: &[Tok]) -> &[Tok] {
    let mut start = 0;
    let mut end = tokens.len();
    while tokens.get(start).is_some_and(|t| t.text == "(")
        && end > 0
        && matching_paren_index(tokens, start) == Some(end - 1)
    {
        start += 1;
        end -= 1;
        if start >= end {
            break;
        }
    }
    &tokens[start..end.max(start)]
}

fn starts_with_letter(token: &Tok) -> bool {
    token.text.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
}

fn has_top_level_select_into(tokens: &[Tok]) -> bool {
    let mut depth: i64 = 0;
    for token in tokens {
        if token.text == "(" {
            depth += 1;
        }
        if token.text == ")" {
            depth = (depth - 1).max(0);
        }
        if depth != 0 {
            continue;
        }
        if token.normalized == "into" {
            return true;
        }
    }
    false
}

fn highest_risk_in_tokens(tokens: &[Tok]) -> Option<RiskLevel> {
    let mut result: Option<RiskLevel> = None;
    for token in tokens {
        let word = token.normalized.as_str();
        let risk = if WRITE_KEYWORDS.contains(&word) {
            Some(RiskLevel::Write)
        } else if DDL_KEYWORDS.contains(&word) {
            Some(RiskLevel::Ddl)
        } else if TRANSACTION_KEYWORDS.contains(&word) {
            Some(RiskLevel::Transaction)
        } else {
            None
        };
        if let Some(risk) = risk {
            if result.map_or(true, |current| risk.order() > current.order()) {
                result = Some(risk);
            }
        }
    }
    result
}

fn classify_copy(tokens: &[Tok]) -> RiskLevel {
    if tokens.iter().any(|t| t.normalized == "from") {
        return RiskLevel::Write;
    }
    if tokens.iter().any(|t| t.normalized == "to") {
        return RiskLevel::Read;
    }
    RiskLevel::Unknown
}

fn classify_pragma(tokens: &[Tok]) -> RiskLevel {
    let name = tokens
        .iter()
        .enumerate()
        .find(|(index, t)| *index > 0 && starts_with_letter(t))
        .map(|(_, t)| t.normalized.as_str());
    if let Some(name) = name {
        if SAFE_READ_PRAGMA_NAMES.contains(&name) && !tokens.iter().any(|t| t.text == "=") {
            return RiskLevel::Read;
        }
    }
    RiskLevel::Write
}

fn classify_explain(tokens: &[Tok]) -> StatementRisk {
    let analyze = tokens.iter().any(|t| t.normalized == "analyze" || t.normalized == "analyse");
    let inner_index = tokens.iter().enumerate().position(|(index, t)| {
        index > 0
            && is_primary_statement_keyword(&t.normalized)
            && !EXPLAIN_OPTION_KEYWORDS.contains(&t.normalized.as_str())
    });
    let Some(inner_index) = inner_index else {
        return StatementRisk { risk: RiskLevel::Read, first_keyword: Some("explain".into()) };
    };
    let inner = classify_tokens(&tokens[inner_index..]);
    if !analyze {
        return StatementRisk {
            risk: if inner.risk == RiskLevel::Unknown { RiskLevel::Unknown } else { RiskLevel::Read },
            first_keyword: Some("explain".into()),
        };
    }
    StatementRisk { risk: inner.risk, first_keyword: inner.first_keyword.or(Some("explain".into())) }
}

fn classify_tokens(tokens: &[Tok]) -> StatementRisk {
    let useful = trim_wrapping_parentheses(tokens);
    let Some(first) = useful.iter().find(|t| starts_with_letter(t)).map(|t| t.normalized.clone()) else {
        return StatementRisk { risk: RiskLevel::Unknown, first_keyword: None };
    };
    let kw = first.as_str();
    let with = |risk| StatementRisk { risk, first_keyword: Some(first.clone()) };

    if READ_KEYWORDS.contains(&kw) {
        return with(if kw == "select" && has_top_level_select_into(useful) {
            RiskLevel::Write
        } else {
            RiskLevel::Read
        });
    }
    if kw == "with" {
        return with(highest_risk_in_tokens(useful).unwrap_or(RiskLevel::Read));
    }
    if kw == "explain" {
        return classify_explain(useful);
    }
    if kw == "copy" {
        return with(classify_copy(useful));
    }
    if kw == "pragma" {
        return with(classify_pragma(useful));
    }
    if kw == "use" {
        return with(RiskLevel::Read);
    }
    if WRITE_KEYWORDS.contains(&kw) {
        return with(RiskLevel::Write);
    }
    if DDL_KEYWORDS.contains(&kw) {
        return with(RiskLevel::Ddl);
    }
    if TRANSACTION_KEYWORDS.contains(&kw) {
        return with(RiskLevel::Transaction);
    }
    with(RiskLevel::Unknown)
}

/// `classifySqlStatementRisk` for the SQL token path.
pub fn classify_statement_risk(sql: &str) -> StatementRisk {
    classify_tokens(&tokenize_for_risk(sql))
}

/// `classifySqlRisk(sql, { dialect })` for SQL dialects.
pub fn classify_sql_risk(sql: &str) -> SqlRiskAssessment {
    let statements: Vec<StatementRisk> =
        sql_safety_text(sql).split(';').map(str::trim).filter(|s| !s.is_empty()).map(classify_statement_risk).collect();
    if statements.is_empty() {
        return SqlRiskAssessment { risk: RiskLevel::Unknown, first_keyword: None, statements };
    }
    let mut highest = StatementRisk { risk: RiskLevel::Read, first_keyword: None };
    for statement in &statements {
        if statement.risk.order() > highest.risk.order() {
            highest = statement.clone();
        }
    }
    SqlRiskAssessment { risk: highest.risk, first_keyword: highest.first_keyword, statements }
}

// ---------------------------------------------------------------------------------------------
// productionSafety.ts
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductionReason {
    Connection,
    Database,
    SqlTarget,
}

impl ProductionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            ProductionReason::Connection => "connection",
            ProductionReason::Database => "database",
            ProductionReason::SqlTarget => "sql_target",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProductionAssessment {
    pub active: bool,
    pub reason: Option<ProductionReason>,
    pub databases: Vec<String>,
    pub is_mutation: bool,
}

const IDENT: &str = r"[A-Za-z0-9_@$#-]*[A-Za-z_@$#][A-Za-z0-9_@$#-]*";

fn target_name() -> String {
    format!(r"{IDENT}(?:\s*\.\s*(?:\*|{IDENT})){{0,2}}")
}

fn qualified_name() -> String {
    format!(r"{IDENT}\s*\.\s*(?:\*|{IDENT})(?:\s*\.\s*(?:\*|{IDENT}))?")
}

struct Patterns {
    use_re: Regex,
    dml: Regex,
    ddl_object: Regex,
    index_on: Regex,
    database_target: Regex,
    copy_target: Regex,
    truncate: Regex,
    rename_table: Regex,
    maintenance: Regex,
    vacuum: Regex,
    comment: Regex,
    routine_call: Regex,
    privilege: Regex,
    privilege_database: Regex,
    global_privilege: Regex,
    global_ddl: Regex,
    multi_target: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| {
        let t = target_name();
        let q = qualified_name();
        let re = |pattern: String| Regex::new(&format!("(?i){pattern}")).expect("valid production regex");
        Patterns {
            use_re: re(format!(r"^\s*USE\s+({IDENT})")),
            dml: re(format!(r"\b(?:FROM|JOIN|UPDATE|INTO|REFERENCES)\s+({t})")),
            ddl_object: re(format!(
                r"\b(?:CREATE|ALTER|DROP)\s+(?:OR\s+REPLACE\s+)?(?:TABLE|VIEW|MATERIALIZED\s+VIEW|INDEX|SEQUENCE|FUNCTION|PROCEDURE|ROUTINE|TRIGGER|EVENT|TYPE|SYNONYM)\s+(?:IF\s+(?:NOT\s+)?EXISTS\s+)?(?:ONLY\s+)?({t})"
            )),
            index_on: re(format!(r"\b(?:CREATE|ALTER|DROP)\s+(?:UNIQUE\s+)?INDEX\b[\s\S]*?\bON\s+({t})")),
            database_target: re(format!(r"\b(?:CREATE|ALTER|DROP)\s+(DATABASE|SCHEMA|CATALOG)\s+(?:IF\s+(?:NOT\s+)?EXISTS\s+)?({IDENT})")),
            copy_target: re(format!(r"^\s*COPY\s+({t})\s+FROM\b")),
            truncate: re(format!(r"\bTRUNCATE\s+(?:TABLE\s+)?({t})")),
            rename_table: re(format!(r"\bRENAME\s+TABLE\s+({t})\s+TO\s+({t})")),
            maintenance: re(format!(r"\b(?:ANALYZE|OPTIMIZE|REPAIR|CHECK)\s+(?:NO_WRITE_TO_BINLOG\s+|LOCAL\s+)?TABLE\s+({t})")),
            vacuum: re(format!(r"\bVACUUM(?:\s+FULL)?(?:\s+ANALYZE)?\s+({t})")),
            comment: re(format!(r"\bCOMMENT\s+ON\s+(?:TABLE|VIEW|COLUMN|INDEX|SEQUENCE|FUNCTION|PROCEDURE|TYPE)\s+({t})")),
            routine_call: re(format!(r"\b(?:CALL|EXEC|EXECUTE)\s+({q})")),
            privilege: re(format!(
                r"\b(?:GRANT|REVOKE|DENY)\b[\s\S]*?\bON\s+(?:(?:TABLE|SEQUENCE|FUNCTION|PROCEDURE|ROUTINE|OBJECT)\s+|OBJECT\s*::\s*)?({q})"
            )),
            privilege_database: re(format!(r"\b(?:GRANT|REVOKE|DENY)\b[\s\S]*?\bON\s+(?:DATABASE|CATALOG)(?:::|\s+)\s*({IDENT})")),
            global_privilege: re(r"\b(?:GRANT|REVOKE|DENY)\b[\s\S]*?\bON\s+\*\s*\.\s*\*".to_string()),
            global_ddl: re(r"^\s*(?:CREATE|ALTER|DROP)\s+(?:USER|ROLE|LOGIN|SERVER|TABLESPACE|RESOURCE|PROFILE|ACCOUNT)\b".to_string()),
            multi_target: re(r"^\s*(?:DROP\s+(?:TEMPORARY\s+)?TABLE\b[\s\S]*,|RENAME\s+TABLE\b[\s\S]*,)".to_string()),
        }
    })
}

const THREE_PART_DATABASE_QUALIFIER_TYPES: &[&str] =
    &["sqlserver", "snowflake", "trino", "prestosql", "databricks", "bigquery"];
const SCHEMA_FIRST_QUALIFIER_TYPES: &[&str] = &[
    "postgres",
    "redshift",
    "gaussdb",
    "kwdb",
    "opengauss",
    "kingbase",
    "highgo",
    "uxdb",
    "vastbase",
    "yashandb",
    "oracle",
    "oceanbase-oracle",
    "dameng",
    "firebird",
    "exasol",
    "teradata",
    "vertica",
    "db2",
    "informix",
    "h2",
    "iris",
    "xugu",
    "oscar",
    "gbase",
    "saphana",
    "sqlserver",
    "snowflake",
    "trino",
    "prestosql",
    "databricks",
    "bigquery",
];

/// `normalizeProductionDatabase`.
pub fn normalize_production_database(value: Option<&str>) -> String {
    let trimmed = value.unwrap_or("").trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}');
    let mut chars: Vec<char> = trimmed.chars().collect();
    if chars.first().is_some_and(|ch| matches!(ch, '`' | '"' | '[')) {
        chars.remove(0);
    }
    if chars.last().is_some_and(|ch| matches!(ch, '`' | '"' | ']')) {
        chars.pop();
    }
    chars.into_iter().collect::<String>().to_lowercase()
}

fn production_databases(config: &ConnectionConfig) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in &config.production_databases {
        let normalized = normalize_production_database(Some(name));
        if !normalized.is_empty() && !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    out
}

/// `productionContextForDatabase`.
pub fn production_context(config: Option<&ConnectionConfig>, database: Option<&str>) -> ProductionAssessment {
    let Some(config) = config else { return ProductionAssessment::default() };
    if config.is_production {
        return ProductionAssessment { active: true, reason: Some(ProductionReason::Connection), ..Default::default() };
    }
    let normalized = normalize_production_database(database);
    if !normalized.is_empty() && production_databases(config).contains(&normalized) {
        return ProductionAssessment {
            active: true,
            reason: Some(ProductionReason::Database),
            databases: vec![database.unwrap_or("").to_string()],
            is_mutation: false,
        };
    }
    ProductionAssessment::default()
}

fn normalize_target_database(value: Option<&str>, quoted: &HashMap<String, String>) -> String {
    let normalized = normalize_production_database(value);
    match quoted.get(&normalized) {
        Some(identifier) => normalize_production_database(Some(identifier)),
        None => normalized,
    }
}

fn qualified_first_part_is_database(db_type: &str, part_count: usize) -> bool {
    if part_count >= 3 && THREE_PART_DATABASE_QUALIFIER_TYPES.contains(&db_type) {
        return true;
    }
    if SCHEMA_FIRST_QUALIFIER_TYPES.contains(&db_type) {
        return false;
    }
    part_count >= 2
}

fn database_from_qualified_name(
    qualified: Option<&str>,
    db_type: &str,
    quoted: &HashMap<String, String>,
    current: &str,
) -> String {
    let parts: Vec<String> = qualified
        .unwrap_or("")
        .split('.')
        .map(|part| normalize_target_database(Some(part), quoted))
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 2 {
        return current.to_string();
    }
    if qualified_first_part_is_database(db_type, parts.len()) {
        return parts[0].clone();
    }
    current.to_string()
}

fn target_kind_means_database(kind: &str, db_type: &str) -> bool {
    let kind = kind.to_lowercase();
    if kind == "database" || kind == "catalog" {
        return true;
    }
    if kind != "schema" {
        return false;
    }
    !SCHEMA_FIRST_QUALIFIER_TYPES.contains(&db_type)
}

fn push_unique(out: &mut Vec<String>, value: String) {
    if !out.contains(&value) {
        out.push(value);
    }
}

fn collect_groups(
    statement: &str,
    db_type: &str,
    quoted: &HashMap<String, String>,
    current: &str,
    out: &mut Vec<String>,
    pattern: &Regex,
    groups: &[usize],
) {
    for captures in pattern.captures_iter(statement) {
        for &group in groups {
            let database =
                database_from_qualified_name(captures.get(group).map(|m| m.as_str()), db_type, quoted, current);
            if !database.is_empty() {
                push_unique(out, database);
            }
        }
    }
}

struct Referenced {
    databases: Vec<String>,
    uncertain: bool,
}

fn referenced_databases(
    statements: &[String],
    db_type: &str,
    active_database: Option<&str>,
    quoted: &HashMap<String, String>,
) -> Referenced {
    let p = patterns();
    let mut databases: Vec<String> = Vec::new();
    let mut uncertain = false;
    let mut use_database = String::new();
    let normalized_active = normalize_production_database(active_database);

    for statement in statements {
        let mut statement_databases: Vec<String> = Vec::new();
        let assessment = classify_statement_risk(statement);
        if let Some(name) =
            p.use_re.captures(statement).and_then(|c| c.get(1)).map(|m| m.as_str()).filter(|m| !m.is_empty())
        {
            use_database = normalize_target_database(Some(name), quoted);
            continue;
        }
        if !assessment.risk.is_mutation() {
            continue;
        }
        let current = if use_database.is_empty() { normalized_active.clone() } else { use_database.clone() };

        for pattern in [
            &p.dml,
            &p.ddl_object,
            &p.index_on,
            &p.truncate,
            &p.maintenance,
            &p.vacuum,
            &p.comment,
            &p.routine_call,
            &p.privilege,
        ] {
            collect_groups(statement, db_type, quoted, &current, &mut statement_databases, pattern, &[1]);
        }
        collect_groups(statement, db_type, quoted, &current, &mut statement_databases, &p.rename_table, &[1, 2]);
        for captures in p.database_target.captures_iter(statement) {
            let means_database = captures.get(1).is_some_and(|kind| target_kind_means_database(kind.as_str(), db_type));
            let database = if means_database {
                normalize_target_database(captures.get(2).map(|m| m.as_str()), quoted)
            } else {
                String::new()
            };
            if !database.is_empty() {
                push_unique(&mut statement_databases, database);
            }
        }
        for captures in p.privilege_database.captures_iter(statement) {
            let database = normalize_target_database(captures.get(1).map(|m| m.as_str()), quoted);
            if !database.is_empty() {
                push_unique(&mut statement_databases, database);
            }
        }
        if let Some(target) = p.copy_target.captures(statement).and_then(|c| c.get(1)) {
            let database = database_from_qualified_name(Some(target.as_str()), db_type, quoted, &current);
            if !database.is_empty() {
                push_unique(&mut statement_databases, database);
            }
        }
        let has_resolved = !statement_databases.is_empty();
        for database in statement_databases {
            push_unique(&mut databases, database);
        }
        let ambiguous = assessment.risk.is_mutation()
            && assessment.risk != RiskLevel::Transaction
            && !assessment.first_keyword.as_deref().is_some_and(|kw| TRANSACTION_KEYWORDS.contains(&kw))
            && (p.global_ddl.is_match(statement) || !has_resolved);
        uncertain =
            uncertain || p.global_privilege.is_match(statement) || p.multi_target.is_match(statement) || ambiguous;
    }
    Referenced { databases, uncertain }
}

/// `assessProductionSql`.
pub fn assess_production_sql(
    sql: &str,
    config: Option<&ConnectionConfig>,
    active_database: Option<&str>,
) -> ProductionAssessment {
    let active = production_context(config, active_database);
    let mut quoted = HashMap::new();
    let chars: Vec<char> = sql.chars().collect();
    let target_text = safety_text(&chars, &mut Some(&mut quoted));
    let statements: Vec<String> =
        target_text.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let is_mutation = classify_sql_risk(sql).risk.is_mutation();
    let Some(config) = config.filter(|_| is_mutation) else {
        return ProductionAssessment { is_mutation, ..active };
    };
    if config.is_production {
        return ProductionAssessment {
            active: true,
            reason: Some(ProductionReason::Connection),
            databases: vec![],
            is_mutation,
        };
    }
    if active.active {
        return ProductionAssessment { is_mutation, ..active };
    }
    let marked = production_databases(config);
    if marked.is_empty() {
        return ProductionAssessment { is_mutation, ..Default::default() };
    }
    let targets = referenced_databases(&statements, config.db_type.as_str(), active_database, &quoted);
    let matched: Vec<String> = targets
        .databases
        .iter()
        .filter(|d| marked.contains(&normalize_production_database(Some(d))))
        .cloned()
        .collect();
    if !matched.is_empty() {
        return ProductionAssessment {
            active: true,
            reason: Some(ProductionReason::SqlTarget),
            databases: matched,
            is_mutation,
        };
    }
    if targets.uncertain {
        return ProductionAssessment {
            active: true,
            reason: Some(ProductionReason::SqlTarget),
            databases: marked,
            is_mutation,
        };
    }
    ProductionAssessment { is_mutation, ..Default::default() }
}
