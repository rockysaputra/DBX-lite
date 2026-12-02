//! P5.3 Task 3: the String and ReJSON bodies of the Redis value viewer, the viewer preferences and the find bar,
//! over `FakeValueBackend` and the real viewer. Answers are immediate or held on a oneshot channel; no sleeps.
//!
//! Vue: `RedisValueViewer.vue:194-267,449-628,741-771,1153-1372,1424-1486,1629-1676,2540-2640,2814-2970`,
//! `RedisValueViewer.redisJson.spec.ts`, `RedisValueViewer.expiry.spec.ts:266-280`.

#[path = "common/redis_value_fake.rs"]
mod redis_value_fake;

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use dbx_app::redis::{RedisValue, RedisValueData};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::value::backend::{Clock, RedisValueBackend};
use dbx_gpui::redis::value::codec::{Codec, DecompressFail};
use dbx_gpui::redis::value::decoded::{CodecOutput, DecodeState};
use dbx_gpui::redis::value::find::{FindBar, FindBarEvent, FindHost};
use dbx_gpui::redis::value::json_pane::JsonPane;
use dbx_gpui::redis::value::prefs::ViewerPrefs;
use dbx_gpui::redis::value::string_pane::{DraftFormat, StringPane};
use dbx_gpui::redis::value::viewer::{RedisValueViewer, ValueViewerEvent, ValueViewerProps};
use dbx_gpui::services;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::value_view::{JsonTextMode, ValueView};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, size, App, ClipboardItem, Context, Entity, Focusable, Modifiers, Render, Subscription, TestAppContext,
    VisualTestContext, Window,
};
use redis_value_fake::*;
use serde_json::{json, Value};
use tempfile::TempDir;

const WIDTH: f32 = 1000.;
const HEIGHT: f32 = 700.;
const START_MS: i64 = 1_000_000;

struct HostView {
    viewer: Entity<RedisValueViewer>,
}

impl Render for HostView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.viewer.clone())
    }
}

struct Harness {
    viewer: Entity<RedisValueViewer>,
    cx: VisualTestContext,
    fake: FakeValueBackend,
    events: Rc<RefCell<Vec<ValueViewerEvent>>>,
    _subscription: Subscription,
    _dir: Option<TempDir>,
}

#[derive(Default)]
struct Opts {
    /// Settings rows set before the viewer is built.
    settings: Vec<(&'static str, Value)>,
}

fn harness(cx: &mut TestAppContext, fake: FakeValueBackend, opts: Opts) -> Harness {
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
    let backend: Rc<dyn RedisValueBackend> = Rc::new(fake.clone());
    let clock: Rc<dyn Clock> = Rc::new(FakeClock::new(START_MS));
    let slot: Rc<RefCell<Option<Entity<RedisValueViewer>>>> = Rc::default();
    let out = slot.clone();
    let events: Rc<RefCell<Vec<ValueViewerEvent>>> = Rc::default();
    let sink = events.clone();
    let subscription: Rc<RefCell<Option<Subscription>>> = Rc::default();
    let sub_out = subscription.clone();
    let window = cx.add_window(move |window, cx| {
        let props = ValueViewerProps { key: key("k"), key_display: "k".into(), metadata: None };
        let viewer = cx.new(|cx| RedisValueViewer::new(props, backend, clock, window, cx));
        let events = sink.clone();
        *sub_out.borrow_mut() = Some(
            cx.subscribe(&viewer, move |_, _, event: &ValueViewerEvent, _| events.borrow_mut().push(event.clone())),
        );
        *out.borrow_mut() = Some(viewer.clone());
        let host = cx.new(|_| HostView { viewer });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let viewer = slot.borrow_mut().take().expect("viewer");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
    let mut h =
        Harness { viewer, cx, fake, events, _subscription: subscription.borrow_mut().take().unwrap(), _dir: dir };
    // A test window starts inactive and the viewer follows the window: the app's windows are active when built.
    h.cx.update(|window, _| window.activate_window());
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..6 {
            self.cx.run_until_parked();
        }
    }

    fn string_pane(&mut self) -> Entity<StringPane> {
        let view = self.viewer.read_with(&self.cx, |viewer, _| viewer.body_view()).expect("a body is installed");
        view.downcast::<StringPane>().ok().expect("the body is a string pane")
    }

    fn json_pane(&mut self) -> Entity<JsonPane> {
        let view = self.viewer.read_with(&self.cx, |viewer, _| viewer.body_view()).expect("a body is installed");
        view.downcast::<JsonPane>().ok().expect("the body is a ReJSON pane")
    }

    /// Runs `f` on the string pane without letting the executors run afterwards.
    fn apply<R>(&mut self, f: impl FnOnce(&mut StringPane, &mut Window, &mut Context<StringPane>) -> R) -> R {
        let pane = self.string_pane();
        self.cx.update(|window, cx| pane.update(cx, |pane, cx| f(pane, window, cx)))
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut StringPane, &mut Window, &mut Context<StringPane>) -> R) -> R {
        let result = self.apply(f);
        self.settle();
        result
    }

    fn read<R>(&mut self, f: impl FnOnce(&StringPane, &App) -> R) -> R {
        let pane = self.string_pane();
        pane.read_with(&self.cx, |pane, cx| f(pane, cx))
    }

    fn with_json<R>(&mut self, f: impl FnOnce(&mut JsonPane, &mut Window, &mut Context<JsonPane>) -> R) -> R {
        let pane = self.json_pane();
        let result = self.cx.update(|window, cx| pane.update(cx, |pane, cx| f(pane, window, cx)));
        self.settle();
        result
    }

    fn read_json<R>(&mut self, f: impl FnOnce(&JsonPane, &App) -> R) -> R {
        let pane = self.json_pane();
        pane.read_with(&self.cx, |pane, cx| f(pane, cx))
    }

    fn viewer_with<R>(
        &mut self,
        f: impl FnOnce(&mut RedisValueViewer, &mut Window, &mut Context<RedisValueViewer>) -> R,
    ) -> R {
        let viewer = self.viewer.clone();
        let result = self.cx.update(|window, cx| viewer.update(cx, |viewer, cx| f(viewer, window, cx)));
        self.settle();
        result
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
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

    fn writes(&self, method: &str) -> Vec<String> {
        self.fake.calls_of(method).into_iter().map(|call| call.args[1].clone()).collect()
    }

    fn draft(&mut self) -> String {
        self.read(|pane, cx| pane.edit_text(cx))
    }
}

fn value_with(text: &str) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(string_value("k", text, -1));
    fake
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn binary_value(bytes: &[u8]) -> RedisValue {
    let mut value = string_value("k", "", -1);
    value.data = RedisValueData::String { content: binary_blob(bytes), total_bytes: None, truncated: false };
    value
}

/// The accent as it is stored: letters, a backslash, `u00e9`. The decoded view shows [`DECODED_CAFE`].
fn escaped_cafe() -> String {
    format!("caf{}u00e9", '\\')
}

const DECODED_CAFE: &str = "caf\u{e9}";

fn json_view_prefs() -> Opts {
    Opts { settings: vec![("dbx-redis-value-format", json!("json"))] }
}

// ----------------------------------------------------------------------------------------------- prefs

fn store() -> (SettingsStore, TempDir) {
    let temp = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(temp.path().join("data"))).expect("services");
    let store = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).expect("settings");
    (store, temp)
}

#[test]
fn prefs_read_defaults() {
    let (store, _dir) = store();
    let prefs = ViewerPrefs::read(&store);
    assert_eq!(
        prefs,
        ViewerPrefs {
            value_format: ValueView::Utf8,
            codec: Codec::None,
            word_wrap: true,
            json_mode: JsonTextMode::Decoded,
            auto_refresh_enabled: false,
            auto_refresh_secs: 5,
        }
    );
}

#[test]
fn prefs_cut_codec_reads_as_none() {
    use dbx_gpui::redis::value::prefs::{remember_codec, VALUE_CODEC_KEY};
    let (mut store, _dir) = store();
    store.set_raw(VALUE_CODEC_KEY, json!("pickle")).unwrap();
    assert_eq!(ViewerPrefs::read(&store).codec, Codec::None, "a cut codec reads as none");
    assert_eq!(store.raw(VALUE_CODEC_KEY), Some(&json!("pickle")), "the row is left in storage");
    remember_codec(&mut store, Codec::Msgpack);
    assert_eq!(ViewerPrefs::read(&store).codec, Codec::Msgpack);
    store.set_raw(VALUE_CODEC_KEY, json!("gzip")).unwrap();
    assert_eq!(ViewerPrefs::read(&store).codec, Codec::Gzip);
}

#[test]
fn prefs_unicode_format_stores_utf8() {
    use dbx_gpui::redis::value::prefs::{remember_value_format, VALUE_FORMAT_KEY};
    let (mut store, _dir) = store();
    for view in [ValueView::Yaml, ValueView::Xml, ValueView::UnicodeJson] {
        remember_value_format(&mut store, view);
        assert_eq!(store.raw(VALUE_FORMAT_KEY), Some(&json!("utf8")), "{view:?} is stored as utf8 (R7)");
    }
    remember_value_format(&mut store, ValueView::Hex);
    assert_eq!(ViewerPrefs::read(&store).value_format, ValueView::Hex);
    store.set_raw(VALUE_FORMAT_KEY, json!("raw")).unwrap();
    assert_eq!(ViewerPrefs::read(&store).value_format, ValueView::Utf8, "raw reads as utf8");
}

#[test]
fn prefs_interval_is_clamped() {
    use dbx_gpui::redis::value::prefs::{remember_auto_refresh, AUTO_REFRESH_INTERVAL_KEY};
    let (mut store, _dir) = store();
    store.set_raw(AUTO_REFRESH_INTERVAL_KEY, json!(99999)).unwrap();
    assert_eq!(ViewerPrefs::read(&store).auto_refresh_secs, 3600);
    store.set_raw(AUTO_REFRESH_INTERVAL_KEY, json!(0)).unwrap();
    assert_eq!(ViewerPrefs::read(&store).auto_refresh_secs, 1);
    remember_auto_refresh(&mut store, true, 10);
    let prefs = ViewerPrefs::read(&store);
    assert_eq!((prefs.auto_refresh_enabled, prefs.auto_refresh_secs), (true, 10));
}

#[gpui_kit::test]
fn word_wrap_toggle_persists(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello"), Opts { settings: vec![("dbx-redis-json-word-wrap", json!(true))] });
    assert!(h.read(|pane, _| pane.word_wrap()));
    h.with(|pane, window, cx| pane.set_word_wrap(false, window, cx));
    assert!(!h.read(|pane, _| pane.word_wrap()));
    let stored = h.cx.update(|_, cx| cx.global::<SettingsStore>().raw("dbx-redis-json-word-wrap").cloned());
    assert_eq!(stored, Some(json!(false)));
    let prefs = h.cx.update(|_, cx| dbx_gpui::redis::value::prefs::read_prefs(cx));
    assert!(!prefs.word_wrap, "a new viewer reads wrap off");
}

// -------------------------------------------------------------------------------------- load and view

#[gpui_kit::test]
fn string_loads_with_preferred_view(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with(r#"{"a":1}"#), json_view_prefs());
    assert_eq!(h.read(|pane, _| pane.view()), ValueView::Json);
    assert_eq!(h.draft(), "{\n  \"a\": 1\n}", "the JSON view holds the pretty text");
    assert_eq!(h.read(|pane, _| pane.draft_format()), DraftFormat::Json);

    // A value that is not JSON falls back to the detail's default view.
    let mut h = harness(cx, value_with("plain"), json_view_prefs());
    assert_eq!(h.read(|pane, _| pane.view()), ValueView::Utf8);
    assert_eq!(h.draft(), "plain");
}

#[gpui_kit::test]
fn truncated_string_forces_none_codec_and_blocks_actions(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let mut value = string_value("k", "prefix of a large value", -1);
    value.data = RedisValueData::String {
        content: blob("prefix of a large value"),
        total_bytes: Some(10 * 1024 * 1024),
        truncated: true,
    };
    fake.push_value(value);
    let mut h = harness(cx, fake, Opts { settings: vec![("dbx-redis-value-codec", json!("gzip"))] });
    assert_eq!(h.read(|pane, _| pane.codec()), Codec::None, "the stored codec is ignored for a preview");
    assert!(h.read(|pane, _| pane.is_truncated()));
    assert!(h.drawn("redis-large-string-hint"), "the preview hint row is drawn");
    assert!(!h.drawn("redis-string-footer"), "no Discard or Save for a preview");
    // The codec buttons refuse.
    h.with(|pane, window, cx| pane.set_codec(Codec::Gzip, window, cx));
    assert_eq!(h.read(|pane, _| pane.codec()), Codec::None);
    assert!(!h.read(|pane, _| pane.can_edit_current_format()));
    // Copy refuses with the unavailable message (3000 ms).
    h.viewer_with(|viewer, _, cx| viewer.copy_value(cx));
    let toasts = h.toasts();
    assert!(toasts.iter().any(|(text, ms)| text.contains("preview") && *ms == 3000), "{toasts:?}");
}

#[gpui_kit::test]
fn binary_string_is_read_only(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(binary_value(&[0xff, 0x00, 0xfe, 0x80]));
    let mut h = harness(cx, fake, Opts::default());
    assert!(h.read(|pane, _| pane.is_binary()));
    assert!(h.drawn("redis-binary-hint"), "the binary hint is drawn");
    assert!(!h.drawn("redis-string-footer"), "no Save row");
    assert!(!h.read(|pane, _| pane.can_edit_current_format()));
    assert!(!h.read(|pane, _| pane.is_editing()));
    // Saving is ignored.
    h.with(|pane, window, cx| pane.save(window, cx));
    assert!(h.fake.calls_of("set_string").is_empty());
}

// ----------------------------------------------------------------------------------------- save rules

#[gpui_kit::test]
fn save_string_writes_edit_value_then_reloads(cx: &mut TestAppContext) {
    let fake = value_with("hello");
    fake.push_value(string_value("k", "world", -1));
    let mut h = harness(cx, fake, Opts::default());
    assert!(h.read(|pane, _| pane.is_editing()));
    assert!(!h.read(|pane, _| pane.value_changed()));
    h.with(|pane, window, cx| pane.set_draft_text("world", window, cx));
    assert!(h.read(|pane, _| pane.value_changed()));
    h.with(|pane, window, cx| pane.save(window, cx));
    assert_eq!(h.writes("set_string"), vec!["world".to_string()]);
    assert_eq!(h.fake.count("get_value"), 2, "a foreground reload follows");
    assert!(!h.read(|pane, _| pane.value_changed()), "the loaded value is the new baseline");
    assert!(!h.read(|pane, _| pane.is_saving()));
    assert_eq!(h.draft(), "world");
}

#[gpui_kit::test]
fn save_json_compacts_and_writes(cx: &mut TestAppContext) {
    let fake = value_with(r#"{"a": 1, "b": [1, 2]}"#);
    fake.push_value(string_value("k", r#"{"a":2,"b":[1,2]}"#, -1));
    let mut h = harness(cx, fake, json_view_prefs());
    let edited = h.draft().replace("\"a\": 1", "\"a\": 2");
    h.with(|pane, window, cx| pane.set_draft_text(&edited, window, cx));
    h.with(|pane, window, cx| pane.save(window, cx));
    assert_eq!(h.writes("set_string"), vec![r#"{"a":2,"b":[1,2]}"#.to_string()]);
}

#[gpui_kit::test]
fn invalid_json_toasts_and_does_not_write(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with(r#"{"a":1}"#), json_view_prefs());
    h.with(|pane, window, cx| pane.set_draft_text("{\"a\": ", window, cx));
    h.with(|pane, window, cx| pane.save(window, cx));
    assert!(h.fake.calls_of("set_string").is_empty());
    let toasts = h.toasts();
    assert!(toasts.iter().any(|(_, ms)| *ms == 3000), "{toasts:?}");
    assert!(h.read(|pane, _| pane.value_changed()), "the draft stays");
}

#[gpui_kit::test]
fn save_json_in_decoded_mode_keeps_untouched_escapes(cx: &mut TestAppContext) {
    let escaped = escaped_cafe();
    let fake = value_with(&format!(r#"{{"a":"{escaped}","b":1}}"#));
    fake.push_value(string_value("k", "{}", -1));
    let mut h = harness(cx, fake, json_view_prefs());
    assert_eq!(h.read(|pane, _| pane.json_mode()), JsonTextMode::Decoded);
    let draft = h.draft();
    assert!(draft.contains(DECODED_CAFE) && !draft.contains(&escaped), "the editor shows the decoded text: {draft}");
    let edited = draft.replace("\"b\": 1", "\"b\": 2");
    h.with(|pane, window, cx| pane.set_draft_text(&edited, window, cx));
    h.with(|pane, window, cx| pane.save(window, cx));
    // Saving the display baseline's text instead of mapping it back onto the raw one would write the character.
    assert_eq!(h.writes("set_string"), vec![format!(r#"{{"a":"{escaped}","b":2}}"#)], "the untouched escape is kept");
}

#[gpui_kit::test]
fn duplicate_members_survive_string_json_save(cx: &mut TestAppContext) {
    let fake = value_with(r#"{"a":1,"a":2,"b":3}"#);
    fake.push_value(string_value("k", "{}", -1));
    let mut h = harness(cx, fake, json_view_prefs());
    let edited = h.draft().replace("\"b\": 3", "\"b\": 4");
    h.with(|pane, window, cx| pane.set_draft_text(&edited, window, cx));
    h.with(|pane, window, cx| pane.save(window, cx));
    assert_eq!(h.writes("set_string"), vec![r#"{"a":1,"a":2,"b":4}"#.to_string()]);
}

#[gpui_kit::test]
fn backend_error_keeps_the_draft_and_toasts(cx: &mut TestAppContext) {
    let fake = value_with("hello");
    fake.push_err::<()>("set_string", "READONLY You can't write");
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_draft_text("world", window, cx));
    h.with(|pane, window, cx| pane.save(window, cx));
    assert_eq!(h.draft(), "world");
    assert!(!h.read(|pane, _| pane.is_saving()));
    assert!(h.toasts().iter().any(|(text, ms)| text.contains("READONLY") && *ms == 3000));
    assert_eq!(h.fake.count("get_value"), 1, "no reload after a failed write");
}

#[gpui_kit::test]
fn leaving_json_clean_drops_dirty_flag(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with(r#"{"a":1}"#), json_view_prefs());
    assert!(!h.read(|pane, _| pane.has_retained_draft()));
    h.with(|pane, window, cx| pane.set_view(ValueView::Utf8, window, cx));
    assert_eq!(h.draft(), r#"{"a":1}"#, "the original text is back");
    assert!(!h.read(|pane, _| pane.has_retained_draft()), "the pretty baseline must not look dirty");
    assert!(!h.read(|pane, _| pane.value_changed()));
    assert_eq!(h.read(|pane, _| pane.draft_format()), DraftFormat::Utf8);
    // And back: the JSON draft baseline is swapped in again.
    h.with(|pane, window, cx| pane.set_view(ValueView::Json, window, cx));
    assert_eq!(h.draft(), "{\n  \"a\": 1\n}");
    assert!(!h.read(|pane, _| pane.has_retained_draft()));
}

#[gpui_kit::test]
fn dirty_json_draft_survives_tab_switch(cx: &mut TestAppContext) {
    let fake = value_with(r#"{"a":1}"#);
    fake.push_value(string_value("k", "{}", -1));
    let mut h = harness(cx, fake, json_view_prefs());
    let edited = h.draft().replace('1', "2");
    h.with(|pane, window, cx| pane.set_draft_text(&edited, window, cx));
    assert!(h.read(|pane, _| pane.has_retained_draft()));
    // To a read-only view: the Save flag drops, the retained draft stays (it blocks refresh).
    h.with(|pane, window, cx| pane.set_view(ValueView::Hex, window, cx));
    assert!(h.read(|pane, _| pane.shows_hex()));
    assert!(!h.read(|pane, _| pane.value_changed()), "stringValueChanged is false in a read-only view");
    assert!(h.read(|pane, _| pane.has_retained_draft()), "hasRetainedStringDraft stays true");
    assert!(h.viewer.read_with(&h.cx, |viewer, cx| viewer.has_unsaved_draft(cx)));
    assert_eq!(h.draft(), edited);
    // Back to UTF-8: the draft is still marked JSON, so Save still compacts.
    h.with(|pane, window, cx| pane.set_view(ValueView::Utf8, window, cx));
    assert_eq!(h.read(|pane, _| pane.draft_format()), DraftFormat::Json);
    h.with(|pane, window, cx| pane.save(window, cx));
    assert_eq!(h.writes("set_string"), vec![r#"{"a":2}"#.to_string()]);
}

#[gpui_kit::test]
fn raw_decoded_switch_converts_draft(cx: &mut TestAppContext) {
    let escaped = escaped_cafe();
    let fake = value_with(&format!(r#"{{"a":"{escaped}"}}"#));
    fake.push_value(string_value("k", "{}", -1));
    let mut h = harness(cx, fake, json_view_prefs());
    let decoded = h.draft();
    assert!(decoded.contains(DECODED_CAFE) && !decoded.contains(&escaped), "{decoded}");
    h.with(|pane, window, cx| pane.set_json_mode(JsonTextMode::Raw, window, cx));
    let raw = h.draft();
    assert!(raw.contains(&escaped) && !raw.contains(DECODED_CAFE), "the draft is converted, not reset: {raw}");
    assert!(!h.read(|pane, _| pane.value_changed()), "a clean draft equals the new baseline");
    // An edit survives the switch both ways.
    let edited = raw.replace("\"a\"", "\"b\"");
    h.with(|pane, window, cx| pane.set_draft_text(&edited, window, cx));
    h.with(|pane, window, cx| pane.set_json_mode(JsonTextMode::Decoded, window, cx));
    let draft = h.draft();
    assert!(draft.contains("\"b\"") && draft.contains(DECODED_CAFE) && !draft.contains(&escaped), "{draft}");
    assert!(h.read(|pane, _| pane.value_changed()));
    // The converted draft still saves with the escape.
    h.with(|pane, window, cx| pane.save(window, cx));
    assert_eq!(h.writes("set_string"), vec![format!(r#"{{"b":"{escaped}"}}"#)]);
    // The mode is remembered.
    let stored = h.cx.update(|_, cx| cx.global::<SettingsStore>().raw("dbx-redis-json-unicode-mode").cloned());
    assert_eq!(stored, Some(json!("decoded")));
}

#[gpui_kit::test]
fn mode_switch_recomputes_baselines(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with(r#"{"a":"é"}"#), json_view_prefs());
    let (raw, decoded) = h.read(|pane, _| (pane.json_raw_baseline().to_owned(), pane.json_draft_baseline().to_owned()));
    assert!(raw.contains(r"é") && decoded.contains('é'));
    h.with(|pane, window, cx| pane.set_json_mode(JsonTextMode::Raw, window, cx));
    let (raw_after, draft_after) =
        h.read(|pane, _| (pane.json_raw_baseline().to_owned(), pane.json_draft_baseline().to_owned()));
    assert_eq!(raw_after, raw, "the raw baseline never changes");
    assert_eq!(draft_after, raw, "the display baseline is the raw text in Raw mode");
}

#[gpui_kit::test]
fn save_consumed_when_nothing_changed(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello"), Opts::default());
    h.with(|pane, window, cx| pane.save(window, cx));
    assert!(h.fake.calls_of("set_string").is_empty(), "nothing changed: nothing written");
    // Mod+S in the focused editor: the shortcut is consumed (it does not reach the workspace) and writes nothing.
    let pane = h.string_pane();
    h.cx.update(|window, cx| {
        let focus = pane.read(cx).editor().read(cx).input().focus_handle(cx);
        window.focus(&focus, cx);
    });
    h.cx.simulate_keystrokes("cmd-s");
    h.settle();
    assert!(h.fake.calls_of("set_string").is_empty());
}

#[gpui_kit::test]
fn discard_restores_original_text(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello"), Opts::default());
    h.with(|pane, window, cx| pane.set_draft_text("changed", window, cx));
    assert!(h.read(|pane, _| pane.value_changed()));
    h.with(|pane, window, cx| pane.discard(window, cx));
    assert_eq!(h.draft(), "hello");
    assert!(!h.read(|pane, _| pane.value_changed()));
    // The JSON view discards to the pretty baseline.
    let mut h = harness(cx, value_with(r#"{"a":1}"#), json_view_prefs());
    h.with(|pane, window, cx| pane.set_draft_text("{}", window, cx));
    h.with(|pane, window, cx| pane.discard(window, cx));
    assert_eq!(h.draft(), "{\n  \"a\": 1\n}");
}

#[gpui_kit::test]
fn refresh_blocked_while_string_draft_is_dirty(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello"), Opts::default());
    assert!(h.viewer.read_with(&h.cx, |viewer, cx| viewer.can_refresh(cx)));
    h.with(|pane, window, cx| pane.set_draft_text("changed", window, cx));
    assert!(!h.viewer.read_with(&h.cx, |viewer, cx| viewer.can_refresh(cx)));
    h.with(|pane, window, cx| pane.discard(window, cx));
    assert!(h.viewer.read_with(&h.cx, |viewer, cx| viewer.can_refresh(cx)));
}

#[gpui_kit::test]
fn crlf_value_is_not_dirty_when_untouched(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("a\r\nb\r\n"), Opts::default());
    assert!(!h.read(|pane, _| pane.value_changed()), "an untouched CRLF value is clean");
    assert!(!h.read(|pane, _| pane.has_retained_draft()));
}

// ------------------------------------------------------------------------------------- codec surfaces

#[gpui_kit::test]
fn codec_buttons_order_and_disabled_cut_ones(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello"), Opts::default());
    let ids =
        ["none", "gzip", "zlib", "deflate", "base64", "msgpack", "pickle", "phpserialize", "javaserialize", "protobuf"];
    let mut last_x = f32::MIN;
    for id in ids {
        let selector: &'static str = Box::leak(format!("redis-codec-{id}").into_boxed_str());
        let bounds = h.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        let x = f32::from(bounds.origin.x);
        assert!(x > last_x, "{id} comes after the one before it");
        last_x = x;
    }
    // A cut codec takes no click and does not change the codec.
    let pickle = h.cx.debug_bounds("redis-codec-pickle").unwrap();
    h.cx.simulate_click(pickle.center(), Modifiers::none());
    h.settle();
    assert_eq!(h.read(|pane, _| pane.codec()), Codec::None);
    h.with(|pane, window, cx| pane.set_codec(Codec::Pickle, window, cx));
    assert_eq!(h.read(|pane, _| pane.codec()), Codec::None);
    // An enabled one does.
    let msgpack = h.cx.debug_bounds("redis-codec-msgpack").unwrap();
    h.cx.simulate_click(msgpack.center(), Modifiers::none());
    h.settle();
    assert_eq!(h.read(|pane, _| pane.codec()), Codec::Msgpack);
}

#[gpui_kit::test]
fn gzip_badge_shows_for_gzip_bytes_with_codec_none(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(binary_value(&gzip(b"hello")));
    let mut h = harness(cx, fake, Opts::default());
    assert!(h.drawn("redis-gzip-badge"));
    h.with(|pane, window, cx| pane.set_codec(Codec::Gzip, window, cx));
    assert!(!h.drawn("redis-gzip-badge"), "the badge is for codec none only");

    let mut h = harness(cx, value_with("plain"), Opts::default());
    assert!(!h.drawn("redis-gzip-badge"));
}

#[gpui_kit::test]
fn decompress_runs_off_thread_and_late_result_is_dropped(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(binary_value(&gzip(br#"{"k":"v"}"#)));
    let mut h = harness(cx, fake, Opts::default());
    // A binary value opens in Hex, which the codec does not replace: pick a text view first.
    h.with(|pane, window, cx| pane.set_view(ValueView::Utf8, window, cx));
    // The run is on the background executor: right after the click the state is Loading.
    let state = h.apply(|pane, window, cx| {
        pane.set_codec(Codec::Gzip, window, cx);
        (pane.decode_state().clone(), pane.is_loading_decode())
    });
    assert_eq!(state, (DecodeState::Loading, true), "the spinner row shows while the run is on its way");
    h.settle();
    assert!(matches!(h.read(|pane, _| pane.decode_state().clone()), DecodeState::Success { .. }));

    // A run that is replaced before it answers writes nothing: only the generation check can pass this. The codec
    // goes back to None in the same turn, so a leaked gzip answer would show up as a state or an output.
    h.apply(|pane, window, cx| {
        pane.set_codec(Codec::Gzip, window, cx);
        pane.set_codec(Codec::None, window, cx);
    });
    h.settle();
    assert_eq!(h.read(|pane, _| pane.codec()), Codec::None);
    assert_eq!(h.read(|pane, _| pane.decode_state().clone()), DecodeState::Idle, "the stale gzip answer is dropped");
    assert!(h.read(|pane, _| pane.output().is_none()), "no output of a replaced run");
    assert!(h.read(|pane, _| pane.shown_text().is_some() || pane.is_editing()));

    // And a later run still wins over an earlier one that answers after it started.
    h.apply(|pane, window, cx| {
        pane.set_codec(Codec::Gzip, window, cx);
        pane.set_codec(Codec::Zlib, window, cx);
    });
    h.settle();
    assert_eq!(h.read(|pane, _| pane.codec()), Codec::Zlib);
    assert_eq!(h.read(|pane, _| pane.decode_state().clone()), DecodeState::Error(DecompressFail::Corrupt));
}

#[gpui_kit::test]
fn decoded_view_text_is_built_in_the_background(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(binary_value(&gzip(br#"{"k":"v","n":[1,2]}"#)));
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_view(ValueView::Utf8, window, cx));
    h.with(|pane, window, cx| pane.set_codec(Codec::Gzip, window, cx));
    // A view switch asks the background for its text: right after the click the surface is loading.
    let during = h.apply(|pane, window, cx| {
        pane.set_view(ValueView::Yaml, window, cx);
        (pane.is_loading_decode(), pane.shown_text().is_some())
    });
    assert_eq!(during, (true, false), "YAML of a decompressed document is not built on the UI thread");
    h.settle();
    let yaml = h.read(|pane, _| pane.shown_text().map(str::to_owned)).expect("the YAML text landed");
    assert!(yaml.contains("k:") && yaml.contains("n:"), "{yaml}");
    // A wrap toggle reuses the text: it is not loading again.
    let after = h.apply(|pane, window, cx| {
        pane.set_word_wrap(false, window, cx);
        (pane.is_loading_decode(), pane.shown_text().is_some())
    });
    assert_eq!(after, (false, true));
}

#[gpui_kit::test]
fn a_poll_with_the_same_value_keeps_the_decoded_output(cx: &mut TestAppContext) {
    use dbx_gpui::redis::value::viewer::LoadOptions;
    let fake = value_with(&b64("hello decoded"));
    fake.push_value(string_value("k", &b64("hello decoded"), -1));
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_codec(Codec::Base64, window, cx));
    assert!(h.read(|pane, _| pane.output().is_some()));
    h.viewer_with(|viewer, window, cx| viewer.reload(LoadOptions::default(), window, cx));
    assert_eq!(h.fake.count("get_value"), 2, "the reload ran");
    assert!(h.read(|pane, _| pane.output().is_some()), "the same bytes keep the codec output");
    assert!(!h.read(|pane, _| pane.is_loading_decode()), "no loading row after a poll of the same value");
    assert_eq!(h.read(|pane, _| pane.shown_text().map(str::to_owned)).as_deref(), Some("hello decoded"));
    // Copy value still copies the decoded text (the viewer cleared it with the load, the pane put it back).
    h.viewer_with(|viewer, _, cx| viewer.copy_value(cx));
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("hello decoded"));
}

#[gpui_kit::test]
fn a_poll_with_the_same_document_keeps_the_json_editor(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", r#"{"a":1}"#, -1));
    let mut h = harness(cx, fake, Opts::default());
    let pane = h.json_pane();
    let same = h.cx.update(|window, cx| {
        let value = std::sync::Arc::new(json_value("k", r#"{"a":1}"#, -1));
        pane.update(cx, |pane, cx| {
            pane.apply_value(&value, window, cx);
            pane.is_loading()
        })
    });
    assert!(!same, "the same document is not rebuilt, so the editor is not hidden on every tick");
}

#[gpui_kit::test]
fn decompress_failure_keeps_raw_text_visible(cx: &mut TestAppContext) {
    let fake = value_with("not compressed at all");
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_codec(Codec::Gzip, window, cx));
    assert_eq!(h.read(|pane, _| pane.failed_reason()), Some(DecompressFail::Corrupt));
    assert_eq!(h.read(|pane, _| pane.shown_text().map(str::to_owned)).as_deref(), Some("not compressed at all"));
    assert!(h.drawn("redis-decompress-failed"));
}

#[gpui_kit::test]
fn retry_as_deflate_only_after_corrupt(cx: &mut TestAppContext) {
    // Raw DEFLATE is never auto-detected: gzip fails as corrupt, and the button retries it as DEFLATE.
    let mut raw = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    raw.write_all(b"raw deflate text").unwrap();
    let raw = raw.finish().unwrap();
    let fake = FakeValueBackend::new();
    fake.push_value(binary_value(&raw));
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_view(ValueView::Utf8, window, cx));
    h.with(|pane, window, cx| pane.set_codec(Codec::Gzip, window, cx));
    let reason = h.read(|pane, _| pane.failed_reason());
    assert!(h.drawn("redis-retry-deflate"), "the button shows for a corrupt stream: {reason:?}");
    let retry = h.cx.debug_bounds("redis-retry-deflate").unwrap();
    h.cx.simulate_click(retry.center(), Modifiers::none());
    h.settle();
    assert!(
        matches!(h.read(|pane, _| pane.decode_state().clone()), DecodeState::Success { ref text, .. } if &**text == "raw deflate text")
    );
    assert!(!h.drawn("redis-retry-deflate"));

    // A limit failure has no button. 51 MiB of zeros is one byte over the 50 MiB cap and under 100 KiB gzipped.
    let fake = FakeValueBackend::new();
    fake.push_value(binary_value(&gzip(&vec![0u8; 50 * 1024 * 1024 + 1])));
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_view(ValueView::Utf8, window, cx));
    h.with(|pane, window, cx| pane.set_codec(Codec::Gzip, window, cx));
    h.settle();
    assert_eq!(h.read(|pane, _| pane.failed_reason()), Some(DecompressFail::Limit));
    assert!(!h.drawn("redis-retry-deflate"), "no button for the limit");
    assert!(h.drawn("redis-decompress-failed"));
}

#[gpui_kit::test]
fn base64_codec_shows_json_view_when_decoded_is_json(cx: &mut TestAppContext) {
    let fake = value_with(&b64(r#"{"a":12345678901234567890123}"#));
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_codec(Codec::Base64, window, cx));
    // The JSON-derived buttons are enabled by the decoded text, not by the raw base64 text.
    let enabled = h.read(|pane, cx| {
        pane.switcher()
            .read(cx)
            .buttons()
            .into_iter()
            .filter(|(_, enabled, _)| *enabled)
            .map(|(v, _, _)| v)
            .collect::<Vec<_>>()
    });
    assert!(enabled.contains(&ValueView::Json) && enabled.contains(&ValueView::Yaml), "{enabled:?}");
    h.with(|pane, window, cx| pane.set_view(ValueView::Json, window, cx));
    assert!(h.read(|pane, _| pane.shows_json_text()), "decoded JSON shows in a read-only JSON editor (R4)");
    let text = h.read(|pane, _| pane.shown_text().map(str::to_owned)).unwrap();
    assert!(text.contains("\"a\": 12345678901234567890123"), "{text}");
    // YAML keeps a large integer exact (the lossless reading).
    h.with(|pane, window, cx| pane.set_view(ValueView::Yaml, window, cx));
    let yaml = h.read(|pane, _| pane.shown_text().map(str::to_owned)).unwrap();
    assert!(yaml.contains("12345678901234567890123"), "{yaml}");
    assert!(!h.read(|pane, _| pane.shows_json_text()));
}

#[gpui_kit::test]
fn msgpack_codec_mismatch_panel_for_plain_text(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("plain text, no msgpack"), Opts::default());
    h.with(|pane, window, cx| pane.set_codec(Codec::Msgpack, window, cx));
    assert!(h.read(|pane, _| pane.shows_mismatch()));
    assert_eq!(h.read(|pane, _| pane.shown_text().map(str::to_owned)).as_deref(), Some("plain text, no msgpack"));
    assert!(h.drawn("redis-codec-mismatch"));
    // Base64 of non-base64 text is a mismatch too.
    let mut h = harness(cx, value_with("not base64 !!"), Opts::default());
    h.with(|pane, window, cx| pane.set_codec(Codec::Base64, window, cx));
    assert!(h.read(|pane, _| pane.shows_mismatch()));
}

#[gpui_kit::test]
fn yaml_view_available_for_decoded_msgpack(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(binary_value(&[0x81, 0xa1, b'a', 0x01]));
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_codec(Codec::Msgpack, window, cx));
    assert!(matches!(h.read(|pane, _| pane.output().map(|o| matches!(o, CodecOutput::Structured { .. }))), Some(true)));
    let yaml_enabled = h.read(|pane, cx| {
        pane.switcher().read(cx).buttons().into_iter().any(|(v, enabled, _)| v == ValueView::Yaml && enabled)
    });
    assert!(yaml_enabled);
    h.with(|pane, window, cx| pane.set_view(ValueView::Yaml, window, cx));
    assert_eq!(h.read(|pane, _| pane.shown_text().map(str::to_owned)).as_deref(), Some("a: 1\n"));
    // Hex falls through to the raw bytes.
    h.with(|pane, window, cx| pane.set_view(ValueView::Hex, window, cx));
    assert!(h.read(|pane, _| pane.shows_hex()));
}

#[gpui_kit::test]
fn copy_value_uses_decoded_text_when_codec_active(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with(&b64("hello decoded")), Opts::default());
    h.viewer_with(|viewer, _, cx| viewer.copy_value(cx));
    let plain = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(plain.as_deref(), Some(b64("hello decoded").as_str()), "no codec: the raw value");
    h.with(|pane, window, cx| pane.set_codec(Codec::Base64, window, cx));
    h.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(String::new())));
    h.viewer_with(|viewer, _, cx| viewer.copy_value(cx));
    let decoded = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(decoded.as_deref(), Some("hello decoded"));
}

// ----------------------------------------------------------------------------------------- find bar

fn open_find(h: &mut Harness) {
    h.with(|pane, window, cx| {
        pane.session_mut().surface_active = true;
        assert!(pane.open_find(window, cx));
    });
}

fn type_query(h: &mut Harness, query: &'static str) {
    let bar = h.read(|pane, _| pane.session().bar().cloned()).expect("the bar is open");
    h.cx.update(|window, cx| bar.update(cx, |bar, cx| bar.set_query(query, window, cx)));
    h.settle();
}

fn bar_event(h: &mut Harness, event: FindBarEvent) {
    let bar = h.read(|pane, _| pane.session().bar().cloned()).expect("the bar is open");
    h.cx.update(|_, cx| bar.update(cx, |_, cx| cx.emit(event)));
    h.settle();
}

fn status_of(h: &mut Harness) -> String {
    let bar = h.read(|pane, _| pane.session().bar().cloned()).expect("the bar is open");
    bar.read_with(&h.cx, |bar: &FindBar, _| bar.status_text().to_owned())
}

fn selection(h: &mut Harness) -> std::ops::Range<usize> {
    h.read(|pane, cx| pane.editor().read(cx).selected_range(cx))
}

#[gpui_kit::test]
fn find_opens_only_on_active_surface(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("find me"), Opts::default());
    // No pointer-down inside the viewer yet: the viewer declines (the key search takes Mod+F).
    let taken = h.viewer_with(|viewer, window, cx| viewer.focus_find(window, cx));
    assert!(!taken);
    assert!(!h.drawn("redis-find-bar"));
    // A click on the value surface activates it.
    let editor = h.cx.debug_bounds("redis-string-editor").expect("the surface is drawn");
    h.cx.simulate_click(editor.center(), Modifiers::none());
    h.settle();
    let taken = h.viewer_with(|viewer, window, cx| viewer.focus_find(window, cx));
    assert!(taken);
    assert!(h.drawn("redis-find-bar"));
    assert!(h.read(|pane, _| pane.find_is_open()));
    // The bar takes focus; the auto-refresh pause rule sees it open.
    let inputs = h.viewer.read_with(&h.cx, |viewer, cx| viewer.pause_inputs(cx));
    assert!(inputs.find_open, "the find bar pauses the auto-refresh poll");
    // Close clears it all.
    bar_event(&mut h, FindBarEvent::Close);
    assert!(!h.drawn("redis-find-bar"));
    assert!(!h.viewer.read_with(&h.cx, |viewer, cx| viewer.pause_inputs(cx)).find_open);
}

#[gpui_kit::test]
fn find_status_and_wraparound(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("one two one two one"), Opts::default());
    open_find(&mut h);
    assert_eq!(status_of(&mut h), "0/0");
    type_query(&mut h, "one");
    assert_eq!(status_of(&mut h), "1/3");
    bar_event(&mut h, FindBarEvent::Next);
    assert_eq!(status_of(&mut h), "2/3");
    bar_event(&mut h, FindBarEvent::Next);
    bar_event(&mut h, FindBarEvent::Next);
    assert_eq!(status_of(&mut h), "1/3", "next wraps");
    bar_event(&mut h, FindBarEvent::Prev);
    assert_eq!(status_of(&mut h), "3/3", "prev wraps");
    type_query(&mut h, "zzz");
    assert_eq!(status_of(&mut h), "0/0");
}

#[gpui_kit::test]
fn find_enter_activates_before_moving(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("ab ab ab"), Opts::default());
    open_find(&mut h);
    type_query(&mut h, "ab");
    assert!(selection(&mut h).is_empty(), "typing selects nothing in the plain editor (RVV:2612)");
    // The first Enter after typing activates the current match without moving.
    bar_event(&mut h, FindBarEvent::Activate(1));
    assert_eq!(selection(&mut h), 0..2);
    assert_eq!(status_of(&mut h), "1/3");
    assert_eq!(selection(&mut h), 0..2);
    bar_event(&mut h, FindBarEvent::Activate(1));
    assert_eq!(status_of(&mut h), "2/3");
    assert_eq!(selection(&mut h), 3..5);
    bar_event(&mut h, FindBarEvent::Activate(-1));
    assert_eq!(status_of(&mut h), "1/3", "Shift+Enter goes back");
    // A new query starts over.
    type_query(&mut h, "b");
    bar_event(&mut h, FindBarEvent::Activate(1));
    assert_eq!(status_of(&mut h), "1/3");
}

#[gpui_kit::test]
fn find_selects_range_without_stealing_focus(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello world"), Opts::default());
    open_find(&mut h);
    type_query(&mut h, "world");
    bar_event(&mut h, FindBarEvent::Activate(1));
    assert_eq!(selection(&mut h), 6..11);
    let (editor_focused, bar_focused) = {
        let pane = h.string_pane();
        let bar = pane.read_with(&h.cx, |pane, _| pane.session().bar().cloned()).unwrap();
        h.cx.update(|window, cx| {
            let editor = pane.read(cx).editor().read(cx).input().focus_handle(cx);
            (editor.is_focused(window), bar.read(cx).is_focused(window, cx))
        })
    };
    assert!(!editor_focused, "the caret stays in the find input");
    assert!(bar_focused);
}

#[gpui_kit::test]
fn find_match_limit_shows_plus(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with(&"a ".repeat(1500)), Opts::default());
    open_find(&mut h);
    type_query(&mut h, "a");
    assert_eq!(status_of(&mut h), "1/1000+");
}

#[gpui_kit::test]
fn find_in_a_read_only_view_and_hex(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello hello"), Opts::default());
    h.with(|pane, window, cx| pane.set_view(ValueView::Base64, window, cx));
    open_find(&mut h);
    let base64 = b64("hello hello");
    type_query(&mut h, "a");
    let expected = base64.to_lowercase().matches('a').count();
    assert_eq!(status_of(&mut h), format!("1/{expected}"), "the search text is the visible text");
    // The hex table has no editor to select in: the status counts, nothing is selected.
    h.with(|pane, window, cx| pane.set_view(ValueView::Hex, window, cx));
    assert!(h.read(|pane, _| pane.shows_hex()));
    type_query(&mut h, "68");
    assert!(status_of(&mut h).starts_with("1/"), "{}", status_of(&mut h));
}

// ------------------------------------------------------------------------------------------ ReJSON

#[gpui_kit::test]
fn redis_json_kind_has_editor_and_raw_decoded_chip(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", r#"{"a":"café"}"#, -1));
    let mut h = harness(cx, fake, Opts::default());
    assert!(!h.read_json(|pane, _| pane.is_loading()), "the baselines landed");
    assert_eq!(h.read_json(|pane, cx| pane.text(cx)), "{\n  \"a\": \"café\"\n}");
    for selector in [
        "redis-json-pane",
        "redis-json-editor",
        "redis-json-mode",
        "redis-json-mode-raw",
        "redis-json-mode-decoded",
        "redis-json-wrap",
    ] {
        let bounds = h.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.), "{selector} has a size");
    }
    assert!(!h.drawn("redis-json-footer"), "no footer while the draft is clean");
    // Raw converts the text.
    h.with_json(|pane, window, cx| pane.set_json_mode(JsonTextMode::Raw, window, cx));
    assert!(h.read_json(|pane, cx| pane.text(cx)).contains(r"café"));
    assert!(!h.read_json(|pane, _| pane.value_changed()));
}

#[gpui_kit::test]
fn redis_json_is_built_in_the_background_and_shows_loading(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", r#"{"a":1}"#, -1));
    let mut h = harness(cx, fake, Opts::default());
    // A later load: the baselines are rebuilt off the UI thread; until they land the pane is loading and has no draft.
    let pane = h.json_pane();
    let state = h.cx.update(|window, cx| {
        let value = std::sync::Arc::new(json_value("k", r#"{"b":2}"#, -1));
        pane.update(cx, |pane, cx| {
            pane.apply_value(&value, window, cx);
            (pane.is_loading(), pane.value_changed())
        })
    });
    assert_eq!(state, (true, false));
    h.settle();
    assert!(!h.read_json(|pane, _| pane.is_loading()));
    assert_eq!(h.read_json(|pane, cx| pane.text(cx)), "{\n  \"b\": 2\n}");
}

#[gpui_kit::test]
fn redis_json_save_uses_json_set(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", r#"{"a":1,"a":2,"id":12345678901234567890123}"#, -1));
    fake.push_value(json_value("k", r#"{"a":1,"a":2,"id":1}"#, -1));
    let mut h = harness(cx, fake, Opts::default());
    let edited = h.read_json(|pane, cx| pane.text(cx)).replace("12345678901234567890123", "1");
    h.with_json(|pane, window, cx| pane.set_draft_text(&edited, window, cx));
    assert!(h.drawn("redis-json-footer"), "the footer shows once the draft changed");
    h.with_json(|pane, window, cx| pane.save(window, cx));
    assert_eq!(h.writes("json_set"), vec![r#"{"a":1,"a":2,"id":1}"#.to_string()], "compact, duplicates kept");
    assert!(h.fake.calls_of("set_string").is_empty());
    assert_eq!(h.fake.count("get_value"), 2);
    assert!(!h.read_json(|pane, _| pane.value_changed()));
}

#[gpui_kit::test]
fn redis_json_invalid_draft_toasts_and_does_not_write(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", r#"{"a":1}"#, -1));
    let mut h = harness(cx, fake, Opts::default());
    h.with_json(|pane, window, cx| pane.set_draft_text("{ nope", window, cx));
    h.with_json(|pane, window, cx| pane.save(window, cx));
    assert!(h.fake.calls_of("json_set").is_empty());
    assert!(h.toasts().iter().any(|(_, ms)| *ms == 3000));
    // Discard goes back to the baseline.
    h.with_json(|pane, window, cx| pane.discard(window, cx));
    assert!(!h.read_json(|pane, _| pane.value_changed()));
    assert_eq!(h.read_json(|pane, cx| pane.text(cx)), "{\n  \"a\": 1\n}");
}

#[gpui_kit::test]
fn redis_json_draft_blocks_refresh_and_find_opens(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", r#"{"needle":1}"#, -1));
    let mut h = harness(cx, fake, Opts::default());
    assert!(h.viewer.read_with(&h.cx, |viewer, cx| viewer.can_refresh(cx)));
    h.with_json(|pane, window, cx| pane.set_draft_text("{}", window, cx));
    assert!(!h.viewer.read_with(&h.cx, |viewer, cx| viewer.can_refresh(cx)));
    // Find over the ReJSON draft.
    h.with_json(|pane, window, cx| pane.set_draft_text("{\"needle\": 1, \"other\": \"needle\"}", window, cx));
    h.with_json(|pane, window, cx| {
        pane.session_mut().surface_active = true;
        assert!(pane.open_find(window, cx));
    });
    let bar = h.read_json(|pane, _| pane.session().bar().cloned()).unwrap();
    h.cx.update(|window, cx| bar.update(cx, |bar, cx| bar.set_query("needle", window, cx)));
    h.settle();
    assert_eq!(bar.read_with(&h.cx, |bar: &FindBar, _| bar.status_text().to_owned()), "1/2");
    assert!(h.viewer.read_with(&h.cx, |viewer, cx| viewer.pause_inputs(cx)).find_open);
}

// ---------------------------------------------------------------------------------- Build 4 view tests

#[gpui_kit::test]
fn string_pane_has_a_non_zero_size(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello"), Opts::default());
    let viewer = h.cx.debug_bounds("redis-value-viewer").unwrap();
    for selector in
        ["redis-string-pane", "redis-codec-row", "value-switcher", "redis-string-editor", "redis-string-footer"]
    {
        let bounds = h.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        assert!(bounds.size.width > px(100.), "{selector} is wide: {bounds:?}");
        assert!(bounds.size.height > px(10.), "{selector} is tall: {bounds:?}");
    }
    let editor = h.cx.debug_bounds("redis-string-editor").unwrap();
    assert!(editor.size.height > px(200.), "the editor takes the room left: {editor:?}");
    let pane = h.cx.debug_bounds("redis-string-pane").unwrap();
    assert!(pane.size.height < viewer.size.height && pane.size.height > px(300.));
    // Hex and the codec states are sized too.
    h.with(|pane, window, cx| pane.set_view(ValueView::Hex, window, cx));
    let hex = h.cx.debug_bounds("redis-string-hex").expect("the hex surface is drawn");
    assert!(hex.size.height > px(100.), "{hex:?}");
    assert!(h.cx.debug_bounds("hex-viewer").is_some_and(|b| b.size.height > px(50.)));
    h.with(|pane, window, cx| pane.set_view(ValueView::Utf8, window, cx));
    h.with(|pane, window, cx| pane.set_codec(Codec::Msgpack, window, cx));
    let panel = h.cx.debug_bounds("redis-codec-mismatch").expect("the mismatch panel is drawn");
    assert!(panel.size.height > px(10.));
    let editor = h.cx.debug_bounds("redis-string-editor").unwrap();
    assert!(editor.size.height > px(200.), "{editor:?}");
}

#[gpui_kit::test]
fn json_pane_has_a_non_zero_size(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", r#"{"a":1}"#, -1));
    let mut h = harness(cx, fake, Opts::default());
    let editor = h.cx.debug_bounds("redis-json-editor").expect("the editor is drawn");
    assert!(editor.size.width > px(500.) && editor.size.height > px(200.), "{editor:?}");
    let surface = h.cx.debug_bounds("json-editor-surface").expect("the JsonEditor is mounted");
    assert!(surface.size.height > px(100.), "{surface:?}");
}

#[gpui_kit::test]
fn find_keys_escape_closes_and_enter_steps(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("ab ab ab"), Opts::default());
    h.cx.update(|window, _| window.activate_window());
    open_find(&mut h);
    h.cx.simulate_input("ab");
    h.settle();
    assert_eq!(status_of(&mut h), "1/3", "typing in the bar searches");
    h.cx.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(status_of(&mut h), "1/3", "the first Enter activates without moving");
    h.cx.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(status_of(&mut h), "2/3");
    h.cx.simulate_keystrokes("shift-enter");
    h.settle();
    assert_eq!(status_of(&mut h), "1/3");
    h.cx.simulate_keystrokes("escape");
    h.settle();
    assert!(!h.drawn("redis-find-bar"), "Escape closes the bar");
}

#[gpui_kit::test]
fn clicking_the_find_bar_keeps_the_surface_active(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("find me"), Opts::default());
    let editor = h.cx.debug_bounds("redis-string-editor").expect("the surface is drawn");
    h.cx.simulate_click(editor.center(), Modifiers::none());
    h.settle();
    assert!(h.viewer_with(|viewer, window, cx| viewer.focus_find(window, cx)));
    // A click on the bar (its Close button) is outside the pane but inside the viewer: the surface stays active.
    let close = h.cx.debug_bounds("redis-find-close").expect("the close button is drawn");
    h.cx.simulate_click(close.center(), Modifiers::none());
    h.settle();
    assert!(!h.drawn("redis-find-bar"), "the click closed the bar");
    assert!(h.viewer_with(|viewer, window, cx| viewer.focus_find(window, cx)), "Mod+F still reaches the viewer");
    assert!(h.drawn("redis-find-bar"));
}

// ------------------------------------------------------------------------------------- P5.3 fix round A

#[gpui_kit::test]
fn refresh_click_with_draft_does_nothing(cx: &mut TestAppContext) {
    let fake = value_with("hello");
    fake.push_value(string_value("k", "hello", -1));
    let mut h = harness(cx, fake, Opts::default());
    h.with(|pane, window, cx| pane.set_draft_text("world", window, cx));
    let refresh = h.cx.debug_bounds("redis-value-refresh").expect("the refresh button is drawn");
    h.cx.simulate_click(refresh.center(), Modifiers::none());
    h.settle();
    assert_eq!(h.fake.count("get_value"), 1, "the greyed-out button takes no click (Vue disables it, RVV:2744)");
    assert_eq!(h.draft(), "world");
    assert!(h.read(|pane, _| pane.has_retained_draft()));
    // Without the draft the same click reloads.
    h.with(|pane, window, cx| pane.discard(window, cx));
    h.cx.simulate_click(refresh.center(), Modifiers::none());
    h.settle();
    assert_eq!(h.fake.count("get_value"), 2);
}

#[gpui_kit::test]
fn typing_with_find_open_keeps_the_caret(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello world"), Opts::default());
    open_find(&mut h);
    type_query(&mut h, "o");
    assert_eq!(status_of(&mut h), "1/2");
    assert!(selection(&mut h).is_empty(), "the plain editor's first match is not selected");
    let editor = h.string_pane().read_with(&h.cx, |pane, _| pane.editor().clone());
    h.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.select_range(11..11, true, window, cx)));
    h.settle();
    h.cx.simulate_input("!x");
    h.settle();
    assert_eq!(h.draft(), "hello world!x", "the next keystroke must not overwrite a match");
    assert!(selection(&mut h).is_empty());
    assert_eq!(status_of(&mut h), "1/2", "the matches follow the new text");
}

#[gpui_kit::test]
fn typing_a_query_still_selects_in_a_read_only_surface(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("hello"), Opts::default());
    h.with(|pane, window, cx| pane.set_view(ValueView::Base64, window, cx));
    open_find(&mut h);
    type_query(&mut h, "g");
    assert_eq!(selection(&mut h).len(), 1, "the read-only text selects its first match as before");
}

#[gpui_kit::test]
fn json_mode_switch_keeps_the_draft_guard(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", r#"{"a":1}"#, -1));
    let mut h = harness(cx, fake, Opts::default());
    let edited = h.read_json(|pane, cx| pane.text(cx)).replace('1', "2");
    h.with_json(|pane, window, cx| pane.set_draft_text(&edited, window, cx));
    assert!(h.read_json(|pane, _| pane.value_changed()));
    let (pane, viewer) = (h.json_pane(), h.viewer.clone());
    // One update, no executor turn: the conversion is still running.
    let (guarded, refreshable) = h.cx.update(|window, cx| {
        pane.update(cx, |pane, cx| pane.set_json_mode(JsonTextMode::Raw, window, cx));
        // A poll that lands in that window must not replace the draft either.
        let late = std::sync::Arc::new(json_value("k", r#"{"a":9}"#, -1));
        pane.update(cx, |pane, cx| pane.apply_value(&late, window, cx));
        let viewer = viewer.read(cx);
        (viewer.has_unsaved_draft(cx), viewer.can_refresh(cx))
    });
    assert!(guarded, "the draft is still a draft while the switch converts it");
    assert!(!refreshable, "Refresh stays disabled meanwhile");
    h.settle();
    assert!(h.read_json(|pane, _| pane.value_changed()), "the converted draft is still dirty");
    assert_eq!(h.read_json(|pane, cx| pane.text(cx)), edited, "the edit survived the switch and the late load");
    assert!(!h.read_json(|pane, _| pane.is_loading()));
}

#[gpui_kit::test]
fn json_mode_switches_chain_while_a_draft_converts(cx: &mut TestAppContext) {
    let escaped = escaped_cafe();
    let fake = FakeValueBackend::new();
    fake.push_value(json_value("k", &format!(r#"{{"a":"{escaped}","b":1}}"#), -1));
    let mut h = harness(cx, fake, Opts::default());
    let edited = h.read_json(|pane, cx| pane.text(cx)).replace("\"b\": 1", "\"b\": 2");
    h.with_json(|pane, window, cx| pane.set_draft_text(&edited, window, cx));
    let pane = h.json_pane();
    h.cx.update(|window, cx| {
        pane.update(cx, |pane, cx| {
            pane.set_json_mode(JsonTextMode::Raw, window, cx);
            pane.set_json_mode(JsonTextMode::Decoded, window, cx);
        })
    });
    h.settle();
    assert_eq!(h.read_json(|pane, _| pane.json_mode()), JsonTextMode::Decoded);
    assert_eq!(h.read_json(|pane, cx| pane.text(cx)), edited, "Raw then Decoded lands back on the edited text");
    assert!(h.read_json(|pane, _| pane.value_changed()));
}

#[gpui_kit::test]
fn an_applied_load_closes_the_find_bar(cx: &mut TestAppContext) {
    let fake = value_with("hello");
    fake.push_value(string_value("k", "hellp", -1));
    let mut h = harness(cx, fake, Opts::default());
    open_find(&mut h);
    type_query(&mut h, "l");
    assert!(h.read(|pane, _| pane.find_is_open()));
    assert!(h.viewer.read_with(&h.cx, |viewer, cx| viewer.pause_inputs(cx)).find_open);
    h.with(|pane, window, cx| pane.set_draft_text("hellp", window, cx));
    h.with(|pane, window, cx| pane.save(window, cx));
    assert!(!h.read(|pane, _| pane.find_is_open()), "an applied load closes the bar (resetValueSearch, RVV:1556)");
    assert!(!h.viewer.read_with(&h.cx, |viewer, cx| viewer.pause_inputs(cx)).find_open, "the polls run again");
    assert!(!h.drawn("redis-find-bar"));
}

#[gpui_kit::test]
fn a_header_click_activates_the_find_surface(cx: &mut TestAppContext) {
    let mut h = harness(cx, value_with("find me"), Opts::default());
    assert!(!h.viewer_with(|viewer, window, cx| viewer.focus_find(window, cx)), "nothing was clicked yet");
    let key = h.cx.debug_bounds("redis-value-key").expect("the key name is drawn");
    h.cx.simulate_click(key.center(), Modifiers::none());
    h.settle();
    assert!(
        h.viewer_with(|viewer, window, cx| viewer.focus_find(window, cx)),
        "a pointer-down in the header counts (RVV:2628-2631)"
    );
    assert!(h.drawn("redis-find-bar"));
}
