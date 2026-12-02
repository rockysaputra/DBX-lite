//! The importer's own code (`tempfile`, anything honoring `TMPDIR`) creates no
//! temp files on the `dbx.db` secret path: with `TMPDIR` unwritable, a full
//! import of a database holding secrets still succeeds.
//!
//! This does not cover SQLite's internal temp files (SQLite falls back to
//! `/var/tmp` or `/tmp` when `TMPDIR` is unwritable). Those are excluded by
//! construction, `PRAGMA temp_store = MEMORY` on the in-memory scrub copy,
//! which `import::secrets::tests::sanitized_copy_stays_in_memory` asserts.
//!
//! Its own test binary, because it changes the process environment.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use dbx_core::storage::{DataDbImportResult, Storage};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::import::convert::{import_from_tauri, ImportOptions, ImportSources};
use dbx_gpui::import::secrets::MemorySecretSink;
use dbx_gpui::services;
use rusqlite::Connection;

#[test]
fn secret_path_needs_no_writable_tmpdir() {
    let root = tempfile::tempdir().unwrap();
    let tauri = root.path().join("tauri");
    fs::create_dir_all(&tauri).unwrap();
    let rt = services::runtime().unwrap();
    drop(rt.block_on(Storage::open(&tauri.join("dbx.db"))).unwrap());
    let conn = Connection::open(tauri.join("dbx.db")).unwrap();
    conn.execute("INSERT INTO connection_secrets VALUES ('c1', 'password', 'pw-no-temp')", []).unwrap();
    drop(conn);

    let tmp = root.path().join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o500)).unwrap();
    // Single-test binary: no other thread reads the environment concurrently.
    std::env::set_var("TMPDIR", &tmp);

    let sources = ImportSources {
        webkit_website_data: root.path().join("no-webkit"),
        local_storage_override: None,
        tauri_data_dir: tauri,
    };
    let target = AppPaths::at(root.path().join("target"));
    for dry_run in [true, false] {
        let mut sink = MemorySecretSink::default();
        let options = ImportOptions { dry_run, ..ImportOptions::default() };
        let report = import_from_tauri(&sources, &target, &options, &mut sink).expect("import without a TMPDIR");
        assert_eq!(report.storage_db, Some(DataDbImportResult::Imported));
        assert_eq!(sink.items.len(), usize::from(!dry_run));
    }
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700)).unwrap();
}
