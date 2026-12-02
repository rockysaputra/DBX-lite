//! Cell edit text to cell value, as `lib/dataGrid/dataGridCellCoercion.ts:1-418` does it.
//!
//! The editor hands the grid a string; this module decides what the pending value is: NULL,
//! a number (or the number's text when a double would lose digits), a boolean, a Postgres
//! array, MySQL blob bytes as `0x..` hex, or the text itself. It also holds the booleans
//! helpers of `dataGridBooleanColumn.ts` and the editor / display text of the same file.
//!
//! JS semantics are reproduced where they show: `Number("")` is 0, `Number("0x10")` is 16,
//! `Number("Infinity")` is infinity (which JSON turns into null), and `===` on numbers
//! ignores the int / float split `serde_json` keeps ([`values_equal`]).

use std::sync::LazyLock;

use dbx_core::models::connection::DatabaseType;
use regex::Regex;
use serde_json::{Number, Value};

use crate::grid::is_numeric_column_type;

/// `NumericInputNumberFormat`. `None` means the separator is unknown (Vue's `undefined`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumberFormat {
    pub group_separator: Option<String>,
    pub decimal_separator: Option<String>,
}

impl Default for NumberFormat {
    /// `Intl.NumberFormat().formatToParts(12345.6)` for `en-US`.
    fn default() -> Self {
        Self { group_separator: Some(",".into()), decimal_separator: Some(".".into()) }
    }
}

/// `CoerceDataGridCellValueOptions` without the typed text.
#[derive(Clone, Debug, Default)]
pub struct CoercionContext<'a> {
    pub database_type: Option<DatabaseType>,
    /// `columnInfo.data_type`; `None` when the grid has no metadata for the column.
    pub data_type: Option<&'a str>,
    /// The cell's value before the edit; `None` is Vue's `undefined`, `Some(Null)` is SQL NULL.
    pub old_value: Option<&'a Value>,
    pub number_format: NumberFormat,
    pub preserve_empty_string: bool,
    /// Treat an empty inline bulk edit as SQL NULL before type coercion.
    pub empty_string_as_null: bool,
}

/// Coercion never fails in Vue (`coerceDataGridCellValue` always returns a value); the type only
/// keeps the call shape the brief names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoercionError {}

/// `coerceDataGridCellValue`.
pub fn coerce_cell_value(input: &str, ctx: &CoercionContext<'_>) -> Result<Value, CoercionError> {
    Ok(coerce(input, ctx))
}

fn coerce(value: &str, ctx: &CoercionContext<'_>) -> Value {
    let old = ctx.old_value;
    if value.is_empty() && ctx.empty_string_as_null {
        return Value::Null;
    }
    if value.is_empty() && matches!(old, Some(Value::Null)) && !ctx.preserve_empty_string {
        return Value::Null;
    }
    if let Some(blob) = coerce_mysql_blob_text(value, ctx) {
        return blob;
    }
    if let Some(array) = coerce_postgres_array(value, ctx) {
        return array;
    }
    let use_sampled = normalize_data_type(ctx.data_type).is_empty();
    let numeric_input = is_numeric_column_type(ctx.data_type) || (use_sampled && matches!(old, Some(Value::Number(_))));
    let numeric_text = normalize_grouped_number_text(value, ctx.data_type, old, &ctx.number_format);
    if is_boolean_input_column(ctx) || (use_sampled && matches!(old, Some(Value::Bool(_)))) {
        // MySQL exposes TINYINT(1) as an integer in the grid. Keep its numeric 0/1 edits numeric
        // while still accepting explicit TRUE/FALSE aliases.
        if let Some(flag) = parse_boolean_input(&numeric_text, !is_mysql_tinyint_one(ctx)) {
            return Value::Bool(flag);
        }
    }
    if numeric_input {
        let num = js_number(&numeric_text);
        if !num.is_nan() {
            if should_preserve_numeric_text(ctx.data_type, num, &numeric_text) {
                // Keep precision-sensitive numeric edits as text; JS Number rounds 64-bit integers.
                let text = js_trim(&numeric_text);
                if let Some(old) = old {
                    if text == js_string(old) {
                        return old.clone();
                    }
                }
                return Value::String(text.to_owned());
            }
            return number_value(num);
        }
    }
    Value::String(normalize_smart_quoted_json_input(&numeric_text))
}

// ---------- JS helpers ----------

fn is_js_whitespace(c: char) -> bool {
    // ECMAScript WhiteSpace + LineTerminator: Unicode `Zs`, TAB, VT, FF, ZWNBSP, LF, CR, LS, PS.
    // (Not U+0085, which Rust's `char::is_whitespace` includes.)
    matches!(c, '\u{9}'..='\u{d}' | '\u{20}' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// `String.prototype.trim`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn is_safe_integer(num: f64) -> bool {
    num.is_finite() && num.fract() == 0.0 && num.abs() <= MAX_SAFE_INTEGER
}

/// `Number(text)` for a string. NaN when the text is not a numeric literal.
pub fn js_number(text: &str) -> f64 {
    static DECIMAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$").unwrap());
    let text = js_trim(text);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = text.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return digits
                .chars()
                .fold(0.0, |acc, c| acc * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0)));
        }
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if DECIMAL.is_match(text) {
        return text.parse::<f64>().unwrap_or(f64::NAN);
    }
    f64::NAN
}

/// A JS number as a JSON value: integral values become integers, non-finite values become null
/// (`JSON.stringify(Infinity)`).
pub fn number_value(num: f64) -> Value {
    if !num.is_finite() {
        return Value::Null;
    }
    if num.fract() == 0.0 && num.abs() <= 9_007_199_254_740_992.0 {
        return Value::Number(Number::from(num as i64));
    }
    Number::from_f64(num).map_or(Value::Null, Value::Number)
}

/// `String(number)`.
pub fn js_number_string(num: f64) -> String {
    if num.is_nan() {
        return "NaN".into();
    }
    if num.is_infinite() {
        return if num > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if num == 0.0 {
        return "0".into();
    }
    let abs = num.abs();
    if (1e-6..1e21).contains(&abs) {
        return format!("{num}");
    }
    // `{:e}` gives "1.5e-7" / "1e21"; JS spells a positive exponent "e+21".
    let text = format!("{num:e}");
    match text.split_once('e') {
        Some((mantissa, exp)) if !exp.starts_with('-') => format!("{mantissa}e+{exp}"),
        _ => text,
    }
}

fn number_to_f64(number: &Number) -> f64 {
    number.as_f64().unwrap_or(f64::NAN)
}

/// `String(value)` for a cell value.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match number.as_i64() {
            Some(int) if int.unsigned_abs() <= 9_007_199_254_740_992 => int.to_string(),
            // An integer beyond 2^53, or a float, prints as its double.
            _ => js_number_string(number_to_f64(number)),
        },
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { js_string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `a === b` for two cell values the way the grid compares an edit with the original: numbers by
/// value (`1` equals `1.0`), everything else structurally. Vue compares arrays and objects by
/// reference; the Postgres array coercion returns the old array itself when nothing changed, which
/// structural equality reproduces.
pub fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => number_to_f64(x) == number_to_f64(y),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(l, r)| values_equal(l, r)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(key, l)| y.get(key).is_some_and(|r| values_equal(l, r)))
        }
        _ => a == b,
    }
}

fn normalize_data_type(data_type: Option<&str>) -> String {
    js_trim(data_type.unwrap_or("")).to_lowercase()
}

// ---------- booleans ----------

fn parse_boolean_input(value: &str, allow_numeric_aliases: bool) -> Option<bool> {
    let normalized = js_trim(value).to_lowercase();
    match normalized.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        "1" if allow_numeric_aliases => Some(true),
        "0" if allow_numeric_aliases => Some(false),
        _ => None,
    }
}

fn is_boolean_input_column(ctx: &CoercionContext<'_>) -> bool {
    is_boolean_column_type(ctx.data_type, ctx.database_type) || is_mysql_tinyint_one(ctx)
}

fn is_mysql_tinyint_one(ctx: &CoercionContext<'_>) -> bool {
    ctx.database_type == Some(DatabaseType::Mysql)
        && ctx.data_type.is_some_and(|ty| js_trim(ty).to_lowercase() == "tinyint(1)")
}

/// `isBooleanColumnType` (`dataGridBooleanColumn.ts:6`).
pub fn is_boolean_column_type(data_type: Option<&str>, database_type: Option<DatabaseType>) -> bool {
    let Some(data_type) = data_type.filter(|ty| !ty.is_empty()) else {
        return false;
    };
    let normalized = js_trim(data_type).to_lowercase();
    if normalized == "boolean" || normalized == "bool" {
        return true;
    }
    match database_type {
        Some(DatabaseType::SqlServer) => normalized == "bit",
        Some(DatabaseType::Mysql) => normalized == "bit" || normalized == "bit(1)",
        _ => false,
    }
}

/// `BOOLEAN_CELL_EDITOR_VALUES`.
pub const BOOLEAN_CELL_EDITOR_VALUES: [&str; 2] = ["true", "false"];

/// `normalizeBooleanCellValue`.
pub fn normalize_boolean_cell_value(value: &Value) -> Option<bool> {
    match value {
        Value::Null => None,
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => Some(number_to_f64(number) != 0.0),
        Value::String(text) => match js_trim(text).to_lowercase().as_str() {
            "true" | "1" | "t" | "yes" => Some(true),
            "false" | "0" | "f" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// `isBooleanCellValue`.
pub fn is_boolean_cell_value(value: &Value) -> bool {
    value.is_null() || normalize_boolean_cell_value(value).is_some()
}

/// `nextBooleanCellValue`: true to false, false to NULL (when nullable) or true, anything else to true.
pub fn next_boolean_cell_value(current: &Value, nullable: bool) -> Option<bool> {
    match normalize_boolean_cell_value(current) {
        Some(true) => Some(false),
        Some(false) => (!nullable).then_some(true),
        None => Some(true),
    }
}

/// `booleanCellEditorValue`.
pub fn boolean_cell_editor_value(value: &Value) -> &'static str {
    match normalize_boolean_cell_value(value) {
        Some(true) => "true",
        Some(false) => "false",
        None => "",
    }
}

/// `parseBooleanCellEditorValue`: the outer `None` is Vue's `undefined` (no match).
pub fn parse_boolean_cell_editor_value(value: Option<&str>) -> Option<Option<bool>> {
    match value {
        None => Some(None),
        Some("true") => Some(Some(true)),
        Some("false") => Some(Some(false)),
        Some(_) => None,
    }
}

// ---------- numbers ----------

fn normalize_grouped_number_text(
    value: &str,
    data_type: Option<&str>,
    old: Option<&Value>,
    format: &NumberFormat,
) -> String {
    let use_sampled = normalize_data_type(data_type).is_empty() && matches!(old, Some(Value::Number(_)));
    if !is_numeric_column_type(data_type) && !use_sampled {
        return value.to_owned();
    }
    normalize_comma_separated_number_text(value, format)
}

fn normalize_comma_separated_number_text(value: &str, format: &NumberFormat) -> String {
    static GROUPED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([+-]?[0-9]{1,3}(?:,[0-9]{3})+(?:\.[0-9]+)?)([eE][+-]?[0-9]+)?$").unwrap());
    static SINGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]?[0-9]{1,3},[0-9]{3}$").unwrap());
    let trimmed = js_trim(value);
    let Some(caps) = GROUPED.captures(trimmed) else {
        return value.to_owned();
    };
    let mantissa = &caps[1];
    let exponent = caps.get(2).map_or("", |m| m.as_str());
    if SINGLE.is_match(mantissa) {
        let group = format.group_separator.as_deref();
        let decimal = format.decimal_separator.as_deref();
        if group == Some(",") && decimal != Some(",") {
            return format!("{}{exponent}", mantissa.replacen(',', "", 1));
        }
        if decimal == Some(",") {
            return format!("{}{exponent}", mantissa.replacen(',', ".", 1));
        }
        return value.to_owned();
    }
    format!("{}{exponent}", mantissa.replace(',', ""))
}

fn should_preserve_numeric_text(data_type: Option<&str>, parsed: f64, text: &str) -> bool {
    is_numeric_literal_text(text) && should_preserve_numeric_text_for_type(data_type, text, parsed)
}

fn should_preserve_numeric_text_for_type(data_type: Option<&str>, text: &str, parsed: f64) -> bool {
    static EXACT_DECIMAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?-u:\b)(?:decimal|numeric|number|dec|money|smallmoney|bigdecimal|bignumeric|big_numeric|fixed)(?-u:\b)",
        )
        .unwrap()
    });
    static LARGE_INTEGER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?-u:\b)(?:bigint|int8|int64|uint64|u64|bigserial|serial8|int128|uint128|int256|uint256)(?-u:\b)")
            .unwrap()
    });
    let normalized = normalize_data_type(data_type);
    if EXACT_DECIMAL.is_match(&normalized) {
        return true;
    }
    if LARGE_INTEGER.is_match(&normalized) {
        return !is_safe_integer(parsed);
    }
    numeric_text_would_lose_precision(text, parsed)
}

fn numeric_text_would_lose_precision(text: &str, parsed: f64) -> bool {
    if is_integer_literal_text(text) {
        return !is_safe_integer(parsed);
    }
    significant_digit_count(text) > 15
}

fn is_numeric_literal_text(text: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$").unwrap());
    RE.is_match(text)
}

fn is_integer_literal_text(text: &str) -> bool {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn significant_digit_count(text: &str) -> usize {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let mantissa = unsigned.split(['e', 'E']).next().unwrap_or("");
    let mantissa = mantissa.replacen('.', "", 1);
    mantissa.trim_start_matches('0').chars().count()
}

// ---------- smart quotes ----------

fn is_smart_double_quote(c: char) -> bool {
    matches!(c, '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{201f}' | '\u{ff02}')
}

fn normalize_smart_quotes(value: &str) -> String {
    value.chars().map(|c| if is_smart_double_quote(c) { '"' } else { c }).collect()
}

fn normalize_smart_quoted_json_input(value: &str) -> String {
    if !value.chars().any(is_smart_double_quote) {
        return value.to_owned();
    }
    let trimmed = js_trim(value);
    if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
        return value.to_owned();
    }
    if serde_json::from_str::<Value>(value).is_ok() {
        return value.to_owned();
    }
    let normalized = normalize_smart_quotes(value);
    if serde_json::from_str::<Value>(&normalized).is_ok() {
        normalized
    } else {
        value.to_owned()
    }
}

// ---------- Postgres arrays ----------

fn is_postgres_array_column(data_type: Option<&str>, old: Option<&Value>) -> bool {
    if matches!(old, Some(Value::Array(_))) {
        return true;
    }
    let data_type = normalize_data_type(data_type);
    data_type == "array" || data_type.ends_with("[]") || data_type.starts_with('_')
}

fn postgres_array_element_data_type(data_type: Option<&str>) -> String {
    let normalized = normalize_data_type(data_type);
    if let Some(rest) = normalized.strip_prefix('_') {
        return rest.to_owned();
    }
    if let Some(rest) = normalized.strip_suffix("[]") {
        return js_trim(rest).to_owned();
    }
    normalized
}

/// A parsed JSON number that JS would hold as a double: integral floats are integers again.
fn normalize_js_numbers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            if number.as_i64().is_none() && number.as_u64().is_none() {
                *value = number_value(number_to_f64(number));
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_js_numbers),
        Value::Object(map) => map.values_mut().for_each(normalize_js_numbers),
        _ => {}
    }
}

fn coerce_postgres_array(value: &str, ctx: &CoercionContext<'_>) -> Option<Value> {
    if ctx.database_type != Some(DatabaseType::Postgres) || !is_postgres_array_column(ctx.data_type, ctx.old_value) {
        return None;
    }
    let trimmed = js_trim(value);
    if trimmed.starts_with('[') {
        let mut parsed: Value = serde_json::from_str(&normalize_smart_quotes(trimmed)).ok()?;
        normalize_js_numbers(&mut parsed);
        return parsed.is_array().then_some(parsed);
    }
    if trimmed.starts_with('{') {
        let element_type = postgres_array_element_data_type(ctx.data_type);
        let parsed = Value::Array(parse_postgres_array_text(trimmed, &element_type)?);
        if let Some(old @ Value::Array(_)) = ctx.old_value {
            if json_text(&parsed) == json_text(old) {
                return Some(old.clone());
            }
        }
        return Some(parsed);
    }
    None
}

fn json_text(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// `parsePostgresArrayText`; `None` stands for the thrown "Invalid PG array literal".
fn parse_postgres_array_text(value: &str, numeric_data_type: &str) -> Option<Vec<Value>> {
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$").unwrap());
    let trimmed = js_trim(value);
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    let inner: Vec<char> = trimmed.chars().skip(1).collect::<Vec<_>>();
    let inner = &inner[..inner.len().saturating_sub(1)];
    if inner.is_empty() {
        return Some(Vec::new());
    }
    let mut elements = Vec::new();
    let mut i = 0;
    while i < inner.len() {
        while i < inner.len() && inner[i] == ' ' {
            i += 1;
        }
        if i >= inner.len() {
            break;
        }
        let element;
        if inner[i] == '"' {
            i += 1;
            let mut text = String::new();
            while i < inner.len() {
                if inner[i] == '\\' && i + 1 < inner.len() {
                    i += 1;
                    text.push(inner[i]);
                    i += 1;
                } else if inner[i] == '"' {
                    i += 1;
                    break;
                } else {
                    text.push(inner[i]);
                    i += 1;
                }
            }
            element = Value::String(text);
        } else if inner[i] == '{' {
            let mut depth = 0;
            let start = i;
            while i < inner.len() {
                if inner[i] == '{' {
                    depth += 1;
                } else if inner[i] == '}' {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                i += 1;
            }
            let nested: String = inner[start..i].iter().collect();
            element = Value::Array(parse_postgres_array_text(&nested, numeric_data_type)?);
        } else {
            let start = i;
            while i < inner.len() && inner[i] != ',' && inner[i] != '}' {
                i += 1;
            }
            let token: String = inner[start..i].iter().collect();
            let token = js_trim(&token);
            if token.eq_ignore_ascii_case("null") {
                element = Value::Null;
            } else if token.eq_ignore_ascii_case("true") || token.eq_ignore_ascii_case("false") {
                element = Value::Bool(token.eq_ignore_ascii_case("true"));
            } else if NUMBER.is_match(token) {
                let num = js_number(token);
                // JS numbers cannot carry 64-bit integer or high-precision decimal array elements exactly.
                element = if should_preserve_numeric_text_for_type(Some(numeric_data_type), token, num) {
                    Value::String(token.to_owned())
                } else {
                    number_value(num)
                };
            } else {
                element = Value::String(token.to_owned());
            }
        }
        elements.push(element);
        while i < inner.len() && inner[i] == ' ' {
            i += 1;
        }
        if i < inner.len() && inner[i] == ',' {
            i += 1;
        }
    }
    Some(elements)
}

fn format_postgres_array_text(items: &[Value]) -> String {
    format!("{{{}}}", items.iter().map(format_postgres_array_element).collect::<Vec<_>>().join(","))
}

fn format_postgres_array_element(value: &Value) -> String {
    match value {
        Value::Array(items) => format_postgres_array_text(items),
        Value::Null => "NULL".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_string(&Value::Number(number.clone())),
        other => {
            let text = match other {
                Value::String(text) => text.clone(),
                _ => json_text(other),
            };
            if !needs_quoted_postgres_array_element(&text) {
                return text;
            }
            format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
        }
    }
}

fn needs_quoted_postgres_array_element(value: &str) -> bool {
    value.is_empty()
        || value.chars().any(|c| is_js_whitespace(c) || matches!(c, ',' | '"' | '{' | '}' | '\\'))
        || value.eq_ignore_ascii_case("null")
}

// ---------- binary (MySQL blob) ----------

/// `isBlobCellColumnType`: `/^(?:blob|tinyblob|mediumblob|longblob)(?:\b|\()/i` on the trimmed type.
pub fn is_blob_column_type(column_type: Option<&str>) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:blob|tinyblob|mediumblob|longblob)(?:(?-u:\b)|\()").unwrap());
    column_type.map(js_trim).is_some_and(|ty| !ty.is_empty() && RE.is_match(ty))
}

fn bytes_from_hex(value: &str) -> Option<Vec<u8>> {
    let hex: String = value.chars().filter(|c| !is_js_whitespace(*c)).collect();
    if hex.is_empty() {
        return Some(Vec::new());
    }
    if hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect()
}

fn bytes_from_byte_array(value: &Value) -> Option<Vec<u8>> {
    let items = value.as_array()?;
    items
        .iter()
        .map(|item| {
            let num = item.as_f64()?;
            (num.fract() == 0.0 && (0.0..=255.0).contains(&num)).then_some(num as u8)
        })
        .collect()
}

/// `parseBinaryCellBytes` for a blob column on MySQL (bare hex is accepted for binary columns).
fn parse_binary_cell_bytes(value: Option<&Value>) -> Option<Vec<u8>> {
    static PREFIXED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:0[xX]|\\x)([0-9a-fA-F\s]*)$").unwrap());
    static ESCAPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\\x[0-9a-fA-F]{2}|\s)+$").unwrap());
    static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-fA-F\s]+$").unwrap());
    let value = value?;
    if let Value::String(text) = value {
        let trimmed = js_trim(text);
        if let Some(caps) = PREFIXED.captures(trimmed) {
            if let Some(bytes) = bytes_from_hex(&caps[1]) {
                return Some(bytes);
            }
        }
        if ESCAPE.is_match(trimmed) {
            return bytes_from_hex(&trimmed.replace("\\x", "").replace("\\X", ""));
        }
        if BARE.is_match(trimmed) {
            return bytes_from_hex(trimmed);
        }
    }
    bytes_from_byte_array(value).or_else(|| value.get("data").and_then(bytes_from_byte_array))
}

/// `printableUtf8Text`.
fn printable_utf8_text(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    // TextDecoder drops a leading BOM.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for c in text.chars() {
        let code = c as u32;
        let allowed = code == 9 || code == 10 || code == 13;
        if !allowed && (code <= 31 || (127..=159).contains(&code)) {
            return None;
        }
    }
    Some(text.to_owned())
}

/// `binaryCellUtf8Text(value, blobType, "mysql")`.
fn mysql_blob_utf8_text(value: Option<&Value>) -> Option<String> {
    printable_utf8_text(&parse_binary_cell_bytes(value)?)
}

fn coerce_mysql_blob_text(value: &str, ctx: &CoercionContext<'_>) -> Option<Value> {
    if ctx.database_type != Some(DatabaseType::Mysql) || !is_blob_column_type(ctx.data_type) {
        return None;
    }
    let original = mysql_blob_utf8_text(ctx.old_value)?;
    if value == original {
        return ctx.old_value.cloned();
    }
    let mut hex = String::from("0x");
    for byte in value.as_bytes() {
        hex.push_str(&format!("{byte:02x}"));
    }
    Some(Value::String(hex))
}

// ---------- editor and display text ----------

/// `dataGridCellEditorText`: what the inline editor shows for a cell.
pub fn cell_editor_text(value: Option<&Value>, database_type: Option<DatabaseType>, data_type: Option<&str>) -> String {
    let value = value.unwrap_or(&Value::Null);
    if value.is_null() {
        return String::new();
    }
    if database_type == Some(DatabaseType::Mysql) && is_blob_column_type(data_type) {
        if let Some(text) = mysql_blob_utf8_text(Some(value)) {
            return text;
        }
    }
    if let Value::Array(items) = value {
        if database_type == Some(DatabaseType::Postgres) && is_postgres_array_column(data_type, Some(value)) {
            return format_postgres_array_text(items);
        }
    }
    match value {
        Value::Array(_) | Value::Object(_) => json_text(value),
        other => js_string(other),
    }
}

/// `dataGridCellDisplayText`: `Some` replaces the grid's default text for the cell.
pub fn cell_display_text(
    value: &Value,
    database_type: Option<DatabaseType>,
    data_type: Option<&str>,
) -> Option<String> {
    static TIMESTAMP_TYPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^timestamp(?:\s*\([^)]*\))?(?:\s+(?:with|without)\s+time\s+zone)?$").unwrap()
    });
    static TIMESTAMP_VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9]{4}[-/][0-9]{1,2}[-/][0-9]{1,2}[ T][0-9]{1,2}:[0-9]{1,2}:[0-9]{1,2})\.([0-9]{1,2})(Z|[+-][0-9]{2}:?[0-9]{2})?$").unwrap()
    });
    if let Value::Array(items) = value {
        if database_type == Some(DatabaseType::Postgres) && is_postgres_array_column(data_type, Some(value)) {
            return Some(format_postgres_array_text(items));
        }
    }
    let Value::String(text) = value else {
        return None;
    };
    if TIMESTAMP_TYPE.is_match(js_trim(data_type.unwrap_or(""))) {
        if let Some(caps) = TIMESTAMP_VALUE.captures(text) {
            let display = format!("{}.{:0<3}{}", &caps[1], &caps[2], caps.get(3).map_or("", |m| m.as_str()));
            if display != *text {
                return Some(display);
            }
        }
    }
    if matches!(database_type, Some(DatabaseType::Oracle | DatabaseType::OceanbaseOracle)) {
        let base = normalize_data_type(data_type);
        let base = base.split(|c: char| matches!(c, '(' | ')') || c.is_whitespace()).next().unwrap_or("");
        if base == "date" {
            return format_oracle_date_display_text(text);
        }
    }
    None
}

fn format_oracle_date_display_text(value: &str) -> Option<String> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}").unwrap());
    static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{2}:[0-9]{2}:[0-9]{2}").unwrap());
    static FRACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\.[0-9]{1,9})(.*)$").unwrap());
    static ZONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-][0-9]{2}:[0-9]{2}$").unwrap());
    if !HEAD.is_match(value) {
        return None;
    }
    let chars: Vec<char> = value.chars().collect();
    let date: String = chars[..10].iter().collect();
    if chars.len() == 10 {
        return Some(date);
    }
    if chars[10] != 'T' && chars[10] != ' ' {
        return None;
    }
    let after: String = chars[11..].iter().collect();
    if !TIME.is_match(&after) {
        return None;
    }
    let time: String = chars[11..19].iter().collect();
    let mut rest: String = chars[19..].iter().collect();
    let mut fraction = None;
    if rest.starts_with('.') {
        let caps = FRACTION.captures(&rest)?;
        fraction = Some(caps[1].to_owned());
        rest = caps[2].to_owned();
    }
    if !rest.is_empty() && !rest.eq_ignore_ascii_case("z") && !ZONE.is_match(&rest) {
        return None;
    }
    if time == "00:00:00" && fraction.is_none() {
        return Some(date);
    }
    Some(format!("{date} {time}{}", fraction.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn coerce_with(input: &str, data_type: Option<&str>, db: DatabaseType, old: Option<&Value>) -> Value {
        let ctx = CoercionContext { database_type: Some(db), data_type, old_value: old, ..Default::default() };
        coerce_cell_value(input, &ctx).unwrap()
    }

    #[test]
    fn empty_over_null_stays_null_and_text_stays_text() {
        let null = Value::Null;
        assert_eq!(coerce_with("", Some("varchar"), DatabaseType::Mysql, Some(&null)), Value::Null);
        assert_eq!(coerce_with("", Some("varchar"), DatabaseType::Mysql, Some(&json!("x"))), json!(""));
    }

    #[test]
    fn js_number_follows_ecmascript() {
        assert_eq!(js_number(""), 0.0);
        assert_eq!(js_number(" 42 "), 42.0);
        assert_eq!(js_number("0x10"), 16.0);
        assert!(js_number("1 000").is_nan());
        assert!(js_number("1_0").is_nan());
        assert!(js_number("-0x10").is_nan());
        assert_eq!(js_number("-Infinity"), f64::NEG_INFINITY);
    }

    #[test]
    fn number_strings_follow_ecmascript() {
        assert_eq!(js_number_string(1.5), "1.5");
        assert_eq!(js_number_string(1e21), "1e+21");
        assert_eq!(js_number_string(1e-7), "1e-7");
        assert_eq!(js_number_string(123456.0), "123456");
    }

    #[test]
    fn numbers_compare_by_value() {
        assert!(values_equal(&json!(1), &json!(1.0)));
        assert!(!values_equal(&json!(1), &json!("1")));
        assert!(values_equal(&json!([1, 2.0]), &json!([1.0, 2])));
    }

    #[test]
    fn boolean_cycle() {
        assert_eq!(next_boolean_cell_value(&json!(true), true), Some(false));
        assert_eq!(next_boolean_cell_value(&json!(false), true), None);
        assert_eq!(next_boolean_cell_value(&json!(false), false), Some(true));
        assert_eq!(next_boolean_cell_value(&Value::Null, true), Some(true));
    }
}
