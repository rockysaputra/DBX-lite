//! SQL intention actions (`Shift+Mod+Enter`): a port of `lib/editor/sqlIntentionActions.ts`.
//!
//! - `expand_wildcard`: `*` in a SELECT list becomes the column list of its tables;
//! - `qualify_identifier`: `id` becomes `o.id` (one action per candidate table when the owner is
//!   ambiguous, labelled `alias.column`);
//! - `unqualify_identifier`: `o.id` becomes `id` unless that is ambiguous;
//! - `batch_qualify_identifiers`: with a selection, every unqualified identifier in it.
//!
//! Offsets are byte offsets (Vue: UTF-16 units; they agree on ASCII).

use std::collections::{HashMap, HashSet};

use dbx_core::models::connection::DatabaseType;

use crate::grid::copy_column_names_dialog::supports_column_name_quoting;
use crate::query::target::quote_table_identifier;
use crate::sql::completion::parse_database_type;
use crate::sql::semantic::references::resolve_navigation_target as resolve_semantic_navigation_target;
use crate::sql::semantic::{build_model, CursorIntent, CursorKind, Model, RowSource, RowSourceKind};
use crate::sql::tokens::{unquote_identifier, Span, Token, TokenKind};

/// `IntentionAction["kind"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentionKind {
    ExpandWildcard,
    QualifyIdentifier,
    UnqualifyIdentifier,
    BatchQualifyIdentifiers,
}

impl IntentionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            IntentionKind::ExpandWildcard => "expand_wildcard",
            IntentionKind::QualifyIdentifier => "qualify_identifier",
            IntentionKind::UnqualifyIdentifier => "unqualify_identifier",
            IntentionKind::BatchQualifyIdentifiers => "batch_qualify_identifiers",
        }
    }

    /// The menu label key (`getIntentionActionLabel`, QE:465). The en strings live under
    /// `settings.` (Vue calls `t("intentionExpandWildcard")` without the namespace).
    pub fn label_key(self) -> &'static str {
        match self {
            IntentionKind::ExpandWildcard => "settings.intentionExpandWildcard",
            IntentionKind::QualifyIdentifier => "settings.intentionQualifyIdentifier",
            IntentionKind::UnqualifyIdentifier => "settings.intentionUnqualifyIdentifier",
            IntentionKind::BatchQualifyIdentifiers => "settings.intentionBatchQualifyIdentifiers",
        }
    }
}

/// `IntentionAction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentionAction {
    pub kind: IntentionKind,
    pub span: Span,
    pub replacement: String,
    /// `batch_qualify_identifiers`: one replacement per identifier, in document order.
    pub replacements: Option<Vec<(Span, String)>>,
    /// A custom label (`Qualify with su` cases: `alias.column`).
    pub label: Option<String>,
}

/// `IntentionActionContext`.
#[derive(Debug, Clone)]
pub struct IntentionContext<'a> {
    pub sql: &'a str,
    pub cursor: usize,
    pub database_type: Option<&'a str>,
    /// QE `sqlBehaviorDialect()`.
    pub dialect: Option<&'a str>,
    /// A non-empty selection runs the batch qualifier.
    pub selection: Option<std::ops::Range<usize>>,
}

const SQL_KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "in",
    "exists",
    "between",
    "like",
    "is",
    "null",
    "as",
    "on",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "cross",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "offset",
    "union",
    "all",
    "distinct",
    "case",
    "when",
    "then",
    "else",
    "end",
    "asc",
    "desc",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "drop",
    "alter",
    "add",
    "column",
    "primary",
    "key",
    "foreign",
    "references",
    "default",
    "constraint",
    "unique",
    "index",
    "with",
    "recursive",
    "returning",
    "intersect",
    "except",
    "using",
    "natural",
    "lateral",
    "window",
    "over",
    "partition",
];

fn db_of(database_type: Option<&str>) -> Option<DatabaseType> {
    database_type.and_then(parse_database_type)
}

/// `quote ? quoteTableIdentifier(databaseType, name) : name` with `supportsColumnNameQuoting`.
fn quoted(database_type: Option<&str>, name: &str) -> String {
    let db = db_of(database_type);
    if supports_column_name_quoting(db) {
        quote_table_identifier(db, name)
    } else {
        name.to_string()
    }
}

/// `analyzeIntentionActions(ctx)`.
pub fn intention_actions(ctx: &IntentionContext) -> Vec<IntentionAction> {
    if let Some(selection) = ctx.selection.as_ref().filter(|selection| selection.start < selection.end) {
        return batch_qualify_actions(ctx, selection.clone());
    }
    let model = build_model(ctx.sql, ctx.cursor, ctx.database_type, ctx.dialect);
    let intent = model.cursor_intent.clone();
    match intent.kind {
        CursorKind::Star => expand_wildcard_actions(&model, &intent),
        CursorKind::Column
        | CursorKind::AliasColumn
        | CursorKind::UpdateColumn
        | CursorKind::InsertColumn
        | CursorKind::JoinCondition => qualifier_actions(&model, intent, ctx.sql, ctx.database_type),
        CursorKind::Keyword
            if !intent.qualifier_parts.is_empty() || intent.replacement_range.start < intent.replacement_range.end =>
        {
            qualifier_actions(&model, intent, ctx.sql, ctx.database_type)
        }
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------------
// Expand wildcard
// ---------------------------------------------------------------------------------------------

fn is_table_or_cte(source: &RowSource) -> bool {
    matches!(source.kind, RowSourceKind::Table | RowSourceKind::Cte)
}

/// `findSelectScopeForCursor`: the model's scope when the replacement starts in its SELECT list.
fn select_scope_holds(model: &Model, intent: &CursorIntent) -> bool {
    let spans = &model.clause_spans;
    let Some(select) = spans.select else { return false };
    let next = spans.from.or(spans.where_).or(spans.having).or(spans.group_by).or(spans.order_by).or(spans.limit);
    let end = next.map_or(usize::MAX, |span| span.start);
    intent.replacement_range.start >= select.start && intent.replacement_range.start < end
}

fn expand_wildcard_actions(model: &Model, intent: &CursorIntent) -> Vec<IntentionAction> {
    if !select_scope_holds(model, intent) || !model.row_sources.iter().any(is_table_or_cte) {
        return Vec::new();
    }
    vec![IntentionAction {
        kind: IntentionKind::ExpandWildcard,
        span: intent.replacement_range,
        replacement: String::new(),
        replacements: None,
        label: None,
    }]
}

/// `prepareExpandWildcardContext(sql, cursor, databaseType, dialect)`: the tables behind the `*` at
/// the caret and the `*`'s span.
pub fn prepare_expand_wildcard_context(
    sql: &str,
    cursor: usize,
    database_type: Option<&str>,
    dialect: Option<&str>,
) -> Option<(Vec<RowSource>, Span)> {
    let model = build_model(sql, cursor, database_type, dialect);
    let intent = &model.cursor_intent;
    if intent.kind != CursorKind::Star || !select_scope_holds(&model, intent) {
        return None;
    }
    let sources: Vec<RowSource> = model.row_sources.iter().filter(|source| is_table_or_cte(source)).cloned().collect();
    if sources.is_empty() {
        return None;
    }
    let range = intent.replacement_range;
    let star = if range.start == range.end { Span::new(range.start, range.end + 1) } else { range };
    Some((sources, star))
}

/// `buildExpandWildcardReplacement(databaseType, rowSources, fetchColumns)`: the column lists,
/// qualified by alias (or name) when there are several sources. `None` when a source's columns
/// cannot be had (Vue's metadata load throws and nothing is inserted).
pub fn build_expand_wildcard_replacement(
    database_type: Option<&str>,
    sources: &[RowSource],
    mut columns_for: impl FnMut(&RowSource) -> Option<Vec<String>>,
) -> Option<String> {
    let quote = supports_column_name_quoting(db_of(database_type));
    let mut all = Vec::new();
    for source in sources {
        let columns = columns_for(source)?;
        let raw = source.alias.as_deref().unwrap_or(&source.name);
        let qualifier = if quote { quote_table_identifier(db_of(database_type), raw) } else { raw.to_string() };
        for column in columns {
            let column = if quote { quote_table_identifier(db_of(database_type), &column) } else { column };
            all.push(if sources.len() > 1 { format!("{qualifier}.{column}") } else { column });
        }
    }
    Some(all.join(", "))
}

// ---------------------------------------------------------------------------------------------
// Batch qualify
// ---------------------------------------------------------------------------------------------

struct SelectionToken {
    start: usize,
    end: usize,
    text: String,
    qualified: bool,
}

fn batch_qualify_actions(ctx: &IntentionContext, selection: std::ops::Range<usize>) -> Vec<IntentionAction> {
    let db = ctx.database_type;
    let model = build_model(ctx.sql, selection.start, db, ctx.dialect);
    let table_sources: Vec<&RowSource> = model.row_sources.iter().filter(|source| is_table_or_cte(source)).collect();
    let multi = table_sources.len() > 1;
    let single = if multi {
        None
    } else {
        let Some(target) = resolve_target(&model, &model.cursor_intent, None) else { return Vec::new() };
        Some(quoted(db, target.alias.as_deref().unwrap_or(&target.name)))
    };
    let Some(selected) = ctx.sql.get(selection.clone()) else { return Vec::new() };
    let tokens = tokenize_selection_identifiers(selected, db);
    let alias_names = projection_alias_names(&model);
    let qualifier_map = multi.then(|| column_qualifier_map(&model));
    let mut replacements = Vec::new();
    for token in tokens {
        let lower = token.text.to_lowercase();
        if token.qualified || SQL_KEYWORDS.contains(&lower.as_str()) || alias_names.contains(&lower) {
            continue;
        }
        let qualifier = match &single {
            Some(single) => single.clone(),
            None => {
                let token_model = build_model(ctx.sql, selection.start + token.start, db, ctx.dialect);
                let Some(target) = resolve_target(&token_model, &token_model.cursor_intent, qualifier_map.as_ref())
                else {
                    continue;
                };
                quoted(db, target.alias.as_deref().unwrap_or(&target.name))
            }
        };
        replacements.push((
            Span::new(selection.start + token.start, selection.start + token.end),
            format!("{qualifier}.{}", quoted(db, &token.text)),
        ));
    }
    if replacements.is_empty() {
        return Vec::new();
    }
    vec![IntentionAction {
        kind: IntentionKind::BatchQualifyIdentifiers,
        span: Span::new(selection.start, selection.end),
        replacement: String::new(),
        replacements: Some(replacements),
        label: None,
    }]
}

/// `usesDoubleQuoteIdentifier`: PostgreSQL / Oracle style; MySQL and SQL Server read `"` as a string.
fn uses_double_quote_identifier(database_type: Option<&str>) -> bool {
    match db_of(database_type) {
        None if database_type.is_none() => true,
        db => quote_table_identifier(db, "x").starts_with('"'),
    }
}

fn char_at(text: &str, index: usize) -> Option<char> {
    text.get(index..).and_then(|rest| rest.chars().next())
}

/// `readIdentifierPart`: an identifier part (quotes removed) and where it ends.
fn read_identifier_part(text: &str, start: usize, double_quote_is_identifier: bool) -> Option<(String, usize)> {
    let c = char_at(text, start)?;
    let closed_by = |close: char| {
        text[start + 1..].find(close).map(|at| (text[start + 1..start + 1 + at].to_string(), start + 1 + at + 1))
    };
    match c {
        '`' => closed_by('`'),
        '"' if double_quote_is_identifier => closed_by('"'),
        '[' => closed_by(']'),
        c if c.is_ascii_alphabetic() || c == '_' => {
            let end = text[start..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
                .map_or(text.len(), |at| start + at);
            Some((text[start..end].to_string(), end))
        }
        _ => None,
    }
}

/// `tokenizeSelectionIdentifiers`: standalone identifiers of the selection, skipping comments and
/// string literals.
fn tokenize_selection_identifiers(text: &str, database_type: Option<&str>) -> Vec<SelectionToken> {
    let mut tokens = Vec::new();
    let double_quote_is_identifier = uses_double_quote_identifier(database_type);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < text.len() {
        let Some(c) = char_at(text, i) else { break };
        let next = bytes.get(i + 1).copied();
        if c == '-' && next == Some(b'-') {
            i = text[i..].find('\n').map_or(text.len(), |at| i + at + 1);
            continue;
        }
        if c == '/' && next == Some(b'*') {
            i = text[i + 2..].find("*/").map_or(text.len(), |at| i + 2 + at + 2);
            continue;
        }
        if c == '\'' {
            i += 1;
            while i < text.len() {
                if bytes[i] == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == '"' && !double_quote_is_identifier {
            i = text[i + 1..].find('"').map_or(text.len(), |at| i + 1 + at + 1);
            continue;
        }
        if crate::sql::tokens::is_js_space(c) || matches!(c, ',' | '(' | ')' | ';' | '*' | '+' | '-' | '/' | '=') {
            i += c.len_utf8();
            continue;
        }
        let start = i;
        let mut parts = Vec::new();
        let mut qualified = false;
        while i < text.len() {
            let Some((part, end)) = read_identifier_part(text, i, double_quote_is_identifier) else { break };
            parts.push(part);
            i = end;
            if bytes.get(i) == Some(&b'.') {
                qualified = true;
                i += 1;
                continue;
            }
            break;
        }
        match parts.last() {
            Some(last) => {
                if !last.is_empty() {
                    tokens.push(SelectionToken { start, end: i, text: last.clone(), qualified });
                }
            }
            None => i += c.len_utf8(),
        }
    }
    tokens
}

/// `collectProjectionAliasNames`.
fn projection_alias_names(model: &Model) -> HashSet<String> {
    model
        .projections
        .iter()
        .filter_map(|projection| projection.alias.as_ref())
        .map(|alias| alias.to_lowercase())
        .collect()
}

/// `collectTableAliasNames`.
fn table_alias_names(model: &Model) -> HashSet<String> {
    let mut names = HashSet::new();
    for source in &model.row_sources {
        if let Some(alias) = &source.alias {
            names.insert(alias.to_lowercase());
        }
        names.insert(source.name.to_lowercase());
    }
    names
}

fn normalize_token(token: &Token) -> String {
    unquote_identifier(token).to_lowercase()
}

/// `extractQualifier`: `schema.table` for a three-part name, else the qualifier.
fn extract_qualifier(tokens: &[Token], i: usize) -> String {
    if i >= 2 && tokens[i - 1].text == "." && tokens[i - 2].is_identifier() {
        return format!("{}.{}", normalize_token(&tokens[i - 2]), normalize_token(&tokens[i]));
    }
    normalize_token(&tokens[i])
}

fn qualified_pairs(tokens: &[Token]) -> impl Iterator<Item = usize> + '_ {
    (0..tokens.len().saturating_sub(2))
        .filter(|&i| tokens[i].is_identifier() && tokens[i + 1].text == "." && tokens[i + 2].is_identifier())
}

/// `collectColumnQualifiers`.
fn column_qualifiers(model: &Model, column: &str) -> HashSet<String> {
    let target = column.to_lowercase();
    qualified_pairs(&model.tokens)
        .filter(|&i| normalize_token(&model.tokens[i + 2]) == target)
        .map(|i| extract_qualifier(&model.tokens, i))
        .collect()
}

/// `buildColumnQualifierMap`.
fn column_qualifier_map(model: &Model) -> HashMap<String, HashSet<String>> {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    for i in qualified_pairs(&model.tokens) {
        map.entry(normalize_token(&model.tokens[i + 2])).or_default().insert(extract_qualifier(&model.tokens, i));
    }
    map
}

/// `isColumnAmbiguous`.
fn is_column_ambiguous(model: &Model, column: &str) -> bool {
    let target = column.to_lowercase();
    let with_column = model
        .row_sources
        .iter()
        .filter(|source| {
            source.columns.as_ref().is_some_and(|columns| columns.iter().any(|c| c.to_lowercase() == target))
        })
        .count();
    with_column >= 2 || column_qualifiers(model, column).len() >= 2
}

// ---------------------------------------------------------------------------------------------
// Qualify / unqualify
// ---------------------------------------------------------------------------------------------

/// `findFullIdentifierToken`: the whole identifier when the caret is inside it.
fn full_identifier_token(model: &Model, range: Span) -> Option<(String, Span)> {
    model
        .tokens
        .iter()
        .find(|token| token.is_identifier() && token.span.start == range.start && token.span.end > range.end)
        .map(|token| (unquote_identifier(token), token.span))
}

/// `splitQualifiedIdentifier`.
fn split_qualified_identifier(text: &str, database_type: Option<&str>) -> Vec<String> {
    let double_quote_is_identifier = uses_double_quote_identifier(database_type);
    let mut parts = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let Some((part, end)) = read_identifier_part(text, i, double_quote_is_identifier) else {
            i += char_at(text, i).map_or(1, char::len_utf8);
            continue;
        };
        parts.push(part);
        i = end;
        if text.as_bytes().get(i) == Some(&b'.') {
            i += 1;
            continue;
        }
        break;
    }
    parts.retain(|part| !part.is_empty());
    parts
}

fn qualifier_actions(
    model: &Model,
    mut intent: CursorIntent,
    sql: &str,
    database_type: Option<&str>,
) -> Vec<IntentionAction> {
    if let Some((prefix, range)) = full_identifier_token(model, intent.replacement_range) {
        intent.prefix = prefix;
        intent.replacement_range = range;
    }
    let mut parts = intent.qualifier_parts.clone();
    if !intent.prefix.is_empty() {
        parts.push(intent.prefix.clone());
    }
    let range = intent.replacement_range;
    if parts.is_empty() && range.start < range.end {
        if let Some(text) = sql.get(range.start..range.end).filter(|text| !text.is_empty()) {
            parts = split_qualified_identifier(text, database_type);
        }
    }
    let Some(last) = parts.last().cloned() else { return Vec::new() };
    let last_lower = last.to_lowercase();
    if projection_alias_names(model).contains(&last_lower) || table_alias_names(model).contains(&last_lower) {
        return Vec::new();
    }
    let is_qualified = !intent.qualifier_parts.is_empty() || parts.len() > 1;
    if is_qualified {
        if is_column_ambiguous(model, &last) {
            return Vec::new();
        }
        let span = if intent.qualifier_parts.is_empty() { range } else { qualified_span(model, range) };
        return vec![IntentionAction {
            kind: IntentionKind::UnqualifyIdentifier,
            span,
            replacement: quoted(database_type, &last),
            replacements: None,
            label: None,
        }];
    }
    let column = quoted(database_type, &last);
    if let Some(target) = resolve_target(model, &intent, None) {
        let qualifier = quoted(database_type, target.alias.as_deref().unwrap_or(&target.name));
        return vec![IntentionAction {
            kind: IntentionKind::QualifyIdentifier,
            span: range,
            replacement: format!("{qualifier}.{column}"),
            replacements: None,
            label: None,
        }];
    }
    // Several tables and no way to tell: one action per candidate.
    let mut actions = Vec::new();
    if scope_holds(model, range.start) {
        let sources: Vec<&RowSource> = model.row_sources.iter().filter(|source| is_table_or_cte(source)).collect();
        if sources.len() > 1 {
            for source in sources {
                let name = source.alias.as_deref().unwrap_or(&source.name);
                actions.push(IntentionAction {
                    kind: IntentionKind::QualifyIdentifier,
                    span: range,
                    replacement: format!("{}.{column}", quoted(database_type, name)),
                    replacements: None,
                    label: Some(format!("{name}.{last}")),
                });
            }
        }
    }
    actions
}

/// The unqualify span grows over `qualifier.` (and `schema.`) before the column.
fn qualified_span(model: &Model, range: Span) -> Span {
    let tokens = &model.tokens;
    let skipped = |token: &Token| matches!(token.kind, TokenKind::Comment | TokenKind::String);
    let mut span = range;
    let Some(mut ti) = tokens.iter().rposition(|token| token.span.end <= range.start && !skipped(token)) else {
        return span;
    };
    if tokens[ti].text != "." {
        return span;
    }
    let Some(next) = ti.checked_sub(1) else { return span };
    ti = next;
    loop {
        let token = &tokens[ti];
        if skipped(token) {
            match ti.checked_sub(1) {
                Some(next) => {
                    ti = next;
                    continue;
                }
                None => break,
            }
        }
        if matches!(token.kind, TokenKind::Word | TokenKind::QuotedIdentifier) {
            span = Span::new(token.span.start, range.end);
            if ti >= 2 && tokens[ti - 1].text == "." {
                ti -= 2;
                continue;
            }
        }
        break;
    }
    span
}

/// `findScopeContainingCursor`: the model's one scope, when it has sources and holds `cursor`.
fn scope_holds(model: &Model, cursor: usize) -> bool {
    if model.row_sources.is_empty() {
        return false;
    }
    let span = model.statement.span;
    if cursor >= span.start && cursor <= span.end {
        return true;
    }
    let spans = &model.clause_spans;
    [spans.select, spans.from, spans.where_, spans.having, spans.group_by, spans.order_by, spans.limit]
        .into_iter()
        .flatten()
        .any(|span| cursor >= span.start && cursor <= span.end)
}

struct Target {
    name: String,
    alias: Option<String>,
}

/// `resolveNavigationTarget(model, cursorIntent, qualifierMap)`.
fn resolve_target(
    model: &Model,
    intent: &CursorIntent,
    qualifier_map: Option<&HashMap<String, HashSet<String>>>,
) -> Option<Target> {
    if let Some(id) = &intent.target_source_id {
        if let Some(source) = model.row_sources.iter().find(|source| source.id == *id) {
            return Some(Target { name: source.name.clone(), alias: source.alias.clone() });
        }
    }
    if let Some(target) = resolve_semantic_navigation_target(model, &intent.qualifier_parts) {
        return Some(Target { name: target.name, alias: target.alias });
    }
    if !scope_holds(model, intent.replacement_range.start) {
        return None;
    }
    let sources: Vec<&RowSource> = model.row_sources.iter().filter(|source| is_table_or_cte(source)).collect();
    if sources.len() == 1 {
        return Some(Target { name: sources[0].name.clone(), alias: sources[0].alias.clone() });
    }
    if intent.prefix.is_empty() || sources.len() <= 1 {
        return None;
    }
    let qualifiers = qualifier_map
        .and_then(|map| map.get(&intent.prefix.to_lowercase()).cloned())
        .unwrap_or_else(|| column_qualifiers(model, &intent.prefix));
    if qualifiers.len() != 1 {
        return None;
    }
    let qualifier = qualifiers.into_iter().next()?;
    let source = sources.iter().find(|source| {
        let alias = source.alias.as_ref().map(|alias| alias.to_lowercase());
        let name = source.name.to_lowercase();
        if alias.as_deref() == Some(qualifier.as_str()) || name == qualifier {
            return true;
        }
        match qualifier.find('.').filter(|&dot| dot > 0) {
            Some(dot) => {
                let table = &qualifier[dot + 1..];
                alias.as_deref() == Some(table) || name == table
            }
            None => false,
        }
    })?;
    Some(Target { name: source.name.clone(), alias: source.alias.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions(sql_with_caret: &str, db: Option<&str>) -> Vec<IntentionAction> {
        let cursor = sql_with_caret.find('|').expect("caret");
        let sql = sql_with_caret.replace('|', "");
        intention_actions(&IntentionContext { sql: &sql, cursor, database_type: db, dialect: None, selection: None })
    }

    #[test]
    fn qualifies_an_unqualified_column() {
        let list = actions("SELECT id| FROM orders o", Some("mysql"));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].kind, IntentionKind::QualifyIdentifier);
        assert_eq!(list[0].replacement, "`o`.`id`");
        assert_eq!(list[0].span, Span::new(7, 9));
    }

    #[test]
    fn unqualifies_a_qualified_column() {
        let list = actions("SELECT o.id| FROM orders o", Some("postgres"));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].kind, IntentionKind::UnqualifyIdentifier);
        assert_eq!(list[0].replacement, "\"id\"");
        assert_eq!(list[0].span, Span::new(7, 11));
    }

    #[test]
    fn star_offers_expand() {
        let list = actions("SELECT *| FROM orders", Some("postgres"));
        assert_eq!(list.iter().map(|a| a.kind).collect::<Vec<_>>(), [IntentionKind::ExpandWildcard]);
        let (sources, star) =
            prepare_expand_wildcard_context("SELECT * FROM orders o JOIN customers c ON 1=1", 8, Some("mysql"), None)
                .expect("context");
        assert_eq!(star, Span::new(7, 8));
        let replacement = build_expand_wildcard_replacement(Some("mysql"), &sources, |source| {
            Some(if source.name == "orders" { vec!["id".into()] } else { vec!["name".into()] })
        });
        assert_eq!(replacement.as_deref(), Some("`o`.`id`, `c`.`name`"));
        assert_eq!(build_expand_wildcard_replacement(Some("mysql"), &sources, |_| None), None);
    }

    #[test]
    fn batch_qualifies_the_selection() {
        let sql = "SELECT id, name, total FROM orders o";
        let list = intention_actions(&IntentionContext {
            sql,
            cursor: 22,
            database_type: Some("postgres"),
            dialect: None,
            // `id, name, total`: 7..22 (the selected text alone is tokenized).
            selection: Some(7..22),
        });
        assert_eq!(list.len(), 1);
        let replacements: Vec<&str> =
            list[0].replacements.as_ref().unwrap().iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(replacements, ["\"o\".\"id\"", "\"o\".\"name\"", "\"o\".\"total\""]);
    }

    #[test]
    fn table_alias_is_not_a_column() {
        assert!(actions("SELECT id FROM orders| o", Some("mysql")).is_empty());
    }
}
