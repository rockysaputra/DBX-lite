//! P5.2 Task 5 scale tests. Their own binary: it installs a counting `#[global_allocator]` (allocation count per
//! thread, live bytes process wide). The tests share one lock so a neighbour never lands in a measurement.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbx_app::redis::RedisKeyInfo;
use dbx_gpui::redis::keylist::KeyStore;
use dbx_gpui::redis::tree::{build_snapshot, flat_rows, KeyTree, Selection, SnapshotConfig, TreeItem};
use dbx_gpui::widgets::virtual_list::{RowId, RowSource};

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LIVE.fetch_add(new_size as isize - layout.size() as isize, Ordering::Relaxed);
        let _ = ALLOCS.try_with(|count| count.set(count.get() + 1));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

static LOCK: Mutex<()> = Mutex::new(());

fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}

fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

/// 40-byte display names in `app:<shard>:<n>` shape; the raw is a 54-byte base64-like string.
fn keys(n: usize) -> Vec<RedisKeyInfo> {
    (0..n)
        .map(|i| {
            let display = format!("app:{:03}:{:06}:{:0>25}", i % 500, i, i * 7919);
            assert_eq!(display.len(), 40);
            RedisKeyInfo {
                key_raw: format!("{:A<54}", format!("{i:x}")),
                key_display: display,
                key_type: "string".into(),
                ttl: -1,
                size: 0,
                value_preview: String::new(),
            }
        })
        .collect()
}

const MIB: isize = 1024 * 1024;

fn more_keys(first: usize, n: usize) -> Vec<RedisKeyInfo> {
    (first..first + n)
        .map(|n| RedisKeyInfo {
            key_raw: format!("{n:A<54}"),
            key_display: format!("app:{:03}:{:06}:{:0>25}", n % 500, n, n * 7919),
            key_type: "string".into(),
            ttl: -1,
            size: 0,
            value_preview: String::new(),
        })
        .collect()
}

/// Review focus 3: 200,000 keys of 40 bytes cost the store, the tree and the fully expanded rows under 120 MiB.
/// A raw has five owners (the store's record and map key, the leaf node, the tree's leaf map and the expanded
/// row), all clones of one `Arc`: the tree and the rows hold no second copy of the bytes (a leaf id is built
/// where a row needs it).
#[test]
fn heap_flat_for_200k_tree() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let input = keys(200_000);
    let before = live();
    let mut store = KeyStore::new();
    store.append_unique(input);
    assert_eq!(store.len(), 200_000);
    let store_bytes = live() - before;
    let tree = KeyTree::build(&store, 0..store.len() as u32, 0, ":");
    let tree_bytes = live() - before - store_bytes;
    let expanded: HashSet<RowId> = tree.all_group_ids().into_iter().collect();
    let rows = tree.flatten(&expanded);
    let used = live() - before;
    assert!(rows.len() >= 200_000);
    assert!(used < 120 * MIB, "{} MiB for 200,000 keys", used / MIB);
    for rec in store.records().iter().step_by(997) {
        assert!(Arc::strong_count(&rec.key_raw) <= 5, "raw has {} owners", Arc::strong_count(&rec.key_raw));
    }
    assert_eq!(Arc::strong_count(&store.records()[0].key_raw), 5);
    // The tree's cost per key (this data makes a group per key: two nodes, two id strings, two map entries).
    // A leaf holds no id string of its own; a copy of the 54-byte raw would add about 90 bytes a key.
    let per_key = tree_bytes / 200_000;
    assert!(per_key < 400, "{per_key} bytes per key in the tree");
    drop((rows, tree, store));
}

/// `row` builds a leaf's id (a presized string and its `Arc`: two allocations) and a group's clones its `Arc`; `index_of` allocates
/// nothing, and the first call on fresh rows builds no map: the position is one lookup by node index.
#[test]
fn rows_source_is_o1_per_row() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = KeyStore::new();
    store.append_unique(keys(50_000));
    let tree = KeyTree::build(&store, 0..store.len() as u32, 0, ":");
    let expanded: HashSet<RowId> = tree.all_group_ids().into_iter().collect();
    let rows = tree.flatten(&expanded);
    let probe = rows.row(12_345).unwrap().id;
    let before = allocs();
    assert_eq!(rows.index_of(&probe), Some(12_345));
    assert_eq!(allocs() - before, 0, "the first index_of on fresh rows builds no position map");
    let (mut leaves, mut groups) = (0, 0);
    for ix in (0..rows.len()).step_by(7) {
        let before = allocs();
        let row = rows.row(ix).unwrap();
        let built = allocs() - before;
        match row.kind {
            dbx_gpui::widgets::virtual_list::RowKind::Leaf => {
                assert_eq!(built, 2, "a leaf row builds its id and nothing else");
                leaves += 1;
            }
            dbx_gpui::widgets::virtual_list::RowKind::Group { .. } => {
                assert_eq!(built, 0, "a group row clones the id");
                groups += 1;
            }
        }
        let before = allocs();
        assert_eq!(rows.index_of(&row.id), Some(ix));
        assert_eq!(allocs() - before, 0, "index_of allocates nothing");
    }
    assert!(leaves > 1000 && groups > 10, "{leaves} leaves, {groups} groups were measured");
}

/// A page appended to the tree leaves the rows a list still holds readable: the new nodes have no position in
/// the old rows, every old node keeps its own.
#[test]
fn old_rows_stay_readable_while_the_tree_appends() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = KeyStore::new();
    store.append_unique(keys(2_000));
    let mut tree = KeyTree::build(&store, 0..store.len() as u32, 0, ":");
    let expanded: HashSet<RowId> = tree.all_group_ids().into_iter().collect();
    let rows = tree.flatten(&expanded);
    let first = store.len() as u32;
    store.append_unique(more_keys(1_000_000, 500));
    tree.append(&store, first..store.len() as u32, 0, ":");
    for ix in (0..rows.len()).step_by(11) {
        let id = rows.row(ix).unwrap().id;
        assert_eq!(rows.index_of(&id), Some(ix));
    }
    let new_leaf: RowId = Arc::from(dbx_gpui::redis::tree::leaf_id(0, &store.record(first).key_raw));
    assert_eq!(rows.index_of(&new_leaf), None, "the new key is not in the old rows");
    assert!(tree.flatten(&tree.all_group_ids().into_iter().collect()).index_of(&new_leaf).is_some());
}

/// A flat list holds the store's raw `Arc` per row: rebuilding it adds no per-key string, only the row vector.
#[test]
fn flat_rebuilds_add_no_per_key_strings() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = KeyStore::new();
    store.append_unique(keys(200_000));
    let all = || 0..store.len() as u32;
    let before = live();
    let first = flat_rows(&store, all(), 0);
    let first_bytes = live() - before;
    let before = live();
    let second = flat_rows(&store, all(), 0);
    let second_bytes = live() - before;
    assert_eq!(first.len(), 200_000);
    assert_eq!(second.len(), 200_000);
    // A row is a pointer pair, the depth and the kind: well under the 54-byte raw plus its headers.
    assert!(second_bytes / 200_000 < 48, "{} bytes a row", second_bytes / 200_000);
    assert!(
        (second_bytes - first_bytes).abs() < MIB,
        "the second rebuild costs the same: {first_bytes} vs {second_bytes}"
    );
    drop((first, second));
}

/// An append never changes the counts of the checked keys: the prune after it neither walks the tree nor
/// allocates; a prune that removed a key recounts.
#[test]
fn prune_without_removal_does_not_recount() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = KeyStore::new();
    store.append_unique(keys(50_000));
    let mut tree = KeyTree::build(&store, 0..store.len() as u32, 0, ":");
    let mut selection = Selection::new();
    selection.select_all_loaded(&store, Some(&tree));
    assert_eq!(selection.len(), 50_000);
    let first = store.len() as u32;
    store.append_unique(more_keys(1_000_000, 1_000));
    tree.append(&store, first..store.len() as u32, 0, ":");
    let before = allocs();
    selection.prune_unloaded(&store, Some(&tree));
    assert_eq!(allocs() - before, 0, "an append leaves the checked counts alone");
    assert_eq!(selection.len(), 50_000);

    // A key that left the store is dropped and the counts follow.
    let mut smaller = KeyStore::new();
    smaller.append_unique(keys(49_999));
    let shrunk = KeyTree::build(&smaller, 0..smaller.len() as u32, 0, ":");
    selection.prune_unloaded(&smaller, Some(&shrunk));
    assert_eq!(selection.len(), 49_999);
    let counted: u32 = shrunk
        .all_group_ids()
        .iter()
        .filter(|id| id.matches(',').count() == 2)
        .map(|id| selection.group_count(id))
        .sum();
    assert_eq!(counted, 49_999);
}

/// The full build path of a Fetch All or a large rebuild, `build_snapshot` over every key, runs on another
/// thread (the pane's background executor): the calling thread allocates nothing while it runs, and the result
/// is the complete tree, the base tree and the rows.
#[test]
fn build_200k_runs_off_the_foreground() {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = KeyStore::new();
    store.append_unique(keys(200_000));
    let items: Vec<TreeItem> = store
        .records()
        .iter()
        .map(|rec| TreeItem { raw: rec.key_raw.clone(), display: rec.display.clone(), ttl: rec.ttl })
        .collect();
    let cfg = SnapshotConfig {
        db: 0,
        separator: ":".into(),
        flat_rows: false,
        expand_all: true,
        expanded: HashSet::new(),
        no_expiry_only: false,
    };
    let worker = std::thread::spawn(move || {
        let started = allocs();
        let snapshot = build_snapshot(items, &cfg);
        (snapshot, allocs() - started)
    });
    let foreground = allocs();
    let (snapshot, background) = worker.join().expect("the build thread");
    assert!(allocs() - foreground < 64, "the foreground only waited: {} allocations", allocs() - foreground);
    assert!(background > 200_000, "the build allocated {background} times on its own thread");
    assert!(snapshot.tree.is_some() && snapshot.rows.len() >= 200_000);
    assert_eq!(snapshot.filtered_count, 200_000);
}

/// Release only: a Load more page of 10,000 merges into 200,000 keys inside a frame (the model alone; the
/// threading is `build_200k_runs_off_the_foreground`).
#[test]
#[ignore = "release only: run with --release -- --ignored"]
fn tree_append_10k_into_200k_under_a_frame() {
    // The frame budget is a release-build threshold; debug builds (e.g. `--include-ignored`) skip it.
    if cfg!(debug_assertions) {
        return;
    }
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = KeyStore::new();
    store.append_unique(keys(200_000));
    let started = Instant::now();
    let mut tree = KeyTree::build(&store, 0..store.len() as u32, 0, ":");
    let build = started.elapsed();
    let mut times = Vec::new();
    for round in 0..5 {
        let first = store.len() as u32;
        store.append_unique(more_keys(1_000_000 + round * 10_000, 10_000));
        let t = Instant::now();
        tree.append(&store, first..store.len() as u32, 0, ":");
        times.push(t.elapsed());
    }
    times.sort();
    let median = times[times.len() / 2];
    println!("build {build:?}, append 10,000 into 200,000: {median:?}");
    assert!(median.as_millis() < 25, "median append {median:?}");
}
