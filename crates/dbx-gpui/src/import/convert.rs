//! Seeds a GPUI data dir from the Tauri Lite build: the storage DB (secrets
//! moved to a `SecretSink`, the rest copied through memory) and every known
//! localStorage key, converted by the settings registry. Read-only on both
//! Tauri stores; idempotent.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dbx_core::storage::{DataDbImportResult, Storage};
use rusqlite::{Connection, DatabaseName, OpenFlags, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::runtime::Runtime;

use super::secrets::{
    extract, open_immutable, sanitized_copy, scrub_webdav_endpoint, Extracted, SecretSink,
    WEBDAV_ENDPOINT_PASSWORD_ACCOUNT,
};
use super::wal::{open_in_memory, read_snapshot};
use super::webkit::{locate_local_storage, read_local_storage, LocalStorageCandidate};
use crate::app_paths::{resolve_data_dir, AppPaths, TAURI_IDENTIFIERS};
use crate::services;
use crate::settings::editor::{editor_defaults, EditorSettingsView, Platform};
use crate::settings::{
    spec_for, Disposition, LegacyTarget, Normalized, SettingsStore, IMPORT_KEY, KEY_PREFIX, LEGACY_KEY_PREFIX,
};

const DB_FILE: &str = "dbx.db";
/// SQLite files that make up `dbx.db` (the main file first).
const DB_FILES: [&str; 4] = ["dbx.db", "dbx.db-wal", "dbx.db-shm", "dbx.db-journal"];
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
/// dbx-core `storage.rs` `USER_DATA_TABLES` (private there): a database with
/// rows in any of these holds user data.
const USER_DATA_TABLES: [&str; 17] = [
    "connections",
    "connection_secrets",
    "history",
    "ai_config",
    "ai_provider_configs",
    "ai_conversations",
    "ai_runs",
    "sidebar_layout",
    "app_settings",
    "app_state",
    "tunnel_profiles",
    "mq_token_records",
    "saved_sql_folders",
    "saved_sql_files",
    "ai_configs",
    "state_store",
    "prompt_templates",
];
// dbx-core `storage.rs` row keys (private there), read by the dry run.
const APP_STATE_EDITOR_SETTINGS: &str = "editor_settings";
const APP_STATE_SAVED_SQL_EDITOR_POSITIONS: &str = "saved_sql_editor_positions";
const APP_SETTINGS_PINNED_IDS: &str = "pinned_tree_node_ids";

// `stores/settingsStore.ts`.
const EDITOR_SETTINGS_KEY: &str = "dbx-editor-settings";
const OLD_FONT_SIZE_KEY: &str = "dbx-query-editor-font-size";
const EXPORT_BATCH_SIZE_FLAG_KEY: &str = "dbx-export-batch-size-default-migrated-v1";
const LEGACY_DEFAULT_EXPORT_BATCH_SIZE: f64 = 10000.0;
// `lib/app/savedSqlEditorPosition.ts`.
const MAX_SAVED_SQL_EDITOR_POSITIONS: usize = 200;

pub struct ImportSources {
    /// `~/Library/WebKit/com.dbx.lite/WebsiteData`.
    pub webkit_website_data: PathBuf,
    /// A localStorage database to read instead of the best located candidate.
    pub local_storage_override: Option<PathBuf>,
    /// The Tauri app's data dir (holds `dbx.db`).
    pub tauri_data_dir: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Compute the full report in memory; write nothing (no target, no sink, no temp db).
    pub dry_run: bool,
    /// Move the target `dbx.db*` aside (`.bak-<unix ms>`) so the storage DB is seeded again.
    pub reseed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum KeyOutcome {
    Imported,
    Normalized { from: String, to: Value },
    Invalid { reason: String },
    LegacyApplied,
    LegacySkippedTargetHasData,
    PreservedRaw,
    Skipped(&'static str),
    Unknown,
}

impl KeyOutcome {
    /// The `counts` bucket. Both legacy outcomes share one bucket, so a re-run
    /// (where the first run's legacy data now fills the target) counts the same.
    fn bucket(&self) -> &'static str {
        match self {
            KeyOutcome::Imported => "imported",
            KeyOutcome::Normalized { .. } => "normalized",
            KeyOutcome::Invalid { .. } => "invalid",
            KeyOutcome::LegacyApplied | KeyOutcome::LegacySkippedTargetHasData => "legacy",
            KeyOutcome::PreservedRaw => "preservedRaw",
            KeyOutcome::Skipped(_) => "skipped",
            KeyOutcome::Unknown => "unknown",
        }
    }
}

impl fmt::Display for KeyOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyOutcome::Imported => write!(f, "imported"),
            KeyOutcome::Normalized { from, to } => write!(f, "normalized {from:?} -> {to}"),
            KeyOutcome::Invalid { reason } => write!(f, "invalid ({reason}); not written"),
            KeyOutcome::LegacyApplied => write!(f, "legacy applied"),
            KeyOutcome::LegacySkippedTargetHasData => write!(f, "legacy skipped: target already has data"),
            KeyOutcome::PreservedRaw => write!(f, "preserved raw under {LEGACY_KEY_PREFIX}<key>"),
            KeyOutcome::Skipped(reason) => write!(f, "skipped: {reason}"),
            KeyOutcome::Unknown => write!(f, "UNKNOWN key; not written"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImportReport {
    pub storage_db: Option<DataDbImportResult>,
    pub local_storage_source: Option<PathBuf>,
    pub candidates: Vec<LocalStorageCandidate>,
    pub keys: BTreeMap<String, KeyOutcome>,
    /// Secrets moved to the sink (or, in a dry run, that would be), per kind.
    /// Counts only; values never leave the sink.
    pub secrets: BTreeMap<&'static str, usize>,
    /// Stale inline secret copies dbx-core never reads: scrubbed, not moved.
    pub discarded_secrets: usize,
    pub dry_run: bool,
}

impl ImportReport {
    fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for outcome in self.keys.values() {
            *counts.entry(outcome.bucket()).or_insert(0) += 1;
        }
        counts
    }
}

impl fmt::Display for ImportReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "localStorage candidates ({}):", self.candidates.len())?;
        for candidate in &self.candidates {
            writeln!(f, "  {:?}  {}", candidate.layout, candidate.path.display())?;
        }
        match &self.local_storage_source {
            Some(path) => writeln!(f, "localStorage source: {}", path.display())?,
            None => writeln!(f, "localStorage source: none found")?,
        }
        match self.storage_db {
            Some(result) => writeln!(f, "storage DB (dbx.db): {result:?}")?,
            None => writeln!(f, "storage DB (dbx.db): not attempted")?,
        }
        let verb = if self.dry_run { "would move" } else { "moved" };
        let secrets = self.secrets.iter().map(|(kind, n)| format!("{kind}={n}")).collect::<Vec<_>>();
        writeln!(
            f,
            "secrets {verb} to the Keychain: {} ({}); stale inline copies scrubbed: {}",
            self.secrets.values().sum::<usize>(),
            if secrets.is_empty() { "none".to_string() } else { secrets.join(" ") },
            self.discarded_secrets
        )?;
        // Keys are cut at KEY_MAX_CHARS chars plus "…"; widths count chars, not bytes.
        const KEY_MAX_CHARS: usize = 60;
        let width = self.keys.keys().map(|k| k.chars().count().min(KEY_MAX_CHARS + 1)).max().unwrap_or(3).max(3);
        writeln!(f, "{:<width$}  OUTCOME", "KEY")?;
        for (key, outcome) in &self.keys {
            let key = if key.chars().count() > KEY_MAX_CHARS {
                key.chars().take(KEY_MAX_CHARS).chain(std::iter::once('…')).collect::<String>()
            } else {
                key.clone()
            };
            writeln!(f, "{key:<width$}  {outcome}")?;
        }
        let counts = self.counts().iter().map(|(bucket, n)| format!("{bucket}={n}")).collect::<Vec<_>>();
        writeln!(f, "{} keys: {}", self.keys.len(), counts.join(" "))
    }
}

/// Imports the Tauri build's state into `target`.
///
/// Order: check the target and the source WAL; read the localStorage store
/// into memory; `reseed` (refused if the old target holds secrets); seed
/// `dbx.db` through an in-memory, secret-free copy (secrets go to `secrets`
/// first); open the services and settings; convert each key by its registry
/// `Disposition`; write `ui:__import`; flush.
///
/// `dry_run` computes the same report in memory: the target is only read
/// (`immutable=1`), `secrets` is never called, and no file is written.
pub fn import_from_tauri(
    sources: &ImportSources,
    target: &AppPaths,
    options: &ImportOptions,
    secrets: &mut dyn SecretSink,
) -> Result<ImportReport, String> {
    check_target(sources, target)?;

    let candidates = locate_local_storage(&sources.webkit_website_data);
    let local_storage_source =
        sources.local_storage_override.clone().or_else(|| candidates.first().map(|candidate| candidate.path.clone()));
    let (mut items, source_sha256) = match &local_storage_source {
        Some(path) => (read_local_storage(path)?, Some(sha256_of_store(path)?)),
        None => (BTreeMap::new(), None),
    };
    // `user:pass@` in the WebDAV endpoint would become a plaintext `ui:` row.
    let mut webdav_password = None;
    if let Some(Ok(endpoint)) = items.get_mut("dbx-webdav-endpoint") {
        if let Some((scrubbed, password)) = scrub_webdav_endpoint(endpoint) {
            *endpoint = scrubbed;
            webdav_password = Some(password);
        }
    }

    // A reseed treats the target as moved aside; the files are renamed only
    // after the sink accepted every secret, so a sink failure leaves them untouched.
    let target_db = (!options.reseed).then_some(target.db_path.as_path());
    if options.reseed {
        refuse_target_with_secrets(&target.db_path, options.dry_run)?;
    }

    let seed = seed_storage_db(&sources.tauri_data_dir, target_db, options.dry_run)?;
    let mut report = ImportReport {
        storage_db: Some(seed.result),
        local_storage_source,
        candidates,
        keys: BTreeMap::new(),
        secrets: seed.extracted.as_ref().map(Extracted::counts).unwrap_or_default(),
        discarded_secrets: seed.extracted.as_ref().map_or(0, |extracted| extracted.discarded),
        dry_run: options.dry_run,
    };
    if webdav_password.is_some() {
        *report.secrets.entry("app_settings").or_insert(0) += 1;
    }

    if options.dry_run {
        let existing = match (&seed.memory, target_db) {
            (Some(_), _) => None,
            (None, Some(db)) if db.is_file() => Some(open_immutable(db)?),
            _ => None,
        };
        let mut view = DryTarget { conn: seed.memory.as_ref().or(existing.as_ref()) };
        report.keys = convert(&items, &mut view)?;
        return Ok(report);
    }

    if let Some(extracted) = &seed.extracted {
        for (account, secret) in &extracted.secrets {
            secrets.store(account, &secret.value)?;
        }
    }
    if let Some(password) = &webdav_password {
        secrets.store(WEBDAV_ENDPOINT_PASSWORD_ACCOUNT, password)?;
    }
    // A buffering sink (the Keychain vault) writes here, once; the secrets
    // must be saved before the scrubbed dbx.db replaces anything.
    secrets.flush()?;
    if options.reseed {
        back_up_db_files(&target.data_dir)?;
    }
    if let Some(memory) = &seed.memory {
        write_seeded_db(memory, &target.data_dir, seed.replace_target)?;
    }

    let services = services::open(target.clone())?;
    let rt = services::runtime()?;
    let mut store = SettingsStore::open(services.storage.clone(), rt)?;
    if store.is_read_only() {
        return Err("The target settings were written by a newer DBX GPUI build; refusing to import.".into());
    }
    report.keys = convert(&items, &mut LiveTarget { storage: &services.storage, rt, store: &mut store })?;

    let imported_at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64);
    let record = json!({
        "sourcePath": report.local_storage_source.as_ref().map(|path| path.display().to_string()),
        "sourceSha256": source_sha256,
        "importedAt": imported_at,
        "counts": report.counts(),
    });
    store.set_raw(IMPORT_KEY, record)?;
    store.flush()?;
    Ok(report)
}

/// The `ui:__import` record of a previous import into `target`, read without
/// writing anything (`immutable=1`).
pub fn previous_import(target: &AppPaths) -> Result<Option<Value>, String> {
    if !target.db_path.is_file() || !has_sqlite_header(&target.db_path)? {
        return Ok(None);
    }
    let conn = open_immutable(&target.db_path)?;
    if !has_table(&conn, "state_store")? {
        return Ok(None);
    }
    let bytes: Option<Vec<u8>> = conn
        .query_row("SELECT value FROM state_store WHERE key = ?1", [IMPORT_KEY], |row| row.get(0))
        .optional()
        .map_err(|error| error.to_string())?;
    Ok(bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok()))
}

/// `path` with symlinks resolved: the nearest existing ancestor is
/// canonicalized and the missing components are appended.
fn canonical(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut existing = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(mut resolved) = fs::canonicalize(existing) {
            resolved.extend(missing.iter().rev());
            return resolved;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                existing = parent;
            }
            _ => return absolute,
        }
    }
}

/// Refuses a target that is, or lies inside, a Tauri data dir (Task 6 rule,
/// applied after resolving symlinks), and the Tauri source dir itself.
fn check_target(sources: &ImportSources, target: &AppPaths) -> Result<(), String> {
    resolve_data_dir(Some(target.data_dir.clone().into_os_string()), None)?;
    let resolved = canonical(&target.data_dir);
    resolve_data_dir(Some(resolved.clone().into_os_string()), None)?;
    let inside_tauri = resolved.components().any(
        |component| matches!(component, Component::Normal(name) if TAURI_IDENTIFIERS.iter().any(|id| name == *id)),
    );
    if inside_tauri {
        return Err(format!(
            "Refusing to import into {} (resolves to {}): it is inside a Tauri DBX data directory.",
            target.data_dir.display(),
            resolved.display()
        ));
    }
    if resolved.starts_with(canonical(&sources.tauri_data_dir)) {
        return Err(format!("Refusing to import into the Tauri data dir itself: {}", target.data_dir.display()));
    }
    Ok(())
}

/// The Tauri `dbx.db` with its `-wal` applied, opened in memory (`None`: not a
/// SQLite database). Tauri does not checkpoint on quit, so its `-wal` usually
/// holds recent changes. The originals are only read, and nothing holding
/// their plaintext secrets is written to disk (no temp copy, no `-shm`).
fn open_source_snapshot(source: &Path) -> Result<Option<Connection>, String> {
    let bytes = read_snapshot(source)?;
    if !bytes.starts_with(SQLITE_HEADER) {
        return Ok(None);
    }
    open_in_memory(&bytes).map(Some)
}

/// SHA-256 over the localStorage database and its `-wal`, if present.
fn sha256_of_store(db: &Path) -> Result<String, String> {
    let mut hasher = Sha256::new();
    hasher.update(fs::read(db).map_err(|error| format!("read {}: {error}", db.display()))?);
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    if let Ok(bytes) = fs::read(PathBuf::from(wal)) {
        hasher.update(bytes);
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn has_sqlite_header(path: &Path) -> Result<bool, String> {
    use std::io::Read;
    let mut header = [0u8; 16];
    let mut file = fs::File::open(path).map_err(|error| format!("open {}: {error}", path.display()))?;
    Ok(file.read_exact(&mut header).is_ok() && &header == SQLITE_HEADER)
}

fn has_table(conn: &Connection, table: &str) -> Result<bool, String> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)", [table], |row| {
        row.get(0)
    })
    .map_err(|error| error.to_string())
}

fn has_user_data(conn: &Connection) -> Result<bool, String> {
    for table in USER_DATA_TABLES {
        if has_table(conn, table)?
            && conn
                .query_row(&format!("SELECT EXISTS(SELECT 1 FROM {table} LIMIT 1)"), [], |row| row.get::<_, bool>(0))
                .map_err(|error| error.to_string())?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Read access to the target `dbx.db`: a real run sees its WAL; a dry run
/// opens it `immutable=1` so nothing (not even `-shm`) is written.
fn open_target_read(db: &Path, dry_run: bool) -> Result<Connection, String> {
    if dry_run {
        open_immutable(db)
    } else {
        Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|error| format!("open {} read-only: {error}", db.display()))
    }
}

/// A `.bak` must be as secret-free as the target: refuse to back up a target
/// that holds secrets (written by something other than this importer).
fn refuse_target_with_secrets(db: &Path, dry_run: bool) -> Result<(), String> {
    if !db.is_file() || !has_sqlite_header(db)? {
        return Ok(());
    }
    if !extract(&open_target_read(db, dry_run)?, false)?.is_empty() {
        return Err(format!(
            "{} holds plaintext secrets; refusing to back it up with --reseed. Move them to the Keychain first.",
            db.display()
        ));
    }
    Ok(())
}

/// Renames each existing `dbx.db*` file to `<name>.bak-<unix ms>[-<n>]`, one
/// shared suffix that no existing file uses.
fn back_up_db_files(data_dir: &Path) -> Result<(), String> {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis());
    let suffix = (0..)
        .map(|n| if n == 0 { format!(".bak-{stamp}") } else { format!(".bak-{stamp}-{n}") })
        .find(|suffix| DB_FILES.iter().all(|name| !data_dir.join(format!("{name}{suffix}")).exists()))
        .expect("an unused suffix");
    for name in DB_FILES {
        let path = data_dir.join(name);
        if path.exists() {
            let backup = data_dir.join(format!("{name}{suffix}"));
            fs::rename(&path, &backup).map_err(|error| format!("back up {}: {error}", path.display()))?;
            eprintln!("DBX_GPUI import: moved {} to {}", path.display(), backup.display());
        }
    }
    Ok(())
}

struct Seed {
    result: DataDbImportResult,
    /// The secret-free in-memory copy, when the result is `Imported`.
    memory: Option<Connection>,
    extracted: Option<Extracted>,
    /// The target `dbx.db*` exists but is empty or holds no user data.
    replace_target: bool,
}

impl Seed {
    fn skipped(result: DataDbImportResult) -> Seed {
        Seed { result, memory: None, extracted: None, replace_target: false }
    }
}

/// `maybe_import_user_data_db`'s decisions, with the copy made in memory. The
/// source is read with its `-wal` into memory (`open_source_snapshot`), never opened in place. `target_db` is
/// `None` when the target counts as absent (dry-run reseed).
fn seed_storage_db(tauri_data_dir: &Path, target_db: Option<&Path>, dry_run: bool) -> Result<Seed, String> {
    let source = tauri_data_dir.join(DB_FILE);
    if !source.is_file() {
        return Ok(Seed::skipped(DataDbImportResult::SkippedNoSource));
    }
    let Some(source) = open_source_snapshot(&source)? else {
        return Ok(Seed::skipped(DataDbImportResult::SkippedInvalidSource));
    };
    if !has_user_data(&source)? {
        return Ok(Seed::skipped(DataDbImportResult::SkippedSourceEmpty));
    }

    let mut replace_target = false;
    if let Some(db) = target_db.filter(|db| db.exists()) {
        let empty = fs::metadata(db).map_err(|error| error.to_string())?.len() == 0;
        if !empty {
            if !has_sqlite_header(db)? {
                return Ok(Seed::skipped(DataDbImportResult::SkippedInvalidTarget));
            }
            if has_user_data(&open_target_read(db, dry_run)?)? {
                return Ok(Seed::skipped(DataDbImportResult::SkippedTargetHasData));
            }
        }
        replace_target = true;
    }

    let (memory, extracted) = sanitized_copy(&source)?;
    Ok(Seed { result: DataDbImportResult::Imported, memory: Some(memory), extracted: Some(extracted), replace_target })
}

/// Writes the secret-free in-memory copy to `<data_dir>/dbx.db`.
fn write_seeded_db(memory: &Connection, data_dir: &Path, replace_target: bool) -> Result<(), String> {
    if replace_target {
        for name in DB_FILES {
            let path = data_dir.join(name);
            if path.exists() {
                fs::remove_file(&path).map_err(|error| format!("remove {}: {error}", path.display()))?;
            }
        }
    }
    fs::create_dir_all(data_dir).map_err(|error| format!("Failed to create data dir: {error}"))?;
    memory
        .backup(DatabaseName::Main, data_dir.join(DB_FILE), None)
        .map_err(|error| format!("Failed to write the imported dbx.db: {error}"))
}

/// Where converted keys go: the live target, or (dry run) nowhere, with the
/// "target already has data" checks answered from a read-only connection.
trait Target {
    fn put(&mut self, key: &str, value: Value) -> Result<(), String>;
    fn has_editor_settings(&mut self) -> Result<bool, String>;
    fn save_editor_settings(&mut self, map: Map<String, Value>) -> Result<(), String>;
    fn has_pinned_ids(&mut self) -> Result<bool, String>;
    fn save_pinned_ids(&mut self, ids: &[String]) -> Result<(), String>;
    fn has_editor_positions(&mut self) -> Result<bool, String>;
    fn save_editor_positions(&mut self, positions: Value) -> Result<(), String>;
}

struct LiveTarget<'a> {
    storage: &'a Storage,
    rt: &'a Runtime,
    store: &'a mut SettingsStore,
}

impl Target for LiveTarget<'_> {
    /// `set_raw` unless the row already holds `value`, so a re-run rewrites nothing.
    fn put(&mut self, key: &str, value: Value) -> Result<(), String> {
        let row = if key.starts_with(KEY_PREFIX) { key.to_string() } else { format!("{KEY_PREFIX}{key}") };
        let current = match self.store.raw(&row) {
            Some(current) => Some(current.clone()),
            None => self
                .rt
                .block_on(self.storage.load_state(&row))?
                .and_then(|(bytes, _)| serde_json::from_slice::<Value>(&bytes).ok()),
        };
        if current.as_ref() == Some(&value) {
            return Ok(());
        }
        self.store.set_raw(&row, value)
    }

    fn has_editor_settings(&mut self) -> Result<bool, String> {
        Ok(matches!(self.rt.block_on(self.storage.load_editor_settings())?, Some(Value::Object(_))))
    }

    /// Through `EditorSettingsView`, so default-only keys are not written.
    fn save_editor_settings(&mut self, map: Map<String, Value>) -> Result<(), String> {
        EditorSettingsView::from_stored(Some(&Value::Object(map)), Platform::current()).save(self.storage, self.rt)
    }

    fn has_pinned_ids(&mut self) -> Result<bool, String> {
        Ok(self.rt.block_on(self.storage.load_pinned_tree_node_ids())?.iter().any(|id| !id.is_empty()))
    }

    fn save_pinned_ids(&mut self, ids: &[String]) -> Result<(), String> {
        self.rt.block_on(self.storage.save_pinned_tree_node_ids(ids))
    }

    fn has_editor_positions(&mut self) -> Result<bool, String> {
        Ok(matches!(self.rt.block_on(self.storage.load_saved_sql_editor_positions())?, Some(Value::Array(_))))
    }

    fn save_editor_positions(&mut self, positions: Value) -> Result<(), String> {
        self.rt.block_on(self.storage.save_saved_sql_editor_positions(&positions))
    }
}

/// Dry run: reads mirror dbx-core's `load_*` row layout; writes do nothing.
struct DryTarget<'a> {
    conn: Option<&'a Connection>,
}

impl DryTarget<'_> {
    fn json_cell(&self, table: &str, sql: &str, key: &str) -> Result<Option<Value>, String> {
        let Some(conn) = self.conn else {
            return Ok(None);
        };
        if !has_table(conn, table)? {
            return Ok(None);
        }
        let text: Option<String> =
            conn.query_row(sql, [key], |row| row.get(0)).optional().map_err(|error| error.to_string())?;
        Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
    }

    fn app_state(&self, key: &str) -> Result<Option<Value>, String> {
        self.json_cell("app_state", "SELECT value_json FROM app_state WHERE key = ?1", key)
    }
}

impl Target for DryTarget<'_> {
    fn put(&mut self, _key: &str, _value: Value) -> Result<(), String> {
        Ok(())
    }

    fn has_editor_settings(&mut self) -> Result<bool, String> {
        Ok(matches!(self.app_state(APP_STATE_EDITOR_SETTINGS)?, Some(Value::Object(_))))
    }

    fn save_editor_settings(&mut self, _map: Map<String, Value>) -> Result<(), String> {
        Ok(())
    }

    fn has_pinned_ids(&mut self) -> Result<bool, String> {
        let settings =
            self.json_cell("app_settings", "SELECT settings_json FROM app_settings WHERE CAST(id AS TEXT) = ?1", "1")?;
        Ok(settings
            .as_ref()
            .and_then(|settings| settings.get(APP_SETTINGS_PINNED_IDS))
            .and_then(Value::as_array)
            .is_some_and(|ids| ids.iter().filter_map(Value::as_str).any(|id| !id.is_empty())))
    }

    fn save_pinned_ids(&mut self, _ids: &[String]) -> Result<(), String> {
        Ok(())
    }

    fn has_editor_positions(&mut self) -> Result<bool, String> {
        Ok(matches!(self.app_state(APP_STATE_SAVED_SQL_EDITOR_POSITIONS)?, Some(Value::Array(_))))
    }

    fn save_editor_positions(&mut self, _positions: Value) -> Result<(), String> {
        Ok(())
    }
}

type Items = BTreeMap<String, Result<String, String>>;

fn convert(items: &Items, target: &mut dyn Target) -> Result<BTreeMap<String, KeyOutcome>, String> {
    let mut editor = convert_editor_settings(items, target)?;
    let mut keys = BTreeMap::new();
    for (key, value) in items {
        let outcome = match spec_for(key).map(|spec| spec.disposition) {
            None => {
                eprintln!("DBX_GPUI import: unknown localStorage key {key:?}; not written");
                KeyOutcome::Unknown
            }
            Some(Disposition::Skip(reason)) => KeyOutcome::Skipped(reason),
            Some(Disposition::Legacy(
                LegacyTarget::EditorSettings | LegacyTarget::EditorFontSize | LegacyTarget::ExportBatchSizeFlag,
            )) => editor.remove(key.as_str()).unwrap_or(KeyOutcome::Skipped("not read")),
            Some(disposition) => match value {
                Err(reason) => KeyOutcome::Invalid { reason: reason.clone() },
                Ok(raw) => match disposition {
                    Disposition::Setting(kind) => match kind.parse_local_storage(raw) {
                        Normalized::Exact(value) => target
                            .put(key, value)
                            .map_or_else(|reason| KeyOutcome::Invalid { reason }, |()| KeyOutcome::Imported),
                        Normalized::Changed(value) => target.put(key, value.clone()).map_or_else(
                            |reason| KeyOutcome::Invalid { reason },
                            |()| KeyOutcome::Normalized { from: raw.clone(), to: value },
                        ),
                        Normalized::Invalid(reason) => KeyOutcome::Invalid { reason },
                    },
                    Disposition::Legacy(LegacyTarget::PreserveRaw) => target
                        .put(&format!("{LEGACY_KEY_PREFIX}{key}"), Value::String(raw.clone()))
                        .map_or_else(|reason| KeyOutcome::Invalid { reason }, |()| KeyOutcome::PreservedRaw),
                    Disposition::Legacy(LegacyTarget::PinnedTreeNodes) => convert_pinned(raw, target)?,
                    Disposition::Legacy(LegacyTarget::SavedSqlEditorPositions) => {
                        convert_editor_positions(raw, target)?
                    }
                    // Matched by the arms above.
                    Disposition::Legacy(_) | Disposition::Skip(_) => KeyOutcome::Skipped("not handled"),
                },
            },
        };
        keys.insert(key.clone(), outcome);
    }
    Ok(keys)
}

/// Vue's `loadLegacyEditorSettings`, applied only when the target holds no
/// editor settings object (`initEditorSettings`).
fn convert_editor_settings(
    items: &Items,
    target: &mut dyn Target,
) -> Result<BTreeMap<&'static str, KeyOutcome>, String> {
    let mut out = BTreeMap::new();
    if items.contains_key(EXPORT_BATCH_SIZE_FLAG_KEY) {
        out.insert(EXPORT_BATCH_SIZE_FLAG_KEY, KeyOutcome::Skipped("migration flag, read with dbx-editor-settings"));
    }
    let settings = items.get(EDITOR_SETTINGS_KEY);
    let font_size = items.get(OLD_FONT_SIZE_KEY);
    if settings.is_none() && font_size.is_none() {
        return Ok(out);
    }
    let target_has_data = target.has_editor_settings()?;

    // `if (raw)`: an empty string falls through to the old font size key.
    let used_settings = settings.filter(|value| value.as_ref().map_or(true, |raw| !raw.is_empty()));
    if let Some(value) = used_settings {
        if font_size.is_some() {
            out.insert(OLD_FONT_SIZE_KEY, KeyOutcome::Skipped("superseded by dbx-editor-settings"));
        }
        let outcome = if target_has_data {
            KeyOutcome::LegacySkippedTargetHasData
        } else {
            match legacy_editor_settings(value, items) {
                Ok(map) => {
                    target.save_editor_settings(map)?;
                    KeyOutcome::LegacyApplied
                }
                Err(reason) => KeyOutcome::Invalid { reason },
            }
        };
        out.insert(EDITOR_SETTINGS_KEY, outcome);
        return Ok(out);
    }

    if settings.is_some() {
        out.insert(EDITOR_SETTINGS_KEY, KeyOutcome::Skipped("empty value"));
    }
    if let Some(value) = font_size {
        let outcome = if target_has_data {
            KeyOutcome::LegacySkippedTargetHasData
        } else {
            match value {
                Err(reason) => KeyOutcome::Invalid { reason: reason.clone() },
                Ok(raw) if raw.is_empty() => KeyOutcome::Skipped("empty value"),
                Ok(raw) => match parse_int(raw) {
                    Some(size) => {
                        let mut map = Map::new();
                        map.insert("fontSize".into(), Value::from(size));
                        target.save_editor_settings(map)?;
                        KeyOutcome::LegacyApplied
                    }
                    None => KeyOutcome::Invalid { reason: format!("not an integer: {raw:?}") },
                },
            }
        };
        out.insert(OLD_FONT_SIZE_KEY, outcome);
    }
    Ok(out)
}

/// Parses `dbx-editor-settings` and applies the export batch size rule: a
/// stored 10000 (the old default) becomes the current default unless the
/// migration flag is `"1"`.
fn legacy_editor_settings(value: &Result<String, String>, items: &Items) -> Result<Map<String, Value>, String> {
    let raw = value.as_ref().map_err(Clone::clone)?;
    let parsed: Value = serde_json::from_str(raw).map_err(|error| format!("invalid JSON: {error}"))?;
    let Value::Object(mut map) = parsed else {
        return Err("not a JSON object".into());
    };
    let flagged = matches!(items.get(EXPORT_BATCH_SIZE_FLAG_KEY), Some(Ok(flag)) if flag == "1");
    let legacy_default = map.get("exportBatchSize").and_then(Value::as_f64) == Some(LEGACY_DEFAULT_EXPORT_BATCH_SIZE);
    if legacy_default && !flagged {
        if let Some(default) = editor_defaults().get("exportBatchSize") {
            map.insert("exportBatchSize".into(), default.clone());
        }
    }
    Ok(map)
}

/// JS `parseInt(text, 10)`; `None` for NaN.
fn parse_int(text: &str) -> Option<i64> {
    let trimmed = text.trim_start();
    let (negative, rest) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits = rest.find(|c: char| !c.is_ascii_digit()).map_or(rest, |end| &rest[..end]);
    let number: i64 = digits.parse().ok()?;
    Some(if negative { -number } else { number })
}

/// `connectionStore.ts` `loadPinnedTreeNodeOrder`: migrate only when the target
/// has no pinned ids; ids are strings, non-empty and de-duplicated in order.
fn convert_pinned(raw: &str, target: &mut dyn Target) -> Result<KeyOutcome, String> {
    if target.has_pinned_ids()? {
        return Ok(KeyOutcome::LegacySkippedTargetHasData);
    }
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(parsed) => parsed,
        Err(error) => return Ok(KeyOutcome::Invalid { reason: format!("invalid JSON: {error}") }),
    };
    let Value::Array(values) = parsed else {
        return Ok(KeyOutcome::Invalid { reason: "not a JSON array".into() });
    };
    let mut ids: Vec<String> = Vec::new();
    for id in values.iter().filter_map(Value::as_str) {
        if !id.is_empty() && !ids.iter().any(|seen| seen == id) {
            ids.push(id.to_string());
        }
    }
    if ids.is_empty() {
        return Ok(KeyOutcome::Skipped("no pinned ids"));
    }
    target.save_pinned_ids(&ids)?;
    Ok(KeyOutcome::LegacyApplied)
}

/// `savedSqlEditorPosition.ts` `initSavedSqlEditorPositions`: migrate only when
/// the target holds no positions array; keep the well-formed entries, newest
/// 200 first (`trimSavedPositions`).
fn convert_editor_positions(raw: &str, target: &mut dyn Target) -> Result<KeyOutcome, String> {
    if target.has_editor_positions()? {
        return Ok(KeyOutcome::LegacySkippedTargetHasData);
    }
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(parsed) => parsed,
        Err(error) => return Ok(KeyOutcome::Invalid { reason: format!("invalid JSON: {error}") }),
    };
    let Value::Array(values) = parsed else {
        return Ok(KeyOutcome::Invalid { reason: "not a JSON array".into() });
    };
    let mut positions: Vec<Value> = values.into_iter().filter(is_saved_position).collect();
    if positions.is_empty() {
        return Ok(KeyOutcome::Skipped("no well-formed positions"));
    }
    let updated_at = |item: &Value| item["updatedAt"].as_f64().unwrap_or(0.0);
    positions.sort_by(|a, b| updated_at(b).total_cmp(&updated_at(a)));
    positions.truncate(MAX_SAVED_SQL_EDITOR_POSITIONS);
    target.save_editor_positions(Value::Array(positions))?;
    Ok(KeyOutcome::LegacyApplied)
}

/// `normalizeSavedPositions`' filter.
fn is_saved_position(item: &Value) -> bool {
    let is = |path: &[&str], check: fn(&Value) -> bool| {
        path.iter().try_fold(item, |value, key| value.get(key)).is_some_and(check)
    };
    item.is_object()
        && is(&["savedSqlId"], Value::is_string)
        && is(&["selection", "anchor"], Value::is_number)
        && is(&["selection", "head"], Value::is_number)
        && is(&["anchor", "before"], Value::is_string)
        && is(&["anchor", "after"], Value::is_string)
        && is(&["anchor", "head"], Value::is_number)
        && is(&["anchor", "docLength"], Value::is_number)
        && is(&["updatedAt"], Value::is_number)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_int_matches_js() {
        assert_eq!(parse_int("17px"), Some(17));
        assert_eq!(parse_int("  -3.9"), Some(-3));
        assert_eq!(parse_int("+12"), Some(12));
        assert_eq!(parse_int("abc"), None);
        assert_eq!(parse_int(""), None);
    }

    #[test]
    fn saved_position_filter_matches_vue() {
        let good = json!({
            "savedSqlId": "s1", "selection": { "anchor": 1, "head": 2 },
            "anchor": { "before": "a", "after": "b", "head": 2, "docLength": 9 }, "updatedAt": 5
        });
        assert!(is_saved_position(&good));
        let mut bad = good.clone();
        bad["anchor"]["docLength"] = json!("9");
        assert!(!is_saved_position(&bad));
        assert!(!is_saved_position(&json!(null)));
    }

    #[test]
    fn canonical_resolves_the_nearest_existing_ancestor() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, root.path().join("link")).unwrap();
        let resolved = canonical(&root.path().join("link/a/b"));
        assert_eq!(resolved, fs::canonicalize(&real).unwrap().join("a/b"));
    }

    #[test]
    fn report_truncates_long_keys() {
        let long = "k".repeat(200);
        let mut keys = BTreeMap::new();
        keys.insert(long.clone(), KeyOutcome::Imported);
        keys.insert("é".repeat(70), KeyOutcome::Unknown);
        keys.insert("short".to_string(), KeyOutcome::PreservedRaw);
        let report = ImportReport {
            storage_db: None,
            local_storage_source: None,
            candidates: Vec::new(),
            keys,
            secrets: BTreeMap::new(),
            discarded_secrets: 0,
            dry_run: true,
        };
        let text = report.to_string();
        assert!(text.lines().all(|line| line.chars().count() <= 100), "{text}");
        let truncated = format!("{}…", "k".repeat(60));
        assert!(text.contains(&format!("{truncated}  imported")), "{text}");
        assert!(text.contains(&format!("{}…  UNKNOWN", "é".repeat(60))), "{text}");
        let offsets: Vec<usize> = text
            .lines()
            .filter(|l| {
                l.ends_with("OUTCOME") || l.contains("imported") || l.contains("UNKNOWN") || l.starts_with("short")
            })
            .filter(|l| !l.starts_with("secrets") && !l.contains("keys:"))
            .map(|l| {
                let marker = ["OUTCOME", "imported", "UNKNOWN", "preserved"].iter().find_map(|m| l.find(m)).unwrap();
                l[..marker].chars().count()
            })
            .collect();
        assert_eq!(offsets.len(), 4, "{text}");
        assert!(offsets.iter().all(|o| *o == 63), "{offsets:?}\n{text}");
        assert!(text.contains("short"));
    }
}
