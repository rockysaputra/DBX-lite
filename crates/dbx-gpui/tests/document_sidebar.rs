//! The MongoDB sidebar loader (P5.5 Task 2) over a temp-dir `Services`; no Mongo server is reached.
//! The pure row builders are unit-tested in `src/document/sidebar.rs`.

use std::sync::{Arc, Mutex};

use dbx_app::documents::CollectionInfo;
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::document::sidebar::{mongo_collection_nodes, mongo_database_nodes};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::sidebar::cache;
use dbx_gpui::sidebar::loader::{self, Children, LoadContext};
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use serde_json::{json, Value};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    services: Services,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    Fixture { _dir: dir, services }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn config(extra: Value) -> ConnectionConfig {
    let mut base = json!({
        "id": "c1", "name": "Docs", "db_type": "mongodb", "host": "127.0.0.1", "port": 1, "username": "", "password": "",
    });
    base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(base).expect("config")
}

fn context(config: &ConnectionConfig) -> LoadContext {
    LoadContext {
        config: config.clone(),
        page_size: 500,
        show_system_schemas: false,
        search_filter: None,
        table_name_filters: Default::default(),
        simple_display: false,
    }
}

fn node(id: &str, node_type: NodeType) -> TreeNode {
    let mut node = TreeNode::new(id, id, node_type);
    node.connection_id = Some("c1".into());
    node
}

fn collection_row() -> TreeNode {
    let mut row = node("c1:app:people", NodeType::Other("mongo-collection".into()));
    row.database = Some("app".into());
    row
}

fn info(name: &str, kind: Option<&str>) -> CollectionInfo {
    CollectionInfo { name: name.into(), kind: kind.map(str::to_string), ..Default::default() }
}

/// Temporary (R10): P5.8 T2 turns the `mongo-collection` case into the groups load.
#[test]
fn non_connection_mongo_rows_load_nothing() {
    let f = fixture();
    let config = config(json!({}));
    let ctx = context(&config);
    for row in [collection_row(), node("c1:app:x", NodeType::Other("mongo-gridfs".into()))] {
        let loaded = block(loader::load_children(&f.services, &ctx, &row)).expect("load");
        assert!(matches!(loaded, Children::None), "{}", row.id);
    }
    // A `mongo-db` row without a database has nothing to list either.
    let loaded = block(loader::load_children(&f.services, &ctx, &node("c1:app", NodeType::Other("mongo-db".into()))))
        .expect("load");
    assert!(matches!(loaded, Children::None));
}

#[test]
fn mongo_rows_never_touch_the_tree_cache() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let f = fixture();
    let config = config(json!({}));
    let connection = node("c1", NodeType::Connection);
    assert!(!loader::is_sql_loadable(&config));
    let calls = AtomicUsize::new(0);
    let rows = mongo_database_nodes("c1", &config, vec!["app".into()]);
    for _ in 0..2 {
        let load = block(loader::load_through_cache(&f.services, &config, &connection, false, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(Children::Nodes(rows.clone()))
        }))
        .unwrap();
        assert!(!load.from_cache && !load.revalidate);
        assert_eq!(load.children.as_deref().map(<[TreeNode]>::len), Some(1));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2, "every load asks the backend");
    // The key a SQL connection would store under stays empty.
    let key = cache::cache_key(&connection, &config).expect("key shape");
    assert!(block(f.services.storage.load_schema_cache(&key)).unwrap().is_none());
}

#[test]
fn legacy_driver_profile_loads_the_same_way() {
    // connectionStore.mongoLegacy.spec: the profile only changes the driver, not the rows or the loader branch.
    let legacy = config(json!({ "driver_profile": "mongodb-legacy" }));
    assert_eq!(legacy.db_type.as_str(), "mongodb");
    assert!(!loader::is_sql_loadable(&legacy));
    let names = || vec!["app".to_string(), "admin".to_string(), "zeta".to_string()];
    let plain = mongo_database_nodes("c1", &config(json!({})), names());
    let rows = mongo_database_nodes("c1", &legacy, names());
    assert_eq!(rows, plain);
    // The loader reaches the backend (no server on port 1), not the "no children" path.
    let f = fixture();
    let loaded = block(loader::load_children(&f.services, &context(&legacy), &node("c1", NodeType::Connection)));
    assert!(loaded.is_err(), "a Mongo connection row asks the backend for its databases");
}

#[test]
fn non_mongo_loader_path_is_unchanged() {
    let f = fixture();
    let postgres: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "P", "db_type": "postgres", "host": "127.0.0.1", "port": 1, "username": "", "password": "",
    }))
    .expect("config");
    assert!(loader::is_sql_loadable(&postgres));
    let loaded = block(loader::load_children(&f.services, &context(&postgres), &node("c1", NodeType::Connection)));
    assert!(loaded.is_err(), "a SQL connection still queries its server");
}

#[test]
fn collection_rows_keep_the_kind_through_the_builder() {
    let rows = mongo_collection_nodes("c1", "app", vec![info("a", Some("view")), info("b", None)]);
    assert_eq!(rows[0].meta, Some(json!({ "collectionKind": "view" })));
    assert_eq!(rows[1].meta, Some(json!({ "collectionKind": "collection" })));
}
