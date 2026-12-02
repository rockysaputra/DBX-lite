//! Selection and connection multi-select (`TreeItem.vue:640-770`, `AppSidebar.vue:62-148`,
//! `lib/sidebar/sidebarTreeSelection.ts`, `lib/sidebar/sidebarConnectionMultiSelect.ts`).
//!
//! A click selects one row; Shift extends a range from the anchor and Cmd / Ctrl toggles a row
//! (database, schema and folder rows cannot join a multi-selection). The hover checkbox of a
//! connection row, and the tri-state box of a group row, switch on the connection multi-select
//! (`connectionMultiSelectActive`), which swaps the sidebar header.

use std::collections::HashSet;

use gpui_kit::{Context, Modifiers};

use super::tree::SidebarTree;
use crate::sidebar::actions::KeyInput;
use crate::sidebar::model::FlatRow;
use crate::sidebar::node::{NodeType, TreeNode};

/// How a click changes the selection: Shift extends a range, Cmd / Ctrl toggles one row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectModifiers {
    pub shift: bool,
    pub toggle: bool,
}

impl From<Modifiers> for SelectModifiers {
    fn from(modifiers: Modifiers) -> Self {
        // `event.metaKey || event.ctrlKey` (TI:1449).
        SelectModifiers { shift: modifiers.shift, toggle: modifiers.platform || modifiers.control }
    }
}

impl From<&Modifiers> for KeyInput {
    fn from(modifiers: &Modifiers) -> Self {
        KeyInput {
            key: String::new(),
            ctrl: modifiers.control,
            meta: modifiers.platform,
            alt: modifiers.alt,
            shift: modifiers.shift,
            composing: false,
        }
    }
}

/// The state of a hover checkbox: a connection is `None` or `All`; a group is `Partial` when only
/// some of its connections are selected (the `Minus` glyph).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionCheckbox {
    None,
    Partial,
    All,
}

/// `supportsSidebarModifierSelection` (sidebarTreeSelection.ts:13-15).
pub fn supports_modifier_selection(t: &NodeType) -> bool {
    !matches!(t, NodeType::Database | NodeType::Schema) && !t.as_str().starts_with("group-")
}

/// `groupTypes` (RH:680-703): the folder rows whose label is an i18n key.
pub fn is_group_label(t: &NodeType) -> bool {
    matches!(
        t.as_str(),
        "group-columns"
            | "group-indexes"
            | "group-fkeys"
            | "group-triggers"
            | "group-events"
            | "group-constraints"
            | "group-table-partitions"
            | "group-table-subpartitions"
            | "group-tables"
            | "group-views"
            | "group-materialized-views"
            | "group-procedures"
            | "group-functions"
            | "group-sequences"
            | "group-synonyms"
            | "group-jobs"
            | "group-packages"
            | "group-types"
            | "group-partitions"
            | "group-extensions"
            | "group-tablespaces"
            | "group-datafiles"
    )
}

/// The result of ticking a connection checkbox (`ConnectionMultiSelection`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiSelection {
    pub connection_ids: Vec<String>,
    pub active_connection_id: Option<String>,
    pub anchor_connection_id: Option<String>,
    pub active: bool,
}

/// `emptyConnectionMultiSelection`.
pub fn empty_multi_selection() -> MultiSelection {
    MultiSelection { connection_ids: Vec::new(), active_connection_id: None, anchor_connection_id: None, active: false }
}

/// `connectionMultiSelectionAfterToggle` (sidebarConnectionMultiSelect.ts:43-55): ticking adds to
/// the current selection while multi-select is on, and starts a new one when it is off.
pub fn multi_selection_after_toggle(current: &[String], active: bool, connection_id: &str) -> MultiSelection {
    let mut ids: Vec<String> = if active { current.to_vec() } else { Vec::new() };
    match ids.iter().position(|id| id == connection_id) {
        Some(position) => {
            ids.remove(position);
        }
        None => ids.push(connection_id.to_string()),
    }
    let active_connection_id =
        if ids.iter().any(|id| id == connection_id) { Some(connection_id.to_string()) } else { ids.first().cloned() };
    MultiSelection {
        active: !ids.is_empty(),
        connection_ids: ids,
        active_connection_id,
        anchor_connection_id: Some(connection_id.to_string()),
    }
}

/// `selectedConnectionActionTargets` (sidebarConnectionSelection.ts:15-22).
pub fn connection_action_targets<'a>(active: &'a TreeNode, selected: &[&'a TreeNode]) -> Vec<&'a TreeNode> {
    if !is_connection_node(active) {
        return Vec::new();
    }
    let contains = selected.iter().any(|node| node.id == active.id);
    if selected.len() > 1 && contains && selected.iter().all(|node| is_connection_node(node)) {
        return selected.to_vec();
    }
    vec![active]
}

/// `isConnectionNode`.
pub fn is_connection_node(node: &TreeNode) -> bool {
    node.node_type == NodeType::Connection && node.connection_id.as_deref().is_some_and(|id| !id.is_empty())
}

/// `selectedConnectionEditTarget` (sidebarConnectionSelection.ts:48-53).
pub fn connection_edit_target<'a>(active: &'a TreeNode, selected: &[&TreeNode]) -> Option<&'a TreeNode> {
    if !is_connection_node(active) {
        return None;
    }
    let contains = selected.iter().any(|node| node.id == active.id);
    if selected.len() > 1 && contains {
        return None;
    }
    Some(active)
}

fn is_table_copy_target(node: &TreeNode) -> bool {
    matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView)
        && node.connection_id.as_deref().is_some_and(|id| !id.is_empty())
        && node.database.as_deref().is_some_and(|database| !database.is_empty())
}

/// `resolveSidebarTableCopyTargets` (sidebarTableNameCopy.ts:23-33).
pub(super) fn table_copy_targets<'a>(active: &'a TreeNode, selected: &[&'a TreeNode]) -> Vec<&'a TreeNode> {
    if !is_table_copy_target(active) {
        return Vec::new();
    }
    if selected.len() <= 1 || !selected.iter().any(|node| node.id == active.id) {
        return vec![active];
    }
    let targets: Vec<&TreeNode> = selected.iter().copied().filter(|node| is_table_copy_target(node)).collect();
    if targets.len() <= 1 {
        return vec![active];
    }
    let first = targets[0];
    let same_scope = targets.iter().all(|node| {
        node.connection_id == first.connection_id
            && node.database == first.database
            && node.catalog.as_deref().unwrap_or_default() == first.catalog.as_deref().unwrap_or_default()
    });
    if same_scope {
        targets
    } else {
        vec![active]
    }
}

/// `formatSidebarTableCopyText` (sidebarTableNameCopy.ts:78-85) with
/// `sidebarCopyTableNameSeparator` as `separator`. Every branch joins `copyNameForTreeNode` with
/// the separator; `sidebarCopyTableNameIncludeSchema` (quoted, schema-qualified names) is not
/// ported yet and copies the plain names (parity-gaps.md).
pub fn copy_text(active: &TreeNode, selected: &[&TreeNode], separator: &str) -> String {
    let targets = table_copy_targets(active, selected);
    let names: Vec<String> = if !targets.is_empty() && targets.len() > 1 {
        targets.iter().map(|node| crate::sidebar::actions::copy_name(node)).collect()
    } else if selected.len() > 1 && selected.iter().any(|node| node.id == active.id) {
        selected.iter().map(|node| crate::sidebar::actions::copy_name(node)).collect()
    } else {
        vec![crate::sidebar::actions::copy_name(active)]
    };
    names.join(separator)
}

/// `treeSelectionRangeIdsByIndex` (sidebarTreeSelection.ts:55-60) over the visible rows.
fn range_ids(rows: &[FlatRow], current: usize, anchor: usize) -> Vec<String> {
    let (start, end) = (anchor.min(current), anchor.max(current));
    rows[start..=end].iter().map(|row| row.id.clone()).collect()
}

impl SidebarTree {
    /// The selected row ids, in selection order.
    pub fn selected_ids(&self) -> &[String] {
        &self.state.selection
    }

    /// `connectionStore.connectionMultiSelectActive`.
    pub fn multi_select_active(&self) -> bool {
        self.multi_select_active
    }

    fn connection_ids(&self) -> HashSet<&str> {
        self.configs.iter().map(|config| config.id.as_str()).collect()
    }

    fn group_ids(&self) -> HashSet<String> {
        fn walk(nodes: &[TreeNode], out: &mut HashSet<String>) {
            for node in nodes {
                if node.node_type == NodeType::ConnectionGroup {
                    out.insert(node.id.clone());
                    walk(node.children.as_deref().unwrap_or_default(), out);
                }
            }
        }
        let mut out = HashSet::new();
        walk(self.model.roots(), &mut out);
        out
    }

    /// `selectedConnectionIds` (AS:64): the selected connections while multi-select is on.
    pub fn selected_connection_ids(&self) -> Vec<String> {
        if !self.multi_select_active {
            return Vec::new();
        }
        let ids = self.connection_ids();
        self.state.selection.iter().filter(|id| ids.contains(id.as_str())).cloned().collect()
    }

    /// `showConnectionMultiSelectToolbar` (AS:66).
    pub fn shows_multi_select_header(&self) -> bool {
        self.multi_select_active && !self.selected_connection_ids().is_empty()
    }

    /// `allConnectionsSelected` (AS:67).
    pub fn all_connections_selected(&self) -> bool {
        !self.configs.is_empty() && self.selected_connection_ids().len() == self.configs.len()
    }

    /// `isConnectionGroupMultiSelectActive` (TI:732-736).
    fn group_multi_select_active(&self) -> bool {
        self.multi_select_active
            && self.state.selection.first().is_some_and(|first| self.group_ids().contains(first.as_str()))
    }

    /// `isConnectionMultiSelectActive` (TI:738-740).
    pub fn connection_multi_select_active(&self) -> bool {
        self.multi_select_active && !self.group_multi_select_active()
    }

    /// Whether a group row's checkbox shows without hover (TI:1680).
    pub fn group_checkbox_pinned(&self, group_id: &str) -> bool {
        self.connection_multi_select_active()
            || self.group_multi_select_active()
            || self.group_checkbox(group_id) != ConnectionCheckbox::None
    }

    /// The tri-state of a connection row's checkbox (`isConnectionSelectionChecked`, TI:727-730).
    pub fn connection_checkbox(&self, id: &str) -> ConnectionCheckbox {
        let checked = self.connection_multi_select_active()
            && self.model.node(id).is_some_and(|node| node.node_type == NodeType::Connection)
            && self.state.selection.iter().any(|selected| selected == id);
        if checked {
            ConnectionCheckbox::All
        } else {
            ConnectionCheckbox::None
        }
    }

    /// The connections under a group, at any depth (`connectionIdsUnderGroup`).
    fn connections_under(&self, group_id: &str) -> Vec<String> {
        fn walk(nodes: &[TreeNode], out: &mut Vec<String>) {
            for node in nodes {
                match node.node_type {
                    NodeType::Connection => out.push(node.id.clone()),
                    NodeType::ConnectionGroup => walk(node.children.as_deref().unwrap_or_default(), out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        if let Some(group) = self.model.node(group_id) {
            walk(group.children.as_deref().unwrap_or_default(), &mut out);
        }
        out
    }

    /// The tri-state of a group row's checkbox (`connectionGroupSelectionState`, TI:761-769).
    pub fn group_checkbox(&self, id: &str) -> ConnectionCheckbox {
        let connections = self.connections_under(id);
        if connections.is_empty() {
            return ConnectionCheckbox::None;
        }
        let selected = connections.iter().filter(|connection| self.state.selection.contains(connection)).count();
        match selected {
            0 => ConnectionCheckbox::None,
            n if n == connections.len() => ConnectionCheckbox::All,
            _ => ConnectionCheckbox::Partial,
        }
    }

    /// `selectedTreeNodesInVisibleOrder` (sidebarTreeSelection.ts:23-27).
    pub(super) fn selected_nodes(&self) -> Vec<&TreeNode> {
        let selected: HashSet<&str> = self.state.selection.iter().map(String::as_str).collect();
        if selected.is_empty() {
            return Vec::new();
        }
        self.rows
            .iter()
            .filter(|row| selected.contains(row.id.as_str()))
            .filter_map(|row| self.model.node(&row.id))
            .collect()
    }

    /// `selectSingleTreeNode` (TI:647-657): the row becomes the only selection and leaves multi-select.
    fn select_single(&mut self, id: &str, cx: &mut Context<Self>) {
        self.multi_select_active = false;
        self.state.selected = Some(id.to_string());
        self.state.selection = vec![id.to_string()];
        self.state.anchor = Some(id.to_string());
        cx.notify();
    }

    /// `applyTreeNodeSelection` (sidebarConnectionMultiSelect.ts:69-76): mixed selections stay
    /// regular tree selections, because type-specific bulk actions must never consume another kind.
    fn apply_tree_selection(&mut self, ids: Vec<String>, active: &str, anchor: &str, cx: &mut Context<Self>) {
        let connections = self.connection_ids();
        let groups = self.group_ids();
        let only_connections = ids.iter().all(|id| connections.contains(id.as_str()));
        let only_groups = ids.iter().all(|id| groups.contains(id));
        self.multi_select_active = !ids.is_empty() && (only_connections || only_groups);
        self.state.selection = ids;
        self.state.selected = Some(active.to_string());
        self.state.anchor = Some(anchor.to_string());
        cx.notify();
    }

    /// `filterSidebarModifierSelectionIds` over the visible rows.
    fn selectable_visible(&self, ids: Vec<String>) -> Vec<String> {
        let selectable: HashSet<&str> = self
            .rows
            .iter()
            .filter(|row| self.model.node(&row.id).is_some_and(|node| supports_modifier_selection(&node.node_type)))
            .map(|row| row.id.as_str())
            .collect();
        ids.into_iter().filter(|id| selectable.contains(id.as_str())).collect()
    }

    /// `toggleTreeNodeSelection` (TI:659-678).
    fn select_toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        let supported = self.model.node(id).is_some_and(|node| supports_modifier_selection(&node.node_type));
        if !supported {
            return self.select_single(id, cx);
        }
        let mut ids = self.state.selection.clone();
        match ids.iter().position(|selected| selected == id) {
            Some(position) => {
                ids.remove(position);
            }
            None => ids.push(id.to_string()),
        }
        let filtered = self.selectable_visible(ids);
        let ids = if filtered.is_empty() { vec![id.to_string()] } else { filtered };
        self.apply_tree_selection(ids, id, id, cx);
    }

    /// `selectTreeNodeRange` (TI:680-720).
    fn select_range(&mut self, id: &str, cx: &mut Context<Self>) {
        let supported = self.model.node(id).is_some_and(|node| supports_modifier_selection(&node.node_type));
        if !supported {
            return self.select_single(id, cx);
        }
        let anchor =
            self.state.anchor.clone().or_else(|| self.state.selected.clone()).unwrap_or_else(|| id.to_string());
        let current_index = self.rows.iter().position(|row| row.id == id);
        let anchor_index = self.rows.iter().position(|row| row.id == anchor);
        match (current_index, anchor_index) {
            (Some(current), Some(anchor_at)) => {
                let ids = self.selectable_visible(range_ids(&self.rows, current, anchor_at));
                self.apply_tree_selection(ids, id, &anchor, cx);
            }
            _ => self.select_single(id, cx),
        }
    }

    /// A row was clicked with these modifiers (`TreeItem.vue` `onClick`, after the data-tab
    /// shortcut): Shift extends the range, Cmd / Ctrl toggles, a plain click selects one row.
    pub fn select(&mut self, id: &str, modifiers: SelectModifiers, cx: &mut Context<Self>) {
        if self.model.node(id).is_none() {
            return;
        }
        if modifiers.shift {
            self.select_range(id, cx);
        } else if modifiers.toggle {
            self.select_toggle(id, cx);
        } else {
            self.select_single(id, cx);
        }
    }

    /// `selectedTreeNodeIds = [id]` from the keyboard (`handleSidebarTreeArrowKey`).
    pub(super) fn select_from_keyboard(&mut self, id: &str, cx: &mut Context<Self>) {
        self.select_single(id, cx);
    }

    /// `clearSidebarSelection` (CT:1515-1523): a click on the blank area of the tree.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.state.selected.is_none() && self.state.selection.is_empty() && !self.multi_select_active {
            return;
        }
        self.multi_select_active = false;
        self.state.selected = None;
        self.state.selection.clear();
        self.state.anchor = None;
        cx.notify();
    }

    /// `clearConnectionMultiSelection` (AS:121-123): the Exit button and the Escape key.
    pub fn exit_multi_select(&mut self, cx: &mut Context<Self>) {
        self.apply_multi_selection(empty_multi_selection(), cx);
    }

    pub(super) fn apply_multi_selection(&mut self, selection: MultiSelection, cx: &mut Context<Self>) {
        self.move_menu_open = false;
        self.state.selection = selection.connection_ids;
        self.state.selected = selection.active_connection_id;
        self.state.anchor = selection.anchor_connection_id;
        self.multi_select_active = selection.active;
        cx.notify();
    }

    /// `toggleConnectionMultiSelection` (TI:742-752): the hover checkbox of a connection row.
    pub fn toggle_connection_checkbox(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        let connections = self.connection_ids();
        let current: Vec<String> =
            self.state.selection.iter().filter(|id| connections.contains(id.as_str())).cloned().collect();
        let next = multi_selection_after_toggle(&current, self.multi_select_active, connection_id);
        self.apply_multi_selection(next, cx);
    }

    /// `toggleConnectionGroupMultiSelection` (TI:770-802): selects or releases every connection
    /// under the group, keeping the others already ticked. Selecting opens the group and the
    /// sub-groups that hold connections, so the selected rows stay visible.
    pub fn toggle_group_checkbox(&mut self, group_id: &str, cx: &mut Context<Self>) {
        let under = self.connections_under(group_id);
        if under.is_empty() {
            return;
        }
        let mut next: Vec<String> = if self.connection_multi_select_active() {
            let connections = self.connection_ids();
            self.state.selection.iter().filter(|id| connections.contains(id.as_str())).cloned().collect()
        } else {
            Vec::new()
        };
        if under.iter().all(|id| next.contains(id)) {
            next.retain(|id| !under.contains(id));
        } else {
            for id in &under {
                if !next.contains(id) {
                    next.push(id.clone());
                }
            }
            self.expand_connection_bearing_groups(group_id, cx);
        }
        let first = next.first().cloned();
        self.apply_multi_selection(
            MultiSelection {
                active: !next.is_empty(),
                connection_ids: next,
                active_connection_id: first.clone(),
                anchor_connection_id: first,
            },
            cx,
        );
        self.changed(cx);
    }

    /// `expandConnectionGroups(connectionBearingGroupIdsUnder(layout, id))`: the group and every
    /// sub-group that holds a connection open. The layout's `collapsed` flag is saved by Task 8.
    fn expand_connection_bearing_groups(&mut self, group_id: &str, cx: &mut Context<Self>) {
        fn walk(node: &TreeNode, open: &mut Vec<String>) -> bool {
            let mut bears = false;
            for child in node.children.as_deref().unwrap_or_default() {
                match child.node_type {
                    NodeType::Connection => bears = true,
                    NodeType::ConnectionGroup => bears |= walk(child, open),
                    _ => {}
                }
            }
            if bears && node.node_type == NodeType::ConnectionGroup {
                open.push(node.id.clone());
            }
            bears
        }
        let mut open = Vec::new();
        if let Some(group) = self.model.node(group_id) {
            walk(group, &mut open);
        }
        // `expandGroupsOp` through `updateLayoutAndRebuild`: the flags are saved with the layout.
        self.edit_layout(cx, |layout| layout.expand_groups(&open));
    }

    /// `toggleAllConnectionsSelected` (AS:137-148): the header's Select all / Deselect all.
    pub fn toggle_all_connections(&mut self, cx: &mut Context<Self>) {
        if self.all_connections_selected() {
            return self.exit_multi_select(cx);
        }
        let ids: Vec<String> = self.configs.iter().map(|config| config.id.clone()).collect();
        let first = ids.first().cloned();
        self.apply_multi_selection(
            MultiSelection {
                active: !ids.is_empty(),
                connection_ids: ids,
                active_connection_id: first.clone(),
                anchor_connection_id: first,
            },
            cx,
        );
    }
}
