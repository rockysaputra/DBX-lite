//! Task 8: replays the structured filter builder, the column value filters and the cell Filter
//! submenu recorded by `scripts/gpui/edit-parity.mjs` (`filterModes`, `structuredWhere`,
//! `groupedWhere`, `contextFilterCondition`, `columnValueFilter`, `filterPersistence`,
//! `cellFilterMenu`).

use std::cell::RefCell;

use dbx_core::data_grid_sql::DataGridColumnInfo;
use dbx_core::models::connection::DatabaseType;
use dbx_gpui::grid::filter::column_popover::SERVER_VALUE_LIMIT;
use dbx_gpui::grid::filter::column_where::{
    append_condition, remove_condition, replace_condition, value_filter_options, values_filter_options,
};
use dbx_gpui::grid::filter::persistence::{
    cache_key, scope_key, state_from_value, state_to_value, FilterMemory, FilterState, FilterStorage, MAX_ENTRIES,
    STORAGE_KEY, STORAGE_VERSION,
};
use dbx_gpui::grid::filter::rules::{
    build_structured_where, grouped_where, has_complete_value, join_left_to_right, parse_filter_value,
    parse_filter_values, rule_condition, rule_counts, rule_options, structured_where, Conjunction, FilterBuilder,
    FilterColumn, FilterMode, FilterRule, RuleContext, MODE_OPTIONS,
};
use dbx_gpui::grid::menus::{filter_submenu, GridMenuAction};
use dbx_gpui::i18n::{I18n, Locale};
use serde_json::{json, Value};

use super::{cases, db_type, fixture};

fn mode(value: &Value) -> FilterMode {
    FilterMode::parse(value.as_str().expect("mode")).unwrap_or_else(|| panic!("unknown mode {value}"))
}

fn conjunction(value: &Value) -> Conjunction {
    Conjunction::parse(value.as_str().expect("conjunction")).expect("AND or OR")
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// A fixture rule (`disabled` absent is false).
fn rule_of(value: &Value) -> FilterRule {
    FilterRule {
        id: text(&value["id"]),
        column: text(&value["columnName"]),
        mode: mode(&value["mode"]),
        raw_value: text(&value["rawValue"]),
        raw_end_value: text(&value["rawEndValue"]),
        conjunction: conjunction(&value["conjunction"]),
        disabled: value["disabled"].as_bool().unwrap_or(false),
    }
}

fn i18n() -> I18n {
    I18n::new(Locale::En)
}

#[test]
fn filter_modes_match_vue() {
    let modes = &fixture()["filterModes"];
    let en = i18n();
    let options = modes["options"].as_array().expect("options");
    assert_eq!(options.len(), 18);
    for (want, got) in options.iter().zip(MODE_OPTIONS) {
        assert_eq!(want["value"], got.as_str());
        assert_eq!(want["labelKey"], got.label_key());
        assert_eq!(want["label"], en.translate(got.label_key(), &[]), "label of {}", got.as_str());
    }

    for case in modes["perMode"].as_array().expect("perMode") {
        let m = mode(&case["mode"]);
        assert_eq!(case["needsValue"], m.needs_value(), "{case}");
        assert_eq!(case["usesList"], m.uses_list(), "{case}");
        assert_eq!(case["usesRange"], m.uses_range(), "{case}");
    }

    let per_database = modes["perDatabase"].as_array().expect("perDatabase");
    assert!(per_database.len() >= 80, "every DatabaseType plus null");
    for case in per_database {
        let db = db_type(case);
        let got: Vec<&str> = MODE_OPTIONS.iter().filter(|m| m.supported_for(db)).map(|m| m.as_str()).collect();
        let want: Vec<&str> = case["modes"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
        assert_eq!(got, want, "modes of {:?}", case["dbType"]);
    }

    for case in modes["hasCompleteValue"].as_array().expect("hasCompleteValue") {
        let got = has_complete_value(
            mode(&case["mode"]),
            case["rawValue"].as_str().unwrap(),
            case["rawEndValue"].as_str().unwrap(),
        );
        assert_eq!(case["complete"], got, "{case}");
    }

    for case in modes["parseValue"].as_array().expect("parseValue") {
        let data_type = case["dataType"].as_str().filter(|text| !text.is_empty());
        let got = parse_filter_value(case["rawValue"].as_str().unwrap(), data_type, db_type(case));
        assert_eq!(case["value"], got, "{case}");
    }

    for case in modes["parseValues"].as_array().expect("parseValues") {
        let data_type = case["dataType"].as_str().filter(|text| !text.is_empty());
        let got = parse_filter_values(case["rawValue"].as_str().unwrap(), data_type, None);
        assert_eq!(case["values"], Value::Array(got), "{case}");
    }
}

#[test]
fn structured_where_matches_vue() {
    let where_cases = &fixture()["structuredWhere"];
    for case in where_cases["join"].as_array().expect("join") {
        let items: Vec<(Conjunction, String)> = case["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (conjunction(&item["conjunction"]), text(&item["condition"])))
            .collect();
        assert_eq!(case["where"], join_left_to_right(&items), "{case}");
    }

    for case in where_cases["move"].as_array().expect("move") {
        let rules: Vec<FilterRule> =
            case["ids"].as_array().unwrap().iter().map(|id| FilterRule::new(text(id))).collect();
        let moved = dbx_gpui::grid::filter::rules::move_rule(
            &rules,
            case["ruleId"].as_str().unwrap(),
            case["targetIndex"].as_f64().unwrap(),
        );
        let ids: Vec<String> = moved.into_iter().map(|rule| rule.id).collect();
        let want: Vec<String> = case["result"].as_array().unwrap().iter().map(text).collect();
        assert_eq!(ids, want, "{case}");
    }

    // `useDataGridFilterBuilder` operations, one session. The builder's own `buildWhere` joins the
    // rules left to right with a stub condition `[column:mode:rawValue]`.
    let ops = where_cases["builderOps"].as_array().expect("builderOps");
    let mut columns: Vec<String> = ["id", "name", "email"].map(str::to_owned).to_vec();
    let mut n = 0;
    let mut next_id = || {
        n += 1;
        format!("r{n}")
    };
    let mut builder = FilterBuilder::default();
    let mut expected = ops.iter();
    let mut check = |builder: &FilterBuilder, columns: &[String], op: &str| {
        let want = expected.next().unwrap_or_else(|| panic!("no recorded op for {op}"));
        assert_eq!(want["op"], op);
        let got_rules: Vec<FilterRule> = builder.rules.clone();
        let want_rules: Vec<FilterRule> = want["rules"].as_array().unwrap().iter().map(rule_of).collect();
        assert_eq!(got_rules, want_rules, "rules after {op}");
        let counted: Vec<&FilterRule> = builder
            .rules
            .iter()
            .filter(|rule| {
                !rule.disabled
                    && !rule.column.is_empty()
                    && has_complete_value(rule.mode, &rule.raw_value, &rule.raw_end_value)
            })
            .collect();
        assert_eq!(want["activeCount"], counted.len(), "activeCount after {op}");
        let items: Vec<(Conjunction, String)> = counted
            .iter()
            .map(|rule| (rule.conjunction, format!("[{}:{}:{}]", rule.column, rule.mode.as_str(), rule.raw_value)))
            .collect();
        assert_eq!(want["where"], join_left_to_right(&items), "where after {op}");
        assert_eq!(want["appliedWhereInput"], builder.applied_where, "applied after {op}");
        let _ = columns;
    };

    builder.ensure_rule(&columns, &mut next_id);
    check(&builder, &columns, "ensureRule");
    builder.add_rule(&columns, &mut next_id);
    check(&builder, &columns, "addRule");
    builder.update_rule("r1", |rule| {
        rule.column = "id".into();
        rule.raw_value = "5".into();
    });
    check(&builder, &columns, "updateRule r1 id=5");
    builder.update_rule("r2", |rule| {
        rule.column = "name".into();
        rule.mode = FilterMode::Between;
        rule.raw_value = "a".into();
        rule.raw_end_value = "m".into();
        rule.conjunction = Conjunction::Or;
    });
    check(&builder, &columns, "updateRule r2 between");
    builder.update_rule("r2", |rule| rule.mode = FilterMode::Like);
    check(&builder, &columns, "updateRule r2 like clears end");
    builder.update_rule("r2", |rule| rule.mode = FilterMode::IsNull);
    check(&builder, &columns, "updateRule r2 is-null clears values");
    builder.add_rule(&columns, &mut next_id);
    builder.update_rule("r3", |rule| {
        rule.column = "email".into();
        rule.mode = FilterMode::In;
        rule.raw_value = "'a', 'b'".into();
    });
    check(&builder, &columns, "add r3 in");
    builder.move_rule("r3", 0.);
    check(&builder, &columns, "moveRule r3 to 0");
    builder.move_rule("r3", 99.);
    check(&builder, &columns, "moveRule r3 to 99");
    builder.enable_only_rule("r1");
    check(&builder, &columns, "enableOnlyRule r1");
    builder.enable_only_rule("nope");
    check(&builder, &columns, "enableOnlyRule unknown");
    builder.update_rule("r2", |rule| rule.disabled = false);
    builder.update_rule("r3", |rule| rule.disabled = false);
    // `apply()`: the applied WHERE is what `buildWhere` gave.
    let items: Vec<(Conjunction, String)> = builder
        .rules
        .iter()
        .filter(|rule| {
            !rule.disabled
                && !rule.column.is_empty()
                && has_complete_value(rule.mode, &rule.raw_value, &rule.raw_end_value)
        })
        .map(|rule| (rule.conjunction, format!("[{}:{}:{}]", rule.column, rule.mode.as_str(), rule.raw_value)))
        .collect();
    builder.applied_where = join_left_to_right(&items);
    check(&builder, &columns, "apply");
    columns = vec!["id".into(), "email".into()];
    builder.remap_columns(&columns);
    check(&builder, &columns, "columns change remaps missing column");
    builder.remove_rule("r1");
    builder.remove_rule("r2");
    builder.remove_rule("r3");
    check(&builder, &columns, "remove all");
    builder.reset(&columns, &mut next_id);
    // The recorded reset rule is `r4` in Vue's own numbering; ours continues the same counter.
    check(&builder, &columns, "reset");
    columns.clear();
    builder.remap_columns(&columns);
    check(&builder, &columns, "no columns");
    assert!(expected.next().is_none(), "every recorded op was replayed");
}

#[test]
fn grouped_where_matches_vue() {
    let all = fixture()["groupedWhere"].as_array().expect("groupedWhere");
    assert!(all.len() >= 6);
    for case in all {
        let items: Vec<(Conjunction, String)> = case["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (conjunction(&item["conjunction"]), text(&item["condition"])))
            .collect();
        assert_eq!(case["where"], grouped_where(&items), "{case}");
    }
}

/// The dialect column types of the generator's `filterColumns`.
fn filter_columns() -> Vec<FilterColumn> {
    let column = |name: &str, data_type: &str, nullable: bool| FilterColumn {
        name: name.to_owned(),
        info: Some(DataGridColumnInfo {
            name: name.to_owned(),
            data_type: data_type.to_owned(),
            is_nullable: nullable,
            is_primary_key: false,
            column_default: None,
            extra: None,
        }),
    };
    vec![
        column("id", "int", false),
        column("name", "varchar(50)", true),
        column("active", "boolean", true),
        column("price", "decimal(10,2)", true),
        FilterColumn { name: "loose".to_owned(), info: None },
    ]
}

/// Drops nulls, so a missing key and a `null` compare equal; `columnInfo` keeps its three fields.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, inner) in map {
                if inner.is_null() || (key == "values" && inner.as_array().is_some_and(Vec::is_empty)) {
                    continue;
                }
                if key == "columnInfo" {
                    out.insert(
                        key.clone(),
                        json!({ "name": inner["name"], "data_type": inner["data_type"], "is_nullable": inner["is_nullable"] }),
                    );
                    continue;
                }
                out.insert(key.clone(), canonical(inner));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

#[test]
fn context_filter_condition_matches_core() {
    let all = cases("contextFilterCondition");
    assert!(all.len() >= 10);
    let columns = filter_columns();
    for case in all {
        let db = db_type(case);
        let quote = case["identifierQuote"].as_str().map(str::to_owned);
        let ctx = RuleContext { db, identifier_quote: quote.as_deref(), columns: &columns };
        let rules: Vec<FilterRule> = case["rules"].as_array().unwrap().iter().map(rule_of).collect();

        // The options each counted rule hands to core, and the WHERE of the stub conditions.
        let seen = RefCell::new(Vec::new());
        let got_where = structured_where(&rules, db, &|rule| {
            seen.borrow_mut().push(serde_json::to_value(rule_options(rule, &ctx)).expect("options"));
            Some(format!("[{}:{}]", rule.column, rule.mode.as_str()))
        });
        assert_eq!(case["where"], got_where, "where of {}", case["name"]);
        let want: Vec<Value> = case["options"].as_array().unwrap().iter().map(canonical).collect();
        let got: Vec<Value> = seen.borrow().iter().map(canonical).collect();
        assert_eq!(want, got, "options of {}", case["name"]);

        // Through core, no panic and the rules that count produce SQL (or core declines them).
        let sql = build_structured_where(&rules, &ctx);
        let counted = rules.iter().filter(|rule| rule_counts(rule, db)).count();
        if counted == 0 {
            assert_eq!(sql, "", "{}", case["name"]);
        }
    }
}

#[test]
fn every_operator_per_dialect_builds_sql_without_raw_values() {
    let columns = filter_columns();
    let hostile = "o'brien";
    for db in [
        DatabaseType::Mysql,
        DatabaseType::Postgres,
        DatabaseType::Sqlite,
        DatabaseType::SqlServer,
        DatabaseType::Oracle,
    ] {
        let ctx = RuleContext { db: Some(db), identifier_quote: None, columns: &columns };
        for mode in MODE_OPTIONS {
            let mut rule = FilterRule::new("r".into());
            rule.column = "name".into();
            rule.mode = mode;
            rule.raw_value = if mode.uses_list() { format!("{hostile}, b") } else { hostile.to_owned() };
            rule.raw_end_value = "z".into();
            let sql = rule_condition(&rule, &ctx).unwrap_or_else(|| panic!("{db:?} {mode:?} gave no SQL"));
            assert!(!sql.contains(hostile), "{db:?} {mode:?}: raw value in {sql}");
        }
    }
}

#[test]
fn column_value_filter_matches_vue() {
    let section = &fixture()["columnValueFilter"];
    for case in section["valueOptions"].as_array().expect("valueOptions") {
        let input = &case["input"];
        let data_type = input["columnInfo"]["data_type"].as_str();
        let got = value_filter_options(
            db_type(&json!({ "dbType": input["databaseType"] })),
            input["identifierQuote"].as_str(),
            input["columnName"].as_str().unwrap(),
            data_type,
            input["rawValue"].as_str().unwrap(),
        );
        assert_eq!(canonical(&case["options"]), canonical(&serde_json::to_value(got).unwrap()), "{case}");
    }
    for case in section["valuesOptions"].as_array().expect("valuesOptions") {
        let input = &case["input"];
        let got = values_filter_options(
            db_type(&json!({ "dbType": input["databaseType"] })),
            input["identifierQuote"].as_str(),
            input["columnName"].as_str().unwrap(),
            input["columnInfo"]["data_type"].as_str(),
            input["values"].as_array().unwrap().clone(),
        );
        assert_eq!(canonical(&case["options"]), canonical(&serde_json::to_value(got).unwrap()), "{case}");
    }
    for case in section["append"].as_array().expect("append") {
        let got = append_condition(case["where"].as_str(), case["condition"].as_str());
        assert_eq!(case["result"], got, "{case}");
    }
    for case in section["remove"].as_array().expect("remove") {
        let got = remove_condition(case["where"].as_str(), case["condition"].as_str());
        assert_eq!(case["result"], got, "{case}");
    }
    for case in section["replace"].as_array().expect("replace") {
        let got = replace_condition(case["where"].as_str(), case["previous"].as_str(), case["next"].as_str());
        assert_eq!(case["result"], got, "{case}");
    }
    assert_eq!(section["distinctValuesLimit"], SERVER_VALUE_LIMIT);
}

#[derive(Default)]
struct Memory(Option<String>);

impl FilterStorage for Memory {
    fn get(&self) -> Option<String> {
        self.0.clone()
    }
    fn set(&mut self, text: &str) {
        self.0 = Some(text.to_owned());
    }
    fn remove(&mut self) {
        self.0 = None;
    }
}

#[test]
fn persistence_matches_vue() {
    let section = &fixture()["filterPersistence"];
    assert_eq!(section["storageKey"], STORAGE_KEY);
    assert_eq!(section["version"], STORAGE_VERSION);
    assert_eq!(section["maxEntries"], MAX_ENTRIES);

    let (mut memory, mut storage) = (FilterMemory::default(), Memory::default());
    for step in section["ops"].as_array().expect("ops") {
        let key = step["cacheKey"].as_str().unwrap_or_default();
        let mut result = Value::Null;
        match step["op"].as_str().unwrap() {
            "save" => memory.save(&mut storage, key, state_from_value(&step["value"]).expect("a state")),
            "load" => {
                let loaded = memory.load(&storage, key, step["value"].as_str().unwrap());
                result = loaded.as_ref().map_or(Value::Null, state_to_value);
            }
            "clearTab" => memory.clear_tab(&mut storage, key),
            "dropMemory" => memory.drop_memory(),
            "setStorage" => storage.0 = Some(step["value"].as_str().unwrap().to_owned()),
            other => panic!("unknown op {other}"),
        }
        assert_eq!(step["result"], result, "result of {step}");
        let stored = storage.0.as_deref().map(|text| serde_json::from_str::<Value>(text).expect("stored JSON"));
        let want = step["stored"].as_str().map(|text| serde_json::from_str::<Value>(text).expect("recorded JSON"));
        assert_eq!(want, stored, "stored after {step}");
    }

    // The 128-entry LRU: 130 saves keep 2..=129.
    let (mut memory, mut storage) = (FilterMemory::default(), Memory::default());
    for index in 0..130 {
        let state = FilterState { scope_key: format!("s{index}"), ..FilterState::default() };
        memory.save(&mut storage, &format!("lru{index}"), state);
    }
    let kept = memory.keys();
    assert_eq!(kept.len(), section["lruCount"].as_u64().unwrap() as usize);
    assert_eq!(section["lruKeptFirst"], kept[0]);
    assert_eq!(section["lruKeptLast"], *kept.last().unwrap());

    for case in section["scopeKeys"].as_array().expect("scopeKeys") {
        let props = &case["props"];
        let meta = &props["tableMeta"];
        let columns: Vec<&str> = meta["columns"]
            .as_array()
            .map(|columns| columns.iter().filter_map(|column| column["name"].as_str()).collect())
            .unwrap_or_default();
        let text = |value: &Value| value.as_str().unwrap_or("").to_owned();
        assert_eq!(
            case["cacheKey"],
            cache_key(
                props["cacheKey"].as_str(),
                &text(&props["connectionId"]),
                &text(&props["database"]),
                &text(&props["context"]),
                &text(&meta["schema"]),
                &text(&meta["tableName"]),
            ),
            "{case}"
        );
        assert_eq!(
            case["scopeKey"],
            scope_key(
                &text(&props["connectionId"]),
                &text(&props["database"]),
                &text(&props["schema"]),
                &text(&props["context"]),
                &text(&meta["schema"]),
                &text(&meta["tableName"]),
                &columns,
            ),
            "{case}"
        );
    }
}

#[test]
fn cell_filter_menu_matches_vue() {
    let want = &fixture()["cellFilterMenu"];
    let en = i18n();
    let menu = filter_submenu();
    assert_eq!(want["label"], en.translate(menu.key, &[]));
    assert_eq!(want["icon"], "Filter");
    assert!(menu.action.is_none(), "the parent only opens the submenu");

    // The recorded rows, separators included, against the children (`separator_before` is the
    // separator row that precedes an entry).
    let mut got: Vec<(String, Option<String>, bool)> = Vec::new();
    for child in &menu.children {
        if child.separator_before {
            got.push((String::new(), None, true));
        }
        let action = match child.action {
            Some(GridMenuAction::FilterBy(mode)) => Some(mode.as_str().to_owned()),
            Some(GridMenuAction::ClearFilter) => Some("clear".to_owned()),
            other => panic!("unexpected action {other:?}"),
        };
        got.push((en.translate(child.key, &[]), action, false));
    }
    let recorded: Vec<(String, Option<String>, bool)> = want["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (text(&item["label"]), item["action"].as_str().map(str::to_owned), item["separator"].as_bool().unwrap())
        })
        .collect();
    assert_eq!(recorded, got);

    // It shows when the table's metadata is there (`canUseWhereSearch`).
    assert!(want["canUseWhereSearch"].as_str().unwrap().contains("props.tableMeta"));
}
