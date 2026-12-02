//! P5.3 Task 5: the hash (with field TTL), list and set editors of the collection frame, over `FakeValueBackend`
//! and the real viewer. Answers are immediate or held on a oneshot channel; no sleeps.
//!
//! Vue: `RedisValueViewer.vue:419-428,632-684,1869-1871,1930-1957,2049-2135,2186-2275,2382-2531,2971-3162,3562-3572`,
//! `RedisValueViewer.hashCopy.spec.ts:172-204`, `RedisValueViewer.expiry.spec.ts:281-303`,
//! `RedisValueViewer.redisJson.spec.ts:202-217`.

#[path = "common/redis_value_fake.rs"]
mod redis_value_fake;

use std::cell::RefCell;
use std::rc::Rc;

use dbx_app::redis::{RedisCollectionPage, RedisHashItem, RedisValue, RedisValueData};
use dbx_gpui::connection_dialog::overlay::{self, OverlayHost};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::expiry::ExpiryMode;
use dbx_gpui::redis::value::backend::{Clock, RedisValueBackend};
use dbx_gpui::redis::value::collection::add_row::AddRowBar;
use dbx_gpui::redis::value::collection::frame::CollectionPane;
use dbx_gpui::redis::value::collection::hash::{
    clamp_hash_field_width, sort_hash_items, toggle_hash_sort, HashRows, DEFAULT_FIELD_WIDTH,
};
use dbx_gpui::redis::value::collection::hash_ttl_dialog::HashTtlDialog;
use dbx_gpui::redis::value::collection::list::ListRows;
use dbx_gpui::redis::value::collection::member_dialog::MemberDialog;
use dbx_gpui::redis::value::collection::set::SetRows;
use dbx_gpui::redis::value::collection::state::{HashSortBy, Item, Sort, SortDir};
use dbx_gpui::redis::value::viewer::{RedisValueViewer, ValueViewerEvent, ValueViewerProps};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::danger_confirm::DangerConfirmDialog;
use dbx_gpui::widgets::value_view::ValueView;
use gpui_kit::prelude::*;
use gpui_kit::{
    div, point, px, size, App, Context, Entity, Modifiers, MouseButton, Render, Subscription, TestAppContext,
    VisualTestContext, Window,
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
    bar: Option<Entity<AddRowBar>>,
    hash_rows: Option<Rc<HashRows>>,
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
    let mut h = Harness {
        viewer,
        cx,
        fake,
        events,
        bar: None,
        hash_rows: None,
        _subscription: subscription.borrow_mut().take().unwrap(),
    };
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

    fn ttl_dialog(&mut self) -> Option<Entity<HashTtlDialog>> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<HashTtlDialog>().ok())
        })
    }

    fn with_ttl_dialog<R>(
        &mut self,
        f: impl FnOnce(&mut HashTtlDialog, &mut Window, &mut Context<HashTtlDialog>) -> R,
    ) -> R {
        let dialog = self.ttl_dialog().expect("the field TTL dialog is open");
        let result = self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| f(dialog, window, cx)));
        self.settle();
        result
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

    fn add_bar(&mut self) -> Entity<AddRowBar> {
        self.bar.clone().expect("a kind with an add bar is installed")
    }

    fn install_hash(&mut self) -> Rc<HashRows> {
        let rows = Rc::new(HashRows::new());
        let installed = rows.clone();
        self.with(move |pane, window, cx| pane.set_row_kind(installed, window, cx));
        self.bar = rows.add_bar();
        self.hash_rows = Some(rows.clone());
        rows
    }

    fn install_list(&mut self) {
        let rows = Rc::new(ListRows::new());
        let installed = rows.clone();
        self.with(move |pane, window, cx| pane.set_row_kind(installed, window, cx));
        self.bar = rows.add_bar();
    }

    fn install_set(&mut self) {
        let rows = Rc::new(SetRows::new());
        let installed = rows.clone();
        self.with(move |pane, window, cx| pane.set_row_kind(installed, window, cx));
        self.bar = rows.add_bar();
    }
}

// ----------------------------------------------------------------------------------------------- builders

fn hash_item(field: &str, value: &str, ttl: Option<i64>) -> RedisHashItem {
    RedisHashItem { field: blob(field), value: blob(value), field_ttl: ttl }
}

fn hash_with(items: Vec<RedisHashItem>) -> RedisValue {
    let total = items.len() as u64;
    RedisValue {
        key_display: "k".into(),
        key_raw: b64("k"),
        ttl: -1,
        redis_type: "hash".into(),
        data: RedisValueData::Hash { items, total, scan_cursor: None },
    }
}

fn hash_page(items: Vec<RedisHashItem>) -> RedisCollectionPage {
    RedisCollectionPage::Hash { items, scan_cursor: None }
}

fn hash(pairs: &[(&str, &str)]) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(hash_value("k", pairs, -1));
    fake
}

fn hash_ttl(items: Vec<RedisHashItem>) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(hash_with(items));
    fake
}

fn list(items: &[&str]) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(list_value("k", items, items.len() as u64, -1));
    fake
}

fn set(members: &[&str]) -> FakeValueBackend {
    let fake = FakeValueBackend::new();
    fake.push_value(set_value("k", members, -1));
    fake
}

fn hash_item_of(value: &Item) -> &RedisHashItem {
    match value {
        Item::Hash(item) => item,
        _ => panic!("a hash item"),
    }
}

fn field_texts(h: &mut Harness) -> Vec<String> {
    h.read(|pane, _| {
        pane.order()
            .iter()
            .map(|&ix| dbx_gpui::redis::value::model::blob_raw_text(&hash_item_of(&pane.state().items()[ix]).field))
            .collect()
    })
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

fn text(h: &mut Harness, key: &str) -> String {
    h.cx.update(|_, cx| dbx_gpui::i18n::t(cx, key).to_string())
}

// ------------------------------------------------------------------------------------------------- hash sort

#[test]
fn hash_sort_cycles_asc_desc_off() {
    let off = Sort::default();
    let asc = toggle_hash_sort(off, HashSortBy::Field);
    assert_eq!((asc.hash_by, asc.hash_dir), (Some(HashSortBy::Field), SortDir::Asc));
    let desc = toggle_hash_sort(asc, HashSortBy::Field);
    assert_eq!((desc.hash_by, desc.hash_dir), (Some(HashSortBy::Field), SortDir::Desc));
    assert_eq!(toggle_hash_sort(desc, HashSortBy::Field).hash_by, None);
    let value = toggle_hash_sort(desc, HashSortBy::Value);
    assert_eq!((value.hash_by, value.hash_dir), (Some(HashSortBy::Value), SortDir::Asc));
}

#[gpui_kit::test]
fn hash_header_click_cycles_the_shown_order(cx: &mut TestAppContext) {
    let mut h = harness(cx, hash(&[("b", "1"), ("a", "2"), ("C", "3")]));
    assert_eq!(field_texts(&mut h), ["b", "a", "C"], "unsorted: the loaded order");
    h.click("redis-hash-sort-field");
    assert_eq!(field_texts(&mut h), ["a", "b", "C"], "asc");
    h.click("redis-hash-sort-field");
    assert_eq!(field_texts(&mut h), ["C", "b", "a"], "desc");
    h.click("redis-hash-sort-field");
    assert_eq!(field_texts(&mut h), ["b", "a", "C"], "off");
    // The Value column sorts by the value text.
    h.click("redis-hash-sort-value");
    assert_eq!(field_texts(&mut h), ["b", "a", "C"], "values 1 2 3 asc");
    h.click("redis-hash-sort-value");
    assert_eq!(field_texts(&mut h), ["C", "a", "b"], "values desc");
    assert_eq!(h.read(|pane, _| pane.state().sort().hash_by), Some(HashSortBy::Value));
}

#[test]
fn hash_sort_uses_locale_compare_on_raw_text() {
    let items: Vec<Item> = ["b", "a", "C"].iter().map(|f| Item::Hash(hash_item(f, "v", None))).collect();
    let asc = Sort { hash_by: Some(HashSortBy::Field), hash_dir: SortDir::Asc, ..Sort::default() };
    // `localeCompare`: a < b < C (a byte sort would put C first).
    assert_eq!(sort_hash_items(&items, asc), [1, 0, 2]);
    let desc = Sort { hash_dir: SortDir::Desc, ..asc };
    assert_eq!(sort_hash_items(&items, desc), [2, 0, 1]);
    // Equal texts keep their order in both directions (`* -1` of 0 is 0).
    let same: Vec<Item> = ["x", "x", "x"].iter().map(|f| Item::Hash(hash_item(f, "v", None))).collect();
    assert_eq!(sort_hash_items(&same, asc), [0, 1, 2]);
    assert_eq!(sort_hash_items(&same, desc), [0, 1, 2]);
    // A binary field sorts by its escaped text.
    let binary = Item::Hash(RedisHashItem { field: binary_blob(&[0xff]), value: blob("v"), field_ttl: None });
    let mixed = vec![Item::Hash(hash_item("z", "v", None)), binary];
    assert_eq!(sort_hash_items(&mixed, asc), [1, 0], "`\\xff` sorts before z");
}

#[gpui_kit::test]
fn hash_ttl_column_only_when_supported(cx: &mut TestAppContext) {
    let mut h = harness(cx, hash(&[("f", "v")]));
    assert!(!h.drawn("redis-hash-ttl-header"), "no row carries a field TTL");
    let mut h = harness(cx, hash_ttl(vec![hash_item("f", "v", Some(60)), hash_item("g", "v", Some(-1))]));
    assert!(h.drawn("redis-hash-ttl-header"));
    assert!(h.drawn("redis-row-ttl-0") && h.drawn("redis-row-ttl-1"));
}

#[test]
fn hash_column_resize_is_clamped() {
    assert_eq!(clamp_hash_field_width(10., Some(1000.)), 120.);
    assert_eq!(clamp_hash_field_width(5000., Some(1000.)), 780.);
    assert_eq!(clamp_hash_field_width(5000., Some(100.)), 120.);
    assert_eq!(clamp_hash_field_width(5000., None), 680.);
}

#[gpui_kit::test]
fn hash_column_drag_resizes_within_the_clamp(cx: &mut TestAppContext) {
    let mut h = harness(cx, hash(&[("f", "v")]));
    let rows = h.install_hash();
    assert_eq!(rows.field_width(), DEFAULT_FIELD_WIDTH);
    let handle = h.bounds("redis-hash-resize");
    let down = handle.center();
    h.cx.simulate_mouse_down(down, MouseButton::Left, Modifiers::none());
    h.settle();
    h.cx.simulate_mouse_move(point(down.x + px(60.), down.y), Some(MouseButton::Left), Modifiers::none());
    h.settle();
    assert_eq!(rows.field_width(), DEFAULT_FIELD_WIDTH + 60., "the width follows the pointer");
    h.cx.simulate_mouse_move(point(down.x + px(5000.), down.y), Some(MouseButton::Left), Modifiers::none());
    h.settle();
    assert!(rows.field_width() <= WIDTH - 220., "clamped to the container minus 220: {}", rows.field_width());
    assert!(rows.field_width() > DEFAULT_FIELD_WIDTH);
    h.cx.simulate_mouse_move(point(px(0.), down.y), Some(MouseButton::Left), Modifiers::none());
    h.settle();
    assert_eq!(rows.field_width(), 120., "clamped to the minimum");
    h.cx.simulate_mouse_up(point(px(0.), down.y), MouseButton::Left, Modifiers::none());
    h.settle();
    h.cx.simulate_mouse_move(point(px(500.), down.y), None, Modifiers::none());
    h.settle();
    assert_eq!(rows.field_width(), 120., "after the release a move changes nothing");
    assert_eq!(h.read(|pane, _| pane.state().sort().hash_by), None, "the drag never toggled the sort");
}

// ------------------------------------------------------------------------------------------------- hash copy

#[gpui_kit::test]
fn hash_row_copy_menu_has_three_targets(cx: &mut TestAppContext) {
    let mut h = harness(cx, hash(&[("f", "v")]));
    let expected = ["f", "v", "f\tv"];
    for (index, expected) in expected.iter().enumerate() {
        h.click("redis-row-copy-menu-0");
        let menu = h.read(|pane, _| pane.copy_menu().clone());
        assert!(menu.read_with(&h.cx, |menu, _| menu.is_open()), "the chevron opens the menu");
        h.cx.update(|_, cx| menu.update(cx, |menu, cx| menu.click_item(index, None, cx)));
        h.settle();
        assert_eq!(h.clipboard().as_deref(), Some(*expected), "entry {index}");
    }
    assert!(!h.read(|pane, _| pane.dialog().is_some()), "no menu entry opens the dialog");
    // A fourth entry does not exist.
    h.click("redis-row-copy-menu-0");
    let menu = h.read(|pane, _| pane.copy_menu().clone());
    h.cx.update(|_, cx| menu.update(cx, |menu, cx| menu.click_item(3, None, cx)));
    h.settle();
    assert_eq!(h.clipboard().as_deref(), Some("f\tv"), "still the last copy");
}

#[gpui_kit::test]
fn hash_copy_value_main_button_does_not_open_dialog(cx: &mut TestAppContext) {
    let mut h = harness(cx, hash(&[("f", "v")]));
    h.click("redis-row-copy-0");
    assert_eq!(h.clipboard().as_deref(), Some("v"));
    assert!(!h.read(|pane, _| pane.dialog().is_some()), "the row click did not run");
    assert!(h.toasts().iter().any(|(text, ms)| text == "Copied" && *ms == 2000));
}

#[gpui_kit::test]
fn hash_field_value_copy_joins_with_tab(cx: &mut TestAppContext) {
    let mut h = harness(cx, hash(&[("name", "a b")]));
    h.click("redis-row-copy-menu-0");
    let menu = h.read(|pane, _| pane.copy_menu().clone());
    h.cx.update(|_, cx| menu.update(cx, |menu, cx| menu.click_item(2, None, cx)));
    h.settle();
    assert_eq!(h.clipboard().as_deref(), Some("name\ta b"));
}

#[gpui_kit::test]
fn copy_member_of_binary_uses_escaped_text(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let mut value = list_value("k", &["x"], 1, -1);
    if let RedisValueData::List { items, .. } = &mut value.data {
        items[0].value = binary_blob(&[0xff, 0x00]);
    }
    fake.push_value(value);
    let mut h = harness(cx, fake);
    h.click("redis-row-copy-0");
    let copied = h.clipboard().expect("copied");
    assert!(copied.starts_with("\\x"), "escaped bytes, not raw: {copied:?}");
    assert!(!copied.contains('\u{fffd}') && !copied.contains('\0'));
}

// -------------------------------------------------------------------------------------------- hash add / delete

#[gpui_kit::test]
fn hash_set_blank_field_toasts_and_skips_write(cx: &mut TestAppContext) {
    let mut h = harness(cx, hash(&[("f", "v")]));
    h.install_hash();
    h.add_inputs(&["   ", "value"]);
    h.click("redis-add-row-button");
    let message = text(&mut h, "redis.fieldRequired");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 3000));
    assert_eq!(h.fake.count("hash_set"), 0);
    assert_eq!(h.add_values(), ["   ", "value"], "the inputs stay");
}

#[gpui_kit::test]
fn hash_set_writes_then_reloads_and_clears_inputs(cx: &mut TestAppContext) {
    let fake = hash(&[("f", "v")]);
    let mut h = harness(cx, fake.clone());
    h.install_hash();
    h.add_inputs(&["g", " w "]);
    fake.push_value(hash_value("k", &[("f", "v"), ("g", " w ")], -1));
    h.click("redis-add-row-button");
    let writes = fake.calls_of("hash_set");
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].args[1..], ["g", " w "].map(String::from), "the text is sent untrimmed");
    assert_eq!(fake.count("get_value"), 2, "the write reloads in the foreground");
    assert_eq!(h.add_values(), ["", ""], "both inputs clear");
    assert_eq!(h.read(|pane, _| pane.state().len()), 2);
}

#[gpui_kit::test]
fn write_failure_keeps_add_row_text(cx: &mut TestAppContext) {
    let fake = hash(&[("f", "v")]);
    let mut h = harness(cx, fake.clone());
    h.install_hash();
    h.add_inputs(&["g", "w"]);
    fake.push_err::<()>("hash_set", "READONLY");
    h.click("redis-add-row-button");
    assert!(h.toasts().iter().any(|(text, ms)| text.contains("READONLY") && *ms == 3000));
    assert_eq!(h.add_values(), ["g", "w"], "a failed write keeps the inputs");
    assert_eq!(fake.count("get_value"), 1, "no reload");
    let bar = h.add_bar();
    assert!(!bar.read_with(&h.cx, |bar, _| bar.is_busy()), "not stuck busy");
}

#[gpui_kit::test]
fn hash_delete_confirms_with_field_details(cx: &mut TestAppContext) {
    let fake = hash(&[("f", "v"), ("g", "w")]);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-delete-1");
    assert_eq!(danger_details(&mut h).as_deref(), Some("Redis hash: k\nField: g"));
    assert_eq!(fake.count("hash_del"), 0, "nothing is sent before the confirm");
    let dialog = h.danger().unwrap();
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.cancel(window, cx)));
    h.settle();
    assert_eq!(fake.count("hash_del"), 0, "cancel sends nothing");
    h.click("redis-row-delete-1");
    fake.push_value(hash_value("k", &[("f", "v")], -1));
    confirm_danger(&mut h);
    assert_eq!(fake.calls_of("hash_del")[0].args[1..], ["g".to_string()]);
    assert_eq!(fake.count("get_value"), 2, "the delete reloads");
    assert_eq!(h.read(|pane, _| pane.state().len()), 1);
}

#[gpui_kit::test]
fn binary_hash_field_disables_delete_and_ttl(cx: &mut TestAppContext) {
    let binary = RedisHashItem { field: binary_blob(&[0xff, 0xfe]), value: blob("v"), field_ttl: Some(30) };
    let mut h = harness(cx, hash_ttl(vec![binary, hash_item("f", "v", Some(30))]));
    h.click("redis-row-delete-0");
    assert!(h.danger().is_none(), "a binary field cannot be deleted");
    assert_eq!(h.fake.count("hash_del"), 0);
    assert!(!h.drawn("redis-row-ttl-0"), "no TTL button for a binary field");
    assert!(h.drawn("redis-row-ttl-1"), "a text field keeps it");
    // Still copyable (the field entry of the menu copies its escaped bytes) and viewable.
    h.click("redis-row-copy-menu-0");
    let menu = h.read(|pane, _| pane.copy_menu().clone());
    h.cx.update(|_, cx| menu.update(cx, |menu, cx| menu.click_item(0, None, cx)));
    h.settle();
    assert!(h.clipboard().is_some_and(|text| text.starts_with("\\x")), "{:?}", h.clipboard());
    h.click("redis-row-view-0");
    assert!(h.read(|pane, _| pane.dialog().is_some()), "a binary field opens in the dialog");
}

// ----------------------------------------------------------------------------------------------- hash member save

fn open_hash_edit(h: &mut Harness, ix: usize, value: &str) {
    h.view_row(ix);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    let value = value.to_string();
    h.with_dialog(move |dialog, window, cx| dialog.set_draft_text(&value, window, cx));
}

fn set_field_edit(h: &mut Harness, field: &str) {
    let model = h.read(|pane, _| pane.model().clone());
    let field = field.to_string();
    h.cx.update(|_, cx| model.update(cx, |model, cx| model.set_field_edit(&field, cx)));
    h.settle();
}

#[gpui_kit::test]
fn hash_member_save_sends_field_update_with_new_field(cx: &mut TestAppContext) {
    let fake = hash(&[("f", "v")]);
    let mut h = harness(cx, fake.clone());
    open_hash_edit(&mut h, 0, "new value");
    set_field_edit(&mut h, "g");
    fake.push_value(hash_value("k", &[("g", "new value")], -1));
    h.request_save();
    h.settle();
    let writes = fake.calls_of("hash_field_update");
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].args[1..], ["f", "g", "new value"].map(String::from));
    assert_eq!(fake.count("get_value"), 2, "the save reloads");
    assert!(!h.read(|pane, cx| pane.model().read(cx).is_editing()));
}

#[gpui_kit::test]
fn restore_selected_member_after_save(cx: &mut TestAppContext) {
    let fake = hash(&[("f", "v"), ("x", "y")]);
    let mut h = harness(cx, fake.clone());
    open_hash_edit(&mut h, 0, "new value");
    set_field_edit(&mut h, "g");
    fake.push_value(hash_value("k", &[("x", "y"), ("g", "new value")], -1));
    h.request_save();
    h.settle();
    let title = h.read(|pane, cx| pane.model().read(cx).selected().map(|s| s.title.to_string()));
    assert_eq!(title.as_deref(), Some("g"), "the renamed field is selected again, found by its text");
    // A field that left the page is restored from the written value.
    open_hash_edit(&mut h, 1, "kept");
    fake.push_value(hash_value("k", &[("x", "y")], -1));
    h.request_save();
    h.settle();
    let selected = h.read(|pane, cx| pane.model().read(cx).selected().map(|s| s.title.to_string()));
    assert_eq!(selected.as_deref(), Some("g"), "restored from the fallback value");
}

#[gpui_kit::test]
fn hash_member_save_requires_field(cx: &mut TestAppContext) {
    let fake = hash(&[("f", "v")]);
    let mut h = harness(cx, fake.clone());
    open_hash_edit(&mut h, 0, "new");
    set_field_edit(&mut h, "");
    h.request_save();
    let message = text(&mut h, "redis.fieldRequired");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 3000));
    assert_eq!(fake.count("hash_field_update"), 0);
    assert!(h.read(|pane, cx| pane.model().read(cx).is_editing()), "still editing");
}

#[gpui_kit::test]
fn hash_json_member_save_keeps_duplicate_members(cx: &mut TestAppContext) {
    let fake = hash(&[("f", r#"{"a":1,"a":2}"#)]);
    let mut h = harness(cx, fake.clone());
    // The JSON tab edits a hash value in place; a save writes the compact text (`jsonDraftForSave`).
    h.view_row(0);
    let model = h.read(|pane, _| pane.model().clone());
    h.cx.update(|_, cx| model.update(cx, |model, cx| model.set_view(ValueView::Json, cx)));
    h.settle();
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("{\n  \"a\": 1,\n  \"a\": 2,\n  \"b\": 3\n}", window, cx));
    fake.push_value(hash_value("k", &[("f", r#"{"a":1,"a":2,"b":3}"#)], -1));
    h.request_save();
    h.settle();
    let writes = fake.calls_of("hash_field_update");
    assert_eq!(writes.len(), 1, "toasts: {:?}", h.toasts());
    assert_eq!(writes[0].args[1..], ["f", "f", r#"{"a":1,"a":2,"b":3}"#].map(String::from));
}

#[gpui_kit::test]
fn hash_member_save_failure_keeps_dialog(cx: &mut TestAppContext) {
    let fake = hash(&[("f", "v")]);
    let mut h = harness(cx, fake.clone());
    open_hash_edit(&mut h, 0, "new");
    fake.push_err::<()>("hash_field_update", "WRONGTYPE");
    h.request_save();
    assert!(h.toasts().iter().any(|(text, ms)| text.contains("WRONGTYPE") && *ms == 3000));
    assert!(h.read(|pane, cx| pane.model().read(cx).is_editing()), "still editing");
    assert!(h.read(|pane, _| pane.dialog().is_some()), "the dialog stays open");
    assert!(!h.read(|pane, cx| pane.model().read(cx).is_saving()), "not stuck saving");
    assert_eq!(fake.count("get_value"), 1, "no reload after a failed write");
}

// ----------------------------------------------------------------------------------------------- hash field TTL

fn ttl_hash(ttl: i64) -> (FakeValueBackend, Vec<RedisHashItem>) {
    let items = vec![hash_item("f", "v", Some(ttl))];
    (hash_ttl(items.clone()), items)
}

#[gpui_kit::test]
fn hash_field_ttl_none_sends_minus_one(cx: &mut TestAppContext) {
    let (fake, items) = ttl_hash(60);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-ttl-0");
    assert!(h.ttl_dialog().is_some(), "the TTL button opens the dialog");
    assert_eq!(h.with_ttl_dialog(|dialog, _, _| dialog.mode()), ExpiryMode::Ttl, "the field has a TTL");
    assert_eq!(h.with_ttl_dialog(|dialog, _, _| dialog.ttl_text().to_string()), "60");
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::None, cx));
    fake.push_value(hash_with(items));
    h.click("hash-ttl-save");
    let writes = fake.calls_of("hash_field_set_ttl");
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].args[1..], ["f", "-1"].map(String::from));
    assert!(h.ttl_dialog().is_none(), "the dialog closed");
    assert_eq!(fake.count("get_value"), 2, "the save reloads");
    assert!(!h.read(|pane, cx| pane.has_draft(cx)), "no draft after the dialog closed");
}

#[gpui_kit::test]
fn hash_field_ttl_ttl_mode_sends_seconds(cx: &mut TestAppContext) {
    let (fake, items) = ttl_hash(-1);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-ttl-0");
    assert_eq!(h.with_ttl_dialog(|dialog, _, _| dialog.mode()), ExpiryMode::None, "a persistent field");
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::Ttl, cx));
    h.with_ttl_dialog(|dialog, window, cx| dialog.set_ttl_text(" 90 ", window, cx));
    fake.push_value(hash_with(items));
    h.click("hash-ttl-save");
    assert_eq!(fake.calls_of("hash_field_set_ttl")[0].args[1..], ["f", "90"].map(String::from));
}

#[gpui_kit::test]
fn hash_field_ttl_at_uses_expire_at(cx: &mut TestAppContext) {
    let (fake, items) = ttl_hash(60);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-ttl-0");
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::At, cx));
    assert!(h.with_ttl_dialog(|dialog, _, _| dialog.expire_at().is_some()), "the date is pre-filled with now + ttl");
    fake.push_value(hash_with(items));
    h.click("hash-ttl-save");
    assert_eq!(fake.count("hash_field_set_ttl"), 0);
    // `ceil(1_000_000 / 1000) + 60`.
    assert_eq!(fake.calls_of("hash_field_set_expire_at")[0].args[1..], ["f", "1060"].map(String::from));
}

#[gpui_kit::test]
fn hash_field_ttl_dialog_counts_as_draft(cx: &mut TestAppContext) {
    let (fake, _) = ttl_hash(60);
    let mut h = harness(cx, fake);
    assert!(!h.read(|pane, cx| pane.has_draft(cx)));
    h.click("redis-row-ttl-0");
    assert!(h.read(|pane, cx| pane.has_draft(cx)), "the open dialog is a draft");
    assert!(h.read(|pane, cx| pane.pause_inputs(cx)).hash_ttl_dialog, "and it pauses polls");
    let viewer = h.viewer.clone();
    assert!(viewer.read_with(&h.cx, |viewer, cx| viewer.has_unsaved_draft(cx)));
    assert!(!viewer.read_with(&h.cx, |viewer, cx| viewer.can_refresh(cx)), "Refresh is disabled");
    h.click("hash-ttl-cancel");
    assert!(h.ttl_dialog().is_none());
    assert!(!h.read(|pane, cx| pane.has_draft(cx)), "cancel clears the draft");
}

#[gpui_kit::test]
fn hash_field_ttl_invalid_toasts_and_stays(cx: &mut TestAppContext) {
    let (fake, _) = ttl_hash(-1);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-ttl-0");
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::Ttl, cx));
    h.with_ttl_dialog(|dialog, window, cx| dialog.set_ttl_text("abc", window, cx));
    h.click("hash-ttl-save");
    let message = text(&mut h, "redis.expiryTtlInvalid");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 3000));
    assert!(h.ttl_dialog().is_some(), "the dialog stays");
    assert_eq!(fake.count("hash_field_set_ttl"), 0);
    // An empty date in At mode is its own message.
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::At, cx));
    h.click("hash-ttl-save");
    let message = text(&mut h, "redis.expiryDateRequired");
    assert!(h.toasts().iter().any(|(text, _)| *text == message));
    assert_eq!(fake.count("hash_field_set_expire_at"), 0);
}

#[gpui_kit::test]
fn hash_field_ttl_write_failure_keeps_the_dialog(cx: &mut TestAppContext) {
    let (fake, _) = ttl_hash(60);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-ttl-0");
    fake.push_err::<()>("hash_field_set_ttl", "ERR no hfe");
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::None, cx));
    h.click("hash-ttl-save");
    assert!(h.toasts().iter().any(|(text, ms)| text.contains("ERR no hfe") && *ms == 3000));
    assert!(h.ttl_dialog().is_some(), "the dialog stays after a failure");
    assert!(!h.with_ttl_dialog(|dialog, _, _| dialog.is_saving()), "not stuck saving");
    assert_eq!(fake.count("get_value"), 1);
}

#[gpui_kit::test]
fn hash_field_ttl_reload_preserves_search(cx: &mut TestAppContext) {
    let (fake, items) = ttl_hash(60);
    let mut h = harness(cx, fake.clone());
    fake.push_ok("load_more", hash_page(items.clone()));
    h.with(|pane, window, cx| pane.type_query("f", window, cx));
    h.with(|pane, window, cx| pane.search_enter(window, cx));
    assert_eq!(h.read(|pane, _| pane.state().active_filter().map(str::to_string)).as_deref(), Some("f"));
    h.click("redis-row-ttl-0");
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::None, cx));
    fake.push_value(hash_with(items.clone()));
    fake.push_ok("load_more", hash_page(items));
    h.click("hash-ttl-save");
    assert_eq!(fake.count("get_value"), 2, "the foreground reload");
    let searches = fake.calls_of("load_more");
    assert_eq!(searches.len(), 2, "the search runs again");
    assert_eq!(searches[1].args[4], "f", "with the same query");
    assert_eq!(h.read(|pane, _| pane.query().to_string()), "f");
}

// ------------------------------------------------------------------------------------------------------- list

#[gpui_kit::test]
fn list_push_blank_toasts_value_required(cx: &mut TestAppContext) {
    let mut h = harness(cx, list(&["a"]));
    h.install_list();
    h.add_inputs(&["  \t "]);
    h.click("redis-add-row-button");
    let message = text(&mut h, "redis.valueRequired");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 3000));
    assert_eq!(h.fake.count("list_push"), 0);
}

#[gpui_kit::test]
fn list_push_then_reload(cx: &mut TestAppContext) {
    let fake = list(&["a"]);
    let mut h = harness(cx, fake.clone());
    h.install_list();
    h.add_inputs(&[" b "]);
    fake.push_value(list_value("k", &["a", " b "], 2, -1));
    h.click("redis-add-row-button");
    assert_eq!(fake.calls_of("list_push")[0].args[1..], [" b ".to_string()]);
    assert_eq!(fake.count("get_value"), 2);
    assert_eq!(h.add_values(), [""]);
    assert_eq!(h.read(|pane, _| pane.state().len()), 2);
}

#[gpui_kit::test]
fn list_remove_confirms_with_index_details(cx: &mut TestAppContext) {
    let fake = list(&["a", "b", "c"]);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-delete-1");
    assert_eq!(danger_details(&mut h).as_deref(), Some("Redis list: k\nIndex: 1"));
    assert_eq!(fake.count("list_remove"), 0);
    fake.push_value(list_value("k", &["a", "c"], 2, -1));
    confirm_danger(&mut h);
    assert_eq!(fake.calls_of("list_remove")[0].args[1..], ["1".to_string()]);
    assert_eq!(fake.count("get_value"), 2);
    assert_eq!(h.read(|pane, _| pane.state().len()), 2);
}

#[gpui_kit::test]
fn list_member_save_uses_list_set(cx: &mut TestAppContext) {
    let fake = list(&["first", "second"]);
    let mut h = harness(cx, fake.clone());
    h.view_row(1);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("changed", window, cx));
    fake.push_value(list_value("k", &["first", "changed"], 2, -1));
    h.request_save();
    h.settle();
    let writes = fake.calls_of("list_set");
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].args[1..], ["1", "changed"].map(String::from));
    assert_eq!(fake.count("get_value"), 2);
    let title = h.read(|pane, cx| pane.model().read(cx).selected().map(|s| s.title.to_string()));
    assert_eq!(title.as_deref(), Some("#1"));
}

// -------------------------------------------------------------------------------------------------------- set

#[gpui_kit::test]
fn set_add_blank_toasts_member_required(cx: &mut TestAppContext) {
    let mut h = harness(cx, set(&["a"]));
    h.install_set();
    h.add_inputs(&[" "]);
    h.click("redis-add-row-button");
    let message = text(&mut h, "redis.memberRequired");
    assert!(h.toasts().iter().any(|(text, ms)| *text == message && *ms == 3000));
    assert_eq!(h.fake.count("set_add"), 0);
}

#[gpui_kit::test]
fn set_add_then_reload_and_delete(cx: &mut TestAppContext) {
    let fake = set(&["a"]);
    let mut h = harness(cx, fake.clone());
    h.install_set();
    h.add_inputs(&["b"]);
    fake.push_value(set_value("k", &["a", "b"], -1));
    h.click("redis-add-row-button");
    assert_eq!(fake.calls_of("set_add")[0].args[1..], ["b".to_string()]);
    assert_eq!(h.read(|pane, _| pane.state().len()), 2);
    h.click("redis-row-delete-1");
    assert_eq!(danger_details(&mut h).as_deref(), Some("Redis set: k\nMember: b"));
    fake.push_value(set_value("k", &["a"], -1));
    confirm_danger(&mut h);
    assert_eq!(fake.calls_of("set_remove")[0].args[1..], ["b".to_string()]);
    assert_eq!(h.read(|pane, _| pane.state().len()), 1);
}

#[gpui_kit::test]
fn set_member_edit_is_remove_then_add_in_order(cx: &mut TestAppContext) {
    let fake = set(&["old"]);
    let mut h = harness(cx, fake.clone());
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("new", window, cx));
    let remove = fake.defer::<()>("set_remove");
    fake.push_value(set_value("k", &["new"], -1));
    h.request_save();
    assert_eq!(fake.count("set_remove"), 1, "the remove goes first");
    assert_eq!(fake.count("set_add"), 0, "the add waits for the remove");
    remove.send(Ok(())).ok();
    h.settle();
    h.settle();
    assert_eq!(fake.calls_of("set_remove")[0].args[1..], ["old".to_string()]);
    assert_eq!(fake.calls_of("set_add")[0].args[1..], ["new".to_string()]);
    let title = h.read(|pane, cx| {
        pane.model().read(cx).selected().and_then(|s| match &s.context {
            dbx_gpui::redis::value::collection::member_model::MemberContext::Set { member, .. } => member.clone(),
            _ => None,
        })
    });
    assert_eq!(title.as_deref(), Some("new"), "the context is the new member");
}

#[gpui_kit::test]
fn set_member_edit_stops_when_the_remove_fails(cx: &mut TestAppContext) {
    let fake = set(&["old"]);
    let mut h = harness(cx, fake.clone());
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("new", window, cx));
    fake.push_err::<()>("set_remove", "NOPERM");
    h.request_save();
    assert_eq!(fake.count("set_add"), 0, "no add after a failed remove");
    assert!(h.toasts().iter().any(|(text, ms)| text.contains("NOPERM") && *ms == 3000));
    assert!(h.read(|pane, cx| pane.model().read(cx).is_editing()));
}

#[gpui_kit::test]
fn binary_set_member_cannot_be_removed(cx: &mut TestAppContext) {
    let fake = FakeValueBackend::new();
    let mut value = set_value("k", &["x"], -1);
    if let RedisValueData::Set { items, .. } = &mut value.data {
        items[0].member = binary_blob(&[0xff]);
    }
    fake.push_value(value);
    let mut h = harness(cx, fake);
    h.click("redis-row-delete-0");
    assert!(h.danger().is_none(), "no confirm for a binary member");
    assert_eq!(h.fake.count("set_remove"), 0);
    h.click("redis-row-view-0");
    assert!(h.read(|pane, _| pane.dialog().is_some()), "still viewable");
}

// ---------------------------------------------------------------------------------------------------- views

#[gpui_kit::test]
fn each_kind_draws_a_non_zero_viewport_with_its_controls(cx: &mut TestAppContext) {
    let mut h = harness(cx, hash(&[("f", "v"), ("g", "w")]));
    for selector in ["redis-collection-pane", "redis-collection-header", "redis-collection-row-0", "redis-add-row"] {
        let b = h.bounds(selector);
        assert!(b.size.width > px(50.) && b.size.height > px(10.), "hash {selector}: {b:?}");
    }
    assert!(h.drawn("redis-hash-sort-field") && h.drawn("redis-hash-sort-value") && h.drawn("redis-hash-resize"));
    assert!(h.drawn("redis-row-delete-0") && h.drawn("redis-row-copy-menu-0"), "the production hash kind is installed");
    let mut h = harness(cx, list(&["a", "b"]));
    for selector in ["redis-collection-pane", "redis-collection-row-1", "redis-add-row", "redis-row-delete-0"] {
        let b = h.bounds(selector);
        assert!(b.size.width > px(10.) && b.size.height > px(10.), "list {selector}: {b:?}");
    }
    let mut h = harness(cx, set(&["a", "b"]));
    for selector in ["redis-collection-pane", "redis-collection-row-1", "redis-add-row", "redis-row-delete-0"] {
        let b = h.bounds(selector);
        assert!(b.size.width > px(10.) && b.size.height > px(10.), "set {selector}: {b:?}");
    }
}

#[gpui_kit::test]
fn field_ttl_dialog_has_a_non_zero_surface(cx: &mut TestAppContext) {
    let (fake, _) = ttl_hash(60);
    let mut h = harness(cx, fake);
    h.click("redis-row-ttl-0");
    let surface = h.bounds("hash-ttl-surface");
    assert!(surface.size.width > px(300.) && surface.size.width <= px(460.), "{surface:?}");
    assert!(surface.size.height > px(100.), "{surface:?}");
    for selector in ["hash-ttl-title", "hash-ttl-mode", "hash-ttl-input", "hash-ttl-cancel", "hash-ttl-save"] {
        let b = h.bounds(selector);
        assert!(b.size.width > px(10.) && b.size.height > px(8.), "{selector}: {b:?}");
    }
    let title = h.with_ttl_dialog(|dialog, _, cx| dialog.title(cx));
    assert_eq!(title, "Expiration: f");
    // The date mode draws a full-width field in the surface.
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::At, cx));
    let date = h.bounds("hash-ttl-date");
    assert!(date.size.width > px(200.) && date.size.height > px(10.), "{date:?}");
}

// --------------------------------------------------------------------------------------- review fixes (lane B)

#[gpui_kit::test]
fn hash_and_set_empty_member_actions_do_nothing(cx: &mut TestAppContext) {
    // `requestHashDel`, `requestSetRemove`, `startEditHashFieldTtl` and the set arm of `saveMemberEdit` all test
    // JS truthiness (`RVV:2258-2264`, `:2111`, `:2397`, `:3115`): a `""` field or member is as good as none.
    let fake = hash_ttl(vec![hash_item("", "v", Some(30)), hash_item("f", "v", Some(30))]);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-delete-0");
    assert!(h.danger().is_none(), "no confirm for an empty field");
    assert_eq!(fake.count("hash_del"), 0, "HDEL \"\" is never sent");
    assert!(!h.drawn("redis-row-ttl-0"), "no TTL button for an empty field");
    assert!(h.drawn("redis-row-ttl-1"), "a named field keeps it");

    let fake = set(&[""]);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-delete-0");
    assert!(h.danger().is_none(), "no confirm for an empty member");
    assert_eq!(fake.count("set_remove"), 0);
    h.view_row(0);
    h.with_dialog(|dialog, window, cx| dialog.start_edit(window, cx));
    h.with_dialog(|dialog, window, cx| dialog.set_draft_text("new", window, cx));
    h.request_save();
    assert_eq!(fake.count("set_remove"), 0, "SREM \"\" is never sent");
    assert_eq!(fake.count("set_add"), 0, "and nothing is added either");
    assert!(!h.read(|pane, cx| pane.model().read(cx).is_saving()), "the save is not stuck");
    assert!(h.toasts().is_empty(), "nothing to write is silent, as in Vue");
}

#[gpui_kit::test]
fn hash_field_ttl_reload_failure_toasts(cx: &mut TestAppContext) {
    // `saveHashFieldTtl`'s `try` covers the reload: a failed one toasts its error for 3000 ms (`RVV:2446-2453`).
    let (fake, _) = ttl_hash(60);
    let mut h = harness(cx, fake.clone());
    h.click("redis-row-ttl-0");
    h.with_ttl_dialog(|dialog, _, cx| dialog.set_mode(ExpiryMode::None, cx));
    fake.push_err::<RedisValue>("get_value", "server went away");
    h.click("hash-ttl-save");
    assert_eq!(fake.count("hash_field_set_ttl"), 1, "the write went through");
    assert!(h.toasts().iter().any(|(text, ms)| text.contains("server went away") && *ms == 3000), "{:?}", h.toasts());
    assert!(h.ttl_dialog().is_none(), "the dialog closed before the reload");
}

#[gpui_kit::test]
fn hash_copy_button_stays_visible_while_its_menu_is_open(cx: &mut TestAppContext) {
    // `has-[[data-state=open]]:opacity-100` (`RVV:3135`): the split button of the row the menu hangs from stays.
    let mut h = harness(cx, hash(&[("f", "v"), ("g", "w")]));
    assert_eq!(h.read(|pane, cx| pane.copy_menu_row(cx)), None);
    h.click("redis-row-copy-menu-1");
    let menu = h.read(|pane, _| pane.copy_menu().clone());
    assert!(menu.read_with(&h.cx, |menu, _| menu.is_open()));
    assert_eq!(h.read(|pane, cx| pane.copy_menu_row(cx)), Some(1), "the menu belongs to row 1");
    h.cx.update(|_, cx| menu.update(cx, |menu, cx| menu.close(cx)));
    h.settle();
    assert_eq!(h.read(|pane, cx| pane.copy_menu_row(cx)), None, "closing the menu releases it");
}
