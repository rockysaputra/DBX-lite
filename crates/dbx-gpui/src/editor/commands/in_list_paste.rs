//! ExPaste (`exPasteSqlInCondition`): clipboard (or selected) text as `IN ('a', 'b')`
//! (`lib/sql/sqlInListPaste.ts` and QE:1745 `pasteClipboardAsSqlInCondition`).

use std::sync::OnceLock;

use regex::Regex;

use super::{CommandResult, Edit, Lines, Selection};

pub const MAX_SOURCE_LENGTH: usize = 1024 * 1024;
pub const MAX_VALUES: usize = 10_000;

/// `SqlInListPasteError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InListError {
    Empty,
    NotList,
    TooLarge,
    TooManyValues,
}

impl InListError {
    pub fn as_str(self) -> &'static str {
        match self {
            InListError::Empty => "empty",
            InListError::NotList => "not-list",
            InListError::TooLarge => "too-large",
            InListError::TooManyValues => "too-many-values",
        }
    }

    /// The toast of `pasteClipboardAsSqlInCondition` and its `{limit}`.
    pub fn toast(self) -> (&'static str, usize) {
        match self {
            InListError::TooLarge => ("editor.exPasteTooLarge", MAX_SOURCE_LENGTH),
            InListError::TooManyValues => ("editor.exPasteTooManyValues", MAX_VALUES),
            InListError::NotList => ("editor.exPasteNotList", 0),
            InListError::Empty => ("editor.exPasteNoValues", 0),
        }
    }
}

/// `SqlInListPasteResult::ok`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InCondition {
    pub sql: String,
    pub value_count: usize,
}

/// The `sqlFormatter.keywordCase` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordCase {
    Preserve,
    Upper,
    Lower,
}

impl KeywordCase {
    pub fn parse(value: &str) -> Self {
        match value {
            "lower" => KeywordCase::Lower,
            "preserve" => KeywordCase::Preserve,
            _ => KeywordCase::Upper,
        }
    }
}

struct Value {
    value: String,
    quoted: bool,
}

struct Parsed {
    values: Vec<Value>,
    explicit_list: bool,
}

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("in-list regex"))
}

fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn trim(text: &str) -> &str {
    text.trim_matches(crate::sql::tokens::is_js_space)
}

/// `buildSqlInConditionFromPasteSource(source, keywordCase)`.
pub fn build_in_condition(source: &str, keyword_case: KeywordCase) -> Result<InCondition, InListError> {
    if js_len(source) > MAX_SOURCE_LENGTH {
        return Err(InListError::TooLarge);
    }
    let parsed = parse_pasted_values(source);
    let values = parsed.values;
    if values.is_empty() {
        return Err(InListError::Empty);
    }
    if values.len() == 1 && !parsed.explicit_list {
        return Err(InListError::NotList);
    }
    if values.len() > MAX_VALUES {
        return Err(InListError::TooManyValues);
    }
    let literals: Vec<String> = values.iter().map(format_sql_literal).collect();
    let keyword = if keyword_case == KeywordCase::Lower { "in" } else { "IN" };
    Ok(InCondition { sql: format!("{keyword} ({})", literals.join(", ")), value_count: values.len() })
}

/// `sqlInConditionNeedsListOnly`: the text before the caret already ends in `IN` / `NOT IN`.
pub fn needs_list_only(prefix: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"(?i)(?-u:\b)(?:not\s+)?in\s*$").is_match(prefix)
}

/// `insertTextForSqlInCondition(condition, prefix)`.
pub fn insert_text_for_condition(condition: &str, prefix: &str) -> String {
    static LEADING_IN: OnceLock<Regex> = OnceLock::new();
    static SPACE_OR_PAREN: OnceLock<Regex> = OnceLock::new();
    if needs_list_only(prefix) {
        return regex(&LEADING_IN, r"(?i)^IN\s+").replace(condition, "").into_owned();
    }
    if prefix.is_empty() || regex(&SPACE_OR_PAREN, r"\s$|\($").is_match(prefix) {
        return condition.to_string();
    }
    format!(" {condition}")
}

fn parse_pasted_values(source: &str) -> Parsed {
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let source_text = trim(&normalized);
    let without_in = strip_leading_in_keyword(source_text);
    let explicit_source = trim(&without_in);
    let explicit_list = explicit_source.starts_with('(')
        && explicit_source.ends_with(')')
        && has_single_wrapping_parentheses(explicit_source);
    let trimmed = strip_outer_parentheses(&without_in);
    if trimmed.is_empty() {
        return Parsed { values: Vec::new(), explicit_list };
    }
    Parsed { values: split_paste_tokens(&trimmed).iter().filter_map(|t| normalize_token(t)).collect(), explicit_list }
}

fn strip_leading_in_keyword(value: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = regex(&RE, r"(?is)^(?:not\s+)?in(?-u:\b)\s*(.*)$");
    match re.captures(trim(value)) {
        Some(m) => trim(&m[1]).to_string(),
        None => value.to_string(),
    }
}

fn split_paste_tokens(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().collect();
    let slash_is_delimiter = should_split_slash_values(source);
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(q) = quote {
            current.push(c);
            if c == q {
                if next == Some(q) {
                    current.push(q);
                    i += 1;
                } else {
                    quote = None;
                }
            }
            i += 1;
            continue;
        }
        if (c == '\'' || c == '"') && trim(&current).is_empty() {
            quote = Some(c);
            current.push(c);
            i += 1;
            continue;
        }
        if c == ',' || c == '\n' || c == '\t' || (slash_is_delimiter && c == '/') {
            tokens.push(std::mem::take(&mut current));
            i += 1;
            continue;
        }
        current.push(c);
        i += 1;
    }
    tokens.push(current);
    tokens
}

fn should_split_slash_values(source: &str) -> bool {
    static SCHEME: OnceLock<Regex> = OnceLock::new();
    static YMD: OnceLock<Regex> = OnceLock::new();
    static DMY: OnceLock<Regex> = OnceLock::new();
    static SIMPLE: OnceLock<Regex> = OnceLock::new();
    let trimmed = trim(source);
    if !trimmed.contains('/') || trimmed.contains([',', '\n', '\t']) {
        return false;
    }
    if trimmed.contains('\'') || trimmed.contains('"') {
        return false;
    }
    if trimmed.starts_with('/') || regex(&SCHEME, r"(?i)^[a-z][a-z0-9+.-]*://").is_match(trimmed) {
        return false;
    }
    if regex(&YMD, r"^[0-9]{4}/[0-9]{1,2}/[0-9]{1,2}(?:[^0-9]|$)").is_match(trimmed)
        || regex(&DMY, r"^[0-9]{1,2}/[0-9]{1,2}/[0-9]{4}(?:[^0-9]|$)").is_match(trimmed)
    {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('/').map(trim).collect();
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
        return false;
    }
    parts.iter().all(|p| regex(&SIMPLE, r"^[A-Za-z0-9_.:-]+$").is_match(p))
}

fn normalize_token(token: &str) -> Option<Value> {
    let stripped = trim(token).trim_end_matches([';', ',']);
    let mut value = strip_outer_parentheses(trim(stripped));
    if value.is_empty() {
        return None;
    }
    let chars: Vec<char> = value.chars().collect();
    let (first, last) = (chars[0], chars[chars.len() - 1]);
    let quoted = chars.len() >= 2 && ((first == '\'' && last == '\'') || (first == '"' && last == '"'));
    if quoted {
        let inner: String = chars[1..chars.len() - 1].iter().collect();
        value = if first == '\'' { inner.replace("''", "'") } else { inner.replace("\"\"", "\"") };
    }
    let value = trim(&value).to_string();
    if value.is_empty() {
        return None;
    }
    Some(Value { value, quoted })
}

fn strip_outer_parentheses(value: &str) -> String {
    let mut next = trim(value).to_string();
    while next.starts_with('(') && next.ends_with(')') && has_single_wrapping_parentheses(&next) {
        next = trim(&next[1..next.len() - 1]).to_string();
    }
    next
}

fn has_single_wrapping_parentheses(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    let mut depth: i64 = 0;
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(q) = quote {
            if c == q {
                if next == Some(q) {
                    i += 1;
                } else {
                    quote = None;
                }
            }
            i += 1;
            continue;
        }
        if c == '\'' || c == '"' {
            quote = Some(c);
            i += 1;
            continue;
        }
        if c == '(' {
            depth += 1;
        }
        if c == ')' {
            depth -= 1;
        }
        if depth == 0 && i + 1 < chars.len() {
            return false;
        }
        i += 1;
    }
    depth == 0
}

fn format_sql_literal(token: &Value) -> String {
    if !token.quoted && token.value.eq_ignore_ascii_case("null") {
        return "NULL".to_string();
    }
    format!("'{}'", token.value.replace('\'', "''"))
}

/// What `pasteClipboardAsSqlInCondition` does with a source, past the clipboard read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    /// The edit and the `editor.exPastePasted` count.
    Pasted(CommandResult, usize),
    Failed(InListError),
}

/// The selected text, else the clipboard: `source` for the main range (QE:1751-1754).
pub fn paste_source<'a>(doc: &'a str, selection: &Selection, clipboard: Option<&'a str>) -> &'a str {
    let main = selection.main_range();
    if main.is_empty() {
        clipboard.unwrap_or("")
    } else {
        super::slice_doc(doc, main.from(), main.to())
    }
}

/// QE:1769-1788: builds the condition from `source` and replaces the main selection with it,
/// preceded by a space when the text before the caret does not end in whitespace or `(`.
pub fn paste_in_condition(doc: &str, selection: &Selection, source: &str, keyword_case: KeywordCase) -> PasteOutcome {
    let condition = match build_in_condition(source, keyword_case) {
        Ok(condition) => condition,
        Err(reason) => return PasteOutcome::Failed(reason),
    };
    let main = selection.main_range();
    let ix = Lines::new(doc);
    let prefix = &doc[ix.start(ix.line_at(main.from()))..main.from()];
    let insert = insert_text_for_condition(&condition.sql, prefix);
    let cursor = main.from() + insert.len();
    PasteOutcome::Pasted(
        CommandResult { edits: vec![Edit::replace(main.range(), insert)], selection: Selection::cursor(cursor) },
        condition.value_count,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sql(source: &str) -> Result<String, InListError> {
        build_in_condition(source, KeywordCase::Upper).map(|c| c.sql)
    }

    #[test]
    fn lines_become_a_list() {
        assert_eq!(sql("1\n2\n3").as_deref(), Ok("IN ('1', '2', '3')"));
        assert_eq!(build_in_condition("a\nb", KeywordCase::Lower).map(|c| c.sql).as_deref(), Ok("in ('a', 'b')"));
    }

    #[test]
    fn single_values_are_not_lists_unless_parenthesized() {
        assert_eq!(sql("abc"), Err(InListError::NotList));
        assert_eq!(sql("(abc)").as_deref(), Ok("IN ('abc')"));
        assert_eq!(sql("  "), Err(InListError::Empty));
    }

    #[test]
    fn quotes_nulls_and_slashes() {
        assert_eq!(sql("O'Brien\nNULL").as_deref(), Ok("IN ('O''Brien', NULL)"));
        assert_eq!(sql("a/b/c").as_deref(), Ok("IN ('a', 'b', 'c')"));
        assert_eq!(sql("2026/01/01"), Err(InListError::NotList));
        assert_eq!(sql("'a','b'").as_deref(), Ok("IN ('a', 'b')"));
    }

    #[test]
    fn insert_text_follows_the_prefix() {
        assert_eq!(insert_text_for_condition("IN (1)", "WHERE id "), "IN (1)");
        assert_eq!(insert_text_for_condition("IN (1)", "WHERE id"), " IN (1)");
        assert_eq!(insert_text_for_condition("IN (1)", "WHERE id IN "), "(1)");
        assert!(needs_list_only("AND x NOT IN"));
        assert!(!needs_list_only("WHERE xin"));
    }

    #[test]
    fn paste_replaces_the_selection() {
        let doc = "WHERE id ";
        let outcome = paste_in_condition(doc, &Selection::cursor(9), "1\n2", KeywordCase::Upper);
        let PasteOutcome::Pasted(result, count) = outcome else { panic!("pasted") };
        assert_eq!((result.apply(doc), count), ("WHERE id IN ('1', '2')".to_string(), 2));
    }
}
