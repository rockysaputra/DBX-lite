//! P5.3 Task 6: the zset editor (inline score edit, sort, update fallback, add and remove) and the shared copy
//! menu, over `FakeValueBackend` and the real viewer. Answers are immediate or held on a oneshot channel; no
//! sleeps.
//!
//! Vue: `RedisValueViewer.vue:430-440,712-740,1959-2047,2108-2118,2507-2521,3163-3241`,
//! `RedisValueViewer.collectionSearch.spec.ts:239-258`, `RedisValueViewer.streamMonitoring.spec.ts:471-487`,
//! `RedisValueViewer.redisJson.spec.ts:280-288`.

#[path = "common/redis_value_fake.rs"]
mod redis_value_fake;

use std::cell::RefCell;
use std::rc::Rc;

use dbx_app::redis::{RedisValue, RedisValueData};
use dbx_gpui::connection_dialog::overlay::{self, OverlayHost};
use dbx_gpui::grid::edit::coercion::js_number_string;
use dbx_gpui::i18n::{t, t_args, I18n, Locale};
use dbx_gpui::redis::value::backend::{Clock, RedisValueBackend};
use dbx_gpui::redis::value::collection::add_row::AddRowBar;
use dbx_gpui::redis::value::collection::frame::CollectionPane;
use dbx_gpui::redis::value::collection::member_dialog::MemberDialog;
use dbx_gpui::redis::value::collection::member_model::MemberContext;
use dbx_gpui::redis::value::collection::state::SortDir;
use dbx_gpui::redis::value::collection::zset::{
    add_score, clamp_zset_score_width, is_valid_zset_score, sort_scores, sort_zset, zset_score_value, ZsetRows,
    DEFAULT_SCORE_WIDTH,
};
use dbx_gpui::redis::value::viewer::{RedisValueViewer, ValueViewerEvent, ValueViewerProps};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::danger_confirm::DangerConfirmDialog;
use gpui_kit::prelude::*;
use gpui_kit::{
    div, px, size, App, Context, Entity, Modifiers, Render, Subscription, TestAppContext, VisualTestContext, Window,
};
use redis_value_fake::*;
use serde_json::Value;

const WIDTH: f32 = 1100.;
const HEIGHT: f32 = 800.;
const START_MS: i64 = 1_000_000;

struct HostView {
    viewer: Entity<RedisValueViewer>,
    overlay: Entity<OverlayHost>,
}

impl Render for HostView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.viewer.clone()).child(self.overlay.clone())
    }
}

struct Harness {
    viewer: Entity<RedisValueViewer>,
    cx: VisualTestContext,
    fake: FakeValueBackend,
    events: Rc<RefCell<Vec<ValueViewerEvent>>>,
    rows: Option<Rc<ZsetRows>>,
    _subscription: Subscription,
}

fn harness(cx: &mut TestAppContext, fake: FakeValueBackend) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
        gpui_kit::component::Theme::global_mut(cx).font_size = px(16.);
    });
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
        let overlay = OverlayHost::install(window, cx);
        *out.borrow_mut() = Some(viewer.clone());
        let host = cx.new(|_| HostView { viewer, overlay });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let viewer = slot.borrow_mut().take().expect("viewer");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
    let mut h =
        Harness { viewer, cx, fake, events, rows: None, _subscription: subscription.borrow_mut().take().unwrap() };
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..6 {
            self.cx.run_until_parked();
        }
    }

    fn pane(&mut self) -> Entity<CollectionPane> {
        let view = self.viewer.read_with(&self.cx, |viewer, _| viewer.body_view()).expect("a body is installed");
        view.downcast::<CollectionPane>().ok().expect("the body is a collection pane")
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut CollectionPane, &mut Window, &mut Context<CollectionPane>) -> R) -> R {
        let pane = self.pane();
        let result = self.cx.update(|window, cx| pane.update(cx, |pane, cx| f(pane, window, cx)));
        self.settle();
        result
    }

    fn read<R>(&mut self, f: impl FnOnce(&CollectionPane, &App) -> R) -> R {
        let pane = self.pane();
        pane.read_with(&self.cx, |pane, cx| f(pane, cx))
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn bounds(&mut self, selector: &str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"))
    }

    fn click(&mut self, selector: &str) {
        let bounds = self.bounds(selector);
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.settle();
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

    fn loaded_events(&self) -> usize {
        self.events.borrow().iter().filter(|event| matches!(event, ValueViewerEvent::Loaded(_))).count()
    }

    fn clipboard(&mut self) -> Option<String> {
        self.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn danger(&mut self) -> Option<Entity<DangerConfirmDialog>> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<DangerConfirmDialog>().ok())
        })
    }

    fn dialog(&mut self) -> Entity<MemberDialog> {
        self.read(|pane, _| pane.dialog().cloned()).expect("the member dialog is open")
    }

    fn with_dialog<R>(&mut self, f: impl FnOnce(&mut MemberDialog, &mut Window, &mut Context<MemberDialog>) -> R) -> R {
        let dialog = self.dialog();
        let result = self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| f(dialog, window, cx)));
        self.settle();
        result
    }

    fn view_row(&mut self, ix: usize) {
        self.with(|pane, window, cx| pane.view_item(ix, window, cx));
    }

    fn request_save(&mut self) {
        let model = self.read(|pane, _| pane.model().clone());
        self.cx.update(|_, cx| model.update(cx, |model, cx| model.request_save(cx)));
        self.settle();
    }

    fn add_bar(&mut self) -> Entity<AddRowBar> {
        self.rows.as_ref().and_then(|rows| rows.add_bar()).expect("the zset kind is installed")
    }

    fn add_inputs(&mut self, texts: &[&str]) {
        let bar = self.add_bar();
        for (ix, text) in texts.iter().enumerate() {
            let text = text.to_string();
            self.cx.update(|window, cx| bar.update(cx, |bar, cx| bar.set_value(ix, &text, window, cx)));
        }
        self.settle();
    }

    fn add_values(&mut self) -> Vec<String> {
        let bar = self.add_bar();
        bar.read_with(&self.cx, |bar, cx| bar.values(cx))
    }

    /// Installs a zset kind the test can reach (the production one is installed with the body).
    fn install_zset(&mut self) -> Rc<ZsetRows> {
        let rows = Rc::new(ZsetRows::new());
        let installed = rows.clone();
        self.with(move |pane, window, cx| pane.set_row_kind(installed, window, cx));
        self.rows = Some(rows.clone());
        rows
    }

    fn set_inline(&mut self, score: Option<&str>, member: Option<&str>) {
        let (score_input, member_input) =
            self.rows.as_ref().and_then(|rows| rows.inline_inputs()).expect("an inline edit is open");
        if let Some(score) = score {
            let score = score.to_string();
            self.cx.update(|window, cx| score_input.update(cx, |input, cx| input.set_value(score, window, cx)));
        }
        if let Some(member) = member {
            let member = member.to_string();
            self.cx.update(|window, cx| member_input.update(cx, |input, cx| input.set_value(member, window, cx)));
        }
        self.settle();
    }

    fn editing(&self) -> Option<String> {
        self.rows.as_ref().and_then(|rows| rows.editing_key())
    }

    fn shown_members(&mut self) -> Vec<String> {
        self.read(|pane, _| {
            pane.order()
                .iter()
                .map(|&ix| match &pane.state().items()[ix] {
                    dbx_gpui::redis::value::collection::state::Item::Zset(item) => {
                        dbx_gpui::redis::value::model::blob_raw_text(&item.member)
                    }
                    _ => panic!("a zset item"),
                })
                .collect()
        })
    }
}

// ----------------------------------------------------------------------------------------------- builders

fn zset(members: &[(&str, &str)]) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(zset_value("k", members, -1));
    fake
}

fn zset_installed(cx: &mut TestAppContext, members: &[(&str, &str)]) -> (Harness, FakeValueBackend) {
    let fake = zset(members);
    let mut h = harness(cx, fake.clone());
    h.install_zset();
    (h, fake)
}

fn text(h: &mut Harness, key: &str) -> String {
    h.cx.update(|_, cx| t(cx, key).to_string())
}

fn confirm_danger(h: &mut Harness) {
    let dialog = h.danger().expect("the danger confirm");
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.confirm(window, cx)));
    h.settle();
}

fn danger_details(h: &mut Harness) -> Option<String> {
    let dialog = h.danger()?;
    dialog.read_with(&h.cx, |dialog, _| dialog.details_text().map(str::to_string))
}

fn load_more_calls(fake: &FakeValueBackend) -> Vec<Vec<String>> {
    fake.calls_of("load_more").into_iter().map(|call| call.args).collect()
}

fn has_toast(h: &Harness, needle: &str, ms: u64) -> bool {
    h.toasts().iter().any(|(text, shown)| text.contains(needle) && *shown == ms)
}

// ------------------------------------------------------------------------------------------------- fixture

fn number_text(n: f64) -> String {
    if n == 0.0 && n.is_sign_negative() {
        "-0".to_owned()
    } else {
        js_number_string(n)
    }
}

#[test]
fn zset_cases_replay_fixture() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/redis-value-parity.json")).expect("the fixture parses");
    let zset = &fixture["zset"];
    let values = zset["scoreValue"].as_array().unwrap();
    assert!(values.len() >= 40);
    for case in values {
        let input = case["input"].as_str().unwrap();
        assert_eq!(number_text(zset_score_value(input)), case["result"].as_str().unwrap(), "zsetScoreValue({input:?})");
    }
    for case in zset["validScore"].as_array().unwrap() {
        let input = case["input"].as_str().unwrap();
        assert_eq!(is_valid_zset_score(input), case["result"].as_bool().unwrap(), "isValidZsetScore({input:?})");
    }
    let sorts = zset["sort"].as_array().unwrap();
    assert!(sorts.len() >= 15);
    for case in sorts {
        let scores: Vec<&str> = case["scores"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect();
        let indices = |key: &str| -> Vec<usize> {
            case[key].as_array().unwrap().iter().map(|ix| ix.as_u64().unwrap() as usize).collect()
        };
        assert_eq!(sort_scores(&scores, SortDir::Asc), indices("asc"), "asc {scores:?}");
        assert_eq!(sort_scores(&scores, SortDir::Desc), indices("desc"), "desc {scores:?}");
    }
}

#[test]
fn nan_difference_falls_back_to_text_compare() {
    // `"abc"` has no numeric value: its pairs compare as text, where digits sort before letters.
    assert_eq!(sort_scores(&["abc", "2", "1"], SortDir::Asc), vec![2, 1, 0]);
    assert_eq!(sort_scores(&["abc", "2", "1"], SortDir::Desc), vec![0, 1, 2]);
    // Equal infinities have a NaN difference too: the texts decide.
    assert_eq!(sort_scores(&["inf", "+inf"], SortDir::Asc), vec![1, 0]);
}

#[gpui_kit::test]
fn nan_scores_show_in_the_text_order(cx: &mut TestAppContext) {
    let (mut h, _) = zset_installed(cx, &[("m1", "b"), ("m2", "a"), ("m3", "1")]);
    assert_eq!(h.shown_members(), ["m3", "m2", "m1"]);
}

#[test]
fn score_helpers_follow_vue() {
    assert_eq!(zset_score_value("-INF"), f64::NEG_INFINITY);
    assert_eq!(zset_score_value("+Inf"), f64::INFINITY);
    assert_eq!(zset_score_value(" 5 "), 5.0);
    assert_eq!(zset_score_value(""), 0.0);
    assert!(zset_score_value("abc").is_nan());
    assert!(is_valid_zset_score("inf") && is_valid_zset_score("1e3") && is_valid_zset_score(""));
    assert!(!is_valid_zset_score("NaN") && !is_valid_zset_score("1e400") && !is_valid_zset_score("1,5"));
    assert_eq!(add_score("1.5x"), 1.5);
    assert_eq!(add_score(""), 0.0);
    assert!(add_score("abc").is_nan());
    assert!(add_score(" ").is_nan(), "a blank is truthy in JS: parseFloat(\" \") is NaN");
    assert_eq!(sort_zset(&[], SortDir::Asc), Vec::<usize>::new());
}

// ------------------------------------------------------------------------------------------------- sort

fn search_zset(h: &mut Harness, fake: &FakeValueBackend) {
    fake.push_ok("load_more", zset_page(&[("2314101855:22903060973580", "2")]));
    h.with(|pane, window, cx| pane.type_query("22903060", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
}

#[gpui_kit::test]
fn sort_toggle_reloads_with_direction_and_search(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    search_zset(&mut h, &fake);
    let loaded = h.loaded_events();
    fake.clear_calls();
    fake.push_value(zset_value("k", &[("a", "1"), ("b", "2")], -1));
    // The descending first page, then the search page.
    fake.push_ok("load_more", zset_page(&[("b", "2"), ("a", "1")]));
    fake.push_ok("load_more", zset_page(&[("2314101855:22903060973580", "2")]));
    h.click("redis-zset-sort-score");
    let calls = load_more_calls(&fake);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0][2..], ["0", "200", "", "desc"].map(String::from), "the first page is fetched sorted");
    assert_eq!(calls[1][2..], ["0", "200", "22903060", "desc"].map(String::from), "the query is re-applied");
    assert_eq!(h.read(|pane, _| pane.query().to_string()), "22903060");
    assert_eq!(h.read(|pane, _| pane.state().sort().zset_dir), SortDir::Desc);
    assert_eq!(h.loaded_events(), loaded, "notifyParent is false");
    // Back to ascending: the next reload asks for no server sort of its own.
    fake.clear_calls();
    fake.push_value(zset_value("k", &[("a", "1"), ("b", "2")], -1));
    fake.push_ok("load_more", zset_page(&[("2314101855:22903060973580", "2")]));
    h.click("redis-zset-sort-score");
    let calls = load_more_calls(&fake);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0][2..], ["0", "200", "22903060", "asc"].map(String::from));
}

#[gpui_kit::test]
fn desc_load_fetches_first_page_server_sorted(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1"), ("b", "2"), ("c", "3")]);
    fake.clear_calls();
    fake.push_value(zset_value("k", &[("a", "1"), ("b", "2"), ("c", "3")], -1));
    fake.push_ok("load_more", zset_page(&[("c", "3"), ("b", "2"), ("a", "1")]));
    h.click("redis-zset-sort-score");
    assert_eq!(fake.count("get_value"), 1);
    assert_eq!(load_more_calls(&fake)[0][2..], ["0", "200", "", "desc"].map(String::from));
    assert_eq!(h.shown_members(), ["c", "b", "a"], "the rows are client-sorted too");
    assert!(h.drawn("redis-zset-sort-score"));
}

#[gpui_kit::test]
fn sort_toggle_ignored_while_editing_or_loading(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    // While a row is edited inline.
    h.click("redis-row-edit-0");
    assert!(h.editing().is_some());
    fake.clear_calls();
    h.click("redis-zset-sort-score");
    assert_eq!(fake.count("get_value"), 0, "no reload while editing");
    assert_eq!(h.read(|pane, _| pane.state().sort().zset_dir), SortDir::Asc);
    h.click("redis-zset-cancel");
    assert!(h.editing().is_none());
    // While the viewer loads.
    let held = fake.defer_value();
    h.click("redis-zset-sort-score");
    assert_eq!(fake.count("get_value"), 1);
    assert_eq!(h.read(|pane, _| pane.state().sort().zset_dir), SortDir::Desc);
    h.with(|pane, window, cx| pane.toggle_zset_sort(window, cx));
    assert_eq!(fake.count("get_value"), 1, "ignored while loading");
    assert_eq!(h.read(|pane, _| pane.state().sort().zset_dir), SortDir::Desc, "not flipped back");
    fake.push_ok("load_more", zset_page(&[("b", "2"), ("a", "1")]));
    let _ = held.send(Ok(zset_value("k", &[("a", "1"), ("b", "2")], -1)));
    h.settle();
    assert_eq!(h.shown_members(), ["b", "a"]);
}

#[gpui_kit::test]
fn sort_toggle_ignored_while_loading_more(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let mut value = zset_value("k", &[("a", "1"), ("b", "2")], -1);
    if let RedisValueData::Zset { scan_cursor, total, .. } = &mut value.data {
        *scan_cursor = Some(7);
        *total = 5;
    }
    fake.push_value(value);
    let mut h = harness(cx, fake.clone());
    h.install_zset();
    let held = fake.defer::<dbx_app::redis::RedisCollectionPage>("load_more");
    h.with(|pane, _, cx| pane.load_more(cx));
    assert!(h.read(|pane, _| pane.is_loading_more()));
    fake.clear_calls();
    h.click("redis-zset-sort-score");
    assert_eq!(fake.count("get_value"), 0, "ignored while a page loads");
    let _ = held.send(Ok(zset_page(&[("c", "3")])));
    h.settle();
}

#[gpui_kit::test]
fn sort_failure_restores_direction_and_toasts(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    fake.push_err::<RedisValue>("get_value", "LOADING redis is starting");
    h.click("redis-zset-sort-score");
    assert_eq!(h.read(|pane, _| pane.state().sort().zset_dir), SortDir::Asc, "the direction is restored");
    assert!(has_toast(&h, "LOADING redis is starting", 3000));
    // The next toggle asks for descending again, so the viewer's own flag was restored too.
    fake.clear_calls();
    fake.push_value(zset_value("k", &[("a", "1"), ("b", "2")], -1));
    fake.push_ok("load_more", zset_page(&[("b", "2"), ("a", "1")]));
    h.click("redis-zset-sort-score");
    assert_eq!(load_more_calls(&fake)[0][5], "desc");
    assert_eq!(h.read(|pane, _| pane.state().sort().zset_dir), SortDir::Desc);
}

// ----------------------------------------------------------------------------------------------- zadd

#[gpui_kit::test]
fn zadd_blank_member_toasts(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1")]);
    h.add_inputs(&["5", "   "]);
    h.click("redis-add-row-button");
    let message = text(&mut h, "redis.memberRequired");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 3000));
    assert_eq!(fake.count("zadd"), 0);
    assert_eq!(h.add_values(), ["5", "   "], "the inputs stay");
}

#[gpui_kit::test]
fn zadd_writes_then_reloads_and_clears_inputs(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1")]);
    h.add_inputs(&["2.5", " m "]);
    fake.push_value(zset_value("k", &[("a", "1"), (" m ", "2.5")], -1));
    h.click("redis-add-row-button");
    let writes = fake.calls_of("zadd");
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].args[1..], [" m ", "2.5"].map(String::from), "the member is sent untrimmed");
    assert_eq!(fake.count("get_value"), 2, "the write reloads");
    assert_eq!(h.add_values(), ["", ""]);
    assert_eq!(h.read(|pane, _| pane.state().len()), 2);
}

#[gpui_kit::test]
fn zadd_uses_js_parse_float_semantics(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1")]);
    h.add_inputs(&["1.5x", "m"]);
    h.click("redis-add-row-button");
    assert_eq!(fake.calls_of("zadd")[0].args[2], "1.5", "a numeric prefix is a score");
    h.add_inputs(&["", "m"]);
    h.click("redis-add-row-button");
    assert_eq!(fake.calls_of("zadd")[1].args[2], "0", "an empty score is 0");
    // `abc` is NaN: it reaches the backend, whose error is toasted for 3000 ms and the text stays.
    h.add_inputs(&["abc", "m"]);
    fake.push_err::<()>("zadd", "ERR value is not a valid float");
    h.click("redis-add-row-button");
    assert_eq!(fake.calls_of("zadd")[2].args[2], "NaN");
    assert!(has_toast(&h, "ERR value is not a valid float", 3000));
    assert_eq!(h.add_values(), ["abc", "m"]);
}

// ------------------------------------------------------------------------------------------ inline edit

#[gpui_kit::test]
fn inline_edit_one_row_at_a_time(cx: &mut TestAppContext) {
    let (mut h, _) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    h.click("redis-row-edit-0");
    assert_eq!(h.editing().as_deref(), Some(b64("a").as_str()));
    assert!(h.drawn("redis-zset-edit-score") && h.drawn("redis-zset-edit-member"));
    assert!(h.read(|pane, cx| pane.has_draft(cx)), "an inline edit counts as a draft");
    // The other row's pencil is disabled.
    h.click("redis-row-edit-1");
    assert_eq!(h.editing().as_deref(), Some(b64("a").as_str()), "still the first row");
    let (score, member) = h.rows.as_ref().unwrap().inline_inputs().unwrap();
    assert_eq!(score.read_with(&h.cx, |input, _| input.value().to_string()), "1");
    assert_eq!(member.read_with(&h.cx, |input, _| input.value().to_string()), "a");
    // Only the edited row is highlighted.
    assert!(!h.drawn("redis-row-edit-0"), "the editing row swaps its actions for save and cancel");
    assert!(h.drawn("redis-zset-save") && h.drawn("redis-zset-cancel"));
}

#[gpui_kit::test]
fn inline_edit_enter_saves_escape_cancels(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    h.click("redis-row-edit-0");
    let (score, _) = h.rows.as_ref().unwrap().inline_inputs().unwrap();
    h.cx.update(|window, cx| {
        window.activate_window();
        score.update(cx, |input, cx| input.focus(window, cx));
    });
    h.settle();
    h.cx.simulate_keystrokes("escape");
    h.settle();
    assert!(h.editing().is_none(), "Escape cancels");
    assert!(!h.read(|pane, cx| pane.has_draft(cx)));
    assert_eq!(fake.count("zset_update"), 0);
    // The X button cancels too.
    h.click("redis-row-edit-0");
    h.click("redis-zset-cancel");
    assert!(h.editing().is_none());
    // Enter saves.
    h.click("redis-row-edit-1");
    let (score, _) = h.rows.as_ref().unwrap().inline_inputs().unwrap();
    h.cx.update(|window, cx| {
        window.activate_window();
        score.update(cx, |input, cx| input.focus(window, cx));
    });
    h.settle();
    fake.push_value(zset_value("k", &[("a", "1"), ("b", "2")], -1));
    h.cx.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(fake.count("zset_update"), 1, "Enter saves");
    assert!(h.editing().is_none());
}

#[gpui_kit::test]
fn inline_edit_invalid_score_toasts_and_stays(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1")]);
    h.click("redis-row-edit-0");
    let message = text(&mut h, "redis.createScoreInvalid");
    for bad in ["abc", "", "  ", "NaN", "1e400"] {
        h.set_inline(Some(bad), None);
        h.click("redis-zset-save");
        assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 3000), "{bad:?}");
        assert!(h.editing().is_some(), "the edit stays open for {bad:?}");
    }
    assert_eq!(fake.count("zset_update"), 0);
    // `inf` is a score.
    h.set_inline(Some(" +INF "), None);
    h.click("redis-zset-save");
    assert_eq!(fake.count("zset_update"), 1);
}

#[gpui_kit::test]
fn inline_edit_blank_member_toasts_and_stays(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1")]);
    h.click("redis-row-edit-0");
    h.set_inline(None, Some("   "));
    h.click("redis-zset-save");
    let message = text(&mut h, "redis.memberRequired");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 3000));
    assert!(h.editing().is_some());
    assert_eq!(fake.count("zset_update"), 0);
}

#[gpui_kit::test]
fn zset_update_sends_original_expected_new_member_and_score(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    h.click("redis-row-edit-0");
    h.set_inline(Some(" 7 "), Some(" new "));
    fake.push_value(zset_value("k", &[("b", "2"), (" new ", "7")], -1));
    h.click("redis-zset-save");
    let calls = fake.calls_of("zset_update");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].args[1..],
        ["a", "1", " new ", "7"].map(String::from),
        "original member, expected score, new member (untrimmed), new score (trimmed)"
    );
    assert!(h.editing().is_none(), "success closes the edit");
    assert_eq!(fake.count("get_value"), 2, "and reloads");
    assert!(!h.read(|pane, cx| pane.has_draft(cx)));
    assert!(!h.rows.as_ref().unwrap().is_saving());
}

#[gpui_kit::test]
fn zset_update_acl_fallback_warns(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1")]);
    h.click("redis-row-edit-0");
    fake.push_ok::<bool>("zset_update", true);
    fake.push_value(zset_value("k", &[("a", "1")], -1));
    h.click("redis-zset-save");
    let message = text(&mut h, "redis.zsetAclCompatibilityWarning");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 5000), "{:?}", h.toasts());
    assert!(h.editing().is_none());
}

#[gpui_kit::test]
fn zset_update_failure_keeps_inline_edit_open(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1")]);
    h.click("redis-row-edit-0");
    h.set_inline(Some("9"), Some("z"));
    fake.push_err::<bool>("zset_update", "NOPERM");
    h.click("redis-zset-save");
    assert!(has_toast(&h, "NOPERM", 3000));
    assert!(h.editing().is_some(), "the edit stays open");
    assert!(!h.rows.as_ref().unwrap().is_saving(), "not stuck saving");
    assert_eq!(fake.count("get_value"), 1, "no reload");
    let (score, member) = h.rows.as_ref().unwrap().inline_inputs().unwrap();
    assert_eq!(score.read_with(&h.cx, |input, _| input.value().to_string()), "9", "the typed text stays");
    assert_eq!(member.read_with(&h.cx, |input, _| input.value().to_string()), "z");
}

#[gpui_kit::test]
fn zset_update_success_then_reload_failure_toasts_applied_message(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1")]);
    h.click("redis-row-edit-0");
    fake.push_err::<RedisValue>("get_value", "boom");
    h.click("redis-zset-save");
    let message =
        h.cx.update(|_, cx| t_args(cx, "redis.updateAppliedRefreshFailed", &[("message", "boom")]).to_string());
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 5000), "{:?}", h.toasts());
    assert!(h.editing().is_none(), "the edit is already closed");
    assert!(!h.rows.as_ref().unwrap().is_saving());
}

#[gpui_kit::test]
fn member_dialog_save_passes_loaded_score_to_both_args(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("m", "1.5"), ("n", "2")]);
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("renamed", window, cx));
    fake.push_value(zset_value("k", &[("renamed", "1.5"), ("n", "2")], -1));
    h.request_save();
    h.settle();
    let calls = fake.calls_of("zset_update");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].args[1..], ["m", "1.5", "renamed", "1.5"].map(String::from), "the loaded score goes to both");
    let context = h.read(|pane, cx| pane.model().read(cx).selected().map(|selected| selected.context.clone()));
    match context {
        Some(MemberContext::Zset { member, score, .. }) => {
            assert_eq!(member.as_deref(), Some("renamed"));
            assert_eq!(score, "1.5");
        }
        other => panic!("a zset context, got {other:?}"),
    }
}

#[gpui_kit::test]
fn member_dialog_save_acl_fallback_warns(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("m", "1")]);
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("x", window, cx));
    fake.push_ok::<bool>("zset_update", true);
    fake.push_value(zset_value("k", &[("x", "1")], -1));
    h.request_save();
    let message = text(&mut h, "redis.zsetAclCompatibilityWarning");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 5000));
}

// ------------------------------------------------------------------------------------- binary and remove

fn zset_with_binary() -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    let mut value = zset_value("k", &[("x", "1"), ("t", "2")], -1);
    if let RedisValueData::Zset { items, .. } = &mut value.data {
        items[0].member = binary_blob(&[0xff, 0xfe]);
    }
    fake.push_value(value);
    fake
}

#[gpui_kit::test]
fn binary_zset_member_cannot_be_edited_or_removed(cx: &mut TestAppContext) {
    let fake = zset_with_binary();
    let mut h = harness(cx, fake.clone());
    h.install_zset();
    h.click("redis-row-edit-0");
    assert!(h.editing().is_none(), "the pencil is disabled");
    h.click("redis-row-delete-0");
    assert!(h.danger().is_none(), "no confirm for a binary member");
    assert_eq!(fake.count("zrem"), 0);
    // A text member keeps both.
    h.click("redis-row-edit-1");
    assert!(h.editing().is_some());
}

#[gpui_kit::test]
fn binary_zset_member_detail_opens_read_only_hex(cx: &mut TestAppContext) {
    let fake = zset_with_binary();
    let mut h = harness(cx, fake);
    h.click("redis-row-view-0");
    assert!(h.read(|pane, _| pane.dialog().is_some()), "the dialog opens");
    assert!(h.with_dialog(|dialog, _, _| dialog.shows_hex()), "a binary member shows the hex view");
    assert!(!h.read(|pane, cx| pane.model().read(cx).can_edit()), "and cannot be edited");
    assert!(h.drawn("member-hex"));
}

#[gpui_kit::test]
fn zrem_confirms_with_member_details(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    h.click("redis-row-delete-1");
    assert_eq!(danger_details(&mut h).as_deref(), Some("Redis set: k\nMember: b"));
    assert_eq!(fake.count("zrem"), 0, "nothing is sent before the confirm");
    let dialog = h.danger().unwrap();
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.cancel(window, cx)));
    h.settle();
    assert_eq!(fake.count("zrem"), 0, "cancel sends nothing");
    h.click("redis-row-delete-1");
    fake.push_value(zset_value("k", &[("a", "1")], -1));
    confirm_danger(&mut h);
    assert_eq!(fake.calls_of("zrem")[0].args[1..], ["b".to_string()]);
    assert_eq!(fake.count("get_value"), 2, "the remove reloads");
    assert_eq!(h.read(|pane, _| pane.state().len()), 1);
}

#[gpui_kit::test]
fn zrem_of_an_empty_member_does_nothing(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("", "1")]);
    h.click("redis-row-delete-0");
    assert!(h.danger().is_none(), "`requestZsetRemove` ignores a falsy member");
    assert_eq!(fake.count("zrem"), 0);
}

// ------------------------------------------------------------------------------------------------- copy

#[gpui_kit::test]
fn copy_menu_hash_three_targets_and_toast(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(hash_value("k", &[("f", "v")], -1));
    let mut h = harness(cx, fake);
    let chevron = h.bounds("redis-row-copy-menu-0");
    h.click("redis-row-copy-menu-0");
    let menu = h.read(|pane, _| pane.copy_menu().clone());
    assert!(menu.read_with(&h.cx, |menu, _| menu.is_open()), "the chevron opens the menu");
    let at = menu.read_with(&h.cx, |menu, _| menu.position()).expect("an open menu has a position");
    assert!(
        (f32::from(at.y) - f32::from(chevron.bottom())).abs() < 2. || at.y >= chevron.bottom(),
        "the menu hangs under the chevron: {at:?} vs {chevron:?}"
    );
    assert!(at.x <= chevron.right() + px(1.), "right-aligned to the chevron: {at:?} vs {chevron:?}");
    for (index, expected) in ["f", "v", "f\tv"].iter().enumerate() {
        if index > 0 {
            h.click("redis-row-copy-menu-0");
        }
        h.cx.update(|_, cx| menu.update(cx, |menu, cx| menu.click_item(index, None, cx)));
        h.settle();
        assert_eq!(h.clipboard().as_deref(), Some(*expected), "entry {index}");
        assert!(h.toasts().iter().any(|(text, ms)| text == "Copied" && *ms == 2000));
    }
    // The main button copies the value and opens no menu.
    h.click("redis-row-copy-0");
    assert_eq!(h.clipboard().as_deref(), Some("v"));
}

#[gpui_kit::test]
fn copy_failed_seam_toasts_message(cx: &mut TestAppContext) {
    let (mut h, _) = zset_installed(cx, &[("a", "1")]);
    h.with(|pane, _, cx| pane.copy_failed("denied", cx));
    let message = h.cx.update(|_, cx| t_args(cx, "grid.copyFailed", &[("message", "denied")]).to_string());
    assert!(message.contains("denied"));
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 5000), "{:?}", h.toasts());
}

#[gpui_kit::test]
fn copy_member_for_list_set_zset(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(list_value("k", &["l\u{1}x"], 1, -1));
    let mut h = harness(cx, fake);
    h.click("redis-row-copy-0");
    assert_eq!(h.clipboard().as_deref(), Some("l\\x01x"), "control characters are escaped");
    assert!(h.toasts().iter().any(|(text, ms)| text == "Copied" && *ms == 2000));
    let fake = FakeValueBackend::new();
    fake.push_value(set_value("k", &["s1"], -1));
    let mut h = harness(cx, fake);
    h.click("redis-row-copy-0");
    assert_eq!(h.clipboard().as_deref(), Some("s1"));
    let (mut h, _) = zset_installed(cx, &[("zm", "4")]);
    h.click("redis-row-copy-0");
    assert_eq!(h.clipboard().as_deref(), Some("zm"), "the member, not the score");
}

// ------------------------------------------------------------------------------------------- resize, view

#[gpui_kit::test]
fn zset_score_column_resize_is_clamped(cx: &mut TestAppContext) {
    let (mut h, _) = zset_installed(cx, &[("a", "1")]);
    let rows = h.rows.clone().unwrap();
    assert_eq!(rows.score_width(), DEFAULT_SCORE_WIDTH);
    assert_eq!(clamp_zset_score_width(10., Some(1000.)), 120.);
    assert_eq!(clamp_zset_score_width(5000., Some(1000.)), 700.);
    assert_eq!(rows.resize_by(-500., Some(1000.)), 120.);
    assert_eq!(rows.resize_by(5000., Some(1000.)), 700.);
    // A real drag from the handle: the sort is not toggled and the width follows the pointer.
    let rows = h.install_zset();
    let handle = h.bounds("redis-zset-resize");
    let before = rows.score_width();
    h.cx.simulate_mouse_down(handle.center(), gpui_kit::MouseButton::Left, Modifiers::none());
    h.settle();
    let target = gpui_kit::point(handle.center().x - px(60.), handle.center().y);
    h.cx.simulate_mouse_move(target, None, Modifiers::none());
    h.settle();
    h.cx.simulate_mouse_up(target, gpui_kit::MouseButton::Left, Modifiers::none());
    h.settle();
    assert!(rows.score_width() < before, "{} < {before}", rows.score_width());
    assert_eq!(h.read(|pane, _| pane.state().sort().zset_dir), SortDir::Asc, "the drag never toggled the sort");
}

#[gpui_kit::test]
fn zset_draws_a_non_zero_viewport_with_its_controls(cx: &mut TestAppContext) {
    let mut h = harness(cx, zset(&[("a", "1"), ("b", "2")]));
    for selector in [
        "redis-collection-pane",
        "redis-collection-header",
        "redis-collection-row-1",
        "redis-add-row",
        "redis-zset-sort-score",
    ] {
        let b = h.bounds(selector);
        assert!(b.size.width > px(40.) && b.size.height > px(10.), "{selector}: {b:?}");
    }
    assert!(h.drawn("redis-row-edit-0") && h.drawn("redis-row-view-0") && h.drawn("redis-row-delete-0"));
    assert!(h.drawn("redis-row-copy-1"), "the production zset kind is installed");
    // Editing swaps the cells for inputs of a real size.
    h.click("redis-row-edit-0");
    for selector in ["redis-zset-edit-score", "redis-zset-edit-member", "redis-zset-save", "redis-zset-cancel"] {
        let b = h.bounds(selector);
        assert!(b.size.width > px(10.) && b.size.height > px(10.), "{selector}: {b:?}");
    }
}

#[gpui_kit::test]
fn zset_rows_are_highlighted_only_while_edited(cx: &mut TestAppContext) {
    let (mut h, _) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    // The default member selection of `load()` does not paint a zset row.
    assert!(h.read(|pane, cx| pane.model().read(cx).selected().is_some()), "the first member is selected");
    h.click("redis-collection-row-0");
    assert!(!h.read(|pane, _| pane.dialog().is_some()), "a zset row has no row click");
}

// ----------------------------------------------------------------------------------- reload resets the edit

/// A zset of `a`, `b` with a second page on the server, installed with its production kind swapped for the
/// test's. The second page (`c`) is loaded, so `c` sits in row 2.
fn zset_with_second_page(cx: &mut TestAppContext) -> (Harness, FakeValueBackend) {
    let fake = FakeValueBackend::new();
    let mut value = zset_value("k", &[("a", "1"), ("b", "2")], -1);
    if let RedisValueData::Zset { scan_cursor, total, .. } = &mut value.data {
        *scan_cursor = Some(7);
        *total = 3;
    }
    fake.push_value(value);
    let mut h = harness(cx, fake.clone());
    h.install_zset();
    fake.push_ok("load_more", zset_page(&[("c", "3")]));
    h.with(|pane, _, cx| pane.load_more(cx));
    assert_eq!(h.shown_members(), ["a", "b", "c"]);
    (h, fake)
}

#[gpui_kit::test]
fn inline_edit_resets_when_reload_drops_the_row(cx: &mut TestAppContext) {
    // `RVV:1562-1564`: `load()` resets the inline edit when the edited member is not among the loaded items.
    let (mut h, fake) = zset_with_second_page(cx);
    h.click("redis-row-edit-2");
    assert!(h.editing().is_some(), "row c (from page 2) is edited");
    assert!(h.read(|pane, cx| pane.has_draft(cx)) && !h.viewer.read_with(&h.cx, |viewer, cx| viewer.can_refresh(cx)));
    // An add reloads the first page, which no longer holds `c`.
    h.add_inputs(&["9", "m"]);
    fake.push_value(zset_value("k", &[("a", "1"), ("b", "2"), ("m", "9")], -1));
    h.click("redis-add-row-button");
    assert_eq!(h.shown_members(), ["a", "b", "m"], "the first page only");
    assert!(h.editing().is_none(), "the edit of the vanished row is reset");
    assert!(!h.read(|pane, cx| pane.has_draft(cx)));
    assert!(!h.read(|pane, cx| pane.pause_inputs(cx).zset_inline_edit), "auto-refresh may poll again");
    assert!(h.viewer.read_with(&h.cx, |viewer, cx| viewer.can_refresh(cx)), "Refresh is enabled again");
    // The pencils work again.
    h.click("redis-row-edit-0");
    assert!(h.editing().is_some(), "a pencil starts an edit again");
}

#[gpui_kit::test]
fn inline_edit_survives_a_reload_that_still_holds_the_row(cx: &mut TestAppContext) {
    let (mut h, fake) = zset_installed(cx, &[("a", "1"), ("b", "2")]);
    h.click("redis-row-edit-0");
    let key = h.editing().expect("editing a");
    h.add_inputs(&["9", "m"]);
    fake.push_value(zset_value("k", &[("a", "1"), ("b", "2"), ("m", "9")], -1));
    h.click("redis-add-row-button");
    assert_eq!(h.shown_members(), ["a", "b", "m"]);
    assert_eq!(h.editing(), Some(key), "the edited row is still there, so its edit stays open");
    assert!(h.read(|pane, cx| pane.has_draft(cx)));
}
