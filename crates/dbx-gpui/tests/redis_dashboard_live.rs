//! The Dashboard's INFO round trip against a real Redis (P5.4 Task 6). `#[ignore]`: it reads
//! `DBX_GPUI_TEST_REDIS_URL` (`redis://127.0.0.1:6379`, a throwaway container) and skips when it is unset.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::redis::console_backend::{CoreConsoleBackend, RedisConsoleBackend};
use dbx_gpui::redis::dashboard::info::{find_value, parse_info_text, select_info_text, stat_cards};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services;
use serde_json::json;

const ID: &str = "p54-dashboard";

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> futures::future::BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_REDIS_URL"]
fn live_info_all_roundtrip_parses_server_and_keyspace_sections() {
    let url = match std::env::var("DBX_GPUI_TEST_REDIS_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => {
            eprintln!("DBX_GPUI_TEST_REDIS_URL is not set; skipping");
            return;
        }
    };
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
    let result = block(backend.execute(ID, 0, "INFO ALL", false)).expect("INFO ALL");
    let (text, nodes) = select_info_text(&result.value, false, false, None);
    assert!(nodes.is_none());
    let sections = parse_info_text(&text);
    let names: Vec<&str> = sections.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"Server") && names.contains(&"Clients") && names.contains(&"Stats"), "{names:?}");
    assert!(find_value(&sections, "Server", "redis_version").is_some_and(|version| !version.is_empty()));
    let cards = stat_cards(&sections);
    assert_ne!(cards.clients, "N/A");
    assert_ne!(cards.used_memory, "N/A");
}
