//! Tauri adapters for external SQL files. Reading, inspecting and writing live in
//! `dbx_app::sql_files` (shared with the GPUI app); this file keeps the command
//! wrappers, the native save dialog and the "open with" argument handling.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use dbx_app::sql_files::{
    ExternalSqlFileReadResult, ExternalSqlFileSaveResult, ExternalSqlFileStatus, ExternalSqlFileWriteResult,
};
use tauri_plugin_dialog::DialogExt;

#[tauri::command]
pub fn pending_open_sql_files(state: tauri::State<'_, ExternalSqlOpenState>) -> Vec<String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut paths = sql_file_paths_from_args(std::env::args().skip(1), &cwd);
    paths.extend(state.drain());
    dedupe_paths(paths)
}

#[tauri::command]
pub async fn read_external_sql_file(
    path: String,
    max_size_bytes: Option<u64>,
) -> Result<ExternalSqlFileReadResult, String> {
    dbx_app::sql_files::read_external_sql_file(PathBuf::from(path), max_size_bytes).await
}

#[tauri::command]
pub async fn inspect_external_sql_file(path: String) -> Result<ExternalSqlFileStatus, String> {
    dbx_app::sql_files::inspect_external_sql_file(PathBuf::from(path)).await
}

#[tauri::command]
pub async fn write_external_sql_file(
    path: String,
    content: String,
    expected_content_hash: Option<String>,
    expected_missing: bool,
) -> Result<ExternalSqlFileWriteResult, String> {
    dbx_app::sql_files::write_external_sql_file_checked(
        PathBuf::from(path),
        content,
        expected_content_hash,
        expected_missing,
    )
    .await
}

#[tauri::command]
pub async fn save_external_sql_file(
    window: tauri::Window,
    default_file_name: String,
    content: String,
    filter_extension: Option<String>,
) -> Result<Option<ExternalSqlFileSaveResult>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    // Non-SQL external tabs (custom-filtered text files) keep their own
    // extension when saving a copy; without a usable extension leave the
    // dialog unfiltered instead of forcing the SQL filter.
    let dialog = window.dialog().file().set_file_name(default_file_name);
    let dialog = match filter_extension.as_deref().map(str::trim).filter(|extension| !extension.is_empty()) {
        Some("sql") => dialog.add_filter("SQL", &["sql"]),
        Some(extension) => dialog.add_filter(extension.to_uppercase(), &[extension]),
        None => dialog,
    };
    dialog.save_file(move |file_path| {
        let _ = sender.send(file_path);
    });
    let path = receiver
        .await
        .map_err(|_| "SQL save dialog closed unexpectedly".to_string())?
        .map(|file_path| file_path.into_path().map_err(|error| format!("Failed to resolve SQL file path: {error}")))
        .transpose()?;

    // Keep the native dialog result as a PathBuf until after the write so
    // Windows Unicode paths do not cross an extra frontend IPC boundary.
    dbx_app::sql_files::save_external_sql_file_content(path, content).await
}

#[derive(Default)]
pub struct ExternalSqlOpenState {
    pending: Mutex<Vec<String>>,
}

impl ExternalSqlOpenState {
    pub fn push(&self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        if let Ok(mut pending) = self.pending.lock() {
            pending.extend(paths);
        }
    }

    fn drain(&self) -> Vec<String> {
        self.pending.lock().map(|mut pending| pending.drain(..).collect()).unwrap_or_default()
    }
}

pub fn sql_file_paths_from_args<I, S>(args: I, cwd: &Path) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter().filter_map(|arg| sql_file_path_from_arg(arg.as_ref(), cwd)).collect()
}

fn sql_file_path_from_arg(arg: &str, cwd: &Path) -> Option<String> {
    if arg.starts_with('-') {
        return None;
    }

    let path = PathBuf::from(arg);
    if !is_sql_file_path(&path) {
        return None;
    }

    let resolved = if path.is_absolute() { path } else { cwd.join(path) };
    Some(resolved.to_string_lossy().to_string())
}

pub fn is_sql_file_path(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()).map(|ext| ext.eq_ignore_ascii_case("sql")).unwrap_or(false)
}

fn dedupe_paths(paths: Vec<String>) -> Vec<String> {
    let mut unique = Vec::new();
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sql_file_args_case_insensitively() {
        let paths = sql_file_paths_from_args(["/tmp/a.sql", "--flag", "/tmp/b.SQL", "/tmp/c.txt"], Path::new("/work"));

        assert_eq!(paths, vec!["/tmp/a.sql", "/tmp/b.SQL"]);
    }

    #[test]
    fn resolves_relative_sql_file_args_against_cwd() {
        let paths = sql_file_paths_from_args(["queries/report.sql"], Path::new("/work"));

        assert_eq!(paths, vec!["/work/queries/report.sql"]);
    }

    #[test]
    fn drains_pending_sql_file_paths_once() {
        let state = ExternalSqlOpenState::default();
        state.push(vec!["/tmp/a.sql".to_string()]);

        assert_eq!(state.drain(), vec!["/tmp/a.sql"]);
        assert!(state.drain().is_empty());
    }
}
