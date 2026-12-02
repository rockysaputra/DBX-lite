//! SQL semantic diagnostics: a port of `lib/sql/semantic/diagnostics.ts` and of QueryEditor's
//! `refreshSemanticDiagnostics` (`QueryEditor.vue:3433-3565`) as one pure, synchronous pass
//! ([`compute`]) that the editor runs off the foreground thread (Ruling R4).
//!
//! - The statements in the viewport (`sqlSemanticDiagnosticRangesForViewport`, SQL Server by `GO`
//!   batch) are analysed by dbx-core's sqlparser reference analysis (`api.analyzeSqlReferences`),
//!   merged with the semantic model, and checked against the editor's completion metadata
//!   ([`SchemaSnapshot`]): "Unknown table" / "Unknown column".
//! - A parser error with a `Line: n, Column: m` location becomes an error at that token.
//! - Oracle `DEFAULT` after `NOT NULL` and MySQL routine checks ([`super::syntax`]) are added for
//!   the statements in view.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use dbx_core::sql_analysis::{SqlColumnReference, SqlReferenceScope, SqlTextSpan};
use regex::Regex;

use super::model::{build_model, RowSourceKind};
use super::references::{line_column_to_offset, merge_reference_analysis, ReferenceAnalysis, TableReference};
use super::syntax::{
    analyze_mysql_routine_syntax, oracle_syntax_diagnostics, supports_mysql_routine_syntax_diagnostics,
};
use crate::query::rules::{executable_statement_ranges, Doc};
use crate::sql::completion::{context, keywords, parse_database_type, Column, OrderedMap, SchemaSnapshot, Table};

/// `SqlSemanticDiagnostic["severity"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// `SqlSemanticDiagnostic`: a span in the SQL it was computed for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub span: SqlTextSpan,
    pub message: String,
    pub severity: Severity,
}

/// A diagnostic placed in the document (`sqlSemanticDecorationRanges`): byte offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentDiagnostic {
    pub range: Range<usize>,
    pub message: String,
    pub severity: Severity,
}

/// `sqlSemanticDiagnosticsMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticsMode {
    Auto,
    Enabled,
    Disabled,
}

impl DiagnosticsMode {
    pub fn from_setting(value: &str) -> Self {
        match value {
            "enabled" => DiagnosticsMode::Enabled,
            "disabled" => DiagnosticsMode::Disabled,
            _ => DiagnosticsMode::Auto,
        }
    }

    /// `sqlSemanticDiagnosticsEnabledForMode`: `auto` is `SQL_SEMANTIC_DIAGNOSTICS_AUTO_ENABLED` (false).
    pub fn enabled(self) -> bool {
        self == DiagnosticsMode::Enabled
    }
}

const NON_SQL_DATABASES: &[&str] =
    &["mongodb", "elasticsearch", "easysearch", "meilisearch", "qdrant", "milvus", "weaviate", "chromadb", "redis"];

// ---------------------------------------------------------------------------------------------
// Text spans
// ---------------------------------------------------------------------------------------------

/// `sqlTextSpanToRange` (QE:3232): 1-based start, inclusive 1-based end column. `None` when empty or
/// outside the text.
pub fn text_span_to_range(sql: &str, span: &SqlTextSpan) -> Option<Range<usize>> {
    if span.start_line == 0 || span.start_column == 0 {
        return None;
    }
    let from = line_column_to_offset(sql, span.start_line, span.start_column - 1)?;
    let to = line_column_to_offset(sql, span.end_line.max(span.start_line), span.end_column.max(span.start_column))?;
    (to > from).then_some(from..to)
}

/// `trimSqlTextSpanWhitespace`.
fn trim_text_span_whitespace(sql: Option<&str>, span: SqlTextSpan) -> SqlTextSpan {
    let Some(sql) = sql else { return span };
    let Some(range) = text_span_to_range(sql, &span) else { return span };
    let text = &sql[range.clone()];
    let from = range.start + (text.len() - text.trim_start().len());
    let to = range.end - (text.len() - text.trim_end().len());
    if from == range.start && to == range.end {
        return span;
    }
    let (start_line, start_column) = super::references::offset_to_line_column(sql, from);
    let (end_line, end_column) = super::references::offset_to_line_column(sql, to);
    SqlTextSpan { start_line, start_column: start_column + 1, end_line, end_column: end_column.max(start_column + 1) }
}

// ---------------------------------------------------------------------------------------------
// Statement ranges
// ---------------------------------------------------------------------------------------------

fn ranges_intersect(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.start < right.end && right.start < left.end
}

fn is_oracle_plsql_statement(sql: &str, database_type: Option<&str>) -> bool {
    crate::query::ranges::is_oracle_plsql_statement(Doc::new(sql).units(), database_type)
}

/// `sqlSemanticDiagnosticRangesForViewport(sql, visibleRanges, databaseType)`: the executable
/// statements (SQL Server: per `GO` batch, routine definitions skipped) that intersect a visible
/// range, PL/SQL blocks excluded.
pub fn diagnostic_ranges_for_viewport(
    sql: &str,
    visible: &[Range<usize>],
    database_type: Option<&str>,
) -> Vec<Range<usize>> {
    let statements: Vec<Range<usize>> = if database_type == Some("sqlserver") {
        sqlserver_semantic_diagnostic_ranges(sql)
    } else {
        executable_statement_ranges(sql, database_type.and_then(parse_database_type))
            .into_iter()
            .map(|statement| statement.from..statement.to)
            .collect()
    };
    if statements.is_empty() || visible.is_empty() {
        return Vec::new();
    }
    let mut selected: Vec<Range<usize>> = Vec::new();
    for statement in statements {
        if is_oracle_plsql_statement(&sql[statement.clone()], database_type) {
            continue;
        }
        if !visible.iter().any(|range| ranges_intersect(&statement, range)) {
            continue;
        }
        if selected.contains(&statement) {
            continue;
        }
        selected.push(statement);
    }
    selected
}

fn sqlserver_semantic_diagnostic_ranges(sql: &str) -> Vec<Range<usize>> {
    let sqlserver = parse_database_type("sqlserver");
    let mut ranges = Vec::new();
    for batch in sqlserver_batch_ranges(sql) {
        let batch_sql = &sql[batch.clone()];
        if is_sqlserver_routine_definition_batch(batch_sql) {
            continue;
        }
        let statements: Vec<Range<usize>> = executable_statement_ranges(batch_sql, sqlserver)
            .into_iter()
            .map(|statement| batch.start + statement.from..batch.start + statement.to)
            .collect();
        let needs_batch = statements.len() > 1
            && statements.iter().any(|statement| sqlserver_statement_needs_batch_context(&sql[statement.clone()]));
        if needs_batch {
            ranges.push(statements[0].start..statements[statements.len() - 1].end);
        } else {
            ranges.extend(statements);
        }
    }
    ranges
}

fn is_sqlserver_routine_definition_batch(sql: &str) -> bool {
    let keywords = leading_unquoted_sql_keywords(sql, 4);
    let word = |index: usize| keywords.get(index).map(String::as_str);
    let routine = |value: Option<&str>| matches!(value, Some("PROC" | "PROCEDURE" | "FUNCTION"));
    (word(0) == Some("ALTER") && routine(word(1)))
        || (word(0) == Some("CREATE") && routine(word(1)))
        || (word(0) == Some("CREATE") && word(1) == Some("OR") && word(2) == Some("ALTER") && routine(word(3)))
}

fn leading_unquoted_sql_keywords(sql: &str, limit: usize) -> Vec<String> {
    let mut keywords = Vec::new();
    let mut index = 0;
    while index < sql.len() && keywords.len() < limit {
        let rest = &sql[index..];
        let Some(c) = rest.chars().next() else { break };
        if crate::sql::tokens::is_js_space(c) {
            index += c.len_utf8();
            continue;
        }
        if rest.starts_with("--") {
            let carriage = rest[2..].find('\r').map(|at| at + 2);
            let line_feed = rest[2..].find('\n').map(|at| at + 2);
            let newline = match (carriage, line_feed) {
                (None, line_feed) => line_feed,
                (carriage, None) => carriage,
                (Some(carriage), Some(line_feed)) => Some(carriage.min(line_feed)),
            };
            match newline {
                None => index = sql.len(),
                Some(newline) => {
                    index += newline + 1;
                    if rest.as_bytes()[newline] == b'\r' && rest.as_bytes().get(newline + 1) == Some(&b'\n') {
                        index += 1;
                    }
                }
            }
            continue;
        }
        if rest.starts_with("/*") {
            let mut depth = 1;
            index += 2;
            while index < sql.len() && depth > 0 {
                if sql[index..].starts_with("/*") {
                    depth += 1;
                    index += 2;
                } else if sql[index..].starts_with("*/") {
                    depth -= 1;
                    index += 2;
                } else {
                    index += sql[index..].chars().next().map_or(1, char::len_utf8);
                }
            }
            if depth > 0 {
                break;
            }
            continue;
        }
        let word_len = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
        if word_len == 0 {
            break;
        }
        keywords.push(rest[..word_len].to_ascii_uppercase());
        index += word_len;
    }
    keywords
}

fn sqlserver_batch_ranges(sql: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut from = 0;
    for separator in sqlserver_go_separator_ranges(sql) {
        if separator.start > from {
            ranges.push(from..separator.start);
        }
        from = separator.end;
    }
    if from < sql.len() {
        ranges.push(from..sql.len());
    }
    ranges
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchQuote {
    None,
    Single,
    Double,
    Bracket,
}

struct BatchScanState {
    block_comment_depth: usize,
    quote: BatchQuote,
}

fn sqlserver_go_separator_ranges(sql: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut state = BatchScanState { block_comment_depth: 0, quote: BatchQuote::None };
    let mut line_start = 0;
    while line_start <= sql.len() {
        let newline = sql[line_start..].find('\n').map(|at| line_start + at);
        let line_end = newline.unwrap_or(sql.len());
        let line = &sql[line_start..line_end];
        if state.block_comment_depth == 0 && state.quote == BatchQuote::None && is_sqlserver_go_separator_line(line) {
            ranges.push(line_start..newline.map_or(line_end, |newline| newline + 1));
        } else {
            update_batch_scan_state(line, &mut state);
        }
        let Some(newline) = newline else { break };
        line_start = newline + 1;
    }
    ranges
}

fn is_ws(c: Option<char>) -> bool {
    c.is_some_and(crate::sql::tokens::is_js_space)
}

fn is_sqlserver_go_separator_line(line: &str) -> bool {
    let at = |index: usize| line.get(index..).and_then(|rest| rest.chars().next());
    let step = |index: usize| index + at(index).map_or(1, char::len_utf8);
    let mut index = 0;
    while index < line.len() && is_ws(at(index)) {
        index = step(index);
    }
    if !line.get(index..index + 2).is_some_and(|word| word.eq_ignore_ascii_case("GO")) {
        return false;
    }
    index += 2;
    if index < line.len() && !is_ws(at(index)) && !line[index..].starts_with("--") && !line[index..].starts_with("/*") {
        return false;
    }
    let mut saw_whitespace = false;
    while index < line.len() && is_ws(at(index)) {
        saw_whitespace = true;
        index = step(index);
    }
    if saw_whitespace && at(index).is_some_and(|c| c.is_ascii_digit()) {
        while index < line.len() && at(index).is_some_and(|c| c.is_ascii_digit()) {
            index += 1;
        }
    }
    while index < line.len() {
        while index < line.len() && is_ws(at(index)) {
            index = step(index);
        }
        if index >= line.len() || line[index..].starts_with("--") {
            return true;
        }
        if !line[index..].starts_with("/*") {
            return false;
        }
        let mut depth = 1;
        index += 2;
        while index < line.len() && depth > 0 {
            if line[index..].starts_with("/*") {
                depth += 1;
                index += 2;
            } else if line[index..].starts_with("*/") {
                depth -= 1;
                index += 2;
            } else {
                index = step(index);
            }
        }
        if depth > 0 {
            return false;
        }
    }
    true
}

fn update_batch_scan_state(line: &str, state: &mut BatchScanState) {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < line.len() {
        if state.block_comment_depth > 0 {
            if line[index..].starts_with("/*") {
                state.block_comment_depth += 1;
                index += 2;
            } else if line[index..].starts_with("*/") {
                state.block_comment_depth -= 1;
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if state.quote != BatchQuote::None {
            let quote = match state.quote {
                BatchQuote::Single => b'\'',
                BatchQuote::Double => b'"',
                _ => b']',
            };
            if bytes[index] != quote {
                index += 1;
            } else if bytes.get(index + 1) == Some(&quote) {
                index += 2;
            } else {
                state.quote = BatchQuote::None;
                index += 1;
            }
            continue;
        }
        if line[index..].starts_with("--") {
            break;
        }
        if line[index..].starts_with("/*") {
            state.block_comment_depth = 1;
            index += 2;
            continue;
        }
        state.quote = match bytes[index] {
            b'\'' => BatchQuote::Single,
            b'"' => BatchQuote::Double,
            b'[' => BatchQuote::Bracket,
            _ => BatchQuote::None,
        };
        index += 1;
    }
}

static SQLSERVER_BATCH_CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:WHILE|BEGIN|END|IF|ELSE|TRY|CATCH)\b").expect("valid regex"));
static SQLSERVER_CURSOR_DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)^\s*DECLARE\s+(?:\[[^\]]+\]|"[^"]+"|[A-Z_@#][\w@$#]*)\s+CURSOR\b"#).expect("valid regex")
});

fn sqlserver_statement_needs_batch_context(sql: &str) -> bool {
    SQLSERVER_BATCH_CONTROL.is_match(sql) || SQLSERVER_CURSOR_DECLARATION.is_match(sql)
}

// ---------------------------------------------------------------------------------------------
// Unknown tables and columns
// ---------------------------------------------------------------------------------------------

/// `SqlSemanticDiagnosticSchema`.
pub struct DiagnosticSchema<'a> {
    pub tables: &'a [Table],
    pub columns_by_table: &'a OrderedMap<Vec<Column>>,
    /// `tableReferenceKey`s of tables known not to exist.
    pub missing_tables: HashSet<String>,
    /// Lower-case keys whose (possibly empty) column list is loaded.
    pub loaded_column_tables: HashSet<String>,
    pub sql: Option<&'a str>,
    pub database_type: Option<&'a str>,
}

/// `normalizeName` (diagnostics.ts:596): quotes trimmed, lower case.
fn normalize_name(value: &str) -> String {
    const QUOTES: [char; 5] = ['"', '\'', '`', '[', ']'];
    value.trim_start_matches(QUOTES).trim_end_matches(QUOTES).to_lowercase()
}

/// `tableReferenceKey`.
pub fn table_reference_key(name: &str, database: Option<&str>, schema: Option<&str>) -> String {
    match schema {
        Some(schema) => normalize_name(&match database {
            Some(database) => format!("{database}.{schema}.{name}"),
            None => format!("{schema}.{name}"),
        }),
        None => normalize_name(name),
    }
}

fn reference_key(table: &TableReference) -> String {
    table_reference_key(&table.name, table.database.as_deref(), table.schema.as_deref())
}

fn display_table_name(table: &TableReference) -> String {
    match (&table.database, &table.schema) {
        (Some(database), Some(schema)) => format!("{database}.{schema}.{}", table.name),
        (None, Some(schema)) => format!("{schema}.{}", table.name),
        _ => table.name.clone(),
    }
}

/// `isSqlVirtualTableReference`: MySQL's unqualified `DUAL`.
pub fn is_virtual_table_reference(name: &str, schema: Option<&str>, database_type: Option<&str>) -> bool {
    database_type == Some("mysql") && schema.is_none() && normalize_name(name) == "dual"
}

/// `isOracleSystemValueName` (`sqlCompletion.ts:547`).
fn is_oracle_system_value_name(name: &str, database_type: Option<&str>) -> bool {
    keywords::is_oracle_like(database_type)
        && crate::sql::completion::items::ORACLE_SYSTEM_VALUE_NAMES.contains(&name.to_uppercase().as_str())
}

/// `buildSqlSemanticDiagnostics(analysis, schema)`.
pub fn build_semantic_diagnostics(analysis: &ReferenceAnalysis, schema: &DiagnosticSchema) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let tables: Vec<&TableReference> = analysis.tables.iter().filter(|table| !table.name.trim().is_empty()).collect();
    // `knownTables`, a JS `Map` in insertion order.
    let mut known: Vec<(String, &TableReference)> = Vec::new();
    for table in &tables {
        map_set(&mut known, normalize_name(&table.name), table);
        if let Some(alias) = &table.alias {
            map_set(&mut known, normalize_name(alias), table);
        }
        if let Some(schema_name) = &table.schema {
            map_set(&mut known, normalize_name(&format!("{schema_name}.{}", table.name)), table);
        }
    }
    for table in &tables {
        if is_virtual_table_reference(&table.name, table.schema.as_deref(), schema.database_type) {
            continue;
        }
        if !schema.missing_tables.contains(&reference_key(table)) {
            continue;
        }
        diagnostics.push(Diagnostic {
            span: trim_text_span_whitespace(schema.sql, table.span),
            message: format!("Unknown table {}", display_table_name(table)),
            severity: Severity::Error,
        });
    }
    let mut tdengine_stable_tables: Option<HashSet<String>> = None;
    for column in &analysis.columns {
        if is_unquoted_oracle_system_value_reference(column, schema) {
            continue;
        }
        let Some(table) = resolve_column_table(column, &tables, &known, schema.sql, &analysis.scopes) else {
            continue;
        };
        if schema.missing_tables.contains(&reference_key(table)) {
            continue;
        }
        let Some(columns) = columns_for_table(table, schema.columns_by_table, &schema.loaded_column_tables) else {
            continue;
        };
        if columns.iter().any(|name| normalize_name(name) == normalize_name(&column.name)) {
            continue;
        }
        if schema.database_type == Some("tdengine")
            && normalize_name(&column.name) == crate::table_data::capabilities::DBX_TDENGINE_TBNAME_COLUMN
        {
            let stable = tdengine_stable_tables.get_or_insert_with(|| tdengine_stable_table_keys(schema.tables));
            if stable.contains(&reference_key(table)) {
                continue;
            }
        }
        // Projection aliases are visible in ORDER BY / GROUP BY (and HAVING for some engines):
        // the completion context knows when, so they are not unknown columns.
        if let Some(sql) = schema.sql {
            if is_visible_projection_alias(sql, &column.span, &column.name) {
                continue;
            }
        }
        let display = match &column.qualifier {
            Some(qualifier) => format!("{qualifier}.{}", column.name),
            None => column.name.clone(),
        };
        diagnostics.push(Diagnostic {
            span: trim_text_span_whitespace(schema.sql, column.span),
            message: format!("Unknown column {display}"),
            severity: Severity::Error,
        });
    }
    diagnostics
}

fn map_set<'t>(map: &mut Vec<(String, &'t TableReference)>, key: String, table: &'t TableReference) {
    match map.iter_mut().find(|(existing, _)| *existing == key) {
        Some(entry) => entry.1 = table,
        None => map.push((key, table)),
    }
}

fn tdengine_stable_table_keys(tables: &[Table]) -> HashSet<String> {
    tables
        .iter()
        .filter(|table| crate::table_data::capabilities::is_tdengine_stable_table_type(table.table_type.as_deref()))
        .map(|table| table_reference_key(&table.name, table.database.as_deref(), table.schema.as_deref()))
        .collect()
}

fn is_unquoted_oracle_system_value_reference(column: &SqlColumnReference, schema: &DiagnosticSchema) -> bool {
    if column.qualifier.is_some() || !is_oracle_system_value_name(&column.name, schema.database_type) {
        return false;
    }
    let Some(sql) = schema.sql else { return false };
    let Some(range) = text_span_to_range(sql, &column.span) else { return false };
    let first = sql[range].trim_start().chars().next();
    !matches!(first, Some('"' | '\'' | '`' | '['))
}

fn is_visible_projection_alias(sql: &str, span: &SqlTextSpan, name: &str) -> bool {
    let Some(range) = text_span_to_range(sql, span) else { return false };
    let context = context::get_context(sql, range.end, None, None);
    context.prioritize_select_aliases
        && context.select_aliases.iter().any(|alias| normalize_name(alias) == normalize_name(name))
}

fn resolve_column_table<'t>(
    column: &SqlColumnReference,
    tables: &[&'t TableReference],
    known: &[(String, &'t TableReference)],
    sql: Option<&str>,
    scopes: &[SqlReferenceScope],
) -> Option<&'t TableReference> {
    let candidates = candidate_tables_for_column(tables, column, sql, scopes);
    if let Some(qualifier) = &column.qualifier {
        let key = normalize_name(qualifier);
        return table_lookup_for(&candidates, &key).or_else(|| {
            if sql.is_some() {
                None
            } else {
                known.iter().find(|(name, _)| *name == key).map(|(_, table)| *table)
            }
        });
    }
    (candidates.len() == 1).then(|| candidates[0])
}

fn candidate_tables_for_column<'t>(
    tables: &[&'t TableReference],
    column: &SqlColumnReference,
    sql: Option<&str>,
    scopes: &[SqlReferenceScope],
) -> Vec<&'t TableReference> {
    if let Some(scoped) = tables_in_visible_scopes(tables, column, scopes) {
        return scoped;
    }
    match sql {
        Some(sql) => tables_in_same_statement(tables, column, sql),
        None => tables.to_vec(),
    }
}

fn tables_in_visible_scopes<'t>(
    tables: &[&'t TableReference],
    column: &SqlColumnReference,
    scopes: &[SqlReferenceScope],
) -> Option<Vec<&'t TableReference>> {
    if scopes.is_empty() {
        return None;
    }
    if column.qualifier.is_none() {
        let current: Vec<&TableReference> =
            tables.iter().copied().filter(|table| table.scope_id == Some(column.scope_id)).collect();
        if !current.is_empty() {
            return Some(current);
        }
    }
    // `scopeAndParents`.
    let mut visible = HashSet::new();
    let mut current = Some(column.scope_id);
    while let Some(id) = current {
        if !visible.insert(id) {
            break;
        }
        current = scopes.iter().find(|scope| scope.id == id).and_then(|scope| scope.parent_id);
    }
    Some(tables.iter().copied().filter(|table| table.scope_id.is_some_and(|id| visible.contains(&id))).collect())
}

/// `tableLookupFor(tables).get(key)`: later tables win, as `Map.set` does.
fn table_lookup_for<'t>(tables: &[&'t TableReference], key: &str) -> Option<&'t TableReference> {
    let mut found = None;
    for table in tables {
        let mut keys = vec![normalize_name(&table.name)];
        if let Some(alias) = &table.alias {
            keys.push(normalize_name(alias));
        }
        if let Some(schema) = &table.schema {
            keys.push(normalize_name(&format!("{schema}.{}", table.name)));
            if let Some(database) = &table.database {
                keys.push(normalize_name(&format!("{database}.{schema}.{}", table.name)));
            }
        }
        if keys.iter().any(|candidate| candidate == key) {
            found = Some(*table);
        }
    }
    found
}

fn tables_in_same_statement<'t>(
    tables: &[&'t TableReference],
    column: &SqlColumnReference,
    sql: &str,
) -> Vec<&'t TableReference> {
    let Some(column_offset) = span_start_offset(sql, &column.span) else { return tables.to_vec() };
    let column_statement = statement_index_at(sql, column_offset);
    tables
        .iter()
        .copied()
        .filter(|table| {
            span_start_offset(sql, &table.span)
                .is_some_and(|offset| statement_index_at(sql, offset) == column_statement)
        })
        .collect()
}

fn span_start_offset(sql: &str, span: &SqlTextSpan) -> Option<usize> {
    if span.start_line == 0 || span.start_column == 0 {
        return None;
    }
    line_column_to_offset(sql, span.start_line, span.start_column - 1)
}

fn statement_index_at(sql: &str, offset: usize) -> usize {
    sql.as_bytes()[..offset.min(sql.len())].iter().filter(|&&byte| byte == b';').count()
}

/// `columnsForTable`: inline columns (CTE / subquery), else the metadata under the table's keys;
/// `None` when they are not loaded.
fn columns_for_table(
    table: &TableReference,
    columns_by_table: &OrderedMap<Vec<Column>>,
    loaded: &HashSet<String>,
) -> Option<Vec<String>> {
    if let Some(columns) = table.columns.as_ref().filter(|columns| !columns.is_empty()) {
        return Some(columns.clone());
    }
    let keys: Vec<String> = match &table.schema {
        Some(schema) => {
            let mut keys = Vec::new();
            if let Some(database) = &table.database {
                keys.push(format!("{database}.{schema}.{}", table.name));
            }
            keys.push(format!("{schema}.{}", table.name));
            keys.push(table.name.clone());
            keys
        }
        None => {
            let suffix = format!(".{}", normalize_name(&table.name));
            std::iter::once(table.name.clone())
                .chain(columns_by_table.keys().filter(|key| normalize_name(key).ends_with(&suffix)).cloned())
                .collect()
        }
    };
    for key in keys {
        let normalized = normalize_name(&key);
        let Some(columns) = columns_by_table.get(&key).or_else(|| columns_by_table.get(&normalized)) else { continue };
        if !columns.is_empty() || loaded.contains(&normalized) {
            return Some(columns.iter().map(|column| column.name.clone()).collect());
        }
    }
    loaded.contains(&reference_key(table)).then(Vec::new)
}

// ---------------------------------------------------------------------------------------------
// Parser errors and gates
// ---------------------------------------------------------------------------------------------

static PARSER_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bat Line:\s*(\d+),\s*Column:\s*(\d+)\b").expect("valid regex"));
static AFTER_TABLE_TRIGGER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\b(from|join|update|into|table)(?:\s+[\w$`"'\[\].]*)?$"#).expect("valid regex"));

/// `buildSqlParserErrorDiagnostic(error, sql)`: sqlparser's `at Line: n, Column: m` as an error on
/// the word there (one character when none).
pub fn parser_error_diagnostic(message: &str, sql: &str) -> Option<Diagnostic> {
    let captures = PARSER_LOCATION.captures(message)?;
    let start_line: usize = captures.get(1)?.as_str().parse().ok()?;
    let start_column: usize = captures.get(2)?.as_str().parse().ok()?;
    if start_line < 1 || start_column < 1 {
        return None;
    }
    let line_text =
        sql.split('\n').nth(start_line - 1).map(|line| line.strip_suffix('\r').unwrap_or(line)).unwrap_or("");
    let rest: String = line_text.chars().skip(start_column - 1).collect();
    let token_length = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$').count().max(1);
    Some(Diagnostic {
        span: SqlTextSpan {
            start_line,
            start_column,
            end_line: start_line,
            end_column: start_column + token_length - 1,
        },
        message: message.to_string(),
        severity: Severity::Error,
    })
}

fn is_cursor_after_table_trigger(sql: &str, cursor: usize) -> bool {
    AFTER_TABLE_TRIGGER.is_match(sql[..floor(sql, cursor)].trim_end())
}

fn floor(sql: &str, offset: usize) -> usize {
    let mut offset = offset.min(sql.len());
    while !sql.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// `shouldRunSqlSemanticDiagnostics(sql, cursor, { databaseType })`: not while the caret is in a
/// column list, after a qualifier or right after a table keyword.
pub fn should_run(sql: &str, cursor: usize, database_type: Option<&str>) -> bool {
    if database_type.is_some_and(|db| NON_SQL_DATABASES.contains(&db)) {
        return false;
    }
    let cursor = floor(sql, cursor);
    let context = context::get_context(sql, cursor, database_type, None);
    if context.exclusive_column_suggestions || context.qualifier.is_some() {
        return false;
    }
    !((context.suggest_tables || context.exclusive_table_suggestions) && is_cursor_after_table_trigger(sql, cursor))
}

/// `isSqlSemanticDiagnosticInputContext(sql, cursor, { databaseType })`.
pub fn is_input_context(sql: &str, cursor: usize, database_type: Option<&str>) -> bool {
    if database_type.is_some_and(|db| NON_SQL_DATABASES.contains(&db)) {
        return false;
    }
    let cursor = floor(sql, cursor);
    let context = context::get_context(sql, cursor, database_type, None);
    context.exclusive_column_suggestions
        || context.qualifier.is_some()
        || ((context.suggest_tables || context.exclusive_table_suggestions)
            && is_cursor_after_table_trigger(sql, cursor))
}

/// `sqlReferenceAnalysisDialectFor({ databaseType, identifierQuote, fallbackDialect })` with
/// QueryEditor's fallback (`props.formatDialect`).
pub fn reference_analysis_dialect(database_type: Option<&str>) -> &'static str {
    match database_type {
        Some("kyuubi") => "spark",
        Some("doris" | "starrocks") => "doris",
        _ => crate::sql_format::dialect::dialect_for_db_type(database_type).as_str(),
    }
}

// ---------------------------------------------------------------------------------------------
// The refresh pass
// ---------------------------------------------------------------------------------------------

/// What one refresh reads (`refreshSemanticDiagnostics`). Owned, so it can run on the background.
#[derive(Clone)]
pub struct Request {
    pub sql: String,
    pub cursor: usize,
    pub database_type: Option<String>,
    /// QE `sqlBehaviorDialect()`.
    pub behavior_dialect: Option<String>,
    /// The driver profile (`supportsMysqlRoutineSyntaxDiagnostics`).
    pub driver_profile: Option<String>,
    /// The visible byte ranges (`view.visibleRanges`).
    pub visible: Vec<Range<usize>>,
    /// The completion popup is open (`codeMirrorCompletionStatus`).
    pub completion_open: bool,
    pub enabled: bool,
    pub schema: std::sync::Arc<SchemaSnapshot>,
}

/// What a refresh decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Replace the diagnostics (sorted).
    Set(Vec<DocumentDiagnostic>),
    /// Leave them and try again after this many milliseconds (`scheduleSemanticDiagnostics(delay)`).
    Retry(u64),
}

/// `refreshSemanticDiagnostics()` without the metadata fetches: unknown tables are reported only
/// when the loaded snapshot can tell (see [`missing_in_snapshot`]).
pub fn compute(request: &Request) -> Outcome {
    let sql = request.sql.as_str();
    let db = request.database_type.as_deref();
    if sql.trim().is_empty() {
        return Outcome::Set(Vec::new());
    }
    if matches!(db, Some("mongodb" | "elasticsearch" | "easysearch" | "meilisearch" | "victoriametrics" | "redis")) {
        return Outcome::Set(Vec::new());
    }
    if !request.enabled {
        return Outcome::Set(Vec::new());
    }
    if !should_run(sql, request.cursor, db) {
        return Outcome::Retry(1200);
    }
    if request.completion_open && is_input_context(sql, request.cursor, db) {
        return Outcome::Retry(900);
    }
    let ranges = diagnostic_ranges_for_viewport(sql, &request.visible, db);
    if ranges.is_empty() {
        return Outcome::Set(Vec::new());
    }
    let overlaps_view = |range: &Range<usize>| ranges.iter().any(|candidate| ranges_intersect(range, candidate));
    let mut next: Vec<DocumentDiagnostic> = Vec::new();
    let push_document = |next: &mut Vec<DocumentDiagnostic>, diagnostic: Diagnostic| {
        if let Some(range) = text_span_to_range(sql, &diagnostic.span).filter(|range| overlaps_view(range)) {
            next.push(DocumentDiagnostic { range, message: diagnostic.message, severity: diagnostic.severity });
        }
    };
    for diagnostic in oracle_syntax_diagnostics(sql, db) {
        push_document(&mut next, diagnostic);
    }
    let routines = (db == Some("mysql")
        && supports_mysql_routine_syntax_diagnostics(request.driver_profile.as_deref()))
    .then(|| analyze_mysql_routine_syntax(sql));
    if let Some(routines) = &routines {
        for diagnostic in routines.diagnostics.clone() {
            push_document(&mut next, diagnostic);
        }
    }
    let behavior = request.behavior_dialect.as_deref();
    for range in &ranges {
        if routines.as_ref().is_some_and(|routines| routines.routine_ranges.iter().any(|r| ranges_intersect(r, range)))
        {
            continue;
        }
        let statement = &sql[range.clone()];
        let place = |diagnostic: Diagnostic| {
            text_span_to_range(statement, &diagnostic.span).map(|local| DocumentDiagnostic {
                range: local.start + range.start..local.end + range.start,
                message: diagnostic.message,
                severity: diagnostic.severity,
            })
        };
        match dbx_core::sql_analysis::analyze_sql_references(statement, Some(reference_analysis_dialect(db))) {
            Ok(analysis) => {
                let cursor = request.cursor.saturating_sub(range.start).min(statement.len());
                let model = build_model(statement, cursor, db, behavior);
                let mut analysis = merge_reference_analysis(analysis.into(), &model);
                let missing = missing_in_snapshot(&mut analysis.tables, &request.schema, db);
                let loaded: HashSet<String> =
                    request.schema.columns_by_table.keys().map(|key| key.to_lowercase()).collect();
                let schema = DiagnosticSchema {
                    tables: &request.schema.tables,
                    columns_by_table: &request.schema.columns_by_table,
                    missing_tables: missing,
                    loaded_column_tables: loaded,
                    sql: Some(statement),
                    database_type: db,
                };
                next.extend(build_semantic_diagnostics(&analysis, &schema).into_iter().filter_map(place));
            }
            Err(error) => {
                if let Some(diagnostic) = parser_error_diagnostic(&error, statement).and_then(place) {
                    next.push(diagnostic);
                }
            }
        }
    }
    next.sort_by(|left, right| {
        left.range
            .start
            .cmp(&right.range.start)
            .then(left.range.end.cmp(&right.range.end))
            .then(left.message.cmp(&right.message))
    });
    Outcome::Set(next)
}

fn is_statement_local(table: &TableReference) -> bool {
    matches!(
        table.semantic_source_kind,
        Some(RowSourceKind::Cte | RowSourceKind::Subquery | RowSourceKind::TableFunction)
    )
}

/// `enrichSemanticDiagnosticTables` against the loaded snapshot (QE's `findExactSemanticDiagnosticTable`
/// with no remote lookup): a table found there takes its schema; one not found is missing only when
/// the snapshot lists the tables of the schema it names (the current schema when unqualified) and no
/// database is named. Statement-local and virtual tables are skipped.
pub fn missing_in_snapshot(
    tables: &mut [TableReference],
    snapshot: &SchemaSnapshot,
    database_type: Option<&str>,
) -> HashSet<String> {
    let mut missing = HashSet::new();
    if snapshot.tables.is_empty() {
        return missing;
    }
    let lower = |value: &Option<String>| value.as_deref().map(str::to_lowercase);
    let loaded_schemas: HashSet<Option<String>> = snapshot.tables.iter().map(|table| lower(&table.schema)).collect();
    for table in tables.iter_mut() {
        if is_statement_local(table) || is_virtual_table_reference(&table.name, table.schema.as_deref(), database_type)
        {
            continue;
        }
        let found = snapshot.tables.iter().find(|candidate| {
            candidate.name.to_lowercase() == table.name.to_lowercase()
                && !matches!((&candidate.database, &table.database), (Some(a), Some(b)) if a.to_lowercase() != b.to_lowercase())
                && match (&candidate.schema, &table.schema) {
                    (Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
                    _ => true,
                }
        });
        match found {
            Some(found) => {
                if let Some(schema) = &found.schema {
                    table.schema = Some(schema.clone());
                }
            }
            None => {
                let schema_known = match &table.schema {
                    Some(schema) => loaded_schemas.contains(&Some(schema.to_lowercase())),
                    None => true,
                };
                if table.database.is_none() && schema_known {
                    missing.insert(reference_key(table));
                }
            }
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn snapshot() -> SchemaSnapshot {
        let mut snapshot = SchemaSnapshot::default();
        for name in ["orders", "customers"] {
            snapshot.tables.push(Table { name: name.into(), schema: Some("public".into()), ..Table::default() });
        }
        let column = |name: &str, table: &str| Column { name: name.into(), table: table.into(), ..Column::default() };
        snapshot.columns_by_table.insert("public.orders", vec![column("id", "orders"), column("total", "orders")]);
        snapshot.columns_by_table.insert("orders", vec![column("id", "orders"), column("total", "orders")]);
        snapshot.current_schema = Some("public".into());
        snapshot
    }

    fn request(sql: &str) -> Request {
        Request {
            sql: sql.into(),
            cursor: sql.len(),
            database_type: Some("postgres".into()),
            behavior_dialect: Some("postgres".into()),
            driver_profile: None,
            visible: vec![0..sql.len()],
            completion_open: false,
            enabled: true,
            schema: Arc::new(snapshot()),
        }
    }

    fn messages(outcome: Outcome) -> Vec<String> {
        match outcome {
            Outcome::Set(list) => list.into_iter().map(|d| d.message).collect(),
            Outcome::Retry(ms) => vec![format!("retry {ms}")],
        }
    }

    #[test]
    fn unknown_tables_and_columns() {
        let sql = "SELECT o.id, o.nope FROM orders o JOIN missing m ON m.id = o.id;\n";
        assert_eq!(messages(compute(&request(sql))), ["Unknown column o.nope", "Unknown table missing"]);
        // Disabled: nothing.
        assert_eq!(compute(&Request { enabled: false, ..request(sql) }), Outcome::Set(Vec::new()));
    }

    #[test]
    fn projection_alias_in_order_by_is_not_unknown() {
        let sql = "SELECT total AS amount FROM orders ORDER BY amount;\n";
        assert!(messages(compute(&request(sql))).is_empty());
    }

    #[test]
    fn parser_error_points_at_the_word() {
        let diagnostic = parser_error_diagnostic(
            "sql parser error: Expected: end of statement, found: FORM at Line: 1, Column: 10",
            "SELECT * FORM t",
        )
        .expect("location");
        assert_eq!(diagnostic.span, SqlTextSpan { start_line: 1, start_column: 10, end_line: 1, end_column: 13 });
    }

    #[test]
    fn typing_a_qualifier_waits() {
        let sql = "SELECT o. FROM orders o";
        let outcome = compute(&Request { cursor: 9, ..request(sql) });
        assert_eq!(outcome, Outcome::Retry(1200));
    }

    #[test]
    fn sqlserver_go_batches() {
        let sql = "SELECT 1\nGO\nCREATE PROCEDURE p AS SELECT 2\nGO\nSELECT 3";
        let ranges = diagnostic_ranges_for_viewport(sql, &[0..sql.len()], Some("sqlserver"));
        let texts: Vec<&str> = ranges.iter().map(|r| sql[r.clone()].trim()).collect();
        assert_eq!(texts, ["SELECT 1", "SELECT 3"]);
    }

    #[test]
    fn mysql_dual_is_virtual() {
        assert!(is_virtual_table_reference("DUAL", None, Some("mysql")));
        assert!(!is_virtual_table_reference("dual", Some("x"), Some("mysql")));
        assert!(!is_virtual_table_reference("dual", None, Some("oracle")));
    }
}
