//! P5.3 Task 4: the collection frame of the Redis value viewer (paging, search, the member detail dialog) over
//! `FakeValueBackend` and the real viewer. Answers are immediate or held on a oneshot channel; no sleeps.
//!
//! Vue: `RedisValueViewer.vue:171-192,394-400,630-640,672-740,1096-1150,1610-1627,1873-1930,2186-2275,
//! 2971-3069,3573-3740`, `RedisValueViewer.collectionSearch.spec.ts:177-275`,
//! `RedisValueViewer.expiry.spec.ts:281-303`.

#[path = "common/redis_value_fake.rs"]
mod redis_value_fake;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_app::redis::{RedisCollectionPage, RedisListItem, RedisValue, RedisValueData};
use dbx_gpui::connection_dialog::overlay::OverlayHost;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::value::backend::{Clock, KeyRef, RedisValueBackend};
use dbx_gpui::redis::value::codec::Codec;
use dbx_gpui::redis::value::collection::frame::{
    blob_row_text, CollectionPane, CollectionRowKind, MemberSaver, RowCtx, SaveDone, ROW_PREVIEW_CHARS,
};
use dbx_gpui::redis::value::collection::member_dialog::MemberDialog;
use dbx_gpui::redis::value::collection::member_model::{MemberContext, MemberEdit};
use dbx_gpui::redis::value::collection::state::{item_identity, CollectionKind, Sort, SortDir};
use dbx_gpui::redis::value::find::FindHost;
use dbx_gpui::redis::value::viewer::{RedisValueViewer, ValueViewerEvent, ValueViewerProps};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::value_view::ValueView;
use futures::future::LocalBoxFuture;
use gpui_kit::prelude::*;
use gpui_kit::{
    div, point, px, size, App, Context, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Render,
    Subscription, TestAppContext, VisualTestContext, Window,
};
use redis_value_fake::*;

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
    _subscription: Subscription,
}

fn harness(cx: &mut TestAppContext, fake: FakeValueBackend) -> Harness {
    harness_scaled(cx, fake, 16.)
}

fn harness_scaled(cx: &mut TestAppContext, fake: FakeValueBackend, rem: f32) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
        gpui_kit::component::Theme::global_mut(cx).font_size = px(rem);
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
    let mut h = Harness { viewer, cx, fake, events, _subscription: subscription.borrow_mut().take().unwrap() };
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..6 {
            self.cx.run_until_parked();
        }
    }

    fn advance(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.settle();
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

    /// Runs `f` on the pane without letting the executors run afterwards.
    fn with_unsettled<R>(
        &mut self,
        f: impl FnOnce(&mut CollectionPane, &mut Window, &mut Context<CollectionPane>) -> R,
    ) -> R {
        let pane = self.pane();
        self.cx.update(|window, cx| pane.update(cx, |pane, cx| f(pane, window, cx)))
    }

    fn read<R>(&mut self, f: impl FnOnce(&CollectionPane, &App) -> R) -> R {
        let pane = self.pane();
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

    fn bounds(&mut self, selector: &str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"))
    }

    fn dialog(&mut self) -> Entity<MemberDialog> {
        self.read(|pane, _| pane.dialog().cloned()).expect("the dialog is open")
    }

    fn dialog_is_open(&mut self) -> bool {
        self.read(|pane, _| pane.dialog().is_some())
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

    fn load_more_calls(&self) -> Vec<Vec<String>> {
        self.fake.calls_of("load_more").into_iter().map(|call| call.args).collect()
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

    fn selected_title(&mut self) -> Option<String> {
        self.read(|pane, cx| pane.model().read(cx).selected().map(|selected| selected.title.to_string()))
    }
}

// ----------------------------------------------------------------------------------------------- builders

fn with_cursor(mut value: RedisValue, cursor: Option<u64>, total: u64) -> RedisValue {
    match &mut value.data {
        RedisValueData::List { scan_cursor, total: t, .. }
        | RedisValueData::Set { scan_cursor, total: t, .. }
        | RedisValueData::Hash { scan_cursor, total: t, .. }
        | RedisValueData::Zset { scan_cursor, total: t, .. } => {
            *scan_cursor = cursor;
            *t = total;
        }
        _ => panic!("not a collection"),
    }
    value
}

fn list_page(items: &[&str], first_index: u64, cursor: Option<u64>) -> RedisCollectionPage {
    RedisCollectionPage::List {
        items: items
            .iter()
            .enumerate()
            .map(|(i, text)| RedisListItem { index: first_index + i as u64, value: blob(text) })
            .collect(),
        scan_cursor: cursor,
    }
}

fn zset_page_with_cursor(members: &[(&str, &str)], cursor: Option<u64>) -> RedisCollectionPage {
    match zset_page(members) {
        RedisCollectionPage::Zset { items, .. } => RedisCollectionPage::Zset { items, scan_cursor: cursor },
        other => other,
    }
}

fn zset() -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(zset_value("k", &[("2314099896:11842851748888", "1"), ("alpha", "3")], -1));
    fake
}

fn list(items: &[&str]) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(list_value("k", items, items.len() as u64, -1));
    fake
}

fn big_list(n: usize, total: u64, cursor: Option<u64>) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    let texts: Vec<String> = (0..n).map(|i| format!("v{i}")).collect();
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    fake.push_value(with_cursor(list_value("k", &refs, total, -1), cursor, total));
    fake
}

fn row_texts(h: &mut Harness) -> Vec<String> {
    h.read(|pane, _| pane.previews().iter().map(|p| p.primary.to_string()).collect())
}

// ------------------------------------------------------------------------------------------ search box

#[gpui_kit::test]
fn search_box_offered_for_all_four_kinds(cx: &mut TestAppContext) {
    let make = |value: RedisValue| {
        let fake = FakeValueBackend::new();
        fake.push_value(value);
        fake
    };
    let cases = [
        (list_value("k", &["a"], 1, -1), CollectionKind::List, "Search items"),
        (set_value("k", &["a"], -1), CollectionKind::Set, "Search members"),
        (hash_value("k", &[("f", "v")], -1), CollectionKind::Hash, "Search fields and values"),
        (zset_value("k", &[("m", "1")], -1), CollectionKind::Zset, "Search members"),
    ];
    for (value, kind, placeholder) in cases {
        let mut h = harness(cx, make(value));
        assert!(h.drawn("redis-collection-search"), "{kind:?}");
        assert_eq!(h.read(|pane, _| pane.kind()), kind);
        let shown = h.cx.update(|_, cx| dbx_gpui::i18n::t(cx, kind.search_placeholder_key()).to_string());
        assert_eq!(shown, placeholder, "{kind:?}");
    }
}

#[gpui_kit::test]
fn search_filters_server_side_and_keeps_sort_direction(cx: &mut TestAppContext) {
    let fake = zset();
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", zset_page(&[("2314101855:22903060973580", "2")]));
    h.with(|pane, window, cx| pane.type_query("22903060", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    let calls = h.load_more_calls();
    assert_eq!(calls.last().unwrap()[1..], ["zset", "0", "200", "22903060", "asc"].map(String::from));
    assert_eq!(row_texts(&mut h), vec!["2314101855:22903060973580"]);
    // A descending zset keeps its direction in the search.
    h.with(|pane, _, cx| pane.set_sort(Sort { zset_dir: SortDir::Desc, ..Sort::default() }, cx));
    fake.push_ok("load_more", zset_page(&[("alpha", "3")]));
    h.with(|pane, _, cx| pane.run_search(cx));
    assert_eq!(h.load_more_calls().last().unwrap()[5], "desc");
}

#[gpui_kit::test]
fn search_debounce_400ms_and_enter_is_immediate(cx: &mut TestAppContext) {
    let fake = list(&["a", "b"]);
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", list_page(&["a"], 0, None));
    fake.push_ok("load_more", list_page(&["b"], 1, None));
    h.with(|pane, window, cx| pane.type_query("a", window, cx));
    assert_eq!(h.fake.count("load_more"), 0, "typing does not search yet");
    h.advance(399);
    assert_eq!(h.fake.count("load_more"), 0, "399 ms is early");
    h.advance(1);
    assert_eq!(h.fake.count("load_more"), 1, "400 ms searches");
    // Enter searches now and cancels the debounce a later key started.
    h.with(|pane, window, cx| pane.type_query("b", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    assert_eq!(h.fake.count("load_more"), 2, "Enter is immediate");
    h.advance(1000);
    assert_eq!(h.fake.count("load_more"), 2, "the cancelled debounce never fires");
}

#[gpui_kit::test]
fn escape_clears_and_searches_empty(cx: &mut TestAppContext) {
    let fake = list(&["a", "b"]);
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", list_page(&["a"], 0, None));
    h.with(|pane, window, cx| pane.type_query("a", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    fake.push_ok("load_more", list_page(&["a", "b"], 0, None));
    h.with(|pane, window, cx| pane.search_escape(window, cx));
    let last = h.load_more_calls().last().unwrap().clone();
    assert_eq!(last[4], "", "no filter");
    assert_eq!(h.read(|pane, _| pane.query().to_string()), "");
    assert_eq!(h.read(|pane, cx| pane.search_input().read(cx).value().to_string()), "");
    assert_eq!(h.read(|pane, _| pane.state().active_filter().map(str::to_owned)), None);
    assert_eq!(h.read(|pane, _| pane.state().len()), 2);
}

#[gpui_kit::test]
fn count_label_follows_the_search(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(with_cursor(list_value("k", &["a", "b"], 100, -1), Some(5), 100));
    let mut h = harness(cx, fake.clone());
    assert_eq!(h.read(|pane, _| pane.state().count_label_args().total), Some(100));
    fake.push_ok("load_more", list_page(&["a"], 0, None));
    h.with(|pane, window, cx| pane.type_query("a", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    assert_eq!(h.read(|pane, _| pane.state().count_label_args().total), None);
}

// ------------------------------------------------------------------------------------------------ paging

#[gpui_kit::test]
fn load_more_carries_active_filter(cx: &mut TestAppContext) {
    let fake = zset();
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", zset_page_with_cursor(&[("2314101855:22903060973580", "2")], Some(200)));
    h.with(|pane, window, cx| pane.type_query("22903060", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    fake.push_ok("load_more", zset_page_with_cursor(&[], None));
    h.with(|pane, _, cx| pane.load_more(cx));
    let last = h.load_more_calls().last().unwrap().clone();
    assert_eq!(last[1..], ["zset", "200", "200", "22903060", "asc"].map(String::from));
    assert!(!h.read(|pane, _| pane.state().has_more()), "the cursor moved on");
}

#[gpui_kit::test]
fn load_more_footer_hidden_without_cursor(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["a"]));
    assert!(!h.drawn("redis-collection-load-more"));
    let mut h = harness(cx, big_list(2, 9, Some(7)));
    assert!(h.drawn("redis-collection-load-more"));
}

#[gpui_kit::test]
fn load_more_appends_and_takes_the_new_cursor(cx: &mut TestAppContext) {
    let fake = big_list(2, 9, Some(7));
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", list_page(&["x", "y"], 2, Some(0)));
    h.with(|pane, _, cx| pane.load_more(cx));
    assert_eq!(h.load_more_calls().last().unwrap()[1..], ["list", "7", "200", "", ""].map(String::from));
    assert_eq!(row_texts(&mut h), vec!["v0", "v1", "x", "y"]);
    assert!(!h.read(|pane, _| pane.state().has_more()), "cursor 0 ends the paging");
    assert!(!h.drawn("redis-collection-load-more"));
}

#[gpui_kit::test]
fn load_more_runs_once_at_a_time_and_not_while_searching(cx: &mut TestAppContext) {
    let fake = big_list(2, 9, Some(7));
    let mut h = harness(cx, fake.clone());
    let answer = fake.defer::<RedisCollectionPage>("load_more");
    h.with(|pane, _, cx| pane.load_more(cx));
    h.with(|pane, _, cx| pane.load_more(cx));
    assert_eq!(h.fake.count("load_more"), 1, "not already loading");
    assert!(h.read(|pane, _| pane.is_loading_more()));
    answer.send(Ok(list_page(&["x"], 2, Some(8)))).ok();
    h.settle();
    assert!(!h.read(|pane, _| pane.is_loading_more()));
    // A search in flight blocks it.
    let search = fake.defer::<RedisCollectionPage>("load_more");
    h.with(|pane, _, cx| pane.run_search(cx));
    h.with(|pane, _, cx| pane.load_more(cx));
    assert_eq!(h.fake.count("load_more"), 2, "not while searching");
    search.send(Ok(list_page(&[], 0, None))).ok();
    h.settle();
}

#[gpui_kit::test]
fn late_search_page_is_dropped(cx: &mut TestAppContext) {
    let fake = list(&["a", "b"]);
    let mut h = harness(cx, fake.clone());
    let first = fake.defer::<RedisCollectionPage>("load_more");
    let second = fake.defer::<RedisCollectionPage>("load_more");
    h.with(|pane, window, cx| pane.type_query("first", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    h.with(|pane, window, cx| pane.type_query("second", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    second.send(Ok(list_page(&["second-hit"], 0, None))).ok();
    h.settle();
    first.send(Ok(list_page(&["first-hit"], 0, None))).ok();
    h.settle();
    assert_eq!(row_texts(&mut h), vec!["second-hit"], "the old page wrote nothing");
    assert_eq!(h.read(|pane, _| pane.state().active_filter().map(str::to_owned)), Some("second".into()));
    assert!(!h.read(|pane, _| pane.is_search_loading()));
}

#[gpui_kit::test]
fn search_result_of_wrong_kind_is_ignored(cx: &mut TestAppContext) {
    let fake = list(&["a", "b"]);
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", zset_page(&[("m", "1")]));
    h.with(|pane, window, cx| pane.type_query("m", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    assert_eq!(row_texts(&mut h), vec!["a", "b"], "a zset page does not replace list rows");
    assert_eq!(h.read(|pane, _| pane.state().active_filter().map(str::to_owned)), None);
    assert!(!h.read(|pane, _| pane.is_search_loading()));
}

#[gpui_kit::test]
fn search_clears_selected_member_unless_draft_retained(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    fake.push_value(hash_value("k", &[("f1", "v1"), ("f2", "v2")], -1));
    let mut h = harness(cx, fake.clone());
    assert!(h.selected_title().is_some(), "the first row is selected by default");
    fake.push_ok("load_more", RedisCollectionPage::Hash { items: vec![], scan_cursor: None });
    h.with(|pane, _, cx| pane.run_search(cx));
    assert_eq!(h.selected_title(), None, "a search clears the selection");
    // With a retained draft the selection stays.
    h.view_row(0);
    let _ = h;
    let fake = FakeValueBackend::new();
    fake.push_value(hash_value("k", &[("f1", "v1")], -1));
    let mut h = harness(cx, fake.clone());
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("changed", window, cx));
    fake.push_ok("load_more", RedisCollectionPage::Hash { items: vec![], scan_cursor: None });
    h.with(|pane, _, cx| pane.run_search(cx));
    assert!(h.selected_title().is_some(), "a retained draft keeps the member");
}

#[gpui_kit::test]
fn reload_preserving_search_reapplies_query(cx: &mut TestAppContext) {
    let fake = list(&["a", "b"]);
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", list_page(&["b"], 1, None));
    h.with(|pane, window, cx| pane.type_query("b", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    fake.push_value(list_value("k", &["a", "b", "c"], 3, -1));
    fake.push_ok("load_more", list_page(&["b"], 1, None));
    h.with(|pane, window, cx| pane.reload_preserving_search(window, cx));
    h.settle();
    assert_eq!(h.fake.count("get_value"), 2);
    let last = h.load_more_calls().last().unwrap().clone();
    assert_eq!(last[4], "b", "the previous query ran again");
    assert_eq!(h.read(|pane, _| pane.query().to_string()), "b");
    assert_eq!(row_texts(&mut h), vec!["b"]);
}

#[gpui_kit::test]
fn foreground_load_resets_search_box(cx: &mut TestAppContext) {
    let fake = list(&["a", "b"]);
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", list_page(&["b"], 1, None));
    h.with(|pane, window, cx| pane.type_query("b", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    assert_eq!(h.read(|pane, _| pane.state().active_filter().map(str::to_owned)), Some("b".into()));
    fake.push_value(list_value("k", &["a", "b"], 2, -1));
    h.viewer_with(|viewer, window, cx| viewer.reload(Default::default(), window, cx));
    h.settle();
    assert_eq!(h.read(|pane, _| pane.query().to_string()), "");
    assert_eq!(h.read(|pane, cx| pane.search_input().read(cx).value().to_string()), "");
    assert_eq!(h.read(|pane, _| pane.state().active_filter().map(str::to_owned)), None);
    assert_eq!(row_texts(&mut h), vec!["a", "b"]);
}

// ------------------------------------------------------------------------------------------ pause rule

#[gpui_kit::test]
fn auto_refresh_pauses_while_dialog_open_or_page_expanded(cx: &mut TestAppContext) {
    let fake = big_list(2, 9, Some(7));
    let mut h = harness(cx, fake.clone());
    let inputs = h.read(|pane, cx| pane.pause_inputs(cx));
    assert_eq!(inputs, Default::default(), "an idle pane pauses nothing");
    h.view_row(0);
    assert!(h.read(|pane, cx| pane.pause_inputs(cx)).member_dialog, "the dialog pauses polls");
    h.with_dialog(|dialog, window, cx| dialog.close(window, cx));
    assert!(!h.read(|pane, cx| pane.pause_inputs(cx)).member_dialog);
    fake.push_ok("load_more", list_page(&["x"], 2, Some(0)));
    h.with(|pane, _, cx| pane.load_more(cx));
    assert!(h.read(|pane, cx| pane.pause_inputs(cx)).expanded_past_first_page, "an expanded page pauses polls");
    assert!(h.viewer_with(|viewer, _, cx| viewer.pause_inputs(cx)).expanded_past_first_page);
    // A typed query and an active filter pause too.
    h.with(|pane, window, cx| pane.type_query("q", window, cx));
    assert!(h.read(|pane, cx| pane.pause_inputs(cx)).collection_query);
}

// --------------------------------------------------------------------------------------- big members

fn big_member(len: usize) -> String {
    "x".repeat(len)
}

#[gpui_kit::test]
fn member_over_256_kib_builds_detail_in_background(cx: &mut TestAppContext) {
    let text = big_member(300 * 1024);
    let fake = list(&[&text]);
    let mut h = harness(cx, fake.clone());
    h.cx.update(|window, cx| {
        let pane = h_pane(&h.viewer, cx);
        pane.update(cx, |pane, cx| pane.view_item(0, window, cx));
    });
    // No executor turn yet: the foreground only started the build.
    let loading = h.read(|pane, cx| pane.model().read(cx).is_detail_loading());
    assert!(loading, "the detail is still being built");
    h.settle();
    assert!(h.drawn("member-dialog"));
    let (loading, bytes) = h.read(|pane, cx| {
        let model = pane.model().read(cx);
        (model.is_detail_loading(), model.detail().map(|d| d.byte_count))
    });
    assert!(!loading);
    assert_eq!(bytes, Some(300 * 1024));
}

fn h_pane(viewer: &Entity<RedisValueViewer>, cx: &App) -> Entity<CollectionPane> {
    let view = viewer.read(cx).body_view().expect("body");
    view.downcast::<CollectionPane>().ok().expect("collection pane")
}

#[gpui_kit::test]
fn dialog_shows_loading_while_a_big_member_builds(cx: &mut TestAppContext) {
    let fake = list(&[&big_member(300 * 1024)]);
    let mut h = harness(cx, fake);
    h.cx.update(|window, cx| {
        let pane = h_pane(&h.viewer, cx);
        pane.update(cx, |pane, cx| pane.view_item(0, window, cx));
    });
    let loading = h.with_dialog(|dialog, _, _| dialog.is_loading());
    assert!(loading, "common.loading shows meanwhile");
}

#[gpui_kit::test]
fn huge_member_row_renders_bounded_preview(cx: &mut TestAppContext) {
    // A 10 MiB member: the row text is bounded, and the previews of a heavy page build in the background.
    let huge = big_member(10 * 1024 * 1024);
    let mut h = harness(cx, list(&["first"]));
    let value = Arc::new(list_value("k", &[&huge, "small"], 2, -1));
    // Applying the page on the foreground only starts the previews: they are pending, the rows are blank.
    let pending = h.with_unsettled(|pane, window, cx| {
        pane.apply_value(&value, window, cx);
        (pane.preview_pending(), pane.previews()[0].primary.len())
    });
    assert_eq!(pending, (true, 0), "no preview is built inline for a heavy page");
    h.settle();
    let previews = h.read(|pane, _| pane.previews().iter().map(|p| p.primary.to_string()).collect::<Vec<_>>());
    assert!(!h.read(|pane, _| pane.preview_pending()));
    assert!(previews[0].chars().count() <= ROW_PREVIEW_CHARS + 1, "bounded: {}", previews[0].chars().count());
    assert!(previews[0].contains('\u{2026}'), "the bound shows an ellipsis");
    assert_eq!(previews[1], "small");
    assert!(blob_row_text(&blob(&huge)).chars().count() <= ROW_PREVIEW_CHARS + 1);
}

// --------------------------------------------------------------------------------------------- dialog

#[gpui_kit::test]
fn dialog_opens_with_codec_and_view_rows(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["first", "second"]));
    h.view_row(1);
    assert!(h.drawn("member-dialog"));
    assert!(h.drawn("member-codec-row"), "the codec row");
    assert!(h.drawn("value-switcher"), "the view row");
    assert!(h.drawn("member-dialog-footer"));
    assert!(h.drawn("member-edit"), "an editable UTF-8 member offers Edit");
    assert!(h.drawn("member-copy"));
    assert_eq!(h.selected_title().as_deref(), Some("#1"));
    let text = h.with_dialog(|dialog, _, _| dialog.shown_text().map(str::to_owned));
    assert_eq!(text.as_deref(), Some("second"));
    let badge = h.drawn("member-format-badge");
    assert!(badge, "the format badge shows");
    // The Gzip badge only shows for gzip bytes.
    assert!(!h.drawn("member-gzip-badge"));
}

#[gpui_kit::test]
fn dialog_has_a_non_zero_size(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["first"]));
    h.view_row(0);
    let dialog = h.bounds("member-dialog");
    assert!(f32::from(dialog.size.width) > 600. && f32::from(dialog.size.height) > 400., "{dialog:?}");
    assert!(f32::from(dialog.size.width) <= 960. + 1.);
    assert!(f32::from(dialog.size.height) <= 760. + 1.);
    for selector in ["member-dialog-header", "member-codec-row", "value-switcher", "member-dialog-footer"] {
        let bounds = h.bounds(selector);
        assert!(f32::from(bounds.size.height) > 10., "{selector}");
    }
    let surface = h.bounds("member-utf8-viewer");
    assert!(f32::from(surface.size.height) > 150., "the surface fills the body: {surface:?}");
    // The editor itself, two wrappers deeper, has a size too (the Build 4 zero-height shape).
    let editor = h.bounds("json-editor-surface");
    assert!(
        f32::from(editor.size.height) > 100. && f32::from(editor.size.width) > 300.,
        "the editor is drawn: {editor:?}"
    );
}

#[gpui_kit::test]
fn dialog_close_keeps_retained_draft(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["first", "second"]));
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("edited", window, cx));
    assert!(h.read(|pane, cx| pane.has_draft(cx)));
    h.with_dialog(|dialog, window, cx| dialog.close(window, cx));
    h.settle();
    assert!(!h.dialog_is_open());
    assert!(h.read(|pane, cx| pane.has_draft(cx)), "the draft outlives the dialog");
    assert!(!h.read(|pane, cx| pane.model().read(cx).is_editing()), "closing leaves edit mode");
    // Reopened on the same member, the draft is still there.
    h.view_row(0);
    assert!(h.drawn("member-dialog"));
    assert_eq!(h.read(|pane, cx| pane.model().read(cx).edit_value().to_owned()), "edited");
}

#[gpui_kit::test]
fn view_other_member_with_draft_reopens_dialog(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["first", "second"]));
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("edited", window, cx));
    h.with_dialog(|dialog, window, cx| dialog.close(window, cx));
    h.view_row(1);
    assert!(h.dialog_is_open(), "the dialog reopens");
    assert_eq!(h.selected_title().as_deref(), Some("#0"), "the selection stays on the drafted member");
    assert_eq!(h.read(|pane, cx| pane.model().read(cx).edit_value().to_owned()), "edited");
}

#[gpui_kit::test]
fn dialog_view_and_codec_buttons_change_the_surface(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&[r#"{"a":1}"#]));
    h.view_row(0);
    // A JSON member offers the JSON view.
    let view = h.read(|pane, cx| pane.model().read(cx).view());
    assert!(matches!(view, ValueView::Utf8 | ValueView::Json));
    h.with_dialog(|dialog, _, cx| {
        let model = dialog.model().clone();
        model.update(cx, |model, cx| model.set_view(ValueView::Hex, cx));
    });
    assert!(h.with_dialog(|dialog, _, _| dialog.shows_hex()));
    assert!(h.drawn("member-hex"));
    let hex = h.bounds("hex-viewer");
    assert!(f32::from(hex.size.height) > 50. && f32::from(hex.size.width) > 300., "the hex table is drawn: {hex:?}");
    h.with_dialog(|dialog, _, cx| {
        let model = dialog.model().clone();
        model.update(cx, |model, cx| model.set_view(ValueView::Utf8, cx));
        model.update(cx, |model, cx| model.set_codec(Codec::Base64, cx));
    });
    assert!(h.with_dialog(|dialog, _, _| dialog.shows_mismatch()), "plain text does not decode as base64");
    assert!(h.drawn("member-codec-mismatch"));
}

#[gpui_kit::test]
fn member_dialog_opens_from_blank_space_not_text_double_click(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["first", "second"]));
    h.view_row(1);
    let viewer = h.bounds("member-utf8-viewer");
    let text = h.bounds("member-utf8-text");
    let double_click = |h: &mut Harness, at: gpui_kit::Point<gpui_kit::Pixels>| {
        for count in [1, 2] {
            h.cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::none(),
                click_count: count,
                first_mouse: false,
            });
            h.cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::none(),
                click_count: count,
            });
        }
        h.settle();
    };
    // A double click on the text selects a word and never starts editing.
    double_click(&mut h, text.center());
    assert!(!h.read(|pane, cx| pane.model().read(cx).is_editing()), "the text keeps its double click");
    // The padding around it is blank space: it starts editing with the member's text.
    double_click(&mut h, point(viewer.origin.x + px(4.), viewer.origin.y + px(4.)));
    assert!(h.read(|pane, cx| pane.model().read(cx).is_editing()));
    assert!(h.with_dialog(|dialog, _, _| dialog.shows_editor()));
    assert_eq!(h.read(|pane, cx| pane.model().read(cx).edit_value().to_owned()), "second");
}

#[gpui_kit::test]
fn find_inside_dialog_selects_in_member_text(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["alpha beta gamma"]));
    h.view_row(0);
    assert!(h.with_dialog(|dialog, window, cx| dialog.open_find(window, cx)));
    assert!(h.drawn("redis-find-bar"), "the bar is inside the dialog");
    let bar = h.with_dialog(|dialog, _, _| dialog.find_overlay()).expect("the bar entity");
    let bar = bar.downcast::<dbx_gpui::redis::value::find::FindBar>().ok().expect("a find bar");
    h.cx.update(|window, cx| bar.update(cx, |bar, cx| bar.set_query("beta", window, cx)));
    h.settle();
    let selected = h.with_dialog(|dialog, _, cx| dialog.editor().read(cx).selected_range(cx));
    assert_eq!(selected, 6..10, "the match is selected in the member's text");
    assert!(h.read(|pane, cx| pane.pause_inputs(cx)).find_open);
}

// ---------------------------------------------------------------------------------------------- saving

struct ListSaver;

impl MemberSaver for ListSaver {
    fn save(
        &self,
        backend: &Rc<dyn RedisValueBackend>,
        key: &KeyRef,
        edit: &MemberEdit,
    ) -> LocalBoxFuture<'static, Result<SaveDone, String>> {
        let MemberContext::List { index, .. } = edit.context else { panic!("a list member") };
        let write = backend.list_set(key.clone(), index as i64, edit.value.clone());
        Box::pin(async move {
            write.await?;
            Ok(SaveDone { next: MemberContext::List { index, can_edit: true }, warning: None })
        })
    }
}

/// A list kind that saves, to drive the dialog's edit flow.
struct SavingRows(Rc<dyn CollectionRowKind>);

impl CollectionRowKind for SavingRows {
    fn header(&self, theme: &DbxTheme, cx: &mut Context<CollectionPane>) -> gpui_kit::AnyElement {
        self.0.header(theme, cx)
    }
    fn row(&self, ctx: &RowCtx<'_>, window: &mut Window, cx: &mut Context<CollectionPane>) -> gpui_kit::AnyElement {
        self.0.row(ctx, window, cx)
    }
    fn saver(&self) -> Option<Rc<dyn MemberSaver>> {
        Some(Rc::new(ListSaver))
    }
}

#[gpui_kit::test]
fn member_save_writes_reloads_and_restores_the_selection(cx: &mut TestAppContext) {
    let fake = list(&["first", "second"]);
    let mut h = harness(cx, fake.clone());
    h.with(|pane, window, cx| {
        let inner = dbx_gpui::redis::value::collection::default_rows::row_kind_for(CollectionKind::List);
        pane.set_row_kind(Rc::new(SavingRows(inner)), window, cx);
    });
    h.view_row(1);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("changed", window, cx));
    fake.push_value(list_value("k", &["first", "changed"], 2, -1));
    h.cx.update(|_, cx| {
        let model = h_pane(&h.viewer, cx).read(cx).model().clone();
        model.update(cx, |model, cx| model.request_save(cx));
    });
    h.settle();
    h.settle();
    let writes = h.fake.calls_of("list_set");
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].args[1..], ["1", "changed"].map(String::from));
    assert_eq!(h.fake.count("get_value"), 2, "the save reloads");
    assert_eq!(h.selected_title().as_deref(), Some("#1"), "the edited member is selected again");
    assert!(!h.read(|pane, cx| pane.model().read(cx).is_editing()));
    assert!(!h.read(|pane, cx| pane.has_draft(cx)), "the draft is gone after the save");
}

#[gpui_kit::test]
fn member_save_failure_keeps_the_draft(cx: &mut TestAppContext) {
    let fake = list(&["first"]);
    let mut h = harness(cx, fake.clone());
    h.with(|pane, window, cx| {
        let inner = dbx_gpui::redis::value::collection::default_rows::row_kind_for(CollectionKind::List);
        pane.set_row_kind(Rc::new(SavingRows(inner)), window, cx);
    });
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("changed", window, cx));
    fake.push_err::<()>("list_set", "WRONGTYPE");
    h.cx.update(|_, cx| {
        let model = h_pane(&h.viewer, cx).read(cx).model().clone();
        model.update(cx, |model, cx| model.request_save(cx));
    });
    h.settle();
    assert!(h.toasts().iter().any(|(text, ms)| text.contains("WRONGTYPE") && *ms == 3000));
    assert!(h.read(|pane, cx| pane.model().read(cx).is_editing()), "still editing");
    assert!(h.read(|pane, cx| pane.has_draft(cx)), "the draft is kept");
    assert!(!h.read(|pane, cx| pane.model().read(cx).is_saving()), "not stuck saving");
    assert_eq!(h.fake.count("get_value"), 1, "no reload after a failed write");
}

// ------------------------------------------------------------------------------------------------ view

#[gpui_kit::test]
fn pane_has_a_non_zero_size(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["a", "b", "c"]));
    let pane = h.bounds("redis-collection-pane");
    assert!(f32::from(pane.size.height) > 300., "{pane:?}");
    let list = h.bounds("redis-collection-list");
    assert!(f32::from(list.size.height) > 100., "the list box has a definite height: {list:?}");
    for selector in ["redis-collection-toolbar", "redis-collection-header", "redis-collection-count"] {
        assert!(f32::from(h.bounds(selector).size.height) > 8., "{selector}");
    }
    assert!(h.drawn("redis-collection-row-0") && h.drawn("redis-collection-row-2"), "rows are built");
    let search = h.bounds("redis-collection-search");
    assert!(f32::from(search.size.width) > 100. && f32::from(search.size.width) <= 240. + 1.);
}

#[gpui_kit::test]
fn rows_are_32_design_px(cx: &mut TestAppContext) {
    // At rem 20 px the design scale is 1.25: a row is 40 px.
    let mut h = harness_scaled(cx, list(&["a", "b"]), 20.);
    let row = h.bounds("redis-collection-row-0");
    assert!((f32::from(row.size.height) - 40.).abs() < 0.6, "{row:?}");
    let next = h.bounds("redis-collection-row-1");
    assert!((f32::from(next.origin.y - row.origin.y) - 40.).abs() < 0.6, "rows stack at 32 design px");
}

#[gpui_kit::test]
fn a_long_list_builds_only_the_visible_rows(cx: &mut TestAppContext) {
    let mut h = harness(cx, big_list(200, 200, None));
    assert!(h.drawn("redis-collection-row-0"));
    assert!(!h.drawn("redis-collection-row-199"), "the list is virtual");
    let built = (0..200)
        .filter(|ix| h.cx.debug_bounds(Box::leak(format!("redis-collection-row-{ix}").into_boxed_str())).is_some())
        .count();
    assert!(built > 5 && built < 60, "{built} rows built");
}

#[gpui_kit::test]
fn debug_output_redacts_members(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["secret-member-text"]));
    h.view_row(0);
    let pane_debug = h.read(|pane, _| format!("{pane:?} {:?}", pane.state()));
    let model_debug = h.read(|pane, cx| format!("{:?}", pane.model().read(cx)));
    assert!(!pane_debug.contains("secret"), "{pane_debug}");
    assert!(!model_debug.contains("secret"), "{model_debug}");
}

#[gpui_kit::test]
fn copy_member_writes_the_clipboard(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["first"]));
    h.with(|pane, _, cx| pane.copy_member(0, cx));
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("first"));
    assert!(h.toasts().iter().any(|(text, ms)| text == "Copied" && *ms == 2000));
}

#[gpui_kit::test]
fn real_keystrokes_drive_enter_and_escape(cx: &mut TestAppContext) {
    let fake = list(&["a", "b"]);
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", list_page(&["b"], 1, None));
    fake.push_ok("load_more", list_page(&["a", "b"], 0, None));
    h.cx.update(|window, cx| {
        window.activate_window();
        let input = h_pane(&h.viewer, cx).read(cx).search_input().clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    });
    h.settle();
    h.cx.simulate_input("b");
    h.settle();
    assert_eq!(h.fake.count("load_more"), 0, "typing waits for the debounce");
    h.cx.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(h.fake.count("load_more"), 1, "Enter searches now");
    assert_eq!(h.load_more_calls()[0][4], "b");
    h.cx.simulate_keystrokes("escape");
    h.settle();
    assert_eq!(h.fake.count("load_more"), 2, "Escape searches with no query");
    assert_eq!(h.load_more_calls()[1][4], "");
    assert_eq!(h.read(|pane, cx| pane.search_input().read(cx).value().to_string()), "");
}

// ---------------------------------------------------------------------------- review fixes (lane B)

/// Counts the bytes the current thread allocates, so a render can be bounded by what it copies. The harness
/// runs the foreground and the test executor on the test's own thread.
struct CountingAllocator;

thread_local! {
    static ALLOCATED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn allocated_now() -> usize {
    ALLOCATED.with(std::cell::Cell::get)
}

unsafe impl std::alloc::GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let _ = ALLOCATED.try_with(|total| total.set(total.get() + layout.size()));
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATED.try_with(|total| total.set(total.get() + new_size));
        unsafe { std::alloc::System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: CountingAllocator = CountingAllocator;

#[gpui_kit::test]
fn huge_set_and_zset_member_row_render_is_bounded(cx: &mut TestAppContext) {
    // Rule 3: a frame never copies, hashes or decodes a member. Each row's identity, its element id and its
    // text flag come with the page's previews (built once, in the background for a heavy page).
    const MIB: usize = 1024 * 1024;
    let huge = big_member(10 * MIB);
    let fakes = [
        {
            let fake = FakeValueBackend::new();
            fake.push_value(set_value("k", &[&huge, "small"], -1));
            fake
        },
        {
            let fake = FakeValueBackend::new();
            fake.push_value(zset_value("k", &[(&huge, "1"), ("small", "2")], -1));
            fake
        },
    ];
    for fake in fakes {
        let mut h = harness(cx, fake);
        // The page's flags came with its previews.
        let (flags, ids, pending) = h.read(|pane, _| {
            let flags: Vec<(bool, bool)> = pane.previews().iter().map(|p| (p.text_ok, p.key.is_some())).collect();
            let ids: Vec<usize> =
                pane.state().items().iter().enumerate().map(|(ix, item)| item_identity(item, ix).len()).collect();
            (flags, ids, pane.preview_pending())
        });
        assert!(!pending);
        assert_eq!(flags, [(true, true), (true, true)]);
        assert!(ids.iter().all(|len| *len < 32), "an element id never carries the member: {ids:?}");
        // The first member is selected by default, and its row paints from the preview's identity.
        assert!(h.read(|pane, cx| pane.model().read(cx).selected().is_some()));
        // Frames: the pane redraws without copying the 10 MiB member (it used to clone, format and decode it
        // for every visible row, about 35 MiB a frame).
        let before = allocated_now();
        for _ in 0..3 {
            h.cx.update(|window, _| window.refresh());
            h.settle();
        }
        let spent = allocated_now() - before;
        assert!(spent > 0, "the frames were drawn");
        assert!(spent < 12 * MIB, "three frames allocated {spent} bytes");
        assert!(h.drawn("redis-collection-row-0"));
    }
}

#[gpui_kit::test]
fn edit_and_save_wait_for_a_big_member_detail(cx: &mut TestAppContext) {
    // A member over 256 KiB builds its detail in the background. Until it lands there is no text to edit: Edit
    // does nothing, and Enter in the field input must not save `""` over the member (`saveMemberEdit` has no
    // "changed" check).
    let big = big_member(300 * 1024);
    let fake = FakeValueBackend::new();
    fake.push_value(hash_value("k", &[("f", big.as_str())], -1));
    let mut h = harness(cx, fake.clone());
    h.with_unsettled(|pane, window, cx| {
        pane.view_item(0, window, cx);
        let model = pane.model().clone();
        assert!(model.read(cx).is_detail_loading(), "the build has only started");
        model.update(cx, |model, cx| {
            model.start_edit(cx);
            model.set_field_edit("g", cx);
            model.request_save(cx);
        });
        assert!(!model.read(cx).is_editing(), "Edit waits for the text");
    });
    assert_eq!(fake.count("hash_field_update"), 0, "nothing was written");
    h.settle();
    assert_eq!(fake.count("hash_field_update"), 0, "and nothing is written once the text lands");
    assert!(!h.drawn("member-edit") || h.read(|pane, cx| !pane.model().read(cx).is_detail_loading()));
    // With the text in place Edit works, on the loaded text.
    h.read(|pane, cx| assert_eq!(pane.model().read(cx).detail().map(|d| d.byte_count), Some(300 * 1024)));
    h.with(|pane, _, cx| pane.model().update(cx, |model, cx| model.start_edit(cx)));
    let (editing, edit_len) = h.read(|pane, cx| {
        let model = pane.model().read(cx);
        (model.is_editing(), model.edit_value().len())
    });
    assert!(editing);
    assert_eq!(edit_len, 300 * 1024, "the draft starts from the member's text");
}

#[gpui_kit::test]
fn hash_title_is_the_field_on_a_heavy_page(cx: &mut TestAppContext) {
    // `formatValue(first.field)` (`RVV:2150-2153`): the title is the field, even while the page's previews are
    // still building in the background (a page over 256 KiB), and not the bounded row preview.
    let big = big_member(300 * 1024);
    let value = hash_value("k", &[("f", big.as_str())], -1);
    let fake = FakeValueBackend::new();
    fake.push_value(value.clone());
    let mut h = harness(cx, fake);
    assert_eq!(h.selected_title().as_deref(), Some("f"));
    let value = Arc::new(value);
    let title_while_pending = h.with_unsettled(|pane, window, cx| {
        pane.apply_value(&value, window, cx);
        assert!(pane.preview_pending(), "the previews have only started");
        pane.model().read(cx).selected().map(|selected| selected.title.to_string())
    });
    assert_eq!(title_while_pending.as_deref(), Some("f"), "never blank while the previews build");
    h.settle();
    assert_eq!(h.selected_title().as_deref(), Some("f"));
}

#[gpui_kit::test]
fn load_more_carries_the_filter_and_a_newer_search_drops_it(cx: &mut TestAppContext) {
    // `RVV:1610-1627`: Load more continues the active filter; a search that starts meanwhile owns the rows, so
    // the late page writes nothing and the loading flag still clears.
    let fake = big_list(2, 9, Some(7));
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", list_page(&["hit-1"], 0, Some(9)));
    h.with(|pane, window, cx| pane.type_query("hit", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    assert_eq!(h.read(|pane, _| pane.state().active_filter().map(str::to_owned)), Some("hit".into()));
    let more = fake.defer::<RedisCollectionPage>("load_more");
    h.with(|pane, _, cx| pane.load_more(cx));
    let carried = h.load_more_calls().last().unwrap().clone();
    assert_eq!(carried[1..], ["list", "9", "200", "hit", ""].map(String::from), "the active filter, from its cursor");
    assert!(h.read(|pane, _| pane.is_loading_more()));
    fake.push_ok("load_more", list_page(&["newer"], 0, None));
    h.with(|pane, window, cx| pane.type_query("newer", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    more.send(Ok(list_page(&["stale"], 2, Some(11)))).ok();
    h.settle();
    assert_eq!(row_texts(&mut h), vec!["newer"], "the late page wrote nothing");
    assert_eq!(h.read(|pane, _| pane.state().active_filter().map(str::to_owned)), Some("newer".into()));
    assert!(!h.read(|pane, _| pane.is_loading_more()), "the loading flag cleared");
}
