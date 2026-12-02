//! Column value filters as WHERE text (`lib/dataGrid/dataGridColumnFilter.ts:6-165`, "CF"): the
//! core options of the typed-value and value-list conditions, and the append / remove / replace of
//! a condition inside the manual WHERE input.
//!
//! The SQL itself is dbx-core's `build_data_grid_column_value_filter_condition` and
//! `build_data_grid_column_values_filter_condition` (dialect quoting and literal escaping). The
//! fixture `columnValueFilter` replays all of it (`tests/edit_parity/filters.rs`).

use dbx_core::data_grid_sql::{
    build_data_grid_column_value_filter_condition, build_data_grid_column_values_filter_condition, DataGridColumnInfo,
    DataGridColumnValueFilterConditionOptions, DataGridColumnValuesFilterConditionOptions,
};
use dbx_core::models::connection::DatabaseType;
use serde_json::Value;

use crate::table_data::conditions::normalize_where_input;

/// `{ name, data_type, is_nullable: true }` of `buildColumnValueFilterCondition`.
fn column_info(name: &str, data_type: Option<&str>) -> Option<DataGridColumnInfo> {
    data_type.map(|data_type| DataGridColumnInfo {
        name: name.to_owned(),
        data_type: data_type.to_owned(),
        is_nullable: true,
        is_primary_key: false,
        column_default: None,
        extra: None,
    })
}

/// `buildColumnValueFilterCondition` (`CF:6-20`): the typed value of the popover.
pub fn value_filter_options(
    db: Option<DatabaseType>,
    identifier_quote: Option<&str>,
    column: &str,
    data_type: Option<&str>,
    raw_value: &str,
) -> DataGridColumnValueFilterConditionOptions {
    DataGridColumnValueFilterConditionOptions {
        database_type: db,
        identifier_quote: identifier_quote.map(str::to_owned),
        column_name: column.to_owned(),
        column_info: column_info(column, data_type),
        raw_value: raw_value.to_owned(),
    }
}

/// `buildColumnValuesFilterCondition` (`CF:22-36`): the checked values of the Database value filter.
pub fn values_filter_options(
    db: Option<DatabaseType>,
    identifier_quote: Option<&str>,
    column: &str,
    data_type: Option<&str>,
    values: Vec<Value>,
) -> DataGridColumnValuesFilterConditionOptions {
    DataGridColumnValuesFilterConditionOptions {
        database_type: db,
        identifier_quote: identifier_quote.map(str::to_owned),
        column_name: column.to_owned(),
        column_info: column_info(column, data_type),
        values,
    }
}

pub fn value_filter_condition(options: DataGridColumnValueFilterConditionOptions) -> Option<String> {
    build_data_grid_column_value_filter_condition(options)
}

pub fn values_filter_condition(options: DataGridColumnValuesFilterConditionOptions) -> Option<String> {
    build_data_grid_column_values_filter_condition(options)
}

/// `appendColumnValueFilterCondition` (`CF:38-42`).
pub fn append_condition(where_input: Option<&str>, condition: Option<&str>) -> String {
    let existing = normalize_where_input(where_input.unwrap_or(""));
    match condition.filter(|condition| !condition.is_empty()) {
        None => existing,
        Some(condition) if existing.is_empty() => condition.to_owned(),
        Some(condition) => format!("({existing}) AND ({condition})"),
    }
}

/// `removeColumnValueFilterCondition` (`CF:44-49`).
pub fn remove_condition(where_input: Option<&str>, condition: Option<&str>) -> String {
    let existing = normalize_where_input(where_input.unwrap_or(""));
    let target = normalize_where_input(condition.unwrap_or(""));
    if existing.is_empty() || target.is_empty() {
        return existing;
    }
    remove_exact(&existing, &target).0
}

/// `replaceColumnValueFilterCondition` (`CF:51-53`).
pub fn replace_condition(where_input: Option<&str>, previous: Option<&str>, next: Option<&str>) -> String {
    append_condition(Some(&remove_condition(where_input, previous)), next)
}

/// `removeExactCondition`: only the top-level AND groups [`append_condition`] produces are taken
/// apart; quote-aware scanning keeps literals and predicates such as BETWEEN intact.
fn remove_exact(expression: &str, target: &str) -> (String, bool) {
    let normalized = normalize_where_input(expression);
    if normalized == target {
        return (String::new(), true);
    }
    let inner = unwrap_outer_parentheses(&normalized);
    if inner != normalized {
        let result = remove_exact(&inner, target);
        if result.1 {
            return result;
        }
    }
    let Some((left, right)) = split_top_level_and(&normalized) else { return (normalized, false) };
    let left = remove_exact(&left, target);
    let right = remove_exact(&right, target);
    if !left.1 && !right.1 {
        return (normalized, false);
    }
    if left.0.is_empty() {
        return (unwrap_outer_parentheses(&right.0), true);
    }
    if right.0.is_empty() {
        return (unwrap_outer_parentheses(&left.0), true);
    }
    (format!("({}) AND ({})", unwrap_outer_parentheses(&left.0), unwrap_outer_parentheses(&right.0)), true)
}

/// The quote state of the scanners: `'`, `"` and `` ` `` strings, and `[...]` identifiers.
struct Scan {
    quote: Option<char>,
    bracket: bool,
}

impl Scan {
    /// Consumes `chars[*index]` when it is inside a quote or bracket (or opens one); true when the
    /// character was part of a quoted run and needs no further look.
    fn quoted(&mut self, chars: &[char], index: &mut usize) -> bool {
        let ch = chars[*index];
        let next = chars.get(*index + 1).copied();
        if self.bracket {
            if ch == ']' {
                if next == Some(']') {
                    *index += 1;
                } else {
                    self.bracket = false;
                }
            }
            return true;
        }
        if let Some(open) = self.quote {
            if ch == open {
                if next == Some(open) {
                    *index += 1;
                } else {
                    self.quote = None;
                }
            }
            return true;
        }
        if ch == '\'' || ch == '"' || ch == '`' {
            self.quote = Some(ch);
            return true;
        }
        if ch == '[' {
            self.bracket = true;
            return true;
        }
        false
    }
}

fn unwrap_outer_parentheses(expression: &str) -> String {
    if !expression.starts_with('(') || !expression.ends_with(')') {
        return expression.to_owned();
    }
    let chars: Vec<char> = expression.chars().collect();
    let mut scan = Scan { quote: None, bracket: false };
    let mut depth: i32 = 0;
    let mut index = 0;
    while index < chars.len() {
        if scan.quoted(&chars, &mut index) {
            index += 1;
            continue;
        }
        match chars[index] {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 && index < chars.len() - 1 {
            return expression.to_owned();
        }
        index += 1;
    }
    if depth == 0 {
        chars[1..chars.len() - 1].iter().collect::<String>().trim().to_owned()
    } else {
        expression.to_owned()
    }
}

fn split_top_level_and(expression: &str) -> Option<(String, String)> {
    let chars: Vec<char> = expression.chars().collect();
    if chars.len() < 5 {
        return None;
    }
    let mut scan = Scan { quote: None, bracket: false };
    let mut depth: i32 = 0;
    let mut index = 0;
    while index <= chars.len() - 5 {
        if scan.quoted(&chars, &mut index) {
            index += 1;
            continue;
        }
        match chars[index] {
            '(' => {
                depth += 1;
                index += 1;
                continue;
            }
            ')' => {
                depth -= 1;
                index += 1;
                continue;
            }
            _ => {}
        }
        if depth == 0 {
            let window: String = chars[index..index + 5].iter().collect();
            if window.to_uppercase() == " AND " {
                let left: String = chars[..index].iter().collect();
                let right: String = chars[index + 5..].iter().collect();
                return Some((left.trim().to_owned(), right.trim().to_owned()));
            }
        }
        index += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_remove_replace_follow_vue() {
        assert_eq!(append_condition(None, Some("a = 1")), "a = 1");
        assert_eq!(append_condition(Some("where x = 1;"), Some("a = 1")), "(x = 1) AND (a = 1)");
        assert_eq!(append_condition(Some("x = 1"), Some("")), "x = 1");
        assert_eq!(remove_condition(Some("(x = 1) AND (a = 1)"), Some("a = 1")), "x = 1");
        assert_eq!(remove_condition(Some("a = 1"), Some("a = 1")), "");
        assert_eq!(remove_condition(Some("a = 1 AND b = 2"), Some("c = 3")), "a = 1 AND b = 2");
        assert_eq!(remove_condition(Some("(a = 1) AND (b = 2) AND (c = 3)"), Some("b = 2")), "(a = 1) AND (c = 3)");
        assert_eq!(replace_condition(Some("(x) AND (a = 1)"), Some("a = 1"), Some("a = 2")), "(x) AND (a = 2)");
    }

    #[test]
    fn quoted_and_bracketed_text_is_not_split() {
        assert_eq!(remove_condition(Some("(n = ' AND ') AND (a = 1)"), Some("a = 1")), "n = ' AND '");
        assert_eq!(remove_condition(Some("([a AND b] = 1) AND (a = 1)"), Some("a = 1")), "[a AND b] = 1");
    }
}
