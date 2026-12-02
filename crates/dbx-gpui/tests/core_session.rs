//! CoreSession drives dbx-core in-process over temp SQLite files only.

use std::path::PathBuf;

use dbx_gpui::core_session::{CoreSession, WIDE_FIXTURE_SQL};
use futures::executor::block_on;
use tempfile::TempDir;

struct Fixture {
    _data_dir: TempDir,
    _db_dir: TempDir,
    session: CoreSession,
}

fn open_session() -> Fixture {
    let data_dir = tempfile::tempdir().expect("temp data dir");
    let db_dir = tempfile::tempdir().expect("temp sqlite dir");
    let sqlite_file: PathBuf = db_dir.path().join("spike.sqlite");
    let session = CoreSession::open_sqlite(data_dir.path(), &sqlite_file).expect("open sqlite session");
    Fixture { _data_dir: data_dir, _db_dir: db_dir, session }
}

#[test]
fn wide_fixture_returns_10000_by_20() {
    let fixture = open_session();

    let result = block_on(fixture.session.execute(WIDE_FIXTURE_SQL, 10_000)).expect("wide fixture query");

    assert_eq!(result.rows.len(), 10_000);
    assert_eq!(result.columns.len(), 20);
    assert_eq!(result.rows[0].len(), 20);
    assert_eq!(result.rows[0][1], serde_json::Value::String("x".repeat(80)));
}

#[test]
fn invalid_sql_returns_err_without_panic() {
    let fixture = open_session();

    let error = block_on(fixture.session.execute("SELEC 1", 100));
    assert!(error.is_err(), "invalid SQL must return Err, got {error:?}");

    let result = block_on(fixture.session.execute("SELECT 1", 100)).expect("session still usable after error");
    assert_eq!(result.rows.len(), 1);
}

#[test]
fn tables_and_columns_from_metadata() {
    let fixture = open_session();
    block_on(fixture.session.execute("CREATE TABLE users(id INTEGER PRIMARY KEY, name TEXT)", 100))
        .expect("create users");
    block_on(fixture.session.execute("CREATE TABLE orders(id INTEGER PRIMARY KEY, user_id INTEGER)", 100))
        .expect("create orders");

    let tables = block_on(fixture.session.tables()).expect("list tables");
    assert!(tables.iter().any(|t| t == "users"), "{tables:?}");
    assert!(tables.iter().any(|t| t == "orders"), "{tables:?}");

    let columns = block_on(fixture.session.columns("users")).expect("list columns");
    assert_eq!(columns, vec!["id".to_string(), "name".to_string()]);
}
