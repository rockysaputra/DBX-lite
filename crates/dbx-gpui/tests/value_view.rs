//! P5.1 Task 4: the value views and the switcher row. The detail model replays the fixture section
//! `valueView` of `tests/fixtures/widgets-parity.json` (`scripts/gpui/widgets-parity.mjs`, from
//! `redisValuePresentation.ts` and its spec); the switcher is drawn in a sized window.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::value_view::text::{
    json_source_to_xml_text, json_source_to_yaml_text, json_to_xml_text, json_to_yaml_text, sanitize_display_text,
};
use dbx_gpui::widgets::value_view::{
    parse_json_detail, preferred_view, DetailOptions, JsonTextMode, ValueDetail, ValueSwitcher, ValueSwitcherEvent,
    ValueView, VALUE_VIEW_DISPLAY_ORDER,
};
use gpui_kit::{
    div, prelude::*, px, size, Context, Entity, Modifiers, Render, Subscription, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::Value;

/// Counts the bytes the current thread allocates, so parallel tests do not disturb a measurement.
struct Counting;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
    /// Bytes allocated and not yet freed on this thread.
    static LIVE: Cell<isize> = const { Cell::new(0) };
}

fn allocated() -> usize {
    ALLOCATED.with(Cell::get)
}

fn live() -> isize {
    LIVE.with(Cell::get)
}

fn count(bytes: usize) {
    // `try_with`: the allocator also runs while a thread is being torn down.
    let _ = ALLOCATED.try_with(|total| total.set(total.get() + bytes));
    let _ = LIVE.try_with(|total| total.set(total.get() + bytes as isize));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = LIVE.try_with(|total| total.set(total.get() - layout.size() as isize));
        System.dealloc(ptr, layout);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        let _ = LIVE.try_with(|total| total.set(total.get() - layout.size() as isize));
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const FIXTURE: &str = include_str!("fixtures/widgets-parity.json");
const MIB50: usize = 50 * 1024 * 1024;

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture")
}

fn view_of(id: &str) -> ValueView {
    ValueView::parse(id).unwrap_or_else(|| panic!("unknown view {id}"))
}

fn views(value: &Value) -> Vec<ValueView> {
    value.as_array().expect("array").iter().map(|id| view_of(id.as_str().expect("id"))).collect()
}

/// A value argument: JSON text under `$json` (the fixture sorts object keys), or the value itself.
fn unwrap(arg: &Value) -> Value {
    match arg.get("$json").and_then(Value::as_str) {
        Some(text) => serde_json::from_str(text).expect("$json text"),
        None => arg.clone(),
    }
}

/// The Rust detail for a fixture input (`kind` string, blob or JSON value).
fn detail_of(kind: &str, input: &Value, allow_json_text: bool) -> ValueDetail {
    let options = DetailOptions { allow_json_text };
    match kind {
        "string" => ValueDetail::from_text(input.as_str().expect("string"), options),
        "blob" => {
            let bytes =
                base64::engine::general_purpose::STANDARD.decode(input["raw_base64"].as_str().unwrap()).unwrap();
            ValueDetail::from_blob(bytes, input["encoding"] == "binary", options)
        }
        "value" => ValueDetail::from_json_value(&unwrap(input)),
        other => panic!("kind {other}"),
    }
}

/// The fields `baseFields` records, checked against a detail.
fn check_base(detail: &ValueDetail, want: &Value, label: &str) {
    assert_eq!(detail.available_views, views(&want["availableFormats"]), "{label}: availableFormats");
    assert_eq!(detail.default_view, view_of(want["defaultFormat"].as_str().unwrap()), "{label}: defaultFormat");
    assert_eq!(detail.raw_label, want["rawLabel"].as_str().unwrap(), "{label}: rawLabel");
    assert_eq!(detail.text_for(ValueView::Utf8).as_deref(), want["utf8Text"].as_str(), "{label}: utf8Text");
    assert_eq!(detail.text_for(ValueView::Ascii).as_deref(), want["asciiText"].as_str(), "{label}: asciiText");
    assert_eq!(detail.text_for(ValueView::Binary).as_deref(), want["binaryText"].as_str(), "{label}: binaryText");
    assert_eq!(detail.text_for(ValueView::Base64).as_deref(), want["base64Text"].as_str(), "{label}: base64Text");
    assert_eq!(detail.editable, want["editable"].as_bool().unwrap(), "{label}: editable");
    assert_eq!(detail.binary, want["binary"].as_bool().unwrap(), "{label}: binary");
    assert_eq!(detail.byte_count as u64, want["byteCount"].as_u64().unwrap(), "{label}: byteCount");
    assert_eq!(detail.display_text(), want["text"].as_str().unwrap(), "{label}: text");
    assert_eq!(detail.json.is_some(), want["hasJson"].as_bool().unwrap(), "{label}: json present");
    assert_eq!(
        detail.json.as_ref().map(|json| json.formatted_text()),
        want["jsonFormattedText"].as_str(),
        "{label}: json.formattedText"
    );
}

#[test]
fn views_match_fixture() {
    let fixture = fixture();
    let value_view = &fixture["valueView"];
    let details = value_view["details"].as_array().expect("details");
    assert!(details.len() >= 60, "{} detail records", details.len());
    for case in details {
        let label = case["label"].as_str().unwrap();
        let detail =
            detail_of(case["kind"].as_str().unwrap(), &case["input"], case["allowJsonText"].as_bool().unwrap());
        check_base(&detail, &case["detail"], label);
        assert_eq!(detail.raw_text(), case["detail"]["rawText"].as_str().unwrap(), "{label}: rawText");
        for entry in case["views"].as_array().unwrap() {
            let view = view_of(entry["view"].as_str().unwrap());
            assert_eq!(detail.can_render(view), entry["canRender"].as_bool().unwrap(), "{label}: canRender {view:?}");
            let want = entry["text"].as_str().map(str::to_owned);
            // The fixture records no text for hex (the hex viewer draws it).
            assert_eq!(detail.text_for(view), want, "{label}: text_for {view:?}");
        }
    }

    // `preferredRedisValueFormat` over the same inputs.
    let preferred = value_view["preferred"].as_array().expect("preferred");
    assert!(preferred.len() >= 20);
    for case in preferred {
        let label = case["label"].as_str().unwrap();
        let input = details.iter().find(|d| d["label"] == label).expect("input");
        let detail =
            detail_of(input["kind"].as_str().unwrap(), &input["input"], case["allowJsonText"].as_bool().unwrap());
        let preference = case["preferred"].as_str().map(view_of);
        assert_eq!(
            preferred_view(&detail, preference).id(),
            case["result"].as_str().unwrap(),
            "{label}: preferred {preference:?}"
        );
    }

    // `sanitizeRedisDisplayText`.
    let sanitize = value_view["sanitize"].as_array().expect("sanitize");
    assert!(sanitize.len() >= 15);
    for case in sanitize {
        assert_eq!(sanitize_display_text(case["text"].as_str().unwrap()), case["result"].as_str().unwrap(), "{case}");
    }

    // `jsonToYamlText` / `jsonToXmlText`, in both readings.
    let tree = value_view["tree"].as_array().expect("tree");
    assert!(tree.len() >= 25);
    for case in tree {
        let text = case["json"].as_str().unwrap();
        let value: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(json_to_yaml_text(&value), case["value"]["yaml"].as_str().unwrap(), "yaml (value) of {text}");
        assert_eq!(json_to_xml_text(&value), case["value"]["xml"].as_str().unwrap(), "xml (value) of {text}");
        assert_eq!(
            json_source_to_yaml_text(text).as_deref(),
            case["source"]["yaml"].as_str(),
            "yaml (source) of {text}"
        );
        assert_eq!(json_source_to_xml_text(text).as_deref(), case["source"]["xml"].as_str(), "xml (source) of {text}");
    }

    // The calls the Vue spec makes.
    let harvest = value_view["harvest"].as_array().expect("harvest");
    assert!(
        harvest.iter().any(|c| c["fn"] == "jsonToYamlText")
            && harvest.iter().any(|c| c["fn"] == "formatRedisMemberDetail")
    );
    for case in harvest {
        let args = &case["args"];
        let test = case["test"].as_str().unwrap();
        match case["fn"].as_str().unwrap() {
            "sanitizeRedisDisplayText" => {
                assert_eq!(
                    sanitize_display_text(args[0].as_str().unwrap()),
                    case["result"].as_str().unwrap(),
                    "{test}"
                );
            }
            "jsonToYamlText" => {
                assert_eq!(json_to_yaml_text(&unwrap(&args[0])), case["result"].as_str().unwrap(), "{test}")
            }
            "jsonToXmlText" => {
                assert_eq!(json_to_xml_text(&unwrap(&args[0])), case["result"].as_str().unwrap(), "{test}")
            }
            "formatRedisMemberDetail" => {
                let value = unwrap(&args[0]);
                let allow = args[1]["allowJsonText"].as_bool().unwrap_or(false);
                let kind = if value.is_string() {
                    "string"
                } else if value.get("raw_base64").is_some() {
                    "blob"
                } else {
                    "value"
                };
                let detail = detail_of(kind, &value, allow);
                check_base(&detail, &case["result"], test);
            }
            "preferredRedisValueFormat" => {
                let allow = args[2]["allowJsonText"].as_bool().unwrap_or(false);
                let value = unwrap(&args[0]);
                let kind = if value.is_string() { "string" } else { "blob" };
                let detail = detail_of(kind, &value, allow);
                let preference = args[1].as_str().map(view_of);
                assert_eq!(preferred_view(&detail, preference).id(), case["result"].as_str().unwrap(), "{test}");
            }
            other => panic!("unexpected harvested fn {other}"),
        }
    }
}

#[test]
fn text_for_is_lazy() {
    // 50 MiB of zero bytes: valid UTF-8, so the text views would each be a 50 MiB string.
    let bytes = vec![0u8; MIB50];
    let before = allocated();
    let started = Instant::now();
    let detail = ValueDetail::from_blob(bytes, false, DetailOptions::default());
    let elapsed = started.elapsed();
    let used = allocated() - before;
    assert!(elapsed.as_millis() < 200, "construction took {elapsed:?}");
    // The bytes are copied into the Arc once; no view text and no raw-text String exists.
    assert!(used < MIB50 + 4096, "constructing allocated {used} bytes");
    assert_eq!(detail.byte_count, MIB50);
    assert_eq!(detail.text_for(ValueView::Hex), None);
    // `raw_text` of valid UTF-8 borrows the bytes.
    assert_eq!(detail.raw_text().as_ptr(), detail.bytes().as_ptr());
    // A binary blob costs the same, and only an explicit view builds text.
    let ff = vec![0xff; MIB50];
    let before = allocated();
    let binary = ValueDetail::from_blob(ff, true, DetailOptions::default());
    assert!(allocated() - before < MIB50 + 4096);
    assert_eq!(binary.default_view, ValueView::Hex);
    assert_eq!(binary.text_for(ValueView::Hex), None);
    let before = allocated();
    let base64 = binary.text_for(ValueView::Base64).expect("base64");
    assert!(allocated() - before >= base64.len(), "the text is built by the call");
    // M6: a host that already shares its buffer pays no copy.
    let shared: Arc<[u8]> = vec![0u8; MIB50].into();
    let before = allocated();
    let from_shared = ValueDetail::from_blob_shared(shared.clone(), false, DetailOptions::default());
    assert!(allocated() - before < 4096, "from_blob_shared allocated {} bytes", allocated() - before);
    assert_eq!(from_shared.bytes().as_ptr(), shared.as_ptr());
    let text: Arc<str> = Arc::from("x".repeat(MIB50));
    let before = allocated();
    let from_text = ValueDetail::from_text_arc(text.clone(), DetailOptions::default());
    assert!(allocated() - before < 4096, "from_text_arc allocated {} bytes", allocated() - before);
    assert_eq!(from_text.bytes().as_ptr(), text.as_ptr());
}

/// `[1,2,3,...]` of about `len` bytes.
fn number_array(len: usize) -> String {
    let mut text = String::with_capacity(len + 16);
    text.push('[');
    let mut n = 0u32;
    while text.len() < len {
        if n > 0 {
            text.push(',');
        }
        text.push_str(&n.to_string());
        n += 1;
    }
    text.push(']');
    text
}

#[test]
fn json_text_detail_holds_no_value_tree() {
    // A4: a JSON text keeps its bytes and nothing else until a JSON view is chosen.
    let input = number_array(10 * 1024 * 1024);
    let before = live();
    let detail = ValueDetail::from_text(&input, DetailOptions { allow_json_text: true });
    let retained = (live() - before) as usize;
    assert!(detail.can_render(ValueView::Yaml) && detail.json.is_some());
    assert!(retained < input.len() * 5 / 2, "{retained} bytes retained for {} bytes of JSON", input.len());
    // The views build on demand, from the source.
    assert!(detail.text_for(ValueView::Yaml).expect("yaml").starts_with("- 0\n- 1\n"));
}

#[test]
fn deep_json_keeps_json_views() {
    // A4: JSON nested past serde_json's recursion limit still has its four views (`JSON.parse` accepts it).
    let text = format!("{}{}", "[".repeat(300), "]".repeat(300));
    let detail = ValueDetail::from_text(&text, DetailOptions { allow_json_text: true });
    assert!(detail.json.is_some());
    for view in [ValueView::Json, ValueView::UnicodeJson, ValueView::Yaml, ValueView::Xml] {
        assert!(detail.can_render(view) && detail.text_for(view).is_some(), "{view:?}");
    }
}

#[test]
fn lone_surrogate_json_has_its_json_views() {
    // The "lone surrogate JSON" gap is closed: the source reader maps it to U+FFFD.
    let detail = ValueDetail::from_text(r#"{"s":"\ud83d"}"#, DetailOptions { allow_json_text: true });
    assert!(detail.json.is_some());
    assert_eq!(detail.text_for(ValueView::Json).unwrap(), "{\n  \"s\": \"\\ud83d\"\n}");
    assert_eq!(detail.text_for(ValueView::Yaml).unwrap(), "s: \u{fffd}\n");
}

#[test]
fn decoded_json_detail_renders_lossless_numbers() {
    // A3: a codec-decoded JSON text reads lossless, as Vue's `structuredViewText` does.
    let detail = parse_json_detail("{\"id\":87712409002717401}").expect("json");
    assert_eq!(detail.yaml_text().unwrap(), "id:\n  raw: \"87712409002717401\"\n");
    assert!(detail.xml_text().unwrap().contains("87712409002717401"));
    assert_eq!(detail.formatted_text(), "{\n  \"id\": 87712409002717401\n}");
    assert_eq!(detail.raw_text(), "{\"id\":87712409002717401}");
    assert!(parse_json_detail("  ").is_none() && parse_json_detail("{").is_none());
    // The value path (msgpack, non-string values) reads JS numbers.
    let value: Value = serde_json::from_str("{\"id\":87712409002717401}").unwrap();
    assert_eq!(json_to_yaml_text(&value), "id: 87712409002717400\n");
}

#[test]
fn text_for_base64_matches_standard_encoding() {
    for bytes in [vec![], vec![0], vec![1, 2], vec![255, 254, 253], (0..=255).collect::<Vec<u8>>()] {
        let detail = ValueDetail::from_blob(bytes.clone(), true, DetailOptions::default());
        assert_eq!(
            detail.text_for(ValueView::Base64).unwrap(),
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        );
    }
    assert_eq!(ValueDetail::from_text("Ada", DetailOptions::default()).text_for(ValueView::Base64).unwrap(), "QWRh");
    assert_eq!(
        ValueDetail::from_blob(vec![0xac, 0xed, 0x00, 0x05], true, DetailOptions::default())
            .text_for(ValueView::Base64)
            .unwrap(),
        "rO0ABQ=="
    );
}

// ---------------------------------------------------------------------------------------------
// The switcher row
// ---------------------------------------------------------------------------------------------

struct Host {
    switcher: Entity<ValueSwitcher>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.switcher.clone())
    }
}

struct Harness {
    switcher: Entity<ValueSwitcher>,
    cx: VisualTestContext,
    events: Rc<RefCell<Vec<ValueSwitcherEvent>>>,
    _subscription: Subscription,
}

fn harness(cx: &mut TestAppContext, width: f32) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |_, cx| {
        let switcher = cx.new(ValueSwitcher::new);
        *out.borrow_mut() = Some(switcher.clone());
        Host { switcher }
    });
    let switcher = slot.borrow_mut().take().expect("switcher");
    let events: Rc<RefCell<Vec<ValueSwitcherEvent>>> = Rc::default();
    let sink = events.clone();
    let subscription = cx.update(|cx| {
        cx.subscribe(&switcher, move |_, event: &ValueSwitcherEvent, _| sink.borrow_mut().push(event.clone()))
    });
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(width), px(200.)));
    Harness { switcher, cx, events, _subscription: subscription }
}

impl Harness {
    fn set_state(&mut self, detail: &ValueDetail, active: ValueView, show_json_mode: bool, mode: JsonTextMode) {
        self.switcher.update(&mut self.cx, |switcher, cx| switcher.set_state(detail, active, show_json_mode, mode, cx));
        for _ in 0..3 {
            self.cx.run_until_parked();
        }
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn buttons(&mut self) -> Vec<(ValueView, bool, bool)> {
        self.switcher.read_with(&self.cx, |switcher, _| switcher.buttons())
    }

    fn events(&self) -> Vec<ValueSwitcherEvent> {
        self.events.borrow().clone()
    }
}

fn json_detail() -> ValueDetail {
    ValueDetail::from_text(r#"{"id":1}"#, DetailOptions { allow_json_text: true })
}

fn selector(view: ValueView) -> &'static str {
    match view {
        ValueView::Utf8 => "value-view-utf8",
        ValueView::Ascii => "value-view-ascii",
        ValueView::Binary => "value-view-binary",
        ValueView::Json => "value-view-json",
        ValueView::UnicodeJson => "value-view-unicodejson",
        ValueView::Yaml => "value-view-yaml",
        ValueView::Xml => "value-view-xml",
        ValueView::Hex => "value-view-hex",
        ValueView::Base64 => "value-view-base64",
    }
}

#[gpui_kit::test]
fn switcher_lists_nine_views_in_display_order(cx: &mut TestAppContext) {
    // Non-zero view test (Build 4 lesson): the row and all nine buttons have a size, in order.
    let mut h = harness(cx, 1200.);
    h.set_state(&json_detail(), ValueView::Utf8, false, JsonTextMode::Raw);
    assert_eq!(h.buttons().iter().map(|(view, ..)| *view).collect::<Vec<_>>(), VALUE_VIEW_DISPLAY_ORDER);
    let row = h.cx.debug_bounds("value-switcher").expect("row");
    assert!(row.size.width > px(0.) && row.size.height > px(0.), "{row:?}");
    let mut left = px(-1.);
    for view in VALUE_VIEW_DISPLAY_ORDER {
        let bounds = h.cx.debug_bounds(selector(view)).unwrap_or_else(|| panic!("no button for {view:?}"));
        assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.), "{view:?}: {bounds:?}");
        assert!(bounds.left() > left, "{view:?} is out of order");
        left = bounds.left();
    }
}

#[gpui_kit::test]
fn disabled_views_cannot_be_clicked(cx: &mut TestAppContext) {
    let mut h = harness(cx, 1200.);
    // Plain text without JSON: the four JSON-derived views cannot render.
    let detail = ValueDetail::from_text("Ada", DetailOptions { allow_json_text: true });
    h.set_state(&detail, ValueView::Utf8, false, JsonTextMode::Raw);
    for (view, enabled, _) in h.buttons() {
        assert_eq!(enabled, !view.is_json_derived(), "{view:?}");
    }
    h.click("value-view-json");
    h.click("value-view-yaml");
    assert_eq!(h.events(), vec![]);
    // Vue's only rule is `canRenderStringValueView` (RVV:2851): a binary blob keeps its UTF-8 and ASCII
    // views (the lossy and escaped text), only the JSON-derived ones are off.
    let blob = ValueDetail::from_blob(vec![0xac, 0xed, 0x00, 0x05], true, DetailOptions::default());
    h.set_state(&blob, ValueView::Hex, false, JsonTextMode::Raw);
    let enabled: Vec<_> = h.buttons().into_iter().filter(|(_, enabled, _)| *enabled).map(|(view, ..)| view).collect();
    assert_eq!(enabled, [ValueView::Utf8, ValueView::Ascii, ValueView::Binary, ValueView::Hex, ValueView::Base64]);
    h.click("value-view-ascii");
    assert_eq!(h.events(), vec![ValueSwitcherEvent::ViewChanged(ValueView::Ascii)]);
}

#[gpui_kit::test]
fn active_flag_follows_state(cx: &mut TestAppContext) {
    // `render` draws exactly the buttons `buttons()` marks active; the pill's `bg-background shadow-sm`
    // is not observable through debug bounds, so this checks the state `render` reads.
    let mut h = harness(cx, 1200.);
    h.set_state(&json_detail(), ValueView::Yaml, false, JsonTextMode::Raw);
    let active: Vec<_> = h.buttons().into_iter().filter(|(_, _, active)| *active).map(|(view, ..)| view).collect();
    assert_eq!(active, [ValueView::Yaml]);
    h.set_state(&json_detail(), ValueView::Hex, false, JsonTextMode::Raw);
    let active: Vec<_> = h.buttons().into_iter().filter(|(_, _, active)| *active).map(|(view, ..)| view).collect();
    assert_eq!(active, [ValueView::Hex]);
}

#[gpui_kit::test]
fn click_emits_view_changed(cx: &mut TestAppContext) {
    let mut h = harness(cx, 1200.);
    h.set_state(&json_detail(), ValueView::Utf8, false, JsonTextMode::Raw);
    h.click("value-view-yaml");
    h.click("value-view-base64");
    assert_eq!(
        h.events(),
        vec![ValueSwitcherEvent::ViewChanged(ValueView::Yaml), ValueSwitcherEvent::ViewChanged(ValueView::Base64)]
    );
    // The switcher is controlled: it keeps the host's choice until `set_state` says otherwise.
    assert_eq!(h.switcher.read_with(&h.cx, |switcher, _| switcher.active()), ValueView::Utf8);
}

#[gpui_kit::test]
fn json_mode_chip_only_for_json_view(cx: &mut TestAppContext) {
    let mut h = harness(cx, 1200.);
    let detail = json_detail();
    h.set_state(&detail, ValueView::Utf8, false, JsonTextMode::Raw);
    assert_eq!(h.cx.debug_bounds("value-json-mode"), None);
    h.set_state(&detail, ValueView::Json, true, JsonTextMode::Raw);
    let chip = h.cx.debug_bounds("value-json-mode").expect("chip");
    assert!(chip.size.width > px(0.) && chip.size.height > px(0.));
    assert!(
        h.cx.debug_bounds("value-json-mode-raw").is_some() && h.cx.debug_bounds("value-json-mode-decoded").is_some()
    );
    assert!(h.switcher.read_with(&h.cx, |switcher, _| switcher.json_mode_shown()));
    h.set_state(&detail, ValueView::Yaml, false, JsonTextMode::Raw);
    assert_eq!(h.cx.debug_bounds("value-json-mode"), None);
}

#[gpui_kit::test]
fn json_mode_click_emits_changed(cx: &mut TestAppContext) {
    let mut h = harness(cx, 1200.);
    h.set_state(&json_detail(), ValueView::Json, true, JsonTextMode::Raw);
    h.click("value-json-mode-decoded");
    h.click("value-json-mode-raw");
    assert_eq!(
        h.events(),
        vec![
            ValueSwitcherEvent::JsonModeChanged(JsonTextMode::Decoded),
            ValueSwitcherEvent::JsonModeChanged(JsonTextMode::Raw)
        ]
    );
}

#[gpui_kit::test]
fn set_enabled_overrides_detail_availability(cx: &mut TestAppContext) {
    // P5.3: a codec-decoded text offers other views than the raw detail (`RVV:1429-1443`).
    let mut h = harness(cx, 1200.);
    let blob = ValueDetail::from_blob(vec![0xac, 0xed, 0x00, 0x05], true, DetailOptions::default());
    h.set_state(&blob, ValueView::Hex, false, JsonTextMode::Raw);
    h.switcher.update(&mut h.cx, |switcher, cx| {
        switcher.set_enabled([ValueView::Utf8, ValueView::Json, ValueView::Yaml], cx)
    });
    h.cx.run_until_parked();
    let enabled: Vec<_> = h.buttons().into_iter().filter(|(_, enabled, _)| *enabled).map(|(view, ..)| view).collect();
    assert_eq!(enabled, [ValueView::Utf8, ValueView::Json, ValueView::Yaml]);
    h.click("value-view-json");
    assert_eq!(h.events(), vec![ValueSwitcherEvent::ViewChanged(ValueView::Json)]);
    // The next `set_state` goes back to the detail.
    h.set_state(&blob, ValueView::Hex, false, JsonTextMode::Raw);
    assert!(!h.buttons().iter().any(|(view, enabled, _)| *view == ValueView::Json && *enabled));
}

#[gpui_kit::test]
fn labels_are_vue_labels(cx: &mut TestAppContext) {
    let mut h = harness(cx, 1200.);
    h.set_state(&json_detail(), ValueView::Utf8, false, JsonTextMode::Raw);
    let labels: Vec<String> =
        h.cx.update(|_, cx| VALUE_VIEW_DISPLAY_ORDER.map(|view| ValueSwitcher::label(view, "ASCII", cx)).to_vec());
    assert_eq!(labels, ["UTF-8", "ASCII", "Binary", "JSON view", "Unicode JSON", "YAML", "XML", "Hex", "Base64"]);
}

#[gpui_kit::test]
fn wide_row_fits_strip(cx: &mut TestAppContext) {
    // Wide: every button sits inside the strip.
    let mut wide = harness(cx, 1400.);
    wide.set_state(&json_detail(), ValueView::Utf8, true, JsonTextMode::Raw);
    let strip = wide.cx.debug_bounds("value-switcher-strip").expect("strip");
    let last = wide.cx.debug_bounds("value-view-base64").expect("last button");
    assert!(last.right() <= strip.right(), "{last:?} outside {strip:?}");
}

#[gpui_kit::test]
fn narrow_width_scrolls_row(cx: &mut TestAppContext) {
    let detail = json_detail();
    // Narrow: the strip shrinks, the buttons keep their size and run past it (the strip scrolls).
    let mut narrow = harness(cx, 320.);
    narrow.set_state(&detail, ValueView::Utf8, true, JsonTextMode::Raw);
    let strip = narrow.cx.debug_bounds("value-switcher-strip").expect("strip");
    let last = narrow.cx.debug_bounds("value-view-base64").expect("last button");
    assert!(strip.size.width > px(0.), "{strip:?}");
    assert!(last.right() > strip.right(), "{last:?} fits in {strip:?}");
    let row = narrow.cx.debug_bounds("value-switcher").expect("row");
    assert!(strip.right() <= row.right(), "the strip stays in the row");
    // The chip keeps its full width next to the strip.
    let chip = narrow.cx.debug_bounds("value-json-mode").expect("chip");
    assert!(chip.right() <= row.right() && chip.left() >= strip.right() - px(1.));
}
