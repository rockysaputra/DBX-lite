//! The "Queries" node's saved SQL files (P2.7 Task 9): `lib/savedSql/savedSqlDatabaseTree.ts`
//! (`decorateDatabaseSavedSqlTreeNodes`, `savedSqlFileNode`) and the file row's actions in
//! `SidebarTreeRuntimeHost.vue` (`openSavedSqlFile`, `copySavedSqlFiles`, `requestPasteTreeClipboard`,
//! `renameSavedSqlFile`, `deleteSavedSqlFile`).
//!
//! The Queries row exists under every database (the loaders add it, even with an empty library).
//! The library is not the loader's business: the workspace hands the file list to
//! [`SidebarTree::set_saved_sql_files`] and the rows below each Queries row follow it, also after a
//! database loads (the tree fills them when the model changes). Files sit under their database in
//! the node's order (`compareSavedSqlFiles`). Library files are never part of the persisted tree
//! cache (`strip_saved_sql`).

use std::collections::HashMap;
use std::time::Duration;

use dbx_core::saved_sql::SavedSqlFile;
use gpui_kit::{ClipboardItem, Context};

use super::tree::{SidebarEvent, SidebarTree, TreeClipboard};
use crate::i18n::t_args;
use crate::saved_sql::rules::{
    clipboard_file_ids, database_scope_key, file_node_id, index_files_by_database, node_saved_sql_id,
    paste_target_for_node, DatabaseScope,
};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::workspace::title_bar::Toast;

/// What a Queries row needs of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileRow {
    id: String,
    name: String,
    connection_id: String,
    catalog: Option<String>,
    database: String,
    schema: Option<String>,
}

#[derive(Default)]
pub(super) struct SavedSqlRows {
    files: Vec<FileRow>,
    /// Scope key -> indexes into `files`, in the Queries node's order.
    index: HashMap<String, Vec<usize>>,
    /// Bumped by every new list.
    generation: u64,
    /// The (generation, model version) the model was last filled for.
    filled: Option<(u64, u64)>,
}

/// `savedSqlFileNode` (`savedSqlDatabaseTree.ts:55-62`).
fn row_node(root_id: &str, row: &FileRow) -> TreeNode {
    let mut node =
        TreeNode::new(file_node_id(root_id, &row.id), row.name.clone(), NodeType::Other("saved-sql-file".into()));
    node.connection_id = Some(row.connection_id.clone());
    node.catalog = row.catalog.clone();
    node.database = Some(row.database.clone());
    node.schema = row.schema.clone();
    node.extra.insert("savedSqlId".into(), serde_json::Value::String(row.id.clone()));
    node
}

impl SidebarTree {
    /// The library changed: every Queries row shows the files of its database.
    pub fn set_saved_sql_files(&mut self, files: Vec<SavedSqlFile>, cx: &mut Context<Self>) {
        let index = index_files_by_database(&files);
        let rows: Vec<FileRow> = files
            .iter()
            .map(|file| FileRow {
                id: file.id.clone(),
                name: file.name.clone(),
                connection_id: file.connection_id.clone(),
                catalog: file.catalog.clone().filter(|catalog| !catalog.is_empty()),
                database: file.database.clone(),
                schema: file.schema.clone(),
            })
            .collect();
        let position: HashMap<&str, usize> =
            files.iter().enumerate().map(|(index, file)| (file.id.as_str(), index)).collect();
        let index = index
            .into_iter()
            .map(|(key, ids)| (key, ids.iter().filter_map(|id| position.get(id.as_str()).copied()).collect()))
            .collect();
        self.saved_sql.files = rows;
        self.saved_sql.index = index;
        self.saved_sql.generation += 1;
        self.saved_sql.filled = None;
        self.changed(cx);
    }

    /// Fills the Queries rows that differ from the library (called before the rows are flattened).
    pub(super) fn fill_saved_sql(&mut self) {
        let key = (self.saved_sql.generation, self.model.version());
        if self.saved_sql.filled == Some(key) {
            return;
        }
        // (root id, scope, ids of its current files)
        fn collect(nodes: &[TreeNode], out: &mut Vec<(String, DatabaseScope, Vec<String>)>) {
            for node in nodes {
                if node.node_type.as_str() == "saved-sql-root" {
                    if let (Some(connection_id), Some(database)) = (node.connection_id.clone(), node.database.clone()) {
                        let current =
                            node.children.as_deref().unwrap_or_default().iter().map(|child| child.id.clone()).collect();
                        out.push((
                            node.id.clone(),
                            DatabaseScope {
                                connection_id,
                                catalog: node.catalog.clone().filter(|c| !c.is_empty()),
                                database,
                            },
                            current,
                        ));
                    }
                }
                collect(node.children.as_deref().unwrap_or_default(), out);
            }
        }
        let mut roots = Vec::new();
        collect(self.model.roots(), &mut roots);
        for (root_id, scope, current) in roots {
            let wanted: Vec<&FileRow> = self
                .saved_sql
                .index
                .get(&database_scope_key(&scope))
                .map(|indexes| indexes.iter().filter_map(|index| self.saved_sql.files.get(*index)).collect())
                .unwrap_or_default();
            let same = wanted.len() == current.len()
                && wanted.iter().zip(&current).all(|(row, id)| file_node_id(&root_id, &row.id) == *id)
                && wanted.iter().all(|row| {
                    self.model
                        .node(&file_node_id(&root_id, &row.id))
                        .is_some_and(|node| node.label == row.name && node.schema == row.schema)
                });
            if !same {
                let children: Vec<TreeNode> = wanted.iter().map(|row| row_node(&root_id, row)).collect();
                self.model.set_children(&root_id, children);
            }
        }
        self.saved_sql.filled = Some((self.saved_sql.generation, self.model.version()));
    }

    /// `savedSqlClipboard` (`treeClipboard.kind === "saved-sql-copy"`): the copied file ids; empty when
    /// the slot holds a table copy or nothing (R9).
    pub fn saved_sql_clipboard(&self) -> &[String] {
        match &self.tree_clipboard {
            Some(TreeClipboard::SavedSql(ids)) => ids,
            _ => &[],
        }
    }

    /// `copySavedSqlFiles` (`RH:1565-1582`): the selected files go on the tree clipboard (replacing a
    /// table copy, R9) and their names on the system one; the toast counts them.
    pub fn copy_saved_sql(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(active_id) = self.state.selected.clone() else { return false };
        let Some(active) = self.model.node(&active_id) else { return false };
        let selected = self.selected_nodes();
        let nodes: Vec<TreeNode> = if selected.len() > 1 && selected.iter().any(|node| node.id == active.id) {
            selected.into_iter().cloned().collect()
        } else {
            vec![active.clone()]
        };
        let ids = clipboard_file_ids(&nodes);
        if ids.is_empty() {
            return false;
        }
        let names: Vec<String> = nodes
            .iter()
            .filter(|node| node.node_type.as_str() == "saved-sql-file" && node_saved_sql_id(node).is_some())
            .map(|node| node.label.clone())
            .collect();
        cx.write_to_clipboard(ClipboardItem::new_string(names.join("\n")));
        let count = ids.len();
        self.tree_clipboard = Some(TreeClipboard::SavedSql(ids));
        Toast::show(t_args(cx, "savedSql.copied", &[("count", &count.to_string())]), Duration::from_millis(2000), cx);
        cx.notify();
        true
    }

    /// `requestPasteTreeClipboard` for saved SQL (`RH:1290-1301`): the host copies the files into the
    /// database of the row.
    pub fn paste_saved_sql(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(active_id) = self.state.selected.clone() else { return false };
        let Some(node) = self.model.node(&active_id) else { return false };
        let Some(target) = paste_target_for_node(node) else { return false };
        let file_ids = self.saved_sql_clipboard().to_vec();
        if file_ids.is_empty() {
            return false;
        }
        cx.emit(SidebarEvent::PasteSavedSql { file_ids, target });
        true
    }

    /// `deleteSavedSqlFile`: the host asks, then deletes.
    pub(super) fn request_delete_saved_sql(&mut self, node_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(node) = self.model.node(node_id) else { return false };
        let Some(file_id) = node_saved_sql_id(node).filter(|_| node.node_type.as_str() == "saved-sql-file") else {
            return false;
        };
        cx.emit(SidebarEvent::DeleteSavedSql { file_id: file_id.to_string(), name: node.label.clone() });
        true
    }
}
