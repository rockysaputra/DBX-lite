//! The in-grid value filters of the column filter popover without any UI
//! (`lib/dataGrid/dataGridLocalColumnFilterState.ts`, "LS"): the key of a value, the options with
//! their counts, and the row test. A filter is a set of value keys per result column; the grid
//! turns it into an index list over the loaded rows (never row copies).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

/// `localColumnFilters`: result column index → the selected value keys.
pub type LocalFilters = BTreeMap<usize, BTreeSet<String>>;

/// `DataGridLocalFilterOption`.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalFilterOption {
    pub key: String,
    pub label: String,
    pub count: Option<i64>,
    pub value: Value,
}

/// The key of NULL.
pub const NULL_KEY: &str = "__dbx_null__";

/// `dataGridLocalFilterKey` (`LS:12-17`).
pub fn local_filter_key(value: &Value) -> String {
    match value {
        Value::Null => NULL_KEY.to_owned(),
        Value::Bool(flag) => format!("bool:{flag}"),
        Value::Number(number) => format!("num:{}", js_number(number)),
        Value::String(text) => format!("str:{text}"),
        other => format!("str:{other}"),
    }
}

/// `String(number)` for a JS number: `1` for `1.0`.
fn js_number(number: &serde_json::Number) -> String {
    match number.as_f64() {
        Some(float) if float.fract() == 0.0 && float.abs() < 1e21 => format!("{}", float as i128),
        _ => number.to_string(),
    }
}

/// `dataGridLocalFilterLabel` (`LS:19-21`).
pub fn local_filter_label(value: &Value, shown: impl FnOnce(&Value) -> String) -> String {
    if value.is_null() {
        "NULL".to_owned()
    } else {
        shown(value)
    }
}

/// `rowMatchesDataGridLocalColumnFilters` (`LS:23-27`): every active column holds the row's value.
pub fn row_matches(filters: &LocalFilters, value_at: &dyn Fn(usize) -> Value) -> bool {
    filters
        .iter()
        .filter(|(_, selected)| !selected.is_empty())
        .all(|(column, selected)| selected.contains(&local_filter_key(&value_at(*column))))
}

/// `buildDataGridLocalFilterOptions` (`LS:29-73`): one option per distinct value with its count,
/// NULL first, the rest by label (numeric-aware, case-insensitive).
pub fn build_options(values: impl Iterator<Item = Value>, shown: &dyn Fn(&Value) -> String) -> Vec<LocalFilterOption> {
    let mut by_key: Vec<LocalFilterOption> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for value in values {
        let key = local_filter_key(&value);
        match index.get(&key) {
            Some(at) => {
                let option = &mut by_key[*at];
                option.count = Some(option.count.unwrap_or(0) + 1);
            }
            None => {
                index.insert(key.clone(), by_key.len());
                let label = local_filter_label(&value, |value| shown(value));
                by_key.push(LocalFilterOption { key, label, count: Some(1), value });
            }
        }
    }
    by_key.sort_by(|a, b| match (a.value.is_null(), b.value.is_null()) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => natural_cmp(&a.label, &b.label),
    });
    by_key
}

/// `a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" })` without the locale: digit
/// runs compare as numbers, the rest case-insensitively.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) if l.is_ascii_digit() && r.is_ascii_digit() => {
                let take = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                    let mut digits = String::new();
                    while let Some(ch) = chars.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(ch);
                        chars.next();
                    }
                    digits.trim_start_matches('0').to_owned()
                };
                let (x, y) = (take(&mut left), take(&mut right));
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(&y));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(l), Some(r)) => {
                let order = l.to_lowercase().cmp(r.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                left.next();
                right.next();
            }
        }
    }
}

/// What the "Apply" of the local mode does with the draft (`applyLocalFilter`, `useDataGridColumnFilters.ts:309-314`):
/// nothing selected, or every value selected, removes the column's filter.
pub fn filter_after_apply(
    filters: &LocalFilters,
    column: usize,
    selected: &BTreeSet<String>,
    all_keys: &BTreeSet<String>,
) -> LocalFilters {
    let mut next = filters.clone();
    if selected.is_empty() || selected.len() == all_keys.len() {
        next.remove(&column);
    } else {
        next.insert(column, selected.clone());
    }
    next
}

/// `localFilteredRows` over `rows` result rows: the indexes that pass (`None` when no filter is
/// active, so the view stays the result's own order).
pub fn filtered_indexes(
    filters: &LocalFilters,
    rows: usize,
    value_at: &dyn Fn(usize, usize) -> Value,
) -> Option<Vec<u32>> {
    if filters.values().all(BTreeSet::is_empty) {
        return None;
    }
    Some((0..rows).filter(|row| row_matches(filters, &|column| value_at(*row, column))).map(|row| row as u32).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn shown(value: &Value) -> String {
        match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        }
    }

    #[test]
    fn keys_follow_vue() {
        assert_eq!(local_filter_key(&Value::Null), "__dbx_null__");
        assert_eq!(local_filter_key(&json!(true)), "bool:true");
        assert_eq!(local_filter_key(&json!(5)), "num:5");
        assert_eq!(local_filter_key(&json!(5.0)), "num:5");
        assert_eq!(local_filter_key(&json!(1.5)), "num:1.5");
        assert_eq!(local_filter_key(&json!("x")), "str:x");
    }

    #[test]
    fn options_count_and_sort_null_first_then_natural() {
        let values = [json!("b10"), json!("b2"), Value::Null, json!("B2"), json!("b10"), json!("a")];
        let options = build_options(values.into_iter(), &shown);
        let labels: Vec<_> = options.iter().map(|o| (o.label.as_str(), o.count)).collect();
        assert_eq!(labels, [("NULL", Some(1)), ("a", Some(1)), ("b2", Some(1)), ("B2", Some(1)), ("b10", Some(2))]);
    }

    #[test]
    fn rows_pass_when_every_active_column_holds_the_value() {
        let mut filters = LocalFilters::new();
        filters.insert(0, [local_filter_key(&json!(1)), local_filter_key(&json!(2))].into_iter().collect());
        filters.insert(1, BTreeSet::new());
        let data = [[json!(1), json!("a")], [json!(3), json!("a")], [json!(2), json!("b")]];
        let rows = filtered_indexes(&filters, 3, &|row, col| data[row][col].clone());
        assert_eq!(rows, Some(vec![0, 2]));
        assert_eq!(filtered_indexes(&LocalFilters::new(), 3, &|_, _| Value::Null), None);
    }

    #[test]
    fn apply_selecting_everything_or_nothing_removes_the_filter() {
        let all: BTreeSet<String> = ["a", "b"].iter().map(|s| (*s).to_owned()).collect();
        let one: BTreeSet<String> = ["a"].iter().map(|s| (*s).to_owned()).collect();
        let kept = filter_after_apply(&LocalFilters::new(), 0, &one, &all);
        assert_eq!(kept.get(&0), Some(&one));
        assert!(filter_after_apply(&kept, 0, &all, &all).is_empty());
        assert!(filter_after_apply(&kept, 0, &BTreeSet::new(), &all).is_empty());
    }
}
