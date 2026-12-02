//! The key list entity (`RedisKeyBrowser.vue:866-1650`, `:2841-3012`): scan paging, Load more, automatic
//! fill, Fetch All with chunked publication and rollback, subtree fill, pause and resume, and the
//! mutations the pane applies (remove, rename, metadata, created keys).
//!
//! Every backend answer is applied through a generation check: cancel is invalidation (the generation moves
//! on) and a stale answer writes nothing, not even stats. Logs and events carry counts only.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dbx_app::redis::{RedisKeyInfo, RedisScanResult};
use futures::future::BoxFuture;
use gpui_kit::{Context, EventEmitter};

use super::pattern::{group_subtree_pattern, js_trim, key_search_pattern};
use super::scan::{
    clamp_page_size, fetch_scan_page, is_expired_cursor_error, new_budget, should_load_more, yield_now, Generations,
    InfiniteScrollState, PageRequest, ScanState, FETCH_ALL_BATCH_ITERATIONS, FETCH_ALL_PUBLISH_CHUNK_SIZE,
    FETCH_ALL_SCAN_COUNT, LOAD_MORE_THRESHOLD_PX, SUBTREE_FILL_MAX_NEW_KEYS, SUBTREE_FILL_MAX_SCAN_ITERATIONS,
    SUBTREE_SCAN_ITERATIONS_PER_CALL,
};
use super::store::{KeyRecord, KeyStore};
use super::ttl::ttl_countdown_value;
use super::RawKey;
use crate::redis::backend::{RedisKeyBackend, ScanKeys, ScanValues};
use crate::redis::bus::KeyStats;
use crate::widgets::virtual_list::ScrollInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchMode {
    Key,
    Value,
    All,
}

/// The submitted or edited search: what `effectivePattern`, `valueQuery` and `isSearchMode` are computed from.
#[derive(Clone, PartialEq, Eq)]
pub struct SearchSpec {
    pub mode: SearchMode,
    pub text: String,
    pub fuzzy: bool,
}

/// The search text is user input: `Debug` carries its length only.
impl fmt::Debug for SearchSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchSpec")
            .field("mode", &self.mode)
            .field("text_len", &self.text.len())
            .field("fuzzy", &self.fuzzy)
            .finish()
    }
}

impl Default for SearchSpec {
    fn default() -> Self {
        SearchSpec { mode: SearchMode::Key, text: String::new(), fuzzy: false }
    }
}

impl SearchSpec {
    /// `effectivePattern`: the key pattern in key mode, `*` otherwise.
    pub fn effective_pattern(&self) -> String {
        match self.mode {
            SearchMode::Key => key_search_pattern(&self.text, self.fuzzy),
            _ => "*".to_string(),
        }
    }

    /// `valueQuery`.
    pub fn value_query(&self) -> String {
        js_trim(&self.text).to_string()
    }

    /// `isSearchMode` (`RKB:298-301`).
    pub fn is_search(&self) -> bool {
        match self.mode {
            SearchMode::Key => self.effective_pattern() != "*",
            _ => !self.value_query().is_empty(),
        }
    }

    /// `isValueSearchMode`.
    pub fn is_value_mode(&self) -> bool {
        self.mode != SearchMode::Key
    }

    /// `isFuzzyKeySearch`.
    pub fn is_fuzzy_key_search(&self) -> bool {
        self.mode == SearchMode::Key && self.is_search() && self.fuzzy
    }
}

#[derive(Clone, Debug)]
pub struct KeyListSettings {
    /// `redisScanPageSize`: COUNT per SCAN round trip.
    pub page_size: usize,
    /// `redisKeySeparator`.
    pub separator: String,
    /// `redisInfiniteScrollEnabled`.
    pub infinite_scroll: bool,
    /// `redisInfiniteScrollMaxKeys`.
    pub max_keys: usize,
}

/// The flags the pane draws from (`loading`, `loadingMore`, `searchPending`, `isFetchingAll`,
/// `fetchAllLoadedCount`, `hasMore`, `lastTotalKeys`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListStatus {
    pub loading: bool,
    pub loading_more: bool,
    pub search_pending: bool,
    pub fetching_all: bool,
    pub fetch_all_loaded: usize,
    pub has_more: bool,
    pub last_total: u64,
}

#[derive(Clone, PartialEq)]
pub enum KeyListEvent {
    /// The store was cleared or rewritten (a fresh load, a rolled back Fetch All): rebuild the rows.
    Replaced,
    /// `resetLoadedKeys`: a scope change or a discarded Fetch All emptied the store. The pane also forgets
    /// which groups were open (`expandedGroupIds` and `refreshExpandedGroupIds`, `RKB:1747-1748`).
    Reset,
    /// `upsertCreatedKey`: a key was inserted or replaced. The pane rebuilds with `rebuildTree(isSearchMode)`:
    /// during a search every group opens, so the new key is visible (`RKB:2118`).
    Upserted,
    /// A key was renamed in place (it keeps its slot): the pane moves the check from `old` to `new`
    /// (`onKeyRenamed`, `RKB:1593-1598`). Emitted just before `Renamed`.
    KeyRenamed {
        old: RawKey,
        new: RawKey,
    },
    /// A normal page or a subtree page was appended.
    Appended(Range<u32>),
    /// A key left the store; later slots moved down by one.
    Removed,
    /// A key changed identity in place (the slot stays).
    Renamed,
    MetadataChanged {
        membership_changed: bool,
    },
    /// Fetch All committed its keys to the store. The pane builds its rows (off the foreground when large)
    /// and calls `finish_publication(generation)`. A Stop or an invalidation before that rolls the store back
    /// and emits `Replaced`.
    PublicationReady {
        generation: u64,
        appended: Range<u32>,
    },
    /// Any flag of `status()` changed.
    Busy,
    /// Forwarded to the bus by the pane.
    Stats(KeyStats),
    /// A toast text (5000 ms), shown by the pane.
    Failed(String),
}

/// `Failed` carries a backend message (shown in a toast, never logged): `Debug` prints its length only.
impl fmt::Debug for KeyListEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyListEvent::Replaced => f.write_str("Replaced"),
            KeyListEvent::Reset => f.write_str("Reset"),
            KeyListEvent::Upserted => f.write_str("Upserted"),
            KeyListEvent::KeyRenamed { old, new } => {
                f.debug_struct("KeyRenamed").field("old_len", &old.len()).field("new_len", &new.len()).finish()
            }
            KeyListEvent::Appended(range) => f.debug_tuple("Appended").field(range).finish(),
            KeyListEvent::Removed => f.write_str("Removed"),
            KeyListEvent::Renamed => f.write_str("Renamed"),
            KeyListEvent::MetadataChanged { membership_changed } => {
                f.debug_struct("MetadataChanged").field("membership_changed", membership_changed).finish()
            }
            KeyListEvent::PublicationReady { generation, appended } => {
                f.debug_struct("PublicationReady").field("generation", generation).field("appended", appended).finish()
            }
            KeyListEvent::Busy => f.write_str("Busy"),
            KeyListEvent::Stats(stats) => f.debug_tuple("Stats").field(stats).finish(),
            KeyListEvent::Failed(message) => write!(f, "Failed(<{} bytes>)", message.len()),
        }
    }
}

/// What a Fetch All rolls back to (`fetchAllPublicationRollback`).
struct Rollback {
    cursor: u64,
    has_more: bool,
    last_total: u64,
    store_len: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FetchPhase {
    /// Pages are being buffered.
    Scanning,
    /// The buffer is being committed to the store chunk by chunk.
    Publishing,
    /// Committed; waiting for the pane's `finish_publication`.
    Ready,
}

struct FetchAll {
    rollback: Rollback,
    phase: FetchPhase,
}

/// How the Fetch All scan loop goes on after one answer.
enum FetchFlow {
    Continue,
    /// Stopped or failed: go on to the finish step.
    Finish,
    /// The generation moved on: invalidation already reset everything.
    Abandoned,
}

/// How a subtree fill task goes on after one applied page.
enum SubtreeFlow {
    Continue,
    Done,
    Stale,
}

pub struct KeyList {
    connection_id: String,
    db: u32,
    backend: Rc<dyn RedisKeyBackend>,
    store: KeyStore,
    scan: ScanState,
    search: SearchSpec,
    settings: KeyListSettings,
    gens: Rc<Generations>,
    /// `ttlObservedAtByRaw` / `positiveTtlKeyRaws`: only keys with a positive TTL.
    ttl_observed: HashMap<RawKey, i64>,
    /// The viewport geometry the pane last reported; `None` once a page changed the content (until the pane
    /// reports again), which is what `maybeAutoLoadMoreRedisKeys` reads after `nextTick`.
    scroll: Option<ScrollInfo>,
    last_scroll_top: f32,
    fetch_all: Option<FetchAll>,
    clock: Rc<dyn Fn() -> i64>,
    /// A rollback inside `invalidate` (which has no `cx`) changed the store.
    pending_replaced: bool,
    /// ... and restored the cursor, `has_more` and total: the pre-fetch stats are owed to the bus.
    pending_stats: bool,
}

impl EventEmitter<KeyListEvent> for KeyList {}

fn system_now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

impl KeyList {
    pub fn new(
        connection_id: String,
        db: u32,
        backend: Rc<dyn RedisKeyBackend>,
        mut settings: KeyListSettings,
        _cx: &mut Context<Self>,
    ) -> Self {
        settings.page_size = clamp_page_size(settings.page_size);
        KeyList {
            connection_id,
            db,
            backend,
            store: KeyStore::new(),
            scan: ScanState::default(),
            search: SearchSpec::default(),
            settings,
            gens: Rc::new(Generations::default()),
            ttl_observed: HashMap::new(),
            scroll: None,
            last_scroll_top: 0.0,
            fetch_all: None,
            clock: Rc::new(system_now_ms),
            pending_replaced: false,
            pending_stats: false,
        }
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn db(&self) -> u32 {
        self.db
    }

    pub fn store(&self) -> &KeyStore {
        &self.store
    }

    pub fn search(&self) -> &SearchSpec {
        &self.search
    }

    pub fn settings(&self) -> &KeyListSettings {
        &self.settings
    }

    /// A test clock for the TTL observations.
    pub fn set_clock(&mut self, clock: Rc<dyn Fn() -> i64>) {
        self.clock = clock;
    }

    pub fn status(&self) -> ListStatus {
        ListStatus {
            loading: self.scan.loading,
            loading_more: self.scan.loading_more,
            search_pending: self.scan.search_pending,
            fetching_all: self.scan.fetching_all,
            fetch_all_loaded: self.scan.fetch_all_loaded,
            has_more: self.scan.has_more,
            last_total: self.scan.last_total,
        }
    }

    /// The current request generation (`searchRequestId`).
    pub fn generation(&self) -> u64 {
        self.gens.scan()
    }

    /// Replaces the page size, separator and infinite-scroll limits (a settings change).
    pub fn set_settings(&mut self, mut settings: KeyListSettings) {
        settings.page_size = clamp_page_size(settings.page_size);
        self.settings = settings;
    }

    /// `searchPending`: the pane's debounce timer for a value or All query is running.
    pub fn set_search_pending(&mut self, pending: bool, cx: &mut Context<Self>) {
        if self.scan.search_pending != pending {
            self.scan.search_pending = pending;
            cx.emit(KeyListEvent::Busy);
        }
    }

    /// `mutatingKeys`: a delete or a batch expiry owns the result set, so nothing loads more meanwhile.
    pub fn set_mutating(&mut self, mutating: bool, cx: &mut Context<Self>) {
        if self.scan.mutating != mutating {
            self.scan.mutating = mutating;
            cx.emit(KeyListEvent::Busy);
        }
    }

    // ------------------------------------------------------------------------------- search state

    /// `onSearchInput` and the mode and fuzzy switches, state only: in-flight work is invalidated, and an
    /// edit not yet submitted leaves `has_more = false` so the old cursor cannot continue (it belongs to the
    /// last submitted pattern; `RKB:2526-2548`). The pane decides when to `load_keys` (Enter, the 400 ms
    /// debounce of a value query, a mode or fuzzy switch).
    pub fn set_search(&mut self, spec: SearchSpec, cx: &mut Context<Self>) {
        if self.search == spec {
            return;
        }
        let value_edit = spec.is_value_mode() && spec.mode == self.search.mode;
        self.search = spec;
        self.invalidate(true);
        self.scan.loading = false;
        self.scan.fetching_all = false;
        self.scan.fetch_all_stop = true;
        self.scan.fetch_all_loaded = 0;
        if self.search.mode == SearchMode::Key {
            self.scan.search_pending = false;
            self.scan.has_more = false;
        } else if value_edit {
            // The pane's debounce starts; the edited query has not run yet.
            self.scan.search_pending = true;
            self.scan.has_more = false;
        } else {
            self.scan.search_pending = false;
        }
        self.flush_replaced(cx);
        cx.emit(KeyListEvent::Busy);
    }

    // ------------------------------------------------------------------- invalidation and pause

    /// `invalidateScanRequests`: rolls a Fetch All publication back, ends Fetch All, moves both generation
    /// counters on, drops loading-more, clears the subtree operations and (when asked) refills the automatic
    /// budget. Returns the new generation. A rollback that changed the store is announced (`Replaced`) by
    /// the next method that has a context.
    pub fn invalidate(&mut self, reset_auto_budget: bool) -> u64 {
        if let Some(fa) = self.fetch_all.take() {
            // `rollbackFetchAllPublication` (`RKB:557-576`): the rows, and the cursor, `hasMore` and total of
            // before the Fetch All, in every phase (buffered pages already moved the cursor).
            if fa.phase != FetchPhase::Scanning {
                self.truncate_store(fa.rollback.store_len);
                self.pending_replaced = true;
            }
            self.scan.cursor = fa.rollback.cursor;
            self.scan.has_more = fa.rollback.has_more;
            self.scan.last_total = fa.rollback.last_total;
            self.pending_stats = true;
        }
        self.scan.fetching_all = false;
        self.scan.fetch_all_stop = true;
        self.scan.fetch_all_loaded = 0;
        let generation = self.gens.bump();
        self.scan.loading_more = false;
        self.scan.subtree.ops.clear();
        if reset_auto_budget {
            self.scan.budget = new_budget();
        }
        generation
    }

    fn flush_replaced(&mut self, cx: &mut Context<Self>) {
        self.flush_pending(true, cx);
    }

    /// Announces what an `invalidate` rollback changed: `Replaced` when the store shrank (unless the caller
    /// emits its own rebuild event) and the pre-fetch stats.
    fn flush_pending(&mut self, announce_replaced: bool, cx: &mut Context<Self>) {
        let replaced = std::mem::take(&mut self.pending_replaced);
        let stats = std::mem::take(&mut self.pending_stats);
        if replaced {
            self.scroll = None;
            if announce_replaced {
                cx.emit(KeyListEvent::Replaced);
            }
        }
        if stats {
            let stats = self.page_stats(Some(self.scan.last_total));
            cx.emit(KeyListEvent::Stats(stats));
        }
    }

    /// `invalidateFetchAllForStructuralMutation`.
    fn invalidate_for_structural_mutation(&mut self) {
        if self.scan.fetching_all || self.fetch_all.is_some() {
            self.invalidate(true);
        }
    }

    /// `pauseRedisBrowserBackgroundWork` (the tab is hidden). The generation moves on without refilling the
    /// automatic budget, loading flags clear, a pending debounce is dropped (and the reload deferred), and an
    /// unfinished Fetch All is discarded together with the loaded keys (`discardIncompleteFetchAll`), so
    /// resuming cannot skip keys that were never shown.
    pub fn pause(&mut self, cx: &mut Context<Self>) {
        let discard_incomplete_fetch_all = self.scan.fetching_all;
        self.scan.active = false;
        self.invalidate(false);
        self.scan.fetching_all = false;
        self.scan.fetch_all_stop = false;
        self.scan.fetch_all_loaded = 0;
        self.scan.loading = false;
        if self.scan.search_pending {
            self.scan.reload_on_resume = true;
        }
        self.scan.search_pending = false;
        if discard_incomplete_fetch_all {
            self.reset_loaded(cx);
        }
        self.flush_replaced(cx);
        cx.emit(KeyListEvent::Busy);
    }

    /// `onActivated`: reloads when a reload was deferred, or when the store is empty and no applied
    /// non-zero cursor is retained (a failed or interrupted load).
    pub fn resume(&mut self, cx: &mut Context<Self>) {
        self.scan.active = true;
        let has_retained_cursor = self.scan.has_more && self.scan.cursor != 0;
        if (self.scan.reload_on_resume || (self.store.is_empty() && !has_retained_cursor)) && !self.scan.loading {
            self.load_keys(cx);
        }
    }

    /// `resetLoadedKeys`: a scope change or a discarded Fetch All starts from nothing.
    pub fn reset_loaded(&mut self, cx: &mut Context<Self>) {
        self.invalidate(true);
        self.scan.fetching_all = false;
        self.scan.fetch_all_stop = false;
        self.scan.fetch_all_loaded = 0;
        self.store.clear();
        self.ttl_observed.clear();
        self.scan.subtree.reset_scan();
        self.scan.subtree.expanded.clear();
        self.scan.has_more = false;
        self.scan.last_total = 0;
        self.scroll = None;
        self.pending_replaced = false;
        self.pending_stats = false;
        cx.emit(KeyListEvent::Reset);
        cx.emit(KeyListEvent::Busy);
    }

    // --------------------------------------------------------------------------------- loading

    fn page_request(&self) -> PageRequest {
        PageRequest {
            connection_id: self.connection_id.clone(),
            db: self.db,
            cursor: self.scan.cursor,
            mode: self.search.mode,
            pattern: self.search.effective_pattern(),
            query: self.search.value_query(),
            page_size: self.settings.page_size,
            fuzzy: self.search.mode == SearchMode::Key && self.search.fuzzy,
        }
    }

    fn page_stats(&self, total: Option<u64>) -> KeyStats {
        KeyStats {
            loaded: if self.search.is_search() { None } else { Some(self.store.len() as u64) },
            total,
            total_delta: None,
        }
    }

    /// `loadKeys`: a fresh first page. Clears the store and every cursor; loading flags are set before the
    /// call goes out. `has_more` is kept until the page applies (a failed or interrupted load is retried on
    /// resume because the cursor is 0).
    pub fn load_keys(&mut self, cx: &mut Context<Self>) {
        if !self.scan.active {
            return;
        }
        self.scan.reload_on_resume = false;
        self.scan.search_pending = false;
        self.scan.cursor_expired = false;
        let generation = self.invalidate(true);
        self.scan.fetching_all = false;
        self.scan.fetch_all_stop = false;
        self.scan.fetch_all_loaded = 0;
        self.scan.loading = true;
        self.store.clear();
        self.ttl_observed.clear();
        self.scan.subtree.reset_scan();
        self.scan.cursor = 0;
        self.scan.last_total = 0;
        self.scroll = None;
        self.pending_replaced = false;
        self.pending_stats = false;
        cx.emit(KeyListEvent::Replaced);
        cx.emit(KeyListEvent::Busy);

        if self.search.is_value_mode() && self.search.value_query().is_empty() {
            self.scan.has_more = false;
            self.scan.loading = false;
            cx.emit(KeyListEvent::Busy);
            return;
        }
        let budget = self.search.is_fuzzy_key_search().then(|| self.scan.budget.clone());
        let gens = self.gens.clone();
        let fut = fetch_scan_page(self.backend.clone(), self.page_request(), budget, move || {
            gens.is_current(generation, None)
        });
        cx.spawn(async move |this, cx| {
            let result = fut.await;
            let _ = this.update(cx, |this, cx| this.finish_first_page(generation, result, cx));
        })
        .detach();
    }

    fn finish_first_page(&mut self, generation: u64, result: Result<RedisScanResult, String>, cx: &mut Context<Self>) {
        if !self.gens.is_current(generation, None) {
            return;
        }
        self.scan.loading = false;
        match result {
            Ok(page) => {
                self.apply_page(page, cx);
                cx.emit(KeyListEvent::Busy);
                self.maybe_auto_load_more(cx);
            }
            Err(message) => {
                cx.emit(KeyListEvent::Busy);
                cx.emit(KeyListEvent::Failed(message));
            }
        }
    }

    /// The user's "Load more": one page, uncapped by the automatic budget, then at most one pending
    /// expanded subtree continues. After a rejected cursor the next load starts over (`load_keys`).
    pub fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.scan.cursor_expired && self.scan.active {
            self.load_keys(cx);
            return;
        }
        self.load_more_inner(None, cx);
    }

    fn load_more_inner(&mut self, budget: Option<super::scan::Budget>, cx: &mut Context<Self>) {
        if !self.scan.active || !self.scan.has_more || self.scan.loading_more || self.scan.loading {
            return;
        }
        let generation = self.gens.scan();
        let op = self.gens.next_load_more();
        self.scan.loading_more = true;
        cx.emit(KeyListEvent::Busy);
        let auto = budget.is_some();
        let gens = self.gens.clone();
        let fut = fetch_scan_page(self.backend.clone(), self.page_request(), budget, move || {
            gens.is_current(generation, Some(op))
        });
        cx.spawn(async move |this, cx| {
            let result = fut.await;
            let _ = this.update(cx, |this, cx| this.finish_load_more(generation, op, auto, result, cx));
        })
        .detach();
    }

    fn finish_load_more(
        &mut self,
        generation: u64,
        op: u64,
        auto: bool,
        result: Result<RedisScanResult, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.gens.is_current(generation, Some(op)) {
            return;
        }
        self.scan.loading_more = false;
        match result {
            Ok(page) => {
                self.apply_page(page, cx);
                cx.emit(KeyListEvent::Busy);
                if !auto {
                    // Only a user Load more or a real scroll resumes a subtree; the automatic chain never
                    // grants a pending subtree another pass.
                    self.resume_subtree_from_state(cx);
                }
                self.maybe_auto_load_more(cx);
            }
            Err(message) => {
                if is_expired_cursor_error(&message) {
                    self.scan.cursor_expired = true;
                }
                cx.emit(KeyListEvent::Busy);
                cx.emit(KeyListEvent::Failed(message));
            }
        }
    }

    /// `appendScanResult`: merges a page into the store, moves the cursor, keeps the previous total when a
    /// continuation reports none, and emits the stats.
    fn apply_page(&mut self, page: RedisScanResult, cx: &mut Context<Self>) {
        let keys_empty = page.keys.is_empty();
        let range = self.store.append_unique(page.keys);
        self.observe_ttls(range.clone());
        self.scan.cursor = page.cursor;
        self.scan.has_more = page.cursor != 0;
        // DBSIZE is only called on the first batch page; continuations return 0. A truly empty database
        // returns cursor 0 with no keys and total 0, which is recorded.
        let record_total = page.total_keys > 0 || (page.cursor == 0 && keys_empty);
        if record_total {
            self.scan.last_total = page.total_keys;
        }
        self.scroll = None;
        let stats = self.page_stats(record_total.then_some(page.total_keys));
        if !range.is_empty() {
            cx.emit(KeyListEvent::Appended(range));
        }
        cx.emit(KeyListEvent::Stats(stats));
    }

    // -------------------------------------------------------------------------- automatic fill

    /// The pane reports the viewport (after a scroll, a resize, or after it rebuilt its rows).
    ///
    /// A changed `top` is a real scroll: it loads one more page, uncapped (`onRedisKeyScroll`), also in value
    /// and All modes. An unchanged `top` is a layout report: it runs the bounded automatic fill
    /// (`maybeAutoLoadMoreRedisKeys`, key mode only, at most 50 iterations per operation). The geometry is
    /// forgotten after every applied page, so the chain continues only while the pane keeps reporting a view
    /// that still is not full.
    pub fn on_scroll(&mut self, info: ScrollInfo, cx: &mut Context<Self>) {
        let scrolled = (info.top - self.last_scroll_top).abs() > f32::EPSILON;
        self.last_scroll_top = info.top;
        self.scroll = Some(info);
        if scrolled {
            if should_load_more(&self.scroll_state(info), LOAD_MORE_THRESHOLD_PX) {
                self.load_more_inner(None, cx);
            }
        } else {
            self.maybe_auto_load_more(cx);
        }
    }

    fn scroll_state(&self, scroll: ScrollInfo) -> InfiniteScrollState {
        InfiniteScrollState {
            enabled: self.settings.infinite_scroll,
            has_more: self.scan.has_more,
            busy: self.scan.busy(),
            loaded_keys: self.store.len(),
            max_keys: self.settings.max_keys,
            scroll,
        }
    }

    fn maybe_auto_load_more(&mut self, cx: &mut Context<Self>) {
        // Value and All pages load per-key metadata and values: a layout change must not turn a sparse query
        // into an implicit background scan.
        if self.search.is_value_mode() || self.scan.budget.get() <= 0 || self.scan.cursor_expired {
            return;
        }
        let Some(scroll) = self.scroll else { return };
        if should_load_more(&self.scroll_state(scroll), LOAD_MORE_THRESHOLD_PX) {
            let budget = self.scan.budget.clone();
            self.load_more_inner(Some(budget), cx);
        }
    }

    // ------------------------------------------------------------------------------- Fetch All

    /// `fetchAll`: refused while one runs or when nothing is left. Key mode pages are
    /// `scan_keys_batch(count = 50_000, max_iterations = 8, include_types = false)`, value and All modes one
    /// `scan_values` page each; the keys collect in a buffer (deduped against the store and the buffer) and
    /// commit to the store in 25,000-key chunks once the scan completes. Stop discards everything (R8).
    pub fn fetch_all(&mut self, cx: &mut Context<Self>) {
        if !self.scan.has_more || self.scan.fetching_all {
            return;
        }
        let generation = self.gens.scan();
        self.fetch_all = Some(FetchAll {
            rollback: Rollback {
                cursor: self.scan.cursor,
                has_more: self.scan.has_more,
                last_total: self.scan.last_total,
                store_len: self.store.len(),
            },
            phase: FetchPhase::Scanning,
        });
        self.scan.fetching_all = true;
        self.scan.fetch_all_stop = false;
        self.scan.fetch_all_loaded = self.store.len();
        cx.emit(KeyListEvent::Busy);

        cx.spawn(async move |this, cx| {
            let mut buffer: Vec<RedisKeyInfo> = Vec::new();
            let mut buffered: HashSet<String> = HashSet::new();
            let mut error: Option<String> = None;
            loop {
                let Ok(call) = this.update(cx, |this, _| {
                    if this.gens.scan() != generation || this.scan.fetch_all_stop || !this.scan.has_more {
                        None
                    } else {
                        Some(this.fetch_all_call())
                    }
                }) else {
                    return;
                };
                let Some(call) = call else { break };
                let result = call.await;
                let Ok(flow) = this.update(cx, |this, cx| {
                    if this.gens.scan() != generation {
                        return FetchFlow::Abandoned;
                    }
                    if this.scan.fetch_all_stop {
                        return FetchFlow::Finish;
                    }
                    match result {
                        Ok(page) => {
                            this.buffer_fetch_all_page(page, &mut buffer, &mut buffered, cx);
                            FetchFlow::Continue
                        }
                        Err(message) => {
                            error = Some(message);
                            FetchFlow::Finish
                        }
                    }
                }) else {
                    return;
                };
                match flow {
                    FetchFlow::Continue => {}
                    FetchFlow::Finish => break,
                    FetchFlow::Abandoned => return,
                }
            }
            let _ = this.update(cx, |this, cx| this.finish_fetch_all_scan(generation, buffer, error, cx));
        })
        .detach();
    }

    fn fetch_all_call(&self) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        if self.search.is_value_mode() {
            self.backend.scan_values(ScanValues {
                connection_id: self.connection_id.clone(),
                db: self.db,
                cursor: self.scan.cursor,
                pattern: "*".to_string(),
                query: self.search.value_query(),
                include_key_matches: self.search.mode == SearchMode::All,
                count: self.settings.page_size,
            })
        } else {
            self.backend.scan_keys_batch(ScanKeys {
                connection_id: self.connection_id.clone(),
                db: self.db,
                cursor: self.scan.cursor,
                pattern: self.search.effective_pattern(),
                count: FETCH_ALL_SCAN_COUNT,
                max_iterations: FETCH_ALL_BATCH_ITERATIONS,
                include_types: false,
            })
        }
    }

    /// `bufferFetchAllScanResult`.
    fn buffer_fetch_all_page(
        &mut self,
        page: RedisScanResult,
        buffer: &mut Vec<RedisKeyInfo>,
        buffered: &mut HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        let keys_empty = page.keys.is_empty();
        for key in page.keys {
            if self.store.contains(&key.key_raw) || buffered.contains(&key.key_raw) {
                continue;
            }
            buffered.insert(key.key_raw.clone());
            buffer.push(key);
        }
        self.scan.cursor = page.cursor;
        self.scan.has_more = page.cursor != 0;
        let record_total = page.total_keys > 0 || (page.cursor == 0 && keys_empty);
        if record_total {
            self.scan.last_total = page.total_keys;
        }
        self.scan.fetch_all_loaded = self.store.len() + buffer.len();
        let loaded = if self.search.is_search() { None } else { Some((self.store.len() + buffer.len()) as u64) };
        cx.emit(KeyListEvent::Stats(KeyStats {
            loaded,
            total: record_total.then_some(page.total_keys),
            total_delta: None,
        }));
        cx.emit(KeyListEvent::Busy);
    }

    fn finish_fetch_all_scan(
        &mut self,
        generation: u64,
        buffer: Vec<RedisKeyInfo>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.gens.scan() != generation {
            return;
        }
        if self.scan.fetch_all_stop {
            self.rollback_fetch_all(cx);
            return;
        }
        self.drop_load_more();
        if let Some(message) = error {
            cx.emit(KeyListEvent::Failed(message));
        }
        if buffer.is_empty() {
            self.fetch_all = None;
            self.scan.fetching_all = false;
            self.scan.fetch_all_loaded = 0;
            cx.emit(KeyListEvent::Busy);
            return;
        }
        if let Some(fa) = self.fetch_all.as_mut() {
            fa.phase = FetchPhase::Publishing;
        }
        cx.spawn(async move |this, cx| {
            let mut keys = buffer.into_iter();
            loop {
                let chunk: Vec<RedisKeyInfo> = keys.by_ref().take(FETCH_ALL_PUBLISH_CHUNK_SIZE).collect();
                if chunk.is_empty() {
                    break;
                }
                let Ok(go) = this.update(cx, |this, cx| {
                    if this.gens.scan() != generation {
                        return false;
                    }
                    if this.scan.fetch_all_stop {
                        this.rollback_fetch_all(cx);
                        return false;
                    }
                    let range = this.store.append_unique(chunk);
                    this.observe_ttls(range);
                    true
                }) else {
                    return;
                };
                if !go {
                    return;
                }
                yield_now().await;
            }
            let _ = this.update(cx, |this, cx| this.publication_committed(generation, cx));
        })
        .detach();
    }

    fn publication_committed(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.gens.scan() != generation || self.fetch_all.is_none() {
            return;
        }
        if self.scan.fetch_all_stop {
            self.rollback_fetch_all(cx);
            return;
        }
        let Some(fa) = self.fetch_all.as_mut() else { return };
        fa.phase = FetchPhase::Ready;
        let appended = fa.rollback.store_len as u32..self.store.len() as u32;
        self.scroll = None;
        cx.emit(KeyListEvent::PublicationReady { generation, appended });
    }

    /// The pane built its rows from the published keys: Fetch All is over.
    pub fn finish_publication(&mut self, generation: u64, cx: &mut Context<Self>) {
        let ready = matches!(&self.fetch_all, Some(fa) if fa.phase == FetchPhase::Ready);
        if !ready || self.gens.scan() != generation {
            return;
        }
        self.fetch_all = None;
        self.scan.fetching_all = false;
        self.scan.fetch_all_stop = false;
        self.scan.fetch_all_loaded = 0;
        cx.emit(KeyListEvent::Busy);
    }

    /// Stop (R8): nothing the Fetch All fetched stays. The in-flight page is awaited and dropped by its task,
    /// the buffer is discarded, and the cursor, `has_more` and total of before the Fetch All are restored. A
    /// Stop while the buffer is being committed truncates the store back; after `PublicationReady` it does so
    /// at once.
    pub fn stop_fetch_all(&mut self, cx: &mut Context<Self>) {
        if !self.scan.fetching_all {
            return;
        }
        self.scan.fetch_all_stop = true;
        if matches!(&self.fetch_all, Some(fa) if fa.phase == FetchPhase::Ready) {
            self.rollback_fetch_all(cx);
        }
    }

    /// A Load more and a Fetch All share the cursor, so a Load more that was sent from the cursor a Fetch All
    /// had advanced must not apply once the Fetch All is over (Stop or done): its keys would sit past ones never
    /// shown, and its cursor would undo the restored one. Vue has the same gap (`loadMore` only guards
    /// `hasMore`/`loadingMore`, `RKB:1077`), so this is a safer extension (parity-gaps). The answer is dropped
    /// by its operation id.
    fn drop_load_more(&mut self) {
        self.gens.next_load_more();
        self.scan.loading_more = false;
    }

    /// Restores the state of before the Fetch All and re-emits its stats.
    fn rollback_fetch_all(&mut self, cx: &mut Context<Self>) {
        let Some(fa) = self.fetch_all.take() else { return };
        self.drop_load_more();
        let changed = self.store.len() != fa.rollback.store_len;
        self.truncate_store(fa.rollback.store_len);
        self.scan.cursor = fa.rollback.cursor;
        self.scan.has_more = fa.rollback.has_more;
        self.scan.last_total = fa.rollback.last_total;
        self.scan.fetching_all = false;
        self.scan.fetch_all_stop = false;
        self.scan.fetch_all_loaded = 0;
        if changed {
            self.scroll = None;
            cx.emit(KeyListEvent::Replaced);
        }
        let stats = self.page_stats(Some(fa.rollback.last_total));
        cx.emit(KeyListEvent::Stats(stats));
        cx.emit(KeyListEvent::Busy);
    }

    fn truncate_store(&mut self, len: usize) {
        for rec in self.store.records().iter().skip(len) {
            self.ttl_observed.remove(&rec.key_raw);
        }
        self.store.truncate(len);
    }

    // ------------------------------------------------------------------------ subtree fill

    /// The pane's expansion state of a group (state only). A collapse stops a running fill after its
    /// in-flight page, which still applies and keeps its cursor.
    pub fn set_group_expanded(&mut self, group_id: &str, expanded: bool) {
        if expanded {
            self.scan.subtree.expanded.insert(group_id.to_string());
        } else {
            self.scan.subtree.expanded.remove(group_id);
        }
    }

    /// `shouldFillGroupSubtree`: only while the main scan is open, outside searches and Fetch All.
    fn should_fill_group_subtree(&self) -> bool {
        self.scan.has_more && !self.search.is_search() && !self.scan.fetching_all
    }

    /// `fillGroupSubtree` on expand (`RKB:1432-1488`): the group's own cursor (resumed from the saved one),
    /// the pattern `group_subtree_pattern(path, separator)`, `min(8, left)` iterations of at most 50 per
    /// pass, stopping at 500 newly merged keys, at the global `max_keys`, on collapse, on Fetch All and on a
    /// stale operation. A finished group (cursor 0) is never refilled; an interrupted pass keeps the last
    /// applied cursor; an error toasts (`Failed`) and keeps it.
    pub fn fill_group_subtree(
        &mut self,
        group_id: &str,
        path: Vec<String>,
        is_expanded: &dyn Fn(&str) -> bool,
        cx: &mut Context<Self>,
    ) {
        if !is_expanded(group_id) || !self.should_fill_group_subtree() {
            return;
        }
        self.scan.subtree.expanded.insert(group_id.to_string());
        if self.scan.subtree.filled.contains(group_id) || self.scan.subtree.ops.contains_key(group_id) {
            return;
        }
        let generation = self.gens.scan();
        let op = self.scan.subtree.begin(group_id);
        let id = group_id.to_string();
        let pattern = group_subtree_pattern(&path, &self.settings.separator);
        let backend = self.backend.clone();
        let (connection_id, db, page_size) = (self.connection_id.clone(), self.db, self.settings.page_size);
        let start_cursor = self.scan.subtree.cursor_of(group_id).unwrap_or(0);

        cx.spawn(async move |this, cx| {
            let mut cursor = start_cursor;
            let mut merged = 0usize;
            let mut iterations_left = SUBTREE_FILL_MAX_SCAN_ITERATIONS;
            let mut failure: Option<String> = None;
            let mut done = false;
            loop {
                let Ok(go) = this.update(cx, |this, _| {
                    this.gens.scan() == generation
                        && this.scan.subtree.owns(&id, op)
                        && this.scan.subtree.expanded.contains(&id)
                        && !this.scan.fetching_all
                        && iterations_left > 0
                        && this.store.len() < this.settings.max_keys
                        && merged < SUBTREE_FILL_MAX_NEW_KEYS
                }) else {
                    return;
                };
                if !go {
                    break;
                }
                let iterations = SUBTREE_SCAN_ITERATIONS_PER_CALL.min(iterations_left);
                let result = backend
                    .scan_keys_batch(ScanKeys {
                        connection_id: connection_id.clone(),
                        db,
                        cursor,
                        pattern: pattern.clone(),
                        count: page_size,
                        max_iterations: iterations,
                        include_types: true,
                    })
                    .await;
                iterations_left -= iterations;
                let page = match result {
                    Ok(page) => page,
                    Err(message) => {
                        failure = Some(message);
                        break;
                    }
                };
                let Ok(flow) = this.update(cx, |this, cx| {
                    if this.gens.scan() != generation || !this.scan.subtree.owns(&id, op) {
                        return SubtreeFlow::Stale;
                    }
                    merged += this.merge_scanned_keys(page.keys, cx);
                    cursor = page.cursor;
                    if cursor == 0 {
                        this.scan.subtree.clear_cursor(&id);
                        this.scan.subtree.filled.insert(id.clone());
                        SubtreeFlow::Done
                    } else {
                        // The last applied cursor stays available while the next request is in flight.
                        this.scan.subtree.set_cursor(&id, &path, cursor);
                        SubtreeFlow::Continue
                    }
                }) else {
                    return;
                };
                match flow {
                    SubtreeFlow::Stale => return,
                    SubtreeFlow::Done => {
                        done = true;
                        break;
                    }
                    SubtreeFlow::Continue => {}
                }
            }
            let _ = this.update(cx, |this, cx| {
                if this.gens.scan() != generation || !this.scan.subtree.owns(&id, op) {
                    return;
                }
                if !done {
                    this.scan.subtree.set_cursor(&id, &path, cursor);
                }
                if let Some(message) = failure {
                    cx.emit(KeyListEvent::Failed(message));
                }
                // Let another pending group take the next continuation.
                this.scan.subtree.rotate(&id);
                this.scan.subtree.ops.remove(&id);
            });
        })
        .detach();
    }

    /// `mergeScannedKeys`: unique keys appended, TTLs observed, loaded stat emitted (no total).
    fn merge_scanned_keys(&mut self, keys: Vec<RedisKeyInfo>, cx: &mut Context<Self>) -> usize {
        let range = self.store.append_unique(keys);
        let count = range.len();
        if count == 0 {
            return 0;
        }
        self.observe_ttls(range.clone());
        self.scroll = None;
        let loaded = if self.search.is_search() { None } else { Some(self.store.len() as u64) };
        cx.emit(KeyListEvent::Appended(range));
        cx.emit(KeyListEvent::Stats(KeyStats { loaded, total: None, total_delta: None }));
        count
    }

    /// `resumePendingGroupSubtrees`: the first pending group that is expanded and idle continues from its
    /// saved cursor; at most one per call, rotating through the groups.
    pub fn resume_pending_subtrees(&mut self, expanded: &dyn Fn(&str) -> bool, cx: &mut Context<Self>) {
        if !self.should_fill_group_subtree() {
            return;
        }
        let candidate = self
            .scan
            .subtree
            .pending
            .iter()
            .find(|p| !self.scan.subtree.ops.contains_key(&p.group_id) && expanded(&p.group_id))
            .cloned();
        if let Some(p) = candidate {
            self.fill_group_subtree(&p.group_id, p.path, expanded, cx);
        }
    }

    fn resume_subtree_from_state(&mut self, cx: &mut Context<Self>) {
        if !self.should_fill_group_subtree() {
            return;
        }
        if let Some(p) = self.scan.subtree.next_resumable() {
            self.fill_group_subtree(&p.group_id, p.path, &|_| true, cx);
        }
    }

    // ---------------------------------------------------------------------------------- TTLs

    fn observe_ttls(&mut self, range: Range<u32>) {
        let now = (self.clock)();
        for ix in range {
            let rec = self.store.record(ix);
            if rec.ttl > 0 {
                self.ttl_observed.insert(rec.key_raw.clone(), now);
            }
        }
    }

    /// `recordKeyTtlObservedAt`.
    fn observe_record(&mut self, raw: &RawKey, ttl: i64) {
        if ttl > 0 {
            let now = (self.clock)();
            self.ttl_observed.insert(raw.clone(), now);
        } else {
            self.ttl_observed.remove(raw);
        }
    }

    /// `redisRowDisplayTtl`: a positive TTL counts down locally from its observation; -1 and -2 pass through.
    pub fn display_ttl(&self, rec: &KeyRecord, now_ms: i64) -> i64 {
        if rec.ttl <= 0 {
            return rec.ttl;
        }
        let observed = self.ttl_observed.get(&rec.key_raw).copied().unwrap_or(now_ms);
        ttl_countdown_value(rec.ttl, observed, now_ms)
    }

    /// Whether any key needs the one-second countdown (`positiveTtlKeyRaws.size > 0`).
    pub fn has_ttl_countdown(&self) -> bool {
        !self.ttl_observed.is_empty()
    }

    // ------------------------------------------------------------------------------- mutations

    fn stats_with_delta(&self, delta: i64) -> KeyStats {
        KeyStats {
            loaded: if self.search.is_search() { None } else { Some(self.store.len() as u64) },
            total: None,
            total_delta: Some(delta),
        }
    }

    /// `removeKnownKey`: the key leaves the store; the total drops by one.
    pub fn remove_key(&mut self, raw: &str, cx: &mut Context<Self>) {
        if !self.store.contains(raw) {
            return;
        }
        self.invalidate_for_structural_mutation();
        self.flush_pending(false, cx);
        self.ttl_observed.remove(raw);
        self.store.remove(raw);
        self.scroll = None;
        cx.emit(KeyListEvent::Removed);
        cx.emit(KeyListEvent::Stats(self.stats_with_delta(-1)));
        cx.emit(KeyListEvent::Busy);
    }

    /// The loaded keys of a finished delete leave the store at once; the total drops by how many there were.
    pub fn remove_many(&mut self, raws: &[RawKey], cx: &mut Context<Self>) {
        self.remove_with_delta(raws, None, cx);
    }

    /// `deleteKeyRaws` (`RKB:1768-1789`): the loaded keys leave the store and the total drops by what the
    /// server deleted (`totalDelta: -deletedCount`), not by how many of them were loaded.
    pub fn remove_deleted(&mut self, raws: &[RawKey], deleted: u64, cx: &mut Context<Self>) {
        self.remove_with_delta(raws, Some(-(deleted as i64)), cx);
    }

    fn remove_with_delta(&mut self, raws: &[RawKey], delta: Option<i64>, cx: &mut Context<Self>) {
        self.invalidate_for_structural_mutation();
        self.flush_pending(false, cx);
        for raw in raws {
            self.ttl_observed.remove(raw);
        }
        let removed = self.store.remove_many(raws);
        self.scroll = None;
        cx.emit(KeyListEvent::Removed);
        cx.emit(KeyListEvent::Stats(self.stats_with_delta(delta.unwrap_or(-(removed as i64)))));
        cx.emit(KeyListEvent::Busy);
    }

    /// The reload after a failed mutation (`RKB:1790-1792`): now when the tab is shown, else when it is shown
    /// again (`reloadKeysOnActivation`).
    pub fn request_reload(&mut self, cx: &mut Context<Self>) {
        if self.scan.active {
            self.load_keys(cx);
        } else {
            self.scan.reload_on_resume = true;
        }
    }

    /// `applyBatchExpiryMetadata` for the keys a batch confirmed (`RKB:1840-1863`): `Some(ttl)` is the TTL every
    /// key now has (`-1` for no expiry; the countdown restarts), `None` means Redis deleted them (an EXPIREAT in
    /// the past) and they leave the list. One event for the whole batch.
    pub fn apply_batch_ttl(&mut self, raws: &[RawKey], ttl: Option<i64>, cx: &mut Context<Self>) {
        let Some(ttl) = ttl else {
            self.remove_many(raws, cx);
            return;
        };
        let (mut touched, mut membership_changed) = (false, false);
        for raw in raws {
            let Some(mut rec) = self.store.get(raw).cloned() else { continue };
            membership_changed |= (rec.ttl == -1) != (ttl == -1);
            rec.ttl = ttl;
            if self.store.update_metadata(rec) {
                self.observe_record(raw, ttl);
                touched = true;
            }
        }
        if touched {
            cx.emit(KeyListEvent::MetadataChanged { membership_changed });
        }
    }

    /// `onKeyRenamed`: in a search, or for a key that is not loaded, the list reloads; otherwise the slot
    /// changes identity in place and keeps its TTL observation, so the countdown continues.
    pub fn rename_key(&mut self, old: &str, new: RawKey, display: Arc<str>, cx: &mut Context<Self>) {
        if self.search.is_search() {
            self.load_keys(cx);
            return;
        }
        self.invalidate_for_structural_mutation();
        // A rolled-back publication shrank the store: the pane rebuilds before the slot is renamed.
        self.flush_replaced(cx);
        let observed = self.ttl_observed.remove(old);
        if !self.store.rename(old, new.clone(), display) {
            if let Some(at) = observed {
                self.ttl_observed.insert(Arc::from(old), at);
            }
            self.load_keys(cx);
            return;
        }
        if let Some(at) = observed {
            self.ttl_observed.insert(new.clone(), at);
        }
        cx.emit(KeyListEvent::KeyRenamed { old: Arc::from(old), new });
        cx.emit(KeyListEvent::Renamed);
        cx.emit(KeyListEvent::Busy);
    }

    /// `onKeyLoaded`: the detail pane wrote fresh type, TTL, size and preview back. A `none` key is gone and
    /// is removed. Returns whether the key was in the store. A change of no-expiry membership is flagged.
    pub fn apply_key_metadata(&mut self, rec: KeyRecord, cx: &mut Context<Self>) -> bool {
        if rec.key_type.as_ref() == "none" {
            let present = self.store.contains(&rec.key_raw);
            self.remove_key(&rec.key_raw, cx);
            return present;
        }
        let previous = self.store.get(&rec.key_raw).map(|r| r.ttl).unwrap_or(-2);
        let (raw, ttl) = (rec.key_raw.clone(), rec.ttl);
        if !self.store.update_metadata(rec) {
            return false;
        }
        self.observe_record(&raw, ttl);
        let membership_changed = (previous == -1) != (ttl == -1);
        cx.emit(KeyListEvent::MetadataChanged { membership_changed });
        true
    }

    /// `upsertCreatedKey`: a new key goes first, an existing one is replaced in place; the total rises by one
    /// for a new key.
    pub fn upsert_created(&mut self, rec: KeyRecord, cx: &mut Context<Self>) {
        self.invalidate_for_structural_mutation();
        self.flush_pending(false, cx);
        self.observe_record(&rec.key_raw, rec.ttl);
        let existing = self.store.contains(&rec.key_raw);
        if existing {
            self.store.replace(rec);
        } else {
            self.store.insert_front(rec);
        }
        self.scroll = None;
        cx.emit(KeyListEvent::Upserted);
        cx.emit(KeyListEvent::Stats(self.stats_with_delta(if existing { 0 } else { 1 })));
        cx.emit(KeyListEvent::Busy);
    }
}
