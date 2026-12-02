//! The tree follow-ups of the object actions (P3.2, ruling R1): the workspace orchestrator calls
//! these after a write succeeded.
//!
//! - [`SidebarTree::remove_tree_node`]: `connectionStore.removeTreeNode` (`CS:1726-1743`) plus
//!   `releaseActiveNodeReference` (`RH:381-383`);
//! - [`SidebarTree::remove_pins`] / [`SidebarTree::replace_pin`]: `removePinnedTreeNodes` /
//!   `replacePinnedTreeNode` (`CS:1703-1724`), saved at once;
//! - [`SidebarTree::refresh_object_list`]: `refreshObjectListTreeNode` (`CS:6921-6933`) with the
//!   `refreshDatabaseTreeNode` fallback (`CS:6906-6919`), resolving with the load's error (R12).

use std::rc::Rc;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::{Context, Task};

use super::backend::LoadMode;
use super::tree::{LoadFailure, Restore, SidebarTree};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::pins::{pin_identity, remove_pins_from_order, replace_pin_in_order};

fn find_node<'a>(nodes: &'a [TreeNode], matches: &dyn Fn(&TreeNode) -> bool) -> Option<&'a TreeNode> {
    for node in nodes {
        if matches(node) {
            return Some(node);
        }
        if let Some(found) = find_node(node.children.as_deref().unwrap_or_default(), matches) {
            return Some(found);
        }
    }
    None
}

impl SidebarTree {
    /// `findSidebarActionTarget`: the row `id` as the tree holds it now, if it is still there.
    pub fn live_node(&self, id: &str) -> Option<TreeNode> {
        self.model.node(id).cloned()
    }

    /// `selectedTreeNodesInVisibleOrder`, cloned: the selection Export Structure and Copy Structure As
    /// read when they are asked without one (`SEX:41-55`).
    pub fn selected_tree_nodes(&self) -> Vec<TreeNode> {
        self.selected_nodes().into_iter().cloned().collect()
    }

    /// `removeTreeNode` (`CS:1726-1743`) + `releaseActiveNodeReference`: the row's pins go, the row
    /// leaves its parent (the folder's count follows), and the selection, anchor and menu target
    /// forget it. An unknown id changes nothing.
    pub fn remove_tree_node(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(node) = self.model.node(id).cloned() else { return };
        self.remove_pins(std::slice::from_ref(&node), cx);
        if let Some(parent) = self.model.parent_id(id).map(str::to_string) {
            let had_count = self.model.node(&parent).is_some_and(|parent| parent.object_count.is_some());
            if let Some(children) = self.model.take_children(&parent) {
                let children: Vec<TreeNode> = children.into_iter().filter(|child| child.id != id).collect();
                let count = children.iter().filter(|child| child.node_type != NodeType::LoadMore).count();
                self.model.set_children(&parent, children);
                if had_count {
                    self.model.set_object_count(&parent, count as u64);
                }
            }
            if let Some(order) = self.natural_order.get_mut(&parent) {
                order.retain(|child| child != id);
            }
        }
        let prefix = format!("{id}:");
        let gone = |candidate: &String| candidate == id || candidate.starts_with(&prefix);
        self.state.expanded.retain(|candidate| !gone(candidate));
        self.state.loaded.retain(|candidate| !gone(candidate));
        self.state.loading.retain(|candidate| !gone(candidate));
        if self.state.selected.as_deref() == Some(id) {
            self.state.selected = None;
        }
        self.state.selection.retain(|selected| selected != id);
        if self.state.anchor.as_deref() == Some(id) {
            self.state.anchor = None;
        }
        if self.menu.target.as_deref() == Some(id) {
            self.menu.target = None;
        }
        self.changed(cx);
    }

    /// `removePinnedTreeNodes` (`CS:1703-1710`, `removePinnedTreeNodesFromOrder`): the pins of `nodes`
    /// and of every row below them (v2 keys, legacy ids and same-identity keys) leave the list, which
    /// is saved; nothing happens when none was pinned.
    pub fn remove_pins(&mut self, nodes: &[TreeNode], cx: &mut Context<Self>) {
        let next = remove_pins_from_order(&self.pinned, nodes);
        if next != self.pinned {
            self.set_pinned(next, cx);
        }
    }

    /// `replacePinnedTreeNode` (`CS:1712-1724`): `old`'s pin (by key, legacy id or identity) moves, in
    /// place, to the loaded row that matches `new`; a virtual row that is not loaded must not be
    /// persisted, so the pin is removed then. Nothing happens when `old` was not pinned.
    pub fn replace_pin(&mut self, old: &TreeNode, new: &TreeNode, cx: &mut Context<Self>) {
        let wanted = pin_identity(new);
        let next = match find_node(self.model.roots(), &|node| pin_identity(node) == wanted) {
            Some(loaded) => replace_pin_in_order(&self.pinned, old, loaded),
            None => remove_pins_from_order(&self.pinned, std::slice::from_ref(old)),
        };
        if next != self.pinned {
            self.set_pinned(next, cx);
        }
    }

    /// The in-place relabel of a renamed database row (`RH:3176-3178`): `label` and `database` take
    /// the new name and the id stays, as Vue's `liveNode.label = newName; liveNode.database = newName`.
    pub fn relabel_database(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        self.model.edit_node(id, |node| {
            node.label = name.to_string();
            node.database = Some(name.to_string());
        });
        self.changed(cx);
    }

    /// The tree side of `closeDatabaseConnection` (`CS:4069-4095`) once the pool closed: the loads of
    /// the database row stop, and the row (`findDatabaseTreeNode`) collapses and forgets its rows.
    pub fn database_connection_closed(&mut self, connection_id: &str, database: &str, cx: &mut Context<Self>) {
        let row = find_node(self.model.roots(), &|node| {
            node.node_type == NodeType::Database
                && node.connection_id.as_deref() == Some(connection_id)
                && node.database.as_deref() == Some(database)
                && node.catalog.as_deref().is_none_or(str::is_empty)
        })
        .map(|node| node.id.clone());
        if let Some(id) = row {
            self.forget_database_rows(&id, cx);
        }
    }

    /// `refreshObjectListTreeNode` (`CS:6921-6933`): the `conn:db:schema` row when `schema` is set, no
    /// `catalog` is given and the row exists; else `refreshDatabaseTreeNode` (`CS:6906-6919`): the
    /// database row of `catalog` (none: a row without a catalog), else the catalog's row, else the
    /// connection's database list. Resolves with the load's error (ruling R12).
    pub fn refresh_object_list(
        &mut self,
        connection_id: &str,
        database: &str,
        schema: Option<&str>,
        catalog: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let schema = schema.filter(|schema| !schema.is_empty());
        let catalog = catalog.filter(|catalog| !catalog.is_empty());
        // `invalidateMetadataCaches` + `invalidateObjectDdlCache` of `{ connectionId, database,
        // schema }` (CS:6922-6924, P3.2 R13).
        let m = crate::ddl::cache::MetadataMatch {
            connection_id: Some(connection_id.to_string()),
            database: Some(database.to_string()),
            schema: schema.map(str::to_string),
            table_name: None,
        };
        crate::ddl::invalidate_object_metadata(m, cx).detach();
        if let (Some(schema), None) = (schema, catalog) {
            let id = format!("{connection_id}:{database}:{schema}");
            if self.model.node(&id).is_some() {
                return self.refresh_row(&id, cx);
            }
        }
        self.refresh_database_row(connection_id, database, catalog, cx)
    }

    /// `connections.value[idx] = config` after a saved edit of one connection (`ensureVisibleDatabase`,
    /// the SQLite attach, P3.2 Task 7): the tree's copy follows without a reload of the list.
    pub fn replace_config(&mut self, config: ConnectionConfig, cx: &mut Context<Self>) {
        if let Some(slot) = self.configs.iter_mut().find(|slot| slot.id == config.id) {
            *slot = config;
            cx.notify();
        }
    }

    /// `updateConnection` when the runtime fingerprint changed (`CS:3436-3450`), for a connected
    /// connection: it stops counting as connected (`connectedIds.delete`), its rows are no longer
    /// loaded (`clearLoadedChildrenCache`; they stay on screen and keep their expansion), and a new
    /// session opens on the saved config (`ensureConnected` → `connect_db`, which replaces the pools)
    /// without opening the row. Resolves when the session is up, with the connect's error otherwise
    /// (which also toasts `connectFailed`, as any connect). A connection that is not connected stays
    /// as it is: its next connect uses the saved config.
    pub fn reconnect(&mut self, connection_id: &str, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        if self.config(connection_id).is_none() || !self.state.connected.remove(connection_id) {
            return Task::ready(Ok(()));
        }
        self.cancel_load(connection_id);
        let open = self.expanded_below(connection_id);
        self.forget_below(connection_id, &open);
        self.state.loaded.remove(connection_id);
        self.quiet_connects.insert(connection_id.to_string());
        let connect = self.connect_task(connection_id, cx);
        let id = connection_id.to_string();
        cx.spawn(async move |this, cx| {
            connect.await;
            this.update(cx, |this, _| match this.state.errors.get(&id) {
                Some(message) if !this.state.connected.contains(&id) => Err(message.clone()),
                _ => Ok(()),
            })
            .map_err(|error| error.to_string())?
        })
    }

    /// `loadDatabases(connectionId, { force: true })`: the connection's rows reload.
    pub fn refresh_databases(&mut self, connection_id: &str, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        self.refresh_row(connection_id, cx)
    }

    /// `connectionStore.refreshDatabaseTreeNode(connectionId, database)` (`CS:6905-6919`), the
    /// SQL-file run's target refresh (SFD:427-435): the database row reloads, else the connection's
    /// databases. The caller toasts an error.
    pub fn refresh_database_node(
        &mut self,
        connection_id: &str,
        database: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        self.refresh_database_row(connection_id, database, None, cx)
    }

    /// `refreshDatabaseTreeNode(connectionId, database)`: the database's rows (its schemas) reload.
    pub fn refresh_schemas(
        &mut self,
        connection_id: &str,
        database: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        self.refresh_database_row(connection_id, database, None, cx)
    }

    /// `refreshDatabaseTreeNode` (`CS:6906-6919`) with `findDatabaseTreeNode` (`treeRefreshTarget.ts:3-15`).
    fn refresh_database_row(
        &mut self,
        connection_id: &str,
        database: &str,
        catalog: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let database_row = find_node(self.model.roots(), &|node| {
            let catalog_matches = match catalog {
                Some(catalog) => node.catalog.as_deref() == Some(catalog),
                None => node.catalog.as_deref().is_none_or(str::is_empty),
            };
            node.node_type == NodeType::Database
                && node.connection_id.as_deref() == Some(connection_id)
                && node.database.as_deref() == Some(database)
                && catalog_matches
        })
        .map(|node| node.id.clone());
        if let Some(id) = database_row {
            return self.refresh_row(&id, cx);
        }
        if let Some(catalog) = catalog {
            let catalog_row = find_node(self.model.roots(), &|node| {
                node.node_type.as_str() == "doris-catalog"
                    && node.connection_id.as_deref() == Some(connection_id)
                    && node.catalog.as_deref() == Some(catalog)
            })
            .map(|node| node.id.clone());
            if let Some(id) = catalog_row {
                return self.refresh_row(&id, cx);
            }
        }
        self.refresh_row(connection_id, cx)
    }

    /// `refreshTreeNode` (`CS:6826-6889`) for a connection, database or schema row: its rows reload with
    /// `force` and the open ones re-open; a closed row reloads in place and stays closed. Nothing
    /// loads while its connection is not connected (resolves `Ok`). A failed load restores the row as
    /// it was (rows, expansion, `loaded`) and shows nothing: the caller reports the error
    /// (`refreshTreeNode`'s catch, `CS:6869-6883`).
    fn refresh_row(&mut self, id: &str, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let Some(node) = self.model.node(id) else { return Task::ready(Ok(())) };
        let connection_id = node.connection_id.clone().unwrap_or_else(|| node.id.clone());
        if !self.state.connected.contains(&connection_id) {
            return Task::ready(Ok(()));
        }
        let failure = LoadFailure::Restore { was_loaded: self.state.loaded.remove(id) };
        if self.state.expanded.contains(id) {
            let open = Rc::new(self.expanded_below(id));
            self.load_node_task(id, true, LoadMode::Refresh, Restore::Ids(open), failure, cx)
        } else {
            self.load_node_task(id, false, LoadMode::Refresh, Restore::None, failure, cx)
        }
    }
}
