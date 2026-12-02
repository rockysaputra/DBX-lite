//! Tests of the WHERE / ORDER BY controls (P2.6 Task 3): visibility, metrics, Enter, the history
//! list, the ORDER BY sync of a database sort and the Refresh reset.
//! Written, not run (the owner's rule); the checkpoint run covers them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::{
    div, prelude::*, px, size, Bounds, Context, Entity, IntoElement, Modifiers, Pixels, Render, TestAppContext,
    VisualTestContext, Window,
};
use serde_json::{json, Value};

use super::*;
use crate::grid::query_controls::condition_token_color;
use crate::table_data::conditions::{ConditionKind, OwnedConditionScope};

fn result() -> Arc<CompactResult> {
    let mut value: Value = json!({
        "columns": ["id", "name"],
        "column_types": ["integer", "text"],
        "rows": [[1, "a"], [2, "b"], [3, "c"]],
    });
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(1);
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).unwrap();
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
    events: Rc<RefCell<Vec<DataGridEvent>>>,
}

impl Mounted {
    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.simulate_resize(size(px(1300.), px(500.)));
            self.cx.run_until_parked();
        }
    }

    fn bounds(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        self.cx.debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
    }

    fn click(&mut self, selector: &str) {
        let at = self.bounds(selector).unwrap_or_else(|| panic!("no element {selector}")).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.settle();
    }

    fn grid<R>(&mut self, f: impl FnOnce(&mut DataGrid, &mut Context<DataGrid>) -> R) -> R {
        let grid = self.grid.clone();
        let out = self.cx.update(|_, cx| grid.update(cx, f));
        self.settle();
        out
    }

    fn inputs(&mut self) -> (String, String) {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| grid.read(cx).condition_inputs(cx))
    }

    fn events(&self) -> Vec<DataGridEvent> {
        self.events.borrow().clone()
    }
}

fn scope() -> OwnedConditionScope {
    OwnedConditionScope {
        connection_id: "c1".into(),
        database: "app".into(),
        schema: "public".into(),
        table: "users".into(),
    }
}

/// A table-data grid (`context` `TableData`) over three rows, with the controls on.
fn mount(cx: &mut TestAppContext, context: GridContext, db: Option<DatabaseType>, controls: bool) -> Mounted {
    // The history lives in the settings store; without one `store_history` is a no-op.
    let dir = tempfile::tempdir().unwrap();
    let services = crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).unwrap();
    let store =
        crate::settings::SettingsStore::open(services.storage.clone(), crate::services::runtime().unwrap()).unwrap();
    std::mem::forget(dir);
    std::mem::forget(services);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En));
        cx.set_global(store);
    });
    let source = GridSource {
        context,
        db_type: db,
        page_offset: 200,
        page_size: 100,
        all_rows_loaded: false,
        ..GridSource::new(result())
    };
    let events: Rc<RefCell<Vec<DataGridEvent>>> = Rc::default();
    let sink = events.clone();
    let slot: Rc<RefCell<Option<Entity<DataGrid>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        crate::theme::apply_dark(false, window, cx);
        let grid = cx.new(|cx| DataGrid::new(source, window, cx));
        if controls {
            grid.update(cx, |grid, cx| grid.set_conditions(true, scope(), cx));
        }
        cx.subscribe(&grid, move |_, _, event: &DataGridEvent, _| sink.borrow_mut().push(event.clone())).detach();
        *out.borrow_mut() = Some(grid.clone());
        let host = cx.new(|_| Host(grid));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let grid = slot.borrow_mut().take().expect("grid");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    // `in_window` runs through the active window (the real app's focused one).
    cx.update(|window, _| window.activate_window());
    let mut mounted = Mounted { grid, cx, events };
    mounted.settle();
    mounted
}

#[gpui_kit::test]
fn controls_hidden_for_query_results_and_victoriametrics(cx: &mut TestAppContext) {
    // `canShowWhereSearch` (`DG:704`): a reload handler, not `results`, not VictoriaMetrics.
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    assert!(m.bounds("grid-where").is_some() && m.bounds("grid-order-by").is_some());
    let mut m = mount(cx, GridContext::Results, Some(DatabaseType::Mysql), true);
    assert!(m.bounds("grid-where").is_none(), "query results have no inputs");
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::VictoriaMetrics), true);
    assert!(m.bounds("grid-where").is_none());
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), false);
    assert!(m.bounds("grid-where").is_none(), "no handler to rebuild the SQL");
}

#[gpui_kit::test]
fn controls_metrics(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    let (filter, grip) = (m.bounds("grid-filter-button").unwrap(), m.bounds("grid-condition-grip").unwrap());
    assert_eq!((filter.size.width, filter.size.height), (px(20.), px(20.)), "h-5 w-5");
    assert_eq!(grip.size.width, px(8.), "w-2");
    // The field is `h-6` (the Vue textarea's `height: 24px`); the brief's 20 px is the filter button.
    for input in ["grid-where", "grid-order-by"] {
        assert_eq!(m.bounds(input).unwrap().size.height, px(24.), "{input}");
    }
    // Order: filter button, WHERE, grip, ORDER BY.
    let (w, o) = (m.bounds("grid-where").unwrap(), m.bounds("grid-order-by").unwrap());
    assert!(filter.right() <= w.left() + px(4.) && w.right() <= grip.left() && grip.right() <= o.left());
    // The row stays the toolbar's 32 px.
    assert_eq!(m.bounds("grid-toolbar").unwrap().size.height, px(32.));
}

#[gpui_kit::test]
fn where_enter_applies_page_one(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    m.grid(|grid, cx| grid.sync_condition_inputs(Some("id > 1"), Some("`id` DESC"), cx));
    assert_eq!(m.inputs(), ("id > 1".into(), "`id` DESC".into()));
    m.click("grid-where");
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert_eq!(
        m.events(),
        [DataGridEvent::ApplyConditions { where_input: "id > 1".into(), order_by: "`id` DESC".into() }]
    );
    // Remembered per (kind, scope); the list opens with it.
    m.click("grid-where-history");
    let grid = m.grid.clone();
    let entries = m.cx.update(|_, cx| grid.read(cx).condition_history().map(|list| list.entries.clone()));
    assert_eq!(entries, Some(vec!["id > 1".to_owned()]));
    assert!(m.bounds("grid-where-history").is_some(), "the list shows");
}

#[gpui_kit::test]
fn order_by_apply_drops_the_header_sort(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    m.grid(|grid, cx| grid.apply_sort(1, Some(SortDir::Asc), SortMode::Database, cx));
    m.grid(|grid, cx| {
        grid.sync_condition_inputs(None, Some("id DESC"), cx);
        grid.apply_condition(ConditionKind::OrderBy, cx);
    });
    let grid = m.grid.clone();
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).sort_state().column), None, "`clearSort()`");
    assert!(
        matches!(m.events().last(), Some(DataGridEvent::ApplyConditions { order_by, .. }) if order_by == "id DESC")
    );
}

#[gpui_kit::test]
fn order_by_syncs_on_database_sort(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    // The `name` column's sort button, then "Sort Database Descending" (the second row).
    m.click("grid-th-sort-1");
    m.click("grid-header-dropdown-item-1");
    assert_eq!(
        m.events(),
        [DataGridEvent::SortDatabase { column: "name".into(), column_index: 1, direction: Some(SortDir::Desc) }]
    );
    // The owner puts the clause into the ORDER BY input (`UA:520-536`).
    let clause = crate::table_data::conditions::database_sort_order_by(
        Some(DatabaseType::Mysql),
        "name",
        Some(SortDir::Desc),
        None,
    );
    assert_eq!(clause.as_deref(), Some("`name` DESC"));
    m.grid(|grid, cx| grid.sync_condition_inputs(None, clause.as_deref(), cx));
    assert_eq!(m.inputs().1, "`name` DESC");
    // The arrow stays while the same result comes back sorted.
    m.grid(|grid, cx| grid.set_source(GridSource { context: GridContext::TableData, ..GridSource::new(result()) }, cx));
    let grid = m.grid.clone();
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).sort_state().column), Some(1));
}

#[gpui_kit::test]
fn refresh_resets_page_only_when_inputs_dirty(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    let reloads = |m: &Mounted| {
        m.events()
            .into_iter()
            .filter_map(|event| match event {
                DataGridEvent::Reload { offset, .. } => Some(offset),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    m.grid(|grid, cx| grid.refresh(cx));
    assert_eq!(reloads(&m), [200], "clean inputs: the page on screen");
    m.grid(|grid, cx| grid.sync_condition_inputs(Some("id = 1"), None, cx));
    m.grid(|grid, cx| grid.refresh(cx));
    assert_eq!(reloads(&m), [200, 0], "an edited input goes back to page 1 (`DG:4106-4110`)");
    m.grid(|grid, cx| grid.refresh(cx));
    assert_eq!(reloads(&m), [200, 0, 200], "and counts as applied afterwards");
}

#[gpui_kit::test]
fn sort_database_hidden_for_cassandra(cx: &mut TestAppContext) {
    let keys = |m: &mut Mounted| {
        m.click("grid-th-sort-0");
        let grid = m.grid.clone();
        m.cx.update(|_, cx| grid.read(cx).header_dropdown_entries().iter().map(|e| e.key).collect::<Vec<_>>())
    };
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Cassandra), true);
    assert!(!keys(&mut m).contains(&"grid.sortDatabaseAscending"));
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    let entries = keys(&mut m);
    assert!(entries.contains(&"grid.sortDatabaseAscending") && entries.contains(&"grid.sortDatabaseDescending"));
}

#[gpui_kit::test]
fn history_list_accepts_and_forgets(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    for text in ["a = 1", "b = 2"] {
        m.grid(|grid, cx| {
            grid.sync_condition_inputs(Some(text), None, cx);
            grid.apply_condition(ConditionKind::Where, cx);
        });
    }
    m.grid(|grid, cx| grid.sync_condition_inputs(Some(""), None, cx));
    m.click("grid-where-history");
    let grid = m.grid.clone();
    let list = m.cx.update(|_, cx| grid.read(cx).condition_history().cloned()).expect("open");
    assert_eq!(list.entries, ["b = 2", "a = 1"], "newest first");
    // Delete the first, accept the other.
    m.click("grid-condition-history-delete-0");
    let list = m.cx.update(|_, cx| grid.read(cx).condition_history().cloned()).expect("still open");
    assert_eq!(list.entries, ["a = 1"]);
    m.click("grid-condition-history-0");
    assert_eq!(m.inputs().0, "a = 1");
    assert!(m.cx.update(|_, cx| grid.read(cx).condition_history().is_none()), "accepting closes the list");
    // Escape closes an open list; the empty text depends on the typed text.
    m.grid(|grid, cx| grid.sync_condition_inputs(Some("zzz"), None, cx));
    m.click("grid-where-history");
    let list = m.cx.update(|_, cx| grid.read(cx).condition_history().cloned()).expect("open");
    assert!(list.entries.is_empty() && !list.query_empty, "`conditionHistoryNoMatches`");
    assert!(m.bounds("grid-condition-history-empty").is_some());
    m.cx.simulate_keystrokes("escape");
    assert!(m.cx.update(|_, cx| grid.read(cx).condition_history().is_none()));
}

#[gpui_kit::test]
fn grip_drag_resizes_and_double_click_resets(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    let before = m.bounds("grid-where-pane").unwrap().size.width;
    let grip = m.bounds("grid-condition-grip").unwrap().center();
    m.cx.simulate_mouse_down(grip, gpui_kit::MouseButton::Left, Modifiers::none());
    m.cx.simulate_mouse_move(grip + gpui_kit::point(px(60.), px(0.)), gpui_kit::MouseButton::Left, Modifiers::none());
    m.cx.simulate_mouse_up(grip + gpui_kit::point(px(60.), px(0.)), gpui_kit::MouseButton::Left, Modifiers::none());
    m.settle();
    let after = m.bounds("grid-where-pane").unwrap().size.width;
    assert!(after > before + px(40.), "the WHERE pane grew: {before:?} -> {after:?}");
    m.grid(|grid, cx| grid.reset_condition_split(cx));
    let reset = m.bounds("grid-where-pane").unwrap().size.width;
    assert!((reset - before).abs() < px(30.), "back to about half: {reset:?} vs {before:?}");
}

/// P2.6 Ruling R5 (CE + `useDataGridConditionEditor`): typing in WHERE offers the columns that
/// match the token (the first highlighted), Enter accepts it instead of applying and the caret
/// lands after it; Escape closes the list.
#[gpui_kit::test]
fn where_input_completes_columns(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    m.click("grid-where");
    m.cx.simulate_input("na");
    m.settle();
    let grid = m.grid.clone();
    let list = m.cx.update(|_, cx| grid.read(cx).condition_suggestions().cloned()).expect("suggestions open");
    assert_eq!(list.kind, ConditionKind::Where);
    assert_eq!(list.items.iter().map(|s| s.value.as_str()).collect::<Vec<_>>(), ["name"]);
    // WHERE highlights a first column row (`highlightedIndex` 0).
    assert_eq!(list.selected, Some(0));
    assert!(m.bounds("grid-condition-suggestions").is_some(), "the list shows under the input");
    m.cx.simulate_keystrokes("enter");
    m.settle();
    // MySQL leaves a plain name unquoted (`dataGridConditionColumnOptions`).
    assert_eq!(m.inputs().0, "name");
    assert!(m.events().is_empty(), "Enter accepted, it did not apply");
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).query_controls.where_input.read(cx).cursor()), 4);
    assert!(m.cx.update(|_, cx| grid.read(cx).condition_suggestions().is_none()));
    // The accepted text does not reopen the list until it changes (`suppressedSuggestionValue`).
    m.cx.simulate_input(" = 1 a");
    m.settle();
    let list = m.cx.update(|_, cx| grid.read(cx).condition_suggestions().cloned()).expect("connectors offered");
    assert_eq!(list.items.iter().map(|s| s.value.as_str()).collect::<Vec<_>>(), ["AND"]);
    m.cx.simulate_keystrokes("escape");
    m.settle();
    assert!(m.cx.update(|_, cx| grid.read(cx).condition_suggestions().is_none()));
}

/// ORDER BY offers columns too, without a highlighted row: Enter applies instead of accepting.
/// The input's text is coloured by `tokenizeDataGridCondition` (keyword, field, value colours).
#[gpui_kit::test]
fn order_by_input_highlights(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    m.click("grid-order-by");
    m.cx.simulate_input("i");
    m.settle();
    let grid = m.grid.clone();
    let list = m.cx.update(|_, cx| grid.read(cx).condition_suggestions().cloned()).expect("suggestions open");
    assert_eq!(list.kind, ConditionKind::OrderBy);
    assert_eq!(list.selected, None, "ORDER BY highlights nothing");
    m.cx.simulate_keystrokes("enter");
    m.settle();
    assert!(m.events().iter().any(|event| matches!(event, DataGridEvent::ApplyConditions { .. })));
    // The colours the layer paints.
    let tokens = crate::grid::condition_editor::highlight_tokens("id DESC");
    let light = |kind| condition_token_color(kind, false, gpui_kit::rgb(0x111111));
    assert_eq!(tokens[0].0, crate::grid::condition_editor::ConditionTokenType::Field);
    assert_eq!(light(tokens[0].0), gpui_kit::rgb(0xe11d48));
    assert_eq!(light(tokens[2].0), gpui_kit::rgb(0x2563eb));
    assert_eq!(condition_token_color(tokens[2].0, true, gpui_kit::rgb(0)), gpui_kit::rgb(0x60a5fa));
}

fn text_view_setup(m: &mut Mounted, stored: Value) {
    m.cx.update(|_, cx| {
        cx.set_global(crate::settings::editor::EditorSettingsView::from_stored(
            Some(&stored),
            crate::settings::editor::Platform::Other,
        ))
    });
    m.grid(|grid, cx| {
        let column = |name: &str| crate::grid::filter::rules::FilterColumn { name: name.into(), info: None };
        grid.set_filter_setup(
            Some(crate::grid::filter::FilterSetup {
                columns: vec![column("id"), column("name")],
                db_type: Some(DatabaseType::Mysql),
                driver_profile: None,
                identifier_quote: None,
                cache_key: "text-view-cache".into(),
                scope_key: "text-view-scope".into(),
                table: None,
                values: None,
            }),
            cx,
        )
    });
}

/// `dataGridFilterEditorView = "text"`: the filter button opens the workbench under the toolbar
/// (not the builder popover) at `dataGridTextFilterPanelHeight` (default 168), with a rule ready.
/// `dataGridKeepFilterEditorExpanded` pins it open: it shows without the button and the button
/// does not close it.
#[gpui_kit::test]
fn text_filter_workbench_opens_for_text_view(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridContext::TableData, Some(DatabaseType::Mysql), true);
    text_view_setup(&mut m, json!({ "dataGridFilterEditorView": "text" }));
    assert!(m.bounds("grid-text-filter-workbench").is_none(), "closed until the button");
    m.click("grid-filter-button");
    let panel = m.bounds("grid-text-filter-workbench").expect("the workbench shows");
    assert_eq!(panel.size.height, px(168.));
    assert!(m.bounds("grid-filter-builder").is_none(), "no popover in the text view");
    let toolbar = m.bounds("grid-toolbar").unwrap();
    assert!(panel.top() >= toolbar.bottom(), "under the toolbar");
    let grid = m.grid.clone();
    assert!(m.cx.update(|_, cx| !grid.read(cx).filter_rules().is_empty()), "ensureRule");
    m.click("grid-filter-button");
    assert!(m.bounds("grid-text-filter-workbench").is_none(), "the button closes it again");

    // Pinned, at a saved height.
    text_view_setup(
        &mut m,
        json!({ "dataGridFilterEditorView": "text", "dataGridKeepFilterEditorExpanded": true, "dataGridTextFilterPanelHeight": 240 }),
    );
    let panel = m.bounds("grid-text-filter-workbench").expect("pinned open");
    assert_eq!(panel.size.height, px(240.));
    m.click("grid-filter-button");
    assert!(m.bounds("grid-text-filter-workbench").is_some(), "the button does not close a pinned editor");
    // The SQL preview follows the draft rules.
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).filter_sql_preview(cx)), "");
    assert!(m.bounds("grid-text-filter-preview").is_some());
}
