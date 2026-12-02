//! The per-tab memory of the structured filter builder (`lib/dataGrid/dataGridFilterBuilderPersistence.ts`,
//! "FP"): rules, the applied structured WHERE, the manual WHERE and the server column filters,
//! kept per cache key under the setting `dbx-data-grid-structured-filters`
//! (`{ version: 1, entries: [[cacheKey, state], ...] }`), at most 128 entries, least recently
//! used out first.
//!
//! The memory is pure over a [`FilterStorage`]; the grid wires it to the settings store
//! ([`SettingsFilterStorage`]). The key functions are `DataGrid.vue:1154-1155`. Replayed by
//! `tests/edit_parity/filters.rs` (`filterPersistence`).

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::rules::{Conjunction, FilterMode, FilterRule};

/// `STORAGE_KEY`.
pub const STORAGE_KEY: &str = "dbx-data-grid-structured-filters";
/// `STORAGE_VERSION`.
pub const STORAGE_VERSION: u64 = 1;
/// `STRUCTURED_FILTER_STATE_CACHE_MAX_ENTRIES`.
pub const MAX_ENTRIES: usize = 128;

/// `DataGridCachedServerColumnFilter`: a "Database value filter" kept for one column.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerColumnFilter {
    pub condition: String,
    pub keys: Vec<String>,
    pub labels: Vec<String>,
}

/// `DataGridStructuredFilterCacheState`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterState {
    pub scope_key: String,
    pub manual_where: String,
    pub rules: Vec<FilterRule>,
    pub applied_where: String,
    /// By result column index.
    pub server_column_filters: BTreeMap<usize, ServerColumnFilter>,
}

impl FilterState {
    /// `hasNamedFilterRules`.
    fn has_named_rules(&self) -> bool {
        self.rules.iter().any(|rule| !rule.column.is_empty())
    }
}

/// `structuredFilterCacheKey` (`DG:1154`): the tab's cache key, else the target's identity.
pub fn cache_key(
    cache_key: Option<&str>,
    connection_id: &str,
    database: &str,
    context: &str,
    table_schema: &str,
    table_name: &str,
) -> String {
    match cache_key {
        Some(key) if !key.is_empty() => key.to_owned(),
        _ => [connection_id, database, context, table_schema, table_name].join("\u{1}"),
    }
}

/// `structuredFilterScopeKey` (`DG:1155`): where the rules apply; another table or other columns
/// make the remembered rules stale.
pub fn scope_key(
    connection_id: &str,
    database: &str,
    schema: &str,
    context: &str,
    table_schema: &str,
    table_name: &str,
    columns: &[&str],
) -> String {
    [connection_id, database, schema, context, table_schema, table_name, &columns.join("\0")].join("\u{1}")
}

/// Where the serialized memory lives (Vue: `localStorage`).
pub trait FilterStorage {
    fn get(&self) -> Option<String>;
    fn set(&mut self, text: &str);
    fn remove(&mut self);
}

/// The settings store row [`STORAGE_KEY`].
pub struct SettingsFilterStorage<'a>(pub &'a mut gpui_kit::App);

impl FilterStorage for SettingsFilterStorage<'_> {
    fn get(&self) -> Option<String> {
        match self.0.try_global::<crate::settings::SettingsStore>()?.raw(STORAGE_KEY)? {
            Value::String(text) => Some(text.clone()),
            Value::Null => None,
            other => Some(other.to_string()),
        }
    }

    fn set(&mut self, text: &str) {
        use gpui_kit::BorrowAppContext as _;
        if !self.0.has_global::<crate::settings::SettingsStore>() {
            return;
        }
        let value = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
        if let Err(error) =
            self.0.update_global::<crate::settings::SettingsStore, _>(|store, _| store.set_raw(STORAGE_KEY, value))
        {
            eprintln!("DBX_GPUI filter-persistence:save {error}");
        }
    }

    fn remove(&mut self) {
        use gpui_kit::BorrowAppContext as _;
        if !self.0.has_global::<crate::settings::SettingsStore>() {
            return;
        }
        let _ = self
            .0
            .update_global::<crate::settings::SettingsStore, _>(|store, _| store.set_raw(STORAGE_KEY, Value::Null));
    }
}

/// The in-memory cache, oldest first (`structuredFilterStateCache`, a `Map` in insertion order).
#[derive(Clone, Debug, Default)]
pub struct FilterMemory {
    entries: Vec<(String, FilterState)>,
    hydrated: bool,
}

impl FilterMemory {
    /// `ensureHydrated`: reads the storage once; a wrong version or a corrupt text is ignored.
    fn ensure_hydrated(&mut self, storage: &dyn FilterStorage) {
        if self.hydrated {
            return;
        }
        self.hydrated = true;
        let Some(raw) = storage.get() else { return };
        if raw.is_empty() {
            return;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
            self.entries.clear();
            return;
        };
        if parsed.get("version").and_then(Value::as_u64) != Some(STORAGE_VERSION) {
            return;
        }
        let Some(entries) = parsed.get("entries").and_then(Value::as_array) else { return };
        for entry in entries {
            let Some([key, state]) =
                entry.as_array().map(Vec::as_slice).and_then(|pair| <&[Value; 2]>::try_from(pair).ok())
            else {
                continue;
            };
            let Some(key) = key.as_str() else { continue };
            let Some(state) = sanitize_state(state) else { continue };
            self.put(key, state);
            if self.entries.len() >= MAX_ENTRIES {
                break;
            }
        }
    }

    fn put(&mut self, key: &str, state: FilterState) {
        self.entries.retain(|(existing, _)| existing != key);
        self.entries.push((key.to_owned(), state));
    }

    fn persist(&self, storage: &mut dyn FilterStorage) {
        if self.entries.is_empty() {
            storage.remove();
            return;
        }
        let entries: Vec<Value> = self.entries.iter().map(|(key, state)| json!([key, state_to_value(state)])).collect();
        storage.set(&json!({ "version": STORAGE_VERSION, "entries": entries }).to_string());
    }

    /// `loadDataGridStructuredFilterState`: a hit of the same scope becomes the newest entry.
    pub fn load(&mut self, storage: &dyn FilterStorage, cache_key: &str, scope_key: &str) -> Option<FilterState> {
        self.ensure_hydrated(storage);
        let at = self.entries.iter().position(|(key, state)| key == cache_key && state.scope_key == scope_key)?;
        let entry = self.entries.remove(at);
        let state = entry.1.clone();
        self.entries.push(entry);
        Some(state)
    }

    /// `saveDataGridStructuredFilterState`. A scope miss hydrates the empty default builder while
    /// the combined SQL is still in the input; it must not erase the visual rules (#8831).
    pub fn save(&mut self, storage: &mut dyn FilterStorage, cache_key: &str, state: FilterState) {
        self.ensure_hydrated(storage);
        if let Some((_, existing)) = self.entries.iter().find(|(key, _)| key == cache_key) {
            if existing.scope_key != state.scope_key && existing.has_named_rules() && !state.has_named_rules() {
                return;
            }
        }
        self.put(cache_key, state);
        while self.entries.len() > MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.persist(storage);
    }

    /// `clearDataGridStructuredFilterStatesForTab`: the tab's entry and its `<tab>-…` entries.
    pub fn clear_tab(&mut self, storage: &mut dyn FilterStorage, tab_id: &str) {
        self.ensure_hydrated(storage);
        let prefix = format!("{tab_id}-");
        self.entries.retain(|(key, _)| key != tab_id && !key.starts_with(&prefix));
        self.persist(storage);
    }

    /// `clearDataGridStructuredFilterStates`.
    pub fn clear_all(&mut self, storage: &mut dyn FilterStorage) {
        self.entries.clear();
        self.hydrated = true;
        self.persist(storage);
    }

    /// `dropDataGridStructuredFilterMemoryCache`: as if the process restarted.
    pub fn drop_memory(&mut self) {
        self.entries.clear();
        self.hydrated = false;
    }

    pub fn keys(&self) -> Vec<&str> {
        self.entries.iter().map(|(key, _)| key.as_str()).collect()
    }
}

fn sanitize_rule(value: &Value) -> Option<FilterRule> {
    let rule = value.as_object()?;
    Some(FilterRule {
        id: rule.get("id")?.as_str()?.to_owned(),
        column: rule.get("columnName")?.as_str()?.to_owned(),
        mode: FilterMode::parse(rule.get("mode")?.as_str()?)?,
        raw_value: rule.get("rawValue")?.as_str()?.to_owned(),
        raw_end_value: rule.get("rawEndValue")?.as_str()?.to_owned(),
        conjunction: Conjunction::parse(rule.get("conjunction")?.as_str()?)?,
        disabled: rule.get("disabled") == Some(&Value::Bool(true)),
    })
}

fn sanitize_server_filter(value: &Value) -> Option<ServerColumnFilter> {
    let filter = value.as_object()?;
    let strings = |value: &Value| -> Option<Vec<String>> {
        value.as_array()?.iter().map(|item| item.as_str().map(str::to_owned)).collect()
    };
    Some(ServerColumnFilter {
        condition: filter.get("condition")?.as_str()?.to_owned(),
        keys: strings(filter.get("keys")?)?,
        labels: strings(filter.get("labels")?)?,
    })
}

fn sanitize_state(value: &Value) -> Option<FilterState> {
    let state = value.as_object()?;
    let rules = state.get("rules")?.as_array()?.iter().filter_map(sanitize_rule).collect();
    let mut server_column_filters = BTreeMap::new();
    if let Some(filters) = state.get("serverColumnFilters").and_then(Value::as_object) {
        for (key, filter) in filters {
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let (Ok(index), Some(filter)) = (key.parse::<usize>(), sanitize_server_filter(filter)) {
                server_column_filters.insert(index, filter);
            }
        }
    }
    Some(FilterState {
        scope_key: state.get("scopeKey")?.as_str()?.to_owned(),
        manual_where: state.get("manualWhereInput")?.as_str()?.to_owned(),
        rules,
        applied_where: state.get("appliedWhereInput")?.as_str()?.to_owned(),
        server_column_filters,
    })
}

/// The stored shape of a state (`disabled` only when true, as `sanitizeRule` writes it).
pub fn state_to_value(state: &FilterState) -> Value {
    let rules: Vec<Value> = state
        .rules
        .iter()
        .map(|rule| {
            let mut out = Map::new();
            out.insert("id".into(), json!(rule.id));
            out.insert("columnName".into(), json!(rule.column));
            out.insert("mode".into(), json!(rule.mode.as_str()));
            out.insert("rawValue".into(), json!(rule.raw_value));
            out.insert("rawEndValue".into(), json!(rule.raw_end_value));
            out.insert("conjunction".into(), json!(rule.conjunction.as_str()));
            if rule.disabled {
                out.insert("disabled".into(), json!(true));
            }
            Value::Object(out)
        })
        .collect();
    let filters: Map<String, Value> = state
        .server_column_filters
        .iter()
        .map(|(index, filter)| {
            (index.to_string(), json!({ "condition": filter.condition, "keys": filter.keys, "labels": filter.labels }))
        })
        .collect();
    json!({
        "scopeKey": state.scope_key,
        "manualWhereInput": state.manual_where,
        "rules": rules,
        "appliedWhereInput": state.applied_where,
        "serverColumnFilters": filters,
    })
}

/// The `value` of a fixture `save` / `result` back as a state (tests).
pub fn state_from_value(value: &Value) -> Option<FilterState> {
    sanitize_state(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Memory(Option<String>);

    impl FilterStorage for Memory {
        fn get(&self) -> Option<String> {
            self.0.clone()
        }
        fn set(&mut self, text: &str) {
            self.0 = Some(text.to_owned());
        }
        fn remove(&mut self) {
            self.0 = None;
        }
    }

    fn state(scope: &str, column: &str) -> FilterState {
        let mut rule = FilterRule::new("r1".into());
        rule.column = column.into();
        FilterState { scope_key: scope.into(), rules: vec![rule], ..FilterState::default() }
    }

    #[test]
    fn keys_join_with_the_unit_separator() {
        assert_eq!(cache_key(Some("tab-1"), "c", "d", "table-data", "s", "t"), "tab-1");
        assert_eq!(cache_key(Some(""), "c", "d", "results", "", ""), "c\u{1}d\u{1}results\u{1}\u{1}");
        assert_eq!(
            scope_key("c1", "app", "public", "table-data", "public", "users", &["id", "name"]),
            "c1\u{1}app\u{1}public\u{1}table-data\u{1}public\u{1}users\u{1}id\0name"
        );
    }

    #[test]
    fn scope_miss_does_not_erase_named_rules() {
        let (mut memory, mut storage) = (FilterMemory::default(), Memory::default());
        memory.save(&mut storage, "t", state("s1", "id"));
        memory.save(&mut storage, "t", state("s2", ""));
        assert!(memory.load(&storage, "t", "s1").is_some());
        assert!(memory.load(&storage, "t", "s2").is_none());
    }

    #[test]
    fn memory_is_lru_128_and_survives_a_restart() {
        let (mut memory, mut storage) = (FilterMemory::default(), Memory::default());
        for index in 0..130 {
            memory.save(&mut storage, &format!("lru{index}"), state(&format!("s{index}"), ""));
        }
        assert_eq!(memory.keys().len(), 128);
        assert_eq!(memory.keys()[0], "lru2");
        memory.drop_memory();
        assert!(memory.load(&storage, "lru129", "s129").is_some());
        assert_eq!(memory.keys().len(), 128);
    }

    #[test]
    fn corrupt_and_foreign_versions_are_ignored() {
        let mut memory = FilterMemory::default();
        let storage = Memory(Some(r#"{"version":2,"entries":[]}"#.into()));
        assert!(memory.load(&storage, "k", "s").is_none());
        memory.drop_memory();
        let storage = Memory(Some("not json".into()));
        assert!(memory.load(&storage, "k", "s").is_none());
    }
}
