//! The result runtime cache, I/O part (P2.7 Task 7): the snapshot rows in `tab_runtime_cache`, through
//! `Storage::{save,load,list_tab_runtime_cache_metadata,prune}_tab_runtime_cache`, the delete by key and
//! the delete by owner (`dbx-core/src/storage.rs:4668-4855`).
//!
//! Mirrors `writeTabResultSnapshot`, `readTabResultSnapshot`, `deleteTabResultSnapshot`,
//! `pruneTabResultSnapshots` and `deleteTabResultSnapshotsForOwner` (`lib/tabs/tabResultCache.ts:839-907`)
//! over the SQLite backend Tauri uses: a write bumps the key's version and is dropped when a later write or
//! a delete of the same key bumped it again before it reached the database (`bumpCacheKeyVersion`,
//! `isCurrentCacheKeyVersion`).
//!
//! Every call runs on `services::runtime()`: the encode and decode on its blocking pool, the database calls
//! on its workers. Nothing here blocks the GPUI foreground thread; the caller awaits the returned future
//! from a `cx.spawn` and applies the answer only if it is still current. Rows hold result data only, with
//! the tab's connection id as `owner_id`; a connection config or a secret is never read here.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, OnceLock};

use dbx_core::storage::{Storage, TabRuntimeCacheMetadata, TabRuntimeCachePruneResult};
use gpui_kit::{App, Global};

use super::result_cache::{decode_snapshot, encode_snapshot, PruneOptions, ResultCachePolicy, ResultSnapshot};
use crate::services::{self, Services};

impl Global for ResultCachePolicy {}

/// The version of each key with a write or delete in flight.
fn versions() -> &'static Mutex<HashMap<String, u64>> {
    static VERSIONS: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    VERSIONS.get_or_init(Mutex::default)
}

fn bump_version(key: &str) -> u64 {
    let mut versions = versions().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let next = versions.get(key).copied().unwrap_or(0) + 1;
    versions.insert(key.to_string(), next);
    next
}

fn is_current(key: &str, version: u64) -> bool {
    let versions = versions().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    versions.get(key).copied() == Some(version)
}

fn clear_if_current(key: &str, version: u64) {
    let mut versions = versions().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if versions.get(key).copied() == Some(version) {
        versions.remove(key);
    }
}

/// Test seam: writes of keys starting with one of these prefixes fail (a full disk, a locked database).
#[cfg(test)]
fn failing_prefixes() -> &'static Mutex<Vec<String>> {
    static PREFIXES: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    PREFIXES.get_or_init(Mutex::default)
}

/// Makes every write of a key starting with `prefix` fail (tests only; prefixes are per tab, so tests
/// running in parallel do not see each other's).
#[cfg(test)]
pub(crate) fn fail_writes_with_prefix(prefix: &str) {
    failing_prefixes().lock().unwrap().push(prefix.to_string());
}

#[cfg(test)]
fn write_should_fail(key: &str) -> bool {
    failing_prefixes().lock().unwrap().iter().any(|prefix| key.starts_with(prefix.as_str()))
}

#[cfg(not(test))]
fn write_should_fail(_key: &str) -> bool {
    false
}

/// Runs `future` on the dbx-core runtime; `None` when the runtime is unavailable or the task failed.
fn on_runtime<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> impl Future<Output = Option<T>> {
    let handle = services::runtime().ok().map(|runtime| runtime.spawn(future));
    async move {
        match handle {
            Some(handle) => handle.await.ok(),
            None => None,
        }
    }
}

/// The cache over the app's `Storage`. Cheap to clone.
#[derive(Clone)]
pub struct ResultCacheService {
    storage: Storage,
}

impl ResultCacheService {
    pub fn new(storage: Storage) -> Self {
        ResultCacheService { storage }
    }

    /// The app's cache: `None` without `Services` (partial test setups) or under
    /// [`ResultCachePolicy::Disabled`] (the memory scenario runner, Ruling R11). Without it every result
    /// stays in memory, as P2.4 kept them.
    pub fn for_app(cx: &App) -> Option<Self> {
        if cx.try_global::<ResultCachePolicy>().is_some_and(|policy| *policy == ResultCachePolicy::Disabled) {
            return None;
        }
        cx.try_global::<Services>().map(|services| Self::new(services.storage.clone()))
    }

    /// `writeTabResultSnapshot(key, snapshot, ownerId)`: `true` once the row is written. `false` when the
    /// encode or the write failed, or a later write or delete of `key` superseded this one.
    pub fn write(
        &self,
        key: String,
        snapshot: ResultSnapshot,
        owner_id: Option<String>,
    ) -> impl Future<Output = bool> + use<> {
        let storage = self.storage.clone();
        let version = bump_version(&key);
        let task = on_runtime(async move {
            let encoded = tokio::task::spawn_blocking(move || {
                let stats = snapshot.stats();
                (encode_snapshot(&snapshot), stats)
            })
            .await;
            let written = match encoded {
                _ if write_should_fail(&key) => false,
                Ok((bytes, (rows, columns))) if !bytes.is_empty() && is_current(&key, version) => {
                    match storage.save_tab_runtime_cache(&key, bytes, rows as i64, columns as i64, owner_id).await {
                        Ok(()) => is_current(&key, version),
                        Err(error) => {
                            eprintln!("DBX_GPUI result-cache-write-error {key} {error}");
                            false
                        }
                    }
                }
                _ => false,
            };
            clear_if_current(&key, version);
            written
        });
        async move { task.await.unwrap_or(false) }
    }

    /// `readTabResultSnapshot(key)`: `None` for a missing row, a read error, or a row that does not decode
    /// (a Tauri msgpack row, a corrupt one: Ruling R2). Reading touches the row's `last_accessed_at`.
    pub fn read(&self, key: String) -> impl Future<Output = Option<ResultSnapshot>> + use<> {
        let storage = self.storage.clone();
        let task = on_runtime(async move {
            let entry = match storage.load_tab_runtime_cache(&key).await {
                Ok(entry) => entry?,
                Err(error) => {
                    eprintln!("DBX_GPUI result-cache-read-error {key} {error}");
                    return None;
                }
            };
            let payload = entry.payload;
            tokio::task::spawn_blocking(move || decode_snapshot(&payload)).await.ok().flatten()
        });
        async move { task.await.flatten() }
    }

    /// `deleteTabResultSnapshot(key)`: a write of `key` still in flight is superseded.
    pub fn delete(&self, key: String) -> impl Future<Output = ()> + use<> {
        let storage = self.storage.clone();
        let version = bump_version(&key);
        let task = on_runtime(async move {
            if let Err(error) = storage.delete_tab_runtime_cache(&key).await {
                eprintln!("DBX_GPUI result-cache-delete-error {key} {error}");
            }
            clear_if_current(&key, version);
        });
        async move {
            task.await;
        }
    }

    /// Deletes every key in `keys`, in order.
    pub fn delete_all(&self, keys: Vec<String>) -> impl Future<Output = ()> + use<> {
        let deletes: Vec<_> = keys.into_iter().map(|key| self.delete(key)).collect();
        async move {
            for delete in deletes {
                delete.await;
            }
        }
    }

    /// `deleteTabResultSnapshotsForOwner(ownerId)`: the rows a connection owns; how many went.
    pub fn delete_owner(&self, owner_id: String) -> impl Future<Output = Result<usize, String>> + use<> {
        let storage = self.storage.clone();
        let task = on_runtime(async move { storage.delete_tab_runtime_cache_owner(&owner_id).await });
        async move { task.await.unwrap_or_else(|| Err("dbx-core runtime unavailable".into())) }
    }

    /// `pruneTabResultSnapshots(liveKeys)` with the defaults: 512 MiB, 24 h orphan grace, 30 days
    /// (`tabResultCache.ts:890-903`). The selection is `select_result_cache_prune_keys`, run by the
    /// database layer.
    pub fn prune(
        &self,
        live_keys: Vec<String>,
    ) -> impl Future<Output = Result<TabRuntimeCachePruneResult, String>> + use<> {
        let storage = self.storage.clone();
        let options = PruneOptions::startup(live_keys);
        let task = on_runtime(async move {
            storage
                .prune_tab_runtime_cache(
                    options.live_keys,
                    options.max_bytes,
                    options.orphan_grace_ms,
                    options.max_age_ms,
                )
                .await
        });
        async move { task.await.unwrap_or_else(|| Err("dbx-core runtime unavailable".into())) }
    }

    /// The rows' metadata (`listTabRuntimeCacheMetadata`), oldest access first.
    pub fn list_metadata(&self) -> impl Future<Output = Result<Vec<TabRuntimeCacheMetadata>, String>> + use<> {
        let storage = self.storage.clone();
        let task = on_runtime(async move { storage.list_tab_runtime_cache_metadata().await });
        async move { task.await.unwrap_or_else(|| Err("dbx-core runtime unavailable".into())) }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::app_paths::AppPaths;
    use crate::grid::CompactResult;
    use crate::query::results::{Displayed, ResultSet};
    use crate::tabs::result_cache::SnapshotDisplayed;

    fn block<T>(future: impl Future<Output = T>) -> T {
        futures::executor::block_on(future)
    }

    fn snapshot(rows: usize) -> ResultSnapshot {
        let result: dbx_core::types::QueryResult = serde_json::from_value(json!({
            "columns": ["n"], "rows": (0..rows).map(|n| json!([n])).collect::<Vec<_>>(),
            "affected_rows": 0, "execution_time_ms": 0,
        }))
        .unwrap();
        let displayed = Displayed::from_sets(vec![ResultSet::from_shared(Arc::new(CompactResult::from(result)))], "q");
        ResultSnapshot {
            displayed: Some(SnapshotDisplayed::from_displayed(&displayed)),
            runs: Vec::new(),
            active_run_id: None,
            cached_at: 1,
        }
    }

    #[test]
    fn write_read_delete_and_owner() {
        let root = tempfile::tempdir().unwrap();
        let services = crate::services::open(AppPaths::at(root.path().join("data"))).expect("services");
        let cache = ResultCacheService::new(services.storage.clone());
        assert!(block(cache.write("tab:a:result".into(), snapshot(3), Some("c1".into()))));
        let read = block(cache.read("tab:a:result".into())).expect("the row");
        assert_eq!(read.displayed.unwrap().sets[0].result.rows.len(), 3);
        assert!(block(cache.read("tab:missing:result".into())).is_none());
        block(cache.delete("tab:a:result".into()));
        assert!(block(cache.read("tab:a:result".into())).is_none());
        assert!(block(cache.write("tab:b:result".into(), snapshot(1), Some("c1".into()))));
        assert_eq!(block(cache.delete_owner("c1".into())), Ok(1));
        assert!(block(cache.list_metadata()).unwrap().is_empty());
    }

    /// A row the importer copied from Tauri is read as missing (Ruling R2), never an error.
    #[test]
    fn foreign_row_reads_as_missing() {
        let root = tempfile::tempdir().unwrap();
        let services = crate::services::open(AppPaths::at(root.path().join("data"))).expect("services");
        block(on_runtime({
            let storage = services.storage.clone();
            async move { storage.save_tab_runtime_cache("tab:t:result", vec![0x87, 0xa5, 0x6d], 0, 0, None).await }
        }))
        .unwrap()
        .unwrap();
        let cache = ResultCacheService::new(services.storage.clone());
        assert!(block(cache.read("tab:t:result".into())).is_none());
    }

    /// `bumpCacheKeyVersion` / `isCurrentCacheKeyVersion`: a later write or delete makes an earlier version
    /// stale; clearing only removes the current one.
    #[test]
    fn a_later_version_supersedes_an_earlier_one() {
        let key = "tab:version-test:result";
        let first = bump_version(key);
        assert!(is_current(key, first));
        let second = bump_version(key);
        assert!(!is_current(key, first));
        clear_if_current(key, first);
        assert!(is_current(key, second), "a stale clear keeps the current version");
        clear_if_current(key, second);
        assert!(!is_current(key, second));
    }
}
