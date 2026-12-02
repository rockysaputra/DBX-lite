//! SQL Library export (P3.8 Task 3): one file, one folder or the whole library, written to disk.
//!
//! | step | Vue |
//! |---|---|
//! | file name | `savedSqlExportFileName` (`lib/savedSql/savedSqlExport.ts:4-10`) |
//! | one file | `exportSingleFile` (`SqlLibraryPanel.vue:99-108`): load the SQL, the save panel (`savedSqlExport.ts:12-24`), toast |
//! | folder / library | `exportFolderContents` (`SqlLibraryPanel.vue:110-173`): the directory panel, the tree (child folders before files), toast |
//!
//! The plan and the writer are pure (no GPUI types); the two entry points drive the panels, the
//! content loads (one by one, as Vue) and the toasts. GPUI's panels take no file-type filters.
//!
//! Import (P3.8 Task 4): `importDirectoryIntoLibrary` (`SLP:198-252`) over the scan's tree
//! ([`collect_directory_import_files`]) and the target rule ([`saved_sql_import_target`]), driven by
//! [`import_directory`]. [`sync_entries`] is the snapshot the sync directory writes (`SSS:576-609`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use dbx_app::saved_sql_sync::SavedSqlSyncEntry;
use dbx_app::sql_files::{ExternalSqlFileReadResult, SqlFileEntry};
use dbx_core::saved_sql::{SavedSqlFile, SavedSqlFolder, SavedSqlLibrary};
use gpui_kit::{App, Entity, PathPromptOptions};

use super::rules::{ensure_sql_extension, sort_files_by_order};
use super::store::{SaveFileRequest, SavedSqlError, SavedSqlStore};
use crate::i18n::{t, t_args};
use crate::panels::sql_files::model::{format_sql_file_size, ExternalFileTarget};
use crate::panels::sql_library::tree::unique_name;
use crate::services;
use crate::workspace::title_bar::Toast;

const EXPORTED_TOAST_MS: u64 = 2_000;
const FAILED_TOAST_MS: u64 = 5_000;

/// `String.prototype.trim` (also removes the BOM).
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `.replace(/[<>:"/\\|?*\p{Cc}]/gu, "_")`.
fn replace_unsafe(text: &str) -> String {
    text.chars()
        .map(
            |c| {
                if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                    '_'
                } else {
                    c
                }
            },
        )
        .collect()
}

/// `savedSqlExportFileName`: `.sql` appended, unsafe characters replaced, `untitled.sql` when empty.
pub fn saved_sql_export_file_name(name: &str) -> String {
    let cleaned = replace_unsafe(&ensure_sql_extension(name));
    let trimmed = js_trim(&cleaned);
    if trimmed.is_empty() {
        "untitled.sql".to_string()
    } else {
        trimmed.to_string()
    }
}

/// `sanitizeFileSystemSegment` (`SLP:75-77`): unsafe characters replaced, `untitled` when empty.
pub fn sanitize_file_system_segment(name: &str) -> String {
    let cleaned = replace_unsafe(name);
    let trimmed = js_trim(&cleaned);
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed.to_string()
    }
}

/// The directories and files an export writes. Every path is relative to the chosen directory;
/// `dirs` lists a parent before its children and `files` is in Vue's write order.
#[derive(Clone, Debug, PartialEq)]
pub struct LibraryExportPlan {
    pub root: String,
    pub dirs: Vec<PathBuf>,
    pub files: Vec<(PathBuf, String)>,
}

fn has_parent(folder: &SavedSqlFolder) -> bool {
    folder.parent_folder_id.as_deref().is_some_and(|parent| !parent.is_empty())
}

/// `writeFolder` (`SLP:133-145`): the child folders first (each recursively), then the files.
fn plan_folder(
    folders: &[SavedSqlFolder],
    files: &[SavedSqlFile],
    folder_id: &str,
    dir: &Path,
    seen: &mut HashSet<String>,
    plan: &mut LibraryExportPlan,
) {
    // A parent cycle would never end; Vue's tree cannot hold one.
    if !seen.insert(folder_id.to_string()) {
        return;
    }
    for child in folders.iter().filter(|item| item.parent_folder_id.as_deref() == Some(folder_id)) {
        let child_dir = dir.join(sanitize_file_system_segment(&child.name));
        plan.dirs.push(child_dir.clone());
        plan_folder(folders, files, &child.id, &child_dir, seen, plan);
    }
    for file in files.iter().filter(|item| item.folder_id.as_deref() == Some(folder_id)) {
        plan.files.push((dir.join(sanitize_file_system_segment(&ensure_sql_extension(&file.name))), file.id.clone()));
    }
}

/// `exportFolderContents`' tree. `folders` and `files` are in the store's order (`allFolders`,
/// `allFiles`); `folder: None` is Export Library. A folder id that is not listed plans nothing.
pub fn plan_library_export(
    folders: &[SavedSqlFolder],
    files: &[SavedSqlFile],
    folder: Option<&str>,
    root_label: &str,
    unfiled_label: &str,
) -> LibraryExportPlan {
    let mut plan = LibraryExportPlan { root: String::new(), dirs: Vec::new(), files: Vec::new() };
    let mut seen = HashSet::new();
    match folder {
        Some(id) => {
            let Some(folder) = folders.iter().find(|item| item.id == id) else { return plan };
            // `folder?.name || t("savedSql.rootFolder")`.
            let name = if folder.name.is_empty() { root_label } else { folder.name.as_str() };
            plan.root = sanitize_file_system_segment(name);
            let root = PathBuf::from(&plan.root);
            plan.dirs.push(root.clone());
            plan_folder(folders, files, id, &root, &mut seen, &mut plan);
        }
        None => {
            plan.root = sanitize_file_system_segment(root_label);
            let root = PathBuf::from(&plan.root);
            plan.dirs.push(root.clone());
            for top in folders.iter().filter(|item| !has_parent(item)) {
                let dir = root.join(sanitize_file_system_segment(&top.name));
                plan.dirs.push(dir.clone());
                plan_folder(folders, files, &top.id, &dir, &mut seen, &mut plan);
            }
            let unfiled: Vec<&SavedSqlFile> =
                files.iter().filter(|item| item.folder_id.as_deref().is_none_or(str::is_empty)).collect();
            if !unfiled.is_empty() {
                let dir = root.join(sanitize_file_system_segment(unfiled_label));
                plan.dirs.push(dir.clone());
                for file in unfiled {
                    plan.files.push((
                        dir.join(sanitize_file_system_segment(&ensure_sql_extension(&file.name))),
                        file.id.clone(),
                    ));
                }
            }
        }
    }
    plan
}

/// Blocking: `create_dir_all` for every directory, then each file (a later duplicate overwrites
/// an earlier one, as Vue's `writeTextFile`). A file without loaded content is skipped (Vue's
/// `if (!loadedFile) continue`).
pub fn write_library_export(
    target: &Path,
    plan: &LibraryExportPlan,
    contents: &HashMap<String, String>,
) -> Result<(), String> {
    for dir in &plan.dirs {
        std::fs::create_dir_all(target.join(dir)).map_err(|error| error.to_string())?;
    }
    for (path, id) in &plan.files {
        let Some(sql) = contents.get(id) else { continue };
        std::fs::write(target.join(path), sql).map_err(|error| error.to_string())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Import and sync entries (P3.8 Task 4)
// ---------------------------------------------------------------------------------------------

/// `SavedSqlDirectoryImportFile` (`savedSqlDirectoryImport.ts:8-12`).
#[derive(Clone, Debug, PartialEq)]
pub struct DirectoryImportFile {
    pub name: String,
    pub path: String,
    pub folder_names: Vec<String>,
}

/// `collectSavedSqlDirectoryImportFiles` (`savedSqlDirectoryImport.ts:14-25`): the scan's tree flattened in
/// order, each file with the names of the directories above it.
pub fn collect_directory_import_files(entries: &[SqlFileEntry]) -> Vec<DirectoryImportFile> {
    fn walk(entries: &[SqlFileEntry], folder_names: &[String], files: &mut Vec<DirectoryImportFile>) {
        for entry in entries {
            if entry.is_dir {
                let mut nested = folder_names.to_vec();
                nested.push(entry.name.clone());
                walk(&entry.children, &nested, files);
            } else {
                files.push(DirectoryImportFile {
                    name: entry.name.clone(),
                    path: entry.path.clone(),
                    folder_names: folder_names.to_vec(),
                });
            }
        }
    }
    let mut files = Vec::new();
    walk(entries, &[], &mut files);
    files
}

/// `savedSqlImportTarget` (`savedSqlImportTarget.ts:4-12`): `folder_connection` is the target folder's connection
/// id, when importing into a folder. The folder's connection always wins; the source's database, catalog and
/// schema carry over only when the source belongs to that same connection.
pub fn saved_sql_import_target(source: &ExternalFileTarget, folder_connection: Option<&str>) -> ExternalFileTarget {
    let Some(folder_connection) = folder_connection else { return source.clone() };
    let same = source.connection_id == folder_connection;
    ExternalFileTarget {
        connection_id: folder_connection.to_string(),
        database: if same { source.database.clone() } else { String::new() },
        catalog: if same { source.catalog.clone() } else { None },
        schema: if same { source.schema.clone() } else { None },
    }
}

/// `syncEntries` (`SSS:576-609`) once every SQL is loaded: the files in `sortFilesByOrder`, each with its folder
/// path joined by `/` (`None` for an unfiled file; a folder id that no folder has gives an empty path, as Vue).
/// A file whose SQL is still unloaded is an error (the caller loads them first).
pub fn sync_entries(library: &SavedSqlLibrary) -> Result<Vec<SavedSqlSyncEntry>, String> {
    if let Some(file) = library.files.iter().find(|file| !file.sql_loaded) {
        return Err(format!("Saved SQL file '{}' could not be loaded for directory sync.", file.id));
    }
    let folder_path = |folder_id: &str| -> String {
        let mut parts: Vec<&str> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut current = library.folders.iter().find(|folder| folder.id == folder_id);
        while let Some(folder) = current {
            if !seen.insert(folder.id.as_str()) {
                break;
            }
            parts.insert(0, folder.name.as_str());
            current = folder
                .parent_folder_id
                .as_deref()
                .filter(|parent| !parent.is_empty())
                .and_then(|parent| library.folders.iter().find(|candidate| candidate.id == parent));
        }
        parts.join("/")
    };
    let mut files = library.files.clone();
    sort_files_by_order(&mut files);
    Ok(files
        .into_iter()
        .map(|file| SavedSqlSyncEntry {
            folder_name: file.folder_id.as_deref().filter(|id| !id.is_empty()).map(folder_path),
            file_name: file.name,
            sql: file.sql,
        })
        .collect())
}

// ---------------------------------------------------------------------------------------------
// Flows
// ---------------------------------------------------------------------------------------------

/// Where the save panel opens: Downloads, else the home directory (as the other export panels).
fn panel_directory() -> PathBuf {
    dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."))
}

fn toast_exported(cx: &mut App) {
    Toast::show(t(cx, "sqlLibrary.exported"), Duration::from_millis(EXPORTED_TOAST_MS), cx);
}

fn toast_failed(message: &str, cx: &mut App) {
    Toast::show(
        t_args(cx, "sqlLibrary.exportFailed", &[("message", message)]),
        Duration::from_millis(FAILED_TOAST_MS),
        cx,
    );
}

/// Runs `work` on the runtime's blocking pool.
async fn write_blocking(work: impl FnOnce() -> Result<(), String> + Send + 'static) -> Result<(), String> {
    let handle = services::runtime()?.spawn_blocking(work);
    handle.await.map_err(|error| error.to_string())?
}

/// `exportSingleFile` + `exportSavedSqlFileContent`: loads the SQL, asks for the path (default
/// [`saved_sql_export_file_name`]), writes it and toasts. A cancelled panel does nothing.
pub fn export_saved_sql_file(store: Entity<SavedSqlStore>, file_id: String, cx: &mut App) {
    cx.spawn(async move |cx| {
        let load = store.update(cx, |store, cx| store.ensure_content(&file_id, cx));
        let file = match load.await {
            Ok(file) => file,
            // `if (!loadedFile) return`.
            Err(SavedSqlError::NotFound) => return,
            Err(error) => {
                cx.update(|cx| toast_failed(&error.to_string(), cx));
                return;
            }
        };
        let default_name = saved_sql_export_file_name(&file.name);
        let receiver = cx.update(|cx| cx.prompt_for_new_path(&panel_directory(), Some(&default_name)));
        let path = match receiver.await {
            Ok(Ok(Some(path))) => path,
            Ok(Ok(None)) | Err(_) => return,
            Ok(Err(error)) => {
                cx.update(|cx| toast_failed(&error.to_string(), cx));
                return;
            }
        };
        let sql = file.sql;
        let written = write_blocking(move || std::fs::write(path, sql).map_err(|error| error.to_string())).await;
        cx.update(|cx| match written {
            Ok(()) => toast_exported(cx),
            Err(message) => toast_failed(&message, cx),
        });
    })
    .detach();
}

/// `exportFolderContents`: the directory panel (titled `sqlLibrary.exportFolder`, or
/// `sqlLibrary.exportLibrary` for `None`), the plan, every file's content, the write and the toast.
pub fn export_saved_sql_folder(store: Entity<SavedSqlStore>, folder_id: Option<String>, cx: &mut App) {
    let title = t(cx, if folder_id.is_some() { "sqlLibrary.exportFolder" } else { "sqlLibrary.exportLibrary" });
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(title),
    });
    cx.spawn(async move |cx| {
        let target = match receiver.await {
            Ok(Ok(Some(paths))) if paths.len() == 1 => paths.into_iter().next().unwrap_or_default(),
            Ok(Ok(_)) | Err(_) => return,
            Ok(Err(error)) => {
                cx.update(|cx| toast_failed(&error.to_string(), cx));
                return;
            }
        };
        // The library is read after the panel closes, as Vue's `savedSqlStore.allFolders`.
        let plan = cx.update(|cx| {
            let store = store.read(cx);
            plan_library_export(
                &store.all_folders(),
                &store.all_files(),
                folder_id.as_deref(),
                &t(cx, "savedSql.rootFolder"),
                &t(cx, "sqlLibrary.unfiled"),
            )
        });
        let mut contents: HashMap<String, String> = HashMap::new();
        for (_, id) in &plan.files {
            let load = store.update(cx, |store, cx| store.ensure_content(id, cx));
            match load.await {
                Ok(file) => {
                    contents.insert(id.clone(), file.sql);
                }
                Err(SavedSqlError::NotFound) => {}
                Err(error) => {
                    cx.update(|cx| toast_failed(&error.to_string(), cx));
                    return;
                }
            }
        }
        let written = write_blocking(move || write_library_export(&target, &plan, &contents)).await;
        cx.update(|cx| match written {
            Ok(()) => toast_exported(cx),
            Err(message) => toast_failed(&message, cx),
        });
    })
    .detach();
}

const IMPORT_NONE_TOAST_MS: u64 = 3_000;
const IMPORTED_TOAST_MS: u64 = 2_500;

enum ImportOutcome {
    Empty,
    Imported(usize),
}

/// A save error's text (`savedSqlErrorMessage`: the conflict is translated, others show their message).
fn save_error_message(error: &SavedSqlError, cx: &mut gpui_kit::AsyncApp) -> String {
    cx.update(|cx| {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        error.message(&translate)
    })
}

/// The body of `importDirectoryIntoLibrary` (`SLP:198-252`) after the directory panel: scan, then per file the
/// target, the folder chain, the content and the save, one after the other. The first failure stops the import
/// (files already saved stay, as Vue).
async fn run_import(
    store: &Entity<SavedSqlStore>,
    target_folder: Option<SavedSqlFolder>,
    resolve: &Rc<dyn Fn(&str, &App) -> ExternalFileTarget>,
    max_bytes: u64,
    directory: PathBuf,
    cx: &mut gpui_kit::AsyncApp,
) -> Result<ImportOutcome, String> {
    let scan = services::runtime()?.spawn(dbx_app::sql_files::list_sql_files_in_folder(directory, None));
    let entries = scan.await.map_err(|error| error.to_string())??;
    let files = collect_directory_import_files(&entries);
    if files.is_empty() {
        return Ok(ImportOutcome::Empty);
    }
    let root_id = target_folder.as_ref().map(|folder| folder.id.clone());
    let folder_connection = target_folder.as_ref().map(|folder| folder.connection_id.clone());
    // `folderConnectionId = targetFolder?.connectionId ?? ""`: root folders are created with "" (`SLP:226`).
    let folder_connection_id = folder_connection.clone().unwrap_or_default();
    // `folderCache` / `takenNamesByFolder`.
    let mut folder_cache: HashMap<(String, String), String> = HashMap::new();
    let mut taken_by_folder: HashMap<String, HashSet<String>> = HashMap::new();
    for file in &files {
        let source = cx.update(|cx| resolve(&file.path, cx));
        let import_target = saved_sql_import_target(&source, folder_connection.as_deref());
        // `resolveImportedFolder` (`SLP:183-196`).
        let mut parent = root_id.clone();
        for name in &file.folder_names {
            let key = (parent.clone().unwrap_or_default(), name.clone());
            let folder_id = match folder_cache.get(&key) {
                Some(id) => id.clone(),
                None => {
                    let found = store.update(cx, |store, _| {
                        store
                            .list_child_folders(&folder_connection_id, parent.as_deref())
                            .into_iter()
                            .find(|candidate| candidate.name == *name)
                            .map(|candidate| candidate.id)
                    });
                    let id = match found {
                        Some(id) => id,
                        None => {
                            let created = store
                                .update(cx, |store, cx| {
                                    store.create_folder(&folder_connection_id, parent.as_deref(), name, cx)
                                })
                                .await;
                            created.map_err(|error| save_error_message(&error, cx))?.id
                        }
                    };
                    folder_cache.insert(key, id.clone());
                    id
                }
            };
            parent = Some(folder_id);
        }
        let folder_id = parent;
        let folder_key = folder_id.clone().unwrap_or_default();
        if !taken_by_folder.contains_key(&folder_key) {
            let names = store.update(cx, |store, _| {
                let saved = match &folder_id {
                    Some(id) => store.files_in_folder(id),
                    None => store.files_without_folder(),
                };
                saved.into_iter().map(|saved| saved.name).collect::<HashSet<String>>()
            });
            taken_by_folder.insert(folder_key.clone(), names);
        }
        let read = services::runtime()?
            .spawn(dbx_app::sql_files::read_external_sql_file(PathBuf::from(&file.path), Some(max_bytes)));
        let content = match read.await.map_err(|error| error.to_string())?? {
            ExternalSqlFileReadResult::Content { content, .. } => content,
            // `ExternalSqlFileTooLargeError` through `externalSqlFileOpenErrorMessage`.
            ExternalSqlFileReadResult::TooLarge { size_bytes, max_size_bytes } => {
                return Err(cx.update(|cx| {
                    t_args(
                        cx,
                        "sqlFile.tooLargeForEditor",
                        &[
                            ("size", &format_sql_file_size(size_bytes)),
                            ("limit", &format_sql_file_size(max_size_bytes)),
                        ],
                    )
                    .to_string()
                }))
            }
        };
        let display_name = unique_name(&file.name, taken_by_folder.entry(folder_key).or_default());
        let request = SaveFileRequest {
            id: None,
            connection_id: import_target.connection_id,
            folder_id,
            name: display_name,
            database: import_target.database,
            catalog: import_target.catalog,
            schema: None,
            sql: content,
        };
        let saved = store.update(cx, |store, cx| store.save_file(request, cx)).await;
        saved.map_err(|error| save_error_message(&error, cx))?;
    }
    Ok(ImportOutcome::Imported(files.len()))
}

/// `importDirectoryIntoLibrary(targetFolder)` (`SLP:198-252`): the directory panel (titled
/// `sqlLibrary.importDirectory`), the import and the toast. `target_folder` is the folder id for Import Into
/// Folder, `None` for the library root. `resolve` is `Workspace::resolve_external_target` and `max_bytes`
/// `external_max_bytes`. A cancelled panel does nothing.
pub fn import_directory(
    store: Entity<SavedSqlStore>,
    target_folder: Option<String>,
    resolve: Rc<dyn Fn(&str, &App) -> ExternalFileTarget>,
    max_bytes: u64,
    cx: &mut App,
) {
    let folder = match target_folder {
        Some(id) => match store.read(cx).folder(&id).cloned() {
            Some(folder) => Some(folder),
            // The folder is gone: nothing to import into.
            None => return,
        },
        None => None,
    };
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(t(cx, "sqlLibrary.importDirectory")),
    });
    cx.spawn(async move |cx| {
        let directory = match receiver.await {
            Ok(Ok(Some(paths))) if paths.len() == 1 => paths.into_iter().next().unwrap_or_default(),
            Ok(Ok(_)) | Err(_) => return,
            Ok(Err(error)) => {
                cx.update(|cx| toast_import_failed(&error.to_string(), cx));
                return;
            }
        };
        let outcome = run_import(&store, folder, &resolve, max_bytes, directory, cx).await;
        cx.update(|cx| match outcome {
            Ok(ImportOutcome::Empty) => {
                Toast::show(t(cx, "sqlLibrary.importNone"), Duration::from_millis(IMPORT_NONE_TOAST_MS), cx)
            }
            Ok(ImportOutcome::Imported(count)) => Toast::show(
                t_args(cx, "sqlLibrary.imported", &[("count", &count.to_string())]),
                Duration::from_millis(IMPORTED_TOAST_MS),
                cx,
            ),
            Err(message) => toast_import_failed(&message, cx),
        });
    })
    .detach();
}

fn toast_import_failed(message: &str, cx: &mut App) {
    Toast::show(
        t_args(cx, "sqlLibrary.importFailed", &[("message", message)]),
        Duration::from_millis(FAILED_TOAST_MS),
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{Task, TestAppContext, VisualTestContext};

    use crate::saved_sql::store::SaveFileRequest;
    use crate::workspace::tests::setup;

    fn folder(id: &str, parent: Option<&str>, name: &str) -> SavedSqlFolder {
        SavedSqlFolder {
            id: id.into(),
            connection_id: "c".into(),
            parent_folder_id: parent.map(str::to_string),
            name: name.into(),
            order_index: 0,
            created_at: "t".into(),
            updated_at: "t".into(),
        }
    }

    fn file(id: &str, folder_id: Option<&str>, name: &str) -> SavedSqlFile {
        SavedSqlFile {
            id: id.into(),
            connection_id: "c".into(),
            folder_id: folder_id.map(str::to_string),
            name: name.into(),
            database: "d".into(),
            catalog: None,
            schema: None,
            sql: String::new(),
            sql_loaded: true,
            order_index: 0,
            open_count: 0,
            opened_at: None,
            created_at: "t".into(),
            updated_at: "t".into(),
        }
    }

    /// `savedSqlFileName.spec.ts`: `ensureSqlExtension` keeps an existing extension in any case.
    #[test]
    fn saved_sql_file_name_spec_cases() {
        assert_eq!(saved_sql_export_file_name("report"), "report.sql");
        assert_eq!(saved_sql_export_file_name("report.SQL"), "report.SQL");
    }

    #[test]
    fn export_file_name_sanitizes() {
        assert_eq!(saved_sql_export_file_name("a/b:c"), "a_b_c.sql");
        assert_eq!(saved_sql_export_file_name("   "), "untitled.sql");
    }

    #[test]
    fn segment_sanitizer_replaces_controls_and_falls_back() {
        assert_eq!(sanitize_file_system_segment("\u{7}x"), "_x");
        assert_eq!(sanitize_file_system_segment(""), "untitled");
        assert_eq!(sanitize_file_system_segment("  a<b  "), "a_b");
    }

    #[test]
    fn library_plan_roots_folders_and_unfiled() {
        let folders = [folder("r", None, "Reports")];
        let files = [file("1", Some("r"), "daily"), file("2", None, "a.sql")];
        let plan = plan_library_export(&folders, &files, None, "SQL Library", "Unfiled");
        assert_eq!(plan.root, "SQL Library");
        assert_eq!(
            plan.dirs,
            [PathBuf::from("SQL Library"), PathBuf::from("SQL Library/Reports"), PathBuf::from("SQL Library/Unfiled")]
        );
        assert_eq!(
            plan.files,
            [
                (PathBuf::from("SQL Library/Reports/daily.sql"), "1".to_string()),
                (PathBuf::from("SQL Library/Unfiled/a.sql"), "2".to_string())
            ]
        );
    }

    #[test]
    fn unfiled_dir_only_with_unfiled_files() {
        let folders = [folder("r", None, "Reports")];
        let files = [file("1", Some("r"), "daily")];
        let plan = plan_library_export(&folders, &files, None, "SQL Library", "Unfiled");
        assert!(!plan.dirs.contains(&PathBuf::from("SQL Library/Unfiled")));
        // An empty library still gets its root directory.
        let empty = plan_library_export(&[], &[], None, "SQL Library", "Unfiled");
        assert_eq!((empty.dirs, empty.files), (vec![PathBuf::from("SQL Library")], vec![]));
    }

    #[test]
    fn folder_plan_nests_children_and_adds_extension() {
        let folders = [folder("r", None, "Reports"), folder("y", Some("r"), "2026"), folder("o", None, "Other")];
        let files = [file("1", Some("y"), "q1"), file("2", Some("r"), "top.sql"), file("3", Some("o"), "no")];
        let plan = plan_library_export(&folders, &files, Some("r"), "SQL Library", "Unfiled");
        assert_eq!(plan.root, "Reports");
        assert_eq!(plan.dirs, [PathBuf::from("Reports"), PathBuf::from("Reports/2026")]);
        // Child folders are written before the folder's own files.
        assert_eq!(
            plan.files,
            [
                (PathBuf::from("Reports/2026/q1.sql"), "1".to_string()),
                (PathBuf::from("Reports/top.sql"), "2".to_string())
            ]
        );
        assert_eq!(plan_library_export(&folders, &files, Some("gone"), "L", "U").dirs, Vec::<PathBuf>::new());
    }

    #[test]
    fn writer_creates_tree_in_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let folders = [folder("r", None, "Reports")];
        let files = [file("1", Some("r"), "daily"), file("2", None, "a"), file("3", None, "missing")];
        let plan = plan_library_export(&folders, &files, None, "SQL Library", "Unfiled");
        let contents: HashMap<String, String> =
            [("1".to_string(), "select 1".to_string()), ("2".to_string(), "select 2".to_string())].into();
        write_library_export(dir.path(), &plan, &contents).unwrap();
        let read = |path: &str| std::fs::read_to_string(dir.path().join(path)).unwrap();
        assert_eq!(read("SQL Library/Reports/daily.sql"), "select 1");
        assert_eq!(read("SQL Library/Unfiled/a.sql"), "select 2");
        assert!(!dir.path().join("SQL Library/Unfiled/missing.sql").exists(), "no content, no file");
    }

    fn settle(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        for _ in 0..800 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out");
    }

    fn run<T: 'static>(cx: &mut VisualTestContext, task: Task<T>) -> T {
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |_| {
                *out.borrow_mut() = Some(task.await);
            })
            .detach()
        });
        settle(cx, |_| slot.borrow().is_some());
        let result = slot.borrow_mut().take().expect("task result");
        result
    }

    fn toast_text(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
    }

    fn saved(cx: &mut VisualTestContext, store: &Entity<SavedSqlStore>, name: &str, sql: &str) -> String {
        let request = SaveFileRequest {
            id: None,
            connection_id: "c1".into(),
            folder_id: None,
            name: name.into(),
            database: "main".into(),
            catalog: None,
            schema: None,
            sql: sql.into(),
        };
        let task = cx.update(|_, cx| store.update(cx, |store, cx| store.save_file(request, cx)));
        run(cx, task).expect("saved").id
    }

    #[gpui_kit::test]
    fn cancelled_save_panel_writes_nothing_and_shows_no_toast(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
        let id = saved(&mut cx, &store, "report", "select 1");
        cx.update(|_, cx| export_saved_sql_file(store.clone(), id, cx));
        settle(&mut cx, |cx| cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert_eq!(toast_text(&mut cx), None);
        assert!(!dir.path().join("report.sql").exists());
    }

    #[gpui_kit::test]
    fn save_panel_writes_the_sql_and_toasts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
        let id = saved(&mut cx, &store, "a/b", "select 1");
        cx.update(|_, cx| export_saved_sql_file(store.clone(), id, cx));
        settle(&mut cx, |cx| cx.did_prompt_for_new_path());
        let destination = dir.path().join("out.sql");
        let chosen = destination.clone();
        cx.simulate_new_path_selection(move |_| Some(chosen));
        let expected = cx.update(|_, cx| t(cx, "sqlLibrary.exported").to_string());
        settle(&mut cx, |cx| toast_text(cx).as_deref() == Some(expected.as_str()));
        assert_eq!(std::fs::read_to_string(&destination).unwrap(), "select 1");
    }

    #[gpui_kit::test]
    fn library_export_writes_the_chosen_directory(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
        saved(&mut cx, &store, "a", "select 1");
        let target = dir.path().join("out");
        std::fs::create_dir_all(&target).unwrap();
        cx.update(|_, cx| export_saved_sql_folder(store.clone(), None, cx));
        assert!(cx.did_prompt_for_paths());
        let chosen = target.clone();
        cx.simulate_path_prompt_response(move |options| {
            assert!(options.directories && !options.files && !options.multiple);
            Some(vec![chosen])
        });
        let expected = cx.update(|_, cx| t(cx, "sqlLibrary.exported").to_string());
        settle(&mut cx, |cx| toast_text(cx).as_deref() == Some(expected.as_str()));
        let root = cx.update(|_, cx| t(cx, "savedSql.rootFolder").to_string());
        let unfiled = cx.update(|_, cx| t(cx, "sqlLibrary.unfiled").to_string());
        assert_eq!(std::fs::read_to_string(target.join(root).join(unfiled).join("a.sql")).unwrap(), "select 1");
    }

    // ------------------------------------------------------------------ import (P3.8 Task 4)

    fn scan_entry(name: &str, path: &str, children: Option<Vec<SqlFileEntry>>) -> SqlFileEntry {
        SqlFileEntry {
            name: name.into(),
            path: path.into(),
            is_dir: children.is_some(),
            children: children.unwrap_or_default(),
        }
    }

    /// `savedSqlDirectoryImport.spec.ts`: nested directory paths are kept, file names are not flattened.
    #[test]
    fn collects_nested_files_with_folder_names() {
        let entries = [
            scan_entry(
                "database",
                "/scripts/database",
                Some(vec![scan_entry("daily.sql", "/scripts/database/daily.sql", None)]),
            ),
            scan_entry(
                "incidents",
                "/scripts/incidents",
                Some(vec![scan_entry(
                    "postgres",
                    "/scripts/incidents/postgres",
                    Some(vec![scan_entry("repair.sql", "/scripts/incidents/postgres/repair.sql", None)]),
                )]),
            ),
            scan_entry("root.sql", "/scripts/root.sql", None),
        ];
        let file = |name: &str, path: &str, folders: &[&str]| DirectoryImportFile {
            name: name.into(),
            path: path.into(),
            folder_names: folders.iter().map(|name| name.to_string()).collect(),
        };
        assert_eq!(
            collect_directory_import_files(&entries),
            [
                file("daily.sql", "/scripts/database/daily.sql", &["database"]),
                file("repair.sql", "/scripts/incidents/postgres/repair.sql", &["incidents", "postgres"]),
                file("root.sql", "/scripts/root.sql", &[]),
            ]
        );
    }

    fn target(connection: &str, database: &str, catalog: Option<&str>) -> ExternalFileTarget {
        ExternalFileTarget {
            connection_id: connection.into(),
            database: database.into(),
            catalog: catalog.map(str::to_string),
            schema: None,
        }
    }

    /// `savedSqlImportTarget.spec.ts`, case 1.
    #[test]
    fn import_target_inherits_root_source() {
        let source = target("conn-1", "sales", Some("hive"));
        assert_eq!(saved_sql_import_target(&source, None), source);
    }

    /// Case 2.
    #[test]
    fn import_target_keeps_unassociated_at_root() {
        assert_eq!(saved_sql_import_target(&target("", "", None), None), target("", "", None));
    }

    /// Case 3.
    #[test]
    fn import_target_inherits_matching_database() {
        let source = target("conn-1", "sales", Some("iceberg"));
        assert_eq!(saved_sql_import_target(&source, Some("conn-1")), source);
    }

    /// Case 4.
    #[test]
    fn import_target_drops_database_from_other_connection() {
        let source = target("conn-2", "analytics", None);
        assert_eq!(saved_sql_import_target(&source, Some("conn-1")), target("conn-1", "", None));
    }

    /// Case 5.
    #[test]
    fn import_target_uses_folder_for_unassociated() {
        assert_eq!(saved_sql_import_target(&target("", "", None), Some("conn-1")), target("conn-1", "", None));
    }

    fn ordered(mut item: SavedSqlFile, order: i64) -> SavedSqlFile {
        item.order_index = order;
        item
    }

    /// `SSS:576-609`: `sortFilesByOrder`, folder paths joined by `/`, `None` for an unfiled file.
    #[test]
    fn sync_entries_follow_order_and_folder_paths() {
        let library = SavedSqlLibrary {
            folders: vec![folder("r", None, "Reports"), folder("y", Some("r"), "2026")],
            files: vec![
                SavedSqlFile { sql: "select 3".into(), ..ordered(file("3", Some("y"), "late.sql"), 5) },
                SavedSqlFile { sql: "select 1".into(), ..ordered(file("1", None, "first.sql"), 0) },
                SavedSqlFile { sql: "select 2".into(), ..ordered(file("2", Some("r"), "mid.sql"), 2) },
            ],
        };
        let entries = sync_entries(&library).expect("entries");
        let shown: Vec<(Option<&str>, &str, &str)> = entries
            .iter()
            .map(|entry| (entry.folder_name.as_deref(), entry.file_name.as_str(), entry.sql.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (None, "first.sql", "select 1"),
                (Some("Reports"), "mid.sql", "select 2"),
                (Some("Reports/2026"), "late.sql", "select 3"),
            ]
        );
    }

    #[test]
    fn sync_entries_reject_unloaded_sql() {
        let library = SavedSqlLibrary {
            folders: vec![],
            files: vec![file("1", None, "a.sql"), SavedSqlFile { sql_loaded: false, ..file("2", None, "b.sql") }],
        };
        let error = sync_entries(&library).expect_err("an unloaded file is refused");
        assert_eq!(error, "Saved SQL file '2' could not be loaded for directory sync.");
    }

    fn unassociated_resolver() -> Rc<dyn Fn(&str, &App) -> ExternalFileTarget> {
        Rc::new(|_, _| ExternalFileTarget::unassociated())
    }

    fn run_import_prompt(cx: &mut VisualTestContext, source: &Path) {
        assert!(cx.did_prompt_for_paths(), "the directory panel opens");
        let chosen = source.to_path_buf();
        cx.simulate_path_prompt_response(move |options| {
            assert!(options.directories && !options.files && !options.multiple);
            Some(vec![chosen])
        });
    }

    fn wait_toast(cx: &mut VisualTestContext, expected: String) {
        settle(cx, |cx| toast_text(cx).as_deref() == Some(expected.as_str()));
    }

    fn names_in(cx: &mut VisualTestContext, store: &Entity<SavedSqlStore>) -> Vec<(Option<String>, String)> {
        let mut names: Vec<(Option<String>, String)> =
            cx.update(|_, cx| store.read(cx).all_files()).into_iter().map(|file| (file.folder_id, file.name)).collect();
        names.sort();
        names
    }

    #[gpui_kit::test]
    fn import_creates_missing_folders_once_and_dedupes_names(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
        saved(&mut cx, &store, "a.sql", "existing");
        let source = dir.path().join("scripts");
        std::fs::create_dir_all(source.join("daily")).unwrap();
        std::fs::write(source.join("daily").join("x.sql"), "select 1").unwrap();
        std::fs::write(source.join("daily").join("y.sql"), "select 2").unwrap();
        std::fs::write(source.join("a.sql"), "select 3").unwrap();
        cx.update(|_, cx| import_directory(store.clone(), None, unassociated_resolver(), 1 << 20, cx));
        run_import_prompt(&mut cx, &source);
        let expected = cx.update(|_, cx| t_args(cx, "sqlLibrary.imported", &[("count", "3")]).to_string());
        wait_toast(&mut cx, expected);
        let folders = cx.update(|_, cx| store.read(cx).all_folders());
        assert_eq!(folders.len(), 1, "two files in daily/ create one folder");
        let daily = &folders[0];
        // `SLP:226`: root folders are created with the connection id "".
        assert_eq!(
            (daily.name.as_str(), daily.connection_id.as_str(), daily.parent_folder_id.clone()),
            ("daily", "", None)
        );
        assert_eq!(
            names_in(&mut cx, &store),
            [
                (None, "a (2).sql".to_string()),
                (None, "a.sql".to_string()),
                (Some(daily.id.clone()), "x.sql".to_string()),
                (Some(daily.id.clone()), "y.sql".to_string()),
            ]
        );
    }

    #[gpui_kit::test]
    fn import_none_toasts_import_none(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
        let source = dir.path().join("empty");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("notes.txt"), "not sql").unwrap();
        cx.update(|_, cx| import_directory(store.clone(), None, unassociated_resolver(), 1 << 20, cx));
        run_import_prompt(&mut cx, &source);
        let expected = cx.update(|_, cx| t(cx, "sqlLibrary.importNone").to_string());
        wait_toast(&mut cx, expected);
        assert!(names_in(&mut cx, &store).is_empty());
    }

    #[gpui_kit::test]
    fn import_too_large_file_toasts_import_failed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
        let source = dir.path().join("big");
        std::fs::create_dir_all(&source).unwrap();
        // The limit is clamped to 1 MiB at least; the file is over it.
        let size = dbx_app::sql_files::MIN_EXTERNAL_SQL_EDITOR_FILE_BYTES + 1024;
        std::fs::write(source.join("big.sql"), vec![b'a'; size as usize]).unwrap();
        cx.update(|_, cx| import_directory(store.clone(), None, unassociated_resolver(), 1, cx));
        run_import_prompt(&mut cx, &source);
        let expected = cx.update(|_, cx| {
            let message = t_args(
                cx,
                "sqlFile.tooLargeForEditor",
                &[
                    ("size", &format_sql_file_size(size)),
                    ("limit", &format_sql_file_size(dbx_app::sql_files::MIN_EXTERNAL_SQL_EDITOR_FILE_BYTES)),
                ],
            );
            t_args(cx, "sqlLibrary.importFailed", &[("message", &message)]).to_string()
        });
        wait_toast(&mut cx, expected);
        assert!(names_in(&mut cx, &store).is_empty(), "nothing is saved");
    }

    #[gpui_kit::test]
    fn import_into_folder_pins_folder_connection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
        let created = cx.update(|_, cx| store.update(cx, |store, cx| store.create_folder("c1", None, "Mine", cx)));
        let target_folder = run(&mut cx, created).expect("folder");
        let source = dir.path().join("scripts");
        std::fs::create_dir_all(source.join("sub")).unwrap();
        std::fs::write(source.join("sub").join("q.sql"), "select 1").unwrap();
        // The remembered target belongs to another connection: its database is dropped (`SLP:215`).
        let resolve: Rc<dyn Fn(&str, &App) -> ExternalFileTarget> = Rc::new(|_, _| target("c2", "analytics", None));
        cx.update(|_, cx| import_directory(store.clone(), Some(target_folder.id.clone()), resolve, 1 << 20, cx));
        run_import_prompt(&mut cx, &source);
        let expected = cx.update(|_, cx| t_args(cx, "sqlLibrary.imported", &[("count", "1")]).to_string());
        wait_toast(&mut cx, expected);
        let (folders, files) = cx.update(|_, cx| (store.read(cx).all_folders(), store.read(cx).all_files()));
        // `sub/` is created under the target folder, on the target folder's connection.
        let sub = folders.iter().find(|folder| folder.name == "sub").expect("sub folder");
        assert_eq!(
            (sub.parent_folder_id.as_deref(), sub.connection_id.as_str()),
            (Some(target_folder.id.as_str()), "c1")
        );
        let imported = files.iter().find(|file| file.name == "q.sql").expect("imported file");
        assert_eq!(
            (imported.connection_id.as_str(), imported.database.as_str(), imported.folder_id.as_deref()),
            ("c1", "", Some(sub.id.as_str()))
        );
    }
}
