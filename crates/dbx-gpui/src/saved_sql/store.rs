//! The SQL Library store: a port of `stores/savedSqlStore.ts` (`SSS`) over `Storage`.
//!
//! The entity holds the summary library (file rows without SQL text, `sql_loaded == false`) and
//! loads a file's SQL on demand ([`SavedSqlStore::ensure_content`], `ensureFileContent`). Every
//! mutation plans its result from the in-memory library (the pure `plan_*` functions), persists it
//! through `Storage` on `services::runtime()` and applies it when the write answered, like Vue's
//! `await api.save...; files.value = ...`. A name that another save is still writing is reserved
//! (`reserveFileName`), so two concurrent saves of the same name conflict.
//!
//! The library never holds secrets: rows carry a `connection_id` and SQL text only.

use std::collections::{HashMap, HashSet};
use std::future::Future;

use dbx_app::saved_sql_sync::SavedSqlSyncRequest;
use dbx_core::saved_sql::{SavedSqlFile, SavedSqlFolder, SavedSqlLibrary};
use dbx_core::storage::Storage;
use futures::future::BoxFuture;
use gpui_kit::{App, AsyncApp, BorrowAppContext as _, Context, EventEmitter, Task, WeakEntity};
use serde_json::Value;

use super::rules::{
    self, descendant_folder_ids, ensure_sql_extension, file_name_identity, name_key, name_scope_key,
    normalized_catalog, sort_files_by_order, sort_folders_by_order, tree_identity, SavedSqlTarget,
};
use super::sync::{default_runner, SyncFailure, SyncLoader, SyncQueue, SyncRunner, SyncStage};
use crate::panels::history::time::iso_from_ms;
use crate::services::{self, Services};

/// The raw legacy `dbx-saved-sql-library` row the importer preserved (`SSS:174-186`).
pub const LEGACY_LIBRARY_KEY: &str = "ui:legacy:dbx-saved-sql-library";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedSqlError {
    /// `SavedSqlNameConflictError`: `name` already exists in the folder.
    NameConflict {
        name: String,
    },
    NotFound,
    Storage(String),
}

impl SavedSqlError {
    /// `savedSqlErrorMessage` (`savedSqlErrors.ts`): the conflict is translated, other errors show
    /// their message.
    pub fn message(&self, translate: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
        match self {
            SavedSqlError::NameConflict { name } => translate("savedSql.nameConflict", &[("name", name)]),
            SavedSqlError::NotFound => "Saved SQL file not found".to_string(),
            SavedSqlError::Storage(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for SavedSqlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SavedSqlError::NameConflict { name } => write!(f, "SQL \"{name}\" already exists in this location."),
            SavedSqlError::NotFound => write!(f, "Saved SQL file not found"),
            SavedSqlError::Storage(message) => write!(f, "{message}"),
        }
    }
}

/// `SaveFileInput` (`SSS:21-30`).
#[derive(Clone)]
pub struct SaveFileRequest {
    pub id: Option<String>,
    pub connection_id: String,
    pub folder_id: Option<String>,
    pub name: String,
    pub database: String,
    pub catalog: Option<String>,
    pub schema: Option<String>,
    pub sql: String,
}

impl std::fmt::Debug for SaveFileRequest {
    /// Ids and the SQL length only: never the SQL text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SaveFileRequest")
            .field("id", &self.id)
            .field("connection_id", &self.connection_id)
            .field("folder_id", &self.folder_id)
            .field("name", &self.name)
            .field("sql_len", &self.sql.len())
            .finish()
    }
}

/// Where a dragged item lands relative to its target (`reorderFiles` / `reorderFolders`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropSide {
    Before,
    After,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedSqlStoreEvent {
    /// The library changed (a file, a folder, the order, the SQL of a loaded file).
    Changed,
    /// A file was written by a save; `Saved` drives the toolbar's feedback (Ruling R7).
    Saved { id: String, was_new: bool },
    /// `renameFile`: tabs linked to the file take the new name (`SSS:467-474`).
    Renamed { id: String, name: String },
    /// Files were deleted: their tabs close and their editor positions are forgotten (`SSS:537-545`).
    Deleted { ids: Vec<String> },
}

impl EventEmitter<SavedSqlStoreEvent> for SavedSqlStore {}

#[derive(Default)]
pub struct SavedSqlStore {
    library: SavedSqlLibrary,
    loaded: bool,
    /// Bumped by every change (`version`).
    generation: u64,
    /// Bumped when the sidebar's Queries rows change (`treeVersion`).
    tree_generation: u64,
    /// `pendingNamesByScope`: (scope key, name key) -> (owner file id, count).
    pending_names: HashMap<(String, String), (String, usize)>,
    /// `pendingFolderCreates`: a repeated create of the same folder joins the first.
    pending_folder_creates: HashSet<String>,
    /// Bumped per `load`; an older answer is dropped.
    load_generation: u64,
    /// `saved_sql_sync_dir` of the desktop settings, cached (R7).
    sync_dir: Option<String>,
    /// Bumped when `set_sync_dir` lands, so a `load` that started earlier keeps the newer value.
    sync_dir_epoch: u64,
    /// R6: one sync at a time.
    sync_queue: SyncQueue,
    /// `None`: the real writer. Tests put a gate here.
    sync_runner: Option<SyncRunner>,
    /// `None`: `Storage::load_saved_sql_files_for_sync`. Tests put a failing loader here.
    sync_loader: Option<SyncLoader>,
}

fn now_iso() -> String {
    iso_from_ms(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64))
}

fn storage_of(cx: &App) -> Result<Storage, SavedSqlError> {
    cx.try_global::<Services>()
        .map(|services| services.storage.clone())
        .ok_or_else(|| SavedSqlError::Storage("storage is not available".into()))
}

/// Runs `future` on the dbx-core runtime; the answer comes back to the foreground.
fn on_runtime<T: Send + 'static>(
    future: impl Future<Output = Result<T, String>> + Send + 'static,
) -> impl Future<Output = Result<T, SavedSqlError>> {
    let spawned = services::runtime().map(|runtime| runtime.spawn(future));
    async move {
        match spawned {
            Ok(task) => match task.await {
                Ok(result) => result.map_err(SavedSqlError::Storage),
                Err(error) => Err(SavedSqlError::Storage(format!("dbx-core task failed: {error}"))),
            },
            Err(error) => Err(SavedSqlError::Storage(error)),
        }
    }
}

/// One sync (`syncEntries` + `syncToLocalDirectory`, `SSS:576-630`): load the missing SQL, snapshot the entries,
/// hand them to the writer on the runtime. A failure carries the stage it stopped at and its text; only the
/// stage is ever logged (the text can hold file and folder names).
async fn sync_once(
    this: &WeakEntity<SavedSqlStore>,
    cx: &mut AsyncApp,
    target_dir: String,
    unloaded: bool,
    storage: Option<Storage>,
    loader: Option<SyncLoader>,
    runner: &SyncRunner,
) -> Result<(), SyncFailure> {
    let fail = |stage: SyncStage, message: String| SyncFailure { stage, message };
    if unloaded {
        let load: BoxFuture<'static, Result<Vec<SavedSqlFile>, String>> = match (loader, storage) {
            (Some(loader), _) => loader(),
            (None, Some(storage)) => Box::pin(async move { storage.load_saved_sql_files_for_sync().await }),
            (None, None) => return Err(fail(SyncStage::Load, "storage is not available".into())),
        };
        let loaded = on_runtime(load).await.map_err(|error| fail(SyncStage::Load, error.to_string()))?;
        this.update(cx, |this, cx| this.apply_synced_content(loaded, cx))
            .map_err(|error| fail(SyncStage::Load, error.to_string()))?;
    }
    let entries = this
        .update(cx, |this, _| super::library_io::sync_entries(&this.library))
        .map_err(|error| fail(SyncStage::Snapshot, error.to_string()))?
        .map_err(|error| fail(SyncStage::Snapshot, error))?;
    let write = runner(SavedSqlSyncRequest { target_dir, entries });
    on_runtime(write).await.map_err(|error| fail(SyncStage::Write, error.to_string()))
}

// ---------------------------------------------------------------------------------------------
// Pure planning (the bodies of `SSS` actions, without the persistence)
// ---------------------------------------------------------------------------------------------

fn max_order<'a>(orders: impl Iterator<Item = &'a i64>) -> i64 {
    orders.copied().max().unwrap_or(-1)
}

/// `saveFile`'s candidate row (`SSS:319-352`). An existing file keeps its id, order, usage and
/// creation time; the SQL, name, target and folder are replaced.
pub fn plan_save(
    library: &SavedSqlLibrary,
    request: &SaveFileRequest,
    now: &str,
    new_id: impl FnOnce() -> String,
) -> SavedSqlFile {
    let catalog = normalized_catalog(request.catalog.as_deref());
    let folder_id = request.folder_id.clone().filter(|id| !id.is_empty());
    let existing = request.id.as_deref().and_then(|id| library.files.iter().find(|file| file.id == id));
    match existing {
        Some(existing) => SavedSqlFile {
            folder_id,
            name: request.name.clone(),
            database: request.database.clone(),
            schema: request.schema.clone(),
            sql: request.sql.clone(),
            sql_loaded: true,
            connection_id: request.connection_id.clone(),
            catalog,
            updated_at: now.to_string(),
            ..existing.clone()
        },
        None => SavedSqlFile {
            id: new_id(),
            connection_id: request.connection_id.clone(),
            catalog,
            order_index: max_order(
                library
                    .files
                    .iter()
                    .filter(|file| {
                        file.connection_id == request.connection_id
                            && file.folder_id.as_deref().unwrap_or("") == folder_id.as_deref().unwrap_or("")
                    })
                    .map(|file| &file.order_index),
            ) + 1,
            folder_id,
            name: request.name.clone(),
            database: request.database.clone(),
            schema: request.schema.clone(),
            sql: request.sql.clone(),
            sql_loaded: true,
            open_count: 0,
            opened_at: None,
            created_at: now.to_string(),
            updated_at: now.to_string(),
        },
    }
}

fn reindex_files(files: Vec<SavedSqlFile>, folder_id: Option<&str>, now: &str) -> Vec<SavedSqlFile> {
    files
        .into_iter()
        .enumerate()
        .map(|(index, mut file)| {
            file.folder_id = folder_id.map(str::to_string);
            file.order_index = index as i64;
            file.updated_at = now.to_string();
            file
        })
        .collect()
}

fn reindex_folders(folders: Vec<SavedSqlFolder>, now: &str) -> Vec<SavedSqlFolder> {
    folders
        .into_iter()
        .enumerate()
        .map(|(index, mut folder)| {
            folder.order_index = index as i64;
            folder.updated_at = now.to_string();
            folder
        })
        .collect()
}

fn files_in_group(library: &SavedSqlLibrary, folder_id: Option<&str>, skip: &HashSet<String>) -> Vec<SavedSqlFile> {
    let mut group: Vec<SavedSqlFile> = library
        .files
        .iter()
        .filter(|file| file.folder_id.as_deref().unwrap_or("") == folder_id.unwrap_or("") && !skip.contains(&file.id))
        .cloned()
        .collect();
    sort_files_by_order(&mut group);
    group
}

fn folders_in_group(library: &SavedSqlLibrary, parent: Option<&str>, skip: &str) -> Vec<SavedSqlFolder> {
    let mut group: Vec<SavedSqlFolder> = library
        .folders
        .iter()
        .filter(|folder| folder.id != skip && folder.parent_folder_id.as_deref().unwrap_or("") == parent.unwrap_or(""))
        .cloned()
        .collect();
    sort_folders_by_order(&mut group);
    group
}

/// `moveFilesToFolder` / `moveFileToFolder` (`SSS:696-760`): the moved files go last in the target
/// folder; every touched folder is re-indexed on its own. Returns the rows to write.
pub fn plan_move_files(
    library: &SavedSqlLibrary,
    ids: &[String],
    folder_id: Option<&str>,
    now: &str,
) -> Vec<SavedSqlFile> {
    let target = folder_id.filter(|id| !id.is_empty());
    let mut unique: Vec<&String> = Vec::new();
    for id in ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    let moving: Vec<&SavedSqlFile> = unique
        .iter()
        .filter_map(|id| library.files.iter().find(|file| &file.id == *id))
        .filter(|file| file.folder_id.as_deref().filter(|f| !f.is_empty()) != target)
        .collect();
    if moving.is_empty() {
        return Vec::new();
    }
    let move_ids: HashSet<String> = moving.iter().map(|file| file.id.clone()).collect();
    let mut affected: Vec<Option<String>> = Vec::new();
    for file in &moving {
        let group = file.folder_id.clone().filter(|f| !f.is_empty());
        if !affected.contains(&group) {
            affected.push(group);
        }
    }
    let target_owned = target.map(str::to_string);
    if !affected.contains(&target_owned) {
        affected.push(target_owned.clone());
    }
    affected
        .into_iter()
        .flat_map(|group| {
            let mut next = files_in_group(library, group.as_deref(), &move_ids);
            if group == target_owned {
                next.extend(moving.iter().map(|file| (*file).clone()));
            }
            reindex_files(next, group.as_deref(), now)
        })
        .collect()
}

/// `reorderFiles` (`SSS:762-790`): the dragged file lands before or after the target, in the
/// target's folder. Returns the rows to write.
pub fn plan_reorder_files(
    library: &SavedSqlLibrary,
    dragged_id: &str,
    target_id: &str,
    side: DropSide,
    now: &str,
) -> Vec<SavedSqlFile> {
    let (Some(dragged), Some(target)) = (
        library.files.iter().find(|file| file.id == dragged_id),
        library.files.iter().find(|file| file.id == target_id),
    ) else {
        return Vec::new();
    };
    if dragged.id == target.id {
        return Vec::new();
    }
    let target_folder = target.folder_id.clone().filter(|f| !f.is_empty());
    let skip = HashSet::from([dragged_id.to_string()]);
    let mut group = files_in_group(library, target_folder.as_deref(), &skip);
    let position = group.iter().position(|file| file.id == target_id).unwrap_or(group.len());
    let at = match side {
        DropSide::Before => position,
        DropSide::After => position + 1,
    };
    group.insert(at.min(group.len()), dragged.clone());
    let mut rows = reindex_files(group, target_folder.as_deref(), now);
    let previous = dragged.folder_id.clone().filter(|f| !f.is_empty());
    if previous != target_folder {
        let source = files_in_group(library, previous.as_deref(), &skip);
        rows.extend(reindex_files(source, previous.as_deref(), now));
    }
    rows
}

/// `moveFolderToFolder` (`SSS:677-694`). A folder never moves into itself or its own subtree (the
/// depth guard); the same parent changes nothing. Returns the rows to write.
pub fn plan_move_folder(
    library: &SavedSqlLibrary,
    folder_id: &str,
    parent: Option<&str>,
    now: &str,
) -> Vec<SavedSqlFolder> {
    let Some(target) = library.folders.iter().find(|folder| folder.id == folder_id) else {
        return Vec::new();
    };
    let next_parent = parent.filter(|p| !p.is_empty());
    if target.parent_folder_id.as_deref().filter(|p| !p.is_empty()) == next_parent {
        return Vec::new();
    }
    if next_parent.is_some_and(|p| descendant_folder_ids(&library.folders, folder_id).contains(p)) {
        return Vec::new();
    }
    let previous = target.parent_folder_id.as_deref().filter(|p| !p.is_empty());
    let mut rows = reindex_folders(folders_in_group(library, previous, folder_id), now);
    let mut destination = folders_in_group(library, next_parent, folder_id);
    destination.push(SavedSqlFolder { parent_folder_id: next_parent.map(str::to_string), ..target.clone() });
    rows.extend(reindex_folders(destination, now).into_iter().map(|mut folder| {
        folder.parent_folder_id = next_parent.map(str::to_string);
        folder
    }));
    rows
}

/// `reorderFolders` (`SSS:631-660`).
pub fn plan_reorder_folders(
    library: &SavedSqlLibrary,
    dragged_id: &str,
    target_id: &str,
    side: DropSide,
    now: &str,
) -> Vec<SavedSqlFolder> {
    let (Some(dragged), Some(target)) = (
        library.folders.iter().find(|folder| folder.id == dragged_id),
        library.folders.iter().find(|folder| folder.id == target_id),
    ) else {
        return Vec::new();
    };
    if dragged.id == target.id || descendant_folder_ids(&library.folders, dragged_id).contains(target_id) {
        return Vec::new();
    }
    let target_parent = target.parent_folder_id.clone().filter(|p| !p.is_empty());
    let mut group = folders_in_group(library, target_parent.as_deref(), dragged_id);
    let position = group.iter().position(|folder| folder.id == target_id).unwrap_or(group.len());
    let at = match side {
        DropSide::Before => position,
        DropSide::After => position + 1,
    };
    group.insert(at.min(group.len()), dragged.clone());
    let mut rows: Vec<SavedSqlFolder> = reindex_folders(group, now)
        .into_iter()
        .map(|mut folder| {
            folder.parent_folder_id = target_parent.clone();
            folder
        })
        .collect();
    let previous = dragged.parent_folder_id.clone().filter(|p| !p.is_empty());
    if previous != target_parent {
        rows.extend(reindex_folders(folders_in_group(library, previous.as_deref(), dragged_id), now));
    }
    rows
}

/// `legacy` rows of `dbx-saved-sql-library`: folders and files with an id and a connection
/// (`loadLegacyState`, `SSS:135-147`). Unparseable text is an empty library.
pub fn parse_legacy_library(raw: &str) -> SavedSqlLibrary {
    let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(raw) else {
        return SavedSqlLibrary::default();
    };
    let rows = |key: &str| -> Vec<Value> {
        parsed
            .get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|item| {
                        item.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
                            && item.get("connectionId").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    SavedSqlLibrary {
        folders: rows("folders").into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect(),
        files: rows("files").into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect(),
    }
}

/// `migrateLegacyLocalStorage` (`SSS:174-185`): writes the legacy rows when the tables are empty
/// (never over an existing library). Returns the number of rows written.
pub async fn migrate_legacy(storage: &Storage, raw: &str) -> Result<usize, String> {
    let legacy = parse_legacy_library(raw);
    if legacy.folders.is_empty() && legacy.files.is_empty() {
        return Ok(0);
    }
    let existing = storage.load_saved_sql_library_summary().await?;
    if !existing.folders.is_empty() || !existing.files.is_empty() {
        return Ok(0);
    }
    for folder in &legacy.folders {
        storage.save_saved_sql_folder(folder).await?;
    }
    for file in &legacy.files {
        storage.save_saved_sql_file(file).await?;
    }
    Ok(legacy.folders.len() + legacy.files.len())
}

// ---------------------------------------------------------------------------------------------
// The entity
// ---------------------------------------------------------------------------------------------

impl SavedSqlStore {
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn library(&self) -> &SavedSqlLibrary {
        &self.library
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// `treeVersion`: the sidebar rebuilds its Queries rows when this changes.
    pub fn tree_generation(&self) -> u64 {
        self.tree_generation
    }

    pub fn file(&self, id: &str) -> Option<&SavedSqlFile> {
        self.library.files.iter().find(|file| file.id == id)
    }

    pub fn folder(&self, id: &str) -> Option<&SavedSqlFolder> {
        self.library.folders.iter().find(|folder| folder.id == id)
    }

    /// `allFiles`: by `order_index`, then name.
    pub fn all_files(&self) -> Vec<SavedSqlFile> {
        let mut files = self.library.files.clone();
        sort_files_by_order(&mut files);
        files
    }

    /// `allFolders`.
    pub fn all_folders(&self) -> Vec<SavedSqlFolder> {
        let mut folders = self.library.folders.clone();
        sort_folders_by_order(&mut folders);
        folders
    }

    /// `allFoldersTreeOrder` (`SSS:794-802`): by depth, then order, then name.
    pub fn folders_in_tree_order(&self) -> Vec<SavedSqlFolder> {
        let mut folders = self.library.folders.clone();
        folders.sort_by(|a, b| {
            rules::folder_depth(&self.library.folders, &a.id)
                .cmp(&rules::folder_depth(&self.library.folders, &b.id))
                .then(a.order_index.cmp(&b.order_index))
                .then_with(|| rules::natural_cmp(&a.name, &b.name))
        });
        folders
    }

    /// `filesInFolder` (`SSS:806-808`).
    pub fn files_in_folder(&self, folder_id: &str) -> Vec<SavedSqlFile> {
        self.all_files().into_iter().filter(|file| file.folder_id.as_deref() == Some(folder_id)).collect()
    }

    /// `filesWithoutFolder`.
    pub fn files_without_folder(&self) -> Vec<SavedSqlFile> {
        self.all_files().into_iter().filter(|file| file.folder_id.as_deref().is_none_or(str::is_empty)).collect()
    }

    /// `folderPath` as the welcome list and the save dialog show it (`parts.join(sep)`).
    pub fn folder_path(&self, folder_id: &str, separator: &str) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut current = self.library.folders.iter().find(|folder| folder.id == folder_id);
        while let Some(folder) = current {
            if !seen.insert(folder.id.as_str()) {
                break;
            }
            parts.insert(0, folder.name.as_str());
            current = folder
                .parent_folder_id
                .as_deref()
                .and_then(|parent| self.library.folders.iter().find(|candidate| candidate.id == parent));
        }
        (!parts.is_empty()).then(|| parts.join(separator))
    }

    fn changed(&mut self, tree: bool, cx: &mut Context<Self>) {
        self.generation += 1;
        if tree {
            self.tree_generation += 1;
        }
        cx.emit(SavedSqlStoreEvent::Changed);
        cx.notify();
    }

    /// `applyLibrary`: replaces the library with a summary load.
    pub fn apply_library(&mut self, library: SavedSqlLibrary, cx: &mut Context<Self>) {
        self.library = SavedSqlLibrary {
            folders: library.folders,
            files: library
                .files
                .into_iter()
                .map(|mut file| {
                    file.catalog = normalized_catalog(file.catalog.as_deref());
                    file.sql_loaded = file.sql_loaded || !file.sql.is_empty();
                    file
                })
                .collect(),
        };
        self.loaded = true;
        self.changed(true, cx);
    }

    /// `listChildFolders` (`SSS:205-207`): the folders of a connection directly under `parent`, in order.
    pub fn list_child_folders(&self, connection_id: &str, parent: Option<&str>) -> Vec<SavedSqlFolder> {
        let mut folders: Vec<SavedSqlFolder> = self
            .library
            .folders
            .iter()
            .filter(|folder| {
                folder.connection_id == connection_id
                    && folder.parent_folder_id.as_deref().unwrap_or("") == parent.unwrap_or("")
            })
            .cloned()
            .collect();
        sort_folders_by_order(&mut folders);
        folders
    }

    // ------------------------------------------------------------------ the sync directory (R6, R7)

    /// `desktopSettings.saved_sql_sync_dir`, cached by [`Self::load`] and [`Self::set_sync_dir`] (R7).
    pub fn sync_dir(&self) -> Option<&str> {
        self.sync_dir.as_deref()
    }

    /// No sync is running or queued (tests wait on it).
    pub fn is_sync_idle(&self) -> bool {
        self.sync_queue.is_idle()
    }

    /// Replaces the writer a sync calls (tests gate it).
    pub fn set_sync_runner(&mut self, runner: SyncRunner) {
        self.sync_runner = Some(runner);
    }

    /// Replaces the bulk SQL load a sync starts with (tests make it fail).
    #[cfg(test)]
    pub fn set_sync_loader(&mut self, loader: SyncLoader) {
        self.sync_loader = Some(loader);
    }

    /// `updateDesktopSettings({ saved_sql_sync_dir })` (`SLP:265, 277`): the desktop record is loaded, patched
    /// and saved on the runtime (as `settings_page.rs` does), then the cached value follows. `None` disables.
    pub fn set_sync_dir(&mut self, dir: Option<String>, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error.to_string())),
        };
        let dir = dir.map(|dir| dir.trim().to_string()).filter(|dir| !dir.is_empty());
        cx.spawn(async move |this, cx| {
            let to_write = dir.clone();
            on_runtime(async move {
                let mut settings = storage.load_desktop_settings().await?;
                settings.saved_sql_sync_dir = to_write;
                storage.save_desktop_settings(&settings).await
            })
            .await
            .map_err(|error| error.to_string())?;
            this.update(cx, |this, cx| {
                this.sync_dir = dir;
                this.sync_dir_epoch += 1;
                cx.notify();
            })
            .map_err(|error| error.to_string())
        })
    }

    /// `syncToLocalDirectory` after a mutation (`SSS:611-630`), serialized and coalesced (R6). A no-op without
    /// a sync directory. Never blocks: the load, the writer and the settings all run on the runtime, and a
    /// failure is logged (its stage and the entry count only, never a name or SQL) and never reaches the
    /// mutation.
    pub fn request_sync(&mut self, cx: &mut Context<Self>) {
        if self.sync_dir.is_none() {
            return;
        }
        if self.sync_queue.request() {
            self.run_syncs(cx);
        }
    }

    /// Resolves once the queue is idle, after one more sync is requested (`await syncToLocalDirectory()`,
    /// `SLP:266`). Ready at once without a sync directory. `Err` is a sync that could not load or snapshot
    /// the library's SQL (Vue's `syncEntries` throws before its `try`, `SSS:617-618`); a writer error is
    /// swallowed, as Vue's `syncToLocalDirectory` does (`SSS:620-626`).
    pub fn sync_now(&mut self, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        self.sync_queue.clear_load_error();
        self.request_sync(cx);
        let waiting = self.sync_queue.wait();
        cx.spawn(async move |this, cx| {
            if let Some(done) = waiting {
                let _ = done.await;
            }
            match this.update(cx, |this, _| this.sync_queue.take_load_error()) {
                Ok(Some(message)) => Err(message),
                _ => Ok(()),
            }
        })
    }

    /// The queue's worker: one sync per loop turn, until `finished` says nothing is dirty. The snapshot is
    /// taken when a sync starts, so the last run sees every change that came in meanwhile.
    fn run_syncs(&mut self, cx: &mut Context<Self>) {
        let runner = self.sync_runner.clone().unwrap_or_else(default_runner);
        let loader = self.sync_loader.clone();
        cx.spawn(async move |this, cx| loop {
            let Ok((dir, unloaded, storage)) = this.update(cx, |this, cx| {
                (this.sync_dir.clone(), this.library.files.iter().any(|file| !file.sql_loaded), storage_of(cx).ok())
            }) else {
                return;
            };
            // A directory disabled while a sync was queued ends the loop without a write.
            if let Some(dir) = dir {
                if let Err(failure) = sync_once(&this, cx, dir, unloaded, storage, loader.clone(), &runner).await {
                    // The stage and the entry count only: the text can carry file and folder names.
                    let entries = this.update(cx, |this, _| this.library.files.len()).unwrap_or(0);
                    eprintln!("DBX_GPUI saved-sql-sync-error kind={} entries={entries}", failure.stage.as_str());
                    if failure.stage != SyncStage::Write {
                        let _ = this.update(cx, |this, _| this.sync_queue.record_load_error(failure.message));
                    }
                }
            }
            match this.update(cx, |this, _| this.sync_queue.finished()) {
                Ok(true) => continue,
                _ => return,
            }
        })
        .detach();
    }

    /// `syncEntries`' first step (`SSS:576-587`): SQL that is not loaded yet comes from the one bulk read. It
    /// is not a mutation, so nothing syncs.
    fn apply_synced_content(&mut self, loaded: Vec<SavedSqlFile>, cx: &mut Context<Self>) {
        let by_id: HashMap<&str, &SavedSqlFile> = loaded.iter().map(|file| (file.id.as_str(), file)).collect();
        let mut any = false;
        for file in self.library.files.iter_mut().filter(|file| !file.sql_loaded) {
            if let Some(source) = by_id.get(file.id.as_str()) {
                file.sql = source.sql.clone();
                file.sql_loaded = true;
                any = true;
            }
        }
        if any {
            self.changed(false, cx);
        }
    }

    /// `initFromStorage`: migrates the legacy row once (when the tables are empty), then loads the
    /// summary (`load_saved_sql_library_summary`; SQL text is loaded lazily).
    pub fn load(&mut self, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        self.load_generation += 1;
        let generation = self.load_generation;
        let sync_dir_epoch = self.sync_dir_epoch;
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error.to_string())),
        };
        let legacy = cx
            .try_global::<crate::settings::SettingsStore>()
            .and_then(|store| store.raw(LEGACY_LIBRARY_KEY).and_then(Value::as_str).map(str::to_string));
        let migrated = legacy.is_some();
        cx.spawn(async move |this, cx| {
            let loaded = on_runtime(async move {
                if let Some(raw) = legacy {
                    migrate_legacy(&storage, &raw).await?;
                }
                let library = storage.load_saved_sql_library_summary().await?;
                // R7: the sync directory rides along; a settings failure only leaves it unset.
                let sync_dir = storage
                    .load_desktop_settings()
                    .await
                    .ok()
                    .and_then(|settings| settings.saved_sql_sync_dir)
                    .map(|dir| dir.trim().to_string())
                    .filter(|dir| !dir.is_empty());
                Ok((library, sync_dir))
            })
            .await
            .map_err(|error| error.to_string());
            this.update(cx, |this, cx| {
                if this.load_generation != generation {
                    return Ok(());
                }
                let (library, sync_dir) = loaded?;
                if this.sync_dir_epoch == sync_dir_epoch {
                    this.sync_dir = sync_dir;
                }
                this.apply_library(library, cx);
                if migrated && cx.has_global::<crate::settings::SettingsStore>() {
                    // The raw row is consumed: it never migrates again.
                    cx.update_global::<crate::settings::SettingsStore, _>(|store, _| {
                        let _ = store.set_raw(LEGACY_LIBRARY_KEY, Value::Null);
                    });
                }
                Ok(())
            })
            .map_err(|error| error.to_string())?
        })
    }

    /// `ensureFileContent` (`SSS:254-265`): the file with its SQL, loaded on first use.
    pub fn ensure_content(&mut self, id: &str, cx: &mut Context<Self>) -> Task<Result<SavedSqlFile, SavedSqlError>> {
        let Some(existing) = self.file(id).cloned() else {
            return Task::ready(Err(SavedSqlError::NotFound));
        };
        if existing.sql_loaded {
            return Task::ready(Ok(existing));
        }
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let wanted = id.clone();
            let loaded = on_runtime(async move { storage.load_saved_sql_file(&wanted).await }).await?;
            let Some(mut loaded) = loaded else { return Ok(existing) };
            loaded.catalog = normalized_catalog(loaded.catalog.as_deref());
            loaded.sql_loaded = true;
            let hydrated = loaded.clone();
            let _ = this.update(cx, |this, cx| {
                if let Some(slot) = this.library.files.iter_mut().find(|file| file.id == id) {
                    // Metadata may have changed while loading: keep it, take the text.
                    slot.sql = hydrated.sql.clone();
                    slot.sql_loaded = true;
                    this.generation += 1;
                    cx.notify();
                }
            });
            Ok(loaded)
        })
    }

    /// `reserveFileName` (`SSS:221-248`): a name in use (stored or being written by another save)
    /// conflicts. The returned key releases the reservation ([`Self::release_name`]).
    fn reserve_name(&mut self, file: &SavedSqlFile) -> Result<(String, String), SavedSqlError> {
        let scope = name_scope_key(&file.connection_id, file.folder_id.as_deref());
        let key = name_key(&file.name);
        let persisted_conflict = self.library.files.iter().any(|candidate| {
            candidate.id != file.id
                && name_scope_key(&candidate.connection_id, candidate.folder_id.as_deref()) == scope
                && name_key(&candidate.name) == key
        });
        if persisted_conflict {
            return Err(SavedSqlError::NameConflict { name: file.name.clone() });
        }
        let slot = (scope, key);
        match self.pending_names.get_mut(&slot) {
            Some((owner, _)) if *owner != file.id => {
                return Err(SavedSqlError::NameConflict { name: file.name.clone() })
            }
            Some((_, count)) => *count += 1,
            None => {
                self.pending_names.insert(slot.clone(), (file.id.clone(), 1));
            }
        }
        Ok(slot)
    }

    fn release_name(&mut self, slot: &(String, String), owner: &str) {
        if let Some((current, count)) = self.pending_names.get_mut(slot) {
            if current == owner {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.pending_names.remove(slot);
                }
            }
        }
    }

    /// `saveFile` (`SSS:319-364`). A name that exists in the folder (ignoring case and the `.sql`
    /// suffix) is a [`SavedSqlError::NameConflict`].
    pub fn save_file(
        &mut self,
        request: SaveFileRequest,
        cx: &mut Context<Self>,
    ) -> Task<Result<SavedSqlFile, SavedSqlError>> {
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let existing = request.id.as_deref().and_then(|id| self.file(id)).cloned();
        let file = plan_save(&self.library, &request, &now_iso(), || uuid::Uuid::new_v4().to_string());
        let identity_changed =
            existing.as_ref().is_none_or(|existing| file_name_identity(existing) != file_name_identity(&file));
        let reservation = if identity_changed {
            match self.reserve_name(&file) {
                Ok(slot) => Some(slot),
                Err(error) => return Task::ready(Err(error)),
            }
        } else {
            None
        };
        let was_new = existing.is_none();
        cx.spawn(async move |this, cx| {
            let to_write = file.clone();
            let written = on_runtime(async move { storage.save_saved_sql_file(&to_write).await }).await;
            let outcome = this.update(cx, |this, cx| {
                if let Some(slot) = &reservation {
                    this.release_name(slot, &file.id);
                }
                written?;
                let tree = existing.as_ref().is_none_or(|existing| tree_identity(existing) != tree_identity(&file));
                match this.library.files.iter_mut().find(|candidate| candidate.id == file.id) {
                    Some(slot) => *slot = file.clone(),
                    None => this.library.files.push(file.clone()),
                }
                this.changed(tree, cx);
                this.request_sync(cx);
                cx.emit(SavedSqlStoreEvent::Saved { id: file.id.clone(), was_new });
                Ok(file)
            });
            outcome.unwrap_or(Err(SavedSqlError::Storage("the library was released".into())))
        })
    }

    /// `createFolder` (`SSS:267-298`).
    pub fn create_folder(
        &mut self,
        connection_id: &str,
        parent: Option<&str>,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<SavedSqlFolder, SavedSqlError>> {
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let parent = parent.filter(|p| !p.is_empty()).map(str::to_string);
        let key = serde_json::json!([connection_id, parent.as_deref().unwrap_or(""), name]).to_string();
        if !self.pending_folder_creates.insert(key.clone()) {
            // Vue returns the pending promise; an identical request in flight is the same folder.
            return Task::ready(Err(SavedSqlError::Storage("the folder is being created".into())));
        }
        let now = now_iso();
        let folder = SavedSqlFolder {
            id: uuid::Uuid::new_v4().to_string(),
            connection_id: connection_id.to_string(),
            parent_folder_id: parent.clone(),
            name: name.to_string(),
            order_index: max_order(
                self.library
                    .folders
                    .iter()
                    .filter(|item| {
                        item.connection_id == connection_id
                            && item.parent_folder_id.as_deref().unwrap_or("") == parent.as_deref().unwrap_or("")
                    })
                    .map(|item| &item.order_index),
            ) + 1,
            created_at: now.clone(),
            updated_at: now,
        };
        cx.spawn(async move |this, cx| {
            let to_write = folder.clone();
            let written = on_runtime(async move { storage.save_saved_sql_folder(&to_write).await }).await;
            this.update(cx, |this, cx| {
                this.pending_folder_creates.remove(&key);
                written?;
                this.library.folders.retain(|item| item.id != folder.id);
                this.library.folders.push(folder.clone());
                this.changed(false, cx);
                this.request_sync(cx);
                Ok(folder)
            })
            .unwrap_or(Err(SavedSqlError::Storage("the library was released".into())))
        })
    }

    /// `renameFolder` (`SSS:300-307`).
    pub fn rename_folder(&mut self, id: &str, name: &str, cx: &mut Context<Self>) -> Task<Result<(), SavedSqlError>> {
        let Some(existing) = self.folder(id).cloned() else { return Task::ready(Ok(())) };
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let renamed = SavedSqlFolder { name: name.to_string(), updated_at: now_iso(), ..existing };
        cx.spawn(async move |this, cx| {
            let to_write = renamed.clone();
            on_runtime(async move { storage.save_saved_sql_folder(&to_write).await }).await?;
            let _ = this.update(cx, |this, cx| {
                if let Some(slot) = this.library.folders.iter_mut().find(|f| f.id == renamed.id) {
                    *slot = renamed;
                }
                this.changed(false, cx);
                this.request_sync(cx);
            });
            Ok(())
        })
    }

    /// `deleteFolder` (`SSS:309-317`): the folder, its sub-folders and every file in them
    /// (`Storage::delete_saved_sql_folder` is recursive); other folders are untouched.
    pub fn delete_folder(&mut self, id: &str, cx: &mut Context<Self>) -> Task<Result<(), SavedSqlError>> {
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let removed = descendant_folder_ids(&self.library.folders, id);
        let removed_files: Vec<String> = self
            .library
            .files
            .iter()
            .filter(|file| file.folder_id.as_deref().is_some_and(|folder| removed.contains(folder)))
            .map(|file| file.id.clone())
            .collect();
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            on_runtime(async move { storage.delete_saved_sql_folder(&id).await }).await?;
            let _ = this.update(cx, |this, cx| {
                this.library.folders.retain(|folder| !removed.contains(&folder.id));
                this.library.files.retain(|file| !file.folder_id.as_deref().is_some_and(|f| removed.contains(f)));
                let any = !removed_files.is_empty();
                this.changed(any, cx);
                this.request_sync(cx);
                if any {
                    cx.emit(SavedSqlStoreEvent::Deleted { ids: removed_files });
                }
            });
            Ok(())
        })
    }

    /// `renameFile` (`SSS:455-481`): `.sql` is appended; an unchanged name does nothing.
    pub fn rename_file(
        &mut self,
        id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<SavedSqlFile>, SavedSqlError>> {
        let Some(existing) = self.file(id).cloned() else { return Task::ready(Ok(None)) };
        let normalized = ensure_sql_extension(name);
        if normalized == existing.name {
            return Task::ready(Ok(Some(existing)));
        }
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let candidate = SavedSqlFile { name: normalized, updated_at: now_iso(), ..existing };
        let slot = match self.reserve_name(&candidate) {
            Ok(slot) => slot,
            Err(error) => return Task::ready(Err(error)),
        };
        cx.spawn(async move |this, cx| {
            let to_write = candidate.clone();
            let written = on_runtime(async move { storage.save_saved_sql_file(&to_write).await }).await;
            this.update(cx, |this, cx| {
                this.release_name(&slot, &candidate.id);
                written?;
                if let Some(file) = this.library.files.iter_mut().find(|f| f.id == candidate.id) {
                    // The loaded text stays; the row takes the new name.
                    let (sql, loaded) = (std::mem::take(&mut file.sql), file.sql_loaded);
                    *file = SavedSqlFile { sql, sql_loaded: loaded, ..candidate.clone() };
                }
                this.changed(true, cx);
                this.request_sync(cx);
                cx.emit(SavedSqlStoreEvent::Renamed { id: candidate.id.clone(), name: candidate.name.clone() });
                Ok(Some(candidate))
            })
            .unwrap_or(Err(SavedSqlError::Storage("the library was released".into())))
        })
    }

    /// `deleteFile` for each id (`SSS:531-545`); the workspace closes the linked tabs on `Deleted`.
    pub fn delete_files(&mut self, ids: &[String], cx: &mut Context<Self>) -> Task<Result<(), SavedSqlError>> {
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let ids: Vec<String> = ids.iter().filter(|id| self.file(id).is_some()).cloned().collect();
        cx.spawn(async move |this, cx| {
            let mut deleted = Vec::new();
            let mut failure = None;
            for id in ids {
                let (storage, wanted) = (storage.clone(), id.clone());
                match on_runtime(async move { storage.delete_saved_sql_file(&wanted).await }).await {
                    Ok(()) => deleted.push(id),
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                if deleted.is_empty() {
                    return;
                }
                this.library.files.retain(|file| !deleted.contains(&file.id));
                this.changed(true, cx);
                this.request_sync(cx);
                cx.emit(SavedSqlStoreEvent::Deleted { ids: deleted });
            });
            failure.map_or(Ok(()), Err)
        })
    }

    /// Persists planned file rows, then merges them into the library keeping loaded SQL text.
    fn persist_files(&mut self, rows: Vec<SavedSqlFile>, cx: &mut Context<Self>) -> Task<Result<(), SavedSqlError>> {
        if rows.is_empty() {
            return Task::ready(Ok(()));
        }
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let slots: Vec<(String, String)> = {
            let mut slots = Vec::new();
            for row in &rows {
                let before = self.file(&row.id).map(file_name_identity);
                if before.as_deref() != Some(file_name_identity(row).as_str()) {
                    match self.reserve_name(row) {
                        Ok(slot) => slots.push(slot),
                        Err(error) => {
                            for (slot, row) in slots.iter().zip(rows.iter()) {
                                self.release_name(slot, &row.id);
                            }
                            return Task::ready(Err(error));
                        }
                    }
                }
            }
            slots
        };
        let owners: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        cx.spawn(async move |this, cx| {
            let to_write = rows.clone();
            let written = on_runtime(async move {
                for row in &to_write {
                    storage.save_saved_sql_file(row).await?;
                }
                Ok(())
            })
            .await;
            this.update(cx, |this, cx| {
                for (slot, owner) in slots.iter().zip(owners.iter()) {
                    this.release_name(slot, owner);
                }
                written?;
                let tree_changed = rows
                    .iter()
                    .any(|row| this.file(&row.id).is_none_or(|old| tree_identity(old) != tree_identity(row)));
                for row in rows {
                    match this.library.files.iter_mut().find(|file| file.id == row.id) {
                        Some(file) => {
                            let (sql, loaded) = (std::mem::take(&mut file.sql), file.sql_loaded);
                            *file = SavedSqlFile { sql, sql_loaded: loaded, ..row };
                        }
                        None => this.library.files.push(row),
                    }
                }
                this.changed(tree_changed, cx);
                this.request_sync(cx);
                Ok(())
            })
            .unwrap_or(Err(SavedSqlError::Storage("the library was released".into())))
        })
    }

    fn persist_folders(
        &mut self,
        rows: Vec<SavedSqlFolder>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SavedSqlError>> {
        if rows.is_empty() {
            return Task::ready(Ok(()));
        }
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        cx.spawn(async move |this, cx| {
            let to_write = rows.clone();
            on_runtime(async move {
                for row in &to_write {
                    storage.save_saved_sql_folder(row).await?;
                }
                Ok(())
            })
            .await?;
            let _ = this.update(cx, |this, cx| {
                for row in rows {
                    match this.library.folders.iter_mut().find(|folder| folder.id == row.id) {
                        Some(folder) => *folder = row,
                        None => this.library.folders.push(row),
                    }
                }
                this.changed(false, cx);
                this.request_sync(cx);
            });
            Ok(())
        })
    }

    /// `moveFilesToFolder` / `moveFileToFolder`.
    pub fn move_files(
        &mut self,
        ids: &[String],
        folder_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SavedSqlError>> {
        let rows = plan_move_files(&self.library, ids, folder_id, &now_iso());
        self.persist_files(rows, cx)
    }

    /// `moveFolderToFolder` (a move into the folder's own subtree is refused).
    pub fn move_folder(
        &mut self,
        id: &str,
        parent: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SavedSqlError>> {
        let rows = plan_move_folder(&self.library, id, parent, &now_iso());
        self.persist_folders(rows, cx)
    }

    /// `reorderFiles` / `reorderFolders`.
    pub fn reorder_files(
        &mut self,
        dragged: &str,
        target: &str,
        side: DropSide,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SavedSqlError>> {
        let rows = plan_reorder_files(&self.library, dragged, target, side, &now_iso());
        self.persist_files(rows, cx)
    }

    pub fn reorder_folders(
        &mut self,
        dragged: &str,
        target: &str,
        side: DropSide,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), SavedSqlError>> {
        let rows = plan_reorder_folders(&self.library, dragged, target, side, &now_iso());
        self.persist_folders(rows, cx)
    }

    /// `recordFileUsage` (`SSS:513-529`): `open_count + 1` and `opened_at`; a failure keeps the file.
    pub fn record_usage(&mut self, id: &str, cx: &mut Context<Self>) -> Task<Option<SavedSqlFile>> {
        let Some(existing) = self.file(id).cloned() else { return Task::ready(None) };
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(_) => return Task::ready(Some(existing)),
        };
        let updated =
            SavedSqlFile { open_count: existing.open_count + 1, opened_at: Some(now_iso()), ..existing.clone() };
        // The count is taken in memory at once, so a second open before this write lands counts
        // from the new value instead of losing an increment.
        if let Some(file) = self.library.files.iter_mut().find(|f| f.id == updated.id) {
            file.open_count = updated.open_count;
            file.opened_at = updated.opened_at.clone();
        }
        // Readers of the ranking (welcome list, panel sort) follow the new count now.
        self.changed(false, cx);
        cx.spawn(async move |this, cx| {
            let to_write = updated.clone();
            if let Err(error) = on_runtime(async move { storage.save_saved_sql_file(&to_write).await }).await {
                eprintln!("DBX_GPUI saved-sql-usage-error {error}");
                // Undo this increment unless a later open already moved past it.
                let _ = this.update(cx, |this, cx| {
                    if let Some(file) = this.library.files.iter_mut().find(|f| f.id == existing.id) {
                        if file.open_count == updated.open_count {
                            file.open_count = existing.open_count;
                            file.opened_at = existing.opened_at.clone();
                        }
                    }
                    this.changed(false, cx);
                });
                return Some(existing);
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(file) = this.library.files.iter_mut().find(|f| f.id == updated.id) {
                    // A later open may already have counted past this write.
                    if file.open_count <= updated.open_count {
                        let (sql, loaded) = (std::mem::take(&mut file.sql), file.sql_loaded);
                        *file = SavedSqlFile { sql, sql_loaded: loaded, ..updated.clone() };
                    }
                }
                this.changed(false, cx);
            });
            Some(updated)
        })
    }

    /// `updateFileExecutionTarget` (`SSS:366-453`): a saved file follows its tab's connection,
    /// database, catalog and schema. The SQL text on disk is kept (`sql_loaded == false` rows are
    /// written without it).
    pub fn update_file_execution_target(
        &mut self,
        id: &str,
        target: &SavedSqlTarget,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<SavedSqlFile>, SavedSqlError>> {
        let Some(existing) = self.file(id).cloned() else { return Task::ready(Ok(None)) };
        let catalog = normalized_catalog(target.catalog.as_deref());
        if existing.connection_id == target.connection_id
            && normalized_catalog(existing.catalog.as_deref()) == catalog
            && existing.database == target.database
            && existing.schema == target.schema
        {
            return Task::ready(Ok(Some(existing)));
        }
        let storage = match storage_of(cx) {
            Ok(storage) => storage,
            Err(error) => return Task::ready(Err(error)),
        };
        let candidate = SavedSqlFile {
            connection_id: target.connection_id.clone(),
            database: target.database.clone(),
            schema: target.schema.clone(),
            catalog,
            updated_at: now_iso(),
            ..existing
        };
        // The new target is visible at once (`files.value = ...`); a failed write restores the old row.
        let before = self.file(id).cloned();
        if let Some(file) = self.library.files.iter_mut().find(|f| f.id == candidate.id) {
            *file = candidate.clone();
        }
        self.changed(true, cx);
        cx.spawn(async move |this, cx| {
            let to_write = candidate.clone();
            match on_runtime(async move { storage.save_saved_sql_file(&to_write).await }).await {
                Ok(()) => {
                    // `SSS:431`: the directory follows the persisted target.
                    let _ = this.update(cx, |this, cx| this.request_sync(cx));
                    Ok(Some(candidate))
                }
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        if let (Some(before), Some(file)) =
                            (before, this.library.files.iter_mut().find(|f| f.id == candidate.id))
                        {
                            *file = before;
                        }
                        this.changed(true, cx);
                    });
                    Err(error)
                }
            }
        })
    }

    /// `copyFilesToDatabase` (`SSS:483-511`): each file is copied into the target database as
    /// `<name>_copyN.sql` (the first free N in the destination folder; a folder of another
    /// connection is dropped, so the copy lands at the root).
    pub fn copy_files_to_database(
        &mut self,
        ids: &[String],
        target: &SavedSqlTarget,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<SavedSqlFile>, SavedSqlError>> {
        let mut unique: Vec<String> = Vec::new();
        for id in ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }
        let target = target.clone();
        let loads: Vec<_> = unique.iter().map(|id| self.ensure_content(id, cx)).collect();
        cx.spawn(async move |this, cx| {
            let mut copies = Vec::new();
            for load in loads {
                let Ok(source) = load.await else { continue };
                let saving = this.update(cx, |this, cx| {
                    let catalog = normalized_catalog(target.catalog.as_deref());
                    let folder_id = source
                        .folder_id
                        .as_deref()
                        .filter(|folder| this.folder(folder).is_some_and(|f| f.connection_id == target.connection_id))
                        .map(str::to_string);
                    let scope = name_scope_key(&target.connection_id, folder_id.as_deref());
                    let mut taken: HashSet<String> = this
                        .library
                        .files
                        .iter()
                        .filter(|file| name_scope_key(&file.connection_id, file.folder_id.as_deref()) == scope)
                        .map(|file| file.name.clone())
                        .collect();
                    taken.extend(this.pending_names.keys().filter(|(s, _)| *s == scope).map(|(_, key)| key.clone()));
                    let name = rules::next_copy_name(&source.name, &taken);
                    let keep_source_scope = rules::database_scope_key(&rules::file_scope(&source))
                        == rules::database_scope_key(&rules::DatabaseScope {
                            connection_id: target.connection_id.clone(),
                            catalog: catalog.clone(),
                            database: target.database.clone(),
                        });
                    this.save_file(
                        SaveFileRequest {
                            id: None,
                            connection_id: target.connection_id.clone(),
                            folder_id,
                            name,
                            database: target.database.clone(),
                            catalog,
                            schema: if keep_source_scope { source.schema.clone() } else { target.schema.clone() },
                            sql: source.sql.clone(),
                        },
                        cx,
                    )
                });
                let Ok(saving) = saving else { break };
                copies.push(saving.await?);
            }
            Ok(copies)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: &str, folder: Option<&str>, name: &str, order: i64) -> SavedSqlFile {
        SavedSqlFile {
            id: id.into(),
            connection_id: "c".into(),
            folder_id: folder.map(str::to_string),
            name: name.into(),
            database: "d".into(),
            catalog: None,
            schema: None,
            sql: String::new(),
            sql_loaded: true,
            order_index: order,
            open_count: 0,
            opened_at: None,
            created_at: "t".into(),
            updated_at: "t".into(),
        }
    }

    fn folder(id: &str, parent: Option<&str>, order: i64) -> SavedSqlFolder {
        SavedSqlFolder {
            id: id.into(),
            connection_id: "c".into(),
            parent_folder_id: parent.map(str::to_string),
            name: id.into(),
            order_index: order,
            created_at: "t".into(),
            updated_at: "t".into(),
        }
    }

    fn library() -> SavedSqlLibrary {
        SavedSqlLibrary {
            folders: vec![folder("a", None, 0), folder("b", Some("a"), 0), folder("c", None, 1)],
            files: vec![
                file("f1", Some("a"), "one.sql", 0),
                file("f2", Some("a"), "two.sql", 1),
                file("f3", None, "three.sql", 0),
            ],
        }
    }

    #[test]
    fn save_plan_appends_order_and_keeps_existing_identity() {
        let lib = library();
        let request = SaveFileRequest {
            id: None,
            connection_id: "c".into(),
            folder_id: Some("a".into()),
            name: "new.sql".into(),
            database: "d".into(),
            catalog: Some(String::new()),
            schema: None,
            sql: "select 1".into(),
        };
        let planned = plan_save(&lib, &request, "now", || "new-id".into());
        assert_eq!((planned.id.as_str(), planned.order_index, planned.catalog.clone()), ("new-id", 2, None));
        let again = plan_save(
            &lib,
            &SaveFileRequest { id: Some("f1".into()), name: "renamed.sql".into(), ..request },
            "now",
            || unreachable!(),
        );
        assert_eq!((again.id.as_str(), again.order_index, again.created_at.as_str()), ("f1", 0, "t"));
        assert_eq!(again.updated_at, "now");
    }

    #[test]
    fn moving_files_reindexes_each_touched_folder_only() {
        let rows = plan_move_files(&library(), &["f1".into()], None, "now");
        let by_id: HashMap<&str, (&Option<String>, i64)> =
            rows.iter().map(|f| (f.id.as_str(), (&f.folder_id, f.order_index))).collect();
        assert_eq!(by_id["f2"], (&Some("a".to_string()), 0));
        assert_eq!(by_id["f1"], (&None, 1));
        assert_eq!(by_id["f3"], (&None, 0));
        assert!(plan_move_files(&library(), &["f3".into()], None, "now").is_empty());
    }

    #[test]
    fn folder_never_moves_into_its_subtree() {
        let lib = library();
        assert!(plan_move_folder(&lib, "a", Some("b"), "now").is_empty());
        assert!(plan_move_folder(&lib, "a", Some("a"), "now").is_empty());
        let rows = plan_move_folder(&lib, "b", None, "now");
        assert!(rows.iter().any(|f| f.id == "b" && f.parent_folder_id.is_none()));
    }

    #[test]
    fn reorder_places_before_and_after() {
        let rows = plan_reorder_files(&library(), "f2", "f1", DropSide::Before, "now");
        let order: HashMap<&str, i64> = rows.iter().map(|f| (f.id.as_str(), f.order_index)).collect();
        assert_eq!((order["f2"], order["f1"]), (0, 1));
        let rows = plan_reorder_folders(&library(), "a", "c", DropSide::After, "now");
        let order: HashMap<&str, i64> = rows.iter().map(|f| (f.id.as_str(), f.order_index)).collect();
        assert_eq!((order["c"], order["a"]), (0, 1));
    }

    #[test]
    fn legacy_rows_need_an_id_and_a_connection() {
        let raw = r#"{"folders":[{"id":"x","connectionId":"c","name":"X","createdAt":"t","updatedAt":"t"},{"id":"","connectionId":"c","name":"bad"}],
                      "files":[{"id":"y","connectionId":"c","name":"y.sql","database":"d","sql":"select 1","createdAt":"t","updatedAt":"t"},{"id":"z"}]}"#;
        let library = parse_legacy_library(raw);
        assert_eq!((library.folders.len(), library.files.len()), (1, 1));
        assert_eq!(parse_legacy_library("not json").files.len(), 0);
    }
}
