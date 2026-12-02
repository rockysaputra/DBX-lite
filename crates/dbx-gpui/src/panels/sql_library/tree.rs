//! The SQL Library panel's pure model (`components/layout/SqlLibraryPanel.vue`, "SLP"): which rows
//! the tree or the date list shows, what a search matches, how a click selects, where a drag
//! lands and what each context menu offers. The view (`mod.rs`) only draws it.

use std::collections::HashSet;

use dbx_core::saved_sql::{SavedSqlFile, SavedSqlFolder};
use gpui_kit::SharedString;

use crate::icons::IconName;
use crate::saved_sql::rules::{folder_branch_file_count, folder_depth, natural_cmp};
use crate::saved_sql::store::DropSide;
use crate::widgets::context_menu::MenuItem;

/// `UNFILED_DROP_TARGET_ID`.
pub const UNFILED_DROP_TARGET_ID: &str = "__sql-library-unfiled__";
/// `DRAG_THRESHOLD`: the pointer moves this far before a press becomes a drag.
pub const DRAG_THRESHOLD: f32 = 5.;

/// `sortMode` (session-only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SortMode {
    #[default]
    Folder,
    Date,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    File,
    Folder,
}

/// One drawn row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Folder {
        id: String,
        depth: usize,
        expanded: bool,
        count: usize,
    },
    /// The "Unfiled" drop header, shown while a file is dragged.
    Unfiled,
    File {
        id: String,
        depth: usize,
    },
}

impl Row {
    pub fn id(&self) -> &str {
        match self {
            Row::Folder { id, .. } | Row::File { id, .. } => id,
            Row::Unfiled => UNFILED_DROP_TARGET_ID,
        }
    }
}

/// What the rows are computed from.
pub struct Library<'a> {
    /// `allFolders`.
    pub folders: &'a [SavedSqlFolder],
    /// `allFiles`.
    pub files: &'a [SavedSqlFile],
}

/// `getConnectionLabel` (`SLP:52-56`): "Unassociated" for no connection, "Connection deleted" for
/// a connection that no longer exists, else its name.
pub fn connection_label(
    connection_id: &str,
    name_of: &dyn Fn(&str) -> Option<String>,
    translate: &dyn Fn(&str) -> String,
) -> String {
    if connection_id.is_empty() {
        return translate("sqlLibrary.unassociated");
    }
    match name_of(connection_id) {
        Some(name) if !name.is_empty() => name,
        _ => translate("sqlLibrary.deletedConnection"),
    }
}

/// `searchQuery`: the trimmed, lower-cased text.
pub fn search_query(text: &str) -> String {
    text.trim().to_lowercase()
}

/// `fileMatchesQuery` (`SLP:305-309`): the name, database, schema, SQL text or connection label
/// contains the query.
pub fn file_matches_query(file: &SavedSqlFile, query: &str, label: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    [
        Some(file.name.as_str()),
        Some(file.database.as_str()),
        file.schema.as_deref(),
        Some(file.sql.as_str()),
        Some(label),
    ]
    .into_iter()
    .flatten()
    .filter(|value| !value.is_empty())
    .any(|value| value.to_lowercase().contains(query))
}

pub struct RowInputs<'a> {
    pub library: Library<'a>,
    pub query: &'a str,
    pub sort: SortMode,
    /// `collapsedFolders`.
    pub collapsed: &'a HashSet<String>,
    pub label_of: &'a dyn Fn(&SavedSqlFile) -> String,
    /// A file is being dragged: the Unfiled header shows.
    pub dragging_file: bool,
}

/// The rows and the order selection ranges follow.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowModel {
    pub rows: Vec<Row>,
    /// `allSelectableItems`: the rendered order, folders and files.
    pub selectable: Vec<(ItemKind, String)>,
    /// `hasAnyVisibleItem`.
    pub has_any_visible: bool,
}

impl RowInputs<'_> {
    fn files_in(&self, folder_id: &str) -> Vec<&SavedSqlFile> {
        self.library.files.iter().filter(|file| file.folder_id.as_deref() == Some(folder_id)).collect()
    }

    fn matches(&self, file: &SavedSqlFile) -> bool {
        file_matches_query(file, self.query, &(self.label_of)(file))
    }

    fn folder_matches(&self, folder: &SavedSqlFolder) -> bool {
        self.query.is_empty()
            || folder.name.to_lowercase().contains(self.query)
            || self.files_in(&folder.id).into_iter().any(|file| self.matches(file))
    }

    fn children(&self, parent: Option<&str>) -> Vec<&SavedSqlFolder> {
        self.library
            .folders
            .iter()
            .filter(|folder| folder.parent_folder_id.as_deref().unwrap_or("") == parent.unwrap_or(""))
            .collect()
    }

    fn descendants(&self, parent: &str) -> Vec<&SavedSqlFolder> {
        self.children(Some(parent))
            .into_iter()
            .flat_map(|folder| std::iter::once(folder).chain(self.descendants(&folder.id)))
            .collect()
    }

    /// `folderBranchMatchesQuery` (`SLP:327-330`).
    fn branch_matches(&self, folder: &SavedSqlFolder) -> bool {
        self.folder_matches(folder) || self.descendants(&folder.id).into_iter().any(|child| self.folder_matches(child))
    }

    /// `filesInFolder` (`SLP:332-336`): a folder whose own name matches shows all its files.
    fn visible_files_in(&self, folder: &SavedSqlFolder) -> Vec<&SavedSqlFile> {
        let all = !self.query.is_empty() && folder.name.to_lowercase().contains(self.query);
        self.files_in(&folder.id).into_iter().filter(|file| all || self.matches(file)).collect()
    }

    fn folder_count(&self, folder_id: &str) -> usize {
        let folders: Vec<(String, Option<String>)> =
            self.library.folders.iter().map(|folder| (folder.id.clone(), folder.parent_folder_id.clone())).collect();
        let count_in = |id: &str| -> usize {
            self.library
                .folders
                .iter()
                .find(|folder| folder.id == id)
                .map_or(0, |folder| self.visible_files_in(folder).len())
        };
        folder_branch_file_count(folder_id, &folders, &count_in)
    }

    /// `isFolderExpanded` (`SLP:421-425`): a search expands the matching branches.
    fn is_expanded(&self, folder: &SavedSqlFolder) -> bool {
        if !self.query.is_empty() && self.branch_matches(folder) {
            return true;
        }
        !self.collapsed.contains(&folder.id)
    }

    fn root_files(&self) -> Vec<&SavedSqlFile> {
        self.library
            .files
            .iter()
            .filter(|file| file.folder_id.as_deref().is_none_or(str::is_empty))
            .filter(|file| self.matches(file))
            .collect()
    }
}

/// `visibleFolderRows` + `visibleFiles` (tree) or `itemsByDate` (flat), with the selectable order.
pub fn build_rows(inputs: &RowInputs) -> RowModel {
    let mut model = RowModel::default();
    match inputs.sort {
        SortMode::Date => {
            struct Item<'a> {
                updated_at: &'a str,
                folder: Option<&'a SavedSqlFolder>,
                file: Option<&'a SavedSqlFile>,
            }
            let mut items: Vec<Item> = inputs
                .library
                .folders
                .iter()
                .filter(|folder| inputs.branch_matches(folder))
                .map(|folder| Item { updated_at: &folder.updated_at, folder: Some(folder), file: None })
                .collect();
            let mut files: Vec<&SavedSqlFile> = inputs
                .library
                .folders
                .iter()
                .flat_map(|folder| inputs.visible_files_in(folder))
                .chain(inputs.root_files())
                .collect();
            files.dedup_by_key(|file| file.id.clone());
            items.extend(files.into_iter().map(|file| Item {
                updated_at: &file.updated_at,
                folder: None,
                file: Some(file),
            }));
            // `b.updatedAt.localeCompare(a.updatedAt)`: newest first (ISO strings).
            items.sort_by(|a, b| b.updated_at.cmp(a.updated_at));
            for item in items {
                if let Some(folder) = item.folder {
                    model.selectable.push((ItemKind::Folder, folder.id.clone()));
                    model.rows.push(Row::Folder {
                        id: folder.id.clone(),
                        depth: 0,
                        expanded: false,
                        count: inputs.folder_count(&folder.id),
                    });
                } else if let Some(file) = item.file {
                    model.selectable.push((ItemKind::File, file.id.clone()));
                    model.rows.push(Row::File { id: file.id.clone(), depth: 0 });
                }
            }
            model.has_any_visible = !model.rows.is_empty();
        }
        SortMode::Folder => {
            fn append(inputs: &RowInputs, folder: &SavedSqlFolder, depth: usize, model: &mut RowModel) {
                if !inputs.branch_matches(folder) {
                    return;
                }
                let expanded = inputs.is_expanded(folder);
                model.selectable.push((ItemKind::Folder, folder.id.clone()));
                model.rows.push(Row::Folder {
                    id: folder.id.clone(),
                    depth,
                    expanded,
                    count: inputs.folder_count(&folder.id),
                });
                if !expanded {
                    return;
                }
                for child in inputs.children(Some(&folder.id)) {
                    append(inputs, child, depth + 1, model);
                }
                for file in inputs.visible_files_in(folder) {
                    model.selectable.push((ItemKind::File, file.id.clone()));
                    model.rows.push(Row::File { id: file.id.clone(), depth: depth + 1 });
                }
            }
            for folder in inputs.children(None) {
                append(inputs, folder, 0, &mut model);
            }
            let root_files = inputs.root_files();
            model.has_any_visible = !model.rows.is_empty() || !root_files.is_empty();
            if !root_files.is_empty() || inputs.dragging_file {
                if inputs.dragging_file {
                    model.rows.push(Row::Unfiled);
                }
                for file in root_files {
                    model.selectable.push((ItemKind::File, file.id.clone()));
                    model.rows.push(Row::File { id: file.id.clone(), depth: 0 });
                }
            }
        }
    }
    model
}

/// `paddingLeft: 8 + depth * 16` px of a tree row.
pub fn row_indent(depth: usize) -> f32 {
    8. + depth as f32 * 16.
}

/// `seedCollapsed` (`SLP:379-392`): the first time the library has folders, all start collapsed.
pub fn seed_collapsed(seeded: &mut bool, folders: &[SavedSqlFolder], collapsed: &mut HashSet<String>) {
    if *seeded || folders.is_empty() {
        return;
    }
    *seeded = true;
    *collapsed = folders.iter().map(|folder| folder.id.clone()).collect();
}

/// `collapseAllFolders` (`SLP:394-400`): every folder, nested ones included.
pub fn collapse_all(folders: &[SavedSqlFolder], collapsed: &mut HashSet<String>) {
    if !folders.is_empty() {
        *collapsed = folders.iter().map(|folder| folder.id.clone()).collect();
    }
}

// ---------------------------------------------------------------------------------------------
// Selection (`orderedListSelection.ts`)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionIntent {
    Range,
    Toggle,
    Single,
}

/// `orderedListSelectionIntent`: Shift selects a range, Cmd or Ctrl toggles.
pub fn selection_intent(shift: bool, meta_or_ctrl: bool) -> SelectionIntent {
    if shift {
        SelectionIntent::Range
    } else if meta_or_ctrl {
        SelectionIntent::Toggle
    } else {
        SelectionIntent::Single
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub files: HashSet<String>,
    pub folders: HashSet<String>,
    /// `lastClickedItemIndex`.
    pub last_clicked: Option<usize>,
    /// The single highlighted item (`activeItemId`, `activeItemType`).
    pub active: Option<(ItemKind, String)>,
}

impl Selection {
    pub fn has_selection(&self) -> bool {
        !self.files.is_empty() || !self.folders.is_empty()
    }

    pub fn count(&self) -> usize {
        self.files.len() + self.folders.len()
    }

    /// `clearSelection`.
    pub fn clear(&mut self) {
        self.files.clear();
        self.folders.clear();
        self.last_clicked = None;
    }

    /// `clearPanelSelection`.
    pub fn clear_all(&mut self) {
        self.clear();
        self.active = None;
    }

    pub fn is_selected(&self, kind: ItemKind, id: &str) -> bool {
        match kind {
            ItemKind::File => self.files.contains(id),
            ItemKind::Folder => self.folders.contains(id),
        }
    }

    pub fn is_active(&self, kind: ItemKind, id: &str) -> bool {
        self.active.as_ref().is_some_and(|(k, active)| *k == kind && active == id)
    }

    /// `orderedListRangeAnchorIndex`.
    fn anchor(&self, items: &[(ItemKind, String)]) -> Option<usize> {
        if let Some(index) = self.last_clicked.filter(|index| *index < items.len()) {
            return Some(index);
        }
        let (kind, id) = self.active.as_ref()?;
        items.iter().position(|(k, i)| k == kind && i == id)
    }

    fn select_range_to(&mut self, current: usize, items: &[(ItemKind, String)]) {
        let Some(anchor) = self.anchor(items) else {
            self.files.clear();
            self.folders.clear();
            if let Some((kind, id)) = items.get(current) {
                match kind {
                    ItemKind::File => self.files.insert(id.clone()),
                    ItemKind::Folder => self.folders.insert(id.clone()),
                };
            }
            self.last_clicked = Some(current);
            return;
        };
        for (kind, id) in items.iter().take(current.max(anchor) + 1).skip(current.min(anchor)) {
            match kind {
                ItemKind::File => self.files.insert(id.clone()),
                ItemKind::Folder => self.folders.insert(id.clone()),
            };
        }
    }

    /// `handleFileClick` / `handleFolderClick` without the open or toggle: returns whether the
    /// click was a plain one (the caller then opens the file or toggles the folder).
    pub fn click(&mut self, kind: ItemKind, id: &str, intent: SelectionIntent, items: &[(ItemKind, String)]) -> bool {
        let Some(index) = items.iter().position(|(k, i)| *k == kind && i == id) else { return false };
        match intent {
            SelectionIntent::Range => {
                self.select_range_to(index, items);
                false
            }
            SelectionIntent::Toggle => {
                let set = match kind {
                    ItemKind::File => &mut self.files,
                    ItemKind::Folder => &mut self.folders,
                };
                if !set.remove(id) {
                    set.insert(id.to_string());
                }
                self.last_clicked = Some(index);
                false
            }
            SelectionIntent::Single => {
                self.clear();
                self.last_clicked = Some(index);
                self.active = Some((kind, id.to_string()));
                true
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Drag and drop (`SLP:931-1155`)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropKind {
    Folder,
    File,
    Unfiled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    After,
    Inside,
}

/// `updateDropTarget` (`SLP:1109-1132`): the position over a row of `target_kind`, from the pointer's
/// offset `y` inside a row `height` tall. `None` means the row is not a target.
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
        (ItemKind::File, DropKind::File) => {
            Some(if y < height / 2. { DropPosition::Before } else { DropPosition::After })
        }
        (ItemKind::File, DropKind::Folder | DropKind::Unfiled) => Some(DropPosition::Inside),
        _ => None,
    }
}

/// What a finished drop asks the store for (`performDrop`, `SLP:1040-1073`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropAction {
    ReorderFolders { dragged: String, target: String, side: DropSide },
    MoveFolder { dragged: String, parent: String },
    MoveFile { dragged: String, folder: Option<String> },
    ReorderFiles { dragged: String, target: String, side: DropSide },
}

pub fn drop_action(dragged: (ItemKind, &str), target: (DropKind, &str), position: DropPosition) -> Option<DropAction> {
    let side = match position {
        DropPosition::Before => Some(DropSide::Before),
        DropPosition::After => Some(DropSide::After),
        DropPosition::Inside => None,
    };
    match (dragged.0, target.0) {
        (ItemKind::Folder, DropKind::Folder) => Some(match side {
            Some(side) => DropAction::ReorderFolders { dragged: dragged.1.into(), target: target.1.into(), side },
            None => DropAction::MoveFolder { dragged: dragged.1.into(), parent: target.1.into() },
        }),
        (ItemKind::File, DropKind::Folder) => {
            Some(DropAction::MoveFile { dragged: dragged.1.into(), folder: Some(target.1.into()) })
        }
        (ItemKind::File, DropKind::Unfiled) => Some(DropAction::MoveFile { dragged: dragged.1.into(), folder: None }),
        (ItemKind::File, DropKind::File) => {
            side.map(|side| DropAction::ReorderFiles { dragged: dragged.1.into(), target: target.1.into(), side })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Menus (`SLP:845-925`)
// ---------------------------------------------------------------------------------------------

/// What a menu row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelAction {
    NewFolder(Option<String>),
    NewQuery(Option<String>),
    OpenStorageDirectory,
    OpenFile(String),
    OpenFileInCurrent(String),
    MoveFiles {
        ids: Vec<String>,
        folder: Option<String>,
    },
    RenameFile(String),
    RenameFolder(String),
    DeleteFile(String),
    DeleteFolder(String),
    BatchDelete,
    ClearSelection,
    /// Export SQL (`exportSingleFile`, `SLP:99-108`).
    ExportFile(String),
    /// Export Folder, or Export SQL Library for `None` (`exportFolderContents`, `SLP:110-173`).
    ExportFolder(Option<String>),
    /// Import Local Folder (`None`) or Import Into Folder (`importDirectoryIntoLibrary`, `SLP:198-252`).
    ImportDirectory(Option<String>),
    /// `chooseSyncDirectory` (`SLP:254-276`).
    ChooseSyncDirectory,
    /// `disableSyncDirectory` (`SLP:278-285`).
    DisableSyncDirectory,
}

/// What a menu is opened for (`contextTarget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextTarget {
    Panel,
    File(String),
    Folder(String),
}

pub struct MenuInputs<'a> {
    pub library: Library<'a>,
    pub selection: &'a Selection,
    /// `hasCurrentSavedSqlExecutionTarget`.
    pub has_current_target: bool,
    /// `settingsStore.desktopSettings.saved_sql_sync_dir` is set.
    pub sync_dir_set: bool,
    pub translate: &'a dyn Fn(&str, &[(&str, &str)]) -> String,
}

fn item(label: String, icon: IconName, action: Option<PanelAction>) -> MenuItem<PanelAction> {
    MenuItem { icon: Some(icon), action, ..MenuItem::new(label) }
}

/// `folderMoveMenuItems` (`SLP:816-843`): "Unfiled", then every folder by its path in tree order.
pub fn folder_move_items(inputs: &MenuInputs, file_ids: &[String]) -> Vec<MenuItem<PanelAction>> {
    let mut unique: Vec<&String> = Vec::new();
    for id in file_ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    let files: Vec<&SavedSqlFile> =
        unique.iter().filter_map(|id| inputs.library.files.iter().find(|f| &f.id == *id)).collect();
    let ids: Vec<String> = files.iter().map(|file| file.id.clone()).collect();
    let all_unfiled = !files.is_empty() && files.iter().all(|file| file.folder_id.as_deref().is_none_or(str::is_empty));
    let mut items = vec![MenuItem {
        disabled: files.is_empty() || all_unfiled,
        ..item(
            (inputs.translate)("sqlLibrary.unfiled", &[]),
            IconName::FolderOpen,
            Some(PanelAction::MoveFiles { ids: ids.clone(), folder: None }),
        )
    }];
    let mut ordered: Vec<&SavedSqlFolder> = inputs.library.folders.iter().collect();
    ordered.sort_by(|a, b| {
        folder_depth(inputs.library.folders, &a.id)
            .cmp(&folder_depth(inputs.library.folders, &b.id))
            .then(a.order_index.cmp(&b.order_index))
            .then_with(|| natural_cmp(&a.name, &b.name))
    });
    if !ordered.is_empty() {
        items.push(MenuItem::separator());
    }
    for folder in ordered {
        items.push(MenuItem {
            disabled: files.iter().all(|file| file.folder_id.as_deref() == Some(folder.id.as_str())),
            ..item(
                folder_path(inputs.library.folders, &folder.id),
                IconName::FolderClosed,
                Some(PanelAction::MoveFiles { ids: ids.clone(), folder: Some(folder.id.clone()) }),
            )
        });
    }
    items
}

/// `folderPath` (`SLP:58-69`): the names from the root, joined by " / ".
pub fn folder_path(folders: &[SavedSqlFolder], folder_id: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut current = folders.iter().find(|folder| folder.id == folder_id);
    while let Some(folder) = current {
        if !seen.insert(folder.id.as_str()) {
            break;
        }
        parts.insert(0, folder.name.as_str());
        current = folder
            .parent_folder_id
            .as_deref()
            .and_then(|parent| folders.iter().find(|candidate| candidate.id == parent));
    }
    parts.join(" / ")
}

/// `contextMenuItems`.
pub fn menu_for(target: &ContextTarget, inputs: &MenuInputs) -> Vec<MenuItem<PanelAction>> {
    let t = |key: &str| (inputs.translate)(key, &[]);
    if inputs.selection.has_selection() {
        let files: Vec<String> = {
            let mut ids: Vec<String> = inputs.selection.files.iter().cloned().collect();
            ids.sort();
            ids
        };
        let count = inputs.selection.count().to_string();
        let mut items = Vec::new();
        if !files.is_empty() {
            let mut move_item = item(
                (inputs.translate)("sqlLibrary.moveSelectedToFolder", &[("count", &files.len().to_string())]),
                IconName::FolderClosed,
                None,
            );
            move_item.children = folder_move_items(inputs, &files);
            items.push(move_item);
            items.push(MenuItem::separator());
        }
        items.push(MenuItem {
            destructive: true,
            ..item(
                (inputs.translate)("sqlLibrary.batchDelete", &[("count", &count)]),
                IconName::Trash2,
                Some(PanelAction::BatchDelete),
            )
        });
        items.push(MenuItem::separator());
        items.push(item(t("sqlLibrary.clearSelection"), IconName::X, Some(PanelAction::ClearSelection)));
        return items;
    }
    match target {
        ContextTarget::Panel => {
            let mut items = vec![
                item(t("savedSql.newFolder"), IconName::FolderPlus, Some(PanelAction::NewFolder(None))),
                item(t("savedSql.newQuery"), IconName::FilePlus, Some(PanelAction::NewQuery(None))),
                item(t("sqlLibrary.importDirectory"), IconName::Download, Some(PanelAction::ImportDirectory(None))),
                item(t("sqlLibrary.exportLibrary"), IconName::Upload, Some(PanelAction::ExportFolder(None))),
                MenuItem::separator(),
                item(
                    t("sqlLibrary.openStorageDirectory"),
                    IconName::LocateFixed,
                    Some(PanelAction::OpenStorageDirectory),
                ),
                item(t("sqlLibrary.chooseSyncDirectory"), IconName::FolderCog, Some(PanelAction::ChooseSyncDirectory)),
            ];
            if inputs.sync_dir_set {
                items.push(item(
                    t("sqlLibrary.disableSyncDirectory"),
                    IconName::X,
                    Some(PanelAction::DisableSyncDirectory),
                ));
            }
            items
        }
        ContextTarget::File(id) => vec![
            item(t("savedSql.open"), IconName::FileText, Some(PanelAction::OpenFile(id.clone()))),
            MenuItem {
                disabled: !inputs.has_current_target,
                ..item(
                    t("sqlLibrary.openInCurrentDatabase"),
                    IconName::Play,
                    Some(PanelAction::OpenFileInCurrent(id.clone())),
                )
            },
            item(t("sqlLibrary.exportFile"), IconName::Upload, Some(PanelAction::ExportFile(id.clone()))),
            {
                let mut move_item = item(t("sqlLibrary.moveToFolder"), IconName::FolderClosed, None);
                move_item.children = folder_move_items(inputs, std::slice::from_ref(id));
                move_item
            },
            MenuItem::separator(),
            item(t("savedSql.renameFile"), IconName::Pencil, Some(PanelAction::RenameFile(id.clone()))),
            MenuItem::separator(),
            MenuItem {
                destructive: true,
                ..item(t("savedSql.deleteFile"), IconName::Trash2, Some(PanelAction::DeleteFile(id.clone())))
            },
        ],
        ContextTarget::Folder(id) => vec![
            item(t("savedSql.newSubfolder"), IconName::FolderPlus, Some(PanelAction::NewFolder(Some(id.clone())))),
            item(t("savedSql.newQuery"), IconName::FilePlus, Some(PanelAction::NewQuery(Some(id.clone())))),
            item(
                t("sqlLibrary.importIntoFolder"),
                IconName::Download,
                Some(PanelAction::ImportDirectory(Some(id.clone()))),
            ),
            item(t("sqlLibrary.exportFolder"), IconName::Upload, Some(PanelAction::ExportFolder(Some(id.clone())))),
            MenuItem::separator(),
            item(t("savedSql.renameFolder"), IconName::Pencil, Some(PanelAction::RenameFolder(id.clone()))),
            MenuItem::separator(),
            MenuItem {
                destructive: true,
                ..item(t("savedSql.deleteFolder"), IconName::Trash2, Some(PanelAction::DeleteFolder(id.clone())))
            },
        ],
    }
}

/// `uniqueImportedName` (`SLP:77-99`): `name.sql`, else `name (2).sql`, `name (3).sql`, ...
pub fn unique_name(name: &str, taken: &mut HashSet<String>) -> String {
    use crate::saved_sql::rules::{ensure_sql_extension, strip_sql_extension};
    let normalized = ensure_sql_extension(name);
    let lowered: HashSet<String> = taken.iter().map(|taken| ensure_sql_extension(taken).to_lowercase()).collect();
    if !lowered.contains(&normalized.to_lowercase()) {
        taken.insert(normalized.clone());
        return normalized;
    }
    let base = strip_sql_extension(&normalized);
    let mut counter = 2;
    loop {
        let candidate = format!("{base} ({counter}).sql");
        if !lowered.contains(&candidate.to_lowercase()) {
            taken.insert(candidate.clone());
            return candidate;
        }
        counter += 1;
    }
}

/// The dirty file label (`fileTitleLabel`, `SLP:592-594`): `* name`.
pub fn file_title_label(name: &str, dirty: bool) -> SharedString {
    if dirty {
        format!("* {name}").into()
    } else {
        name.to_string().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: &str, parent: Option<&str>, order: i64, name: &str) -> SavedSqlFolder {
        SavedSqlFolder {
            id: id.into(),
            connection_id: "c".into(),
            parent_folder_id: parent.map(str::to_string),
            name: name.into(),
            order_index: order,
            created_at: "t".into(),
            updated_at: format!("2026-01-0{order}"),
        }
    }

    fn file(id: &str, folder: Option<&str>, name: &str, sql: &str) -> SavedSqlFile {
        SavedSqlFile {
            id: id.into(),
            connection_id: "c1".into(),
            folder_id: folder.map(str::to_string),
            name: name.into(),
            database: "app".into(),
            catalog: None,
            schema: Some("public".into()),
            sql: sql.into(),
            sql_loaded: true,
            order_index: 0,
            open_count: 0,
            opened_at: None,
            created_at: "t".into(),
            updated_at: format!("2026-02-{id}"),
        }
    }

    struct Fixture {
        folders: Vec<SavedSqlFolder>,
        files: Vec<SavedSqlFile>,
    }

    impl Fixture {
        fn new() -> Self {
            Fixture {
                folders: vec![
                    folder("a", None, 1, "Reports"),
                    folder("b", Some("a"), 2, "Daily"),
                    folder("c", None, 3, "Misc"),
                ],
                files: vec![
                    file("01", Some("a"), "sales.sql", "select 1"),
                    file("02", Some("b"), "users.sql", "select * from users"),
                    file("03", None, "scratch.sql", ""),
                ],
            }
        }

        fn rows(&self, query: &str, sort: SortMode, collapsed: &[&str], dragging: bool) -> RowModel {
            let collapsed: HashSet<String> = collapsed.iter().map(|id| id.to_string()).collect();
            let label = |_: &SavedSqlFile| "Alpha".to_string();
            build_rows(&RowInputs {
                library: Library { folders: &self.folders, files: &self.files },
                query: &search_query(query),
                sort,
                collapsed: &collapsed,
                label_of: &label,
                dragging_file: dragging,
            })
        }
    }

    fn ids(model: &RowModel) -> Vec<String> {
        model.rows.iter().map(|row| row.id().to_string()).collect()
    }

    #[test]
    fn folders_seed_collapsed_and_expand_with_counts() {
        let fixture = Fixture::new();
        let mut collapsed = HashSet::new();
        let mut seeded = false;
        seed_collapsed(&mut seeded, &fixture.folders, &mut collapsed);
        assert_eq!(collapsed.len(), 3);
        let collapsed_ids: Vec<&str> = collapsed.iter().map(String::as_str).collect();
        let closed = fixture.rows("", SortMode::Folder, &collapsed_ids, false);
        assert_eq!(ids(&closed), ["a", "c", "03"]);
        assert!(matches!(closed.rows[0], Row::Folder { count: 2, expanded: false, .. }));
        let open = fixture.rows("", SortMode::Folder, &[], false);
        assert_eq!(ids(&open), ["a", "b", "02", "01", "c", "03"]);
        assert!(matches!(open.rows[1], Row::Folder { depth: 1, .. }));
        assert!(matches!(open.rows[2], Row::File { depth: 2, .. }));
    }

    #[test]
    fn search_matches_name_db_schema_sql_connection() {
        let fixture = Fixture::new();
        let by = |q: &str| ids(&fixture.rows(q, SortMode::Folder, &["a", "b", "c"], false));
        assert_eq!(by("sales"), ["a", "01"]);
        // The query expands the matching branch even though everything is collapsed.
        assert!(by("users").contains(&"02".to_string()));
        assert!(by("from users").contains(&"02".to_string()), "the SQL text is searched");
        assert!(by("public").contains(&"03".to_string()), "the schema is searched");
        assert!(by("app").contains(&"03".to_string()), "the database is searched");
        assert!(by("alpha").contains(&"03".to_string()), "the connection label is searched");
        assert!(by("daily").contains(&"02".to_string()), "a folder name matches all its files");
        assert!(by("nomatch").is_empty());
        assert!(!fixture.rows("nomatch", SortMode::Folder, &[], false).has_any_visible);
    }

    #[test]
    fn sort_toggle_date_lists_newest_first_flat() {
        let fixture = Fixture::new();
        let model = fixture.rows("", SortMode::Date, &["a"], false);
        assert!(model.rows.iter().all(|row| match row {
            Row::Folder { depth, .. } | Row::File { depth, .. } => *depth == 0,
            Row::Unfiled => false,
        }));
        // updatedAt strings: files 2026-02-NN beat folders 2026-01-0N; the newest first.
        assert_eq!(ids(&model)[..3], ["03", "02", "01"]);
        assert_eq!(model.rows.len(), 6);
    }

    #[test]
    fn unfiled_header_shows_while_a_file_is_dragged() {
        let fixture = Fixture::new();
        assert!(!ids(&fixture.rows("", SortMode::Folder, &["a", "b", "c"], false))
            .contains(&UNFILED_DROP_TARGET_ID.to_string()));
        assert!(ids(&fixture.rows("", SortMode::Folder, &["a", "b", "c"], true))
            .contains(&UNFILED_DROP_TARGET_ID.to_string()));
    }

    #[test]
    fn multi_select_shift_cmd_and_move_n() {
        let fixture = Fixture::new();
        let model = fixture.rows("", SortMode::Folder, &[], false);
        let mut selection = Selection::default();
        // A plain click selects nothing in the batch set; the caller opens the file.
        assert!(selection.click(ItemKind::File, "02", SelectionIntent::Single, &model.selectable));
        assert!(!selection.has_selection() && selection.is_active(ItemKind::File, "02"));
        // Shift ranges from the last click (02) to 03: folder c in between is included.
        assert!(!selection.click(ItemKind::File, "03", SelectionIntent::Range, &model.selectable));
        assert!(selection.files.contains("02") && selection.files.contains("01") && selection.files.contains("03"));
        assert!(selection.folders.contains("c"));
        // Cmd toggles one off.
        selection.click(ItemKind::File, "01", SelectionIntent::Toggle, &model.selectable);
        assert!(!selection.files.contains("01"));
        // The batch menu offers "Move N SQL to Folder...".
        let translate = |key: &str, args: &[(&str, &str)]| {
            let mut text = key.to_string();
            for (name, value) in args {
                text = format!("{text}[{name}={value}]");
            }
            text
        };
        let items = menu_for(
            &ContextTarget::Panel,
            &MenuInputs {
                library: Library { folders: &fixture.folders, files: &fixture.files },
                selection: &selection,
                has_current_target: false,
                sync_dir_set: false,
                translate: &translate,
            },
        );
        assert_eq!(items[0].label.as_ref(), "sqlLibrary.moveSelectedToFolder[count=2]");
        assert!(items.iter().any(|i| i.destructive && i.action == Some(PanelAction::BatchDelete)));
        assert_eq!(items.last().and_then(|i| i.action.clone()), Some(PanelAction::ClearSelection));
    }

    #[test]
    fn drop_rules_follow_vue() {
        assert_eq!(drop_position(ItemKind::Folder, DropKind::Folder, 16., 32.), Some(DropPosition::Inside));
        assert_eq!(drop_position(ItemKind::Folder, DropKind::Folder, 2., 32.), Some(DropPosition::Before));
        assert_eq!(drop_position(ItemKind::Folder, DropKind::Folder, 30., 32.), Some(DropPosition::After));
        assert_eq!(drop_position(ItemKind::File, DropKind::File, 20., 32.), Some(DropPosition::After));
        assert_eq!(drop_position(ItemKind::File, DropKind::Folder, 1., 32.), Some(DropPosition::Inside));
        assert_eq!(drop_position(ItemKind::File, DropKind::Unfiled, 1., 32.), Some(DropPosition::Inside));
        assert_eq!(drop_position(ItemKind::Folder, DropKind::File, 1., 32.), None);
        assert_eq!(
            drop_action((ItemKind::File, "f"), (DropKind::Folder, "d"), DropPosition::Inside),
            Some(DropAction::MoveFile { dragged: "f".into(), folder: Some("d".into()) })
        );
        assert_eq!(
            drop_action((ItemKind::Folder, "x"), (DropKind::Folder, "y"), DropPosition::Inside),
            Some(DropAction::MoveFolder { dragged: "x".into(), parent: "y".into() })
        );
        assert_eq!(drop_action((ItemKind::File, "f"), (DropKind::File, "g"), DropPosition::Inside), None);
    }

    #[test]
    fn menus_match_vue_panel_file_folder_multi() {
        let fixture = Fixture::new();
        let translate = |key: &str, _: &[(&str, &str)]| key.to_string();
        let selection = Selection::default();
        let inputs = |current: bool, sync: bool| MenuInputs {
            library: Library { folders: &fixture.folders, files: &fixture.files },
            selection: &selection,
            has_current_target: current,
            sync_dir_set: sync,
            translate: &translate,
        };
        let labels = |items: &[MenuItem<PanelAction>]| {
            items.iter().map(|i| if i.separator { "-".to_string() } else { i.label.to_string() }).collect::<Vec<_>>()
        };
        let panel = menu_for(&ContextTarget::Panel, &inputs(false, false));
        assert_eq!(
            labels(&panel),
            [
                "savedSql.newFolder",
                "savedSql.newQuery",
                "sqlLibrary.importDirectory",
                "sqlLibrary.exportLibrary",
                "-",
                "sqlLibrary.openStorageDirectory",
                "sqlLibrary.chooseSyncDirectory"
            ]
        );
        // Every row works (P3.8 Tasks 3 and 4).
        assert!(panel.iter().all(|i| !i.disabled));
        let action_of = |label: &str| panel.iter().find(|i| i.label.as_ref() == label).and_then(|i| i.action.clone());
        assert_eq!(action_of("sqlLibrary.importDirectory"), Some(PanelAction::ImportDirectory(None)));
        assert_eq!(action_of("sqlLibrary.chooseSyncDirectory"), Some(PanelAction::ChooseSyncDirectory));
        let export = panel.iter().find(|i| i.label.as_ref() == "sqlLibrary.exportLibrary").expect("export row");
        assert_eq!(export.action, Some(PanelAction::ExportFolder(None)));
        assert_eq!(
            labels(&menu_for(&ContextTarget::Panel, &inputs(false, true))).last().map(String::as_str),
            Some("sqlLibrary.disableSyncDirectory")
        );
        let file = menu_for(&ContextTarget::File("01".into()), &inputs(false, false));
        assert_eq!(
            labels(&file),
            [
                "savedSql.open",
                "sqlLibrary.openInCurrentDatabase",
                "sqlLibrary.exportFile",
                "sqlLibrary.moveToFolder",
                "-",
                "savedSql.renameFile",
                "-",
                "savedSql.deleteFile"
            ]
        );
        assert!(file[1].disabled, "Open in Current Database needs a current target");
        assert!(!menu_for(&ContextTarget::File("01".into()), &inputs(true, false))[1].disabled);
        assert!(!file[2].disabled && file[7].destructive);
        assert_eq!(file[2].action, Some(PanelAction::ExportFile("01".into())));
        let moves = &file[3].children;
        // "Unfiled" is disabled for 01 (it is in folder a); its own folder's path is disabled.
        assert_eq!(moves[0].label.as_ref(), "sqlLibrary.unfiled");
        assert!(!moves[0].disabled);
        let own = moves.iter().find(|i| i.label.as_ref() == "Reports").expect("folder a");
        assert!(own.disabled);
        assert!(moves.iter().any(|i| i.label.as_ref() == "Reports / Daily"));
        let folder = menu_for(&ContextTarget::Folder("a".into()), &inputs(false, false));
        assert_eq!(
            labels(&folder),
            [
                "savedSql.newSubfolder",
                "savedSql.newQuery",
                "sqlLibrary.importIntoFolder",
                "sqlLibrary.exportFolder",
                "-",
                "savedSql.renameFolder",
                "-",
                "savedSql.deleteFolder"
            ]
        );
        assert_eq!(folder[2].action, Some(PanelAction::ImportDirectory(Some("a".into()))));
        assert!(!folder[2].disabled);
    }

    #[test]
    fn unique_names_count_up() {
        let mut taken: HashSet<String> = ["new_query.sql".to_string()].into();
        assert_eq!(unique_name("new_query.sql", &mut taken), "new_query (2).sql");
        assert_eq!(unique_name("new_query.sql", &mut taken), "new_query (3).sql");
    }

    #[test]
    fn connection_badge_unassociated_and_deleted() {
        let name_of = |id: &str| (id == "c1").then(|| "Alpha".to_string());
        let translate = |key: &str| key.to_string();
        assert_eq!(connection_label("", &name_of, &translate), "sqlLibrary.unassociated");
        assert_eq!(connection_label("gone", &name_of, &translate), "sqlLibrary.deletedConnection");
        assert_eq!(connection_label("c1", &name_of, &translate), "Alpha");
    }

    #[test]
    fn dirty_file_shows_star_italic() {
        assert_eq!(file_title_label("a.sql", true).as_ref(), "* a.sql");
        assert_eq!(file_title_label("a.sql", false).as_ref(), "a.sql");
    }
}
