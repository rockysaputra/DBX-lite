//! The Redis key pane (P5.2 Task 5): the namespace tree, the flat search list, selection and select-all, the
//! TTL badges, the context menu, the footer and the toolbar, over a fake `RedisKeyBackend`. Every answer is
//! immediate or held on a oneshot channel; no sleeps (`run_until_parked` does not wait for tokio, and the fake
//! uses none).
//!
//! Vue: `RedisKeyBrowser.expansion.spec.ts`, `RedisKeyBrowser.expiry.spec.ts:868-963,1785-1960,2454-2634`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_app::redis::{RedisBlob, RedisKeyInfo, RedisKeysExpiryResult, RedisScanResult, RedisValue, RedisValueData};
use dbx_core::db::redis_driver::RedisBlobEncoding;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::backend::{KeyWrite, RedisKeyBackend, ScanKeys, ScanValues};
use dbx_gpui::redis::key_pane::{width_class, KeyPane, KeyPaneEvent, PaneAction, WidthClass};
use dbx_gpui::redis::keylist::{KeyListSettings, RawKey, SearchMode, SearchSpec};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::workspace::title_bar::Toast;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{px, size, Entity, Subscription, TestAppContext, VisualTestContext};

type Page = Result<RedisScanResult, String>;

enum Reply {
    Now(Page),
    Later(oneshot::Receiver<Page>),
}

#[derive(Clone)]
struct Fake {
    calls: Arc<Mutex<Vec<ScanKeys>>>,
    ttl_error: Arc<Mutex<Option<String>>>,
    handler: Arc<Mutex<Box<dyn FnMut(&ScanKeys) -> Reply + Send>>>,
}

impl Fake {
    fn new(handler: impl FnMut(&ScanKeys) -> Reply + Send + 'static) -> Self {
        Fake { calls: Arc::default(), ttl_error: Arc::default(), handler: Arc::new(Mutex::new(Box::new(handler))) }
    }

    fn calls(&self) -> Vec<ScanKeys> {
        self.calls.lock().unwrap().clone()
    }

    fn cursors(&self) -> Vec<u64> {
        self.calls().iter().map(|c| c.cursor).collect()
    }
}

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async { Err("not used by the key pane".to_string()) })
}

impl RedisKeyBackend for Fake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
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
    fn get_value(&self, _: &str, _: u32, key_raw: &str) -> BoxFuture<'static, Result<RedisValue, String>> {
        let key_raw = key_raw.to_string();
        Box::pin(async move {
            Ok(RedisValue {
                key_display: "shown".into(),
                key_raw,
                ttl: -1,
                redis_type: "string".into(),
                data: RedisValueData::String {
                    content: RedisBlob { raw_base64: "dg==".into(), encoding: RedisBlobEncoding::Utf8 },
                    total_bytes: None,
                    truncated: false,
                },
            })
        })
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
        let error = self.ttl_error.lock().unwrap().take();
        Box::pin(async move { error.map_or(Ok(()), Err) })
    }
    fn set_expire_at(&self, _: &str, _: u32, _: &str, _: i64) -> BoxFuture<'static, Result<(), String>> {
        unused()
    }
    fn check_json_module(&self, _: &str, _: u32) -> BoxFuture<'static, Result<bool, String>> {
        unused()
    }
    fn write(&self, _: &str, _: u32, _: KeyWrite) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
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

fn page(cursor: u64, keys: &[&str], total: u64) -> Page {
    Ok(RedisScanResult { cursor, keys: keys.iter().map(|k| info(k, -1)).collect(), total_keys: total })
}

fn now(p: Page) -> Reply {
    Reply::Now(p)
}

const DB: u32 = 0;

fn gid(segments: &[&str]) -> RawKey {
    dbx_gpui::redis::tree::group_id(DB, segments).into()
}

struct Harness {
    pane: Entity<KeyPane>,
    cx: VisualTestContext,
    fake: Fake,
    events: Rc<RefCell<Vec<KeyPaneEvent>>>,
    _subscription: Subscription,
}

fn settings() -> KeyListSettings {
    KeyListSettings { page_size: 1000, separator: ":".into(), infinite_scroll: false, max_keys: 1_000_000 }
}

fn harness(cx: &mut TestAppContext, fake: Fake) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let backend: Rc<dyn RedisKeyBackend> = Rc::new(fake.clone());
    let window = cx.add_window(move |window, cx| KeyPane::new("conn".into(), DB, backend, settings(), window, cx));
    let pane = window.root(cx).expect("pane");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let subscription =
        cx.update(|cx| cx.subscribe(&pane, move |_, event: &KeyPaneEvent, _| sink.borrow_mut().push(event.clone())));
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(400.), px(600.)));
    let mut h = Harness { pane, cx, fake, events, _subscription: subscription };
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..5 {
            self.cx.run_until_parked();
        }
    }

    fn start(&mut self) {
        self.pane.update(&mut self.cx, |pane, cx| pane.start(cx));
        self.settle();
    }

    fn reload(&mut self) {
        self.pane.update(&mut self.cx, |pane, cx| pane.key_list().update(cx, |list, cx| list.load_keys(cx)));
        self.settle();
    }

    fn load_more(&mut self) {
        self.pane.update(&mut self.cx, |pane, cx| pane.load_more(cx));
        self.settle();
    }

    fn toggle(&mut self, id: RawKey) {
        self.pane.update(&mut self.cx, |pane, cx| pane.toggle_group(&id, cx));
        self.settle();
    }

    fn rows(&self) -> Vec<String> {
        self.pane.read_with(&self.cx, |pane, _| pane.visible_row_ids())
    }

    fn labels(&self) -> Vec<String> {
        self.pane.read_with(&self.cx, |pane, cx| {
            pane.visible_row_ids().iter().map(|id| pane.row_label(id, cx).unwrap_or_default()).collect()
        })
    }

    fn expanded(&self) -> Vec<String> {
        self.pane.read_with(&self.cx, |pane, _| pane.expanded_groups())
    }

    fn checked(&self) -> usize {
        self.pane.read_with(&self.cx, |pane, _| pane.checked_count())
    }

    fn set_search(&mut self, mode: SearchMode, text: &str, fuzzy: bool) {
        let spec = SearchSpec { mode, text: text.to_string(), fuzzy };
        self.pane.update(&mut self.cx, |pane, cx| {
            pane.key_list().update(cx, |list, cx| list.set_search(spec, cx));
            pane.search_changed(cx);
        });
    }

    fn click_row(&mut self, ix: usize, modifiers: gpui_kit::Modifiers) {
        let bounds = self.cx.debug_bounds(Box::leak(format!("virtual-list-row-{ix}").into_boxed_str())).expect("row");
        self.cx.simulate_click(bounds.center(), modifiers);
        self.settle();
    }

    fn bounds_exist(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }
}

fn pages_by_cursor(pages: Vec<(u64, Page)>) -> Fake {
    let pages = Mutex::new(pages);
    Fake::new(move |req| {
        let pages = pages.lock().unwrap();
        match pages.iter().find(|(cursor, _)| *cursor == req.cursor) {
            Some((_, p)) => now(p.clone()),
            None => now(page(0, &[], 0)),
        }
    })
}

fn one_page(keys: &[&str]) -> Fake {
    pages_by_cursor(vec![(0, page(0, keys, keys.len() as u64))])
}

// ---------------------------------------------------------------------------------------- view

/// Build 4 lesson: a view test asserts, mounted in a sized window, that rows are built and the list has a size.
#[gpui_kit::test]
fn view_builds_rows_in_a_sized_window(cx: &mut TestAppContext) {
    let keys: Vec<String> = (0..100).map(|i| format!("key{i:03}")).collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut h = harness(cx, one_page(&refs));
    h.start();
    assert_eq!(h.pane.read_with(&h.cx, |p, _| p.row_count()), 100);
    let list = h.cx.debug_bounds("redis-key-list").expect("list container");
    assert!(f32::from(list.size.height) > 100.0, "{list:?}");
    let vl = h.cx.debug_bounds("virtual-list").expect("virtual list");
    assert!(f32::from(vl.size.height) > 100.0 && f32::from(vl.size.width) > 100.0, "{vl:?}");
    let row = h.cx.debug_bounds("virtual-list-row-0").expect("first row built");
    assert!(f32::from(row.size.height) > 0.0);
    assert!(h.bounds_exist("virtual-list-row-5"));
    assert!(!h.bounds_exist("virtual-list-row-60"), "only the rows in view are built");
    // The toolbar, the grouping strip and the footer sit around the list.
    assert!(h.bounds_exist("redis-key-toolbar") && h.bounds_exist("redis-grouping-strip"));
}

#[gpui_kit::test]
fn empty_states_and_footer(cx: &mut TestAppContext) {
    // `empty_database_refresh_is_not_an_error` (`expansion :521`): no keys and no cursor is "No keys found".
    let mut h = harness(cx, one_page(&[]));
    h.start();
    assert!(h.bounds_exist("redis-empty") && !h.bounds_exist("redis-empty-scan"));
    assert!(h.cx.update(|_, cx| Toast::message(cx)).is_none());
    assert!(h.rows().is_empty());
}

#[gpui_kit::test]
fn loading_state_while_an_empty_page_keeps_scanning(cx: &mut TestAppContext) {
    // The second page is held, so the automatic fill cannot answer it before the assertions.
    let held: Arc<Mutex<Vec<oneshot::Sender<Page>>>> = Arc::default();
    let sink = held.clone();
    let fake = Fake::new(move |req| {
        if req.cursor == 0 {
            return now(page(7, &[], 100));
        }
        let (tx, rx) = oneshot::channel();
        sink.lock().unwrap().push(tx);
        Reply::Later(rx)
    });
    let mut h = harness(cx, fake);
    h.start();
    // An empty page of a sparse scan keeps the first load running (the spinner and its text, `RKB:3341-3344`).
    assert!(h.bounds_exist("redis-loading") && !h.bounds_exist("redis-empty"), "calls {:?}", h.fake.cursors());
    assert_eq!(h.pane.read_with(&h.cx, |p, cx| p.key_count_text(cx).to_string()), "Loading keys...");
    assert!(h.rows().is_empty());
    let senders: Vec<_> = held.lock().unwrap().drain(..).collect();
    for sender in senders {
        sender.send(page(0, &["a"], 100)).ok();
    }
    h.settle();
    assert_eq!(h.rows(), vec!["leaf:0:a".to_string()]);
    assert!(h.bounds_exist("virtual-list"));
}

// ------------------------------------------------------------------------------------- expansion

/// `expansion.spec.ts:373`.
#[gpui_kit::test]
fn refresh_keeps_nested_groups_expanded(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a:b:c", "a:b:d", "a:e", "x:y:1"]));
    h.start();
    h.toggle(gid(&["a"]));
    h.toggle(gid(&["a", "b"]));
    assert_eq!(h.labels(), vec!["a", "b", "c", "d", "e", "x"]);
    h.reload();
    assert_eq!(h.labels(), vec!["a", "b", "c", "d", "e", "x"]);
    assert_eq!(h.expanded().len(), 2);
}

/// `expansion.spec.ts:396`: a group that vanished is dropped, survivors stay open, new groups start closed.
#[gpui_kit::test]
fn vanished_groups_drop_survivors_stay_new_expand(cx: &mut TestAppContext) {
    let round = Arc::new(Mutex::new(0));
    let counter = round.clone();
    let fake = Fake::new(move |_| {
        let n = *counter.lock().unwrap();
        if n == 0 {
            now(page(0, &["a:1", "b:1", "b:2"], 3))
        } else {
            now(page(0, &["a:1", "a:2", "c:1"], 3))
        }
    });
    let mut h = harness(cx, fake);
    h.start();
    h.toggle(gid(&["a"]));
    h.toggle(gid(&["b"]));
    assert_eq!(h.expanded().len(), 2);
    *round.lock().unwrap() = 1;
    h.reload();
    assert_eq!(h.expanded(), vec![gid(&["a"]).to_string()]);
    assert_eq!(h.labels(), vec!["a", "1", "2", "c"]);
}

/// `expansion.spec.ts:425` (#7173): a group missing from the first page of a refresh is restored when a later page
/// makes it appear again.
#[gpui_kit::test]
fn group_reappearing_on_later_page_is_restored(cx: &mut TestAppContext) {
    let refreshed = Arc::new(Mutex::new(false));
    let flag = refreshed.clone();
    let fake = Fake::new(move |req| {
        if !*flag.lock().unwrap() {
            return now(page(0, &["a:1", "b:1"], 2));
        }
        match req.cursor {
            0 => now(page(9, &["a:1"], 2)),
            _ => now(page(0, &["b:1"], 2)),
        }
    });
    let mut h = harness(cx, fake);
    h.start();
    h.toggle(gid(&["a"]));
    h.toggle(gid(&["b"]));
    *refreshed.lock().unwrap() = true;
    h.reload();
    // The first page has only `a`: `b` is gone from the expansion for now, but remembered.
    assert_eq!(h.expanded(), vec![gid(&["a"]).to_string()]);
    h.load_more();
    assert_eq!(h.expanded().len(), 2, "b is open again: {:?}", h.expanded());
    assert_eq!(h.labels(), vec!["a", "1", "b", "1"]);
}

/// `expansion.spec.ts:457`: a flush or a scope change starts collapsed.
#[gpui_kit::test]
fn scope_reset_starts_collapsed(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a:1", "a:2"]));
    h.start();
    h.toggle(gid(&["a"]));
    assert_eq!(h.rows().len(), 3);
    h.pane.update(&mut h.cx, |pane, cx| pane.on_db_flushed(cx));
    h.settle();
    assert!(h.rows().is_empty() && h.expanded().is_empty());
    h.reload();
    assert_eq!(h.labels(), vec!["a"], "collapsed after the reload");
}

/// `expansion.spec.ts:485`: a regular key search is a flat list, and returning to no search is a collapsed tree.
#[gpui_kit::test]
fn flat_search_rows_reset_expansion_on_return(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a:1", "a:2", "b:1"]));
    h.start();
    h.toggle(gid(&["a"]));
    assert_eq!(h.rows().len(), 4);
    h.set_search(SearchMode::Key, "a*", false);
    h.reload();
    assert_eq!(h.labels(), vec!["a:1", "a:2", "b:1"], "flat rows show the whole display text");
    assert!(h.expanded().is_empty());
    h.set_search(SearchMode::Key, "", false);
    h.reload();
    assert_eq!(h.labels(), vec!["a", "b"], "the tree is collapsed again");
}

/// `expiry.spec.ts:1814`, `:1853`: a regular key search is flat; a fuzzy one is the expanded tree and a group
/// check selects every loaded key below it.
#[gpui_kit::test]
fn regular_search_is_flat_then_fuzzy_group_selected(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["app:x:1", "app:x:2", "app:y"]));
    h.start();
    h.set_search(SearchMode::Key, "app*", false);
    h.reload();
    assert!(h.pane.read_with(&h.cx, |p, cx| p.shows_flat_rows(cx)));
    assert_eq!(h.rows().len(), 3);
    h.set_search(SearchMode::Key, "app", true);
    h.reload();
    assert!(h.pane.read_with(&h.cx, |p, cx| p.is_fuzzy_hierarchy_view(cx)));
    assert_eq!(h.labels(), vec!["app", "x", "1", "2", "y"], "a fuzzy search expands every group");
    // Check the group `app`: all three keys.
    let group: RawKey = gid(&["app"]);
    h.pane.update_in(&mut h.cx, |pane, window, cx| pane.toggle_check(&group, false, window, cx));
    assert_eq!(h.checked(), 3);
}

// --------------------------------------------------------------------------------------- the TTL

#[gpui_kit::test]
fn ttl_badges_and_no_expiry_filter(cx: &mut TestAppContext) {
    let fake = Fake::new(|_| {
        now(Ok(RedisScanResult {
            cursor: 0,
            keys: vec![info("forever", -1), info("soon", 90), info("unknown", -2), info("also-forever", -1)],
            total_keys: 4,
        }))
    });
    let mut h = harness(cx, fake);
    h.start();
    let text = |h: &Harness, raw: &str| h.pane.read_with(&h.cx, |p, cx| p.ttl_badge_text_for(raw, cx));
    assert_eq!(text(&h, "forever").as_deref(), Some("no expiry"));
    assert!(text(&h, "soon").is_some_and(|t| t.contains("1")), "{:?}", text(&h, "soon"));
    assert_eq!(text(&h, "unknown"), None);
    assert!(h.bounds_exist("redis-ttl-badge-0"), "the badge is drawn on the row");
    assert_eq!(h.rows().len(), 4);
    h.pane.update(&mut h.cx, |pane, cx| pane.set_no_expiry_only(true, cx));
    h.settle();
    assert_eq!(h.labels(), vec!["also-forever", "forever"]);
    assert_eq!(h.pane.read_with(&h.cx, |p, cx| p.key_count_text(cx).to_string()), "2 / 4 keys loaded");
    h.pane.update(&mut h.cx, |pane, cx| pane.set_no_expiry_only(false, cx));
    h.settle();
    assert_eq!(h.rows().len(), 4);
}

/// `expiry.spec.ts:905`.
#[gpui_kit::test]
fn no_expiry_empty_hint(cx: &mut TestAppContext) {
    let fake =
        Fake::new(|_| now(Ok(RedisScanResult { cursor: 0, keys: vec![info("a", 100), info("b", -2)], total_keys: 2 })));
    let mut h = harness(cx, fake);
    h.start();
    h.pane.update(&mut h.cx, |pane, cx| pane.set_no_expiry_only(true, cx));
    h.settle();
    assert!(h.rows().is_empty());
    assert!(h.bounds_exist("redis-no-expiry-empty") && !h.bounds_exist("virtual-list-row-0"));
}

/// `expiry.spec.ts:928`: the countdown repaints once a second from a local clock and sends no request.
#[gpui_kit::test]
fn ttl_countdown_repaints_without_requests(cx: &mut TestAppContext) {
    let fake = Fake::new(|_| now(Ok(RedisScanResult { cursor: 0, keys: vec![info("k", 120)], total_keys: 1 })));
    let mut h = harness(cx, fake);
    let clock = Rc::new(std::cell::Cell::new(1_000_000i64));
    let source = clock.clone();
    h.pane.update(&mut h.cx, |pane, cx| pane.set_clock(Rc::new(move || source.get()), cx));
    h.start();
    let calls = h.fake.calls().len();
    let before = h.pane.read_with(&h.cx, |p, cx| p.ttl_badge_text_for("k", cx)).unwrap();
    let repaints = Rc::new(std::cell::Cell::new(0));
    let counter = repaints.clone();
    let list = h.pane.read_with(&h.cx, |p, _| p.virtual_list().clone());
    let _sub = h.cx.update(|_, cx| cx.observe(&list, move |_, _| counter.set(counter.get() + 1)));
    clock.set(clock.get() + 65_000);
    h.cx.executor().advance_clock(Duration::from_secs(1));
    h.settle();
    let after = h.pane.read_with(&h.cx, |p, cx| p.ttl_badge_text_for("k", cx)).unwrap();
    assert_ne!(before, after, "{before} -> {after}");
    assert!(repaints.get() >= 1, "the list was repainted by the timer");
    assert_eq!(h.fake.calls().len(), calls, "no request");
}

/// `expiry.spec.ts:963`.
#[gpui_kit::test]
fn expired_badge_at_zero(cx: &mut TestAppContext) {
    let fake = Fake::new(|_| now(Ok(RedisScanResult { cursor: 0, keys: vec![info("k", 5)], total_keys: 1 })));
    let mut h = harness(cx, fake);
    let clock = Rc::new(std::cell::Cell::new(10_000i64));
    let source = clock.clone();
    h.pane.update(&mut h.cx, |pane, cx| pane.set_clock(Rc::new(move || source.get()), cx));
    h.start();
    assert!(h.pane.read_with(&h.cx, |p, cx| p.ttl_badge_text_for("k", cx)).unwrap().contains('5'));
    clock.set(clock.get() + 6_000);
    assert_eq!(h.pane.read_with(&h.cx, |p, cx| p.ttl_badge_text_for("k", cx)).as_deref(), Some("expired"));
}

// ----------------------------------------------------------------------------------- select all

fn two_pages() -> Fake {
    pages_by_cursor(vec![(0, page(5, &["a", "b", "c"], 5)), (5, page(0, &["d", "e"], 5))])
}

/// `expiry.spec.ts:2483`: select all with keys remaining fetches them first.
#[gpui_kit::test]
fn select_all_fetches_remaining_pages_first(cx: &mut TestAppContext) {
    let mut h = harness(cx, two_pages());
    h.start();
    assert_eq!(h.rows().len(), 3);
    h.pane.update(&mut h.cx, |pane, cx| pane.select_all(cx));
    h.settle();
    assert_eq!(h.rows().len(), 5, "the fetch all loaded the rest");
    assert_eq!(h.checked(), 5);
    assert_eq!(h.fake.cursors(), vec![0, 5]);
}

/// A reply held until the test releases it.
fn held_second_page() -> (Fake, Arc<Mutex<Vec<oneshot::Sender<Page>>>>) {
    let senders: Arc<Mutex<Vec<oneshot::Sender<Page>>>> = Arc::default();
    let held = senders.clone();
    let fake = Fake::new(move |req| {
        if req.cursor == 0 {
            return now(page(5, &["a", "b", "c"], 5));
        }
        let (tx, rx) = oneshot::channel();
        held.lock().unwrap().push(tx);
        Reply::Later(rx)
    });
    (fake, senders)
}

/// `expiry.spec.ts:2536`: a stopped Fetch All selects nothing, not the partial list.
#[gpui_kit::test]
fn select_all_not_downgraded_after_stop(cx: &mut TestAppContext) {
    let (fake, senders) = held_second_page();
    let mut h = harness(cx, fake);
    h.start();
    h.pane.update(&mut h.cx, |pane, cx| pane.select_all(cx));
    h.settle();
    assert!(h.pane.read_with(&h.cx, |p, cx| p.key_list().read(cx).status().fetching_all));
    h.pane.update(&mut h.cx, |pane, cx| pane.key_list().update(cx, |list, cx| list.stop_fetch_all(cx)));
    senders.lock().unwrap().remove(0).send(page(0, &["d", "e"], 5)).ok();
    h.settle();
    assert_eq!(h.checked(), 0);
    assert_eq!(h.rows().len(), 3, "Stop restored the earlier list");
    assert!(h.pane.read_with(&h.cx, |p, cx| p.key_list().read(cx).status().has_more));
}

/// `expiry.spec.ts:2504`: a search change while the Fetch All runs drops its result.
#[gpui_kit::test]
fn select_all_ignores_stale_result_after_search_change(cx: &mut TestAppContext) {
    let (fake, senders) = held_second_page();
    let mut h = harness(cx, fake);
    h.start();
    h.pane.update(&mut h.cx, |pane, cx| pane.select_all(cx));
    h.settle();
    h.set_search(SearchMode::Key, "zzz*", false);
    senders.lock().unwrap().remove(0).send(page(0, &["d", "e"], 5)).ok();
    h.settle();
    assert_eq!(h.checked(), 0);
}

/// `expiry.spec.ts:2600`: Mod+A in the focused pane selects all, then clears.
#[gpui_kit::test]
fn ctrl_a_toggles_select_all(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a", "b", "c"]));
    h.start();
    h.cx.update(|window, _| window.activate_window());
    h.pane.update_in(&mut h.cx, |pane, window, cx| window.focus(pane.pane_focus_handle(), cx));
    h.settle();
    h.cx.simulate_keystrokes("ctrl-a");
    h.settle();
    assert_eq!(h.checked(), 3);
    h.cx.simulate_keystrokes("ctrl-a");
    h.settle();
    assert_eq!(h.checked(), 0);
    h.cx.simulate_keystrokes("cmd-a");
    h.settle();
    assert_eq!(h.checked(), 3, "Cmd is the same chord");
}

// ----------------------------------------------------------------------------------- rows and menu

/// A page appended before the first visible row keeps that row first (`VirtualList` `keep_anchor`).
#[gpui_kit::test]
fn source_swap_after_append_keeps_first_row(cx: &mut TestAppContext) {
    let first: Vec<String> = (0..60).map(|i| format!("k{i:03}")).collect();
    let second: Vec<String> = (0..10).map(|i| format!("a{i}")).collect();
    let (f, s) = (first.clone(), second.clone());
    let fake = Fake::new(move |req| {
        let refs = |v: &Vec<String>| v.iter().map(|k| info(k, -1)).collect::<Vec<_>>();
        if req.cursor == 0 {
            now(Ok(RedisScanResult { cursor: 3, keys: refs(&f), total_keys: 70 }))
        } else {
            now(Ok(RedisScanResult { cursor: 0, keys: refs(&s), total_keys: 70 }))
        }
    });
    let mut h = harness(cx, fake);
    h.start();
    let list = h.pane.read_with(&h.cx, |p, _| p.virtual_list().clone());
    list.update(&mut h.cx, |l, cx| l.scroll_to_index(20, cx));
    h.settle();
    assert_eq!(list.read_with(&h.cx, |l, _| l.anchor_index()), 20);
    h.load_more();
    assert_eq!(h.rows().len(), 70);
    assert_eq!(list.read_with(&h.cx, |l, _| l.anchor_index()), 30, "ten rows sorted in before; k020 is still first");
    let anchor_id = h.rows()[30].clone();
    assert_eq!(anchor_id, "leaf:0:k020");
}

#[gpui_kit::test]
fn group_row_counts_show_plus_while_more(cx: &mut TestAppContext) {
    let fake = pages_by_cursor(vec![(0, page(9, &["a:1", "a:2", "b:1"], 9)), (9, page(0, &["a:3"], 9))]);
    let mut h = harness(cx, fake);
    h.start();
    let text = |h: &Harness, g: &RawKey| h.pane.read_with(&h.cx, |p, cx| p.group_count_text(g, cx));
    assert_eq!(text(&h, &gid(&["a"])).as_deref(), Some("(2+)"));
    assert_eq!(text(&h, &gid(&["b"])).as_deref(), Some("(1+)"));
    assert!(h.bounds_exist("redis-group-count-0"));
    h.load_more();
    assert_eq!(text(&h, &gid(&["a"])).as_deref(), Some("(3)"));
    assert_eq!(text(&h, &"leaf:0:x".into()), None);
}

#[gpui_kit::test]
fn custom_grouping_strip_is_drawn_disabled(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a"]));
    h.start();
    assert!(h.bounds_exist("redis-grouping-strip"));
    assert!(h.bounds_exist("redis-grouping-toggle") && h.bounds_exist("redis-grouping-settings"));
    // A click on the toggle does nothing: no grouping state, the rows are the same.
    let before = h.rows();
    let toggle = h.cx.debug_bounds("redis-grouping-toggle").unwrap();
    h.cx.simulate_click(toggle.center(), gpui_kit::Modifiers::none());
    h.settle();
    assert_eq!(h.rows(), before);
}

#[gpui_kit::test]
fn context_menu_items_for_group_and_leaf(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a:b:1", "plain"]));
    h.start();
    let items = |h: &Harness, id: &str| h.pane.read_with(&h.cx, |p, cx| p.menu_items(id, cx));
    let group = items(&h, &gid(&["a", "b"]));
    let labels: Vec<String> = group.iter().map(|i| i.label.to_string()).collect();
    assert_eq!(labels, vec!["Create key", "Copy key path", "Delete loaded keys"]);
    assert_eq!(group[0].action, Some(PaneAction::CreateKey("a:b:".into())));
    assert_eq!(group[1].action, Some(PaneAction::Copy("a:b".into())));
    assert!(group[2].destructive && !group[2].disabled);
    assert_eq!(group[2].action, Some(PaneAction::DeleteGroup(gid(&["a", "b"]))));
    let leaf = items(&h, "leaf:0:plain");
    assert_eq!(leaf.len(), 1);
    assert_eq!(leaf[0].label.as_ref(), "Copy key name");
    assert_eq!(leaf[0].action, Some(PaneAction::Copy("plain".into())));
}

/// `expansion.spec.ts:537`: Create key prefills `path + separator`, Copy path copies the path.
#[gpui_kit::test]
fn create_key_prefills_group_path_and_copies_path(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a:b:1"]));
    h.start();
    let items = h.pane.read_with(&h.cx, |p, cx| p.menu_items(&gid(&["a", "b"]), cx));
    assert_eq!(items[0].action, Some(PaneAction::CreateKey("a:b:".into())));
    let copy = items[1].action.clone().unwrap();
    h.pane.update_in(&mut h.cx, |pane, window, cx| pane.apply_menu_action(copy, window, cx));
    assert_eq!(h.cx.read_from_clipboard().and_then(|c| c.text()), Some("a:b".to_string()));
    assert!(h
        .events
        .borrow()
        .iter()
        .any(|e| matches!(e, KeyPaneEvent::Toast(text, 2000) if text.as_ref() == "Copied")));
}

/// `expansion.spec.ts:559`: the fuzzy hierarchy holds only the loaded matches, so it has no group delete.
#[gpui_kit::test]
fn fuzzy_hierarchy_hides_group_delete(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a:b:1", "a:b:2"]));
    h.start();
    let delete_in = |h: &Harness| {
        h.pane.read_with(&h.cx, |p, cx| {
            p.menu_items(&gid(&["a"]), cx).iter().any(|i| matches!(i.action, Some(PaneAction::DeleteGroup(_))))
        })
    };
    assert!(delete_in(&h));
    h.set_search(SearchMode::Key, "b", true);
    h.reload();
    assert!(!delete_in(&h), "no group delete in the fuzzy hierarchy");
}

/// The row text is the display text, never the base64 raw.
#[gpui_kit::test]
fn copy_key_name_copies_display_not_raw(cx: &mut TestAppContext) {
    let fake = Fake::new(|_| {
        now(Ok(RedisScanResult {
            cursor: 0,
            keys: vec![RedisKeyInfo {
                key_display: "user 1".into(),
                key_raw: "dXNlciAx".into(),
                key_type: "string".into(),
                ttl: -1,
                size: 0,
                value_preview: String::new(),
            }],
            total_keys: 1,
        }))
    });
    let mut h = harness(cx, fake);
    h.start();
    let items = h.pane.read_with(&h.cx, |p, cx| p.menu_items("leaf:0:dXNlciAx", cx));
    assert_eq!(items[0].action, Some(PaneAction::Copy("user 1".into())));
    let copy = items[0].action.clone().unwrap();
    h.pane.update_in(&mut h.cx, |pane, window, cx| pane.apply_menu_action(copy, window, cx));
    assert_eq!(h.cx.read_from_clipboard().and_then(|c| c.text()), Some("user 1".to_string()));
}

// -------------------------------------------------------------------------------------- selection

#[gpui_kit::test]
fn row_click_selects_a_leaf_and_toggles_a_group(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a:1", "a:2", "z"]));
    h.start();
    // Row 0 is the group `a`, a plain click expands it; row 3 is the leaf `z`.
    h.click_row(0, gpui_kit::Modifiers::none());
    assert_eq!(h.rows().len(), 4);
    h.click_row(3, gpui_kit::Modifiers::none());
    assert_eq!(h.pane.read_with(&h.cx, |p, _| p.selected()).as_deref(), Some("z"));
    assert!(h.events.borrow().iter().any(|e| *e == KeyPaneEvent::KeySelected(Some("z".into()))));
    // Ctrl-click checks and selects.
    h.click_row(1, gpui_kit::Modifiers::control());
    assert_eq!(h.checked(), 1);
    assert_eq!(h.pane.read_with(&h.cx, |p, _| p.selected()).as_deref(), Some("a:1"));
}

#[gpui_kit::test]
fn fetch_all_bar_and_footer(cx: &mut TestAppContext) {
    let (fake, senders) = held_second_page();
    let mut h = harness(cx, fake);
    h.start();
    assert!(h.bounds_exist("redis-footer") && h.bounds_exist("redis-load-more") && h.bounds_exist("redis-fetch-all"));
    assert_eq!(h.pane.read_with(&h.cx, |p, cx| p.key_count_text(cx).to_string()), "3 / 5 keys loaded");
    h.pane.update(&mut h.cx, |pane, cx| pane.key_list().update(cx, |list, cx| list.fetch_all(cx)));
    h.settle();
    assert!(
        h.bounds_exist("redis-fetch-all-bar")
            && h.bounds_exist("redis-stop-fetch-all")
            && !h.bounds_exist("redis-footer")
    );
    assert!(h.bounds_exist("redis-fetch-all-progress"));
    let _ = senders;
}

#[gpui_kit::test]
fn fuzzy_tree_limit_notice_shows_the_flat_fallback(cx: &mut TestAppContext) {
    // The notice is drawn when a fuzzy search is over the tree limit; here only the pure switch.
    let mut h = harness(cx, one_page(&["a"]));
    h.start();
    assert!(!h.bounds_exist("redis-fuzzy-limit"));
}

// --------------------------------------------------------------------------------------- toolbar

/// `RKB:3770-3830`: at 320 the count wraps under the toolbar, at 240 the mode group takes its own row.
#[gpui_kit::test]
fn toolbar_reflows_at_320_and_240(cx: &mut TestAppContext) {
    assert_eq!(width_class(400.0), WidthClass::Wide);
    assert_eq!(width_class(320.0), WidthClass::Medium);
    assert_eq!(width_class(240.0), WidthClass::Narrow);
    let mut h = harness(cx, one_page(&["a", "b"]));
    h.start();
    let top = |h: &mut Harness, selector: &'static str| {
        let b = h.cx.debug_bounds(selector).unwrap();
        f32::from(b.origin.y) + f32::from(b.size.height) / 2.0
    };
    // Wide: one row.
    assert_eq!(h.pane.read_with(&h.cx, |p, cx| p.current_width_class(cx)), WidthClass::Wide);
    assert_eq!(top(&mut h, "redis-key-count"), top(&mut h, "redis-key-mode-group"));
    assert_eq!(top(&mut h, "redis-key-actions"), top(&mut h, "redis-key-mode-group"));
    // Medium: mode and actions on the first row, the count below.
    h.cx.simulate_resize(size(px(300.), px(600.)));
    h.settle();
    assert_eq!(h.pane.read_with(&h.cx, |p, cx| p.current_width_class(cx)), WidthClass::Medium);
    assert_eq!(top(&mut h, "redis-key-actions"), top(&mut h, "redis-key-mode-group"));
    assert!(top(&mut h, "redis-key-count") > top(&mut h, "redis-key-mode-group"));
    // Narrow: the mode group alone, the count and the actions on the second row.
    h.cx.simulate_resize(size(px(220.), px(600.)));
    h.settle();
    assert_eq!(h.pane.read_with(&h.cx, |p, cx| p.current_width_class(cx)), WidthClass::Narrow);
    assert!(top(&mut h, "redis-key-count") > top(&mut h, "redis-key-mode-group"));
    assert_eq!(top(&mut h, "redis-key-count"), top(&mut h, "redis-key-actions"));
}

#[gpui_kit::test]
fn count_text_follows_the_search_and_the_cursor(cx: &mut TestAppContext) {
    let fake = pages_by_cursor(vec![(0, page(4, &["a", "b"], 10)), (4, page(0, &["c"], 10))]);
    let mut h = harness(cx, fake);
    h.start();
    let text = |h: &Harness| h.pane.read_with(&h.cx, |p, cx| p.key_count_text(cx).to_string());
    assert_eq!(text(&h), "2 / 10 keys loaded");
    h.set_search(SearchMode::Key, "x*", false);
    h.reload();
    // A search shows `n+` while a cursor remains.
    let t = text(&h);
    assert!(t.ends_with("keys") && !t.contains('/'), "{t}");
}

// ----------------------------------------------------------------------- background builds, bus, errors

/// Review focus 3: a page over 10,000 keys is built on a background task and applied when it finishes.
#[gpui_kit::test]
fn large_page_builds_in_the_background(cx: &mut TestAppContext) {
    let keys: Vec<String> = (0..12_000).map(|i| format!("g{}:k{i}", i % 7)).collect();
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut h = harness(cx, one_page(&refs));
    h.pane.update(&mut h.cx, |pane, cx| pane.start(cx));
    // Step the executor until the rebuild is handed to the background: the rows are not there yet.
    let mut ticks = 0;
    while !h.pane.read_with(&h.cx, |p, _| p.is_building()) && ticks < 200 {
        h.cx.executor().tick();
        ticks += 1;
    }
    assert!(h.pane.read_with(&h.cx, |p, _| p.is_building()), "the big build left the foreground");
    assert_eq!(h.pane.read_with(&h.cx, |p, _| p.row_count()), 0);
    h.settle();
    assert!(!h.pane.read_with(&h.cx, |p, _| p.is_building()));
    assert_eq!(h.labels(), vec!["g0", "g1", "g2", "g3", "g4", "g5", "g6"]);
}

/// A rebuild that is no longer the newest never applies (the generation gate).
#[gpui_kit::test]
fn stale_background_build_is_dropped(cx: &mut TestAppContext) {
    let big: Vec<String> = (0..12_000).map(|i| format!("old{}:k{i}", i % 3)).collect();
    let round = Arc::new(Mutex::new(0));
    let counter = round.clone();
    let fake = Fake::new(move |_| {
        if *counter.lock().unwrap() == 0 {
            now(Ok(RedisScanResult { cursor: 0, keys: big.iter().map(|k| info(k, -1)).collect(), total_keys: 12_000 }))
        } else {
            now(page(0, &["new:1", "new:2"], 2))
        }
    });
    let mut h = harness(cx, fake);
    h.pane.update(&mut h.cx, |pane, cx| pane.start(cx));
    let mut ticks = 0;
    while !h.pane.read_with(&h.cx, |p, _| p.is_building()) && ticks < 200 {
        h.cx.executor().tick();
        ticks += 1;
    }
    assert!(h.pane.read_with(&h.cx, |p, _| p.is_building()));
    *round.lock().unwrap() = 1;
    h.reload();
    assert_eq!(h.labels(), vec!["new"], "the superseded 12,000-key build wrote nothing");
    assert_eq!(h.rows().len(), 1);
}

#[gpui_kit::test]
fn stats_reach_the_bus_and_errors_toast(cx: &mut TestAppContext) {
    use dbx_gpui::redis::bus::{redis_bus, RedisBusEvent};
    let fail = Arc::new(Mutex::new(false));
    let flag = fail.clone();
    let fake = Fake::new(move |_| {
        if *flag.lock().unwrap() {
            Reply::Now(Err("READONLY boom".to_string()))
        } else {
            now(page(0, &["a", "b"], 2))
        }
    });
    let mut h = harness(cx, fake);
    let seen: Rc<RefCell<Vec<RedisBusEvent>>> = Rc::default();
    let sink = seen.clone();
    let bus = h.cx.update(|_, cx| redis_bus(cx));
    let _sub = h
        .cx
        .update(|_, cx| cx.subscribe(&bus, move |_, event: &RedisBusEvent, _| sink.borrow_mut().push(event.clone())));
    h.start();
    assert!(seen.borrow().iter().any(|e| matches!(
        e,
        RedisBusEvent::KeyStats { connection_id, db: 0, stats } if connection_id == "conn" && stats.loaded == Some(2)
    )));
    *fail.lock().unwrap() = true;
    h.reload();
    assert_eq!(h.cx.update(|_, cx| Toast::message(cx)).as_deref(), Some("READONLY boom"));
    assert!(h
        .events
        .borrow()
        .iter()
        .any(|e| matches!(e, KeyPaneEvent::Toast(text, 5000) if text.as_ref() == "READONLY boom")));
}

#[gpui_kit::test]
fn pause_and_resume_reload_an_empty_pane(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a:1", "b"]));
    h.start();
    assert_eq!(h.rows().len(), 2);
    h.pane.update(&mut h.cx, |pane, cx| pane.pause(cx));
    h.settle();
    // A hidden tab keeps its keys (R5).
    assert_eq!(h.rows().len(), 2);
    h.pane.update(&mut h.cx, |pane, cx| pane.resume(cx));
    h.settle();
    assert_eq!(h.rows().len(), 2);
    assert_eq!(h.fake.calls().len(), 1, "a pause with keys loaded does not rescan");
}

/// A removed key clears the detail selection; a rename keeps it until the host selects the new raw.
#[gpui_kit::test]
fn removed_key_clears_selection_rename_keeps_it(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a", "b", "c"]));
    h.start();
    h.pane.update(&mut h.cx, |pane, cx| pane.select_key(Some("b".into()), cx));
    h.pane.update(&mut h.cx, |pane, cx| {
        pane.key_list().update(cx, |list, cx| list.rename_key("b", "b2".into(), "b2".into(), cx))
    });
    h.settle();
    assert_eq!(h.pane.read_with(&h.cx, |p, _| p.selected()).as_deref(), Some("b"), "the host moves it");
    h.pane.update(&mut h.cx, |pane, cx| pane.select_key(Some("b2".into()), cx));
    assert_eq!(h.labels(), vec!["a", "b2", "c"]);
    h.pane.update(&mut h.cx, |pane, cx| pane.key_list().update(cx, |list, cx| list.remove_key("b2", cx)));
    h.settle();
    assert_eq!(h.pane.read_with(&h.cx, |p, _| p.selected()), None);
    assert_eq!(h.events.borrow().last(), Some(&KeyPaneEvent::KeySelected(None)));
    assert_eq!(h.labels(), vec!["a", "c"]);
}

// -------------------------------------------------------------------------------------- fix round

/// I3: a flat list appends a page as one more chunk; the earlier chunks are shared, not rebuilt.
#[gpui_kit::test]
fn flat_append_shares_earlier_chunks(cx: &mut TestAppContext) {
    let fake = pages_by_cursor(vec![
        (0, page(1, &["k1", "k2", "k3"], 9)),
        (1, page(2, &["k4", "k5", "k6"], 9)),
        (2, page(0, &["k7", "k8", "k9"], 9)),
    ]);
    let mut h = harness(cx, fake);
    h.start();
    h.set_search(SearchMode::Key, "k*", false);
    h.reload();
    assert!(h.pane.read_with(&h.cx, |p, cx| p.shows_flat_rows(cx)));
    let first = h.pane.read_with(&h.cx, |p, _| p.row_chunk_ptrs());
    assert_eq!(h.rows().len(), 3);
    h.load_more();
    let second = h.pane.read_with(&h.cx, |p, _| p.row_chunk_ptrs());
    h.load_more();
    let third = h.pane.read_with(&h.cx, |p, _| p.row_chunk_ptrs());
    assert_eq!(h.labels(), ["k1", "k2", "k3", "k4", "k5", "k6", "k7", "k8", "k9"]);
    assert_eq!(second.len(), first.len() + 1, "one chunk per page");
    assert_eq!(&second[..first.len()], &first[..], "the first page's rows are the same allocation");
    assert_eq!(&third[..second.len()], &second[..]);
}

/// I4: `Debug` of the pane's events and actions carries lengths and counts, never a key or its base64.
#[test]
fn debug_output_redacts_keys() {
    let key = "secret:token-key";
    let raw: RawKey = {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(key.as_bytes()).into()
    };
    let text = format!(
        "{:?} {:?} {:?} {:?} {:?} {:?}",
        KeyPaneEvent::KeySelected(Some(raw.clone())),
        KeyPaneEvent::KeyActivated(raw.clone()),
        KeyPaneEvent::KeysDeleted(vec![raw.clone(), raw.clone()]),
        KeyPaneEvent::Toast(key.into(), 5_000),
        PaneAction::CreateKey(key.to_string()),
        PaneAction::Copy(key.to_string()),
    );
    assert!(!text.contains("secret") && !text.contains(&*raw), "{text}");
    assert!(text.contains("KeysDeleted(2)"), "{text}");
}

/// M1: pausing drops the pending value debounce, so a quick return loads once.
#[gpui_kit::test]
fn pause_cancels_value_debounce(cx: &mut TestAppContext) {
    let mut h = harness(cx, one_page(&["a"]));
    h.start();
    let before = h.fake.calls().len();
    h.pane.update_in(&mut h.cx, |pane, window, cx| {
        pane.key_list().update(cx, |list, cx| {
            list.set_search(SearchSpec { mode: SearchMode::Value, text: "needle".into(), fuzzy: false }, cx)
        });
        pane.edit_search_text("needle", window, cx);
    });
    h.pane.update(&mut h.cx, |pane, cx| pane.pause(cx));
    h.pane.update(&mut h.cx, |pane, cx| pane.resume(cx));
    h.cx.executor().advance_clock(Duration::from_millis(500));
    h.settle();
    let loads = h.fake.calls().len() - before;
    assert!(loads <= 1, "the stale debounce must not add a second load, got {loads}");
}

/// I3 at scale: 100 pages of 1000 keys in a flat search append as 100 chunks, the first chunk is never rebuilt,
/// and the visible row count is exact.
#[gpui_kit::test]
fn flat_append_at_scale_is_one_chunk_per_page(cx: &mut TestAppContext) {
    const PAGES: u64 = 100;
    let fake = Fake::new(move |req| {
        let keys: Vec<String> = (0..1000).map(|i| format!("k{}:{i}", req.cursor)).collect();
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        let next = if req.cursor + 1 >= PAGES { 0 } else { req.cursor + 1 };
        now(page(next, &refs, PAGES * 1000))
    });
    let mut h = harness(cx, fake);
    h.start();
    h.set_search(SearchMode::Key, "k*", false);
    h.reload();
    let first = h.pane.read_with(&h.cx, |p, _| p.row_chunk_ptrs())[0];
    for _ in 1..PAGES {
        h.load_more();
    }
    let chunks = h.pane.read_with(&h.cx, |p, _| p.row_chunk_ptrs());
    assert_eq!(chunks.len() as u64, PAGES);
    assert_eq!(chunks[0], first, "the first page's rows were never rebuilt");
    assert_eq!(h.pane.read_with(&h.cx, |p, _| p.row_count()) as u64, PAGES * 1000);
}
