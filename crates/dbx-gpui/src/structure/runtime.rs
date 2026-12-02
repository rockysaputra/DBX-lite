//! Core-backed implementations of the structure backends and ports (`CoreStructureBackend`,
//! `CoreApplyPorts`), the only `structure` module that may touch `gpui_kit`. Filled by P3.3 Tasks 4
//! and 6.
//!
//! Every dbx-core / dbx-app call runs on `services::runtime()`; the futures handed back are awaited
//! from a GPUI foreground task and never block it.

use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use dbx_core::connection::AppState;
use dbx_core::history::HistoryEntry;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::table_structure_sql::{SqliteTableStructurePreview, TableStructureSqlOptions};
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use futures::future::LocalBoxFuture;
use gpui_kit::{App, AsyncApp, Global};

use crate::ddl::cache::{DdlCache, ObjectDdlRequest};
use crate::query::executor::{Executor, QueryTarget};
use crate::query::guarded::{run_guarded, Guarded, WriteGuard};
use crate::query::guards::{Clock, ContextGuardRequest, SystemClock};
use crate::services::{boxed_future, Services};
use crate::table_data::meta::TableMetaCache;

use super::apply::{ApplyExec, StructureApplyPorts, STRUCTURE_PRODUCTION_SOURCE_KEY};
use super::metadata::{DataTypeOptionsCache, FacetCache, StructureMetadataBackend, StructureTarget};
use super::preview::StructurePreviewBackend;

impl Global for FacetCache {}
impl Global for DataTypeOptionsCache {}

/// Installs the [`FacetCache`] global once (idempotent). Its budget is the desktop setting
/// `metadata_cache_max_memory_mb`, read on the runtime and applied when it arrives (Vue
/// `configureMetadataRuntimeCache`, `settingsStore.ts:1850`); until then the 64 MB default holds.
pub fn install_facet_cache(cx: &mut App) {
    if cx.try_global::<FacetCache>().is_some() {
        return;
    }
    let cache = FacetCache::default();
    cx.set_global(cache.clone());
    let (Some(services), Ok(runtime)) = (cx.try_global::<Services>(), crate::services::runtime()) else {
        return;
    };
    let storage = services.storage.clone();
    let job = runtime.spawn(async move { storage.load_desktop_settings().await });
    cx.spawn(async move |_| {
        if let Ok(Ok(settings)) = job.await {
            cache.set_budget_mb(u32::try_from(settings.metadata_cache_max_memory_mb).unwrap_or(u32::MAX));
        }
    })
    .detach();
}

/// `configureMetadataRuntimeCache` on a desktop-settings save (`settingsStore.ts:1862`): the saved
/// `metadata_cache_max_memory_mb` re-applies the budget, evicting down to it. Nothing to do before
/// [`install_facet_cache`].
pub fn apply_facet_cache_budget(metadata_cache_max_memory_mb: usize, cx: &App) {
    if let Some(cache) = cx.try_global::<FacetCache>() {
        cache.set_budget_mb(u32::try_from(metadata_cache_max_memory_mb).unwrap_or(u32::MAX));
    }
}

/// The shared facet cache (a clone of the global). Before [`install_facet_cache`] (partial test
/// setups) it is a fresh, unshared cache.
pub fn facet_cache(cx: &App) -> FacetCache {
    cx.try_global::<FacetCache>().cloned().unwrap_or_default()
}

/// The shared `dynamicDataTypeOptionsCache` (module-level in Vue, `TSE:1599`), installed on first use.
pub fn data_type_options_cache(cx: &mut App) -> DataTypeOptionsCache {
    if let Some(cache) = cx.try_global::<DataTypeOptionsCache>() {
        return cache.clone();
    }
    let cache = DataTypeOptionsCache::default();
    cx.set_global(cache.clone());
    cache
}

/// The structure metadata calls over dbx-core, as the Tauri commands make them (`commands/schema.rs`).
/// The Doris external-catalog branch is not ported (R11). Errors are scrubbed of the connection's
/// secrets.
#[derive(Clone)]
pub struct CoreStructureBackend {
    services: Services,
    executor: Executor,
}

impl CoreStructureBackend {
    pub fn new(services: Services, executor: Executor) -> Self {
        Self { services, executor }
    }

    /// Runs `make(state)` on `services::runtime()`; an error is scrubbed through the executor.
    pub(crate) fn run<T, F>(
        &self,
        connection_id: &str,
        make: impl FnOnce(Arc<AppState>) -> F + 'static,
    ) -> LocalBoxFuture<'static, Result<T, String>>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let state = self.services.state.clone();
        let executor = self.executor.clone();
        let id = connection_id.to_string();
        Box::pin(async move {
            let runtime = crate::services::runtime()?;
            let outcome = runtime.spawn(make(state)).await.map_err(|error| format!("dbx-core task failed: {error}"))?;
            match outcome {
                Ok(value) => Ok(value),
                Err(text) => Err(executor.scrub_error(&id, text).await),
            }
        })
    }

    /// `(connection_id, database, metadata_schema, table_name)` owned, for a runtime task.
    fn parts(t: &StructureTarget) -> (String, String, String, String) {
        (t.connection_id.clone(), t.database.clone(), t.metadata_schema.clone(), t.table_name.clone())
    }
}

impl StructureMetadataBackend for CoreStructureBackend {
    fn ensure_connected(&self, connection_id: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        let (executor, id) = (self.executor.clone(), connection_id.to_string());
        Box::pin(async move { executor.ensure_connected(&id).await })
    }

    fn columns(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        let (id, db, schema, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::get_columns_core_for_session(&state, &id, &db, &schema, &table, None))
                .await
        })
    }

    fn indexes(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        let (id, db, schema, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::list_indexes_core(&state, &id, &db, &schema, &table)).await
        })
    }

    fn foreign_keys(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        let (id, db, schema, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::list_foreign_keys_core(&state, &id, &db, &schema, &table)).await
        })
    }

    fn constraints(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        let (id, db, schema, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::list_constraints_core(&state, &id, &db, &schema, &table)).await
        })
    }

    fn triggers(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        let (id, db, schema, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::list_triggers_core(&state, &id, &db, &schema, &table)).await
        })
    }

    fn table_comment(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        let (id, db, schema, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::get_table_comment_core(&state, &id, &db, &schema, &table)).await
        })
    }

    /// `api.listTables(connectionId, database, schema)` with no filter, paging or object types.
    fn list_tables(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        let (id, db, schema, _) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::list_tables_core(&state, &id, &db, &schema, None, None, None, None, None))
                .await
        })
    }

    /// `api.listTables(.., filter, limit, offset, ["TABLE"], catalog)`: the database pages and
    /// filters (the catalog is not a `list_tables_core` input).
    fn list_source_tables(
        &self,
        t: &StructureTarget,
        filter: Option<String>,
        limit: usize,
        offset: usize,
    ) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        let (id, db, schema, _) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            let types = ["TABLE".to_string()];
            boxed_future(|| {
                dbx_core::schema::list_tables_core(
                    &state,
                    &id,
                    &db,
                    &schema,
                    filter.as_deref(),
                    Some(limit),
                    Some(offset),
                    Some(&types[..]),
                    None,
                )
            })
            .await
        })
    }

    fn table_owner(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        let (id, db, schema, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::get_table_owner_core(&state, &id, &db, &schema, &table)).await
        })
    }

    fn partition_status(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        let (id, db, schema, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::table_partition_status_core(&state, &id, &db, &schema, &table)).await
        })
    }

    fn mysql_auto_increment(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        let (id, db, _, table) = Self::parts(t);
        self.run(&t.connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::get_mysql_table_auto_increment_core(&state, &id, &db, &table)).await
        })
    }

    fn data_types(&self, connection_id: &str, database: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let (id, db) = (connection_id.to_string(), database.to_string());
        self.run(connection_id, move |state| async move {
            boxed_future(|| dbx_core::schema::list_data_types_core(&state, &id, &db)).await
        })
    }

    /// `api.executeQuery(connectionId, database, sql, undefined, undefined, { maxRows })`: Tauri
    /// `execute_query` with no schema or execution id, and only the row cap as an option.
    fn query(
        &self,
        connection_id: &str,
        database: &str,
        sql: String,
        max_rows: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        let request = dbx_app::query::ExecuteQueryRequest {
            connection_id: connection_id.to_string(),
            database: database.to_string(),
            sql,
            schema: None,
            catalog: None,
            execution_id: None,
            max_rows,
            fetch_size: None,
            page_size: None,
            row_offset: None,
            result_session_id: None,
            client_session_id: None,
            timeout_secs: None,
            execution_mode: None,
        };
        self.run(connection_id, move |state| async move {
            boxed_future(|| dbx_app::query::execute_query(&state, request))
                .await
                .map_err(|error| error.detail().unwrap_or(error.code()).to_string())
        })
    }
}

/// The executor target of a structure call: `props.connectionId`, `props.database`, `props.schema`
/// (Tauri's `execute_batch` sends the schema; the SQLite calls ignore it).
fn query_target(t: &StructureTarget) -> QueryTarget {
    QueryTarget {
        connection_id: t.connection_id.clone(),
        database: t.database.clone(),
        schema: t.schema.clone(),
        catalog: t.catalog.clone(),
    }
}

/// `api.previewSqliteTableStructureChange(connectionId, database, options)` (`TSE:1733`).
impl StructurePreviewBackend for CoreStructureBackend {
    fn preview_sqlite(
        &self,
        t: &StructureTarget,
        options: TableStructureSqlOptions,
    ) -> LocalBoxFuture<'static, Result<SqliteTableStructurePreview, String>> {
        let (executor, target) = (self.executor.clone(), query_target(t));
        Box::pin(async move { executor.preview_sqlite_table_structure_change(&target, options).await })
    }
}

/// The app's [`StructureApplyPorts`]: the production confirm through `query::guarded`, the calls
/// through the [`Executor`] (on `services::runtime()`, errors scrubbed), the history row through
/// `Executor::save_history`, and the shared metadata caches.
pub struct CoreApplyPorts {
    executor: Executor,
    config: ConnectionConfig,
    cx: AsyncApp,
    table_meta: TableMetaCache,
    facets: FacetCache,
    /// The app's DDL cache global (P3.5), read when the ports are built; `None` in a partial test
    /// setup that never installed it.
    ddl: Option<DdlCache>,
}

impl CoreApplyPorts {
    /// `table_meta` and `facets` are the app's globals (`cx.global::<TableMetaCache>()`,
    /// `metadata::facet_cache`); `config` is the saved config of the editor's connection.
    pub fn new(
        executor: Executor,
        config: ConnectionConfig,
        table_meta: TableMetaCache,
        facets: FacetCache,
        cx: AsyncApp,
    ) -> Self {
        let ddl = cx.update(|cx| cx.try_global::<DdlCache>().cloned());
        Self { executor, config, cx, table_meta, facets, ddl }
    }
}

impl StructureApplyPorts for CoreApplyPorts {
    /// R7: `productionContextForDatabase` + `requestConfirmation` with `production.sourceStructure`
    /// and no read-only unlock (`TSE:3682-3693`; Q3: a read-only connection's write is refused by
    /// the backend and the error shows).
    fn run_guarded(
        &mut self,
        t: &StructureTarget,
        review_sql: String,
        execute: LocalBoxFuture<'static, Result<ApplyExec, String>>,
    ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
        let request = ContextGuardRequest {
            config: Some(self.config.clone()),
            database: t.database.clone(),
            review_text: review_sql,
            read_only_source_key: None,
            production_source_key: STRUCTURE_PRODUCTION_SOURCE_KEY,
            unlock_shows_review: true,
        };
        let mut cx = self.cx.clone();
        Box::pin(async move { run_guarded(WriteGuard::Context(request), None, &mut cx, move || execute).await })
    }

    /// `api.listInvalidIndexes(connectionId, database, metadataSchema, tableName)` (`TSE:3705`).
    fn list_invalid_indexes(&mut self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let (executor, target) = (self.executor.clone(), query_target(t));
        let (schema, table) = (t.metadata_schema.clone(), t.table_name.clone());
        Box::pin(async move { executor.list_invalid_indexes(&target, schema, table).await })
    }

    /// `api.executeBatch(connectionId, database, pendingStatements, schema, executionTimeoutSecs)` (`TSE:3743`).
    fn execute_batch(
        &mut self,
        t: &StructureTarget,
        statements: Vec<String>,
        timeout_secs: u64,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        let (executor, target) = (self.executor.clone(), query_target(t));
        Box::pin(async move { executor.execute_batch(&target, statements, Some(timeout_secs)).await })
    }

    /// `api.applySqliteTableStructureChange(connectionId, database, options, revision)` (`TSE:3742`).
    fn apply_sqlite(
        &mut self,
        t: &StructureTarget,
        options: TableStructureSqlOptions,
        revision: String,
    ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
        let (executor, target) = (self.executor.clone(), query_target(t));
        Box::pin(async move { executor.apply_sqlite_table_structure_change(&target, options, revision).await })
    }

    /// `historyStore.add` (`TSE:3624`); a failed write is logged, never shown.
    fn record_history(&mut self, entry: HistoryEntry) -> LocalBoxFuture<'static, ()> {
        let executor = self.executor.clone();
        Box::pin(async move { executor.save_history(entry).await })
    }

    /// `invalidateTableMetadataCache` + `invalidateObjectMetadataCache` with
    /// `{ connectionId, database, schema: metadataSchema, tableName }` (`TSE:3749-3751`). The table
    /// metadata match ignores the table type, as Vue's does. `invalidateObjectDdl` is the DDL
    /// cache's exact-key invalidation (P3.5 Task 1); its snapshot delete runs on its own task.
    fn invalidate_caches(&mut self, t: &StructureTarget) {
        self.table_meta.invalidate_table(&t.table_meta_request());
        self.facets.invalidate_prefix(&t.table_prefix());
        if let Some(ddl) = &self.ddl {
            drop(ddl.invalidate_request(&ObjectDdlRequest::for_structure_target(t)));
        }
    }

    fn clock(&self) -> Rc<dyn Clock> {
        Rc::new(SystemClock)
    }

    fn translate(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.cx.update(|cx| crate::i18n::t_args(cx, key, args).to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use futures::FutureExt as _;
    use gpui_kit::{Task, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::active_view;
    use crate::connection_dialog::modal_queue::test_support::window;
    use crate::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
    use crate::query::guards::tests::{config, ManualClock};
    use crate::query::guards::ReadOnlyUnlocks;
    use crate::settings::editor::EditorSettingsView;
    use crate::widgets::danger_confirm::DangerConfirmDialog;

    struct NoPrompt;

    impl PasswordPrompter for NoPrompt {
        fn request(&self, _: String, _: String) -> futures::future::BoxFuture<'static, Option<PasswordAnswer>> {
            Box::pin(async { None })
        }
    }

    fn target() -> StructureTarget {
        StructureTarget {
            connection_id: "c1".into(),
            database: "app".into(),
            catalog: None,
            schema: Some("public".into()),
            metadata_schema: "public".into(),
            table_name: "users".into(),
            db_type: None,
            connection_db_type: None,
            driver_profile: None,
            product_version: None,
        }
    }

    struct Harness {
        cx: VisualTestContext,
        executor: Executor,
        _dir: tempfile::TempDir,
    }

    /// A window with the guard globals (as `query::guarded`'s harness) and an executor over temp
    /// services; nothing reaches it, the `execute` future is the test's.
    fn harness(cx: &mut TestAppContext) -> Harness {
        let mut cx = window(cx);
        let clock: Arc<dyn Clock> = Arc::new(Arc::new(ManualClock::default()));
        cx.update(|window, cx| {
            window.activate_window();
            cx.set_global(ReadOnlyUnlocks::new(clock, None));
            cx.set_global(EditorSettingsView::defaults());
        });
        cx.run_until_parked();
        let dir = tempfile::tempdir().expect("temp dir");
        let services =
            crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).expect("services");
        let executor = Executor::from_services(&services, Arc::new(NoPrompt));
        Harness { cx, executor, _dir: dir }
    }

    impl Harness {
        /// `CoreApplyPorts::run_guarded` with an `execute` that counts its runs.
        fn start(&mut self, config: ConnectionConfig) -> (Task<Guarded<ApplyExec>>, Rc<Cell<usize>>) {
            let executed = Rc::new(Cell::new(0));
            let counter = executed.clone();
            let executor = self.executor.clone();
            let task = self.cx.update(|_, cx| {
                cx.spawn(async move |cx| {
                    let mut ports =
                        CoreApplyPorts::new(executor, config, TableMetaCache::new(), FacetCache::default(), cx.clone());
                    let execute = async move {
                        counter.set(counter.get() + 1);
                        Ok(ApplyExec::Ran { affected_rows: Some(1) })
                    }
                    .boxed_local();
                    ports.run_guarded(&target(), "ALTER TABLE users ADD COLUMN age int;".into(), execute).await
                })
            });
            self.cx.run_until_parked();
            (task, executed)
        }

        fn dialog(&mut self) -> Option<gpui_kit::Entity<DangerConfirmDialog>> {
            self.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx))
        }

        fn decided<T: Unpin + 'static>(&mut self, mut task: Task<T>) -> Option<T> {
            self.cx.run_until_parked();
            (&mut task).now_or_never()
        }
    }

    /// Review Focus 4 / R7: the context guard without the read-only unlock.
    #[gpui_kit::test]
    fn run_guarded_uses_context_guard_without_unlock(cx: &mut TestAppContext) {
        let mut h = harness(cx);

        // A read-only, non-production connection: no unlock dialog; the backend owns the refusal (Q3).
        let (task, executed) = h.start(config("postgres", true, false));
        assert!(h.dialog().is_none(), "no read-only unlock in the structure editor");
        assert_eq!(h.decided(task), Some(Guarded::Done(ApplyExec::Ran { affected_rows: Some(1) })));
        assert_eq!(executed.get(), 1);

        // A production connection: the production prompt, naming the structure editor.
        let (task, executed) = h.start(config("postgres", false, true));
        let dialog = h.dialog().expect("the production confirm is open");
        let (title, details) = h.cx.update(|_, cx| {
            let dialog = dialog.read(cx);
            (dialog.title_text(cx).to_string(), dialog.details_text().unwrap_or_default().to_string())
        });
        // A held handle would keep the closed view alive (and the queue's slot with it).
        drop(dialog);
        assert_eq!(title, "Confirm production write");
        // `production.confirmDetails` with `production.sourceStructure`.
        assert_eq!(details, "Connection: Prod DB\nDatabase: app\nSource: Structure editor");
        assert_eq!(executed.get(), 0, "nothing runs while the prompt is open");
        h.cx.simulate_keystrokes("escape");
        assert_eq!(h.decided(task), Some(Guarded::Cancelled));
        assert!(h.dialog().is_none());
        assert_eq!(executed.get(), 0, "a refused confirm runs nothing");
    }
}
