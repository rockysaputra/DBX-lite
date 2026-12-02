//! SQL file folders and external SQL files: the logic behind the Tauri commands
//! `list_sql_files.rs` and `external_sql.rs`, moved here unchanged so the GPUI
//! SQL Files panel and the Tauri app share one implementation (Ruling R13).
//! Serde shapes are identical to the Tauri wire format.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use dbx_core::sql::decode_sql_file_bytes;
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

const MAX_SCAN_DEPTH: usize = 10;
pub const DEFAULT_FILE_FILTER: &str = "*.sql";

/// Directories that are never interesting for SQL file browsing but are huge
/// (often tens of thousands of entries), which makes a recursive scan take
/// long enough to freeze the UI. Skipped outright.
pub const PRUNED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".idea",
    ".vscode",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".gradle",
    ".m2",
    ".cache",
];

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SqlFileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub children: Vec<SqlFileEntry>,
}

pub fn validate_file_name(file_name: &str) -> Result<&str, String> {
    let file_name = file_name.trim();
    if file_name.is_empty() || file_name == "." || file_name == ".." || file_name.contains(['/', '\\']) {
        return Err("File name must not contain a path".to_string());
    }
    Ok(file_name)
}

pub fn validate_sql_file_name(file_name: &str) -> Result<&str, String> {
    let file_name = validate_file_name(file_name)?;
    if !file_name.to_ascii_lowercase().ends_with(".sql") || file_name.len() <= 4 {
        return Err("Only .sql files can be managed here".to_string());
    }
    Ok(file_name)
}

pub fn renamed_sql_file_display_path(file_path: &str, file_name: &str) -> Result<String, String> {
    #[cfg(windows)]
    let parent_end = file_path.rfind(['/', '\\']).map(|index| index + 1);
    #[cfg(not(windows))]
    let parent_end = file_path.rfind('/').map(|index| index + 1);

    Ok(parent_end.map_or_else(|| file_name.to_owned(), |index| format!("{}{}", &file_path[..index], file_name)))
}

fn canonical_directory(path: &Path, label: &str) -> Result<PathBuf, String> {
    let path = std::fs::canonicalize(path).map_err(|error| format!("Failed to resolve {label}: {error}"))?;
    if !path.is_dir() {
        return Err(format!("{label} is not a directory"));
    }
    Ok(path)
}

fn managed_directory(root_path: &str, directory_path: &str) -> Result<PathBuf, String> {
    let root = canonical_directory(Path::new(root_path), "SQL root folder")?;
    let directory = canonical_directory(Path::new(directory_path), "SQL folder")?;
    if !directory.starts_with(&root) {
        return Err("SQL folder is outside the opened root folder".to_string());
    }
    Ok(directory)
}

fn managed_file(root_path: &str, file_path: &str) -> Result<PathBuf, String> {
    let root = canonical_directory(Path::new(root_path), "SQL root folder")?;
    let file = std::fs::canonicalize(file_path).map_err(|error| format!("Failed to resolve file: {error}"))?;
    if !file.starts_with(&root) {
        return Err("File is outside the opened root folder".to_string());
    }
    if !file.is_file() {
        return Err("Only files can be managed here".to_string());
    }
    Ok(file)
}

fn is_pruned_dir(name: &str) -> bool {
    PRUNED_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d))
}

fn glob_to_regex(glob: &str) -> String {
    let mut pattern = String::from("(?i)^");
    for character in glob.chars() {
        match character {
            '*' => pattern.push_str(".*"),
            '?' => pattern.push('.'),
            _ => pattern.push_str(&regex::escape(&character.to_string())),
        }
    }
    pattern.push('$');
    pattern
}

pub fn is_glob_filter(file_filter: &str) -> bool {
    let characters: Vec<char> = file_filter.chars().collect();
    if !characters.contains(&'*') && !characters.contains(&'?') {
        return false;
    }
    for (index, character) in characters.iter().enumerate() {
        if matches!(character, '\\' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' | '+') {
            return false;
        }
        // A wildcard directly after `.` is a regex quantifier (`.*`, `.?`),
        // not a glob wildcard: `.*sql` must stay a regex while `*.sql` is a glob.
        if matches!(character, '*' | '?') && index > 0 && characters[index - 1] == '.' {
            return false;
        }
    }
    true
}

pub fn compile_file_filter(file_filter: &str) -> Result<Regex, String> {
    let file_filter = file_filter.trim();
    let pattern = if file_filter.is_empty() {
        glob_to_regex(DEFAULT_FILE_FILTER)
    } else if is_glob_filter(file_filter) {
        glob_to_regex(file_filter)
    } else {
        file_filter.to_string()
    };
    Regex::new(&pattern).map_err(|error| format!("Invalid file filter regular expression: {error}"))
}

pub fn scan_sql_files(
    dir: &Path,
    depth: usize,
    visited: &mut HashSet<String>,
    file_filter: &Regex,
) -> Vec<SqlFileEntry> {
    if depth > MAX_SCAN_DEPTH {
        return vec![];
    }

    // Canonicalize only the top-level folder once per scan to guard against
    // symlink loops; doing it for every subdir doubled the stat cost.
    let canonical = std::fs::canonicalize(dir).ok();
    if let Some(ref c) = canonical {
        let c_str = c.to_string_lossy().to_string();
        if !visited.insert(c_str) {
            return vec![];
        }
    }

    let mut entries = Vec::new();
    let dir_entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return entries,
    };

    for entry in dir_entries.flatten() {
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        let path = entry.path();
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name.to_string(),
            None => continue,
        };

        if file_type.is_dir() {
            if is_pruned_dir(&name) {
                continue;
            }
            let children = scan_sql_files(&path, depth + 1, visited, file_filter);
            if !children.is_empty() {
                entries.push(SqlFileEntry { name, path: path.to_string_lossy().to_string(), is_dir: true, children });
            }
        } else if file_type.is_file() && file_filter.is_match(&name) {
            entries.push(SqlFileEntry {
                name,
                path: path.to_string_lossy().to_string(),
                is_dir: false,
                children: vec![],
            });
        }
    }

    entries.sort_by(|a, b| {
        if a.is_dir != b.is_dir {
            b.is_dir.cmp(&a.is_dir)
        } else {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        }
    });

    entries
}

pub async fn list_sql_files_in_folder(folder: PathBuf, filter: Option<String>) -> Result<Vec<SqlFileEntry>, String> {
    let file_filter = compile_file_filter(filter.as_deref().unwrap_or(DEFAULT_FILE_FILTER))?;
    // Filesystem scanning is blocking work; keep it off the async threads so a
    // large folder walk does not freeze the caller.
    tokio::task::spawn_blocking(move || {
        if !folder.is_dir() {
            return Err(format!("Path is not a directory: {}", folder.to_string_lossy()));
        }
        let mut visited = HashSet::new();
        Ok(scan_sql_files(&folder, 0, &mut visited, &file_filter))
    })
    .await
    .map_err(|e| format!("Failed to scan folder: {e}"))?
}

pub async fn create_sql_file(root: String, dir: String, name: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let file_name = validate_sql_file_name(&name)?.to_owned();
        let directory = managed_directory(&root, &dir)?;
        let path = directory.join(&file_name);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| format!("Failed to create SQL file: {error}"))?;
        // Keep the path form used by the file tree. `canonicalize` returns a
        // Windows extended-length path, which is a different frontend identity.
        Ok(Path::new(&dir).join(file_name).to_string_lossy().into_owned())
    })
    .await
    .map_err(|error| format!("Failed to create SQL file: {error}"))?
}

pub async fn rename_sql_file(root: String, file: String, name: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let file_name = validate_file_name(&name)?.to_owned();
        let display_path = renamed_sql_file_display_path(&file, &file_name)?;
        let source = managed_file(&root, &file)?;
        let target =
            source.parent().ok_or_else(|| "Failed to resolve SQL file parent folder".to_string())?.join(&file_name);
        if target.exists() {
            let existing = std::fs::canonicalize(&target)
                .map_err(|error| format!("Failed to resolve SQL file target: {error}"))?;
            if existing != source {
                return Err("A SQL file with this name already exists".to_string());
            }
        }
        std::fs::rename(&source, &target).map_err(|error| format!("Failed to rename SQL file: {error}"))?;
        Ok(display_path)
    })
    .await
    .map_err(|error| format!("Failed to rename SQL file: {error}"))?
}

pub async fn delete_sql_file(root: String, file: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let file = managed_file(&root, &file)?;
        std::fs::remove_file(file).map_err(|error| format!("Failed to delete SQL file: {error}"))
    })
    .await
    .map_err(|error| format!("Failed to delete SQL file: {error}"))?
}

// ---------------------------------------------------------------------------
// External SQL files
// ---------------------------------------------------------------------------

pub const MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MIN_EXTERNAL_SQL_EDITOR_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES_LIMIT: u64 = 4096 * 1024 * 1024;

pub fn clamp_external_sql_editor_limit(max_size_bytes: Option<u64>) -> u64 {
    match max_size_bytes {
        Some(value) => value.clamp(MIN_EXTERNAL_SQL_EDITOR_FILE_BYTES, MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES_LIMIT),
        None => MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES,
    }
}

pub fn exceeds_external_sql_editor_limit(size_bytes: u64, max_size_bytes: u64) -> bool {
    size_bytes > max_size_bytes
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ExternalSqlFileReadResult {
    Content { content: String, version: ExternalSqlFileVersion },
    TooLarge { size_bytes: u64, max_size_bytes: u64 },
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExternalSqlFileVersion {
    pub size_bytes: u64,
    pub modified_ns: String,
    pub content_hash: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ExternalSqlFileStatus {
    Present { size_bytes: u64, modified_ns: String },
    Missing,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ExternalSqlFileWriteResult {
    Written { version: ExternalSqlFileVersion },
    Conflict { current_version: ExternalSqlFileVersion },
    Missing,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExternalSqlFileSaveResult {
    pub path: String,
    pub version: ExternalSqlFileVersion,
}

fn modified_ns(metadata: &std::fs::Metadata) -> String {
    metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
        .to_string()
}

pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn external_sql_file_version(metadata: &std::fs::Metadata, bytes: &[u8]) -> ExternalSqlFileVersion {
    ExternalSqlFileVersion {
        size_bytes: metadata.len(),
        modified_ns: modified_ns(metadata),
        content_hash: content_hash(bytes),
    }
}

/// `max_bytes` is clamped like the Tauri command (1 MiB..4096 MiB, default 64 MiB).
pub async fn read_external_sql_file(
    path: PathBuf,
    max_bytes: Option<u64>,
) -> Result<ExternalSqlFileReadResult, String> {
    read_limited(path, clamp_external_sql_editor_limit(max_bytes)).await
}

/// Same as [`read_external_sql_file`] with an explicit, unclamped limit (tests).
#[doc(hidden)]
pub async fn read_external_sql_file_with_limit(
    path: PathBuf,
    max_size_bytes: u64,
) -> Result<ExternalSqlFileReadResult, String> {
    read_limited(path, max_size_bytes).await
}

async fn read_limited(path: PathBuf, max_size_bytes: u64) -> Result<ExternalSqlFileReadResult, String> {
    let file = tokio::fs::File::open(&path).await.map_err(|e| format!("Failed to read SQL file: {e}"))?;
    let metadata = file.metadata().await.map_err(|e| format!("Failed to inspect SQL file: {e}"))?;
    if !metadata.is_file() {
        return Err("Only files can be opened this way".to_string());
    }
    if exceeds_external_sql_editor_limit(metadata.len(), max_size_bytes) {
        return Ok(ExternalSqlFileReadResult::TooLarge { size_bytes: metadata.len(), max_size_bytes });
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(max_size_bytes + 1).read_to_end(&mut bytes).await.map_err(|e| format!("Failed to read SQL file: {e}"))?;
    if exceeds_external_sql_editor_limit(bytes.len() as u64, max_size_bytes) {
        return Ok(ExternalSqlFileReadResult::TooLarge { size_bytes: bytes.len() as u64, max_size_bytes });
    }
    let version = external_sql_file_version(&metadata, &bytes);
    decode_sql_file_bytes(&bytes).map(|content| ExternalSqlFileReadResult::Content { content, version })
}

pub async fn inspect_external_sql_file(path: PathBuf) -> Result<ExternalSqlFileStatus, String> {
    match tokio::fs::metadata(&path).await {
        Ok(metadata) if metadata.is_file() => {
            Ok(ExternalSqlFileStatus::Present { size_bytes: metadata.len(), modified_ns: modified_ns(&metadata) })
        }
        Ok(_) => Err("Only files can be inspected this way".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ExternalSqlFileStatus::Missing),
        Err(error) => Err(format!("Failed to inspect SQL file: {error}")),
    }
}

async fn external_sql_file_version_async(path: &Path) -> Result<Option<ExternalSqlFileVersion>, String> {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Failed to read SQL file before saving: {error}")),
    };
    let metadata =
        file.metadata().await.map_err(|error| format!("Failed to inspect SQL file before saving: {error}"))?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read =
            file.read(&mut buffer).await.map_err(|error| format!("Failed to read SQL file before saving: {error}"))?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(Some(ExternalSqlFileVersion {
        size_bytes: metadata.len(),
        modified_ns: modified_ns(&metadata),
        content_hash: format!("{:x}", digest.finalize()),
    }))
}

async fn write_checked(
    path: PathBuf,
    content: String,
    expected_content_hash: Option<String>,
    expected_missing: bool,
    force: bool,
) -> Result<ExternalSqlFileWriteResult, String> {
    if !force {
        match external_sql_file_version_async(&path).await? {
            Some(current_version) => {
                if expected_missing
                    || expected_content_hash.as_deref().is_some_and(|expected| expected != current_version.content_hash)
                {
                    return Ok(ExternalSqlFileWriteResult::Conflict { current_version });
                }
            }
            None if expected_content_hash.is_some() => return Ok(ExternalSqlFileWriteResult::Missing),
            None => {}
        }
    }

    let hash = content_hash(content.as_bytes());
    tokio::fs::write(&path, content).await.map_err(|error| format!("Failed to save SQL file: {error}"))?;
    let metadata =
        tokio::fs::metadata(&path).await.map_err(|error| format!("Failed to inspect saved SQL file: {error}"))?;
    Ok(ExternalSqlFileWriteResult::Written {
        version: ExternalSqlFileVersion {
            size_bytes: metadata.len(),
            modified_ns: modified_ns(&metadata),
            content_hash: hash,
        },
    })
}

/// The Tauri `write_external_sql_file` command (never forced).
pub async fn write_external_sql_file_checked(
    path: PathBuf,
    content: String,
    expected_hash: Option<String>,
    expected_missing: bool,
) -> Result<ExternalSqlFileWriteResult, String> {
    write_checked(path, content, expected_hash, expected_missing, false).await
}

/// The Tauri `save_external_sql_file` command after the native dialog: an
/// unchecked write; `None` (dialog cancelled) writes nothing.
pub async fn save_external_sql_file_content(
    path: Option<PathBuf>,
    content: String,
) -> Result<Option<ExternalSqlFileSaveResult>, String> {
    let Some(path) = path else {
        return Ok(None);
    };
    let result = write_checked(path.clone(), content, None, false, true).await?;
    let ExternalSqlFileWriteResult::Written { version } = result else {
        return Err("Failed to save SQL file".to_string());
    };
    Ok(Some(ExternalSqlFileSaveResult { path: path.to_string_lossy().into_owned(), version }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(entries: &[SqlFileEntry], out: &mut Vec<String>) {
        for entry in entries {
            if entry.is_dir {
                names(&entry.children, out);
            } else {
                out.push(entry.name.clone());
            }
        }
    }

    fn scan(root: &Path, filter: &str) -> Vec<SqlFileEntry> {
        let mut visited = HashSet::new();
        scan_sql_files(root, 0, &mut visited, &compile_file_filter(filter).unwrap())
    }

    fn s(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn scan_prunes_and_orders() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in [".git", "node_modules", "target", ".idea", "Zeta", "alpha"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("a.sql"), "x").unwrap();
        }
        std::fs::write(root.join("B.sql"), "x").unwrap();
        std::fs::write(root.join("a.sql"), "x").unwrap();
        std::fs::create_dir_all(root.join("empty")).unwrap();
        let entries = scan(root, "*.sql");
        let order: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        // Directories first, then names case-insensitive; the empty and pruned directories are gone.
        assert_eq!(order, vec!["alpha", "Zeta", "a.sql", "B.sql"]);
    }

    #[test]
    fn depth_limit_10() {
        let tmp = tempfile::tempdir().unwrap();
        let mut dir = tmp.path().to_path_buf();
        for level in 0..13 {
            dir = dir.join(format!("d{level}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("f{level}.sql")), "x").unwrap();
        }
        let entries = scan(tmp.path(), "*.sql");
        let mut found = Vec::new();
        names(&entries, &mut found);
        found.sort();
        // Depth 0 is the root; directories at depth 11 and deeper are not entered.
        assert!(found.contains(&"f9.sql".to_string()));
        assert!(!found.contains(&"f11.sql".to_string()));
        assert!(!found.contains(&"f12.sql".to_string()));
    }

    #[test]
    fn glob_and_regex_filters() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["query.sql", "script.sh", "tool.py", "file1.sql", "file12.sql", "mysql-dump.txt"] {
            std::fs::write(tmp.path().join(name), "x").unwrap();
        }
        let list = |filter: &str| {
            let mut out = Vec::new();
            names(&scan(tmp.path(), filter), &mut out);
            out.sort();
            out
        };
        assert_eq!(list(r"\.(sql|sh|py)$"), vec!["file1.sql", "file12.sql", "query.sql", "script.sh", "tool.py"]);
        assert_eq!(list("*.SH"), vec!["script.sh"]);
        assert_eq!(list("file?.sql"), vec!["file1.sql"]);
        assert_eq!(list(".*sql"), vec!["file1.sql", "file12.sql", "mysql-dump.txt", "query.sql"]);
        assert!(is_glob_filter("*.sql") && !is_glob_filter(".*sql") && !is_glob_filter("sql"));
    }

    #[test]
    fn invalid_regex_errors() {
        let error = compile_file_filter("([").unwrap_err();
        assert!(error.starts_with("Invalid file filter regular expression"));
    }

    #[tokio::test]
    async fn create_appends_sql_and_confines_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(root.join("q")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let created = create_sql_file(s(&root), s(&root.join("q")), "draft.sql".into()).await.unwrap();
        assert_eq!(created, s(&root.join("q").join("draft.sql")));
        assert!(Path::new(&created).is_file());
        assert!(create_sql_file(s(&root), s(&root.join("q")), "draft.sql".into()).await.is_err());
        assert!(create_sql_file(s(&root), s(&root), "notes.txt".into()).await.is_err());
        assert!(create_sql_file(s(&root), s(&root), "a/b.sql".into()).await.is_err());
        let escaped = create_sql_file(s(&root), s(&outside), "x.sql".into()).await.unwrap_err();
        assert_eq!(escaped, "SQL folder is outside the opened root folder");
        assert!(!outside.join("x.sql").exists());
    }

    #[tokio::test]
    async fn rename_conflict_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("a.sql"), "1").unwrap();
        std::fs::write(root.join("b.sql"), "2").unwrap();
        let error = rename_sql_file(s(root), s(&root.join("a.sql")), "b.sql".into()).await.unwrap_err();
        assert_eq!(error, "A SQL file with this name already exists");
        let renamed = rename_sql_file(s(root), s(&root.join("a.sql")), "c.sql".into()).await.unwrap();
        assert_eq!(renamed, s(&root.join("c.sql")));
        assert!(!root.join("a.sql").exists());
        delete_sql_file(s(root), renamed.clone()).await.unwrap();
        assert!(!Path::new(&renamed).exists());
    }

    #[tokio::test]
    async fn read_too_large_reports_sizes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("big.sql");
        std::fs::write(&path, "select 1;").unwrap();
        let result = read_external_sql_file_with_limit(path.clone(), 4).await.unwrap();
        assert_eq!(result, ExternalSqlFileReadResult::TooLarge { size_bytes: 9, max_size_bytes: 4 });
        let ok = read_external_sql_file(path, None).await.unwrap();
        assert!(matches!(ok, ExternalSqlFileReadResult::Content { .. }));
        assert_eq!(clamp_external_sql_editor_limit(None), MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES);
        assert_eq!(clamp_external_sql_editor_limit(Some(0)), MIN_EXTERNAL_SQL_EDITOR_FILE_BYTES);
        assert_eq!(clamp_external_sql_editor_limit(Some(u64::MAX)), MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES_LIMIT);
        assert_eq!(
            serde_json::to_value(ExternalSqlFileReadResult::TooLarge { size_bytes: 100, max_size_bytes: 64 }).unwrap(),
            serde_json::json!({ "kind": "tooLarge", "sizeBytes": 100, "maxSizeBytes": 64 })
        );
    }

    #[tokio::test]
    async fn checked_write_conflict_and_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.sql");
        std::fs::write(&path, "select 2;").unwrap();
        let conflict =
            write_external_sql_file_checked(path.clone(), "select 3;".into(), Some(content_hash(b"select 1;")), false)
                .await
                .unwrap();
        assert!(matches!(conflict, ExternalSqlFileWriteResult::Conflict { .. }));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "select 2;");
        let ok =
            write_external_sql_file_checked(path.clone(), "select 3;".into(), Some(content_hash(b"select 2;")), false)
                .await
                .unwrap();
        assert!(matches!(ok, ExternalSqlFileWriteResult::Written { .. }));
        // expected-missing against an existing file is a conflict.
        let recreated_over = write_external_sql_file_checked(path.clone(), "x".into(), None, true).await.unwrap();
        assert!(matches!(recreated_over, ExternalSqlFileWriteResult::Conflict { .. }));
        std::fs::remove_file(&path).unwrap();
        let missing =
            write_external_sql_file_checked(path.clone(), "x".into(), Some(content_hash(b"y")), false).await.unwrap();
        assert_eq!(missing, ExternalSqlFileWriteResult::Missing);
        let recreated = write_external_sql_file_checked(path.clone(), "select 9;".into(), None, true).await.unwrap();
        assert!(matches!(recreated, ExternalSqlFileWriteResult::Written { .. }));
        assert!(matches!(
            inspect_external_sql_file(path.clone()).await.unwrap(),
            ExternalSqlFileStatus::Present { size_bytes: 9, .. }
        ));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(inspect_external_sql_file(path).await.unwrap(), ExternalSqlFileStatus::Missing);
    }

    #[tokio::test]
    async fn version_hash_is_sha256() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.sql");
        std::fs::write(&path, "abc").unwrap();
        let ExternalSqlFileReadResult::Content { content, version } =
            read_external_sql_file(path.clone(), None).await.unwrap()
        else {
            panic!("expected content");
        };
        assert_eq!(content, "abc");
        assert_eq!(version.size_bytes, 3);
        assert_eq!(version.content_hash, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let saved = save_external_sql_file_content(Some(path), "abc".into()).await.unwrap().unwrap();
        assert_eq!(saved.version.content_hash, version.content_hash);
        assert_eq!(save_external_sql_file_content(None, "x".into()).await.unwrap(), None);
    }

    // ---- ported from the Tauri command tests removed in the move (list_sql_files.rs, external_sql.rs)

    #[test]
    fn validates_single_sql_file_names() {
        assert_eq!(validate_sql_file_name("query.sql").unwrap(), "query.sql");
        assert!(validate_sql_file_name("query.txt").is_err());
        assert!(validate_sql_file_name("nested/query.sql").is_err());
        assert!(validate_sql_file_name("nested\\query.sql").is_err());
        assert_eq!(validate_file_name("script.py").unwrap(), "script.py");
        assert_eq!(renamed_sql_file_display_path("draft.sql", "report.sql").unwrap(), "report.sql");
    }

    #[tokio::test]
    async fn renames_and_deletes_filtered_text_files_within_the_opened_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let source = root.join("script.sh");
        std::fs::write(&source, "echo hello").unwrap();
        let renamed = rename_sql_file(s(root), s(&source), "script.py".to_string()).await.unwrap();
        assert!(Path::new(&renamed).is_file());
        delete_sql_file(s(root), renamed.clone()).await.unwrap();
        assert!(!Path::new(&renamed).exists());
    }

    #[tokio::test]
    async fn keeps_the_file_tree_path_representation_for_managed_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let nested = root.join("queries");
        let displayed_root = root.join(".");
        let displayed_directory = nested.join(".");
        std::fs::create_dir_all(&nested).unwrap();
        let created =
            create_sql_file(s(&displayed_root), s(&displayed_directory), "draft.sql".to_string()).await.unwrap();
        assert_eq!(created, displayed_directory.join("draft.sql").to_string_lossy());
        let renamed = rename_sql_file(s(&displayed_root), created, "report.sql".to_string()).await.unwrap();
        assert_eq!(renamed, displayed_directory.join("report.sql").to_string_lossy());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn renames_files_when_only_the_case_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let source = root.join("draft.sql");
        std::fs::write(&source, "SELECT 1;").unwrap();
        let renamed = rename_sql_file(s(root), s(&source), "DRAFT.sql".to_string()).await.unwrap();
        assert!(Path::new(&renamed).is_file());
        assert_eq!(Path::new(&renamed).file_name().unwrap(), "DRAFT.sql");
    }

    #[tokio::test]
    async fn reads_gbk_external_sql_file_content() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("gbk.sql");
        std::fs::write(&path, b"select '\xD6\xD0\xCE\xC4';").unwrap();
        let ExternalSqlFileReadResult::Content { content, version } = read_external_sql_file(path, None).await.unwrap()
        else {
            panic!("expected SQL file content");
        };
        assert_eq!(content, "select '中文';");
        // The hash is of the bytes on disk, not of the decoded text.
        assert_eq!(version.content_hash, content_hash(b"select '\xD6\xD0\xCE\xC4';"));
    }

    #[tokio::test]
    async fn reads_utf8_and_filtered_text_file_content() {
        let tmp = tempfile::tempdir().unwrap();
        let sql = tmp.path().join("a.sql");
        std::fs::write(&sql, "select 1;").unwrap();
        let ExternalSqlFileReadResult::Content { content, version } = read_external_sql_file(sql, None).await.unwrap()
        else {
            panic!("expected SQL file content");
        };
        assert_eq!(content, "select 1;");
        assert_eq!(version.size_bytes, 9);
        assert_eq!(version.content_hash, content_hash(b"select 1;"));
        let py = tmp.path().join("a.py");
        std::fs::write(&py, "print('hello')").unwrap();
        let ExternalSqlFileReadResult::Content { content, .. } = read_external_sql_file(py, None).await.unwrap() else {
            panic!("expected text file content");
        };
        assert_eq!(content, "print('hello')");
    }

    #[tokio::test]
    async fn rejects_oversized_external_sql_before_reading_content() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("big.sql");
        let file = std::fs::File::create(&path).unwrap();
        let size = MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES + 1;
        file.set_len(size).unwrap();
        let result = read_external_sql_file(path, None).await.unwrap();
        assert_eq!(
            result,
            ExternalSqlFileReadResult::TooLarge {
                size_bytes: size,
                max_size_bytes: MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES
            }
        );
        assert!(!exceeds_external_sql_editor_limit(
            MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES,
            MAX_EXTERNAL_SQL_EDITOR_FILE_BYTES
        ));
        assert_eq!(clamp_external_sql_editor_limit(Some(16 * 1024 * 1024)), 16 * 1024 * 1024);
    }

    #[tokio::test]
    async fn inspects_present_and_missing_external_text_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.sh");
        std::fs::write(&path, "echo test").unwrap();
        let present = inspect_external_sql_file(path.clone()).await.unwrap();
        assert!(matches!(present, ExternalSqlFileStatus::Present { size_bytes: 9, .. }));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(inspect_external_sql_file(path).await.unwrap(), ExternalSqlFileStatus::Missing);
    }

    #[tokio::test]
    async fn checked_write_does_not_overwrite_a_file_recreated_after_confirmation() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.sql");
        std::fs::write(&path, "select external;").unwrap();
        // The editor expected the file to be missing (the user confirmed re-creating it), but it is back.
        let result =
            write_external_sql_file_checked(path.clone(), "select editor;".to_string(), None, true).await.unwrap();
        assert!(matches!(result, ExternalSqlFileWriteResult::Conflict { .. }));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "select external;");
    }

    #[tokio::test]
    async fn saves_external_files_with_unicode_names_and_reports_failures() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("查询.sql");
        let saved = save_external_sql_file_content(Some(path.clone()), "select 3;".into()).await.unwrap().unwrap();
        assert_eq!(saved.path, path.to_string_lossy());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "select 3;");
        let missing_parent = tmp.path().join("nope").join("query.sql");
        let error = save_external_sql_file_content(Some(missing_parent), "select 6;".into()).await.unwrap_err();
        assert!(error.contains("Failed to save SQL file"));
    }
}
