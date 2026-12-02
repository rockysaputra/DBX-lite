//! Replays `tests/fixtures/sql-params-parity.json` (`scripts/gpui/sql-params-parity.mjs`, lane C3a)
//! against the P2.8 Task 8 ports: `dbx_gpui::sql::{parameters, variables, variable_syntax,
//! parameter_history}`, the execution-target helpers of `dbx_gpui::query::rules` and the
//! parameter step / dialog model of `dbx_gpui::query::parameter_dialog`.
//!
//! Offsets in the fixture are UTF-16 code units. The parameter and variable ports scan UTF-16
//! units too, so non-ASCII cases replay; the execution-target and pipeline cases compare offsets
//! only on ASCII SQL (all of them are).

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_gpui::query::parameter_dialog::{
    prepare_execution, DialogModel, ExecutionInput, ParameterRequest, SubstitutionSettings,
};
use dbx_gpui::query::rules::{execution_candidate_for_mode, js_trim, CandidateKind, ExecuteMode, ExecutionCandidate};
use dbx_gpui::sql::parameter_history;
use dbx_gpui::sql::parameters::{
    extract_parameters, parameter_literal, read_braced_parameter_at, substitute_parameters,
    supports_template_parameters, ParamDescriptor, ParamKind, ParamSyntax, ParamValue,
};
use dbx_gpui::sql::variable_syntax::{
    enabled_parameter_syntaxes, normalize_sql_variable_syntax_overrides, resolve_toggles, SyntaxToggles,
    SQL_VARIABLE_SYNTAX_KEYS,
};
use dbx_gpui::sql::variables::expand_variables_with;
use serde_json::{json, Map, Value};

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| serde_json::from_str(include_str!("fixtures/sql-params-parity.json")).expect("valid fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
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
            "{what}: {} of {} cases differ from Vue:\n{}",
            self.list.len(),
            self.total,
            self.list.iter().take(25).cloned().collect::<Vec<_>>().join("\n")
        );
        eprintln!("{what}: {} cases replayed", self.total);
    }
}

fn db(value: &Value) -> Option<DatabaseType> {
    value.as_str().and_then(dbx_gpui::sql::completion::parse_database_type)
}

fn syntaxes(value: &Value) -> Option<Vec<ParamSyntax>> {
    value.as_array().map(|list| list.iter().filter_map(|s| s.as_str().and_then(ParamSyntax::parse)).collect())
}

/// `{databaseType, enabledSyntaxes}` of a harvested options argument.
fn options(value: Option<&Value>) -> (Option<DatabaseType>, Option<Vec<ParamSyntax>>) {
    match value {
        Some(Value::Object(options)) => {
            (options.get("databaseType").and_then(|v| db(v)), options.get("enabledSyntaxes").and_then(syntaxes))
        }
        _ => (None, None),
    }
}

fn input(value: &Value) -> ParamValue {
    let kind = value.get("kind").and_then(Value::as_str).and_then(ParamKind::parse).unwrap_or(ParamKind::String);
    let text = value.get("value").and_then(Value::as_str).unwrap_or_default();
    ParamValue::new(kind, text)
}

fn values(value: &Value) -> Vec<(String, ParamValue)> {
    value.as_object().map(|map| map.iter().map(|(k, v)| (k.clone(), input(v))).collect()).unwrap_or_default()
}

fn descriptor_json(descriptor: &ParamDescriptor) -> Value {
    let mut out = json!({
        "key": descriptor.key,
        "name": descriptor.name,
        "syntax": descriptor.syntax.as_str(),
        "token": descriptor.token,
    });
    if descriptor.collection {
        out["collection"] = json!(true);
    }
    out
}

fn descriptors_json(list: &[ParamDescriptor]) -> Value {
    Value::Array(list.iter().map(descriptor_json).collect())
}

fn inputs_json(list: &[ParamValue]) -> Value {
    Value::Array(list.iter().map(|v| json!({ "kind": v.kind.as_str(), "value": v.value })).collect())
}

fn parsed(raw: Option<&str>) -> Value {
    raw.map_or(Value::Null, |raw| serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string())))
}

fn connection(value: &Value) -> Option<ConnectionConfig> {
    let fields = value.as_object()?;
    let mut base = json!({ "id": "c", "name": "c", "host": "", "port": 0, "username": "", "password": "" });
    for (key, field) in fields {
        base[key.as_str()] = field.clone();
    }
    serde_json::from_value(base).ok()
}

fn harvest<'a>(module: &'a str, functions: &'a [&'a str]) -> impl Iterator<Item = &'static Value> + 'a {
    arr(&fixture()["harvest"]).iter().filter(move |entry| {
        entry["module"].as_str() == Some(module) && entry["fn"].as_str().is_some_and(|f| functions.contains(&f))
    })
}

// ---------------------------------------------------------------------------------------------

#[test]
fn sql_parameters_match_vue() {
    let f = fixture();
    let mut m = Mismatches::default();
    for case in arr(&f["extract"]) {
        let sql = case["sql"].as_str().unwrap_or_default();
        let enabled = syntaxes(&case["enabledSyntaxes"]);
        let got = descriptors_json(&extract_parameters(sql, db(&case["databaseType"]), enabled.as_deref()));
        m.check(got == case["descriptors"], || {
            format!(
                "extract {} [{}]: {sql:?}\n  vue  {}\n  rust {got}",
                case["name"], case["databaseType"], case["descriptors"]
            )
        });
    }
    for case in arr(&f["substitute"]) {
        let sql = case["sql"].as_str().unwrap_or_default();
        let enabled = syntaxes(&case["enabledSyntaxes"]);
        let got = substitute_parameters(sql, &values(&case["values"]), db(&case["databaseType"]), enabled.as_deref());
        m.check(Value::String(got.clone()) == case["output"], || {
            format!(
                "substitute {} / {}: {sql:?}\n  vue  {}\n  rust {got:?}",
                case["name"], case["valueSet"], case["output"]
            )
        });
    }
    for case in arr(&f["literal"]) {
        let got = parameter_literal(&input(case));
        m.check(Value::String(got.clone()) == case["result"], || format!("literal {case}: rust {got:?}"));
    }
    for case in arr(&f["braced"]) {
        let sql = case["sql"].as_str().unwrap_or_default();
        let start = case["start"].as_u64().unwrap_or(0) as usize;
        let enabled = syntaxes(&case["enabledSyntaxes"]);
        let got = read_braced_parameter_at(sql, start, enabled.as_deref()).map_or(Value::Null, |(d, range)| {
            let mut out = descriptor_json(&d);
            out["start"] = json!(range.start);
            out["end"] = json!(range.end);
            out
        });
        m.check(got == case["result"], || format!("braced {sql:?}@{start}: vue {} rust {got}", case["result"]));
    }
    let functions = [
        "extractSqlParameters",
        "extractSqlParameterDescriptors",
        "substituteSqlParameters",
        "readSqlBracedParameterAt",
        "sqlParameterLiteral",
    ];
    for entry in harvest("lib/sql/sqlParameters.ts", &functions) {
        let args = arr(&entry["args"]);
        let sql = args.first().and_then(Value::as_str).unwrap_or_default();
        let got = match entry["fn"].as_str().unwrap_or_default() {
            "extractSqlParameters" => {
                let (database, enabled) = options(args.get(1));
                json!(extract_parameters(sql, database, enabled.as_deref())
                    .into_iter()
                    .map(|d| d.key)
                    .collect::<Vec<_>>())
            }
            "extractSqlParameterDescriptors" => {
                let (database, enabled) = options(args.get(1));
                descriptors_json(&extract_parameters(sql, database, enabled.as_deref()))
            }
            "substituteSqlParameters" => {
                let (database, enabled) = options(args.get(2));
                let vals = args.get(1).map(values).unwrap_or_default();
                Value::String(substitute_parameters(sql, &vals, database, enabled.as_deref()))
            }
            "readSqlBracedParameterAt" => {
                let start = args.get(1).and_then(Value::as_u64).unwrap_or(0) as usize;
                let (_, enabled) = options(args.get(2));
                read_braced_parameter_at(sql, start, enabled.as_deref()).map_or(Value::Null, |(d, range)| {
                    let mut out = descriptor_json(&d);
                    out["start"] = json!(range.start);
                    out["end"] = json!(range.end);
                    out
                })
            }
            _ => Value::String(parameter_literal(&input(args.first().unwrap_or(&Value::Null)))),
        };
        m.check(got == entry["result"], || {
            format!("harvest {}: {}\n  vue  {}\n  rust {got}", entry["fn"], entry["test"], entry["result"])
        });
    }
    m.finish("sql_parameters_match_vue");
}

#[test]
fn sql_variables_match_vue() {
    let mut m = Mismatches::default();
    let check = |m: &mut Mismatches,
                 sql: &str,
                 declaration: Option<&str>,
                 database: Option<DatabaseType>,
                 expected: &Value,
                 label: String| {
        let got = expand_variables_with(sql, declaration, database);
        let got = json!({ "sql": got.sql, "expanded": got.expanded });
        m.check(got == *expected, || format!("{label}: {sql:?}\n  vue  {expected}\n  rust {got}"));
    };
    for case in arr(&fixture()["variables"]) {
        let sql = case["sql"].as_str().unwrap_or_default();
        check(
            &mut m,
            sql,
            case["declarationSql"].as_str(),
            db(&case["databaseType"]),
            &case["result"],
            "variables".into(),
        );
    }
    for entry in harvest("lib/sql/sqlVariables.ts", &["expandSqlVariables"]) {
        let args = arr(&entry["args"]);
        let sql = args.first().and_then(Value::as_str).unwrap_or_default();
        let opts = args.get(1);
        let declaration = opts.and_then(|o| o.get("declarationSql")).and_then(Value::as_str);
        let database = opts.and_then(|o| o.get("databaseType")).and_then(db);
        check(&mut m, sql, declaration, database, &entry["result"], format!("harvest {}", entry["test"]));
    }
    m.finish("sql_variables_match_vue");
}

fn toggles_json(toggles: &SyntaxToggles) -> Value {
    let mut out = Map::new();
    for key in SQL_VARIABLE_SYNTAX_KEYS {
        out.insert(key.to_string(), json!(toggles.get(key).unwrap_or(true)));
    }
    Value::Object(out)
}

fn toggles_from(value: &Value) -> SyntaxToggles {
    let flag = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
    SyntaxToggles {
        positional: flag("positional"),
        named: flag("named"),
        shell: flag("shell"),
        mybatis: flag("mybatis"),
        sqlserver: flag("sqlserver"),
        at_set: flag("atSet"),
    }
}

#[test]
fn variable_syntax_matches_vue() {
    let f = fixture();
    let mut m = Mismatches::default();
    let constants = &f["variableSyntax"];
    m.check(json!(SQL_VARIABLE_SYNTAX_KEYS) == constants["keys"], || format!("keys {}", constants["keys"]));
    m.check(toggles_json(&SyntaxToggles::DEFAULT) == constants["defaults"], || {
        format!("defaults {}", constants["defaults"])
    });
    for key in SQL_VARIABLE_SYNTAX_KEYS {
        let token = dbx_gpui::settings::editor::sql_variable_syntax_token(key);
        m.check(Some(token) == constants["tokens"][key].as_str(), || format!("token {key}: {token}"));
    }
    for entry in harvest(
        "lib/sql/sqlVariableSyntax.ts",
        &["resolveSqlVariableSyntaxToggles", "enabledSqlParameterSyntaxes", "normalizeSqlVariableSyntaxOverrides"],
    ) {
        let args = arr(&entry["args"]);
        let got = match entry["fn"].as_str().unwrap_or_default() {
            "resolveSqlVariableSyntaxToggles" => {
                let enabled = args.get(2).and_then(Value::as_bool).unwrap_or(true);
                toggles_json(&resolve_toggles(
                    args.first().and_then(Value::as_object),
                    args.get(1).and_then(Value::as_str),
                    enabled,
                ))
            }
            "enabledSqlParameterSyntaxes" => {
                let toggles = toggles_from(args.first().unwrap_or(&Value::Null));
                json!(enabled_parameter_syntaxes(&toggles).iter().map(|s| s.as_str()).collect::<Vec<_>>())
            }
            _ => Value::Object(normalize_sql_variable_syntax_overrides(args.first())),
        };
        m.check(got == entry["result"], || {
            format!("harvest {}: {}\n  vue  {}\n  rust {got}", entry["fn"], entry["test"], entry["result"])
        });
    }
    m.finish("variable_syntax_matches_vue");
}

#[test]
fn parameter_history_matches_vue() {
    let f = fixture();
    let mut m = Mismatches::default();
    m.check(f["history"]["storageKey"] == json!(parameter_history::STORAGE_KEY), || "storage key".into());
    m.check(f["history"]["max"] == json!(parameter_history::MAX_HISTORY), || "max".into());
    let mut raw: Option<String> = None;
    for (index, op) in arr(&f["history"]["ops"]).iter().enumerate() {
        let args = arr(&op["args"]);
        let name = args.first().and_then(Value::as_str).unwrap_or_default();
        let got = match op["op"].as_str().unwrap_or_default() {
            "load" => inputs_json(&parameter_history::load_from(raw.as_deref(), name)),
            "remember" => inputs_json(&parameter_history::remember_in(
                &mut raw,
                name,
                &input(args.get(1).unwrap_or(&Value::Null)),
            )),
            "rememberAll" => {
                let mut vals = args.first().map(values).unwrap_or_default();
                // The recording sorts object keys; the generator passes `{ a, b, A }`
                // (`scripts/gpui/sql-params-parity.mjs:296`), and names differing in case share one
                // history, so replay the lower-case name first as Vue did.
                vals.sort_by_key(|(name, _)| (name.to_lowercase(), name.chars().any(char::is_uppercase)));
                let mut out = Map::new();
                for (key, list) in parameter_history::remember_all_in(&mut raw, &vals) {
                    out.insert(key, inputs_json(&list));
                }
                Value::Object(out)
            }
            "set" => {
                raw = args.first().and_then(Value::as_str).map(str::to_string);
                Value::Null
            }
            "clear" => {
                raw = None;
                Value::Null
            }
            other => panic!("unknown history op {other}"),
        };
        m.check(got == op["result"], || format!("op {index} {}: vue {} rust {got}", op["op"], op["result"]));
        m.check(parsed(raw.as_deref()) == parsed(op["stored"].as_str()), || {
            format!("op {index} {} stored: vue {} rust {raw:?}", op["op"], op["stored"])
        });
    }
    // The Vue spec cases, with storage reset whenever the spec case changes.
    let mut current_test = String::new();
    for entry in harvest("lib/sql/sqlParameterHistory.ts", &["loadSqlParameterHistory", "rememberSqlParameterValue"]) {
        let test = entry["test"].as_str().unwrap_or_default().to_string();
        if test != current_test {
            raw = None;
            current_test = test;
        }
        let args = arr(&entry["args"]);
        let name = args.first().and_then(Value::as_str).unwrap_or_default();
        let got = if entry["fn"] == "loadSqlParameterHistory" {
            inputs_json(&parameter_history::load_from(raw.as_deref(), name))
        } else {
            inputs_json(&parameter_history::remember_in(&mut raw, name, &input(args.get(1).unwrap_or(&Value::Null))))
        };
        m.check(got == entry["result"], || format!("harvest {}: vue {} rust {got}", entry["test"], entry["result"]));
    }
    m.finish("parameter_history_matches_vue");
}

fn candidate(value: &Value) -> ExecutionCandidate {
    let kind_of = |v: &Value| if v.as_str() == Some("all") { CandidateKind::All } else { CandidateKind::Cursor };
    let label: &'static str = match value["label"].as_str() {
        Some("all") => "all",
        _ => "cursor",
    };
    ExecutionCandidate {
        kind: kind_of(&value["kind"]),
        supported: arr(&value["supportedKinds"]).iter().map(kind_of).collect(),
        label,
        sql: value["sql"].as_str().unwrap_or_default().to_string(),
        from: value["from"].as_u64().unwrap_or(0) as usize,
        to: value["to"].as_u64().unwrap_or(0) as usize,
    }
}

/// `resolveExecutableSql`: the trimmed selection, else the full SQL (both modes).
fn resolve_executable_sql(full: &str, selected: &str) -> String {
    let trimmed = js_trim(selected);
    if trimmed.is_empty() {
        full.to_string()
    } else {
        trimmed.to_string()
    }
}

/// `isSqlExecutionSnapshot`.
fn is_snapshot(value: &Value) -> bool {
    value.is_object()
        && value["fullSql"].is_string()
        && value["selectedSql"].is_string()
        && value["cursorPos"].is_number()
        && value["selectionFrom"].is_number()
        && value["selectionTo"].is_number()
}

#[test]
fn execution_target_matches_vue() {
    let f = &fixture()["executionTarget"];
    let mut m = Mismatches::default();
    for case in arr(&f["forMode"]) {
        let candidates: Vec<ExecutionCandidate> = arr(&case["candidates"]).iter().map(candidate).collect();
        let mode = if case["mode"] == "current" { ExecuteMode::Current } else { ExecuteMode::All };
        let blank = case["executeAllOnBlankLine"].as_bool().unwrap_or(false);
        let got = execution_candidate_for_mode(&candidates, mode, blank)
            .and_then(|found| candidates.iter().position(|c| std::ptr::eq(c, found)));
        let expected = case["index"].as_u64().map(|i| i as usize);
        m.check(got == expected, || {
            format!("forMode {} {} blank={blank}: vue {expected:?} rust {got:?}", case["name"], case["mode"])
        });
    }
    for case in arr(&f["resolve"]) {
        let got = resolve_executable_sql(
            case["fullSql"].as_str().unwrap_or_default(),
            case["selectedSql"].as_str().unwrap_or_default(),
        );
        m.check(Value::String(got.clone()) == case["sql"], || format!("resolve {case}: rust {got:?}"));
    }
    for case in arr(&f["isSnapshot"]) {
        let got = is_snapshot(&case["value"]);
        m.check(json!(got) == case["isSnapshot"], || format!("isSnapshot {case}: rust {got}"));
    }
    for entry in harvest("lib/sql/sqlExecutionTarget.ts", &["executionCandidateForMode", "resolveExecutableSql"]) {
        let args = arr(&entry["args"]);
        let got = if entry["fn"] == "resolveExecutableSql" {
            Value::String(resolve_executable_sql(
                args.first().and_then(Value::as_str).unwrap_or_default(),
                args.get(1).and_then(Value::as_str).unwrap_or_default(),
            ))
        } else {
            let list = args.first().cloned().unwrap_or(Value::Null);
            let candidates: Vec<ExecutionCandidate> = arr(&list).iter().map(candidate).collect();
            let mode = if args.get(1).and_then(Value::as_str) == Some("current") {
                ExecuteMode::Current
            } else {
                ExecuteMode::All
            };
            let blank =
                args.get(2).and_then(|o| o.get("executeAllOnBlankLine")).and_then(Value::as_bool).unwrap_or(false);
            execution_candidate_for_mode(&candidates, mode, blank)
                .and_then(|found| candidates.iter().position(|c| std::ptr::eq(c, found)))
                .map_or(Value::Null, |index| arr(&list)[index].clone())
        };
        m.check(got == entry["result"], || format!("harvest {}: vue {} rust {got}", entry["test"], entry["result"]));
    }
    m.finish("execution_target_matches_vue");
}

#[test]
fn template_support_and_effective_type_match_vue() {
    let f = fixture();
    let mut m = Mismatches::default();
    for case in arr(&f["supportsTemplateParameters"]) {
        let config = connection(&case["connection"]);
        let got = supports_template_parameters(
            config.as_ref().map(|c| c.db_type.as_str()),
            case["sql"].as_str().unwrap_or(""),
        );
        m.check(json!(got) == case["supports"], || format!("supports {case}: rust {got}"));
    }
    for case in arr(&f["effectiveDatabaseType"]) {
        let config = connection(&case["connection"]);
        let got = config.as_ref().map(|c| dbx_gpui::connections::rules::effective_database_type(c).to_string());
        m.check(json!(got) == case["databaseType"], || format!("effective {case}: rust {got:?}"));
    }
    m.finish("template_support_and_effective_type_match_vue");
}

/// The pipeline cases (`resolvedExecutableSql` + `prepareSqlParameterDialog`, Vue's fallback
/// resolution: a snapshot without a selection runs the whole document).
#[test]
fn parameter_pipeline_matches_vue() {
    let mut m = Mismatches::default();
    for case in arr(&fixture()["pipeline"]) {
        let config = connection(&case["connection"]);
        let settings = SubstitutionSettings {
            enabled: case["editorSettings"]["sqlVariableSubstitutionEnabled"].as_bool().unwrap_or(true),
            overrides: case["editorSettings"]["sqlVariableSyntaxOverrides"].as_object().cloned().unwrap_or_default(),
        };
        let source = &case["input"];
        let (resolved, declaration, offset) = match source.as_str() {
            Some(sql) => (sql.to_string(), None, None),
            None => {
                let full = source["fullSql"].as_str().unwrap_or_default();
                let selected = source["selectedSql"].as_str().unwrap_or_default();
                let from = source["selectionFrom"].as_u64().unwrap_or(0) as usize;
                let to = source["selectionTo"].as_u64().unwrap_or(0) as usize;
                let resolved = resolve_executable_sql(full, selected);
                let leading = selected.len() - selected.trim_start().len();
                let offset = (!js_trim(selected).is_empty()).then_some(from + leading);
                (resolved, Some(full[..to.min(full.len())].to_string()), offset)
            }
        };
        let input =
            ExecutionInput { resolved: &resolved, declaration_sql: declaration.as_deref(), selection_offset: offset };
        let prepared = prepare_execution(input, config.as_ref(), &settings);
        let label = || format!("{} / {} / {}", case["source"], case["settings"], case["connection"]);
        m.check(json!(prepared.sql) == case["sql"], || {
            format!("{} sql: vue {} rust {:?}", label(), case["sql"], prepared.sql)
        });
        m.check(json!(prepared.source_offset) == case["sourceOffset"], || {
            format!("{} offset: vue {} rust {:?}", label(), case["sourceOffset"], prepared.source_offset)
        });
        m.check(json!(prepared.supports_template_parameters) == case["supportsTemplateParameters"], || {
            format!("{} supports", label())
        });
        m.check(json!(prepared.dialog.is_some()) == case["dialogOpens"], || {
            format!("{} dialogOpens: vue {}", label(), case["dialogOpens"])
        });
        if let (Some(dialog), Some(expected)) = (&prepared.dialog, case["dialog"].as_object()) {
            let got = json!({
                "sql": dialog.sql,
                "parameters": descriptors_json(&dialog.parameters),
                "databaseType": dialog.database_type,
                "enabledSyntaxes": dialog.enabled.as_ref().map(|list| list.iter().map(|s| s.as_str()).collect::<Vec<_>>()),
                "sourceOffset": dialog.source_offset,
            });
            m.check(got == Value::Object(expected.clone()), || {
                format!("{} dialog:\n  vue  {}\n  rust {got}", label(), case["dialog"])
            });
        }
    }
    m.finish("parameter_pipeline_matches_vue");
}

/// The `dialog` cases (`SqlParameterDialog.vue` run verbatim).
#[test]
fn parameter_dialog_matches_vue() {
    let f = &fixture()["dialog"];
    let mut m = Mismatches::default();
    let kinds: Vec<&str> = ParamKind::ALL.iter().map(|k| k.as_str()).collect();
    m.check(json!(kinds) == f["parameterKinds"], || "parameterKinds".into());
    for syntax in ParamSyntax::ALL {
        m.check(f["syntaxLabels"][syntax.as_str()].as_str() == Some(syntax.label()), || {
            format!("label {}", syntax.as_str())
        });
    }
    for case in arr(&f["cases"]) {
        let name = case["name"].as_str().unwrap_or_default();
        let steps = arr(&case["steps"]);
        let Some(open) = steps.first() else { continue };
        // Storage seeded as the generator did: each history remembered oldest first.
        let mut raw: Option<String> = None;
        if let Some(histories) = open["histories"].as_object() {
            for (key, list) in histories {
                for entry in arr(list).iter().rev() {
                    parameter_history::remember_in(&mut raw, key, &input(entry));
                }
            }
        }
        let sql = case["sql"].as_str().unwrap_or_default();
        let enabled = syntaxes(&case["enabledSyntaxes"]);
        let database = db(&case["databaseType"]);
        let parameters = extract_parameters(sql, database, enabled.as_deref());
        m.check(descriptors_json(&parameters) == case["parameters"], || format!("{name}: parameters"));
        let request = ParameterRequest {
            sql: sql.to_string(),
            parameters: parameters.clone(),
            database_type: case["databaseType"].as_str().map(str::to_string),
            db: database,
            enabled,
            source_offset: None,
        };
        let mut model = DialogModel::open(request, |key| parameter_history::load_from(raw.as_deref(), key));
        let state = |model: &DialogModel| {
            let mut values = Map::new();
            for (key, value) in &model.values {
                values.insert(key.clone(), json!({ "kind": value.kind.as_str(), "value": value.value }));
            }
            let mut histories = Map::new();
            for (key, list) in &model.histories {
                histories.insert(key.clone(), inputs_json(list));
            }
            (Value::Object(values), Value::Object(histories), model.resolved_sql())
        };
        let (values0, histories0, sql0) = state(&model);
        m.check(values0 == open["values"], || format!("{name} open values: vue {} rust {values0}", open["values"]));
        m.check(histories0 == open["histories"], || format!("{name} open histories"));
        m.check(json!(sql0) == open["resolvedSql"], || {
            format!("{name} open preview: vue {} rust {sql0:?}", open["resolvedSql"])
        });
        let labels: Vec<&str> = parameters.iter().map(DialogModel::syntax_label).collect();
        m.check(json!(labels) == open["labels"], || format!("{name} labels"));
        for step in &steps[1..] {
            let args = arr(&step["args"]);
            let key = args.first().and_then(Value::as_str).unwrap_or_default();
            let mut emitted = Vec::new();
            let mut result = Value::Null;
            match step["op"].as_str().unwrap_or_default() {
                "updateValue" => model.update_value(key, args.get(1).and_then(Value::as_str).unwrap_or_default()),
                "updateKind" => {
                    let kind =
                        args.get(1).and_then(Value::as_str).and_then(ParamKind::parse).unwrap_or(ParamKind::String);
                    model.update_kind(key, kind);
                }
                "setAllParametersToRaw" => model.set_all_raw(),
                "clearParameterValues" => model.clear_values(),
                "filter" => result = inputs_json(&model.filtered_history(key)),
                "selectHistory" => {
                    let index = args.get(1).and_then(Value::as_u64).unwrap_or(0) as usize;
                    let entry = model.history(key).get(index).cloned().expect("history entry");
                    model.select_history_entry(key, &entry);
                }
                "ignore" => emitted.push(json!({ "event": "execute", "payload": model.request.sql })),
                "execute" => {
                    let sql = model.execute(|vals| parameter_history::remember_all_in(&mut raw, vals));
                    emitted.push(json!({ "event": "execute", "payload": sql }));
                }
                other => panic!("unknown dialog op {other}"),
            }
            let (values, histories, preview) = state(&model);
            let op = step["op"].as_str().unwrap_or_default();
            m.check(result == step["result"], || format!("{name} {op} result: vue {} rust {result}", step["result"]));
            m.check(values == step["values"], || format!("{name} {op} values: vue {} rust {values}", step["values"]));
            m.check(histories == step["histories"], || {
                format!("{name} {op} histories: vue {} rust {histories}", step["histories"])
            });
            m.check(json!(preview) == step["resolvedSql"], || {
                format!("{name} {op} preview: vue {} rust {preview:?}", step["resolvedSql"])
            });
            m.check(Value::Array(emitted.clone()) == step["emitted"], || {
                format!("{name} {op} emitted: vue {} rust {emitted:?}", step["emitted"])
            });
            m.check(parsed(raw.as_deref()) == parsed(step["stored"].as_str()), || format!("{name} {op} stored"));
        }
    }
    m.finish("parameter_dialog_matches_vue");
}
