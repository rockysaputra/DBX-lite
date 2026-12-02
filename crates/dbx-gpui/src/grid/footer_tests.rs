//! Footer tests (P2.5 Task 8): Vue's px values, the count flow with a controllable count, the
//! selection summary. Written, not run (owner rule: the checkpoint run does).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use futures::channel::oneshot;
use gpui_kit::{
    div, px, size, Bounds, Context, Entity, IntoElement, Modifiers, Pixels, Render, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::{json, Value};

use super::*;
use crate::grid::{CompactResult, GridSource};
use gpui_kit::Focusable as _;

fn ints(rows: usize) -> Arc<CompactResult> {
    let rows: Vec<Value> = (0..rows).map(|i| json!([i, i * 2])).collect();
    let result: dbx_core::db::QueryResult = serde_json::from_value(json!({
        "columns": ["a", "b"], "column_types": ["int4", "int4"], "rows": rows,
        "affected_rows": 0, "execution_time_ms": 7,
    }))
    .expect("result");
    Arc::new(CompactResult::from(result))
}

struct Host(Entity<DataGrid>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

struct Mounted {
    grid: Entity<DataGrid>,
    cx: VisualTestContext,
    pages: Rc<RefCell<Vec<(usize, usize)>>>,
}

impl Mounted {
    fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no element {selector}"))
    }

    fn click(&mut self, selector: &'static str) {
        let center = self.bounds(selector).center();
        self.cx.simulate_click(center, Modifiers::none());
        self.cx.run_until_parked();
    }

    fn props(&mut self, props: FooterProps) {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_footer_props(props, cx)));
        self.cx.run_until_parked();
    }
}

fn mount(cx: &mut TestAppContext, source: GridSource) -> Mounted {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En));
    });
    let pages: Rc<RefCell<Vec<(usize, usize)>>> = Rc::default();
    let sink = pages.clone();
    let slot: Rc<RefCell<Option<Entity<DataGrid>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        crate::theme::apply_dark(false, window, cx);
        let grid = cx.new(|cx| DataGrid::new(source, window, cx));
        cx.subscribe(&grid, move |_, _, event: &DataGridEvent, _| {
            if let DataGridEvent::Paginate { offset, limit } = event {
                sink.borrow_mut().push((*offset, *limit));
            }
        })
        .detach();
        *out.borrow_mut() = Some(grid.clone());
        Host(grid)
    });
    let grid = slot.borrow_mut().take().expect("grid");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1400.), px(500.)));
    cx.run_until_parked();
    Mounted { grid, cx, pages }
}

fn paged_source(rows: usize, offset: usize) -> GridSource {
    GridSource {
        page_offset: offset,
        page_size: 100,
        all_rows_loaded: false,
        sql: "select a, b from t".into(),
        ..GridSource::new(ints(rows))
    }
}

/// A count the test answers by hand.
fn manual_count() -> (CountProvider, Rc<RefCell<Vec<oneshot::Sender<Result<Option<u64>, String>>>>>) {
    let senders: Rc<RefCell<Vec<oneshot::Sender<Result<Option<u64>, String>>>>> = Rc::default();
    let out = senders.clone();
    let provider: CountProvider = Rc::new(move |cx: &mut App| {
        let (tx, rx) = oneshot::channel();
        out.borrow_mut().push(tx);
        cx.background_executor().spawn(async move { rx.await.unwrap_or(Ok(None)) })
    });
    (provider, senders)
}

/// `grid grid-cols-[max-content_minmax(0,1fr)_max-content] gap-2 px-3 py-1 border-t text-xs`. The
/// height follows Vue's tallest control, the `h-6` Export trigger: 4 + 24 + 4 + 1 = 33 px (the
/// brief's 25 px counts the text line only).
#[gpui_kit::test]
fn footer_is_33px_three_columns(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 0));
    let footer = m.bounds("grid-footer");
    assert_eq!(footer.size.height, px(FOOTER_HEIGHT));
    let rows = m.bounds("grid-footer-rows");
    assert_eq!(rows.left(), footer.left() + px(12.), "px-3");
    let sql = m.bounds("grid-footer-sql");
    let pager = m.bounds("grid-pagination");
    assert!(rows.right() < sql.left() && sql.right() < pager.left(), "left, middle, right");
    assert!((pager.right() - (footer.right() - px(12.))).abs() <= px(0.5), "px-3 on the right");
    assert_eq!(m.bounds("grid-export").size.height, px(24.), "the Export trigger is h-6");
}

#[gpui_kit::test]
fn pager_buttons_20px_input_56px(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 0));
    for id in ["grid-page-first", "grid-page-prev", "grid-page-next", "grid-page-last"] {
        let button = m.bounds(id);
        assert_eq!((button.size.width, button.size.height), (px(20.), px(20.)), "{id}");
    }
    let input = m.bounds("grid-page-input");
    assert_eq!((input.size.width, input.size.height), (px(56.), px(20.)));
}

#[gpui_kit::test]
fn page_size_trigger_20px(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 0));
    assert_eq!(m.bounds("grid-page-size").size.height, px(20.));
    m.click("grid-page-size");
    assert_eq!(m.bounds("grid-page-size-menu").size.width, px(144.), "w-36");
    for size in ["50", "100", "500", "1000"] {
        let id: &'static str = Box::leak(format!("grid-page-size-option-{size}").into_boxed_str());
        assert!(m.cx.debug_bounds(id).is_some(), "{id}");
    }
}

/// A count started for one result is dropped when a new run's result arrives first.
#[gpui_kit::test]
fn stale_count_is_dropped(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 0));
    let (provider, senders) = manual_count();
    m.props(FooterProps { revision: 1, count: Some(provider.clone()), has_page: true, ..FooterProps::default() });
    m.click("grid-footer-count-action");
    assert_eq!(senders.borrow().len(), 1, "the count started");
    // A re-run: new revision.
    m.props(FooterProps { revision: 2, count: Some(provider), has_page: true, ..FooterProps::default() });
    let sender = senders.borrow_mut().remove(0);
    let _ = sender.send(Ok(Some(250)));
    m.cx.run_until_parked();
    let grid = m.grid.clone();
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).manual_total()), None, "the stale count is ignored");
}

/// A9: a refresh keeps the grid revision (no re-key), so its own invalidation must drop a count
/// on its way and the one shown (`prepareFullReload` -> `invalidateManualTotalRowCount`,
/// `DG:4085-4088`).
#[gpui_kit::test]
fn refresh_drops_the_count_in_flight(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 0));
    let (provider, senders) = manual_count();
    m.props(FooterProps { revision: 1, count: Some(provider), has_page: true, ..FooterProps::default() });
    m.click("grid-footer-count-action");
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.refresh(cx)));
    let _ = senders.borrow_mut().remove(0).send(Ok(Some(250)));
    m.cx.run_until_parked();
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).manual_total()), None, "the count belongs to the old rows");
}

/// A page keeps the grid's own count (`DG:4085`: only a refresh or a new run drops it).
#[gpui_kit::test]
fn count_survives_a_page_and_failure_toasts(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 0));
    let (provider, senders) = manual_count();
    m.props(FooterProps { revision: 1, count: Some(provider.clone()), has_page: true, ..FooterProps::default() });
    m.click("grid-footer-count-action");
    let _ = senders.borrow_mut().remove(0).send(Ok(Some(250)));
    m.cx.run_until_parked();
    let grid = m.grid.clone();
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).manual_total()), Some(250));
    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_source(paged_source(100, 100), cx)));
    m.cx.run_until_parked();
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).manual_total()), Some(250), "kept across pages");
    // The recount fails: the toast, and the total stays.
    m.click("grid-footer-count-button");
    let _ = senders.borrow_mut().remove(0).send(Err("boom".into()));
    m.cx.run_until_parked();
    let toast = m.cx.update(|_, cx| crate::workspace::title_bar::Toast::message(cx));
    assert_eq!(toast.as_deref(), Some("Count failed: boom"));
}

#[gpui_kit::test]
fn next_and_last_emit_pages(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 100));
    m.props(FooterProps { revision: 1, total_rows: Some(450), has_page: true, ..FooterProps::default() });
    m.click("grid-page-next");
    m.click("grid-page-prev");
    m.click("grid-page-first");
    m.click("grid-page-last");
    assert_eq!(*m.pages.borrow(), [(200, 100), (0, 100), (0, 100), (400, 100)]);
}

#[gpui_kit::test]
fn selection_summary_in_footer(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(10, 0));
    assert!(m.cx.debug_bounds("grid-selection-summary").is_none(), "no selection, no summary");
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.select_all_cells(cx)));
    m.cx.run_until_parked();
    let summary = m.bounds("grid-selection-summary");
    let pager = m.bounds("grid-page-size");
    assert!(summary.right() <= pager.left(), "the summary comes first in the right cluster");
}

#[gpui_kit::test]
fn export_menu_opens_the_native_save_panel(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(10, 0));
    m.click("grid-export");
    assert!(m.cx.debug_bounds("grid-export-menu").is_some());
    m.click("grid-export-item-0");
    assert!(m.pages.borrow().is_empty());
    // "Export Current Page CSV" needs no question: the next thing is the save panel (R1, `save()`).
    assert!(m.cx.did_prompt_for_new_path());
    assert!(m.grid.read_with(&m.cx, |grid, _| grid.export_busy()));
}

/// `native_save_panel_cancel_does_nothing`: cancelling the panel ends the export without a dialog,
/// a toast or a file, and the grid can export again.
#[gpui_kit::test]
fn native_save_panel_cancel_does_nothing(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(10, 0));
    m.click("grid-export");
    m.click("grid-export-item-0");
    assert!(m.cx.did_prompt_for_new_path());
    m.cx.simulate_new_path_selection(|_| None);
    m.cx.run_until_parked();
    assert!(!m.grid.read_with(&m.cx, |grid, _| grid.export_busy()));
    assert!(m.cx.debug_bounds("export-progress").is_none());
}

/// B1: a click on the page box focuses its input (the grid root's capture-phase mouse-down
/// must not swallow it); typing a page and pressing Enter paginates (`DataGridPagination.vue:131-141`).
#[gpui_kit::test]
fn clicking_page_box_focuses_it_and_enter_paginates(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 0));
    // The page box is enabled only when the host says the result pages (`has_page`).
    m.props(FooterProps { has_page: true, ..FooterProps::default() });
    m.click("grid-page-input");
    let input = m.grid.read_with(&m.cx, |grid, cx| grid.footer.page_input.focus_handle(cx));
    assert!(m.cx.update(|window, _| input.is_focused(window)), "the page input has focus after the click");
    // The box already shows page 1: select it so the typed digit replaces it.
    m.cx.simulate_keystrokes("cmd-a");
    m.cx.simulate_input("2");
    m.cx.simulate_keystrokes("enter");
    m.cx.run_until_parked();
    assert_eq!(m.pages.borrow().last().copied(), Some((100, 100)));
}

/// B1: the custom page-size box takes focus on click as well.
#[gpui_kit::test]
fn clicking_custom_page_size_box_focuses_it(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(100, 0));
    m.click("grid-page-size");
    m.click("grid-page-size-custom");
    let input = m.grid.read_with(&m.cx, |grid, cx| grid.footer.custom_input.focus_handle(cx));
    assert!(m.cx.update(|window, _| input.is_focused(window)));
}

/// B3: the all-NULL flags are computed once per result, not per call.
#[gpui_kit::test]
fn all_null_flags_are_cached_per_result(cx: &mut TestAppContext) {
    let mut m = mount(cx, paged_source(10, 0));
    let (first, second) = m.grid.read_with(&m.cx, |grid, _| {
        grid.all_null_count();
        let first = grid.all_null_cache_ptr();
        grid.all_null_count();
        grid.can_toggle_all_null_columns();
        (first, grid.all_null_cache_ptr())
    });
    assert!(first.is_some());
    assert_eq!(first, second, "later calls reuse the cached flags");
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_source(GridSource::new(ints(5)), cx)));
    m.cx.run_until_parked();
    let third = m.grid.read_with(&m.cx, |grid, _| {
        grid.all_null_count();
        grid.all_null_cache_ptr()
    });
    assert_ne!(first, third, "a new result recomputes the flags");
}

// ---------------------------------------------------------------- B3: pagination shortcuts

/// The shortcuts a user could set for the four paging ids (they have no default key).
fn paging_keys(infinite_scroll: bool) -> serde_json::Value {
    json!({
        "infiniteScroll": infinite_scroll,
        "shortcuts": {
            "goToFirstPage": "Ctrl+Alt+A",
            "goToPreviousPage": "Ctrl+Alt+B",
            "goToNextPage": "Ctrl+Alt+C",
            "goToLastPage": "Ctrl+Alt+D",
        },
    })
}

/// A grid on page 3 of 5 (450 rows, 100 a page) whose paging keys are `paging_keys`, with the
/// focus on the grid root.
fn paging_grid(cx: &mut TestAppContext, infinite_scroll: bool, has_page: bool) -> Mounted {
    cx.update(|cx| {
        cx.set_global(crate::settings::editor::EditorSettingsView::from_stored(
            Some(&paging_keys(infinite_scroll)),
            crate::settings::editor::Platform::Other,
        ))
    });
    let mut m = mount(cx, paged_source(100, 200));
    m.props(FooterProps { revision: 1, total_rows: Some(450), has_page, ..FooterProps::default() });
    let handle = m.grid.read_with(&m.cx, |grid, cx| grid.focus_handle(cx));
    m.cx.update(|window, cx| window.focus(&handle, cx));
    m.cx.run_until_parked();
    m
}

/// `handleGridPaginationShortcut` (`DG:3405-3418`): each registry id pages the result.
#[gpui_kit::test]
fn paging_shortcuts_go_to_first_previous_next_last(cx: &mut TestAppContext) {
    let mut m = paging_grid(cx, false, true);
    for keys in ["ctrl-alt-c", "ctrl-alt-b", "ctrl-alt-a", "ctrl-alt-d"] {
        m.cx.simulate_keystrokes(keys);
        m.cx.run_until_parked();
    }
    assert_eq!(*m.pages.borrow(), [(300, 100), (100, 100), (0, 100), (400, 100)]);
}

/// First and previous need a page behind them, next and last a page ahead (`DG:3409-3412`).
#[gpui_kit::test]
fn paging_shortcuts_stop_at_the_ends(cx: &mut TestAppContext) {
    let mut m = paging_grid(cx, false, true);
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_source(paged_source(100, 0), cx)));
    m.cx.run_until_parked();
    m.cx.simulate_keystrokes("ctrl-alt-a");
    m.cx.simulate_keystrokes("ctrl-alt-b");
    m.cx.run_until_parked();
    assert!(m.pages.borrow().is_empty(), "page 1 has nothing before it");
    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_source(paged_source(50, 400), cx)));
    m.cx.run_until_parked();
    m.cx.simulate_keystrokes("ctrl-alt-c");
    m.cx.simulate_keystrokes("ctrl-alt-d");
    m.cx.run_until_parked();
    assert!(m.pages.borrow().is_empty(), "the last page has nothing after it");
}

/// `!props.paginationEnabled || infiniteScrollEnabled` returns false (`DG:3406`).
#[gpui_kit::test]
fn paging_shortcuts_need_paging_without_infinite_scroll(cx: &mut TestAppContext) {
    let mut unpaged = paging_grid(cx, false, false);
    unpaged.cx.simulate_keystrokes("ctrl-alt-c");
    unpaged.cx.run_until_parked();
    assert!(unpaged.pages.borrow().is_empty(), "the result does not page");
}

#[gpui_kit::test]
fn paging_shortcuts_are_off_with_infinite_scroll(cx: &mut TestAppContext) {
    let mut m = paging_grid(cx, true, true);
    m.cx.simulate_keystrokes("ctrl-alt-c");
    m.cx.run_until_parked();
    assert!(m.pages.borrow().is_empty());
}

/// `gridPaginationBusy` (`DG:3406`): while a count or a page load is in flight the paging keys do
/// nothing, so a held key cannot stack overlapping loads.
#[gpui_kit::test]
fn paging_shortcuts_wait_while_a_load_is_in_flight(cx: &mut TestAppContext) {
    let mut m = paging_grid(cx, false, true);
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.update(cx, |grid, _| grid.footer.manual_loading = true));
    for keys in ["ctrl-alt-c", "ctrl-alt-b", "ctrl-alt-a", "ctrl-alt-d"] {
        m.cx.simulate_keystrokes(keys);
    }
    m.cx.run_until_parked();
    assert!(m.pages.borrow().is_empty(), "busy: no page is asked for");
    m.cx.update(|_, cx| grid.update(cx, |grid, _| grid.footer.manual_loading = false));
    m.cx.simulate_keystrokes("ctrl-alt-c");
    m.cx.run_until_parked();
    assert_eq!(*m.pages.borrow(), [(300, 100)], "idle again: the key pages");
}
