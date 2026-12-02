//! Redis key row actions (P5.2 Task 7): the expiry helpers, delete in chunks and the batch expiry dialog, over a
//! fake `RedisKeyBackend`. Every reply is immediate or held on a oneshot channel; there are no sleeps
//! (`run_until_parked` does not wait for tokio, and the fake uses none).
//!
//! Vue: `RedisKeyBrowser.vue:1643-1680,1753-1797,1811-1914`, `lib/redis/redisExpiry.ts`,
//! `RedisKeyBrowser.expiry.spec.ts:1394-1560,1956-2066`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use dbx_app::redis::{RedisKeyInfo, RedisKeysExpiryResult, RedisScanResult, RedisValue};
use dbx_gpui::connection_dialog::overlay::{self, OverlayHost};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::backend::{KeyWrite, RedisKeyBackend, ScanKeys, ScanValues};
use dbx_gpui::redis::batch_expiry::BatchExpiryDialog;
use dbx_gpui::redis::bus::{redis_bus, RedisBusEvent};
use dbx_gpui::redis::expiry::{
    apply_batch_policy, apply_policy, invalid_message_key, mode_for_ttl, parse_ttl, policy_call, validate_expiry,
    BatchExpirySummary, ExpiryCall, ExpiryInvalid, ExpiryMode, ExpiryPolicy,
};
use dbx_gpui::redis::key_pane::{KeyPane, KeyPaneEvent, PaneAction};
use dbx_gpui::redis::keylist::{KeyListSettings, RawKey, SearchMode, SearchSpec};
use dbx_gpui::redis::tree::{group_id, leaf_id};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::danger_confirm::DangerConfirmDialog;
use dbx_gpui::widgets::date_time_picker::{calendar_date_time_to_unix_seconds, LocalDateTime};
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{
    div, px, size, AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render, Styled as _,
    Subscription, TestAppContext, VisualTestContext, Window,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/redis-parity.json");
const DB: u32 = 0;
const CONN: &str = "conn";
const NOW_MS: i64 = 1_800_000_000_000;

fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

fn offset(secs: i64) -> i32 {
    dbx_gpui::platform::local_utc_offset_secs(secs)
}

fn unix(at: LocalDateTime) -> i64 {
    calendar_date_time_to_unix_seconds(at, &offset).expect("a valid wall-clock time")
}

// -------------------------------------------------------------------------------------------- the fake

enum Reply<T> {
    Now(Result<T, String>),
    Later(oneshot::Receiver<Result<T, String>>),
}

type Expiry = Result<RedisKeysExpiryResult, String>;

#[derive(Default)]
struct Inner {
    pages: Vec<(u64, Result<RedisScanResult, String>)>,
    scans: Vec<ScanKeys>,
    deletes: Vec<Vec<String>>,
    ttl: Vec<(Vec<String>, i64)>,
    expire_at: Vec<(Vec<String>, i64)>,
    single: Vec<String>,
    delete_replies: VecDeque<Reply<u64>>,
    expiry_replies: VecDeque<Reply<RedisKeysExpiryResult>>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Inner>>);

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async { Err("not used by the actions".to_string()) })
}

fn settle_reply<T: Send + 'static>(reply: Reply<T>) -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async move {
        match reply {
            Reply::Now(result) => result,
            Reply::Later(rx) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
        }
    })
}

impl Fake {
    fn with_pages(pages: Vec<(u64, Result<RedisScanResult, String>)>) -> Self {
        let fake = Fake::default();
        fake.0.lock().unwrap().pages = pages;
        fake
    }

    fn one_page(keys: Vec<RedisKeyInfo>) -> Self {
        let total = keys.len() as u64;
        Fake::with_pages(vec![(0, Ok(RedisScanResult { cursor: 0, keys, total_keys: total }))])
    }

    fn scans(&self) -> usize {
        self.0.lock().unwrap().scans.len()
    }

    fn deletes(&self) -> Vec<Vec<String>> {
        self.0.lock().unwrap().deletes.clone()
    }

    fn ttl(&self) -> Vec<(Vec<String>, i64)> {
        self.0.lock().unwrap().ttl.clone()
    }

    fn expire_at(&self) -> Vec<(Vec<String>, i64)> {
        self.0.lock().unwrap().expire_at.clone()
    }

    fn push_delete(&self, reply: Reply<u64>) {
        self.0.lock().unwrap().delete_replies.push_back(reply);
    }

    fn push_expiry(&self, reply: Reply<RedisKeysExpiryResult>) {
        self.0.lock().unwrap().expiry_replies.push_back(reply);
    }
}

impl RedisKeyBackend for Fake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn scan_keys_batch(&self, r: ScanKeys) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        let mut inner = self.0.lock().unwrap();
        inner.scans.push(r.clone());
        let page = inner
            .pages
            .iter()
            .find(|(cursor, _)| *cursor == r.cursor)
            .map(|(_, page)| page.clone())
            .unwrap_or(Ok(RedisScanResult { cursor: 0, keys: Vec::new(), total_keys: 0 }));
        Box::pin(async move { page })
    }
    fn scan_values(&self, _: ScanValues) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        unused()
    }
    fn get_value(&self, _: &str, _: u32, _: &str) -> BoxFuture<'static, Result<RedisValue, String>> {
        unused()
    }
    fn delete_keys(&self, _: &str, _: u32, key_raws: Vec<String>) -> BoxFuture<'static, Result<u64, String>> {
        let mut inner = self.0.lock().unwrap();
        let len = key_raws.len() as u64;
        inner.deletes.push(key_raws);
        match inner.delete_replies.pop_front() {
            Some(reply) => settle_reply(reply),
            None => Box::pin(async move { Ok(len) }),
        }
    }
    fn set_keys_ttl(&self, _: &str, _: u32, key_raws: Vec<String>, ttl: i64) -> BoxFuture<'static, Expiry> {
        let mut inner = self.0.lock().unwrap();
        let len = key_raws.len() as u64;
        inner.ttl.push((key_raws, ttl));
        match inner.expiry_replies.pop_front() {
            Some(reply) => settle_reply(reply),
            None => Box::pin(async move { Ok(RedisKeysExpiryResult { applied: len, missing_key_raws: Vec::new() }) }),
        }
    }
    fn set_keys_expire_at(&self, _: &str, _: u32, key_raws: Vec<String>, at: i64) -> BoxFuture<'static, Expiry> {
        let mut inner = self.0.lock().unwrap();
        let len = key_raws.len() as u64;
        inner.expire_at.push((key_raws, at));
        match inner.expiry_replies.pop_front() {
            Some(reply) => settle_reply(reply),
            None => Box::pin(async move { Ok(RedisKeysExpiryResult { applied: len, missing_key_raws: Vec::new() }) }),
        }
    }
    fn set_ttl(&self, _: &str, _: u32, key_raw: &str, ttl: i64) -> BoxFuture<'static, Result<(), String>> {
        self.0.lock().unwrap().single.push(format!("ttl {key_raw} {ttl}"));
        Box::pin(async { Ok(()) })
    }
    fn set_expire_at(&self, _: &str, _: u32, key_raw: &str, at: i64) -> BoxFuture<'static, Result<(), String>> {
        self.0.lock().unwrap().single.push(format!("expireat {key_raw} {at}"));
        Box::pin(async { Ok(()) })
    }
    fn check_json_module(&self, _: &str, _: u32) -> BoxFuture<'static, Result<bool, String>> {
        unused()
    }
    fn write(&self, _: &str, _: u32, _: KeyWrite) -> BoxFuture<'static, Result<(), String>> {
        unused()
    }
}

/// A key whose raw is the base64 of its display, as the backend returns it (R3).
fn info(display: &str, ttl: i64) -> RedisKeyInfo {
    RedisKeyInfo {
        key_display: display.to_string(),
        key_raw: b64(display),
        key_type: "string".into(),
        ttl,
        size: 0,
        value_preview: String::new(),
    }
}

fn infos(names: &[&str], ttl: i64) -> Vec<RedisKeyInfo> {
    names.iter().map(|name| info(name, ttl)).collect()
}

fn numbered(n: usize, ttl: i64) -> Vec<RedisKeyInfo> {
    (0..n).map(|i| info(&format!("k{i:04}"), ttl)).collect()
}

fn raws(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| b64(n)).collect()
}

// ------------------------------------------------------------------------------------ the pure helpers

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    futures::executor::block_on(future)
}

fn key_list(n: usize) -> Vec<RawKey> {
    (0..n).map(|i| RawKey::from(format!("k{i}"))).collect()
}

#[test]
fn expiry_cases_replay_fixture() {
    let f: Value = serde_json::from_str(FIXTURE).expect("fixture");
    let section = &f["expiry"];
    let mut replayed = 0;
    for case in section["parse"].as_array().unwrap() {
        let input = case["args"][0].as_str().unwrap();
        assert_eq!(parse_ttl(input), case["result"].as_i64(), "{case}");
        replayed += 1;
    }
    for case in section["mode"].as_array().unwrap() {
        let mode = mode_for_ttl(case["args"][0].as_i64().unwrap());
        let expected = if case["result"] == "ttl" { ExpiryMode::Ttl } else { ExpiryMode::None };
        assert_eq!(mode, expected, "{case}");
        replayed += 1;
    }
    for case in section["validate"].as_array().unwrap() {
        let mode = match case["mode"].as_str().unwrap() {
            "none" => ExpiryMode::None,
            "ttl" => ExpiryMode::Ttl,
            _ => ExpiryMode::At,
        };
        let date = case["date"].as_array().map(|d| {
            let n = |i: usize| d[i].as_u64().unwrap() as u32;
            LocalDateTime::new(d[0].as_i64().unwrap(), n(1), n(2), n(3), n(4), n(5))
        });
        let seconds = date.map(unix).unwrap_or(0);
        let now = seconds * 1000 + case["nowOffsetMs"].as_i64().unwrap();
        let got = validate_expiry(mode, case["ttl"].as_str().unwrap(), date, now);
        let want = &case["result"];
        if want["valid"].as_bool().unwrap() {
            let policy = got.clone().unwrap_or_else(|reason| panic!("{case}: {reason:?}"));
            match want["mode"].as_str().unwrap() {
                "none" => assert_eq!(policy, ExpiryPolicy::None, "{case}"),
                "ttl" => assert_eq!(policy, ExpiryPolicy::Ttl(want["ttl"].as_i64().unwrap()), "{case}"),
                _ => assert_eq!(policy, ExpiryPolicy::At(seconds), "{case}"),
            }
        } else {
            let reason = match want["reason"].as_str().unwrap() {
                "ttl" => ExpiryInvalid::Ttl,
                "date" => ExpiryInvalid::Date,
                _ => ExpiryInvalid::Past,
            };
            assert_eq!(got, Err(reason), "{case}");
        }
        replayed += 1;
    }
    let policies = &section["policies"];
    let policy_of = |name: &str| match name {
        "none" => ExpiryPolicy::None,
        "ttl" => ExpiryPolicy::Ttl(policies["ttl"]["ttl"].as_i64().unwrap()),
        _ => ExpiryPolicy::At(policies["at"]["expireAt"].as_i64().unwrap()),
    };
    for case in section["batch"].as_array().unwrap() {
        let fake = batch_fake(case);
        let keys: Vec<RawKey> =
            case["keys"].as_array().unwrap().iter().map(|k| RawKey::from(k.as_str().unwrap())).collect();
        let summary = block_on(apply_batch_policy(&fake, CONN, 3, &keys, &policy_of(case["policy"].as_str().unwrap())));
        let want = &case["summary"];
        assert_eq!(summary.applied, want["applied"].as_u64().unwrap(), "{case}");
        let failed: Vec<&str> = summary.failed.iter().map(|k| &**k).collect();
        let want_failed: Vec<&str> = want["failed"].as_array().unwrap().iter().map(|k| k.as_str().unwrap()).collect();
        assert_eq!(failed, want_failed, "{}", case["name"]);
        assert_eq!(
            summary.errors,
            want["errors"].as_array().unwrap().iter().map(|e| e.as_str().unwrap().to_string()).collect::<Vec<_>>()
        );
        // The calls: one per chunk, with the Vue lengths and the same command shape.
        let calls = case["calls"].as_array().unwrap();
        let (ttl_calls, at_calls) = (fake.ttl(), fake.expire_at());
        assert_eq!(ttl_calls.len() + at_calls.len(), calls.len(), "{}", case["name"]);
        for (ix, want_call) in calls.iter().enumerate() {
            let (batch, value, kind) = if want_call["kind"] == "ttl" {
                let (batch, value) = &ttl_calls[ix.min(ttl_calls.len() - 1)];
                (batch, *value, "ttl")
            } else {
                let (batch, value) = &at_calls[ix.min(at_calls.len() - 1)];
                (batch, *value, "expireAt")
            };
            assert_eq!(kind, want_call["kind"].as_str().unwrap());
            assert_eq!(batch.len() as u64, want_call["length"].as_u64().unwrap(), "{}", case["name"]);
            assert_eq!(value, want_call["value"].as_i64().unwrap());
            assert_eq!(batch.first().map(String::as_str), want_call["first"].as_str());
            assert_eq!(batch.last().map(String::as_str), want_call["last"].as_str());
        }
        replayed += 1;
    }
    assert!(replayed >= 60, "replayed {replayed}");
}

/// A backend that answers one fixture scenario: `missing` raws and rejecting calls.
fn batch_fake(case: &Value) -> Fake {
    let fake = Fake::default();
    let missing: Vec<String> = case["missing"]
        .as_array()
        .map(|m| m.iter().map(|k| k.as_str().unwrap().to_string()).collect())
        .unwrap_or_default();
    let throwing: Vec<u64> =
        case["throwOnCall"].as_array().map(|m| m.iter().map(|n| n.as_u64().unwrap()).collect()).unwrap_or_default();
    let keys: Vec<String> = {
        // The chunks of the deduplicated keys, to know which raws each call holds.
        let mut seen = std::collections::HashSet::new();
        case["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k.as_str().unwrap().to_string())
            .filter(|k| seen.insert(k.clone()))
            .collect()
    };
    for (ix, chunk) in keys.chunks(1000).enumerate() {
        if throwing.contains(&(ix as u64 + 1)) {
            fake.push_expiry(Reply::Now(Err(format!("boom {}", ix + 1))));
        } else {
            let gone: Vec<String> = chunk.iter().filter(|k| missing.contains(k)).cloned().collect();
            fake.push_expiry(Reply::Now(Ok(RedisKeysExpiryResult {
                applied: (chunk.len() - gone.len()) as u64,
                missing_key_raws: gone,
            })));
        }
    }
    fake
}

#[test]
fn validate_rejects_past_and_missing_date() {
    let at = LocalDateTime::new(2030, 6, 1, 12, 0, 0);
    let seconds = unix(at);
    assert_eq!(validate_expiry(ExpiryMode::At, "", None, 0), Err(ExpiryInvalid::Date));
    assert_eq!(validate_expiry(ExpiryMode::At, "", Some(at), seconds * 1000), Err(ExpiryInvalid::Past), "equal to now");
    assert_eq!(validate_expiry(ExpiryMode::At, "", Some(at), seconds * 1000 + 1), Err(ExpiryInvalid::Past));
    assert_eq!(validate_expiry(ExpiryMode::At, "", Some(at), seconds * 1000 - 1), Ok(ExpiryPolicy::At(seconds)));
    assert_eq!(validate_expiry(ExpiryMode::Ttl, "0", None, 0), Err(ExpiryInvalid::Ttl));
    assert_eq!(validate_expiry(ExpiryMode::Ttl, " 60 ", None, 0), Ok(ExpiryPolicy::Ttl(60)));
    assert_eq!(validate_expiry(ExpiryMode::None, "junk", None, 0), Ok(ExpiryPolicy::None));
    assert_eq!(invalid_message_key(ExpiryInvalid::Ttl), "redis.expiryTtlInvalid");
    assert_eq!(invalid_message_key(ExpiryInvalid::Date), "redis.expiryDateRequired");
    assert_eq!(invalid_message_key(ExpiryInvalid::Past), "redis.expiryDatePast");
}

#[test]
fn policy_call_maps_none_ttl_and_at() {
    assert_eq!(policy_call(&ExpiryPolicy::None), ExpiryCall::SetTtl(-1));
    assert_eq!(policy_call(&ExpiryPolicy::Ttl(45)), ExpiryCall::SetTtl(45));
    assert_eq!(policy_call(&ExpiryPolicy::At(1_735_689_600)), ExpiryCall::SetExpireAt(1_735_689_600));
}

#[test]
fn apply_policy_none_sends_minus_one_ttl() {
    let fake = Fake::default();
    block_on(apply_policy(&fake, CONN, 3, "key", &ExpiryPolicy::None)).unwrap();
    block_on(apply_policy(&fake, CONN, 3, "key", &ExpiryPolicy::Ttl(45))).unwrap();
    block_on(apply_policy(&fake, CONN, 3, "key", &ExpiryPolicy::At(1_735_689_600))).unwrap();
    assert_eq!(fake.0.lock().unwrap().single, ["ttl key -1", "ttl key 45", "expireat key 1735689600"]);
}

#[test]
fn batch_dedupes_and_chunks_by_1000() {
    let fake = Fake::default();
    let mut keys = key_list(2500);
    keys.extend(key_list(10));
    keys.insert(0, RawKey::from("k2499"));
    let summary = block_on(apply_batch_policy(&fake, CONN, 3, &keys, &ExpiryPolicy::Ttl(60)));
    let lengths: Vec<usize> = fake.ttl().iter().map(|(batch, _)| batch.len()).collect();
    assert_eq!(lengths, [1000, 1000, 500], "duplicates are sent once");
    assert_eq!(fake.ttl()[0].0[0], "k2499", "first-seen order");
    assert_eq!(summary.applied, 2500);
    assert!(summary.failed.is_empty() && summary.errors.is_empty());
    assert!(fake.expire_at().is_empty());
    let empty = block_on(apply_batch_policy(&fake, CONN, 3, &[], &ExpiryPolicy::None));
    assert_eq!(empty, BatchExpirySummary::default());
    assert_eq!(fake.ttl().len(), 3, "nothing is sent for an empty selection");
    let debug = format!("{summary:?}");
    assert!(!debug.contains("k0"), "Debug carries counts only: {debug}");
}

#[test]
fn batch_chunk_error_keeps_earlier_chunks() {
    let fake = Fake::default();
    fake.push_expiry(Reply::Now(Ok(RedisKeysExpiryResult { applied: 1000, missing_key_raws: vec![] })));
    fake.push_expiry(Reply::Now(Err("connection lost".into())));
    let summary = block_on(apply_batch_policy(&fake, CONN, 3, &key_list(2500), &ExpiryPolicy::None));
    assert_eq!(fake.ttl().len(), 3, "the chunk after the failure still runs");
    assert_eq!(summary.applied, 1000 + 500);
    assert_eq!(summary.failed.len(), 1000);
    assert_eq!(&*summary.failed[0], "k1000");
    assert_eq!(summary.errors, ["connection lost"]);
}

// --------------------------------------------------------------------------------------------- the view

struct HostView {
    pane: Entity<KeyPane>,
    overlay: Entity<OverlayHost>,
}

impl Render for HostView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.pane.clone()).child(self.overlay.clone())
    }
}

struct Harness {
    pane: Entity<KeyPane>,
    cx: VisualTestContext,
    fake: Fake,
    events: Rc<RefCell<Vec<KeyPaneEvent>>>,
    stats: Rc<RefCell<Vec<RedisBusEvent>>>,
    now: Rc<Cell<i64>>,
    _subscriptions: Vec<Subscription>,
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
    let slot: Rc<RefCell<Option<Entity<KeyPane>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let pane = cx.new(|cx| KeyPane::new(CONN.into(), DB, backend, settings(), window, cx));
        let overlay = OverlayHost::install(window, cx);
        *out.borrow_mut() = Some(pane.clone());
        let host = cx.new(|_| HostView { pane, overlay });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let pane = slot.borrow_mut().take().expect("pane");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let mut subscriptions =
        vec![cx
            .update(|cx| cx.subscribe(&pane, move |_, event: &KeyPaneEvent, _| sink.borrow_mut().push(event.clone())))];
    let stats = Rc::new(RefCell::new(Vec::new()));
    let sink = stats.clone();
    let bus = cx.update(|cx| redis_bus(cx));
    subscriptions.push(
        cx.update(|cx| cx.subscribe(&bus, move |_, event: &RedisBusEvent, _| sink.borrow_mut().push(event.clone()))),
    );
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(900.), px(700.)));
    let now = Rc::new(Cell::new(NOW_MS));
    let clock = now.clone();
    pane.update(&mut cx, |pane, cx| pane.set_clock(Rc::new(move || clock.get()), cx));
    let mut h = Harness { pane, cx, fake, events, stats, now, _subscriptions: subscriptions };
    h.cx.update(|window, _| window.activate_window());
    h.start();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..6 {
            self.cx.run_until_parked();
        }
    }

    fn start(&mut self) {
        self.pane.update(&mut self.cx, |pane, cx| pane.start(cx));
        self.settle();
    }

    fn select_all(&mut self) {
        self.pane.update(&mut self.cx, |pane, cx| pane.select_all(cx));
        self.settle();
    }

    fn check(&mut self, names: &[&str]) {
        for name in names {
            let id = leaf_id(DB, &b64(name));
            self.cx.update(|window, cx| {
                let pane = self.pane.clone();
                pane.update(cx, |pane, cx| pane.toggle_check(&id.clone().into(), false, window, cx))
            });
        }
        self.settle();
    }

    fn checked(&self) -> usize {
        self.pane.read_with(&self.cx, |pane, _| pane.checked_count())
    }

    fn stored(&self) -> usize {
        self.pane.read_with(&self.cx, |pane, cx| pane.key_list().read(cx).store().len())
    }

    fn ttl_of(&self, display: &str) -> Option<i64> {
        let raw = b64(display);
        self.pane.read_with(&self.cx, |pane, cx| pane.key_list().read(cx).store().get(&raw).map(|rec| rec.ttl))
    }

    fn toasts(&self) -> Vec<(String, u64)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                KeyPaneEvent::Toast(text, ms) => Some((text.to_string(), *ms)),
                _ => None,
            })
            .collect()
    }

    fn danger(&mut self) -> Option<Entity<DangerConfirmDialog>> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<DangerConfirmDialog>().ok())
        })
    }

    fn has_dialog(&mut self) -> bool {
        self.cx.update(|window, cx| overlay::host(window, cx).is_some_and(|host| host.read(cx).dialog().is_some()))
    }

    fn confirm(&mut self) {
        let dialog = self.danger().expect("the delete confirm");
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.confirm(window, cx)));
        self.settle();
    }

    fn delete_key(&mut self, name: &str) {
        let raw: RawKey = b64(name).into();
        self.cx.update(|window, cx| self.pane.clone().update(cx, |pane, cx| pane.request_key_delete(raw, window, cx)));
        self.settle();
    }

    fn delete_group(&mut self, segments: &[&str]) {
        let id = group_id(DB, segments);
        self.cx.update(|window, cx| {
            self.pane
                .clone()
                .update(cx, |pane, cx| pane.apply_menu_action(PaneAction::DeleteGroup(id.into()), window, cx))
        });
        self.settle();
    }

    fn delete_checked(&mut self) {
        self.cx.update(|window, cx| self.pane.clone().update(cx, |pane, cx| pane.request_batch_delete(window, cx)));
        self.settle();
    }

    fn open_expiry(&mut self) -> Entity<BatchExpiryDialog> {
        self.cx.update(|window, cx| self.pane.clone().update(cx, |pane, cx| pane.open_batch_expiry(window, cx)));
        self.settle();
        self.pane.read_with(&self.cx, |pane, _| pane.batch_expiry_dialog()).expect("the batch expiry dialog")
    }

    fn expiry(
        &mut self,
        dialog: &Entity<BatchExpiryDialog>,
        f: impl FnOnce(&mut BatchExpiryDialog, &mut Window, &mut Context<BatchExpiryDialog>),
    ) {
        self.cx.update(|window, cx| dialog.update(cx, |d, cx| f(d, window, cx)));
    }

    fn apply(&mut self, dialog: &Entity<BatchExpiryDialog>) {
        self.expiry(dialog, |d, window, cx| d.submit(window, cx));
        self.settle();
    }

    fn dialog_open(&self) -> bool {
        self.pane.read_with(&self.cx, |pane, _| pane.batch_expiry_dialog().is_some())
    }

    fn mutating(&self) -> bool {
        self.pane.read_with(&self.cx, |pane, _| pane.is_mutating())
    }
}

// ---------------------------------------------------------------------------------------------- delete

#[gpui_kit::test]
fn delete_leaf_after_confirmation(cx: &mut TestAppContext) {
    // `expiry :1558`: nothing is sent before the Confirm; then one request, and the key leaves the list.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b", "c"], -1)));
    h.delete_key("b");
    assert!(h.danger().is_some(), "the danger confirm is open");
    assert!(h.fake.deletes().is_empty(), "no request before the Confirm");
    let dialog = h.danger().unwrap();
    let (message, details, confirm) = h.cx.update(|_, cx| {
        let d = dialog.read(cx);
        (d.message_text(cx).to_string(), d.details_text().map(str::to_string), d.confirm_text(cx).to_string())
    });
    assert_eq!(message, "This delete operation may be irreversible. Continue?");
    assert_eq!(details.as_deref(), Some("b\n1 keys"));
    assert_eq!(confirm, "Confirm Delete");
    h.confirm();
    assert_eq!(h.fake.deletes(), [raws(&["b"])]);
    assert!(!h.has_dialog(), "the run closes the dialog");
    assert_eq!(h.stored(), 2);
    assert!(!h.mutating());
    assert!(h.events.borrow().iter().any(|e| matches!(e, KeyPaneEvent::KeysDeleted(keys) if keys.len() == 1)));
    assert_eq!(h.fake.scans(), 1, "no rescan after a good delete");
}

#[gpui_kit::test]
fn cancelling_the_confirm_deletes_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::one_page(infos(&["a"], -1)));
    h.delete_key("a");
    let dialog = h.danger().unwrap();
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.cancel(window, cx)));
    h.settle();
    assert!(h.fake.deletes().is_empty());
    assert_eq!(h.stored(), 1);
    assert!(!h.mutating());
}

#[gpui_kit::test]
fn delete_sends_raw_not_display(cx: &mut TestAppContext) {
    // The raw is the base64 of the bytes; the display is for drawing only (R3).
    let mut h = harness(cx, Fake::one_page(infos(&["ключ:é", "plain"], -1)));
    h.delete_key("ключ:é");
    h.confirm();
    let sent = h.fake.deletes();
    assert_eq!(sent, [vec![b64("ключ:é")]]);
    assert_ne!(sent[0][0], "ключ:é");
}

#[gpui_kit::test]
fn group_delete_collects_all_group_raws(cx: &mut TestAppContext) {
    let keys = infos(&["user:1", "user:2", "user:a:3", "other:1", "solo"], -1);
    let mut h = harness(cx, Fake::one_page(keys));
    h.delete_group(&["user"]);
    let dialog = h.danger().unwrap();
    let details = h.cx.update(|_, cx| dialog.read(cx).details_text().map(str::to_string));
    assert_eq!(details.as_deref(), Some("user\n3 keys"), "the group path and the count");
    h.confirm();
    let mut sent = h.fake.deletes();
    assert_eq!(sent.len(), 1);
    sent[0].sort();
    let mut want = raws(&["user:1", "user:2", "user:a:3"]);
    want.sort();
    assert_eq!(sent[0], want);
    assert_eq!(h.stored(), 2);
}

#[gpui_kit::test]
fn batch_delete_sends_bounded_batches(cx: &mut TestAppContext) {
    // `expiry :1956`: 2,500 checked keys go out as 1,000 + 1,000 + 500, one request at a time.
    let mut h = harness(cx, Fake::one_page(numbered(2500, -1)));
    h.select_all();
    assert_eq!(h.checked(), 2500);
    h.delete_checked();
    let dialog = h.danger().unwrap();
    let details = h.cx.update(|_, cx| dialog.read(cx).details_text().map(str::to_string));
    assert_eq!(details.as_deref(), Some("Selected keys\n2500 keys"));
    h.confirm();
    let sent = h.fake.deletes();
    assert_eq!(sent.iter().map(Vec::len).collect::<Vec<_>>(), [1000, 1000, 500]);
    let all: std::collections::HashSet<&String> = sent.iter().flatten().collect();
    assert_eq!(all.len(), 2500, "every key exactly once");
    assert_eq!(h.stored(), 0);
    assert_eq!(h.checked(), 0, "the checks clear");
}

#[gpui_kit::test]
fn fuzzy_selection_uses_the_loaded_matches_details(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::one_page(infos(&["abc", "xbz"], -1)));
    h.pane.update(&mut h.cx, |pane, cx| {
        pane.key_list().update(cx, |list, cx| {
            list.set_search(SearchSpec { mode: SearchMode::Key, text: "b".into(), fuzzy: true }, cx)
        });
        pane.search_changed(cx);
    });
    h.pane.update(&mut h.cx, |pane, cx| pane.key_list().update(cx, |list, cx| list.load_keys(cx)));
    h.settle();
    h.select_all();
    h.delete_checked();
    let dialog = h.danger().expect("the confirm");
    let details = h.cx.update(|_, cx| dialog.read(cx).details_text().map(str::to_string));
    assert_eq!(details.as_deref(), Some("Selected keys\n2 loaded matching keys"));
}

#[gpui_kit::test]
fn later_delete_batch_failure_reloads(cx: &mut TestAppContext) {
    // `expiry :1985`: the second chunk fails; the message is toasted for 5 s and the list reloads instead of
    // claiming the first chunk's deletions.
    let mut h = harness(cx, Fake::one_page(numbered(2500, -1)));
    h.select_all();
    h.fake.push_delete(Reply::Now(Ok(1000)));
    h.fake.push_delete(Reply::Now(Err("READONLY You can't write".into())));
    h.delete_checked();
    h.confirm();
    assert_eq!(h.fake.deletes().len(), 2, "the run stops at the failing chunk");
    assert_eq!(h.toasts().last(), Some(&("READONLY You can't write".to_string(), 5000)));
    assert_eq!(h.fake.scans(), 2, "the list reloads");
    assert_eq!(h.stored(), 2500, "the reload refilled the list; no earlier deletion was claimed");
    assert!(!h.mutating() && !h.has_dialog());
    assert!(!h.events.borrow().iter().any(|e| matches!(e, KeyPaneEvent::KeysDeleted(_))));
}

#[gpui_kit::test]
fn later_failure_while_hidden_reloads_on_resume(cx: &mut TestAppContext) {
    // `expiry :2021`: a hidden tab does not rescan; it reloads when it is shown again.
    let mut h = harness(cx, Fake::one_page(numbered(2500, -1)));
    h.select_all();
    let (tx, rx) = oneshot::channel();
    h.fake.push_delete(Reply::Now(Ok(1000)));
    h.fake.push_delete(Reply::Later(rx));
    h.delete_checked();
    h.confirm();
    assert_eq!(h.fake.deletes().len(), 2, "the second chunk is pending");
    h.pane.update(&mut h.cx, |pane, cx| pane.pause(cx));
    tx.send(Err("boom".into())).ok();
    h.settle();
    assert_eq!(h.fake.scans(), 1, "hidden: no reload yet");
    assert_eq!(h.toasts().last(), Some(&("boom".to_string(), 5000)));
    h.pane.update(&mut h.cx, |pane, cx| pane.resume(cx));
    h.settle();
    assert_eq!(h.fake.scans(), 2, "shown again: the deferred reload runs");
    assert!(!h.mutating());
}

#[gpui_kit::test]
fn delete_updates_stats_with_delta(cx: &mut TestAppContext) {
    // The total drops by what the server deleted (`totalDelta: -deletedCount`), not by the keys loaded.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b", "c"], -1)));
    h.select_all();
    h.fake.push_delete(Reply::Now(Ok(2)));
    h.stats.borrow_mut().clear();
    h.delete_checked();
    h.confirm();
    let seen = h.stats.borrow().clone();
    let last = seen
        .iter()
        .rev()
        .find_map(|e| match e {
            RedisBusEvent::KeyStats { stats, .. } if stats.total_delta.is_some() => Some(*stats),
            _ => None,
        })
        .expect("a stats event with a delta");
    assert_eq!(last.total_delta, Some(-2));
    assert_eq!(last.loaded, Some(0));
}

#[gpui_kit::test]
fn delete_ignored_while_busy(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b"], -1)));
    h.select_all();
    h.pane.update(&mut h.cx, |pane, cx| pane.set_mutating(true, cx));
    h.delete_key("a");
    h.delete_group(&["a"]);
    h.delete_checked();
    h.cx.update(|window, cx| h.pane.clone().update(cx, |pane, cx| pane.open_batch_expiry(window, cx)));
    h.settle();
    assert!(!h.has_dialog(), "no dialog opens while the selection is busy");
    assert!(h.fake.deletes().is_empty());
    h.pane.update(&mut h.cx, |pane, cx| pane.set_mutating(false, cx));
    h.delete_key("a");
    assert!(h.danger().is_some(), "the same request works once the list is idle");
}

#[gpui_kit::test]
fn second_confirm_while_deleting_is_ignored(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b"], -1)));
    let (tx, rx) = oneshot::channel();
    h.fake.push_delete(Reply::Later(rx));
    h.delete_key("a");
    let dialog = h.danger().unwrap();
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.confirm(window, cx)));
    h.settle();
    assert!(h.pane.read_with(&h.cx, |pane, _| pane.is_deleting()));
    // A second Confirm (a double click) and a second request while the first is on the wire.
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.confirm(window, cx)));
    h.delete_key("b");
    h.settle();
    assert_eq!(h.fake.deletes().len(), 1);
    assert!(h.mutating());
    tx.send(Ok(1)).ok();
    h.settle();
    assert_eq!(h.fake.deletes().len(), 1, "still one request");
    assert_eq!(h.stored(), 1);
    assert!(!h.mutating() && !h.has_dialog());
}

// --------------------------------------------------------------------------------------- batch expiry

#[gpui_kit::test]
fn batch_expiry_only_with_selection(cx: &mut TestAppContext) {
    // `expiry :1394`, `:1547`: the batch buttons exist only while something is checked.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b"], -1)));
    assert!(h.cx.debug_bounds("redis-batch-expiry").is_none() && h.cx.debug_bounds("redis-batch-delete").is_none());
    h.open_expiry_ignored();
    h.check(&["a"]);
    h.cx.run_until_parked();
    let expiry = h.cx.debug_bounds("redis-batch-expiry").expect("the expiry button");
    let delete = h.cx.debug_bounds("redis-batch-delete").expect("the delete button");
    assert!(f32::from(expiry.size.width) > 0.0 && f32::from(delete.size.height) > 0.0, "{expiry:?} {delete:?}");
    // The buttons are the entry points: a click opens the dialog.
    h.cx.simulate_click(expiry.center(), Modifiers::none());
    h.settle();
    assert!(h.dialog_open());
    let dialog = h.pane.read_with(&h.cx, |p, _| p.batch_expiry_dialog()).unwrap();
    h.expiry(&dialog, |d, window, cx| d.cancel(window, cx));
    h.settle();
    assert!(!h.dialog_open());
    h.cx.simulate_click(delete.center(), Modifiers::none());
    h.settle();
    assert!(h.danger().is_some(), "the delete button opens the confirm");
    let dialog = h.danger().unwrap();
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.cancel(window, cx)));
    h.settle();
    h.pane.update(&mut h.cx, |pane, cx| pane.clear_selection(cx));
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("redis-batch-expiry").is_none());
}

impl Harness {
    /// With nothing checked the request does nothing.
    fn open_expiry_ignored(&mut self) {
        self.cx.update(|window, cx| self.pane.clone().update(cx, |pane, cx| pane.open_batch_expiry(window, cx)));
        self.settle();
        assert!(!self.dialog_open());
    }
}

#[gpui_kit::test]
fn batch_ttl_applies_to_every_key(cx: &mut TestAppContext) {
    // `expiry :1423`-style: one request per chunk with the same TTL; every row shows it; no rescan.
    let mut h = harness(cx, Fake::one_page(numbered(1500, -1)));
    h.select_all();
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, window, cx| {
        d.set_mode(ExpiryMode::Ttl, cx);
        d.set_ttl_text("3600", window, cx);
    });
    h.apply(&dialog);
    let calls = h.fake.ttl();
    assert_eq!(calls.iter().map(|(batch, _)| batch.len()).collect::<Vec<_>>(), [1000, 500]);
    assert!(calls.iter().all(|(_, ttl)| *ttl == 3600));
    assert_eq!(h.ttl_of("k0000"), Some(3600));
    assert_eq!(h.ttl_of("k1499"), Some(3600));
    assert_eq!(h.checked(), 0);
    assert_eq!(h.toasts().last(), Some(&("Expiration applied to 1500 keys".to_string(), 3000)));
    assert!(!h.dialog_open() && !h.mutating());
}

#[gpui_kit::test]
fn batch_none_applies_persist(cx: &mut TestAppContext) {
    // `expiry :1413`: PERSIST is `ttl -1`; the rows lose their expiry.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b"], 100)));
    h.select_all();
    let dialog = h.open_expiry();
    h.apply(&dialog);
    assert_eq!(h.fake.ttl(), [(raws(&["a", "b"]), -1)]);
    assert!(h.fake.expire_at().is_empty());
    assert_eq!(h.ttl_of("a"), Some(-1));
    assert_eq!(h.ttl_of("b"), Some(-1));
}

#[gpui_kit::test]
fn batch_at_applies_same_time(cx: &mut TestAppContext) {
    // `expiry :1423`: one EXPIREAT with the same Unix second for every key; the rows count down to it.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b"], -1)));
    h.select_all();
    let at = LocalDateTime::new(2099, 1, 2, 3, 4, 5);
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, _, cx| {
        d.set_mode(ExpiryMode::At, cx);
        d.set_expire_at(Some(at), cx);
    });
    h.apply(&dialog);
    let seconds = unix(at);
    assert_eq!(h.fake.expire_at(), [(raws(&["a", "b"]), seconds)]);
    assert!(h.fake.ttl().is_empty());
    assert_eq!(h.ttl_of("a"), Some(seconds - NOW_MS / 1000));
}

#[gpui_kit::test]
fn invalid_ttl_never_reaches_backend_and_dialog_stays(cx: &mut TestAppContext) {
    // `expiry :1438`.
    let mut h = harness(cx, Fake::one_page(infos(&["a"], -1)));
    h.select_all();
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, window, cx| {
        d.set_mode(ExpiryMode::Ttl, cx);
        d.set_ttl_text("0", window, cx);
    });
    h.apply(&dialog);
    assert!(h.fake.ttl().is_empty() && h.fake.expire_at().is_empty());
    assert!(h.dialog_open() && h.checked() == 1);
    assert!(!h.dialog_saving());
    // The toast text is Vue's `expiryValidationMessage` for the reason, shown 3 s. The dialog reports it; the
    // pane shows it.
    let want = h.cx.update(|_, cx| dbx_gpui::i18n::t(cx, "redis.expiryTtlInvalid").to_string());
    assert_eq!(h.toasts().last(), Some(&(want, 3000)));
    // Missing date and a past date.
    h.expiry(&dialog, |d, _, cx| d.set_mode(ExpiryMode::At, cx));
    h.apply(&dialog);
    let required = h.cx.update(|_, cx| dbx_gpui::i18n::t(cx, "redis.expiryDateRequired").to_string());
    assert_eq!(h.toasts().last(), Some(&(required, 3000)));
    h.expiry(&dialog, |d, _, cx| d.set_expire_at(Some(LocalDateTime::new(2001, 1, 1, 0, 0, 0)), cx));
    h.apply(&dialog);
    let past = h.cx.update(|_, cx| dbx_gpui::i18n::t(cx, "redis.expiryDatePast").to_string());
    assert_eq!(h.toasts().last(), Some(&(past, 3000)));
    assert!(h.fake.ttl().is_empty() && h.fake.expire_at().is_empty());
    assert!(h.dialog_open());
}

impl Harness {
    fn dialog_saving(&self) -> bool {
        self.pane
            .read_with(&self.cx, |pane, _| pane.batch_expiry_dialog())
            .map(|dialog| dialog.read_with(&self.cx, |d, _| d.is_saving()))
            .unwrap_or(false)
    }
}

#[gpui_kit::test]
fn partial_expiry_keeps_failed_keys_checked(cx: &mut TestAppContext) {
    // `expiry :1450`: the server reports `b` as not updated; only `b` stays checked and the toast has both counts.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b", "c"], -1)));
    h.select_all();
    h.fake.push_expiry(Reply::Now(Ok(RedisKeysExpiryResult { applied: 2, missing_key_raws: raws(&["b"]) })));
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, window, cx| {
        d.set_mode(ExpiryMode::Ttl, cx);
        d.set_ttl_text("60", window, cx);
    });
    h.apply(&dialog);
    assert_eq!(h.checked(), 1);
    let kept = h.pane.read_with(&h.cx, |p, _| p.checked_keys());
    assert_eq!(kept.iter().map(|k| &**k).collect::<Vec<_>>(), [b64("b").as_str()]);
    assert_eq!(h.toasts().last(), Some(&("2 applied, 1 not applied".to_string(), 5000)));
    assert_eq!(h.ttl_of("a"), Some(60));
    assert_eq!(h.ttl_of("c"), Some(60));
    assert_eq!(h.ttl_of("b"), Some(-1), "a key that was not updated keeps its row");
    assert!(!h.dialog_open());
    // The retry sends only the failed key.
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, window, cx| {
        d.set_mode(ExpiryMode::Ttl, cx);
        d.set_ttl_text("60", window, cx);
    });
    h.apply(&dialog);
    assert_eq!(h.fake.ttl().last().unwrap().0, raws(&["b"]));
}

#[gpui_kit::test]
fn failed_chunk_reports_earlier_updates(cx: &mut TestAppContext) {
    // `expiry :1473`: the first chunk is confirmed, the second rejects; the first keys keep their update, the
    // second chunk stays checked and both the count and the cause are toasted.
    let mut h = harness(cx, Fake::one_page(numbered(1001, -1)));
    h.select_all();
    h.fake.push_expiry(Reply::Now(Ok(RedisKeysExpiryResult { applied: 1000, missing_key_raws: vec![] })));
    h.fake.push_expiry(Reply::Now(Err("connection lost".into())));
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, window, cx| {
        d.set_mode(ExpiryMode::Ttl, cx);
        d.set_ttl_text("90", window, cx);
    });
    h.apply(&dialog);
    let toasts = h.toasts();
    let n = toasts.len();
    assert_eq!(toasts[n - 2], ("1000 applied, 1 not applied".to_string(), 5000));
    assert_eq!(toasts[n - 1], ("connection lost".to_string(), 5000));
    assert_eq!(h.checked(), 1);
    assert_eq!(h.ttl_of("k0000"), Some(90));
    assert_eq!(h.ttl_of("k0999"), Some(90));
    assert_eq!(h.ttl_of("k1000"), Some(-1));
    assert!(!h.dialog_open() && !h.mutating());
}

#[gpui_kit::test]
fn second_request_while_running_is_ignored(cx: &mut TestAppContext) {
    // `expiry :1495`: a second Apply and a second open while the first batch is on the wire do nothing.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b"], -1)));
    h.select_all();
    let (tx, rx) = oneshot::channel();
    h.fake.push_expiry(Reply::Later(rx));
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, window, cx| {
        d.set_mode(ExpiryMode::Ttl, cx);
        d.set_ttl_text("60", window, cx);
    });
    h.apply(&dialog);
    assert!(h.dialog_saving() && h.mutating());
    h.apply(&dialog);
    h.cx.update(|window, cx| h.pane.clone().update(cx, |pane, cx| pane.open_batch_expiry(window, cx)));
    h.settle();
    assert_eq!(h.fake.ttl().len(), 1, "one request while the first is running");
    tx.send(Ok(RedisKeysExpiryResult { applied: 2, missing_key_raws: vec![] })).ok();
    h.settle();
    assert_eq!(h.fake.ttl().len(), 1);
    assert!(!h.dialog_open() && !h.mutating());
    assert_eq!(h.ttl_of("a"), Some(60));
}

#[gpui_kit::test]
fn batch_expiry_cancel_ignored_while_saving(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::one_page(infos(&["a"], -1)));
    h.select_all();
    let (tx, rx) = oneshot::channel();
    h.fake.push_expiry(Reply::Later(rx));
    let dialog = h.open_expiry();
    h.apply(&dialog);
    assert!(h.dialog_saving());
    h.expiry(&dialog, |d, window, cx| d.cancel(window, cx));
    h.settle();
    assert!(h.dialog_open(), "Cancel and Esc are ignored while saving");
    assert!(h.has_dialog());
    tx.send(Ok(RedisKeysExpiryResult { applied: 1, missing_key_raws: vec![] })).ok();
    h.settle();
    assert!(!h.dialog_open() && !h.has_dialog(), "the dialog closes when the run settles");
    // Without a run Cancel closes it and nothing was sent.
    h.select_all();
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, window, cx| d.cancel(window, cx));
    h.settle();
    assert!(!h.dialog_open());
    assert_eq!(h.fake.ttl().len(), 1);
}

#[gpui_kit::test]
fn expiry_updates_badge_without_rescan(cx: &mut TestAppContext) {
    // `expiry :1518`: the badge and its countdown come from the batch result; no SCAN, no per-key request.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b"], -1)));
    let scans = h.fake.scans();
    h.select_all();
    assert!(!h.pane.read_with(&h.cx, |p, cx| p.key_list().read(cx).has_ttl_countdown()));
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, window, cx| {
        d.set_mode(ExpiryMode::Ttl, cx);
        d.set_ttl_text("120", window, cx);
    });
    h.apply(&dialog);
    assert_eq!(h.fake.scans(), scans);
    assert_eq!(h.ttl_of("a"), Some(120));
    assert!(h.pane.read_with(&h.cx, |p, cx| p.key_list().read(cx).has_ttl_countdown()), "the countdown restarted");
    let text = h.pane.read_with(&h.cx, |p, cx| p.ttl_badge_text_for(&b64("a"), cx));
    assert_eq!(text.as_deref(), Some("2m"));
    h.now.set(NOW_MS + 30_000);
    let text = h.pane.read_with(&h.cx, |p, cx| p.ttl_badge_text_for(&b64("a"), cx));
    assert_eq!(text.as_deref(), Some("1m 30s"), "the badge counts down from the observation");
}

#[gpui_kit::test]
fn expireat_past_removes_key_from_list(cx: &mut TestAppContext) {
    // An EXPIREAT whose time passed while the request was on the wire deletes the key in Redis: the rows leave
    // the list (`applyBatchExpiryMetadata`, `RKB:1846-1851`) and the total drops.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b", "c"], -1)));
    h.select_all();
    let at = LocalDateTime::new(2099, 1, 2, 3, 4, 5);
    let (tx, rx) = oneshot::channel();
    h.fake.push_expiry(Reply::Later(rx));
    let dialog = h.open_expiry();
    h.expiry(&dialog, |d, _, cx| {
        d.set_mode(ExpiryMode::At, cx);
        d.set_expire_at(Some(at), cx);
    });
    h.apply(&dialog);
    assert_eq!(h.fake.expire_at().len(), 1);
    h.stats.borrow_mut().clear();
    // The clock passes the target before the answer arrives.
    h.now.set((unix(at) + 1) * 1000);
    tx.send(Ok(RedisKeysExpiryResult { applied: 3, missing_key_raws: vec![] })).ok();
    h.settle();
    assert_eq!(h.stored(), 0, "the keys left the list");
    assert_eq!(h.checked(), 0);
    let delta = h.stats.borrow().iter().find_map(|e| match e {
        RedisBusEvent::KeyStats { stats, .. } => stats.total_delta,
        _ => None,
    });
    assert_eq!(delta, Some(-3));
    assert!(!h.dialog_open() && !h.mutating());
}

// --------------------------------------------------------------------------------------------- the view

#[gpui_kit::test]
fn batch_dialog_renders_a_non_zero_surface(cx: &mut TestAppContext) {
    // Build 4 lesson: mounted in a sized window the dialog has a surface, a body and both buttons.
    let mut h = harness(cx, Fake::one_page(infos(&["a", "b"], -1)));
    h.select_all();
    let dialog = h.open_expiry();
    h.cx.run_until_parked();
    let surface = h.cx.debug_bounds("batch-expiry-surface").expect("surface");
    assert!(f32::from(surface.size.width) > 300.0 && f32::from(surface.size.height) > 100.0, "{surface:?}");
    let body = h.cx.debug_bounds("batch-expiry-body").expect("body");
    assert!(f32::from(body.size.height) > 40.0, "{body:?}");
    for selector in ["batch-expiry-title", "batch-expiry-selected", "batch-expiry-mode"] {
        let bounds = h.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn"));
        assert!(f32::from(bounds.size.height) > 0.0, "{selector} {bounds:?}");
    }
    let apply = h.cx.debug_bounds("batch-expiry-apply").expect("apply");
    assert!(f32::from(apply.size.height) > 0.0 && apply.bottom() <= surface.bottom() + px(1.), "{apply:?} {surface:?}");
    // The TTL input appears with the TTL mode and the dialog still fits.
    h.expiry(&dialog, |d, _, cx| d.set_mode(ExpiryMode::Ttl, cx));
    h.cx.run_until_parked();
    let ttl = h.cx.debug_bounds("batch-expiry-ttl").expect("ttl input");
    assert!(f32::from(ttl.size.height) > 0.0);
    assert_eq!(h.expiry_keys(&dialog), 2, "the checked raws are frozen on open");
}

impl Harness {
    fn expiry_keys(&self, dialog: &Entity<BatchExpiryDialog>) -> usize {
        dialog.read_with(&self.cx, |d, _| d.keys().len())
    }
}
