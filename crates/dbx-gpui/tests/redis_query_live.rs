//! `Executor::execute_redis` against a real Redis (P5.4 Task 4). `#[ignore]`: it reads `DBX_GPUI_TEST_REDIS_URL`
//! (`redis://127.0.0.1:6379`, a throwaway container) and skips when unset. It seeds `dbx-p54-q-*` keys and removes them.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::query::executor::{ExecuteRequest, Executor, QueryTarget, TxnMode};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services;
use futures::future::BoxFuture;
use serde_json::json;

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_REDIS_URL"]
fn live_query_tab_batch_roundtrip() {
    let Ok(url) = std::env::var("DBX_GPUI_TEST_REDIS_URL") else {
        eprintln!("DBX_GPUI_TEST_REDIS_URL is not set; skipping");
        return;
    };
    let dir = tempfile::tempdir().expect("temp dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let rest = url.trim_start_matches("redis://");
    let (host, port) = rest.rsplit_once(':').unwrap_or((rest, "6379"));
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "p54-q", "name": "Redis", "db_type": "redis", "host": host,
        "port": port.trim_end_matches('/').parse::<u16>().expect("port"), "username": "", "password": "", "save_password": true,
    }))
    .expect("config");
    let rt = services::runtime().expect("runtime");
    rt.block_on(services.connections().upsert(config.clone())).expect("save");
    rt.block_on(async { services.state.configs.write().await.insert("p54-q".into(), config) });
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    let sql = "SET dbx-p54-q-h x\nHSET dbx-p54-q-hash f v\nGET dbx-p54-q-h\nHGETALL dbx-p54-q-hash\nNOSUCHCOMMAND\nZADD dbx-p54-q-z 1 a 2 b\nZRANGE dbx-p54-q-z 0 -1 WITHSCORES\nDEL dbx-p54-q-h dbx-p54-q-hash dbx-p54-q-z";
    let request = ExecuteRequest {
        tab_id: "t".into(),
        target: QueryTarget { connection_id: "p54-q".into(), database: "0".into(), schema: None, catalog: None },
        sql: sql.into(),
        source_offset: None,
        page_limit: 100,
        page_offset: 0,
        max_rows: None,
        global_timeout_secs: 0,
        timeout_inherit: true,
        continue_on_error: false,
        txn: TxnMode::Auto,
    };
    let resp = rt.block_on(executor.execute_redis("e", &request, true, &[]));
    assert!(resp.dispatched);
    let results = resp.outcome.expect("results");
    assert_eq!(results.len(), 8);
    let columns: Vec<Vec<String>> = results.iter().map(|result| result.result.columns.to_vec()).collect();
    assert_eq!(columns[3], ["field", "value"], "HGETALL pairs");
    assert!(results[4].execution_error, "the failing command in the middle is an error result");
    assert_eq!(columns[6], ["member", "score"], "ZRANGE WITHSCORES pairs");
    assert!(!results[7].execution_error, "the batch continued after the error");
    assert_eq!(resp.final_database.as_deref(), Some("0"));
}
