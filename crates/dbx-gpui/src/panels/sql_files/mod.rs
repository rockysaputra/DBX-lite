//! The SQL Files panel (`components/layout/SqlFilePanel.vue`, "SFP"), mounted in the right panel
//! host's `sqlFile` slot (P2.7 Task 10). The pure parts (stored folders and filter, tree rows,
//! selection, menus, the remembered connection of each file) are [`model`]; this view draws them
//! over folders scanned by `dbx_app::sql_files` on `services::runtime()`.
//!
//! Like Vue's `v-if` component, the panel loads its folders when it opens ([`SqlFilesPanel::activate`])
//! and drops them when it closes. "Execute SQL file" is drawn disabled (Ruling R5, P3). What needs
//! the rest of the app is an event ([`SqlFilesEvent`]).

pub mod model;

use crate::workspace::metrics::{ds, ds_px};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use dbx_app::sql_files::SqlFileEntry;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, prelude::*, svg, uniform_list, AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter,
    FontWeight, MouseButton, MouseDownEvent, PathPromptOptions, Pixels, Point, SharedString, Subscription,
    UniformListScrollHandle, WeakEntity, Window,
};
use serde_json::Value;

use self::model::{
    collapse_subtree, expand_subtree, filter_from_stored, filter_to_store, find_entry, flat_tree, folder_name,
    folders_from_value, menu_for, normalized_renamed_file_name, normalized_sql_file_name, prune_expanded, rename_draft,
    ClickOutcome, ContextTarget, FlatEntry, ItemType, ListItem, PathSelection, SqlFileAction,
    FILE_FILTER_REGEX_EXAMPLE,
};
use crate::connection_dialog::widgets::{button_frame, icon_button, text_button, text_input, ButtonVariant};
use crate::i18n::backend_errors::translate_backend_error;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::panels::sql_library::dialogs::{open_delete_confirm, DELETE_DIALOG_WIDTH};
use crate::panels::sql_library::tree::selection_intent;
use crate::settings::keys::{SQL_FILE_FILTER, SQL_FILE_FOLDERS};
use crate::settings::SettingsStore;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// A folder header (`py-1.5` around a 16 px control) and a file row (`py-1` around a 20 px line) are
/// both 28 px high; the message rows take the same height so the list can stay uniform.
pub const ROW_HEIGHT: f32 = 28.;
/// `sm:max-w-[380px]` (create, rename) and `sm:max-w-md` (filter settings).
const NAME_DIALOG_WIDTH: f32 = 380.;
const FILTER_DIALOG_WIDTH: f32 = 448.;
/// `toast(.., 5000)` of failures, `1500` of "done" messages, `2000` of "already open".
const FAILURE_TOAST_MS: u64 = 5_000;
const DONE_TOAST_MS: u64 = 1_500;
const NOTICE_TOAST_MS: u64 = 2_000;

/// What the panel asks of the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlFilesEvent {
    Close,
    /// `openFile` (`SFP:255`): open the file in an external tab.
    OpenFile(String),
    /// A file was renamed (`relocateExternalSqlFilePath`, `moveExternalSqlFileTarget`).
    Renamed {
        old: String,
        new: String,
    },
    /// A file was deleted (`markExternalSqlFileMissingForPath`, `forgetExternalSqlFileTarget`).
    Deleted(String),
    /// "Execute SQL file" (`executeFile`, `SFP:273-280`): Execute SQL File opens on the file and its
    /// remembered connection (P3.8).
    ExecuteFile(String),
}

/// `FolderState`.
#[derive(Clone, Debug, PartialEq)]
pub struct FolderState {
    pub path: String,
    pub entries: Vec<SqlFileEntry>,
    pub expanded: std::collections::HashSet<String>,
    pub loading: bool,
    pub collapsed: bool,
    /// The newest scan that was started: an older answer is dropped.
    seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DialogKind {
    Filter,
    Create { root: String, dir: String },
    Rename { folder: String, path: String, name: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Message {
    Loading,
    NoSqlFiles,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Header(usize),
    Message(Message),
    Entry(usize, FlatEntry),
}

pub struct SqlFilesPanel {
    folders: Vec<FolderState>,
    selection: PathSelection,
    context: Option<ContextTarget>,
    menu: Entity<ContextMenu<SqlFileAction>>,
    scroll: UniformListScrollHandle,
    /// Bumped by every scan; the value a scan was started with is its [`FolderState::seq`].
    scans: u64,
    /// The open filter / create / rename dialog (tests read it).
    dialog: Option<Entity<InputDialog>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SqlFilesEvent> for SqlFilesPanel {}

fn runtime_spawn<T: Send + 'static>(
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> Result<tokio::task::JoinHandle<T>, String> {
    crate::services::runtime().map(|runtime| runtime.spawn(future))
}

/// `getSqlFileFilter` over the settings store (`*.sql` without one).
pub fn current_filter(cx: &App) -> String {
    let stored = cx.try_global::<SettingsStore>().map(|store| store.get(SQL_FILE_FILTER));
    filter_from_stored(stored.as_deref())
}

/// `getSqlFileFolderPaths` over the settings store.
pub fn saved_folders(cx: &App) -> Vec<String> {
    cx.try_global::<SettingsStore>().map(|store| folders_from_value(&store.get(SQL_FILE_FOLDERS))).unwrap_or_default()
}

fn toast(message: SharedString, ms: u64, cx: &mut App) {
    Toast::show(message, Duration::from_millis(ms), cx);
}

impl SqlFilesPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let menu = cx.new(|_| ContextMenu::<SqlFileAction>::new());
        let subscriptions =
            vec![cx.subscribe_in(&menu, window, |this, _, event: &ContextMenuEvent<SqlFileAction>, window, cx| {
                match event {
                    ContextMenuEvent::Activated(action) => this.run_action(action.clone(), window, cx),
                    // `@close="clearContextTarget"`.
                    ContextMenuEvent::Closed => {
                        this.context = None;
                        cx.notify();
                    }
                }
            })];
        SqlFilesPanel {
            folders: Vec::new(),
            selection: PathSelection::default(),
            context: None,
            menu,
            scroll: UniformListScrollHandle::new(),
            scans: 0,
            dialog: None,
            _subscriptions: subscriptions,
        }
    }

    // ------------------------------------------------------------------ state

    pub fn folders(&self) -> &[FolderState] {
        &self.folders
    }

    pub fn selection(&self) -> &PathSelection {
        &self.selection
    }

    pub fn menu(&self) -> &Entity<ContextMenu<SqlFileAction>> {
        &self.menu
    }

    pub fn dialog(&self) -> Option<&Entity<InputDialog>> {
        self.dialog.as_ref()
    }

    pub fn is_loading(&self) -> bool {
        self.folders.iter().any(|folder| folder.loading)
    }

    /// `onMounted` (SFP:288): the saved folders open again, each scanned.
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        self.folders.clear();
        self.selection.clear();
        for path in saved_folders(cx) {
            self.push_folder(path, false, cx);
        }
        cx.notify();
    }

    /// The panel unmounts (`v-if`): nothing stays loaded.
    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.folders.clear();
        self.selection.clear();
        self.context = None;
        cx.notify();
    }

    fn folder_index(&self, path: &str) -> Option<usize> {
        self.folders.iter().position(|folder| folder.path == path)
    }

    /// `saveFolders` (SFP:80).
    fn save_folders(&self, cx: &mut Context<Self>) {
        let paths: Vec<Value> = self.folders.iter().map(|folder| Value::from(folder.path.as_str())).collect();
        if cx.has_global::<SettingsStore>() {
            cx.update_global::<SettingsStore, _>(|store, _| store.set(SQL_FILE_FOLDERS, Value::Array(paths)));
        }
    }

    // ------------------------------------------------------------------ scanning

    /// `addFolder` (SFP:105): the folder is listed, saved (unless `persist` is off, as at mount) and scanned.
    fn push_folder(&mut self, path: String, persist: bool, cx: &mut Context<Self>) {
        self.folders.push(FolderState {
            path: path.clone(),
            entries: Vec::new(),
            expanded: Default::default(),
            loading: true,
            collapsed: false,
            seq: 0,
        });
        if persist {
            self.save_folders(cx);
        }
        self.load_folder(&path, cx).detach();
    }

    /// `loadFolderEntries` (SFP:121-151): rescans one folder off the UI thread. Resolves with the
    /// error text (after the `sqlFileTree.loadFailed` toast) or `None`.
    pub fn load_folder(&mut self, path: &str, cx: &mut Context<Self>) -> gpui_kit::Task<Option<String>> {
        let Some(index) = self.folder_index(path) else { return gpui_kit::Task::ready(None) };
        self.scans += 1;
        let seq = self.scans;
        self.folders[index].loading = true;
        self.folders[index].seq = seq;
        cx.notify();
        let filter = current_filter(cx);
        let folder_path = path.to_string();
        let scan = runtime_spawn(dbx_app::sql_files::list_sql_files_in_folder(PathBuf::from(path), Some(filter)));
        cx.spawn(async move |this, cx| {
            let result = match scan {
                Ok(handle) => handle.await.map_err(|error| format!("Failed to scan folder: {error}")).and_then(|r| r),
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                let Some(index) = this.folder_index(&folder_path) else { return None };
                // A newer scan of the same folder owns the state.
                if this.folders[index].seq != seq {
                    return None;
                }
                let folder = &mut this.folders[index];
                folder.loading = false;
                let error = match result {
                    Ok(entries) => {
                        folder.expanded = prune_expanded(&folder.expanded, &entries);
                        folder.entries = entries;
                        None
                    }
                    Err(message) => {
                        let text = t_args(cx, "sqlFileTree.loadFailed", &[("message", &message)]);
                        toast(text, FAILURE_TOAST_MS, cx);
                        Some(message)
                    }
                };
                cx.notify();
                error
            })
            .ok()
            .flatten()
        })
    }

    /// `refreshFolder` (SFP:160).
    pub fn refresh_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        let load = self.load_folder(path, cx);
        cx.spawn(async move |_, cx| {
            let _ = load.await;
            let _ = cx.update(|cx| toast(t(cx, "sqlFileTree.refreshed"), DONE_TOAST_MS, cx));
        })
        .detach();
    }

    /// `refreshAll` (SFP:166).
    pub fn refresh_all(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.folders.iter().map(|folder| folder.path.clone()).collect();
        let loads: Vec<_> = paths.iter().map(|path| self.load_folder(path, cx)).collect();
        cx.spawn(async move |_, cx| {
            for load in loads {
                let _ = load.await;
            }
            let _ = cx.update(|cx| toast(t(cx, "sqlFileTree.refreshed"), DONE_TOAST_MS, cx));
        })
        .detach();
    }

    /// `saveFileFilter` (SFP:172-188): the filter is stored and every folder rescanned; an invalid
    /// expression is put back and the dialog stays open.
    pub fn apply_filter(&mut self, draft: String, window: &mut Window, cx: &mut Context<Self>) {
        let previous = current_filter(cx);
        self.store_filter(&draft, cx);
        let paths: Vec<String> = self.folders.iter().map(|folder| folder.path.clone()).collect();
        let loads: Vec<_> = paths.iter().map(|path| self.load_folder(path, cx)).collect();
        cx.spawn_in(window, async move |this, cx| {
            let mut errors = Vec::new();
            for load in loads {
                errors.push(load.await);
            }
            let invalid = errors.into_iter().flatten().find(|message| message.starts_with("Invalid file filter"));
            let _ = this.update_in(cx, |this, window, cx| match invalid {
                Some(message) => {
                    // An unparsable pattern must not stay stored: it would fail every later refresh.
                    this.store_filter(&previous, cx);
                    let paths: Vec<String> = this.folders.iter().map(|folder| folder.path.clone()).collect();
                    for path in paths {
                        this.load_folder(&path, cx).detach();
                    }
                    let text = t_args(cx, "sqlFileTree.filterInvalid", &[("message", &message)]);
                    toast(text, FAILURE_TOAST_MS, cx);
                }
                None => {
                    this.close_dialog(window, cx);
                    toast(t(cx, "sqlFileTree.refreshed"), DONE_TOAST_MS, cx);
                }
            });
        })
        .detach();
    }

    fn store_filter(&self, filter: &str, cx: &mut Context<Self>) {
        let stored = filter_to_store(filter);
        if cx.has_global::<SettingsStore>() {
            cx.update_global::<SettingsStore, _>(|store, _| store.set(SQL_FILE_FILTER, stored));
        }
    }

    // ------------------------------------------------------------------ folders

    /// `pickFolder` (SFP:85): the native Open panel for a directory.
    pub fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let receiver =
            cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    let _ = cx.update(|_, cx| {
                        let text = t_args(cx, "sqlFileTree.openFailed", &[("message", &error.to_string())]);
                        toast(text, FAILURE_TOAST_MS, cx);
                    });
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else { return };
            let path = path.to_string_lossy().into_owned();
            let _ = this.update(cx, |this, cx| this.add_folder(path, cx));
        })
        .detach();
    }

    /// Adds a folder (`pickFolder`'s tail): a folder that is open already only toasts.
    pub fn add_folder(&mut self, path: String, cx: &mut Context<Self>) {
        if self.folder_index(&path).is_some() {
            toast(t(cx, "sqlFileTree.folderAlreadyOpen"), NOTICE_TOAST_MS, cx);
            return;
        }
        self.push_folder(path, true, cx);
    }

    /// `removeFolder` (SFP:195).
    pub fn remove_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.folder_index(path) {
            self.folders.remove(index);
            self.save_folders(cx);
            cx.notify();
        }
    }

    fn reveal(&self, path: &str, cx: &mut Context<Self>) {
        cx.reveal_path(Path::new(path));
    }

    /// `copyPath` (SFP:212).
    fn copy_path(&self, path: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
        toast(t(cx, "sqlFileTree.pathCopied"), DONE_TOAST_MS, cx);
    }

    fn toggle_expand(&mut self, folder: usize, path: &str, cx: &mut Context<Self>) {
        let expanded = &mut self.folders[folder].expanded;
        if !expanded.remove(path) {
            expanded.insert(path.to_string());
        }
        cx.notify();
    }

    fn set_all_expanded(&mut self, folder_path: &str, expanded: bool, cx: &mut Context<Self>) {
        let Some(index) = self.folder_index(folder_path) else { return };
        let folder = &mut self.folders[index];
        if expanded {
            model::collect_dir_paths(&folder.entries, &mut folder.expanded);
        } else {
            folder.expanded.clear();
        }
        cx.notify();
    }

    fn subtree(&mut self, folder_path: &str, dir: &str, expand: bool, cx: &mut Context<Self>) {
        let Some(index) = self.folder_index(folder_path) else { return };
        let folder = &mut self.folders[index];
        let Some(entry) = find_entry(&folder.entries, dir).cloned() else { return };
        if expand {
            expand_subtree(&mut folder.expanded, &entry);
        } else {
            collapse_subtree(&mut folder.expanded, &entry);
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ files

    /// `createSqlFile` (SFP:395): the file is created inside the managed root, the folder rescanned,
    /// the file opened.
    fn create_file(&mut self, root: String, dir: String, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if js_blank(&name) {
            return;
        }
        let file_name = normalized_sql_file_name(&name);
        let create = runtime_spawn(dbx_app::sql_files::create_sql_file(root.clone(), dir, file_name));
        cx.spawn_in(window, async move |this, cx| {
            let result = match create {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|r| r),
                Err(error) => Err(error),
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(path) => {
                    this.close_dialog(window, cx);
                    let load = this.load_folder(&root, cx);
                    cx.spawn(async move |this, cx| {
                        let _ = load.await;
                        let _ = this.update(cx, |_, cx| {
                            cx.emit(SqlFilesEvent::OpenFile(path));
                            toast(t(cx, "sqlFileTree.fileCreated"), DONE_TOAST_MS, cx);
                        });
                    })
                    .detach();
                }
                Err(message) => this.failure("sqlFileTree.createFailed", &message, cx),
            });
        })
        .detach();
    }

    /// `renameSqlFile` (SFP:415).
    fn rename_file(
        &mut self,
        folder: String,
        path: String,
        current: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if js_blank(&name) {
            return;
        }
        let file_name = normalized_renamed_file_name(&name, &current);
        let rename = runtime_spawn(dbx_app::sql_files::rename_sql_file(folder.clone(), path.clone(), file_name));
        cx.spawn_in(window, async move |this, cx| {
            let result = match rename {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|r| r),
                Err(error) => Err(error),
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(next) => {
                    // Renaming does not change content: the tabs just move to the new path.
                    cx.emit(SqlFilesEvent::Renamed { old: path, new: next });
                    this.close_dialog(window, cx);
                    let load = this.load_folder(&folder, cx);
                    cx.spawn(async move |_, cx| {
                        let _ = load.await;
                        let _ = cx.update(|cx| toast(t(cx, "sqlFileTree.fileRenamed"), DONE_TOAST_MS, cx));
                    })
                    .detach();
                }
                Err(message) => this.failure("sqlFileTree.renameFailed", &message, cx),
            });
        })
        .detach();
    }

    /// `deleteSqlFile` (SFP:437).
    fn delete_file(&mut self, folder: String, path: String, cx: &mut Context<Self>) {
        let delete = runtime_spawn(dbx_app::sql_files::delete_sql_file(folder.clone(), path.clone()));
        cx.spawn(async move |this, cx| {
            let result = match delete {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|r| r),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    cx.emit(SqlFilesEvent::Deleted(path));
                    let load = this.load_folder(&folder, cx);
                    cx.spawn(async move |_, cx| {
                        let _ = load.await;
                        let _ = cx.update(|cx| toast(t(cx, "sqlFileTree.fileDeleted"), DONE_TOAST_MS, cx));
                    })
                    .detach();
                }
                Err(message) => this.failure("sqlFileTree.deleteFailed", &message, cx),
            });
        })
        .detach();
    }

    /// `toast(t(key, { message: translateBackendError(t, e) }), 5000)`.
    fn failure(&self, key: &str, message: &str, cx: &mut App) {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let translated = translate_backend_error(&translate, message);
        toast(t_args(cx, key, &[("message", &translated)]), FAILURE_TOAST_MS, cx);
    }

    // ------------------------------------------------------------------ dialogs

    fn open_dialog(&mut self, kind: DialogKind, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.weak_entity();
        let dialog = cx.new(|cx| InputDialog::new(kind.clone(), panel, window, cx));
        self.dialog = Some(dialog.clone());
        let width = if kind == DialogKind::Filter { FILTER_DIALOG_WIDTH } else { NAME_DIALOG_WIDTH };
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(width, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        let input = dialog.read(cx).input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// `showCreateDialog`.
    pub fn open_create_dialog(&mut self, root: String, dir: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dialog(DialogKind::Create { root, dir }, window, cx);
    }

    /// `showRenameDialog`.
    pub fn open_rename_dialog(
        &mut self,
        folder: String,
        path: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_dialog(DialogKind::Rename { folder, path, name }, window, cx);
    }

    /// The filter settings dialog (the gear).
    pub fn open_filter_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dialog(DialogKind::Filter, window, cx);
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.take().is_some() {
            window.close_dialog(cx);
        }
        cx.notify();
    }

    /// The dialog's confirm (Enter or the button).
    fn dialog_confirmed(&mut self, kind: DialogKind, text: String, window: &mut Window, cx: &mut Context<Self>) {
        match kind {
            DialogKind::Filter => self.apply_filter(text, window, cx),
            DialogKind::Create { root, dir } => self.create_file(root, dir, text, window, cx),
            DialogKind::Rename { folder, path, name } => self.rename_file(folder, path, name, text, window, cx),
        }
    }

    fn confirm_delete(
        &mut self,
        folder: String,
        path: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, message) =
            (t(cx, "sqlFileTree.deleteFile"), t_args(cx, "sqlFileTree.deleteFileConfirm", &[("name", &name)]));
        let panel = cx.weak_entity();
        open_delete_confirm(
            title,
            message,
            DELETE_DIALOG_WIDTH,
            move |_, cx| {
                let (folder, path) = (folder.clone(), path.clone());
                let _ = panel.update(cx, |panel, cx| panel.delete_file(folder, path, cx));
            },
            window,
            cx,
        );
    }

    // ------------------------------------------------------------------ menus and clicks

    /// Runs a menu action as if its row was clicked (tests and the menu).
    pub fn run_action(&mut self, action: SqlFileAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            SqlFileAction::OpenFolder => self.pick_folder(window, cx),
            SqlFileAction::RefreshAll => self.refresh_all(cx),
            SqlFileAction::NewFile { root, dir } => self.open_create_dialog(root, dir, window, cx),
            SqlFileAction::Reveal(path) => self.reveal(&path, cx),
            SqlFileAction::CopyPath(path) => self.copy_path(&path, cx),
            SqlFileAction::ExpandAll(folder) => self.set_all_expanded(&folder, true, cx),
            SqlFileAction::CollapseAll(folder) => self.set_all_expanded(&folder, false, cx),
            SqlFileAction::ExpandSubtree { folder, dir } => self.subtree(&folder, &dir, true, cx),
            SqlFileAction::CollapseSubtree { folder, dir } => self.subtree(&folder, &dir, false, cx),
            SqlFileAction::RefreshFolder(folder) => self.refresh_folder(&folder, cx),
            SqlFileAction::RemoveFolder(folder) => self.remove_folder(&folder, cx),
            SqlFileAction::OpenFile(path) => cx.emit(SqlFilesEvent::OpenFile(path)),
            // `executeFile` (SFP:273-280), P3.8.
            SqlFileAction::ExecuteFile(path) => cx.emit(SqlFilesEvent::ExecuteFile(path)),
            SqlFileAction::RenameFile { folder, path, name } => self.open_rename_dialog(folder, path, name, window, cx),
            SqlFileAction::DeleteFile { folder, path, name } => self.confirm_delete(folder, path, name, window, cx),
        }
    }

    /// The menu for `target` at `position`.
    pub fn open_menu(
        &mut self,
        target: ContextTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder_known = match &target {
            ContextTarget::FolderHeader { folder } => self.folder_index(folder).is_some(),
            _ => true,
        };
        let items = {
            let translate = |key: &str| t(cx, key).to_string();
            menu_for(&target, !self.folders.is_empty(), folder_known, &translate)
        };
        self.context = Some(target);
        let menu = self.menu.clone();
        menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
        cx.notify();
    }

    /// The visible rows in selection order (`visibleItems`).
    fn visible_items(&self) -> Vec<ListItem> {
        let mut items = Vec::new();
        for folder in &self.folders {
            items.push(ListItem { kind: ItemType::FolderHeader, id: folder.path.clone() });
            if folder.collapsed {
                continue;
            }
            for entry in flat_tree(&folder.entries, &folder.expanded) {
                let kind = if entry.is_dir { ItemType::Dir } else { ItemType::File };
                items.push(ListItem { kind, id: entry.path });
            }
        }
        items
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (index, folder) in self.folders.iter().enumerate() {
            rows.push(Row::Header(index));
            if folder.collapsed {
                continue;
            }
            if folder.loading {
                rows.push(Row::Message(Message::Loading));
            } else if folder.entries.is_empty() {
                rows.push(Row::Message(Message::NoSqlFiles));
            } else {
                rows.extend(
                    flat_tree(&folder.entries, &folder.expanded).into_iter().map(|entry| Row::Entry(index, entry)),
                );
            }
        }
        rows
    }

    /// `handlePathClick`.
    fn path_clicked(&mut self, path: &str, kind: ItemType, folder: usize, event: &ClickEvent, cx: &mut Context<Self>) {
        let modifiers = event.modifiers();
        let intent = selection_intent(modifiers.shift, modifiers.platform || modifiers.control);
        let items = self.visible_items();
        if self.selection.click(path, kind, intent, &items) == ClickOutcome::Activate {
            match kind {
                ItemType::FolderHeader => self.folders[folder].collapsed = !self.folders[folder].collapsed,
                ItemType::Dir => self.toggle_expand(folder, path, cx),
                ItemType::File => cx.emit(SqlFilesEvent::OpenFile(path.to_string())),
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ rendering

    fn small_button(
        &self,
        id: String,
        icon: IconName,
        tip: SharedString,
        hover: gpui_kit::Rgba,
        theme: &DbxTheme,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = theme.muted_foreground;
        let selector = id.clone();
        with_tooltip(
            h_flex()
                .id(SharedString::from(id))
                .debug_selector(move || selector.clone())
                .size(ds(16.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(ds(4.))
                .text_color(muted)
                .cursor_pointer()
                .hover(move |style| style.text_color(hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    on_click(this, window, cx);
                }))
                .child(svg().path(icon.path()).size(ds(12.))),
            true,
            tip,
        )
        .into_any_element()
    }

    fn render_row(&mut self, index: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let (accent, accent_fg, muted) = (theme.accent, theme.accent_foreground, theme.muted_foreground);
        match row {
            Row::Message(message) => {
                let key = match message {
                    Message::Loading => "sqlFileTree.loading",
                    Message::NoSqlFiles => "sqlFileTree.noSqlFiles",
                };
                h_flex()
                    .debug_selector(move || format!("sql-files-message-{index}"))
                    .h(ds(ROW_HEIGHT))
                    .w_full()
                    .flex_shrink_0()
                    .px(ds(12.))
                    .items_center()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .child(t(cx, key))
                    .into_any_element()
            }
            Row::Header(folder_index) => {
                let folder = &self.folders[*folder_index];
                let path = folder.path.clone();
                let highlighted = self.selection.is_highlighted(&path);
                let collapsed = folder.collapsed;
                let (header_bg, hover_bg) = (with_opacity(theme.muted, 0.1), with_opacity(theme.accent, 0.4));
                let folder_index = *folder_index;
                let tips = (
                    t(cx, "sqlFileTree.refreshFolder"),
                    t(cx, "sqlFileTree.newSqlFile"),
                    t(cx, "sqlFileTree.revealInFileManager"),
                    t(cx, "sqlFileTree.removeFolder"),
                );
                let (refresh, new_file, reveal, remove) = (
                    self.small_button(
                        format!("sql-files-refresh-{index}"),
                        IconName::RefreshCw,
                        tips.0,
                        theme.foreground,
                        &theme,
                        {
                            let path = path.clone();
                            move |this, _, cx| this.refresh_folder(&path, cx)
                        },
                        cx,
                    ),
                    self.small_button(
                        format!("sql-files-new-{index}"),
                        IconName::FilePlus,
                        tips.1,
                        theme.foreground,
                        &theme,
                        {
                            let path = path.clone();
                            move |this, window, cx| this.open_create_dialog(path.clone(), path.clone(), window, cx)
                        },
                        cx,
                    ),
                    self.small_button(
                        format!("sql-files-reveal-{index}"),
                        IconName::FolderSearch,
                        tips.2,
                        theme.foreground,
                        &theme,
                        {
                            let path = path.clone();
                            move |this, _, cx| this.reveal(&path, cx)
                        },
                        cx,
                    ),
                    self.small_button(
                        format!("sql-files-remove-{index}"),
                        IconName::Trash2,
                        tips.3,
                        theme.destructive,
                        &theme,
                        {
                            let path = path.clone();
                            move |this, _, cx| this.remove_folder(&path, cx)
                        },
                        cx,
                    ),
                );
                let click_path = path.clone();
                let menu_path = path.clone();
                h_flex()
                    .id(("sql-files-row", index))
                    .debug_selector(move || format!("sql-files-header-{folder_index}"))
                    .h(ds(ROW_HEIGHT))
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(4.))
                    .px(ds(8.))
                    .text_size(ds(11.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_default()
                    .when(index > 0, |row| row.border_t_1().border_color(theme.border))
                    .when(highlighted, |row| row.bg(accent).text_color(accent_fg))
                    .when(!highlighted, |row| {
                        row.bg(header_bg).text_color(muted).hover(move |style| style.bg(hover_bg))
                    })
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.path_clicked(&click_path, ItemType::FolderHeader, folder_index, event, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.selection.active = Some(menu_path.clone());
                            this.open_menu(
                                ContextTarget::FolderHeader { folder: menu_path.clone() },
                                event.position,
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        svg()
                            .path(if collapsed { IconName::ChevronRight } else { IconName::ChevronDown }.path())
                            .size(ds(14.))
                            .flex_shrink_0()
                            .text_color(muted),
                    )
                    .child(
                        svg()
                            .path(IconName::FolderOpen.path())
                            .size(ds(14.))
                            .flex_shrink_0()
                            .text_color(tailwind("amber-500")),
                    )
                    .child(div().flex_shrink_0().truncate().child(folder_name(&path)))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(ds(10.))
                            .text_color(with_opacity(muted, 0.5))
                            .child(path.clone()),
                    )
                    .child(refresh)
                    .child(new_file)
                    .child(reveal)
                    .child(remove)
                    .into_any_element()
            }
            Row::Entry(folder_index, entry) => {
                let folder_index = *folder_index;
                let folder_path = self.folders[folder_index].path.clone();
                let highlighted = self.selection.is_highlighted(&entry.path);
                let expanded = self.folders[folder_index].expanded.contains(&entry.path);
                let hover_bg = with_opacity(theme.accent, 0.4);
                let (path, name, is_dir, depth) = (entry.path.clone(), entry.name.clone(), entry.is_dir, entry.depth);
                let kind = if is_dir { ItemType::Dir } else { ItemType::File };
                let click_path = path.clone();
                let menu = (path.clone(), name.clone(), folder_path.clone());
                let actions: Vec<AnyElement> = if is_dir {
                    let (root, dir) = (folder_path.clone(), path.clone());
                    vec![self.small_button(
                        format!("sql-files-new-{index}"),
                        IconName::FilePlus,
                        t(cx, "sqlFileTree.newSqlFile"),
                        theme.foreground,
                        &theme,
                        move |this, window, cx| this.open_create_dialog(root.clone(), dir.clone(), window, cx),
                        cx,
                    )]
                } else {
                    let (rename_folder, rename_path, rename_name) = (folder_path.clone(), path.clone(), name.clone());
                    let (delete_folder, delete_path, delete_name) = (folder_path.clone(), path.clone(), name.clone());
                    vec![
                        self.small_button(
                            format!("sql-files-rename-{index}"),
                            IconName::Pencil,
                            t(cx, "sqlFileTree.renameFile"),
                            theme.foreground,
                            &theme,
                            move |this, window, cx| {
                                this.open_rename_dialog(
                                    rename_folder.clone(),
                                    rename_path.clone(),
                                    rename_name.clone(),
                                    window,
                                    cx,
                                )
                            },
                            cx,
                        ),
                        self.small_button(
                            format!("sql-files-delete-{index}"),
                            IconName::Trash2,
                            t(cx, "sqlFileTree.deleteFile"),
                            theme.destructive,
                            &theme,
                            move |this, window, cx| {
                                this.confirm_delete(
                                    delete_folder.clone(),
                                    delete_path.clone(),
                                    delete_name.clone(),
                                    window,
                                    cx,
                                )
                            },
                            cx,
                        ),
                    ]
                };
                h_flex()
                    .id(("sql-files-row", index))
                    .debug_selector(move || format!("sql-files-entry-{index}"))
                    .h(ds(ROW_HEIGHT))
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(4.))
                    .pl(ds(depth as f32 * 16. + 8.))
                    .pr(ds(8.))
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .cursor_default()
                    .when(highlighted, |row| row.bg(accent).text_color(accent_fg))
                    .when(!highlighted, |row| row.hover(move |style| style.bg(hover_bg)))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.path_clicked(&click_path, kind, folder_index, event, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            let (path, name, folder) = menu.clone();
                            this.selection.active = Some(path.clone());
                            let target = if is_dir {
                                ContextTarget::Dir { folder, path }
                            } else {
                                ContextTarget::File { folder, path, name }
                            };
                            this.open_menu(target, event.position, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .children(if is_dir {
                        vec![
                            svg()
                                .path(if expanded { IconName::ChevronDown } else { IconName::ChevronRight }.path())
                                .size(ds(14.))
                                .flex_shrink_0()
                                .text_color(muted)
                                .into_any_element(),
                            svg()
                                .path(if expanded { IconName::FolderOpen } else { IconName::FolderClosed }.path())
                                .size(ds(16.))
                                .flex_shrink_0()
                                .text_color(tailwind("amber-500"))
                                .into_any_element(),
                        ]
                    } else {
                        vec![
                            div().w(ds(14.)).flex_shrink_0().into_any_element(),
                            svg()
                                .path(IconName::FileCode.path())
                                .size(ds(16.))
                                .flex_shrink_0()
                                .text_color(tailwind("blue-500"))
                                .into_any_element(),
                        ]
                    })
                    .child(div().min_w_0().flex_1().ml(ds(4.)).truncate().child(name))
                    .children(actions)
                    .into_any_element()
            }
        }
    }

    fn render_header(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let has_folders = !self.folders.is_empty();
        let button =
            |id: &'static str, icon: IconName| icon_button(id, icon, 20., 12., ButtonVariant::Ghost, false, theme);
        let filter = with_tooltip(
            button("sql-files-filter", IconName::Settings)
                .on_click(cx.listener(|this, _, window, cx| this.open_filter_dialog(window, cx))),
            true,
            t(cx, "sqlFileTree.filterSettings"),
        );
        let refresh = with_tooltip(
            button("sql-files-refresh-all", IconName::RefreshCw)
                .on_click(cx.listener(|this, _, _, cx| this.refresh_all(cx))),
            has_folders,
            t(cx, "sqlFileTree.refreshAll"),
        );
        let open = with_tooltip(
            button("sql-files-open-folder", IconName::FolderOpen)
                .on_click(cx.listener(|this, _, window, cx| this.pick_folder(window, cx))),
            true,
            t(cx, "sqlFileTree.openFolder"),
        );
        let close = with_tooltip(
            button("sql-files-close", IconName::X).on_click(cx.listener(|_, _, _, cx| cx.emit(SqlFilesEvent::Close))),
            true,
            t(cx, "sqlFileTree.closePanel"),
        );
        h_flex()
            .debug_selector(|| "sql-files-header".into())
            .h(ds(36.))
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .px(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .child(
                div()
                    .text_size(ds(13.))
                    .line_height(ds(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "sqlFileTree.title")),
            )
            .child(div().flex_1())
            .child(filter)
            .children(has_folders.then_some(refresh))
            .child(open)
            .child(close)
    }

    fn render_empty(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .debug_selector(|| "sql-files-empty".into())
            .size_full()
            .items_center()
            .justify_center()
            .gap(ds(8.))
            .p(ds(16.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(theme.muted_foreground)
            .child(
                svg()
                    .path(IconName::FolderOpen.path())
                    .size(ds(32.))
                    .text_color(with_opacity(theme.muted_foreground, 0.4)),
            )
            .child(t(cx, "sqlFileTree.noFolder"))
            .child(
                button_frame("sql-files-empty-open", ButtonVariant::Outline, false, theme)
                    .h(ds(28.))
                    .px(ds(10.))
                    .text_size(ds(12.))
                    .child(svg().path(IconName::FolderOpen.path()).size(ds(14.)).mr(ds(4.)))
                    .child(t(cx, "sqlFileTree.openFolder"))
                    .on_click(cx.listener(|this, _, window, cx| this.pick_folder(window, cx))),
            )
    }
}

/// `!x.trim()`.
fn js_blank(text: &str) -> bool {
    crate::query::rules::js_trim(text).is_empty()
}

impl gpui_kit::Render for SqlFilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let header = self.render_header(&theme, cx);
        let rows = Rc::new(self.rows());
        let body = if self.folders.is_empty() {
            self.render_empty(&theme, cx).into_any_element()
        } else {
            let list_rows = rows.clone();
            uniform_list(
                "sql-files-list",
                list_rows.len(),
                cx.processor(move |this, range: Range<usize>, _, cx| {
                    range
                        .filter_map(|ix| list_rows.get(ix).map(|row| (ix, row.clone())))
                        .map(|(ix, row)| this.render_row(ix, &row, cx))
                        .collect()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element()
        };
        v_flex()
            .id("sql-files-panel")
            .debug_selector(|| "sql-files-panel".into())
            .size_full()
            .overflow_hidden()
            .text_color(theme.foreground)
            .child(header)
            .child(
                div()
                    .id("sql-files-body")
                    .debug_selector(|| "sql-files-body".into())
                    .min_h_0()
                    .flex_1()
                    // `@click="handlePanelClick"` and the panel's own `@contextmenu`.
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selection.clear();
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.open_menu(ContextTarget::Panel, event.position, window, cx)
                        }),
                    )
                    .child(body),
            )
            // The context menu draws itself (deferred) while open.
            .child(self.menu.clone())
    }
}

// ---------------------------------------------------------------------------------------------
// The filter / create / rename dialog
// ---------------------------------------------------------------------------------------------

/// `DialogContent` of the filter settings (`sm:max-w-md`), the new file and the rename dialogs
/// (`sm:max-w-[380px]`): a title, an input and Cancel beside the confirm button.
pub struct InputDialog {
    kind: DialogKind,
    input: Entity<InputState>,
    panel: WeakEntity<SqlFilesPanel>,
    _subscription: Subscription,
}

impl InputDialog {
    fn new(kind: DialogKind, panel: WeakEntity<SqlFilesPanel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let initial = match &kind {
            DialogKind::Filter => current_filter(cx),
            DialogKind::Create { .. } => String::new(),
            DialogKind::Rename { name, .. } => rename_draft(name),
        };
        let placeholder = match &kind {
            DialogKind::Filter => Some(t(cx, "sqlFileTree.fileFilterPlaceholder")),
            _ => None,
        };
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx).default_value(initial);
            match placeholder {
                Some(placeholder) => state.placeholder(placeholder),
                None => state,
            }
        });
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            // `@keydown.enter` / `@keydown.enter.prevent`.
            InputEvent::PressEnter { .. } => this.confirm(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        InputDialog { kind, input, panel, _subscription: subscription }
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
    }

    fn blocked(&self, cx: &App) -> bool {
        self.kind != DialogKind::Filter && js_blank(&self.text(cx))
    }

    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked(cx) {
            return;
        }
        let (kind, text) = (self.kind.clone(), self.text(cx));
        let _ = self.panel.update(cx, |panel, cx| panel.dialog_confirmed(kind, text, window, cx));
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.panel.update(cx, |panel, cx| panel.close_dialog(window, cx));
    }
}

impl gpui_kit::Render for InputDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let filter = self.kind == DialogKind::Filter;
        let (title_key, confirm_key) = match &self.kind {
            DialogKind::Filter => ("sqlFileTree.filterSettings", "common.save"),
            DialogKind::Create { .. } => ("sqlFileTree.newSqlFile", "sqlFileTree.createFile"),
            DialogKind::Rename { .. } => ("sqlFileTree.renameFile", "sqlFileTree.renameFile"),
        };
        let description = match &self.kind {
            DialogKind::Filter => None,
            DialogKind::Create { .. } => Some(t(cx, "sqlFileTree.newSqlFileDescription")),
            DialogKind::Rename { .. } => Some(t(cx, "sqlFileTree.renameFileDescription")),
        };
        let disabled = self.blocked(cx);
        let confirm_button = if filter {
            text_button("sql-files-dialog-confirm", t(cx, confirm_key), ButtonVariant::Default, false, &theme)
        } else {
            text_button("sql-files-dialog-confirm", t(cx, confirm_key), ButtonVariant::Default, disabled, &theme)
                .h(ds(28.))
        }
        .when(!disabled, |button| button.on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))));
        let cancel_key = if filter { "common.cancel" } else { "dangerDialog.cancel" };
        let cancel = text_button("sql-files-dialog-cancel", t(cx, cancel_key), ButtonVariant::Outline, false, &theme)
            .when(!filter, |button| button.h(ds(28.)))
            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)));
        v_flex()
            .debug_selector(|| "sql-files-dialog".into())
            .relative()
            .w_full()
            .min_w_0()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex()
                    .p(ds(16.))
                    .gap(ds(16.))
                    .child(
                        v_flex()
                            .gap(ds(8.))
                            .child(
                                div()
                                    .debug_selector(|| "sql-files-dialog-title".into())
                                    .text_size(ds(16.))
                                    .line_height(ds(16.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t(cx, title_key)),
                            )
                            .children(description.map(|text| div().text_color(theme.muted_foreground).child(text))),
                    )
                    .child(if filter {
                        v_flex()
                            .gap(ds(8.))
                            .py(ds(8.))
                            .child(
                                div()
                                    .text_size(ds(14.))
                                    .line_height(ds(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(t(cx, "sqlFileTree.fileFilter")),
                            )
                            .child(
                                div().debug_selector(|| "sql-files-dialog-input".into()).child(text_input(&self.input)),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "sql-files-dialog-hint".into())
                                    .text_size(ds(12.))
                                    .line_height(ds(16.))
                                    .text_color(theme.muted_foreground)
                                    .child(t_args(
                                        cx,
                                        "sqlFileTree.fileFilterHint",
                                        &[("regex", FILE_FILTER_REGEX_EXAMPLE)],
                                    )),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .debug_selector(|| "sql-files-dialog-input".into())
                            .child(text_input(&self.input))
                            .into_any_element()
                    }),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .child(cancel)
                    .child(confirm_button),
            )
    }
}
