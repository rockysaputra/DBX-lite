//! Selection case: `uppercaseSelection` / `lowercaseSelection` (`sqlSelectionCase.ts`, QE:1687)
//! and `convertNamingStyle` (`lib/naming/*`, QE:1716).

use super::{change_by_range, CommandResult, Edit, Sel, Selection};
use crate::sql::tokens::{tokenize, TokenKind, TokenizeOptions};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseMode {
    Upper,
    Lower,
}

fn convert_case(text: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Upper => text.to_uppercase(),
        CaseMode::Lower => text.to_lowercase(),
    }
}

/// `convertSqlSelectionCase(sql, range, mode, dialectId)`: strings (and, for MySQL, `"…"`
/// identifiers and `/*! … */` conditional comments) inside the range keep their case.
pub fn convert_sql_selection_case(sql: &str, from: usize, to: usize, mode: CaseMode, dialect: Option<&str>) -> String {
    let from = from.min(sql.len());
    let to = to.min(sql.len()).max(from);
    let tokens = tokenize(sql, dialect.unwrap_or("mysql"), TokenizeOptions::default());
    let protected: Vec<_> = tokens
        .iter()
        .filter(|t| {
            if t.span.end <= from || t.span.start >= to {
                return false;
            }
            if t.kind == TokenKind::String {
                return true;
            }
            if dialect != Some("mysql") {
                return false;
            }
            if t.kind == TokenKind::QuotedIdentifier && t.quote.as_deref() == Some("\"") {
                return true;
            }
            t.kind == TokenKind::Comment && {
                let head = t.text.get(..4).unwrap_or(&t.text).to_ascii_lowercase();
                head.starts_with("/*!") || head.starts_with("/*m!")
            }
        })
        .collect();
    if protected.is_empty() {
        return convert_case(&sql[from..to], mode);
    }
    // A selection inside one protected token carries no risk to the surrounding SQL.
    if let [only] = protected.as_slice() {
        if only.span.start <= from && to <= only.span.end {
            return convert_case(&sql[from..to], mode);
        }
    }
    let mut converted = String::new();
    let mut cursor = from;
    for token in protected {
        let literal_from = from.max(token.span.start);
        let literal_to = to.min(token.span.end);
        converted.push_str(&convert_case(&sql[cursor..literal_from], mode));
        converted.push_str(&sql[literal_from..literal_to]);
        cursor = literal_to;
    }
    converted.push_str(&convert_case(&sql[cursor..to], mode));
    converted
}

/// `convertSelectedSqlCase` over every non-empty range; `None` (not handled) when nothing is selected.
pub fn convert_selection_case(
    doc: &str,
    selection: &Selection,
    mode: CaseMode,
    dialect: Option<&str>,
) -> Option<CommandResult> {
    let result = change_by_range(selection, |range| {
        if range.is_empty() {
            return (Vec::new(), range);
        }
        let converted = convert_sql_selection_case(doc, range.from(), range.to(), mode, dialect);
        let len = converted.len();
        (vec![Edit::replace(range.range(), converted)], Sel::new(range.from(), range.from() + len))
    });
    (!result.edits.is_empty()).then_some(result)
}

/// `convertSelectedNamingStyle` over every non-empty range.
pub fn convert_selection_naming_style(doc: &str, selection: &Selection) -> Option<CommandResult> {
    let result = change_by_range(selection, |range| {
        if range.is_empty() {
            return (Vec::new(), range);
        }
        let converted = convert_to_next_naming_style(&doc[range.range()]).text;
        let len = converted.len();
        (vec![Edit::replace(range.range(), converted)], Sel::new(range.from(), range.from() + len))
    });
    (!result.edits.is_empty()).then_some(result)
}

// ---------------------------------------------------------------- naming styles

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamingStyle {
    Camel,
    Pascal,
    Snake,
    ScreamingSnake,
    Kebab,
}

impl NamingStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            NamingStyle::Camel => "camelCase",
            NamingStyle::Pascal => "PascalCase",
            NamingStyle::Snake => "snake_case",
            NamingStyle::ScreamingSnake => "SCREAMING_SNAKE_CASE",
            NamingStyle::Kebab => "kebab-case",
        }
    }
}

const STYLE_CYCLE: [NamingStyle; 5] =
    [NamingStyle::Camel, NamingStyle::Pascal, NamingStyle::Snake, NamingStyle::ScreamingSnake, NamingStyle::Kebab];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingConversion {
    pub text: String,
    pub style: NamingStyle,
}

/// `detectNamingStyle`.
pub fn detect_naming_style(text: &str) -> Option<NamingStyle> {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.bytes().any(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    if trimmed.contains('-') {
        return Some(NamingStyle::Kebab);
    }
    if trimmed.contains('_') {
        return Some(if trimmed == trimmed.to_uppercase() { NamingStyle::ScreamingSnake } else { NamingStyle::Snake });
    }
    if trimmed.as_bytes()[0].is_ascii_uppercase() {
        return Some(NamingStyle::Pascal);
    }
    Some(NamingStyle::Camel)
}

/// `SINGLE_IDENTIFIER_PATTERN`: `/^[A-Za-z0-9_$-]+$/`.
fn is_single_identifier(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'-'))
}

fn is_separator(b: u8) -> bool {
    matches!(b, b'_' | b'$' | b'-')
}

/// `splitSegmentOnWordBoundaries`: lower→Upper, UPPER→Upper+lower and digit→letter.
fn split_segment(segment: &str) -> Vec<&str> {
    let b = segment.as_bytes();
    let mut words = Vec::new();
    let mut start = 0;
    for i in 1..b.len() {
        let (previous, current) = (b[i - 1], b[i]);
        let next = b.get(i + 1).copied().unwrap_or(0);
        let boundary = (previous.is_ascii_lowercase() && current.is_ascii_uppercase())
            || (previous.is_ascii_uppercase() && current.is_ascii_uppercase() && next.is_ascii_lowercase())
            || (previous.is_ascii_digit() && (current.is_ascii_lowercase() || current.is_ascii_uppercase()));
        if boundary {
            words.push(&segment[start..i]);
            start = i;
        }
    }
    words.push(&segment[start..]);
    words
}

fn capitalize_word(word: &str) -> String {
    if word.len() <= 1 {
        return word.to_uppercase();
    }
    let all_upper = word == word.to_uppercase();
    let (head, tail) = word.split_at(1);
    format!("{}{}", head.to_uppercase(), if all_upper { tail.to_lowercase() } else { tail.to_string() })
}

/// `convertToNamingStyle(text, target)`.
pub fn convert_to_naming_style(text: &str, target: NamingStyle) -> String {
    if text.is_empty() {
        return text.to_string();
    }
    let core = text.trim();
    if core.is_empty() || !is_single_identifier(core) {
        return text.to_string();
    }
    let whitespace_start = text.len() - text.trim_start().len();
    let leading_ws = &text[..whitespace_start];
    let trailing_ws = &text[whitespace_start + core.len()..];

    let cb = core.as_bytes();
    let lead = cb.iter().take_while(|b| is_separator(**b)).count();
    let trail = cb.iter().rev().take_while(|b| is_separator(**b)).count();
    let inner = if lead + trail > core.len() { "" } else { &core[lead..core.len() - trail] };
    let words: Vec<&str> =
        inner.split(|c: char| is_separator(c as u8)).flat_map(split_segment).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return text.to_string();
    }
    let converted = match target {
        NamingStyle::Camel => words
            .iter()
            .enumerate()
            .map(|(i, w)| if i == 0 { w.to_lowercase() } else { capitalize_word(w) })
            .collect::<String>(),
        NamingStyle::Pascal => words.iter().map(|w| capitalize_word(w)).collect(),
        NamingStyle::Snake => words.iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("_"),
        NamingStyle::ScreamingSnake => words.iter().map(|w| w.to_uppercase()).collect::<Vec<_>>().join("_"),
        NamingStyle::Kebab => words.iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("-"),
    };
    format!("{leading_ws}{}{converted}{}{trailing_ws}", &core[..lead], &core[core.len() - trail..])
}

/// `convertToNextNamingStyle(text)`: camelCase → PascalCase → snake_case → SCREAMING_SNAKE_CASE →
/// kebab-case; text that is not one identifier stays as it is.
pub fn convert_to_next_naming_style(text: &str) -> NamingConversion {
    let core = text.trim();
    let detected = detect_naming_style(core);
    let Some(style) = detected.filter(|_| is_single_identifier(core)) else {
        return NamingConversion { text: text.to_string(), style: detected.unwrap_or(NamingStyle::Camel) };
    };
    let index = STYLE_CYCLE.iter().position(|s| *s == style).unwrap_or(0);
    let next = STYLE_CYCLE[(index + 1) % STYLE_CYCLE.len()];
    NamingConversion { text: convert_to_naming_style(text, next), style: next }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upper_keeps_string_literals() {
        let sql = "select 'abc' from t";
        assert_eq!(convert_sql_selection_case(sql, 0, sql.len(), CaseMode::Upper, None), "SELECT 'abc' FROM T");
    }

    #[test]
    fn a_selection_inside_a_string_is_honored() {
        let sql = "select 'abc'";
        assert_eq!(convert_sql_selection_case(sql, 8, 10, CaseMode::Upper, None), "AB");
    }

    #[test]
    fn mysql_protects_double_quoted_identifiers() {
        let sql = "select \"Ab\" from t";
        assert_eq!(
            convert_sql_selection_case(sql, 0, sql.len(), CaseMode::Upper, Some("mysql")),
            "SELECT \"Ab\" FROM T"
        );
    }

    #[test]
    fn naming_cycle_runs_through_all_five() {
        let mut text = "userName".to_string();
        let mut seen = Vec::new();
        for _ in 0..5 {
            let next = convert_to_next_naming_style(&text);
            seen.push(next.text.clone());
            text = next.text;
        }
        assert_eq!(seen, ["UserName", "user_name", "USER_NAME", "user-name", "userName"]);
    }

    #[test]
    fn naming_leaves_non_identifiers() {
        assert_eq!(convert_to_next_naming_style("a b").text, "a b");
        assert_eq!(convert_to_next_naming_style("  padded_name ").text, "  PADDED_NAME ");
    }

    #[test]
    fn empty_selection_is_not_handled() {
        assert!(convert_selection_case("abc", &Selection::cursor(1), CaseMode::Upper, None).is_none());
        let result = convert_selection_case("ab cd", &Selection::single(0, 2), CaseMode::Upper, None).expect("handled");
        assert_eq!((result.apply("ab cd"), result.selection.pairs()), ("AB cd".to_string(), vec![(0, 2)]));
    }
}
