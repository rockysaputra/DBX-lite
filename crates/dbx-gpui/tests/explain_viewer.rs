//! The explain viewer shell (plan P4.1 Task 7): `ExplainPlanViewer.vue` ("EPV") and
//! `ExplainPlanNodeTree.vue` ("EPT") in a test window. The Canvas tab is Task 8's; these tests
//! cover the header, the messages, Tree, Summary, Raw and Table.
//!
//! Rendered text cannot be read back from a gpui test window, so text is checked through the
//! viewer's own accessors (`header_label`, `raw_text`, `error_text`, `table_cell_at`) and the
//! rendered structure through `debug_selector`s.

use std::cell::RefCell;
use std::rc::Rc;

use dbx_core::db::QueryResult;
use dbx_gpui::explain::model::{ExplainDbType, ExplainPlanNode, ParsedExplainPlan};
use dbx_gpui::explain::state::ExplainState;
use dbx_gpui::explain::viewer::{table_cell_at, ExplainView, ExplainViewer};
use dbx_gpui::i18n::{I18n, Locale};
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

struct Shell {
    viewer: Entity<ExplainViewer>,
    cx: VisualTestContext,
}

fn shell(cx: &mut TestAppContext) -> Shell {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
    });
    let slot: Rc<RefCell<Option<Entity<ExplainViewer>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        dbx_gpui::theme::apply(window, cx);
        let viewer = cx.new(|cx| ExplainViewer::new(window, cx));
        *out.borrow_mut() = Some(viewer.clone());
        gpui_kit::component::Root::new(viewer, window, cx)
    });
    let viewer = slot.borrow_mut().take().expect("viewer");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(600.)));
    cx.run_until_parked();
    Shell { viewer, cx }
}

impl Shell {
    fn set(&mut self, state: &ExplainState) {
        let viewer = self.viewer.clone();
        self.cx.update(|window, app| viewer.update(app, |viewer, cx| viewer.set_state(state, window, cx)));
        self.cx.run_until_parked();
    }

    fn select(&mut self, view: ExplainView) {
        let viewer = self.viewer.clone();
        self.cx.update(|_, app| viewer.update(app, |viewer, cx| viewer.select_view(view, cx)));
        self.cx.run_until_parked();
    }

    fn view(&mut self) -> ExplainView {
        self.viewer.read_with(&self.cx, |viewer, _| viewer.view())
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn has_named(&mut self, selector: String) -> bool {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn click_named(&mut self, selector: String) {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        self.click(selector);
    }

    fn left_of(&mut self, selector: String) -> f32 {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        f32::from(bounds.origin.x)
    }

    fn rem_scale(&mut self) -> f32 {
        self.cx.update(|window, _| f32::from(window.rem_size()) / 16.)
    }

    fn header_label(&mut self) -> Option<String> {
        self.viewer.read_with(&self.cx, |viewer, cx| viewer.header_label(cx))
    }
}

fn node(id: &str, node_type: &str, details: &[&str], children: Vec<ExplainPlanNode>) -> ExplainPlanNode {
    ExplainPlanNode {
        id: id.into(),
        title: node_type.into(),
        node_type: node_type.into(),
        details: details.iter().map(|d| d.to_string()).collect(),
        children,
        ..Default::default()
    }
}

/// Six nodes: 0 Limit > (1 Sort > 2 Hash Join > (3 Seq Scan, 4 Hash > 5 Seq Scan)).
fn six_nodes() -> Vec<ExplainPlanNode> {
    let hash = node("4", "Hash", &[], vec![node("5", "Seq Scan", &[], vec![])]);
    let join = node("2", "Hash Join", &["Hash Cond: a = b"], vec![node("3", "Seq Scan", &[], vec![]), hash]);
    vec![node("0", "Limit", &[], vec![node("1", "Sort", &["Sort Key: a"], vec![join])])]
}

fn plan_state(db_type: ExplainDbType, raw: Value, nodes: Vec<ExplainPlanNode>) -> ExplainState {
    let mut state = ExplainState::default();
    state.set_plan(Some(Rc::new(ParsedExplainPlan { db_type, raw, nodes })));
    state
}

fn table(columns: &[&str], rows: Vec<Vec<Value>>) -> Rc<QueryResult> {
    Rc::new(
        serde_json::from_value(json!({
            "columns": columns, "rows": rows, "affected_rows": 0, "execution_time_ms": 1,
        }))
        .expect("result"),
    )
}

// ---- messages (EPV:113-154) ----

#[gpui_kit::test]
fn loading_shows_running_except_on_table_view(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    let mut state = ExplainState { explaining: true, execution_id: Some("e".into()), ..Default::default() };
    shell.set(&state);
    assert!(shell.has("explain-loading"));
    assert!(!shell.has("explain-empty"));

    // EPV:113: a table result that is already there is shown while the JSON EXPLAIN still runs.
    state.table_result = Some(table(&["id"], vec![vec![json!(1)]]));
    shell.set(&state);
    assert!(shell.has("explain-loading"), "Canvas view still waits");
    shell.select(ExplainView::Table);
    assert!(!shell.has("explain-loading"));
    assert!(shell.has("explain-table-header"));
}

#[gpui_kit::test]
fn error_box_shows_error(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    let state = ExplainState { error: Some("syntax error at or near \"x\"".into()), ..Default::default() };
    shell.set(&state);
    assert!(shell.has("explain-error"));
    assert!(!shell.has("explain-empty"));
    // No plan and no table: no type text and no view buttons.
    assert_eq!(shell.header_label(), None);
    assert!(!shell.has("explain-view-canvas"));
    // The stored text is translated at display time (ledger item (a)); unmatched text stays.
    let shown = shell.cx.update(|_, cx| ExplainViewer::error_text("syntax error at or near \"x\"", cx));
    assert_eq!(shown, "syntax error at or near \"x\"");
}

#[gpui_kit::test]
fn empty_state_text(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    // Before any state, and after a clear: `explain.empty` (EPV:152-154).
    assert!(shell.has("explain-empty"));
    shell.set(&ExplainState::default());
    assert!(shell.has("explain-empty"));
    assert!(shell.has("explain-title"), "the title pill is always there");
    assert!(!shell.has("explain-type"));
    let text = shell.cx.update(|_, cx| dbx_gpui::i18n::t(cx, "explain.empty").to_string());
    assert_eq!(text, "No explain plan");
}

// ---- header (EPV:75-111) ----

#[gpui_kit::test]
fn header_shows_type_and_node_count(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.set(&plan_state(ExplainDbType::Postgres, json!([]), six_nodes()));
    assert_eq!(shell.header_label().as_deref(), Some("POSTGRES · 6 nodes"));
    assert!(shell.has("explain-type"));
    assert!(!shell.has("explain-measured"));

    // `MYSQL` when only a table view exists, without a node count (EPV:81).
    let mut table_only = ExplainState::default();
    table_only.table_result = Some(table(&["id"], vec![]));
    shell.set(&table_only);
    assert_eq!(shell.header_label().as_deref(), Some("MYSQL"));

    // The green badge: a PostgreSQL plan with an actual-rows detail.
    let measured = vec![node("0", "Seq Scan", &["Actual Rows: 4"], vec![])];
    shell.set(&plan_state(ExplainDbType::Postgres, json!([]), measured));
    assert!(shell.has("explain-measured"));
}

#[gpui_kit::test]
fn view_buttons_only_with_plan_or_table(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    const ALL: [&str; 5] =
        ["explain-view-canvas", "explain-view-tree", "explain-view-summary", "explain-view-raw", "explain-view-table"];
    shell.set(&ExplainState::default());
    assert!(ALL.iter().copied().all(|selector| !shell.has(selector)));

    // A plan: the four plan tabs, no Table.
    let mut state = plan_state(ExplainDbType::Postgres, json!([]), six_nodes());
    shell.set(&state);
    assert_eq!(ALL.map(|selector| shell.has(selector)), [true, true, true, true, false]);

    // Plan and table: all five.
    state.table_result = Some(table(&["id"], vec![]));
    shell.set(&state);
    assert!(ALL.iter().copied().all(|selector| shell.has(selector)));

    // A table error alone counts as a table view, with only the Table button.
    let table_error = ExplainState { table_error: Some("nope".into()), ..Default::default() };
    shell.set(&table_error);
    assert_eq!(ALL.map(|selector| shell.has(selector)), [false, false, false, false, true]);

    // Clicking a button switches the view; a Table view without a table falls back to Canvas.
    shell.set(&state);
    shell.click("explain-view-tree");
    assert_eq!(shell.view(), ExplainView::Tree);
    shell.click("explain-view-table");
    assert_eq!(shell.view(), ExplainView::Table);
    shell.set(&plan_state(ExplainDbType::Postgres, json!([]), six_nodes()));
    assert_eq!(shell.view(), ExplainView::Canvas);
}

#[gpui_kit::test]
fn table_only_state_defaults_to_the_table_view(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    let state = ExplainState { table_result: Some(table(&["id"], vec![vec![json!(1)]])), ..Default::default() };
    shell.set(&state);
    assert_eq!(shell.view(), ExplainView::Table);
    assert!(shell.has("explain-table-row-0"));
}

// ---- Summary (EPV:156-185) ----

#[gpui_kit::test]
fn summary_rows_indent_by_depth(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.set(&plan_state(ExplainDbType::Postgres, json!([]), six_nodes()));
    shell.select(ExplainView::Summary);
    assert!(shell.has("explain-summary-header"));
    for at in 0..6 {
        assert!(shell.has_named(format!("explain-summary-row-{at}")));
    }
    assert!(!shell.has_named("explain-summary-row-6".into()));
    // Pre-order depths: Limit 0, Sort 1, Hash Join 2, Seq Scan 3, Hash 3, Seq Scan 4; 18 px per level.
    let scale = shell.rem_scale();
    let x0 = shell.left_of("explain-summary-name-0".into());
    for (at, depth) in [(0, 0.), (1, 1.), (2, 2.), (3, 3.), (4, 3.), (5, 4.)] {
        let x = shell.left_of(format!("explain-summary-name-{at}"));
        let expected = depth * 18. * scale;
        assert!((x - x0 - expected).abs() < 0.6, "row {at}: {} vs {expected}", x - x0);
    }
}

// ---- Raw (EPV:47-56) ----

#[gpui_kit::test]
fn raw_tab_shows_pretty_json(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    // `18000.0` prints as `18000`, as `JSON.stringify` does.
    let raw: Value = serde_json::from_str(r#"[{"Plan":{"Node Type":"Seq Scan","Total Cost":18000.0}}]"#).expect("json");
    shell.set(&plan_state(ExplainDbType::Postgres, raw, six_nodes()));
    shell.select(ExplainView::Raw);
    assert!(shell.has("explain-raw"));
    let text = shell.viewer.read_with(&shell.cx, |viewer, _| viewer.raw_text());
    assert_eq!(
        text,
        "[\n  {\n    \"Plan\": {\n      \"Node Type\": \"Seq Scan\",\n      \"Total Cost\": 18000\n    }\n  }\n]"
    );
    // A text plan (Oracle) is shown as is.
    shell.set(&plan_state(
        ExplainDbType::Oracle,
        json!("Plan hash value: 1\n| Id |"),
        vec![node("0", "SELECT", &[], vec![])],
    ));
    shell.select(ExplainView::Raw);
    assert_eq!(shell.viewer.read_with(&shell.cx, |viewer, _| viewer.raw_text()), "Plan hash value: 1\n| Id |");
    assert!(shell.has("explain-raw"));
}

// ---- Tree (EPT) ----

#[gpui_kit::test]
fn tree_collapse_toggle(cx: &mut TestAppContext) {
    // ExplainPlanNodeTree.spec.ts:84: the disclosure button toggles the children.
    let mut shell = shell(cx);
    shell.set(&plan_state(ExplainDbType::Postgres, json!([]), six_nodes()));
    shell.select(ExplainView::Tree);
    for at in 0..6 {
        assert!(shell.has_named(format!("explain-tree-row-{at}")), "row {at}");
    }
    // Leaves (3 and 5) have no button.
    assert!(shell.has_named("explain-tree-toggle-0".into()));
    assert!(!shell.has_named("explain-tree-toggle-3".into()));
    assert!(!shell.has_named("explain-tree-toggle-5".into()));

    // Collapsing the Sort (flat index 1) hides its four descendants but not itself.
    shell.click_named("explain-tree-toggle-1".into());
    assert!(shell.viewer.read_with(&shell.cx, |viewer, _| viewer.is_collapsed(1)));
    assert!(shell.has_named("explain-tree-row-1".into()));
    for at in 2..6 {
        assert!(!shell.has_named(format!("explain-tree-row-{at}")), "row {at} is hidden");
    }
    assert!(shell.has_named("explain-tree-row-0".into()));

    // Expanding brings them back, with the same flat indexes.
    shell.click_named("explain-tree-toggle-1".into());
    for at in 0..6 {
        assert!(shell.has_named(format!("explain-tree-row-{at}")), "row {at}");
    }

    // Leaving the tab rebuilds it expanded (Vue unmounts the tree).
    shell.click_named("explain-tree-toggle-1".into());
    shell.select(ExplainView::Summary);
    shell.select(ExplainView::Tree);
    assert!(shell.has_named("explain-tree-row-5".into()));
}

#[gpui_kit::test]
fn tree_preview_hides_actual_rows_keeps_two(cx: &mut TestAppContext) {
    // ExplainPlanNodeTree.spec.ts:64.
    let mut shell = shell(cx);
    let busy = node("0", "Seq Scan", &["Actual Rows: 10", "Filter: a", "Output: b", "Join: c"], vec![]);
    let plain = node("1", "Result", &["Actual Rows: 3"], vec![]);
    shell.set(&plan_state(ExplainDbType::Postgres, json!([]), vec![busy, plain]));
    shell.select(ExplainView::Tree);
    assert!(shell.has_named("explain-tree-actual-0".into()), "a: figure");
    assert!(shell.has_named("explain-tree-preview-0-0".into()));
    assert!(shell.has_named("explain-tree-preview-0-1".into()));
    assert!(!shell.has_named("explain-tree-preview-0-2".into()), "only two entries");
    // A node whose only detail is Actual Rows has no preview, but still a Details button.
    assert!(!shell.has_named("explain-tree-preview-1-0".into()));
    assert!(shell.has_named("explain-tree-details-1".into()));
}

#[gpui_kit::test]
fn tree_details_popover_opens_on_click(cx: &mut TestAppContext) {
    // ExplainPlanNodeTree.spec.ts:72: click-triggered; nodes without details have no button.
    let mut shell = shell(cx);
    shell.set(&plan_state(ExplainDbType::Postgres, json!([]), six_nodes()));
    shell.select(ExplainView::Tree);
    assert!(!shell.has_named("explain-tree-details-0".into()), "Limit has no details");
    assert!(shell.has_named("explain-tree-details-1".into()));
    assert!(!shell.has("explain-tree-popover"));

    shell.click_named("explain-tree-details-1".into());
    assert!(shell.has("explain-tree-popover"));
    assert_eq!(shell.viewer.read_with(&shell.cx, |viewer, _| viewer.open_details()), Some(1));

    // The trigger toggles it closed; a press elsewhere closes it too.
    shell.click_named("explain-tree-details-1".into());
    assert!(!shell.has("explain-tree-popover"));
    shell.click_named("explain-tree-details-1".into());
    assert!(shell.has("explain-tree-popover"));
    shell.click("explain-title");
    assert!(!shell.has("explain-tree-popover"));
}

// ---- Table (EPV:117-143) ----

#[gpui_kit::test]
fn table_view_renders_null_as_text(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    let rows = vec![vec![json!(1), Value::Null, json!("x")], vec![json!(2.5), json!(true)]];
    let result = table(&["id", "note", "extra"], rows.clone());
    shell.set(&ExplainState { table_result: Some(result), ..Default::default() });
    assert_eq!(shell.view(), ExplainView::Table);
    assert!(shell.has("explain-table-header"));
    assert!(shell.has_named("explain-table-row-0".into()));
    assert!(shell.has_named("explain-table-row-1".into()));
    assert!(!shell.has_named("explain-table-row-2".into()));
    // `null` is "NULL"; a missing cell of a short row is "".
    assert_eq!(table_cell_at(&rows[0], 1), "NULL");
    assert_eq!(table_cell_at(&rows[1], 1), "true");
    assert_eq!(table_cell_at(&rows[1], 2), "");

    // A table error replaces the table.
    shell.set(&ExplainState { table_error: Some("Unknown table".into()), ..Default::default() });
    assert!(shell.has("explain-table-error"));
    assert!(!shell.has("explain-table-header"));
}
