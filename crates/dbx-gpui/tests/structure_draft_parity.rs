//! Replays the draft sections of `tests/fixtures/structure-parity.json`
//! (`scripts/gpui/structure-parity.mjs`, plan P3.3 Task 1) against `dbx_gpui::structure::draft`
//! (plan P3.3 Task 2): the TSS/TSC draft builders and selection helpers, `constraintPresentation`,
//! and the TableStructureEditor change detection, refresh scope and pending check.
//!
//! Results compare as JSON after recursively dropping null-valued keys (ruling R4).

use std::collections::BTreeSet;

use dbx_core::models::connection::DatabaseType;
use dbx_core::table_structure_sql::TableStructureCapabilities;
use dbx_gpui::sql::completion::parse_database_type;
use dbx_gpui::structure::draft::{
    build_structure_target_label, can_edit_structured_trigger_draft, clone_column_draft_as_new, column_changed,
    constraints_for_constraints_tab, create_column_drafts, create_copied_column_drafts, create_foreign_key_drafts,
    create_index_drafts, create_trigger_drafts, filter_structure_index_column_options, foreign_key_changed,
    generate_index_name, generate_unique_index_name, has_existing_column_type_change,
    has_local_table_column_order_change, index_changed, is_foreign_key_constraint, normalize_structure_index_type,
    parse_extra_to_column_extra, rehydrate_column_drafts_from_metadata, resolve_column_selection_active_id,
    resolve_insert_column_index, same_list, same_structure_index_type, same_text,
    sanitize_structure_indexes_for_capabilities, structure_column_selection_range,
    table_structure_identifier_comparison_key, to_column_names, to_sql_columns, to_sql_indexes, trigger_changed,
    ChangeContext, ColumnDraft, ColumnExtra, ColumnIdentity, ColumnInfo, ColumnMeta, ConstraintInfo, ForeignKeyDraft,
    ForeignKeyInfo, IdentifierCaseInfo, IndexDraft, IndexInfo, PendingContext, RefreshScope, StructureDraftState,
    TriggerDraft, TriggerInfo, AUTO_INDEX_NAME_MAX_LENGTH,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Map, Value};

const TSS: &str = "lib/table/tableStructureEditorState.ts";
const TSC: &str = "lib/table/tableStructureCapabilities.ts";
const CONSTRAINT_PRESENTATION: &str = "lib/table/constraintPresentation.ts";

/// TSS/TSC functions this task ports and replays (harvest cases and `helpers`).
const TASK_2_FUNCTIONS: &[&str] = &[
    "tableStructureIdentifierComparisonKey",
    "createColumnDrafts",
    "createCopiedColumnDrafts",
    "cloneColumnDraftAsNew",
    "rehydrateColumnDraftsFromMetadata",
    "parseExtraToColumnExtra",
    "hasExistingColumnTypeChange",
    "resolveInsertColumnIndex",
    "resolveColumnSelectionActiveId",
    "structureColumnSelectionRange",
    "createIndexDrafts",
    "createForeignKeyDrafts",
    "createTriggerDrafts",
    "canEditStructuredTriggerDraft",
    "normalizeStructureIndexType",
    "sameStructureIndexType",
    "filterStructureIndexColumnOptions",
    "toColumnNames",
    "generateIndexName",
    "generateUniqueIndexName",
    "buildStructureTargetLabel",
    "sanitizeStructureIndexesForCapabilities",
    "hasLocalTableColumnOrderChange",
];

/// TSS/TSC functions other P3.3 tasks port and replay: Task 1 (capabilities) and Task 3 (the
/// data-type model). Any other harvested TSS/TSC function fails `draft_builders_match_vue`.
const OTHER_TASK_FUNCTIONS: &[&str] = &[
    // Task 1 (`structure_caps_parity.rs`).
    "getTableStructureCapabilities",
    "supportsLocalTableColumnReorder",
    "isPhysicalTableColumnOrderChange",
    "canEditTableStructure",
    "canAddTableStructureColumn",
    // Task 3 (`structure_types_parity.rs`).
    "dataTypeLengthInputValue",
    "splitDataType",
    "combineDataType",
    "combineDataTypeForDatabase",
    "normalizeDataTypeParams",
    "isDataTypeLengthDisabled",
    "isMysqlEnumDataType",
    "mysqlEnumDataType",
    "getDataTypeLengthUnitOptions",
    "dataTypeLengthUnitValue",
    "combineDataTypeForDatabaseWithLengthUnit",
    "restoreCharacterLengthUnitsAfterSave",
    "getDefaultLengthForType",
    "defaultNewColumnDataType",
    "dataTypeBaseInputValue",
    "isSqlServerIdentityCompatibleDataType",
    "isDamengIdentityCompatibleDataType",
    "isMysqlCharacterDataType",
    "combinePostgresGeometryType",
    "postgresGeometryTypeValue",
    "postgresGeometrySridValue",
    "isPostgresGeometryDataType",
    "supportsTableStructureExtendedProperties",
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

fn opt_str(value: &Value) -> Option<&str> {
    value.as_str()
}

fn str_or_empty(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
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

/// Some spec arguments are partial drafts (`{ id: "a" }`, `{ original: {}, originalPosition: 0 }`);
/// fill the remaining required `EditableStructureColumn` fields with Vue's falsy values.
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

/// Returns the recorded `createIds` in call order (Vue's `createId` stand-in).
fn id_source(case: &Value) -> impl FnMut() -> String {
    let mut ids = strings(&case["createIds"]).into_iter();
    move || ids.next().expect("createId called more often than recorded")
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

/// Runs one TSS/TSC function on the fixture arguments; `None` for a function this task does not
/// port.
fn replay(name: &str, args: &[Value], case: &Value) -> Option<Value> {
    let arg = |index: usize| args.get(index).unwrap_or(&Value::Null);
    let result = match name {
        "tableStructureIdentifierComparisonKey" => {
            let info: Option<IdentifierCaseInfo> = arg(2).is_object().then(|| parse(arg(2)));
            json!(table_structure_identifier_comparison_key(arg(0).as_str().expect("name"), db(arg(1)), info.as_ref()))
        }
        "createColumnDrafts" => to_json(&create_column_drafts(&parse::<Vec<ColumnInfo>>(arg(0)), db(arg(1)))),
        "createCopiedColumnDrafts" => {
            let mut create_id = id_source(case);
            to_json(&create_copied_column_drafts(&parse::<Vec<ColumnInfo>>(arg(0)), db(arg(1)), &mut create_id))
        }
        "cloneColumnDraftAsNew" => {
            let mut create_id = id_source(case);
            to_json(&clone_column_draft_as_new(&column_draft(arg(0)), &mut create_id))
        }
        "rehydrateColumnDraftsFromMetadata" => to_json(&rehydrate_column_drafts_from_metadata(
            &column_drafts(arg(0)),
            &parse::<Vec<ColumnInfo>>(arg(1)),
            db(arg(2)),
        )),
        "parseExtraToColumnExtra" => to_json(&parse_extra_to_column_extra(opt_str(arg(0)), db(arg(1)))),
        "hasExistingColumnTypeChange" => json!(has_existing_column_type_change(&column_drafts(arg(0)))),
        "resolveInsertColumnIndex" => json!(resolve_insert_column_index(&column_drafts(arg(0)), opt_str(arg(1)))),
        "resolveColumnSelectionActiveId" => {
            json!(resolve_column_selection_active_id(
                &column_drafts(arg(0)),
                &strings(arg(1)),
                arg(2).as_str().expect("preferred id")
            ))
        }
        "structureColumnSelectionRange" => json!(structure_column_selection_range(
            &column_drafts(arg(0)),
            arg(1).as_str().expect("anchor id"),
            arg(2).as_str().expect("current id"),
        )),
        "createIndexDrafts" => to_json(&create_index_drafts(&parse::<Vec<IndexInfo>>(arg(0)))),
        "createForeignKeyDrafts" => to_json(&create_foreign_key_drafts(&parse::<Vec<ForeignKeyInfo>>(arg(0)))),
        "createTriggerDrafts" => to_json(&create_trigger_drafts(&parse::<Vec<TriggerInfo>>(arg(0)))),
        "canEditStructuredTriggerDraft" => {
            json!(can_edit_structured_trigger_draft(db(arg(0)), &parse::<TriggerDraft>(arg(1))))
        }
        "normalizeStructureIndexType" => json!(normalize_structure_index_type(opt_str(arg(0)))),
        "sameStructureIndexType" => json!(same_structure_index_type(opt_str(arg(0)), opt_str(arg(1)))),
        "filterStructureIndexColumnOptions" => json!(filter_structure_index_column_options(
            &strings(arg(0)),
            &strings(arg(1)),
            opt_str(arg(2)).unwrap_or_default(),
        )),
        "toColumnNames" => json!(to_column_names(&strings(arg(0)))),
        "generateIndexName" => {
            let max_len = arg(2).as_u64().map_or(AUTO_INDEX_NAME_MAX_LENGTH, |value| value as usize);
            json!(generate_index_name(arg(0).as_str().expect("table"), &strings(arg(1)), max_len))
        }
        "generateUniqueIndexName" => {
            let max_len = arg(3).as_u64().map_or(AUTO_INDEX_NAME_MAX_LENGTH, |value| value as usize);
            json!(generate_unique_index_name(
                arg(0).as_str().expect("table"),
                &strings(arg(1)),
                &strings(arg(2)),
                max_len
            ))
        }
        "buildStructureTargetLabel" => {
            json!(build_structure_target_label(opt_str(arg(0)), opt_str(arg(1)), opt_str(arg(2)), opt_str(arg(3))))
        }
        "sanitizeStructureIndexesForCapabilities" => {
            // Vue reads only `indexInclude` (TSC:384 `Pick<…, "indexInclude">`).
            let caps = TableStructureCapabilities {
                index_include: arg(1)["indexInclude"].as_bool().expect("indexInclude"),
                ..TableStructureCapabilities::default()
            };
            to_json(&sanitize_structure_indexes_for_capabilities(parse::<Vec<IndexDraft>>(arg(0)), &caps))
        }
        "hasLocalTableColumnOrderChange" => json!(has_local_table_column_order_change(&column_drafts(arg(0)))),
        _ => return None,
    };
    Some(result)
}

#[test]
fn draft_builders_match_vue() {
    let fixture = fixture();
    let mut mismatches = Mismatches::default();
    let mut replayed = BTreeSet::new();
    let mut unported = BTreeSet::new();

    let harvest = arr(&fixture["harvest"]).iter().filter(|case| matches!(case["module"].as_str(), Some(TSS | TSC)));
    let helpers = arr(&fixture["helpers"]).iter();
    for case in harvest.chain(helpers) {
        let name = case["fn"].as_str().expect("fn name");
        if OTHER_TASK_FUNCTIONS.contains(&name) {
            continue;
        }
        if !TASK_2_FUNCTIONS.contains(&name) {
            unported.insert(name.to_string());
            continue;
        }
        let actual =
            replay(name, arr(&case["args"]), case).unwrap_or_else(|| panic!("{name} is listed but not replayed"));
        replayed.insert(name);
        let label = case["test"].as_str().unwrap_or("helpers");
        mismatches.check(case.get("throws").is_none() && same_json(&actual, &case["result"]), || {
            format!("{name} [{label}] args {}\n  vue  {}\n  rust {}", case["args"], case["result"], actual)
        });
    }

    assert!(unported.is_empty(), "harvested TSS/TSC functions with no Rust match: {unported:?}");
    let missing: Vec<&&str> = TASK_2_FUNCTIONS.iter().filter(|name| !replayed.contains(**name)).collect();
    assert!(missing.is_empty(), "Task 2 functions with no fixture case: {missing:?}");
    mismatches.finish("TSS/TSC draft builders");
}

/// The editor inputs of one `sfc.changeDetection` case.
fn change_case(case: &Value) -> (StructureDraftState, PendingContext) {
    let state = &case["state"];
    let draft_state = StructureDraftState {
        create_mode: case["createMode"].as_bool().unwrap_or(false),
        new_table_name: str_or_empty(&state["newTableName"]),
        table_comment: str_or_empty(&state["tableComment"]),
        original_table_comment: str_or_empty(&state["originalTableComment"]),
        mysql_table_engine: str_or_empty(&state["mysqlTableEngine"]),
        original_mysql_table_engine: str_or_empty(&state["originalMysqlTableEngine"]),
        mysql_auto_increment_value: opt_str(&state["mysqlAutoIncrementValue"]).map(String::from),
        original_mysql_auto_increment_value: opt_str(&state["originalMysqlAutoIncrementValue"]).map(String::from),
        table_owner: str_or_empty(&state["tableOwner"]),
        original_table_owner: str_or_empty(&state["originalTableOwner"]),
        columns: parse(&state["columns"]),
        indexes: parse(&state["indexes"]),
        foreign_keys: parse(&state["foreignKeys"]),
        constraints: Vec::new(),
        constraints_loaded: state["constraintsLoaded"].as_bool().unwrap_or(false),
        triggers: parse(&state["triggers"]),
        triggers_loaded: false,
    };
    let change = ChangeContext {
        db: db(&case["databaseType"]),
        connection_db: db(&state["connection"]["db_type"]),
        show_extended_properties: case["showExtendedProperties"].as_bool().expect("showExtendedProperties"),
    };
    let pending = PendingContext {
        change,
        can_build_mysql_auto_increment: state["canBuildMysqlAutoIncrement"].as_bool().unwrap_or(false),
        supports_table_owner: case["supportsTableOwner"].as_bool().expect("supportsTableOwner"),
    };
    (draft_state, pending)
}

fn case_label(case: &Value) -> String {
    format!("{} / {}", case["dialect"].as_str().unwrap_or("?"), case["name"].as_str().unwrap_or("?"))
}

#[test]
fn change_detection_matches_vue() {
    let sfc = &fixture()["sfc"];
    let mut mismatches = Mismatches::default();

    for case in arr(&sfc["sameList"]) {
        let left: Option<Vec<String>> = case["left"].is_array().then(|| strings(&case["left"]));
        let right: Option<Vec<String>> = case["right"].is_array().then(|| strings(&case["right"]));
        let actual = same_list(left.as_deref(), right.as_deref());
        mismatches.check(Some(actual) == case["result"].as_bool(), || format!("sameList {case}: rust {actual}"));
    }
    for case in arr(&sfc["sameText"]) {
        let actual = same_text(opt_str(&case["left"]), opt_str(&case["right"]));
        mismatches.check(Some(actual) == case["result"].as_bool(), || format!("sameText {case}: rust {actual}"));
    }

    for case in arr(&sfc["changeDetection"]) {
        let (state, pending) = change_case(case);
        let label = case_label(case);
        let columns: Vec<bool> = state
            .columns
            .iter()
            .enumerate()
            .map(|(index, column)| column_changed(column, index, &pending.change))
            .collect();
        let indexes: Vec<bool> = state.indexes.iter().map(index_changed).collect();
        let foreign_keys: Vec<bool> = state.foreign_keys.iter().map(foreign_key_changed).collect();
        let triggers: Vec<bool> = state.triggers.iter().map(trigger_changed).collect();
        for (key, actual) in [
            ("columnChanged", columns),
            ("indexChanged", indexes),
            ("foreignKeyChanged", foreign_keys),
            ("triggerChanged", triggers),
        ] {
            mismatches
                .check(json!(actual) == case[key], || format!("{label} {key}: vue {} rust {actual:?}", case[key]));
        }
    }
    mismatches.finish("change detection");
}

#[test]
fn refresh_scope_and_pending_match_vue() {
    let cases = arr(&fixture()["sfc"]["changeDetection"]);
    let mut mismatches = Mismatches::default();
    for case in cases {
        let (state, pending) = change_case(case);
        let label = case_label(case);
        let scope = to_json(&state.capture_refresh_scope(&pending.change));
        mismatches.check(scope == case["scope"], || format!("{label} scope: vue {} rust {scope}", case["scope"]));
        let actual = state.has_pending_changes(&pending);
        mismatches.check(Some(actual) == case["pending"].as_bool(), || {
            format!("{label} pending: vue {} rust {actual}", case["pending"])
        });
    }
    mismatches.finish("refresh scope and pending");

    // The three rules the brief names must be among the replayed cases.
    let pending_of = |dialect: &str, name: &str| -> bool {
        let case = cases
            .iter()
            .find(|case| case["dialect"] == dialect && case["name"] == name)
            .unwrap_or_else(|| panic!("fixture case {dialect} / {name} is missing"));
        let (state, pending) = change_case(case);
        state.has_pending_changes(&pending)
    };
    assert!(!pending_of("mysql", "engine case only"), "TSE:1525: an engine case change is not pending");
    assert!(!pending_of("postgres", "owner whitespace"), "TSE:1527: owner whitespace is not pending");
    assert!(pending_of("create", "create column"), "TSE:1516: any column is pending in create mode");
}

fn enum_status_column() -> ColumnInfo {
    parse(&json!({
        "name": "status", "data_type": "enum", "enum_values": ["draft", "published"], "is_nullable": false,
        "column_default": "'draft'", "is_primary_key": false, "extra": "on update current_timestamp",
        "comment": "Publication status",
    }))
}

/// TSS spec `:160-200` ("clones an editable field into an independent new column").
#[test]
fn clone_is_independent_of_source() {
    let mut source = create_column_drafts(&[enum_status_column()], Some(DatabaseType::Mysql)).remove(0);
    let mut copied = clone_column_draft_as_new(&source, &mut || "copied-column".to_string());
    assert_eq!(copied.id, "new:copied-column");
    assert_eq!(copied.name, "status");
    assert_eq!(copied.enum_values, Some(vec!["draft".to_string(), "published".to_string()]));
    assert_eq!(copied.extra, ColumnExtra { on_update_current_timestamp: Some(true), ..ColumnExtra::default() });
    assert!(!copied.marked_for_drop);
    assert_eq!(copied.original, None);
    assert_eq!(copied.original_position, None);

    source.is_primary_key = true;
    source.extra.auto_increment = Some(true);
    source.extra.identity =
        Some(ColumnIdentity { generation: Some("ALWAYS".to_string()), ..ColumnIdentity::default() });
    let copied_key_column = clone_column_draft_as_new(&source, &mut || "copied-key-column".to_string());
    assert!(!copied_key_column.is_primary_key);
    assert_eq!(copied_key_column.extra.auto_increment, None);
    assert_eq!(copied_key_column.extra.identity, None);

    copied.enum_values.as_mut().expect("enum values").push("archived".to_string());
    copied.extra.on_update_current_timestamp = Some(false);
    assert_eq!(source.enum_values, Some(vec!["draft".to_string(), "published".to_string()]));
    assert_eq!(source.extra.on_update_current_timestamp, Some(true));
}

/// TSS spec "turns copied metadata into new column drafts instead of existing columns".
#[test]
fn copied_drafts_have_no_original_and_new_id_prefix() {
    let column: ColumnInfo = parse(&json!({
        "name": "display_name", "data_type": "varchar", "is_nullable": false, "column_default": "'anonymous'",
        "is_primary_key": true, "extra": "auto_increment", "comment": "Visible name", "character_maximum_length": 255,
    }));
    let copied = create_copied_column_drafts(&[column], Some(DatabaseType::Mysql), &mut || "copied-column".to_string());
    assert_eq!(copied.len(), 1);
    let copied = &copied[0];
    assert_eq!(copied.id, "new:copied-column");
    assert_eq!(copied.original, None);
    assert_eq!(copied.original_position, None);
    assert_eq!(copied.name, "display_name");
    assert_eq!(copied.data_type, "varchar(255)");
    assert_eq!(copied.default_value, "'anonymous'");
    assert_eq!(copied.comment, "Visible name");
    assert!(!copied.is_primary_key);
    assert_eq!(copied.extra, ColumnExtra::default());
}

#[test]
fn constraint_presentation_matches_vue() {
    let mut mismatches = Mismatches::default();
    for case in arr(&fixture()["harvest"]).iter().filter(|case| case["module"] == CONSTRAINT_PRESENTATION) {
        let args = arr(&case["args"]);
        let actual = match case["fn"].as_str().expect("fn name") {
            "isForeignKeyConstraint" => json!(is_foreign_key_constraint(&parse::<ConstraintInfo>(&args[0]))),
            "constraintsForConstraintsTab" => to_json(&constraints_for_constraints_tab(
                &parse::<Vec<ConstraintInfo>>(&args[0]),
                args[1].as_bool().expect("hasForeignKeysTab"),
            )),
            other => panic!("harvested constraintPresentation function with no Rust match: {other}"),
        };
        mismatches.check(same_json(&actual, &case["result"]), || {
            format!("{} {}: vue {} rust {actual}", case["fn"], case["args"], case["result"])
        });
    }
    mismatches.finish("constraintPresentation");
}

/// TSE:504-507: a loaded Constraints tab is refreshed after any save, even with no edit; it does
/// not make the editor pending (TSE:1519-1528 leaves constraints out).
#[test]
fn refresh_scope_marks_constraints_when_loaded() {
    let state = StructureDraftState { constraints_loaded: true, ..StructureDraftState::default() };
    let change = ChangeContext {
        db: Some(DatabaseType::Postgres),
        connection_db: Some(DatabaseType::Postgres),
        show_extended_properties: true,
    };
    assert_eq!(state.capture_refresh_scope(&change), RefreshScope { constraints: true, ..RefreshScope::default() });
    let pending = PendingContext { change, can_build_mysql_auto_increment: false, supports_table_owner: true };
    assert!(!state.has_pending_changes(&pending));

    let unloaded = StructureDraftState::default();
    assert_eq!(unloaded.capture_refresh_scope(&change), RefreshScope::default());
    assert_eq!(
        RefreshScope::ALL,
        RefreshScope {
            columns: true,
            indexes: true,
            foreign_keys: true,
            constraints: true,
            triggers: true,
            table_comment: true
        }
    );
}

#[test]
fn sql_conversion_matches_ipc_shape() {
    let mut rest = Map::new();
    rest.insert("futureField".to_string(), json!(1));
    let original = ColumnMeta {
        name: "amount".to_string(),
        data_type: "numeric(12,2)".to_string(),
        is_nullable: false,
        numeric_precision: Some(12),
        numeric_scale: Some(2),
        ..ColumnMeta::default()
    };
    let column = ColumnDraft {
        id: "existing:amount".to_string(),
        name: "amount".to_string(),
        data_type: "numeric(12,2)".to_string(),
        enum_values: Some(vec!["a".to_string()]),
        is_nullable: false,
        default_value: String::new(),
        comment: String::new(),
        is_primary_key: false,
        extra: ColumnExtra::default(),
        character_set: None,
        collation: Some("utf8mb4_bin".to_string()),
        original: Some(original.clone()),
        original_position: Some(0),
        marked_for_drop: false,
        rest: rest.clone(),
    };
    let sql = to_sql_columns(std::slice::from_ref(&column));
    assert_eq!(sql.len(), 1);
    assert_eq!(sql[0].extra, Some(ColumnExtra::default().to_core()), "`extra: {{}}` stays present");
    assert_eq!(sql[0].character_set, "", "a missing character set reads as the core default");
    assert_eq!(sql[0].collation, "utf8mb4_bin");
    assert_eq!(sql[0].original_position, Some(0));
    let sql_original = sql[0].original.as_ref().expect("original kept");
    assert_eq!(sql_original.name, "amount");
    assert_eq!(sql_original.data_type, "numeric(12,2)");
    assert_eq!(sql_original.column_default, None);
    let sql_json = to_json(&sql[0]);
    for dropped in ["enumValues", "futureField"] {
        assert!(sql_json.get(dropped).is_none(), "{dropped} must not reach the core column: {sql_json}");
    }

    // The metadata snapshot alone converts into the core `ColumnInfo` (numeric fields are ignored).
    let core_info: dbx_core::table_structure_sql::ColumnInfo =
        serde_json::from_value(to_json(&original)).expect("ColumnMeta converts to the core ColumnInfo");
    assert_eq!(core_info.name, "amount");

    let index = IndexDraft {
        id: "new:index".to_string(),
        name: "idx_amount".to_string(),
        columns: vec!["amount".to_string()],
        name_edited: Some(true),
        is_unique: false,
        is_primary: false,
        filter: String::new(),
        index_type: "BTREE".to_string(),
        included_columns: Vec::new(),
        comment: String::new(),
        concurrently: None,
        column_opclasses: None,
        original: None,
        marked_for_drop: false,
        rest,
    };
    let sql_indexes = to_sql_indexes(&[index]);
    assert_eq!(sql_indexes.len(), 1);
    assert!(!sql_indexes[0].concurrently);
    assert!(sql_indexes[0].column_opclasses.is_empty());
    let index_json = to_json(&sql_indexes[0]);
    for dropped in ["nameEdited", "futureField"] {
        assert!(index_json.get(dropped).is_none(), "{dropped} must not reach the core index: {index_json}");
    }
}

/// R3/R4: a Vue-written draft (unknown keys included) reads and writes back without loss.
#[test]
fn vue_drafts_round_trip_with_unknown_keys() {
    let column = json!({
        "id": "existing:id", "name": "id", "dataType": "int", "isNullable": false, "defaultValue": "", "comment": "",
        "isPrimaryKey": true, "extra": {"autoIncrement": true}, "characterSet": "", "collation": "",
        "original": {"name": "id", "data_type": "int", "is_nullable": false, "column_default": null, "is_primary_key": true,
                     "extra": "auto_increment", "numeric_precision": 10, "is_identity": true},
        "originalPosition": 0, "markedForDrop": false, "futureField": {"nested": [1, 2]},
    });
    let draft: ColumnDraft = parse(&column);
    assert_eq!(draft.rest.get("futureField"), Some(&json!({"nested": [1, 2]})));
    assert!(same_json(&to_json(&draft), &column), "column draft round trip: {}", to_json(&draft));

    let foreign_key = json!({
        "id": "existing:fk:0", "name": "fk", "column": "a", "refSchema": "", "refTable": "p", "refColumn": "x",
        "onUpdate": "", "onDelete": "", "markedForDrop": false,
        "original": {"name": "fk", "column": "a", "ref_schema": null, "ref_table": "p", "ref_column": "x", "deferrable": true},
    });
    let draft: ForeignKeyDraft = parse(&foreign_key);
    assert!(same_json(&to_json(&draft), &foreign_key), "foreign key draft round trip: {}", to_json(&draft));

    let index = json!({
        "id": "existing:i", "name": "i", "columns": ["lower(a)"], "nameEdited": true, "isUnique": false, "isPrimary": false,
        "filter": "", "indexType": "", "includedColumns": [], "comment": "", "concurrently": false,
        "columnOpclasses": ["text_pattern_ops", null], "markedForDrop": false,
        "original": {"name": "i", "columns": ["lower(a)"], "is_unique": false, "is_primary": false, "key_options": [1],
                     "constraint_backed": true, "key_is_expression": [true]},
    });
    let draft: IndexDraft = parse(&index);
    assert_eq!(draft.concurrently, Some(false), "an explicit false is kept");
    assert!(same_json(&to_json(&draft), &index), "index draft round trip: {}", to_json(&draft));
}
