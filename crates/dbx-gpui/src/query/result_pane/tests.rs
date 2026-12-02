//! Result pane tests: metrics (`CA:1391-1484`), behaviour and the model rules.
//! Written, not run, in P2.4 (the checkpoint run does).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dbx_core::backend_error::BackendError;
use dbx_core::db::QueryResult;
use gpui_kit::{px, size, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;

use super::header::{run_key_target, run_menu_items};
use super::views::{
    group_digits, is_connection_timeout_message, is_query_timeout_message, messages_button_texts, recovery_state,
    severity_tone, status_tone, summary_rows_text, summary_time_text, timeout_action, toolbar_compact, Tone,
};
use super::*;
use crate::grid::CompactResult;
use crate::i18n::backend_errors::{translate_any_backend_error, BackendErrorOrString};
use crate::i18n::{I18n, Locale};
use crate::query::results::{summary_items_of, tabular_items_of};
use crate::query::results::{BatchExecution, BatchItem, BatchStatus, Outcome};

fn translate(key: &str, _: &[(&str, &str)]) -> String {
    key.to_string()
}

fn result(columns: &[&str], rows: usize) -> QueryResult {
    let rows: Vec<_> = (0..rows).map(|i| columns.iter().map(|_| json!(i)).collect::<Vec<_>>()).collect();
    serde_json::from_value(json!({
        "columns": columns, "rows": rows, "affected_rows": 0, "execution_time_ms": 3,
    }))
    .expect("result")
}

fn dml(affected: u64, ms: u64) -> QueryResult {
    serde_json::from_value(json!({
        "columns": [], "rows": [], "affected_rows": affected, "execution_time_ms": ms,
    }))
    .expect("dml result")
}

fn with_messages(messages: serde_json::Value) -> QueryResult {
    serde_json::from_value(json!({
        "columns": [], "rows": [], "affected_rows": 0, "execution_time_ms": 1, "messages": messages,
    }))
    .expect("message result")
}

pub(super) fn labelled(columns: &[&str], rows: usize, label: &str, statement: &str, index: usize) -> ResultSet {
    let mut set = ResultSet::new(result(columns, rows));
    set.source_label = Some(label.into());
    set.source_statement = Some(statement.into());
    set.statement_index = Some(index);
    set.source_from = Some(index * 10);
    set.source_to = Some(index * 10 + 8);
    set
}

pub(super) struct Harness {
    pub(super) model: Entity<ResultModel>,
    pub(super) pane: Entity<ResultPane>,
    pub(super) cx: VisualTestContext,
    events: Rc<RefCell<Vec<ResultPaneEvent>>>,
}

pub(super) fn harness(cx: &mut TestAppContext, auto_keep: bool, mode: RunDisplayMode) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
    });
    let slot: Rc<RefCell<Option<(Entity<ResultModel>, Entity<ResultPane>)>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        crate::theme::apply(window, cx);
        let model = cx.new(|_| ResultModel::new(auto_keep, mode));
        let pane = cx.new(|cx| ResultPane::new(model.clone(), window, cx));
        *out.borrow_mut() = Some((model, pane.clone()));
        gpui_kit::component::Root::new(pane, window, cx)
    });
    let (model, pane) = slot.borrow_mut().take().expect("pane");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(500.)));
    let events: Rc<RefCell<Vec<ResultPaneEvent>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&pane, move |_, event: &ResultPaneEvent, _| sink.borrow_mut().push(event.clone())).detach();
    });
    Harness { model, pane, cx, events }
}

impl Harness {
    /// One finished execution that produced `sets`.
    pub(super) fn run(&mut self, sql: &str, sets: Vec<ResultSet>) {
        let model = self.model.clone();
        self.cx.update(|_, cx| {
            model.update(cx, |model, cx| {
                // Two changes, like the app: the watcher of `ContentArea.vue` opens the pane on the
                // change that starts the run, and a begin+finish in one change never shows it.
                let ticket = model.update_results(cx, |results| results.begin(sql, false, None));
                model.update_results(cx, |results| {
                    results.finish(&ticket, Outcome::Results(sets), &translate);
                })
            })
        });
        self.cx.run_until_parked();
    }

    fn begin(&mut self, sql: &str, batch: Option<BatchExecution>) -> super::super::results::ExecutionTicket {
        let model = self.model.clone();
        let ticket = self.cx.update(|_, cx| {
            model.update(cx, |model, cx| model.update_results(cx, |results| results.begin(sql, false, batch)))
        });
        self.cx.run_until_parked();
        ticket
    }

    pub(super) fn bounds(&mut self, selector: &'static str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no element {selector}"))
    }

    pub(super) fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    pub(super) fn click(&mut self, selector: &'static str) {
        let center = self.bounds(selector).center();
        self.cx.simulate_click(center, Modifiers::none());
        self.cx.run_until_parked();
    }

    pub(super) fn snapshot(&mut self) -> Snapshot {
        let model = self.model.clone();
        self.cx.update(|_, cx| Snapshot::take(model.read(cx)))
    }

    pub(super) fn set_view(&mut self, view: OutputView) {
        let model = self.model.clone();
        self.cx.update(|_, cx| model.update(cx, |model, cx| model.set_view(view, cx)));
        self.cx.run_until_parked();
    }
}

pub(super) fn three_selects() -> Vec<ResultSet> {
    vec![
        labelled(&["a"], 2, "main.t1", "select * from t1", 0),
        labelled(&["b"], 2, "main.t2", "select * from t2", 1),
        labelled(&["c"], 2, "main.t3", "select * from t3", 2),
    ]
}

fn run_infos(pinned: &[bool], active: usize) -> Vec<RunInfo> {
    pinned
        .iter()
        .enumerate()
        .map(|(i, pinned)| RunInfo {
            id: i as u64 + 1,
            title: format!("Run {}", i + 1),
            sequence: i as u32 + 1,
            active: i == active,
            pinned: *pinned,
        })
        .collect()
}

// ---- header ----

/// `flex h-10 items-center gap-1 border-b bg-muted/20 px-2`; buttons are `h-6 w-7`.
#[gpui_kit::test]
fn header_metrics_and_order(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", three_selects());

    assert_eq!(h.bounds("result-header").size.height, px(HEADER_HEIGHT));
    for id in ["result-pin", "result-close", "result-hide-pane", "result-view-options"] {
        let size = h.bounds(id).size;
        assert_eq!((size.width, size.height), (px(ICON_BUTTON_W), px(ICON_BUTTON_H)), "{id}");
    }
    let x = |h: &mut Harness, id| h.bounds(id).origin.x;
    let (pin, close, chip, wrench, hide) = (
        x(&mut h, "result-pin"),
        x(&mut h, "result-close"),
        x(&mut h, "result-set-chip-1"),
        x(&mut h, "result-view-options"),
        x(&mut h, "result-hide-pane"),
    );
    assert!(pin < close && close < chip && chip < wrench && wrench < hide);

    // Auto-keep captures the displayed result as a run: runs sit between the separators.
    h.click("result-pin");
    assert!(h.has("result-run-1"));
    let (pin, run, chip) = (x(&mut h, "result-pin"), x(&mut h, "result-run-1"), x(&mut h, "result-set-chip-1"));
    assert!(pin < run && run < chip);
    assert!(!h.has("result-close"), "close is hidden on an active run");
    // The run pill is `h-7`; its `h-full` button sits inside the 1 px border (26 px).
    assert_eq!(h.bounds("result-run-pill-1").size.height, px(28.));
    assert_eq!(h.bounds("result-run-1").size.height, px(26.));
}

#[gpui_kit::test]
fn pin_toggle_toasts_and_fills(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", three_selects());

    h.click("result-pin");
    assert!(h.snapshot().auto_keep);
    let message = h.cx.update(|_, cx| Toast::message(cx));
    let expected = h.cx.update(|_, cx| t(cx, "tabs.autoKeepResultsEnabled"));
    assert_eq!(message, Some(expected));

    h.click("result-pin");
    assert!(!h.snapshot().auto_keep);
    let message = h.cx.update(|_, cx| Toast::message(cx));
    let expected = h.cx.update(|_, cx| t(cx, "tabs.autoKeepResultsDisabled"));
    assert_eq!(message, Some(expected));
}

#[gpui_kit::test]
fn close_hidden_while_executing_or_on_active_run(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", three_selects());
    assert!(h.has("result-close"));

    // Running hides it.
    h.begin("select 2", None);
    assert!(!h.has("result-close"));
    assert!(h.snapshot().executing);

    // Clicking it resets the view to `result` and clears the result.
    h.run("select 3", three_selects());
    h.set_view(OutputView::Summary);
    h.click("result-close");
    assert_eq!(h.snapshot().view, OutputView::Result);
    assert!(!h.snapshot().has_result);
}

#[test]
fn run_key_target_wraps_and_jumps() {
    assert_eq!(run_key_target("left", 0, 3), Some(2));
    assert_eq!(run_key_target("left", 2, 3), Some(1));
    assert_eq!(run_key_target("right", 2, 3), Some(0));
    assert_eq!(run_key_target("right", 0, 3), Some(1));
    assert_eq!(run_key_target("home", 2, 3), Some(0));
    assert_eq!(run_key_target("end", 0, 3), Some(2));
    assert_eq!(run_key_target("x", 0, 3), None);
    assert_eq!(run_key_target("end", 0, 0), None);
}

#[gpui_kit::test]
fn run_tabs_visuals_and_keyboard(cx: &mut TestAppContext) {
    let mut h = harness(cx, true, RunDisplayMode::Tabs);
    h.run("select 1", three_selects());
    h.run("select 2", three_selects());
    h.run("select 3", three_selects());
    let ids: Vec<u64> = h.snapshot().runs.iter().map(|run| run.id).collect();
    assert!(ids.len() >= 2, "auto-keep keeps every result as a run");
    for id in &ids {
        assert!(h.has(leak(format!("result-run-{id}"))));
        assert!(h.has(leak(format!("result-run-close-{id}"))));
    }
    // Pills are `h-7`, the per-run X is `h-5 w-5`.
    assert_eq!(h.bounds(leak(format!("result-run-pill-{}", ids[0]))).size.height, px(28.));
    assert_eq!(h.bounds(leak(format!("result-run-close-{}", ids[0]))).size.width, px(20.));

    // Click selects the run and returns the view to `result`.
    h.set_view(OutputView::Summary);
    h.click(leak(format!("result-run-{}", ids[0])));
    let snap = h.snapshot();
    assert_eq!(snap.view, OutputView::Result);
    assert!(snap.runs.iter().find(|run| run.id == ids[0]).is_some_and(|run| run.active));

    // ArrowRight on the focused first tab activates the second.
    let pane = h.pane.clone();
    let first = ids[0];
    h.cx.update(|window, cx| {
        let handle =
            pane.update(cx, |pane, cx| pane.run_focus.entry(first).or_insert_with(|| cx.focus_handle()).clone());
        window.focus(&handle, cx);
    });
    h.cx.simulate_keystrokes("right");
    let snap = h.snapshot();
    assert!(snap.runs.iter().find(|run| run.id == ids[1]).is_some_and(|run| run.active));

    // The per-run X removes the run.
    h.click(leak(format!("result-run-close-{}", ids[1])));
    assert!(h.snapshot().runs.iter().all(|run| run.id != ids[1]));
}

/// `CA:771-784` is keyed on `activeOutputView` too: `selectResultRun` asks for `result`, and over a
/// run without a table the watcher turns it into the run's default view.
#[gpui_kit::test]
fn switching_to_a_run_without_a_table_lands_on_its_default_view(cx: &mut TestAppContext) {
    let mut h = harness(cx, true, RunDisplayMode::Tabs);
    h.run("select 1", vec![labelled(&["a"], 2, "main.t1", "select 1", 0)]);
    let mut update = ResultSet::new(dml(3, 4));
    update.source_statement = Some("update t set a = 1".into());
    update.statement_index = Some(0);
    h.run("update t set a = 1", vec![update]);
    let ids: Vec<u64> = h.snapshot().runs.iter().map(|run| run.id).collect();
    assert_eq!(ids.len(), 2, "auto-keep kept both runs");

    // On the SELECT run, the user picks Summary; then clicks the DML run.
    h.click(leak(format!("result-run-{}", ids[0])));
    assert_eq!(h.snapshot().view, OutputView::Result);
    h.set_view(OutputView::Summary);
    h.click(leak(format!("result-run-{}", ids[1])));
    let snap = h.snapshot();
    assert!(snap.runs.iter().find(|run| run.id == ids[1]).is_some_and(|run| run.active));
    assert_eq!(snap.view, OutputView::Summary, "no table: the Summary, not an empty Table Data view");
    assert!(h.has("summary-row-0"));
    // Back on the SELECT run, `result` stays.
    h.click(leak(format!("result-run-{}", ids[0])));
    assert_eq!(h.snapshot().view, OutputView::Result);
}

/// Closing a run that leaves no list-mode runs closes the run-list menu; Escape closes it too.
#[gpui_kit::test]
fn run_list_closes_on_escape_and_with_its_trigger(cx: &mut TestAppContext) {
    let mut h = harness(cx, true, RunDisplayMode::List);
    h.run("select 1", three_selects());
    h.click("result-runs-list");
    assert!(h.has("result-runs-menu"));
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.has("result-runs-menu"), "Escape closes the menu");

    h.click("result-runs-list");
    assert!(h.has("result-runs-menu"));
    let model = h.model.clone();
    h.cx.update(|_, cx| model.update(cx, |model, cx| model.update_results(cx, |results| results.clear())));
    h.cx.run_until_parked();
    let pane = h.pane.clone();
    assert!(!h.cx.update(|_, cx| pane.read(cx).run_list_open()), "no runs: the menu closed with its trigger");
}

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// `resultRunContextMenuItems`: order, separator and disabled rules.
#[gpui_kit::test]
fn run_context_menu_matches_vue(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(I18n::new(Locale::En)));
    let en = I18n::new(Locale::En);
    let rows = |runs: &[RunInfo], id: u64, cx: &mut TestAppContext| -> Vec<(String, bool, bool)> {
        cx.update(|cx| {
            run_menu_items(runs, id, cx).into_iter().map(|i| (i.label.to_string(), i.disabled, i.separator)).collect()
        })
    };

    // Three runs, the middle one pinned.
    let runs = run_infos(&[false, true, false], 1);
    let items = rows(&runs, 2, cx);
    assert_eq!(items.len(), 6);
    assert_eq!(items[0].0, en.translate("tabs.unpinResultRun", &[]), "a pinned run offers Unpin");
    assert_eq!(items[1].0, en.translate("tabs.unpinAllResultRuns", &[]));
    assert!(items[2].2, "separator after the two pin rows");
    assert_eq!(items[3].0, en.translate("tabs.closeOtherResultRuns", &[]));
    assert_eq!(items[4].0, en.translate("tabs.closeResultRunsToLeft", &[]));
    assert_eq!(items[5].0, en.translate("tabs.closeResultRunsToRight", &[]));
    assert!(!items[1].1, "unpin all is enabled while a run is pinned");
    assert!(!items[3].1 && !items[4].1 && !items[5].1, "a middle run can close others, left and right");

    // An unpinned run offers Pin.
    let items = rows(&runs, 1, cx);
    assert_eq!(items[0].0, en.translate("tabs.pinResultRun", &[]));
    assert!(items[4].1, "the first run has nothing to its left");

    // The last run has nothing to its right; nothing pinned disables unpin all.
    let runs = run_infos(&[false, false, false], 0);
    assert!(rows(&runs, 3, cx)[5].1);
    assert!(rows(&runs, 1, cx)[1].1);
    // A single run cannot close others.
    let runs = run_infos(&[false], 0);
    assert!(rows(&runs, 1, cx)[3].1);
}

#[gpui_kit::test]
fn run_list_mode_from_setting(cx: &mut TestAppContext) {
    assert_eq!(RunDisplayMode::from_setting("list"), RunDisplayMode::List);
    assert_eq!(RunDisplayMode::from_setting("tabs"), RunDisplayMode::Tabs);

    let mut h = harness(cx, true, RunDisplayMode::List);
    h.run("select 1", three_selects());
    h.run("select 2", three_selects());
    assert!(h.has("result-runs-list"), "the dropdown trigger replaces the tab strip");
    assert!(!h.has("result-runs-scroll"));
    assert!(!h.has("result-runs-menu"));
    assert!(h.bounds("result-runs-list").size.width <= px(192.), "max-w-48");

    h.click("result-runs-list");
    assert!(h.has("result-runs-menu"));
    assert_eq!(h.bounds("result-runs-menu").size.width, px(192.), "w-48");
}

// ---- chips ----

/// Acceptance: three SELECTs give three chips; a chip click activates its result and previews its
/// statement. (The chip colours are not probed here; scenario S7 checks them.)
#[gpui_kit::test]
fn chips_for_multi_statement(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1; select 2; select 3", three_selects());

    for n in 1..=3 {
        let id: &'static str = Box::leak(format!("result-set-chip-{n}").into_boxed_str());
        assert!(h.has(id), "chip {n}");
        assert_eq!(h.bounds(id).size.height, px(24.), "h-6");
    }
    assert!(!h.has("result-set-chip-4"));
    assert!(h.has("result-all-results"), "more than one chip adds the All results button");

    let snap = h.snapshot();
    assert_eq!(snap.items.len(), 3);
    assert_eq!(snap.view, OutputView::Result);
    assert_eq!(snap.active_index, 0, "the first result with columns is active");

    h.click("result-set-chip-2");
    let snap = h.snapshot();
    assert_eq!(snap.active_index, 1);
    assert_eq!(snap.view, OutputView::Result);
    assert!(h.events.borrow().contains(&ResultPaneEvent::PreviewStatement(Some((10, 18)))));
}

#[gpui_kit::test]
fn single_result_shows_one_chip_with_table_label(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![labelled(&["a"], 1, "main.t1", "select * from t1", 0)]);

    assert!(h.has("result-set-chip-1"));
    assert!(!h.has("result-set-chip-2"));
    assert!(!h.has("result-all-results"), "the All results button needs more than one item");
    let snap = h.snapshot();
    assert_eq!(snap.items[0].label.as_deref(), Some("main.t1"));
    assert_eq!(snap.items[0].display_label.as_deref(), Some("main.t1"));
}

#[test]
fn filter_items_search_by_ordinal_and_text() {
    let sets = three_selects();
    let items = tabular_items_of(&sets);
    let statements: Vec<Option<String>> = sets.iter().map(|set| set.source_statement.clone()).collect();
    let n_label = |n: usize| format!("Result {n}");
    let keep = |query: &str| filter_items(&items, &statements, query, n_label);

    assert_eq!(keep(""), vec![0, 1, 2]);
    assert_eq!(keep("  "), vec![0, 1, 2]);
    // A number is an exact ordinal, not a substring of "select * from t2".
    assert_eq!(keep("2"), vec![1]);
    assert_eq!(keep("10"), Vec::<usize>::new());
    assert_eq!(keep("main.t3"), vec![2]);
    assert_eq!(keep("FROM T1"), vec![0]);
    assert_eq!(keep("result 3"), vec![2]);
    assert_eq!(keep("zzz"), Vec::<usize>::new());
}

#[test]
fn list_keyboard_follows_vue() {
    // From the search box.
    assert_eq!(next_list_index("down", None, 3), Some(ListMove::Row(0)));
    assert_eq!(next_list_index("up", None, 3), Some(ListMove::Row(2)));
    // In the list.
    assert_eq!(next_list_index("up", Some(0), 3), Some(ListMove::Search));
    assert_eq!(next_list_index("down", Some(0), 3), Some(ListMove::Row(1)));
    assert_eq!(next_list_index("down", Some(2), 3), Some(ListMove::Row(2)), "clamped");
    assert_eq!(next_list_index("home", Some(2), 3), Some(ListMove::Row(0)));
    assert_eq!(next_list_index("end", Some(0), 3), Some(ListMove::Row(2)));
    assert_eq!(next_list_index("down", None, 0), None);
}

#[gpui_kit::test]
fn all_results_popover_search_by_ordinal_and_text(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1; select 2; select 3", three_selects());

    h.click("result-all-results");
    assert!(h.has("result-all-popover"));
    assert_eq!(h.bounds("result-all-popover").size.width, px(384.), "w-96");
    for n in 1..=3 {
        let id: &'static str = Box::leak(format!("result-all-row-{n}").into_boxed_str());
        assert!(h.has(id), "row {n}");
    }

    // Search by ordinal.
    let pane = h.pane.clone();
    h.cx.update(|window, cx| {
        let search = pane.read(cx).nav.search.clone();
        search.update(cx, |input, cx| input.set_value("2", window, cx));
    });
    h.cx.run_until_parked();
    assert!(h.has("result-all-row-2"));
    assert!(!h.has("result-all-row-1") && !h.has("result-all-row-3"));

    // Choosing a row selects it, closes the popover and previews the statement.
    h.click("result-all-row-2");
    assert!(!h.has("result-all-popover"));
    assert_eq!(h.snapshot().active_index, 1);

    // Reopening resets the search; no match shows the empty text.
    h.click("result-all-results");
    let search_text = h.cx.update(|_, cx| pane.read(cx).search_text(cx));
    assert_eq!(search_text, "");
    h.cx.update(|window, cx| {
        let search = pane.read(cx).nav.search.clone();
        search.update(cx, |input, cx| input.set_value("nothing", window, cx));
    });
    h.cx.run_until_parked();
    assert!(!h.has("result-all-row-1"));
}

/// `onSearchKeydown` / `onListKeydown` while the search box keeps the focus: the Input binds Up,
/// Down, Home and End, so the popover takes them in the capture phase (`capture_list_keys`).
#[gpui_kit::test]
fn all_results_popover_keyboard(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1; select 2; select 3", three_selects());
    h.click("result-all-results");
    assert!(h.has("result-all-popover"));
    let pane = h.pane.clone();
    let focused = |h: &mut Harness| h.cx.update(|_, cx| pane.read(cx).nav.focused);
    let press = |h: &mut Harness, key: &str| {
        h.cx.simulate_keystrokes(key);
        h.cx.run_until_parked();
    };

    press(&mut h, "down");
    assert_eq!(focused(&mut h), Some(0), "ArrowDown from the search box goes to the first row");
    press(&mut h, "end");
    assert_eq!(focused(&mut h), Some(2));
    press(&mut h, "home");
    assert_eq!(focused(&mut h), Some(0));
    press(&mut h, "up");
    assert_eq!(focused(&mut h), None, "ArrowUp on the first row returns to the search box");
    press(&mut h, "up");
    assert_eq!(focused(&mut h), Some(2), "ArrowUp from the search box goes to the last row");
    press(&mut h, "enter");
    assert!(!h.has("result-all-popover"), "Enter picks the row and closes");
    assert_eq!(h.snapshot().active_index, 2);

    // Escape closes without picking.
    h.click("result-all-results");
    press(&mut h, "down");
    press(&mut h, "escape");
    assert!(!h.has("result-all-popover"));
    assert_eq!(h.snapshot().active_index, 2);
}

// ---- hide / show ----

#[gpui_kit::test]
fn hide_and_show_results_pane(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", three_selects());
    assert!(h.has("result-header"));
    let model = h.model.clone();
    assert!(h.cx.update(|_, cx| show_pill(&model, cx).is_none()), "no pill while the pane is open");

    h.click("result-hide-pane");
    assert!(!h.has("result-header"));
    assert!(!h.cx.update(|_, cx| model.read(cx).pane_open()));
    assert!(h.cx.update(|_, cx| show_pill(&model, cx).is_some()), "output + hidden pane shows the pill");

    h.cx.update(|_, cx| model.update(cx, |m, cx| m.set_pane_open(true, cx)));
    h.cx.run_until_parked();
    assert!(h.has("result-header"));
    assert!(h.cx.update(|_, cx| show_pill(&model, cx).is_none()));
}

#[gpui_kit::test]
fn running_reopens_pane(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", three_selects());
    h.click("result-hide-pane");
    assert!(!h.has("result-header"));

    h.begin("select 2", None);
    assert!(h.has("result-header"), "a run opens the pane (CA:786-791)");
    // A hide while running stays hidden until the next run starts.
    h.click("result-hide-pane");
    assert!(!h.has("result-header"));
}

// ---- Summary ----

fn batch_of(statuses: &[BatchStatus]) -> BatchExecution {
    let items: Vec<BatchItem> = statuses
        .iter()
        .enumerate()
        .map(|(i, status)| BatchItem::new(i, &format!("select {i}"), i * 10, i * 10 + 8, *status))
        .collect();
    let completed = statuses.iter().filter(|s| matches!(s, BatchStatus::Success | BatchStatus::Error)).count();
    BatchExecution { execution_id: String::new(), total: statuses.len(), completed, items, continue_on_error: false }
}

#[gpui_kit::test]
fn summary_view_rows_and_progress(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let batch = batch_of(&[BatchStatus::Success, BatchStatus::Running, BatchStatus::Pending]);
    assert_eq!(super::views::percent_of(batch.completed, batch.total), 33);
    h.begin("select 0; select 1; select 2", Some(batch));
    h.set_view(OutputView::Summary);

    for row in 0..3 {
        let id: &'static str = Box::leak(format!("summary-row-{row}").into_boxed_str());
        assert!(h.has(id), "row {row}");
        assert!(h.bounds(id).size.height >= px(37.), "min row height");
    }
    assert!(h.has("summary-progress-fill"));
    let snap = h.snapshot();
    assert_eq!(snap.summary.len(), 3);
    assert_eq!(snap.batch, Some((1, 3)));
}

/// The summary is a computed value: built once per change of the results, and only for the Summary
/// view, not on every frame of a running script.
#[gpui_kit::test]
fn summary_is_built_once_per_change(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.begin("select 0; select 1", Some(batch_of(&[BatchStatus::Running, BatchStatus::Pending])));
    let model = h.model.clone();
    let (first, again, generation) = h.cx.update(|_, cx| {
        let model = model.read(cx);
        (model.summary(), model.summary(), model.generation())
    });
    assert!(Rc::ptr_eq(&first, &again), "the same items until the results change");
    assert_eq!(first.len(), 2);
    assert!(h.snapshot().summary.is_empty(), "the Result view does not build it");
    assert!(h.snapshot().can_show_summary);

    h.cx.update(|_, cx| model.update(cx, |model, cx| model.update_results(cx, |_| ())));
    let (next, next_generation) = h.cx.update(|_, cx| (model.read(cx).summary(), model.read(cx).generation()));
    assert!(!Rc::ptr_eq(&first, &next), "a change of the results builds it again");
    assert_eq!(next_generation, generation + 1);
    h.set_view(OutputView::Summary);
    assert_eq!(h.snapshot().summary.len(), 2);
}

#[test]
fn summary_cells_follow_vue() {
    assert_eq!(group_digits(0), "0");
    assert_eq!(group_digits(999), "999");
    assert_eq!(group_digits(1234567), "1,234,567");
    let sets = vec![ResultSet::new(dml(5, 12))];
    let item = &summary_items_of(&sets, None)[0];
    assert_eq!(summary_rows_text(item), "5");
    assert_eq!(summary_time_text(item), "12ms");
    let batch = batch_of(&[BatchStatus::Pending, BatchStatus::Running, BatchStatus::Skipped, BatchStatus::Error]);
    let items = summary_items_of(&[], Some(&batch));
    assert_eq!(summary_rows_text(&items[0]), "\u{2014}");
    assert_eq!(summary_rows_text(&items[1]), "\u{2014}");
    assert_eq!(summary_rows_text(&items[2]), "\u{2014}");
    assert_eq!(summary_rows_text(&items[3]), "0");
    assert_eq!(summary_time_text(&items[0]), "\u{2014}", "pending with no time");
    assert_eq!(summary_time_text(&items[3]), "0ms", "an error shows its time even at 0");
}

#[test]
fn status_and_severity_tones() {
    assert_eq!(status_tone(BatchStatus::Running), Tone::Primary);
    assert_eq!(status_tone(BatchStatus::Success), Tone::Success);
    assert_eq!(status_tone(BatchStatus::Error), Tone::Error);
    assert_eq!(status_tone(BatchStatus::Pending), Tone::Muted);
    assert_eq!(status_tone(BatchStatus::Skipped), Tone::Muted);
    assert_eq!(status_tone(BatchStatus::Cancelled), Tone::Warning);
    assert_eq!(severity_tone("ERROR"), Tone::Error);
    assert_eq!(severity_tone("Fatal"), Tone::Error);
    assert_eq!(severity_tone("panic"), Tone::Error);
    assert_eq!(severity_tone("WARNING"), Tone::Warning);
    assert_eq!(severity_tone("Warn"), Tone::Warning);
    assert_eq!(severity_tone("NOTICE"), Tone::Muted);
}

#[test]
fn recovery_bar_renders_disabled() {
    let mut batch = batch_of(&[BatchStatus::Success, BatchStatus::Error, BatchStatus::Skipped, BatchStatus::Pending]);
    batch.items[1].error_code = Some("DBX-JDBC-4001".into());
    assert_eq!(
        recovery_state(Some(&batch), false, true),
        Some(BatchRecovery { failed_statement_index: 1, remaining_statement_count: 2 })
    );
    assert_eq!(recovery_state(Some(&batch), true, true), None, "not while executing");
    assert_eq!(recovery_state(Some(&batch), false, false), None, "not in a manual transaction");
    batch.items[1].error_code = None;
    assert_eq!(recovery_state(Some(&batch), false, true), None, "only a recoverable failure");
    assert_eq!(recovery_state(None, false, true), None);
}

/// `isRecoverableStatementError` (`batchSqlRecovery.ts:10-13`): a native SQL failure (SQLite, PG,
/// MySQL ...) carries `diagnostics.category === "sql"` and code `DBX-JDBC-4002`, and shows the bar.
#[test]
fn recovery_bar_shows_for_native_sql_errors() {
    let error = dbx_core::backend_error::BackendError::from_sql_detail("no such table: missing_table");
    assert_eq!(crate::query::results::backend_error_category(&error).as_deref(), Some("sql"));
    let mut batch = batch_of(&[BatchStatus::Success, BatchStatus::Error, BatchStatus::Pending]);
    batch.items[1].error_code = Some(error.code().to_string());
    batch.items[1].error_category = crate::query::results::backend_error_category(&error);
    assert_eq!(
        recovery_state(Some(&batch), false, true),
        Some(BatchRecovery { failed_statement_index: 1, remaining_statement_count: 1 })
    );
    let legacy = dbx_core::backend_error::BackendError::from_legacy_backend("connection reset");
    batch.items[1].error_code = Some(legacy.code().to_string());
    batch.items[1].error_category = crate::query::results::backend_error_category(&legacy);
    assert_eq!(recovery_state(Some(&batch), false, true), None, "a backend failure is not recoverable");
}

// ---- Messages ----

#[gpui_kit::test]
fn messages_view_rows(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let messages = json!([
        {"severity": "NOTICE", "message": "table exists", "detail": "d", "hint": "h", "code": "42P07"},
        {"severity": "WARNING", "message": "careful"},
    ]);
    h.run("create table t()", vec![ResultSet::new(with_messages(messages))]);

    let snap = h.snapshot();
    assert_eq!(snap.message_count, 2);
    assert!(snap.can_show_messages);
    assert_eq!(snap.view, OutputView::Messages, "a message-only result opens the messages view");
    assert!(h.has("messages-row-0") && h.has("messages-row-1"));
    assert!(!h.has("messages-row-2"));
    assert!(h.has("view-messages"));
}

/// The Messages button reads `tabs.messages` with the count only in its badge
/// (`QueryResultViewSwitcher.vue:90-91`); "Messages (N)" is the tooltip text.
#[gpui_kit::test]
fn messages_button_shows_the_count_once(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let messages = json!([{"severity": "NOTICE", "message": "one"}, {"severity": "NOTICE", "message": "two"}]);
    h.run("create table t()", vec![ResultSet::new(with_messages(messages))]);
    let en = I18n::new(Locale::En);
    let (label, tooltip) = h.cx.update(|_, cx| messages_button_texts(2, cx));
    assert_eq!(label, en.translate("tabs.messages", &[]));
    assert_eq!(tooltip.to_string(), format!("{} (2)", en.translate("tabs.messages", &[])));
    let (label, tooltip) = h.cx.update(|_, cx| messages_button_texts(0, cx));
    assert_eq!(label, tooltip, "no count without messages");
    assert!(h.has("view-messages-badge"), "the count is in the badge");
}

// ---- Loading ----

#[test]
fn elapsed_seconds_have_two_decimals() {
    assert_eq!(format_elapsed_seconds(1234), "1.23");
    assert_eq!(format_elapsed_seconds(5), "0.01");
    assert_eq!(format_elapsed_seconds(0), "0.00");
}

#[gpui_kit::test]
fn loading_state_elapsed_and_stop(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.begin("select pg_sleep(30)", None);

    assert!(h.has("result-loading"));
    assert!(h.has("result-stop"));
    assert_eq!(h.bounds("result-stop").size.height, px(28.), "h-7");
    let model = h.model.clone();
    h.cx.update(|_, cx| model.update(cx, |m, _| m.backdate_start(Duration::from_millis(1500))));
    h.cx.run_until_parked();
    assert!(h.has("result-loading-elapsed"));
    let elapsed = h.cx.update(|_, cx| model.read(cx).elapsed_ms()).expect("clock");
    assert!(elapsed >= 1500);

    h.click("result-stop");
    assert!(h.events.borrow().contains(&ResultPaneEvent::Cancel));
}

#[gpui_kit::test]
fn stop_is_disabled_once_cancelling(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let ticket = h.begin("select 1", None);
    let model = h.model.clone();
    h.cx.update(|_, cx| {
        model.update(cx, |m, cx| {
            m.update_results(cx, |results| results.cancel_requested(&ticket.execution_id));
        })
    });
    h.cx.run_until_parked();
    assert!(!h.snapshot().can_cancel);
    h.events.borrow_mut().clear();
    h.click("result-stop");
    assert!(h.events.borrow().is_empty(), "a disabled Stop does nothing");
}

// ---- Empty ----

#[gpui_kit::test]
fn empty_state_texts(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let model = h.model.clone();
    h.cx.update(|_, cx| model.update(cx, |m, cx| m.set_pane_open(true, cx)));
    h.cx.run_until_parked();
    assert!(h.has("result-empty"));
    assert!(!h.has("result-header"), "no header without output");

    let i18n = I18n::new(Locale::En);
    let args = [("mod", shortcut_modifier())];
    assert_eq!(
        i18n.translate("editor.pressToExecute", &args),
        format!("Press {}+Enter to execute", shortcut_modifier())
    );
    assert!(i18n.translate("editor.pressToSaveSql", &args).contains(shortcut_modifier()));
}

// ---- Error ----

/// A structured backend error goes through `translateBackendError` (`toErrorResult`): the banner shows
/// the English catalog text, not the message key.
#[gpui_kit::test]
fn error_banner_shows_translated_message(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let en = I18n::new(Locale::En);
    let error = BackendError::from_manual_transaction_session_expired(30);
    let message = translate_any_backend_error(
        &|key: &str, args: &[(&str, &str)]| en.translate(key, args),
        &BackendErrorOrString::Structured(error.clone()),
        None,
    );
    assert!(!message.is_empty() && !message.contains(error.message_key()), "translated: {message}");
    assert!(message.contains("30"), "the parameter is filled in: {message}");

    let ticket = h.begin("select 1", None);
    let model = h.model.clone();
    h.cx.update(|_, cx| {
        model.update(cx, |m, cx| {
            m.update_results(cx, |results| {
                let set = ResultSet::error_result(&message, Some(error));
                results.finish(&ticket, Outcome::Error(set), &translate);
            })
        })
    });
    h.cx.run_until_parked();

    assert!(h.has("result-error"));
    assert!(h.has("result-error-message"));
    let snap = h.snapshot();
    let active = snap.active.expect("error set");
    assert!(active.set.is_error);
    assert_eq!(active.set.error_text(), message);
    assert!(!h.has("grid-footer"), "no grid footer on an error");
}

#[test]
fn timeout_buttons_follow_vue_classification() {
    assert!(is_connection_timeout_message("Connection timed out after 30s", None));
    assert!(!is_connection_timeout_message("pool checkout timed out", None));
    assert!(is_query_timeout_message("Query timed out after 30s", None));
    assert!(is_query_timeout_message("canceling statement due to statement timeout", None));
    assert!(!is_query_timeout_message("connection timed out", None));
    assert!(is_query_timeout_message("Agent RPC call timed out at execute", None));
    assert!(!is_query_timeout_message("Agent RPC call timed out at connect", None));
    assert_eq!(timeout_action("connection timeout expired", None), Some(TimeoutKind::Connection));
    assert_eq!(timeout_action("query timed out", None), Some(TimeoutKind::Query));
    assert_eq!(timeout_action("syntax error", None), None);
}

// ---- DML / footer ----

#[gpui_kit::test]
fn dml_shows_summary_with_affected_rows_and_time(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let mut set = ResultSet::new(dml(5, 12));
    set.source_statement = Some("update t set a = 1".into());
    set.statement_index = Some(0);
    h.run("update t set a = 1", vec![set]);

    let snap = h.snapshot();
    assert_eq!(snap.view, OutputView::Summary, "no table: the default view is the summary");
    assert_eq!(snap.summary.len(), 1);
    assert_eq!(summary_rows_text(&snap.summary[0]), "5");
    assert_eq!(summary_time_text(&snap.summary[0]), "12ms");
    assert!(h.has("summary-row-0"));
    assert!(h.has("view-summary") && h.has("view-result"));
}

/// The grid's status bar sits at the bottom of the result grid, full width (`DG:13311`).
#[gpui_kit::test]
fn grid_footer_is_at_the_bottom_of_the_grid(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", vec![labelled(&["a"], 3, "main.t1", "select 1", 0)]);
    let footer = h.bounds("grid-footer");
    assert_eq!(footer.size.height, px(crate::grid::footer::FOOTER_HEIGHT));
    let grid = h.bounds("result-grid");
    assert!((footer.bottom() - grid.bottom()).abs() <= px(0.5), "footer {footer:?} at the bottom of {grid:?}");
    assert_eq!(footer.left(), grid.left());
}

/// A statement without columns in a run that has a table: Vue's grid shows `grid.querySuccess`
/// and the footer with the affected rows and the time (`DG:13303, 13346-13347`).
#[gpui_kit::test]
fn dml_footer_shows_rows_affected_and_ms(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let mut dml_set = ResultSet::new(dml(5, 12));
    dml_set.statement_index = Some(1);
    h.run("select 1; update t set a = 1", vec![labelled(&["a"], 3, "main.t1", "select 1", 0), dml_set]);
    h.cx.update(|_, cx| h.pane.update(cx, |pane, cx| pane.select_result_item(1, cx)));
    h.cx.run_until_parked();
    assert!(h.has("grid-query-success"));
    assert!(h.has("grid-footer-affected"));
    assert!(h.has("grid-footer-ms"));
    assert!(!h.has("grid-footer-rows"), "no row count without columns");
}

// ---- view row ----

/// A tabular result in the Result view has the switcher and the result actions in the grid's
/// toolbar (`CA:1944-1995`), not in a row of their own.
#[gpui_kit::test]
fn switcher_in_leading_slot_for_tabular_result(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", vec![labelled(&["a"], 3, "main.t1", "select 1", 0)]);
    assert!(!h.has("result-view-row"), "no standalone row");
    let toolbar = h.bounds("grid-toolbar");
    assert_eq!(toolbar.size.height, px(VIEW_ROW_HEIGHT), "the toolbar is the h-8 row");
    let leading = h.bounds("grid-toolbar-leading");
    for id in ["view-result", "view-summary", "view-chart", "view-messages"] {
        let button = h.bounds(id);
        assert_eq!(button.size.height, px(20.), "{id} is h-5");
        assert!(leading.contains(&button.center()), "{id} sits in the leading slot");
    }
    let actions = h.bounds("grid-toolbar-actions");
    for id in ["view-explain", "view-export-archive"] {
        assert_eq!(h.bounds(id).size.height, px(20.), "{id} is h-5");
        assert!(actions.contains(&h.bounds(id).center()), "{id} sits in the toolbar actions");
    }
    // Chart is disabled until P4; clicking Summary leaves the grid for the standalone row.
    h.click("view-chart");
    assert_eq!(h.snapshot().view, OutputView::Result);
    h.click("view-summary");
    assert_eq!(h.snapshot().view, OutputView::Summary);
    assert!(h.has("result-view-row"));
    assert!(!h.has("grid-toolbar"));
    // The wrench is enabled (P2.5 Task 7).
    h.set_view(OutputView::Result);
    assert!(h.has("result-view-options"));
    assert!(h.has("grid-toolbar"));
}

/// Results without a grid (DML, messages) keep the standalone `h-8` row (`CA:1928`).
#[gpui_kit::test]
fn standalone_row_for_dml_result(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("update t set a = 1", vec![ResultSet::new(dml(3, 2))]);
    assert!(h.has("result-view-row"));
    assert_eq!(h.bounds("result-view-row").size.height, px(VIEW_ROW_HEIGHT));
    assert!(!h.has("grid-toolbar"));
    for id in ["view-result", "view-summary", "view-chart", "view-messages", "view-explain", "view-export-archive"] {
        assert_eq!(h.bounds(id).size.height, px(20.), "{id} is h-5");
    }
}

/// Explain Plan (no explain output) and Save Results (P3) are shown but disabled: clicking changes nothing.
#[gpui_kit::test]
fn explain_profile_save_results_disabled(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", vec![labelled(&["a"], 3, "main.t1", "select 1", 0)]);
    h.click("view-explain");
    h.click("view-export-archive");
    assert_eq!(h.snapshot().view, OutputView::Result);
    assert!(h.events.borrow().is_empty(), "no event: {:?}", h.events.borrow());
}

/// The toolbar's Refresh asks the owner to reload the page on screen, but only from the grid
/// that is displayed.
#[gpui_kit::test]
fn refresh_button_emits_reload_for_the_page_on_screen(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", vec![paged(100, 100, 100, Some(250))]);
    h.click("grid-refresh");
    assert_eq!(h.events.borrow().last(), Some(&ResultPaneEvent::Reload { offset: 100, limit: 100 }));
}

#[test]
fn toolbar_compact_uses_the_data_grid_breakpoint() {
    // viewport 1200 -> 0.75 * 1200 = 900 -> clamp 900..1050
    assert!(toolbar_compact(899., 1200.));
    assert!(!toolbar_compact(900., 1200.));
    // viewport 2000 -> 1500 -> clamped to 1050
    assert!(toolbar_compact(1049., 2000.));
    assert!(!toolbar_compact(1050., 2000.));
    assert!(!toolbar_compact(0., 1200.), "an unmeasured toolbar is not compact");
}

// ---- grids and memory ----

#[gpui_kit::test]
fn closing_run_prunes_grid_and_frees_result(cx: &mut TestAppContext) {
    let mut h = harness(cx, true, RunDisplayMode::Tabs);
    h.run("select 1", vec![labelled(&["a"], 50, "main.t1", "select 1", 0)]);
    h.run("select 2", vec![labelled(&["a"], 50, "main.t1", "select 2", 0)]);

    let model = h.model.clone();
    let pane = h.pane.clone();
    // The active run's grid is mounted; take a weak handle on its rows.
    let (run_id, weak) = h.cx.update(|_, cx| {
        let results = model.read(cx).results();
        let run = results.runs().iter().find(|run| Some(run.id) == results.active_run()).expect("active run");
        (run.id, Arc::downgrade(&run.displayed.sets[0].result))
    });
    assert!(h.cx.update(|_, cx| pane.read(cx).has_grid((Some(run_id), 0))));
    assert!(weak.strong_count() >= 2, "the grid delegate shares the rows");

    h.cx.update(|_, cx| pane.update(cx, |pane, cx| pane.remove_run(run_id, cx)));
    h.cx.run_until_parked();

    assert!(!h.cx.update(|_, cx| pane.read(cx).has_grid((Some(run_id), 0))), "the grid left with its run");
    assert!(weak.upgrade().is_none(), "closed run still holds {} refs", weak.strong_count());
}

#[gpui_kit::test]
fn a_refreshed_result_gets_a_new_grid(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", vec![labelled(&["a"], 5, "main.t1", "select 1", 0)]);
    let pane = h.pane.clone();
    assert_eq!(h.cx.update(|_, cx| pane.read(cx).grid_count()), 1);
    h.run("select 2", vec![labelled(&["a"], 7, "main.t1", "select 2", 0)]);
    // Same key, new rows: the old grid is replaced, not kept beside it.
    assert_eq!(h.cx.update(|_, cx| pane.read(cx).grid_count()), 1);
}

// ---- footer pager (P2.5 Task 8; paged batches: owner decision 2026-11-07) ----

/// A set that is one page of its statement: `rows` rows from `offset`, `limit` per page.
fn paged(rows: usize, offset: usize, limit: usize, total: Option<usize>) -> ResultSet {
    let mut set = labelled(&["a"], rows, "main.t1", "select * from t1", 0);
    set.page = Some(crate::query::results::SetPage {
        statement: "select * from t1".into(),
        target: crate::query::executor::QueryTarget {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            catalog: None,
        },
        offset,
        limit,
        total,
    });
    set
}

fn paginations(h: &Harness) -> Vec<(usize, usize, usize)> {
    h.events
        .borrow()
        .iter()
        .filter_map(|event| match event {
            ResultPaneEvent::Paginate { index, offset, limit } => Some((*index, *offset, *limit)),
            _ => None,
        })
        .collect()
}

#[gpui_kit::test]
fn pager_sits_at_the_right_of_the_footer_with_vue_sizes(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![paged(100, 100, 100, None)]);
    let footer = h.bounds("grid-footer");
    assert_eq!(
        footer.size.height,
        px(crate::grid::footer::FOOTER_HEIGHT),
        "the pager does not change the footer height"
    );
    let pager = h.bounds("grid-pagination");
    assert!(pager.right() <= footer.right() - px(12.) + px(0.5), "px-3 from the right edge: {pager:?} in {footer:?}");
    for id in ["grid-page-first", "grid-page-prev", "grid-page-next", "grid-page-last"] {
        let button = h.bounds(id);
        assert_eq!((button.size.width, button.size.height), (px(20.), px(20.)), "{id} is h-5 w-5");
    }
    let page = h.bounds("grid-page-input");
    assert_eq!((page.size.width, page.size.height), (px(56.), px(20.)), "the page box is h-5 w-14");
    assert_eq!(h.bounds("grid-page-size").size.height, px(20.));
    // Left to right: size, first, previous, page, next, last.
    let ids =
        ["grid-page-size", "grid-page-first", "grid-page-prev", "grid-page-input", "grid-page-next", "grid-page-last"];
    let xs: Vec<_> = ids.into_iter().map(|id| h.bounds(id).left()).collect();
    assert!(xs.windows(2).all(|pair| pair[0] < pair[1]), "{xs:?}");
}

#[gpui_kit::test]
fn a_set_without_a_page_has_an_inert_pager(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select 1", vec![labelled(&["a"], 300, "main.t1", "select 1", 0)]);
    // Vue shows the pager for every results grid (`paginationEnabled` defaults to true); a set the
    // surface cannot page keeps it, inert (parity-gaps "Unpaged result pager").
    assert!(h.has("grid-pagination"));
    h.click("grid-page-next");
    h.click("grid-page-last");
    assert!(paginations(&h).is_empty());
}

#[gpui_kit::test]
fn pager_buttons_ask_for_the_neighbour_pages(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![paged(100, 100, 100, None)]);
    h.click("grid-page-next");
    h.click("grid-page-prev");
    h.click("grid-page-first");
    // The last page is unknown (no total): the button is disabled and does nothing.
    h.click("grid-page-last");
    assert_eq!(paginations(&h), [(0, 200, 100), (0, 0, 100), (0, 0, 100)]);
}

#[gpui_kit::test]
fn pager_enables_follow_the_page(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    // First page, full: next yes, previous no.
    h.run("select * from t1", vec![paged(100, 0, 100, None)]);
    h.click("grid-page-prev");
    h.click("grid-page-first");
    assert!(paginations(&h).is_empty(), "no page before the first");
    // A short page is the last one: next does nothing.
    h.run("select * from t1", vec![paged(40, 200, 100, Some(240))]);
    h.click("grid-page-next");
    assert!(paginations(&h).is_empty());
    // With the total known, "last" works.
    h.run("select * from t1", vec![paged(100, 0, 100, Some(250))]);
    h.click("grid-page-last");
    assert_eq!(paginations(&h), [(0, 200, 100)]);
}

#[gpui_kit::test]
fn a_page_in_flight_disables_the_pager(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![paged(100, 100, 100, None)]);
    let model = h.model.clone();
    h.cx.update(|_, cx| model.update(cx, |model, cx| model.set_paging(true, cx)));
    h.cx.run_until_parked();
    h.click("grid-page-next");
    h.click("grid-page-prev");
    assert!(paginations(&h).is_empty(), "buttons are disabled while a page loads");
    h.cx.update(|_, cx| model.update(cx, |model, cx| model.set_paging(false, cx)));
    h.cx.run_until_parked();
    h.click("grid-page-next");
    assert_eq!(paginations(&h), [(0, 200, 100)]);
}

#[gpui_kit::test]
fn page_size_menu_restarts_from_the_first_row(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![paged(100, 300, 100, None)]);
    h.click("grid-page-size");
    assert!(h.has("grid-page-size-menu"));
    for size in [50, 100, 500, 1000] {
        assert!(h.has(leak(format!("grid-page-size-option-{size}"))), "{size} is a preset");
    }
    h.click("grid-page-size-option-500");
    assert_eq!(paginations(&h), [(0, 0, 500)], "a new page size starts from the first row");
    assert!(!h.has("grid-page-size-menu"), "choosing a size closes the menu");
}

#[gpui_kit::test]
fn the_current_page_size_is_listed_so_200_can_be_chosen(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![paged(100, 0, 200, None)]);
    h.click("grid-page-size");
    assert!(h.has("grid-page-size-option-200"), "200 shows in the menu once it is the page size");
}

#[gpui_kit::test]
fn the_next_page_gets_a_new_grid_at_the_top(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![paged(200, 0, 200, None)]);
    let (pane, model) = (h.pane.clone(), h.model.clone());
    assert!(h.cx.update(|_, cx| pane.update(cx, |pane, cx| pane.scroll_active_grid_to_middle(cx))));
    h.cx.run_until_parked();
    let top = h.cx.update(|_, cx| pane.read(cx).active_grid_scroll_top(cx)).expect("the scroll was applied");
    assert!(top.abs_diff(100) <= 1, "scrolled to the middle row, got {top}");

    // The surface swaps the rows of the set for the next page.
    let page = paged(200, 200, 200, None);
    let old =
        h.cx.update(|_, cx| Arc::downgrade(&model.read(cx).results().displayed().expect("displayed").sets[0].result));
    let replaced = h.cx.update(|_, cx| {
        model.update(cx, |model, cx| {
            model.update_results(cx, |results| {
                results.replace_page(0, &old, page.result.clone(), page.page.clone().expect("page"))
            })
        })
    });
    assert!(replaced);
    h.cx.run_until_parked();
    assert_eq!(h.cx.update(|_, cx| pane.read(cx).grid_count()), 1, "one grid, over the new rows");
    assert_eq!(h.cx.update(|_, cx| pane.read(cx).active_grid_scroll_top(cx)), Some(0), "the new page is at the top");
    assert!(old.upgrade().is_none(), "the old page is freed by the swap");
    let offset = h.cx.update(|_, cx| model.read(cx).results().displayed().map(|d| d.sets[0].page.clone()));
    assert_eq!(offset.flatten().map(|page| page.offset), Some(200));
}

#[gpui_kit::test]
fn a_stale_page_does_not_replace_a_newer_result(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![paged(10, 0, 10, None)]);
    let model = h.model.clone();
    let expected = h.cx.update(|_, cx| Arc::downgrade(&model.read(cx).results().displayed().unwrap().sets[0].result));
    // A second run replaced the result while the page was on its way.
    h.run("select * from t2", vec![paged(10, 0, 10, None)]);
    let page = paged(10, 10, 10, None);
    let replaced = h.cx.update(|_, cx| {
        model.update(cx, |model, cx| {
            model.update_results(cx, |results| {
                results.replace_page(0, &expected, page.result.clone(), page.page.clone().expect("page"))
            })
        })
    });
    assert!(!replaced, "the page belongs to a result that is gone");
}

/// A5: a full page keeps the total shown while the automatic count runs (`QS:6705-6707,
/// 6741-6751`); without the count it is dropped (`QS:5500-5503`); a short page proves its own.
#[gpui_kit::test]
fn a_page_keeps_the_total_while_it_is_recounted(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    h.run("select * from t1", vec![paged(200, 0, 200, None)]);
    let model = h.model.clone();
    let swap = |h: &mut Harness, offset: usize, total: Option<usize>, keep: bool| {
        let page = paged(200, offset, 200, total);
        h.cx.update(|_, cx| {
            model.update(cx, |model, cx| {
                model.update_results(cx, |results| {
                    let displayed = results.displayed_mut().expect("displayed");
                    if displayed.total_rows.is_none() && offset == 200 {
                        displayed.total_rows = Some(950);
                    }
                    let expected = Arc::downgrade(&results.displayed().unwrap().sets[0].result);
                    assert!(results.replace_page_with(
                        0,
                        &expected,
                        page.result.clone(),
                        page.page.clone().unwrap(),
                        keep
                    ));
                    results.displayed().unwrap().total_rows
                })
            })
        })
    };
    assert_eq!(swap(&mut h, 200, None, true), Some(950), "kept while the count runs");
    assert_eq!(swap(&mut h, 400, None, false), None, "no count: unknown");
    assert_eq!(swap(&mut h, 600, Some(650), true), Some(650), "a short page proves its total");
}

#[gpui_kit::test]
fn truncated_unpaged_set_shows_loaded_and_truncated(cx: &mut TestAppContext) {
    let mut h = harness(cx, false, RunDisplayMode::Tabs);
    let mut set = labelled(&["a"], 3, "main.t1", "insert into t returning a", 0);
    let mut compact = CompactResult::from(result(&["a"], 3));
    compact.truncated = true;
    set.result = Arc::new(compact);
    h.run("insert into t returning a", vec![set]);
    assert!(h.has("grid-footer-truncated"), "Tauri's `(truncated)` mark");
    // A paged set is exact even when the driver flags the full page.
    let mut page = paged(3, 0, 3, None);
    let mut compact = CompactResult::from(result(&["a"], 3));
    compact.truncated = true;
    page.result = Arc::new(compact);
    h.run("select * from t1", vec![page]);
    assert!(!h.has("grid-footer-truncated"));
}
