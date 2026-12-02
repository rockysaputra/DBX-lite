//! The SQL semantic model: a port of `lib/sql/semantic/model.ts` (`buildSqlSemanticModel`) and the
//! model readers of `lib/sql/semantic/completion.ts`. Built from one statement window only.

use std::cell::RefCell;
use std::collections::HashSet;

use crate::sql::tokens::{
    self, find_active_statement_span, is_identifier, is_suppressed_context, unquote_identifier, Dialect,
    QualifierContext, Span, Token, TokenKind, TokenizeOptions,
};

const TABLE_INTRODUCERS: &[&str] = &["from", "join", "straight_join", "update", "into", "using", "apply"];
const TABLE_FUNCTION_NAMES: &[&str] =
    &["table", "xmltable", "json_table", "the", "read_csv", "read_parquet", "read_json", "unnest"];
const JOIN_MODIFIERS: &[&str] = &["left", "right", "inner", "outer", "cross", "full", "natural"];
const CLAUSE_BOUNDARIES: &[&str] = &[
    "where",
    "group",
    "having",
    "order",
    "limit",
    "offset",
    "union",
    "intersect",
    "except",
    "on",
    "set",
    "values",
    "returning",
];
const FROM_CLAUSE_EXTRA: &[&str] = &["window", "qualify", "fetch", "for", "connect", "start", "model"];
const ALIAS_EXTRA: &[&str] = &[
    "on",
    "join",
    "straight_join",
    "left",
    "right",
    "inner",
    "outer",
    "cross",
    "full",
    "natural",
    "as",
    "select",
    "from",
    "with",
];
const TABLE_TARGET_MODIFIERS: &[&str] = &["lateral", "only"];
const TABLE_FUNCTION_INTRODUCERS: &[&str] = &["from", "join", "straight_join", "apply"];
const TOP_LEVEL_STATEMENT_WORDS: &[&str] = &[
    "select", "insert", "delete", "merge", "create", "alter", "drop", "truncate", "call", "exec", "execute", "grant",
    "revoke",
];
const SQLSERVER_DEFAULT_SCHEMA: &str = "dbo";
const SQLSERVER_UPDATE_STATISTICS_SCOPES: &[&str] = &["all", "index", "table"];

fn is_from_clause_boundary(word: &str) -> bool {
    (CLAUSE_BOUNDARIES.contains(&word) && word != "on") || FROM_CLAUSE_EXTRA.contains(&word)
}

fn is_alias_blacklisted(word: &str) -> bool {
    is_from_clause_boundary(word) || ALIAS_EXTRA.contains(&word)
}

/// `SqlSemanticStatementKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    Select,
    Insert,
    Update,
    Delete,
    Call,
    Unknown,
}

/// `SqlSemanticIdentifierPart`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifierPart {
    pub raw: String,
    pub name: String,
    pub span: Span,
    pub quote: Option<String>,
}

/// `SqlSemanticQualifiedName`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedName {
    pub parts: Vec<IdentifierPart>,
    pub span: Span,
}

/// `SqlSemanticRowSourceKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowSourceKind {
    Table,
    Cte,
    Subquery,
    TableFunction,
    MutationTarget,
    Unknown,
}

impl StatementKind {
    /// The Vue string (`SqlSemanticStatementKind`).
    pub fn as_str(self) -> &'static str {
        match self {
            StatementKind::Select => "select",
            StatementKind::Insert => "insert",
            StatementKind::Update => "update",
            StatementKind::Delete => "delete",
            StatementKind::Call => "call",
            StatementKind::Unknown => "unknown",
        }
    }
}

impl CursorKind {
    /// The Vue string (`SqlSemanticCursorKind`).
    pub fn as_str(self) -> &'static str {
        match self {
            CursorKind::Table => "table",
            CursorKind::Schema => "schema",
            CursorKind::Catalog => "catalog",
            CursorKind::Routine => "routine",
            CursorKind::Column => "column",
            CursorKind::AliasColumn => "alias_column",
            CursorKind::InsertColumn => "insert_column",
            CursorKind::UpdateColumn => "update_column",
            CursorKind::DeleteTarget => "delete_target",
            CursorKind::JoinCondition => "join_condition",
            CursorKind::Star => "star",
            CursorKind::Keyword => "keyword",
            CursorKind::Suppressed => "suppressed",
        }
    }
}

impl Confidence {
    /// The Vue string (`SqlSemanticConfidence`).
    pub fn as_str(self) -> &'static str {
        match self {
            Confidence::High => "high",
            Confidence::Medium => "medium",
            Confidence::Low => "low",
        }
    }
}

impl RowSourceKind {
    /// The Vue string (`SqlSemanticRowSourceKind`).
    pub fn as_str(self) -> &'static str {
        match self {
            RowSourceKind::Table => "table",
            RowSourceKind::Cte => "cte",
            RowSourceKind::Subquery => "subquery",
            RowSourceKind::TableFunction => "table_function",
            RowSourceKind::MutationTarget => "mutation_target",
            RowSourceKind::Unknown => "unknown",
        }
    }
}

/// `SqlSemanticMetadataTarget`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetadataTarget {
    pub database: Option<String>,
    pub schema: Option<String>,
    pub table: Option<String>,
}

/// `SqlSemanticRowSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSource {
    pub id: String,
    pub kind: RowSourceKind,
    pub name: String,
    pub qualified_name: Option<QualifiedName>,
    pub qualifier_parts: Vec<String>,
    pub alias: Option<String>,
    pub alias_span: Option<Span>,
    pub source_span: Span,
    pub columns: Option<Vec<String>>,
    pub column_aliases: Option<Vec<String>>,
    pub metadata_target: Option<MetadataTarget>,
}

/// `SqlSemanticProjection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projection {
    pub name: String,
    pub alias: Option<String>,
    pub alias_span: Option<Span>,
    pub span: Span,
}

/// `SqlSemanticCursorKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorKind {
    Table,
    Schema,
    Catalog,
    Routine,
    Column,
    AliasColumn,
    InsertColumn,
    UpdateColumn,
    DeleteTarget,
    JoinCondition,
    Star,
    Keyword,
    Suppressed,
}

/// `SqlSemanticConfidence`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    High,
    Medium,
    Low,
}

/// `SqlSemanticCursorIntent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorIntent {
    pub kind: CursorKind,
    pub prefix: String,
    pub replacement_range: Span,
    pub qualifier_parts: Vec<String>,
    pub target_source_id: Option<String>,
    pub confidence: Confidence,
}

/// `SqlSemanticStatement` (without its text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Statement {
    pub kind: StatementKind,
    pub span: Span,
}

/// `SqlSemanticModel`.
#[derive(Debug, Clone)]
pub struct Model<'a> {
    pub dialect: Dialect,
    pub sql: &'a str,
    pub cursor: usize,
    pub statement: Statement,
    /// Every token of the statement window, comments included.
    pub tokens: Vec<Token>,
    pub row_sources: Vec<RowSource>,
    pub projections: Vec<Projection>,
    pub cursor_intent: CursorIntent,
    /// The clause spans of the model's one scope (`scopes[0].clauseSpans`, `buildScope` model.ts:859).
    /// The scope's id is `root`, its kind the statement kind and its span the statement span.
    pub clause_spans: ClauseSpans,
}

/// `SqlSemanticClauseSpans` (`clauseSpans` model.ts:626): each span runs from the clause keyword to
/// the start of the next token (`GROUP BY` / `ORDER BY` to the end of `BY`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClauseSpans {
    pub select: Option<Span>,
    pub from: Option<Span>,
    pub where_: Option<Span>,
    pub group_by: Option<Span>,
    pub having: Option<Span>,
    pub order_by: Option<Span>,
    pub limit: Option<Span>,
    pub update_set: Option<Span>,
}

/// `SqlSemanticGroupedSourceScope` (model.ts:41): an aliased parenthesized join group, whose sources
/// keep their own scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupedSourceScope {
    pub span: Span,
    pub depth: usize,
    pub sources: Vec<RowSource>,
}

struct ParseState<'t> {
    dialect: Dialect,
    tokens: &'t [Token],
    statement_kind: StatementKind,
    cte_sources: Vec<RowSource>,
    /// `expandGroupedSources`: an unaliased `( a JOIN b )` group is transparent (alias highlights).
    expand_grouped_sources: bool,
    /// `groupedSourceScopes`: where an aliased group's own sources are reported.
    grouped_source_scopes: Option<&'t RefCell<Vec<GroupedSourceScope>>>,
}

fn word_of(token: Option<&Token>) -> &str {
    token.map_or("", |token| token.normalized.as_str())
}

fn text_of(token: Option<&Token>) -> &str {
    token.map_or("", |token| token.text.as_str())
}

fn statement_kind(tokens: &[Token]) -> StatementKind {
    match tokens.iter().find(|item| item.kind == TokenKind::Word).map_or("", |item| item.normalized.as_str()) {
        "with" | "select" => StatementKind::Select,
        "insert" => StatementKind::Insert,
        "update" => StatementKind::Update,
        "delete" => StatementKind::Delete,
        "call" | "exec" | "execute" => StatementKind::Call,
        _ => StatementKind::Unknown,
    }
}

fn identifier_part(token: &Token, dialect: &Dialect) -> IdentifierPart {
    let quoted = token.kind == TokenKind::QuotedIdentifier;
    let raw = unquote_identifier(token);
    IdentifierPart {
        raw: token.text.clone(),
        name: dialect.normalize_identifier(&raw, quoted),
        span: token.span,
        quote: token.quote.clone(),
    }
}

struct ReadName {
    name: QualifiedName,
    next_index: usize,
}

fn read_qualified_name(tokens: &[Token], start_index: usize, dialect: &Dialect) -> Option<ReadName> {
    let mut parts: Vec<IdentifierPart> = Vec::new();
    let mut index = start_index;
    while index < tokens.len() {
        let current = &tokens[index];
        if !current.is_identifier() {
            break;
        }
        parts.push(identifier_part(current, dialect));
        if text_of(tokens.get(index + 1)) != "." {
            index += 1;
            break;
        }
        index += 2;
        if dialect.id == "sqlserver" && text_of(tokens.get(index)) == "." {
            let omitted = tokens[index].span;
            parts.push(IdentifierPart {
                raw: String::new(),
                name: SQLSERVER_DEFAULT_SCHEMA.into(),
                span: omitted,
                quote: None,
            });
            while text_of(tokens.get(index)) == "." {
                index += 1;
            }
        }
        if !is_identifier(tokens.get(index)) {
            return None;
        }
    }
    if parts.is_empty() {
        return None;
    }
    let span = Span::new(parts[0].span.start, parts[parts.len() - 1].span.end);
    Some(ReadName { name: QualifiedName { parts, span }, next_index: index })
}

fn sqlserver_maintenance_table_target(tokens: &[Token], target: usize, introducer: &str, dialect: &Dialect) -> usize {
    if dialect.id != "sqlserver" || introducer != "update" {
        return target;
    }
    if word_of(tokens.get(target)) == "statistics" {
        return target + 1;
    }
    if SQLSERVER_UPDATE_STATISTICS_SCOPES.contains(&word_of(tokens.get(target)))
        && word_of(tokens.get(target + 1)) == "statistics"
    {
        return target + 2;
    }
    target
}

fn update_introduces_mutation_target(tokens: &[Token], update_index: usize) -> bool {
    let Some(update) = tokens.get(update_index) else { return false };
    if update.kind != TokenKind::Word || update.normalized != "update" {
        return false;
    }
    for item in tokens[..update_index].iter().rev() {
        if item.depth != update.depth {
            continue;
        }
        if item.text == ";" {
            break;
        }
        if item.kind == TokenKind::Word
            && (item.normalized == "update" || TOP_LEVEL_STATEMENT_WORDS.contains(&item.normalized.as_str()))
        {
            return false;
        }
    }
    true
}

fn significant(tokens: &[Token]) -> Vec<Token> {
    tokens.iter().filter(|item| item.kind != TokenKind::Comment).cloned().collect()
}

/// `sqlSemanticTableNameSpans`.
pub fn table_name_spans(sql: &str, dialect: Dialect) -> Vec<Span> {
    let tokens = significant(&tokens::tokenize(sql, dialect.id, TokenizeOptions::default()));
    let mut spans = Vec::new();
    let mut seen = HashSet::new();
    let mut comma_continues: std::collections::HashMap<usize, bool> = std::collections::HashMap::new();
    for index in 0..tokens.len() {
        let item = &tokens[index];
        let comma_continues_list = item.text == "," && comma_continues.get(&item.depth) == Some(&true);
        if item.kind == TokenKind::Word {
            if item.normalized == "from" {
                comma_continues.insert(item.depth, true);
            } else if item.normalized == "select"
                || item.normalized == "join"
                || TABLE_INTRODUCERS.contains(&item.normalized.as_str())
                || CLAUSE_BOUNDARIES.contains(&item.normalized.as_str())
            {
                comma_continues.insert(item.depth, false);
            }
        }
        let introduced = item.kind == TokenKind::Word
            && TABLE_INTRODUCERS.contains(&item.normalized.as_str())
            && (item.normalized != "update" || update_introduces_mutation_target(&tokens, index));
        if !introduced && !comma_continues_list {
            continue;
        }
        let mut target = index + 1;
        while TABLE_TARGET_MODIFIERS.contains(&word_of(tokens.get(target))) {
            target += 1;
        }
        target = sqlserver_maintenance_table_target(&tokens, target, &item.normalized, &dialect);
        if text_of(tokens.get(target)) == "(" {
            continue;
        }
        let Some(qualified) = read_qualified_name(&tokens, target, &dialect) else { continue };
        let followed_by_paren = text_of(tokens.get(qualified.next_index)) == "(";
        if tokens.get(target).map(|t| t.depth) != Some(item.depth)
            || (followed_by_paren && (!introduced || TABLE_FUNCTION_INTRODUCERS.contains(&item.normalized.as_str())))
        {
            continue;
        }
        let Some(table_part) = qualified.name.parts.last() else { continue };
        if seen.insert((table_part.span.start, table_part.span.end)) {
            spans.push(table_part.span);
        }
    }
    spans
}

fn source_name(name: &QualifiedName) -> (String, Vec<String>) {
    let parts: Vec<String> = name.parts.iter().map(|part| part.name.clone()).collect();
    let last = parts.last().cloned().unwrap_or_default();
    (last, parts[..parts.len().saturating_sub(1)].to_vec())
}

fn find_matching_paren_token(tokens: &[Token], open_index: usize) -> Option<usize> {
    let open = tokens.get(open_index)?;
    if open.text != "(" {
        return None;
    }
    let start_depth = open.depth;
    (open_index + 1..tokens.len()).find(|&index| tokens[index].text == ")" && tokens[index].depth == start_depth)
}

fn split_top_level_by_comma(tokens: &[Token]) -> Vec<Vec<&Token>> {
    let mut groups = Vec::new();
    let mut current = Vec::new();
    let base_depth = tokens.iter().map(|item| item.depth).min().unwrap_or(usize::MAX);
    for item in tokens {
        if item.text == "," && item.depth == base_depth {
            groups.push(std::mem::take(&mut current));
        } else {
            current.push(item);
        }
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

fn projection_from_tokens(tokens: &[&Token], dialect: &Dialect) -> Option<Projection> {
    let useful: Vec<&Token> = tokens.iter().copied().filter(|item| item.kind != TokenKind::Comment).collect();
    if useful.is_empty() {
        return None;
    }
    let span = Span::new(useful[0].span.start, useful[useful.len() - 1].span.end);
    let as_index = useful.iter().rposition(|item| item.kind == TokenKind::Word && item.normalized == "as");
    if let Some(alias_token) = as_index.and_then(|index| useful.get(index + 1)) {
        if alias_token.is_identifier() {
            let name = identifier_part(alias_token, dialect).name;
            return Some(Projection { alias: Some(name.clone()), name, alias_span: Some(alias_token.span), span });
        }
    }
    let last = useful.iter().rev().find(|item| item.is_identifier())?;
    Some(Projection { name: identifier_part(last, dialect).name, alias: None, alias_span: None, span })
}

fn parse_select_projections(tokens: &[Token], dialect: &Dialect) -> Vec<Projection> {
    let select_depth = tokens.iter().map(|item| item.depth).min().unwrap_or(0);
    let Some(select_index) = tokens
        .iter()
        .position(|item| item.depth == select_depth && item.kind == TokenKind::Word && item.normalized == "select")
    else {
        return Vec::new();
    };
    let from_index = tokens
        .iter()
        .enumerate()
        .position(|(index, item)| {
            index > select_index
                && item.depth == select_depth
                && item.kind == TokenKind::Word
                && item.normalized == "from"
        })
        .unwrap_or(tokens.len());
    split_top_level_by_comma(&tokens[select_index + 1..from_index])
        .iter()
        .filter_map(|group| projection_from_tokens(group, dialect))
        .filter(|projection| projection.name != "*")
        .collect()
}

fn parse_cte_sources(tokens: &[Token], dialect: &Dialect) -> Vec<RowSource> {
    let Some(first) = tokens.iter().position(|item| item.kind == TokenKind::Word && item.normalized == "with") else {
        return Vec::new();
    };
    let mut sources = Vec::new();
    let mut index = first + 1;
    if word_of(tokens.get(index)) == "recursive" {
        index += 1;
    }
    while index < tokens.len() {
        while text_of(tokens.get(index)) == "," {
            index += 1;
        }
        let Some(name_token) = tokens.get(index).filter(|token| token.is_identifier()) else { break };
        let name_part = identifier_part(name_token, dialect);
        index += 1;
        let mut explicit_columns = Vec::new();
        if text_of(tokens.get(index)) == "(" {
            if let Some(close) = find_matching_paren_token(tokens, index).filter(|&close| close > index) {
                for part in split_top_level_by_comma(&tokens[index + 1..close]) {
                    if let Some(identifier) = part.iter().find(|item| item.is_identifier()) {
                        explicit_columns.push(identifier_part(identifier, dialect).name);
                    }
                }
                index = close + 1;
            }
        }
        if word_of(tokens.get(index)) == "as" {
            index += 1;
        }
        if text_of(tokens.get(index)) != "(" {
            break;
        }
        let body_open = index;
        let safe_body_close = find_matching_paren_token(tokens, body_open).unwrap_or(tokens.len() - 1);
        let body = &tokens[(body_open + 1).min(safe_body_close)..safe_body_close];
        let columns = if explicit_columns.is_empty() {
            parse_select_projections(body, dialect).into_iter().map(|projection| projection.name).collect()
        } else {
            explicit_columns
        };
        sources.push(RowSource {
            id: format!("cte:{}:{}", name_part.name, sources.len()),
            kind: RowSourceKind::Cte,
            name: name_part.name,
            qualified_name: None,
            qualifier_parts: Vec::new(),
            alias: None,
            alias_span: None,
            source_span: Span::new(
                name_token.span.start,
                tokens.get(safe_body_close).map_or(name_token.span.end, |t| t.span.end),
            ),
            columns: Some(columns),
            column_aliases: None,
            metadata_target: None,
        });
        index = safe_body_close + 1;
        if text_of(tokens.get(index)) != "," {
            break;
        }
        index += 1;
    }
    sources
}

fn correlation_columns_after(tokens: &[Token], index: usize, dialect: &Dialect) -> Option<(Vec<String>, usize)> {
    if text_of(tokens.get(index)) != "(" {
        return None;
    }
    let close = find_matching_paren_token(tokens, index)?;
    let columns = split_top_level_by_comma(&tokens[index + 1..close])
        .iter()
        .filter_map(|group| {
            group.iter().find(|item| item.is_identifier()).map(|item| identifier_part(item, dialect).name)
        })
        .collect();
    Some((columns, close + 1))
}

struct AliasAfter {
    alias: Option<String>,
    alias_span: Option<Span>,
    columns: Option<Vec<String>>,
    next_index: usize,
}

fn alias_after(tokens: &[Token], index: usize, dialect: &Dialect, allow_correlation_columns: bool) -> AliasAfter {
    let mut cursor = index;
    if tokens.get(cursor).is_some_and(|token| token.kind == TokenKind::Word && token.normalized == "as") {
        cursor += 1;
    }
    if let Some(alias_token) = tokens.get(cursor).filter(|token| token.is_identifier()) {
        let alias = identifier_part(alias_token, dialect).name;
        if !is_alias_blacklisted(&alias.to_lowercase()) {
            let columns =
                if allow_correlation_columns { correlation_columns_after(tokens, cursor + 1, dialect) } else { None };
            let next_index = columns.as_ref().map_or(cursor + 1, |(_, next)| *next);
            return AliasAfter {
                alias: Some(alias),
                alias_span: Some(alias_token.span),
                columns: columns.map(|(c, _)| c),
                next_index,
            };
        }
    }
    AliasAfter { alias: None, alias_span: None, columns: None, next_index: index }
}

fn merge_column_aliases(columns: &[String], aliases: Option<&Vec<String>>) -> Vec<String> {
    match aliases {
        Some(aliases) if !aliases.is_empty() => {
            if columns.is_empty() {
                aliases.clone()
            } else {
                columns.iter().enumerate().map(|(index, column)| aliases.get(index).unwrap_or(column).clone()).collect()
            }
        }
        _ => columns.to_vec(),
    }
}

fn consume_sqlserver_table_hint(tokens: &[Token], index: usize, dialect: &Dialect) -> usize {
    if dialect.id != "sqlserver" {
        return index;
    }
    let open_index =
        if word_of(tokens.get(index)) == "with" && text_of(tokens.get(index + 1)) == "(" { index + 1 } else { index };
    if text_of(tokens.get(open_index)) != "(" {
        return index;
    }
    find_matching_paren_token(tokens, open_index).map_or(index, |close| close + 1)
}

fn end_before(tokens: &[Token], next_index: usize) -> Option<usize> {
    next_index.checked_sub(1).and_then(|index| tokens.get(index)).map(|token| token.span.end)
}

fn parse_subquery_source(
    state: &ParseState,
    open_index: usize,
    introducer: &str,
    source_index: usize,
) -> Option<(RowSource, usize)> {
    let tokens = state.tokens;
    let close = find_matching_paren_token(tokens, open_index)?;
    let alias = alias_after(tokens, close + 1, &state.dialect, true);
    let alias_name = alias.alias.clone()?;
    let projections: Vec<String> =
        parse_select_projections(&tokens[open_index + 1..close], &state.dialect).into_iter().map(|p| p.name).collect();
    let columns = merge_column_aliases(&projections, alias.columns.as_ref());
    let end = end_before(tokens, alias.next_index)
        .or(alias.alias_span.map(|span| span.end))
        .unwrap_or(tokens[close].span.end);
    Some((
        RowSource {
            id: format!("{introducer}:subquery:{source_index}"),
            kind: RowSourceKind::Subquery,
            name: alias_name.clone(),
            qualified_name: None,
            qualifier_parts: Vec::new(),
            alias: Some(alias_name),
            alias_span: alias.alias_span,
            source_span: Span::new(tokens[open_index].span.start, end),
            columns: Some(columns),
            column_aliases: None,
            metadata_target: None,
        },
        alias.next_index,
    ))
}

fn parse_table_function_source(
    state: &ParseState,
    name_index: usize,
    introducer: &str,
    source_index: usize,
) -> Option<(RowSource, usize)> {
    let tokens = state.tokens;
    let mutation = introducer == "update"
        || introducer == "into"
        || (state.statement_kind == StatementKind::Delete && introducer == "from");
    if mutation {
        return None;
    }
    let qualified = read_qualified_name(tokens, name_index, &state.dialect)?;
    if text_of(tokens.get(qualified.next_index)) != "(" {
        return None;
    }
    let (name, qualifier_parts) = source_name(&qualified.name);
    if state.dialect.id != "postgres" && !TABLE_FUNCTION_NAMES.contains(&name.to_lowercase().as_str()) {
        return None;
    }
    let close = find_matching_paren_token(tokens, qualified.next_index);
    let safe_close = close.unwrap_or(qualified.next_index);
    let mut alias_index = safe_close + 1;
    if state.dialect.id == "postgres"
        && word_of(tokens.get(alias_index)) == "with"
        && word_of(tokens.get(alias_index + 1)) == "ordinality"
    {
        alias_index += 2;
    }
    let alias = alias_after(tokens, alias_index, &state.dialect, true);
    let end = end_before(tokens, alias.next_index)
        .or(alias.alias_span.map(|span| span.end))
        .or(tokens.get(safe_close).map(|t| t.span.end))
        .unwrap_or(qualified.name.span.end);
    Some((
        RowSource {
            id: format!("{introducer}:table_function:{source_index}"),
            kind: RowSourceKind::TableFunction,
            name: alias.alias.clone().unwrap_or(name),
            source_span: Span::new(qualified.name.span.start, end),
            qualified_name: Some(qualified.name),
            qualifier_parts,
            alias: alias.alias,
            alias_span: alias.alias_span,
            columns: alias.columns,
            column_aliases: None,
            metadata_target: None,
        },
        alias.next_index,
    ))
}

fn parse_table_source(
    state: &ParseState,
    name_index: usize,
    introducer: &str,
    source_index: usize,
) -> Option<(RowSource, usize)> {
    let tokens = state.tokens;
    let qualified = read_qualified_name(tokens, name_index, &state.dialect)?;
    let (name, qualifier_parts) = source_name(&qualified.name);
    let alias = alias_after(tokens, qualified.next_index, &state.dialect, state.dialect.id != "sqlserver");
    let next_index = consume_sqlserver_table_hint(tokens, alias.next_index, &state.dialect);
    let cte = state.cte_sources.iter().find(|source| source.name.to_lowercase() == name.to_lowercase());
    let kind = if cte.is_some() {
        RowSourceKind::Cte
    } else if introducer == "update"
        || introducer == "into"
        || (state.statement_kind == StatementKind::Delete && introducer == "from")
    {
        RowSourceKind::MutationTarget
    } else {
        RowSourceKind::Table
    };
    let end =
        end_before(tokens, next_index).or(alias.alias_span.map(|span| span.end)).unwrap_or(qualified.name.span.end);
    let metadata_target = MetadataTarget {
        database: (qualifier_parts.len() >= 2).then(|| qualifier_parts[qualifier_parts.len() - 2].clone()),
        schema: qualifier_parts.last().cloned(),
        table: Some(name.clone()),
    };
    Some((
        RowSource {
            id: format!("{introducer}:{name}:{source_index}"),
            kind,
            columns: cte
                .and_then(|cte| cte.columns.as_ref())
                .map(|columns| merge_column_aliases(columns, alias.columns.as_ref())),
            name,
            source_span: Span::new(qualified.name.span.start, end),
            qualified_name: Some(qualified.name),
            qualifier_parts,
            alias: alias.alias,
            alias_span: alias.alias_span,
            column_aliases: alias.columns,
            metadata_target: Some(metadata_target),
        },
        next_index,
    ))
}

fn is_postgres_lateral_source(state: &ParseState, target: usize, introducer: &str) -> bool {
    if state.dialect.id != "postgres"
        || word_of(state.tokens.get(target)) != "lateral"
        || (introducer != "from" && introducer != "join")
    {
        return false;
    }
    let source_index = target + 1;
    if text_of(state.tokens.get(source_index)) == "(" {
        return true;
    }
    read_qualified_name(state.tokens, source_index, &state.dialect)
        .is_some_and(|qualified| text_of(state.tokens.get(qualified.next_index)) == "(")
}

fn parse_row_source(
    state: &ParseState,
    mut target: usize,
    introducer: &str,
    source_index: usize,
) -> Option<(RowSource, usize)> {
    if is_postgres_lateral_source(state, target, introducer) {
        target += 1;
    }
    if text_of(state.tokens.get(target)) == "(" {
        return parse_subquery_source(state, target, introducer, source_index);
    }
    parse_table_function_source(state, target, introducer, source_index)
        .or_else(|| parse_table_source(state, target, introducer, source_index))
}

fn parse_doris_lateral_view(state: &ParseState, index: usize, source_index: usize) -> Option<(RowSource, usize)> {
    let tokens = state.tokens;
    if state.dialect.id != "doris"
        || word_of(tokens.get(index)) != "lateral"
        || word_of(tokens.get(index + 1)) != "view"
    {
        return None;
    }
    let mut function_index = index + 2;
    if word_of(tokens.get(function_index)) == "outer" {
        function_index += 1;
    }
    let function_name = read_qualified_name(tokens, function_index, &state.dialect)?;
    if text_of(tokens.get(function_name.next_index)) != "(" {
        return None;
    }
    let close = find_matching_paren_token(tokens, function_name.next_index)?;
    let mut alias_index = close + 1;
    if word_of(tokens.get(alias_index)) == "as" {
        alias_index += 1;
    }
    let alias = tokens.get(alias_index).filter(|token| token.kind == TokenKind::Word)?;
    let mut column_index = alias_index + 1;
    if word_of(tokens.get(column_index)) == "as" {
        column_index += 1;
    }
    let mut columns = Vec::new();
    while let Some(column) = tokens.get(column_index).filter(|token| token.kind == TokenKind::Word) {
        columns.push(column.text.clone());
        column_index += 1;
        if text_of(tokens.get(column_index)) != "," {
            break;
        }
        column_index += 1;
    }
    let end_token = tokens.get(alias_index.max(column_index.saturating_sub(1))).unwrap_or(alias);
    let name = alias.text.clone();
    Some((
        RowSource {
            id: format!("table-function:{source_index}:{name}"),
            kind: RowSourceKind::TableFunction,
            alias: Some(name.clone()),
            qualifier_parts: vec![name.clone()],
            qualified_name: Some(function_name.name),
            source_span: Span::new(tokens[index].span.start, end_token.span.end),
            columns: (!columns.is_empty()).then_some(columns),
            name,
            alias_span: None,
            column_aliases: None,
            metadata_target: None,
        },
        column_index,
    ))
}

fn parse_row_sources_at_depth(state: &ParseState, source_depth: usize, offset: usize) -> Vec<RowSource> {
    let tokens = state.tokens;
    let mut sources: Vec<RowSource> = Vec::new();
    let mut in_select_from = false;
    let mut index = 0;
    while index < tokens.len() {
        let item = &tokens[index];
        if item.depth != source_depth {
            index += 1;
            continue;
        }
        if item.kind == TokenKind::Word {
            if state.statement_kind == StatementKind::Select && item.normalized == "from" {
                in_select_from = true;
            } else if in_select_from && is_from_clause_boundary(&item.normalized) {
                in_select_from = false;
            }
        }
        if in_select_from && item.text == "," {
            if let Some((parsed, next)) = parse_row_source_list(state, index + 1, "from", offset + sources.len()) {
                sources.extend(parsed);
                index = next;
                continue;
            }
            index += 1;
            continue;
        }
        let normalized = item.normalized.as_str();
        if item.kind != TokenKind::Word
            || !TABLE_INTRODUCERS.contains(&normalized)
            || (normalized == "update" && !update_introduces_mutation_target(tokens, index))
            || JOIN_MODIFIERS.contains(&normalized)
        {
            index += 1;
            continue;
        }
        let mut target = index + 1;
        while JOIN_MODIFIERS.contains(&word_of(tokens.get(target))) {
            target += 1;
        }
        target = sqlserver_maintenance_table_target(tokens, target, normalized, &state.dialect);
        let mut resume = index + 1;
        loop {
            let Some((parsed, next)) = parse_row_source_list(state, target, normalized, offset + sources.len()) else {
                break;
            };
            sources.extend(parsed);
            resume = next;
            let mut after = next;
            while let Some((lateral, lateral_next)) = parse_doris_lateral_view(state, after, offset + sources.len()) {
                sources.push(lateral);
                resume = lateral_next;
                after = lateral_next;
            }
            let separator = tokens.get(after);
            if normalized != "from" || text_of(separator) != "," || separator.map(|s| s.depth) != Some(source_depth) {
                break;
            }
            target = after + 1;
        }
        index = resume.max(index + 1);
    }
    dedupe_sources(sources)
}

/// `parseRowSourceList` (model.ts:448): with `expandGroupedSources`, an unaliased parenthesized join
/// group yields its sources as if they were listed in place; an aliased one also reports them as a
/// [`GroupedSourceScope`] and then parses as one row source.
fn parse_row_source_list(
    state: &ParseState,
    target: usize,
    introducer: &str,
    source_index: usize,
) -> Option<(Vec<RowSource>, usize)> {
    let tokens = state.tokens;
    if state.expand_grouped_sources {
        if let Some(open) = tokens.get(target).filter(|open| open.text == "(" && open.depth < 128) {
            let first = tokens.get(target + 1);
            let is_query = first.is_some_and(|first| {
                first.kind == TokenKind::Word && (first.normalized == "select" || first.normalized == "with")
            });
            if let Some(close) = find_matching_paren_token(tokens, target).filter(|_| !is_query) {
                let mut from = open.clone();
                from.kind = TokenKind::Word;
                from.text = "from".into();
                from.normalized = "from".into();
                from.depth = open.depth + 1;
                let mut inner = Vec::with_capacity(close - target);
                inner.push(from);
                inner.extend_from_slice(&tokens[target + 1..close]);
                let inner_state = ParseState {
                    dialect: state.dialect,
                    tokens: &inner,
                    statement_kind: state.statement_kind,
                    cte_sources: state.cte_sources.clone(),
                    expand_grouped_sources: true,
                    grouped_source_scopes: state.grouped_source_scopes,
                };
                let sources = parse_row_sources_at_depth(&inner_state, open.depth + 1, source_index);
                if alias_after(tokens, close + 1, &state.dialect, false).alias.is_none() {
                    return Some((sources, close + 1));
                }
                if let Some(scopes) = state.grouped_source_scopes {
                    scopes.borrow_mut().push(GroupedSourceScope {
                        span: Span::new(open.span.end, tokens[close].span.start),
                        depth: open.depth + 1,
                        sources,
                    });
                }
            }
        }
    }
    parse_row_source(state, target, introducer, source_index).map(|(source, next)| (vec![source], next))
}

/// `sqlSemanticQueryBlockSources` (model.ts:560): the declarations of one query block (comments
/// already removed), without outer or sibling sources. Aliased join groups are pushed onto
/// `grouped` when given.
pub fn query_block_sources(
    tokens: &[Token],
    dialect: Dialect,
    grouped: Option<&RefCell<Vec<GroupedSourceScope>>>,
) -> Vec<RowSource> {
    let Some(first) = tokens.first() else { return Vec::new() };
    let state = ParseState {
        dialect,
        tokens,
        statement_kind: statement_kind(tokens),
        cte_sources: Vec::new(),
        expand_grouped_sources: true,
        grouped_source_scopes: grouped,
    };
    parse_row_sources_at_depth(&state, first.depth, 0)
}

/// `clauseSpans` (model.ts:626).
fn clause_spans(tokens: &[Token]) -> ClauseSpans {
    let mut spans = ClauseSpans::default();
    let depth = tokens.first().map_or(0, |item| item.depth);
    for (index, item) in tokens.iter().enumerate() {
        if item.depth != depth || item.kind != TokenKind::Word {
            continue;
        }
        let next = tokens.get(index + 1);
        let start = item.span.start;
        let end = next.map(|next| next.span.start).or(tokens.last().map(|last| last.span.end)).unwrap_or(item.span.end);
        let span = Some(Span::new(start, end));
        match item.normalized.as_str() {
            "select" => spans.select = span,
            "from" => spans.from = span,
            "where" => spans.where_ = span,
            "having" => spans.having = span,
            "limit" => spans.limit = span,
            "group" if word_of(next) == "by" => spans.group_by = next.map(|next| Span::new(start, next.span.end)),
            "order" if word_of(next) == "by" => spans.order_by = next.map(|next| Span::new(start, next.span.end)),
            "set" => spans.update_set = span,
            _ => {}
        }
    }
    spans
}

fn query_source_ranges(tokens: &[Token], cursor: usize) -> Vec<(usize, usize, usize)> {
    let fallback_depth = tokens.iter().map(|item| item.depth).min().unwrap_or(0);
    let cursor_depth =
        tokens.iter().rev().find(|item| item.span.start < cursor).map_or(fallback_depth, |item| item.depth);
    let mut starts: Vec<(usize, usize)> = Vec::new();
    for (index, item) in tokens.iter().enumerate() {
        if item.span.start >= cursor {
            break;
        }
        if item.kind == TokenKind::Word && item.normalized == "select" && item.depth <= cursor_depth {
            match starts.iter_mut().find(|(depth, _)| *depth == item.depth) {
                Some(entry) => entry.1 = index,
                None => starts.push((item.depth, index)),
            }
        }
    }
    if !starts.iter().any(|(depth, _)| *depth == fallback_depth) {
        starts.push((fallback_depth, 0));
    }
    // A stable sort by depth, deepest first (insertion order breaks ties, as JS Map entries do).
    starts.sort_by(|left, right| right.0.cmp(&left.0));
    starts
        .into_iter()
        .map(|(depth, start_index)| {
            let mut end_index = tokens.len();
            if depth > fallback_depth {
                if let Some(found) = (start_index + 1..tokens.len()).find(|&index| tokens[index].depth < depth) {
                    end_index = found;
                }
            }
            (depth, start_index, end_index)
        })
        .collect()
}

fn parse_row_sources(state: &ParseState, cursor: usize) -> Vec<RowSource> {
    let mut sources: Vec<RowSource> = Vec::new();
    for (depth, start, end) in query_source_ranges(state.tokens, cursor) {
        let scoped = ParseState {
            dialect: state.dialect,
            tokens: &state.tokens[start..end],
            statement_kind: state.statement_kind,
            cte_sources: state.cte_sources.clone(),
            expand_grouped_sources: state.expand_grouped_sources,
            grouped_source_scopes: state.grouped_source_scopes,
        };
        let offset = sources.len();
        sources.extend(parse_row_sources_at_depth(&scoped, depth, offset));
    }
    sources.extend(state.cte_sources.iter().cloned());
    dedupe_sources(sources)
}

fn dedupe_sources(sources: Vec<RowSource>) -> Vec<RowSource> {
    let mut seen = HashSet::new();
    sources
        .into_iter()
        .filter(|source| {
            seen.insert(format!(
                "{}:{}:{}:{}",
                source.kind.as_str(),
                source.name,
                source.alias.as_deref().unwrap_or(""),
                source.source_span.start
            ))
        })
        .collect()
}

struct Trailing {
    prefix: String,
    replacement_range: Span,
    qualifier_parts: Vec<String>,
}

fn trailing_identifier(tokens: &[Token], cursor: usize, dialect: &Dialect) -> Trailing {
    let before: Vec<&Token> = tokens
        .iter()
        .filter(|item| item.span.start < cursor && item.kind != TokenKind::Comment && item.kind != TokenKind::String)
        .collect();
    let empty =
        Trailing { prefix: String::new(), replacement_range: Span::new(cursor, cursor), qualifier_parts: Vec::new() };
    let Some(last) = before.last() else { return empty };
    if last.span.end < cursor && last.text != "." {
        return empty;
    }
    let mut prefix = String::new();
    let mut replacement_range = Span::new(cursor, cursor);
    let mut index = before.len() as isize - 1;
    let mut has_qualifier = false;
    if last.is_identifier() && cursor <= last.span.end {
        let take = cursor.saturating_sub(last.span.start);
        let raw_prefix = last.text.get(..take).unwrap_or(&last.text).to_string();
        prefix = if last.kind == TokenKind::QuotedIdentifier {
            let quote = last.quote.clone().unwrap_or_default();
            let text = if raw_prefix.ends_with(quote.as_str()) {
                raw_prefix
            } else {
                format!("{raw_prefix}{}", if quote == "[" { "]".to_string() } else { quote.clone() })
            };
            tokens::unquote_identifier_text(TokenKind::QuotedIdentifier, &text, last.quote.as_deref())
        } else {
            raw_prefix
        };
        replacement_range = Span::new(last.span.start, cursor);
        index -= 1;
        if index >= 0 && before[index as usize].text == "." {
            has_qualifier = true;
            index -= 1;
        }
    } else if last.text == "." {
        has_qualifier = true;
        index -= 1;
    }
    let mut qualifier_parts = Vec::new();
    if has_qualifier {
        while index >= 0 {
            let identifier = before[index as usize];
            if !identifier.is_identifier() {
                break;
            }
            qualifier_parts.insert(0, identifier_part(identifier, dialect).name);
            if index < 1 || before[index as usize - 1].text != "." {
                break;
            }
            index -= 2;
        }
    }
    Trailing { prefix, replacement_range, qualifier_parts }
}

/// `nearestPreviousSyntaxWord`.
fn nearest_previous_syntax_word(tokens: &[&Token]) -> String {
    for item in tokens.iter().rev() {
        if item.kind == TokenKind::Word {
            return item.normalized.clone();
        }
        if item.kind == TokenKind::QuotedIdentifier {
            return String::new();
        }
        if item.text == "." || item.kind == TokenKind::Comment {
            continue;
        }
        break;
    }
    String::new()
}

fn tokens_ending_by(tokens: &[Token], position: usize) -> Vec<&Token> {
    tokens.iter().filter(|item| item.span.end <= position && item.kind != TokenKind::Comment).collect()
}

fn word_before_position(tokens: &[Token], position: usize) -> String {
    nearest_previous_syntax_word(&tokens_ending_by(tokens, position))
}

fn word_before_trailing(tokens: &[Token], cursor: usize, trailing: &Trailing) -> String {
    let before = tokens_ending_by(tokens, cursor);
    let mut index = before.len() as isize - 1;
    let mut to_skip = trailing.qualifier_parts.len() + usize::from(!trailing.prefix.is_empty());
    while index >= 0 && to_skip > 0 {
        let token = before[index as usize];
        if token.text == "." {
            index -= 1;
            continue;
        }
        if !token.is_identifier() {
            break;
        }
        to_skip -= 1;
        index -= 1;
    }
    nearest_previous_syntax_word(&before[..(index + 1) as usize])
}

fn is_table_list_continuation(tokens: &[Token], position: usize) -> bool {
    let before = tokens_ending_by(tokens, position);
    let mut comma_index = before.len() as isize - 1;
    while comma_index >= 0 && (before[comma_index as usize].is_identifier() || before[comma_index as usize].text == ".")
    {
        comma_index -= 1;
    }
    if comma_index < 0 || before[comma_index as usize].text != "," {
        return false;
    }
    let depth = before[comma_index as usize].depth;
    for token in before[..comma_index as usize].iter().rev() {
        if token.depth != depth || token.kind != TokenKind::Word {
            continue;
        }
        let word = token.normalized.as_str();
        if TABLE_INTRODUCERS.contains(&word) || word == "from" || word == "join" {
            return true;
        }
        if CLAUSE_BOUNDARIES.contains(&word) || word == "select" {
            return false;
        }
    }
    false
}

fn has_word_before(tokens: &[Token], cursor: usize, word: &str) -> bool {
    tokens.iter().any(|item| item.span.end <= cursor && item.kind == TokenKind::Word && item.normalized == word)
}

fn is_before_word(tokens: &[Token], cursor: usize, word: &str) -> bool {
    tokens.iter().any(|item| item.span.start >= cursor && item.kind == TokenKind::Word && item.normalized == word)
}

fn source_for_qualifier<'s>(sources: &'s [RowSource], qualifier_parts: &[String]) -> Option<&'s RowSource> {
    let qualifier = qualifier_parts.last()?.to_lowercase();
    sources.iter().find(|source| {
        source.alias.as_ref().is_some_and(|alias| alias.to_lowercase() == qualifier)
            || source.name.to_lowercase() == qualifier
    })
}

fn star_qualifier_parts(before: &[&Token], star_index: usize, dialect: &Dialect) -> Vec<String> {
    let mut index = star_index as isize - 1;
    if index < 0 || before[index as usize].text != "." {
        return Vec::new();
    }
    index -= 1;
    let mut parts = Vec::new();
    while index >= 0 {
        let identifier = before[index as usize];
        if !identifier.is_identifier() {
            break;
        }
        parts.insert(0, identifier_part(identifier, dialect).name);
        if index < 1 || before[index as usize - 1].text != "." {
            break;
        }
        index -= 2;
    }
    parts
}

fn intent(kind: CursorKind, trailing: &Trailing, target: Option<String>, confidence: Confidence) -> CursorIntent {
    CursorIntent {
        kind,
        prefix: trailing.prefix.clone(),
        replacement_range: trailing.replacement_range,
        qualifier_parts: trailing.qualifier_parts.clone(),
        target_source_id: target,
        confidence,
    }
}

fn build_cursor_intent(
    tokens: &[Token],
    cursor: usize,
    sources: &[RowSource],
    dialect: &Dialect,
    suppressed: bool,
    kind: StatementKind,
) -> CursorIntent {
    if suppressed {
        return CursorIntent {
            kind: CursorKind::Suppressed,
            prefix: String::new(),
            replacement_range: Span::new(cursor, cursor),
            qualifier_parts: Vec::new(),
            target_source_id: None,
            confidence: Confidence::High,
        };
    }
    let trailing = trailing_identifier(tokens, cursor, dialect);
    let previous = word_before_position(tokens, cursor);
    let target_source = source_for_qualifier(sources, &trailing.qualifier_parts);
    let before: Vec<&Token> = tokens.iter().filter(|item| item.span.end <= cursor).collect();
    let last = before.last().copied();
    let word_before_replacement = word_before_position(tokens, trailing.replacement_range.start);
    let word_before_trailing = word_before_trailing(tokens, cursor, &trailing);
    let table_list_continuation = is_table_list_continuation(tokens, trailing.replacement_range.start);
    let introducer = |word: &str| TABLE_INTRODUCERS.contains(&word);

    if last.is_some_and(|last| last.text == "*") || trailing.prefix == "*" {
        let star_last = last.filter(|last| last.text == "*");
        let qualifier_parts = match star_last {
            Some(_) => star_qualifier_parts(&before, before.len() - 1, dialect),
            None => trailing.qualifier_parts.clone(),
        };
        let star_target = source_for_qualifier(sources, &qualifier_parts).map(|source| source.id.clone());
        let replacement_range = match star_last {
            Some(last) => Span::new(last.span.start, cursor.min(last.span.end)),
            None => trailing.replacement_range,
        };
        return CursorIntent {
            kind: CursorKind::Star,
            prefix: "*".into(),
            replacement_range,
            qualifier_parts,
            target_source_id: star_target,
            confidence: Confidence::High,
        };
    }
    if kind == StatementKind::Call {
        return intent(CursorKind::Routine, &trailing, None, Confidence::High);
    }
    if kind == StatementKind::Insert
        && has_word_before(tokens, cursor, "into")
        && !has_word_before(tokens, cursor, "values")
    {
        let target = sources.iter().find(|source| source.kind == RowSourceKind::MutationTarget);
        let confidence = if target.is_some() { Confidence::Medium } else { Confidence::Low };
        return intent(CursorKind::InsertColumn, &trailing, target.map(|t| t.id.clone()), confidence);
    }
    if !trailing.qualifier_parts.is_empty()
        && (previous == "from"
            || previous == "join"
            || introducer(&previous)
            || introducer(&word_before_replacement)
            || introducer(&word_before_trailing)
            || target_source.is_some_and(|target| {
                target.alias.is_none()
                    && trailing.replacement_range.start >= target.source_span.start
                    && trailing.replacement_range.start <= target.source_span.end + 1
                    && introducer(&word_before_position(tokens, target.source_span.start))
            }))
    {
        let role = dialect.qualifier_role(&trailing.qualifier_parts, QualifierContext::Table);
        let kind = if role == "catalog" { CursorKind::Catalog } else { CursorKind::Table };
        return intent(kind, &trailing, None, Confidence::Medium);
    }
    if !trailing.qualifier_parts.is_empty() {
        if let Some(target) = target_source {
            return intent(CursorKind::AliasColumn, &trailing, Some(target.id.clone()), Confidence::High);
        }
    }
    if introducer(&previous)
        || introducer(&word_before_replacement)
        || introducer(&word_before_trailing)
        || previous == "from"
        || previous == "join"
        || word_before_replacement == "from"
        || word_before_replacement == "join"
        || table_list_continuation
    {
        return intent(CursorKind::Table, &trailing, None, Confidence::High);
    }
    if matches!(previous.as_str(), "call" | "exec" | "execute") {
        return intent(CursorKind::Routine, &trailing, None, Confidence::High);
    }
    if previous == "set" {
        let confidence = if sources.is_empty() { Confidence::Low } else { Confidence::Medium };
        return intent(CursorKind::UpdateColumn, &trailing, None, confidence);
    }
    if ["where", "on", "and", "or", "having", "by", "select"].contains(&previous.as_str())
        && !sources.is_empty()
        && !is_before_word(tokens, cursor, "from")
    {
        let kind = if previous == "on" { CursorKind::JoinCondition } else { CursorKind::Column };
        return intent(kind, &trailing, None, Confidence::Medium);
    }
    intent(CursorKind::Keyword, &trailing, None, Confidence::Low)
}

/// `buildSqlSemanticModel(sql, cursor, { databaseType, dialect })` (the scanner window path).
pub fn build_model<'a>(
    sql: &'a str,
    cursor: usize,
    database_type: Option<&str>,
    dialect_hint: Option<&str>,
) -> Model<'a> {
    let mut safe_cursor = cursor.min(sql.len());
    while !sql.is_char_boundary(safe_cursor) {
        safe_cursor -= 1;
    }
    let dialect = tokens::semantic_dialect_for(database_type, dialect_hint);
    let window = tokens::resolve_statement_window(sql, safe_cursor, dialect.id);
    let window_sql = &sql[window.from..window.to];
    let window_cursor = safe_cursor.saturating_sub(window.from);
    let local = tokens::tokenize(window_sql, dialect.id, TokenizeOptions::default());
    let local_span = find_active_statement_span(window_sql, &local, window_cursor);
    let all_tokens: Vec<Token> = local
        .into_iter()
        .map(|mut token| {
            token.span = Span::new(token.span.start + window.from, token.span.end + window.from);
            token
        })
        .collect();
    let statement_span = Span::new(local_span.start + window.from, local_span.end + window.from);
    let tokens: Vec<Token> = all_tokens
        .iter()
        .filter(|item| {
            item.span.end > statement_span.start
                && item.span.start < statement_span.end
                && item.kind != TokenKind::Comment
        })
        .cloned()
        .collect();
    let kind = statement_kind(&tokens);
    let suppressed = is_suppressed_context(&all_tokens, safe_cursor);
    let cte_sources = parse_cte_sources(&tokens, &dialect);
    let state = ParseState {
        dialect,
        tokens: &tokens,
        statement_kind: kind,
        cte_sources,
        expand_grouped_sources: false,
        grouped_source_scopes: None,
    };
    let row_sources = parse_row_sources(&state, safe_cursor);
    let projections = parse_select_projections(&tokens, &dialect);
    let cursor_intent = build_cursor_intent(&tokens, safe_cursor, &row_sources, &dialect, suppressed, kind);
    let clause_spans = clause_spans(&tokens);
    Model {
        dialect,
        sql,
        cursor: safe_cursor,
        statement: Statement { kind, span: statement_span },
        tokens: all_tokens,
        row_sources,
        projections,
        cursor_intent,
        clause_spans,
    }
}

// ---------------------------------------------------------------------------------------------
// Model readers (`lib/sql/semantic/completion.ts`)
// ---------------------------------------------------------------------------------------------

impl Model<'_> {
    fn select_star_token(&self) -> Option<(usize, &Token)> {
        if self.cursor_intent.kind != CursorKind::Star {
            return None;
        }
        let range = self.cursor_intent.replacement_range;
        self.tokens.iter().enumerate().find(|(_, token)| token.text == "*" && token.span == range)
    }

    fn select_start_before(&self, star: &Token) -> Option<usize> {
        self.tokens.iter().enumerate().rev().find_map(|(index, token)| {
            (token.span.end <= star.span.start
                && token.depth == star.depth
                && token.kind == TokenKind::Word
                && token.normalized == "select")
                .then_some(index)
        })
    }

    /// `sqlSemanticSelectStarTableSources`.
    pub fn select_star_table_sources(&self) -> Vec<&RowSource> {
        let Some((_, star)) = self.select_star_token() else { return Vec::new() };
        if let Some(target_id) = &self.cursor_intent.target_source_id {
            return self
                .row_sources
                .iter()
                .find(|source| &source.id == target_id)
                .filter(|target| target.kind == RowSourceKind::Table)
                .into_iter()
                .collect();
        }
        if !self.cursor_intent.qualifier_parts.is_empty() {
            return Vec::new();
        }
        let Some(select_index) = self.select_start_before(star) else { return Vec::new() };
        let select_start = self.tokens[select_index].span.start;
        let block: Vec<&RowSource> = self
            .row_sources
            .iter()
            .filter(|source| {
                source.source_span.start >= select_start
                    && self.tokens.iter().find(|token| token.span.start == source.source_span.start).map(|t| t.depth)
                        == Some(star.depth)
            })
            .collect();
        if block.iter().all(|source| source.kind == RowSourceKind::Table) {
            block
        } else {
            Vec::new()
        }
    }

    /// `sqlSemanticSelectStarQualifierSql`.
    pub fn select_star_qualifier_sql(&self) -> Option<String> {
        let (star_index, _) = self.select_star_token()?;
        let mut index = star_index.checked_sub(1)?;
        if self.tokens[index].text != "." {
            return None;
        }
        let qualifier_end = self.tokens[index].span.start;
        index = index.checked_sub(1)?;
        if !self.tokens[index].is_identifier() {
            return None;
        }
        let mut qualifier_start = self.tokens[index].span.start;
        while index >= 2 && self.tokens[index - 1].text == "." && self.tokens[index - 2].is_identifier() {
            index -= 2;
            qualifier_start = self.tokens[index].span.start;
        }
        let text = self.sql[qualifier_start..qualifier_end].trim();
        (!text.is_empty()).then(|| text.to_string())
    }

    /// `activeProjectionAliasClause`.
    fn active_projection_alias_clause(&self) -> Option<&'static str> {
        let words: Vec<&str> = self
            .tokens
            .iter()
            .filter(|token| token.span.end <= self.cursor && token.kind == TokenKind::Word)
            .map(|token| token.normalized.as_str())
            .collect();
        for index in (0..words.len()).rev() {
            let previous = index.checked_sub(1).map(|i| words[i]);
            match words[index] {
                "by" if previous == Some("order") => return Some("orderBy"),
                "by" if previous == Some("group") => return Some("groupBy"),
                "having" => return Some("having"),
                "where" => return Some("where"),
                "from" | "join" | "select" => return None,
                _ => {}
            }
        }
        None
    }

    /// `sqlSemanticProjectionAliasColumns`, as names.
    pub fn projection_alias_names(&self) -> Vec<String> {
        let Some(clause) = self.active_projection_alias_clause() else { return Vec::new() };
        let visibility = self.dialect.projection_alias_visibility;
        let visible = match clause {
            "where" => visibility.where_,
            "groupBy" => visibility.group_by,
            "having" => visibility.having,
            _ => visibility.order_by,
        };
        if !visible {
            return Vec::new();
        }
        self.projections
            .iter()
            .filter(|projection| !projection.name.is_empty())
            .map(|projection| projection.name.clone())
            .collect()
    }

    /// `semanticMutationTarget`.
    pub fn mutation_target(&self) -> Option<&RowSource> {
        match &self.cursor_intent.target_source_id {
            Some(id) => self.row_sources.iter().find(|source| &source.id == id),
            None => self.row_sources.iter().find(|source| source.kind == RowSourceKind::MutationTarget),
        }
    }
}
