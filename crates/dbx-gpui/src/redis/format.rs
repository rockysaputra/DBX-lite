//! How the Redis console prints a command result (`lib/redis/redisValuePresentation.ts:199-241`). Pure; a big reply
//! formats on a background thread (R6, binding rule 7). The blob branch of `formatRedisStringValue` is not ported:
//! the driver emits no blob objects for command results (`redis_command_raw_to_json`).

use serde_json::Value;

use crate::query::rules::js_trim;
use crate::widgets::json_editor::source::{format_json_source, parse_json_lossless};
use crate::widgets::value_view::text::sanitize_display_text;

/// `formatRedisStringValue` (`RVP:199-203`): trimmed, non-empty text that both the source formatter and the
/// lossless parser accept prints formatted with 2 spaces (numbers keep their spelling), anything else prints with the
/// control characters dropped.
pub fn format_string_value(value: &str) -> String {
    let trimmed = js_trim(value);
    if !trimmed.is_empty() {
        if let Ok(formatted) = format_json_source(trimmed, Some(2)) {
            if parse_json_lossless(trimmed).is_ok() {
                return formatted;
            }
        }
    }
    sanitize_display_text(value)
}

/// `formatRedisCommandResult` (`RVP:205-208`): a string through [`format_string_value`], anything else pretty JSON.
pub fn format_command_result(value: &Value) -> String {
    match value {
        Value::String(text) => format_string_value(text),
        other => pretty(other),
    }
}

/// `formatRedisConsoleValue` (`RVP:235-241`): a cluster INFO value prints `"{addr}\n{text}"` per node, joined by
/// newlines; a string through [`format_string_value`]; the rest pretty JSON.
pub fn format_console_value(value: &Value) -> String {
    if let Some(nodes) = cluster_info(value) {
        return nodes.iter().map(|(addr, info)| format!("{addr}\n{info}")).collect::<Vec<_>>().join("\n");
    }
    format_command_result(value)
}

/// `isRedisClusterInfoValue` (`RVP:221-223`): a non-empty array of `[addr, text]` string pairs, each text starting
/// with the INFO section marker `"# "`.
fn cluster_info(value: &Value) -> Option<Vec<(&str, &str)>> {
    let items = value.as_array().filter(|items| !items.is_empty())?;
    items
        .iter()
        .map(|item| match item.as_array()?.as_slice() {
            [Value::String(addr), Value::String(info)] if info.starts_with("# ") => {
                Some((addr.as_str(), info.as_str()))
            }
            _ => None,
        })
        .collect()
}

/// `JSON.stringify(value, null, 2)`.
fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}
