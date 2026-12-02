//! The editing state the `DataGrid` owns (P2.6 Task 5): the pending overlay, the cell being
//! edited, and the editability of the grid, its rows and its columns.
//!
//! Mirrors the editability computeds of `DataGrid.vue` ("DG"): `canEditRowItem` /
//! `canEditCellItem` (`DG:3803-3818`), `canEditExistingRows` / `canInsertRows` / `canDeleteRows` /
//! `canDeleteExistingRows` (`DG:3117-3131`), the badges (`DG:3114-3116`), and the editor choice of
//! the cell overlay (`DG:12641-12700`): temporal (R6), boolean, enum, expanded textarea, input.
//!
//! The pending overlay is shared with the paint (`Rc<RefCell<..>>`, like the selection); it is
//! mutated only by the grid, never while the paint borrows it.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::DatabaseType;
use dbx_core::sql_editability::QueryEditabilityReason;
use serde_json::Value;

use super::coercion::{
    cell_editor_text, coerce_cell_value, is_boolean_cell_value, is_boolean_column_type, CoercionContext, NumberFormat,
};
use super::custom_save::{CustomSaveHandler, CustomSaveTarget};
use super::editors::CellEditor;
use super::pending::{new_row_cell_placeholder, PendingChanges, PlaceholderRow, RowRef, RowStatus};
use super::temporal::{temporal_cell_editor_config, TemporalConfig};
use crate::grid::CompactResult;
use crate::table_data::capabilities::{
    can_delete_existing_tdengine_rows, can_edit_existing_rows, can_insert_rows, can_use_keyless_row_predicate,
    has_complete_tdengine_row_identity, is_clickhouse_existing_row_readonly_column, is_hidden_grid_column,
    is_tdengine_existing_row_readonly_column, supports_grid_transaction,
};
use crate::table_data::TableMeta;

/// What an editable grid saves to: the table, its row identity and the per-operation gates.
/// `GridSource::edit` is `Some` exactly when Vue's `editable` prop is true (`CA:1900`, `CA:2341`).
#[derive(Clone)]
pub struct EditTarget {
    pub table_meta: Arc<TableMeta>,
    /// `querySourceColumns`: the source column per result column (`None` = the result names).
    pub source_columns: Option<Vec<Option<String>>>,
    pub db_type: Option<DatabaseType>,
    pub driver_profile: Option<String>,
    pub identifier_quote: Option<String>,
    /// `supportsGridTransaction`: Commit / Rollback instead of Save / Discard (Task 6).
    pub use_transaction: bool,
    /// `showKeylessEditWarning` (`DG:3116`): keyless rows are matched by all their values.
    pub keyless: bool,
    /// `canInsertRows` (`DG:3127`): `allowInsertRows !== false && canInsertTableRows`.
    pub can_insert: bool,
    /// `canEditExistingRows` (`DG:3119-3121`).
    pub can_edit_existing: bool,
    /// `canDeleteExistingRows` (`DG:3130`).
    pub can_delete_existing: bool,
    /// `canDeleteRows` (`DG:3128`): `allowDeleteRows !== false`.
    pub can_delete: bool,
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    /// A custom (non-SQL) save handler, `CustomSaveHandler` (`UE:79`): `None` for every SQL target.
    pub custom: Option<super::custom_save::CustomSaveTarget>,
}

/// Flags and counts only: the table meta and the ids name the database, the schema and the collection (or table), and no
/// log or `Debug` output may carry those.
impl std::fmt::Debug for EditTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditTarget")
            .field("db_type", &self.db_type)
            .field("columns", &self.table_meta.columns.len())
            .field("primary_keys", &self.table_meta.primary_keys.len())
            .field("source_columns", &self.source_columns.as_ref().map(Vec::len))
            .field("use_transaction", &self.use_transaction)
            .field("keyless", &self.keyless)
            .field("can_insert", &self.can_insert)
            .field("can_edit_existing", &self.can_edit_existing)
            .field("can_delete_existing", &self.can_delete_existing)
            .field("can_delete", &self.can_delete)
            .field("custom", &self.custom.is_some())
            .finish_non_exhaustive()
    }
}

impl EditTarget {
    /// The target of `table_meta` for a result with `result_columns`. `allow_insert` /
    /// `allow_delete` are Vue's `allowInsertRows` / `allowDeleteRows` props (always true for table
    /// data; `queryAnalysis.allowInsert ?? allowInsertDelete !== false` for query results).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        table_meta: Arc<TableMeta>,
        db_type: Option<DatabaseType>,
        driver_profile: Option<String>,
        identifier_quote: Option<String>,
        connection_id: String,
        result_columns: &[String],
        source_columns: Option<Vec<Option<String>>>,
        allow_insert: bool,
        allow_delete: bool,
    ) -> Self {
        let keys = table_meta.primary_keys.clone();
        // `resultSourceColumns` (`DG:3118`): `sourceColumns?.[index] ?? column`.
        let result_sources: Vec<Option<String>> = result_columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                source_columns
                    .as_ref()
                    .and_then(|sources| sources.get(index).cloned().flatten())
                    .or(Some(column.clone()))
            })
            .collect();
        Self {
            use_transaction: supports_grid_transaction(db_type),
            keyless: can_use_keyless_row_predicate(db_type, &keys),
            can_insert: allow_insert && can_insert_rows(db_type),
            can_edit_existing: can_edit_existing_rows(db_type, None, Some(&keys))
                && has_complete_tdengine_row_identity(db_type, &keys, &result_sources),
            can_delete_existing: can_delete_existing_tdengine_rows(db_type, &keys),
            can_delete: allow_delete,
            database: table_meta.database.clone(),
            schema: table_meta.schema.clone(),
            catalog: table_meta.catalog.clone(),
            table_meta,
            source_columns,
            db_type,
            driver_profile,
            identifier_quote,
            connection_id,
            custom: None,
        }
    }

    /// The target of a grid saved by a [`CustomSaveHandler`] (a document collection): the
    /// `customSaveHandler` branches of `DG:3119-3133`. There is no table: the meta is a
    /// placeholder named after the collection, no row keys, no keyless predicate (`DG:3116` needs a
    /// `tableMeta`), every existing row editable and deletable, insert and delete as the handler
    /// and the `allow_*` props say (`DG:3125-3132`).
    #[allow(clippy::too_many_arguments)]
    pub fn custom(
        connection_id: String,
        database: String,
        db_type: Option<DatabaseType>,
        collection: &str,
        handler: Rc<dyn CustomSaveHandler>,
        allow_insert: bool,
        allow_delete: bool,
    ) -> Self {
        let table_meta = Arc::new(TableMeta {
            catalog: None,
            database: database.clone(),
            schema: None,
            table_name: collection.to_owned(),
            table_type: String::new(),
            columns: Vec::new(),
            indexes: Vec::new(),
            primary_keys: Vec::new(),
        });
        Self {
            use_transaction: supports_grid_transaction(db_type),
            keyless: false,
            can_insert: allow_insert && handler.supports_insert(),
            can_edit_existing: true,
            can_delete_existing: true,
            can_delete: allow_delete && handler.can_delete(),
            database,
            schema: None,
            catalog: None,
            table_meta,
            source_columns: None,
            db_type,
            driver_profile: None,
            identifier_quote: None,
            connection_id,
            custom: Some(CustomSaveTarget { handler }),
        }
    }
}

/// The editor a cell gets (`DG:12641-12700`), in Vue's order.
#[derive(Clone, Debug, PartialEq)]
pub enum EditorKind {
    /// `TemporalCellEditor` as a text input that normalises on commit (R6).
    Temporal(TemporalConfig),
    /// `EnumCellEditor` over `BOOLEAN_CELL_EDITOR_VALUES`.
    Boolean { nullable: bool, initial_null: bool },
    /// `EnumCellEditor` over the column's `enum_values`.
    Enum { values: Vec<String>, nullable: bool, initial_null: bool },
    /// The expanded `textarea` (`cellUsesExpandedEditor`).
    Expanded,
    /// The single-line `input`.
    Text,
}

/// The editor of a cell: `temporalEditorConfigForColumn`, then `isBooleanGridCell`, then
/// `isEnumGridColumn`, then `cellUsesExpandedEditor`, else the input. `column` is the table column
/// (`tableColumnForGridColumn`), `result_type` the result's own type (`resultColumnInfoForGridColumn`).
pub fn editor_kind(
    column: Option<&ColumnInfo>,
    result_type: Option<&str>,
    db: Option<DatabaseType>,
    value: &Value,
    expanded: bool,
) -> EditorKind {
    let temporal = column
        .and_then(|info| temporal_cell_editor_config(Some(info.data_type.as_str()), info.numeric_scale.map(i64::from)));
    if let Some(config) = temporal {
        return EditorKind::Temporal(config);
    }
    // `booleanGridColumns`: the table column, else the result type (`DG:4005-4010`).
    let data_type = column.map(|info| info.data_type.as_str()).or(result_type.filter(|ty| !ty.trim().is_empty()));
    if is_boolean_column_type(data_type, db) && is_boolean_cell_value(value) {
        // `isBooleanGridColumnNullable`: `is_nullable ?? true`.
        return EditorKind::Boolean {
            nullable: column.is_none_or(|info| info.is_nullable),
            initial_null: value.is_null(),
        };
    }
    if let Some(values) = column.and_then(|info| info.enum_values.clone()).filter(|values| !values.is_empty()) {
        // `isEnumGridColumnNullable`: `is_nullable ?? false`.
        return EditorKind::Enum {
            values,
            nullable: column.is_some_and(|info| info.is_nullable),
            initial_null: value.is_null(),
        };
    }
    if expanded {
        EditorKind::Expanded
    } else {
        EditorKind::Text
    }
}

/// `cellEditContentNeedsExpandedEditor` / `canvasCellContentOverflows` (`DG:3888-3893`,
/// `DG:6871-6896`): line breaks, an editor text longer than the shown text (a truncated preview),
/// or shown text wider than the cell.
pub fn needs_expanded_editor(edit_text: &str, display_text: &str, overflows: bool) -> bool {
    let text = if edit_text.is_empty() { display_text } else { edit_text };
    if text.contains('\n') || text.contains('\r') {
        return true;
    }
    // JS `length` counts UTF-16 units.
    if edit_text.encode_utf16().count() > display_text.encode_utf16().count() {
        return true;
    }
    overflows
}

/// `dataGridInlineBulkEditValue` (`lib/dataGrid/dataGridInlineBulkEdit.ts`): the text a key starts
/// a multi-cell inline edit with. Only with more than one selected cell; Enter starts it empty.
pub fn inline_bulk_edit_value(
    key: &str,
    key_char: Option<&str>,
    modified: bool,
    selected_cells: usize,
) -> Option<String> {
    if selected_cells <= 1 || modified {
        return None;
    }
    if key == "enter" {
        return Some(String::new());
    }
    key_char.filter(|text| text.chars().count() == 1 && !text.chars().all(char::is_control)).map(str::to_owned)
}

/// The cell being edited.
pub struct ActiveEdit {
    pub row: RowRef,
    /// Result column.
    pub col: usize,
    pub kind: EditorKind,
    pub editor: CellEditor,
    /// `inlineBulkEditActive`: the commit fills the selection (`commitInlineBulkEdit`, `DG:8675-8683`).
    pub bulk: bool,
    pub(crate) _blur: Option<gpui_kit::Subscription>,
}

/// The editability flags the paint reads (shared, rebuilt when the target changes).
#[derive(Clone, Debug, Default)]
pub struct EditFlags {
    /// `props.editable`.
    pub editable: bool,
    pub can_edit_existing: bool,
    /// `canEditColumn` per result column: a source column exists and it is not hidden.
    pub editable_columns: Vec<bool>,
    /// TDengine / ClickHouse columns read-only on existing rows (`DG:3812-3815`).
    pub readonly_existing: Vec<bool>,
    /// `column_default` per result column (the new-row placeholder).
    pub column_defaults: Vec<Option<String>>,
}

impl EditFlags {
    /// `canEditCellItem` (`DG:3807-3818`) for a row of `status`.
    pub fn can_edit_cell(&self, status: RowStatus, col: usize) -> bool {
        let existing = !matches!(status, RowStatus::New | RowStatus::Draft);
        // `canEditRowItem` (`DG:3803-3805`).
        if !self.editable || status == RowStatus::Deleted || (existing && !self.can_edit_existing) {
            return false;
        }
        if !self.editable_columns.get(col).copied().unwrap_or(false) {
            return false;
        }
        !(existing && self.readonly_existing.get(col).copied().unwrap_or(false))
    }
}

/// What the paint reads of the editing state (cheap to clone: shared handles).
#[derive(Clone)]
pub struct EditView {
    pub pending: Rc<RefCell<PendingChanges>>,
    pub flags: Rc<EditFlags>,
    /// The cell being edited and its editor.
    pub editing: Option<(RowRef, usize, CellEditor)>,
    /// `.data-grid--has-save-error` (Task 6 sets it).
    pub save_error: bool,
    pub bounds: super::editors::EditorBounds,
}

impl EditView {
    /// `resolveDataGridNewRowCellPlaceholder` for a NULL cell of a new row.
    pub fn placeholder(&self, row: RowRef, col: usize) -> Option<String> {
        let RowRef::New(token) = row else { return None };
        let pending = self.pending.borrow();
        let new_row = pending.new_row(token)?;
        let default = self.flags.column_defaults.get(col).cloned().flatten();
        new_row_cell_placeholder(
            Some(PlaceholderRow { data: &new_row.values, is_new: true, is_draft: false }),
            col,
            default.as_deref(),
            "",
        )
    }
}

/// The editing state of one grid.
#[derive(Default)]
pub struct EditState {
    pub(crate) pending: Rc<RefCell<PendingChanges>>,
    pub(crate) target: Option<EditTarget>,
    pub(crate) read_only_reason: Option<QueryEditabilityReason>,
    pub(crate) editing: Option<ActiveEdit>,
    pub(crate) flags: Rc<EditFlags>,
    /// `tableColumnForGridColumn` per result column.
    pub(crate) table_columns: Vec<Option<ColumnInfo>>,
    pub(crate) save_error: bool,
    /// Where the open editor is drawn.
    pub(crate) bounds: super::editors::EditorBounds,
    /// The grid takes the focus back on its next frame (a commit or cancel made without a window).
    pub(crate) refocus: bool,
}

impl EditState {
    /// Takes the grid's target and recomputes the per-column rules for `result`.
    pub fn configure(
        &mut self,
        target: Option<EditTarget>,
        read_only_reason: Option<QueryEditabilityReason>,
        result: &CompactResult,
    ) {
        let columns = &result.columns;
        let meta = target.as_ref().map(|target| target.table_meta.clone());
        let db = target.as_ref().and_then(|target| target.db_type);
        let sources = target.as_ref().and_then(|target| target.source_columns.clone());
        let source_of = |index: usize| -> Option<String> {
            match &sources {
                Some(sources) => sources.get(index).cloned().flatten(),
                None => columns.get(index).cloned(),
            }
        };
        // `tableColumnForGridColumn` (`useDataGridEditor.ts:700-714`): the source name, else the
        // result name, looked up case-insensitively.
        self.table_columns = (0..columns.len())
            .map(|index| {
                let name = sources
                    .as_ref()
                    .and_then(|sources| sources.get(index).cloned().flatten())
                    .unwrap_or_else(|| columns[index].clone())
                    .to_lowercase();
                meta.as_ref()?.columns.iter().find(|column| column.name.to_lowercase() == name).cloned()
            })
            .collect();
        let empty_keys = Vec::new();
        let keys = meta.as_ref().map_or(&empty_keys, |meta| &meta.primary_keys);
        let empty_columns = Vec::new();
        let meta_columns = meta.as_ref().map_or(&empty_columns, |meta| &meta.columns);
        let table_type = meta.as_ref().and_then(|meta| meta.table_type().map(str::to_owned));
        // `customReadonlyColumns` (`DG:3123`, `:3811`): the handler's columns, case-insensitively;
        // Vue checks them before the new-row split, so a new row cannot set them either.
        let custom_readonly: Vec<bool> = {
            let names: std::collections::HashSet<String> = target
                .as_ref()
                .and_then(|target| target.custom.as_ref())
                .map(|custom| custom.handler.readonly_columns().iter().map(|name| name.to_lowercase()).collect())
                .unwrap_or_default();
            columns.iter().map(|column| names.contains(&column.to_lowercase())).collect()
        };
        let flags = EditFlags {
            editable: target.is_some(),
            can_edit_existing: target.as_ref().is_some_and(|target| target.can_edit_existing),
            // `canEditColumn` (`useDataGridEditor.ts:716-719`); a hidden synthetic column is never
            // shown, so it is not edited either (`isHiddenGridColumn`).
            editable_columns: (0..columns.len())
                .map(|index| {
                    source_of(index).is_some()
                        && !custom_readonly[index]
                        && !is_hidden_grid_column(db, &columns[index], keys, table_type.as_deref())
                })
                .collect(),
            readonly_existing: (0..columns.len())
                .map(|index| {
                    let source = source_of(index).unwrap_or_else(|| columns[index].clone());
                    custom_readonly[index]
                        || is_clickhouse_existing_row_readonly_column(db, &source, keys, meta_columns)
                        || is_tdengine_existing_row_readonly_column(db, &columns[index], meta_columns)
                })
                .collect(),
            column_defaults: self.table_columns.iter().map(|column| column.as_ref()?.column_default.clone()).collect(),
        };
        self.flags = Rc::new(flags);
        self.target = target;
        self.read_only_reason = read_only_reason;
    }

    pub fn target(&self) -> Option<&EditTarget> {
        self.target.as_ref()
    }

    pub fn editable(&self) -> bool {
        self.flags.editable
    }

    pub fn flags(&self) -> &EditFlags {
        &self.flags
    }

    pub fn table_column(&self, col: usize) -> Option<&ColumnInfo> {
        self.table_columns.get(col).and_then(Option::as_ref)
    }

    pub fn can_edit_cell(&self, row: RowRef, col: usize) -> bool {
        let status = self.pending.borrow().status(row);
        self.flags.can_edit_cell(status, col)
    }

    /// `showQueryEditReadOnlyBadge` (`DG:3114`): results, data, not editable, a reason.
    pub fn read_only_badge(&self, results_context: bool, has_data: bool) -> Option<QueryEditabilityReason> {
        (results_context && has_data && !self.editable()).then_some(self.read_only_reason).flatten()
    }

    /// `showKeylessEditWarning` (`DG:3116`).
    pub fn keyless_badge(&self) -> bool {
        self.target.as_ref().is_some_and(|target| target.keyless)
    }

    /// The snapshot the paint reads.
    pub fn view(&self) -> EditView {
        EditView {
            pending: self.pending.clone(),
            flags: self.flags.clone(),
            editing: self.editing.as_ref().map(|edit| (edit.row, edit.col, edit.editor.clone())),
            save_error: self.save_error,
            bounds: self.bounds.clone(),
        }
    }

    /// `dataGridCellEditorText` / `inlineCellEditorText` for the editor of `col`.
    pub fn editor_text(&self, value: &Value, col: usize, result_type: Option<&str>) -> String {
        let data_type = self.table_column(col).map(|info| info.data_type.as_str()).or(result_type);
        cell_editor_text(Some(value), self.db(), data_type)
    }

    fn db(&self) -> Option<DatabaseType> {
        self.target.as_ref().and_then(|target| target.db_type)
    }

    /// `coerceCellValue` (`useDataGridEditor.ts:647-656`) with the table column's type.
    pub fn coerce(&self, text: &str, col: usize, old_value: Option<&Value>, empty_string_as_null: bool) -> Value {
        let ctx = CoercionContext {
            database_type: self.db(),
            data_type: self.table_column(col).map(|info| info.data_type.as_str()),
            old_value,
            number_format: NumberFormat::default(),
            preserve_empty_string: false,
            empty_string_as_null,
        };
        match coerce_cell_value(text, &ctx) {
            Ok(value) => value,
            Err(never) => match never {},
        }
    }

    /// `coerceCommittedCellValue` (`useDataGridEditor.ts:658-671`): unchanged editor text keeps the
    /// current value as it is.
    pub fn coerce_committed(&self, text: &str, col: usize, current: &Value, original: &Value) -> Value {
        let data_type = self.table_column(col).map(|info| info.data_type.as_str());
        if text == cell_editor_text(Some(current), self.db(), data_type) {
            return current.clone();
        }
        self.coerce(text, col, Some(original), false)
    }

    /// The pending changes (read-only).
    pub fn pending(&self) -> std::cell::Ref<'_, PendingChanges> {
        self.pending.borrow()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn column(name: &str, data_type: &str, nullable: bool) -> ColumnInfo {
        serde_json::from_value(json!({
            "name": name, "data_type": data_type, "is_nullable": nullable, "column_default": null,
            "is_primary_key": false, "extra": null, "comment": null, "numeric_precision": null,
            "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")
    }

    #[test]
    fn boolean_column_uses_dropdown_with_null_when_nullable() {
        let nullable = column("flag", "boolean", true);
        assert_eq!(
            editor_kind(Some(&nullable), None, None, &json!(true), false),
            EditorKind::Boolean { nullable: true, initial_null: false }
        );
        let required = column("flag", "boolean", false);
        assert_eq!(
            editor_kind(Some(&required), None, None, &Value::Null, true),
            EditorKind::Boolean { nullable: false, initial_null: true }
        );
        // Without table metadata the result type decides and the column counts as nullable.
        assert_eq!(
            editor_kind(None, Some("bool"), None, &json!(false), false),
            EditorKind::Boolean { nullable: true, initial_null: false }
        );
        // A value that is not a boolean keeps the text editor.
        assert_eq!(editor_kind(None, Some("bool"), None, &json!("maybe"), false), EditorKind::Text);
    }

    #[test]
    fn enum_column_uses_dropdown() {
        let mut info = column("size", "enum('s','m')", false);
        info.enum_values = Some(vec!["s".into(), "m".into()]);
        assert_eq!(
            editor_kind(Some(&info), None, Some(DatabaseType::Mysql), &json!("s"), true),
            EditorKind::Enum { values: vec!["s".into(), "m".into()], nullable: false, initial_null: false }
        );
    }

    #[test]
    fn long_text_uses_expanded_editor() {
        assert!(needs_expanded_editor("a\nb", "a b", false));
        assert!(needs_expanded_editor(&"x".repeat(400), &"x".repeat(200), false));
        assert!(needs_expanded_editor("abc", "abc", true));
        assert!(!needs_expanded_editor("abc", "abc", false));
        let info = column("body", "text", true);
        assert_eq!(editor_kind(Some(&info), None, None, &json!("a\nb"), true), EditorKind::Expanded);
        assert_eq!(editor_kind(Some(&info), None, None, &json!("ab"), false), EditorKind::Text);
    }

    #[test]
    fn temporal_text_normalises() {
        let info = column("at", "timestamp(3)", true);
        let kind = editor_kind(Some(&info), None, None, &json!("2026-01-02 03:04:05.123"), false);
        let EditorKind::Temporal(config) = kind else { panic!("temporal editor expected, got {kind:?}") };
        assert_eq!(config.kind, super::super::temporal::TemporalKind::Datetime);
        // R6: the commit text goes through `parseTemporalInputValue`.
        assert_eq!(
            super::super::temporal::parse_temporal_input_value(" 2026-01-02T03:04 ", config.kind).as_deref(),
            Some("2026-01-02 03:04:00")
        );
        assert_eq!(super::super::temporal::parse_temporal_input_value("  ", config.kind), None);
        // Temporal wins over the expanded editor.
        assert!(matches!(editor_kind(Some(&info), None, None, &json!("x\ny"), true), EditorKind::Temporal(_)));
    }

    #[test]
    fn inline_bulk_edit_needs_several_cells() {
        assert_eq!(inline_bulk_edit_value("a", Some("a"), false, 1), None);
        assert_eq!(inline_bulk_edit_value("a", Some("a"), false, 2).as_deref(), Some("a"));
        assert_eq!(inline_bulk_edit_value("enter", None, false, 3).as_deref(), Some(""));
        assert_eq!(inline_bulk_edit_value("a", Some("a"), true, 3), None);
        assert_eq!(inline_bulk_edit_value("left", None, false, 3), None);
    }

    fn meta(db_columns: Vec<ColumnInfo>, keys: &[&str]) -> Arc<TableMeta> {
        Arc::new(TableMeta {
            catalog: None,
            database: "db".into(),
            schema: None,
            table_name: "t".into(),
            table_type: String::new(),
            columns: db_columns,
            indexes: Vec::new(),
            primary_keys: keys.iter().map(|key| key.to_string()).collect(),
        })
    }

    fn compact(columns: &[&str]) -> CompactResult {
        let result: dbx_core::db::QueryResult = serde_json::from_value(json!({
            "columns": columns, "rows": [], "affected_rows": 0, "execution_time_ms": 0,
        }))
        .expect("result");
        CompactResult::from(result)
    }

    #[test]
    fn readonly_columns_tdengine_clickhouse() {
        // TDengine: `tbname`, primary keys and tags are read-only on existing rows.
        let mut tag = column("loc", "varchar", true);
        tag.extra = Some("TAG".into());
        let mut ts = column("ts", "timestamp", false);
        ts.is_primary_key = true;
        let value = column("v", "int", true);
        let target = EditTarget::new(
            meta(vec![ts.clone(), value.clone(), tag.clone()], &["ts"]),
            Some(DatabaseType::Tdengine),
            None,
            None,
            "c".into(),
            &["ts".into(), "v".into(), "loc".into(), "tbname".into()],
            None,
            true,
            true,
        );
        let mut state = EditState::default();
        state.configure(Some(target), None, &compact(&["ts", "v", "loc", "tbname"]));
        assert_eq!(state.flags().readonly_existing, vec![true, false, true, true]);
        // New rows may still set them.
        assert!(state.flags().can_edit_cell(RowStatus::New, 0));

        // ClickHouse: primary keys and `partition_key` columns.
        let mut part = column("day", "Date", false);
        part.extra = Some("partition_key".into());
        let target = EditTarget::new(
            meta(vec![column("id", "UInt64", false), part, column("v", "String", true)], &["id"]),
            Some(DatabaseType::ClickHouse),
            None,
            None,
            "c".into(),
            &["id".into(), "day".into(), "v".into()],
            None,
            true,
            true,
        );
        state.configure(Some(target), None, &compact(&["id", "day", "v"]));
        assert_eq!(state.flags().readonly_existing, vec![true, true, false]);
        // Elsewhere nothing is.
        let target = EditTarget::new(
            meta(vec![column("id", "int", false)], &["id"]),
            Some(DatabaseType::Postgres),
            None,
            None,
            "c".into(),
            &["id".into()],
            None,
            true,
            true,
        );
        state.configure(Some(target), None, &compact(&["id"]));
        assert_eq!(state.flags().readonly_existing, vec![false]);
    }

    #[test]
    fn cell_rules_follow_can_edit_cell_item() {
        let flags = EditFlags {
            editable: true,
            can_edit_existing: false,
            editable_columns: vec![true, false],
            readonly_existing: vec![false, false],
            column_defaults: vec![None, None],
        };
        assert!(!flags.can_edit_cell(RowStatus::Clean, 0), "existing rows need canEditExistingRows");
        assert!(flags.can_edit_cell(RowStatus::New, 0));
        assert!(!flags.can_edit_cell(RowStatus::New, 1), "no source column");
        let flags = EditFlags { can_edit_existing: true, ..flags };
        assert!(flags.can_edit_cell(RowStatus::Edited, 0));
        assert!(!flags.can_edit_cell(RowStatus::Deleted, 0));
        let off = EditFlags { editable: false, ..flags };
        assert!(!off.can_edit_cell(RowStatus::New, 0));
    }

    #[test]
    fn badges_follow_vue_conditions() {
        let mut state = EditState::default();
        let result = compact(&["a"]);
        state.configure(None, Some(QueryEditabilityReason::ComplexSource), &result);
        assert_eq!(state.read_only_badge(true, true), Some(QueryEditabilityReason::ComplexSource));
        assert_eq!(state.read_only_badge(false, true), None, "table data never shows it");
        assert_eq!(state.read_only_badge(true, false), None, "no data");
        assert!(!state.keyless_badge());
        let target = EditTarget::new(
            meta(vec![column("a", "text", true)], &[]),
            Some(DatabaseType::Sqlite),
            None,
            None,
            "c".into(),
            &["a".into()],
            None,
            true,
            true,
        );
        state.configure(Some(target), None, &result);
        assert_eq!(state.read_only_badge(true, true), None, "editable");
        assert!(state.keyless_badge());
    }
}
