//! The grid's local sort (`lib/dataGrid/dataGridSort.ts`, "Sort Current Page"): the sort state
//! of one grid (`composables/useDataGridSort.ts`) and the row-index permutation
//! `sortDataGridRowIndexes` (`:79-91`) over the shared result. The rows are never copied: the
//! grid keeps one `u32` per row, display row → result row.
//!
//! The cells are compared as the webview sees them after dbx-core's transport
//! (`JsSafeCell`): an integer outside ±(2^53 − 1) is a string, every other number a JS number,
//! a JSON cell an object (`String(value)`).

use std::cmp::Ordering;

use super::compact::{CellRef, CompactResult};
use super::selection::js_f64_text;
use super::type_kind::is_numeric_column_type;

/// `DataGridSortDirection`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    pub fn as_str(self) -> &'static str {
        match self {
            SortDir::Asc => "asc",
            SortDir::Desc => "desc",
        }
    }
}

/// `DataGridSortMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SortMode {
    /// `useDataGridSort` starts (and clears) in database mode.
    #[default]
    Database,
    Local,
}

impl SortMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SortMode::Database => "database",
            SortMode::Local => "local",
        }
    }
}

/// `useDataGridSort` state: `column` is the sorted result column (`sortColumnIndex`), `None`
/// when nothing is sorted; `direction` is `None` with it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SortState {
    pub column: Option<usize>,
    pub direction: Option<SortDir>,
    pub mode: SortMode,
}

impl SortState {
    /// `dataGridColumnIsSorted` / `columnIsSorted` (`CM:207-209`, `DG:825-827`).
    pub fn is_sorted(&self, col: usize) -> bool {
        self.column == Some(col) && self.direction.is_some()
    }

    /// The direction shown on `col`'s sort button.
    pub fn direction_of(&self, col: usize) -> Option<SortDir> {
        self.direction.filter(|_| self.column == Some(col))
    }

    /// `setSort(column, index, direction, mode)`.
    pub fn sorted(col: usize, direction: SortDir, mode: SortMode) -> Self {
        Self { column: Some(col), direction: Some(direction), mode }
    }

    /// `clearSort()`: no column, database mode.
    pub fn cleared() -> Self {
        Self::default()
    }
}

/// `nextDataGridSortState` (`:60-68`): ascending, then descending, then off; another column
/// starts ascending. The mode is kept.
pub fn next_sort_state(current: &SortState, col: usize) -> SortState {
    if current.column == Some(col) {
        return match current.direction {
            Some(SortDir::Asc) => SortState { direction: Some(SortDir::Desc), ..*current },
            _ => SortState { column: None, direction: None, mode: current.mode },
        };
    }
    SortState { column: Some(col), direction: Some(SortDir::Asc), mode: current.mode }
}

/// `sortDataGridRowIndexes` (`:79-91`): result rows in display order. Empty cells (NULL or a
/// missing cell of a short row) go last in both directions; ties keep the result order.
pub fn sorted_row_indexes(result: &CompactResult, col: usize, dir: SortDir, column_type: Option<&str>) -> Vec<u32> {
    let rows = &result.rows;
    let mut order: Vec<u32> = (0..rows.len() as u32).collect();
    order.sort_by(|&left, &right| {
        let (l, r) = (js_cell(rows.cell(left as usize, col)), js_cell(rows.cell(right as usize, col)));
        let compared = match (l.is_empty(), r.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                let compared = compare_js(&l, &r, column_type);
                if dir == SortDir::Desc {
                    compared.reverse()
                } else {
                    compared
                }
            }
        };
        compared.then(left.cmp(&right))
    });
    order
}

/// `compareDataGridValues` (`:93-120`) for two cells (`None` is a missing cell).
pub fn compare_cells(left: Option<CellRef<'_>>, right: Option<CellRef<'_>>, column_type: Option<&str>) -> Ordering {
    let (l, r) = (js_cell(left), js_cell(right));
    match (l.is_empty(), r.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => compare_js(&l, &r, column_type),
    }
}

/// A cell as the webview holds it.
#[derive(Debug)]
enum Js<'a> {
    Empty,
    Num(f64),
    Bool(bool),
    Str(&'a str),
    /// An array or object (its compact JSON text).
    Object(&'a str),
}

impl Js<'_> {
    fn is_empty(&self) -> bool {
        matches!(self, Js::Empty)
    }
}

/// `JS_MAX_SAFE_INTEGER`.
const MAX_SAFE: i128 = 9_007_199_254_740_991;

fn js_cell(cell: Option<CellRef<'_>>) -> Js<'_> {
    match cell {
        None | Some(CellRef::Null) => Js::Empty,
        Some(CellRef::Bool(flag)) => Js::Bool(flag),
        Some(CellRef::Str(text)) => Js::Str(text),
        Some(CellRef::Json(text)) => Js::Object(text),
        Some(CellRef::Number(text)) => {
            // `JsSafeCell`: an i64/u64 beyond ±(2^53 − 1) arrives as its decimal string.
            if let Ok(int) = text.parse::<i128>() {
                let fits = i64::try_from(int).is_ok() || u64::try_from(int).is_ok();
                if fits && !(-MAX_SAFE..=MAX_SAFE).contains(&int) {
                    return Js::Str(text);
                }
            }
            Js::Num(text.parse::<f64>().unwrap_or(f64::NAN))
        }
    }
}

fn compare_js(l: &Js<'_>, r: &Js<'_>, column_type: Option<&str>) -> Ordering {
    if is_numeric_column_type(column_type) {
        if let Some(compared) = compare_numeric(l, r) {
            return compared;
        }
    }
    match (l, r) {
        (Js::Num(a), Js::Num(b)) => compare_numbers(*a, *b),
        (Js::Bool(a), Js::Bool(b)) => a.cmp(b),
        (Js::Str(a), Js::Str(b)) => match (date_sort_value(a), date_sort_value(b)) {
            (Some(a), Some(b)) => compare_numbers(a, b),
            _ => collate(a, b),
        },
        _ => collate(&js_string(l), &js_string(r)),
    }
}

/// `compareNumbers`: NaN last; `left - right` (an `Infinity - Infinity` NaN counts as equal).
fn compare_numbers(left: f64, right: f64) -> Ordering {
    match (left.is_nan(), right.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => left.partial_cmp(&right).unwrap_or(Ordering::Equal),
    }
}

/// JS `String(value)`.
fn js_string(value: &Js<'_>) -> String {
    match value {
        Js::Empty => String::new(),
        Js::Num(n) => js_f64_text(*n),
        Js::Bool(flag) => flag.to_string(),
        Js::Str(text) => (*text).to_owned(),
        Js::Object(text) => match serde_json::from_str::<serde_json::Value>(text) {
            Ok(value) => js_value_string(&value),
            Err(_) => (*text).to_owned(),
        },
    }
}

/// `String(v)` of a parsed JSON value: arrays join their elements with "," (null → ""),
/// objects are "[object Object]".
fn js_value_string(value: &serde_json::Value) -> String {
    use serde_json::Value;
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(int) = number.as_u64() {
                int.to_string()
            } else {
                js_f64_text(number.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_value_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// `parseNumericSortValue` (`:143-162`): sign, decimal magnitude and significant digits.
struct NumericSortValue {
    sign: i8,
    magnitude: i128,
    digits: String,
}

fn parse_numeric_sort_value(value: &Js<'_>) -> Option<NumericSortValue> {
    let owned;
    let text = match value {
        Js::Str(text) => *text,
        Js::Num(n) => {
            owned = js_f64_text(*n);
            owned.as_str()
        }
        _ => return None,
    };
    let text = text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    let negative = text.starts_with('-');
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    // /^(\d*)(?:\.(\d*))?(?:[eE]([+-]?\d+))?$/
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let (integer, fraction) = match mantissa.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (mantissa, ""),
    };
    let digits_only = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if !digits_only(integer) || !digits_only(fraction) {
        return None;
    }
    let exponent: i128 = match exponent {
        None => 0,
        Some(exp) => {
            let body = exp.strip_prefix(['+', '-']).unwrap_or(exp);
            if body.is_empty() || !digits_only(body) {
                return None;
            }
            // Saturates where JS's BigInt would keep going (beyond any real value).
            let magnitude = body.parse::<i128>().unwrap_or(i128::MAX / 4);
            if exp.starts_with('-') {
                -magnitude
            } else {
                magnitude
            }
        }
    };
    let all = format!("{integer}{fraction}");
    if all.is_empty() {
        return None;
    }
    let leading = all.len() - all.trim_start_matches('0').len();
    let digits = &all[leading..];
    if digits.is_empty() {
        return Some(NumericSortValue { sign: 0, magnitude: 0, digits: "0".to_owned() });
    }
    let magnitude = integer.len() as i128 - leading as i128 + exponent;
    Some(NumericSortValue { sign: if negative { -1 } else { 1 }, magnitude, digits: digits.to_owned() })
}

/// `compareNumericCellValues` (`:128-141`): exact decimal order for numeric columns.
fn compare_numeric(l: &Js<'_>, r: &Js<'_>) -> Option<Ordering> {
    let (left, right) = (parse_numeric_sort_value(l)?, parse_numeric_sort_value(r)?);
    if left.sign != right.sign {
        return Some(left.sign.cmp(&right.sign));
    }
    if left.sign == 0 {
        return Some(Ordering::Equal);
    }
    let mut compared = left.magnitude.cmp(&right.magnitude);
    if compared == Ordering::Equal {
        let width = left.digits.len().max(right.digits.len());
        compared = format!("{:0<width$}", left.digits).cmp(&format!("{:0<width$}", right.digits));
    }
    Some(if left.sign == 1 { compared } else { compared.reverse() })
}

/// `dateSortValue` (`:185-206`): PostgreSQL-style timestamps as epoch milliseconds.
fn date_sort_value(value: &str) -> Option<f64> {
    let trimmed = value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    if trimmed == "infinity" {
        return Some(MAX_SAFE as f64);
    }
    if trimmed == "-infinity" {
        return Some(-(MAX_SAFE as f64));
    }
    let bytes = trimmed.as_bytes();
    let digits = |from: usize, len: usize| -> Option<f64> {
        let part = bytes.get(from..from + len)?;
        part.iter().all(u8::is_ascii_digit).then(|| std::str::from_utf8(part).ok()?.parse::<f64>().ok())?
    };
    // ^(\d{4})-(\d{2})-(\d{2})
    let year = digits(0, 4)?;
    (bytes.get(4) == Some(&b'-')).then_some(())?;
    let month = digits(5, 2)?;
    (bytes.get(7) == Some(&b'-')).then_some(())?;
    let day = digits(8, 2)?;
    let (mut hour, mut minute, mut second, mut fraction_ms) = (0., 0., 0., 0.);
    let mut zone_minutes = 0.;
    // (?:[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.(\d+))?)?(Z|[+-]\d{2}(?::?\d{2})?)?)?
    if matches!(bytes.get(10), Some(b'T' | b' ')) {
        if let (Some(h), Some(b':'), Some(m)) = (digits(11, 2), bytes.get(13), digits(14, 2)) {
            hour = h;
            minute = m;
            let mut at = 16;
            if bytes.get(at) == Some(&b':') {
                if let Some(s) = digits(at + 1, 2) {
                    second = s;
                    at += 3;
                    if bytes.get(at) == Some(&b'.') {
                        let run = bytes[at + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
                        if run > 0 {
                            let text = std::str::from_utf8(&bytes[at + 1..at + 1 + run]).ok()?;
                            fraction_ms = format!("0.{text}").parse::<f64>().ok()? * 1000.;
                            at += 1 + run;
                        }
                    }
                }
            }
            match bytes.get(at) {
                Some(sign @ (b'+' | b'-')) => {
                    if let Some(zh) = digits(at + 1, 2) {
                        let mut zm = 0.;
                        let after = at + 3;
                        if let Some(m) = digits(after, 2) {
                            zm = m;
                        } else if bytes.get(after) == Some(&b':') {
                            if let Some(m) = digits(after + 1, 2) {
                                zm = m;
                            }
                        }
                        let offset = zh * 60. + zm;
                        zone_minutes = if *sign == b'-' { -offset } else { offset };
                    }
                }
                _ => {}
            }
        }
    }
    let value = date_utc(year, month - 1., day, hour, minute, second) + fraction_ms - zone_minutes * 60_000.;
    value.is_finite().then_some(value)
}

/// JS `Date.UTC(year, monthIndex, day, h, m, s)` for whole-number inputs (years 0–99 are
/// 1900–1999; months and days roll over).
fn date_utc(year: f64, month: f64, day: f64, hour: f64, minute: f64, second: f64) -> f64 {
    let year = if (0. ..=99.).contains(&year) { 1900. + year } else { year };
    let total_months = year * 12. + month;
    let (y, m) = ((total_months / 12.).floor(), total_months.rem_euclid(12.));
    let days = days_from_civil(y as i64, m as i64 + 1, 1) as f64 + day - 1.;
    let time = ((hour * 60. + minute) * 60. + second) * 1000.;
    let value = days * 86_400_000. + time;
    if value.abs() > 8.64e15 {
        f64::NAN
    } else {
        value
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// One collation element: a digit run (numeric collation) or a character's primary weight.
#[derive(Clone, PartialEq, Eq)]
enum Element {
    Number(String),
    Weight(u32),
}

/// The primary weight of digits (all digit runs share the digit group, `CDGS` below).
const DIGIT_GROUP: u32 = 50;

/// ICU root primary order of the ASCII whitespace, punctuation and symbols, as Node's
/// `Intl.Collator` sorts them (`numeric: true, sensitivity: "base"`).
const PUNCTUATION_ORDER: &str = "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

fn ascii_weight(ch: char) -> Option<u32> {
    if ch.is_ascii_alphabetic() {
        return Some(100 + (ch.to_ascii_lowercase() as u32 - 'a' as u32));
    }
    PUNCTUATION_ORDER.chars().position(|p| p == ch).map(|at| at as u32 + 1)
}

/// The base letters of the Latin-1 letters (`sensitivity: "base"` ignores accents and case).
fn latin_base(ch: char) -> Option<&'static str> {
    Some(match ch.to_lowercase().next().unwrap_or(ch) {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => "a",
        'æ' => "ae",
        'ç' => "c",
        'è' | 'é' | 'ê' | 'ë' => "e",
        'ì' | 'í' | 'î' | 'ï' => "i",
        'ñ' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => "o",
        'ù' | 'ú' | 'û' | 'ü' => "u",
        'ý' | 'ÿ' => "y",
        'ß' => "ss",
        _ => return None,
    })
}

fn is_ignorable(ch: char) -> bool {
    matches!(ch, '\u{0}'..='\u{8}' | '\u{e}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{200b}'..='\u{200d}' | '\u{feff}')
}

fn elements(text: &str) -> Vec<Element> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_ascii_digit() {
            let mut run = String::from(ch);
            while let Some(next) = chars.peek().copied().filter(char::is_ascii_digit) {
                run.push(next);
                chars.next();
            }
            let trimmed = run.trim_start_matches('0');
            out.push(Element::Number(if trimmed.is_empty() { "0".to_owned() } else { trimmed.to_owned() }));
        } else if is_ignorable(ch) {
            continue;
        } else if let Some(weight) = ascii_weight(ch) {
            out.push(Element::Weight(weight));
        } else if let Some(base) = latin_base(ch) {
            out.extend(base.chars().filter_map(ascii_weight).map(Element::Weight));
        } else {
            // Other scripts after Latin, in code point order.
            let lower = ch.to_lowercase().next().unwrap_or(ch);
            out.push(Element::Weight(1_000 + lower as u32));
        }
    }
    out
}

/// `new Intl.Collator(undefined, { numeric: true, sensitivity: "base" }).compare` at the primary
/// level: ICU's ASCII order, digit runs by value, case and Latin-1 accents ignored. Other
/// scripts sort after Latin by code point (parity-gaps "Local sort collation").
pub fn collate(left: &str, right: &str) -> Ordering {
    let (l, r) = (elements(left), elements(right));
    for (a, b) in l.iter().zip(r.iter()) {
        let compared = match (a, b) {
            (Element::Number(a), Element::Number(b)) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
            (Element::Number(_), Element::Weight(w)) => DIGIT_GROUP.cmp(w),
            (Element::Weight(w), Element::Number(_)) => w.cmp(&DIGIT_GROUP),
            (Element::Weight(a), Element::Weight(b)) => a.cmp(b),
        };
        if compared != Ordering::Equal {
            return compared;
        }
    }
    l.len().cmp(&r.len())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::{json, Value};

    use super::*;

    fn one_column(values: Vec<Value>, column_type: &str) -> CompactResult {
        let rows: Vec<Value> = values.into_iter().map(|value| json!([value])).collect();
        let value = json!({ "columns": ["v"], "column_types": [column_type], "rows": rows, "affected_rows": 0, "execution_time_ms": 1 });
        let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
        CompactResult::from(result)
    }

    /// `dataGridSort.ts` with mixed NULLs, numeric strings, text and dates (the full Vue replay
    /// is `tests/grid_parity.rs::local_sort_matches_vue`).
    #[test]
    fn local_sort_matches_vue() {
        let numeric = one_column(
            vec![json!("10"), Value::Null, json!(2), json!("-3.5"), json!("9007199254740993"), json!(1e3)],
            "numeric",
        );
        assert_eq!(sorted_row_indexes(&numeric, 0, SortDir::Asc, Some("numeric")), vec![3, 2, 0, 5, 4, 1]);
        // NULLs stay last when descending.
        assert_eq!(sorted_row_indexes(&numeric, 0, SortDir::Desc, Some("numeric")), vec![4, 5, 0, 2, 3, 1]);

        let text = one_column(vec![json!("item10"), json!("Item2"), json!("item1"), Value::Null, json!("_x")], "text");
        assert_eq!(sorted_row_indexes(&text, 0, SortDir::Asc, Some("text")), vec![4, 2, 1, 0, 3]);

        let dates = one_column(
            vec![json!("2024-01-02 00:00:00+02"), json!("2024-01-01 23:30:00"), json!("infinity"), json!("2023-12-31")],
            "timestamptz",
        );
        assert_eq!(sorted_row_indexes(&dates, 0, SortDir::Asc, Some("timestamptz")), vec![3, 0, 1, 2]);

        let mut state = SortState::default();
        state = next_sort_state(&state, 1);
        assert_eq!((state.column, state.direction), (Some(1), Some(SortDir::Asc)));
        state = next_sort_state(&state, 1);
        assert_eq!(state.direction, Some(SortDir::Desc));
        state = next_sort_state(&state, 1);
        assert_eq!((state.column, state.direction), (None, None));
        assert_eq!(collate("a01", "a1"), Ordering::Equal);
        assert_eq!(collate("ab", "a-b"), Ordering::Greater);
        assert_eq!(collate("é", "E"), Ordering::Equal);
    }

    /// Memory rule: the sort is a `u32` permutation; the shared rows are untouched.
    #[test]
    fn local_sort_is_a_permutation() {
        let values: Vec<Value> = (0..1_000).map(|i| json!((i * 7919) % 1_000)).collect();
        let result = Arc::new(one_column(values, "integer"));
        let before = Arc::as_ptr(&result);
        let heap = result.rows.heap_bytes();
        let order = sorted_row_indexes(&result, 0, SortDir::Asc, Some("integer"));
        assert_eq!(order.len(), result.rows.len());
        let mut seen = order.clone();
        seen.sort_unstable();
        assert!(seen.iter().enumerate().all(|(i, row)| *row as usize == i), "each row once");
        assert_eq!((Arc::as_ptr(&result), Arc::strong_count(&result), result.rows.heap_bytes()), (before, 1, heap));
        assert_eq!(std::mem::size_of_val(order.as_slice()), 4 * result.rows.len());
    }
}
