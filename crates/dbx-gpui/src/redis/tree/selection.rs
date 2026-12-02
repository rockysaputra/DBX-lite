//! The checked keys of the key pane (`RKB:661-792`): leaves by raw, folders by a per-group count of checked
//! leaves. The set holds loaded keys only (R7): an unloaded raw never becomes checked, and a key that leaves
//! the store is pruned.

use std::collections::{HashMap, HashSet};
use std::fmt;

use super::model::{leaf_raw, KeyTree};
use crate::redis::keylist::{KeyStore, RawKey};
use crate::widgets::virtual_list::{CheckSet, CheckState, RowId, RowSource};

/// A tree node named by what identifies it, with the row id the list knows it by.
#[derive(Clone, PartialEq, Eq)]
pub enum NodeRef {
    Leaf { id: RowId, raw: RawKey },
    Group { id: RowId },
}

/// The ids and raws are key text: `Debug` carries the kind and the lengths only.
impl fmt::Debug for NodeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeRef::Leaf { id, raw } => {
                f.debug_struct("Leaf").field("id_len", &id.len()).field("raw_len", &raw.len()).finish()
            }
            NodeRef::Group { id } => f.debug_struct("Group").field("id_len", &id.len()).finish(),
        }
    }
}

impl NodeRef {
    pub fn id(&self) -> &RowId {
        match self {
            NodeRef::Leaf { id, .. } | NodeRef::Group { id } => id,
        }
    }
}

#[derive(Default)]
pub struct Selection {
    checked: CheckSet,
    group_counts: HashMap<RowId, u32>,
    /// The tree `group_counts` were counted against (`KeyTree::uid`). A different tree needs a recount; an
    /// append to the same tree does not.
    counted: Option<u64>,
    anchor: Option<RowId>,
}

/// Counts only: the checked raws and the anchor are key text.
impl fmt::Debug for Selection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Selection")
            .field("checked", &self.checked.stored())
            .field("groups", &self.group_counts.len())
            .field("anchor", &self.anchor.is_some())
            .finish()
    }
}

impl Selection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.checked.stored()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_checked(&self, raw: &RawKey) -> bool {
        self.checked.contains(raw)
    }

    pub fn anchor(&self) -> Option<&RowId> {
        self.anchor.as_ref()
    }

    pub fn set_anchor(&mut self, id: Option<RowId>) {
        self.anchor = id;
    }

    /// `groupSelectedCount`.
    pub fn group_count(&self, group: &RowId) -> u32 {
        self.group_counts.get(group).copied().unwrap_or(0)
    }

    /// `isNodeChecked` / `isGroupPartiallyChecked` of a folder.
    pub fn group_state(&self, group: &RowId, loaded_leaf_count: u32) -> CheckState {
        let count = self.group_count(group);
        if count == 0 {
            CheckState::None
        } else if count >= loaded_leaf_count {
            CheckState::All
        } else {
            CheckState::Partial
        }
    }

    /// `setKeysChecked`: only loaded keys may become checked (a checked key may always be unchecked); the
    /// counts of the key's ancestors move with it.
    pub fn set_keys(
        &mut self,
        keys: impl Iterator<Item = RawKey>,
        on: bool,
        loaded: &KeyStore,
        tree: Option<&KeyTree>,
    ) {
        self.sync(tree);
        for raw in keys {
            let was = self.checked.contains(&raw);
            if (!loaded.contains(&raw) && !was) || was == on {
                continue;
            }
            self.checked.set(&raw, on);
            if let Some(tree) = tree {
                for group in tree.ancestors_of(&raw) {
                    self.bump(group, on);
                }
            }
        }
    }

    /// Recounts when the counts belong to another tree.
    fn sync(&mut self, tree: Option<&KeyTree>) {
        if self.counted != tree.map(KeyTree::uid) {
            self.recount(tree);
        }
    }

    fn bump(&mut self, group: RowId, up: bool) {
        if up {
            *self.group_counts.entry(group).or_insert(0) += 1;
        } else if let Some(count) = self.group_counts.get_mut(&group) {
            *count -= 1;
            if *count == 0 {
                self.group_counts.remove(&group);
            }
        }
    }

    /// `groupLeafCountsFromChecked`: every count from the checked leaves again.
    pub fn recount(&mut self, tree: Option<&KeyTree>) {
        self.group_counts.clear();
        self.counted = tree.map(KeyTree::uid);
        let Some(tree) = tree else { return };
        for raw in self.checked.stored_ids() {
            for group in tree.ancestors_of(raw) {
                *self.group_counts.entry(group).or_insert(0) += 1;
            }
        }
    }

    fn node_raws(node: &NodeRef, tree: Option<&KeyTree>) -> Vec<RawKey> {
        match node {
            NodeRef::Leaf { raw, .. } => vec![raw.clone()],
            NodeRef::Group { id } => tree.map(|tree| tree.group_key_raws(id)).unwrap_or_default(),
        }
    }

    /// The raws of a row: a leaf shares the store's `Arc` (a key that is not loaded is skipped, it could not
    /// become checked anyway); a folder lists its loaded leaves.
    fn raws_of_row(id: &RowId, tree: Option<&KeyTree>, loaded: &KeyStore) -> Vec<RawKey> {
        match leaf_raw(id) {
            Some(raw) => loaded.get(raw).map(|rec| rec.key_raw.clone()).into_iter().collect(),
            None => tree.map(|tree| tree.group_key_raws(id)).unwrap_or_default(),
        }
    }

    /// `isNodeChecked`.
    pub fn is_node_checked(&self, node: &NodeRef, tree: Option<&KeyTree>) -> bool {
        match node {
            NodeRef::Leaf { raw, .. } => self.is_checked(raw),
            NodeRef::Group { id } => {
                let loaded = tree.map_or(0, |tree| tree.group_leaf_count(id));
                loaded > 0 && self.group_count(id) == loaded
            }
        }
    }

    /// `toggleNodeCheck`: a plain click flips the node; Shift checks the inclusive range of visible rows from
    /// the anchor (or the node itself) to the node.
    pub fn toggle_node(
        &mut self,
        node: NodeRef,
        shift: bool,
        rows: &dyn RowSource,
        tree: Option<&KeyTree>,
        loaded: &KeyStore,
    ) {
        if shift {
            let Some(to) = rows.index_of(node.id()) else { return };
            let from = self.anchor.as_ref().and_then(|id| rows.index_of(id)).unwrap_or(to);
            let mut raws = Vec::new();
            for ix in from.min(to)..=from.max(to) {
                if let Some(row) = rows.row(ix) {
                    raws.extend(Self::raws_of_row(&row.id, tree, loaded));
                }
            }
            self.set_keys(raws.into_iter(), true, loaded, tree);
            if self.anchor.is_none() {
                self.anchor = Some(node.id().clone());
            }
            return;
        }
        let on = !self.is_node_checked(&node, tree);
        self.set_keys(Self::node_raws(&node, tree).into_iter(), on, loaded, tree);
        self.anchor = Some(node.id().clone());
    }

    /// `selectAllLoadedKeys` without the anchor: every loaded key.
    pub fn select_all_loaded(&mut self, loaded: &KeyStore, tree: Option<&KeyTree>) {
        let raws: Vec<RawKey> = loaded.records().iter().map(|rec| rec.key_raw.clone()).collect();
        self.set_keys(raws.into_iter(), true, loaded, tree);
    }

    /// `resetCheckedKeys`.
    pub fn clear(&mut self) {
        self.checked.clear();
        self.group_counts.clear();
        self.anchor = None;
    }

    /// Keeps the checked keys that are in `keep` and still loaded (a partial expiry keeps the failed ones).
    pub fn retain(&mut self, keep: &HashSet<RawKey>, loaded: &KeyStore, tree: Option<&KeyTree>) {
        let before = self.checked.stored();
        self.checked.retain_stored(|raw| keep.contains(raw) && loaded.contains(raw));
        if self.checked.stored() != before {
            self.recount(tree);
        } else {
            self.sync(tree);
        }
    }

    /// `refreshSelectedGroupLeafCounts`: drops the keys that are no longer loaded. The counts are recomputed
    /// only when a key was dropped or the tree is not the one the counts were made for: an append never changes
    /// the counts of the checked leaves, so the common page costs one membership test per checked key and no
    /// tree walk.
    pub fn prune_unloaded(&mut self, loaded: &KeyStore, tree: Option<&KeyTree>) {
        let before = self.checked.stored();
        self.checked.retain_stored(|raw| loaded.contains(raw));
        if self.checked.stored() != before {
            self.recount(tree);
        } else {
            self.sync(tree);
        }
    }

    /// `onKeyRenamed` (`RKB:1593-1598`): the check moves from `old` to `new`. `new` must be loaded; the group
    /// counts of both paths are recomputed.
    pub fn rename(&mut self, old: &RawKey, new: &RawKey, loaded: &KeyStore, tree: Option<&KeyTree>) {
        if !self.checked.contains(old) {
            return;
        }
        self.checked.set(old, false);
        if loaded.contains(new) {
            self.checked.set(new, true);
        }
        self.recount(tree);
    }

    pub fn raws(&self) -> Vec<RawKey> {
        self.checked.stored_ids().cloned().collect()
    }
}
