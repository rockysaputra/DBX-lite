//! Replays `tests/fixtures/completion-parity.json` (scripts/gpui/completion-parity.mjs, P2.8 Task 6)
//! against the Rust completion port. Every key is compared case by case; a failure lists the first
//! mismatches with the case names.
//!
//! The fixture's `columnsByTable` / `foreignKeysByTable` are JS Maps written with sorted keys, so
//! their insertion order is rebuilt here the way the generator built them: tables in the
//! `schemas.<db>.tables` order (`schema.table` first, then the bare name for a table of the current
//! schema), foreign keys in the generator's FOREIGN_KEYS owner order.

use dbx_gpui::editor::snippet_session;
use dbx_gpui::grid::condition_editor::{self, ConditionColumn, ConditionTokenType, SuggestionKind};
use dbx_gpui::sql::completion::{
    self, batch, context, presentation, quoting, ranking, star, trigger, BatchSelectionMode, Column, CompletionHistory,
    ConditionMode, ForeignKey, ItemKind, KeywordCase, OrderedMap, ProviderInput, Routine, SchemaSnapshot, Table,
    Translations, TriggerMode,
};
use dbx_gpui::sql::snippets::{self, Snippet};
use dbx_gpui::sql::{semantic, tokens};
use serde_json::Value;

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| serde_json::from_str(include_str!("fixtures/completion-parity.json")).expect("valid fixture"))
}

fn s(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// Collects mismatches and fails with the first ones.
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

    fn finish(self, what: &str) {
        assert!(self.total > 0, "{what}: no cases replayed");
        assert!(
            self.list.is_empty(),
            "{what}: {} of {} checks differ from Vue; first ones:\n{}",
            self.list.len(),
            self.total,
            self.list.iter().take(25).cloned().collect::<Vec<_>>().join("\n")
        );
    }
}

const FK_OWNER_ORDER: &[&str] = &["orders", "order_items", "products", "payments", "employees"];

fn schema_for(db: &str) -> SchemaSnapshot {
    let raw = &fixture()["schemas"][db];
    let current = s(&raw["currentSchema"]);
    let tables: Vec<Table> = arr(&raw["tables"])
        .iter()
        .map(|t| Table {
            name: s(&t["name"]).unwrap_or_default(),
            schema: s(&t["schema"]),
            kind: s(&t["type"]),
            table_type: s(&t["tableType"]),
            ..Default::default()
        })
        .collect();
    let columns_raw = &raw["columnsByTable"];
    let mut columns_by_table: OrderedMap<Vec<Column>> = OrderedMap::new();
    for table in &tables {
        let mut keys = Vec::new();
        if let Some(schema) = &table.schema {
            keys.push(format!("{schema}.{}", table.name));
        }
        if table.schema.is_none() || table.schema == current {
            keys.push(table.name.clone());
        }
        for key in keys {
            let Some(list) = columns_raw.get(&key) else { continue };
            let columns = arr(list)
                .iter()
                .map(|c| Column {
                    name: s(&c["name"]).unwrap_or_default(),
                    table: s(&c["table"]).unwrap_or_default(),
                    schema: s(&c["schema"]),
                    data_type: s(&c["dataType"]),
                    is_nullable: c["isNullable"].as_bool(),
                    comment: s(&c["comment"]),
                    ..Default::default()
                })
                .collect();
            columns_by_table.insert(key, columns);
        }
    }
    let fks_raw = raw["foreignKeysByTable"].as_object().cloned().unwrap_or_default();
    let mut owners: Vec<&String> = fks_raw.keys().collect();
    owners.sort_by_key(|owner| FK_OWNER_ORDER.iter().position(|o| o.eq_ignore_ascii_case(owner)).unwrap_or(usize::MAX));
    let mut foreign_keys_by_table: OrderedMap<Vec<ForeignKey>> = OrderedMap::new();
    for owner in owners {
        let keys = arr(&fks_raw[owner])
            .iter()
            .map(|fk| ForeignKey {
                name: s(&fk["name"]).unwrap_or_default(),
                column: s(&fk["column"]).unwrap_or_default(),
                ref_schema: s(&fk["ref_schema"]),
                ref_table: s(&fk["ref_table"]).unwrap_or_default(),
                ref_column: s(&fk["ref_column"]).unwrap_or_default(),
            })
            .collect();
        foreign_keys_by_table.insert(owner.clone(), keys);
    }
    SchemaSnapshot {
        tables,
        routines: arr(&raw["objects"])
            .iter()
            .map(|o| Routine {
                name: s(&o["name"]).unwrap_or_default(),
                schema: s(&o["schema"]),
                kind: s(&o["type"]).unwrap_or_default(),
                data_type: s(&o["dataType"]),
                signature: s(&o["signature"]),
                comment: s(&o["comment"]),
                ..Default::default()
            })
            .collect(),
        columns_by_table,
        foreign_keys_by_table,
        schemas: arr(&raw["schemas"]).iter().filter_map(s).collect(),
        catalogs: Vec::new(),
        current_schema: current,
        ..Default::default()
    }
}

fn translations() -> Translations {
    let t = &fixture()["translations"];
    Translations {
        null_value: s(&t["nullValue"]).unwrap_or_default(),
        is_null: s(&t["isNull"]).unwrap_or_default(),
        is_not_null: s(&t["isNotNull"]).unwrap_or_default(),
        string_literal: s(&t["stringLiteral"]).unwrap_or_default(),
        numeric_literal: s(&t["numericLiteral"]).unwrap_or_default(),
        boolean_value: s(&t["booleanValue"]).unwrap_or_default(),
        star_expansion_columns: s(&t["starExpansionColumns"]).unwrap_or_default(),
        table_alias: s(&t["tableAlias"]).unwrap_or_default(),
        function_descriptions: t["functionDescriptions"]
            .as_object()
            .map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect())
            .unwrap_or_default(),
    }
}

fn opt_eq(expected: &Value, actual: Option<&str>) -> bool {
    expected.as_str() == actual
}

/// One fixture item against one Rust item.
fn item_diff(expected: &Value, actual: &completion::CompletionItem) -> Option<String> {
    let mut diffs = Vec::new();
    if expected["label"].as_str() != Some(actual.label.as_str()) {
        diffs.push(format!("label {} vs {}", expected["label"], actual.label));
    }
    if expected["type"].as_str() != Some(actual.kind.as_str()) {
        diffs.push(format!("type {} vs {}", expected["type"], actual.kind.as_str()));
    }
    if (expected["boost"].as_f64().unwrap_or(f64::NAN) - actual.boost).abs() > 1e-6 {
        diffs.push(format!("boost {} vs {}", expected["boost"], actual.boost));
    }
    for (key, value) in [
        ("apply", actual.apply.as_deref()),
        ("detail", actual.detail.as_deref()),
        ("filterText", actual.filter_text.as_deref()),
        ("info", actual.info.as_deref()),
        ("dedupeKey", actual.dedupe_key.as_deref()),
        ("batchSelectionQualifier", actual.batch_selection_qualifier.as_deref()),
        ("batchSelectionMode", actual.batch_selection_mode.map(BatchSelectionMode::as_str)),
    ] {
        if !opt_eq(&expected[key], value) {
            diffs.push(format!("{key} {} vs {value:?}", expected[key]));
        }
    }
    let quote = actual.replace_closing_quote.map(String::from);
    if !opt_eq(&expected["replaceClosingQuote"], quote.as_deref()) {
        diffs.push(format!("replaceClosingQuote {} vs {quote:?}", expected["replaceClosingQuote"]));
    }
    if expected["exactMatch"].as_bool() != actual.exact_match {
        diffs.push(format!("exactMatch {} vs {:?}", expected["exactMatch"], actual.exact_match));
    }
    let insert_all = actual.insert_all_columns.as_ref().map(|i| (i.columns.clone(), i.count as u64));
    let expected_all = expected["insertAllColumns"]
        .as_object()
        .map(|o| (s(&o["columns"]).unwrap_or_default(), o["count"].as_u64().unwrap_or(0)));
    if insert_all != expected_all {
        diffs.push(format!("insertAllColumns {expected_all:?} vs {insert_all:?}"));
    }
    (!diffs.is_empty()).then(|| diffs.join("; "))
}

fn replay_items(case: &Value, history: &CompletionHistory, out: &mut Mismatches) {
    let name = case["name"].as_str().unwrap_or("?");
    let db = case["dbType"].as_str().unwrap_or("postgres");
    let sql = case["sql"].as_str().unwrap_or("");
    let cursor = case["cursor"].as_u64().unwrap_or(0) as usize;
    let settings = &case["settings"];
    let schema = schema_for(db);
    let translations = translations();
    let dialect = fixture()["dialects"][db]["dialect"].as_str().map(str::to_string);
    // `snippets: "default"` is Vue's `input.snippets ?? DEFAULT_SQL_SNIPPETS`.
    let input = ProviderInput {
        schema: &schema,
        translations: &translations,
        snippets: if settings["snippets"].is_string() { None } else { Some(&[]) },
        dialect: dialect.as_deref(),
        database_type: Some(db),
        keyword_case: KeywordCase::parse(settings["keywordCase"].as_str().unwrap_or("upper")),
        function_case: KeywordCase::parse(settings["functionCase"].as_str().unwrap_or("upper")),
        auto_alias_tables: settings["autoAliasTables"].as_bool().unwrap_or(false),
        namespaces: None,
    };
    let result = completion::complete_at(sql, cursor, &input, history);
    out.check(case["suppressed"].as_bool().unwrap_or(false) == result.suppressed, || format!("{name}: suppressed"));
    out.check(case["from"].as_u64() == Some(result.from as u64), || {
        format!("{name}: from {} vs {}", case["from"], result.from)
    });
    out.check(case["itemCount"].as_u64() == Some(result.items.len() as u64), || {
        format!("{name}: itemCount {} vs {}", case["itemCount"], result.items.len())
    });
    for (index, expected) in arr(&case["items"]).iter().enumerate() {
        let actual = result.items.get(index);
        let diff = match actual {
            Some(actual) => item_diff(expected, actual),
            None => Some("missing".to_string()),
        };
        out.check(diff.is_none(), || {
            format!("{name}: item {index} ({}): {}", expected["label"], diff.unwrap_or_default())
        });
    }
}

#[test]
fn completion_items_match_vue() {
    let mut out = Mismatches::default();
    let history = CompletionHistory::default();
    let mut replayed = 0;
    let mut has_default_snippets = false;
    for case in arr(&fixture()["items"]) {
        replayed += 1;
        has_default_snippets |= case["settings"]["snippets"].is_string();
        replay_items(case, &history, &mut out);
    }
    assert!(replayed >= 580, "only {replayed} item cases");
    assert!(has_default_snippets, "the default-snippet variants (98) are replayed too");
    out.finish("items");
}

#[test]
fn history_boost_matches_vue() {
    let mut out = Mismatches::default();
    for case in arr(&fixture()["historyBoost"]) {
        let mut history = CompletionHistory::default();
        for accept in arr(&case["accepts"]) {
            history.record_selection(accept[0].as_str().unwrap_or(""), accept[1].as_str().unwrap_or(""));
        }
        for boost in arr(&case["boosts"]) {
            let actual = history.boost(boost["label"].as_str().unwrap_or(""), boost["type"].as_str().unwrap_or(""));
            out.check(boost["boost"].as_f64() == Some(actual), || {
                format!("{}: {} boost {} vs {actual}", case["name"], boost["label"], boost["boost"])
            });
        }
        out.check(case["size"].as_u64() == Some(history.len() as u64), || format!("{}: size", case["name"]));
    }
    for case in arr(&fixture()["historyOrder"]) {
        let mut history = CompletionHistory::default();
        for accept in arr(&case["accepts"]) {
            history.record_selection(accept[0].as_str().unwrap_or(""), accept[1].as_str().unwrap_or(""));
        }
        replay_items(case, &history, &mut out);
    }
    out.finish("history");
}

fn sequence_view(context: Option<context::SequenceLiteralContext>) -> Value {
    match context {
        None => Value::Null,
        Some(c) => {
            let mut map = serde_json::Map::new();
            map.insert("from".into(), c.from.into());
            map.insert("prefix".into(), c.prefix.into());
            if let Some(schema) = c.schema {
                map.insert("schema".into(), schema.into());
            }
            map.insert("schemaQuoted".into(), c.schema_quoted.into());
            map.insert("nameQuoted".into(), c.name_quoted.into());
            map.insert("nameQuoteClosed".into(), c.name_quote_closed.into());
            Value::Object(map)
        }
    }
}

#[test]
fn auto_open_and_suppression_match_vue() {
    let mut out = Mismatches::default();
    for case in arr(&fixture()["autoOpen"]) {
        let name = case["name"].as_str().unwrap_or("?");
        let db = case["dbType"].as_str();
        let sql = case["sql"].as_str().unwrap_or("");
        let cursor = case["cursor"].as_u64().unwrap_or(0) as usize;
        let suppressed = context::is_suppressed(sql, cursor, db, None);
        out.check(case["suppressed"].as_bool() == Some(suppressed), || format!("{name}: suppressed"));
        out.check(case["stringLiteral"].as_bool() == Some(context::is_string_literal(sql, cursor, db)), || {
            format!("{name}: stringLiteral")
        });
        out.check(case["comment"].as_bool() == Some(context::is_comment(sql, cursor, db)), || {
            format!("{name}: comment")
        });
        let sequence = sequence_view(context::sequence_literal_context(sql, cursor, db));
        out.check(case["sequenceLiteral"] == sequence, || {
            format!("{name}: sequence {} vs {sequence}", case["sequenceLiteral"])
        });
        let use_database = trigger::sqlserver_use_database(sql, cursor, db);
        let expected_use = case["useDatabase"]
            .as_object()
            .map(|o| (o["from"].as_u64().unwrap_or(0) as usize, s(&o["prefix"]).unwrap_or_default()));
        out.check(expected_use == use_database, || format!("{name}: useDatabase {expected_use:?} vs {use_database:?}"));
        let facts = trigger::trigger_facts(sql, cursor, db);
        let f = &case["facts"];
        out.check(f["hasIdentifierPrefix"].as_bool() == Some(facts.has_identifier_prefix), || {
            format!("{name}: hasIdentifierPrefix")
        });
        out.check(f["qualifierTriggered"].as_bool() == Some(facts.qualifier_triggered), || {
            format!("{name}: qualifierTriggered")
        });
        out.check(f["useDatabasePrefix"].as_str() == facts.use_database_prefix.as_deref(), || {
            format!("{name}: useDatabasePrefix")
        });
        out.check(case["shouldAutoOpen"].as_bool() == facts.positional_eligible, || {
            format!("{name}: shouldAutoOpen {} vs {:?}", case["shouldAutoOpen"], facts.positional_eligible)
        });
        let database_type = db.and_then(completion::parse_database_type);
        for mode in [TriggerMode::Manual, TriggerMode::RequirePrefix, TriggerMode::Positional] {
            let actual = trigger::should_auto_open(sql, cursor, "", mode, database_type);
            out.check(case["trigger"][mode.as_str()].as_bool() == Some(actual), || {
                format!("{name}: trigger {}", mode.as_str())
            });
        }
        let sequence_present = !case["sequenceLiteral"].is_null();
        out.check(case["explicitAllowed"].as_bool() == Some(!(suppressed && !sequence_present)), || {
            format!("{name}: explicitAllowed")
        });
    }
    for case in arr(&fixture()["triggerPolicy"]) {
        let f = &case["facts"];
        let facts = trigger::TriggerFacts {
            origin: if f["origin"] == "explicit" {
                trigger::TriggerOrigin::Explicit
            } else {
                trigger::TriggerOrigin::Typing
            },
            has_identifier_prefix: f["hasIdentifierPrefix"].as_bool().unwrap_or(false),
            qualifier_triggered: f["qualifierTriggered"].as_bool().unwrap_or(false),
            use_database_prefix: s(&f["useDatabasePrefix"]),
            positional_eligible: f["positionalEligible"].as_bool(),
        };
        let mode = TriggerMode::normalize(case["mode"].as_str());
        out.check(case["allow"].as_bool() == Some(trigger::should_allow_trigger(mode, &facts)), || {
            format!("policy {case}")
        });
    }
    for case in arr(&fixture()["normalizeTriggerMode"]) {
        out.check(case["mode"].as_str() == Some(TriggerMode::normalize(case["value"].as_str()).as_str()), || {
            format!("normalize {case}")
        });
    }
    for case in arr(&fixture()["triggerOrigins"]) {
        let active = match case["active"].as_str() {
            Some("typing") => Some(trigger::TriggerOrigin::Typing),
            Some("explicit") => Some(trigger::TriggerOrigin::Explicit),
            _ => None,
        };
        let origin = if case["fn"] == "originForTypedSqlCompletionStart" {
            trigger::origin_for_typed_start(active)
        } else {
            trigger::origin_for_provider(active, case["explicit"].as_bool().unwrap_or(false))
        };
        let name = if origin == trigger::TriggerOrigin::Explicit { "explicit" } else { "typing" };
        out.check(case["origin"].as_str() == Some(name), || format!("origin {case}"));
    }
    out.finish("autoOpen");
}

#[test]
fn select_star_expansion_matches_vue() {
    let mut out = Mismatches::default();
    for case in arr(&fixture()["selectStar"]) {
        let name = case["name"].as_str().unwrap_or("?");
        let db = case["dbType"].as_str().unwrap_or("postgres");
        let sql = case["sql"].as_str().unwrap_or("");
        let cursor = case["cursor"].as_u64().unwrap_or(0) as usize + 1;
        let schema = schema_for(db);
        let actual = star::select_star_expansion_for(sql, cursor, &schema, Some(db));
        match case["expansion"].as_str() {
            None => out.check(actual.is_none(), || format!("{name}: expected no expansion, got {actual:?}")),
            Some(expansion) => {
                let target = &case["target"];
                let ok = actual.as_ref().is_some_and(|(range, text, keys)| {
                    text == expansion
                        && target["from"].as_u64() == Some(range.start as u64)
                        && target["to"].as_u64() == Some(range.end as u64)
                        && arr(&target["columnKeys"])
                            .iter()
                            .filter_map(Value::as_str)
                            .eq(keys.iter().map(String::as_str))
                });
                out.check(ok, || format!("{name}: {expansion} vs {actual:?}"));
            }
        }
    }
    out.finish("selectStar");
}

fn condition_columns(raw: &Value) -> Vec<ConditionColumn> {
    arr(raw)
        .iter()
        .map(|c| match c.as_str() {
            Some(name) => ConditionColumn { name: name.to_string(), ..Default::default() },
            None => ConditionColumn {
                name: s(&c["name"]).unwrap_or_default(),
                insert_text: s(&c["insertText"]),
                comment: s(&c["comment"]),
            },
        })
        .collect()
}

#[test]
fn condition_completion_matches_vue() {
    let mut out = Mismatches::default();
    for case in arr(&fixture()["condition"]) {
        let name = case["name"].as_str().unwrap_or("?");
        let mode = if case["kind"] == "where" { ConditionMode::Where } else { ConditionMode::OrderBy };
        let value = case["value"].as_str().unwrap_or("");
        let cursor = case["cursor"].as_u64().unwrap_or(0) as usize;
        let quote = case["identifierQuote"].as_str();
        let columns = condition_columns(&case["columns"]);
        let (suggestions, range, highlighted) =
            condition_editor::suggest(mode, value, (cursor, cursor), quote, &columns, 8);
        let actual: Vec<Value> = suggestions
            .iter()
            .map(|s| {
                let mut map = serde_json::Map::new();
                map.insert("value".into(), s.value.clone().into());
                map.insert(
                    "kind".into(),
                    match s.kind {
                        SuggestionKind::Column => "column",
                        SuggestionKind::Keyword => "keyword",
                        SuggestionKind::History => "history",
                    }
                    .into(),
                );
                if let Some(insert) = &s.insert_text {
                    map.insert("insertText".into(), insert.clone().into());
                }
                if let Some(comment) = &s.comment {
                    map.insert("comment".into(), comment.clone().into());
                }
                Value::Object(map)
            })
            .collect();
        out.check(case["suggestions"].as_array() == Some(&actual), || {
            format!("{name}: suggestions {} vs {actual:?}", case["suggestions"])
        });
        let expected_range = case["replacementRange"]
            .as_object()
            .map(|r| (r["from"].as_u64().unwrap_or(0) as usize, r["to"].as_u64().unwrap_or(0) as usize));
        out.check(expected_range == range, || format!("{name}: range {expected_range:?} vs {range:?}"));
        let expected_highlight = case["highlightedIndex"].as_i64().filter(|i| *i >= 0).map(|i| i as usize);
        out.check(expected_highlight == highlighted, || format!("{name}: highlighted"));
        if case["accepted"].as_bool() == Some(true) {
            let accepted = range.zip(suggestions.first()).and_then(|(range, first)| {
                condition_editor::accept(mode, value, (cursor, cursor), quote, range, first)
            });
            let expected =
                (s(&case["acceptedValue"]).unwrap_or_default(), case["acceptedCaret"].as_u64().unwrap_or(0) as usize);
            out.check(accepted.as_ref() == Some(&expected), || {
                format!("{name}: accepted {expected:?} vs {accepted:?}")
            });
        }
    }
    for case in arr(&fixture()["conditionHighlight"]) {
        let actual: Vec<(String, String)> = condition_editor::highlight_tokens(case["text"].as_str().unwrap_or(""))
            .into_iter()
            .map(|(kind, text)| {
                let kind = match kind {
                    ConditionTokenType::Keyword => "keyword",
                    ConditionTokenType::Field => "field",
                    ConditionTokenType::Value => "value",
                    ConditionTokenType::Plain => "plain",
                };
                (kind.to_string(), text)
            })
            .collect();
        let expected: Vec<(String, String)> = arr(&case["tokens"])
            .iter()
            .map(|t| (s(&t["type"]).unwrap_or_default(), s(&t["text"]).unwrap_or_default()))
            .collect();
        out.check(actual == expected, || format!("highlight {}: {actual:?}", case["text"]));
    }
    for case in arr(&fixture()["conditionQuote"]) {
        let quote = case["quote"].as_str().and_then(|q| q.chars().next()).unwrap_or('\'');
        let (value, start, end) = condition_editor::complete_quote(
            case["value"].as_str().unwrap_or(""),
            case["selectionStart"].as_u64().unwrap_or(0) as usize,
            case["selectionEnd"].as_u64().unwrap_or(0) as usize,
            quote,
        );
        let r = &case["result"];
        out.check(
            r["value"].as_str() == Some(value.as_str())
                && r["selectionStart"].as_u64() == Some(start as u64)
                && r["selectionEnd"].as_u64() == Some(end as u64),
            || format!("quote {case}: {value:?} {start} {end}"),
        );
    }
    for case in arr(&fixture()["conditionColumns"]) {
        let db = case["dbType"].as_str();
        let options = condition_editor::column_options(&condition_columns(&case["input"]), db);
        for (expected, actual) in arr(&case["options"]).iter().zip(&options) {
            out.check(
                expected["name"].as_str() == Some(actual.name.as_str())
                    && opt_eq(&expected["insertText"], actual.insert_text.as_deref())
                    && opt_eq(&expected["comment"], actual.comment.as_deref()),
                || format!("columns {db:?}: {expected} vs {actual:?}"),
            );
        }
        out.check(case["identifierQuote"].as_str() == condition_editor::identifier_quote(db, None).as_deref(), || {
            format!("quote {db:?}")
        });
        out.check(
            case["identifierQuoteRuntime"].as_str() == condition_editor::identifier_quote(db, Some("`")).as_deref(),
            || format!("runtime quote {db:?}"),
        );
    }
    out.finish("condition");
}

fn mode_of(value: &Value) -> BatchSelectionMode {
    if value == "insert" {
        BatchSelectionMode::Insert
    } else {
        BatchSelectionMode::Select
    }
}

fn first_char(value: &Value) -> Option<char> {
    value.as_str().and_then(|s| s.chars().next())
}

#[test]
fn batch_column_selection_matches_vue() {
    let b = &fixture()["batchColumnSelection"];
    let mut out = Mismatches::default();
    for case in arr(&b["columnList"]) {
        let candidates: Vec<String> = arr(&case["candidates"]).iter().filter_map(s).collect();
        let list = batch::column_list(&candidates, mode_of(&case["mode"]), case["qualifier"].as_str());
        out.check(case["list"].as_str() == Some(list.as_str()), || format!("columnList {case}: {list}"));
    }
    for case in arr(&b["shouldResolve"]) {
        let actual = batch::should_resolve(
            case["suggestColumns"].as_bool().unwrap_or(false),
            case["hasReferencedTables"].as_bool().unwrap_or(false),
            case["prefix"].as_str().unwrap_or(""),
            case["typedActivation"].as_bool().unwrap_or(false),
            case["selectListColumnContext"].as_bool().unwrap_or(false),
        );
        out.check(case["resolve"].as_bool() == Some(actual), || format!("shouldResolve {case}"));
    }
    for case in arr(&b["replaceTo"]) {
        let actual = batch::replace_to(
            case["to"].as_u64().unwrap_or(0) as usize,
            mode_of(&case["mode"]),
            first_char(&case["nextCharacter"]),
            first_char(&case["replaceClosingQuote"]),
        );
        out.check(case["result"].as_u64() == Some(actual as u64), || format!("replaceTo {case}: {actual}"));
    }
    for case in arr(&b["identifierEnd"]) {
        let text: Vec<char> = case["text"].as_str().unwrap_or("").chars().collect();
        let actual = batch::insert_column_identifier_end(
            &text,
            case["from"].as_u64().unwrap_or(0) as usize,
            case["to"].as_u64().unwrap_or(0) as usize,
        );
        out.check(case["end"].as_u64() == Some(actual as u64), || format!("identifierEnd {case}: {actual}"));
    }
    for case in arr(&b["insertReplacement"]) {
        let (replace_to, insert) = batch::insert_replacement(
            case["document"].as_str().unwrap_or(""),
            case["from"].as_u64().unwrap_or(0) as usize,
            case["to"].as_u64().unwrap_or(0) as usize,
            case["columns"].as_str().unwrap_or(""),
            case["valuesKeyword"].as_str().unwrap_or("VALUES"),
            case["valueCount"].as_u64().unwrap_or(0) as usize,
        );
        let r = &case["result"];
        out.check(
            r["replaceTo"].as_u64() == Some(replace_to as u64) && r["insert"].as_str() == Some(insert.as_str()),
            || format!("insertReplacement {case}: {replace_to} {insert}"),
        );
    }
    for case in arr(&b["active"]) {
        out.check(case["active"].as_bool() == Some(batch::is_active(case["status"].as_str())), || {
            format!("active {case}")
        });
    }
    out.finish("batchColumnSelection");
}

#[test]
fn helpers_match_vue() {
    let f = fixture();
    let mut out = Mismatches::default();
    for case in arr(&f["identifierSearch"]) {
        let (candidate, query) = (case["candidate"].as_str().unwrap_or(""), case["query"].as_str().unwrap_or(""));
        let score = ranking::identifier_match_score(candidate, query);
        out.check((case["score"].as_f64().unwrap_or(f64::NAN) - score).abs() < 1e-6, || {
            format!("identifierSearch {candidate}/{query}: {} vs {score}", case["score"])
        });
        out.check(case["matches"].as_bool() == Some(ranking::matches_identifier_search(candidate, query)), || {
            format!("matches {candidate}/{query}")
        });
    }
    for case in arr(&f["pinyin"]) {
        if let Some(text) = case["text"].as_str() {
            out.check(case["containsHan"].as_bool() == Some(ranking::contains_han(text)), || {
                format!("containsHan {text}")
            });
            let letters = ranking::pinyin_first_letters(text);
            out.check(case["firstLetters"].as_str() == Some(letters.as_str()), || {
                format!("firstLetters {text}: {letters}")
            });
        } else {
            let (candidate, query) = (case["candidate"].as_str().unwrap_or(""), case["query"].as_str().unwrap_or(""));
            out.check(
                case["matchesInitials"].as_bool() == Some(ranking::matches_pinyin_initials(candidate, query)),
                || format!("matchesInitials {candidate}/{query}"),
            );
            let span = ranking::ordered_subsequence_span(candidate, query);
            let expected = case["span"]
                .as_object()
                .map(|o| (o["first"].as_u64().unwrap_or(0) as usize, o["span"].as_u64().unwrap_or(0) as usize));
            out.check(expected == span, || format!("span {candidate}/{query}: {expected:?} vs {span:?}"));
            out.check(
                case["score"].as_i64() == Some(i64::from(ranking::pinyin_aware_match_score(candidate, query))),
                || format!("pinyin score {candidate}/{query}"),
            );
        }
    }
    for case in arr(&f["presentation"]) {
        let (label, display, sort) =
            presentation::label_presentation(case["label"].as_str().unwrap_or(""), case["filterText"].as_str());
        let p = &case["presentation"];
        out.check(
            p["label"].as_str() == Some(label.as_str())
                && opt_eq(&p["displayLabel"], display.as_deref())
                && opt_eq(&p["sortText"], sort.as_deref()),
            || format!("presentation {case}"),
        );
    }
    for case in arr(&f["presentationSort"]) {
        let sort_columns = case["sortColumnsAlphabetically"].as_bool().unwrap_or(false);
        let mut items: Vec<&Value> = arr(&case["input"]).iter().collect();
        items.sort_by(|a, b| {
            presentation::compare_completions(
                (a["label"].as_str().unwrap_or(""), a["sortText"].as_str(), a["type"].as_str()),
                (b["label"].as_str().unwrap_or(""), b["sortText"].as_str(), b["type"].as_str()),
                sort_columns,
            )
        });
        let labels: Vec<&str> = items.iter().filter_map(|i| i["label"].as_str()).collect();
        out.check(arr(&case["sorted"]).iter().filter_map(Value::as_str).eq(labels.iter().copied()), || {
            format!("sort {sort_columns}: {labels:?}")
        });
    }
    for case in arr(&f["insertion"]) {
        let actual = presentation::append_completion_space(
            case["insertText"].as_str().unwrap_or(""),
            case["enabled"].as_bool().unwrap_or(false),
            case["itemType"].as_str().unwrap_or(""),
            first_char(&case["nextCharacter"]),
        );
        out.check(case["result"].as_str() == Some(actual.as_str()), || format!("insertion {case}: {actual:?}"));
    }
    for case in arr(&f["chainAfterAccept"]) {
        let kind = case["item"]["type"].as_str().and_then(ItemKind::parse).unwrap_or(ItemKind::Text);
        let chain = case["item"]["type"].is_string()
            && presentation::should_chain_after_accept(kind, case["item"]["apply"].as_str());
        out.check(case["chain"].as_bool() == Some(chain), || format!("chain {case}"));
    }
    for case in arr(&f["quoteIdentifier"]) {
        let dialect = case["dialect"].as_str().and_then(quoting::ApplyDialect::parse);
        let quoted = quoting::quote_sql_identifier(case["identifier"].as_str().unwrap_or(""), dialect);
        out.check(case["quoted"].as_str() == Some(quoted.as_str()), || format!("quote {case}: {quoted}"));
    }
    for case in arr(&f["cteDefinitions"]) {
        let actual = context::extract_cte_definitions(case["sql"].as_str().unwrap_or(""));
        let expected: Vec<(String, Vec<String>)> = arr(&case["ctes"])
            .iter()
            .map(|c| (s(&c["name"]).unwrap_or_default(), arr(&c["columns"]).iter().filter_map(s).collect()))
            .collect();
        out.check(actual == expected, || format!("cte {}: {actual:?}", case["sql"]));
    }
    for case in arr(&f["validFor"]) {
        out.check(case["validFor"].is_null(), || format!("validFor {case}"));
    }
    out.finish("helpers");
}

#[test]
fn tokens_and_statement_windows_match_vue() {
    let f = fixture();
    let mut out = Mismatches::default();
    for case in arr(&f["tokens"]) {
        let sql = case["sql"].as_str().unwrap_or("");
        let dialect = case["dialectId"].as_str().unwrap_or("mysql");
        let toks = tokens::tokenize(sql, dialect, tokens::TokenizeOptions::default());
        let actual: Vec<Value> = toks
            .iter()
            .map(|t| {
                let mut map = serde_json::Map::new();
                map.insert("depth".into(), t.depth.into());
                map.insert("kind".into(), t.kind.as_str().into());
                map.insert("normalized".into(), t.normalized.clone().into());
                map.insert("span".into(), serde_json::json!({ "start": t.span.start, "end": t.span.end }));
                map.insert("text".into(), t.text.clone().into());
                if let Some(quote) = &t.quote {
                    map.insert("quote".into(), quote.clone().into());
                }
                if let Some(closed) = t.closed {
                    map.insert("closed".into(), closed.into());
                }
                Value::Object(map)
            })
            .collect();
        out.check(case["tokens"].as_array() == Some(&actual), || format!("tokens {dialect} {sql:?}"));
        for statement in arr(&case["statements"]) {
            let cursor = statement["cursor"].as_u64().unwrap_or(0) as usize;
            let span = tokens::find_active_statement_span(sql, &toks, cursor);
            out.check(
                statement["span"]["start"].as_u64() == Some(span.start as u64)
                    && statement["span"]["end"].as_u64() == Some(span.end as u64),
                || format!("span {dialect} {sql:?} @{cursor}"),
            );
            out.check(statement["suppressed"].as_bool() == Some(tokens::is_suppressed_context(&toks, cursor)), || {
                format!("suppressed {dialect} {sql:?} @{cursor}")
            });
        }
    }
    for case in arr(&f["statementWindow"]) {
        let sql = case["sql"].as_str().unwrap_or("");
        let cursor = case["cursor"].as_u64().unwrap_or(0) as usize;
        let window = tokens::resolve_statement_window(sql, cursor, case["dbType"].as_str().unwrap_or("mysql"));
        let w = &case["withoutState"];
        out.check(w["from"].as_u64() == Some(window.from as u64) && w["to"].as_u64() == Some(window.to as u64), || {
            format!("window {sql:?} @{cursor}: {window:?}")
        });
    }
    for case in arr(&f["tableNameSpans"]) {
        let spans = semantic::table_name_spans(case["sql"].as_str().unwrap_or(""), tokens::POSTGRES);
        let expected: Vec<(u64, u64)> = arr(&case["spans"])
            .iter()
            .map(|s| (s["start"].as_u64().unwrap_or(0), s["end"].as_u64().unwrap_or(0)))
            .collect();
        out.check(spans.iter().map(|s| (s.start as u64, s.end as u64)).eq(expected.iter().copied()), || {
            format!("tableNameSpans {}", case["sql"])
        });
    }
    out.finish("tokens");
}

#[test]
fn completion_uses_statement_window() {
    // 5,000 statements: the completion context reads the statement at the caret only.
    let sql = "SELECT id FROM orders;\n".repeat(5_000) + "SELECT * FROM cu";
    let cursor = sql.len();
    let ctx = context::get_context(&sql, cursor, Some("postgres"), Some("postgres"));
    assert_eq!(ctx.prefix, "cu");
    assert_eq!(ctx.referenced_tables.len(), 1, "{:?}", ctx.referenced_tables);
    let window = tokens::resolve_statement_window(&sql, cursor, "postgres");
    assert_eq!(&sql[window.from..window.to], "SELECT * FROM cu");
    let schema = schema_for("postgres");
    let translations = Translations::english();
    let input = ProviderInput {
        schema: &schema,
        translations: &translations,
        snippets: Some(&[]),
        dialect: Some("postgres"),
        database_type: Some("postgres"),
        keyword_case: KeywordCase::Upper,
        function_case: KeywordCase::Upper,
        auto_alias_tables: false,
        namespaces: None,
    };
    let result = completion::complete_at(&sql, cursor, &input, &CompletionHistory::default());
    assert_eq!(result.items.first().map(|i| i.label.as_str()), Some("customers"));
}

fn snippet_of(value: &Value) -> Snippet {
    Snippet {
        id: s(&value["id"]).unwrap_or_default(),
        prefix: s(&value["prefix"]).unwrap_or_default(),
        label: s(&value["label"]).unwrap_or_default(),
        body: s(&value["body"]).unwrap_or_default(),
        // Vue's `enabled?: boolean`: only an explicit false disables.
        enabled: value["enabled"].as_bool() != Some(false),
    }
}

fn snippets_of(value: &Value) -> Vec<Snippet> {
    arr(value).iter().map(snippet_of).collect()
}

/// `DEFAULT_SQL_SNIPPETS`, the Manticore additions, `resolveSqlSnippetBodyForDatabase` for every
/// snippet and database type, and `buildSnippetItemsForTest` (800 cases).
#[test]
fn snippets_match_vue() {
    let fixture = &fixture()["snippets"];
    let mut out = Mismatches::default();
    out.check(snippets::default_snippets() == snippets_of(&fixture["defaults"]), || "default snippets".into());
    out.check(snippets::manticore_snippets() == snippets_of(&fixture["manticore"]), || "manticore snippets".into());

    let all: Vec<Snippet> = snippets::default_snippets().into_iter().chain(snippets::manticore_snippets()).collect();
    let mut bodies = 0;
    for case in arr(&fixture["bodies"]) {
        let id = case["id"].as_str().unwrap_or("");
        let Some(mut snippet) = all.iter().find(|s| s.id == id).cloned() else {
            out.check(false, || format!("unknown snippet {id}"));
            continue;
        };
        if let Some(body) = case["customBody"].as_str() {
            snippet.body = body.to_string();
        }
        let actual = snippets::resolve_snippet_body(&snippet, case["dbType"].as_str());
        out.check(case["body"].as_str() == Some(actual.as_str()), || {
            format!("{id} / {}: body {} vs {actual:?}", case["dbType"], case["body"])
        });
        bodies += 1;
    }
    assert!(bodies >= 1299, "only {bodies} body cases");

    let custom = snippets_of(&fixture["custom"]);
    let mut items = 0;
    for case in arr(&fixture["items"]) {
        let db = case["dbType"].as_str();
        let list: Vec<Snippet> = if case["snippets"] == "custom" {
            custom.clone()
        } else if db == Some("manticoresearch") {
            all.clone()
        } else {
            snippets::default_snippets()
        };
        let prefix = case["prefix"].as_str().unwrap_or("");
        let case_kind = KeywordCase::parse(case["keywordCase"].as_str().unwrap_or("preserve"));
        let actual = completion::items::snippet_items(prefix, &list, case_kind, db);
        let name = format!("{} / {} / {} / {}", case["snippets"], prefix, case["keywordCase"], case["dbType"]);
        let expected = arr(&case["items"]);
        out.check(expected.len() == actual.len(), || format!("{name}: {} items vs {}", expected.len(), actual.len()));
        for (index, (want, got)) in expected.iter().zip(&actual).enumerate() {
            let diff = item_diff(want, got);
            out.check(diff.is_none(), || {
                format!("{name}: item {index} ({}): {}", want["label"], diff.unwrap_or_default())
            });
        }
        items += 1;
    }
    assert_eq!(items, 800);
    out.finish("snippets");
}

/// CodeMirror's `snippet()` then `nextSnippetField` / `prevSnippetField` (42 cases).
#[test]
fn tab_stops_match_codemirror() {
    let mut out = Mismatches::default();
    let mut replayed = 0;
    for case in arr(&fixture()["tabStops"]) {
        let body = case["body"].as_str().unwrap_or("");
        let doc = case["doc"].as_str().unwrap_or("");
        let from = case["from"].as_u64().unwrap_or(0) as usize;
        let to = case["to"].as_u64().unwrap_or(0) as usize;
        let name = format!("{body:?} at {from}..{to} in {doc:?}");
        let expansion = snippet_session::expand(doc, from, body, "  ");
        let after = format!("{}{}{}", &doc[..from], expansion.text, &doc[to..]);
        let steps = arr(&case["steps"]);
        let first_range = |step: &Value| {
            step["selection"]
                .as_array()
                .and_then(|ranges| ranges.first())
                .map(|r| (r[0].as_u64().unwrap_or(0) as usize)..(r[1].as_u64().unwrap_or(0) as usize))
        };
        out.check(steps[0]["doc"].as_str() == Some(after.as_str()), || format!("{name}: doc"));
        if expansion.selection.is_some() {
            out.check(first_range(&steps[0]) == expansion.selection, || {
                format!("{name}: first selection {:?} vs {:?}", steps[0]["selection"], expansion.selection)
            });
        } else {
            // CodeMirror leaves the selection alone for a template without fields; the editor
            // puts the caret after the inserted text.
            out.check(steps.len() == 1, || format!("{name}: steps without fields"));
        }
        let mut session = expansion.session;
        for (index, step) in steps.iter().enumerate().skip(1) {
            let moved = session.as_mut().and_then(|s| s.next());
            out.check(moved == first_range(step), || {
                format!("{name}: Tab {index}: {moved:?} vs {:?}", step["selection"])
            });
        }
        // Tab declines after the last step (the session ended on the last field).
        let declined = session.as_mut().is_none_or(|s| s.next().is_none());
        out.check(declined, || format!("{name}: Tab after the last step"));
        let mut back = Vec::new();
        while let Some(range) = session.as_mut().and_then(|s| s.prev()) {
            back.push(range);
            if back.len() == 8 {
                break;
            }
        }
        let expected_back: Vec<_> = arr(&case["shiftTab"]).iter().filter_map(first_range).collect();
        out.check(back == expected_back, || format!("{name}: Shift+Tab {back:?} vs {expected_back:?}"));
        replayed += 1;
    }
    assert_eq!(replayed, 42);
    out.finish("tab stops");
}
