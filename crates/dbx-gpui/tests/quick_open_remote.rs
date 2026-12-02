//! Quick Open's remote table search on a saved connection that was never opened: the search
//! connects it on demand (`listCompletionTables`, `useQuickOpen.ts:636-637`), where it used to skip
//! it. A SQLite file stands in for a database; no password is involved. Temp services only.

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::quick_open::backend::{CoreQuickOpenBackend, QuickOpenBackend};
use dbx_gpui::services;
use rusqlite::Connection;
use serde_json::json;

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

#[test]
fn a_saved_connection_that_is_not_open_is_searched() {
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let file = dir.path().join("cold.db");
    Connection::open(&file)
        .unwrap()
        .execute_batch(
            "CREATE TABLE orders(id integer); CREATE TABLE order_items(id integer); CREATE TABLE users(id integer);",
        )
        .unwrap();
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "cold", "name": "Cold", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("config");
    block(services.connections().save_all(&[config])).expect("saved");

    // Nothing opened this connection: the pool does not exist yet.
    let backend = CoreQuickOpenBackend::new(&services);
    let found = block(backend.search_tables("cold".into(), "main".into(), "ord".into(), 25)).expect("search connects");
    let mut names: Vec<_> = found.iter().map(|table| table.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["order_items", "orders"]);

    // A connection that does not exist still fails, without a prompt.
    assert!(block(backend.search_tables("missing".into(), "main".into(), "ord".into(), 25)).is_err());
}
