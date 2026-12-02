//! The object DDL cache (plan P3.5 Task 1): keys and envelope, the memory and disk tiers, the
//! shared remote load, the invalidation rules (Review Focus 1) and the single metadata
//! invalidation entry (R4). Each load case replays one `objectDdlCache.spec.ts` (`ODCS`) case.
//!
//! Every store and backend is a fake: no runtime, no database. A held answer is a oneshot the
//! test releases; the cache's background steps (remote load, persist write, snapshot delete) run
//! on the test's foreground executor, so `run_until_parked` drives them.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::rc::Rc;

use dbx_core::types::ObjectSourceKind;
use dbx_gpui::ddl::cache::{
    decode_envelope, encode_envelope, DdlBackend, DdlCache, DdlCacheDebug, DdlCacheStatus, DdlLoad, DdlStore,
    MetadataMatch, ObjectDdlRequest, MAX_PERSISTED_DDL_AGE, OBJECT_DDL_CACHE_PREFIX, OBJECT_META_CACHE_PREFIX,
};
use dbx_gpui::ddl::{cancel_object_metadata_for_connection, invalidate_object_metadata};
use dbx_gpui::settings::editor::{EditorSettingsView, Platform};
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::structure::metadata::{facet_cache, install_facet_cache, CacheStatus};
use dbx_gpui::table_data::meta::{TableMetaCache, TableMetaRequest};
use futures::channel::oneshot;
use futures::future::{FutureExt, LocalBoxFuture};
use gpui_kit::{Task, TestAppContext};
use serde_json::{json, Value};

const NOW: i64 = 1_700_000_000_000;

// ---------------------------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct StoreState {
    rows: RefCell<HashMap<String, Value>>,
    loads: RefCell<Vec<String>>,
    /// Recorded when a save starts (before its gate).
    saves: RefCell<Vec<String>>,
    /// Recorded when a delete starts; the cache only starts it after the pending writes finished.
    deletes: RefCell<Vec<String>>,
    now: Cell<i64>,
    load_gates: RefCell<HashMap<String, VecDeque<oneshot::Receiver<()>>>>,
    save_gates: RefCell<VecDeque<oneshot::Receiver<()>>>,
}

#[derive(Clone, Default)]
struct FakeStore(Rc<StoreState>);

impl FakeStore {
    fn new() -> Self {
        let store = Self::default();
        store.0.now.set(NOW);
        store
    }

    fn put(&self, key: &str, ddl: &str) {
        self.0.rows.borrow_mut().insert(key.to_string(), encode_envelope(ddl, NOW));
    }

    /// The next read of `key` returns the row as it was when the read started, once released.
    fn hold_load(&self, key: &str) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        self.0.load_gates.borrow_mut().entry(key.to_string()).or_default().push_back(rx);
        tx
    }

    fn hold_save(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        self.0.save_gates.borrow_mut().push_back(rx);
        tx
    }

    fn saves(&self) -> Vec<String> {
        self.0.saves.borrow().clone()
    }

    fn deletes(&self) -> Vec<String> {
        self.0.deletes.borrow().clone()
    }

    fn row_ddl(&self, key: &str) -> Option<String> {
        self.0.rows.borrow().get(key).and_then(|row| row["ddl"].as_str().map(str::to_string))
    }
}

impl DdlStore for FakeStore {
    fn load(&self, key: String) -> LocalBoxFuture<'static, Option<Value>> {
        let state = self.0.clone();
        Box::pin(async move {
            state.loads.borrow_mut().push(key.clone());
            let row = state.rows.borrow().get(&key).cloned();
            let gate = state.load_gates.borrow_mut().get_mut(&key).and_then(VecDeque::pop_front);
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            row
        })
    }

    fn save(&self, key: String, payload: Value) -> LocalBoxFuture<'static, ()> {
        let state = self.0.clone();
        Box::pin(async move {
            state.saves.borrow_mut().push(key.clone());
            let gate = state.save_gates.borrow_mut().pop_front();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            state.rows.borrow_mut().insert(key, payload);
        })
    }

    fn delete_prefix(&self, prefix: String) -> LocalBoxFuture<'static, ()> {
        let state = self.0.clone();
        Box::pin(async move {
            state.deletes.borrow_mut().push(prefix.clone());
            state.rows.borrow_mut().retain(|key, _| !key.starts_with(&prefix));
        })
    }

    fn now_ms(&self) -> i64 {
        self.0.now.get()
    }
}

enum Answer {
    Ready(String),
    Held(oneshot::Receiver<String>),
}

#[derive(Default)]
struct BackendState {
    calls: RefCell<Vec<String>>,
    script: RefCell<VecDeque<Answer>>,
}

/// Answers each call from the script, then `remote <table>`. Calls are counted when the call's
/// future is first polled.
#[derive(Clone, Default)]
struct FakeBackend(Rc<BackendState>);

impl FakeBackend {
    fn answer(&self, ddl: &str) -> &Self {
        self.0.script.borrow_mut().push_back(Answer::Ready(ddl.to_string()));
        self
    }

    fn hold(&self) -> oneshot::Sender<String> {
        let (tx, rx) = oneshot::channel();
        self.0.script.borrow_mut().push_back(Answer::Held(rx));
        tx
    }

    fn calls(&self) -> usize {
        self.0.calls.borrow().len()
    }

    fn port(&self) -> Rc<dyn DdlBackend> {
        Rc::new(self.clone())
    }
}

impl DdlBackend for FakeBackend {
    fn display_ddl(&self, request: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>> {
        let (state, table) = (self.0.clone(), request.table_name.clone());
        Box::pin(async move {
            state.calls.borrow_mut().push(table.clone());
            let answer = state.script.borrow_mut().pop_front();
            match answer {
                Some(Answer::Ready(ddl)) => Ok(ddl),
                Some(Answer::Held(rx)) => rx.await.map_err(|_| "held answer dropped".to_string()),
                None => Ok(format!("remote {table}")),
            }
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Rig
// ---------------------------------------------------------------------------------------------

struct Rig {
    cache: DdlCache,
    store: FakeStore,
    backend: FakeBackend,
}

fn rig(cx: &mut TestAppContext) -> Rig {
    let store = FakeStore::new();
    let cache = DdlCache::new(Rc::new(store.clone()), cx.foreground_executor().clone());
    Rig { cache, store, backend: FakeBackend::default() }
}

fn request() -> ObjectDdlRequest {
    ObjectDdlRequest {
        connection_id: "c1".into(),
        database: "app".into(),
        schema: "public".into(),
        table_name: "users".into(),
        object_type: None,
        catalog: Some("analytics".into()),
    }
}

fn table_request(table: &str) -> ObjectDdlRequest {
    ObjectDdlRequest { table_name: table.into(), ..request() }
}

fn key() -> String {
    request().cache_key()
}

fn spawn<T: 'static>(cx: &mut TestAppContext, future: impl Future<Output = T> + 'static) -> Task<T> {
    cx.update(|cx| cx.spawn(async move |_| future.await))
}

impl Rig {
    fn start(&self, cx: &mut TestAppContext, request: &ObjectDdlRequest, force: bool) -> Task<Result<DdlLoad, String>> {
        let (cache, request, backend) = (self.cache.clone(), request.clone(), self.backend.port());
        spawn(cx, async move { cache.load(&request, force, backend).await })
    }

    /// Runs the load to its end (every held answer must be released).
    fn load(&self, cx: &mut TestAppContext, request: &ObjectDdlRequest, force: bool) -> Result<DdlLoad, String> {
        let task = self.start(cx, request, force);
        finish(cx, task)
    }
}

/// Drives the executor and takes the task's result; panics when it is still waiting.
fn finish<T: 'static>(cx: &mut TestAppContext, task: Task<T>) -> T {
    cx.run_until_parked();
    task.now_or_never().expect("the task finished")
}

fn pending<T: Unpin + 'static>(cx: &mut TestAppContext, task: &mut Task<T>) -> bool {
    cx.run_until_parked();
    FutureExt::now_or_never(&mut *task).is_none()
}

fn remote(ddl: &str) -> Result<DdlLoad, String> {
    Ok(DdlLoad { ddl: ddl.to_string(), status: DdlCacheStatus::Remote })
}

fn status(result: Result<DdlLoad, String>) -> DdlCacheStatus {
    result.expect("a load").status
}

// ---------------------------------------------------------------------------------------------
// Keys and envelope
// ---------------------------------------------------------------------------------------------

/// `objectDdlCacheKey` (`ODC:71`).
#[test]
fn cache_key_matches_vue() {
    let request = ObjectDdlRequest {
        connection_id: "c 1".into(),
        database: "app".into(),
        schema: "public".into(),
        table_name: "users".into(),
        object_type: None,
        catalog: None,
    };
    assert_eq!(request.cache_key(), "object-ddl:v1:c%201:app:public:users::TABLE:");
    let view = ObjectDdlRequest { object_type: Some(ObjectSourceKind::View), ..request.clone() };
    assert_eq!(view.cache_key(), "object-ddl:v1:c%201:app:public:users::VIEW:");
    let body =
        ObjectDdlRequest { object_type: Some(ObjectSourceKind::PackageBody), catalog: Some("a b".into()), ..request };
    assert_eq!(body.cache_key(), "object-ddl:v1:c%201:app:public:users:a%20b:PACKAGE_BODY:");
}

/// `invalidationPrefix` (`ODC:75-86`).
#[test]
fn match_prefix_stops_at_first_missing_level() {
    let m = MetadataMatch {
        connection_id: Some("c".into()),
        database: None,
        schema: Some("public".into()),
        table_name: None,
    };
    assert_eq!(m.prefix(OBJECT_DDL_CACHE_PREFIX), "object-ddl:v1:c:");
    assert_eq!(MetadataMatch::default().prefix(OBJECT_DDL_CACHE_PREFIX), "object-ddl:v1:");
    let full = MetadataMatch {
        connection_id: Some("c".into()),
        database: Some("d b".into()),
        schema: Some("s".into()),
        table_name: Some("t".into()),
    };
    assert_eq!(full.prefix(OBJECT_DDL_CACHE_PREFIX), "object-ddl:v1:c:d%20b:s:t:");
    assert_eq!(full.prefix(OBJECT_META_CACHE_PREFIX), "object-meta:v1:c:d%20b:s:t:");
    let empty_level = MetadataMatch { connection_id: Some("c".into()), database: Some(String::new()), ..full };
    assert_eq!(empty_level.prefix(OBJECT_DDL_CACHE_PREFIX), "object-ddl:v1:c:");
}

/// `invalidateMetadataCachesForNode` (`CS:2100-2108`).
#[test]
fn match_for_node_names_the_table() {
    let mut table = TreeNode::new("n", "users", NodeType::Table);
    table.connection_id = Some("c1".into());
    table.database = Some("app".into());
    table.schema = Some(String::new());
    let m = MetadataMatch::for_node(&table).expect("a match");
    assert_eq!(
        m,
        MetadataMatch {
            connection_id: Some("c1".into()),
            database: Some("app".into()),
            schema: None,
            table_name: Some("users".into())
        }
    );
    // `node.tableName` wins over the label; a folder names no table; no connection, no match.
    table.table_name = Some("real".into());
    assert_eq!(MetadataMatch::for_node(&table).unwrap().table_name.as_deref(), Some("real"));
    let mut folder = TreeNode::new("f", "Tables", NodeType::GroupTables);
    folder.connection_id = Some("c1".into());
    assert_eq!(MetadataMatch::for_node(&folder).unwrap().table_name, None);
    let mut collection = TreeNode::new("m", "orders", NodeType::Other("mongo-collection".into()));
    collection.connection_id = Some("c1".into());
    assert_eq!(MetadataMatch::for_node(&collection).unwrap().table_name.as_deref(), Some("orders"));
    assert_eq!(MetadataMatch::for_node(&TreeNode::new("x", "users", NodeType::Table)), None);
}

/// `decodeCachedDdl` (`ODC:88-94`, `ODCS:134`).
#[test]
fn envelope_round_trips_and_expires() {
    let envelope = encode_envelope("CREATE TABLE users (id int)", NOW);
    assert_eq!(envelope["version"], json!(1));
    assert_eq!(decode_envelope(&envelope, NOW).as_deref(), Some("CREATE TABLE users (id int)"));
    let day = MAX_PERSISTED_DDL_AGE.as_millis() as i64;
    assert_eq!(decode_envelope(&envelope, NOW + day).as_deref(), Some("CREATE TABLE users (id int)"));
    assert_eq!(decode_envelope(&envelope, NOW + day + 1), None, "24 h and 1 ms old");

    let mut wrong_version = envelope.clone();
    wrong_version["version"] = json!(2);
    assert_eq!(decode_envelope(&wrong_version, NOW), None);
    let mut not_text = envelope.clone();
    not_text["ddl"] = json!(5);
    assert_eq!(decode_envelope(&not_text, NOW), None);
    let mut no_date = envelope.clone();
    no_date["cachedAt"] = json!("yesterday");
    assert_eq!(decode_envelope(&no_date, NOW), None);
    assert_eq!(decode_envelope(&json!("ddl"), NOW), None);
    assert_eq!(decode_envelope(&Value::Null, NOW), None);
}

// ---------------------------------------------------------------------------------------------
// Tiers
// ---------------------------------------------------------------------------------------------

/// `ODCS:34`.
#[gpui_kit::test]
fn disk_hit_skips_backend(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.store.put(&key(), "CREATE TABLE users (id int)");
    let load = r.load(cx, &request(), false).expect("a load");
    assert_eq!(load, DdlLoad { ddl: "CREATE TABLE users (id int)".into(), status: DdlCacheStatus::Disk });
    assert_eq!(r.backend.calls(), 0);
}

/// `ODCS:41`.
#[gpui_kit::test]
fn disk_hit_backfills_memory(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.store.put(&key(), "CREATE TABLE users (id int)");
    assert_eq!(status(r.load(cx, &request(), false)), DdlCacheStatus::Disk);
    assert_eq!(status(r.load(cx, &request(), false)), DdlCacheStatus::Memory);
    assert_eq!(r.store.0.loads.borrow().len(), 1);
    assert_eq!(r.backend.calls(), 0);
}

/// `ODCS:50`.
#[gpui_kit::test]
fn empty_ddl_is_cached_in_memory(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.backend.answer("");
    assert_eq!(r.load(cx, &request(), false), remote(""));
    assert_eq!(r.load(cx, &request(), false), Ok(DdlLoad { ddl: String::new(), status: DdlCacheStatus::Memory }));
    assert_eq!(r.backend.calls(), 1);
}

/// `ODC:134`: an expired snapshot reads as a miss.
#[gpui_kit::test]
fn expired_snapshot_goes_remote(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.store
        .0
        .rows
        .borrow_mut()
        .insert(key(), encode_envelope("stale ddl", NOW - MAX_PERSISTED_DDL_AGE.as_millis() as i64 - 1));
    r.backend.answer("fresh ddl");
    assert_eq!(r.load(cx, &request(), false), remote("fresh ddl"));
    assert_eq!(r.backend.calls(), 1);
}

/// `ODCS:58`.
#[gpui_kit::test]
fn remote_miss_is_persisted(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.backend.answer("CREATE TABLE users (id bigint)");
    assert_eq!(r.load(cx, &request(), false), remote("CREATE TABLE users (id bigint)"));
    assert_eq!(r.store.saves(), vec![key()]);
    let row = r.store.0.rows.borrow().get(&key()).cloned().expect("a row");
    assert_eq!(row["version"], json!(1));
    assert_eq!(row["ddl"], json!("CREATE TABLE users (id bigint)"));
    assert_eq!(row["cachedAt"], json!(dbx_gpui::sidebar::cache::iso_string(NOW)));
}

/// `ODCS:65`: the persist write is detached.
#[gpui_kit::test]
fn remote_result_returns_before_slow_write(cx: &mut TestAppContext) {
    let r = rig(cx);
    let release = r.store.hold_save();
    r.backend.answer("CREATE TABLE users (id bigint)");
    assert_eq!(r.load(cx, &request(), false), remote("CREATE TABLE users (id bigint)"));
    assert_eq!(r.store.saves().len(), 1, "the write started");
    assert_eq!(r.store.row_ddl(&key()), None, "and is still held");
    assert_eq!(r.cache.debug_state().pending_writes, 1);
    release.send(()).unwrap();
    cx.run_until_parked();
    assert_eq!(r.store.row_ddl(&key()).as_deref(), Some("CREATE TABLE users (id bigint)"));
    assert_eq!(r.cache.debug_state(), DdlCacheDebug::default());
}

/// `ODCS:81`.
#[gpui_kit::test]
fn invalidation_waits_for_pending_write_then_deletes(cx: &mut TestAppContext) {
    let r = rig(cx);
    let release = r.store.hold_save();
    r.backend.answer("stale ddl");
    r.load(cx, &request(), false).expect("a load");

    let invalidation = r.cache.invalidate_request(&request());
    let mut invalidation = spawn(cx, invalidation);
    assert!(pending(cx, &mut invalidation));
    assert_eq!(r.store.deletes(), Vec::<String>::new(), "the delete waits for the write");

    release.send(()).unwrap();
    finish(cx, invalidation);
    assert_eq!(r.store.deletes(), vec![key()]);
    assert_eq!(r.store.row_ddl(&key()), None, "the delete ran after the write");
}

/// `ODCS:100`.
#[gpui_kit::test]
fn concurrent_loads_share_one_fetch(cx: &mut TestAppContext) {
    let r = rig(cx);
    let release = r.backend.hold();
    let mut first = r.start(cx, &request(), false);
    let mut second = r.start(cx, &request(), false);
    assert!(pending(cx, &mut first));
    assert!(pending(cx, &mut second));
    assert_eq!(r.backend.calls(), 1);
    assert_eq!(r.cache.debug_state().remote_loads, 1);

    release.send("CREATE TABLE users (id int)".into()).unwrap();
    assert_eq!(finish(cx, first), remote("CREATE TABLE users (id int)"));
    assert_eq!(finish(cx, second), remote("CREATE TABLE users (id int)"));
    assert_eq!(r.backend.calls(), 1);
    assert_eq!(r.cache.debug_state().remote_loads, 0);
}

/// `ODCS:116`.
#[gpui_kit::test]
fn force_bypasses_disk_and_overwrites(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.store.put(&key(), "old ddl");
    r.backend.answer("new ddl");
    assert_eq!(r.load(cx, &request(), true), remote("new ddl"));
    assert!(r.store.0.loads.borrow().is_empty(), "no disk read");
    assert_eq!(r.store.saves(), vec![key()]);
    assert_eq!(r.store.row_ddl(&key()).as_deref(), Some("new ddl"));
}

/// `ODCS:125`.
#[gpui_kit::test]
fn force_bypasses_memory_and_replaces(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.backend.answer("old ddl").answer("new ddl");
    assert_eq!(r.load(cx, &request(), false), remote("old ddl"));
    assert_eq!(r.load(cx, &request(), true), remote("new ddl"));
    assert_eq!(r.load(cx, &request(), false), Ok(DdlLoad { ddl: "new ddl".into(), status: DdlCacheStatus::Memory }));
    assert_eq!(r.backend.calls(), 2);
}

/// `ODCS:142`.
#[gpui_kit::test]
fn invalidate_request_deletes_exact_key(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.store.put(&key(), "ddl");
    let deletion = spawn(cx, r.cache.invalidate_request(&request()));
    finish(cx, deletion);
    assert_eq!(r.store.deletes(), vec![key()]);
    assert_eq!(r.store.row_ddl(&key()), None);
}

/// `ODCS:147`.
#[gpui_kit::test]
fn table_invalidation_reloads_from_backend(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.backend.answer("old ddl").answer("new ddl");
    assert_eq!(r.load(cx, &request(), false), remote("old ddl"));
    let m = MetadataMatch {
        connection_id: Some("c1".into()),
        database: Some("app".into()),
        schema: Some("public".into()),
        table_name: Some("users".into()),
    };
    let deletion = spawn(cx, r.cache.invalidate(&m));
    finish(cx, deletion);
    assert_eq!(r.store.deletes(), vec!["object-ddl:v1:c1:app:public:users:".to_string()]);
    assert_eq!(r.load(cx, &request(), false), remote("new ddl"));
    assert_eq!(r.backend.calls(), 2);
}

// ---------------------------------------------------------------------------------------------
// Review Focus 1: stale DDL coming back
// ---------------------------------------------------------------------------------------------

/// `ODCS:156`: the result still answers its caller but fills neither memory nor disk.
#[gpui_kit::test]
fn in_flight_result_not_persisted_across_invalidation(cx: &mut TestAppContext) {
    let r = rig(cx);
    let release = r.backend.hold();
    let mut load = r.start(cx, &request(), false);
    assert!(pending(cx, &mut load));

    let m = MetadataMatch {
        connection_id: Some("c1".into()),
        database: Some("app".into()),
        schema: Some("public".into()),
        table_name: None,
    };
    let deletion = spawn(cx, r.cache.invalidate(&m));
    finish(cx, deletion);
    release.send("stale ddl".into()).unwrap();
    assert_eq!(finish(cx, load), remote("stale ddl"));
    assert!(r.store.saves().is_empty());
    assert_eq!(r.cache.memory_len(), 0);
    assert_eq!(r.cache.debug_state(), DdlCacheDebug::default());
}

/// `ODCS:172`: a snapshot read that an invalidation overtook goes to the database.
#[gpui_kit::test]
fn disk_read_invalidated_mid_read_goes_remote(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.store.put(&key(), "stale ddl");
    let release = r.store.hold_load(&key());
    r.backend.answer("fresh ddl");
    let mut load = r.start(cx, &request(), false);
    assert!(pending(cx, &mut load));
    assert_eq!(r.cache.debug_state().active_reads, 1);

    let invalidation = spawn(cx, r.cache.invalidate_request(&request()));
    release.send(()).unwrap();
    assert_eq!(finish(cx, load), remote("fresh ddl"));
    finish(cx, invalidation);
    assert_eq!(r.backend.calls(), 1);
    assert_eq!(r.store.row_ddl(&key()).as_deref(), Some("fresh ddl"), "the fresh DDL is saved after the delete");
    assert_eq!(r.cache.debug_state(), DdlCacheDebug::default());
}

/// Review A4 (`ODC:187-191`'s `finally`): a caller that drops the load mid disk read (a View DDL dialog
/// closed or reloaded while it waits) leaves no read token behind.
#[gpui_kit::test]
fn dropped_load_releases_read_token(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.store.put(&key(), "cached ddl");
    let release = r.store.hold_load(&key());
    let mut load = r.start(cx, &request(), false);
    assert!(pending(cx, &mut load));
    assert_eq!(r.cache.debug_state().active_reads, 1);

    drop(load);
    cx.run_until_parked();
    // The store's read may have gone with the dropped future: the send can fail.
    let _ = release.send(());
    cx.run_until_parked();
    assert_eq!(r.cache.debug_state().active_reads, 0);
    assert_eq!(r.cache.debug_state(), DdlCacheDebug::default());
    assert_eq!(r.backend.calls(), 0);
}

/// `ODCS:192`: refreshing B leaves A's read alone.
#[gpui_kit::test]
fn other_object_refresh_keeps_concurrent_read(cx: &mut TestAppContext) {
    let r = rig(cx);
    let (a, b) = (table_request("accounts"), table_request("billing"));
    r.store.put(&a.cache_key(), "cached accounts");
    r.store.put(&b.cache_key(), "stale billing");
    let release_a = r.store.hold_load(&a.cache_key());
    let release_b = r.store.hold_load(&b.cache_key());
    let mut load_a = r.start(cx, &a, false);
    let mut load_b = r.start(cx, &b, false);
    assert!(pending(cx, &mut load_a));
    assert!(pending(cx, &mut load_b));
    assert_eq!(r.cache.debug_state().active_reads, 2);

    let invalidation = spawn(cx, r.cache.invalidate_request(&b));
    release_a.send(()).unwrap();
    release_b.send(()).unwrap();
    assert_eq!(finish(cx, load_a), Ok(DdlLoad { ddl: "cached accounts".into(), status: DdlCacheStatus::Disk }));
    assert_eq!(finish(cx, load_b), remote("remote billing"));
    finish(cx, invalidation);
    assert_eq!(r.backend.calls(), 1);
}

/// `ODCS:226`: a normal read that starts after a force refresh joins it.
#[gpui_kit::test]
fn normal_read_waits_for_force_refresh(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.backend.answer("old ddl");
    r.load(cx, &request(), false).expect("a load");
    let release = r.backend.hold();
    let mut force = r.start(cx, &request(), true);
    let mut normal = r.start(cx, &request(), false);
    assert!(pending(cx, &mut force));
    assert!(pending(cx, &mut normal));
    assert_eq!(r.backend.calls(), 2);

    release.send("new ddl".into()).unwrap();
    assert_eq!(finish(cx, force), remote("new ddl"));
    assert_eq!(finish(cx, normal), remote("new ddl"));
    assert_eq!(r.backend.calls(), 2, "the normal read did not start a third fetch");
}

/// `ODCS:248`: an old connection's load never fills the new session's cache, and nothing is deleted.
#[gpui_kit::test]
fn cancelled_connection_load_does_not_repopulate(cx: &mut TestAppContext) {
    let r = rig(cx);
    let release = r.backend.hold();
    let mut old = r.start(cx, &request(), false);
    assert!(pending(cx, &mut old));

    r.cache.cancel_connection("c1");
    release.send("old session ddl".into()).unwrap();
    let old = finish(cx, old).expect("the old load still answers");
    assert_eq!(old.ddl, "old session ddl");
    assert_eq!(r.cache.memory_len(), 0);
    assert!(r.store.saves().is_empty());

    r.backend.answer("new session ddl");
    assert_eq!(r.load(cx, &request(), false), remote("new session ddl"));
    assert_eq!(r.backend.calls(), 2);
    assert!(r.store.deletes().is_empty(), "the persisted snapshot is not deleted");
}

/// `cancelObjectDdlLoadsForDatabase` (`ODC:240`): only that database's loads are orphaned.
#[gpui_kit::test]
fn cancelled_database_keeps_other_databases(cx: &mut TestAppContext) {
    let r = rig(cx);
    let other = ObjectDdlRequest { database: "other".into(), ..request() };
    let (release_app, release_other) = (r.backend.hold(), r.backend.hold());
    let mut app = r.start(cx, &request(), false);
    let mut elsewhere = r.start(cx, &other, false);
    assert!(pending(cx, &mut app));
    assert!(pending(cx, &mut elsewhere));

    r.cache.cancel_database("c1", "app");
    release_app.send("app ddl".into()).unwrap();
    release_other.send("other ddl".into()).unwrap();
    finish(cx, app).expect("a load");
    finish(cx, elsewhere).expect("a load");
    assert_eq!(r.store.saves(), vec![other.cache_key()], "only the other database's result is kept");
    assert_eq!(r.cache.memory_len(), 1);
}

/// `ODCS:218`: the bookkeeping maps drain after overlapping invalidations.
#[gpui_kit::test]
fn invalidation_state_is_reclaimed(cx: &mut TestAppContext) {
    let r = rig(cx);
    let mut deletions = Vec::new();
    for index in 0..50 {
        let m = MetadataMatch {
            connection_id: Some("c1".into()),
            database: Some("app".into()),
            schema: Some("public".into()),
            table_name: Some(format!("history_{index}")),
        };
        let deletion = r.cache.invalidate(&m);
        deletions.push(spawn(cx, deletion));
    }
    assert_eq!(r.cache.debug_state().pending_invalidations, 50);
    cx.run_until_parked();
    for deletion in deletions {
        finish(cx, deletion);
    }
    assert_eq!(r.store.deletes().len(), 50);
    assert_eq!(r.cache.debug_state(), DdlCacheDebug::default());
}

// ---------------------------------------------------------------------------------------------
// Sizes (R2)
// ---------------------------------------------------------------------------------------------

/// `ODC:151-156`: over 5 MB is not persisted; an entry over 1 MiB is not kept in memory.
#[gpui_kit::test]
fn over_5mb_ddl_is_kept_in_memory_only_when_under_1mib(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.backend.answer(&"x".repeat(6 * 1024 * 1024));
    assert_eq!(r.load(cx, &table_request("huge"), false).expect("a load").ddl.len(), 6 * 1024 * 1024);
    assert!(r.store.saves().is_empty(), "6 MB is not persisted");
    assert_eq!(r.cache.memory_len(), 0, "and not kept");

    r.backend.answer(&"y".repeat(2 * 1024 * 1024));
    assert_eq!(r.load(cx, &table_request("big"), false).expect("a load").ddl.len(), 2 * 1024 * 1024);
    assert_eq!(r.store.saves(), vec![table_request("big").cache_key()], "2 MB is persisted");
    assert_eq!(r.cache.memory_len(), 0, "but over the 1 MiB memory cap");

    r.backend.answer("CREATE TABLE small (id int)");
    r.load(cx, &table_request("small"), false).expect("a load");
    assert_eq!(r.cache.memory_len(), 1);
    assert_eq!(status(r.load(cx, &table_request("small"), false)), DdlCacheStatus::Memory);
}

/// `set_budget_mb` normalizes like `normalizeMetadataCacheMemoryMb` and evicts oldest first.
#[gpui_kit::test]
fn budget_evicts_oldest_entries(cx: &mut TestAppContext) {
    let r = rig(cx);
    r.cache.set_budget_mb(16);
    // Each entry estimates to ~600 KB; a connection may hold 25 % of 16 MB = 4 MB.
    for table in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        r.backend.answer(&"z".repeat(300 * 1024));
        r.load(cx, &table_request(table), false).expect("a load");
    }
    let kept = r.cache.memory_len();
    assert!(kept < 8 && kept >= 5, "the per-connection share evicted the oldest ({kept} kept)");
    assert_eq!(status(r.load(cx, &table_request("h"), false)), DdlCacheStatus::Memory, "the newest stays");
}

// ---------------------------------------------------------------------------------------------
// R4: the single invalidation entry
// ---------------------------------------------------------------------------------------------

fn meta_request(table: &str) -> TableMetaRequest {
    TableMetaRequest {
        connection_id: "c1".into(),
        database: "app".into(),
        schema: "public".into(),
        table_name: table.into(),
        table_type: Some("TABLE".into()),
        db_type: None,
        driver_profile: None,
        catalog: None,
    }
}

fn warm_table_meta(cache: &TableMetaCache, table: &str) {
    let loaded = cache.load_with(meta_request(table), std::time::Instant::now(), || async { Ok((vec![], vec![])) });
    futures::executor::block_on(loaded).expect("a table meta load");
}

fn facet_status(cx: &mut TestAppContext, key: &str) -> CacheStatus {
    let cache = cx.update(|cx| facet_cache(cx));
    let loaded = cache.load::<Vec<String>>(key.to_string(), "c1", false, || {
        async { Ok(Some(vec!["loaded".to_string()])) }.boxed_local()
    });
    futures::executor::block_on(loaded).expect("a facet load").1
}

/// R4: one call clears the facet cache, the table metadata cache and the DDL cache.
#[gpui_kit::test]
fn invalidate_object_metadata_clears_facets_and_table_meta(cx: &mut TestAppContext) {
    let r = rig(cx);
    let table_meta = TableMetaCache::new();
    cx.update(|cx| {
        install_facet_cache(cx);
        cx.set_global(table_meta.clone());
        cx.set_global(r.cache.clone());
    });
    let users_facet = "object-meta:v1:c1:app:public:users:columns:";
    let orders_facet = "object-meta:v1:c1:app:public:orders:columns:";
    assert_eq!(facet_status(cx, users_facet), CacheStatus::Remote);
    assert_eq!(facet_status(cx, orders_facet), CacheStatus::Remote);
    warm_table_meta(&table_meta, "users");
    warm_table_meta(&table_meta, "orders");
    r.load(cx, &request(), false).expect("a load");
    r.load(cx, &table_request("orders"), false).expect("a load");
    assert_eq!(r.cache.memory_len(), 2);

    let m = MetadataMatch {
        connection_id: Some("c1".into()),
        database: Some("app".into()),
        schema: Some("public".into()),
        table_name: Some("users".into()),
    };
    let task = cx.update(|cx| invalidate_object_metadata(m, cx));
    finish(cx, task);

    assert_eq!(facet_status(cx, users_facet), CacheStatus::Remote, "the table's facet is gone");
    assert_eq!(facet_status(cx, orders_facet), CacheStatus::Memory, "another table's facet stays");
    let now = std::time::Instant::now();
    assert!(table_meta.cached(&meta_request("users"), now).is_none(), "the table's metadata is gone");
    assert!(table_meta.cached(&meta_request("orders"), now).is_some(), "another table's metadata stays");
    assert_eq!(r.cache.memory_len(), 1, "one DDL entry left");
    assert_eq!(r.store.deletes(), vec!["object-ddl:v1:c1:app:public:users:".to_string()]);
}

/// A connection-level match drops every table of the connection in every cache.
#[gpui_kit::test]
fn invalidate_object_metadata_by_connection_clears_everything(cx: &mut TestAppContext) {
    let r = rig(cx);
    let table_meta = TableMetaCache::new();
    cx.update(|cx| {
        install_facet_cache(cx);
        cx.set_global(table_meta.clone());
        cx.set_global(r.cache.clone());
    });
    let facet = "object-meta:v1:c1:app:public:users:columns:";
    assert_eq!(facet_status(cx, facet), CacheStatus::Remote);
    warm_table_meta(&table_meta, "users");
    r.load(cx, &request(), false).expect("a load");

    let task = cx.update(|cx| invalidate_object_metadata(MetadataMatch::connection("c1"), cx));
    finish(cx, task);
    assert_eq!(facet_status(cx, facet), CacheStatus::Remote);
    assert!(table_meta.cached(&meta_request("users"), std::time::Instant::now()).is_none());
    assert_eq!(r.cache.memory_len(), 0);
    assert_eq!(r.store.deletes(), vec!["object-ddl:v1:c1:".to_string()]);
}

/// `CS:3988`: a disconnect stops loads and keeps the snapshot.
#[gpui_kit::test]
fn cancel_for_connection_keeps_the_snapshot(cx: &mut TestAppContext) {
    let r = rig(cx);
    cx.update(|cx| {
        install_facet_cache(cx);
        cx.set_global(r.cache.clone());
    });
    r.store.put(&key(), "snapshot");
    assert_eq!(status(r.load(cx, &request(), false)), DdlCacheStatus::Disk);
    let facet = "object-meta:v1:c1:app:public:users:columns:";
    assert_eq!(facet_status(cx, facet), CacheStatus::Remote);

    cx.update(|cx| cancel_object_metadata_for_connection("c1", cx));
    cx.run_until_parked();
    assert_eq!(r.cache.memory_len(), 0, "memory is dropped");
    assert_eq!(facet_status(cx, facet), CacheStatus::Remote, "facets too");
    assert!(r.store.deletes().is_empty());
    assert_eq!(r.store.row_ddl(&key()).as_deref(), Some("snapshot"));
    assert_eq!(status(r.load(cx, &request(), false)), DdlCacheStatus::Disk, "the snapshot still serves");
}

// ---------------------------------------------------------------------------------------------
// Settings readers
// ---------------------------------------------------------------------------------------------

#[test]
fn settings_readers_follow_vue_defaults() {
    let stored = |value: Value| EditorSettingsView::from_stored(Some(&value), Platform::Other);
    let defaults = EditorSettingsView::from_stored(None, Platform::Other);
    assert!(!defaults.refresh_ddl_on_open());
    assert_eq!(defaults.routine_source_open_mode(), "query-tab");

    assert!(stored(json!({"refreshDdlOnOpen": true})).refresh_ddl_on_open());
    assert!(!stored(json!({"refreshDdlOnOpen": "yes"})).refresh_ddl_on_open(), "a non-boolean falls back");
    assert!(!stored(json!({"refreshDdlOnOpen": null})).refresh_ddl_on_open());
    assert_eq!(stored(json!({"routineSourceOpenMode": "dialog"})).routine_source_open_mode(), "dialog");
    assert_eq!(stored(json!({"routineSourceOpenMode": "query-tab"})).routine_source_open_mode(), "query-tab");
    assert_eq!(stored(json!({"routineSourceOpenMode": "window"})).routine_source_open_mode(), "query-tab");
    assert_eq!(stored(json!({"routineSourceOpenMode": 3})).routine_source_open_mode(), "query-tab");
}

/// The recorded `normalizeEditorSettings` cases at `"key": "refreshDdlOnOpen"`.
#[test]
fn refresh_ddl_on_open_replays_the_recorded_cases() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/settings-parity.json")).expect("fixture is JSON");
    let defaults = fixture["defaults"]["refreshDdlOnOpen"].as_bool().expect("a default");
    let mut cases = 0;
    for case in fixture["normalize"].as_array().expect("cases") {
        if case["key"] != "refreshDdlOnOpen" {
            continue;
        }
        cases += 1;
        let view = EditorSettingsView::from_stored(Some(&case["input"]), Platform::Other);
        let expected = case["output"]["refreshDdlOnOpen"].as_bool().unwrap_or(defaults);
        assert_eq!(view.refresh_ddl_on_open(), expected, "case {}", case["name"]);
    }
    assert!(cases >= 4, "the recorded cases ran ({cases})");
}
