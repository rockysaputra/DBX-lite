//! The sidebar tree against real servers (P2.3 Task 3, Step 5): PostgreSQL, MySQL and SQL Server.
//! All `#[ignore]`: they read `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and
//! `DBX_GPUI_TEST_MSSQL_URL` (throwaway containers on 127.0.0.1; see
//! docs/gpui/test-scenarios/p2-3-sidebar-tree.md) and skip when one is unset.
//!
//! Each test creates `dbx_p23_tree` (a schema on PostgreSQL, a database on MySQL and SQL Server)
//! with two tables (one with a primary key, an index, a foreign key, a trigger and, where the
//! type has them, a column comment), a view and, where the type has them, a procedure and a
//! function, walks the tree level by level, and drops it again (also when an assertion fails).
//! The expected folder lists come from the folder rules (`folder_defs`, the same table the
//! recorded Vue loads are replayed against in `sidebar_parity.rs`), not from hand-written lists.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::rules::{append_connection_error_hints, effective_database_type};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::i18n::backend_errors::translate_backend_error;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::sidebar::children;
use dbx_gpui::sidebar::loader::{self, Children, ConnectionData, LoadContext};
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::sidebar::tables;
use futures::future::BoxFuture;
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };
const WRONG_PASSWORD: &str = "WrongPw-7f3k9";
const NAME: &str = "dbx_p23_tree";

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

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn server_url(var: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            eprintln!("skipped: {var} is not set (see docs/gpui/test-scenarios/p2-3-sidebar-tree.md)");
            None
        }
    }
}

/// The config the dialog builds from a pasted Connection URL.
fn config_from_url(url: &str) -> ConnectionConfig {
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url.to_string();
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = || 7u32;
    connection_config_for_submit(&form, "c1", &mut random).unwrap_or_else(|error| panic!("submit: {error:?}")).config
}

/// The English `t` the dialog renders errors with.
fn translate(key: &str, args: &[(&str, &str)]) -> String {
    I18n::new(Locale::En).translate(key, args)
}

fn context(config: &ConnectionConfig) -> LoadContext {
    LoadContext {
        config: config.clone(),
        page_size: 1000,
        show_system_schemas: false,
        search_filter: None,
        table_name_filters: Default::default(),
        simple_display: false,
    }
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

fn labels(nodes: &[TreeNode]) -> Vec<&str> {
    nodes.iter().map(|node| node.label.as_str()).collect()
}

/// Runs one statement through the same path as the editor.
fn run(f: &Fixture, config: &ConnectionConfig, database: &str, sql: &str) {
    block(dbx_app::query::execute_query(
        &f.services.state,
        dbx_app::query::ExecuteQueryRequest {
            connection_id: config.id.clone(),
            database: database.to_string(),
            sql: sql.to_string(),
            ..Default::default()
        },
    ))
    .unwrap_or_else(|error| panic!("{sql}: {:?}", error.detail().unwrap_or(error.code())));
}

/// Drops the test objects when it goes out of scope, also on a failed assertion.
struct Cleanup<'a>(Box<dyn FnMut() + 'a>);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// The folder ids a type lists under its database or schema, from the folder rules.
fn expected_folder_ids(parent: &str, config: &ConnectionConfig) -> Vec<String> {
    tables::folder_placeholders(
        parent,
        "c1",
        "",
        None,
        tables::sidebar_object_kinds(Some(effective_database_type(config))),
    )
    .into_iter()
    .map(|folder| folder.id)
    .collect()
}

fn ids(nodes: &[TreeNode]) -> Vec<String> {
    nodes.iter().map(|node| node.id.clone()).collect()
}

/// Table → Columns / Indexes / Foreign Keys / Triggers, each loaded.
fn walk_table(f: &Fixture, ctx: &LoadContext, table: &TreeNode, comment_on: Option<(&str, &str)>) {
    let groups = load(f, ctx, table);
    assert_eq!(
        groups.iter().map(|group| group.node_type.as_str()).collect::<Vec<_>>(),
        ["group-columns", "group-indexes", "group-fkeys", "group-triggers"]
    );
    let columns = load(f, ctx, row(&groups, &format!("{}:__columns", table.id)));
    assert!(
        columns.iter().all(|column| column.node_type == NodeType::Column && column.label.contains(" (")),
        "{:?}",
        labels(&columns)
    );
    if let Some((column, comment)) = comment_on {
        let found = columns.iter().find(|node| node.label.starts_with(&format!("{column} ("))).unwrap();
        assert_eq!(
            found.meta.as_ref().unwrap()["comment"],
            serde_json::json!(comment),
            "the column comment is in the row's meta"
        );
    }
    assert!(columns.iter().any(|column| children::is_primary_key_column(column)), "a primary key column");
    let indexes = load(f, ctx, row(&groups, &format!("{}:__indexes", table.id)));
    assert!(indexes.iter().any(|node| node.label.contains("customer_id")), "{:?}", labels(&indexes));
    let keys = load(f, ctx, row(&groups, &format!("{}:__fkeys", table.id)));
    assert!(
        keys.iter().any(|node| node.label.starts_with("customer_id → ") && node.label.contains("customers")),
        "{:?}",
        labels(&keys)
    );
    let triggers = load(f, ctx, row(&groups, &format!("{}:__triggers", table.id)));
    assert_eq!(triggers.len(), 1, "{:?}", labels(&triggers));
}

// ---------------------------------------------------------------------------------------------
// PostgreSQL
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_tree_matches_vue_rules() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture();
    let config = config_from_url(&url);
    let ctx = context(&config);
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(dbx_app::query::execute_query(
            &f.services.state,
            dbx_app::query::ExecuteQueryRequest {
                connection_id: "c1".into(),
                database: "postgres".into(),
                sql: format!("DROP SCHEMA IF EXISTS {NAME} CASCADE"),
                ..Default::default()
            },
        ));
        let _ = block(loader::disconnect(&f.services, "c1"));
    }));
    for sql in [
        format!("DROP SCHEMA IF EXISTS {NAME} CASCADE"),
        format!("CREATE SCHEMA {NAME}"),
        format!("CREATE TABLE {NAME}.customers (id integer PRIMARY KEY, name text)"),
        format!("CREATE TABLE {NAME}.orders (id integer PRIMARY KEY, customer_id integer REFERENCES {NAME}.customers (id), total numeric)"),
        format!("CREATE INDEX orders_customer_idx ON {NAME}.orders (customer_id)"),
        format!("COMMENT ON COLUMN {NAME}.orders.total IS 'order total'"),
        format!("CREATE VIEW {NAME}.order_totals AS SELECT id, total FROM {NAME}.orders"),
        format!("CREATE FUNCTION {NAME}.touch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$"),
        format!("CREATE TRIGGER orders_touch BEFORE INSERT ON {NAME}.orders FOR EACH ROW EXECUTE FUNCTION {NAME}.touch()"),
        format!("CREATE PROCEDURE {NAME}.noop() LANGUAGE plpgsql AS $$ BEGIN NULL; END $$"),
    ] {
        run(&f, &config, "postgres", &sql);
    }

    // Connection → databases, sorted, `postgres` among them; templates hidden.
    let connection = children::connection_node("c1", &config);
    let databases = load(&f, &ctx, &connection);
    let names = labels(&databases);
    assert!(names.contains(&"postgres"), "{names:?}");
    assert!(!names.contains(&"template0") && !names.contains(&"template1"), "{names:?}");
    let sorted = {
        let mut sorted: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        sorted.sort_by(|a, b| dbx_gpui::sidebar::ordering::sidebar_collator_cmp(a, b));
        sorted
    };
    assert_eq!(names, sorted.iter().map(String::as_str).collect::<Vec<_>>());

    // Database → schemas (public and the test schema), then Extensions, then Queries.
    let postgres = row(&databases, "c1:postgres").clone();
    let schemas = load(&f, &ctx, &postgres);
    assert!(schemas.iter().any(|node| node.id == "c1:postgres:public"));
    let test_schema = row(&schemas, &format!("c1:postgres:{NAME}")).clone();
    assert_eq!(test_schema.node_type, NodeType::Schema);
    let tail: Vec<&str> = schemas.iter().rev().take(2).map(|node| node.node_type.as_str()).collect();
    assert_eq!(tail, ["saved-sql-root", "group-extensions"]);

    // Schema → the seven folders, in groupDefs order.
    let folders = load(&f, &ctx, &test_schema);
    let schema_parent = format!("c1:postgres:{NAME}");
    let expected: Vec<String> = expected_folder_ids(&schema_parent, &config);
    assert_eq!(expected.len(), 7);
    assert_eq!(ids(&folders), expected);

    // Folders → objects.
    let tables_rows = load(&f, &ctx, row(&folders, &format!("{schema_parent}:__tables")));
    assert_eq!(labels(&tables_rows), ["customers", "orders"]);
    let views = load(&f, &ctx, row(&folders, &format!("{schema_parent}:__views")));
    assert_eq!(labels(&views), ["order_totals"]);
    let functions = load(&f, &ctx, row(&folders, &format!("{schema_parent}:__functions")));
    assert!(functions.iter().any(|node| node.object_name.as_deref() == Some("touch")), "{:?}", labels(&functions));
    let procedures = load(&f, &ctx, row(&folders, &format!("{schema_parent}:__procedures")));
    assert!(procedures.iter().any(|node| node.object_name.as_deref() == Some("noop")), "{:?}", labels(&procedures));

    // Table → groups → leaves, with the column comment.
    walk_table(
        &f,
        &ctx,
        row(&tables_rows, &format!("{schema_parent}:__tables:{NAME}:orders")),
        Some(("total", "order total")),
    );

    // Extensions load too.
    let extensions = load(&f, &ctx, row(&schemas, "c1:postgres:__extensions"));
    assert!(extensions.iter().all(|node| node.node_type == NodeType::Extension));

    // The loader's answer is the builder's over the same backend data.
    let expected_databases = {
        let infos = block(dbx_core::schema::list_databases_core(&f.services.state, "c1")).unwrap();
        loader::connection_children_from(
            &ctx,
            "c1",
            ConnectionData::Databases {
                names: infos.into_iter().map(|database| database.name).collect(),
                linked_servers: vec![],
            },
        )
    };
    assert_eq!(serde_json::to_value(&databases).unwrap(), serde_json::to_value(&expected_databases).unwrap());
}

#[test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn pg_wrong_password_shows_translated_error() {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = fixture();
    let mut config = config_from_url(&url);
    config.password = WRONG_PASSWORD.to_string();
    let error =
        block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect_err("a wrong password does not connect");
    let shown = translate_backend_error(&translate, &append_connection_error_hints(Some(&config), &error, &translate));
    assert!(!shown.trim().is_empty(), "a translated message");
    assert!(!error.contains(WRONG_PASSWORD), "the raw error leaks the password");
    assert!(!shown.contains(WRONG_PASSWORD), "the shown error leaks the password");
}

// ---------------------------------------------------------------------------------------------
// MySQL
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
fn mysql_tree_matches_vue_rules() {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = fixture();
    let config = config_from_url(&url);
    let ctx = context(&config);
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");
    let admin_database = config.database.clone().unwrap_or_else(|| "mysql".into());
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(dbx_app::query::execute_query(
            &f.services.state,
            dbx_app::query::ExecuteQueryRequest {
                connection_id: "c1".into(),
                database: admin_database.clone(),
                sql: format!("DROP DATABASE IF EXISTS {NAME}"),
                ..Default::default()
            },
        ));
        let _ = block(loader::disconnect(&f.services, "c1"));
    }));
    for sql in [
        format!("DROP DATABASE IF EXISTS {NAME}"),
        format!("CREATE DATABASE {NAME}"),
        format!("CREATE TABLE {NAME}.customers (id INT PRIMARY KEY, name VARCHAR(40)) ENGINE=InnoDB"),
        format!("CREATE TABLE {NAME}.orders (id INT PRIMARY KEY, customer_id INT, total DECIMAL(10,2) COMMENT 'order total', INDEX orders_customer_idx (customer_id), FOREIGN KEY (customer_id) REFERENCES {NAME}.customers (id)) ENGINE=InnoDB"),
        format!("CREATE VIEW {NAME}.order_totals AS SELECT id, total FROM {NAME}.orders"),
        format!("CREATE PROCEDURE {NAME}.noop() BEGIN END"),
        format!("CREATE FUNCTION {NAME}.one() RETURNS INT DETERMINISTIC RETURN 1"),
        format!("CREATE TRIGGER {NAME}.orders_bi BEFORE INSERT ON {NAME}.orders FOR EACH ROW SET NEW.total = IFNULL(NEW.total, 0)"),
    ] {
        run(&f, &config, &admin_database, &sql);
    }

    let connection = children::connection_node("c1", &config);
    let databases = load(&f, &ctx, &connection);
    let names = labels(&databases);
    assert!(names.contains(&NAME), "{names:?}");
    assert!(
        !names.contains(&"information_schema") && !names.contains(&"performance_schema"),
        "system databases are hidden: {names:?}"
    );

    // Database → the six folders straight under it (no schema level), then Queries.
    let database = row(&databases, &format!("c1:{NAME}")).clone();
    let folders = load(&f, &ctx, &database);
    let parent = format!("c1:{NAME}");
    let expected = expected_folder_ids(&parent, &config);
    assert_eq!(expected.len(), 6);
    assert_eq!(&ids(&folders)[..6], expected.as_slice());
    assert_eq!(folders[6].node_type.as_str(), "saved-sql-root");

    let tables_rows = load(&f, &ctx, row(&folders, &format!("{parent}:__tables")));
    assert_eq!(labels(&tables_rows), ["customers", "orders"]);
    assert_eq!(tables_rows[0].id, format!("{parent}:__tables:customers"), "no schema segment in a MySQL row id");
    assert_eq!(labels(&load(&f, &ctx, row(&folders, &format!("{parent}:__views")))), ["order_totals"]);
    assert_eq!(labels(&load(&f, &ctx, row(&folders, &format!("{parent}:__procedures")))), ["noop"]);
    assert_eq!(labels(&load(&f, &ctx, row(&folders, &format!("{parent}:__functions")))), ["one"]);
    walk_table(&f, &ctx, row(&tables_rows, &format!("{parent}:__tables:orders")), Some(("total", "order total")));
}

// ---------------------------------------------------------------------------------------------
// SQL Server
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn mssql_tree_matches_vue_rules() {
    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = fixture();
    let config = config_from_url(&url);
    let ctx = context(&config);
    block(loader::connect(&f.services, config.clone(), &NoPrompt)).expect("connect");
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(dbx_app::query::execute_query(
            &f.services.state,
            dbx_app::query::ExecuteQueryRequest {
                connection_id: "c1".into(),
                database: "master".into(),
                sql: format!("IF DB_ID('{NAME}') IS NOT NULL BEGIN ALTER DATABASE {NAME} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {NAME}; END"),
                ..Default::default()
            },
        ));
        let _ = block(loader::disconnect(&f.services, "c1"));
    }));
    run(&f, &config, "master", &format!("IF DB_ID('{NAME}') IS NOT NULL BEGIN ALTER DATABASE {NAME} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {NAME}; END"));
    run(&f, &config, "master", &format!("CREATE DATABASE {NAME}"));
    for sql in [
        "CREATE TABLE dbo.customers (id int PRIMARY KEY, name nvarchar(40))",
        "CREATE TABLE dbo.orders (id int PRIMARY KEY, customer_id int REFERENCES dbo.customers (id), total decimal(10,2))",
        "CREATE INDEX orders_customer_idx ON dbo.orders (customer_id)",
        "CREATE VIEW dbo.order_totals AS SELECT id, total FROM dbo.orders",
        "CREATE PROCEDURE dbo.noop AS BEGIN SET NOCOUNT ON; END",
        "CREATE FUNCTION dbo.one() RETURNS int AS BEGIN RETURN 1; END",
        "CREATE TRIGGER dbo.orders_ai ON dbo.orders AFTER INSERT AS BEGIN SET NOCOUNT ON; END",
    ] {
        run(&f, &config, NAME, sql);
    }

    // Connection → databases (system ones hidden), then Linked Servers, then user admin when the
    // type has it.
    let connection = children::connection_node("c1", &config);
    let rows = load(&f, &ctx, &connection);
    let database_rows: Vec<&TreeNode> = rows.iter().filter(|node| node.node_type == NodeType::Database).collect();
    assert!(database_rows.iter().any(|node| node.label == NAME));
    assert!(database_rows.iter().all(|node| !["master", "model", "msdb", "tempdb"].contains(&node.label.as_str())));
    let last_database = rows.iter().rposition(|node| node.node_type == NodeType::Database).unwrap();
    assert_eq!(rows[last_database + 1].node_type, NodeType::LinkedServerRoot);
    assert_eq!(rows[last_database + 1].id, "c1:__linked_servers");
    if tables::supports_user_admin(&config) {
        assert_eq!(rows.last().unwrap().node_type, NodeType::UserAdmin);
    } else {
        assert!(rows.iter().all(|node| node.node_type != NodeType::UserAdmin));
    }
    load(&f, &ctx, row(&rows, "c1:__linked_servers"));

    // Database → schemas → the four folders.
    let database = row(&rows, &format!("c1:{NAME}")).clone();
    let schemas = load(&f, &ctx, &database);
    let dbo = row(&schemas, &format!("c1:{NAME}:dbo")).clone();
    let folders = load(&f, &ctx, &dbo);
    let parent = format!("c1:{NAME}:dbo");
    let expected = expected_folder_ids(&parent, &config);
    assert_eq!(expected.len(), 4);
    assert_eq!(ids(&folders), expected);

    let tables_rows = load(&f, &ctx, row(&folders, &format!("{parent}:__tables")));
    assert_eq!(labels(&tables_rows), ["customers", "orders"]);
    assert_eq!(labels(&load(&f, &ctx, row(&folders, &format!("{parent}:__views")))), ["order_totals"]);
    assert_eq!(labels(&load(&f, &ctx, row(&folders, &format!("{parent}:__procedures")))), ["noop"]);
    assert_eq!(labels(&load(&f, &ctx, row(&folders, &format!("{parent}:__functions")))), ["one"]);
    walk_table(&f, &ctx, row(&tables_rows, &format!("{parent}:__tables:dbo:orders")), None);
}
