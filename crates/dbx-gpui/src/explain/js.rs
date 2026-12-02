//! JavaScript text rules the explain code relies on. `dbx-core` enables serde_json
//! `arbitrary_precision`, so a `Number`'s Display keeps the literal (`18000.0`) where Vue prints
//! `String(n)` (`18000`): every plan number goes through f64 and `js_number_string`.

use serde_json::Value;

use crate::grid::edit::coercion::{js_number_string, js_trim};

fn as_f64(number: &serde_json::Number) -> f64 {
    number.as_f64().unwrap_or(f64::NAN)
}

/// `numberLike` (EP:923): a number becomes JS `String(n)`; a non-blank string stays as written.
pub fn number_like(v: &Value) -> Option<String> {
    match v {
        Value::Number(number) => Some(js_number_string(as_f64(number))),
        Value::String(text) if !js_trim(text).is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// `stringValue` (EP:913): a string as is; a number or boolean through JS `String`.
pub fn string_value(v: &Value) -> Option<String> {
    match v {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(js_number_string(as_f64(number))),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// JS `String(value)`: `null` is "null", an array is its elements joined by "," (null as empty), an
/// object is "[object Object]". The caller maps a SQL `null` cell to "NULL" itself (EPV:67-70).
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number_string(as_f64(number)),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { js_string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `Number.prototype.toFixed(digits)` for finite `x >= 0`: the exact binary value rounded half up
/// (JS picks the larger `n` on a tie), so `1.005.toFixed(2)` is "1.00" and `0.125.toFixed(2)` "0.13".
/// From 1e21 up JS prints `String(x)` instead (R10: the one shared copy; the SQL-file dialog uses it too).
pub fn to_fixed(x: f64, digits: usize) -> String {
    if !x.is_finite() || x >= 1e21 {
        return js_number_string(x);
    }
    // A finite f64 has at most 1074 fractional digits, so this expansion is exact.
    let exact = format!("{x:.1074}");
    let (int, frac) = exact.split_once('.').unwrap_or((exact.as_str(), ""));
    let frac = frac.as_bytes();
    let mut kept: Vec<u8> = int.bytes().chain(frac.iter().copied().take(digits)).collect();
    if frac.get(digits).is_some_and(|d| *d >= b'5') {
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, b'1');
                break;
            }
            i -= 1;
            if kept[i] == b'9' {
                kept[i] = b'0';
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let (int, frac) = kept.split_at(kept.len() - digits);
    let int = String::from_utf8_lossy(int);
    if digits == 0 {
        int.into_owned()
    } else {
        format!("{int}.{}", String::from_utf8_lossy(frac))
    }
}

/// `JSON.stringify(v, null, 2)`: keys in stored order (`preserve_order` is on), numbers as JS text.
pub fn json_stringify_pretty(v: &Value) -> String {
    let mut out = String::new();
    write_json(v, 0, &mut out);
    out
}

fn write_json(v: &Value, depth: usize, out: &mut String) {
    let quote = |text: &str| serde_json::to_string(text).unwrap_or_default();
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            let n = as_f64(number);
            out.push_str(&if n.is_finite() { js_number_string(n) } else { "null".into() });
        }
        Value::String(text) => out.push_str(&quote(text)),
        Value::Array(items) if items.is_empty() => out.push_str("[]"),
        Value::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                out.push_str(&"  ".repeat(depth + 1));
                write_json(item, depth + 1, out);
                out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
            }
            out.push_str(&"  ".repeat(depth));
            out.push(']');
        }
        Value::Object(map) if map.is_empty() => out.push_str("{}"),
        Value::Object(map) => {
            out.push_str("{\n");
            let last = map.len() - 1;
            for (i, (key, item)) in map.iter().enumerate() {
                out.push_str(&"  ".repeat(depth + 1));
                out.push_str(&quote(key));
                out.push_str(": ");
                write_json(item, depth + 1, out);
                out.push_str(if i < last { ",\n" } else { "\n" });
            }
            out.push_str(&"  ".repeat(depth));
            out.push('}');
        }
    }
}
