//! The Dashboard's saved page state (`RedisDashboardTabUiState`, `RD:39-44`), kept at
//! `uiState.page["redis-dashboard"]["RedisDashboard"]` (`useTabUiState(.., "RedisDashboard")`).

use std::fmt;

use serde_json::{json, Map, Value};

use super::info::RESTORABLE_INTERVALS;
use crate::tabs::persist::sanitize_tab_page_ui_state;

/// The tab mode and the namespace of the saved state.
pub const PAGE_MODE: &str = "redis-dashboard";
pub const PAGE_NAMESPACE: &str = "RedisDashboard";

#[derive(Clone, PartialEq, Eq)]
pub struct DashboardUiState {
    pub selected_node_address: Option<String>,
    pub search_query: String,
    /// `None` until the first load decides (`collapsedSectionsInitialized`); a restored list, even an
    /// empty one, is kept.
    pub collapsed_sections: Option<Vec<String>>,
    pub auto_refresh_interval: u32,
}

impl Default for DashboardUiState {
    fn default() -> Self {
        DashboardUiState {
            selected_node_address: None,
            search_query: String::new(),
            collapsed_sections: None,
            auto_refresh_interval: 0,
        }
    }
}

/// Counts only: the node address, the search text and the section names stay out of logs.
impl fmt::Debug for DashboardUiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DashboardUiState")
            .field("has_node", &self.selected_node_address.is_some())
            .field("search_len", &self.search_query.chars().count())
            .field("collapsed", &self.collapsed_sections.as_ref().map(Vec::len))
            .field("auto_refresh_interval", &self.auto_refresh_interval)
            .finish()
    }
}

impl DashboardUiState {
    /// Reads the saved namespace as `useTabUiState` does (`sanitizeTabPageUiState`, then each field when
    /// it has the right type). An interval outside [`RESTORABLE_INTERVALS`] is 0.
    pub fn from_json(value: &Value) -> Self {
        let Some(Value::Object(map)) = sanitize_tab_page_ui_state(value) else { return Self::default() };
        let interval = map
            .get("autoRefreshInterval")
            .and_then(Value::as_f64)
            .and_then(|seconds| RESTORABLE_INTERVALS.iter().copied().find(|allowed| f64::from(*allowed) == seconds))
            .unwrap_or(0);
        DashboardUiState {
            selected_node_address: map
                .get("selectedNodeAddress")
                .and_then(Value::as_str)
                .filter(|address| !address.is_empty())
                .map(str::to_string),
            search_query: map.get("searchQuery").and_then(Value::as_str).unwrap_or_default().to_string(),
            collapsed_sections: map
                .get("collapsedSections")
                .and_then(Value::as_array)
                .map(|names| names.iter().filter_map(Value::as_str).map(str::to_string).collect()),
            auto_refresh_interval: interval,
        }
    }

    /// The `trackUiState` snapshot: `collapsedSections` is always an array (Vue spreads its Set).
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        if let Some(address) = &self.selected_node_address {
            map.insert("selectedNodeAddress".into(), json!(address));
        }
        map.insert("searchQuery".into(), json!(self.search_query));
        map.insert("collapsedSections".into(), json!(self.collapsed_sections.clone().unwrap_or_default()));
        map.insert("autoRefreshInterval".into(), json!(self.auto_refresh_interval));
        Value::Object(map)
    }
}
