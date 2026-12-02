//! INSERT value hints: a port of `lib/sql/insertValueHints.ts` (P2.8 Task 7b). For
//! `INSERT INTO t (a, b) VALUES (1, 2)` the editor shows the column name before each value; with
//! no column list the table's columns are used.
//!
//! Offsets are byte offsets (Vue's are UTF-16; the two agree on ASCII text). The statement window
//! scanner (`expandToSqlStatementWindow`) lives in [`crate::sql::tokens`].

use std::collections::BTreeSet;
use std::ops::Range;

use dbx_core::models::connection::DatabaseType;

use super::completion::{database_type_name, SchemaSnapshot};
use super::tokens::{
    self, expand_to_statement_window, is_identifier, is_js_space, match_dollar_quote_tag, resolve_dialect_id,
    unquote_identifier, Span, Token, TokenKind, TokenizeOptions,
};

/// `InsertValueHint`: the document offset of the value and the column to show before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertValueHint {
    pub from: usize,
    pub column: String,
}

/// `InsertValuesClause`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertValuesClause {
    pub table: String,
    pub schema: Option<String>,
    /// The catalog / database qualifier of a three-part name (`OtherDb.dbo.Users`).
    pub database: Option<String>,
    /// The explicit column list, or `None` for `INSERT INTO t VALUES`.
    pub columns: Option<Vec<String>>,
    /// Per VALUES row (or SELECT projection list), the start offsets of its top-level expressions.
    pub rows: Vec<Vec<usize>>,
    pub span: Span,
}

/// How many bytes around an interest range the editor reads (`parseClausesNearView`, 32 KiB).
const SLICE_PAD: usize = 32 * 1024;

fn significant(tokens: &[Token]) -> Vec<Token> {
    tokens.iter().filter(|item| item.kind != TokenKind::Comment).cloned().collect()
}

/// `trimSpan`.
fn trim_span(sql: &str, start: usize, end: usize) -> Span {
    let mut from = start;
    let mut to = end;
    while from < to {
        match tokens::char_at(sql, from) {
            Some(c) if is_js_space(c) => from += c.len_utf8(),
            _ => break,
        }
    }
    while to > from {
        match sql[..to].chars().next_back() {
            Some(c) if is_js_space(c) => to -= c.len_utf8(),
            _ => break,
        }
    }
    Span::new(from, to)
}

/// `statementTokenGroups`: the statements split at top-level `;`.
fn statement_token_groups(sql: &str, all: &[Token]) -> Vec<(Span, Vec<Token>)> {
    let mut groups = Vec::new();
    let mut start = 0;
    let mut token_start = 0;
    for (index, item) in all.iter().enumerate() {
        if item.kind != TokenKind::Punctuation || item.text != ";" || item.depth != 0 {
            continue;
        }
        let span = trim_span(sql, start, item.span.start);
        if span.end > span.start {
            groups.push((span, significant(&all[token_start..index])));
        }
        start = item.span.end;
        token_start = index + 1;
    }
    let last = trim_span(sql, start, sql.len());
    if last.end > last.start {
        groups.push((last, significant(&all[token_start.min(all.len())..])));
    }
    groups
}

fn find_word_index(tokens: &[Token], word: &str, from: usize) -> Option<usize> {
    let needle = word.to_lowercase();
    (from..tokens.len()).find(|&index| tokens[index].kind == TokenKind::Word && tokens[index].normalized == needle)
}

fn find_word_index_at_depth(tokens: &[Token], word: &str, from: usize, depth: usize) -> Option<usize> {
    let needle = word.to_lowercase();
    (from..tokens.len()).find(|&index| {
        let item = &tokens[index];
        item.depth == depth && item.kind == TokenKind::Word && item.normalized == needle
    })
}

/// `readQualifiedName`'s result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedName {
    pub name: String,
    pub schema: Option<String>,
    pub database: Option<String>,
    pub next_index: usize,
}

/// `readQualifiedName`.
pub fn read_qualified_name(tokens: &[Token], start_index: usize) -> Option<QualifiedName> {
    let first = tokens.get(start_index)?;
    if !first.is_identifier() {
        return None;
    }
    let mut parts = vec![unquote_identifier(first)];
    let mut index = start_index + 1;
    while tokens.get(index).is_some_and(|t| t.text == ".") && is_identifier(tokens.get(index + 1)) {
        parts.push(unquote_identifier(&tokens[index + 1]));
        index += 2;
    }
    let count = parts.len();
    Some(match count {
        0 | 1 => QualifiedName { name: parts.remove(0), schema: None, database: None, next_index: index },
        2 => {
            QualifiedName { schema: Some(parts[0].clone()), name: parts[1].clone(), database: None, next_index: index }
        }
        _ => QualifiedName {
            database: Some(parts[count - 3].clone()),
            schema: Some(parts[count - 2].clone()),
            name: parts[count - 1].clone(),
            next_index: index,
        },
    })
}

fn parse_column_list(tokens: &[Token], open_index: usize) -> Option<(Vec<String>, usize)> {
    let open = tokens.get(open_index)?;
    if open.text != "(" {
        return None;
    }
    let mut columns = Vec::new();
    let mut index = open_index + 1;
    while index < tokens.len() {
        let item = &tokens[index];
        if item.text == ")" && item.depth == open.depth {
            return Some((columns, index + 1));
        }
        if item.is_identifier() && item.depth == open.depth + 1 {
            columns.push(unquote_identifier(item));
        }
        index += 1;
    }
    Some((columns, index))
}

fn value_starts_in_row(tokens: &[Token], open_index: usize) -> Option<(Vec<usize>, usize)> {
    let open = tokens.get(open_index)?;
    if open.text != "(" {
        return None;
    }
    let content_depth = open.depth + 1;
    let mut starts = Vec::new();
    let mut expect_value = true;
    let mut index = open_index + 1;
    while index < tokens.len() {
        let item = &tokens[index];
        if item.text == ")" && item.depth == open.depth {
            return Some((starts, index + 1));
        }
        if expect_value && item.depth == content_depth {
            starts.push(item.span.start);
            expect_value = false;
        }
        if item.text == "," && item.depth == content_depth {
            expect_value = true;
        }
        index += 1;
    }
    Some((starts, index))
}

fn parse_values_rows(tokens: &[Token], values_index: usize) -> Vec<Vec<usize>> {
    let mut rows = Vec::new();
    let mut index = values_index + 1;
    while index < tokens.len() {
        let item = &tokens[index];
        if item.kind == TokenKind::Word && matches!(item.normalized.as_str(), "returning" | "on" | "select") {
            break;
        }
        if item.text == "(" {
            let Some((starts, next)) = value_starts_in_row(tokens, index) else { break };
            if !starts.is_empty() {
                rows.push(starts);
            }
            index = next;
            continue;
        }
        if item.text == "," {
            index += 1;
            continue;
        }
        break;
    }
    rows
}

/// `INSERT ... (SELECT ...)` wraps the source query in an extra paren pair at `source_depth`.
fn find_insert_source_select_index(tokens: &[Token], from: usize, source_depth: usize) -> Option<usize> {
    if tokens.get(from).is_some_and(|t| t.text == "(") {
        if let Some(next) = tokens.get(from + 1) {
            if next.depth == source_depth + 1 && next.kind == TokenKind::Word && next.normalized == "select" {
                return Some(from + 1);
            }
        }
    }
    find_word_index_at_depth(tokens, "select", from, source_depth)
}

fn find_closing_paren_index(tokens: &[Token], open_index: usize) -> Option<usize> {
    let open = tokens.get(open_index)?;
    if open.text != "(" {
        return None;
    }
    (open_index + 1..tokens.len()).find(|&index| tokens[index].text == ")" && tokens[index].depth == open.depth)
}

const SELECT_CLAUSE_BOUNDARIES: &[&str] = &[
    "from",
    "into",
    "where",
    "group",
    "having",
    "order",
    "offset",
    "fetch",
    "for",
    "option",
    "union",
    "except",
    "intersect",
    "limit",
    "qualify",
    "window",
];

fn is_select_clause_boundary(item: &Token, depth: usize) -> bool {
    item.depth == depth && item.kind == TokenKind::Word && SELECT_CLAUSE_BOUNDARIES.contains(&item.normalized.as_str())
}

fn is_wildcard_projection(tokens: &[Token], from: usize, to: usize, depth: usize) -> bool {
    let to = to.min(tokens.len());
    let from = from.min(to);
    let top_level: Vec<&Token> = tokens[from..to].iter().filter(|item| item.depth == depth).collect();
    if top_level.last().map(|t| t.text.as_str()) != Some("*") {
        return false;
    }
    if top_level.len() == 1 {
        return true;
    }
    let last = top_level.len() - 1;
    top_level.len() % 2 == 1
        && top_level.iter().enumerate().all(|(index, item)| {
            if index % 2 == 0 {
                if index == last {
                    item.text == "*"
                } else {
                    item.is_identifier()
                }
            } else {
                item.text == "."
            }
        })
}

fn normalized_at<'a>(tokens: &'a [Token], index: usize) -> Option<&'a str> {
    tokens.get(index).map(|t| t.normalized.as_str())
}

/// `selectProjectionStarts`.
fn select_projection_starts(tokens: &[Token], select_index: usize) -> Vec<usize> {
    let Some(select) = tokens.get(select_index) else { return Vec::new() };
    let depth = select.depth;
    let mut index = select_index + 1;
    let word_at = |tokens: &[Token], i: usize, word: &str| {
        tokens.get(i).is_some_and(|t| t.depth == depth && t.kind == TokenKind::Word && t.normalized == word)
    };

    if word_at(tokens, index, "all") {
        index += 1;
    } else if word_at(tokens, index, "distinct") {
        index += 1;
        // PostgreSQL `DISTINCT ON (cols)`: skip the ON (...) clause before splitting projections.
        if word_at(tokens, index, "on") && tokens.get(index + 1).is_some_and(|t| t.text == "(") {
            match find_closing_paren_index(tokens, index + 1) {
                Some(close) => index = close + 1,
                None => return Vec::new(),
            }
        }
    }

    let top_value = tokens.get(index + 1);
    let has_top_modifier = word_at(tokens, index, "top")
        && top_value.is_some_and(|value| {
            value.depth == depth
                && (value.text == "("
                    || value.kind == TokenKind::Number
                    || value.kind == TokenKind::Parameter
                    || (value.kind == TokenKind::Word && value.text.starts_with('@')))
        });
    if has_top_modifier {
        index += 1;
        if tokens.get(index).is_some_and(|t| t.text == "(") {
            match find_closing_paren_index(tokens, index) {
                Some(close) => index = close + 1,
                None => return Vec::new(),
            }
        } else {
            index += 1;
        }
        if tokens.get(index).is_some_and(|t| t.depth == depth) && normalized_at(tokens, index) == Some("percent") {
            index += 1;
        }
        if tokens.get(index).is_some_and(|t| t.depth == depth)
            && normalized_at(tokens, index) == Some("with")
            && tokens.get(index + 1).is_some_and(|t| t.depth == depth)
            && normalized_at(tokens, index + 1) == Some("ties")
        {
            index += 2;
        }
    }

    let mut starts = Vec::new();
    let mut expression_start = index;
    while index < tokens.len() {
        let item = &tokens[index];
        if is_select_clause_boundary(item, depth) {
            break;
        }
        if item.text == "," && item.depth == depth {
            if index <= expression_start || is_wildcard_projection(tokens, expression_start, index, depth) {
                return Vec::new();
            }
            starts.push(tokens[expression_start].span.start);
            expression_start = index + 1;
        }
        index += 1;
    }
    if index <= expression_start || is_wildcard_projection(tokens, expression_start, index, depth) {
        return Vec::new();
    }
    starts.push(tokens[expression_start].span.start);
    starts
}

/// `parseInsertClause`.
fn parse_insert_clause(tokens: &[Token], span: Span) -> Option<InsertValuesClause> {
    let insert_index = find_word_index(tokens, "insert", 0)?;
    let into_index = find_word_index(tokens, "into", insert_index + 1)?;
    let table = read_qualified_name(tokens, into_index + 1)?;

    let mut index = table.next_index;
    let mut columns = None;

    // SQL Server table hints sit between the target table and the INSERT column list.
    if normalized_at(tokens, index) == Some("with") && tokens.get(index + 1).is_some_and(|t| t.text == "(") {
        let (_, next) = parse_column_list(tokens, index + 1)?;
        index = next;
    }

    // An optional alias between the table and the column list / VALUES / SELECT.
    if is_identifier(tokens.get(index))
        && !matches!(normalized_at(tokens, index), Some("values" | "select" | "default"))
    {
        if normalized_at(tokens, index) == Some("as") && is_identifier(tokens.get(index + 1)) {
            index += 2;
        } else if tokens.get(index).is_some_and(|t| t.text != "(") {
            index += 1;
        }
    }

    if tokens.get(index).is_some_and(|t| t.text == "(") {
        let (list, next) = parse_column_list(tokens, index)?;
        columns = Some(list);
        index = next;
    }

    let source_depth = tokens[insert_index].depth;
    let values_index = find_word_index_at_depth(tokens, "values", index, source_depth);
    let select_index = find_insert_source_select_index(tokens, index, source_depth);
    if values_index.is_none() && select_index.is_none() {
        return None;
    }

    let rows = match (select_index, values_index) {
        (Some(select), values) if values.is_none_or(|values| select < values) => {
            vec![select_projection_starts(tokens, select)]
        }
        (_, Some(values)) => parse_values_rows(tokens, values),
        _ => return None,
    };
    if rows.is_empty() || rows[0].is_empty() {
        return None;
    }

    Some(InsertValuesClause { table: table.name, schema: table.schema, database: table.database, columns, rows, span })
}

fn shift_clause(mut clause: InsertValuesClause, offset: usize) -> InsertValuesClause {
    if offset == 0 {
        return clause;
    }
    clause.span = Span::new(clause.span.start + offset, clause.span.end + offset);
    for row in &mut clause.rows {
        for from in row.iter_mut() {
            *from += offset;
        }
    }
    clause
}

/// `parseInsertValuesClauses(sql, dialectId)`: every INSERT ... VALUES / SELECT clause of a
/// multi-statement script.
pub fn parse_insert_values_clauses(sql: &str, dialect_id: &str) -> Vec<InsertValuesClause> {
    if sql.trim().is_empty() {
        return Vec::new();
    }
    let all = tokens::tokenize(sql, dialect_id, TokenizeOptions::default());
    statement_token_groups(sql, &all)
        .into_iter()
        .filter_map(|(span, group)| parse_insert_clause(&group, span))
        .collect()
}

/// `buildInsertValueHints`: the hint positions of parsed clauses; a clause without a column list
/// takes `resolve(table, schema, database)`.
pub fn build_insert_value_hints(
    clauses: &[InsertValuesClause],
    resolve: &dyn Fn(&str, Option<&str>, Option<&str>) -> Option<Vec<String>>,
) -> Vec<InsertValueHint> {
    let mut hints = Vec::new();
    for clause in clauses {
        let columns = clause
            .columns
            .clone()
            .or_else(|| resolve(&clause.table, clause.schema.as_deref(), clause.database.as_deref()));
        let Some(columns) = columns.filter(|columns| !columns.is_empty()) else { continue };
        for row in &clause.rows {
            let count = row.len().min(columns.len());
            for index in 0..count {
                let column = &columns[index];
                if column.is_empty() {
                    continue;
                }
                hints.push(InsertValueHint { from: row[index], column: column.clone() });
            }
        }
    }
    hints
}

/// `parseInsertValueHints(sql, options)`.
pub fn parse_insert_value_hints(
    sql: &str,
    resolve: &dyn Fn(&str, Option<&str>, Option<&str>) -> Option<Vec<String>>,
) -> Vec<InsertValueHint> {
    build_insert_value_hints(&parse_insert_values_clauses(sql, "mysql"), resolve)
}

/// `parseInsertValueHintsAtCursor`: the hints of the statement containing `cursor` only.
pub fn parse_insert_value_hints_at_cursor(
    sql: &str,
    cursor: usize,
    resolve: &dyn Fn(&str, Option<&str>, Option<&str>) -> Option<Vec<String>>,
) -> Vec<InsertValueHint> {
    let all = tokens::tokenize(sql, "mysql", TokenizeOptions::default());
    let span = tokens::find_active_statement_span(sql, &all, cursor);
    let in_span: Vec<Token> =
        all.into_iter().filter(|item| item.span.end > span.start && item.span.start < span.end).collect();
    match parse_insert_clause(&significant(&in_span), span) {
        Some(clause) => build_insert_value_hints(&[clause], resolve),
        None => Vec::new(),
    }
}

/// `insertValueHintsNeedTableColumns`: the clauses with no column list.
pub fn insert_value_hints_need_table_columns(sql: &str) -> Vec<InsertValuesClause> {
    parse_insert_values_clauses(sql, "mysql").into_iter().filter(|clause| clause.columns.is_none()).collect()
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// `findEnclosingDollarQuoteStart`: when `position` sits inside an unclosed `$tag$ ...` body, the
/// offset of the opening tag.
pub fn find_enclosing_dollar_quote_start(sql: &str, position: usize) -> Option<usize> {
    let end = floor_boundary(sql, position);
    let mut open: Option<(&str, usize)> = None;
    let mut index = 0;
    while index < end {
        if sql.as_bytes()[index] == b'$' {
            if let Some(marker) = match_dollar_quote_tag(sql, index) {
                match open {
                    None => open = Some((marker, index)),
                    Some((tag, _)) if tag == marker => open = None,
                    _ => {}
                }
                index += marker.len();
                continue;
            }
        }
        index += 1;
    }
    open.map(|(_, at)| at)
}

/// `parseClausesNearView`: the clauses of the statements around the interest ranges, parsed from
/// bounded slices (the script is never tokenized whole).
pub fn parse_clauses_near(sql: &str, ranges: &[Range<usize>], dialect_id: &str) -> Vec<InsertValuesClause> {
    let mut clauses = Vec::new();
    let mut seen_starts = BTreeSet::new();
    for range in ranges {
        let range_from = floor_boundary(sql, range.start);
        let range_to = floor_boundary(sql, range.end.max(range.start));
        let mut slice_from = floor_boundary(sql, range_from.saturating_sub(SLICE_PAD));
        let slice_to = floor_boundary(sql, (range_to + SLICE_PAD).min(sql.len()));
        // A cursor inside a PostgreSQL dollar-quoted body: start the slice past the opening tag.
        if slice_to > slice_from && sql[slice_from..slice_to].contains('$') {
            let probe = floor_boundary(sql, range_from.max(range_to));
            let start = find_enclosing_dollar_quote_start(sql, probe)
                .or_else(|| find_enclosing_dollar_quote_start(sql, range_from));
            if let Some(start) = start {
                if let Some(tag) = match_dollar_quote_tag(sql, start) {
                    slice_from = floor_boundary(sql, slice_from.max(start + tag.len()));
                }
            }
        }
        if slice_to <= slice_from {
            continue;
        }
        let slice = &sql[slice_from..slice_to];
        let window = expand_to_statement_window(
            slice,
            range_from.saturating_sub(slice_from),
            range_to.saturating_sub(slice_from),
            dialect_id,
        );
        if window.to <= window.from {
            continue;
        }
        let abs_start = slice_from + window.from;
        if !seen_starts.insert(abs_start) {
            continue;
        }
        let statement = &slice[window.from..window.to];
        // A cheap reject: no INSERT word, nothing to tokenize.
        if !contains_insert_word(statement) {
            continue;
        }
        for clause in parse_insert_values_clauses(statement, dialect_id) {
            clauses.push(shift_clause(clause, abs_start));
        }
    }
    clauses
}

/// `/\binsert\b/i`.
fn contains_insert_word(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    lower.match_indices("insert").any(|(at, _)| {
        let before_ok = at == 0 || !is_word(bytes[at - 1]);
        let after = at + "insert".len();
        before_ok && (after >= bytes.len() || !is_word(bytes[after]))
    })
}

/// The cache key of a table's columns for hints (`insertHintCacheKey`, QE:2634).
pub fn insert_hint_cache_key(table: &str, schema: Option<&str>, database: Option<&str>) -> String {
    match (database, schema) {
        (Some(database), Some(schema)) => format!("{database}.{schema}.{table}"),
        (Some(database), None) => format!("{database}.{table}"),
        (None, Some(schema)) => format!("{schema}.{table}"),
        (None, None) => table.to_string(),
    }
}

/// The columns of `table` in a completion snapshot, if it has them (the sync cache lookup of
/// `getInsertValueHintTableColumns`, QE:2649): a qualified name by its `schema.table` key, a bare
/// one by its own key or the current schema's.
pub fn snapshot_table_columns(
    schema: &SchemaSnapshot,
    table: &str,
    table_schema: Option<&str>,
    database: Option<&str>,
) -> Option<Vec<String>> {
    let mut keys = vec![insert_hint_cache_key(table, table_schema, database)];
    if table_schema.is_none() && database.is_none() {
        if let Some(current) = schema.current_schema.as_deref().filter(|s| !s.is_empty()) {
            keys.push(format!("{current}.{table}"));
        }
    }
    keys.iter()
        .find_map(|key| schema.columns_by_table.get(key))
        .map(|columns| columns.iter().map(|c| c.name.clone()).collect())
}

/// `insert_value_hints(sql, cursor_window, schema, db)` (Task 7 brief): the `(offset, column)`
/// pairs for the statements around `window`, columns from the INSERT's own list or `schema`.
pub fn insert_value_hints(
    sql: &str,
    window: Range<usize>,
    schema: &SchemaSnapshot,
    db: Option<DatabaseType>,
) -> Vec<(usize, String)> {
    insert_value_hints_in_ranges(sql, &[window], db, &|table, table_schema, database| {
        snapshot_table_columns(schema, table, table_schema, database)
    })
}

/// [`insert_value_hints`] over several interest ranges and any column resolver (the editor merges
/// its loaded columns with the snapshot).
pub fn insert_value_hints_in_ranges(
    sql: &str,
    ranges: &[Range<usize>],
    db: Option<DatabaseType>,
    resolve: &dyn Fn(&str, Option<&str>, Option<&str>) -> Option<Vec<String>>,
) -> Vec<(usize, String)> {
    let dialect = resolve_dialect_id(db.map(database_type_name), None);
    let clauses = parse_clauses_near(sql, ranges, dialect);
    build_insert_value_hints(&clauses, resolve).into_iter().map(|hint| (hint.from, hint.column)).collect()
}

/// `decorationsForHints`: sorted by offset then column name, one hint per offset.
pub fn dedupe_hints(hints: &[(usize, String)]) -> Vec<(usize, String)> {
    let mut sorted = hints.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| js_locale_compare(&a.1, &b.1)));
    let mut seen = BTreeSet::new();
    sorted.into_iter().filter(|(from, _)| seen.insert(*from)).collect()
}

/// `String.prototype.localeCompare` approximated by a case-insensitive comparison first.
fn js_locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| b.cmp(a))
}

/// `supportsInsertValueHints` (`codemirrorInsertValueHints.ts:72`).
pub fn supports_insert_value_hints(database_type: Option<&str>) -> bool {
    !matches!(
        database_type,
        Some("redis" | "mongodb" | "elasticsearch" | "easysearch" | "meilisearch" | "victoriametrics")
    )
}

/// The SQL Server rule of `insertValueHintColumnNames`: positional VALUES only map writable columns.
pub fn sqlserver_writable(is_identity: bool, is_computed: bool, is_hidden: bool, generated_always_type: i32) -> bool {
    !is_identity && !is_computed && !is_hidden && generated_always_type == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_columns(_: &str, _: Option<&str>, _: Option<&str>) -> Option<Vec<String>> {
        None
    }

    fn hints(sql: &str) -> Vec<(usize, String)> {
        parse_insert_value_hints(sql, &no_columns).into_iter().map(|h| (h.from, h.column)).collect()
    }

    #[test]
    fn explicit_columns_hint_each_value() {
        let sql = "INSERT INTO orders (id, status) VALUES (1, 'open')";
        assert_eq!(hints(sql), vec![(40, "id".to_string()), (43, "status".to_string())]);
    }

    #[test]
    fn table_columns_fill_a_missing_list() {
        let sql = "INSERT INTO orders VALUES (1, 2)";
        let resolve = |table: &str, _: Option<&str>, _: Option<&str>| {
            (table == "orders").then(|| vec!["a".to_string(), "b".to_string(), "c".to_string()])
        };
        let found = parse_insert_value_hints(sql, &resolve);
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].column, "b");
        assert!(hints(sql).is_empty());
    }

    #[test]
    fn select_projection_and_wildcard() {
        assert_eq!(hints("INSERT INTO t (a, b) SELECT x, y FROM s").len(), 2);
        assert!(hints("INSERT INTO t (a, b) SELECT * FROM s").is_empty());
        assert!(hints("INSERT INTO t (a, b) SELECT s.* FROM s").is_empty());
    }

    #[test]
    fn multi_row_and_nested_calls() {
        let sql = "INSERT INTO t (a, b) VALUES (1, f(2, 3)), (4, 5)";
        let found = hints(sql);
        assert_eq!(found.len(), 4);
        assert_eq!(found[3].1, "b");
    }

    #[test]
    fn qualified_names_split_into_parts() {
        let clauses = parse_insert_values_clauses("INSERT INTO db.sch.t VALUES (1)", "postgres");
        assert_eq!(clauses[0].database.as_deref(), Some("db"));
        assert_eq!(clauses[0].schema.as_deref(), Some("sch"));
        assert_eq!(clauses[0].table, "t");
    }

    #[test]
    fn only_the_statement_around_the_window_is_parsed() {
        let sql = "INSERT INTO a (x) VALUES (1); INSERT INTO b (y) VALUES (2)";
        let at = sql.rfind("INSERT").unwrap();
        let found = insert_value_hints(sql, at + 3..at + 3, &SchemaSnapshot::default(), None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, "y");
    }

    #[test]
    fn a_window_inside_a_dollar_quoted_body_starts_past_the_tag() {
        let sql = "CREATE FUNCTION f() AS $$ INSERT INTO t (a) VALUES (1); $$";
        let at = sql.find("VALUES").unwrap();
        let clauses = parse_clauses_near(sql, &[at..at], "postgres");
        assert_eq!(clauses.len(), 1);
    }

    #[test]
    fn nosql_types_have_no_hints() {
        assert!(!supports_insert_value_hints(Some("redis")));
        assert!(supports_insert_value_hints(Some("mysql")));
        assert!(supports_insert_value_hints(None));
    }

    #[test]
    fn one_hint_per_offset_in_name_order() {
        let both = vec![(5, "b".to_string()), (5, "a".to_string()), (2, "z".to_string())];
        assert_eq!(dedupe_hints(&both), vec![(2, "z".to_string()), (5, "a".to_string())]);
    }
}
