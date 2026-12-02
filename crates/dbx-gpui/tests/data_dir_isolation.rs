//! Own test binary (one test) so the env mutation below cannot race other
//! tests' env reads: libtest runs each integration-test file as a separate
//! process, and this file contains a single test.

use std::path::Path;

use dbx_gpui::core_session::CoreSession;
use futures::executor::block_on;

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| entry.expect("dir entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn data_dir_is_isolated() {
    let root = tempfile::tempdir().expect("temp root");
    let data_dir = root.path().join("data");
    let db_dir = root.path().join("db");
    let fake_home = root.path().join("home");
    let bogus_data_dir = root.path().join("bogus-dbx-data-dir");
    for dir in [&data_dir, &db_dir, &fake_home] {
        std::fs::create_dir_all(dir).expect("create dir");
    }

    // Any read of DBX_DATA_DIR or a fallback to ~/.dbx would write here.
    std::env::set_var("DBX_DATA_DIR", &bogus_data_dir);
    std::env::set_var("HOME", &fake_home);

    let sqlite_file = db_dir.join("spike.sqlite");
    let session = CoreSession::open_sqlite(&data_dir, &sqlite_file).expect("open sqlite session");
    block_on(session.execute("CREATE TABLE t(id INTEGER)", 10)).expect("write through session");
    block_on(session.tables()).expect("metadata through session");

    assert!(data_dir.join("dbx.db").is_file(), "storage must live in data_dir: {:?}", entries(&data_dir));
    assert!(!bogus_data_dir.exists(), "DBX_DATA_DIR must not be read");
    assert!(entries(&fake_home).is_empty(), "nothing may be written under HOME: {:?}", entries(&fake_home));
    assert_eq!(entries(root.path()), ["data", "db", "home"], "nothing else written under the temp root");
    assert!(
        entries(&db_dir).iter().all(|name| name.starts_with("spike.sqlite")),
        "only the sqlite file (and its sidecars) in db dir: {:?}",
        entries(&db_dir)
    );
}
