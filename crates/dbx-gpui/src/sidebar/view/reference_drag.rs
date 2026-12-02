//! Dragging a table, view, database or column row into the SQL editor (`TreeItem.vue`
//! `tableReferenceDragPayload` :1243-1290 and the drag feedback chip,
//! `lib/editor/tableReferenceDragFeedback.ts`).
//!
//! The row carries a [`TableReferencePayload`] as its GPUI drag value; the editor's drop target
//! (`editor/table_drop.rs`) inserts the quoted reference. GPUI starts a drag 2 px after the press
//! (Vue 5 px, `TABLE_REFERENCE_DRAG_THRESHOLD`); a connection or group row keeps its own reorder
//! drag.

use gpui_kit::{div, prelude::*, Context, IntoElement, Render, SharedString, Window};

use super::tree::SidebarTree;
use crate::i18n::t_args;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::table_reference_drag::{can_drag, payload_for_node, separator_text, TableReferencePayload};
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// `columnNameForSidebarDrag`: the column's own name (its `meta.name`), else the label without the
/// trailing ` (type)`.
fn column_name_for_drag(node: &TreeNode) -> String {
    if let Some(name) =
        node.meta.as_ref().and_then(|meta| meta.get("name")).and_then(|name| name.as_str()).filter(|n| !n.is_empty())
    {
        return name.to_string();
    }
    // `label.replace(/\s+\([^()]*\)$/, "")`.
    let label = node.label.as_str();
    if let Some(open) = label.rfind(" (") {
        let tail = &label[open..];
        if tail.ends_with(')') && !tail[2..tail.len() - 1].contains(['(', ')']) {
            return label[..open].trim_end().to_string();
        }
    }
    label.to_string()
}

/// `sameColumnTableContext`.
fn same_column_table(first: &TreeNode, node: &TreeNode) -> bool {
    node.node_type == NodeType::Column
        && node.connection_id.as_deref().is_some_and(|id| !id.is_empty())
        && node.database.is_some()
        && node.connection_id == first.connection_id
        && node.database == first.database
        && node.schema.as_deref().unwrap_or("") == first.schema.as_deref().unwrap_or("")
        && node.table_name.as_deref().is_some_and(|name| !name.is_empty())
        && node.table_name == first.table_name
}

/// `resolveSidebarColumnDragNames`: the dragged column, or every selected column of its table when
/// it is part of a multi-selection.
fn column_drag_names(active: &TreeNode, selected: &[&TreeNode]) -> Vec<String> {
    let multi = active.node_type == NodeType::Column
        && active.table_name.as_deref().is_some_and(|name| !name.is_empty())
        && selected.len() > 1
        && selected.iter().any(|node| node.id == active.id);
    let targets: Vec<&TreeNode> = if multi {
        let same: Vec<&TreeNode> = selected.iter().copied().filter(|node| same_column_table(active, node)).collect();
        if same.len() > 1 {
            same
        } else {
            vec![active]
        }
    } else {
        vec![active]
    };
    targets.into_iter().map(column_name_for_drag).filter(|name| !name.is_empty()).collect()
}

impl SidebarTree {
    /// `tableReferenceDragPayload` for `node`: `None` when the row cannot be dragged.
    pub fn reference_drag_payload(&self, node: &TreeNode, cx: &gpui_kit::App) -> Option<TableReferencePayload> {
        if !can_drag(node) {
            return None;
        }
        let config = node.connection_id.as_deref().and_then(|id| self.config(id));
        let db_type = config.and_then(|config| {
            serde_json::from_value(serde_json::Value::String(
                crate::connections::rules::effective_database_type(config).to_string(),
            ))
            .ok()
        });
        let driver_profile = config.and_then(|config| config.driver_profile.as_deref());
        let (separator, include_schema) = match cx.try_global::<EditorSettingsView>() {
            Some(view) => (
                view.get("sidebarCopyTableNameSeparator")
                    .and_then(|value| value.as_str())
                    .filter(|name| separator_text(name).is_some())
                    .unwrap_or("comma")
                    .to_string(),
                view.get("sidebarCopyTableNameIncludeSchema") == Some(&serde_json::Value::Bool(true)),
            ),
            None => ("comma".to_string(), false),
        };
        let selected = self.selected_nodes();
        let columns = column_drag_names(node, &selected);
        let tables: Vec<(Option<String>, String)> = super::selection::table_copy_targets(node, &selected)
            .into_iter()
            .map(|target| (target.schema.clone(), target.label.clone()))
            .collect();
        payload_for_node(node, db_type, driver_profile, &separator, include_schema, &columns, &tables)
    }
}

/// The chip that follows the pointer (`beginTableReferenceDragFeedback`): `max-w-72 truncate
/// rounded-md border border-border bg-popover px-2 py-1 font-mono text-xs leading-4 shadow-lg`.
pub struct ReferenceDragChip {
    label: SharedString,
}

impl ReferenceDragChip {
    pub fn new(payload: &TableReferencePayload, cx: &gpui_kit::App) -> ReferenceDragChip {
        let label = payload.chip_label(|names, count| {
            t_args(cx, "grid.columnDragChipMany", &[("names", names), ("count", &count.to_string())]).to_string()
        });
        ReferenceDragChip { label: label.into() }
    }

    pub fn label(&self) -> &str {
        &self.label
    }
}

impl Render for ReferenceDragChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        div()
            .debug_selector(|| "sidebar-reference-drag-chip".into())
            .max_w(ds(288.))
            .truncate()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .px(ds(8.))
            .py(ds(4.))
            .font_family("Menlo")
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(theme.popover_foreground)
            .shadow_lg()
            .child(self.label.clone())
    }
}
