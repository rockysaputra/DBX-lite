//! View DDL on the workspace (plan P3.5 Task 2): the [`ViewDdlHook`] handler the data-tab buttons and
//! the editor's context menu run, and the sidebar's View DDL row and shortcut with their multi-select
//! rule.
//!
//! [`ViewDdlHook`]: crate::structure_editor::ddl_hook::ViewDdlHook

use std::rc::Rc;

use gpui_kit::{Context, Window};

use super::query_tabs::effective_type;
use super::Workspace;
use crate::connections::rules::effective_database_type;
use crate::ddl::cache::{CoreDdlBackend, DdlBackend, DdlCache};
use crate::ddl::view_dialog::{
    open_ddl_view_dialog, sidebar_node_supports_ddl_view, view_ddl_request_for_node, DdlTestBackend,
};
use crate::services::Services;
use crate::sidebar::menus::GenerateSql;
use crate::sidebar::node::TreeNode;
use crate::structure_editor::ddl_hook::ViewDdlRequest;

/// `resolveSidebarDdlTargets` (`sidebarDdlTargets.ts`): the selected tables and views when more than one
/// is selected and the row is among them, else the row; only those in the row's connection, database
/// and catalog. A row without a connection or a database has none.
fn ddl_targets(active: &TreeNode, selection: &[TreeNode]) -> Vec<TreeNode> {
    let relation = |node: &TreeNode| {
        sidebar_node_supports_ddl_view(node) && node.connection_id.is_some() && node.database.is_some()
    };
    if !relation(active) {
        return Vec::new();
    }
    let selected: Vec<&TreeNode> = selection.iter().filter(|node| relation(node)).collect();
    let targets: Vec<&TreeNode> =
        if selected.len() > 1 && selected.iter().any(|node| node.id == active.id) { selected } else { vec![active] };
    let catalog = |node: &TreeNode| node.catalog.clone().unwrap_or_default();
    targets
        .into_iter()
        .filter(|node| {
            node.connection_id == active.connection_id
                && node.database == active.database
                && catalog(node) == catalog(active)
        })
        .cloned()
        .collect()
}

impl Workspace {
    /// The `ViewDdlHandler` installed into the `ViewDdlHook` (P3.4 R3): resolves the saved config and
    /// opens the dialog (`openSidebarDdl`, `onViewTableDdl` `APP:2527-2532`). Nothing opens without the
    /// saved connection or a dialog layer.
    pub(crate) fn open_view_ddl(&mut self, request: ViewDdlRequest, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.saved_config(&request.connection_id) else { return };
        let Some(cache) = cx.try_global::<DdlCache>().cloned() else { return };
        let backend: Rc<dyn DdlBackend> = match cx.try_global::<DdlTestBackend>() {
            Some(test) => test.0.clone(),
            None => {
                let services = cx.global::<Services>().clone();
                Rc::new(CoreDdlBackend::new(services, self.executor_for(cx)))
            }
        };
        open_ddl_view_dialog(request, effective_type(&config), cache, backend, window, cx);
    }

    /// `openDdl` / `openDdlForSelection` (`RH:2134-2165`): VictoriaMetrics has no DDL; more than one
    /// target opens one `DDL - a, b` query tab (`openSidebarMultiTableDdlTab`, through Generate SQL >
    /// DDL), one target the dialog. `selection` is the tree's selected rows at the time of the action.
    pub(super) fn view_ddl_for_node(
        &mut self,
        node: TreeNode,
        selection: Vec<TreeNode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(config) = self.saved_config(&connection_id) else { return };
        if effective_database_type(&config) == "victoriametrics" {
            return;
        }
        let targets = ddl_targets(&node, &selection);
        match targets.as_slice() {
            [] => {}
            [only] => {
                if let Some(request) = view_ddl_request_for_node(only) {
                    self.open_view_ddl(request, window, cx);
                }
            }
            _ => self.generate_sql(GenerateSql::Ddl, node, targets, window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::node::NodeType;

    fn table(id: &str, database: &str) -> TreeNode {
        let mut node = TreeNode::new(id, id, NodeType::Table);
        node.connection_id = Some("c1".into());
        node.database = Some(database.into());
        node
    }

    #[test]
    fn single_row_without_a_multi_selection() {
        let (a, b) = (table("a", "db"), table("b", "db"));
        assert_eq!(ddl_targets(&a, &[]).len(), 1);
        assert_eq!(ddl_targets(&a, std::slice::from_ref(&a)).len(), 1);
        // The row is not among the selected rows: just the row.
        let targets = ddl_targets(&a, &[b.clone(), table("c", "db")]);
        assert_eq!(targets.iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn selection_keeps_the_rows_context() {
        let (a, b, other) = (table("a", "db"), table("b", "db"), table("x", "other"));
        let targets = ddl_targets(&a, &[a.clone(), b, other]);
        assert_eq!(targets.iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn a_row_without_a_database_has_no_target() {
        let mut bare = table("a", "db");
        bare.database = None;
        assert!(ddl_targets(&bare, &[]).is_empty());
    }
}
