//! The filter and sort text of the document browser (`lib/app/documentStoreProvider.ts`, "DSP:587-717";
//! R7, R8). The filter text is normalised by `dbx_core::mongo_shell::normalize_json_argument` (the json5 twin
//! of Vue's `normalizeJsonArgument`), with a strict-JSON fallback; unsafe integers are rewritten on the
//! parsed value (`rewrite_unsafe_integers`, `DSP:595-675`). The structured filter is cut (R8), so there is
//! no `$and:[manual, structured]`.
//!
//! Known differences from Vue (`knownDivergences` in `mongo-parity.json`): error texts; input only one side
//! accepts (json5 reads hex, `Infinity` and trailing commas, `normalizeJsonArgument` reads some shell
//! forms json5 rejects); numbers keep the spelling they were parsed with (`1.0` stays `1.0`, Vue prints
//! `1`); integers beyond `i64` are only read from strict JSON (the json5 reader rejects them).

use serde_json::{Map, Value};

use super::values::js_trim;
use crate::widgets::json_editor::source::parse_json_lossless;

const MAX_SAFE: i128 = 9_007_199_254_740_991;
const MIN_INT64: i128 = -9_223_372_036_854_775_808;
const MAX_INT64: i128 = 9_223_372_036_854_775_807;

/// `rewriteUnsafeIntegerTokens` on a parsed value (DSP:595-675): an integer literal beyond +-(2^53-1) and
/// inside int64 becomes `{"$numberLong": "<literal>"}`, beyond int64 the literal as a string. Decimals and
/// exponents are untouched. Numbers are read from their literal, never through `f64`.
pub fn rewrite_unsafe_integers(value: Value) -> Value {
    rewrite(value, true)
}

fn rewrite(value: Value, number_long: bool) -> Value {
    match value {
        Value::Number(number) => {
            let token = number.to_string();
            let digits = token.strip_prefix('-').unwrap_or(&token);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Value::Number(number);
            }
            match token.parse::<i128>() {
                Ok(n) if n.abs() <= MAX_SAFE => Value::Number(number),
                Ok(n) if number_long && (MIN_INT64..=MAX_INT64).contains(&n) => {
                    let mut wrapper = Map::new();
                    wrapper.insert("$numberLong".into(), Value::String(token));
                    Value::Object(wrapper)
                }
                // Beyond int64 (or the digits overflow i128), or not a Mongo filter: the literal as text.
                _ => Value::String(token),
            }
        }
        Value::Array(items) => Value::Array(items.into_iter().map(|item| rewrite(item, number_long)).collect()),
        Value::Object(map) => {
            Value::Object(map.into_iter().map(|(key, member)| (key, rewrite(member, number_long))).collect())
        }
        other => other,
    }
}

/// `parseDocumentFilterInput` (DSP:681-687): trim, empty is `{}`, normalise, strict-parse fallback, rewrite
/// the unsafe integers; a value that is not an object is `{}`.
pub fn parse_document_filter_input(input: &str) -> Result<Map<String, Value>, String> {
    parse_input(input, true)
}

fn parse_input(input: &str, number_long: bool) -> Result<Map<String, Value>, String> {
    let trimmed = js_trim(input);
    if trimmed.is_empty() {
        return Ok(Map::new());
    }
    let parsed = match dbx_core::mongo_shell::normalize_json_argument(trimmed)
        .and_then(|normalised| parse_json_lossless(&normalised).map_err(|error| error.to_string()))
    {
        Ok(value) => value,
        // json5 rejects integers beyond i64; strict JSON keeps them as literals.
        Err(error) => parse_json_lossless(trimmed).map_err(|_| error)?,
    };
    match rewrite(parsed, number_long) {
        Value::Object(map) => Ok(map),
        _ => Ok(Map::new()),
    }
}

fn non_empty_json(map: Map<String, Value>) -> Result<Option<String>, String> {
    if map.is_empty() {
        return Ok(None);
    }
    serde_json::to_string(&Value::Object(map)).map(Some).map_err(|error| error.to_string())
}

/// `currentDocumentFilterJson` (DSP:703-707) without `structured` (R8): `None` when the object is empty.
pub fn current_document_filter_json(input: &str) -> Result<Option<String>, String> {
    non_empty_json(parse_document_filter_input(input)?)
}

/// `currentDocumentSortJson` (DSP:709-712). Vue parses the sort without a store kind, so an unsafe integer
/// becomes a string, never `$numberLong`.
pub fn current_document_sort_json(input: &str) -> Result<Option<String>, String> {
    non_empty_json(parse_input(input, false)?)
}

/// `formatDocumentQueryInput` (DSP:714-717): the parsed filter, pretty printed with two spaces.
pub fn format_document_query_input(input: &str) -> Result<String, String> {
    let parsed = parse_document_filter_input(input)?;
    serde_json::to_string_pretty(&Value::Object(parsed)).map_err(|error| error.to_string())
}
