//! The WHERE / ORDER BY condition editor's language support (P2.6 Ruling R5): column and AND / OR
//! suggestions (`composables/useDataGridConditionEditor.ts`), quote completion
//! (`completeDataGridConditionQuote`), syntax colours (`lib/dataGrid/dataGridConditionHighlight.ts`)
//! and the column options (`lib/dataGrid/dataGridConditionCompletion.ts`).
//!
//! Offsets are byte offsets (Vue's are UTF-16; they agree on ASCII text).

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::DatabaseType;

use crate::sql::completion::quoting::{quote_sql_identifier, ApplyDialect};
use crate::sql::completion::ranking::{matches_identifier_search, pinyin_aware_match_score};
use crate::sql::completion::{
    code_mirror_dialect, database_type_name, js_regex, CompletionItem, ConditionMode, ItemKind,
};

/// `DataGridConditionColumnSuggestion`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConditionColumn {
    pub name: String,
    pub insert_text: Option<String>,
    pub comment: Option<String>,
}

/// `DataGridConditionSuggestionKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    Column,
    Keyword,
    History,
}

/// `DataGridConditionSuggestion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub value: String,
    pub insert_text: Option<String>,
    pub kind: SuggestionKind,
    pub comment: Option<String>,
}

/// `DataGridConditionCompletionTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub token: String,
    pub from: usize,
    pub to: usize,
    pub quoted_identifier: bool,
    pub inside_string: bool,
}

fn floor(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn normalized_identifier_quote(quote: Option<&str>) -> Option<&str> {
    quote.map(str::trim).filter(|q| !q.is_empty() && *q != "'")
}

enum ActiveQuote {
    Identifier { close: String, content_start: usize },
    String,
}

fn active_quote_at(value: &str, cursor: usize, identifier_quote: Option<&str>) -> Option<ActiveQuote> {
    let open = normalized_identifier_quote(identifier_quote);
    let close_of = |open: &str| if open == "[" { "]".to_string() } else { open.to_string() };
    let mut active: Option<(bool, String, usize)> = None; // (identifier, close, content start)
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < cursor {
        match &active {
            None => {
                if let Some(open) = open.filter(|open| bytes[index..].starts_with(open.as_bytes())) {
                    active = Some((true, close_of(open), index + open.len()));
                    index += open.len();
                    continue;
                } else if bytes[index] == b'\'' || (bytes[index] == b'"' && open != Some("\"")) {
                    active = Some((false, (bytes[index] as char).to_string(), index + 1));
                }
            }
            Some((identifier, close, _)) => {
                if !identifier && bytes[index] == b'\\' {
                    index += 2;
                    continue;
                }
                if bytes[index..].starts_with(close.as_bytes()) {
                    let doubled = format!("{close}{close}");
                    if bytes[index..].starts_with(doubled.as_bytes()) && index + doubled.len() <= cursor {
                        index += doubled.len();
                        continue;
                    }
                    index += close.len();
                    active = None;
                    continue;
                }
            }
        }
        index += 1;
    }
    active.map(
        |(identifier, close, content_start)| {
            if identifier {
                ActiveQuote::Identifier { close, content_start }
            } else {
                ActiveQuote::String
            }
        },
    )
}

/// `conditionCompletionTarget`.
pub fn completion_target(
    mode: ConditionMode,
    value: &str,
    selection_start: usize,
    selection_end: usize,
    identifier_quote: Option<&str>,
) -> Target {
    let start = floor(value, selection_start);
    let end = floor(value, selection_end.max(start));
    let quote = if mode == ConditionMode::Where { active_quote_at(value, start, identifier_quote) } else { None };
    match quote {
        Some(ActiveQuote::String) => {
            return Target { token: String::new(), from: start, to: end, quoted_identifier: false, inside_string: true }
        }
        Some(ActiveQuote::Identifier { close, content_start }) => {
            let collapsed = start == end;
            let close_index = if collapsed { value[start..].find(&close).map(|i| i + start) } else { None };
            return Target {
                token: if collapsed {
                    value[content_start.min(start)..start].to_string()
                } else {
                    value[start..end].to_string()
                },
                from: if collapsed { content_start } else { start },
                to: if collapsed { close_index.unwrap_or(end) } else { end },
                quoted_identifier: true,
                inside_string: false,
            };
        }
        None => {}
    }
    if start != end {
        return Target {
            token: value[start..end].to_string(),
            from: start,
            to: end,
            quoted_identifier: false,
            inside_string: false,
        };
    }
    let (back, forward) = match mode {
        ConditionMode::Where => (js_regex!(r"([^\s,()><=!&|]+)$"), js_regex!(r"^([^\s,()><=!&|]+)")),
        ConditionMode::OrderBy => (js_regex!(r"([^\s,()]+)$"), js_regex!(r"^([^\s,()]+)")),
    };
    let token = back.captures(&value[..start]).and_then(|c| c.get(1)).map_or("", |m| m.as_str()).to_string();
    let after = forward.captures(&value[start..]).and_then(|c| c.get(1)).map_or(0, |m| m.as_str().len());
    Target { from: start - token.len(), to: start + after, token, quoted_identifier: false, inside_string: false }
}

#[derive(PartialEq)]
enum Role {
    Field,
    Connector,
    None,
}

fn where_role(value: &str, target: &Target) -> Role {
    if target.inside_string {
        return Role::None;
    }
    if target.quoted_identifier {
        return Role::Field;
    }
    let prefix = value[..target.from].trim_end();
    if js_regex!(r"(?i)(?:^|[\s(])(?:IS(?:\s+NOT)?|(?:NOT\s+)?(?:LIKE|ILIKE|IN|BETWEEN)|SIMILAR\s+TO|REGEXP|RLIKE|GLOB|MATCH)\s*$").is_match(prefix) {
        return Role::None;
    }
    if prefix.is_empty()
        || js_regex!(r"(?i)(?:^|\s)(?:AND|OR|NOT)$").is_match(prefix)
        || js_regex!(r"[,(<>=!~+\-*/]$").is_match(prefix)
    {
        return Role::Field;
    }
    Role::Connector
}

/// `defaultSuggestions(target)`.
pub fn default_suggestions(
    mode: ConditionMode,
    value: &str,
    target: &Target,
    columns: &[ConditionColumn],
) -> Vec<Suggestion> {
    let role = if mode == ConditionMode::Where { where_role(value, target) } else { Role::Field };
    let token = target.token.to_lowercase();
    match role {
        Role::None => Vec::new(),
        Role::Field => {
            if !token.is_empty() && columns.iter().any(|c| c.name.to_lowercase() == token) {
                return Vec::new();
            }
            let mut seen = std::collections::HashSet::new();
            let mut scored: Vec<(Suggestion, i32, usize)> = Vec::new();
            for column in columns {
                if !seen.insert(column.name.clone()) {
                    continue;
                }
                let existing = if token.is_empty() { 0 } else { pinyin_aware_match_score(&column.name, &token) };
                if existing < 0 && !matches_identifier_search(&column.name, &token) {
                    continue;
                }
                let score = if existing < 0 { 50 } else { existing };
                let insert =
                    if target.quoted_identifier { Some(column.name.clone()) } else { column.insert_text.clone() };
                let comment = column.comment.as_deref().map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
                let index = scored.len();
                scored.push((
                    Suggestion {
                        value: column.name.clone(),
                        insert_text: insert.filter(|i| i != &column.name),
                        kind: SuggestionKind::Column,
                        comment,
                    },
                    score,
                    index,
                ));
            }
            scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
            scored.into_iter().map(|(s, _, _)| s).collect()
        }
        Role::Connector => ["AND", "OR"]
            .iter()
            .filter(|k| k.to_lowercase().starts_with(&token) && k.to_lowercase() != token)
            .map(|k| Suggestion {
                value: k.to_string(),
                insert_text: None,
                kind: SuggestionKind::Keyword,
                comment: None,
            })
            .collect(),
    }
}

/// The suggestion state after an edit (`scheduleSuggestions` + `loadSuggestions`, no provider):
/// `(suggestions, replacementRange, highlightedIndex)`.
pub fn suggest(
    mode: ConditionMode,
    value: &str,
    selection: (usize, usize),
    identifier_quote: Option<&str>,
    columns: &[ConditionColumn],
    limit: usize,
) -> (Vec<Suggestion>, Option<(usize, usize)>, Option<usize>) {
    if value.trim().is_empty() {
        return (Vec::new(), None, None);
    }
    let target = completion_target(mode, value, selection.0, selection.1, identifier_quote);
    if target.token.is_empty() && (mode != ConditionMode::Where || value.trim().is_empty()) {
        return (Vec::new(), None, None);
    }
    let mut suggestions = default_suggestions(mode, value, &target, columns);
    suggestions.truncate(limit);
    let highlighted = (mode == ConditionMode::Where
        && suggestions.first().is_some_and(|s| s.kind == SuggestionKind::Column))
    .then_some(0);
    (suggestions, Some((target.from, target.to)), highlighted)
}

/// `accept(index)` for a column / keyword: the new text and caret, or `None` when the target moved.
pub fn accept(
    mode: ConditionMode,
    value: &str,
    selection: (usize, usize),
    identifier_quote: Option<&str>,
    range: (usize, usize),
    suggestion: &Suggestion,
) -> Option<(String, usize)> {
    if suggestion.kind == SuggestionKind::History {
        return Some((suggestion.value.clone(), suggestion.value.len()));
    }
    let current = completion_target(mode, value, selection.0, selection.1, identifier_quote);
    if current.from != range.0 || current.to != range.1 {
        return None;
    }
    let replacement = suggestion.insert_text.as_deref().unwrap_or(&suggestion.value);
    Some((format!("{}{replacement}{}", &value[..range.0], &value[range.1..]), range.0 + replacement.len()))
}

/// `completeDataGridConditionQuote` → `(value, selectionStart, selectionEnd)`.
pub fn complete_quote(value: &str, start: usize, end: usize, quote: char) -> (String, usize, usize) {
    let (start, end) = (floor(value, start), floor(value, end.max(start)));
    if start == end && value[start..].starts_with(quote) {
        return (value.to_string(), start + 1, start + 1);
    }
    let selected = &value[start..end];
    let next = format!("{}{quote}{selected}{quote}{}", &value[..start], &value[end..]);
    if selected.is_empty() {
        (next, start + 1, start + 1)
    } else {
        (next, start + 1, end + 1)
    }
}

/// `DataGridConditionTokenType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionTokenType {
    Keyword,
    Field,
    Value,
    Plain,
}

const CONDITION_KEYWORDS: &[&str] = &[
    "and", "or", "not", "like", "ilike", "rlike", "regexp", "in", "is", "null", "isnull", "notnull", "between",
    "exists", "true", "false", "asc", "desc", "case", "when", "then", "else", "end", "escape",
];

fn quoted_end(chars: &[char], start: usize, quote: char) -> usize {
    let mut i = start + 1;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && quote != ']' {
            i += 2;
            continue;
        }
        if c == quote {
            if chars.get(i + 1) == Some(&quote) && quote != ']' {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

/// `tokenizeDataGridCondition`: adjacent runs of the same type merge.
pub fn highlight_tokens(text: &str) -> Vec<(ConditionTokenType, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens: Vec<(ConditionTokenType, String)> = Vec::new();
    let push = |kind: ConditionTokenType, value: String, tokens: &mut Vec<(ConditionTokenType, String)>| match tokens
        .last_mut()
    {
        Some(last) if last.0 == kind => last.1.push_str(&value),
        _ => tokens.push((kind, value)),
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if matches!(c, '\'' | '"' | '`' | '[') {
            let end = quoted_end(&chars, i, if c == '[' { ']' } else { c }).min(chars.len());
            let kind = if c == '`' || c == '[' { ConditionTokenType::Field } else { ConditionTokenType::Value };
            push(kind, chars[i..end].iter().collect(), &mut tokens);
            i = end;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit())) {
            let mut end = i;
            while end < chars.len() && (chars[end].is_numeric() || chars[end] == '.') {
                end += 1;
            }
            if matches!(chars.get(end), Some('e' | 'E')) {
                let sign = matches!(chars.get(end + 1), Some('+' | '-'));
                let digit_at = if sign { end + 2 } else { end + 1 };
                if chars.get(digit_at).is_some_and(|d| d.is_ascii_digit()) {
                    end = digit_at;
                    while end < chars.len() && chars[end].is_ascii_digit() {
                        end += 1;
                    }
                }
            }
            push(ConditionTokenType::Value, chars[i..end].iter().collect(), &mut tokens);
            i = end;
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' {
            let mut end = i + 1;
            while end < chars.len() && (chars[end].is_alphanumeric() || matches!(chars[end], '_' | '$' | '.')) {
                end += 1;
            }
            let word: String = chars[i..end].iter().collect();
            let keyword = !word.contains('.')
                && !word.contains('$')
                && CONDITION_KEYWORDS.contains(&word.to_lowercase().as_str());
            push(if keyword { ConditionTokenType::Keyword } else { ConditionTokenType::Field }, word, &mut tokens);
            i = end;
            continue;
        }
        push(ConditionTokenType::Plain, c.to_string(), &mut tokens);
        i += 1;
    }
    tokens
}

/// `dataGridConditionColumnOptions`.
pub fn column_options(columns: &[ConditionColumn], database_type: Option<&str>) -> Vec<ConditionColumn> {
    let dialect = ApplyDialect::parse(code_mirror_dialect(database_type));
    columns
        .iter()
        .map(|c| ConditionColumn {
            name: c.name.clone(),
            insert_text: Some(quote_sql_identifier(&c.name, dialect)),
            comment: c.comment.clone(),
        })
        .collect()
}

/// `dataGridConditionIdentifierQuote`.
pub fn identifier_quote(database_type: Option<&str>, runtime_quote: Option<&str>) -> Option<String> {
    if let Some(runtime) = runtime_quote {
        return (!runtime.is_empty()).then(|| runtime.to_string());
    }
    let dialect = crate::sql::tokens::semantic_dialect_for(database_type, None);
    dialect.identifier_quotes.first().map(|q| q.to_string())
}

/// The condition suggestions as completion items (`sql::completion::complete_condition`).
pub fn complete_condition(
    text: &str,
    cursor: usize,
    mode: ConditionMode,
    columns: &[ColumnInfo],
    db: Option<DatabaseType>,
) -> Vec<CompletionItem> {
    let db = db.map(database_type_name);
    let input: Vec<ConditionColumn> = columns
        .iter()
        .map(|c| ConditionColumn { name: c.name.clone(), insert_text: None, comment: c.comment.clone() })
        .collect();
    let options = column_options(&input, db);
    let quote = identifier_quote(db, None);
    let (suggestions, range, _) = suggest(mode, text, (cursor, cursor), quote.as_deref(), &options, 8);
    let range = range.unwrap_or((cursor, cursor));
    suggestions
        .into_iter()
        .map(|s| {
            let kind = if s.kind == SuggestionKind::Keyword { ItemKind::Keyword } else { ItemKind::Column };
            let mut item = CompletionItem::new(s.value.clone(), kind, 0.0);
            item.detail = s.comment.clone();
            item.apply = s.insert_text.clone();
            item.insert = s.insert_text.unwrap_or(s.value);
            item.replace = range.0..range.1;
            item
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<ConditionColumn> {
        ["id", "customer_id", "status", "created_at"]
            .iter()
            .map(|n| ConditionColumn { name: n.to_string(), ..Default::default() })
            .collect()
    }

    #[test]
    fn where_input_completes_columns() {
        let (suggestions, range, highlighted) = suggest(ConditionMode::Where, "st", (2, 2), None, &columns(), 8);
        assert_eq!(suggestions[0].value, "status");
        assert_eq!(range, Some((0, 2)));
        assert_eq!(highlighted, Some(0));
        let (text, caret) = accept(ConditionMode::Where, "st", (2, 2), None, (0, 2), &suggestions[0]).unwrap();
        assert_eq!((text.as_str(), caret), ("status", 6));
        let (after, _, _) = suggest(ConditionMode::Where, "id = 1 a", (8, 8), None, &columns(), 8);
        assert_eq!(after.iter().map(|s| s.value.as_str()).collect::<Vec<_>>(), ["AND"]);
        assert!(suggest(ConditionMode::Where, "status = 'o", (11, 11), None, &columns(), 8).0.is_empty());
    }

    #[test]
    fn order_by_input_highlights() {
        let tokens = highlight_tokens("created_at DESC, id ASC");
        assert_eq!(tokens[0], (ConditionTokenType::Field, "created_at".to_string()));
        assert_eq!(tokens[2], (ConditionTokenType::Keyword, "DESC".to_string()));
        assert_eq!(highlight_tokens("x = 'a'").last().map(|t| t.0), Some(ConditionTokenType::Value));
    }
}
