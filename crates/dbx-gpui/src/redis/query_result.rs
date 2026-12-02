//! A Redis command reply as a grid result (`redisCommandResultToQueryResult`,
//! `lib/redis/redisQueryResult.ts:25-75`). Pure: the query tab's run path shapes every reply with it.

use std::sync::OnceLock;

use dbx_core::types::QueryResult;
use regex::Regex;
use serde_json::{json, Value};

use super::format::format_command_result;
use super::safety::is_js_space;

/// `WITHSCORES_COMMANDS` (`RQR:6`).
const WITHSCORES_COMMANDS: [&str; 8] =
    ["ZRANGE", "ZREVRANGE", "ZRANGEBYSCORE", "ZREVRANGEBYSCORE", "ZRANDMEMBER", "ZDIFF", "ZINTER", "ZUNION"];

/// `/\bWITHSCORES\b/i`: JS word boundaries and case folding are ASCII-only here.
fn withscores_modifier() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i-u)\bWITHSCORES\b").expect("a valid pattern"))
}

/// `commandHead` (`RQR:9-11`): the first `\s+`-split token of the trimmed command, upper-cased.
fn command_head(command: &str) -> String {
    command.trim_matches(is_js_space).split(is_js_space).next().unwrap_or("").to_uppercase()
}

fn has_withscores_modifier(command: &str) -> bool {
    WITHSCORES_COMMANDS.contains(&command_head(command).as_str()) && withscores_modifier().is_match(command)
}

fn pair_rows(items: &[Value]) -> Vec<Vec<Value>> {
    items
        .chunks_exact(2)
        .map(|pair| {
            vec![Value::String(format_command_result(&pair[0])), Value::String(format_command_result(&pair[1]))]
        })
        .collect()
}

fn build(columns: &[&str], rows: Vec<Vec<Value>>, affected: usize, elapsed_ms: f64) -> QueryResult {
    // `Math.max(0, Math.round(elapsedMs))`; a NaN counts as 0.
    let elapsed = if elapsed_ms.is_finite() { elapsed_ms.round().max(0.) as u64 } else { 0 };
    serde_json::from_value(json!({
        "columns": columns,
        "rows": rows,
        "affected_rows": affected,
        "execution_time_ms": elapsed,
    }))
    .expect("a query result shape")
}

/// The four shapes of `RQR:25-75`, in Vue's order: `HGETALL` pairs, `WITHSCORES` pairs, cluster `INFO`
/// pairs of raw strings, any other array, then a scalar.
pub fn command_result_to_query_result(value: &Value, elapsed_ms: f64, command: Option<&str>) -> QueryResult {
    let command = command.filter(|command| !command.is_empty());
    if let Value::Array(items) = value {
        if let Some(command) = command {
            if command_head(command) == "HGETALL" {
                return build(&["field", "value"], pair_rows(items), items.len() / 2, elapsed_ms);
            }
            if has_withscores_modifier(command) {
                let rows = pair_rows(items);
                let count = rows.len();
                return build(&["member", "score"], rows, count, elapsed_ms);
            }
        }
        let all_string_pairs = !items.is_empty()
            && items
                .iter()
                .all(|item| matches!(item, Value::Array(pair) if pair.len() == 2 && pair.iter().all(Value::is_string)));
        if all_string_pairs {
            let rows =
                items.iter().filter_map(Value::as_array).map(|pair| vec![pair[0].clone(), pair[1].clone()]).collect();
            return build(&["(index)", "value"], rows, items.len(), elapsed_ms);
        }
        let rows = items
            .iter()
            .enumerate()
            .map(|(index, item)| vec![Value::from(index + 1), Value::String(format_command_result(item))])
            .collect();
        return build(&["(index)", "value"], rows, items.len(), elapsed_ms);
    }
    build(&["result"], vec![vec![Value::String(format_command_result(value))]], 0, elapsed_ms)
}
