//! The key namespace tree (`lib/redis/redisKeyTree.ts`): an arena of group and leaf nodes built from the
//! loaded keys, merged page by page, flattened into the visible rows.
//!
//! Memory (review focus 3, 200,000 keys): a node stores its parent index and either the group's id, label and
//! children, or the leaf's raw and display (the same `Arc`s the key store holds). A leaf has no id string of
//! its own: `leaf:{db}:{raw}` is built where a row needs it, and the leaf map is keyed by the shared raw. Paths
//! and ancestors are rebuilt by walking parent indexes; a leaf's label is a suffix of its display. Everything
//! here is `Send`, so a build can run on a background thread.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::diagram::model::locale_compare;
use crate::redis::keylist::{KeyStore, RawKey};
use crate::widgets::virtual_list::{RowId, RowKind, RowMeta, RowSource};

/// `REDIS_FUZZY_TREE_MAX_KEYS` (`RKT:3-6`).
pub const FUZZY_TREE_MAX_KEYS: usize = 200_000;

/// `canBuildRedisFuzzyTree`.
pub fn can_build_fuzzy_tree(n: usize) -> bool {
    n <= FUZZY_TREE_MAX_KEYS
}

/// `buildGroupId`: `group:{db}:` and `JSON.stringify(segments)`.
pub fn group_id(db: u32, segments: &[&str]) -> String {
    format!("group:{db}:{}", serde_json::to_string(segments).unwrap_or_default())
}

/// `buildLeafId`.
pub fn leaf_id(db: u32, raw: &str) -> String {
    format!("leaf:{db}:{raw}")
}

/// The raw of a leaf id (`leaf:{db}:{raw}`); `None` for a group id. A raw is base64, so it holds no colon.
pub fn leaf_raw(id: &str) -> Option<&str> {
    id.strip_prefix("leaf:")?.split_once(':').map(|(_, raw)| raw)
}

/// The raw of a leaf id when the id names `db`.
fn leaf_raw_in(id: &str, db: u32) -> Option<&str> {
    let (id_db, raw) = id.strip_prefix("leaf:")?.split_once(':')?;
    (id_db.parse::<u32>() == Ok(db)).then_some(raw)
}

pub type NodeIx = u32;
const NONE: NodeIx = NodeIx::MAX;

/// What the tree needs of one key.
#[derive(Clone)]
pub struct TreeItem {
    pub raw: RawKey,
    pub display: Arc<str>,
    pub ttl: i64,
}

/// Key text never reaches a log or a panic message: `Debug` carries lengths and the TTL only.
impl fmt::Debug for TreeItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TreeItem")
            .field("raw_len", &self.raw.len())
            .field("display_len", &self.display.len())
            .field("ttl", &self.ttl)
            .finish()
    }
}

enum Body {
    Group { id: RowId, label: Arc<str>, children: Vec<NodeIx>, leaf_count: u32 },
    Leaf { raw: RawKey, display: Arc<str>, label_start: u32 },
}

struct Node {
    parent: NodeIx,
    body: Body,
}

impl Node {
    fn is_group(&self) -> bool {
        matches!(self.body, Body::Group { .. })
    }

    fn group_id(&self) -> Option<&RowId> {
        match &self.body {
            Body::Group { id, .. } => Some(id),
            Body::Leaf { .. } => None,
        }
    }

    fn label(&self) -> &str {
        match &self.body {
            Body::Group { label, .. } => label,
            Body::Leaf { display, label_start, .. } => &display[*label_start as usize..],
        }
    }
}

/// The id to node maps: groups by id, leaves by raw. Behind a lock so the rows a flatten produced keep reading
/// it while the tree appends (the arena only grows, so a node index never changes meaning).
#[derive(Default)]
struct Ids {
    groups: HashMap<RowId, NodeIx>,
    leaves: HashMap<RawKey, NodeIx>,
}

impl Ids {
    fn get(&self, id: &str, db: u32) -> Option<NodeIx> {
        if id.starts_with("leaf:") {
            self.leaves.get(leaf_raw_in(id, db)?).copied()
        } else {
            self.groups.get(id).copied()
        }
    }
}

/// A node as the pane draws it.
#[derive(Clone, Copy)]
pub enum NodeView<'a> {
    Group { label: &'a str, leaf_count: u32 },
    Leaf { raw: &'a RawKey, display: &'a str, label: &'a str },
}

impl fmt::Debug for NodeView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeView::Group { label, leaf_count } => {
                f.debug_struct("Group").field("label_len", &label.len()).field("leaf_count", leaf_count).finish()
            }
            NodeView::Leaf { raw, display, label } => f
                .debug_struct("Leaf")
                .field("raw_len", &raw.len())
                .field("display_len", &display.len())
                .field("label_len", &label.len())
                .finish(),
        }
    }
}

/// A tree node named by what identifies it: a leaf by its raw, a group by its id.
#[derive(Clone, PartialEq, Eq)]
pub enum NodeRef {
    Leaf(RawKey),
    Group(RowId),
}

impl fmt::Debug for NodeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeRef::Leaf(raw) => f.debug_struct("Leaf").field("raw_len", &raw.len()).finish(),
            NodeRef::Group(id) => f.debug_struct("Group").field("id_len", &id.len()).finish(),
        }
    }
}

pub struct KeyTree {
    uid: u64,
    db: u32,
    nodes: Vec<Node>,
    root: Vec<NodeIx>,
    ids: Arc<RwLock<Ids>>,
}

impl Default for KeyTree {
    fn default() -> Self {
        static NEXT_UID: AtomicU64 = AtomicU64::new(1);
        KeyTree {
            uid: NEXT_UID.fetch_add(1, AtomicOrdering::Relaxed),
            db: 0,
            nodes: Vec::new(),
            root: Vec::new(),
            ids: Arc::default(),
        }
    }
}

fn read_ids(ids: &RwLock<Ids>) -> RwLockReadGuard<'_, Ids> {
    ids.read().unwrap_or_else(|e| e.into_inner())
}

fn write_ids(ids: &RwLock<Ids>) -> RwLockWriteGuard<'_, Ids> {
    ids.write().unwrap_or_else(|e| e.into_inner())
}

/// `compareRedisTreeNodes`: groups first, then the label.
fn compare_nodes(a: &Node, b: &Node, cmp: &mut dyn FnMut(&str, &str) -> Ordering) -> Ordering {
    match (a.is_group(), b.is_group()) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => cmp(a.label(), b.label()),
    }
}

impl KeyTree {
    pub fn new() -> Self {
        Self::default()
    }

    /// `createRedisKeyTreeIndex`.
    pub fn build(store: &KeyStore, indices: impl Iterator<Item = u32>, db: u32, separator: &str) -> KeyTree {
        let mut tree = KeyTree::new();
        tree.append_items(items_of(store, indices), db, separator, &mut locale_compare);
        tree
    }

    /// `createRedisKeyTreeIndex` over owned items (the background build).
    pub fn build_items(items: impl Iterator<Item = TreeItem>, db: u32, separator: &str) -> KeyTree {
        let mut tree = KeyTree::new();
        tree.append_items(items, db, separator, &mut locale_compare);
        tree
    }

    /// `appendRedisKeysToTreeIndex`: the new nodes of each touched level are sorted (groups first, then
    /// `locale_compare` on the label) and merged into the level in O(level + new). Returns the added group ids.
    pub fn append(&mut self, store: &KeyStore, range: Range<u32>, db: u32, separator: &str) -> Vec<RowId> {
        self.append_by(store, range, db, separator, &mut locale_compare)
    }

    /// [`Self::append`] with the label comparator injected (a counting comparator in the scale test).
    pub fn append_by(
        &mut self,
        store: &KeyStore,
        range: Range<u32>,
        db: u32,
        separator: &str,
        cmp: &mut dyn FnMut(&str, &str) -> Ordering,
    ) -> Vec<RowId> {
        self.append_items(items_of(store, range), db, separator, cmp)
    }

    pub fn append_items(
        &mut self,
        items: impl Iterator<Item = TreeItem>,
        db: u32,
        separator: &str,
        cmp: &mut dyn FnMut(&str, &str) -> Ordering,
    ) -> Vec<RowId> {
        self.db = db;
        // Level (parent index) -> its length before this call: everything after it is new.
        let mut touched: HashMap<NodeIx, usize> = HashMap::new();
        let mut added = Vec::new();
        let mut buf = String::new();
        {
            let ids = Arc::clone(&self.ids);
            let mut ids = write_ids(&ids);
            for item in items {
                self.insert(&mut ids, item, db, separator, &mut touched, &mut added, &mut buf);
            }
        }
        let mut levels: Vec<(NodeIx, usize)> = touched.into_iter().collect();
        // A stable order keeps the result independent of the hash order.
        levels.sort_unstable();
        for (parent, old_len) in levels {
            self.merge_level(parent, old_len, cmp);
        }
        added
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &mut self,
        ids: &mut Ids,
        item: TreeItem,
        db: u32,
        separator: &str,
        touched: &mut HashMap<NodeIx, usize>,
        added: &mut Vec<RowId>,
        buf: &mut String,
    ) {
        use std::fmt::Write as _;
        let TreeItem { raw, display, .. } = item;
        if ids.leaves.contains_key(&*raw) {
            return;
        }
        let segments: Vec<&str> =
            if separator.is_empty() { vec![&display] } else { display.split(separator).collect() };
        let last = segments.len() - 1;
        let mut parent = NONE;
        let mut path_json = String::new();
        let mut ancestors: Vec<NodeIx> = Vec::with_capacity(last);
        for (depth, segment) in segments[..last].iter().enumerate() {
            if depth > 0 {
                path_json.push(',');
            }
            path_json.push_str(&serde_json::to_string(segment).unwrap_or_default());
            buf.clear();
            let _ = write!(buf, "group:{db}:[{path_json}]");
            let ix = match ids.groups.get(buf.as_str()) {
                Some(&ix) => ix,
                None => {
                    let id: RowId = Arc::from(buf.as_str());
                    let ix = self.nodes.len() as NodeIx;
                    self.nodes.push(Node {
                        parent,
                        body: Body::Group {
                            id: id.clone(),
                            label: Arc::from(*segment),
                            children: Vec::new(),
                            leaf_count: 0,
                        },
                    });
                    ids.groups.insert(id.clone(), ix);
                    self.push_child(parent, ix, touched);
                    added.push(id);
                    ix
                }
            };
            ancestors.push(ix);
            parent = ix;
        }
        for &ix in &ancestors {
            if let Body::Group { leaf_count, .. } = &mut self.nodes[ix as usize].body {
                *leaf_count += 1;
            }
        }
        let label = segments[last];
        let label_start = (display.len() - label.len()) as u32;
        let ix = self.nodes.len() as NodeIx;
        ids.leaves.insert(raw.clone(), ix);
        self.nodes.push(Node { parent, body: Body::Leaf { raw, display, label_start } });
        self.push_child(parent, ix, touched);
    }

    fn level_mut(&mut self, parent: NodeIx) -> &mut Vec<NodeIx> {
        if parent == NONE {
            return &mut self.root;
        }
        match &mut self.nodes[parent as usize].body {
            Body::Group { children, .. } => children,
            Body::Leaf { .. } => unreachable!("a leaf has no children"),
        }
    }

    fn push_child(&mut self, parent: NodeIx, child: NodeIx, touched: &mut HashMap<NodeIx, usize>) {
        let level = self.level_mut(parent);
        touched.entry(parent).or_insert(level.len());
        level.push(child);
    }

    /// Sorts `level[old_len..]` (stable) and merges it into the sorted `level[..old_len]`; the existing node
    /// wins a tie, so the result equals a stable sort of the whole level.
    fn merge_level(&mut self, parent: NodeIx, old_len: usize, cmp: &mut dyn FnMut(&str, &str) -> Ordering) {
        let mut level = std::mem::take(self.level_mut(parent));
        let mut new = level.split_off(old_len);
        if new.is_empty() {
            *self.level_mut(parent) = level;
            return;
        }
        let nodes = &self.nodes;
        new.sort_by(|a, b| compare_nodes(&nodes[*a as usize], &nodes[*b as usize], cmp));
        let merged = if level.is_empty() {
            new
        } else if compare_nodes(&nodes[*level.last().unwrap() as usize], &nodes[new[0] as usize], cmp)
            != Ordering::Greater
        {
            // The common case of Load more on a sorted tail: nothing interleaves.
            level.extend(new);
            level
        } else {
            let mut merged = Vec::with_capacity(level.len() + new.len());
            let (mut i, mut j) = (0, 0);
            while i < level.len() && j < new.len() {
                if compare_nodes(&nodes[level[i] as usize], &nodes[new[j] as usize], cmp) != Ordering::Greater {
                    merged.push(level[i]);
                    i += 1;
                } else {
                    merged.push(new[j]);
                    j += 1;
                }
            }
            merged.extend_from_slice(&level[i..]);
            merged.extend_from_slice(&new[j..]);
            merged
        };
        *self.level_mut(parent) = merged;
    }

    fn ix_of(&self, id: &str) -> Option<NodeIx> {
        read_ids(&self.ids).get(id, self.db)
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn root_len(&self) -> usize {
        self.root.len()
    }

    pub fn contains_group(&self, id: &str) -> bool {
        self.ix_of(id).is_some_and(|ix| self.nodes[ix as usize].is_group())
    }

    pub fn node(&self, id: &str) -> Option<NodeView<'_>> {
        let node = &self.nodes[self.ix_of(id)? as usize];
        Some(match &node.body {
            Body::Group { label, leaf_count, .. } => NodeView::Group { label, leaf_count: *leaf_count },
            Body::Leaf { raw, display, label_start } => {
                NodeView::Leaf { raw, display, label: &display[*label_start as usize..] }
            }
        })
    }

    /// `updateRedisKeyTreeLeafMetadata`: the tree keeps no metadata (rows read the key store), so this only
    /// says whether the leaf is in the tree.
    pub fn update_leaf_metadata(&mut self, raw: &str) -> bool {
        read_ids(&self.ids).leaves.contains_key(raw)
    }

    /// The group's `pathSegments`.
    pub fn group_paths(&self, id: &str) -> Option<Vec<String>> {
        let mut ix = self.ix_of(id)?;
        if !self.nodes[ix as usize].is_group() {
            return None;
        }
        let mut path = Vec::new();
        while ix != NONE {
            let node = &self.nodes[ix as usize];
            path.push(node.label().to_string());
            ix = node.parent;
        }
        path.reverse();
        Some(path)
    }

    /// `loadedLeafCount`: the loaded leaves below the group.
    pub fn group_leaf_count(&self, id: &str) -> u32 {
        match self.node(id) {
            Some(NodeView::Group { leaf_count, .. }) => leaf_count,
            _ => 0,
        }
    }

    /// `collectRedisGroupKeyRaws`: the raws below the group, in the rendered tree order.
    pub fn group_key_raws(&self, id: &str) -> Vec<RawKey> {
        let Some(ix) = self.ix_of(id) else { return Vec::new() };
        let Body::Group { children, .. } = &self.nodes[ix as usize].body else { return Vec::new() };
        let mut out = Vec::new();
        let mut stack: Vec<NodeIx> = children.iter().rev().copied().collect();
        while let Some(ix) = stack.pop() {
            match &self.nodes[ix as usize].body {
                Body::Leaf { raw, .. } => out.push(raw.clone()),
                Body::Group { children, .. } => stack.extend(children.iter().rev().copied()),
            }
        }
        out
    }

    /// The ids of the groups above a node, root first.
    fn ancestors_of_ix(&self, ix: NodeIx) -> Vec<RowId> {
        let mut out = Vec::new();
        let mut parent = self.nodes[ix as usize].parent;
        while parent != NONE {
            let node = &self.nodes[parent as usize];
            out.extend(node.group_id().cloned());
            parent = node.parent;
        }
        out.reverse();
        out
    }

    /// The ids of the groups above a leaf, root first (`ancestorGroupIdsByKeyRaw`); empty for an unknown leaf.
    pub fn ancestors_of_id(&self, leaf: &str) -> Vec<RowId> {
        self.ix_of(leaf).map(|ix| self.ancestors_of_ix(ix)).unwrap_or_default()
    }

    /// [`Self::ancestors_of_id`] for a raw (`ancestorGroupIdsByKeyRaw`): one map lookup, no id string.
    pub fn ancestors_of(&self, raw: &str) -> Vec<RowId> {
        let ix = read_ids(&self.ids).leaves.get(raw).copied();
        ix.map(|ix| self.ancestors_of_ix(ix)).unwrap_or_default()
    }

    /// Names this tree instance: a selection's group counts are valid for one tree (appends keep it).
    pub fn uid(&self) -> u64 {
        self.uid
    }

    pub fn db(&self) -> u32 {
        self.db
    }

    pub fn all_group_ids(&self) -> Vec<RowId> {
        self.nodes.iter().filter_map(|node| node.group_id().cloned()).collect()
    }

    /// `flattenVisibleRedisKeyTree`. The rows record each visible node's position by node index.
    pub fn flatten(&self, expanded: &HashSet<RowId>) -> FlatRows {
        let mut rows = Vec::new();
        let mut pos = vec![NONE; self.nodes.len()];
        let mut stack: Vec<(NodeIx, u16)> = self.root.iter().rev().map(|&ix| (ix, 0)).collect();
        while let Some((ix, depth)) = stack.pop() {
            pos[ix as usize] = rows.len() as u32;
            match &self.nodes[ix as usize].body {
                Body::Leaf { raw, .. } => {
                    rows.push(FlatRow { target: Target::Leaf(raw.clone()), depth, kind: RowKind::Leaf })
                }
                Body::Group { id, children, .. } => {
                    let open = expanded.contains(id);
                    rows.push(FlatRow {
                        target: Target::Group(id.clone()),
                        depth,
                        kind: RowKind::Group { expanded: open },
                    });
                    if open {
                        stack.extend(children.iter().rev().map(|&child| (child, depth.saturating_add(1))));
                    }
                }
            }
        }
        FlatRows { db: self.db, rows, lookup: Lookup::Tree { pos, ids: Arc::clone(&self.ids) } }
    }
}

fn items_of<'a>(store: &'a KeyStore, indices: impl Iterator<Item = u32> + 'a) -> impl Iterator<Item = TreeItem> + 'a {
    indices.map(|ix| {
        let rec = store.record(ix);
        TreeItem { raw: rec.key_raw.clone(), display: rec.display.clone(), ttl: rec.ttl }
    })
}

/// What a row points at: a leaf by its raw (the store's `Arc`), a group by its id. A leaf's row id is built
/// when the list asks for it.
#[derive(Clone)]
enum Target {
    Leaf(RawKey),
    Group(RowId),
}

#[derive(Clone)]
struct FlatRow {
    target: Target,
    depth: u16,
    kind: RowKind,
}

/// Row ids are key text: `Debug` carries the depth and the kind only.
impl fmt::Debug for FlatRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlatRow").field("depth", &self.depth).field("kind", &self.kind).finish()
    }
}

impl FlatRow {
    fn id(&self, db: u32) -> RowId {
        match &self.target {
            Target::Leaf(raw) => {
                use std::fmt::Write as _;
                let mut id = String::with_capacity("leaf:4294967295:".len() + raw.len());
                let _ = write!(id, "leaf:{db}:{raw}");
                Arc::from(id)
            }
            Target::Group(id) => id.clone(),
        }
    }
}

/// How `index_of` finds a row. A tree's rows keep a position per node index and read the tree's id maps (one
/// lookup, no map built per source). A flat list builds a raw to position map on the first `index_of`.
enum Lookup {
    Tree { pos: Vec<u32>, ids: Arc<RwLock<Ids>> },
    Flat(OnceLock<HashMap<RawKey, u32>>),
}

/// The visible rows. Self-contained (a handle on the id maps, never the tree), so the pane can mutate its tree
/// while the list still holds the old source; a node added later has no position in the old rows.
pub struct FlatRows {
    db: u32,
    rows: Vec<FlatRow>,
    lookup: Lookup,
}

impl FlatRows {
    pub fn empty() -> FlatRows {
        FlatRows { db: 0, rows: Vec::new(), lookup: Lookup::Flat(OnceLock::new()) }
    }

    /// The row ids in order, built one at a time (a leaf id is `leaf:{db}:{raw}`).
    pub fn ids(&self) -> impl Iterator<Item = RowId> + '_ {
        self.rows.iter().map(|row| row.id(self.db))
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

impl RowSource for FlatRows {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn row(&self, ix: usize) -> Option<RowMeta> {
        self.rows.get(ix).map(|row| RowMeta { id: row.id(self.db), depth: row.depth, kind: row.kind })
    }

    fn index_of(&self, id: &RowId) -> Option<usize> {
        match &self.lookup {
            Lookup::Tree { pos, ids } => {
                let ix = read_ids(ids).get(id, self.db)?;
                let at = *pos.get(ix as usize)?;
                (at != NONE).then_some(at as usize)
            }
            Lookup::Flat(map) => {
                let raw = leaf_raw_in(id, self.db)?;
                let map = map.get_or_init(|| {
                    self.rows
                        .iter()
                        .enumerate()
                        .filter_map(|(ix, row)| match &row.target {
                            Target::Leaf(raw) => Some((raw.clone(), ix as u32)),
                            Target::Group(_) => None,
                        })
                        .collect()
                });
                map.get(raw).map(|ix| *ix as usize)
            }
        }
    }
}

/// `redisKeyToFlatTreeRow` for every item: depth 0 leaves. A row holds the store's raw `Arc`, no id string.
pub fn flat_rows_of(items: impl Iterator<Item = TreeItem>, db: u32) -> FlatRows {
    FlatRows {
        db,
        rows: items.map(|item| FlatRow { target: Target::Leaf(item.raw), depth: 0, kind: RowKind::Leaf }).collect(),
        lookup: Lookup::Flat(OnceLock::new()),
    }
}

/// `redisKeyToFlatTreeRow` over loaded records.
pub fn flat_rows(store: &KeyStore, indices: impl Iterator<Item = u32>, db: u32) -> FlatRows {
    flat_rows_of(items_of(store, indices), db)
}

/// What [`build_snapshot`] builds (`buildRedisKeySnapshotCooperatively`'s config).
#[derive(Clone)]
pub struct SnapshotConfig {
    pub db: u32,
    pub separator: String,
    pub flat_rows: bool,
    pub expand_all: bool,
    pub expanded: HashSet<RowId>,
    pub no_expiry_only: bool,
}

/// The expanded group ids hold key segments: `Debug` carries the count only.
impl fmt::Debug for SnapshotConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnapshotConfig")
            .field("db", &self.db)
            .field("separator_len", &self.separator.len())
            .field("flat_rows", &self.flat_rows)
            .field("expand_all", &self.expand_all)
            .field("expanded", &self.expanded.len())
            .field("no_expiry_only", &self.no_expiry_only)
            .finish()
    }
}

/// The complete rows of a Fetch All or a full rebuild.
pub struct Snapshot {
    /// The base tree every later append merges into (`None` for flat rows).
    pub tree: Option<KeyTree>,
    /// The no-expiry projection tree, a separate tree so the base tree stays the append base (`RKB:377-380`).
    pub filtered: Option<KeyTree>,
    pub expanded: HashSet<RowId>,
    pub rows: FlatRows,
    /// `filteredKeyCount`: the keys the visible list shows.
    pub filtered_count: usize,
}

/// `buildRedisKeySnapshotCooperatively`, without the yielding: the pane runs it on a background task for large
/// key sets, and the fixture replay and the small inline rebuild call the same function.
pub fn build_snapshot(items: Vec<TreeItem>, cfg: &SnapshotConfig) -> Snapshot {
    let kept = |item: &TreeItem| !cfg.no_expiry_only || item.ttl == -1;
    let filtered_count = items.iter().filter(|item| kept(item)).count();
    if cfg.flat_rows {
        let rows = flat_rows_of(items.into_iter().filter(kept), cfg.db);
        return Snapshot { tree: None, filtered: None, expanded: HashSet::new(), rows, filtered_count };
    }
    let (tree, filtered) = if cfg.no_expiry_only {
        let filtered =
            KeyTree::build_items(items.iter().filter(|item| item.ttl == -1).cloned(), cfg.db, &cfg.separator);
        (KeyTree::build_items(items.into_iter(), cfg.db, &cfg.separator), Some(filtered))
    } else {
        (KeyTree::build_items(items.into_iter(), cfg.db, &cfg.separator), None)
    };
    let expanded: HashSet<RowId> = if cfg.expand_all {
        tree.all_group_ids().into_iter().collect()
    } else {
        cfg.expanded.iter().filter(|id| tree.contains_group(id)).cloned().collect()
    };
    let rows = filtered.as_ref().unwrap_or(&tree).flatten(&expanded);
    Snapshot { tree: Some(tree), filtered, expanded, rows, filtered_count }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_id_is_json_of_segments() {
        assert_eq!(group_id(3, &["a", "b"]), r#"group:3:["a","b"]"#);
        assert_eq!(group_id(0, &[""]), r#"group:0:[""]"#);
        assert_eq!(group_id(1, &["a\u{0}b"]), "group:1:[\"a\\u0000b\"]");
        assert_eq!(leaf_id(2, "YQ=="), "leaf:2:YQ==");
        assert_eq!(leaf_raw("leaf:2:YQ=="), Some("YQ=="));
        assert_eq!(leaf_raw("group:2:[]"), None);
    }

    #[test]
    fn leaf_raw_in_checks_the_db() {
        assert_eq!(leaf_raw_in("leaf:2:YQ==", 2), Some("YQ=="));
        assert_eq!(leaf_raw_in("leaf:2:YQ==", 3), None);
        assert_eq!(leaf_raw_in("group:2:[]", 2), None);
    }

    #[test]
    fn fuzzy_limit_boundary() {
        assert!(can_build_fuzzy_tree(200_000));
        assert!(!can_build_fuzzy_tree(200_001));
    }
}
