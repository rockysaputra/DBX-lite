//! P4.5 Task 8: field lineage logic against `fixtures/lineage-parity.json`, which
//! `scripts/gpui/lineage-parity.mjs` records from the real `fieldLineage.ts` and the script of
//! `FieldLineageDialog.vue`.
//!
//! Vue: `lib/diagram/fieldLineage.ts:50-200`, `lib/diagram/__tests__/fieldLineage.spec.ts`,
//! `FieldLineageDialog.vue:68-90` (filter), `:195-249` (prioritize, rank, labels, descriptions).

use dbx_core::types::{ForeignKeyInfo, TableInfo};
use dbx_gpui::diagram::lineage_loader::prioritize_target_table;
use dbx_gpui::diagram::lineage_logic::{
    analyze_field_lineage, description_key, filter_items, identifier_in_sql, item_rank, primary_label, snippet_around,
    summarize_lineage_counts, Confidence, Direction, LineageHistory, LineageItem, LineageKind, LineageTable,
    LineageTarget, LineageView,
};
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/lineage-parity.json")).expect("lineage-parity.json")
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_else(|| panic!("missing string {key}")).to_string()
}

fn opt(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn kind(name: &str) -> LineageKind {
    match name {
        "foreignKey" => LineageKind::ForeignKey,
        "viewReference" => LineageKind::ViewReference,
        "historyReference" => LineageKind::HistoryReference,
        "sameName" => LineageKind::SameName,
        other => panic!("kind {other}"),
    }
}

fn confidence(name: &str) -> Confidence {
    match name {
        "certain" => Confidence::Certain,
        "likely" => Confidence::Likely,
        "possible" => Confidence::Possible,
        other => panic!("confidence {other}"),
    }
}

fn direction(name: &str) -> Direction {
    match name {
        "incoming" => Direction::Incoming,
        "outgoing" => Direction::Outgoing,
        "reference" => Direction::Reference,
        other => panic!("direction {other}"),
    }
}

fn item(value: &Value) -> LineageItem {
    LineageItem {
        id: text(value, "id"),
        kind: kind(&text(value, "kind")),
        confidence: confidence(&text(value, "confidence")),
        direction: direction(&text(value, "direction")),
        title: text(value, "title"),
        description: opt(value, "description").unwrap_or_default(),
        schema: opt(value, "schema"),
        table: opt(value, "table"),
        column: opt(value, "column"),
        sql_snippet: opt(value, "sqlSnippet"),
    }
}

fn target(value: &Value) -> LineageTarget {
    LineageTarget { schema: opt(value, "schema"), table: text(value, "table"), column: text(value, "column") }
}

fn table(value: &Value) -> LineageTable {
    LineageTable {
        schema: opt(value, "schema"),
        name: text(value, "name"),
        columns: value["columns"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect(),
        foreign_keys: value
            .get("foreignKeys")
            .and_then(Value::as_array)
            .map(|fks| {
                fks.iter()
                    .map(|fk| ForeignKeyInfo {
                        name: text(fk, "name"),
                        column: text(fk, "column"),
                        ref_schema: None,
                        ref_table: text(fk, "ref_table"),
                        ref_column: text(fk, "ref_column"),
                        on_update: None,
                        on_delete: None,
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn describe(item: &LineageItem) -> String {
    format!("{item:?}")
}

#[test]
fn analyze_replays_fixture() {
    let fixture = fixture();
    let cases = fixture["analyze"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for case in cases {
        let name = text(case, "name");
        let input = &case["input"];
        let tables: Vec<_> = input["tables"].as_array().unwrap().iter().map(table).collect();
        let views: Vec<_> = input["views"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| LineageView { schema: opt(v, "schema"), name: text(v, "name"), ddl: text(v, "ddl") })
            .collect();
        let histories: Vec<_> = input["histories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| LineageHistory { id: text(h, "id"), sql: text(h, "sql"), executed_at: opt(h, "executed_at") })
            .collect();
        let result = analyze_field_lineage(&target(&input["target"]), &tables, &views, &histories);
        let expected: Vec<LineageItem> = case["result"]["items"].as_array().unwrap().iter().map(item).collect();
        assert_eq!(result.items.len(), expected.len(), "{name}: item count");
        for (index, (got, want)) in result.items.iter().zip(&expected).enumerate() {
            assert_eq!(got, want, "{name}: item {index}\n got {}\nwant {}", describe(got), describe(want));
        }
        assert_eq!(result.target, target(&case["result"]["target"]), "{name}: target");
    }
    for case in fixture["counts"].as_array().unwrap() {
        let source = fixture["analyze"].as_array().unwrap().iter().find(|c| c["name"] == case["name"]).unwrap();
        let items: Vec<LineageItem> = source["result"]["items"].as_array().unwrap().iter().map(item).collect();
        let counts = summarize_lineage_counts(&items);
        let want = &case["result"];
        assert_eq!(
            (counts.certain as u64, counts.likely as u64, counts.possible as u64),
            (want["certain"].as_u64().unwrap(), want["likely"].as_u64().unwrap(), want["possible"].as_u64().unwrap()),
            "{}",
            case["name"]
        );
    }
}

/// `fieldLineage.spec.ts`: embedded identifiers never match, the three quote styles match; plus the
/// generator's matrix (case folding, non-ASCII, punctuation in the identifier).
#[test]
fn identifier_matches_spec_cases() {
    let fixture = fixture();
    let spec = fixture["identifier"]["spec"].as_array().unwrap();
    assert!(spec.len() >= 10);
    for case in spec {
        let args = case["args"].as_array().unwrap();
        let (sql, id) = (args[0].as_str().unwrap(), args[1].as_str().unwrap());
        assert_eq!(identifier_in_sql(sql, id), case["result"].as_bool().unwrap(), "{} / {sql:?} {id:?}", case["test"]);
    }
    for case in fixture["identifier"]["matrix"].as_array().unwrap() {
        let (sql, id) = (text(case, "sql"), text(case, "identifier"));
        assert_eq!(identifier_in_sql(&sql, &id), case["result"].as_bool().unwrap(), "{sql:?} {id:?}");
    }
}

/// The window is counted in UTF-16 units (`"😀"` is two), and a cut surrogate pair converts lossy.
#[test]
fn snippet_uses_utf16_units() {
    let fixture = fixture();
    let cases = fixture["snippet"].as_array().unwrap();
    assert!(cases.iter().any(|case| text(case, "sql").contains('😀')));
    for case in cases {
        let (sql, needle) = (text(case, "sql"), text(case, "needle"));
        assert_eq!(snippet_around(&sql, &needle), text(case, "result"), "{sql:?} {needle:?}");
    }
    // 41 emoji are 82 units before the needle: the window starts at unit 2, a whole pair.
    let sql = format!("{}customer_id", "😀".repeat(41));
    assert_eq!(snippet_around(&sql, "customer_id"), format!("...{}customer_id", "😀".repeat(40)));
    // One extra unit after the emoji: the window starts in the middle of a pair.
    let sql = format!("{}xcustomer_id", "😀".repeat(41));
    let out = snippet_around(&sql, "customer_id");
    assert!(out.starts_with("...") && out.contains('\u{FFFD}'), "{out:?}");
}

#[test]
fn history_limit_20_and_same_name_limit_40() {
    let fixture = fixture();
    let cases = fixture["analyze"].as_array().unwrap();
    let count = |name: &str, kind_name: &str| {
        let case = cases.iter().find(|c| c["name"] == name).unwrap();
        case["result"]["items"].as_array().unwrap().iter().filter(|i| i["kind"] == kind_name).count()
    };
    assert_eq!(count("more than 20 matching histories", "historyReference"), 20);
    assert_eq!(count("more than 40 same-name columns", "sameName"), 40);

    // The same through the Rust code, with 30 matching histories and 50 same-name columns.
    let target = LineageTarget { schema: Some("public".into()), table: "orders".into(), column: "id".into() };
    let histories: Vec<_> = (0..30)
        .map(|i| LineageHistory { id: format!("h{i}"), sql: "SELECT id FROM t".into(), executed_at: None })
        .collect();
    let tables: Vec<_> = (0..50)
        .map(|i| LineageTable {
            schema: Some("public".into()),
            name: format!("t{i}"),
            columns: vec!["id".into()],
            foreign_keys: Vec::new(),
        })
        .collect();
    let result = analyze_field_lineage(&target, &tables, &[], &histories);
    let of = |k: LineageKind| result.items.iter().filter(|i| i.kind == k).count();
    assert_eq!((of(LineageKind::HistoryReference), of(LineageKind::SameName)), (20, 40));
    assert_eq!(result.items[0].id, "history:h0");
}

#[test]
fn filter_sort_and_search_cases() {
    let fixture = fixture();
    let items: Vec<LineageItem> = fixture["filter"]["items"].as_array().unwrap().iter().map(item).collect();
    let kind_label = |k: LineageKind| format!("kind:{}", format!("{k:?}").to_lowercase());
    let description = |i: &LineageItem| format!("desc:{}", i.id);
    for case in fixture["filter"]["cases"].as_array().unwrap() {
        let filter = match case["filter"].as_str().unwrap() {
            "all" => None,
            other => Some(confidence(other)),
        };
        let query = text(case, "query");
        let got: Vec<String> =
            filter_items(&items, filter, &query, &kind_label, &description).into_iter().map(|i| i.id).collect();
        let want: Vec<String> =
            case["ids"].as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_string()).collect();
        assert_eq!(got, want, "filter {:?} query {query:?}", case["filter"]);
    }

    // Rank: a certain foreign key is first, a possible same-name column last, ties keep their order.
    for case in fixture["rank"].as_array().unwrap() {
        let probe = LineageItem {
            id: String::new(),
            kind: kind(&text(case, "kind")),
            confidence: confidence(&text(case, "confidence")),
            direction: Direction::Reference,
            title: String::new(),
            description: String::new(),
            schema: None,
            table: None,
            column: None,
            sql_snippet: None,
        };
        assert_eq!(u64::from(item_rank(&probe)), case["result"].as_u64().unwrap(), "{case}");
    }
    let sorted = filter_items(&items, None, "", &kind_label, &description);
    let ranks: Vec<u32> = sorted.iter().map(item_rank).collect();
    assert!(ranks.windows(2).all(|pair| pair[0] <= pair[1]), "{ranks:?}");
    assert_eq!(sorted.first().map(|i| i.confidence), Some(Confidence::Certain));
    assert_eq!(sorted.last().map(|i| i.kind), Some(LineageKind::SameName));
}

/// `itemPrimaryLabel`, `itemDescription`, `itemKindLabel` and `prioritizeTargetTable`, compiled from
/// the SFC; the recorded `t` answers `<key>` or `<key>|<target>`.
#[test]
fn item_texts_and_table_priority_replay_fixture() {
    let fixture = fixture();
    for case in fixture["itemText"].as_array().unwrap() {
        let probe = item(&case["item"]);
        let column = text(case, "prefillColumn");
        assert_eq!(primary_label(&probe, &column, "lineage.queryHistory"), text(case, "primaryLabel"), "{case}");
        let (key, target) = description_key(&probe);
        let described = match target {
            Some(target) => format!("{key}|{target}"),
            None => key.to_string(),
        };
        assert_eq!(described, text(case, "description"), "{case}");
        assert_eq!(probe.kind.label_key(), text(case, "kindLabel"), "{case}");
    }
    for case in fixture["prioritize"].as_array().unwrap() {
        let tables: Vec<TableInfo> = case["names"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| TableInfo {
                name: name.as_str().unwrap().to_string(),
                table_type: "TABLE".into(),
                comment: None,
                parent_schema: None,
                parent_name: None,
            })
            .collect();
        let got: Vec<String> =
            prioritize_target_table(tables, &text(case, "target")).into_iter().map(|t| t.name).collect();
        let want: Vec<String> =
            case["result"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect();
        assert_eq!(got, want, "{case}");
    }
}
