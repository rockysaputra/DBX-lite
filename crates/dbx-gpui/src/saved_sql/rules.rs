//! The pure SQL Library rules: names, name conflicts, ordering, folder depth, the welcome ranking,
//! the per-database index, clipboard targets, folder counts and execution targets. Each function
//! cites the Vue module it ports (`lib/savedSql/*.ts`, `stores/savedSqlStore.ts`, `App.vue`); the
//! parity fixture `tests/fixtures/tabs-parity.json` replays them (`tests/tabs_parity.rs`).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use dbx_core::saved_sql::{SavedSqlFile, SavedSqlFolder};
use serde_json::json;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

use crate::panels::history::time::parse_js_date_ms;
use crate::sidebar::node::TreeNode;

pub use crate::tabs::model::ensure_sql_extension;

/// `stripSqlExtension` (`savedSqlFileName.ts:6-8`): `name.replace(/\.sql$/i, "")`.
pub fn strip_sql_extension(name: &str) -> String {
    let n = name.len();
    if n >= 4 && name.is_char_boundary(n - 4) && name[n - 4..].eq_ignore_ascii_case(".sql") {
        name[..n - 4].to_string()
    } else {
        name.to_string()
    }
}

/// `String.prototype.trim` (also removes the BOM and the Unicode spaces, unlike `str::trim`).
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `defaultSavedSqlName` (`App.vue:1527-1531`): the trimmed title (`query` when blank) with runs of
/// whitespace turned into `_`, then `.sql` unless the name already ends with it (case-sensitive,
/// as `endsWith(".sql")`).
pub fn default_saved_sql_name(title: &str) -> String {
    let trimmed = js_trim(title);
    let trimmed = if trimmed.is_empty() { "query" } else { trimmed };
    let mut normalized = String::with_capacity(trimmed.len());
    let mut in_space = false;
    for c in trimmed.chars() {
        if c.is_whitespace() || c == '\u{feff}' {
            if !in_space {
                normalized.push('_');
            }
            in_space = true;
        } else {
            in_space = false;
            normalized.push(c);
        }
    }
    if normalized.ends_with(".sql") {
        normalized
    } else {
        format!("{normalized}.sql")
    }
}

/// `savedSqlNameKey` (`SSS:105-107`): the name with `.sql`, lower-cased.
pub fn name_key(name: &str) -> String {
    ensure_sql_extension(name).to_lowercase()
}

/// `savedSqlNameScopeKey` (`SSS:109-112`): names are unique per (connection, folder); the execution
/// target does not matter.
pub fn name_scope_key(connection_id: &str, folder_id: Option<&str>) -> String {
    json!(["library-folder", connection_id, folder_id.filter(|id| !id.is_empty())]).to_string()
}

/// `savedSqlNameIdentity` (`SSS:114-116`).
pub fn name_identity(connection_id: &str, folder_id: Option<&str>, name: &str) -> String {
    json!([name_scope_key(connection_id, folder_id), name_key(name)]).to_string()
}

/// The identity of a file (`name_identity` of its own fields).
pub fn file_name_identity(file: &SavedSqlFile) -> String {
    name_identity(&file.connection_id, file.folder_id.as_deref(), &file.name)
}

/// `savedSqlTreeIdentity` (`SSS:118-120`): what changes the sidebar's Queries rows.
pub fn tree_identity(file: &SavedSqlFile) -> String {
    json!([
        file.id,
        file.connection_id,
        file.catalog.as_deref().filter(|c| !c.is_empty()),
        file.database,
        file.schema,
        file.name
    ])
    .to_string()
}

/// `normalizedCatalog` (`SSS:97-99`): an empty catalog is none.
pub fn normalized_catalog(catalog: Option<&str>) -> Option<String> {
    catalog.filter(|c| !c.is_empty()).map(str::to_string)
}

// ---------------------------------------------------------------------------------------------
// Collation: `new Intl.Collator(undefined, { numeric: true, sensitivity: "base" })`
// ---------------------------------------------------------------------------------------------

/// A sort key per character: punctuation and spaces, then digits, then letters; letters compare
/// without case and accents (`sensitivity: "base"`).
fn fold(c: char) -> (u8, char) {
    let base = std::iter::once(c).nfd().find(|x| !is_combining_mark(*x)).unwrap_or(c);
    let lower = base.to_lowercase().next().unwrap_or(base);
    let class = if lower.is_alphabetic() {
        2
    } else if lower.is_numeric() {
        1
    } else {
        0
    };
    (class, lower)
}

/// The numeric, base-sensitivity collator the library uses everywhere (`compare` of the stores and
/// `localeCompare(.., undefined, { numeric: true, sensitivity: "base" })`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                if x.is_ascii_digit() && y.is_ascii_digit() {
                    let take = |it: &mut std::iter::Peekable<std::str::Chars<'_>>| {
                        let mut digits = String::new();
                        while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                            digits.push(c);
                            it.next();
                        }
                        digits.trim_start_matches('0').to_string()
                    };
                    let (dl, dr) = (take(&mut left), take(&mut right));
                    let order = dl.len().cmp(&dr.len()).then_with(|| dl.cmp(&dr));
                    if order != Ordering::Equal {
                        return order;
                    }
                } else {
                    let order = fold(x).cmp(&fold(y));
                    left.next();
                    right.next();
                    if order != Ordering::Equal {
                        return order;
                    }
                }
            }
        }
    }
}

/// `savedSqlCopySortKey` (`savedSqlDatabaseTree.ts:6-11`): the name without `.sql` and without a
/// trailing `_copyN`, and that N.
fn copy_sort_key(name: &str) -> (String, u64) {
    let base = strip_sql_extension(name);
    if let Some(index) = base.to_ascii_lowercase().rfind("_copy") {
        let digits = &base[index + "_copy".len()..];
        if index > 0 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return (base[..index].to_string(), digits.parse().unwrap_or(0));
        }
    }
    (base, 0)
}

/// `compareSavedSqlFiles` (`savedSqlDatabaseTree.ts:13-17`): the Queries node's order.
pub fn compare_files_in_database_tree(left: &SavedSqlFile, right: &SavedSqlFile) -> Ordering {
    let (lk, rk) = (copy_sort_key(&left.name), copy_sort_key(&right.name));
    natural_cmp(&lk.0, &rk.0)
        .then(lk.1.cmp(&rk.1))
        .then_with(|| natural_cmp(&left.name, &right.name))
        .then_with(|| left.id.cmp(&right.id))
}

/// `sortFoldersByOrder` (`SSS:65-71`).
pub fn sort_folders_by_order(folders: &mut [SavedSqlFolder]) {
    folders.sort_by(|a, b| a.order_index.cmp(&b.order_index).then_with(|| natural_cmp(&a.name, &b.name)));
}

/// `sortFilesByOrder` (`SSS:73-79`): `order_index`, then a natural name compare.
pub fn sort_files_by_order(files: &mut [SavedSqlFile]) {
    files.sort_by(|a, b| a.order_index.cmp(&b.order_index).then_with(|| natural_cmp(&a.name, &b.name)));
}

/// `folderDepth` (`SSS:122-133`): how many parents a folder has; a cycle stops the walk.
pub fn folder_depth(folders: &[SavedSqlFolder], id: &str) -> usize {
    let by_id: HashMap<&str, &SavedSqlFolder> = folders.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut depth = 0;
    let mut current = by_id.get(id).copied();
    while let Some(parent) = current.and_then(|f| f.parent_folder_id.as_deref()).filter(|p| !p.is_empty()) {
        if !seen.insert(parent) {
            break;
        }
        depth += 1;
        current = by_id.get(parent).copied();
    }
    depth
}

/// `descendantFolderIds` (`SSS:662-675`): the folder and everything below it.
pub fn descendant_folder_ids(folders: &[SavedSqlFolder], id: &str) -> HashSet<String> {
    let mut ids: HashSet<String> = HashSet::from([id.to_string()]);
    let mut changed = true;
    while changed {
        changed = false;
        for folder in folders {
            if let Some(parent) = folder.parent_folder_id.as_deref() {
                if ids.contains(parent) && !ids.contains(&folder.id) {
                    ids.insert(folder.id.clone());
                    changed = true;
                }
            }
        }
    }
    ids
}

/// `savedSqlFolderBranchFileCount` (`savedSqlFolderCounts.ts`): the files in a folder and all its
/// sub-folders; a cycle counts each folder once.
pub fn folder_branch_file_count(
    folder_id: &str,
    folders: &[(String, Option<String>)],
    files_in_folder: &dyn Fn(&str) -> usize,
) -> usize {
    fn count(
        current: &str,
        folders: &[(String, Option<String>)],
        files_in_folder: &dyn Fn(&str) -> usize,
        visited: &mut HashSet<String>,
    ) -> usize {
        if !visited.insert(current.to_string()) {
            return 0;
        }
        let mut total = files_in_folder(current);
        for (id, parent) in folders {
            if parent.as_deref().unwrap_or("") == current {
                total += count(id, folders, files_in_folder, visited);
            }
        }
        total
    }
    count(folder_id, folders, files_in_folder, &mut HashSet::new())
}

// ---------------------------------------------------------------------------------------------
// The welcome ranking (`savedSqlHistory.ts`)
// ---------------------------------------------------------------------------------------------

const DAY_MS: f64 = 24. * 60. * 60. * 1000.;
const RECENCY_WINDOW_MS: f64 = 30. * DAY_MS;

/// `SavedSqlHistoryScope` without `limit` and `now` (they are parameters of [`rank_saved_sql_history`]).
#[derive(Clone, Debug, Default)]
pub struct HistoryScope {
    pub connection_id: Option<String>,
    /// `None` does not filter catalogs; `Some(None)` selects the built-in catalog (`null`).
    pub catalog: Option<Option<String>>,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub table_name: Option<String>,
}

fn timestamp(value: Option<&str>) -> i64 {
    value.and_then(|text| parse_js_date_ms(text, &|_| 0)).unwrap_or(0)
}

fn normalize(value: &str) -> String {
    js_trim(value).to_lowercase()
}

fn contains_token(text: &str, token: &str) -> bool {
    let (text, token) = (normalize(text), normalize(token));
    !text.is_empty() && !token.is_empty() && text.contains(&token)
}

fn scope_relevance(file: &SavedSqlFile, scope: &HistoryScope) -> f64 {
    let mut score = 0.;
    if scope.database.as_deref().is_some_and(|d| file.database == d) {
        score += 100.;
    }
    if scope.schema.as_deref().is_some_and(|s| !s.is_empty() && file.schema.as_deref() == Some(s)) {
        score += 30.;
    }
    if let Some(table) = scope.table_name.as_deref().filter(|t| !t.is_empty()) {
        let schema_table = scope.schema.as_deref().filter(|s| !s.is_empty()).map(|s| format!("{s}.{table}"));
        if contains_token(&file.name, table) || contains_token(&file.sql, table) {
            score += 80.;
        }
        if let Some(schema_table) = schema_table {
            if contains_token(&file.name, &schema_table) || contains_token(&file.sql, &schema_table) {
                score += 40.;
            }
        }
    }
    score
}

/// `savedSqlHistoryScore` (`:41-47`): `openCount * 1000 + recency * 999`, recency falling to zero
/// over 30 days.
pub fn history_score(file: &SavedSqlFile, now_ms: i64) -> f64 {
    let open_count = file.open_count.max(0) as f64;
    let opened_at = timestamp(file.opened_at.as_deref());
    let age = if opened_at > 0 { (now_ms - opened_at).max(0) as f64 } else { RECENCY_WINDOW_MS };
    let recency = if opened_at > 0 { (1. - age / RECENCY_WINDOW_MS).max(0.) } else { 0. };
    open_count * 1000. + recency * 999.
}

/// `savedSqlMatchesHistoryScope` (`:49-56`).
pub fn matches_history_scope(file: &SavedSqlFile, scope: &HistoryScope) -> bool {
    if scope.connection_id.as_deref().is_some_and(|c| !c.is_empty() && file.connection_id != c) {
        return false;
    }
    if let Some(catalog) = &scope.catalog {
        let file_catalog = file.catalog.as_deref().filter(|c| !c.is_empty());
        if file_catalog != catalog.as_deref() {
            return false;
        }
    }
    if scope.database.as_deref().is_some_and(|d| file.database != d) {
        return false;
    }
    if let (Some(wanted), Some(have)) =
        (scope.schema.as_deref().filter(|s| !s.is_empty()), file.schema.as_deref().filter(|s| !s.is_empty()))
    {
        if have != wanted {
            return false;
        }
    }
    true
}

/// `rankSavedSqlHistory` (`:62-84`): the files in scope, best first (score, then last opened, then
/// last updated, then name), cut to `limit`.
pub fn rank_saved_sql_history<'a>(
    files: &'a [SavedSqlFile],
    scope: &HistoryScope,
    now_ms: i64,
    limit: usize,
) -> Vec<&'a SavedSqlFile> {
    struct Item<'a> {
        file: &'a SavedSqlFile,
        score: f64,
        opened_at: i64,
        updated_at: i64,
    }
    let mut items: Vec<Item<'a>> = files
        .iter()
        .filter(|file| matches_history_scope(file, scope))
        .map(|file| Item {
            file,
            score: scope_relevance(file, scope) + history_score(file, now_ms),
            opened_at: timestamp(file.opened_at.as_deref()),
            updated_at: timestamp(Some(&file.updated_at)),
        })
        .collect();
    items.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then(b.opened_at.cmp(&a.opened_at))
            .then(b.updated_at.cmp(&a.updated_at))
            .then_with(|| natural_cmp(&a.file.name, &b.file.name))
    });
    items.into_iter().take(limit).map(|item| item.file).collect()
}

// ---------------------------------------------------------------------------------------------
// The per-database index (`savedSqlDatabaseTree.ts`)
// ---------------------------------------------------------------------------------------------

/// `SavedSqlDatabaseScope`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatabaseScope {
    pub connection_id: String,
    pub catalog: Option<String>,
    pub database: String,
}

/// `savedSqlDatabaseScopeKey` (`:28-31`): `null` is a concrete built-in catalog, not a wildcard.
pub fn database_scope_key(scope: &DatabaseScope) -> String {
    json!([scope.connection_id, scope.catalog.as_deref().filter(|c| !c.is_empty()), scope.database]).to_string()
}

/// A file's own scope.
pub fn file_scope(file: &SavedSqlFile) -> DatabaseScope {
    DatabaseScope {
        connection_id: file.connection_id.clone(),
        catalog: normalized_catalog(file.catalog.as_deref()),
        database: file.database.clone(),
    }
}

/// `SavedSqlDatabaseIndex`: file ids per database scope, each list in the Queries node's order.
pub type SavedSqlDatabaseIndex = HashMap<String, Vec<String>>;

/// `indexSavedSqlFilesByDatabase` (`:38-48`).
pub fn index_files_by_database(files: &[SavedSqlFile]) -> SavedSqlDatabaseIndex {
    let mut grouped: HashMap<String, Vec<&SavedSqlFile>> = HashMap::new();
    for file in files {
        grouped.entry(database_scope_key(&file_scope(file))).or_default().push(file);
    }
    grouped
        .into_iter()
        .map(|(key, mut scoped)| {
            scoped.sort_by(|a, b| compare_files_in_database_tree(a, b));
            (key, scoped.into_iter().map(|file| file.id.clone()).collect())
        })
        .collect()
}

/// `savedSqlFilesForDatabase` over an index (`:50-53`).
pub fn files_for_database<'a>(index: &'a SavedSqlDatabaseIndex, scope: &DatabaseScope) -> &'a [String] {
    index.get(&database_scope_key(scope)).map_or(&[], Vec::as_slice)
}

/// The id of a `saved-sql-file` row (`savedSqlFileNode`, `:55-62`): `<rootId>:file:<fileId>`.
pub fn file_node_id(root_id: &str, file_id: &str) -> String {
    format!("{root_id}:file:{file_id}")
}

// ---------------------------------------------------------------------------------------------
// Clipboard (`savedSqlClipboard.ts`)
// ---------------------------------------------------------------------------------------------

/// `TreeNode.savedSqlId`.
pub fn node_saved_sql_id(node: &TreeNode) -> Option<&str> {
    node.extra.get("savedSqlId").and_then(|v| v.as_str()).filter(|id| !id.is_empty())
}

/// `savedSqlClipboardFileIds` (`:11-13`): the distinct file ids of the `saved-sql-file` rows.
pub fn clipboard_file_ids(nodes: &[TreeNode]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for node in nodes.iter().filter(|n| n.node_type.as_str() == "saved-sql-file") {
        if let Some(id) = node_saved_sql_id(node) {
            if !ids.iter().any(|seen| seen == id) {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

/// `SavedSqlPasteTarget` / `SavedSqlExecutionTarget`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedSqlTarget {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
}

/// `savedSqlPasteTargetForNode` (`:15-26`): a database, Queries or Queries-file row with a
/// connection and a database (an empty database counts, `database === undefined` does not).
pub fn paste_target_for_node(node: &TreeNode) -> Option<SavedSqlTarget> {
    let kind = node.node_type.as_str();
    if kind != "database" && kind != "saved-sql-root" && kind != "saved-sql-file" {
        return None;
    }
    let connection_id = node.connection_id.as_deref().filter(|c| !c.is_empty())?;
    let database = node.database.as_deref()?;
    Some(SavedSqlTarget {
        connection_id: connection_id.to_string(),
        database: database.to_string(),
        schema: node.schema.clone(),
        catalog: node.catalog.clone(),
    })
}

/// `nextSavedSqlCopyName` (`:28-38`): `<base>_copyN.sql` with the first free N, ignoring case.
pub fn next_copy_name(source_name: &str, taken: &HashSet<String>) -> String {
    let normalized_source = ensure_sql_extension(source_name);
    let source_base = strip_sql_extension(&normalized_source);
    let copy_base = {
        let stripped = strip_copy_suffix(&source_base);
        if stripped.is_empty() {
            source_base.clone()
        } else {
            stripped
        }
    };
    let taken: HashSet<String> = taken.iter().map(|name| ensure_sql_extension(name).to_lowercase()).collect();
    let mut index = 1;
    while taken.contains(&format!("{copy_base}_copy{index}.sql").to_lowercase()) {
        index += 1;
    }
    format!("{copy_base}_copy{index}.sql")
}

/// `base.replace(/_copy\d+$/i, "")`.
fn strip_copy_suffix(base: &str) -> String {
    let lower = base.to_ascii_lowercase();
    if let Some(index) = lower.rfind("_copy") {
        let digits = &lower[index + "_copy".len()..];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return base[..index].to_string();
        }
    }
    base.to_string()
}

// ---------------------------------------------------------------------------------------------
// Execution targets (`savedSqlExecutionTarget.ts`)
// ---------------------------------------------------------------------------------------------

/// `SavedSqlOpenTargetMode` (setting `savedSqlOpenTargetMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenTargetMode {
    Saved,
    Current,
}

/// `savedSqlExecutionTargetFromFile` (`:16-23`).
pub fn target_from_file(file: &SavedSqlFile) -> SavedSqlTarget {
    SavedSqlTarget {
        connection_id: file.connection_id.clone(),
        database: file.database.clone(),
        schema: file.schema.clone(),
        catalog: file.catalog.clone(),
    }
}

/// `savedSqlExecutionTargetFromTab` (`:25-32`): none without a connection.
pub fn target_from_tab(
    connection_id: &str,
    database: &str,
    schema: Option<&str>,
    catalog: Option<&str>,
) -> Option<SavedSqlTarget> {
    (!connection_id.is_empty()).then(|| SavedSqlTarget {
        connection_id: connection_id.to_string(),
        database: database.to_string(),
        schema: schema.map(str::to_string),
        catalog: catalog.map(str::to_string),
    })
}

/// `resolveSavedSqlExecutionTarget` (`:34-37`): the current target in `Current` mode (when there is
/// one), else the file's own.
pub fn resolve_execution_target(
    file: &SavedSqlFile,
    mode: OpenTargetMode,
    current: Option<&SavedSqlTarget>,
) -> SavedSqlTarget {
    match (mode, current) {
        (OpenTargetMode::Current, Some(current)) => current.clone(),
        _ => target_from_file(file),
    }
}

/// `savedSqlDefaultTargetForWrite` (`:39-46`): what a save stores.
pub fn default_target_for_write(current: &SavedSqlTarget) -> SavedSqlTarget {
    current.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: &str, name: &str) -> SavedSqlFile {
        SavedSqlFile {
            id: id.into(),
            connection_id: "c".into(),
            folder_id: None,
            name: name.into(),
            database: "d".into(),
            catalog: None,
            schema: None,
            sql: String::new(),
            sql_loaded: true,
            order_index: 0,
            open_count: 0,
            opened_at: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn default_name_replaces_whitespace_runs() {
        assert_eq!(default_saved_sql_name("  my  query\tone "), "my_query_one.sql");
        assert_eq!(default_saved_sql_name("   "), "query.sql");
        assert_eq!(default_saved_sql_name("a.sql"), "a.sql");
        // `endsWith(".sql")` is case-sensitive.
        assert_eq!(default_saved_sql_name("a.SQL"), "a.SQL.sql");
    }

    #[test]
    fn name_identity_ignores_case_and_sql_suffix() {
        assert_eq!(name_identity("c", None, "Report"), name_identity("c", None, "report.SQL"));
        assert_ne!(name_identity("c", None, "report"), name_identity("c", Some("f"), "report"));
        assert_ne!(name_identity("c", None, "report"), name_identity("d", None, "report"));
    }

    #[test]
    fn natural_order_is_numeric_and_case_blind() {
        assert_eq!(natural_cmp("item9.sql", "item10.sql"), Ordering::Less);
        assert_eq!(natural_cmp("Ärger", "arger"), Ordering::Equal);
        assert_eq!(natural_cmp("a", "B"), Ordering::Less);
    }

    #[test]
    fn copy_names_skip_taken_indexes() {
        let taken: HashSet<String> = ["report_copy1.sql".to_string()].into();
        assert_eq!(next_copy_name("report.sql", &taken), "report_copy2.sql");
        assert_eq!(next_copy_name("report_copy3.sql", &taken), "report_copy2.sql");
        assert_eq!(next_copy_name("_copy2.sql", &HashSet::new()), "_copy2_copy1.sql");
    }

    #[test]
    fn ordering_uses_order_index_then_name() {
        let mut files = vec![file("a", "b.sql"), file("b", "a.sql"), file("c", "c.sql")];
        files[2].order_index = -1;
        sort_files_by_order(&mut files);
        assert_eq!(files.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["c", "b", "a"]);
    }

    #[test]
    fn folder_depth_stops_on_cycles() {
        let folder = |id: &str, parent: Option<&str>| SavedSqlFolder {
            id: id.into(),
            connection_id: "c".into(),
            parent_folder_id: parent.map(str::to_string),
            name: id.into(),
            order_index: 0,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let folders = vec![
            folder("a", None),
            folder("b", Some("a")),
            folder("c", Some("b")),
            folder("x", Some("y")),
            folder("y", Some("x")),
        ];
        assert_eq!(folder_depth(&folders, "a"), 0);
        assert_eq!(folder_depth(&folders, "c"), 2);
        assert_eq!(folder_depth(&folders, "x"), 2);
        assert_eq!(descendant_folder_ids(&folders, "a").len(), 3);
    }
}
