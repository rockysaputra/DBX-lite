//! P3.4 Task 8 against real servers: create-table mode through the structure editor built as the
//! workspace builds it (`CoreStructureBackend`, `CoreApplyPorts`), then the new table opened in edit
//! mode. All `#[ignore]`: they read `DBX_GPUI_TEST_PG_URL`, `DBX_GPUI_TEST_MYSQL_URL` and
//! `DBX_GPUI_TEST_MSSQL_URL` (throwaway containers on 127.0.0.1) and skip when one is unset. Each test
//! creates `dbx_p34_struct` (a schema on PostgreSQL, a database on MySQL and SQL Server) and drops it
//! again, also when an assertion fails. They run at Build 3.
//!
//! Vue: `TSE:1669` (name), `:1734` (create route), `:1979-2014` (engines in create mode), `:2717-2773`
//! (SQL Server identity), `:3759-3763` (save, close).

mod structure_live;

use gpui_kit::TestAppContext;
use structure_live::{
    block, new_column, on_runtime, open_editor, query_target, scalar, script, server_fixture, server_url,
    table_columns, Cleanup, Fixture,
};

const SCOPE: &str = "dbx_p34_struct";

fn pg_database(f: &Fixture) -> String {
    f.config.database.clone().filter(|database| !database.is_empty()).unwrap_or_else(|| "postgres".into())
}

/// PostgreSQL: create `dbx_p34_struct.items` with a comment, then open it: its columns, primary key,
/// comment and owner load.
#[gpui_kit::test]
#[ignore = "needs DBX_GPUI_TEST_PG_URL (local PostgreSQL container)"]
fn create_table_on_postgres_then_open_it(cx: &mut TestAppContext) {
    let Some(url) = server_url("DBX_GPUI_TEST_PG_URL") else { return };
    let f = server_fixture(&url);
    let database = pg_database(&f);
    script(&f, &database, &format!("DROP SCHEMA IF EXISTS {SCOPE} CASCADE; CREATE SCHEMA {SCOPE}"));
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(
            f.executor.execute_script(&query_target(&database, None), format!("DROP SCHEMA IF EXISTS {SCOPE} CASCADE")),
        );
    }));

    let mut create = open_editor(cx, &f, &database, Some(SCOPE), "");
    create.edit(|draft| {
        draft.new_table_name = "items".into();
        draft.table_comment = "Items".into();
        draft.columns.push(new_column("id", "integer", true));
        draft.columns.push(new_column("name", "varchar(50)", false));
    });
    let statements = create.settle();
    assert!(
        statements.first().is_some_and(|sql| sql.starts_with("CREATE TABLE") && sql.contains(SCOPE)),
        "{statements:?}"
    );
    let before = create.events.borrow().len();
    assert!(create.apply(), "create failed: {}", create.error());
    assert_eq!(create.events.borrow()[before..], ["draft:null", "saved:true", "close"]);
    let names: Vec<String> = table_columns(&f, &database, SCOPE, "items").into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["id", "name"]);

    let mut edit = open_editor(cx, &f, &database, Some(SCOPE), "items");
    edit.wait_loaded();
    edit.wait("the owner", |editor, _| !editor.owner_state().loading);
    assert_eq!(edit.names(), ["id", "name"]);
    let (primary, comment, owner) = edit.read(|editor, _| {
        let draft = &editor.state().draft;
        (draft.columns[0].is_primary_key, draft.table_comment.clone(), draft.table_owner.clone())
    });
    assert!(primary, "id is the primary key");
    assert_eq!(comment, "Items");
    assert!(!owner.is_empty(), "the owner row loads in edit mode");
    assert!(edit.read(|editor, _| editor.state().preview.statements.is_empty()), "nothing pending");
}

/// MySQL: create mode loads the engines (`TSE:1979-2014`); the chosen engine goes into `CREATE TABLE`
/// and is what the server reports, and edit mode loads it back.
#[gpui_kit::test]
#[ignore = "needs DBX_GPUI_TEST_MYSQL_URL (local MySQL container)"]
fn create_table_on_mysql_with_engine(cx: &mut TestAppContext) {
    let Some(url) = server_url("DBX_GPUI_TEST_MYSQL_URL") else { return };
    let f = server_fixture(&url);
    script(&f, "", &format!("DROP DATABASE IF EXISTS {SCOPE}"));
    script(&f, "", &format!("CREATE DATABASE {SCOPE}"));
    let _cleanup = Cleanup(Box::new(|| {
        let _ = block(f.executor.execute_script(&query_target("", None), format!("DROP DATABASE IF EXISTS {SCOPE}")));
    }));

    let mut create = open_editor(cx, &f, SCOPE, None, "");
    create.wait("the engines", |editor, _| !editor.engine_state().loading && !editor.engine_state().options.is_empty());
    let options = create.read(|editor, _| editor.engine_state().options.clone());
    let engine = options
        .iter()
        .find(|engine| engine.eq_ignore_ascii_case("MyISAM"))
        .or_else(|| options.first())
        .cloned()
        .expect("an engine");
    let chosen = engine.clone();
    create.edit(move |draft| {
        draft.new_table_name = "items".into();
        draft.mysql_table_engine = chosen;
        draft.columns.push(new_column("id", "int", true));
        draft.columns.push(new_column("name", "varchar(50)", false));
    });
    let statements = create.settle();
    assert!(statements.first().is_some_and(|sql| sql.contains(&format!("ENGINE = {engine}"))), "{statements:?}");
    assert!(create.apply(), "create failed: {}", create.error());
    let reported = scalar(
        &f,
        SCOPE,
        &format!(
            "SELECT ENGINE FROM information_schema.TABLES WHERE TABLE_SCHEMA = '{SCOPE}' AND TABLE_NAME = 'items'"
        ),
    );
    assert!(reported.eq_ignore_ascii_case(&engine), "{reported} vs {engine}");

    let mut edit = open_editor(cx, &f, SCOPE, None, "items");
    edit.wait_loaded();
    edit.wait("the table engine", |editor, _| !editor.engine_state().loading);
    assert_eq!(edit.names(), ["id", "name"]);
    let loaded = edit.read(|editor, _| editor.state().draft.original_mysql_table_engine.clone());
    assert!(loaded.eq_ignore_ascii_case(&engine), "{loaded} vs {engine}");
}

/// Drops the SQL Server database `name`: its pool first, then single-user so open sessions cannot block it.
fn mssql_drop_database(f: &Fixture, name: &str) {
    let state = f.services.state.clone();
    let database = name.to_string();
    let _ = on_runtime(async move { dbx_app::connect::close_database_connection(&state, "c1", &database).await });
    let _ = block(f.executor.execute_script(
        &query_target("", None),
        format!("IF DB_ID('{name}') IS NOT NULL ALTER DATABASE [{name}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE"),
    ));
    let _ = block(f.executor.execute_script(&query_target("", None), format!("DROP DATABASE IF EXISTS [{name}]")));
}

/// SQL Server: an identity column (`TSE:2717-2773`) is created with its seed and increment, and the new
/// table opens in edit mode.
#[gpui_kit::test]
#[ignore = "needs DBX_GPUI_TEST_MSSQL_URL (local SQL Server container)"]
fn create_table_on_sqlserver_with_identity(cx: &mut TestAppContext) {
    use dbx_gpui::structure_editor::column_rules::{
        set_identity_increment, set_identity_seed, set_sql_server_identity,
    };

    let Some(url) = server_url("DBX_GPUI_TEST_MSSQL_URL") else { return };
    let f = server_fixture(&url);
    mssql_drop_database(&f, SCOPE);
    script(&f, "", &format!("CREATE DATABASE [{SCOPE}]"));
    let _cleanup = Cleanup(Box::new(|| mssql_drop_database(&f, SCOPE)));

    let mut create = open_editor(cx, &f, SCOPE, Some("dbo"), "");
    create.edit(|draft| {
        draft.new_table_name = "items".into();
        let mut id = new_column("id", "int", true);
        set_sql_server_identity(&mut id, true);
        set_identity_seed(&mut id, "10");
        set_identity_increment(&mut id, "2");
        draft.columns.push(id);
        draft.columns.push(new_column("name", "nvarchar(50)", false));
    });
    let statements = create.settle();
    assert!(statements.first().is_some_and(|sql| sql.contains("IDENTITY(10, 2)")), "{statements:?}");
    assert!(create.apply(), "create failed: {}", create.error());
    assert_eq!(
        scalar(&f, SCOPE, "SELECT CAST(COLUMNPROPERTY(OBJECT_ID('dbo.items'), 'id', 'IsIdentity') AS varchar(1))"),
        "1"
    );
    assert_eq!(scalar(&f, SCOPE, "SELECT CAST(IDENT_SEED('dbo.items') AS varchar(10))"), "10");
    assert_eq!(scalar(&f, SCOPE, "SELECT CAST(IDENT_INCR('dbo.items') AS varchar(10))"), "2");

    let mut edit = open_editor(cx, &f, SCOPE, Some("dbo"), "items");
    edit.wait_loaded();
    assert_eq!(edit.names(), ["id", "name"]);
    assert!(edit.read(|editor, _| editor.state().preview.statements.is_empty()), "nothing pending");
}
