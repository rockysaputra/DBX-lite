//! The History panel's rules without a window: `stores/historyStore.ts`, the filter state and
//! helpers of `components/editor/QueryHistory.vue`, and `lib/history/*.ts`.
//!
//! - [`HistoryStore`]: the entries, totals, cursor and the stale-response guards of `historyStore`
//!   (`requestSerial`, `mutationGeneration`, `destructiveMutations`, `optionsRequestSerial`).
//! - [`HistoryFilters`] and [`search_request`]: chips, search text, time range and scope, and the
//!   `HistorySearchRequest` they build (`buildHistorySearchRequest`, `QH:254-265`).
//! - [`row_view`], [`details_rows`], [`history_menu`]: what a row, the details dialog and the context
//!   menu show.
//! - [`restore_target`], [`can_rollback`], [`rollback_entry`]: restore and rollback.

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::SystemTime;

use dbx_core::history::{
    HistoryConnectionFilter, HistoryConnectionOption, HistoryCursor, HistoryDatabaseFilter, HistoryEntry,
    HistorySearchRequest, HistorySearchResult,
};
use dbx_core::models::connection::ConnectionConfig;
use regex::Regex;

use super::time::{self, DateRange, OffsetAt};
use crate::i18n::Translate;
use crate::icons::IconName;
use crate::query::executor::{iso_timestamp_ms, QueryTarget};
use crate::query::target::{normalize_sqlite_namespace, resolve_default_database};
use crate::widgets::context_menu::MenuItem;

/// `limit: 100` of `buildHistorySearchRequest`.
pub const PAGE_LIMIT: usize = 100;
/// `HISTORY_ROW_HEIGHT` (`lib/history/historyVirtualList.ts`).
pub const ROW_HEIGHT: f32 = 72.;
/// `setTimeout(scheduleHistorySearch, 250)`.
pub const SEARCH_DEBOUNCE_MS: u64 = 250;

// ---------------------------------------------------------------------------------------------
// historyActivityKind.ts
// ---------------------------------------------------------------------------------------------

fn pattern(cell: &'static OnceLock<Regex>, source: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(source).expect("history pattern"))
}

fn write_re() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"(?i)^\s*(INSERT|UPDATE|DELETE|MERGE|REPLACE|TRUNCATE)\b")
}

fn schema_re() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"(?i)^\s*(CREATE|ALTER|DROP|RENAME)\b")
}

/// `stripSqlComments`: `/* */`, `--` and `#` comments become a space.
fn strip_sql_comments(sql: &str) -> String {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    static LINE: OnceLock<Regex> = OnceLock::new();
    static HASH: OnceLock<Regex> = OnceLock::new();
    let sql = pattern(&BLOCK, r"(?s)/\*.*?\*/").replace_all(sql, " ");
    let sql = pattern(&LINE, r"(?m)--.*$").replace_all(&sql, " ");
    pattern(&HASH, r"(?m)#.*$").replace_all(&sql, " ").into_owned()
}

/// `classifySqlActivityKind`: schema beats data change; everything else is a query.
pub fn classify_sql_activity_kind(sql: &str) -> &'static str {
    let stripped = strip_sql_comments(sql);
    let statements: Vec<&str> = stripped.split(';').map(str::trim).filter(|statement| !statement.is_empty()).collect();
    if statements.iter().any(|statement| schema_re().is_match(statement)) {
        "schema_change"
    } else if statements.iter().any(|statement| write_re().is_match(statement)) {
        "data_change"
    } else {
        // `READ_RE` statements and anything else both classify as a query (`historyActivityKind.ts:30`).
        "query"
    }
}

/// `resolveHistoryActivityKind`: a stored kind other than `query` wins, then the operation, then the SQL.
pub fn activity_kind(entry: &HistoryEntry) -> String {
    if !entry.activity_kind.is_empty() && entry.activity_kind != "query" {
        return entry.activity_kind.clone();
    }
    let operation = entry.operation.trim();
    if !operation.is_empty() && schema_re().is_match(operation) {
        return "schema_change".to_string();
    }
    if !operation.is_empty() && write_re().is_match(operation) {
        return "data_change".to_string();
    }
    if entry.sql.is_empty() {
        "query".to_string()
    } else {
        classify_sql_activity_kind(&entry.sql).to_string()
    }
}

/// `canRollbackHistoryEntry`.
pub fn can_rollback(entry: &HistoryEntry) -> bool {
    !entry.connection_id.trim().is_empty()
        && !entry.database.trim().is_empty()
        && entry.rollback_sql.as_deref().is_some_and(|sql| !sql.trim().is_empty())
}

// ---------------------------------------------------------------------------------------------
// historySearch.ts and the scope selection of QueryHistory.vue
// ---------------------------------------------------------------------------------------------

/// `historyConnectionHasSelectedDatabase`.
pub fn connection_has_selected_database(
    connection: &HistoryConnectionFilter,
    databases: &[HistoryDatabaseFilter],
) -> bool {
    databases.iter().any(|database| {
        if database.database.is_empty() {
            return false;
        }
        if !connection.connection_id.is_empty() || !database.connection_id.is_empty() {
            return !connection.connection_id.is_empty() && connection.connection_id == database.connection_id;
        }
        !connection.connection_name.is_empty() && connection.connection_name == database.connection_name
    })
}

/// `connectionKey`.
pub fn connection_key(id: &str, name: &str) -> String {
    if id.is_empty() {
        format!("legacy:{name}")
    } else {
        format!("id:{id}")
    }
}

fn filter_key(connection: &HistoryConnectionFilter) -> String {
    connection_key(&connection.connection_id, &connection.connection_name)
}

fn database_key(database: &HistoryDatabaseFilter) -> String {
    format!("{}\0{}", connection_key(&database.connection_id, &database.connection_name), database.database)
}

/// The chips (`filters`, `QH:64`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KindChip {
    All,
    Query,
    DataChange,
    SchemaChange,
    Failed,
}

pub const CHIPS: [KindChip; 5] =
    [KindChip::All, KindChip::Query, KindChip::DataChange, KindChip::SchemaChange, KindChip::Failed];

impl KindChip {
    /// The value of `history.filters.<x>`.
    pub fn key(self) -> &'static str {
        match self {
            KindChip::All => "all",
            KindChip::Query => "query",
            KindChip::DataChange => "data_change",
            KindChip::SchemaChange => "schema_change",
            KindChip::Failed => "failed",
        }
    }
}

/// The panel's filter state (`searchText`, `activeFilter`, `dateRange`, `selectedConnections`,
/// `selectedDatabases`).
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryFilters {
    pub chip: KindChip,
    pub text: String,
    pub range: DateRange,
    pub connections: Vec<HistoryConnectionFilter>,
    pub databases: Vec<HistoryDatabaseFilter>,
}

impl Default for HistoryFilters {
    fn default() -> Self {
        HistoryFilters {
            chip: KindChip::All,
            text: String::new(),
            range: DateRange::default(),
            connections: Vec::new(),
            databases: Vec::new(),
        }
    }
}

impl HistoryFilters {
    /// `hasScopeFilter`.
    pub fn has_scope(&self) -> bool {
        !self.connections.is_empty() || !self.databases.is_empty()
    }

    /// `hasDateFilter`.
    pub fn has_date(&self) -> bool {
        time::has_range(&self.range)
    }

    /// `emptyMessage` picks `history.emptyFiltered` over `history.empty`.
    pub fn is_filtered(&self) -> bool {
        self.has_scope() || self.has_date() || self.chip != KindChip::All || !self.text.is_empty()
    }

    /// `isConnectionSelected`.
    pub fn is_connection_selected(&self, connection: &HistoryConnectionFilter) -> bool {
        let key = filter_key(connection);
        self.connections.iter().any(|candidate| filter_key(candidate) == key)
    }

    /// `isConnectionNarrowed`: one of its databases is selected.
    pub fn is_connection_narrowed(&self, connection: &HistoryConnectionFilter) -> bool {
        connection_has_selected_database(connection, &self.databases)
    }

    /// `isDatabaseSelected`.
    pub fn is_database_selected(&self, database: &HistoryDatabaseFilter) -> bool {
        let key = database_key(database);
        self.databases.iter().any(|candidate| database_key(candidate) == key)
    }

    /// `toggleConnection` (`QH:172-184`): a narrowed connection drops its databases (back to the whole
    /// connection), a selected one is removed with its databases, else it is added.
    pub fn toggle_connection(&mut self, connection: &HistoryConnectionFilter) {
        let key = filter_key(connection);
        if self.is_connection_narrowed(connection) {
            self.databases.retain(|database| connection_key(&database.connection_id, &database.connection_name) != key);
            return;
        }
        if self.is_connection_selected(connection) {
            self.connections.retain(|candidate| filter_key(candidate) != key);
            self.databases.retain(|database| connection_key(&database.connection_id, &database.connection_name) != key);
        } else {
            self.connections.push(connection.clone());
        }
    }

    /// `toggleDatabase` (`QH:191-205`): removing the last database of a connection removes the
    /// connection; adding one selects its connection.
    pub fn toggle_database(&mut self, database: &HistoryDatabaseFilter) {
        let key = database_key(database);
        let parent = connection_key(&database.connection_id, &database.connection_name);
        let as_connection = HistoryConnectionFilter {
            connection_id: database.connection_id.clone(),
            connection_name: database.connection_name.clone(),
        };
        if self.is_database_selected(database) {
            self.databases.retain(|candidate| database_key(candidate) != key);
            if !connection_has_selected_database(&as_connection, &self.databases) {
                self.connections.retain(|connection| filter_key(connection) != parent);
            }
            return;
        }
        if !self.is_connection_selected(&as_connection) {
            self.connections.push(as_connection);
        }
        self.databases.push(database.clone());
    }

    /// `resetScopeFilter`.
    pub fn reset_scope(&mut self) {
        self.connections.clear();
        self.databases.clear();
    }

    /// `selectCurrentScope` (`QH:233-239`): the active tab's connection and, when the connection
    /// has history for it, its database. `false` when the connection has no history rows.
    pub fn select_current_scope(
        &mut self,
        options: &[HistoryConnectionOption],
        current_connection_id: Option<&str>,
        current_database: Option<&str>,
    ) -> bool {
        let Some(option) = current_connection_option(options, current_connection_id) else {
            return false;
        };
        let connection = HistoryConnectionFilter {
            connection_id: option.connection_id.clone(),
            connection_name: option.connection_name.clone(),
        };
        self.connections = vec![connection.clone()];
        self.databases = match current_database {
            Some(database) if !database.is_empty() && option.databases.iter().any(|known| known == database) => {
                vec![HistoryDatabaseFilter {
                    connection_id: connection.connection_id,
                    connection_name: connection.connection_name,
                    database: database.to_string(),
                }]
            }
            _ => Vec::new(),
        };
        true
    }

    /// `wholeConnectionCount`: selected connections that no database narrows.
    pub fn whole_connection_count(&self) -> usize {
        self.connections.iter().filter(|connection| !self.is_connection_narrowed(connection)).count()
    }
}

/// `currentConnectionOption`.
pub fn current_connection_option<'a>(
    options: &'a [HistoryConnectionOption],
    current_connection_id: Option<&str>,
) -> Option<&'a HistoryConnectionOption> {
    let id = current_connection_id?;
    options.iter().find(|option| option.connection_id == id)
}

/// `visibleConnectionOptions`: the scope search matches the connection name or one of its databases.
pub fn visible_connection_options<'a>(
    options: &'a [HistoryConnectionOption],
    search: &str,
) -> Vec<&'a HistoryConnectionOption> {
    let query = search.trim().to_lowercase();
    options
        .iter()
        .filter(|option| {
            query.is_empty()
                || option.connection_name.to_lowercase().contains(&query)
                || option.databases.iter().any(|database| database.to_lowercase().contains(&query))
        })
        .collect()
}

/// `visibleDatabaseOptions`: the databases of the selected connections (all when none is selected),
/// matching the search by database or connection name.
pub fn visible_database_options(
    options: &[HistoryConnectionOption],
    selected: &[HistoryConnectionFilter],
    search: &str,
) -> Vec<HistoryDatabaseFilter> {
    let selected_keys: HashSet<String> = selected.iter().map(filter_key).collect();
    let query = search.trim().to_lowercase();
    options
        .iter()
        .filter(|option| {
            selected_keys.is_empty()
                || selected_keys.contains(&connection_key(&option.connection_id, &option.connection_name))
        })
        .flat_map(|option| {
            option
                .databases
                .iter()
                .filter(|database| {
                    query.is_empty()
                        || database.to_lowercase().contains(&query)
                        || option.connection_name.to_lowercase().contains(&query)
                })
                .map(|database| HistoryDatabaseFilter {
                    connection_id: option.connection_id.clone(),
                    connection_name: option.connection_name.clone(),
                    database: database.clone(),
                })
        })
        .collect()
}

/// `buildHistorySearchRequest`: `failed` sends `success = false`, the other chips their activity
/// kind, the range its local-day boundaries as UTC ISO, and the page size is 100.
pub fn search_request(
    filters: &HistoryFilters,
    cursor: Option<HistoryCursor>,
    offset_at: OffsetAt,
) -> HistorySearchRequest {
    HistorySearchRequest {
        search_text: filters.text.clone(),
        connections: filters.connections.clone(),
        databases: filters.databases.clone(),
        activity_kind: match filters.chip {
            KindChip::All | KindChip::Failed => None,
            chip => Some(chip.key().to_string()),
        },
        success: (filters.chip == KindChip::Failed).then_some(false),
        started_at: time::local_date_boundary(&filters.range.start_date, false, offset_at),
        ended_at: time::local_date_boundary(&filters.range.end_date, true, offset_at),
        cursor,
        limit: PAGE_LIMIT,
    }
}

// ---------------------------------------------------------------------------------------------
// The store (historyStore.ts)
// ---------------------------------------------------------------------------------------------

/// One search in flight: applied only while it is still the newest ([`HistoryStore::finish_search`]).
#[derive(Clone, Debug)]
pub struct SearchTicket {
    serial: u64,
    generation: u64,
    /// What is sent (with the cursor of a "load more").
    pub request: HistorySearchRequest,
    base: HistorySearchRequest,
    append: bool,
}

/// `useHistoryStore` without Pinia.
#[derive(Debug)]
pub struct HistoryStore {
    pub entries: Vec<HistoryEntry>,
    pub connection_options: Vec<HistoryConnectionOption>,
    pub loading: bool,
    pub loading_more: bool,
    pub total: usize,
    pub next_cursor: Option<HistoryCursor>,
    pub error: String,
    active_request: HistorySearchRequest,
    latest_requested: HistorySearchRequest,
    request_serial: u64,
    mutation_generation: u64,
    destructive_mutations: u32,
    options_serial: u64,
    panel_active: bool,
}

fn default_search() -> HistorySearchRequest {
    HistorySearchRequest { limit: PAGE_LIMIT, ..HistorySearchRequest::default() }
}

impl Default for HistoryStore {
    fn default() -> Self {
        HistoryStore {
            entries: Vec::new(),
            connection_options: Vec::new(),
            loading: false,
            loading_more: false,
            total: 0,
            next_cursor: None,
            error: String::new(),
            active_request: default_search(),
            latest_requested: default_search(),
            request_serial: 0,
            mutation_generation: 0,
            destructive_mutations: 0,
            options_serial: 0,
            panel_active: false,
        }
    }
}

impl HistoryStore {
    /// `setHistoryPanelActive`: closing the panel invalidates what is in flight.
    pub fn set_panel_active(&mut self, active: bool) {
        self.panel_active = active;
        if active {
            return;
        }
        self.request_serial += 1;
        self.options_serial += 1;
        self.loading = false;
        self.loading_more = false;
    }

    pub fn is_panel_active(&self) -> bool {
        self.panel_active
    }

    /// `search(request, append)`: marks the load and returns what to send. `None` when `append`
    /// has no cursor to continue from.
    pub fn begin_search(&mut self, request: HistorySearchRequest, append: bool) -> Option<SearchTicket> {
        if append && self.next_cursor.is_none() {
            return None;
        }
        self.request_serial += 1;
        let base = HistorySearchRequest { cursor: None, ..request };
        if !append {
            self.latest_requested = base.clone();
        }
        let request =
            HistorySearchRequest { cursor: if append { self.next_cursor.clone() } else { None }, ..base.clone() };
        if append {
            self.loading_more = true;
        } else {
            self.loading = true;
        }
        self.error.clear();
        Some(SearchTicket { serial: self.request_serial, generation: self.mutation_generation, request, base, append })
    }

    fn is_current(&self, ticket: &SearchTicket) -> bool {
        ticket.serial == self.request_serial
            && ticket.generation == self.mutation_generation
            && self.destructive_mutations == 0
    }

    /// The tail of `search`: a stale answer changes nothing (but the newest serial always ends the
    /// loading state). `true` when the result was applied.
    pub fn finish_search(&mut self, ticket: &SearchTicket, result: Result<HistorySearchResult, String>) -> bool {
        let current = self.is_current(ticket);
        let applied = current
            && match result {
                Ok(result) => {
                    self.active_request = ticket.base.clone();
                    if ticket.append {
                        // A new entry may shift page boundaries while loading: deduplicate before appending.
                        let known: HashSet<&str> = self.entries.iter().map(|entry| entry.id.as_str()).collect();
                        let fresh: Vec<HistoryEntry> =
                            result.entries.into_iter().filter(|entry| !known.contains(entry.id.as_str())).collect();
                        self.entries.extend(fresh);
                    } else {
                        self.entries = result.entries;
                    }
                    self.total = result.total;
                    self.next_cursor = result.next_cursor;
                    true
                }
                Err(error) => {
                    self.error = error;
                    true
                }
            };
        if ticket.serial == self.request_serial {
            self.loading = false;
            self.loading_more = false;
        }
        applied
    }

    /// The request "Load more" sends (`loadMore`): the active filters with the stored cursor. `None`
    /// while a load runs or there is no next page.
    pub fn load_more_request(&self) -> Option<HistorySearchRequest> {
        (self.next_cursor.is_some() && !self.loading && !self.loading_more).then(|| self.active_request.clone())
    }

    /// `add` after `saveHistory`: the connection option list learns the entry (`addConnectionOption`)
    /// and, while the panel is open, the newest request runs again. Returns it.
    pub fn after_add(&mut self, entry: &HistoryEntry) -> Option<HistorySearchRequest> {
        self.options_serial += 1;
        self.add_connection_option(entry);
        self.panel_active.then(|| self.latest_requested.clone())
    }

    /// `addConnectionOption`.
    pub fn add_connection_option(&mut self, entry: &HistoryEntry) {
        let found = self.connection_options.iter_mut().find(|candidate| {
            if entry.connection_id.is_empty() {
                candidate.connection_id.is_empty() && candidate.connection_name == entry.connection_name
            } else {
                candidate.connection_id == entry.connection_id
            }
        });
        match found {
            Some(option) => {
                if !entry.database.is_empty() && !option.databases.contains(&entry.database) {
                    option.databases.push(entry.database.clone());
                }
            }
            None => self.connection_options.insert(
                0,
                HistoryConnectionOption {
                    connection_id: entry.connection_id.clone(),
                    connection_name: entry.connection_name.clone(),
                    databases: if entry.database.is_empty() { Vec::new() } else { vec![entry.database.clone()] },
                },
            ),
        }
    }

    /// `loadConnectionOptions`: the serial to hand to [`Self::finish_options`].
    pub fn begin_options(&mut self) -> u64 {
        self.options_serial += 1;
        self.options_serial
    }

    pub fn finish_options(&mut self, serial: u64, options: Vec<HistoryConnectionOption>) -> bool {
        if serial != self.options_serial {
            return false;
        }
        self.connection_options = options;
        true
    }

    /// `beginDestructiveMutation`.
    pub fn begin_destructive(&mut self) {
        self.request_serial += 1;
        self.mutation_generation += 1;
        self.destructive_mutations += 1;
        self.options_serial += 1;
        self.loading = false;
        self.loading_more = false;
    }

    /// `endDestructiveMutation`: searches started while the mutation was pending are invalidated.
    pub fn end_destructive(&mut self) {
        self.destructive_mutations = self.destructive_mutations.saturating_sub(1);
        self.mutation_generation += 1;
        self.request_serial += 1;
        self.loading = false;
        self.loading_more = false;
    }

    /// The local part of `remove`: the row leaves the list and the total drops when it was shown.
    pub fn remove_local(&mut self, id: &str) {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        if self.entries.len() != before {
            self.total = self.total.saturating_sub(1);
        }
    }

    /// The local part of `clear`.
    pub fn clear_local(&mut self) {
        self.entries.clear();
        self.connection_options.clear();
        self.total = 0;
        self.next_cursor = None;
    }

    /// `store.total > 0 || store.connectionOptions.length > 0`: the trash button shows.
    pub fn can_clear(&self) -> bool {
        self.total > 0 || !self.connection_options.is_empty()
    }
}

// ---------------------------------------------------------------------------------------------
// Rows, details, menu
// ---------------------------------------------------------------------------------------------

/// `truncateSql`: whitespace collapsed, 120 characters.
pub fn truncate_sql(sql: &str) -> String {
    let line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 120 {
        let head: String = line.chars().take(120).collect();
        format!("{head}...")
    } else {
        line
    }
}

/// `entryTitle`: `target || operation || truncateSql(sql)`.
pub fn entry_title(entry: &HistoryEntry) -> String {
    if !entry.target.is_empty() {
        entry.target.clone()
    } else if !entry.operation.is_empty() {
        entry.operation.clone()
    } else {
        truncate_sql(&entry.sql)
    }
}

/// `entrySubtitle`: the SQL of a query; for other kinds the SQL, else the target, else the operation.
pub fn entry_subtitle(entry: &HistoryEntry) -> String {
    if activity_kind(entry) == "query" {
        return truncate_sql(&entry.sql);
    }
    let text = [entry.sql.as_str(), entry.target.as_str(), entry.operation.as_str()]
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or("");
    truncate_sql(text)
}

/// One list row (`h-[72px]`, `QH:602-622`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRowView {
    /// `history.kindShort.<kind>`.
    pub kind_short: String,
    pub title: String,
    /// `MM-DD HH:mm`, local.
    pub time: String,
    /// The mono second line.
    pub sql_line: String,
    /// `connection / database`.
    pub meta: String,
    /// `<n>ms`, or `history.failed`.
    pub elapsed: String,
    pub failed: bool,
}

pub fn row_view(entry: &HistoryEntry, t: Translate, offset_at: OffsetAt) -> HistoryRowView {
    let meta = if entry.database.is_empty() {
        entry.connection_name.clone()
    } else {
        format!("{} / {}", entry.connection_name, entry.database)
    };
    HistoryRowView {
        kind_short: t(&format!("history.kindShort.{}", activity_kind(entry)), &[]),
        title: entry_title(entry),
        time: time::format_time(&entry.executed_at, offset_at),
        sql_line: entry_subtitle(entry),
        meta,
        elapsed: if entry.success { format!("{}ms", entry.execution_time_ms) } else { t("history.failed", &[]) },
        failed: !entry.success,
    }
}

/// `detailsRows` (`QH:342-357`): label and value, the error last when there is one.
pub fn details_rows(entry: &HistoryEntry, t: Translate, offset_at: OffsetAt) -> Vec<(String, String)> {
    let dash = |text: &str| if text.is_empty() { "-".to_string() } else { text.to_string() };
    let mut rows = vec![
        (t("history.detail.kind", &[]), t(&format!("history.kinds.{}", activity_kind(entry)), &[])),
        (t("history.detail.operation", &[]), dash(&entry.operation)),
        (t("history.detail.connection", &[]), dash(&entry.connection_name)),
        (t("history.detail.database", &[]), dash(&entry.database)),
        (t("history.detail.target", &[]), dash(&entry.target)),
        (t("history.detail.time", &[]), time::format_full_time(&entry.executed_at, offset_at)),
        (t("history.detail.duration", &[]), format!("{}ms", entry.execution_time_ms)),
        (
            t("history.detail.affectedRows", &[]),
            entry.affected_rows.map_or_else(|| "-".to_string(), |rows| rows.to_string()),
        ),
        (
            t("history.detail.rollback", &[]),
            t(if can_rollback(entry) { "history.rollbackAvailable" } else { "history.rollbackUnavailable" }, &[]),
        ),
        (t("history.detail.status", &[]), t(if entry.success { "history.success" } else { "history.failed" }, &[])),
    ];
    if let Some(error) = entry.error.as_deref().filter(|error| !error.is_empty()) {
        rows.push((t("history.detail.error", &[]), error.to_string()));
    }
    rows
}

/// What a context-menu row does (`getHistoryMenuItems`, `QH:398-413`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryAction {
    ViewDetails,
    Restore,
    AnalyzeWithAi,
    CopySql,
    Rollback,
    Delete,
}

/// The row menu: View Details, Restore, Analyze with AI (disabled until the AI phase), Copy SQL,
/// Rollback (only when [`can_rollback`]), Delete (destructive).
pub fn history_menu(entry: &HistoryEntry, t: Translate) -> Vec<MenuItem<HistoryAction>> {
    let item = |key: &str, action: HistoryAction| {
        let mut item = MenuItem::new(t(key, &[]));
        item.action = Some(action);
        item
    };
    let mut analyze = item("history.analyzeWithAi", HistoryAction::AnalyzeWithAi);
    analyze.icon = Some(IconName::Sparkles);
    analyze.disabled = true;
    let mut delete = item("history.delete", HistoryAction::Delete);
    delete.destructive = true;
    let mut items = vec![
        item("history.viewDetails", HistoryAction::ViewDetails),
        item("history.restore", HistoryAction::Restore),
        analyze,
        item("history.copy", HistoryAction::CopySql),
    ];
    if can_rollback(entry) {
        items.push(item("history.rollback", HistoryAction::Rollback));
    }
    items.push(delete);
    items
}

// ---------------------------------------------------------------------------------------------
// Restore and rollback
// ---------------------------------------------------------------------------------------------

/// `resolveHistorySqlRestoreTarget`: where a restored SQL opens when no query tab is in front.
///
/// The connection is the entry's, else the active tab's, else the first saved one; the database the
/// entry's, else the tab's, else the connection's default (a SQLite file namespace becomes `main`);
/// the schema carries over only from a tab on the same connection and database. `None` without any
/// connection. `config_of` looks a saved connection up.
pub fn restore_target(
    entry: &HistoryEntry,
    active: Option<&QueryTarget>,
    first_connection: Option<&str>,
    config_of: &dyn Fn(&str) -> Option<ConnectionConfig>,
) -> Option<QueryTarget> {
    let connection_id =
        [Some(entry.connection_id.as_str()), active.map(|target| target.connection_id.as_str()), first_connection]
            .into_iter()
            .flatten()
            .find(|id| !id.is_empty())?
            .to_string();
    let config = config_of(&connection_id);
    let stored = [Some(entry.database.as_str()), active.map(|target| target.database.as_str())]
        .into_iter()
        .flatten()
        .find(|database| !database.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| config.as_ref().map(|config| resolve_default_database(config, &[])).unwrap_or_default());
    let database = match &config {
        Some(config) if config.db_type.as_str() == "sqlite" => normalize_sqlite_namespace(Some(&stored), &config.host),
        _ => stored,
    };
    let schema = active
        .filter(|target| target.connection_id == connection_id && target.database == database)
        .and_then(|target| target.schema.clone());
    Some(QueryTarget { connection_id, database, schema, catalog: None })
}

/// The history row of a finished rollback (`QH:376-388`): the rollback script, `data_change` /
/// `ROLLBACK`, the original target, and `{"rollback_of": <id>}` in `details_json`.
pub fn rollback_entry(original: &HistoryEntry, elapsed_ms: u128, affected_rows: i64) -> HistoryEntry {
    HistoryEntry {
        id: uuid::Uuid::new_v4().to_string(),
        connection_id: original.connection_id.clone(),
        connection_name: original.connection_name.clone(),
        database: original.database.clone(),
        sql: original.rollback_sql.clone().unwrap_or_default(),
        executed_at: iso_timestamp_ms(SystemTime::now()),
        execution_time_ms: elapsed_ms,
        success: true,
        error: None,
        activity_kind: "data_change".to_string(),
        operation: "ROLLBACK".to_string(),
        target: original.target.clone(),
        affected_rows: Some(affected_rows),
        rollback_sql: None,
        details_json: Some(serde_json::json!({ "rollback_of": original.id }).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/tabs-parity.json");
    const UTC: OffsetAt<'static> = &|_| 0;

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("fixture")
    }

    fn text(value: &Value) -> String {
        value.as_str().unwrap_or("").to_string()
    }

    fn entry_from(value: &Value) -> HistoryEntry {
        let field = |name: &str| text(&value[name]);
        HistoryEntry {
            id: field("id"),
            connection_id: field("connection_id"),
            connection_name: field("connection_name"),
            database: field("database"),
            sql: field("sql"),
            executed_at: field("executed_at"),
            execution_time_ms: value["execution_time_ms"].as_u64().unwrap_or(0).into(),
            success: value["success"].as_bool().unwrap_or(true),
            error: value["error"].as_str().map(str::to_string),
            activity_kind: value["activity_kind"].as_str().unwrap_or("query").to_string(),
            operation: field("operation"),
            target: field("target"),
            affected_rows: value["affected_rows"].as_i64(),
            rollback_sql: value["rollback_sql"].as_str().map(str::to_string),
            details_json: None,
        }
    }

    fn english(key: &str, args: &[(&str, &str)]) -> String {
        static TABLE: OnceLock<crate::i18n::I18n> = OnceLock::new();
        TABLE.get_or_init(|| crate::i18n::I18n::new(crate::i18n::Locale::En)).translate(key, args)
    }

    fn sample() -> HistoryEntry {
        HistoryEntry {
            id: "h1".into(),
            connection_id: "c1".into(),
            connection_name: "Conn".into(),
            database: "app".into(),
            sql: "select  *\n from t".into(),
            executed_at: "2026-11-07T08:09:10.123Z".into(),
            execution_time_ms: 12,
            success: true,
            error: None,
            activity_kind: "query".into(),
            operation: String::new(),
            target: String::new(),
            affected_rows: None,
            rollback_sql: None,
            details_json: None,
        }
    }

    #[test]
    fn activity_kind_matches_vue() {
        let fixture = fixture();
        let kinds = &fixture["historyActivityKind"];
        for case in kinds["classify"].as_array().unwrap() {
            assert_eq!(
                classify_sql_activity_kind(case["sql"].as_str().unwrap()),
                case["kind"].as_str().unwrap(),
                "{case}"
            );
        }
        for case in kinds["resolve"].as_array().unwrap() {
            let mut entry = entry_from(&case["entry"]);
            entry.activity_kind = case["entry"]["activity_kind"].as_str().unwrap_or("query").to_string();
            assert_eq!(activity_kind(&entry), case["kind"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn can_rollback_matches_vue() {
        let fixture = fixture();
        for case in fixture["canRollbackHistoryEntry"].as_array().unwrap() {
            let entry = entry_from(&case["entry"]);
            assert_eq!(can_rollback(&entry), case["canRollback"].as_bool().unwrap(), "{case}");
        }
    }

    #[test]
    fn scope_selection_matches_vue() {
        let fixture = fixture();
        let filter = |value: &Value| HistoryConnectionFilter {
            connection_id: text(&value["connection_id"]),
            connection_name: text(&value["connection_name"]),
        };
        for case in fixture["historySearch"].as_array().unwrap() {
            let databases: Vec<HistoryDatabaseFilter> = case["databases"]
                .as_array()
                .unwrap()
                .iter()
                .map(|database| HistoryDatabaseFilter {
                    connection_id: text(&database["connection_id"]),
                    connection_name: text(&database["connection_name"]),
                    database: text(&database["database"]),
                })
                .collect();
            assert_eq!(
                connection_has_selected_database(&filter(&case["connection"]), &databases),
                case["selected"].as_bool().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn time_range_matches_vue() {
        let fixture = fixture();
        let range_of =
            |value: &Value| DateRange { start_date: text(&value["startDate"]), end_date: text(&value["endDate"]) };
        let ranges = &fixture["historyTimeRange"];
        assert_eq!(ranges["timezone"], "UTC");
        for case in ranges["hasRange"].as_array().unwrap() {
            assert_eq!(time::has_range(&range_of(&case["range"])), case["has"].as_bool().unwrap(), "{case}");
        }
        for case in ranges["valid"].as_array().unwrap() {
            assert_eq!(time::is_valid(&range_of(&case["range"]), UTC), case["valid"].as_bool().unwrap(), "{case}");
        }
        for case in ranges["matches"].as_array().unwrap() {
            assert_eq!(
                time::entry_matches(case["executedAt"].as_str().unwrap(), &range_of(&case["range"]), UTC),
                case["matches"].as_bool().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn restore_target_matches_vue() {
        let fixture = fixture();
        let configs: std::collections::HashMap<String, ConnectionConfig> = fixture["historyRestoreTarget"]
            ["connections"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(id, fields)| {
                let mut base = serde_json::json!({
                    "id": id, "name": id, "db_type": "mysql", "host": "h", "port": 1, "username": "u", "password": ""
                });
                for (key, value) in fields.as_object().unwrap() {
                    base[key] = value.clone();
                }
                (id.clone(), serde_json::from_value(base).expect("config"))
            })
            .collect();
        let config_of = |id: &str| configs.get(id).cloned();
        for case in fixture["historyRestoreTarget"]["cases"].as_array().unwrap() {
            let entry = entry_from(&case["entry"]);
            let active = case["activeTab"].as_object().map(|tab| QueryTarget {
                connection_id: text(&tab["connectionId"]),
                database: text(&tab["database"]),
                schema: tab["schema"].as_str().map(str::to_string),
                catalog: None,
            });
            let first = case["firstConnectionId"].as_str();
            let got = restore_target(&entry, active.as_ref(), first, &config_of);
            let want = case["target"].as_object().map(|target| {
                (
                    text(&target["connectionId"]),
                    text(&target["database"]),
                    target.get("schema").and_then(Value::as_str).map(str::to_string),
                )
            });
            assert_eq!(
                got.map(|target| (target.connection_id, target.database, target.schema)),
                want,
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn search_request_follows_build_history_search_request() {
        let mut filters = HistoryFilters { text: "users".into(), ..HistoryFilters::default() };
        let request = search_request(&filters, None, UTC);
        assert_eq!((request.activity_kind.clone(), request.success, request.limit), (None, None, 100));
        assert_eq!(request.search_text, "users");
        filters.chip = KindChip::Failed;
        let request = search_request(&filters, None, UTC);
        assert_eq!((request.activity_kind.clone(), request.success), (None, Some(false)));
        filters.chip = KindChip::DataChange;
        let request = search_request(&filters, None, UTC);
        assert_eq!((request.activity_kind.as_deref(), request.success), (Some("data_change"), None));
        filters.range = DateRange { start_date: "2026-11-01".into(), end_date: "2026-11-07".into() };
        let request = search_request(&filters, Some(HistoryCursor { executed_at: "x".into(), id: "y".into() }), UTC);
        assert_eq!(request.started_at.as_deref(), Some("2026-11-01T00:00:00.000Z"));
        assert_eq!(request.ended_at.as_deref(), Some("2026-11-07T23:59:59.999Z"));
        assert_eq!(request.cursor.map(|cursor| cursor.id), Some("y".to_string()));
    }

    #[test]
    fn scope_toggles_follow_the_panel() {
        let conn = HistoryConnectionFilter { connection_id: "c1".into(), connection_name: "A".into() };
        let db =
            HistoryDatabaseFilter { connection_id: "c1".into(), connection_name: "A".into(), database: "app".into() };
        let mut filters = HistoryFilters::default();
        filters.toggle_connection(&conn);
        assert!(filters.is_connection_selected(&conn) && !filters.is_connection_narrowed(&conn));
        // A database narrows the connection; toggling the connection then drops the databases only.
        filters.toggle_database(&db);
        assert!(filters.is_connection_narrowed(&conn) && filters.is_database_selected(&db));
        assert_eq!(filters.whole_connection_count(), 0);
        filters.toggle_connection(&conn);
        assert!(filters.databases.is_empty() && filters.is_connection_selected(&conn));
        // The last database off takes its connection with it.
        filters.toggle_database(&db);
        filters.toggle_database(&db);
        assert!(!filters.has_scope());
        // Selecting a database selects its connection.
        filters.toggle_database(&db);
        assert!(filters.is_connection_selected(&conn));
        filters.reset_scope();
        assert!(!filters.has_scope());
    }

    #[test]
    fn current_scope_and_visible_options() {
        let options = vec![
            HistoryConnectionOption {
                connection_id: "c1".into(),
                connection_name: "Alpha".into(),
                databases: vec!["app".into(), "log".into()],
            },
            HistoryConnectionOption {
                connection_id: "c2".into(),
                connection_name: "Beta".into(),
                databases: vec!["app".into()],
            },
        ];
        let mut filters = HistoryFilters::default();
        assert!(!filters.select_current_scope(&options, Some("zz"), None));
        assert!(filters.select_current_scope(&options, Some("c1"), Some("log")));
        assert_eq!(filters.connections.len(), 1);
        assert_eq!(filters.databases.iter().map(|d| d.database.as_str()).collect::<Vec<_>>(), ["log"]);
        assert!(filters.select_current_scope(&options, Some("c2"), Some("nope")));
        assert!(filters.databases.is_empty());
        assert_eq!(visible_connection_options(&options, "LOG").len(), 1);
        assert_eq!(visible_connection_options(&options, "beta")[0].connection_id, "c2");
        let none_selected = visible_database_options(&options, &[], "");
        assert_eq!(none_selected.len(), 3);
        let selected = vec![HistoryConnectionFilter { connection_id: "c2".into(), connection_name: "Beta".into() }];
        assert_eq!(visible_database_options(&options, &selected, "").len(), 1);
        assert_eq!(visible_database_options(&options, &[], "alpha").len(), 2);
    }

    #[test]
    fn row_layout_texts() {
        let entry = sample();
        let row = row_view(&entry, &english, UTC);
        assert_eq!(row.kind_short, "SQL");
        assert_eq!(row.title, "select * from t");
        assert_eq!(row.time, "11-07 08:09");
        assert_eq!(row.sql_line, "select * from t");
        assert_eq!(row.meta, "Conn / app");
        assert_eq!((row.elapsed.as_str(), row.failed), ("12ms", false));

        let failed = HistoryEntry { success: false, error: Some("boom".into()), database: String::new(), ..sample() };
        let row = row_view(&failed, &english, UTC);
        assert_eq!((row.elapsed.as_str(), row.failed, row.meta.as_str()), ("Failed", true, "Conn"));

        let long = HistoryEntry { sql: "x".repeat(130), ..sample() };
        assert_eq!(truncate_sql(&long.sql), format!("{}...", "x".repeat(120)));
        let ddl = HistoryEntry {
            activity_kind: "schema_change".into(),
            operation: "CREATE".into(),
            target: "users".into(),
            sql: String::new(),
            ..sample()
        };
        let row = row_view(&ddl, &english, UTC);
        assert_eq!((row.kind_short.as_str(), row.title.as_str(), row.sql_line.as_str()), ("DDL", "users", "users"));
    }

    #[test]
    fn details_rows_follow_vue() {
        let entry = HistoryEntry {
            error: Some("boom".into()),
            success: false,
            rollback_sql: Some("delete from t".into()),
            ..sample()
        };
        let rows = details_rows(&entry, &english, UTC);
        let labels: Vec<&str> = rows.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Type",
                "Operation",
                "Connection",
                "Database",
                "Target",
                "Time",
                "Duration",
                "Affected rows",
                "Rollback",
                "Status",
                "Error"
            ]
        );
        let value = |label: &str| rows.iter().find(|(l, _)| l == label).map(|(_, v)| v.clone()).unwrap();
        assert_eq!(value("Operation"), "-");
        assert_eq!(value("Time"), "11/7/2026, 8:09:10 AM");
        assert_eq!(value("Duration"), "12ms");
        assert_eq!(value("Affected rows"), "-");
        assert_eq!(value("Status"), "Failed");
        assert_eq!(value("Error"), "boom");
    }

    #[test]
    fn menu_entries_and_rollback_condition() {
        let plain = history_menu(&sample(), &english);
        let labels: Vec<&str> = plain.iter().map(|item| item.label.as_ref()).collect();
        assert_eq!(labels, ["View details", "Restore to editor", "Analyze with AI", "Copy SQL", "Delete"]);
        assert!(plain[2].disabled && plain[2].icon == Some(IconName::Sparkles));
        assert!(plain.last().unwrap().destructive);
        let with_rollback = history_menu(&HistoryEntry { rollback_sql: Some("x".into()), ..sample() }, &english);
        assert_eq!(with_rollback.len(), 6);
        assert_eq!(with_rollback[4].action, Some(HistoryAction::Rollback));
    }

    fn result(ids: &[&str], next: Option<&str>, total: usize) -> HistorySearchResult {
        HistorySearchResult {
            entries: ids.iter().map(|id| HistoryEntry { id: (*id).into(), ..sample() }).collect(),
            next_cursor: next.map(|id| HistoryCursor { executed_at: "t".into(), id: id.into() }),
            total,
        }
    }

    #[test]
    fn store_ignores_stale_answers_and_dedups_appends() {
        let mut store = HistoryStore::default();
        let first = store.begin_search(default_search(), false).unwrap();
        let second = store.begin_search(default_search(), false).unwrap();
        // The older answer is dropped; the newer one applies.
        assert!(!store.finish_search(&first, Ok(result(&["old"], None, 1))));
        assert!(store.loading);
        assert!(store.finish_search(&second, Ok(result(&["a", "b"], Some("b"), 5))));
        assert!(!store.loading);
        assert_eq!((store.entries.len(), store.total), (2, 5));

        let more = store.begin_search(store.load_more_request().unwrap(), true).unwrap();
        assert_eq!(more.request.cursor.as_ref().map(|cursor| cursor.id.as_str()), Some("b"));
        assert!(store.loading_more && store.load_more_request().is_none());
        assert!(store.finish_search(&more, Ok(result(&["b", "c"], None, 5))));
        assert_eq!(store.entries.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert!(store.next_cursor.is_none());

        // An error shows when nothing newer ran.
        let failing = store.begin_search(default_search(), false).unwrap();
        assert!(store.finish_search(&failing, Err("db is locked".into())));
        assert_eq!(store.error, "db is locked");
    }

    #[test]
    fn store_destructive_mutations_invalidate_searches() {
        let mut store = HistoryStore::default();
        let ticket = store.begin_search(default_search(), false).unwrap();
        store.begin_destructive();
        assert!(!store.finish_search(&ticket, Ok(result(&["a"], None, 1))));
        store.end_destructive();
        assert!(store.entries.is_empty());

        let ticket = store.begin_search(default_search(), false).unwrap();
        assert!(store.finish_search(&ticket, Ok(result(&["a", "b"], None, 2))));
        store.remove_local("a");
        assert_eq!((store.entries.len(), store.total), (1, 1));
        store.remove_local("missing");
        assert_eq!(store.total, 1);
        store.connection_options.push(HistoryConnectionOption {
            connection_id: "c1".into(),
            connection_name: "A".into(),
            databases: vec![],
        });
        assert!(store.can_clear());
        store.clear_local();
        assert!(!store.can_clear() && store.entries.is_empty());
    }

    #[test]
    fn store_requeries_only_while_the_panel_is_open() {
        let mut store = HistoryStore::default();
        let entry = sample();
        assert!(store.after_add(&entry).is_none());
        assert_eq!(store.connection_options.len(), 1);
        store.set_panel_active(true);
        let mut filters = HistoryFilters { text: "x".into(), ..HistoryFilters::default() };
        filters.chip = KindChip::Query;
        store.begin_search(search_request(&filters, None, UTC), false);
        let again = store.after_add(&HistoryEntry { database: "other".into(), ..sample() }).expect("requery");
        assert_eq!(again.search_text, "x");
        assert_eq!(store.connection_options[0].databases, ["app", "other"]);
        let serial = store.begin_options();
        store.set_panel_active(false);
        assert!(!store.finish_options(serial, vec![]));
    }

    #[test]
    fn rollback_row_records_rollback_of() {
        let original = HistoryEntry { rollback_sql: Some("delete from t".into()), target: "t".into(), ..sample() };
        let row = rollback_entry(&original, 5, 3);
        assert_eq!(
            (row.operation.as_str(), row.activity_kind.as_str(), row.sql.as_str()),
            ("ROLLBACK", "data_change", "delete from t")
        );
        assert_eq!((row.success, row.affected_rows, row.target.as_str()), (true, Some(3), "t"));
        assert_eq!(row.details_json.as_deref(), Some(r#"{"rollback_of":"h1"}"#));
        assert_ne!(row.id, original.id);
    }
}
