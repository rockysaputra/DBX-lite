//! `components/transfer/TransferTaskTree.vue` (`TTT`): the saved-task tree of the Data Transfer dialog's
//! left pane. A header with New task and New folder, a search box, folder rows (count, expand, nested
//! indent), root tasks under an "Ungrouped" drop header, inline rename, a delete confirm, context menus
//! and a mouse drag with a 5 px threshold (before / after / inside).
//!
//! The pure half (rows, search, drop rules, menus) is at the top and tested without a window. The view
//! draws it over the [`TransferTaskStore`]; what needs the dialog is a [`TaskTreeEvent`]. The delete
//! confirm is a [`choice_prompt`](crate::widgets::choice_prompt) (R10), above the dialog.
//!
//! Unlike the SQL Library panel (`panels/sql_library`): folders start expanded and a search does not
//! change what is expanded, there is no multi-select, a folder drops in thirds, a task in halves, new
//! folder names count `base`, `base1`, `base2`, and a name conflict reads `transfer.tasks.nameConflict`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, svg, uniform_list, AnyElement, App, Bounds, ClickEvent,
    Context, Entity, EventEmitter, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, SharedString, Subscription, UniformListScrollHandle, Window,
};

use super::library::{DropPosition as LibraryDrop, LibraryError, TransferTask, TransferTaskLibrary};
use super::library_store::{LibraryOp, LibraryOutcome, TransferTaskStore};
use crate::connection_dialog::widgets::{icon_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::choice_prompt::{ask_choice, ChoicePrompt, ChoiceTone};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};
use crate::workspace::metrics::{ds, ds_px_cx, rem_scale};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// `UNFILED_DROP_TARGET_ID`.
pub const UNFILED_DROP_TARGET_ID: &str = "__transfer-task-unfiled__";
/// `DRAG_THRESHOLD`: the pointer moves this far before a press becomes a drag.
pub const DRAG_THRESHOLD: f32 = 5.;
/// A row is `py-1.5` around a 13 px line of 20 px.
pub const ROW_HEIGHT: f32 = 32.;
/// `sm:max-w-[380px]` of the delete confirm.
pub const DELETE_PROMPT_WIDTH: f32 = 380.;
const FAILURE_TOAST_MS: u64 = 5_000;

// ---------------------------------------------------------------------------------------------
// The pure model
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Folder,
    Task,
}

/// One drawn row: the folder section first (folders with their tasks), then the root tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Folder {
        id: String,
        depth: usize,
        expanded: bool,
        count: usize,
    },
    /// The "Ungrouped" drop header, shown while a task is dragged.
    Unfiled,
    Task {
        id: String,
        depth: usize,
    },
}

impl Row {
    pub fn id(&self) -> &str {
        match self {
            Row::Folder { id, .. } | Row::Task { id, .. } => id,
            Row::Unfiled => UNFILED_DROP_TARGET_ID,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowModel {
    pub rows: Vec<Row>,
    /// `hasAnyVisibleItem`.
    pub has_any_visible: bool,
}

/// `searchQuery`: the trimmed, lower-cased text.
pub fn search_query(text: &str) -> String {
    text.trim().to_lowercase()
}

/// `taskMatchesQuery` (TTT:45-49): the name, source or target database contains the query.
pub fn task_matches(task: &TransferTask, query: &str) -> bool {
    query.is_empty()
        || [task.name.as_str(), task.config.source_database.as_str(), task.config.target_database.as_str()]
            .into_iter()
            .filter(|value| !value.is_empty())
            .any(|value| value.to_lowercase().contains(query))
}

fn folder_matches(library: &TransferTaskLibrary, folder_id: &str, name: &str, query: &str) -> bool {
    query.is_empty()
        || name.to_lowercase().contains(query)
        || library.tasks_in(Some(folder_id)).iter().any(|task| task_matches(task, query))
}

fn descendants<'a>(library: &'a TransferTaskLibrary, parent: &str) -> Vec<&'a super::library::TransferTaskFolder> {
    library
        .child_folders(Some(parent))
        .into_iter()
        .flat_map(|folder| std::iter::once(folder).chain(descendants(library, &folder.id)))
        .collect()
}

/// `folderBranchMatchesQuery` (TTT:70-73).
fn branch_matches(library: &TransferTaskLibrary, folder: &super::library::TransferTaskFolder, query: &str) -> bool {
    folder_matches(library, &folder.id, &folder.name, query)
        || descendants(library, &folder.id).iter().any(|child| folder_matches(library, &child.id, &child.name, query))
}

/// `folderTaskCount` (TTT:86-92): the folder's tasks and every descendant's, unfiltered.
pub fn folder_task_count(library: &TransferTaskLibrary, folder_id: &str) -> usize {
    library.tasks_in(Some(folder_id)).len()
        + descendants(library, folder_id).iter().map(|child| library.tasks_in(Some(&child.id)).len()).sum::<usize>()
}

/// The rows of `visibleFolderRows`, the Ungrouped header and `visibleRootTasks` (TTT:94-117, 679-722).
pub fn build_rows(
    library: &TransferTaskLibrary,
    query: &str,
    collapsed: &HashSet<String>,
    dragging_task: bool,
) -> RowModel {
    fn append(
        library: &TransferTaskLibrary,
        folder: &super::library::TransferTaskFolder,
        depth: usize,
        query: &str,
        collapsed: &HashSet<String>,
        rows: &mut Vec<Row>,
    ) {
        if !branch_matches(library, folder, query) {
            return;
        }
        let expanded = !collapsed.contains(&folder.id);
        rows.push(Row::Folder {
            id: folder.id.clone(),
            depth,
            expanded,
            count: folder_task_count(library, &folder.id),
        });
        if !expanded {
            return;
        }
        for child in library.child_folders(Some(&folder.id)) {
            append(library, child, depth + 1, query, collapsed, rows);
        }
        // `includeAllTasksForMatchedFolder`: a folder whose own name matches shows all its tasks.
        let all = !query.is_empty() && folder.name.to_lowercase().contains(query);
        for task in library.tasks_in(Some(&folder.id)) {
            if all || task_matches(task, query) {
                rows.push(Row::Task { id: task.id.clone(), depth: depth + 1 });
            }
        }
    }
    let mut rows = Vec::new();
    for folder in library.child_folders(None) {
        append(library, folder, 0, query, collapsed, &mut rows);
    }
    let folder_rows = rows.len();
    let roots: Vec<&TransferTask> =
        library.tasks_in(None).into_iter().filter(|task| task_matches(task, query)).collect();
    let has_any_visible = folder_rows > 0 || !roots.is_empty();
    if !roots.is_empty() || dragging_task {
        if dragging_task && (folder_rows > 0 || !query.is_empty()) {
            rows.push(Row::Unfiled);
        }
        rows.extend(roots.iter().map(|task| Row::Task { id: task.id.clone(), depth: 0 }));
    }
    RowModel { rows, has_any_visible }
}

/// `nextFolderDefaultName` (TTT:198-205): `base`, `base1`, `base2`, ... among the siblings' names.
pub fn next_folder_default_name(library: &TransferTaskLibrary, parent: Option<&str>, base: &str) -> String {
    let taken: HashSet<String> =
        library.child_folders(parent).iter().map(|folder| folder.name.trim().to_lowercase()).collect();
    if !taken.contains(&base.to_lowercase()) {
        return base.to_string();
    }
    let mut index = 1;
    while taken.contains(&format!("{base}{index}").to_lowercase()) {
        index += 1;
    }
    format!("{base}{index}")
}

/// `folderPath` (TTT:119-130): the names from the root, joined by " / ".
pub fn folder_path(library: &TransferTaskLibrary, folder_id: &str) -> String {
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
            .and_then(|parent| library.folders.iter().find(|candidate| candidate.id == parent));
    }
    parts.join(" / ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropKind {
    Folder,
    Task,
    Unfiled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    After,
    Inside,
}

/// `updateDropTarget` (TTT:509-532): the position over a row of `target`, from the pointer's offset `y`
/// inside a row `height` tall. A folder over a folder drops in thirds; a task over a task in halves; a
/// task over a folder or the Ungrouped header drops inside; everything else is no target.
pub fn drop_position(dragged: ItemKind, target: DropKind, y: f32, height: f32) -> Option<DropPosition> {
    match (dragged, target) {
        (ItemKind::Folder, DropKind::Folder) => {
            let third = height / 3.;
            Some(if y > third && y < height - third {
                DropPosition::Inside
            } else if y < height / 2. {
                DropPosition::Before
            } else {
                DropPosition::After
            })
        }
        (ItemKind::Task, DropKind::Task) => {
            Some(if y < height / 2. { DropPosition::Before } else { DropPosition::After })
        }
        (ItemKind::Task, DropKind::Folder | DropKind::Unfiled) => Some(DropPosition::Inside),
        _ => None,
    }
}

/// What a finished drop asks the store for (`performDrop`, TTT:442-475).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropAction {
    ReorderFolders { dragged: String, target: String, pos: LibraryDrop },
    MoveFolder { dragged: String, parent: String },
    MoveTask { task: String, folder: Option<String> },
    ReorderTasks { dragged: String, target: String, pos: LibraryDrop },
}

pub fn drop_action(dragged: (ItemKind, &str), target: (DropKind, &str), position: DropPosition) -> Option<DropAction> {
    let side = match position {
        DropPosition::Before => Some(LibraryDrop::Before),
        DropPosition::After => Some(LibraryDrop::After),
        DropPosition::Inside => None,
    };
    match (dragged.0, target.0) {
        (ItemKind::Folder, DropKind::Folder) => Some(match side {
            Some(pos) => DropAction::ReorderFolders { dragged: dragged.1.into(), target: target.1.into(), pos },
            None => DropAction::MoveFolder { dragged: dragged.1.into(), parent: target.1.into() },
        }),
        (ItemKind::Task, DropKind::Folder) => {
            Some(DropAction::MoveTask { task: dragged.1.into(), folder: Some(target.1.into()) })
        }
        (ItemKind::Task, DropKind::Unfiled) => Some(DropAction::MoveTask { task: dragged.1.into(), folder: None }),
        (ItemKind::Task, DropKind::Task) => {
            side.map(|pos| DropAction::ReorderTasks { dragged: dragged.1.into(), target: target.1.into(), pos })
        }
        _ => None,
    }
}

/// What a menu row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeAction {
    NewTask,
    NewFolder(Option<String>),
    OpenTask(String),
    DuplicateTask(String),
    MoveTask { task: String, folder: Option<String> },
    RenameTask(String),
    RenameFolder(String),
    DeleteTask(String),
    DeleteFolder(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextTarget {
    Panel,
    Folder(String),
    Task(String),
}

fn item(label: String, icon: IconName, action: Option<TreeAction>) -> MenuItem<TreeAction> {
    MenuItem { icon: Some(icon), action, ..MenuItem::new(label) }
}

/// `taskMoveMenuItems` (TTT:282-290): "Ungrouped", then every folder by its path in `allFolders` order.
pub fn move_items(
    library: &TransferTaskLibrary,
    task: &TransferTask,
    translate: &dyn Fn(&str) -> String,
) -> Vec<MenuItem<TreeAction>> {
    let mut items = vec![MenuItem {
        disabled: task.folder_id.is_none(),
        ..item(
            translate("transfer.tasks.ungrouped"),
            IconName::FolderOpen,
            Some(TreeAction::MoveTask { task: task.id.clone(), folder: None }),
        )
    }];
    let folders = library.all_folders();
    if !folders.is_empty() {
        items.push(MenuItem::separator());
    }
    for folder in folders {
        items.push(MenuItem {
            disabled: task.folder_id.as_deref() == Some(folder.id.as_str()),
            ..item(
                folder_path(library, &folder.id),
                IconName::FolderClosed,
                Some(TreeAction::MoveTask { task: task.id.clone(), folder: Some(folder.id.clone()) }),
            )
        });
    }
    items
}

/// `contextMenuItems` (TTT:300-329).
pub fn menu_for(
    target: &ContextTarget,
    library: &TransferTaskLibrary,
    translate: &dyn Fn(&str) -> String,
) -> Vec<MenuItem<TreeAction>> {
    match target {
        ContextTarget::Panel => vec![
            item(translate("transfer.tasks.newTask"), IconName::Plus, Some(TreeAction::NewTask)),
            item(translate("transfer.tasks.newFolder"), IconName::FolderPlus, Some(TreeAction::NewFolder(None))),
        ],
        ContextTarget::Folder(id) => vec![
            item(
                translate("transfer.tasks.newSubfolder"),
                IconName::FolderPlus,
                Some(TreeAction::NewFolder(Some(id.clone()))),
            ),
            item(translate("transfer.tasks.rename"), IconName::Pencil, Some(TreeAction::RenameFolder(id.clone()))),
            MenuItem::separator(),
            MenuItem {
                destructive: true,
                ..item(translate("transfer.tasks.delete"), IconName::Trash2, Some(TreeAction::DeleteFolder(id.clone())))
            },
        ],
        ContextTarget::Task(id) => {
            let mut move_item = item(translate("transfer.tasks.moveToFolder"), IconName::FolderClosed, None);
            if let Some(task) = library.task(id) {
                move_item.children = move_items(library, task, translate);
            }
            vec![
                item(translate("transfer.tasks.open"), IconName::ExternalLink, Some(TreeAction::OpenTask(id.clone()))),
                item(
                    translate("transfer.tasks.duplicate"),
                    IconName::Copy,
                    Some(TreeAction::DuplicateTask(id.clone())),
                ),
                move_item,
                MenuItem::separator(),
                item(translate("transfer.tasks.rename"), IconName::Pencil, Some(TreeAction::RenameTask(id.clone()))),
                MenuItem::separator(),
                MenuItem {
                    destructive: true,
                    ..item(
                        translate("transfer.tasks.delete"),
                        IconName::Trash2,
                        Some(TreeAction::DeleteTask(id.clone())),
                    )
                },
            ]
        }
    }
}

/// `renameErrorMessage` (TTT:173-175).
pub fn error_message(error: &LibraryError, translate: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
    match error {
        LibraryError::NameConflict(name) => translate("transfer.tasks.nameConflict", &[("name", name)]),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------------------------

/// What the tree asks of the dialog.
#[derive(Clone, Debug, PartialEq)]
pub enum TaskTreeEvent {
    /// A task row was clicked or Open was chosen: load its config into the form (the dialog may veto
    /// when the form is dirty).
    Select(TransferTask),
    /// New task: clear the form for a new unsaved configuration.
    NewBlank,
    /// The tree cleared the selection because the active task was deleted (`update:selectedTaskId` null).
    SelectedCleared,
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
    /// The drag in progress: the dragged item and where the pointer is (the ghost).
    active: Option<(String, ItemKind, Point<Pixels>)>,
    /// `targetId`, its kind and `dropPosition`.
    target: Option<(String, DropKind, DropPosition)>,
}

pub struct TransferTaskTree {
    store: Entity<TransferTaskStore>,
    search: Entity<InputState>,
    search_text: String,
    collapsed: HashSet<String>,
    /// `selectedTaskId`: the dialog's active task.
    selected: Option<String>,
    renaming: Option<(ItemKind, String)>,
    rename_input: Entity<InputState>,
    context: Option<ContextTarget>,
    menu: Entity<ContextMenu<TreeAction>>,
    drag: DragState,
    /// `suppressNextRowClick`: the click that ends a drag or starts a rename is ignored.
    suppress_click: Rc<Cell<bool>>,
    /// Bumped by every mark: only the latest mark's deferral clears the flag (`clearTimeout`).
    suppress_generation: Rc<Cell<u64>>,
    row_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TaskTreeEvent> for TransferTaskTree {}

fn toast_text(text: SharedString, cx: &mut App) {
    Toast::show(text, Duration::from_millis(FAILURE_TOAST_MS), cx);
}

impl TransferTaskTree {
    pub fn new(store: Entity<TransferTaskStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "transfer.tasks.searchTasks");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let menu = cx.new(|_| ContextMenu::<TreeAction>::new());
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
            cx.subscribe_in(&menu, window, |this, _, event: &ContextMenuEvent<TreeAction>, window, cx| match event {
                ContextMenuEvent::Activated(action) => this.run_action(action.clone(), window, cx),
                // `@close="clearContextTarget"`.
                ContextMenuEvent::Closed => {
                    this.context = None;
                    cx.notify();
                }
            }),
        ];
        Self {
            store,
            search,
            search_text: String::new(),
            collapsed: HashSet::new(),
            selected: None,
            renaming: None,
            rename_input,
            context: None,
            menu,
            drag: DragState::default(),
            suppress_click: Rc::new(Cell::new(false)),
            suppress_generation: Rc::new(Cell::new(0)),
            row_bounds: Rc::default(),
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    // ------------------------------------------------------------------ state

    /// `selectedTaskId` (the prop): the dialog's active task. Emits nothing.
    pub fn set_selected(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.selected != id {
            self.selected = id;
            cx.notify();
        }
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn search_text(&self) -> &str {
        &self.search_text
    }

    pub fn is_expanded(&self, folder_id: &str) -> bool {
        !self.collapsed.contains(folder_id)
    }

    pub fn renaming(&self) -> Option<&(ItemKind, String)> {
        self.renaming.as_ref()
    }

    pub fn rename_input(&self) -> &Entity<InputState> {
        &self.rename_input
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn menu(&self) -> &Entity<ContextMenu<TreeAction>> {
        &self.menu
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.active.is_some()
    }

    /// The rows for the current search, expansion and drag.
    pub fn row_model(&self, cx: &App) -> RowModel {
        build_rows(
            self.store.read(cx).library(),
            &search_query(&self.search_text),
            &self.collapsed,
            self.drag.active.as_ref().is_some_and(|(_, kind, _)| *kind == ItemKind::Task),
        )
    }

    fn translate(cx: &App) -> impl Fn(&str, &[(&str, &str)]) -> String + '_ {
        move |key, args| t_args(cx, key, args).to_string()
    }

    fn fail(&self, key: &str, error: &LibraryError, cx: &mut App) {
        let message = error_message(error, &Self::translate(cx));
        toast_text(t_args(cx, key, &[("message", &message)]), cx);
    }

    // ------------------------------------------------------------------ actions

    /// `toggleFolder` (TTT:35-40).
    fn toggle_folder(&mut self, folder_id: &str, cx: &mut Context<Self>) {
        if self.suppress_click.get() {
            return;
        }
        if !self.collapsed.remove(folder_id) {
            self.collapsed.insert(folder_id.to_string());
        }
        cx.notify();
    }

    /// Ignores the click that ends a drag or starts a rename (`markSuppressedClick`).
    fn mark_suppressed_click(&mut self, cx: &mut Context<Self>) {
        // `setTimeout(.., 0)` after `clearTimeout`: cleared once the current event is handled, and only
        // by the latest mark. A genuine click later is not swallowed.
        self.suppress_click.set(true);
        let generation = self.suppress_generation.get() + 1;
        self.suppress_generation.set(generation);
        let (flag, latest) = (self.suppress_click.clone(), self.suppress_generation.clone());
        cx.defer(move |_| {
            if latest.get() == generation {
                flag.set(false);
            }
        });
    }

    /// `startRenameFolder` / `startRenameTask` (TTT:149-169).
    pub fn start_rename(&mut self, kind: ItemKind, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = {
            let library = self.store.read(cx).library();
            match kind {
                ItemKind::Folder => {
                    library.folders.iter().find(|folder| folder.id == id).map(|folder| folder.name.clone())
                }
                ItemKind::Task => library.task(id).map(|task| task.name.clone()),
            }
        };
        let Some(text) = text else { return };
        self.drag = DragState::default();
        self.mark_suppressed_click(cx);
        self.renaming = Some((kind, id.to_string()));
        self.rename_input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// `startRenameTask`, for the dialog's Save as new task.
    pub fn start_rename_task(&mut self, task_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.start_rename(ItemKind::Task, task_id, window, cx);
    }

    /// `confirmRename` (TTT:177-190): an empty name does nothing; a conflict toasts `saveFailed`.
    pub fn confirm_rename(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, id)) = self.renaming.take() else { return };
        let name = crate::connections::js::trim(&self.rename_input.read(cx).value()).to_string();
        cx.notify();
        if name.is_empty() {
            return;
        }
        let task = self.store.update(cx, |store, cx| {
            store.mutate(
                match kind {
                    ItemKind::Folder => LibraryOp::RenameFolder { id, name },
                    ItemKind::Task => LibraryOp::RenameTask { id, name },
                },
                cx,
            )
        });
        self.report(task, "transfer.tasks.saveFailed", |_, _, _| {}, cx);
    }

    /// `cancelRename` (TTT:192-195).
    pub fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            cx.notify();
        }
    }

    /// Awaits a store mutation: a failure toasts `failure_key`, a success runs `on_ok`.
    fn report(
        &mut self,
        task: gpui_kit::Task<Result<LibraryOutcome, LibraryError>>,
        failure_key: &'static str,
        on_ok: impl FnOnce(&mut Self, LibraryOutcome, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| match task.await {
            Ok(outcome) => {
                let _ = this.update(cx, |this, cx| on_ok(this, outcome, cx));
            }
            Err(error) => {
                let _ = this.update(cx, |this, cx| this.fail(failure_key, &error, cx));
            }
        })
        .detach();
    }

    /// `openNewFolderInput` (TTT:207-218): a folder named `newFolderDefault` (counted) is created and its
    /// name edited in place.
    pub fn new_folder(&mut self, parent: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = &parent {
            self.collapsed.remove(parent);
        }
        let name = {
            let base = t(cx, "transfer.tasks.newFolderDefault");
            next_folder_default_name(self.store.read(cx).library(), parent.as_deref(), &base)
        };
        let task = self.store.update(cx, |store, cx| store.mutate(LibraryOp::CreateFolder { name, parent }, cx));
        cx.spawn_in(window, async move |this, cx| match task.await {
            Ok(LibraryOutcome::Folder(folder)) => {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.search.update(cx, |input, cx| input.set_value("", window, cx));
                    this.search_text.clear();
                    this.start_rename(ItemKind::Folder, &folder.id, window, cx);
                });
            }
            Ok(_) => {}
            Err(error) => {
                let _ = this.update(cx, |this, cx| this.fail("transfer.tasks.saveFailed", &error, cx));
            }
        })
        .detach();
    }

    /// `duplicateTask` (TTT:261-268): the copy is renamed in place.
    fn duplicate_task(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.store.update(cx, |store, cx| store.mutate(LibraryOp::DuplicateTask(id), cx));
        cx.spawn_in(window, async move |this, cx| match task.await {
            Ok(LibraryOutcome::Task(copy)) => {
                let _ = this.update_in(cx, |this, window, cx| this.start_rename(ItemKind::Task, &copy.id, window, cx));
            }
            Ok(_) => {}
            Err(error) => {
                let _ = this.update(cx, |this, cx| this.fail("transfer.tasks.saveFailed", &error, cx));
            }
        })
        .detach();
    }

    /// `moveTask` (TTT:292-298).
    fn move_task(&mut self, task_id: String, folder: Option<String>, cx: &mut Context<Self>) {
        let task = self.store.update(cx, |store, cx| store.mutate(LibraryOp::MoveTask { task: task_id, folder }, cx));
        self.report(task, "transfer.tasks.moveFailed", |_, _, _| {}, cx);
    }

    /// `confirmDeleteFolder` / `confirmDeleteTask` (TTT:226-237, 733-750), then `executeDelete`.
    fn confirm_delete(&mut self, kind: ItemKind, id: &str, cx: &mut Context<Self>) {
        let name = {
            let library = self.store.read(cx).library();
            match kind {
                ItemKind::Folder => {
                    library.folders.iter().find(|folder| folder.id == id).map(|folder| folder.name.clone())
                }
                ItemKind::Task => library.task(id).map(|task| task.name.clone()),
            }
        };
        let Some(name) = name else { return };
        let (title_key, message_key) = match kind {
            ItemKind::Folder => ("transfer.tasks.deleteFolderTitle", "transfer.tasks.deleteFolderConfirm"),
            ItemKind::Task => ("transfer.tasks.deleteTaskTitle", "transfer.tasks.deleteTaskConfirm"),
        };
        let answer = ask_choice(
            ChoicePrompt {
                title: t(cx, title_key),
                message: Some(t_args(cx, message_key, &[("name", &name)])),
                notes: Vec::new(),
                boxed_notes: false,
                buttons: vec![
                    ("cancel", t(cx, "dangerDialog.cancel"), ChoiceTone::Outline),
                    ("confirm", t(cx, "dangerDialog.confirm"), ChoiceTone::Destructive),
                ],
                width: DELETE_PROMPT_WIDTH,
                // The delete dialog has no `@interact-outside.prevent`.
                backdrop_dismisses: true,
            },
            cx,
        );
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            if !matches!(answer.await, Ok(Some("confirm"))) {
                return;
            }
            let Ok(task) = this.update(cx, |this, cx| {
                this.store.update(cx, |store, cx| {
                    store.mutate(
                        match kind {
                            ItemKind::Folder => LibraryOp::DeleteFolder(id),
                            ItemKind::Task => LibraryOp::DeleteTask(id),
                        },
                        cx,
                    )
                })
            }) else {
                return;
            };
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| match outcome {
                Ok(_) => {
                    // The folder cascades to its tasks: clear the selection when the loaded task is gone.
                    let gone = this
                        .selected
                        .as_deref()
                        .is_some_and(|selected| this.store.read(cx).library().task(selected).is_none());
                    if gone {
                        this.selected = None;
                        cx.emit(TaskTreeEvent::SelectedCleared);
                    }
                    cx.notify();
                }
                Err(error) => {
                    let message = error.to_string();
                    toast_text(t_args(cx, "transfer.tasks.deleteFailed", &[("message", &message)]), cx);
                }
            });
        })
        .detach();
    }

    /// Runs a menu action as if its row was chosen (tests and the menu).
    pub fn run_action(&mut self, action: TreeAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            TreeAction::NewTask => cx.emit(TaskTreeEvent::NewBlank),
            TreeAction::NewFolder(parent) => self.new_folder(parent, window, cx),
            TreeAction::OpenTask(id) => {
                let task = self.store.read(cx).library().task(&id).cloned();
                if let Some(task) = task {
                    cx.emit(TaskTreeEvent::Select(task));
                }
            }
            TreeAction::DuplicateTask(id) => self.duplicate_task(id, window, cx),
            TreeAction::MoveTask { task, folder } => self.move_task(task, folder, cx),
            TreeAction::RenameTask(id) => self.start_rename(ItemKind::Task, &id, window, cx),
            TreeAction::RenameFolder(id) => self.start_rename(ItemKind::Folder, &id, window, cx),
            TreeAction::DeleteTask(id) => self.confirm_delete(ItemKind::Task, &id, cx),
            TreeAction::DeleteFolder(id) => self.confirm_delete(ItemKind::Folder, &id, cx),
        }
    }

    /// The menu for `target` at the pointer.
    pub fn open_menu(
        &mut self,
        target: ContextTarget,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = {
            let translate = |key: &str| t(cx, key).to_string();
            menu_for(&target, self.store.read(cx).library(), &translate)
        };
        self.context = Some(target);
        let menu = self.menu.clone();
        menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
        cx.notify();
    }

    // ------------------------------------------------------------------ clicks and drags

    /// `onTaskClick` (TTT:557-560).
    fn task_clicked(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.suppress_click.get() {
            return;
        }
        let task = self.store.read(cx).library().task(id).cloned();
        if let Some(task) = task {
            cx.emit(TaskTreeEvent::Select(task));
        }
    }

    /// `handleDragMouseDown` (TTT:495-507): a left press starts a pending drag unless a modifier or the
    /// rename input is involved.
    fn drag_mouse_down(&mut self, kind: ItemKind, id: &str, event: &MouseDownEvent) {
        if event.modifiers.shift
            || event.modifiers.platform
            || event.modifiers.control
            || self.renaming.as_ref().is_some_and(|(_, renaming)| renaming == id)
        {
            return;
        }
        self.drag.pending = Some(PendingDrag { id: id.to_string(), kind, start: event.position });
    }

    /// `onDocumentMouseMove` (TTT:418-440) and `updateDropTarget` (TTT:509-532).
    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some(pending) = self.drag.pending.clone() {
            // The threshold is design px.
            let scale = rem_scale(cx);
            let (dx, dy) = (
                f32::from(event.position.x - pending.start.x) / scale,
                f32::from(event.position.y - pending.start.y) / scale,
            );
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
                Row::Task { .. } => DropKind::Task,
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

    /// `onDocumentMouseUp` (TTT:477-483): a finished drag drops (and swallows the click).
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
        let task = self.store.update(cx, |store, cx| {
            store.mutate(
                match action {
                    DropAction::ReorderFolders { dragged, target, pos } => {
                        LibraryOp::ReorderFolders { dragged, target, pos }
                    }
                    DropAction::MoveFolder { dragged, parent } => {
                        LibraryOp::MoveFolder { folder: dragged, parent: Some(parent) }
                    }
                    DropAction::MoveTask { task, folder } => LibraryOp::MoveTask { task, folder },
                    DropAction::ReorderTasks { dragged, target, pos } => {
                        LibraryOp::ReorderTasks { dragged, target, pos }
                    }
                },
                cx,
            )
        });
        self.report(task, "transfer.tasks.moveFailed", |_, _, _| {}, cx);
    }

    // ------------------------------------------------------------------ rendering

    fn render_row(&mut self, index: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let (kind, id, depth) = match row {
            Row::Folder { id, depth, .. } => (ItemKind::Folder, id.clone(), *depth),
            Row::Task { id, depth } => (ItemKind::Task, id.clone(), *depth),
            Row::Unfiled => return self.render_unfiled(index, &theme, cx),
        };
        let selected = kind == ItemKind::Task && self.selected.as_deref() == Some(id.as_str());
        let dragging_this = self.drag.active.as_ref().is_some_and(|(dragged, _, _)| *dragged == id);
        let drop_state =
            self.drag.target.as_ref().filter(|(target, _, _)| *target == id).map(|(_, _, position)| *position);
        let renaming = self.renaming.as_ref().is_some_and(|(k, renaming)| *k == kind && *renaming == id);
        let hover = with_opacity(theme.muted, 0.7);
        let selector = format!("transfer-task-row-{index}");
        let probe_cell = self.row_bounds.clone();
        let probe_id = id.clone();
        let (accent, accent_fg, primary) = (theme.accent, theme.accent_foreground, theme.primary);

        let mut row_el = h_flex()
            .id(("transfer-task-row", index))
            .debug_selector(move || selector.clone())
            .relative()
            .h(ds(ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            // `paddingLeft: 8 + depth * 16`, `pr-2`.
            .pl(ds(8. + depth as f32 * 16.))
            .pr(ds(8.))
            .text_size(ds(13.))
            .line_height(ds(20.))
            .cursor_default()
            .when(dragging_this, |row| row.opacity(0.5))
            .when(drop_state == Some(DropPosition::Inside), |row| {
                row.border_1().border_color(with_opacity(primary, 0.5)).bg(with_opacity(primary, 0.05))
            })
            .when(drop_state != Some(DropPosition::Inside) && selected, |row| row.bg(accent).text_color(accent_fg))
            .when(drop_state != Some(DropPosition::Inside) && !selected, |row| row.hover(move |style| style.bg(hover)))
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
                        ItemKind::Task => ContextTarget::Task(id.clone()),
                        ItemKind::Folder => ContextTarget::Folder(id.clone()),
                    };
                    this.open_menu(target, event.position, window, cx);
                    cx.stop_propagation();
                })
            })
            .on_click({
                let id = id.clone();
                cx.listener(move |this, _: &ClickEvent, _, cx| match kind {
                    ItemKind::Task => this.task_clicked(&id, cx),
                    ItemKind::Folder => this.toggle_folder(&id, cx),
                })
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
                let name = store
                    .library()
                    .folders
                    .iter()
                    .find(|folder| folder.id == id)
                    .map(|folder| folder.name.clone())
                    .unwrap_or_default();
                let chevron = if *expanded { IconName::ChevronDown } else { IconName::ChevronRight };
                let folder_icon = if *expanded { IconName::FolderOpen } else { IconName::FolderClosed };
                row_el
                    .child(
                        svg()
                            .path(chevron.path())
                            .size(ds(12.))
                            .flex_shrink_0()
                            .text_color(with_opacity(theme.muted_foreground, 0.8)),
                    )
                    .child(
                        svg().path(folder_icon.path()).size(ds(16.)).flex_shrink_0().text_color(tailwind("amber-500")),
                    )
                    .child(if renaming {
                        self.render_rename_input(&theme).into_any_element()
                    } else {
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap(ds(4.))
                            .child(div().min_w_0().truncate().child(name))
                            .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(format!("({count})")))
                            .into_any_element()
                    })
                    .into_any_element()
            }
            Row::Task { .. } => {
                let (name, hint) = store
                    .library()
                    .task(&id)
                    .map(|task| {
                        (
                            task.name.clone(),
                            format!("{} \u{2192} {}", task.config.source_database, task.config.target_database),
                        )
                    })
                    .unwrap_or_default();
                let label = div().id(("transfer-task-label", index)).min_w_0().flex_1().truncate().child(name);
                row_el
                    .child(
                        svg()
                            .path(IconName::ArrowRightLeft.path())
                            .size(ds(14.))
                            .flex_shrink_0()
                            .text_color(tailwind("blue-400")),
                    )
                    .child(if renaming {
                        self.render_rename_input(&theme).into_any_element()
                    } else {
                        with_tooltip(label, true, hint.into()).into_any_element()
                    })
                    .into_any_element()
            }
            Row::Unfiled => unreachable!("handled above"),
        }
    }

    /// The "Ungrouped" drop header (`text-[10px] font-medium uppercase text-muted-foreground`).
    fn render_unfiled(&mut self, index: usize, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let over = self.drag.target.as_ref().is_some_and(|(id, _, _)| id == UNFILED_DROP_TARGET_ID);
        let cell = self.row_bounds.clone();
        let primary = theme.primary;
        div()
            .id(("transfer-task-unfiled", index))
            .debug_selector(|| "transfer-task-unfiled".into())
            .relative()
            .h(ds(ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .px(ds(8.))
            .flex()
            .items_center()
            .text_size(ds(10.))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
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
            .child(t(cx, "transfer.tasks.ungrouped").to_uppercase())
            .into_any_element()
    }

    /// The input drawn in place of a name (`min-w-0 flex-1 rounded border border-primary/50 bg-transparent px-1 text-[13px]`).
    fn render_rename_input(&self, theme: &DbxTheme) -> impl IntoElement {
        div()
            .debug_selector(|| "transfer-task-rename-input".into())
            .min_w_0()
            .flex_1()
            .h(ds(22.))
            .px(ds(4.))
            .rounded(ds(4.))
            .border_1()
            .border_color(with_opacity(theme.primary, 0.5))
            .overflow_hidden()
            .id("transfer-task-rename-field")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(Input::new(&self.rename_input).appearance(false).bordered(false).h_full().text_size(ds(13.)))
    }

    /// `h-9 flex items-center gap-1 px-2 border-b shrink-0 bg-muted/20`.
    fn render_header(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let button =
            |id: &'static str, icon: IconName| icon_button(id, icon, 20., 12., ButtonVariant::Ghost, false, theme);
        let new_task = with_tooltip(
            button("transfer-task-new", IconName::Plus)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(TaskTreeEvent::NewBlank))),
            true,
            t(cx, "transfer.tasks.newTask"),
        );
        let new_folder = with_tooltip(
            button("transfer-task-new-folder", IconName::FolderPlus)
                .on_click(cx.listener(|this, _, window, cx| this.new_folder(None, window, cx))),
            true,
            t(cx, "transfer.tasks.newFolder"),
        );
        h_flex()
            .debug_selector(|| "transfer-task-header".into())
            .h(ds(36.))
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .px(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .child(
                div().text_size(ds(13.)).font_weight(gpui_kit::FontWeight::MEDIUM).child(t(cx, "transfer.tasks.title")),
            )
            .child(div().flex_1())
            .child(new_task)
            .child(new_folder)
    }

    /// `border-b shrink-0 px-2 py-1` around the `h-6` search input.
    fn render_search(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = theme.muted_foreground;
        let has_text = !self.search_text.is_empty();
        div()
            .debug_selector(|| "transfer-task-search".into())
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
                            .id("transfer-task-search-clear")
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

impl gpui_kit::Render for TransferTaskTree {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let model = self.row_model(cx);
        let header = self.render_header(&theme, cx);
        let search = self.render_search(&theme, cx);
        let muted = theme.muted_foreground;
        let rows = Rc::new(model.rows.clone());
        let list = (!rows.is_empty()).then(|| {
            let rows = rows.clone();
            uniform_list(
                "transfer-task-list",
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
            .id("transfer-task-body")
            .debug_selector(|| "transfer-task-body".into())
            .min_h_0()
            .flex_1()
            .py(ds(4.))
            // `@contextmenu` on the empty area (the panel menu).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(ContextTarget::Panel, event.position, window, cx)
                }),
            )
            .children(list)
            .children((!model.has_any_visible).then(|| {
                v_flex()
                    .debug_selector(|| "transfer-task-empty".into())
                    .h_full()
                    .items_center()
                    .justify_center()
                    .gap(ds(8.))
                    .text_color(muted)
                    .child(svg().path(IconName::ArrowRightLeft.path()).size(ds(32.)).opacity(0.3))
                    .child(div().text_size(ds(13.)).line_height(ds(20.)).child(t(cx, "transfer.tasks.empty")))
            }));

        // The drag ghost (`createDragGhost`): the name, 24 px tall, 220 px at most, following the pointer.
        let ghost = self.drag.active.as_ref().map(|(id, kind, position)| {
            let library = self.store.read(cx).library();
            let name = match kind {
                ItemKind::Task => library.task(id).map(|task| task.name.clone()),
                ItemKind::Folder => {
                    library.folders.iter().find(|folder| folder.id == *id).map(|folder| folder.name.clone())
                }
            }
            .unwrap_or_default();
            deferred(
                anchored().position(point(position.x + ds_px_cx(8., cx), position.y - ds_px_cx(12., cx))).child(
                    div()
                        .debug_selector(|| "transfer-task-drag-ghost".into())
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

        // `h-full flex flex-col overflow-hidden bg-muted/10 select-none`.
        v_flex()
            .id("transfer-task-tree")
            .debug_selector(|| "transfer-task-tree".into())
            .size_full()
            .overflow_hidden()
            .bg(with_opacity(theme.muted, 0.1))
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

#[cfg(test)]
#[path = "task_tree_tests.rs"]
mod tests;
