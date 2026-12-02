//! Task 4: replays the pending-change model, coercion, placement, paste planning, save options,
//! temporal rules and toolbar rules recorded by `scripts/gpui/edit-parity.mjs`, plus the model's own
//! behaviour tests.

use std::collections::BTreeSet;
use std::sync::Arc;

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::DatabaseType;
use dbx_gpui::grid::edit::clipboard::{parse_clipboard, plan_paste, plan_paste_cells, Bounds, InternalClipboard};
use dbx_gpui::grid::edit::coercion::{
    boolean_cell_editor_value, cell_display_text, cell_editor_text, coerce_cell_value, is_boolean_cell_value,
    is_boolean_column_type, next_boolean_cell_value, normalize_boolean_cell_value, parse_boolean_cell_editor_value,
    values_equal, CoercionContext, NumberFormat, BOOLEAN_CELL_EDITOR_VALUES,
};
use dbx_gpui::grid::edit::pending::{
    can_apply_grid_selection_value, can_delete_grid_row_item, can_edit_grid_cell_detail, matches_row_status_filter,
    new_row_cell_placeholder, row_status_filter_after_adding_row, should_clear_cloned_column,
    should_show_quick_entry_draft_row, DeleteRowItem, PendingChanges, PlaceholderRow, RowRef, RowStatus,
    RowStatusFilter, DATA_GRID_MAX_BATCH_INSERT_ROWS,
};
use dbx_gpui::grid::edit::placement::{build_ordered_rows, OrderedEntry, Placement, Position};
use dbx_gpui::grid::edit::save_options::{
    build_save_options, delete_toolbar_state, preview_label_key, save_action_mode, save_toolbar_state,
};
use dbx_gpui::grid::edit::temporal::{
    format_temporal_input_value, parse_temporal_input_value, step_temporal_input_value, temporal_cell_editor_config,
    TemporalKind, TemporalPart,
};
use dbx_gpui::grid::{CellPos, CompactResult, CompactRows};
use dbx_gpui::table_data::TableMeta;
use serde_json::{json, Value};

use super::{cases, db_type, fixture};

fn filter_of(name: &str) -> RowStatusFilter {
    match name {
        "all" => RowStatusFilter::All,
        "changed" => RowStatusFilter::Changed,
        "edited" => RowStatusFilter::Edited,
        "new" => RowStatusFilter::New,
        "deleted" => RowStatusFilter::Deleted,
        other => panic!("unknown filter {other}"),
    }
}

fn status_of(name: &str) -> RowStatus {
    match name {
        "clean" => RowStatus::Clean,
        "edited" => RowStatus::Edited,
        "new" => RowStatus::New,
        "deleted" => RowStatus::Deleted,
        "draft" => RowStatus::Draft,
        other => panic!("unknown status {other}"),
    }
}

fn flag(case: &Value, key: &str) -> bool {
    case[key].as_bool().unwrap_or_else(|| panic!("{key} is a bool in {case}"))
}

fn matrix(value: &Value) -> Vec<Vec<Option<String>>> {
    value
        .as_array()
        .expect("matrix")
        .iter()
        .map(|row| row.as_array().expect("row").iter().map(|cell| cell.as_str().map(str::to_owned)).collect())
        .collect()
}

// ---------------------------------------------------------------------------------------------
// coercion
// ---------------------------------------------------------------------------------------------

#[test]
fn coercion_matches_vue() {
    let list = cases("coercion");
    assert!(list.len() >= 60, "{} coercion cases", list.len());
    for case in list {
        let name = case["name"].as_str().unwrap();
        let format = &case["numberFormat"];
        let ctx = CoercionContext {
            database_type: db_type(case),
            data_type: case["dataType"].as_str(),
            old_value: Some(&case["oldValue"]),
            number_format: NumberFormat {
                group_separator: format["groupSeparator"].as_str().map(str::to_owned),
                decimal_separator: format["decimalSeparator"].as_str().map(str::to_owned),
            },
            preserve_empty_string: flag(case, "preserveEmptyString"),
            empty_string_as_null: flag(case, "emptyStringAsNull"),
        };
        let got = coerce_cell_value(case["value"].as_str().unwrap(), &ctx).unwrap();
        let want = if flag(case, "resultIsOldValue") { &case["oldValue"] } else { &case["result"] };
        assert!(values_equal(&got, want), "{name}: got {got}, want {want}");
        // A number stays a number and text stays text (`values_equal` is strict across kinds).
        assert_eq!(got.is_string(), want.is_string(), "{name}: kind");
    }
}

#[test]
fn editor_and_display_text_match_vue() {
    for case in cases("editorText") {
        let got = cell_editor_text(Some(&case["value"]), db_type(case), case["dataType"].as_str());
        assert_eq!(Some(got.as_str()), case["text"].as_str(), "editor text of {case}");
    }
    for case in cases("displayText") {
        let got = cell_display_text(&case["value"], db_type(case), case["dataType"].as_str());
        assert_eq!(got.as_deref(), case["text"].as_str(), "display text of {case}");
    }
}

#[test]
fn boolean_values_match_vue() {
    let booleans = &fixture()["booleanValues"];
    let editor_values: Vec<&str> =
        booleans["editorValues"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(editor_values, BOOLEAN_CELL_EDITOR_VALUES);
    for case in booleans["isBooleanColumn"].as_array().unwrap() {
        let got = is_boolean_column_type(case["dataType"].as_str(), db_type(case));
        assert_eq!(got, flag(case, "boolean"), "{case}");
    }
    for case in booleans["normalize"].as_array().unwrap() {
        let value = &case["value"];
        assert_eq!(normalize_boolean_cell_value(value), case["normalized"].as_bool(), "normalize {case}");
        assert_eq!(is_boolean_cell_value(value), flag(case, "isBoolean"), "isBoolean {case}");
        assert_eq!(boolean_cell_editor_value(value), case["editorValue"].as_str().unwrap(), "editor {case}");
    }
    for case in booleans["next"].as_array().unwrap() {
        let got = next_boolean_cell_value(&case["current"], flag(case, "nullable"));
        assert_eq!(got, case["next"].as_bool(), "next {case}");
    }
    for case in booleans["parseEditor"].as_array().unwrap() {
        let got = parse_boolean_cell_editor_value(case["value"].as_str());
        match &case["parsed"] {
            Value::Bool(want) => assert_eq!(got, Some(Some(*want)), "{case}"),
            // Vue prints both "no match" and a null result as "undefined".
            _ => assert!(matches!(got, None | Some(None)), "{case}"),
        }
    }
}

#[test]
fn default_placeholder_matches_vue() {
    let list = cases("defaultPlaceholder");
    assert!(list.len() >= 45);
    for case in list {
        let state = &case["rowState"];
        let data: Vec<Value> = state["data"].as_array().cloned().unwrap_or_default();
        let row = (!state.is_null()).then(|| PlaceholderRow {
            data: &data,
            is_new: state["isNew"].as_bool().unwrap_or(false),
            is_draft: state["isDraft"].as_bool().unwrap_or(false),
        });
        let got = new_row_cell_placeholder(row, 0, case["columnDefault"].as_str(), "(draft)");
        assert_eq!(got.as_deref(), case["placeholder"].as_str(), "{case}");
    }
}

// ---------------------------------------------------------------------------------------------
// row status, placement, clipboard
// ---------------------------------------------------------------------------------------------

#[test]
fn row_status_matches_vue() {
    let status = &fixture()["rowStatus"];
    let can_delete = status["canDelete"].as_array().unwrap();
    assert_eq!(can_delete.len(), 64);
    for case in can_delete {
        let item = DeleteRowItem {
            editable: flag(case, "editable"),
            is_draft: flag(case, "isDraft"),
            is_deleted: flag(case, "isDeleted"),
            is_new: flag(case, "isNew"),
            can_edit_existing_rows: flag(case, "canEditExistingRows"),
            is_saving_new_row: flag(case, "isSavingNewRow"),
        };
        assert_eq!(can_delete_grid_row_item(item), flag(case, "canDelete"), "{case}");
    }
    for case in status["quickEntry"].as_array().unwrap() {
        let got = should_show_quick_entry_draft_row(
            flag(case, "editable"),
            flag(case, "hasInsertTarget"),
            flag(case, "quickEntryEnabled"),
            filter_of(case["rowStatusFilter"].as_str().unwrap()),
            flag(case, "hasPendingChanges"),
        );
        assert_eq!(got, flag(case, "show"), "{case}");
    }
    for case in status["cellDetail"].as_array().unwrap() {
        assert_eq!(can_edit_grid_cell_detail(flag(case, "canEditCell"), flag(case, "isDraft")), flag(case, "canEdit"));
    }
    for case in status["selectionValue"].as_array().unwrap() {
        let got = can_apply_grid_selection_value(flag(case, "isDraft"), case["allowDraft"].as_bool());
        assert_eq!(got, flag(case, "canApply"), "{case}");
    }
}

#[test]
fn status_filter_matches_vue() {
    let filters = &fixture()["statusFilter"];
    for case in filters["matches"].as_array().unwrap() {
        let got = matches_row_status_filter(
            status_of(case["status"].as_str().unwrap()),
            filter_of(case["filter"].as_str().unwrap()),
        );
        assert_eq!(got, flag(case, "matches"), "{case}");
    }
    for case in filters["afterAddingRow"].as_array().unwrap() {
        let got = row_status_filter_after_adding_row(filter_of(case["filter"].as_str().unwrap()));
        assert_eq!(got, filter_of(case["next"].as_str().unwrap()), "{case}");
    }
}

fn placement_of(value: &Value) -> Option<Placement> {
    (!value.is_null()).then(|| Placement {
        anchor_id: value["anchorId"].as_i64().unwrap(),
        position: match value["position"].as_str().unwrap() {
            "above" => Position::Above,
            "below" => Position::Below,
            other => panic!("unknown position {other}"),
        },
    })
}

#[test]
fn placement_matches_vue() {
    let list = cases("placement");
    assert!(list.len() >= 14);
    for case in list {
        let name = case["name"].as_str().unwrap();
        let sources: Vec<u32> =
            case["sourceIndices"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
        let meta: Vec<(u32, Option<Placement>)> = case["newRowMeta"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (item["token"].as_u64().unwrap() as u32, placement_of(&item["placement"])))
            .collect();
        let got = build_ordered_rows(sources, &meta, case["newRowCount"].as_u64().unwrap() as usize);
        let want: Vec<OrderedEntry> = case["order"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| match entry["kind"].as_str().unwrap() {
                "source" => OrderedEntry::Source(entry["sourceIndex"].as_u64().unwrap() as u32),
                _ => OrderedEntry::New(entry["newIndex"].as_u64().unwrap() as usize),
            })
            .collect();
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn clipboard_parse_matches_vue() {
    let parse = &fixture()["clipboardParse"];
    for case in parse["external"].as_array().unwrap() {
        assert_eq!(parse_clipboard(case["text"].as_str().unwrap(), None), matrix(&case["rows"]), "{case}");
    }
    for case in parse["internal"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let text = case["text"].as_str().unwrap();
        if case["copiedRows"].is_null() {
            // `clearDataGridClipboardCopy`: nothing remembered.
            assert_eq!(parse_clipboard(text, None), matrix(&case["rows"]), "{name}");
            continue;
        }
        let copied: Vec<Vec<Value>> =
            case["copiedRows"].as_array().unwrap().iter().map(|row| row.as_array().unwrap().clone()).collect();
        let header = case["header"].as_array();
        let memory = InternalClipboard::new(text, &copied, header.map(Vec::as_slice));
        assert_eq!(parse_clipboard(text, Some(&memory)), matrix(&case["rows"]), "{name}");
        // Different text is parsed as plain TSV, whatever was remembered.
        let other = format!("{text}!");
        assert_eq!(parse_clipboard(&other, Some(&memory)), matrix(&case["otherText"]), "{name}: other text");
    }
}

#[test]
fn paste_plan_matches_vue() {
    let list = cases("pastePlan");
    assert!(list.len() >= 36);
    for case in list {
        let rows = matrix(&case["rows"]);
        let got = plan_paste_cells(
            &rows,
            case["maxRows"].as_i64().unwrap() as isize,
            case["maxColumns"].as_i64().unwrap() as isize,
        );
        let want = case["cells"].as_array().unwrap();
        assert_eq!(got.len(), want.len(), "{case}");
        for (cell, want) in got.iter().zip(want) {
            assert_eq!(cell.row_offset as u64, want["rowOffset"].as_u64().unwrap(), "{case}");
            assert_eq!(cell.column_offset as u64, want["columnOffset"].as_u64().unwrap(), "{case}");
            assert_eq!(cell.value.as_deref(), want["value"].as_str(), "{case}");
        }
    }
}

#[test]
fn plan_paste_anchors_clips_and_filters_editable_cells() {
    let rows = matrix(&json!([["a", "b", "c"], ["d", null, "f"]]));
    let planned = plan_paste(&rows, CellPos::new(2, 1), Bounds { rows: 3, cols: 3 }, &|pos| pos.col != 2);
    let got: Vec<(usize, usize, Option<&str>)> =
        planned.iter().map(|(pos, value)| (pos.row, pos.col, value.as_deref())).collect();
    assert_eq!(got, vec![(2, 1, Some("a"))]);
}

// ---------------------------------------------------------------------------------------------
// clone, scenarios and save options
// ---------------------------------------------------------------------------------------------

fn column_infos(value: &Value) -> Vec<ColumnInfo> {
    serde_json::from_value(value.clone()).expect("column infos")
}

/// `clonedColumnClearPredicate` for one result column.
fn cleared_for(
    db: Option<DatabaseType>,
    table_columns: &[ColumnInfo],
    result_columns: &[String],
    source_columns: Option<&[Option<String>]>,
    index: usize,
) -> bool {
    let name = source_columns.and_then(|sources| sources[index].as_ref()).unwrap_or(&result_columns[index]);
    let info = table_columns.iter().find(|column| column.name.to_lowercase() == name.to_lowercase());
    should_clear_cloned_column(
        db,
        name,
        info.and_then(|c| c.extra.as_deref()),
        info.and_then(|c| c.column_default.as_deref()),
    )
}

#[test]
fn clone_clears_match_vue() {
    let list = cases("cloneClears");
    assert!(list.len() >= 12);
    for case in list {
        let name = case["name"].as_str().unwrap();
        let db = db_type(case);
        let table_columns = column_infos(&case["tableColumns"]);
        let result_columns: Vec<String> =
            case["resultColumns"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect();
        let sources: Option<Vec<Option<String>>> =
            case["sourceColumns"].as_array().map(|items| items.iter().map(|v| v.as_str().map(str::to_owned)).collect());
        let cleared: Vec<bool> = (0..result_columns.len())
            .map(|index| cleared_for(db, &table_columns, &result_columns, sources.as_deref(), index))
            .collect();
        let want: Vec<bool> = case["cleared"].as_array().unwrap().iter().map(|v| v.as_bool().unwrap()).collect();
        assert_eq!(cleared, want, "{name}");

        // The cloned row's meta: the source row was ["v0", "v1", ...].
        let source_row: Vec<Value> = (0..result_columns.len()).map(|i| json!(format!("v{i}"))).collect();
        let mut pending = PendingChanges::new();
        let first = pending
            .clone_rows(&[RowRef::Source(0)], &|_| source_row.clone(), &cleared, &|_, col| source_row[col].clone())
            .unwrap();
        let RowRef::New(token) = first else { panic!("clone yields a new row") };
        let row = pending.new_row(token).unwrap();
        let meta = &case["meta"];
        assert_eq!(u64::from(row.token), meta["token"].as_u64().unwrap(), "{name}: token");
        assert_eq!(row.source.map(u64::from), meta["sourceIndex"].as_u64(), "{name}: sourceIndex");
        assert_eq!(row.placement, placement_of(&meta["placement"]), "{name}: placement");
        let edited: BTreeSet<u64> = row.edited.iter().map(|col| u64::from(*col)).collect();
        let want_edited: BTreeSet<u64> = meta["editedColumns"]
            .as_array()
            .map(|cols| cols.iter().map(|c| c.as_u64().unwrap()).collect())
            .unwrap_or_default();
        assert_eq!(edited, want_edited, "{name}: editedColumns");
    }
}

/// The scenario table `T` of the generator: `useDataGridEditor` over three rows.
struct Sim {
    pending: PendingChanges,
    names: Vec<String>,
    table_columns: Vec<ColumnInfo>,
    rows: Vec<Vec<Value>>,
    readonly: Vec<usize>,
    source_columns: Option<Vec<Option<String>>>,
    filter: RowStatusFilter,
}

impl Sim {
    fn can_edit_column(&self, col: usize) -> bool {
        self.source_columns.as_ref().is_none_or(|sources| sources[col].is_some()) && !self.readonly.contains(&col)
    }

    /// Row ids: `>= 0` a source row, `< 0` the `-id - 1`th pending row.
    fn row_ref(&self, id: i64) -> RowRef {
        if id >= 0 {
            RowRef::Source(id as u32)
        } else {
            self.pending.new_row_ref((-id - 1) as usize).expect("pending row")
        }
    }

    fn original(&self, row: RowRef, col: usize) -> Value {
        match row {
            RowRef::Source(index) => self.rows[index as usize][col].clone(),
            RowRef::New(_) => {
                self.pending.clone_source(row).map_or(Value::Null, |source| self.rows[source as usize][col].clone())
            }
        }
    }

    fn column_info(&self, col: usize) -> Option<&ColumnInfo> {
        let name = self.source_columns.as_ref().and_then(|sources| sources[col].as_ref()).unwrap_or(&self.names[col]);
        self.table_columns.iter().find(|column| column.name.to_lowercase() == name.to_lowercase())
    }

    fn displayed(&self, row: RowRef) -> Vec<Value> {
        match row {
            RowRef::Source(index) => (0..self.names.len())
                .map(|col| {
                    self.pending.value(row, col).cloned().unwrap_or_else(|| self.rows[index as usize][col].clone())
                })
                .collect(),
            RowRef::New(token) => self.pending.new_row(token).unwrap().values.clone(),
        }
    }

    fn apply(&mut self, id: i64, col: usize, text: Option<&str>) {
        if !self.can_edit_column(col) {
            return;
        }
        let row = self.row_ref(id);
        if matches!(row, RowRef::Source(index) if self.pending.is_deleted(index)) {
            return;
        }
        let original = self.original(row, col);
        let old = match row {
            RowRef::Source(_) => original.clone(),
            RowRef::New(_) => self.pending.value(row, col).cloned().unwrap_or(Value::Null),
        };
        let value = match text {
            None => Value::Null,
            Some(text) => {
                let ctx = CoercionContext {
                    database_type: Some(DatabaseType::Postgres),
                    data_type: self.column_info(col).map(|column| column.data_type.as_str()),
                    old_value: Some(&old),
                    ..Default::default()
                };
                coerce_cell_value(text, &ctx).unwrap()
            }
        };
        self.pending.set_cell(row, col, value, &original);
    }

    fn add_rows(&mut self, count: usize, placement: Option<Placement>) {
        self.filter = row_status_filter_after_adding_row(self.filter);
        self.pending.add_rows(count, placement, self.names.len());
    }

    fn clone_rows(&mut self, ids: &[i64]) {
        let refs: Vec<RowRef> = ids.iter().map(|id| self.row_ref(*id)).collect();
        self.filter = row_status_filter_after_adding_row(self.filter);
        let cleared: Vec<bool> = (0..self.names.len())
            .map(|col| {
                let info = self.column_info(col);
                let name = self.source_columns.as_ref().and_then(|s| s[col].as_ref()).unwrap_or(&self.names[col]);
                should_clear_cloned_column(
                    Some(DatabaseType::Postgres),
                    name,
                    info.and_then(|c| c.extra.as_deref()),
                    info.and_then(|c| c.column_default.as_deref()),
                )
            })
            .collect();
        let displayed: Vec<(RowRef, Vec<Value>)> = refs.iter().map(|row| (*row, self.displayed(*row))).collect();
        let rows = self.rows.clone();
        self.pending.clone_rows(
            &refs,
            &|row| displayed.iter().find(|(candidate, _)| *candidate == row).unwrap().1.clone(),
            &cleared,
            &|source, col| rows[source as usize][col].clone(),
        );
    }

    fn run(&mut self, op: &str, args: &[Value]) {
        let ids =
            |value: &Value| -> Vec<i64> { value.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect() };
        match op {
            "apply" => self.apply(args[0].as_i64().unwrap(), args[1].as_u64().unwrap() as usize, args[2].as_str()),
            "restoreCell" => {
                let (id, col) = (args[0].as_i64().unwrap(), args[1].as_u64().unwrap() as usize);
                if !self.can_edit_column(col) {
                    return;
                }
                let row = self.row_ref(id);
                if matches!(row, RowRef::Source(index) if self.pending.is_deleted(index)) {
                    return;
                }
                let original = self.original(row, col);
                self.pending.restore_cell(row, col, &original);
            }
            "addRow" => self.add_rows(1, None),
            "addRows" => self.add_rows(args[0].as_u64().unwrap() as usize, placement_of(&args[1])),
            "delete" => {
                let refs: Vec<RowRef> = ids(&args[0]).iter().map(|id| self.row_ref(*id)).collect();
                self.pending.delete_rows(&refs);
            }
            "restoreRow" => {
                let row = self.row_ref(args[0].as_i64().unwrap());
                self.pending.restore_rows(&[row]);
            }
            "clone" => self.clone_rows(&[args[0].as_i64().unwrap()]),
            "cloneRows" => self.clone_rows(&ids(&args[0])),
            "undo" => {
                self.pending.undo();
            }
            "redo" => {
                self.pending.redo();
            }
            "discard" => self.pending.discard(),
            other => panic!("unknown op {other}"),
        }
    }
}

fn scenario_sim(options: &Value) -> Sim {
    let save = &fixture()["saveOptions"];
    let table_columns = column_infos(&save["columns"]);
    Sim {
        pending: PendingChanges::new(),
        names: table_columns.iter().map(|column| column.name.clone()).collect(),
        table_columns,
        rows: serde_json::from_value(save["rows"].clone()).unwrap(),
        readonly: options["readonlyColumnIndexes"]
            .as_array()
            .map(|items| items.iter().map(|v| v.as_u64().unwrap() as usize).collect())
            .unwrap_or_default(),
        source_columns: options["sourceColumns"]
            .as_array()
            .map(|items| items.iter().map(|v| v.as_str().map(str::to_owned)).collect()),
        filter: filter_of(options["rowStatusFilter"].as_str().unwrap()),
    }
}

/// `[[row, [[col, value]...]]...]`, sorted (Vue lists the rows in Map insertion order).
fn sorted_dirty(value: &Value) -> Vec<(u64, Vec<(u64, Value)>)> {
    let mut rows: Vec<(u64, Vec<(u64, Value)>)> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let mut cells: Vec<(u64, Value)> =
                row[1].as_array().unwrap().iter().map(|cell| (cell[0].as_u64().unwrap(), cell[1].clone())).collect();
            cells.sort_by_key(|(col, _)| *col);
            (row[0].as_u64().unwrap(), cells)
        })
        .collect();
    rows.sort_by_key(|(row, _)| *row);
    rows
}

fn assert_values_eq(got: &[Value], want: &[Value], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: length");
    for (got, want) in got.iter().zip(want) {
        assert!(values_equal(got, want), "{what}: got {got}, want {want}");
    }
}

fn pending_dirty(pending: &PendingChanges) -> Vec<(u64, Vec<(u64, Value)>)> {
    pending
        .dirty_rows()
        .map(|(index, changes)| {
            (u64::from(index), changes.iter().map(|(col, value)| (u64::from(*col), value.clone())).collect())
        })
        .collect()
}

fn assert_dirty_eq(got: &[(u64, Vec<(u64, Value)>)], want: &[(u64, Vec<(u64, Value)>)], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: dirty rows");
    for ((got_row, got_cells), (want_row, want_cells)) in got.iter().zip(want) {
        assert_eq!(got_row, want_row, "{what}: dirty row");
        let (got_values, want_values): (Vec<Value>, Vec<Value>) =
            (got_cells.iter().map(|c| c.1.clone()).collect(), want_cells.iter().map(|c| c.1.clone()).collect());
        assert_eq!(
            got_cells.iter().map(|c| c.0).collect::<Vec<_>>(),
            want_cells.iter().map(|c| c.0).collect::<Vec<_>>(),
            "{what}: columns"
        );
        assert_values_eq(&got_values, &want_values, what);
    }
}

#[test]
fn save_options_match_vue() {
    let save = &fixture()["saveOptions"];
    let scenarios = save["scenarios"].as_array().unwrap();
    assert!(scenarios.len() >= 27);
    assert_eq!(save["maxBatchInsertRows"].as_u64().unwrap() as usize, DATA_GRID_MAX_BATCH_INSERT_ROWS);
    for scenario in scenarios {
        let name = scenario["name"].as_str().unwrap();
        let mut sim = scenario_sim(&scenario["options"]);
        for op in scenario["ops"].as_array().unwrap() {
            sim.run(op["op"].as_str().unwrap(), op["args"].as_array().unwrap());
        }
        let state = &scenario["state"];
        let pending = &sim.pending;

        assert_dirty_eq(&pending_dirty(pending), &sorted_dirty(&state["dirtyRows"]), name);
        let deleted: Vec<u64> = pending.deleted().iter().map(|&i| u64::from(i)).collect();
        let want_deleted: Vec<u64> =
            state["deletedRows"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
        assert_eq!(deleted, want_deleted, "{name}: deleted rows");
        let new_count = state["newRowCount"].as_u64().unwrap() as usize;
        assert_eq!(pending.new_rows().len(), new_count, "{name}: new row count");
        // The fixture keeps the first three of more than twenty new rows.
        let shown = new_count.min(if new_count > 20 { 3 } else { new_count });
        for (index, (row, want)) in
            pending.new_rows().iter().zip(state["newRows"].as_array().unwrap()).take(shown).enumerate()
        {
            assert_values_eq(&row.values, want.as_array().unwrap(), &format!("{name}: new row {index}"));
        }
        for (index, (row, want)) in
            pending.new_rows().iter().zip(state["newRowMeta"].as_array().unwrap()).take(shown).enumerate()
        {
            let what = format!("{name}: new row meta {index}");
            assert_eq!(u64::from(row.token), want["token"].as_u64().unwrap(), "{what}: token");
            assert_eq!(row.placement, placement_of(&want["placement"]), "{what}: placement");
            assert_eq!(row.source.map(u64::from), want["sourceIndex"].as_u64(), "{what}: sourceIndex");
            let edited: Vec<u64> = row.edited.iter().map(|c| u64::from(*c)).collect();
            let want_edited: Vec<u64> = want["editedColumns"]
                .as_array()
                .map(|cols| cols.iter().map(|c| c.as_u64().unwrap()).collect())
                .unwrap_or_default();
            assert_eq!(edited, want_edited, "{what}: editedColumns");
        }
        assert_eq!(pending.count() as u64, state["pendingChangeCount"].as_u64().unwrap(), "{name}: pendingChangeCount");
        assert_eq!(!pending.is_empty(), flag(state, "hasPendingChanges"), "{name}: hasPendingChanges");
        assert_eq!(pending.can_undo(), flag(state, "canUndo"), "{name}: canUndo");
        assert_eq!(pending.can_redo(), flag(state, "canRedo"), "{name}: canRedo");
        assert_eq!(sim.filter, filter_of(state["rowStatusFilter"].as_str().unwrap()), "{name}: row status filter");

        // The options sent to `prepareDataGridSave`. The fixture records none only when nothing is
        // pending; a scenario that edits back to the original still records the (empty) options.
        let want_save = &scenario["saveOptions"];
        if want_save.is_null() {
            assert!(pending.is_empty(), "{name}: no save options means nothing pending");
            continue;
        }
        let meta = TableMeta {
            catalog: None,
            database: String::new(),
            schema: want_save["tableMeta"]["schema"].as_str().map(str::to_owned),
            table_name: want_save["tableMeta"]["tableName"].as_str().unwrap().to_owned(),
            table_type: String::new(),
            columns: sim.table_columns.clone(),
            indexes: Vec::new(),
            primary_keys: save["primaryKeys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect(),
        };
        let result = CompactResult {
            columns: sim.names.clone(),
            column_types: Vec::new(),
            column_sortables: Vec::new(),
            spatial_columns: Vec::new(),
            spatial_values: Vec::new(),
            rows: CompactRows::from_values(sim.rows.clone()),
            affected_rows: 0,
            execution_time_ms: 0,
            truncated: false,
            session_id: None,
            has_more: false,
            elasticsearch_raw_body: None,
            messages: Vec::new(),
        };
        let options = build_save_options(
            &meta,
            Some(DatabaseType::Postgres),
            None,
            &result,
            sim.source_columns.as_deref(),
            pending,
        );
        assert_eq!(options.database_type, Some(DatabaseType::Postgres), "{name}");
        assert_eq!(options.identifier_quote, None, "{name}");
        assert_eq!(options.columns, sim.names, "{name}: columns");
        let want_sources: Option<Vec<Option<String>>> = want_save["sourceColumns"]
            .as_array()
            .map(|items| items.iter().map(|v| v.as_str().map(str::to_owned)).collect());
        assert_eq!(options.source_columns, want_sources, "{name}: sourceColumns");
        assert_eq!(options.table_meta.table_name, want_save["tableMeta"]["tableName"].as_str().unwrap(), "{name}");
        assert_eq!(options.table_meta.schema.as_deref(), want_save["tableMeta"]["schema"].as_str(), "{name}");
        assert_eq!(options.table_meta.primary_keys, meta.primary_keys, "{name}");
        let got_dirty: Vec<(u64, Vec<(u64, Value)>)> = options
            .dirty_rows
            .iter()
            .map(|(row, cells)| (*row as u64, cells.iter().map(|(col, value)| (*col as u64, value.clone())).collect()))
            .collect();
        assert_dirty_eq(&got_dirty, &sorted_dirty(&want_save["dirtyRows"]), &format!("{name}: save"));
        let mut deleted = options.deleted_rows.clone();
        deleted.sort_unstable();
        let mut want_deleted: Vec<usize> =
            want_save["deletedRows"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
        want_deleted.sort_unstable();
        assert_eq!(deleted, want_deleted, "{name}: save deleted rows");
        assert_eq!(
            options.new_rows.len(),
            want_save["newRowCount"].as_u64().unwrap() as usize,
            "{name}: save new rows"
        );
        for (got, want) in options.new_rows.iter().zip(want_save["newRows"].as_array().unwrap()) {
            assert_values_eq(got, want.as_array().unwrap(), &format!("{name}: save new row"));
        }
        // `rows` keeps the result's row indexes; the dirty and deleted rows are complete.
        let want_rows = want_save["rows"].as_array().unwrap();
        for index in got_dirty.iter().map(|(row, _)| *row as usize).chain(options.deleted_rows.iter().copied()) {
            assert_values_eq(
                &options.rows[index],
                want_rows[index].as_array().unwrap(),
                &format!("{name}: rows[{index}]"),
            );
        }
    }
}

#[test]
fn save_options_rows_hold_only_what_core_reads() {
    let mut sim =
        scenario_sim(&json!({"readonlyColumnIndexes": null, "sourceColumns": null, "rowStatusFilter": "all"}));
    let rows: Vec<Vec<Value>> =
        (0..50).map(|i| vec![json!(i), json!(format!("n{i}")), json!(i * 10), json!(0)]).collect();
    sim.rows = rows.clone();
    let result = CompactResult {
        columns: sim.names.clone(),
        column_types: Vec::new(),
        column_sortables: Vec::new(),
        spatial_columns: Vec::new(),
        spatial_values: Vec::new(),
        rows: CompactRows::from_values(rows.clone()),
        affected_rows: 0,
        execution_time_ms: 0,
        truncated: false,
        session_id: None,
        has_more: false,
        elasticsearch_raw_body: None,
        messages: Vec::new(),
    };
    let meta = TableMeta {
        catalog: None,
        database: String::new(),
        schema: None,
        table_name: "t".into(),
        table_type: String::new(),
        columns: sim.table_columns.clone(),
        indexes: Vec::new(),
        primary_keys: vec!["id".into()],
    };
    sim.apply(3, 1, Some("edited"));
    sim.run("delete", &[json!([7])]);
    let options = build_save_options(&meta, Some(DatabaseType::Postgres), None, &result, None, &sim.pending);
    // Only the rows up to the last referenced index exist, and only those two carry values.
    assert_eq!(options.rows.len(), 8);
    assert_eq!(options.rows.iter().filter(|row| !row.is_empty()).count(), 2);
    assert_values_eq(&options.rows[3], &rows[3], "dirty row");
    assert_values_eq(&options.rows[7], &rows[7], "deleted row");

    // A new row with a primary key triggers core's duplicate check against every row's key: the other
    // rows then carry their key cells (and nothing else).
    sim.add_rows(1, None);
    let row = sim.pending.new_row_ref(0).unwrap();
    sim.pending.set_cell(row, 0, json!(3), &Value::Null);
    let options = build_save_options(&meta, Some(DatabaseType::Postgres), None, &result, None, &sim.pending);
    assert_eq!(options.rows.len(), 50);
    assert_eq!(options.rows[10], vec![json!(10)]);
    assert_values_eq(&options.rows[3], &rows[3], "dirty row stays whole");
}

// ---------------------------------------------------------------------------------------------
// the model's own behaviour
// ---------------------------------------------------------------------------------------------

#[test]
fn edit_back_to_original_clears_dirty() {
    let mut sim =
        scenario_sim(&json!({"readonlyColumnIndexes": null, "sourceColumns": null, "rowStatusFilter": "all"}));
    sim.apply(0, 1, Some("z"));
    assert_eq!(sim.pending.count(), 1);
    sim.apply(0, 1, Some("a"));
    assert!(sim.pending.is_empty());
    assert_eq!(sim.pending.status(RowRef::Source(0)), RowStatus::Clean);
}

#[test]
fn undo_redo_round_trip() {
    let mut sim =
        scenario_sim(&json!({"readonlyColumnIndexes": null, "sourceColumns": null, "rowStatusFilter": "all"}));
    sim.apply(0, 1, Some("z"));
    sim.run("addRow", &[]);
    sim.run("delete", &[json!([2])]);
    sim.run("clone", &[json!(1)]);
    sim.apply(1, 2, None);
    let snapshot = (pending_dirty(&sim.pending), sim.pending.new_rows().to_vec(), sim.pending.deleted().clone());
    assert_eq!(sim.pending.count(), 2 + 2 + 1);
    let mut steps = 0;
    while sim.pending.undo() {
        steps += 1;
    }
    assert_eq!(steps, 5);
    assert!(sim.pending.is_empty());
    while sim.pending.redo() {}
    assert_eq!(pending_dirty(&sim.pending), snapshot.0);
    assert_eq!(sim.pending.new_rows(), snapshot.1.as_slice());
    assert_eq!(sim.pending.deleted(), &snapshot.2);
}

#[test]
fn delete_new_row_removes_it() {
    let mut sim =
        scenario_sim(&json!({"readonlyColumnIndexes": null, "sourceColumns": null, "rowStatusFilter": "all"}));
    sim.run("addRow", &[]);
    sim.run("addRow", &[]);
    sim.run("delete", &[json!([-1])]);
    assert_eq!(sim.pending.new_rows().len(), 1);
    assert!(sim.pending.deleted().is_empty());
}

#[test]
fn delete_existing_row_stages_it() {
    let mut sim =
        scenario_sim(&json!({"readonlyColumnIndexes": null, "sourceColumns": null, "rowStatusFilter": "all"}));
    sim.run("delete", &[json!([1])]);
    assert_eq!(sim.pending.status(RowRef::Source(1)), RowStatus::Deleted);
    assert!(sim.pending.new_rows().is_empty());
}

#[test]
fn pending_discarded_when_rows_identity_changes() {
    let result = |rows: usize| {
        Arc::new(CompactResult {
            columns: vec!["a".into()],
            column_types: Vec::new(),
            column_sortables: Vec::new(),
            spatial_columns: Vec::new(),
            spatial_values: Vec::new(),
            rows: CompactRows::from_values((0..rows).map(|i| vec![json!(i)]).collect()),
            affected_rows: 0,
            execution_time_ms: 0,
            truncated: false,
            session_id: None,
            has_more: false,
            elasticsearch_raw_body: None,
            messages: Vec::new(),
        })
    };
    let first = result(3);
    let mut pending = PendingChanges::new();
    pending.set_cell(RowRef::Source(0), 0, json!(9), &json!(0));
    // The same result: kept.
    assert!(!pending.discard_if_rows_changed(Some(&first), &first, None));
    assert_eq!(pending.count(), 1);
    // Rows appended after the loaded ones: kept.
    assert!(!pending.discard_if_rows_changed(Some(&first), &result(5), Some(3)));
    assert_eq!(pending.count(), 1);
    // A replacement result (sort, filter, page, refresh), even of the same size: discarded with the history.
    assert!(pending.discard_if_rows_changed(Some(&first), &result(3), None));
    assert!(pending.is_empty() && !pending.can_undo());
}

#[test]
fn insert_multiple_caps_at_1000() {
    let mut pending = PendingChanges::new();
    assert_eq!(pending.add_rows(1500, None, 4), Some(RowRef::New(1)));
    assert_eq!(pending.new_rows().len(), 1000);
}

#[test]
fn pending_overlay_never_clones_rows() {
    let rows: Vec<Vec<Value>> = (0..10_000).map(|r| (0..20).map(|c| json!(r * 100 + c)).collect()).collect();
    let result = Arc::new(CompactResult {
        columns: (0..20).map(|c| format!("c{c}")).collect(),
        column_types: Vec::new(),
        column_sortables: Vec::new(),
        spatial_columns: Vec::new(),
        spatial_values: Vec::new(),
        rows: CompactRows::from_values(rows),
        affected_rows: 0,
        execution_time_ms: 0,
        truncated: false,
        session_id: None,
        has_more: false,
        elasticsearch_raw_body: None,
        messages: Vec::new(),
    });
    let before = Arc::strong_count(&result);
    let mut pending = PendingChanges::new();
    for edit in 0..1_000usize {
        let (row, col) = (edit * 7 % 10_000, edit % 20);
        let original = result.rows.value(row, col).unwrap();
        pending.set_cell(RowRef::Source(row as u32), col, json!(-1), &original);
    }
    // Edits only read single cells: the Arc was never cloned.
    assert_eq!(Arc::strong_count(&result), before);
    // The overlay holds the 1,000 changed cells and nothing else.
    let stored: usize = pending.dirty_rows().map(|(_, changes)| changes.len()).sum();
    assert_eq!(stored, 1_000);
    assert_eq!(pending.count(), 1_000);
    assert!(pending.new_rows().is_empty() && pending.deleted().is_empty());
}

#[test]
fn display_rows_identity_when_clean() {
    let pending = PendingChanges::new();
    assert!(pending.display_rows(&|| Box::new(0..5u32), RowStatusFilter::All).is_none());
}

// ---------------------------------------------------------------------------------------------
// temporal and toolbar rules
// ---------------------------------------------------------------------------------------------

fn kind_of(name: &str) -> TemporalKind {
    match name {
        "date" => TemporalKind::Date,
        "time" => TemporalKind::Time,
        "datetime" => TemporalKind::Datetime,
        other => panic!("unknown temporal kind {other}"),
    }
}

fn part_of(name: &str) -> TemporalPart {
    match name {
        "year" => TemporalPart::Year,
        "month" => TemporalPart::Month,
        "day" => TemporalPart::Day,
        "hour" => TemporalPart::Hour,
        "minute" => TemporalPart::Minute,
        "second" => TemporalPart::Second,
        other => panic!("unknown temporal part {other}"),
    }
}

#[test]
fn temporal_matches_vue() {
    let temporal = &fixture()["temporal"];
    let config = temporal["config"].as_array().unwrap();
    assert!(config.len() >= 100);
    for case in config {
        let scale = if flag(case, "scaleGiven") { case["numericScale"].as_i64() } else { None };
        let got = temporal_cell_editor_config(case["dataType"].as_str(), scale);
        match case["config"].as_object() {
            None => assert!(got.is_none(), "{case}"),
            Some(want) => {
                let got = got.unwrap_or_else(|| panic!("no config for {case}"));
                assert_eq!(got.kind, kind_of(want["kind"].as_str().unwrap()), "{case}");
                assert_eq!(u64::from(got.fraction_precision), want["fractionPrecision"].as_u64().unwrap(), "{case}");
            }
        }
    }
    for case in temporal["format"].as_array().unwrap() {
        let got = format_temporal_input_value(&case["value"], kind_of(case["kind"].as_str().unwrap()));
        assert_eq!(got, case["text"].as_str().unwrap(), "format {case}");
    }
    for case in temporal["parse"].as_array().unwrap() {
        let got = parse_temporal_input_value(case["value"].as_str().unwrap(), kind_of(case["kind"].as_str().unwrap()));
        assert_eq!(got.as_deref(), case["parsed"].as_str(), "parse {case}");
    }
    for case in temporal["step"].as_array().unwrap() {
        let got = step_temporal_input_value(
            case["value"].as_str().unwrap(),
            kind_of(case["kind"].as_str().unwrap()),
            part_of(case["part"].as_str().unwrap()),
            case["delta"].as_i64().unwrap(),
        );
        assert_eq!(got, case["result"].as_str().unwrap(), "step {case}");
    }
}

#[test]
fn save_ui_rules_match_vue() {
    let mode = &fixture()["saveActionMode"];
    for case in mode["modes"].as_array().unwrap() {
        let got = save_action_mode(flag(case, "useTransaction"));
        assert_eq!(got.label_key(), case["labelKey"].as_str().unwrap(), "{case}");
        assert_eq!(got.tooltip_key(), case["tooltipKey"].as_str().unwrap(), "{case}");
        assert_eq!(got.secondary_action_key(), case["secondaryActionKey"].as_str().unwrap(), "{case}");
    }
    for case in mode["previewLabel"].as_array().unwrap() {
        assert_eq!(preview_label_key(db_type(case)), case["labelKey"].as_str().unwrap(), "{case}");
    }
    for case in fixture()["saveToolbarState"].as_array().unwrap() {
        let got = save_toolbar_state(
            flag(case, "editable"),
            flag(case, "hasSaveTarget"),
            flag(case, "hasPendingChanges"),
            flag(case, "isSaving"),
        );
        assert_eq!(got, (flag(case, "showActions"), flag(case, "actionsDisabled")), "{case}");
    }
    for case in fixture()["deleteToolbarState"].as_array().unwrap() {
        let got = delete_toolbar_state(
            flag(case, "editable"),
            flag(case, "canDeleteRows"),
            flag(case, "canDeleteExistingRows"),
            case["deletableTargetCount"].as_u64().unwrap() as usize,
            flag(case, "isSaving"),
        );
        assert_eq!(got, (flag(case, "visible"), flag(case, "disabled")), "{case}");
    }
}
