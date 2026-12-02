//! Replays the `canvas` section of `tests/fixtures/explain-parity.json` (recorded from the Vue
//! `planCanvas.ts` / `ExplainPlanDiagram.vue` helpers) against `dbx_gpui::explain::layout`, plus the
//! cases of `planCanvas.spec.ts` stated directly (plan P4.1 Task 4).

use dbx_gpui::explain::layout::{
    build_plan_canvas, categorize_plan_node, cost_percent, edge_geometry, edge_stroke_width, extract_actual_rows,
    format_plan_rows, heat_level, hottest, parse_plan_number, row_mismatch, HeatLevel, PlanCanvasLayout,
    PlanCanvasNode, PlanCategory, GAP_X, NODE_H, NODE_W, PAD,
};
use dbx_gpui::explain::model::ExplainPlanNode;
use dbx_gpui::explain::parse::flatten_explain_plan_nodes;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/explain-parity.json");

fn canvas() -> Value {
    let mut fixture: Value = serde_json::from_str(FIXTURE).expect("fixture is JSON");
    fixture["canvas"].take()
}

fn records<'a>(canvas: &'a Value, key: &str) -> &'a Vec<Value> {
    canvas[key].as_array().unwrap_or_else(|| panic!("canvas.{key} is an array"))
}

/// A recorded number: `null` is `undefined`; NaN and the infinities are `{"$number": ...}`.
fn num(value: &Value) -> Option<f64> {
    match value {
        Value::Null => None,
        Value::Number(n) => n.as_f64(),
        Value::Object(o) => match o["$number"].as_str().expect("$number") {
            "NaN" => Some(f64::NAN),
            "Infinity" => Some(f64::INFINITY),
            "-Infinity" => Some(f64::NEG_INFINITY),
            other => panic!("unknown $number {other}"),
        },
        other => panic!("not a number: {other}"),
    }
}

fn same(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            (a.is_nan() && b.is_nan()) || a == b || (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.)
        }
        _ => false,
    }
}

fn plan_node(id: &str, node_type: &str) -> ExplainPlanNode {
    ExplainPlanNode { id: id.into(), title: node_type.into(), node_type: node_type.into(), ..Default::default() }
}

fn with(
    mut node: ExplainPlanNode,
    cost: Option<&str>,
    rows: Option<&str>,
    children: Vec<ExplainPlanNode>,
) -> ExplainPlanNode {
    node.cost = cost.map(str::to_string);
    node.rows = rows.map(str::to_string);
    node.children = children;
    node
}

/// root(Limit) -> Sort -> Hash Join -> [Seq Scan, Hash -> Index Scan] (`planCanvas.spec.ts:100-135`).
fn postgres_plan() -> Vec<ExplainPlanNode> {
    let mut sort = with(
        plan_node("0.0", "Sort"),
        Some("24000.00..24102.11"),
        Some("42000"),
        vec![with(
            plan_node("0.0.0", "Hash Join"),
            Some("0.29..23800.00"),
            Some("42000"),
            vec![
                with(plan_node("0.0.0.0", "Seq Scan"), Some("0.00..18000.00"), Some("1200000"), vec![]),
                with(
                    plan_node("0.0.0.1", "Hash"),
                    Some("0.29..1200.00"),
                    Some("18500"),
                    vec![with(plan_node("0.0.0.1.0", "Index Scan"), Some("0.29..1100.00"), Some("18500"), vec![])],
                ),
            ],
        )],
    );
    sort.details = vec!["Sort: o.created_at DESC".into(), "Actual Rows: 83911".into()];
    vec![with(plan_node("0", "Limit"), Some("24102.11..24180.37"), Some("100"), vec![sort])]
}

fn node_of<'a>(roots: &'a [ExplainPlanNode], layout: &'a PlanCanvasLayout, node_type: &str) -> &'a PlanCanvasNode {
    let flat = flatten_explain_plan_nodes(roots);
    layout.nodes.iter().find(|n| flat[n.flat_index].node_type == node_type).unwrap_or_else(|| panic!("no {node_type}"))
}

#[test]
fn canvas_cases_replay_fixture() {
    let canvas = canvas();

    let constants = &canvas["constants"];
    assert_eq!(
        [NODE_W, NODE_H, GAP_X, dbx_gpui::explain::layout::GAP_Y, PAD],
        [
            constants["nodeW"].as_f64().unwrap() as f32,
            constants["nodeH"].as_f64().unwrap() as f32,
            constants["gapX"].as_f64().unwrap() as f32,
            constants["gapY"].as_f64().unwrap() as f32,
            constants["pad"].as_f64().unwrap() as f32,
        ]
    );

    let categorize = records(&canvas, "categorize");
    assert!(categorize.len() >= 100, "{} categorize records", categorize.len());
    for r in categorize {
        let node_type = r["nodeType"].as_str().unwrap();
        assert_eq!(categorize_plan_node(node_type).slug(), r["category"].as_str().unwrap(), "categorize {node_type:?}");
    }

    let numbers = records(&canvas, "parsePlanNumber");
    assert!(numbers.len() >= 40);
    for r in numbers {
        let value = r["value"].as_str();
        assert!(
            same(parse_plan_number(value), num(&r["result"])),
            "parsePlanNumber {value:?}: {:?} vs {}",
            parse_plan_number(value),
            r["result"]
        );
    }

    let actuals = records(&canvas, "extractActualRows");
    assert!(actuals.len() >= 15);
    for r in actuals {
        let mut node = plan_node("0", "Sort");
        node.details = r["details"].as_array().unwrap().iter().map(|d| d.as_str().unwrap().to_string()).collect();
        assert!(same(extract_actual_rows(&node), num(&r["result"])), "extractActualRows {:?}", node.details);
    }

    let layouts = records(&canvas, "buildPlanCanvas");
    assert!(layouts.len() >= 60);
    for r in layouts {
        let name = r["name"].as_str().unwrap();
        let roots: Vec<ExplainPlanNode> =
            serde_json::from_value(r["roots"].clone()).unwrap_or_else(|e| panic!("{name}: roots: {e}"));
        let layout = build_plan_canvas(&roots);
        let want = &r["layout"];
        let want_nodes = want["nodes"].as_array().unwrap();
        let want_edges = want["edges"].as_array().unwrap();
        assert_eq!(layout.nodes.len(), want_nodes.len(), "{name}: node count");
        assert_eq!(layout.edges.len(), want_edges.len(), "{name}: edge count");
        assert_eq!(layout.width as f64, want["width"].as_f64().unwrap(), "{name}: width");
        assert_eq!(layout.height as f64, want["height"].as_f64().unwrap(), "{name}: height");
        let flat = flatten_explain_plan_nodes(&roots);
        for (got, want) in layout.nodes.iter().zip(want_nodes) {
            let id = want["id"].as_str().unwrap();
            assert_eq!(flat[got.flat_index].id, id, "{name}: pre-order id");
            assert_eq!(got.category.slug(), want["category"].as_str().unwrap(), "{name} {id}: category");
            assert_eq!(got.x as f64, want["x"].as_f64().unwrap(), "{name} {id}: x");
            assert_eq!(got.y as f64, want["y"].as_f64().unwrap(), "{name} {id}: y");
            assert!(
                same(got.cost_share, num(&want["costShare"])),
                "{name} {id}: costShare {:?} vs {}",
                got.cost_share,
                want["costShare"]
            );
            assert!(same(got.rows, num(&want["rows"])), "{name} {id}: rows");
            assert!(same(got.actual_rows, num(&want["actualRows"])), "{name} {id}: actualRows");
        }
        for (got, want) in layout.edges.iter().zip(want_edges) {
            assert_eq!(got.from as u64, want["from"].as_u64().unwrap(), "{name}: edge from");
            assert_eq!(got.to as u64, want["to"].as_u64().unwrap(), "{name}: edge to");
            assert!(same(got.rows, num(&want["rows"])), "{name}: edge rows");
        }
    }

    let heat = records(&canvas, "heatLevel");
    assert!(heat.len() >= 20);
    for r in heat {
        let want = match r["level"].as_str().unwrap() {
            "none" => HeatLevel::None,
            "cool" => HeatLevel::Cool,
            "warm" => HeatLevel::Warm,
            "hot" => HeatLevel::Hot,
            other => panic!("level {other}"),
        };
        assert_eq!(heat_level(num(&r["share"])), want, "heatLevel {}", r["share"]);
    }

    let strokes = records(&canvas, "edgeStrokeWidth");
    assert!(strokes.len() >= 30);
    for r in strokes {
        let got = edge_stroke_width(num(&r["rows"])) as f64;
        let want = r["width"].as_f64().unwrap();
        assert!((got - want).abs() < 1e-5, "edgeStrokeWidth {}: {got} vs {want}", r["rows"]);
    }

    let formats = records(&canvas, "formatPlanRows");
    assert!(formats.len() >= 30);
    for r in formats {
        assert_eq!(format_plan_rows(num(&r["rows"])), r["text"].as_str().unwrap(), "formatPlanRows {}", r["rows"]);
    }

    let percents = records(&canvas, "costPercent");
    assert!(percents.len() >= 20);
    for r in percents {
        assert_eq!(cost_percent(num(&r["share"])), r["text"].as_str().unwrap(), "costPercent {}", r["share"]);
    }

    let mismatches = records(&canvas, "rowMismatch");
    assert!(mismatches.len() >= 100);
    for r in mismatches {
        let node = PlanCanvasNode {
            flat_index: 0,
            category: PlanCategory::Other,
            x: 0.,
            y: 0.,
            cost_share: None,
            rows: num(&r["rows"]),
            actual_rows: num(&r["actualRows"]),
        };
        assert_eq!(
            row_mismatch(&node).as_deref(),
            r["label"].as_str(),
            "rowMismatch rows={} actual={}",
            r["rows"],
            r["actualRows"]
        );
    }
}

#[test]
fn categories_overlap_rules() {
    let expectations: [(PlanCategory, &[&str]); 10] = [
        (
            PlanCategory::Tscan,
            &["Seq Scan", "ALL", "Full Table Scan", "Table Scan", "Clustered Index Scan", "TABLE ACCESS FULL", "CSCN2"],
        ),
        (
            PlanCategory::Iscan,
            &[
                "Index Scan",
                "Index Only Scan",
                "Bitmap Index Scan",
                "Bitmap Heap Scan",
                "Index Seek",
                "INDEX RANGE SCAN",
                "INDEX UNIQUE SCAN",
                "INDEX FULL SCAN",
                "range",
                "ref",
                "SSEK2",
                "CSEK2",
                "Clustered Index Seek",
            ],
        ),
        (
            PlanCategory::Lookup,
            &["Key Lookup", "RID Lookup", "TABLE ACCESS BY INDEX ROWID", "eq_ref", "Unique Key Lookup"],
        ),
        (
            PlanCategory::Join,
            &[
                "Nested Loop",
                "Nested Loops",
                "Hash Join",
                "Merge Join",
                "Hash Match",
                "HASH JOIN",
                "NESTED LOOPS",
                "HASH2",
                "NEST LOOP",
                "hash join",
            ],
        ),
        (
            PlanCategory::Sort,
            &["Sort", "Incremental Sort", "filesort", "Filesort", "ordering_operation", "SORT ORDER BY"],
        ),
        (
            PlanCategory::Agg,
            &[
                "Aggregate",
                "HashAggregate",
                "GroupAggregate",
                "Partial Aggregate",
                "Stream Aggregate",
                "grouping_operation",
                "HASH GROUP BY",
                "SORT AGGREGATE",
                "HAGR2",
                "SAGR2",
            ],
        ),
        (
            PlanCategory::Mat,
            &[
                "Hash",
                "Materialize",
                "CTE Scan",
                "Table Spool",
                "Index Spool",
                "materialized_from_subquery",
                "TEMP TABLE TRANSFORMATION",
            ],
        ),
        (PlanCategory::Xchg, &["Gather", "Gather Merge", "Parallelism", "PX SEND", "PX RECEIVE", "Exchange"]),
        (PlanCategory::Mod, &["Insert", "Update", "Delete", "Merge", "Table Insert", "Clustered Index Update"]),
        (
            PlanCategory::Result,
            &["Result", "Limit", "SELECT", "SELECT STATEMENT", "query_block", "NSET2", "PRJT2", "union_result"],
        ),
    ];
    for (category, operators) in expectations {
        for operator in operators {
            assert_eq!(categorize_plan_node(operator), category, "{operator}");
        }
    }
    for operator in ["Compute Scalar", "", "   ", "Merge Append"] {
        assert_eq!(categorize_plan_node(operator), PlanCategory::Other, "{operator:?}");
    }
    for (operator, category) in [
        ("Merge Join", PlanCategory::Join),
        ("Merge", PlanCategory::Mod),
        ("Gather Merge", PlanCategory::Xchg),
        ("Clustered Index Scan", PlanCategory::Tscan),
        ("Index Scan", PlanCategory::Iscan),
        ("Index Spool", PlanCategory::Mat),
        ("eq_ref", PlanCategory::Lookup),
        ("ref", PlanCategory::Iscan),
        ("SORT AGGREGATE", PlanCategory::Agg),
        ("SORT ORDER BY", PlanCategory::Sort),
        ("HashAggregate", PlanCategory::Agg),
        ("Hash", PlanCategory::Mat),
        ("TABLE ACCESS FULL", PlanCategory::Tscan),
        ("TABLE ACCESS BY INDEX ROWID", PlanCategory::Lookup),
    ] {
        assert_eq!(categorize_plan_node(operator), category, "{operator}");
    }
    assert_eq!(PlanCategory::Tscan.label_key(), "explain.catTscan");
    assert_eq!(PlanCategory::Other.label_key(), "explain.catOther");
}

#[test]
fn plan_numbers_read_like_js() {
    assert_eq!(parse_plan_number(Some("12.34")), Some(12.34));
    assert_eq!(parse_plan_number(Some("1,234")), Some(1234.));
    assert_eq!(parse_plan_number(Some("0.29..1830.12")), Some(1830.12));
    assert_eq!(parse_plan_number(Some("1200K")), Some(1_200_000.));
    assert_eq!(parse_plan_number(Some("96M")), Some(96_000_000.));
    assert_eq!(parse_plan_number(Some("5842 (1)")), Some(5842.));
    assert_eq!(parse_plan_number(None), None);
    for text in ["", "   ", "N/A", "Good Enough Plan Found"] {
        assert_eq!(parse_plan_number(Some(text)), None, "{text:?}");
    }
    let mut node = plan_node("1", "Sort");
    node.details = vec!["Sort: a".into(), "Actual Rows: 83,911".into()];
    assert_eq!(extract_actual_rows(&node), Some(83911.));
    node.details = vec!["Sort: a".into()];
    assert_eq!(extract_actual_rows(&node), None);
}

#[test]
fn self_cost_clamped_below_zero() {
    let roots = vec![with(
        plan_node("0", "Limit"),
        Some("10"),
        None,
        vec![with(plan_node("0.0", "Seq Scan"), Some("40"), None, vec![])],
    )];
    let layout = build_plan_canvas(&roots);
    assert_eq!(layout.nodes[0].cost_share, Some(0.));
    assert_eq!(layout.nodes[1].cost_share, Some(1.));
}

#[test]
fn no_numeric_cost_leaves_share_none() {
    let roots = vec![with(plan_node("0", "Plan"), None, None, vec![plan_node("0.0", "Plan")])];
    let layout = build_plan_canvas(&roots);
    assert!(layout.nodes.iter().all(|n| n.cost_share.is_none()));
    assert_eq!(hottest(&layout), Some(0));
}

#[test]
fn multiple_roots_stack() {
    let layout = build_plan_canvas(&[plan_node("0", "Limit"), plan_node("1", "Limit")]);
    assert_eq!(layout.nodes[0].x, layout.nodes[1].x);
    assert!(layout.nodes[1].y - layout.nodes[0].y >= NODE_H);
    assert!(layout.edges.is_empty());
}

#[test]
fn empty_plan_zero_size() {
    assert_eq!(build_plan_canvas(&[]), PlanCanvasLayout { nodes: vec![], edges: vec![], width: 0., height: 0. });
}

#[test]
fn parent_centered_between_children() {
    let roots = postgres_plan();
    let layout = build_plan_canvas(&roots);
    assert_eq!(layout.nodes.len(), 6);
    assert_eq!(layout.edges.len(), 5);
    let root = node_of(&roots, &layout, "Limit");
    let sort = node_of(&roots, &layout, "Sort");
    let join = node_of(&roots, &layout, "Hash Join");
    let seq = node_of(&roots, &layout, "Seq Scan");
    let hash = node_of(&roots, &layout, "Hash");
    let index = node_of(&roots, &layout, "Index Scan");
    assert_eq!(root.x, PAD);
    assert!(root.x < sort.x && sort.x < join.x);
    assert_eq!(join.y, (seq.y + hash.y) / 2.);
    assert_eq!(hash.y, index.y);
    assert_eq!(seq.rows, Some(1_200_000.));
    assert_eq!(sort.actual_rows, Some(83911.));
    let into_seq = layout.edges.iter().find(|e| layout.nodes[e.to] == *seq).expect("edge into Seq Scan");
    assert_eq!(into_seq.rows, Some(1_200_000.));
    let shares: f64 = layout.nodes.iter().map(|n| n.cost_share.expect("every node has a cost")).sum();
    assert!((shares - 1.).abs() < 1e-10);
}

#[test]
fn cards_never_overlap() {
    let layout = build_plan_canvas(&postgres_plan());
    for (i, a) in layout.nodes.iter().enumerate() {
        for (j, b) in layout.nodes.iter().enumerate() {
            if i != j {
                assert!(!((a.x - b.x).abs() < NODE_W && (a.y - b.y).abs() < NODE_H), "cards {i} and {j} overlap");
            }
        }
        assert!(a.x + NODE_W <= layout.width && a.y + NODE_H <= layout.height);
    }
}

#[test]
fn hottest_first_max() {
    let roots = vec![with(
        plan_node("0", "Limit"),
        Some("100"),
        None,
        vec![
            with(plan_node("0.0", "Seq Scan"), Some("50"), None, vec![]),
            with(plan_node("0.1", "Seq Scan"), Some("50"), None, vec![]),
        ],
    )];
    let layout = build_plan_canvas(&roots);
    // self costs: root 0, then 50 and 50 (a tie), so the first of the tied maxima wins.
    assert_eq!(hottest(&layout), Some(1));
    assert_eq!(hottest(&PlanCanvasLayout::default()), None);
}

#[test]
fn edge_geometry_elbow_and_label() {
    let roots = postgres_plan();
    let layout = build_plan_canvas(&roots);
    // Hash Join (index 2) -> Seq Scan (index 3).
    let edge = layout.edges.iter().find(|e| e.from == 2 && e.to == 3).expect("edge");
    let geometry = edge_geometry(&layout, edge);
    let (from, to) = (&layout.nodes[2], &layout.nodes[3]);
    assert_eq!((geometry.points[0].x, geometry.points[0].y), (from.x + NODE_W, from.y + NODE_H / 2.));
    assert_eq!((geometry.points[1].x, geometry.points[1].y), (to.x - GAP_X / 2., from.y + NODE_H / 2.));
    assert_eq!((geometry.points[2].x, geometry.points[2].y), (to.x - GAP_X / 2., to.y + NODE_H / 2.));
    assert_eq!((geometry.points[3].x, geometry.points[3].y), (to.x, to.y + NODE_H / 2.));
    assert_eq!(geometry.label, "1.2M");
    assert_eq!((geometry.label_at.x, geometry.label_at.y), (to.x - 8., to.y + NODE_H / 2. - 8.));
    assert_eq!(geometry.width, edge_stroke_width(Some(1_200_000.)));
}

#[test]
fn mismatch_uses_per_execution() {
    let mut node = plan_node("0", "Index Scan");
    node.rows = Some("100".into());
    node.details = vec!["Actual Rows: 5000".into(), "Actual Rows Per Execution: 150".into()];
    assert_eq!(extract_actual_rows(&node), Some(150.));
    let layout = build_plan_canvas(&[node.clone()]);
    assert_eq!(row_mismatch(&layout.nodes[0]), None);
    node.details = vec!["Actual Rows: 5000".into()];
    let layout = build_plan_canvas(&[node]);
    assert_eq!(row_mismatch(&layout.nodes[0]).as_deref(), Some("×50.0"));
}
