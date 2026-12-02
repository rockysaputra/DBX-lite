//! Replays the Vue query rules recorded by `scripts/gpui/query-parity.mjs`
//! (`tests/fixtures/query-parity.json`) against `dbx_gpui::query::rules`.
//!
//! Task 1 of P2.4 covers the execution target and execution rules: statement ranges, execution
//! candidates, the toolbar resolution, danger and mutation checks, activity kinds, metadata
//! refresh, database selection, timeouts, result limits, result sources and production safety.
//! Tasks 2, 4 and 5 add their own sections (result presentation, new-query targets, toolbar).
//!
//! Every offset in the fixture has a UTF-8 twin (`fromBytes`, `cursorBytes`, ...), which is the
//! unit the Rust API takes.

use std::ops::Range;
use std::sync::OnceLock;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_gpui::query::rules::{self, ActivityKind, CandidateKind, ExecuteMode, MetadataRefresh, Resolution};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/query-parity.json");

fn fixture() -> &'static Value {
    static CELL: OnceLock<Value> = OnceLock::new();
    CELL.get_or_init(|| serde_json::from_str(FIXTURE).expect("fixture is JSON"))
}

fn cases(name: &str) -> &'static Vec<Value> {
    fixture()[name].as_array().unwrap_or_else(|| panic!("fixture lacks {name}"))
}

/// `dbType`: JSON `null` stands for `undefined`.
fn db(value: &Value) -> Option<DatabaseType> {
    value.as_str().map(|name| {
        serde_json::from_value(Value::String(name.to_string())).unwrap_or_else(|_| panic!("unknown db type {name}"))
    })
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn usize_of(value: &Value) -> usize {
    value.as_u64().unwrap_or_else(|| panic!("not an unsigned integer: {value}")) as usize
}

fn config(fields: &Value) -> ConnectionConfig {
    let mut base =
        json!({ "id": "c1", "name": "C", "db_type": "mysql", "host": "h", "port": 1, "username": "u", "password": "" });
    if let (Some(base), Some(fields)) = (base.as_object_mut(), fields.as_object()) {
        for (key, value) in fields {
            base.insert(key.clone(), value.clone());
        }
    }
    serde_json::from_value(base).expect("config deserializes")
}

/// Collects mismatches so one run shows many, then fails once.
struct Failures(Vec<String>);

impl Failures {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn check<T: PartialEq + std::fmt::Debug>(&mut self, label: impl FnOnce() -> String, got: T, want: T) {
        if got != want {
            self.0.push(format!("{}\n   got  {got:?}\n   want {want:?}", label()));
        }
    }

    fn finish(self, what: &str) {
        let total = self.0.len();
        assert!(
            total == 0,
            "{what}: {total} mismatches, first {}:\n{}",
            total.min(12),
            self.0.iter().take(12).cloned().collect::<Vec<_>>().join("\n")
        );
    }
}

#[test]
fn statement_ranges_match_vue() {
    let mut failures = Failures::new();
    for case in cases("statementRanges") {
        let (name, sql, db_type) = (text(&case["name"]), text(&case["sql"]), db(&case["dbType"]));
        let got: Vec<(String, usize, usize, usize)> =
            rules::statement_ranges(sql, db_type).into_iter().map(|r| (r.sql, r.hit_from, r.from, r.to)).collect();
        let want: Vec<(String, usize, usize, usize)> = case["output"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    text(&r["sql"]).to_string(),
                    usize_of(&r["hitFromBytes"]),
                    usize_of(&r["fromBytes"]),
                    usize_of(&r["toBytes"]),
                )
            })
            .collect();
        failures.check(|| format!("ranges {name} [{:?}] {sql:?}", case["dbType"]), got, want);
        failures.check(
            || format!("hasMultipleExecutionTargets {name} [{:?}]", case["dbType"]),
            rules::has_multiple_execution_targets(sql, db_type),
            case["hasMultipleTargets"].as_bool().unwrap(),
        );
    }
    failures.finish("statement_ranges_match_vue");
}

fn kind_name(kind: CandidateKind) -> &'static str {
    match kind {
        CandidateKind::Cursor => "cursor",
        CandidateKind::All => "all",
    }
}

#[test]
fn execution_candidates_match_vue() {
    let mut failures = Failures::new();
    for doc in cases("executionCandidates") {
        let (name, sql, db_type) = (text(&doc["name"]), text(&doc["sql"]), db(&doc["dbType"]));
        for case in doc["cases"].as_array().unwrap() {
            let cursor = usize_of(&case["cursorBytes"]);
            let got: Vec<(String, Vec<&str>, String, String, usize, usize)> =
                rules::execution_candidates(sql, cursor, db_type)
                    .into_iter()
                    .map(|c| {
                        (
                            kind_name(c.kind).to_string(),
                            c.supported.iter().map(|k| kind_name(*k)).collect(),
                            c.label.to_string(),
                            c.sql,
                            c.from,
                            c.to,
                        )
                    })
                    .collect();
            let want: Vec<(String, Vec<&str>, String, String, usize, usize)> = case["output"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| {
                    (
                        text(&c["kind"]).to_string(),
                        c["supportedKinds"].as_array().unwrap().iter().map(|k| text(k)).collect(),
                        text(&c["label"]).to_string(),
                        text(&c["sql"]).to_string(),
                        usize_of(&c["fromBytes"]),
                        usize_of(&c["toBytes"]),
                    )
                })
                .collect();
            failures.check(|| format!("candidates {name} [{:?}] cursor {cursor} {sql:?}", doc["dbType"]), got, want);
        }
    }
    failures.finish("execution_candidates_match_vue");
}

#[test]
fn resolve_execution_matches_vue() {
    let mut failures = Failures::new();
    for doc in cases("resolveExecution") {
        let (name, sql, db_type) = (text(&doc["name"]), text(&doc["sql"]), db(&doc["dbType"]));
        for case in doc["cases"].as_array().unwrap() {
            let cursor = usize_of(&case["cursorBytes"]);
            let selection: Range<usize> = match case["selectionBytes"].as_array() {
                Some(pair) => usize_of(&pair[0])..usize_of(&pair[1]),
                None => cursor..cursor,
            };
            let mode = if text(&case["executeMode"]) == "all" { ExecuteMode::All } else { ExecuteMode::Current };
            let blank = case["executeAllOnBlankLine"].as_bool().unwrap();
            let events = case["output"].as_array().unwrap();
            let label = || {
                format!(
                    "resolve {name} [{:?}] cursor {cursor} sel {selection:?} {:?} blank={blank} {sql:?}",
                    doc["dbType"],
                    text(&case["executeMode"])
                )
            };
            let got = rules::resolve_execution(sql, selection.clone(), cursor, mode, blank, db_type);
            let want = match events.first() {
                None => Resolution::Empty,
                Some(event) => match text(&event["kind"]) {
                    // The settings-driven picker is not part of `resolve_execution`.
                    "picker" => continue,
                    "toast" => {
                        assert_eq!(text(&event["message"]), "editor.noExecutableStatementAtCursor");
                        assert_eq!(event["duration"], 3000);
                        Resolution::NoStatementAtCursor
                    }
                    "execute" => {
                        let snapshot = &event["snapshot"];
                        let selected = text(&snapshot["selectedSql"]);
                        let source_offset = (!selected.trim().is_empty()).then(|| {
                            usize_of(&snapshot["selectionFromBytes"]) + (selected.len() - selected.trim_start().len())
                        });
                        Resolution::Run { sql: text(&event["executableSql"]).to_string(), source_offset }
                    }
                    other => panic!("unknown event {other}"),
                },
            };
            failures.check(label, got, want);
        }
    }
    failures.finish("resolve_execution_matches_vue");
}

#[test]
fn picker_support_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("pickerSupport") {
        failures.check(
            || format!("picker {:?}", case["dbType"]),
            rules::supports_execution_target_picker(db(&case["dbType"])),
            case["output"].as_bool().unwrap(),
        );
    }
    failures.finish("picker_support_matches_vue");
}

#[test]
fn dangerous_sql_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("dangerousSql") {
        let sql = text(&case["sql"]);
        failures.check(
            || format!("dangerous {sql:?} [{:?}]", case["dbType"]),
            rules::is_dangerous_sql(sql, db(&case["dbType"])),
            case["output"].as_bool().unwrap(),
        );
    }
    failures.finish("dangerous_sql_matches_vue");
}

#[test]
fn primary_operation_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("primaryOperation") {
        let sql = text(&case["sql"]);
        failures.check(
            || format!("operation {sql:?}"),
            rules::primary_sql_operation(sql),
            text(&case["output"]).to_string(),
        );
    }
    failures.finish("primary_operation_matches_vue");
}

#[test]
fn activity_kind_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("activityKind") {
        let sql = text(&case["sql"]);
        let got: ActivityKind = rules::classify_sql_activity_kind(sql);
        failures.check(|| format!("activity {sql:?}"), got.as_str(), text(&case["output"]));
    }
    failures.finish("activity_kind_matches_vue");
}

#[test]
fn metadata_refresh_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("metadataRefresh") {
        let sql = text(&case["sql"]);
        let got = rules::sql_metadata_refresh_target(sql, case["activeSchema"].as_str());
        let output = &case["output"];
        let want = match text(&output["scope"]) {
            "none" => MetadataRefresh::None,
            "connection" => MetadataRefresh::Connection,
            "database" => MetadataRefresh::Database { schema: output["schema"].as_str().map(str::to_string) },
            other => panic!("unknown scope {other}"),
        };
        failures.check(|| format!("refresh {sql:?} schema {:?}", case["activeSchema"]), got, want);
    }
    failures.finish("metadata_refresh_matches_vue");
}

#[test]
fn requires_database_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("requiresDatabase") {
        let want = case["output"].as_bool().unwrap();
        // `requiresDatabaseSelection` is false for non-query tabs and without a connection.
        if case["noConnection"].as_bool() == Some(true) || text(&case["mode"]) != "query" {
            failures.check(|| format!("requiresDatabase {case}"), false, want);
            continue;
        }
        let cfg = config(&json!({ "db_type": case["dbType"] }));
        failures.check(
            || format!("requiresDatabase {} database {:?}", case["dbType"], case["database"]),
            rules::requires_database_selection(case["database"].as_str(), &cfg),
            want,
        );
    }
    failures.finish("requires_database_matches_vue");
}

/// JS `Number(connection?.query_timeout_secs)`: absent is NaN.
fn field_number(connection: &Value, key: &str) -> Option<f64> {
    connection.get(key).and_then(rules::js_number)
}

#[test]
fn query_timeout_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("queryTimeout") {
        match text(&case["fn"]) {
            "queryTimeoutSecsForConnection" => {
                let connection = &case["connection"];
                let inherit = connection["query_timeout_inherit"].as_bool() == Some(true);
                // `globalQueryTimeoutSecs = DEFAULT_QUERY_TIMEOUT_SECS` for undefined.
                let global =
                    if case["globalSecs"].is_null() { Some(60.0) } else { rules::js_number(&case["globalSecs"]) };
                let got =
                    rules::query_timeout_secs_from(field_number(connection, "query_timeout_secs"), inherit, global);
                failures.check(|| format!("timeout {case}"), got, usize_of(&case["output"]) as u64);
            }
            "frontendQueryTimeoutSecsForSql" => {
                let got = rules::frontend_timeout_secs(
                    text(&case["sql"]),
                    db(&case["dbType"]),
                    case["secs"].as_u64().unwrap(),
                );
                failures.check(|| format!("frontend timeout {case}"), got, case["output"].as_u64().unwrap());
            }
            "frontendQueryTimeoutDelayMs" => {
                let got = rules::frontend_timeout_delay_ms(case["secs"].as_f64().unwrap());
                failures.check(|| format!("timeout delay {case}"), got, case["output"].as_u64());
            }
            "DEFAULT_QUERY_TIMEOUT_SECS" => {
                failures.check(
                    || "default timeout".to_string(),
                    rules::DEFAULT_QUERY_TIMEOUT_SECS,
                    case["output"].as_u64().unwrap(),
                );
            }
            other => panic!("unknown timeout fn {other}"),
        }
    }
    // `query_timeout_secs(config, global)` reads the connection's own field.
    let mut cfg = config(&json!({}));
    cfg.query_timeout_secs = 30;
    failures.check(|| "config timeout".into(), rules::query_timeout_secs(&cfg, 120), 30);
    failures.check(|| "config timeout inherit".into(), rules::query_timeout_secs_with_inherit(&cfg, true, 120), 120);
    failures.finish("query_timeout_matches_vue");
}

#[test]
fn row_limits_match_vue() {
    let mut failures = Failures::new();
    for case in cases("rowLimits") {
        // `missing: true` is `undefined`, which `Number()` turns into NaN.
        let value = if case["missing"].as_bool() == Some(true) { json!("not-a-number") } else { case["value"].clone() };
        let max_rows = case["maxRows"].as_u64().map(|n| n as usize);
        let want = &case["output"];
        match text(&case["fn"]) {
            "effectiveQueryResultMaxRows" => {
                let enabled = case["enabled"].as_bool() != Some(false);
                failures.check(
                    || format!("effective {case}"),
                    rules::effective_max_rows(enabled, &value),
                    want.as_u64().map(|n| n as usize),
                );
            }
            "normalizeResultPageSize" => {
                failures.check(|| format!("page size {case}"), rules::normalize_page_size(&value), usize_of(want))
            }
            "normalizeQueryResultMaxRows" => failures.check(
                || format!("max rows {case}"),
                rules::normalize_query_result_max_rows(&value),
                usize_of(want),
            ),
            "limitQueryPagination" => {
                let got = rules::limit_pagination(usize_of(&case["limit"]), usize_of(&case["offset"]), max_rows);
                failures.check(
                    || format!("pagination {case}"),
                    got,
                    (usize_of(&want["limit"]), usize_of(&want["offset"])),
                );
            }
            "queryResultLimitReached" => {
                let got = rules::query_result_limit_reached(
                    case["offset"].as_u64().map(|n| n as usize),
                    usize_of(&case["rowCount"]),
                    max_rows,
                );
                failures.check(|| format!("limit reached {case}"), got, want.as_bool().unwrap());
            }
            "capQueryResultTotal" => failures.check(
                || format!("cap total {case}"),
                rules::cap_query_result_total(usize_of(&case["total"]), max_rows),
                usize_of(want),
            ),
            "constants" => {
                failures.check(
                    || "DEFAULT_RESULT_PAGE_SIZE".into(),
                    rules::DEFAULT_RESULT_PAGE_SIZE,
                    usize_of(&want["DEFAULT_RESULT_PAGE_SIZE"]),
                );
                failures.check(
                    || "MIN_RESULT_PAGE_SIZE".into(),
                    rules::MIN_RESULT_PAGE_SIZE,
                    usize_of(&want["MIN_RESULT_PAGE_SIZE"]),
                );
                failures.check(
                    || "MAX_RESULT_PAGE_SIZE".into(),
                    rules::MAX_RESULT_PAGE_SIZE,
                    usize_of(&want["MAX_RESULT_PAGE_SIZE"]),
                );
                failures.check(
                    || "DEFAULT_QUERY_RESULT_MAX_ROWS".into(),
                    rules::DEFAULT_QUERY_RESULT_MAX_ROWS,
                    usize_of(&want["DEFAULT_QUERY_RESULT_MAX_ROWS"]),
                );
                failures.check(
                    || "MAX_QUERY_RESULT_MAX_ROWS".into(),
                    rules::MAX_QUERY_RESULT_MAX_ROWS,
                    usize_of(&want["MAX_QUERY_RESULT_MAX_ROWS"]),
                );
            }
            other => panic!("unknown rowLimits fn {other}"),
        }
    }
    failures.finish("row_limits_match_vue");
}

#[test]
fn incomplete_page_total_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("incompletePageTotal") {
        let got = rules::exact_total_from_incomplete_page(
            usize_of(&case["rows"]),
            case["truncated"].as_bool().unwrap(),
            case["hasMore"].as_bool(),
            case["useAgentResultSession"].as_bool().unwrap(),
            case["limit"].as_u64().map(|n| n as usize),
            case["offset"].as_u64().map(|n| n as usize),
        );
        failures.check(|| format!("incomplete page {case}"), got, case["output"].as_u64().map(|n| n as usize));
    }
    failures.finish("incomplete_page_total_matches_vue");
}

#[test]
fn result_source_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("resultSource") {
        match text(&case["fn"]) {
            "queryResultSourceLabel" => {
                let got =
                    rules::result_source_label(text(&case["sql"]), case["database"].as_str(), db(&case["dbType"]));
                failures.check(
                    || format!("source label {} [{:?}] db {:?}", case["sql"], case["dbType"], case["database"]),
                    got,
                    case["output"].as_str().map(str::to_string),
                );
            }
            "queryResultNameFromPreamble" => {
                let got = rules::result_name_from_preamble(text(&case["preamble"]));
                failures.check(
                    || format!("preamble {}", case["preamble"]),
                    got,
                    case["output"].as_str().map(str::to_string),
                );
            }
            // `annotateQueryResultSources` is the result model's (Task 3).
            "annotateQueryResultSources" => {}
            other => panic!("unknown resultSource fn {other}"),
        }
    }
    failures.finish("result_source_matches_vue");
}

#[test]
fn middle_ellipsis_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("middleEllipsis") {
        failures.check(
            || format!("ellipsis {case}"),
            rules::middle_ellipsis(text(&case["value"]), usize_of(&case["maxLength"])),
            text(&case["output"]).to_string(),
        );
    }
    failures.finish("middle_ellipsis_matches_vue");
}

#[test]
fn mutation_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("mutation") {
        let sql = text(&case["sql"]);
        failures.check(
            || format!("mutation {sql:?} [{:?}]", case["dbType"]),
            rules::sql_looks_like_mutation(sql, db(&case["dbType"])),
            case["output"].as_bool().unwrap(),
        );
    }
    failures.finish("mutation_matches_vue");
}

#[test]
fn sql_risk_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("sqlRisk") {
        let sql = text(&case["sql"]);
        let got = rules::classify_sql_risk(sql);
        let output = &case["output"];
        failures.check(
            || format!("risk {sql:?}"),
            (got.risk.as_str(), got.first_keyword.as_deref()),
            (text(&output["risk"]), output["firstKeyword"].as_str()),
        );
        let statements: Vec<(&str, Option<&str>)> =
            got.statements.iter().map(|s| (s.risk.as_str(), s.first_keyword.as_deref())).collect();
        let want: Vec<(&str, Option<&str>)> = output["statements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| (text(&s["risk"]), s["firstKeyword"].as_str()))
            .collect();
        failures.check(|| format!("risk statements {sql:?}"), statements, want);
    }
    failures.finish("sql_risk_matches_vue");
}

#[test]
fn production_assessment_matches_vue() {
    let mut failures = Failures::new();
    for case in cases("productionAssessment") {
        let connection = (!case["connection"].is_null()).then(|| config(&case["connection"]));
        let database = case["database"].as_str();
        let want = &case["output"];
        let got = match text(&case["fn"]) {
            "productionContextForDatabase" => rules::production_context(connection.as_ref(), database),
            "assessProductionSql" => rules::assess_production_sql(text(&case["sql"]), connection.as_ref(), database),
            other => panic!("unknown production fn {other}"),
        };
        let label = || {
            format!("production {} [{}] db {:?} sql {:?}", case["fn"], case["config"], case["database"], case["sql"])
        };
        failures.check(
            label,
            (got.active, got.reason.map(|r| r.as_str()), got.databases.clone()),
            (
                want["active"].as_bool().unwrap(),
                want["reason"].as_str(),
                want["databases"].as_array().unwrap().iter().map(|d| text(d).to_string()).collect(),
            ),
        );
        if let Some(is_mutation) = want["isMutation"].as_bool() {
            failures.check(
                || format!("production isMutation {} {:?}", case["config"], case["sql"]),
                got.is_mutation,
                is_mutation,
            );
        }
    }
    failures.finish("production_assessment_matches_vue");
}

// ---- Task 2: result presentation, structured errors and the result model (FB1) ----

mod task2_results {
    use std::collections::{HashMap, HashSet};

    use dbx_core::types::QueryResult;
    use dbx_gpui::i18n::backend_errors::{translate_backend_error, translate_structured_parts, StructuredErrorParts};
    use dbx_gpui::i18n::{I18n, Locale};
    use dbx_gpui::query::results::{
        default_view_for_result, summary_items_of, tabular_items_of, BatchExecution, BatchItem, BatchStatus,
        CancelOutcome, ExecutionTicket, Outcome, OutputView, QueryResults, ResultSet,
    };
    use serde_json::{json, Value};

    use super::{cases, text, usize_of, Failures};

    fn english_table() -> &'static I18n {
        static TABLE: std::sync::OnceLock<I18n> = std::sync::OnceLock::new();
        TABLE.get_or_init(|| I18n::new(Locale::En))
    }

    fn english(key: &str, args: &[(&str, &str)]) -> String {
        english_table().translate(key, args)
    }

    /// The fixture's `t`: a key in the English table gives `key|JSON.stringify(params)`, otherwise
    /// the bare key (what vue-i18n returns for a missing key). Parameters named in `numeric` were
    /// numbers in the JS input.
    fn stub_t(numeric: HashSet<String>) -> impl Fn(&str, &[(&str, &str)]) -> String {
        move |key, args| {
            if english_table().lookup(key).is_none() {
                return key.to_string();
            }
            let mut params = serde_json::Map::new();
            for (name, value) in args {
                let json = match value.parse::<i64>() {
                    Ok(number) if numeric.contains(*name) => json!(number),
                    _ => json!(value),
                };
                params.insert((*name).to_string(), json);
            }
            format!("{key}|{}", serde_json::to_string(&Value::Object(params)).unwrap())
        }
    }

    fn result_set(value: &Value) -> ResultSet {
        let result: QueryResult =
            serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("bad result {value}: {error}"));
        let mut set = ResultSet::new(result);
        set.is_error = value["execution_error"].as_bool() == Some(true);
        set.server_message = value["server_message"].as_bool() == Some(true);
        set.statement_index = value["statement_index"].as_u64().map(|n| n as usize);
        set.source_statement = value["sourceStatement"].as_str().map(str::to_string);
        set.source_label = value["sourceLabel"].as_str().map(str::to_string);
        set.source_from = value["sourceFrom"].as_u64().map(|n| n as usize);
        set.source_to = value["sourceTo"].as_u64().map(|n| n as usize);
        set
    }

    fn sets(value: &Value) -> Vec<ResultSet> {
        value.as_array().map(|list| list.iter().map(result_set).collect()).unwrap_or_default()
    }

    fn opt_string(value: &Value) -> Option<String> {
        value.as_str().map(str::to_string)
    }

    #[test]
    fn tabular_items_match_vue() {
        let mut failures = Failures::new();
        for case in cases("tabularItems") {
            let name = text(&case["name"]);
            let got: Vec<Value> = tabular_items_of(&sets(&case["results"]))
                .into_iter()
                .map(|item| {
                    let mut object =
                        json!({ "index": item.index, "n": item.n, "labelTruncated": item.label_truncated });
                    for (key, value) in
                        [("label", item.label), ("displayLabel", item.display_label), ("title", item.title)]
                    {
                        if let Some(value) = value {
                            object[key] = json!(value);
                        }
                    }
                    object
                })
                .collect();
            failures.check(|| format!("tabularItems {name}"), Value::Array(got), case["output"].clone());
        }
        failures.finish("tabular_items_match_vue");
    }

    fn batch_of(value: &Value) -> Option<BatchExecution> {
        if value.is_null() {
            return None;
        }
        let status = |name: &str| match name {
            "pending" => BatchStatus::Pending,
            "running" => BatchStatus::Running,
            "success" => BatchStatus::Success,
            "error" => BatchStatus::Error,
            "skipped" => BatchStatus::Skipped,
            "cancelled" => BatchStatus::Cancelled,
            other => panic!("unknown batch status {other}"),
        };
        let items = value["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                let mut built = BatchItem::new(
                    usize_of(&item["statementIndex"]),
                    text(&item["sql"]),
                    usize_of(&item["from"]),
                    usize_of(&item["to"]),
                    status(text(&item["status"])),
                );
                built.error = opt_string(&item["error"]);
                built.affected_rows = item["affectedRows"].as_u64();
                built.execution_time_ms = item["executionTimeMs"].as_u64().map(u128::from);
                built
            })
            .collect();
        Some(BatchExecution {
            execution_id: text(&value["executionId"]).to_string(),
            total: usize_of(&value["total"]),
            completed: usize_of(&value["completed"]),
            items,
            continue_on_error: false,
        })
    }

    #[test]
    fn summary_items_match_vue() {
        let mut failures = Failures::new();
        for case in cases("summaryItems") {
            let name = text(&case["name"]);
            let tab = &case["tab"];
            // `tab.results?.length ? tab.results : tab.result ? [tab.result] : []`
            let mut displayed = sets(&tab["results"]);
            if displayed.is_empty() && !tab["result"].is_null() {
                displayed = vec![result_set(&tab["result"])];
            }
            let got: Vec<Value> = summary_items_of(&displayed, batch_of(&tab["batchSqlExecution"]).as_ref())
                .into_iter()
                .map(|item| {
                    let mut object = json!({
                        "index": item.index,
                        "statementIndex": item.statement_index,
                        "status": item.status.as_str(),
                        "returnedColumns": item.returned_columns,
                        "returnedRows": item.returned_rows,
                        "affectedRows": item.affected_rows,
                        "rowCount": item.row_count,
                        "executionTimeMs": item.execution_time_ms as u64,
                        "hasTabularResult": item.has_tabular_result,
                        "isError": item.is_error,
                        "hasResult": item.result.is_some(),
                    });
                    if let Some(sql) = item.sql {
                        object["sql"] = json!(sql);
                    }
                    if let Some(from) = item.source_from {
                        object["sourceFrom"] = json!(from);
                    }
                    if let Some(to) = item.source_to {
                        object["sourceTo"] = json!(to);
                    }
                    if let Some(error) = item.error {
                        object["error"] = json!(error);
                    }
                    object
                })
                .collect();
            failures.check(|| format!("summaryItems {name}"), Value::Array(got), case["output"].clone());
        }
        failures.finish("summary_items_match_vue");
    }

    #[test]
    fn default_view_matches_vue() {
        let mut failures = Failures::new();
        for case in cases("defaultView") {
            // Two recorded inputs carry `{message}` without a severity; the Rust type requires one.
            let mut input = case["result"].clone();
            // `get_mut`: indexing a missing key mutably would insert a `null`.
            if let Some(messages) = input.get_mut("messages").and_then(Value::as_array_mut) {
                for message in messages {
                    if message.get("severity").is_none() {
                        message["severity"] = json!("");
                    }
                }
            }
            let result: QueryResult = serde_json::from_value(input).unwrap();
            let got = match default_view_for_result(&dbx_gpui::grid::CompactResult::from(result)) {
                OutputView::Messages => "messages",
                OutputView::Summary => "summary",
                other => panic!("unexpected default view {other:?}"),
            };
            failures.check(|| format!("defaultView {}", case["result"]), got, text(&case["output"]));
        }
        failures.finish("default_view_matches_vue");
    }

    fn parts_of(error: &Value) -> StructuredErrorParts {
        let envelope = if error["backendError"].is_object() { &error["backendError"] } else { error };
        let params = envelope["messageParams"]
            .as_object()
            .map(|map| {
                map.iter()
                    .map(|(name, value)| {
                        (name.clone(), value.as_str().map(str::to_string).unwrap_or_else(|| value.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        StructuredErrorParts {
            message_key: text(&envelope["messageKey"]).to_string(),
            message_params: params,
            detail: opt_string(&envelope["detail"]),
            adapter_code: opt_string(&envelope["diagnostics"]["adapterCode"]),
        }
    }

    fn numeric_params(error: &Value) -> HashSet<String> {
        let envelope = if error["backendError"].is_object() { &error["backendError"] } else { error };
        envelope["messageParams"]
            .as_object()
            .map(|map| map.iter().filter(|(_, value)| value.is_number()).map(|(name, _)| name.clone()).collect())
            .unwrap_or_default()
    }

    /// `translateBackendError(t, error, fallbackDetail)` for the three input shapes.
    fn translate(t: dbx_gpui::i18n::Translate, error: &Value, fallback: &Value) -> String {
        match error.as_str() {
            Some(plain) => translate_backend_error(t, plain),
            None => translate_structured_parts(t, &parts_of(error), fallback.as_str()),
        }
    }

    #[test]
    fn structured_error_matches_vue() {
        let mut failures = Failures::new();
        for case in cases("structuredError") {
            let name = text(&case["name"]);
            let stub = stub_t(numeric_params(&case["error"]));
            failures.check(
                || format!("structuredError stub {name}"),
                translate(&stub, &case["error"], &case["fallbackDetail"]),
                text(&case["output"]).to_string(),
            );
            failures.check(
                || format!("structuredError english {name}"),
                translate(&english, &case["englishError"], &case["englishFallbackDetail"]),
                text(&case["english"]).to_string(),
            );
        }
        failures.finish("structured_error_matches_vue");
    }

    // ---- resultModel: real query-store sessions ----

    /// What the fixture records of a displayed result (`columns`, `rows`, `affected_rows`,
    /// `execution_error`, `statement_index`; the source annotation belongs to Task 3).
    fn summarise(set: &ResultSet) -> Value {
        let mut object = json!({ "columns": set.result.columns, "rows": set.result.rows, "affected_rows": set.result.affected_rows });
        if set.is_error {
            object["execution_error"] = json!(true);
        }
        if let Some(index) = set.statement_index {
            object["statement_index"] = json!(index);
        }
        object
    }

    fn recorded(result: &Value) -> Value {
        let mut object =
            json!({ "columns": result["columns"], "rows": result["rows"], "affected_rows": result["affected_rows"] });
        if result["execution_error"].as_bool() == Some(true) {
            object["execution_error"] = json!(true);
        }
        if !result["statement_index"].is_null() {
            object["statement_index"] = result["statement_index"].clone();
        }
        object
    }

    fn outcome_of(response: &Value) -> Outcome {
        if let Some(error) = response.get("error") {
            let message = translate_structured_parts(&english, &parts_of(error), None);
            return Outcome::Error(ResultSet::error_result(&message, None));
        }
        Outcome::Results(sets(&response["results"]))
    }

    fn check_state(failures: &mut Failures, label: &str, model: &QueryResults, state: &Value) {
        let displayed = model.displayed();
        let got_result = displayed.and_then(|d| d.active_set()).map(summarise);
        let want_result = (!state["result"].is_null()).then(|| recorded(&state["result"]));
        failures.check(|| format!("{label}: result"), got_result, want_result);

        let got_results =
            displayed.filter(|d| d.sets.len() > 1).map(|d| d.sets.iter().map(summarise).collect::<Vec<_>>());
        let want_results = state["results"].as_array().map(|list| list.iter().map(recorded).collect::<Vec<_>>());
        failures.check(|| format!("{label}: results"), got_results, want_results);
        failures.check(
            || format!("{label}: activeResultIndex"),
            displayed.and_then(|d| d.active_result_index()),
            state["activeResultIndex"].as_u64().map(|n| n as usize),
        );

        let runs = model.runs();
        let want_runs = state["runs"].as_array().unwrap();
        failures.check(|| format!("{label}: run count"), runs.len(), want_runs.len());
        for (run, want) in runs.iter().zip(want_runs) {
            failures.check(
                || format!("{label}: run {}", run.title),
                (run.title.clone(), run.sequence as u64, run.pinned, run.sql.clone()),
                (
                    text(&want["title"]).to_string(),
                    want["sequence"].as_u64().unwrap(),
                    want["pinned"].as_bool().unwrap_or(false),
                    text(&want["sql"]).to_string(),
                ),
            );
            // Vue evicts inactive runs' rows (null here); this port keeps them until P2.7.
            if !want["result"].is_null() {
                failures.check(
                    || format!("{label}: run {} result", run.title),
                    run.displayed.active_set().map(summarise),
                    Some(recorded(&want["result"])),
                );
            }
        }
        let active_position = model.active_run().and_then(|id| runs.iter().position(|run| run.id == id));
        failures.check(
            || format!("{label}: activeRun"),
            active_position,
            state["activeRun"].as_u64().map(|n| n as usize),
        );
        failures.check(|| format!("{label}: autoKeep"), model.auto_keep(), state["autoKeep"].as_bool().unwrap());
        failures.check(
            || format!("{label}: isExecuting"),
            model.is_executing(),
            state["isExecuting"].as_bool().unwrap(),
        );
        failures.check(
            || format!("{label}: isCancelling"),
            model.is_cancelling(),
            state["isCancelling"].as_bool().unwrap(),
        );
        failures.check(
            || format!("{label}: lastExecutedSql"),
            model.last_executed_sql().map(str::to_string),
            opt_string(&state["lastExecutedSql"]),
        );
        failures.check(
            || format!("{label}: resultBaseSql"),
            model.base_sql().map(str::to_string),
            opt_string(&state["resultBaseSql"]),
        );
    }

    #[test]
    fn result_model_matches_vue() {
        let t = |_: &str, _: &[(&str, &str)]| String::new();
        let mut failures = Failures::new();
        let mut steps_replayed = 0;
        for scenario in cases("resultModel") {
            let name = text(&scenario["name"]);
            let mut model =
                QueryResults::new(scenario["settings"]["defaultAutoKeepResults"].as_bool().unwrap_or(false));
            let mut deferred: HashMap<String, (ExecutionTicket, Outcome)> = HashMap::new();
            let mut last_ticket: Option<String> = None;
            for (position, step) in scenario["steps"].as_array().unwrap().iter().enumerate() {
                let label = format!("{name} step {} ({})", position + 1, text(&step["op"]));
                // The `run` index of the menu ops is the position in the run list before the op.
                let run_id = step["run"].as_u64().map(|index| model.runs()[index as usize].id);
                let returned: Value = match text(&step["op"]) {
                    "run" => {
                        let sql = text(&step["sql"]);
                        let open_new = step["options"]["openInNewResultTab"].as_bool() == Some(true);
                        let ticket = model.begin(sql, open_new, None);
                        last_ticket = Some(ticket.execution_id.clone());
                        let response = &step["responses"][0];
                        let outcome = outcome_of(response);
                        match response["defer"].as_str() {
                            Some(key) => {
                                deferred.insert(key.to_string(), (ticket, outcome));
                                Value::Null
                            }
                            None => json!(model.finish(&ticket, outcome, &t)),
                        }
                    }
                    "settle" => {
                        let (ticket, outcome) = deferred.remove(text(&step["defer"])).expect("deferred execution");
                        model.finish(&ticket, outcome, &t);
                        Value::Null
                    }
                    "cancel" => {
                        let id = last_ticket.clone().unwrap();
                        if model.cancel_requested(&id) {
                            // The scenario decides how `cancel_query` answered.
                            if name.starts_with("cancel returning false") {
                                model.cancel_resolved(&id, CancelOutcome::Declined);
                                json!(false)
                            } else if name.starts_with("cancel request failure") {
                                let error = json!({ "messageKey": "backendErrors.jdbc.sqlFailed", "messageParams": { "stage": "execute" }, "detail": "cancel failed" });
                                let message = translate_structured_parts(&english, &parts_of(&error), None);
                                model.cancel_resolved(
                                    &id,
                                    CancelOutcome::Failed(ResultSet::error_result(&message, None)),
                                );
                                json!(false)
                            } else {
                                model.cancel_resolved(&id, CancelOutcome::Acknowledged);
                                json!(true)
                            }
                        } else {
                            json!(false)
                        }
                    }
                    "toggleAutoKeep" => json!(model.toggle_auto_keep()),
                    "closeResult" => json!(model.close_result()),
                    "clear" => json!(model.clear()),
                    "selectResult" => {
                        model.select_result(usize_of(&step["index"]));
                        Value::Null
                    }
                    "selectRun" => json!(model.select_run(run_id.unwrap())),
                    "pin" => json!(model.toggle_run_pinned(run_id.unwrap())),
                    "unpinAll" => json!(model.unpin_all()),
                    "removeRun" => json!(model.remove_run(run_id.unwrap())),
                    "closeOthers" => json!(model.close_other_runs(run_id.unwrap())),
                    "closeLeft" => json!(model.close_runs_left(run_id.unwrap())),
                    "closeRight" => json!(model.close_runs_right(run_id.unwrap())),
                    other => panic!("unknown resultModel op {other}"),
                };
                if !step["returned"].is_null() {
                    failures.check(|| format!("{label}: returned"), returned, step["returned"].clone());
                }
                check_state(&mut failures, &label, &model, &step["state"]);
                steps_replayed += 1;
            }
        }
        assert_eq!(steps_replayed, 83, "the fixture records 17 scenarios and 83 steps");
        failures.finish("result_model_matches_vue");
    }
}

// ---- Task 4: query tabs bound to a target, and every way to open one ----

mod task4_open {
    use dbx_core::db::ColumnInfo;
    use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
    use dbx_gpui::i18n::{I18n, Locale};
    use dbx_gpui::query::executor::QueryTarget;
    use dbx_gpui::query::target::{
        join_templates, quick_connection_open_target, resolve_new_query_initial_sql, resolve_new_query_target,
        tab_title, table_template, ActiveTab, ContextSource, NewQueryContext, NewQueryTarget, OpenTarget, TabMode,
        TableMeta, TableTemplateOptions, TemplateKind, TemplateSettings,
    };
    use dbx_gpui::sidebar::node::{NodeType, TreeNode};
    use serde_json::{json, Value};

    use super::{cases, config, text, Failures};

    fn opt(value: &Value) -> Option<String> {
        value.as_str().map(str::to_string)
    }

    fn db_type(value: &Value) -> Option<DatabaseType> {
        value.as_str().map(|name| {
            serde_json::from_value(Value::String(name.to_string())).unwrap_or_else(|_| panic!("unknown db type {name}"))
        })
    }

    fn connections(value: &Value) -> Vec<ConnectionConfig> {
        value.as_array().map(|list| list.iter().map(config).collect()).unwrap_or_default()
    }

    fn node_of(value: &Value) -> Option<TreeNode> {
        if value.is_null() {
            return None;
        }
        let label = value["label"].as_str().unwrap_or("n");
        let mut node = TreeNode::new("n", label, NodeType::parse(value["type"].as_str().unwrap_or("database")));
        node.connection_id = opt(&value["connectionId"]);
        node.database = opt(&value["database"]);
        node.schema = opt(&value["schema"]);
        node.catalog = opt(&value["catalog"]);
        node.table_name = opt(&value["tableName"]);
        Some(node)
    }

    fn tab_of(value: &Value) -> Option<ActiveTab> {
        if value.is_null() {
            return None;
        }
        let target = QueryTarget {
            connection_id: text(&value["connectionId"]).to_string(),
            database: text(&value["database"]).to_string(),
            schema: opt(&value["schema"]),
            catalog: opt(&value["catalog"]),
        };
        let mode = match value["mode"].as_str() {
            Some("data") => TabMode::Data,
            Some("structure") => TabMode::Structure,
            Some("query") | None => TabMode::Query,
            Some(_) => TabMode::Other,
        };
        let object_browser =
            value.get("objectBrowser").filter(|v| !v.is_null()).map(|v| (opt(&v["schema"]), opt(&v["catalog"])));
        let table_meta = value.get("tableMeta").filter(|v| !v.is_null()).map(|v| TableMeta {
            schema: opt(&v["schema"]),
            catalog: opt(&v["catalog"]),
            table_name: opt(&v["tableName"]),
        });
        Some(ActiveTab {
            target,
            mode,
            object_browser,
            table_meta,
            structure_table_name: opt(&value["structureTableName"]),
        })
    }

    fn source(value: &Value) -> ContextSource {
        if value.as_str() == Some("sidebar") {
            ContextSource::Sidebar
        } else {
            ContextSource::Tab
        }
    }

    #[test]
    fn new_query_target_matches_vue() {
        let mut failures = Failures::new();
        let cases = cases("newQueryTarget");
        assert_eq!(cases.len(), 13);
        for case in cases {
            let input = &case["input"];
            let (tab, node, connections) =
                (tab_of(&input["activeTab"]), node_of(&input["selectedTreeNode"]), connections(&input["connections"]));
            let ctx = NewQueryContext {
                active_tab: tab.as_ref(),
                selected_node: node.as_ref(),
                active_connection_id: input["activeConnectionId"].as_str(),
                connections: &connections,
                preferred: source(&input["preferredSource"]),
            };
            let got = resolve_new_query_target(&ctx).map(|found: NewQueryTarget| {
                let mut value = json!({
                    "connectionId": found.target.connection_id,
                    "database": found.target.database,
                    "shouldRefreshDefaultDatabase": found.refresh_default_database,
                });
                if let Some(schema) = found.target.schema {
                    value["schema"] = json!(schema);
                }
                if let Some(catalog) = found.target.catalog {
                    value["catalog"] = json!(catalog);
                }
                value
            });
            let want = (!case["output"].is_null()).then(|| case["output"].clone());
            failures.check(|| format!("newQueryTarget {}", text(&case["name"])), got, want);
        }
        failures.finish("new_query_target_matches_vue");
    }

    #[test]
    fn new_query_initial_sql_matches_vue() {
        let mut failures = Failures::new();
        let cases = cases("newQueryInitialSql");
        assert_eq!(cases.len(), 15);
        for case in cases {
            let input = &case["input"];
            let (tab, node) = (tab_of(&input["activeTab"]), node_of(&input["selectedTreeNode"]));
            let ctx = NewQueryContext {
                active_tab: tab.as_ref(),
                selected_node: node.as_ref(),
                active_connection_id: None,
                connections: &[],
                preferred: source(&input["preferredSource"]),
            };
            let target = NewQueryTarget {
                target: QueryTarget {
                    connection_id: text(&input["targetConnectionId"]).to_string(),
                    database: text(&input["targetDatabase"]).to_string(),
                    schema: None,
                    catalog: None,
                },
                refresh_default_database: false,
            };
            let settings = TemplateSettings {
                prefill: input["prefillEnabled"].as_bool() == Some(true),
                include_database_name: input["includeDatabaseName"].as_bool() == Some(true),
                quote_identifiers: input["quoteIdentifiers"].as_bool() != Some(false),
            };
            let got = resolve_new_query_initial_sql(
                &ctx,
                &target,
                &settings,
                db_type(&input["databaseType"]),
                input["identifierQuote"].as_str(),
            );
            failures.check(|| format!("newQueryInitialSql {}", text(&case["name"])), got, opt(&case["output"]));
        }
        failures.finish("new_query_initial_sql_matches_vue");
    }

    #[test]
    fn table_templates_match_vue() {
        let mut failures = Failures::new();
        let cases = cases("tableTemplates");
        assert_eq!(cases.len(), 288);
        for case in cases {
            let options = &case["options"];
            let mut opts = TableTemplateOptions::new(db_type(&options["databaseType"]), text(&options["tableName"]));
            opts.schema = opt(&options["schema"]);
            opts.database = opt(&options["database"]);
            opts.include_database_name = options["includeDatabaseName"].as_bool() == Some(true);
            opts.quote_identifiers = options["quoteIdentifiers"].as_bool() != Some(false);
            opts.columns = options["columns"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .map(|column| serde_json::from_value::<ColumnInfo>(column.clone()).expect("column"))
                        .collect()
                })
                .unwrap_or_default();
            let kind = match text(&case["kind"]) {
                "select" => TemplateKind::Select,
                "insert" => TemplateKind::Insert,
                "update" => TemplateKind::Update,
                "delete" => TemplateKind::Delete,
                other => panic!("unknown template kind {other}"),
            };
            failures.check(
                || format!("tableTemplates {} {}", text(&case["kind"]), serde_json::to_string(options).unwrap()),
                table_template(kind, &opts),
                text(&case["output"]).to_string(),
            );
        }
        failures.finish("table_templates_match_vue");
    }

    #[test]
    fn join_templates_match_vue() {
        let mut failures = Failures::new();
        let cases = cases("joinTemplates");
        assert_eq!(cases.len(), 5);
        for case in cases {
            let parts: Vec<String> =
                case["parts"].as_array().unwrap().iter().map(|part| text(part).to_string()).collect();
            failures.check(
                || format!("joinTemplates {parts:?}"),
                join_templates(&parts),
                text(&case["output"]).to_string(),
            );
        }
        failures.finish("join_templates_match_vue");
    }

    /// The fixture's `t`: a key in the English table gives `key|JSON.stringify(params)`, else the key.
    fn stub_t(key: &str, args: &[(&str, &str)]) -> String {
        static TABLE: std::sync::OnceLock<I18n> = std::sync::OnceLock::new();
        let table = TABLE.get_or_init(|| I18n::new(Locale::En));
        if table.lookup(key).is_none() {
            return key.to_string();
        }
        let params: serde_json::Map<String, Value> =
            args.iter().map(|(name, value)| ((*name).to_string(), json!(value))).collect();
        format!("{key}|{}", serde_json::to_string(&Value::Object(params)).unwrap())
    }

    fn english(key: &str, args: &[(&str, &str)]) -> String {
        static TABLE: std::sync::OnceLock<I18n> = std::sync::OnceLock::new();
        TABLE.get_or_init(|| I18n::new(Locale::En)).translate(key, args)
    }

    #[test]
    fn tab_title_matches_vue() {
        let mut failures = Failures::new();
        let cases = cases("tabTitle");
        assert_eq!(cases.len(), 18);
        for case in cases {
            let tab = &case["tab"];
            let connection = (!case["connection"].is_null()).then(|| config(&case["connection"]));
            let target = QueryTarget {
                connection_id: text(&tab["connectionId"]).to_string(),
                database: text(&tab["database"]).to_string(),
                schema: None,
                catalog: None,
            };
            // `customTitle` (and a `[Preview]` connection) read the tab's own title.
            let preview = connection.as_ref().is_some_and(|connection| connection.name.starts_with("[Preview]"));
            let custom = (tab["customTitle"].as_bool() == Some(true) || preview).then(|| text(&tab["title"]));
            let compact = case["compact"].as_bool() == Some(true);
            let label = || format!("tabTitle {} compact={compact}", tab);
            failures.check(
                label,
                tab_title(&target, connection.as_ref(), custom, compact, &stub_t),
                text(&case["output"]).to_string(),
            );
            failures.check(
                label,
                tab_title(&target, connection.as_ref(), custom, compact, &english),
                text(&case["english"]).to_string(),
            );
        }
        failures.finish("tab_title_matches_vue");
    }

    #[test]
    fn open_target_matches_vue() {
        let mut failures = Failures::new();
        let cases = cases("openTarget");
        assert_eq!(cases.len(), 22);
        for case in cases {
            let connection = config(&case["connection"]);
            let options: Vec<String> =
                case["databaseOptions"].as_array().unwrap().iter().map(|name| text(name).to_string()).collect();
            let got = match quick_connection_open_target(&connection, &options) {
                OpenTarget::Query { database } => json!({ "kind": "query", "database": database }),
                OpenTarget::Other(kind) => json!({ "kind": kind }),
            };
            failures.check(|| format!("openTarget {} {options:?}", case["connection"]), got, case["output"].clone());
        }
        failures.finish("open_target_matches_vue");
    }
}

mod task5_toolbar {
    use dbx_gpui::query::toolbar::{toolbar_tier, MAX_TIER, STEP_DOWN_MIN_GROWTH_PX, STEP_DOWN_SLACK_PX};

    use super::*;

    /// `availableWidth` / `contentWidth` are numbers, or the string "NaN".
    fn number(value: &Value) -> f32 {
        match value {
            Value::String(text) if text == "NaN" => f32::NAN,
            other => other.as_f64().unwrap_or_else(|| panic!("not a number: {other}")) as f32,
        }
    }

    #[test]
    fn toolbar_constants_match_vue() {
        let constants = &fixture()["toolbarConstants"];
        let number = |name: &str| constants[name].as_f64().unwrap_or_else(|| panic!("{name} is not a number"));
        assert_eq!(number("EDITOR_TOOLBAR_MAX_TIER"), f64::from(MAX_TIER as u32));
        assert_eq!(number("EDITOR_TOOLBAR_STEP_DOWN_SLACK_PX"), f64::from(STEP_DOWN_SLACK_PX));
        assert_eq!(number("EDITOR_TOOLBAR_STEP_DOWN_MIN_GROWTH_PX"), f64::from(STEP_DOWN_MIN_GROWTH_PX));
    }

    #[test]
    fn toolbar_tier_matches_vue() {
        let mut failures = Failures::new();
        let cases = cases("toolbarTier");
        assert_eq!(cases.len(), 432);
        for case in cases {
            let input = &case["input"];
            let mut widths = [None; 4];
            if let Some(map) = input["expandedTierRequiredWidths"].as_object() {
                for (tier, width) in map {
                    widths[tier.parse::<usize>().expect("tier key")] = Some(number(width));
                }
            }
            // `condensedAtWidth` is `null` when the caller passed none: the default is 0.
            let condensed_at =
                if input["condensedAtWidth"].is_null() { 0. } else { number(&input["condensedAtWidth"]) };
            let got = toolbar_tier(
                usize_of(&input["tier"]) as u8,
                number(&input["availableWidth"]),
                number(&input["contentWidth"]),
                condensed_at,
                &widths,
            );
            failures.check(|| format!("toolbarTier {input}"), json!(got), case["output"].clone());
        }
        failures.finish("toolbar_tier_matches_vue");
    }
}
