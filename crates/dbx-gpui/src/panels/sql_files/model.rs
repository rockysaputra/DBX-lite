//! The pure side of the SQL Files panel and of external SQL file tabs (P2.7 Task 10): the stored
//! folders and filter, path rules, the remembered connection of each file, the tree rows, the
//! selection, the menus and the change-detection rules. No GPUI types except [`MenuItem`].
//!
//! Mirrors `components/layout/SqlFilePanel.vue` (SFP), `lib/sqlFile/sqlFileFolders.ts` (SFF),
//! `lib/sql/sqlFileOpen.ts` (SFO), `lib/sql/externalSqlFileTarget.ts` (EST),
//! `lib/sql/externalSqlFileChanges.ts` (ESC) and `lib/selection/orderedListSelection.ts`.

use std::collections::HashSet;

use dbx_app::sql_files::{ExternalSqlFileStatus, SqlFileEntry};
use serde_json::{json, Map, Value};

use crate::icons::IconName;
use crate::panels::sql_library::tree::SelectionIntent;
use crate::tabs::model::FileVersion;
use crate::widgets::context_menu::MenuItem;

/// `DEFAULT_SQL_FILE_FILTER` (SFF:5).
pub const DEFAULT_SQL_FILE_FILTER: &str = "*.sql";
/// `MAX_EXTERNAL_SQL_FILE_TARGETS` (EST:4).
pub const MAX_EXTERNAL_SQL_FILE_TARGETS: usize = 200;
/// `MISSING_FILE_RECHECK_DELAY_MS` (`useExternalSqlFileChanges.ts:60`).
pub const MISSING_FILE_RECHECK_DELAY_MS: u64 = 180;
/// `fileFilterRegexExample` (SFP:46).
pub const FILE_FILTER_REGEX_EXAMPLE: &str = ".*[.](sql|sh|py)$";

// ---------------------------------------------------------------------------------------------
// Stored folders and filter (SFF)
// ---------------------------------------------------------------------------------------------

/// `getSqlFileFolderPaths` over the stored form: the localStorage string (`JSON.stringify(paths)`),
/// or the value the settings store holds. Anything that is not an array of strings reads as empty;
/// non-string entries are dropped.
pub fn folders_from_value(value: &Value) -> Vec<String> {
    match value {
        Value::String(raw) => folders_from_stored(Some(raw)),
        Value::Array(items) => items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

/// `getSqlFileFolderPaths` over the raw localStorage text.
pub fn folders_from_stored(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else { return Vec::new() };
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(items)) => items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

/// What `saveSqlFileFolderPaths` writes.
pub fn folders_to_store(paths: &[String]) -> String {
    serde_json::to_string(paths).unwrap_or_else(|_| "[]".into())
}

/// `getSqlFileFilter`: the trimmed stored filter, `*.sql` when unset or blank.
pub fn filter_from_stored(raw: Option<&str>) -> String {
    let filter = js_trim(raw.unwrap_or(""));
    if filter.is_empty() {
        DEFAULT_SQL_FILE_FILTER.to_string()
    } else {
        filter.to_string()
    }
}

/// What `saveSqlFileFilter` writes: the trimmed filter, `*.sql` when blank.
pub fn filter_to_store(filter: &str) -> String {
    filter_from_stored(Some(filter))
}

fn js_trim(text: &str) -> &str {
    crate::query::rules::js_trim(text)
}

// ---------------------------------------------------------------------------------------------
// Paths and titles (SFO)
// ---------------------------------------------------------------------------------------------

/// `isSqlFilePath`: `/\.sql$/i` on the trimmed path.
pub fn is_sql_file_path(path: &str) -> bool {
    js_trim(path).to_ascii_lowercase().ends_with(".sql")
}

/// `normalizeExternalSqlPath`: trimmed, `\` as `/`, repeated `/` collapsed, one trailing `/` dropped.
pub fn normalize_external_sql_path(path: &str) -> String {
    let mut normalized = String::new();
    let mut previous_slash = false;
    for ch in js_trim(path).chars() {
        let ch = if ch == '\\' { '/' } else { ch };
        if ch == '/' {
            if previous_slash {
                continue;
            }
            previous_slash = true;
        } else {
            previous_slash = false;
        }
        normalized.push(ch);
    }
    if normalized.chars().count() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    normalized
}

fn path_segments(path: &str) -> Vec<String> {
    normalize_external_sql_path(path).split('/').filter(|part| !part.is_empty()).map(str::to_string).collect()
}

/// `sqlFileTitleFromPath`: the last segment, `script.sql` for none.
pub fn sql_file_title_from_path(path: &str) -> String {
    path_segments(path).pop().unwrap_or_else(|| "script.sql".to_string())
}

/// `externalSqlFileDisplayTitles`: the basename, or the shortest trailing path that tells equal
/// basenames apart.
pub fn external_sql_file_display_titles(paths: &[String]) -> Vec<String> {
    let segments: Vec<Vec<String>> = paths.iter().map(|path| path_segments(path)).collect();
    let mut titles: Vec<String> =
        segments.iter().map(|parts| parts.last().cloned().unwrap_or_else(|| "script.sql".to_string())).collect();
    let mut collisions: Vec<(String, Vec<usize>)> = Vec::new();
    for (index, title) in titles.iter().enumerate() {
        match collisions.iter_mut().find(|(name, _)| name == title) {
            Some((_, indexes)) => indexes.push(index),
            None => collisions.push((title.clone(), vec![index])),
        }
    }
    for (_, indexes) in collisions {
        if indexes.len() < 2 {
            continue;
        }
        let max_depth = indexes.iter().map(|&index| segments[index].len()).max().unwrap_or(0);
        for depth in 2..=max_depth {
            let candidates: Vec<String> = indexes
                .iter()
                .map(|&index| {
                    let parts = &segments[index];
                    parts[parts.len().saturating_sub(depth)..].join("/")
                })
                .collect();
            let unique: HashSet<&String> = candidates.iter().collect();
            if unique.len() != candidates.len() {
                continue;
            }
            for (&index, candidate) in indexes.iter().zip(candidates) {
                titles[index] = candidate;
            }
            break;
        }
    }
    titles
}

/// `folderName` (SFP:282): the last segment of the folder path, the path itself for none.
pub fn folder_name(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    normalized.split('/').rfind(|part| !part.is_empty()).map(str::to_string).unwrap_or_else(|| path.to_string())
}

/// `normalizedSqlFileName` (SFP:379): `.sql` is appended unless the trimmed name ends with it.
pub fn normalized_sql_file_name(name: &str) -> String {
    let trimmed = js_trim(name);
    if is_sql_file_path(trimmed) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.sql")
    }
}

/// `normalizedRenamedFileName` (SFP:384): only a file that is `.sql` now keeps `.sql`.
pub fn normalized_renamed_file_name(name: &str, current_name: &str) -> String {
    let trimmed = js_trim(name);
    if is_sql_file_path(current_name) {
        normalized_sql_file_name(trimmed)
    } else {
        trimmed.to_string()
    }
}

/// `target.entry.name.replace(/\.sql$/i, "")` (SFP:411): the rename dialog's initial text.
pub fn rename_draft(name: &str) -> String {
    if name.to_ascii_lowercase().ends_with(".sql") {
        name[..name.len() - 4].to_string()
    } else {
        name.to_string()
    }
}

/// `formatSqlFileSize` (SFO).
pub fn format_sql_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.;
    let mut unit = units[0];
    for next in &units[1..] {
        if value < 1024. {
            break;
        }
        value /= 1024.;
        unit = next;
    }
    if value >= 10. {
        format!("{value:.1} {unit}")
    } else {
        format!("{value:.2} {unit}")
    }
}

// ---------------------------------------------------------------------------------------------
// The remembered connection of each file (EST)
// ---------------------------------------------------------------------------------------------

/// `ExternalSqlFileTarget`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalFileTarget {
    pub connection_id: String,
    pub database: String,
    pub catalog: Option<String>,
    pub schema: Option<String>,
}

impl ExternalFileTarget {
    /// `unassociatedExternalSqlFileTarget`.
    pub fn unassociated() -> Self {
        Self::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredTarget {
    pub path: String,
    pub target: ExternalFileTarget,
    pub updated_at: f64,
}

/// `loadExternalSqlFileTargets`: items that are not well formed are dropped; a catalog or schema is
/// absent or a string (a `null` fails the check, as in Vue).
pub fn targets_from_value(value: &Value) -> Vec<StoredTarget> {
    let Value::Array(items) = value else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let object = item.as_object()?;
            let text = |key: &str| object.get(key)?.as_str().map(str::to_string);
            let optional = |key: &str| match object.get(key) {
                None => Some(None),
                Some(Value::String(value)) => Some(Some(value.clone())),
                Some(_) => None,
            };
            Some(StoredTarget {
                path: text("path")?,
                target: ExternalFileTarget {
                    connection_id: text("connectionId")?,
                    database: text("database")?,
                    catalog: optional("catalog")?,
                    schema: optional("schema")?,
                },
                updated_at: object.get("updatedAt")?.as_f64()?,
            })
        })
        .collect()
}

pub fn targets_to_value(targets: &[StoredTarget]) -> Value {
    Value::Array(
        targets
            .iter()
            .map(|stored| {
                let mut object = Map::new();
                object.insert("path".into(), json!(stored.path));
                object.insert("connectionId".into(), json!(stored.target.connection_id));
                object.insert("database".into(), json!(stored.target.database));
                if let Some(catalog) = &stored.target.catalog {
                    object.insert("catalog".into(), json!(catalog));
                }
                if let Some(schema) = &stored.target.schema {
                    object.insert("schema".into(), json!(schema));
                }
                object.insert("updatedAt".into(), json!(stored.updated_at));
                Value::Object(object)
            })
            .collect(),
    )
}

/// `rememberExternalSqlFileTarget` (EST:51-59): an unassociated target forgets the path; any other
/// goes first, the list keeps [`MAX_EXTERNAL_SQL_FILE_TARGETS`].
pub fn remember_target(list: &mut Vec<StoredTarget>, path: &str, target: &ExternalFileTarget, now: f64) {
    let normalized = normalize_external_sql_path(path);
    if normalized.is_empty() {
        return;
    }
    list.retain(|item| item.path != normalized);
    if target.connection_id.is_empty() {
        return;
    }
    list.insert(0, StoredTarget { path: normalized, target: target.clone(), updated_at: now });
    list.truncate(MAX_EXTERNAL_SQL_FILE_TARGETS);
}

/// `moveExternalSqlFileTarget` (EST:61-71): a renamed file keeps its connection.
pub fn move_target(list: &mut Vec<StoredTarget>, previous: &str, next: &str, now: f64) {
    let (previous, next) = (normalize_external_sql_path(previous), normalize_external_sql_path(next));
    if previous.is_empty() || next.is_empty() || previous == next {
        return;
    }
    let moved = list.iter().find(|item| item.path == previous).cloned();
    list.retain(|item| item.path != previous && item.path != next);
    if let Some(mut moved) = moved {
        moved.path = next;
        moved.updated_at = now;
        list.insert(0, moved);
        list.truncate(MAX_EXTERNAL_SQL_FILE_TARGETS);
    }
}

/// `forgetExternalSqlFileTarget` (EST:73-77).
pub fn forget_target(list: &mut Vec<StoredTarget>, path: &str) {
    let normalized = normalize_external_sql_path(path);
    if normalized.is_empty() {
        return;
    }
    list.retain(|item| item.path != normalized);
}

/// `resolveExternalSqlFileTarget` (EST:79-83): the remembered target while its connection exists.
pub fn resolve_target(
    list: &[StoredTarget],
    path: &str,
    connection_exists: &dyn Fn(&str) -> bool,
    fallback: ExternalFileTarget,
) -> ExternalFileTarget {
    let normalized = normalize_external_sql_path(path);
    match list.iter().find(|item| item.path == normalized) {
        Some(saved) if connection_exists(&saved.target.connection_id) => saved.target.clone(),
        _ => fallback,
    }
}

// ---------------------------------------------------------------------------------------------
// Change detection (ESC, `useExternalSqlFileChanges.ts`)
// ---------------------------------------------------------------------------------------------

/// `externalSqlFileMetadataMatches`.
pub fn metadata_matches(version: Option<&FileVersion>, status: &ExternalSqlFileStatus) -> bool {
    match (version, status) {
        (Some(version), ExternalSqlFileStatus::Present { size_bytes, modified_ns }) => {
            version.size_bytes == *size_bytes && version.modified_ns == *modified_ns
        }
        _ => false,
    }
}

/// `externalSqlFileContentMatchesBaseline`: the stored hash, or the text the tab was opened or saved with.
pub fn content_matches_baseline(
    version: Option<&FileVersion>,
    original_sql: Option<&str>,
    snapshot_hash: &str,
    snapshot_content: &str,
) -> bool {
    version.is_some_and(|version| version.content_hash == snapshot_hash) || original_sql == Some(snapshot_content)
}

/// `externalSqlFileVersionWasIgnored`.
pub fn version_was_ignored(ignored: Option<&FileVersion>, snapshot_hash: &str) -> bool {
    ignored.is_some_and(|version| version.content_hash == snapshot_hash)
}

// ---------------------------------------------------------------------------------------------
// Tree rows
// ---------------------------------------------------------------------------------------------

/// A visible tree entry (`flatTree`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub depth: usize,
}

/// `flatTree` (SFP:296): entries in order, the children of an expanded directory after it.
pub fn flat_tree(entries: &[SqlFileEntry], expanded: &HashSet<String>) -> Vec<FlatEntry> {
    fn walk(items: &[SqlFileEntry], depth: usize, expanded: &HashSet<String>, out: &mut Vec<FlatEntry>) {
        for item in items {
            out.push(FlatEntry { name: item.name.clone(), path: item.path.clone(), is_dir: item.is_dir, depth });
            if item.is_dir && expanded.contains(&item.path) {
                walk(&item.children, depth + 1, expanded, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(entries, 0, expanded, &mut out);
    out
}

/// `collectPaths` (SFP:153): every path of the tree.
pub fn collect_paths(entries: &[SqlFileEntry], into: &mut HashSet<String>) {
    for entry in entries {
        into.insert(entry.path.clone());
        if entry.is_dir && !entry.children.is_empty() {
            collect_paths(&entry.children, into);
        }
    }
}

/// `collectDirPaths` (SFP:246): every directory path of the tree.
pub fn collect_dir_paths(entries: &[SqlFileEntry], into: &mut HashSet<String>) {
    for entry in entries {
        if entry.is_dir {
            into.insert(entry.path.clone());
            collect_dir_paths(&entry.children, into);
        }
    }
}

/// Folder after a rescan (SFP:121-151): the expand state keeps only the paths that still exist.
pub fn prune_expanded(expanded: &HashSet<String>, entries: &[SqlFileEntry]) -> HashSet<String> {
    let mut present = HashSet::new();
    collect_paths(entries, &mut present);
    expanded.iter().filter(|path| present.contains(*path)).cloned().collect()
}

/// The subtree of a directory: `expandSubtree` adds the directory and every directory beneath it.
pub fn expand_subtree(expanded: &mut HashSet<String>, dir: &SqlFileEntry) {
    expanded.insert(dir.path.clone());
    collect_dir_paths(&dir.children, expanded);
}

/// `collapseSubtree`: the directory and every directory beneath it leave the expanded set.
pub fn collapse_subtree(expanded: &mut HashSet<String>, dir: &SqlFileEntry) {
    let mut subtree = HashSet::new();
    collect_dir_paths(&dir.children, &mut subtree);
    subtree.insert(dir.path.clone());
    expanded.retain(|path| !subtree.contains(path));
}

/// Finds an entry by path in a tree.
pub fn find_entry<'a>(entries: &'a [SqlFileEntry], path: &str) -> Option<&'a SqlFileEntry> {
    for entry in entries {
        if entry.path == path {
            return Some(entry);
        }
        if entry.is_dir {
            if let Some(found) = find_entry(&entry.children, path) {
                return Some(found);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Selection (`orderedListSelection`, SFP:62-377)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemType {
    FolderHeader,
    Dir,
    File,
}

/// An item of the visible list (`OrderedListSelectionItem`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
    pub kind: ItemType,
    pub id: String,
}

/// What a click did: a plain click goes on to activate the row (open the file, toggle the folder).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickOutcome {
    Activate,
    Handled,
    /// The row is not in the visible list.
    Ignored,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathSelection {
    pub selected: HashSet<String>,
    pub active: Option<String>,
    pub anchor: Option<usize>,
}

impl PathSelection {
    /// `clearSelection`.
    pub fn clear(&mut self) {
        *self = PathSelection::default();
    }

    /// `isPathHighlighted`.
    pub fn is_highlighted(&self, path: &str) -> bool {
        self.active.as_deref() == Some(path) || self.selected.contains(path)
    }

    /// `orderedListRangeAnchorIndex`.
    fn range_anchor(&self, items: &[ListItem]) -> Option<usize> {
        if let Some(anchor) = self.anchor.filter(|anchor| *anchor < items.len()) {
            return Some(anchor);
        }
        let active = self.active.as_ref()?;
        items.iter().position(|item| &item.id == active)
    }

    /// `selectRangeTo` (SFP:327).
    fn select_range_to(&mut self, current: usize, items: &[ListItem]) {
        let Some(anchor) = self.range_anchor(items) else {
            self.selected = items.get(current).map(|item| item.id.clone()).into_iter().collect();
            self.anchor = Some(current);
            return;
        };
        let (start, end) = (anchor.min(current), anchor.max(current));
        for item in items.iter().take(end + 1).skip(start) {
            self.selected.insert(item.id.clone());
        }
    }

    /// `handlePathClick` (SFP:346).
    pub fn click(&mut self, path: &str, kind: ItemType, intent: SelectionIntent, items: &[ListItem]) -> ClickOutcome {
        let Some(current) = items.iter().position(|item| item.id == path && item.kind == kind) else {
            return ClickOutcome::Ignored;
        };
        match intent {
            SelectionIntent::Range => {
                self.select_range_to(current, items);
                ClickOutcome::Handled
            }
            SelectionIntent::Toggle => {
                if !self.selected.remove(path) {
                    self.selected.insert(path.to_string());
                }
                self.anchor = Some(current);
                ClickOutcome::Handled
            }
            SelectionIntent::Single => {
                self.selected.clear();
                self.active = Some(path.to_string());
                self.anchor = Some(current);
                ClickOutcome::Activate
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Menus (SFP:453-511, `shell.md` SqlFilePanel order)
// ---------------------------------------------------------------------------------------------

/// The right-click target (`ContextTarget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextTarget {
    Panel,
    FolderHeader { folder: String },
    Dir { folder: String, path: String },
    File { folder: String, path: String, name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlFileAction {
    OpenFolder,
    RefreshAll,
    NewFile { root: String, dir: String },
    Reveal(String),
    CopyPath(String),
    ExpandAll(String),
    CollapseAll(String),
    ExpandSubtree { folder: String, dir: String },
    CollapseSubtree { folder: String, dir: String },
    RefreshFolder(String),
    RemoveFolder(String),
    OpenFile(String),
    ExecuteFile(String),
    RenameFile { folder: String, path: String, name: String },
    DeleteFile { folder: String, path: String, name: String },
}

type Item = MenuItem<SqlFileAction>;

fn row(label: String, icon: IconName, action: SqlFileAction) -> Item {
    let mut item = MenuItem::new(label);
    item.icon = Some(icon);
    item.action = Some(action);
    item
}

fn destructive(mut item: Item) -> Item {
    item.destructive = true;
    item
}

fn disabled(mut item: Item) -> Item {
    item.disabled = true;
    item.action = None;
    item
}

/// `contextMenuItems` (SFP:453-511). `has_folders`: a folder is open; `folder_known`: the owning
/// folder still exists (the Expand and Collapse rows are disabled otherwise). Execute SQL file
/// opens the streaming executor (P3.8).
pub fn menu_for(
    target: &ContextTarget,
    has_folders: bool,
    folder_known: bool,
    translate: &dyn Fn(&str) -> String,
) -> Vec<Item> {
    let t = |key: &str| translate(key);
    match target {
        ContextTarget::Panel => {
            let mut items = vec![row(t("sqlFileTree.openFolder"), IconName::FolderOpen, SqlFileAction::OpenFolder)];
            if has_folders {
                items.push(MenuItem::separator());
                items.push(row(t("sqlFileTree.refreshAll"), IconName::RefreshCw, SqlFileAction::RefreshAll));
            }
            items
        }
        ContextTarget::FolderHeader { folder } => {
            let mut expand =
                row(t("sqlFileTree.expandAll"), IconName::ChevronsUpDown, SqlFileAction::ExpandAll(folder.clone()));
            let mut collapse =
                row(t("sqlFileTree.collapseAll"), IconName::ChevronsDownUp, SqlFileAction::CollapseAll(folder.clone()));
            if !folder_known {
                expand = disabled(expand);
                collapse = disabled(collapse);
            }
            vec![
                row(
                    t("sqlFileTree.newSqlFile"),
                    IconName::FilePlus,
                    SqlFileAction::NewFile { root: folder.clone(), dir: folder.clone() },
                ),
                MenuItem::separator(),
                row(
                    t("sqlFileTree.revealInFileManager"),
                    IconName::FolderSearch,
                    SqlFileAction::Reveal(folder.clone()),
                ),
                row(t("sqlFileTree.copyPath"), IconName::Copy, SqlFileAction::CopyPath(folder.clone())),
                MenuItem::separator(),
                expand,
                collapse,
                MenuItem::separator(),
                row(t("sqlFileTree.refreshFolder"), IconName::RefreshCw, SqlFileAction::RefreshFolder(folder.clone())),
                MenuItem::separator(),
                destructive(row(
                    t("sqlFileTree.removeFolder"),
                    IconName::Trash2,
                    SqlFileAction::RemoveFolder(folder.clone()),
                )),
            ]
        }
        ContextTarget::Dir { folder, path } => vec![
            row(
                t("sqlFileTree.newSqlFile"),
                IconName::FilePlus,
                SqlFileAction::NewFile { root: folder.clone(), dir: path.clone() },
            ),
            MenuItem::separator(),
            row(t("sqlFileTree.revealInFileManager"), IconName::FolderSearch, SqlFileAction::Reveal(path.clone())),
            row(t("sqlFileTree.copyPath"), IconName::Copy, SqlFileAction::CopyPath(path.clone())),
            MenuItem::separator(),
            row(
                t("sqlFileTree.expandAll"),
                IconName::ChevronsUpDown,
                SqlFileAction::ExpandSubtree { folder: folder.clone(), dir: path.clone() },
            ),
            row(
                t("sqlFileTree.collapseAll"),
                IconName::ChevronsDownUp,
                SqlFileAction::CollapseSubtree { folder: folder.clone(), dir: path.clone() },
            ),
        ],
        ContextTarget::File { folder, path, name } => {
            let mut items =
                vec![row(t("sqlFileTree.openFile"), IconName::FileCode, SqlFileAction::OpenFile(path.clone()))];
            if is_sql_file_path(name) {
                items.push(row(
                    t("sqlFileTree.executeSqlFile"),
                    IconName::Play,
                    SqlFileAction::ExecuteFile(path.clone()),
                ));
            }
            items.push(MenuItem::separator());
            items.push(row(
                t("sqlFileTree.revealInFileManager"),
                IconName::FolderSearch,
                SqlFileAction::Reveal(path.clone()),
            ));
            items.push(row(t("sqlFileTree.copyPath"), IconName::Copy, SqlFileAction::CopyPath(path.clone())));
            items.push(MenuItem::separator());
            items.push(row(
                t("sqlFileTree.renameFile"),
                IconName::Pencil,
                SqlFileAction::RenameFile { folder: folder.clone(), path: path.clone(), name: name.clone() },
            ));
            items.push(MenuItem::separator());
            items.push(destructive(row(
                t("sqlFileTree.deleteFile"),
                IconName::Trash2,
                SqlFileAction::DeleteFile { folder: folder.clone(), path: path.clone(), name: name.clone() },
            )));
            items
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str, path: &str, children: Vec<SqlFileEntry>) -> SqlFileEntry {
        SqlFileEntry { name: name.into(), path: path.into(), is_dir: true, children }
    }

    fn file(name: &str, path: &str) -> SqlFileEntry {
        SqlFileEntry { name: name.into(), path: path.into(), is_dir: false, children: vec![] }
    }

    fn labels(items: &[Item]) -> Vec<String> {
        items.iter().map(|item| if item.separator { "-".into() } else { item.label.to_string() }).collect()
    }

    fn key(key: &str) -> String {
        key.to_string()
    }

    #[test]
    fn stored_values_round_trip() {
        assert_eq!(folders_from_stored(Some(r#"["/a",3,"/b",null]"#)), ["/a", "/b"]);
        assert!(folders_from_stored(Some("{oops")).is_empty());
        assert!(folders_from_stored(Some(r#"{"a":1}"#)).is_empty());
        assert!(folders_from_stored(None).is_empty());
        assert_eq!(folders_from_value(&json!(["/x"])), ["/x"]);
        assert_eq!(folders_to_store(&["/work/sql".into(), "/tmp/x y".into()]), r#"["/work/sql","/tmp/x y"]"#);
        assert_eq!(filter_from_stored(None), "*.sql");
        assert_eq!(filter_from_stored(Some("  ")), "*.sql");
        assert_eq!(filter_from_stored(Some(" *.psql ")), "*.psql");
        assert_eq!(filter_to_store(" *.sql;*.ddl "), "*.sql;*.ddl");
        assert_eq!(filter_to_store("  "), "*.sql");
    }

    #[test]
    fn paths_and_titles_follow_vue() {
        assert_eq!(normalize_external_sql_path("  C:\\a\\\\b//c.sql/ "), "C:/a/b/c.sql");
        assert_eq!(normalize_external_sql_path("/"), "/");
        assert!(is_sql_file_path(" Q.SQL ") && !is_sql_file_path("a.txt"));
        assert_eq!(sql_file_title_from_path("/x/y/report.sql"), "report.sql");
        assert_eq!(sql_file_title_from_path("/"), "script.sql");
        let titles = external_sql_file_display_titles(&[
            "/a/x/report.sql".into(),
            "/b/x/report.sql".into(),
            "/a/other.sql".into(),
            "/c/y/report.sql".into(),
        ]);
        // Two levels repeat (`x/report.sql`), so the three `report.sql` take three; `other.sql` is unique.
        assert_eq!(titles, ["a/x/report.sql", "b/x/report.sql", "other.sql", "c/y/report.sql"]);
        assert_eq!(folder_name("C:\\work\\sql\\"), "sql");
        assert_eq!(normalized_sql_file_name(" a "), "a.sql");
        assert_eq!(normalized_sql_file_name("a.SQL"), "a.SQL");
        assert_eq!(normalized_renamed_file_name("x", "old.py"), "x");
        assert_eq!(normalized_renamed_file_name("x", "old.sql"), "x.sql");
        assert_eq!(rename_draft("a.SQL"), "a");
        assert_eq!(rename_draft("a.py"), "a.py");
        assert_eq!(format_sql_file_size(512), "512 B");
        assert_eq!(format_sql_file_size(1536), "1.50 KB");
        assert_eq!(format_sql_file_size(70 * 1024 * 1024), "70.0 MB");
    }

    #[test]
    fn targets_remember_move_forget_and_resolve() {
        let target = |connection: &str| ExternalFileTarget {
            connection_id: connection.into(),
            database: "db".into(),
            catalog: None,
            schema: Some("s".into()),
        };
        let mut list = Vec::new();
        remember_target(&mut list, "C:\\q\\a.sql", &target("c1"), 1.);
        remember_target(&mut list, "/q/b.sql", &target("c2"), 2.);
        assert_eq!(list.iter().map(|item| item.path.as_str()).collect::<Vec<_>>(), ["/q/b.sql", "C:/q/a.sql"]);
        // Unassociated forgets.
        remember_target(&mut list, "/q/b.sql", &ExternalFileTarget::unassociated(), 3.);
        assert_eq!(list.len(), 1);
        move_target(&mut list, "C:/q/a.sql", "C:/q/z.sql", 4.);
        assert_eq!(list[0].path, "C:/q/z.sql");
        assert_eq!(list[0].updated_at, 4.);
        let exists = |id: &str| id == "c1";
        assert_eq!(resolve_target(&list, "C:\\q\\z.sql", &exists, ExternalFileTarget::unassociated()), target("c1"));
        assert_eq!(
            resolve_target(&list, "/other.sql", &exists, ExternalFileTarget::unassociated()),
            ExternalFileTarget::unassociated()
        );
        assert_eq!(
            resolve_target(&list, "C:/q/z.sql", &|_| false, ExternalFileTarget::unassociated()),
            ExternalFileTarget::unassociated()
        );
        forget_target(&mut list, "C:/q/z.sql");
        assert!(list.is_empty());
        // The cap.
        for index in 0..205 {
            remember_target(&mut list, &format!("/f{index}.sql"), &target("c1"), index as f64);
        }
        assert_eq!(list.len(), MAX_EXTERNAL_SQL_FILE_TARGETS);
        assert_eq!(list[0].path, "/f204.sql");
        // JSON form: a missing schema key stays absent, a `null` schema drops the item.
        let value = targets_to_value(&list[..1]);
        assert_eq!(targets_from_value(&value), list[..1]);
        let stored = json!([
            {"path": "/a.sql", "connectionId": "c", "database": "d", "updatedAt": 1},
            {"path": "/b.sql", "connectionId": "c", "database": "d", "schema": null, "updatedAt": 1},
            {"path": 5}
        ]);
        assert_eq!(targets_from_value(&stored).len(), 1);
    }

    #[test]
    fn change_rules() {
        let version = FileVersion { size_bytes: 3, modified_ns: "9".into(), content_hash: "h1".into() };
        let present = |size: u64, ns: &str| ExternalSqlFileStatus::Present { size_bytes: size, modified_ns: ns.into() };
        assert!(metadata_matches(Some(&version), &present(3, "9")));
        assert!(!metadata_matches(Some(&version), &present(4, "9")));
        assert!(!metadata_matches(Some(&version), &ExternalSqlFileStatus::Missing));
        assert!(!metadata_matches(None, &present(3, "9")));
        assert!(content_matches_baseline(Some(&version), Some("x"), "h1", "other"));
        assert!(content_matches_baseline(None, Some("same"), "h2", "same"));
        assert!(!content_matches_baseline(Some(&version), None, "h2", "same"));
        assert!(version_was_ignored(Some(&version), "h1") && !version_was_ignored(None, "h1"));
    }

    #[test]
    fn tree_rows_and_subtrees() {
        let tree = vec![
            dir(
                "a",
                "/r/a",
                vec![dir("b", "/r/a/b", vec![file("x.sql", "/r/a/b/x.sql")]), file("y.sql", "/r/a/y.sql")],
            ),
            file("z.sql", "/r/z.sql"),
        ];
        let mut expanded = HashSet::new();
        assert_eq!(flat_tree(&tree, &expanded).iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a", "z.sql"]);
        expand_subtree(&mut expanded, &tree[0]);
        let flat = flat_tree(&tree, &expanded);
        assert_eq!(
            flat.iter().map(|e| (e.name.as_str(), e.depth)).collect::<Vec<_>>(),
            [("a", 0), ("b", 1), ("x.sql", 2), ("y.sql", 1), ("z.sql", 0)]
        );
        collapse_subtree(&mut expanded, &tree[0]);
        assert!(expanded.is_empty());
        // A rescan keeps only paths that still exist.
        let stale: HashSet<String> = ["/r/a".to_string(), "/gone".to_string()].into();
        assert_eq!(prune_expanded(&stale, &tree), HashSet::from(["/r/a".to_string()]));
        assert_eq!(find_entry(&tree, "/r/a/b/x.sql").map(|e| e.name.as_str()), Some("x.sql"));
    }

    #[test]
    fn selection_matches_ordered_list_rules() {
        let items: Vec<ListItem> = [
            (ItemType::FolderHeader, "/r"),
            (ItemType::File, "/r/a.sql"),
            (ItemType::File, "/r/b.sql"),
            (ItemType::File, "/r/c.sql"),
        ]
        .iter()
        .map(|(kind, id)| ListItem { kind: *kind, id: (*id).into() })
        .collect();
        let mut selection = PathSelection::default();
        assert_eq!(
            selection.click("/r/a.sql", ItemType::File, SelectionIntent::Single, &items),
            ClickOutcome::Activate
        );
        assert!(selection.is_highlighted("/r/a.sql") && selection.selected.is_empty());
        // Shift from the active row selects the range.
        assert_eq!(selection.click("/r/c.sql", ItemType::File, SelectionIntent::Range, &items), ClickOutcome::Handled);
        assert_eq!(selection.selected.len(), 3);
        // Cmd toggles one off and moves the anchor.
        selection.click("/r/b.sql", ItemType::File, SelectionIntent::Toggle, &items);
        assert!(!selection.selected.contains("/r/b.sql") && selection.anchor == Some(2));
        // A plain click clears the selection.
        selection.click("/r/b.sql", ItemType::File, SelectionIntent::Single, &items);
        assert!(selection.selected.is_empty() && selection.active.as_deref() == Some("/r/b.sql"));
        assert_eq!(selection.click("/r/zzz", ItemType::File, SelectionIntent::Single, &items), ClickOutcome::Ignored);
        // No anchor and no active row: the range selects just the clicked item.
        let mut fresh = PathSelection::default();
        fresh.click("/r/b.sql", ItemType::File, SelectionIntent::Range, &items);
        assert_eq!(fresh.selected, HashSet::from(["/r/b.sql".to_string()]));
        selection.clear();
        assert_eq!(selection, PathSelection::default());
    }

    #[test]
    fn menus_match_vue_per_node() {
        let tr = |k: &str| key(k.trim_start_matches("sqlFileTree."));
        let panel = menu_for(&ContextTarget::Panel, false, true, &tr);
        assert_eq!(labels(&panel), ["openFolder"]);
        let panel = menu_for(&ContextTarget::Panel, true, true, &tr);
        assert_eq!(labels(&panel), ["openFolder", "-", "refreshAll"]);
        let header = menu_for(&ContextTarget::FolderHeader { folder: "/r".into() }, true, true, &tr);
        assert_eq!(
            labels(&header),
            [
                "newSqlFile",
                "-",
                "revealInFileManager",
                "copyPath",
                "-",
                "expandAll",
                "collapseAll",
                "-",
                "refreshFolder",
                "-",
                "removeFolder"
            ]
        );
        assert!(header.last().is_some_and(|item| item.destructive));
        let gone = menu_for(&ContextTarget::FolderHeader { folder: "/r".into() }, true, false, &tr);
        assert!(gone.iter().filter(|item| item.disabled).count() == 2);
        let sub = menu_for(&ContextTarget::Dir { folder: "/r".into(), path: "/r/a".into() }, true, true, &tr);
        assert_eq!(
            labels(&sub),
            ["newSqlFile", "-", "revealInFileManager", "copyPath", "-", "expandAll", "collapseAll"]
        );
        let sql = menu_for(
            &ContextTarget::File { folder: "/r".into(), path: "/r/a.sql".into(), name: "a.sql".into() },
            true,
            true,
            &tr,
        );
        assert_eq!(
            labels(&sql),
            [
                "openFile",
                "executeSqlFile",
                "-",
                "revealInFileManager",
                "copyPath",
                "-",
                "renameFile",
                "-",
                "deleteFile"
            ]
        );
        // Execute SQL file is enabled (P3.8, SFP:273-280); Delete is destructive.
        assert!(!sql[1].disabled);
        assert_eq!(sql[1].action, Some(SqlFileAction::ExecuteFile("/r/a.sql".into())));
        assert!(sql.last().is_some_and(|item| item.destructive));
        // A non-SQL file has no Execute row.
        let other = menu_for(
            &ContextTarget::File { folder: "/r".into(), path: "/r/a.py".into(), name: "a.py".into() },
            true,
            true,
            &tr,
        );
        assert_eq!(labels(&other)[..2], ["openFile", "-"]);
    }
}
