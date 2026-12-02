//! The selection logic of the Visible Schemas dialog (`components/sidebar/visibleSchemasDialogState.ts`
//! and `lib/database/visibleDatabases.ts` `normalizeVisibleSchemaSelection`). The dialog itself is
//! `sidebar/view/visible_schemas_dialog.rs`. `tests/connection_transfer.rs` replays the fixture's
//! `visibleSchemaSelection` and `visibleSchemasDialog` cases.

use std::collections::HashSet;

/// `VisibleSchemaSaveAction`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveAction {
    None,
    Clear,
    Set(Vec<String>),
}

/// `normalizeVisibleSchemaSelection`: the selected names that exist, once each, in selection order.
pub fn normalize_selection(selected: &[String], schema_names: &[String]) -> Vec<String> {
    let available: HashSet<&str> = schema_names.iter().map(String::as_str).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    selected.iter().filter(|name| available.contains(name.as_str()) && seen.insert(name.as_str())).cloned().collect()
}

/// `initialVisibleSchemaSelection`: everything when nothing is configured (or an empty list while
/// `empty_selection_means_all`), else the configured names that exist.
pub fn initial_selection(
    schema_names: &[String],
    configured: Option<&[String]>,
    empty_selection_means_all: bool,
) -> Vec<String> {
    match configured {
        None => dedupe(schema_names),
        Some(list) if empty_selection_means_all && list.is_empty() => dedupe(schema_names),
        Some(list) => normalize_selection(list, schema_names),
    }
}

/// `selectVisibleSchemas`: a set of every name (first occurrence order).
pub fn select_all(schema_names: &[String]) -> Vec<String> {
    dedupe(schema_names)
}

/// `addVisibleSchemas`: the selection plus the names (a set: no repeats, selection first).
pub fn add_schemas(selection: &[String], names: &[String]) -> Vec<String> {
    let mut next = dedupe(selection);
    for name in names {
        if !next.contains(name) {
            next.push(name.clone());
        }
    }
    next
}

fn dedupe(names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    names.iter().filter(|name| seen.insert(name.as_str())).cloned().collect()
}

/// `resolveVisibleSchemaSaveAction`: what Save does with `selection` over `schema_names`, given the
/// connection's configured list for the database.
pub fn resolve_save_action(selection: &[String], schema_names: &[String], configured: Option<&[String]>) -> SaveAction {
    let selected: HashSet<&str> = selection.iter().map(String::as_str).collect();
    let in_order: Vec<String> = schema_names.iter().filter(|name| selected.contains(name.as_str())).cloned().collect();
    let normalized = normalize_selection(&in_order, schema_names);
    let available: HashSet<&str> = schema_names.iter().map(String::as_str).collect();
    if normalized.len() == available.len() {
        return if configured.is_some() { SaveAction::Clear } else { SaveAction::None };
    }
    if let Some(configured) = configured {
        let current = normalize_selection(configured, schema_names);
        let current: HashSet<&str> = current.iter().map(String::as_str).collect();
        if normalized.len() == current.len() && normalized.iter().all(|name| current.contains(name.as_str())) {
            return SaveAction::None;
        }
    }
    SaveAction::Set(normalized)
}
