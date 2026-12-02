//! Locate and read the Tauri build's WebKit `localStorage` store, read-only.
//!
//! The source files are never opened with SQLite: the database and its `-wal`
//! are read into memory (`wal.rs`) and queried there, so uncheckpointed rows
//! are visible, the source is left untouched and nothing is written to disk.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rusqlite::types::ValueRef;

use super::wal::{open_in_memory, read_snapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebKitLayout {
    Modern,
    Legacy,
}

#[derive(Debug, Clone)]
pub struct LocalStorageCandidate {
    pub path: PathBuf,
    pub layout: WebKitLayout,
    pub modified: SystemTime,
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn modified(path: &Path) -> SystemTime {
    fs::metadata(path).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH)
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

/// Finds candidate localStorage databases under a WebKit website-data dir,
/// best first (Modern before Legacy, then newest).
pub fn locate_local_storage(website_data: &Path) -> Vec<LocalStorageCandidate> {
    let mut out = Vec::new();

    for h1 in subdirs(&website_data.join("Default")) {
        for h2 in subdirs(&h1) {
            let Ok(origin) = fs::read(h2.join("origin")) else {
                continue;
            };
            if !(contains(&origin, b"tauri") && contains(&origin, b"localhost")) {
                continue;
            }
            let db = h2.join("LocalStorage").join("localstorage.sqlite3");
            if db.is_file() {
                out.push(LocalStorageCandidate { modified: modified(&db), path: db, layout: WebKitLayout::Modern });
            }
        }
    }

    let legacy = website_data.join("LocalStorage").join("tauri_localhost_0.localstorage");
    if legacy.is_file() {
        out.push(LocalStorageCandidate { modified: modified(&legacy), path: legacy, layout: WebKitLayout::Legacy });
    }

    out.sort_by(|a, b| {
        let rank = |l: WebKitLayout| match l {
            WebKitLayout::Modern => 0,
            WebKitLayout::Legacy => 1,
        };
        rank(a.layout).cmp(&rank(b.layout)).then(b.modified.cmp(&a.modified))
    });
    out
}

fn decode_utf16le(bytes: &[u8]) -> Result<String, String> {
    if !bytes.len().is_multiple_of(2) {
        return Err("odd-length UTF-16LE value".into());
    }
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|&c| u16::from_le_bytes(c)).collect();
    String::from_utf16(&units).map_err(|e| e.to_string())
}
/// Reads `ItemTable` from an in-memory snapshot of `db` (plus its `-wal` sibling).
///
/// The outer `Result` fails for whole-store problems (read/open/query). Each
/// key maps to its own `Result`: `Err(reason)` for a value that cannot be
/// decoded (odd-length or invalid UTF-16LE BLOB, unsupported type), so the
/// caller sees the failure while the other keys are still returned.
///
/// The read is not atomic: if WebKit is writing, the db and WAL reads can be
/// a torn snapshot (the WAL is read after the db; only frames up to its last
/// valid commit are applied). `-shm` is not read.
pub fn read_local_storage(db: &Path) -> Result<BTreeMap<String, Result<String, String>>, String> {
    let conn = open_in_memory(&read_snapshot(db)?)?;
    let mut stmt = conn.prepare("SELECT key, value FROM ItemTable").map_err(|e| e.to_string())?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    let mut map = BTreeMap::new();
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let key: String = row.get(0).map_err(|e| e.to_string())?;
        let value = match row.get_ref(1).map_err(|e| e.to_string())? {
            ValueRef::Blob(b) => decode_utf16le(b),
            ValueRef::Text(t) => Ok(String::from_utf8_lossy(t).into_owned()),
            _ => Err("unsupported value type".into()),
        };
        map.insert(key, value);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap as Map;

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    fn make_db(path: &Path, rows: &[(&str, Vec<u8>)]) -> Connection {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL)",
        )
        .unwrap();
        for (k, v) in rows {
            conn.execute("INSERT INTO ItemTable VALUES (?1, ?2)", (k, v)).unwrap();
        }
        conn
    }

    fn modern(root: &Path, h1: &str, h2: &str, origin: &[u8]) -> PathBuf {
        let dir = root.join("Default").join(h1).join(h2);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("origin"), origin).unwrap();
        let db = dir.join("LocalStorage").join("localstorage.sqlite3");
        drop(make_db(&db, &[]));
        db
    }

    #[test]
    fn locates_modern_layout_by_origin() {
        let t = tempfile::tempdir().unwrap();
        let tauri = modern(t.path(), "aa", "bb", b"\x00tauri\x00localhost");
        modern(t.path(), "cc", "dd", b"https\x00example.com");
        let c = locate_local_storage(t.path());
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].path, tauri);
        assert_eq!(c[0].layout, WebKitLayout::Modern);
    }

    #[test]
    fn prefers_modern_over_legacy() {
        let t = tempfile::tempdir().unwrap();
        let legacy = t.path().join("LocalStorage/tauri_localhost_0.localstorage");
        drop(make_db(&legacy, &[]));
        let m = modern(t.path(), "aa", "bb", b"tauri\x00localhost");
        let c = locate_local_storage(t.path());
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].path, m);
        assert_eq!(c[1].path, legacy);
        assert_eq!(c[1].layout, WebKitLayout::Legacy);
    }

    #[test]
    fn decodes_utf16_values() {
        let t = tempfile::tempdir().unwrap();
        let db = t.path().join("a.sqlite3");
        let json = r#"{"name":"新しい"}"#;
        drop(make_db(&db, &[("dbx-locale", utf16("ja")), ("conns", utf16(json)), ("odd", vec![1, 2, 3])]));
        let m = read_local_storage(&db).unwrap();
        assert_eq!(m["dbx-locale"], Ok("ja".to_string()));
        assert_eq!(m["conns"], Ok(json.to_string()));
        assert_eq!(m["odd"], Err("odd-length UTF-16LE value".to_string()));
    }

    fn snapshot(dir: &Path) -> Map<PathBuf, (Vec<u8>, SystemTime)> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| {
                let h = Sha256::digest(fs::read(&p).unwrap()).to_vec();
                (p.clone(), (h, modified(&p)))
            })
            .collect()
    }

    #[test]
    fn reads_uncheckpointed_wal_rows_and_leaves_source_untouched() {
        let t = tempfile::tempdir().unwrap();
        let db = t.path().join("src").join("localstorage.sqlite3");
        let conn = make_db(&db, &[("dbx-locale", utf16("ja"))]);
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute("INSERT INTO ItemTable VALUES ('dbx-theme', ?1)", [utf16("dark")]).unwrap();

        let dir = db.parent().unwrap();
        assert!(dir.join("localstorage.sqlite3-wal").is_file());
        let before = snapshot(dir);
        let m = read_local_storage(&db).unwrap();
        assert_eq!(m["dbx-theme"], Ok("dark".to_string()));
        assert_eq!(m["dbx-locale"], Ok("ja".to_string()));
        assert_eq!(snapshot(dir), before);
        drop(conn);
    }

    #[test]
    fn empty_or_missing_root_returns_no_candidates() {
        let t = tempfile::tempdir().unwrap();
        assert!(locate_local_storage(t.path()).is_empty());
        assert!(locate_local_storage(&t.path().join("missing")).is_empty());
    }
}
