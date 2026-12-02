//! Draft persistence (plan P3.3 Task 7): `structure::persist` against the `draftSamples` of
//! `tests/fixtures/structure-parity.json`, which the generator builds by compiling Vue's
//! `createCurrentDraft` (TSE:1375). Lossless means JSON-equal after dropping null-valued keys (R4).

use std::collections::{BTreeMap, HashSet};

use dbx_gpui::structure::capabilities::TableInfoTab;
use dbx_gpui::structure::draft::{ColumnDraft, StructureDraftState};
use dbx_gpui::structure::metadata::MetadataFacet;
use dbx_gpui::structure::persist::{
    create_current_draft, needs_column_draft_metadata_hydration, read_structure_draft, restore_draft,
    write_structure_draft, DdlEdit, StructureViewport,
};
use dbx_gpui::tabs::model::{RegisterOptions, TabMode, TabRecord, TabStore};
use serde_json::{json, Value};

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-parity.json")).expect("valid fixture"))
}

fn sample(name: &str) -> Value {
    fixture()["draftSamples"]
        .as_array()
        .expect("draftSamples")
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("no draft sample named {name}"))["draft"]
        .clone()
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

fn read(value: &Value) -> dbx_gpui::structure::persist::StructureEditorDraft {
    read_structure_draft(Some(value)).expect("readable").expect("present")
}

/// A draft with no lists, so a test controls exactly what the restore fallbacks see.
fn bare_draft() -> Value {
    json!({
        "activeTab": "columns", "newTableName": "t", "tableComment": "", "originalTableComment": "",
        "columns": [], "indexes": [], "foreignKeys": [], "triggers": [], "initialized": true,
    })
}

fn column(id: &str, name: &str, original: bool) -> ColumnDraft {
    let mut value = json!({
        "id": id, "name": name, "dataType": "integer", "isNullable": true, "defaultValue": "", "comment": "",
        "isPrimaryKey": false, "extra": {}, "markedForDrop": false,
    });
    if original {
        value["original"] =
            json!({ "name": name, "data_type": "integer", "is_nullable": true, "is_primary_key": false });
    }
    serde_json::from_value(value).expect("column draft")
}

// Review Focus 5.
#[test]
fn vue_written_draft_round_trips_without_loss() {
    let samples = fixture()["draftSamples"].as_array().expect("draftSamples");
    assert!(samples.len() >= 6, "the generator records six draft samples");
    for entry in samples {
        let name = entry["name"].as_str().unwrap_or("?");
        let draft = &entry["draft"];
        let typed = read(draft);
        let written = write_structure_draft(&typed);
        assert_eq!(drop_nulls(&written), drop_nulls(draft), "{name}: write(read(x)) differs from x");
        // Reading what was written again gives the same typed draft.
        assert_eq!(read(&written), typed, "{name}: the second read differs");
    }
}

// Review Focus 5.
#[test]
fn unknown_fields_survive() {
    let typed = read(&sample("unknown keys"));
    assert_eq!(typed.rest.get("futureField"), Some(&json!(sample("unknown keys")["futureField"])));
    assert!(typed.rest.contains_key("futureField"));
    assert!(typed.columns.iter().any(|column| column.rest.contains_key("futureField")), "column level");
    assert!(typed.indexes.iter().any(|index| index.rest.contains_key("futureField")), "index level");

    let written = write_structure_draft(&typed);
    assert_eq!(written["futureField"], sample("unknown keys")["futureField"]);
    assert!(written["columns"].as_array().unwrap().iter().any(|column| column.get("futureField").is_some()));
    assert!(written["indexes"].as_array().unwrap().iter().any(|index| index.get("futureField").is_some()));

    // A key added by a newer build survives a restore-less read and write too.
    let mut value = bare_draft();
    value["someNewerKey"] = json!({ "nested": [1, "two"] });
    assert_eq!(write_structure_draft(&read(&value))["someNewerKey"], json!({ "nested": [1, "two"] }));

    // A1 Finding 2: inside `extra` and `extra.identity` too.
    let mut value = bare_draft();
    let mut with_extra = serde_json::to_value(column("c1", "id", false)).unwrap();
    with_extra["extra"] =
        json!({ "autoIncrement": true, "futureFlag": true, "identity": { "seed": 1, "futureKey": 1 } });
    value["columns"] = json!([with_extra]);
    let typed = read(&value);
    assert_eq!(typed.columns[0].extra.auto_increment, Some(true));
    assert_eq!(typed.columns[0].extra.rest.get("futureFlag"), Some(&json!(true)));
    let written = write_structure_draft(&typed);
    assert_eq!(written["columns"][0]["extra"]["futureFlag"], json!(true));
    assert_eq!(written["columns"][0]["extra"]["identity"]["futureKey"], json!(1));
    assert_eq!(drop_nulls(&written), drop_nulls(&value));
}

// A1 Finding 2: Tauri stores `Number(v)` (TSE:4806), so a typed 1.5 must not make the draft unreadable.
#[test]
fn fractional_identity_seed_does_not_fail_the_draft() {
    let mut value = bare_draft();
    let mut with_seed = serde_json::to_value(column("c1", "id", false)).unwrap();
    with_seed["extra"] = json!({ "identity": { "seed": 1.5, "increment": 2 } });
    value["columns"] = json!([with_seed]);
    let typed = read_structure_draft(Some(&value)).expect("a fractional seed is readable");
    let typed = typed.expect("present");
    let identity = typed.columns[0].extra.identity.clone().expect("identity");
    assert_eq!(identity.seed_i64(), None, "not an integer the SQL builder accepts");
    assert_eq!(identity.increment_i64(), Some(2));
    // Written back unchanged.
    assert_eq!(write_structure_draft(&typed)["columns"][0]["extra"]["identity"]["seed"], json!(1.5));
    // The IPC conversion drops the seed instead of failing, as Tauri's `Option<i64>` would.
    let sql = dbx_gpui::structure::draft::to_sql_columns(&typed.columns);
    let core = sql[0].extra.as_ref().and_then(|extra| extra.identity.as_ref()).expect("core identity");
    assert_eq!((core.seed, core.increment), (None, Some(2)));

    // A seed of the wrong type stays raw instead of failing the read.
    let mut value = bare_draft();
    let mut with_text = serde_json::to_value(column("c1", "id", false)).unwrap();
    with_text["extra"] = json!({ "identity": { "seed": "1" } });
    value["columns"] = json!([with_text]);
    let typed = read(&value);
    assert_eq!(typed.columns[0].extra.identity.as_ref().and_then(|identity| identity.seed.clone()), None);
    assert_eq!(write_structure_draft(&typed)["columns"][0]["extra"]["identity"]["seed"], json!("1"));
}

// A1 Finding 3: Vue's `draft.x || ""` / `|| []` (TSE:1426-1449) read null as empty.
#[test]
fn null_strings_and_lists_read_as_empty() {
    let mut value = bare_draft();
    for key in ["newTableName", "tableComment", "originalTableComment", "columns", "indexes", "foreignKeys", "triggers"]
    {
        value[key] = Value::Null;
    }
    value["initialized"] = Value::Null;
    let typed = read_structure_draft(Some(&value)).expect("null fields are readable").expect("present");
    assert_eq!((typed.new_table_name.as_str(), typed.table_comment.as_str()), ("", ""));
    assert_eq!(typed.original_table_comment, "");
    assert!(typed.columns.is_empty() && typed.indexes.is_empty());
    assert!(typed.foreign_keys.is_empty() && typed.triggers.is_empty());
    assert!(!typed.initialized);

    // Column `defaultValue` / `comment`.
    let mut value = bare_draft();
    let mut nulls = serde_json::to_value(column("c1", "id", false)).unwrap();
    nulls["defaultValue"] = Value::Null;
    nulls["comment"] = Value::Null;
    value["columns"] = json!([nulls]);
    let typed = read(&value);
    assert_eq!((typed.columns[0].default_value.as_str(), typed.columns[0].comment.as_str()), ("", ""));
}

// A1 Finding 3: a constraint row without `definition` is not dropped by the restore.
#[test]
fn restore_keeps_constraint_rows_without_definition() {
    let mut value = bare_draft();
    value["constraints"] = json!([
        { "name": "accounts_pkey", "constraint_type": "PRIMARY KEY", "columns": ["id"] },
        { "name": "chk", "constraint_type": "CHECK", "definition": null, "deferrable": null },
        { "name": "full", "constraint_type": "UNIQUE", "definition": "UNIQUE (a)", "columns": ["a"] },
    ]);
    let restored = restore_draft(&read(&value), false);
    let names: Vec<&str> = restored.state.constraints.iter().map(|constraint| constraint.name.as_str()).collect();
    assert_eq!(names, ["accounts_pkey", "chk", "full"]);
    assert_eq!(restored.state.constraints[0].definition, "");
    assert_eq!(restored.state.constraints[0].columns, ["id"]);
    assert!(!restored.state.constraints[1].deferrable);
    assert_eq!(restored.state.constraints[2].definition, "UNIQUE (a)");
}

// Fix item (c), A1 Finding 4: an unknown tab or facet reads, restores to the default, and is
// written back unchanged.
#[test]
fn unknown_tab_and_facet_round_trip() {
    let mut value = bare_draft();
    value["activeTab"] = json!("nowhere");
    value["loadedMetadataFacets"] = json!(["columns", "future"]);
    value["scrollPositions"] =
        json!({ "columns": { "scrollTop": 10, "scrollLeft": 0 }, "nowhere": { "scrollTop": 5 } });
    let typed = read_structure_draft(Some(&value)).expect("unknown strings are readable").expect("present");
    assert_eq!(typed.active_tab(), TableInfoTab::Columns);
    assert_eq!(typed.loaded_facets(), Some(vec![MetadataFacet::Columns]));

    let restored = restore_draft(&typed, false);
    assert_eq!(restored.active_tab, TableInfoTab::Columns);
    assert_eq!(restored.loaded_facets, HashSet::from([MetadataFacet::Columns]));
    assert_eq!(
        restored.scroll,
        BTreeMap::from([(TableInfoTab::Columns, StructureViewport { scroll_top: 10.0, scroll_left: 0.0 })])
    );

    let written = write_structure_draft(&typed);
    assert_eq!(written["activeTab"], "nowhere");
    assert_eq!(written["loadedMetadataFacets"], json!(["columns", "future"]));
    assert_eq!(written["scrollPositions"]["nowhere"], json!({ "scrollTop": 5 }));
    assert_eq!(drop_nulls(&written), drop_nulls(&value));
}

// Fix item (d): numbers in unknown keys survive `arbitrary_precision` + `#[serde(flatten)]`.
#[test]
fn numeric_unknown_keys_round_trip() {
    // What `JSON.stringify` can write: integers past u64, `1e+21` from 1e21, fractions.
    let numbers = r#"{ "int": 7, "negative": -3, "float": 1.5, "tenth": 0.1, "big": 12345678901234567890123,
        "exp": 1e+21, "wide": 100000000000000000000, "list": [1, 2.5, -4] }"#;
    let numbers: Value = serde_json::from_str(numbers).expect("numbers");
    let mut value = bare_draft();
    value["futureNumbers"] = numbers.clone();
    value["futureCount"] = json!(42);
    let mut with_numbers = serde_json::to_value(column("c1", "id", false)).unwrap();
    with_numbers["futureNumbers"] = numbers.clone();
    with_numbers["extra"] =
        json!({ "futureNumbers": numbers.clone(), "identity": { "futureNumbers": numbers.clone() } });
    value["columns"] = json!([with_numbers]);

    let typed = read(&value);
    assert_eq!(typed.rest.get("futureCount"), Some(&json!(42)));
    let written = write_structure_draft(&typed);
    assert_eq!(written["futureNumbers"], numbers);
    assert_eq!(written["columns"][0]["futureNumbers"], numbers);
    assert_eq!(written["columns"][0]["extra"]["futureNumbers"], numbers);
    assert_eq!(written["columns"][0]["extra"]["identity"]["futureNumbers"], numbers);
    assert_eq!(drop_nulls(&written), drop_nulls(&value));
    assert_eq!(read(&written), typed);
}

// Review Focus 5; QS:3195.
#[test]
fn legacy_draft_without_dirty_is_dirty() {
    let legacy = sample("legacy without dirty");
    assert!(legacy.get("dirty").is_none(), "the sample really lacks the flag");
    let typed = read(&legacy);
    assert_eq!(typed.dirty, None);
    // Writing it back must not invent `dirty: false`.
    let written = write_structure_draft(&typed);
    assert!(written.get("dirty").is_none());

    let mut store = TabStore::new();
    store.register(TabRecord::blank("s".into(), 1, "c1", "app", TabMode::Structure), RegisterOptions::default());
    for value in [&legacy, &written] {
        store.tab_mut("s").unwrap().extra.insert("structureDraft".into(), value.clone());
        assert!(store.is_dirty("s"), "a draft without the flag is dirty");
    }
    store.tab_mut("s").unwrap().extra.insert("structureDraft".into(), json!({ "dirty": false }));
    assert!(!store.is_dirty("s"));
}

#[test]
fn draft_dirty_flag_uses_pending_or_ddl_dirty() {
    let state = StructureDraftState::default();
    let scroll = BTreeMap::new();
    let make = |pending: bool, ddl: &DdlEdit| {
        create_current_draft(&state, pending, ddl, TableInfoTab::Columns, &[], &scroll, None, true).dirty
    };
    let clean = DdlEdit { content: "CREATE TABLE a (id int)".into(), draft: None };
    let edited = DdlEdit { content: "CREATE TABLE a (id int)".into(), draft: Some("ALTER TABLE a ADD b int".into()) };
    // TSE:196: an edit that only changes surrounding whitespace is not dirty.
    let untouched =
        DdlEdit { content: "CREATE TABLE a (id int)".into(), draft: Some("  CREATE TABLE a (id int)\n".into()) };

    assert_eq!(make(false, &edited), Some(true), "a dirty DDL alone");
    assert_eq!(make(true, &clean), Some(true), "pending alone");
    assert_eq!(make(false, &clean), Some(false), "neither");
    assert_eq!(make(false, &untouched), Some(false), "whitespace-only DDL edit");
}

// TSE:1382.
#[test]
fn ddl_content_only_with_ddl_draft() {
    let state = StructureDraftState::default();
    let scroll = BTreeMap::new();
    let make = |ddl: &DdlEdit| create_current_draft(&state, false, ddl, TableInfoTab::Ddl, &[], &scroll, None, true);

    let without = make(&DdlEdit { content: "CREATE TABLE a (id int)".into(), draft: None });
    assert_eq!(without.ddl_content, None);
    assert_eq!(without.ddl_draft, None);
    let written = write_structure_draft(&without);
    assert!(written.get("ddlContent").is_none());
    assert!(written.get("ddlDraft").is_none());

    let with = make(&DdlEdit { content: "CREATE TABLE a (id int)".into(), draft: Some("x".into()) });
    assert_eq!(with.ddl_content.as_deref(), Some("CREATE TABLE a (id int)"));
    assert_eq!(with.ddl_draft.as_deref(), Some("x"));

    // An edit against an empty baseline still carries the (empty) baseline, as Vue does.
    let empty_base = make(&DdlEdit { content: String::new(), draft: Some("x".into()) });
    assert_eq!(empty_base.ddl_content.as_deref(), Some(""));
}

#[test]
fn created_draft_carries_state_and_round_trips() {
    let mut state = StructureDraftState::default();
    state.new_table_name = "t".into();
    state.mysql_table_engine = "InnoDB".into();
    state.constraints_loaded = true;
    state.triggers_loaded = false;
    state.columns = vec![column("existing:id", "id", true)];
    let mut scroll = BTreeMap::new();
    scroll.insert(TableInfoTab::Indexes, StructureViewport { scroll_top: 120.0, scroll_left: 0.0 });
    let facets = [MetadataFacet::Columns, MetadataFacet::ForeignKeys];

    let draft =
        create_current_draft(&state, true, &DdlEdit::default(), TableInfoTab::Indexes, &facets, &scroll, Some(7), true);
    assert_eq!(draft.dirty, Some(true));
    assert_eq!(draft.active_tab(), TableInfoTab::Indexes);
    assert_eq!(draft.constraints_loaded, Some(true));
    assert_eq!(draft.triggers_loaded, Some(false));
    assert_eq!(draft.applied_initial_tab_request_id, Some(7));

    let written = write_structure_draft(&draft);
    // Vue's key spelling, whole numbers as integers.
    assert_eq!(written["loadedMetadataFacets"], json!(["columns", "foreign-keys"]));
    assert_eq!(written["scrollPositions"], json!({ "indexes": { "scrollTop": 120, "scrollLeft": 0 } }));
    assert_eq!(written["activeTab"], "indexes");
    assert_eq!(read(&written), draft);
}

// Review Focus 5; TSE:1436-1439.
#[test]
fn restored_existing_index_drops_concurrently() {
    let mut value = sample("postgres edit with concurrent new index");
    // A stale flag on an existing index (the editor disables the checkbox for those).
    value["indexes"][1]["concurrently"] = json!(true);
    let restored = restore_draft(&read(&value), false);

    let by_id = |id: &str| restored.state.indexes.iter().find(|index| index.id == id).expect(id).clone();
    assert_eq!(by_id("existing:idx_accounts_name").concurrently, Some(false), "existing index drops it");
    assert_eq!(by_id("existing:accounts_pkey").concurrently, Some(false));
    // TSE:1439: a new index keeps its choice.
    assert_eq!(by_id("new:idx_accounts_owner").concurrently, Some(true));
}

#[test]
fn restore_defaults_match_vue() {
    // TSE:1417: a missing activeTab restores to columns.
    let mut value = bare_draft();
    value.as_object_mut().unwrap().remove("activeTab");
    let restored = restore_draft(&read(&value), false);
    assert_eq!(restored.active_tab, TableInfoTab::Columns);
    // TSE:1447 and :1451.
    assert!(!restored.state.constraints_loaded);
    assert!(restored.state.triggers_loaded);
    assert!(restored.state.constraints.is_empty());
    assert!(restored.scroll.is_empty());
    assert_eq!(restored.ddl, DdlEdit::default());
    assert_eq!(restored.state.table_owner, "");
    assert_eq!(restored.state.mysql_table_engine, "");

    // TSE:1452-1463 with no facet list: active tab columns, no lists, triggersLoaded defaults true.
    let expected: HashSet<MetadataFacet> =
        [MetadataFacet::Columns, MetadataFacet::Triggers, MetadataFacet::Comment].into();
    assert_eq!(restored.loaded_facets, expected);

    // Constraints tab: its own scope, plus the non-empty indexes list; constraintsLoaded unset.
    let mut with_indexes = sample("legacy without dirty");
    with_indexes["activeTab"] = json!("constraints");
    assert!(with_indexes.get("loadedMetadataFacets").is_none());
    let non_empty_fks = !with_indexes["foreignKeys"].as_array().unwrap().is_empty();
    let restored = restore_draft(&read(&with_indexes), false);
    let mut expected: HashSet<MetadataFacet> =
        [MetadataFacet::Constraints, MetadataFacet::Indexes, MetadataFacet::Triggers, MetadataFacet::Comment].into();
    if non_empty_fks {
        expected.insert(MetadataFacet::ForeignKeys);
    }
    assert_eq!(restored.loaded_facets, expected);

    // An explicit list wins over the fallback, and constraintsLoaded true adds nothing by itself.
    let mut explicit = bare_draft();
    explicit["loadedMetadataFacets"] = json!(["owner"]);
    explicit["constraintsLoaded"] = json!(true);
    explicit["triggersLoaded"] = json!(false);
    let restored = restore_draft(&read(&explicit), false);
    assert_eq!(restored.loaded_facets, HashSet::from([MetadataFacet::Owner]));
    assert!(restored.state.constraints_loaded);
    assert!(!restored.state.triggers_loaded);

    // Without the list, a loaded constraints facet is part of the fallback (TSE:1460).
    let mut loaded = bare_draft();
    loaded["constraintsLoaded"] = json!(true);
    loaded["triggersLoaded"] = json!(false);
    let restored = restore_draft(&read(&loaded), false);
    assert_eq!(
        restored.loaded_facets,
        HashSet::from([MetadataFacet::Columns, MetadataFacet::Constraints, MetadataFacet::Comment])
    );
}

#[test]
fn restore_keeps_ddl_baseline_only_when_present() {
    // TSE:1421-1425.
    let restored = restore_draft(&read(&sample("postgres ddl draft")), false);
    assert!(!restored.ddl.content.is_empty());
    assert!(restored.ddl.draft.is_some());
    assert!(restored.ddl.is_dirty());
    assert_eq!(restored.active_tab, TableInfoTab::Ddl);

    let mut value = bare_draft();
    value["ddlContent"] = json!("");
    value["ddlDraft"] = json!("x");
    let restored = restore_draft(&read(&value), false);
    assert_eq!(restored.ddl.content, "");
    assert_eq!(restored.ddl.draft.as_deref(), Some("x"));
}

#[test]
fn restore_carries_scroll_and_initial_tab_request() {
    let restored = restore_draft(&read(&sample("postgres edit with concurrent new index")), false);
    assert_eq!(
        restored.scroll.get(&TableInfoTab::Indexes),
        Some(&StructureViewport { scroll_top: 0.0, scroll_left: 40.0 })
    );
    assert_eq!(
        restored.applied_initial_tab_request_id,
        read(&sample("postgres edit with concurrent new index")).applied_initial_tab_request_id
    );
    assert_eq!(restored.state.new_table_name, "");
}

// TSE:1470.
#[test]
fn needs_column_hydration_for_named_non_new_columns_without_original() {
    assert!(needs_column_draft_metadata_hydration(&[column("c1", "id", false)], false));
    assert!(!needs_column_draft_metadata_hydration(&[column("new:x", "id", false)], false));
    assert!(!needs_column_draft_metadata_hydration(&[column("c1", "", false)], false));
    assert!(!needs_column_draft_metadata_hydration(&[column("c1", "   ", false)], false));
    assert!(!needs_column_draft_metadata_hydration(&[column("c1", "id", true)], false), "has its original");
    assert!(!needs_column_draft_metadata_hydration(&[column("c1", "id", false)], true), "never in create mode");
    assert!(needs_column_draft_metadata_hydration(
        &[column("existing:id", "id", true), column("c2", "b", false)],
        false
    ));

    // restore_draft reports it through `needs_column_hydration`.
    let mut value = bare_draft();
    value["columns"] = serde_json::to_value([column("c1", "id", false)]).unwrap();
    assert!(restore_draft(&read(&value), false).needs_column_hydration);
    assert!(!restore_draft(&read(&value), true).needs_column_hydration);
    assert!(!restore_draft(&read(&sample("mysql edit")), false).needs_column_hydration);
}

#[test]
fn null_structure_draft_reads_as_none() {
    assert_eq!(read_structure_draft(None), Ok(None));
    assert_eq!(read_structure_draft(Some(&Value::Null)), Ok(None));
    assert!(read_structure_draft(Some(&json!("nonsense"))).is_err());
    // Fix item (c): an unknown tab no longer fails the read (see `unknown_tab_and_facet_round_trip`).
    assert!(read_structure_draft(Some(&json!({ "activeTab": "nowhere" }))).is_ok());
}
