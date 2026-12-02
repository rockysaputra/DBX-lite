//! The apply service: production confirm, invalid-index probe, execution and history
//! (`TableStructureEditor.vue:3614-3784`, "TSE").
//!
//! [`apply_structure_changes`] is `applyChanges` (TSE:3671-3784) without the UI state (`saving`,
//! the toasts, the preview reset, the post-save refresh): the caller applies the
//! [`ApplyOutcome`]. Every side effect goes through [`StructureApplyPorts`]; the app's
//! implementation is `runtime::CoreApplyPorts`.
//!
//! The order (Review Focus 4):
//! 1. a stale concurrent flag blocks before anything else (TSE:3676-3680);
//! 2. the production confirm (`run_guarded` with the context guard, no read-only unlock, R7);
//!    refused, nothing runs and no history row is written (TSE:3682-3693);
//! 3. after the confirm, the PostgreSQL invalid-index probe: a probe error never blocks, a
//!    leftover INVALID index of the same name blocks without a history row (TSE:3699-3717);
//! 4. the batch (or the native-SQLite rebuild), then the history row (TSE:3741-3746, :3775-3778)
//!    and, after a success in edit mode, the cache invalidation (TSE:3747-3753).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use dbx_core::history::HistoryEntry;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::table_structure_sql::TableStructureSqlOptions;
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;

use super::concurrent::{concurrent_index_names_in_statements, query_timeout_secs_for_concurrent_index};
use super::data_types::{data_type_length_unit_value, supports_character_length_units};
use super::draft::{js_trim, ColumnDraft, RefreshScope};
use super::metadata::StructureTarget;
use super::preview::{StructureWarning, CONCURRENT_UNAVAILABLE_KEY};
use crate::query::executor::{history_entry, QueryTarget};
use crate::query::guarded::Guarded;
use crate::query::guards::Clock;
use crate::query::rules::{query_timeout_secs_with_inherit, ActivityKind};

/// The production confirm's source (`t("production.sourceStructure")`, TSE:3691).
pub const STRUCTURE_PRODUCTION_SOURCE_KEY: &str = "production.sourceStructure";
/// A leftover INVALID index blocks the save (TSE:3711), with `{indexNames}`.
pub const INVALID_INDEX_BLOCKS_SAVE_KEY: &str = "structureEditor.invalidIndexBlocksSave";
/// Appended to a concurrent build's "already exists" error (TSE:3776).
pub const INVALID_INDEX_RETRY_HINT_KEY: &str = "structureEditor.invalidIndexRetryHint";

/// What `applyChanges` reads from the editor when Apply is pressed.
#[derive(Clone)]
pub struct ApplyRequest {
    pub target: StructureTarget,
    /// The saved config (`store.getConfig(props.connectionId)`): production flags, timeout, name.
    pub config: ConnectionConfig,
    pub create_mode: bool,
    pub new_table_name: String,
    /// `pendingStatements` (TSE:3696).
    pub statements: Vec<String>,
    /// `previewSqlText` (TSE:3681): the confirm's review text and the history row's SQL.
    pub preview_sql: String,
    /// The options and the preview's schema revision for the native-SQLite rebuild. Used, and
    /// required, when `sqlite_type_change && !ddl_dirty` (TSE:3739-3742).
    pub sqlite_rebuild: Option<(TableStructureSqlOptions, String)>,
    /// `hasSqliteTypeChange`: picks the rebuild path and the history operation (TSE:3634, :3739).
    pub sqlite_type_change: bool,
    pub ddl_dirty: bool,
    /// `captureStructureRefreshScope()` (TSE:3697).
    pub refresh_scope: RefreshScope,
    pub columns: Vec<ColumnDraft>,
    /// Layer B, computed by the caller with `concurrent_index_blocking` / the invalidated flag (TSE:3676).
    pub concurrent_blocked: bool,
    /// `settingsStore.editorSettings.globalQueryTimeoutSecs` (TSE:3736).
    pub global_query_timeout_secs: u64,
    /// The connection's "Global" timeout radio (`connection.query_timeout_inherit`, `QT:27-34`),
    /// which GPUI keeps outside `ConnectionConfig`; filled the way the query surface fills it.
    pub query_timeout_inherit: bool,
    /// `tableComment.value !== originalTableComment.value` (the `saved` event, TSE:3767).
    pub table_comment_changed: bool,
}

/// What the guarded `execute` answered.
#[derive(Clone, Debug, PartialEq)]
pub enum ApplyExec {
    Ran {
        affected_rows: Option<i64>,
    },
    /// The probe found same-name INVALID indexes; nothing ran (TSE:3708-3714).
    InvalidIndexes(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedReport {
    /// What to reload (`refreshStructureAfterSave`, TSE:3770): every facet after a DDL script.
    pub refresh_scope: RefreshScope,
    /// `characterLengthUnitsAfterSave` (TSE:3718-3727): trimmed, lowercased column name to the
    /// saved data type, for `restore_character_length_units_after_save`.
    pub character_length_units: HashMap<String, String>,
    /// The `saved` event's argument (TSE:3762, :3768).
    pub comment_changed: bool,
    /// Create mode: clear the draft and close the tab (TSE:3759-3762).
    pub close_tab: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApplyOutcome {
    /// `errorMessage` set, nothing ran, no history row (TSE:3677-3680, :3710-3714). The invalid-index
    /// block is `Text`: the translated `structureEditor.invalidIndexBlocksSave` with the names.
    Blocked(StructureWarning),
    /// Nothing ran and nothing is shown: the production confirm was refused (TSE:3692), the target
    /// has no connection or database (TSE:3672), or a SQLite type change has no rebuild revision
    /// (Vue's Apply is disabled then, TSE:1786).
    Cancelled,
    Saved(SavedReport),
    /// The raw error, plus `\n\n` and the `structureEditor.invalidIndexRetryHint` text when it applies (TSE:3777); history written.
    Failed {
        message: String,
        retry_hint: bool,
    },
}

/// The side effects of [`apply_structure_changes`]. Every future is `'static` and does no work
/// until polled.
pub trait StructureApplyPorts {
    /// R7: the guarded run. The app adapter calls `run_guarded(WriteGuard::Context(..), None, cx, || execute)`
    /// for `t.database`; a refusal drops `execute` unpolled.
    fn run_guarded(
        &mut self,
        t: &StructureTarget,
        review_sql: String,
        execute: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>>;
    fn list_invalid_indexes(&mut self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    fn execute_batch(
        &mut self,
        t: &StructureTarget,
        statements: Vec<String>,
        timeout_secs: u64,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>>;
    fn apply_sqlite(
        &mut self,
        t: &StructureTarget,
        options: TableStructureSqlOptions,
        revision: String,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>>;
    fn record_history(&mut self, entry: HistoryEntry) -> LocalBoxFuture<'static, ()>;
    /// TableMetaCache::invalidate_table + FacetCache::invalidate_prefix(table_prefix); P3.5 Task 1 adds the DDL cache here.
    fn invalidate_caches(&mut self, t: &StructureTarget);
    fn clock(&self) -> Rc<dyn Clock>;
    /// `t(key, args)` in the current locale: the two messages Vue stores already translated
    /// (`errorMessage` and the history row's `error`, TSE:3711, :3777).
    fn translate(&self, key: &str, args: &[(&str, &str)]) -> String;
}

/// TSE:3671-3784 without the UI state changes (`saving`, toasts, refresh). The caller checks `can_apply` first.
pub async fn apply_structure_changes(request: ApplyRequest, ports: &mut dyn StructureApplyPorts) -> ApplyOutcome {
    // TSE:3672: `if (!props.connectionId || !props.database) return false`.
    if request.target.connection_id.is_empty() || request.target.database.is_empty() {
        return ApplyOutcome::Cancelled;
    }
    // Layer B (TSE:3673-3680): rejected before the confirm, nothing recorded.
    if request.concurrent_blocked {
        return ApplyOutcome::Blocked(StructureWarning::Key(CONCURRENT_UNAVAILABLE_KEY));
    }
    // TSE:3739: the path follows `hasSqliteTypeChange && !ddlDirty`, never the presence of the
    // options, so the rebuild script can never run as a plain batch without the revision check.
    let path = if request.sqlite_type_change && !request.ddl_dirty {
        match &request.sqlite_rebuild {
            Some((options, revision)) => ApplyPath::SqliteRebuild { options, revision },
            // `canApply` needs the revision (TSE:1786); without it nothing runs.
            None => return ApplyOutcome::Cancelled,
        }
    } else {
        ApplyPath::Batch
    };
    // TSE:3699: a plain substring test, case-sensitive.
    let has_concurrent = request.statements.iter().any(|statement| statement.contains("CONCURRENTLY"));
    // TSE:3733-3737: the 30-minute floor for concurrent builds, 0 (unlimited) kept; the timeout
    // follows the connection's "Global" radio (`queryTimeoutSecsForConnection`, QT:27-34).
    let timeout_secs = query_timeout_secs_for_concurrent_index(
        query_timeout_secs_with_inherit(
            &request.config,
            request.query_timeout_inherit,
            request.global_query_timeout_secs,
        ),
        has_concurrent,
    );
    let character_length_units = character_length_units_after_save(request.target.db_type, &request.columns);
    // TSE:3700-3702: the probe runs for a PostgreSQL edit with a named concurrent build.
    let probe_names = if has_concurrent
        && !request.create_mode
        && request.target.db_type == Some(DatabaseType::Postgres)
        && !request.target.table_name.is_empty()
    {
        concurrent_index_names_in_statements(&request.statements)
    } else {
        Vec::new()
    };

    let clock = ports.clock();
    // `startedAt` (TSE:3728) is taken inside `execute`, after the probe; this is only the
    // fallback for a failure that never reached it.
    let started_at = Rc::new(Cell::new(clock.now_ms()));

    // `execute` cannot borrow `ports` (it is `'static`), so it only signals that the guard
    // proceeded and waits for the work below, which runs here with `ports`. A refused guard drops
    // `execute` unpolled: `proceed` is cancelled and nothing runs.
    let (proceed_tx, proceed_rx) = oneshot::channel::<()>();
    let (result_tx, result_rx) = oneshot::channel::<Result<ApplyExec, String>>();
    let execute = async move {
        let _ = proceed_tx.send(());
        result_rx.await.unwrap_or_else(|_| Err("structure apply was abandoned".to_string()))
    }
    .boxed_local();
    let guarded = ports.run_guarded(&request.target, request.preview_sql.clone(), execute);
    let work = async {
        if proceed_rx.await.is_err() {
            return;
        }
        let result =
            run_after_confirm(&request, path, &probe_names, timeout_secs, clock.as_ref(), &started_at, &mut *ports)
                .await;
        let _ = result_tx.send(result);
    };
    let (outcome, ()) = futures::join!(guarded, work);

    match outcome {
        Guarded::Cancelled => ApplyOutcome::Cancelled,
        Guarded::Done(ApplyExec::InvalidIndexes(names)) => {
            let names = names.join(", ");
            ApplyOutcome::Blocked(StructureWarning::Text(
                ports.translate(INVALID_INDEX_BLOCKS_SAVE_KEY, &[("indexNames", names.as_str())]),
            ))
        }
        Guarded::Done(ApplyExec::Ran { affected_rows }) => {
            let elapsed_ms = u128::from(clock.now_ms().saturating_sub(started_at.get()));
            // TSE:3746, then the invalidation for an existing table (TSE:3747-3753).
            ports.record_history(structure_history_entry(&request, elapsed_ms, Ok(affected_rows))).await;
            if !request.create_mode && !request.target.table_name.is_empty() {
                ports.invalidate_caches(&request.target);
            }
            ApplyOutcome::Saved(SavedReport {
                refresh_scope: if request.ddl_dirty { RefreshScope::ALL } else { request.refresh_scope },
                character_length_units,
                comment_changed: request.table_comment_changed,
                close_tab: request.create_mode,
            })
        }
        Guarded::Failed(raw) => {
            let elapsed_ms = u128::from(clock.now_ms().saturating_sub(started_at.get()));
            // TSE:3776: `/already exists/i`, an ASCII pattern.
            let retry_hint = has_concurrent && raw.to_ascii_lowercase().contains("already exists");
            let message = if retry_hint {
                format!("{raw}\n\n{}", ports.translate(INVALID_INDEX_RETRY_HINT_KEY, &[]))
            } else {
                raw
            };
            ports.record_history(structure_history_entry(&request, elapsed_ms, Err(&message))).await;
            ApplyOutcome::Failed { message, retry_hint }
        }
    }
}

/// The body of `execute`, after the confirm: the probe (TSE:3703-3716), `startedAt` (TSE:3728)
/// and the batch or the SQLite rebuild (TSE:3741-3744).
#[derive(Clone, Copy)]
enum ApplyPath<'a> {
    Batch,
    SqliteRebuild { options: &'a TableStructureSqlOptions, revision: &'a str },
}

async fn run_after_confirm(
    request: &ApplyRequest,
    path: ApplyPath<'_>,
    probe_names: &[String],
    timeout_secs: u64,
    clock: &dyn Clock,
    started_at: &Cell<u64>,
    ports: &mut dyn StructureApplyPorts,
) -> Result<ApplyExec, String> {
    if !probe_names.is_empty() {
        // A probe failure must not block the save (TSE:3713-3716).
        if let Ok(invalid) = ports.list_invalid_indexes(&request.target).await {
            let blocked: Vec<String> = probe_names.iter().filter(|name| invalid.contains(name)).cloned().collect();
            if !blocked.is_empty() {
                return Ok(ApplyExec::InvalidIndexes(blocked));
            }
        }
    }
    started_at.set(clock.now_ms());
    // An edited DDL script always runs as the batch it previews as (TSE:3739-3742).
    let result = match path {
        ApplyPath::SqliteRebuild { options, revision } => {
            ports.apply_sqlite(&request.target, options.clone(), revision.to_string()).await
        }
        ApplyPath::Batch => ports.execute_batch(&request.target, request.statements.clone(), timeout_secs).await,
    };
    result.map(|affected_rows| ApplyExec::Ran { affected_rows })
}

/// `characterLengthUnitsAfterSave` (TSE:3718-3727), for oracle and dameng only.
fn character_length_units_after_save(db: Option<DatabaseType>, columns: &[ColumnDraft]) -> HashMap<String, String> {
    let mut units = HashMap::new();
    if !supports_character_length_units(db) {
        return units;
    }
    for column in columns {
        if !column.marked_for_drop && data_type_length_unit_value(db, &column.data_type).is_some() {
            units.insert(js_trim(&column.name).to_lowercase(), column.data_type.clone());
        }
    }
    units
}

/// `primarySqlOperation` (TSE:3614-3620): the first word of the first non-blank `;` part,
/// upper-cased, else `"SQL"`. Comments are not stripped (unlike `query::rules::primary_sql_operation`).
pub fn primary_sql_operation(sql: &str) -> String {
    let statement = sql.split(';').map(js_trim).find(|part| !part.is_empty());
    let word: String =
        statement.map(|part| part.chars().take_while(char::is_ascii_alphabetic).collect()).unwrap_or_default();
    if word.is_empty() {
        "SQL".to_string()
    } else {
        word.to_ascii_uppercase()
    }
}

/// activity_kind "schema_change"; operation "ALTER TABLE" for a SQLite type change, else `primary_sql_operation`; target = new name in create mode.
///
/// `recordStructureHistory` (TSE:3622-3641): the SQL is the preview text, the connection name the
/// saved config's, `affected_rows` only on success; `result`'s `Err` is the shown message.
pub fn structure_history_entry(
    request: &ApplyRequest,
    elapsed_ms: u128,
    result: Result<Option<i64>, &str>,
) -> HistoryEntry {
    let target = QueryTarget {
        connection_id: request.target.connection_id.clone(),
        database: request.target.database.clone(),
        schema: None,
        catalog: None,
    };
    let (error, affected_rows) = match result {
        Ok(affected_rows) => (None, affected_rows),
        Err(error) => (Some(error.to_string()), None),
    };
    let mut entry =
        history_entry(&target, &request.config.name, &request.preview_sql, elapsed_ms, error, affected_rows);
    entry.activity_kind = ActivityKind::SchemaChange.as_str().to_string();
    entry.operation = if request.sqlite_type_change {
        "ALTER TABLE".to_string()
    } else {
        primary_sql_operation(&request.preview_sql)
    };
    entry.target = if request.create_mode {
        js_trim(&request.new_table_name).to_string()
    } else {
        request.target.table_name.clone()
    };
    entry
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;

    use futures::future;
    use serde_json::{json, Value};

    use super::*;
    use crate::query::guards::tests::{config, ManualClock};

    // ---- the fake ports

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Confirm {
        Proceed,
        Refuse,
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Call {
        RunGuarded { database: String, review_sql: String },
        Probe { schema: String, table: String },
        ExecuteBatch { statements: Vec<String>, timeout_secs: u64 },
        ApplySqlite { revision: String },
        History,
        Invalidate { table: String },
    }

    /// Records every call in order and answers from a script. The probe advances the clock by
    /// 1000 ms and an execution by 25 ms, so the history's elapsed time shows where it started.
    struct FakePorts {
        calls: Rc<RefCell<Vec<Call>>>,
        histories: Rc<RefCell<Vec<HistoryEntry>>>,
        confirm: Confirm,
        probe: Result<Vec<String>, String>,
        execute: Result<Option<i64>, String>,
        clock: Arc<ManualClock>,
    }

    impl FakePorts {
        fn new() -> Self {
            Self {
                calls: Rc::default(),
                histories: Rc::default(),
                confirm: Confirm::Proceed,
                probe: Ok(Vec::new()),
                execute: Ok(Some(3)),
                clock: Arc::new(ManualClock::default()),
            }
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.borrow().clone()
        }

        fn count(&self, matches: impl Fn(&Call) -> bool) -> usize {
            self.calls.borrow().iter().filter(|call| matches(call)).count()
        }

        fn probes(&self) -> usize {
            self.count(|call| matches!(call, Call::Probe { .. }))
        }

        fn executions(&self) -> usize {
            self.count(|call| matches!(call, Call::ExecuteBatch { .. } | Call::ApplySqlite { .. }))
        }

        fn history(&self) -> Vec<HistoryEntry> {
            self.histories.borrow().clone()
        }

        fn timeout(&self) -> Option<u64> {
            self.calls.borrow().iter().find_map(|call| match call {
                Call::ExecuteBatch { timeout_secs, .. } => Some(*timeout_secs),
                _ => None,
            })
        }
    }

    impl StructureApplyPorts for FakePorts {
        fn run_guarded(
            &mut self,
            t: &StructureTarget,
            review_sql: String,
            execute: LocalBoxFuture<'static, Result<ApplyExec, String>>,
        ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
            self.calls.borrow_mut().push(Call::RunGuarded { database: t.database.clone(), review_sql });
            match self.confirm {
                // Never polls `execute`.
                Confirm::Refuse => future::ready(Guarded::Cancelled).boxed_local(),
                Confirm::Proceed => async move {
                    match execute.await {
                        Ok(value) => Guarded::Done(value),
                        Err(error) => Guarded::Failed(error),
                    }
                }
                .boxed_local(),
            }
        }

        fn list_invalid_indexes(
            &mut self,
            t: &StructureTarget,
        ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
            self.calls
                .borrow_mut()
                .push(Call::Probe { schema: t.metadata_schema.clone(), table: t.table_name.clone() });
            self.clock.advance(1000);
            future::ready(self.probe.clone()).boxed_local()
        }

        fn execute_batch(
            &mut self,
            _: &StructureTarget,
            statements: Vec<String>,
            timeout_secs: u64,
        ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
            self.calls.borrow_mut().push(Call::ExecuteBatch { statements, timeout_secs });
            self.clock.advance(25);
            future::ready(self.execute.clone()).boxed_local()
        }

        fn apply_sqlite(
            &mut self,
            _: &StructureTarget,
            _: TableStructureSqlOptions,
            revision: String,
        ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
            self.calls.borrow_mut().push(Call::ApplySqlite { revision });
            self.clock.advance(25);
            future::ready(self.execute.clone()).boxed_local()
        }

        fn record_history(&mut self, entry: HistoryEntry) -> LocalBoxFuture<'static, ()> {
            self.calls.borrow_mut().push(Call::History);
            self.histories.borrow_mut().push(entry);
            future::ready(()).boxed_local()
        }

        fn invalidate_caches(&mut self, t: &StructureTarget) {
            self.calls.borrow_mut().push(Call::Invalidate { table: t.table_name.clone() });
        }

        fn clock(&self) -> Rc<dyn Clock> {
            Rc::new(self.clock.clone())
        }

        fn translate(&self, key: &str, args: &[(&str, &str)]) -> String {
            let args: Vec<String> = args.iter().map(|(name, value)| format!("{name}={value}")).collect();
            format!("<{key}|{}>", args.join(","))
        }
    }

    // ---- requests

    fn db_type(name: &str) -> DatabaseType {
        serde_json::from_value(json!(name)).expect("database type")
    }

    fn options() -> TableStructureSqlOptions {
        serde_json::from_value(json!({ "tableName": "users" })).expect("options")
    }

    fn column(name: &str, data_type: &str, marked_for_drop: bool) -> ColumnDraft {
        serde_json::from_value(json!({
            "id": name, "name": name, "dataType": data_type, "isNullable": true, "defaultValue": "",
            "comment": "", "isPrimaryKey": false, "markedForDrop": marked_for_drop,
        }))
        .expect("column draft")
    }

    /// An edit of `public.users` on `app`, timeout 60 s, one ALTER.
    fn request(db: &str) -> ApplyRequest {
        let mut config = config(db, false, false);
        config.query_timeout_secs = 60;
        ApplyRequest {
            target: StructureTarget {
                connection_id: "c1".into(),
                database: "app".into(),
                catalog: None,
                schema: Some("public".into()),
                metadata_schema: "public".into(),
                table_name: "users".into(),
                db_type: Some(db_type(db)),
                connection_db_type: Some(db_type(db)),
                driver_profile: None,
                product_version: None,
            },
            config,
            create_mode: false,
            new_table_name: String::new(),
            statements: vec!["ALTER TABLE users ADD COLUMN age int".into()],
            preview_sql: "ALTER TABLE users ADD COLUMN age int;".into(),
            sqlite_rebuild: None,
            sqlite_type_change: false,
            ddl_dirty: false,
            refresh_scope: RefreshScope { columns: true, ..RefreshScope::default() },
            columns: Vec::new(),
            concurrent_blocked: false,
            global_query_timeout_secs: 30,
            query_timeout_inherit: false,
            table_comment_changed: false,
        }
    }

    /// A postgres edit creating `idx_a` concurrently.
    fn concurrent_request() -> ApplyRequest {
        let mut request = request("postgres");
        request.statements = vec!["CREATE INDEX CONCURRENTLY \"idx_a\" ON \"public\".\"users\" (\"age\")".into()];
        request.preview_sql = format!("{};", request.statements[0]);
        request
    }

    fn create_request(db: &str) -> ApplyRequest {
        let mut request = request(db);
        request.target.table_name = String::new();
        request.create_mode = true;
        request.new_table_name = "  orders ".into();
        request.statements = vec!["CREATE TABLE orders (id int)".into()];
        request.preview_sql = "CREATE TABLE orders (id int);".into();
        request
    }

    fn apply(request: ApplyRequest, ports: &mut FakePorts) -> ApplyOutcome {
        futures::executor::block_on(apply_structure_changes(request, ports))
    }

    fn saved(outcome: ApplyOutcome) -> SavedReport {
        match outcome {
            ApplyOutcome::Saved(report) => report,
            other => panic!("expected Saved, got {other:?}"),
        }
    }

    // ---- Review Focus 4

    #[test]
    fn production_refused_runs_nothing_and_writes_no_history() {
        let mut ports = FakePorts::new();
        ports.confirm = Confirm::Refuse;
        let mut request = concurrent_request();
        request.config = config("postgres", false, true);
        let preview = request.preview_sql.clone();
        assert_eq!(apply(request, &mut ports), ApplyOutcome::Cancelled);
        assert_eq!(ports.calls(), [Call::RunGuarded { database: "app".into(), review_sql: preview }]);
        assert_eq!(ports.probes(), 0, "the probe runs after the confirm only");
        assert_eq!(ports.executions(), 0);
        assert!(ports.history().is_empty());
        assert_eq!(ports.count(|call| matches!(call, Call::Invalidate { .. })), 0);
    }

    #[test]
    fn blocking_concurrent_warning_rejects_before_confirm() {
        let mut ports = FakePorts::new();
        let mut request = concurrent_request();
        request.concurrent_blocked = true;
        assert_eq!(
            apply(request, &mut ports),
            ApplyOutcome::Blocked(StructureWarning::Key(CONCURRENT_UNAVAILABLE_KEY))
        );
        assert!(ports.calls().is_empty(), "no confirm, no probe, no execute, no history");
    }

    #[test]
    fn invalid_index_leftover_blocks_without_history() {
        let mut ports = FakePorts::new();
        ports.probe = Ok(vec!["idx_other".into(), "idx_a".into()]);
        let outcome = apply(concurrent_request(), &mut ports);
        assert_eq!(
            outcome,
            ApplyOutcome::Blocked(StructureWarning::Text(
                "<structureEditor.invalidIndexBlocksSave|indexNames=idx_a>".into()
            ))
        );
        // The probe ran after the confirm, on the metadata schema and the table.
        assert_eq!(
            ports.calls(),
            [
                Call::RunGuarded { database: "app".into(), review_sql: concurrent_request().preview_sql },
                Call::Probe { schema: "public".into(), table: "users".into() },
            ]
        );
        assert_eq!(ports.executions(), 0);
        assert!(ports.history().is_empty());
    }

    #[test]
    fn invalid_index_probe_error_does_not_block() {
        let mut ports = FakePorts::new();
        ports.probe = Err("permission denied for pg_index".into());
        let report = saved(apply(concurrent_request(), &mut ports));
        assert_eq!(ports.probes(), 1);
        assert_eq!(ports.executions(), 1, "the save runs anyway");
        assert_eq!(ports.history().len(), 1);
        assert!(ports.history()[0].success);
        assert_eq!(report.refresh_scope, RefreshScope { columns: true, ..RefreshScope::default() });

        // A probe answer without a same-name INVALID index does not block either.
        let mut ports = FakePorts::new();
        ports.probe = Ok(vec!["idx_other".into()]);
        saved(apply(concurrent_request(), &mut ports));
        assert_eq!((ports.probes(), ports.executions()), (1, 1));
    }

    #[test]
    fn probe_runs_only_for_postgres_edit_with_concurrent_statement() {
        let concurrent = concurrent_request().statements;

        let mut mysql = request("mysql");
        mysql.statements = concurrent.clone();
        let mut create = create_request("postgres");
        create.statements = concurrent.clone();
        let plain = request("postgres");
        // CONCURRENTLY in another statement, but no index name to look for.
        let mut unnamed = request("postgres");
        unnamed.statements = vec!["REINDEX INDEX CONCURRENTLY".into()];

        for case in [mysql, create, plain, unnamed] {
            let mut ports = FakePorts::new();
            saved(apply(case, &mut ports));
            assert_eq!(ports.probes(), 0);
            assert_eq!(ports.executions(), 1);
        }

        let mut ports = FakePorts::new();
        saved(apply(concurrent_request(), &mut ports));
        assert_eq!(ports.probes(), 1);
    }

    #[test]
    fn concurrent_build_gets_30_minute_floor_but_keeps_unlimited() {
        let timeout = |configured: u64, concurrent: bool| {
            let mut request = if concurrent { concurrent_request() } else { request("postgres") };
            request.config.query_timeout_secs = configured;
            let mut ports = FakePorts::new();
            saved(apply(request, &mut ports));
            ports.timeout().expect("execute_batch ran")
        };
        assert_eq!(timeout(60, true), 1800);
        assert_eq!(timeout(0, true), 0, "unlimited stays unlimited");
        assert_eq!(timeout(3600, true), 3600, "a larger timeout is kept");
        assert_eq!(timeout(60, false), 60);
        assert_eq!(timeout(0, false), 0);
    }

    // ---- execution path

    #[test]
    fn sqlite_type_change_uses_rebuild_apply_with_revision() {
        let mut ports = FakePorts::new();
        let mut request = request("sqlite");
        request.sqlite_type_change = true;
        request.sqlite_rebuild = Some((options(), "rev-7".into()));
        saved(apply(request, &mut ports));
        assert_eq!(ports.count(|call| *call == Call::ApplySqlite { revision: "rev-7".into() }), 1);
        assert_eq!(ports.count(|call| matches!(call, Call::ExecuteBatch { .. })), 0);
        assert_eq!(ports.history()[0].operation, "ALTER TABLE");
    }

    /// A2 I2: the path follows `hasSqliteTypeChange && !ddlDirty` (TSE:3739); without the rebuild
    /// revision nothing runs, so the rebuild script never runs as an unguarded batch.
    #[test]
    fn sqlite_type_change_without_rebuild_never_executes_batch() {
        let mut ports = FakePorts::new();
        let mut request = request("sqlite");
        request.sqlite_type_change = true;
        request.sqlite_rebuild = None;
        request.statements = vec![
            "CREATE TABLE \"__dbx_new_users\" (\"id\" TEXT)".into(),
            "INSERT INTO \"__dbx_new_users\" SELECT * FROM \"users\"".into(),
            "DROP TABLE \"users\"".into(),
        ];
        assert_eq!(apply(request, &mut ports), ApplyOutcome::Cancelled);
        assert_eq!(ports.count(|call| matches!(call, Call::ExecuteBatch { .. })), 0);
        assert_eq!(ports.count(|call| matches!(call, Call::ApplySqlite { .. })), 0);
        assert!(ports.history().is_empty());
        assert!(ports.calls().is_empty(), "not even the confirm");

        // Options present without a type change still run as the batch Vue would run.
        let mut ports = FakePorts::new();
        let mut request = self::request("sqlite");
        request.sqlite_rebuild = Some((options(), "rev-7".into()));
        saved(apply(request, &mut ports));
        assert_eq!(ports.count(|call| matches!(call, Call::ApplySqlite { .. })), 0);
        assert_eq!(ports.count(|call| matches!(call, Call::ExecuteBatch { .. })), 1);
    }

    /// A2 I3: `queryTimeoutSecsForConnection` follows the "Global" radio (QT:27-34).
    #[test]
    fn apply_timeout_follows_global_radio() {
        let timeout = |inherit: bool, global: u64, configured: u64, concurrent: bool| {
            let mut request = if concurrent { concurrent_request() } else { request("postgres") };
            request.query_timeout_inherit = inherit;
            request.global_query_timeout_secs = global;
            request.config.query_timeout_secs = configured;
            let mut ports = FakePorts::new();
            saved(apply(request, &mut ports));
            ports.timeout().expect("execute_batch ran")
        };
        assert_eq!(timeout(true, 0, 60, false), 0, "inherit: the global unlimited wins over the connection's 60");
        assert_eq!(timeout(true, 0, 60, true), 0, "unlimited stays unlimited for a concurrent build");
        assert_eq!(timeout(true, 120, 60, true), 1800, "the 30-minute floor applies to the global value");
        assert_eq!(timeout(true, 120, 60, false), 120);
        assert_eq!(timeout(false, 120, 60, false), 60, "own setting: the connection's value");
        assert_eq!(timeout(false, 120, 0, false), 0);
    }

    /// A2 M3: Vue's `applyChanges` returns early without a connection or database (TSE:3672).
    #[test]
    fn empty_database_applies_nothing() {
        for (connection_id, database) in [("c1", ""), ("", "app")] {
            let mut ports = FakePorts::new();
            let mut request = request("postgres");
            request.target.connection_id = connection_id.into();
            request.target.database = database.into();
            assert_eq!(apply(request, &mut ports), ApplyOutcome::Cancelled);
            assert!(ports.calls().is_empty(), "no confirm, no execute, no history");
        }
    }

    #[test]
    fn ddl_dirty_never_uses_sqlite_rebuild() {
        let mut ports = FakePorts::new();
        let mut request = request("sqlite");
        request.sqlite_type_change = true;
        request.sqlite_rebuild = Some((options(), "rev-7".into()));
        request.ddl_dirty = true;
        let statements = request.statements.clone();
        saved(apply(request, &mut ports));
        assert_eq!(ports.count(|call| matches!(call, Call::ApplySqlite { .. })), 0);
        assert_eq!(
            ports.count(|call| *call == Call::ExecuteBatch { statements: statements.clone(), timeout_secs: 60 }),
            1
        );
    }

    // ---- history

    #[test]
    fn success_records_schema_change_history() {
        let mut ports = FakePorts::new();
        let edit = request("postgres");
        let preview = edit.preview_sql.clone();
        saved(apply(edit, &mut ports));
        let history = ports.history();
        assert_eq!(history.len(), 1);
        let entry = &history[0];
        assert_eq!(entry.activity_kind, "schema_change");
        assert_eq!(entry.operation, "ALTER");
        assert_eq!(entry.target, "users");
        assert!(entry.success);
        assert_eq!(entry.error, None);
        assert_eq!(entry.affected_rows, Some(3));
        assert_eq!(entry.sql, preview);
        assert_eq!((entry.connection_id.as_str(), entry.database.as_str()), ("c1", "app"));
        assert_eq!(entry.connection_name, "Prod DB");
        assert_eq!(entry.execution_time_ms, 25, "timed from the execution, not the confirm");

        // Create mode: the trimmed new name.
        let mut ports = FakePorts::new();
        saved(apply(create_request("postgres"), &mut ports));
        assert_eq!(ports.history()[0].target, "orders");
        assert_eq!(ports.history()[0].operation, "CREATE");

        // A SQLite type change records "ALTER TABLE" whatever the SQL says.
        let mut ports = FakePorts::new();
        let mut rebuild = request("sqlite");
        rebuild.sqlite_type_change = true;
        rebuild.sqlite_rebuild = Some((options(), "rev-1".into()));
        rebuild.preview_sql = "PRAGMA foreign_keys=off; CREATE TABLE x (a int);".into();
        saved(apply(rebuild, &mut ports));
        assert_eq!(ports.history()[0].operation, "ALTER TABLE");

        // The probe's time is not counted.
        let mut ports = FakePorts::new();
        saved(apply(concurrent_request(), &mut ports));
        assert_eq!(ports.history()[0].execution_time_ms, 25);
    }

    #[test]
    fn failure_records_history_with_error_and_hint() {
        let mut ports = FakePorts::new();
        ports.execute = Err("ERROR: relation \"idx_a\" Already Exists".into());
        let outcome = apply(concurrent_request(), &mut ports);
        let hinted = "ERROR: relation \"idx_a\" Already Exists\n\n<structureEditor.invalidIndexRetryHint|>".to_string();
        assert_eq!(outcome, ApplyOutcome::Failed { message: hinted.clone(), retry_hint: true });
        let history = ports.history();
        assert_eq!(history.len(), 1);
        assert!(!history[0].success);
        assert_eq!(history[0].error.as_deref(), Some(hinted.as_str()));
        assert_eq!(history[0].affected_rows, None);
        assert_eq!(history[0].activity_kind, "schema_change");
        assert_eq!(history[0].operation, "CREATE");
        assert_eq!(ports.count(|call| matches!(call, Call::Invalidate { .. })), 0, "no invalidation on failure");

        // The same error without a concurrent build gets no hint.
        let mut ports = FakePorts::new();
        ports.execute = Err("relation already exists".into());
        let outcome = apply(request("postgres"), &mut ports);
        assert_eq!(outcome, ApplyOutcome::Failed { message: "relation already exists".into(), retry_hint: false });
        assert_eq!(ports.history()[0].error.as_deref(), Some("relation already exists"));
    }

    // ---- the saved report

    #[test]
    fn success_invalidates_caches_for_edit_mode_only() {
        let mut ports = FakePorts::new();
        saved(apply(request("postgres"), &mut ports));
        let calls = ports.calls();
        assert_eq!(
            &calls[calls.len() - 2..],
            [Call::History, Call::Invalidate { table: "users".into() }],
            "history first, then the invalidation (TSE:3746-3750)"
        );

        let mut ports = FakePorts::new();
        saved(apply(create_request("postgres"), &mut ports));
        assert_eq!(ports.count(|call| matches!(call, Call::Invalidate { .. })), 0);
    }

    #[test]
    fn ddl_dirty_refreshes_every_facet() {
        let mut ports = FakePorts::new();
        let mut request = request("postgres");
        request.ddl_dirty = true;
        request.refresh_scope = RefreshScope::default();
        assert_eq!(saved(apply(request, &mut ports)).refresh_scope, RefreshScope::ALL);

        let mut ports = FakePorts::new();
        let report = saved(apply(self::request("postgres"), &mut ports));
        assert_eq!(report.refresh_scope, RefreshScope { columns: true, ..RefreshScope::default() });
        assert!(!report.close_tab);
    }

    #[test]
    fn create_mode_save_reports_close() {
        let mut ports = FakePorts::new();
        let mut request = create_request("postgres");
        request.table_comment_changed = true;
        let report = saved(apply(request, &mut ports));
        assert!(report.close_tab);
        assert!(report.comment_changed);
    }

    #[test]
    fn character_length_units_captured_for_oracle_and_dameng() {
        let columns = vec![
            column("Name ", "VARCHAR2(64 CHAR)", false),
            column("CODE", "CHAR(4 BYTE)", false),
            column("gone", "VARCHAR2(10 CHAR)", true),
            column("plain", "VARCHAR2(10)", false),
            column("n", "NUMBER(10)", false),
        ];
        for db in ["oracle", "dameng"] {
            let mut ports = FakePorts::new();
            let mut request = request(db);
            request.columns = columns.clone();
            let units = saved(apply(request, &mut ports)).character_length_units;
            let expected: HashMap<String, String> = [
                ("name".to_string(), "VARCHAR2(64 CHAR)".to_string()),
                ("code".to_string(), "CHAR(4 BYTE)".to_string()),
            ]
            .into();
            assert_eq!(units, expected, "{db}");
        }

        let mut ports = FakePorts::new();
        let mut mysql = request("mysql");
        mysql.columns = vec![column("Name ", "VARCHAR2(64 CHAR)", false)];
        assert!(saved(apply(mysql, &mut ports)).character_length_units.is_empty());
    }

    #[test]
    fn primary_sql_operation_matches_vue() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/structure-parity.json")).expect("fixture");
        let cases = fixture["sfc"]["primarySqlOperation"].as_array().expect("primarySqlOperation cases");
        assert!(cases.len() >= 11);
        for case in cases {
            let sql = case["sql"].as_str().expect("sql");
            assert_eq!(primary_sql_operation(sql), case["result"].as_str().expect("result"), "{sql:?}");
        }
    }
}
