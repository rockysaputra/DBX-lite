//! P5.3 Task 7: the Stream data tab of the Redis value viewer over `FakeValueBackend` and the real viewer.
//! Answers are immediate or held on a oneshot channel; no sleeps.
//!
//! Vue: `RedisValueViewer.vue:114-117,663-670,808-875,1743,1830,2171-2178,3242-3315`,
//! `RedisValueViewer.streamMonitoring.spec.ts:192-218`.

#[path = "common/redis_value_fake.rs"]
mod redis_value_fake;

use std::cell::RefCell;
use std::rc::Rc;

use dbx_app::redis::{RedisStreamEntry, RedisStreamField, RedisStreamPage, RedisValue, RedisValueData};
use dbx_gpui::connection_dialog::overlay::OverlayHost;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::value::backend::{Clock, RedisValueBackend};
use dbx_gpui::redis::value::collection::member_model::MemberContext;
use dbx_gpui::redis::value::collection::state::MemberKey;
use dbx_gpui::redis::value::stream::StreamPane;
use dbx_gpui::redis::value::viewer::{LoadOptions, RedisValueViewer, ValueViewerEvent, ValueViewerProps};
use dbx_gpui::theme::DbxTheme;
use gpui_kit::prelude::*;
use gpui_kit::{div, px, size, App, Context, Entity, Render, Subscription, TestAppContext, VisualTestContext, Window};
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
    let mut h = Harness { viewer, cx, events, _subscription: subscription.borrow_mut().take().unwrap() };
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..6 {
            self.cx.run_until_parked();
        }
    }

    fn pane(&mut self) -> Entity<StreamPane> {
        let view = self.viewer.read_with(&self.cx, |viewer, _| viewer.body_view()).expect("a body is installed");
        view.downcast::<StreamPane>().ok().expect("the body is a stream pane")
    }

    fn with<R>(&mut self, f: impl FnOnce(&mut StreamPane, &mut Window, &mut Context<StreamPane>) -> R) -> R {
        let pane = self.pane();
        let result = self.cx.update(|window, cx| pane.update(cx, |pane, cx| f(pane, window, cx)));
        self.settle();
        result
    }

    fn read<R>(&mut self, f: impl FnOnce(&StreamPane, &App) -> R) -> R {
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

    fn drawn(&mut self, selector: &str) -> bool {
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        self.cx.debug_bounds(selector).is_some()
    }

    fn bounds(&mut self, selector: &str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"))
    }

    fn ids(&mut self) -> Vec<String> {
        self.read(|pane, _| pane.entries().iter().map(|entry| entry.id.clone()).collect())
    }

    fn cursor(&mut self) -> Option<String> {
        self.read(|pane, _| pane.next_cursor().map(str::to_owned))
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

    fn clipboard(&mut self) -> Option<String> {
        self.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn reload(&mut self) {
        self.viewer_with(|viewer, window, cx| viewer.reload(LoadOptions::default(), window, cx));
    }
}

// ----------------------------------------------------------------------------------------------- builders

fn entry(id: &str, fields: &[(&str, &str)]) -> RedisStreamEntry {
    RedisStreamEntry {
        id: id.into(),
        fields: fields.iter().map(|(f, v)| RedisStreamField { field: (*f).into(), value: (*v).into() }).collect(),
    }
}

fn stream(entries: Vec<RedisStreamEntry>, next_cursor: Option<&str>) -> RedisValue {
    let total = Some(entries.len() as u64);
    RedisValue {
        key_display: "k".into(),
        key_raw: b64("k"),
        ttl: -1,
        redis_type: "stream".into(),
        data: RedisValueData::Stream { entries, total, next_cursor: next_cursor.map(str::to_owned) },
    }
}

fn page(entries: Vec<RedisStreamEntry>, next_cursor: Option<&str>) -> RedisStreamPage {
    RedisStreamPage { entries, next_cursor: next_cursor.map(str::to_owned) }
}

fn two_entries(cursor: Option<&str>) -> RedisValue {
    stream(vec![entry("1-0", &[("name", "ada"), ("age", "36")]), entry("2-0", &[("name", "bob")])], cursor)
}

fn with_stream(value: RedisValue) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(value);
    fake
}

fn many(count: usize) -> RedisValue {
    stream((0..count).map(|i| entry(&format!("{i}-0"), &[("f", "v")])).collect(), None)
}

// ----------------------------------------------------------------------------------------------- tests

#[gpui_kit::test]
fn first_page_and_cursor_from_value(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_stream(two_entries(Some("2-1"))));
    assert_eq!(h.ids(), vec!["1-0", "2-0"]);
    assert_eq!(h.cursor().as_deref(), Some("2-1"));
    assert!(h.drawn("redis-stream-entry-0") && h.drawn("redis-stream-entry-1"));
    assert!(h.drawn("redis-stream-more"), "a cursor shows the load more button");
    let mut h = harness(cx, with_stream(two_entries(None)));
    assert_eq!(h.cursor(), None);
    assert!(!h.drawn("redis-stream-more"));
}

#[gpui_kit::test]
fn load_more_appends_from_cursor(cx: &mut TestAppContext) {
    // `streamMonitoring.spec.ts:192-206`.
    let fake = with_stream(two_entries(Some("2-1")));
    let mut h = harness(cx, fake.clone());
    fake.push_ok("stream_entries", page(vec![entry("3-0", &[("name", "cy")])], Some("3-1")));
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    let calls = fake.calls_of("stream_entries");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].args, vec![b64("k"), "2-1".to_string()]);
    assert_eq!(h.ids(), vec!["1-0", "2-0", "3-0"]);
    assert_eq!(h.cursor().as_deref(), Some("3-1"));
    assert!(!h.read(|pane, _| pane.is_loading_more()));
    assert_eq!(h.read(|pane, _| pane.list_state().item_count()), 3);
    // The viewer's copy data follows the loaded entries.
    assert_eq!(h.viewer.read_with(&h.cx, |viewer, _| viewer.stream_entries().len()), 3);
    // The last page has no cursor: the button goes away.
    fake.push_ok("stream_entries", page(vec![], None));
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    assert_eq!(h.cursor(), None);
    assert!(!h.drawn("redis-stream-more"));
}

#[gpui_kit::test]
fn load_more_ignored_without_cursor_or_while_loading(cx: &mut TestAppContext) {
    // No cursor: no call (`RVV:858`).
    let fake = with_stream(two_entries(None));
    let mut h = harness(cx, fake.clone());
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    assert_eq!(fake.count("stream_entries"), 0);
    // Already loading more: a second request is ignored.
    let fake = with_stream(two_entries(Some("c")));
    let mut h = harness(cx, fake.clone());
    let release = fake.defer::<RedisStreamPage>("stream_entries");
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    assert!(h.read(|pane, _| pane.is_loading_more()));
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    assert_eq!(fake.count("stream_entries"), 1);
    release.send(Ok(page(vec![entry("3-0", &[("a", "b")])], None))).ok();
    h.settle();
    assert_eq!(h.ids().len(), 3);
    // The viewer is loading (a foreground reload in flight): ignored too.
    let fake = with_stream(two_entries(Some("c")));
    let mut h = harness(cx, fake.clone());
    let reload = fake.defer_value();
    h.reload();
    assert!(h.viewer.read_with(&h.cx, |viewer, _| viewer.is_loading()));
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    assert_eq!(fake.count("stream_entries"), 0);
    reload.send(Ok(two_entries(Some("c")))).ok();
}

#[gpui_kit::test]
fn late_stream_page_is_dropped_after_reload(cx: &mut TestAppContext) {
    let fake = with_stream(two_entries(Some("2-1")));
    let mut h = harness(cx, fake.clone());
    let late = fake.defer::<RedisStreamPage>("stream_entries");
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    let gen_before = h.read(|pane, _| pane.stream_gen());
    fake.push_value(stream(vec![entry("9-0", &[("n", "new")])], Some("9-1")));
    h.reload();
    assert!(h.read(|pane, _| pane.stream_gen()) > gen_before, "a reload bumps stream_gen");
    assert_eq!(h.ids(), vec!["9-0"]);
    late.send(Ok(page(vec![entry("3-0", &[("x", "y")])], Some("3-1")))).ok();
    h.settle();
    assert_eq!(h.ids(), vec!["9-0"], "the late page writes nothing");
    assert_eq!(h.cursor().as_deref(), Some("9-1"));
    assert!(h.toasts().is_empty());
    assert!(!h.read(|pane, _| pane.is_loading_more()));
}

#[gpui_kit::test]
fn late_stream_page_is_dropped_after_a_reload_moved_the_cursor(cx: &mut TestAppContext) {
    // `RVV:865`: the page applies only while the cursor it was read from is still the cursor. The generation
    // stands for that check: a reload (the only way the cursor moves besides this page) bumps it.
    let fake = with_stream(two_entries(Some("2-1")));
    let mut h = harness(cx, fake.clone());
    let late = fake.defer::<RedisStreamPage>("stream_entries");
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    fake.push_value(two_entries(Some("other")));
    h.reload();
    assert_eq!(h.cursor().as_deref(), Some("other"));
    late.send(Ok(page(vec![entry("3-0", &[("x", "y")])], None))).ok();
    h.settle();
    assert_eq!(h.ids(), vec!["1-0", "2-0"]);
    assert_eq!(h.cursor().as_deref(), Some("other"), "the cursor is the reloaded one");
}

#[gpui_kit::test]
fn load_more_error_toasts_3000(cx: &mut TestAppContext) {
    let fake = with_stream(two_entries(Some("2-1")));
    let mut h = harness(cx, fake.clone());
    fake.push_err::<RedisStreamPage>("stream_entries", "boom");
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    assert_eq!(h.toasts(), vec![("boom".to_string(), 3000)]);
    assert_eq!(h.ids().len(), 2);
    assert_eq!(h.cursor().as_deref(), Some("2-1"), "the cursor stays so Load more can be retried");
    assert!(!h.read(|pane, _| pane.is_loading_more()));
}

#[gpui_kit::test]
fn consumer_groups_tab_is_drawn_disabled(cx: &mut TestAppContext) {
    // R10: the tab strip is `h-9`, the second tab is drawn and does nothing.
    let mut h = harness(cx, with_stream(two_entries(None)));
    assert!(h.drawn("redis-stream-tab-data"));
    let groups = h.bounds("redis-stream-tab-groups");
    assert!(f32::from(groups.size.width) > 20. && f32::from(groups.size.height) > 20.);
    let tabs = h.bounds("redis-stream-tabs");
    assert!((f32::from(tabs.size.height) - 36.).abs() < 0.6, "{tabs:?}");
    h.cx.simulate_click(groups.center(), gpui_kit::Modifiers::none());
    h.settle();
    assert!(h.drawn("redis-stream-entry-0"), "the entries stay on screen");
    assert_eq!(h.read(|pane, _| pane.entries().len()), 2);
}

#[gpui_kit::test]
fn entry_height_follows_field_count(cx: &mut TestAppContext) {
    let fake = with_stream(stream(vec![entry("1-0", &[("a", "1")]), entry("2-0", &[("b", "2")])], None));
    let mut h = harness(cx, fake.clone());
    let before = h.bounds("redis-stream-entry-0");
    let second_before = h.bounds("redis-stream-entry-1");
    let fields: Vec<(String, String)> = (0..8).map(|i| (format!("f{i}"), "v".to_string())).collect();
    let fields: Vec<(&str, &str)> = fields.iter().map(|(f, v)| (f.as_str(), v.as_str())).collect();
    fake.push_value(stream(vec![entry("1-0", &fields), entry("2-0", &[("b", "2")])], None));
    h.reload();
    let after = h.bounds("redis-stream-entry-0");
    assert!(after.size.height > before.size.height + gpui_kit::px(20.), "{before:?} -> {after:?}");
    let second_after = h.bounds("redis-stream-entry-1");
    assert!(second_after.origin.y > second_before.origin.y, "the next entry moved down");
}

#[gpui_kit::test]
fn selecting_a_field_opens_member_dialog_read_only(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_stream(two_entries(None)));
    h.with(|pane, window, cx| pane.view_field(0, 1, window, cx));
    let (title, key, context, can_edit, open) = h.read(|pane, cx| {
        let model = pane.model().read(cx);
        let selected = model.selected().expect("selected").clone();
        (selected.title.to_string(), selected.key, selected.context, model.can_edit(), pane.dialog().is_some())
    });
    assert_eq!(title, "age");
    assert_eq!(key, Some(MemberKey::Stream("1-0".into(), 1)));
    assert_eq!(context, MemberContext::Stream { field: "age".into() });
    assert!(!can_edit, "stream fields are not editable");
    assert!(open, "the member dialog is open");
    assert!(h.read(|pane, cx| pane.pause_inputs(cx).member_dialog), "an open dialog pauses auto-refresh");
    // The dialog is a viewer: no edit button.
    assert!(h.drawn("member-dialog"));
    assert!(!h.drawn("member-edit"));
}

#[gpui_kit::test]
fn a_click_on_a_field_row_opens_the_dialog(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_stream(two_entries(None)));
    let row = h.bounds("redis-stream-field-0-0");
    h.cx.simulate_click(gpui_kit::point(row.origin.x + gpui_kit::px(40.), row.center().y), gpui_kit::Modifiers::none());
    h.settle();
    assert!(h.read(|pane, _| pane.dialog().is_some()));
    assert_eq!(h.read(|pane, cx| pane.model().read(cx).selected().map(|s| s.title.to_string())), Some("name".into()));
}

#[gpui_kit::test]
fn copy_field_writes_the_value_and_toasts(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_stream(two_entries(None)));
    h.with(|pane, _, cx| pane.copy_field(0, 0, cx));
    assert_eq!(h.clipboard().as_deref(), Some("ada"));
    assert_eq!(h.toasts(), vec![("Copied".to_string(), 2000)]);
}

#[gpui_kit::test]
fn stream_copy_value_and_insert_statement_use_loaded_entries(cx: &mut TestAppContext) {
    // `RVV:1743`, `:1824-1828`: one `XADD key * f v ...` per loaded entry.
    let fake = with_stream(two_entries(Some("2-1")));
    let mut h = harness(cx, fake.clone());
    fake.push_ok("stream_entries", page(vec![entry("3-0", &[("name", "cy")])], None));
    h.with(|pane, _, cx| pane.load_more_entries(cx));
    h.viewer_with(|viewer, _, cx| viewer.copy_value(cx));
    let copied = h.clipboard().expect("copied");
    for id in ["1-0", "2-0", "3-0"] {
        assert!(copied.contains(id), "{id} in {copied}");
    }
    h.viewer_with(|viewer, _, cx| viewer.copy_insert_statement(cx));
    let statements = h.clipboard().expect("copied");
    let adds: Vec<&str> = statements.lines().filter(|line| line.starts_with("XADD")).collect();
    assert_eq!(adds.len(), 3, "{statements}");
    assert!(adds[2].contains("cy"));
}

#[gpui_kit::test]
fn one_field_entry_is_content_height(cx: &mut TestAppContext) {
    // Controller ruling (Vue wins over the plan's 96): `vue-virtual-scroller`'s `minItemSize` only estimates an
    // unmeasured row, so a measured one is `py-2` + the id line + `mb-1` + one `py-0.5` field row, about 60 px at
    // rem 16, and it scales with the rem (1.25 at rem 20).
    let entries = || stream(vec![entry("1-0", &[("a", "1")]), entry("2-0", &[("b", "2"), ("c", "3")])], None);
    let mut h = harness(cx, with_stream(entries()));
    let one = h.bounds("redis-stream-entry-0");
    let two = h.bounds("redis-stream-entry-1");
    let (one, two) = (f32::from(one.size.height), f32::from(two.size.height));
    assert!((50. ..90.).contains(&one), "a one-field entry is about 60 px: {one}");
    assert!(two > one + 12. && two < 112., "a second field adds one field row: {one} {two}");
    let next = h.bounds("redis-stream-entry-1");
    let first = h.bounds("redis-stream-entry-0");
    assert!((f32::from(next.origin.y - first.origin.y) - one).abs() < 1.5, "rows stack at their measured height");
    let mut h = harness_scaled(cx, with_stream(entries()), 20.);
    let scaled = f32::from(h.bounds("redis-stream-entry-0").size.height);
    assert!((scaled / one - 1.25).abs() < 0.08, "the row scales with the rem: {one} -> {scaled}");
}

#[gpui_kit::test]
fn first_stream_field_is_selected_on_load(cx: &mut TestAppContext) {
    // `selectDefaultMember` (`RVV:2160-2165`): the first field of the first entry, dialog closed; a reload selects
    // the new first field again, and an empty stream clears the selection.
    let fake = with_stream(two_entries(None));
    let mut h = harness(cx, fake.clone());
    let selected = |h: &mut Harness, id: &str, field: usize| {
        h.read(|pane, cx| pane.model().read(cx).is_selected(&MemberKey::Stream(id.into(), field)))
    };
    assert!(selected(&mut h, "1-0", 0), "the first field is selected");
    assert!(!selected(&mut h, "1-0", 1) && !selected(&mut h, "2-0", 0));
    assert!(h.read(|pane, _| pane.dialog().is_none()), "selecting does not open the dialog");
    fake.push_value(stream(vec![entry("7-0", &[("z", "1")])], None));
    h.reload();
    assert!(selected(&mut h, "7-0", 0), "a reload selects the new first field");
    fake.push_value(stream(vec![], None));
    h.reload();
    assert!(h.read(|pane, cx| pane.model().read(cx).selected().is_none()), "no entry, no selection");
}

#[gpui_kit::test]
fn stream_row_actions_have_tooltips(cx: &mut TestAppContext) {
    // `:title="t('redis.viewMember')"`, `t('redis.copyMember')` (`RVV:3289-3299`).
    let mut h = harness(cx, with_stream(two_entries(None)));
    h.cx.update(|window, _| window.activate_window());
    let row = h.bounds("redis-stream-field-0-0");
    let right = row.origin.x + row.size.width;
    // Two 20 px buttons, 4 px apart, packed to the end of the 56 px action column: copy is last.
    for (offset, label) in [(34., "view"), (10., "copy")] {
        h.cx.simulate_mouse_move(gpui_kit::point(px(640.), px(790.)), None, gpui_kit::Modifiers::none());
        h.settle();
        let target = gpui_kit::point(right - px(offset), row.center().y);
        h.cx.simulate_mouse_move(target, None, gpui_kit::Modifiers::none());
        h.cx.executor().advance_clock(std::time::Duration::from_secs(2));
        h.settle();
        assert!(h.drawn(dbx_gpui::workspace::TOOLTIP_SELECTOR), "the {label} button has a tooltip");
    }
}

#[gpui_kit::test]
fn pane_has_a_non_zero_size(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_stream(two_entries(Some("c"))));
    for selector in ["redis-stream-pane", "redis-stream-tabs", "redis-stream-list", "redis-stream-more"] {
        let bounds = h.bounds(selector);
        assert!(f32::from(bounds.size.width) > 20. && f32::from(bounds.size.height) > 10., "{selector} {bounds:?}");
    }
    let list = h.bounds("redis-stream-list");
    assert!(f32::from(list.size.height) > 400., "the list stretches: {list:?}");
    let pane = h.bounds("redis-stream-pane");
    assert!((f32::from(pane.size.height) - f32::from(list.size.height) - 36. - 45.).abs() < 20.);
}

#[gpui_kit::test]
fn a_long_stream_builds_only_the_visible_rows(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_stream(many(500)));
    assert!(h.drawn("redis-stream-entry-0"));
    assert!(!h.drawn("redis-stream-entry-499"), "the list is virtual");
    let built = (0..500).filter(|ix| h.drawn(&format!("redis-stream-entry-{ix}"))).count();
    assert!(built > 3 && built < 40, "{built} rows built");
}

#[gpui_kit::test]
fn debug_output_redacts_entries(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_stream(stream(vec![entry("1-0", &[("secret-field", "secret-value")])], None)));
    let debug = h.read(|pane, cx| format!("{pane:?} {:?}", pane.model().read(cx)));
    assert!(!debug.contains("secret"), "{debug}");
}
