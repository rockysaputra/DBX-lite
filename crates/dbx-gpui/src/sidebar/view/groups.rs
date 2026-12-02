//! Groups, layout edits and pins on the tree (`connectionStore.ts` `updateLayoutAndRebuild`
//! :8448, `persistSidebarLayoutDebounced` :8398, `removeConnectionGroups` :8454,
//! `toggleTreeNodePin` :3160, `reorderPinnedTreeNodes` :3228; `AppSidebar.vue:93-175`;
//! `useSidebarConnectionMutationRuntime.ts:371-447`).
//!
//! Every layout change goes through [`SidebarTree::edit_layout`]: the typed layout is edited, the
//! tree is rebuilt from it and the saved copy follows 300 ms later (last write wins), through
//! `ConnectionRepository::save_layout`. The pin list saves at once, in call order.

use std::time::Duration;

use gpui_kit::{Context, Task, Window};

use super::selection::MultiSelection;
use super::tree::{SidebarEvent, SidebarTree};
use crate::connection_dialog::footer::merge_connection_settings;
use crate::i18n::t;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::layout::{DropPosition, GroupDestinationRow, SidebarLayout};
use crate::sidebar::node::TreeNode;
use crate::sidebar::pins::{normalize_pinned, order_pinned_with, pin_key, reorder_pinned};
use crate::sidebar::tables;

/// `setTimeout(..., 300)` of `persistSidebarLayoutDebounced`.
pub const LAYOUT_SAVE_DEBOUNCE: Duration = Duration::from_millis(300);

impl SidebarTree {
    /// `isFixedPriorityTreeNode`: the connection's default database or schema stays above the pins.
    pub(super) fn is_fixed_priority(&self, node: &TreeNode) -> bool {
        let config = node.connection_id.as_deref().and_then(|id| self.config(id));
        self.is_default_database(node, config) || self.is_default_schema(node, config)
    }

    fn saved_connection_ids(&self) -> Vec<String> {
        self.configs.iter().map(|config| config.id.clone()).collect()
    }

    /// The layout as the store holds it: parsed and reconciled with the saved connections.
    pub(super) fn current_layout(&self) -> SidebarLayout {
        SidebarLayout::from_value(self.layout.as_ref()).reconcile(&self.saved_connection_ids())
    }

    /// `sidebarLayout.value = next; rebuildTreeNodes(); persistSidebarLayoutDebounced()`.
    pub(super) fn apply_layout(&mut self, layout: SidebarLayout, cx: &mut Context<Self>) {
        self.layout = Some(layout.to_value());
        self.layout_dirty = true;
        self.rebuild_roots(cx);
        self.persist_layout_debounced(cx);
    }

    /// Runs `edit` on the current layout and applies the result when it changed anything
    /// (`if (layout !== sidebarLayout.value) updateLayoutAndRebuild(layout)`).
    pub(super) fn edit_layout(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut SidebarLayout)) -> bool {
        let before = self.current_layout();
        let mut after = before.clone();
        edit(&mut after);
        if after == before {
            return false;
        }
        self.apply_layout(after, cx);
        true
    }

    /// `persistSidebarLayoutDebounced`: the last of a burst of edits saves, 300 ms after it.
    pub(super) fn persist_layout_debounced(&mut self, cx: &mut Context<Self>) {
        self.layout_generation += 1;
        let generation = self.layout_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LAYOUT_SAVE_DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.layout_generation == generation {
                    this.flush_layout(generation, cx);
                }
            });
        })
        .detach();
    }

    /// `api.saveSidebarLayout(sidebarLayout.value)`; a failure is ignored, as in Vue
    /// (`.catch(() => {})`). The host hears about the saved layout once it is on disk.
    fn flush_layout(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.clone() else { return };
        let save = self.backend.save_layout(layout.clone());
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                if this.layout_generation == generation {
                    this.layout_dirty = false;
                }
                match result {
                    Ok(()) => cx.emit(SidebarEvent::LayoutChanged { layout }),
                    Err(error) => eprintln!("DBX_GPUI sidebar-layout-save-failed {error}"),
                }
            });
        })
        .detach();
    }

    /// Whether a layout edit is waiting to be saved or is being saved. A reload of the saved
    /// connections arriving meanwhile keeps the tree's own layout.
    pub fn layout_unsaved(&self) -> bool {
        self.layout_dirty
    }

    // ----------------------------------------------------------------------------- groups

    /// `createNewGroup` (CT:1525) / `newSubgroup` (`parent`): a group named
    /// `connectionGroup.newGroupDefault` at the end of `parent` (or of the top level), selected
    /// and scrolled to, with its name in the inline rename input. Returns its id.
    pub fn create_group(&mut self, parent: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> String {
        let name = t(cx, "connectionGroup.newGroupDefault").to_string();
        // `startRenamingCreatedGroup` (CT:1530-1542): a filtered list would hide the new group, so
        // the search, its scope filters and "connected only" are cleared first.
        if self.is_root_list_partial() {
            self.clear_query(window, cx);
            self.clear_scopes(cx);
            if self.show_connected_only() {
                self.toggle_connected_only(cx);
            }
        }
        let mut created = String::new();
        self.edit_layout(cx, |layout| {
            created = layout.create_group(&name, parent.as_deref(), &mut || uuid::Uuid::new_v4().to_string());
        });
        self.state.selected = Some(created.clone());
        if let Some(index) = self.rows.iter().position(|row| row.id == created) {
            self.scroll.scroll_to_item(index, gpui_kit::ScrollStrategy::Nearest);
        }
        self.start_rename(&created, window, cx);
        created
    }

    /// `renameConnectionGroup`.
    pub(super) fn rename_group(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        self.edit_layout(cx, |layout| layout.rename_group(id, name));
    }

    /// `toggleConnectionGroupCollapsed`: the group's `collapsed` flag flips and saves; its row
    /// follows the flag again after the rebuild.
    pub(super) fn toggle_group(&mut self, id: &str, cx: &mut Context<Self>) {
        self.edit_layout(cx, |layout| layout.toggle_group_collapsed(id));
    }

    /// The groups a connection can move to, in tree order (`connectionGroupDestinationRows`).
    pub fn group_destinations(&self) -> Vec<GroupDestinationRow> {
        self.current_layout().group_destination_rows()
    }

    /// `moveToGroup` / `moveSelectedConnectionsToGroup`: each saved connection in `ids` goes to
    /// the end of `group` (the top level for `None`); the moved ones leave the multi-selection.
    pub fn move_to_group(&mut self, ids: Vec<String>, group: Option<String>, cx: &mut Context<Self>) {
        let saved = self.saved_connection_ids();
        let ids: Vec<String> = ids.into_iter().filter(|id| saved.contains(id)).collect();
        if ids.is_empty() {
            return;
        }
        self.edit_layout(cx, |layout| layout.move_connections_to_group(&ids, group.as_deref()));
        for id in &ids {
            self.release_from_multi_select(id, cx);
        }
    }

    /// `createGroupAndMoveConnection` / `confirmCreateSelectedGroup`: a new top-level group named
    /// `name` (trimmed) takes `ids`. False when the name is blank or no saved connection is given.
    pub fn move_to_new_group(&mut self, name: &str, ids: Vec<String>, cx: &mut Context<Self>) -> bool {
        let name = crate::connections::js::trim(name).to_string();
        let saved = self.saved_connection_ids();
        let ids: Vec<String> = ids.into_iter().filter(|id| saved.contains(id)).collect();
        if name.is_empty() || ids.is_empty() {
            return false;
        }
        self.edit_layout(cx, |layout| {
            let group = layout.create_group(&name, None, &mut || uuid::Uuid::new_v4().to_string());
            layout.move_connections_to_group(&ids, Some(&group));
        });
        for id in &ids {
            self.release_from_multi_select(id, cx);
        }
        true
    }

    /// `releaseConnectionFromMultiSelection` (sidebarConnectionMultiSelect.ts:78-90).
    fn release_from_multi_select(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.multi_select_active || !self.state.selection.iter().any(|selected| selected == id) {
            return;
        }
        let connection_ids: Vec<String> =
            self.state.selection.iter().filter(|selected| *selected != id).cloned().collect();
        let active = self
            .state
            .selected
            .clone()
            .filter(|active| connection_ids.contains(active))
            .or_else(|| connection_ids.first().cloned());
        let anchor =
            self.state.anchor.clone().filter(|anchor| connection_ids.contains(anchor)).or_else(|| active.clone());
        self.apply_multi_selection(
            MultiSelection {
                active: !connection_ids.is_empty(),
                connection_ids,
                active_connection_id: active,
                anchor_connection_id: anchor,
            },
            cx,
        );
    }

    /// The drop of a row drag (TI:1155-1166): a grabbed row that is part of a multi-selection moves
    /// with it, otherwise alone (`reorderSidebarEntries`).
    pub fn drop(&mut self, dragged: &str, target: &str, position: DropPosition, cx: &mut Context<Self>) {
        let selection = &self.state.selection;
        let dragged_ids: Vec<String> = if selection.len() > 1 && selection.iter().any(|id| id == dragged) {
            selection.clone()
        } else {
            vec![dragged.to_string()]
        };
        let preserve_same_group_order = self.move_to_group_only(cx);
        self.edit_layout(cx, |layout| {
            layout.reorder_entries(&dragged_ids, target, position, preserve_same_group_order)
        });
    }

    /// `removeConnectionGroups` (CS:8454-8500): the groups leave the layout and their children move
    /// up to the group's place, or, with `delete_connections`, the connections inside go too
    /// (`service::delete_connections`: Keychain accounts and timeout ids included). The layout is
    /// saved before the connections are removed. Resolves to the deleted connection ids.
    pub fn delete_groups(
        &mut self,
        group_ids: Vec<String>,
        delete_connections: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<String>, String>> {
        let mut unique: Vec<String> = Vec::new();
        for id in group_ids {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        let before = self.current_layout();
        let mut after = before.clone();
        let mut connection_ids = after.delete_groups(&unique, delete_connections);
        let saved = self.saved_connection_ids();
        connection_ids.retain(|id| saved.contains(id));
        if after == before && connection_ids.is_empty() {
            return Task::ready(Ok(Vec::new()));
        }

        // Pins and selection of the removed groups go (CS:8480-8491).
        let remaining: Vec<&str> = after.groups.iter().map(|group| group.id.as_str()).collect();
        let removed: Vec<String> = before
            .groups
            .iter()
            .filter(|group| !remaining.contains(&group.id.as_str()))
            .map(|group| group.id.clone())
            .collect();
        if !removed.is_empty() {
            let kept: Vec<String> = self.pinned.iter().filter(|pin| !removed.contains(pin)).cloned().collect();
            if kept.len() != self.pinned.len() {
                self.set_pinned(kept, cx);
            }
            self.state.selection.retain(|id| !removed.contains(id));
            if self.state.selected.as_ref().is_some_and(|id| removed.contains(id)) {
                self.state.selected = None;
            }
            if self.state.anchor.as_ref().is_some_and(|id| removed.contains(id)) {
                self.state.anchor = None;
            }
            if self.state.selection.is_empty() {
                self.multi_select_active = false;
            }
        }
        // The connections go from the tree now (`applyConnectionRemoval`); their rows must not
        // come back through the reconcile.
        self.configs.retain(|config| !connection_ids.contains(&config.id));
        for id in &connection_ids {
            self.state.connected.remove(id);
            self.state.connecting.remove(id);
            self.state.errors.remove(id);
            self.state.selection.retain(|selected| selected != id);
        }
        if self.active_connection.as_ref().is_some_and(|id| connection_ids.contains(id)) {
            self.active_connection = None;
        }

        self.layout = Some(after.to_value());
        self.layout_dirty = true;
        // This save carries the latest layout: a debounced one still waiting is superseded.
        self.layout_generation += 1;
        let generation = self.layout_generation;
        self.rebuild_roots(cx);

        let layout = after.to_value();
        let deleted = connection_ids.clone();
        let save = self.backend.save_layout(layout.clone());
        let base = cx.try_global::<EditorSettingsView>().cloned();
        let delete =
            (!connection_ids.is_empty()).then(|| self.backend.delete_connections(connection_ids.clone(), base.clone()));
        cx.spawn(async move |this, cx| {
            let outcome: Result<Option<EditorSettingsView>, String> = async {
                save.await?;
                match delete {
                    Some(delete) => delete.await,
                    None => Ok(None),
                }
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                if this.layout_generation == generation {
                    this.layout_dirty = false;
                }
                if let (Ok(Some(pruned)), Some(base)) = (&outcome, &base) {
                    merge_connection_settings(base, pruned, cx);
                }
                // A failed save leaves the tree ahead of the disk: the host reloads what is stored.
                cx.emit(if outcome.is_ok() {
                    SidebarEvent::LayoutChanged { layout }
                } else {
                    SidebarEvent::ConnectionsChanged
                });
                if !connection_ids.is_empty() {
                    if outcome.is_ok() {
                        // `applyConnectionRemoval` (`CS:3413`, reached through
                        // `removeConnectionGroups(.., true)`, `CS:8466-8467`):
                        // `invalidateObjectDdlCache({ connectionId })` per removed id (review A2).
                        for id in &connection_ids {
                            crate::ddl::invalidate_object_metadata(
                                crate::ddl::cache::MetadataMatch::connection(id),
                                cx,
                            )
                            .detach();
                        }
                    }
                    cx.emit(SidebarEvent::ConnectionsChanged);
                }
            });
            outcome.map(|_| deleted)
        })
    }

    // ------------------------------------------------------------------------------- pins

    /// `toggleTreeNodePin`: a pinnable row is pinned (last among the pins) or unpinned; the legacy
    /// bare id goes either way. The list saves at once.
    pub fn toggle_pin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(node) = self.model.node(id) else { return };
        if !tables::is_pinnable(&node.node_type) {
            return;
        }
        let key = pin_key(node);
        let was_pinned = self.pinned.contains(&key) || self.pinned.contains(&node.id);
        let mut next: Vec<String> =
            self.pinned.iter().filter(|pin| **pin != node.id && **pin != key).cloned().collect();
        if !was_pinned {
            next.push(key);
        }
        self.set_pinned(normalize_pinned(&next), cx);
    }

    /// `reorderPinnedTreeNodes`: the dragged pin moves before or after the target pin.
    pub(super) fn reorder_pinned_nodes(
        &mut self,
        dragged_key: &str,
        target_key: &str,
        position: DropPosition,
        cx: &mut Context<Self>,
    ) {
        if position == DropPosition::Inside {
            return;
        }
        let next = reorder_pinned(&self.pinned, dragged_key, target_key, position);
        if next != self.pinned {
            self.set_pinned(next, cx);
        }
    }

    /// `setPinnedTreeNodeOrder` + `persistPinnedTreeNodeIds` + `syncPinnedTreeState`.
    pub(super) fn set_pinned(&mut self, pinned: Vec<String>, cx: &mut Context<Self>) {
        self.pinned_set = pinned.iter().cloned().collect();
        self.pinned = pinned;
        self.pins_in_flight += 1;
        let save = self.backend.save_pinned(self.pinned.clone());
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, _| {
                this.pins_in_flight = this.pins_in_flight.saturating_sub(1);
                if let Err(error) = result {
                    eprintln!("DBX_GPUI pinned-tree-nodes-save-failed {error}");
                }
            });
        })
        .detach();
        self.rebuild_roots(cx);
        self.repin_loaded(cx);
    }

    /// Whether a pin list save is in flight. A reload arriving meanwhile keeps the tree's pins.
    pub fn pins_unsaved(&self) -> bool {
        self.pins_in_flight > 0
    }

    /// Puts every loaded sibling list back in its natural order and then in pinned-first order,
    /// and refreshes each row's `pinned` flag (`syncPinnedTreeState`).
    fn repin_loaded(&mut self, cx: &mut Context<Self>) {
        fn collect(nodes: &[TreeNode], out: &mut Vec<String>) {
            for node in nodes {
                if node.node_type == crate::sidebar::node::NodeType::ConnectionGroup {
                    collect(node.children.as_deref().unwrap_or_default(), out);
                } else if node.node_type == crate::sidebar::node::NodeType::Connection {
                    out.push(node.id.clone());
                }
            }
        }
        let mut connections = Vec::new();
        collect(self.model.roots(), &mut connections);
        for id in connections {
            let Some(children) = self.model.take_children(&id) else { continue };
            if children.is_empty() {
                self.model.set_children(&id, children);
                continue;
            }
            let repinned = self.pin_siblings(&id, children);
            self.model.set_children(&id, repinned);
        }
        self.changed(cx);
    }

    /// Records the natural order of a freshly loaded list and applies the pins to it and to the
    /// rows below it (`syncPinnedTreeNodeStateInPlace`).
    pub(super) fn pin_loaded(&mut self, parent: &str, children: Vec<TreeNode>) -> Vec<TreeNode> {
        fn record(natural: &mut std::collections::HashMap<String, Vec<String>>, parent: &str, children: &[TreeNode]) {
            natural.insert(parent.to_string(), children.iter().map(|child| child.id.clone()).collect());
            for child in children {
                if let Some(grandchildren) = child.children.as_deref() {
                    record(natural, &child.id, grandchildren);
                }
            }
        }
        record(&mut self.natural_order, parent, &children);
        self.pin_siblings(parent, children)
    }

    /// One sibling list in natural order, flagged and ordered by the pins; the rows below follow.
    fn pin_siblings(&self, parent: &str, mut children: Vec<TreeNode>) -> Vec<TreeNode> {
        if let Some(order) = self.natural_order.get(parent) {
            let index: std::collections::HashMap<&str, usize> =
                order.iter().enumerate().map(|(at, id)| (id.as_str(), at)).collect();
            children.sort_by_cached_key(|child| index.get(child.id.as_str()).copied().unwrap_or(usize::MAX));
        }
        let children: Vec<TreeNode> = children
            .into_iter()
            .map(|mut child| {
                child.pinned = Some(self.pinned_set.contains(&pin_key(&child)) || self.pinned_set.contains(&child.id));
                if let Some(grandchildren) = child.children.take() {
                    child.children = Some(self.pin_siblings(&child.id, grandchildren));
                }
                child
            })
            .collect();
        order_pinned_with(children, &self.pinned, &|node| self.is_fixed_priority(node))
    }
}

// -------------------------------------------------------------------------- header menu

impl SidebarTree {
    /// Where the header's "Move to Group" button was last painted.
    pub fn move_menu_anchor(&self) -> std::rc::Rc<std::cell::Cell<gpui_kit::Bounds<gpui_kit::Pixels>>> {
        self.move_menu_anchor.clone()
    }

    /// The header's "Move to Group" menu is open.
    pub fn move_menu_open(&self) -> bool {
        self.move_menu_open
    }

    pub fn toggle_move_menu(&mut self, cx: &mut Context<Self>) {
        self.move_menu_open = !self.move_menu_open;
        cx.notify();
    }

    pub fn close_move_menu(&mut self, cx: &mut Context<Self>) {
        if self.move_menu_open {
            self.move_menu_open = false;
            cx.notify();
        }
    }

    /// `moveSelectedConnectionsToGroup` (AS:168-177): the selected connections go to `group` (the
    /// top level for `None`), and the selection is cleared so the next batch starts empty.
    pub fn move_selected_to_group(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        let ids = self.selected_connection_ids();
        self.move_menu_open = false;
        self.move_to_group(ids, group, cx);
        self.exit_multi_select(cx);
    }
}
