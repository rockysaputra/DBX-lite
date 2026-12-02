//! The checks that run between "the user asked to run this SQL" and "it is sent": the port of
//! `continueExecute` (`composables/useSqlExecution.ts:241-316`) and `onDangerConfirm` (`:701-728`).
//!
//! Order, as Vue has it:
//!
//! 1. **Read-only** (`ensureReadOnlyWriteAccess`, `lib/database/readOnlyWriteAccess.ts:55-70`): a
//!    `read_only` connection that is not unlocked, with mutating SQL, asks to unlock writes for
//!    one or five minutes.
//! 2. **Redis** (`:251-285`, P5.4): with the shield on, a Redis batch that holds a blocked command toasts
//!    and cancels; a confirm-level one asks (no suppress switch) and, once confirmed, runs without the
//!    Production and Dangerous steps after the read-only recheck.
//! 3. **Production** (`:286-302`): a mutation on an active production context always asks. The
//!    dialog is not suppressible and, once confirmed, the SQL runs *without* the dangerous-SQL
//!    prompt (Vue returns after `doExecute`).
//! 4. **Dangerous SQL** (`:303-315`): `isDangerousSql` while `confirmDangerousSqlExecution` is on
//!    asks with the "do not ask again" switch. After the answer Vue checks the read-only gate again
//!    (`onDangerConfirm`), because the unlock window may have expired meanwhile.
//!
//! # The seam for the run flow (Task 6)
//!
//! ```ignore
//! let decision = guards::check_before_run(GuardRequest { sql, config, database }, cx).await;
//! if decision == GuardDecision::Proceed { /* doExecute */ }
//! ```
//!
//! `check_before_run` is a foreground future (`cx.spawn(async move |cx| ...)`); it opens its
//! dialogs through the modal queue and awaits the user. Dropping the future withdraws a dialog
//! that is still waiting. The decision is `Cancelled` for every "no": Cancel, Esc, X, an
//! unavailable window and a failed unlock the user gave up on. [`guard_steps`] is the pure
//! decision of which dialogs apply, for callers that only need to know.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::connection::AppState;
use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use futures::FutureExt as _;
use gpui_kit::{App, AppContext as _, AsyncApp, BorrowAppContext as _, Global, SharedString};

use super::rules::{is_dangerous_sql, sql_looks_like_mutation};
use super::safety::{assess_production_sql, production_context, ProductionAssessment};
use crate::i18n::{t, t_args};
use crate::redis::safety::{batch_verdict, BatchVerdict};
use crate::redis::shield::shield_on;
use crate::services::{self, Services};
use crate::settings::editor::EditorSettingsView;
use crate::widgets::danger_confirm::{enqueue_danger_confirm, DangerConfirm, DangerConfirmEvent, RadioFieldset};
use crate::workspace::title_bar::Toast;

/// `WRITE_UNLOCK_ONE_MINUTE_SECS`.
pub const WRITE_UNLOCK_ONE_MINUTE_SECS: u64 = 60;
/// `WRITE_UNLOCK_FIVE_MINUTES_SECS`.
pub const WRITE_UNLOCK_FIVE_MINUTES_SECS: u64 = 300;

// ---------------------------------------------------------------- which dialogs apply

/// One confirmation a run may need, in the order it is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardStep {
    /// Unlock writes on a read-only connection.
    ReadOnly,
    /// A mutation on a production context (carries the assessment for the dialog's details).
    Production(ProductionAssessment),
    /// Dangerous SQL with the suppress switch.
    Dangerous,
}

/// The dialogs `continueExecute` would raise for `sql` on `config` / `database`, in order.
///
/// `unlocked` is whether the connection's write window is open now; `confirm_dangerous` is
/// `confirmDangerousSqlExecution`. Production and dangerous are exclusive, as in Vue: a confirmed
/// production write runs without the dangerous-SQL prompt.
pub fn guard_steps(
    sql: &str,
    config: Option<&ConnectionConfig>,
    database: &str,
    unlocked: bool,
    confirm_dangerous: bool,
) -> Vec<GuardStep> {
    let db_type = config.map(|config| config.db_type);
    let mut steps = Vec::new();
    if config.is_some_and(|config| config.read_only) && !unlocked && sql_looks_like_mutation(sql, db_type) {
        steps.push(GuardStep::ReadOnly);
    }
    let assessment = assess_production_sql(sql, config, Some(database));
    if assessment.active && assessment.is_mutation {
        steps.push(GuardStep::Production(assessment));
    } else if is_dangerous_sql(sql, db_type) && confirm_dangerous {
        steps.push(GuardStep::Dangerous);
    }
    steps
}

// ---------------------------------------------------------------- the read-only unlock store

/// Wall-clock milliseconds (`Date.now()`); replaceable in tests.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// `Date.now()`.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64)
    }
}

/// The authoritative write gate (`api.connectionWriteUnlockState` / `api.unlockConnectionWrites`).
pub trait UnlockBackend: Send + Sync {
    /// Milliseconds left in the connection's window (0 = locked).
    fn remaining_ms(&self, connection_id: &str) -> BoxFuture<'static, Result<u64, String>>;
    /// Opens a window of `duration_secs` (60 or 300) and returns its length in milliseconds.
    fn unlock(&self, connection_id: &str, duration_secs: u64) -> BoxFuture<'static, Result<u64, String>>;
}

/// dbx-core's `WriteUnlockWindows`, the gate `execute_query` checks. Runs on the dbx-core runtime.
pub struct CoreUnlockBackend(pub Arc<AppState>);

impl UnlockBackend for CoreUnlockBackend {
    fn remaining_ms(&self, connection_id: &str) -> BoxFuture<'static, Result<u64, String>> {
        let (state, id) = (self.0.clone(), connection_id.to_string());
        run_on_runtime(async move { Ok(state.write_unlock_windows.remaining_ms(&id).await) })
    }

    fn unlock(&self, connection_id: &str, duration_secs: u64) -> BoxFuture<'static, Result<u64, String>> {
        let (state, id) = (self.0.clone(), connection_id.to_string());
        run_on_runtime(async move { state.write_unlock_windows.unlock(&id, duration_secs).await })
    }
}

fn run_on_runtime(
    work: impl std::future::Future<Output = Result<u64, String>> + Send + 'static,
) -> BoxFuture<'static, Result<u64, String>> {
    async move {
        let runtime = services::runtime()?;
        runtime.spawn(work).await.map_err(|error| error.to_string())?
    }
    .boxed()
}

/// `stores/readOnlyUnlockStore.ts`: per connection, when its write window ends. Expiry is compared
/// with the wall clock at call time, so a window never outlives its time because nothing ticked.
/// The dbx-core gate stays authoritative for actual writes.
pub struct ReadOnlyUnlocks {
    windows: HashMap<String, u64>,
    clock: Arc<dyn Clock>,
    backend: Option<Arc<dyn UnlockBackend>>,
}

impl Global for ReadOnlyUnlocks {}

impl ReadOnlyUnlocks {
    /// A store over `clock`. Without a `backend` (tests, no services) an unlock only opens the
    /// local window.
    pub fn new(clock: Arc<dyn Clock>, backend: Option<Arc<dyn UnlockBackend>>) -> Self {
        Self { windows: HashMap::new(), clock, backend }
    }

    /// Installs the app's store (system clock, dbx-core gate when services exist). Idempotent.
    pub fn install(cx: &mut App) {
        if cx.has_global::<ReadOnlyUnlocks>() {
            return;
        }
        let backend = cx
            .try_global::<Services>()
            .map(|services| Arc::new(CoreUnlockBackend(services.state.clone())) as Arc<dyn UnlockBackend>);
        cx.set_global(ReadOnlyUnlocks::new(Arc::new(SystemClock), backend));
    }

    /// `remainingMs`.
    pub fn remaining_ms(&self, connection_id: &str) -> u64 {
        self.windows.get(connection_id).map_or(0, |expires| expires.saturating_sub(self.clock.now_ms()))
    }

    /// `isUnlocked`.
    pub fn is_unlocked(&self, connection_id: &str) -> bool {
        self.remaining_ms(connection_id) > 0
    }

    /// `rememberWindow`: a positive `remaining_ms` opens the window, zero closes it.
    pub fn remember(&mut self, connection_id: &str, remaining_ms: u64) {
        if remaining_ms > 0 {
            self.windows.insert(connection_id.to_string(), self.clock.now_ms() + remaining_ms);
        } else {
            self.windows.remove(connection_id);
        }
        let now = self.clock.now_ms();
        self.windows.retain(|_, expires| *expires > now);
    }

    /// The connections whose writes are unlocked now (`unlockedConnectionIds`).
    pub fn unlocked_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.windows.keys().filter(|id| self.is_unlocked(id)).cloned().collect();
        ids.sort();
        ids
    }

    fn backend(&self) -> Option<Arc<dyn UnlockBackend>> {
        self.backend.clone()
    }
}

// ---------------------------------------------------------------- running the guard

/// What the run flow hands the guard.
#[derive(Clone)]
pub struct GuardRequest {
    /// The SQL about to be sent.
    pub sql: String,
    /// The tab's connection (`None` for a tab without one).
    pub config: Option<ConnectionConfig>,
    /// The tab's active database (`tab.database`), empty when it has none.
    pub database: String,
}

/// The guard's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardDecision {
    /// Every confirmation was given (or none applied): send the SQL.
    Proceed,
    /// The user (or an unavailable dialog) said no: do not send it.
    Cancelled,
}

/// `x || "-"`.
fn or_dash(text: &str) -> &str {
    if text.is_empty() {
        "-"
    } else {
        text
    }
}

/// Runs the guard for `request`. See the module docs for the order and the seam.
pub async fn check_before_run(request: GuardRequest, cx: &mut AsyncApp) -> GuardDecision {
    check_before_run_from(request, "production.sourceSqlEditor", cx).await
}

/// [`check_before_run`] for a caller other than the editor: `source_key` is the i18n key of the
/// `source` the dialogs name (`production.sourceQueryHistory` for a history rollback, `QH:372`).
pub async fn check_before_run_from(request: GuardRequest, source_key: &str, cx: &mut AsyncApp) -> GuardDecision {
    run_guard(request, source_key, true, cx).await
}

/// `executeWithProductionSqlGuard` (`productionExecutionGuard.ts:14-32`): the read-only unlock and the
/// production confirm, never the editor's dangerous-SQL dialog. The History rollback uses it
/// (`QueryHistory.vue:368-374`).
pub async fn check_production_sql_guard(request: GuardRequest, source_key: &str, cx: &mut AsyncApp) -> GuardDecision {
    run_guard(request, source_key, false, cx).await
}

async fn run_guard(request: GuardRequest, source_key: &str, allow_dangerous: bool, cx: &mut AsyncApp) -> GuardDecision {
    let (unlocked, confirm_dangerous, source) = cx.update(|cx| {
        let unlocked = request.config.as_ref().is_some_and(|config| {
            cx.try_global::<ReadOnlyUnlocks>().is_some_and(|unlocks| unlocks.is_unlocked(&config.id))
        });
        let confirm = allow_dangerous
            && cx.try_global::<EditorSettingsView>().is_none_or(|view| view.confirm_dangerous_sql_execution());
        (unlocked, confirm, t(cx, source_key))
    });
    let steps = guard_steps(&request.sql, request.config.as_ref(), &request.database, unlocked, confirm_dangerous);
    // `continueExecute` `:251-285`: the Redis step sits between the read-only unlock and the production
    // confirm. Only the editor's run has it (`allow_dangerous`); the production-only guard does not.
    let mut redis_pending =
        allow_dangerous && cx.update(|cx| redis_guard_applies(request.config.as_ref(), shield_on(cx)));
    for step in steps {
        if redis_pending && !matches!(step, GuardStep::ReadOnly) {
            redis_pending = false;
            match redis_step(&request, &source, cx).await {
                RedisStep::Continue => {}
                RedisStep::Done(decision) => return decision,
            }
        }
        match step {
            GuardStep::ReadOnly => {
                if !ensure_read_only_write_access(&request, &source, false, cx).await {
                    return GuardDecision::Cancelled;
                }
            }
            GuardStep::Production(assessment) => {
                return if confirm_production(&request, &assessment, &source, cx).await {
                    GuardDecision::Proceed
                } else {
                    GuardDecision::Cancelled
                };
            }
            GuardStep::Dangerous => {
                let Some(suppress) = confirm_dangerous_sql(&request, cx).await else {
                    return GuardDecision::Cancelled;
                };
                if suppress {
                    cx.update(suppress_dangerous_prompts);
                }
                // `onDangerConfirm`: the unlock window may have ended while the dialog was open.
                if !ensure_read_only_write_access(&request, &source, false, cx).await {
                    return GuardDecision::Cancelled;
                }
            }
        }
    }
    if redis_pending {
        if let RedisStep::Done(decision) = redis_step(&request, &source, cx).await {
            return decision;
        }
    }
    GuardDecision::Proceed
}

/// Whether the Redis step of `continueExecute` applies: a Redis connection while
/// `blockDangerousRedisCommands` is on (`USE:252`).
pub fn redis_guard_applies(config: Option<&ConnectionConfig>, shield_on: bool) -> bool {
    shield_on && config.is_some_and(|config| config.db_type.as_str() == "redis")
}

/// What the Redis step decided.
enum RedisStep {
    /// Every command is allowed or a plain write: the remaining steps run.
    Continue,
    /// The run is settled here (blocked, cancelled, or confirmed and cleared to run).
    Done(GuardDecision),
}

/// `USE:253-285` and `onDangerConfirm`: the batch's highest level. Blocked toasts and cancels. Confirm asks
/// (no suppress switch, the default message) and, once confirmed, rechecks the read-only unlock, then runs
/// without the Production and Dangerous steps (Vue returns to `doExecute` from the dialog).
async fn redis_step(request: &GuardRequest, source: &str, cx: &mut AsyncApp) -> RedisStep {
    match batch_verdict(&request.sql) {
        BatchVerdict::Allowed => RedisStep::Continue,
        BatchVerdict::Blocked => {
            cx.update(|cx| {
                let message = t_args(cx, "redis.blockedCommand", &[("command", "Redis")]);
                Toast::show(message, Duration::from_millis(BLOCKED_TOAST_MS), cx);
            });
            RedisStep::Done(GuardDecision::Cancelled)
        }
        BatchVerdict::Confirm => {
            let mut spec = DangerConfirm::new(request.sql.clone());
            spec.show_suppress = false;
            spec.close_on_confirm = true;
            spec.destructive = true;
            let mut ticket = cx.update(|cx| enqueue_danger_confirm(spec, cx));
            if !matches!(ticket.next().await, Some(DangerConfirmEvent::Confirmed { .. })) {
                return RedisStep::Done(GuardDecision::Cancelled);
            }
            // `onDangerConfirm`: the unlock window may have ended while the dialog was open.
            if !ensure_read_only_write_access(request, source, false, cx).await {
                return RedisStep::Done(GuardDecision::Cancelled);
            }
            RedisStep::Done(GuardDecision::Proceed)
        }
    }
}

/// `toast(t("redis.blockedCommand", ...), 5000)`.
const BLOCKED_TOAST_MS: u64 = 5000;

/// `executeWithProductionContextGuard` minus `execute` (and its SQL-file and transfer variants).
#[derive(Clone)]
pub struct ContextGuardRequest {
    pub config: Option<ConnectionConfig>,
    pub database: String,
    /// Shown in both dialogs (SQL or a summary of a non-SQL write).
    pub review_text: String,
    /// `None` skips the unlock step (transfer unlocks its target earlier).
    pub read_only_source_key: Option<&'static str>,
    pub production_source_key: &'static str,
    /// The unlock prompt shows `review_text` (`executeWithProductionContextGuard` passes it as `sql`).
    /// `false` for the SQL-file run, whose unlock shows no SQL (`SqlFileExecutionDialog.vue:442-444`
    /// calls `ensureReadOnlyWriteAccess` without `sql`); the production prompt always shows it.
    pub unlock_shows_review: bool,
}

/// `executeWithProductionContextGuard` (`productionExecutionGuard.ts:47-63`): the read-only unlock
/// with `treatAsMutation: true` (any review text on a locked read-only connection asks), then the
/// production confirm whenever `productionContextForDatabase` is active, whatever the text is.
///
/// The SQL-file variant (`SqlFileExecutionDialog.vue:441-460`) passes its own keys
/// (`readOnlyUnlock.sourceSqlFile`, `production.sourceSqlFile`); the transfer variant
/// (`transferStrategy.ts:86-97`) passes `read_only_source_key: None`.
pub async fn check_production_context_guard(request: ContextGuardRequest, cx: &mut AsyncApp) -> GuardDecision {
    let ContextGuardRequest {
        config,
        database,
        review_text,
        read_only_source_key,
        production_source_key,
        unlock_shows_review,
    } = request;
    let request = GuardRequest { sql: review_text, config, database };
    if let Some(key) = read_only_source_key {
        let source = cx.update(|cx| t(cx, key));
        // `treatAsMutation: true` asks whatever the text is, so an empty one still prompts.
        let unlock =
            if unlock_shows_review { request.clone() } else { GuardRequest { sql: String::new(), ..request.clone() } };
        if !ensure_read_only_write_access(&unlock, &source, true, cx).await {
            return GuardDecision::Cancelled;
        }
    }
    let context = production_context(request.config.as_ref(), Some(&request.database));
    if !context.active {
        return GuardDecision::Proceed;
    }
    let source = cx.update(|cx| t(cx, production_source_key));
    if confirm_production(&request, &context, &source, cx).await {
        GuardDecision::Proceed
    } else {
        GuardDecision::Cancelled
    }
}

/// `ensureReadOnlyWriteAccess({ connection, sql, source, treatAsMutation: true })` for a write that
/// is not typed SQL (the data editor's save, `useDataGridEditor.ts:1824-1829`): a read-only
/// connection that is not unlocked always asks, whatever `sql` (a change summary) says.
/// `source` is already translated (`readOnlyUnlock.sourceDataEditor`).
pub async fn ensure_write_access_for_mutation(
    config: &ConnectionConfig,
    sql: String,
    source: &str,
    cx: &mut AsyncApp,
) -> bool {
    if !config.read_only {
        return true;
    }
    if config.id.is_empty() {
        return false;
    }
    let unlocked = cx.update(|cx| cx.try_global::<ReadOnlyUnlocks>().is_some_and(|u| u.is_unlocked(&config.id)));
    if unlocked {
        return true;
    }
    let request = GuardRequest { sql, config: Some(config.clone()), database: String::new() };
    request_unlock(&request, config, source, cx).await
}

/// `productionSafetyStore.requestConfirmation` for a write that is not run through
/// [`check_before_run`] (the data editor's save, `useDataGridEditor.ts:1922-1940`): the same
/// always-asked production dialog. `request.sql` is what the dialog shows.
pub async fn confirm_production_write(
    request: GuardRequest,
    assessment: &ProductionAssessment,
    source: &str,
    cx: &mut AsyncApp,
) -> bool {
    confirm_production(&request, assessment, source, cx).await
}

/// `ensureReadOnlyWriteAccess`: true when the SQL may run, asking to unlock when it may not.
/// `treat_as_mutation` is Vue's `treatAsMutation`: the text is not classified, so a locked
/// read-only connection always asks.
async fn ensure_read_only_write_access(
    request: &GuardRequest,
    source: &str,
    treat_as_mutation: bool,
    cx: &mut AsyncApp,
) -> bool {
    let Some(config) = &request.config else { return true };
    if !config.read_only {
        return true;
    }
    if config.id.is_empty() {
        return false;
    }
    let unlocked = cx.update(|cx| cx.try_global::<ReadOnlyUnlocks>().is_some_and(|u| u.is_unlocked(&config.id)));
    if unlocked || !(treat_as_mutation || sql_looks_like_mutation(&request.sql, Some(config.db_type))) {
        return true;
    }
    request_unlock(request, config, source, cx).await
}

/// `requestUnlock`: the backend may already have a window open; otherwise ask.
async fn request_unlock(request: &GuardRequest, config: &ConnectionConfig, source: &str, cx: &mut AsyncApp) -> bool {
    let backend = cx.update(|cx| cx.try_global::<ReadOnlyUnlocks>().and_then(ReadOnlyUnlocks::backend));
    if let Some(backend) = &backend {
        // A failed state read is ignored: the backend stays the gate; continue to the dialog.
        if let Ok(remaining) = backend.remaining_ms(&config.id).await {
            remember(&config.id, remaining, cx);
            if remaining > 0 {
                return true;
            }
        }
    }
    let spec = cx.update(|cx| {
        let legend = t(cx, "readOnlyUnlock.durationLabel");
        let choices = vec![
            (WRITE_UNLOCK_ONE_MINUTE_SECS.to_string().into(), t(cx, "readOnlyUnlock.durationOneMinute")),
            (WRITE_UNLOCK_FIVE_MINUTES_SECS.to_string().into(), t(cx, "readOnlyUnlock.durationFiveMinutes")),
        ];
        let duration = cx.new(|_| RadioFieldset::new("read-only-unlock-duration", legend, choices));
        let mut spec = DangerConfirm::new(request.sql.clone());
        spec.title = Some(t(cx, "readOnlyUnlock.confirmTitle"));
        spec.message = Some(t(cx, "readOnlyUnlock.confirmMessage"));
        spec.details = Some(
            t_args(
                cx,
                "readOnlyUnlock.confirmDetails",
                &[("connection", or_dash(&config.name)), ("source", or_dash(source))],
            )
            .to_string(),
        );
        spec.confirm_label = Some(t(cx, "readOnlyUnlock.confirmAction"));
        spec.close_on_confirm = false;
        spec.options = Some(duration);
        spec
    });
    let mut ticket = cx.update(|cx| enqueue_danger_confirm(spec, cx));
    loop {
        let Some(DangerConfirmEvent::Confirmed { option, .. }) = ticket.next().await else { return false };
        let secs = option
            .and_then(|option| option.parse::<u64>().ok())
            .filter(|secs| matches!(*secs, WRITE_UNLOCK_ONE_MINUTE_SECS | WRITE_UNLOCK_FIVE_MINUTES_SECS))
            .unwrap_or(WRITE_UNLOCK_ONE_MINUTE_SECS);
        let unlocked = match &backend {
            Some(backend) => backend.unlock(&config.id, secs).await,
            None => Ok(secs * 1000),
        };
        match unlocked {
            Ok(remaining) => {
                remember(&config.id, remaining, cx);
                ticket.close(cx);
                return true;
            }
            // Keep the dialog open so the user can retry or cancel.
            Err(_) => continue,
        }
    }
}

fn remember(connection_id: &str, remaining_ms: u64, cx: &mut AsyncApp) {
    cx.update(|cx| {
        if cx.has_global::<ReadOnlyUnlocks>() {
            cx.update_global::<ReadOnlyUnlocks, _>(|unlocks, _| unlocks.remember(connection_id, remaining_ms));
        }
    });
}

/// The production confirmation (`AppDialogs.vue:190-199`). Always asks; closes after the answer.
async fn confirm_production(
    request: &GuardRequest,
    assessment: &ProductionAssessment,
    source: &str,
    cx: &mut AsyncApp,
) -> bool {
    let connection = request.config.as_ref().map_or("", |config| config.name.as_str());
    let databases = assessment.databases.join(", ");
    let database = if databases.is_empty() { request.database.as_str() } else { databases.as_str() };
    let spec = cx.update(|cx| {
        let mut spec = DangerConfirm::new(request.sql.clone());
        spec.title = Some(t(cx, "production.confirmTitle"));
        spec.message = Some(t(cx, "production.confirmMessage"));
        spec.details = Some(
            t_args(
                cx,
                "production.confirmDetails",
                &[("connection", or_dash(connection)), ("database", or_dash(database)), ("source", or_dash(source))],
            )
            .to_string(),
        );
        spec.confirm_label = Some(t(cx, "production.confirmAction"));
        spec.close_on_confirm = false;
        spec
    });
    let mut ticket = cx.update(|cx| enqueue_danger_confirm(spec, cx));
    let confirmed = matches!(ticket.next().await, Some(DangerConfirmEvent::Confirmed { .. }));
    if confirmed {
        ticket.close(cx);
    }
    confirmed
}

/// The dangerous-SQL confirmation. `Some(suppress)` when confirmed.
async fn confirm_dangerous_sql(request: &GuardRequest, cx: &mut AsyncApp) -> Option<bool> {
    let mut spec = DangerConfirm::new(request.sql.clone());
    spec.show_suppress = true;
    let mut ticket = cx.update(|cx| enqueue_danger_confirm(spec, cx));
    match ticket.next().await {
        Some(DangerConfirmEvent::Confirmed { suppress, .. }) => Some(suppress),
        _ => None,
    }
}

/// `updateEditorSettings({ confirmDangerousSqlExecution: false })` and its save. The setting
/// changes now; the SQLite write runs on the dbx-core runtime, never on the UI thread.
pub fn suppress_dangerous_prompts(cx: &mut App) {
    if !cx.has_global::<EditorSettingsView>() {
        return;
    }
    cx.update_global::<EditorSettingsView, _>(|view, _| view.set_confirm_dangerous_sql_execution(false));
    let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else { return };
    let view = cx.global::<EditorSettingsView>().clone();
    let runtime = match services::runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("DBX_GPUI editor-settings-save-error {error}");
            return;
        }
    };
    runtime.spawn(async move {
        if let Err(error) = view.save_async(&storage).await {
            // Vue toasts the save failure; the in-memory choice stays for this session.
            eprintln!("DBX_GPUI editor-settings-save-error {error}");
        }
    });
}

/// A short label for diagnostics (never the SQL or a secret).
#[allow(dead_code)]
fn step_name(step: &GuardStep) -> SharedString {
    match step {
        GuardStep::ReadOnly => "read-only".into(),
        GuardStep::Production(_) => "production".into(),
        GuardStep::Dangerous => "dangerous".into(),
    }
}

/// Also the guard test kit of `query::guarded` (`config`, `ManualClock`, `FakeBackend`).
#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Mutex;

    use gpui_kit::{TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};
    use crate::connection_dialog::modal_queue::{active_view, has_active};
    use crate::widgets::danger_confirm::DangerConfirmDialog;

    pub(crate) fn config(db_type: &str, read_only: bool, is_production: bool) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1",
            "name": "Prod DB",
            "db_type": db_type,
            "host": "localhost",
            "port": 5432,
            "username": "tester",
            "password": "",
            "database": "app",
            "read_only": read_only,
            "is_production": is_production,
        }))
        .unwrap()
    }

    #[derive(Default)]
    pub(crate) struct ManualClock(AtomicU64);

    impl ManualClock {
        pub(crate) fn advance(&self, ms: u64) {
            self.0.fetch_add(ms, Ordering::SeqCst);
        }
    }

    impl Clock for Arc<ManualClock> {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst) + 1_000_000
        }
    }

    /// A gate that remembers windows by the manual clock and can be told to fail unlocking.
    #[derive(Default)]
    pub(crate) struct FakeBackend {
        pub(crate) remaining: Mutex<u64>,
        pub(crate) fail_unlock: AtomicBool,
        pub(crate) unlocks: Mutex<Vec<u64>>,
    }

    impl UnlockBackend for Arc<FakeBackend> {
        fn remaining_ms(&self, _: &str) -> BoxFuture<'static, Result<u64, String>> {
            let remaining = *self.remaining.lock().unwrap();
            async move { Ok(remaining) }.boxed()
        }

        fn unlock(&self, _: &str, secs: u64) -> BoxFuture<'static, Result<u64, String>> {
            self.unlocks.lock().unwrap().push(secs);
            let fail = self.fail_unlock.swap(false, Ordering::SeqCst);
            async move {
                if fail {
                    Err("gate unavailable".to_string())
                } else {
                    Ok(secs * 1000)
                }
            }
            .boxed()
        }
    }

    struct Harness {
        cx: VisualTestContext,
        clock: Arc<ManualClock>,
    }

    fn harness(cx: &mut TestAppContext, backend: Option<Arc<FakeBackend>>) -> Harness {
        let mut cx = window(cx);
        let clock = Arc::new(ManualClock::default());
        let store_clock: Arc<dyn Clock> = Arc::new(clock.clone());
        let backend = backend.map(|backend| Arc::new(backend) as Arc<dyn UnlockBackend>);
        cx.update(|_, cx| {
            cx.set_global(ReadOnlyUnlocks::new(store_clock, backend));
            cx.set_global(EditorSettingsView::defaults());
        });
        Harness { cx, clock }
    }

    impl Harness {
        fn run(&mut self, sql: &str, config: ConnectionConfig) -> gpui_kit::Task<GuardDecision> {
            let request = GuardRequest { sql: sql.to_string(), config: Some(config), database: "app".into() };
            let task = self.cx.update(|_, cx| cx.spawn(async move |cx| check_before_run(request, cx).await));
            self.cx.run_until_parked();
            task
        }

        fn dialog_open(&mut self) -> bool {
            self.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx)).is_some()
        }

        fn title(&mut self) -> String {
            let dialog = self.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx)).expect("a dialog is open");
            self.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string())
        }

        fn click(&mut self, selector: &'static str) {
            click(&mut self.cx, selector);
        }

        fn decided(&mut self, mut task: gpui_kit::Task<GuardDecision>) -> Option<GuardDecision> {
            self.cx.run_until_parked();
            (&mut task).now_or_never()
        }
    }

    // ---- guard_steps

    #[test]
    fn guard_steps_follow_vue_order() {
        // A production write on a read-only connection asks twice: unlock, then production.
        let steps = guard_steps("delete from t", Some(&config("postgres", true, true)), "app", false, true);
        assert_eq!(steps.len(), 2, "{steps:?}");
        assert_eq!(steps[0], GuardStep::ReadOnly);
        assert!(matches!(&steps[1], GuardStep::Production(a) if a.active && a.is_mutation));

        // A confirmed production write runs without the dangerous-SQL prompt (Vue returns after
        // `doExecute`), so Dangerous never follows Production.
        assert!(!steps.contains(&GuardStep::Dangerous));

        // Read-only, then dangerous.
        let steps = guard_steps("drop table t", Some(&config("postgres", true, false)), "app", false, true);
        assert_eq!(steps, [GuardStep::ReadOnly, GuardStep::Dangerous]);
    }

    #[test]
    fn guard_steps_skip_what_does_not_apply() {
        let plain = config("postgres", false, false);
        assert!(guard_steps("select 1", Some(&plain), "app", false, true).is_empty());
        assert_eq!(guard_steps("delete from t", Some(&plain), "app", false, true), [GuardStep::Dangerous]);
        // The setting off silences dangerous SQL but not production.
        assert!(guard_steps("delete from t", Some(&plain), "app", false, false).is_empty());
        let production = config("postgres", false, true);
        assert!(matches!(
            guard_steps("delete from t", Some(&production), "app", false, false)[..],
            [GuardStep::Production(_)]
        ));
        // A production SELECT does not ask.
        assert!(guard_steps("select 1", Some(&production), "app", false, true).is_empty());
        // Unlocked: no unlock step.
        let read_only = config("postgres", true, false);
        assert!(guard_steps("insert into t values (1)", Some(&read_only), "app", true, true).is_empty());
        assert_eq!(
            guard_steps("insert into t values (1)", Some(&read_only), "app", false, true),
            [GuardStep::ReadOnly]
        );
        // No connection: nothing to ask beyond dangerous SQL.
        assert!(guard_steps("select 1", None, "", false, true).is_empty());
    }

    // ---- ReadOnlyUnlocks

    #[test]
    fn unlock_window_expires_with_the_clock() {
        let clock = Arc::new(ManualClock::default());
        let mut unlocks = ReadOnlyUnlocks::new(Arc::new(clock.clone()), None);
        assert!(!unlocks.is_unlocked("c1"));
        unlocks.remember("c1", 60_000);
        assert!(unlocks.is_unlocked("c1"));
        assert_eq!(unlocks.remaining_ms("c1"), 60_000);
        clock.advance(59_999);
        assert!(unlocks.is_unlocked("c1"));
        clock.advance(1);
        assert!(!unlocks.is_unlocked("c1"));
        assert_eq!(unlocks.remaining_ms("c1"), 0);
        unlocks.remember("c1", 5_000);
        unlocks.remember("c1", 0);
        assert!(unlocks.unlocked_ids().is_empty());
    }

    // ---- check_before_run
    /// The History rollback guard (`executeWithProductionSqlGuard`, `productionExecutionGuard.ts:14-32`)
    /// has no dangerous-SQL dialog: a `DELETE` without `WHERE` on a plain connection runs unasked, a
    /// production write still asks.
    #[gpui_kit::test]
    fn rollback_guard_skips_the_dangerous_sql_dialog(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let run = |h: &mut Harness, sql: &str, config: ConnectionConfig| {
            let request = GuardRequest { sql: sql.to_string(), config: Some(config), database: "app".into() };
            let task = h.cx.update(|_, cx| {
                cx.spawn(async move |cx| check_production_sql_guard(request, "production.sourceQueryHistory", cx).await)
            });
            h.cx.run_until_parked();
            task
        };
        let task = run(&mut h, "delete from t", config("postgres", false, false));
        assert!(!h.dialog_open(), "no dangerous-SQL dialog");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));

        let task = run(&mut h, "delete from t", config("postgres", false, true));
        assert!(h.dialog_open());
        assert_eq!(h.title(), "Confirm production write");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn delete_asks_before_running(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let plain = config("postgres", false, false);

        let mut task = h.run("delete from t", plain.clone());
        assert!(h.dialog_open(), "the dangerous-SQL dialog is open");
        assert_eq!(h.title(), "Dangerous Operation");
        assert!(h.cx.debug_bounds("danger-suppress-row").is_some());
        // No execution yet: the guard has not decided.
        assert!((&mut task).now_or_never().is_none());
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));

        let task = h.run("delete from t", plain);
        assert!(h.dialog_open());
        h.click("danger-confirm-cancel");
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
        assert!(!h.cx.update(|_, cx| has_active(cx)));
    }

    #[gpui_kit::test]
    fn suppress_toggle_turns_setting_off(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let plain = config("postgres", false, false);

        let task = h.run("delete from t", plain.clone());
        h.click("danger-confirm-suppress");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        assert!(!h.cx.update(|_, cx| cx.global::<EditorSettingsView>().confirm_dangerous_sql_execution()));

        // The next delete runs without asking.
        let task = h.run("delete from t", plain);
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn cancel_with_the_switch_on_keeps_asking(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let plain = config("postgres", false, false);
        let task = h.run("delete from t", plain.clone());
        h.click("danger-confirm-suppress");
        h.click("danger-confirm-cancel");
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
        assert!(h.cx.update(|_, cx| cx.global::<EditorSettingsView>().confirm_dangerous_sql_execution()));
    }

    #[gpui_kit::test]
    fn production_write_asks_every_time(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        // Even with confirmDangerousSqlExecution = false.
        h.cx.update(|_, cx| {
            cx.update_global::<EditorSettingsView, _>(|view, _| view.set_confirm_dangerous_sql_execution(false))
        });
        let production = config("postgres", false, true);
        for _ in 0..2 {
            let task = h.run("insert into t values (1)", production.clone());
            assert!(h.dialog_open(), "production writes always ask");
            assert_eq!(h.title(), "Confirm production write");
            // Not suppressible, and the details name the connection.
            assert!(h.cx.debug_bounds("danger-suppress-row").is_none());
            assert!(h.cx.debug_bounds("danger-details").is_some());
            h.click("danger-confirm-confirm");
            assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
            assert!(!h.dialog_open(), "the owner closed it after confirming");
        }
        let task = h.run("insert into t values (1)", production);
        h.click("danger-confirm-cancel");
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
    }

    #[gpui_kit::test]
    fn production_select_does_not_ask(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.run("select * from t", config("postgres", false, true));
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn read_only_select_runs(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.run("select * from t", config("postgres", true, false));
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn read_only_write_needs_unlock(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let read_only = config("postgres", true, false);

        let task = h.run("insert into t values (1)", read_only.clone());
        assert!(h.dialog_open());
        assert_eq!(h.title(), "Unlock writes");
        // The duration fieldset, one minute selected by default.
        assert!(h.cx.debug_bounds("read-only-unlock-duration-60").is_some());
        assert!(h.cx.debug_bounds("read-only-unlock-duration-300").is_some());
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        assert!(h.cx.update(|_, cx| cx.global::<ReadOnlyUnlocks>().is_unlocked("c1")));
        assert!(!h.dialog_open());

        // Unlocked for a minute: writes run without asking.
        let task = h.run("insert into t values (1)", read_only.clone());
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));

        // With a fake clock, after 60 s it asks again.
        h.clock.advance(59_000);
        let task = h.run("insert into t values (1)", read_only.clone());
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        h.clock.advance(1_000);
        let task = h.run("insert into t values (1)", read_only);
        assert!(h.dialog_open(), "the window ended");
        h.click("danger-confirm-cancel");
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
    }

    #[gpui_kit::test]
    fn five_minute_unlock_outlives_one_minute(cx: &mut TestAppContext) {
        let backend = Arc::new(FakeBackend::default());
        let mut h = harness(cx, Some(backend.clone()));
        let read_only = config("postgres", true, false);
        let task = h.run("insert into t values (1)", read_only.clone());
        h.click("read-only-unlock-duration-300");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        assert_eq!(*backend.unlocks.lock().unwrap(), [300]);
        h.clock.advance(61_000);
        let task = h.run("insert into t values (1)", read_only);
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn failed_unlock_keeps_the_dialog_open_for_a_retry(cx: &mut TestAppContext) {
        let backend = Arc::new(FakeBackend::default());
        backend.fail_unlock.store(true, Ordering::SeqCst);
        let mut h = harness(cx, Some(backend.clone()));
        let task = h.run("insert into t values (1)", config("postgres", true, false));
        h.click("danger-confirm-confirm");
        assert!(h.dialog_open(), "the unlock failed: stay open");
        assert!(!h.cx.update(|_, cx| cx.global::<ReadOnlyUnlocks>().is_unlocked("c1")));
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        assert_eq!(backend.unlocks.lock().unwrap().len(), 2);
    }

    #[gpui_kit::test]
    fn an_open_backend_window_skips_the_dialog(cx: &mut TestAppContext) {
        let backend = Arc::new(FakeBackend::default());
        *backend.remaining.lock().unwrap() = 30_000;
        let mut h = harness(cx, Some(backend));
        let task = h.run("insert into t values (1)", config("postgres", true, false));
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        assert!(h.cx.update(|_, cx| cx.global::<ReadOnlyUnlocks>().is_unlocked("c1")));
    }

    #[gpui_kit::test]
    fn production_write_on_read_only_connection_asks_twice_in_order(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let both = config("postgres", true, true);
        let task = h.run("update t set a = 1", both);
        assert_eq!(h.title(), "Unlock writes");
        h.click("danger-confirm-confirm");
        assert!(h.dialog_open());
        assert_eq!(h.title(), "Confirm production write");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn dropping_the_guard_withdraws_the_dialog(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.run("delete from t", config("postgres", false, false));
        assert!(h.dialog_open());
        drop(task);
        h.cx.run_until_parked();
        // The abandoned dialog is swept by the modal queue's sweeper (`modal_queue::sweep`).
        h.cx.update(|_, cx| crate::connection_dialog::modal_queue::sweep(cx));
        h.cx.run_until_parked();
        assert!(!h.dialog_open());
    }

    // ---- the Redis step (P5.4 Task 4)

    fn redis(read_only: bool, production: bool) -> ConnectionConfig {
        config("redis", read_only, production)
    }

    fn toast(h: &mut Harness) -> Option<String> {
        h.cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
    }

    #[test]
    fn redis_guard_applies_only_to_redis_with_the_shield_on() {
        assert!(redis_guard_applies(Some(&redis(false, false)), true));
        assert!(!redis_guard_applies(Some(&redis(false, false)), false));
        assert!(!redis_guard_applies(Some(&config("postgres", false, false)), true));
        assert!(!redis_guard_applies(None, true));
    }

    #[gpui_kit::test]
    fn blocked_batch_toasts_literal_redis_5000ms_and_cancels(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.run("GET a\nFLUSHALL", redis(false, false));
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
        let expected = h.cx.update(|_, cx| t_args(cx, "redis.blockedCommand", &[("command", "Redis")]).to_string());
        assert!(expected.contains("Redis"), "{expected}");
        assert_eq!(toast(&mut h), Some(expected));
        h.cx.executor().advance_clock(Duration::from_millis(4_900));
        h.cx.run_until_parked();
        assert!(toast(&mut h).is_some(), "still shown before 5000 ms");
        h.cx.executor().advance_clock(Duration::from_millis(200));
        h.cx.run_until_parked();
        assert_eq!(toast(&mut h), None, "gone after 5000 ms");
    }

    #[gpui_kit::test]
    fn blocked_wins_over_an_earlier_confirm(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.run("DEL a\nKEYS *", redis(false, false));
        assert!(!h.dialog_open(), "no dialog: the batch is blocked");
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
        assert!(toast(&mut h).is_some());
    }

    #[gpui_kit::test]
    fn confirm_batch_asks_without_suppress_toggle_and_with_the_default_message(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let mut task = h.run("DEL a", redis(false, false));
        assert!(h.dialog_open());
        assert_eq!(h.title(), "Dangerous Operation");
        assert!(h.cx.debug_bounds("danger-suppress-row").is_none(), "Redis has no suppress toggle");
        assert!((&mut task).now_or_never().is_none());
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        // Declining runs nothing.
        let task = h.run("DEL a", redis(false, false));
        h.click("danger-confirm-cancel");
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
    }

    #[gpui_kit::test]
    fn confirm_then_runs_skipping_production(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.run("DEL a", redis(false, true));
        assert_eq!(h.title(), "Dangerous Operation");
        h.click("danger-confirm-confirm");
        // Vue returns to `doExecute` from the dialog: no production prompt follows.
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn confirm_rechecks_read_only_after_the_dialog(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        h.cx.update(|_, cx| cx.update_global::<ReadOnlyUnlocks, _>(|unlocks, _| unlocks.remember("c1", 30_000)));
        let task = h.run("DEL a", redis(true, false));
        assert_eq!(h.title(), "Dangerous Operation", "unlocked: straight to the Redis dialog");
        // The unlock window ends while the dialog is open.
        h.clock.advance(31_000);
        h.click("danger-confirm-confirm");
        assert_eq!(h.title(), "Unlock writes", "the recheck asks again");
        h.click("danger-confirm-cancel");
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
    }

    #[gpui_kit::test]
    fn allowed_and_write_batches_continue_to_production(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        // Allowed: the Redis step has nothing to say and the run goes on to the remaining steps (none on a
        // plain connection). The production step reads Redis text through the SQL classifier, as Vue does.
        let task = h.run("GET a\nHGETALL h", redis(false, false));
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        // A plain write is not a Redis confirm: the production dialog follows.
        let task = h.run("SET a 1", redis(false, true));
        assert_eq!(h.title(), "Confirm production write");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        // A write on a plain connection runs.
        let task = h.run("SET a 1", redis(false, false));
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn shield_off_skips_the_redis_step(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        h.cx.update(|_, cx| crate::redis::shield::set_shield(false, cx));
        for sql in ["FLUSHALL", "DEL a"] {
            let task = h.run(sql, redis(false, false));
            assert!(!h.dialog_open(), "{sql}");
            assert_eq!(h.decided(task), Some(GuardDecision::Proceed), "{sql}");
        }
        assert_eq!(toast(&mut h), None);
        // The shield being off does not skip production.
        let task = h.run("DEL a", redis(false, true));
        assert_eq!(h.title(), "Confirm production write");
        h.click("danger-confirm-cancel");
        assert_eq!(h.decided(task), Some(GuardDecision::Cancelled));
    }

    #[gpui_kit::test]
    fn order_is_readonly_then_redis_then_production(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.run("DEL a", redis(true, true));
        assert_eq!(h.title(), "Unlock writes");
        h.click("danger-confirm-confirm");
        assert_eq!(h.title(), "Dangerous Operation");
        h.click("danger-confirm-confirm");
        assert!(!h.dialog_open(), "production is skipped after the Redis confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
        // A write batch reaches production after the unlock (the previous window has ended).
        h.clock.advance(61_000);
        let task = h.run("SET a 1", redis(true, true));
        assert_eq!(h.title(), "Unlock writes");
        h.click("danger-confirm-confirm");
        assert_eq!(h.title(), "Confirm production write");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }

    #[gpui_kit::test]
    fn non_redis_connections_are_unaffected(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        for db_type in ["postgres", "mysql", "mongodb"] {
            let task = h.run("FLUSHALL", config(db_type, false, false));
            assert!(!h.dialog_open(), "{db_type}");
            assert_eq!(h.decided(task), Some(GuardDecision::Proceed), "{db_type}");
        }
        assert_eq!(toast(&mut h), None);
    }

    #[gpui_kit::test]
    fn the_production_only_guard_has_no_redis_step(cx: &mut TestAppContext) {
        // The History rollback path (`executeWithProductionSqlGuard`) never had it.
        let mut h = harness(cx, None);
        let request = GuardRequest { sql: "FLUSHALL".into(), config: Some(redis(false, false)), database: "0".into() };
        let task = h.cx.update(|_, cx| {
            cx.spawn(async move |cx| check_production_sql_guard(request, "production.sourceQueryHistory", cx).await)
        });
        h.cx.run_until_parked();
        assert!(!h.dialog_open());
        assert_eq!(h.decided(task), Some(GuardDecision::Proceed));
    }
}
