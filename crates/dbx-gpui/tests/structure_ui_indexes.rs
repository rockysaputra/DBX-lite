//! P3.4 Task 6: the Indexes tab and the PostgreSQL concurrent index flow (`TableStructureEditor.vue`,
//! "TSE"). The first tests replay the UI parity fixture (`indexGates`,
//! `scripts/gpui/structure-ui-parity.mjs`) and the pure index rules; the rest drive an editor over a
//! fake metadata backend in a 1280x800 window. The fakes never touch the owner's data or the Keychain.
//!
//! Vue: `TSE:1081-1091` (labels), `:3095-3180` (search), `:3333-3432` (add, auto names, toggles,
//! remove, drop), `:3433-3535` (gates, layers A/B, titles), `:2178-2188` (probe recovery), `:1444`
//! (restore), `:4379-4396` (tools), `:4858-4975` (the grid); `concurrentTransition.spec.ts:324`,
//! `concurrent.spec.ts:106-135`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::i18n::{t, I18n, Locale};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::query::guards::{Clock, SystemClock};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::sql::completion::parse_database_type;
use dbx_gpui::structure::apply::{ApplyExec, StructureApplyPorts};
use dbx_gpui::structure::capabilities::{structure_capabilities, TableInfoTab};
use dbx_gpui::structure::concurrent::{
    concurrent_index_availability, concurrent_index_blocking, normalize_unsupported_concurrent_indexes,
    ConcurrentAvailability, ConcurrentInputs, ConcurrentUnavailableReason,
};
use dbx_gpui::structure::draft::{IndexDraft, IndexMeta};
use dbx_gpui::structure::grid_layout::{
    structure_density_metrics, structure_index_persistence, StructureDensity, PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS,
};
use dbx_gpui::structure::metadata::{MetadataFacet, PartitionProbe, StructureMetadataBackend, StructureTarget};
use dbx_gpui::structure::preview::{StructureWarning, CONCURRENT_UNAVAILABLE_KEY};
use dbx_gpui::structure_editor::column_ops::next_search_match;
use dbx_gpui::structure_editor::column_picker::PickerField;
use dbx_gpui::structure_editor::index_rules::{
    can_drop_index, can_edit_index_comment, can_edit_index_draft, can_edit_index_filter, concurrent_cell_title_key,
    generated_index_name, index_search_matches, index_type_cell, index_type_select_value, index_type_text_disabled,
    new_index_draft, refresh_auto_index_name, refresh_auto_index_names, toggle_index_column, IndexTypeCell,
};
use dbx_gpui::structure_editor::indexes_grid::{
    index_column_specs, IndexEdit, COL_ACTIONS, COL_COLUMNS, COL_CONCURRENT, COL_INCLUDED, COL_NAME, COL_TYPE,
    INDEX_LABEL_KEYS,
};
use dbx_gpui::structure_editor::relations::structure_index_table_name;
use dbx_gpui::structure_editor::state::{EditorContext, EditorState};
use dbx_gpui::structure_editor::tab::InitialTabRequest;
use dbx_gpui::structure_editor::StructureEditor;
use dbx_gpui::widgets::form_grid::model::load_widths;
use dbx_gpui::widgets::form_grid::{CellKind, CellRef, CellValue, FormGridDelegate};
use futures::future::LocalBoxFuture;
use gpui_kit::component::input::InputState;
use gpui_kit::{
    div, px, size, AppContext as _, Context, Entity, FocusHandle, Focusable as _, IntoElement, KeyUpEvent, Keystroke,
    Modifiers, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// Fixture replay and pure rules
// ---------------------------------------------------------------------------------------------

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-ui-parity.json")).expect("fixture"))
}

fn arr(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn config(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config")
}

fn context(db_type: &str, table: &str) -> EditorContext {
    let config = config(db_type);
    let target = StructureTarget::from_config(&config, "app", None, Some("public"), table);
    EditorContext::new(target, config, false)
}

/// A context whose server reports `version` (`structureCapabilities` reads the product version).
fn context_with_version(db_type: &str, version: &str) -> EditorContext {
    let config = config(db_type);
    let mut target = StructureTarget::from_config(&config, "app", None, Some("public"), "users");
    target.product_version = Some(version.to_string());
    EditorContext::new(target, config, false)
}

fn reason(name: Option<&str>) -> Option<ConcurrentUnavailableReason> {
    use ConcurrentUnavailableReason as R;
    name.map(|name| match name {
        "existing" => R::Existing,
        "partitioned" => R::Partitioned,
        "unknown" => R::Unknown,
        "primary" => R::Primary,
        "markedForDrop" => R::MarkedForDrop,
        "unsupported" => R::Unsupported,
        other => panic!("unknown reason {other}"),
    })
}

fn meta(name: &str, columns: &[&str], primary: bool) -> IndexMeta {
    serde_json::from_value(json!({ "name": name, "columns": columns, "is_unique": primary, "is_primary": primary }))
        .expect("index meta")
}

fn named_new(id: &str, name: &str, columns: &[&str]) -> IndexDraft {
    let mut index = new_index_draft(&mut || id.to_string());
    index.name = name.to_string();
    index.columns = columns.iter().map(|c| c.to_string()).collect();
    index
}

/// `canEditIndexDraft`, `canEditIndexFilter`, `canEditIndexComment` and `canDropIndex` per dialect and
/// `indexesLoading` (`TSE:3433-3535`), and `concurrentIndexCellTitle` over the 2^7 availability inputs
/// (`TSE:3510-3521`), each checked against the engine's availability too.
#[test]
fn index_gates_match_vue() {
    let section = &fixture()["indexGates"];
    let cases = arr(&section["cases"]);
    assert!(cases.len() >= 9 * 2, "every Lite dialect with and without loading");
    for case in cases {
        let label = format!("{} loading={}", case["dialect"], case["indexesLoading"]);
        let ctx = context(case["connectionDbType"].as_str().expect("connectionDbType"), "users");
        let expected = case["databaseType"].as_str().map(|name| parse_database_type(name).expect("database type"));
        assert_eq!(ctx.db(), expected, "database type of {label}");
        let loading = case["indexesLoading"].as_bool().expect("loading");
        let caps = &ctx.caps.caps;
        let indexes: Vec<IndexDraft> =
            arr(&case["indexes"]).iter().map(|index| serde_json::from_value(index.clone()).expect("index")).collect();
        let gates = arr(&case["gates"]);
        assert_eq!(indexes.len(), gates.len(), "{label}");
        for (at, (index, gate)) in indexes.iter().zip(gates).enumerate() {
            let want = |key: &str| gate[key].as_bool().unwrap_or_else(|| panic!("{key} of {label} {at}"));
            assert_eq!(can_edit_index_draft(index, caps, loading), want("canEditDraft"), "{label} draft {at}");
            assert_eq!(can_edit_index_filter(index, caps, loading), want("canEditFilter"), "{label} filter {at}");
            assert_eq!(can_edit_index_comment(index, caps, loading), want("canEditComment"), "{label} comment {at}");
            assert_eq!(can_drop_index(index, caps, loading), want("canDrop"), "{label} drop {at}");
        }
    }

    let titles = arr(&section["titles"]);
    assert_eq!(titles.len(), 128);
    let base = structure_capabilities(parse_database_type("postgres"), parse_database_type("postgres"), None).caps;
    for entry in titles {
        let input = &entry["input"];
        let flag = |key: &str| input[key].as_bool().expect(key);
        let mut index = new_index_draft(&mut || "x".to_string());
        index.original = flag("hasOriginal").then(|| meta("x", &["id"], false));
        index.is_primary = flag("isPrimary");
        index.marked_for_drop = flag("markedForDrop");
        let mut caps = base;
        caps.index_concurrent = flag("supportsIndexConcurrent");
        caps.create_index = flag("supportsCreateIndex");
        let inputs = ConcurrentInputs {
            partition_status_known: flag("partitionStatusKnown"),
            is_partitioned_parent: flag("isPartitionedParent"),
            indexes_loading: false,
            availability_invalidated: false,
        };
        let want = ConcurrentAvailability {
            enabled: entry["availability"]["enabled"].as_bool().expect("enabled"),
            reason: reason(entry["availability"]["reason"].as_str()),
        };
        let got = concurrent_index_availability(&index, &caps, &inputs);
        assert_eq!(got, want, "{input}");
        assert_eq!(concurrent_cell_title_key(got), entry["title"].as_str().expect("title"), "{input}");
    }
}

/// `refreshAutoIndexName` (`TSE:3375-3388`) through `toggleIndexColumn`: the name follows the table and
/// the columns, takes the next free suffix, lowercases on GaussDB M, and stops once typed.
#[test]
fn auto_name_follows_table_and_columns_until_edited() {
    let mut indexes = vec![named_new("taken", "USERS_EMAIL_IDX", &["email"]), named_new("a", "", &[])];
    indexes[0].name_edited = Some(true);
    toggle_index_column(&mut indexes, "new:a", "email", "users", false);
    assert_eq!(indexes[1].name, "USERS_EMAIL_IDX_2", "the generated name avoids the other index's");
    toggle_index_column(&mut indexes, "new:a", "id", "users", false);
    assert_eq!(indexes[1].name, "USERS_EMAIL_ID_IDX", "the name still generated for the old columns follows");
    // A dropped index's name is free again (`existingIndexNamesForDraft`).
    indexes[0].marked_for_drop = true;
    toggle_index_column(&mut indexes, "new:a", "id", "users", false);
    assert_eq!(indexes[1].name, "USERS_EMAIL_IDX");

    // A typed name (`onIndexNameInput` sets `nameEdited`) is never replaced.
    indexes[1].name = "my_index".into();
    indexes[1].name_edited = Some(true);
    toggle_index_column(&mut indexes, "new:a", "name", "users", false);
    assert_eq!((indexes[1].name.as_str(), indexes[1].columns.len()), ("my_index", 2));

    // A name that is not the generated one stays, even without `nameEdited`.
    let mut custom = named_new("b", "keep_me", &["id"]);
    refresh_auto_index_name(&mut custom, &["id".to_string()], "users", &[], false);
    assert_eq!(custom.name, "keep_me");

    // An existing index never follows.
    let mut existing = named_new("c", "", &["id"]);
    existing.original = Some(meta("", &["id"], false));
    refresh_auto_index_name(&mut existing, &[], "users", &[], false);
    assert_eq!(existing.name, "");

    // GaussDB M: lowercase, and the comparison ignores case.
    let mut gauss = vec![named_new("g", "", &[])];
    toggle_index_column(&mut gauss, "new:g", "email", "Users", true);
    assert_eq!(gauss[0].name, "users_email_idx");
    toggle_index_column(&mut gauss, "new:g", "id", "Users", true);
    assert_eq!(gauss[0].name, "users_email_id_idx");
    assert_eq!(generated_index_name("users", &["id".to_string()], &[], true), "users_id_idx");
}

/// `structureIndexTableName` (`TSE:3362`) is the new table name in create mode, and the
/// `watch([tableName, newTableName])` (`TSE:4129-4133`) refreshes every auto name against it. As in
/// Vue, the watch compares against names generated for the new table, so only an empty name moves
/// once a name was generated for the old one.
#[test]
fn create_mode_name_uses_new_table_name() {
    let create = context("postgres", "");
    assert!(create.create_mode());
    let mut state = EditorState::new(true);
    state.draft.new_table_name = "  orders ".into();
    assert_eq!(structure_index_table_name(&state.draft, &create), "orders");
    let edit = context("postgres", "users");
    assert_eq!(structure_index_table_name(&state.draft, &edit), "users");

    let mut indexes =
        vec![named_new("a", "", &[]), named_new("b", "", &["id"]), named_new("c", "USERS_ID_IDX", &["id"])];
    refresh_auto_index_names(&mut indexes, "orders", false);
    assert_eq!(indexes[0].name, "ORDERS_IDX");
    assert_eq!(indexes[1].name, "ORDERS_ID_IDX");
    assert_eq!(indexes[2].name, "USERS_ID_IDX", "a name generated for the old table is not the new table's");

    // Picking a column in create mode names the index after the typed table.
    let table = structure_index_table_name(&state.draft, &create);
    let mut picked = vec![named_new("d", "", &[])];
    toggle_index_column(&mut picked, "new:d", "id", &table, false);
    assert_eq!(picked[0].name, "ORDERS_ID_IDX");
}

/// `TSE:4914-4924`: the PostgreSQL types as a monospace select whose value is `indexType || 'BTREE'`;
/// a dialect without a list gets the monospace text box with the `BTREE` placeholder, disabled without
/// the `indexType` capability.
#[test]
fn type_select_or_text_by_options() {
    let pg = context("postgres", "users");
    assert_eq!(
        index_type_cell(&pg.caps, None),
        IndexTypeCell::Select(["BTREE", "HASH", "GIST", "SPGIST", "GIN", "BRIN"].map(String::from).to_vec())
    );
    let m = structure_density_metrics(StructureDensity::Compact);
    let specs = index_column_specs(&pg.caps, None, m);
    assert_eq!(specs[COL_TYPE].kind, CellKind::Select { searchable: false, allow_custom: false, mono: true });
    assert_eq!(index_type_select_value(""), "BTREE");
    assert_eq!(index_type_select_value("GIN"), "GIN");

    let mut text_dialects = 0;
    for db in ["mysql", "postgres", "sqlserver", "oracle", "sqlite", "clickhouse", "informix", "firebird", "iris"] {
        let ctx = context(db, "users");
        let specs = index_column_specs(&ctx.caps, None, m);
        let caps = &ctx.caps.caps;
        match index_type_cell(&ctx.caps, None) {
            IndexTypeCell::Select(options) => {
                assert!(!options.is_empty(), "{db}");
                assert!(matches!(specs[COL_TYPE].kind, CellKind::Select { mono: true, .. }), "{db}");
            }
            IndexTypeCell::Text => {
                text_dialects += 1;
                assert_eq!(specs[COL_TYPE].kind, CellKind::Text { mono: true }, "{db}");
                let index = new_index_draft(&mut || "n".to_string());
                assert_eq!(
                    index_type_text_disabled(&index, caps, false),
                    !caps.create_index || !caps.index_type,
                    "{db}"
                );
                assert!(index_type_text_disabled(&index, caps, true), "{db}: never while loading");
            }
        }
    }
    assert!(text_dialects > 0, "some Lite dialect has no index type list");
    // The GaussDB M profile has its own list (`TSE:895`).
    let gauss = context("gaussdb", "users");
    if gauss.caps.caps.index_type {
        assert_eq!(index_type_cell(&gauss.caps, Some("GaussDB-M")), IndexTypeCell::Select(vec!["UBTREE".to_string()]));
    }
}

/// `filteredIndexRowIds` / `indexMatchesSearch` (`TSE:1108-1112`, `:3095-3102`).
#[test]
fn index_search_and_next_match() {
    let mut a = named_new("a", "users_email_idx", &["email"]);
    a.comment = "Primary Contact".into();
    let b = named_new("b", "users_name_idx", &["name"]);
    let mut c = named_new("c", "users_tags_idx", &["tags"]);
    c.index_type = "GIN".into();
    c.included_columns = vec!["email".into()];
    let indexes = vec![a, b, c];
    assert_eq!(index_search_matches(&indexes, "EMAIL"), ["new:a", "new:c"], "name, columns or included");
    assert_eq!(index_search_matches(&indexes, " CONTACT "), ["new:a"], "trimmed, case-insensitive comment");
    assert_eq!(index_search_matches(&indexes, "gin"), ["new:c"]);
    assert!(index_search_matches(&indexes, "  ").is_empty());
    // `scrollToIndexSearchMatch`: `(current + direction + length) % length`, from no highlight too.
    let matches = index_search_matches(&indexes, "email");
    assert_eq!(next_search_match(&matches, None, 1).as_deref(), Some("new:a"));
    assert_eq!(next_search_match(&matches, Some("new:a"), 1).as_deref(), Some("new:c"));
    assert_eq!(next_search_match(&matches, Some("new:c"), 1).as_deref(), Some("new:a"), "wraps");
    assert_eq!(next_search_match(&matches, None, -1).as_deref(), Some("new:a"), "(-1 - 1 + 2) % 2");
    assert_eq!(next_search_match(&matches, Some("new:a"), -1).as_deref(), Some("new:c"));
}

/// The nine columns (`indexColLabels`, `indexColWidths`): every width is entry `i` of the stored list,
/// the last column has no resize handle, and only 0, 1 and 6 are read from and written to the store
/// (`PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS`, `TSE:645-680`).
#[test]
fn index_widths_persist_columns_0_1_6() {
    let pg = context("postgres", "users");
    for density in StructureDensity::ALL {
        let m = structure_density_metrics(density);
        let specs = index_column_specs(&pg.caps, None, m);
        assert_eq!(specs.len(), 9);
        for (col, spec) in specs.iter().enumerate() {
            assert_eq!(spec.label_key, INDEX_LABEL_KEYS[col]);
            assert_eq!(spec.width, m.indexes[col], "{} {col}", density.as_str());
            assert_eq!(spec.min_width, m.min_index_column_width);
            assert_eq!(spec.slot, Some(col));
            assert_eq!(spec.resizable, col != COL_ACTIONS, "only the last column has no handle");
        }
    }
    let p = structure_index_persistence(StructureDensity::Compact);
    assert_eq!(p.persisted, Some(&PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS[..]));
    assert_eq!(PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS, [0, 1, 6]);
    let defaults = structure_density_metrics(StructureDensity::Compact).indexes;
    let row = json!({ "compact": [200, 300, 99, 99, 99, 99, 250, 99, 99] });
    let widths = load_widths(&row, &p, p.fallback);
    for (col, width) in widths.iter().enumerate() {
        let want = match col {
            0 => 200.,
            1 => 300.,
            6 => 250.,
            _ => defaults[col],
        };
        assert_eq!(*width, want, "column {col}");
    }
}

/// Review Focus 4, `concurrent.spec.ts:129`: a confirmed partitioned parent clears the flag (it is not
/// transient) and reports the draft, so Save blocks.
#[test]
fn partitioned_parent_clears_concurrent_in_layer_a() {
    let pg = context("postgres", "users");
    let mut index = named_new("a", "users_email_idx", &["email"]);
    index.concurrently = Some(true);
    let inputs = ConcurrentInputs {
        partition_status_known: true,
        is_partitioned_parent: true,
        indexes_loading: false,
        availability_invalidated: false,
    };
    let (indexes, invalidated) = normalize_unsupported_concurrent_indexes(vec![index], &pg.caps.caps, &inputs);
    assert_eq!(indexes[0].concurrently, Some(false));
    assert_eq!(invalidated, ["new:a"]);
}

/// The capability gates of layer A and its unknown-status case (`TSE:4039-4045`). Vue keeps
/// `indexConcurrent` on PostgreSQL before 11 (only `indexInclude` goes,
/// `tableStructureCapabilities.ts:122-126`), so the checkbox stays there; the PostgreSQL family
/// without the capability (GaussDB) draws "—", and layer A is a no-op there: the stale flag is neither
/// invalidated nor blocking. On PostgreSQL with an unverified table the flag is kept and blocks.
#[test]
fn capability_gates_and_unknown_status_in_layer_a() {
    let m = structure_density_metrics(StructureDensity::Compact);
    let old = context_with_version("postgres", "PostgreSQL 10.4 on x86_64-pc-linux-gnu");
    assert!(old.caps.caps.index_concurrent && !old.caps.caps.index_include);
    assert_eq!(index_column_specs(&old.caps, None, m)[COL_CONCURRENT].kind, CellKind::Checkbox);

    let gauss = context("gaussdb", "users");
    assert!(!gauss.caps.caps.index_concurrent);
    assert_eq!(index_column_specs(&gauss.caps, None, m)[COL_CONCURRENT].kind, CellKind::Label);
    let mut stale = named_new("a", "users_email_idx", &["email"]);
    stale.concurrently = Some(true);
    let mut state = EditorState::new(false);
    state.draft.indexes = vec![stale.clone()];
    state.partition = PartitionProbe { known: false, is_partitioned_parent: false };
    assert!(!state.normalize_concurrent(&gauss), "no concurrent builds: layer A does nothing");
    assert_eq!(state.draft.indexes[0].concurrently, Some(true));
    assert!(!state.availability_invalidated);
    assert!(!concurrent_index_blocking(&state.draft.indexes, &gauss.caps.caps, &state.concurrent_inputs()));

    // The same draft on PostgreSQL with an unverified table: invalidated, the intent kept.
    let pg = context("postgres", "users");
    assert!(state.normalize_concurrent(&pg));
    assert_eq!(state.draft.indexes[0].concurrently, Some(true));
    assert!(state.availability_invalidated);
    assert!(state.preview.statements.is_empty());
    assert_eq!(state.preview.warnings, [StructureWarning::Key(CONCURRENT_UNAVAILABLE_KEY)]);
    assert!(!state.preview.pending && !state.preview.loading);
}

/// Review C #5: the capability change that does invalidate in Vue. `createIndex` is lost while
/// `indexConcurrent` stays on, on a known, non-partitioned table: the reason is `Unsupported`, which
/// is definitive, so layer A clears the flag and blocks Save (`concurrent.rs`, `TSE:3478-3492`).
#[test]
fn capability_loss_without_create_index_clears_and_blocks() {
    let mut pg = context("postgres", "users");
    pg.caps.caps.create_index = false;
    assert!(pg.caps.caps.index_concurrent);
    let mut index = named_new("a", "users_email_idx", &["email"]);
    index.concurrently = Some(true);
    let mut state = EditorState::new(false);
    state.draft.indexes = vec![index];
    state.partition = PartitionProbe { known: true, is_partitioned_parent: false };
    let availability =
        concurrent_index_availability(&state.draft.indexes[0], &pg.caps.caps, &state.concurrent_inputs());
    assert_eq!(availability.reason, Some(ConcurrentUnavailableReason::Unsupported));

    assert!(state.normalize_concurrent(&pg));
    assert_eq!(state.draft.indexes[0].concurrently, Some(false), "Unsupported clears the flag");
    assert!(state.availability_invalidated);
    assert!(state.preview.statements.is_empty());
    assert_eq!(state.preview.warnings, [StructureWarning::Key(CONCURRENT_UNAVAILABLE_KEY)]);
}

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
    Box::pin(async move { Ok(value) })
}

fn column(name: &str, primary: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": "int", "is_nullable": !primary, "column_default": null,
        "is_primary_key": primary, "extra": null, "comment": null, "numeric_precision": null,
        "numeric_scale": null, "character_maximum_length": null,
    }))
    .expect("column")
}

fn index_info(name: &str, columns: &[&str], primary: bool) -> IndexInfo {
    serde_json::from_value(json!({
        "name": name, "columns": columns, "is_unique": primary, "is_primary": primary,
        "filter": null, "index_type": "btree", "included_columns": null, "comment": null,
    }))
    .expect("index")
}

/// The fake's answers; the tests change them between loads.
struct FakeState {
    indexes: RefCell<Result<Vec<IndexInfo>, String>>,
    /// `Ok(is_partitioned_parent)`, or the probe's failure.
    probe: RefCell<Result<bool, String>>,
}

impl Default for FakeState {
    fn default() -> Self {
        FakeState {
            indexes: RefCell::new(Ok(vec![
                index_info("users_pkey", &["id"], true),
                index_info("idx_a", &["email"], false),
            ])),
            probe: RefCell::new(Ok(false)),
        }
    }
}

struct Fake(Rc<FakeState>);

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        ok(())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        ok(vec![column("id", true), column("email", false), column("name", false)])
    }
    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        let answer = self.0.indexes.borrow().clone();
        Box::pin(async move { answer })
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
        let answer = self.0.probe.borrow().clone();
        Box::pin(async move {
            answer.map(|parent| TablePartitionStatus { is_partitioned_parent: parent, is_partition: false })
        })
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        ok(None)
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        ok(Vec::new())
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

struct FakePorts;

impl StructureApplyPorts for FakePorts {
    fn run_guarded(
        &mut self,
        _: &StructureTarget,
        _: String,
        execute: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
        Box::pin(async move {
            match execute.await {
                Ok(exec) => Guarded::Done(exec),
                Err(error) => Guarded::Failed(error),
            }
        })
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
        ok(Some(0))
    }
    fn apply_sqlite(
        &mut self,
        t: &StructureTarget,
        _: dbx_core::table_structure_sql::TableStructureSqlOptions,
        _: String,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        self.execute_batch(t, Vec::new(), 0)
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

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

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

/// A debug selector built at run time (`debug_bounds` takes a `&'static str`).
fn leak(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

struct Host {
    editor: Entity<StructureEditor>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.editor.clone())
    }
}

struct Shell {
    editor: Entity<StructureEditor>,
    fake: Rc<FakeState>,
    cx: VisualTestContext,
}

/// An editor of `users` on a `ctx` connection, started (and loaded unless a draft is restored), in a
/// 1280x800 window.
fn open_with(
    cx: &mut TestAppContext,
    ctx: EditorContext,
    fake: FakeState,
    draft: Option<dbx_gpui::structure::persist::StructureEditorDraft>,
) -> Shell {
    let fake = Rc::new(fake);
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
                draft,
                backend,
                Rc::new(|| Box::new(FakePorts) as Box<dyn StructureApplyPorts>),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        let host = cx.new(|_| Host { editor });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let mut shell = Shell { editor, fake, cx };
    let editor = shell.editor.clone();
    shell.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
    shell.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    shell
}

fn open_shell(cx: &mut TestAppContext, db_type: &str, fake: FakeState) -> Shell {
    open_with(cx, context(db_type, "users"), fake, None)
}

impl Shell {
    fn wait(&mut self, mut done: impl FnMut(&StructureEditor) -> bool) {
        let editor = self.editor.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| done(editor.read(cx))));
    }

    fn read<R>(&mut self, f: impl FnOnce(&StructureEditor, &gpui_kit::App) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx), cx))
    }

    fn update(&mut self, f: impl FnOnce(&mut StructureEditor, &mut Window, &mut Context<StructureEditor>)) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
    }

    /// Time passes: the 300 ms preview debounce and the 1800 ms highlight run.
    fn advance(&mut self, millis: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
    }

    /// Lets the preview debounce run and returns the settled statements.
    fn settled_statements(&mut self) -> Vec<String> {
        self.advance(300);
        self.wait(|editor| !editor.state().preview.pending && !editor.state().preview.loading);
        self.read(|editor, _| editor.state().preview.statements.clone())
    }

    /// Opens a tab and waits for its metadata (`TSE:3966`).
    fn goto(&mut self, tab: TableInfoTab, facet: MetadataFacet) {
        self.update(|editor, window, cx| editor.set_active_tab(tab, window, cx));
        self.wait(move |editor| {
            !editor.state().loading && !editor.state().secondary.any() && editor.state().loaded.contains(&facet)
        });
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn type_into(&mut self, input: Entity<InputState>, text: &str) {
        self.cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
    }

    fn indexes(&mut self) -> Vec<IndexDraft> {
        self.read(|editor, _| editor.state().draft.indexes.clone())
    }

    fn row_of(&mut self, id: &str) -> usize {
        self.indexes().iter().position(|index| index.id == id).unwrap_or_else(|| panic!("no index {id}"))
    }

    /// Adds an index the way Add Index does and returns its id.
    fn add_index(&mut self) -> String {
        self.update(|editor, window, cx| editor.add_index(window, cx));
        self.indexes().last().expect("the new index").id.clone()
    }

    /// The grid's cell state of `(row, col)` as last pushed by the editor.
    fn cell(&mut self, row: usize, col: usize) -> dbx_gpui::widgets::form_grid::CellState {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| {
            let grid = editor.read(cx).indexes_grid().expect("the Indexes grid");
            grid.read(cx).delegate().cell(row, col)
        })
    }

    fn text(&mut self, key: &str) -> String {
        self.cx.update(|_, cx| t(cx, key).to_string())
    }

    /// A key as the keyboard sends it: down, then up (a focused button clicks on the key-up).
    fn press(&mut self, key: &'static str) {
        self.cx.simulate_keystrokes(key);
        self.cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(key).expect("keystroke") });
        self.cx.run_until_parked();
    }

    fn focus(&mut self, handle: &FocusHandle) {
        self.cx.update(|window, cx| window.focus(handle, cx));
        self.cx.run_until_parked();
    }

    fn focused(&mut self, handle: &FocusHandle) -> bool {
        self.cx.update(|window, _| handle.is_focused(window))
    }

    /// How many Tab stops the grid's Custom cell `(row, col)` has.
    fn custom_stops(&mut self, row: usize, col: usize) -> usize {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| {
            let grid = editor.read(cx).indexes_grid().expect("the Indexes grid");
            grid.read(cx).delegate().custom_focus(row, col, cx).len()
        })
    }
}

/// A new PostgreSQL index on `email` with Concurrent checked, and its id.
fn concurrent_email_index(shell: &mut Shell) -> String {
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    let id = shell.add_index();
    let target = id.clone();
    shell.update(move |editor, window, cx| {
        editor.update_draft(
            |draft| {
                let index = draft.indexes.iter_mut().find(|index| index.id == target).expect("new index");
                index.columns = vec!["email".into()];
                index.name = "idx_users_email".into();
            },
            window,
            cx,
        )
    });
    let target = id.clone();
    shell.update(move |editor, window, cx| editor.set_index_field(&target, IndexEdit::Concurrent(true), window, cx));
    assert_eq!(shell.indexes().last().unwrap().concurrently, Some(true));
    id
}

fn is_concurrent_create(statements: &[String]) -> bool {
    statements.iter().any(|sql| sql.contains("CREATE INDEX CONCURRENTLY"))
}

// ---------------------------------------------------------------------------------------------
// The concurrent flow (Review Focus 4)
// ---------------------------------------------------------------------------------------------

/// `concurrentTransition.spec.ts:324`: a failed partition probe keeps the user's Concurrent intent but
/// fails closed (no SQL, the blocks-save warning and error, Apply off, the checkbox disabled with the
/// "unavailable" title); a later known, non-partitioned probe lifts the block and the same
/// `CREATE INDEX CONCURRENTLY` comes back.
#[gpui_kit::test]
fn failed_probe_preserves_intent_and_recovers(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    let id = concurrent_email_index(&mut shell);
    let row = shell.row_of(&id);
    let cell = shell.cell(row, COL_CONCURRENT);
    assert!(!cell.disabled && cell.value == CellValue::Bool(true));
    assert!(is_concurrent_create(&shell.settled_statements()));
    assert!(shell.read(|editor, _| editor.can_apply()));

    // The next probe fails; a tab with an unloaded facet reloads and probes again.
    *shell.fake.probe.borrow_mut() = Err("partition probe unavailable".into());
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    let blocks = shell.text(CONCURRENT_UNAVAILABLE_KEY);
    let index = shell.indexes().into_iter().find(|index| index.id == id).expect("the draft index is kept");
    assert_eq!(index.concurrently, Some(true), "the intent survives an unknown status");
    assert!(shell.read(|editor, _| editor.state().availability_invalidated));
    assert_eq!(shell.read(|editor, _| editor.state().error_message.clone()), blocks);
    let statements = shell.settled_statements();
    assert!(statements.is_empty(), "no SQL reaches the preview: {statements:?}");
    assert_eq!(
        shell.read(|editor, _| editor.state().preview.warnings.clone()),
        [StructureWarning::Key(CONCURRENT_UNAVAILABLE_KEY)]
    );
    assert!(!shell.read(|editor, _| editor.can_apply()));
    let (caps, inputs) = shell.read(|editor, _| (editor.context().caps.caps, editor.state().concurrent_inputs()));
    let availability = concurrent_index_availability(&index, &caps, &inputs);
    assert_eq!(availability.reason, Some(ConcurrentUnavailableReason::Unknown));
    assert_eq!(concurrent_cell_title_key(availability), "structureEditor.concurrentUnavailableTooltip");

    // The checkbox on the Indexes tab: checked, disabled, the "unavailable" title.
    shell.update(|editor, window, cx| editor.set_active_tab(TableInfoTab::Indexes, window, cx));
    shell.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    let unavailable = shell.text("structureEditor.concurrentUnavailableTooltip");
    // The facet is still loaded, so the tab does not reload it.
    let row = shell.row_of(&id);
    let cell = shell.cell(row, COL_CONCURRENT);
    assert!(cell.disabled && cell.value == CellValue::Bool(true));
    assert_eq!(cell.title.as_deref(), Some(unavailable.as_str()));
    shell.update(|editor, window, cx| editor.set_active_tab(TableInfoTab::Triggers, window, cx));

    // Recovery: Refresh probes again, the table is known and not partitioned.
    *shell.fake.probe.borrow_mut() = Ok(false);
    shell.update(|editor, window, cx| editor.reload_from_database(window, cx));
    shell.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    assert!(!shell.read(|editor, _| editor.state().availability_invalidated));
    let index = shell.indexes().into_iter().find(|index| index.id == id).expect("the draft index is kept");
    assert_eq!(index.concurrently, Some(true));
    let statements = shell.settled_statements();
    assert!(is_concurrent_create(&statements), "{statements:?}");
    assert!(!statements.iter().any(|sql| sql.contains("CREATE INDEX \"idx_users_email\"")), "never a blocking CREATE");
    assert!(shell.read(|editor, _| editor.state().error_message.is_empty()));
    assert!(shell.read(|editor, _| editor.can_apply()));
}

/// `concurrent.spec.ts:129` in the editor: a probe that confirms a partitioned parent clears the flag,
/// blocks Save and shows the error; the checkbox title names the partitioned parent. A later
/// non-partitioned probe lifts the block, but the cleared intent stays cleared.
#[gpui_kit::test]
fn partitioned_parent_clears_concurrent(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    let id = concurrent_email_index(&mut shell);
    *shell.fake.probe.borrow_mut() = Ok(true);
    shell.goto(TableInfoTab::Triggers, MetadataFacet::Triggers);
    let index = shell.indexes().into_iter().find(|index| index.id == id).expect("the draft index");
    assert_eq!(index.concurrently, Some(false), "a partitioned parent is definitive");
    assert!(shell.read(|editor, _| editor.state().availability_invalidated));
    let blocks = shell.text(CONCURRENT_UNAVAILABLE_KEY);
    assert_eq!(shell.read(|editor, _| editor.state().error_message.clone()), blocks);
    assert!(shell.settled_statements().is_empty());
    assert!(!shell.read(|editor, _| editor.can_apply()));
    let (caps, inputs) = shell.read(|editor, _| (editor.context().caps.caps, editor.state().concurrent_inputs()));
    let availability = concurrent_index_availability(&index, &caps, &inputs);
    assert_eq!(concurrent_cell_title_key(availability), "structureEditor.concurrentPartitionedTooltip");

    *shell.fake.probe.borrow_mut() = Ok(false);
    shell.update(|editor, window, cx| editor.reload_from_database(window, cx));
    shell.wait(|editor| !editor.state().loading && !editor.state().secondary.any());
    assert!(!shell.read(|editor, _| editor.state().availability_invalidated));
    let statements = shell.settled_statements();
    assert!(!is_concurrent_create(&statements), "the cleared flag does not come back: {statements:?}");
    assert!(statements.iter().any(|sql| sql.contains("CREATE INDEX")), "{statements:?}");
}

/// `TSE:1444`: a restored draft runs layer A against the current inputs. Here a restored new index
/// flagged primary (definitively unavailable) loses its flag, the availability is invalidated and the
/// blocks-save error shows; existing indexes never keep a restored flag (`TSE:1440`).
#[gpui_kit::test]
fn restored_draft_runs_layer_a(cx: &mut TestAppContext) {
    let ctx = context("postgres", "users");
    let mut source = EditorState::new(false);
    let mut primary = named_new("p", "users_pk_new", &["id"]);
    primary.is_primary = true;
    primary.concurrently = Some(true);
    let mut existing = named_new("e", "idx_a", &["email"]);
    existing.original = Some(meta("idx_a", &["email"], false));
    existing.concurrently = Some(true);
    source.draft.indexes = vec![existing, primary];
    source.loaded.extend([MetadataFacet::Columns, MetadataFacet::Indexes, MetadataFacet::Comment]);
    let draft = source.current_draft(&ctx);
    assert!(draft.initialized);

    let mut shell = open_with(cx, ctx, FakeState::default(), Some(draft));
    let indexes = shell.indexes();
    assert_eq!(indexes.len(), 2);
    assert_eq!(indexes[0].concurrently, Some(false), "an existing index's restored flag is dropped");
    assert_eq!(indexes[1].concurrently, Some(false), "layer A cleared the definitive one");
    assert!(shell.read(|editor, _| editor.state().availability_invalidated));
    let blocks = shell.text(CONCURRENT_UNAVAILABLE_KEY);
    assert_eq!(shell.read(|editor, _| editor.state().error_message.clone()), blocks);
    assert!(!shell.read(|editor, _| editor.can_apply()));
}

// ---------------------------------------------------------------------------------------------
// The grid
// ---------------------------------------------------------------------------------------------

/// `concurrentIndexCellTitle` (`TSE:3510-3521`) on the drawn cells: a new index on a verified table is
/// enabled with the default title, an existing index is disabled with its own, and the partitioned and
/// unknown states change the new index's title.
#[gpui_kit::test]
fn concurrent_checkbox_title_follows_reason(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    let id = shell.add_index();
    let row = shell.row_of(&id);
    let existing = shell.row_of("existing:idx_a");
    let title = |shell: &mut Shell, key: &str| shell.text(key);

    let cell = shell.cell(row, COL_CONCURRENT);
    assert!(!cell.disabled);
    assert_eq!(cell.caption.as_deref(), Some("No"));
    assert_eq!(cell.title, Some(title(&mut shell, "structureEditor.concurrentTooltip")));
    let cell = shell.cell(existing, COL_CONCURRENT);
    assert!(cell.disabled);
    assert_eq!(cell.title, Some(title(&mut shell, "structureEditor.concurrentExistingIndexTooltip")));

    shell.update(|editor, _, cx| {
        editor.state_mut().partition = PartitionProbe { known: true, is_partitioned_parent: true };
        cx.notify();
    });
    let cell = shell.cell(row, COL_CONCURRENT);
    assert!(cell.disabled);
    assert_eq!(cell.title, Some(title(&mut shell, "structureEditor.concurrentPartitionedTooltip")));

    shell.update(|editor, _, cx| {
        editor.state_mut().partition = PartitionProbe { known: false, is_partitioned_parent: false };
        cx.notify();
    });
    let cell = shell.cell(row, COL_CONCURRENT);
    assert!(cell.disabled);
    assert_eq!(cell.title, Some(title(&mut shell, "structureEditor.concurrentUnavailableTooltip")));
}

/// `TSE:4955`: off PostgreSQL the Concurrent column is the muted "—", with no title.
#[gpui_kit::test]
fn concurrent_column_is_a_dash_off_postgres(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "mysql", FakeState::default());
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    let cell = shell.cell(0, COL_CONCURRENT);
    assert_eq!((cell.value, cell.placeholder.as_deref(), cell.title), (CellValue::None, Some("—"), None));
}

/// `toggleDropIndex` / `removeNewIndex` (`TSE:3424-3431`): Drop marks an existing index (the row dims)
/// and turns into Restore; Remove deletes a new one.
#[gpui_kit::test]
fn existing_index_drop_restore_toggles(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    let row = shell.row_of("existing:idx_a");
    shell.click(leak(format!("index-drop-{row}")));
    assert!(shell.indexes()[row].marked_for_drop);
    let dimmed = shell.read(|editor, cx| editor.indexes_grid().unwrap().read(cx).delegate().row_flags(row).dimmed);
    assert!(dimmed);
    let cell = shell.cell(row, COL_NAME);
    assert!(cell.disabled, "a dropped index is not editable");
    shell.click(leak(format!("index-drop-{row}")));
    assert!(!shell.indexes()[row].marked_for_drop, "Restore");

    let id = shell.add_index();
    let new_row = shell.row_of(&id);
    assert!(!shell.has(leak(format!("index-drop-{new_row}"))));
    shell.click(leak(format!("index-remove-{new_row}")));
    assert!(shell.indexes().iter().all(|index| index.id != id));

    // While the indexes load nothing drops (`canDropIndex`).
    shell.update(|editor, _, _| editor.state_mut().secondary.indexes = true);
    shell.update(|editor, window, cx| editor.toggle_drop_index("existing:idx_a", window, cx));
    assert!(!shell.indexes()[row].marked_for_drop);
}

/// `TSE:4959`: the primary index shows the outline Primary badge and no Drop button.
#[gpui_kit::test]
fn primary_index_shows_badge(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    let row = shell.row_of("existing:users_pkey");
    assert!(shell.has(leak(format!("index-primary-badge-{row}"))));
    assert!(!shell.has(leak(format!("index-drop-{row}"))));
    let other = shell.row_of("existing:idx_a");
    assert!(!shell.has(leak(format!("index-primary-badge-{other}"))));
    assert!(shell.has(leak(format!("index-drop-{other}"))));
    assert!(shell.cell(row, COL_NAME).disabled, "a primary index is not editable");
}

/// `TSE:4863-4865`: a failed indexes facet shows its error in the destructive block, not the grid.
#[gpui_kit::test]
fn indexes_error_shows_destructive_block(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.indexes.borrow_mut() = Err("index boom".into());
    let mut shell = open_shell(cx, "mysql", fake);
    shell.update(|editor, window, cx| editor.set_active_tab(TableInfoTab::Indexes, window, cx));
    shell.wait(|editor| {
        !editor.state().loading
            && !editor.state().secondary.any()
            && editor.state().secondary_errors.contains_key(&MetadataFacet::Indexes)
    });
    assert!(shell.has("structure-indexes-error"));
    assert!(!shell.has("structure-indexes-loading"));
    assert!(shell.read(|editor, _| editor.indexes_grid().is_none()), "no grid is drawn");
}

/// The Columns picker (`TSE:4890-4906`): the trigger opens the searchable checkbox menu over the table's
/// columns; a click toggles a column (the auto name follows) and keeps the menu open; the search
/// filters; a press outside closes it and clears the search. The Included picker toggles its own list.
#[gpui_kit::test]
fn columns_picker_toggles_and_searches(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    let id = shell.add_index();
    let row = shell.row_of(&id);
    // `addIndex` focuses the new row's name input.
    let focused = shell.read(|editor, cx| editor.indexes_grid().unwrap().read(cx).focused_cell());
    assert_eq!(focused, Some(CellRef { row, col: COL_NAME }));

    shell.click(leak(format!("index-columns-picker-{row}")));
    assert_eq!(shell.read(|editor, cx| editor.index_picker_target(cx)), Some((id.clone(), PickerField::Columns)));
    let picker = shell.read(|editor, _| editor.index_picker()).expect("picker");
    let visible = |shell: &mut Shell| shell.cx.update(|_, cx| picker.read(cx).visible_options(cx));
    assert_eq!(visible(&mut shell), ["id", "email", "name"]);
    shell.click("index-column-picker-item-1");
    let index = shell.indexes()[row].clone();
    assert_eq!(index.columns, ["email"]);
    assert_eq!(index.name, "USERS_EMAIL_IDX");
    assert!(shell.read(|editor, cx| editor.index_picker_target(cx)).is_some(), "the menu stays open");
    assert_eq!(shell.cx.update(|_, cx| picker.read(cx).selected().to_vec()), ["email"]);

    let search = shell.cx.update(|_, cx| picker.read(cx).search_input().clone());
    shell.type_into(search.clone(), "na");
    assert_eq!(visible(&mut shell), ["name"]);
    shell.click("index-column-picker-item-0");
    assert_eq!(shell.indexes()[row].columns, ["email", "name"]);
    assert_eq!(shell.indexes()[row].name, "USERS_EMAIL_NAME_IDX");

    // A press outside closes the menu without reaching its target, and clears the search.
    let before = shell.indexes().len();
    shell.click("structure-add-index");
    assert!(shell.read(|editor, cx| editor.index_picker_target(cx)).is_none());
    assert_eq!(shell.indexes().len(), before, "the modal menu ate the press");
    assert_eq!(shell.cx.update(|_, cx| search.read(cx).value().to_string()), "");

    // The Included picker (PostgreSQL 11+ has `indexInclude`).
    shell.click(leak(format!("index-included-picker-{row}")));
    assert_eq!(shell.read(|editor, cx| editor.index_picker_target(cx)), Some((id.clone(), PickerField::Included)));
    shell.click("index-column-picker-item-0");
    assert_eq!(shell.indexes()[row].included_columns, ["id"]);
    assert_eq!(shell.indexes()[row].name, "USERS_EMAIL_NAME_IDX", "included columns do not rename");

    // An existing index on a rebuild-capable dialect shows its columns as a trigger too; the primary
    // index shows plain text.
    let primary = shell.row_of("existing:users_pkey");
    assert!(!shell.has(leak(format!("index-columns-picker-{primary}"))));
}

/// Ledger (i): the picker triggers and the Drop / Remove button are the Custom cells' Tab stops (none
/// on the primary row, which draws text and a badge). ArrowDown on a trigger opens the menu on the
/// first item; the arrows move, Enter toggles and keeps the menu open, typing jumps to the next match,
/// and Escape closes it with the focus back on the trigger. Enter on the focused Remove button removes
/// the new index.
#[gpui_kit::test]
fn index_pickers_and_row_buttons_take_the_keyboard(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    shell.cx.update(|window, _| window.activate_window());
    let id = shell.add_index();
    let row = shell.row_of(&id);
    let primary = shell.row_of("existing:users_pkey");
    for col in [COL_COLUMNS, COL_INCLUDED, COL_ACTIONS] {
        assert_eq!(shell.custom_stops(row, col), 1, "new row, column {col}");
    }
    assert_eq!(shell.custom_stops(primary, COL_COLUMNS), 0, "the primary row's columns are text");
    assert_eq!(shell.custom_stops(primary, COL_ACTIONS), 0, "the primary row has a badge");

    let stops = shell.read(|editor, _| editor.index_row_focus(&id)).expect("row Tab stops");
    shell.focus(&stops.columns);
    shell.press("down");
    assert_eq!(shell.read(|editor, cx| editor.index_picker_target(cx)), Some((id.clone(), PickerField::Columns)));
    let picker = shell.read(|editor, _| editor.index_picker()).expect("picker");
    let highlighted = |shell: &mut Shell| shell.cx.update(|_, cx| picker.read(cx).highlighted());
    assert_eq!(highlighted(&mut shell), Some(0), "a keyboard open highlights the first item");
    shell.press("down");
    assert_eq!(highlighted(&mut shell), Some(1));
    shell.press("enter");
    assert_eq!(shell.indexes()[row].columns, ["email"]);
    assert!(shell.read(|editor, cx| editor.index_picker_target(cx)).is_some(), "the menu stays open");
    // Items: id, email, name. `n` jumps to name.
    shell.press("n");
    assert_eq!(highlighted(&mut shell), Some(2));
    shell.press("enter");
    assert_eq!(shell.indexes()[row].columns, ["email", "name"]);
    shell.press("escape");
    assert!(shell.read(|editor, cx| editor.index_picker_target(cx)).is_none());
    assert!(shell.focused(&stops.columns), "Escape hands the focus back to the trigger");

    // Enter on the focused trigger opens it again (a keyboard click).
    shell.press("enter");
    assert_eq!(shell.read(|editor, cx| editor.index_picker_target(cx)), Some((id.clone(), PickerField::Columns)));
    shell.press("escape");

    shell.focus(&stops.action);
    shell.press("enter");
    assert!(shell.indexes().iter().all(|index| index.id != id), "Enter on Remove removes the new index");
}

/// A drag of the Indexes grid's own scrollbar records the tab's scroll position, as a scroll event
/// does in Vue (`onStructureContentScroll`, `TSE:1354`; `FormGridEvent::Scrolled`).
#[gpui_kit::test]
fn index_scrollbar_drag_records_the_scroll(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.indexes.borrow_mut() = Ok((0..60).map(|n| index_info(&format!("idx_{n}"), &["email"], false)).collect());
    let mut shell = open_shell(cx, "postgres", fake);
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    let thumb = shell.cx.debug_bounds("form-grid-vscrollbar-thumb").expect("the rows overflow");
    let start = thumb.center();
    let end = gpui_kit::point(start.x, start.y + px(120.));
    shell.cx.simulate_mouse_down(start, gpui_kit::MouseButton::Left, Modifiers::none());
    shell.cx.run_until_parked();
    shell.cx.simulate_mouse_move(end, gpui_kit::MouseButton::Left, Modifiers::none());
    shell.cx.run_until_parked();
    shell.cx.simulate_mouse_up(end, gpui_kit::MouseButton::Left, Modifiers::none());
    shell.cx.run_until_parked();
    let recorded = shell.read(|editor, _| editor.state().scroll.get(&TableInfoTab::Indexes).copied());
    assert!(recorded.is_some_and(|viewport| viewport.scroll_top > 0.), "recorded: {recorded:?}");
}

/// The search box and its count button (`TSE:4379-4391`, `:3156-3179`): typing filters, the button
/// steps through the matches with an 1800 ms highlight, and Mod+F focuses the box.
#[gpui_kit::test]
fn index_search_box_steps_through_matches(cx: &mut TestAppContext) {
    let fake = FakeState::default();
    *fake.indexes.borrow_mut() = Ok(vec![
        index_info("users_pkey", &["id"], true),
        index_info("idx_email", &["email"], false),
        index_info("idx_email_name", &["email", "name"], false),
    ]);
    let mut shell = open_shell(cx, "postgres", fake);
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    shell.update(|editor, window, cx| {
        assert!(editor.focus_search(window, cx));
    });
    let input = shell.read(|editor, _| editor.index_search_input()).expect("search box");
    assert!(shell.cx.update(|window, cx| input.read(cx).focus_handle(cx).is_focused(window)));
    shell.type_into(input, "EMAIL");
    assert_eq!(shell.read(|editor, _| editor.state().index_search.clone()), "EMAIL");
    assert!(shell.has("structure-index-search-next"));
    shell.click("structure-index-search-next");
    assert_eq!(
        shell.read(|editor, _| editor.highlighted_index().map(str::to_string)).as_deref(),
        Some("existing:idx_email")
    );
    shell.click("structure-index-search-next");
    assert_eq!(
        shell.read(|editor, _| editor.highlighted_index().map(str::to_string)).as_deref(),
        Some("existing:idx_email_name")
    );
    shell.update(|editor, window, cx| editor.scroll_to_index_search_match(1, window, cx));
    assert_eq!(
        shell.read(|editor, _| editor.highlighted_index().map(str::to_string)).as_deref(),
        Some("existing:idx_email")
    );
    // The match flags the name cell.
    let row = shell.row_of("existing:idx_email");
    assert!(shell.cell(row, COL_NAME).search_hit);
    shell.advance(1_800);
    assert_eq!(shell.read(|editor, _| editor.highlighted_index().map(str::to_string)), None);
}

/// Add Index and Mod+N on the Indexes tab (`TSE:4392`, `:3797`): the new index is `new:` with no name
/// and the type select shows `BTREE`; nothing is added while the indexes load.
#[gpui_kit::test]
fn add_index_appends_an_empty_new_index(cx: &mut TestAppContext) {
    let mut shell = open_shell(cx, "postgres", FakeState::default());
    shell.goto(TableInfoTab::Indexes, MetadataFacet::Indexes);
    let before = shell.indexes().len();
    shell.click("structure-add-index");
    let indexes = shell.indexes();
    assert_eq!(indexes.len(), before + 1);
    let index = indexes.last().unwrap();
    assert!(index.id.starts_with("new:") && index.name.is_empty() && index.columns.is_empty());
    let cell = shell.cell(before, COL_TYPE);
    assert_eq!(cell.value, CellValue::Choice("BTREE".into()));
    assert!(!cell.disabled);

    shell.update(|editor, window, cx| assert!(editor.add_item_for_active_tab(window, cx)));
    assert_eq!(shell.indexes().len(), before + 2, "Mod+N adds on the Indexes tab");

    shell.update(|editor, _, _| editor.state_mut().secondary.indexes = true);
    shell.update(|editor, window, cx| editor.add_index(window, cx));
    assert_eq!(shell.indexes().len(), before + 2);
}
