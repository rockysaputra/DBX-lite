//! Replays the capability sections of `tests/fixtures/structure-parity.json`
//! (`scripts/gpui/structure-parity.mjs`, plan P3.3 Task 1) against `dbx_gpui::structure::capabilities`:
//! Vue's `getTableStructureCapabilities` for every database type (Review Focus 1), the TSC
//! helpers and the table metadata capabilities.

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_gpui::sql::completion::parse_database_type;
use dbx_gpui::structure::capabilities::{
    can_add_table_structure_column, can_edit_table_structure, first_structure_metadata_tab,
    is_physical_table_column_order_change, is_structure_metadata_tab_supported, structure_capabilities,
    structure_database_type, supports_local_table_column_reorder, table_metadata_capabilities, AlterStrategy,
    StructureCaps, TableInfoTab, TableMetadataCaps,
};
use serde_json::{json, Map, Value};

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-parity.json")).expect("valid fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// A fixture database type: `null` is `None`; every manifest name must parse.
fn db(value: &Value) -> Option<DatabaseType> {
    value.as_str().map(|name| {
        parse_database_type(name).unwrap_or_else(|| panic!("fixture database type {name} has no DatabaseType"))
    })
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

/// `StructureCaps` in Vue's `TableStructureCapabilities` shape (TSC:7-30).
fn vue_caps(caps: &StructureCaps) -> Value {
    let c = &caps.caps;
    let strategy = match c.alter_strategy {
        AlterStrategy::None => "none",
        AlterStrategy::Direct => "direct",
        AlterStrategy::SqliteRebuild => "sqlite-rebuild",
    };
    json!({
        "dialect": caps.dialect,
        "alterStrategy": strategy,
        "createTable": c.create_table,
        "addColumn": c.add_column,
        "dropColumn": c.drop_column,
        "renameColumn": c.rename_column,
        "alterExistingColumn": c.alter_existing_column,
        "alterType": c.alter_type,
        "alterNullability": c.alter_nullability,
        "alterDefault": c.alter_default,
        "addPrimaryKey": c.add_primary_key,
        "alterPrimaryKey": c.alter_primary_key,
        "reorderColumn": c.reorder_column,
        "comment": c.comment,
        "createIndex": c.create_index,
        "dropIndex": c.drop_index,
        "rebuildIndex": c.rebuild_index,
        "indexType": c.index_type,
        "indexInclude": c.index_include,
        "indexFilter": c.index_filter,
        "indexComment": c.index_comment,
        "indexConcurrent": c.index_concurrent,
        "foreignKey": c.foreign_key,
    })
}

/// The fields of `expected` (Vue) that `actual` gets wrong, plus keys only one side has.
fn field_diff(expected: &Value, actual: &Value) -> Vec<String> {
    let (Some(e), Some(a)) = (expected.as_object(), actual.as_object()) else {
        return vec![format!("expected {expected}, got {actual}")];
    };
    let mut diff: Vec<String> = e
        .iter()
        .filter(|(k, v)| a.get(k.as_str()) != Some(v))
        .map(|(k, v)| format!("{k}: Vue {v}, GPUI {}", a.get(k.as_str()).unwrap_or(&Value::Null)))
        .collect();
    diff.extend(a.keys().filter(|k| !e.contains_key(k.as_str())).map(|k| format!("{k}: not a Vue field")));
    diff
}

fn metadata_json(caps: &TableMetadataCaps) -> Value {
    json!({
        "columns": caps.columns,
        "indexes": caps.indexes,
        "foreignKeys": caps.foreign_keys,
        "constraints": caps.constraints,
        "triggers": caps.triggers,
        "ddl": caps.ddl,
    })
}

fn tab_name(tab: TableInfoTab) -> Value {
    serde_json::to_value(tab).expect("tab serializes")
}

fn tab(value: &Value) -> TableInfoTab {
    serde_json::from_value(value.clone()).unwrap_or_else(|_| panic!("unknown tab {value}"))
}

fn harvest(fns: &[&str]) -> impl Iterator<Item = &'static Value> {
    let fns: Vec<String> = fns.iter().map(|f| f.to_string()).collect();
    arr(&fixture()["harvest"]).iter().filter(move |c| c["fn"].as_str().is_some_and(|f| fns.iter().any(|n| n == f)))
}

/// Review Focus 1: every `capabilities` case (every manifest type × connection × PostgreSQL
/// version) equals `structure_capabilities` field by field.
#[test]
fn ui_capabilities_match_vue_for_every_database_type() {
    let mut m = Mismatches::default();
    for case in arr(&fixture()["capabilities"]["cases"]) {
        let actual = vue_caps(&structure_capabilities(
            db(&case["databaseType"]),
            db(&case["connectionDatabaseType"]),
            case["productVersion"].as_str(),
        ));
        let diff = field_diff(&case["caps"], &actual);
        m.check(diff.is_empty(), || {
            format!(
                "{} / {} / {}: {}",
                case["databaseType"],
                case["connectionDatabaseType"],
                case["productVersion"],
                diff.join("; ")
            )
        });
    }
    for case in harvest(&["getTableStructureCapabilities"]) {
        let args = arr(&case["args"]);
        let actual = vue_caps(&structure_capabilities(
            args.first().and_then(db_opt),
            args.get(1).and_then(db_opt),
            args.get(2).and_then(Value::as_str),
        ));
        let diff = field_diff(&case["result"], &actual);
        m.check(diff.is_empty(), || format!("{}: {}", case["test"], diff.join("; ")));
    }
    m.finish("structure capabilities");
}

fn db_opt(value: &Value) -> Option<DatabaseType> {
    db(value)
}

/// Review Focus 1: no `DatabaseType` lacks a fixture case (a type added to the manifest
/// regenerates the fixture, and this test then replays it).
#[test]
fn every_database_type_has_a_fixture_case() {
    let cases = arr(&fixture()["capabilities"]["cases"]);
    let metadata = arr(&fixture()["metadataCapabilities"]);
    for &database_type in DatabaseType::ALL {
        let name = database_type.as_str();
        assert!(cases.iter().any(|c| c["databaseType"] == name), "no capabilities case for {name}");
        assert!(
            cases.iter().any(|c| c["databaseType"] == name && c["connectionDatabaseType"] == name),
            "no same-connection case for {name}"
        );
        assert!(metadata.iter().any(|c| c["databaseType"] == name), "no metadata capabilities case for {name}");
    }
}

#[test]
fn capability_helpers_match_vue() {
    let mut m = Mismatches::default();
    for row in arr(&fixture()["capabilities"]["helpers"]) {
        let t = db(&row["databaseType"]);
        let label = &row["databaseType"];
        m.check(row["canEditTableStructure"] == can_edit_table_structure(t), || {
            format!("canEditTableStructure({label})")
        });
        m.check(row["supportsLocalTableColumnReorder"] == supports_local_table_column_reorder(t, t), || {
            format!("supportsLocalTableColumnReorder({label}, {label})")
        });
        m.check(row["canAddTableStructureColumnCreate"] == can_add_table_structure_column(t, true), || {
            format!("canAddTableStructureColumn({label}, true)")
        });
        m.check(row["canAddTableStructureColumnEdit"] == can_add_table_structure_column(t, false), || {
            format!("canAddTableStructureColumn({label}, false)")
        });
    }
    // tableStructureCapabilities.spec.ts: local reorder ×4 and the physical order change (:113-128).
    for case in harvest(&[
        "isPhysicalTableColumnOrderChange",
        "supportsLocalTableColumnReorder",
        "canEditTableStructure",
        "canAddTableStructureColumn",
    ]) {
        let args = arr(&case["args"]);
        let actual = match case["fn"].as_str() {
            Some("isPhysicalTableColumnOrderChange") => is_physical_table_column_order_change(
                db(&args[0]),
                db(&args[1]),
                args[2].as_u64().map(|p| p as usize),
                args[3].as_u64().expect("current position") as usize,
            ),
            Some("supportsLocalTableColumnReorder") => {
                supports_local_table_column_reorder(db(&args[0]), args.get(1).and_then(db_opt))
            }
            Some("canEditTableStructure") => can_edit_table_structure(args.first().and_then(db_opt)),
            Some("canAddTableStructureColumn") => {
                can_add_table_structure_column(db(&args[0]), args[1].as_bool().expect("create mode"))
            }
            _ => unreachable!(),
        };
        m.check(case["result"] == actual, || {
            format!("{} {}({:?}) = {actual}, Vue {}", case["test"], case["fn"], args, case["result"])
        });
    }
    m.finish("capability helpers");
}

#[test]
fn metadata_capabilities_match_vue() {
    let mut m = Mismatches::default();
    for row in arr(&fixture()["metadataCapabilities"]) {
        let t = db(&row["databaseType"]);
        let caps = table_metadata_capabilities(t);
        let diff = field_diff(&row["caps"], &metadata_json(&caps));
        m.check(diff.is_empty(), || {
            format!("getTableMetadataCapabilities({}): {}", row["databaseType"], diff.join("; "))
        });
        for (mode, create) in [("create", true), ("edit", false)] {
            let first = tab_name(first_structure_metadata_tab(&caps, create));
            m.check(row["firstTab"][mode] == first, || {
                format!("firstStructureMetadataTab({}, {create}) = {first}", row["databaseType"])
            });
            for t in TableInfoTab::ALL {
                let name = tab_name(t);
                let expected = &row["supported"][name.as_str().expect("tab name")][mode];
                let actual = is_structure_metadata_tab_supported(t, &caps, create);
                m.check(*expected == actual, || {
                    format!("isStructureMetadataTabSupported({name}, {}, {create}) = {actual}", row["databaseType"])
                });
            }
        }
    }
    // tableMetadataCapabilities.spec.ts (MongoDB indexes only, the constraints dialects).
    for case in arr(&fixture()["harvest"]).iter().filter(|c| c["module"] == "lib/table/tableMetadataCapabilities.ts") {
        let args = arr(&case["args"]);
        match case["fn"].as_str() {
            Some("getTableMetadataCapabilities") => {
                let diff = field_diff(
                    &case["result"],
                    &metadata_json(&table_metadata_capabilities(args.first().and_then(db_opt))),
                );
                m.check(diff.is_empty(), || format!("{}: {}", case["test"], diff.join("; ")));
            }
            Some("firstStructureMetadataTab") => {
                let caps = metadata_caps(&args[0]);
                let actual = tab_name(first_structure_metadata_tab(&caps, args[1].as_bool().unwrap_or(false)));
                m.check(case["result"] == actual, || format!("{}: firstStructureMetadataTab = {actual}", case["test"]));
            }
            Some("isStructureMetadataTabSupported") => {
                let caps = metadata_caps(&args[1]);
                let actual =
                    is_structure_metadata_tab_supported(tab(&args[0]), &caps, args[2].as_bool().unwrap_or(false));
                m.check(case["result"] == actual, || {
                    format!("{}: isStructureMetadataTabSupported = {actual}", case["test"])
                });
            }
            other => panic!("harvested TMC function {other:?} has no Rust port"),
        }
    }
    m.finish("metadata capabilities");
}

fn metadata_caps(value: &Value) -> TableMetadataCaps {
    let flag = |key: &str| value[key].as_bool().unwrap_or_else(|| panic!("metadata caps without {key}"));
    TableMetadataCaps {
        columns: flag("columns"),
        indexes: flag("indexes"),
        foreign_keys: flag("foreignKeys"),
        constraints: flag("constraints"),
        triggers: flag("triggers"),
        ddl: flag("ddl"),
    }
}

fn config(fields: Value) -> ConnectionConfig {
    let mut base = json!({ "id": "c", "name": "c", "host": "", "port": 0, "username": "", "password": "" });
    let Value::Object(fields) = fields else { panic!("config fields must be an object") };
    let object: &mut Map<String, Value> = base.as_object_mut().expect("object");
    object.extend(fields);
    serde_json::from_value(base).expect("valid connection config")
}

/// `tableStructureDatabaseTypeForConnection` (jdbcDialect.ts:205-209).
#[test]
fn structure_database_type_keeps_gbase_and_follows_effective_type() {
    assert_eq!(structure_database_type(&config(json!({ "db_type": "gbase" }))), Some(DatabaseType::Gbase));
    assert_eq!(
        structure_database_type(&config(json!({ "db_type": "gbase", "driver_profile": "gbase8a" }))),
        Some(DatabaseType::Gbase)
    );
    assert_eq!(
        structure_database_type(&config(json!({ "db_type": "gbase", "driver_profile": "gbase8s" }))),
        Some(DatabaseType::Informix)
    );
    assert_eq!(
        structure_database_type(&config(json!({ "db_type": "jdbc", "connection_string": "jdbc:postgresql://h/db" }))),
        Some(DatabaseType::Postgres)
    );
    assert_eq!(
        structure_database_type(&config(json!({ "db_type": "mysql", "driver_profile": "doris" }))),
        Some(DatabaseType::Doris)
    );
    assert_eq!(structure_database_type(&config(json!({ "db_type": "postgres" }))), Some(DatabaseType::Postgres));
    // The gbase row is the core one (mysql dialect, no indexes); gbase8s resolves to informix's.
    assert_eq!(structure_capabilities(Some(DatabaseType::Gbase), Some(DatabaseType::Gbase), None).dialect, "mysql");
    assert_eq!(
        structure_capabilities(Some(DatabaseType::Informix), Some(DatabaseType::Gbase), None).dialect,
        "informix"
    );
}
