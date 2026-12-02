//! The connection tree view (`components/sidebar/ConnectionTree.vue` template :2497-2712 and
//! `TreeItem.vue` rows): [`SidebarTree`] owns the model, the per-row state and the loads, and
//! draws the flattened rows through a virtualised list.
//!
//! - `tree`: the entity (state, connect / disconnect / expand, events, the list and sticky header);
//! - `row`: one row (`TI:1506-1690`) and the pure paint rules (selected, tint, hover);
//! - `backend`: the connect / disconnect / load seam (the app's, or a test's).

mod backend;
mod dialogs;
mod drag;
mod filters_dialogs;
mod groups;
mod input;
mod menu_actions;
mod mutations;
mod query_open;
mod reference_drag;
mod rename;
mod row;
mod saved_sql;
mod search_row;
mod selection;
mod table_search;
mod tree;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_groups;
#[cfg(test)]
mod tests_menu;
#[cfg(test)]
mod tests_mongo;
#[cfg(test)]
mod tests_redis;
#[cfg(test)]
mod tests_search;
#[cfg(test)]
mod tests_swr;

use std::collections::HashSet;

use gpui_kit::App;
use serde_json::Value;

use crate::settings::editor::{editor_defaults, EditorSettingsView};
use crate::sidebar::actions::Activation;

pub use backend::{DefaultEdit, DefaultOutcome, LoadMode, ServicesBackend, SidebarBackend, SwrLoad};
pub use filters_dialogs::{SecretCopyConfirm, TableNameFilterDialog, VisibleSchemasDialog};
pub use reference_drag::ReferenceDragChip;
pub use row::{can_show_expander, parse_connection_color, row_height, row_paint, RowPaint, RowPaintInput};
pub use selection::{
    connection_action_targets, copy_text, is_connection_node, is_group_label, ConnectionCheckbox, SelectModifiers,
};
pub use tree::{SidebarEvent, SidebarTree, TreeClipboard};

/// `sidebarObjectInfoMode` (settingsStore.ts:1296-1302).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectInfoMode {
    CommentInline,
    CommentAligned,
    CommentRight,
    Size,
    Hidden,
}

impl ObjectInfoMode {
    fn parse(value: Option<&str>) -> ObjectInfoMode {
        match value {
            Some("comment-aligned") => ObjectInfoMode::CommentAligned,
            Some("comment-right") => ObjectInfoMode::CommentRight,
            Some("size") => ObjectInfoMode::Size,
            Some("hidden") => ObjectInfoMode::Hidden,
            _ => ObjectInfoMode::CommentInline,
        }
    }

    /// `sidebarObjectInfoMode.startsWith("comment-")` (TI:849-852).
    pub fn shows_comments(self) -> bool {
        matches!(self, ObjectInfoMode::CommentInline | ObjectInfoMode::CommentAligned | ObjectInfoMode::CommentRight)
    }
}

/// The sidebar settings the tree reads, each normalised as `normalizeEditorSettings` does.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewSettings {
    /// `sidebarIndent` (rounded, 4..=32, default 16).
    pub indent: f32,
    /// `sidebarFontSize` (rounded, 9..=24, default 14).
    pub font_size: f32,
    /// `sidebarShowTooltips` (default true).
    pub show_tooltips: bool,
    pub info_mode: ObjectInfoMode,
    /// `sidebarShowConnectionNotes` (default false).
    pub show_connection_notes: bool,
    /// `sidebarHiddenTablePrefixes`, longest first.
    pub hidden_table_prefixes: Vec<String>,
    /// `sidebarActivation` (default `single`).
    pub activation: Activation,
    /// `sidebarBrowseObjectsOnDatabaseActivation` (default false).
    pub browse_objects_on_database: bool,
    /// `sidebarCopyTableNameSeparator` as its text (`COLUMN_NAME_COPY_SEPARATOR_VALUES`).
    pub copy_separator: &'static str,
    /// `sidebarCopyTableNameIncludeSchema` (default false).
    pub copy_include_schema: bool,
    /// `sidebarConnectionSortMode` (default `manual`): a name sort turns drag reordering into "move into group only".
    pub connection_sort_mode: crate::sidebar::layout::ConnectionSortMode,
}

impl Default for ViewSettings {
    fn default() -> Self {
        ViewSettings {
            indent: super::tables::SIDEBAR_INDENT_DEFAULT,
            font_size: super::tables::SIDEBAR_FONT_SIZE_DEFAULT,
            show_tooltips: true,
            info_mode: ObjectInfoMode::CommentInline,
            show_connection_notes: false,
            hidden_table_prefixes: Vec::new(),
            activation: Activation::Single,
            browse_objects_on_database: false,
            copy_separator: ",",
            copy_include_schema: false,
            connection_sort_mode: crate::sidebar::layout::ConnectionSortMode::Manual,
        }
    }
}

/// `COLUMN_NAME_COPY_SEPARATOR_VALUES` (dataGridColumnNameCopy.ts:7-12); an unknown value is `comma`
/// (`normalizeSidebarCopyTableNameSeparator`).
fn copy_separator_text(value: Option<&str>) -> &'static str {
    match value {
        Some("tab") => "\t",
        Some("newline") => "\n",
        Some("comma-newline") => ",\n",
        _ => ",",
    }
}

impl ViewSettings {
    /// From the `EditorSettingsView` global; the Vue defaults without one.
    pub fn read(cx: &App) -> ViewSettings {
        match cx.try_global::<EditorSettingsView>() {
            Some(view) => ViewSettings::from_lookup(|key| view.get(key)),
            None => ViewSettings::from_lookup(|key| editor_defaults().get(key)),
        }
    }

    fn from_lookup<'a>(get: impl Fn(&str) -> Option<&'a Value>) -> ViewSettings {
        let defaults = ViewSettings::default();
        let number = |key: &str, min: f64, max: f64, fallback: f32| match get(key).and_then(Value::as_f64) {
            Some(value) if value.is_finite() => (value + 0.5).floor().clamp(min, max) as f32,
            _ => fallback,
        };
        ViewSettings {
            indent: number("sidebarIndent", 4., 32., defaults.indent),
            font_size: number("sidebarFontSize", 9., 24., defaults.font_size),
            // `settings.sidebarShowTooltips ?? true`.
            show_tooltips: match get("sidebarShowTooltips") {
                None | Some(Value::Null) => true,
                Some(value) => js_truthy(value),
            },
            info_mode: ObjectInfoMode::parse(get("sidebarObjectInfoMode").and_then(Value::as_str)),
            show_connection_notes: get("sidebarShowConnectionNotes").is_some_and(js_truthy),
            hidden_table_prefixes: hidden_prefixes(get("sidebarHiddenTablePrefixes")),
            activation: Activation::parse(get("sidebarActivation").and_then(Value::as_str)),
            browse_objects_on_database: match get("sidebarBrowseObjectsOnDatabaseActivation") {
                Some(Value::Bool(flag)) => *flag,
                _ => defaults.browse_objects_on_database,
            },
            copy_separator: copy_separator_text(get("sidebarCopyTableNameSeparator").and_then(Value::as_str)),
            copy_include_schema: get("sidebarCopyTableNameIncludeSchema") == Some(&Value::Bool(true)),
            connection_sort_mode: crate::sidebar::layout::ConnectionSortMode::from_setting(
                get("sidebarConnectionSortMode").and_then(Value::as_str).unwrap_or("manual"),
            ),
        }
    }
}

/// `normalizeSidebarHiddenTablePrefixes` (sidebarTableNameDisplay.ts:1-14): a string splits on
/// line breaks, an array keeps its strings; trimmed, empty and repeated entries dropped, longest first.
fn hidden_prefixes(value: Option<&Value>) -> Vec<String> {
    let raw: Vec<String> = match value {
        Some(Value::String(text)) => text.split('\n').map(|line| line.trim_end_matches('\r').to_string()).collect(),
        Some(Value::Array(items)) => items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut prefixes: Vec<String> = raw
        .into_iter()
        .map(|prefix| crate::connections::js::trim(&prefix).to_string())
        .filter(|prefix| !prefix.is_empty() && seen.insert(prefix.clone()))
        .collect();
    // JS `sort` is stable; `length` counts UTF-16 units.
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.encode_utf16().count()));
    prefixes
}

/// `sidebarDisplayTableName` (sidebarTableNameDisplay.ts:16-19): a name that starts with a hidden
/// prefix (and is longer than it) shows as `...<rest>`.
pub fn display_table_name(name: &str, prefixes: &[String]) -> String {
    let mut sorted: Vec<&String> = prefixes.iter().collect();
    sorted.sort_by_key(|prefix| std::cmp::Reverse(prefix.encode_utf16().count()));
    match sorted.into_iter().find(|prefix| name.starts_with(prefix.as_str()) && name.len() > prefix.len()) {
        Some(prefix) => format!("...{}", &name[prefix.len()..]),
        None => name.to_string(),
    }
}

/// JS truthiness of a settings value.
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
