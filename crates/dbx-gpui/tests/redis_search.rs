//! P5.2 Task 6: the Redis key search row, the search history and the key templates. The pure helpers replay
//! `fixtures/redis-parity.json` (scripts/gpui/redis-parity.mjs, sections `history` and `templates`); the row runs
//! over a fake `RedisKeyBackend` and a real `SettingsStore` in a temp data dir. Written, not run (the view tests
//! run at Build 5); no sleeps: replies are immediate or held on a oneshot, and the timers use the test clock.
//!
//! Vue: `RedisKeyBrowser.searchHistory.spec.ts`, `lib/__tests__/redis/redisKeyTemplates.spec.ts`,
//! `RedisKeyBrowser.tabState.spec.ts:316,344`, `RedisKeyBrowser.infiniteScroll.spec.ts:951`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_app::redis::{RedisKeyInfo, RedisKeysExpiryResult, RedisScanResult, RedisValue};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{t, I18n, Locale};
use dbx_gpui::redis::backend::{KeyWrite, RedisKeyBackend, ScanKeys, ScanValues};
use dbx_gpui::redis::key_pane::KeyPane;
use dbx_gpui::redis::keylist::{KeyListSettings, SearchMode};
use dbx_gpui::redis::search::{self, history};
use dbx_gpui::redis::tree::leaf_id;
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::{Disposition, Normalized, SettingsStore};
use dbx_gpui::theme::DbxTheme;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{px, size, BackgroundExecutor, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/redis-parity.json");
const DB: u32 = 0;
const CONNECTION: &str = "conn";

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("redis-parity.json")
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a Vec<Value> {
    v[key].as_array().unwrap_or_else(|| panic!("fixture section {key}"))
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|items| items.iter().filter_map(|i| i.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

// ------------------------------------------------------------------------------------- pure helpers

#[test]
fn history_cases_replay_fixture() {
    let fixture = fixture();
    let history_section = &fixture["history"];
    assert_eq!(history_section["max"], json!(history::MAX_HISTORY_PER_SCOPE));
    for case in arr(history_section, "scopeKey") {
        let got = history::scope_key(case["connectionId"].as_str().unwrap(), case["db"].as_u64().unwrap() as u32);
        assert_eq!(got, case["result"].as_str().unwrap());
    }
    let scenarios = arr(history_section, "scenarios");
    assert!(scenarios.len() >= 42, "6 spec scenarios and 36 hand scenarios");
    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap();
        // A stored value that is not JSON is skipped by the settings layer: the store holds nothing.
        let mut store: Value =
            scenario["initial"].as_str().and_then(|text| serde_json::from_str(text).ok()).unwrap_or(Value::Null);
        for op in arr(scenario, "ops") {
            let scope = history::scope_key(op["connection"].as_str().unwrap(), op["db"].as_u64().unwrap() as u32);
            let arg = op["arg"].as_str().unwrap();
            let got = match op["op"].as_str().unwrap() {
                "remember" => history::remember(&mut store, &scope, arg),
                "forget" => history::forget(&mut store, &scope, arg),
                "load" => history::load(&store, &scope, arg),
                other => panic!("{name}: unknown op {other}"),
            };
            assert_eq!(got, strings(&op["result"]), "{name}: {op}");
        }
        assert_eq!(store, scenario["final"], "{name}: stored value");
    }
}

#[test]
fn forgetting_a_scope_keeps_the_order_of_the_others() {
    let mut store = Value::Null;
    for (connection, value) in [("c1", "a"), ("c2", "b"), ("c3", "c")] {
        history::remember(&mut store, &history::scope_key(connection, DB), value);
    }
    history::forget(&mut store, &history::scope_key("c2", DB), "b");
    let keys: Vec<&String> = store["scopes"].as_object().unwrap().keys().collect();
    assert_eq!(keys, [&history::scope_key("c1", DB), &history::scope_key("c3", DB)]);
}

#[test]
fn templates_cases_replay_fixture() {
    let fixture = fixture();
    let section = &fixture["templates"];
    let run = |name: &str, args: &Vec<Value>| -> Value {
        match name {
            "normalizeRedisKeyTemplates" => json!(search::normalize_templates_value(&args[0])),
            "resolveRedisKeyTemplates" => json!(search::resolve_templates(&strings(&args[0]), &strings(&args[1]))),
            "filterRedisKeyTemplates" => json!(search::filter_templates(&strings(&args[0]), args[1].as_str().unwrap())),
            "redisKeyTemplatesToTextarea" => json!(search::normalize_templates_value(&args[0]).join("\n")),
            other => panic!("unknown template fn {other}"),
        }
    };
    let mut replayed = 0;
    for list in ["harvest", "normalize", "resolve", "filter", "textarea"] {
        for case in arr(section, list) {
            let args = case["args"].as_array().unwrap();
            assert_eq!(run(case["fn"].as_str().unwrap(), args), case["result"], "{list}: {case}");
            replayed += 1;
        }
    }
    assert!(replayed >= 60, "{replayed} cases");
    // The list form of `normalize_templates` is the array branch of the same function.
    assert_eq!(search::normalize_templates(&[" a ".into(), "a".into(), String::new(), "b".into()]), ["a", "b"]);
}

/// The value Vue stores (`JSON.stringify` into `localStorage`) is read by the registry row and written back in
/// the same shape (R9), so an imported history keeps working.
#[test]
fn history_wire_shape_matches_imported_vue_value() {
    let vue =
        "{\"version\":1,\"scopes\":{\"conn\\u00010\":[\"monitor:job:*\",\"queue_update\"],\"other\\u00011\":[\"x\"]}}";
    let kind = match &dbx_gpui::settings::spec_for(history::HISTORY_KEY).expect("registered row").disposition {
        Disposition::Setting(kind) => kind,
        other => panic!("{other:?}"),
    };
    let Normalized::Exact(imported) = kind.parse_local_storage(vue) else { panic!("the Vue text parses as is") };

    let dir = tempfile::tempdir().unwrap();
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let mut settings = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).expect("settings");
    settings.set_raw(history::HISTORY_KEY, imported).expect("stored");

    let scope = history::scope_key("conn", 0);
    let mut store = settings.raw(history::HISTORY_KEY).cloned().expect("row");
    assert_eq!(history::load(&store, &scope, ""), ["monitor:job:*", "queue_update"]);
    history::remember(&mut store, &scope, "insert");
    settings.set_raw(history::HISTORY_KEY, store).expect("written");
    assert_eq!(
        settings.raw(history::HISTORY_KEY).cloned(),
        Some(json!({
            "version": 1,
            "scopes": {
                "conn\u{1}0": ["insert", "monitor:job:*", "queue_update"],
                "other\u{1}1": ["x"],
            },
        }))
    );
}

// --------------------------------------------------------------------------------------- the harness

type Page = Result<RedisScanResult, String>;

enum Reply {
    Now(Page),
    Later(oneshot::Receiver<Page>),
}

#[derive(Clone)]
struct Fake {
    scans: Arc<Mutex<Vec<ScanKeys>>>,
    values: Arc<Mutex<Vec<ScanValues>>>,
    handler: Arc<Mutex<Box<dyn FnMut(&ScanKeys) -> Reply + Send>>>,
}

impl Fake {
    fn new(handler: impl FnMut(&ScanKeys) -> Reply + Send + 'static) -> Self {
        Fake { scans: Arc::default(), values: Arc::default(), handler: Arc::new(Mutex::new(Box::new(handler))) }
    }

    fn scan_calls(&self) -> Vec<ScanKeys> {
        self.scans.lock().unwrap().clone()
    }

    fn value_calls(&self) -> Vec<ScanValues> {
        self.values.lock().unwrap().clone()
    }
}

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async { Err("not used by the search row".to_string()) })
}

impl RedisKeyBackend for Fake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn scan_keys_batch(&self, r: ScanKeys) -> BoxFuture<'static, Page> {
        self.scans.lock().unwrap().push(r.clone());
        let reply = (self.handler.lock().unwrap())(&r);
        Box::pin(async move {
            match reply {
                Reply::Now(page) => page,
                Reply::Later(rx) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
            }
        })
    }
    fn scan_values(&self, r: ScanValues) -> BoxFuture<'static, Page> {
        self.values.lock().unwrap().push(r);
        Box::pin(async { Ok(RedisScanResult { cursor: 0, keys: Vec::new(), total_keys: 0 }) })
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

fn info(display: &str, ttl: i64) -> RedisKeyInfo {
    RedisKeyInfo {
        key_display: display.to_string(),
        key_raw: display.to_string(),
        key_type: "string".into(),
        ttl,
        size: 0,
        value_preview: String::new(),
    }
}

fn page(cursor: u64, keys: &[(&str, i64)], total: u64) -> Page {
    Ok(RedisScanResult { cursor, keys: keys.iter().map(|(k, ttl)| info(k, *ttl)).collect(), total_keys: total })
}

fn one_page(keys: &[&str]) -> Fake {
    let keys: Vec<(String, i64)> = keys.iter().map(|k| (k.to_string(), -1)).collect();
    Fake::new(move |_| {
        let refs: Vec<(&str, i64)> = keys.iter().map(|(k, ttl)| (k.as_str(), *ttl)).collect();
        Reply::Now(page(0, &refs, keys.len() as u64))
    })
}

struct Options {
    connection_templates: Vec<&'static str>,
    global_templates: Vec<&'static str>,
}

impl Options {
    fn none() -> Self {
        Options { connection_templates: Vec::new(), global_templates: Vec::new() }
    }

    /// The templates the Vue spec's connection mock returns.
    fn vue() -> Self {
        Options { connection_templates: vec!["user:{$id}", "session:{$token}"], global_templates: Vec::new() }
    }
}

struct Harness {
    pane: Entity<KeyPane>,
    cx: VisualTestContext,
    fake: Fake,
    executor: BackgroundExecutor,
    _dir: tempfile::TempDir,
}

fn settings() -> KeyListSettings {
    KeyListSettings { page_size: 1000, separator: ":".into(), infinite_scroll: false, max_keys: 1_000_000 }
}

fn harness(cx: &mut TestAppContext, fake: Fake, options: Options) -> Harness {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let rt = services::runtime().unwrap();
    let store = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let mut editor = EditorSettingsView::load(&services.storage, rt);
    editor.set_raw("redisKeyTemplates", json!(options.global_templates));
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(store);
        cx.set_global(editor);
    });
    let backend: std::rc::Rc<dyn RedisKeyBackend> = std::rc::Rc::new(fake.clone());
    let window = cx.add_window(move |window, cx| KeyPane::new(CONNECTION.into(), DB, backend, settings(), window, cx));
    let pane = window.root(cx).expect("pane");
    let executor = cx.executor();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(400.), px(600.)));
    cx.update(|window, _| window.activate_window());
    let templates: Vec<String> = options.connection_templates.iter().map(|t| t.to_string()).collect();
    pane.update(&mut cx, |pane, cx| pane.set_connection_templates(templates, cx));
    let mut h = Harness { pane, cx, fake, executor, _dir: dir };
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..5 {
            self.cx.run_until_parked();
        }
    }

    fn advance(&mut self, millis: u64) {
        self.executor.advance_clock(Duration::from_millis(millis));
        self.settle();
    }

    fn start(&mut self) {
        self.pane.update(&mut self.cx, |pane, cx| pane.start(cx));
        self.settle();
    }

    fn scans(&self) -> usize {
        self.fake.scan_calls().len()
    }

    fn values(&self) -> usize {
        self.fake.value_calls().len()
    }

    fn read<R>(&self, f: impl FnOnce(&KeyPane, &gpui_kit::App) -> R) -> R {
        self.pane.read_with(&self.cx, |pane, cx| f(pane, cx))
    }

    fn status(&self) -> dbx_gpui::redis::keylist::ListStatus {
        self.read(|pane, cx| pane.key_list().read(cx).status())
    }

    fn text(&self) -> String {
        self.read(|pane, cx| pane.search_text(cx))
    }

    fn input_value(&self) -> String {
        self.read(|pane, cx| pane.search_input().read(cx).value().to_string())
    }

    /// Typing: the input shows the text and `onSearchInput` runs.
    fn type_text(&mut self, text: &str) {
        let text = text.to_string();
        self.pane.update_in(&mut self.cx, |pane, window, cx| pane.edit_search_text(&text, window, cx));
        self.settle();
    }

    fn focus_input(&mut self) {
        let input = self.read(|pane, _| pane.search_input().clone());
        self.cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        self.settle();
    }

    fn press(&mut self, keystrokes: &str) {
        self.focus_input();
        self.cx.simulate_keystrokes(keystrokes);
        self.settle();
    }

    fn click(&mut self, selector: &str) {
        let bounds = self
            .cx
            .debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
            .unwrap_or_else(|| panic!("{selector} is not drawn"));
        self.cx.simulate_click(bounds.center(), Modifiers::default());
        self.settle();
    }

    fn drawn(&mut self, selector: &str) -> bool {
        self.cx.debug_bounds(Box::leak(selector.to_string().into_boxed_str())).is_some()
    }

    fn history(&mut self) -> Vec<String> {
        self.cx.update(|_, cx| history::load(&history::read_history(cx), &history::scope_key(CONNECTION, DB), ""))
    }

    fn remember(&mut self, connection: &str, db: u32, value: &str) {
        let (connection, value) = (connection.to_string(), value.to_string());
        self.cx.update(|_, cx| {
            let mut store = history::read_history(cx);
            history::remember(&mut store, &history::scope_key(&connection, db), &value);
            history::write_history(cx, store);
        });
    }

    fn menu_items(&self) -> Vec<String> {
        self.read(|pane, _| pane.history_menu_items())
    }
}

// --------------------------------------------------------------------------------------- history

/// `searchHistory.spec.ts:332`.
#[gpui_kit::test]
fn remembers_submitted_pattern_and_fills_input_from_history(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::vue());
    h.start();
    h.type_text("monitor:job:*");
    h.press("enter");
    assert_eq!(h.history(), ["monitor:job:*"]);

    h.type_text("");
    h.click("redis-search-history-toggle");
    assert!(h.read(|pane, _| pane.history_menu_visible()) && h.drawn("redis-search-history-list"));
    assert_eq!(h.menu_items(), ["monitor:job:*"]);
    h.click("redis-search-history-item-0");

    assert_eq!(h.input_value(), "monitor:job:*");
    assert_eq!(h.text(), "monitor:job:*");
    assert!(!h.read(|pane, _| pane.history_menu_visible()) && !h.drawn("redis-search-history-list"));
}

/// `searchHistory.spec.ts:357`.
#[gpui_kit::test]
fn keeps_earlier_patterns_after_other_searches(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::vue());
    h.start();
    for pattern in ["queue_update", "insert"] {
        h.type_text(pattern);
        h.press("enter");
    }
    assert_eq!(h.history(), ["insert", "queue_update"]);
    // The input still holds the latest search; the list shows the earlier ones too.
    h.click("redis-search-history-toggle");
    assert_eq!(h.menu_items(), ["insert", "queue_update"]);
}

/// `searchHistory.spec.ts:375`.
#[gpui_kit::test]
fn forgets_one_entry(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::vue());
    h.remember(CONNECTION, DB, "cache:*");
    h.remember(CONNECTION, DB, "user:*");
    h.start();
    h.click("redis-search-history-toggle");
    assert_eq!(h.menu_items(), ["user:*", "cache:*"]);
    h.click("redis-search-history-forget-0");
    assert_eq!(h.history(), ["cache:*"]);
    assert_eq!(h.menu_items(), ["cache:*"]);
    assert!(h.read(|pane, _| pane.history_menu_visible()), "the list stays open");
}

/// `searchHistory.spec.ts:395`.
#[gpui_kit::test]
fn history_is_scoped_by_connection_and_db(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::vue());
    h.remember(CONNECTION, 0, "db0:*");
    h.remember(CONNECTION, 1, "db1:*");
    h.remember("other", 0, "other:*");
    h.start();
    h.click("redis-search-history-toggle");
    assert_eq!(h.menu_items(), ["db0:*"]);
}

/// `searchHistory.spec.ts:411`.
#[gpui_kit::test]
fn history_and_template_menus_are_exclusive(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::vue());
    h.remember(CONNECTION, DB, "legacy:*");
    h.start();
    h.focus_input();
    assert!(h.read(|pane, cx| pane.template_menu_visible(cx)) && h.drawn("redis-key-template-list"));
    assert!(!h.drawn("redis-search-history-list"));

    h.click("redis-search-history-toggle");
    assert!(h.drawn("redis-search-history-list"));
    assert!(!h.read(|pane, cx| pane.template_menu_visible(cx)) && !h.drawn("redis-key-template-list"));

    // Typing closes the history again and opens the templates.
    h.type_text("us");
    assert!(!h.read(|pane, _| pane.history_menu_visible()));
    assert!(h.read(|pane, cx| pane.template_menu_visible(cx)));
}

/// `searchHistory.spec.ts:429`.
#[gpui_kit::test]
fn empty_submission_is_not_remembered(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::vue());
    h.start();
    // Blank text keeps every template listed, so Enter picks the first one (as in Vue) and nothing loads.
    h.type_text("   ");
    h.press("enter");
    assert!(h.history().is_empty());
    // The cancel shortcut empties the text and reloads: an empty text is not remembered either.
    h.pane.update_in(&mut h.cx, |pane, window, cx| pane.cancel_search(window, cx));
    h.settle();
    assert!(h.history().is_empty());
    let mut store = h.cx.update(|_, cx| history::read_history(cx));
    assert!(history::forget(&mut store, &history::scope_key(CONNECTION, DB), "noop").is_empty());
}

// ---------------------------------------------------------------------------------------- typing

#[gpui_kit::test]
fn key_mode_typing_does_not_load(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a", "b"]), Options::none());
    h.start();
    assert_eq!(h.scans(), 1);
    h.pane.update(&mut h.cx, |pane, cx| pane.select_key(Some("a".into()), cx));
    h.type_text("us");
    h.type_text("user:*");
    h.advance(1000);
    assert_eq!(h.scans(), 1, "typing in key mode never scans");
    assert_eq!(h.values(), 0);
    let status = h.status();
    assert!(!status.search_pending && !status.has_more && !status.loading);
    assert_eq!(h.read(|pane, _| pane.selected()), None, "the typed edit clears the selection");
    assert_eq!(h.read(|pane, _| pane.checked_count()), 0);
    // The old rows stay until Enter.
    assert_eq!(h.read(|pane, _| pane.row_count()), 2);
}

/// `infiniteScroll.spec.ts:951`: an edit that is not submitted leaves the old cursor dead.
#[gpui_kit::test]
fn key_mode_typing_blocks_old_cursor(cx: &mut TestAppContext) {
    let held: Arc<Mutex<Vec<oneshot::Sender<Page>>>> = Arc::default();
    let sink = held.clone();
    let fake = Fake::new(move |req| {
        if req.cursor == 0 {
            return Reply::Now(page(7, &[("a", -1), ("b", -1)], 100));
        }
        let (tx, rx) = oneshot::channel();
        sink.lock().unwrap().push(tx);
        Reply::Later(rx)
    });
    let mut h = harness(cx, fake, Options::none());
    h.start();
    h.pane.update(&mut h.cx, |pane, cx| pane.load_more(cx));
    h.settle();
    assert!(h.fake.scan_calls().iter().any(|c| c.cursor == 7), "the next page is in flight");

    h.type_text("x");
    let calls = h.scans();
    for sender in held.lock().unwrap().drain(..) {
        sender.send(page(0, &[("c", -1)], 100)).ok();
    }
    h.settle();
    assert!(!h.status().has_more, "the cursor of the old pattern cannot continue");
    assert_eq!(h.read(|pane, _| pane.row_count()), 2, "the stale page was dropped");
    h.pane.update(&mut h.cx, |pane, cx| pane.load_more(cx));
    h.settle();
    assert_eq!(h.scans(), calls, "Load more has no cursor to continue");
}

#[gpui_kit::test]
fn value_mode_debounces_400ms_and_cancel_wins(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::none());
    h.start();
    // An empty value query scans keys; the switch with a text reloads through the value scan.
    h.type_text("seed");
    h.click("redis-mode-value");
    assert_eq!((h.scans(), h.values()), (1, 1), "the mode switch reloads");

    h.type_text("ab");
    assert!(h.status().search_pending);
    h.advance(399);
    assert_eq!(h.values(), 1);
    h.advance(1);
    assert_eq!(h.values(), 2, "the load starts at 400 ms");
    assert!(!h.status().search_pending);
    assert_eq!(h.fake.value_calls().last().unwrap().query, "ab");

    // A newer keystroke restarts the timer: one load for the last text.
    h.type_text("abc");
    h.advance(300);
    h.type_text("abcd");
    h.advance(300);
    assert_eq!(h.values(), 2);
    h.advance(100);
    assert_eq!(h.values(), 3);
    assert_eq!(h.fake.value_calls().last().unwrap().query, "abcd");

    // Enter loads at once and the timer it replaced does not load again.
    h.type_text("abcde");
    h.press("enter");
    assert_eq!(h.values(), 4);
    h.advance(1000);
    assert_eq!(h.values(), 4);

    // A pick from the history cancels the debounce and `search_pending`.
    h.type_text("zz");
    assert!(h.status().search_pending);
    h.click("redis-search-history-toggle");
    h.click("redis-search-history-item-0");
    assert!(!h.status().search_pending);
    h.advance(1000);
    assert_eq!(h.values(), 4);
}

#[gpui_kit::test]
fn enter_loads_in_key_mode(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a"]), Options::none());
    h.start();
    h.type_text("user:*");
    assert_eq!(h.scans(), 1);
    h.press("enter");
    assert_eq!(h.scans(), 2);
    assert_eq!(h.fake.scan_calls().last().unwrap().pattern, "user:*");
    assert_eq!(h.history(), ["user:*"]);
}

#[gpui_kit::test]
fn cancel_shortcut_clears_and_reloads(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a"]), Options::none());
    h.start();
    h.type_text("user:*");
    h.press("enter");
    assert_eq!(h.scans(), 2);
    h.press("escape");
    assert_eq!(h.text(), "");
    assert_eq!(h.input_value(), "");
    assert_eq!(h.scans(), 3);
    assert_eq!(h.fake.scan_calls().last().unwrap().pattern, "*");
}

// ------------------------------------------------------------------------------- mode and toggles

#[gpui_kit::test]
fn mode_switch_reloads(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a"]), Options::none());
    h.start();
    h.type_text("needle");
    h.click("redis-mode-value");
    assert_eq!((h.scans(), h.values()), (1, 1));
    assert_eq!(h.read(|pane, cx| pane.key_list().read(cx).search().mode), SearchMode::Value);
    assert_eq!(h.fake.value_calls().last().unwrap().query, "needle");
    h.click("redis-mode-all");
    assert_eq!(h.values(), 2);
    h.click("redis-mode-key");
    assert_eq!(h.scans(), 2);
    // The same mode again is a no-op.
    h.click("redis-mode-key");
    assert_eq!(h.scans(), 2);
}

#[gpui_kit::test]
fn fuzzy_toggle_reloads_key_mode_only(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a"]), Options::none());
    h.start();
    h.type_text("ab");
    h.click("redis-fuzzy-toggle");
    assert_eq!(h.scans(), 2);
    assert_eq!(h.fake.scan_calls().last().unwrap().pattern, "*ab*");
    assert!(h.read(|pane, cx| pane.key_list().read(cx).search().fuzzy));

    h.click("redis-mode-value");
    assert_eq!(h.values(), 1);
    assert!(!h.drawn("redis-fuzzy-toggle"), "the Fuzzy button is drawn in key mode only");
    h.pane.update_in(&mut h.cx, |pane, window, cx| pane.toggle_fuzzy(window, cx));
    h.settle();
    assert_eq!((h.scans(), h.values()), (2, 1), "no reload outside key mode");
    assert!(!h.read(|pane, cx| pane.key_list().read(cx).search().fuzzy));
}

#[gpui_kit::test]
fn no_expiry_toggle_disabled_while_fetching_all(cx: &mut TestAppContext) {
    let held: Arc<Mutex<Vec<oneshot::Sender<Page>>>> = Arc::default();
    let sink = held.clone();
    let fake = Fake::new(move |req| {
        if req.cursor == 0 {
            return Reply::Now(page(5, &[("a", -1), ("b", 100), ("c", -1)], 10));
        }
        let (tx, rx) = oneshot::channel();
        sink.lock().unwrap().push(tx);
        Reply::Later(rx)
    });
    let mut h = harness(cx, fake, Options::none());
    h.start();
    let rows_before = h.read(|pane, _| pane.row_count());
    assert_eq!(rows_before, 3);

    // A checked key is cleared by the toggle; only the keys without an expiry stay.
    let id = leaf_id(DB, "b");
    h.pane.update_in(&mut h.cx, |pane, window, cx| pane.toggle_check(&id.into(), false, window, cx));
    assert_eq!(h.read(|pane, _| pane.checked_count()), 1);
    h.click("redis-no-expiry-toggle");
    assert!(h.read(|pane, _| pane.no_expiry_only()));
    assert_eq!(h.read(|pane, _| pane.checked_count()), 0);
    assert_eq!(h.read(|pane, _| pane.row_count()), 2);
    assert_eq!(h.scans(), 1, "the toggle re-projects, it does not scan");
    h.click("redis-no-expiry-toggle");
    assert!(!h.read(|pane, _| pane.no_expiry_only()));
    assert_eq!(h.read(|pane, _| pane.row_count()), 3);

    // Fetch All holds the page after the first: the toggle is off.
    h.pane.update(&mut h.cx, |pane, cx| pane.key_list().update(cx, |list, cx| list.fetch_all(cx)));
    h.settle();
    assert!(h.status().fetching_all);
    h.click("redis-no-expiry-toggle");
    assert!(!h.read(|pane, _| pane.no_expiry_only()), "disabled while fetching all");
    h.pane.update(&mut h.cx, |pane, cx| pane.toggle_no_expiry(cx));
    assert!(!h.read(|pane, _| pane.no_expiry_only()));
}

#[gpui_kit::test]
fn placeholder_per_mode(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::none());
    h.start();
    let want = |h: &mut Harness, key: &str| h.cx.update(|_, cx| t(cx, key).to_string());
    let have = |h: &Harness| h.read(|pane, cx| pane.search_placeholder(cx).to_string());
    assert_eq!(have(&h), want(&mut h, "redis.pattern"));
    h.click("redis-fuzzy-toggle");
    assert_eq!(have(&h), want(&mut h, "redis.fuzzyPattern"));
    h.click("redis-mode-value");
    assert_eq!(have(&h), want(&mut h, "redis.valueSearchPlaceholder"));
    h.click("redis-mode-all");
    assert_eq!(have(&h), want(&mut h, "redis.allSearchPlaceholder"));
    h.click("redis-mode-key");
    assert_eq!(have(&h), want(&mut h, "redis.fuzzyPattern"));
    // The four texts differ, so the check above cannot pass by accident.
    let all: Vec<String> =
        ["redis.pattern", "redis.fuzzyPattern", "redis.valueSearchPlaceholder", "redis.allSearchPlaceholder"]
            .iter()
            .map(|key| want(&mut h, key))
            .collect();
    assert_eq!(all.iter().collect::<std::collections::HashSet<_>>().len(), 4, "{all:?}");
}

/// `tabState.spec.ts:316,344`: the text, mode, fuzzy and no-expiry flags live on the pane.
#[gpui_kit::test]
fn search_state_survives_hide_and_show(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a"]), Options::none());
    h.start();
    h.click("redis-fuzzy-toggle");
    h.click("redis-no-expiry-toggle");
    h.type_text("user");
    h.pane.update(&mut h.cx, |pane, cx| pane.pause(cx));
    h.settle();
    h.pane.update(&mut h.cx, |pane, cx| pane.resume(cx));
    h.settle();
    assert_eq!(h.text(), "user");
    assert_eq!(h.input_value(), "user");
    let spec = h.read(|pane, cx| pane.key_list().read(cx).search().clone());
    assert!(spec.fuzzy && spec.mode == SearchMode::Key);
    assert!(h.read(|pane, _| pane.no_expiry_only()));
}

// -------------------------------------------------------------------------------------- templates

#[gpui_kit::test]
fn templates_use_connection_list_over_global(cx: &mut TestAppContext) {
    let options =
        Options { connection_templates: vec!["conn:{$id}"], global_templates: vec!["global:{$id}", "other:{$id}"] };
    let mut h = harness(cx, one_page(&[]), options);
    h.start();
    assert_eq!(h.read(|pane, cx| pane.key_templates(cx)), ["conn:{$id}"]);
    h.focus_input();
    assert_eq!(h.read(|pane, cx| pane.template_suggestions(cx)), ["conn:{$id}"]);
    assert!(h.drawn("redis-key-template-0"));
    // Picking fills the input and closes the list (no search runs).
    h.click("redis-key-template-0");
    assert_eq!(h.input_value(), "conn:{$id}");
    assert!(!h.read(|pane, cx| pane.template_menu_visible(cx)));
    assert_eq!(h.scans(), 1);

    // An empty connection list inherits the global one; value mode offers none.
    h.pane.update(&mut h.cx, |pane, cx| pane.set_connection_templates(Vec::new(), cx));
    assert_eq!(h.read(|pane, cx| pane.key_templates(cx)), ["global:{$id}", "other:{$id}"]);
    h.type_text("OTH");
    assert_eq!(h.read(|pane, cx| pane.template_suggestions(cx)), ["other:{$id}"]);
    h.click("redis-mode-value");
    assert!(h.read(|pane, cx| pane.template_suggestions(cx)).is_empty());
}

#[gpui_kit::test]
fn menu_keys_move_pick_and_dismiss(cx: &mut TestAppContext) {
    let mut h =
        harness(cx, one_page(&[]), Options { connection_templates: vec!["t:one", "t:two"], global_templates: vec![] });
    h.remember(CONNECTION, DB, "old");
    h.remember(CONNECTION, DB, "new");
    h.start();
    // Templates: Down moves, Enter picks the highlighted one.
    h.focus_input();
    assert_eq!(h.read(|pane, _| pane.menu_selected_index()), Some(0));
    h.press("down");
    assert_eq!(h.read(|pane, _| pane.menu_selected_index()), Some(1));
    h.press("up");
    h.press("down");
    h.press("enter");
    assert_eq!(h.input_value(), "t:two");
    assert!(!h.read(|pane, cx| pane.template_menu_visible(cx)));
    assert_eq!(h.scans(), 1, "a pick does not search");

    // History: Down from nothing selects the first entry, Escape closes without clearing the text.
    h.click("redis-search-history-toggle");
    assert_eq!(h.read(|pane, _| pane.menu_selected_index()), None);
    h.press("down");
    assert_eq!(h.read(|pane, _| pane.menu_selected_index()), Some(0));
    h.press("escape");
    assert!(!h.read(|pane, _| pane.history_menu_visible()));
    assert_eq!(h.text(), "t:two");
    assert_eq!(h.scans(), 1, "Escape on an open menu does not reload");

    // Enter on the highlighted history entry fills the input.
    h.click("redis-search-history-toggle");
    h.press("down");
    h.press("down");
    h.press("enter");
    assert_eq!(h.input_value(), "old");
    assert_eq!(h.scans(), 1);
}

#[gpui_kit::test]
fn blur_dismisses_after_150ms(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&[]), Options::vue());
    h.remember(CONNECTION, DB, "legacy:*");
    h.start();
    h.focus_input();
    assert!(h.read(|pane, cx| pane.template_menu_visible(cx)));

    let other = h.read(|pane, _| pane.pane_focus_handle().clone());
    h.cx.update(|window, cx| window.focus(&other, cx));
    h.settle();
    h.advance(149);
    assert!(h.read(|pane, cx| pane.template_menu_visible(cx)), "still open at 149 ms");
    h.advance(1);
    assert!(!h.read(|pane, cx| pane.template_menu_visible(cx)));

    // The history list closes the same way.
    h.click("redis-search-history-toggle");
    assert!(h.read(|pane, _| pane.history_menu_visible()));
    h.focus_input();
    h.cx.update(|window, cx| window.focus(&other, cx));
    h.settle();
    h.advance(150);
    assert!(!h.read(|pane, _| pane.history_menu_visible()));
}

// ------------------------------------------------------------------------------------------- view

/// Build 4 lesson: mounted in a sized window the row has a size, and an open list builds its rows.
#[gpui_kit::test]
fn search_row_builds_in_a_sized_window(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a"]), Options::vue());
    h.remember(CONNECTION, DB, "one");
    h.remember(CONNECTION, DB, "two");
    h.start();
    let row = h.cx.debug_bounds("redis-key-search-row").expect("search row");
    assert!(f32::from(row.size.width) > 200.0 && f32::from(row.size.height) > 20.0, "{row:?}");
    let field = h.cx.debug_bounds("redis-search-field").expect("search field");
    assert!(f32::from(field.size.width) > 100.0 && f32::from(field.size.height) > 20.0, "{field:?}");
    assert!(h.drawn("redis-fuzzy-toggle") && h.drawn("redis-no-expiry-toggle") && h.drawn("redis-key-mode-group"));

    h.click("redis-search-history-toggle");
    let list = h.cx.debug_bounds("redis-search-history-list").expect("history list");
    assert!(f32::from(list.size.height) > 20.0 && f32::from(list.size.width) > 100.0, "{list:?}");
    assert!(h.drawn("redis-search-history-item-0") && h.drawn("redis-search-history-item-1"));
    // The empty list says so.
    h.click("redis-search-history-forget-0");
    h.click("redis-search-history-forget-0");
    assert!(h.drawn("redis-search-history-empty"));
}
