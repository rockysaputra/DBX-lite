//! Process-wide services: the shared dbx-core runtime, `Storage`, `AppState`,
//! and the connection repository over the secret store.

use std::sync::{Arc, Mutex, OnceLock};

use dbx_app::events::{AppEvent, ChannelEventSink};
use dbx_core::connection::AppState;
use dbx_core::storage::Storage;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::Global;
use tokio::runtime::Runtime;

use crate::app_paths::{AppPaths, APP_VERSION};
use crate::connections::ConnectionRepository;
use crate::secrets::{MemorySecretStore, SecretStore};

/// Stack of each `dbx-core` worker thread.
///
/// Ruling (Build 2 overflow fix): unoptimized builds keep a stack slot for every temporary of a
/// poll function, so polling one dbx-core metadata call (`list_tables_core` over SQLite) takes
/// 1–1.5 MiB of stack by itself (measured), inside dbx-core where GPUI cannot box it. With the
/// GPUI layers on top that crossed tokio's 2 MiB default. The GPUI side builds its dbx-core futures
/// through [`boxed_future`]; this headroom covers dbx-core's own frames. 8 MiB is the macOS main
/// thread's stack; it is reserved address space, touched only as deep as a poll goes.
pub const RUNTIME_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

pub fn runtime() -> Result<&'static Runtime, String> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(RUNTIME_THREAD_STACK_BYTES)
        .thread_name("dbx-core")
        .enable_all()
        .build()
        .map_err(|error| format!("Failed to start dbx-core runtime: {error}"))?;
    // A concurrent first call may win the race; its runtime is used and ours dropped.
    Ok(RUNTIME.get_or_init(|| runtime))
}

/// Builds a future straight onto the heap from inside this frame.
///
/// Unoptimized builds give every temporary in an async fn's poll function its own stack slot, so
/// `f(args).await` (or `Box::pin(f(args))`) keeps a copy of `f`'s whole state machine in the
/// caller's poll frame, one per call site, for as long as the caller is polled. The dbx-core
/// futures are ~21 KB each; the sidebar loader nested several per level and overflowed 2 MiB
/// threads (Build 2). Built here, only the box pointer stays in the caller's frame:
/// `boxed_future(|| core_call(args)).await`.
#[inline(never)]
pub fn boxed_future<F: std::future::Future>(make: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    Box::pin(make())
}

#[derive(Clone)]
pub struct Services {
    pub state: Arc<AppState>,
    pub storage: Storage,
    pub paths: AppPaths,
    connections: Arc<ConnectionRepository>,
    secrets: Arc<Mutex<dyn SecretStore>>,
}

impl Global for Services {}

impl Services {
    /// A fresh event channel: pass the sink to dbx-app calls, drain the receiver.
    /// Each call creates an independent channel; keep one receiver per consumer.
    pub fn events(&self) -> (Arc<ChannelEventSink>, UnboundedReceiver<AppEvent>) {
        let (sender, receiver) = futures::channel::mpsc::unbounded();
        (Arc::new(ChannelEventSink(sender)), receiver)
    }

    /// Saved connections and the sidebar layout. Use this, never the `Storage`
    /// connection methods. Its methods are async: run them on [`runtime`].
    pub fn connections(&self) -> &Arc<ConnectionRepository> {
        &self.connections
    }

    /// The secret store behind [`Services::connections`].
    pub fn secrets(&self) -> &Arc<Mutex<dyn SecretStore>> {
        &self.secrets
    }
}

/// [`open_with_secrets`] with a fresh `MemorySecretStore`: never the Keychain.
/// Only the app's `main` opens the Keychain-backed store.
pub fn open(paths: AppPaths) -> Result<Services, String> {
    open_with_secrets(paths, Arc::new(Mutex::new(MemorySecretStore::default())))
}

/// Creates the data dir, opens storage and builds `AppState`, with `secrets`
/// behind the connection repository. Blocking; must not be called from inside
/// a tokio runtime. Every path derives from `paths` (plugins and agents
/// included), never from env vars or HOME.
pub fn open_with_secrets(paths: AppPaths, secrets: Arc<Mutex<dyn SecretStore>>) -> Result<Services, String> {
    let runtime = runtime()?;
    std::fs::create_dir_all(&paths.data_dir).map_err(|error| format!("Failed to create data dir: {error}"))?;
    runtime.block_on(async move {
        dbx_core::sql_dialect::dialect_loader::register_core_dialects();
        let storage = Storage::open(&paths.db_path).await?;
        let state = Arc::new(AppState::new_with_plugin_and_agent_dir_and_app_version(
            storage.clone(),
            paths.data_dir.join("plugins"),
            paths.data_dir.join("agents"),
            APP_VERSION,
        ));
        let connections = Arc::new(ConnectionRepository::new(state.clone(), secrets.clone()));
        Ok(Services { state, storage, paths, connections, secrets })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_delivers_to_receiver() {
        use dbx_app::events::{AppEvent, EventSink, QueryBatchProgress};

        let root = tempfile::tempdir().unwrap();
        let services = open(AppPaths::at(root.path().join("ev"))).expect("open services");
        let (sink, mut receiver) = services.events();
        let progress = QueryBatchProgress {
            execution_id: "e1".to_string(),
            statement_index: 0,
            completed: 1,
            total: 1,
            success: true,
            execution_time_ms: 1,
            affected_rows: 0,
            error: None,
        };
        sink.emit(AppEvent::QueryBatchProgress(progress.clone()));
        assert_eq!(receiver.try_recv().unwrap(), AppEvent::QueryBatchProgress(progress));
    }

    #[test]
    fn services_open_creates_db_in_fresh_dir() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::at(root.path().join("fresh"));
        let services = open(paths.clone()).expect("open services");
        assert!(paths.db_path.exists());
        let connections = runtime().unwrap().block_on(services.state.storage.load_connections()).unwrap();
        assert!(connections.is_empty());
    }
}
