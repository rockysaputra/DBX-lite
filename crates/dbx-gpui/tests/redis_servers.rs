//! The key list against a real Redis (P5.2 Task 4). All `#[ignore]`: they read `DBX_GPUI_TEST_REDIS_URL`
//! (`redis://127.0.0.1:6379`, a throwaway container; pattern of `tests/sidebar_servers.rs`) and skip when
//! it is unset. Each test seeds its own `dbx-p52-*` keys and deletes them again.

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::query::executor::Executor;
use dbx_gpui::redis::backend::{CoreKeyBackend, RedisKeyBackend};
use dbx_gpui::redis::keylist::{KeyList, KeyListEvent, KeyListSettings, SearchMode, SearchSpec};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use serde_json::json;
use tempfile::TempDir;

const ID: &str = "p52-redis";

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
    backend: Rc<CoreKeyBackend>,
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
    let executor = Executor::new(services.state.clone(), services.storage.clone());
    let backend = Rc::new(CoreKeyBackend::new(executor, &services));
    Fixture { _dir: dir, services, backend }
}

fn wait_until(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    for _ in 0..1500 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for the key list");
}

fn list(cx: &mut TestAppContext, fx: &Fixture, page_size: usize) -> Entity<KeyList> {
    cx.executor().allow_parking();
    let backend: Rc<dyn RedisKeyBackend> = fx.backend.clone();
    let settings = KeyListSettings { page_size, separator: ":".into(), infinite_scroll: false, max_keys: 100_000 };
    cx.new(|cx| KeyList::new(ID.to_string(), 0, backend, settings, cx))
}

fn seed(fx: &Fixture, prefix: &str, count: usize) -> Vec<String> {
    let raws: Vec<String> =
        (0..count).map(|i| dbx_gpui::redis::keylist::key_text_to_raw(&format!("{prefix}:{i}")).to_string()).collect();
    for raw in &raws {
        block(dbx_app::redis::set_string(&fx.services.state, ID, 0, raw, "v", None)).expect("seed key");
    }
    raws
}

fn cleanup(fx: &Fixture, raws: &[String]) {
    let _ = block(dbx_app::redis::delete_keys(&fx.services.state, ID, 0, raws));
}

fn search(cx: &mut TestAppContext, list: &Entity<KeyList>, text: &str) {
    let spec = SearchSpec { mode: SearchMode::Key, text: text.into(), fuzzy: false };
    list.update(cx, |l, cx| l.set_search(spec, cx));
}

#[gpui_kit::test]
#[ignore]
fn live_first_page_and_load_more(cx: &mut TestAppContext) {
    let Some(url) = server_url() else { return };
    let fx = fixture(&url);
    let raws = seed(&fx, "dbx-p52-page", 12);
    let list = list(cx, &fx, 200);
    search(cx, &list, "dbx-p52-page:*");
    list.update(cx, |l, cx| l.load_keys(cx));
    wait_until(cx, |cx| !list.read_with(cx, |l, _| l.status().loading));
    // COUNT is a hint: a page may return all twelve keys or fewer with a cursor; Load more drains the rest.
    for _ in 0..50 {
        if !list.read_with(cx, |l, _| l.status().has_more) {
            break;
        }
        list.update(cx, |l, cx| l.load_more(cx));
        wait_until(cx, |cx| !list.read_with(cx, |l, _| l.status().loading_more));
    }
    let loaded = list.read_with(cx, |l, _| l.store().len());
    cleanup(&fx, &raws);
    assert_eq!(loaded, 12);
}

#[gpui_kit::test]
#[ignore]
fn live_fetch_all_then_stop(cx: &mut TestAppContext) {
    let Some(url) = server_url() else { return };
    let fx = fixture(&url);
    let raws = seed(&fx, "dbx-p52-all", 30);
    let list = list(cx, &fx, 200);
    search(cx, &list, "dbx-p52-all:*");
    list.update(cx, |l, cx| l.load_keys(cx));
    wait_until(cx, |cx| !list.read_with(cx, |l, _| l.status().loading));
    let before = list.read_with(cx, |l, _| (l.store().len(), l.status().has_more));

    let events = Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|cx| {
        cx.subscribe(&list, move |_, event: &KeyListEvent, _| sink.borrow_mut().push(event.clone())).detach();
    });
    if before.1 {
        list.update(cx, |l, cx| l.fetch_all(cx));
        wait_until(cx, |_| events.borrow().iter().any(|e| matches!(e, KeyListEvent::PublicationReady { .. })));
        // Stop before the pane finishes the publication: everything it fetched goes again.
        list.update(cx, |l, cx| l.stop_fetch_all(cx));
        cx.run_until_parked();
        let after = list.read_with(cx, |l, _| (l.store().len(), l.status().has_more));
        assert_eq!(after, before);
    }
    cleanup(&fx, &raws);
}

#[gpui_kit::test]
#[ignore]
fn live_binary_key_roundtrip(cx: &mut TestAppContext) {
    let Some(url) = server_url() else { return };
    let fx = fixture(&url);
    // `dbx-p52-bin:\xff\xfe` is not UTF-8: its identity is the base64 raw, never the display text.
    let raw = "ZGJ4LXA1Mi1iaW46//4=".to_string();
    block(dbx_app::redis::set_string(&fx.services.state, ID, 0, &raw, "v", None)).expect("seed binary key");
    let list = list(cx, &fx, 200);
    search(cx, &list, "dbx-p52-bin:*");
    list.update(cx, |l, cx| l.load_keys(cx));
    wait_until(cx, |cx| !list.read_with(cx, |l, _| l.status().loading));
    let found = list.read_with(cx, |l, _| {
        l.store().get(&raw).map(|r| (r.key_raw.to_string(), dbx_gpui::redis::keylist::key_raw_to_text(&r.key_raw)))
    });
    let deleted = block(dbx_app::redis::delete_keys(&fx.services.state, ID, 0, std::slice::from_ref(&raw)));
    assert_eq!(found, Some((raw, None)));
    assert_eq!(deleted, Ok(1));
}
