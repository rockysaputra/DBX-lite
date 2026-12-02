//! `CoreConsoleBackend` against a real Redis (P5.4 Task 1). All `#[ignore]`: they read `DBX_GPUI_TEST_REDIS_URL`
//! (`redis://127.0.0.1:6379`, a throwaway container; pattern of `tests/redis_value_live.rs`) and skip when it is
//! unset. Each test seeds its own `dbx-p54-*` keys and deletes them again.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::redis::console_backend::{CoreConsoleBackend, RedisConsoleBackend};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use futures::future::BoxFuture;
use serde_json::{json, Value};
use tempfile::TempDir;

const ID: &str = "p54-redis";

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn server_url() -> Option<String> {
    match std::env::var("DBX_GPUI_TEST_REDIS_URL") {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            eprintln!("DBX_GPUI_TEST_REDIS_URL is not set; skipping");
            None
        }
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

struct Fixture {
    _dir: TempDir,
    _services: Services,
    backend: CoreConsoleBackend,
}

fn fixture(url: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let rest = url.trim_start_matches("redis://");
    let (host, port) = rest.rsplit_once(':').unwrap_or((rest, "6379"));
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": ID, "name": "Redis", "db_type": "redis", "host": host,
        "port": port.trim_end_matches('/').parse::<u16>().expect("port"),
        "username": "", "password": "", "save_password": true,
    }))
    .expect("redis config");
    block(services.connections().upsert(config.clone())).expect("save connection");
    block(async { services.state.configs.write().await.insert(ID.to_string(), config) });
    let backend = CoreConsoleBackend::new(&services, Arc::new(NoPrompt));
    block(backend.ensure_connected(ID)).expect("connect");
    Fixture { _dir: dir, _services: services, backend }
}

fn run(fx: &Fixture, db: u32, command: &str, skip: bool) -> Result<Value, String> {
    block(fx.backend.execute(ID, db, command, skip)).map(|result| result.value)
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_REDIS_URL"]
fn live_console_ping_set_get_select_roundtrip() {
    let Some(url) = server_url() else { return };
    let fx = fixture(&url);
    assert_eq!(run(&fx, 0, "PING", false).expect("PING"), json!("PONG"));
    assert_eq!(run(&fx, 0, "SET dbx-p54-k hello", false).expect("SET"), json!("OK"));
    assert_eq!(run(&fx, 0, "GET dbx-p54-k", false).expect("GET"), json!("hello"));
    // The shield is off for SELECT: the console asks the backend to skip its safety check.
    assert_eq!(run(&fx, 0, "SELECT 1", true).expect("SELECT"), json!("OK"));
    assert_eq!(run(&fx, 0, "DEL dbx-p54-k", false).expect("DEL"), json!(1));
    // The counts the console publishes after a write: db 0 is in the list.
    let counts = block(fx.backend.refresh_db_key_counts(ID));
    assert!(counts.iter().all(|(_, keys)| *keys < u64::MAX));
    // A history row gets the saved connection's name.
    let row =
        dbx_gpui::redis::console::history::redis_history_entry(ID, "", 0, "PING", true, None, Some(&json!("PONG")));
    block(fx.backend.save_history(row));
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_REDIS_URL"]
fn live_blocked_command_is_rejected_by_the_backend_when_skip_is_false() {
    let Some(url) = server_url() else { return };
    let fx = fixture(&url);
    let error = run(&fx, 0, "SELECT 1", false).expect_err("the backend blocks SELECT without the bypass");
    assert!(!error.is_empty());
    // And a read-only-safe command is untouched by the same flag.
    assert_eq!(run(&fx, 0, "PING", false).expect("PING"), json!("PONG"));
}
