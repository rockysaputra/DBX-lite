//! The key namespace tree of the Redis browser (P5.2 Task 5): the arena tree and its flat rows
//! (`lib/redis/redisKeyTree.ts`) and the folder-aware selection (`RKB:661-792`). Pure, no GPUI.

pub mod model;
pub mod rows;
pub mod selection;

pub use model::{
    build_snapshot, can_build_fuzzy_tree, flat_rows, flat_rows_of, group_id, leaf_id, leaf_raw, FlatRows, KeyTree,
    NodeIx, NodeView, Snapshot, SnapshotConfig, TreeItem, FUZZY_TREE_MAX_KEYS,
};
pub use rows::{row_mode, RowMode};
pub use selection::{NodeRef, Selection};
