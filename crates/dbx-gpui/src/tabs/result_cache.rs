//! The result runtime cache, pure part (P2.7 Task 7, P2.4 Ruling R3): which results leave memory, which
//! cache rows are pruned, the cache keys, and the snapshot written to `tab_runtime_cache`.
//!
//! Mirrors:
//! - `lib/tabs/queryResultSize.ts`: `estimateQueryResultBytes` / `estimateQueryResultsBytes` (`:24-33`) and
//!   `selectInactiveResultEvictions` (`:40-52`);
//! - `lib/tabs/tabResultCache.ts`: the limits (`:11-13`), `selectResultCachePruneKeys` (`:295-325`),
//!   `tabResultCacheKey` (`:792`), and `TabResultSnapshot` (`:19-60`) limited to what P2.4–P2.6 hold;
//! - `stores/queryStore.ts`: `MAX_CACHED_RESULTS` / `MAX_CACHED_RESULT_BYTES` (`QS:1259-1260`) and
//!   `resultRunCacheKey` (`QS:204-206`).
//!
//! Plan Ruling R2: Tauri writes msgpack-columnar envelopes (`DBX_TAB_RESULT_CACHE` v2); GPUI writes its own
//! envelope, `DBX_GPUI_TAB_RESULT_CACHE` v1 with codec `json`, holding a `serde_json` snapshot (no new
//! crate). A Tauri row does not decode here and is treated as a missing snapshot.
//!
//! The rows are written from and read into [`CompactRows`] directly, one cell at a time: a result is never
//! expanded to `Vec<Vec<Value>>` to be cached. Numbers keep their exact decimal text (serde_json's
//! `arbitrary_precision`, which dbx-core enables), so an integer beyond 2^53 comes back as it was shown (Q2);
//! NULL and the empty string stay distinct; binary, large and temporal cells are the text the grid showed.
//!
//! The snapshot holds result data and ids only: the statement text, the target's connection id, database,
//! schema and catalog. Never a connection config or a secret.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::model::TabId;
use crate::grid::{CellRef, CompactResult};
use crate::query::executor::QueryTarget;
use crate::query::results::{Displayed, ResultRun, ResultSet, SetPage};

/// `MAX_CACHED_RESULTS` (`QS:1259`): inactive tabs whose results stay in memory.
pub const MAX_CACHED_RESULTS: usize = 5;
/// `MAX_CACHED_RESULT_BYTES` (`QS:1260`).
pub const MAX_CACHED_RESULT_BYTES: u64 = 128 * 1024 * 1024;
/// `DEFAULT_PERSISTENT_CACHE_BYTES` (`tabResultCache.ts:11`).
pub const PERSISTENT_CACHE_BYTES: i64 = 512 * 1024 * 1024;
/// `DEFAULT_ORPHAN_GRACE_MS` (`tabResultCache.ts:12`): 24 h.
pub const ORPHAN_GRACE_MS: i64 = 86_400_000;
/// `DEFAULT_MAX_AGE_MS` (`tabResultCache.ts:13`): 30 days.
pub const MAX_AGE_MS: i64 = 2_592_000_000;

/// The envelope (Ruling R2).
pub const PAYLOAD_MAGIC: &str = "DBX_GPUI_TAB_RESULT_CACHE";
pub const PAYLOAD_VERSION: u32 = 1;
pub const PAYLOAD_CODEC: &str = "json";

/// Whether results go to the runtime cache. `Disabled` only under the memory scenario runner (Ruling
/// R11), whose five runs must stay in memory to keep the measured workload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResultCachePolicy {
    #[default]
    Enabled,
    Disabled,
}

/// `resultCacheState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultCacheState {
    Memory,
    Disk,
    Missing,
}

/// `tabResultCacheKey` (`tabResultCache.ts:792`).
pub fn cache_key(tab_id: &str) -> String {
    format!("tab:{tab_id}:result")
}

/// `resultRunCacheKey` (`QS:204-206`).
pub fn run_cache_key(tab_id: &str, run_id: &str) -> String {
    format!("tab:{tab_id}:run:{run_id}")
}

// ---------------------------------------------------------------------------------------------
// Size estimate (`queryResultSize.ts`)
// ---------------------------------------------------------------------------------------------

const ARRAY_OVERHEAD_BYTES: u64 = 24;
const OBJECT_OVERHEAD_BYTES: u64 = 32;
const VALUE_SLOT_BYTES: u64 = 8;
const NUMBER_BYTES: u64 = 16;
const BOOL_BYTES: u64 = 8;

/// JS `string.length`: UTF-16 code units.
fn js_len(text: &str) -> u64 {
    text.encode_utf16().count() as u64
}

fn string_bytes(text: &str) -> u64 {
    VALUE_SLOT_BYTES + js_len(text) * 2
}

fn key_bytes(key: &str) -> u64 {
    js_len(key) * 2
}

/// `estimateValueBytes` over a plain JSON value (no shared references: a JSON tree has none).
pub fn estimate_value_bytes(value: &Value) -> u64 {
    match value {
        Value::Null => VALUE_SLOT_BYTES,
        Value::String(text) => string_bytes(text),
        Value::Number(_) => NUMBER_BYTES,
        Value::Bool(_) => BOOL_BYTES,
        Value::Array(items) => ARRAY_OVERHEAD_BYTES + items.iter().map(estimate_value_bytes).sum::<u64>(),
        Value::Object(entries) => {
            OBJECT_OVERHEAD_BYTES
                + entries.iter().map(|(key, entry)| key_bytes(key) + estimate_value_bytes(entry)).sum::<u64>()
        }
    }
}

/// `estimateQueryResultBytes(result)` for a result as JSON (the fixture's shape): 0 without one.
pub fn estimate_query_result_bytes(result: Option<&Value>) -> u64 {
    result.map_or(0, estimate_value_bytes)
}

/// `estimateQueryResultsBytes(result, results)`: a non-empty list wins over the single result.
pub fn estimate_query_results_bytes(result: Option<&Value>, results: Option<&[Value]>) -> u64 {
    match results.filter(|list| !list.is_empty()) {
        Some(list) => list.iter().fold(ARRAY_OVERHEAD_BYTES, |total, item| total + estimate_value_bytes(item)),
        None => estimate_query_result_bytes(result),
    }
}

/// `2^53 - 1`: dbx-core sends a larger integer to the WebView as text (`JsSafeCell`).
const MAX_SAFE_INTEGER: i128 = 9_007_199_254_740_991;

/// One compact cell as Vue would count it.
fn cell_bytes(cell: CellRef<'_>) -> u64 {
    match cell {
        CellRef::Null => VALUE_SLOT_BYTES,
        CellRef::Bool(_) => BOOL_BYTES,
        CellRef::Str(text) => string_bytes(text),
        CellRef::Number(text) => match text.parse::<i128>() {
            Ok(integer) if integer.unsigned_abs() > MAX_SAFE_INTEGER as u128 => string_bytes(text),
            Err(_) if !text.contains(['.', 'e', 'E']) => string_bytes(text),
            _ => NUMBER_BYTES,
        },
        CellRef::Json(text) => serde_json::from_str::<Value>(text)
            .map_or_else(|_| string_bytes(text), |value| estimate_value_bytes(&value)),
    }
}

fn strings_bytes(items: &[String]) -> u64 {
    ARRAY_OVERHEAD_BYTES + items.iter().map(|item| string_bytes(item)).sum::<u64>()
}

fn json_bytes<T: Serialize>(value: &T) -> u64 {
    serde_json::to_value(value).map_or(VALUE_SLOT_BYTES, |value| estimate_value_bytes(&value))
}

/// `estimateQueryResultBytes` of one result: the object dbx-core sends the WebView (its `Serialize`: the
/// nine fixed keys plus the optional ones), counted by Vue's rules, read from the compact rows. It walks
/// every cell, so the workspace runs it off the foreground thread.
pub fn estimate_result_bytes(r: &CompactResult) -> u64 {
    let mut total = OBJECT_OVERHEAD_BYTES;
    let mut field = |key: &str, bytes: u64| total += key_bytes(key) + bytes;
    field("columns", strings_bytes(&r.columns));
    field("column_types", strings_bytes(&r.column_types));
    field("column_sortables", ARRAY_OVERHEAD_BYTES + r.column_sortables.len() as u64 * BOOL_BYTES);
    if !r.spatial_columns.is_empty() {
        field("spatial_columns", json_bytes(&r.spatial_columns));
    }
    if !r.spatial_values.is_empty() {
        field("spatial_values", json_bytes(&r.spatial_values));
    }
    let rows = r
        .rows
        .iter_rows()
        .map(|row| ARRAY_OVERHEAD_BYTES + row.map(cell_bytes).sum::<u64>())
        .fold(ARRAY_OVERHEAD_BYTES, |total, row| total + row);
    field("rows", rows);
    field("affected_rows", NUMBER_BYTES);
    field("execution_time_ms", NUMBER_BYTES);
    field("truncated", BOOL_BYTES);
    field("session_id", r.session_id.as_deref().map_or(VALUE_SLOT_BYTES, string_bytes));
    field("has_more", BOOL_BYTES);
    if let Some(body) = &r.elasticsearch_raw_body {
        field("elasticsearch_raw_body", string_bytes(body));
    }
    if !r.messages.is_empty() {
        field("messages", json_bytes(&r.messages));
    }
    total
}

/// `estimateQueryResultsBytes(tab.result, tab.results)` over the sets of a displayed result: one set is the
/// plain result, several are `tab.results`.
pub fn estimate_sets_bytes(results: &[Arc<CompactResult>]) -> u64 {
    match results {
        [] => 0,
        [single] => estimate_result_bytes(single),
        many => many.iter().fold(ARRAY_OVERHEAD_BYTES, |total, result| total + estimate_result_bytes(result)),
    }
}

// ---------------------------------------------------------------------------------------------
// Eviction (`selectInactiveResultEvictions`)
// ---------------------------------------------------------------------------------------------

/// `InactiveResultResidency`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Residency {
    pub id: TabId,
    pub estimated_bytes: u64,
    pub accessed_at: i64,
}

/// `selectInactiveResultEvictions`: least recently accessed first (stable), until at most `max_count`
/// remain and their bytes fit `max_bytes`.
pub fn select_inactive_result_evictions(entries: &[Residency], max_bytes: u64, max_count: usize) -> Vec<TabId> {
    let mut ordered: Vec<&Residency> = entries.iter().collect();
    ordered.sort_by_key(|entry| entry.accessed_at);
    let mut bytes: i128 = ordered.iter().map(|entry| i128::from(entry.estimated_bytes)).sum();
    let mut evicted = Vec::new();
    while ordered.len() - evicted.len() > max_count || bytes > i128::from(max_bytes) {
        let Some(entry) = ordered.get(evicted.len()) else { break };
        evicted.push(entry.id.clone());
        bytes -= i128::from(entry.estimated_bytes);
    }
    evicted
}

// ---------------------------------------------------------------------------------------------
// Prune (`selectResultCachePruneKeys`)
// ---------------------------------------------------------------------------------------------

/// `ResultCacheMetadata` (the fields the selection reads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheMetadata {
    pub key: String,
    pub byte_size: i64,
    pub created_at: i64,
    pub last_accessed_at: i64,
}

/// `ResultCachePruneOptions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PruneOptions {
    pub live_keys: Vec<String>,
    pub max_bytes: i64,
    pub orphan_grace_ms: i64,
    pub max_age_ms: Option<i64>,
}

impl PruneOptions {
    /// `pruneTabResultSnapshots(liveKeys)` with the defaults (`tabResultCache.ts:890-903`).
    pub fn startup(live_keys: Vec<String>) -> Self {
        PruneOptions {
            live_keys,
            max_bytes: PERSISTENT_CACHE_BYTES,
            orphan_grace_ms: ORPHAN_GRACE_MS,
            max_age_ms: Some(MAX_AGE_MS),
        }
    }
}

/// `ResultCachePruneResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PruneResult {
    pub deleted_entries: usize,
    pub deleted_bytes: i64,
    pub orphan_deletions: usize,
    pub remaining_entries: usize,
    pub remaining_bytes: i64,
}

/// `selectResultCachePruneKeys` (`tabResultCache.ts:295-325`): a row that is not live goes once its orphan
/// grace or its age has run out; then, oldest access first, rows that are not live go until the rest fits
/// `max_bytes`. `Storage::prune_tab_runtime_cache` applies the same rules in SQL (the service calls it);
/// this is the pure statement of them. Keys are ordered with `str::cmp`, which equals `localeCompare` for
/// the ASCII keys GPUI writes.
pub fn select_result_cache_prune_keys(
    metadata: &[CacheMetadata],
    options: &PruneOptions,
    now: i64,
) -> (Vec<String>, PruneResult) {
    let live = |key: &str| options.live_keys.iter().any(|live| live == key);
    let mut ordered: Vec<&CacheMetadata> = metadata.iter().collect();
    ordered.sort_by(|a, b| a.last_accessed_at.cmp(&b.last_accessed_at).then_with(|| a.key.cmp(&b.key)));
    let mut deleted: Vec<String> = Vec::new();
    let mut remaining: i64 = ordered.iter().map(|entry| entry.byte_size).sum();
    let mut orphan_deletions = 0;
    for entry in &ordered {
        if live(&entry.key) {
            continue;
        }
        let orphan_expired = now - entry.created_at >= options.orphan_grace_ms.max(0);
        let age_expired = options.max_age_ms.is_some_and(|max_age| now - entry.last_accessed_at >= max_age.max(0));
        if !orphan_expired && !age_expired {
            continue;
        }
        deleted.push(entry.key.clone());
        remaining -= entry.byte_size;
        if orphan_expired {
            orphan_deletions += 1;
        }
    }
    for entry in &ordered {
        if remaining <= options.max_bytes.max(0) {
            break;
        }
        if live(&entry.key) || deleted.contains(&entry.key) {
            continue;
        }
        deleted.push(entry.key.clone());
        remaining -= entry.byte_size;
    }
    let deleted_bytes = ordered.iter().filter(|entry| deleted.contains(&entry.key)).map(|entry| entry.byte_size).sum();
    let result = PruneResult {
        deleted_entries: deleted.len(),
        deleted_bytes,
        orphan_deletions,
        remaining_entries: ordered.len() - deleted.len(),
        remaining_bytes: remaining,
    };
    (deleted, result)
}

// ---------------------------------------------------------------------------------------------
// Snapshot (`TabResultSnapshot`, limited to what P2.4–P2.6 hold)
// ---------------------------------------------------------------------------------------------

/// Where a set's page came from (`SetPage`): the statement and the target's ids.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotPage {
    pub statement: String,
    pub connection_id: String,
    pub database: String,
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub catalog: Option<String>,
    pub offset: usize,
    pub limit: usize,
    #[serde(default)]
    pub total: Option<usize>,
}

/// One result set (`ResultSet` without the structured backend error, which dbx-core cannot read back; the
/// translated message is the set's first cell).
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotSet {
    #[serde(with = "compact_result_wire")]
    pub result: Arc<CompactResult>,
    #[serde(default)]
    pub page: Option<SnapshotPage>,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub source_statement: Option<String>,
    #[serde(default)]
    pub source_label: Option<String>,
    #[serde(default)]
    pub source_from: Option<usize>,
    #[serde(default)]
    pub source_to: Option<usize>,
    #[serde(default)]
    pub statement_index: Option<usize>,
    #[serde(default)]
    pub server_message: bool,
}

/// What a tab or a run displays: `result` / `results`, `activeResultIndex`, `resultBaseSql`,
/// `resultPageSql` (each set's page), `resultPageLimit`, `resultPageOffset`, `resultCountSql`,
/// `resultTotalRowCount`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotDisplayed {
    pub sets: Vec<SnapshotSet>,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub base_sql: String,
    #[serde(default)]
    pub page_limit: Option<usize>,
    #[serde(default)]
    pub page_offset: Option<usize>,
    #[serde(default)]
    pub count_sql: Option<String>,
    #[serde(default)]
    pub total_rows: Option<usize>,
}

/// A kept run (`resultRuns[]`): its metadata and, when it was written with it, its result.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotRun {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub sequence: u32,
    #[serde(default)]
    pub sql: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub active_result_index: Option<usize>,
    #[serde(default)]
    pub displayed: Option<SnapshotDisplayed>,
}

/// The GPUI `TabResultSnapshot`: the displayed result, the runs, the active run and `cachedAt`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultSnapshot {
    #[serde(default)]
    pub displayed: Option<SnapshotDisplayed>,
    #[serde(default)]
    pub runs: Vec<SnapshotRun>,
    #[serde(default)]
    pub active_run_id: Option<String>,
    pub cached_at: i64,
}

impl fmt::Debug for SnapshotSet {
    /// Sizes only: the cells and the statement are user data.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotSet")
            .field("rows", &self.result.rows.len())
            .field("columns", &self.result.columns.len())
            .field("is_error", &self.is_error)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for SnapshotPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotPage")
            .field("connection_id", &self.connection_id)
            .field("offset", &self.offset)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for SnapshotDisplayed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotDisplayed")
            .field("sets", &self.sets)
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for SnapshotRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotRun")
            .field("id", &self.id)
            .field("sequence", &self.sequence)
            .field("displayed", &self.displayed)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for ResultSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResultSnapshot")
            .field("displayed", &self.displayed)
            .field("runs", &self.runs)
            .field("active_run_id", &self.active_run_id)
            .field("cached_at", &self.cached_at)
            .finish()
    }
}

impl SnapshotSet {
    fn from_set(set: &ResultSet) -> Self {
        SnapshotSet {
            result: set.result.clone(),
            page: set.page.as_ref().map(|page| SnapshotPage {
                statement: page.statement.clone(),
                connection_id: page.target.connection_id.clone(),
                database: page.target.database.clone(),
                schema: page.target.schema.clone(),
                catalog: page.target.catalog.clone(),
                offset: page.offset,
                limit: page.limit,
                total: page.total,
            }),
            is_error: set.is_error,
            source_statement: set.source_statement.clone(),
            source_label: set.source_label.clone(),
            source_from: set.source_from,
            source_to: set.source_to,
            statement_index: set.statement_index,
            server_message: set.server_message,
        }
    }

    fn into_set(self) -> ResultSet {
        let mut set = ResultSet::from_shared(self.result);
        set.page = self.page.map(|page| SetPage {
            statement: page.statement,
            target: QueryTarget {
                connection_id: page.connection_id,
                database: page.database,
                schema: page.schema,
                catalog: page.catalog,
            },
            offset: page.offset,
            limit: page.limit,
            total: page.total,
        });
        set.is_error = self.is_error;
        set.source_statement = self.source_statement;
        set.source_label = self.source_label;
        set.source_from = self.source_from;
        set.source_to = self.source_to;
        set.statement_index = self.statement_index;
        set.server_message = self.server_message;
        set
    }
}

impl SnapshotDisplayed {
    /// The result sets are shared (`Arc`), not copied.
    pub fn from_displayed(displayed: &Displayed) -> Self {
        SnapshotDisplayed {
            sets: displayed.sets.iter().map(SnapshotSet::from_set).collect(),
            active: displayed.active,
            base_sql: displayed.base_sql.clone(),
            page_limit: displayed.page_limit,
            page_offset: displayed.page_offset,
            count_sql: displayed.count_sql.clone(),
            total_rows: displayed.total_rows,
        }
    }

    /// The displayed result again, under a new grid revision (`markQueryResultRowsRaw` rebuilds it too).
    pub fn into_displayed(self) -> Displayed {
        let sets: Vec<ResultSet> = self.sets.into_iter().map(SnapshotSet::into_set).collect();
        let count = sets.len();
        let mut displayed = Displayed::from_sets(sets, &self.base_sql);
        if self.active < count {
            displayed.active = self.active;
        }
        displayed.page_limit = self.page_limit;
        displayed.page_offset = self.page_offset;
        displayed.count_sql = self.count_sql;
        displayed.total_rows = self.total_rows;
        displayed
    }

    /// The `(rows, columns)` of the active set (`resultStats`).
    fn stats(&self) -> Option<(usize, usize)> {
        let set = self.sets.get(self.active).or_else(|| self.sets.first())?;
        Some((set.result.rows.len(), set.result.columns.len()))
    }
}

impl SnapshotRun {
    /// A run's metadata, with its result when `with_payload` and it has one.
    pub fn from_run(run: &ResultRun, with_payload: bool) -> Self {
        SnapshotRun {
            id: run.uid.clone(),
            title: run.title.clone(),
            sequence: run.sequence,
            sql: run.sql.clone(),
            created_at: run.created_at,
            pinned: run.pinned,
            active_result_index: run.active_result_index(),
            displayed: (with_payload && run.loaded).then(|| SnapshotDisplayed::from_displayed(&run.displayed)),
        }
    }
}

impl ResultSnapshot {
    /// `resultStats`: the rows and columns of the displayed result, else of the active (or first) run's.
    pub fn stats(&self) -> (usize, usize) {
        let active_run = self
            .runs
            .iter()
            .find(|run| self.active_run_id.as_deref() == Some(run.id.as_str()))
            .or_else(|| self.runs.first());
        self.displayed
            .as_ref()
            .and_then(SnapshotDisplayed::stats)
            .or_else(|| active_run.and_then(|run| run.displayed.as_ref()).and_then(SnapshotDisplayed::stats))
            .unwrap_or((0, 0))
    }

    /// The result of run `id` in this snapshot (`snapshot.resultRuns.find(id)`), if it was written with one.
    pub fn run_payload(self, id: &str) -> Option<SnapshotDisplayed> {
        self.runs.into_iter().find(|run| run.id == id).and_then(|run| run.displayed)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnvelopeRef<'a> {
    magic: &'static str,
    version: u32,
    codec: &'static str,
    cached_at: i64,
    row_count: usize,
    column_count: usize,
    payload: &'a ResultSnapshot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    magic: String,
    version: u32,
    codec: String,
    payload: ResultSnapshot,
}

/// `encodeTabResultSnapshot` with the GPUI envelope (Ruling R2). The rows are streamed from the compact
/// bytes into the JSON text.
pub fn encode_snapshot(s: &ResultSnapshot) -> Vec<u8> {
    let (row_count, column_count) = s.stats();
    let envelope = EnvelopeRef {
        magic: PAYLOAD_MAGIC,
        version: PAYLOAD_VERSION,
        codec: PAYLOAD_CODEC,
        cached_at: s.cached_at,
        row_count,
        column_count,
        payload: s,
    };
    serde_json::to_vec(&envelope).unwrap_or_default()
}

/// `decodeTabResultSnapshot`: `None` for anything that is not a GPUI v1 JSON envelope, a Tauri msgpack
/// row included (Ruling R2), and for a corrupt or truncated one. The rows are read straight into compact
/// bytes.
pub fn decode_snapshot(bytes: &[u8]) -> Option<ResultSnapshot> {
    // A msgpack map never starts with `{`: refuse it before parsing.
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    let envelope: Envelope = serde_json::from_slice(bytes).ok()?;
    (envelope.magic == PAYLOAD_MAGIC && envelope.version == PAYLOAD_VERSION && envelope.codec == PAYLOAD_CODEC)
        .then_some(envelope.payload)
}

/// `CompactResult` on the wire: dbx-core's field names, the rows as an array of row arrays read from and
/// into [`crate::grid::CompactRows`] directly. `session_id` is not kept (Vue strips it, `stripSessionIds`).
mod compact_result_wire {
    use std::sync::Arc;

    use dbx_core::types::{QueryMessage, SpatialColumn};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::grid::{CompactResult, CompactRows};

    #[derive(Serialize)]
    struct Ref<'a> {
        columns: &'a [String],
        column_types: &'a [String],
        column_sortables: &'a [bool],
        #[serde(skip_serializing_if = "<[SpatialColumn]>::is_empty")]
        spatial_columns: &'a [SpatialColumn],
        #[serde(skip_serializing_if = "<[Vec<Option<u32>>]>::is_empty")]
        spatial_values: &'a [Vec<Option<u32>>],
        rows: &'a CompactRows,
        affected_rows: u64,
        execution_time_ms: u64,
        truncated: bool,
        has_more: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        elasticsearch_raw_body: Option<&'a str>,
        #[serde(skip_serializing_if = "<[QueryMessage]>::is_empty")]
        messages: &'a [QueryMessage],
    }

    #[derive(Deserialize)]
    struct Owned {
        columns: Vec<String>,
        #[serde(default)]
        column_types: Vec<String>,
        #[serde(default)]
        column_sortables: Vec<bool>,
        #[serde(default)]
        spatial_columns: Vec<SpatialColumn>,
        #[serde(default)]
        spatial_values: Vec<Vec<Option<u32>>>,
        rows: CompactRows,
        #[serde(default)]
        affected_rows: u64,
        #[serde(default)]
        execution_time_ms: u64,
        #[serde(default)]
        truncated: bool,
        #[serde(default)]
        has_more: bool,
        #[serde(default)]
        elasticsearch_raw_body: Option<String>,
        #[serde(default)]
        messages: Vec<QueryMessage>,
    }

    pub fn serialize<S: Serializer>(result: &Arc<CompactResult>, serializer: S) -> Result<S::Ok, S::Error> {
        Ref {
            columns: &result.columns,
            column_types: &result.column_types,
            column_sortables: &result.column_sortables,
            spatial_columns: &result.spatial_columns,
            spatial_values: &result.spatial_values,
            rows: &result.rows,
            affected_rows: result.affected_rows,
            execution_time_ms: u64::try_from(result.execution_time_ms).unwrap_or(u64::MAX),
            truncated: result.truncated,
            has_more: result.has_more,
            elasticsearch_raw_body: result.elasticsearch_raw_body.as_deref(),
            messages: &result.messages,
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<CompactResult>, D::Error> {
        let owned = Owned::deserialize(deserializer)?;
        Ok(Arc::new(CompactResult {
            columns: owned.columns,
            column_types: owned.column_types,
            column_sortables: owned.column_sortables,
            spatial_columns: owned.spatial_columns,
            spatial_values: owned.spatial_values,
            rows: owned.rows,
            affected_rows: owned.affected_rows,
            execution_time_ms: u128::from(owned.execution_time_ms),
            truncated: owned.truncated,
            session_id: None,
            has_more: owned.has_more,
            elasticsearch_raw_body: owned.elasticsearch_raw_body,
            messages: owned.messages,
        }))
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use dbx_core::types::QueryResult;
    use serde_json::json;

    use super::*;

    fn parse(text: &str) -> Value {
        serde_json::from_str(text).expect("json")
    }

    fn compact(value: Value) -> Arc<CompactResult> {
        let result: QueryResult = serde_json::from_value(value).expect("a QueryResult");
        Arc::new(CompactResult::from(result))
    }

    fn snapshot_of(result: Arc<CompactResult>) -> ResultSnapshot {
        let mut set = ResultSet::from_shared(result);
        set.source_statement = Some("select * from t".into());
        set.page = Some(SetPage {
            statement: "select * from t".into(),
            target: QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None },
            offset: 100,
            limit: 100,
            total: Some(250),
        });
        let mut displayed = Displayed::from_sets(vec![set], "select * from t");
        displayed.page_limit = Some(100);
        displayed.page_offset = Some(100);
        displayed.count_sql = Some("select count(*) from t".into());
        displayed.total_rows = Some(250);
        ResultSnapshot {
            displayed: Some(SnapshotDisplayed::from_displayed(&displayed)),
            runs: Vec::new(),
            active_run_id: None,
            cached_at: 1_700_000_000_000,
        }
    }

    /// Every kind of cell comes back byte for byte: NULL against the empty string, an integer beyond 2^53
    /// (Q2), a decimal with its trailing zero, unicode, binary as the grid's hex text, a large value,
    /// temporal text with its precision, and nested JSON.
    #[test]
    fn codec_round_trips_values_exactly() {
        let big = "x".repeat(200_000);
        let row = vec![
            Value::Null,
            json!(""),
            parse("9007199254740993"),
            parse("-170141183460469231731687303715884105727"),
            parse("1.50"),
            parse("1e400"),
            json!("h\u{e9}llo \u{2713} \u{1F600} 中"),
            json!("0x00ff10"),
            json!(big),
            json!("2026-11-12 10:20:30.123456789"),
            json!(true),
            parse(r#"{"b": 1, "a": [1.0, "x", null]}"#),
        ];
        let source = compact(json!({
            "columns": ["n", "e", "big", "neg", "dec", "exp", "u", "bin", "large", "ts", "flag", "j"],
            "column_types": ["int", "text", "int8", "numeric", "numeric", "numeric", "text", "bytea", "text", "timestamp", "bool", "json"],
            "column_sortables": [true, false],
            "rows": [row.clone(), [Value::Null], []],
            "affected_rows": 3,
            "execution_time_ms": 42,
            "truncated": true,
            "has_more": true,
            "messages": [{"severity": "NOTICE", "message": "hi"}],
        }));
        let bytes = encode_snapshot(&snapshot_of(source.clone()));
        let decoded = decode_snapshot(&bytes).expect("decodes");
        let displayed = decoded.displayed.clone().expect("displayed").into_displayed();
        let result = &displayed.sets[0].result;
        assert_eq!(result.rows.len(), 3);
        for (col, _) in row.iter().enumerate() {
            assert_eq!(result.rows.cell(0, col), source.rows.cell(0, col), "col {col}");
        }
        assert_eq!(result.rows.cell(0, 0), Some(CellRef::Null));
        assert_eq!(result.rows.cell(0, 1), Some(CellRef::Str("")));
        assert_eq!(result.rows.cell(0, 2), Some(CellRef::Number("9007199254740993")));
        assert_eq!(result.rows.cell(0, 4), Some(CellRef::Number("1.50")));
        assert_eq!(result.rows.cell(1, 0), Some(CellRef::Null));
        assert_eq!(result.rows.row(1).count(), 1, "a short row stays short");
        assert_eq!(result.rows.row(2).count(), 0, "an empty row stays empty");
        assert_eq!(result.columns, source.columns);
        assert_eq!(result.column_types, source.column_types);
        assert_eq!(result.column_sortables, source.column_sortables);
        assert_eq!(
            (result.affected_rows, result.execution_time_ms, result.truncated, result.has_more),
            (3, 42, true, true)
        );
        assert_eq!(result.messages.len(), 1);
        assert_eq!(result.session_id, None);
        // The page plan, the count and the total come back.
        assert_eq!(
            (displayed.page_limit, displayed.page_offset, displayed.total_rows),
            (Some(100), Some(100), Some(250))
        );
        assert_eq!(displayed.count_sql.as_deref(), Some("select count(*) from t"));
        let page = displayed.sets[0].page.clone().expect("page");
        assert_eq!(
            (page.offset, page.limit, page.total, page.target.connection_id.as_str()),
            (100, 100, Some(250), "c1")
        );
        assert_eq!(decoded.cached_at, 1_700_000_000_000);
        // Re-encoding the decoded snapshot gives the same bytes.
        assert_eq!(encode_snapshot(&decoded), bytes);
    }

    #[test]
    fn envelope_names_magic_version_codec_and_stats() {
        let source = compact(
            json!({ "columns": ["a", "b"], "rows": [[1, 2], [3, 4], [5, 6]], "affected_rows": 0, "execution_time_ms": 0 }),
        );
        let envelope: Value = serde_json::from_slice(&encode_snapshot(&snapshot_of(source))).unwrap();
        assert_eq!(envelope["magic"], PAYLOAD_MAGIC);
        assert_eq!(envelope["version"], 1);
        assert_eq!(envelope["codec"], "json");
        assert_eq!((envelope["rowCount"].clone(), envelope["columnCount"].clone()), (json!(3), json!(2)));
    }

    /// Ruling R2: a row the importer copied from Tauri (msgpack, `DBX_TAB_RESULT_CACHE` v2) is not read;
    /// so are a wrong magic, version or codec, and a truncated or corrupt row.
    #[test]
    fn tauri_msgpack_row_decodes_to_none() {
        let fixture: Value = serde_json::from_str(include_str!("../../tests/fixtures/tabs-parity.json")).unwrap();
        let cases = fixture["tabResultSnapshotBytes"].as_array().expect("fixture cases");
        assert!(!cases.is_empty());
        for case in cases {
            let bytes =
                base64::engine::general_purpose::STANDARD.decode(case["base64"].as_str().unwrap()).expect("base64");
            assert!(decode_snapshot(&bytes).is_none(), "{}", case["name"]);
        }
        let good = encode_snapshot(&snapshot_of(compact(
            json!({ "columns": ["a"], "rows": [[1]], "affected_rows": 0, "execution_time_ms": 0 }),
        )));
        assert!(decode_snapshot(&good).is_some());
        assert!(decode_snapshot(&good[..good.len() / 2]).is_none(), "truncated");
        assert!(decode_snapshot(b"").is_none());
        assert!(decode_snapshot(b"not json").is_none());
        let text = String::from_utf8(good).unwrap();
        for (from, to) in [
            (PAYLOAD_MAGIC, "DBX_TAB_RESULT_CACHE"),
            ("\"version\":1", "\"version\":2"),
            ("\"codec\":\"json\"", "\"codec\":\"msgpack-columnar\""),
        ] {
            assert!(decode_snapshot(text.replacen(from, to, 1).as_bytes()).is_none(), "{to}");
        }
    }

    #[test]
    fn cache_keys() {
        assert_eq!(cache_key("abc"), "tab:abc:result");
        assert_eq!(run_cache_key("abc", "r1"), "tab:abc:run:r1");
    }

    /// The compact estimate counts what Vue counts for the object dbx-core sends.
    #[test]
    fn compact_estimate_follows_the_wire_object() {
        let wire = json!({
            "columns": ["id", "name"], "column_types": ["int", "text"], "column_sortables": [true, true],
            "rows": [[1, "a"], [2, null]], "affected_rows": 0, "execution_time_ms": 3,
            "truncated": false, "session_id": null, "has_more": false,
        });
        let result = compact(wire.clone());
        assert_eq!(estimate_result_bytes(&result), estimate_value_bytes(&wire));
        // An unsafe integer reaches the WebView as text.
        let big = compact(
            json!({ "columns": ["n"], "rows": [[parse("9007199254740993")]], "affected_rows": 0, "execution_time_ms": 0 }),
        );
        let as_text = json!({
            "columns": ["n"], "column_types": [], "column_sortables": [], "rows": [["9007199254740993"]],
            "affected_rows": 0, "execution_time_ms": 0, "truncated": false, "session_id": null, "has_more": false,
        });
        assert_eq!(estimate_result_bytes(&big), estimate_value_bytes(&as_text));
        assert_eq!(estimate_sets_bytes(&[]), 0);
        assert_eq!(
            estimate_sets_bytes(&[result.clone(), big.clone()]),
            24 + estimate_result_bytes(&result) + estimate_result_bytes(&big)
        );
    }

    #[test]
    fn debug_prints_no_cells_or_sql() {
        let snapshot = snapshot_of(compact(
            json!({ "columns": ["a"], "rows": [["secret-cell"]], "affected_rows": 0, "execution_time_ms": 0 }),
        ));
        let text = format!("{snapshot:?}");
        assert!(!text.contains("secret-cell") && !text.contains("select"), "{text}");
    }
}
