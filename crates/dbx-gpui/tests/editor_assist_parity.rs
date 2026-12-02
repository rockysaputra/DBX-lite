//! Replays the INSERT value hints, signature help and hover keys of
//! `tests/fixtures/completion-parity.json` (scripts/gpui/completion-parity.mjs, P2.8 Task 7b)
//! against `sql::insert_hints`, `sql::signature` and `editor::hover_sql`. A failure lists the first
//! mismatches with the case names.
//!
//! These replays live beside `tests/completion_parity.rs` (the Task 6 / 7a replays) so the two
//! parallel Task 7 lanes never edit one file.

use dbx_gpui::editor::hover_sql::{self, HoverColumn, HoverIndex};
use dbx_gpui::sql::insert_hints::{self, InsertValuesClause};
use dbx_gpui::sql::signature;
use dbx_gpui::sql::tokens;
use serde_json::Value;

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| serde_json::from_str(include_str!("fixtures/completion-parity.json")).expect("valid fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn s(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

#[derive(Default)]
struct Mismatches {
    total: usize,
    list: Vec<String>,
}

impl Mismatches {
    fn check(&mut self, ok: bool, message: impl FnOnce() -> String) {
        self.total += 1;
        if !ok {
            self.list.push(message());
        }
    }

    fn finish(self, what: &str, at_least: usize) {
        assert!(self.total >= at_least, "{what}: only {} checks replayed (expected {at_least}+)", self.total);
        assert!(
            self.list.is_empty(),
            "{what}: {} of {} checks differ from Vue; first ones:\n{}",
            self.list.len(),
            self.total,
            self.list.iter().take(25).cloned().collect::<Vec<_>>().join("\n")
        );
    }
}

/// The fixture's `resolveTableColumns`: `schemas.postgres.columnsByTable`, `schema.table` first, then
/// `public.table`.
fn postgres_columns(table: &str, schema: Option<&str>, _database: Option<&str>) -> Option<Vec<String>> {
    let by_table = &fixture()["schemas"]["postgres"]["columnsByTable"];
    let key = match schema {
        Some(schema) => format!("{schema}.{table}"),
        None => table.to_string(),
    };
    let found = by_table.get(&key).or_else(|| by_table.get(format!("public.{table}")))?;
    Some(arr(found).iter().filter_map(|c| s(&c["name"])).collect())
}

fn no_columns(_: &str, _: Option<&str>, _: Option<&str>) -> Option<Vec<String>> {
    None
}

fn clause_matches(expected: &Value, actual: &InsertValuesClause) -> bool {
    let columns: Option<Vec<String>> =
        expected.get("columns").filter(|c| !c.is_null()).map(|c| arr(c).iter().filter_map(s).collect());
    let rows: Vec<Vec<usize>> = arr(&expected["rows"])
        .iter()
        .map(|row| arr(row).iter().filter_map(|n| n.as_u64().map(|n| n as usize)).collect())
        .collect();
    s(&expected["table"]).as_deref() == Some(actual.table.as_str())
        && s(&expected["schema"]) == actual.schema
        && s(&expected["database"]) == actual.database
        && columns == actual.columns
        && rows == actual.rows
        && expected["span"]["start"].as_u64() == Some(actual.span.start as u64)
        && expected["span"]["end"].as_u64() == Some(actual.span.end as u64)
}

fn clauses_match(expected: &Value, actual: &[InsertValuesClause]) -> bool {
    let list = arr(expected);
    list.len() == actual.len() && list.iter().zip(actual).all(|(e, a)| clause_matches(e, a))
}

fn hints_view(hints: &[insert_hints::InsertValueHint]) -> Vec<(usize, String)> {
    hints.iter().map(|h| (h.from, h.column.clone())).collect()
}

fn expected_hints(value: &Value) -> Vec<(usize, String)> {
    arr(value)
        .iter()
        .map(|h| (h["from"].as_u64().unwrap_or(u64::MAX) as usize, s(&h["column"]).unwrap_or_default()))
        .collect()
}

#[test]
fn insert_hints_match_vue() {
    let mut out = Mismatches::default();
    for case in arr(&fixture()["insertHints"]) {
        let sql = s(&case["sql"]).expect("sql");
        let name = format!("{} {sql:?}", case["fn"].as_str().unwrap_or("?"));
        match case["fn"].as_str().unwrap_or_default() {
            "parseInsertValuesClauses" => {
                let dialect = s(&case["dialectId"]).unwrap_or_else(|| "mysql".into());
                let actual = insert_hints::parse_insert_values_clauses(&sql, &dialect);
                out.check(clauses_match(&case["result"], &actual), || format!("{name} ({dialect}): {actual:?}"));
            }
            "parseInsertValueHints" => {
                let resolve: &dyn Fn(&str, Option<&str>, Option<&str>) -> Option<Vec<String>> =
                    if case["tableColumns"].is_null() { &no_columns } else { &postgres_columns };
                let actual = hints_view(&insert_hints::parse_insert_value_hints(&sql, resolve));
                out.check(actual == expected_hints(&case["result"]), || {
                    format!("{name} cols={}: {actual:?}", case["tableColumns"])
                });
            }
            "insertValueHintsNeedTableColumns" => {
                let actual = insert_hints::insert_value_hints_need_table_columns(&sql);
                out.check(clauses_match(&case["result"], &actual), || format!("{name}: {actual:?}"));
            }
            "parseInsertValueHintsAtCursor" => {
                let cursor = case["cursor"].as_u64().unwrap_or(0) as usize;
                let actual =
                    hints_view(&insert_hints::parse_insert_value_hints_at_cursor(&sql, cursor, &postgres_columns));
                out.check(actual == expected_hints(&case["result"]), || format!("{name} @{cursor}: {actual:?}"));
            }
            "expandToSqlStatementWindow" => {
                let from = case["from"].as_u64().unwrap_or(0) as usize;
                let to = case["to"].as_u64().unwrap_or(0) as usize;
                let actual = tokens::expand_to_statement_window(&sql, from, to, "mysql");
                out.check(
                    case["result"]["from"].as_u64() == Some(actual.from as u64)
                        && case["result"]["to"].as_u64() == Some(actual.to as u64),
                    || format!("{name}: {actual:?}"),
                );
            }
            other => panic!("unknown insertHints fn {other}"),
        }
    }
    for case in arr(&fixture()["insertHintSupport"]) {
        let db = s(&case["dbType"]);
        let actual = insert_hints::supports_insert_value_hints(db.as_deref());
        out.check(case["supported"].as_bool() == Some(actual), || {
            format!("supportsInsertValueHints({db:?}) = {actual}")
        });
    }
    out.finish("insert_hints_match_vue", 108 + 82);
}

#[test]
fn signature_help_matches_vue() {
    let mut out = Mismatches::default();
    for case in arr(&fixture()["signatureHelp"]) {
        let sql = s(&case["sql"]).expect("sql");
        let cursor = case["cursor"].as_u64().unwrap_or(0) as usize;
        let db = s(&case["dbType"]);
        let name = format!("{sql:?} @{cursor} db={db:?}");
        let actual = signature::signature_help_for_name(&sql, cursor, db.as_deref());
        let expected = &case["help"];
        if expected.is_null() {
            out.check(actual.is_none(), || format!("{name}: expected none, got {actual:?}"));
            continue;
        }
        let Some(actual) = actual else {
            out.check(false, || format!("{name}: expected help, got none"));
            continue;
        };
        out.check(s(&expected["name"]).as_deref() == Some(actual.name.as_str()), || {
            format!("{name}: name {}", actual.name)
        });
        if expected.get("overloads").is_some() {
            let overloads = arr(&expected["overloads"]);
            out.check(overloads.len() == actual.overloads.len(), || {
                format!("{name}: {} overloads, expected {}", actual.overloads.len(), overloads.len())
            });
            out.check(expected["activeOverload"].as_u64() == Some(actual.active_overload as u64), || {
                format!("{name}: activeOverload")
            });
            for (e, a) in overloads.iter().zip(&actual.overloads) {
                let groups: Vec<Vec<String>> =
                    arr(&e["parameterGroups"]).iter().map(|g| arr(g).iter().filter_map(s).collect()).collect();
                out.check(
                    s(&e["signature"]).as_deref() == Some(a.signature.as_str())
                        && groups == a.parameter_groups
                        && e["activeGroup"].as_u64() == Some(a.active_group as u64)
                        && e["activeParameter"].as_u64() == Some(a.active_parameter as u64),
                    || format!("{name}: overload {a:?} vs {e}"),
                );
            }
        } else {
            let parameters: Vec<String> = arr(&expected["parameters"]).iter().filter_map(s).collect();
            let legacy = actual.legacy();
            out.check(
                legacy.is_some_and(|(signature, params, active)| {
                    s(&expected["signature"]).as_deref() == Some(signature)
                        && params == parameters.as_slice()
                        && expected["activeParameter"].as_u64() == Some(active as u64)
                }),
                || format!("{name}: legacy {legacy:?} vs {expected}"),
            );
        }
    }
    out.finish("signature_help_matches_vue", 180);
}

fn hover_column(value: &Value) -> HoverColumn {
    HoverColumn {
        name: s(&value["name"]).unwrap_or_default(),
        data_type: s(&value["data_type"]).unwrap_or_default(),
        is_nullable: value["is_nullable"].as_bool().unwrap_or(false),
        column_default: s(&value["column_default"]),
        is_primary_key: value["is_primary_key"].as_bool().unwrap_or(false),
        extra: s(&value["extra"]),
        comment: s(&value["comment"]),
        numeric_precision: value["numeric_precision"].as_i64().map(|n| n as i32),
        numeric_scale: value["numeric_scale"].as_i64().map(|n| n as i32),
        character_maximum_length: value["character_maximum_length"].as_i64().map(|n| n as i32),
    }
}

fn hover_index(value: &Value) -> HoverIndex {
    HoverIndex {
        name: s(&value["name"]).unwrap_or_default(),
        columns: arr(&value["columns"]).iter().filter_map(s).collect(),
        is_unique: value["is_unique"].as_bool().unwrap_or(false),
        is_primary: value["is_primary"].as_bool().unwrap_or(false),
    }
}

#[test]
fn hover_ddl_matches_vue() {
    let hover = &fixture()["hover"];
    let mut out = Mismatches::default();
    for case in arr(&hover["tables"]) {
        let columns: Vec<HoverColumn> = arr(&case["columns"]).iter().map(hover_column).collect();
        let indexes: Vec<HoverIndex> = arr(&case["indexes"]).iter().map(hover_index).collect();
        let qualified = s(&case["qualifiedName"]).unwrap_or_default();
        let actual =
            hover_sql::build_hover_table_sql(&qualified, &columns, &indexes, s(&case["tableComment"]).as_deref());
        out.check(s(&case["sql"]).as_deref() == Some(actual.as_str()), || {
            format!("buildHoverTableSql {} {qualified}:\n{actual}\n---\n{}", case["dbType"], case["sql"])
        });
    }
    for case in arr(&hover["ddl"]) {
        let ddl = s(&case["ddl"]).unwrap_or_default();
        let check = |out: &mut Mismatches, key: &str, actual: String| {
            out.check(s(&case[key]).as_deref() == Some(actual.as_str()), || {
                format!("{key} of {ddl:?}: {actual:?} vs {}", case[key])
            });
        };
        check(&mut out, "sanitized", hover_sql::sanitize_hover_ddl(&ddl));
        check(&mut out, "preview", hover_sql::ddl_for_hover_preview(&ddl));
        check(&mut out, "reformatted", hover_sql::reformat_hover_ddl(&ddl, None));
        check(&mut out, "reformattedQualified", hover_sql::reformat_hover_ddl(&ddl, Some("public.orders")));
        check(&mut out, "aligned", hover_sql::normalize_aligned_sql_whitespace(&ddl));
    }
    for case in arr(&hover["quote"]) {
        let name = s(&case["name"]).unwrap_or_default();
        out.check(s(&case["quoted"]).as_deref() == Some(hover_sql::quote_identifier(&name).as_str()), || {
            format!("quoteIdentifier {name:?}")
        });
        out.check(s(&case["qualified"]).as_deref() == Some(hover_sql::quote_qualified_name(&name).as_str()), || {
            format!("quoteQualifiedName {name:?}")
        });
    }
    for case in arr(&hover["search"]) {
        let text = s(&case["text"]).unwrap_or_default();
        let query = s(&case["query"]).unwrap_or_default();
        let actual: Vec<(usize, usize)> =
            hover_sql::find_hover_search_matches(&text, &query).iter().map(|m| (m.start, m.end)).collect();
        let expected: Vec<(usize, usize)> = arr(&case["matches"])
            .iter()
            .map(|m| (m["start"].as_u64().unwrap_or(0) as usize, m["end"].as_u64().unwrap_or(0) as usize))
            .collect();
        out.check(actual == expected, || format!("findHoverSearchMatches {text:?} {query:?}: {actual:?}"));
    }
    out.finish("hover_ddl_matches_vue", 40);
}
