//! Replays `tests/fixtures/diagram-parity.json` (recorded by `scripts/gpui/diagram-parity.mjs` from
//! `lib/diagram/erDiagram.ts`) against `dbx_gpui::diagram::model` (plan P4.5 Task 1), plus the
//! relationship rules stated directly. Written, not run (runs at Build 4).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use dbx_core::types::ForeignKeyInfo;
use dbx_gpui::diagram::model::{
    build_diagram_join_sql, build_diagram_relationships, deduplicate_relationships, diagram_table_id,
    filter_diagram_tables, foreign_key_source_cardinality, layout_diagram_tables, locale_compare,
    merge_relationships_with_inferred, Cardinality, CustomRelationship, DiagramRelationship, DiagramTable, GridOptions,
    InferredInput, JoinSqlOptions, RelationshipKind,
};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/diagram-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn array(value: &Value) -> &Vec<Value> {
    value.as_array().expect("array")
}

fn s(value: &Value) -> &str {
    value.as_str().expect("string")
}

/// A fixture table (`foreignKeys` is Vue's camelCase; `schema` and `indexes` may be absent).
fn table_of(value: &Value) -> DiagramTable {
    DiagramTable {
        name: s(&value["name"]).to_string(),
        schema: value.get("schema").and_then(Value::as_str).map(str::to_string),
        columns: serde_json::from_value(value["columns"].clone()).expect("columns"),
        foreign_keys: serde_json::from_value(value["foreignKeys"].clone()).expect("foreign keys"),
        indexes: value.get("indexes").map_or_else(Vec::new, |v| serde_json::from_value(v.clone()).expect("indexes")),
    }
}

fn tables_of(value: &Value) -> Vec<DiagramTable> {
    array(value).iter().map(table_of).collect()
}

fn customs_of(value: &Value) -> Vec<CustomRelationship> {
    serde_json::from_value(value.clone()).expect("custom relationships")
}

fn rels_of(value: &Value) -> Vec<DiagramRelationship> {
    serde_json::from_value(value.clone()).expect("relationships")
}

fn to_json<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("serializes")
}

#[test]
fn relationships_replay_fixture() {
    let fixture = fixture();
    let rel = &fixture["relationships"];

    let build = array(&rel["build"]);
    assert!(build.len() >= 15, "{} build cases", build.len());
    for case in build {
        let name = s(&case["name"]);
        let got = build_diagram_relationships(
            &tables_of(&case["tables"]),
            &customs_of(&case["custom"]),
            case["multiSchema"].as_bool().unwrap(),
        );
        assert_eq!(to_json(&got), case["result"], "{name}");
    }

    for case in array(&rel["dedupe"]) {
        let got = deduplicate_relationships(rels_of(&case["input"]));
        assert_eq!(to_json(&got), case["result"], "{}", s(&case["name"]));
    }

    // Ids, kinds, cardinalities and order of the first case, spot-checked against the spec text.
    let basic = &build[0];
    let ids: Vec<&str> = array(&basic["result"]).iter().map(|r| s(&r["id"])).collect();
    assert_eq!(ids[0], "orders:fk_orders_user:user_id:users:id");
    assert!(ids.iter().any(|id| *id == "order_items:foreign_key:product_id:products:id"), "{ids:?}");
}

#[test]
fn fk_cardinality_unique_subset() {
    let fixture = fixture();
    let cases = array(&fixture["relationships"]["cardinality"]);
    assert!(cases.len() >= 20, "{} cardinality cases", cases.len());
    let mut seen = BTreeMap::new();
    for case in cases {
        let name = s(&case["name"]);
        let table = table_of(&case["table"]);
        let fk: ForeignKeyInfo = serde_json::from_value(case["fk"].clone()).expect("fk");
        let got = foreign_key_source_cardinality(&table, &fk);
        let want = if s(&case["result"]) == "1" { Cardinality::One } else { Cardinality::Many };
        assert_eq!(got, want, "{name}");
        seen.insert(name.to_string(), got);
    }
    // A unique index inside the FK columns is One; a filtered one is Many; the PK must lie inside the FK columns.
    assert_eq!(seen["cardinality: .badges.fk_badge_user.user_id"], Cardinality::One);
    assert_eq!(seen["cardinality: .filtered.fk_filtered_user.user_id"], Cardinality::Many);
    assert_eq!(seen["cardinality: .blank_filter.fk_blank_user.user_id"], Cardinality::One);
    assert_eq!(seen["cardinality: .wider_index.fk_wider_user.user_id"], Cardinality::Many);
    assert_eq!(seen["cardinality: .join_table.fk_jt_a.a_id"], Cardinality::Many);
    assert_eq!(seen["cardinality: .composite_pk.fk_composite.a_id"], Cardinality::One);
}

fn plain_table(name: &str, schema: Option<&str>, columns: &[&str], fks: Vec<Value>) -> DiagramTable {
    table_of(&json!({
        "name": name,
        "schema": schema,
        "columns": columns.iter().map(|c| json!({"name": c, "data_type": "integer", "is_nullable": true, "column_default": null,
            "is_primary_key": false, "extra": null, "comment": null, "numeric_precision": null, "numeric_scale": null,
            "character_maximum_length": null})).collect::<Vec<_>>(),
        "foreignKeys": fks,
    }))
}

fn fk_json(name: &str, column: &str, ref_table: &str, ref_schema: Option<&str>) -> Value {
    let mut value = json!({"name": name, "column": column, "ref_table": ref_table, "ref_column": "id"});
    if let Some(schema) = ref_schema {
        value["ref_schema"] = json!(schema);
    }
    value
}

#[test]
fn multi_schema_ref_schema_is_strict() {
    // `ref_schema` "b" never matches the schema "a" table of the same name.
    let only_a = vec![
        plain_table("users", Some("a"), &["id"], vec![]),
        plain_table("orders", Some("a"), &["id", "u"], vec![fk_json("fk", "u", "users", Some("b"))]),
    ];
    assert!(build_diagram_relationships(&only_a, &[], true).is_empty());

    let with_b = vec![
        plain_table("users", Some("a"), &["id"], vec![]),
        plain_table("users", Some("b"), &["id"], vec![]),
        plain_table("orders", Some("a"), &["id", "u"], vec![fk_json("fk", "u", "users", Some("b"))]),
        plain_table("logs", Some("a"), &["id", "u"], vec![fk_json("fk_logs", "u", "users", None)]),
    ];
    let rels = build_diagram_relationships(&with_b, &[], true);
    let targets: Vec<(&str, &str)> = rels.iter().map(|r| (r.source_table.as_str(), r.target_table.as_str())).collect();
    // The named schema wins; no `ref_schema` stays in the source's own schema.
    assert_eq!(targets, [("a.orders", "b.users"), ("a.logs", "a.users")]);

    // No schema on the source and no `ref_schema` in multi-schema mode: nothing is guessed.
    let bare = vec![
        plain_table("users", Some("a"), &["id"], vec![]),
        plain_table("posts", None, &["id", "u"], vec![fk_json("fk_posts", "u", "users", None)]),
    ];
    assert!(build_diagram_relationships(&bare, &[], true).is_empty());
    assert_eq!(build_diagram_relationships(&bare, &[], false).len(), 1);
}

#[test]
fn custom_relationship_needs_both_columns() {
    let tables =
        vec![plain_table("users", None, &["id"], vec![]), plain_table("posts", None, &["id", "author"], vec![])];
    let custom = |source_column: &str, target_column: &str, target_table: &str| CustomRelationship {
        id: format!("c:{source_column}:{target_column}:{target_table}"),
        name: "c".to_string(),
        source_table: "posts".to_string(),
        source_column: source_column.to_string(),
        target_table: target_table.to_string(),
        target_column: target_column.to_string(),
        source_cardinality: Cardinality::Many,
        target_cardinality: Cardinality::One,
    };
    assert_eq!(build_diagram_relationships(&tables, &[custom("author", "id", "users")], false).len(), 1);
    assert!(build_diagram_relationships(&tables, &[custom("missing", "id", "users")], false).is_empty());
    assert!(build_diagram_relationships(&tables, &[custom("author", "missing", "users")], false).is_empty());
    assert!(build_diagram_relationships(&tables, &[custom("author", "id", "nobody")], false).is_empty());
    let built = build_diagram_relationships(&tables, &[custom("author", "id", "users")], false);
    assert_eq!(built[0].kind, RelationshipKind::Custom);
}

#[test]
fn merge_with_inferred_dedupes_by_id() {
    let fixture = fixture();
    for case in array(&fixture["relationships"]["merge"]) {
        let inferred: Vec<InferredInput> = array(&case["inferred"])
            .iter()
            .map(|i| InferredInput {
                id: s(&i["id"]).to_string(),
                source_table: s(&i["sourceTable"]).to_string(),
                source_column: s(&i["sourceColumn"]).to_string(),
                target_table: s(&i["targetTable"]).to_string(),
                target_column: s(&i["targetColumn"]).to_string(),
            })
            .collect();
        let got = merge_relationships_with_inferred(rels_of(&case["existing"]), &inferred);
        assert_eq!(to_json(&got), case["result"], "{}", s(&case["name"]));
    }
}

#[test]
fn filter_replays_fixture() {
    let fixture = fixture();
    let tables = tables_of(&fixture["filter"]["tables"]);
    let cases = array(&fixture["filter"]["cases"]);
    assert!(cases.len() >= 20);
    for case in cases {
        let query = s(&case["query"]);
        let got: Vec<Value> = filter_diagram_tables(&tables, query).iter().map(|t| json!([t.schema, t.name])).collect();
        assert_eq!(Value::Array(got), case["result"], "query {query:?}");
    }
}

fn opt_f64(value: &Value) -> Option<f64> {
    value.as_f64()
}

#[test]
fn grid_replays_fixture() {
    let fixture = fixture();
    let cases = array(&fixture["grid"]);
    assert!(cases.len() >= 12);
    for case in cases {
        let name = s(&case["name"]);
        let tables: Vec<(String, Option<String>, usize)> = array(&case["tables"])
            .iter()
            .map(|t| {
                (
                    s(&t["name"]).to_string(),
                    t.get("schema").and_then(Value::as_str).map(str::to_string),
                    t["columnCount"].as_u64().unwrap() as usize,
                )
            })
            .collect();
        let o = &case["options"];
        let options = GridOptions {
            columns_per_row: o.get("columnsPerRow").and_then(Value::as_u64).map(|n| n as usize),
            card_width: opt_f64(&o["cardWidth"]),
            gap_x: opt_f64(&o["gapX"]),
            gap_y: opt_f64(&o["gapY"]),
            margin: opt_f64(&o["margin"]),
            row_height: opt_f64(&o["rowHeight"]),
        };
        let got = layout_diagram_tables(&tables, &options, case["multiSchema"].as_bool().unwrap());
        let want: BTreeMap<String, (f64, f64)> = case["result"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), (v["x"].as_f64().unwrap(), v["y"].as_f64().unwrap())))
            .collect();
        let got: BTreeMap<String, (f64, f64)> = got.into_iter().map(|(k, p)| (k, (p.x, p.y))).collect();
        assert_eq!(got, want, "{name}");
    }

    // Defaults: ceil(sqrt(n)) columns, 260 wide cards, 56 gap, margin 40. Thirty-six tables make six columns.
    let tables: Vec<(String, Option<String>, usize)> = (0..36).map(|i| (format!("t{i}"), None, 1)).collect();
    let positions = layout_diagram_tables(&tables, &GridOptions::default(), false);
    assert_eq!(positions["t5"].x, 40.0 + 5.0 * (260.0 + 56.0));
    assert_eq!(positions["t6"].x, 40.0);
    assert_eq!(positions["t5"].y, 40.0);
}

#[test]
fn join_sql_replays_fixture() {
    let fixture = fixture();
    let cases = array(&fixture["joinSql"]);
    assert!(cases.len() >= 15);
    for case in cases {
        let name = s(&case["name"]);
        let o = &case["options"];
        let options = JoinSqlOptions {
            left_join: o.get("joinType").and_then(Value::as_str) != Some("INNER JOIN"),
            root_table: o.get("rootTable").and_then(Value::as_str).map(str::to_string),
        };
        let got = build_diagram_join_sql(&rels_of(&case["rels"]), &options);
        assert_eq!(got, s(&case["result"]), "{name}");
    }
    assert_eq!(diagram_table_id("t", Some("s"), true), "s.t");
    assert_eq!(diagram_table_id("t", Some(""), true), "t");
    assert_eq!(diagram_table_id("t", Some("s"), false), "t");
}

#[test]
fn locale_compare_matches_node() {
    let fixture = fixture();
    let lc = &fixture["localeCompare"];
    let corpus: Vec<&str> = array(&lc["corpus"]).iter().map(s).collect();
    let pairs = array(&lc["compare"]);
    assert_eq!(pairs.len(), corpus.len() * corpus.len());
    for pair in pairs {
        let (i, j, sign) =
            (pair[0].as_u64().unwrap() as usize, pair[1].as_u64().unwrap() as usize, pair[2].as_i64().unwrap());
        let want = match sign {
            -1 => Ordering::Less,
            0 => Ordering::Equal,
            _ => Ordering::Greater,
        };
        assert_eq!(locale_compare(corpus[i], corpus[j]), want, "{:?} vs {:?}", corpus[i], corpus[j]);
    }
    // Every printable ASCII character sorts into Node's order.
    let mut chars: Vec<char> = (0x09u8..0x7f).filter(|c| *c <= 0x0d || *c >= 0x20).map(char::from).collect();
    chars.reverse();
    chars.sort_by(|a, b| locale_compare(&a.to_string(), &b.to_string()));
    assert_eq!(chars.into_iter().collect::<String>(), s(&lc["asciiSorted"]));
}
