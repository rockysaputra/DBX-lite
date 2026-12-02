//! The Redis key list model (P5.2 Task 4): the pure helpers replay `fixtures/redis-parity.json`
//! (scripts/gpui/redis-parity.mjs), and the `KeyList` entity runs against a fake `RedisKeyBackend` that
//! records every call and answers from a handler, immediately or through a oneshot channel (no sleeps).
//!
//! Vue: `RedisKeyBrowser.vue:866-1650`, `:2841-3012`, `RedisKeyBrowser.{infiniteScroll,subtreeFill,expiry}.spec.ts`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use dbx_app::redis::{RedisKeyInfo, RedisKeysExpiryResult, RedisScanResult, RedisValue};
use dbx_gpui::redis::backend::{KeyWrite, RedisKeyBackend, ScanKeys, ScanValues};
use dbx_gpui::redis::bus::KeyStats;
use dbx_gpui::redis::keylist::pattern::{
    escape_glob_text, fuzzy_search_scan_budget, group_subtree_pattern, key_search_pattern,
};
use dbx_gpui::redis::keylist::scan::{PageRequest, PendingSubtree};
use dbx_gpui::redis::keylist::{
    chunk_key_raws, display_ttl, format_ttl, key_raw_to_text, key_text_to_display, key_text_to_raw, should_load_more,
    ttl_badge_text, ttl_badge_tone, ttl_countdown_value, ttl_for_expiry_edit, InfiniteScrollState, KeyList,
    KeyListEvent, KeyListSettings, KeyRecord, KeyStore, RawKey, SearchMode, SearchSpec, TtlTone,
    KEY_MUTATION_BATCH_SIZE,
};
use dbx_gpui::widgets::virtual_list::ScrollInfo;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/redis-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("redis-parity.json")
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a Vec<Value> {
    v[key].as_array().unwrap_or_else(|| panic!("fixture section {key}"))
}

fn text(v: &Value) -> &str {
    v.as_str().expect("string")
}

// ------------------------------------------------------------------------------------ pure replay

/// `Number.isFinite(x) ? Math.max(0, Math.floor(x)) : 0` as the u64 the Rust budget takes.
fn js_total_keys(v: &Value) -> u64 {
    match v.as_f64() {
        Some(n) => n.floor().max(0.0) as u64,
        None => 0,
    }
}

#[test]
fn pattern_cases_replay_fixture() {
    let f = fixture();
    let p = &f["keyPattern"];
    let mut replayed = 0;
    for case in arr(p, "escape") {
        assert_eq!(escape_glob_text(text(&case["args"][0])), text(&case["result"]), "{case}");
        replayed += 1;
    }
    for case in arr(p, "search") {
        assert_eq!(
            key_search_pattern(text(&case["args"][0]), case["args"][1].as_bool().unwrap()),
            text(&case["result"]),
            "{case}"
        );
        replayed += 1;
    }
    for case in arr(p, "subtree") {
        let segments: Vec<String> = case["args"][0].as_array().unwrap().iter().map(|s| text(s).to_string()).collect();
        assert_eq!(group_subtree_pattern(&segments, text(&case["args"][1])), text(&case["result"]), "{case}");
        replayed += 1;
    }
    for case in
        arr(p, "budget").iter().chain(arr(p, "harvest").iter().filter(|c| c["fn"] == "redisFuzzySearchScanBudget"))
    {
        assert_eq!(
            fuzzy_search_scan_budget(js_total_keys(&case["args"][0])),
            case["result"].as_u64().unwrap(),
            "{case}"
        );
        replayed += 1;
    }
    assert!(replayed >= 60, "replayed {replayed}");
    let c = &p["constants"];
    assert_eq!(c["budget"].as_u64(), Some(dbx_gpui::redis::keylist::KEY_SEARCH_SCAN_COUNT_BUDGET));
    assert_eq!(c["max"].as_u64(), Some(dbx_gpui::redis::keylist::FUZZY_SEARCH_SCAN_COUNT_MAX));
    assert_eq!(c["pageDefault"].as_u64(), Some(dbx_gpui::redis::keylist::SCAN_PAGE_SIZE_DEFAULT as u64));
    assert_eq!(c["pageMin"].as_u64(), Some(dbx_gpui::redis::keylist::SCAN_PAGE_SIZE_MIN as u64));
    assert_eq!(c["pageMax"].as_u64(), Some(dbx_gpui::redis::keylist::SCAN_PAGE_SIZE_MAX as u64));
    let options: Vec<u64> = c["pageOptions"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert_eq!(options, dbx_gpui::redis::keylist::SCAN_PAGE_SIZE_OPTIONS.iter().map(|v| *v as u64).collect::<Vec<_>>());
}

fn info(raw: &str) -> RedisKeyInfo {
    RedisKeyInfo {
        key_display: raw.to_string(),
        key_raw: raw.to_string(),
        key_type: "string".into(),
        ttl: -1,
        size: 0,
        value_preview: String::new(),
    }
}

#[test]
fn batch_cases_replay_fixture() {
    let f = fixture();
    let b = &f["batch"];
    assert_eq!(b["size"].as_u64(), Some(KEY_MUTATION_BATCH_SIZE as u64));
    for case in arr(b, "chunks") {
        let count = case["count"].as_u64().unwrap() as usize;
        let size = case["size"].as_u64().map_or(KEY_MUTATION_BATCH_SIZE, |s| s as usize);
        let keys: Vec<RawKey> = (0..count).map(|i| RawKey::from(format!("k{i}"))).collect();
        let chunks: Vec<&[RawKey]> = chunk_key_raws(&keys, size).collect();
        let lengths: Vec<u64> = chunks.iter().map(|c| c.len() as u64).collect();
        let expected: Vec<u64> = case["lengths"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
        assert_eq!(lengths, expected, "{case}");
        let firsts: Vec<&str> = chunks.iter().map(|c| c[0].as_ref()).collect();
        let expected_firsts: Vec<&str> = case["firsts"].as_array().unwrap().iter().map(text).collect();
        assert_eq!(firsts, expected_firsts, "{case}");
    }
    for case in arr(b, "unique") {
        let mut store = KeyStore::new();
        store.append_unique(case["loaded"].as_array().unwrap().iter().map(|r| info(text(r))).collect());
        let range = store.append_unique(case["keys"].as_array().unwrap().iter().map(|r| info(text(r))).collect());
        let appended: Vec<&str> = range.map(|ix| store.record(ix).key_raw.as_ref()).collect();
        let expected: Vec<&str> = case["unique"].as_array().unwrap().iter().map(text).collect();
        assert_eq!(appended, expected, "{case}");
        let mut all: Vec<&str> = store.records().iter().map(|r| r.key_raw.as_ref()).collect();
        all.sort_unstable();
        let after: Vec<&str> = case["loadedAfter"].as_array().unwrap().iter().map(text).collect();
        assert_eq!(all, after, "{case}");
    }
}

fn scroll_state(v: &Value) -> InfiniteScrollState {
    InfiniteScrollState {
        enabled: v["enabled"].as_bool().unwrap(),
        has_more: v["hasMore"].as_bool().unwrap(),
        busy: v["busy"].as_bool().unwrap(),
        loaded_keys: v["loadedKeys"].as_u64().unwrap() as usize,
        max_keys: v["maxKeys"].as_u64().unwrap() as usize,
        scroll: ScrollInfo {
            top: v["scrollTop"].as_f64().unwrap() as f32,
            viewport_h: v["clientHeight"].as_f64().unwrap() as f32,
            content_h: v["scrollHeight"].as_f64().unwrap() as f32,
        },
    }
}

#[test]
fn infinite_scroll_cases_replay_fixture() {
    let f = fixture();
    let s = &f["infiniteScroll"];
    let mut replayed = 0;
    for case in arr(s, "harvest").iter().chain(arr(s, "cases")) {
        let threshold = case["args"].get(1).and_then(Value::as_f64).unwrap_or(100.0) as f32;
        assert_eq!(
            should_load_more(&scroll_state(&case["args"][0]), threshold),
            case["result"].as_bool().unwrap(),
            "{case}"
        );
        replayed += 1;
    }
    assert!(replayed >= 30, "replayed {replayed}");
}

fn t_stub(key: &str, count: i64) -> String {
    match key {
        "redis.ttlDay" | "redis.ttlHour" | "redis.ttlMinute" | "redis.ttlSecond" => format!("{key}:{count}"),
        _ => key.to_string(),
    }
}

#[test]
fn ttl_cases_replay_fixture() {
    let f = fixture();
    let t = &f["ttl"];
    let int = |v: &Value| v.as_i64().unwrap();
    for case in
        arr(t, "countdown").iter().chain(arr(t, "harvest").iter().filter(|c| c["fn"] == "computeTtlCountdownValue"))
    {
        let a = &case["args"];
        assert_eq!(ttl_countdown_value(int(&a[0]), int(&a[1]), int(&a[2])), int(&case["result"]), "{case}");
    }
    for case in arr(t, "display").iter().chain(arr(t, "harvest").iter().filter(|c| c["fn"] == "computeDisplayTtl")) {
        assert_eq!(display_ttl(int(&case["args"][0]), int(&case["args"][1])), int(&case["result"]), "{case}");
    }
    for case in
        arr(t, "expiryEdit").iter().chain(arr(t, "harvest").iter().filter(|c| c["fn"] == "computeTtlForExpiryEdit"))
    {
        assert_eq!(ttl_for_expiry_edit(int(&case["args"][0]), int(&case["args"][1])), int(&case["result"]), "{case}");
    }
    assert_eq!(arr(t, "format").len(), 30);
    for case in arr(t, "format") {
        let got = format_ttl(int(&case["args"][0]), &t_stub);
        assert_eq!(got.as_deref(), case["result"].as_str(), "{case}");
    }
    for case in arr(t, "badge") {
        let (ttl, display) = (int(&case["ttl"]), int(&case["display"]));
        assert_eq!(ttl_badge_text(ttl, display, &t_stub).as_deref(), case["text"].as_str(), "{case}");
        let tone = match ttl_badge_tone(ttl, display) {
            TtlTone::NoExpiry => "noExpiry",
            TtlTone::Soon => "soon",
            TtlTone::Normal => "normal",
        };
        assert_eq!(tone, text(&case["tone"]), "{case}");
    }
}

fn record(raw: &str, ttl: i64) -> KeyRecord {
    KeyRecord {
        key_raw: RawKey::from(raw),
        display: Arc::from(raw),
        key_type: Arc::from("string"),
        ttl,
        size: 0,
        preview: Arc::from(""),
    }
}

#[test]
fn store_shares_one_allocation_per_key() {
    let mut store = KeyStore::new();
    store.append_unique((0..1000).map(|i| info(&format!("key{i}"))).collect());
    assert_eq!(store.len(), 1000);
    for ix in [0u32, 1, 500, 999] {
        // The record and the map key are clones of one `Arc`.
        assert_eq!(Arc::strong_count(&store.record(ix).key_raw), 2);
    }
    // One shared type string for every record.
    assert!(Arc::ptr_eq(&store.record(0).key_type, &store.record(999).key_type));
}

#[test]
fn append_unique_drops_duplicates() {
    let mut store = KeyStore::new();
    assert_eq!(store.append_unique(vec![info("a"), info("b"), info("a")]), 0..2);
    assert_eq!(store.append_unique(vec![info("b"), info("c")]), 2..3);
    assert_eq!(store.append_unique(vec![info("a")]), 3..3);
    assert_eq!(store.len(), 3);
    assert_eq!(store.index_of("c"), Some(2));
}

#[test]
fn non_utf8_key_keeps_raw_identity() {
    let mut store = KeyStore::new();
    // Bytes FF 00: not valid UTF-8; the display text is `\xFF`, and a different key may display the same.
    let mut binary = info("/wA=");
    binary.key_display = "\\xFF".into();
    let mut lookalike = info("XHhGRg==");
    lookalike.key_display = "\\xFF".into();
    store.append_unique(vec![binary, lookalike]);
    assert_eq!(store.len(), 2, "identity is the raw, never the display");
    assert_eq!(store.get("/wA=").unwrap().display.as_ref(), "\\xFF");
    assert_eq!(key_raw_to_text("/wA="), None);
    assert!(store.remove("/wA="));
    assert!(store.get("XHhGRg==").is_some());
    assert_eq!(store.index_of("XHhGRg=="), Some(0));
}

#[test]
fn key_text_raw_helpers_roundtrip() {
    for text in ["a:b", "", "é", "日本語:key", "back\\slash", "nul\u{0}byte", "emoji 😀"] {
        let raw = key_text_to_raw(text);
        assert_eq!(key_raw_to_text(&raw).as_deref(), Some(text));
    }
    assert_eq!(key_text_to_raw("a:b").as_ref(), "YTpi");
    assert_eq!(key_raw_to_text("!!not base64!!"), None);
    assert_eq!(key_text_to_display("a\\b\\\\c"), "a\\\\b\\\\\\\\c");
    assert_eq!(key_text_to_display("plain"), "plain");
}

#[test]
fn store_rename_keeps_slot() {
    let mut store = KeyStore::new();
    store.append_unique(vec![info("a"), info("b"), info("c")]);
    assert!(store.rename("b", RawKey::from("bb"), Arc::from("bb-display")));
    assert_eq!(store.index_of("bb"), Some(1));
    assert_eq!(store.index_of("b"), None);
    assert_eq!(store.record(1).display.as_ref(), "bb-display");
    assert!(!store.rename("missing", RawKey::from("x"), Arc::from("x")));
    assert!(!store.rename("a", RawKey::from("c"), Arc::from("c")), "a rename never overwrites another key");
    assert_eq!(store.len(), 3);
    // Removing shifts later slots, metadata updates keep them.
    assert!(store.remove("a"));
    assert_eq!(store.index_of("c"), Some(1));
    assert!(store.update_metadata(record("c", 60)));
    assert_eq!(store.get("c").unwrap().ttl, 60);
    assert!(!store.update_metadata(record("zzz", 60)));
}

#[test]
fn search_spec_effective_pattern() {
    let spec = |mode, text: &str, fuzzy| SearchSpec { mode, text: text.to_string(), fuzzy };
    assert_eq!(spec(SearchMode::Key, "  ", false).effective_pattern(), "*");
    assert!(!spec(SearchMode::Key, "  ", false).is_search());
    assert_eq!(spec(SearchMode::Key, " user:* ", false).effective_pattern(), "user:*");
    assert_eq!(spec(SearchMode::Key, "a*b", true).effective_pattern(), "*a\\*b*");
    assert!(spec(SearchMode::Key, "a", true).is_fuzzy_key_search());
    assert!(!spec(SearchMode::Key, "", true).is_fuzzy_key_search());
    assert!(!spec(SearchMode::Key, "a", false).is_fuzzy_key_search());
    // A key pattern of `*` is not a search; a value query is, once it has text.
    assert!(!spec(SearchMode::Key, "*", false).is_search());
    for mode in [SearchMode::Value, SearchMode::All] {
        assert_eq!(spec(mode, "needle", true).effective_pattern(), "*");
        assert!(spec(mode, "needle", false).is_search());
        assert!(!spec(mode, "  ", false).is_search());
        assert!(spec(mode, "x", false).is_value_mode());
        assert!(!spec(mode, "x", true).is_fuzzy_key_search());
    }
    assert_eq!(spec(SearchMode::Value, " needle ", false).value_query(), "needle");
}

// -------------------------------------------------------------------------------------- the fake

type Page = Result<RedisScanResult, String>;

enum Reply {
    Now(Page),
    Later(oneshot::Receiver<Page>),
}

#[derive(Clone, Debug)]
enum Call {
    Keys(ScanKeys),
    Values(ScanValues),
}

impl Call {
    fn cursor(&self) -> u64 {
        match self {
            Call::Keys(k) => k.cursor,
            Call::Values(v) => v.cursor,
        }
    }
}

#[derive(Clone)]
struct Fake {
    calls: Arc<Mutex<Vec<Call>>>,
    handler: Arc<Mutex<Box<dyn FnMut(&Call) -> Reply + Send>>>,
}

impl Fake {
    fn new(handler: impl FnMut(&Call) -> Reply + Send + 'static) -> Self {
        Fake { calls: Arc::default(), handler: Arc::new(Mutex::new(Box::new(handler))) }
    }

    fn answer(&self, call: Call) -> BoxFuture<'static, Page> {
        self.calls.lock().unwrap().push(call.clone());
        let reply = (self.handler.lock().unwrap())(&call);
        Box::pin(async move {
            match reply {
                Reply::Now(page) => page,
                Reply::Later(rx) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
            }
        })
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn keys_calls(&self) -> Vec<ScanKeys> {
        self.calls().into_iter().filter_map(|c| if let Call::Keys(k) = c { Some(k) } else { None }).collect()
    }

    fn values_calls(&self) -> Vec<ScanValues> {
        self.calls().into_iter().filter_map(|c| if let Call::Values(v) = c { Some(v) } else { None }).collect()
    }

    fn cursors(&self) -> Vec<u64> {
        self.calls().iter().map(Call::cursor).collect()
    }
}

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async { Err("not used by the key list".to_string()) })
}

impl RedisKeyBackend for Fake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn scan_keys_batch(&self, r: ScanKeys) -> BoxFuture<'static, Page> {
        self.answer(Call::Keys(r))
    }
    fn scan_values(&self, r: ScanValues) -> BoxFuture<'static, Page> {
        self.answer(Call::Values(r))
    }
    fn get_value(&self, _: &str, _: u32, _: &str) -> BoxFuture<'static, Result<RedisValue, String>> {
        unused()
    }
    fn delete_keys(&self, _: &str, _: u32, _: Vec<String>) -> BoxFuture<'static, Result<u64, String>> {
        unused()
    }
    fn set_keys_ttl(
        &self,
        _: &str,
        _: u32,
        _: Vec<String>,
        _: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>> {
        unused()
    }
    fn set_keys_expire_at(
        &self,
        _: &str,
        _: u32,
        _: Vec<String>,
        _: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>> {
        unused()
    }
    fn set_ttl(&self, _: &str, _: u32, _: &str, _: i64) -> BoxFuture<'static, Result<(), String>> {
        unused()
    }
    fn set_expire_at(&self, _: &str, _: u32, _: &str, _: i64) -> BoxFuture<'static, Result<(), String>> {
        unused()
    }
    fn check_json_module(&self, _: &str, _: u32) -> BoxFuture<'static, Result<bool, String>> {
        unused()
    }
    fn write(&self, _: &str, _: u32, _: KeyWrite) -> BoxFuture<'static, Result<(), String>> {
        unused()
    }
}

fn page_of(cursor: u64, keys: Vec<RedisKeyInfo>, total: u64) -> Page {
    Ok(RedisScanResult { cursor, keys, total_keys: total })
}

fn page(cursor: u64, keys: &[&str], total: u64) -> Reply {
    Reply::Now(page_of(cursor, keys.iter().map(|k| info(k)).collect(), total))
}

fn empty(cursor: u64, total: u64) -> Reply {
    page(cursor, &[], total)
}

fn failure(message: &str) -> Reply {
    Reply::Now(Err(message.to_string()))
}

fn deferred() -> (oneshot::Sender<Page>, Reply) {
    let (tx, rx) = oneshot::channel();
    (tx, Reply::Later(rx))
}

fn settings() -> KeyListSettings {
    KeyListSettings { page_size: 1000, separator: ":".into(), infinite_scroll: true, max_keys: 100_000 }
}

struct Rig {
    list: Entity<KeyList>,
    fake: Fake,
    events: Rc<RefCell<Vec<KeyListEvent>>>,
}

fn rig(
    cx: &mut TestAppContext,
    settings: KeyListSettings,
    handler: impl FnMut(&Call) -> Reply + Send + 'static,
) -> Rig {
    let fake = Fake::new(handler);
    let backend: Rc<dyn RedisKeyBackend> = Rc::new(fake.clone());
    let list = cx.new(|cx| KeyList::new("c1".to_string(), 0, backend, settings, cx));
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|cx| {
        cx.subscribe(&list, move |_, event: &KeyListEvent, _| sink.borrow_mut().push(event.clone())).detach();
    });
    Rig { list, fake, events }
}

/// A viewport that is not full: 600 px of window over 90 px of rows.
const SHORT: ScrollInfo = ScrollInfo { top: 0.0, viewport_h: 600.0, content_h: 90.0 };
const FULL: ScrollInfo = ScrollInfo { top: 0.0, viewport_h: 600.0, content_h: 5000.0 };

impl Rig {
    fn run(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut KeyList, &mut gpui_kit::Context<KeyList>)) {
        self.list.update(cx, f);
        cx.run_until_parked();
    }

    fn load(&self, cx: &mut TestAppContext) {
        self.run(cx, |l, cx| l.load_keys(cx));
    }

    fn load_more(&self, cx: &mut TestAppContext) {
        self.run(cx, |l, cx| l.load_more(cx));
    }

    fn search(&self, cx: &mut TestAppContext, mode: SearchMode, text: &str, fuzzy: bool) {
        let spec = SearchSpec { mode, text: text.into(), fuzzy };
        self.run(cx, |l, cx| l.set_search(spec, cx));
    }

    fn scroll(&self, cx: &mut TestAppContext, info: ScrollInfo) {
        self.run(cx, |l, cx| l.on_scroll(info, cx));
    }

    /// The pane's behaviour: report the same geometry after every change until nothing new loads.
    fn fill(&self, cx: &mut TestAppContext, info: ScrollInfo) {
        for _ in 0..200 {
            let before = self.fake.count();
            self.scroll(cx, info);
            if self.fake.count() == before {
                return;
            }
        }
        panic!("auto fill never settled");
    }

    fn status(&self, cx: &mut TestAppContext) -> dbx_gpui::redis::keylist::ListStatus {
        self.list.read_with(cx, |l, _| l.status())
    }

    fn raws(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.list.read_with(cx, |l, _| l.store().records().iter().map(|r| r.key_raw.to_string()).collect())
    }

    fn len(&self, cx: &mut TestAppContext) -> usize {
        self.list.read_with(cx, |l, _| l.store().len())
    }

    fn take_events(&self) -> Vec<KeyListEvent> {
        std::mem::take(&mut *self.events.borrow_mut())
    }

    fn stats(&self) -> Vec<KeyStats> {
        self.events
            .borrow()
            .iter()
            .filter_map(|e| if let KeyListEvent::Stats(s) = e { Some(*s) } else { None })
            .collect()
    }

    fn failures(&self) -> Vec<String> {
        self.events
            .borrow()
            .iter()
            .filter_map(|e| if let KeyListEvent::Failed(m) = e { Some(m.clone()) } else { None })
            .collect()
    }
}

// ------------------------------------------------------------------------------------------ scan

#[gpui_kit::test]
fn first_page_resets_and_loads(cx: &mut TestAppContext) {
    let r = rig(cx, KeyListSettings { page_size: 100, ..settings() }, |_| page(7, &["a", "b"], 100));
    r.load(cx);
    // `redisScanKeysBatch("connection", 0, 0, "*", 100, 8, true)`.
    let call = &r.fake.keys_calls()[0];
    assert_eq!(
        (call.cursor, call.pattern.as_str(), call.count, call.max_iterations, call.include_types),
        (0, "*", 100, 8, true)
    );
    assert_eq!(r.raws(cx), ["a", "b"]);
    let s = r.status(cx);
    assert!(s.has_more && !s.loading && s.last_total == 100);
    let events = r.take_events();
    assert_eq!(events[0], KeyListEvent::Replaced);
    assert!(events.contains(&KeyListEvent::Appended(0..2)));
    assert!(events.contains(&KeyListEvent::Stats(KeyStats { loaded: Some(2), total: Some(100), total_delta: None })));

    // Loading again starts from nothing and from cursor 0.
    r.load(cx);
    assert_eq!(r.fake.cursors(), [0, 0]);
    assert_eq!(r.raws(cx), ["a", "b"]);
}

#[gpui_kit::test]
fn late_page_after_pattern_change_is_dropped(cx: &mut TestAppContext) {
    let (tx_old, mut old) = {
        let (tx, reply) = deferred();
        (tx, Some(reply))
    };
    let r = rig(cx, settings(), move |c| match c {
        Call::Keys(k) if k.pattern == "*old*" => old.take().expect("one old call"),
        _ => page(0, &["new"], 1),
    });
    r.search(cx, SearchMode::Key, "old", true);
    r.load(cx);
    assert_eq!(r.fake.count(), 1);
    assert!(r.status(cx).loading);

    // Typing a new pattern invalidates at once and does not search until Enter.
    r.search(cx, SearchMode::Key, "new", true);
    assert_eq!(r.fake.count(), 1);
    r.take_events();
    tx_old.send(page_of(0, vec![info("stale")], 1)).unwrap();
    cx.run_until_parked();
    assert!(r.raws(cx).is_empty());
    assert!(!r.status(cx).loading);
    assert!(r.stats().is_empty(), "a stale page writes no stats");
    assert!(!r.events.borrow().iter().any(|e| matches!(e, KeyListEvent::Appended(_))));

    r.load(cx);
    assert_eq!(r.fake.keys_calls().iter().map(|k| k.pattern.as_str()).collect::<Vec<_>>(), ["*old*", "*new*"]);
    assert_eq!(r.raws(cx), ["new"]);
}

#[gpui_kit::test]
fn older_load_more_cannot_unlock_current(cx: &mut TestAppContext) {
    let (tx_old, old_reply) = deferred();
    let (tx_cur, cur_reply) = deferred();
    let mut old_reply = Some(old_reply);
    let mut cur_reply = Some(cur_reply);
    let r = rig(cx, settings(), move |c| {
        let Call::Keys(k) = c else { panic!("keys only") };
        match (k.pattern.as_str(), k.cursor) {
            ("*old*", 0) => page(11, &["old:initial"], 100),
            ("*old*", _) => old_reply.take().unwrap(),
            ("*new*", 0) => page(21, &["new:initial"], 100),
            ("*new*", 21) => page(22, &["new:first-page"], 0),
            ("*new*", 22) => cur_reply.take().unwrap(),
            _ => empty(0, 0),
        }
    });
    r.search(cx, SearchMode::Key, "old", true);
    r.load(cx);
    r.load_more(cx);
    assert!(r.fake.cursors().contains(&11));
    assert!(r.status(cx).loading_more);

    r.search(cx, SearchMode::Key, "new", true);
    r.load(cx);
    r.load_more(cx);
    r.load_more(cx);
    assert_eq!(r.fake.keys_calls().iter().filter(|k| k.cursor == 22).count(), 1);
    assert!(r.status(cx).loading_more);

    // The old continuation finishes: the current one stays locked and nothing of it applies.
    tx_old.send(page_of(12, vec![], 0)).unwrap();
    cx.run_until_parked();
    assert!(r.status(cx).loading_more, "an older request must not unlock the current one");
    r.load_more(cx);
    assert_eq!(
        r.fake.keys_calls().iter().filter(|k| k.cursor == 22).count(),
        1,
        "no second request while the current one runs"
    );

    tx_cur.send(page_of(0, vec![info("new:last-page")], 0)).unwrap();
    cx.run_until_parked();
    assert!(!r.status(cx).loading_more);
    assert_eq!(r.raws(cx), ["new:initial", "new:first-page", "new:last-page"]);
}

#[gpui_kit::test]
fn sparse_fuzzy_continues_across_empty_batches(cx: &mut TestAppContext) {
    let batch = Arc::new(Mutex::new(0u64));
    let b = batch.clone();
    let r = rig(cx, settings(), move |_| {
        let mut n = b.lock().unwrap();
        *n += 1;
        if *n == 8 {
            page(801, &["issue5012:target"], 0)
        } else {
            empty(*n * 100, if *n == 1 { 200_000 } else { 0 })
        }
    });
    r.search(cx, SearchMode::Key, "issue5012:target", true);
    r.load(cx);
    // The shared automatic budget (50 iterations, 8 per call) stops the first load after 7 calls.
    assert_eq!(r.fake.count(), 7);
    assert_eq!(r.fake.keys_calls().iter().map(|k| k.max_iterations).collect::<Vec<_>>(), [8, 8, 8, 8, 8, 8, 2]);
    assert!(r.raws(cx).is_empty());
    assert!(r.status(cx).has_more);

    r.load_more(cx);
    assert_eq!(r.fake.count(), 8);
    assert_eq!(r.raws(cx), ["issue5012:target"]);
    assert!(r.fake.keys_calls().iter().all(|k| k.pattern == "*issue5012:target*"));
    assert_eq!(r.status(cx).last_total, 200_000, "a continuation keeps the total");
}

#[gpui_kit::test]
fn fuzzy_budget_exhausted_keeps_cursor(cx: &mut TestAppContext) {
    let batch = Arc::new(Mutex::new(0u64));
    let b = batch.clone();
    let r = rig(cx, settings(), move |_| {
        let mut n = b.lock().unwrap();
        *n += 1;
        empty(*n, if *n == 1 { 5_000_000 } else { 0 })
    });
    r.search(cx, SearchMode::Key, "missing-key", true);
    r.load(cx);
    assert_eq!(r.fake.count(), 7);
    assert_eq!(r.fake.cursors().last(), Some(&6));
    assert!(r.status(cx).has_more, "the cursor is kept so Load more can continue");

    r.load_more(cx);
    assert_eq!(r.fake.count(), 14);
    assert_eq!(r.fake.cursors()[7], 7);
    assert_eq!(r.status(cx).last_total, 5_000_000);
}

#[gpui_kit::test]
fn fuzzy_continuation_keeps_existing_matches(cx: &mut TestAppContext) {
    let continuation = Arc::new(Mutex::new(0u64));
    let c = continuation.clone();
    let r = rig(cx, settings(), move |call| {
        if call.cursor() == 0 {
            return page(1, &["issue5012:first"], 200_000);
        }
        let mut n = c.lock().unwrap();
        *n += 1;
        if *n == 8 {
            page(0, &["issue5012:next"], 0)
        } else {
            empty(*n + 1, 0)
        }
    });
    r.search(cx, SearchMode::Key, "issue5012", true);
    r.load(cx);
    assert_eq!(r.raws(cx), ["issue5012:first"]);

    r.load_more(cx);
    assert_eq!(*continuation.lock().unwrap(), 7);
    assert_eq!(r.raws(cx), ["issue5012:first"]);

    r.load_more(cx);
    assert_eq!(*continuation.lock().unwrap(), 8);
    assert_eq!(r.raws(cx), ["issue5012:first", "issue5012:next"]);
    let s = r.status(cx);
    assert!(!s.has_more);
    assert_eq!(s.last_total, 200_000);
}

#[gpui_kit::test]
fn enter_only_key_edit_blocks_old_cursor(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |c| match c {
        Call::Keys(k) if k.pattern == "*" => page(41, &["seed"], 5_000_000),
        _ => page(0, &["new"], 1),
    });
    r.load(cx);
    assert_eq!(r.fake.count(), 1);

    // Typed but not submitted: the rows stay, the old cursor must not continue.
    r.search(cx, SearchMode::Key, "new", false);
    assert!(!r.status(cx).has_more);
    r.load_more(cx);
    r.scroll(cx, ScrollInfo { top: 4000.0, ..FULL });
    r.scroll(cx, FULL);
    assert_eq!(r.fake.count(), 1);
    assert_eq!(r.raws(cx), ["seed"]);

    r.load(cx);
    let calls = r.fake.keys_calls();
    assert_eq!((calls[1].cursor, calls[1].pattern.as_str()), (0, "new"));
    assert_eq!(r.raws(cx), ["new"]);
}

#[gpui_kit::test]
fn cluster_cursor_resets_on_pattern_change(cx: &mut TestAppContext) {
    // A cursor belongs to the pattern that produced it; the cluster core rejects it for another one.
    let issued: Arc<Mutex<Option<(u64, String)>>> = Arc::default();
    let seen = issued.clone();
    let r = rig(cx, settings(), move |c| {
        let Call::Keys(k) = c else { panic!() };
        let mut issued = seen.lock().unwrap();
        if k.cursor != 0
            && issued.as_ref().map(|(cursor, pattern)| (*cursor, pattern.as_str()))
                != Some((k.cursor, k.pattern.as_str()))
        {
            return failure("Redis cluster scan cursor is invalid or expired");
        }
        *issued = Some((k.cursor + 41, k.pattern.clone()));
        page(k.cursor + 41, &["k"], 10)
    });
    r.load(cx);
    r.search(cx, SearchMode::Key, "a*", false);
    r.load_more(cx);
    assert_eq!(r.fake.count(), 1, "the old cursor cannot continue under a new pattern");
    r.load(cx);
    let calls = r.fake.keys_calls();
    assert_eq!((calls[1].cursor, calls[1].pattern.as_str()), (0, "a*"));
    // Mode, fuzzy flag and a reload all start at cursor 0.
    r.search(cx, SearchMode::Key, "a*", true);
    r.load(cx);
    assert_eq!(r.fake.keys_calls()[2].cursor, 0);
    assert!(r.failures().is_empty(), "{:?}", r.failures());
    // The same pattern continues with its own cursor.
    r.load_more(cx);
    assert_eq!(r.fake.keys_calls()[3].cursor, 41);
    assert!(r.failures().is_empty());
}

#[gpui_kit::test]
fn stale_cursor_error_is_failed_not_retried(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |c| {
        if c.cursor() == 0 {
            page(41, &["a"], 10)
        } else {
            failure("Redis cluster scan cursor is invalid or expired")
        }
    });
    r.load(cx);
    r.load_more(cx);
    assert_eq!(r.failures(), ["Redis cluster scan cursor is invalid or expired"]);
    assert_eq!(r.fake.count(), 2);
    r.scroll(cx, SHORT);
    r.scroll(cx, SHORT);
    assert_eq!(r.fake.count(), 2, "never an automatic retry");
    assert!(!r.status(cx).loading_more);

    // The next user load reloads from the start instead of reusing the rejected cursor.
    r.load_more(cx);
    assert_eq!(r.fake.cursors(), [0, 41, 0]);
}

#[gpui_kit::test]
fn total_not_overwritten_by_continuation_page(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |c| if c.cursor() == 0 { page(9, &["a"], 200_004) } else { page(0, &["b"], 0) });
    r.load(cx);
    r.load_more(cx);
    assert_eq!(r.status(cx).last_total, 200_004);
    let stats = r.stats();
    assert_eq!(stats[0].total, Some(200_004));
    assert_eq!(stats[1], KeyStats { loaded: Some(2), total: None, total_delta: None });

    // A truly empty database records its zero total.
    let empty_db = rig(cx, settings(), |_| empty(0, 0));
    empty_db.load(cx);
    assert_eq!(empty_db.stats(), [KeyStats { loaded: Some(0), total: Some(0), total_delta: None }]);
}

#[gpui_kit::test]
fn value_search_uses_scan_values_with_key_matches_for_all(cx: &mut TestAppContext) {
    for (mode, both) in [(SearchMode::Value, false), (SearchMode::All, true)] {
        let r = rig(cx, KeyListSettings { page_size: 5000, ..settings() }, |c| {
            if c.cursor() == 0 {
                empty(41, 5_000_000)
            } else {
                empty(73, 0)
            }
        });
        r.search(cx, mode, "needle", false);
        r.load(cx);
        assert!(r.fake.keys_calls().is_empty());
        let first = &r.fake.values_calls()[0];
        assert_eq!(
            (first.cursor, first.pattern.as_str(), first.query.as_str(), first.include_key_matches, first.count),
            (0, "*", "needle", both, 5000)
        );
        r.load_more(cx);
        let second = &r.fake.values_calls()[1];
        assert_eq!((second.cursor, second.include_key_matches, second.count), (41, both, 5000));
        assert!(r.status(cx).has_more);
    }

    // An empty value query loads nothing.
    let r = rig(cx, settings(), |_| empty(0, 0));
    r.search(cx, SearchMode::Value, "  ", false);
    r.load(cx);
    assert_eq!(r.fake.count(), 0);
    assert!(!r.status(cx).has_more && !r.status(cx).loading);
}

#[gpui_kit::test]
fn value_search_never_auto_fills(cx: &mut TestAppContext) {
    let r = rig(cx, KeyListSettings { page_size: 5000, ..settings() }, |c| match c.cursor() {
        0 => page(41, &["match"], 5_000_000),
        41 => page(73, &["match2"], 0),
        _ => page(99, &["sparse"], 0),
    });
    r.search(cx, SearchMode::Value, "needle", false);
    r.load(cx);
    // A layout report with a short viewport must not turn a sparse query into a background scan.
    r.fill(cx, SHORT);
    assert_eq!(r.fake.count(), 1);

    r.load_more(cx);
    assert_eq!(r.fake.count(), 2);
    // A real scroll advances exactly one page.
    r.scroll(cx, ScrollInfo { top: 10.0, ..SHORT });
    assert_eq!(r.fake.count(), 3);
    assert_eq!(r.fake.cursors(), [0, 41, 73]);
    r.fill(cx, ScrollInfo { top: 10.0, ..SHORT });
    assert_eq!(r.fake.count(), 3);
}

// ------------------------------------------------------------------------------------ auto fill

#[gpui_kit::test]
fn auto_fill_runs_until_overflow(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |c| match c.cursor() {
        0 => page(7, &["a"], 200_004),
        7 => page(91, &["b"], 0),
        _ => page(0, &["c", "d"], 0),
    });
    r.load(cx);
    r.fill(cx, SHORT);
    assert_eq!(r.fake.cursors(), [0, 7, 91]);
    assert_eq!(r.raws(cx), ["a", "b", "c", "d"]);
    assert!(!r.status(cx).has_more);

    // Once the rows overflow the viewport the scroll-driven load takes over: nothing is fetched.
    let r = rig(cx, settings(), |c| if c.cursor() == 0 { page(7, &["k1"], 200_004) } else { page(0, &["k2"], 0) });
    r.load(cx);
    r.fill(cx, FULL);
    assert_eq!(r.fake.count(), 1);
}

#[gpui_kit::test]
fn auto_fill_stops_after_50_iterations_when_all_duplicates(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |c| page(c.cursor() + 1, &["dup"], 5_000_000));
    r.load(cx);
    r.fill(cx, SHORT);
    // The first page, then the chain's whole budget: 6 calls of 8 iterations and one of 2.
    assert_eq!(r.fake.count(), 8);
    let spent: usize = r.fake.keys_calls().iter().map(|k| k.max_iterations).sum();
    assert!(spent <= 8 + 50, "{spent}");
    assert_eq!(r.len(cx), 1);
    let calls = r.fake.count();
    r.fill(cx, SHORT);
    r.fill(cx, SHORT);
    assert_eq!(r.fake.count(), calls, "no further call once the budget is spent");
}

#[gpui_kit::test]
fn sparse_filter_bounded_by_budget(cx: &mut TestAppContext) {
    let n = Arc::new(Mutex::new(0u64));
    let counter = n.clone();
    let r = rig(cx, settings(), move |c| {
        let mut call = counter.lock().unwrap();
        *call += 1;
        if *call == 1 || *call % 3 == 0 {
            let key = format!("sparse-{call}");
            page(c.cursor() + 1, &[key.as_str()], 5_000_000)
        } else {
            empty(c.cursor() + 1, 5_000_000)
        }
    });
    r.load(cx);
    r.fill(cx, SHORT);
    assert_eq!(r.fake.count(), 8);
    let spent: usize = r.fake.keys_calls().iter().map(|k| k.max_iterations).sum();
    assert!(spent <= 8 + 50);
}

#[gpui_kit::test]
fn max_keys_limit_stops_auto_fill(cx: &mut TestAppContext) {
    let n = Arc::new(Mutex::new(0u64));
    let counter = n.clone();
    let r = rig(cx, KeyListSettings { max_keys: 3, ..settings() }, move |c| {
        let mut call = counter.lock().unwrap();
        *call += 1;
        let key = format!("k{call}");
        page(c.cursor() + 1, &[key.as_str()], 5_000_000)
    });
    r.load(cx);
    r.fill(cx, SHORT);
    assert_eq!(r.fake.count(), 3, "1 initial page + 2 automatic pages reach the 3-key limit");
    assert_eq!(r.len(cx), 3);
}

#[gpui_kit::test]
fn failed_auto_page_is_charged_and_not_retried(cx: &mut TestAppContext) {
    let n = Arc::new(Mutex::new(0u64));
    let counter = n.clone();
    let r = rig(cx, settings(), move |c| {
        let mut call = counter.lock().unwrap();
        *call += 1;
        match *call {
            1 => page(7, &["a"], 200_004),
            2 => failure("backend unavailable"),
            _ => empty(c.cursor() + 1, 0),
        }
    });
    r.load(cx);
    r.scroll(cx, SHORT);
    assert_eq!(r.fake.count(), 2);
    assert_eq!(r.failures(), ["backend unavailable"]);
    // Nothing retries on its own, however often the pane settles.
    r.run(cx, |_, _| {});
    assert_eq!(r.fake.count(), 2);
    assert_eq!(r.failures().len(), 1);

    // A later layout report continues, within what the failed request left of the shared budget.
    r.fill(cx, SHORT);
    let spent: usize = r.fake.keys_calls().iter().map(|k| k.max_iterations).sum();
    assert!(spent <= 8 + 50, "{spent}");
    assert!(r.fake.count() <= 1 + 7);
}

#[gpui_kit::test]
fn viewport_growth_rechecks_budget(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |c| if c.cursor() == 0 { page(7, &["a"], 200_004) } else { page(0, &["b"], 0) });
    r.load(cx);
    r.scroll(cx, FULL);
    assert_eq!(r.fake.count(), 1);
    // The viewport grows: the same position, less content than the window.
    r.scroll(cx, SHORT);
    assert_eq!(r.fake.count(), 2);
    assert_eq!(r.raws(cx), ["a", "b"]);
}

// ------------------------------------------------------------------------------------ Fetch All

fn many(prefix: &str, n: usize) -> Vec<RedisKeyInfo> {
    (0..n).map(|i| info(&format!("{prefix}{i}"))).collect()
}

#[gpui_kit::test]
fn fetch_all_batches_50000_by_8_without_types(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |c| match c.cursor() {
        0 => page(1, &["a"], 3),
        1 => page(2, &["b"], 0),
        _ => page(0, &["c", "a"], 0),
    });
    r.load(cx);
    r.take_events();
    r.run(cx, |l, cx| l.fetch_all(cx));
    let calls = r.fake.keys_calls();
    for call in &calls[1..] {
        assert_eq!((call.count, call.max_iterations, call.include_types), (50_000, 8, false));
    }
    assert_eq!(r.fake.cursors(), [0, 1, 2]);
    let events = r.take_events();
    let ready = events.iter().find_map(|e| {
        if let KeyListEvent::PublicationReady { generation, appended } = e {
            Some((*generation, appended.clone()))
        } else {
            None
        }
    });
    let (generation, appended) = ready.expect("publication ready");
    assert_eq!(appended, 1..3, "the duplicate is dropped");
    assert_eq!(r.raws(cx), ["a", "b", "c"]);
    assert!(r.status(cx).fetching_all, "Fetch All lasts until the pane finishes the publication");

    r.run(cx, |l, cx| l.finish_publication(generation, cx));
    let s = r.status(cx);
    assert!(!s.fetching_all && !s.has_more && s.fetch_all_loaded == 0);
    assert_eq!(r.raws(cx), ["a", "b", "c"]);
}

#[gpui_kit::test]
fn stop_fetch_all_restores_prior_cursor_and_rows(cx: &mut TestAppContext) {
    let (tx, pending) = deferred();
    let mut pending = Some(pending);
    let r = rig(cx, settings(), move |c| match c.cursor() {
        0 => page(41, &["a"], 5_000_000),
        41 => pending.take().unwrap_or_else(|| page(0, &["resumed"], 0)),
        _ => page(0, &["resumed"], 0),
    });
    r.load(cx);
    r.run(cx, |l, cx| l.fetch_all(cx));
    assert!(r.status(cx).fetching_all);
    r.take_events();
    r.run(cx, |l, cx| l.stop_fetch_all(cx));
    tx.send(page_of(73, vec![info("buffered")], 0)).unwrap();
    cx.run_until_parked();

    // The in-flight page was awaited and dropped; the prior cursor, rows and total are back.
    assert_eq!(r.fake.count(), 2);
    assert_eq!(r.raws(cx), ["a"]);
    let s = r.status(cx);
    assert!(!s.fetching_all && s.has_more && s.last_total == 5_000_000 && s.fetch_all_loaded == 0);
    assert!(
        r.stats().contains(&KeyStats { loaded: Some(1), total: Some(5_000_000), total_delta: None }),
        "the pre-fetch stats are re-emitted"
    );
    assert!(!r.events.borrow().iter().any(|e| matches!(e, KeyListEvent::PublicationReady { .. })));

    // Load more resumes from the retained cursor.
    r.load_more(cx);
    assert_eq!(r.fake.cursors(), [0, 41, 41]);
    assert_eq!(r.raws(cx), ["a", "resumed"]);
}

/// A Fetch All whose buffer is `n` keys, ready to publish: the first page is `a`, the fetched one `n` keys.
fn big_fetch(cx: &mut TestAppContext, n: usize) -> Rig {
    let r = rig(cx, settings(), move |c| {
        if c.cursor() == 0 {
            page(1, &["a"], n as u64 + 1)
        } else {
            Reply::Now(page_of(0, many("f", n), 0))
        }
    });
    r.load(cx);
    r
}

/// One executor poll at a time, so a test can act between two publication chunks.
fn tick_until(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    for _ in 0..100_000 {
        if done(cx) {
            return;
        }
        cx.executor().tick();
    }
    panic!("never reached the expected state");
}

#[gpui_kit::test]
fn stop_during_publication_rolls_back(cx: &mut TestAppContext) {
    let r = big_fetch(cx, 60_000);
    r.take_events();
    r.list.update(cx, |l, cx| l.fetch_all(cx));
    let list = r.list.clone();
    tick_until(cx, |cx| list.read_with(cx, |l, _| l.store().len()) > 1);
    // The first chunk is committed; the rest is not.
    assert_eq!(r.len(cx), 1 + 25_000);
    r.list.update(cx, |l, cx| l.stop_fetch_all(cx));
    cx.run_until_parked();

    assert_eq!(r.raws(cx), ["a"], "the store is back to its pre-fetch length");
    let s = r.status(cx);
    assert!(!s.fetching_all && s.has_more && s.last_total == 60_001);
    let events = r.take_events();
    assert!(events.contains(&KeyListEvent::Replaced));
    assert!(!events.iter().any(|e| matches!(e, KeyListEvent::PublicationReady { .. })));
    assert_eq!(r.fake.cursors(), [0, 1], "cursor 1 is the one to continue from");
}

#[gpui_kit::test]
fn stop_after_publication_ready_rolls_back(cx: &mut TestAppContext) {
    let r = big_fetch(cx, 30_000);
    r.run(cx, |l, cx| l.fetch_all(cx));
    let ready = r
        .events
        .borrow()
        .iter()
        .any(|e| matches!(e, KeyListEvent::PublicationReady { appended, .. } if *appended == (1..30_001)));
    assert!(ready);
    assert_eq!(r.len(cx), 30_001);
    r.take_events();
    r.run(cx, |l, cx| l.stop_fetch_all(cx));
    assert_eq!(r.raws(cx), ["a"]);
    assert!(r.events.borrow().contains(&KeyListEvent::Replaced));
    let s = r.status(cx);
    assert!(!s.fetching_all && s.has_more);
}

#[gpui_kit::test]
fn publication_commits_in_25000_chunks(cx: &mut TestAppContext) {
    let r = big_fetch(cx, 60_000);
    r.list.update(cx, |l, cx| l.fetch_all(cx));
    let list = r.list.clone();
    let mut seen: Vec<usize> = vec![1];
    tick_until(cx, |cx| {
        let len = list.read_with(cx, |l, _| l.store().len());
        if seen.last() != Some(&len) {
            seen.push(len);
        }
        len == 60_001
    });
    cx.run_until_parked();
    assert_eq!(seen, [1, 25_001, 50_001, 60_001]);
    assert!(r
        .events
        .borrow()
        .iter()
        .any(|e| matches!(e, KeyListEvent::PublicationReady { appended, .. } if *appended == (1..60_001))));
}

#[gpui_kit::test]
fn fetch_all_refused_without_more(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |_| page(0, &["a"], 1));
    r.load(cx);
    assert!(!r.status(cx).has_more);
    r.run(cx, |l, cx| l.fetch_all(cx));
    assert_eq!(r.fake.count(), 1);
    assert!(!r.status(cx).fetching_all);

    // And while one runs, a second request is ignored.
    let (_tx, pending) = deferred();
    let mut pending = Some(pending);
    let r =
        rig(
            cx,
            settings(),
            move |c| if c.cursor() == 0 { page(5, &["a"], 9) } else { pending.take().expect("one fetch page") },
        );
    r.load(cx);
    r.run(cx, |l, cx| l.fetch_all(cx));
    r.run(cx, |l, cx| l.fetch_all(cx));
    assert_eq!(r.fake.count(), 2);
}

#[gpui_kit::test]
fn invalidate_during_fetch_all_discards(cx: &mut TestAppContext) {
    let (tx, pending) = deferred();
    let mut pending = Some(pending);
    let r =
        rig(
            cx,
            settings(),
            move |c| if c.cursor() == 0 { page(5, &["a"], 9) } else { pending.take().expect("one fetch page") },
        );
    r.load(cx);
    r.run(cx, |l, cx| l.fetch_all(cx));
    r.take_events();
    r.run(cx, |l, _| {
        l.invalidate(true);
    });
    assert!(!r.status(cx).fetching_all);
    tx.send(page_of(0, many("late", 10), 0)).unwrap();
    cx.run_until_parked();
    assert_eq!(r.raws(cx), ["a"]);
    assert!(r
        .events
        .borrow()
        .iter()
        .all(|e| !matches!(e, KeyListEvent::PublicationReady { .. } | KeyListEvent::Appended(_))));

    // An invalidation after the publication was committed rolls it back; the next call announces it.
    let r = big_fetch(cx, 100);
    r.run(cx, |l, cx| l.fetch_all(cx));
    assert_eq!(r.len(cx), 101);
    r.take_events();
    r.run(cx, |l, cx| {
        l.invalidate(true);
        l.set_search(SearchSpec { mode: SearchMode::Key, text: "x".into(), fuzzy: false }, cx);
    });
    assert_eq!(r.raws(cx), ["a"]);
    assert!(r.events.borrow().contains(&KeyListEvent::Replaced));
}

#[gpui_kit::test]
fn pause_discards_incomplete_fetch_all(cx: &mut TestAppContext) {
    let (tx, pending) = deferred();
    let mut pending = Some(pending);
    let r = rig(cx, settings(), move |c| {
        if c.cursor() == 0 {
            page(1, &["initial"], 2)
        } else {
            pending.take().expect("one fetch page")
        }
    });
    r.load(cx);
    r.run(cx, |l, cx| l.fetch_all(cx));
    r.take_events();
    r.run(cx, |l, cx| l.pause(cx));
    tx.send(page_of(0, vec![info("buffered")], 0)).unwrap();
    cx.run_until_parked();

    // Reactivation must not skip keys that were never rendered: the loaded keys are gone too.
    assert!(r.raws(cx).is_empty());
    let s = r.status(cx);
    assert!(!s.fetching_all && !s.has_more && !s.loading);
    assert!(r.events.borrow().iter().all(|e| !matches!(e, KeyListEvent::PublicationReady { .. })));
    assert!(r.events.borrow().contains(&KeyListEvent::Reset), "the discard is a reset, not a plain replace");
}

#[gpui_kit::test]
fn reload_instead_of_advancing_past_buffered_page_after_resume(cx: &mut TestAppContext) {
    let (tx, pending) = deferred();
    let mut pending = Some(pending);
    let fresh = Arc::new(Mutex::new(false));
    let flag = fresh.clone();
    let r = rig(cx, settings(), move |c| {
        if c.cursor() == 1 {
            return pending.take().expect("one buffered page");
        }
        if *flag.lock().unwrap() {
            page(0, &["fresh:key"], 2)
        } else {
            page(1, &["initial:key"], 2)
        }
    });
    r.load(cx);
    r.run(cx, |l, cx| l.fetch_all(cx));
    r.run(cx, |l, cx| l.pause(cx));
    *fresh.lock().unwrap() = true;
    tx.send(page_of(0, vec![info("buffered:key")], 0)).unwrap();
    cx.run_until_parked();
    r.run(cx, |l, cx| l.resume(cx));

    assert_eq!(r.raws(cx), ["fresh:key"]);
    assert_eq!(r.fake.cursors(), [0, 1, 0], "a fresh first page, not the cursor past the buffered one");
}

#[gpui_kit::test]
fn late_value_page_after_pause_dropped(cx: &mut TestAppContext) {
    let (tx, pending) = deferred();
    let mut pending = Some(pending);
    let r = rig(cx, settings(), move |_| pending.take().expect("one value page"));
    r.search(cx, SearchMode::Value, "needle", false);
    r.load(cx);
    assert_eq!(r.fake.count(), 1);
    r.take_events();
    r.run(cx, |l, cx| l.pause(cx));
    tx.send(page_of(91, vec![info("stale")], 5_000_000)).unwrap();
    cx.run_until_parked();
    assert_eq!(r.fake.count(), 1, "no successor is scheduled");
    assert!(r.stats().is_empty(), "a late page writes no stats");
    assert!(r.raws(cx).is_empty());
}

#[gpui_kit::test]
fn interrupted_refresh_retries_on_resume(cx: &mut TestAppContext) {
    // A refresh that is interrupted: its late empty page is not accepted, and resuming reloads from 0.
    let (tx, pending) = deferred();
    let mut pending = Some(pending);
    let n = Arc::new(Mutex::new(0));
    let counter = n.clone();
    let r = rig(cx, settings(), move |_| {
        let mut call = counter.lock().unwrap();
        *call += 1;
        match *call {
            1 => empty(41, 5_000_000),
            2 => pending.take().expect("one refresh page"),
            _ => page(0, &["recovered"], 1),
        }
    });
    r.search(cx, SearchMode::Value, "needle", false);
    r.load(cx);
    r.load(cx);
    assert_eq!(r.fake.count(), 2);
    r.run(cx, |l, cx| l.pause(cx));
    tx.send(page_of(91, vec![], 0)).unwrap();
    cx.run_until_parked();
    r.run(cx, |l, cx| l.resume(cx));
    assert_eq!(r.fake.cursors(), [0, 0, 0]);
    assert_eq!(r.raws(cx), ["recovered"]);

    // A failed refresh is retried on resume too, even though the previous empty page had more keys.
    let n = Arc::new(Mutex::new(0));
    let counter = n.clone();
    let r = rig(cx, settings(), move |_| {
        let mut call = counter.lock().unwrap();
        *call += 1;
        match *call {
            1 => empty(41, 5_000_000),
            2 => failure("refresh failed"),
            _ => page(0, &["recovered"], 1),
        }
    });
    r.search(cx, SearchMode::Value, "needle", false);
    r.load(cx);
    r.load(cx);
    assert_eq!(r.failures(), ["refresh failed"]);
    r.run(cx, |l, cx| l.pause(cx));
    r.run(cx, |l, cx| l.resume(cx));
    assert_eq!(r.fake.cursors(), [0, 0, 0]);
    assert_eq!(r.raws(cx), ["recovered"]);

    // An empty page whose cursor was applied is retained across a tab switch, not reloaded.
    let r = rig(cx, settings(), |_| empty(41, 5_000_000));
    r.search(cx, SearchMode::Value, "needle", false);
    r.load(cx);
    r.run(cx, |l, cx| l.pause(cx));
    r.run(cx, |l, cx| l.resume(cx));
    assert_eq!(r.fake.count(), 1);
}

#[gpui_kit::test]
fn pending_value_edit_reloads_on_resume(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |c| {
        if let Call::Values(v) = c {
            if v.query == "needle" {
                empty(41, 5_000_000)
            } else {
                page(0, &["updated-match"], 1)
            }
        } else {
            panic!()
        }
    });
    r.search(cx, SearchMode::Value, "needle", false);
    r.load(cx);
    r.search(cx, SearchMode::Value, "updated", false);
    assert!(r.status(cx).search_pending, "the edited query waits for the debounce");
    r.run(cx, |l, cx| l.pause(cx));
    assert!(!r.status(cx).search_pending);
    r.run(cx, |l, cx| l.resume(cx));
    let queries: Vec<String> = r.fake.values_calls().iter().map(|v| v.query.clone()).collect();
    assert_eq!(queries, ["needle", "updated"]);
    assert_eq!(r.fake.cursors(), [0, 0]);
    assert_eq!(r.raws(cx), ["updated-match"]);
}

// -------------------------------------------------------------------------------- subtree fill

fn subtree_keys(n: usize, call: usize) -> Vec<RedisKeyInfo> {
    (0..n).map(|i| info(&format!("grp:{call}:{i}"))).collect()
}

fn small_pages() -> KeyListSettings {
    KeyListSettings { page_size: 100, ..settings() }
}

fn subtree_calls(r: &Rig, pattern: &str) -> Vec<ScanKeys> {
    r.fake.keys_calls().into_iter().filter(|k| k.pattern == pattern).collect()
}

fn expand(r: &Rig, cx: &mut TestAppContext, id: &str) {
    let path = vec![id.to_string()];
    let group = id.to_string();
    r.run(cx, |l, cx| {
        l.set_group_expanded(&group, true);
        l.fill_group_subtree(&group, path, &|_| true, cx);
    });
}

fn collapse(r: &Rig, cx: &mut TestAppContext, id: &str) {
    r.list.update(cx, |l, _| l.set_group_expanded(id, false));
    cx.run_until_parked();
}

/// A main scan that never closes, so the tree stays partial and subtree fills stay eligible.
fn open_main(c: &Call) -> Reply {
    if c.cursor() == 0 {
        page(9, &["grp:a"], 10_000)
    } else {
        empty(9, 0)
    }
}

#[gpui_kit::test]
fn small_group_fills_once_and_never_refills(cx: &mut TestAppContext) {
    let r = rig(cx, small_pages(), |c| match c {
        Call::Keys(k) if k.pattern == "grp:*" => page(0, &["grp:s1", "grp:s2", "grp:s3"], 0),
        other => open_main(other),
    });
    r.load(cx);
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 1, "the whole subtree arrived in one call");
    assert!(r.raws(cx).contains(&"grp:s3".to_string()));
    // Fully scanned: collapse and re-expand never rescan.
    collapse(&r, cx, "grp");
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 1);
}

fn capped_group(cx: &mut TestAppContext, base: u64, tail: Option<usize>) -> Rig {
    let n = Arc::new(Mutex::new(0usize));
    let counter = n.clone();
    let r = rig(cx, small_pages(), move |c| match c {
        Call::Keys(k) if k.pattern == "grp:*" => {
            let mut call = counter.lock().unwrap();
            *call += 1;
            match tail {
                Some(count) if *call > 5 => Reply::Now(page_of(0, subtree_keys(count, *call), 0)),
                _ => Reply::Now(page_of(base + *call as u64, subtree_keys(100, *call), 0)),
            }
        }
        other => open_main(other),
    });
    r.load(cx);
    r
}

#[gpui_kit::test]
fn huge_group_stops_at_500_and_saves_cursor(cx: &mut TestAppContext) {
    let r = capped_group(cx, 2000, None);
    expand(&r, cx, "grp");
    // 1 main key + 5 x 100 subtree keys: the per-pass key cap, reached after 5 calls.
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5);
    assert_eq!(r.len(cx), 501);
    assert!(r.stats().contains(&KeyStats { loaded: Some(501), total: None, total_delta: None }));
    r.run(cx, |_, _| {});
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5, "nothing else drives the fill");
}

#[gpui_kit::test]
fn sparse_subtree_bounded_by_50_iterations(cx: &mut TestAppContext) {
    let r = rig(cx, small_pages(), |c| match c {
        Call::Keys(k) if k.pattern == "grp:*" => empty(k.cursor + 1, 0),
        other => open_main(other),
    });
    r.load(cx);
    expand(&r, cx, "grp");
    let calls = subtree_calls(&r, "grp:*");
    assert_eq!(calls.len(), 7);
    assert_eq!(calls[6].max_iterations, 2, "50 iterations in batches of 8: six full calls and a last of 2");
    assert!(calls.iter().all(|k| k.include_types && k.count == 100));
    r.run(cx, |_, _| {});
    assert_eq!(subtree_calls(&r, "grp:*").len(), 7);
}

#[gpui_kit::test]
fn load_more_resumes_saved_cursor(cx: &mut TestAppContext) {
    let r = capped_group(cx, 2000, Some(50));
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5);
    r.load_more(cx);
    let calls = subtree_calls(&r, "grp:*");
    assert_eq!(calls.len(), 6, "Load more advances the main scan and resumes the pending subtree");
    assert_eq!(calls[5].cursor, 2005, "from the saved cursor, never from 0");
    // Exhausted: re-expanding does not rescan.
    collapse(&r, cx, "grp");
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 6);
    assert!(r.raws(cx).contains(&"grp:a".to_string()));
}

#[gpui_kit::test]
fn load_more_rotates_between_pending_groups(cx: &mut TestAppContext) {
    let r = rig(cx, small_pages(), |c| match c {
        Call::Keys(k) if k.pattern == "aa:*" || k.pattern == "bb:*" => empty(k.cursor + 1, 0),
        other => {
            if other.cursor() == 0 {
                page(9, &["aa:a", "bb:a"], 10_000)
            } else {
                empty(9, 0)
            }
        }
    });
    r.load(cx);
    expand(&r, cx, "aa");
    expand(&r, cx, "bb");
    assert_eq!((subtree_calls(&r, "aa:*").len(), subtree_calls(&r, "bb:*").len()), (7, 7));
    r.load_more(cx);
    assert_eq!((subtree_calls(&r, "aa:*").len(), subtree_calls(&r, "bb:*").len()), (14, 7));
    r.load_more(cx);
    assert_eq!((subtree_calls(&r, "aa:*").len(), subtree_calls(&r, "bb:*").len()), (14, 14));
    // Each resumed group retains its own completed pass's cursor.
    for pattern in ["aa:*", "bb:*"] {
        assert_eq!(subtree_calls(&r, pattern)[7].cursor, 7);
    }
}

#[gpui_kit::test]
fn reexpand_resumes(cx: &mut TestAppContext) {
    let r = capped_group(cx, 3000, Some(10));
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5);
    collapse(&r, cx, "grp");
    expand(&r, cx, "grp");
    let calls = subtree_calls(&r, "grp:*");
    assert_eq!(calls.len(), 6);
    assert_eq!(calls[5].cursor, 3005, "resumes from the saved cursor instead of restarting at 0");
}

#[gpui_kit::test]
fn collapsed_pending_group_is_not_resumed(cx: &mut TestAppContext) {
    let r = capped_group(cx, 4000, None);
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5);
    collapse(&r, cx, "grp");
    r.load_more(cx);
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5, "a collapsed group is not resumed from Load more");
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*")[5].cursor, 4005);
}

#[gpui_kit::test]
fn auto_fill_does_not_grant_subtree_budget(cx: &mut TestAppContext) {
    let n = Arc::new(Mutex::new(0usize));
    let counter = n.clone();
    let r = rig(cx, small_pages(), move |c| match c {
        Call::Keys(k) if k.pattern == "grp:*" => {
            let mut call = counter.lock().unwrap();
            *call += 1;
            Reply::Now(page_of(5000 + *call as u64, subtree_keys(100, *call), 0))
        }
        other => {
            if other.cursor() == 0 {
                page(9, &["grp:a"], 5_000_000)
            } else {
                empty(other.cursor() + 1, 0)
            }
        }
    });
    r.load(cx);
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5);
    let main_before = r.fake.keys_calls().iter().filter(|k| k.pattern == "*").count();
    r.fill(cx, SHORT);
    let main_after = r.fake.keys_calls().iter().filter(|k| k.pattern == "*").count();
    assert!(main_after > main_before);
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5, "the automatic chain never resumes a subtree");
}

#[gpui_kit::test]
fn pause_keeps_last_applied_cursor(cx: &mut TestAppContext) {
    let (tx, resume) = deferred();
    let mut resume = Some(resume);
    let n = Arc::new(Mutex::new(0usize));
    let counter = n.clone();
    let r = rig(cx, small_pages(), move |c| match c {
        Call::Keys(k) if k.pattern == "grp:*" => {
            let mut call = counter.lock().unwrap();
            *call += 1;
            match *call {
                1..=5 => Reply::Now(page_of(6000 + *call as u64, subtree_keys(100, *call), 0)),
                6 => resume.take().expect("one in-flight resume"),
                _ => page(0, &["grp:resumed"], 0),
            }
        }
        other => open_main(other),
    });
    r.load(cx);
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 5);
    r.load_more(cx);
    let calls = subtree_calls(&r, "grp:*");
    assert_eq!((calls.len(), calls[5].cursor), (6, 6005));

    let main_calls = |r: &Rig| r.fake.keys_calls().iter().filter(|k| k.pattern == "*").count();
    let before = main_calls(&r);
    r.run(cx, |l, cx| l.pause(cx));
    tx.send(page_of(7000, vec![info("grp:stale")], 0)).unwrap();
    cx.run_until_parked();
    r.run(cx, |l, cx| l.resume(cx));
    assert_eq!(main_calls(&r), before, "resume of a non-empty store does not reload");

    collapse(&r, cx, "grp");
    expand(&r, cx, "grp");
    let calls = subtree_calls(&r, "grp:*");
    assert_eq!(calls.len(), 7);
    assert_eq!(calls[6].cursor, 6005, "the last applied cursor survived the pause");
    assert!(!r.raws(cx).contains(&"grp:stale".to_string()));
    assert!(r.raws(cx).contains(&"grp:resumed".to_string()));
}

#[gpui_kit::test]
fn collapse_stops_active_fill_and_resume_continues(cx: &mut TestAppContext) {
    let (tx, first) = deferred();
    let mut first = Some(first);
    let r = rig(cx, small_pages(), move |c| match c {
        Call::Keys(k) if k.pattern == "grp:*" && k.cursor == 0 => first.take().expect("one first page"),
        Call::Keys(k) if k.pattern == "grp:*" => page(0, &["grp:resumed"], 0),
        other => open_main(other),
    });
    r.load(cx);
    expand(&r, cx, "grp");
    assert_eq!(subtree_calls(&r, "grp:*").len(), 1);
    collapse(&r, cx, "grp");
    tx.send(page_of(57, vec![], 0)).unwrap();
    cx.run_until_parked();
    assert_eq!(subtree_calls(&r, "grp:*").len(), 1, "the collapsed fill stops after its in-flight page");

    expand(&r, cx, "grp");
    let calls = subtree_calls(&r, "grp:*");
    assert_eq!((calls.len(), calls[1].cursor), (2, 57), "resumes from the in-flight cursor");
    assert!(r.raws(cx).contains(&"grp:resumed".to_string()));
}

#[gpui_kit::test]
fn subtree_fill_only_while_main_scan_open(cx: &mut TestAppContext) {
    // Main scan complete: no subtree scan.
    let r = rig(cx, small_pages(), |_| page(0, &["grp:a"], 1));
    r.load(cx);
    expand(&r, cx, "grp");
    assert_eq!(r.fake.count(), 1);

    // A search never fills subtrees either.
    let r = rig(cx, small_pages(), |c| if c.cursor() == 0 { page(9, &["grp:a"], 10) } else { empty(9, 0) });
    r.search(cx, SearchMode::Key, "grp", false);
    r.load(cx);
    expand(&r, cx, "grp");
    assert_eq!(r.fake.count(), 1);
}

// ----------------------------------------------------------------------------------- mutations

fn loaded(cx: &mut TestAppContext, keys: Vec<RedisKeyInfo>) -> Rig {
    let r = rig(cx, settings(), move |_| Reply::Now(page_of(0, keys.clone(), 3)));
    r.load(cx);
    r.take_events();
    r
}

#[gpui_kit::test]
fn remove_key_updates_stats_with_delta(cx: &mut TestAppContext) {
    let r = loaded(cx, vec![info("a"), info("b"), info("c")]);
    r.run(cx, |l, cx| l.remove_key("b", cx));
    assert_eq!(r.raws(cx), ["a", "c"]);
    let events = r.take_events();
    assert!(events.contains(&KeyListEvent::Removed));
    assert!(events.contains(&KeyListEvent::Stats(KeyStats { loaded: Some(2), total: None, total_delta: Some(-1) })));
    // An unknown key changes nothing.
    r.run(cx, |l, cx| l.remove_key("zzz", cx));
    assert!(r.take_events().is_empty());
    // A batch removal reports how many were loaded.
    r.run(cx, |l, cx| l.remove_many(&[RawKey::from("a"), RawKey::from("c"), RawKey::from("gone")], cx));
    assert!(r.raws(cx).is_empty());
    assert!(r.stats().contains(&KeyStats { loaded: Some(0), total: None, total_delta: Some(-2) }));
}

fn fixed_clock(now: Rc<std::cell::Cell<i64>>) -> Rc<dyn Fn() -> i64> {
    Rc::new(move || now.get())
}

#[gpui_kit::test]
fn rename_key_moves_observation_and_selection_slot(cx: &mut TestAppContext) {
    let now = Rc::new(std::cell::Cell::new(1_000_000));
    let mut timed = info("b");
    timed.ttl = 60;
    let r = rig(cx, settings(), {
        let timed = timed.clone();
        move |_| Reply::Now(page_of(0, vec![info("a"), timed.clone(), info("c")], 3))
    });
    r.list.update(cx, |l, _| l.set_clock(fixed_clock(now.clone())));
    r.load(cx);
    assert!(r.list.read_with(cx, |l, _| l.has_ttl_countdown()));
    let slot = r.list.read_with(cx, |l, _| l.store().index_of("b"));
    r.take_events();

    r.run(cx, |l, cx| l.rename_key("b", RawKey::from("bb"), Arc::from("bb"), cx));
    let (new_slot, rec) =
        r.list.read_with(cx, |l, _| (l.store().index_of("bb"), l.store().get("bb").cloned().unwrap()));
    assert_eq!(new_slot, slot, "the slot, and so the selection and check, stay");
    assert!(r.events.borrow().contains(&KeyListEvent::Renamed));
    assert!(
        r.events.borrow().contains(&KeyListEvent::KeyRenamed { old: RawKey::from("b"), new: RawKey::from("bb") }),
        "the pane moves the check from the old raw to the new one"
    );
    // The countdown goes on from the old observation.
    let display = r.list.read_with(cx, |l, _| l.display_ttl(&rec, 1_005_000));
    assert_eq!(display, 55);

    // An unknown key, or a search, reloads instead.
    let calls = r.fake.count();
    r.run(cx, |l, cx| l.rename_key("missing", RawKey::from("x"), Arc::from("x"), cx));
    assert_eq!(r.fake.count(), calls + 1);
}

#[gpui_kit::test]
fn apply_key_metadata_flags_no_expiry_membership_change(cx: &mut TestAppContext) {
    let r = loaded(cx, vec![info("a")]);
    let membership = |r: &Rig| {
        r.events.borrow().iter().rev().find_map(|e| {
            if let KeyListEvent::MetadataChanged { membership_changed } = e {
                Some(*membership_changed)
            } else {
                None
            }
        })
    };
    // -1 -> 60: leaves the no-expiry view.
    let mut rec = record("a", 60);
    rec.key_type = Arc::from("hash");
    r.run(cx, |l, cx| assert!(l.apply_key_metadata(rec, cx)));
    assert_eq!(membership(&r), Some(true));
    let stored = r.list.read_with(cx, |l, _| l.store().get("a").cloned().unwrap());
    assert_eq!((stored.ttl, stored.key_type.as_ref()), (60, "hash"));
    // 60 -> 90: a plain metadata write.
    r.run(cx, |l, cx| {
        l.apply_key_metadata(record("a", 90), cx);
    });
    assert_eq!(membership(&r), Some(false));
    // 90 -> -1: joins it again.
    r.run(cx, |l, cx| {
        l.apply_key_metadata(record("a", -1), cx);
    });
    assert_eq!(membership(&r), Some(true));
    // An unknown key is not stored.
    r.run(cx, |l, cx| assert!(!l.apply_key_metadata(record("nope", 5), cx)));
    assert_eq!(r.len(cx), 1);
}

#[gpui_kit::test]
fn none_type_value_removes_key(cx: &mut TestAppContext) {
    let r = loaded(cx, vec![info("a"), info("b")]);
    let mut gone = record("a", -2);
    gone.key_type = Arc::from("none");
    r.run(cx, |l, cx| {
        l.apply_key_metadata(gone, cx);
    });
    assert_eq!(r.raws(cx), ["b"]);
    assert!(r.events.borrow().contains(&KeyListEvent::Removed));
    assert!(r.stats().contains(&KeyStats { loaded: Some(1), total: None, total_delta: Some(-1) }));
}

#[gpui_kit::test]
fn upsert_created_puts_new_key_first(cx: &mut TestAppContext) {
    let r = loaded(cx, vec![info("a"), info("b")]);
    r.run(cx, |l, cx| l.upsert_created(record("c", -1), cx));
    assert_eq!(r.raws(cx), ["c", "a", "b"]);
    assert!(r.events.borrow().contains(&KeyListEvent::Upserted));
    assert!(!r.events.borrow().contains(&KeyListEvent::Replaced), "an upsert is its own cause");
    assert_eq!(r.list.read_with(cx, |l, _| l.store().index_of("a")), Some(1));
    assert!(r.stats().contains(&KeyStats { loaded: Some(3), total: None, total_delta: Some(1) }));
    r.take_events();

    // An existing key is replaced in place and the total does not change.
    let mut again = record("a", 30);
    again.key_type = Arc::from("list");
    r.run(cx, |l, cx| l.upsert_created(again, cx));
    assert_eq!(r.raws(cx), ["c", "a", "b"]);
    assert_eq!(r.list.read_with(cx, |l, _| l.store().get("a").map(|k| k.ttl)), Some(30));
    assert!(r.stats().contains(&KeyStats { loaded: Some(3), total: None, total_delta: Some(0) }));
}

#[gpui_kit::test]
fn ttl_countdown_is_local_and_clamps_at_zero(cx: &mut TestAppContext) {
    let now = Rc::new(std::cell::Cell::new(10_000));
    let mut short = info("short");
    short.ttl = 2;
    let r = rig(cx, settings(), move |_| Reply::Now(page_of(0, vec![short.clone(), info("none")], 2)));
    r.list.update(cx, |l, _| l.set_clock(fixed_clock(now.clone())));
    r.load(cx);
    let calls = r.fake.count();
    let (short_rec, none_rec) = r
        .list
        .read_with(cx, |l, _| (l.store().get("short").cloned().unwrap(), l.store().get("none").cloned().unwrap()));
    let at = |cx: &mut TestAppContext, rec: &KeyRecord, ms: i64| r.list.read_with(cx, |l, _| l.display_ttl(rec, ms));
    assert_eq!(at(cx, &short_rec, 10_000), 2);
    assert_eq!(at(cx, &short_rec, 11_000), 1);
    assert_eq!(at(cx, &short_rec, 12_999), 0);
    assert_eq!(at(cx, &short_rec, 60_000), 0, "clamped at zero, never the old server TTL");
    assert_eq!(at(cx, &none_rec, 60_000), -1);
    assert_eq!(r.fake.count(), calls, "the countdown asks the server nothing");

    // A detail write-back that drops the expiry ends the observation.
    r.run(cx, |l, cx| {
        l.apply_key_metadata(record("short", -1), cx);
    });
    assert!(!r.list.read_with(cx, |l, _| l.has_ttl_countdown()));
}

#[gpui_kit::test]
fn invalidate_while_scanning_restores_the_prefetch_scan_position(cx: &mut TestAppContext) {
    let (_tx, pending) = deferred();
    let mut pending = Some(pending);
    let r = rig(cx, settings(), move |c| match c.cursor() {
        0 => page(1, &["a"], 3),
        1 => page(2, &["b"], 0),
        2 => pending.take().expect("one deferred page"),
        _ => page(0, &["z"], 0),
    });
    r.load(cx);
    r.run(cx, |l, cx| l.fetch_all(cx));
    // Page 1 of the Fetch All is buffered and has moved the cursor on; page 2 is in flight.
    assert_eq!(r.fake.cursors(), [0, 1, 2]);
    r.take_events();
    r.run(cx, |l, cx| l.remove_key("a", cx));

    let s = r.status(cx);
    assert!(!s.fetching_all && s.has_more, "Load more must stay available");
    assert_eq!(s.last_total, 3);
    assert!(
        r.stats().contains(&KeyStats { loaded: Some(1), total: Some(3), total_delta: None }),
        "the pre-fetch stats are re-emitted: {:?}",
        r.stats()
    );
    r.load_more(cx);
    assert_eq!(
        *r.fake.cursors().last().unwrap(),
        1,
        "the next page is the one after the pre-fetch cursor, not after the buffered pages"
    );
}

#[gpui_kit::test]
fn invalidate_while_publishing_restores_scan_position_and_rows(cx: &mut TestAppContext) {
    let r = big_fetch(cx, 60_000);
    r.take_events();
    r.list.update(cx, |l, cx| l.fetch_all(cx));
    let list = r.list.clone();
    tick_until(cx, |cx| list.read_with(cx, |l, _| l.store().len()) > 1);
    assert_eq!(r.len(cx), 1 + 25_000);
    assert!(!r.status(cx).has_more, "the scan completed: cursor 0");

    // A rename during the publication: the rollback is announced before the slot changes.
    r.list.update(cx, |l, cx| l.rename_key("a", RawKey::from("aa"), Arc::from("aa"), cx));
    cx.run_until_parked();
    assert_eq!(r.raws(cx), ["aa"], "the publication was rolled back, then the first slot renamed");
    let s = r.status(cx);
    assert!(!s.fetching_all && s.has_more && s.last_total == 60_001);
    let events = r.take_events();
    let position = |wanted: &KeyListEvent| events.iter().position(|e| e == wanted);
    let (replaced, renamed) =
        (position(&KeyListEvent::Replaced).expect("Replaced"), position(&KeyListEvent::Renamed).expect("Renamed"));
    assert!(replaced < renamed, "{events:?}");
    assert!(events.contains(&KeyListEvent::Stats(KeyStats {
        loaded: Some(1),
        total: Some(60_001),
        total_delta: None
    })));
    assert!(!events.iter().any(|e| matches!(e, KeyListEvent::PublicationReady { .. })));
    // Load more continues from the pre-fetch cursor.
    r.load_more(cx);
    assert_eq!(*r.fake.cursors().last().unwrap(), 1);
}

/// A Load more sent while a Fetch All runs shares the cursor the Fetch All advances: once the Fetch All is
/// stopped, a late answer must not move the restored cursor past keys that were never shown.
#[gpui_kit::test]
fn load_more_during_fetch_all_cannot_apply_after_stop(cx: &mut TestAppContext) {
    let (tx_fetch, fetch) = deferred();
    let (tx_more, more) = deferred();
    let (mut fetch, mut more) = (Some(fetch), Some(more));
    let mut calls = 0;
    let r = rig(cx, settings(), move |_| {
        calls += 1;
        match calls {
            1 => page(1, &["a"], 100),
            2 => fetch.take().expect("the Fetch All page"),
            3 => more.take().expect("the Load more page"),
            _ => page(2, &["b"], 100),
        }
    });
    r.load(cx);
    r.run(cx, |l, cx| l.fetch_all(cx));
    r.run(cx, |l, cx| l.load_more(cx));
    assert!(r.status(cx).loading_more);
    r.run(cx, |l, cx| l.stop_fetch_all(cx));
    tx_fetch.send(page_of(0, vec![info("fetched")], 0)).unwrap();
    cx.run_until_parked();
    let s = r.status(cx);
    assert!(!s.fetching_all && s.has_more && !s.loading_more, "the Stop restored the state before the Fetch All");

    tx_more.send(page_of(7, vec![info("late")], 100)).unwrap();
    cx.run_until_parked();
    assert_eq!(r.raws(cx), ["a"], "the late page is dropped");
    // The cursor is the pre-fetch one: the next Load more continues from 1.
    r.load_more(cx);
    assert_eq!(*r.fake.cursors().last().unwrap(), 1);
    assert_eq!(r.raws(cx), ["a", "b"]);
}

/// The same answer after a Fetch All that completed would turn `has_more` back on.
#[gpui_kit::test]
fn load_more_during_fetch_all_cannot_apply_after_completion(cx: &mut TestAppContext) {
    let (tx_more, more) = deferred();
    let mut more = Some(more);
    let mut calls = 0;
    let r = rig(cx, settings(), move |_| {
        calls += 1;
        match calls {
            1 => page(1, &["a"], 100),
            2 => more.take().expect("the Load more page"),
            _ => Reply::Now(page_of(0, vec![info("fetched")], 0)),
        }
    });
    r.load(cx);
    r.run(cx, |l, cx| l.load_more(cx));
    r.run(cx, |l, cx| l.fetch_all(cx));
    assert_eq!(r.raws(cx), ["a", "fetched"]);
    assert!(!r.status(cx).has_more);
    tx_more.send(page_of(9, vec![info("late")], 100)).unwrap();
    cx.run_until_parked();
    let s = r.status(cx);
    assert!(!s.has_more && !s.loading_more, "a late page cannot reopen a finished scan");
    assert_eq!(r.raws(cx), ["a", "fetched"]);
}

#[gpui_kit::test]
fn settings_and_debug_carry_no_key_text(cx: &mut TestAppContext) {
    let r = rig(cx, settings(), |_| page(0, &["secret-key-name"], 1));
    r.search(cx, SearchMode::Key, "secret-pattern", false);
    r.load(cx);
    let call = &r.fake.keys_calls()[0];
    let rec = KeyRecord {
        key_raw: RawKey::from("secret-key-raw"),
        display: Arc::from("secret-display"),
        key_type: Arc::from("string"),
        ttl: 5,
        size: 7,
        preview: Arc::from("secret-preview"),
    };
    let spec = SearchSpec { mode: SearchMode::Value, text: "secret-search".into(), fuzzy: true };
    let event = KeyListEvent::Failed("secret failure text".into());
    let renamed = KeyListEvent::KeyRenamed { old: RawKey::from("secret-old"), new: RawKey::from("secret-new") };
    let tree_text = tree_debug_text();
    let values = ScanValues {
        connection_id: "c1".into(),
        db: 0,
        cursor: 0,
        pattern: "*".into(),
        query: "secret-query".into(),
        include_key_matches: true,
        count: 1,
    };
    let request = PageRequest {
        connection_id: "c1".into(),
        db: 0,
        cursor: 0,
        mode: SearchMode::Key,
        pattern: "secret-pattern".into(),
        query: "secret-query".into(),
        page_size: 1,
        fuzzy: false,
    };
    let pending = PendingSubtree { group_id: "secret-group".into(), path: vec!["secret-segment".into()], cursor: 9 };
    let debug = format!(
        "{call:?} {values:?} {request:?} {pending:?} {:?} {rec:?} {spec:?} {event:?} {renamed:?} {tree_text} {:?}",
        KeyWrite::SetString { key_raw: "secret-key-name".into(), value: "secret-value".into() },
        r.events.borrow(),
    );
    assert!(!debug.contains("secret"), "{debug}");
    assert!(!debug.contains("c2VjcmV0"), "no base64 of the key either: {debug}");
    assert!(debug.contains("c1"));
}

/// `Debug` of every tree and selection type, built from the key `secret:segment`.
fn tree_debug_text() -> String {
    use dbx_gpui::redis::tree::{flat_rows_of, FlatRows};
    use dbx_gpui::redis::tree::{leaf_id, KeyTree, NodeRef, Selection, SnapshotConfig, TreeItem};
    use dbx_gpui::widgets::virtual_list::RowId;
    let raw: RawKey = Arc::from("c2VjcmV0OnNlZ21lbnQ=");
    let item = TreeItem { raw: raw.clone(), display: Arc::from("secret:segment"), ttl: -1 };
    let tree = KeyTree::build_items([item.clone()].into_iter(), 0, ":");
    let group = tree.all_group_ids().remove(0);
    let leaf: RowId = Arc::from(leaf_id(0, &raw));
    let model_leaf = tree.node(&leaf).expect("leaf");
    let model_group = tree.node(&group).expect("group");
    let flat: FlatRows = flat_rows_of([item.clone()].into_iter(), 0);
    let flat_row = format!("{:?}", flat.ids().collect::<Vec<_>>().len());
    let cfg = SnapshotConfig {
        db: 0,
        separator: ":".into(),
        flat_rows: false,
        expand_all: false,
        expanded: [group.clone()].into_iter().collect(),
        no_expiry_only: false,
    };
    let mut selection = Selection::new();
    let mut store = KeyStore::new();
    store.append_unique(vec![info("secret:segment")]);
    selection.set_keys([store.records()[0].key_raw.clone()].into_iter(), true, &store, Some(&tree));
    selection.set_anchor(Some(leaf.clone()));
    let refs = (NodeRef::Leaf { id: leaf, raw }, NodeRef::Group { id: group });
    format!("{item:?} {model_leaf:?} {model_group:?} {flat_row} {cfg:?} {selection:?} {refs:?}")
}
