//! The explain Canvas tab (plan P4.1 Task 8): `ExplainPlanDiagram.vue` ("EPD") replayed from
//! `ExplainPlanDiagram.spec.ts`, in a test window.
//!
//! Rendered text cannot be read back from a gpui test window, so what a card or the inspector shows
//! is checked through `ExplainDiagram::card_text` / `inspector_text` / `legend_texts` (the drawing
//! uses the same values) and the rendered structure through `debug_selector`s. Like the canvas
//! tests, they compare against measured sizes and rely on three `run_until_parked` passes to chain
//! paint, the deferred sync and the host's redraw.

use std::cell::RefCell;
use std::rc::Rc;

use dbx_core::db::QueryResult;
use dbx_gpui::explain::diagram::{
    category_color, category_icon, heat_badge, heat_color, CardText, ExplainDiagram, InspectorText,
};
use dbx_gpui::explain::layout::{HeatLevel, PlanCategory};
use dbx_gpui::explain::model::{ExplainDbType, ExplainPlanNode, ParsedExplainPlan};
use dbx_gpui::explain::parse::parse_json_explain;
use dbx_gpui::explain::state::ExplainState;
use dbx_gpui::explain::viewer::{ExplainView, ExplainViewer};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::icons::IconName;
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::canvas::PanZoomCanvas;
use gpui_kit::{
    point, px, rgb, size, AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext,
};
use serde_json::{json, Value};

struct Shell {
    diagram: Entity<ExplainDiagram>,
    cx: VisualTestContext,
}

fn init(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
    });
}

fn shell(cx: &mut TestAppContext) -> Shell {
    init(cx);
    let slot: Rc<RefCell<Option<Entity<ExplainDiagram>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        dbx_gpui::theme::apply(window, cx);
        let diagram = cx.new(|cx| ExplainDiagram::new(window, cx));
        *out.borrow_mut() = Some(diagram.clone());
        gpui_kit::component::Root::new(diagram, window, cx)
    });
    let diagram = slot.borrow_mut().take().expect("diagram");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(600.)));
    cx.run_until_parked();
    Shell { diagram, cx }
}

fn node(id: &str, node_type: &str) -> ExplainPlanNode {
    ExplainPlanNode { id: id.into(), title: node_type.into(), node_type: node_type.into(), ..Default::default() }
}

fn with(mut node: ExplainPlanNode, f: impl FnOnce(&mut ExplainPlanNode)) -> ExplainPlanNode {
    f(&mut node);
    node
}

fn plan_of(nodes: Vec<ExplainPlanNode>) -> Rc<ParsedExplainPlan> {
    Rc::new(ParsedExplainPlan { db_type: ExplainDbType::Postgres, raw: Value::Null, nodes })
}

/// `postgresPlan()` of the spec: Limit > Sort > Hash Join > [Seq Scan, Hash > Index Scan].
/// Flat order: 0 Limit, 1 Sort, 2 Hash Join, 3 Seq Scan, 4 Hash, 5 Index Scan.
fn postgres_plan() -> Rc<ParsedExplainPlan> {
    let seq = with(node("0.0.0.0", "Seq Scan"), |n| {
        n.relation = Some("orders".into());
        n.cost = Some("0.00..18000.00".into());
        n.rows = Some("1200000".into());
        n.details = vec!["Filter: created_at >= '2026-01-01'".into()];
    });
    let index = with(node("0.0.0.1.0", "Index Scan"), |n| {
        n.relation = Some("customers".into());
        n.index = Some("idx_customers_region".into());
        n.cost = Some("0.29..1100.00".into());
        n.rows = Some("18500".into());
    });
    let hash = with(node("0.0.0.1", "Hash"), |n| {
        n.cost = Some("0.29..1200.00".into());
        n.rows = Some("18500".into());
        n.children = vec![index];
    });
    let join = with(node("0.0.0", "Hash Join"), |n| {
        n.cost = Some("0.29..23800.00".into());
        n.rows = Some("42000".into());
        n.details = vec!["Join: Inner".into()];
        n.children = vec![seq, hash];
    });
    let sort = with(node("0.0", "Sort"), |n| {
        n.cost = Some("24000.00..24102.11".into());
        n.rows = Some("42000".into());
        n.details = vec!["Sort: o.created_at DESC".into(), "Actual Rows: 84000".into()];
        n.children = vec![join];
    });
    plan_of(vec![with(node("0", "Limit"), |n| {
        n.cost = Some("24102.11..24180.37".into());
        n.rows = Some("100".into());
        n.children = vec![sort];
    })])
}

fn query_result(cell: &Value) -> QueryResult {
    serde_json::from_value(json!({
        "columns": ["QUERY PLAN"],
        "rows": [[cell.to_string()]],
        "affected_rows": 0,
        "execution_time_ms": 1
    }))
    .expect("query result")
}

impl Shell {
    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
        }
    }

    fn set(&mut self, plan: &Rc<ParsedExplainPlan>, generation: u64) {
        let diagram = self.diagram.clone();
        let plan = plan.clone();
        self.cx.update(|window, app| diagram.update(app, |d, cx| d.set_plan(&plan, generation, window, cx)));
        self.settle();
    }

    fn canvas(&self) -> Entity<PanZoomCanvas> {
        self.diagram.read_with(&self.cx, |d, _| d.canvas().clone())
    }

    fn card(&self, index: usize) -> Option<CardText> {
        self.diagram.read_with(&self.cx, |d, cx| d.card_text(index, cx))
    }

    fn card_count(&self) -> usize {
        self.diagram.read_with(&self.cx, |d, _| d.layout().nodes.len())
    }

    /// The first card titled `title`.
    fn find(&self, title: &str) -> (usize, CardText) {
        (0..self.card_count())
            .filter_map(|index| self.card(index).map(|text| (index, text)))
            .find(|(_, text)| text.title == title)
            .unwrap_or_else(|| panic!("no card titled {title}"))
    }

    fn inspector(&self) -> InspectorText {
        self.diagram.read_with(&self.cx, |d, cx| d.inspector_text(cx)).expect("inspector text")
    }

    fn selected(&self) -> Option<usize> {
        self.diagram.read_with(&self.cx, |d, _| d.selected_index())
    }

    fn percent(&self) -> i32 {
        self.canvas().read_with(&self.cx, |canvas, _| canvas.viewport().zoom_percent())
    }

    fn rem_scale(&mut self) -> f32 {
        self.cx.update(|window, _| f32::from(window.rem_size()) / 16.)
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn has_card(&mut self, index: usize) -> bool {
        let selector: &'static str = Box::leak(format!("plan-card-{index}").into_boxed_str());
        self.has(selector)
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn click_card(&mut self, index: usize) {
        let selector: &'static str = Box::leak(format!("plan-card-{index}").into_boxed_str());
        self.click(selector);
    }

    fn scroll(&self) -> (f32, f32) {
        self.canvas().read_with(&self.cx, |canvas, _| {
            let scroll = canvas.viewport().transform().scroll;
            (scroll.x, scroll.y)
        })
    }
}

#[gpui_kit::test]
fn one_card_per_node_one_edge_per_link(cx: &mut TestAppContext) {
    // EPD spec :97.
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);

    assert_eq!(shell.card_count(), 6);
    for index in 0..6 {
        assert!(shell.has_card(index), "card {index} is rendered");
    }
    assert!(!shell.has_card(6));
    let edges = shell.diagram.read_with(&shell.cx, |d, _| d.edges().to_vec());
    assert_eq!(edges.len(), 5);
    assert!(edges.iter().all(|edge| !edge.label.is_empty()));
}

#[gpui_kit::test]
fn cost_badge_on_numeric_cost(cx: &mut TestAppContext) {
    // EPD spec :105: the scan's self cost is 18000 of the plan's 24180.37.
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);

    let (_, seq) = shell.find("Seq Scan");
    assert_eq!(seq.badge.as_deref(), Some("74.4%"));
    assert!(seq.full().contains("74.4%"));
    assert!(seq.full().contains("orders"));
    let (_, index) = shell.find("Index Scan");
    assert!(index.full().contains("idx_customers_region"));
    assert_eq!(index.relation, "customers [idx_customers_region]");
}

#[gpui_kit::test]
fn no_badge_without_cost(cx: &mut TestAppContext) {
    // EPD spec :114.
    let mut shell = shell(cx);
    let only = with(node("0", "Plan"), |n| n.details = vec!["explain plan text".into()]);
    shell.set(&plan_of(vec![only]), 1);

    assert_eq!(shell.card_count(), 1);
    let card = shell.card(0).expect("card");
    assert_eq!(card.badge, None);
    assert!(!card.full().contains('%'));
}

#[gpui_kit::test]
fn mismatch_flag(cx: &mut TestAppContext) {
    // EPD spec :121: Sort estimates 42000 and measured 84000.
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);

    let (_, sort) = shell.find("Sort");
    assert_eq!(sort.mismatch.as_deref(), Some("×2.0"));
    assert!(sort.full().contains("×2.0"));
    let (_, index) = shell.find("Index Scan");
    assert!(!index.full().contains('×'));
}

#[gpui_kit::test]
fn preselects_hottest_and_click_selects(cx: &mut TestAppContext) {
    // EPD spec :128.
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);

    let (seq_at, _) = shell.find("Seq Scan");
    assert_eq!(shell.selected(), Some(seq_at));
    let inspector = shell.inspector();
    assert_eq!(inspector.title, "Seq Scan");
    assert_eq!(inspector.category, "Table scan");
    assert!(inspector.details.iter().any(|d| d.value.contains("created_at >= '2026-01-01'")));
    assert!(shell.has("plan-inspector"));

    let (index_at, _) = shell.find("Index Scan");
    shell.click_card(index_at);
    assert_eq!(shell.selected(), Some(index_at));
    let inspector = shell.inspector();
    assert_eq!(inspector.title, "Index Scan");
    assert_eq!(inspector.category, "Index scan");
    assert!(inspector.relation.contains("idx_customers_region"));
    assert_ne!(inspector.category, "Table scan");
    assert!(!inspector.details.iter().any(|d| d.value.contains("created_at")));
}

#[gpui_kit::test]
fn analyze_plan_mismatch_and_root_details(cx: &mut TestAppContext) {
    // EPD spec :144: a plan parsed from real EXPLAIN ANALYZE output.
    let analyze = json!([{
        "Plan": {
            "Node Type": "Sort",
            "Startup Cost": 24000.0,
            "Total Cost": 24102.11,
            "Plan Rows": 42000,
            "Actual Rows": 96000,
            "Actual Loops": 1,
            "Actual Startup Time": 812.44,
            "Actual Total Time": 851.09,
            "Plans": [{
                "Node Type": "Seq Scan",
                "Relation Name": "orders",
                "Startup Cost": 0.0,
                "Total Cost": 18000.0,
                "Plan Rows": 1200000,
                "Actual Rows": 1187423,
                "Actual Loops": 1
            }]
        },
        "Planning Time": 0.482,
        "Execution Time": 862.104
    }]);
    let parsed = parse_json_explain(ExplainDbType::Postgres, &query_result(&analyze));
    let mut shell = shell(cx);
    shell.set(&Rc::new(parsed), 1);

    let (sort_at, sort) = shell.find("Sort");
    assert_eq!(sort.mismatch.as_deref(), Some("×2.3"));
    let (_, seq) = shell.find("Seq Scan");
    assert!(!seq.full().contains('×'));

    // Planning and execution time live on the root node, which is not the costliest one.
    shell.click_card(sort_at);
    let inspector = shell.inspector();
    assert!(inspector.details.iter().any(|d| d.label.as_deref() == Some("Planning Time")));
    assert!(inspector.details.iter().any(|d| d.value.contains("862.104 ms")));
}

#[gpui_kit::test]
fn sqlserver_per_execution_no_false_flag(cx: &mut TestAppContext) {
    // EPD spec :180: 1000 cumulative rows over 100 executions is 10 per execution, the estimate.
    let mut shell = shell(cx);
    let seek = with(node("1", "Index Seek"), |n| {
        n.relation = Some("dbo.orders".into());
        n.cost = Some("0.85".into());
        n.rows = Some("10".into());
        n.details = vec![
            "Actual Rows: 1000".into(),
            "Actual Threads: 3".into(),
            "Actual Executions: 100".into(),
            "Actual Rows Per Execution: 10".into(),
        ];
    });
    let loops = with(node("0", "Nested Loops"), |n| {
        n.cost = Some("1.2".into());
        n.rows = Some("1000".into());
        n.details = vec!["Actual Rows: 1000".into(), "Actual Threads: 3".into(), "Actual Executions: 3".into()];
        n.children = vec![seek];
    });
    shell.set(&plan_of(vec![loops]), 1);

    assert_eq!(shell.find("Index Seek").1.mismatch, None);
    assert_eq!(shell.find("Nested Loops").1.mismatch, None);
    assert!(!shell.find("Index Seek").1.full().contains('×'));
}

#[gpui_kit::test]
fn sqlserver_still_flags_per_execution_misestimate(cx: &mut TestAppContext) {
    // EPD spec :207.
    let mut shell = shell(cx);
    let seek = with(node("0", "Index Seek"), |n| {
        n.relation = Some("dbo.orders".into());
        n.cost = Some("0.85".into());
        n.rows = Some("10".into());
        n.details =
            vec!["Actual Rows: 5000".into(), "Actual Executions: 100".into(), "Actual Rows Per Execution: 50".into()];
    });
    shell.set(&plan_of(vec![seek]), 1);

    assert_eq!(shell.find("Index Seek").1.mismatch.as_deref(), Some("×5.0"));
}

#[gpui_kit::test]
fn zoom_controls_stay_in_range(cx: &mut TestAppContext) {
    // EPD spec :222: 100 % -> 50 % -> 160 %. The fit that follows a new plan is undone first (the
    // spec's happy-dom viewport has no size, so Vue stays at 100 % there).
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);
    shell.canvas().update(&mut shell.cx, |canvas, cx| canvas.set_zoom(1.0, None, cx));
    shell.settle();
    assert_eq!(shell.diagram.read_with(&shell.cx, |d, cx| d.zoom_label(cx)), "100%");

    for _ in 0..10 {
        shell.click("plan-zoom-out");
    }
    assert_eq!(shell.percent(), 50);
    assert_eq!(shell.diagram.read_with(&shell.cx, |d, cx| d.zoom_label(cx)), "50%");

    for _ in 0..20 {
        shell.click("plan-zoom-in");
    }
    assert_eq!(shell.percent(), 160);
    assert_eq!(shell.diagram.read_with(&shell.cx, |d, cx| d.zoom_label(cx)), "160%");
}

/// `min(clientWidth / width, clientHeight / height, 1.3)` through `Number(x.toFixed(2))`, as a percent.
fn expected_fit_percent(shell: &Shell) -> i32 {
    let (vw, vh) = shell.canvas().read_with(&shell.cx, |canvas, _| canvas.viewport().viewport_size());
    let (cw, ch) = shell.diagram.read_with(&shell.cx, |d, _| (d.layout().width, d.layout().height));
    let zoom = (vw / cw).min(vh / ch).min(1.3);
    (((zoom * 100.).round() / 100.) * 100.).round() as i32
}

#[gpui_kit::test]
fn fit_on_new_plan_after_bounds(cx: &mut TestAppContext) {
    // EPD:190-197: a new plan resets the selection and fits once the viewport is measured.
    let mut shell = shell(cx);
    let only = with(node("0", "Plan"), |n| n.cost = Some("1.0".into()));
    shell.set(&plan_of(vec![only]), 1);
    // A tiny plan is capped by FIT_ZOOM.
    assert_eq!(shell.percent(), 130);

    let plan = postgres_plan();
    shell.set(&plan, 2);
    let fitted = shell.percent();
    assert!(fitted < 130, "six cards need less than 130 %, got {fitted}");
    assert!((fitted - expected_fit_percent(&shell)).abs() <= 1, "fit is min(vw/cw, vh/ch, 1.3)");

    // The same plan and generation again changes nothing; a new generation refits and deselects.
    shell.canvas().update(&mut shell.cx, |canvas, cx| canvas.set_zoom(1.0, None, cx));
    shell.set(&plan, 2);
    assert_eq!(shell.percent(), 100);
    shell.diagram.update(&mut shell.cx, |d, cx| d.select(2, cx));
    assert_eq!(shell.selected(), Some(2));
    shell.set(&plan, 3);
    assert_eq!(shell.percent(), fitted);
    let hottest = shell.find("Seq Scan").0;
    assert_eq!(shell.selected(), Some(hottest));
}

#[gpui_kit::test]
fn background_drag_pans_card_click_selects(cx: &mut TestAppContext) {
    // EPD:165-188: a press on a card selects and never pans; a drag on the background pans.
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);
    let before = shell.scroll();

    let (index_at, _) = shell.find("Index Scan");
    shell.click_card(index_at);
    assert_eq!(shell.selected(), Some(index_at));
    assert_eq!(shell.scroll(), before);
    assert!(!shell.canvas().read_with(&shell.cx, |canvas, _| canvas.is_panning()));

    // Zoom in so the content is larger than the viewport; scene (18, 18) is left of every card.
    shell.canvas().update(&mut shell.cx, |canvas, cx| canvas.set_zoom(1.6, None, cx));
    shell.settle();
    let scale = shell.rem_scale();
    let origin = shell.cx.debug_bounds("plan-viewport").expect("viewport").origin;
    let start = origin + point(px(18. * 1.6 * scale), px(18. * 1.6 * scale));
    assert_eq!(shell.scroll(), (0., 0.));

    shell.cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    shell.settle();
    assert!(shell.canvas().read_with(&shell.cx, |canvas, _| canvas.is_panning()));
    shell.cx.simulate_mouse_move(
        start + point(px(-20. * scale), px(-20. * scale)),
        MouseButton::Left,
        Modifiers::none(),
    );
    shell.settle();
    // Only x has room: the six-node plan is 2 leaf rows tall, shorter than the viewport at 160 %.
    let (x, _) = shell.scroll();
    assert!(x > 0. && x <= 21., "dragging left scrolls right, got {x}");
    shell.cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::none());
    shell.settle();
    assert!(!shell.canvas().read_with(&shell.cx, |canvas, _| canvas.is_panning()));
    // The drag is not a card click: the selection stays.
    assert_eq!(shell.selected(), Some(index_at));
}

#[gpui_kit::test]
fn inspector_hidden_below_md(cx: &mut TestAppContext) {
    // EPD:279 `hidden ... md:flex`: 768 design px.
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);
    let scale = shell.rem_scale();
    assert!(shell.diagram.read_with(&shell.cx, |d, _| d.inspector_visible()));
    assert!(shell.has("plan-inspector"));

    shell.cx.simulate_resize(size(px(700. * scale), px(600.)));
    shell.settle();
    assert!(!shell.diagram.read_with(&shell.cx, |d, _| d.inspector_visible()));
    assert!(!shell.has("plan-inspector"));

    shell.cx.simulate_resize(size(px(900. * scale), px(600.)));
    shell.settle();
    assert!(shell.diagram.read_with(&shell.cx, |d, _| d.inspector_visible()));
    assert!(shell.has("plan-inspector"));
}

/// `EPD:279` `overflow-auto`: a pane shorter than the header and the grid keeps the inspector inside the
/// pane (it scrolls instead of growing or clipping the plan).
#[gpui_kit::test]
fn inspector_scrolls_when_short(cx: &mut TestAppContext) {
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);
    shell.cx.simulate_resize(size(px(1280.), px(200.)));
    shell.settle();
    let bounds = shell.cx.debug_bounds("plan-inspector").expect("inspector");
    assert!(f32::from(bounds.size.height) <= 200., "the inspector stays inside the pane: {:?}", bounds.size);
    assert!(shell.has("plan-legend") && shell.has("plan-toolbar"));
}

#[gpui_kit::test]
fn inspector_empty_without_nodes(cx: &mut TestAppContext) {
    // EPD:324: `explain.inspectorEmpty`.
    let mut shell = shell(cx);
    shell.set(&plan_of(Vec::new()), 1);

    assert_eq!(shell.card_count(), 0);
    assert!(shell.diagram.read_with(&shell.cx, |d, cx| d.inspector_text(cx)).is_none());
    assert_eq!(shell.selected(), None);
    assert!(shell.has("plan-inspector"));
}

#[gpui_kit::test]
fn legend_texts(cx: &mut TestAppContext) {
    // EPD:270-276.
    let mut shell = shell(cx);
    shell.set(&postgres_plan(), 1);

    let texts = shell.cx.update(|_, app| ExplainDiagram::legend_texts(app));
    assert_eq!(texts, ["Heat = % of total cost", "< 5%", "5–20%", "> 20%", "Edge width = rows"]);
    assert!(shell.has("plan-legend"));
    assert!(shell.has("plan-toolbar"));
}

#[gpui_kit::test]
fn inspector_text_mirrors_the_grid(cx: &mut TestAppContext) {
    // EPD:296-313: the four cells, with "—" for what the node does not have.
    let mut shell = shell(cx);
    let bare = with(node("0", "Plan"), |n| n.details = vec!["explain plan text".into(), "Note: x".into()]);
    shell.set(&plan_of(vec![bare]), 1);

    let inspector = shell.inspector();
    assert_eq!(inspector.cost_share, "—");
    assert_eq!(inspector.cost, "—");
    assert_eq!(inspector.est_rows, "—");
    assert_eq!(inspector.actual_rows, "—");
    assert_eq!(inspector.relation, "");
    assert!(!inspector.mismatch);
    // A detail without a colon has no label; one with a colon splits at the first.
    assert_eq!(inspector.details.len(), 2);
    assert_eq!(inspector.details[0].label, None);
    assert_eq!(inspector.details[1].label.as_deref(), Some("Note"));
    assert_eq!(inspector.details[1].value, "x");
}

#[gpui_kit::test]
fn palette_matches_vue(cx: &mut TestAppContext) {
    // EPD:16-70.
    let mut shell = shell(cx);
    let mut theme = shell.cx.update(|_, app| DbxTheme::get(app));
    assert_eq!(category_color(PlanCategory::Tscan, &theme), rgb(0xfb923c));
    assert_eq!(category_color(PlanCategory::Iscan, &theme), rgb(0x34d399));
    assert_eq!(category_color(PlanCategory::Other, &theme), theme.muted_foreground);
    assert_eq!(heat_color(HeatLevel::Hot, &theme), rgb(0xef4444));
    assert_eq!(heat_color(HeatLevel::None, &theme), theme.muted_foreground);
    assert_eq!(category_icon(PlanCategory::Lookup), IconName::KeyRound);
    assert_eq!(category_icon(PlanCategory::Other), IconName::CircleQuestionMark);

    theme.dark = false;
    assert_eq!(heat_badge(HeatLevel::Cool, &theme), (rgb(0xdcfce7), rgb(0x15803d)));
    assert_eq!(heat_badge(HeatLevel::None, &theme), (theme.muted, theme.muted_foreground));
    theme.dark = true;
    let (bg, fg) = heat_badge(HeatLevel::Hot, &theme);
    assert_eq!(fg, rgb(0xfca5a5));
    assert!((bg.a - 0.3).abs() < 1e-6, "dark badges are `/30`");
}

#[gpui_kit::test]
fn viewer_hosts_diagram_and_remounts_on_return(cx: &mut TestAppContext) {
    // R13: `ExplainViewer` hosts the diagram on the Canvas tab; Vue unmounts it on the other tabs,
    // so coming back resets the selection.
    init(cx);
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

    let mut state = ExplainState::default();
    state.set_plan(Some(postgres_plan()));
    {
        let viewer = viewer.clone();
        cx.update(|window, app| viewer.update(app, |viewer, cx| viewer.set_state(&state, window, cx)));
    }
    for _ in 0..3 {
        cx.run_until_parked();
    }
    let diagram = viewer.read_with(&cx, |viewer, _| viewer.diagram().clone());
    assert_eq!(diagram.read_with(&cx, |d, _| d.layout().nodes.len()), 6);
    assert!(cx.debug_bounds("plan-card-0").is_some());

    diagram.update(&mut cx, |d, cx| d.select(5, cx));
    assert_eq!(diagram.read_with(&cx, |d, _| d.selected_index()), Some(5));
    // Zoomed in and panned: a new scroll box starts at the top-left, fitted.
    let canvas = diagram.read_with(&cx, |d, _| d.canvas().clone());
    canvas.update(&mut cx, |canvas, cx| {
        canvas.set_zoom(1.6, None, cx);
        canvas.scroll_to(50., 20., cx);
    });
    for _ in 0..3 {
        cx.run_until_parked();
    }
    assert_eq!(canvas.read_with(&cx, |c, _| c.viewport().transform().scroll.x), 50.);
    for view in [ExplainView::Tree, ExplainView::Canvas] {
        let viewer = viewer.clone();
        cx.update(|_, app| viewer.update(app, |viewer, cx| viewer.select_view(view, cx)));
        for _ in 0..3 {
            cx.run_until_parked();
        }
    }
    // Back on Canvas: the hottest node again (Seq Scan, flat index 3), refitted and at the top-left.
    assert_eq!(diagram.read_with(&cx, |d, _| d.selected_index()), Some(3));
    let (zoom, scroll) = canvas.read_with(&cx, |c, _| (c.viewport().zoom(), c.viewport().transform().scroll));
    assert!(zoom < 1.6, "zoom {zoom}");
    assert_eq!((scroll.x, scroll.y), (0., 0.));
    assert!(cx.debug_bounds("plan-card-0").is_some());
}
