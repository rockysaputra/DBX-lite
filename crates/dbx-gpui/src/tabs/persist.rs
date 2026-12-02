//! The open-tabs payload (P2.7 Task 6, pure): what is written to `app_state.open_tabs` and how it comes
//! back at start-up.
//!
//! Mirrors `lib/app/openTabsPersistence.ts` (`OTP`): the payload (`:81-91`), `shouldPersistTabSql`
//! (`:100-103`), `restoredOriginalSql` (`:105-114`), the selection / viewport clamps (`:116-132`),
//! `restoredTabUiState` (`:136-147`), `serializeOpenTabs` (`:149-217`), `isSavedOpenTab` (`:219-223`),
//! `restoreOpenTabsArray` (`:225-280`) and `restoreOpenTabsState` (`:287-295`); the group repair of
//! `applyRestoredOpenTabs` (`QS:2166-2218`, restore order of guide 3.9); the save rule of `saveTabs`
//! (`QS:714-730`); and the UI-state limits of `lib/tabs/tabUiState.ts`.
//!
//! The record fields GPUI does not model stay in [`TabRecord::extra`] (and in [`SavedOpenTab::extra`] on
//! the wire) under their Vue names, so a payload written by the Tauri app survives a round trip here
//! unchanged: `tableMeta`, `objectBrowser`, `objectSource`, `mongoEditTarget`, `structureDraft`,
//! `resultRuns`, the `result*` sort and page inputs, `whereInput`, `orderByInput`, `mq*`, `nacos*`...
//!
//! Persisted offsets are UTF-16 code units, as in Vue (`sql.length`); the editor counts bytes, so the
//! workspace converts with [`byte_to_utf16`] / [`utf16_to_byte`] at the boundary.
//!
//! Nothing here reads a connection, a password or a secret store: a tab carries a `connectionId` only.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Number, Value};

use super::model::{ExternalLink, FileVersion, GroupState, Orientation, TabId, TabMode, TabRecord, TabStore};
use crate::saved_sql::positions::{Selection, Viewport};

/// `OPEN_TABS_STORAGE_KEY` / `ACTIVE_TAB_STORAGE_KEY`: the localStorage keys the importer keeps as
/// `ui:legacy:<key>` rows (`registry.rs`).
pub const LEGACY_OPEN_TABS_KEY: &str = "ui:legacy:dbx-open-tabs";
pub const LEGACY_ACTIVE_TAB_KEY: &str = "ui:legacy:dbx-active-tab";

/// `MAX_TAB_PAGE_UI_STATE_BYTES`.
pub const MAX_TAB_PAGE_UI_STATE_BYTES: usize = 64 * 1024;

/// `TAB_OUTPUT_VIEWS`.
const OUTPUT_VIEWS: [&str; 6] = ["result", "summary", "explain", "chart", "messages", "profile"];

// ---------------------------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------------------------

/// Reads a field leniently: a value of the wrong type is `None` instead of failing the whole tab
/// (Vue casts, it does not validate, past `isSavedOpenTab`).
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// `SavedOpenTab`. The offsets, the viewport and the UI state are kept as raw JSON (a Tauri payload may
/// hold fractional or negative numbers, which the restore clamps).
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SavedOpenTab {
    pub id: String,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    pub title: String,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub custom_title: Option<bool>,
    pub connection_id: String,
    pub database: String,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub catalog: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub original_sql: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub saved_sql_id: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub external_sql_path: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub external_sql_file_version: Option<FileVersion>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub external_sql_ignored_file_version: Option<FileVersion>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub external_sql_file_missing: Option<bool>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub auto_commit: Option<bool>,
    /// `{ scrollTop, scrollLeft }`.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub editor_viewport: Option<Value>,
    /// `{ anchor, head }`, UTF-16 offsets.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub editor_selection: Option<Value>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub last_executed_sql: Option<String>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub ui_state: Option<Value>,
    /// Every key this module does not model, written back unchanged.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl fmt::Debug for SavedOpenTab {
    /// Ids and sizes only: never the SQL.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedOpenTab")
            .field("id", &self.id)
            .field("mode", &self.mode)
            .field("sql_len", &self.sql.as_ref().map(String::len))
            .field("extra_keys", &self.extra.len())
            .finish()
    }
}

/// `PersistedEditorGroup`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SavedGroup {
    pub id: String,
    pub tab_ids: Vec<String>,
    /// Always written (`null` when the group has none).
    #[serde(default)]
    pub active_tab_id: Option<String>,
}

/// `OpenTabsStatePayload`: the single document `app_state.open_tabs` holds.
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OpenTabsPayload {
    pub tabs: Vec<SavedOpenTab>,
    /// Always written (`null` without an active tab).
    #[serde(default)]
    pub active_tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<SavedGroup>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<String>,
    /// Numbers, integral ones without a fraction (`json_number`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sizes: Option<Vec<Value>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl fmt::Debug for OpenTabsPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenTabsPayload")
            .field("tabs", &self.tabs.len())
            .field("active_tab_id", &self.active_tab_id)
            .field("groups", &self.groups.as_ref().map(Vec::len))
            .finish()
    }
}

impl OpenTabsPayload {
    /// The JSON document handed to `Storage::save_open_tabs_state`.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// What the editor and the result pane of a tab know that the record does not: the state saved next to
/// it and restored into it. Offsets are UTF-16 units.
#[derive(Clone, Default, PartialEq)]
pub struct LiveTabState {
    pub editor_viewport: Option<Viewport>,
    pub editor_selection: Option<Selection>,
    /// The whole `uiState` (`activeOutputView`, `resultPaneOpen`, `page`).
    pub ui_state: Option<Value>,
    pub auto_commit: Option<bool>,
    pub last_executed_sql: Option<String>,
    /// Fields the content owns and the record does not (a data tab's `whereInput`, `orderByInput`,
    /// `resultPageLimit`, `resultPageOffset`): written over `extra`; a `null` removes the key.
    pub extra: Map<String, Value>,
    /// A query tab's result fields, from its results (P2.7 Task 7). When set they replace the record's
    /// `resultRuns`, `activeResultRunId`, `resultAutoSave`, `resultEvicted` and `resultCacheKey`, so a
    /// result that ran again since the restore is never written back as evicted.
    pub results: Option<PersistedResults>,
}

impl fmt::Debug for LiveTabState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveTabState")
            .field("editor_viewport", &self.editor_viewport)
            .field("editor_selection", &self.editor_selection)
            .field("auto_commit", &self.auto_commit)
            .field("results", &self.results)
            .finish_non_exhaustive()
    }
}

/// One `resultRuns` entry as the open-tabs payload holds it (`OTP:198-210`): metadata only, the rows are
/// in the result cache under `resultCacheKey`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SavedResultRun {
    pub id: String,
    pub title: String,
    pub sequence: u32,
    pub sql: String,
    pub created_at: i64,
    pub pinned: bool,
    pub active_result_index: Option<usize>,
    pub result_cache_key: Option<String>,
    pub result_evicted: bool,
}

impl fmt::Debug for SavedResultRun {
    /// Never the SQL.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedResultRun")
            .field("id", &self.id)
            .field("sequence", &self.sequence)
            .field("pinned", &self.pinned)
            .field("result_cache_key", &self.result_cache_key)
            .field("result_evicted", &self.result_evicted)
            .finish_non_exhaustive()
    }
}

/// The result fields of a query tab: `resultRuns`, `activeResultRunId`, `resultAutoSave`, `resultEvicted`
/// and `resultCacheKey` (`OTP:196-214`), typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PersistedResults {
    pub runs: Vec<SavedResultRun>,
    pub active_run_id: Option<String>,
    /// `resultAutoSave`, only when it is a boolean.
    pub auto_save: Option<bool>,
    /// `resultEvicted === true`.
    pub evicted: bool,
    /// `resultCacheKey`, written only with `resultEvicted`.
    pub cache_key: Option<String>,
}

impl PersistedResults {
    pub const KEYS: [&'static str; 5] =
        ["resultRuns", "activeResultRunId", "resultAutoSave", "resultEvicted", "resultCacheKey"];

    /// Reads the fields from a saved tab's keys, leniently (a wrong-typed field is absent).
    pub fn from_extra(extra: &Map<String, Value>) -> Self {
        let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
        let number = |value: Option<&Value>| value.and_then(Value::as_f64).filter(|number| number.is_finite());
        let runs = extra
            .get("resultRuns")
            .and_then(Value::as_array)
            .map(|runs| {
                runs.iter()
                    .filter_map(Value::as_object)
                    .filter_map(|run| {
                        Some(SavedResultRun {
                            id: text(run.get("id"))?,
                            title: text(run.get("title")).unwrap_or_default(),
                            sequence: number(run.get("sequence")).map_or(0, |n| n.max(0.0) as u32),
                            sql: text(run.get("sql")).unwrap_or_default(),
                            created_at: number(run.get("createdAt")).map_or(0, |n| n as i64),
                            pinned: run.get("pinned").and_then(Value::as_bool) == Some(true),
                            active_result_index: number(run.get("activeResultIndex"))
                                .filter(|n| *n >= 0.0)
                                .map(|n| n as usize),
                            result_cache_key: text(run.get("resultCacheKey")),
                            result_evicted: run.get("resultEvicted").and_then(Value::as_bool) == Some(true),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        PersistedResults {
            runs,
            active_run_id: text(extra.get("activeResultRunId")),
            auto_save: extra.get("resultAutoSave").and_then(Value::as_bool),
            evicted: extra.get("resultEvicted").and_then(Value::as_bool) == Some(true),
            cache_key: text(extra.get("resultCacheKey")),
        }
    }

    /// Writes the fields over `extra` as `serializeOpenTabs` does for a query tab: `resultEvicted` only
    /// when true, `resultCacheKey` only with it, `resultRuns` only when there are runs (`pinned` and
    /// `resultEvicted` per run only when true), `activeResultRunId` and `resultAutoSave` when set.
    pub fn write_into(&self, extra: &mut Map<String, Value>) {
        for key in Self::KEYS {
            extra.remove(key);
        }
        if self.evicted {
            extra.insert("resultEvicted".into(), Value::Bool(true));
            if let Some(key) = &self.cache_key {
                extra.insert("resultCacheKey".into(), Value::String(key.clone()));
            }
        }
        if !self.runs.is_empty() {
            let runs = self
                .runs
                .iter()
                .map(|run| {
                    let mut out = Map::new();
                    out.insert("id".into(), Value::String(run.id.clone()));
                    out.insert("title".into(), Value::String(run.title.clone()));
                    out.insert("sequence".into(), Value::from(run.sequence));
                    out.insert("sql".into(), Value::String(run.sql.clone()));
                    out.insert("createdAt".into(), Value::from(run.created_at));
                    if run.pinned {
                        out.insert("pinned".into(), Value::Bool(true));
                    }
                    if let Some(index) = run.active_result_index {
                        out.insert("activeResultIndex".into(), Value::from(index));
                    }
                    if let Some(key) = &run.result_cache_key {
                        out.insert("resultCacheKey".into(), Value::String(key.clone()));
                    }
                    if run.result_evicted {
                        out.insert("resultEvicted".into(), Value::Bool(true));
                    }
                    Value::Object(out)
                })
                .collect();
            extra.insert("resultRuns".into(), Value::Array(runs));
        }
        if let Some(active) = &self.active_run_id {
            extra.insert("activeResultRunId".into(), Value::String(active.clone()));
        }
        if let Some(auto_save) = self.auto_save {
            extra.insert("resultAutoSave".into(), Value::Bool(auto_save));
        }
    }

    /// Every cache row these fields name (the startup prune keeps them).
    pub fn cache_keys(&self) -> Vec<String> {
        self.cache_key.iter().cloned().chain(self.runs.iter().filter_map(|run| run.result_cache_key.clone())).collect()
    }
}

/// `openTabsRestoreMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenTabsRestoreMode {
    #[default]
    All,
    Pinned,
    None,
}

impl OpenTabsRestoreMode {
    /// The setting's text (`all` / `pinned` / `none`); anything else is `all`.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "pinned" => OpenTabsRestoreMode::Pinned,
            "none" => OpenTabsRestoreMode::None,
            _ => OpenTabsRestoreMode::All,
        }
    }
}

/// `OpenTabsRestoreOptions` plus the mode.
#[derive(Clone, Debug, Default)]
pub struct RestoreOptions {
    pub mode: OpenTabsRestoreMode,
    /// `validConnectionIds`: a non-query tab of any other connection is dropped.
    pub valid_connection_ids: Option<HashSet<String>>,
    /// `queryOnly` (Vue's detached window; the fixture covers it).
    pub query_only: bool,
}

/// What a restore produces: the store (tabs, groups, focus, sizes, active tab, all repaired) and the
/// state each tab hands back to its editor and result pane.
pub struct RestoredTabs {
    pub store: TabStore,
    pub per_tab: HashMap<TabId, LiveTabState>,
}

impl fmt::Debug for RestoredTabs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RestoredTabs").field("tabs", &self.store.tabs().len()).finish()
    }
}

// ---------------------------------------------------------------------------------------------
// Numbers and offsets
// ---------------------------------------------------------------------------------------------

/// A JS number as JSON: whole numbers without a fraction.
pub fn json_number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map(Value::Number).unwrap_or(Value::Null)
    }
}

/// `Number(value)` for the cases a payload can hold.
fn js_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

/// UTF-16 code units before byte offset `byte` (clamped to a character boundary).
pub fn byte_to_utf16(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    text[..byte].encode_utf16().count()
}

/// The byte offset of UTF-16 offset `units` (clamped to the text; inside a surrogate pair it rounds
/// down to the character).
pub fn utf16_to_byte(text: &str, units: usize) -> usize {
    let mut seen = 0usize;
    for (at, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if seen + width > units {
            return at;
        }
        seen += width;
    }
    text.len()
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64)
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|text| !text.is_empty())
}

// ---------------------------------------------------------------------------------------------
// UI state (`lib/tabs/tabUiState.ts`)
// ---------------------------------------------------------------------------------------------

/// `sanitizeValue`: `Err` is Vue's thrown limit error, `Ok(None)` an `undefined`.
fn sanitize_value(value: &Value, depth: usize, budget: &mut i64) -> Result<Option<Value>, ()> {
    if depth > 10 {
        return Err(());
    }
    *budget -= match value {
        Value::String(text) => text.len() as i64,
        _ => 8,
    };
    if *budget < 0 {
        return Err(());
    }
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Number(_) => Ok(Some(value.clone())),
        Value::Array(items) => {
            if items.len() > 512 {
                return Err(());
            }
            let mut kept = Vec::with_capacity(items.len());
            for item in items {
                if let Some(entry) = sanitize_value(item, depth + 1, budget)? {
                    kept.push(entry);
                }
            }
            Ok(Some(Value::Array(kept)))
        }
        Value::Object(entries) => {
            if entries.len() > 128 {
                return Err(());
            }
            let mut kept = Map::new();
            for (key, entry) in entries {
                if matches!(key.as_str(), "__proto__" | "constructor" | "prototype") {
                    continue;
                }
                *budget -= key.len() as i64;
                if let Some(sanitized) = sanitize_value(entry, depth + 1, budget)? {
                    kept.insert(key.clone(), sanitized);
                }
            }
            Ok(Some(Value::Object(kept)))
        }
    }
}

/// `sanitizeTabPageUiState`: a plain object within the limits (depth 10, 512 array items, 128 keys and
/// 64 KiB) and non-empty; anything else is `None`.
pub fn sanitize_tab_page_ui_state(value: &Value) -> Option<Value> {
    if !value.is_object() {
        return None;
    }
    let mut budget = MAX_TAB_PAGE_UI_STATE_BYTES as i64;
    let normalized = sanitize_value(value, 0, &mut budget).ok().flatten()?;
    if normalized.as_object().is_none_or(Map::is_empty) {
        return None;
    }
    let bytes = serde_json::to_vec(&normalized).ok()?.len();
    (bytes <= MAX_TAB_PAGE_UI_STATE_BYTES).then_some(normalized)
}

/// `sanitizeTabUiState`: the output view, the pane flag and each mode's page snapshot.
pub fn sanitize_tab_ui_state(value: &Value) -> Option<Value> {
    let state = value.as_object()?;
    let mut normalized = Map::new();
    if let Some(view) = state.get("activeOutputView").and_then(Value::as_str) {
        if OUTPUT_VIEWS.contains(&view) {
            normalized.insert("activeOutputView".into(), Value::String(view.to_string()));
        }
    }
    if let Some(open) = state.get("resultPaneOpen").and_then(Value::as_bool) {
        normalized.insert("resultPaneOpen".into(), Value::Bool(open));
    }
    if let Some(Value::Object(page)) = state.get("page").and_then(sanitize_tab_page_ui_state) {
        let mut modes = Map::new();
        for (mode, snapshot) in page {
            if let Some(sanitized) = sanitize_tab_page_ui_state(&snapshot) {
                modes.insert(mode, sanitized);
            }
        }
        if !modes.is_empty() {
            normalized.insert("page".into(), Value::Object(modes));
        }
    }
    (!normalized.is_empty()).then_some(Value::Object(normalized))
}

/// `restoredTabUiState` (`OTP:136-147`).
fn restored_tab_ui_state(ui: &Value) -> Option<Value> {
    let state = ui.as_object()?;
    let mut restored = Map::new();
    if let Some(view) = state.get("activeOutputView").and_then(Value::as_str) {
        if OUTPUT_VIEWS.contains(&view) {
            restored.insert("activeOutputView".into(), Value::String(view.to_string()));
        }
    }
    if let Some(open) = state.get("resultPaneOpen").and_then(Value::as_bool) {
        restored.insert("resultPaneOpen".into(), Value::Bool(open));
    }
    if let Some(page) = state.get("page") {
        let wrapped = Value::Object(Map::from_iter([("page".to_string(), page.clone())]));
        if let Some(Value::Object(mut sanitized)) = sanitize_tab_ui_state(&wrapped) {
            if let Some(page) = sanitized.remove("page") {
                restored.insert("page".into(), page);
            }
        }
    }
    (!restored.is_empty()).then_some(Value::Object(restored))
}

// ---------------------------------------------------------------------------------------------
// Serialise (`serializeOpenTabs`, `saveTabs`)
// ---------------------------------------------------------------------------------------------

/// `shouldPersistTabSql` (`OTP:100-103`): a linked saved file keeps its text only while it differs from
/// the file.
pub fn should_persist_sql(tab: &TabRecord) -> bool {
    if non_empty(&tab.saved_sql_id).is_none() {
        return true;
    }
    tab.original_sql.as_deref().is_some_and(|original| original != tab.sql)
}

/// The keys of the `resultRuns` entries Vue writes (`OTP:190-205`): `pinned` and `resultEvicted` only
/// when true.
fn serialize_runs(runs: &Value) -> Option<Value> {
    let list = runs.as_array()?;
    if list.is_empty() {
        return None;
    }
    let kept = list
        .iter()
        .filter_map(Value::as_object)
        .map(|run| {
            let mut out = Map::new();
            for key in ["id", "title", "sequence", "sql", "createdAt"] {
                if let Some(value) = run.get(key) {
                    out.insert(key.into(), value.clone());
                }
            }
            if run.get("pinned").and_then(Value::as_bool) == Some(true) {
                out.insert("pinned".into(), Value::Bool(true));
            }
            if let Some(value) = run.get("activeResultIndex") {
                out.insert("activeResultIndex".into(), value.clone());
            }
            if let Some(key) = run.get("resultCacheKey").filter(|key| !key.is_null()) {
                out.insert("resultCacheKey".into(), key.clone());
            }
            if run.get("resultEvicted").and_then(Value::as_bool) == Some(true) {
                out.insert("resultEvicted".into(), Value::Bool(true));
            }
            Value::Object(out)
        })
        .collect::<Vec<_>>();
    Some(Value::Array(kept))
}

/// One tab as `serializeOpenTabs` writes it. `live` is what the editor and the result pane report now.
pub fn saved_tab(tab: &TabRecord, live: Option<&LiveTabState>) -> SavedOpenTab {
    let is_query = tab.mode == TabMode::Query;
    let linked_file = non_empty(&tab.saved_sql_id).is_some() || tab.external_path().is_some();
    let keep_original = tab.original_sql.as_deref().is_some_and(|original| !linked_file || tab.sql != original);

    let mut extra = tab.extra.clone();
    let stored_ui = extra.remove("uiState");
    for key in ["editorViewport", "editorSelection", "autoCommit", "lastExecutedSql", "tableComment"] {
        extra.remove(key);
    }
    if tab.mode == TabMode::Data {
        extra.remove("resultEvicted");
        extra.remove("resultCacheKey");
    }
    if is_query {
        match extra.get("resultRuns").and_then(serialize_runs) {
            Some(runs) => {
                extra.insert("resultRuns".into(), runs);
            }
            None => {
                extra.remove("resultRuns");
            }
        }
        if !extra.get("resultAutoSave").is_some_and(Value::is_boolean) {
            extra.remove("resultAutoSave");
        }
    } else {
        for key in ["resultRuns", "activeResultRunId", "resultAutoSave"] {
            extra.remove(key);
        }
    }
    // The live results are the truth for a query tab (Task 7): they replace what the record kept.
    if let Some(results) = live.and_then(|live| live.results.as_ref()).filter(|_| is_query) {
        results.write_into(&mut extra);
    }
    if let Some(comment) = &tab.table_comment {
        extra.insert("tableComment".into(), Value::String(comment.clone()));
    }
    if let Some(live) = live {
        for (key, value) in &live.extra {
            if value.is_null() {
                extra.remove(key);
            } else {
                extra.insert(key.clone(), value.clone());
            }
        }
    }

    let ui_state = live.and_then(|live| live.ui_state.clone()).or(stored_ui).and_then(|ui| sanitize_tab_ui_state(&ui));

    SavedOpenTab {
        id: tab.id.clone(),
        created_at: (tab.created_at != 0).then_some(tab.created_at),
        title: tab.title.clone(),
        custom_title: tab.custom_title.then_some(true),
        connection_id: tab.connection_id.clone(),
        database: tab.database.clone(),
        catalog: tab.catalog.clone(),
        schema: tab.schema.clone(),
        sql: Some(if should_persist_sql(tab) { tab.sql.clone() } else { String::new() }),
        original_sql: keep_original.then(|| tab.original_sql.clone()).flatten(),
        saved_sql_id: non_empty(&tab.saved_sql_id).map(str::to_string),
        external_sql_path: tab.external_path().map(str::to_string),
        external_sql_file_version: tab.external.as_ref().and_then(|link| link.version.clone()),
        external_sql_ignored_file_version: tab.external.as_ref().and_then(|link| link.ignored_version.clone()),
        external_sql_file_missing: tab.external.as_ref().filter(|link| link.missing).map(|_| true),
        pinned: tab.pinned.then_some(true),
        mode: Some(tab.mode.as_str().to_string()),
        auto_commit: if is_query { live.and_then(|live| live.auto_commit) } else { None },
        editor_viewport: live.and_then(|live| live.editor_viewport).map(|viewport| {
            serde_json::json!({
                "scrollTop": json_number(viewport.scroll_top),
                "scrollLeft": json_number(viewport.scroll_left),
            })
        }),
        editor_selection: live
            .and_then(|live| live.editor_selection)
            .map(|selection| serde_json::json!({ "anchor": selection.anchor, "head": selection.head })),
        last_executed_sql: live.and_then(|live| live.last_executed_sql.clone()),
        ui_state,
        extra,
    }
}

/// `saveTabs` (`QS:714-730`): every tab in global order, the active tab and, while any tab exists, the
/// groups, the focus, the orientation and the sizes.
pub fn serialize_open_tabs(store: &TabStore, live: &dyn Fn(&str) -> Option<LiveTabState>) -> OpenTabsPayload {
    let tabs: Vec<SavedOpenTab> = store.tabs().iter().map(|tab| saved_tab(tab, live(&tab.id).as_ref())).collect();
    let with_layout = !tabs.is_empty();
    OpenTabsPayload {
        active_tab_id: store.active_tab_id().map(str::to_string),
        groups: with_layout.then(|| {
            store
                .groups()
                .iter()
                .map(|group| SavedGroup {
                    id: group.id.clone(),
                    tab_ids: group.tab_ids.clone(),
                    active_tab_id: group.active_tab_id.clone(),
                })
                .collect()
        }),
        focused_group_id: with_layout.then(|| store.focused_group_id().to_string()),
        orientation: with_layout.then(|| store.orientation().as_str().to_string()),
        sizes: with_layout.then(|| store.sizes().iter().map(|size| json_number(*size)).collect()),
        extra: Map::new(),
        tabs,
    }
}

// ---------------------------------------------------------------------------------------------
// Restore (`restoreOpenTabsArray`, `applyRestoredOpenTabs`)
// ---------------------------------------------------------------------------------------------

/// `restoredOriginalSql` (`OTP:105-114`).
fn restored_original_sql(saved: &SavedOpenTab, mode: &TabMode, sql: &str) -> Option<String> {
    if *mode != TabMode::Query {
        return None;
    }
    if non_empty(&saved.external_sql_path).is_some() {
        return Some(saved.original_sql.clone().unwrap_or_else(|| sql.to_string()));
    }
    if non_empty(&saved.saved_sql_id).is_some() {
        return saved.original_sql.clone().or_else(|| (!sql.is_empty()).then(String::new));
    }
    Some(saved.original_sql.clone().unwrap_or_default())
}

/// `restoredEditorSelection` (`OTP:116-123`): finite numbers, truncated, clamped to the text length.
fn restored_selection(saved: &SavedOpenTab, doc_length: usize) -> Option<Selection> {
    let selection = saved.editor_selection.as_ref()?.as_object()?;
    let finite = |key: &str| selection.get(key).and_then(Value::as_f64).filter(|value| value.is_finite());
    let (anchor, head) = (finite("anchor")?, finite("head")?);
    let clamp = |value: f64| (value.trunc().max(0.0) as usize).min(doc_length);
    Some(Selection { anchor: clamp(anchor), head: clamp(head) })
}

/// `restoredEditorViewport` (`OTP:125-132`).
fn restored_viewport(saved: &SavedOpenTab) -> Option<Viewport> {
    let viewport = saved.editor_viewport.as_ref()?.as_object()?;
    let finite = |key: &str| viewport.get(key).and_then(Value::as_f64).filter(|value| value.is_finite());
    Some(Viewport { scroll_top: finite("scrollTop")?.max(0.0), scroll_left: finite("scrollLeft")?.max(0.0) })
}

/// The record and the live state of one saved tab, with the runtime flags reset.
fn record_from_saved(saved: SavedOpenTab, now: i64) -> (TabRecord, LiveTabState) {
    let mode = TabMode::from_vue(saved.mode.as_deref().unwrap_or("query"));
    let sql = saved.sql.clone().unwrap_or_default();
    let mut record = TabRecord::blank(
        saved.id.clone(),
        saved.created_at.unwrap_or(now),
        &saved.connection_id,
        &saved.database,
        mode.clone(),
    );
    record.title = saved.title.clone();
    record.custom_title = saved.custom_title == Some(true);
    record.catalog = saved.catalog.clone();
    record.schema = saved.schema.clone();
    record.pinned = saved.pinned == Some(true);
    record.original_sql = restored_original_sql(&saved, &mode, &sql);
    record.saved_sql_id = saved.saved_sql_id.clone();
    if let Some(path) = non_empty(&saved.external_sql_path) {
        record.external = Some(ExternalLink {
            path: path.to_string(),
            version: saved.external_sql_file_version.clone(),
            ignored_version: saved.external_sql_ignored_file_version.clone(),
            missing: saved.external_sql_file_missing == Some(true),
        });
    }

    let mut extra = saved.extra.clone();
    if let Some(Value::String(comment)) = extra.remove("tableComment") {
        record.table_comment = Some(comment);
    }
    if mode == TabMode::Data {
        // The snapshot is dropped and the data reloads (`QS:2177-2182`).
        extra.remove("resultEvicted");
        extra.remove("resultCacheKey");
    }
    if mode == TabMode::Query {
        // The runs keep their metadata; the rows come back from the cache (Task 7).
        let runs: Vec<Value> = extra
            .get("resultRuns")
            .and_then(Value::as_array)
            .map(|runs| {
                runs.iter()
                    .map(|run| {
                        let mut run = run.clone();
                        if let Some(object) = run.as_object_mut() {
                            object.remove("result");
                            object.remove("results");
                        }
                        run
                    })
                    .collect()
            })
            .unwrap_or_default();
        let wanted = extra.get("activeResultRunId").and_then(Value::as_str).map(str::to_string);
        let run_id = |run: &Value| run.get("id").and_then(Value::as_str).map(str::to_string);
        let active = match &wanted {
            Some(wanted) if runs.iter().any(|run| run_id(run).as_deref() == Some(wanted)) => Some(wanted.clone()),
            _ => runs.first().and_then(run_id),
        };
        if extra.contains_key("resultRuns") {
            extra.insert("resultRuns".into(), Value::Array(runs));
        }
        match active {
            Some(active) => extra.insert("activeResultRunId".into(), Value::String(active)),
            None => extra.remove("activeResultRunId"),
        };
        if !extra.get("resultAutoSave").is_some_and(Value::is_boolean) {
            extra.remove("resultAutoSave");
        }
    } else {
        for key in ["resultRuns", "activeResultRunId", "resultAutoSave"] {
            extra.remove(key);
        }
    }
    if let Some(name) = extra.get("tableMeta").and_then(|meta| meta.get("tableName")).and_then(Value::as_str) {
        record.table_name = Some(name.to_string());
    }

    let ui_state = saved.ui_state.as_ref().and_then(restored_tab_ui_state);
    if let Some(ui) = &ui_state {
        extra.insert("uiState".into(), ui.clone());
    }
    // A query tab's runs and evicted result, typed for its result pane (Task 7).
    let results = (mode == TabMode::Query).then(|| PersistedResults::from_extra(&extra));
    record.extra = extra;

    let live = LiveTabState {
        editor_viewport: restored_viewport(&saved),
        editor_selection: restored_selection(&saved, sql.encode_utf16().count()),
        ui_state,
        auto_commit: saved.auto_commit,
        last_executed_sql: saved.last_executed_sql.clone(),
        extra: Map::new(),
        results,
    };
    record.sql = sql;
    (record, live)
}

/// `isSavedOpenTab` (`OTP:219-223`) on top of the typed fields: a string `sql` or `savedSqlId`.
fn is_saved_open_tab(saved: &SavedOpenTab) -> bool {
    saved.sql.is_some() || saved.saved_sql_id.is_some()
}

/// `applyRestoredOpenTabs`' repair (`QS:2166-2218`): a payload with no `groups` key puts every tab in
/// `main` with the active tab; otherwise the saved groups, focus, orientation and sizes are taken as
/// they are; then `normalize` repairs them and derives the global active tab from the focused group.
fn restored_store(payload: &Value, records: Vec<TabRecord>, active: Option<String>) -> TabStore {
    let mut store = TabStore::new();
    store.tabs = records;
    let has_active = active.as_ref().is_some_and(|id| store.tabs.iter().any(|tab| tab.id == *id));
    let groups = payload.get("groups");
    if !groups.is_some_and(Value::is_array) && has_active {
        store.groups = vec![GroupState {
            id: "main".into(),
            tab_ids: store.tabs.iter().map(|tab| tab.id.clone()).collect(),
            active_tab_id: active.clone(),
        }];
        store.focused_group_id = "main".into();
    } else if payload.as_object().is_some_and(|object| object.contains_key("groups")) {
        if let Some(list) = groups.and_then(Value::as_array) {
            store.groups = list
                .iter()
                .filter_map(Value::as_object)
                .filter_map(|group| {
                    let id = group.get("id")?.as_str()?.to_string();
                    let tab_ids = group
                        .get("tabIds")
                        .and_then(Value::as_array)
                        .map(|ids| ids.iter().map(js_string).collect())
                        .unwrap_or_default();
                    let active_tab_id = group.get("activeTabId").and_then(Value::as_str).map(str::to_string);
                    Some(GroupState { id, tab_ids, active_tab_id })
                })
                .collect();
        }
        if let Some(focused) = payload.get("focusedGroupId").and_then(Value::as_str) {
            store.focused_group_id = focused.to_string();
        }
        if let Some(orientation) = payload.get("orientation").and_then(Value::as_str).and_then(Orientation::from_vue) {
            store.orientation = orientation;
        }
        if let Some(sizes) = payload.get("sizes").and_then(Value::as_array) {
            store.sizes = sizes.iter().map(js_number).collect();
        }
    }
    // Start from no global active tab so a stale payload value cannot outrank the focused group.
    store.active_tab_id = None;
    store.normalize();
    store.history = store.active_tab_id.clone().into_iter().collect();
    store
}

/// `String(value)` for a group's tab ids.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `restoreOpenTabsPayload` + the group repair, on a payload read from `app_state.open_tabs` or built
/// from the legacy rows. `None` when `tabs` is not an array (Vue then tries the legacy rows).
pub fn restore_with(payload: &Value, options: &RestoreOptions) -> Option<RestoredTabs> {
    let list = payload.get("tabs")?.as_array()?;
    if options.mode == OpenTabsRestoreMode::None {
        return Some(RestoredTabs { store: TabStore::new(), per_tab: HashMap::new() });
    }
    let now = now_ms();
    let mut records = Vec::new();
    let mut per_tab = HashMap::new();
    for entry in list {
        let Ok(saved) = serde_json::from_value::<SavedOpenTab>(entry.clone()) else { continue };
        if !is_saved_open_tab(&saved) {
            continue;
        }
        let mode = saved.mode.as_deref().unwrap_or("query");
        if options.query_only && mode != "query" {
            continue;
        }
        if options.mode == OpenTabsRestoreMode::Pinned && saved.pinned != Some(true) {
            continue;
        }
        if mode != "query"
            && options.valid_connection_ids.as_ref().is_some_and(|valid| !valid.contains(&saved.connection_id))
        {
            continue;
        }
        let (record, live) = record_from_saved(saved, now);
        per_tab.insert(record.id.clone(), live);
        records.push(record);
    }
    let active = payload.get("activeTabId").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_string);
    let active = match active {
        Some(id) if records.iter().any(|tab| tab.id == id) => Some(id),
        _ => records.first().map(|tab| tab.id.clone()),
    };
    // Ids kept by a later duplicate lose the earlier tab's state; the store repairs the groups.
    let store = restored_store(payload, records, active);
    Some(RestoredTabs { store, per_tab })
}

/// [`restore_with`] with the brief's arguments.
pub fn restore_open_tabs(
    raw: Value,
    mode: OpenTabsRestoreMode,
    valid_connection_ids: &HashSet<String>,
) -> Option<RestoredTabs> {
    restore_with(
        &raw,
        &RestoreOptions { mode, valid_connection_ids: Some(valid_connection_ids.clone()), query_only: false },
    )
}

/// `restoreOpenTabsState` (`OTP:287-295`): the legacy localStorage form, a JSON array of tabs and the
/// active id as plain text. Bad JSON is no tabs.
pub fn restore_legacy(raw_tabs: Option<&str>, raw_active: Option<&str>, options: &RestoreOptions) -> RestoredTabs {
    let empty = || RestoredTabs { store: TabStore::new(), per_tab: HashMap::new() };
    let Some(raw_tabs) = raw_tabs.filter(|raw| !raw.is_empty()) else { return empty() };
    let Ok(tabs) = serde_json::from_str::<Value>(raw_tabs) else { return empty() };
    let mut payload = Map::new();
    payload.insert("tabs".into(), tabs);
    if let Some(active) = raw_active {
        payload.insert("activeTabId".into(), Value::String(active.to_string()));
    }
    restore_with(&Value::Object(payload), options).unwrap_or_else(empty)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn raw(extra: Value) -> Value {
        let mut base = json!({ "id": "r", "title": "T", "connectionId": "c-pg", "database": "app", "sql": "select 1" });
        if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
        base
    }

    fn valid(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn restore(payload: Value) -> RestoredTabs {
        restore_with(&payload, &RestoreOptions::default()).expect("a payload with tabs")
    }

    fn ids(restored: &RestoredTabs) -> Vec<String> {
        restored.store.tabs().iter().map(|tab| tab.id.clone()).collect()
    }

    #[test]
    fn round_trip_keeps_every_field_and_unknown_keys() {
        let payload = json!({
            "tabs": [
                raw(json!({
                    "id": "a", "createdAt": 1700000000000i64, "title": "Pinned", "customTitle": true, "catalog": "", "schema": "public",
                    "pinned": true, "mode": "query", "autoCommit": false, "lastExecutedSql": "select 2",
                    "originalSql": "select 0", "whereInput": "x > 1", "orderByInput": "x", "resultPageLimit": 100,
                    "futureField": { "nested": [1, 2, { "k": "v" }] }, "mqTenant": "t1",
                    "resultEvicted": true, "resultCacheKey": "tab:a:result",
                    "resultRuns": [{ "id": "r1", "title": "Run 1", "sequence": 1, "sql": "select 1", "createdAt": 1, "pinned": true, "activeResultIndex": 0, "resultCacheKey": "k1", "resultEvicted": true }],
                    "activeResultRunId": "r1", "resultAutoSave": true,
                    "uiState": { "activeOutputView": "summary", "resultPaneOpen": false, "page": { "query": { "scrollTop": 5 } } },
                    "editorSelection": { "anchor": 3, "head": 1 }, "editorViewport": { "scrollTop": 10, "scrollLeft": 2 },
                })),
                raw(json!({
                    "id": "b", "mode": "data", "title": "users", "sql": "",
                    "tableMeta": { "tableName": "users", "schema": "public", "columns": [{ "name": "id" }] },
                    "tableComment": "people", "structureTableName": "users", "objectBrowser": { "schema": "public" },
                    "objectSource": { "objectType": "VIEW" }, "mongoEditTarget": { "collection": "c" }, "sourceView": true,
                })),
                raw(json!({ "id": "c", "mode": "structure", "title": "users", "structureDraft": { "columns": [{ "name": "id" }], "dirty": true } })),
            ],
            "activeTabId": "b",
            "groups": [
                { "id": "main", "tabIds": ["a", "c"], "activeTabId": "a" },
                { "id": "g2", "tabIds": ["b"], "activeTabId": "b" },
            ],
            "focusedGroupId": "g2",
            "orientation": "horizontal",
            "sizes": [40, 60],
        });
        let restored = restore(payload.clone());
        let live = |id: &str| restored.per_tab.get(id).cloned();
        let written = serialize_open_tabs(&restored.store, &live).to_value();

        // Every saved field comes back; the data tab keeps the keys GPUI does not model.
        let tabs = written["tabs"].as_array().expect("tabs");
        for (got, want) in tabs.iter().zip(payload["tabs"].as_array().expect("tabs")) {
            let mut want = want.clone();
            // `pinned` is only written when true; the saved tab's `sql` stays as given.
            if let Some(object) = want.as_object_mut() {
                object.retain(|_, value| *value != Value::Bool(false));
            }
            let (got, want) = (got.as_object().expect("tab"), want.as_object().expect("tab"));
            for (key, value) in want {
                assert_eq!(got.get(key), Some(value), "key {key} of tab {}", want["id"]);
            }
        }
        assert_eq!(written["activeTabId"], json!("b"));
        assert_eq!(written["groups"], payload["groups"]);
        assert_eq!(written["focusedGroupId"], payload["focusedGroupId"]);
        assert_eq!(written["orientation"], payload["orientation"]);
        assert_eq!(written["sizes"], payload["sizes"]);
    }

    #[test]
    fn restore_modes_all_pinned_none() {
        let payload = json!({ "tabs": [raw(json!({ "id": "a", "pinned": true })), raw(json!({ "id": "b" }))], "activeTabId": "b" });
        let all = restore_open_tabs(payload.clone(), OpenTabsRestoreMode::All, &valid(&["c-pg"])).expect("tabs");
        assert_eq!(ids(&all), ["a", "b"]);
        let pinned = restore_open_tabs(payload.clone(), OpenTabsRestoreMode::Pinned, &valid(&["c-pg"])).expect("tabs");
        assert_eq!(ids(&pinned), ["a"]);
        assert_eq!(pinned.store.active_tab_id(), Some("a"), "the saved active tab is gone: the first one is active");
        let none = restore_open_tabs(payload, OpenTabsRestoreMode::None, &valid(&["c-pg"])).expect("tabs");
        assert!(ids(&none).is_empty(), "none clears the payload");
        assert_eq!(OpenTabsRestoreMode::from_setting("pinned"), OpenTabsRestoreMode::Pinned);
        assert_eq!(OpenTabsRestoreMode::from_setting("none"), OpenTabsRestoreMode::None);
        assert_eq!(OpenTabsRestoreMode::from_setting("anything"), OpenTabsRestoreMode::All);
    }

    #[test]
    fn drops_non_query_tabs_of_missing_connections_keeps_query_tabs() {
        let payload = json!({
            "tabs": [
                raw(json!({ "id": "q", "connectionId": "gone" })),
                raw(json!({ "id": "d", "mode": "data", "connectionId": "gone" })),
                raw(json!({ "id": "s", "mode": "structure", "connectionId": "c-pg" })),
            ],
        });
        let restored = restore_open_tabs(payload, OpenTabsRestoreMode::All, &valid(&["c-pg"])).expect("tabs");
        assert_eq!(ids(&restored), ["q", "s"]);
    }

    #[test]
    fn legacy_payload_without_groups_gives_main() {
        let payload = json!({ "tabs": [raw(json!({ "id": "a" })), raw(json!({ "id": "b" }))], "activeTabId": "b" });
        let restored = restore(payload);
        assert_eq!(restored.store.groups().len(), 1);
        assert_eq!(restored.store.groups()[0].id, "main");
        assert_eq!(restored.store.groups()[0].tab_ids, ["a", "b"]);
        assert_eq!(restored.store.active_tab_id(), Some("b"));
        assert_eq!(restored.store.recent_tab_ids(), ["b"]);
    }

    #[test]
    fn normalize_repairs_after_restore() {
        // A group naming a tab twice and a missing one, a tab no group owns, bad sizes and an unknown focus.
        let payload = json!({
            "tabs": [raw(json!({ "id": "a" })), raw(json!({ "id": "b" })), raw(json!({ "id": "c" }))],
            "activeTabId": "c",
            "groups": [
                { "id": "main", "tabIds": ["a", "ghost", "b"], "activeTabId": "ghost" },
                { "id": "g2", "tabIds": ["b"], "activeTabId": "b" },
            ],
            "focusedGroupId": "nowhere",
            "orientation": "diagonal",
            "sizes": [1, "x"],
        });
        let restored = restore(payload);
        let store = &restored.store;
        assert_eq!(store.groups().iter().map(|group| group.id.as_str()).collect::<Vec<_>>(), ["main"]);
        assert_eq!(store.groups()[0].tab_ids, ["a", "b", "c"], "g2 lost b to main and was dropped; c is adopted");
        assert_eq!(store.groups()[0].active_tab_id.as_deref(), Some("a"));
        assert_eq!(store.focused_group_id(), "main");
        assert_eq!(store.orientation(), Orientation::Vertical, "an unknown orientation keeps the default");
        assert_eq!(store.sizes(), [100.0]);
        assert_eq!(store.active_tab_id(), Some("a"), "the focused group decides, not the stale activeTabId");
    }

    #[test]
    fn active_falls_back_to_first() {
        for active in [json!("zz"), json!(""), json!(7), Value::Null] {
            let restored = restore(
                json!({ "tabs": [raw(json!({ "id": "a" })), raw(json!({ "id": "b" }))], "activeTabId": active }),
            );
            assert_eq!(restored.store.active_tab_id(), Some("a"), "{active}");
        }
    }

    #[test]
    fn tabs_that_are_not_an_array_leave_the_legacy_rows_to_the_caller() {
        assert!(restore_with(&json!({ "tabs": { "a": 1 } }), &RestoreOptions::default()).is_none());
        assert!(restore_with(&Value::Null, &RestoreOptions::default()).is_none());
        assert!(restore_with(&json!({ "tabs": [] }), &RestoreOptions::default()).is_some());
    }

    #[test]
    fn invalid_entries_are_skipped_not_fatal() {
        let restored = restore(json!({
            "tabs": [
                1, null, "x", { "id": "a" },
                raw(json!({ "id": "ok" })),
                raw(json!({ "id": "saved-no-sql", "sql": null, "savedSqlId": "s9" })),
                raw(json!({ "id": "bad-db", "database": 3 })),
                raw(json!({ "id": "bad-selection", "editorSelection": { "anchor": "1", "head": 2 }, "pinned": "yes" })),
            ],
        }));
        assert_eq!(ids(&restored), ["ok", "saved-no-sql", "bad-selection"]);
        assert!(restored.per_tab["bad-selection"].editor_selection.is_none());
        assert!(!restored.store.tab("bad-selection").expect("tab").pinned);
    }

    #[test]
    fn editor_selection_and_viewport_restore_clamped() {
        let restored = restore(json!({ "tabs": [
            raw(json!({ "id": "a", "sql": "abc", "editorSelection": { "anchor": 10, "head": -4.7 } })),
            raw(json!({ "id": "b", "editorViewport": { "scrollTop": -5, "scrollLeft": 3.5 } })),
            raw(json!({ "id": "c", "editorViewport": { "scrollTop": null, "scrollLeft": 1 } })),
            raw(json!({ "id": "d", "sql": "😀x", "editorSelection": { "anchor": 3, "head": 99 } })),
        ] }));
        assert_eq!(restored.per_tab["a"].editor_selection, Some(Selection { anchor: 3, head: 0 }));
        assert_eq!(restored.per_tab["b"].editor_viewport, Some(Viewport { scroll_top: 0.0, scroll_left: 3.5 }));
        assert_eq!(restored.per_tab["c"].editor_viewport, None);
        // The text is three UTF-16 units long.
        assert_eq!(restored.per_tab["d"].editor_selection, Some(Selection { anchor: 3, head: 3 }));
    }

    #[test]
    fn original_sql_rules() {
        let restored = restore(json!({ "tabs": [
            raw(json!({ "id": "ext", "externalSqlPath": "/a.sql" })),
            raw(json!({ "id": "ext-orig", "externalSqlPath": "/a.sql", "originalSql": "o" })),
            raw(json!({ "id": "saved-empty", "savedSqlId": "s", "sql": "" })),
            raw(json!({ "id": "saved-sql", "savedSqlId": "s", "sql": "q" })),
            raw(json!({ "id": "plain-orig", "originalSql": "select 1" })),
            raw(json!({ "id": "plain" })),
            raw(json!({ "id": "data", "mode": "data", "originalSql": "z" })),
        ] }));
        let original = |id: &str| restored.store.tab(id).expect("tab").original_sql.clone();
        assert_eq!(original("ext").as_deref(), Some("select 1"));
        assert_eq!(original("ext-orig").as_deref(), Some("o"));
        assert_eq!(original("saved-empty"), None);
        assert_eq!(original("saved-sql").as_deref(), Some(""));
        assert_eq!(original("plain-orig").as_deref(), Some("select 1"));
        assert_eq!(original("plain").as_deref(), Some(""));
        assert_eq!(original("data"), None);
    }

    #[test]
    fn saved_sql_text_rule() {
        let mut tab = TabRecord::blank("a".into(), 1, "c", "d", TabMode::Query);
        tab.sql = "select 1".into();
        assert!(should_persist_sql(&tab), "a scratch tab keeps its text");
        tab.saved_sql_id = Some("s1".into());
        tab.original_sql = Some("select 1".into());
        assert!(!should_persist_sql(&tab), "a clean saved tab keeps nothing: the library has the text");
        tab.sql = "select 2".into();
        assert!(should_persist_sql(&tab), "a dirty saved tab keeps its draft");
        let saved = saved_tab(&tab, None);
        assert_eq!(saved.sql.as_deref(), Some("select 2"));
        assert_eq!(saved.original_sql.as_deref(), Some("select 1"));
        tab.sql = "select 1".into();
        let clean = saved_tab(&tab, None);
        assert_eq!(clean.sql.as_deref(), Some(""));
        assert_eq!(clean.original_sql, None, "a clean file-backed tab omits its baseline");
    }

    #[test]
    fn restore_resets_runtime_state_and_data_snapshots() {
        let restored = restore(json!({ "tabs": [
            raw(json!({ "id": "q", "resultEvicted": true, "resultCacheKey": "k", "resultRuns": [{ "id": "r1", "title": "Run 1", "sequence": 1, "sql": "s", "createdAt": 1, "result": { "rows": [] } }], "activeResultRunId": "gone", "resultAutoSave": "yes" })),
            raw(json!({ "id": "d", "mode": "data", "resultEvicted": true, "resultCacheKey": "k", "resultRuns": [{ "id": "r1" }], "resultAutoSave": true })),
        ] }));
        let query = restored.store.tab("q").expect("q");
        assert_eq!(query.extra.get("resultCacheKey"), Some(&json!("k")));
        assert_eq!(
            query.extra.get("activeResultRunId"),
            Some(&json!("r1")),
            "a missing active run falls back to the first"
        );
        assert!(query.extra["resultRuns"][0].get("result").is_none());
        assert!(!query.extra.contains_key("resultAutoSave"));
        assert_eq!(query.activity, Default::default());
        let data = restored.store.tab("d").expect("d");
        for key in ["resultEvicted", "resultCacheKey", "resultRuns", "resultAutoSave"] {
            assert!(!data.extra.contains_key(key), "{key}");
        }
    }

    #[test]
    fn legacy_rows_restore_like_the_payload() {
        let tabs = json!([raw(json!({ "id": "a" })), raw(json!({ "id": "b" }))]).to_string();
        let restored = restore_legacy(Some(&tabs), Some("b"), &RestoreOptions::default());
        assert_eq!(ids(&restored), ["a", "b"]);
        assert_eq!(restored.store.active_tab_id(), Some("b"));
        assert!(ids(&restore_legacy(Some("{oops"), Some("a"), &RestoreOptions::default())).is_empty());
        assert!(ids(&restore_legacy(None, None, &RestoreOptions::default())).is_empty());
    }

    #[test]
    fn no_groups_and_no_tabs_are_written_for_an_empty_store() {
        let payload = serialize_open_tabs(&TabStore::new(), &|_| None);
        let value = payload.to_value();
        assert_eq!(value["tabs"], json!([]));
        assert_eq!(value["activeTabId"], Value::Null);
        for key in ["groups", "focusedGroupId", "orientation", "sizes"] {
            assert!(value.get(key).is_none(), "{key}");
        }
    }

    #[test]
    fn ui_state_clamp_limits() {
        assert_eq!(sanitize_tab_ui_state(&json!({ "activeOutputView": "grid", "resultPaneOpen": 1 })), None);
        assert_eq!(
            sanitize_tab_ui_state(&json!({ "activeOutputView": "messages", "resultPaneOpen": false })),
            Some(json!({ "activeOutputView": "messages", "resultPaneOpen": false }))
        );
        let deep = |n: usize| (0..n).fold(json!(1), |inner, _| json!({ "d": inner }));
        assert!(sanitize_tab_page_ui_state(&json!({ "grid": deep(8) })).is_some(), "depth 10 is kept");
        assert!(sanitize_tab_page_ui_state(&json!({ "grid": deep(10) })).is_none(), "depth 11 is dropped");
        assert!(sanitize_tab_page_ui_state(&json!({ "a": vec![0; 512] })).is_some());
        assert!(sanitize_tab_page_ui_state(&json!({ "a": vec![0; 513] })).is_none());
        let keys = |n: usize| Value::Object((0..n).map(|i| (format!("k{i}"), json!(i))).collect());
        assert!(sanitize_tab_page_ui_state(&keys(128)).is_some());
        assert!(sanitize_tab_page_ui_state(&keys(129)).is_none());
        assert!(sanitize_tab_page_ui_state(&json!({ "prototype": 1, "ok": 2 })) == Some(json!({ "ok": 2 })));
        assert!(sanitize_tab_page_ui_state(&json!({ "s": "x".repeat(65_400) })).is_some());
        assert!(sanitize_tab_page_ui_state(&json!({ "s": "x".repeat(65_536) })).is_none());
        assert!(
            sanitize_tab_page_ui_state(&json!({ "s": "é".repeat(33_000) })).is_none(),
            "multi-byte text counts bytes"
        );
        assert!(sanitize_tab_page_ui_state(&json!([1])).is_none());
        assert!(sanitize_tab_page_ui_state(&json!({})).is_none());
    }

    #[test]
    fn utf16_offsets_round_trip_through_bytes() {
        let text = "a😀é";
        assert_eq!(byte_to_utf16(text, 0), 0);
        assert_eq!(byte_to_utf16(text, 1), 1);
        assert_eq!(byte_to_utf16(text, 5), 3);
        assert_eq!(byte_to_utf16(text, 3), 1, "inside a character rounds down");
        assert_eq!(utf16_to_byte(text, 3), 5);
        assert_eq!(utf16_to_byte(text, 2), 1, "inside a surrogate pair rounds down");
        assert_eq!(utf16_to_byte(text, 99), text.len());
    }

    #[test]
    fn debug_never_prints_sql() {
        let saved = saved_tab(
            &{
                let mut tab = TabRecord::blank("a".into(), 0, "c", "d", TabMode::Query);
                tab.sql = "select secret_column from t".into();
                tab
            },
            None,
        );
        assert!(!format!("{saved:?}").contains("secret_column"));
        let payload = serialize_open_tabs(&TabStore::new(), &|_| None);
        assert!(!format!("{payload:?}").contains("secret"));
    }
}
