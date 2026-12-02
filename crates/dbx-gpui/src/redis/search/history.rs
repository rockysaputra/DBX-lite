//! `lib/redis/redisKeySearchHistory.ts`: the newest-first patterns a user submitted, per connection and
//! database, in the registry row `dbx-redis-key-search-history` (R9). The wire shape is Vue's
//! `{"version":1,"scopes":{"<connection>\u0001<db>":[..]}}`; anything else reads as empty.
//!
//! The functions work on a `serde_json::Value` so the fixture replay and imported Vue values are exercised
//! without a store; [`read_history`] and [`write_history`] move the value in and out of the `SettingsStore`.

use gpui_kit::{App, BorrowAppContext as _};
use serde_json::{json, Map, Value};

use crate::redis::keylist::pattern::js_trim;
use crate::settings::store::SettingsStore;

/// The `SettingsStore` row (the Vue `localStorage` key).
pub const HISTORY_KEY: &str = "dbx-redis-key-search-history";
pub const MAX_HISTORY_PER_SCOPE: usize = 20;

/// `redisKeySearchHistoryScopeKey`: `<connection>\u{1}<db>`.
pub fn scope_key(connection_id: &str, db: u32) -> String {
    format!("{connection_id}\u{1}{db}")
}

/// `readHistory`: a stored value that is not `{version: 1, scopes: {..}}` is an empty history.
fn is_valid(store: &Value) -> bool {
    store.get("version").and_then(Value::as_f64) == Some(1.0) && store.get("scopes").is_some_and(Value::is_object)
}

fn entries(store: &Value, scope: &str) -> Vec<String> {
    if !is_valid(store) {
        return Vec::new();
    }
    store["scopes"]
        .get(scope)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// `mergeUniqueNewestFirst`: trimmed, empty dropped, first of case-insensitive duplicates kept, 20 at most.
fn merge_unique_newest_first(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut merged = Vec::new();
    for item in items {
        let normalized = js_trim(&item);
        if normalized.is_empty() || !seen.insert(normalized.to_lowercase()) {
            continue;
        }
        merged.push(normalized.to_string());
        if merged.len() >= MAX_HISTORY_PER_SCOPE {
            break;
        }
    }
    merged
}

/// `loadRedisKeySearchHistory`: the scope's entries, narrowed by a case-insensitive `contains` of the trimmed
/// query when there is one, at most 20.
pub fn load(store: &Value, scope: &str, query: &str) -> Vec<String> {
    let query = js_trim(query).to_lowercase();
    let mut items = entries(store, scope);
    if !query.is_empty() {
        items.retain(|entry| entry.to_lowercase().contains(&query));
    }
    items.truncate(MAX_HISTORY_PER_SCOPE);
    items
}

fn set_scope(store: &mut Value, scope: &str, items: Option<Vec<String>>) {
    // `writeHistory` stores `{version: 1, scopes}` only: other fields of the old value do not survive a write.
    let mut scopes: Map<String, Value> =
        if is_valid(store) { store["scopes"].as_object().cloned().unwrap_or_default() } else { Map::new() };
    match items {
        Some(items) => {
            scopes.insert(scope.to_string(), Value::Array(items.into_iter().map(Value::String).collect()));
        }
        None => {
            // `delete history.scopes[key]`: the other scopes keep their order.
            scopes = scopes.into_iter().filter(|(key, _)| key != scope).collect();
        }
    }
    *store = json!({ "version": 1, "scopes": scopes });
}

/// `rememberRedisKeySearchHistory`: the trimmed value goes first, a case-insensitive duplicate moves up, the
/// scope keeps 20. An empty value changes nothing.
pub fn remember(store: &mut Value, scope: &str, value: &str) -> Vec<String> {
    let normalized = js_trim(value);
    if normalized.is_empty() {
        return load(store, scope, "");
    }
    let previous = entries(store, scope);
    let merged = merge_unique_newest_first(std::iter::once(normalized.to_string()).chain(previous));
    set_scope(store, scope, Some(merged.clone()));
    merged
}

/// `forgetRedisKeySearchHistory`: drops the case-insensitive match; a scope that empties is removed.
pub fn forget(store: &mut Value, scope: &str, value: &str) -> Vec<String> {
    let normalized = js_trim(value).to_lowercase();
    if normalized.is_empty() {
        return load(store, scope, "");
    }
    let kept: Vec<String> =
        entries(store, scope).into_iter().filter(|entry| entry.to_lowercase() != normalized).collect();
    set_scope(store, scope, if kept.is_empty() { None } else { Some(kept) });
    load(store, scope, "")
}

/// The stored history (`Null` when nothing is stored or no settings store is installed).
pub fn read_history(cx: &App) -> Value {
    cx.try_global::<SettingsStore>().and_then(|store| store.raw(HISTORY_KEY)).cloned().unwrap_or(Value::Null)
}

/// Stores the history. A failure is logged without the entries.
pub fn write_history(cx: &mut App, value: Value) {
    if !cx.has_global::<SettingsStore>() {
        return;
    }
    let result = cx.update_global::<SettingsStore, _>(|store, _| store.set_raw(HISTORY_KEY, value));
    if let Err(error) = result {
        eprintln!("redis: search history not saved: {error}");
    }
}
