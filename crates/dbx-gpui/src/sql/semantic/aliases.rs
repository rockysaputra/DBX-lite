//! Alias highlight groups: a port of `lib/sql/semantic/aliasHighlights.ts`
//! (`sqlAliasHighlightGroups`) and the range choice of `lib/editor/codemirrorSqlAliasHighlights.ts`.
//!
//! Offsets are byte offsets into the SQL (Vue counts UTF-16 units; the two agree on ASCII).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use super::model::{query_block_sources, GroupedSourceScope, RowSource};
use crate::sql::tokens::{self, Dialect, Span, Token, TokenKind, TokenizeOptions};

/// `MAX_ALIAS_HIGHLIGHT_SQL_LENGTH`.
pub const MAX_ALIAS_HIGHLIGHT_SQL_LENGTH: usize = 128 * 1024;

const SET_OPERATORS: &[&str] = &["union", "intersect", "except"];
/// MySQL aliases and SQL Server default collations compare identifiers case-insensitively.
const CASE_INSENSITIVE_ALIAS_DIALECTS: &[&str] = &["mysql", "sqlserver", "sqlite"];

/// `SqlAliasHighlightGroup`: an alias declaration, the qualifiers that name it (`o` of `o.id`) and
/// the whole qualified references (`o.id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasHighlightGroup {
    pub declaration: Span,
    pub qualifiers: Vec<Span>,
    pub references: Vec<Span>,
}

struct QueryBlock {
    start: usize,
    end: usize,
    depth: usize,
    parent: Option<usize>,
    /// The JS `Map` in insertion order: alias key to its group, `None` when shadowed.
    aliases: Vec<(String, Option<usize>)>,
    sources: Vec<Span>,
}

impl QueryBlock {
    fn alias(&self, key: &str) -> Option<Option<usize>> {
        self.aliases.iter().find(|(name, _)| name == key).map(|(_, group)| *group)
    }

    /// `Map.set`: an existing key keeps its position.
    fn set_alias(&mut self, key: String, group: Option<usize>) {
        match self.aliases.iter_mut().find(|(name, _)| *name == key) {
            Some(entry) => entry.1 = group,
            None => self.aliases.push((key, group)),
        }
    }
}

fn last_block(blocks: &[QueryBlock], predicate: impl Fn(&QueryBlock) -> bool) -> Option<usize> {
    blocks.iter().rposition(predicate)
}

/// `sqlAliasHighlightGroups(sql, { databaseType, dialect })`. The input is one statement; every
/// span is relative to it.
pub fn alias_highlight_groups(
    sql: &str,
    database_type: Option<&str>,
    dialect_hint: Option<&str>,
) -> Vec<AliasHighlightGroup> {
    if sql.len() > MAX_ALIAS_HIGHLIGHT_SQL_LENGTH {
        return Vec::new();
    }
    let dialect = tokens::semantic_dialect_for(database_type, dialect_hint);
    let mysql = dialect.id == "mysql";
    let all_tokens = tokens::tokenize(
        sql,
        dialect.id,
        TokenizeOptions {
            mysql_dash_comment_requires_whitespace: mysql,
            mysql_backslash_escape: mysql,
            mysql_double_quote_is_string: mysql,
        },
    );
    if all_tokens.iter().any(|token| token.closed == Some(false)) {
        return Vec::new();
    }
    let tokens: Vec<Token> = all_tokens.into_iter().filter(|token| token.kind != TokenKind::Comment).collect();
    if tokens.len() > 20_000 {
        return Vec::new();
    }
    let mut parentheses: i64 = 0;
    for token in &tokens {
        if token.text == "(" {
            parentheses += 1;
        }
        if token.text == ")" {
            parentheses -= 1;
            if parentheses < 0 {
                return Vec::new();
            }
        }
    }
    if parentheses != 0 {
        return Vec::new();
    }
    let tokens_by_start: HashMap<usize, usize> =
        tokens.iter().enumerate().map(|(index, token)| (token.span.start, index)).collect();
    let name_of = |token: &Token| alias_key(token, &dialect);

    let mut blocks: Vec<QueryBlock> = Vec::new();
    let mut arena: Vec<AliasHighlightGroup> = Vec::new();

    for index in 0..tokens.len() {
        let token = &tokens[index];
        if token.kind != TokenKind::Word || token.normalized != "select" {
            continue;
        }
        if blocks.len() >= 128 {
            return Vec::new();
        }
        let mut end = index + 1;
        while end < tokens.len() {
            let next = &tokens[end];
            if next.depth < token.depth
                || next.text == ";"
                || (next.depth == token.depth
                    && next.kind == TokenKind::Word
                    && SET_OPERATORS.contains(&next.normalized.as_str()))
            {
                break;
            }
            end += 1;
        }
        let grouped: RefCell<Vec<GroupedSourceScope>> = RefCell::new(Vec::new());
        let sources = query_block_sources(&tokens[index..end], dialect, Some(&grouped));
        let mut scopes: Vec<(Option<usize>, Option<usize>, usize, Vec<RowSource>)> =
            vec![(Some(index), Some(end), token.depth, sources)];
        for scope in grouped.into_inner() {
            let start = tokens.iter().position(|candidate| candidate.span.start >= scope.span.start);
            let end = tokens.iter().position(|candidate| candidate.span.start >= scope.span.end);
            scopes.push((start, end, scope.depth, scope.sources));
        }
        for (start, end, depth, sources) in scopes {
            // `findIndex` gives -1 when nothing matches: such a scope is skipped.
            let (Some(start), Some(end)) = (start, end) else { continue };
            if end <= start {
                continue;
            }
            if blocks.len() >= 128 {
                return Vec::new();
            }
            let mut block = QueryBlock { start, end, depth, parent: None, aliases: Vec::new(), sources: Vec::new() };
            for source in &sources {
                // Only exclude the source name itself; table-function arguments can reference aliases.
                if let Some(name) = &source.qualified_name {
                    block.sources.push(name.span);
                }
                let Some(alias_span) = source.alias_span else {
                    // An unaliased local table also hides an outer alias with the same name.
                    let local = source
                        .qualified_name
                        .as_ref()
                        .and_then(|name| name.parts.last())
                        .and_then(|part| tokens_by_start.get(&part.span.start));
                    if let Some(&local) = local {
                        block.set_alias(name_of(&tokens[local]), None);
                    }
                    continue;
                };
                let Some(&declaration) = tokens_by_start.get(&alias_span.start) else { continue };
                let key = name_of(&tokens[declaration]);
                if block.alias(&key).is_some() {
                    block.set_alias(key, None);
                } else {
                    arena.push(AliasHighlightGroup {
                        declaration: alias_span,
                        qualifiers: Vec::new(),
                        references: Vec::new(),
                    });
                    block.set_alias(key, Some(arena.len() - 1));
                }
            }
            blocks.push(block);
        }
    }

    // Group scopes can be found before their nested SELECTs: containment is set only after every
    // scope is known, so inner names never leak into the enclosing query.
    blocks.sort_by(|left, right| left.start.cmp(&right.start).then(right.end.cmp(&left.end)));
    for index in 0..blocks.len() {
        let (start, end, depth) = (blocks[index].start, blocks[index].end, blocks[index].depth);
        blocks[index].parent = last_block(&blocks[..index], |candidate| {
            candidate.depth < depth && candidate.start <= start && candidate.end >= end
        });
    }

    for index in 0..tokens.len().saturating_sub(2) {
        let qualifier = &tokens[index];
        let column = &tokens[index + 2];
        if !qualifier.is_identifier()
            || tokens[index + 1].text != "."
            || (column.text != "*" && !column.is_identifier())
        {
            continue;
        }
        // Not schema.table.column, nor a qualified function call.
        if index > 0 && tokens[index - 1].text == "." {
            continue;
        }
        if tokens.get(index + 3).is_some_and(|next| next.text == "." || next.text == "(") {
            continue;
        }
        let Some(block) = last_block(&blocks, |candidate| candidate.start <= index && index < candidate.end) else {
            continue;
        };
        if blocks[block].sources.iter().any(|span| span.start <= qualifier.span.start && column.span.end <= span.end) {
            continue;
        }
        let key = name_of(qualifier);
        let mut owner = Some(block);
        while let Some(current) = owner {
            if blocks[current].alias(&key).is_some() {
                break;
            }
            owner = blocks[current].parent;
        }
        let Some(Some(group)) = owner.and_then(|owner| blocks[owner].alias(&key)) else { continue };
        arena[group].qualifiers.push(qualifier.span);
        arena[group].references.push(Span::new(qualifier.span.start, column.span.end));
    }

    // Unreferenced declarations stay: the declaration itself is highlighted when the caret is on
    // it. Only shadowed (`None`) entries produce nothing.
    let mut groups = Vec::new();
    for block in &blocks {
        for (_, group) in &block.aliases {
            if let Some(group) = group {
                groups.push(arena[*group].clone());
            }
        }
    }
    groups
}

/// `nameOf`: the dialect's identifier normalization; MySQL, SQL Server and SQLite also fold ASCII
/// capitals of quoted names.
fn alias_key(token: &Token, dialect: &Dialect) -> String {
    let name =
        dialect.normalize_identifier(&tokens::unquote_identifier(token), token.kind == TokenKind::QuotedIdentifier);
    if CASE_INSENSITIVE_ALIAS_DIALECTS.contains(&dialect.id) {
        name.to_ascii_lowercase()
    } else {
        name
    }
}

/// The ranges `createSqlAliasHighlights` marks for a caret at `cursor` in `sql` (the whole
/// document): the statement window around the caret, the group whose declaration or one of whose
/// qualifiers holds the caret (ends inclusive), then that declaration and every reference.
pub fn alias_highlight_ranges(
    sql: &str,
    cursor: usize,
    database_type: Option<&str>,
    dialect_hint: Option<&str>,
) -> Vec<Range<usize>> {
    let dialect = tokens::semantic_dialect_for(database_type, dialect_hint);
    let window = tokens::resolve_statement_window(sql, cursor.min(sql.len()), dialect.id);
    if window.to - window.from > MAX_ALIAS_HIGHLIGHT_SQL_LENGTH {
        return Vec::new();
    }
    let Some(statement) = sql.get(window.from..window.to) else { return Vec::new() };
    let groups = alias_highlight_groups(statement, database_type, dialect_hint);
    ranges_for_cursor(&groups, cursor.saturating_sub(window.from), window.from)
}

/// The group under `local_cursor` (relative to the statement) as document ranges.
pub fn ranges_for_cursor(groups: &[AliasHighlightGroup], local_cursor: usize, offset: usize) -> Vec<Range<usize>> {
    let contains = |span: &Span| span.start <= local_cursor && local_cursor <= span.end;
    let Some(group) = groups.iter().find(|group| contains(&group.declaration) || group.qualifiers.iter().any(contains))
    else {
        return Vec::new();
    };
    std::iter::once(&group.declaration)
        .chain(group.references.iter())
        .map(|span| span.start + offset..span.end + offset)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(sql: &str, cursor: usize, db: &str) -> Vec<String> {
        alias_highlight_ranges(sql, cursor, Some(db), None).into_iter().map(|r| sql[r].to_string()).collect()
    }

    #[test]
    fn declaration_and_references_highlight_together() {
        let sql = "SELECT o.id, o.total FROM orders o WHERE o.id = 1";
        // Caret on the declaration.
        let at = sql.find(" o WHERE").unwrap() + 1;
        assert_eq!(texts(sql, at, "postgres"), ["o", "o.id", "o.total", "o.id"]);
        // Caret on a qualifier.
        assert_eq!(texts(sql, 8, "postgres"), ["o", "o.id", "o.total", "o.id"]);
        // Caret on a column name: nothing.
        assert!(texts(sql, 10, "postgres").is_empty());
    }

    #[test]
    fn inner_aliases_stay_inside_their_query() {
        let sql = "SELECT a.id FROM t a WHERE EXISTS (SELECT 1 FROM u a WHERE a.x = 1)";
        let inner = sql.find("a.x").unwrap();
        let ranges = texts(sql, inner, "postgres");
        assert_eq!(ranges, ["a", "a.x"]);
        let outer = texts(sql, 7, "postgres");
        assert_eq!(outer, ["a", "a.id"]);
    }

    #[test]
    fn sqlserver_compares_quoted_aliases_case_insensitively() {
        let sql = "SELECT [O].id FROM orders o";
        assert_eq!(texts(sql, 8, "sqlserver"), ["o", "[O].id"]);
        // PostgreSQL keeps a quoted name's case.
        assert!(texts("SELECT \"O\".id FROM orders o", 8, "postgres").is_empty());
    }

    #[test]
    fn unbalanced_or_unclosed_sql_has_no_groups() {
        assert!(alias_highlight_groups("SELECT o.id FROM (orders o", Some("postgres"), None).is_empty());
        assert!(alias_highlight_groups("SELECT 'x FROM orders o", Some("postgres"), None).is_empty());
    }
}
