//! The Redis key tree and selection (P5.2 Task 5, pure): the fixture replays `lib/redis/redisKeyTree.ts`
//! (scripts/gpui/redis-parity.mjs, section `tree`), the rest are the tree rules by hand.
//!
//! Vue: `redisKeyTree.ts`, `RedisKeyBrowser.vue:661-865`, `RedisKeyBrowser.{expansion,expiry}.spec.ts`.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

use dbx_app::redis::RedisKeyInfo;
use dbx_gpui::diagram::model::locale_compare;
use dbx_gpui::redis::keylist::{KeyStore, RawKey, SearchMode, SearchSpec};
use dbx_gpui::redis::tree::{
    build_snapshot, can_build_fuzzy_tree, flat_rows, group_id, leaf_id, row_mode, FlatRows, KeyTree, NodeRef,
    Selection, SnapshotConfig, TreeItem, FUZZY_TREE_MAX_KEYS,
};
use dbx_gpui::widgets::virtual_list::{CheckState, RowId, RowKind, RowSource};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/redis-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("redis-parity.json")
}

fn info(display: &str, raw: &str, ttl: i64) -> RedisKeyInfo {
    RedisKeyInfo {
        key_display: display.to_string(),
        key_raw: raw.to_string(),
        key_type: "string".into(),
        ttl,
        size: 0,
        value_preview: String::new(),
    }
}

/// A store of keys whose raw is their display text (the tree rules do not care about base64).
fn store_of(keys: &[&str]) -> KeyStore {
    let mut store = KeyStore::new();
    store.append_unique(keys.iter().map(|k| info(k, k, -1)).collect());
    store
}

fn all(store: &KeyStore) -> std::ops::Range<u32> {
    0..store.len() as u32
}

fn tree_of(store: &KeyStore, db: u32, sep: &str) -> KeyTree {
    KeyTree::build(store, all(store), db, sep)
}

fn ids(set: &[&str]) -> HashSet<RowId> {
    set.iter().map(|id| Arc::<str>::from(*id)).collect()
}

fn expand_all(tree: &KeyTree) -> HashSet<RowId> {
    tree.all_group_ids().into_iter().collect()
}

/// `(id, kind, label, depth, loadedLeafCount)` of every row, labels read from the tree or the store.
type RowTuple = (String, String, String, usize, Option<u32>);

fn tuples(rows: &FlatRows, tree: Option<&KeyTree>, store: &KeyStore) -> Vec<RowTuple> {
    (0..rows.len())
        .map(|ix| {
            let row = rows.row(ix).unwrap();
            let id = row.id.to_string();
            let (label, count) = match tree.and_then(|tree| tree.node(&id)) {
                Some(dbx_gpui::redis::tree::NodeView::Group { label, leaf_count }) => {
                    (label.to_string(), Some(leaf_count))
                }
                Some(dbx_gpui::redis::tree::NodeView::Leaf { label, .. }) => (label.to_string(), None),
                None => {
                    let raw = dbx_gpui::redis::tree::leaf_raw(&id).expect("a flat row is a leaf");
                    (store.get(raw).expect("loaded").display.to_string(), None)
                }
            };
            let kind = if matches!(row.kind, RowKind::Leaf) { "leaf" } else { "group" };
            (id, kind.to_string(), label, row.depth as usize, count)
        })
        .collect()
}

fn fixture_rows(rows: &Value) -> Vec<RowTuple> {
    rows.as_array()
        .expect("rows")
        .iter()
        .map(|r| {
            (
                r["id"].as_str().unwrap().to_string(),
                r["kind"].as_str().unwrap().to_string(),
                r["label"].as_str().unwrap().to_string(),
                r["depth"].as_u64().unwrap() as usize,
                r["loadedLeafCount"].as_u64().map(|n| n as u32),
            )
        })
        .collect()
}

fn id_set(v: &Value) -> HashSet<RowId> {
    v.as_array().unwrap().iter().map(|id| Arc::<str>::from(id.as_str().unwrap())).collect()
}

fn items_of(store: &KeyStore) -> Vec<TreeItem> {
    store
        .records()
        .iter()
        .map(|rec| TreeItem { raw: rec.key_raw.clone(), display: rec.display.clone(), ttl: rec.ttl })
        .collect()
}

#[test]
fn tree_cases_replay_fixture() {
    let f = fixture();
    let cases = f["tree"].as_array().expect("tree section");
    assert_eq!(cases.len(), 60);
    let mut replayed = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let db = case["db"].as_u64().unwrap() as u32;
        let sep = case["separator"].as_str().unwrap();
        let mut store = KeyStore::new();
        store.append_unique(
            case["keys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| info(k["display"].as_str().unwrap(), k["raw"].as_str().unwrap(), k["ttl"].as_i64().unwrap()))
                .collect(),
        );
        let tree = tree_of(&store, db, sep);

        let mut groups: Vec<String> = tree.all_group_ids().iter().map(|id| id.to_string()).collect();
        groups.sort();
        let expected_groups: Vec<String> =
            case["groups"].as_array().unwrap().iter().map(|g| g.as_str().unwrap().to_string()).collect();
        assert_eq!(groups, expected_groups, "{name}: group ids");

        assert_eq!(
            tuples(&tree.flatten(&HashSet::new()), Some(&tree), &store),
            fixture_rows(&case["collapsed"]),
            "{name}: collapsed"
        );
        assert_eq!(
            tuples(&tree.flatten(&expand_all(&tree)), Some(&tree), &store),
            fixture_rows(&case["expanded"]),
            "{name}: expanded"
        );
        if let Some(one) = case["oneGroup"].as_str() {
            assert_eq!(
                tuples(&tree.flatten(&ids(&[one])), Some(&tree), &store),
                fixture_rows(&case["one"]),
                "{name}: one group"
            );
        }
        for (id, raws) in case["groupRaws"].as_object().unwrap() {
            let got: Vec<String> = tree.group_key_raws(id).iter().map(|r| r.to_string()).collect();
            let want: Vec<String> = raws.as_array().unwrap().iter().map(|r| r.as_str().unwrap().to_string()).collect();
            assert_eq!(got, want, "{name}: group raws of {id}");
        }
        // `redisKeyNameCopyText`: the display text, never the raw.
        for (copy, key) in case["copy"].as_array().unwrap().iter().zip(case["keys"].as_array().unwrap()) {
            let id = leaf_id(db, key["raw"].as_str().unwrap());
            match tree.node(&id) {
                Some(dbx_gpui::redis::tree::NodeView::Leaf { display, .. }) => {
                    assert_eq!(display, copy.as_str().unwrap(), "{name}: copy")
                }
                other => panic!("{name}: leaf missing {other:?}"),
            }
        }

        // Two pages: build the first half, append the second.
        let split = case["paged"]["split"].as_u64().unwrap() as u32;
        let mut paged = KeyTree::build(&store, 0..split, db, sep);
        let mut added: Vec<String> =
            paged.append(&store, split..store.len() as u32, db, sep).iter().map(|id| id.to_string()).collect();
        added.sort();
        let want_added: Vec<String> =
            case["paged"]["added"].as_array().unwrap().iter().map(|g| g.as_str().unwrap().to_string()).collect();
        assert_eq!(added, want_added, "{name}: added group ids");
        assert_eq!(
            tuples(&paged.flatten(&expand_all(&paged)), Some(&paged), &store),
            fixture_rows(&case["paged"]["expanded"]),
            "{name}: paged"
        );

        // `buildRedisKeySnapshotCooperatively`.
        for snap in case["snapshots"].as_array().unwrap() {
            let c = &snap["config"];
            let cfg = SnapshotConfig {
                db,
                separator: sep.to_string(),
                flat_rows: c["flatRows"].as_bool().unwrap(),
                expand_all: c["expandAll"].as_bool().unwrap(),
                expanded: id_set(&c["expandedGroupIds"]),
                no_expiry_only: c["noExpiryOnly"].as_bool().unwrap(),
            };
            let built = build_snapshot(items_of(&store), &cfg);
            let shown = built.filtered.as_ref().or(built.tree.as_ref());
            assert_eq!(tuples(&built.rows, shown, &store), fixture_rows(&snap["rows"]), "{name}: snapshot {c}");
            assert_eq!(
                built.filtered_count as u64,
                snap["filteredKeyCount"].as_u64().unwrap(),
                "{name}: filtered count {c}"
            );
            let mut expanded: Vec<String> = built.expanded.iter().map(|id| id.to_string()).collect();
            expanded.sort();
            let want: Vec<String> =
                snap["expanded"].as_array().unwrap().iter().map(|g| g.as_str().unwrap().to_string()).collect();
            assert_eq!(expanded, want, "{name}: snapshot expanded {c}");
            replayed += 1;
        }
    }
    assert_eq!(replayed, 360);
}

#[test]
fn group_id_is_json_of_segments() {
    assert_eq!(group_id(3, &["a", "b"]), r#"group:3:["a","b"]"#);
    assert_eq!(group_id(0, &["", "x"]), r#"group:0:["","x"]"#);
    assert_eq!(leaf_id(3, "YQ=="), "leaf:3:YQ==");
    let store = store_of(&["a:b:c"]);
    let tree = tree_of(&store, 3, ":");
    let mut got: Vec<String> = tree.all_group_ids().iter().map(|id| id.to_string()).collect();
    got.sort();
    assert_eq!(got, vec![r#"group:3:["a","b"]"#.to_string(), r#"group:3:["a"]"#.to_string()]);
    assert_eq!(tree.group_paths(r#"group:3:["a","b"]"#), Some(vec!["a".to_string(), "b".to_string()]));
    assert_eq!(tree.group_paths("leaf:3:a:b:c"), None);
}

/// `expiry :1785`: a NUL inside a segment never merges two groups.
#[test]
fn nul_groups_are_isolated() {
    let store = store_of(&["a\u{0}b:one", "a:two", "a\u{0}:three", "a\u{0}b:four"]);
    let tree = tree_of(&store, 0, ":");
    let nul = "group:0:[\"a\\u0000b\"]";
    let plain = r#"group:0:["a"]"#;
    let trailing = "group:0:[\"a\\u0000\"]";
    assert_eq!(tree.group_leaf_count(nul), 2);
    assert_eq!(tree.group_leaf_count(plain), 1);
    assert_eq!(tree.group_leaf_count(trailing), 1);
    assert_eq!(tree.group_key_raws(plain).iter().map(|r| r.to_string()).collect::<Vec<_>>(), vec!["a:two"]);
    assert_eq!(tree.group_paths(nul), Some(vec!["a\u{0}b".to_string()]));
}

#[test]
fn groups_sort_before_leaves_then_locale() {
    let store = store_of(&["z:a", "a", "m", "b:c", "A", "Z", "B:x", "k10", "k2"]);
    let tree = tree_of(&store, 0, ":");
    let rows = tuples(&tree.flatten(&HashSet::new()), Some(&tree), &store);
    let labels: Vec<(&str, &str)> = rows.iter().map(|r| (r.1.as_str(), r.2.as_str())).collect();
    // ICU root order: a < A < b < B ... groups first.
    assert_eq!(
        labels,
        vec![
            ("group", "b"),
            ("group", "B"),
            ("group", "z"),
            ("leaf", "a"),
            ("leaf", "A"),
            ("leaf", "k10"),
            ("leaf", "k2"),
            ("leaf", "m"),
            ("leaf", "Z")
        ]
    );
}

#[test]
fn append_returns_added_groups() {
    let store = store_of(&["a:b:1", "a:b:2", "a:c:1", "x:1", "a:b:3"]);
    let mut tree = KeyTree::build(&store, 0..2, 0, ":");
    let added = tree.append(&store, 2..5, 0, ":");
    let names: Vec<String> = added.iter().map(|id| id.to_string()).collect();
    assert_eq!(names, vec![r#"group:0:["a","c"]"#.to_string(), r#"group:0:["x"]"#.to_string()]);
    assert_eq!(tree.group_leaf_count(r#"group:0:["a","b"]"#), 3);
    assert_eq!(tree.group_leaf_count(r#"group:0:["a"]"#), 4);
    // Appending the same slots again adds nothing: a key is unique by raw.
    assert!(tree.append(&store, 0..5, 0, ":").is_empty());
    assert_eq!(tree.group_leaf_count(r#"group:0:["a"]"#), 4);
}

/// `appendRedisKeysToTreeIndex` merges the sorted new nodes into the sorted level; it does not sort the whole level
/// again and never moves an existing node.
#[test]
fn append_page_merges_not_resorts() {
    let first: Vec<String> = (0..50_000).map(|i| format!("k{:06}", i * 2)).collect();
    let second: Vec<String> = (0..1_000).map(|i| format!("k{:06}", i * 98 + 1)).collect();
    let mut store = KeyStore::new();
    store.append_unique(first.iter().map(|k| info(k, k, -1)).collect());
    let mut tree = KeyTree::build(&store, all(&store), 0, ":");
    let before = tuples(&tree.flatten(&HashSet::new()), Some(&tree), &store);
    let n = store.len() as u32;
    store.append_unique(second.iter().map(|k| info(k, k, -1)).collect());
    let mut compares = 0usize;
    tree.append_by(&store, n..store.len() as u32, 0, ":", &mut |a, b| {
        compares += 1;
        locale_compare(a, b)
    });
    // m log m for the new nodes plus at most level + new for the merge, and one for the tail check.
    assert!(compares <= 51_000 + 1_000 * 10 + 1, "{compares} compares for 1,000 into 50,000");
    assert!(compares < 50_000 * 17 / 4, "far below a full re-sort: {compares}");
    let after = tuples(&tree.flatten(&HashSet::new()), Some(&tree), &store);
    assert_eq!(after.len(), 51_000);
    // Every existing row keeps its relative order.
    let existing: Vec<&RowTuple> = after.iter().filter(|row| first.contains(&row.2)).collect();
    assert_eq!(existing.iter().map(|r| &r.0).collect::<Vec<_>>(), before.iter().map(|r| &r.0).collect::<Vec<_>>());
    // And the level is sorted.
    for pair in after.windows(2) {
        assert_ne!(locale_compare(&pair[0].2, &pair[1].2), Ordering::Greater, "{:?} {:?}", pair[0], pair[1]);
    }
}

#[test]
fn empty_separator_makes_flat_leaves() {
    let store = store_of(&["a:b", "a:c", "plain"]);
    let tree = tree_of(&store, 0, "");
    assert!(tree.all_group_ids().is_empty());
    let rows = tuples(&tree.flatten(&HashSet::new()), Some(&tree), &store);
    assert_eq!(rows.iter().map(|r| r.2.as_str()).collect::<Vec<_>>(), vec!["a:b", "a:c", "plain"]);
    assert!(rows.iter().all(|r| r.1 == "leaf" && r.3 == 0));
}

#[test]
fn fuzzy_tree_limit_falls_back_to_flat() {
    assert_eq!(FUZZY_TREE_MAX_KEYS, 200_000);
    assert!(can_build_fuzzy_tree(200_000) && !can_build_fuzzy_tree(200_001));
    let fuzzy = SearchSpec { mode: SearchMode::Key, text: "a".into(), fuzzy: true };
    assert!(!row_mode(&fuzzy, 10).flat && row_mode(&fuzzy, 10).fuzzy_hierarchy);
    let big = row_mode(&fuzzy, 200_001);
    assert!(big.flat && big.fuzzy_limit_reached && !big.fuzzy_hierarchy);
    let regular = SearchSpec { mode: SearchMode::Key, text: "a*".into(), fuzzy: false };
    assert!(row_mode(&regular, 10).flat);
}

#[test]
fn flat_rows_are_depth_zero_leaves_in_store_order() {
    let store = store_of(&["b:1", "a:2", "c"]);
    let rows = flat_rows(&store, all(&store), 4);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.row(0).unwrap().id.as_ref(), "leaf:4:b:1");
    assert!(matches!(rows.row(1).unwrap().kind, RowKind::Leaf));
    assert_eq!(rows.row(2).unwrap().depth, 0);
    assert_eq!(rows.index_of(&Arc::from("leaf:4:c")), Some(2));
    assert_eq!(rows.index_of(&Arc::from("leaf:4:nope")), None);
}

// ------------------------------------------------------------------------------------------ selection

fn raw(s: &str) -> RawKey {
    Arc::from(s)
}

fn leaf(store: &KeyStore, db: u32, s: &str) -> NodeRef {
    assert!(store.contains(s), "{s} is loaded");
    NodeRef::Leaf { id: Arc::from(leaf_id(db, s)), raw: raw(s) }
}

/// R7: an unloaded raw never becomes checked, but a checked one can always be unchecked.
#[test]
fn selection_set_keys_only_loaded() {
    let store = store_of(&["a:1", "a:2"]);
    let tree = tree_of(&store, 0, ":");
    let mut sel = Selection::new();
    sel.set_keys([raw("a:1"), raw("ghost")].into_iter(), true, &store, Some(&tree));
    assert_eq!(sel.len(), 1);
    assert!(sel.is_checked(&raw("a:1")) && !sel.is_checked(&raw("ghost")));
    sel.set_keys([raw("a:1")].into_iter(), false, &store, Some(&tree));
    assert!(sel.is_empty());
    // A key that left the store stays uncheckable.
    let smaller = store_of(&["a:2"]);
    sel.set_keys([raw("a:1")].into_iter(), true, &smaller, Some(&tree));
    assert!(sel.is_empty());
}

#[test]
fn selection_group_counts_follow_ancestors() {
    let store = store_of(&["a:b:1", "a:b:2", "a:c", "x"]);
    let tree = tree_of(&store, 0, ":");
    let a: RowId = Arc::from(r#"group:0:["a"]"#);
    let ab: RowId = Arc::from(r#"group:0:["a","b"]"#);
    let mut sel = Selection::new();
    assert_eq!(sel.group_state(&a, 3), CheckState::None);
    sel.set_keys([raw("a:b:1")].into_iter(), true, &store, Some(&tree));
    assert_eq!((sel.group_count(&a), sel.group_count(&ab)), (1, 1));
    assert_eq!(sel.group_state(&ab, 2), CheckState::Partial);
    assert_eq!(sel.group_state(&a, 3), CheckState::Partial);
    sel.set_keys([raw("a:b:2"), raw("a:c")].into_iter(), true, &store, Some(&tree));
    assert_eq!(sel.group_state(&ab, 2), CheckState::All);
    assert_eq!(sel.group_state(&a, 3), CheckState::All);
    sel.set_keys([raw("a:b:2")].into_iter(), false, &store, Some(&tree));
    assert_eq!((sel.group_count(&a), sel.group_count(&ab)), (2, 1));
    // `toggleNodeCheck` on a folder checks every loaded key below it, then clears them.
    let mut sel = Selection::new();
    let rows = tree.flatten(&HashSet::new());
    sel.toggle_node(NodeRef::Group { id: a.clone() }, false, &rows, Some(&tree), &store);
    assert_eq!(sel.len(), 3);
    assert_eq!(sel.group_state(&a, tree.group_leaf_count(&a)), CheckState::All);
    sel.toggle_node(NodeRef::Group { id: a.clone() }, false, &rows, Some(&tree), &store);
    assert!(sel.is_empty());
}

/// `expiry :2600`: Shift checks the inclusive range of visible rows, folders contribute their loaded keys.
#[test]
fn selection_shift_range_is_inclusive_over_rows() {
    let store = store_of(&["a:1", "a:2", "b", "c", "d"]);
    let tree = tree_of(&store, 0, ":");
    let rows = tree.flatten(&HashSet::new());
    // Rows: group a, leaf b, leaf c, leaf d.
    assert_eq!(rows.len(), 4);
    let mut sel = Selection::new();
    sel.toggle_node(leaf(&store, 0, "b"), false, &rows, Some(&tree), &store);
    assert_eq!(sel.anchor().map(|id| id.to_string()), Some("leaf:0:b".to_string()));
    sel.toggle_node(leaf(&store, 0, "d"), true, &rows, Some(&tree), &store);
    let mut got: Vec<String> = sel.raws().iter().map(|r| r.to_string()).collect();
    got.sort();
    assert_eq!(got, vec!["b", "c", "d"]);
    // Back up over the folder: its two keys join the range, the anchor stays.
    sel.toggle_node(NodeRef::Group { id: Arc::from(r#"group:0:["a"]"#) }, true, &rows, Some(&tree), &store);
    assert_eq!(sel.len(), 5);
    assert_eq!(sel.anchor().map(|id| id.to_string()), Some("leaf:0:b".to_string()));
}

#[test]
fn selection_prunes_unloaded_keys() {
    let store = store_of(&["a:1", "a:2", "b"]);
    let tree = tree_of(&store, 0, ":");
    let mut sel = Selection::new();
    sel.select_all_loaded(&store, Some(&tree));
    assert_eq!(sel.len(), 3);
    let smaller = store_of(&["a:2", "b"]);
    let smaller_tree = tree_of(&smaller, 0, ":");
    sel.prune_unloaded(&smaller, Some(&smaller_tree));
    assert_eq!(sel.len(), 2);
    assert_eq!(sel.group_count(&Arc::from(r#"group:0:["a"]"#)), 1);
    let keep: HashSet<RawKey> = [raw("b")].into_iter().collect();
    sel.retain(&keep, &smaller, Some(&smaller_tree));
    assert_eq!(sel.raws(), vec![raw("b")]);
    assert_eq!(sel.group_count(&Arc::from(r#"group:0:["a"]"#)), 0);
}

/// `onKeyRenamed` (`RKB:1593-1598`): the check moves to the new raw and the folder counts follow.
#[test]
fn rename_keeps_the_check_under_the_new_raw() {
    let mut store = store_of(&["a:b", "a:c", "x"]);
    let tree = tree_of(&store, 0, ":");
    let a: RowId = Arc::from(r#"group:0:["a"]"#);
    let mut sel = Selection::new();
    sel.set_keys([raw("a:b"), raw("x")].into_iter(), true, &store, Some(&tree));
    assert_eq!(sel.group_count(&a), 1);
    // The slot changes identity in place, as `KeyList::rename_key` does.
    assert!(store.rename("a:b", raw("a:b2"), Arc::from("a:b2")));
    sel.rename(&raw("a:b"), &raw("a:b2"), &store, Some(&tree));
    let mut got: Vec<String> = sel.raws().iter().map(|r| r.to_string()).collect();
    got.sort();
    assert_eq!(got, vec!["a:b2", "x"]);
    // The rebuilt tree counts the renamed key under the same folder.
    let rebuilt = tree_of(&store, 0, ":");
    sel.prune_unloaded(&store, Some(&rebuilt));
    assert_eq!(sel.group_count(&a), 1);
    assert!(sel.is_checked(&raw("a:b2")) && !sel.is_checked(&raw("a:b")));
    // An unchecked key stays unchecked.
    assert!(store.rename("a:c", raw("a:c2"), Arc::from("a:c2")));
    sel.rename(&raw("a:c"), &raw("a:c2"), &store, Some(&rebuilt));
    assert_eq!(sel.len(), 2);
}

/// `expiry :1927`: a half-selected folder stays Partial when a later page adds keys under it.
#[test]
fn selection_partial_survives_later_page() {
    let mut store = store_of(&["a:1", "a:2"]);
    let mut tree = tree_of(&store, 0, ":");
    let a: RowId = Arc::from(r#"group:0:["a"]"#);
    let mut sel = Selection::new();
    sel.set_keys([raw("a:1"), raw("a:2")].into_iter(), true, &store, Some(&tree));
    assert_eq!(sel.group_state(&a, tree.group_leaf_count(&a)), CheckState::All);
    let n = store.len() as u32;
    store.append_unique(vec![info("a:3", "a:3", -1)]);
    tree.append(&store, n..store.len() as u32, 0, ":");
    assert_eq!(tree.group_leaf_count(&a), 3);
    assert_eq!(sel.group_state(&a, tree.group_leaf_count(&a)), CheckState::Partial);
    sel.prune_unloaded(&store, Some(&tree));
    assert_eq!(sel.group_count(&a), 2);
}

#[test]
fn select_all_then_clear() {
    let store = store_of(&["a:1", "b:2", "c"]);
    let tree = tree_of(&store, 0, ":");
    let mut sel = Selection::new();
    sel.select_all_loaded(&store, Some(&tree));
    assert_eq!(sel.len(), store.len());
    assert_eq!(sel.group_state(&Arc::from(r#"group:0:["b"]"#), 1), CheckState::All);
    sel.clear();
    assert!(sel.is_empty() && sel.anchor().is_none());
    assert_eq!(sel.group_state(&Arc::from(r#"group:0:["b"]"#), 1), CheckState::None);
    // Without a tree (flat rows) there are no folder counts, only keys.
    sel.select_all_loaded(&store, None);
    assert_eq!(sel.len(), 3);
}
