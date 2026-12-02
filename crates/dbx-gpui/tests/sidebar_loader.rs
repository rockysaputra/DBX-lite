//! The sidebar loader over a real SQLite file (P2.3 Task 3), and the loader's state rules.
//!
//! Servers (PostgreSQL, MySQL, SQL Server) are in `sidebar_servers.rs`. The Vue rules are replayed
//! against recorded store loads in `sidebar_parity.rs` (`store_loads_match_vue`).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::sidebar::children;
use dbx_gpui::sidebar::loader::{self, Children, ConnectionData, LoadContext};
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use futures::future::BoxFuture;
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    services: Services,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    Fixture { dir, services }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

/// Answers nothing: a connect that needs a prompt fails.
struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn sqlite_config(path: &std::path::Path) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Lite", "db_type": "sqlite", "host": path.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("config")
}

fn config_of(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Conn", "db_type": db_type, "host": "db.example.com", "port": 1, "username": "root", "password": "",
    }))
    .expect("config")
}

fn context(config: &ConnectionConfig, page_size: usize) -> LoadContext {
    LoadContext {
        config: config.clone(),
        page_size,
        show_system_schemas: false,
        search_filter: None,
        table_name_filters: Default::default(),
        simple_display: false,
    }
}

/// Two tables (`t1`; `t2` with a primary key, an index, a foreign key and a trigger) and a view.
fn shop_database(f: &Fixture) -> std::path::PathBuf {
    let path = f.dir.path().join("shop.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE t1 (id INTEGER PRIMARY KEY, name TEXT);
             CREATE TABLE t2 (id INTEGER PRIMARY KEY, t1_id INTEGER REFERENCES t1(id), note TEXT);
             CREATE INDEX idx_t2_ref ON t2 (t1_id);
             CREATE TRIGGER trg_t2 AFTER INSERT ON t2 BEGIN SELECT 1; END;
             CREATE VIEW v1 AS SELECT id FROM t1;",
        )
        .unwrap();
    path
}

fn load(f: &Fixture, ctx: &LoadContext, node: &TreeNode) -> Vec<TreeNode> {
    match block(loader::load_children(&f.services, ctx, node))
        .unwrap_or_else(|error| panic!("load {}: {error}", node.id))
    {
        Children::Nodes(nodes) => nodes,
        Children::None => panic!("{} loads nothing", node.id),
    }
}

fn row<'a>(nodes: &'a [TreeNode], id: &str) -> &'a TreeNode {
    nodes
        .iter()
        .find(|node| node.id == id)
        .unwrap_or_else(|| panic!("no row {id} in {:?}", nodes.iter().map(|n| &n.id).collect::<Vec<_>>()))
}

fn shape(nodes: &[TreeNode]) -> Vec<(String, String)> {
    nodes.iter().map(|node| (node.node_type.as_str().to_string(), node.label.clone())).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(t, l)| (t.to_string(), l.to_string())).collect()
}

fn pools(f: &Fixture) -> usize {
    block(f.services.state.connection_pools_snapshot()).len()
}

/// The detached pool teardown of `disconnect` finishes shortly after it returns.
fn wait_for_no_pools(f: &Fixture) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while pools(f) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(pools(f), 0, "pools are closed after disconnect");
}

#[test]
fn sqlite_tree_matches_vue_rules() {
    let f = fixture();
    let config = sqlite_config(&shop_database(&f));
    let ctx = context(&config, 1000);
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");

    let connection = children::connection_node("c1", &config);
    let databases = load(&f, &ctx, &connection);
    assert_eq!(shape(&databases), pairs(&[("database", "main")]));
    let main = row(&databases, "c1:main").clone();
    // The Queries row is under every database from the start, even with no saved queries.
    assert_eq!(shape(main.children.as_deref().unwrap()), pairs(&[("saved-sql-root", "tree.queries")]));

    let folders = load(&f, &ctx, &main);
    assert_eq!(
        shape(&folders),
        pairs(&[("group-tables", "tree.tables"), ("group-views", "tree.views"), ("saved-sql-root", "tree.queries")])
    );
    let tables_folder = row(&folders, "c1:main:__tables").clone();
    assert_eq!(tables_folder.schema.as_deref(), Some("main"));
    let views_folder = row(&folders, "c1:main:__views").clone();

    let tables = load(&f, &ctx, &tables_folder);
    assert_eq!(shape(&tables), pairs(&[("table", "t1"), ("table", "t2")]));
    let views = load(&f, &ctx, &views_folder);
    assert_eq!(shape(&views), pairs(&[("view", "v1")]));

    // Ids as the object-folder builder gives them for the same input (the schema is in the id).
    let infos: Vec<dbx_core::db::TableInfo> = ["t1", "t2"]
        .iter()
        .map(|name| dbx_core::db::TableInfo {
            name: name.to_string(),
            table_type: "TABLE".into(),
            comment: None,
            parent_schema: None,
            parent_name: None,
        })
        .collect();
    let expected = children::build_grouped_object_nodes(
        &children::GroupedScope {
            node_id: "c1:main",
            connection_id: "c1",
            database: "main",
            schema: Some("main"),
            group_node_type: Some(&NodeType::GroupTables),
        },
        &children::table_infos_as_objects(&infos, Some("main")),
    );
    let expected_ids: Vec<String> = expected[0].children.as_ref().unwrap().iter().map(|node| node.id.clone()).collect();
    assert_eq!(tables.iter().map(|node| node.id.clone()).collect::<Vec<_>>(), expected_ids);
    assert_eq!(expected_ids, ["c1:main:__tables:main:t1", "c1:main:__tables:main:t2"]);

    // Table → its four groups, view → Columns only.
    let t2 = row(&tables, "c1:main:__tables:main:t2").clone();
    let groups = load(&f, &ctx, &t2);
    assert_eq!(
        shape(&groups),
        pairs(&[
            ("group-columns", "tree.columns"),
            ("group-indexes", "tree.indexes"),
            ("group-fkeys", "tree.foreignKeys"),
            ("group-triggers", "tree.triggers")
        ])
    );
    let view_groups = load(&f, &ctx, row(&views, "c1:main:__views:main:v1"));
    assert_eq!(shape(&view_groups), pairs(&[("group-columns", "tree.columns")]));

    let columns = load(&f, &ctx, row(&groups, "c1:main:__tables:main:t2:__columns"));
    assert_eq!(
        shape(&columns),
        pairs(&[("column", "id (INTEGER)"), ("column", "t1_id (INTEGER)"), ("column", "note (TEXT)")])
    );
    assert_eq!(columns[0].id, "c1:main:__tables:main:t2:__columns:id");
    let indexes = load(&f, &ctx, row(&groups, "c1:main:__tables:main:t2:__indexes"));
    assert!(
        indexes.iter().any(|node| node.label == "idx_t2_ref (t1_id)" && node.node_type == NodeType::Index),
        "{indexes:?}"
    );
    let keys = load(&f, &ctx, row(&groups, "c1:main:__tables:main:t2:__fkeys"));
    assert_eq!(shape(&keys), pairs(&[("fkey", "t1_id → t1.id")]));
    let triggers = load(&f, &ctx, row(&groups, "c1:main:__tables:main:t2:__triggers"));
    assert_eq!(triggers.len(), 1);
    assert!(triggers[0].label.starts_with("trg_t2 ("), "{}", triggers[0].label);
    assert_eq!(triggers[0].object_name.as_deref(), Some("trg_t2"));

    block(loader::disconnect(&f.services, "c1")).unwrap();
}

#[test]
fn sqlite_columns_label_and_pk() {
    let f = fixture();
    let config = sqlite_config(&shop_database(&f));
    let ctx = context(&config, 1000);
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");
    let mut group = TreeNode::new("c1:main:__tables:t1:__columns", "tree.columns", NodeType::GroupColumns);
    group.connection_id = Some("c1".into());
    group.database = Some("main".into());
    group.schema = Some("main".into());
    group.table_name = Some("t1".into());
    let columns = load(&f, &ctx, &group);
    let id = &columns[0];
    assert_eq!(id.label, "id (INTEGER)");
    assert!(children::is_primary_key_column(id));
    let meta = id.meta.as_ref().unwrap();
    assert_eq!(meta["is_primary_key"], json!(true));
    assert!(meta["comment"].is_null(), "no comment: {meta}");
    assert!(!children::is_primary_key_column(&columns[1]));
    block(loader::disconnect(&f.services, "c1")).unwrap();
}

// The tree's connect and load guards (attempt counters, load generations) live in the view and
// are tested there (`view/tests.rs`: `connected_dot_and_cancel_button`,
// `error_indicator_after_failed_connect`, `collapse_during_load_rolls_back_the_expansion`,
// `stale_load_result_is_dropped`). These tests cover the backend half over a real SQLite pool.

#[test]
fn connect_registers_a_pool_and_disconnect_clears_it() {
    let f = fixture();
    let config = sqlite_config(&shop_database(&f));

    let id = block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");
    assert_eq!(id, "c1");
    assert!(pools(&f) >= 1, "a pool is registered");
    // ensure_connected keeps a healthy pool.
    assert_eq!(block(loader::ensure_connected(&f.services, config, &NoPrompt)).unwrap(), "c1");

    block(loader::disconnect(&f.services, "c1")).unwrap();
    wait_for_no_pools(&f);
}

#[test]
fn connect_failure_returns_the_error_and_opens_no_pool() {
    let f = fixture();
    let missing = f.dir.path().join("missing").join("nope.db");
    let config = sqlite_config(&missing);

    let error = block(loader::connect(&f.services, config, &NoPrompt)).expect_err("a missing file does not connect");
    assert!(!error.trim().is_empty());
    assert_eq!(pools(&f), 0);
}

#[test]
fn a_late_connect_after_disconnect_can_be_closed_again() {
    let f = fixture();
    let config = sqlite_config(&shop_database(&f));

    // Cancel connecting disconnects the backend; the connect that was in flight resolves Ok anyway
    // and the caller (the view, for a superseded attempt) closes the session that just opened.
    block(loader::disconnect(&f.services, "c1")).unwrap();
    block(loader::connect(&f.services, config, &NoPrompt)).expect("the late connect succeeds");
    block(loader::disconnect(&f.services, "c1")).unwrap();
    wait_for_no_pools(&f);
}

#[test]
fn a_load_after_disconnect_does_not_reconnect() {
    let f = fixture();
    let config = sqlite_config(&shop_database(&f));
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");
    block(loader::disconnect(&f.services, "c1")).unwrap();
    wait_for_no_pools(&f);

    // A background load whose connection was disconnected meanwhile fails as cancelled and
    // opens nothing (CS:4106-4135), where `ensure_connected` would have reconnected.
    let error = block(loader::ensure_connected_while(&f.services, config, &NoPrompt, &|| false))
        .expect_err("the load is cancelled");
    assert!(error.contains("cancelled"), "{error}");
    assert_eq!(pools(&f), 0);
}

#[test]
fn tables_folder_pages_at_page_size() {
    let f = fixture();
    let path = f.dir.path().join("many.db");
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch("BEGIN;").unwrap();
        for at in 0..2505 {
            db.execute_batch(&format!("CREATE TABLE t{at:04} (id INTEGER);")).unwrap();
        }
        db.execute_batch("COMMIT;").unwrap();
    }
    let config = sqlite_config(&path);
    let ctx = context(&config, 1000);
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");

    let mut main = TreeNode::new("c1:main", "main", NodeType::Database);
    main.connection_id = Some("c1".into());
    main.database = Some("main".into());
    let folders = load(&f, &ctx, &main);
    let mut folder = row(&folders, "c1:main:__tables").clone();

    // First page: 1000 tables and the load-more row.
    let first = load(&f, &ctx, &folder);
    assert_eq!(first.len(), 1001);
    assert_eq!(first[1000].node_type, NodeType::LoadMore);
    assert_eq!(children::load_more_target(&first[1000]), Some((1000, 1000)));
    assert_eq!(children::object_count(&first), 1000);
    folder.children = Some(first);

    // Next page: 1000 more, load-more moves on.
    let second = block(loader::load_next_page(&f.services, &ctx, &folder, 1000)).unwrap();
    assert_eq!(second.len(), 2001);
    assert_eq!(children::load_more_target(&second[2000]), Some((2000, 1000)));
    assert_eq!(second[0].label, "t0000");
    assert_eq!(second[1999].label, "t1999");

    // Expand All: every table, no load-more.
    let all = block(loader::load_all_pages(&f.services, &ctx, &folder)).unwrap();
    assert_eq!(all.len(), 2505);
    assert!(all.iter().all(|node| node.node_type == NodeType::Table));
    assert_eq!(all[2504].label, "t2504");
    block(loader::disconnect(&f.services, "c1")).unwrap();
}

#[test]
fn visible_database_filter_applies() {
    let mut config = config_of("mysql");
    config = serde_json::from_value({
        let mut value = serde_json::to_value(&config).unwrap();
        value["visible_databases"] = json!(["a"]);
        value
    })
    .unwrap();
    let ctx = context(&config, 1000);
    let data = ConnectionData::Databases { names: vec!["a".into(), "b".into()], linked_servers: vec![] };
    let rows = loader::connection_children_from(&ctx, "c1", data);
    let databases: Vec<&str> =
        rows.iter().filter(|row| row.node_type == NodeType::Database).map(|row| row.id.as_str()).collect();
    assert_eq!(databases, ["c1:a"], "`b` is hidden");
}

#[test]
fn non_sql_connection_has_no_children_yet() {
    let f = fixture();
    // Redis (P5.2) and MongoDB (P5.5) list their databases, so they need a connection and are covered by
    // `sidebar_servers.rs`, `document_servers.rs` and the redis/mongo unit tests.
    for db_type in ["dynamodb", "elasticsearch", "cassandra", "victoriametrics"] {
        let config = config_of(db_type);
        let ctx = context(&config, 1000);
        let node = children::connection_node("c1", &config);
        // No connection is opened: the dispatch answers before the backend is asked.
        assert_eq!(block(loader::load_children(&f.services, &ctx, &node)).unwrap(), Children::None, "{db_type}");
    }
    assert_eq!(pools(&f), 0);
}

#[test]
fn page_size_and_timeout_follow_vue() {
    assert_eq!(loader::page_size_from_setting(Some(250)), 250);
    assert_eq!(loader::page_size_from_setting(Some(0)), 500);
    assert_eq!(loader::page_size_from_setting(None), 500);
    let with_timeout = |secs: u64| {
        let mut value = serde_json::to_value(config_of("mysql")).unwrap();
        value["query_timeout_secs"] = json!(secs);
        loader::metadata_load_timeout(&serde_json::from_value(value).unwrap())
    };
    assert_eq!(with_timeout(0), Duration::from_secs(60));
    assert_eq!(with_timeout(60), Duration::from_secs(65));
    assert_eq!(with_timeout(5), Duration::from_secs(15), "never below 15 s");
}

// ---------------------------------------------------------------------------------------------
// The persisted tree cache (Task 4)
// ---------------------------------------------------------------------------------------------

mod cache_cases {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use dbx_gpui::sidebar::cache::{self, schema_cache_key};

    use super::*;

    /// A connection id with a colon and a space, so the URL-encoding shows.
    const ID: &str = "a:b c";
    const ENC: &str = "a%3Ab%20c";

    fn config_with_id(db_type: &str, extra: serde_json::Value) -> ConnectionConfig {
        let mut value = json!({
            "id": ID, "name": "Conn", "db_type": db_type, "host": "db.example.com", "port": 1, "username": "root", "password": "",
        });
        for (key, field) in extra.as_object().unwrap() {
            value[key] = field.clone();
        }
        serde_json::from_value(value).expect("config")
    }

    fn node_of(node_type: NodeType, id: &str, database: Option<&str>, schema: Option<&str>) -> TreeNode {
        let mut node = TreeNode::new(id, id, node_type);
        node.connection_id = Some(ID.into());
        node.database = database.map(str::to_string);
        node.schema = schema.map(str::to_string);
        node
    }

    #[test]
    fn cache_keys_match_vue() {
        let key = |config: &ConnectionConfig, node: &TreeNode| cache::cache_key(node, config);
        let connection = node_of(NodeType::Connection, ID, None, None);
        let database = node_of(NodeType::Database, "d", Some("my db"), None);
        let schema = node_of(NodeType::Schema, "s", Some("my db"), Some("s:1"));
        let folder = |schema: Option<&str>| node_of(NodeType::GroupTables, "f", Some("my db"), schema);

        // PostgreSQL: databases-v2, schemas-v3 + hide-system, objects-grouped-v8, objects-v8.
        let pg = config_with_id("postgres", json!({}));
        assert_eq!(key(&pg, &connection).unwrap(), format!("{ENC}:databases-v2"));
        assert_eq!(key(&pg, &database).unwrap(), format!("{ENC}:my%20db:schemas-v3:hide-system"));
        assert_eq!(key(&pg, &schema).unwrap(), format!("{ENC}:my%20db:s%3A1:objects-grouped-v8"));
        assert_eq!(key(&pg, &folder(Some("s:1"))).unwrap(), format!("{ENC}:my%20db:s%3A1:group-tables:objects-v8"));
        let pg_system = config_with_id("postgres", json!({ "show_system_schemas": true }));
        assert_eq!(key(&pg_system, &database).unwrap(), format!("{ENC}:my%20db:schemas-v3:show-system"));

        // MySQL: no schema level, the folders sit under the database.
        let mysql = config_with_id("mysql", json!({}));
        assert_eq!(key(&mysql, &connection).unwrap(), format!("{ENC}:databases-v2"));
        assert_eq!(key(&mysql, &database).unwrap(), format!("{ENC}:my%20db::objects-grouped-v8"));
        assert_eq!(key(&mysql, &folder(None)).unwrap(), format!("{ENC}:my%20db::group-tables:objects-v8"));

        // SQL Server.
        let mssql = config_with_id("sqlserver", json!({}));
        assert_eq!(key(&mssql, &connection).unwrap(), format!("{ENC}:databases-v2"));
        assert_eq!(key(&mssql, &database).unwrap(), format!("{ENC}:my%20db:sqlserver-schemas-grouped-v4:hide-system"));
        assert_eq!(
            key(&mssql, &node_of(NodeType::Schema, "s", Some("my db"), Some("dbo"))).unwrap(),
            format!("{ENC}:my%20db:dbo:objects-grouped-v8")
        );

        // SQLite: folders under `main` carry the `main` schema.
        let sqlite = config_with_id("sqlite", json!({}));
        assert_eq!(key(&sqlite, &connection).unwrap(), format!("{ENC}:databases-v2"));
        assert_eq!(key(&sqlite, &database).unwrap(), format!("{ENC}:my%20db::objects-grouped-v8"));
        assert_eq!(key(&sqlite, &folder(Some("main"))).unwrap(), format!("{ENC}:my%20db:main:group-tables:objects-v8"));

        // Oracle lists schemas at the connection root.
        let oracle = config_with_id("oracle", json!({ "database": "ORCL" }));
        assert_eq!(key(&oracle, &connection).unwrap(), format!("{ENC}:ORCL:schemas-v2:hide-system"));
        assert_eq!(key(&oracle, &folder(Some("HR"))).unwrap(), format!("{ENC}:my%20db:HR:group-tables:objects-v7"));

        // Levels Vue does not cache.
        let table = node_of(NodeType::Table, "t", Some("my db"), Some("s"));
        let columns = node_of(NodeType::GroupColumns, "c", Some("my db"), Some("s"));
        let extensions = node_of(NodeType::GroupExtensions, "e", Some("my db"), None);
        for node in [&table, &columns, &extensions] {
            assert_eq!(key(&pg, node), None, "{:?}", node.node_type);
        }
        assert_eq!(schema_cache_key(&["a:b c", "", "é"]), "a%3Ab%20c::%C3%A9");
    }

    fn cached_database(label: &str) -> TreeNode {
        let mut db = TreeNode::new("c1:main", label, NodeType::Database);
        db.connection_id = Some("c1".into());
        db.database = Some("main".into());
        db
    }

    fn connection_node() -> TreeNode {
        children::connection_node("c1", &config_of("sqlite"))
    }

    async fn counted<'a>(counter: &'a AtomicUsize, rows: Vec<TreeNode>) -> Result<Children, String> {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Children::Nodes(rows))
    }

    fn envelope(cached_at: &str, children: serde_json::Value) -> serde_json::Value {
        json!({ "version": 3, "cachedAt": cached_at, "children": children })
    }

    #[test]
    fn fresh_hit_skips_backend() {
        let f = fixture();
        let config = config_of("mysql");
        let mut database = TreeNode::new("c1:shop", "shop", NodeType::Database);
        database.connection_id = Some("c1".into());
        database.database = Some("shop".into());
        let rows = vec![TreeNode::new("c1:shop:__tables", "tree.tables", NodeType::GroupTables)];
        let calls = AtomicUsize::new(0);

        // A miss loads and stores.
        let first =
            block(loader::load_through_cache(&f.services, &config, &database, false, || counted(&calls, rows.clone())))
                .unwrap();
        assert!(!first.from_cache && !first.revalidate);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // The next call is served from the row: no backend call, nothing to revalidate (fresh, not a root or folder).
        let second =
            block(loader::load_through_cache(&f.services, &config, &database, false, || counted(&calls, rows.clone())))
                .unwrap();
        assert!(second.from_cache && !second.revalidate);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let shown = second.children.unwrap();
        assert_eq!(shown[0].id, "c1:shop:__tables");
        assert_eq!(shown.last().unwrap().node_type.as_str(), "saved-sql-root", "the Queries row is put back");
    }

    #[test]
    fn stale_hit_renders_then_revalidates() {
        let f = fixture();
        let config = config_of("mysql");
        let mut database = TreeNode::new("c1:shop", "shop", NodeType::Database);
        database.connection_id = Some("c1".into());
        database.database = Some("shop".into());
        let key = cache::cache_key(&database, &config).unwrap();
        let old = json!([{ "id": "c1:shop:__old", "label": "old", "type": "group-views", "isExpanded": true, "children": [] }]);
        block(f.services.storage.save_schema_cache(&key, &envelope("2000-01-01T00:00:00.000Z", old))).unwrap();
        let fresh = vec![TreeNode::new("c1:shop:__tables", "tree.tables", NodeType::GroupTables)];
        let calls = AtomicUsize::new(0);

        let shown = block(loader::load_through_cache(&f.services, &config, &database, false, || {
            counted(&calls, fresh.clone())
        }))
        .unwrap();
        assert!(shown.from_cache && shown.revalidate, "a stale row renders and asks for a background load");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let rows = shown.children.unwrap();
        assert_eq!(rows[0].id, "c1:shop:__old");
        assert_eq!(rows[0].is_expanded, Some(false), "a cached expansion flag is not replayed");

        // The background load (force) hits the backend once, replaces the row and stores it.
        let refreshed =
            block(loader::load_through_cache(&f.services, &config, &database, true, || counted(&calls, fresh.clone())))
                .unwrap();
        assert!(!refreshed.from_cache && !refreshed.revalidate);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(refreshed.children.unwrap()[0].id, "c1:shop:__tables");
        let after = block(loader::load_through_cache(&f.services, &config, &database, false, || {
            counted(&calls, fresh.clone())
        }))
        .unwrap();
        assert!(after.from_cache && !after.revalidate, "the stored row is fresh again");
        assert_eq!(after.children.unwrap()[0].id, "c1:shop:__tables");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn connection_root_always_revalidates() {
        let f = fixture();
        let config = config_of("sqlite");
        let node = connection_node();
        let rows = vec![cached_database("main")];
        let calls = AtomicUsize::new(0);
        block(loader::load_through_cache(&f.services, &config, &node, false, || counted(&calls, rows.clone())))
            .unwrap();
        let hit =
            block(loader::load_through_cache(&f.services, &config, &node, false, || counted(&calls, rows.clone())))
                .unwrap();
        assert!(hit.from_cache, "the stored rows show at once");
        assert!(hit.revalidate, "a fresh connection root is still loaded again in the background");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let shown = hit.children.unwrap();
        assert_eq!(shown[0].id, "c1:main");
        assert_eq!(shown[0].children.as_ref().unwrap()[0].node_type.as_str(), "saved-sql-root");

        // An empty root is never stored, so it is a miss next time.
        let empty = fixture();
        block(loader::load_through_cache(&empty.services, &config, &node, false, || counted(&calls, Vec::new())))
            .unwrap();
        let again = block(loader::load_through_cache(&empty.services, &config, &node, false, || {
            counted(&calls, vec![cached_database("main")])
        }))
        .unwrap();
        assert!(!again.from_cache);
    }

    #[test]
    fn imported_tauri_cache_payload_decodes() {
        let f = fixture();
        let config = config_of("sqlite");
        let node = connection_node();
        // The shape of a `schema_cache` row the Tauri build wrote for `<id>:databases-v2`.
        let payload = envelope(
            "2026-11-07T10:00:00.000Z",
            json!([{
                "id": "c1:main", "label": "main", "type": "database", "connectionId": "c1", "database": "main",
                "isExpanded": false, "children": [], "pinned": false
            }]),
        );
        block(f.services.storage.save_schema_cache("c1:databases-v2", &payload)).unwrap();
        let calls = AtomicUsize::new(0);
        let hit = block(loader::load_through_cache(&f.services, &config, &node, false, || counted(&calls, Vec::new())))
            .unwrap();
        assert!(hit.from_cache);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let shown = hit.children.unwrap();
        assert_eq!((shown[0].id.as_str(), shown[0].label.as_str()), ("c1:main", "main"));
        assert_eq!(shown[0].database.as_deref(), Some("main"));
    }

    #[test]
    fn edit_connection_invalidates_its_cache() {
        let f = fixture();
        let rows = vec![cached_database("main")];
        let other = children::connection_node("c10", &config_of("sqlite"));
        for key in [
            "c1:databases-v2",
            "c1:main::objects-grouped-v8",
            "c1:main:main:group-tables:objects-v8",
            "c10:databases-v2",
            "c2:databases-v2",
        ] {
            block(cache::write(&f.services, key, &rows));
            assert!(block(cache::read(&f.services, key)).is_some(), "{key} is stored");
        }
        let _ = other;
        block(cache::invalidate_connection(&f.services, "c1"));
        for key in ["c1:databases-v2", "c1:main::objects-grouped-v8", "c1:main:main:group-tables:objects-v8"] {
            assert!(block(cache::read(&f.services, key)).is_none(), "{key} is gone");
        }
        for key in ["c10:databases-v2", "c2:databases-v2"] {
            assert!(block(cache::read(&f.services, key)).is_some(), "{key} stays");
        }
    }

    #[test]
    fn cache_rows_hold_no_secrets() {
        const SECRET: &str = "S3cr3t-p23";
        let f = fixture();
        let path = shop_database(&f);
        // For SQLite `password` is the cipher key (an unencrypted file would not open with it), so
        // the secret sits in the connection string, a Keychain-backed field SQLite ignores. The
        // connection is saved through the repository and browsed as the hydrated copy, as the
        // tree does.
        let mut saved = sqlite_config(&path);
        saved.connection_string = Some(format!("sqlite://user:{SECRET}@localhost/shop"));
        block(f.services.connections().upsert(saved)).expect("save connection");
        let config = block(f.services.connections().get("c1")).expect("load").expect("saved connection");
        assert!(
            config.connection_string.as_deref().is_some_and(|text| text.contains(SECRET)),
            "the hydrated config carries the secret from the Keychain"
        );
        let ctx = context(&config, 1000);
        block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");

        // Browse: the root, the database, the folders and one folder's rows, all through the cache.
        let browse = |node: &TreeNode| -> TreeNode {
            let fetch = || loader::load_children(&f.services, &ctx, node);
            let loaded = block(loader::load_through_cache(&f.services, &config, node, false, fetch)).unwrap();
            let mut node = node.clone();
            node.children = loaded.children;
            node
        };
        let connection = browse(&connection_node_with(&config));
        let main = browse(connection.children.as_ref().unwrap().iter().find(|n| n.id == "c1:main").unwrap());
        let tables = main.children.as_ref().unwrap().iter().find(|n| n.id == "c1:main:__tables").unwrap();
        let tables = browse(tables);
        assert!(tables.children.as_ref().is_some_and(|rows| !rows.is_empty()));

        // Every stored payload is free of the password.
        // dbx.db is read with a second connection; the cache table holds the key and the JSON.
        let db = Connection::open_with_flags(&f.services.paths.db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open dbx.db read-only");
        let mut statement = db.prepare("SELECT cache_key, payload_json FROM schema_cache").unwrap();
        let rows: Vec<(String, String)> =
            statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().map(Result::unwrap).collect();
        assert!(rows.len() >= 3, "the browse stored the root, the database and the folders: {}", rows.len());
        for (key, payload) in rows {
            assert!(!key.contains(SECRET) && !payload.contains(SECRET), "{key} holds a secret");
        }
        block(loader::disconnect(&f.services, "c1")).unwrap();
    }

    fn connection_node_with(config: &ConnectionConfig) -> TreeNode {
        children::connection_node(&config.id, config)
    }
}

/// `simple_display_mode_flattens_folders`: with the simple display a database row lists its tables
/// and views directly (no object folders), pages with a `load-more` row, and keeps its Queries row.
#[test]
fn simple_display_mode_flattens_folders() {
    let f = fixture();
    let config = sqlite_config(&shop_database(&f));
    let mut ctx = context(&config, 2);
    ctx.simple_display = true;
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");
    let databases = load(&f, &ctx, &children::connection_node("c1", &config));
    let main = row(&databases, "c1:main").clone();
    let rows = load(&f, &ctx, &main);
    let kinds: Vec<&str> = rows.iter().map(|node| node.node_type.as_str()).collect();
    assert!(!kinds.iter().any(|kind| kind.starts_with("group-")), "no folders: {kinds:?}");
    assert_eq!(kinds, ["table", "table", "load-more", "saved-sql-root"]);
    let mut parent = main.clone();
    parent.children = Some(rows);
    let next = block(loader::load_next_page(&f.services, &ctx, &parent, 2)).expect("next page");
    let kinds: Vec<&str> = next.iter().map(|node| node.node_type.as_str()).collect();
    assert_eq!(kinds, ["table", "table", "view", "saved-sql-root"]);
}

/// A table-name filter limits the tables a folder lists.
#[test]
fn table_name_filter_limits_a_folder() {
    use dbx_gpui::sidebar::table_name_filter::{scope_key_for_node, TableNameFilter, TableNameFilters};
    let f = fixture();
    let config = sqlite_config(&shop_database(&f));
    let mut ctx = context(&config, 1000);
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");
    let databases = load(&f, &ctx, &children::connection_node("c1", &config));
    let folders = load(&f, &ctx, row(&databases, "c1:main"));
    let tables_folder = row(&folders, "c1:main:__tables").clone();
    let mut filters = TableNameFilters::default();
    filters.set(
        &scope_key_for_node(&tables_folder).expect("a scope"),
        TableNameFilter { include_patterns: vec!["t1%".into()], exclude_patterns: vec![] },
    );
    ctx.table_name_filters = Arc::new(filters);
    let tables = load(&f, &ctx, &tables_folder);
    assert_eq!(shape(&tables), pairs(&[("table", "t1")]));
}
