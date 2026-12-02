//! Task 8: connections imported from Tauri load through `Services::connections()`
//! hydrated from the secret store, in sidebar-layout order. Temp dirs and a
//! `MemorySecretStore` only; never the Keychain.

use std::fs;
use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::storage::Storage;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::sidebar_connection_order;
use dbx_gpui::import::convert::{import_from_tauri, ImportOptions, ImportSources};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services;
use rusqlite::Connection;
use serde_json::json;

fn sqlite_connection(id: &str, name: &str, save_password: bool) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id,
        "name": name,
        "db_type": "sqlite",
        "host": format!("/tmp/{id}.sqlite"),
        "port": 0,
        "username": "",
        "password": "",
        "save_password": save_password,
    }))
    .unwrap()
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

#[test]
fn imported_connections_load_hydrated() {
    let root = tempfile::tempdir().unwrap();
    // A Tauri data dir: three saved connections in storage order a, b, c, a
    // password for `b`, and a sidebar layout that puts `c` in a group first,
    // then `a`; `b` is not in the layout (Vue `reconcileLayout` appends it).
    let tauri = root.path().join("tauri");
    fs::create_dir_all(&tauri).unwrap();
    let storage = block(Storage::open(&tauri.join("dbx.db"))).unwrap();
    let saved = [
        sqlite_connection("a", "Alpha", false),
        sqlite_connection("b", "Bravo", true),
        sqlite_connection("c", "Charlie", false),
    ];
    block(storage.save_connections(&saved)).unwrap();
    block(storage.save_sidebar_layout(&json!({
        "groups": [{ "id": "g1", "name": "Group", "collapsed": false }],
        "order": [
            { "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "c" }] },
            { "type": "connection", "id": "a" },
            { "type": "connection", "id": "gone" },
        ],
    })))
    .unwrap();
    drop(storage);
    let conn = Connection::open(tauri.join("dbx.db")).unwrap();
    conn.execute("INSERT OR REPLACE INTO connection_secrets VALUES ('b', 'password', 'bravo-secret')", []).unwrap();
    drop(conn);

    let store = Arc::new(Mutex::new(MemorySecretStore::default()));
    let target = AppPaths::at(root.path().join("target"));
    let sources = ImportSources {
        webkit_website_data: root.path().join("webkit/WebsiteData"),
        local_storage_override: None,
        tauri_data_dir: tauri,
    };
    import_from_tauri(&sources, &target, &ImportOptions::default(), &mut *store.lock().unwrap()).expect("import");

    let secrets: Arc<Mutex<dyn SecretStore>> = store.clone();
    let services = services::open_with_secrets(target, secrets).expect("open services");
    assert!(Arc::ptr_eq(services.secrets(), &(store.clone() as Arc<Mutex<dyn SecretStore>>)));

    let configs = block(services.connections().load_all()).expect("load connections");
    let ids: Vec<&str> = configs.iter().map(|config| config.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c"], "load_all keeps the storage order");
    let bravo = configs.iter().find(|config| config.id == "b").unwrap();
    assert_eq!(bravo.password, "bravo-secret");

    let layout = block(services.connections().load_layout()).expect("load layout");
    let all_ids: Vec<String> = configs.iter().map(|config| config.id.clone()).collect();
    assert_eq!(sidebar_connection_order(&all_ids, layout.as_ref()), ["c", "a", "b"]);
}

/// `services::open` (used by tests and fixture runs, and built here without
/// `cfg(test)`) keeps secrets in a per-call memory store: a password saved
/// through one `open` is gone in the next `open` of the same data dir, which
/// a persistent (Keychain) store would return.
#[test]
fn open_keeps_secrets_in_memory_only() {
    let root = tempfile::tempdir().unwrap();
    let paths = AppPaths::at(root.path().join("data"));
    let first = services::open(paths.clone()).expect("open services");
    let mut bravo = sqlite_connection("b", "Bravo", true);
    bravo.password = "bravo-secret".into();
    block(first.connections().save_all(&[bravo])).unwrap();
    let reloaded = block(first.connections().load_all()).unwrap();
    assert_eq!(reloaded[0].password, "bravo-secret", "the store holds it for this open");
    drop(first);

    let second = services::open(paths).expect("reopen services");
    let configs = block(second.connections().load_all()).unwrap();
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0].password, "", "a fresh open starts with an empty secret store");
    assert_eq!(second.secrets().lock().unwrap().load("connection:b:password").unwrap(), None);
}

#[test]
fn sidebar_order_mirrors_reconcile_layout() {
    let ids: Vec<String> = ["a", "b", "c", "d"].iter().map(|id| id.to_string()).collect();
    // No layout: the connection order.
    assert_eq!(sidebar_connection_order(&ids, None), ["a", "b", "c", "d"]);
    // A group missing from `groups` is dropped with its children, which are
    // then appended as ungrouped leftovers; duplicates keep the first place;
    // legacy `connectionIds` count as children; nested groups flatten depth-first.
    let layout = json!({
        "groups": [{ "id": "g1" }, { "id": "g2" }],
        "order": [
            { "type": "group", "id": "ghost", "children": [{ "type": "connection", "id": "a" }] },
            { "type": "group", "id": "g1", "children": [
                { "type": "group", "id": "g2", "connectionIds": ["d"] },
                { "type": "connection", "id": "c" },
            ] },
            { "type": "connection", "id": "c" },
            { "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "b" }] },
        ],
    });
    assert_eq!(sidebar_connection_order(&ids, Some(&layout)), ["d", "c", "a", "b"]);
}
