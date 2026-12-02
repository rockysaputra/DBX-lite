//! `CoreValueBackend` against a real Redis (P5.3 Task 1). All `#[ignore]`: they read `DBX_GPUI_TEST_REDIS_URL`
//! (`redis://127.0.0.1:6379`, a throwaway container; pattern of `tests/redis_servers.rs`) and skip when it is
//! unset. Each test seeds its own `dbx-p53-*` keys and deletes them again.

use std::sync::{Arc, Mutex};

use dbx_app::redis::RedisValueData;
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::redis::keylist::{key_text_to_raw, RawKey};
use dbx_gpui::redis::value::backend::{CoreValueBackend, KeyRef, RedisValueBackend};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use serde_json::json;
use tempfile::TempDir;

const ID: &str = "p53-redis";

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
    services: Services,
    backend: CoreValueBackend,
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
        "username": "", "password": "", "save_password": false,
    }))
    .expect("redis config");
    block(services.connections().upsert(config.clone())).expect("save connection");
    block(async { services.state.configs.write().await.insert(ID.to_string(), config) });
    let backend = CoreValueBackend::new(&services);
    Fixture { _dir: dir, services, backend }
}

fn key(name: &str) -> (KeyRef, RawKey) {
    let raw = key_text_to_raw(name);
    (KeyRef { connection_id: ID.into(), db: 0, key_raw: raw.clone() }, raw)
}

fn cleanup(fx: &Fixture, names: &[&str]) {
    let raws: Vec<String> = names.iter().map(|name| key_text_to_raw(name).to_string()).collect();
    let _ = block(dbx_app::redis::delete_keys(&fx.services.state, ID, 0, &raws));
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_REDIS_URL"]
fn live_get_value_roundtrip_all_types() {
    let Some(url) = server_url() else { return };
    let fx = fixture(&url);
    let names = ["dbx-p53-s", "dbx-p53-l", "dbx-p53-set", "dbx-p53-h", "dbx-p53-z", "dbx-p53-x"];
    cleanup(&fx, &names);
    let b = &fx.backend;
    let (s, l, set, h, z, x) =
        (key(names[0]).0, key(names[1]).0, key(names[2]).0, key(names[3]).0, key(names[4]).0, key(names[5]).0);
    block(b.set_string(s.clone(), "hello".into())).expect("set_string");
    block(b.list_push(l.clone(), "a".into())).expect("list_push");
    block(b.set_add(set.clone(), "m".into())).expect("set_add");
    block(b.hash_set(h.clone(), "f".into(), "v".into())).expect("hash_set");
    block(b.zadd(z.clone(), "m".into(), 1.5)).expect("zadd");
    block(dbx_app::redis::stream_add(&fx.services.state, ID, 0, &x.key_raw, "*", vec![("a".into(), "b".into())], None))
        .expect("stream_add");
    let kinds: Vec<&str> = [&s, &l, &set, &h, &z, &x]
        .into_iter()
        .map(|k| match block(b.get_value(k.clone())).expect("get_value").data {
            RedisValueData::String { .. } => "string",
            RedisValueData::List { .. } => "list",
            RedisValueData::Set { .. } => "set",
            RedisValueData::Hash { .. } => "hash",
            RedisValueData::Zset { .. } => "zset",
            RedisValueData::Stream { .. } => "stream",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["string", "list", "set", "hash", "zset", "stream"]);
    let page = block(b.stream_entries(x.clone(), None)).expect("stream_entries");
    assert_eq!(page.entries.len(), 1);
    cleanup(&fx, &names);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_REDIS_URL"]
fn live_rename_existing_target_errors() {
    let Some(url) = server_url() else { return };
    let fx = fixture(&url);
    let names = ["dbx-p53-from", "dbx-p53-to"];
    cleanup(&fx, &names);
    let b = &fx.backend;
    let (from, _) = key(names[0]);
    let (to, to_raw) = key(names[1]);
    block(b.set_string(from.clone(), "1".into())).expect("seed from");
    block(b.set_string(to, "2".into())).expect("seed to");
    let error = block(b.rename_key(from, to_raw)).expect_err("RENAMENX refuses an existing target");
    assert!(!error.is_empty());
    cleanup(&fx, &names);
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_REDIS_URL"]
fn live_set_string_keeps_ttl() {
    let Some(url) = server_url() else { return };
    let fx = fixture(&url);
    let names = ["dbx-p53-ttl"];
    cleanup(&fx, &names);
    let b = &fx.backend;
    let (k, _) = key(names[0]);
    block(b.set_string(k.clone(), "1".into())).expect("seed");
    block(b.set_ttl(k.clone(), 300)).expect("set_ttl");
    block(b.set_string(k.clone(), "2".into())).expect("rewrite without a TTL argument");
    let value = block(b.get_value(k)).expect("get_value");
    assert!(value.ttl > 0 && value.ttl <= 300, "the TTL survives a rewrite: {}", value.ttl);
    cleanup(&fx, &names);
}
