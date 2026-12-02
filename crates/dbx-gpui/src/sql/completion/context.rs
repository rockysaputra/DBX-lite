//! The completion context: `getSqlCompletionContext` (SC:2249) and its scanners, the lexical
//! suppression check (SC:1709, SC:1935), the Postgres sequence literal (SC:1723),
//! `prepareSqlCompletionReplacement` (SC:1413) and the semantic merge
//! `sqlCompletionContextFromSemantic` (`lib/sql/semantic/completion.ts`).

use std::collections::HashMap;

use super::js_regex;
use super::quoting::{
    is_quoted_identifier, normalize_identifier_part, split_qualified_name, split_qualified_name_raw_parts,
    unquote_identifier,
};
use super::CompletionItem;
use crate::sql::semantic::{Confidence, CursorKind, Model, RowSourceKind};
use crate::sql::tokens::{
    self, byte_at, char_at, find_active_statement_span, is_js_space, match_dollar_quote_tag, Span, TokenKind,
    TokenizeOptions,
};

const SQLSERVER_DEFAULT_SCHEMA: &str = "dbo";
const TABLE_TRIGGER_KEYWORDS: &[&str] = &["from", "join", "update", "into", "table", "describe", "explain", "apply"];
const EXCLUSIVE_TABLE_TRIGGER_KEYWORDS: &[&str] = &["from", "join", "update", "into", "apply"];
pub(crate) const JOIN_MODIFIERS: &[&str] = &["left", "right", "inner", "outer", "cross", "full", "natural"];

/// `SqlStatementKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SqlStatementKind {
    Select,
    Insert,
    Update,
    Delete,
    Create,
    Alter,
    Drop,
    #[default]
    Unknown,
}

impl SqlStatementKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SqlStatementKind::Select => "select",
            SqlStatementKind::Insert => "insert",
            SqlStatementKind::Update => "update",
            SqlStatementKind::Delete => "delete",
            SqlStatementKind::Create => "create",
            SqlStatementKind::Alter => "alter",
            SqlStatementKind::Drop => "drop",
            SqlStatementKind::Unknown => "unknown",
        }
    }

    pub fn is_dml(self) -> bool {
        matches!(
            self,
            SqlStatementKind::Select | SqlStatementKind::Insert | SqlStatementKind::Update | SqlStatementKind::Delete
        )
    }
}

/// `SqlCompletionContextKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContextKind {
    Table,
    Schema,
    Catalog,
    Routine,
    Column,
    AliasColumn,
    InsertTarget,
    UpdateTarget,
    Exec,
    Join,
    #[default]
    Keyword,
}

impl ContextKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ContextKind::Table => "table",
            ContextKind::Schema => "schema",
            ContextKind::Catalog => "catalog",
            ContextKind::Routine => "routine",
            ContextKind::Column => "column",
            ContextKind::AliasColumn => "alias_column",
            ContextKind::InsertTarget => "insert_target",
            ContextKind::UpdateTarget => "update_target",
            ContextKind::Exec => "exec",
            ContextKind::Join => "join",
            ContextKind::Keyword => "keyword",
        }
    }
}

/// `SqlCompletionReferencedTable`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReferencedTable {
    pub name: String,
    pub name_quoted: Option<bool>,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub schema_quoted: Option<bool>,
    pub alias: Option<String>,
    pub alias_sql: Option<String>,
    pub columns: Option<Vec<String>>,
    pub column_aliases: Option<Vec<String>>,
}

/// An UPDATE / DELETE target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub table: String,
    pub schema: Option<String>,
}

/// `SqlCompletionContext`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    pub prefix: String,
    pub replacement_range: Option<Span>,
    pub preferred_value_keywords: Option<Vec<String>>,
    pub qualifier: Option<String>,
    pub qualifier_parts: Option<Vec<String>>,
    pub suggest_tables: bool,
    pub suggest_columns: bool,
    pub suggest_keywords: bool,
    pub suggest_routines: bool,
    pub suggest_join_conditions: bool,
    pub exclusive_table_suggestions: bool,
    pub exclusive_column_suggestions: bool,
    pub exclusive_routine_suggestions: bool,
    pub prioritize_select_aliases: bool,
    pub select_aliases: Vec<String>,
    pub referenced_tables: Vec<ReferencedTable>,
    pub insert_table: Option<String>,
    pub insert_database: Option<String>,
    pub insert_schema: Option<String>,
    pub insert_table_quoted: Option<bool>,
    pub statement_kind: SqlStatementKind,
    pub table_trigger_word: Option<String>,
    pub is_group_by: bool,
    pub is_empty_group_by: bool,
    pub non_aggregated_select_columns: Vec<String>,
    pub comparison_left_column: Option<String>,
    pub on_star: bool,
    pub select_list_column_context: bool,
    pub preferred_keywords: Vec<String>,
    pub update_target: Option<Target>,
    pub delete_target: Option<Target>,
    pub oracle_table_function_context: bool,
    pub auto_alias_table_completions: bool,
    pub table_alias_after_cursor: bool,
    pub opening_paren_after_cursor: bool,
    pub context_kind: ContextKind,
    pub data_type_context: bool,
}

// ---------------------------------------------------------------------------------------------
// Small text helpers
// ---------------------------------------------------------------------------------------------

/// JS `String.prototype.trimEnd`.
pub(crate) fn trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_space)
}

/// JS `String.prototype.trimStart`.
pub(crate) fn trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_space)
}

/// JS `String.prototype.trim`.
pub(crate) fn trim(text: &str) -> &str {
    trim_start(trim_end(text))
}

/// JS `text.split(/\s+/)`: runs of whitespace separate, and a leading / trailing run yields an
/// empty first / last piece.
pub(crate) fn js_split_whitespace(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut in_space = false;
    for (index, c) in text.char_indices() {
        if is_js_space(c) {
            if !in_space {
                pieces.push(&text[start..index]);
                in_space = true;
            }
        } else if in_space {
            start = index;
            in_space = false;
        }
    }
    pieces.push(if in_space { "" } else { &text[start..] });
    pieces
}

/// `isIdentifierPart` (SC:3283): `[A-Za-z0-9_$]`.
pub(crate) fn is_identifier_part(ch: u8) -> bool {
    ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'$'
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// The first capture of `re` in `text`.
fn capture1(re: &regex::Regex, text: &str) -> Option<String> {
    re.captures(text).and_then(|caps| caps.get(1)).map(|m| m.as_str().to_string())
}

// ---------------------------------------------------------------------------------------------
// Lexical context (SC:1935)
// ---------------------------------------------------------------------------------------------

/// `getSqlLexicalContext` on the scanner path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Lexical {
    pub in_line_comment: bool,
    pub in_block_comment: bool,
    pub in_string_literal: bool,
}

/// `codeMirrorBaseDialect(...) === langSql.MySQL` (`codemirrorSqlDialect.ts:214-228`): the only
/// lang-sql dialect with `hashComments` and (PLSQL's are turned off at :268) `doubleQuotedStrings`.
fn code_mirror_mysql_base(database_type: Option<&str>, dialect: Option<&str>) -> bool {
    match database_type {
        Some(db) => matches!(db, "mysql" | "doris" | "starrocks" | "manticoresearch" | "goldendb" | "gbase"),
        None => !matches!(dialect, Some("postgres" | "sqlserver" | "clickhouse")),
    }
}

pub fn lexical_context(sql: &str, cursor: usize, database_type: Option<&str>, dialect: Option<&str>) -> Lexical {
    let end = floor_boundary(sql, cursor);
    let dialect_id = tokens::resolve_dialect_id(database_type, dialect);
    // `#` comments and `"…"` strings follow the CodeMirror dialect the editor parses with.
    let mysql_base = code_mirror_mysql_base(database_type, dialect);
    let start = tokens::expand_to_statement_window(sql, end, end, dialect_id).from;
    let bytes = sql.as_bytes();
    let (mut single, mut double, mut backtick, mut bracket, mut line, mut block) =
        (false, false, false, false, false, false);
    let mut dollar: Option<String> = None;
    let mut index = start.min(end);
    while index < end {
        let ch = bytes[index];
        let next = byte_at(sql, index + 1);
        if line {
            if ch == b'\n' || ch == b'\r' {
                line = false;
            }
            index += 1;
            continue;
        }
        if block {
            if ch == b'*' && next == b'/' {
                block = false;
                index += 1;
            }
            index += 1;
            continue;
        }
        if let Some(tag) = &dollar {
            if sql[index..].starts_with(tag.as_str()) {
                index += tag.len() - 1;
                dollar = None;
            }
            index += 1;
            continue;
        }
        if single {
            if ch == b'\\' && next != 0 {
                index += 1;
            } else if ch == b'\'' && next == b'\'' {
                index += 1;
            } else if ch == b'\'' {
                single = false;
            }
            index += 1;
            continue;
        }
        if double {
            if ch == b'\\' && next != 0 {
                index += 1;
            } else if ch == b'"' && next == b'"' {
                index += 1;
            } else if ch == b'"' {
                double = false;
            }
            index += 1;
            continue;
        }
        if backtick {
            if ch == b'`' {
                backtick = false;
            }
            index += 1;
            continue;
        }
        if bracket {
            if ch == b']' {
                bracket = false;
            }
            index += 1;
            continue;
        }
        match ch {
            b'-' if next == b'-' => {
                line = true;
                index += 1;
            }
            b'#' if mysql_base => line = true,
            b'/' if next == b'*' => {
                block = true;
                index += 1;
            }
            b'\'' => single = true,
            b'"' => double = true,
            b'`' => backtick = true,
            b'[' => bracket = true,
            b'$' => {
                if let Some(marker) = match_dollar_quote_tag(sql, index) {
                    index += marker.len() - 1;
                    dollar = Some(marker.to_string());
                }
            }
            _ => {}
        }
        index += 1;
    }
    // The editor reads these from the syntax tree (`resolveLexicalLeafFromSyntaxTree`), where
    // MySQL's `"…"` is a String node; the scanner alone counts single and dollar quotes.
    Lexical {
        in_line_comment: line,
        in_block_comment: block,
        in_string_literal: single || dollar.is_some() || (double && mysql_base),
    }
}

/// `isSqlCompletionSuppressedContext`: inside a comment or a string literal.
pub fn is_suppressed(sql: &str, cursor: usize, database_type: Option<&str>, dialect: Option<&str>) -> bool {
    let context = lexical_context(sql, cursor, database_type, dialect);
    context.in_line_comment || context.in_block_comment || context.in_string_literal
}

/// `isSqlStringLiteralContext`.
pub fn is_string_literal(sql: &str, cursor: usize, database_type: Option<&str>) -> bool {
    lexical_context(sql, cursor, database_type, None).in_string_literal
}

/// `isSqlCommentContext`.
pub fn is_comment(sql: &str, cursor: usize, database_type: Option<&str>) -> bool {
    let context = lexical_context(sql, cursor, database_type, None);
    context.in_line_comment || context.in_block_comment
}

// ---------------------------------------------------------------------------------------------
// Postgres sequence literals (SC:1723-1924)
// ---------------------------------------------------------------------------------------------

/// `PostgresSequenceLiteralCompletionContext`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequenceLiteralContext {
    pub from: usize,
    pub prefix: String,
    pub schema: Option<String>,
    pub schema_quoted: bool,
    pub name_quoted: bool,
    pub name_quote_closed: bool,
}

/// `getPostgresSequenceLiteralCompletionContext`.
pub fn sequence_literal_context(
    sql: &str,
    cursor: usize,
    database_type: Option<&str>,
) -> Option<SequenceLiteralContext> {
    if database_type != Some("postgres") {
        return None;
    }
    let position = floor_boundary(sql, cursor);
    let literal_start = active_single_quoted_literal_start(sql, position)?;
    if !is_postgres_sequence_function_call(&sql[..literal_start]) {
        return None;
    }
    let parsed = parse_regclass_prefix(&sql[literal_start + 1..position])?;
    Some(SequenceLiteralContext {
        from: literal_start + 1 + parsed.name_start,
        prefix: parsed.name,
        schema: parsed.schema,
        schema_quoted: parsed.schema_quoted,
        name_quoted: parsed.name_quoted,
        name_quote_closed: parsed.name_quote_closed,
    })
}

fn is_postgres_sequence_function_call(before_literal: &str) -> bool {
    let Some(call) = js_regex!(r"(?i)(?:nextval|currval|setval)\s*\(\s*$").find(before_literal) else { return false };
    let before_function = &before_literal[..call.start()];
    let trimmed = trim_end(before_function);
    let unqualified_ok = |text: &str| {
        text.is_empty()
            || text.chars().next_back().is_some_and(is_js_space)
            || !js_regex!(r#"[\w$."`]$"#).is_match(text)
    };
    if !trimmed.ends_with('.') {
        return unqualified_ok(before_function);
    }
    let before_dot = trim_end(&trimmed[..trimmed.len() - 1]);
    let Some(caps) = js_regex!(r#"(?:"((?:""|[^"])*)"|([A-Za-z_][\w$]*))$"#).captures(before_dot) else { return false };
    let whole = caps.get(0).expect("match");
    let quoted = caps.get(1).map(|m| m.as_str());
    let name = quoted.or(caps.get(2).map(|m| m.as_str())).unwrap_or("").replace("\"\"", "\"");
    let catalog = if quoted.is_some() { name == "pg_catalog" } else { name.to_lowercase() == "pg_catalog" };
    if !catalog {
        return false;
    }
    unqualified_ok(&before_dot[..whole.start()])
}

fn active_single_quoted_literal_start(sql: &str, cursor: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut literal: Option<usize> = None;
    let mut dollar: Option<String> = None;
    let (mut double, mut line, mut block) = (false, false, false);
    let mut index = 0;
    while index < cursor {
        let ch = bytes[index];
        let next = byte_at(sql, index + 1);
        if let Some(tag) = &dollar {
            if sql[index..].starts_with(tag.as_str()) {
                index += tag.len() - 1;
                dollar = None;
            }
            index += 1;
            continue;
        }
        if line {
            if ch == b'\n' || ch == b'\r' {
                line = false;
            }
            index += 1;
            continue;
        }
        if block {
            if ch == b'*' && next == b'/' {
                block = false;
                index += 1;
            }
            index += 1;
            continue;
        }
        if literal.is_some() {
            if ch == b'\'' && next == b'\'' {
                index += 1;
            } else if ch == b'\'' {
                literal = None;
            }
            index += 1;
            continue;
        }
        if double {
            if ch == b'"' && next == b'"' {
                index += 1;
            } else if ch == b'"' {
                double = false;
            }
            index += 1;
            continue;
        }
        match ch {
            b'-' if next == b'-' => {
                line = true;
                index += 1;
            }
            b'/' if next == b'*' => {
                block = true;
                index += 1;
            }
            b'"' => double = true,
            b'$' => {
                // `/^\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$/` over `sql.slice(index, cursor)`.
                if let Some(marker) = js_regex!(r"^\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$").find(&sql[index..cursor]) {
                    index += marker.len() - 1;
                    dollar = Some(marker.as_str().to_string());
                }
            }
            b'\'' => literal = Some(index),
            _ => {}
        }
        index += 1;
    }
    literal
}

struct RegclassPrefix {
    name_start: usize,
    name: String,
    schema: Option<String>,
    schema_quoted: bool,
    name_quoted: bool,
    name_quote_closed: bool,
}

struct RegclassPart {
    start: usize,
    value: String,
    quoted: bool,
    quote_closed: bool,
}

fn parse_regclass_prefix(raw: &str) -> Option<RegclassPrefix> {
    let bytes = raw.as_bytes();
    let mut parts: Vec<RegclassPart> = Vec::new();
    let mut index = 0;
    while index < raw.len() && char_at(raw, index).is_some_and(is_js_space) {
        index += char_at(raw, index).map_or(1, char::len_utf8);
    }
    while index <= raw.len() && parts.len() < 2 {
        let start = index;
        let mut value = String::new();
        let mut quoted = false;
        let mut quote_closed = false;
        if bytes.get(index) == Some(&b'"') {
            quoted = true;
            index += 1;
            let value_start = index;
            while index < raw.len() {
                let ch = char_at(raw, index).unwrap_or('\0');
                let next = byte_at(raw, index + 1);
                if ch == '"' && next == b'"' {
                    value.push('"');
                    index += 2;
                } else if ch == '"' {
                    quote_closed = true;
                    index += 1;
                    break;
                } else if ch == '\'' && next == b'\'' {
                    value.push('\'');
                    index += 2;
                } else {
                    value.push(ch);
                    index += ch.len_utf8();
                }
            }
            parts.push(RegclassPart { start: value_start, value, quoted, quote_closed });
        } else {
            while index < raw.len() && bytes[index] != b'.' {
                let ch = char_at(raw, index).unwrap_or('\0');
                if ch == '\'' && byte_at(raw, index + 1) == b'\'' {
                    value.push('\'');
                    index += 2;
                } else if is_js_space(ch) || ch == '"' {
                    return None;
                } else {
                    value.push(ch);
                    index += ch.len_utf8();
                }
            }
            parts.push(RegclassPart { start, value, quoted, quote_closed });
        }
        if index >= raw.len() {
            break;
        }
        if bytes[index] != b'.' || (!quote_closed && quoted) {
            return None;
        }
        index += 1;
        if index >= raw.len() {
            parts.push(RegclassPart { start: index, value: String::new(), quoted: false, quote_closed: false });
        }
    }
    if index < raw.len() || parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let name = parts.pop()?;
    let schema = parts.pop();
    Some(RegclassPrefix {
        name_start: name.start,
        name: name.value,
        schema: schema.as_ref().and_then(|s| {
            (!s.value.is_empty()).then(|| if s.quoted { s.value.clone() } else { s.value.to_lowercase() })
        }),
        schema_quoted: schema.as_ref().is_some_and(|s| s.quoted),
        name_quoted: name.quoted,
        name_quote_closed: name.quote_closed,
    })
}

// ---------------------------------------------------------------------------------------------
// Statement spans (SC:2052-2179)
// ---------------------------------------------------------------------------------------------

fn active_statement_span(sql: &str, cursor: usize, database_type: Option<&str>, dialect: Option<&str>) -> Span {
    let safe_cursor = floor_boundary(sql, cursor);
    let dialect_id = tokens::resolve_dialect_id(database_type, dialect);
    let window = tokens::resolve_statement_window(sql, safe_cursor, dialect_id);
    let window_sql = &sql[window.from..window.to];
    let window_cursor = safe_cursor.saturating_sub(window.from);
    let window_tokens = tokens::tokenize(window_sql, dialect_id, TokenizeOptions::default());
    let span = find_active_statement_span(window_sql, &window_tokens, window_cursor);
    let first = window_tokens
        .iter()
        .find(|token| token.kind != TokenKind::Comment && token.span.end > span.start && token.span.start < span.end);
    let result = first.map_or(span, |token| Span::new(token.span.start, span.end));
    Span::new(result.start + window.from, result.end + window.from)
}

fn line_block_start_re() -> &'static regex::Regex {
    js_regex!(r"(?i)^(select|with)\b")
}

fn http_line_re() -> &'static regex::Regex {
    js_regex!(r"(?i)^(get|post|put|delete|patch|head)\s+/")
}

fn current_line_block_span(sql: &str, cursor: usize, active: Span) -> Option<Span> {
    let safe_cursor = floor_boundary(sql, cursor);
    let before = &sql[..safe_cursor];
    let mut start: Option<usize> = None;
    let mut offset = 0;
    for raw_line in before.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = trim_start(line);
        if !trimmed.is_empty() {
            let indentation = line.len() - trimmed.len();
            if line_block_start_re().is_match(trimmed) {
                start = Some(offset + indentation);
            }
            if http_line_re().is_match(trimmed) {
                start = None;
            }
        }
        // `split(/\r?\n/)` drops the `\r`, and `offset += line.length + 1` counts only the `\n`.
        offset += line.len() + 1;
    }
    let start = start?;
    if active.start > start {
        return None;
    }
    let block_end = current_line_block_end(sql, safe_cursor, start);
    Some(Span::new(start, block_end.map_or(active.end, |end| active.end.min(end))))
}

fn current_line_block_end(sql: &str, cursor: usize, start: usize) -> Option<usize> {
    let mut line_start = if cursor == 0 { 0 } else { sql[..cursor].rfind('\n').map_or(0, |i| i + 1) };
    // JS `lastIndexOf("\n", cursor - 1)` also finds a newline at `cursor - 1`.
    if cursor > 0 && byte_at(sql, cursor - 1) == b'\n' {
        line_start = cursor;
    }
    while line_start < sql.len() {
        let line_end = sql[line_start..].find('\n').map(|i| i + line_start);
        let bounded = line_end.unwrap_or(sql.len());
        let trimmed = trim_start(&sql[line_start..bounded]);
        if line_start > start && (trimmed.is_empty() || http_line_re().is_match(trimmed)) {
            return Some(line_start);
        }
        let Some(end) = line_end else { break };
        line_start = end + 1;
    }
    None
}

/// `sqlCompletionStatementSpan`.
pub fn completion_statement_span(sql: &str, cursor: usize, database_type: Option<&str>, dialect: Option<&str>) -> Span {
    let active = active_statement_span(sql, cursor, database_type, dialect);
    current_line_block_span(sql, cursor, active).unwrap_or(active)
}

// ---------------------------------------------------------------------------------------------
// getSqlCompletionContext (SC:2249)
// ---------------------------------------------------------------------------------------------

fn detect_statement_kind(text: &str) -> SqlStatementKind {
    let trimmed = trim(text);
    let Some(first) = capture1(js_regex!(r"^([A-Za-z_][\w$]*)"), trimmed) else { return SqlStatementKind::Unknown };
    match first.to_lowercase().as_str() {
        "select" | "with" => SqlStatementKind::Select,
        "insert" => SqlStatementKind::Insert,
        "update" => SqlStatementKind::Update,
        "delete" => SqlStatementKind::Delete,
        "create" => SqlStatementKind::Create,
        "alter" => SqlStatementKind::Alter,
        "drop" => SqlStatementKind::Drop,
        _ => SqlStatementKind::Unknown,
    }
}

fn is_call_routine_context(before_token: &str) -> bool {
    js_regex!(r"(?i)\bcall\s+(?:[A-Za-z_][\w$]*\.)?$").is_match(before_token)
        || js_regex!(r"(?i)\bcall\s+(?:[A-Za-z_][\w$]*\.)?[A-Za-z_][\w$]*$").is_match(before_token)
}

fn is_id_start(c: char) -> bool {
    c == '@' || c == '_' || unicode_is(c, true)
}

fn is_id_continue(c: char) -> bool {
    matches!(c, '$' | '_' | '\u{200c}' | '\u{200d}') || unicode_is(c, false)
}

fn unicode_is(c: char, start: bool) -> bool {
    use std::sync::OnceLock;
    static START: OnceLock<regex::Regex> = OnceLock::new();
    static CONTINUE: OnceLock<regex::Regex> = OnceLock::new();
    if c.is_ascii() {
        return if start { c.is_ascii_alphabetic() } else { c.is_ascii_alphanumeric() || c == '_' };
    }
    let re = if start {
        START.get_or_init(|| regex::Regex::new(r"^\p{ID_Start}$").expect("valid regex"))
    } else {
        CONTINUE.get_or_init(|| regex::Regex::new(r"^\p{ID_Continue}$").expect("valid regex"))
    };
    re.is_match(c.encode_utf8(&mut [0; 4]))
}

fn has_alias_marker_at(sql: &str, pos: usize, allow_implicit: bool) -> bool {
    let following = &sql[skip_whitespace_and_comments(sql, pos)..];
    if js_regex!(r"(?i)^as\b").is_match(following) {
        return true;
    }
    if js_regex!(r#"^(?:"[^"]+"|`[^`]+`|\[[^\]]+\])"#).is_match(following) {
        return true;
    }
    if !allow_implicit {
        return false;
    }
    capture1(js_regex!(r"^([A-Za-z_][\w$]*)"), following).is_some_and(|alias| !is_unsafe_alias(&alias.to_lowercase()))
}

fn skip_whitespace_and_comments(sql: &str, mut pos: usize) -> usize {
    loop {
        while let Some(c) = char_at(sql, pos).filter(|c| is_js_space(*c)) {
            pos += c.len_utf8();
        }
        if sql[pos..].starts_with("--") {
            match sql[pos + 2..].find('\n') {
                Some(offset) => pos = pos + 2 + offset + 1,
                None => return sql.len(),
            }
        } else if sql[pos..].starts_with("/*") {
            match sql[pos + 2..].find("*/") {
                Some(offset) => pos = pos + 2 + offset + 2,
                None => return sql.len(),
            }
        } else {
            return pos;
        }
    }
}

fn has_table_alias_after_cursor(sql: &str, cursor: usize) -> bool {
    if has_alias_marker_at(sql, cursor, false) {
        return true;
    }
    let mut pos = cursor;
    while let Some(c) = char_at(sql, pos) {
        if c != '.' && !is_id_continue(c) {
            break;
        }
        pos += c.len_utf8();
    }
    if matches!(byte_at(sql, pos), b'"' | b'`' | b']') {
        pos += 1;
    }
    has_alias_marker_at(sql, pos, true)
}

/// `isUnsafeSqlAlias`.
pub(crate) fn is_unsafe_alias(candidate: &str) -> bool {
    let d = super::data::data();
    d.alias_reserved_words.contains(candidate) || d.alias_keyword_words.contains(candidate)
}

/// `isTableTriggerKeyword`.
fn is_table_trigger_keyword(keyword: &str, dialect_id: &str) -> bool {
    TABLE_TRIGGER_KEYWORDS.contains(&keyword) || (keyword == "desc" && (dialect_id == "mysql" || dialect_id == "doris"))
}

/// `getSqlCompletionContext(sql, cursor, { databaseType, dialect })`.
pub fn get_context(sql: &str, cursor: usize, database_type: Option<&str>, dialect: Option<&str>) -> Context {
    let cursor = floor_boundary(sql, cursor);
    let span = completion_statement_span(sql, cursor, database_type, dialect);
    let raw_statement = &sql[span.start..span.end.max(span.start)];
    let full_statement = trim(raw_statement);
    let cursor_in_statement =
        cursor as isize - span.start as isize - (raw_statement.len() - trim_start(raw_statement).len()) as isize;
    let before_cursor = &sql[span.start.min(cursor)..cursor];

    let trailing = parse_trailing_identifier(before_cursor, database_type);
    let prefix = trailing.as_ref().map_or(String::new(), |t| t.prefix.clone());
    let qualifier = trailing.as_ref().and_then(|t| t.qualifier.clone());
    let qualifier_parts = trailing.as_ref().and_then(|t| t.qualifier_parts.clone());
    let bare_start = trailing.as_ref().map_or(before_cursor.len(), |t| t.start);
    let before_token = trim_end(&before_cursor[..bare_start]);
    let last_word =
        capture1(js_regex!(r"([A-Za-z_][\w$]*)$"), before_token).map(|w| w.to_lowercase()).unwrap_or_default();

    let cte_defs = scan_cte_definitions(full_statement);
    let mut referenced = extract_referenced_tables(
        &mask_resolved_cte_bodies(full_statement, cursor_in_statement, &cte_defs),
        database_type,
    );
    for cte in &cte_defs {
        match referenced.iter_mut().find(|rt| rt.name.to_lowercase() == cte.name.to_lowercase()) {
            None => referenced.push(ReferencedTable {
                name: cte.name.clone(),
                columns: Some(cte.columns.clone()),
                ..Default::default()
            }),
            Some(existing) => {
                if existing.columns.is_none() {
                    existing.columns = Some(cte.columns.clone());
                }
            }
        }
    }
    for sq in extract_subquery_references(full_statement) {
        if !referenced.iter().any(|rt| rt.name.to_lowercase() == sq.name.to_lowercase() && rt.alias == sq.alias) {
            referenced.push(sq);
        }
    }

    let insert_info = detect_insert_column_list_context(before_cursor);
    let update_info = detect_update_context(before_cursor);
    let delete_info = detect_delete_context(before_cursor);
    let oracle_table_function = detect_oracle_table_function_context(before_cursor, database_type);

    let dialect_id = tokens::resolve_dialect_id(database_type, dialect);
    let in_table_list = is_in_table_list_context(before_token, database_type);
    let followed_by_join = is_followed_by_join(before_token);
    let modifier_join = JOIN_MODIFIERS.contains(&last_word.as_str()) && followed_by_join;
    let after_table_trigger = is_table_trigger_keyword(&last_word, dialect_id) || modifier_join || in_table_list;
    let exclusive_tables =
        EXCLUSIVE_TABLE_TRIGGER_KEYWORDS.contains(&last_word.as_str()) || modifier_join || in_table_list;
    let alias_after_cursor = has_table_alias_after_cursor(sql, cursor);
    let auto_alias =
        (last_word == "from" || last_word == "join" || modifier_join || in_table_list) && !alias_after_cursor;
    let exclusive_columns = qualifier.is_some() && !exclusive_tables && insert_info.is_none();
    let prefix_is_cte =
        cte_defs.iter().any(|cte| normalize_identifier_part(&cte.name) == normalize_identifier_part(&prefix));
    if exclusive_tables && !prefix.is_empty() && !prefix_is_cte && referenced.len() > 1 {
        referenced = remove_active_table_reference(referenced, &prefix, qualifier.as_deref());
    }

    let select_list_context = is_in_select_list_context(before_cursor);
    let in_column_context = select_list_context || is_in_column_context(before_cursor) || insert_info.is_some();
    let in_join_condition = is_in_join_condition_context(before_cursor);
    let prioritize_aliases = is_in_order_or_group_by_context(before_cursor);
    let in_call = is_call_routine_context(before_cursor);
    let in_set = update_info.as_ref().is_some_and(|u| u.in_set_clause);
    let package_member =
        qualifier.is_some() && !exclusive_tables && insert_info.is_none() && !in_set && !oracle_table_function;
    let suggest_columns =
        qualifier.is_some() || in_set || insert_info.is_some() || (in_column_context && !referenced.is_empty());
    let suggest_routines = in_call
        || oracle_table_function
        || package_member
        || (!exclusive_tables
            && !exclusive_columns
            && insert_info.is_none()
            && !in_set
            && prefix.encode_utf16().count() >= 2);

    let statement_kind = detect_statement_kind(if before_cursor.is_empty() { full_statement } else { before_cursor });
    let data_type_context = is_create_table_column_type_context(before_token, database_type);
    let preferred_value_keywords = sqlserver_datepart_values(before_cursor, database_type);
    let preferred_keywords = if qualifier.is_some() {
        Vec::new()
    } else {
        preferred_keywords(
            before_cursor,
            before_token,
            select_list_context,
            exclusive_tables,
            update_info.as_ref(),
            delete_info.as_ref(),
            database_type,
        )
    };
    let context_kind = if insert_info.is_some() || in_set {
        ContextKind::Column
    } else if in_call {
        ContextKind::Exec
    } else if qualifier.is_some() && exclusive_columns {
        ContextKind::AliasColumn
    } else if suggest_columns {
        if qualifier.is_some() {
            ContextKind::AliasColumn
        } else {
            ContextKind::Column
        }
    } else if oracle_table_function || suggest_routines {
        ContextKind::Routine
    } else if exclusive_tables || after_table_trigger {
        if statement_kind == SqlStatementKind::Insert && last_word == "into" {
            ContextKind::InsertTarget
        } else if last_word == "join" {
            ContextKind::Join
        } else {
            ContextKind::Table
        }
    } else {
        ContextKind::Keyword
    };

    let has_insert = insert_info.is_some();
    Context {
        prefix,
        replacement_range: None,
        preferred_value_keywords,
        qualifier: if has_insert { None } else { qualifier },
        qualifier_parts: if has_insert { None } else { qualifier_parts },
        suggest_tables: !has_insert && after_table_trigger,
        suggest_columns,
        suggest_keywords: !exclusive_tables && !exclusive_columns && !has_insert && !in_call,
        suggest_routines,
        suggest_join_conditions: !has_insert && in_join_condition && referenced.len() >= 2,
        exclusive_table_suggestions: !has_insert && exclusive_tables,
        exclusive_column_suggestions: exclusive_columns || has_insert || in_set,
        exclusive_routine_suggestions: in_call,
        prioritize_select_aliases: !has_insert && prioritize_aliases,
        select_aliases: if prioritize_aliases { extract_select_aliases(full_statement) } else { Vec::new() },
        insert_table: insert_info.as_ref().map(|i| i.table.clone()),
        insert_database: insert_info.as_ref().and_then(|i| i.database.clone()),
        insert_schema: insert_info.as_ref().and_then(|i| i.schema.clone()),
        insert_table_quoted: insert_info.as_ref().map(|i| i.table_quoted),
        referenced_tables: referenced,
        statement_kind,
        table_trigger_word: (!last_word.is_empty()).then_some(last_word),
        is_group_by: is_in_group_by_context(before_cursor),
        is_empty_group_by: is_empty_group_by_context(before_cursor),
        non_aggregated_select_columns: extract_non_aggregated_select_columns(full_statement),
        comparison_left_column: capture1(
            js_regex!(r"(?i)\b([A-Za-z_][\w$]*(?:\.[A-Za-z_][\w$]*)?)\s*(?:=|!=|<>|>=|<=|>|<)\s*$"),
            before_cursor,
        ),
        on_star: js_regex!(r"(?i)\bselect\b[^;]*\*$").is_match(before_cursor),
        select_list_column_context: select_list_context,
        preferred_keywords,
        update_target: update_info.map(|u| u.target),
        delete_target: delete_info.and_then(|d| d.target),
        oracle_table_function_context: oracle_table_function,
        auto_alias_table_completions: auto_alias,
        table_alias_after_cursor: alias_after_cursor,
        opening_paren_after_cursor: js_regex!(r"^\s*\(").is_match(&sql[cursor..]),
        context_kind,
        data_type_context,
    }
}

fn sqlserver_datepart_values(before_cursor: &str, database_type: Option<&str>) -> Option<Vec<String>> {
    if database_type != Some("sqlserver") {
        return None;
    }
    let call = find_active_function_call(before_cursor)?;
    let d = super::data::data();
    if call.active_group != 0 || !d.sqlserver_datepart_functions.contains(&call.name.to_uppercase()) {
        return None;
    }
    (count_top_level_commas(&call.group_text) == 0).then(|| d.sqlserver_datepart_values.clone())
}

fn is_create_table_column_type_context(before_token: &str, database_type: Option<&str>) -> bool {
    let cleaned = mask_literals_and_comments(before_token, database_type);
    if !js_regex!(r"(?i)^\s*create\s+table\b").is_match(&cleaned) {
        return false;
    }
    let Some(body_start) = cleaned.find('(') else { return false };
    let mut depth = 0usize;
    let mut segment_start = body_start + 1;
    for (index, ch) in cleaned.bytes().enumerate().skip(body_start + 1) {
        match ch {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => segment_start = index + 1,
            _ => {}
        }
    }
    let segment = trim(&cleaned[segment_start..]);
    js_regex!(r#"^(?:[A-Za-z_][\w$]*|`[^`]+`|"[^"]+"|\[[^\]]+\])$"#).is_match(segment)
}

fn remove_active_table_reference(
    tables: Vec<ReferencedTable>,
    prefix: &str,
    qualifier: Option<&str>,
) -> Vec<ReferencedTable> {
    let active = normalize_identifier_part(prefix);
    let active_qualifier = qualifier.map(normalize_identifier_part);
    tables
        .into_iter()
        .filter(|table| {
            if table.alias.is_some() || normalize_identifier_part(&table.name) != active {
                return true;
            }
            matches!((&active_qualifier, &table.schema), (Some(q), Some(schema)) if &normalize_identifier_part(schema) != q)
        })
        .collect()
}

/// The trailing identifier of `parseTrailingIdentifierContext`.
#[derive(Debug, Clone)]
struct TrailingContext {
    start: usize,
    prefix: String,
    qualifier: Option<String>,
    qualifier_parts: Option<Vec<String>>,
}

fn parse_trailing_identifier(input: &str, database_type: Option<&str>) -> Option<TrailingContext> {
    if input.chars().next_back().is_some_and(is_js_space) {
        return None;
    }
    if input.is_empty() {
        return None;
    }
    let i = input.len() - input.chars().next_back().map_or(1, char::len_utf8);
    let ends_with_dot = byte_at(input, i) == b'.';
    let tail = if ends_with_dot { &input[..i] } else { input };
    if tail.is_empty() {
        return ends_with_dot.then(|| TrailingContext {
            start: i,
            prefix: String::new(),
            qualifier: None,
            qualifier_parts: None,
        });
    }
    let mut parts: Vec<String> = Vec::new();
    let mut index = tail.len();
    while index > 0 {
        match parse_trailing_identifier_part(tail, index) {
            None => {
                let omitted = database_type == Some("sqlserver")
                    && byte_at(tail, index - 1) == b'.'
                    && parse_trailing_identifier_part(tail, index - 1).is_some();
                if !omitted {
                    break;
                }
                parts.insert(0, SQLSERVER_DEFAULT_SCHEMA.to_string());
                index -= 1;
                continue;
            }
            Some((start, raw)) => {
                parts.insert(0, unquote_identifier(raw));
                index = start;
                if index == 0 || byte_at(tail, index - 1) != b'.' {
                    break;
                }
                index -= 1;
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    let start = index;
    if parts.len() >= 2 || ends_with_dot {
        let qualifier_parts: Vec<String> =
            if ends_with_dot { parts.clone() } else { parts[..parts.len() - 1].to_vec() };
        let prefix = if ends_with_dot { String::new() } else { parts.last().cloned().unwrap_or_default() };
        let qualifier = qualifier_parts.join(".");
        return Some(TrailingContext {
            start,
            prefix,
            qualifier: (!qualifier.is_empty()).then_some(qualifier),
            qualifier_parts: (!qualifier_parts.is_empty()).then_some(qualifier_parts),
        });
    }
    Some(TrailingContext { start, prefix: parts[0].clone(), qualifier: None, qualifier_parts: None })
}

fn parse_trailing_identifier_part(input: &str, end_exclusive: usize) -> Option<(usize, &str)> {
    if end_exclusive == 0 {
        return None;
    }
    let bytes = input.as_bytes();
    let end = end_exclusive - 1;
    match bytes[end] {
        b'"' => {
            let mut start = end as isize - 1;
            while start >= 0 {
                if bytes[start as usize] == b'"' {
                    if start > 0 && bytes[start as usize - 1] == b'"' {
                        start -= 2;
                        continue;
                    }
                    return Some((start as usize, &input[start as usize..end_exclusive]));
                }
                start -= 1;
            }
            None
        }
        b'`' => {
            let start = input[..end].rfind('`')?;
            Some((start, &input[start..end_exclusive]))
        }
        b']' => {
            let start = input[..end].rfind('[')?;
            Some((start, &input[start..end_exclusive]))
        }
        _ => {
            if !input.is_char_boundary(end_exclusive) {
                return None;
            }
            let head = &input[..end_exclusive];
            let mut start = end_exclusive;
            for (index, c) in head.char_indices().rev() {
                if c == '@' || is_id_continue(c) {
                    start = index;
                } else {
                    break;
                }
            }
            if start == end_exclusive {
                return None;
            }
            let raw = &head[start..];
            raw.chars().next().filter(|c| is_id_start(*c)).map(|_| (start, raw))
        }
    }
}

fn strip_quotes_simple(text: &str) -> String {
    let single = js_regex!(r"'[^']*'").replace_all(text, "''");
    js_regex!(r#""[^"]*""#).replace_all(&single, "''").into_owned()
}

fn strip_quotes_keep_double(text: &str) -> String {
    let single = js_regex!(r"'[^']*'").replace_all(text, "''");
    js_regex!(r#""[^"]*""#).replace_all(&single, "\"\"").into_owned()
}

fn is_in_column_context(before_cursor: &str) -> bool {
    if before_cursor.is_empty() {
        return false;
    }
    if is_in_select_list_context(before_cursor) || is_in_order_or_group_by_context(before_cursor) {
        return true;
    }
    let cleaned = strip_quotes_simple(before_cursor);
    let words = js_split_whitespace(trim_end(&cleaned));
    let low = words.len().saturating_sub(3);
    for i in (low..words.len()).rev() {
        let raw = words[i].to_lowercase();
        if js_regex!(r"^[=<>!+\-/(,]$").is_match(&raw) {
            return true;
        }
        let word: String = raw.chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '.').collect();
        if ["where", "on", "having", "set", "and", "or", "not", "is", "like", "in", "between", "select"]
            .contains(&word.as_str())
        {
            return true;
        }
        if word == "by" && i > 0 && ["order", "group"].contains(&words[i - 1].to_lowercase().as_str()) {
            return true;
        }
    }
    false
}

/// `isInSelectListContext`.
pub(crate) fn is_in_select_list_context(before_cursor: &str) -> bool {
    let bytes = before_cursor.as_bytes();
    let mut depth = 0usize;
    let (mut single, mut double, mut backtick) = (false, false, false);
    let mut open: HashMap<usize, bool> = HashMap::new();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        let next = byte_at(before_cursor, i + 1);
        if single {
            if (ch == b'\\' && next != 0) || (ch == b'\'' && next == b'\'') {
                i += 1;
            } else if ch == b'\'' {
                single = false;
            }
            i += 1;
            continue;
        }
        if double {
            if ch == b'"' && next == b'"' {
                i += 1;
            } else if ch == b'"' {
                double = false;
            }
            i += 1;
            continue;
        }
        if backtick {
            if ch == b'`' {
                backtick = false;
            }
            i += 1;
            continue;
        }
        match ch {
            b'\'' => single = true,
            b'"' => double = true,
            b'`' => backtick = true,
            b'(' => depth += 1,
            b')' => {
                open.remove(&depth);
                depth = depth.saturating_sub(1);
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let mut end = i + 1;
                while end < bytes.len() && is_identifier_part(bytes[end]) {
                    end += 1;
                }
                let word = before_cursor[i..end].to_lowercase();
                if word == "select" {
                    open.insert(depth, true);
                } else if word == "from" {
                    open.insert(depth, false);
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    open.get(&depth) == Some(&true)
}

fn is_in_join_condition_context(before_cursor: &str) -> bool {
    let cleaned = strip_quotes_simple(before_cursor).to_lowercase();
    let segment = cleaned.rfind(" join ").map_or(cleaned.as_str(), |index| &cleaned[index..]);
    if !js_regex!(r"\bon\b").is_match(segment) {
        return false;
    }
    js_regex!(r"(?i)\b(?:on|and)\s+[a-z0-9_$]*$").is_match(segment)
}

/// `isInOrderOrGroupByContext`.
pub(crate) fn is_in_order_or_group_by_context(before_cursor: &str) -> bool {
    let cleaned = strip_quotes_keep_double(before_cursor).to_lowercase();
    let last = cleaned.rfind("order by").max(cleaned.rfind("group by"));
    let Some(last) = last else { return false };
    !js_regex!(r"\b(?:where|having|limit|offset|union|intersect|except|join|from)\b").is_match(&cleaned[last..])
}

fn is_in_group_by_context(before_cursor: &str) -> bool {
    let cleaned = strip_quotes_keep_double(before_cursor).to_lowercase();
    let Some(group) = cleaned.rfind("group by") else { return false };
    if cleaned.rfind("order by").is_some_and(|order| order > group) {
        return false;
    }
    !js_regex!(r"\b(?:where|having|limit|offset|union|intersect|except|join|from)\b").is_match(&cleaned[group..])
}

fn is_empty_group_by_context(before_cursor: &str) -> bool {
    if !is_in_group_by_context(before_cursor) {
        return false;
    }
    let cleaned = strip_quotes_keep_double(before_cursor).to_lowercase();
    cleaned.rfind("group by").is_some_and(|group| trim(&cleaned[group + "group by".len()..]).is_empty())
}

fn extract_non_aggregated_select_columns(sql: &str) -> Vec<String> {
    let Some(list) = extract_select_list(sql) else { return Vec::new() };
    let mut columns = Vec::new();
    for expression in split_top_level(&list, b',') {
        let trimmed = trim(&expression);
        if trimmed == "*"
            || js_regex!(
                r"(?i)^(COUNT|SUM|AVG|MIN|MAX|GROUP_CONCAT|STRING_AGG|ARRAY_AGG|JSON_ARRAYAGG|JSON_OBJECTAGG)\s*\("
            )
            .is_match(trimmed)
        {
            continue;
        }
        if let Some(alias) = capture1(js_regex!(r"(?i)\bas\s+([A-Za-z_][\w$]*)$"), trimmed) {
            columns.push(alias);
            continue;
        }
        if let Some(last) = capture1(js_regex!(r"([A-Za-z_][\w$]*)$"), trimmed) {
            columns.push(last);
        }
    }
    columns
}

struct InsertInfo {
    table: String,
    database: Option<String>,
    schema: Option<String>,
    table_quoted: bool,
}

fn detect_insert_column_list_context(before_cursor: &str) -> Option<InsertInfo> {
    let cleaned = js_regex!(r"'[^']*'").replace_all(before_cursor, "''");
    let re = js_regex!(
        r#"(?i)\binsert\s+into\s+((?:"[^"]+"|`[^`]+`|\[[^\]]+\]|[A-Za-z_][\w$]*)(?:\.(?:"[^"]+"|`[^`]+`|\[[^\]]+\]|[A-Za-z_][\w$]*)){0,2})\s*\([^)]*$"#
    );
    let full = capture1(re, &cleaned)?;
    let parts = super::quoting::split_qualified_name_parts(&full);
    let table = parts.last()?.clone();
    Some(InsertInfo {
        database: (parts.len() >= 3).then(|| parts[parts.len() - 3].clone()),
        schema: (parts.len() >= 2).then(|| parts[parts.len() - 2].clone()),
        table,
        table_quoted: split_qualified_name_raw_parts(&full).last().is_some_and(|part| is_quoted_identifier(part)),
    })
}

/// `detectUpdateCompletionContext`.
#[derive(Debug, Clone)]
pub(crate) struct UpdateInfo {
    pub target: Target,
    pub after_target: bool,
    pub in_set_clause: bool,
    pub after_set_assignments: bool,
}

fn is_blocked_alias(word: &str) -> bool {
    let lower = word.to_lowercase();
    ["set", "where"].iter().any(|kw| {
        lower.starts_with(kw)
            && lower.as_bytes().get(kw.len()).is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
    })
}

fn detect_update_context(before_cursor: &str) -> Option<UpdateInfo> {
    let cleaned = strip_quotes_keep_double(before_cursor);
    let head = js_regex!(
        r#"(?i)^\s*update\s+((?:"[^"]+"|`[^`]+`|[A-Za-z_][\w$]*)(?:\.(?:"[^"]+"|`[^`]+`|[A-Za-z_][\w$]*))?)"#
    )
    .captures(&cleaned)?;
    let name = head.get(1).map_or("", |m| m.as_str());
    let mut match_end = head.get(0).map_or(0, |m| m.end());
    let rest = &cleaned[match_end..];
    // `(?:\s+(?:as\s+)?((?!set\b|where\b)[A-Za-z_][\w$]*))?`
    if let Some(caps) = js_regex!(r"(?i)^\s+as\s+([A-Za-z_][\w$]*)").captures(rest).filter(|c| !is_blocked_alias(&c[1]))
    {
        match_end += caps.get(0).map_or(0, |m| m.end());
    } else if let Some(caps) = js_regex!(r"^\s+([A-Za-z_][\w$]*)").captures(rest).filter(|c| !is_blocked_alias(&c[1])) {
        match_end += caps.get(0).map_or(0, |m| m.end());
    }
    let (first, second) = split_qualified_name(name);
    let first = first?;
    let target = match second {
        Some(table) => Target { schema: Some(first), table },
        None => Target { table: first, schema: None },
    };
    let after_target_text = trim_start(&cleaned[match_end..]);
    let after_target = after_target_text.is_empty() || js_regex!(r"(?i)^[A-Za-z_][\w$]*$").is_match(after_target_text);
    let Some(set_index) = js_regex!(r"(?i)\bset\b").find(after_target_text).map(|m| m.start()) else {
        return Some(UpdateInfo { target, after_target, in_set_clause: false, after_set_assignments: false });
    };
    let set_segment = &after_target_text[set_index + 3..];
    let in_set_clause = !js_regex!(r"(?i)\bwhere\b").is_match(set_segment);
    let after_set_assignments = in_set_clause
        && js_regex!(r#"(?i)(?:=|,)\s*(?:''|""|[A-Za-z0-9_.$]+)?\s+[A-Za-z_][\w$]*$"#).is_match(set_segment);
    Some(UpdateInfo { target, after_target: false, in_set_clause, after_set_assignments })
}

/// `detectDeleteCompletionContext`.
#[derive(Debug, Clone)]
pub(crate) struct DeleteInfo {
    pub target: Option<Target>,
    pub after_target: bool,
}

fn detect_delete_context(before_cursor: &str) -> Option<DeleteInfo> {
    let cleaned = strip_quotes_keep_double(before_cursor);
    let re = js_regex!(
        r#"(?i)^\s*delete(?:\s+[A-Za-z_][\w$]*)?\s+from\s+((?:"[^"]+"|`[^`]+`|[A-Za-z_][\w$]*)(?:\.(?:"[^"]+"|`[^`]+`|[A-Za-z_][\w$]*))?)(?:\s+(?:as\s+)?([A-Za-z_][\w$]*))?"#
    );
    let Some(caps) = re.captures(&cleaned) else {
        return js_regex!(r"(?i)^\s*delete\s+(?:from\s+)?[A-Za-z_][\w$]*$")
            .is_match(&cleaned)
            .then_some(DeleteInfo { target: None, after_target: false });
    };
    let (first, second) = split_qualified_name(caps.get(1).map_or("", |m| m.as_str()));
    let target = first.map(|first| match second {
        Some(table) => Target { schema: Some(first), table },
        None => Target { table: first, schema: None },
    });
    let after = trim_start(&cleaned[caps.get(0).map_or(0, |m| m.end())..]);
    Some(DeleteInfo { target, after_target: after.is_empty() || js_regex!(r"(?i)^[A-Za-z_][\w$]*$").is_match(after) })
}

fn detect_oracle_table_function_context(before_cursor: &str, database_type: Option<&str>) -> bool {
    let cleaned = mask_literals_and_comments(before_cursor, database_type);
    js_regex!(r#"(?i)\b(?:from|join)\s+table\s*\(\s*(?:(?:"[^"]+"|`[^`]+`|[A-Za-z_][\w$]*)\.){0,2}[A-Za-z_][\w$]*$"#)
        .is_match(&cleaned)
}

fn preferred_keywords(
    before_cursor: &str,
    before_token: &str,
    select_list: bool,
    exclusive_tables: bool,
    update: Option<&UpdateInfo>,
    delete: Option<&DeleteInfo>,
    database_type: Option<&str>,
) -> Vec<String> {
    let mut keywords = Vec::new();
    if select_list && has_select_list_expression(before_cursor, database_type) {
        keywords.push("FROM".to_string());
    }
    if is_after_join_modifier_context(before_cursor, database_type) {
        keywords.push("JOIN".to_string());
    }
    if !exclusive_tables && is_after_select_body_expression(before_token, database_type) {
        keywords.push("LIMIT".to_string());
    }
    if is_after_condition_expression(before_token, database_type) {
        keywords.push("AND".to_string());
        keywords.push("OR".to_string());
    }
    if update.is_some_and(|u| u.after_target) {
        keywords.push("SET".to_string());
    }
    if update.is_some_and(|u| u.after_set_assignments) {
        keywords.push("WHERE".to_string());
    }
    if delete.is_some_and(|d| d.after_target) {
        keywords.push("WHERE".to_string());
    }
    keywords
}

fn has_select_list_expression(before_cursor: &str, database_type: Option<&str>) -> bool {
    let masked = mask_literals_and_comments(before_cursor, database_type);
    let cleaned = trim_end(&masked);
    let Some(select) = last_top_level_keyword_index(cleaned, "select") else { return false };
    let after = trim(&cleaned[select + "select".len()..]);
    !after.is_empty() && !js_regex!(r"(?i)^distinct\s*$").is_match(after)
}

const SELECT_BODY_INCOMPLETE_TAIL: &[&str] = &[
    "where", "and", "or", "not", "having", "group", "order", "by", "on", "is", "in", "like", "between", "left",
    "right", "inner", "outer", "cross", "full", "natural",
];
const CONDITION_INCOMPLETE_TAIL: &[&str] =
    &["where", "and", "or", "not", "having", "on", "is", "in", "like", "between", "exists"];

fn last_keyword(cleaned: &str) -> Option<String> {
    capture1(js_regex!(r"\b([A-Za-z_][\w$]*)\s*$"), cleaned).map(|word| word.to_lowercase())
}

fn is_after_select_body_expression(before_token: &str, database_type: Option<&str>) -> bool {
    let masked = mask_literals_and_comments(before_token, database_type);
    let cleaned = trim_end(&masked);
    if !js_regex!(r"(?i)^\s*(?:with\b[\s\S]*\bselect\b|select\b)").is_match(cleaned)
        || !js_regex!(r"(?i)\bfrom\b").is_match(cleaned)
        || js_regex!(r"(?i)\b(?:limit|offset|union|intersect|except)\b").is_match(cleaned)
        || js_regex!(r"[,.(+\-*/%<>=!&|]$").is_match(cleaned)
    {
        return false;
    }
    !last_keyword(cleaned).is_some_and(|word| SELECT_BODY_INCOMPLETE_TAIL.contains(&word.as_str()))
}

fn is_after_condition_expression(before_token: &str, database_type: Option<&str>) -> bool {
    let masked = mask_literals_and_comments(before_token, database_type);
    let cleaned = trim_end(&masked);
    if !has_active_condition_clause(cleaned) {
        return false;
    }
    if last_keyword(cleaned).is_some_and(|word| CONDITION_INCOMPLETE_TAIL.contains(&word.as_str())) {
        return false;
    }
    is_expression_tail_complete(cleaned)
}

/// `isAfterJoinModifierContext`.
pub(crate) fn is_after_join_modifier_context(before_cursor: &str, database_type: Option<&str>) -> bool {
    let masked = mask_literals_and_comments(before_cursor, database_type);
    let cleaned = trim_end(&masked);
    let Some(modifier) = last_keyword(cleaned) else { return false };
    if !JOIN_MODIFIERS.contains(&modifier.as_str()) {
        return false;
    }
    let before_modifier = trim_end(&cleaned[..cleaned.len() - modifier.len()]);
    let intro = last_top_level_keyword_index(before_modifier, "from")
        .max(last_top_level_keyword_index(before_modifier, "join"));
    let Some(intro) = intro else { return false };
    let boundary = ["where", "group", "order", "having", "limit", "offset", "union", "intersect", "except"]
        .iter()
        .filter_map(|keyword| last_top_level_keyword_index(before_modifier, keyword))
        .max();
    if boundary.is_some_and(|boundary| boundary > intro) {
        return false;
    }
    let segment = js_regex!(r"(?i)^\s*(?:from|join)\b").replace(&before_modifier[intro..], "");
    !trim(&segment).is_empty()
}

fn has_active_condition_clause(sql: &str) -> bool {
    let lower = sql.to_lowercase();
    let index =
        ["where", "having", "on"].iter().filter_map(|keyword| last_top_level_keyword_index(&lower, keyword)).max();
    let Some(index) = index else { return false };
    !js_regex!(r"\b(?:group\s+by|order\s+by|limit|offset|union|intersect|except)\b").is_match(&lower[index..])
}

fn is_expression_tail_complete(sql: &str) -> bool {
    let trimmed = trim_end(sql);
    let Some(last) = trimmed.chars().next_back() else { return false };
    if ",.(+-*/%<>=!&|".contains(last) {
        return false;
    }
    js_regex!(r#"(?i)(?:\)|\]|\b(?:true|false|null)\b|`[^`]+`|"[^"]*"|''|\b\d+(?:\.\d+)?\b|\b[A-Za-z_][\w$]*\b)$"#)
        .is_match(trimmed)
}

/// `lastTopLevelKeywordIndex`: the byte offset of the last `keyword` outside parentheses.
pub(crate) fn last_top_level_keyword_index(sql: &str, keyword: &str) -> Option<usize> {
    let lower = sql.to_lowercase();
    // Lowercasing may change byte lengths outside ASCII; scan the original when it does.
    let text = if lower.len() == sql.len() { lower } else { sql.to_string() };
    let bytes = text.as_bytes();
    let target = keyword.to_lowercase();
    let mut depth = 0usize;
    let mut last = None;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {
                if depth == 0
                    && text[index..].as_bytes().len() >= target.len()
                    && bytes[index..index + target.len()].eq_ignore_ascii_case(target.as_bytes())
                    && !(index > 0 && is_identifier_part(bytes[index - 1]))
                    && !bytes.get(index + target.len()).is_some_and(|b| is_identifier_part(*b))
                {
                    last = Some(index);
                    index += target.len();
                    continue;
                }
            }
        }
        index += 1;
    }
    last
}

// ---------------------------------------------------------------------------------------------
// Literal masking and referenced tables (SC:2907-3216)
// ---------------------------------------------------------------------------------------------

const ASCII_ONLY_UNQUOTED: &[&str] = &[
    "clickhouse",
    "snowflake",
    "bigquery",
    "hive",
    "argo",
    "spark",
    "trino",
    "prestosql",
    "impala",
    "db2",
    "teradata",
];
const MYSQL_DASH_COMMENT: &[&str] = &["mysql", "doris", "starrocks"];
const TABLE_REF_INTRODUCERS: &[&str] = &["from", "join", "straight_join", "update", "apply"];

/// `maskSqlLiteralsAndComments`.
pub(crate) fn mask_literals_and_comments(sql: &str, database_type: Option<&str>) -> String {
    let dialect_id = tokens::resolve_dialect_id(database_type, None);
    let mysql_family = database_type.is_some_and(|db| MYSQL_DASH_COMMENT.contains(&db));
    let options = TokenizeOptions {
        mysql_dash_comment_requires_whitespace: mysql_family,
        mysql_backslash_escape: tokens::backslash_escape_dialect(database_type),
        mysql_double_quote_is_string: false,
    };
    let toks = tokens::tokenize(sql, dialect_id, options);
    let mut out = String::with_capacity(sql.len());
    let mut cursor = 0;
    let mut after_operator = false;
    #[derive(PartialEq)]
    enum RefState {
        None,
        Expect,
        After,
    }
    let mut state = RefState::None;
    for t in &toks {
        out.push_str(&sql[cursor..t.span.start]);
        let double_quoted = t.kind == TokenKind::QuotedIdentifier && t.quote.as_deref() == Some("\"");
        let segment = state == RefState::Expect && matches!(t.kind, TokenKind::QuotedIdentifier | TokenKind::Word);
        let mask_value =
            t.kind == TokenKind::String || (double_quoted && (after_operator || (mysql_family && !segment)));
        if t.kind == TokenKind::Comment {
            out.push(' ');
        } else if mask_value {
            let quote = t.quote.as_deref().unwrap_or("\"");
            out.push_str(quote);
            out.push_str(quote);
        } else {
            out.push_str(&sql[t.span.start..t.span.end]);
        }
        cursor = t.span.end;
        after_operator = t.kind == TokenKind::Operator || (t.kind == TokenKind::Comment && after_operator);
        if t.kind != TokenKind::Comment {
            state = if segment {
                RefState::After
            } else if state == RefState::After && t.kind == TokenKind::Punctuation && t.text == "." {
                RefState::Expect
            } else if t.kind == TokenKind::Word && TABLE_REF_INTRODUCERS.contains(&t.normalized.as_str()) {
                RefState::Expect
            } else {
                RefState::None
            };
        }
    }
    out.push_str(&sql[cursor.min(sql.len())..]);
    out
}

const REFERENCE_ALIAS_BLACKLIST: &[&str] = &[
    "where",
    "group",
    "order",
    "having",
    "limit",
    "offset",
    "union",
    "intersect",
    "except",
    "and",
    "or",
    "not",
    "is",
    "like",
    "in",
    "between",
    "exists",
    "select",
    "from",
    "join",
    "straight_join",
    "left",
    "right",
    "inner",
    "outer",
    "cross",
    "apply",
    "full",
    "natural",
    "on",
    "as",
    "set",
    "insert",
    "update",
    "delete",
    "create",
    "drop",
    "alter",
    "into",
    "values",
    "returning",
    "for",
    "window",
    "partition",
    "over",
    "with",
    "recursive",
    "lateral",
    "when",
    "then",
    "else",
    "end",
    "case",
    "cast",
    "coalesce",
    "null",
    "true",
    "false",
    "distinct",
    "all",
    "primary",
    "key",
    "foreign",
    "references",
    "constraint",
    "default",
    "check",
    "unique",
    "index",
    "table",
    "view",
    "database",
    "schema",
    "describe",
    "explain",
    "analyze",
    "pivot",
    "unpivot",
    "asof",
    "positional",
    "anti",
    "semi",
    "sample",
    "filter",
    "qualify",
    "fetch",
    "next",
    "rows",
    "only",
    "preceding",
    "following",
    "current",
    "unbounded",
    "asc",
    "desc",
    "nulls",
    "first",
    "last",
    "ignore",
    "respect",
];

fn table_ref_regex(kind: u8) -> &'static regex::Regex {
    let quoted = r#"(?:"[^"]+"|`[^`]+`|\[[^\]]+\])"#;
    let build = |unquoted: &str, alias: &str, double_dot: bool| {
        let identifier = format!("(?:{quoted}|{unquoted})");
        let separator =
            if double_dot { format!(r"\.(?:{identifier}|\.{identifier})") } else { format!(r"\.{identifier}") };
        format!(
            r"(?i)\b(?:from|join|straight_join|update|apply)\s+({identifier}(?:{separator}){{0,3}})(?:\s+(?:as\s+)?({alias}))?"
        )
    };
    use std::sync::OnceLock;
    static ASCII: OnceLock<regex::Regex> = OnceLock::new();
    static UNICODE: OnceLock<regex::Regex> = OnceLock::new();
    static SQLSERVER: OnceLock<regex::Regex> = OnceLock::new();
    let unicode_ident = r"[_\p{ID_Start}][@#$_\x{200c}\x{200d}\p{ID_Continue}]*";
    let unicode_alias = r"[_\p{ID_Start}][$_\x{200c}\x{200d}\p{ID_Continue}]*";
    match kind {
        0 => ASCII.get_or_init(|| super::js_re(&build(r"[A-Za-z_][\w$@#]*", r"[A-Za-z_][\w$]*", false))),
        1 => UNICODE.get_or_init(|| super::js_re(&build(unicode_ident, unicode_alias, false))),
        _ => SQLSERVER.get_or_init(|| super::js_re(&build(unicode_ident, unicode_alias, true))),
    }
}

fn is_elasticsearch_style_index(name: &str) -> bool {
    if (name.starts_with('"') && name.ends_with('"')) || (name.starts_with('`') && name.ends_with('`')) {
        return false;
    }
    name.contains('-') || name.contains('*')
}

/// `extractReferencedTables`.
pub(crate) fn extract_referenced_tables(sql: &str, database_type: Option<&str>) -> Vec<ReferencedTable> {
    let pattern = match database_type {
        None => table_ref_regex(0),
        Some(db) if ASCII_ONLY_UNQUOTED.contains(&db) => table_ref_regex(0),
        Some("sqlserver") => table_ref_regex(2),
        Some(_) => table_ref_regex(1),
    };
    let scan = mask_literals_and_comments(sql, database_type);
    let mut referenced = Vec::new();
    let mut position = 0;
    while position <= scan.len() {
        let Some(caps) = pattern.captures_at(&scan, position) else { break };
        let whole = caps.get(0).expect("match");
        let raw_name = caps.get(1).map_or("", |m| m.as_str());
        let alias = caps.get(2).map(|m| m.as_str());
        // `lastIndex` resumes after the match, or at the alias when the alias is a keyword.
        position = match alias {
            Some(alias) if REFERENCE_ALIAS_BLACKLIST.contains(&alias.to_lowercase().as_str()) => {
                whole.end() - alias.len()
            }
            _ => whole.end(),
        };
        if whole.end() == whole.start() {
            position += 1;
        }
        let quoted_name = raw_name.starts_with('"') || raw_name.starts_with('`') || raw_name.starts_with('[');
        if !quoted_name && REFERENCE_ALIAS_BLACKLIST.contains(&raw_name.to_lowercase().as_str()) {
            continue;
        }
        let clean_alias =
            alias.filter(|a| !REFERENCE_ALIAS_BLACKLIST.contains(&a.to_lowercase().as_str())).map(str::to_string);
        if is_elasticsearch_style_index(raw_name) {
            referenced.push(ReferencedTable {
                name: unquote_identifier(raw_name),
                alias: clean_alias,
                ..Default::default()
            });
            continue;
        }
        let raw_parts = split_qualified_name_raw_parts(raw_name);
        let omitted_schema =
            database_type == Some("sqlserver") && raw_parts.len() >= 3 && raw_parts[raw_parts.len() - 2].is_empty();
        let unquoted_raw: Vec<String> = raw_parts.iter().map(|p| unquote_identifier(p)).collect();
        let parts: Vec<String> = unquoted_raw.iter().filter(|p| !p.is_empty()).cloned().collect();
        let Some(name) = unquoted_raw.last().filter(|n| !n.is_empty()).cloned() else { continue };
        referenced.push(ReferencedTable {
            name,
            name_quoted: Some(raw_parts.last().is_some_and(|p| is_quoted_identifier(p))),
            database: if omitted_schema {
                Some(unquoted_raw[unquoted_raw.len() - 3].clone()).filter(|d| !d.is_empty())
            } else {
                (parts.len() >= 3).then(|| parts[parts.len() - 3].clone())
            },
            schema: if omitted_schema {
                Some(SQLSERVER_DEFAULT_SCHEMA.to_string())
            } else {
                (parts.len() >= 2).then(|| parts[parts.len() - 2].clone())
            },
            schema_quoted: if omitted_schema {
                None
            } else {
                (parts.len() >= 2).then(|| is_quoted_identifier(&raw_parts[raw_parts.len() - 2]))
            },
            alias: clean_alias,
            ..Default::default()
        });
    }
    referenced
}

fn extract_select_aliases(sql: &str) -> Vec<String> {
    let Some(list) = extract_select_list(sql) else { return Vec::new() };
    let mut aliases = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for expression in split_top_level(&list, b',') {
        if let Some(alias) = extract_select_alias(&expression) {
            if seen.insert(alias.to_lowercase()) {
                aliases.push(alias);
            }
        }
    }
    aliases
}

/// `extractSelectList`.
fn extract_select_list(sql: &str) -> Option<String> {
    let lower = sql.to_lowercase();
    if lower.len() != sql.len() {
        return extract_select_list_in(sql, sql);
    }
    extract_select_list_in(sql, &lower)
}

fn extract_select_list_in(sql: &str, lower: &str) -> Option<String> {
    let select = js_regex!(r"(?i)\bselect\b").find(lower)?.start();
    let bytes = sql.as_bytes();
    let mut depth = 0usize;
    let (mut single, mut double) = (false, false);
    let mut i = select + "select".len();
    while i < bytes.len() {
        let ch = bytes[i];
        if ch == b'\'' && !double {
            single = !single;
        } else if ch == b'"' && !single {
            double = !double;
        } else if !(single || double) {
            if ch == b'(' {
                depth += 1;
            } else if ch == b')' {
                depth = depth.saturating_sub(1);
            } else if depth == 0
                && lower.as_bytes().get(i..i + 4).is_some_and(|w| w.eq_ignore_ascii_case(b"from"))
                && !(i > 0 && is_identifier_part(bytes[i - 1]))
                && !bytes.get(i + 4).is_some_and(|b| is_identifier_part(*b))
            {
                return Some(trim(&sql[select + "select".len()..i]).to_string());
            }
        }
        i += 1;
    }
    None
}

fn extract_select_alias(expression: &str) -> Option<String> {
    let trimmed = trim(expression);
    if let Some(alias) = capture1(js_regex!(r"(?i)\bas\s+([A-Za-z_][\w$]*)$"), trimmed) {
        return Some(alias);
    }
    let alias = capture1(js_regex!(r"(?:^|[\s)])([A-Za-z_][\w$]*)$"), trimmed)?;
    let without = trim_end(&trimmed[..trimmed.len() - alias.len()]);
    if without.is_empty() || js_regex!(r"^[A-Za-z_][\w$]*(?:\.[A-Za-z_][\w$]*)?$").is_match(trimmed) {
        return None;
    }
    Some(alias)
}

/// `findMatchingParen`.
fn find_matching_paren(sql: &str, open: usize) -> Option<usize> {
    let bytes = sql.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut depth = 1;
    let (mut single, mut double) = (false, false);
    for (i, &ch) in bytes.iter().enumerate().skip(open + 1) {
        if ch == b'\'' && !double {
            single = !single;
            continue;
        }
        if ch == b'"' && !single {
            double = !double;
            continue;
        }
        if single || double {
            continue;
        }
        if ch == b'(' {
            depth += 1;
        } else if ch == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn extract_select_column_names(sql: &str) -> Vec<String> {
    let Some(list) = extract_select_list(sql) else { return Vec::new() };
    let mut names = Vec::new();
    for expression in split_top_level(&list, b',') {
        let trimmed = trim(&expression);
        if trimmed == "*" {
            continue;
        }
        if js_regex!(r"^[A-Za-z_][\w$]*$").is_match(trimmed) {
            names.push(trimmed.to_string());
            continue;
        }
        if let Some(alias) = capture1(js_regex!(r"(?i)\bas\s+([A-Za-z_][\w$]*)$"), trimmed) {
            names.push(alias);
            continue;
        }
        if let Some(last) = capture1(js_regex!(r"([A-Za-z_][\w$]*)$"), trimmed) {
            names.push(last);
        }
    }
    names
}

/// `ScannedCteDefinition`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CteDefinition {
    pub name: String,
    pub columns: Vec<String>,
    body_start: usize,
    body_end: usize,
}

fn skip_spaces(sql: &str, mut pos: usize) -> usize {
    while let Some(c) = char_at(sql, pos).filter(|c| is_js_space(*c)) {
        pos += c.len_utf8();
    }
    pos
}

/// `scanCteDefinitions`.
pub fn scan_cte_definitions(sql: &str) -> Vec<CteDefinition> {
    let mut ctes = Vec::new();
    let Some(with) = js_regex!(r"(?i)\bwith\b").find(sql) else { return ctes };
    let mut pos = with.start() + 4;
    if let Some(recursive) = js_regex!(r"(?i)^\s+recursive\b").find(&sql[pos..]) {
        pos += recursive.end();
    }
    while pos < sql.len() {
        pos = skip_spaces(sql, pos);
        if pos >= sql.len() {
            break;
        }
        if matches!(byte_at(sql, pos), b',' | b';') {
            pos += 1;
            continue;
        }
        let Some(name) = capture1(js_regex!(r"^([A-Za-z_][\w$]*)"), &sql[pos..]) else { break };
        pos += name.len();
        pos = skip_spaces(sql, pos);
        let mut columns: Vec<String> = Vec::new();
        if byte_at(sql, pos) == b'(' {
            if let Some(end) = find_matching_paren(sql, pos) {
                let list = trim(&sql[pos + 1..end]);
                if !js_regex!(r"(?i)\bselect\b").is_match(list) {
                    columns = list.split(',').map(|c| trim(c).to_string()).filter(|c| !c.is_empty()).collect();
                    pos = skip_spaces(sql, end + 1);
                }
            }
        }
        pos = skip_spaces(sql, pos);
        let window_end = floor_boundary(sql, pos + 5);
        if js_regex!(r"(?i)\bas\b").is_match(&sql[pos..window_end]) {
            pos += 2;
            pos = skip_spaces(sql, floor_boundary(sql, pos));
        }
        if pos >= sql.len() || byte_at(sql, pos) != b'(' {
            break;
        }
        let Some(body_end) = find_matching_paren(sql, pos) else { break };
        if columns.is_empty() {
            columns = extract_select_column_names(&sql[pos + 1..body_end]);
        }
        ctes.push(CteDefinition { name, columns, body_start: pos, body_end });
        pos = body_end + 1;
    }
    ctes
}

/// `extractCteDefinitions`.
pub fn extract_cte_definitions(sql: &str) -> Vec<(String, Vec<String>)> {
    scan_cte_definitions(sql).into_iter().map(|cte| (cte.name, cte.columns)).collect()
}

fn mask_resolved_cte_bodies(statement: &str, cursor_offset: isize, ctes: &[CteDefinition]) -> String {
    let mut masked = statement.to_string();
    for cte in ctes {
        if cte.columns.is_empty() {
            continue;
        }
        if cursor_offset > cte.body_start as isize && cursor_offset <= cte.body_end as isize {
            continue;
        }
        let length = cte.body_end.saturating_sub(cte.body_start + 1);
        if length == 0 {
            continue;
        }
        // The body is replaced by as many spaces as it has UTF-16 units; keep byte offsets by
        // replacing per byte (only the outer query's offsets are read afterwards).
        masked = format!("{}{}{}", &masked[..cte.body_start + 1], " ".repeat(length), &masked[cte.body_end..]);
    }
    masked
}

fn extract_subquery_references(sql: &str) -> Vec<ReferencedTable> {
    const BLACKLIST: &[&str] = &[
        "where",
        "group",
        "order",
        "having",
        "limit",
        "offset",
        "union",
        "intersect",
        "except",
        "and",
        "or",
        "not",
        "is",
        "like",
        "in",
        "between",
        "exists",
        "select",
        "on",
        "set",
        "left",
        "right",
        "inner",
        "outer",
        "cross",
        "full",
        "natural",
        "join",
    ];
    let mut refs = Vec::new();
    for found in js_regex!(r"(?i)\b(?:from|join)\s*\(").find_iter(sql) {
        let open = found.end() - 1;
        let Some(close) = find_matching_paren(sql, open) else { continue };
        let mut pos = skip_spaces(sql, close + 1);
        let window_end = floor_boundary(sql, pos + 4);
        if js_regex!(r"(?i)\bas\b").is_match(&sql[pos..window_end]) {
            pos = skip_spaces(sql, floor_boundary(sql, pos + 2));
        }
        let Some(alias) = capture1(js_regex!(r"^([A-Za-z_][\w$]*)"), &sql[pos..]) else { continue };
        if BLACKLIST.contains(&alias.to_lowercase().as_str()) {
            continue;
        }
        let columns = extract_select_column_names(&sql[open + 1..close]);
        refs.push(ReferencedTable {
            name: alias.clone(),
            alias: Some(alias),
            columns: Some(columns),
            ..Default::default()
        });
    }
    refs
}

/// `splitTopLevel`.
pub(crate) fn split_top_level(text: &str, separator: u8) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let (mut single, mut double) = (false, false);
    for (i, &ch) in bytes.iter().enumerate() {
        if ch == b'\'' && !double {
            single = !single;
            continue;
        }
        if ch == b'"' && !single {
            double = !double;
            continue;
        }
        if single || double {
            continue;
        }
        if ch == b'(' {
            depth += 1;
        } else if ch == b')' {
            depth = depth.saturating_sub(1);
        } else if ch == separator && depth == 0 {
            parts.push(text[start..i].to_string());
            start = i + 1;
        }
    }
    parts.push(text[start..].to_string());
    parts
}

fn is_followed_by_join(before_token: &str) -> bool {
    let words = js_split_whitespace(trim_end(before_token));
    let second = words.len().checked_sub(2).map(|i| words[i].to_lowercase());
    second.is_some_and(|w| w == "join" || JOIN_MODIFIERS.contains(&w.as_str()))
}

fn is_in_table_list_context(before_token: &str, database_type: Option<&str>) -> bool {
    if is_in_order_or_group_by_context(before_token) {
        return false;
    }
    let masked = mask_literals_and_comments(before_token, database_type);
    let cleaned = active_query_block_sql(trim_end(&masked));
    if !js_regex!(r",\s*$").is_match(cleaned) {
        return false;
    }
    let intro =
        ["from", "join", "update", "into"].iter().filter_map(|k| last_top_level_keyword_index(cleaned, k)).max();
    let Some(intro) = intro else { return false };
    let boundary = ["where", "set", "group", "order", "having", "limit", "offset", "union", "intersect", "except"]
        .iter()
        .filter_map(|k| last_top_level_keyword_index(cleaned, k))
        .max();
    boundary.is_none_or(|boundary| boundary < intro)
}

fn active_query_block_sql(sql: &str) -> &str {
    let lower = sql.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut depth = 0usize;
    let mut selects: HashMap<usize, usize> = HashMap::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {
                if lower[index..].starts_with("select")
                    && !(index > 0 && is_identifier_part(bytes[index - 1]))
                    && !bytes.get(index + 6).is_some_and(|b| is_identifier_part(*b))
                {
                    selects.insert(depth, index);
                    index += 6;
                    continue;
                }
            }
        }
        index += 1;
    }
    let active = selects.keys().filter(|&&d| d <= depth).max().copied();
    match active.and_then(|d| selects.get(&d)) {
        Some(&start) => &sql[start..],
        None => sql,
    }
}

// ---------------------------------------------------------------------------------------------
// Function calls (SC:5461-5569)
// ---------------------------------------------------------------------------------------------

/// `ActiveFunctionCall`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveFunctionCall {
    pub name: String,
    pub active_group: usize,
    pub group_text: String,
}

/// `findActiveFunctionCall`.
pub fn find_active_function_call(before: &str) -> Option<ActiveFunctionCall> {
    let open = find_active_function_open_paren(before)?;
    let before_group = trim_end(&before[..open]);
    if let Some(name) = capture1(js_regex!(r"([A-Za-z_][\w$]*)$"), before_group) {
        return Some(ActiveFunctionCall { name, active_group: 0, group_text: before[open + 1..].to_string() });
    }
    if !before_group.ends_with(')') {
        return None;
    }
    let first_open = find_matching_open_paren(before_group, before_group.len() - 1)?;
    let name = capture1(js_regex!(r"([A-Za-z_][\w$]*)$"), trim_end(&before_group[..first_open]))?;
    Some(ActiveFunctionCall { name, active_group: 1, group_text: before[open + 1..].to_string() })
}

fn find_matching_open_paren(text: &str, close: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let (mut single, mut double) = (false, false);
    for index in (0..=close).rev() {
        let ch = bytes[index];
        if ch == b'\'' && !double {
            single = !single;
            continue;
        }
        if ch == b'"' && !single {
            double = !double;
            continue;
        }
        if single || double {
            continue;
        }
        if ch == b')' {
            depth += 1;
        } else if ch == b'(' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn find_active_function_open_paren(before: &str) -> Option<usize> {
    let bytes = before.as_bytes();
    let mut depth = 0usize;
    let (mut single, mut double) = (false, false);
    for i in (0..bytes.len()).rev() {
        let ch = bytes[i];
        if ch == b'\'' && !double {
            single = !single;
            continue;
        }
        if ch == b'"' && !single {
            double = !double;
            continue;
        }
        if single || double {
            continue;
        }
        if ch == b')' {
            depth += 1;
        } else if ch == b'(' {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

/// `countTopLevelCommas`.
pub fn count_top_level_commas(text: &str) -> usize {
    let mut count = 0;
    let mut depth = 0usize;
    let (mut single, mut double) = (false, false);
    for ch in text.bytes() {
        if ch == b'\'' && !double {
            single = !single;
            continue;
        }
        if ch == b'"' && !single {
            double = !double;
            continue;
        }
        if single || double {
            continue;
        }
        match ch {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => count += 1,
            _ => {}
        }
    }
    count
}

// ---------------------------------------------------------------------------------------------
// The semantic merge and the replacement range
// ---------------------------------------------------------------------------------------------

/// `replacementRangeAlignedWithPrefix`.
fn aligned_range(model: &Model, kept_prefix: &str, range: Span) -> Span {
    if kept_prefix.is_empty() || !model.cursor_intent.prefix.is_empty() {
        return range;
    }
    if range.start != range.end || range.end != model.cursor {
        return range;
    }
    Span::new(model.cursor.saturating_sub(kept_prefix.len()), model.cursor)
}

/// `sqlSemanticReferencedTables`.
fn semantic_referenced_tables(model: &Model) -> Vec<ReferencedTable> {
    model
        .row_sources
        .iter()
        .filter(|source| source.kind != RowSourceKind::Unknown)
        .map(|source| {
            let parts = source.qualified_name.as_ref().map(|name| name.parts.as_slice()).unwrap_or(&[]);
            ReferencedTable {
                name: source.name.clone(),
                name_quoted: Some(parts.last().is_some_and(|p| p.quote.is_some())),
                database: source.metadata_target.as_ref().and_then(|t| t.database.clone()),
                schema: source.qualifier_parts.last().cloned(),
                schema_quoted: (!source.qualifier_parts.is_empty())
                    .then(|| parts.len().checked_sub(2).is_some_and(|i| parts[i].quote.is_some())),
                alias: source.alias.clone(),
                alias_sql: match source.alias_span {
                    Some(span) => Some(model.sql[span.start..span.end].to_string()),
                    None => source.alias.clone(),
                },
                columns: source.columns.clone(),
                column_aliases: source.column_aliases.clone(),
            }
        })
        .collect()
}

/// `sqlCompletionContextFromSemantic(model, base)`.
pub fn context_from_semantic(model: &Model, base: Context) -> Context {
    let intent = &model.cursor_intent;
    if intent.kind == CursorKind::Suppressed {
        return base;
    }
    let range = intent.replacement_range;
    if intent.confidence == Confidence::Low {
        let replacement_range = Some(aligned_range(model, &base.prefix, range));
        return Context { replacement_range, ..base };
    }
    let table_like =
        matches!(intent.kind, CursorKind::Table | CursorKind::Schema | CursorKind::Catalog | CursorKind::DeleteTarget);
    if (base.suggest_tables || base.exclusive_table_suggestions) && !table_like {
        let replacement_range = Some(aligned_range(model, &base.prefix, range));
        return Context { replacement_range, ..base };
    }
    // sqlSemanticCompletionScope
    let scope = match intent.kind {
        CursorKind::Table | CursorKind::DeleteTarget => "table",
        CursorKind::Schema => "schema",
        CursorKind::Catalog => "catalog",
        CursorKind::Routine => "routine",
        CursorKind::Column
        | CursorKind::AliasColumn
        | CursorKind::InsertColumn
        | CursorKind::UpdateColumn
        | CursorKind::JoinCondition
        | CursorKind::Star => "columns",
        CursorKind::Suppressed => "local",
        CursorKind::Keyword => "keyword",
    };
    let context_kind = match intent.kind {
        CursorKind::Table | CursorKind::Schema | CursorKind::Catalog | CursorKind::DeleteTarget => ContextKind::Table,
        CursorKind::Routine => ContextKind::Routine,
        CursorKind::AliasColumn => ContextKind::AliasColumn,
        CursorKind::InsertColumn | CursorKind::UpdateColumn | CursorKind::Column | CursorKind::Star => {
            ContextKind::Column
        }
        CursorKind::JoinCondition => ContextKind::Join,
        CursorKind::Keyword | CursorKind::Suppressed => ContextKind::Keyword,
    };
    let base_non_ascii = base.prefix.chars().any(|c| c as u32 > 0x7f);
    let use_base_trailing =
        base_non_ascii && intent.prefix.is_empty() && range.start == range.end && base.context_kind == context_kind;
    let prefix = if use_base_trailing { base.prefix.clone() } else { intent.prefix.clone() };
    let qualifier_parts = if !intent.qualifier_parts.is_empty() {
        Some(intent.qualifier_parts.clone())
    } else if use_base_trailing {
        base.qualifier_parts.clone()
    } else {
        None
    };
    let qualifier = qualifier_parts.as_ref().map(|parts| parts.join("."));
    let referenced = semantic_referenced_tables(model);
    let mutation = model.mutation_target();
    let mutation_database = mutation.and_then(|m| m.metadata_target.as_ref()).and_then(|t| t.database.clone());
    let mutation_schema = mutation.and_then(|m| m.qualifier_parts.last().cloned());
    let suggest_tables = matches!(scope, "table" | "schema" | "catalog");
    let suggest_columns = scope == "columns";
    let suggest_routines =
        scope == "routine" || (suggest_columns && base.suggest_routines && !base.exclusive_column_suggestions);
    let projection_aliases = model.projection_alias_names();
    let is_insert = intent.kind == CursorKind::InsertColumn;
    let replacement_range = Some(aligned_range(model, &prefix, range));
    Context {
        replacement_range,
        suggest_keywords: scope == "keyword" || (!suggest_tables && !suggest_columns && !suggest_routines),
        suggest_join_conditions: intent.kind == CursorKind::JoinCondition,
        exclusive_table_suggestions: suggest_tables,
        exclusive_column_suggestions: matches!(
            intent.kind,
            CursorKind::AliasColumn | CursorKind::InsertColumn | CursorKind::UpdateColumn
        ),
        exclusive_routine_suggestions: scope == "routine",
        prioritize_select_aliases: base.prioritize_select_aliases || !projection_aliases.is_empty(),
        select_aliases: if projection_aliases.is_empty() { base.select_aliases.clone() } else { projection_aliases },
        referenced_tables: if referenced.is_empty() { base.referenced_tables.clone() } else { referenced },
        insert_table: if is_insert { mutation.map(|m| m.name.clone()) } else { base.insert_table.clone() },
        insert_database: if is_insert { mutation_database } else { base.insert_database.clone() },
        insert_schema: if is_insert { mutation_schema.clone() } else { base.insert_schema.clone() },
        update_target: match (intent.kind, mutation) {
            (CursorKind::UpdateColumn, Some(m)) => {
                Some(Target { table: m.name.clone(), schema: mutation_schema.clone() })
            }
            _ => base.update_target.clone(),
        },
        delete_target: match (intent.kind, mutation) {
            (CursorKind::DeleteTarget, Some(m)) => {
                Some(Target { table: m.name.clone(), schema: mutation_schema.clone() })
            }
            _ => base.delete_target.clone(),
        },
        on_star: intent.kind == CursorKind::Star || base.on_star,
        context_kind,
        prefix,
        qualifier,
        qualifier_parts,
        suggest_tables,
        suggest_columns,
        suggest_routines,
        ..base
    }
}

fn closing_quote_for(ch: u8) -> Option<char> {
    match ch {
        b'"' => Some('"'),
        b'\'' => Some('\''),
        b'`' => Some('`'),
        b'[' => Some(']'),
        _ => None,
    }
}

/// `prepareSqlCompletionReplacement`: the replacement start, and column items wrapped in the
/// quote the user opened.
pub fn prepare_replacement(
    sql: &str,
    cursor: usize,
    context: &Context,
    items: Vec<CompletionItem>,
) -> (usize, Vec<CompletionItem>) {
    let from = match context.replacement_range {
        Some(range) if range.start <= cursor && range.end == cursor => range.start,
        _ => cursor.saturating_sub(context.prefix.len()),
    };
    let from = floor_boundary(sql, from);
    let closing = if from < cursor { closing_quote_for(byte_at(sql, from)) } else { None };
    let Some(closing) = closing else { return (from, items) };
    let open = &sql[from..from + 1];
    let replace = (char_at(sql, cursor) == Some(closing)).then_some(closing);
    let items = items
        .into_iter()
        .map(|item| {
            let mut prepared = item;
            if prepared.kind == super::ItemKind::Column {
                let apply = prepared.apply.clone().unwrap_or_else(|| prepared.label.clone());
                let wrapped = apply.starts_with(open) && apply.ends_with(closing);
                if !wrapped && (context.qualifier.is_some() || !apply.contains('.')) {
                    let doubled = format!("{closing}{closing}");
                    prepared.apply = Some(format!("{open}{}{closing}", apply.replace(closing, &doubled)));
                }
                let filter = prepared.filter_text.clone().unwrap_or_else(|| prepared.label.clone());
                prepared.filter_text = Some(format!("{open}{filter}"));
            }
            if replace.is_some() && prepared.replace_closing_quote.is_none() {
                prepared.replace_closing_quote = replace;
            }
            prepared
        })
        .collect();
    (from, items)
}
