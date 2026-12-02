//! The SQL Library panel (`components/layout/SqlLibraryPanel.vue`, "SLP"), mounted in the right
//! panel host's `sqlLibrary` slot (P2.7 Task 9). The pure model (rows, search, selection, drag
//! rules, menus) is [`tree`]; this view draws it over the [`SavedSqlStore`].
//!
//! Library export, import and the local sync directory work (P3.8 Tasks 3 and 4). So do folders and
//! files, search, sorting, multi-select, drag and drop, inline rename, deletes, moves, Open and Open in
//! Current Database. Import is an event ([`SqlLibraryEvent::ImportDirectory`]) because the workspace
//! resolves each file's remembered connection; Choose and Disable Sync Directory run from the panel.
//!
//! What needs the rest of the app is an event ([`SqlLibraryEvent`]) or a snapshot the workspace
//! pushes ([`PanelContext`]): the connection names, the dirty tabs, the tab in front.

pub mod dialogs;
pub mod tree;

use crate::workspace::metrics::{ds, ds_px_cx, rem_scale};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, svg, uniform_list, AnyElement, App, Bounds, ClickEvent,
    Context, Entity, EventEmitter, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, SharedString, Subscription, UniformListScrollHandle, Window,
};

use self::dialogs::{open_delete_confirm, BATCH_DIALOG_WIDTH, DELETE_DIALOG_WIDTH};
use self::tree::{
    build_rows, collapse_all, connection_label, drop_action, drop_position, file_title_label, menu_for, row_indent,
    search_query, seed_collapsed, selection_intent, unique_name, ContextTarget, DropAction, DropKind, DropPosition,
    ItemKind, Library, MenuInputs, PanelAction, Row, RowInputs, RowModel, Selection, SortMode, DRAG_THRESHOLD,
    UNFILED_DROP_TARGET_ID,
};
use crate::connection_dialog::widgets::{icon_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::saved_sql::rules::{ensure_sql_extension, strip_sql_extension};
use crate::saved_sql::store::{SaveFileRequest, SavedSqlError};
use crate::saved_sql::SavedSqlStore;
use crate::services::Services;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// A row is `py-1.5` around a 13 px line (about 32 px).
pub const ROW_HEIGHT: f32 = 32.;
/// `toast(.., 5000)` of the failures, `2000` of the successes.
const FAILURE_TOAST_MS: u64 = 5_000;
const SUCCESS_TOAST_MS: u64 = 2_000;

/// What the panel asks of the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlLibraryEvent {
    Close,
    /// `openFile` (`SLP:728-736`): open the file (`current_target`: in the current database), then
    /// make its connection active and record the usage.
    OpenFile {
        id: String,
        current_target: bool,
    },
    /// `importDirectoryIntoLibrary(targetFolder)` (`SLP:198-252`): the workspace owns the target resolution
    /// (`resolveExternalSqlFileTarget`) and the size limit, so it runs the import.
    ImportDirectory {
        folder_id: Option<String>,
    },
}

/// The workspace's side of what the panel reads (`connectionStore`, `queryStore`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelContext {
    /// Saved connections: id and name.
    pub connections: Vec<(String, String)>,
    pub active_connection: Option<String>,
    /// Files with a dirty tab (`isFileDirty`).
    pub dirty_files: HashSet<String>,
    /// The tab in front is linked to this file (`activeSavedSqlId`).
    pub active_saved_sql_id: Option<String>,
    /// `hasCurrentSavedSqlExecutionTarget`.
    pub has_current_target: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingDrag {
    id: String,
    kind: ItemKind,
    start: Point<Pixels>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct DragState {
    pending: Option<PendingDrag>,
    /// The drag in progress: the dragged item, where the pointer is (the ghost).
    active: Option<(String, ItemKind, Point<Pixels>)>,
    /// `targetId`, its kind and `dropPosition`.
    target: Option<(String, DropKind, DropPosition)>,
}

pub struct SqlLibraryPanel {
    store: Entity<SavedSqlStore>,
    ctx: PanelContext,
    search: Entity<InputState>,
    search_text: String,
    sort: SortMode,
    collapsed: HashSet<String>,
    seeded: bool,
    selection: Selection,
    context: Option<ContextTarget>,
    menu: Entity<ContextMenu<PanelAction>>,
    renaming: Option<(ItemKind, String)>,
    rename_input: Entity<InputState>,
    drag: DragState,
    /// `suppressNextRowClick`: the click that ends a drag or starts a rename is ignored.
    suppress_click: Rc<Cell<bool>>,
    row_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SqlLibraryEvent> for SqlLibraryPanel {}

fn toast_failure(key: &str, error: &SavedSqlError, cx: &mut App) {
    let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
    let message = error.message(&translate);
    let text = t_args(cx, key, &[("message", &message)]);
    Toast::show(text, Duration::from_millis(FAILURE_TOAST_MS), cx);
}

impl SqlLibraryPanel {
    pub fn new(store: Entity<SavedSqlStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "grid.search");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let menu = cx.new(|_| ContextMenu::<PanelAction>::new());
        let subscriptions = vec![
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.subscribe_in(&search, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_text = input.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            cx.subscribe_in(&rename_input, window, |this, _, event: &InputEvent, window, cx| match event {
                // `@keydown.enter.prevent="confirmRename"`, `@blur="confirmRename"`.
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.confirm_rename(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&menu, window, |this, _, event: &ContextMenuEvent<PanelAction>, window, cx| match event {
                ContextMenuEvent::Activated(action) => this.menu_activated(action.clone(), window, cx),
                // `@close="clearContextTarget"`.
                ContextMenuEvent::Closed => {
                    this.context = None;
                    cx.notify();
                }
            }),
        ];
        SqlLibraryPanel {
            store,
            ctx: PanelContext::default(),
            search,
            search_text: String::new(),
            sort: SortMode::Folder,
            collapsed: HashSet::new(),
            seeded: false,
            selection: Selection::default(),
            context: None,
            menu,
            renaming: None,
            rename_input,
            drag: DragState::default(),
            suppress_click: Rc::new(Cell::new(false)),
            row_bounds: Rc::default(),
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    // ------------------------------------------------------------------ state

    /// The workspace pushes what changed (connections, dirty tabs, the tab in front).
    pub fn set_context(&mut self, ctx: PanelContext, cx: &mut Context<Self>) {
        if self.ctx == ctx {
            return;
        }
        // `watch(activeSavedSqlId, ...)`: the file of the tab in front is the active item.
        if ctx.active_saved_sql_id != self.ctx.active_saved_sql_id {
            match &ctx.active_saved_sql_id {
                Some(id) => self.selection.active = Some((ItemKind::File, id.clone())),
                None if self.selection.active.as_ref().is_some_and(|(kind, _)| *kind == ItemKind::File) => {
                    self.selection.active = None
                }
                None => {}
            }
        }
        self.ctx = ctx;
        cx.notify();
    }

    pub fn sort_mode(&self) -> SortMode {
        self.sort
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn search_text(&self) -> &str {
        &self.search_text
    }

    pub fn is_collapsed(&self, folder_id: &str) -> bool {
        self.collapsed.contains(folder_id)
    }

    pub fn renaming(&self) -> Option<&(ItemKind, String)> {
        self.renaming.as_ref()
    }

    pub fn menu(&self) -> &Entity<ContextMenu<PanelAction>> {
        &self.menu
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn rename_input(&self) -> &Entity<InputState> {
        &self.rename_input
    }

    fn connection_name(&self, id: &str) -> Option<String> {
        self.ctx.connections.iter().find(|(connection, _)| connection == id).map(|(_, name)| name.clone())
    }

    fn label_of_file(&self, file: &dbx_core::saved_sql::SavedSqlFile, cx: &App) -> String {
        connection_label(&file.connection_id, &|id| self.connection_name(id), &|key| t(cx, key).to_string())
    }

    /// The rows for the current search, sort and collapsed folders.
    pub fn row_model(&self, cx: &App) -> RowModel {
        let store = self.store.read(cx);
        let (folders, files) = (store.all_folders(), store.all_files());
        let label = |file: &dbx_core::saved_sql::SavedSqlFile| self.label_of_file(file, cx);
        build_rows(&RowInputs {
            library: Library { folders: &folders, files: &files },
            query: &search_query(&self.search_text),
            sort: self.sort,
            collapsed: &self.collapsed,
            label_of: &label,
            dragging_file: self.drag.active.as_ref().is_some_and(|(_, kind, _)| *kind == ItemKind::File),
        })
    }

    // ------------------------------------------------------------------ actions

    fn set_sort(&mut self, sort: SortMode, cx: &mut Context<Self>) {
        self.sort = sort;
        cx.notify();
    }

    /// `toggleFolder` (`SLP:406-419`): during a search a matching branch cannot be toggled.
    fn toggle_folder(&mut self, folder_id: &str, cx: &mut Context<Self>) {
        if self.suppress_click.get() {
            return;
        }
        if !search_query(&self.search_text).is_empty() {
            let model = self.row_model(cx);
            if model.rows.iter().any(|row| matches!(row, Row::Folder { id, .. } if id == folder_id)) {
                return;
            }
        }
        if !self.collapsed.remove(folder_id) {
            self.collapsed.insert(folder_id.to_string());
        }
        cx.notify();
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        let folders = self.store.read(cx).folders_in_tree_order();
        collapse_all(&folders, &mut self.collapsed);
        cx.notify();
    }

    /// Ignores the click that ends a drag or a rename start (`markSuppressedClick`).
    fn mark_suppressed_click(&mut self, cx: &mut Context<Self>) {
        self.suppress_click.set(true);
        let flag = self.suppress_click.clone();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(60)).await;
            flag.set(false);
        })
        .detach();
    }

    /// `openNewFolderInput`: a folder named `savedSql.newFolderDefault` is created and its name
    /// edited in place.
    pub fn new_folder(&mut self, parent: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let (connection_id, parent_known) = {
            let store = self.store.read(cx);
            let parent_folder = parent.as_deref().and_then(|id| store.folder(id));
            (
                parent_folder
                    .map(|folder| folder.connection_id.clone())
                    .or_else(|| self.ctx.connections.first().map(|(id, _)| id.clone())),
                parent.is_none() || parent_folder.is_some(),
            )
        };
        let Some(connection_id) = connection_id.filter(|_| parent_known) else { return };
        if let Some(parent) = &parent {
            self.collapsed.remove(parent);
        }
        let name = t(cx, "savedSql.newFolderDefault").to_string();
        let create =
            self.store.update(cx, |store, cx| store.create_folder(&connection_id, parent.as_deref(), &name, cx));
        cx.spawn_in(window, async move |this, cx| match create.await {
            Ok(folder) => {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.search.update(cx, |input, cx| input.set_value("", window, cx));
                    this.search_text.clear();
                    this.start_rename(ItemKind::Folder, &folder.id, window, cx);
                });
            }
            Err(error) => {
                let _ = cx.update(|_, cx| toast_failure("savedSql.createFolderFailed", &error, cx));
            }
        })
        .detach();
    }

    /// `openNewQueryInFolder` (`SLP:444-463`): an empty `new_query.sql` (a free name in the folder),
    /// then opened.
    pub fn new_query(&mut self, folder_id: Option<String>, cx: &mut Context<Self>) {
        let (connection_id, name) = {
            let store = self.store.read(cx);
            let folder = folder_id.as_deref().and_then(|id| store.folder(id));
            let connection = folder
                .map(|folder| folder.connection_id.clone())
                .or_else(|| self.ctx.active_connection.clone())
                .or_else(|| self.ctx.connections.first().map(|(id, _)| id.clone()));
            let mut taken: HashSet<String> = match &folder_id {
                Some(id) => store.files_in_folder(id),
                None => store.files_without_folder(),
            }
            .into_iter()
            .map(|file| file.name)
            .collect();
            (connection, unique_name("new_query.sql", &mut taken))
        };
        let Some(connection_id) = connection_id else { return };
        let save = self.store.update(cx, |store, cx| {
            store.save_file(
                SaveFileRequest {
                    id: None,
                    connection_id,
                    folder_id,
                    name,
                    database: String::new(),
                    catalog: None,
                    schema: None,
                    sql: String::new(),
                },
                cx,
            )
        });
        cx.spawn(async move |this, cx| match save.await {
            Ok(file) => {
                let _ =
                    this.update(cx, |_, cx| cx.emit(SqlLibraryEvent::OpenFile { id: file.id, current_target: false }));
            }
            Err(error) => {
                let _ = cx.update(|cx| toast_failure("savedSql.saveFailed", &error, cx));
            }
        })
        .detach();
    }

    /// `openFile` (`SLP:728-736`).
    pub fn open_file(&mut self, id: &str, current_target: bool, cx: &mut Context<Self>) {
        if self.suppress_click.get() {
            return;
        }
        cx.emit(SqlLibraryEvent::OpenFile { id: id.to_string(), current_target });
    }

    /// `startRenameFolder` / `startRenameFile`: the name (a file's without `.sql`) is edited in place.
    pub fn start_rename(&mut self, kind: ItemKind, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = {
            let store = self.store.read(cx);
            match kind {
                ItemKind::Folder => store.folder(id).map(|folder| folder.name.clone()),
                ItemKind::File => store.file(id).map(|file| strip_sql_extension(&file.name)),
            }
        };
        let Some(text) = text else { return };
        self.drag = DragState::default();
        self.selection.clear();
        self.mark_suppressed_click(cx);
        self.selection.active = Some((kind, id.to_string()));
        self.renaming = Some((kind, id.to_string()));
        self.rename_input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// `confirmRename` (`SLP:648-664`): an empty name does nothing; a file keeps `.sql`.
    fn confirm_rename(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, id)) = self.renaming.take() else { return };
        let name = crate::connections::js::trim(&self.rename_input.read(cx).value()).to_string();
        cx.notify();
        if name.is_empty() {
            return;
        }
        match kind {
            ItemKind::Folder => {
                let task = self.store.update(cx, |store, cx| store.rename_folder(&id, &name, cx));
                cx.spawn(async move |_, _| {
                    let _ = task.await;
                })
                .detach();
            }
            ItemKind::File => {
                let normalized = ensure_sql_extension(&name);
                let task = self.store.update(cx, |store, cx| store.rename_file(&id, &normalized, cx));
                cx.spawn(async move |_, cx| {
                    if let Err(error) = task.await {
                        let _ = cx.update(|cx| toast_failure("savedSql.renameFailed", &error, cx));
                    }
                })
                .detach();
            }
        }
    }

    /// `cancelRename`.
    pub fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            cx.notify();
        }
    }

    fn confirm_delete(&mut self, kind: ItemKind, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = {
            let store = self.store.read(cx);
            match kind {
                ItemKind::Folder => store.folder(id).map(|folder| folder.name.clone()),
                ItemKind::File => store.file(id).map(|file| file.name.clone()),
            }
        };
        let Some(name) = name else { return };
        let (title_key, message_key) = match kind {
            ItemKind::Folder => ("savedSql.deleteFolder", "savedSql.deleteFolderConfirm"),
            ItemKind::File => ("savedSql.deleteFile", "savedSql.deleteFileConfirm"),
        };
        let (title, message) = (t(cx, title_key), t_args(cx, message_key, &[("name", &name)]));
        let (store, id) = (self.store.clone(), id.to_string());
        open_delete_confirm(
            title,
            message,
            DELETE_DIALOG_WIDTH,
            move |_, cx| {
                // `executeDelete`.
                let task = store.update(cx, |store, cx| match kind {
                    ItemKind::Folder => store.delete_folder(&id, cx),
                    ItemKind::File => store.delete_files(std::slice::from_ref(&id), cx),
                });
                cx.spawn(async move |_| {
                    let _ = task.await;
                })
                .detach();
            },
            window,
            cx,
        );
    }

    fn confirm_batch_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.has_selection() {
            return;
        }
        let count = self.selection.count().to_string();
        let (title, message) =
            (t(cx, "sqlLibrary.batchDelete"), t_args(cx, "sqlLibrary.batchDeleteConfirm", &[("count", &count)]));
        let (store, panel) = (self.store.clone(), cx.entity());
        let (mut files, mut folders): (Vec<String>, Vec<String>) =
            (self.selection.files.iter().cloned().collect(), self.selection.folders.iter().cloned().collect());
        files.sort();
        folders.sort();
        open_delete_confirm(
            title,
            message,
            BATCH_DIALOG_WIDTH,
            move |_, cx| {
                // `executeBatchDelete`: the files first, then the folders (a folder takes its files with it).
                let (files, folders) = (files.clone(), folders.clone());
                let total = files.len() + folders.len();
                let deleting = store.update(cx, |store, cx| store.delete_files(&files, cx));
                let (store, panel) = (store.clone(), panel.clone());
                cx.spawn(async move |cx| {
                    let _ = deleting.await;
                    for folder in folders {
                        let task = store.update(cx, |store, cx| store.delete_folder(&folder, cx));
                        let _ = task.await;
                    }
                    let _ = panel.update(cx, |panel, cx| {
                        panel.selection.clear();
                        cx.notify();
                    });
                    let _ = cx.update(|cx| {
                        let text = t_args(cx, "sqlLibrary.batchDeleteSuccess", &[("count", &total.to_string())]);
                        Toast::show(text, Duration::from_millis(SUCCESS_TOAST_MS), cx);
                    });
                })
                .detach();
            },
            window,
            cx,
        );
    }

    /// `moveFilesToFolder` (`SLP:716-726`).
    fn move_files(&mut self, ids: Vec<String>, folder: Option<String>, cx: &mut Context<Self>) {
        let movable: Vec<String> = {
            let store = self.store.read(cx);
            let mut unique: Vec<String> = Vec::new();
            for id in ids {
                if store.file(&id).is_some() && !unique.contains(&id) {
                    unique.push(id);
                }
            }
            unique
        };
        if movable.is_empty() {
            return;
        }
        let count = movable.len().to_string();
        let task = self.store.update(cx, |store, cx| store.move_files(&movable, folder.as_deref(), cx));
        cx.spawn(async move |this, cx| match task.await {
            Ok(()) => {
                let _ = this.update(cx, |this, cx| {
                    this.selection.clear();
                    cx.notify();
                });
                let _ = cx.update(|cx| {
                    Toast::show(
                        t_args(cx, "sqlLibrary.moveSuccess", &[("count", &count)]),
                        Duration::from_millis(SUCCESS_TOAST_MS),
                        cx,
                    )
                });
            }
            Err(error) => {
                let _ = cx.update(|cx| toast_failure("sqlLibrary.moveFailed", &error, cx));
            }
        })
        .detach();
    }

    /// `openSqlStorageDirectory` (`SLP:287-303`): the sync directory, revealed; without one a toast
    /// says to set it first.
    fn open_storage_directory(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else { return };
        // The settings read and the directory creation both run on the runtime, never on the UI thread.
        let load = crate::services::runtime().map(|runtime| {
            runtime.spawn(async move {
                let settings = storage.load_desktop_settings().await?;
                let dir = settings.saved_sql_sync_dir.as_deref().map(str::trim).filter(|dir| !dir.is_empty());
                let Some(dir) = dir else { return Ok(None) };
                let path = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&path).map_err(|error| error.to_string())?;
                Ok(Some(path))
            })
        });
        cx.spawn(async move |_, cx| {
            let outcome: Result<Option<std::path::PathBuf>, String> = match load {
                Ok(task) => task.await.map_err(|error| error.to_string()).and_then(|result| result),
                Err(error) => Err(error),
            };
            let _ = cx.update(|cx| match outcome {
                Ok(Some(path)) => cx.reveal_path(&path),
                Ok(None) => Toast::show(t(cx, "sqlLibrary.noSyncDirectory"), Duration::from_millis(3_000), cx),
                Err(message) => Toast::show(
                    t_args(cx, "sqlLibrary.openDirectoryFailed", &[("message", &message)]),
                    Duration::from_millis(FAILURE_TOAST_MS),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Runs a menu action as if its row was clicked (tests and the workspace).
    pub fn run_action(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        self.menu_activated(action, window, cx);
    }

    fn menu_activated(&mut self, action: PanelAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            PanelAction::NewFolder(parent) => self.new_folder(parent, window, cx),
            PanelAction::NewQuery(folder) => self.new_query(folder, cx),
            PanelAction::OpenStorageDirectory => self.open_storage_directory(cx),
            PanelAction::OpenFile(id) => self.open_file(&id, false, cx),
            PanelAction::OpenFileInCurrent(id) => self.open_file(&id, true, cx),
            PanelAction::MoveFiles { ids, folder } => self.move_files(ids, folder, cx),
            PanelAction::RenameFile(id) => self.start_rename(ItemKind::File, &id, window, cx),
            PanelAction::RenameFolder(id) => self.start_rename(ItemKind::Folder, &id, window, cx),
            PanelAction::DeleteFile(id) => self.confirm_delete(ItemKind::File, &id, window, cx),
            PanelAction::DeleteFolder(id) => self.confirm_delete(ItemKind::Folder, &id, window, cx),
            PanelAction::BatchDelete => self.confirm_batch_delete(window, cx),
            PanelAction::ClearSelection => {
                self.selection.clear();
                cx.notify();
            }
            PanelAction::ExportFile(id) => {
                crate::saved_sql::library_io::export_saved_sql_file(self.store.clone(), id, cx)
            }
            PanelAction::ExportFolder(folder) => {
                crate::saved_sql::library_io::export_saved_sql_folder(self.store.clone(), folder, cx)
            }
            PanelAction::ImportDirectory(folder_id) => cx.emit(SqlLibraryEvent::ImportDirectory { folder_id }),
            PanelAction::ChooseSyncDirectory => crate::saved_sql::sync::choose_sync_directory(self.store.clone(), cx),
            PanelAction::DisableSyncDirectory => crate::saved_sql::sync::disable_sync_directory(self.store.clone(), cx),
        }
    }

    /// The menu for `target`; the pointer's right press on a row, or on the empty area (`panel`).
    pub fn open_menu(
        &mut self,
        target: ContextTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = {
            let store = self.store.read(cx);
            // `settingsStore.desktopSettings.saved_sql_sync_dir` (`SLP:880-883`), cached by the store (R7).
            let sync_dir_set = store.sync_dir().is_some();
            let (folders, files) = (store.all_folders(), store.all_files());
            let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
            menu_for(
                &target,
                &MenuInputs {
                    library: Library { folders: &folders, files: &files },
                    selection: &self.selection,
                    has_current_target: self.ctx.has_current_target,
                    sync_dir_set,
                    translate: &translate,
                },
            )
        };
        self.context = Some(target);
        let menu = self.menu.clone();
        menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
        cx.notify();
    }

    // ------------------------------------------------------------------ clicks and drags

    /// `handleFileClick` / `handleFolderClick`.
    fn row_clicked(&mut self, kind: ItemKind, id: &str, event: &ClickEvent, cx: &mut Context<Self>) {
        if self.suppress_click.get() {
            return;
        }
        let modifiers = event.modifiers();
        let intent = selection_intent(modifiers.shift, modifiers.platform || modifiers.control);
        let model = self.row_model(cx);
        let plain = self.selection.click(kind, id, intent, &model.selectable);
        if plain {
            match kind {
                ItemKind::File => self.open_file(id, false, cx),
                ItemKind::Folder => self.toggle_folder(id, cx),
            }
        }
        cx.notify();
    }

    /// `handleDragMouseDown`: a press starts a pending drag unless a selection, a modifier or the
    /// rename input is involved.
    fn drag_mouse_down(&mut self, kind: ItemKind, id: &str, event: &MouseDownEvent) {
        if self.selection.has_selection()
            || event.modifiers.shift
            || event.modifiers.platform
            || event.modifiers.control
            || self.renaming.as_ref().is_some_and(|(_, renaming)| renaming == id)
        {
            return;
        }
        self.drag.pending = Some(PendingDrag { id: id.to_string(), kind, start: event.position });
    }

    /// `onDocumentMouseMove`: a pending drag starts after [`DRAG_THRESHOLD`]; an active one moves the
    /// ghost and finds the row under the pointer (`updateDropTarget`).
    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some(pending) = self.drag.pending.clone() {
            // The threshold is design px (R1).
            let s = rem_scale(cx);
            let (dx, dy) =
                (f32::from(event.position.x - pending.start.x) / s, f32::from(event.position.y - pending.start.y) / s);

            if dx.abs() < DRAG_THRESHOLD && dy.abs() < DRAG_THRESHOLD {
                return;
            }
            self.drag.pending = None;
            self.drag.active = Some((pending.id, pending.kind, event.position));
        }
        let Some((dragged, kind, _)) = self.drag.active.clone() else { return };
        self.drag.active = Some((dragged.clone(), kind, event.position));
        let model = self.row_model(cx);
        let bounds = self.row_bounds.borrow();
        let target = model.rows.iter().find_map(|row| {
            let rect = bounds.get(row.id())?;
            if !rect.contains(&event.position) || row.id() == dragged {
                return None;
            }
            let drop_kind = match row {
                Row::Folder { .. } => DropKind::Folder,
                Row::File { .. } => DropKind::File,
                Row::Unfiled => DropKind::Unfiled,
            };
            let y = f32::from(event.position.y - rect.origin.y);
            let position = drop_position(kind, drop_kind, y, f32::from(rect.size.height))?;
            Some((row.id().to_string(), drop_kind, position))
        });
        drop(bounds);
        self.drag.target = target;
        cx.notify();
    }

    /// `onDocumentMouseUp`: a finished drag drops (and swallows the click).
    fn mouse_released(&mut self, cx: &mut Context<Self>) {
        let drag = std::mem::take(&mut self.drag);
        let Some((dragged, kind, _)) = drag.active else {
            cx.notify();
            return;
        };
        self.mark_suppressed_click(cx);
        cx.notify();
        let Some((target, drop_kind, position)) = drag.target else { return };
        let Some(action) = drop_action((kind, &dragged), (drop_kind, &target), position) else { return };
        let task = self.store.update(cx, |store, cx| match action {
            DropAction::ReorderFolders { dragged, target, side } => store.reorder_folders(&dragged, &target, side, cx),
            DropAction::MoveFolder { dragged, parent } => store.move_folder(&dragged, Some(&parent), cx),
            DropAction::MoveFile { dragged, folder } => store.move_files(&[dragged], folder.as_deref(), cx),
            DropAction::ReorderFiles { dragged, target, side } => store.reorder_files(&dragged, &target, side, cx),
        });
        cx.spawn(async move |_, cx| {
            if let Err(error) = task.await {
                let _ = cx.update(|cx| toast_failure("sqlLibrary.moveFailed", &error, cx));
            }
        })
        .detach();
    }

    /// Whether a drag is in progress (tests).
    pub fn is_dragging(&self) -> bool {
        self.drag.active.is_some()
    }

    // ------------------------------------------------------------------ rendering

    fn render_row(&mut self, index: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let tree_mode = self.sort == SortMode::Folder;
        let (kind, id, depth) = match row {
            Row::Folder { id, depth, .. } => (ItemKind::Folder, id.clone(), *depth),
            Row::File { id, depth } => (ItemKind::File, id.clone(), *depth),
            Row::Unfiled => return self.render_unfiled(index, &theme, cx),
        };
        let selected = self.selection.is_selected(kind, &id);
        let active = self.selection.is_active(kind, &id);
        let context_open = match (&self.context, kind) {
            (Some(ContextTarget::File(open)), ItemKind::File)
            | (Some(ContextTarget::Folder(open)), ItemKind::Folder) => *open == id,
            _ => false,
        };
        let highlighted = selected || active || context_open;
        let dragging_this = self.drag.active.as_ref().is_some_and(|(dragged, _, _)| *dragged == id);
        let drop_state =
            self.drag.target.as_ref().filter(|(target, _, _)| *target == id).map(|(_, _, position)| *position);
        let renaming = self.renaming.as_ref().is_some_and(|(k, renaming)| *k == kind && *renaming == id);
        let hover = with_opacity(theme.accent, 0.4);
        let selector = format!("sql-library-row-{index}");
        let probe_cell = self.row_bounds.clone();
        let probe_id = id.clone();
        let left_pad = if tree_mode { row_indent(depth) } else { 8. };
        let (accent, accent_fg, primary) = (theme.accent, theme.accent_foreground, theme.primary);

        let mut row_el = h_flex()
            .id(("sql-library-row", index))
            .debug_selector(move || selector.clone())
            .relative()
            .h(ds(ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .pl(ds(left_pad))
            .pr(ds(8.))
            .text_size(ds(13.))
            .line_height(ds(20.))
            .cursor_default()
            .when(dragging_this, |row| row.opacity(0.5))
            .when(drop_state == Some(DropPosition::Inside), |row| {
                row.border_1().border_color(with_opacity(primary, 0.5)).bg(with_opacity(primary, 0.05))
            })
            .when(drop_state != Some(DropPosition::Inside) && highlighted, |row| row.bg(accent).text_color(accent_fg))
            .when(drop_state != Some(DropPosition::Inside) && !highlighted, |row| {
                row.hover(move |style| style.bg(hover))
            })
            .child(
                canvas(
                    move |bounds, _, _| {
                        probe_cell.borrow_mut().insert(probe_id.clone(), bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        row_el = row_el
            .on_mouse_down(MouseButton::Left, {
                let id = id.clone();
                cx.listener(move |this, event: &MouseDownEvent, _, _| this.drag_mouse_down(kind, &id, event))
            })
            .on_mouse_down(MouseButton::Right, {
                let id = id.clone();
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let target = match kind {
                        ItemKind::File => ContextTarget::File(id.clone()),
                        ItemKind::Folder => ContextTarget::Folder(id.clone()),
                    };
                    this.open_menu(target, event.position, window, cx);
                    cx.stop_propagation();
                })
            })
            .on_click({
                let id = id.clone();
                cx.listener(move |this, event: &ClickEvent, _, cx| this.row_clicked(kind, &id, event, cx))
            })
            .when(drop_state == Some(DropPosition::Before), |row| {
                row.child(div().absolute().left(ds(8.)).right(ds(8.)).top_0().border_t_2().border_color(primary))
            })
            .when(drop_state == Some(DropPosition::After), |row| {
                row.child(div().absolute().left(ds(8.)).right(ds(8.)).bottom_0().border_b_2().border_color(primary))
            });

        let store = self.store.read(cx);
        match row {
            Row::Folder { expanded, count, .. } => {
                let name = store.folder(&id).map(|folder| folder.name.clone()).unwrap_or_default();
                let icon = if *expanded && tree_mode { IconName::FolderOpen } else { IconName::FolderClosed };
                let subfolder_tip = t(cx, "savedSql.newSubfolder");
                let muted = theme.muted_foreground;
                let add_id = id.clone();
                let add = with_tooltip(
                    h_flex()
                        .id(("sql-library-subfolder", index))
                        .debug_selector(move || format!("sql-library-subfolder-{index}"))
                        .size(ds(20.))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .rounded(ds(4.))
                        .text_color(with_opacity(muted, 0.7))
                        .cursor_pointer()
                        .hover(move |style| style.bg(accent).text_color(theme.foreground))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.new_folder(Some(add_id.clone()), window, cx);
                        }))
                        .child(svg().path(IconName::FolderPlus.path()).size(ds(14.))),
                    true,
                    subfolder_tip,
                );
                row_el
                    .child(svg().path(icon.path()).size(ds(16.)).flex_shrink_0().text_color(tailwind("amber-500")))
                    .child(if renaming {
                        self.render_rename_input(&theme).into_any_element()
                    } else {
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap(ds(4.))
                            .child(div().min_w_0().truncate().child(name))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(if highlighted { accent_fg } else { muted })
                                    .child(format!("({count})")),
                            )
                            .into_any_element()
                    })
                    .when(!renaming, |row| row.child(add))
                    .into_any_element()
            }
            Row::File { .. } => {
                let (name, dirty, label) = match store.file(&id) {
                    Some(file) => (file.name.clone(), self.ctx.dirty_files.contains(&id), self.label_of_file(file, cx)),
                    None => (String::new(), false, String::new()),
                };
                let muted = if highlighted { accent_fg } else { theme.muted_foreground };
                let title = file_title_label(&name, dirty);
                row_el
                    .child(
                        svg()
                            .path(IconName::FileText.path())
                            .size(ds(14.))
                            .flex_shrink_0()
                            .text_color(tailwind("blue-400")),
                    )
                    .children(dirty.then(|| {
                        div()
                            .flex_shrink_0()
                            .w(ds(8.))
                            .text_size(ds(13.))
                            .font_weight(FontWeight::BOLD)
                            .opacity(0.9)
                            .child("*")
                    }))
                    .child(if renaming {
                        self.render_rename_input(&theme).into_any_element()
                    } else {
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .when(dirty, |label| label.italic().font_weight(FontWeight::BOLD))
                            .child(if dirty { SharedString::from(name.clone()) } else { title.clone() })
                            .into_any_element()
                    })
                    .child(
                        div()
                            .min_w_0()
                            .max_w(relative_percent(45.))
                            .flex_shrink_0()
                            .truncate()
                            .text_color(muted)
                            .child(format!("[{label}]")),
                    )
                    .into_any_element()
            }
            Row::Unfiled => unreachable!("handled above"),
        }
    }

    /// The "Unfiled" drop header (`text-[10px] font-medium uppercase text-muted-foreground`).
    fn render_unfiled(&mut self, index: usize, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let over = self.drag.target.as_ref().is_some_and(|(id, _, _)| id == UNFILED_DROP_TARGET_ID);
        let cell = self.row_bounds.clone();
        let primary = theme.primary;
        div()
            .id(("sql-library-unfiled", index))
            .debug_selector(|| "sql-library-unfiled".into())
            .relative()
            .h(ds(ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .px(ds(8.))
            .flex()
            .items_center()
            .text_size(ds(10.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .when(over, |row| row.border_1().border_color(with_opacity(primary, 0.5)).bg(with_opacity(primary, 0.05)))
            .child(
                canvas(
                    move |bounds, _, _| {
                        cell.borrow_mut().insert(UNFILED_DROP_TARGET_ID.to_string(), bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(t(cx, "sqlLibrary.unfiled").to_uppercase())
            .into_any_element()
    }

    /// The input drawn in place of a name (`min-w-0 flex-1 rounded border border-primary/50 bg-transparent px-1 text-[13px]`).
    fn render_rename_input(&self, theme: &DbxTheme) -> impl IntoElement {
        div()
            .debug_selector(|| "sql-library-rename-input".into())
            .min_w_0()
            .flex_1()
            .h(ds(22.))
            .px(ds(4.))
            .rounded(ds(4.))
            .border_1()
            .border_color(with_opacity(theme.primary, 0.5))
            .overflow_hidden()
            .id("sql-library-rename-field")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(Input::new(&self.rename_input).appearance(false).bordered(false).h_full().text_size(ds(13.)))
    }

    fn render_header(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let has_folder = !self.store.read(cx).library().folders.is_empty();
        let date = self.sort == SortMode::Date;
        let muted = theme.muted_foreground;
        let sort_tip = if date { t(cx, "sqlLibrary.sortByFolder") } else { t(cx, "sqlLibrary.sortByDate") };
        let collapse_enabled = has_folder && !date;
        let button = |id: &'static str, icon: IconName, enabled: bool| {
            icon_button(id, icon, 20., 12., ButtonVariant::Ghost, !enabled, theme)
        };
        let collapse = with_tooltip(
            button("sql-library-collapse-all", IconName::ChevronsDownUp, collapse_enabled)
                .when(collapse_enabled, |b| b.on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx)))),
            has_folder,
            t(cx, "sqlLibrary.collapseAll"),
        );
        let sort = with_tooltip(
            icon_button(
                "sql-library-sort",
                IconName::ArrowDownWideNarrow,
                20.,
                12.,
                ButtonVariant::Ghost,
                false,
                theme,
            )
            .when(date, |b| b.text_color(theme.primary))
            .on_click(cx.listener(|this, _, _, cx| {
                let next = if this.sort == SortMode::Folder { SortMode::Date } else { SortMode::Folder };
                this.set_sort(next, cx);
            })),
            true,
            sort_tip,
        );
        let new_folder = with_tooltip(
            button("sql-library-new-folder", IconName::FolderPlus, true)
                .on_click(cx.listener(|this, _, window, cx| this.new_folder(None, window, cx))),
            true,
            t(cx, "savedSql.newFolder"),
        );
        // `SLP:1182-1186`: Import Local Folder, then Export Library (`SLP:1187-1191`).
        let import = with_tooltip(
            button("sql-library-import", IconName::Download, true)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SqlLibraryEvent::ImportDirectory { folder_id: None }))),
            true,
            t(cx, "sqlLibrary.importDirectory"),
        );
        let export = with_tooltip(
            button("sql-library-export", IconName::Upload, true).on_click(cx.listener(|this, _, _, cx| {
                crate::saved_sql::library_io::export_saved_sql_folder(this.store.clone(), None, cx)
            })),
            true,
            t(cx, "sqlLibrary.exportLibrary"),
        );
        let close = with_tooltip(
            button("sql-library-close", IconName::X, true)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SqlLibraryEvent::Close))),
            true,
            t(cx, "common.close"),
        );
        let help = with_tooltip(
            div()
                .id("sql-library-help")
                .debug_selector(|| "sql-library-help".into())
                .size(ds(16.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .text_color(muted)
                .hover({
                    let foreground = theme.foreground;
                    move |style| style.text_color(foreground)
                })
                .child(svg().path(IconName::CircleQuestionMark.path()).size(ds(14.))),
            true,
            t(cx, "sqlLibrary.storageHelp"),
        );
        h_flex()
            .debug_selector(|| "sql-library-header".into())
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
                    .child(t(cx, "sqlLibrary.title")),
            )
            .child(help)
            .children(self.selection.has_selection().then(|| {
                div()
                    .debug_selector(|| "sql-library-selection-count".into())
                    .ml(ds(4.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .child(format!("({})", self.selection.count()))
            }))
            .child(div().flex_1())
            .child(collapse)
            .child(sort)
            .child(new_folder)
            .child(import)
            .child(export)
            .child(close)
    }

    fn render_search(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = theme.muted_foreground;
        let has_text = !self.search_text.is_empty();
        div()
            .debug_selector(|| "sql-library-search".into())
            .flex_shrink_0()
            .px(ds(8.))
            .py(ds(4.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .left(ds(8.))
                            .top(ds(6.))
                            .child(svg().path(IconName::Search.path()).size(ds(12.)).text_color(muted)),
                    )
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .bordered(true)
                            .h(ds(24.))
                            .pl(ds(28.))
                            .pr(ds(24.))
                            .rounded(ds(4.))
                            .text_size(ds(13.)),
                    )
                    .children(has_text.then(|| {
                        let foreground = theme.foreground;
                        div()
                            .id("sql-library-search-clear")
                            .absolute()
                            .right(ds(6.))
                            .top(ds(6.))
                            .cursor_pointer()
                            .text_color(muted)
                            .hover(move |style| style.text_color(foreground))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.search.update(cx, |input, cx| input.set_value("", window, cx));
                                this.search_text.clear();
                                cx.notify();
                            }))
                            .child(svg().path(IconName::X.path()).size(ds(12.)))
                    })),
            )
    }
}

/// `max-w-[45%]` of a row.
fn relative_percent(percent: f32) -> gpui_kit::Length {
    gpui_kit::relative(percent / 100.).into()
}

impl gpui_kit::Render for SqlLibraryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        // `watch(allFolders ids)`: the first time the library has folders they all start collapsed.
        {
            let folders = self.store.read(cx).all_folders();
            seed_collapsed(&mut self.seeded, &folders, &mut self.collapsed);
        }
        let model = self.row_model(cx);
        let header = self.render_header(&theme, cx);
        let search = self.render_search(&theme, cx);
        let muted = theme.muted_foreground;
        let rows = Rc::new(model.rows.clone());
        let list = (!rows.is_empty()).then(|| {
            let rows = rows.clone();
            uniform_list(
                "sql-library-list",
                rows.len(),
                cx.processor(move |this, range: Range<usize>, _, cx| {
                    range
                        .filter_map(|ix| rows.get(ix).map(|row| (ix, row.clone())))
                        .map(|(ix, row)| this.render_row(ix, &row, cx))
                        .collect()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
        });
        let body = v_flex()
            .id("sql-library-body")
            .debug_selector(|| "sql-library-body".into())
            .min_h_0()
            .flex_1()
            .py(ds(4.))
            // `@click.self="clearPanelSelection"` and `@contextmenu` on the empty area.
            .on_click(cx.listener(|this, _, _, cx| {
                this.selection.clear_all();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(ContextTarget::Panel, event.position, window, cx)
                }),
            )
            .children(list)
            .children((!model.has_any_visible).then(|| {
                v_flex()
                    .debug_selector(|| "sql-library-empty".into())
                    .h_full()
                    .items_center()
                    .justify_center()
                    .gap(ds(8.))
                    .text_color(muted)
                    .child(svg().path(IconName::Library.path()).size(ds(32.)).opacity(0.3))
                    .child(div().text_size(ds(13.)).line_height(ds(20.)).child(t(cx, "sqlLibrary.empty")))
            }));

        // The drag ghost (`createDragGhost`): the name, 24 px tall, 220 px at most, following the pointer.
        let ghost = self.drag.active.as_ref().map(|(id, kind, position)| {
            let store = self.store.read(cx);
            let name = match kind {
                ItemKind::File => store.file(id).map(|file| file.name.clone()),
                ItemKind::Folder => store.folder(id).map(|folder| folder.name.clone()),
            }
            .unwrap_or_default();
            deferred(
                anchored().position(point(position.x + ds_px_cx(8., cx), position.y - ds_px_cx(12., cx))).child(
                    div()
                        .debug_selector(|| "sql-library-drag-ghost".into())
                        .max_w(ds(220.))
                        .h(ds(24.))
                        .px(ds(8.))
                        .rounded(ds(4.))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .opacity(0.9)
                        .text_size(ds(13.))
                        .line_height(ds(24.))
                        .truncate()
                        .child(name),
                ),
            )
            .with_priority(3)
        });

        v_flex()
            .id("sql-library-panel")
            .debug_selector(|| "sql-library-panel".into())
            .size_full()
            .overflow_hidden()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| this.mouse_moved(event, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.mouse_released(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.mouse_released(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                // `@keydown.escape.prevent="cancelRename"`.
                if event.keystroke.key == "escape" && this.renaming.is_some() {
                    this.cancel_rename(cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .child(search)
            .child(body)
            .children(ghost)
            .child(self.menu.clone())
    }
}
