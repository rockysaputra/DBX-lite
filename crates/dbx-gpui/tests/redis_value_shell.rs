//! The Redis value viewer shell (P5.3 Task 1): the load rules, the auto-refresh and countdown timers on the
//! injected clock, the TTL editor, delete, rename, copy, and the browser's detail slot, over `FakeValueBackend`.
//! Answers are immediate or held on a oneshot channel and time moves with the gpui test clock; no sleeps.
//!
//! Vue: `RedisValueViewer.vue`, `RedisValueViewer.expiry.spec.ts:266-280,304-660`, `RedisKeyBrowser.vue:1566-1641`.

#[path = "common/redis_value_fake.rs"]
mod redis_value_fake;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_app::redis::{RedisKeyInfo, RedisKeysExpiryResult, RedisScanResult, RedisValue, RedisValueData};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connection_dialog::overlay::{self, OverlayHost};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::backend::{KeyWrite, RedisKeyBackend, ScanKeys, ScanValues};
use dbx_gpui::redis::browser::{BrowserSlots, RedisBrowser};
use dbx_gpui::redis::expiry::ExpiryMode;
use dbx_gpui::redis::keylist::KeyRecord;
use dbx_gpui::redis::value::backend::{Clock, KeyRef, RedisValueBackend};
use dbx_gpui::redis::value::detail_pane::detail_factory;
use dbx_gpui::redis::value::model::CollectionItems;
use dbx_gpui::redis::value::refresh::PauseInputs;
use dbx_gpui::redis::value::viewer::{
    LoadOptions, RedisValueViewer, ValueBodyView, ValueKind, ValueViewerEvent, ValueViewerProps,
};
use dbx_gpui::services;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::danger_confirm::DangerConfirmDialog;
use dbx_gpui::widgets::date_time_picker::LocalDateTime;
use dbx_gpui::workspace::title_bar::Toast;
use futures::future::BoxFuture;
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, size, AnyView, App, Context, Entity, Modifiers, Render, Subscription, TestAppContext, VisualTestContext,
    Window,
};
use redis_value_fake::*;
use serde_json::{json, Value};
use tempfile::TempDir;

const WIDTH: f32 = 1000.;
const HEIGHT: f32 = 700.;
const ENABLED_KEY: &str = "dbx-redis-auto-refresh-enabled-v2";
const INTERVAL_KEY: &str = "dbx-redis-auto-refresh-interval-seconds-v2";

// ------------------------------------------------------------------------------------------------ views

struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().id("stub-body").debug_selector(|| "stub-body".into()).size_full()
    }
}

/// A body a later task will build: a draft flag and the pause inputs a test sets.
struct StubBody {
    draft: Rc<Cell<bool>>,
    pause: Rc<Cell<PauseInputs>>,
    loaded: Rc<Cell<u32>>,
    view: AnyView,
}

impl ValueBodyView for StubBody {
    fn view(&self) -> AnyView {
        self.view.clone()
    }
    fn on_loaded(&self, _: &Arc<RedisValue>, _: &mut App) {
        self.loaded.set(self.loaded.get() + 1);
    }
    fn has_draft(&self, _: &App) -> bool {
        self.draft.get()
    }
    fn pause_inputs(&self, _: &App) -> PauseInputs {
        self.pause.get()
    }
}

struct HostView {
    viewer: Entity<RedisValueViewer>,
    overlay: Entity<OverlayHost>,
}

impl Render for HostView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.viewer.clone()).child(self.overlay.clone())
    }
}

// --------------------------------------------------------------------------------------------- harness

#[allow(dead_code)]
struct Harness {
    viewer: Entity<RedisValueViewer>,
    cx: VisualTestContext,
    fake: FakeValueBackend,
    clock: FakeClock,
    events: Rc<RefCell<Vec<ValueViewerEvent>>>,
    draft: Rc<Cell<bool>>,
    pause: Rc<Cell<PauseInputs>>,
    body_loaded: Rc<Cell<u32>>,
    _subscription: Subscription,
    _dir: Option<TempDir>,
}

#[derive(Default)]
struct Opts {
    /// Install a real `SettingsStore` with these rows before the viewer is built.
    settings: Vec<(&'static str, Value)>,
    metadata: Option<KeyRecord>,
    /// Leave the window inactive, as a test window starts: the viewer reads `is_window_active` when it is built.
    inactive: bool,
}

const START_MS: i64 = 1_000_000;

fn harness(cx: &mut TestAppContext, fake: FakeValueBackend, name: &'static str, opts: Opts) -> Harness {
    let mut dir = None;
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    if !opts.settings.is_empty() {
        cx.executor().allow_parking();
        let temp = tempfile::tempdir().expect("temp dir");
        let services = services::open(AppPaths::at(temp.path().join("data"))).expect("services");
        let mut store = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).expect("settings");
        for (key, value) in &opts.settings {
            store.set_raw(key, value.clone()).expect("row");
        }
        cx.update(|cx| {
            cx.set_global(services);
            cx.set_global(store);
        });
        dir = Some(temp);
    }
    let clock = FakeClock::new(START_MS);
    let backend: Rc<dyn RedisValueBackend> = Rc::new(fake.clone());
    let (clock_rc, metadata, inactive) = (Rc::new(clock.clone()) as Rc<dyn Clock>, opts.metadata, opts.inactive);
    let slot: Rc<RefCell<Option<Entity<RedisValueViewer>>>> = Rc::default();
    let out = slot.clone();
    let events: Rc<RefCell<Vec<ValueViewerEvent>>> = Rc::default();
    let sink = events.clone();
    let subscription: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let sub_out = subscription.clone();
    let window = cx.add_window(move |window, cx| {
        let props = ValueViewerProps { key: key(name), key_display: name.into(), metadata };
        let viewer = cx.new(|cx| RedisValueViewer::new(props, backend, clock_rc, window, cx));
        let events = sink.clone();
        *sub_out.borrow_mut() = Some(
            cx.subscribe(&viewer, move |_, _, event: &ValueViewerEvent, _| events.borrow_mut().push(event.clone())),
        );
        let overlay = OverlayHost::install(window, cx);
        *out.borrow_mut() = Some(viewer.clone());
        let host = cx.new(|_| HostView { viewer, overlay });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let viewer = slot.borrow_mut().take().expect("viewer");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
    let mut h = Harness {
        viewer,
        cx,
        fake,
        clock,
        events,
        draft: Rc::default(),
        pause: Rc::default(),
        body_loaded: Rc::default(),
        _subscription: subscription.borrow_mut().take().expect("subscription"),
        _dir: dir,
    };
    // A test window starts inactive and the viewer follows the window: the app's windows are active when built.
    if !inactive {
        h.cx.update(|window, _| window.activate_window());
    }
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..5 {
            self.cx.run_until_parked();
        }
    }

    /// Moves the injected clock and the gpui test clock together, one second at a time so each looping timer
    /// re-arms between steps.
    fn advance(&mut self, ms: u64) {
        for _ in 0..(ms / 1000) {
            self.clock.set(self.clock.0.get() + 1000);
            self.cx.executor().advance_clock(Duration::from_secs(1));
            self.settle();
        }
    }

    fn with<R>(
        &mut self,
        f: impl FnOnce(&mut RedisValueViewer, &mut Window, &mut Context<RedisValueViewer>) -> R,
    ) -> R {
        let viewer = self.viewer.clone();
        let result = self.cx.update(|window, cx| viewer.update(cx, |viewer, cx| f(viewer, window, cx)));
        self.settle();
        result
    }

    fn read<R>(&mut self, f: impl FnOnce(&RedisValueViewer, &App) -> R) -> R {
        self.viewer.read_with(&self.cx, |viewer, cx| f(viewer, cx))
    }

    fn reload(&mut self, options: LoadOptions) {
        self.with(|viewer, window, cx| viewer.reload(options, window, cx));
    }

    /// Installs a stub body, as a later task's `set_body` does.
    fn stub_body(&mut self) {
        let (draft, pause, loaded) = (self.draft.clone(), self.pause.clone(), self.body_loaded.clone());
        let view: AnyView = self.cx.update(|_, cx| cx.new(|_| Blank).into());
        self.with(move |viewer, _, cx| {
            viewer.set_body(Some(Rc::new(StubBody { draft, pause, loaded, view })), cx);
        });
    }

    fn loaded_events(&self) -> Vec<Arc<RedisValue>> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                ValueViewerEvent::Loaded(value) => Some(value.clone()),
                _ => None,
            })
            .collect()
    }

    fn deleted_events(&self) -> usize {
        self.events.borrow().iter().filter(|event| matches!(event, ValueViewerEvent::Deleted(_))).count()
    }

    fn toasts(&self) -> Vec<(String, u64)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                ValueViewerEvent::Toast(text, ms) => Some((text.to_string(), *ms)),
                _ => None,
            })
            .collect()
    }

    fn renamed_events(&self) -> Vec<(String, String, String)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                ValueViewerEvent::Renamed { old, new, new_display } => {
                    Some((old.to_string(), new.to_string(), new_display.to_string()))
                }
                _ => None,
            })
            .collect()
    }

    fn string_text(&mut self) -> String {
        self.read(|viewer, _| match viewer.data().map(|v| &v.data) {
            Some(RedisValueData::String { content, .. }) => dbx_gpui::redis::value::model::blob_raw_text(content),
            other => panic!("not a string: {}", other.is_some()),
        })
    }

    fn ttl(&mut self) -> Option<i64> {
        self.read(|viewer, _| viewer.data().map(|v| v.ttl))
    }

    fn badge(&mut self) -> Option<String> {
        self.read(|viewer, cx| viewer.ttl_badge_text(cx))
    }

    fn exists(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.settle();
    }

    fn danger(&mut self) -> Option<Entity<DangerConfirmDialog>> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<DangerConfirmDialog>().ok())
        })
    }

    fn start_ttl_edit(&mut self) {
        self.with(|viewer, window, cx| viewer.start_edit_ttl(window, cx));
    }

    fn save_ttl(&mut self) {
        self.with(|viewer, window, cx| viewer.save_ttl(window, cx));
    }

    fn set_mode(&mut self, mode: ExpiryMode) {
        let editor = self.read(|viewer, _| viewer.ttl_editor().cloned()).expect("the TTL editor");
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.change_mode(mode, window, cx)));
        self.settle();
    }
}

fn string(ttl: i64) -> RedisValue {
    string_value("k", "value", ttl)
}

fn options_for(enabled: bool, seconds: u32) -> Opts {
    Opts { settings: vec![(ENABLED_KEY, json!(enabled)), (INTERVAL_KEY, json!(seconds))], ..Default::default() }
}

fn stored(h: &mut Harness, key: &str) -> Option<Value> {
    h.cx.update(|_, cx| cx.global::<SettingsStore>().raw(key).cloned())
}

// ------------------------------------------------------------------------------------------------ load

#[gpui_kit::test]
fn loading_shows_loading_text(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let answer = fake.defer_value();
    let mut h = harness(cx, fake, "k", Opts::default());
    assert!(h.read(|v, _| v.is_loading()));
    assert_eq!(h.read(|v, _| v.kind()), ValueKind::Loading);
    assert!(h.exists("redis-value-loading"));
    assert!(!h.exists("redis-value-key"));
    let _ = answer.send(Ok(string(-1)));
    h.settle();
    assert!(!h.exists("redis-value-loading"));
    assert!(h.exists("redis-value-key"));
    assert_eq!(h.read(|v, _| v.kind()), ValueKind::String);
}

#[gpui_kit::test]
fn late_load_after_refresh_is_dropped(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let first = fake.defer_value();
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    let second = fake.defer_value();
    // The Refresh button is disabled while the first read runs (Vue), so the overlapping read is started the way a
    // body does: through `reload_with`.
    let weak = h.viewer.downgrade();
    h.cx.update(|_, cx| {
        cx.spawn(async move |cx| {
            let _ = RedisValueViewer::reload_with(&weak, cx, LoadOptions::default()).await;
        })
        .detach()
    });
    h.settle();
    // The newer read answers first; the older answer arrives last and must write nothing.
    let _ = second.send(Ok(string_value("k", "new", -1)));
    h.settle();
    assert_eq!(h.string_text(), "new");
    let _ = first.send(Ok(string_value("k", "old", -1)));
    h.settle();
    assert_eq!(h.string_text(), "new");
    assert_eq!(h.loaded_events().len(), 1);
    assert!(!h.read(|v, _| v.is_loading()));
}

#[gpui_kit::test]
fn load_emits_loaded_when_notify_parent(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(30));
    fake.push_value(string(20));
    let mut h = harness(cx, fake, "k", Opts::default());
    assert_eq!(h.loaded_events().len(), 1);
    assert_eq!(h.loaded_events()[0].ttl, 30);
    h.reload(LoadOptions { notify_parent: false, ..LoadOptions::default() });
    assert_eq!(h.loaded_events().len(), 1, "notify_parent false stays silent");
    assert_eq!(h.ttl(), Some(20));
}

#[gpui_kit::test]
fn none_type_emits_deleted_and_stops_timers(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(100));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.with(|viewer, _, cx| viewer.select_auto_refresh_interval(1, cx));
    assert_eq!(h.read(|v, _| v.timers_running()), (true, true));
    fake.push_value(none_value("k"));
    h.reload(LoadOptions::default());
    assert_eq!(h.deleted_events(), 1);
    assert_eq!(h.read(|v, _| v.timers_running()), (false, false));
    assert!(h.read(|v, _| v.data().is_none()));
}

#[gpui_kit::test]
fn zset_desc_sort_loads_sorted_first_page(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(zset_value("k", &[("a", "1")], -1));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    assert_eq!(fake.count("load_more"), 0, "ascending needs no extra page");
    fake.push_value(zset_value("k", &[("a", "1")], -1));
    fake.push_ok("load_more", zset_page(&[("c", "3"), ("b", "2")]));
    h.with(|viewer, _, _| viewer.set_zset_sort_desc(true));
    h.reload(LoadOptions::default());
    let calls = fake.calls_of("load_more");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].args[1..], ["zset", "0", "200", "", "desc"]);
    let members = h.read(|viewer, _| match viewer.collection() {
        CollectionItems::Zset(items) => items.iter().map(|item| item.score.clone()).collect::<Vec<_>>(),
        _ => panic!("a zset collection"),
    });
    assert_eq!(members, ["3", "2"]);
    h.read(|viewer, _| match viewer.data().map(|v| &v.data) {
        Some(RedisValueData::Zset { items, .. }) => assert_eq!(items.len(), 2),
        _ => panic!("zset"),
    });
}

#[gpui_kit::test]
fn background_load_with_draft_only_updates_ttl(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", "mine", 100));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.stub_body();
    h.draft.set(true);
    fake.push_value(string_value("k", "server", 50));
    h.reload(LoadOptions { background: true, preserve_draft: true, ..LoadOptions::default() });
    assert_eq!(h.string_text(), "mine");
    assert_eq!(h.ttl(), Some(50));
    assert_eq!(h.read(|v, _| v.countdown()), 50);
    let loaded = h.loaded_events();
    assert_eq!(loaded.last().unwrap().ttl, 50, "the parent hears the new TTL");
    assert_eq!(h.body_loaded.get(), 0, "the body is not told about a held-back value");
}

#[gpui_kit::test]
fn background_none_with_draft_is_deferred(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(100));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.stub_body();
    h.draft.set(true);
    fake.push_value(none_value("k"));
    h.reload(LoadOptions { background: true, preserve_draft: true, ..LoadOptions::default() });
    assert_eq!(h.deleted_events(), 0);
    assert!(h.read(|v, _| v.data().is_some()));
    // Without a draft the same answer deletes.
    h.draft.set(false);
    fake.push_value(none_value("k"));
    h.reload(LoadOptions { background: true, preserve_draft: true, ..LoadOptions::default() });
    assert_eq!(h.deleted_events(), 1);
}

#[gpui_kit::test]
fn refresh_disabled_while_draft(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let mut h = harness(cx, fake, "k", Opts::default());
    h.stub_body();
    assert!(h.read(|v, cx| v.can_refresh(cx)));
    h.draft.set(true);
    assert!(!h.read(|v, cx| v.can_refresh(cx)));
    assert!(h.read(|v, cx| v.has_unsaved_draft(cx)));
}

// ------------------------------------------------------------------------------------ auto-refresh

#[gpui_kit::test]
fn defaults_to_manual_refresh(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    assert!(!h.read(|v, _| v.auto_refresh_enabled()));
    assert_eq!(h.read(|v, _| v.auto_refresh_interval()), 5);
    h.advance(10_000);
    assert_eq!(fake.count("get_value"), 1);
    assert_eq!(h.badge().as_deref(), Some("TTL: 50s"));
}

#[gpui_kit::test]
fn polls_at_interval_and_reports_to_parent(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", "value", 60));
    fake.push_value(string_value("k", "refreshed", 45));
    let mut h = harness(cx, fake.clone(), "k", options_for(true, 5));
    h.advance(5_000);
    assert_eq!(fake.count("get_value"), 2);
    assert_eq!(h.loaded_events().len(), 2, "a poll reports to the parent for the size badge");
    assert_eq!(h.loaded_events()[1].ttl, 45);
    assert_eq!(h.string_text(), "refreshed");
    assert_eq!(h.badge().as_deref(), Some("TTL: 45s"));
}

#[gpui_kit::test]
fn poll_skips_while_member_dialog_open(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_value(string(59));
    let mut h = harness(cx, fake.clone(), "k", options_for(true, 1));
    h.stub_body();
    h.pause.set(PauseInputs { member_dialog: true, ..PauseInputs::default() });
    h.advance(3_000);
    assert_eq!(fake.count("get_value"), 1);
    h.pause.set(PauseInputs::default());
    h.advance(1_000);
    assert_eq!(fake.count("get_value"), 2);
}

#[gpui_kit::test]
fn poll_keeps_going_when_ttl_starts_at_zero(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(0));
    fake.push_value(string(30));
    let mut h = harness(cx, fake.clone(), "k", options_for(true, 1));
    h.advance(1_000);
    assert_eq!(fake.count("get_value"), 2);
    assert_eq!(h.badge().as_deref(), Some("TTL: 30s"));
}

#[gpui_kit::test]
fn poll_failure_stops_polling_without_persisting(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_err::<RedisValue>("get_value", "network unavailable");
    let mut h = harness(cx, fake.clone(), "k", options_for(true, 1));
    h.advance(1_000);
    assert_eq!(fake.count("get_value"), 2);
    assert!(!h.read(|v, _| v.auto_refresh_enabled()), "the in-memory switch is off");
    assert_eq!(stored(&mut h, ENABLED_KEY), Some(json!(true)), "the stored switch is unchanged");
    h.advance(5_000);
    assert_eq!(fake.count("get_value"), 2, "no tight retry loop");
    assert!(h.toasts().is_empty(), "a background failure does not toast");
}

#[gpui_kit::test]
fn poll_survives_external_persist(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_value(string(-1));
    fake.push_value(string(30));
    let mut h = harness(cx, fake.clone(), "k", options_for(true, 1));
    h.advance(1_000);
    assert_eq!(h.badge().as_deref(), Some("no expiry"));
    h.advance(1_000);
    assert_eq!(fake.count("get_value"), 3);
    assert_eq!(h.badge().as_deref(), Some("TTL: 30s"));
}

#[gpui_kit::test]
fn hidden_window_pauses_and_resume_restarts(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    for _ in 0..3 {
        fake.push_value(string(45));
    }
    let mut h = harness(cx, fake.clone(), "k", options_for(true, 1));
    h.with(|viewer, _, cx| viewer.set_window_active(false, cx));
    assert_eq!(h.read(|v, _| v.timers_running()), (false, false));
    h.advance(5_000);
    assert_eq!(fake.count("get_value"), 1);
    h.with(|viewer, _, cx| viewer.set_window_active(true, cx));
    h.advance(1_000);
    assert_eq!(fake.count("get_value"), 2);
}

#[gpui_kit::test]
fn manual_refresh_keeps_elapsed_ttl_time(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    let mut h = harness(cx, fake, "k", Opts::default());
    h.advance(10_000);
    h.with(|viewer, _, cx| viewer.set_window_active(false, cx));
    // The clock runs while the timers are stopped.
    h.clock.set(h.clock.0.get() + 20_000);
    h.with(|viewer, _, cx| viewer.set_window_active(true, cx));
    assert_eq!(h.badge().as_deref(), Some("TTL: 30s"));
}

#[gpui_kit::test]
fn deactivated_tab_pauses_and_reactivation_resumes(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    for _ in 0..3 {
        fake.push_value(string(45));
    }
    let mut h = harness(cx, fake.clone(), "k", options_for(true, 1));
    h.with(|viewer, _, cx| viewer.pause(cx));
    h.advance(5_000);
    assert_eq!(fake.count("get_value"), 1);
    h.with(|viewer, _, cx| viewer.resume(cx));
    h.advance(1_000);
    assert_eq!(fake.count("get_value"), 2);
}

#[gpui_kit::test]
fn all_timers_use_the_injected_clock(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_value(string(55));
    let mut h = harness(cx, fake.clone(), "k", options_for(true, 3));
    h.advance(3_000);
    // Three one-second ticks and exactly one 3 s poll (the poll re-syncs the countdown to its own answer).
    assert_eq!(h.read(|v, _| v.tick_count()), 3);
    assert_eq!(fake.count("get_value"), 2);
    assert_eq!(h.read(|v, _| v.countdown()), 55);
}

#[gpui_kit::test]
fn auto_refresh_menu_choices_persist(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    let mut h = harness(cx, fake, "k", options_for(false, 5));
    h.with(|viewer, _, cx| viewer.select_auto_refresh_interval(3, cx));
    assert!(h.read(|v, _| v.auto_refresh_enabled()));
    assert_eq!(stored(&mut h, ENABLED_KEY), Some(json!(true)));
    assert_eq!(stored(&mut h, INTERVAL_KEY).and_then(|v| v.as_f64()), Some(3.0));
    h.with(|viewer, _, cx| viewer.disable_auto_refresh(cx));
    assert_eq!(stored(&mut h, ENABLED_KEY), Some(json!(false)));
    assert_eq!(h.read(|v, _| v.timers_running().1), false);
}

// ------------------------------------------------------------------------------------------- TTL

#[gpui_kit::test]
fn ttl_save_persist_for_none(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_value(string(-1));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.start_ttl_edit();
    h.set_mode(ExpiryMode::None);
    h.save_ttl();
    assert_eq!(fake.calls_of("set_ttl").iter().map(|c| c.args[1].clone()).collect::<Vec<_>>(), ["-1"]);
    assert_eq!(fake.count("set_expire_at"), 0);
    assert!(!h.read(|v, _| v.is_editing_ttl()));
    assert_eq!(h.badge().as_deref(), Some("no expiry"));
}

#[gpui_kit::test]
fn ttl_save_uses_expireat_for_date(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_value(string(60));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.start_ttl_edit();
    h.set_mode(ExpiryMode::At);
    let date = LocalDateTime::new(2099, 2, 3, 4, 5, 6);
    let editor = h.read(|v, _| v.ttl_editor().cloned()).unwrap();
    h.cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_expire_at(Some(date), cx)));
    h.save_ttl();
    let expected = dbx_gpui::widgets::date_time_picker::calendar_date_time_to_unix_seconds(date, &|secs| {
        dbx_gpui::platform::local_utc_offset_secs(secs)
    })
    .unwrap();
    let calls = fake.calls_of("set_expire_at");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].args[1], expected.to_string());
    assert_eq!(fake.count("set_ttl"), 0);
}

#[gpui_kit::test]
fn mode_switch_to_date_prefills_now_plus_ttl(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    let mut h = harness(cx, fake, "k", Opts::default());
    h.start_ttl_edit();
    h.set_mode(ExpiryMode::At);
    let editor = h.read(|v, _| v.ttl_editor().cloned()).unwrap();
    let at = editor.read_with(&h.cx, |editor, _| editor.expire_at()).expect("pre-filled");
    let want = dbx_gpui::redis::value::ttl_editor::expire_at_for(START_MS, 60).unwrap();
    assert_eq!(at, want);
}

#[gpui_kit::test]
fn invalid_ttl_toasts_and_stays_open(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.start_ttl_edit();
    h.set_mode(ExpiryMode::Ttl);
    h.save_ttl();
    assert_eq!(h.toasts(), vec![("Enter a positive whole-number TTL in seconds".to_string(), 3000)]);
    assert!(h.read(|v, _| v.is_editing_ttl()));
    assert_eq!(fake.count("set_ttl"), 0);
}

#[gpui_kit::test]
fn second_ttl_save_while_pending_is_ignored(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    let pending = fake.defer::<()>("set_ttl");
    fake.push_value(string(60));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.start_ttl_edit();
    h.save_ttl();
    assert!(h.read(|v, _| v.is_saving_ttl()));
    h.save_ttl();
    assert_eq!(fake.count("set_ttl"), 1);
    let _ = pending.send(Ok(()));
    h.settle();
    assert!(!h.read(|v, _| v.is_saving_ttl()));
}

const MISSING: &str = "Redis key no longer exists; EXPIRE was not applied";

#[gpui_kit::test]
fn ttl_save_failure_removes_key_that_disappeared(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_value(none_value("k"));
    fake.push_err::<()>("set_ttl", MISSING);
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.start_ttl_edit();
    h.save_ttl();
    assert_eq!(fake.calls_of("set_ttl")[0].args[1], "60");
    assert_eq!(fake.count("get_value"), 2);
    assert_eq!(h.deleted_events(), 1);
    assert_eq!(h.toasts(), vec![(MISSING.to_string(), 3000)]);
}

#[gpui_kit::test]
fn ttl_save_unrelated_error_keeps_draft(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", "value", 60));
    fake.push_value(string_value("k", "server", 60));
    let noperm = "NOPERM this user has no permissions to run the 'expire' command";
    fake.push_err::<()>("set_ttl", noperm);
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.stub_body();
    h.draft.set(true);
    h.start_ttl_edit();
    h.save_ttl();
    assert_eq!(fake.count("get_value"), 2);
    assert_eq!(h.string_text(), "value", "the draft's value is kept");
    assert_eq!(h.deleted_events(), 0);
    assert_eq!(h.toasts(), vec![(noperm.to_string(), 3000)]);
    assert!(h.read(|v, _| v.is_editing_ttl()), "the editor stays open after a failure");
}

#[gpui_kit::test]
fn ttl_save_success_keeps_draft(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", "value", 60));
    fake.push_value(string_value("k", "server", 42));
    let mut h = harness(cx, fake, "k", Opts::default());
    h.stub_body();
    h.draft.set(true);
    h.start_ttl_edit();
    h.save_ttl();
    assert_eq!(h.string_text(), "value");
    assert_eq!(h.badge().as_deref(), Some("TTL: 42s"));
}

#[gpui_kit::test]
fn refresh_after_ttl_save_removes_missing_key(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_err::<RedisValue>("get_value", "RedisJSON key no longer exists");
    fake.push_value(none_value("k"));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.start_ttl_edit();
    h.save_ttl();
    assert_eq!(fake.count("get_value"), 3);
    assert_eq!(h.deleted_events(), 1);
    assert!(h.toasts().is_empty());
}

#[gpui_kit::test]
fn redisjson_deletion_needs_two_confirming_reads(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_err::<RedisValue>("get_value", "RedisJSON key no longer exists");
    fake.push_err::<RedisValue>("get_value", "RedisJSON key no longer exists");
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.start_ttl_edit();
    h.save_ttl();
    assert_eq!(fake.count("get_value"), 3);
    assert_eq!(h.deleted_events(), 1);
    assert!(h.toasts().is_empty());
}

#[gpui_kit::test]
fn old_expiry_error_alone_does_not_remove_key(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(60));
    fake.push_err::<RedisValue>("get_value", "network unavailable");
    fake.push_err::<RedisValue>("get_value", "network unavailable");
    fake.push_err::<()>("set_ttl", MISSING);
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.start_ttl_edit();
    h.save_ttl();
    assert_eq!(fake.count("get_value"), 3, "the signal earns one retry");
    assert_eq!(h.deleted_events(), 0);
    assert_eq!(h.toasts(), vec![(MISSING.to_string(), 3000)]);
}

// ----------------------------------------------------------------------------------------- actions

#[gpui_kit::test]
fn delete_confirm_then_delete_key_then_deleted_event(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("my\\key", "v", -1));
    let mut h = harness(cx, fake.clone(), "my\\key", Opts::default());
    h.with(|viewer, window, cx| viewer.request_delete(window, cx));
    let dialog = h.danger().expect("the delete confirm");
    let (message, details) = dialog.read_with(&h.cx, |dialog, cx| {
        (dialog.message_text(cx).to_string(), dialog.details_text().map(str::to_string))
    });
    assert_eq!(message, "This delete operation may be irreversible. Continue?");
    assert_eq!(details.as_deref(), Some("Redis key: my\\key"));
    assert_eq!(fake.count("delete_key"), 0);
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.confirm(window, cx)));
    h.settle();
    assert_eq!(fake.calls_of("delete_key")[0].args, [b64("my\\key")]);
    assert_eq!(h.deleted_events(), 1);
}

#[gpui_kit::test]
fn delete_cancel_sends_nothing(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.with(|viewer, window, cx| viewer.request_delete(window, cx));
    let dialog = h.danger().expect("the confirm");
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.cancel(window, cx)));
    h.settle();
    assert_eq!(fake.count("delete_key"), 0);
    assert_eq!(h.deleted_events(), 0);
}

fn open_rename(h: &mut Harness) -> Entity<dbx_gpui::redis::value::rename_dialog::RenameDialog> {
    h.with(|viewer, window, cx| viewer.open_rename(window, cx));
    h.read(|viewer, _| viewer.rename_dialog().cloned()).expect("the rename dialog")
}

fn rename_to(h: &mut Harness, dialog: &Entity<dbx_gpui::redis::value::rename_dialog::RenameDialog>, name: &str) {
    h.cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_text(name, window, cx);
            dialog.submit(window, cx);
        })
    });
    h.settle();
}

#[gpui_kit::test]
fn rename_unchanged_name_is_a_no_op(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    let dialog = open_rename(&mut h);
    assert_eq!(dialog.read_with(&h.cx, |dialog, cx| dialog.text(cx)), "k");
    rename_to(&mut h, &dialog, "k");
    assert_eq!(fake.count("rename_key"), 0);
    assert!(dialog.read_with(&h.cx, |dialog, _| dialog.is_closed()));
    assert!(h.renamed_events().is_empty());
}

#[gpui_kit::test]
fn rename_empty_name_shows_the_required_error(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    let dialog = open_rename(&mut h);
    rename_to(&mut h, &dialog, "");
    assert_eq!(dialog.read_with(&h.cx, |dialog, _| dialog.error().to_string()), "Enter a key name");
    assert!(!dialog.read_with(&h.cx, |dialog, _| dialog.is_closed()));
    assert_eq!(fake.count("rename_key"), 0);
}

#[gpui_kit::test]
fn rename_error_stays_in_dialog(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    fake.push_err::<()>("rename_key", "target key already exists");
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    let dialog = open_rename(&mut h);
    rename_to(&mut h, &dialog, "taken");
    assert_eq!(dialog.read_with(&h.cx, |dialog, _| dialog.error().to_string()), "target key already exists");
    assert!(!dialog.read_with(&h.cx, |dialog, _| dialog.is_closed()));
    assert!(!dialog.read_with(&h.cx, |dialog, _| dialog.is_saving()));
    assert!(h.renamed_events().is_empty());
    assert!(h.toasts().is_empty());
}

#[gpui_kit::test]
fn rename_sends_base64_of_new_name(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let mut h = harness(cx, fake.clone(), "old", Opts::default());
    let dialog = open_rename(&mut h);
    rename_to(&mut h, &dialog, "new key");
    assert_eq!(fake.calls_of("rename_key")[0].args, [b64("old"), b64("new key")]);
    assert_eq!(h.toasts(), vec![("Renamed \"old\" to \"new key\"".to_string(), 2000)]);
    assert!(dialog.read_with(&h.cx, |dialog, _| dialog.is_closed()));
}

#[gpui_kit::test]
fn rename_emits_display_with_escaped_backslash(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let mut h = harness(cx, fake.clone(), "old", Opts::default());
    let dialog = open_rename(&mut h);
    rename_to(&mut h, &dialog, "a\\b");
    assert_eq!(h.renamed_events(), vec![(b64("old"), b64("a\\b"), "a\\\\b".to_string())]);
}

#[gpui_kit::test]
fn copy_actions_refuse_for_truncated_string(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let mut value = string(-1);
    value.data = RedisValueData::String { content: blob("abc"), total_bytes: Some(45_000_000), truncated: true };
    fake.push_value(value);
    let mut h = harness(cx, fake, "k", Opts::default());
    h.with(|viewer, _, cx| viewer.copy_value(cx));
    h.with(|viewer, _, cx| viewer.copy_insert_statement(cx));
    let unavailable =
        "Large-value previews cannot be copied, decoded, or used to generate insert statements".to_string();
    assert_eq!(h.toasts(), vec![(unavailable.clone(), 3000), (unavailable, 3000)]);
    assert_eq!(h.read(|v, _| v.size_label()), "42.9 MB");
}

#[gpui_kit::test]
fn copy_value_and_insert_statement_toast_and_write_the_clipboard(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", "hello", 30));
    let mut h = harness(cx, fake, "k", Opts::default());
    h.with(|viewer, _, cx| viewer.copy_value(cx));
    assert_eq!(h.cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("hello"));
    h.with(|viewer, _, cx| viewer.copy_insert_statement(cx));
    assert_eq!(
        h.cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
        Some("SET \"k\" \"hello\"\nEXPIRE \"k\" 30")
    );
    assert_eq!(h.toasts(), vec![("Copied".to_string(), 2000), ("Copy Insert Statement".to_string(), 2000)]);
}

#[gpui_kit::test]
fn copy_insert_statement_of_binary_data_toasts(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let mut value = string(-1);
    value.data = RedisValueData::String { content: binary_blob(&[0xff, 0x00]), total_bytes: None, truncated: false };
    fake.push_value(value);
    let mut h = harness(cx, fake, "k", Opts::default());
    h.with(|viewer, _, cx| viewer.copy_insert_statement(cx));
    assert_eq!(h.toasts(), vec![("Cannot generate insert statement for binary data".to_string(), 3000)]);
}

/// A string over 256,000 characters (rule 3): the fake holds any size; the core's 64 KiB cap is not in play.
fn big_value(len: usize) -> RedisValue {
    string_value("k", &"x".repeat(len), -1)
}

#[gpui_kit::test]
fn a_large_copy_formats_off_the_ui_thread_and_a_newer_copy_wins(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(big_value(300_000));
    let mut h = harness(cx, fake, "k", Opts::default());
    let viewer = h.viewer.clone();
    // Nothing is written until the executor ran: the format is not UI work.
    h.cx.update(|_, cx| viewer.update(cx, |viewer, cx| viewer.copy_value(cx)));
    assert!(h.cx.read_from_clipboard().is_none(), "the clipboard waits for the background format");
    assert!(h.toasts().is_empty());
    h.settle();
    let copied = h.cx.read_from_clipboard().and_then(|item| item.text()).expect("the value was copied");
    assert_eq!(copied.len(), 300_000);
    assert_eq!(h.toasts(), vec![("Copied".to_string(), 2000)]);
    // A second copy started before the first lands supersedes it (`copy_gen`): one toast, the newer text.
    let before = h.toasts().len();
    h.cx.update(|_, cx| {
        viewer.update(cx, |viewer, cx| {
            viewer.copy_value(cx);
            viewer.copy_insert_statement(cx);
        })
    });
    h.settle();
    let copied = h.cx.read_from_clipboard().and_then(|item| item.text()).expect("the statement was copied");
    assert!(copied.starts_with("SET \"k\" \""), "the newer copy wins: {}", &copied[..20.min(copied.len())]);
    assert_eq!(h.toasts().len() - before, 1, "the superseded copy writes nothing and toasts nothing");
}

#[gpui_kit::test]
fn the_draft_preserving_reload_lands_off_the_ui_thread(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", "mine", 100));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.stub_body();
    h.draft.set(true);
    fake.push_value(string_value("k", "server", 50));
    let viewer = h.viewer.clone();
    h.cx.update(|window, cx| {
        viewer.update(cx, |viewer, cx| {
            viewer.reload(LoadOptions { background: true, preserve_draft: true, ..LoadOptions::default() }, window, cx)
        })
    });
    // The countdown follows at once; the kept value is cloned with the new TTL once the executor ran.
    h.cx.run_until_parked();
    h.settle();
    assert_eq!(h.string_text(), "mine");
    assert_eq!(h.ttl(), Some(50));
    assert_eq!(h.loaded_events().last().unwrap().ttl, 50);
}

#[gpui_kit::test]
fn refresh_click_with_a_draft_does_nothing(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", "hello", -1));
    fake.push_value(string_value("k", "hello", -1));
    let mut h = harness(cx, fake.clone(), "k", Opts::default());
    h.stub_body();
    // Vue disables the button while a draft exists (`RVV:2744`): a click must not reload (no confirm either).
    h.draft.set(true);
    h.with(|_, _, cx| cx.notify());
    let button = h.cx.debug_bounds("redis-value-refresh").expect("the refresh button is drawn");
    h.cx.simulate_click(button.center(), Modifiers::none());
    h.settle();
    assert_eq!(fake.count("get_value"), 1, "a click on the disabled button reloads nothing");
    assert!(h.read(|v, cx| v.has_unsaved_draft(cx)));
    // The same click without a draft reloads: the click path itself works.
    h.draft.set(false);
    h.with(|_, _, cx| cx.notify());
    h.cx.simulate_click(button.center(), Modifiers::none());
    h.settle();
    assert_eq!(fake.count("get_value"), 2);
}

#[gpui_kit::test]
fn truncated_string_copy_buttons_take_no_click(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let mut value = string(-1);
    value.data = RedisValueData::String { content: blob("abc"), total_bytes: Some(45_000_000), truncated: true };
    fake.push_value(value);
    let mut h = harness(cx, fake, "k", Opts::default());
    for selector in ["redis-value-copy", "redis-value-copy-insert"] {
        let button = h.cx.debug_bounds(selector).expect("the button is drawn");
        h.cx.simulate_click(button.center(), Modifiers::none());
    }
    h.settle();
    assert!(h.toasts().is_empty(), "a disabled button does nothing (Vue's `disabled`)");
    assert!(h.cx.read_from_clipboard().is_none());
}

#[gpui_kit::test]
fn a_viewer_built_in_an_inactive_window_starts_idle(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(100));
    let opts = Opts { settings: vec![(ENABLED_KEY, json!(true))], inactive: true, ..Opts::default() };
    let mut h = harness(cx, fake, "k", opts);
    assert_eq!(h.read(|v, _| v.timers_running()), (false, false), "no countdown and no poll in a background window");
    h.cx.update(|window, _| window.activate_window());
    h.settle();
    assert_eq!(h.read(|v, _| v.timers_running()), (true, true), "activation starts them");
}

#[gpui_kit::test]
fn unknown_kind_renders_its_json(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(unknown_value("k"));
    let mut h = harness(cx, fake, "k", Opts::default());
    assert_eq!(h.read(|v, _| v.kind()), ValueKind::Unknown);
    assert!(h.exists("redis-value-body"));
}

// ---------------------------------------------------------------------------------------------- view

#[gpui_kit::test]
fn header_and_body_have_a_non_zero_size(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", "v", 90));
    let mut h = harness(cx, fake, "k", Opts::default());
    for selector in ["redis-value-viewer", "redis-value-key", "redis-value-body", "redis-value-type", "redis-value-ttl"]
    {
        let bounds = h.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        assert!(f32::from(bounds.size.width) > 10. && f32::from(bounds.size.height) > 10., "{selector}: {bounds:?}");
    }
    let root = h.cx.debug_bounds("redis-value-viewer").unwrap();
    assert!((f32::from(root.size.height) - HEIGHT).abs() < 1., "the viewer fills the window: {root:?}");
    let body = h.cx.debug_bounds("redis-value-body").unwrap();
    assert!(f32::from(body.size.height) > 400., "the body takes the rest: {body:?}");
    for selector in [
        "redis-value-refresh",
        "redis-value-auto-refresh",
        "redis-value-copy",
        "redis-value-copy-insert",
        "redis-value-rename",
        "redis-value-delete",
    ] {
        assert!(h.exists(selector), "{selector}");
    }
}

#[gpui_kit::test]
fn ttl_badge_click_opens_the_editor_with_non_zero_controls(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(90));
    let mut h = harness(cx, fake, "k", Opts::default());
    h.click("redis-value-ttl");
    assert!(h.read(|v, _| v.is_editing_ttl()));
    for selector in ["redis-ttl-editor", "redis-ttl-mode", "redis-ttl-input", "redis-ttl-save"] {
        let bounds = h.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        assert!(f32::from(bounds.size.width) > 10. && f32::from(bounds.size.height) > 10., "{selector}: {bounds:?}");
    }
    assert!(!h.exists("redis-value-ttl"), "the editor replaces the badge");
}

#[gpui_kit::test]
fn auto_refresh_chevron_opens_the_menu(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let mut h = harness(cx, fake, "k", options_for(false, 5));
    h.click("redis-value-auto-refresh");
    assert!(h.read(|v, cx| v.menu().read(cx).is_open()));
}

#[gpui_kit::test]
fn size_badge_reads_the_metadata(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(string(-1));
    let record = |size: u64, key_type: &str| KeyRecord {
        key_raw: raw("k"),
        display: Arc::from("k"),
        key_type: Arc::from(key_type),
        ttl: -1,
        size,
        preview: Arc::from(""),
    };
    let mut h = harness(cx, fake, "k", Opts { metadata: Some(record(2048, "string")), ..Opts::default() });
    assert_eq!(h.read(|v, _| v.size_label()), "2.0 KB");
    assert!(h.exists("redis-value-size"));
    h.with(|viewer, _, cx| viewer.set_metadata(Some(record(7, "hash")), cx));
    assert_eq!(h.read(|v, _| v.size_label()), "7");
    h.with(|viewer, _, cx| viewer.set_metadata(Some(record(0, "hash")), cx));
    assert_eq!(h.read(|v, _| v.size_label()), "");
}

#[test]
fn debug_output_redacts_keys_and_values() {
    let key = key("secret-key-name");
    let props = ValueViewerProps { key: key.clone(), key_display: "secret-key-name".into(), metadata: None };
    let shown = format!("{key:?} {props:?}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(!shown.contains(&b64("secret-key-name")), "{shown}");
    assert!(shown.contains("conn"));
    let value = Arc::new(string_value("secret-key-name", "secret-value", -1));
    let events = [
        ValueViewerEvent::Loaded(value),
        ValueViewerEvent::Deleted(raw("secret-key-name")),
        ValueViewerEvent::Renamed { old: raw("a-secret"), new: raw("b-secret"), new_display: Arc::from("b-secret") },
        ValueViewerEvent::Toast("secret toast".into(), 5),
    ];
    for event in events {
        let shown = format!("{event:?}");
        assert!(!shown.contains("secret"), "{shown}");
    }
    let _ = KeyRef { connection_id: "c".into(), db: 1, key_raw: raw("secret") };
    let more = dbx_gpui::redis::value::backend::LoadMore {
        key,
        key_type: "zset".into(),
        cursor: 0,
        count: 1,
        filter: Some("secret-filter".into()),
        sort_direction: None,
    };
    assert!(!format!("{more:?}").contains("secret"));
    // The types that carry key or value text (rule 7): a rename target, a decompressed text, a decoded msgpack
    // value and a backend message.
    use dbx_gpui::redis::value::codec::{decode_msgpack, Algorithm, Decompressed};
    use dbx_gpui::redis::value::rename_dialog::RenameDecision;
    use dbx_gpui::redis::value::viewer::LoadOutcome;
    let shown = [
        format!("{:?}", RenameDecision::Rename(raw("new-secret-key"))),
        format!("{:?}", Decompressed { text: "secret text".into(), algorithm: Algorithm::Gzip }),
        format!("{:?}", decode_msgpack(&[0xa6, b's', b'e', b'c', b'r', b'e', b't']).expect("a fixstr")),
        format!("{:?}", LoadOutcome::Failed("ERR no such key secret-key".into())),
    ];
    for text in shown {
        assert!(!text.contains("secret"), "{text}");
        assert!(!text.contains(&b64("new-secret-key")), "{text}");
    }
}

// ------------------------------------------------------------------------------------------ browser

#[derive(Clone)]
struct KeyFake {
    keys: Vec<&'static str>,
}

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async { Err("not used by the value tests".to_string()) })
}

impl RedisKeyBackend for KeyFake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn scan_keys_batch(&self, _: ScanKeys) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        let keys = self
            .keys
            .iter()
            .map(|name| RedisKeyInfo {
                key_display: (*name).to_string(),
                key_raw: (*name).to_string(),
                key_type: "string".into(),
                ttl: -1,
                size: 0,
                value_preview: String::new(),
            })
            .collect::<Vec<_>>();
        let total_keys = keys.len() as u64;
        Box::pin(async move { Ok(RedisScanResult { cursor: 0, keys, total_keys }) })
    }
    fn scan_values(&self, _: ScanValues) -> BoxFuture<'static, Result<RedisScanResult, String>> {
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

type ViewerSlot = Rc<RefCell<Option<Entity<RedisValueViewer>>>>;

#[allow(dead_code)]
struct BrowserHarness {
    viewer: ViewerSlot,
    browser: Entity<RedisBrowser>,
    cx: VisualTestContext,
    values: FakeValueBackend,
    clock: FakeClock,
}

fn browser_harness(cx: &mut TestAppContext, keys: Vec<&'static str>, values: FakeValueBackend) -> BrowserHarness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let clock = FakeClock::new(START_MS);
    let viewer: ViewerSlot = Rc::default();
    let inner = detail_factory(Rc::new(values.clone()), Rc::new(clock.clone()));
    let seen = viewer.clone();
    let slots = BrowserSlots {
        detail: Some(Rc::new(move |args, window, cx| {
            let pane = inner(args, window, cx)?;
            *seen.borrow_mut() = pane.view().downcast::<RedisValueViewer>().ok();
            Some(pane)
        })),
        ..BrowserSlots::default()
    };
    let key_backend: Rc<dyn RedisKeyBackend> = Rc::new(KeyFake { keys });
    let window =
        cx.add_window(move |window, cx| RedisBrowser::with_slots("conn".into(), 0, key_backend, slots, window, cx));
    let browser = window.root(cx).expect("browser");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1200.), px(800.)));
    let mut h = BrowserHarness { viewer, browser, cx, values, clock };
    // A test window starts inactive; the viewers the browser builds later read that when they are built.
    h.cx.update(|window, _| window.activate_window());
    h.settle();
    h
}

impl BrowserHarness {
    fn settle(&mut self) {
        for _ in 0..5 {
            self.cx.run_until_parked();
        }
    }

    fn select(&mut self, raw: &str) {
        let raw: dbx_gpui::redis::keylist::RawKey = raw.into();
        self.browser.update(&mut self.cx, |browser, cx| {
            browser.key_pane().clone().update(cx, |pane, cx| pane.select_key(Some(raw), cx))
        });
        self.settle();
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

    fn advance(&mut self, ms: u64) {
        for _ in 0..(ms / 1000) {
            self.clock.set(self.clock.0.get() + 1000);
            self.cx.executor().advance_clock(Duration::from_secs(1));
            self.settle();
        }
    }
}

fn keyed_value(raw: &str, text: &str, ttl: i64) -> RedisValue {
    let mut value = string_value(raw, text, ttl);
    value.key_raw = raw.into();
    value
}

#[gpui_kit::test]
fn browser_builds_new_viewer_per_selection_and_drops_on_none(cx: &mut TestAppContext) {
    let values = FakeValueBackend::new();
    values.push_value(keyed_value("a", "A", -1));
    values.push_value(keyed_value("b", "B", -1));
    let mut h = browser_harness(cx, vec!["a", "b"], values.clone());
    assert!(!h.browser.read_with(&h.cx, |b, _| b.has_detail_pane()));
    h.select("a");
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.detail_key()).as_deref(), Some("a"));
    assert!(h.cx.debug_bounds("redis-value-viewer").is_some());
    h.select("b");
    assert_eq!(values.calls_of("get_value").iter().map(|c| c.args[0].clone()).collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.detail_key()).as_deref(), Some("b"));
    h.browser
        .update(&mut h.cx, |browser, cx| browser.key_pane().clone().update(cx, |pane, cx| pane.select_key(None, cx)));
    h.settle();
    assert!(!h.browser.read_with(&h.cx, |b, _| b.has_detail_pane()));
}

#[gpui_kit::test]
fn browser_forwards_pause_resume_and_focus_find(cx: &mut TestAppContext) {
    let values = FakeValueBackend::new();
    for _ in 0..3 {
        values.push_value(keyed_value("a", "A", 45));
    }
    let mut h = browser_harness(cx, vec!["a"], values.clone());
    h.select("a");
    let viewer = h.viewer.borrow().clone().expect("the viewer");
    h.cx.update(|_, cx| viewer.update(cx, |viewer, cx| viewer.select_auto_refresh_interval(1, cx)));
    h.settle();
    assert_eq!(viewer.read_with(&h.cx, |v, _| v.timers_running()), (true, true));
    // Hiding the tab pauses the viewer through the pane; its timers stop and no poll runs.
    h.browser.update(&mut h.cx, |browser, cx| browser.on_deactivated(cx));
    h.settle();
    assert_eq!(viewer.read_with(&h.cx, |v, _| v.timers_running()), (false, false));
    h.advance(5_000);
    assert_eq!(values.count("get_value"), 1);
    // Showing it resumes: the next second polls.
    h.browser.update(&mut h.cx, |browser, cx| browser.on_activated(cx));
    h.settle();
    assert_eq!(viewer.read_with(&h.cx, |v, _| v.timers_running()), (true, true));
    h.advance(1_000);
    assert_eq!(values.count("get_value"), 2);
    // Mod+F: no pointer-down has landed in the viewer, so its surface is not active and the key search takes it.
    let browser = h.browser.clone();
    let focused = h.cx.update(|window, cx| browser.update(cx, |browser, cx| browser.focus_search(window, cx)));
    assert!(focused);
    assert!(h.cx.debug_bounds("redis-find-bar").is_none(), "the viewer declined");
}

/// T1 left this waiting for the viewer's find: while the detail panel is active and a pointer-down landed on the
/// value surface, Mod+F opens the viewer's find bar instead of the key search (`RVV:2622-2631`, `RKB:2748-2751`).
#[gpui_kit::test]
fn focus_search_prefers_viewer_when_detail_active(cx: &mut TestAppContext) {
    let values = FakeValueBackend::new();
    values.push_value(keyed_value("a", "hello world", 45));
    let mut h = browser_harness(cx, vec!["a"], values);
    h.select("a");
    let editor = h.cx.debug_bounds("redis-string-editor").expect("the string surface is drawn");
    h.cx.simulate_click(editor.center(), Modifiers::none());
    h.settle();
    let browser = h.browser.clone();
    let focused = h.cx.update(|window, cx| browser.update(cx, |browser, cx| browser.focus_search(window, cx)));
    assert!(focused);
    h.settle();
    assert!(h.cx.debug_bounds("redis-find-bar").is_some(), "the viewer's find took the shortcut");
}

#[gpui_kit::test]
fn viewer_events_reach_browser_hooks(cx: &mut TestAppContext) {
    let values = FakeValueBackend::new();
    values.push_value(keyed_value("a", "A", 30));
    let mut h = browser_harness(cx, vec!["a", "b"], values.clone());
    h.select("a");
    // Loaded: the loaded value's TTL reaches the key list's row (the scan said -1).
    assert_eq!(h.record("a").map(|r| r.ttl), Some(30));
    let viewer = h.viewer.borrow().clone().expect("the viewer");
    // Toast: the pane's factory shows it once, through the title bar's toast.
    h.cx.update(|_, cx| viewer.update(cx, |_, cx| cx.emit(ValueViewerEvent::Toast("hello".into(), 10))));
    h.settle();
    assert_eq!(h.cx.update(|_, cx| Toast::message(cx)).as_deref(), Some("hello"));
    // Renamed: the row changes identity and the browser reselects the new raw, building a new viewer.
    values.push_value(keyed_value("c", "A", -1));
    h.cx.update(|_, cx| {
        viewer.update(cx, |_, cx| {
            cx.emit(ValueViewerEvent::Renamed { old: "a".into(), new: "c".into(), new_display: Arc::from("c") })
        })
    });
    h.settle();
    assert!(!h.keys().contains(&"a".to_string()));
    assert!(h.keys().contains(&"c".to_string()));
    assert_eq!(h.browser.read_with(&h.cx, |b, _| b.detail_key()).as_deref(), Some("c"));
    // Deleted: the row leaves the list and the pane is gone.
    let renamed_viewer = h.viewer.borrow().clone().expect("the viewer of the new key");
    h.cx.update(|_, cx| renamed_viewer.update(cx, |_, cx| cx.emit(ValueViewerEvent::Deleted("c".into()))));
    h.settle();
    assert_eq!(h.keys(), ["b"]);
    assert!(!h.browser.read_with(&h.cx, |b, _| b.has_detail_pane()), "the deleted key's pane is dropped");
}

#[gpui_kit::test]
fn size_badge_updates_after_poll(cx: &mut TestAppContext) {
    let values = FakeValueBackend::new();
    values.push_value(keyed_value("a", "A", -1));
    values.push_value(keyed_value("a", "AAAAA", -1));
    let mut h = browser_harness(cx, vec!["a"], values);
    h.select("a");
    let viewer = h.viewer.borrow().clone().expect("the viewer");
    // The first load reported the value; the browser wrote the row and told the viewer.
    assert_eq!(viewer.read_with(&h.cx, |v, _| v.size_label()), "1 B");
    h.cx.update(|_, cx| viewer.update(cx, |viewer, cx| viewer.select_auto_refresh_interval(1, cx)));
    h.advance(1_000);
    assert_eq!(viewer.read_with(&h.cx, |v, _| v.size_label()), "5 B");
    assert_eq!(h.record("a").map(|r| r.size), Some(5));
}
