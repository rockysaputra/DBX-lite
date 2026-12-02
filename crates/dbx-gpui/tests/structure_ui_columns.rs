//! P3.4 Task 3: the Columns tab cells (`TableStructureEditor.vue`, "TSE"). The first half replays
//! the UI parity fixture (`tests/fixtures/structure-ui-parity.json`, `scripts/gpui/structure-ui-parity.mjs`)
//! against `structure_editor::column_rules`; the second half drives an editor over a fake metadata
//! backend in a 1280x800 window. The fakes never touch the owner's data or the Keychain.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::sql::completion::parse_database_type;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::capabilities::TableInfoTab;
use dbx_gpui::structure::data_types::{
    data_type_options, merge_data_type_options, supports_character_length_units, LengthUnit,
};
use dbx_gpui::structure::draft::{ColumnDraft, ColumnExtra};
use dbx_gpui::structure::grid_layout::{structure_density_metrics, StructureDensity};
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure::mysql::{
    can_edit_mysql_auto_increment_counter, refresh_mysql_auto_increment_counter_draft, MysqlAutoIncrementCounterDraft,
};
use dbx_gpui::structure::type_help::data_type_tooltip_keys;
use dbx_gpui::structure_editor::column_cells::{CellControl, CellEdit};
use dbx_gpui::structure_editor::column_rules::{
    add_mysql_enum_value, can_drag_column, can_drop_column, can_drop_column_at, can_edit_sql_server_identity,
    can_show_column_drag_controls, column_actions_width, column_gates, column_ordinal_indicator_width,
    counter_input_disabled, is_manticore_column_property_disabled, is_sql_server_identity_checked, length_unit_options,
    mysql_auto_increment_input, remove_mysql_enum_value, set_identity_increment, set_identity_seed, set_primary_key,
    set_sql_server_identity, show_character_set, update_column_data_type, update_column_length,
    update_column_length_unit, update_mysql_enum_value, update_postgres_geometry, uses_local_column_order,
    visible_column_fields, ColumnField, TypeUpdateOptions,
};
use dbx_gpui::structure_editor::state::EditorContext;
use dbx_gpui::structure_editor::tab::InitialTabRequest;
use dbx_gpui::structure_editor::StructureEditor;
use dbx_gpui::widgets::form_grid::{CellRef, FormGridDelegate};
use futures::future::LocalBoxFuture;
use gpui_kit::component::input::InputState;
use gpui_kit::{
    point, px, size, AppContext as _, Entity, FocusHandle, Focusable as _, Modifiers, MouseButton, TestAppContext,
    VisualTestContext,
};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// The fixture
// ---------------------------------------------------------------------------------------------

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE
        .get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-ui-parity.json")).expect("valid fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// Vue drops `undefined` keys; GPUI writes `None` as absent, so nulls compare as absent.
fn strip(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, strip(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(strip).collect()),
        other => other,
    }
}

/// An editor context of a fixture dialect (`connectionDbType`; the MySQL profile when the case has one).
fn context(db_type: &str, profile: Option<&str>, table: &str) -> EditorContext {
    let mut config = json!({
        "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    });
    if let Some(profile) = profile {
        config["driver_profile"] = json!(profile);
    }
    let config: ConnectionConfig = serde_json::from_value(config).expect("config");
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), table);
    EditorContext::new(target, config, false)
}

/// The context of a fixture case: edit mode names a table.
fn case_context(case: &Value) -> EditorContext {
    let create_mode = case["createMode"].as_bool().unwrap_or(false);
    let ctx = context(
        case["connectionDbType"].as_str().expect("connectionDbType"),
        case.get("driverProfile").and_then(Value::as_str),
        if create_mode { "" } else { "users" },
    );
    let expected = case["databaseType"].as_str().map(|name| parse_database_type(name).expect("database type"));
    assert_eq!(ctx.db(), expected, "database type of {}", case["dialect"]);
    ctx
}

fn drafts(value: &Value) -> Vec<ColumnDraft> {
    arr(value).iter().map(|draft| serde_json::from_value(draft.clone()).expect("column draft")).collect()
}

fn unit_name(unit: LengthUnit) -> &'static str {
    unit.as_str()
}

// ---------------------------------------------------------------------------------------------
// Review Focus 3: gates, fields, updates, identity
// ---------------------------------------------------------------------------------------------

/// Every `isColumn*Disabled`, `isPrimaryKeyDisabled` and `canDropColumn` over the fixture corpus,
/// per Lite and generic dialect, create mode and key state (`TSE:3276-3330`).
#[test]
fn column_cell_gates_match_vue() {
    let cases = arr(&fixture()["columnGates"]);
    assert!(cases.len() >= 9 * 2, "every Lite dialect in both modes");
    for case in cases {
        let ctx = case_context(case);
        let create_mode = case["createMode"].as_bool().unwrap();
        let columns = drafts(&case["columns"]);
        let label = format!("{} create={} corpus={}", case["dialect"], create_mode, case["corpus"]);
        let gates = arr(&case["gates"]);
        assert_eq!(gates.len(), columns.len(), "{label}");
        for (index, expected) in gates.iter().enumerate() {
            let column = &columns[index];
            let got = column_gates(column, &columns, &ctx, create_mode);
            let at = format!("{label} column {}", column.id);
            assert_eq!(got.name, expected["name"].as_bool().unwrap(), "name {at}");
            assert_eq!(got.type_, expected["type"].as_bool().unwrap(), "type {at}");
            assert_eq!(got.length, expected["length"].as_bool().unwrap(), "length {at}");
            assert_eq!(got.length_unit, expected["lengthUnit"].as_bool().unwrap(), "length unit {at}");
            assert_eq!(got.nullable, expected["nullable"].as_bool().unwrap(), "nullable {at}");
            assert_eq!(got.default_value, expected["defaultValue"].as_bool().unwrap(), "default {at}");
            assert_eq!(got.comment, expected["comment"].as_bool().unwrap(), "comment {at}");
            assert_eq!(got.charset, expected["charset"].as_bool().unwrap(), "charset {at}");
            assert_eq!(got.primary_key, expected["primaryKey"].as_bool().unwrap(), "primary key {at}");
            assert_eq!(!got.drop, expected["canDrop"].as_bool().unwrap(), "canDrop {at}");
            assert_eq!(can_drop_column(column, &ctx, create_mode), expected["canDrop"].as_bool().unwrap(), "{at}");
            assert_eq!(
                is_manticore_column_property_disabled(column, &ctx),
                expected["manticoreProperty"].as_bool().unwrap(),
                "manticore {at}"
            );
            let units: Vec<&str> = length_unit_options(column, &ctx).iter().map(|unit| unit_name(*unit)).collect();
            let want: Vec<&str> = arr(&expected["lengthUnitOptions"]).iter().map(|v| v.as_str().unwrap()).collect();
            assert_eq!(units, want, "length unit options {at}");
        }
    }
}

/// `colLabels` (`TSE:1063-1080`): Length is hidden when the controls say so (Manticore); the charset
/// and collation columns are MySQL's (Doris too); the extended properties follow the dialect.
#[test]
fn visible_fields_match_vue() {
    let section = &fixture()["columnFields"];
    for case in arr(&section["dialects"]) {
        let ctx = context(case["connectionDbType"].as_str().unwrap(), None, "users");
        let want: Vec<(String, usize)> = arr(&case["labels"])
            .iter()
            .map(|label| (label["key"].as_str().unwrap().to_string(), label["widthIndex"].as_u64().unwrap() as usize))
            .collect();
        let got: Vec<(String, usize)> =
            visible_column_fields(&ctx).iter().map(|(field, index)| (field.key().to_string(), *index)).collect();
        assert_eq!(got, want, "fields of {}", case["dialect"]);
        for label in arr(&case["labels"]) {
            let field = visible_column_fields(&ctx)
                .into_iter()
                .map(|(field, _)| field)
                .find(|field| field.key() == label["key"].as_str().unwrap())
                .expect("field");
            assert_eq!(field.label_key(), label["label"].as_str().unwrap());
        }
        assert_eq!(show_character_set(&ctx), case["showCharacterSet"].as_bool().unwrap(), "{}", case["dialect"]);
        assert_eq!(
            ctx.show_extended_properties,
            case["showExtendedProperties"].as_bool().unwrap(),
            "{}",
            case["dialect"]
        );
        assert_eq!(supports_character_length_units(ctx.db()), case["supportsCharacterLengthUnits"].as_bool().unwrap());
        let keys: Vec<&str> = want.iter().map(|(key, _)| key.as_str()).collect();
        let controls = &case["controls"];
        assert_eq!(keys.contains(&"length"), controls["length"].as_bool().unwrap(), "Length hidden by the controls");
        assert_eq!(keys.contains(&"nullable"), controls["nullable"].as_bool().unwrap());
        assert_eq!(keys.contains(&"primaryKey"), controls["primaryKey"].as_bool().unwrap());
        assert_eq!(keys.contains(&"defaultValue"), controls["defaultValue"].as_bool().unwrap());
        assert_eq!(keys.contains(&"comment"), controls["comment"].as_bool().unwrap());
        // Character set and collation belong to the MySQL family (MySQL, Doris, Manticore Search).
        let mysql_family = matches!(case["dialect"].as_str(), Some("mysql" | "doris" | "manticoresearch"));
        assert_eq!(keys.contains(&"characterSet"), mysql_family, "{}", case["dialect"]);
        assert_eq!(keys.contains(&"collation"), mysql_family, "{}", case["dialect"]);
    }
    // Extended properties exist for MySQL, the PostgreSQL family and SQL Server, and not for the others.
    let ext = |dialect: &str| {
        let ctx = context(dialect, None, "users");
        visible_column_fields(&ctx).iter().any(|(field, _)| *field == ColumnField::ExtendedProperties)
    };
    assert!(ext("mysql") && ext("postgres") && ext("sqlserver"));
    assert!(!ext("sqlite") && !ext("clickhouse") && !ext("firebird"));
}

/// The ordinal indicator and the actions column (`TSE:1036-1049`): a full em per digit.
#[test]
fn ordinal_indicator_widens_for_two_digits() {
    for case in arr(&fixture()["columnFields"]["widths"]) {
        let density = StructureDensity::parse(case["density"].as_str().unwrap()).expect("density");
        let metrics = structure_density_metrics(density);
        let rows = case["rows"].as_u64().unwrap() as usize;
        let drag = case["dragControls"].as_bool().unwrap();
        assert_eq!(
            f64::from(column_ordinal_indicator_width(metrics, rows)),
            case["ordinalIndicatorWidth"].as_f64().unwrap(),
            "{density:?} rows {rows}"
        );
        assert_eq!(
            f64::from(column_actions_width(metrics, rows, drag)),
            case["actionsWidth"].as_f64().unwrap(),
            "{density:?} rows {rows}"
        );
    }
    // `primaryKey.spec.ts:776`: a ten-row table is wider than 28 px (and wider than nine rows).
    let compact = structure_density_metrics(StructureDensity::Compact);
    assert!(column_ordinal_indicator_width(compact, 10) > 28.);
    assert!(column_ordinal_indicator_width(compact, 10) > column_ordinal_indicator_width(compact, 9));
}

fn unit_of(value: &Value) -> Option<LengthUnit> {
    match value.as_str() {
        Some("BYTE") => Some(LengthUnit::Byte),
        Some("CHAR") => Some(LengthUnit::Char),
        _ => None,
    }
}

/// `updateColumnDataType`, the length and unit edits, the enum value edits and the geometry edit
/// (`TSE:2836-2888`), each with its side effects.
#[test]
fn column_updates_match_vue() {
    let cases = arr(&fixture()["columnUpdates"]);
    assert!(cases.len() > 1000);
    for case in cases {
        let ctx = context(
            case["connectionDbType"].as_str().unwrap(),
            case.get("driverProfile").and_then(Value::as_str),
            "users",
        );
        let db = ctx.db();
        let opts = TypeUpdateOptions::of(&ctx);
        let mut column: ColumnDraft = serde_json::from_value(case["before"].clone()).expect("draft");
        let args = arr(&case["args"]);
        let fn_name = case["fn"].as_str().unwrap();
        match fn_name {
            "updateColumnDataType" => update_column_data_type(&mut column, db, args[0].as_str().unwrap(), opts),
            "updateColumnDataTypeLength" => update_column_length(&mut column, db, args[0].as_str().unwrap()),
            "updateColumnDataTypeLengthUnit" => update_column_length_unit(&mut column, db, unit_of(&args[0])),
            "updateMysqlEnumValue" => {
                // A negative index is ignored by Vue (`index < 0`); `usize` cannot hold it.
                if let Some(index) = args[0].as_u64() {
                    update_mysql_enum_value(&mut column, index as usize, args[1].as_str().unwrap());
                }
            }
            "addMysqlEnumValue" => add_mysql_enum_value(&mut column),
            "removeMysqlEnumValue" => remove_mysql_enum_value(&mut column, args[0].as_u64().unwrap() as usize),
            "updatePostgresGeometryColumn" => {
                update_postgres_geometry(&mut column, db, args[0].as_str().unwrap(), args[1].as_str().unwrap())
            }
            other => panic!("unknown fixture fn {other}"),
        }
        let got = serde_json::to_value(&column).expect("serialize");
        let after = &case["after"];
        let at = format!("{} {} {} {}", case["dialect"], fn_name, case["args"], case["before"]["id"]);
        for key in ["dataType", "isNullable", "enumValues", "characterSet", "collation", "extra"] {
            assert_eq!(
                strip(got.get(key).cloned().unwrap_or(Value::Null)),
                strip(after.get(key).cloned().unwrap_or(Value::Null)),
                "{key} after {at}"
            );
        }
    }
}

fn number_or_null(value: &Value) -> Value {
    match value.as_f64() {
        // The GPUI draft keeps an integer or nothing (dispatch ruling): a fractional value is None.
        Some(number) if number.fract() != 0.0 => Value::Null,
        _ => value.clone(),
    }
}

/// `isSqlServerIdentityChecked`, `canEditSqlServerIdentity`, `setSqlServerIdentity`,
/// `updateSqlServerIdentitySeed` / `Increment` and the sync on a type edit (`TSE:2717-2773`).
#[test]
fn identity_cases_match_vue() {
    let section = &fixture()["identity"];
    let ctx = context("sqlserver", None, "users");
    let db = ctx.db();
    for case in arr(&section["cases"]) {
        let draft: ColumnDraft = serde_json::from_value(case["draft"].clone()).expect("draft");
        let at = format!("{}", case["draft"]);
        assert_eq!(is_sql_server_identity_checked(&draft), case["checked"].as_bool().unwrap(), "checked {at}");
        assert_eq!(can_edit_sql_server_identity(&draft), case["canEdit"].as_bool().unwrap(), "canEdit {at}");
        for (on, key) in [(true, "on"), (false, "off")] {
            let mut next = draft.clone();
            set_sql_server_identity(&mut next, on);
            let got = serde_json::to_value(&next).unwrap();
            assert_eq!(strip(got["extra"].clone()), strip(case[key]["extra"].clone()), "{key} extra {at}");
            assert_eq!(got["isNullable"], case[key]["isNullable"], "{key} nullable {at}");
        }
        for seed in arr(&case["seedResults"]) {
            let raw = match &seed["value"] {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let mut with_seed = draft.clone();
            set_identity_seed(&mut with_seed, &raw);
            let mut with_increment = draft.clone();
            set_identity_increment(&mut with_increment, &raw);
            for (got, want) in [(&with_seed, &seed["seed"]), (&with_increment, &seed["increment"])] {
                let got = serde_json::to_value(got).unwrap();
                let mut want = want["extra"].clone();
                if let Some(identity) = want.get_mut("identity").and_then(Value::as_object_mut) {
                    for key in ["seed", "increment"] {
                        if let Some(value) = identity.get(key).cloned() {
                            identity.insert(key.to_string(), number_or_null(&value));
                        }
                    }
                }
                assert_eq!(strip(got["extra"].clone()), strip(want), "seed {} on {at}", seed["value"]);
            }
        }
        for sync in arr(&case["sync"]) {
            let mut next = draft.clone();
            update_column_data_type(&mut next, db, sync["base"].as_str().unwrap(), TypeUpdateOptions::of(&ctx));
            let got = serde_json::to_value(&next).unwrap();
            assert_eq!(got["dataType"], sync["after"]["dataType"], "sync type {} on {at}", sync["base"]);
            assert_eq!(
                strip(got["extra"].clone()),
                strip(sync["after"]["extra"].clone()),
                "sync extra {} on {at}",
                sync["base"]
            );
        }
    }
}

/// `canDragColumn`, `canDropColumnAt` and `canAddColumn` (`TSE:2648-2670`, `:1122`), which the grid
/// delegate also draws from (Task 4 replays the context menu and `addItemForActiveTab`).
#[test]
fn drag_rules_match_vue() {
    for case in arr(&fixture()["rowOps"]) {
        if case.get("menus").is_none() {
            continue;
        }
        let ctx = case_context(case);
        let columns = drafts(&case["columns"]);
        let (loading, saving) = (case["loading"].as_bool().unwrap(), case["saving"].as_bool().unwrap());
        let drag = can_show_column_drag_controls(&ctx);
        assert_eq!(drag, case["canShowColumnDragControls"].as_bool().unwrap(), "{}", case["dialect"]);
        assert_eq!(uses_local_column_order(&ctx), case["usesLocalTableColumnOrder"].as_bool().unwrap());
        for (index, want) in arr(&case["canDrag"]).iter().enumerate() {
            assert_eq!(
                can_drag_column(&columns, index, drag, loading, saving),
                want.as_bool().unwrap(),
                "drag {index}"
            );
        }
        for drop in arr(&case["canDrop"]) {
            let (source, insertion) = (drop["source"].as_i64().unwrap(), drop["insertion"].as_i64().unwrap());
            let want = drop["result"].as_bool().unwrap();
            // A negative source or insertion is not an index (`Number.isInteger` and the range check).
            let got = match (usize::try_from(source), usize::try_from(insertion)) {
                (Ok(source), Ok(insertion)) => can_drop_column_at(&columns, drag, loading, saving, source, insertion),
                _ => false,
            };
            assert_eq!(got, want, "{} drop {source} -> {insertion}", case["dialect"]);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// primaryKey.spec.ts, charsetCollation.spec.ts, type options
// ---------------------------------------------------------------------------------------------

fn new_column(id: &str, data_type: &str) -> ColumnDraft {
    serde_json::from_value(json!({
        "id": format!("new:{id}"), "name": id, "dataType": data_type, "isNullable": true, "defaultValue": "",
        "comment": "", "isPrimaryKey": false, "extra": {}, "markedForDrop": false,
    }))
    .expect("draft")
}

fn existing_column(name: &str, data_type: &str, primary: bool) -> ColumnDraft {
    let info: ColumnInfo = serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": !primary, "column_default": null,
        "is_primary_key": primary, "extra": null, "comment": null,
    }))
    .expect("column");
    dbx_gpui::structure::draft::create_column_drafts(&[info], parse_database_type("oracle")).pop().expect("draft")
}

/// A debug selector built at run time (`debug_bounds` takes a `&'static str`).
fn leak(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

/// `primaryKey.spec.ts:464`, `:486`, `:514`, `:523`. The Dameng cases (`:391-442`, `:529`) are R6
/// exemptions of P3.3 (the Dameng identity is not built) and are listed as skipped.
#[test]
fn primary_key_spec_cases() {
    let ctx = context("oracle", None, "users");
    // :464 an existing keyless Oracle column can take a key, which makes it NOT NULL.
    let mut keyless = existing_column("id", "number", false);
    assert!(keyless.is_nullable, "the keyless column is nullable");
    assert!(!column_gates(&keyless, std::slice::from_ref(&keyless), &ctx, false).primary_key);
    set_primary_key(&mut keyless, true);
    assert!(keyless.is_primary_key && !keyless.is_nullable);

    // :486 composing a new key: both boxes stay enabled, also once the first is checked.
    let mut columns = vec![existing_column("id", "number", false), new_column("added", "varchar2(20)")];
    assert!(columns.iter().all(|c| !column_gates(c, &columns, &ctx, false).primary_key));
    set_primary_key(&mut columns[0], true);
    assert!(!column_gates(&columns[1], &columns, &ctx, false).primary_key);
    set_primary_key(&mut columns[1], true);
    assert!(columns.iter().all(|c| c.is_primary_key && !c.is_nullable));

    // :514 an existing Oracle key and every replacement choice are disabled.
    let keyed = vec![existing_column("id", "number", true), new_column("added", "varchar2(20)")];
    assert!(keyed.iter().all(|c| column_gates(c, &keyed, &ctx, false).primary_key));

    // :523 existing OceanBase-Oracle and IRIS tables cannot add a key at all.
    for (db_type, profile) in [("oceanbase-oracle", None), ("iris", None)] {
        let ctx = context(db_type, profile, "users");
        let columns = vec![existing_column("id", "number", false)];
        assert!(column_gates(&columns[0], &columns, &ctx, false).primary_key, "{db_type}");
    }
    // Create mode composes a key on every dialect.
    let create = context("iris", None, "");
    assert!(!column_gates(&new_column("a", "int"), &[new_column("a", "int")], &create, true).primary_key);
}

/// `charsetCollation.spec.ts:394`: unsigned bigint digits are accepted, anything else is ignored and
/// the text is not rewritten.
#[test]
fn mysql_auto_increment_input_accepts_only_digits() {
    for ok in ["", "0", "10", "18446744073709551615"] {
        assert_eq!(mysql_auto_increment_input(ok).as_deref(), Some(ok));
    }
    for rejected in ["abc", "-1", "+1", "1.5", "1e3", " 1"] {
        assert_eq!(mysql_auto_increment_input(rejected), None, "{rejected}");
    }
}

/// `charsetCollation.spec.ts:354`, `:367`, `:384`, `:416`, `:424`, `:438`: when the counter is
/// editable, how a restored or refreshed draft keeps its values, and when the input stays disabled.
#[test]
fn auto_increment_counter_spec_cases() {
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": "mysql", "driver_profile": "mysql", "host": "h", "port": 1,
        "username": "", "password": "",
    }))
    .unwrap();
    // :354 the counter is editable for an existing table with a live auto-increment column.
    let mut auto = new_column("id", "int");
    auto.extra = ColumnExtra { auto_increment: Some(true), ..ColumnExtra::default() };
    assert!(can_edit_mysql_auto_increment_counter(&config, false, std::slice::from_ref(&auto)));
    assert!(!can_edit_mysql_auto_increment_counter(&config, true, std::slice::from_ref(&auto)));
    // :367 a column without auto-increment shows no counter trigger until it is checked.
    assert!(!can_edit_mysql_auto_increment_counter(&config, false, &[new_column("plain", "int")]));
    // :384 a restored dirty blank-counter draft keeps its value over a NULL server counter.
    let restored = MysqlAutoIncrementCounterDraft { value: Some("500".into()), original_value: Some(String::new()) };
    let refreshed = refresh_mysql_auto_increment_counter_draft(None, &restored, true);
    assert_eq!(refreshed.value.as_deref(), Some("500"));
    // :416 a clean restored draft refreshes from the server.
    let clean = MysqlAutoIncrementCounterDraft { value: Some("10".into()), original_value: Some("10".into()) };
    assert_eq!(refresh_mysql_auto_increment_counter_draft(Some("30"), &clean, true).value.as_deref(), Some("30"));
    // :424 a dirty value is kept while its baseline moves to the server's.
    let dirty = MysqlAutoIncrementCounterDraft { value: Some("20".into()), original_value: Some("10".into()) };
    let rebased = refresh_mysql_auto_increment_counter_draft(Some("15"), &dirty, true);
    assert_eq!((rebased.value.as_deref(), rebased.original_value.as_deref()), (Some("20"), Some("15")));
    // :438 NULL or failed optional metadata keeps the counter input disabled.
    assert!(counter_input_disabled(false, "", true, false), "NULL: no original value");
    assert!(counter_input_disabled(false, "permission denied", false, false), "a failed load");
    assert!(counter_input_disabled(true, "", false, false), "loading");
    assert!(counter_input_disabled(false, "", false, true), "saving");
    assert!(!counter_input_disabled(false, "", false, false));
}

/// `TSE:1549`: the server's types lead, trimmed, deduplicated ignoring case, empty entries dropped.
#[test]
fn type_options_merge_dynamic_first() {
    let dynamic: Vec<String> = [" Foo ", "int", "", "FOO"].map(String::from).into();
    let merged = merge_data_type_options(&dynamic, &["INT", "bigint"]);
    assert_eq!(merged, ["Foo", "int", "bigint"]);
}

/// A dialect without a type list gets `[]` static options, and the type cell takes custom text
/// (`:allow-custom="true"`).
#[test]
fn generic_dialect_type_cell_is_free_text() {
    assert!(data_type_options(Some(DatabaseType::Dameng)).is_empty());
    assert!(!data_type_options(Some(DatabaseType::Mysql)).is_empty());
}

/// `TSE:1584`: the MySQL help of `VARCHAR` is a list of locale keys the tooltip joins.
#[test]
fn type_cell_tooltip_shows_help_keys() {
    let keys = data_type_tooltip_keys(Some(DatabaseType::Mysql), Some("mysql"), "VARCHAR").expect("help");
    assert!(!keys.is_empty());
    assert!(keys.iter().all(|key| key.starts_with("structureEditor.mysqlDataTypeHelp.")), "{keys:?}");
    // No help outside MySQL, PostgreSQL and SQLite.
    assert!(data_type_tooltip_keys(Some(DatabaseType::Oracle), None, "VARCHAR").is_none());
}

// ---------------------------------------------------------------------------------------------
// The view: an editor over a fake backend
// ---------------------------------------------------------------------------------------------

fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
    Box::pin(async move { Ok(value) })
}

fn column_info(name: &str, data_type: &str, primary: bool, extra: Option<&str>) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": data_type, "is_nullable": !primary, "column_default": null,
        "is_primary_key": primary, "extra": extra, "comment": null, "numeric_precision": null,
        "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

#[derive(Default)]
struct FakeState {
    columns: RefCell<Vec<ColumnInfo>>,
    /// What `SHOW TABLE STATUS` reports as the next auto-increment value.
    counter: RefCell<Option<String>>,
    counter_calls: Cell<usize>,
    /// The next counter load waits for this signal (a load still in flight).
    counter_wait: RefCell<Option<futures::channel::oneshot::Receiver<()>>>,
    /// The `list_data_types` answers, one per call; `["tinyint"]` once they run out.
    types: RefCell<VecDeque<Vec<String>>>,
    type_calls: Cell<usize>,
}

struct Fake(Rc<FakeState>);

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        ok(())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        ok(self.0.columns.borrow().clone())
    }
    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        ok(Vec::new())
    }
    fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        ok(Vec::new())
    }
    fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        ok(Vec::new())
    }
    fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        ok(Vec::new())
    }
    fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(Some(String::new()))
    }
    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        ok(Vec::new())
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(None)
    }
    fn partition_status(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        Box::pin(async { Err("no probe".to_string()) })
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.0.counter_calls.set(self.0.counter_calls.get() + 1);
        let value = self.0.counter.borrow().clone();
        let wait = self.0.counter_wait.borrow_mut().take();
        Box::pin(async move {
            if let Some(wait) = wait {
                let _ = wait.await;
            }
            Ok(value)
        })
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.0.type_calls.set(self.0.type_calls.get() + 1);
        ok(self.0.types.borrow_mut().pop_front().unwrap_or_else(|| vec!["tinyint".to_string()]))
    }
    fn query(
        &self,
        _: &str,
        _: &str,
        _: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        Box::pin(async { Err("no query".to_string()) })
    }
}

struct NoPorts;

impl StructureApplyPorts for NoPorts {
    fn run_guarded(
        &mut self,
        _: &StructureTarget,
        _: String,
        _: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
        Box::pin(async { Guarded::Cancelled })
    }
    fn list_invalid_indexes(&mut self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        ok(Vec::new())
    }
    fn execute_batch(
        &mut self,
        _: &StructureTarget,
        _: Vec<String>,
        _: u64,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        ok(None)
    }
    fn apply_sqlite(
        &mut self,
        _: &StructureTarget,
        _: dbx_core::table_structure_sql::TableStructureSqlOptions,
        _: String,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        ok(None)
    }
    fn record_history(&mut self, _: dbx_core::history::HistoryEntry) -> LocalBoxFuture<'static, ()> {
        Box::pin(async {})
    }
    fn invalidate_caches(&mut self, _: &StructureTarget) {}
    fn clock(&self) -> Rc<dyn Clock> {
        Rc::new(SystemClock)
    }
    fn translate(&self, key: &str, _: &[(&str, &str)]) -> String {
        key.to_string()
    }
}

fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..800 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

struct Shell {
    editor: Entity<StructureEditor>,
    cx: VisualTestContext,
    fake: Rc<FakeState>,
}

/// An editor of `users` on a `db_type` connection (profile `mysql` for MySQL), in a 1280x800 window.
fn open_shell(cx: &mut TestAppContext, db_type: &str, columns: Vec<ColumnInfo>) -> Shell {
    open_shell_with(cx, db_type, columns, |_| {})
}

/// [`open_shell`] with the fake set up before the editor mounts.
fn open_shell_with(
    cx: &mut TestAppContext,
    db_type: &str,
    columns: Vec<ColumnInfo>,
    setup: impl FnOnce(&FakeState),
) -> Shell {
    let fake = Rc::new(FakeState::default());
    *fake.columns.borrow_mut() = columns;
    setup(&fake);
    let ctx = context(db_type, (db_type == "mysql").then_some("mysql"), "users");
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        cx.set_global(EditorSettingsView::defaults());
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn StructureMetadataBackend> = Rc::new(Fake(fake.clone()));
    let window = cx.add_window(move |window, cx| {
        let editor = cx.new(|cx| {
            StructureEditor::new_for_test(
                "s1".into(),
                ctx,
                InitialTabRequest::default(),
                None,
                backend,
                Rc::new(|| Box::new(NoPorts) as Box<dyn StructureApplyPorts>),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        gpui_kit::component::Root::new(editor, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let mut shell = Shell { editor, cx, fake };
    let editor = shell.editor.clone();
    shell.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
    shell.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    shell
}

impl Shell {
    fn wait(&mut self, mut done: impl FnMut(&StructureEditor) -> bool) {
        let editor = self.editor.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| done(editor.read(cx))));
    }

    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx)))
    }

    fn update(
        &mut self,
        f: impl FnOnce(&mut StructureEditor, &mut gpui_kit::Window, &mut gpui_kit::Context<StructureEditor>),
    ) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Types over the input's text as a user does: focus, select all, type. The replacement goes
    /// through `InputEvent::Change`, so the draft sees it (a silent `set_value("")` would be undone by
    /// the next draw, B4).
    fn type_into(&mut self, input: Entity<InputState>, text: &str) {
        self.cx.update(|window, _| window.activate_window());
        self.cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            })
        });
        self.cx.run_until_parked();
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    /// Focuses `input` and types `text` at its caret (no selection).
    fn type_at_caret(&mut self, input: &Entity<InputState>, text: &str) {
        self.cx.update(|window, _| window.activate_window());
        self.cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        self.cx.run_until_parked();
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    fn input_text(&mut self, input: &Entity<InputState>) -> String {
        self.cx.update(|_, cx| input.read(cx).value().to_string())
    }

    /// A forced redraw (a caret blink, a hover): what the Custom cells' sync runs on.
    fn redraw(&mut self) {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }

    /// The Tab stops the grid's delegate lists for a Custom cell.
    fn stops(&mut self, row: usize, field: ColumnField) -> Vec<FocusHandle> {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| {
            let editor = editor.read(cx);
            let col = visible_column_fields(editor.context()).iter().position(|(f, _)| *f == field).expect("field");
            let grid = editor.columns_grid().expect("grid");
            let stops = grid.read(cx).delegate().custom_focus(row, col, cx);
            stops
        })
    }

    fn focus_of(&mut self, input: &Entity<InputState>) -> FocusHandle {
        self.cx.update(|_, cx| input.read(cx).focus_handle(cx))
    }

    fn col_of(&mut self, field: ColumnField) -> usize {
        self.read(move |editor| visible_column_fields(editor.context()).iter().position(|(f, _)| *f == field))
            .expect("field")
    }

    fn column(&mut self, name: &str) -> ColumnDraft {
        let name = name.to_string();
        self.read(move |editor| {
            editor
                .state()
                .draft
                .columns
                .iter()
                .find(|c| c.name == name)
                .cloned()
                .unwrap_or_else(|| panic!("column {name}"))
        })
    }

    fn column_id(&mut self, name: &str) -> String {
        self.column(name).id
    }

    fn row_of(&mut self, name: &str) -> usize {
        let name = name.to_string();
        self.read(move |editor| editor.state().draft.columns.iter().position(|c| c.name == name).expect("row"))
    }
}

fn mysql_columns() -> Vec<ColumnInfo> {
    vec![
        column_info("id", "int", true, Some("auto_increment")),
        column_info("title", "varchar(255)", false, None),
        // The MySQL driver parses `enum_values` out of COLUMN_TYPE (`mysql.rs`), as here.
        ColumnInfo {
            enum_values: Some(vec!["a".into(), "b".into()]),
            ..column_info("status", "enum('a','b')", false, None)
        },
    ]
}

/// A dropped existing column is dimmed and its cells are disabled (`TSE:3022`, `:3276`).
#[gpui_kit::test]
fn dropped_rows_disable_their_cells(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_columns());
    assert!(shell.has("structure-pane-columns"));
    shell.update(|editor, window, cx| {
        editor.update_draft(|draft| draft.columns[1].marked_for_drop = true, window, cx);
    });
    let (ctx, columns) = shell.read(|editor| (editor.context().clone(), editor.state().draft.columns.clone()));
    let gates = column_gates(&columns[1], &columns, &ctx, false);
    assert!(gates.name && gates.type_ && gates.nullable && gates.default_value && gates.comment && gates.primary_key);
    assert!(!gates.drop, "a dropped column can be restored");

    // B6: what the grid draws. The plain cells take `CellState.disabled` from the delegate.
    let fields = [ColumnField::Name, ColumnField::Type, ColumnField::Nullable, ColumnField::PrimaryKey];
    for field in fields {
        let col = shell.col_of(field);
        let editor = shell.editor.clone();
        let disabled = shell.cx.update(|_, cx| {
            let grid = editor.read(cx).columns_grid().expect("grid");
            let disabled = grid.read(cx).delegate().cell(1, col).disabled;
            disabled
        });
        assert!(disabled, "{field:?} of the dropped row is disabled");
        let editor = shell.editor.clone();
        let live = shell.cx.update(|_, cx| {
            let grid = editor.read(cx).columns_grid().expect("grid");
            let disabled = grid.read(cx).delegate().cell(2, col).disabled;
            disabled
        });
        // Row 2 (`status`) is a live, keyless column.
        if field != ColumnField::PrimaryKey {
            assert!(!live, "{field:?} of a live row stays enabled");
        }
    }
    // The Custom inputs are drawn disabled.
    let id = columns[1].id.clone();
    for which in ["length", "default", "comment"] {
        let input = shell.read(|editor| editor.cell_input(&id, which)).expect(which);
        let disabled = shell.cx.update(|_, cx| input.read(cx).presentation().is_disabled());
        assert!(disabled, "the {which} input of the dropped row is disabled");
    }
    // Copy and the comment / preset buttons are no Tab stops and take no press; Restore is the one
    // enabled control of the actions cell.
    let restore = shell.read(|editor| editor.cell_focus(&id, CellControl::Drop)).expect("restore");
    assert_eq!(shell.stops(1, ColumnField::Actions), vec![restore], "only Restore is a stop");
    for field in [ColumnField::Length, ColumnField::DefaultValue, ColumnField::Comment] {
        assert!(shell.stops(1, field).is_empty(), "{field:?} draws nothing enabled");
    }
    let before = shell.read(|editor| editor.state().draft.columns.len());
    shell.click("column-copy-1");
    assert_eq!(shell.read(|editor| editor.state().draft.columns.len()), before, "copy is disabled");
    shell.click("column-comment-1");
    assert_eq!(shell.read(|editor| editor.open_cell_popover_name()), None, "the comment button is disabled");
}

/// `TSE:4604-4620`: the preset button opens the list and choosing one sets the default value.
#[gpui_kit::test]
fn default_preset_sets_value(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_columns());
    let row = shell.row_of("title");
    let id = shell.column_id("title");
    shell.click(leak(format!("column-presets-{row}")));
    let presets = shell.read(|editor| editor.cell_select(&id, "presets")).expect("the presets menu");
    assert!(shell.cx.update(|_, cx| presets.read(cx).is_open()), "the button opens the menu");
    // The universal presets lead: `''`, `NULL`, `0`, `1`.
    let option = leak(format!("column-presets-{id}-option-1"));
    assert!(shell.has(option));
    shell.click(option);
    assert_eq!(shell.column("title").default_value, "NULL");
    assert!(!shell.cx.update(|_, cx| presets.read(cx).is_open()), "choosing closes the menu");
    let input = shell.read(|editor| editor.cell_input(&editor.state().draft.columns[row].id, "default"));
    assert_eq!(input.map(|input| shell.cx.update(|_, cx| input.read(cx).value().to_string())).as_deref(), Some("NULL"));
}

/// `TSE:4621-4648`: the comment popover's textarea is the column's comment while it is typed in,
/// and closing it keeps it.
#[gpui_kit::test]
fn comment_popover_commits_on_close(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_columns());
    let row = shell.row_of("title");
    let id = shell.column_id("title");
    shell.click(leak(format!("column-comment-{row}")));
    assert_eq!(shell.read(|editor| editor.open_cell_popover_name()), Some((id.clone(), "comment")));
    let area = shell.read(|editor| editor.comment_textarea(&id)).expect("the popover's textarea");
    shell.cx.update(|window, cx| area.update(cx, |area, cx| area.focus(window, cx)));
    shell.cx.simulate_input("login name");
    shell.cx.run_until_parked();
    assert_eq!(shell.column("title").comment, "login name");
    shell.update(|editor, _, cx| editor.close_cell_popover_for_test(cx));
    assert_eq!(shell.read(|editor| editor.open_cell_popover_name()), None);
    assert_eq!(shell.column("title").comment, "login name");
}

/// `TSE:4514-4538`: the enum popover adds and removes values, and the data type follows.
#[gpui_kit::test]
fn enum_popover_add_and_remove_values(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_columns());
    let row = shell.row_of("status");
    let id = shell.column_id("status");
    assert_eq!(shell.column("status").enum_values, Some(vec!["a".to_string(), "b".to_string()]));
    shell.click(leak(format!("column-enum-{row}")));
    assert_eq!(shell.read(|editor| editor.open_cell_popover_name()), Some((id, "enum")));
    shell.click("column-enum-add");
    let column = shell.column("status");
    assert_eq!(column.enum_values, Some(vec!["a".to_string(), "b".to_string(), String::new()]));
    assert_eq!(column.data_type, "enum('a','b','')");
    shell.click(leak("column-enum-remove-0".to_string()));
    let column = shell.column("status");
    assert_eq!(column.enum_values, Some(vec!["b".to_string(), String::new()]));
    assert_eq!(column.data_type, "enum('b','')");
}

/// `TSE:4553-4562`: typing a SRID rewrites the geometry type.
#[gpui_kit::test]
fn geometry_srid_updates_data_type(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", vec![column_info("shape", "geometry(Point,4326)", false, None)]);
    let id = shell.column_id("shape");
    let input = shell.read(|editor| editor.cell_input(&id, "srid")).expect("SRID input");
    shell.type_into(input.clone(), "3857");
    assert_eq!(shell.column("shape").data_type, "geometry(Point,3857)");
    // B4: the next draws keep the typed text.
    shell.redraw();
    assert_eq!(shell.input_text(&input), "3857");
}

/// `charsetCollation.spec.ts:334`, `:343`: the charset and collation controls fill their column
/// instead of a fixed width.
#[gpui_kit::test]
fn charset_and_collation_fill_their_column(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_columns());
    let fields = shell.read(|editor| visible_column_fields(editor.context()));
    for field in [ColumnField::CharacterSet, ColumnField::Collation] {
        let col = fields.iter().position(|(candidate, _)| *candidate == field).expect("column");
        let cell = shell.cx.debug_bounds(leak(format!("form-grid-cell-1-{col}"))).expect("cell");
        let control = shell.cx.debug_bounds(leak(format!("form-grid-control-1-{col}"))).expect("control");
        // The control is the cell minus its horizontal padding on both sides: no fixed width cap.
        let padding = f32::from(cell.size.width) - f32::from(control.size.width);
        let metrics = structure_density_metrics(StructureDensity::Compact);
        assert!(
            padding > 0. && padding <= 4. * metrics.cell_padding_x * 4.,
            "{field:?}: control {:?} in cell {:?}",
            control.size.width,
            cell.size.width
        );
    }
}

/// `TSE:1150`: checking auto-increment on a column without a loaded counter loads it.
#[gpui_kit::test]
fn checking_auto_increment_loads_the_counter(cx: &mut TestAppContext) {
    let mut shell =
        open_shell(cx, "mysql", vec![column_info("id", "int", true, None), column_info("n", "int", false, None)]);
    let before = shell.fake.counter_calls.get();
    let id = shell.column_id("n");
    shell.update(|editor, window, cx| {
        editor.apply_cell_edit_for_test(
            &id,
            dbx_gpui::structure_editor::column_cells::CellEdit::AutoIncrement(true),
            window,
            cx,
        )
    });
    shell.wait(|editor| editor.counter_state().loaded && !editor.counter_state().loading);
    assert!(shell.fake.counter_calls.get() > before, "the counter was requested");
    assert_eq!(shell.column("n").extra.auto_increment, Some(true));
}

/// Item (b), `:option-tooltip` (`TSE:4506`, `SearchableSelect.vue:271-353`): the help panel sits
/// beside the type select's card (`gap-2`), next to the active option, follows the keyboard
/// highlight, and goes when the select closes.
#[gpui_kit::test]
fn type_help_card_follows_the_hovered_option(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_columns());
    shell.cx.update(|window, _| window.activate_window());
    assert!(!shell.has("form-grid-select-help"));
    let col = shell.col_of(ColumnField::Type);
    let row = shell.row_of("title");
    shell.click(leak(format!("form-grid-cell-{row}-{col}")));
    let select = shell.read(|editor| editor.columns_grid()).expect("grid");
    let select = shell.cx.update(|_, cx| select.read(cx).shared_select().clone());
    assert!(shell.cx.update(|_, cx| select.read(cx).is_open()), "the type select is open");
    // `activateInitialHelpOption`: the selected type's help, else the first option that has help.
    let active = shell.cx.update(|_, cx| select.read(cx).active_help_option().map(str::to_string));
    assert!(active.is_some(), "a MySQL type's help shows on open");
    shell.redraw();
    let card = shell.cx.debug_bounds("searchable-select-backdrop-card").expect("the card");
    let panel = shell.cx.debug_bounds("form-grid-select-help").expect("the help panel");
    assert!(
        (f32::from(panel.left()) - (f32::from(card.right()) + 8.)).abs() < 2.,
        "the panel is beside the card: {panel:?} {card:?}"
    );
    assert!(panel.top() >= card.top() && panel.top() < card.bottom(), "the panel is at the option's height");
    // The keyboard highlight moves the help (`activateHelpForHighlightedOption`).
    shell.cx.simulate_keystrokes("down");
    shell.cx.run_until_parked();
    let moved = shell.cx.update(|_, cx| select.read(cx).active_help_option().map(str::to_string));
    assert_ne!(moved, active, "the help follows the highlight");
    // Escape closes the select, and the help goes with it.
    shell.cx.simulate_keystrokes("escape");
    shell.cx.run_until_parked();
    assert!(!shell.cx.update(|_, cx| select.read(cx).is_open()));
    assert!(!shell.has("form-grid-select-help"), "the help closes with the select");
}

// ---------------------------------------------------------------------------------------------
// The P3.4 end-review fixes (Reviewer B, ledger items (a)-(c))
// ---------------------------------------------------------------------------------------------

fn is_focused(shell: &mut Shell, handle: &FocusHandle) -> bool {
    let handle = handle.clone();
    shell.cx.update(move |window, _| handle.is_focused(window))
}

fn focus(shell: &mut Shell, handle: &FocusHandle) {
    let handle = handle.clone();
    shell.cx.update(|window, _| window.activate_window());
    shell.cx.update(move |window, cx| window.focus(&handle, cx));
    shell.cx.run_until_parked();
}

/// A new column of `data_type`, added through the editor (Add Column, then its type).
fn add_new_column(shell: &mut Shell, data_type: &str) -> String {
    shell.update(|editor, window, cx| editor.add_column(None, window, cx));
    let id = shell.read(|editor| editor.state().draft.columns.last().expect("the new column").id.clone());
    let edit_id = id.clone();
    let base = data_type.to_string();
    shell.update(move |editor, window, cx| {
        editor.apply_cell_edit_for_test(&edit_id, CellEdit::DataType(base), window, cx)
    });
    id
}

fn column_by_id(shell: &mut Shell, id: &str) -> ColumnDraft {
    let id = id.to_string();
    shell.read(move |editor| editor.state().draft.columns.iter().find(|c| c.id == id).cloned().expect("column"))
}

/// B1: an identity input keeps a keystroke that maps to the same draft value, as Vue's
/// `:model-value` patches the input only when the prop changes.
#[gpui_kit::test]
fn identity_inputs_keep_partial_text(cx: &mut TestAppContext) {
    // PostgreSQL: BY DEFAULT, then `-` in Increment (a descending identity).
    let mut shell = open_shell(cx, "postgres", vec![column_info("id", "integer", false, None)]);
    let id = shell.column_id("id");
    let edit_id = id.clone();
    shell.update(move |editor, window, cx| {
        editor.apply_cell_edit_for_test(&edit_id, CellEdit::IdentityGeneration(Some("BY DEFAULT".into())), window, cx)
    });
    let increment = shell.read(|editor| editor.cell_input(&id, "increment")).expect("the increment input");
    shell.type_at_caret(&increment, "-");
    shell.redraw();
    assert_eq!(shell.input_text(&increment), "-", "a lone minus stays in the input");
    shell.type_at_caret(&increment, "1");
    let identity = shell.column("id").extra.identity.expect("identity");
    assert_eq!(identity.increment.map(|n| n.to_string()).as_deref(), Some("-1"));
    assert_eq!(shell.input_text(&increment), "-1");
}

/// B1: a cleared SQL Server seed stays empty (its default `1` did not change), and typing gives the
/// typed number, not `1` plus it.
#[gpui_kit::test]
fn sql_server_seed_can_be_cleared_and_retyped(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "sqlserver", vec![column_info("id", "int", true, None)]);
    let id = add_new_column(&mut shell, "int");
    let edit_id = id.clone();
    shell.update(move |editor, window, cx| {
        editor.apply_cell_edit_for_test(&edit_id, CellEdit::SqlServerIdentity(true), window, cx)
    });
    let seed = shell.read(|editor| editor.cell_input(&id, "seed")).expect("the seed input");
    assert_eq!(shell.input_text(&seed), "1");
    shell.cx.update(|window, _| window.activate_window());
    let target = seed.clone();
    shell.cx.update(move |window, cx| {
        target.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        })
    });
    shell.cx.simulate_keystrokes("backspace");
    shell.cx.run_until_parked();
    shell.redraw();
    assert_eq!(shell.input_text(&seed), "", "the cleared seed stays empty");
    shell.type_at_caret(&seed, "5");
    let identity = column_by_id(&mut shell, &id).extra.identity.expect("identity");
    assert_eq!(identity.seed.map(|n| n.to_string()).as_deref(), Some("5"));
    assert_eq!(shell.input_text(&seed), "5");
}

/// B2: a Custom cell's Tab stops are what it draws enabled, in DOM order.
#[gpui_kit::test]
fn custom_focus_matches_drawn_enabled_inputs(cx: &mut TestAppContext) {
    // MySQL: an enum column draws its values button (no length input); a `set` column's length
    // input is disabled (`isDataTypeLengthDisabled`: only enum and set on MySQL); a `varchar`
    // column's is a stop.
    let mut columns = mysql_columns();
    columns.push(column_info("body", "set('x','y')", false, None));
    let mut shell = open_shell(cx, "mysql", columns);
    let status = shell.column_id("status");
    let enum_button = shell.read(|editor| editor.cell_focus(&status, CellControl::Enum)).expect("enum button");
    let row = shell.row_of("status");
    assert_eq!(shell.stops(row, ColumnField::Length), vec![enum_button], "enum: the values button only");
    let row = shell.row_of("body");
    assert!(shell.stops(row, ColumnField::Length).is_empty(), "set: the disabled length input is no stop");
    let title = shell.column_id("title");
    let length = shell.read(|editor| editor.cell_input(&title, "length")).expect("length input");
    let length = shell.focus_of(&length);
    let row = shell.row_of("title");
    assert_eq!(shell.stops(row, ColumnField::Length), vec![length]);
    // The extended cell: AUTO_INCREMENT, then ON UPDATE (no counter button without a counter).
    let auto = shell.read(|editor| editor.cell_focus(&title, CellControl::AutoIncrement)).expect("auto");
    let on_update = shell.read(|editor| editor.cell_focus(&title, CellControl::OnUpdate)).expect("on update");
    assert_eq!(shell.stops(row, ColumnField::ExtendedProperties), vec![auto, on_update]);

    // SQL Server: the identity box, then seed and increment while it is checked; none once it is not.
    let mut shell = open_shell(cx, "sqlserver", vec![column_info("id", "int", true, None)]);
    let id = add_new_column(&mut shell, "int");
    let row = shell.read(|editor| editor.state().draft.columns.len() - 1);
    let check = shell.read(|editor| editor.cell_focus(&id, CellControl::IdentityCheck)).expect("identity box");
    assert_eq!(shell.stops(row, ColumnField::ExtendedProperties), vec![check.clone()]);
    let edit_id = id.clone();
    shell.update(move |editor, window, cx| {
        editor.apply_cell_edit_for_test(&edit_id, CellEdit::SqlServerIdentity(true), window, cx)
    });
    let seed = shell.read(|editor| editor.cell_input(&id, "seed")).expect("seed");
    let increment = shell.read(|editor| editor.cell_input(&id, "increment")).expect("increment");
    let (seed, increment) = (shell.focus_of(&seed), shell.focus_of(&increment));
    assert_eq!(shell.stops(row, ColumnField::ExtendedProperties), vec![check.clone(), seed, increment]);
    let edit_id = id.clone();
    shell.update(move |editor, window, cx| {
        editor.apply_cell_edit_for_test(&edit_id, CellEdit::SqlServerIdentity(false), window, cx)
    });
    assert_eq!(shell.stops(row, ColumnField::ExtendedProperties), vec![check], "the hidden inputs are gone");

    // SQLite: an existing column's default cannot change, so neither its input nor presets is a stop.
    let mut shell = open_shell(cx, "sqlite", vec![column_info("id", "INTEGER", true, None)]);
    assert!(shell.stops(0, ColumnField::DefaultValue).is_empty(), "the SQLite default is disabled");
}

/// B2, the view: from the Type cell of a PostGIS row, Tab goes to the geometry type select, then to
/// the SRID input (the undrawn length input is skipped).
#[gpui_kit::test]
fn tab_from_type_reaches_the_geometry_controls(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", vec![column_info("shape", "geometry(Point,4326)", false, None)]);
    shell.cx.update(|window, _| window.activate_window());
    let id = shell.column_id("shape");
    let col = shell.col_of(ColumnField::Type);
    let grid = shell.read(|editor| editor.columns_grid()).expect("grid");
    shell.cx.update(|window, cx| grid.update(cx, |grid, cx| grid.focus_cell(CellRef { row: 0, col }, window, cx)));
    shell.cx.run_until_parked();
    let geometry = shell.read(|editor| editor.cell_select(&id, "geometry")).expect("geometry select");
    let trigger = shell.cx.update(|_, cx| geometry.read(cx).trigger_focus_handle().clone());
    shell.cx.simulate_keystrokes("tab");
    shell.cx.run_until_parked();
    assert!(is_focused(&mut shell, &trigger), "Tab lands on the geometry type select");
    let srid = shell.read(|editor| editor.cell_input(&id, "srid")).expect("SRID input");
    let srid = shell.focus_of(&srid);
    shell.cx.simulate_keystrokes("tab");
    shell.cx.run_until_parked();
    assert!(is_focused(&mut shell, &srid), "then on the SRID input");
}

/// B7 (`TSE:1599-1630`, `:3925`): an empty type list is not cached, so the next activation asks
/// again and the server's types arrive.
#[gpui_kit::test]
fn dynamic_types_retry_after_empty_load(cx: &mut TestAppContext) {
    let mut shell = open_shell_with(cx, "mysql", mysql_columns(), |fake| {
        fake.types.borrow_mut().extend([Vec::new(), vec!["custom_t".to_string()]]);
    });
    let fake = shell.fake.clone();
    wait_until(&mut shell.cx, |_| fake.type_calls.get() >= 1);
    shell.cx.run_until_parked();
    assert!(shell.read(|editor| editor.dynamic_type_options()).is_empty(), "the first answer was empty");
    shell.update(|editor, window, cx| editor.on_reactivated(window, cx));
    shell.wait(|editor| editor.dynamic_type_options().iter().any(|option| option == "custom_t"));
    assert_eq!(shell.fake.type_calls.get(), 2, "asked once more");
}

/// B8: reka's `PopoverContent` focuses its first tabbable on open, and Escape gives the focus back
/// to the trigger.
#[gpui_kit::test]
fn comment_popover_focuses_textarea(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_columns());
    shell.cx.update(|window, _| window.activate_window());
    let row = shell.row_of("title");
    let id = shell.column_id("title");
    shell.click(leak(format!("column-comment-{row}")));
    shell.cx.simulate_input("x");
    shell.cx.run_until_parked();
    assert_eq!(shell.column("title").comment, "x", "the textarea had the focus without a call");
    shell.cx.simulate_keystrokes("escape");
    shell.cx.run_until_parked();
    assert_eq!(shell.read(|editor| editor.open_cell_popover_name()), None);
    let button = shell.read(|editor| editor.cell_focus(&id, CellControl::Comment)).expect("comment button");
    assert!(is_focused(&mut shell, &button), "the focus is back on the button");
    // The enum popover's first tabbable is its "Add value" button: Enter adds a value.
    let row = shell.row_of("status");
    shell.click(leak(format!("column-enum-{row}")));
    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    assert_eq!(shell.column("status").enum_values.map(|values| values.len()), Some(3));
}

/// B9 (`TSE:4728-4731`): the counter input's placeholder follows the load.
#[gpui_kit::test]
fn counter_placeholder_follows_loading(cx: &mut TestAppContext) {
    let mut shell = open_shell(
        cx,
        "mysql",
        vec![column_info("id", "int", true, Some("auto_increment")), column_info("n", "int", false, None)],
    );
    shell.wait(|editor| !editor.counter_state().loading);
    // The next counter load stays in flight until `release` fires.
    let (release, wait) = futures::channel::oneshot::channel::<()>();
    *shell.fake.counter_wait.borrow_mut() = Some(wait);
    let n = shell.column_id("n");
    shell.update(move |editor, window, cx| {
        editor.apply_cell_edit_for_test(&n, CellEdit::AutoIncrement(true), window, cx)
    });
    assert!(shell.read(|editor| editor.counter_state().loading), "the counter is loading");
    let row = shell.row_of("id");
    shell.click(leak(format!("column-counter-{row}")));
    let loading = shell.cx.update(|_, cx| dbx_gpui::i18n::t(cx, "common.loading"));
    let placeholder = shell.cx.update(|_, cx| shell_placeholder(&shell.editor, cx));
    assert_eq!(placeholder, Some(loading), "Loading while the load is in flight");
    let _ = release.send(());
    shell.wait(|editor| !editor.counter_state().loading);
    shell.redraw();
    let placeholder = shell.cx.update(|_, cx| shell_placeholder(&shell.editor, cx));
    assert_eq!(placeholder.as_deref(), Some("—"), "the dash once the load is done");
}

fn shell_placeholder(editor: &Entity<StructureEditor>, cx: &gpui_kit::App) -> Option<gpui_kit::SharedString> {
    editor.read(cx).counter_input_placeholder(cx)
}

/// Item (a): the unit `Select` is a Tab stop of its cell; ArrowDown opens it, the arrows move, Enter
/// chooses and the focus goes back to the trigger; a closed trigger's typeahead chooses.
#[gpui_kit::test]
fn unit_select_takes_the_keyboard(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "oracle", vec![column_info("name", "varchar2(20)", false, None)]);
    let id = shell.column_id("name");
    let unit = shell.read(|editor| editor.cell_select(&id, "unit")).expect("the unit select");
    let trigger = shell.cx.update(|_, cx| unit.read(cx).trigger_focus_handle().clone());
    let length = shell.read(|editor| editor.cell_input(&id, "length")).expect("length");
    let length = shell.focus_of(&length);
    assert_eq!(shell.stops(0, ColumnField::Length), vec![length, trigger.clone()], "input, then the unit");
    focus(&mut shell, &trigger);
    shell.cx.simulate_keystrokes("down");
    shell.cx.run_until_parked();
    assert!(shell.cx.update(|_, cx| unit.read(cx).is_open()), "ArrowDown opens the list");
    assert_eq!(shell.cx.update(|_, cx| unit.read(cx).highlight()), Some(0), "the selected Default");
    shell.cx.simulate_keystrokes("down");
    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    assert!(!shell.cx.update(|_, cx| unit.read(cx).is_open()));
    assert!(shell.column("name").data_type.to_uppercase().contains("BYTE"), "{}", shell.column("name").data_type);
    shell.redraw();
    assert!(is_focused(&mut shell, &trigger), "the focus is back on the trigger");
    // Typeahead on the closed trigger chooses the next match.
    shell.cx.simulate_keystrokes("c");
    shell.cx.run_until_parked();
    assert!(shell.column("name").data_type.to_uppercase().contains("CHAR)"), "{}", shell.column("name").data_type);
}

/// Item (a): the PostgreSQL identity `Select`: Space opens it, typeahead moves the highlight, Enter
/// chooses; Escape closes it with the focus on the trigger.
#[gpui_kit::test]
fn identity_select_takes_the_keyboard(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", vec![column_info("id", "integer", false, None)]);
    let id = shell.column_id("id");
    let select = shell.read(|editor| editor.cell_select(&id, "identity")).expect("the identity select");
    let trigger = shell.cx.update(|_, cx| select.read(cx).trigger_focus_handle().clone());
    assert_eq!(shell.stops(0, ColumnField::ExtendedProperties), vec![trigger.clone()]);
    focus(&mut shell, &trigger);
    shell.cx.simulate_keystrokes("space");
    shell.cx.run_until_parked();
    assert!(shell.cx.update(|_, cx| select.read(cx).is_open()), "Space opens the list");
    shell.cx.simulate_keystrokes("b");
    shell.cx.run_until_parked();
    assert_eq!(shell.cx.update(|_, cx| select.read(cx).highlight()), Some(1), "typeahead: BY DEFAULT");
    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    let generation = shell.column("id").extra.identity.and_then(|identity| identity.generation);
    assert_eq!(generation.as_deref(), Some("BY DEFAULT"));
    shell.redraw();
    focus(&mut shell, &trigger);
    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    shell.cx.simulate_keystrokes("escape");
    shell.cx.run_until_parked();
    shell.redraw();
    assert!(!shell.cx.update(|_, cx| select.read(cx).is_open()));
    assert!(is_focused(&mut shell, &trigger), "Escape gives the focus back to the trigger");
}

/// Item (a): the presets button is a Tab stop after the default input; Enter opens its menu, the
/// arrows move and Enter writes the preset.
#[gpui_kit::test]
fn presets_menu_takes_the_keyboard(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", mysql_columns());
    let id = shell.column_id("title");
    let row = shell.row_of("title");
    let button = shell.read(|editor| editor.cell_focus(&id, CellControl::Presets)).expect("presets button");
    let input = shell.read(|editor| editor.cell_input(&id, "default")).expect("default input");
    let input = shell.focus_of(&input);
    assert_eq!(shell.stops(row, ColumnField::DefaultValue), vec![input, button.clone()]);
    focus(&mut shell, &button);
    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    let menu = shell.read(|editor| editor.cell_select(&id, "presets")).expect("menu");
    assert!(shell.cx.update(|_, cx| menu.read(cx).is_open()), "Enter opens the menu");
    shell.cx.simulate_keystrokes("down");
    shell.cx.simulate_keystrokes("enter");
    shell.cx.run_until_parked();
    assert_eq!(shell.column("title").default_value, "NULL", "the second preset");
    shell.redraw();
    assert!(is_focused(&mut shell, &button), "the focus is back on the button");
}

/// Item (c): dragging the grid's own scrollbar records the Columns scroll position, as the wheel
/// does (`onStructureContentScroll`, `TSE:1354-1373`).
#[gpui_kit::test]
fn scrollbar_drag_records_the_scroll(cx: &mut TestAppContext) {
    let columns: Vec<ColumnInfo> = (0..60).map(|n| column_info(&format!("c{n}"), "int", n == 0, None)).collect();
    let mut shell = open_shell(cx, "mysql", columns);
    shell.redraw();
    let thumb = shell.cx.debug_bounds("form-grid-vscrollbar-thumb").expect("the rows overflow");
    let start = thumb.center();
    shell.cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    shell.cx.run_until_parked();
    shell.cx.simulate_mouse_move(point(start.x, start.y + px(120.)), MouseButton::Left, Modifiers::none());
    shell.cx.run_until_parked();
    shell.cx.simulate_mouse_up(point(start.x, start.y + px(120.)), MouseButton::Left, Modifiers::none());
    shell.cx.run_until_parked();
    let recorded = shell.read(|editor| editor.state().scroll.get(&TableInfoTab::Columns).copied());
    assert!(recorded.is_some_and(|viewport| viewport.scroll_top > 0.), "recorded: {recorded:?}");
}
