//! What the query tabs ask of the connection tree (P2.4 Task 4): the selected row, the active
//! connection, a quiet connect (`ensureConnected` without opening the row), the database list a new
//! query defaults from and the rows and columns a Generate SQL template covers.

use dbx_core::db::ColumnInfo;
use futures::future::BoxFuture;
use gpui_kit::Context;

use super::tree::SidebarTree;
use crate::sidebar::menus::GenerateSql;
use crate::sidebar::node::{NodeType, TreeNode};

/// `canStructureExport`: a table, view or materialized view with a connection and a database.
fn is_template_object(node: &TreeNode) -> bool {
    matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView)
        && node.connection_id.is_some()
        && node.database.is_some()
}

impl SidebarTree {
    /// `findTreeNodeById(treeNodes, selectedTreeNodeId)`: the row last selected.
    pub fn selected_node(&self) -> Option<&TreeNode> {
        self.state.selected.as_deref().and_then(|id| self.model.node(id))
    }

    /// `connectionStore.activeConnectionId = id`. Unlike a selection, a query opened for the
    /// connection makes it the active one (P2.3 fix B19: only toggle, connect and these set it).
    pub fn set_active_connection(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        if self.active_connection.as_deref() != Some(connection_id) {
            self.active_connection = Some(connection_id.to_string());
            cx.notify();
        }
    }

    /// The connections with a connect attempt in flight.
    pub fn connecting_ids(&self) -> &std::collections::HashSet<String> {
        &self.state.connecting
    }

    /// `ensureConnected` for a query: connects a saved connection that is neither open nor
    /// connecting, without opening its row (the welcome quick start's way). A failure toasts
    /// `connection.connectFailed` as any connect does.
    pub fn connect_quietly(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        if self.state.connected.contains(connection_id) || self.state.connecting.contains(connection_id) {
            return;
        }
        if self.config(connection_id).is_none() {
            return;
        }
        self.quiet_connects.insert(connection_id.to_string());
        self.start_connect(connection_id, cx);
    }

    /// `getDatabaseOptions(connectionId)`; `None` for an unknown connection.
    pub fn database_options(&self, connection_id: &str) -> Option<BoxFuture<'static, Result<Vec<String>, String>>> {
        let config = self.config(connection_id)?.clone();
        Some(self.backend.database_options(config))
    }

    /// The columns a template lists for a table, view or materialized view row.
    pub fn template_columns(&self, node: &TreeNode) -> Option<BoxFuture<'static, Vec<ColumnInfo>>> {
        let config = self.config(node.connection_id.as_deref()?)?.clone();
        Some(self.backend.template_columns(config, node.clone()))
    }

    /// Reports a failed query-related load as `connection.connectFailed` (5 s), like the tree's own.
    pub fn toast_connect_failure(&self, message: &str, cx: &mut Context<Self>) {
        self.toast_failure(message, cx);
    }

    /// `selectedDdlTargets` for a Generate SQL `kind`: the selected tables and views when more than one
    /// is selected and the row is among them, else the row; only those in the row's connection,
    /// database and catalog; tables only for INSERT, UPDATE and DELETE.
    pub fn template_targets(&self, active: &TreeNode, kind: GenerateSql) -> Vec<TreeNode> {
        if !is_template_object(active) {
            return Vec::new();
        }
        let selected: Vec<&TreeNode> =
            self.selected_nodes().into_iter().filter(|node| is_template_object(node)).collect();
        let targets: Vec<&TreeNode> = if selected.len() > 1 && selected.iter().any(|node| node.id == active.id) {
            selected
        } else {
            vec![active]
        };
        let catalog = |node: &TreeNode| node.catalog.clone().unwrap_or_default();
        targets
            .into_iter()
            .filter(|node| {
                node.connection_id == active.connection_id
                    && node.database == active.database
                    && catalog(node) == catalog(active)
            })
            .filter(|node| kind == GenerateSql::Select || node.node_type == NodeType::Table)
            .cloned()
            .collect()
    }
}
