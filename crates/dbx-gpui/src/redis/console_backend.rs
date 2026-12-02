//! The one backend trait of the Redis console (R8): every call the console, completion and the Dashboard
//! make. Decided once; later tasks add no method. P5.2's `RedisKeyBackend` is the key browser's, so this
//! file has its own name.
//!
//! Each call runs on `services::runtime()` over `dbx_app::redis` and resolves on any executor; the GPUI
//! foreground applies the answer with `cx.spawn`. Logs and `Debug` carry connection ids and db numbers only.

use std::sync::Arc;

use dbx_app::redis::{RedisCommandResult, RedisNodeEndpoint};
use dbx_core::connection::AppState;
use dbx_core::history::HistoryEntry;
use futures::future::BoxFuture;
use serde_json::Value;

use super::completion_cache::COMPLETION_KEYS_SCAN_ITERATIONS;
use super::docs::{fetch_command_docs_on_runtime, CommandDoc, CommandExec};
use crate::connection_dialog::footer::on_runtime;
use crate::connections::connect_flow::PasswordPrompter;
use crate::query::executor::Executor;
use crate::services::Services;

/// `REDIS_SCAN_PAGE_SIZE_DEFAULT` (`redisKeyPattern.ts:37`).
const SCAN_PAGE_SIZE_DEFAULT: usize = 1000;

pub trait RedisConsoleBackend: 'static {
    fn ensure_connected(&self, connection_id: &str) -> BoxFuture<'static, Result<(), String>>;
    /// `dbx_app::redis::execute_command`.
    fn execute(
        &self,
        connection_id: &str,
        db: u32,
        command: &str,
        skip_safety_check: bool,
    ) -> BoxFuture<'static, Result<RedisCommandResult, String>>;
    /// `fetch_command_docs` over a [`CoreCommandExec`], on the runtime (R16).
    fn command_docs(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<Vec<CommandDoc>, String>>;
    /// `scan_keys_batch(0, "*", config.redis_scan_page_size or 1000, 6, false)`, as `key_display`.
    fn scan_completion_keys(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<Vec<String>, String>>;
    fn cluster_master_nodes(&self, connection_id: &str) -> BoxFuture<'static, Result<Vec<RedisNodeEndpoint>, String>>;
    /// `Executor::save_history` (scrubs secrets).
    fn save_history(&self, entry: HistoryEntry) -> BoxFuture<'static, ()>;
    fn refresh_db_key_counts(&self, connection_id: &str) -> BoxFuture<'static, Vec<(u32, u64)>>;
    /// `Executor::scrub_error`.
    fn scrub(&self, connection_id: &str, text: String) -> BoxFuture<'static, String>;
}

/// `COMMAND DOCS` and `COMMAND` through `dbx_app::redis::execute_command` (Vue passes no safety bypass).
pub struct CoreCommandExec {
    state: Arc<AppState>,
}

impl CoreCommandExec {
    pub fn new(state: Arc<AppState>) -> Self {
        CoreCommandExec { state }
    }
}

impl CommandExec for CoreCommandExec {
    fn exec(&self, connection_id: &str, db: u32, command: &str) -> BoxFuture<'static, Result<Value, String>> {
        let (state, id, command) = (self.state.clone(), connection_id.to_string(), command.to_string());
        Box::pin(async move {
            dbx_app::redis::execute_command(&state, &id, db, &command, false).await.map(|result| result.value)
        })
    }
}

/// The production backend over `dbx_app::redis` and the query [`Executor`].
#[derive(Clone)]
pub struct CoreConsoleBackend {
    executor: Executor,
    services: Services,
    state: Arc<AppState>,
}

impl CoreConsoleBackend {
    /// The prompter answers a password request raised by `ensure_connected` (the workspace's
    /// `PasswordPromptQueue`, or a no-op prompter in a window without one).
    pub fn new(services: &Services, prompter: Arc<dyn PasswordPrompter>) -> Self {
        CoreConsoleBackend {
            executor: Executor::from_services(services, prompter),
            services: services.clone(),
            state: services.state.clone(),
        }
    }

    fn run<T: Send + 'static>(
        &self,
        call: impl FnOnce(Arc<AppState>) -> BoxFuture<'static, Result<T, String>> + Send + 'static,
    ) -> BoxFuture<'static, Result<T, String>> {
        let state = self.state.clone();
        Box::pin(async move { on_runtime(async move { call(state).await }).await? })
    }
}

impl RedisConsoleBackend for CoreConsoleBackend {
    fn ensure_connected(&self, connection_id: &str) -> BoxFuture<'static, Result<(), String>> {
        let (executor, id) = (self.executor.clone(), connection_id.to_string());
        Box::pin(async move { executor.ensure_connected(&id).await })
    }

    fn execute(
        &self,
        connection_id: &str,
        db: u32,
        command: &str,
        skip_safety_check: bool,
    ) -> BoxFuture<'static, Result<RedisCommandResult, String>> {
        let (id, command) = (connection_id.to_string(), command.to_string());
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::execute_command(&state, &id, db, &command, skip_safety_check).await })
        })
    }

    fn command_docs(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<Vec<CommandDoc>, String>> {
        let exec: Arc<dyn CommandExec> = Arc::new(CoreCommandExec::new(self.state.clone()));
        Box::pin(fetch_command_docs_on_runtime(exec, connection_id.to_string(), db))
    }

    fn scan_completion_keys(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<Vec<String>, String>> {
        let (executor, state, id) = (self.executor.clone(), self.state.clone(), connection_id.to_string());
        Box::pin(async move {
            let page_size = executor
                .connection_config(&id)
                .await
                .and_then(|config| config.redis_scan_page_size)
                .map_or(SCAN_PAGE_SIZE_DEFAULT, |size| size as usize);
            // A bounded multi-round SCAN trades coverage for latency and memory safety.
            let result = on_runtime(async move {
                dbx_app::redis::scan_keys_batch(
                    &state,
                    &id,
                    db,
                    0,
                    "*",
                    page_size,
                    COMPLETION_KEYS_SCAN_ITERATIONS,
                    Some(false),
                )
                .await
            })
            .await??;
            Ok(result.keys.into_iter().map(|key| key.key_display).collect())
        })
    }

    fn cluster_master_nodes(&self, connection_id: &str) -> BoxFuture<'static, Result<Vec<RedisNodeEndpoint>, String>> {
        let id = connection_id.to_string();
        self.run(move |state| Box::pin(async move { dbx_app::redis::cluster_master_nodes(&state, &id).await }))
    }

    /// A row with an empty `connection_name` (the console's) gets the saved connection's name first
    /// (`connectionStore.getConfig(id)?.name`, `RKB:1977`).
    fn save_history(&self, mut entry: HistoryEntry) -> BoxFuture<'static, ()> {
        let executor = self.executor.clone();
        Box::pin(async move {
            if entry.connection_name.is_empty() {
                if let Some(config) = executor.connection_config(&entry.connection_id).await {
                    entry.connection_name = config.name;
                }
            }
            executor.save_history(entry).await
        })
    }

    fn refresh_db_key_counts(&self, connection_id: &str) -> BoxFuture<'static, Vec<(u32, u64)>> {
        let (services, id) = (self.services.clone(), connection_id.to_string());
        Box::pin(async move { super::sidebar::refresh_db_key_counts(&services, &id).await })
    }

    fn scrub(&self, connection_id: &str, text: String) -> BoxFuture<'static, String> {
        let (executor, id) = (self.executor.clone(), connection_id.to_string());
        Box::pin(async move { executor.scrub_error(&id, text).await })
    }
}
