//! Clicks and keys on the tree: the click policy (`lib/sidebar/treeNodeClick.ts`,
//! `TreeItem.vue:1425-1462`, `SidebarTreeRuntimeHost.vue:1049-1100, 1455-1505`) and the keyboard
//! (`SidebarTreeRuntimeHost.vue:1143-1195`, `ConnectionTree.vue:2322-2363`).
//!
//! The tree decides what a click means and reports the targets that belong to later phases as
//! [`SidebarEvent`]s; the workspace wires each one in its own phase.

use std::time::Duration;

use gpui_kit::component::input::Copy as CopyAction;
use gpui_kit::{App, ClickEvent, ClipboardItem, Context, KeyDownEvent, Modifiers, Window};

use super::row::can_show_expander_with;
use super::selection::{connection_action_targets, connection_edit_target, copy_text, is_group_label, SelectModifiers};
use super::tree::{SidebarEvent, SidebarTree};
use super::ViewSettings;
use crate::ddl::view_dialog::sidebar_node_supports_ddl_view;
use crate::i18n::t;
use crate::objects::sidebar::{delete_key_action, rename_key_action, ObjectAction};
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::actions::{
    self, activates_on_single_click, arrow_key, arrow_target, custom_type_details, double_click_action,
    handle_delete_shortcut, is_repeatable_navigation, matches_shortcut, opens_data_in_new_tab, row_action,
    should_run_row_action, supports_connection_database_browser, supports_object_browser_tree_node,
    type_search_next_query, ArrowResult, DoubleClickAction, KeyInput, RowAction,
};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::workspace::title_bar::Toast;

/// The sidebar shortcut defaults when no settings are installed (`shortcutRegistry.ts:569-599`).
fn shortcut(cx: &App, id: &str, fallback: &str) -> String {
    cx.try_global::<EditorSettingsView>().and_then(|view| view.shortcut(id)).unwrap_or_else(|| fallback.to_string())
}

fn is_mac(cx: &App) -> bool {
    cx.try_global::<EditorSettingsView>().map_or(Platform::current(), |view| view.platform()) == Platform::Mac
}

/// What a row's type and connection decide about its clicks (`canExpand`, `currentDatabaseType`,
/// `rawDatabaseType`, `canOpenObjectBrowser`, `canOpenConnectionDatabaseBrowser`).
struct ClickContext {
    can_expand: bool,
    effective_type: Option<String>,
    can_object_browser: bool,
    can_database_browser: bool,
}

impl SidebarTree {
    fn click_context(&self, node: &TreeNode) -> ClickContext {
        let config = node.connection_id.as_deref().and_then(|connection_id| self.config(connection_id));
        let effective_type =
            config.map(|config| crate::connections::rules::effective_database_type(config).to_string());
        let raw_type = config.map(|config| config.db_type.as_str());
        // RH:4541-4550: a PostgreSQL-family custom type expands only with members; otherwise the
        // chevron gate with the Xugu container flag alone (not the loaded-package flag).
        let can_expand = if node.node_type == NodeType::Type && custom_type_details(effective_type.as_deref()) {
            node.extra.get("hasMembers").and_then(|value| value.as_bool()) == Some(true)
        } else {
            let explicit = node.extra.get("xuguTypeMembersExpandable").and_then(|value| value.as_bool()) == Some(true);
            can_show_expander_with(node, explicit)
        };
        ClickContext {
            can_expand,
            effective_type,
            can_object_browser: supports_object_browser_tree_node(raw_type, &node.node_type),
            can_database_browser: node.node_type == NodeType::Connection
                && raw_type.is_some_and(supports_connection_database_browser),
        }
    }

    /// A row was clicked (`TreeItem.vue` `onClick` then, on the second click of a pair, the
    /// browser's `dblclick`): `click_count` counts consecutive clicks, 1 for a single click.
    pub fn row_clicked(&mut self, id: &str, modifiers: Modifiers, click_count: usize, cx: &mut Context<Self>) {
        let Some(node) = self.model.node(id).cloned() else { return };
        // `openDataInNewTab` (default `Alt`, modifier-only): a data row opens in a new tab. The
        // second click of a pair does nothing, and neither does the double click that follows.
        let shortcut_text = shortcut(cx, "openDataInNewTab", "Alt");
        let input = KeyInput::from(&modifiers);
        if opens_data_in_new_tab(&node.node_type, &input, &shortcut_text, is_mac(cx)) {
            if click_count > 1 {
                return;
            }
            self.select(id, SelectModifiers::default(), cx);
            cx.emit(SidebarEvent::OpenData { node, new_tab: true, preview: false });
            return;
        }
        let select_modifiers = SelectModifiers::from(modifiers);
        if select_modifiers.shift || select_modifiers.toggle {
            self.select(id, select_modifiers, cx);
        } else {
            self.select(id, SelectModifiers::default(), cx);
            let settings = ViewSettings::read(cx);
            // TI:1456: in double-activation mode a plain click only selects (except "load more").
            if activates_on_single_click(node.node_type.as_str(), settings.activation)
                || node.node_type == NodeType::LoadMore
            {
                self.run_row_click_action(&node, click_count, &settings, cx);
            }
        }
        if click_count == 2 {
            let settings = ViewSettings::read(cx);
            self.run_row_double_click(&node, &settings, cx);
        }
    }

    /// `runRowClickAction` (RH:1049-1100).
    fn run_row_click_action(
        &mut self,
        node: &TreeNode,
        click_count: usize,
        settings: &ViewSettings,
        cx: &mut Context<Self>,
    ) {
        match node.node_type.as_str() {
            // `loadMoreObjectGroupChildren` (RH:1051-1055): the next page; not on the second click.
            "load-more" => {
                if click_count <= 1 {
                    self.load_more(&node.id, cx);
                }
                return;
            }
            "object-browser" => {
                if click_count <= 1 {
                    cx.emit(SidebarEvent::OpenObjectBrowser { node: node.clone() });
                }
                return;
            }
            "event" | "group-events" => {
                cx.emit(SidebarEvent::OpenObjectBrowser { node: node.clone() });
                return;
            }
            _ => {}
        }
        let context = self.click_context(node);
        let action = row_action(
            &node.node_type,
            context.can_expand,
            settings.activation,
            context.effective_type.as_deref(),
            settings.browse_objects_on_database,
            context.can_object_browser,
        );
        let allow_repeated_toggle = is_group_label(&node.node_type) || is_repeatable_navigation(&node.node_type);
        if !should_run_row_action(action, click_count, allow_repeated_toggle) {
            return;
        }
        match action {
            RowAction::None => {}
            RowAction::OpenData => {
                cx.emit(SidebarEvent::OpenData { node: node.clone(), new_tab: false, preview: true })
            }
            RowAction::OpenObjectBrowser => cx.emit(SidebarEvent::OpenObjectBrowser { node: node.clone() }),
            RowAction::OpenObjectBrowserAndExpand => {
                cx.emit(SidebarEvent::OpenObjectBrowser { node: node.clone() });
                if !self.state.expanded.contains(&node.id) {
                    self.toggle(&node.id, cx);
                }
            }
            RowAction::OpenSource => cx.emit(SidebarEvent::OpenSource { node: node.clone() }),
            RowAction::OpenExtensionDetails => cx.emit(SidebarEvent::OpenExtensionDetails { node: node.clone() }),
            RowAction::OpenSavedSql => cx.emit(SidebarEvent::OpenSavedSql { node: node.clone() }),
            RowAction::OpenDocument => cx.emit(SidebarEvent::OpenDocument { node: node.clone() }),
            RowAction::Toggle => self.toggle(&node.id, cx),
        }
    }

    /// `onDoubleClick` (RH:1455-1488).
    fn run_row_double_click(&mut self, node: &TreeNode, settings: &ViewSettings, cx: &mut Context<Self>) {
        if matches!(node.node_type.as_str(), "event" | "group-events") {
            cx.emit(SidebarEvent::OpenObjectBrowser { node: node.clone() });
            return;
        }
        let context = self.click_context(node);
        let action = double_click_action(
            &node.node_type,
            context.can_object_browser,
            settings.activation,
            context.can_expand,
            context.effective_type.as_deref(),
            context.can_database_browser,
            settings.browse_objects_on_database,
        );
        match action {
            DoubleClickAction::None => {}
            DoubleClickAction::OpenDatabaseBrowser => cx.emit(SidebarEvent::OpenDatabaseBrowser {
                connection_id: node.connection_id.clone().unwrap_or_else(|| node.id.clone()),
            }),
            DoubleClickAction::OpenObjectBrowser => cx.emit(SidebarEvent::OpenObjectBrowser { node: node.clone() }),
            DoubleClickAction::OpenObjectBrowserAndExpand => {
                cx.emit(SidebarEvent::OpenObjectBrowser { node: node.clone() });
                if !self.state.expanded.contains(&node.id) {
                    self.toggle(&node.id, cx);
                }
            }
            DoubleClickAction::OpenData => {
                cx.emit(SidebarEvent::OpenData { node: node.clone(), new_tab: false, preview: false })
            }
            // `activateDataTableFromDoubleClick`: only a table with a database context; with no
            // open tabs to reuse it opens (`dataTableDoubleClickAction`).
            DoubleClickAction::ActivateData => {
                if node.connection_id.is_some() && node.database.is_some() {
                    cx.emit(SidebarEvent::OpenData { node: node.clone(), new_tab: false, preview: false });
                }
            }
            DoubleClickAction::OpenSource => cx.emit(SidebarEvent::OpenSource { node: node.clone() }),
            DoubleClickAction::OpenExtensionDetails => {
                cx.emit(SidebarEvent::OpenExtensionDetails { node: node.clone() })
            }
            DoubleClickAction::OpenSavedSql => cx.emit(SidebarEvent::OpenSavedSql { node: node.clone() }),
            DoubleClickAction::OpenDocument => cx.emit(SidebarEvent::OpenDocument { node: node.clone() }),
            DoubleClickAction::Toggle => self.toggle(&node.id, cx),
        }
    }

    /// The handler a row registers for `on_click`.
    pub(super) fn on_row_click(&mut self, id: &str, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !event.standard_click() {
            return;
        }
        window.focus(&self.focus, cx);
        self.row_clicked(id, event.modifiers(), event.click_count(), cx);
    }

    /// Whether the pointer is over the tree (`pointerInsideTree`): type-to-search needs it.
    pub fn set_pointer_inside(&mut self, inside: bool) {
        self.pointer_inside = inside;
    }

    /// The text typed onto the tree. The search bar (Task 7) shows and filters by it.
    pub fn type_search_query(&self) -> &str {
        &self.type_search
    }

    pub fn set_type_search_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.type_search = query.to_string();
        cx.notify();
    }

    // -------------------------------------------------------------------------- keyboard

    /// The tree's `on_key_down`: the row shortcuts (`onKeydown`, RH:1143-1195), Escape leaving
    /// multi-select (`AppSidebar.onSidebarKeydown`), and type-to-search (`onWindowKeydown`).
    pub(super) fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The rename input owns the keys: Escape cancels it (`@keydown.escape`), Enter commits it.
        if self.renaming.is_some() {
            if event.keystroke.key == "escape" {
                self.cancel_rename(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let input = KeyInput::from_keystroke(&event.keystroke);
        if self.handle_key(&input, cx) {
            cx.stop_propagation();
        }
    }

    /// Runs a key press; true when the tree handled it.
    pub fn handle_key(&mut self, input: &KeyInput, cx: &mut Context<Self>) -> bool {
        let mac = is_mac(cx);
        let plain = !input.meta && !input.ctrl && !input.alt && !input.shift;
        if self.multi_select_active && plain && input.key == "Escape" {
            self.exit_multi_select(cx);
            return true;
        }
        if let Some(active) = self.state.selected.clone() {
            if self.model.node(&active).is_some() && self.handle_row_key(&active, input, mac, cx) {
                return true;
            }
        }
        self.handle_type_search(input, mac, cx)
    }

    fn handle_row_key(&mut self, active: &str, input: &KeyInput, mac: bool, cx: &mut Context<Self>) -> bool {
        // RH:1146-1151: the paste shortcut is checked first, so a rebinding that collides with another
        // key pastes; with nothing to paste the key goes no further in the row handler.
        if matches_shortcut(input, &shortcut(cx, "pasteSidebarSelection", "Mod+V"), mac) {
            return self.request_paste(active, cx);
        }
        if matches_shortcut(input, &shortcut(cx, "editSidebarConnection", "Mod+E"), mac) {
            return self.request_edit_connection(active, cx);
        }
        if matches_shortcut(input, &shortcut(cx, "viewTableDdl", "Shift+Mod+D"), mac) {
            return self.request_view_ddl(active, cx);
        }
        if let Some(key) = arrow_key(input) {
            return self.arrow_navigate(active, key, cx);
        }
        let plain = !input.meta && !input.ctrl && !input.alt && !input.shift;
        if plain && input.key == "F2" {
            return self.request_rename(active, cx);
        }
        if matches_shortcut(input, "Mod+R", mac) || (plain && input.key == "F5") {
            return self.request_refresh(active, cx);
        }
        let Some(node) = self.model.node(active) else { return false };
        let effective = node
            .connection_id
            .as_deref()
            .and_then(|id| self.config(id))
            .map(|config| crate::connections::rules::effective_database_type(config));
        let hbase_table = node.node_type == NodeType::Table && effective == Some("hbase");
        let multi = self.state.selection.len() > 1 && self.state.selection.iter().any(|id| id == active);
        // HBase table deletion is a context-menu dialog of Task 9: not handled here.
        if handle_delete_shortcut(input, hbase_table, multi, || false, || self.request_delete(active, cx)) {
            return true;
        }
        if matches_shortcut(input, &shortcut(cx, "copySidebarSelection", "Mod+C"), mac) {
            self.copy_selected_names(cx);
            return true;
        }
        false
    }

    /// `openSidebarDdlForSelection` (`CT:2342`, `:2037-2042`) for the `viewTableDdl` shortcut: only a
    /// table, view or materialized view takes it; the workspace opens the dialog or the multi-table
    /// DDL tab (`openDdlForSelection`, `RH:2148-2165`).
    fn request_view_ddl(&mut self, active: &str, cx: &mut Context<Self>) -> bool {
        let Some(node) = self.model.node(active).filter(|node| sidebar_node_supports_ddl_view(node)) else {
            return false;
        };
        let node = node.clone();
        let selection: Vec<TreeNode> = self.selected_nodes().into_iter().cloned().collect();
        cx.emit(SidebarEvent::ObjectAction { action: ObjectAction::ViewDdl, node, selection });
        true
    }

    /// `requestEditSelectedConnection` (RH:1404-1409).
    fn request_edit_connection(&mut self, active: &str, cx: &mut Context<Self>) -> bool {
        let Some(node) = self.model.node(active) else { return false };
        let selected = self.selected_nodes();
        let Some(target) = connection_edit_target(node, &selected) else { return false };
        let connection_id = target.connection_id.clone().unwrap_or_default();
        cx.emit(SidebarEvent::EditConnection { connection_id });
        true
    }

    /// `handleSidebarTreeArrowKey` (RH:1205-1220).
    fn arrow_navigate(&mut self, active: &str, key: actions::ArrowKey, cx: &mut Context<Self>) -> bool {
        if self.rows.is_empty() {
            return false;
        }
        let database_type = self
            .model
            .node(active)
            .and_then(|node| node.connection_id.as_deref())
            .and_then(|id| self.config(id))
            .map(|config| crate::connections::rules::effective_database_type(config).to_string());
        // The rows come from the search projection while a filter is on, so its model and its
        // expansion decide (Vue reads `node.isExpanded` of the filtered node).
        let (model, state) = match &self.search.display {
            Some(display) => (&display.model, &display.state),
            None => (&self.model, &self.state),
        };
        // The table search rows are not tree nodes: the arrow keys skip them.
        let nav_rows: Vec<_> =
            self.rows.iter().filter(|row| super::table_search::control_parent(&row.id).is_none()).cloned().collect();
        match arrow_target(&nav_rows, model, state, active, key, database_type.as_deref()) {
            ArrowResult::None => false,
            ArrowResult::Expand(id) | ArrowResult::Collapse(id) => {
                self.toggle(&id, cx);
                true
            }
            ArrowResult::Select(id) => {
                self.select_from_keyboard(&id, cx);
                if let Some(index) = self.rows.iter().position(|row| row.id == id) {
                    self.scroll.scroll_to_item(index, gpui_kit::ScrollStrategy::Nearest);
                }
                true
            }
        }
    }

    /// `requestRenameSelectedNode` (RH:1343-1372): a connection, then a database or object rename
    /// (the workspace opens its dialog, P3.2), then a group, then a Queries file (both inline).
    fn request_rename(&mut self, active: &str, cx: &mut Context<Self>) -> bool {
        let Some(node) = self.model.node(active).cloned() else { return false };
        if self.state.selection.len() > 1 && self.state.selection.iter().any(|id| id == active) {
            return false;
        }
        if node.node_type == NodeType::Connection {
            cx.emit(SidebarEvent::RenameRequested { node_id: node.id.clone() });
            return true;
        }
        let selection: Vec<TreeNode> = self.selected_nodes().into_iter().cloned().collect();
        let config = node.connection_id.as_deref().and_then(|id| self.config(id));
        if let Some(action) = rename_key_action(&node, &selection, config) {
            cx.emit(SidebarEvent::ObjectAction { action, node, selection });
            return true;
        }
        let saved_sql_file = node.node_type.as_str() == "saved-sql-file" && node.extra.contains_key("savedSqlId");
        if !saved_sql_file && node.node_type != NodeType::ConnectionGroup {
            return false;
        }
        cx.emit(SidebarEvent::RenameRequested { node_id: node.id.clone() });
        true
    }

    /// `requestRefreshSelectedNode` (RH:1329-1341).
    fn request_refresh(&mut self, active: &str, cx: &mut Context<Self>) -> bool {
        let Some(node) = self.model.node(active) else { return false };
        let allowed = matches!(
            node.node_type,
            NodeType::Connection | NodeType::Database | NodeType::Schema | NodeType::Table | NodeType::View
        ) || (is_group_label(&node.node_type) && node.node_type != NodeType::GroupPartitions);
        if !allowed {
            return false;
        }
        self.refresh_selected(active, cx);
        true
    }

    /// `connectionStore.refreshTreeNode` for the selected row: an open row reloads, a closed one
    /// of a connected connection loads in place; the persisted tree cache is Task 4's. The row's
    /// metadata and DDL caches go first in every case, open or closed, connected or not
    /// (`invalidateMetadataCachesForNode`, `CS:6828`; review A1 / B3).
    pub(super) fn refresh_selected(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.state.expanded.contains(id) {
            // `refresh_node` invalidates first itself.
            return self.refresh_node(id, cx);
        }
        self.invalidate_node_metadata(id, cx);
        let connected = self
            .model
            .node(id)
            .and_then(|node| node.connection_id.as_deref())
            .is_some_and(|connection_id| self.state.connected.contains(connection_id));
        if connected && !self.state.connecting.contains(id) {
            self.state.loaded.remove(id);
            self.reload_closed(id, cx);
        }
    }

    /// `requestDeleteSelectedNode` (RH:1411-1453): a Queries file, connections, groups, then the
    /// object, database and schema drops the workspace runs (`delete_key_action`, P3.2).
    fn request_delete(&mut self, active: &str, cx: &mut Context<Self>) -> bool {
        let Some(node) = self.model.node(active) else { return false };
        if node.node_type.as_str() == "saved-sql-file" {
            return self.request_delete_saved_sql(active, cx);
        }
        let selected = self.selected_nodes();
        match node.node_type {
            NodeType::Connection => {
                let ids: Vec<String> = connection_action_targets(node, &selected)
                    .iter()
                    .filter_map(|target| target.connection_id.clone())
                    .collect();
                if ids.is_empty() {
                    return false;
                }
                cx.emit(SidebarEvent::DeleteConnections { connection_ids: ids });
                true
            }
            NodeType::ConnectionGroup => {
                let all_groups = selected.len() > 1
                    && selected.iter().any(|target| target.id == node.id)
                    && selected.iter().all(|target| target.node_type == NodeType::ConnectionGroup);
                let ids: Vec<String> = if all_groups {
                    selected.iter().map(|target| target.id.clone()).collect()
                } else {
                    vec![node.id.clone()]
                };
                cx.emit(SidebarEvent::DeleteGroups { group_ids: ids });
                true
            }
            _ => {
                let node = node.clone();
                let selection: Vec<TreeNode> = selected.into_iter().cloned().collect();
                let config = node.connection_id.as_deref().and_then(|id| self.config(id));
                let Some(action) = delete_key_action(&node, &selection, config) else { return false };
                cx.emit(SidebarEvent::ObjectAction { action, node, selection });
                true
            }
        }
    }

    /// `copySelectedNames` (RH:2300-2339) for Mod+C and the Edit menu's Copy, in Vue's order:
    /// connection targets first (`RH:2303-2315`, [`Self::copy_selection`] empties the slot, R16), then
    /// saved SQL files (`RH:2316`), otherwise [`Self::copy_selection`] fills the slot with the tables.
    pub(super) fn copy_selected_names(&mut self, cx: &mut Context<Self>) {
        let copies_connections =
            self.state.selected.as_deref().and_then(|id| self.model.node(id)).is_some_and(|active| {
                let selected = self.selected_nodes();
                let nodes = if selected.len() > 1 && selected.iter().any(|node| node.id == active.id) {
                    selected
                } else {
                    vec![active]
                };
                !connection_action_targets(active, &nodes).is_empty()
            });
        if copies_connections || !self.copy_saved_sql(cx) {
            self.copy_selection(true, cx);
        }
    }

    /// `copySelectedNames` (RH:2300-2339): the selected connections as one name per line, else the
    /// table names joined by `sidebarCopyTableNameSeparator`. With `fill_tree_clipboard` (Copy Table,
    /// Mod+C) the tree clipboard follows the copy (`updateTreeClipboardForNodes`, R9): the tables fill
    /// it, any other row empties it. Copy Name (`copyName`, RH:2182) passes `false` and leaves it alone.
    pub fn copy_selection(&mut self, fill_tree_clipboard: bool, cx: &mut Context<Self>) {
        let Some(active_id) = self.state.selected.clone() else { return };
        let Some(active) = self.model.node(&active_id) else { return };
        let selected = self.selected_nodes();
        let nodes: Vec<&TreeNode> = if selected.len() > 1 && selected.iter().any(|node| node.id == active.id) {
            selected.clone()
        } else {
            vec![active]
        };
        let connections = connection_action_targets(active, &nodes);
        let copies_connections = !connections.is_empty();
        let text = if connections.is_empty() {
            copy_text(active, &selected, ViewSettings::read(cx).copy_separator)
        } else {
            connections.iter().map(|node| actions::copy_name(node)).collect::<Vec<_>>().join("\n")
        };
        let nodes: Vec<TreeNode> = nodes.into_iter().cloned().collect();
        if fill_tree_clipboard {
            if copies_connections {
                // `copyConnectionsToTreeClipboard` takes the slot (RH:2305); pasting connections is not
                // ported (R16), so the slot only empties.
                self.tree_clipboard = None;
            } else {
                self.update_tree_clipboard_for_nodes(&nodes, cx);
            }
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        Toast::show(t(cx, "connection.copied"), Duration::from_millis(2000), cx);
    }

    /// `requestPasteTreeClipboard` (RH:1285-1327) for Mod+V on `active`: a saved SQL copy pastes its
    /// files; a table copy from this row's context asks the workspace for Paste Table. A table copy
    /// from another context is a transfer: the tree emits `OpenDataTransfer` with the hand-off prefill and
    /// runs nothing (P3.9 Task 8). Whether the key was handled.
    fn request_paste(&mut self, active: &str, cx: &mut Context<Self>) -> bool {
        if matches!(self.tree_clipboard, Some(super::tree::TreeClipboard::SavedSql(_))) {
            return self.paste_saved_sql(cx);
        }
        let Some(node) = self.model.node(active).cloned() else { return false };
        let effective = node
            .connection_id
            .as_deref()
            .and_then(|id| self.config(id))
            .map(crate::connections::rules::effective_database_type);
        if effective == Some("victoriametrics") {
            return false;
        }
        if !matches!(self.tree_clipboard, Some(super::tree::TreeClipboard::Tables { .. })) {
            return false;
        }
        let paste = self.table_paste_menu(&node, cx);
        if paste.can_transfer {
            // `if (canTransferTreeClipboardToCurrentNode()) return openTransferFromTreeClipboard()` (RH:1314).
            return match self.transfer_prefill_from_clipboard(&node, cx) {
                Some(prefill) => {
                    cx.emit(SidebarEvent::OpenDataTransfer(prefill));
                    true
                }
                None => false,
            };
        }
        if !paste.can_paste {
            return false;
        }
        let selection: Vec<TreeNode> = self.selected_nodes().into_iter().cloned().collect();
        cx.emit(SidebarEvent::ObjectAction { action: ObjectAction::PasteTable, node, selection });
        true
    }

    /// Type-to-search (`onWindowKeydown`, CT:2351-2363): while the pointer is over the tree a
    /// printable key extends the query; the cancel shortcut clears it.
    fn handle_type_search(&mut self, input: &KeyInput, mac: bool, cx: &mut Context<Self>) -> bool {
        if !self.pointer_inside {
            return false;
        }
        // `isCancelSearchShortcut(event)` is called without the settings (CT:2352): always Escape.
        if matches_shortcut(input, "Escape", mac) {
            if self.type_search.is_empty() {
                return false;
            }
            self.type_search.clear();
            cx.notify();
            return true;
        }
        let Some(next) = type_search_next_query(&self.type_search, input) else { return false };
        self.type_search = next;
        cx.notify();
        true
    }

    /// The `Copy` action (Edit menu, or a platform that routes Cmd+C as an action) while the tree
    /// has focus copies the selected names, as Mod+C does.
    pub(super) fn on_copy_action(&mut self, _: &CopyAction, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selected_names(cx);
    }
}
