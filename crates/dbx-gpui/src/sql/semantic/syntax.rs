//! Dialect syntax checks and execution-error locations:
//! - [`analyze_mysql_routine_syntax`]: `lib/sql/mysqlRoutineSyntaxDiagnostics.ts`;
//! - [`oracle_syntax_diagnostics`]: `lib/sql/oracleSyntaxDiagnostics.ts`;
//! - [`parse_sql_error_location`], [`sql_error_decoration_range`], [`sql_error_sql_matches_editor`]:
//!   `lib/sql/sqlDiagnostics.ts`.
//!
//! Offsets are byte offsets; text-span columns count characters (Vue: UTF-16 units).

use std::ops::Range;
use std::sync::LazyLock;

use dbx_core::sql_analysis::SqlTextSpan;
use regex::Regex;

use super::diagnostics::{Diagnostic, Severity};
use super::references::{line_column_to_offset, offset_to_line_column};
use crate::query::rules::executable_statement_ranges;
use crate::sql::completion::parse_database_type;

/// `offsetToPosition`: 1-based line and 1-based column.
fn position(sql: &str, offset: usize) -> (usize, usize) {
    let (line, column) = offset_to_line_column(sql, offset);
    (line, column + 1)
}

fn is_js_space(c: char) -> bool {
    crate::sql::tokens::is_js_space(c)
}

fn char_at(sql: &str, index: usize) -> Option<char> {
    sql.get(index..).and_then(|rest| rest.chars().next())
}

/// The byte just past the character at `index`.
fn next_char(sql: &str, index: usize) -> usize {
    index + char_at(sql, index).map_or(1, char::len_utf8)
}

fn skip_line(sql: &str, from: usize) -> usize {
    sql.get(from..).and_then(|rest| rest.find('\n')).map_or(sql.len(), |at| from + at + 1)
}

// ---------------------------------------------------------------------------------------------
// MySQL routines
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoutineKind {
    Word,
    LeftParen,
    RightParen,
    Comma,
    Semicolon,
    Other,
}

#[derive(Debug, Clone)]
struct RoutineToken {
    kind: RoutineKind,
    value: String,
    from: usize,
    to: usize,
}

struct RoutineDeclaration {
    procedure: bool,
    create_token_index: usize,
    token_index: usize,
}

const NON_ROUTINE_CREATE_TYPES: &[&str] = &[
    "DATABASE",
    "INDEX",
    "LOGFILE",
    "ROLE",
    "SCHEMA",
    "SERVER",
    "SPATIAL",
    "TABLE",
    "TEMPORARY",
    "UNIQUE",
    "USER",
    "VIEW",
];

/// `MysqlRoutineSyntaxAnalysis` (`hasRoutine` is `!routine_ranges.is_empty()`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MysqlRoutineAnalysis {
    pub diagnostics: Vec<Diagnostic>,
    pub routine_ranges: Vec<Range<usize>>,
}

impl MysqlRoutineAnalysis {
    pub fn has_routine(&self) -> bool {
        !self.routine_ranges.is_empty()
    }
}

/// `supportsMysqlRoutineSyntaxDiagnostics(driverProfile)`.
pub fn supports_mysql_routine_syntax_diagnostics(driver_profile: Option<&str>) -> bool {
    let profile = driver_profile.map(|profile| profile.trim().to_lowercase());
    match profile.as_deref() {
        None | Some("") | Some("mysql") | Some("custom_mysql") => true,
        Some(_) => false,
    }
}

/// `analyzeMysqlRoutineSyntax(sql)`.
pub fn analyze_mysql_routine_syntax(sql: &str) -> MysqlRoutineAnalysis {
    let mut analysis = MysqlRoutineAnalysis::default();
    for statement in executable_statement_ranges(sql, parse_database_type("mysql")) {
        let tokens = tokenize_mysql_routine_sql(&statement.sql, statement.from);
        let declarations = find_routine_declarations(&tokens);
        for (index, declaration) in declarations.iter().enumerate() {
            let next_declaration = declarations.get(index + 1).map_or(tokens.len(), |next| next.create_token_index);
            let Some(parameter_start) =
                (declaration.token_index + 1..next_declaration).find(|&i| tokens[i].kind == RoutineKind::LeftParen)
            else {
                continue;
            };
            let Some(parameter_end) = matching_right_paren(&tokens, parameter_start, next_declaration) else {
                continue;
            };
            analysis.routine_ranges.push(tokens[declaration.create_token_index].from..statement.to);
            if let Some(previous) = parameter_end.checked_sub(1).map(|i| &tokens[i]) {
                if previous.kind == RoutineKind::Comma {
                    analysis.diagnostics.push(diagnostic_at_offset(
                        sql,
                        previous.from,
                        previous.to,
                        "Trailing comma is not allowed in a MySQL routine parameter list",
                    ));
                }
            }
            for i in parameter_end + 1..next_declaration {
                let token = &tokens[i];
                if token.kind != RoutineKind::Word || token.value != "RETURN" {
                    continue;
                }
                if declaration.procedure {
                    analysis.diagnostics.push(diagnostic_at_offset(
                        sql,
                        token.from,
                        token.to,
                        "RETURN is not valid in a MySQL procedure; use LEAVE with a block label",
                    ));
                    continue;
                }
                if tokens.get(i + 1).is_none_or(|next| next.kind == RoutineKind::Semicolon) {
                    analysis.diagnostics.push(diagnostic_at_offset(
                        sql,
                        token.from,
                        token.to,
                        "RETURN in a MySQL function requires an expression",
                    ));
                }
            }
        }
    }
    analysis
}

fn find_routine_declarations(tokens: &[RoutineToken]) -> Vec<RoutineDeclaration> {
    let mut declarations = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != RoutineKind::Word || token.value != "CREATE" {
            continue;
        }
        for lookahead in index + 1..tokens.len().min(index + 24) {
            let token = &tokens[lookahead];
            if token.kind == RoutineKind::Semicolon || (token.kind == RoutineKind::Word && token.value == "CREATE") {
                break;
            }
            if token.kind != RoutineKind::Word {
                continue;
            }
            if token.value == "PROCEDURE" || token.value == "FUNCTION" {
                declarations.push(RoutineDeclaration {
                    procedure: token.value == "PROCEDURE",
                    create_token_index: index,
                    token_index: lookahead,
                });
                break;
            }
            if NON_ROUTINE_CREATE_TYPES.contains(&token.value.as_str()) {
                break;
            }
        }
    }
    declarations
}

fn matching_right_paren(tokens: &[RoutineToken], start: usize, to: usize) -> Option<usize> {
    let mut depth = 0i64;
    for (index, token) in tokens.iter().enumerate().take(to).skip(start) {
        if token.kind == RoutineKind::LeftParen {
            depth += 1;
        }
        if token.kind != RoutineKind::RightParen {
            continue;
        }
        depth -= 1;
        if depth == 0 {
            return Some(index);
        }
    }
    None
}

/// `diagnosticAtOffset`: the end column is the last character's (inclusive).
fn diagnostic_at_offset(sql: &str, from: usize, to: usize, message: &str) -> Diagnostic {
    let (start_line, start_column) = position(sql, from);
    let (end_line, end_column) = position(sql, to.max(next_char(sql, from)));
    Diagnostic {
        span: SqlTextSpan {
            start_line,
            start_column,
            end_line,
            end_column: end_column.saturating_sub(1).max(start_column),
        },
        message: message.to_string(),
        severity: Severity::Error,
    }
}

fn tokenize_mysql_routine_sql(sql: &str, base: usize) -> Vec<RoutineToken> {
    let mut tokens = Vec::new();
    let bytes = sql.as_bytes();
    let mut index = 0;
    while index < sql.len() {
        let Some(c) = char_at(sql, index) else { break };
        let next = bytes.get(index + 1).copied();
        if c == '-' && next == Some(b'-') && char_at(sql, index + 2).is_some_and(is_js_space) {
            index = skip_line(sql, index + 2);
            continue;
        }
        if c == '#' {
            index = skip_line(sql, index + 1);
            continue;
        }
        if c == '/' && next == Some(b'*') {
            index = sql[index + 2..].find("*/").map_or(sql.len(), |at| index + 2 + at + 2);
            continue;
        }
        if c == '\'' || c == '"' || c == '`' {
            let end = skip_quoted_with_backslash(sql, index, c);
            tokens.push(RoutineToken {
                kind: RoutineKind::Other,
                value: sql[index..end].to_string(),
                from: base + index,
                to: base + end,
            });
            index = end;
            continue;
        }
        let kind = match c {
            '(' => Some(RoutineKind::LeftParen),
            ')' => Some(RoutineKind::RightParen),
            ',' => Some(RoutineKind::Comma),
            ';' => Some(RoutineKind::Semicolon),
            _ => None,
        };
        if let Some(kind) = kind {
            tokens.push(RoutineToken { kind, value: c.to_string(), from: base + index, to: base + index + 1 });
            index += 1;
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let end = sql[index..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .map_or(sql.len(), |at| index + at);
            tokens.push(RoutineToken {
                kind: RoutineKind::Word,
                value: sql[index..end].to_ascii_uppercase(),
                from: base + index,
                to: base + end,
            });
            index = end;
            continue;
        }
        let end = next_char(sql, index);
        if !is_js_space(c) {
            tokens.push(RoutineToken {
                kind: RoutineKind::Other,
                value: c.to_string(),
                from: base + index,
                to: base + end,
            });
        }
        index = end;
    }
    tokens
}

/// `skipQuoted` of the routine scanner: a backslash escapes the next character, a doubled quote
/// is one quote.
fn skip_quoted_with_backslash(sql: &str, start: usize, quote: char) -> usize {
    let mut index = start + 1;
    while index < sql.len() {
        let Some(c) = char_at(sql, index) else { break };
        if c == '\\' && next_char(sql, index) < sql.len() {
            index = next_char(sql, next_char(sql, index));
            continue;
        }
        if c == quote && char_at(sql, index + 1) == Some(quote) {
            index += 2;
            continue;
        }
        if c == quote {
            return index + 1;
        }
        index = next_char(sql, index);
    }
    sql.len()
}

// ---------------------------------------------------------------------------------------------
// Oracle DEFAULT / NOT NULL order
// ---------------------------------------------------------------------------------------------

const ORACLE_SYNTAX_DATABASE_TYPES: &[&str] = &["oracle", "oceanbase-oracle"];
const TABLE_CONSTRAINT_STARTERS: &[&str] = &[
    "CONSTRAINT",
    "PRIMARY",
    "UNIQUE",
    "FOREIGN",
    "CHECK",
    "EXCLUDE",
    "SUPPLEMENTAL",
    "PERIOD",
    "PARTITION",
    "SUBPARTITION",
];
const NON_TABLE_CREATE_OBJECTS: &[&str] =
    &["AS", "SELECT", "WITH", "VIEW", "INDEX", "SEQUENCE", "TRIGGER", "PROCEDURE", "FUNCTION", "PACKAGE"];
const ALTER_TABLE_NON_ADD_ACTIONS: &[&str] = &["MODIFY", "DROP", "RENAME", "ENABLE", "DISABLE"];
const ORACLE_DEFAULT_MESSAGE: &str = "Oracle DEFAULT clause must appear before NOT NULL";

#[derive(Debug, Clone)]
struct OracleToken {
    word: bool,
    value: String,
    from: usize,
    to: usize,
}

impl OracleToken {
    fn is_word(&self, value: &str) -> bool {
        self.word && self.value == value
    }

    fn is_symbol(&self, value: &str) -> bool {
        !self.word && self.value == value
    }
}

/// `supportsOracleSyntaxDiagnostics(databaseType)`.
pub fn supports_oracle_syntax_diagnostics(database_type: Option<&str>) -> bool {
    database_type.is_some_and(|db| ORACLE_SYNTAX_DATABASE_TYPES.contains(&db))
}

/// `buildOracleSyntaxDiagnostics(source, databaseType)`: a `DEFAULT` after `NOT NULL` in a column
/// definition of `CREATE TABLE` / `ALTER TABLE ... ADD`.
pub fn oracle_syntax_diagnostics(source: &str, database_type: Option<&str>) -> Vec<Diagnostic> {
    if !supports_oracle_syntax_diagnostics(database_type) {
        return Vec::new();
    }
    let mut diagnostics = Vec::new();
    for statement in executable_statement_ranges(source, database_type.and_then(parse_database_type)) {
        let tokens = tokenize_oracle_syntax(&statement.sql, statement.from);
        let Some(range) = column_definition_range(&tokens) else { continue };
        for definition in split_column_definitions(&tokens, range) {
            if is_table_constraint(definition) {
                continue;
            }
            if let Some(token) = default_after_not_null(definition) {
                let (start_line, start_column) = position(source, token.from);
                let (end_line, end_column) = position(source, token.to);
                diagnostics.push(Diagnostic {
                    span: SqlTextSpan {
                        start_line,
                        start_column,
                        end_line,
                        end_column: end_column.saturating_sub(1).max(start_column),
                    },
                    message: ORACLE_DEFAULT_MESSAGE.to_string(),
                    severity: Severity::Error,
                });
            }
        }
    }
    diagnostics
}

fn column_definition_range(tokens: &[OracleToken]) -> Option<Range<usize>> {
    let first = tokens.first().filter(|token| token.word)?;
    if first.value == "CREATE" {
        let table = create_table_token_index(tokens)?;
        let open = first_column_list_opening_paren(tokens, table + 1)?;
        return Some(token_range_inside_parentheses(tokens, open));
    }
    if first.value != "ALTER" {
        return None;
    }
    let add = alter_table_add_token_index(tokens)?;
    let mut start = add + 1;
    if tokens.get(start).is_some_and(|token| token.is_word("COLUMN")) {
        start += 1;
    }
    if tokens.get(start).is_some_and(|token| token.is_symbol("(")) {
        return Some(token_range_inside_parentheses(tokens, start));
    }
    (start < tokens.len()).then_some(start..tokens.len())
}

fn create_table_token_index(tokens: &[OracleToken]) -> Option<usize> {
    for (index, token) in tokens.iter().enumerate().skip(1) {
        if token.is_symbol("(") {
            return None;
        }
        if !token.word {
            continue;
        }
        if token.value == "TABLE" {
            return Some(index);
        }
        if NON_TABLE_CREATE_OBJECTS.contains(&token.value.as_str()) {
            return None;
        }
    }
    None
}

fn first_column_list_opening_paren(tokens: &[OracleToken], from: usize) -> Option<usize> {
    for (index, token) in tokens.iter().enumerate().skip(from) {
        if token.is_symbol("(") {
            return Some(index);
        }
        if token.word && NON_TABLE_CREATE_OBJECTS.contains(&token.value.as_str()) {
            return None;
        }
    }
    None
}

fn alter_table_add_token_index(tokens: &[OracleToken]) -> Option<usize> {
    let mut table_seen = false;
    for (index, token) in tokens.iter().enumerate().skip(1) {
        if !token.word {
            continue;
        }
        if !table_seen {
            table_seen = token.value == "TABLE";
            continue;
        }
        if token.value == "ADD" {
            return Some(index);
        }
        if ALTER_TABLE_NON_ADD_ACTIONS.contains(&token.value.as_str()) {
            return None;
        }
    }
    None
}

fn token_range_inside_parentheses(tokens: &[OracleToken], open: usize) -> Range<usize> {
    let mut depth = 0i64;
    let mut close = None;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.word {
            continue;
        }
        if token.value == "(" {
            depth += 1;
        } else if token.value == ")" {
            depth -= 1;
            if depth == 0 {
                close = Some(index);
                break;
            }
        }
    }
    open + 1..close.unwrap_or(tokens.len())
}

fn split_column_definitions(tokens: &[OracleToken], range: Range<usize>) -> Vec<&[OracleToken]> {
    let mut definitions = Vec::new();
    let mut start = range.start;
    let mut depth = 0i64;
    for index in range.clone() {
        let token = &tokens[index];
        if token.is_symbol("(") {
            depth += 1;
        } else if token.is_symbol(")") {
            depth = (depth - 1).max(0);
        } else if token.is_symbol(",") && depth == 0 {
            if start < index {
                definitions.push(&tokens[start..index]);
            }
            start = index + 1;
        }
    }
    if start < range.end {
        definitions.push(&tokens[start..range.end]);
    }
    definitions
}

fn is_table_constraint(definition: &[OracleToken]) -> bool {
    definition
        .iter()
        .find(|token| token.word)
        .is_some_and(|token| TABLE_CONSTRAINT_STARTERS.contains(&token.value.as_str()))
}

fn default_after_not_null(definition: &[OracleToken]) -> Option<&OracleToken> {
    let not_null = definition.iter().enumerate().position(|(index, token)| {
        token.is_word("NOT") && definition.get(index + 1).is_some_and(|next| next.is_word("NULL"))
    })?;
    definition[not_null + 2..].iter().find(|token| token.is_word("DEFAULT"))
}

fn tokenize_oracle_syntax(source: &str, base: usize) -> Vec<OracleToken> {
    let mut tokens = Vec::new();
    let bytes = source.as_bytes();
    let mut index = 0;
    while index < source.len() {
        let Some(c) = char_at(source, index) else { break };
        let next = bytes.get(index + 1).copied();
        // `skipIgnorableOracleSyntax`.
        if is_js_space(c) {
            index = next_char(source, index);
            continue;
        }
        if c == '-' && next == Some(b'-') {
            index = skip_line(source, index + 2);
            continue;
        }
        if c == '/' && next == Some(b'*') {
            index = skip_block_comment(source, index + 2);
            continue;
        }
        // `skipQuotedOracleSyntax`.
        if (c == 'q' || c == 'Q') && next == Some(b'\'') {
            index = skip_oracle_quoted_string(source, index);
            continue;
        }
        if c == '\'' || c == '"' || c == '`' {
            index = skip_doubled_quote(source, index, c);
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let end = source[index..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$' || c == '#'))
                .map_or(source.len(), |at| index + at);
            tokens.push(OracleToken {
                word: true,
                value: source[index..end].to_ascii_uppercase(),
                from: base + index,
                to: base + end,
            });
            index = end;
            continue;
        }
        let end = next_char(source, index);
        tokens.push(OracleToken { word: false, value: c.to_string(), from: base + index, to: base + end });
        index = end;
    }
    tokens
}

/// `skipBlockComment` (nested), from just after the opening `/*`.
fn skip_block_comment(source: &str, from: usize) -> usize {
    let mut depth = 1;
    let mut index = from;
    while index < source.len() && depth > 0 {
        if source[index..].starts_with("/*") {
            depth += 1;
            index += 1;
        } else if source[index..].starts_with("*/") {
            depth -= 1;
            index += 1;
        }
        index = next_char(source, index);
    }
    index.min(source.len())
}

fn skip_oracle_quoted_string(source: &str, start: usize) -> usize {
    let Some(opener) = char_at(source, start + 2) else { return source.len() };
    let closer = match opener {
        '[' => ']',
        '(' => ')',
        '{' => '}',
        '<' => '>',
        other => other,
    };
    let mut index = start + 2 + opener.len_utf8();
    while index < source.len() {
        if char_at(source, index) == Some(closer) && char_at(source, index + closer.len_utf8()) == Some('\'') {
            return index + closer.len_utf8() + 1;
        }
        index = next_char(source, index);
    }
    source.len()
}

/// `skipQuoted` of the Oracle scanner: a doubled quote is one quote.
fn skip_doubled_quote(source: &str, start: usize, quote: char) -> usize {
    let mut index = start + 1;
    while index < source.len() {
        let c = char_at(source, index);
        if c != Some(quote) {
            index = next_char(source, index);
            continue;
        }
        if char_at(source, index + 1) == Some(quote) {
            index += 2;
            continue;
        }
        return index + 1;
    }
    source.len()
}

// ---------------------------------------------------------------------------------------------
// Execution errors (`sqlDiagnostics.ts`)
// ---------------------------------------------------------------------------------------------

static LINE_COLUMN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bline\s+(\d+)\s*[,:\s]\s*column\s+(\d+)\b").expect("valid regex"));
static LINE_THEN_COLUMN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bline\s+(\d+)\b[\s\S]{0,80}?\bcol(?:umn)?\s+(\d+)\b").expect("valid regex"));
static LINE_HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^LINE\s+(\d+):").expect("valid regex"));
static LINE_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bline\s+(\d+)\b").expect("valid regex"));
static ORACLE_POSITION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\berror\s+occur(?:red)?\s+at\s+position\s*:\s*(\d+)\b").expect("valid regex"));
static ORACLE_INVALID_IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bORA-00904:\s*"((?:""|[^"])*)"\s*:\s*invalid identifier\b"#).expect("valid regex")
});
static ORACLE_IDENTIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""(?:""|[^"])*"|[\p{L}_][\p{L}\p{N}_$#]*"#).expect("valid regex"));
static TRAILING_SEMICOLON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r";\s*$").expect("valid regex"));
static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid regex"));
static DBX_PAGINATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s+(?:limit\s+\d+(?:\s+offset\s+\d+)?|offset\s+\d+\s+rows?(?:\s+fetch\s+(?:next|first)\s+\d+\s+rows?(?:\s+only)?)?|fetch\s+(?:first|next)\s+\d+\s+rows?\s+only)\s*;?\s*$").expect("valid regex")
});

/// `SqlErrorLocation`: zero-based line and column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqlErrorLocation {
    pub line: usize,
    pub column: usize,
}

fn to_zero_based(value: Option<&str>) -> Option<usize> {
    value?.parse::<usize>().ok().filter(|value| *value >= 1).map(|value| value - 1)
}

/// `parseSqlErrorLocation(message)`.
pub fn parse_sql_error_location(message: &str) -> Option<SqlErrorLocation> {
    if let Some(captures) = LINE_COLUMN.captures(message).or_else(|| LINE_THEN_COLUMN.captures(message)) {
        let line = to_zero_based(captures.get(1).map(|m| m.as_str()));
        let column = to_zero_based(captures.get(2).map(|m| m.as_str()));
        if let (Some(line), Some(column)) = (line, column) {
            return Some(SqlErrorLocation { line, column });
        }
    }
    let lines: Vec<&str> = message.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
    for (index, text) in lines.iter().enumerate() {
        let Some(captures) = LINE_HEADER.captures(text) else { continue };
        let caret = lines[index + 1..].iter().find(|line| line.contains('^'));
        let line = to_zero_based(captures.get(1).map(|m| m.as_str()));
        // The caret column in characters (`indexOf("^")`).
        let caret_index = caret.and_then(|line| line.find('^').map(|at| line[..at].chars().count()));
        if let (Some(line), Some(column)) = (line, caret_index) {
            return Some(SqlErrorLocation { line, column });
        }
    }
    // MySQL often reports only "at line N": the start of that line.
    let line = to_zero_based(LINE_ONLY.captures(message).and_then(|captures| captures.get(1)).map(|m| m.as_str()))?;
    Some(SqlErrorLocation { line, column: 0 })
}

/// `lineColumnToOffset(sql, location)`: a byte offset, clamped to the line's end.
pub fn sql_error_location_offset(sql: &str, location: SqlErrorLocation) -> Option<usize> {
    line_column_to_offset(sql, location.line + 1, location.column)
}

/// `sqlErrorDecorationRange(sql, message)`: the one character an execution error points at, or
/// (Oracle Agent's absolute position) the reported invalid identifier nearest to it.
pub fn sql_error_decoration_range(sql: &str, message: &str) -> Option<Range<usize>> {
    if let Some(location) = parse_sql_error_location(message) {
        let offset = sql_error_location_offset(sql, location)?;
        if offset >= sql.len() {
            return None;
        }
        return Some(offset..next_char(sql, offset));
    }
    let position = ORACLE_POSITION.captures(message)?.get(1)?.as_str().parse::<usize>().ok()?;
    // A zero-based character position.
    let (offset, _) = sql.char_indices().nth(position)?;
    oracle_invalid_identifier_range(sql, message, offset).or(Some(offset..next_char(sql, offset)))
}

fn oracle_invalid_identifier_range(sql: &str, message: &str, position: usize) -> Option<Range<usize>> {
    let reported = ORACLE_INVALID_IDENTIFIER.captures(message)?.get(1)?.as_str();
    if reported.is_empty() {
        return None;
    }
    let reported = reported.replace("\"\"", "\"");
    let mut best: Option<Range<usize>> = None;
    let mut best_distance = usize::MAX;
    for found in ORACLE_IDENTIFIER.find_iter(sql) {
        let token = found.as_str();
        let quoted = token.starts_with('"');
        let identifier = if quoted {
            token[1..token.len().saturating_sub(1).max(1)].replace("\"\"", "\"")
        } else {
            token.to_string()
        };
        let same = if quoted { identifier == reported } else { identifier.to_uppercase() == reported.to_uppercase() };
        if !same {
            continue;
        }
        let from = found.start() + usize::from(quoted);
        let to = found.end() - usize::from(quoted);
        let distance = if position < from {
            from - position
        } else if position > to {
            position - to
        } else {
            0
        };
        if distance >= best_distance {
            continue;
        }
        best_distance = distance;
        best = Some(from..to);
    }
    best
}

fn normalize_sql_for_comparison(sql: &str) -> String {
    let trimmed = TRAILING_SEMICOLON.replace(sql.trim(), "");
    WHITESPACE.replace_all(&trimmed, " ").trim().to_lowercase()
}

fn remove_dbx_pagination(sql: &str) -> String {
    DBX_PAGINATION.replace(sql, "").trim().to_string()
}

/// `sqlErrorSqlMatchesEditor(editorSql, executedSql)`: the error refers to this text, give or take
/// the pagination DBX appended.
pub fn sql_error_sql_matches_editor(editor_sql: &str, executed_sql: &str) -> bool {
    if editor_sql == executed_sql {
        return true;
    }
    if normalize_sql_for_comparison(executed_sql) == normalize_sql_for_comparison(editor_sql) {
        return true;
    }
    normalize_sql_for_comparison(&remove_dbx_pagination(executed_sql))
        == normalize_sql_for_comparison(&remove_dbx_pagination(editor_sql))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_routine_checks() {
        let analysis = analyze_mysql_routine_syntax("CREATE PROCEDURE p(a INT,)\nBEGIN\n  RETURN;\nEND");
        let messages: Vec<&str> = analysis.diagnostics.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Trailing comma is not allowed in a MySQL routine parameter list",
                "RETURN is not valid in a MySQL procedure; use LEAVE with a block label"
            ]
        );
        assert!(analysis.has_routine());
        let function = analyze_mysql_routine_syntax("CREATE FUNCTION f() RETURNS INT\nBEGIN\n  RETURN;\nEND");
        assert_eq!(function.diagnostics[0].message, "RETURN in a MySQL function requires an expression");
        assert_eq!(
            function.diagnostics[0].span,
            SqlTextSpan { start_line: 3, start_column: 3, end_line: 3, end_column: 8 }
        );
        assert!(supports_mysql_routine_syntax_diagnostics(Some(" MySQL ")));
        assert!(!supports_mysql_routine_syntax_diagnostics(Some("mariadb")));
    }

    #[test]
    fn oracle_default_after_not_null() {
        let sql = "CREATE TABLE t (\n  id NUMBER NOT NULL DEFAULT 1,\n  name VARCHAR2(20) DEFAULT 'x' NOT NULL\n)";
        let diagnostics = oracle_syntax_diagnostics(sql, Some("oracle"));
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].span, SqlTextSpan { start_line: 2, start_column: 22, end_line: 2, end_column: 28 });
        assert!(oracle_syntax_diagnostics(sql, Some("postgres")).is_empty());
    }

    #[test]
    fn execution_error_locations() {
        let sql = "SELECT a,\n  b\nFORM t";
        let location = parse_sql_error_location("Syntax error at line 3, column 1").expect("location");
        assert_eq!(location, SqlErrorLocation { line: 2, column: 0 });
        assert_eq!(sql_error_decoration_range(sql, "Syntax error at line 3, column 1"), Some(14..15));
        assert_eq!(
            parse_sql_error_location("ERROR: syntax error\nLINE 2: FORM t\n        ^"),
            Some(SqlErrorLocation { line: 1, column: 8 })
        );
        assert!(sql_error_sql_matches_editor("SELECT * FROM t", "select *  from t LIMIT 100"));
        assert!(!sql_error_sql_matches_editor("SELECT 1", "SELECT 2"));
    }
}
