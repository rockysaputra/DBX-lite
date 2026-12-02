//! Popup presentation and accept helpers: `lib/editor/sqlCompletionPresentation.ts`,
//! `lib/editor/sqlCompletionInsertion.ts` and `shouldChainSqlCompletionAfterAccept` (SC:1324).

use std::cmp::Ordering;

use super::ItemKind;

/// The popup row metrics (`buildSqlCompletionThemeRules`): 13 px items in 28 px rows, `padding: 0 10px`.
pub const POPUP_ROW_HEIGHT: f32 = 28.;
pub const POPUP_FONT_SIZE: f32 = 13.;
pub const POPUP_ROW_PADDING_X: f32 = 10.;

/// `shouldChainSqlCompletionAfterAccept`.
pub fn should_chain_after_accept(kind: ItemKind, apply: Option<&str>) -> bool {
    kind == ItemKind::Schema && apply.is_some_and(|apply| apply.ends_with('.'))
}

/// `completionLabelPresentation`: `(label, displayLabel, sortText)`.
pub fn label_presentation(label: &str, filter_text: Option<&str>) -> (String, Option<String>, Option<String>) {
    let normalized = filter_text.map(str::trim).filter(|f| !f.is_empty());
    match normalized {
        Some(filter) if !label.to_lowercase().starts_with(&filter.to_lowercase()) => {
            (format!("{filter} {label}"), Some(label.to_string()), Some(label.to_string()))
        }
        _ => (label.to_string(), None, None),
    }
}

/// `String.prototype.localeCompare` for completion labels: the ICU root order on ASCII
/// (case-insensitive first, lowercase before uppercase on a tie), code points otherwise.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    fn key(c: char) -> (u32, u32) {
        if c.is_ascii_alphabetic() {
            let lower = c.to_ascii_lowercase();
            (0x1000 + lower as u32, u32::from(c.is_ascii_uppercase()))
        } else if c.is_ascii_digit() {
            (0x0800 + c as u32, 0)
        } else if c.is_ascii() {
            (c as u32, 0)
        } else {
            (0x10000 + c as u32, 0)
        }
    }
    let primary = a.chars().map(|c| key(c).0).cmp(b.chars().map(|c| key(c).0));
    primary.then_with(|| a.chars().map(|c| key(c).1).cmp(b.chars().map(|c| key(c).1)))
}

/// `compareSqlCompletions(a, b, sortColumnsAlphabetically)` over `(label, sortText, type)`.
pub fn compare_completions(
    a: (&str, Option<&str>, Option<&str>),
    b: (&str, Option<&str>, Option<&str>),
    sort_columns: bool,
) -> Ordering {
    if !sort_columns && a.2 == Some("column") && b.2 == Some("column") {
        return Ordering::Equal;
    }
    let left = a.1.filter(|s| !s.is_empty()).unwrap_or(a.0);
    let right = b.1.filter(|s| !s.is_empty()).unwrap_or(b.0);
    locale_compare(left, right)
}

/// `appendSqlCompletionSpace` (`insertSpaceAfterCompletion`).
pub fn append_completion_space(insert: &str, enabled: bool, item_type: &str, next_character: Option<char>) -> String {
    if !enabled || matches!(item_type, "property" | "text" | "schema" | "variable" | "snippet" | "function") {
        return insert.to_string();
    }
    if insert.is_empty()
        || insert.chars().next_back().is_some_and(crate::sql::tokens::is_js_space)
        || insert.ends_with('.')
    {
        return insert.to_string();
    }
    if let Some(next) = next_character {
        if crate::sql::tokens::is_js_space(next) || [',', ';', ':', ')', ']', '}', '\'', '"'].contains(&next) {
            return insert.to_string();
        }
    }
    format!("{insert} ")
}
