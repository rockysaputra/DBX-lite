//! Query execution rules that do not depend on the UI, mirrored from the Vue app and replayed
//! against `tests/fixtures/query-parity.json` (`tests/query_parity.rs`):
//!
//! - statement ranges and execution candidates: `lib/sql/sqlStatementRanges.ts` (ported in
//!   `ranges.rs`), `lib/sql/sqlExecutionTarget.ts:45-62`;
//! - the toolbar resolution: `QueryEditor.vue:983-1023` (`requestExecuteFromView`) without the
//!   picker, with `useSqlExecution.ts:193-206` for the executed text and its source offset;
//! - `useSqlExecution.ts:93-113` (`isDangerousSql`, `primarySqlOperation`), `:816-827`
//!   (`requiresDatabaseSelection`);
//! - `lib/history/historyActivityKind.ts:27`, `lib/sql/sqlMetadataRefresh.ts`,
//!   `lib/sql/queryTimeout.ts`, `lib/dataGrid/queryResultRowLimit.ts`,
//!   `lib/dataGrid/paginationPageSize.ts`, `stores/queryStore.ts:230`,
//!   `lib/sql/queryResultSource.ts`, `lib/tabs/tabPresentation.ts:224`,
//!   `lib/database/readOnlyWriteAccess.ts:37-46` (risk and production safety live in
//!   `safety.rs`).
//!
//! Editor positions are byte offsets (the GPUI editor's unit). The Vue algorithms run on UTF-16
//! offsets; the conversion happens in [`Doc`] and nowhere else.

use std::ops::Range;
use std::sync::OnceLock;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use regex::{Captures, Regex};
use serde_json::Value;

use super::ranges::{self, Candidate, Kind, Raw};
pub use super::safety::{
    assess_production_sql, classify_sql_risk, production_context, ProductionAssessment, ProductionReason, RiskLevel,
    SqlRiskAssessment,
};
use crate::connections::rules as connection_rules;
use crate::sidebar::tables as sidebar_tables;

pub use super::ranges::{is_js_ws, parse_es_rest_request_target, strip_leading_es_comments};

fn db_name(db: Option<DatabaseType>) -> Option<&'static str> {
    db.map(DatabaseType::as_str)
}

// ---------------------------------------------------------------------------------------------
// Offsets
// ---------------------------------------------------------------------------------------------

/// A document as UTF-16 code units (Vue's offsets) with the byte offset of each unit.
pub struct Doc {
    units: Vec<u16>,
    /// `byte_at[unit]`, one entry past the end for the length. The low half of a surrogate pair
    /// maps to the start of its character.
    byte_at: Vec<usize>,
}

impl Doc {
    pub fn new(text: &str) -> Self {
        let mut units = Vec::with_capacity(text.len());
        let mut byte_at = Vec::with_capacity(text.len() + 1);
        for (byte, ch) in text.char_indices() {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                units.push(*unit);
                byte_at.push(byte);
            }
        }
        byte_at.push(text.len());
        Self { units, byte_at }
    }

    pub fn units(&self) -> &[u16] {
        &self.units
    }

    /// UTF-16 offset to byte offset.
    pub fn byte(&self, unit: usize) -> usize {
        self.byte_at[unit.min(self.units.len())]
    }

    /// Byte offset to UTF-16 offset (a byte inside a character rounds up to the next boundary).
    pub fn unit(&self, byte: usize) -> usize {
        self.byte_at.partition_point(|&b| b < byte).min(self.units.len())
    }

    fn text(&self, from: usize, to: usize) -> String {
        String::from_utf16_lossy(&self.units[from.min(self.units.len())..to.min(self.units.len())])
    }
}

// ---------------------------------------------------------------------------------------------
// Statement ranges and execution candidates
// ---------------------------------------------------------------------------------------------

/// Byte offsets into the editor text (the GPUI editor's unit). Conversion to the UTF-16 offsets
/// dbx-core and Vue use happens inside this module only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementRange {
    pub sql: String,
    pub from: usize,
    pub to: usize,
    pub hit_from: usize,
}

/// `splitSqlStatementRanges(sql, databaseType)`.
pub fn statement_ranges(sql: &str, db: Option<DatabaseType>) -> Vec<StatementRange> {
    let doc = Doc::new(sql);
    ranges::split_sql_statement_ranges(doc.units(), db_name(db))
        .into_iter()
        .map(|Raw { hit_from, from, to }| StatementRange {
            sql: doc.text(from, to),
            from: doc.byte(from),
            to: doc.byte(to),
            hit_from: doc.byte(hit_from),
        })
        .collect()
}

/// `executableStatementRanges(sql, databaseType)` for SQL dialects: the split statements, each
/// split again at its soft statement starts.
pub fn executable_statement_ranges(sql: &str, db: Option<DatabaseType>) -> Vec<StatementRange> {
    let doc = Doc::new(sql);
    let units = doc.units();
    let name = db_name(db);
    ranges::split_sql_statement_ranges(units, name)
        .into_iter()
        .flat_map(|raw| ranges::split_statement_at_soft_starts(units, raw, name))
        .map(|Raw { hit_from, from, to }| StatementRange {
            sql: doc.text(from, to),
            from: doc.byte(from),
            to: doc.byte(to),
            hit_from: doc.byte(hit_from),
        })
        .collect()
}

/// `hasMultipleExecutionTargets`.
pub fn has_multiple_execution_targets(sql: &str, db: Option<DatabaseType>) -> bool {
    ranges::has_multiple_execution_targets(Doc::new(sql).units(), db_name(db))
}

/// `supportsExecutionTargetPicker`.
pub fn supports_execution_target_picker(db: Option<DatabaseType>) -> bool {
    ranges::supports_execution_target_picker(db_name(db))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    Cursor,
    All,
}

impl From<Kind> for CandidateKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Cursor => CandidateKind::Cursor,
            Kind::All => CandidateKind::All,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionCandidate {
    pub kind: CandidateKind,
    pub supported: Vec<CandidateKind>,
    /// The picker label key suffix (`currentStatement`, `allStatements`, `currentCommand`, `allCommands`).
    pub label: &'static str,
    pub sql: String,
    pub from: usize,
    pub to: usize,
}

fn candidate_from(doc: &Doc, candidate: Candidate) -> ExecutionCandidate {
    ExecutionCandidate {
        kind: candidate.kind.into(),
        supported: candidate.supported.into_iter().map(CandidateKind::from).collect(),
        label: candidate.label,
        sql: doc.text(candidate.from, candidate.to),
        from: doc.byte(candidate.from),
        to: doc.byte(candidate.to),
    }
}

/// `buildExecutionCandidates(sql, cursor, databaseType)`; `cursor` is a byte offset.
pub fn execution_candidates(sql: &str, cursor: usize, db: Option<DatabaseType>) -> Vec<ExecutionCandidate> {
    let doc = Doc::new(sql);
    ranges::build_execution_candidates(doc.units(), doc.unit(cursor), db_name(db))
        .into_iter()
        .map(|c| candidate_from(&doc, c))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecuteMode {
    All,
    Current,
}

/// `executionCandidateForMode`.
pub fn execution_candidate_for_mode(
    candidates: &[ExecutionCandidate],
    mode: ExecuteMode,
    execute_all_on_blank_line: bool,
) -> Option<&ExecutionCandidate> {
    let target = if mode == ExecuteMode::Current { CandidateKind::Cursor } else { CandidateKind::All };
    let found = candidates.iter().find(|c| c.supported.contains(&target));
    if found.is_some() || mode != ExecuteMode::Current || !execute_all_on_blank_line {
        return found;
    }
    candidates.iter().find(|c| c.supported.contains(&CandidateKind::All))
}

/// What the toolbar Run does for the current editor state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Execute `sql`; `source_offset` is the byte offset of its first character in the editor
    /// (set when a selection or candidate range supplied it).
    Run { sql: String, source_offset: Option<usize> },
    /// Show the `editor.noExecutableStatementAtCursor` toast (3000 ms).
    NoStatementAtCursor,
    /// Nothing runs and no toast shows (mode `all` with no candidate).
    Empty,
}

/// `str.trim()` with JS white space.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|ch: char| (ch as u32) <= 0xFFFF && is_js_ws(ch as u32 as u16))
}

/// `resolveExecutableSql` plus `useSqlExecution.ts:206`: the trimmed selection (and the offset of
/// its first non-blank character), else the whole document.
fn run_from_selection(full: &str, selected: &str, selection_from: usize) -> Resolution {
    let trimmed = js_trim(selected);
    if trimmed.is_empty() {
        return Resolution::Run { sql: full.to_string(), source_offset: None };
    }
    let leading = selected.len()
        - selected.trim_start_matches(|ch: char| (ch as u32) <= 0xFFFF && is_js_ws(ch as u32 as u16)).len();
    Resolution::Run { sql: trimmed.to_string(), source_offset: Some(selection_from + leading) }
}

/// `requestExecuteFromView` (QE:983-1023) without the picker: the selection wins; otherwise the
/// configured mode and `executeAllOnBlankLine` pick the candidate. `cursor` and `selection` are
/// byte offsets.
pub fn resolve_execution(
    text: &str,
    selection: Range<usize>,
    cursor: usize,
    mode: ExecuteMode,
    execute_all_on_blank_line: bool,
    db: Option<DatabaseType>,
) -> Resolution {
    let selected = text.get(selection.clone()).unwrap_or("");
    if !selection.is_empty() || !supports_execution_target_picker(db) {
        return run_from_selection(text, selected, selection.start);
    }
    let candidates = execution_candidates(text, cursor, db);
    if candidates.is_empty() {
        return if mode == ExecuteMode::Current { Resolution::NoStatementAtCursor } else { Resolution::Empty };
    }
    match execution_candidate_for_mode(&candidates, mode, execute_all_on_blank_line) {
        None => Resolution::NoStatementAtCursor,
        Some(candidate) => run_from_selection(text, &candidate.sql, candidate.from),
    }
}

// ---------------------------------------------------------------------------------------------
// Comments, danger, operation, activity
// ---------------------------------------------------------------------------------------------

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).unwrap_or_else(|error| panic!("regex {pattern}: {error}")))
}

/// `stripSqlComments`: block comments, then `--` and `#` line comments, each replaced by a space.
pub fn strip_sql_comments(sql: &str) -> String {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    static DASH: OnceLock<Regex> = OnceLock::new();
    static HASH: OnceLock<Regex> = OnceLock::new();
    let step = re(&BLOCK, r"/\*(?s:.*?)\*/").replace_all(sql, " ");
    let step = re(&DASH, r"--[^\n\r\u{2028}\u{2029}]*").replace_all(&step, " ");
    re(&HASH, r"#[^\n\r\u{2028}\u{2029}]*").replace_all(&step, " ").into_owned()
}

fn danger_re() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(&CELL, r"(?i)^\s*(?:DROP|DELETE|TRUNCATE|ALTER|UPDATE|MERGE|REPLACE)(?-u:\b)")
}

fn es_request_dangerous(method: &str, path: &str) -> bool {
    static TRANSIENT: OnceLock<Vec<Regex>> = OnceLock::new();
    static DESTRUCTIVE: OnceLock<Vec<Regex>> = OnceLock::new();
    let transient = TRANSIENT.get_or_init(|| {
        [r"(?i)^/_search/scroll/?$", r"(?i)^/_pit/?$", r"(?i)^/_async_search/[^/?]+/?$"]
            .iter()
            .map(|p| Regex::new(p).unwrap())
            .collect()
    });
    let destructive = DESTRUCTIVE.get_or_init(|| {
        [
            r"(?i)(?:^|/)_(?:delete_by_query|update_by_query|bulk)(?:/|$)",
            r"(?i)^/_reindex(?:/|$)",
            r"(?i)^/_aliases(?:/|$)",
            r"(?i)/_restore(?:/|$)",
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    });
    let pathname = pathname_of(path);
    match method {
        "DELETE" => !transient.iter().any(|p| p.is_match(&pathname)),
        "PUT" | "PATCH" => true,
        "POST" => destructive.iter().any(|p| p.is_match(&pathname)),
        _ => false,
    }
}

fn pathname_of(path: &str) -> String {
    let before_query = path.split('?').next().unwrap_or("");
    let trimmed = before_query.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn meilisearch_request_dangerous(method: &str, path: &str) -> bool {
    if method == "GET" || method == "HEAD" {
        return false;
    }
    if method == "DELETE" || method == "PUT" || method == "PATCH" {
        return true;
    }
    static SAFE: OnceLock<Regex> = OnceLock::new();
    let pathname = pathname_of(path);
    !(pathname == "/multi-search"
        || re(&SAFE, r"(?i)(?:/search|/facet-search|/similar|/documents/fetch)$").is_match(&pathname))
}

/// `isDangerousSql`.
pub fn is_dangerous_sql(sql: &str, db: Option<DatabaseType>) -> bool {
    let name = db_name(db);
    if matches!(name, Some("elasticsearch" | "easysearch" | "meilisearch")) {
        let requests: Vec<(String, String)> = statement_ranges(sql, db)
            .iter()
            .filter_map(|statement| parse_es_rest_request_target(&statement.sql))
            .collect();
        if !requests.is_empty() {
            return requests.iter().any(|(method, path)| {
                if name == Some("meilisearch") {
                    meilisearch_request_dangerous(method, path)
                } else {
                    es_request_dangerous(method, path)
                }
            });
        }
    }
    strip_sql_comments(sql).split(';').any(|statement| danger_re().is_match(statement))
}

/// `primarySqlOperation`.
pub fn primary_sql_operation(sql: &str) -> String {
    let cleaned = strip_sql_comments(sql);
    let statement = cleaned.split(';').map(js_trim).find(|part| !part.is_empty());
    let word: String = statement.map(|s| s.chars().take_while(char::is_ascii_alphabetic).collect()).unwrap_or_default();
    if word.is_empty() {
        "SQL".to_string()
    } else {
        word.to_uppercase()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    Query,
    DataChange,
    SchemaChange,
}

impl ActivityKind {
    /// The serde form (`query`, `data_change`, `schema_change`).
    pub fn as_str(self) -> &'static str {
        match self {
            ActivityKind::Query => "query",
            ActivityKind::DataChange => "data_change",
            ActivityKind::SchemaChange => "schema_change",
        }
    }
}

/// `classifySqlActivityKind`.
pub fn classify_sql_activity_kind(sql: &str) -> ActivityKind {
    static SCHEMA: OnceLock<Regex> = OnceLock::new();
    static WRITE: OnceLock<Regex> = OnceLock::new();
    let cleaned = strip_sql_comments(sql);
    let statements: Vec<&str> = cleaned.split(';').map(js_trim).filter(|s| !s.is_empty()).collect();
    if statements.iter().any(|s| re(&SCHEMA, r"(?i)^\s*(?:CREATE|ALTER|DROP|RENAME)(?-u:\b)").is_match(s)) {
        return ActivityKind::SchemaChange;
    }
    if statements
        .iter()
        .any(|s| re(&WRITE, r"(?i)^\s*(?:INSERT|UPDATE|DELETE|MERGE|REPLACE|TRUNCATE)(?-u:\b)").is_match(s))
    {
        return ActivityKind::DataChange;
    }
    ActivityKind::Query
}

// ---------------------------------------------------------------------------------------------
// Metadata refresh
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataRefresh {
    None,
    Connection,
    Database { schema: Option<String> },
}

struct RefreshPatterns {
    database_ddl: Regex,
    schema_ddl: Regex,
    object_ddl: Regex,
    explicit_temp: Regex,
    sqlserver_temp: Regex,
    object_name: Regex,
    index_table: Regex,
    temp_token: Regex,
}

fn refresh_patterns() -> &'static RefreshPatterns {
    static CELL: OnceLock<RefreshPatterns> = OnceLock::new();
    CELL.get_or_init(|| {
        const ID: &str = r#"(?:"[^"]+"|`[^`]+`|\[[^\]]+\]|[A-Za-z_][A-Za-z0-9_$]*)"#;
        let qualified = format!(r"({ID}\s*\.\s*{ID})");
        let re = |p: &str| Regex::new(&format!("(?i){p}")).expect("valid refresh regex");
        RefreshPatterns {
            database_ddl: re(r"\b(?:CREATE|DROP)\s+DATABASE\b"),
            schema_ddl: re(r"\b(?:CREATE|DROP)\s+SCHEMA\b"),
            object_ddl: re(
                r"\b(?:CREATE|ALTER|DROP|RENAME)\s+(?:OR\s+REPLACE\s+)?(?:(?:(?:GLOBAL|LOCAL)\s+)?TEMP(?:ORARY)?\s+)?(?:MATERIALIZED\s+)?(?:TABLE|VIEW|INDEX|SEQUENCE|PROCEDURE|FUNCTION|TRIGGER|TYPE)\b",
            ),
            explicit_temp: re(r"\b(?:CREATE|ALTER|DROP|RENAME)\s+(?:OR\s+REPLACE\s+)?(?:(?:GLOBAL|LOCAL)\s+)?TEMP(?:ORARY)?\s+(?:TABLE|VIEW|INDEX)\b"),
            sqlserver_temp: re(
                r"\b(?:CREATE|ALTER|DROP)\s+TABLE\s+(?:IF\s+(?:NOT\s+)?EXISTS\s+)?(?:\[##?[^\]]+\]|##?[A-Za-z_][A-Za-z0-9_$#]*)",
            ),
            object_name: re(&format!(
                r"\b(?:CREATE|ALTER|DROP|RENAME)\s+(?:OR\s+REPLACE\s+)?(?:(?:(?:GLOBAL|LOCAL)\s+)?TEMP(?:ORARY)?\s+)?(?:MATERIALIZED\s+)?(?:TABLE|VIEW|SEQUENCE|PROCEDURE|FUNCTION|TRIGGER|TYPE)\s+(?:IF\s+(?:NOT\s+)?EXISTS\s+)?{qualified}"
            )),
            index_table: re(&format!(
                r"\bCREATE\s+(?:UNIQUE\s+)?INDEX\s+(?:IF\s+NOT\s+EXISTS\s+)?{ID}\s+ON\s+{qualified}"
            )),
            temp_token: re(r"(\b(?:CREATE|ALTER|DROP)\s+TABLE\s+(?:IF\s+(?:NOT\s+)?EXISTS\s+)?)(\[?)(##?)([A-Za-z_][A-Za-z0-9_$#]*)(\]?)"),
        }
    })
}

const TEMP_HASH_PLACEHOLDER: &str = "\u{0}dbx-temp-hash\u{0}";

fn strip_metadata_comments(sql: &str) -> String {
    let p = refresh_patterns();
    let protected = p.temp_token.replace_all(sql, |c: &Captures| {
        format!("{}{}{}{}{}", &c[1], &c[2], c[3].replace('#', TEMP_HASH_PLACEHOLDER), &c[4], &c[5])
    });
    strip_sql_comments(&protected).replace(TEMP_HASH_PLACEHOLDER, "#")
}

fn unquote_identifier(identifier: &str) -> String {
    let trimmed = js_trim(identifier);
    let chars: Vec<char> = trimmed.chars().collect();
    let wrapped = chars.len() >= 2
        && ((chars[0] == '"' && chars[chars.len() - 1] == '"')
            || (chars[0] == '`' && chars[chars.len() - 1] == '`')
            || (chars[0] == '[' && chars[chars.len() - 1] == ']'));
    if wrapped {
        chars[1..chars.len() - 1].iter().collect()
    } else {
        trimmed.to_string()
    }
}

fn schema_from_object_ddl(statement: &str) -> Option<String> {
    let p = refresh_patterns();
    let qualified = p.index_table.captures(statement).or_else(|| p.object_name.captures(statement))?;
    let name = qualified.get(1)?.as_str();
    let schema = js_trim(name.split('.').next().unwrap_or(""));
    (!schema.is_empty()).then(|| unquote_identifier(schema))
}

/// `sqlMetadataRefreshTarget(sql, activeSchema)`.
pub fn sql_metadata_refresh_target(sql: &str, active_schema: Option<&str>) -> MetadataRefresh {
    let p = refresh_patterns();
    let stripped = strip_metadata_comments(sql);
    let statements: Vec<&str> = stripped.split(';').map(js_trim).filter(|s| !s.is_empty()).collect();
    if statements.iter().any(|s| p.database_ddl.is_match(s)) {
        return MetadataRefresh::Connection;
    }
    let mut targets: Vec<String> = Vec::new();
    let mut has_database_refresh = false;
    for statement in statements {
        if p.schema_ddl.is_match(statement) {
            has_database_refresh = true;
            continue;
        }
        if !p.object_ddl.is_match(statement) {
            continue;
        }
        if p.explicit_temp.is_match(statement) || p.sqlserver_temp.is_match(statement) {
            continue;
        }
        has_database_refresh = true;
        let schema =
            schema_from_object_ddl(statement).or_else(|| active_schema.filter(|s| !s.is_empty()).map(str::to_string));
        if let Some(schema) = schema {
            if !targets.contains(&schema) {
                targets.push(schema);
            }
        }
    }
    if !has_database_refresh {
        return MetadataRefresh::None;
    }
    MetadataRefresh::Database { schema: if targets.len() == 1 { targets.pop() } else { None } }
}

// ---------------------------------------------------------------------------------------------
// Database selection, timeouts, limits
// ---------------------------------------------------------------------------------------------

/// `supportsCreateDatabaseCharset(db_type, driver_profile)` (createDatabaseSql.ts:17).
fn supports_create_database_charset(db_type: &str, driver_profile: Option<&str>) -> bool {
    matches!(db_type, "mysql" | "doris" | "starrocks" | "goldendb")
        || driver_profile.is_some_and(|profile| {
            matches!(
                profile.to_lowercase().as_str(),
                "mysql" | "mariadb" | "tidb" | "oceanbase" | "doris" | "starrocks" | "custom_mysql"
            )
        })
}

/// `supportsConnectionLevelSqlExecution` (connectionLevelDatabaseBootstrap.ts:185).
pub(crate) fn supports_connection_level_sql_execution(config: &ConnectionConfig) -> bool {
    let profile = config.driver_profile.as_deref().filter(|p| !p.is_empty());
    supports_create_database_charset(config.db_type.as_str(), profile)
        || profile.is_some_and(|p| matches!(p.to_lowercase().as_str(), "selectdb" | "goldendb"))
}

/// `supportsConnectionScopedQueryExecution` (the connection-scoped targets of
/// sqlExecutionTargetRegistry.ts).
fn supports_connection_scoped_query_execution(db_type: &str) -> bool {
    matches!(
        db_type,
        "elasticsearch"
            | "easysearch"
            | "meilisearch"
            | "qdrant"
            | "milvus"
            | "weaviate"
            | "chromadb"
            | "etcd"
            | "zookeeper"
    )
}

/// `requiresDatabaseSelection` for a query tab. `database` is the tab's database: `None` is
/// Vue's `undefined` and `Some("")` its empty string, which differ for tree-schema types.
pub fn requires_database_selection(database: Option<&str>, config: &ConnectionConfig) -> bool {
    let db_type = connection_rules::effective_database_type(config);
    if database.is_some_and(|d| !d.is_empty()) {
        return false;
    }
    if database == Some("") && sidebar_tables::uses_tree_schema_mode(db_type) {
        return false;
    }
    if sidebar_tables::is_single_database(db_type) {
        return false;
    }
    if supports_connection_level_sql_execution(config) {
        return false;
    }
    !supports_connection_scoped_query_execution(db_type)
}

pub const DEFAULT_QUERY_TIMEOUT_SECS: u64 = connection_rules::DEFAULT_QUERY_TIMEOUT_SECS;

/// `queryTimeoutSecsForConnection` over raw JS numbers (`None` is NaN or undefined).
pub fn query_timeout_secs_from(connection_secs: Option<f64>, inherit: bool, global_secs: Option<f64>) -> u64 {
    if inherit {
        return match global_secs {
            Some(value) if value.is_finite() && value >= 0.0 => value as u64,
            _ => DEFAULT_QUERY_TIMEOUT_SECS,
        };
    }
    match connection_secs {
        Some(value) if value.is_finite() && value >= 0.0 => value as u64,
        _ => DEFAULT_QUERY_TIMEOUT_SECS,
    }
}

/// `queryTimeoutSecsForConnection(connection, globalSecs)` for a connection that does not inherit.
pub fn query_timeout_secs(config: &ConnectionConfig, global_secs: u64) -> u64 {
    query_timeout_secs_with_inherit(config, false, global_secs)
}

/// With the "Global" radio (`query_timeout_inherit`, which GPUI keeps outside `ConnectionConfig`).
pub fn query_timeout_secs_with_inherit(config: &ConnectionConfig, inherit: bool, global_secs: u64) -> u64 {
    query_timeout_secs_from(Some(config.query_timeout_secs as f64), inherit, Some(global_secs as f64))
}

/// First-word / `RETURNING` scan of `postgresQueryMayReturnRows` (`tokenizeSqlSemantic(statement,
/// "postgres")`, words at paren depth 0).
fn postgres_top_level_words(statement: &str) -> Vec<String> {
    let chars: Vec<char> = statement.chars().collect();
    let is_word_start = |ch: char| {
        ch.is_ascii_alphabetic() || matches!(ch, '_' | '@' | '$' | '#') || (ch.is_alphabetic() && !ch.is_ascii())
    };
    let is_word_part = |ch: char| {
        ch.is_ascii_alphanumeric() || matches!(ch, '_' | '@' | '$' | '#') || (ch.is_alphanumeric() && !ch.is_ascii())
    };
    let mut words = Vec::new();
    let mut depth = 0usize;
    let mut i = 0;
    let starts = |i: usize, needle: &str| needle.chars().enumerate().all(|(k, ch)| chars.get(i + k) == Some(&ch));
    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied().unwrap_or('\0');
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '-' && next == '-' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' && chars[i] != '\r' {
                i += 1;
            }
        } else if ch == '#' {
            i += 1;
        } else if ch == '/' && next == '*' {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i = (i + if i < chars.len() { 2 } else { 0 }).min(chars.len());
        } else if ch == '\'' || ch == '"' || ch == '`' {
            i += 1;
            while i < chars.len() {
                if chars[i] == ch {
                    if chars.get(i + 1) == Some(&ch) {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if ch == '[' {
            i += 1;
            while i < chars.len() {
                if chars[i] == ']' {
                    if chars.get(i + 1) == Some(&']') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
        } else if ch == '$' && {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            chars.get(j) == Some(&'$')
        } {
            let mut j = i + 1;
            while chars[j] != '$' {
                j += 1;
            }
            let marker: String = chars[i..=j].iter().collect();
            i = (j + 1..chars.len()).find(|&k| starts(k, &marker)).map_or(chars.len(), |k| k + marker.chars().count());
        } else if ch == ':' || ch == '?' {
            i += 1;
            while i < chars.len() && is_word_part(chars[i]) {
                i += 1;
            }
        } else if ch.is_ascii_digit() {
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
        } else if is_word_start(ch) {
            let start = i;
            i += 1;
            while i < chars.len() && is_word_part(chars[i]) && chars[i] != '#' {
                i += 1;
            }
            if depth == 0 {
                words.push(chars[start..i].iter().collect::<String>().to_lowercase());
            }
        } else if ch == '(' {
            depth += 1;
            i += 1;
        } else if ch == ')' {
            depth = depth.saturating_sub(1);
            i += 1;
        } else {
            i += 1;
        }
    }
    words
}

fn postgres_query_may_return_rows(sql: &str, db: Option<DatabaseType>) -> bool {
    statement_ranges(sql, db).iter().any(|statement| {
        let words = postgres_top_level_words(&statement.sql);
        let Some(first) = words.first() else { return false };
        if matches!(first.as_str(), "select" | "show" | "explain" | "table" | "with") {
            return true;
        }
        matches!(first.as_str(), "insert" | "update" | "delete" | "merge") && words.iter().any(|w| w == "returning")
    })
}

/// `frontendQueryTimeoutSecsForSql`.
pub fn frontend_timeout_secs(sql: &str, db: Option<DatabaseType>, secs: u64) -> u64 {
    if secs == 0 {
        return 0;
    }
    if db_name(db) == Some("postgres") && postgres_query_may_return_rows(sql, db) {
        return 0;
    }
    let base = (secs * 2).max(60);
    base * (statement_ranges(sql, db).len().max(1) as u64)
}

/// `frontendQueryTimeoutDelayMs`; `None` stands for `undefined`.
pub fn frontend_timeout_delay_ms(secs: f64) -> Option<u64> {
    let ms = secs * 1000.0;
    if !ms.is_finite() || ms <= 0.0 || ms > 2_147_483_647.0 {
        return None;
    }
    Some(ms as u64)
}

pub const DEFAULT_QUERY_RESULT_MAX_ROWS: usize = 100_000;
pub const MAX_QUERY_RESULT_MAX_ROWS: usize = 2_147_483_647;
pub const DEFAULT_RESULT_PAGE_SIZE: usize = 100;
pub const MIN_RESULT_PAGE_SIZE: usize = 1;
pub const MAX_RESULT_PAGE_SIZE: usize = 1_000_000;

/// JS `Number(value)` for a JSON value; `None` is NaN.
pub fn js_number(value: &Value) -> Option<f64> {
    match value {
        Value::Null => Some(0.0),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = js_trim(s);
            if t.is_empty() {
                return Some(0.0);
            }
            match t {
                "Infinity" | "+Infinity" => Some(f64::INFINITY),
                "-Infinity" => Some(f64::NEG_INFINITY),
                _ if t.chars().any(|c| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')) => {
                    // 0x / 0o / 0b literals are the only alphabetic forms `Number` accepts.
                    let lower = t.to_lowercase();
                    let radix = [("0x", 16), ("0o", 8), ("0b", 2)].into_iter().find(|(p, _)| lower.starts_with(p));
                    radix.and_then(|(p, r)| u64::from_str_radix(&lower[p.len()..], r).ok()).map(|n| n as f64)
                }
                _ => t.parse::<f64>().ok(),
            }
        }
        Value::Array(items) if items.is_empty() => Some(0.0),
        Value::Array(items) if items.len() == 1 => js_number(&items[0]),
        _ => None,
    }
}

/// `normalizeQueryResultMaxRows(value)` (fallback 100,000).
pub fn normalize_query_result_max_rows(value: &Value) -> usize {
    match js_number(value) {
        Some(parsed) if parsed.is_finite() => parsed.floor().clamp(1.0, MAX_QUERY_RESULT_MAX_ROWS as f64) as usize,
        _ => DEFAULT_QUERY_RESULT_MAX_ROWS,
    }
}

/// `effectiveQueryResultMaxRows(enabled, value)`: `enabled` is `enabled !== false`.
pub fn effective_max_rows(enabled: bool, value: &Value) -> Option<usize> {
    enabled.then(|| normalize_query_result_max_rows(value))
}

/// `normalizeResultPageSize(value)`: 100 by default, 1..=1,000,000.
pub fn normalize_page_size(value: &Value) -> usize {
    match js_number(value) {
        Some(parsed) if parsed.is_finite() => {
            let rounded = parsed.floor();
            if rounded < MIN_RESULT_PAGE_SIZE as f64 {
                DEFAULT_RESULT_PAGE_SIZE
            } else {
                rounded.min(MAX_RESULT_PAGE_SIZE as f64) as usize
            }
        }
        _ => DEFAULT_RESULT_PAGE_SIZE,
    }
}

/// Owner decision of 2026-11-18: the default of the `pageSize` and `tableOpenPageSize` *settings* is
/// 200, not Vue's 100. `DEFAULT_RESULT_PAGE_SIZE` and `normalize_page_size` stay Vue's (the parity
/// fixtures replay them); every read or default of those two settings goes through this layer.
pub const OWNER_DEFAULT_PAGE_SIZE: usize = 200;

/// `normalize_page_size` for the settings `pageSize` / `tableOpenPageSize`: the same rules, but a
/// missing, non-numeric or below-1 value falls back to `OWNER_DEFAULT_PAGE_SIZE`.
pub fn normalize_page_size_setting(value: &Value) -> usize {
    match js_number(value) {
        Some(parsed) if parsed.is_finite() && parsed.floor() >= MIN_RESULT_PAGE_SIZE as f64 => {
            parsed.floor().min(MAX_RESULT_PAGE_SIZE as f64) as usize
        }
        _ => OWNER_DEFAULT_PAGE_SIZE,
    }
}

/// `limitQueryPagination`: `(limit, offset)`.
pub fn limit_pagination(limit: usize, offset: usize, max_rows: Option<usize>) -> (usize, usize) {
    let Some(max_rows) = max_rows else { return (limit, offset) };
    let offset = if offset < max_rows || limit == 0 { offset } else { (max_rows.saturating_sub(1) / limit) * limit };
    let remaining = max_rows.saturating_sub(offset);
    (limit.min(remaining), offset)
}

/// `queryResultLimitReached`.
pub fn query_result_limit_reached(offset: Option<usize>, row_count: usize, max_rows: Option<usize>) -> bool {
    max_rows.is_some_and(|max| offset.unwrap_or(0) + row_count >= max)
}

/// `capQueryResultTotal`.
pub fn cap_query_result_total(total: usize, max_rows: Option<usize>) -> usize {
    max_rows.map_or(total, |max| total.min(max))
}

/// `exactTotalFromIncompletePage(result, pageLimit, pageOffset, useAgentResultSession)`.
pub fn exact_total_from_incomplete_page(
    rows: usize,
    truncated: bool,
    has_more: Option<bool>,
    use_agent_result_session: bool,
    limit: Option<usize>,
    offset: Option<usize>,
) -> Option<usize> {
    let limit = limit?;
    if rows >= limit || truncated {
        return None;
    }
    if use_agent_result_session && has_more != Some(false) {
        return None;
    }
    Some(offset.unwrap_or(0) + rows)
}

// ---------------------------------------------------------------------------------------------
// Result source, labels
// ---------------------------------------------------------------------------------------------

/// `queryResultNameFromPreamble`: the last `-- name: ...` line outside block comments.
pub fn result_name_from_preamble(preamble: &str) -> Option<String> {
    static BLOCK: OnceLock<Regex> = OnceLock::new();
    static NAME: OnceLock<Regex> = OnceLock::new();
    let without_blocks = re(&BLOCK, r"/\*(?s:.*?)\*/").replace_all(preamble, "");
    let name = re(&NAME, r"(?i)^\s*--\s*name\s*:\s*(.*)$");
    let mut result = None;
    for line in without_blocks.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(candidate) = name.captures(line).map(|c| js_trim(&c[1]).to_string()).filter(|c| !c.is_empty()) {
            result = Some(candidate);
        }
    }
    result
}

/// The `mutation_target` row source of the semantic model: the table named right after `UPDATE`,
/// `INSERT INTO`, `REPLACE INTO` or `DELETE FROM`, as `(qualifier, name)` with the qualifier being
/// the part just before the name. The reference analyzer only walks queries, so mutations are read here.
fn mutation_target(statement: &str) -> Option<(Option<String>, String)> {
    static TARGET: OnceLock<Regex> = OnceLock::new();
    static PART: OnceLock<Regex> = OnceLock::new();
    let part = r#"(?:"[^"]+"|`[^`]+`|\[[^\]]+\]|[^\s.,;()"`\[\]]+)"#;
    let target = re(
        &TARGET,
        &format!(
            r"(?is)^\s*(?:update(?:\s+(?:or\s+\w+|low_priority|ignore|only))*|(?:insert|replace)(?:\s+(?:or\s+\w+|ignore|low_priority|delayed|high_priority))*\s+into|delete\s+from(?:\s+only)?)\s+({part}(?:\s*\.\s*{part})*)"
        ),
    );
    let captures = target.captures(statement)?;
    let path = captures.get(1)?.as_str();
    let mut parts: Vec<String> = re(&PART, &format!("{part}"))
        .find_iter(path)
        .map(|m| {
            let raw = m.as_str();
            let unquoted = match raw.as_bytes()[0] {
                b'"' | b'`' => &raw[1..raw.len() - 1],
                b'[' => &raw[1..raw.len() - 1],
                _ => raw,
            };
            unquoted.to_string()
        })
        .collect();
    let name = parts.pop()?;
    Some((parts.pop(), name))
}

/// `queryResultSourceLabel(sql, { database, databaseType })`, built on
/// `analyze_sql_references`: the first table of the statement's own scope (derived tables and CTE
/// bodies live in child scopes), qualified by its schema or the active database.
pub fn result_source_label(statement: &str, database: Option<&str>, db: Option<DatabaseType>) -> Option<String> {
    let statement = js_trim(statement);
    if statement.is_empty() {
        return None;
    }
    if let Some((schema, name)) = mutation_target(statement) {
        let qualifier = schema
            .as_deref()
            .map(js_trim)
            .filter(|q| !q.is_empty())
            .or_else(|| database.map(js_trim).filter(|d| !d.is_empty()));
        return Some(match qualifier {
            Some(qualifier) => format!("{qualifier}.{name}"),
            None => name,
        });
    }
    // Vue's tokenizer reads `[bracketed]` and `backticked` names under every dialect; sqlparser only under
    // SQL Server's and MySQL's respectively.
    let analysis = dbx_core::sql_analysis::analyze_sql_references(statement, db_name(db))
        .or_else(|_| dbx_core::sql_analysis::analyze_sql_references(statement, Some("sqlserver")))
        .or_else(|_| dbx_core::sql_analysis::analyze_sql_references(statement, Some("mysql")))
        .ok()?;
    let root_scopes: Vec<usize> =
        analysis.scopes.iter().filter(|scope| scope.parent_id.is_none()).map(|scope| scope.id).collect();
    let source = analysis
        .tables
        .iter()
        .filter(|table| root_scopes.contains(&table.scope_id) && !table.name.is_empty())
        .min_by_key(|table| (table.span.start_line, table.span.start_column))?;
    let qualifier = source
        .schema
        .as_deref()
        .map(js_trim)
        .filter(|q| !q.is_empty())
        .or_else(|| database.map(js_trim).filter(|d| !d.is_empty()));
    Some(match qualifier {
        Some(qualifier) => format!("{qualifier}.{}", source.name),
        None => source.name.clone(),
    })
}

/// `middleEllipsis(value, maxLength)` over UTF-16 length (24 in the navigator).
pub fn middle_ellipsis(value: &str, max_len: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().collect();
    if units.len() <= max_len {
        return value.to_string();
    }
    if max_len <= 3 {
        return ".".repeat(max_len);
    }
    let visible = max_len - 3;
    let start_len = visible.div_ceil(2);
    let end_len = visible / 2;
    let end = if end_len > 0 { &units[units.len() - end_len..] } else { &units[..0] };
    format!("{}...{}", String::from_utf16_lossy(&units[..start_len]), String::from_utf16_lossy(end))
}

/// Which run path a query tab takes (P5.4). `Other` families (Mongo, Elasticsearch, ...) keep Run
/// disabled until their plan; P5.7 inserts `Mongo` next to `Redis` and extends [`run_family`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunFamily {
    /// The SQL executor (`Executor::execute`).
    Sql,
    /// A Redis command batch (`Executor::execute_redis`).
    Redis,
    /// Run is disabled.
    Other,
}

/// The run family of a tab's connection. A tab without a connection keeps the SQL path, as the
/// fixture surface does.
pub fn run_family(config: Option<&ConnectionConfig>) -> RunFamily {
    match config {
        None => RunFamily::Sql,
        Some(config) if crate::sidebar::loader::is_sql_loadable(config) => RunFamily::Sql,
        Some(config) if config.db_type.as_str() == "redis" => RunFamily::Redis,
        Some(_) => RunFamily::Other,
    }
}

/// `sqlLooksLikeMutation(sql, databaseType)`; a blank statement counts as a mutation.
pub fn sql_looks_like_mutation(sql: &str, db: Option<DatabaseType>) -> bool {
    if js_trim(sql).is_empty() {
        return true;
    }
    if db_name(db) == Some("redis") {
        return sql.split('\n').any(|line| {
            let command = js_trim(line);
            !command.is_empty() && !super::redis_safety::redis_command_is_allowed(command)
        });
    }
    classify_sql_risk(sql).risk.is_mutation()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(name: &str) -> Option<DatabaseType> {
        serde_json::from_value(Value::String(name.to_string())).ok()
    }

    #[test]
    fn cursor_offsets_convert_utf16() {
        let sql = "选择 1;\nselect 2";
        // After the CJK text and "1" the cursor is in the first statement; bytes are 3 per CJK char.
        let cursor = "选择 1".len();
        let ranges = statement_ranges(sql, db("sqlite"));
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].sql, "选择 1");
        assert_eq!(ranges[0].from, 0);
        assert_eq!(ranges[0].to, cursor);
        let candidates = execution_candidates(sql, "选择".len(), db("sqlite"));
        assert_eq!(candidates[0].kind, CandidateKind::Cursor);
        assert_eq!(candidates[0].sql, "选择 1");
        assert_eq!((candidates[0].from, candidates[0].to), (0, cursor));
        assert_eq!(candidates[1].kind, CandidateKind::All);
        // Byte and UTF-16 offsets round-trip, with an astral character in front.
        let text = "a😀b选";
        let doc = Doc::new(text);
        for (byte, _) in text.char_indices().chain([(text.len(), ' ')]) {
            assert_eq!(doc.byte(doc.unit(byte)), byte);
        }
        assert_eq!(doc.unit("a😀".len()), 3);
    }

    #[test]
    fn selection_always_wins() {
        let text = "select 1;\nselect 2;";
        let selection = 10..18;
        for mode in [ExecuteMode::Current, ExecuteMode::All] {
            let resolution = resolve_execution(text, selection.clone(), 0, mode, false, db("sqlite"));
            assert_eq!(resolution, Resolution::Run { sql: "select 2".into(), source_offset: Some(10) });
        }
        // A blank selection falls back to the whole document and has no source offset.
        let blank = resolve_execution("  x", 0..2, 0, ExecuteMode::Current, false, db("sqlite"));
        assert_eq!(blank, Resolution::Run { sql: "  x".into(), source_offset: None });
    }

    #[test]
    fn blank_line_with_execute_all_on_blank_line() {
        let text = "select 1;\n\nselect 2;";
        let cursor = 10; // the blank line
        let off = resolve_execution(text, cursor..cursor, cursor, ExecuteMode::Current, false, db("sqlite"));
        assert_eq!(off, Resolution::NoStatementAtCursor);
        let on = resolve_execution(text, cursor..cursor, cursor, ExecuteMode::Current, true, db("sqlite"));
        assert_eq!(on, Resolution::Run { sql: "select 1;\n\nselect 2;".into(), source_offset: Some(0) });
        // Mode all never toasts.
        let all = resolve_execution("", 0..0, 0, ExecuteMode::All, false, db("sqlite"));
        assert_eq!(all, Resolution::Empty);
    }

    #[test]
    fn page_size_defaults_and_clamps() {
        assert_eq!(normalize_page_size(&Value::Null), 100);
        assert_eq!(normalize_page_size(&Value::from(0)), 100);
        assert_eq!(normalize_page_size(&Value::from(1)), 1);
        assert_eq!(normalize_page_size(&Value::from(2_000_000)), 1_000_000);
        assert_eq!(normalize_page_size(&Value::from("abc")), 100);
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends() {
        assert_eq!(middle_ellipsis("exactly_twenty_four_chrs", 24), "exactly_twenty_four_chrs");
        assert_eq!(middle_ellipsis("a_very_long_table_name_for_the_navigator", 24), "a_very_long..._navigator");
        assert_eq!(middle_ellipsis("short", 4), "s...");
    }

    #[test]
    fn danger_and_operation_ignore_comments() {
        assert!(is_dangerous_sql("-- note\nDROP TABLE t", None));
        assert!(is_dangerous_sql("select 1; delete from t", db("mysql")));
        assert!(!is_dangerous_sql("select 'drop table t'", None));
        assert_eq!(primary_sql_operation("/* c */ update t set a = 1"), "UPDATE");
        assert_eq!(primary_sql_operation("  "), "SQL");
    }
}
