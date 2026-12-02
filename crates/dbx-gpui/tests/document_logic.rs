//! Replays `tests/fixtures/mongo-parity.json` (recorded by `scripts/gpui/mongo-parity.mjs` from the Vue
//! modules) against `dbx_gpui::document::{totals, values, provider, query_input, state_rules}` (plan P5.5
//! Task 4), plus the Vue spec cases stated directly.

use std::collections::BTreeMap;

use dbx_gpui::document::provider::{
    documents_label, query_preview, sort_input_for_column, FILTER_INPUT_LABEL, SORT_INPUT_LABEL,
};
use dbx_gpui::document::query_input::{
    current_document_filter_json, current_document_sort_json, format_document_query_input, parse_document_filter_input,
    rewrite_unsafe_integers,
};
use dbx_gpui::document::state_rules::{
    activation_load, refresh_load, ActivationLoad, HiddenPayloads, LoadSignature, MAX_DATA_ENTRIES,
    MAX_RESTORED_DOCUMENT_ROWS,
};
use dbx_gpui::document::totals::{
    can_go_next_document_page, clamp_document_page, exact_total_from_incomplete_page, resolve_document_query_totals,
    CountRequestKey, DocumentTotals, PageOptions,
};
use dbx_gpui::document::values::{
    apply_grid_changes_to_document, apply_grid_changes_to_document_baseline, build_copy_document_from_original,
    build_copy_insert_document, build_insert_document, build_update_document, display_value, document_id_for_grid,
    extended_json_value_type, format_shell_literal, grid_column_types, grid_display_text, grid_editor_text,
    grid_external_value, grid_input_value, grid_value, parse_input_value, serialize_document_id, GRID_NULL,
    GRID_PREFIX,
};
use dbx_gpui::grid::edit::coercion::js_number_string;
use dbx_gpui::grid::sort::SortDir;
use dbx_gpui::widgets::json_editor::source::parse_json_lossless;
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/mongo-parity.json");
const ESC: &str = "\u{0}dbx:mongo-document-grid:string:";

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn items<'a>(value: &'a Value, key: &str) -> &'a Vec<Value> {
    value[key].as_array().unwrap_or_else(|| panic!("fixture section {key}"))
}

/// Numbers spelled the way a JS double prints them, so `1.0` and `1` (or `1e+21` and `1E21`) compare equal;
/// integer literals are compared exactly.
fn canon(value: &Value) -> Value {
    match value {
        Value::Number(number) => {
            let token = number.to_string();
            if token.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
                if let Ok(int) = token.parse::<i128>() {
                    return serde_json::from_str(&int.to_string()).unwrap();
                }
                return Value::Number(number.clone());
            }
            match token.parse::<f64>() {
                Ok(float) if float.is_finite() => serde_json::from_str(&js_number_string(float)).unwrap(),
                _ => Value::Number(number.clone()),
            }
        }
        Value::Array(list) => Value::Array(list.iter().map(canon).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, member)| (key.clone(), canon(member))).collect()),
        other => other.clone(),
    }
}

fn same(left: &Value, right: &Value) -> bool {
    canon(left) == canon(right)
}

fn usize_of(value: &Value) -> usize {
    value.as_u64().expect("an unsigned integer") as usize
}

fn page_options(value: &Value) -> PageOptions {
    PageOptions {
        page: usize_of(&value["page"]),
        page_size: usize_of(&value["pageSize"]),
        row_count: usize_of(&value["rowCount"]),
    }
}

fn totals_json(totals: DocumentTotals) -> Value {
    let mut map = Map::new();
    map.insert("total".into(), json!(totals.total));
    map.insert("totalIsExact".into(), json!(totals.total_is_exact));
    if let Some(pagination) = totals.pagination_total {
        map.insert("paginationTotal".into(), json!(pagination));
    }
    Value::Object(map)
}

fn opt_u64(value: &Value) -> Option<u64> {
    value.as_u64()
}

fn opt_text(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

fn divergences(fixture: &Value, section: &str, key: &str) -> Vec<String> {
    fixture["knownDivergences"][section]
        .as_array()
        .map(|list| list.iter().map(|entry| entry[key].as_str().unwrap().to_string()).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// totals
// ---------------------------------------------------------------------------------------------

#[test]
fn totals_cases_replay_fixture() {
    let fixture = fixture();
    let totals = &fixture["totals"];
    let mut checked = 0;
    for case in items(totals, "harvest") {
        let args = case["args"].as_array().unwrap();
        let name = case["test"].as_str().unwrap();
        match case["fn"].as_str().unwrap() {
            "exactTotalFromIncompleteDocumentPage" => {
                let got = exact_total_from_incomplete_page(page_options(&args[0]));
                assert_eq!(got.map_or(Value::Null, |n| json!(n)), case["result"], "{name}");
            }
            "resolveDocumentQueryTotals" => {
                let page = args.get(2).filter(|value| !value.is_null()).map(page_options);
                let got = resolve_document_query_totals(args[0].as_u64().unwrap(), args[1].as_bool().unwrap(), page);
                assert_eq!(totals_json(got), case["result"], "{name}");
            }
            "canGoNextDocumentPage" => {
                let o = &args[0];
                let got = can_go_next_document_page(
                    usize_of(&o["page"]),
                    usize_of(&o["pageSize"]),
                    usize_of(&o["rowCount"]),
                    opt_u64(&o["paginationTotal"]),
                );
                assert_eq!(json!(got), case["result"], "{name}");
            }
            "isSameDocumentQueryTotalCountRequest" => {
                let key = |value: &Value| CountRequestKey {
                    connection_id: value["connectionId"].as_str().unwrap().into(),
                    database: value["database"].as_str().unwrap().into(),
                    collection: value["collection"].as_str().unwrap().into(),
                    filter: value["filter"].as_str().map(str::to_string),
                    generation: value["generation"].as_u64().unwrap(),
                };
                assert_eq!(json!(key(&args[0]) == key(&args[1])), case["result"], "{name}");
            }
            "clampDocumentPage" => {
                let got =
                    clamp_document_page(args[0].as_i64().unwrap(), usize_of(&args[1]), args.get(2).and_then(opt_u64));
                assert_eq!(json!(got), case["result"], "{name}");
            }
            other => panic!("unhandled harvested function {other}"),
        }
        checked += 1;
    }
    for case in items(totals, "resolve") {
        let page = Some(&case["page"]).filter(|value| !value.is_null()).map(page_options);
        let got = resolve_document_query_totals(
            case["total"].as_u64().unwrap(),
            case["totalIsExact"].as_bool().unwrap(),
            page,
        );
        assert_eq!(totals_json(got), case["result"], "{case}");
        checked += 1;
    }
    for case in items(totals, "next") {
        let o = &case["options"];
        let got = can_go_next_document_page(
            usize_of(&o["page"]),
            usize_of(&o["pageSize"]),
            usize_of(&o["rowCount"]),
            opt_u64(&o["paginationTotal"]),
        );
        assert_eq!(json!(got), case["result"], "{case}");
        checked += 1;
    }
    assert!(checked > 40, "only {checked} cases");
}

#[test]
fn clamp_cases_replay_fixture() {
    let fixture = fixture();
    let cases = items(&fixture["totals"], "clamp");
    assert!(cases.len() >= 20);
    for case in cases {
        let got = clamp_document_page(
            case["page"].as_i64().unwrap(),
            usize_of(&case["pageSize"]),
            opt_u64(&case["paginationTotal"]),
        );
        assert_eq!(json!(got), case["result"], "{case}");
    }
    // elasticsearchDocumentTotals.spec.ts: the conservative page cap.
    assert_eq!(clamp_document_page(30, 333, Some(10_000)), 30);
    assert_eq!(clamp_document_page(31, 333, Some(10_000)), 30);
}

#[test]
fn short_page_makes_the_total_exact() {
    assert_eq!(exact_total_from_incomplete_page(PageOptions { page: 0, page_size: 500, row_count: 1 }), Some(1));
    let totals = resolve_document_query_totals(1, false, Some(PageOptions { page: 0, page_size: 500, row_count: 1 }));
    assert_eq!(totals, DocumentTotals { total: 1, total_is_exact: true, pagination_total: Some(1) });
    let totals = resolve_document_query_totals(50, false, Some(PageOptions { page: 1, page_size: 500, row_count: 12 }));
    assert_eq!(totals, DocumentTotals { total: 512, total_is_exact: true, pagination_total: Some(512) });
}

#[test]
fn empty_page_after_the_first_does_not_infer_a_total() {
    let page = PageOptions { page: 1, page_size: 500, row_count: 0 };
    assert_eq!(exact_total_from_incomplete_page(page), None);
    let totals = resolve_document_query_totals(658_320, false, Some(page));
    assert_eq!(totals, DocumentTotals { total: 658_320, total_is_exact: false, pagination_total: None });
}

#[test]
fn inexact_total_has_no_pagination_bound() {
    let totals = resolve_document_query_totals(10_000_000, false, None);
    assert_eq!(totals.pagination_total, None);
    assert!(can_go_next_document_page(999_999, 10, 10, None));
    assert!(!can_go_next_document_page(1_000_000, 10, 3, None));
    let full_page =
        resolve_document_query_totals(658_320, false, Some(PageOptions { page: 0, page_size: 500, row_count: 500 }));
    assert_eq!(full_page, DocumentTotals { total: 658_320, total_is_exact: false, pagination_total: None });
    let exact = resolve_document_query_totals(42, true, None);
    assert_eq!(exact, DocumentTotals { total: 42, total_is_exact: true, pagination_total: Some(42) });
    assert!(can_go_next_document_page(3, 10, 10, Some(42)));
    assert!(!can_go_next_document_page(4, 10, 2, Some(42)));
}

#[test]
fn count_request_identity_includes_filter_and_generation() {
    let request = CountRequestKey {
        connection_id: "connection-a".into(),
        database: "database-a".into(),
        collection: "collection-a".into(),
        filter: Some(r#"{"active":true}"#.into()),
        generation: 3,
    };
    assert_eq!(request, request.clone());
    assert_ne!(request, CountRequestKey { connection_id: "connection-b".into(), ..request.clone() });
    assert_ne!(request, CountRequestKey { database: "database-b".into(), ..request.clone() });
    assert_ne!(request, CountRequestKey { collection: "collection-b".into(), ..request.clone() });
    assert_ne!(request, CountRequestKey { filter: None, ..request.clone() });
    assert_ne!(request, CountRequestKey { generation: 4, ..request.clone() });
}

// ---------------------------------------------------------------------------------------------
// values
// ---------------------------------------------------------------------------------------------

fn changes_of(entries: &Value) -> BTreeMap<u16, Value> {
    entries.as_array().unwrap().iter().map(|pair| (pair[0].as_u64().unwrap() as u16, pair[1].clone())).collect()
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|item| item.as_str().unwrap().to_string()).collect()
}

fn present(value: &Value) -> Option<&Value> {
    Some(value).filter(|value| !value.is_null())
}

fn run_values(function: &str, args: &[Value]) -> Value {
    match function {
        "parseMongoDocumentInputValue" => parse_input_value(&args[0]),
        "mongoDocumentDisplayValue" => display_value(&args[0]),
        "mongoDocumentGridValue" => grid_value(&args[0]),
        "mongoDocumentGridEditorText" => opt_text(grid_editor_text(&args[0])),
        "mongoDocumentGridDisplayText" => opt_text(grid_display_text(&args[0])),
        "mongoDocumentGridExternalValue" => grid_external_value(&args[0]),
        "mongoDocumentGridInputValue" => Value::String(grid_input_value(args[0].as_str().unwrap())),
        "buildMongoUpdateDocument" => {
            Value::Object(build_update_document(&changes_of(&args[0]), &strings(&args[1]), present(&args[2])))
        }
        "applyMongoGridChangesToDocument" => {
            apply_grid_changes_to_document(&args[0], &changes_of(&args[1]), &strings(&args[2]))
        }
        "buildMongoInsertDocument" => {
            Value::Object(build_insert_document(args[0].as_array().unwrap(), &strings(&args[1])))
        }
        "buildMongoCopyInsertDocument" => {
            let exclude = args[2]["excludePrimaryKeys"].as_bool().unwrap_or(false);
            Value::Object(build_copy_insert_document(args[0].as_array().unwrap(), &strings(&args[1]), exclude))
        }
        "buildMongoCopyDocumentFromOriginal" => {
            let dirty: Vec<bool> = args[3].as_array().unwrap().iter().map(|flag| flag.as_bool().unwrap()).collect();
            let exclude = args[4]["excludePrimaryKeys"].as_bool().unwrap_or(false);
            build_copy_document_from_original(
                &args[0],
                args[1].as_array().unwrap(),
                &strings(&args[2]),
                &dirty,
                exclude,
            )
            .map_or(Value::Null, Value::Object)
        }
        "formatMongoShellLiteral" => Value::String(format_shell_literal(&args[0])),
        "serializeMongoDocumentId" => Value::String(serialize_document_id(&args[0])),
        "mongoDocumentIdForGrid" => document_id_for_grid(&args[0]),
        "mongoExtendedJsonValueType" => extended_json_value_type(&args[0]).map_or(Value::Null, |kind| json!(kind)),
        "mongoDocumentGridColumnTypes" => json!(grid_column_types(args[0].as_array().unwrap(), &strings(&args[1]))),
        other => panic!("unhandled values function {other}"),
    }
}

#[test]
fn values_cases_replay_fixture() {
    let fixture = fixture();
    let known = divergences(&fixture, "values", "name");
    let cases = items(&fixture, "values");
    assert!(cases.len() >= 80, "only {} cases", cases.len());
    let mut seen_divergences = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap();
        assert!(case.get("throws").is_none(), "{name} threw in Vue");
        let got = run_values(case["fn"].as_str().unwrap(), case["args"].as_array().unwrap());
        let equal = same(&got, &case["result"]);
        if known.iter().any(|entry| entry == name) {
            assert!(!equal, "{name} is listed as a divergence but matches");
            seen_divergences += 1;
        } else {
            assert!(equal, "{name}: Rust {got} vs Vue {}", case["result"]);
        }
    }
    assert_eq!(seen_divergences, known.len());
}

#[test]
fn big_integer_input_becomes_number_long() {
    assert_eq!(parse_input_value(&json!("9007199254740993")), json!({"$numberLong": "9007199254740993"}));
    assert_eq!(parse_input_value(&json!("-9007199254740993")), json!({"$numberLong": "-9007199254740993"}));
    assert_eq!(parse_input_value(&json!("9007199254740991")), json!(9007199254740991_i64));
    assert_eq!(parse_input_value(&json!("9223372036854775807")), json!({"$numberLong": "9223372036854775807"}));
    assert_eq!(
        parse_input_value(&json!("NumberLong(\"9007199254740993\")")),
        json!({"$numberLong": "9007199254740993"})
    );
}

#[test]
fn integer_beyond_int64_stays_a_string() {
    assert_eq!(parse_input_value(&json!("9223372036854775808")), json!("9223372036854775808"));
    assert_eq!(parse_input_value(&json!("-9223372036854775809")), json!("-9223372036854775809"));
    let long = "1".repeat(60);
    assert_eq!(parse_input_value(&json!(long)), json!(long));
}

#[test]
fn decimal_cell_goes_through_js_number_string() {
    let parsed = parse_input_value(&json!("1.10"));
    assert_eq!(parsed.as_f64(), Some(1.1));
    assert_eq!(serde_json::to_string(&parsed).unwrap(), "1.1");
    assert_eq!(
        serde_json::to_string(&parse_input_value(&json!("0.30000000000000004"))).unwrap(),
        "0.30000000000000004"
    );
    assert_eq!(serde_json::to_string(&parse_input_value(&json!("100.0"))).unwrap(), "100");
    assert_eq!(serde_json::to_string(&parse_input_value(&json!("1000000000000000000000.5"))).unwrap(), "1e+21");
}

#[test]
fn grid_null_roundtrip_through_paste_and_save() {
    // useDataGridEditor.spec.ts:1197-1207.
    for bson in [Value::Null, json!(GRID_NULL), json!(format!("{ESC}literal")), json!("NULL")] {
        let encoded = grid_value(&bson);
        let changes = BTreeMap::from([(0u16, encoded.clone())]);
        let doc = build_update_document(&changes, &["value".to_string()], Some(&json!({"value": "before"})));
        assert_eq!(Value::Object(doc), json!({"$set": {"value": bson}}), "{bson}");
    }
}

#[test]
#[allow(non_snake_case)]
fn literal_text_named_NULL_stays_a_string() {
    assert_eq!(grid_value(&json!("NULL")), json!("NULL"));
    assert_eq!(grid_display_text(&json!("NULL")).as_deref(), Some("\"NULL\""));
    assert_eq!(grid_display_text(&json!(GRID_NULL)).as_deref(), Some("NULL"));
    assert_eq!(grid_editor_text(&json!(GRID_NULL)).as_deref(), Some("NULL"));
    assert_eq!(grid_external_value(&json!("NULL")), json!("NULL"));
    assert_eq!(grid_external_value(&json!(GRID_NULL)), Value::Null);
    // Over a string field the typed text is kept; a bare edit of a number field reads NULL as null.
    let changes = BTreeMap::from([(0u16, json!("NULL"))]);
    let columns = ["value".to_string()];
    assert_eq!(
        Value::Object(build_update_document(&changes, &columns, Some(&json!({"value": "x"})))),
        json!({"$set": {"value": "NULL"}})
    );
    assert_eq!(
        Value::Object(build_update_document(&changes, &columns, Some(&json!({"value": 1})))),
        json!({"$set": {"value": null}})
    );
}

#[test]
fn grid_reserved_prefix_is_escaped_and_restored() {
    let reserved = json!(format!("{GRID_PREFIX}other"));
    let encoded = grid_value(&reserved);
    assert_eq!(encoded, json!(format!("{ESC}{GRID_PREFIX}other")));
    assert_eq!(grid_external_value(&encoded), reserved);
    assert_eq!(grid_input_value(&format!("{GRID_PREFIX}foo")), format!("{ESC}{GRID_PREFIX}foo"));
    assert_eq!(grid_input_value(GRID_NULL), GRID_NULL);
}

#[test]
fn update_document_skips_id_and_unsets_nulls() {
    let columns: Vec<String> = ["_id", "name", "age"].iter().map(|c| c.to_string()).collect();
    let changes = BTreeMap::from([(0u16, json!("x")), (1, json!("bob")), (2, Value::Null)]);
    let doc = build_update_document(&changes, &columns, Some(&json!({"name": "x", "age": 3})));
    assert_eq!(Value::Object(doc), json!({"$set": {"name": "bob"}, "$unset": {"age": ""}}));
    assert!(build_update_document(&BTreeMap::from([(0u16, json!("x"))]), &columns, None).is_empty());
}

#[test]
fn insert_document_skips_id_and_null_cells() {
    let columns: Vec<String> = ["_id", "name", "age", "note"].iter().map(|c| c.to_string()).collect();
    let row = [json!("a"), json!("bob"), Value::Null, json!(GRID_NULL)];
    assert_eq!(Value::Object(build_insert_document(&row, &columns)), json!({"name": "bob", "note": null}));
}

#[test]
fn copy_document_keeps_untouched_fields_from_the_original() {
    let columns: Vec<String> = ["_id", "name", "age"].iter().map(|c| c.to_string()).collect();
    let original = json!({"_id": {"$oid": "507f1f77bcf86cd799439011"}, "name": "x", "age": {"$numberLong": "5"}});
    let row = [json!("507f1f77bcf86cd799439011"), json!("bob"), json!("NumberLong(\"5\")")];
    let doc = build_copy_document_from_original(&original, &row, &columns, &[false, true, false], false).unwrap();
    assert_eq!(
        Value::Object(doc),
        json!({"_id": {"$oid": "507f1f77bcf86cd799439011"}, "name": "bob", "age": {"$numberLong": "5"}})
    );
    let doc = build_copy_document_from_original(&original, &row, &columns, &[false, false, false], true).unwrap();
    assert_eq!(Value::Object(doc), json!({"name": "x", "age": {"$numberLong": "5"}}));
    assert!(build_copy_document_from_original(&json!([1]), &row, &columns, &[], false).is_none());
}

#[test]
fn grid_changes_apply_to_the_baseline_by_id() {
    let columns: Vec<String> = ["_id", "name"].iter().map(|c| c.to_string()).collect();
    let baseline = [json!({"_id": 1, "name": "a"}), json!({"_id": 2, "name": "b"})];
    let current = [json!({"_id": 2, "name": "b"}), json!({"_id": 1, "name": "a"})];
    let dirty = BTreeMap::from([(0usize, BTreeMap::from([(1u16, json!("changed"))]))]);
    let applied = apply_grid_changes_to_document_baseline(&baseline, &current, &dirty, &columns);
    assert_eq!(applied, vec![json!({"_id": 1, "name": "a"}), json!({"_id": 2, "name": "changed"})]);
}

#[test]
fn shell_literals_for_date_oid_and_number_long() {
    assert_eq!(format_shell_literal(&json!({"$date": "2024-01-02T03:04:05Z"})), r#"ISODate("2024-01-02T03:04:05Z")"#);
    assert_eq!(
        format_shell_literal(&json!({"$oid": "507f1f77bcf86cd799439011"})),
        r#"ObjectId("507f1f77bcf86cd799439011")"#
    );
    assert_eq!(format_shell_literal(&json!({"$oid": "short"})), r#"EJSON.deserialize({"$oid":"short"})"#);
    assert_eq!(format_shell_literal(&json!({"$numberLong": "9007199254740993"})), r#"NumberLong("9007199254740993")"#);
    assert_eq!(format_shell_literal(&json!({"a": [1, "x", null]})), r#"{"a":[1,"x",null]}"#);
}

#[test]
fn string_id_uses_sentinel_prefix() {
    assert_eq!(serialize_document_id(&json!("abc")), r#"__dbx_mongo_string_id__"abc""#);
    assert_eq!(serialize_document_id(&json!("")), r#"__dbx_mongo_string_id__"""#);
    assert_eq!(serialize_document_id(&json!(5)), "5");
}

#[test]
fn numeric_wrapper_ids_serialize_as_compact_json() {
    assert_eq!(
        serialize_document_id(&json!({"$oid": "507f1f77bcf86cd799439011"})),
        r#"{"$oid":"507f1f77bcf86cd799439011"}"#
    );
    assert_eq!(serialize_document_id(&json!({"$numberLong": "5"})), r#"{"$numberLong":"5"}"#);
    assert_eq!(document_id_for_grid(&json!({"$numberLong": "5"})), json!("5"));
    assert_eq!(document_id_for_grid(&json!({"$oid": "abc"})), json!("abc"));
    assert_eq!(document_id_for_grid(&json!({"a": 1})), json!(r#"{"a":1}"#));
}

// ---------------------------------------------------------------------------------------------
// provider
// ---------------------------------------------------------------------------------------------

fn provider_t(key: &str, params: &[(&str, &str)]) -> String {
    format!("{key}:{}", params.iter().find(|(name, _)| *name == "count").map_or("", |(_, value)| *value))
}

#[test]
fn provider_cases_replay_fixture() {
    let fixture = fixture();
    let known = divergences(&fixture, "provider", "name");
    let mut seen = 0;
    for case in items(&fixture, "provider") {
        let name = case["name"].as_str().unwrap();
        let args = &case["args"];
        let got = match case["fn"].as_str().unwrap() {
            "documentsLabel" => Value::String(documents_label(
                args["total"].as_u64().unwrap(),
                args["totalIsExact"].as_bool().unwrap(),
                &provider_t,
            )),
            "queryPreview" => Value::String(query_preview(
                args["collection"].as_str().unwrap(),
                args["filterJson"].as_str(),
                args["sortJson"].as_str(),
                args["skip"].as_u64().unwrap(),
                usize_of(&args["limit"]),
            )),
            "sortInputForColumn" => {
                let direction = match args[1].as_str() {
                    Some("asc") => Some(SortDir::Asc),
                    Some("desc") => Some(SortDir::Desc),
                    _ => None,
                };
                Value::String(sort_input_for_column(args[0].as_str().unwrap(), direction))
            }
            "labels" => json!({"filter": FILTER_INPUT_LABEL, "sort": SORT_INPUT_LABEL}),
            other => panic!("unhandled provider function {other}"),
        };
        if known.iter().any(|entry| entry == name) {
            assert_ne!(got, case["result"], "{name} is listed as a divergence but matches");
            seen += 1;
        } else {
            assert_eq!(got, case["result"], "{name}");
        }
    }
    assert_eq!(seen, known.len());
}

#[test]
fn documents_label_prefixes_the_estimate() {
    assert_eq!(documents_label(5, true, &provider_t), "mongo.documents:5");
    assert_eq!(documents_label(5, false, &provider_t), "≈mongo.documents:5");
}

#[test]
fn sort_input_for_column_asc_desc_none() {
    assert_eq!(sort_input_for_column("name", Some(SortDir::Asc)), r#"{"name":1}"#);
    assert_eq!(sort_input_for_column("name", Some(SortDir::Desc)), r#"{"name":-1}"#);
    assert_eq!(sort_input_for_column("name", None), "");
    assert_eq!(sort_input_for_column("a\"b", Some(SortDir::Asc)), r#"{"a\"b":1}"#);
}

#[test]
fn query_preview_builds_the_find_chain() {
    assert_eq!(query_preview("users", None, None, 0, 100), r#"db.getCollection("users").find({}).skip(0).limit(100)"#);
    assert_eq!(
        query_preview("c", Some(r#"{"_id":{"$oid":"507f1f77bcf86cd799439011"}}"#), Some(r#"{"a":-1}"#), 20, 50),
        r#"db.getCollection("c").find({"_id":ObjectId("507f1f77bcf86cd799439011")}).sort({"a":-1}).skip(20).limit(50)"#
    );
}

// ---------------------------------------------------------------------------------------------
// queryInput
// ---------------------------------------------------------------------------------------------

#[test]
fn query_input_cases_replay_fixture() {
    let fixture = fixture();
    let known = divergences(&fixture, "queryInput", "input");
    let section = &fixture["queryInput"];
    let mut seen = 0;
    let mut unexpected = Vec::new();
    for case in items(section, "filter") {
        let input = case["input"].as_str().unwrap();
        let parsed = parse_document_filter_input(input);
        let vue_ok = case.get("error").is_none();
        let equal = match (&parsed, vue_ok) {
            (Ok(map), true) => {
                let expected = parse_json_lossless(case["value"].as_str().unwrap()).unwrap();
                let filter_json = current_document_filter_json(input).unwrap();
                let vue_filter = case["filterJson"].as_str();
                let filter_equal = match (&filter_json, vue_filter) {
                    (None, None) => true,
                    (Some(rust), Some(vue)) => {
                        same(&parse_json_lossless(rust).unwrap(), &parse_json_lossless(vue).unwrap())
                    }
                    _ => false,
                };
                let formatted = format_document_query_input(input).unwrap();
                let format_equal = same(
                    &parse_json_lossless(&formatted).unwrap(),
                    &parse_json_lossless(case["formatted"].as_str().unwrap()).unwrap(),
                ) && (map.is_empty() || formatted.contains("\n  \""));
                same(&Value::Object(map.clone()), &expected) && filter_equal && format_equal
            }
            (Err(_), false) => true,
            _ => false,
        };
        if known.iter().any(|entry| entry == input) {
            assert!(!equal, "{input:?} is listed as a divergence but matches");
            seen += 1;
        } else if !equal {
            unexpected.push(format!("{input:?}: Rust {parsed:?} vs Vue {case}"));
        }
    }
    assert!(unexpected.is_empty(), "undeclared divergences:\n{}", unexpected.join("\n"));
    assert_eq!(seen, known.iter().filter(|entry| !entry.starts_with("sort:")).count());

    for case in items(section, "sort") {
        let input = case["input"].as_str().unwrap();
        let got = current_document_sort_json(input);
        match (&got, case.get("error")) {
            (Err(_), Some(_)) => {}
            (Ok(rust), None) => {
                let vue = case["json"].as_str();
                match (rust, vue) {
                    (None, None) => {}
                    (Some(rust), Some(vue)) => {
                        assert!(
                            same(&parse_json_lossless(rust).unwrap(), &parse_json_lossless(vue).unwrap()),
                            "sort {input:?}"
                        )
                    }
                    _ => panic!("sort {input:?}: Rust {got:?} vs Vue {case}"),
                }
            }
            _ => {
                assert!(
                    divergences(&fixture, "queryInput", "input").contains(&format!("sort:{input}")),
                    "sort {input:?}: Rust {got:?} vs Vue {case}"
                );
            }
        }
    }
}

#[test]
fn big_integer_filter_becomes_number_long() {
    let filter =
        parse_document_filter_input(r#"{"n": 9007199254740993, "m": -9223372036854775808, "ok": 9007199254740991}"#)
            .unwrap();
    assert_eq!(
        Value::Object(filter),
        json!({"n": {"$numberLong": "9007199254740993"}, "m": {"$numberLong": "-9223372036854775808"}, "ok": 9007199254740991_i64})
    );
    let nested = parse_document_filter_input(r#"{"a":[{"b": 9223372036854775807}]}"#).unwrap();
    assert_eq!(Value::Object(nested), json!({"a": [{"b": {"$numberLong": "9223372036854775807"}}]}));
    // Strings, keys, decimals and exponents are untouched.
    let untouched =
        parse_document_filter_input(r#"{"9007199254740993":"9007199254740993","d":9007199254740993.5}"#).unwrap();
    assert_eq!(untouched.get("9007199254740993"), Some(&json!("9007199254740993")));
    assert!(untouched.get("d").unwrap().is_number());
}

#[test]
fn integer_above_u64_is_documented() {
    // json5 reads integers as i64, so the normaliser alone rejects this; the strict-JSON fallback keeps the
    // literal and the rewrite turns it into text (Vue: the same text).
    assert!(dbx_core::mongo_shell::normalize_json_argument(r#"{"a":18446744073709551616}"#).is_err());
    let filter = parse_document_filter_input(r#"{"a":18446744073709551616,"b":-9223372036854775809}"#).unwrap();
    assert_eq!(Value::Object(filter), json!({"a": "18446744073709551616", "b": "-9223372036854775809"}));
    // Shell syntax around such an integer has no fallback: a documented divergence (the owner pastes plain JSON).
    assert!(parse_document_filter_input("{a: 18446744073709551616}").is_err());
}

#[test]
fn rewrite_unsafe_integers_reads_the_literal() {
    let value = parse_json_lossless(r#"{"a":9007199254740993,"b":[1.5,1e30,-9007199254740992,"s"]}"#).unwrap();
    assert_eq!(
        rewrite_unsafe_integers(value),
        json!({"a": {"$numberLong": "9007199254740993"}, "b": [1.5, 1e30, {"$numberLong": "-9007199254740992"}, "s"]})
    );
}

#[test]
fn empty_input_is_an_empty_filter() {
    assert!(parse_document_filter_input("").unwrap().is_empty());
    assert!(parse_document_filter_input("  \n ").unwrap().is_empty());
    assert_eq!(current_document_filter_json("   ").unwrap(), None);
    assert_eq!(current_document_filter_json("{}").unwrap(), None);
    assert_eq!(current_document_filter_json("{a: 1}").unwrap().as_deref(), Some(r#"{"a":1}"#));
}

#[test]
fn non_object_json_is_an_empty_filter() {
    for input in ["[1,2]", "\"x\"", "42", "null", "true"] {
        assert!(parse_document_filter_input(input).unwrap().is_empty(), "{input}");
    }
    assert!(parse_document_filter_input("{").is_err());
    assert!(parse_document_filter_input("abc").is_err());
}

#[test]
fn sort_json_empty_is_none() {
    assert_eq!(current_document_sort_json("").unwrap(), None);
    assert_eq!(current_document_sort_json("{}").unwrap(), None);
    assert_eq!(current_document_sort_json("{a: -1}").unwrap().as_deref(), Some(r#"{"a":-1}"#));
    // The sort is parsed without a store kind: an unsafe integer is text, never $numberLong.
    assert_eq!(
        current_document_sort_json(r#"{"a":9007199254740993}"#).unwrap().as_deref(),
        Some(r#"{"a":"9007199254740993"}"#)
    );
}

#[test]
fn format_is_pretty_two_spaces() {
    assert_eq!(
        format_document_query_input(r#"{"a":1,"b":{"c":[1,2]}}"#).unwrap(),
        "{\n  \"a\": 1,\n  \"b\": {\n    \"c\": [\n      1,\n      2\n    ]\n  }\n}"
    );
    assert_eq!(format_document_query_input("").unwrap(), "{}");
    assert_eq!(format_document_query_input("{a: 1}").unwrap(), "{\n  \"a\": 1\n}");
}

// ---------------------------------------------------------------------------------------------
// state rules
// ---------------------------------------------------------------------------------------------

#[test]
fn state_payload_cases_replay_fixture() {
    let fixture = fixture();
    let cases = items(&fixture, "statePayloads");
    assert!(cases.len() >= 10);
    for case in cases {
        let mut payloads = HiddenPayloads::new();
        for op in case["ops"].as_array().unwrap() {
            let key = op["key"].as_str().unwrap();
            match op["op"].as_str().unwrap() {
                "save" => match op["rows"].as_u64() {
                    Some(rows) => {
                        payloads.keep(key, rows as usize);
                    }
                    None => payloads.forget(key),
                },
                "restore" => payloads.touch(key),
                _ => payloads.forget(key),
            }
        }
        for (key, held) in case["holds"].as_object().unwrap() {
            assert_eq!(payloads.holds(key), held.as_bool().unwrap(), "{}: {key}", case["name"]);
        }
    }
}

#[test]
fn payload_kept_for_the_eight_most_recent_tabs() {
    let mut payloads = HiddenPayloads::new();
    let mut dropped = Vec::new();
    for index in 0..MAX_DATA_ENTRIES + 2 {
        dropped.extend(payloads.keep(&format!("payload-{index}"), 1));
    }
    assert_eq!(dropped, vec!["payload-0".to_string(), "payload-1".to_string()]);
    assert!(!payloads.holds("payload-0"));
    assert!(payloads.holds(&format!("payload-{}", MAX_DATA_ENTRIES + 1)));
}

#[test]
fn payload_over_2000_rows_is_dropped_but_conditions_kept() {
    let mut payloads = HiddenPayloads::new();
    assert!(payloads.keep("tab", MAX_RESTORED_DOCUMENT_ROWS).is_empty());
    assert!(payloads.holds("tab"));
    // The tab's conditions live in its browser entity; only the rows go.
    assert_eq!(payloads.keep("tab", MAX_RESTORED_DOCUMENT_ROWS + 1), vec!["tab".to_string()]);
    assert!(!payloads.holds("tab"));
}

#[test]
fn touching_a_tab_refreshes_its_recency() {
    let mut payloads = HiddenPayloads::new();
    for index in 0..MAX_DATA_ENTRIES {
        payloads.keep(&format!("t{index}"), 1);
    }
    payloads.touch("t0");
    assert_eq!(payloads.keep("new", 1), vec!["t1".to_string()]);
    assert!(payloads.holds("t0"));
    // Keeping a held tab again refreshes it too.
    payloads.keep("t2", 5);
    assert_eq!(payloads.keep("newer", 1), vec!["t3".to_string()]);
}

#[test]
fn forget_removes_a_tab() {
    let mut payloads = HiddenPayloads::new();
    payloads.keep("a", 1);
    payloads.forget("a");
    assert!(!payloads.holds("a"));
    payloads.forget("never-held");
}

fn signature(page_size: usize) -> LoadSignature {
    LoadSignature {
        connection_id: "c".into(),
        database: "d".into(),
        collection: "coll".into(),
        filter: Some(r#"{"a":1}"#.into()),
        sort: None,
        page: 0,
        page_size,
    }
}

#[test]
fn activation_does_not_requery_with_the_same_signature() {
    // DocumentBrowserTabState.spec :352
    assert_eq!(activation_load(Some(&signature(5)), &signature(5), true, false), ActivationLoad::Keep);
}

#[test]
fn activation_requeries_when_the_page_size_changed() {
    // :437
    assert_eq!(activation_load(Some(&signature(5)), &signature(10), true, false), ActivationLoad::Reload);
    let mut moved = signature(5);
    moved.page = 1;
    assert_eq!(activation_load(Some(&signature(5)), &moved, true, false), ActivationLoad::Reload);
    let mut filtered = signature(5);
    filtered.filter = None;
    assert_eq!(activation_load(Some(&signature(5)), &filtered, true, false), ActivationLoad::Reload);
}

#[test]
fn activation_requeries_after_a_failed_load() {
    // :450
    assert_eq!(activation_load(Some(&signature(5)), &signature(5), true, true), ActivationLoad::Reload);
    assert_eq!(activation_load(Some(&signature(5)), &signature(5), false, false), ActivationLoad::Reload);
}

#[test]
fn loaded_empty_differs_from_never_loaded() {
    // :464 — a collection that loaded no rows still holds a signature, so it is kept; a tab never loaded reloads.
    assert_eq!(activation_load(Some(&signature(5)), &signature(5), true, false), ActivationLoad::Keep);
    assert_eq!(activation_load(None, &signature(5), true, false), ActivationLoad::Reload);
}

#[test]
fn tab_states_are_isolated() {
    // :529 — a second tab has its own held signature; the first tab's payload does not count for it.
    let mut payloads = HiddenPayloads::new();
    payloads.keep("tab-a", 2);
    assert!(payloads.holds("tab-a"));
    assert!(!payloads.holds("tab-b"));
    assert_eq!(activation_load(None, &signature(5), payloads.holds("tab-b"), false), ActivationLoad::Reload);
    assert_eq!(
        activation_load(Some(&signature(5)), &signature(5), payloads.holds("tab-a"), false),
        ActivationLoad::Keep
    );
}

#[test]
fn refresh_after_restore_forces_a_real_load() {
    // :423 — activation keeps the rows, the refresh button still loads.
    assert_eq!(activation_load(Some(&signature(5)), &signature(5), true, false), ActivationLoad::Keep);
    assert_eq!(refresh_load(), ActivationLoad::Reload);
}
