//! The Redis sidebar rows, labels and key stats (P5.2 Task 2). The alias helpers replay
//! `fixtures/redis-parity.json` (scripts/gpui/redis-parity.mjs); the loader runs over a temp-dir
//! `Services` and never reaches a Redis server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dbx_app::redis::RedisDatabaseInfo;
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::redis::alias::{alias_of, database_label, normalize_aliases, with_alias, Aliases};
use dbx_gpui::redis::bus::{apply_alias, apply_key_stats, KeyStats};
use dbx_gpui::redis::sidebar::{redis_database_nodes, refresh_db_key_counts};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::sidebar::cache;
use dbx_gpui::sidebar::loader::{self, Children, LoadContext};
use dbx_gpui::sidebar::model::TreeModel;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use serde_json::{json, Value};
use tempfile::TempDir;

const FIXTURE: &str = include_str!("fixtures/redis-parity.json");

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

fn redis_config() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Cache", "db_type": "redis", "host": "127.0.0.1", "port": 1, "username": "", "password": "",
    }))
    .expect("config")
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

fn dbs(list: &[(u32, u64)]) -> Vec<RedisDatabaseInfo> {
    list.iter().map(|(db, keys)| RedisDatabaseInfo { db: *db, keys: *keys }).collect()
}

fn aliases(pairs: &[(&str, &str)]) -> Aliases {
    pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

// ------------------------------------------------------------------------ fixture replay

/// A JS object argument as `Aliases`; a non-string value is not an alias (`typeof alias === "string"`).
fn aliases_arg(value: &Value) -> Aliases {
    value
        .as_object()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
        .unwrap_or_default()
}

/// `String(database)` for a string or number argument.
fn db_arg(value: &Value) -> String {
    value.as_str().map(str::to_string).unwrap_or_else(|| value.to_string())
}

fn replay(case: &Value) {
    let args = case["args"].as_array().expect("args");
    let name = case["test"].as_str().unwrap_or("hand case");
    let expected = &case["result"];
    match case["fn"].as_str().expect("fn") {
        "normalizeRedisDatabaseAliases" => {
            // An empty map is Vue's `undefined`; a non-object input (null, array, text, number) normalizes to it.
            let got = normalize_aliases(&aliases_arg(&args[0]));
            let want = if expected.is_null() { Aliases::new() } else { aliases_arg(expected) };
            assert_eq!(got, want, "{name}: {:?}", args[0]);
        }
        "redisDatabaseAlias" => {
            let got = alias_of(&aliases_arg(&args[0]), &db_arg(&args[1]));
            assert_eq!(got.as_deref(), expected.as_str(), "{name}: {:?}", args);
        }
        "redisDatabaseLabel" => {
            let total = args.get(2).and_then(Value::as_u64);
            let got = database_label(&db_arg(&args[0]), &aliases_arg(&args[1]), total);
            assert_eq!(Some(got.as_str()), expected.as_str(), "{name}: {:?}", args);
        }
        other => panic!("unknown fn {other}"),
    }
}

#[test]
fn alias_cases_replay_fixture() {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture");
    let alias = &fixture["alias"];
    let mut replayed = 0;
    for section in ["harvest", "normalize", "alias", "label"] {
        for case in alias[section].as_array().expect(section) {
            replay(case);
            replayed += 1;
        }
    }
    assert!(replayed >= 38, "replayed {replayed}");
}

#[test]
fn labels_match_vue() {
    assert_eq!(database_label("3", &aliases(&[("3", "prod")]), Some(12)), "db3 · prod (12)");
    assert_eq!(database_label("0", &Aliases::new(), None), "db0");
    assert_eq!(database_label("0", &Aliases::new(), Some(0)), "db0 (0)");
    assert_eq!(database_label("03", &aliases(&[("3", " prod ")]), Some(1)), "db3 · prod (1)");
}

#[test]
fn with_alias_edits_then_normalizes() {
    let base = aliases(&[("3", "orders")]);
    assert_eq!(with_alias(&base, 1, Some(" cache ")), aliases(&[("1", "cache"), ("3", "orders")]));
    assert_eq!(with_alias(&base, 3, Some("   ")), Aliases::new());
}

// ------------------------------------------------------------------------ the rows

fn db_nodes(config: &ConnectionConfig, list: &[(u32, u64)]) -> Vec<TreeNode> {
    redis_database_nodes("c1", config, &dbs(list))
}

#[test]
fn nodes_from_list() {
    let mut config = redis_config();
    config.redis_database_aliases = aliases(&[("1", "sessions")]);
    let nodes = db_nodes(&config, &[(0, 12), (1, 0)]);
    assert_eq!(nodes.len(), 2);
    let first = &nodes[0];
    assert_eq!(first.id, "c1:db0");
    assert_eq!(first.label, "db0 (12)");
    assert_eq!(first.node_type.as_str(), "redis-db");
    assert_eq!(first.connection_id.as_deref(), Some("c1"));
    assert_eq!(first.database.as_deref(), Some("0"));
    assert_eq!(first.is_expanded, Some(false));
    assert_eq!(first.extra["loadedKeyCount"], json!(0));
    assert_eq!(first.extra["totalKeyCount"], json!(12));
    assert!(!first.extra.contains_key("redisAlias"));
    assert_eq!(nodes[1].label, "db1 · sessions (0)");
    assert_eq!(nodes[1].extra["redisAlias"], json!("sessions"));
}

#[test]
fn visible_databases_filter_hides_unlisted() {
    let mut config = redis_config();
    config.visible_databases = Some(vec!["0".into(), "2".into()]);
    let nodes = db_nodes(&config, &[(0, 1), (1, 1), (2, 1), (3, 1)]);
    let ids: Vec<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
    assert_eq!(ids, ["c1:db0", "c1:db2"]);
    // `visible_databases: None` is no filter; an explicit empty list hides every database (Vue: `visible != null`).
    config.visible_databases = None;
    assert_eq!(db_nodes(&config, &[(0, 1), (1, 1)]).len(), 2);
    config.visible_databases = Some(Vec::new());
    assert!(db_nodes(&config, &[(0, 1), (1, 1)]).is_empty());
}

#[test]
fn cluster_lists_only_db0() {
    // A cluster answers one database (`list_cluster_databases`).
    let nodes = db_nodes(&redis_config(), &[(0, 42)]);
    assert_eq!(nodes.iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), ["c1:db0"]);
    assert_eq!(nodes[0].label, "db0 (42)");
}

#[test]
fn connection_children_drop_saved_sql_root_and_add_no_user_admin() {
    let nodes = db_nodes(&redis_config(), &[(0, 1), (5, 2)]);
    assert!(nodes.iter().all(|node| node.node_type.as_str() == "redis-db"));
    assert!(nodes.iter().all(|node| !matches!(node.node_type, NodeType::UserAdmin)));
}

// ------------------------------------------------------------------------ the loader

fn connection_node() -> TreeNode {
    let mut node = TreeNode::new("c1", "Cache", NodeType::Connection);
    node.connection_id = Some("c1".into());
    node
}

#[test]
fn redis_children_never_touch_the_tree_cache() {
    let f = fixture();
    let config = redis_config();
    let node = connection_node();
    assert!(!loader::is_sql_loadable(&config));
    let calls = AtomicUsize::new(0);
    let rows = db_nodes(&config, &[(0, 3)]);
    for _ in 0..2 {
        let load = block(loader::load_through_cache(&f.services, &config, &node, false, || async {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(Children::Nodes(rows.clone()))
        }))
        .unwrap();
        assert!(!load.from_cache && !load.revalidate);
        assert_eq!(load.children.as_deref().map(<[TreeNode]>::len), Some(1));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2, "every load asks the backend");
    // The key a SQL connection would store under stays empty.
    let key = cache::cache_key(&node, &config).expect("key shape");
    assert!(block(f.services.storage.load_schema_cache(&key)).unwrap().is_none());
}

#[test]
fn non_connection_redis_rows_load_nothing() {
    let f = fixture();
    let config = redis_config();
    let ctx = context(&config);
    for (id, node_type) in [
        ("c1:db0", NodeType::Other("redis-db".into())),
        ("c1:__user_admin", NodeType::UserAdmin),
        ("c1:db0:__tables", NodeType::GroupTables),
        ("c1:group", NodeType::ConnectionGroup),
    ] {
        let mut node = TreeNode::new(id, id, node_type);
        node.connection_id = Some("c1".into());
        node.database = Some("0".into());
        assert_eq!(block(loader::load_children(&f.services, &ctx, &node)).unwrap(), Children::None, "{id}");
    }
    // A row with no connection loads nothing either.
    let orphan = TreeNode::new("x", "x", NodeType::Connection);
    assert_eq!(block(loader::load_children(&f.services, &ctx, &orphan)).unwrap(), Children::None);
}

#[test]
fn refresh_counts_swallows_errors() {
    let f = fixture();
    // The connection does not exist: the backend errors and the refresh answers nothing.
    assert!(block(refresh_db_key_counts(&f.services, "missing")).is_empty());
}

/// M4: the refresh runs its tokio I/O on the runtime, so it is safe to await from a GPUI `cx.spawn`.
#[gpui_kit::test]
fn refresh_counts_runs_from_a_gpui_spawn(cx: &mut gpui_kit::TestAppContext) {
    cx.executor().allow_parking();
    let f = fixture();
    let services = f.services.clone();
    let answer = Arc::new(Mutex::new(None));
    let out = answer.clone();
    cx.update(|cx| {
        cx.spawn(async move |_| {
            *out.lock().unwrap() = Some(refresh_db_key_counts(&services, "missing").await);
        })
        .detach();
    });
    for _ in 0..800 {
        cx.run_until_parked();
        if answer.lock().unwrap().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(answer.lock().unwrap().take(), Some(Vec::new()));
}

// ------------------------------------------------------------------------ key stats

#[test]
fn key_stats_for_unknown_node_is_ignored() {
    let mut model = TreeModel::default();
    model.set_roots(db_nodes(&redis_config(), &[(0, 5)]));
    model.edit_node("c1:db9", |node| apply_key_stats(node, &KeyStats { total: Some(1), ..Default::default() }));
    model.edit_node("c1:db9", |node| apply_alias(node, &aliases(&[("9", "x")])));
    assert_eq!(model.node("c1:db0").unwrap().label, "db0 (5)");
    assert!(model.node("c1:db9").is_none());
}

#[test]
fn key_stats_round_trip_through_the_model() {
    let mut model = TreeModel::default();
    model.set_roots(db_nodes(&redis_config(), &[(0, 5)]));
    model.edit_node("c1:db0", |node| apply_key_stats(node, &KeyStats { total_delta: Some(-1), ..Default::default() }));
    assert_eq!(model.node("c1:db0").unwrap().label, "db0 (4)");
    let by_id: HashMap<_, _> = model.roots().iter().map(|node| (node.id.clone(), node.label.clone())).collect();
    assert_eq!(by_id["c1:db0"], "db0 (4)");
}
