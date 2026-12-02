//! Reads a SQLite database plus its `-wal` into memory and opens the result
//! as an in-memory connection, without writing anything to disk (no temp
//! copy, no `-shm`). Used for the Tauri stores, which hold plaintext secrets
//! and whose WAL Tauri never checkpoints on quit.
//!
//! The WAL is applied the way SQLite recovers it
//! (<https://www.sqlite.org/fileformat2.html#walformat>): frames are read
//! while their salts and cumulative checksum are valid, and only those up to
//! the last commit frame are applied. A WAL with an invalid header, or a page
//! size other than the database's, is ignored, as is one whose commit size or
//! page numbers point past what the db and WAL bytes can back. A hot rollback
//! `-journal` (the db may be half-written) is an error: replaying it would
//! write the source, so the user is asked to open and quit DBX Lite first.

use std::fs;
use std::path::Path;
use std::ptr::NonNull;

use rusqlite::serialize::OwnedData;
use rusqlite::{ffi, Connection, DatabaseName};

const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
const DB_HEADER_LEN: usize = 100;
const WAL_HEADER_LEN: usize = 32;
const FRAME_HEADER_LEN: usize = 24;
const WAL_MAGIC_LE: u32 = 0x377f_0682;
const WAL_MAGIC_BE: u32 = 0x377f_0683;
const WAL_VERSION: u32 = 3_007_000;

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

/// SQLite's WAL checksum over `data` (a multiple of 8 bytes), continuing from `s`.
fn checksum(data: &[u8], big_endian: bool, s: (u32, u32)) -> (u32, u32) {
    let (mut s0, mut s1) = s;
    for word in data.as_chunks::<8>().0 {
        let (x0, x1) = word.split_at(4);
        let (x0, x1): ([u8; 4], [u8; 4]) = (x0.try_into().expect("4 bytes"), x1.try_into().expect("4 bytes"));
        let (x0, x1) = if big_endian {
            (u32::from_be_bytes(x0), u32::from_be_bytes(x1))
        } else {
            (u32::from_le_bytes(x0), u32::from_le_bytes(x1))
        };
        s0 = s0.wrapping_add(x0).wrapping_add(s1);
        s1 = s1.wrapping_add(x1).wrapping_add(s0);
    }
    (s0, s1)
}

/// The page size in a database header (bytes 16..18; 1 means 65536).
fn db_page_size(db: &[u8]) -> Option<usize> {
    if db.len() < DB_HEADER_LEN || &db[..16] != SQLITE_HEADER {
        return None;
    }
    match u16::from_be_bytes([db[16], db[17]]) {
        1 => Some(65_536),
        size => Some(usize::from(size)),
    }
}

/// `db` with the committed frames of `wal` applied. An invalid WAL header, or
/// a WAL page size other than the database's, leaves `db` as it is.
pub fn apply_wal(mut db: Vec<u8>, wal: &[u8]) -> Vec<u8> {
    if wal.len() < WAL_HEADER_LEN {
        return db;
    }
    let big_endian = match be32(wal, 0) {
        WAL_MAGIC_LE => false,
        WAL_MAGIC_BE => true,
        _ => return db,
    };
    let page_size = be32(wal, 8) as usize;
    let valid_page_size = (512..=65_536).contains(&page_size) && page_size.is_power_of_two();
    if be32(wal, 4) != WAL_VERSION || !valid_page_size {
        return db;
    }
    let mut sum = checksum(&wal[..24], big_endian, (0, 0));
    if sum != (be32(wal, 24), be32(wal, 28)) {
        return db;
    }
    if !db.is_empty() && db_page_size(&db) != Some(page_size) {
        return db;
    }
    let salts = &wal[16..24];

    // Validate frames up to the last commit before touching `db`.
    let frame_len = FRAME_HEADER_LEN + page_size;
    let mut committed = 0; // frames up to and including the last valid commit
    let mut db_pages = 0;
    for (index, frame) in wal[WAL_HEADER_LEN..].chunks_exact(frame_len).enumerate() {
        if be32(frame, 0) == 0 || &frame[8..16] != salts {
            break;
        }
        sum = checksum(&frame[..8], big_endian, sum);
        sum = checksum(&frame[FRAME_HEADER_LEN..], big_endian, sum);
        if sum != (be32(frame, 16), be32(frame, 20)) {
            break;
        }
        let commit = be32(frame, 4);
        if commit != 0 {
            committed = index + 1;
            db_pages = commit as usize;
        }
    }
    if committed == 0 {
        return db;
    }
    // Pages past the final db size are truncated away anyway, so skip them.
    let applied = || {
        wal[WAL_HEADER_LEN..]
            .chunks_exact(frame_len)
            .take(committed)
            .filter(move |frame| be32(frame, 0) as usize <= db_pages)
    };
    // Bound the allocation by the input (a forged size or page number in a
    // checksum-valid frame): the final size must be backed by the db file or a
    // WAL page, and no page may lie beyond db + WAL bytes.
    let highest_end = applied().map(|frame| be32(frame, 0) as usize * page_size).max().unwrap_or(0);
    let Some(size) = db_pages.checked_mul(page_size) else { return db };
    if size > db.len().max(highest_end) || highest_end > db.len() + wal.len() {
        return db;
    }
    for frame in applied() {
        let at = (be32(frame, 0) as usize - 1) * page_size;
        if db.len() < at + page_size {
            db.resize(at + page_size, 0);
        }
        db[at..at + page_size].copy_from_slice(&frame[FRAME_HEADER_LEN..]);
    }
    db.resize(size, 0);
    db
}

/// Whether `<db>-journal` is hot: present, non-empty, and its 8-byte header
/// not zeroed (SQLite zeroes it on commit in `PERSIST` mode).
fn has_hot_journal(db: &Path) -> Result<bool, String> {
    use std::io::Read;
    let mut path = db.as_os_str().to_owned();
    path.push("-journal");
    let mut file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("read {}: {error}", Path::new(&path).display())),
    };
    let mut header = Vec::with_capacity(8);
    file.by_ref()
        .take(8)
        .read_to_end(&mut header)
        .map_err(|error| format!("read {}: {error}", Path::new(&path).display()))?;
    Ok(header.iter().any(|byte| *byte != 0))
}

/// `db` plus its `-wal` (if any), read into memory, with the header switched
/// out of WAL mode (bytes 18/19 = 1) so it can be opened as an in-memory database.
///
/// Fails closed on a hot rollback `-journal`: `db` may then be half-written
/// (a crash mid-transaction in rollback mode), and replaying the journal
/// would mean writing the source.
pub fn read_snapshot(db: &Path) -> Result<Vec<u8>, String> {
    if has_hot_journal(db)? {
        let name = db.file_name().map_or_else(|| db.display().to_string(), |name| name.to_string_lossy().into_owned());
        return Err(format!(
            "{name} has an unfinished transaction ({name}-journal). Open and quit DBX Lite once, then import again."
        ));
    }
    let mut bytes = fs::read(db).map_err(|error| format!("read {}: {error}", db.display()))?;
    let mut wal_path = db.as_os_str().to_owned();
    wal_path.push("-wal");
    match fs::read(&wal_path) {
        Ok(wal) => bytes = apply_wal(bytes, &wal),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("read {}: {error}", Path::new(&wal_path).display())),
    }
    if db_page_size(&bytes).is_some() {
        bytes[18] = 1;
        bytes[19] = 1;
    }
    Ok(bytes)
}

/// A read-only in-memory database holding `bytes` (`sqlite3_deserialize`;
/// nothing is written to disk). Temp storage is kept in memory.
pub fn open_in_memory(bytes: &[u8]) -> Result<Connection, String> {
    let mut conn = Connection::open_in_memory().map_err(|error| error.to_string())?;
    conn.execute_batch("PRAGMA temp_store = MEMORY;").map_err(|error| error.to_string())?;
    // SAFETY: the buffer comes from `sqlite3_malloc64` (as `OwnedData`
    // requires), is at least `bytes.len()` long, and is filled before use.
    let data = unsafe {
        let ptr = ffi::sqlite3_malloc64(bytes.len().max(1) as u64).cast::<u8>();
        let ptr = NonNull::new(ptr).ok_or("out of memory loading the database")?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.as_ptr(), bytes.len());
        OwnedData::from_raw_nonnull(ptr, bytes.len())
    };
    conn.deserialize(DatabaseName::Main, data, true)
        .map_err(|error| format!("load the database into memory: {error}"))?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = 4096;
    const FRAME: usize = FRAME_HEADER_LEN + PAGE;

    struct Fixture {
        _dir: tempfile::TempDir,
        /// Kept open so SQLite neither checkpoints nor deletes the WAL.
        _conn: Connection,
        db: Vec<u8>,
        wal: Vec<u8>,
    }

    /// `dbx.db` holds `t = [1]` (checkpointed); the WAL holds three commits:
    /// insert 2 (one frame), insert 3 (one frame), then insert 4 with a blob
    /// spanning several pages (several frames, the last one the commit).
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dbx.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA page_size = 4096; PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE t (x INTEGER, b BLOB); INSERT INTO t VALUES (1, NULL);",
        )
        .unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        conn.execute("INSERT INTO t VALUES (2, NULL)", []).unwrap();
        conn.execute("INSERT INTO t VALUES (3, NULL)", []).unwrap();
        conn.execute("INSERT INTO t VALUES (4, randomblob(20000))", []).unwrap();
        let db = fs::read(&path).unwrap();
        let wal = fs::read(dir.path().join("dbx.db-wal")).unwrap();
        assert_eq!((wal.len() - WAL_HEADER_LEN) % FRAME, 0);
        Fixture { _dir: dir, _conn: conn, db, wal }
    }

    fn rows(bytes: &[u8]) -> Vec<i64> {
        let conn = open_in_memory(bytes).unwrap();
        let mut stmt = conn.prepare("SELECT x FROM t ORDER BY x").unwrap();
        stmt.query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    }

    fn snapshot(db: &[u8], wal: &[u8]) -> Vec<i64> {
        let mut bytes = apply_wal(db.to_vec(), wal);
        bytes[18] = 1;
        bytes[19] = 1;
        rows(&bytes)
    }

    fn frames(wal: &[u8]) -> usize {
        (wal.len() - WAL_HEADER_LEN) / FRAME
    }

    fn frame_offset(index: usize) -> usize {
        WAL_HEADER_LEN + index * FRAME
    }

    fn commit_field(wal: &[u8], index: usize) -> u32 {
        let at = frame_offset(index) + 4;
        u32::from_be_bytes(wal[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn committed_wal_rows_are_visible() {
        let f = fixture();
        assert_eq!(snapshot(&f.db, &[]), [1], "the db file alone lacks the WAL rows");
        assert_eq!(snapshot(&f.db, &f.wal), [1, 2, 3, 4]);
    }

    #[test]
    fn a_truncated_last_frame_drops_only_its_transaction() {
        let f = fixture();
        let cut = &f.wal[..f.wal.len() - 10];
        assert_eq!(snapshot(&f.db, cut), [1, 2, 3]);
    }

    #[test]
    fn frames_after_the_last_commit_are_ignored() {
        let f = fixture();
        let n = frames(&f.wal);
        assert_ne!(commit_field(&f.wal, n - 1), 0);
        assert_eq!(commit_field(&f.wal, n - 2), 0, "the last transaction spans several frames");
        // Valid frames of the last transaction, without its commit frame.
        let tail = &f.wal[..frame_offset(n - 1)];
        assert_eq!(snapshot(&f.db, tail), [1, 2, 3]);
    }

    #[test]
    fn a_bad_checksum_stops_at_that_frame() {
        let f = fixture();
        let mut wal = f.wal.clone();
        wal[frame_offset(1) + FRAME_HEADER_LEN + 200] ^= 0xff; // page data of "insert 3"
        assert_eq!(snapshot(&f.db, &wal), [1, 2]);
        let mut wal = f.wal.clone();
        wal[frame_offset(0) + 16] ^= 0x01; // checksum-1 of "insert 2"
        assert_eq!(snapshot(&f.db, &wal), [1]);
    }

    #[test]
    fn a_frame_with_other_salts_stops_application() {
        let f = fixture();
        for salt in [8, 12] {
            let mut wal = f.wal.clone();
            wal[frame_offset(2) + salt] ^= 0x01; // first frame of "insert 4"
            assert_eq!(snapshot(&f.db, &wal), [1, 2, 3]);
        }
    }

    #[test]
    fn an_invalid_header_ignores_the_wal() {
        let f = fixture();
        // magic, version, page size, header checksum
        for (at, value) in [(0, 0x1234_5678u32), (4, 3_007_001), (8, 8192), (24, 0)] {
            let mut wal = f.wal.clone();
            wal[at..at + 4].copy_from_slice(&value.to_be_bytes());
            assert_eq!(snapshot(&f.db, &wal), [1], "header field at {at}");
        }
        assert_eq!(snapshot(&f.db, &f.wal[..20]), [1]);
    }

    #[test]
    fn a_wal_with_another_page_size_than_the_db_is_ignored() {
        let f = fixture();
        let mut db = f.db.clone();
        db[16..18].copy_from_slice(&8192u16.to_be_bytes());
        assert_eq!(apply_wal(db.clone(), &f.wal), db);
    }

    /// Re-encodes the WAL with the other checksum byte order (independent of
    /// the code under test): the header magic selects it.
    fn with_checksum_order(wal: &[u8], big_endian: bool) -> Vec<u8> {
        fn sum(data: &[u8], big_endian: bool, s: &mut (u32, u32)) {
            for word in data.as_chunks::<8>().0 {
                let read = |b: &[u8]| {
                    let b: [u8; 4] = b.try_into().unwrap();
                    if big_endian {
                        u32::from_be_bytes(b)
                    } else {
                        u32::from_le_bytes(b)
                    }
                };
                s.0 = s.0.wrapping_add(read(&word[..4])).wrapping_add(s.1);
                s.1 = s.1.wrapping_add(read(&word[4..])).wrapping_add(s.0);
            }
        }
        let mut out = wal.to_vec();
        let magic = if big_endian { WAL_MAGIC_BE } else { WAL_MAGIC_LE };
        out[..4].copy_from_slice(&magic.to_be_bytes());
        let mut s = (0, 0);
        sum(&out[..24], big_endian, &mut s);
        out[24..28].copy_from_slice(&s.0.to_be_bytes());
        out[28..32].copy_from_slice(&s.1.to_be_bytes());
        for index in 0..frames(wal) {
            let at = frame_offset(index);
            let mut buf = out[at..at + 8].to_vec();
            buf.extend_from_slice(&out[at + FRAME_HEADER_LEN..at + FRAME]);
            sum(&buf, big_endian, &mut s);
            out[at + 16..at + 20].copy_from_slice(&s.0.to_be_bytes());
            out[at + 20..at + 24].copy_from_slice(&s.1.to_be_bytes());
        }
        out
    }

    #[test]
    fn both_checksum_byte_orders_are_accepted() {
        let f = fixture();
        let native = if cfg!(target_endian = "big") { WAL_MAGIC_BE } else { WAL_MAGIC_LE };
        assert_eq!(f.wal[..4], native.to_be_bytes(), "SQLite writes the native order");
        for big_endian in [false, true] {
            let wal = with_checksum_order(&f.wal, big_endian);
            assert_eq!(snapshot(&f.db, &wal), [1, 2, 3, 4], "big_endian={big_endian}");
            // A checksum in the wrong order is rejected.
            let mut swapped = wal.clone();
            let magic = if big_endian { WAL_MAGIC_LE } else { WAL_MAGIC_BE };
            swapped[..4].copy_from_slice(&magic.to_be_bytes());
            assert_eq!(snapshot(&f.db, &swapped), [1]);
        }
    }

    #[test]
    fn a_forged_commit_size_or_page_number_ignores_the_wal() {
        let f = fixture();
        let native = cfg!(target_endian = "big");
        let last = frame_offset(frames(&f.wal) - 1);
        // A huge db size on the commit frame; a huge page number on top.
        for pgno in [None, Some(0x7fff_ffffu32)] {
            let mut wal = f.wal.clone();
            wal[last + 4..last + 8].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
            if let Some(pgno) = pgno {
                wal[last..last + 4].copy_from_slice(&pgno.to_be_bytes());
            }
            let wal = with_checksum_order(&wal, native); // the forged frame is "valid"
            assert_eq!(apply_wal(f.db.clone(), &wal), f.db, "pgno {pgno:?}");
        }
    }

    #[test]
    fn a_hot_journal_fails_closed() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dbx.db");
        fs::write(&path, &f.db).unwrap();
        let journal = dir.path().join("dbx.db-journal");
        let mut hot = vec![0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];
        hot.resize(512, 0);
        fs::write(&journal, &hot).unwrap();
        assert_eq!(
            read_snapshot(&path).unwrap_err(),
            "dbx.db has an unfinished transaction (dbx.db-journal). Open and quit DBX Lite once, then import again."
        );
        for cold in [vec![0; 512], Vec::new()] {
            fs::write(&journal, &cold).unwrap();
            assert_eq!(rows(&read_snapshot(&path).unwrap()), [1], "journal of {} bytes", cold.len());
        }
    }

    #[test]
    fn an_empty_db_file_is_built_from_the_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dbx.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (7);",
        )
        .unwrap();
        let wal = fs::read(dir.path().join("dbx.db-wal")).unwrap();
        assert_eq!(snapshot(&[], &wal), [7]);
        drop(conn);
    }

    #[test]
    fn read_snapshot_applies_the_wal_and_leaves_wal_mode() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy.db");
        fs::write(&path, &f.db).unwrap();
        assert_eq!(f.db[18..20], [2, 2], "the source is in WAL mode");
        let alone = read_snapshot(&path).unwrap();
        assert_eq!(alone[18..20], [1, 1]);
        assert_eq!(rows(&alone), [1]);
        fs::write(dir.path().join("copy.db-wal"), &f.wal).unwrap();
        let bytes = read_snapshot(&path).unwrap();
        assert_eq!(bytes[18..20], [1, 1]);
        assert_eq!(rows(&bytes), [1, 2, 3, 4]);
        let conn = open_in_memory(&bytes).unwrap();
        let temp_store: i64 = conn.query_row("PRAGMA temp_store", [], |row| row.get(0)).unwrap();
        assert_eq!(temp_store, 2, "MEMORY");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "nothing written next to the source");
    }
}
