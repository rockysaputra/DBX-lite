//! Index rules and the PostgreSQL concurrent rules (pure, Task 6): the Indexes tab's cell gates
//! (`TSE:3433-3535`), the new index draft and its auto name (`TSE:3333-3414`), the column toggles of
//! the pickers, the index search (`TSE:1108-1113`, `:3095-3112`) and the index type cell
//! (`TSE:4914-4924`). `TSE` is `components/structure/TableStructureEditor.vue`.

use serde_json::Map;

use crate::query::rules::js_trim;
use crate::structure::capabilities::{StructureCaps, TableStructureCapabilities};
use crate::structure::concurrent::{ConcurrentAvailability, ConcurrentUnavailableReason};
use crate::structure::data_types::index_type_options;
use crate::structure::draft::{
    generate_index_name, generate_unique_index_name, to_column_names, ColumnDraft, IndexDraft,
    AUTO_INDEX_NAME_MAX_LENGTH,
};

// ---------------------------------------------------------------------------------------------
// The gates (`TSE:3433-3535`)
// ---------------------------------------------------------------------------------------------

/// `canEditIndexDraft` (`TSE:3433-3438`): nothing while the indexes load, nor on a dropped or primary
/// index; a new index needs `createIndex`, an existing one the rebuild (`rebuildIndex`, `createIndex`
/// and `dropIndex`).
pub fn can_edit_index_draft(i: &IndexDraft, caps: &TableStructureCapabilities, loading: bool) -> bool {
    if loading || i.marked_for_drop || i.is_primary {
        return false;
    }
    if i.original.is_none() {
        return caps.create_index;
    }
    caps.rebuild_index && caps.create_index && caps.drop_index
}

/// `canEditIndexFilter` (`TSE:3524`).
pub fn can_edit_index_filter(i: &IndexDraft, caps: &TableStructureCapabilities, loading: bool) -> bool {
    can_edit_index_draft(i, caps, loading) && caps.index_filter
}

/// `canEditIndexComment` (`TSE:3528`).
pub fn can_edit_index_comment(i: &IndexDraft, caps: &TableStructureCapabilities, loading: bool) -> bool {
    can_edit_index_draft(i, caps, loading) && caps.index_comment
}

/// `canDropIndex` (`TSE:3532-3535`): an existing, non-primary index on a dialect that drops indexes,
/// never while the indexes load.
pub fn can_drop_index(i: &IndexDraft, caps: &TableStructureCapabilities, loading: bool) -> bool {
    !loading && i.original.is_some() && !i.is_primary && caps.drop_index
}

/// `concurrentIndexCellTitle` (`TSE:3510-3521`) as the i18n key of the reason.
pub fn concurrent_cell_title_key(a: ConcurrentAvailability) -> &'static str {
    match a.reason {
        Some(ConcurrentUnavailableReason::Existing) => "structureEditor.concurrentExistingIndexTooltip",
        Some(ConcurrentUnavailableReason::Partitioned) => "structureEditor.concurrentPartitionedTooltip",
        Some(ConcurrentUnavailableReason::Unknown) => "structureEditor.concurrentUnavailableTooltip",
        _ => "structureEditor.concurrentTooltip",
    }
}

// ---------------------------------------------------------------------------------------------
// New index and its auto name (`TSE:3333-3414`)
// ---------------------------------------------------------------------------------------------

/// The draft `addIndex` pushes (`TSE:3336-3350`): `new:{uuid}`, no name and no columns (the name is
/// generated once a column is picked), `concurrently: false`.
pub fn new_index_draft(create_id: &mut dyn FnMut() -> String) -> IndexDraft {
    IndexDraft {
        id: format!("new:{}", create_id()),
        name: String::new(),
        columns: Vec::new(),
        name_edited: Some(false),
        is_unique: false,
        is_primary: false,
        filter: String::new(),
        index_type: String::new(),
        included_columns: Vec::new(),
        comment: String::new(),
        concurrently: Some(false),
        column_opclasses: Some(Vec::new()),
        original: None,
        marked_for_drop: false,
        rest: Map::new(),
    }
}

/// `existingIndexNamesForDraft` (`TSE:3366-3368`): the other indexes' names, dropped ones excluded.
pub fn existing_index_names(indexes: &[IndexDraft], id: &str) -> Vec<String> {
    indexes.iter().filter(|item| item.id != id && !item.marked_for_drop).map(|item| item.name.clone()).collect()
}

/// `driver_profile === "gaussdb-m"` (lowercased, `TSE:3373`).
pub fn is_gaussdb_m(driver_profile: Option<&str>) -> bool {
    driver_profile.is_some_and(|profile| profile.to_lowercase() == "gaussdb-m")
}

/// `generatedIndexNameForDraft` (`TSE:3370-3374`): the unique generated name for `columns`, lowercased
/// on GaussDB M.
pub fn generated_index_name(table: &str, columns: &[String], existing: &[String], gaussdb_m: bool) -> String {
    let name = generate_unique_index_name(table, columns, existing, AUTO_INDEX_NAME_MAX_LENGTH);
    if gaussdb_m {
        name.to_lowercase()
    } else {
        name
    }
}

/// `refreshAutoIndexName` (`TSE:3375-3388`): a new index whose name was not typed follows its table
/// and columns. The name moves only while it is empty or still the name generated for
/// `previous_columns` (plain or unique; case-insensitive on GaussDB M). `table` is
/// `structureIndexTableName()` now, so after a table rename only an empty name moves, as in Vue.
pub fn refresh_auto_index_name(
    i: &mut IndexDraft,
    previous_columns: &[String],
    table: &str,
    existing: &[String],
    gaussdb_m: bool,
) {
    if i.original.is_some() || i.name_edited == Some(true) {
        return;
    }
    let previous_name = generate_index_name(table, previous_columns, AUTO_INDEX_NAME_MAX_LENGTH);
    let previous_unique = generate_unique_index_name(table, previous_columns, existing, AUTO_INDEX_NAME_MAX_LENGTH);
    let current = js_trim(&i.name);
    if !current.is_empty() {
        let follows = if gaussdb_m {
            let current = current.to_lowercase();
            current == previous_name.to_lowercase() || current == previous_unique.to_lowercase()
        } else {
            current == previous_name || current == previous_unique
        };
        if !follows {
            return;
        }
    }
    i.name = generated_index_name(table, &i.columns, existing, gaussdb_m);
}

/// The `watch([tableName, newTableName])` (`TSE:4129-4133`): every index's auto name, in order, each
/// against the names as they stand when it is visited.
pub fn refresh_auto_index_names(indexes: &mut [IndexDraft], table: &str, gaussdb_m: bool) {
    for at in 0..indexes.len() {
        let existing = existing_index_names(indexes, &indexes[at].id);
        let previous = indexes[at].columns.clone();
        refresh_auto_index_name(&mut indexes[at], &previous, table, &existing, gaussdb_m);
    }
}

/// `toggleIndexColumn` (`TSE:3408-3415`): the column is removed or appended, then the auto name
/// follows.
pub fn toggle_index_column(indexes: &mut [IndexDraft], id: &str, column: &str, table: &str, gaussdb_m: bool) {
    let existing = existing_index_names(indexes, id);
    let Some(index) = indexes.iter_mut().find(|index| index.id == id) else { return };
    let previous = index.columns.clone();
    match index.columns.iter().position(|selected| selected == column) {
        Some(at) => {
            index.columns.remove(at);
        }
        None => index.columns.push(column.to_string()),
    }
    refresh_auto_index_name(index, &previous, table, &existing, gaussdb_m);
}

/// `toggleIncludedColumn` (`TSE:3417-3422`): only with the `indexInclude` capability.
pub fn toggle_included_column(i: &mut IndexDraft, column: &str, caps: &TableStructureCapabilities) {
    if !caps.index_include {
        return;
    }
    match i.included_columns.iter().position(|selected| selected == column) {
        Some(at) => {
            i.included_columns.remove(at);
        }
        None => i.included_columns.push(column.to_string()),
    }
}

/// `availableColumnNames` (`TSE:3395-3400`): the named columns not marked for drop.
pub fn available_column_names(columns: &[ColumnDraft]) -> Vec<String> {
    columns.iter().filter(|column| !column.marked_for_drop && !column.name.is_empty()).map(|c| c.name.clone()).collect()
}

// ---------------------------------------------------------------------------------------------
// Search (`TSE:1108-1113`, `:3095-3112`)
// ---------------------------------------------------------------------------------------------

/// `indexSearchText.trim().toLowerCase()`.
fn search_query(query: &str) -> String {
    js_trim(query).to_lowercase()
}

/// `indexFieldMatchesSearch` (`TSE:3104-3112`).
pub fn index_field_matches_search(value: &str, query: &str) -> bool {
    let query = search_query(query);
    !query.is_empty() && value.to_lowercase().contains(&query)
}

/// `indexMatchesSearch` (`TSE:3095-3102`): name, columns, included columns, type, filter or comment.
pub fn index_matches_search(index: &IndexDraft, query: &str) -> bool {
    let query = search_query(query);
    if query.is_empty() {
        return false;
    }
    [
        index.name.clone(),
        to_column_names(&index.columns),
        index.included_columns.join(", "),
        index.index_type.clone(),
        index.filter.clone(),
        index.comment.clone(),
    ]
    .iter()
    .any(|value| value.to_lowercase().contains(&query))
}

/// `filteredIndexRowIds` (`TSE:1108-1112`): the matching index ids, in row order.
pub fn index_search_matches(indexes: &[IndexDraft], query: &str) -> Vec<String> {
    indexes.iter().filter(|index| index_matches_search(index, query)).map(|index| index.id.clone()).collect()
}

// ---------------------------------------------------------------------------------------------
// The type cell (`TSE:4914-4924`)
// ---------------------------------------------------------------------------------------------

/// The index type cell: a monospace `Select` over the dialect's types (the value `indexType ||
/// 'BTREE'`), or, when the dialect lists none, a monospace text box with the `BTREE` placeholder that
/// is disabled without the `indexType` capability.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexTypeCell {
    Select(Vec<String>),
    Text,
}

/// `indexTypeOptions.length > 0` (`TSE:4915`).
pub fn index_type_cell(caps: &StructureCaps, driver_profile: Option<&str>) -> IndexTypeCell {
    let options = index_type_options(caps, driver_profile);
    if options.is_empty() {
        IndexTypeCell::Text
    } else {
        IndexTypeCell::Select(options.iter().map(|option| option.to_string()).collect())
    }
}

/// `index.indexType || 'BTREE'` (`TSE:4915`).
pub fn index_type_select_value(index_type: &str) -> String {
    if index_type.is_empty() {
        "BTREE".to_string()
    } else {
        index_type.to_string()
    }
}

/// The text box's `:disabled` (`TSE:4923`).
pub fn index_type_text_disabled(i: &IndexDraft, caps: &TableStructureCapabilities, loading: bool) -> bool {
    !can_edit_index_draft(i, caps, loading) || !caps.index_type
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(id: &str, columns: &[&str]) -> IndexDraft {
        let mut index = new_index_draft(&mut || id.to_string());
        index.columns = columns.iter().map(|c| c.to_string()).collect();
        index
    }

    #[test]
    fn new_index_matches_vue_add_index() {
        let index = new_index_draft(&mut || "u1".to_string());
        assert_eq!(index.id, "new:u1");
        assert_eq!((index.name.as_str(), index.name_edited, index.concurrently), ("", Some(false), Some(false)));
        assert_eq!(index.column_opclasses, Some(Vec::new()));
        assert!(index.original.is_none() && !index.marked_for_drop);
    }

    #[test]
    fn toggle_appends_removes_and_renames() {
        let mut indexes = vec![draft("a", &[])];
        toggle_index_column(&mut indexes, "new:a", "email", "users", false);
        assert_eq!(indexes[0].name, "USERS_EMAIL_IDX");
        toggle_index_column(&mut indexes, "new:a", "id", "users", false);
        assert_eq!(indexes[0].name, "USERS_EMAIL_ID_IDX");
        toggle_index_column(&mut indexes, "new:a", "email", "users", false);
        assert_eq!((indexes[0].columns.clone(), indexes[0].name.as_str()), (vec!["id".to_string()], "USERS_ID_IDX"));
    }

    #[test]
    fn search_matches_every_listed_field() {
        let mut index = draft("a", &["email", "id"]);
        index.name = "users_email_idx".into();
        index.included_columns = vec!["created_at".into()];
        index.index_type = "GIN".into();
        assert!(index_matches_search(&index, " EMAIL, ID "));
        assert!(index_matches_search(&index, "created"));
        assert!(index_matches_search(&index, "gin"));
        assert!(!index_matches_search(&index, "   "));
        assert!(index_field_matches_search("users_email_idx", "Email"));
        assert!(!index_field_matches_search("", "x"));
    }
}
