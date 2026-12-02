//! MONITOR against a real Redis. `#[ignore]`; set `DBX_GPUI_TEST_REDIS_URL` (e.g. `redis://127.0.0.1:6379`) and run
//! with `--ignored`. Each test skips when the variable is unset.

mod common;

use std::sync::Arc;
use std::time::Duration;

use dbx_app::redis::execute_command;
use dbx_app::redis_monitor::{start_monitor, MonitorConfig, MonitorHandle, MonitorUpdate};
use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;

const ID: &str = "dbx-app-test-monitor";

/// The tests count `cmd=monitor` clients server-wide, so they must not overlap each other.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn state_for(dir: &std::path::Path, extra: serde_json::Value) -> Option<Arc<AppState>> {
    let url = std::env::var("DBX_GPUI_TEST_REDIS_URL").ok()?;
    let (state, _) = common::sqlite_state(dir).await;
    let rest = url.trim_start_matches("redis://");
    let (host, port) = rest.rsplit_once(':').unwrap_or((rest, "6379"));
    let mut value = serde_json::json!({
        "id": ID, "name": "Redis", "db_type": "redis", "host": host,
        "port": port.trim_end_matches('/').parse::<u16>().unwrap(),
        "username": "", "password": "", "save_password": false,
    });
    if let (Some(base), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        base.extend(extra.clone());
    }
    let config: ConnectionConfig = serde_json::from_value(value).expect("redis config");
    state.configs.write().await.insert(ID.to_string(), config);
    Some(state)
}

async fn monitor_clients(state: &AppState) -> usize {
    let list = execute_command(state, ID, 0, "CLIENT LIST", true).await.expect("client list").value.to_string();
    list.matches("cmd=monitor").count()
}

async fn until(handle: &mut MonitorHandle, pred: impl Fn(&MonitorUpdate) -> bool) {
    for _ in 0..100 {
        match tokio::time::timeout(Duration::from_secs(5), handle.next()).await {
            Ok(Some(update)) if pred(&update) => return,
            Ok(Some(_)) => {}
            other => panic!("the stream ended early: {other:?}"),
        }
    }
    panic!("the update never came");
}

async fn wait_for_monitor_clients(state: &AppState, expected: usize) -> bool {
    for _ in 0..50 {
        if monitor_clients(state).await == expected {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_monitor_sees_a_set_and_stop_ends_the_server_side_client() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let Some(state) = state_for(dir.path(), serde_json::json!({})).await else { return };
    let before = monitor_clients(&state).await;
    let mut handle =
        start_monitor(state.clone(), ID.into(), MonitorConfig::default(), &tokio::runtime::Handle::current());
    until(&mut handle, |update| matches!(update, MonitorUpdate::Ready)).await;
    assert_eq!(monitor_clients(&state).await, before + 1, "CLIENT LIST shows the monitor client");
    execute_command(&state, ID, 0, "SET dbx-monitor-live 1", true).await.unwrap();
    until(&mut handle, |update| {
        matches!(update, MonitorUpdate::Rows(rows) if rows.rows.iter().any(|row| row.contains("dbx-monitor-live")))
    })
    .await;
    handle.stop();
    until(&mut handle, |update| matches!(update, MonitorUpdate::Ended(Ok(())))).await;
    assert!(wait_for_monitor_clients(&state, before).await, "the server-side client is gone after stop");
    execute_command(&state, ID, 0, "DEL dbx-monitor-live", true).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_drop_handle_closes_the_server_side_client() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let Some(state) = state_for(dir.path(), serde_json::json!({})).await else { return };
    let before = monitor_clients(&state).await;
    let mut handle =
        start_monitor(state.clone(), ID.into(), MonitorConfig::default(), &tokio::runtime::Handle::current());
    until(&mut handle, |update| matches!(update, MonitorUpdate::Ready)).await;
    assert_eq!(monitor_clients(&state).await, before + 1);
    drop(handle);
    assert!(wait_for_monitor_clients(&state, before).await, "dropping the handle closes the connection");
}

/// Needs a Sentinel or cluster server: set `DBX_GPUI_TEST_REDIS_MODE=cluster` (or `sentinel`) to run it.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_sentinel_or_cluster_text_is_the_core_message() {
    let Ok(mode) = std::env::var("DBX_GPUI_TEST_REDIS_MODE") else {
        eprintln!("DBX_GPUI_TEST_REDIS_MODE is not set; skipping");
        return;
    };
    let extra = match mode.as_str() {
        "cluster" => serde_json::json!({ "redis_connection_mode": "cluster" }),
        _ => serde_json::json!({ "redis_connection_mode": "sentinel" }),
    };
    let dir = tempfile::tempdir().unwrap();
    let Some(state) = state_for(dir.path(), extra).await else { return };
    let mut handle = start_monitor(state, ID.into(), MonitorConfig::default(), &tokio::runtime::Handle::current());
    match handle.next().await {
        Some(MonitorUpdate::Ended(Err(text))) => {
            assert!(text.starts_with("MONITOR requires a direct Redis node"), "{text}")
        }
        other => panic!("expected the core message, got {other:?}"),
    }
}
