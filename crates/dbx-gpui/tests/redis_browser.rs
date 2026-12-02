//! The Redis browser tab (P5.2 Task 9): the splitter, the right-pane tabs, the typed slots, restore, flush,
//! pause and resume, over a fake `RedisKeyBackend` and fake detail and command panes. Every answer is
//! immediate or held on a oneshot channel; no sleeps.
//!
//! Vue: `RedisKeyBrowser.tabState.spec.ts:316,344`, `RedisKeyBrowser.expiry.spec.ts:766-800`,
//! `RedisKeyBrowser.vue:2823-2875`, `:2956-3012`, `:3139-3141`, `:3447-3512`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dbx_app::redis::{RedisBlob, RedisKeyInfo, RedisKeysExpiryResult, RedisScanResult, RedisValue, RedisValueData};
use dbx_core::db::redis_driver::RedisBlobEncoding;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::backend::{KeyWrite, RedisKeyBackend, ScanKeys, ScanValues};
use dbx_gpui::redis::browser::{
    BrowserSlots, CommandFactory, CommandPane, DetailFactory, DetailPane, RedisBrowser, SidePanel,
};
use dbx_gpui::redis::bus::{redis_bus, RedisBusEvent};
use dbx_gpui::redis::key_pane::KeyPaneEvent;
use dbx_gpui::redis::keylist::{KeyListEvent, KeyRecord, RawKey};
use dbx_gpui::theme::DbxTheme;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{
    div, point, prelude::*, px, size, AnyView, App, AppContext as _, Context, Entity, IntoElement, Modifiers,
    MouseButton, Render, Subscription, TestAppContext, VisualTestContext, Window,
};

type Page = Result<RedisScanResult, String>;

const WIDTH: f32 = 1200.;
const HEIGHT: f32 = 800.;

enum Reply {
    Now(Page),
    Later(oneshot::Receiver<Page>),
}

#[derive(Clone)]
struct Fake {
    calls: Arc<Mutex<Vec<ScanKeys>>>,
    connects: Arc<AtomicUsize>,
    connect_fails: bool,
    handler: Arc<Mutex<Box<dyn FnMut(&ScanKeys) -> Reply + Send>>>,
}

impl Fake {
    fn new(handler: impl FnMut(&ScanKeys) -> Reply + Send + 'static) -> Self {
        Fake {
            calls: Arc::default(),
            connects: Arc::default(),
            connect_fails: false,
            handler: Arc::new(Mutex::new(Box::new(handler))),
        }
    }

    fn scans(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn connects(&self) -> usize {
        self.connects.load(Ordering::SeqCst)
    }
}

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async { Err("not used by the browser".to_string()) })
}

impl RedisKeyBackend for Fake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        let fails = self.connect_fails;
        Box::pin(async move {
            if fails {
                Err("refused".to_string())
            } else {
                Ok(())
            }
        })
    }
    fn scan_keys_batch(&self, r: ScanKeys) -> BoxFuture<'static, Page> {
        self.calls.lock().unwrap().push(r.clone());
        let reply = (self.handler.lock().unwrap())(&r);
        Box::pin(async move {
            match reply {
                Reply::Now(page) => page,
                Reply::Later(rx) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
            }
        })
    }
    fn scan_values(&self, _: ScanValues) -> BoxFuture<'static, Page> {
        unused()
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

fn page(cursor: u64, keys: &[&str]) -> Page {
    Ok(RedisScanResult { cursor, keys: keys.iter().map(|k| info(k, -1)).collect(), total_keys: keys.len() as u64 })
}

fn keys_fake(keys: &'static [&'static str]) -> Fake {
    Fake::new(move |_| Reply::Now(page(0, keys)))
}

fn value(raw: &str, ttl: i64, redis_type: &str) -> RedisValue {
    RedisValue {
        key_display: raw.into(),
        key_raw: raw.into(),
        ttl,
        redis_type: redis_type.into(),
        data: RedisValueData::String {
            content: RedisBlob { raw_base64: "eA==".into(), encoding: RedisBlobEncoding::Utf8 },
            total_bytes: None,
            truncated: false,
        },
    }
}

// ----------------------------------------------------------------------------------------- fake panes

struct Stub(&'static str);

impl Render for Stub {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let id = self.0;
        div().id(id).debug_selector(move || id.to_string()).size_full()
    }
}

#[derive(Default)]
struct DetailLog {
    built: Vec<(String, String, Option<KeyRecord>)>,
    pauses: usize,
    resumes: usize,
    finds: usize,
    metadata: Vec<Option<KeyRecord>>,
    drops: usize,
    find_result: bool,
}

struct FakeDetail {
    log: Rc<RefCell<DetailLog>>,
    view: AnyView,
}

impl Drop for FakeDetail {
    fn drop(&mut self) {
        self.log.borrow_mut().drops += 1;
    }
}

impl DetailPane for FakeDetail {
    fn view(&self) -> AnyView {
        self.view.clone()
    }
    fn pause(&self, _: &mut App) {
        self.log.borrow_mut().pauses += 1;
    }
    fn resume(&self, _: &mut App) {
        self.log.borrow_mut().resumes += 1;
    }
    fn focus_find(&self, _: &mut Window, _: &mut App) -> bool {
        let mut log = self.log.borrow_mut();
        log.finds += 1;
        log.find_result
    }
    fn set_metadata(&self, metadata: Option<KeyRecord>, _: &mut App) {
        self.log.borrow_mut().metadata.push(metadata);
    }
}

fn detail_factory(log: Rc<RefCell<DetailLog>>) -> DetailFactory {
    Rc::new(move |args, _window, cx| {
        log.borrow_mut().built.push((args.key_raw.to_string(), args.key_display.to_string(), args.metadata));
        let view: AnyView = cx.new(|_| Stub("fake-detail")).into();
        Some(Rc::new(FakeDetail { log: log.clone(), view }) as Rc<dyn DetailPane>)
    })
}

#[derive(Default)]
struct CommandLog {
    built: usize,
    opened: usize,
    inserted: Vec<String>,
    executed: Vec<String>,
    cleared: usize,
}

struct FakeCommand {
    log: Rc<RefCell<CommandLog>>,
    view: AnyView,
}

impl CommandPane for FakeCommand {
    fn view(&self) -> AnyView {
        self.view.clone()
    }
    fn on_opened(&self, _: &mut Window, _: &mut App) {
        self.log.borrow_mut().opened += 1;
    }
    fn insert_command(&self, command: &str, _: &mut Window, _: &mut App) -> bool {
        self.log.borrow_mut().inserted.push(command.to_string());
        true
    }
    fn execute_command(&self, command: &str, _: &mut Window, _: &mut App) -> bool {
        self.log.borrow_mut().executed.push(command.to_string());
        true
    }
    fn clear_history(&self, _: &mut App) {
        self.log.borrow_mut().cleared += 1;
    }
}

fn command_factory(log: Rc<RefCell<CommandLog>>) -> CommandFactory {
    Rc::new(move |_connection, _db, _window, cx| {
        log.borrow_mut().built += 1;
        let view: AnyView = cx.new(|_| Stub("fake-command")).into();
        Some(Rc::new(FakeCommand { log: log.clone(), view }) as Rc<dyn CommandPane>)
    })
}

// -------------------------------------------------------------------------------------------- harness

struct Harness {
    browser: Entity<RedisBrowser>,
    cx: VisualTestContext,
    fake: Fake,
    detail: Rc<RefCell<DetailLog>>,
    command: Rc<RefCell<CommandLog>>,
    renamed: Rc<RefCell<Vec<(String, u32)>>>,
    list_events: Rc<RefCell<Vec<KeyListEvent>>>,
    _subscription: Subscription,
}

fn harness_with(cx: &mut TestAppContext, fake: Fake, with_detail: bool, with_command: bool) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let detail = Rc::new(RefCell::new(DetailLog { find_result: true, ..Default::default() }));
    let command = Rc::new(RefCell::new(CommandLog::default()));
    let renamed = Rc::new(RefCell::new(Vec::new()));
    let slots = BrowserSlots {
        detail: with_detail.then(|| detail_factory(detail.clone())),
        command: with_command.then(|| command_factory(command.clone())),
        key_renamed: Some({
            let renamed = renamed.clone();
            Rc::new(move |connection: &str, db: u32, _: &mut App| {
                renamed.borrow_mut().push((connection.to_string(), db))
            })
        }),
    };
    let backend: Rc<dyn RedisKeyBackend> = Rc::new(fake.clone());
    let window =
        cx.add_window(move |window, cx| RedisBrowser::with_slots("conn".into(), 0, backend, slots, window, cx));
    let browser = window.root(cx).expect("browser");
    let list_events = Rc::new(RefCell::new(Vec::new()));
    let sink = list_events.clone();
    let subscription = cx.update(|cx| {
        let list = browser.read(cx).key_pane().read(cx).key_list().clone();
        cx.subscribe(&list, move |_, event: &KeyListEvent, _| sink.borrow_mut().push(event.clone()))
    });
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
    let mut h = Harness { browser, cx, fake, detail, command, renamed, list_events, _subscription: subscription };
    h.settle();
    h
}

fn harness(cx: &mut TestAppContext, fake: Fake) -> Harness {
    harness_with(cx, fake, true, true)
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..5 {
            self.cx.run_until_parked();
        }
    }

    fn keys(&self) -> Vec<String> {
        self.browser.read_with(&self.cx, |browser, cx| {
            let store = browser.key_pane().read(cx).key_list().read(cx).store();
            (0..store.len() as u32).map(|ix| store.record(ix).key_raw.to_string()).collect()
        })
    }

    fn record(&self, raw: &str) -> Option<KeyRecord> {
        self.browser.read_with(&self.cx, |browser, cx| {
            browser.key_pane().read(cx).key_list().read(cx).store().get(raw).cloned()
        })
    }

    fn select(&mut self, raw: &str) {
        let raw: RawKey = raw.into();
        self.browser.update(&mut self.cx, |browser, cx| {
            browser.key_pane().clone().update(cx, |pane, cx| pane.select_key(Some(raw), cx))
        });
        self.settle();
    }

    /// The pane's own event again (the same raw selected twice).
    fn emit_selected(&mut self, raw: Option<&str>) {
        let raw: Option<RawKey> = raw.map(Into::into);
        self.browser.update(&mut self.cx, |browser, cx| {
            browser.key_pane().clone().update(cx, |_, cx| cx.emit(KeyPaneEvent::KeySelected(raw)))
        });
        self.settle();
    }

    fn deactivate(&mut self) {
        self.browser.update(&mut self.cx, |browser, cx| browser.on_deactivated(cx));
        self.settle();
    }

    fn activate(&mut self) {
        self.browser.update(&mut self.cx, |browser, cx| browser.on_activated(cx));
        self.settle();
    }

    fn panel(&mut self, panel: SidePanel) {
        self.browser.update_in(&mut self.cx, |browser, window, cx| browser.set_active_panel(panel, window, cx));
        self.settle();
    }

    fn flushed(&mut self, db: u32) {
        self.cx.update(|_, cx| {
            redis_bus(cx).update(cx, |_, cx| cx.emit(RedisBusEvent::DbFlushed { connection_id: "conn".into(), db }));
        });
        self.settle();
    }

    fn bounds(&mut self, selector: &'static str) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        self.cx.debug_bounds(selector)
    }

    fn exists(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.bounds(selector).expect("clickable element");
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.settle();
    }
}

// ----------------------------------------------------------------------------------------------- view

/// Build 4 lesson: the outermost view, mounted in a sized window, gives both panes a real height and width.
#[gpui_kit::test]
fn view_gives_every_pane_a_non_zero_size(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b", "c"]));
    for selector in ["redis-browser", "redis-key-pane-slot", "redis-key-pane", "redis-right-pane", "redis-side-body"] {
        let bounds = h.bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        assert!(f32::from(bounds.size.width) > 100. && f32::from(bounds.size.height) > 100., "{selector}: {bounds:?}");
    }
    let root = h.bounds("redis-browser").unwrap();
    assert!((f32::from(root.size.height) - HEIGHT).abs() < 1., "{root:?}");
    let right = h.bounds("redis-right-pane").unwrap();
    assert!((f32::from(right.size.height) - HEIGHT).abs() < 1., "{right:?}");
    let header = h.bounds("redis-side-header").unwrap();
    assert!(f32::from(header.size.height) > 20., "{header:?}");
    // The empty detail text is centred in a body that has a height.
    assert!(h.exists("redis-detail-empty"));
    // The key pane's list shows rows.
    assert!(h.exists("virtual-list-row-0"), "the key rows are built");
    // Selecting a key gives the detail pane a non-zero view too.
    h.select("a");
    let detail = h.bounds("fake-detail").expect("detail view");
    assert!(f32::from(detail.size.width) > 100. && f32::from(detail.size.height) > 100., "{detail:?}");
}

#[gpui_kit::test]
fn splitter_defaults_to_36_64_with_vue_minimums(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&[]));
    assert!((h.browser.read_with(&h.cx, |b, _| b.workspace_fraction()) - 0.64).abs() < 1e-6);
    let left = h.bounds("redis-key-pane-slot").unwrap();
    assert!((f32::from(left.size.width) - WIDTH * 0.36).abs() < 2., "{left:?}");
    let divider = h.bounds("redis-splitter").unwrap();
    assert!((f32::from(divider.size.width) - 1.).abs() < 0.6, "a 1 px divider: {divider:?}");
    assert!((f32::from(divider.size.height) - HEIGHT).abs() < 1.);

    // Dragging to the far left stops at the key pane's 24 % (the workspace pane is at most 76 %).
    let start = divider.center();
    h.cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    h.settle();
    h.cx.simulate_mouse_move(point(px(20.), start.y), MouseButton::Left, Modifiers::none());
    h.settle();
    assert!((h.browser.read_with(&h.cx, |b, _| b.workspace_fraction()) - 0.76).abs() < 1e-4);
    // And to the far right at the workspace pane's 36 %.
    h.cx.simulate_mouse_move(point(px(WIDTH - 20.), start.y), MouseButton::Left, Modifiers::none());
    h.settle();
    assert!((h.browser.read_with(&h.cx, |b, _| b.workspace_fraction()) - 0.36).abs() < 1e-4);
    h.cx.simulate_mouse_up(point(px(WIDTH - 20.), start.y), MouseButton::Left, Modifiers::none());
    h.settle();
    // The panes follow the fraction.
    let left = h.bounds("redis-key-pane-slot").unwrap();
    assert!((f32::from(left.size.width) - WIDTH * 0.64).abs() < 2., "{left:?}");
}

#[gpui_kit::test]
fn right_pane_tabs_are_four_pubsub_and_slowlog_disabled_command_follows_the_factory(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&[]));
    for selector in
        ["redis-side-tab-detail", "redis-side-tab-command", "redis-side-tab-pubsub", "redis-side-tab-slowlog"]
    {
        assert!(h.exists(selector), "{selector}");
    }
    h.browser.read_with(&h.cx, |b, _| {
        assert!(b.panel_enabled(SidePanel::Detail) && b.panel_enabled(SidePanel::Command));
        assert!(!b.panel_enabled(SidePanel::PubSub) && !b.panel_enabled(SidePanel::SlowLog));
    });
    // Clicking a disabled trigger does nothing.
    h.click("redis-side-tab-pubsub");
    h.click("redis-side-tab-slowlog");
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Detail);
    h.click("redis-side-tab-command");
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Command);
    h.click("redis-side-tab-detail");
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Detail);

    // Without a command slot the Command tab is drawn disabled, too.
    let mut bare = harness_with(cx, keys_fake(&[]), true, false);
    assert!(!bare.browser.read_with(&bare.cx, |b, _| b.panel_enabled(SidePanel::Command)));
    bare.click("redis-side-tab-command");
    assert_eq!(bare.browser.read_with(&bare.cx, |b, _| b.active_panel()), SidePanel::Detail);
}

#[gpui_kit::test]
fn detail_empty_text_until_a_pane_is_built(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a"]));
    assert!(h.exists("redis-detail-empty") && !h.exists("fake-detail"));
    h.select("a");
    assert!(!h.exists("redis-detail-empty") && h.exists("fake-detail"));
    // No detail slot (this plan's default): the empty text stays and nothing is built.
    let mut bare = harness_with(cx, keys_fake(&["a"]), false, false);
    bare.select("a");
    assert!(bare.exists("redis-detail-empty"));
    assert!(!bare.browser.read_with(&bare.cx, |b, _| b.has_detail_pane()));
}

#[gpui_kit::test]
fn key_selected_builds_a_pane_through_the_factory_and_none_drops_it(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    h.select("a");
    {
        let log = h.detail.borrow();
        assert_eq!(log.built.len(), 1);
        let (raw, display, metadata) = &log.built[0];
        assert_eq!((raw.as_str(), display.as_str()), ("a", "a"));
        assert_eq!(metadata.as_ref().map(|m| m.ttl), Some(-1), "the key's row goes with it");
        assert_eq!(log.drops, 0);
    }
    assert!(h.browser.read_with(&h.cx, |b, _| b.has_detail_pane()));
    h.browser.read_with(&h.cx, |b, cx| assert_eq!(b.selected_key(cx).map(|r| r.key_raw.to_string()), Some("a".into())));
    h.browser
        .update(&mut h.cx, |browser, cx| browser.key_pane().clone().update(cx, |pane, cx| pane.select_key(None, cx)));
    h.settle();
    assert!(!h.browser.read_with(&h.cx, |b, _| b.has_detail_pane()));
    assert_eq!(h.detail.borrow().drops, 1, "the pane is dropped when the selection clears");
}

#[gpui_kit::test]
fn same_raw_keeps_the_pane_other_raw_replaces_it(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    h.select("a");
    h.emit_selected(Some("a"));
    assert_eq!(h.detail.borrow().built.len(), 1, "the same raw keeps its pane");
    assert_eq!(h.detail.borrow().drops, 0);
    h.select("b");
    assert_eq!(h.detail.borrow().built.len(), 2);
    assert_eq!(h.detail.borrow().drops, 1, "the old pane is dropped on the other raw");
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.detail_key()), Some("b".into()));
}

#[gpui_kit::test]
fn activation_forwards_pause_and_resume_to_the_pane(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a"]));
    h.select("a");
    h.deactivate();
    assert_eq!(h.detail.borrow().pauses, 1);
    assert!(!h.browser.read_with(&h.cx, |b, _| b.is_active()));
    h.activate();
    assert_eq!(h.detail.borrow().resumes, 1);
    assert!(h.browser.read_with(&h.cx, |b, _| b.is_active()));
}

#[gpui_kit::test]
fn focus_search_prefers_the_detail_pane_when_active(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a"]));
    h.select("a");
    let focused = h.browser.update_in(&mut h.cx, |browser, window, cx| browser.focus_search(window, cx));
    assert!(focused);
    assert_eq!(h.detail.borrow().finds, 1, "the viewer's find took it");

    // The viewer declines: the key search takes the focus.
    h.detail.borrow_mut().find_result = false;
    let focused = h.browser.update_in(&mut h.cx, |browser, window, cx| browser.focus_search(window, cx));
    assert!(focused);
    assert_eq!(h.detail.borrow().finds, 2);

    // Another panel active: the viewer is not asked.
    h.panel(SidePanel::Command);
    let focused = h.browser.update_in(&mut h.cx, |browser, window, cx| browser.focus_search(window, cx));
    assert!(focused);
    assert_eq!(h.detail.borrow().finds, 2);
}

#[gpui_kit::test]
fn focus_search_returns_true_when_input_exists(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&[]));
    assert!(h.browser.update_in(&mut h.cx, |browser, window, cx| browser.focus_search(window, cx)));
}

#[gpui_kit::test]
fn key_loaded_refreshes_metadata_and_tells_the_pane(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    h.select("a");
    h.browser.update(&mut h.cx, |browser, cx| browser.key_loaded(&value("a", 90, "string"), cx));
    h.settle();
    assert_eq!(h.record("a").map(|r| r.ttl), Some(90));
    let log = h.detail.borrow();
    assert_eq!(log.metadata.len(), 1);
    assert_eq!(log.metadata[0].as_ref().map(|m| m.ttl), Some(90));
}

#[gpui_kit::test]
fn key_loaded_updates_row_metadata_without_rebuild(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    h.select("a");
    h.list_events.borrow_mut().clear();
    h.browser.update(&mut h.cx, |browser, cx| browser.key_loaded(&value("b", 30, "string"), cx));
    h.settle();
    assert_eq!(h.record("b").map(|r| r.ttl), Some(30));
    let events = h.list_events.borrow();
    assert!(events.iter().any(|e| matches!(e, KeyListEvent::MetadataChanged { .. })));
    assert!(!events.iter().any(|e| matches!(e, KeyListEvent::Replaced | KeyListEvent::Removed)), "{events:?}");
    assert_eq!(h.detail.borrow().built.len(), 1, "the open key's pane is not rebuilt");
    // A key the viewer found gone leaves the list (`redis_type` none).
    drop(events);
    h.browser.update(&mut h.cx, |browser, cx| browser.key_loaded(&value("b", -2, "none"), cx));
    h.settle();
    assert_eq!(h.keys(), vec!["a".to_string()]);
}

#[gpui_kit::test]
fn key_deleted_removes_row(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    h.select("a");
    h.browser.update(&mut h.cx, |browser, cx| browser.key_deleted("a", cx));
    h.settle();
    assert_eq!(h.keys(), vec!["b".to_string()]);
    assert!(!h.browser.read_with(&h.cx, |b, _| b.has_detail_pane()), "the open key is gone, so is its pane");
}

#[gpui_kit::test]
fn key_renamed_calls_the_slot_hook(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    h.browser.update(&mut h.cx, |browser, cx| browser.key_renamed("b", "c".into(), "c".into(), cx));
    h.settle();
    assert_eq!(*h.renamed.borrow(), vec![("conn".to_string(), 0)]);
}

#[gpui_kit::test]
fn key_renamed_moves_row_and_selection(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    h.select("a");
    h.browser.update(&mut h.cx, |browser, cx| browser.key_renamed("a", "z".into(), "z".into(), cx));
    h.settle();
    assert_eq!(h.keys(), vec!["z".to_string(), "b".to_string()]);
    assert_eq!(h.browser.read_with(&h.cx, |b, cx| b.key_pane().read(cx).selected()), Some("z".into()));
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.detail_key()), Some("z".into()), "the pane follows the new raw");
}

#[gpui_kit::test]
fn command_pane_is_built_once_and_the_history_button_follows_the_active_panel(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&[]));
    assert_eq!(h.command.borrow().built, 0, "not built until the first open");
    assert!(!h.exists("redis-clear-history"));
    h.panel(SidePanel::Command);
    assert_eq!((h.command.borrow().built, h.command.borrow().opened), (1, 1));
    assert!(h.exists("fake-command") && h.exists("redis-clear-history"));
    h.click("redis-clear-history");
    assert_eq!(h.command.borrow().cleared, 1);
    h.panel(SidePanel::Detail);
    assert!(!h.exists("redis-clear-history") && !h.exists("fake-command"));
    h.panel(SidePanel::Command);
    assert_eq!((h.command.borrow().built, h.command.borrow().opened), (1, 2), "built once, told every open");
    // Pub/Sub and Slow Log cannot be opened.
    h.panel(SidePanel::PubSub);
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Command);
}

#[gpui_kit::test]
fn insert_and_execute_command_forward_to_the_command_pane_and_are_false_without_one(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&[]));
    assert!(h.browser.update_in(&mut h.cx, |b, window, cx| b.insert_command("GET a", window, cx)));
    assert!(h.browser.update_in(&mut h.cx, |b, window, cx| b.execute_command("DBSIZE", window, cx)));
    assert_eq!(h.command.borrow().inserted, vec!["GET a".to_string()]);
    assert_eq!(h.command.borrow().executed, vec!["DBSIZE".to_string()]);
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Command);

    let mut bare = harness_with(cx, keys_fake(&[]), true, false);
    assert!(!bare.browser.update_in(&mut bare.cx, |b, window, cx| b.insert_command("GET a", window, cx)));
    assert!(!bare.browser.update_in(&mut bare.cx, |b, window, cx| b.execute_command("GET a", window, cx)));
    assert_eq!(bare.browser.read_with(&bare.cx, |b, _| b.active_panel()), SidePanel::Detail);
}

// ----------------------------------------------------------------------------------------- lifecycle

#[gpui_kit::test]
fn flushed_event_clears_loaded_keys(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    assert_eq!(h.keys().len(), 2);
    // A flush of another db is ignored.
    h.flushed(5);
    assert_eq!(h.keys().len(), 2);
    h.select("a");
    h.flushed(0);
    assert!(h.keys().is_empty());
    assert!(!h.browser.read_with(&h.cx, |b, _| b.has_detail_pane()), "the open key left with the keys");
}

#[gpui_kit::test]
fn hidden_tab_pauses_and_resume_reloads_empty(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(|_| Reply::Now(page(0, &[]))));
    assert_eq!(h.fake.scans(), 1, "the first load");
    h.deactivate();
    // A hidden tab ignores the bus (the listener exists only while active).
    h.flushed(0);
    assert_eq!(h.fake.scans(), 1, "a paused browser loads nothing");
    h.activate();
    assert_eq!(h.fake.scans(), 2, "resume reloads an empty list");
}

#[gpui_kit::test]
fn hidden_tab_keeps_loaded_keys_and_search_text(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b", "c"]));
    h.browser.update_in(&mut h.cx, |browser, window, cx| {
        browser.key_pane().clone().update(cx, |pane, cx| pane.set_search_text("a*", window, cx))
    });
    h.deactivate();
    h.activate();
    assert_eq!(h.keys().len(), 3, "no eviction: a hidden tab keeps its loaded keys");
    assert_eq!(h.fake.scans(), 1, "and does not reload them");
    assert_eq!(h.browser.read_with(&h.cx, |b, cx| b.key_pane().read(cx).search_text(cx)), "a*");
}

#[gpui_kit::test]
fn deactivated_discards_incomplete_fetch_all(cx: &mut TestAppContext) {
    let (hold, held) = oneshot::channel::<Page>();
    let held = Mutex::new(Some(held));
    let fake = Fake::new(move |req| match req.cursor {
        0 => Reply::Now(Ok(RedisScanResult { cursor: 7, keys: vec![info("a", -1), info("b", -1)], total_keys: 10 })),
        _ => match held.lock().unwrap().take() {
            Some(rx) => Reply::Later(rx),
            None => Reply::Now(page(0, &[])),
        },
    });
    let mut h = harness(cx, fake);
    h.browser.update(&mut h.cx, |browser, cx| {
        browser
            .key_pane()
            .clone()
            .update(cx, |pane, cx| pane.key_list().clone().update(cx, |list, cx| list.fetch_all(cx)))
    });
    h.settle();
    assert!(h.browser.read_with(&h.cx, |b, cx| b.key_pane().read(cx).key_list().read(cx).status().fetching_all));
    h.deactivate();
    let status = h.browser.read_with(&h.cx, |b, cx| b.key_pane().read(cx).key_list().read(cx).status());
    assert!(!status.fetching_all && status.fetch_all_loaded == 0);
    assert!(h.keys().is_empty(), "the incomplete session is discarded, so a resume cannot skip keys");
    drop(hold);
}

#[gpui_kit::test]
fn late_scan_from_previous_db_is_dropped(cx: &mut TestAppContext) {
    let (answer, held) = oneshot::channel::<Page>();
    let held = Mutex::new(Some(held));
    let fake = Fake::new(move |_| match held.lock().unwrap().take() {
        Some(rx) => Reply::Later(rx),
        None => Reply::Now(page(0, &[])),
    });
    let mut h = harness(cx, fake);
    assert!(h.keys().is_empty(), "the first scan is still in flight");
    h.flushed(0);
    answer.send(page(0, &["stale"])).ok();
    h.settle();
    assert!(h.keys().is_empty(), "the answer that left before the flush is dropped");
}

#[gpui_kit::test]
fn start_failure_logs_ids_only_and_still_loads(cx: &mut TestAppContext) {
    let mut fake = keys_fake(&["a"]);
    fake.connect_fails = true;
    let h = harness(cx, fake);
    assert_eq!(h.fake.connects(), 1, "the connection is ensured once");
    assert_eq!(h.fake.scans(), 1, "and the load goes on (it reports its own error)");
    assert_eq!(h.keys(), vec!["a".to_string()]);
}

#[gpui_kit::test]
fn ensure_connected_runs_on_every_activation(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a"]));
    h.deactivate();
    h.activate();
    h.deactivate();
    h.activate();
    assert_eq!(h.fake.connects(), 3, "one connect at start and one per later activation (RKB:2966-2975)");
}

#[gpui_kit::test]
fn paused_before_the_connection_is_ready_loads_nothing_until_resumed(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let fake = keys_fake(&["x"]);
    let backend: Rc<dyn RedisKeyBackend> = Rc::new(fake.clone());
    let window = cx.add_window(move |window, cx| {
        let mut browser = RedisBrowser::with_slots("conn".into(), 1, backend, BrowserSlots::default(), window, cx);
        browser.on_deactivated(cx);
        browser
    });
    let browser = window.root(cx).expect("browser");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_eq!(fake.connects(), 1, "the connection is ensured");
    assert_eq!(fake.scans(), 0, "a hidden browser loads nothing");
    browser.update(&mut cx, |browser, cx| browser.on_activated(cx));
    for _ in 0..5 {
        cx.run_until_parked();
    }
    assert_eq!(fake.scans(), 1, "the first activation loads");
}

// ------------------------------------------------------------------------------------ fix round (I5)

#[gpui_kit::test]
fn row_click_returns_to_detail_panel(cx: &mut TestAppContext) {
    let mut h = harness(cx, keys_fake(&["a", "b"]));
    h.panel(SidePanel::Command);
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Command);
    // A selection made by code (create key, rename) leaves the panel alone.
    h.select("a");
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Command);
    // A click on a key row brings the detail panel back (`onRowClick`, `RKB:1532`, `:1542`), also on the
    // key that is already selected.
    h.click("virtual-list-row-0");
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Detail);
    h.panel(SidePanel::Command);
    h.click("virtual-list-row-0");
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Detail);
}

#[gpui_kit::test]
fn browser_event_debug_hides_the_key(cx: &mut TestAppContext) {
    let _ = cx;
    let raw: RawKey = "c2VjcmV0OmtleQ==".into();
    let text = format!(
        "{:?} {:?} {:?}",
        dbx_gpui::redis::browser::RedisBrowserEvent::SelectionChanged(Some(raw.clone())),
        KeyPaneEvent::KeySelected(Some(raw.clone())),
        KeyPaneEvent::KeysDeleted(vec![raw.clone()]),
    );
    assert!(!text.contains("c2VjcmV0") && !text.contains("secret"), "{text}");
    assert!(text.contains("16 bytes") && text.contains("KeysDeleted(1)"), "{text}");
}

// ------------------------------------------------------------------- the real console (P5.4 Task 1)

use dbx_app::redis::{RedisCommandResult, RedisCommandSafety, RedisNodeEndpoint};
use dbx_core::history::HistoryEntry;
use dbx_gpui::redis::console::command_pane::command_factory as console_command_factory;
use dbx_gpui::redis::console_backend::RedisConsoleBackend;
use dbx_gpui::redis::docs::CommandDoc;

/// A console backend that answers `"OK"` to everything and remembers the commands.
#[derive(Clone, Default)]
struct ConsoleFake(Arc<Mutex<Vec<String>>>, Arc<AtomicUsize>);

impl RedisConsoleBackend for ConsoleFake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn execute(
        &self,
        _: &str,
        _: u32,
        command: &str,
        _: bool,
    ) -> BoxFuture<'static, Result<RedisCommandResult, String>> {
        self.0.lock().unwrap().push(command.to_string());
        let command = command.to_string();
        Box::pin(async move {
            Ok(RedisCommandResult { command, safety: RedisCommandSafety::Allowed, value: serde_json::json!("OK") })
        })
    }
    fn command_docs(&self, _: &str, _: u32) -> BoxFuture<'static, Result<Vec<CommandDoc>, String>> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Vec::new()) })
    }
    fn scan_completion_keys(&self, _: &str, _: u32) -> BoxFuture<'static, Result<Vec<String>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn cluster_master_nodes(&self, _: &str) -> BoxFuture<'static, Result<Vec<RedisNodeEndpoint>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn save_history(&self, _: HistoryEntry) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
    fn refresh_db_key_counts(&self, _: &str) -> BoxFuture<'static, Vec<(u32, u64)>> {
        Box::pin(async { Vec::new() })
    }
    fn scrub(&self, _: &str, text: String) -> BoxFuture<'static, String> {
        Box::pin(async move { text })
    }
}

#[gpui_kit::test]
fn docs_requested_when_command_opens(cx: &mut TestAppContext) {
    // `openCommandPanel` (`RKB:1997-2002`) asks for the command docs; opening again does not ask twice.
    let console = ConsoleFake::default();
    let docs = console.1.clone();
    let mut h = console_harness(cx, keys_fake(&[]), console);
    assert_eq!(docs.load(Ordering::SeqCst), 0, "nothing is asked before the panel opens");
    h.panel(SidePanel::Command);
    assert_eq!(docs.load(Ordering::SeqCst), 1, "the docs of the connection, once");
    h.panel(SidePanel::Detail);
    h.panel(SidePanel::Command);
    assert_eq!(docs.load(Ordering::SeqCst), 1, "the console remembers that it asked");
}

fn console_harness(cx: &mut TestAppContext, fake: Fake, console: ConsoleFake) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let slots = BrowserSlots { command: Some(console_command_factory(Rc::new(console))), ..BrowserSlots::default() };
    let backend: Rc<dyn RedisKeyBackend> = Rc::new(fake.clone());
    let window =
        cx.add_window(move |window, cx| RedisBrowser::with_slots("conn".into(), 0, backend, slots, window, cx));
    let browser = window.root(cx).expect("browser");
    let list_events = Rc::new(RefCell::new(Vec::new()));
    let sink = list_events.clone();
    let subscription = cx.update(|cx| {
        let list = browser.read(cx).key_pane().read(cx).key_list().clone();
        cx.subscribe(&list, move |_, event: &KeyListEvent, _| sink.borrow_mut().push(event.clone()))
    });
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
    let mut h = Harness {
        browser,
        cx,
        fake,
        detail: Rc::default(),
        command: Rc::default(),
        renamed: Rc::default(),
        list_events,
        _subscription: subscription,
    };
    h.settle();
    h
}

#[gpui_kit::test]
fn console_factory_enables_the_command_tab_pubsub_and_slowlog_stay_disabled(cx: &mut TestAppContext) {
    let mut h = console_harness(cx, keys_fake(&[]), ConsoleFake::default());
    let enabled = |h: &mut Harness, panel| h.browser.read_with(&h.cx, |b, _| b.panel_enabled(panel));
    assert!(enabled(&mut h, SidePanel::Command));
    assert!(enabled(&mut h, SidePanel::Detail));
    assert!(!enabled(&mut h, SidePanel::PubSub));
    assert!(!enabled(&mut h, SidePanel::SlowLog));
    // Opening the panel builds the console once; its transcript and input are drawn.
    h.panel(SidePanel::Command);
    assert!(h.browser.read_with(&h.cx, |b, _| b.has_command_pane()));
    assert!(h.exists("redis-console"), "the console fills the Command panel");
    let console = h.bounds("redis-console").unwrap();
    let body = h.bounds("redis-side-body").unwrap();
    assert!(
        f32::from(console.size.height) > 100. && f32::from(console.size.height) <= f32::from(body.size.height) + 1.
    );
}

#[gpui_kit::test]
fn browser_reloads_keys_on_keys_mutated(cx: &mut TestAppContext) {
    let console = ConsoleFake::default();
    let mut h = console_harness(cx, keys_fake(&["a"]), console.clone());
    let scans = h.fake.scans();
    assert!(h.browser.update_in(&mut h.cx, |b, window, cx| b.execute_command("SET a b", window, cx)));
    h.settle();
    assert_eq!(*console.0.lock().unwrap(), ["SET a b"]);
    assert_eq!(h.fake.scans(), scans + 1, "a mutating command reloads the key list");
    // A read does not.
    assert!(h.browser.update_in(&mut h.cx, |b, window, cx| b.execute_command("GET a", window, cx)));
    h.settle();
    assert_eq!(h.fake.scans(), scans + 1);
}

#[gpui_kit::test]
fn insert_command_opens_the_panel_and_returns_true(cx: &mut TestAppContext) {
    let mut h = console_harness(cx, keys_fake(&[]), ConsoleFake::default());
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Detail);
    assert!(h.browser.update_in(&mut h.cx, |b, window, cx| b.insert_command("GET a", window, cx)));
    h.settle();
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.active_panel()), SidePanel::Command);
    assert!(h.browser.read_with(&h.cx, |b, _| b.has_command_pane()));
    assert!(
        !h.browser.update_in(&mut h.cx, |b, window, cx| b.insert_command("   ", window, cx)),
        "an empty command is refused"
    );
}
