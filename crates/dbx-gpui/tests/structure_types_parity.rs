//! Replays the data-type, help, MySQL and template sections of `tests/fixtures/structure-parity.json`
//! (`scripts/gpui/structure-parity.mjs`, plan P3.3 Task 1) against `dbx_gpui::structure::{data_types,
//! type_help, mysql, templates}` (plan P3.3 Task 3).
//!
//! Results compare as JSON after recursively dropping null-valued keys (ruling R4).

use std::collections::{BTreeSet, HashMap};

use dbx_core::db_admin_sql::{build_mysql_auto_increment_sql, MysqlAutoIncrementSqlOptions};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::table_structure_sql::TableStructureCapabilities;
use dbx_core::types::QueryResult;
use dbx_gpui::sql::completion::parse_database_type;
use dbx_gpui::structure::capabilities::{structure_capabilities, StructureCaps};
use dbx_gpui::structure::data_types::{
    column_editor_controls, combine_data_type, combine_data_type_for_database,
    combine_data_type_for_database_with_length_unit, combine_postgres_geometry_type, data_type_base_input_value,
    data_type_length_input_value, data_type_length_unit_options, data_type_length_unit_value, data_type_options,
    default_new_column_data_type, default_value_presets, get_default_length_for_type, index_type_options,
    is_dameng_identity_compatible_data_type, is_data_type_length_disabled, is_mysql_character_data_type,
    is_mysql_enum_data_type, is_postgres_geometry_data_type, is_sql_server_identity_compatible_data_type,
    merge_data_type_options, mysql_enum_data_type, normalize_data_type_params, postgres_geometry_srid_value,
    postgres_geometry_type_value, restore_character_length_units_after_save, split_data_type,
    supports_table_structure_extended_properties, trigger_timing_options, DataTypeDefaultOptions, LengthUnit,
    FOREIGN_KEY_ACTION_OPTIONS, POSTGRES_GEOMETRY_TYPES, TRIGGER_EVENT_OPTIONS,
};
use dbx_gpui::structure::draft::ColumnDraft;
use dbx_gpui::structure::mysql::{
    build_mysql_auto_increment_counter_statement, can_edit_mysql_auto_increment_counter,
    mysql_auto_increment_counter_draft, mysql_table_collation_sql, mysql_table_engine_draft, mysql_table_engine_sql,
    mysql_table_engine_sql_option, mysql_utf8_literal, parse_mysql_table_collation, parse_mysql_table_engine_metadata,
    refresh_mysql_auto_increment_counter_draft, refresh_mysql_table_engine_draft, supports_mysql_table_engine,
    MysqlAutoIncrementCounterDraft, MysqlTableEngineDraft, MysqlTableEngineMetadata, MYSQL_STORAGE_ENGINES_SQL,
};
use dbx_gpui::structure::templates::{create_table_column_template_drafts, PRESET_FIELDS_TEMPLATE_ID};
use dbx_gpui::structure::type_help::{
    data_type_tooltip_keys, gaussdb_m_type_display_name, mysql_data_type_help, postgres_data_type_help,
    sqlite_data_type_help, MysqlProduct,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Map, Value};

const TSS: &str = "lib/table/tableStructureEditorState.ts";
const MTE: &str = "lib/table/mysqlTableEngine.ts";
const MTC: &str = "lib/table/mysqlTableCollation.ts";
const MAC: &str = "lib/table/mysqlAutoIncrementCounter.ts";
const MH: &str = "lib/table/mysqlDataTypeHelp.ts";
const PH: &str = "lib/table/postgresDataTypeHelp.ts";
const SH: &str = "lib/table/sqliteDataTypeHelp.ts";

/// Dialects with no static type list (plan ruling R6 / owner ruling Q1). `access` aliases `h2`.
/// Their dynamic `list_data_types` result still applies; every other database type has the Vue list.
const R6_EXEMPT: &[&str] = &["dameng", "manticoresearch", "questdb", "xugu", "duckdb", "h2", "access"];

/// TSS functions this task replays from `harvest`.
const TSS_FUNCTIONS: &[&str] = &[
    "splitDataType",
    "dataTypeLengthInputValue",
    "dataTypeBaseInputValue",
    "combineDataTypeForDatabase",
    "isDataTypeLengthDisabled",
    "isMysqlEnumDataType",
    "mysqlEnumDataType",
    "getDataTypeLengthUnitOptions",
    "dataTypeLengthUnitValue",
    "combineDataTypeForDatabaseWithLengthUnit",
    "restoreCharacterLengthUnitsAfterSave",
    "getDefaultLengthForType",
    "defaultNewColumnDataType",
    "isSqlServerIdentityCompatibleDataType",
    "isDamengIdentityCompatibleDataType",
    "isMysqlCharacterDataType",
    "combinePostgresGeometryType",
    "postgresGeometryTypeValue",
    "postgresGeometrySridValue",
    "isPostgresGeometryDataType",
];

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-parity.json")).expect("valid fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// A fixture database type: `null`/missing is `None`; every name must parse.
fn db(value: &Value) -> Option<DatabaseType> {
    value.as_str().map(|name| {
        parse_database_type(name).unwrap_or_else(|| panic!("fixture database type {name} has no DatabaseType"))
    })
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn strings(value: &Value) -> Vec<String> {
    arr(value).iter().map(|item| item.as_str().expect("string item").to_string()).collect()
}

fn parse<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone())
        .unwrap_or_else(|error| panic!("fixture value does not parse ({error}): {value}"))
}

fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("serializable")
}

/// Ruling R4: drop null-valued object keys at every depth.
fn drop_nulls(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter().filter(|(_, item)| !item.is_null()).map(|(key, item)| (key.clone(), drop_nulls(item))).collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(drop_nulls).collect()),
        other => other.clone(),
    }
}

fn same_json(actual: &Value, expected: &Value) -> bool {
    drop_nulls(actual) == drop_nulls(expected)
}

/// A partial spec connection (`{ db_type, driver_profile }`) as a full `ConnectionConfig`.
fn config(fields: &Value) -> ConnectionConfig {
    let mut base = json!({ "id": "c", "name": "c", "host": "", "port": 0, "username": "", "password": "" });
    let object: &mut Map<String, Value> = base.as_object_mut().expect("object");
    object.extend(fields.as_object().expect("connection object").clone());
    serde_json::from_value(base).expect("valid connection config")
}

/// Partial draft arguments are filled with Vue's falsy values before parsing.
fn column_draft(value: &Value) -> ColumnDraft {
    let mut base = json!({
        "id": "", "name": "", "dataType": "", "isNullable": false, "defaultValue": "", "comment": "",
        "isPrimaryKey": false, "extra": {}, "markedForDrop": false,
    });
    for (key, item) in value.as_object().expect("column draft object") {
        base[key] = item.clone();
    }
    parse(&base)
}

fn column_drafts(value: &Value) -> Vec<ColumnDraft> {
    arr(value).iter().map(column_draft).collect()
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

fn unit_json(unit: Option<LengthUnit>) -> Value {
    json!(unit.map_or("", LengthUnit::as_str))
}

/// Vue's `unit?.trim().toUpperCase()` reduced to the typed unit (`TSS:1195-1197`).
fn parse_unit(value: &Value) -> Option<LengthUnit> {
    match value.as_str().map(|unit| unit.trim().to_uppercase()).as_deref() {
        Some("BYTE") => Some(LengthUnit::Byte),
        Some("CHAR") => Some(LengthUnit::Char),
        _ => None,
    }
}

/// Runs one TSS function on the fixture arguments; `None` for a function this test does not replay.
fn replay_tss(name: &str, args: &[Value]) -> Option<Value> {
    let arg = |index: usize| args.get(index).unwrap_or(&Value::Null);
    let result = match name {
        "splitDataType" => {
            let parts = split_data_type(text(arg(0)));
            json!({ "baseType": parts.base_type, "params": parts.params })
        }
        "dataTypeLengthInputValue" => json!(data_type_length_input_value(db(arg(0)), text(arg(1)))),
        "dataTypeBaseInputValue" => json!(data_type_base_input_value(db(arg(0)), text(arg(1)))),
        "combineDataTypeForDatabase" => json!(combine_data_type_for_database(db(arg(0)), text(arg(1)), text(arg(2)))),
        "isDataTypeLengthDisabled" => json!(is_data_type_length_disabled(db(arg(0)), text(arg(1)))),
        "isMysqlEnumDataType" => json!(is_mysql_enum_data_type(db(arg(0)), text(arg(1)))),
        "mysqlEnumDataType" => json!(mysql_enum_data_type(&strings(arg(0)))),
        "getDataTypeLengthUnitOptions" => {
            json!(data_type_length_unit_options(db(arg(0)), text(arg(1)))
                .iter()
                .map(|unit| unit.as_str())
                .collect::<Vec<_>>())
        }
        "dataTypeLengthUnitValue" => unit_json(data_type_length_unit_value(db(arg(0)), text(arg(1)))),
        "combineDataTypeForDatabaseWithLengthUnit" => json!(combine_data_type_for_database_with_length_unit(
            db(arg(0)),
            text(arg(1)),
            text(arg(2)),
            parse_unit(arg(3))
        )),
        "restoreCharacterLengthUnitsAfterSave" => {
            let saved: HashMap<String, String> =
                arr(arg(2)).iter().map(|pair| (text(&pair[0]).to_string(), text(&pair[1]).to_string())).collect();
            to_json(&restore_character_length_units_after_save(db(arg(0)), column_drafts(arg(1)), &saved))
        }
        "getDefaultLengthForType" => {
            let opts = DataTypeDefaultOptions { mysql8_safe: arg(2)["omitMysqlDeprecatedDefaults"] == json!(true) };
            json!(get_default_length_for_type(db(arg(0)), text(arg(1)), opts))
        }
        // The fixture calls it with the database type only: the static list is the fallback.
        "defaultNewColumnDataType" => json!(default_new_column_data_type(db(arg(0)), &[])),
        "isSqlServerIdentityCompatibleDataType" => json!(is_sql_server_identity_compatible_data_type(text(arg(0)))),
        "isDamengIdentityCompatibleDataType" => json!(is_dameng_identity_compatible_data_type(text(arg(0)))),
        "isMysqlCharacterDataType" => json!(is_mysql_character_data_type(text(arg(0)))),
        "combinePostgresGeometryType" => {
            json!(combine_postgres_geometry_type(text(arg(0)), text(arg(1)), text(arg(2))))
        }
        "postgresGeometryTypeValue" => json!(postgres_geometry_type_value(text(arg(0)))),
        "postgresGeometrySridValue" => json!(postgres_geometry_srid_value(text(arg(0)))),
        "isPostgresGeometryDataType" => json!(is_postgres_geometry_data_type(db(arg(0)), text(arg(1)))),
        _ => return None,
    };
    Some(result)
}

/// `defaultNewColumnDataType` for an R6-exempt type needs Vue's list, which is not ported.
fn is_exempt(db: Option<DatabaseType>) -> bool {
    db.is_some_and(|db| R6_EXEMPT.contains(&db.as_str()))
}

#[test]
fn data_type_functions_match_vue() {
    let fixture = fixture();
    let mut mismatches = Mismatches::default();
    let mut replayed: BTreeSet<String> = BTreeSet::new();

    for case in arr(&fixture["harvest"]) {
        if text(&case["module"]) != TSS {
            continue;
        }
        let name = text(&case["fn"]);
        if !TSS_FUNCTIONS.contains(&name) {
            continue;
        }
        let args = arr(&case["args"]);
        if name == "defaultNewColumnDataType" && is_exempt(db(&args[0])) {
            continue;
        }
        let actual = replay_tss(name, args).unwrap_or_else(|| panic!("no dispatch for {name}"));
        mismatches.check(same_json(&actual, &case["result"]), || {
            format!("{name}({}) = {actual}, Vue {}", Value::Array(args.to_vec()), case["result"])
        });
        replayed.insert(name.to_string());
    }
    for name in TSS_FUNCTIONS {
        // `defaultNewColumnDataType` is also replayed per database type below.
        assert!(replayed.contains(*name) || *name == "defaultNewColumnDataType", "{name} has no harvested case");
    }

    // The TSS exports no spec calls (fixture `helpers`).
    for case in arr(&fixture["helpers"]) {
        let name = text(&case["fn"]);
        let args = arr(&case["args"]);
        let arg = |index: usize| args.get(index).unwrap_or(&Value::Null);
        let actual = match name {
            "combineDataType" => json!(combine_data_type(text(arg(0)), text(arg(1)))),
            "normalizeDataTypeParams" => json!(normalize_data_type_params(db(arg(0)), text(arg(1)), text(arg(2)))),
            "supportsTableStructureExtendedProperties" => {
                json!(supports_table_structure_extended_properties(db(arg(0))))
            }
            _ => continue,
        };
        mismatches.check(same_json(&actual, &case["result"]), || {
            format!("helper {name}({}) = {actual}, Vue {}", Value::Array(args.to_vec()), case["result"])
        });
    }

    // Every `dataTypes` per-option case: the length model is universal, so all types replay it.
    for entry in arr(&fixture["dataTypes"]["perType"]) {
        let kind = db(&entry["databaseType"]);
        let name = text(&entry["databaseType"]);
        let controls = column_editor_controls(kind);
        let expected = &entry["controls"];
        mismatches.check(
            json!([controls.length, controls.nullable, controls.primary_key, controls.default_value, controls.comment])
                == json!([
                    expected["length"],
                    expected["nullable"],
                    expected["primaryKey"],
                    expected["defaultValue"],
                    expected["comment"]
                ]),
            || format!("{name}: editor controls {controls:?}, Vue {expected}"),
        );
        // The R6-exempt types keep Vue's own default (`TEXT`, `VARCHAR(255)`, …) only through the
        // dynamic list; the static fallback is not ported for them.
        if !is_exempt(kind) {
            let actual = default_new_column_data_type(kind, &[]);
            mismatches.check(actual == text(&entry["defaultNewColumnDataType"]), || {
                format!("{name}: default new column type {actual}, Vue {}", entry["defaultNewColumnDataType"])
            });
        }
        for case in arr(&entry["cases"]) {
            let raw = text(&case["raw"]);
            let parts = split_data_type(raw);
            let units: Vec<&str> = data_type_length_unit_options(kind, raw).iter().map(|unit| unit.as_str()).collect();
            let actual = json!({
                "split": { "baseType": parts.base_type, "params": parts.params },
                "baseInput": data_type_base_input_value(kind, raw),
                "lengthInput": data_type_length_input_value(kind, raw),
                "lengthDisabled": is_data_type_length_disabled(kind, &parts.base_type),
                "defaultLength": get_default_length_for_type(kind, &parts.base_type, DataTypeDefaultOptions::default()),
                "defaultLengthMysql8Safe": get_default_length_for_type(kind, &parts.base_type, DataTypeDefaultOptions { mysql8_safe: true }),
                "lengthUnitOptions": units,
                "lengthUnit": unit_json(data_type_length_unit_value(kind, raw)),
            });
            let expected = json!({
                "split": case["split"], "baseInput": case["baseInput"], "lengthInput": case["lengthInput"],
                "lengthDisabled": case["lengthDisabled"], "defaultLength": case["defaultLength"],
                "defaultLengthMysql8Safe": case["defaultLengthMysql8Safe"], "lengthUnitOptions": case["lengthUnitOptions"],
                "lengthUnit": case["lengthUnit"],
            });
            mismatches.check(same_json(&actual, &expected), || format!("{name} {raw:?}: {actual}, Vue {expected}"));
        }
    }
    mismatches.finish("data type functions");
}

#[test]
fn type_lists_cover_the_nine_dialects() {
    let data_types = &fixture()["dataTypes"];
    assert!(data_type_options(None).is_empty());

    // The Q1 dialects and their aliases equal the fixture, in order (TSS:63-473). Vue has a static
    // postgres list, so postgres, firebird and iris are here too (the plan text listed them as empty).
    let expected_lists = [
        "mysql",
        "sqlite",
        "rqlite",
        "turso",
        "sqlserver",
        "oracle",
        "clickhouse",
        "informix",
        "postgres",
        "firebird",
        "iris",
        "doris",
        "starrocks",
        "goldendb",
        "sundb",
        "gbase",
        "oscar",
    ];
    for name in expected_lists {
        let entry = arr(&data_types["perType"])
            .iter()
            .find(|entry| text(&entry["databaseType"]) == name)
            .unwrap_or_else(|| panic!("fixture has no {name}"));
        let expected: Vec<String> = strings(&entry["options"]);
        let actual: Vec<&str> = data_type_options(db(&entry["databaseType"])).to_vec();
        assert!(!actual.is_empty(), "{name}: empty list");
        assert_eq!(actual, expected, "{name}: type list differs from Vue");
    }

    // Every fixture type is either one of the Q1 dialects/aliases or an explicit R6 exemption.
    for entry in arr(&data_types["perType"]) {
        let name = text(&entry["databaseType"]);
        let actual: Vec<&str> = data_type_options(db(&entry["databaseType"])).to_vec();
        if R6_EXEMPT.contains(&name) {
            assert!(actual.is_empty(), "{name}: R6 exemption must have no static list");
        } else {
            assert_eq!(actual, strings(&entry["options"]), "{name}: type list differs from Vue");
        }
    }
    for name in R6_EXEMPT {
        assert!(
            arr(&data_types["perType"]).iter().any(|entry| text(&entry["databaseType"]) == *name),
            "{name} not in fixture"
        );
    }
}

#[test]
fn type_help_matches_vue() {
    let fixture = fixture();
    let mut mismatches = Mismatches::default();

    for case in arr(&fixture["harvest"]) {
        let name = text(&case["fn"]);
        let args = arr(&case["args"]);
        let actual = match (text(&case["module"]), name) {
            (MH, "getMysqlDataTypeHelp") => {
                let product = match args.get(1).and_then(|options| options["product"].as_str()) {
                    Some("mysql") => Some(MysqlProduct::Mysql),
                    Some("mariadb") => Some(MysqlProduct::Mariadb),
                    _ => None,
                };
                mysql_help_json(text(&args[0]), product)
            }
            (PH, "getPostgresDataTypeHelp") => key_json(postgres_data_type_help(text(&args[0]))),
            (SH, "getSqliteDataTypeHelp") => key_json(sqlite_data_type_help(text(&args[0]))),
            _ => continue,
        };
        mismatches.check(same_json(&actual, &case["result"]), || {
            format!("{name}({}) = {actual}, Vue {}", args[0], case["result"])
        });
    }

    // The per-option help of every distinct data type option.
    for entry in arr(&fixture["dataTypes"]["help"]) {
        let option = text(&entry["option"]);
        for (field, actual) in [
            ("mysql", mysql_help_json(option, None)),
            ("mysqlProductMysql", mysql_help_json(option, Some(MysqlProduct::Mysql))),
            ("mysqlProductMariadb", mysql_help_json(option, Some(MysqlProduct::Mariadb))),
            ("postgres", key_json(postgres_data_type_help(option))),
            ("sqlite", key_json(sqlite_data_type_help(option))),
        ] {
            mismatches.check(same_json(&actual, &entry[field]), || {
                format!("help {field} {option:?} = {actual}, Vue {}", entry[field])
            });
        }

        // `dataTypeTooltip` (TSE:1584) joins these keys with a blank line; only the three dialects have one.
        let tooltip = |db: DatabaseType, profile: Option<&str>| data_type_tooltip_keys(Some(db), profile, option);
        let mysql_keys = |help: &Value| -> Option<Vec<String>> {
            help.is_object().then(|| {
                std::iter::once(text(&help["key"]).to_string())
                    .chain(arr(&help["warningKeys"]).iter().map(|key| text(key).to_string()))
                    .map(|key| format!("structureEditor.mysqlDataTypeHelp.{key}"))
                    .collect()
            })
        };
        mismatches.check(tooltip(DatabaseType::Mysql, None) == mysql_keys(&entry["mysql"]), || {
            format!("tooltip mysql {option:?}")
        });
        mismatches
            .check(tooltip(DatabaseType::Mysql, Some("mysql")) == mysql_keys(&entry["mysqlProductMysql"]), || {
                format!("tooltip mysql profile mysql {option:?}")
            });
        mismatches
            .check(tooltip(DatabaseType::Mysql, Some("mariadb")) == mysql_keys(&entry["mysqlProductMariadb"]), || {
                format!("tooltip mysql profile mariadb {option:?}")
            });
        mismatches.check(tooltip(DatabaseType::Mysql, Some("MariaDB")) == mysql_keys(&entry["mysql"]), || {
            format!("tooltip mysql profile is compared exactly {option:?}")
        });
        let single = |help: &Value, dialect: &str| -> Option<Vec<String>> {
            help.is_object().then(|| vec![format!("structureEditor.{dialect}DataTypeHelp.{}", text(&help["key"]))])
        };
        mismatches.check(tooltip(DatabaseType::Postgres, None) == single(&entry["postgres"], "postgres"), || {
            format!("tooltip postgres {option:?}")
        });
        mismatches.check(tooltip(DatabaseType::Sqlite, None) == single(&entry["sqlite"], "sqlite"), || {
            format!("tooltip sqlite {option:?}")
        });
        // Aliased dialects (rqlite, gaussdb, …) have no tooltip: Vue tests `databaseType === "postgres"` exactly.
        mismatches.check(data_type_tooltip_keys(Some(DatabaseType::Oracle), None, option).is_none(), || {
            format!("tooltip oracle {option:?}")
        });
        mismatches.check(data_type_tooltip_keys(None, None, option).is_none(), || format!("tooltip none {option:?}"));
    }

    // `gaussdbMTypeDisplayName` (PH:164-178) has no harvested spec; check the table by hand.
    for (input, expected) in [
        ("bpchar", "char"),
        (" INT4 ", "int"),
        ("Integer", "int"),
        ("int2", "smallint"),
        ("int8", "bigint"),
        ("int1", "tinyint"),
        ("numeric", "decimal"),
        ("float4", "float"),
        ("Double Precision", "double"),
        ("bool", "boolean"),
        ("character varying", "varchar"),
        ("character", "char"),
        ("citext", "citext"),
        (" Custom ", " Custom "),
    ] {
        mismatches
            .check(gaussdb_m_type_display_name(input) == expected, || format!("gaussdbMTypeDisplayName({input:?})"));
    }
    mismatches.finish("type help");
}

fn mysql_help_json(raw: &str, product: Option<MysqlProduct>) -> Value {
    match mysql_data_type_help(raw, product) {
        None => Value::Null,
        Some(help) if help.warning_keys.is_empty() => json!({ "key": help.key }),
        Some(help) => json!({ "key": help.key, "warningKeys": help.warning_keys }),
    }
}

fn key_json(key: Option<&'static str>) -> Value {
    key.map_or(Value::Null, |key| json!({ "key": key }))
}

#[test]
fn type_help_keys_exist_in_locales() {
    let fixture = fixture();
    let mut keys: BTreeSet<String> = BTreeSet::new();
    let mut add = |dialect: &str, key: &Value| {
        if let Some(key) = key.as_str() {
            keys.insert(format!("structureEditor.{dialect}DataTypeHelp.{key}"));
        }
    };
    let mut collect = |dialect: &str, help: &Value| {
        add(dialect, &help["key"]);
        for key in arr(&help["warningKeys"]) {
            add(dialect, key);
        }
    };
    for entry in arr(&fixture["dataTypes"]["help"]) {
        for (field, dialect) in [
            ("mysql", "mysql"),
            ("mysqlProductMysql", "mysql"),
            ("mysqlProductMariadb", "mysql"),
            ("postgres", "postgres"),
            ("sqlite", "sqlite"),
        ] {
            collect(dialect, &entry[field]);
        }
    }
    for case in arr(&fixture["harvest"]) {
        match text(&case["module"]) {
            MH => collect("mysql", &case["result"]),
            PH => collect("postgres", &case["result"]),
            SH => collect("sqlite", &case["result"]),
            _ => {}
        }
    }
    // Keys the harvest may not reach: JSON per product, every warning, and the rare PostgreSQL keys.
    for key in [
        "json",
        "jsonMysql",
        "jsonMariaDb",
        "nationalCharacter",
        "integerDisplayWidth",
        "zerofill",
        "unsignedNumeric",
        "floatPrecision",
        "floatingPointDisplay",
    ] {
        keys.insert(format!("structureEditor.mysqlDataTypeHelp.{key}"));
    }
    for key in ["array", "multirange", "jsonpath", "pgLsn", "pgSnapshot", "range", "geometry", "timetz", "timestamptz"]
    {
        keys.insert(format!("structureEditor.postgresDataTypeHelp.{key}"));
    }
    assert!(keys.len() > 60, "expected the full help key set, got {}", keys.len());

    for (name, locale) in [("en", include_str!("../locales/en.json")), ("zh-CN", include_str!("../locales/zh-CN.json"))]
    {
        let map: Map<String, Value> = serde_json::from_str(locale).expect("locale parses");
        let missing: Vec<&String> = keys.iter().filter(|key| !map.contains_key(*key)).collect();
        assert!(missing.is_empty(), "{name}.json is missing help keys: {missing:?}");
    }
}

fn query_result(value: &Value) -> QueryResult {
    parse(value)
}

fn engine_metadata(value: &Value) -> MysqlTableEngineMetadata {
    MysqlTableEngineMetadata {
        engines: strings(&value["engines"]),
        default_engine: text(&value["defaultEngine"]).to_string(),
        table_engine: text(&value["currentEngine"]).to_string(),
    }
}

fn engine_draft(value: &Value) -> MysqlTableEngineDraft {
    MysqlTableEngineDraft {
        value: text(&value["value"]).to_string(),
        original_value: text(&value["originalValue"]).to_string(),
    }
}

fn engine_draft_json(draft: &MysqlTableEngineDraft) -> Value {
    json!({ "value": draft.value, "originalValue": draft.original_value })
}

fn counter_draft(value: &Value) -> MysqlAutoIncrementCounterDraft {
    MysqlAutoIncrementCounterDraft {
        value: value["value"].as_str().map(str::to_string),
        original_value: value["originalValue"].as_str().map(str::to_string),
    }
}

fn counter_draft_json(draft: &MysqlAutoIncrementCounterDraft) -> Value {
    let mut object = Map::new();
    if let Some(value) = &draft.value {
        object.insert("value".into(), json!(value));
    }
    if let Some(value) = &draft.original_value {
        object.insert("originalValue".into(), json!(value));
    }
    Value::Object(object)
}

#[test]
fn mysql_helpers_match_vue() {
    let fixture = fixture();
    let mut mismatches = Mismatches::default();
    let mut replayed: BTreeSet<String> = BTreeSet::new();

    for case in arr(&fixture["harvest"]) {
        let module = text(&case["module"]);
        if ![MTE, MTC, MAC].contains(&module) {
            continue;
        }
        let name = text(&case["fn"]);
        let args = arr(&case["args"]);
        let arg = |index: usize| args.get(index).unwrap_or(&Value::Null);
        let flag = |index: usize| arg(index).as_bool().unwrap_or(false);
        let actual = match name {
            "mysqlTableEngineSql" => json!(mysql_table_engine_sql(text(arg(0)), text(arg(1)))),
            "parseMysqlTableEngineMetadata" => {
                let table = arg(1).is_object().then(|| query_result(arg(1)));
                let meta = parse_mysql_table_engine_metadata(&query_result(arg(0)), table.as_ref());
                let mut object = Map::new();
                object.insert("engines".into(), json!(meta.engines));
                if !meta.default_engine.is_empty() {
                    object.insert("defaultEngine".into(), json!(meta.default_engine));
                }
                if !meta.table_engine.is_empty() {
                    object.insert("currentEngine".into(), json!(meta.table_engine));
                }
                Value::Object(object)
            }
            "mysqlTableEngineDraft" => engine_draft_json(&mysql_table_engine_draft(&engine_metadata(arg(0)), flag(1))),
            "refreshMysqlTableEngineDraft" => engine_draft_json(&refresh_mysql_table_engine_draft(
                &engine_metadata(arg(0)),
                &engine_draft(arg(1)),
                flag(2),
                flag(3),
            )),
            "mysqlTableEngineSqlOption" => mysql_table_engine_sql_option(&engine_draft(arg(0)), flag(1), flag(2))
                .map_or(Value::Null, |value| json!(value)),
            "supportsMysqlTableEngine" => {
                json!(arg(0).is_object() && supports_mysql_table_engine(&config(arg(0))))
            }
            "mysqlTableCollationSql" => json!(mysql_table_collation_sql(text(arg(0)), text(arg(1)))),
            "parseMysqlTableCollation" => {
                let result = arg(0).is_object().then(|| query_result(arg(0)));
                json!(parse_mysql_table_collation(result.as_ref()))
            }
            "mysqlAutoIncrementCounterDraft" => {
                counter_draft_json(&mysql_auto_increment_counter_draft(arg(0).as_str()))
            }
            "refreshMysqlAutoIncrementCounterDraft" => counter_draft_json(&refresh_mysql_auto_increment_counter_draft(
                arg(0).as_str(),
                &counter_draft(arg(1)),
                flag(2),
            )),
            "canEditMysqlAutoIncrementCounter" => {
                json!(can_edit_mysql_auto_increment_counter(&config(arg(0)), flag(1), &column_drafts(arg(2))))
            }
            other => panic!("harvested {module} function {other} has no dispatch"),
        };
        mismatches.check(same_json(&actual, &case["result"]), || {
            format!("{name}({}) = {actual}, Vue {}", Value::Array(args.to_vec()), case["result"])
        });
        replayed.insert(name.to_string());
    }
    for name in [
        "mysqlTableEngineSql",
        "parseMysqlTableEngineMetadata",
        "mysqlTableEngineDraft",
        "refreshMysqlTableEngineDraft",
        "mysqlTableEngineSqlOption",
        "supportsMysqlTableEngine",
        "mysqlTableCollationSql",
        "parseMysqlTableCollation",
        "mysqlAutoIncrementCounterDraft",
        "refreshMysqlAutoIncrementCounterDraft",
        "canEditMysqlAutoIncrementCounter",
    ] {
        assert!(replayed.contains(name), "{name} has no harvested case");
    }

    // Constants and the utf8 literal (MTE:15, :19-23): the bytes of the UTF-8 encoding, lowercase hex.
    assert_eq!(MYSQL_STORAGE_ENGINES_SQL, "SHOW ENGINES");
    assert_eq!(mysql_utf8_literal("db'x"), "CONVERT(X'64622778' USING utf8mb4)");
    assert_eq!(mysql_utf8_literal(""), "CONVERT(X'' USING utf8mb4)");
    mismatches.finish("mysql helpers");
}

fn counter(value: Option<&str>, original: Option<&str>) -> MysqlAutoIncrementCounterDraft {
    MysqlAutoIncrementCounterDraft { value: value.map(str::to_string), original_value: original.map(str::to_string) }
}

/// Hand port of `mysqlAutoIncrementCounter.spec.ts:60-90`, the two async specs the generator skips
/// (`harvestSkipped`): `buildMysqlAutoIncrementCounterStatement` is synchronous here.
#[test]
fn auto_increment_statement_rules() {
    let skipped = arr(&fixture()["harvestSkipped"]);
    assert_eq!(skipped.len(), 2, "the generator skips exactly the two async MAC specs");

    let db = Some(DatabaseType::Mysql);
    let statement = |enabled: bool, draft: &MysqlAutoIncrementCounterDraft| {
        build_mysql_auto_increment_counter_statement(enabled, draft, db, Some("mysql"), Some("sales"), "events")
    };

    // Unchanged: no DDL (spec :72).
    assert_eq!(statement(true, &counter(Some("1"), Some("1"))), Ok(None));
    // Metadata missing: no DDL (spec :90, `originalValue: undefined, value: undefined`), also one side only.
    assert_eq!(statement(true, &counter(None, None)), Ok(None));
    assert_eq!(statement(true, &counter(Some("5"), None)), Ok(None));
    assert_eq!(statement(true, &counter(None, Some("5"))), Ok(None));
    // Disabled, or no database type: no DDL (MAC:36).
    assert_eq!(statement(false, &counter(Some("2"), Some("1"))), Ok(None));
    assert_eq!(
        build_mysql_auto_increment_counter_statement(
            true,
            &counter(Some("2"), Some("1")),
            None,
            Some("mysql"),
            None,
            "events"
        ),
        Ok(None)
    );

    // A change gives the core SQL (spec :74-75).
    let changed = statement(true, &counter(Some("18446744073709551615"), Some("1")))
        .expect("valid counter")
        .expect("a changed value emits DDL");
    assert!(changed.contains("18446744073709551615"), "{changed}");
    let core = build_mysql_auto_increment_sql(MysqlAutoIncrementSqlOptions {
        database_type: Some(DatabaseType::Mysql),
        driver_profile: Some("mysql".into()),
        schema: Some("sales".into()),
        table_name: "events".into(),
        value: "18446744073709551615".into(),
    })
    .expect("core accepts the maximum value");
    assert_eq!(changed, core);

    // A bad value gives the core error text unchanged (spec :91).
    assert_eq!(
        statement(true, &counter(Some("1e3"), Some("1"))),
        Err("AUTO_INCREMENT must be a decimal integer from 1 to 18446744073709551615.".to_string())
    );
    // A non-native profile gives the core refusal, also unchanged.
    assert_eq!(
        build_mysql_auto_increment_counter_statement(
            true,
            &counter(Some("2"), Some("1")),
            db,
            Some("mariadb"),
            None,
            "events"
        ),
        Err("Setting AUTO_INCREMENT is supported only for native MySQL connections.".to_string())
    );
}

#[test]
fn presets_and_index_types_match_vue() {
    let fixture = fixture();
    for entry in arr(&fixture["sfc"]["perConnection"]) {
        let connection = &entry["connection"];
        let kind = db(&entry["databaseType"]);
        let connection_db = db(&connection["db_type"]);
        let caps = structure_capabilities(kind, connection_db, None);
        let label = connection.to_string();
        assert_eq!(caps.dialect, text(&entry["dialect"]), "dialect of {label}");
        assert_eq!(caps.caps.index_type, entry["indexType"] == json!(true), "indexType of {label}");
        let profile = connection["driver_profile"].as_str();
        assert_eq!(
            index_type_options(&caps, profile).to_vec(),
            strings(&entry["indexTypeOptions"]),
            "index types of {label}"
        );
        let presets: Vec<Value> = default_value_presets(caps.dialect)
            .iter()
            .map(|preset| json!({ "label": preset.label, "value": preset.value }))
            .collect();
        assert_eq!(Value::Array(presets), entry["defaultValuePresets"], "default presets of {label}");
    }

    // `indexTypesByDb` (TSE:884-891), one dialect at a time, with the index-type capability on.
    let with_index_type = TableStructureCapabilities { index_type: true, ..Default::default() };
    for (dialect, expected) in fixture["sfc"]["indexTypesByDb"].as_object().expect("indexTypesByDb") {
        let dialect: &'static str = Box::leak(dialect.clone().into_boxed_str());
        let caps = StructureCaps { dialect, caps: with_index_type };
        assert_eq!(index_type_options(&caps, None).to_vec(), strings(expected), "{dialect}");
        // `index_type == false` hides the list whatever the dialect.
        let off = StructureCaps { dialect, caps: TableStructureCapabilities { index_type: false, ..with_index_type } };
        assert!(index_type_options(&off, None).is_empty(), "{dialect} with index_type off");
    }

    // The GaussDB M profile wins over the dialect, compared case-insensitively (TSE:893).
    let mysql_caps = StructureCaps { dialect: "mysql", caps: with_index_type };
    assert_eq!(index_type_options(&mysql_caps, Some("GaussDB-M")), ["UBTREE"]);
    assert_eq!(index_type_options(&mysql_caps, Some("gaussdb-m")), ["UBTREE"]);
    let off =
        StructureCaps { dialect: "mysql", caps: TableStructureCapabilities { index_type: false, ..with_index_type } };
    assert!(index_type_options(&off, Some("gaussdb-m")).is_empty());
    let unknown = StructureCaps { dialect: "unsupported", caps: with_index_type };
    assert!(index_type_options(&unknown, None).is_empty());

    // Option constants (TSE:1543-1545) and trigger timing (TSE:1544).
    assert_eq!(FOREIGN_KEY_ACTION_OPTIONS, ["", "CASCADE", "SET NULL", "RESTRICT", "NO ACTION"]);
    assert_eq!(TRIGGER_EVENT_OPTIONS, ["INSERT", "UPDATE", "DELETE"]);
    assert_eq!(trigger_timing_options(Some(DatabaseType::SqlServer)), ["AFTER", "INSTEAD OF"]);
    assert_eq!(trigger_timing_options(Some(DatabaseType::Mysql)), ["BEFORE", "AFTER"]);
    assert_eq!(trigger_timing_options(None), ["BEFORE", "AFTER"]);
    assert_eq!(POSTGRES_GEOMETRY_TYPES.len(), 15);
    assert_eq!(POSTGRES_GEOMETRY_TYPES[0], "Point");
    assert_eq!(POSTGRES_GEOMETRY_TYPES[14], "Triangle");
}

#[test]
fn merge_data_type_options_dedupes_case_insensitively() {
    let cases = arr(&fixture()["sfc"]["mergeDataTypeOptions"]);
    assert!(!cases.is_empty());
    for case in cases {
        let primary = strings(&case["primary"]);
        let fallback = strings(&case["fallback"]);
        let fallback: Vec<&str> = fallback.iter().map(String::as_str).collect();
        assert_eq!(merge_data_type_options(&primary, &fallback), strings(&case["result"]), "{case}");
    }
}

#[test]
fn column_templates_match_vue() {
    let templates = &fixture()["templates"];
    assert_eq!(PRESET_FIELDS_TEMPLATE_ID, text(&templates["presetFieldsTemplateId"]));
    let cases = arr(&templates["cases"]);
    assert!(cases.len() >= 20, "expected the full template case list, got {}", cases.len());

    for case in cases {
        let name = text(&case["name"]);
        let kind = db(&case["databaseType"]);
        let existing = strings(&case["existingColumnNames"]);
        let mut ids = strings(&case["createIds"]).into_iter();
        let mut create_id = move || ids.next().expect("createId called more often than recorded");
        let drafts = create_table_column_template_drafts(
            text(&case["templateId"]),
            kind,
            &strings(&case["columnNames"]),
            &existing,
            &mut create_id,
        );
        let actual = to_json(&drafts);
        assert!(
            same_json(&actual, &case["result"]),
            "{name} ({}): {actual}, Vue {}",
            case["databaseType"],
            case["result"]
        );
    }
    // Both unrelated-name and colliding-name outcomes are present, so the filter is really exercised.
    assert!(cases.iter().any(|case| case["existingColumnNames"].is_array() && !arr(&case["result"]).is_empty()));
    assert!(cases
        .iter()
        .any(|case| case["templateId"] != json!(PRESET_FIELDS_TEMPLATE_ID) && arr(&case["result"]).is_empty()));
}
