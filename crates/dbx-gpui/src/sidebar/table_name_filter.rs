//! Table-name filters of the sidebar folders ("Filters…" in a folder's menu).
//!
//! Mirrors `stores/connectionStore.ts` (`normalizeTableNameFilter` :221, `tableNameFilterIsEmpty`
//! :229, `loadSidebarTableNameFilters` :233, `tableNameFilterScopeKey` :1919,
//! `setSidebarTableNameFilter` :1965, `removeSidebarTableNameFiltersForConnections` :1977) and
//! `ConnectionTree.vue` `patternsFromDraft` :2136, `tableNameFilterScopeForNode` :2125.
//!
//! The include / exclude matching (`LIKE` patterns, case-insensitive) runs in dbx-core
//! (`schema::table_name_filter_matches`); the loader passes [`TableNameFilter::to_core`] to
//! `list_tables_core` / `list_objects_core`. Vue keeps the map in `localStorage`
//! (`dbx-sidebar-table-name-filters`); GPUI keeps it in the app-state table under the same key
//! ([`STORAGE_KEY`]). `tests/connection_transfer.rs` replays the fixture's `tableNameFilter` cases.

use std::collections::HashMap;

use serde_json::{json, Value};

use super::cache::schema_cache_key;
use super::node::TreeNode;
use crate::connections::js;

/// `SIDEBAR_TABLE_NAME_FILTERS_STORAGE_KEY`.
pub const STORAGE_KEY: &str = "dbx-sidebar-table-name-filters";

/// `TableNameFilter`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableNameFilter {
    pub include_patterns: Vec<String>,
    pub exclude_patterns: Vec<String>,
}

impl TableNameFilter {
    /// `tableNameFilterIsEmpty`.
    pub fn is_empty(&self) -> bool {
        self.include_patterns.is_empty() && self.exclude_patterns.is_empty()
    }

    /// `normalizeTableNameFilter` over a JSON value: each list keeps its strings trimmed and
    /// non-empty; anything that is not an array reads as empty.
    pub fn normalize(value: &Value) -> TableNameFilter {
        let patterns = |key: &str| -> Vec<String> {
            match value.get(key) {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| item.as_str().map(|text| js::trim(text).to_string()).unwrap_or_default())
                    .filter(|pattern| !pattern.is_empty())
                    .collect(),
                _ => Vec::new(),
            }
        };
        TableNameFilter { include_patterns: patterns("includePatterns"), exclude_patterns: patterns("excludePatterns") }
    }

    /// `{includePatterns, excludePatterns}`.
    pub fn to_value(&self) -> Value {
        json!({ "includePatterns": self.include_patterns, "excludePatterns": self.exclude_patterns })
    }

    /// The filter dbx-core's listing functions take; `None` for an empty one.
    pub fn to_core(&self) -> Option<dbx_core::schema::TableNameFilter> {
        (!self.is_empty()).then(|| dbx_core::schema::TableNameFilter {
            include_patterns: self.include_patterns.clone(),
            exclude_patterns: self.exclude_patterns.clone(),
        })
    }
}

/// `patternsFromDraft`: one pattern per line, trimmed, blanks dropped.
pub fn patterns_from_draft(value: &str) -> Vec<String> {
    value.split('\n').map(|line| js::trim(line).to_string()).filter(|pattern| !pattern.is_empty()).collect()
}

/// The parts of `tableNameFilterScopeKey`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeParts<'a> {
    pub connection_id: Option<&'a str>,
    pub database: Option<&'a str>,
    pub schema: Option<&'a str>,
    pub node_kind: Option<&'a str>,
    pub catalog: Option<&'a str>,
}

/// `tableNameFilterScopeKey`: `schemaCacheKey(connectionId, catalog, database, schema, nodeKind)`,
/// the kind defaulting to `group-tables`.
pub fn scope_key(parts: &ScopeParts) -> String {
    let kind = parts.node_kind.filter(|kind| !kind.is_empty()).unwrap_or("group-tables");
    schema_cache_key(&[
        parts.connection_id.unwrap_or(""),
        parts.catalog.unwrap_or(""),
        parts.database.unwrap_or(""),
        parts.schema.unwrap_or(""),
        kind,
    ])
}

/// `tableNameFilterScopeForNode`: `None` unless the node has a connection and a database.
pub fn scope_key_for_node(node: &TreeNode) -> Option<String> {
    let connection_id = node.connection_id.as_deref().filter(|id| !id.is_empty())?;
    let database = node.database.as_deref()?;
    Some(scope_key(&ScopeParts {
        connection_id: Some(connection_id),
        database: Some(database),
        schema: node.schema.as_deref(),
        node_kind: Some(node.node_type.as_str()),
        catalog: node.catalog.as_deref(),
    }))
}

/// `sidebarTableNameFilters`: the non-empty filters by scope key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableNameFilters(pub HashMap<String, TableNameFilter>);

impl TableNameFilters {
    /// `loadSidebarTableNameFilters`: anything that is not an object is empty; empty filters are
    /// dropped.
    pub fn from_value(value: Option<&Value>) -> TableNameFilters {
        let Some(Value::Object(map)) = value else { return TableNameFilters::default() };
        TableNameFilters(
            map.iter()
                .map(|(key, value)| (key.clone(), TableNameFilter::normalize(value)))
                .filter(|(_, filter)| !filter.is_empty())
                .collect(),
        )
    }

    pub fn to_value(&self) -> Value {
        Value::Object(self.0.iter().map(|(key, filter)| (key.clone(), filter.to_value())).collect())
    }

    pub fn get(&self, key: &str) -> Option<&TableNameFilter> {
        self.0.get(key)
    }

    /// `activeTableNameFilterForScope`: the filter when it is not empty.
    pub fn active(&self, key: &str) -> Option<&TableNameFilter> {
        self.0.get(key).filter(|filter| !filter.is_empty())
    }

    /// `setSidebarTableNameFilter`: normalized; an empty filter deletes the entry.
    pub fn set(&mut self, key: &str, filter: TableNameFilter) {
        if filter.is_empty() {
            self.0.remove(key);
        } else {
            self.0.insert(key.to_string(), filter);
        }
    }

    /// `removeSidebarTableNameFiltersForConnections`: the keys that start with an encoded
    /// connection id and a colon. Returns whether anything was removed.
    pub fn remove_for_connections(&mut self, connection_ids: &[String]) -> bool {
        let prefixes: Vec<String> =
            connection_ids.iter().map(|id| format!("{}:", js::encode_uri_component(id))).collect();
        let before = self.0.len();
        self.0.retain(|key, _| !prefixes.iter().any(|prefix| key.starts_with(prefix)));
        self.0.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_one_pattern_per_line() {
        assert_eq!(patterns_from_draft(" a* \r\n\r\n b? "), ["a*", "b?"]);
        assert!(patterns_from_draft("").is_empty());
    }

    #[test]
    fn deleting_a_connection_drops_its_scopes_only() {
        let mut filters = TableNameFilters::default();
        let mine = scope_key(&ScopeParts { connection_id: Some("c:x"), database: Some("d"), ..ScopeParts::default() });
        let other = scope_key(&ScopeParts { connection_id: Some("c"), database: Some("d"), ..ScopeParts::default() });
        let filter = TableNameFilter { include_patterns: vec!["a%".into()], exclude_patterns: vec![] };
        filters.set(&mine, filter.clone());
        filters.set(&other, filter);
        assert!(filters.remove_for_connections(&["c:x".to_string()]));
        assert!(filters.get(&mine).is_none() && filters.get(&other).is_some());
        assert!(!filters.remove_for_connections(&["nope".to_string()]));
    }
}
