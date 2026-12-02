//! The scan state machine's building blocks (`RedisKeyBrowser.vue:866-1145`): the generation counters,
//! `fetchScanPage` over [`RedisKeyBackend`], the shared automatic-fill budget, the subtree-fill bookkeeping
//! and `shouldLoadMoreRedisKeys`. The model drives them; everything here is testable without GPUI.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context as TaskContext, Poll};

use dbx_app::redis::RedisScanResult;

use super::model::SearchMode;
use super::pattern::{fuzzy_search_scan_budget, SCAN_PAGE_SIZE_DEFAULT};
use crate::redis::backend::{RedisKeyBackend, ScanKeys, ScanValues};
use crate::widgets::virtual_list::ScrollInfo;

/// `AUTO_LOAD_TOTAL_SCAN_ITERATIONS`: one budget shared by the whole automatic chain of an operation.
pub const AUTO_LOAD_TOTAL_SCAN_ITERATIONS: i64 = 50;
/// `iterationsPerCall`: every backend call stays small so a changed search can cancel between calls.
pub const SCAN_ITERATIONS_PER_CALL: usize = 8;
pub const FETCH_ALL_SCAN_COUNT: usize = 50_000;
pub const FETCH_ALL_BATCH_ITERATIONS: usize = 8;
pub const FETCH_ALL_PUBLISH_CHUNK_SIZE: usize = 25_000;
pub const SUBTREE_SCAN_ITERATIONS_PER_CALL: usize = 8;
pub const SUBTREE_FILL_MAX_NEW_KEYS: usize = 500;
pub const SUBTREE_FILL_MAX_SCAN_ITERATIONS: usize = 50;
/// `shouldLoadMoreRedisKeys`'s default threshold.
pub const LOAD_MORE_THRESHOLD_PX: f32 = 100.0;

/// The request generation (`searchRequestId`) and the load-more operation (`loadMoreOperationId`).
/// Shared by the model and its tasks, so a task checks them without re-entering the entity.
#[derive(Default)]
pub struct Generations {
    scan: Cell<u64>,
    load_more: Cell<u64>,
}

impl Generations {
    pub fn scan(&self) -> u64 {
        self.scan.get()
    }

    pub fn load_more(&self) -> u64 {
        self.load_more.get()
    }

    /// `invalidateScanRequests`: both counters move on; every result of an older one is dropped.
    pub fn bump(&self) -> u64 {
        self.scan.set(self.scan.get() + 1);
        self.load_more.set(self.load_more.get() + 1);
        self.scan.get()
    }

    /// `++loadMoreOperationId`.
    pub fn next_load_more(&self) -> u64 {
        self.load_more.set(self.load_more.get() + 1);
        self.load_more.get()
    }

    /// `isCurrentScanOperation`.
    pub fn is_current(&self, generation: u64, op: Option<u64>) -> bool {
        generation == self.scan.get() && op.map_or(true, |op| op == self.load_more.get())
    }
}

/// The remaining iterations of an automatic chain (`autoLoadBudget`). Charged before each call, so a
/// failed request is charged too.
pub type Budget = Rc<Cell<i64>>;

pub fn new_budget() -> Budget {
    Rc::new(Cell::new(AUTO_LOAD_TOTAL_SCAN_ITERATIONS))
}

/// What `fetchScanPage` needs from the list.
#[derive(Clone)]
pub struct PageRequest {
    pub connection_id: String,
    pub db: u32,
    pub cursor: u64,
    pub mode: SearchMode,
    /// `effectivePattern`.
    pub pattern: String,
    /// `valueQuery`.
    pub query: String,
    pub page_size: usize,
    /// `searchMode === "key" && fuzzyKeySearch`.
    pub fuzzy: bool,
}

/// The pattern and the query are user input: `Debug` carries ids, counts and lengths only.
impl fmt::Debug for PageRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageRequest")
            .field("connection_id", &self.connection_id)
            .field("db", &self.db)
            .field("cursor", &self.cursor)
            .field("mode", &self.mode)
            .field("page_size", &self.page_size)
            .field("fuzzy", &self.fuzzy)
            .finish_non_exhaustive()
    }
}

/// `fetchScanPage` (`RKB:891-937`). Value and All modes make one `scan_values` call. Key mode loops
/// `scan_keys_batch` with `min(8, left)` iterations, up to `ceil(budget / page_size)` iterations per call
/// (the fuzzy budget is recomputed from the first non-zero total), stops on the first non-empty batch or
/// cursor 0, continues over empty batches and, when the budget is spent, returns `{cursor, keys: []}` with
/// the cursor kept. With a shared automatic `budget` each call is also capped by what is left of it.
pub async fn fetch_scan_page(
    backend: Rc<dyn RedisKeyBackend>,
    req: PageRequest,
    budget: Option<Budget>,
    is_current: impl Fn() -> bool,
) -> Result<RedisScanResult, String> {
    let page_size = req.page_size.max(1);
    if req.mode != SearchMode::Key {
        return backend
            .scan_values(ScanValues {
                connection_id: req.connection_id,
                db: req.db,
                cursor: req.cursor,
                pattern: "*".to_string(),
                query: req.query,
                include_key_matches: req.mode == SearchMode::All,
                count: page_size,
            })
            .await;
    }

    let mut scan_budget = fuzzy_search_scan_budget(0);
    let per_call_max = (scan_budget as usize).div_ceil(page_size).max(1);
    let mut max_iterations = match &budget {
        Some(b) => (per_call_max as i64).min(b.get()).max(0) as usize,
        None => per_call_max,
    };
    let mut completed = 0usize;
    let mut cursor = req.cursor;
    let mut total_keys = 0u64;

    while completed < max_iterations {
        if !is_current() {
            break;
        }
        let iterations = SCAN_ITERATIONS_PER_CALL.min(max_iterations - completed);
        if let Some(b) = &budget {
            b.set(b.get() - iterations as i64);
        }
        let result = backend
            .scan_keys_batch(ScanKeys {
                connection_id: req.connection_id.clone(),
                db: req.db,
                cursor,
                pattern: req.pattern.clone(),
                count: page_size,
                max_iterations: iterations,
                include_types: true,
            })
            .await?;
        completed += iterations;
        if total_keys == 0 {
            total_keys = result.total_keys;
        }
        if req.fuzzy && total_keys > 0 {
            scan_budget = fuzzy_search_scan_budget(total_keys);
            let fuzzy_max = (scan_budget as usize).div_ceil(page_size);
            let available = match &budget {
                Some(b) => completed + b.get().max(0) as usize,
                None => fuzzy_max,
            };
            max_iterations = fuzzy_max.min(max_iterations.max(available));
        }
        if !result.keys.is_empty() || result.cursor == 0 {
            return Ok(RedisScanResult { total_keys, ..result });
        }
        cursor = result.cursor;
    }
    Ok(RedisScanResult { cursor, keys: Vec::new(), total_keys })
}

/// `RedisKeyInfiniteScrollState`.
#[derive(Clone, Copy, Debug)]
pub struct InfiniteScrollState {
    pub enabled: bool,
    pub has_more: bool,
    pub busy: bool,
    pub loaded_keys: usize,
    pub max_keys: usize,
    pub scroll: ScrollInfo,
}

/// `shouldLoadMoreRedisKeys`.
pub fn should_load_more(s: &InfiniteScrollState, threshold_px: f32) -> bool {
    if !s.enabled || !s.has_more || s.busy {
        return false;
    }
    if s.loaded_keys >= s.max_keys {
        return false;
    }
    s.scroll.near_end(threshold_px)
}

/// A group whose subtree scan stopped before its cursor reached 0.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingSubtree {
    pub group_id: String,
    pub path: Vec<String>,
    pub cursor: u64,
}

/// The group id and path are key text: `Debug` carries the depth and the cursor only.
impl fmt::Debug for PendingSubtree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingSubtree").field("depth", &self.path.len()).field("cursor", &self.cursor).finish()
    }
}

/// Per-group subtree fill bookkeeping (`subtreeFilledGroupIds`, `subtreePendingGroupCursors`,
/// `subtreeFillOperations`): a pending list ordered like a JS `Map` (setting an existing id keeps its place;
/// delete-then-set moves it last, which is how Load more rotates between groups).
#[derive(Default)]
pub struct SubtreeState {
    pub filled: HashSet<String>,
    pub pending: Vec<PendingSubtree>,
    pub ops: HashMap<String, u64>,
    next_op: u64,
    /// The groups the pane shows expanded.
    pub expanded: HashSet<String>,
}

impl SubtreeState {
    pub fn begin(&mut self, group_id: &str) -> u64 {
        self.next_op += 1;
        self.ops.insert(group_id.to_string(), self.next_op);
        self.next_op
    }

    pub fn owns(&self, group_id: &str, op: u64) -> bool {
        self.ops.get(group_id) == Some(&op)
    }

    pub fn cursor_of(&self, group_id: &str) -> Option<u64> {
        self.pending.iter().find(|p| p.group_id == group_id).map(|p| p.cursor)
    }

    /// `Map.set`: an existing entry keeps its place.
    pub fn set_cursor(&mut self, group_id: &str, path: &[String], cursor: u64) {
        match self.pending.iter_mut().find(|p| p.group_id == group_id) {
            Some(entry) => entry.cursor = cursor,
            None => self.pending.push(PendingSubtree { group_id: group_id.to_string(), path: path.to_vec(), cursor }),
        }
    }

    pub fn clear_cursor(&mut self, group_id: &str) {
        self.pending.retain(|p| p.group_id != group_id);
    }

    /// `delete` then `set`: the group goes last, so the next continuation takes another one.
    pub fn rotate(&mut self, group_id: &str) {
        if let Some(ix) = self.pending.iter().position(|p| p.group_id == group_id) {
            let entry = self.pending.remove(ix);
            self.pending.push(entry);
        }
    }

    /// The first pending group that is expanded and not being filled (`resumePendingGroupSubtrees`).
    pub fn next_resumable(&self) -> Option<PendingSubtree> {
        self.pending
            .iter()
            .find(|p| !self.ops.contains_key(&p.group_id) && self.expanded.contains(&p.group_id))
            .cloned()
    }

    /// A new load: filled and pending state goes; the pane's expansion stays (`#7173`).
    pub fn reset_scan(&mut self) {
        self.filled.clear();
        self.pending.clear();
        self.ops.clear();
    }
}

/// Everything about the scan that is plain data.
pub struct ScanState {
    pub cursor: u64,
    pub has_more: bool,
    /// `lastTotalKeys`.
    pub last_total: u64,
    pub loading: bool,
    pub loading_more: bool,
    pub search_pending: bool,
    /// A key mutation (delete, batch expiry) owns the result set (`mutatingKeys`).
    pub mutating: bool,
    pub fetching_all: bool,
    pub fetch_all_loaded: usize,
    pub fetch_all_stop: bool,
    /// `reloadKeysOnActivation`.
    pub reload_on_resume: bool,
    /// `redisBrowserIsActive`.
    pub active: bool,
    pub budget: Budget,
    /// The last continuation failed because the server no longer knows its cursor.
    pub cursor_expired: bool,
    pub subtree: SubtreeState,
}

impl Default for ScanState {
    fn default() -> Self {
        ScanState {
            cursor: 0,
            has_more: false,
            last_total: 0,
            loading: false,
            loading_more: false,
            search_pending: false,
            mutating: false,
            fetching_all: false,
            fetch_all_loaded: 0,
            fetch_all_stop: false,
            reload_on_resume: false,
            active: true,
            budget: new_budget(),
            cursor_expired: false,
            subtree: SubtreeState::default(),
        }
    }
}

impl ScanState {
    /// `loading || loadingMore || searchPending || mutatingKeys || isFetchingAll`.
    pub fn busy(&self) -> bool {
        self.loading || self.loading_more || self.search_pending || self.mutating || self.fetching_all
    }
}

/// The clamp of a configured page size to what the connection form accepts.
pub fn clamp_page_size(value: usize) -> usize {
    if value == 0 {
        SCAN_PAGE_SIZE_DEFAULT
    } else {
        value
    }
}

/// `true` for the cluster core's rejection of a cursor it does not recognise.
pub fn is_expired_cursor_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("cursor") && (lower.contains("invalid") || lower.contains("expired"))
}

/// One cooperative turn: pending once, then ready (what `smol::future::yield_now` does; no new crate).
pub async fn yield_now() {
    struct Yield(bool);
    impl Future for Yield {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
            if self.0 {
                Poll::Ready(())
            } else {
                self.0 = true;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }
    Yield(false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generations_gate_results() {
        let g = Generations::default();
        let gen = g.scan();
        let op = g.next_load_more();
        assert!(g.is_current(gen, Some(op)));
        g.next_load_more();
        assert!(!g.is_current(gen, Some(op)));
        assert!(g.is_current(gen, None));
        g.bump();
        assert!(!g.is_current(gen, None));
    }

    #[test]
    fn pending_subtrees_rotate_like_a_js_map() {
        let mut s = SubtreeState::default();
        s.set_cursor("a", &[], 1);
        s.set_cursor("b", &[], 2);
        s.set_cursor("a", &[], 3);
        assert_eq!(s.pending.iter().map(|p| (p.group_id.as_str(), p.cursor)).collect::<Vec<_>>(), [("a", 3), ("b", 2)]);
        s.rotate("a");
        assert_eq!(s.pending[0].group_id, "b");
    }

    #[test]
    fn expired_cursor_message_is_recognised() {
        assert!(is_expired_cursor_error("INVALID_CLUSTER_SCAN_CURSOR: cursor does not match"));
        assert!(is_expired_cursor_error("cursor expired"));
        assert!(!is_expired_cursor_error("connection refused"));
    }
}
