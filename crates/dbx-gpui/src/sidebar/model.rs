//! The sidebar tree in memory: the root rows and their loaded children (`TreeModel`), the
//! per-row UI state kept beside them (`TreeState`), and the visible rows (`flattenTree`,
//! composables/useFlatTree.ts:57-98).
//!
//! Expansion lives in `TreeState::expanded`, not in `TreeNode::is_expanded`: the node's flag is
//! only what a builder or an imported cache row says, and the schema cache never persists it
//! (`stripTreeNodeExpansionState`, connectionStore.ts:3046-3052).

use std::collections::{HashMap, HashSet};

use super::node::TreeNode;

/// `RELEASE_COLLAPSED_SUBTREE_MIN_DESCENDANTS` (connectionStore.ts:3025).
pub const RELEASE_COLLAPSED_SUBTREE_MIN_DESCENDANTS: usize = 400;

/// One visible row: the node id and its indent depth (`FlatTreeNode`'s `id` and `depth`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatRow {
    pub id: String,
    pub depth: usize,
}

/// Per-row UI state. `selected` is the active row, `selection` the multi-selection and `anchor`
/// its shift-click anchor; `connected` / `connecting` are connection ids.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeState {
    pub expanded: HashSet<String>,
    pub loading: HashSet<String>,
    pub loaded: HashSet<String>,
    pub errors: HashMap<String, String>,
    pub selected: Option<String>,
    pub selection: Vec<String>,
    pub anchor: Option<String>,
    pub connected: HashSet<String>,
    pub connecting: HashSet<String>,
}

impl TreeState {
    /// Marks every node flagged `isExpanded: true` (recursively) as expanded, e.g. connection
    /// groups from `build_root_nodes`, whose flag is the layout's `!collapsed`.
    pub fn expand_flagged(&mut self, nodes: &[TreeNode]) {
        for node in nodes {
            if node.is_expanded == Some(true) {
                self.expanded.insert(node.id.clone());
            }
            self.expand_flagged(node.children.as_deref().unwrap_or_default());
        }
    }
}

/// The tree with an id index. Ids are delimiter-composed and can repeat across paths; the index
/// keeps the first occurrence depth first, as the store's `findNode` does.
#[derive(Clone, Debug, Default)]
pub struct TreeModel {
    roots: Vec<TreeNode>,
    /// Child-index path from the roots to each indexed node.
    index: HashMap<String, Vec<usize>>,
    /// `flat_rows` output and the expanded set it was built for; `None` after a mutation.
    flat: Option<(Vec<FlatRow>, HashSet<String>)>,
    /// Bumped by every mutation of the rows, so a derived copy can tell when it is stale.
    version: u64,
}

fn index_nodes(nodes: &[TreeNode], prefix: &mut Vec<usize>, index: &mut HashMap<String, Vec<usize>>) {
    for (position, node) in nodes.iter().enumerate() {
        prefix.push(position);
        index.entry(node.id.clone()).or_insert_with(|| prefix.clone());
        index_nodes(node.children.as_deref().unwrap_or_default(), prefix, index);
        prefix.pop();
    }
}

fn count_descendants(node: &TreeNode) -> usize {
    node.children.as_deref().unwrap_or_default().iter().map(|child| 1 + count_descendants(child)).sum()
}

/// `forgetLoadedChildrenIdsForSubtree`, plus the expansion of the rows that are dropped.
fn forget_subtree(node: &TreeNode, state: &mut TreeState, is_root: bool) {
    state.loaded.remove(&node.id);
    if !is_root {
        state.expanded.remove(&node.id);
    }
    for child in node.children.as_deref().unwrap_or_default() {
        forget_subtree(child, state, false);
    }
}

impl TreeModel {
    /// Changes whenever a row is replaced or mutated.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn roots(&self) -> &[TreeNode] {
        &self.roots
    }

    pub fn set_roots(&mut self, roots: Vec<TreeNode>) {
        self.version += 1;
        self.roots = roots;
        self.reindex();
    }

    fn reindex(&mut self) {
        // lean-ctx: full rebuild per mutation (O(rows)); make it incremental if large trees show up in profiles.
        self.index.clear();
        index_nodes(&self.roots, &mut Vec::new(), &mut self.index);
        self.flat = None;
    }

    fn node_at(&self, path: &[usize]) -> Option<&TreeNode> {
        let (first, rest) = path.split_first()?;
        let mut node = self.roots.get(*first)?;
        for position in rest {
            node = node.children.as_deref()?.get(*position)?;
        }
        Some(node)
    }

    fn node_at_mut(&mut self, path: &[usize]) -> Option<&mut TreeNode> {
        self.version += 1;
        let (first, rest) = path.split_first()?;
        let mut node = self.roots.get_mut(*first)?;
        for position in rest {
            node = node.children.as_mut()?.get_mut(*position)?;
        }
        Some(node)
    }

    pub fn node(&self, id: &str) -> Option<&TreeNode> {
        self.node_at(self.index.get(id)?)
    }

    /// The parent row's id; `None` for a root or an unknown id.
    pub fn parent_id(&self, id: &str) -> Option<&str> {
        let path = self.index.get(id)?;
        let parent = &path[..path.len().checked_sub(1)?];
        if parent.is_empty() {
            return None;
        }
        self.node_at(parent).map(|node| node.id.as_str())
    }

    /// Moves a row's children out without cloning them; the caller puts them back with
    /// `set_children`. The index is stale until then.
    pub fn take_children(&mut self, id: &str) -> Option<Vec<TreeNode>> {
        let path = self.index.get(id)?.clone();
        self.node_at_mut(&path)?.children.take()
    }

    /// Replaces a row's children (a load, a refresh or a page). Unknown ids are ignored.
    pub fn set_children(&mut self, id: &str, children: Vec<TreeNode>) {
        let Some(path) = self.index.get(id).cloned() else { return };
        if let Some(node) = self.node_at_mut(&path) {
            node.children = Some(children);
            self.reindex();
        }
    }

    /// Edits one row in place, keeping its id and children (a relabel). Unknown ids are ignored.
    pub fn edit_node(&mut self, id: &str, edit: impl FnOnce(&mut TreeNode)) {
        let Some(path) = self.index.get(id).cloned() else { return };
        if let Some(node) = self.node_at_mut(&path) {
            edit(node);
            self.flat = None;
        }
    }

    /// A folder's `objectCount` (the rows without `load-more`).
    pub fn set_object_count(&mut self, id: &str, count: u64) {
        let Some(path) = self.index.get(id).cloned() else { return };
        if let Some(node) = self.node_at_mut(&path) {
            node.object_count = Some(count);
            self.flat = None;
        }
    }

    /// `flattenTree` (useFlatTree.ts:57-98): every root, and the children of each expanded row,
    /// depth first. Cached until the next mutation or a change of `state.expanded`.
    pub fn flat_rows(&mut self, state: &TreeState) -> &[FlatRow] {
        let stale = self.flat.as_ref().is_none_or(|(_, expanded)| *expanded != state.expanded);
        if stale {
            fn walk(nodes: &[TreeNode], depth: usize, expanded: &HashSet<String>, rows: &mut Vec<FlatRow>) {
                for node in nodes {
                    rows.push(FlatRow { id: node.id.clone(), depth });
                    if let Some(children) = node.children.as_deref().filter(|_| expanded.contains(&node.id)) {
                        walk(children, depth + 1, expanded, rows);
                    }
                }
            }
            let mut rows = Vec::new();
            walk(&self.roots, 0, &state.expanded, &mut rows);
            self.flat = Some((rows, state.expanded.clone()));
        }
        &self.flat.as_ref().expect("flat rows were just built").0
    }

    /// Collapses a row. When its subtree has at least `RELEASE_COLLAPSED_SUBTREE_MIN_DESCENDANTS`
    /// rows, the children are released and the row and its descendants are no longer `loaded`,
    /// so the next expand reloads them (`releaseCollapsedTreeNodeChildren`, connectionStore.ts:3050-3060).
    /// Vue skips the release while a sidebar search is active
    /// (`shouldReleaseCollapsedTreeNodeChildren`); callers then only remove the id from `expanded`.
    pub fn collapse(&mut self, id: &str, state: &mut TreeState) {
        state.expanded.remove(id);
        if self.descendant_count(id) < RELEASE_COLLAPSED_SUBTREE_MIN_DESCENDANTS {
            return;
        }
        let Some(path) = self.index.get(id).cloned() else { return };
        if let Some(node) = self.node_at_mut(&path) {
            forget_subtree(node, state, true);
            node.children = Some(Vec::new());
            self.reindex();
        }
    }

    /// Every row below `id` (children, their children, …); 0 for an unknown id.
    pub fn descendant_count(&self, id: &str) -> usize {
        self.node(id).map(count_descendants).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::node::NodeType;

    fn table_with_children(count: usize) -> TreeNode {
        let mut group = TreeNode::new("c1:db:__tables", "Tables", NodeType::GroupTables);
        group.children = Some(
            (0..count)
                .map(|i| TreeNode::new(format!("c1:db:__tables:t{i}"), format!("t{i}"), NodeType::Table))
                .collect(),
        );
        let mut database = TreeNode::new("c1:db", "db", NodeType::Database);
        database.children = Some(vec![group]);
        database
    }

    #[test]
    fn collapse_releases_large_subtree() {
        // 1 folder + 399 tables = 400 descendants: released.
        let mut model = TreeModel::default();
        model.set_roots(vec![table_with_children(399)]);
        let mut state = TreeState::default();
        state.expanded.extend(["c1:db".to_string(), "c1:db:__tables".to_string()]);
        state.loaded.extend(["c1:db".to_string(), "c1:db:__tables".to_string()]);
        assert_eq!(model.descendant_count("c1:db"), 400);
        model.collapse("c1:db", &mut state);
        assert_eq!(model.node("c1:db").unwrap().children, Some(Vec::new()));
        assert!(model.node("c1:db:__tables").is_none());
        assert!(state.loaded.is_empty());
        assert!(state.expanded.is_empty());
        assert_eq!(model.flat_rows(&state), [FlatRow { id: "c1:db".into(), depth: 0 }]);

        // 399 descendants: kept.
        let mut model = TreeModel::default();
        model.set_roots(vec![table_with_children(398)]);
        let mut state = TreeState::default();
        state.expanded.extend(["c1:db".to_string(), "c1:db:__tables".to_string()]);
        state.loaded.insert("c1:db".to_string());
        model.collapse("c1:db", &mut state);
        assert_eq!(model.descendant_count("c1:db"), 399);
        assert!(state.loaded.contains("c1:db"));
        assert!(state.expanded.contains("c1:db:__tables"));
        assert!(!state.expanded.contains("c1:db"));
    }

    #[test]
    fn flat_rows_follow_expansion_and_children() {
        let mut model = TreeModel::default();
        model.set_roots(vec![table_with_children(2)]);
        let mut state = TreeState::default();
        assert_eq!(model.flat_rows(&state).len(), 1);
        state.expanded.insert("c1:db".into());
        assert_eq!(model.flat_rows(&state).len(), 2);
        state.expanded.insert("c1:db:__tables".into());
        let rows: Vec<(String, usize)> =
            model.flat_rows(&state).iter().map(|row| (row.id.clone(), row.depth)).collect();
        assert_eq!(rows[3], ("c1:db:__tables:t1".to_string(), 2));
        assert_eq!(model.parent_id("c1:db:__tables:t1"), Some("c1:db:__tables"));
        assert_eq!(model.parent_id("c1:db"), None);

        model.set_children("c1:db:__tables", vec![TreeNode::new("x", "x", NodeType::Table)]);
        assert_eq!(model.flat_rows(&state).len(), 3);
        assert_eq!(model.parent_id("x"), Some("c1:db:__tables"));
        assert!(model.node("c1:db:__tables:t0").is_none());
    }
}
