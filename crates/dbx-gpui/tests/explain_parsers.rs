//! Replays `tests/fixtures/explain-parity.json` (recorded by `scripts/gpui/explain-parity.mjs` from the
//! Vue parsers) against `dbx_gpui::explain::{parse, mysql_compat, js, model}` (plan P4.1 Task 2), plus
//! the spec cases of `postgresExplainPlan.spec.ts` stated directly.

use dbx_core::types::QueryResult;
use dbx_gpui::explain::js::{json_stringify_pretty, number_like, string_value, to_fixed};
use dbx_gpui::explain::model::{detail_entries, DetailEntry, ExplainDbType, ExplainPlanNode};
use dbx_gpui::explain::mysql_compat::mysql_explain_compatibility_hint;
use dbx_gpui::explain::parse::{
    flat_rows, flatten_explain_plan_nodes, parse_explain_cell, parse_json_explain, parse_mysql_explain,
    parse_postgres_explain,
};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/explain-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn db(name: &str) -> ExplainDbType {
    serde_json::from_value(json!(name)).expect("database type")
}

fn result_of(value: &Value) -> QueryResult {
    serde_json::from_value(value.clone()).expect("query result")
}

fn cell_result(text: &str) -> QueryResult {
    result_of(&json!({"columns": ["QUERY PLAN"], "rows": [[text]], "affected_rows": 0, "execution_time_ms": 1}))
}

fn pg(plan: &str) -> Vec<ExplainPlanNode> {
    parse_json_explain(ExplainDbType::Postgres, &cell_result(plan)).nodes
}

fn flat(nodes: &[ExplainPlanNode]) -> Vec<&ExplainPlanNode> {
    flatten_explain_plan_nodes(nodes)
}

#[test]
fn parse_cases_replay_fixture() {
    let fixture = fixture();
    let mut replayed = 0;
    for case in fixture["parse"].as_array().unwrap() {
        let name = s(&case["name"]);
        let kind = s(&case["databaseType"]);
        if kind != "postgres" && kind != "mysql" {
            continue; // SQL Server records are replayed by Task 3.
        }
        assert!(case["error"].is_null(), "{name}: Vue threw {}", case["error"]);
        let plan = parse_json_explain(db(kind), &result_of(&case["result"]));
        let expected: Vec<ExplainPlanNode> =
            serde_json::from_value(case["nodes"].clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(plan.nodes, expected, "{name}: nodes");
        assert_eq!(plan.raw_content(), s(&case["rawContent"]), "{name}: rawContent");
        replayed += 1;
    }
    // 30 postgres, 15 mysql, 6 cross-typed corpus records and the spec inputs.
    assert!(replayed >= 45, "only {replayed} records replayed");
}

#[test]
fn mysql_compat_cases_replay_fixture() {
    let fixture = fixture();
    let cases = fixture["mysqlCompat"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        let name = s(&case["name"]);
        let got = mysql_explain_compatibility_hint(s(&case["message"]), s(&case["sql"]));
        match &case["hint"] {
            Value::Null => assert_eq!(got, None, "{name}"),
            hint => {
                let got = got.unwrap_or_else(|| panic!("{name}: Vue returned a hint"));
                assert_eq!(
                    got.fallback_sql.as_deref(),
                    hint.get("fallbackSql").and_then(Value::as_str),
                    "{name}: fallbackSql"
                );
                assert_eq!(got.supports_json, hint["supportsJson"].as_bool().unwrap(), "{name}: supportsJson");
            }
        }
    }
}

#[test]
fn pg_numbers_print_like_js() {
    // `serde_json` keeps the literal `24000.0` (arbitrary_precision); Vue prints String(24000) = "24000".
    let nodes = pg(
        r#"[{"Plan":{"Node Type":"Sort","Startup Cost":24000.0,"Total Cost":24102.11,"Plan Rows":42000,"Plan Width":96}}]"#,
    );
    assert_eq!(nodes[0].cost.as_deref(), Some("24000..24102.11"));
    assert_eq!(nodes[0].rows.as_deref(), Some("42000"));
    assert_eq!(nodes[0].width.as_deref(), Some("96"));

    let nodes = pg(r#"[{"Plan":{"Node Type":"Seq Scan","Startup Cost":0.0,"Total Cost":18000.0,"Plan Rows":42000}}]"#);
    assert_eq!(nodes[0].cost.as_deref(), Some("0..18000"));
    assert_eq!(nodes[0].rows.as_deref(), Some("42000"));

    // Exponent forms, large and string numbers.
    let nodes =
        pg(r#"[{"Plan":{"Node Type":"R","Startup Cost":1e3,"Total Cost":1.5e3,"Plan Width":1e21,"Plan Rows":"7"}}]"#);
    assert_eq!(nodes[0].cost.as_deref(), Some("1000..1500"));
    assert_eq!(nodes[0].width.as_deref(), Some("1e+21"));
    assert_eq!(nodes[0].rows.as_deref(), Some("7"));

    assert_eq!(number_like(&json!(24000.0)), Some("24000".into()));
    assert_eq!(
        number_like(&serde_json::from_str::<Value>("0.30000000000000004").unwrap()),
        Some("0.30000000000000004".into())
    );
    assert_eq!(number_like(&json!(" ")), None);
    assert_eq!(number_like(&json!(true)), None);
    assert_eq!(string_value(&json!(true)), Some("true".into()));
    assert_eq!(string_value(&json!(null)), None);
}

fn analyze_plan() -> Vec<ExplainPlanNode> {
    pg(r#"[{"Plan":{"Node Type":"Sort","Startup Cost":24000.0,"Total Cost":24102.11,"Plan Rows":42000,"Plan Width":96,
        "Actual Startup Time":812.44,"Actual Total Time":851.09,"Actual Rows":84000,"Actual Loops":1,"Sort Key":["o.created_at DESC"],
        "Plans":[{"Node Type":"Hash Join","Join Type":"Inner","Startup Cost":0.29,"Total Cost":23800.0,"Plan Rows":42000,
          "Actual Startup Time":12.5,"Actual Total Time":700.25,"Actual Rows":84000,"Actual Loops":1,
          "Plans":[
            {"Node Type":"Seq Scan","Relation Name":"orders","Startup Cost":0.0,"Total Cost":18000.0,"Plan Rows":1200000,
             "Filter":"(created_at >= '2026-01-01'::date)","Actual Startup Time":0.011,"Actual Total Time":402.9,"Actual Rows":1187423,"Actual Loops":1},
            {"Node Type":"Index Scan","Relation Name":"customers","Index Name":"idx_customers_region","Startup Cost":0.29,"Total Cost":1100.0,
             "Plan Rows":18500,"Actual Startup Time":0.02,"Actual Total Time":0.31,"Actual Rows":5,"Actual Loops":3700}]}]},
      "Planning Time":0.482,"Execution Time":862.104}]"#)
}

fn by_type<'a>(nodes: &'a [ExplainPlanNode], node_type: &str) -> &'a ExplainPlanNode {
    flat(nodes).into_iter().find(|n| n.node_type == node_type).unwrap_or_else(|| panic!("no {node_type} node"))
}

#[test]
fn pg_analyze_details_order() {
    // postgresExplainPlan.spec.ts:117-120: engine-native details ahead of the measured ones.
    let nodes = analyze_plan();
    assert_eq!(by_type(&nodes, "Hash Join").details[0], "Join: Inner");
    assert_eq!(by_type(&nodes, "Seq Scan").details[0], "Filter: (created_at >= '2026-01-01'::date)");
    assert_eq!(
        by_type(&nodes, "Seq Scan").details,
        ["Filter: (created_at >= '2026-01-01'::date)", "Actual Rows: 1187423", "Actual Time: 0.011..402.9 ms"]
    );
    assert_eq!(
        by_type(&nodes, "Sort").details,
        [
            "Sort: o.created_at DESC",
            "Actual Rows: 84000",
            "Actual Time: 812.44..851.09 ms",
            "Planning Time: 0.482 ms",
            "Execution Time: 862.104 ms"
        ]
    );
}

#[test]
fn pg_planning_time_on_root_only() {
    // postgresExplainPlan.spec.ts:111-115.
    let nodes = analyze_plan();
    assert!(nodes[0].details.contains(&"Planning Time: 0.482 ms".to_string()));
    assert!(nodes[0].details.contains(&"Execution Time: 862.104 ms".to_string()));
    let seq = by_type(&nodes, "Seq Scan");
    assert!(!seq.details.iter().any(|d| d.starts_with("Execution Time") || d.starts_with("Planning Time")));
    assert_eq!(nodes[0].id, "0");
    assert_eq!(by_type(&nodes, "Index Scan").id, "0.0.1");
}

#[test]
fn pg_loops_only_when_more_than_one() {
    // postgresExplainPlan.spec.ts:100-104, and the JS `Number(actualLoops) > 1` edge cases.
    let nodes = analyze_plan();
    assert!(by_type(&nodes, "Index Scan").details.contains(&"Actual Loops: 3700".to_string()));
    assert!(!by_type(&nodes, "Sort").details.iter().any(|d| d.starts_with("Actual Loops")));
    assert!(!by_type(&nodes, "Seq Scan").details.iter().any(|d| d.starts_with("Actual Loops")));
    let loops = |value: &str| {
        let nodes = pg(&format!(r#"[{{"Plan":{{"Node Type":"A","Actual Loops":{value}}}}}]"#));
        nodes[0].details.clone()
    };
    assert_eq!(loops("2"), ["Actual Loops: 2"]);
    assert_eq!(loops(r#""3""#), ["Actual Loops: 3"]);
    assert_eq!(loops("1.5"), ["Actual Loops: 1.5"]);
    assert!(loops("1").is_empty() && loops("0").is_empty() && loops(r#""abc""#).is_empty());
}

#[test]
fn mysql_child_ids_follow_vue() {
    let raw = json!({"query_block": {"select_id": 1, "table": {"table_name": "a", "access_type": "ALL"},
        "nested_loop": [
            {"table": {"table_name": "b", "access_type": "ref"}},
            {"nested_loop": [{"table": {"table_name": "c"}}]}],
        "ordering_operation": {"select_id": 2}}});
    let nodes = parse_mysql_explain(&raw);
    assert_eq!(nodes.len(), 1);
    let root = &nodes[0];
    assert_eq!((root.id.as_str(), root.node_type.as_str()), ("0", "query_block"));
    let ids: Vec<(&str, &str)> = root.children.iter().map(|c| (c.id.as_str(), c.node_type.as_str())).collect();
    // The single `table` is `0.0`, the nested loop continues at `children.length`, and a block child is "operation".
    assert_eq!(ids, [("0.0", "ALL"), ("0.1", "ref"), ("0.2", "operation"), ("0.3", "ordering_operation")]);
    assert_eq!(root.children[2].children[0].id, "0.2.0");
    assert_eq!(root.children[2].children[0].node_type, "table");
    assert_eq!(root.children[0].title, "ALL on a");
    assert_eq!(root.children[2].children[0].title, "table on c");
    assert_eq!(root.rows.as_deref(), Some("1"));
}

#[test]
fn non_json_cell_stays_string_raw() {
    let text = "Seq Scan on orders  (cost=0.00..18000.00 rows=1200000 width=96)";
    for kind in [ExplainDbType::Postgres, ExplainDbType::Mysql] {
        let plan = parse_json_explain(kind, &cell_result(text));
        assert_eq!(plan.raw, Value::String(text.into()));
        assert!(plan.nodes.is_empty());
        assert_eq!(plan.raw_content(), text);
    }
    assert_eq!(parse_explain_cell(&json!("{\"a\": 1.0}")), serde_json::from_str::<Value>("{\"a\": 1.0}").unwrap());
    assert_eq!(parse_explain_cell(&json!("")), json!(""));
    assert_eq!(parse_explain_cell(&json!(5)), json!(5));
    // A scalar or string raw is one non-object item (Postgres) or no object (MySQL): no nodes.
    assert!(parse_postgres_explain(&json!(text)).is_empty() && parse_mysql_explain(&json!(text)).is_empty());
    // No cell at all: raw is Null and the Raw tab is empty.
    let empty = result_of(&json!({"columns": ["QUERY PLAN"], "rows": [], "affected_rows": 0, "execution_time_ms": 1}));
    let plan = parse_json_explain(ExplainDbType::Postgres, &empty);
    assert_eq!((plan.raw.clone(), plan.nodes.len(), plan.raw_content()), (Value::Null, 0, String::new()));
}

fn tree() -> Vec<ExplainPlanNode> {
    let node = |id: &str, children: Vec<ExplainPlanNode>| ExplainPlanNode {
        id: id.into(),
        title: id.into(),
        node_type: id.into(),
        details: vec![],
        children,
        ..Default::default()
    };
    vec![
        node("a", vec![node("a.0", vec![node("a.0.0", vec![])]), node("a.1", vec![])]),
        node("b", vec![node("b.0", vec![])]),
    ]
}

#[test]
fn flatten_is_preorder() {
    let nodes = tree();
    let ids: Vec<&str> = flatten_explain_plan_nodes(&nodes).iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["a", "a.0", "a.0.0", "a.1", "b", "b.0"]);
    assert!(flatten_explain_plan_nodes(&[]).is_empty());
    // The fixture: every parsed plan flattens to the ids Vue recorded.
    let fixture = fixture();
    let mut checked = 0;
    for case in fixture["flatten"].as_array().unwrap() {
        let name = s(&case["name"]);
        let Some(record) = fixture["parse"].as_array().unwrap().iter().find(|r| s(&r["name"]) == name) else {
            continue;
        };
        if !matches!(s(&record["databaseType"]), "postgres" | "mysql") {
            continue;
        }
        let plan = parse_json_explain(db(s(&record["databaseType"])), &result_of(&record["result"]));
        let ids: Vec<&str> = flatten_explain_plan_nodes(&plan.nodes).iter().map(|n| n.id.as_str()).collect();
        let want: Vec<&str> = case["flat"].as_array().unwrap().iter().map(s).collect();
        assert_eq!(ids, want, "{name}");
        checked += 1;
    }
    assert!(checked >= 30, "only {checked} flatten records replayed");
}

#[test]
fn flat_rows_depths() {
    let nodes = tree();
    let rows: Vec<(&str, usize)> = flat_rows(&nodes).iter().map(|(n, d)| (n.id.as_str(), *d)).collect();
    assert_eq!(rows, [("a", 0), ("a.0", 1), ("a.0.0", 2), ("a.1", 1), ("b", 0), ("b.0", 1)]);
    let fixture = fixture();
    for case in fixture["flatten"].as_array().unwrap() {
        let name = s(&case["name"]);
        let Some(record) = fixture["parse"].as_array().unwrap().iter().find(|r| s(&r["name"]) == name) else {
            continue;
        };
        if !matches!(s(&record["databaseType"]), "postgres" | "mysql") {
            continue;
        }
        let plan = parse_json_explain(db(s(&record["databaseType"])), &result_of(&record["result"]));
        let got: Vec<(String, usize)> = flat_rows(&plan.nodes).iter().map(|(n, d)| (n.id.clone(), *d)).collect();
        let want: Vec<(String, usize)> = case["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (s(&r["id"]).to_string(), r["depth"].as_u64().unwrap() as usize))
            .collect();
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn detail_entries_split_first_colon() {
    let entry = |label: Option<&str>, value: &str| DetailEntry { label: label.map(String::from), value: value.into() };
    let details: Vec<String> =
        ["Filter: a: b", " Join :Inner ", "no colon ", ": only value", "Label:", "  ", ":", "", "Actual Rows: 5"]
            .iter()
            .map(|d| d.to_string())
            .collect();
    assert_eq!(
        detail_entries(&details),
        [
            entry(Some("Filter"), "a: b"),
            entry(Some("Join"), "Inner"),
            entry(None, "no colon"),
            entry(None, "only value"),
            entry(Some("Label"), ""),
            entry(Some("Actual Rows"), "5"),
        ]
    );
}

#[test]
fn to_fixed_rounds_like_js() {
    assert_eq!(to_fixed(1.005, 2), "1.00");
    assert_eq!(to_fixed(0.125, 2), "0.13");
    assert_eq!(to_fixed(2.5, 0), "3");
    assert_eq!(to_fixed(0.0, 1), "0.0");
    assert_eq!(to_fixed(1450.0 / 1e3, 1), "1.4");
    assert_eq!(to_fixed(1.45, 1), "1.4");
    assert_eq!(to_fixed(999.95, 1), "1000.0");
    assert_eq!(to_fixed(9.995, 2), "9.99");
    assert_eq!(to_fixed(0.9999, 1), "1.0");
    assert_eq!(to_fixed(99.96, 1), "100.0");
    assert_eq!(to_fixed(1e21, 2), "1e+21");
    assert_eq!(to_fixed(0.05 * 100.0, 1), "5.0");
}

#[test]
fn raw_json_matches_js_stringify() {
    let fixture = fixture();
    let mut checked = 0;
    for case in fixture["parse"].as_array().unwrap() {
        let name = s(&case["name"]);
        if !matches!(s(&case["databaseType"]), "postgres" | "mysql")
            || case["rawContent"].as_str().is_none_or(str::is_empty)
        {
            continue;
        }
        let plan = parse_json_explain(db(s(&case["databaseType"])), &result_of(&case["result"]));
        if plan.raw.is_string() {
            assert_eq!(plan.raw_content(), s(&case["rawContent"]), "{name}");
            continue;
        }
        // Numbers print as JS does (`24000.0` is `24000`), strings are escaped as JSON.stringify does.
        assert_eq!(json_stringify_pretty(&plan.raw), s(&case["rawContent"]), "{name}");
        checked += 1;
    }
    assert!(checked >= 35, "only {checked} JSON records checked");
    assert_eq!(json_stringify_pretty(&json!({})), "{}");
    assert_eq!(
        json_stringify_pretty(&json!({"a": [], "b": [1, {"c": null}]})),
        "{\n  \"a\": [],\n  \"b\": [\n    1,\n    {\n      \"c\": null\n    }\n  ]\n}"
    );
}
