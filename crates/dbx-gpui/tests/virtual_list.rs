//! P5.1 Task 2: the virtualised list over a 200,000-row source (`RKB:3349-3426`). The source counts
//! every `row()` read; the builder records every row it builds.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use dbx_gpui::theme::{with_opacity, DbxTheme};
use dbx_gpui::widgets::virtual_list::chrome::row_fill;
use dbx_gpui::widgets::virtual_list::{
    row_group, CheckResolver, CheckState, RowBuilder, RowContent, RowId, RowKind, RowMeta, RowSource, VirtualList,
    VirtualListEvent,
};
use gpui_kit::component::Theme;
use gpui_kit::{
    div, point, prelude::*, px, size, Context, Entity, Modifiers, MouseButton, Pixels, Point, Render, SharedString,
    Subscription, TestAppContext, VisualTestContext, Window,
};

const TOTAL: usize = 200_000;

/// Rows `k<n>`, every 50th a group; `shift` extra rows `x<n>` sit before them.
struct CountingSource {
    len: usize,
    shift: usize,
    reads: Rc<Cell<usize>>,
    /// A row index that reads `None` although it is below `len`.
    hole: Option<usize>,
}

impl RowSource for CountingSource {
    fn len(&self) -> usize {
        self.len
    }

    fn row(&self, ix: usize) -> Option<RowMeta> {
        self.reads.set(self.reads.get() + 1);
        if ix >= self.len || self.hole == Some(ix) {
            return None;
        }
        if ix < self.shift {
            return Some(RowMeta { id: Arc::from(format!("x{ix}")), depth: 0, kind: RowKind::Leaf });
        }
        let base = ix - self.shift;
        let kind = if base % 50 == 0 { RowKind::Group { expanded: false } } else { RowKind::Leaf };
        Some(RowMeta { id: Arc::from(format!("k{base}")), depth: (base % 3) as u16, kind })
    }

    fn index_of(&self, id: &RowId) -> Option<usize> {
        let ix = if let Some(n) = id.strip_prefix('k') {
            n.parse::<usize>().ok()? + self.shift
        } else {
            id.strip_prefix('x')?.parse::<usize>().ok()?
        };
        (ix < self.len).then_some(ix)
    }
}

struct Host {
    list: Entity<VirtualList>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.list.clone())
    }
}

struct Harness {
    host: Entity<Host>,
    list: Entity<VirtualList>,
    cx: VisualTestContext,
    reads: Rc<Cell<usize>>,
    built: Rc<RefCell<Vec<usize>>>,
    events: Rc<RefCell<Vec<VirtualListEvent>>>,
    deletes: Rc<Cell<usize>>,
    group_check: Rc<Cell<CheckState>>,
    /// What the builder saw per row: `(ix, selected, check)`.
    seen: Rc<RefCell<Vec<(usize, bool, CheckState)>>>,
    /// The row group each builder call was handed.
    groups: Rc<RefCell<Vec<(usize, SharedString)>>>,
    _subscription: Subscription,
}

fn harness(cx: &mut TestAppContext, len: usize) -> Harness {
    harness_with(cx, len, None)
}

fn harness_with(cx: &mut TestAppContext, len: usize, hole: Option<usize>) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
    });
    let reads = Rc::new(Cell::new(0));
    let built = Rc::new(RefCell::new(Vec::new()));
    let deletes = Rc::new(Cell::new(0));
    let group_check = Rc::new(Cell::new(CheckState::None));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let groups = Rc::new(RefCell::new(Vec::new()));
    let source: Rc<dyn RowSource> = Rc::new(CountingSource { len, shift: 0, reads: reads.clone(), hole });
    let builder: RowBuilder = {
        let (built, deletes, seen, groups) = (built.clone(), deletes.clone(), seen.clone(), groups.clone());
        Rc::new(move |ctx, _, _| {
            built.borrow_mut().push(ctx.ix);
            seen.borrow_mut().push((ctx.ix, ctx.selected, ctx.check));
            groups.borrow_mut().push((ctx.ix, ctx.group.clone()));
            let ix = ctx.ix;
            let deletes = deletes.clone();
            RowContent {
                body: div().child(ctx.meta.id.to_string()).into_any_element(),
                trailing: Some(
                    div()
                        .id(("host-delete", ix))
                        .debug_selector(move || format!("host-delete-{ix}"))
                        // A hover-only child reveals through the row's own group, never a second `.hover()`.
                        .group_hover(ctx.group.clone(), |style| style.opacity(1.))
                        .size_4()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            deletes.set(deletes.get() + 1);
                        })
                        .into_any_element(),
                ),
            }
        })
    };
    let resolver: CheckResolver = {
        let group_check = group_check.clone();
        Rc::new(move |meta| match meta.kind {
            RowKind::Group { .. } => group_check.get(),
            RowKind::Leaf => CheckState::None,
        })
    };
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |_, cx| {
        let list = cx.new(|cx| VirtualList::new(source, builder, resolver, cx));
        *out.borrow_mut() = Some(list.clone());
        Host { list }
    });
    let list = slot.borrow_mut().take().expect("list");
    let host = window.root(cx).expect("host");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let subscription = cx
        .update(|cx| cx.subscribe(&list, move |_, event: &VirtualListEvent, _| sink.borrow_mut().push(event.clone())));
    let cx = VisualTestContext::from_window(window.into(), cx);
    // 800 x 600 design px at scale 1: twenty 30 px rows.
    cx.simulate_resize(size(px(800.), px(600.)));
    let mut harness = Harness {
        host,
        list,
        cx,
        reads,
        built,
        events,
        deletes,
        group_check,
        seen,
        groups,
        _subscription: subscription,
    };
    harness.settle();
    harness
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
        }
    }

    fn redraw(&mut self) {
        self.host.update(&mut self.cx, |_, cx| cx.notify());
        self.list.update(&mut self.cx, |_, cx| cx.notify());
        self.settle();
    }

    /// Exactly one new frame: only the list is invalidated.
    fn one_frame(&mut self) {
        self.list.update(&mut self.cx, |_, cx| cx.notify());
        self.settle();
    }

    fn clear(&mut self) {
        self.reads.set(0);
        self.built.borrow_mut().clear();
        self.events.borrow_mut().clear();
    }

    fn scroll_to(&mut self, ix: usize) {
        self.list.update(&mut self.cx, |list, cx| list.scroll_to_index(ix, cx));
        self.settle();
    }

    fn anchor(&self) -> usize {
        self.list.read_with(&self.cx, |list, _| list.anchor_index())
    }

    fn bounds(&mut self, selector: &str) -> Option<gpui_kit::Bounds<Pixels>> {
        // `debug_bounds` wants a 'static selector; a test leaks a few bytes.
        self.cx.debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
    }

    fn center(&mut self, selector: &str) -> Point<Pixels> {
        self.bounds(selector).unwrap_or_else(|| panic!("{selector} is not painted")).center()
    }

    /// A point in the middle of a row, clear of the checkbox, the chevron and the trailing button.
    fn row_middle(&mut self, ix: usize) -> Point<Pixels> {
        let row = self.bounds(&format!("virtual-list-row-{ix}")).expect("row");
        point(row.origin.x + row.size.width * 0.5, row.center().y)
    }

    fn set_source(&mut self, len: usize, shift: usize, keep_anchor: bool) {
        let source: Rc<dyn RowSource> = Rc::new(CountingSource { len, shift, reads: self.reads.clone(), hole: None });
        self.list.update(&mut self.cx, |list, cx| list.set_source(source, keep_anchor, cx));
        self.settle();
    }
}

#[gpui_kit::test]
fn top_window_builds_only_visible_rows(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    // Item 4 of the Build 4 list: the mounted list has a viewport and rows.
    let list = h.cx.debug_bounds("virtual-list").expect("the list root is painted");
    assert!(list.size.height > px(0.) && list.size.width > px(0.), "{list:?}");
    assert!(h.cx.debug_bounds("virtual-list-row-0").is_some(), "row 0 is painted");
    // The mount drew several frames (the window opens maximised, then resizes): count one frame.
    h.clear();
    h.one_frame();
    let built = h.built.borrow().clone();
    let window = built.iter().filter(|ix| **ix != 0).count();
    assert!(window > 0 && window <= 20 + 2, "{window} rows built: {built:?}");
    assert!(h.reads.get() <= 20 + 2 * 20, "{} source reads", h.reads.get());
    assert!(h.cx.debug_bounds("virtual-list-row-100").is_none());
}

#[gpui_kit::test]
fn one_frame_builds_visible_plus_measure(cx: &mut TestAppContext) {
    // `uniform_list` measures row 0 in both `request_layout` and `prepaint`: 20 visible rows plus two
    // extra builds of row 0 (`uniform_list.rs:283`, `:369`).
    let mut h = harness(cx, TOTAL);
    h.clear();
    h.one_frame();
    let built = h.built.borrow().clone();
    assert_eq!(built.len(), 22, "{built:?}");
    assert_eq!(built.iter().filter(|ix| **ix == 0).count(), 3, "{built:?}");
}

#[gpui_kit::test]
fn deep_scroll_builds_only_visible_rows(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.clear();
    h.scroll_to(150_000);
    let built = h.built.borrow().clone();
    // gpui measures the row height from item 0 on every layout; the window itself starts at 150,000.
    let window: Vec<usize> = built.iter().copied().filter(|ix| *ix != 0).collect();
    assert!(window.len() <= 24, "{} rows built", window.len());
    assert_eq!(window.iter().min(), Some(&150_000), "{built:?}");
    assert!(h.reads.get() <= 20 + 2 * 20, "{} source reads", h.reads.get());
}

#[gpui_kit::test]
fn scroll_to_index_makes_row_first(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.scroll_to(777);
    assert_eq!(h.anchor(), 777);
    let list = h.cx.debug_bounds("virtual-list").expect("list");
    let row = h.cx.debug_bounds("virtual-list-row-777").expect("row 777 is painted");
    assert!(f32::from((row.origin.y - list.origin.y).abs()) < 0.5, "{row:?} vs {list:?}");
}

#[gpui_kit::test]
fn scrolled_event_reports_6_000_000_content_height(cx: &mut TestAppContext) {
    let h = harness(cx, TOTAL);
    let events = h.events.borrow();
    let info = events
        .iter()
        .find_map(|event| match event {
            VirtualListEvent::Scrolled(info) => Some(*info),
            _ => None,
        })
        .expect("a Scrolled event after the first layout");
    assert_eq!(info.content_h, 6_000_000.0);
    assert!(info.viewport_h > 0.0, "{info:?}");
}

#[gpui_kit::test]
fn click_emits_row_clicked_with_modifiers(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.clear();
    let at = h.row_middle(1);
    h.cx.simulate_click(at, Modifiers { shift: true, ..Modifiers::none() });
    h.settle();
    let events = h.events.borrow();
    let clicked: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            VirtualListEvent::RowClicked { ix, id, modifiers } => Some((*ix, id.to_string(), modifiers.shift)),
            _ => None,
        })
        .collect();
    assert_eq!(clicked, [(1, "k1".to_string(), true)]);
}

#[gpui_kit::test]
fn chevron_shift_click_is_a_row_click(cx: &mut TestAppContext) {
    // `RKB:3374`: the chevron has no handler, so its click is the row's (`RKB:1526-1540`).
    let mut h = harness(cx, TOTAL);
    h.clear();
    let at = h.center("virtual-list-chevron-0");
    h.cx.simulate_click(at, Modifiers { shift: true, ..Modifiers::none() });
    h.settle();
    let events = h.events.borrow();
    assert!(
        events.iter().any(
            |e| matches!(e, VirtualListEvent::RowClicked { ix: 0, id, modifiers } if &**id == "k0" && modifiers.shift)
        ),
        "{events:?}"
    );
    assert!(!events.iter().any(|e| matches!(e, VirtualListEvent::ExpandToggled { .. })), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, VirtualListEvent::CheckToggled { .. })), "{events:?}");
}

#[gpui_kit::test]
fn group_checkbox_is_14px(cx: &mut TestAppContext) {
    // `RKB:3366` `h-3.5 w-3.5` for the group; the leaf's box is the 16 px slot (`RKB:3382`).
    let mut h = harness(cx, TOTAL);
    let group = h.bounds("virtual-list-check-0").expect("group checkbox");
    let leaf = h.bounds("virtual-list-check-1").expect("leaf checkbox");
    assert!((f32::from(group.size.width) - 14.).abs() < 0.5, "{group:?}");
    assert!((f32::from(leaf.size.width) - 16.).abs() < 0.5, "{leaf:?}");
}

#[gpui_kit::test]
fn host_trailing_group_hover_uses_row_group(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    {
        let groups = h.groups.borrow();
        assert!(!groups.is_empty());
        for (ix, group) in groups.iter() {
            assert_eq!(group, &row_group(*ix), "row {ix}");
        }
    }
    // The host's `group_hover` child lays out under the pointer, and the row still has one `.hover()`.
    h.cx.update(|window, _| window.activate_window());
    let at = h.row_middle(1);
    h.cx.simulate_mouse_move(at, None, Modifiers::none());
    h.settle();
    assert!(h.cx.debug_bounds("host-delete-1").is_some());
}

#[gpui_kit::test]
fn none_row_keeps_alignment(cx: &mut TestAppContext) {
    // A source that returns `None` for row 3: rows 4 and on keep their slots (`uniform_list.rs:497`
    // zips the items to the range).
    let mut h = harness_with(cx, TOTAL, Some(3));
    let list = h.bounds("virtual-list").expect("list");
    let row4 = h.bounds("virtual-list-row-4").expect("row 4");
    assert!(((row4.origin.y - list.origin.y) - px(4. * 30.)).abs() < px(0.5), "{row4:?} vs {list:?}");
    assert!(h.bounds("virtual-list-row-3").is_none(), "the hole is a blank, unlabelled row");
}

#[gpui_kit::test]
fn checkbox_click_emits_check_toggled_not_row_click(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    for (ix, id) in [(0usize, "k0"), (1, "k1")] {
        h.clear();
        let at = h.center(&format!("virtual-list-check-{ix}"));
        h.cx.simulate_click(at, Modifiers { shift: true, ..Modifiers::none() });
        h.settle();
        let events = h.events.borrow();
        assert!(
            events.iter().any(|e| matches!(
                e,
                VirtualListEvent::CheckToggled { ix: got, id: got_id, modifiers }
                    if *got == ix && &**got_id == id && modifiers.shift
            )),
            "{events:?}"
        );
        assert!(!events.iter().any(|e| matches!(e, VirtualListEvent::RowClicked { .. })), "{events:?}");
    }
}

#[gpui_kit::test]
fn group_partial_check_reaches_the_row_fill(cx: &mut TestAppContext) {
    // The view hands the group's resolved tri-state to the builder, and the fill is `row_fill` of it.
    let mut h = harness(cx, TOTAL);
    h.group_check.set(CheckState::Partial);
    h.clear();
    h.list.update(&mut h.cx, |list, cx| list.refresh(cx));
    h.settle();
    assert!(h.cx.debug_bounds("virtual-list-row-0").is_some(), "the group row still paints");
    let seen = h.seen.borrow();
    assert!(seen.iter().any(|(ix, _, check)| *ix == 0 && *check == CheckState::Partial), "{seen:?}");
    assert!(seen.iter().any(|(ix, _, check)| *ix == 1 && *check == CheckState::None), "{seen:?}");
    let theme = DbxTheme::light();
    let fill = row_fill(false, CheckState::Partial, &theme);
    assert_eq!(fill.background, Some(with_opacity(theme.primary, 0.1)));
}

#[gpui_kit::test]
fn selected_row_reaches_the_row_fill(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.clear();
    h.list.update(&mut h.cx, |list, cx| list.set_selected(Some(Arc::from("k1")), cx));
    h.settle();
    assert!(h.cx.debug_bounds("virtual-list-row-1").is_some());
    let seen = h.seen.borrow();
    assert!(seen.iter().any(|(ix, selected, _)| *ix == 1 && *selected), "{seen:?}");
    assert!(!seen.iter().any(|(ix, selected, _)| *ix != 1 && *selected), "{seen:?}");
    let theme = DbxTheme::light();
    assert_eq!(row_fill(true, CheckState::None, &theme).background, Some(theme.accent));
}

#[gpui_kit::test]
fn context_menu_event_carries_position(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.clear();
    let at = h.row_middle(2);
    h.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    h.settle();
    let events = h.events.borrow();
    assert!(
        events.iter().any(
            |e| matches!(e, VirtualListEvent::ContextMenu { ix: 2, id, position } if &**id == "k2" && *position == at)
        ),
        "{events:?}"
    );
}

#[gpui_kit::test]
fn disabled_blocks_checkbox_and_delete(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.list.update(&mut h.cx, |list, cx| list.set_disabled(true, cx));
    h.settle();
    h.clear();
    let at = h.center("virtual-list-check-1");
    h.cx.simulate_click(at, Modifiers::none());
    h.settle();
    assert!(
        !h.events
            .borrow()
            .iter()
            .any(|e| matches!(e, VirtualListEvent::CheckToggled { .. } | VirtualListEvent::RowClicked { .. })),
        "{:?}",
        h.events.borrow()
    );
    // The host's own delete button is not the widget's to block.
    let delete = h.center("host-delete-1");
    h.cx.simulate_click(delete, Modifiers::none());
    h.settle();
    assert_eq!(h.deletes.get(), 1);
}

#[gpui_kit::test]
fn source_swap_keeps_anchor_row(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.scroll_to(3_000);
    assert_eq!(h.anchor(), 3_000);
    h.set_source(TOTAL + 500, 500, true);
    assert_eq!(h.anchor(), 3_500, "k3000 is still first");
    let row = h.cx.debug_bounds("virtual-list-row-3500").expect("row 3500");
    let list = h.cx.debug_bounds("virtual-list").expect("list");
    assert!(f32::from((row.origin.y - list.origin.y).abs()) < 0.5);
}

#[gpui_kit::test]
fn source_swap_without_keep_anchor_clamps_only(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.scroll_to(3_000);
    h.set_source(TOTAL + 500, 500, false);
    assert_eq!(h.anchor(), 3_000, "the scroll position stays; no id lookup");
}

#[gpui_kit::test]
fn source_swap_with_vanished_anchor_clamps(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.scroll_to(3_000);
    h.set_source(100, 0, true);
    // 100 rows of 30 px in a 600 px viewport: the last full page starts at row 80.
    assert_eq!(h.anchor(), 80);
}

#[gpui_kit::test]
fn refresh_keeps_scroll(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.scroll_to(1_000);
    h.list.update(&mut h.cx, |list, cx| list.refresh(cx));
    h.settle();
    assert_eq!(h.anchor(), 1_000);
}

#[gpui_kit::test]
fn empty_source_renders_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, 0);
    assert!(h.built.borrow().is_empty());
    assert_eq!(h.reads.get(), 0);
    assert!(h.cx.debug_bounds("virtual-list-row-0").is_none());
}

#[gpui_kit::test]
fn row_height_follows_ui_scale(cx: &mut TestAppContext) {
    let mut h = harness(cx, TOTAL);
    h.cx.update(|window, cx| {
        Theme::global_mut(cx).font_size = px(20.);
        window.set_rem_size(px(20.));
    });
    h.redraw();
    let row = h.cx.debug_bounds("virtual-list-row-1").expect("row 1");
    let height = f32::from(row.size.height);
    assert!((height - 30. * 1.25).abs() < 0.26, "row height {height}");
}
