//! The object DDL cache (`lib/metadata/objectDdlCache.ts`, `ODC`): a memory tier, a persisted
//! snapshot in `schema_cache` (24 h, 5 MB) and one shared remote load per object, with Vue's
//! invalidation rules (plan P3.5 R2, R3).
//!
//! No GPUI view types: the store and the backend are traits, the cache is a UI-thread value
//! (`Rc<RefCell<..>>`, cloning shares it) that runs its background steps (remote load, persist
//! write, snapshot delete) as detached tasks on the foreground executor, so each runs without
//! anyone polling it, as Vue's promises do. The two traits' I/O runs on `services::runtime()`.
//!
//! Staleness (Review Focus 1): a load an invalidation crossed still answers its callers but never
//! fills memory or disk; a disk read an invalidation crossed goes remote; a normal read waits for a
//! running force refresh (the force path registers its delete before it awaits anything); a
//! cancelled connection's old load writes nothing back and its snapshot is not deleted.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::types::ObjectSourceKind;
use futures::channel::oneshot;
use futures::future::{FutureExt, LocalBoxFuture, Shared};
use gpui_kit::{ForegroundExecutor, Global};
use serde_json::{json, Value};

use crate::connections::js::encode_uri_component;
use crate::services::{boxed_future, Services};
use crate::sidebar::cache::{iso_string, parse_iso_ms};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::structure::metadata::StructureTarget;

/// `OBJECT_DDL_CACHE_PREFIX` (`ODC:8`).
pub const OBJECT_DDL_CACHE_PREFIX: &str = "object-ddl:v1";
/// `OBJECT_METADATA_CACHE_PREFIX` (`OMC`): the facet cache's key root.
pub const OBJECT_META_CACHE_PREFIX: &str = "object-meta:v1";
/// `MAX_PERSISTED_DDL_CHARS` (`ODC:9`): a JS string length (UTF-16 units), compared with
/// `ddl.encode_utf16().count()`.
pub const MAX_PERSISTED_DDL_CHARS: usize = 5 * 1024 * 1024;
/// `MAX_PERSISTED_DDL_AGE_MS` (`ODC:10`).
pub const MAX_PERSISTED_DDL_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// `METADATA_CACHE_MAX_ENTRY_BYTES` (`MRC:7`, R2).
pub const MAX_MEMORY_ENTRY_BYTES: usize = 1024 * 1024;

/// `METADATA_CACHE_DEFAULT_MEMORY_MB` (`MRC:3`).
const DEFAULT_BUDGET_MB: u32 = 64;
/// `METADATA_CACHE_CONNECTION_SHARE` (`MRC:9`).
const CONNECTION_SHARE: f64 = 0.25;

/// The JSON name of an object kind (`"VIEW"`, `"PACKAGE_BODY"`), as Vue's `ObjectSourceKind` strings.
fn kind_name(kind: &ObjectSourceKind) -> String {
    serde_json::to_value(kind).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default()
}

/// `ObjectDdlRequest` (`ODC:24`); `object_type: None` keys as `TABLE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectDdlRequest {
    pub connection_id: String,
    pub database: String,
    pub schema: String,
    pub table_name: String,
    pub object_type: Option<ObjectSourceKind>,
    pub catalog: Option<String>,
}

impl ObjectDdlRequest {
    /// `objectDdlCacheKey` (`ODC:71`): every segment `encodeURIComponent`-ed, a trailing `:`.
    pub fn cache_key(&self) -> String {
        let kind = self.object_type.as_ref().map_or_else(|| "TABLE".to_string(), kind_name);
        let segments = [
            OBJECT_DDL_CACHE_PREFIX.to_string(),
            encode_uri_component(&self.connection_id),
            encode_uri_component(&self.database),
            encode_uri_component(&self.schema),
            encode_uri_component(&self.table_name),
            encode_uri_component(self.catalog.as_deref().unwrap_or("")),
            encode_uri_component(&kind),
        ];
        format!("{}:", segments.join(":"))
    }

    /// `ddlRequest()` (`TSE:333-341`): the metadata schema, no object type.
    pub fn for_structure_target(t: &StructureTarget) -> Self {
        Self {
            connection_id: t.connection_id.clone(),
            database: t.database.clone(),
            schema: t.metadata_schema.clone(),
            table_name: t.table_name.clone(),
            object_type: None,
            catalog: t.catalog.clone(),
        }
    }
}

/// How a [`DdlCache::load`] was served (`ObjectDdlLoadResult.cacheStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DdlCacheStatus {
    Memory,
    Disk,
    Remote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DdlLoad {
    pub ddl: String,
    pub status: DdlCacheStatus,
}

/// `MetadataCacheInvalidation`: each level only counts when the levels above it are set (empty
/// counts as unset, as Vue's falsy checks do).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetadataMatch {
    pub connection_id: Option<String>,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub table_name: Option<String>,
}

impl MetadataMatch {
    pub fn connection(id: &str) -> Self {
        Self { connection_id: Some(id.to_string()), ..Self::default() }
    }

    /// `invalidateMetadataCachesForNode` (`CS:2100-2108`): the table name is `node.tableName`, else
    /// the label of a table, view, materialized view, Mongo collection or DynamoDB table. A node
    /// without a connection matches nothing.
    pub fn for_node(node: &TreeNode) -> Option<Self> {
        let connection_id = node.connection_id.clone().filter(|id| !id.is_empty())?;
        let named = node.table_name.clone().filter(|name| !name.is_empty());
        let is_table_like = matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView)
            || matches!(node.node_type.as_str(), "mongo-collection" | "dynamodb-table");
        let table_name = named.or_else(|| is_table_like.then(|| node.label.clone()).filter(|label| !label.is_empty()));
        Some(Self {
            connection_id: Some(connection_id),
            database: node.database.clone().filter(|value| !value.is_empty()),
            schema: node.schema.clone().filter(|value| !value.is_empty()),
            table_name,
        })
    }

    /// `invalidationPrefix` (`ODC:75-86` == `OMC:62-73`): `root:` plus the encoded levels, stopping
    /// at the first unset one.
    pub fn prefix(&self, root: &str) -> String {
        let mut parts = vec![root.to_string()];
        for level in [&self.connection_id, &self.database, &self.schema, &self.table_name] {
            match level.as_deref().filter(|value| !value.is_empty()) {
                Some(value) => parts.push(encode_uri_component(value)),
                None => break,
            }
        }
        format!("{}:", parts.join(":"))
    }
}

/// `encodeEnvelope` (`ODC:88`): `{ version: 1, cachedAt: ISO, ddl }`.
pub fn encode_envelope(ddl: &str, now_ms: i64) -> Value {
    json!({ "version": 1, "cachedAt": iso_string(now_ms), "ddl": ddl })
}

/// `decodeCachedDdl` (`ODC:88-94`): `None` for a payload that is not a version-1 envelope with a
/// parsable `cachedAt` no older than 24 h and a string `ddl`.
pub fn decode_envelope(payload: &Value, now_ms: i64) -> Option<String> {
    let envelope = payload.as_object()?;
    let cached_at = envelope.get("cachedAt").and_then(Value::as_str).and_then(parse_iso_ms)?;
    let version_ok = envelope.get("version").and_then(Value::as_f64) == Some(1.0);
    if !version_ok || now_ms - cached_at > MAX_PERSISTED_DDL_AGE.as_millis() as i64 {
        return None;
    }
    envelope.get("ddl").and_then(Value::as_str).map(str::to_string)
}

/// The persisted tier (`schema_cache` rows).
pub trait DdlStore: 'static {
    /// `loadSchemaCacheSafe` (`ODC:43`): an error answers `None`.
    fn load(&self, key: String) -> LocalBoxFuture<'static, Option<Value>>;
    /// `saveSchemaCacheSafe`: best effort.
    fn save(&self, key: String, payload: Value) -> LocalBoxFuture<'static, ()>;
    /// `deleteSchemaCachePrefixSafe`: best effort.
    fn delete_prefix(&self, prefix: String) -> LocalBoxFuture<'static, ()>;
    /// `Date.now()`.
    fn now_ms(&self) -> i64;
}

/// The remote tier.
pub trait DdlBackend: 'static {
    /// `getTableDisplayDdl` (Tauri `get_table_ddl` with `includePostgresAccess: true`).
    fn display_ddl(&self, request: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>>;
}

type SharedUnit = Shared<LocalBoxFuture<'static, ()>>;
type SharedDdl = Shared<LocalBoxFuture<'static, Result<String, String>>>;

/// `InFlightDdlLoad` (`ODC:18`).
struct RemoteLoad {
    id: u64,
    force: bool,
    /// Set by an invalidation: the load still answers its callers but writes nothing back.
    invalidated: Rc<Cell<bool>>,
    result: SharedDdl,
}

/// `ActiveCacheReadToken`: lives only while one disk read runs.
struct ReadToken {
    key: String,
    id: u64,
    invalidated: Cell<bool>,
}

/// A disk read in progress: dropping it ends the read, as Vue's `finally { activeCacheReads.finish }`
/// (`ODC:187-191`), also when the caller drops the `load` future mid-read (a closed View DDL dialog,
/// review A4).
struct ActiveRead {
    inner: Rc<RefCell<Inner>>,
    token: Rc<ReadToken>,
}

impl Drop for ActiveRead {
    fn drop(&mut self) {
        // Never borrowed across an await, so the borrow is free here; skip rather than panic in a drop.
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.finish_read(&self.token);
        }
    }
}

struct Pending {
    id: u64,
    done: SharedUnit,
}

struct MemoryEntry {
    value: String,
    connection_id: String,
    size_bytes: usize,
    touched: u64,
}

struct Inner {
    store: Rc<dyn DdlStore>,
    executor: ForegroundExecutor,
    memory: HashMap<String, MemoryEntry>,
    total_bytes: usize,
    budget_mb: u32,
    clock: u64,
    next_id: u64,
    remote_loads: HashMap<String, RemoteLoad>,
    active_reads: HashMap<String, Vec<Rc<ReadToken>>>,
    pending_invalidations: HashMap<String, Pending>,
    pending_writes: HashMap<String, Pending>,
}

impl Inner {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn budget_bytes(&self) -> usize {
        self.budget_mb as usize * 1024 * 1024
    }

    fn connection_budget_bytes(&self) -> usize {
        (self.budget_bytes() as f64 * CONNECTION_SHARE).floor() as usize
    }

    fn connection_bytes(&self, connection_id: &str) -> usize {
        self.memory.values().filter(|entry| entry.connection_id == connection_id).map(|entry| entry.size_bytes).sum()
    }

    fn remove_memory(&mut self, key: &str) {
        if let Some(entry) = self.memory.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.size_bytes);
        }
    }

    /// `invalidateMetadataRuntimeCachePrefix` (`MRC:221-227`).
    fn remove_memory_prefix(&mut self, prefix: &str) {
        let keys: Vec<String> = self.memory.keys().filter(|key| key.starts_with(prefix)).cloned().collect();
        for key in keys {
            self.remove_memory(&key);
        }
    }

    /// `evictOldest` (`MRC:138-145`).
    fn evict_oldest(&mut self, connection_id: Option<&str>) -> bool {
        let oldest = self
            .memory
            .iter()
            .filter(|(_, entry)| connection_id.is_none_or(|id| entry.connection_id == id))
            .min_by_key(|(_, entry)| entry.touched)
            .map(|(key, _)| key.clone());
        match oldest {
            Some(key) => {
                self.remove_memory(&key);
                true
            }
            None => false,
        }
    }

    /// `evictForInsert` (`MRC:147-157`).
    fn evict_for_insert(&mut self, connection_id: &str, size_bytes: usize) -> bool {
        while self.connection_bytes(connection_id) + size_bytes > self.connection_budget_bytes() {
            if !self.evict_oldest(Some(connection_id)) {
                return false;
            }
        }
        while self.total_bytes + size_bytes > self.budget_bytes() {
            if !self.evict_oldest(None) {
                return false;
            }
        }
        true
    }

    /// `getMetadataRuntimeCache` (`MRC:192-204`): a hit is touched again.
    fn memory_hit(&mut self, key: &str) -> Option<String> {
        let touched = self.tick();
        let entry = self.memory.get_mut(key)?;
        entry.touched = touched;
        Some(entry.value.clone())
    }

    /// `setMetadataRuntimeCache` (`MRC:206-219`): `estimateValueBytes` is `max(256, utf8(JSON) * 2 +
    /// 512)`; an entry over 1 MiB is skipped (an older one under the key stays, as in Vue).
    fn memory_store(&mut self, key: &str, ddl: &str, connection_id: &str) {
        let json_len = serde_json::to_string(ddl).map_or(4, |json| json.len());
        let size_bytes = (json_len * 2 + 512).max(256);
        if size_bytes > MAX_MEMORY_ENTRY_BYTES {
            return;
        }
        self.remove_memory(key);
        if !self.evict_for_insert(connection_id, size_bytes) {
            return;
        }
        let touched = self.tick();
        self.memory.insert(
            key.to_string(),
            MemoryEntry { value: ddl.to_string(), connection_id: connection_id.to_string(), size_bytes, touched },
        );
        self.total_bytes += size_bytes;
    }

    /// `invalidateRemoteLoad` (`ODC:101`).
    fn invalidate_remote_load(&mut self, key: &str) {
        if let Some(load) = self.remote_loads.remove(key) {
            load.invalidated.set(true);
        }
    }

    fn invalidate_remote_loads_prefix(&mut self, prefix: &str) {
        let keys: Vec<String> = self.remote_loads.keys().filter(|key| key.starts_with(prefix)).cloned().collect();
        for key in keys {
            self.invalidate_remote_load(&key);
        }
    }

    /// `ActiveCacheReadTracker.invalidatePrefix`.
    fn invalidate_reads(&mut self, prefix: &str) {
        for (key, reads) in &self.active_reads {
            if key.starts_with(prefix) {
                for token in reads {
                    token.invalidated.set(true);
                }
            }
        }
    }

    fn begin_read(&mut self, key: &str) -> Rc<ReadToken> {
        let token = Rc::new(ReadToken { key: key.to_string(), id: self.next_id(), invalidated: Cell::new(false) });
        self.active_reads.entry(key.to_string()).or_default().push(token.clone());
        token
    }

    fn finish_read(&mut self, token: &ReadToken) {
        if let Some(reads) = self.active_reads.get_mut(&token.key) {
            reads.retain(|read| read.id != token.id);
            if reads.is_empty() {
                self.active_reads.remove(&token.key);
            }
        }
    }

    /// The prefix half of every cancel and invalidation that has no disk delete: reads, loads and
    /// memory under `prefix`.
    fn drop_volatile(&mut self, prefix: &str) {
        self.invalidate_reads(prefix);
        self.invalidate_remote_loads_prefix(prefix);
        self.remove_memory_prefix(prefix);
    }

    /// `waitForPendingInvalidations` (`ODC:96`): the deletes whose prefix covers `key`.
    fn invalidations_covering(&self, key: &str) -> Vec<SharedUnit> {
        self.pending_invalidations
            .iter()
            .filter(|(prefix, _)| key.starts_with(prefix.as_str()))
            .map(|(_, pending)| pending.done.clone())
            .collect()
    }

    fn writes_under(&self, prefix: &str) -> Vec<SharedUnit> {
        self.pending_writes
            .iter()
            .filter(|(key, _)| key.starts_with(prefix))
            .map(|(_, pending)| pending.done.clone())
            .collect()
    }
}

/// A detached background step: `work` runs on the foreground executor at once, `register` stores
/// its completion for later waiters.
fn spawn_shared(executor: &ForegroundExecutor, work: impl std::future::Future<Output = ()> + 'static) -> SharedUnit {
    let (done_tx, done_rx) = oneshot::channel::<()>();
    executor
        .spawn(async move {
            work.await;
            let _ = done_tx.send(());
        })
        .detach();
    async move {
        let _ = done_rx.await;
    }
    .boxed_local()
    .shared()
}

/// The DDL cache global (R3).
#[derive(Clone)]
pub struct DdlCache {
    inner: Rc<RefCell<Inner>>,
}

impl Global for DdlCache {}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DdlCacheDebug {
    pub active_reads: usize,
    pub pending_invalidations: usize,
    pub pending_writes: usize,
    pub remote_loads: usize,
}

impl DdlCache {
    pub fn new(store: Rc<dyn DdlStore>, executor: ForegroundExecutor) -> Self {
        Self {
            inner: Rc::new(RefCell::new(Inner {
                store,
                executor,
                memory: HashMap::new(),
                total_bytes: 0,
                budget_mb: DEFAULT_BUDGET_MB,
                clock: 0,
                next_id: 0,
                remote_loads: HashMap::new(),
                active_reads: HashMap::new(),
                pending_invalidations: HashMap::new(),
                pending_writes: HashMap::new(),
            })),
        }
    }

    /// `configureMetadataRuntimeCache` (`MRC:166-186`), as the facet cache applies it: normalized
    /// (over 512 → 64, under 16 → 16), then each connection and the total are evicted down to it.
    pub fn set_budget_mb(&self, mb: u32) {
        let mut inner = self.inner.borrow_mut();
        inner.budget_mb = if mb > 512 { DEFAULT_BUDGET_MB } else { mb.max(16) };
        let connections: std::collections::HashSet<String> =
            inner.memory.values().map(|entry| entry.connection_id.clone()).collect();
        for connection_id in connections {
            while inner.connection_bytes(&connection_id) > inner.connection_budget_bytes() {
                if !inner.evict_oldest(Some(&connection_id)) {
                    break;
                }
            }
        }
        while inner.total_bytes > inner.budget_bytes() {
            if !inner.evict_oldest(None) {
                break;
            }
        }
    }

    /// `loadObjectDdl` (`ODC:167-204`). Non-force: wait for pending invalidations under the key,
    /// then memory, then disk (an invalidated read token goes remote), then a shared remote load.
    /// Force: reuse a running force load, else drop the in-flight load, active reads and the memory
    /// entry, await the key's disk delete, then load remote and overwrite. A remote result is kept
    /// in memory and persisted (up to 5 MB) only while its load was not invalidated.
    pub async fn load(
        &self,
        request: &ObjectDdlRequest,
        force: bool,
        backend: Rc<dyn DdlBackend>,
    ) -> Result<DdlLoad, String> {
        let key = request.cache_key();
        if force {
            let running = {
                let inner = self.inner.borrow();
                inner.remote_loads.get(&key).filter(|load| load.force).map(|load| load.result.clone())
            };
            if let Some(running) = running {
                return Ok(DdlLoad { ddl: running.await?, status: DdlCacheStatus::Remote });
            }
            // Everything up to the delete's registration runs before the first await, so a normal
            // read that starts next waits for this delete and then joins the load started below.
            let (prior, deletion) = {
                let mut inner = self.inner.borrow_mut();
                inner.invalidate_remote_load(&key);
                inner.invalidate_reads(&key);
                inner.remove_memory_prefix(&key);
                let prior = inner.invalidations_covering(&key);
                drop(inner);
                (prior, self.invalidate_persisted_prefix(&key))
            };
            futures::future::join(futures::future::join_all(prior), deletion).await;
        } else {
            self.wait_for_invalidations(&key).await;
        }

        if !force {
            if let Some(ddl) = self.inner.borrow_mut().memory_hit(&key) {
                return Ok(DdlLoad { ddl, status: DdlCacheStatus::Memory });
            }
            let (read, store) = {
                let mut inner = self.inner.borrow_mut();
                let token = inner.begin_read(&key);
                (ActiveRead { inner: self.inner.clone(), token }, inner.store.clone())
            };
            let payload = store.load(key.clone()).await;
            let now_ms = store.now_ms();
            let invalidated = read.token.invalidated.get();
            drop(read);
            let cached = payload.as_ref().and_then(|payload| decode_envelope(payload, now_ms));
            if invalidated {
                self.wait_for_invalidations(&key).await;
                let ddl = self.load_remote(request, &key, false, backend).await?;
                return Ok(DdlLoad { ddl, status: DdlCacheStatus::Remote });
            }
            if let Some(ddl) = cached {
                self.inner.borrow_mut().memory_store(&key, &ddl, &request.connection_id);
                return Ok(DdlLoad { ddl, status: DdlCacheStatus::Disk });
            }
        }

        let ddl = self.load_remote(request, &key, force, backend).await?;
        Ok(DdlLoad { ddl, status: DdlCacheStatus::Remote })
    }

    async fn wait_for_invalidations(&self, key: &str) {
        let pending = self.inner.borrow().invalidations_covering(key);
        if !pending.is_empty() {
            futures::future::join_all(pending).await;
        }
    }

    /// `loadRemoteDdl` (`ODC:140-165`).
    async fn load_remote(
        &self,
        request: &ObjectDdlRequest,
        key: &str,
        force: bool,
        backend: Rc<dyn DdlBackend>,
    ) -> Result<String, String> {
        let shared = {
            let mut inner = self.inner.borrow_mut();
            match inner.remote_loads.get(key) {
                Some(existing) if !force || existing.force => Some(existing.result.clone()),
                Some(_) => {
                    inner.invalidate_remote_load(key);
                    None
                }
                None => None,
            }
        };
        if let Some(shared) = shared {
            return shared.await;
        }

        let invalidated = Rc::new(Cell::new(false));
        let (tx, rx) = oneshot::channel::<Result<String, String>>();
        let result: SharedDdl =
            async move { rx.await.unwrap_or_else(|_| Err("DDL load was dropped".to_string())) }.boxed_local().shared();
        let (id, executor) = {
            let mut inner = self.inner.borrow_mut();
            let id = inner.next_id();
            inner.remote_loads.insert(
                key.to_string(),
                RemoteLoad { id, force, invalidated: invalidated.clone(), result: result.clone() },
            );
            (id, inner.executor.clone())
        };
        let fetch = backend.display_ddl(request);
        let (cache, key_owned, connection_id) = (self.clone(), key.to_string(), request.connection_id.clone());
        executor
            .spawn(async move {
                let outcome = fetch.await;
                if let Ok(ddl) = &outcome {
                    if !invalidated.get() {
                        cache.inner.borrow_mut().memory_store(&key_owned, ddl, &connection_id);
                        if ddl.encode_utf16().count() <= MAX_PERSISTED_DDL_CHARS {
                            cache.persist(&key_owned, ddl, invalidated.clone());
                        }
                    }
                }
                {
                    let mut inner = cache.inner.borrow_mut();
                    if inner.remote_loads.get(&key_owned).is_some_and(|load| load.id == id) {
                        inner.remote_loads.remove(&key_owned);
                    }
                }
                let _ = tx.send(outcome);
            })
            .detach();
        result.await
    }

    /// `persistSchemaCache` (`ODC:108-118`): a detached write that follows the key's previous one
    /// and is skipped when its load was invalidated meanwhile.
    fn persist(&self, key: &str, ddl: &str, invalidated: Rc<Cell<bool>>) {
        let mut inner = self.inner.borrow_mut();
        let previous = inner.pending_writes.get(key).map(|pending| pending.done.clone());
        let id = inner.next_id();
        let (store, executor) = (inner.store.clone(), inner.executor.clone());
        let payload = encode_envelope(ddl, store.now_ms());
        let (cache, key_owned) = (self.clone(), key.to_string());
        let done = spawn_shared(&executor, async move {
            if let Some(previous) = previous {
                previous.await;
            }
            if !invalidated.get() {
                store.save(key_owned.clone(), payload).await;
            }
            let mut inner = cache.inner.borrow_mut();
            if inner.pending_writes.get(&key_owned).is_some_and(|pending| pending.id == id) {
                inner.pending_writes.remove(&key_owned);
            }
        });
        inner.pending_writes.insert(key.to_string(), Pending { id, done });
    }

    /// `invalidatePersistedPrefix` (`ODC:127-137`): one delete per prefix, after the writes under it.
    fn invalidate_persisted_prefix(&self, prefix: &str) -> SharedUnit {
        let mut inner = self.inner.borrow_mut();
        if let Some(existing) = inner.pending_invalidations.get(prefix) {
            return existing.done.clone();
        }
        let id = inner.next_id();
        let (store, executor) = (inner.store.clone(), inner.executor.clone());
        let (cache, prefix_owned) = (self.clone(), prefix.to_string());
        let done = spawn_shared(&executor, async move {
            // `waitForPendingWrites` (`ODC:119-125`): a write registered meanwhile counts too.
            loop {
                let writes = cache.inner.borrow().writes_under(&prefix_owned);
                if writes.is_empty() {
                    break;
                }
                futures::future::join_all(writes).await;
            }
            store.delete_prefix(prefix_owned.clone()).await;
            let mut inner = cache.inner.borrow_mut();
            if inner.pending_invalidations.get(&prefix_owned).is_some_and(|pending| pending.id == id) {
                inner.pending_invalidations.remove(&prefix_owned);
            }
        });
        inner.pending_invalidations.insert(prefix.to_string(), Pending { id, done: done.clone() });
        done
    }

    /// `invalidateObjectDdlCache` (`ODC:206-210`, DDL half). Memory, in-flight loads and active
    /// reads are dropped before this returns its future; the disk delete is registered as pending
    /// (after the pending writes under the prefix) and runs without being polled.
    pub fn invalidate(&self, m: &MetadataMatch) -> LocalBoxFuture<'static, ()> {
        let prefix = m.prefix(OBJECT_DDL_CACHE_PREFIX);
        self.inner.borrow_mut().drop_volatile(&prefix);
        self.invalidate_persisted_prefix(&prefix).boxed_local()
    }

    /// `invalidateObjectDdl` (`ODC:216`, DDL half): the exact key.
    pub fn invalidate_request(&self, request: &ObjectDdlRequest) -> LocalBoxFuture<'static, ()> {
        let key = request.cache_key();
        {
            let mut inner = self.inner.borrow_mut();
            inner.invalidate_reads(&key);
            inner.invalidate_remote_load(&key);
            inner.remove_memory_prefix(&key);
        }
        self.invalidate_persisted_prefix(&key).boxed_local()
    }

    /// `cancelObjectDdlLoadsForConnection` (`ODC:233`): no disk delete.
    pub fn cancel_connection(&self, connection_id: &str) {
        let prefix = format!("{OBJECT_DDL_CACHE_PREFIX}:{}:", encode_uri_component(connection_id));
        self.inner.borrow_mut().drop_volatile(&prefix);
    }

    /// `cancelObjectDdlLoadsForDatabase` (`ODC:240`): no disk delete.
    pub fn cancel_database(&self, connection_id: &str, database: &str) {
        let prefix = format!(
            "{OBJECT_DDL_CACHE_PREFIX}:{}:{}:",
            encode_uri_component(connection_id),
            encode_uri_component(database)
        );
        self.inner.borrow_mut().drop_volatile(&prefix);
    }

    /// `getObjectDdlCacheDebugStateForTests` (`ODC:247`), with the other bookkeeping maps.
    pub fn debug_state(&self) -> DdlCacheDebug {
        let inner = self.inner.borrow();
        DdlCacheDebug {
            active_reads: inner.active_reads.values().map(Vec::len).sum(),
            pending_invalidations: inner.pending_invalidations.len(),
            pending_writes: inner.pending_writes.len(),
            remote_loads: inner.remote_loads.len(),
        }
    }

    /// The number of entries in the memory tier (tests).
    pub fn memory_len(&self) -> usize {
        self.inner.borrow().memory.len()
    }
}

/// `schema_cache` rows through `Storage` on `services::runtime()`.
pub struct CoreDdlStore {
    services: Services,
}

impl CoreDdlStore {
    pub fn new(services: Services) -> Self {
        Self { services }
    }
}

impl DdlStore for CoreDdlStore {
    fn load(&self, key: String) -> LocalBoxFuture<'static, Option<Value>> {
        let storage = self.services.storage.clone();
        Box::pin(async move {
            let runtime = crate::services::runtime().ok()?;
            runtime.spawn(async move { storage.load_schema_cache(&key).await }).await.ok()?.ok().flatten()
        })
    }

    fn save(&self, key: String, payload: Value) -> LocalBoxFuture<'static, ()> {
        let storage = self.services.storage.clone();
        Box::pin(async move {
            if let Ok(runtime) = crate::services::runtime() {
                let _ = runtime.spawn(async move { storage.save_schema_cache(&key, &payload).await }).await;
            }
        })
    }

    fn delete_prefix(&self, prefix: String) -> LocalBoxFuture<'static, ()> {
        let storage = self.services.storage.clone();
        Box::pin(async move {
            if let Ok(runtime) = crate::services::runtime() {
                let _ = runtime.spawn(async move { storage.delete_schema_cache_prefix(&prefix).await }).await;
            }
        })
    }

    fn now_ms(&self) -> i64 {
        crate::sidebar::cache::now_ms()
    }
}

/// `getTableDisplayDdl` over dbx-core: ensure-connected, then the Doris external-catalog branch or
/// `get_table_display_ddl_core` (`src-tauri/src/commands/schema.rs:559-584`, `template_data.rs:80`).
/// Errors are scrubbed of the connection's secrets.
pub struct CoreDdlBackend {
    services: Services,
    executor: crate::query::executor::Executor,
}

impl CoreDdlBackend {
    pub fn new(services: Services, executor: crate::query::executor::Executor) -> Self {
        Self { services, executor }
    }
}

impl DdlBackend for CoreDdlBackend {
    fn display_ddl(&self, request: &ObjectDdlRequest) -> LocalBoxFuture<'static, Result<String, String>> {
        let (services, executor, request) = (self.services.clone(), self.executor.clone(), request.clone());
        Box::pin(async move {
            executor.ensure_connected(&request.connection_id).await?;
            let runtime = crate::services::runtime()?;
            let state = services.state.clone();
            let call = request.clone();
            let outcome = runtime
                .spawn(async move {
                    use dbx_core::schema as core;
                    if let Some(catalog) =
                        core::resolve_external_doris_catalog(&state, &call.connection_id, call.catalog.as_deref()).await
                    {
                        return boxed_future(|| {
                            core::get_doris_catalog_table_ddl_core(
                                &state,
                                &call.connection_id,
                                &catalog,
                                &call.database,
                                &call.table_name,
                            )
                        })
                        .await;
                    }
                    boxed_future(|| {
                        core::get_table_display_ddl_core(
                            &state,
                            &call.connection_id,
                            &call.database,
                            &call.schema,
                            &call.table_name,
                            call.object_type.clone(),
                        )
                    })
                    .await
                })
                .await
                .map_err(|error| format!("dbx-core task failed: {error}"))?;
            match outcome {
                Ok(ddl) => Ok(ddl),
                Err(text) => Err(executor.scrub_error(&request.connection_id, text).await),
            }
        })
    }
}
