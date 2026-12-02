//! What a save sends to core, and the save toolbar rules.
//!
//! - [`build_save_options`]: `useDataGridEditor.ts:1524` `saveStatementOptions`, mapped onto core's
//!   `DataGridSaveStatementOptions` (`crates/dbx-core/src/data_grid_sql.rs:83`).
//! - [`save_action_mode`], [`save_toolbar_state`], [`preview_label_key`]:
//!   `lib/dataGrid/dataGridSaveUi.ts:1-34`.
//! - [`delete_toolbar_state`]: `lib/dataGrid/dataGridToolbar.ts:47` `dataGridDeleteRowToolbarState`.

use std::collections::BTreeSet;

use dbx_core::data_grid_sql::DataGridSaveStatementOptions;
use dbx_core::models::connection::DatabaseType;
use serde_json::Value;

use super::pending::PendingChanges;
use crate::grid::{CellRef, CompactResult};
use crate::table_data::meta::TableMeta;

/// `DataGridSaveActionMode`: the primary save button and its secondary action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveActionMode {
    /// A transaction is held open (`useTransaction`): "Commit" / "Rollback".
    Commit,
    /// Each save runs on its own: "Save" / "Discard".
    Save,
}

impl SaveActionMode {
    /// `labelKey`.
    pub fn label_key(self) -> &'static str {
        match self {
            SaveActionMode::Commit => "grid.commit",
            SaveActionMode::Save => "grid.save",
        }
    }

    /// `tooltipKey`.
    pub fn tooltip_key(self) -> &'static str {
        match self {
            SaveActionMode::Commit => "grid.transactionSaveHint",
            SaveActionMode::Save => "grid.nonTransactionalSaveHint",
        }
    }

    /// `secondaryActionKey`.
    pub fn secondary_action_key(self) -> &'static str {
        match self {
            SaveActionMode::Commit => "grid.rollback",
            SaveActionMode::Save => "grid.discard",
        }
    }
}

/// `dataGridSaveActionMode` (the pending count does not change anything in Vue either).
pub fn save_action_mode(use_transaction: bool) -> SaveActionMode {
    if use_transaction {
        SaveActionMode::Commit
    } else {
        SaveActionMode::Save
    }
}

/// `dataGridSaveToolbarState`: `(show actions, actions disabled)`.
pub fn save_toolbar_state(editable: bool, has_target: bool, has_pending: bool, saving: bool) -> (bool, bool) {
    let show = editable && has_target;
    (show, !show || !has_pending || saving)
}

/// `dataGridDeleteRowToolbarState`: `(visible, disabled)`.
pub fn delete_toolbar_state(
    editable: bool,
    can_delete_rows: bool,
    can_delete_existing_rows: bool,
    deletable_target_count: usize,
    saving: bool,
) -> (bool, bool) {
    let available = editable && can_delete_rows;
    (available && (can_delete_existing_rows || deletable_target_count > 0), saving || deletable_target_count == 0)
}

/// `dataGridPreviewLabelKey`: databases that do not speak SQL preview a "query".
pub fn preview_label_key(database_type: Option<DatabaseType>) -> &'static str {
    match database_type {
        Some(
            DatabaseType::MongoDb | DatabaseType::Elasticsearch | DatabaseType::Easysearch | DatabaseType::Meilisearch,
        ) => "toolbar.previewQuery",
        _ => "toolbar.previewSql",
    }
}

fn row_values(result: &CompactResult, index: usize) -> Vec<Value> {
    result.rows.row(index).map(CellRef::to_value).collect()
}

/// Builds the options `prepareDataGridSave` takes from the pending overlay.
///
/// `rows` is the one field that would copy the result. Core reads it in two ways
/// (`data_grid_sql.rs`): by index for the dirty and deleted rows (primary-key / predicate
/// validation and the WHERE clauses), and, when new rows carry a complete primary key, a pass over
/// every row's key to reject duplicates (`validate_inserted_primary_keys`). So the vector keeps the
/// result's row indexes (no remapping), holds the full row for each dirty / deleted index, holds
/// only the primary-key cells of the other rows when that duplicate check can run, and is
/// otherwise empty rows. It is built at save time, handed to core, and dropped with the options;
/// nothing keeps it.
pub fn build_save_options(
    meta: &TableMeta,
    db: Option<DatabaseType>,
    quote: Option<&str>,
    result: &CompactResult,
    source_columns: Option<&[Option<String>]>,
    pending: &PendingChanges,
) -> DataGridSaveStatementOptions {
    let dirty_rows: Vec<(usize, Vec<(usize, Value)>)> = pending
        .dirty_rows()
        .map(|(index, changes)| {
            (index as usize, changes.iter().map(|(col, value)| (usize::from(*col), value.clone())).collect())
        })
        .collect();
    let deleted_rows: Vec<usize> = pending.deleted().iter().map(|&index| index as usize).collect();
    let new_rows: Vec<Vec<Value>> = pending.new_rows().iter().map(|row| row.values.clone()).collect();

    let referenced: BTreeSet<usize> =
        dirty_rows.iter().map(|(index, _)| *index).chain(deleted_rows.iter().copied()).collect();
    let key_columns = duplicate_check_columns(meta, result, source_columns, &new_rows);
    let row_count =
        if key_columns.is_some() { result.rows.len() } else { referenced.last().map_or(0, |last| last + 1) };
    let rows = (0..row_count)
        .map(|index| {
            if referenced.contains(&index) {
                return row_values(result, index);
            }
            match &key_columns {
                Some(columns) => {
                    let width = columns.iter().max().map_or(0, |last| last + 1);
                    let mut row = vec![Value::Null; width];
                    for &col in columns {
                        if let Some(cell) = result.rows.cell(index, col) {
                            row[col] = cell.to_value();
                        }
                    }
                    row
                }
                None => Vec::new(),
            }
        })
        .collect();

    DataGridSaveStatementOptions {
        database_type: db,
        identifier_quote: quote.map(str::to_owned),
        table_meta: meta.to_save_meta(),
        columns: result.columns.clone(),
        source_columns: source_columns.map(<[_]>::to_vec),
        rows,
        dirty_rows,
        deleted_rows,
        new_rows,
    }
}

/// The result columns of the primary key, when core's duplicate check can run: there are new rows,
/// the table has a primary key, every key column is in the result, and some new row has all of
/// them set (`validate_inserted_primary_keys`). A key column is found by its exact name in the
/// source columns (when present for every column) or the result columns, else case-insensitively.
fn duplicate_check_columns(
    meta: &TableMeta,
    result: &CompactResult,
    source_columns: Option<&[Option<String>]>,
    new_rows: &[Vec<Value>],
) -> Option<Vec<usize>> {
    if new_rows.is_empty() || meta.primary_keys.is_empty() {
        return None;
    }
    let names: Vec<Option<String>> = match source_columns {
        Some(source) if source.len() == result.columns.len() => source.to_vec(),
        _ => result.columns.iter().cloned().map(Some).collect(),
    };
    let mut columns = Vec::with_capacity(meta.primary_keys.len());
    for key in &meta.primary_keys {
        let exact = names.iter().position(|name| name.as_deref() == Some(key.as_str()));
        let found = exact.or_else(|| {
            let lowered = key.to_lowercase();
            names.iter().position(|name| name.as_deref().is_some_and(|name| name.to_lowercase() == lowered))
        })?;
        columns.push(found);
    }
    let any_complete =
        new_rows.iter().any(|row| columns.iter().all(|&col| row.get(col).is_some_and(|value| !value.is_null())));
    any_complete.then_some(columns)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_action_mode_follows_the_transaction() {
        assert_eq!(save_action_mode(true).label_key(), "grid.commit");
        assert_eq!(save_action_mode(false).secondary_action_key(), "grid.discard");
    }

    #[test]
    fn toolbars() {
        assert_eq!(save_toolbar_state(true, true, true, false), (true, false));
        assert_eq!(save_toolbar_state(true, false, true, false), (false, true));
        assert_eq!(save_toolbar_state(true, true, true, true), (true, true));
        assert_eq!(delete_toolbar_state(true, true, false, 0, false), (false, true));
        assert_eq!(delete_toolbar_state(true, true, true, 0, false), (true, true));
    }

    #[test]
    fn non_sql_databases_preview_a_query() {
        assert_eq!(preview_label_key(Some(DatabaseType::MongoDb)), "toolbar.previewQuery");
        assert_eq!(preview_label_key(Some(DatabaseType::Postgres)), "toolbar.previewSql");
        assert_eq!(preview_label_key(None), "toolbar.previewSql");
    }
}
