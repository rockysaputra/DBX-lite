//! What the three importers share: the JS value coercions their Vue sources lean on, the driver
//! profile record, and the step from a built JSON object to a `ConnectionConfig`.

use dbx_core::models::connection::ConnectionConfig;
use serde_json::{Map, Value};

use crate::connections::js;

/// A driver profile of the Vue import tables (`{ dbType, profile, label, port, user }`).
#[derive(Clone, Copy)]
pub(super) struct Profile {
    pub db_type: &'static str,
    pub profile: &'static str,
    pub label: &'static str,
    pub port: u16,
    pub user: &'static str,
}

pub(super) const fn profile(
    db_type: &'static str,
    profile: &'static str,
    label: &'static str,
    port: u16,
    user: &'static str,
) -> Profile {
    Profile { db_type, profile, label, port, user }
}

/// `normalizeKey`: lower case, then everything but `a-z0-9` dropped.
pub(super) fn normalize_key(value: &str) -> String {
    value.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// JS truthiness of a parsed JSON value.
pub(super) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `a || b || c`: the first truthy operand.
pub(super) fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values.iter().flatten().copied().find(|value| truthy(value))
}

/// `String(value)` for the shapes JSON can hold (`null` reads as "", the caller's `value ?? ""`).
pub(super) fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.as_f64().map_or_else(|| number.to_string(), format_number),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn format_number(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_string()
    } else if value == 0.0 {
        "0".to_string()
    } else {
        value.to_string()
    }
}

/// `getString`: a string trimmed, `null` as "", anything else through `String()`.
pub(super) fn get_string(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(value) => js::trim(&js_string(value)).to_string(),
    }
}

/// `normalizeKey(value)` of the DBeaver importer: `String(value || "")` first.
pub(super) fn normalize_key_value(value: Option<&Value>) -> String {
    match value {
        Some(value) if truthy(value) => normalize_key(&js_string(value)),
        _ => String::new(),
    }
}

/// `Number(value)`.
pub(super) fn js_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => js::number(text),
        Some(Value::Array(items)) => match items.as_slice() {
            [] => 0.0,
            [only] => js_number(Some(only)),
            _ => f64::NAN,
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `getNumber`: a finite positive number, else 0.
pub(super) fn get_number(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// A `port` the type can hold. Vue keeps any positive number (`Number("99999")`), which no
/// server can listen on and the saved config cannot store, so the profile's port stands in.
pub(super) fn port_or(value: f64, fallback: u16) -> u16 {
    if value > 0.0 {
        js::port(value).unwrap_or(fallback)
    } else {
        fallback
    }
}

/// A JSON object that did not come from a file as a `ConnectionConfig`. `None` when the shape
/// does not fit (an unknown `db_type`); serde's message is dropped on purpose, it can quote a value.
pub(super) fn config_from_map(map: Map<String, Value>) -> Option<ConnectionConfig> {
    serde_json::from_value(Value::Object(map)).ok()
}

pub(super) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn coercions_follow_js() {
        assert_eq!(normalize_key("My-SQL_8!"), "mysql8");
        assert_eq!(get_string(Some(&json!(3306))), "3306");
        assert_eq!(get_string(Some(&json!("  x "))), "x");
        assert_eq!(get_string(Some(&json!(null))), "");
        assert_eq!(js_number(Some(&json!("3306"))), 3306.0);
        assert_eq!(js_number(Some(&json!(true))), 1.0);
        assert!(!truthy(&json!("")) && !truthy(&json!(0)) && truthy(&json!([])));
        assert_eq!(port_or(99999.0, 3306), 3306);
        assert_eq!(port_or(0.0, 3306), 3306);
        assert_eq!(port_or(5432.0, 3306), 5432);
    }
}
