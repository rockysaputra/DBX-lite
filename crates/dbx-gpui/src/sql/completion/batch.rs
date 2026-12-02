//! Batch column selection in the completion popup: a port of `lib/editor/batchColumnSelection.ts`.

use super::BatchSelectionMode;

/// `batchColumnSelectionColumnList`.
pub fn column_list(candidates: &[String], mode: BatchSelectionMode, qualifier: Option<&str>) -> String {
    candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| match qualifier.filter(|q| !q.is_empty()) {
            Some(q) if mode == BatchSelectionMode::Select && index > 0 => format!("{q}.{candidate}"),
            _ => candidate.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `shouldResolveSqlColumnCompletion`.
pub fn should_resolve(
    suggest_columns: bool,
    has_referenced_tables: bool,
    prefix: &str,
    typed_activation: bool,
    select_list_column_context: bool,
) -> bool {
    suggest_columns && has_referenced_tables && (!prefix.is_empty() || typed_activation || select_list_column_context)
}

/// `batchColumnSelectionReplaceTo`.
pub fn replace_to(
    to: usize,
    mode: BatchSelectionMode,
    next_character: Option<char>,
    replace_closing_quote: Option<char>,
) -> usize {
    if (replace_closing_quote.is_some() && replace_closing_quote == next_character)
        || (mode == BatchSelectionMode::Insert && next_character == Some(')'))
    {
        to + 1
    } else {
        to
    }
}

/// `isBatchColumnSelectionCompletionActive`.
pub fn is_active(status: Option<&str>) -> bool {
    status == Some("active")
}

const INSERT_SOURCE_WORDS: &[&str] = &["values", "value", "select", "with", "default", "overriding", "table"];
const STATEMENT_START_WORDS: &[&str] = &[
    "select", "with", "insert", "update", "delete", "merge", "replace", "create", "alter", "drop", "truncate", "call",
    "exec", "execute", "explain", "show", "set", "use", "grant", "revoke", "begin", "commit", "rollback", "declare",
];
const LIST_SCAN_LIMIT: usize = 8192;
const IDENTIFIER_SCAN_LIMIT: usize = 256;

fn closing_quote(c: char) -> Option<char> {
    match c {
        '"' => Some('"'),
        '`' => Some('`'),
        '[' => Some(']'),
        _ => None,
    }
}

fn is_identifier_part(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// `insertColumnIdentifierEnd` (offsets in characters of `text`).
pub fn insert_column_identifier_end(text: &[char], from: usize, to: usize) -> usize {
    if from >= to {
        return to;
    }
    let limit = text.len().min(to + IDENTIFIER_SCAN_LIMIT);
    let Some(close) = text.get(from).copied().and_then(closing_quote) else {
        let mut end = to;
        while end < limit && is_identifier_part(text[end]) {
            end += 1;
        }
        return if end >= limit && limit < text.len() { to } else { end };
    };
    let mut index = from + 1;
    while index < to {
        if text[index] == close {
            if text.get(index + 1) != Some(&close) {
                return to;
            }
            index += 1;
        }
        index += 1;
    }
    let mut index = to;
    while index < limit && text[index] != '\n' {
        if text[index] == close {
            if text.get(index + 1) != Some(&close) {
                return index + 1;
            }
            index += 1;
        }
        index += 1;
    }
    to
}

struct Trivia {
    index: usize,
    saw_comment: bool,
    newline: bool,
    truncated: bool,
}

fn skip_trivia(text: &[char], start: usize, limit: usize) -> Trivia {
    let mut t = Trivia { index: start, saw_comment: false, newline: false, truncated: false };
    let mut truncated = false;
    while t.index < limit && !truncated {
        let c = text[t.index];
        if c == '\n' {
            t.newline = true;
        }
        if crate::sql::tokens::is_js_space(c) {
            t.index += 1;
        } else if c == '-' && text.get(t.index + 1) == Some(&'-') {
            t.saw_comment = true;
            while t.index < limit && text[t.index] != '\n' {
                t.index += 1;
            }
        } else if c == '/' && text.get(t.index + 1) == Some(&'*') {
            t.saw_comment = true;
            let mut end = t.index + 2;
            while end + 1 < limit && !(text[end] == '*' && text[end + 1] == '/') {
                end += 1;
            }
            if end + 1 < limit {
                t.index = end + 2;
            } else {
                t.index = text.len().min(limit);
                truncated = limit < text.len();
            }
        } else {
            break;
        }
    }
    t.truncated = truncated || (t.index >= limit && limit < text.len());
    t
}

fn word_at(text: &[char], index: usize, limit: usize) -> (String, bool) {
    let mut end = index;
    while end < limit && is_identifier_part(text[end]) {
        end += 1;
    }
    (text[index..end].iter().collect(), end >= limit && limit < text.len())
}

enum TailKind {
    Truncated,
    Closed { has_source: bool },
    End,
    Values,
}

struct Tail {
    kind: TailKind,
    at: usize,
    first_significant: Option<char>,
    saw_comment: bool,
}

fn scan_tail(text: &[char], start: usize) -> Tail {
    let limit = text.len().min(start + LIST_SCAN_LIMIT);
    let mut index = start;
    let mut depth = 0i32;
    let mut saw_comment = false;
    let mut first: Option<char> = None;
    let mut at_line_start = false;
    let tail = |kind, at, first, saw_comment| Tail { kind, at, first_significant: first, saw_comment };
    while index < limit {
        let trivia = skip_trivia(text, index, limit);
        saw_comment |= trivia.saw_comment;
        at_line_start |= trivia.newline;
        index = trivia.index;
        if trivia.truncated {
            return tail(TailKind::Truncated, index, first, saw_comment);
        }
        if index >= limit {
            break;
        }
        let c = text[index];
        if depth == 0 && c == ')' {
            let after_limit = text.len().min(index + 1 + LIST_SCAN_LIMIT);
            let after = skip_trivia(text, index + 1, after_limit);
            let next = (!after.truncated).then(|| word_at(text, after.index, after_limit));
            let has_source = match next {
                None => true,
                Some((word, truncated)) => {
                    truncated
                        || text.get(after.index) == Some(&'(')
                        || INSERT_SOURCE_WORDS.contains(&word.to_lowercase().as_str())
                }
            };
            return tail(TailKind::Closed { has_source }, index, first, saw_comment);
        }
        if depth == 0 && c == ';' {
            return tail(TailKind::End, index, first, saw_comment);
        }
        if is_identifier_part(c) {
            let (word, truncated) = word_at(text, index, limit);
            let normalized = word.to_lowercase();
            if depth == 0 && (normalized == "values" || normalized == "value") {
                return tail(TailKind::Values, index, first, saw_comment);
            }
            if depth == 0 && at_line_start && STATEMENT_START_WORDS.contains(&normalized.as_str()) {
                return tail(TailKind::End, index, first, saw_comment);
            }
            first.get_or_insert(c);
            index += word.chars().count();
            if truncated {
                return tail(TailKind::Truncated, index, first, saw_comment);
            }
        } else {
            first.get_or_insert(c);
            let close = if c == '\'' { Some('\'') } else { closing_quote(c) };
            if let Some(close) = close {
                let mut i = index + 1;
                let mut found = None;
                while i < limit {
                    if text[i] == close {
                        if text.get(i + 1) != Some(&close) {
                            found = Some(i + 1);
                            break;
                        }
                        i += 1;
                    }
                    i += 1;
                }
                match found {
                    Some(end) => index = end,
                    None => {
                        index = limit;
                        if limit < text.len() {
                            return tail(TailKind::Truncated, index, first, saw_comment);
                        }
                    }
                }
            } else {
                if c == '(' {
                    depth += 1;
                } else if c == ')' {
                    depth -= 1;
                }
                index += 1;
            }
        }
        at_line_start = false;
    }
    let kind = if limit < text.len() { TailKind::Truncated } else { TailKind::End };
    tail(kind, index, first, saw_comment)
}

/// `batchColumnSelectionInsertReplacement` → `(replaceTo, insert)` (offsets in characters).
pub fn insert_replacement(
    document: &str,
    from: usize,
    to: usize,
    columns: &str,
    values_keyword: &str,
    value_count: usize,
) -> (usize, String) {
    let text: Vec<char> = document.chars().collect();
    let identifier_end = insert_column_identifier_end(&text, from, to);
    let tail = scan_tail(&text, identifier_end);
    let values = (1..=value_count).map(|i| format!("${{{i}:value}}")).collect::<Vec<_>>().join(", ");
    let with_values = format!("{columns}) {values_keyword} ({values})");
    if let Some(first) = tail.first_significant {
        return (identifier_end, if first == ',' { columns.to_string() } else { format!("{columns}, ") });
    }
    match tail.kind {
        TailKind::Closed { has_source } => {
            if has_source || tail.saw_comment {
                (identifier_end, columns.to_string())
            } else {
                (tail.at + 1, with_values)
            }
        }
        TailKind::Values => {
            let space = text.get(identifier_end).is_some_and(|c| crate::sql::tokens::is_js_space(*c));
            (identifier_end, format!("{columns}){}", if space { "" } else { " " }))
        }
        TailKind::Truncated => (identifier_end, columns.to_string()),
        TailKind::End => (identifier_end, with_values),
    }
}
