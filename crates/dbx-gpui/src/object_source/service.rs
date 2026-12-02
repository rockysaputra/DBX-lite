//! The object source service (plan P3.5 Task 4): load the source of a view, routine, trigger or
//! sequence (with the routine fallback), turn it into its editable form, and save an edit through
//! the guarded executor. The dialog (Task 5) and the `Source - name` query tab (Task 6) share it, so
//! both saves take the same gate and the same execution path.
//!
//! - Loading mirrors `lib/table/objectSourceLoad.ts` ("OSL"). The one fetch path is P3.2's
//!   `Executor::object_source` (R9), behind [`ObjectSourceBackend`] so tests can script it.
//! - The rules mirror `lib/table/objectSourceEditor.ts` ("OSE").
//! - The save mirrors `saveActiveObjectSource` (`App.vue:1952-1989`) and the dialog's `saveSource`
//!   (`ObjectSourceDialog.vue:145-187`): build, join the non-blank statements with `";\n"`, run
//!   `executeWithProductionSqlGuard` (`production.sourceObjectSource`) only when that text is not
//!   blank, then `executeObjectSourceSave` (`OSE:76-93`). The guard and the calls sit behind
//!   [`ObjectSourceSavePorts`].
//!
//! Nothing here logs; SQL and source text never leave the value returned to the caller.

use std::sync::LazyLock;

use dbx_core::db::{ObjectSource, ObjectSourceKind};
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::object_source_sql::{
    build_editable_object_source, build_executable_object_source_statements, EditableObjectSourceSqlInput,
};
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;
use gpui_kit::AsyncApp;
use regex::Regex;

use crate::connections::js::trim as js_trim;
use crate::connections::profiles::database_type;
use crate::connections::rules::effective_database_type;
use crate::query::executor::{Executor, QueryTarget};
use crate::query::guarded::{run_guarded, Guarded, WriteGuard};
use crate::query::guards::GuardRequest;

// ---------------------------------------------------------------- loading

/// Who and what to load: `TreeNodeObjectSourceTarget` plus the dialog's props (`OSD:21-35`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectSourceTarget {
    pub connection_id: String,
    pub database: String,
    pub catalog: Option<String>,
    pub schema: Option<String>,
    pub name: String,
    pub object_type: ObjectSourceKind,
    pub signature: Option<String>,
    /// The trigger's table (`CT:2726`).
    pub relation_name: Option<String>,
}

impl ObjectSourceTarget {
    /// `props.schema || props.database` (`OSD:90`), `sourceSchema || target.database` (`APP:2568`):
    /// the schema the source is fetched and built with. An empty schema counts as missing.
    pub fn load_schema(&self) -> &str {
        match self.schema.as_deref() {
            Some(schema) if !schema.is_empty() => schema,
            _ => &self.database,
        }
    }
}

/// `api.getObjectSource`: the real backend or a test's script.
pub trait ObjectSourceBackend: 'static {
    /// The source of `t` read as `kind` (the requested type, or a routine fallback).
    fn object_source(
        &self,
        t: &ObjectSourceTarget,
        kind: ObjectSourceKind,
    ) -> LocalBoxFuture<'static, Result<ObjectSource, String>>;
}

/// R9: the app's [`ObjectSourceBackend`], P3.2's `Executor::object_source(config, database,
/// load_schema, name, kind, signature, relation_name)` (connects first, runs on
/// `services::runtime()`, errors scrubbed). The config is the executor's view of the connection
/// (the live one when connected, else the saved one).
#[derive(Clone)]
pub struct CoreObjectSourceBackend {
    executor: Executor,
}

impl CoreObjectSourceBackend {
    pub fn new(executor: Executor) -> Self {
        Self { executor }
    }
}

impl ObjectSourceBackend for CoreObjectSourceBackend {
    fn object_source(
        &self,
        t: &ObjectSourceTarget,
        kind: ObjectSourceKind,
    ) -> LocalBoxFuture<'static, Result<ObjectSource, String>> {
        let (executor, t) = (self.executor.clone(), t.clone());
        Box::pin(async move {
            let config = executor
                .connection_config(&t.connection_id)
                .await
                .ok_or_else(|| format!("Connection not found: {}", t.connection_id))?;
            executor
                .object_source(
                    &config,
                    &t.database,
                    t.load_schema(),
                    &t.name,
                    kind,
                    t.signature.as_deref(),
                    t.relation_name.as_deref(),
                )
                .await
        })
    }
}

const FALLBACK_FUNCTION: &[ObjectSourceKind] = &[ObjectSourceKind::Function];
const FALLBACK_PROCEDURE: &[ObjectSourceKind] = &[ObjectSourceKind::Procedure];
const FALLBACK_PACKAGE_BODY: &[ObjectSourceKind] = &[ObjectSourceKind::PackageBody];
const FALLBACK_PACKAGE: &[ObjectSourceKind] = &[ObjectSourceKind::Package];

/// The types tried after an empty primary source (`OSL:26`): PROCEDURE ↔ FUNCTION,
/// PACKAGE ↔ PACKAGE_BODY, nothing for any other type.
pub fn routine_fallbacks(kind: &ObjectSourceKind) -> &'static [ObjectSourceKind] {
    match kind {
        ObjectSourceKind::Procedure => FALLBACK_FUNCTION,
        ObjectSourceKind::Function => FALLBACK_PROCEDURE,
        ObjectSourceKind::Package => FALLBACK_PACKAGE_BODY,
        ObjectSourceKind::PackageBody => FALLBACK_PACKAGE,
        _ => &[],
    }
}

/// A loaded source and the type it was found under. `ObjectSource` has no `PartialEq` in
/// `dbx-core`, so neither does this.
#[derive(Clone, Debug)]
pub struct LoadedSource {
    pub raw: ObjectSource,
    pub object_type: ObjectSourceKind,
}

/// `loadObjectSourceWithRoutineFallback` (`OSL:11-40`). A primary with a non-blank source wins; a
/// primary error is the result. Otherwise each fallback is tried in turn, its errors swallowed,
/// and the first non-blank one wins; with none, the (blank) primary under the requested type.
pub async fn load_with_routine_fallback(
    backend: &dyn ObjectSourceBackend,
    t: &ObjectSourceTarget,
) -> Result<LoadedSource, String> {
    let primary = backend.object_source(t, t.object_type.clone()).await?;
    if !js_trim(&primary.source).is_empty() {
        return Ok(LoadedSource { raw: primary, object_type: t.object_type.clone() });
    }
    for fallback in routine_fallbacks(&t.object_type) {
        // `OSL:34`: keep trying; the primary empty state stands if none succeeds.
        if let Ok(alternate) = backend.object_source(t, fallback.clone()).await {
            if !js_trim(&alternate.source).is_empty() {
                return Ok(LoadedSource { raw: alternate, object_type: fallback.clone() });
            }
        }
    }
    Ok(LoadedSource { raw: primary, object_type: t.object_type.clone() })
}

/// A loaded source in the editor's form. No `PartialEq`, as [`LoadedSource`].
#[derive(Clone, Debug)]
pub struct EditableSource {
    pub raw: ObjectSource,
    pub editable_source: String,
    pub object_type: ObjectSourceKind,
}

/// `loadEditableObjectSourceForEditor` (`OSL:49-78`): the routine-fallback load, then dbx-core's
/// `build_editable_object_source` on the resolved type with `load_schema` (Oracle's bare
/// `procedure name is ...` becomes `CREATE OR REPLACE ...`). A blank editable text falls back to the
/// raw source (`OSL:75`). `db` is the effective database type of the connection.
pub async fn load_editable_source(
    backend: &dyn ObjectSourceBackend,
    t: &ObjectSourceTarget,
    db: DatabaseType,
) -> Result<EditableSource, String> {
    let LoadedSource { raw, object_type } = load_with_routine_fallback(backend, t).await?;
    let editable = build_editable_object_source(EditableObjectSourceSqlInput {
        database_type: db,
        object_type: object_type.clone(),
        schema: Some(t.load_schema().to_string()),
        name: t.name.clone(),
        source: raw.source.clone(),
    });
    let editable_source = if js_trim(&editable).is_empty() { raw.source.clone() } else { editable };
    Ok(EditableSource { raw, editable_source, object_type })
}

// ---------------------------------------------------------------- rules

/// Where a source tab is opened from: the sidebar (`RH:2531`) or the query editor (`APP:2575`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceOrigin {
    Sidebar,
    Editor,
}

/// `sourceIsEditable`: the driver did not mark the source read-only (`editable !== false`) and the
/// resolved type is not one of the read-only types. The sidebar's list (`RH:2531`) has JOB, the
/// editor's (`APP:2575`) does not.
pub fn source_is_editable(raw_editable: Option<bool>, kind: &ObjectSourceKind, origin: SourceOrigin) -> bool {
    if raw_editable == Some(false) {
        return false;
    }
    let read_only = match kind {
        ObjectSourceKind::Sequence
        | ObjectSourceKind::Trigger
        | ObjectSourceKind::Type
        | ObjectSourceKind::TypeBody => true,
        ObjectSourceKind::Job => origin == SourceOrigin::Sidebar,
        _ => false,
    };
    !read_only
}

/// `resolveObjectSourceEditDraft` (`OSE:63-66`): a MySQL view edits the formatted text when it is not
/// blank (issue #5057); anything else edits the editable source.
pub fn resolve_edit_draft(
    db: Option<DatabaseType>,
    kind: &ObjectSourceKind,
    formatted: &str,
    editable: &str,
) -> String {
    if db == Some(DatabaseType::Mysql) && *kind == ObjectSourceKind::View && !js_trim(formatted).is_empty() {
        return formatted.to_string();
    }
    editable.to_string()
}

/// `postgresLikeViewTypes` (`OSE:19`).
fn postgres_like_view_type(db: DatabaseType) -> bool {
    matches!(
        db,
        DatabaseType::Postgres
            | DatabaseType::Redshift
            | DatabaseType::Gaussdb
            | DatabaseType::Kwdb
            | DatabaseType::OpenGauss
            | DatabaseType::Questdb
            | DatabaseType::Kingbase
            | DatabaseType::Highgo
            | DatabaseType::Uxdb
            | DatabaseType::Vastbase
    )
}

/// `postgresViewColumnChangeErrorPatterns` (`OSE:25`): the confirmed PostgreSQL view-column errors
/// and their localized forms (SQLSTATE 42P16 alone covers unrelated errors).
static POSTGRES_VIEW_COLUMN_CHANGE_ERRORS: LazyLock<[Regex; 5]> = LazyLock::new(|| {
    [
        Regex::new(r"(?i)cannot drop columns? from view").expect("valid pattern"),
        Regex::new(r"(?i)cannot change name of view column").expect("valid pattern"),
        Regex::new(r"(?i)cannot change data type of view column").expect("valid pattern"),
        Regex::new(r"ビューからは列を削除できません").expect("valid pattern"),
        Regex::new(r"(?:无法|不能)从视图中删除列").expect("valid pattern"),
    ]
});

/// `formatObjectSourceSaveError` (`OSE:36-43`): a PostgreSQL-like view's column-change error gets
/// `hint` (`objects.postgresViewColumnChangeHint`) after a blank line, once; anything else is
/// `message` unchanged.
pub fn format_save_error(message: &str, db: DatabaseType, kind: &ObjectSourceKind, hint: &str) -> String {
    if *kind != ObjectSourceKind::View
        || !postgres_like_view_type(db)
        || !POSTGRES_VIEW_COLUMN_CHANGE_ERRORS.iter().any(|pattern| pattern.is_match(message))
        || message.contains(hint)
    {
        return message.to_string();
    }
    format!("{message}\n\n{hint}")
}

// ---------------------------------------------------------------- saving

/// One object-source save.
#[derive(Clone, Debug, PartialEq)]
pub struct SaveRequest {
    /// The saved config: its effective type picks the builder and the execution path; its
    /// read-only and production flags drive the guard.
    pub config: ConnectionConfig,
    pub database: String,
    /// The tab's catalog. Not sent: Vue's `executeQuery` / `executeInTransaction` calls pass none
    /// (`OSE:83`, `:89`).
    pub catalog: Option<String>,
    /// The builder schema: `source.schema || tab.schema || tab.database` (`APP:1962`), the dialog's
    /// `props.schema || props.database` (`OSD:152`).
    pub build_schema: String,
    /// The execution schema: `source.schema || tab.schema` (`APP:1974`), the dialog's
    /// `props.schema || props.database` (`OSD:171`).
    pub exec_schema: Option<String>,
    pub name: String,
    /// The resolved type (after the routine fallback).
    pub object_type: ObjectSourceKind,
    /// The edited source text.
    pub source: String,
}

/// How `executeObjectSourceSave` runs the statements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveExec {
    /// `api.executeQuery` per statement, in order (`OSE:87-93`).
    PerStatement(Vec<String>),
    /// `api.executeInTransaction` (`OSE:80-85`): the Informix view replace (validate + drop/create),
    /// so a failing CREATE rolls the original view back.
    Transaction(Vec<String>),
}

/// `executeObjectSourceSave`'s plan (`OSE:76-93`): blank statements dropped; `None` when none is
/// left; Informix with more than one statement in one transaction; else one call per statement.
pub fn save_exec(db: DatabaseType, statements: &[String]) -> Option<SaveExec> {
    let statements: Vec<String> = statements.iter().filter(|sql| !js_trim(sql).is_empty()).cloned().collect();
    if statements.is_empty() {
        return None;
    }
    if db == DatabaseType::Informix && statements.len() > 1 {
        return Some(SaveExec::Transaction(statements));
    }
    Some(SaveExec::PerStatement(statements))
}

/// The gate and the calls of a save; [`CoreSavePorts`] in the app, a fake in tests.
///
/// The futures returned by `execute_statement` and `execute_in_transaction` must do nothing until
/// polled: the save builds them before the guard decides, and a refused guard drops them unpolled.
pub trait ObjectSourceSavePorts {
    /// `executeWithProductionSqlGuard` over `review_sql`; on Proceed, awaits `execute`.
    fn run_guarded(
        &mut self,
        review_sql: String,
        execute: LocalBoxFuture<'static, Result<(), String>>,
    ) -> LocalBoxFuture<'static, Guarded<()>>;
    /// `api.executeQuery(connectionId, database, sql, schema)`.
    fn execute_statement(&self, sql: String) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `api.executeInTransaction(connectionId, database, statements, schema)`.
    fn execute_in_transaction(&self, statements: Vec<String>) -> LocalBoxFuture<'static, Result<(), String>>;
}

/// What a save came to. `Failed` carries the raw message; the dialog formats it with
/// [`format_save_error`], the tab toasts `objects.sourceSaveFailed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    /// A guard prompt was refused: nothing was sent.
    Cancelled,
    Failed(String),
}

/// `saveActiveObjectSource` / `saveSource` minus the toasts: the effective type
/// (`effectiveDatabaseTypeForConnection ?? db_type`, `APP:1958`), dbx-core's executable statements
/// (a builder error is `Failed`), then [`run_object_source_save`].
pub async fn save_object_source(req: SaveRequest, ports: &mut dyn ObjectSourceSavePorts) -> SaveOutcome {
    let db = effective_type(&req.config);
    let built = build_executable_object_source_statements(EditableObjectSourceSqlInput {
        database_type: db,
        object_type: req.object_type,
        schema: Some(req.build_schema),
        name: req.name,
        source: req.source,
    });
    run_object_source_save(db, built, ports).await
}

/// The part of [`save_object_source`] after the builder (`APP:1966-1981`, `OSD:163-178`). A builder
/// error is `Failed` without a guard. Blank statements only are `Saved` without a guard (Vue's
/// `else` branch, which sends nothing). Otherwise `run_guarded` reviews the non-blank statements
/// joined with `";\n"` around [`save_exec`]'s plan; the statements run in order and stop at the
/// first error.
pub async fn run_object_source_save(
    db: DatabaseType,
    built: Result<Vec<String>, String>,
    ports: &mut dyn ObjectSourceSavePorts,
) -> SaveOutcome {
    let statements = match built {
        Ok(statements) => statements,
        Err(message) => return SaveOutcome::Failed(message),
    };
    let Some(exec) = save_exec(db, &statements) else {
        return SaveOutcome::Saved;
    };
    let review_sql = match &exec {
        SaveExec::PerStatement(statements) | SaveExec::Transaction(statements) => statements.join(";\n"),
    };
    let execute = match exec {
        SaveExec::Transaction(statements) => ports.execute_in_transaction(statements),
        SaveExec::PerStatement(statements) => {
            let calls: Vec<_> = statements.into_iter().map(|sql| ports.execute_statement(sql)).collect();
            async move {
                for call in calls {
                    call.await?;
                }
                Ok(())
            }
            .boxed_local()
        }
    };
    match ports.run_guarded(review_sql, execute).await {
        Guarded::Done(()) => SaveOutcome::Saved,
        Guarded::Cancelled => SaveOutcome::Cancelled,
        Guarded::Failed(message) => SaveOutcome::Failed(message),
    }
}

/// `effectiveDatabaseTypeForConnection(connection) ?? connection.db_type`.
pub(crate) fn effective_type(config: &ConnectionConfig) -> DatabaseType {
    database_type(effective_database_type(config)).unwrap_or(config.db_type)
}

/// `t("production.sourceObjectSource")` (`APP:1972`, `OSD:169`).
pub const OBJECT_SOURCE_PRODUCTION_SOURCE_KEY: &str = "production.sourceObjectSource";

/// The app's [`ObjectSourceSavePorts`]: `run_guarded(WriteGuard::Sql { request: GuardRequest { sql,
/// config, database }, source_key }, None, cx, ..)` (the read-only unlock, then the production
/// confirm), and the [`Executor`] calls (connect first, on `services::runtime()`, errors scrubbed).
pub struct CoreSavePorts {
    executor: Executor,
    target: QueryTarget,
    config: ConnectionConfig,
    cx: AsyncApp,
}

impl CoreSavePorts {
    /// The ports of `request`: its connection and database, its execution schema, no catalog
    /// (Vue sends none, `OSE:83`, `:89`).
    pub fn new(executor: Executor, request: &SaveRequest, cx: AsyncApp) -> Self {
        let target = QueryTarget {
            connection_id: request.config.id.clone(),
            database: request.database.clone(),
            schema: request.exec_schema.clone(),
            catalog: None,
        };
        Self { executor, target, config: request.config.clone(), cx }
    }
}

impl ObjectSourceSavePorts for CoreSavePorts {
    fn run_guarded(
        &mut self,
        review_sql: String,
        execute: LocalBoxFuture<'static, Result<(), String>>,
    ) -> LocalBoxFuture<'static, Guarded<()>> {
        let request =
            GuardRequest { sql: review_sql, config: Some(self.config.clone()), database: self.target.database.clone() };
        let guard = WriteGuard::Sql { request, source_key: OBJECT_SOURCE_PRODUCTION_SOURCE_KEY };
        let mut cx = self.cx.clone();
        Box::pin(async move { run_guarded(guard, None, &mut cx, move || execute).await })
    }

    /// No execution id and no timeout, as Vue's call (`OSE:89`).
    fn execute_statement(&self, sql: String) -> LocalBoxFuture<'static, Result<(), String>> {
        let (executor, target) = (self.executor.clone(), self.target.clone());
        Box::pin(async move { executor.execute_statement(&target, sql, None, None).await.map(|_| ()) })
    }

    fn execute_in_transaction(&self, statements: Vec<String>) -> LocalBoxFuture<'static, Result<(), String>> {
        let (executor, target) = (self.executor.clone(), self.target.clone());
        Box::pin(async move { executor.execute_in_transaction(&target, statements).await })
    }
}

#[cfg(test)]
mod tests {
    //! The two gate tests need the `guards.rs` test kit, which is `pub(crate)` under `cfg(test)`, so
    //! they live here rather than in `tests/object_source_service.rs` (Review Focus 2).

    use std::sync::Arc;

    use gpui_kit::{Task, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::active_view;
    use crate::connection_dialog::modal_queue::test_support::window;
    use crate::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
    use crate::query::guards::tests::{config, ManualClock};
    use crate::query::guards::{Clock, ReadOnlyUnlocks};
    use crate::settings::editor::EditorSettingsView;
    use crate::widgets::danger_confirm::DangerConfirmDialog;

    struct NoPrompt;

    impl PasswordPrompter for NoPrompt {
        fn request(&self, _: String, _: String) -> futures::future::BoxFuture<'static, Option<PasswordAnswer>> {
            Box::pin(async { None })
        }
    }

    struct Harness {
        cx: VisualTestContext,
        executor: Executor,
        _dir: tempfile::TempDir,
    }

    /// A window with the guard globals and an executor over temp services with no connection: had
    /// the save reached it, the outcome would be `Failed` ("Connection not found"), not `Cancelled`.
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

    fn view_save(config: ConnectionConfig) -> SaveRequest {
        SaveRequest {
            config,
            database: "app".into(),
            catalog: None,
            build_schema: "public".into(),
            exec_schema: Some("public".into()),
            name: "v_users".into(),
            object_type: ObjectSourceKind::View,
            source: "SELECT id FROM users".into(),
        }
    }

    impl Harness {
        fn start(&mut self, request: SaveRequest) -> Task<SaveOutcome> {
            let executor = self.executor.clone();
            let task = self.cx.update(|_, cx| {
                cx.spawn(async move |cx| {
                    let mut ports = CoreSavePorts::new(executor, &request, cx.clone());
                    save_object_source(request, &mut ports).await
                })
            });
            self.cx.run_until_parked();
            task
        }

        fn dialog(&mut self) -> Option<gpui_kit::Entity<DangerConfirmDialog>> {
            self.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx))
        }

        fn title_and_details(&mut self) -> (String, String) {
            let dialog = self.dialog().expect("a guard prompt is open");
            self.cx.update(|_, cx| {
                let dialog = dialog.read(cx);
                (dialog.title_text(cx).to_string(), dialog.details_text().unwrap_or_default().to_string())
            })
        }

        fn escape(&mut self) {
            self.cx.simulate_keystrokes("escape");
            self.cx.run_until_parked();
        }

        fn decided(&mut self, mut task: Task<SaveOutcome>) -> Option<SaveOutcome> {
            self.cx.run_until_parked();
            (&mut task).now_or_never()
        }
    }

    /// Review Focus 2: a read-only connection asks for the unlock; Esc sends nothing.
    #[gpui_kit::test]
    fn read_only_locked_saves_nothing(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let task = h.start(view_save(config("postgres", true, false)));
        let (title, _) = h.title_and_details();
        assert_eq!(title, "Unlock writes");
        h.escape();
        assert_eq!(h.decided(task), Some(SaveOutcome::Cancelled), "the executor was never reached");
        assert!(h.dialog().is_none());
    }

    /// Review Focus 2: the production confirm names the object source editor; Esc sends nothing.
    #[gpui_kit::test]
    fn production_confirm_shows_object_source_source(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let task = h.start(view_save(config("postgres", false, true)));
        let (title, details) = h.title_and_details();
        assert_eq!(title, "Confirm production write");
        // `production.confirmDetails` with `production.sourceObjectSource`.
        assert_eq!(details, "Connection: Prod DB\nDatabase: app\nSource: Object source editor");
        h.escape();
        assert_eq!(h.decided(task), Some(SaveOutcome::Cancelled), "the executor was never reached");
        assert!(h.dialog().is_none());
    }
}
