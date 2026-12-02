//! The pure state behind Execute SQL File: connection list, preview labels, target
//! resolution, `canStart`, the restore-table selection and the run-state reduction.
//! Paths are desktop paths only (Ruling R1): Vue's web branches are not ported.

use std::collections::{BTreeSet, HashMap};

use dbx_app::sql_file_exec::{SqlFilePreview, SqlFileProgress, SqlFileRequest, SqlFileStatus, SqlFileTable};
use dbx_core::models::connection::ConnectionConfig;

use crate::explain::js::to_fixed;
use crate::query::rules::supports_connection_level_sql_execution;
use crate::settings::editor::js_round;
use crate::sidebar::tables::menu_cap;
use crate::tasks::model::{SqlFileFailure, SqlFileFailureContext};

/// The `db_type` denylist of `sqlConnections` (SFD:134, DED:118).
pub const SQL_DIALOG_EXCLUDED_TYPES: [&str; 14] = [
    "redis",
    "mongodb",
    "elasticsearch",
    "easysearch",
    "meilisearch",
    "qdrant",
    "milvus",
    "weaviate",
    "chromadb",
    "etcd",
    "zookeeper",
    "consul",
    "mq",
    "nacos",
];

/// `.slice(0, 20_000)` of the production review text (SFD:452), in UTF-16 units.
pub const PRODUCTION_REVIEW_MAX_UTF16: usize = 20_000;

// ---------------------------------------------------------------- connections

/// Shared by the SQL file and database export dialogs (R2): `sqlConnections` (SFD:134).
pub fn is_sql_dialog_connection(config: &ConnectionConfig) -> bool {
    !SQL_DIALOG_EXCLUDED_TYPES.contains(&config.db_type.as_str())
}

/// `hasSqlFileConnections` (App.vue:1082): any saved config with `raw.sqlFile`.
pub fn has_sql_file_connections(configs: &[ConnectionConfig]) -> bool {
    configs.iter().any(|config| menu_cap("raw.sqlFile", config.db_type.as_str()))
}

// ---------------------------------------------------------------- labels and previews

fn normalized_parts(path: &str) -> Vec<String> {
    path.replace('\\', "/").split('/').map(str::to_owned).collect()
}

/// `parts.slice(-depth).join("/")` (`slice(-n)` past the start gives the whole list).
fn tail(parts: &[String], depth: usize) -> String {
    parts[parts.len().saturating_sub(depth)..].join("/")
}

/// `buildDisplayFileNames(items, true)` (SPL:15-50), desktop mode (R1): file_path -> label.
/// Same-named files get parent segments until unique (depth starts at 2), else the whole
/// normalized path.
pub fn display_file_names(previews: &[SqlFilePreview]) -> HashMap<String, String> {
    let mut groups: Vec<(&str, Vec<&SqlFilePreview>)> = Vec::new();
    for item in previews {
        match groups.iter_mut().find(|(name, _)| *name == item.file_name) {
            Some((_, list)) => list.push(item),
            None => groups.push((item.file_name.as_str(), vec![item])),
        }
    }
    let mut result = HashMap::new();
    for (_, group) in groups {
        if group.len() == 1 {
            result.insert(group[0].file_path.clone(), group[0].file_name.clone());
            continue;
        }
        for item in &group {
            let parts = normalized_parts(&item.file_path);
            for depth in 2..=parts.len() {
                let candidate = tail(&parts, depth);
                let is_unique = !group.iter().any(|other| {
                    other.file_path != item.file_path && tail(&normalized_parts(&other.file_path), depth) == candidate
                });
                if is_unique {
                    result.insert(item.file_path.clone(), candidate);
                    break;
                }
            }
            if !result.contains_key(&item.file_path) {
                result.insert(item.file_path.clone(), item.file_path.replace('\\', "/"));
            }
        }
    }
    result
}

/// `displayFileNames.get(filePath) ?? fileName`.
pub fn display_name(names: &HashMap<String, String>, preview: &SqlFilePreview) -> String {
    names.get(&preview.file_path).cloned().unwrap_or_else(|| preview.file_name.clone())
}

/// `tooltipText(item, names, true)` (SPL:56-58): the real path on desktop.
pub fn tooltip_text(preview: &SqlFilePreview) -> &str {
    &preview.file_path
}

/// `previewLineCount` (SFD:230-232): `split(/\r\n|\r|\n/).length`.
pub fn preview_line_count(preview: &str) -> usize {
    let mut count = 1;
    let mut chars = preview.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                count += 1;
            }
            '\n' => count += 1,
            _ => {}
        }
    }
    count
}

/// `previewIsTruncated` (SFD:233-235): `sizeBytes > preview.length` (UTF-16 units).
pub fn preview_is_truncated(preview: &SqlFilePreview) -> bool {
    preview.size_bytes > preview.preview.encode_utf16().count() as u64
}

/// `formatBytes` (SFD:246-256).
pub fn format_preview_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = units[0];
    for next in &units[1..] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = *next;
    }
    let shown = if value >= 10.0 { to_fixed(value, 1) } else { to_fixed(value, 2) };
    format!("{shown} {unit}")
}

/// `formatElapsed` (SFD:258-264). `Math.round(seconds % 60)` can give "1m 60s", as Vue.
pub fn format_elapsed(ms: u128) -> String {
    if ms < 1000 {
        return format!("{ms} ms");
    }
    let seconds = ms as f64 / 1000.0;
    if seconds < 60.0 {
        return format!("{} s", to_fixed(seconds, 1));
    }
    let minutes = (seconds / 60.0).floor();
    format!("{}m {}s", minutes as u64, js_round(seconds % 60.0) as u64)
}

/// The production review SQL (SFD:448-452): previews joined by "\n\n", cut to the first
/// 20,000 UTF-16 units. JS `slice` may split a surrogate pair; a Rust string cannot hold
/// half a pair, so an astral char that straddles the cut is dropped whole.
pub fn production_review_text(previews: &[SqlFilePreview]) -> String {
    let joined = previews.iter().map(|item| item.preview.as_str()).collect::<Vec<_>>().join("\n\n");
    let mut units = 0;
    let mut end = joined.len();
    for (index, c) in joined.char_indices() {
        if units + c.len_utf16() > PRODUCTION_REVIEW_MAX_UTF16 {
            end = index;
            break;
        }
        units += c.len_utf16();
    }
    let mut joined = joined;
    joined.truncate(end);
    joined
}

/// The tracker task label (SFD:474): `a.sql` or `a.sql (+2)`. Empty without previews.
pub fn task_label(previews: &[SqlFilePreview]) -> String {
    match previews {
        [] => String::new(),
        [only] => only.file_name.clone(),
        [first, rest @ ..] => format!("{} (+{})", first.file_name, rest.len()),
    }
}

/// `filePathDisplay` (SFD:70-74), desktop mode: the paths joined by "; ".
pub fn file_path_display(previews: &[SqlFilePreview]) -> String {
    previews.iter().map(|item| item.file_path.as_str()).collect::<Vec<_>>().join("; ")
}

// ---------------------------------------------------------------- target

/// Dialog prefill (`prefillConnectionId`, `prefillDatabase`, `prefillFilePath`, SFD:34-38).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SqlFilePrefill {
    pub connection_id: Option<String>,
    pub database: Option<String>,
    pub file_path: Option<String>,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

/// `resolveInitialConnectionId` (SFD:270-276) over `connections` filtered by
/// [`is_sql_dialog_connection`]: a listed prefill, else "" for a prefilled file, else the first.
pub fn initial_connection_id(connections: &[ConnectionConfig], prefill: &SqlFilePrefill) -> String {
    let mut listed = connections.iter().filter(|c| is_sql_dialog_connection(c));
    if let Some(id) = non_empty(prefill.connection_id.as_deref()) {
        if listed.clone().any(|c| c.id == id) {
            return id.to_owned();
        }
    }
    if non_empty(prefill.file_path.as_deref()).is_some() {
        return String::new();
    }
    listed.next().map(|c| c.id.clone()).unwrap_or_default()
}

/// `chooseDatabase` (SFD:278-286). `config_database` is `config.database`.
pub fn choose_database(names: &[String], config_database: Option<&str>, prefill_database: Option<&str>) -> String {
    let config_database = config_database.unwrap_or("");
    if !names.is_empty() {
        let listed = |name: &str| names.iter().any(|n| n == name);
        if let Some(prefill) = non_empty(prefill_database).filter(|p| listed(p)) {
            return prefill.to_owned();
        }
        if !config_database.is_empty() && listed(config_database) {
            return config_database.to_owned();
        }
        return if names.len() == 1 { names[0].clone() } else { String::new() };
    }
    // `props.prefillDatabase ?? configDatabase`: an empty prefill is kept.
    prefill_database.unwrap_or(config_database).to_owned()
}

/// `canSelectTables` (SFD:145).
pub fn can_select_tables(preview_count: usize, config: Option<&ConnectionConfig>) -> bool {
    preview_count == 1 && config.is_some_and(supports_connection_level_sql_execution)
}

/// The `every` fold of SFD:191-196: a file may run without a database once an earlier file
/// (or itself) established a context, else only when it can on its own.
pub fn previews_can_execute_without_database(previews: &[SqlFilePreview]) -> bool {
    let mut has_database_context = false;
    previews.iter().all(|item| {
        if !has_database_context && !item.can_execute_without_selected_database {
            return false;
        }
        has_database_context |= item.establishes_database_context;
        true
    })
}

/// `requiresSqlFileTargetDatabaseSelection` (connectionLevelDatabaseBootstrap.ts:225-228).
pub fn requires_target_database_selection(config: &ConnectionConfig, can_execute_without_database: bool) -> bool {
    if !supports_connection_level_sql_execution(config) {
        return true;
    }
    !can_execute_without_database
}

// ---------------------------------------------------------------- restore tables

/// The restore-selected-tables state (SFD:138-185). Keys are `(database, name)`, as Vue's
/// `JSON.stringify([database, name])`.
#[derive(Clone, Debug, Default)]
pub struct RestoreTables {
    tables: Vec<SqlFileTable>,
    selected: BTreeSet<SqlFileTable>,
    search: String,
    loading: bool,
    error: String,
    generation: u64,
}

impl RestoreTables {
    /// `tableLabel` (SFD:147): `db.name`, or `name` without a (non-empty) database.
    pub fn label(table: &SqlFileTable) -> String {
        match table.database.as_deref().filter(|db| !db.is_empty()) {
            Some(database) => format!("{database}.{}", table.name),
            None => table.name.clone(),
        }
    }

    /// The watcher's reset (SFD:167-173). Returns the new generation; older scans are dropped.
    pub fn reset(&mut self) -> u64 {
        self.generation += 1;
        self.tables.clear();
        self.selected.clear();
        self.search.clear();
        self.error.clear();
        self.loading = false;
        self.generation
    }

    /// Reset, then mark a scan in flight (SFD:167-176). Returns the scan's generation.
    pub fn begin_scan(&mut self) -> u64 {
        let generation = self.reset();
        self.loading = true;
        generation
    }

    /// Ignored unless `generation` is current (SFD:178-183).
    pub fn finish_scan(&mut self, generation: u64, result: Result<Vec<SqlFileTable>, String>) {
        if generation != self.generation {
            return;
        }
        match result {
            Ok(tables) => self.tables = tables,
            Err(error) => self.error = error,
        }
        self.loading = false;
    }

    pub fn set_search(&mut self, text: String) {
        self.search = text;
    }

    pub fn search(&self) -> &str {
        &self.search
    }

    /// `filteredBackupTables` (SFD:148): case-insensitive `includes` on the trimmed search.
    pub fn filtered(&self) -> Vec<&SqlFileTable> {
        let needle = self.search.trim().to_lowercase();
        self.tables.iter().filter(|table| Self::label(table).to_lowercase().contains(&needle)).collect()
    }

    pub fn is_selected(&self, table: &SqlFileTable) -> bool {
        self.selected.contains(table)
    }

    /// `selectedTables` (SFD:149), in scan order.
    pub fn selected_tables(&self) -> Vec<SqlFileTable> {
        self.tables.iter().filter(|table| self.selected.contains(*table)).cloned().collect()
    }

    /// `allFilteredTablesSelected` (SFD:150).
    pub fn all_filtered_selected(&self) -> bool {
        let filtered = self.filtered();
        !filtered.is_empty() && filtered.iter().all(|table| self.selected.contains(*table))
    }

    /// `toggleTable` (SFD:152-156).
    pub fn toggle(&mut self, table: &SqlFileTable) {
        if !self.selected.remove(table) {
            self.selected.insert(table.clone());
        }
    }

    /// `toggleFilteredTables` (SFD:158-164): selections outside the search are kept.
    pub fn toggle_filtered(&mut self) {
        let deselect = self.all_filtered_selected();
        let filtered: Vec<SqlFileTable> = self.filtered().into_iter().cloned().collect();
        for table in filtered {
            if deselect {
                self.selected.remove(&table);
            } else {
                self.selected.insert(table);
            }
        }
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    /// `tableScanError`, `None` when empty.
    pub fn error(&self) -> Option<&str> {
        non_empty(Some(self.error.as_str()))
    }

    pub fn total(&self) -> usize {
        self.tables.len()
    }
}

// ---------------------------------------------------------------- can start

pub struct StartInputs<'a> {
    pub previews: &'a [SqlFilePreview],
    /// `selectedConnection`: the selected id's config, when listed.
    pub config: Option<&'a ConnectionConfig>,
    pub database: &'a str,
    pub running: bool,
    pub loading_preview: bool,
    pub loading_databases: bool,
    pub restore_selected: bool,
    pub restore: &'a RestoreTables,
}

/// `canStart` (SFD:187-198).
pub fn can_start(inputs: &StartInputs) -> bool {
    let Some(config) = inputs.config else { return false };
    if inputs.previews.is_empty() || inputs.running || inputs.loading_preview || inputs.loading_databases {
        return false;
    }
    if inputs.restore_selected
        && (inputs.restore.loading() || inputs.restore.error().is_some() || inputs.restore.selected_tables().is_empty())
    {
        return false;
    }
    let can_execute_without_database = previews_can_execute_without_database(inputs.previews);
    !inputs.database.trim().is_empty() || !requires_target_database_selection(config, can_execute_without_database)
}

// ---------------------------------------------------------------- run state

/// `terminalStatus` (SFD:95): `"idle"` or a backend status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalStatus {
    #[default]
    Idle,
    Status(SqlFileStatus),
}

/// `PerFileSummary` (SFD:118-124).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PerFileSummary {
    pub file_name: String,
    pub statement_index: usize,
    pub success_count: usize,
    pub failure_count: usize,
    pub affected_rows: u64,
}

/// What a Cancel click does (SFD:592-596).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelStep {
    /// No run, or a cancel is already in flight.
    Ignore,
    /// The backend has not been called yet: the run stops before `execute_sql_files`.
    Deferred,
    /// Call `cancel_sql_file_execution`.
    SendBackend,
}

/// The execution refs of SFD:89-99 plus the per-file state of SFD:125-132.
#[derive(Clone, Debug, Default)]
pub struct RunState {
    pub execution_id: String,
    pub running: bool,
    pub cancelling: bool,
    pub cancel_requested: bool,
    pub execution_started: bool,
    pub progress: Option<SqlFileProgress>,
    pub terminal: TerminalStatus,
    pub terminal_error: String,
    pub per_file: Vec<Option<PerFileSummary>>,
    pub current_file_index: Option<usize>,
    pub current_file_name: String,
    pub failure_details_expanded: bool,
    pub refreshed_target: bool,
    /// A Cancel the backend refused before it had registered the run (no event seen yet): it is sent
    /// again once the first event proves the run is registered.
    pub cancel_resend: bool,
    /// The tracker task's failure list and omitted count, copied when the run ends so they survive
    /// the row being cleared (Vue keeps a reference to the reactive task, `SFD:223-224`).
    pub kept_failures: Option<(Vec<SqlFileFailure>, usize)>,
}

impl RunState {
    /// `resetExecution` (SFD:288-301).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The start of a run (SFD:461-473).
    pub fn begin(&mut self, execution_id: String) {
        self.per_file.clear();
        self.current_file_index = None;
        self.current_file_name.clear();
        self.refreshed_target = false;
        self.execution_id = execution_id;
        self.running = true;
        self.cancelling = false;
        self.cancel_requested = false;
        self.execution_started = false;
        self.terminal = TerminalStatus::Status(SqlFileStatus::Running);
        self.terminal_error.clear();
        self.progress = None;
        self.failure_details_expanded = false;
        self.cancel_resend = false;
        self.kept_failures = None;
    }

    /// The progress listener (SFD:494-531). Returns the tracker context for
    /// `TaskTracker::update_sql_file`, or `None` when `execution_id` differs.
    pub fn apply_progress(
        &mut self,
        progress: &SqlFileProgress,
        previews: &[SqlFilePreview],
        names: &HashMap<String, String>,
    ) -> Option<SqlFileFailureContext> {
        if progress.execution_id != self.execution_id {
            return None;
        }
        self.progress = Some(progress.clone());
        self.terminal = TerminalStatus::Status(progress.status);
        if let Some(error) = &progress.error {
            self.terminal_error = error.clone();
        }

        if previews.len() > 1 {
            if let Some(index) = progress.file_index {
                let display = match previews.get(index) {
                    Some(preview) => names.get(&preview.file_path).cloned().or_else(|| progress.file_name.clone()),
                    None => progress.file_name.clone(),
                }
                .unwrap_or_default();
                match progress.status {
                    SqlFileStatus::Running => {
                        self.current_file_index = Some(index);
                        self.current_file_name = display;
                    }
                    SqlFileStatus::StatementDone => {
                        if self.per_file.len() <= index {
                            self.per_file.resize(index + 1, None);
                        }
                        self.per_file[index] = Some(PerFileSummary {
                            file_name: display.clone(),
                            statement_index: progress.statement_index,
                            success_count: progress.success_count,
                            failure_count: progress.failure_count,
                            affected_rows: progress.affected_rows,
                        });
                        self.current_file_index = Some(index);
                        self.current_file_name = display;
                    }
                    _ => {}
                }
            }
        }

        let single = (previews.len() == 1).then(|| &previews[0]);
        let context = SqlFileFailureContext {
            file_index: self.current_file_index.or(single.map(|_| 0)),
            file_name: if self.current_file_name.is_empty() {
                single.map(|preview| display_name(names, preview))
            } else {
                Some(self.current_file_name.clone())
            },
        };
        if progress.status == SqlFileStatus::StatementFailed {
            self.failure_details_expanded = true;
        }
        Some(context)
    }

    /// `cancelExecution` up to the backend call (SFD:592-596). A run that already ended (a terminal
    /// event was applied; it only waits for its sender to drop) takes no cancel: it could not turn the
    /// finished dialog and tracker row into `Cancelled` (Review Focus 2).
    pub fn request_cancel(&mut self) -> CancelStep {
        let ended = matches!(
            self.terminal,
            TerminalStatus::Status(SqlFileStatus::Done | SqlFileStatus::Error | SqlFileStatus::Cancelled)
        );
        if self.execution_id.is_empty() || !self.running || self.cancelling || ended {
            return CancelStep::Ignore;
        }
        self.cancel_requested = true;
        self.cancelling = true;
        if self.execution_started {
            CancelStep::SendBackend
        } else {
            CancelStep::Deferred
        }
    }

    /// The backend did not accept the cancel (SFD:602-604); the caller toasts.
    pub fn cancel_rejected(&mut self) {
        self.cancel_requested = false;
        self.cancelling = false;
        self.cancel_resend = false;
    }

    /// The backend refused a cancel. Before any event arrived the run may simply not be registered
    /// yet (registration follows the writable check and a lock), so the cancel is kept and sent again
    /// on the first event instead of being dropped; `true` when it is kept (once per run).
    pub fn defer_rejected_cancel(&mut self) -> bool {
        if self.running && self.progress.is_none() && !self.cancel_resend {
            self.cancel_resend = true;
            return true;
        }
        false
    }

    /// The catch path (SFD:567-581): `Cancelled` after a cancel request, else `Error`.
    /// Returns the synthesized terminal progress for the tracker; the counts come from the
    /// last progress. The caller toasts `message` unless `cancel_requested`.
    pub fn fail(&mut self, message: String) -> SqlFileProgress {
        let status = if self.cancel_requested { SqlFileStatus::Cancelled } else { SqlFileStatus::Error };
        self.terminal = TerminalStatus::Status(status);
        self.terminal_error = message;
        let last = self.progress.as_ref();
        SqlFileProgress {
            execution_id: self.execution_id.clone(),
            status,
            statement_index: last.map_or(0, |p| p.statement_index),
            success_count: last.map_or(0, |p| p.success_count),
            failure_count: last.map_or(0, |p| p.failure_count),
            affected_rows: last.map_or(0, |p| p.affected_rows),
            elapsed_ms: last.map_or(0, |p| p.elapsed_ms),
            statement_summary: last.map(|p| p.statement_summary.clone()).unwrap_or_default(),
            error: Some(self.terminal_error.clone()),
            file_index: None,
            file_name: None,
        }
    }

    /// The `finally` of `startExecution` (SFD:585-589).
    pub fn finish(&mut self) {
        self.running = false;
        self.cancelling = false;
        self.execution_started = false;
    }

    /// The per-file table rows (SFD:839), in file order.
    pub fn per_file_rows(&self) -> Vec<&PerFileSummary> {
        self.per_file.iter().flatten().collect()
    }
}

/// `statusLabel` (SFD:266-268): the i18n key `sqlFile.status.<camelCase>`.
pub fn status_label_key(terminal: TerminalStatus) -> &'static str {
    match terminal {
        TerminalStatus::Idle => "sqlFile.status.idle",
        TerminalStatus::Status(status) => match status {
            SqlFileStatus::Started => "sqlFile.status.started",
            SqlFileStatus::Running => "sqlFile.status.running",
            SqlFileStatus::StatementDone => "sqlFile.status.statementDone",
            SqlFileStatus::StatementFailed => "sqlFile.status.statementFailed",
            SqlFileStatus::Done => "sqlFile.status.done",
            SqlFileStatus::Error => "sqlFile.status.error",
            SqlFileStatus::Cancelled => "sqlFile.status.cancelled",
        },
    }
}

/// `progressPercent` (SFD:215-222): 0 without progress, 100 when done, else
/// `attempted / max(statementIndex, attempted)` clamped to 8..=95 (8 while running at 0).
pub fn progress_percent(run: &RunState) -> u8 {
    let Some(progress) = &run.progress else { return 0 };
    if run.terminal == TerminalStatus::Status(SqlFileStatus::Done) {
        return 100;
    }
    let attempted = progress.success_count + progress.failure_count;
    let current = progress.statement_index.max(attempted);
    if current == 0 {
        return if run.running { 8 } else { 0 };
    }
    js_round(attempted as f64 / current as f64 * 100.0).clamp(8.0, 95.0) as u8
}

/// `unlistedTerminalError` (SFD:225-229): the terminal error unless a listed failure
/// already shows the same text.
pub fn unlisted_terminal_error(run: &RunState, failures: &[SqlFileFailure]) -> Option<String> {
    let error =
        run.progress.as_ref().and_then(|p| non_empty(p.error.as_deref())).unwrap_or(run.terminal_error.as_str());
    if error.is_empty() || failures.iter().any(|failure| failure.error == error) {
        return None;
    }
    Some(error.to_owned())
}

/// The `executeSqlFiles` arguments (SFD:541-552): `selected_tables` only when `restore` is
/// Some (restore-selected-tables is on).
pub fn execute_request(
    execution_id: &str,
    connection_id: &str,
    database: &str,
    previews: &[SqlFilePreview],
    continue_on_error: bool,
    restore: Option<&RestoreTables>,
) -> (SqlFileRequest, Vec<String>) {
    let request = SqlFileRequest {
        execution_id: execution_id.to_owned(),
        connection_id: connection_id.to_owned(),
        database: database.trim().to_owned(),
        file_path: previews.first().map(|p| p.file_path.clone()).unwrap_or_default(),
        continue_on_error,
        selected_tables: restore.map(RestoreTables::selected_tables),
    };
    (request, previews.iter().map(|p| p.file_path.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn preview(path: &str, text: &str) -> SqlFilePreview {
        let name = path.rsplit(|c| c == '/' || c == '\\').next().unwrap_or(path).to_owned();
        SqlFilePreview {
            file_name: name,
            file_path: path.to_owned(),
            size_bytes: text.len() as u64,
            preview: text.to_owned(),
            can_execute_without_selected_database: false,
            establishes_database_context: false,
        }
    }

    fn bootstrap_preview(path: &str, can: bool, establishes: bool) -> SqlFilePreview {
        SqlFilePreview {
            can_execute_without_selected_database: can,
            establishes_database_context: establishes,
            ..preview(path, "")
        }
    }

    fn config(id: &str, db_type: &str) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": id, "name": id, "db_type": db_type, "host": "localhost", "port": 1,
            "username": "u", "password": "", "database": null
        }))
        .unwrap()
    }

    fn table(database: Option<&str>, name: &str) -> SqlFileTable {
        SqlFileTable { database: database.map(str::to_owned), name: name.to_owned() }
    }

    fn progress(id: &str, status: SqlFileStatus) -> SqlFileProgress {
        SqlFileProgress {
            execution_id: id.to_owned(),
            status,
            statement_index: 0,
            success_count: 0,
            failure_count: 0,
            affected_rows: 0,
            elapsed_ms: 0,
            statement_summary: String::new(),
            error: None,
            file_index: None,
            file_name: None,
        }
    }

    fn label_of(previews: &[SqlFilePreview], path: &str) -> String {
        display_file_names(previews)[path].clone()
    }

    // ------------------------------------------------ SPL spec ports (desktop; web cases skipped, R1)

    #[test]
    fn labels_unique_names_by_file_name() {
        let previews = [preview("/a/one.sql", ""), preview("/b/two.sql", "")];
        assert_eq!(label_of(&previews, "/a/one.sql"), "one.sql");
        assert_eq!(label_of(&previews, "/b/two.sql"), "two.sql");
    }

    #[test]
    fn empty_and_single_inputs() {
        assert!(display_file_names(&[]).is_empty());
        let previews = [preview("/x/only.sql", "")];
        assert_eq!(display_file_names(&previews).len(), 1);
        assert_eq!(label_of(&previews, "/x/only.sql"), "only.sql");
    }

    #[test]
    fn tooltip_is_the_real_path() {
        let item = preview("/a/migration/create.sql", "");
        assert_eq!(tooltip_text(&item), "/a/migration/create.sql");
    }

    #[test]
    fn disambiguates_same_names_by_shortest_unique_parent() {
        let previews = [preview("/root/migration/create.sql", ""), preview("/root/seed/create.sql", "")];
        assert_eq!(label_of(&previews, "/root/migration/create.sql"), "migration/create.sql");
        assert_eq!(label_of(&previews, "/root/seed/create.sql"), "seed/create.sql");
    }

    #[test]
    fn walks_up_until_paths_diverge() {
        let previews = [preview("/a/b/migration/create.sql", ""), preview("/a/d/migration/create.sql", "")];
        assert_eq!(label_of(&previews, "/a/b/migration/create.sql"), "b/migration/create.sql");
        assert_eq!(label_of(&previews, "/a/d/migration/create.sql"), "d/migration/create.sql");
    }

    #[test]
    fn normalizes_windows_backslashes() {
        let previews = [preview(r"C:\proj\migration\create.sql", ""), preview(r"C:\proj\seed\create.sql", "")];
        let names = display_file_names(&previews);
        assert_eq!(names[r"C:\proj\migration\create.sql"], "migration/create.sql");
        assert_eq!(names[r"C:\proj\seed\create.sql"], "seed/create.sql");
    }

    #[test]
    fn two_level_paths_are_unique_at_depth_two() {
        let previews = [preview("x/dup.sql", ""), preview("y/dup.sql", "")];
        assert_eq!(label_of(&previews, "x/dup.sql"), "x/dup.sql");
        assert_eq!(label_of(&previews, "y/dup.sql"), "y/dup.sql");
        assert_eq!(display_name(&display_file_names(&previews), &previews[0]), "x/dup.sql");
        assert_eq!(display_name(&HashMap::new(), &previews[0]), "dup.sql");
    }

    // ------------------------------------------------ previews

    #[test]
    fn line_count_splits_crlf_cr_and_lf() {
        assert_eq!(preview_line_count("a\r\nb\rc\nd"), 4);
        assert_eq!(preview_line_count(""), 1);
        assert_eq!(preview_line_count("a\n"), 2);
        assert_eq!(preview_line_count("\r\r\n"), 3);
    }

    #[test]
    fn truncation_compares_bytes_with_utf16_length() {
        let mut item = preview("/a.sql", "é");
        assert_eq!(item.size_bytes, 2);
        // 2 bytes > 1 UTF-16 unit: Vue compares bytes with `preview.length`.
        assert!(preview_is_truncated(&item));
        item.preview = "éé".to_owned();
        assert!(!preview_is_truncated(&item), "2 bytes against 2 UTF-16 units is not truncated");
        item.size_bytes = 3;
        assert!(preview_is_truncated(&item));
    }

    #[test]
    fn format_preview_bytes_matches_vue() {
        assert_eq!(format_preview_bytes(512), "512 B");
        assert_eq!(format_preview_bytes(1024), "1.00 KB");
        assert_eq!(format_preview_bytes(12 * 1024 * 1024), "12.0 MB");
        assert_eq!(format_preview_bytes(1536), "1.50 KB");
        assert_eq!(format_preview_bytes(3 * 1024 * 1024 * 1024 * 1024), "3072.0 GB");
        // toFixed rounds the exact binary value half up: 1.125 KB is a tie.
        assert_eq!(format_preview_bytes(1152), "1.13 KB");
    }

    #[test]
    fn format_elapsed_matches_vue() {
        assert_eq!(format_elapsed(999), "999 ms");
        assert_eq!(format_elapsed(1_500), "1.5 s");
        assert_eq!(format_elapsed(65_000), "1m 5s");
        assert_eq!(format_elapsed(119_600), "1m 60s");
        // 1.25 is an exact tie: JS picks the larger digit.
        assert_eq!(format_elapsed(1_250), "1.3 s");
        // 1.15 is stored below the tie, so it rounds down as in JS.
        assert_eq!(format_elapsed(1_150), "1.1 s");
    }

    #[test]
    fn production_review_text_is_first_20000_utf16_units() {
        let joined = production_review_text(&[preview("/a.sql", "SELECT 1;"), preview("/b.sql", "SELECT 2;")]);
        assert_eq!(joined, "SELECT 1;\n\nSELECT 2;");

        let long = production_review_text(&[preview("/a.sql", &"a".repeat(25_000))]);
        assert_eq!(long.encode_utf16().count(), PRODUCTION_REVIEW_MAX_UTF16);

        // 19,997 + "\n\n" = 19,999 units; the astral char would end at 20,001, so it is dropped.
        let first = "x".repeat(19_997);
        let cut = production_review_text(&[preview("/a.sql", &first), preview("/b.sql", "\u{1F600}tail")]);
        assert_eq!(cut.encode_utf16().count(), 19_999);
        assert_eq!(cut, format!("{first}\n\n"));
    }

    #[test]
    fn task_label_counts_extra_files() {
        assert_eq!(task_label(&[preview("/a.sql", "")]), "a.sql");
        assert_eq!(task_label(&[preview("/a.sql", ""), preview("/b.sql", ""), preview("/c.sql", "")]), "a.sql (+2)");
        assert_eq!(task_label(&[]), "");
    }

    #[test]
    fn file_path_display_joins_with_semicolon() {
        assert_eq!(file_path_display(&[preview("/a.sql", ""), preview("/d/b.sql", "")]), "/a.sql; /d/b.sql");
        assert_eq!(file_path_display(&[]), "");
    }

    // ------------------------------------------------ target

    #[test]
    fn initial_connection_prefers_valid_prefill() {
        let connections = [config("r", "redis"), config("m", "mysql"), config("p", "postgres")];
        let prefill = |id: Option<&str>, file: Option<&str>| SqlFilePrefill {
            connection_id: id.map(str::to_owned),
            database: None,
            file_path: file.map(str::to_owned),
        };
        assert_eq!(initial_connection_id(&connections, &prefill(Some("p"), None)), "p");
        assert_eq!(initial_connection_id(&connections, &prefill(Some("p"), Some("/x.sql"))), "p");
        // SFDS: no auto-select of the first connection for an unassociated external file.
        assert_eq!(initial_connection_id(&connections, &prefill(Some("gone"), Some("/x.sql"))), "");
        assert_eq!(initial_connection_id(&connections, &prefill(None, Some("/x.sql"))), "");
        // A redis prefill is not listed; without a file, the first SQL connection.
        assert_eq!(initial_connection_id(&connections, &prefill(Some("r"), None)), "m");
        assert_eq!(initial_connection_id(&connections, &prefill(None, Some(""))), "m");
        assert_eq!(initial_connection_id(&[], &SqlFilePrefill::default()), "");
    }

    #[test]
    fn choose_database_order() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let both = names(&["app", "cfg", "other"]);
        assert_eq!(choose_database(&both, Some("cfg"), Some("app")), "app");
        assert_eq!(choose_database(&both, Some("cfg"), Some("missing")), "cfg");
        assert_eq!(choose_database(&both, Some("missing"), None), "");
        assert_eq!(choose_database(&names(&["only"]), Some("missing"), Some("missing")), "only");
        assert_eq!(choose_database(&[], Some("cfg"), Some("app")), "app");
        assert_eq!(choose_database(&[], Some("cfg"), None), "cfg");
        assert_eq!(choose_database(&[], Some("cfg"), Some("")), "");
        assert_eq!(choose_database(&[], None, None), "");
    }

    #[test]
    fn excluded_types_are_not_listed() {
        assert!(!is_sql_dialog_connection(&config("r", "redis")));
        assert!(!is_sql_dialog_connection(&config("n", "nacos")));
        assert!(is_sql_dialog_connection(&config("d", "dynamodb")));
        assert!(is_sql_dialog_connection(&config("m", "mysql")));
    }

    #[test]
    fn has_sql_file_connections_uses_raw_sql_file() {
        assert!(!has_sql_file_connections(&[]));
        assert!(!has_sql_file_connections(&[config("r", "redis"), config("d", "dynamodb")]));
        assert!(has_sql_file_connections(&[config("r", "redis"), config("p", "postgres")]));
    }

    #[test]
    fn database_required_unless_connection_level_bootstrap() {
        let mysql = config("m", "mysql");
        let postgres = config("p", "postgres");
        let use_app = [bootstrap_preview("/use.sql", true, true)];
        let plain = [bootstrap_preview("/plain.sql", false, false)];
        assert!(!requires_target_database_selection(&mysql, previews_can_execute_without_database(&use_app)));
        assert!(requires_target_database_selection(&mysql, previews_can_execute_without_database(&plain)));
        assert!(requires_target_database_selection(&postgres, previews_can_execute_without_database(&use_app)));
        assert!(requires_target_database_selection(&postgres, true));
    }

    #[test]
    fn context_established_by_an_earlier_file_carries_over() {
        let first = bootstrap_preview("/1.sql", true, true);
        let second = bootstrap_preview("/2.sql", false, false);
        assert!(!previews_can_execute_without_database(std::slice::from_ref(&second)));
        assert!(previews_can_execute_without_database(&[first.clone(), second.clone()]));
        assert!(!previews_can_execute_without_database(&[second, first]));
    }

    // ------------------------------------------------ restore tables

    #[test]
    fn restore_only_for_single_file_and_bootstrap_types() {
        let mysql = config("m", "mysql");
        assert!(can_select_tables(1, Some(&mysql)));
        assert!(!can_select_tables(2, Some(&mysql)));
        assert!(!can_select_tables(0, Some(&mysql)));
        assert!(!can_select_tables(1, Some(&config("p", "postgres"))));
        assert!(!can_select_tables(1, None));
    }

    fn start_inputs<'a>(
        previews: &'a [SqlFilePreview],
        config: Option<&'a ConnectionConfig>,
        restore: &'a RestoreTables,
    ) -> StartInputs<'a> {
        StartInputs {
            previews,
            config,
            database: "app",
            running: false,
            loading_preview: false,
            loading_databases: false,
            restore_selected: false,
            restore,
        }
    }

    #[test]
    fn scan_error_blocks_start() {
        let mysql = config("m", "mysql");
        let previews = [preview("/dump.sql", "")];
        let mut restore = RestoreTables::default();
        let generation = restore.begin_scan();
        restore.finish_scan(generation, Err("bad dump".to_owned()));
        assert_eq!(restore.error(), Some("bad dump"));
        assert!(!restore.loading());
        let inputs = StartInputs { restore_selected: true, ..start_inputs(&previews, Some(&mysql), &restore) };
        assert!(!can_start(&inputs));
        assert!(can_start(&StartInputs { restore_selected: false, ..inputs }));
    }

    #[test]
    fn scan_sends_checked_identities_in_scan_order() {
        let mut restore = RestoreTables::default();
        let generation = restore.begin_scan();
        assert!(restore.loading());
        restore.finish_scan(generation, Ok(vec![table(Some("app"), "users"), table(Some("app"), "orders")]));
        assert_eq!(restore.total(), 2);
        restore.toggle(&table(Some("app"), "users"));
        let previews = [preview("/dump.sql", "")];
        let (request, paths) = execute_request("e1", "m", " app ", &previews, true, Some(&restore));
        assert_eq!(request.selected_tables, Some(vec![table(Some("app"), "users")]));
        assert_eq!(request.database, "app");
        assert_eq!(request.file_path, "/dump.sql");
        assert!(request.continue_on_error);
        assert_eq!(paths, vec!["/dump.sql".to_owned()]);
        assert_eq!(RestoreTables::label(&table(Some("app"), "users")), "app.users");
        assert_eq!(RestoreTables::label(&table(None, "users")), "users");
    }

    #[test]
    fn select_visible_keeps_selections_outside_search() {
        let mut restore = RestoreTables::default();
        let generation = restore.begin_scan();
        let users = table(Some("app"), "users");
        let orders = table(Some("app"), "orders");
        let logs = table(Some("archive"), "logs");
        restore.finish_scan(generation, Ok(vec![users.clone(), logs.clone(), orders.clone()]));
        restore.set_search("  APP. ".to_owned());
        assert_eq!(restore.filtered(), vec![&users, &orders]);
        assert!(!restore.all_filtered_selected());
        restore.toggle_filtered();
        assert!(restore.all_filtered_selected());
        assert_eq!(restore.selected_tables(), vec![users.clone(), orders.clone()]);

        restore.set_search("archive".to_owned());
        assert_eq!(restore.filtered(), vec![&logs]);
        assert!(!restore.is_selected(&logs));
        assert!(!restore.all_filtered_selected());
        // Deselecting the visible set keeps the hidden selections.
        restore.toggle_filtered();
        restore.toggle_filtered();
        assert_eq!(restore.selected_tables(), vec![users, orders]);
    }

    #[test]
    fn stale_scan_result_is_ignored() {
        let mut restore = RestoreTables::default();
        let old = restore.begin_scan();
        let current = restore.reset();
        assert_ne!(old, current);
        restore.finish_scan(old, Ok(vec![table(None, "users")]));
        restore.finish_scan(old, Err("late".to_owned()));
        assert_eq!(restore.total(), 0);
        assert_eq!(restore.error(), None);
        assert!(!restore.loading());
    }

    // ------------------------------------------------ can start

    #[test]
    fn can_start_requires_previews_connection_and_idle_loaders() {
        let postgres = config("p", "postgres");
        let previews = [preview("/a.sql", "")];
        let restore = RestoreTables::default();
        let base = start_inputs(&previews, Some(&postgres), &restore);
        assert!(can_start(&base));
        assert!(!can_start(&StartInputs { previews: &[], ..start_inputs(&previews, Some(&postgres), &restore) }));
        assert!(!can_start(&start_inputs(&previews, None, &restore)));
        assert!(!can_start(&StartInputs { running: true, ..start_inputs(&previews, Some(&postgres), &restore) }));
        assert!(!can_start(&StartInputs {
            loading_preview: true,
            ..start_inputs(&previews, Some(&postgres), &restore)
        }));
        assert!(!can_start(&StartInputs {
            loading_databases: true,
            ..start_inputs(&previews, Some(&postgres), &restore)
        }));
        assert!(!can_start(&StartInputs { database: "  ", ..start_inputs(&previews, Some(&postgres), &restore) }));
        // MySQL with a self-contained file needs no database.
        let mysql = config("m", "mysql");
        let use_app = [bootstrap_preview("/use.sql", true, true)];
        assert!(can_start(&StartInputs { database: "", ..start_inputs(&use_app, Some(&mysql), &restore) }));
    }

    #[test]
    fn can_start_blocked_by_restore_without_selection() {
        let mysql = config("m", "mysql");
        let previews = [preview("/dump.sql", "")];
        let mut restore = RestoreTables::default();
        let generation = restore.begin_scan();
        assert!(!can_start(&StartInputs { restore_selected: true, ..start_inputs(&previews, Some(&mysql), &restore) }));
        restore.finish_scan(generation, Ok(vec![table(Some("app"), "users")]));
        assert!(!can_start(&StartInputs { restore_selected: true, ..start_inputs(&previews, Some(&mysql), &restore) }));
        restore.toggle(&table(Some("app"), "users"));
        assert!(can_start(&StartInputs { restore_selected: true, ..start_inputs(&previews, Some(&mysql), &restore) }));
    }

    // ------------------------------------------------ run state

    #[test]
    fn apply_progress_ignores_other_execution_ids() {
        let mut run = RunState::default();
        run.begin("e1".to_owned());
        let previews = [preview("/a.sql", "")];
        assert!(run.apply_progress(&progress("other", SqlFileStatus::Done), &previews, &HashMap::new()).is_none());
        assert!(run.progress.is_none());
        assert_eq!(run.terminal, TerminalStatus::Status(SqlFileStatus::Running));
    }

    #[test]
    fn statement_failed_expands_details() {
        let mut run = RunState::default();
        run.begin("e1".to_owned());
        let previews = [preview("/a.sql", "")];
        let mut failed = progress("e1", SqlFileStatus::StatementFailed);
        failed.error = Some("boom".to_owned());
        run.apply_progress(&failed, &previews, &HashMap::new());
        assert!(run.failure_details_expanded);
        assert_eq!(run.terminal_error, "boom");
        // `next.error ?? terminalError`: a later event without an error keeps it.
        run.apply_progress(&progress("e1", SqlFileStatus::Running), &previews, &HashMap::new());
        assert_eq!(run.terminal_error, "boom");
    }

    #[test]
    fn unlisted_error_hides_listed_failure_text() {
        let mut run = RunState::default();
        run.begin("e1".to_owned());
        let mut terminal = progress("e1", SqlFileStatus::Error);
        terminal.error = Some("syntax error".to_owned());
        run.apply_progress(&terminal, &[preview("/a.sql", "")], &HashMap::new());
        let listed = SqlFileFailure {
            statement_index: 1,
            statement_summary: String::new(),
            error: "syntax error".to_owned(),
            file_index: None,
            file_name: None,
            truncated: false,
        };
        assert_eq!(unlisted_terminal_error(&run, std::slice::from_ref(&listed)), None);
        assert_eq!(unlisted_terminal_error(&run, &[]), Some("syntax error".to_owned()));
        // An empty progress error falls back to `terminalError`.
        run.progress.as_mut().unwrap().error = Some(String::new());
        run.terminal_error = "connect failed".to_owned();
        assert_eq!(unlisted_terminal_error(&run, &[listed]), Some("connect failed".to_owned()));
        run.terminal_error.clear();
        assert_eq!(unlisted_terminal_error(&run, &[]), None);
    }

    #[test]
    fn execute_request_omits_selected_tables_without_restore() {
        let previews = [preview("/a.sql", ""), preview("/b.sql", "")];
        let (request, paths) = execute_request("e1", "c1", "db", &previews, false, None);
        assert_eq!(request.selected_tables, None);
        assert_eq!(request.execution_id, "e1");
        assert_eq!(request.connection_id, "c1");
        assert_eq!(request.file_path, "/a.sql");
        assert!(!request.continue_on_error);
        assert_eq!(paths, vec!["/a.sql".to_owned(), "/b.sql".to_owned()]);
    }

    #[test]
    fn multi_file_events_fill_per_file_rows() {
        let previews = [preview("/m/create.sql", ""), preview("/s/create.sql", "")];
        let names = display_file_names(&previews);
        let mut run = RunState::default();
        run.begin("e1".to_owned());

        let mut start = progress("e1", SqlFileStatus::Running);
        start.file_index = Some(1);
        start.file_name = Some("create.sql".to_owned());
        let context = run.apply_progress(&start, &previews, &names).unwrap();
        assert_eq!(run.current_file_index, Some(1));
        assert_eq!(run.current_file_name, "s/create.sql");
        assert_eq!(context.file_index, Some(1));
        assert_eq!(context.file_name.as_deref(), Some("s/create.sql"));
        assert!(run.per_file_rows().is_empty());

        let mut done = progress("e1", SqlFileStatus::StatementDone);
        done.file_index = Some(1);
        done.statement_index = 3;
        done.success_count = 2;
        done.failure_count = 1;
        done.affected_rows = 7;
        run.apply_progress(&done, &previews, &names);
        assert_eq!(
            run.per_file_rows(),
            vec![&PerFileSummary {
                file_name: "s/create.sql".to_owned(),
                statement_index: 3,
                success_count: 2,
                failure_count: 1,
                affected_rows: 7,
            }]
        );
        assert_eq!(run.per_file.len(), 2);

        // A file-boundary event without `file_index` leaves the rows alone; context keeps the current file.
        let context = run.apply_progress(&progress("e1", SqlFileStatus::StatementDone), &previews, &names).unwrap();
        assert_eq!(run.per_file_rows().len(), 1);
        assert_eq!(context.file_index, Some(1));

        // Single file: no per-file state, context `(Some(0), display name)`.
        let single = [preview("/only/a.sql", "")];
        let mut run = RunState::default();
        run.begin("e2".to_owned());
        let mut event = progress("e2", SqlFileStatus::Running);
        event.file_index = Some(0);
        let context = run.apply_progress(&event, &single, &display_file_names(&single)).unwrap();
        assert_eq!(run.current_file_index, None);
        assert_eq!(context.file_index, Some(0));
        assert_eq!(context.file_name.as_deref(), Some("a.sql"));
    }

    #[test]
    fn progress_percent_rules() {
        let mut run = RunState::default();
        assert_eq!(progress_percent(&run), 0);
        run.begin("e1".to_owned());
        // SFD:216: no progress yet gives 0, even while running.
        assert_eq!(progress_percent(&run), 0);
        let previews = [preview("/a.sql", "")];
        run.apply_progress(&progress("e1", SqlFileStatus::Started), &previews, &HashMap::new());
        assert_eq!(progress_percent(&run), 8);

        let mut event = progress("e1", SqlFileStatus::StatementDone);
        event.statement_index = 4;
        event.success_count = 2;
        event.failure_count = 1;
        run.apply_progress(&event, &previews, &HashMap::new());
        assert_eq!(progress_percent(&run), 75);

        event.statement_index = 4;
        event.success_count = 4;
        event.failure_count = 0;
        run.apply_progress(&event, &previews, &HashMap::new());
        assert_eq!(progress_percent(&run), 95, "capped at 95 until done");

        event.statement_index = 100;
        event.success_count = 1;
        run.apply_progress(&event, &previews, &HashMap::new());
        assert_eq!(progress_percent(&run), 8, "floored at 8");

        run.apply_progress(&progress("e1", SqlFileStatus::Done), &previews, &HashMap::new());
        assert_eq!(progress_percent(&run), 100);

        let idle = RunState {
            progress: Some(progress("e1", SqlFileStatus::Started)),
            terminal: TerminalStatus::Status(SqlFileStatus::Cancelled),
            ..RunState::default()
        };
        assert_eq!(progress_percent(&idle), 0, "not running at index 0 gives 0");
    }

    #[test]
    fn cancel_before_start_is_deferred() {
        let mut run = RunState::default();
        assert_eq!(run.request_cancel(), CancelStep::Ignore, "no run");
        run.begin("e1".to_owned());
        assert_eq!(run.request_cancel(), CancelStep::Deferred);
        assert!(run.cancel_requested);
        assert!(run.cancelling);

        let mut started = RunState::default();
        started.begin("e2".to_owned());
        started.execution_started = true;
        assert_eq!(started.request_cancel(), CancelStep::SendBackend);
    }

    #[test]
    fn cancel_while_cancelling_is_ignored() {
        let mut run = RunState::default();
        run.begin("e1".to_owned());
        run.execution_started = true;
        assert_eq!(run.request_cancel(), CancelStep::SendBackend);
        assert_eq!(run.request_cancel(), CancelStep::Ignore);
        run.finish();
        assert_eq!(run.request_cancel(), CancelStep::Ignore, "not running");
    }

    #[test]
    fn cancel_rejected_restores_running() {
        let mut run = RunState::default();
        run.begin("e1".to_owned());
        run.execution_started = true;
        assert_eq!(run.request_cancel(), CancelStep::SendBackend);
        run.cancel_rejected();
        assert!(run.running);
        assert!(!run.cancelling);
        assert!(!run.cancel_requested);
        assert_eq!(run.request_cancel(), CancelStep::SendBackend, "cancel can be retried");
    }

    #[test]
    fn fail_after_cancel_reports_cancelled() {
        let previews = [preview("/a.sql", "")];
        let mut run = RunState::default();
        run.begin("e1".to_owned());
        let mut last = progress("e1", SqlFileStatus::StatementDone);
        last.statement_index = 5;
        last.success_count = 4;
        last.failure_count = 1;
        last.affected_rows = 9;
        last.elapsed_ms = 1234;
        last.statement_summary = "INSERT INTO t".to_owned();
        run.apply_progress(&last, &previews, &HashMap::new());
        let synthesized = run.fail("connection lost".to_owned());
        assert_eq!(synthesized.status, SqlFileStatus::Error);
        assert_eq!(run.terminal, TerminalStatus::Status(SqlFileStatus::Error));
        assert_eq!(run.terminal_error, "connection lost");
        assert_eq!(synthesized.execution_id, "e1");
        assert_eq!((synthesized.statement_index, synthesized.success_count, synthesized.failure_count), (5, 4, 1));
        assert_eq!((synthesized.affected_rows, synthesized.elapsed_ms), (9, 1234));
        assert_eq!(synthesized.statement_summary, "INSERT INTO t");
        assert_eq!(synthesized.error.as_deref(), Some("connection lost"));

        let mut cancelled = RunState::default();
        cancelled.begin("e2".to_owned());
        cancelled.request_cancel();
        let synthesized = cancelled.fail("stopped".to_owned());
        assert_eq!(synthesized.status, SqlFileStatus::Cancelled);
        assert_eq!(cancelled.terminal, TerminalStatus::Status(SqlFileStatus::Cancelled));
        assert_eq!((synthesized.statement_index, synthesized.elapsed_ms), (0, 0));
        cancelled.finish();
        assert!(!cancelled.running && !cancelled.cancelling && !cancelled.execution_started);
    }

    #[test]
    fn status_label_keys() {
        assert_eq!(
            status_label_key(TerminalStatus::Status(SqlFileStatus::StatementFailed)),
            "sqlFile.status.statementFailed"
        );
        assert_eq!(status_label_key(TerminalStatus::Idle), "sqlFile.status.idle");
        assert_eq!(status_label_key(TerminalStatus::Status(SqlFileStatus::Done)), "sqlFile.status.done");
    }

    /// Review A 2: once a terminal event is applied the run takes no cancel (it only waits for its
    /// sender to drop), so the finished status cannot be overwritten.
    #[test]
    fn cancel_after_terminal_event_is_ignored() {
        for status in [SqlFileStatus::Error, SqlFileStatus::Done, SqlFileStatus::Cancelled] {
            let mut run = RunState::default();
            run.begin("e1".to_owned());
            run.execution_started = true;
            run.apply_progress(&progress("e1", status), &[], &HashMap::new());
            assert_eq!(run.request_cancel(), CancelStep::Ignore, "{status:?}");
            assert!(!run.cancel_requested && !run.cancelling);
        }
        let mut live = RunState::default();
        live.begin("e2".to_owned());
        live.execution_started = true;
        live.apply_progress(&progress("e2", SqlFileStatus::Running), &[], &HashMap::new());
        assert_eq!(live.request_cancel(), CancelStep::SendBackend, "a running run still cancels");
    }

    /// Review A 4b: a refusal before any event is kept once; after an event it is final.
    #[test]
    fn refused_cancel_is_kept_once_before_the_first_event() {
        let mut run = RunState::default();
        run.begin("e1".to_owned());
        run.execution_started = true;
        assert_eq!(run.request_cancel(), CancelStep::SendBackend);
        assert!(run.defer_rejected_cancel(), "no event yet: keep it");
        assert!(run.cancel_resend && run.cancel_requested && run.cancelling);
        assert!(!run.defer_rejected_cancel(), "only once");
        run.cancel_rejected();
        assert!(!run.cancel_resend && !run.cancel_requested && !run.cancelling);
        run.apply_progress(&progress("e1", SqlFileStatus::Started), &[], &HashMap::new());
        assert!(!run.defer_rejected_cancel(), "after an event the refusal is final");
    }

    #[test]
    fn reset_returns_to_idle() {
        let mut run = RunState::default();
        run.begin("e1".to_owned());
        run.per_file.push(None);
        run.reset();
        assert_eq!(run.terminal, TerminalStatus::Idle);
        assert!(run.execution_id.is_empty() && !run.running && run.per_file.is_empty());
    }
}
