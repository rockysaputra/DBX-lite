//! Replays the P2.8 Task 7c keys of `tests/fixtures/completion-parity.json`
//! (`scripts/gpui/completion-parity.mjs`): the semantic model, alias highlights, diagnostics and
//! intention actions, against `dbx_gpui::sql::{semantic, intentions}`.
//!
//! Fixture offsets are UTF-16 units and the port's are bytes: a case whose SQL is not ASCII is
//! skipped (none of the generated cases is).

use dbx_core::sql_analysis::SqlTextSpan;
use dbx_gpui::sql::intentions::{
    build_expand_wildcard_replacement, intention_actions, prepare_expand_wildcard_context, IntentionContext,
};
use dbx_gpui::sql::semantic::{self, aliases, diagnostics, syntax, ClauseSpans, Model, Projection, RowSource};
use dbx_gpui::sql::tokens::Span;
use serde_json::{json, Map, Value};

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| serde_json::from_str(include_str!("fixtures/completion-parity.json")).expect("valid fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn uint(value: &Value) -> usize {
    value.as_u64().unwrap_or(0) as usize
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

fn span(span: Span) -> Value {
    json!({ "start": span.start, "end": span.end })
}

fn opt<T: Into<Value>>(map: &mut Map<String, Value>, key: &str, value: Option<T>) {
    if let Some(value) = value {
        map.insert(key.into(), value.into());
    }
}

/// A row source as Vue serializes it (undefined fields left out; `unresolved` is not ported).
fn row_source(source: &RowSource) -> Value {
    let mut map = Map::new();
    map.insert("id".into(), source.id.clone().into());
    map.insert("kind".into(), source.kind.as_str().into());
    map.insert("name".into(), source.name.clone().into());
    map.insert("qualifierParts".into(), json!(source.qualifier_parts));
    map.insert("sourceSpan".into(), span(source.source_span));
    opt(&mut map, "alias", source.alias.clone());
    opt(&mut map, "aliasSpan", source.alias_span.map(span));
    opt(&mut map, "columns", source.columns.clone());
    opt(&mut map, "columnAliases", source.column_aliases.clone());
    if let Some(name) = &source.qualified_name {
        let parts: Vec<Value> = name
            .parts
            .iter()
            .map(|part| {
                let mut part_map = Map::new();
                part_map.insert("raw".into(), part.raw.clone().into());
                part_map.insert("name".into(), part.name.clone().into());
                part_map.insert("span".into(), span(part.span));
                opt(&mut part_map, "quote", part.quote.clone());
                Value::Object(part_map)
            })
            .collect();
        map.insert("qualifiedName".into(), json!({ "parts": parts, "span": span(name.span) }));
    }
    if let Some(target) = &source.metadata_target {
        let mut target_map = Map::new();
        opt(&mut target_map, "database", target.database.clone());
        opt(&mut target_map, "schema", target.schema.clone());
        opt(&mut target_map, "table", target.table.clone());
        map.insert("metadataTarget".into(), Value::Object(target_map));
    }
    Value::Object(map)
}

/// Vue's row source without the fields the port does not carry.
fn vue_row_source(value: &Value) -> Value {
    let mut value = value.clone();
    if let Some(map) = value.as_object_mut() {
        map.remove("unresolved");
        if let Some(target) = map.get_mut("metadataTarget").and_then(Value::as_object_mut) {
            target.remove("packageName");
        }
    }
    value
}

fn projection(projection: &Projection) -> Value {
    let mut map = Map::new();
    map.insert("name".into(), projection.name.clone().into());
    map.insert("span".into(), span(projection.span));
    opt(&mut map, "alias", projection.alias.clone());
    opt(&mut map, "aliasSpan", projection.alias_span.map(span));
    Value::Object(map)
}

fn vue_projection(value: &Value) -> Value {
    let mut value = value.clone();
    if let Some(map) = value.as_object_mut() {
        map.remove("sourceExpression");
    }
    value
}

fn clause_spans(spans: &ClauseSpans) -> Value {
    let mut map = Map::new();
    for (key, value) in [
        ("select", spans.select),
        ("from", spans.from),
        ("where", spans.where_),
        ("groupBy", spans.group_by),
        ("having", spans.having),
        ("orderBy", spans.order_by),
        ("limit", spans.limit),
        ("updateSet", spans.update_set),
    ] {
        opt(&mut map, key, value.map(span));
    }
    Value::Object(map)
}

fn intent(model: &Model) -> Value {
    let intent = &model.cursor_intent;
    let mut map = Map::new();
    map.insert("kind".into(), intent.kind.as_str().into());
    map.insert("prefix".into(), intent.prefix.clone().into());
    map.insert("replacementRange".into(), span(intent.replacement_range));
    map.insert("qualifierParts".into(), json!(intent.qualifier_parts));
    map.insert("confidence".into(), intent.confidence.as_str().into());
    opt(&mut map, "targetSourceId", intent.target_source_id.clone());
    Value::Object(map)
}

fn vue_intent(value: &Value) -> Value {
    let mut value = value.clone();
    if let Some(map) = value.as_object_mut() {
        map.remove("expectedObjectKinds");
        map.remove("fallbackReason");
    }
    value
}

#[test]
fn semantic_model_matches_vue() {
    let mut out = Mismatches::default();
    for case in arr(&fixture()["semanticModel"]) {
        let sql = case["sql"].as_str().unwrap_or("");
        if !sql.is_ascii() {
            continue;
        }
        let name = case["name"].as_str().unwrap_or("");
        let db = case["dbType"].as_str();
        let model = semantic::build_model(sql, uint(&case["cursor"]), db, None);
        let vue = &case["model"];
        out.check(
            vue["statement"]["kind"].as_str() == Some(model.statement.kind.as_str())
                && vue["statement"]["span"] == span(model.statement.span),
            || format!("{name}: statement {:?}", model.statement),
        );
        let sources: Vec<Value> = model.row_sources.iter().map(row_source).collect();
        let expected: Vec<Value> = arr(&vue["rowSources"]).iter().map(vue_row_source).collect();
        out.check(sources == expected, || format!("{name}: rowSources\n  rust {sources:?}\n  vue  {expected:?}"));
        let projections: Vec<Value> = model.projections.iter().map(projection).collect();
        let expected: Vec<Value> = arr(&vue["projections"]).iter().map(vue_projection).collect();
        out.check(projections == expected, || format!("{name}: projections {projections:?} vs {expected:?}"));
        let actual = intent(&model);
        let expected = vue_intent(&vue["cursorIntent"]);
        out.check(actual == expected, || format!("{name}: cursorIntent {actual} vs {expected}"));
        let scope = &vue["scopes"][0];
        let spans = clause_spans(&model.clause_spans);
        out.check(scope["clauseSpans"] == spans, || format!("{name}: clauseSpans {spans} vs {}", scope["clauseSpans"]));
        out.check(arr(&vue["scopes"]).len() == 1 && scope["span"] == span(model.statement.span), || {
            format!("{name}: one root scope over the statement")
        });
    }
    out.finish("semanticModel");
}

#[test]
fn alias_highlights_match_vue() {
    let mut out = Mismatches::default();
    for case in arr(&fixture()["aliasHighlights"]) {
        let sql = case["sql"].as_str().unwrap_or("");
        if !sql.is_ascii() {
            continue;
        }
        let db = case["dbType"].as_str();
        let groups: Vec<Value> = aliases::alias_highlight_groups(sql, db, None)
            .iter()
            .map(|group| {
                json!({
                    "declaration": span(group.declaration),
                    "qualifiers": group.qualifiers.iter().copied().map(span).collect::<Vec<_>>(),
                    "references": group.references.iter().copied().map(span).collect::<Vec<_>>(),
                })
            })
            .collect();
        out.check(case["groups"].as_array() == Some(&groups), || {
            format!("{db:?} {sql:?}\n  rust {groups:?}\n  vue  {}", case["groups"])
        });
    }
    out.finish("aliasHighlights");
}

fn text_span(span: &SqlTextSpan) -> Value {
    json!({
        "start_line": span.start_line,
        "start_column": span.start_column,
        "end_line": span.end_line,
        "end_column": span.end_column,
    })
}

fn diagnostic(diagnostic: &diagnostics::Diagnostic) -> Value {
    json!({
        "message": diagnostic.message,
        "severity": diagnostic.severity.as_str(),
        "span": text_span(&diagnostic.span),
    })
}

#[test]
fn diagnostics_match_vue() {
    let f = &fixture()["diagnostics"];
    let mut out = Mismatches::default();
    for case in arr(&f["sqlError"]) {
        let message = case["message"].as_str().unwrap_or("");
        let sql = case["sql"].as_str().unwrap_or("");
        let location = syntax::parse_sql_error_location(message);
        let location_json = location.map(|l| json!({ "line": l.line, "column": l.column })).unwrap_or(Value::Null);
        out.check(case["location"] == location_json, || format!("location {message:?}: {location_json}"));
        let offset = location.and_then(|l| syntax::sql_error_location_offset(sql, l));
        out.check(case["offset"].as_u64().map(|o| o as usize) == offset, || format!("offset {message:?} {sql:?}"));
        let range = syntax::sql_error_decoration_range(sql, message);
        let range_json = range.map(|r| json!({ "from": r.start, "to": r.end })).unwrap_or(Value::Null);
        out.check(case["range"] == range_json, || format!("range {message:?} {sql:?}: {range_json}"));
    }
    for case in arr(&f["sqlMatchesEditor"]) {
        let editor = case["editorSql"].as_str().unwrap_or("");
        let executed = case["executedSql"].as_str().unwrap_or("");
        out.check(case["matches"].as_bool() == Some(syntax::sql_error_sql_matches_editor(editor, executed)), || {
            format!("matches {editor:?} {executed:?}")
        });
    }
    for case in arr(&f["mysqlRoutine"]) {
        let sql = case["sql"].as_str().unwrap_or("");
        let analysis = syntax::analyze_mysql_routine_syntax(sql);
        let actual = json!({
            "diagnostics": analysis.diagnostics.iter().map(diagnostic).collect::<Vec<_>>(),
            "hasRoutine": analysis.has_routine(),
            "routineRanges": analysis.routine_ranges.iter().map(|r| json!({ "from": r.start, "to": r.end })).collect::<Vec<_>>(),
        });
        out.check(case["analysis"] == actual, || {
            format!("mysqlRoutine {sql:?}\n  rust {actual}\n  vue  {}", case["analysis"])
        });
    }
    for case in arr(&f["mysqlRoutineSupport"]) {
        let profile = case["driverProfile"].as_str();
        out.check(
            case["supported"].as_bool() == Some(syntax::supports_mysql_routine_syntax_diagnostics(profile)),
            || format!("mysqlRoutineSupport {profile:?}"),
        );
    }
    for case in arr(&f["oracleSyntax"]) {
        let source = case["source"].as_str().unwrap_or("");
        let db = case["dbType"].as_str();
        let actual: Vec<Value> = syntax::oracle_syntax_diagnostics(source, db).iter().map(diagnostic).collect();
        out.check(case["diagnostics"].as_array() == Some(&actual), || {
            format!("oracleSyntax {db:?} {source:?}: {actual:?}")
        });
    }
    for case in arr(&f["oracleSupport"]) {
        let db = case["dbType"].as_str();
        out.check(case["supported"].as_bool() == Some(syntax::supports_oracle_syntax_diagnostics(db)), || {
            format!("oracleSupport {db:?}")
        });
    }
    for case in arr(&f["gates"]) {
        let sql = case["sql"].as_str().unwrap_or("");
        if !sql.is_ascii() {
            continue;
        }
        let cursor = uint(&case["cursor"]);
        let db = case["dbType"].as_str();
        out.check(case["shouldRun"].as_bool() == Some(diagnostics::should_run(sql, cursor, db)), || {
            format!("shouldRun {db:?} {sql:?} @{cursor}")
        });
        out.check(case["inputContext"].as_bool() == Some(diagnostics::is_input_context(sql, cursor, db)), || {
            format!("inputContext {db:?} {sql:?} @{cursor}")
        });
    }
    for case in arr(&f["virtualTables"]) {
        let table = &case["table"];
        let db = case["dbType"].as_str();
        let name = table["name"].as_str().unwrap_or("");
        let schema = table["schema"].as_str();
        out.check(case["virtual"].as_bool() == Some(diagnostics::is_virtual_table_reference(name, schema, db)), || {
            format!("virtual {name} {schema:?} {db:?}")
        });
    }
    out.finish("diagnostics");
}

fn action(action: &dbx_gpui::sql::intentions::IntentionAction) -> Value {
    let mut map = Map::new();
    map.insert("kind".into(), action.kind.as_str().into());
    map.insert("span".into(), span(action.span));
    map.insert("replacement".into(), action.replacement.clone().into());
    opt(&mut map, "label", action.label.clone());
    if let Some(replacements) = &action.replacements {
        map.insert(
            "replacements".into(),
            replacements
                .iter()
                .map(|(at, text)| json!({ "span": span(*at), "replacement": text }))
                .collect::<Vec<_>>()
                .into(),
        );
    }
    Value::Object(map)
}

#[test]
fn intention_actions_match_vue() {
    let f = fixture();
    let mut out = Mismatches::default();
    for case in arr(&f["intentionActions"]) {
        let sql = case["sql"].as_str().unwrap_or("");
        if !sql.is_ascii() {
            continue;
        }
        let cursor = uint(&case["cursor"]);
        let db = case["dbType"].as_str();
        let selection = case.get("selection").filter(|s| !s.is_null()).map(|s| uint(&s["from"])..uint(&s["to"]));
        let actual: Vec<Value> =
            intention_actions(&IntentionContext { sql, cursor, database_type: db, dialect: None, selection })
                .iter()
                .map(action)
                .collect();
        out.check(case["actions"].as_array() == Some(&actual), || {
            format!("{db:?} {sql:?} @{cursor}\n  rust {actual:?}\n  vue  {}", case["actions"])
        });
    }
    let columns = &f["schemas"]["postgres"]["columnsByTable"];
    for case in arr(&f["expandWildcard"]) {
        let sql = case["sql"].as_str().unwrap_or("");
        let cursor = uint(&case["cursor"]);
        let db = case["dbType"].as_str();
        let context = prepare_expand_wildcard_context(sql, cursor, db, None);
        let actual = context.as_ref().map_or(Value::Null, |(sources, star)| {
            json!({
                "starSpan": span(*star),
                "rowSources": sources
                    .iter()
                    .map(|s| json!({ "name": s.name, "alias": s.alias, "kind": s.kind.as_str() }))
                    .collect::<Vec<_>>(),
            })
        });
        out.check(case["context"] == actual, || format!("expandWildcard context {db:?} {sql:?}: {actual}"));
        let replacement = context.and_then(|(sources, _)| {
            build_expand_wildcard_replacement(db, &sources, |source| {
                Some(
                    arr(&columns[format!("public.{}", source.name)])
                        .iter()
                        .filter_map(|column| column["name"].as_str().map(str::to_string))
                        .collect(),
                )
            })
        });
        out.check(case["replacement"].as_str() == replacement.as_deref(), || {
            format!("expandWildcard replacement {db:?} {sql:?}: {replacement:?}")
        });
    }
    out.finish("intentionActions");
}
