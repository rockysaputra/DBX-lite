//! Live Redis tests. `#[ignore]`; set `DBX_GPUI_TEST_REDIS_URL` (e.g.
//! `redis://127.0.0.1:6379`) and run with `--ignored`.

mod common;

use std::sync::Arc;

use dbx_app::redis::*;
use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;

const ID: &str = "dbx-app-test-redis";

async fn redis_state(dir: &std::path::Path) -> Arc<AppState> {
    let url = std::env::var("DBX_GPUI_TEST_REDIS_URL").expect("DBX_GPUI_TEST_REDIS_URL");
    let (state, _) = common::sqlite_state(dir).await;
    let rest = url.trim_start_matches("redis://");
    let (host, port) = rest.rsplit_once(':').unwrap_or((rest, "6379"));
    let config: ConnectionConfig = serde_json::from_value(serde_json::json!({
        "id": ID, "name": "Redis", "db_type": "redis", "host": host,
        "port": port.trim_end_matches('/').parse::<u16>().unwrap(),
        "username": "", "password": "", "save_password": false,
    }))
    .expect("redis config");
    state.configs.write().await.insert(ID.to_string(), config);
    state
}

#[tokio::test]
#[ignore]
async fn live_scan_returns_byte_exact_raw_for_non_utf8_key() {
    let dir = tempfile::tempdir().unwrap();
    let state = redis_state(dir.path()).await;
    // Raw key bytes: "dbx:\xff\xfe" as standard base64.
    let raw = "ZGJ4Ov/+";
    set_string(&state, ID, 0, raw, "v", None).await.unwrap();
    let result = scan_keys_batch(&state, ID, 0, 0, "dbx:*", 100, 50, Some(true)).await.unwrap();
    assert!(result.keys.iter().any(|k| k.key_raw == raw));
    delete_keys(&state, ID, 0, &[raw.to_string()]).await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_scan_pages_until_cursor_zero() {
    let dir = tempfile::tempdir().unwrap();
    let state = redis_state(dir.path()).await;
    let mut cursor = 0u64;
    for _ in 0..10_000 {
        let page = scan_keys(&state, ID, 0, cursor, "*", 100).await.unwrap();
        cursor = page.cursor;
        if cursor == 0 {
            return;
        }
    }
    panic!("cursor never returned to 0");
}

#[tokio::test]
#[ignore]
async fn live_delete_keys_counts() {
    let dir = tempfile::tempdir().unwrap();
    let state = redis_state(dir.path()).await;
    let keys: Vec<String> = ["a", "b"].iter().map(|k| format!("dbx-live-del-{k}")).collect();
    for k in &keys {
        // Seeded through the raw command interface; deleted by raw key below.
        execute_command(&state, ID, 0, &format!("SET {k} 1"), false).await.unwrap();
    }
    let raws: Vec<String> =
        keys.iter().map(|k| dbx_core::db::redis_driver::redis_key_bytes_to_raw(k.as_bytes())).collect();
    assert_eq!(delete_keys(&state, ID, 0, &raws).await.unwrap(), 2);
    assert_eq!(delete_keys(&state, ID, 0, &raws).await.unwrap(), 0);
}

#[tokio::test]
#[ignore]
async fn live_execute_command_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let state = redis_state(dir.path()).await;
    execute_command(&state, ID, 0, "SET dbx-live-rt hello", false).await.unwrap();
    let got = execute_command(&state, ID, 0, "GET dbx-live-rt", false).await.unwrap();
    assert!(serde_json::to_string(&got).unwrap().contains("hello"));
    execute_command(&state, ID, 0, "DEL dbx-live-rt", false).await.unwrap();
}
