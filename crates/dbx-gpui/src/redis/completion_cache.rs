//! The Redis completion caches of `connectionStore.ts`: key names per `connection:db`, command docs per
//! connection, the docs generation that keeps an invalidated request from overwriting a fresh cache, the
//! oldest-first eviction and the in-flight dedupe (`CS:3308-3342`, `:6947-6956`, `:7060-7068`,
//! `:7731-7790`). Foreground state: an `Rc<RefCell<..>>` that is never borrowed across an await.
//!
//! `Debug` carries counts only: key names are user data.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use futures::channel::oneshot;
use gpui_kit::{App, AppContext as _, AsyncApp, Global};

use super::bus::{redis_bus, RedisBusEvent};
use super::completion::CompletionIndex;
use super::console_backend::RedisConsoleBackend;
use super::docs::CommandDoc;

/// `COMPLETION_CACHE_MAX` (CS:6947).
pub const COMPLETION_CACHE_MAX: usize = 50;
/// `REDIS_COMPLETION_KEYS_MAX` (CS:7733).
pub const COMPLETION_KEYS_MAX: usize = 1000;
/// The `SCAN` rounds of a completion key load (CS:7746).
pub const COMPLETION_KEYS_SCAN_ITERATIONS: usize = 6;

/// `BINARY_REDIS_KEY_ESCAPE.test(display)` (CS:7735, `/(^|[^\\])(?:\\\\)*\\x[0-9a-f]{2}/i`): a `\xNN`
/// escape preceded by an odd run of backslashes (an even run is a literal backslash, then `x`).
pub fn is_binary_key_display(display: &str) -> bool {
    let bytes = display.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i] == b'\\' {
            i += 1;
        }
        let odd = (i - start) % 2 == 1;
        if odd
            && matches!(bytes.get(i), Some(b'x' | b'X'))
            && bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
            && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
        {
            return true;
        }
    }
    false
}

/// The keys a completion shows: no binary display, at most [`COMPLETION_KEYS_MAX`] (CS:7747-7750).
pub fn filter_completion_keys(keys: Vec<String>) -> Vec<String> {
    keys.into_iter().filter(|key| !is_binary_key_display(key)).take(COMPLETION_KEYS_MAX).collect()
}

/// One in-flight load and the callers waiting on it.
struct Flight<T> {
    waiters: RefCell<Vec<oneshot::Sender<Result<T, String>>>>,
}

impl<T> Default for Flight<T> {
    fn default() -> Self {
        Flight { waiters: RefCell::new(Vec::new()) }
    }
}

type Flights<T> = HashMap<String, Rc<Flight<T>>>;

#[derive(Default)]
pub struct CompletionCache {
    /// Insertion order, as the JS object keys: the front is evicted first.
    docs: Vec<(String, Arc<Vec<CommandDoc>>)>,
    keys: Vec<(String, Arc<Vec<String>>)>,
    /// The completion index of a connection, tied to the docs it was built from: after an invalidate and a refetch
    /// the new docs never pair with the old index.
    indexes: HashMap<String, (Arc<Vec<CommandDoc>>, Arc<CompletionIndex>)>,
    docs_generation: HashMap<String, u64>,
    docs_flights: Flights<Arc<Vec<CommandDoc>>>,
    keys_flights: Flights<Arc<Vec<String>>>,
}

impl fmt::Debug for CompletionCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompletionCache")
            .field("docs", &self.docs.len())
            .field("keys", &self.keys.len())
            .field("in_flight", &(self.docs_flights.len() + self.keys_flights.len()))
            .finish()
    }
}

/// `evictOldestCacheEntries` (CS:6949-6956).
fn evict<V>(entries: &mut Vec<(String, V)>) {
    if entries.len() > COMPLETION_CACHE_MAX {
        entries.drain(..entries.len() - COMPLETION_CACHE_MAX);
    }
}

fn put<V>(entries: &mut Vec<(String, V)>, key: &str, value: V) {
    match entries.iter_mut().find(|(name, _)| name == key) {
        Some(slot) => slot.1 = value,
        None => entries.push((key.to_string(), value)),
    }
    evict(entries);
}

impl CompletionCache {
    pub fn docs(&self, connection_id: &str) -> Option<Arc<Vec<CommandDoc>>> {
        self.docs.iter().find(|(key, _)| key == connection_id).map(|(_, docs)| docs.clone())
    }

    pub fn keys(&self, connection_id: &str, db: &str) -> Option<Arc<Vec<String>>> {
        let key = format!("{connection_id}:{db}");
        self.keys.iter().find(|(name, _)| *name == key).map(|(_, keys)| keys.clone())
    }

    /// The index built from the docs now cached for `connection_id`, if one was stored.
    pub fn index(&self, connection_id: &str) -> Option<Arc<CompletionIndex>> {
        let (docs, index) = self.indexes.get(connection_id)?;
        let current = self.docs.iter().find(|(key, _)| key == connection_id).map(|(_, docs)| docs)?;
        Arc::ptr_eq(docs, current).then(|| index.clone())
    }

    /// Stores `index` when `docs` are still the cached docs (an invalidated answer is not stored).
    pub fn put_index(&mut self, connection_id: &str, docs: &Arc<Vec<CommandDoc>>, index: Arc<CompletionIndex>) {
        let cached = self.docs.iter().any(|(key, current)| key == connection_id && Arc::ptr_eq(current, docs));
        if cached {
            self.indexes.insert(connection_id.to_string(), (docs.clone(), index));
        }
    }

    pub fn docs_generation(&self, connection_id: &str) -> u64 {
        self.docs_generation.get(connection_id).copied().unwrap_or(0)
    }

    /// Stores the docs unless `invalidate(connection_id, None)` ran after `generation_seen` was read
    /// (the request is stale: it returns its own docs but must not overwrite the fresh cache; spec
    /// `connectionStore.completion.spec.ts:88-126`). False when dropped.
    pub fn put_docs(&mut self, connection_id: &str, generation_seen: u64, docs: Vec<CommandDoc>) -> bool {
        self.put_docs_shared(connection_id, generation_seen, Arc::new(docs))
    }

    fn put_docs_shared(&mut self, connection_id: &str, generation_seen: u64, docs: Arc<Vec<CommandDoc>>) -> bool {
        if self.docs_generation(connection_id) != generation_seen {
            return false;
        }
        put(&mut self.docs, connection_id, docs);
        true
    }

    /// Stores the key names of `connection:db`: binary displays dropped, at most 1000 kept, the oldest
    /// entry beyond 50 evicted.
    pub fn put_keys(&mut self, connection_id: &str, db: &str, keys: Vec<String>) {
        put(&mut self.keys, &format!("{connection_id}:{db}"), Arc::new(filter_completion_keys(keys)));
    }

    /// `invalidateCompletionCache` (CS:3308-3342), Redis part: the keys of `connection:db` (or every
    /// `connection:` key) and the loads still in flight for them go; the docs and a generation bump only
    /// when `db` is `None`.
    pub fn invalidate(&mut self, connection_id: &str, db: Option<&str>) {
        let (exact, prefix) = match db {
            None => (None, format!("{connection_id}:")),
            Some(db) => (Some(format!("{connection_id}:{db}")), format!("{connection_id}:{db}:")),
        };
        let hit = |key: &str| exact.as_deref() == Some(key) || key.starts_with(&prefix);
        self.keys.retain(|(key, _)| !hit(key));
        self.keys_flights.retain(|key, _| !hit(key));
        self.docs_flights.retain(|key, _| !hit(key));
        if db.is_none() {
            self.docs.retain(|(key, _)| key != connection_id);
            self.indexes.remove(connection_id);
            *self.docs_generation.entry(connection_id.to_string()).or_insert(0) += 1;
        }
    }
}

struct GlobalCompletionCache(Rc<RefCell<CompletionCache>>);

impl Global for GlobalCompletionCache {}

/// The shared cache, created on first use.
pub fn completion_cache(cx: &mut App) -> Rc<RefCell<CompletionCache>> {
    if let Some(cache) = cx.try_global::<GlobalCompletionCache>() {
        return cache.0.clone();
    }
    let cache = Rc::new(RefCell::new(CompletionCache::default()));
    cx.set_global(GlobalCompletionCache(cache.clone()));
    // A flushed database has no keys left: its cached key names go (`DbFlushed`, P5.4 Task 3). Vue's flush does not
    // drop them (gap row).
    let flushed = cache.clone();
    let bus = redis_bus(cx);
    cx.subscribe(&bus, move |_, event: &RedisBusEvent, _| {
        if let RedisBusEvent::DbFlushed { connection_id, db } = event {
            flushed.borrow_mut().invalidate(connection_id, Some(&db.to_string()));
        }
    })
    .detach();
    cache
}

/// The completion index of `docs`: the cached one, else built on the background executor (the foreground only
/// applies the answer) and stored while `docs` are still the cached docs.
pub async fn index_for_docs(
    cache: &Rc<RefCell<CompletionCache>>,
    connection_id: &str,
    docs: Arc<Vec<CommandDoc>>,
    cx: &AsyncApp,
) -> Arc<CompletionIndex> {
    if let Some(index) = cache.borrow().index(connection_id) {
        let same_docs = cache.borrow().docs(connection_id).is_some_and(|cached| Arc::ptr_eq(&cached, &docs));
        if same_docs {
            return index;
        }
    }
    let source = docs.clone();
    let index = Arc::new(cx.background_spawn(async move { CompletionIndex::new(&source) }).await);
    cache.borrow_mut().put_index(connection_id, &docs, index.clone());
    index
}

/// Removes a finished (or dropped) leader's flight, unless an invalidation already replaced it.
struct LeaderGuard<T: 'static> {
    cache: Rc<RefCell<CompletionCache>>,
    flights: fn(&mut CompletionCache) -> &mut Flights<T>,
    key: String,
    flight: Rc<Flight<T>>,
}

impl<T> LeaderGuard<T> {
    fn release(&self) {
        if let Ok(mut cache) = self.cache.try_borrow_mut() {
            let flights = (self.flights)(&mut cache);
            if flights.get(&self.key).is_some_and(|current| Rc::ptr_eq(current, &self.flight)) {
                flights.remove(&self.key);
            }
        }
    }
}

impl<T> Drop for LeaderGuard<T> {
    fn drop(&mut self) {
        // A leader dropped before it finished: its waiters see the cancel and one of them leads.
        self.release();
    }
}

/// `withCompletionInFlight` (CS:7060-7068): the cached value, else one shared `load` for every caller of
/// `key`. Only the leader runs `load`; an error is handed to the waiters and not cached.
async fn single_flight<T, Fut>(
    cache: &Rc<RefCell<CompletionCache>>,
    flights: fn(&mut CompletionCache) -> &mut Flights<T>,
    cached: impl Fn(&CompletionCache) -> Option<T>,
    key: String,
    load: impl FnOnce() -> Fut,
) -> Result<T, String>
where
    T: Clone + 'static,
    Fut: Future<Output = Result<T, String>>,
{
    let mut load = Some(load);
    loop {
        let waiting = {
            let mut state = cache.borrow_mut();
            if let Some(value) = cached(&state) {
                return Ok(value);
            }
            match flights(&mut state).get(&key) {
                Some(flight) => {
                    let (tx, rx) = oneshot::channel();
                    flight.waiters.borrow_mut().push(tx);
                    Ok(rx)
                }
                None => {
                    let flight = Rc::new(Flight::default());
                    flights(&mut state).insert(key.clone(), flight.clone());
                    Err(flight)
                }
            }
        };
        match waiting {
            Ok(rx) => match rx.await {
                Ok(result) => return result,
                Err(_) => continue,
            },
            Err(flight) => {
                let guard = LeaderGuard { cache: cache.clone(), flights, key: key.clone(), flight: flight.clone() };
                let load = load.take().expect("a leader loads once");
                let result = load().await;
                guard.release();
                for waiter in flight.waiters.take() {
                    let _ = waiter.send(result.clone());
                }
                return result;
            }
        }
    }
}

/// `listRedisCompletionCommandDocs` (CS:7757-7790): the cached docs, else one shared fetch. The answer is
/// returned even when an invalidation made it stale; only the cache write is dropped.
pub async fn docs_for(
    cache: Rc<RefCell<CompletionCache>>,
    backend: &dyn RedisConsoleBackend,
    connection_id: &str,
    db: u32,
) -> Result<Arc<Vec<CommandDoc>>, String> {
    let key = format!("{connection_id}:redis-command-docs");
    single_flight(
        &cache,
        |cache| &mut cache.docs_flights,
        |cache| cache.docs(connection_id),
        key,
        || async {
            let generation = cache.borrow().docs_generation(connection_id);
            backend.ensure_connected(connection_id).await?;
            let docs = Arc::new(backend.command_docs(connection_id, db).await?);
            cache.borrow_mut().put_docs_shared(connection_id, generation, docs.clone());
            Ok(docs)
        },
    )
    .await
}

/// `listRedisCompletionKeys` (CS:7737-7755): the cached key names of the db, else one shared bounded
/// `SCAN`.
pub async fn keys_for(
    cache: Rc<RefCell<CompletionCache>>,
    backend: &dyn RedisConsoleBackend,
    connection_id: &str,
    db: u32,
) -> Result<Arc<Vec<String>>, String> {
    let db_text = db.to_string();
    let key = format!("{connection_id}:{db}:redis-keys");
    single_flight(
        &cache,
        |cache| &mut cache.keys_flights,
        |cache| cache.keys(connection_id, &db_text),
        key,
        || async {
            backend.ensure_connected(connection_id).await?;
            let keys = Arc::new(filter_completion_keys(backend.scan_completion_keys(connection_id, db).await?));
            put(&mut cache.borrow_mut().keys, &format!("{connection_id}:{db_text}"), keys.clone());
            Ok(keys)
        },
    )
    .await
}
