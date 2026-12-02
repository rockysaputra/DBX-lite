//! The guarded executor: the one entry every write outside the SQL editor's run flow goes through
//! (sidebar and Object Browser actions, structure apply, source save, SQL files, transfer, ER sync).
//!
//! - [`run_guarded`] runs a [`WriteGuard`] (the read-only unlock and the production confirm, never the
//!   editor's dangerous-SQL dialog), honours a [`DangerRun`]'s cancel-before-dispatch, marks it
//!   dispatched and awaits the caller's `execute`.
//! - [`run_guarded_sql`] is the common case, `executeTreeNodeSqlWithProductionGuard`
//!   (`SidebarTreeRuntimeHost.vue:3031-3070`): one SQL text on one connection through a [`SqlRunner`].
//! - [`DangerRun`] is `beginDangerRunningExecution` (`useSidebarTableMutationRuntime.ts:344-429`):
//!   the execution id of one running destructive statement and its Cancel Query button.
//!
//! The guard prompts open in the overlay prompt layer (ruling R6), above an object confirm in the
//! dialog layer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use futures::channel::oneshot;
use futures::future::{self, Either, LocalBoxFuture, Shared};
use futures::stream::{FuturesUnordered, StreamExt as _};
use futures::FutureExt as _;
use gpui_kit::AsyncApp;

use super::executor::{statement_outcomes, Executor, MultiOptions, QueryTarget};
use super::guards::{
    check_production_context_guard, check_production_sql_guard, ContextGuardRequest, GuardDecision, GuardRequest,
};
use crate::objects::batch::{BatchProgress, StatementOutcome};

/// `DANGER_OPERATION_CANCELLED_BEFORE_DISPATCH_MESSAGE` (`useSidebarTableMutationRuntime.ts:332`).
pub const CANCELLED_BEFORE_DISPATCH: &str = "Operation cancelled before it was sent to the database.";
/// `CANCEL_QUERY_MAX_ATTEMPTS` (`useSidebarTableMutationRuntime.ts:254`).
pub const CANCEL_QUERY_MAX_ATTEMPTS: usize = 5;
/// `CANCEL_QUERY_OVERALL_TIMEOUT_MS` (`useSidebarTableMutationRuntime.ts:261`).
pub const CANCEL_QUERY_OVERALL_TIMEOUT: Duration = Duration::from_millis(10_000);
/// `CANCEL_QUERY_PER_ATTEMPT_TIMEOUT_MS` = `floor(10_000 / 5)`.
const CANCEL_QUERY_PER_ATTEMPT_TIMEOUT: Duration = Duration::from_millis(10_000 / CANCEL_QUERY_MAX_ATTEMPTS as u64);

// ---------------------------------------------------------------- the guard

/// Which Vue guard runs before the write.
pub enum WriteGuard {
    /// `executeWithProductionSqlGuard`: `check_production_sql_guard(request, source_key)`.
    Sql { request: GuardRequest, source_key: &'static str },
    /// `executeWithProductionContextGuard`: `check_production_context_guard`.
    Context(ContextGuardRequest),
}

/// The outcome of a guarded write. `Cancelled` = a guard dialog was refused (Esc, X, Cancel, no window):
/// nothing was sent. `Failed` carries the scrubbed error text.
#[derive(Debug, PartialEq)]
pub enum Guarded<T> {
    Cancelled,
    Done(T),
    Failed(String),
}

/// Runs `guard`; on Proceed, honours `run`'s cancel-before-dispatch, marks it dispatched and awaits `execute`.
/// Callers with their own execution path (structure apply, Informix source save in a transaction) use this.
///
/// - A cancel before the guard skips it (`runDangerOperation`, `TM:461`); a cancel while a guard dialog
///   was open stops the write after it (`isCancelledBeforeDispatch`, `RH:3063-3065`). Both are
///   `Failed(CANCELLED_BEFORE_DISPATCH)` and `execute` is never called.
/// - `run` is marked settled on every return, so a later Cancel Query sends nothing.
pub async fn run_guarded<T: 'static>(
    guard: WriteGuard,
    run: Option<Rc<DangerRun>>,
    cx: &mut AsyncApp,
    execute: impl FnOnce() -> LocalBoxFuture<'static, Result<T, String>>,
) -> Guarded<T> {
    let outcome = guarded_inner(guard, run.as_deref(), cx, execute).await;
    if let Some(run) = &run {
        run.mark_settled();
    }
    outcome
}

async fn guarded_inner<T: 'static>(
    guard: WriteGuard,
    run: Option<&DangerRun>,
    cx: &mut AsyncApp,
    execute: impl FnOnce() -> LocalBoxFuture<'static, Result<T, String>>,
) -> Guarded<T> {
    let cancelled_before_dispatch = |run: Option<&DangerRun>| run.is_some_and(DangerRun::cancelled_before_dispatch);
    if cancelled_before_dispatch(run) {
        return Guarded::Failed(CANCELLED_BEFORE_DISPATCH.to_string());
    }
    let decision = match guard {
        WriteGuard::Sql { request, source_key } => check_production_sql_guard(request, source_key, cx).await,
        WriteGuard::Context(request) => check_production_context_guard(request, cx).await,
    };
    if decision == GuardDecision::Cancelled {
        return Guarded::Cancelled;
    }
    if cancelled_before_dispatch(run) {
        return Guarded::Failed(CANCELLED_BEFORE_DISPATCH.to_string());
    }
    if let Some(run) = run {
        run.mark_dispatched();
    }
    match execute().await {
        Ok(value) => Guarded::Done(value),
        Err(error) => Guarded::Failed(error),
    }
}

// ---------------------------------------------------------------- one SQL text

/// `api.executeQuery` vs `api.executeScript` (RH:3067).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardedSqlMode {
    Query { timeout_secs: u64 },
    Script,
}

/// The common case: one SQL text on one connection (`executeTreeNodeSqlWithProductionGuard`).
#[derive(Clone)]
pub struct GuardedSql {
    /// The saved config (read_only, is_production, production databases).
    pub config: ConnectionConfig,
    pub database: String,
    pub schema: Option<String>,
    pub sql: String,
    /// `"production.sourceSidebar"` | `"production.sourceObjectBrowser"` | `"production.sourceExtension"` | ...
    pub source_key: &'static str,
    pub mode: GuardedSqlMode,
}

/// `backendErrors.jdbc.operationTimedOut`: the structured JDBC / agent timeout (`queryError.ts:20`).
const OPERATION_TIMED_OUT: &str = "backendErrors.jdbc.operationTimedOut";

/// The structured half of a failed statement, `normalizeBackendError(error)` reduced to what
/// `isQueryTimeoutErrorMessage` reads (`lib/sql/queryError.ts:19-23`): the message key and its `stage`
/// parameter. It holds no backend text, so no secret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FailureCode {
    pub message_key: String,
    /// `messageParams.stage`, lower-cased.
    pub stage: Option<String>,
}

/// A failed [`SqlRunner::execute_detailed`]: the scrubbed message and, when the backend sent one,
/// its structured code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunFailure {
    pub message: String,
    pub code: Option<FailureCode>,
}

impl From<String> for RunFailure {
    fn from(message: String) -> Self {
        Self { message, code: None }
    }
}

/// `isQueryTimeoutErrorMessage(message, backendError)` (`lib/sql/queryError.ts:19-43`): a structured
/// `operationTimedOut` decides by its stage (`execute` / `fetch`); anything else by the message.
pub fn is_query_timeout_failure(message: &str, code: Option<&FailureCode>) -> bool {
    match code.filter(|code| code.message_key == OPERATION_TIMED_OUT) {
        Some(code) => matches!(code.stage.as_deref(), Some("execute" | "fetch")),
        None => super::result_pane::is_query_timeout_message(message, None),
    }
}

/// What runs the SQL; `Executor` in the app, a fake in tests.
pub trait SqlRunner: 'static {
    /// [`Self::execute_detailed`] with the message only.
    fn execute(
        &self,
        target: &QueryTarget,
        sql: String,
        execution_id: Option<String>,
        timeout_secs: Option<u64>,
    ) -> LocalBoxFuture<'static, Result<i64, String>> {
        self.execute_detailed(target, sql, execution_id, timeout_secs)
            .map(|result| result.map_err(|failure| failure.message))
            .boxed_local()
    }
    /// `api.executeQuery(.., executionId, { timeoutSecs })`: the affected rows, or the failure with
    /// its structured code (what Vue's `catch` reads through `normalizeBackendError`, `TM:507-508`).
    fn execute_detailed(
        &self,
        target: &QueryTarget,
        sql: String,
        execution_id: Option<String>,
        timeout_secs: Option<u64>,
    ) -> LocalBoxFuture<'static, Result<i64, RunFailure>>;
    fn execute_script(&self, target: &QueryTarget, sql: String) -> LocalBoxFuture<'static, Result<i64, String>>;
    /// `api.cancelQuery`: true when the backend cancelled a registered execution. Never fails.
    fn cancel(&self, execution_id: &str) -> LocalBoxFuture<'static, bool>;
    /// `api.executeMultiWithProgress(connectionId, database, sql, onProgress)` (`RH:3364`): the
    /// statements of `sql` as one batch (no schema or catalog, whatever `target` holds; no timeout;
    /// stop at the first error), one outcome
    /// per result; `on_progress` gets each finished statement on the UI thread.
    fn execute_multi(
        &self,
        target: &QueryTarget,
        sql: String,
        on_progress: Rc<dyn Fn(BatchProgress)>,
    ) -> LocalBoxFuture<'static, Result<Vec<StatementOutcome>, String>>;
}

impl SqlRunner for Executor {
    fn execute_detailed(
        &self,
        target: &QueryTarget,
        sql: String,
        execution_id: Option<String>,
        timeout_secs: Option<u64>,
    ) -> LocalBoxFuture<'static, Result<i64, RunFailure>> {
        let (this, target) = (self.clone(), target.clone());
        async move { this.execute_statement_detailed(&target, sql, execution_id, timeout_secs).await }.boxed_local()
    }

    fn execute_script(&self, target: &QueryTarget, sql: String) -> LocalBoxFuture<'static, Result<i64, String>> {
        let (this, target) = (self.clone(), target.clone());
        async move { Executor::execute_script(&this, &target, sql).await }.boxed_local()
    }

    /// `api.cancelQuery(executionId).catch(() => false)`.
    fn cancel(&self, execution_id: &str) -> LocalBoxFuture<'static, bool> {
        let (this, execution_id) = (self.clone(), execution_id.to_string());
        async move { Executor::cancel(&this, &execution_id).await.unwrap_or(false) }.boxed_local()
    }

    /// The backend reports progress from a dbx-core thread; it crosses to this future through a
    /// channel and reaches `on_progress` here, before and after the batch settles.
    fn execute_multi(
        &self,
        target: &QueryTarget,
        sql: String,
        on_progress: Rc<dyn Fn(BatchProgress)>,
    ) -> LocalBoxFuture<'static, Result<Vec<StatementOutcome>, String>> {
        let (this, target) = (self.clone(), multi_target(target));
        async move {
            let (sender, mut receiver) = futures::channel::mpsc::unbounded::<BatchProgress>();
            let run = this.execute_multi_statements(&target, sql, MultiOptions::default(), move |progress| {
                let _ = sender.unbounded_send(BatchProgress {
                    completed: progress.completed,
                    total: progress.total,
                    success: progress.success,
                });
            });
            let mut run = Box::pin(run);
            let results = loop {
                match future::select(run, receiver.next()).await {
                    Either::Left((results, _)) => break results,
                    Either::Right((Some(progress), pending)) => {
                        on_progress(progress);
                        run = pending;
                    }
                    // Every sender is gone: only the batch is left to wait for.
                    Either::Right((None, pending)) => break pending.await,
                }
            };
            // Progress sent just before the batch settled.
            while let Ok(progress) = receiver.try_recv() {
                on_progress(progress);
            }
            results.map(|results| statement_outcomes(&results))
        }
        .boxed_local()
    }
}

/// The target `SqlRunner::execute_multi` runs on: Vue's `executeMultiWithProgress(connectionId,
/// database, sql, onProgress)` (`RH:3364`) sends no schema and no catalog.
fn multi_target(target: &QueryTarget) -> QueryTarget {
    QueryTarget { schema: None, catalog: None, ..target.clone() }
}

/// `WriteGuard::Sql` + the runner; returns affected rows.
///
/// With a [`DangerRun`], a failed query also records its structured code on the run
/// ([`DangerRun::failure_code`]), so the hand-off can classify a JDBC / agent timeout as Vue does
/// (`TM:507-519`). `Guarded::Failed` keeps the message only.
pub async fn run_guarded_sql(
    sql: GuardedSql,
    runner: Rc<dyn SqlRunner>,
    run: Option<Rc<DangerRun>>,
    cx: &mut AsyncApp,
) -> Guarded<i64> {
    let GuardedSql { config, database, schema, sql, source_key, mode } = sql;
    let target = QueryTarget { connection_id: config.id.clone(), database: database.clone(), schema, catalog: None };
    let request = GuardRequest { sql: sql.clone(), config: Some(config), database };
    let execution_id = run.as_ref().map(|run| run.execution_id().to_string());
    let failed_run = run.clone();
    run_guarded(WriteGuard::Sql { request, source_key }, run, cx, move || match mode {
        GuardedSqlMode::Query { timeout_secs } => {
            let call = runner.execute_detailed(&target, sql, execution_id, Some(timeout_secs));
            async move {
                call.await.map_err(|failure| {
                    if let Some(run) = &failed_run {
                        *run.failure_code.borrow_mut() = failure.code;
                    }
                    failure.message
                })
            }
            .boxed_local()
        }
        GuardedSqlMode::Script => runner.execute_script(&target, sql),
    })
    .await
}

// ---------------------------------------------------------------- the running destructive statement

/// What a Cancel Query click achieved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    /// Nothing had reached the backend: the write will not be sent (a confirmed cancel in Vue).
    BeforeDispatch,
    /// The backend confirmed the cancel (or the run had already settled: nothing to cancel).
    Confirmed,
    /// No confirmation within 10 s (`tableOperationCancelPending`). A later confirmation still sets
    /// [`DangerRun::cancel_confirmed`].
    Pending,
}

type Confirmation = Shared<LocalBoxFuture<'static, CancelOutcome>>;

/// `beginDangerRunningExecution`: one running destructive statement.
pub struct DangerRun {
    execution_id: String,
    dispatched: Cell<bool>,
    cancelled: Cell<bool>,
    cancel_confirmed: Cell<bool>,
    settled: Cell<bool>,
    /// `cancelConfirmationPromise`: a second click while one sequence runs awaits the same one.
    confirmation: RefCell<Option<(u64, Confirmation)>>,
    next_confirmation: Cell<u64>,
    /// `markHandedOff` (`TM:519`): the owner stopped waiting after a client-observed timeout.
    handed_off: Cell<bool>,
    /// [`DangerRun::wait_cancel_confirmed`] callers, woken once `cancel_confirmed` turns true.
    confirmed_waiters: RefCell<Vec<oneshot::Sender<()>>>,
    /// The structured code of the failed statement (`normalizeBackendError(error)`, `TM:508`).
    failure_code: RefCell<Option<FailureCode>>,
}

impl DangerRun {
    /// A run with a fresh uuid v4 execution id.
    pub fn new() -> Rc<Self> {
        Rc::new(Self {
            execution_id: uuid::Uuid::new_v4().to_string(),
            dispatched: Cell::new(false),
            cancelled: Cell::new(false),
            cancel_confirmed: Cell::new(false),
            settled: Cell::new(false),
            confirmation: RefCell::new(None),
            next_confirmation: Cell::new(0),
            handed_off: Cell::new(false),
            confirmed_waiters: RefCell::new(Vec::new()),
            failure_code: RefCell::new(None),
        })
    }

    /// The structured code [`run_guarded_sql`] recorded when this run's statement failed.
    pub fn failure_code(&self) -> Option<FailureCode> {
        self.failure_code.borrow().clone()
    }

    /// `isQueryTimeoutErrorMessage(message, backendError)` (`TM:510-516`) for this run's failure.
    pub fn failed_by_query_timeout(&self, message: &str) -> bool {
        is_query_timeout_failure(message, self.failure_code.borrow().as_ref())
    }

    /// `finalizeConfirmedCancel` (`TM:358-364`) without its toast: the flag turns true and every
    /// [`Self::wait_cancel_confirmed`] resolves. The caller that is waiting toasts once.
    fn confirm_cancel(&self) {
        self.cancel_confirmed.set(true);
        for waiter in self.confirmed_waiters.borrow_mut().drain(..) {
            let _ = waiter.send(());
        }
    }

    /// Resolves once [`Self::cancel_confirmed`] is true: at once if it already is, else on the
    /// confirmation that sets it, including a late success after `request_cancel` returned
    /// `Pending` (`TM:381-385`). Never resolves if no cancel is ever confirmed.
    pub fn wait_cancel_confirmed(self: &Rc<Self>) -> LocalBoxFuture<'static, ()> {
        if self.cancel_confirmed.get() {
            return future::ready(()).boxed_local();
        }
        let (sender, receiver) = oneshot::channel();
        self.confirmed_waiters.borrow_mut().push(sender);
        receiver
            .then(|answer| match answer {
                Ok(()) => future::ready(()).boxed_local(),
                // The run went away without a confirmation.
                Err(_) => future::pending().boxed_local(),
            })
            .boxed_local()
    }

    /// `markHandedOff` (`TM:513-519`, ruling R10): the run failed with a client-observed timeout and
    /// no confirmed cancel, but the statement may still run server-side. The run is live again for
    /// Cancel Query (the backend is asked again) until a cancel is confirmed.
    pub fn mark_handed_off(&self) {
        self.handed_off.set(true);
        self.settled.set(false);
    }

    /// Whether [`Self::mark_handed_off`] was called.
    pub fn is_handed_off(&self) -> bool {
        self.handed_off.get()
    }

    pub fn execution_id(&self) -> &str {
        &self.execution_id
    }

    /// `isCancelledBeforeDispatch`.
    pub fn cancelled_before_dispatch(&self) -> bool {
        self.cancelled.get() && !self.dispatched.get()
    }

    /// `wasCancelled`.
    pub fn was_cancelled(&self) -> bool {
        self.cancelled.get()
    }

    /// `cancelConfirmed`.
    pub fn cancel_confirmed(&self) -> bool {
        self.cancel_confirmed.get()
    }

    /// `waitForCancelConfirmation` (`TM:424`): `cancelConfirmationPromise ?? Promise.resolve(flag)`.
    /// Awaits the confirmation sequence still in flight, if any, so a run that fails while its cancel
    /// RPC is outstanding is reported by the cancel's result, not by the flag at that instant.
    pub async fn wait_for_cancel_confirmation(&self) -> bool {
        // Cloned out so no `RefCell` borrow is held across the await.
        let pending = self.confirmation.borrow().as_ref().map(|(_, confirmation)| confirmation.clone());
        match pending {
            Some(confirmation) => confirmation.await == CancelOutcome::Confirmed,
            None => self.cancel_confirmed(),
        }
    }

    /// After the run returns; later cancels are ignored (`endDangerRunningExecution` drops the
    /// cancel callback, `TM:431-434`).
    pub fn mark_settled(&self) {
        self.settled.set(true);
    }

    /// `markDispatched`: the SQL is about to be handed to the backend.
    fn mark_dispatched(&self) {
        self.dispatched.set(true);
    }

    /// `sidebarDangerRunningCancel` (`TM:367-414`).
    ///
    /// - settled: `Confirmed`, no backend call;
    /// - not dispatched: the pending dispatch is skipped; `BeforeDispatch`, and the cancel counts
    ///   as confirmed (`finalizeConfirmedCancel`, `TM:358-364`);
    /// - else up to [`CANCEL_QUERY_MAX_ATTEMPTS`] `cancel` calls, paced at 2 s, raced against
    ///   [`CANCEL_QUERY_OVERALL_TIMEOUT`]. A `true` that arrives after the race still sets
    ///   [`Self::cancel_confirmed`].
    pub async fn request_cancel(self: &Rc<Self>, runner: Rc<dyn SqlRunner>, cx: &mut AsyncApp) -> CancelOutcome {
        if self.settled.get() {
            return CancelOutcome::Confirmed;
        }
        self.cancelled.set(true);
        if !self.dispatched.get() {
            self.confirm_cancel();
            return CancelOutcome::BeforeDispatch;
        }
        let existing = self.confirmation.borrow().clone();
        let (generation, confirmation) = match existing {
            Some(existing) => existing,
            None => {
                let generation = self.next_confirmation.get();
                self.next_confirmation.set(generation + 1);
                let confirmation = self.start_confirmation(runner, cx).shared();
                *self.confirmation.borrow_mut() = Some((generation, confirmation.clone()));
                (generation, confirmation)
            }
        };
        let outcome = confirmation.await;
        // The `finally`: the next click starts a new sequence.
        let mut slot = self.confirmation.borrow_mut();
        if slot.as_ref().is_some_and(|(current, _)| *current == generation) {
            *slot = None;
        }
        outcome
    }

    /// `confirmCancelWithRetryAndTimeout`: the retry sequence runs as its own task so its result is
    /// observed even after the 10 s race is lost.
    fn start_confirmation(
        self: &Rc<Self>,
        runner: Rc<dyn SqlRunner>,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, CancelOutcome> {
        let (sender, receiver) = oneshot::channel::<bool>();
        let this = self.clone();
        cx.spawn(async move |cx| {
            let confirmed = confirm_cancel_with_retry(&this, runner.as_ref(), cx).await;
            if confirmed {
                this.confirm_cancel();
            }
            let _ = sender.send(confirmed);
        })
        .detach();
        let deadline = cx.background_executor().timer(CANCEL_QUERY_OVERALL_TIMEOUT);
        async move {
            match future::select(receiver, Box::pin(deadline)).await {
                Either::Left((Ok(true), _)) => CancelOutcome::Confirmed,
                _ => CancelOutcome::Pending,
            }
        }
        .boxed_local()
    }
}

/// `confirmCancelWithRetry` (`TM:268-313`): fires `cancel` up to five times, each time waiting for
/// whichever comes first, an outstanding attempt settling or 2 s; stops at the first `true`; then
/// waits for the attempts still outstanding, so a slow success is not lost.
///
/// One addition to Vue (Review Focus 1): no further attempt is fired once the run has settled.
async fn confirm_cancel_with_retry(run: &DangerRun, runner: &dyn SqlRunner, cx: &mut AsyncApp) -> bool {
    let mut attempts: FuturesUnordered<LocalBoxFuture<'static, bool>> = FuturesUnordered::new();
    let mut confirmed = false;
    for _ in 0..CANCEL_QUERY_MAX_ATTEMPTS {
        if confirmed || run.settled.get() {
            break;
        }
        attempts.push(runner.cancel(&run.execution_id));
        let pacing = cx.background_executor().timer(CANCEL_QUERY_PER_ATTEMPT_TIMEOUT);
        if let Either::Left((Some(true), _)) = future::select(attempts.next(), Box::pin(pacing)).await {
            confirmed = true;
        }
    }
    while !confirmed {
        match attempts.next().await {
            Some(true) => confirmed = true,
            Some(false) => {}
            None => break,
        }
    }
    confirmed
}

/// `toastDangerOperationError` (`TM:436-448`): the toast key of a failed destructive run.
/// `timed_out` is `isQueryTimeoutErrorMessage(message, backendError)`.
pub fn danger_failure_toast_key(was_cancelled: bool, cancel_confirmed: bool, timed_out: bool) -> &'static str {
    if cancel_confirmed {
        "contextMenu.tableOperationCancelled"
    } else if was_cancelled {
        "contextMenu.tableOperationCancelUnconfirmed"
    } else if timed_out {
        "contextMenu.tableOperationTimedOut"
    } else {
        "contextMenu.tableOperationFailed"
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::VecDeque;
    use std::sync::Arc;

    use gpui_kit::{Task, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::active_view;
    use crate::connection_dialog::modal_queue::test_support::{click, window};
    use crate::query::guards::tests::{config, FakeBackend, ManualClock};
    use crate::query::guards::{Clock, ReadOnlyUnlocks, UnlockBackend};
    use crate::settings::editor::EditorSettingsView;
    use crate::widgets::danger_confirm::DangerConfirmDialog;

    // ---- the fake runner

    #[derive(Clone, Debug, PartialEq)]
    pub(crate) enum Call {
        Execute {
            target: QueryTarget,
            sql: String,
            execution_id: Option<String>,
            timeout_secs: Option<u64>,
        },
        Script {
            target: QueryTarget,
            sql: String,
        },
        Cancel(String),
        /// `execute_multi`: one batch.
        Multi {
            target: QueryTarget,
            sql: String,
        },
    }

    /// The answer to one `execute_multi`: the outcomes, plus the progress reported before them.
    pub(crate) struct MultiAnswer {
        pub(crate) progress: Vec<BatchProgress>,
        pub(crate) outcome: Result<Vec<StatementOutcome>, String>,
    }

    pub(crate) enum CancelAnswer {
        Now(bool),
        Later(oneshot::Receiver<bool>),
        Never,
    }

    pub(crate) enum ExecuteAnswer {
        Now(Result<i64, RunFailure>),
        /// Pending until the sender answers (a dropped sender is a failure).
        Later(oneshot::Receiver<Result<i64, String>>),
    }

    /// Records each call; answers `execute` and `cancel` from a script (`Ok(1)` / `false` when it
    /// runs out).
    #[derive(Default)]
    pub(crate) struct FakeRunner {
        calls: RefCell<Vec<Call>>,
        execute_answers: RefCell<VecDeque<ExecuteAnswer>>,
        cancel_answers: RefCell<VecDeque<CancelAnswer>>,
        multi_answers: RefCell<VecDeque<MultiAnswer>>,
    }

    impl FakeRunner {
        pub(crate) fn calls(&self) -> Vec<Call> {
            self.calls.borrow().clone()
        }

        pub(crate) fn cancels(&self) -> usize {
            self.calls.borrow().iter().filter(|call| matches!(call, Call::Cancel(_))).count()
        }

        pub(crate) fn answer_execute(&self, answer: Result<i64, String>) {
            self.execute_answers.borrow_mut().push_back(ExecuteAnswer::Now(answer.map_err(RunFailure::from)));
        }

        /// The next execute fails with `message` and the structured `code`.
        pub(crate) fn answer_execute_failure(&self, message: &str, code: FailureCode) {
            let failure = RunFailure { message: message.to_string(), code: Some(code) };
            self.execute_answers.borrow_mut().push_back(ExecuteAnswer::Now(Err(failure)));
        }

        /// The next execute stays pending until the returned sender answers.
        pub(crate) fn answer_execute_later(&self) -> oneshot::Sender<Result<i64, String>> {
            let (sender, receiver) = oneshot::channel();
            self.execute_answers.borrow_mut().push_back(ExecuteAnswer::Later(receiver));
            sender
        }

        pub(crate) fn answer_cancel(&self, answer: CancelAnswer) {
            self.cancel_answers.borrow_mut().push_back(answer);
        }

        /// The next `execute_multi` reports `answer.progress`, then answers `answer.outcome`. Without
        /// a scripted answer every statement (split on `;\n`) succeeds with its index.
        pub(crate) fn answer_multi(&self, answer: MultiAnswer) {
            self.multi_answers.borrow_mut().push_back(answer);
        }

        fn next_execute(&self) -> LocalBoxFuture<'static, Result<i64, RunFailure>> {
            match self.execute_answers.borrow_mut().pop_front().unwrap_or(ExecuteAnswer::Now(Ok(1))) {
                ExecuteAnswer::Now(answer) => future::ready(answer).boxed_local(),
                ExecuteAnswer::Later(receiver) => receiver
                    .map(|answer| answer.unwrap_or_else(|_| Err("dropped".into())).map_err(RunFailure::from))
                    .boxed_local(),
            }
        }
    }

    impl SqlRunner for FakeRunner {
        fn execute_detailed(
            &self,
            target: &QueryTarget,
            sql: String,
            execution_id: Option<String>,
            timeout_secs: Option<u64>,
        ) -> LocalBoxFuture<'static, Result<i64, RunFailure>> {
            self.calls.borrow_mut().push(Call::Execute { target: target.clone(), sql, execution_id, timeout_secs });
            self.next_execute()
        }

        fn execute_script(&self, target: &QueryTarget, sql: String) -> LocalBoxFuture<'static, Result<i64, String>> {
            self.calls.borrow_mut().push(Call::Script { target: target.clone(), sql });
            self.next_execute().map(|answer| answer.map_err(|failure| failure.message)).boxed_local()
        }

        fn cancel(&self, execution_id: &str) -> LocalBoxFuture<'static, bool> {
            self.calls.borrow_mut().push(Call::Cancel(execution_id.to_string()));
            match self.cancel_answers.borrow_mut().pop_front().unwrap_or(CancelAnswer::Now(false)) {
                CancelAnswer::Now(answer) => future::ready(answer).boxed_local(),
                CancelAnswer::Later(receiver) => receiver.map(|answer| answer.unwrap_or(false)).boxed_local(),
                CancelAnswer::Never => future::pending::<bool>().boxed_local(),
            }
        }

        fn execute_multi(
            &self,
            target: &QueryTarget,
            sql: String,
            on_progress: Rc<dyn Fn(BatchProgress)>,
        ) -> LocalBoxFuture<'static, Result<Vec<StatementOutcome>, String>> {
            self.calls.borrow_mut().push(Call::Multi { target: target.clone(), sql: sql.clone() });
            let answer = self.multi_answers.borrow_mut().pop_front().unwrap_or_else(|| {
                let count = sql.split(";\n").count();
                MultiAnswer {
                    progress: (1..=count)
                        .map(|completed| BatchProgress { completed, total: count, success: true })
                        .collect(),
                    outcome: Ok((0..count)
                        .map(|index| StatementOutcome {
                            statement_index: Some(index),
                            execution_error: false,
                            message: None,
                        })
                        .collect()),
                }
            });
            for progress in answer.progress {
                on_progress(progress);
            }
            future::ready(answer.outcome).boxed_local()
        }
    }

    // ---- the guard harness

    struct Harness {
        cx: VisualTestContext,
        fake: Rc<FakeRunner>,
    }

    fn harness(cx: &mut TestAppContext, backend: Option<Arc<FakeBackend>>) -> Harness {
        let mut cx = window(cx);
        let clock: Arc<dyn Clock> = Arc::new(Arc::new(ManualClock::default()));
        let backend = backend.map(|backend| Arc::new(backend) as Arc<dyn UnlockBackend>);
        cx.update(|window, cx| {
            window.activate_window();
            cx.set_global(ReadOnlyUnlocks::new(clock, backend));
            cx.set_global(EditorSettingsView::defaults());
        });
        cx.run_until_parked();
        Harness { cx, fake: Rc::new(FakeRunner::default()) }
    }

    fn guarded_sql(config: ConnectionConfig, sql: &str, mode: GuardedSqlMode) -> GuardedSql {
        GuardedSql {
            config,
            database: "app".into(),
            schema: None,
            sql: sql.into(),
            source_key: "production.sourceSidebar",
            mode,
        }
    }

    const QUERY: GuardedSqlMode = GuardedSqlMode::Query { timeout_secs: 30 };

    impl Harness {
        fn runner(&self) -> Rc<dyn SqlRunner> {
            self.fake.clone()
        }

        fn start(&mut self, sql: GuardedSql, run: Option<Rc<DangerRun>>) -> Task<Guarded<i64>> {
            let runner = self.runner();
            let task = self.cx.update(|_, cx| cx.spawn(async move |cx| run_guarded_sql(sql, runner, run, cx).await));
            self.cx.run_until_parked();
            task
        }

        /// [`run_guarded`] with a context guard; the counter is how often `execute` ran.
        fn start_context(&mut self, request: ContextGuardRequest) -> (Task<Guarded<i64>>, Rc<Cell<usize>>) {
            let executed = Rc::new(Cell::new(0));
            let counter = executed.clone();
            let task = self.cx.update(|_, cx| {
                cx.spawn(async move |cx| {
                    run_guarded(WriteGuard::Context(request), None, cx, move || {
                        counter.set(counter.get() + 1);
                        future::ready(Ok(7)).boxed_local()
                    })
                    .await
                })
            });
            self.cx.run_until_parked();
            (task, executed)
        }

        fn cancel(&mut self, run: &Rc<DangerRun>) -> Task<CancelOutcome> {
            let (run, runner) = (run.clone(), self.runner());
            let task = self.cx.update(|_, cx| cx.spawn(async move |cx| run.request_cancel(runner, cx).await));
            self.cx.run_until_parked();
            task
        }

        fn dialog(&mut self) -> Option<gpui_kit::Entity<DangerConfirmDialog>> {
            self.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx))
        }

        fn title(&mut self) -> String {
            let dialog = self.dialog().expect("a dialog is open");
            self.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string())
        }

        fn details(&mut self) -> String {
            let dialog = self.dialog().expect("a dialog is open");
            self.cx.update(|_, cx| dialog.read(cx).details_text().unwrap_or_default().to_string())
        }

        fn escape(&mut self) {
            self.cx.simulate_keystrokes("escape");
            self.cx.run_until_parked();
        }

        fn click(&mut self, selector: &'static str) {
            click(&mut self.cx, selector);
        }

        fn decided<T: Unpin + 'static>(&mut self, mut task: Task<T>) -> Option<T> {
            self.cx.run_until_parked();
            (&mut task).now_or_never()
        }
    }

    fn context_request(
        config: ConnectionConfig,
        review_text: &str,
        read_only_key: Option<&'static str>,
    ) -> ContextGuardRequest {
        ContextGuardRequest {
            config: Some(config),
            database: "app".into(),
            review_text: review_text.into(),
            read_only_source_key: read_only_key,
            production_source_key: "production.sourceSqlFile",
            unlock_shows_review: true,
        }
    }

    // ---- the read-only unlock (Review Focus 4)

    #[gpui_kit::test]
    fn read_only_locked_never_executes(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.start(guarded_sql(config("postgres", true, false), "DELETE FROM t", QUERY), None);
        assert_eq!(h.title(), "Unlock writes");
        assert!(h.fake.calls().is_empty(), "nothing runs while the dialog is open");
        h.escape();
        assert_eq!(h.decided(task), Some(Guarded::Cancelled));
        assert!(h.dialog().is_none());
        assert!(h.fake.calls().is_empty(), "a refused unlock sends nothing");
    }

    #[gpui_kit::test]
    fn read_only_unlocked_executes_once(cx: &mut TestAppContext) {
        let backend = Arc::new(FakeBackend::default());
        let mut h = harness(cx, Some(backend.clone()));
        h.fake.answer_execute(Ok(3));
        let task = h.start(guarded_sql(config("postgres", true, false), "DELETE FROM t", QUERY), None);
        assert_eq!(h.title(), "Unlock writes");
        h.click("read-only-unlock-duration-300");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(Guarded::Done(3)));
        assert_eq!(*backend.unlocks.lock().unwrap(), [300]);
        assert_eq!(h.fake.calls().len(), 1);
        assert!(h.dialog().is_none());
    }

    #[gpui_kit::test]
    fn select_on_read_only_skips_unlock(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.start(guarded_sql(config("postgres", true, false), "SELECT * FROM t", QUERY), None);
        assert!(h.dialog().is_none());
        assert_eq!(h.decided(task), Some(Guarded::Done(1)));
        assert_eq!(h.fake.calls().len(), 1);
    }

    // ---- the production confirm (Review Focus 5)

    #[gpui_kit::test]
    fn production_confirm_esc_cancels_without_executing(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.start(guarded_sql(config("postgres", false, true), "DROP TABLE t", QUERY), None);
        assert_eq!(h.title(), "Confirm production write");
        h.escape();
        assert_eq!(h.decided(task), Some(Guarded::Cancelled));
        assert!(h.dialog().is_none());
        assert!(h.fake.calls().is_empty());
    }

    #[gpui_kit::test]
    fn production_confirm_runs_after_confirm(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let task = h.start(guarded_sql(config("postgres", false, true), "DROP TABLE t", QUERY), None);
        assert_eq!(h.title(), "Confirm production write");
        // `production.confirmDetails` with the connection, the database and `production.sourceSidebar`.
        assert_eq!(h.details(), "Connection: Prod DB\nDatabase: app\nSource: Object tree");
        assert!(h.fake.calls().is_empty());
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(Guarded::Done(1)));
        assert!(h.dialog().is_none(), "closed after the answer");
        assert_eq!(h.fake.calls().len(), 1);
    }

    // ---- the context guard

    #[gpui_kit::test]
    fn context_guard_treats_any_text_as_mutation(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let read_only = config("postgres", true, false);
        let (task, executed) =
            h.start_context(context_request(read_only.clone(), "SELECT 1", Some("readOnlyUnlock.sourceSqlFile")));
        assert_eq!(h.title(), "Unlock writes", "treatAsMutation: a SELECT still asks");
        assert!(h.details().contains("Source: SQL file execution"));
        h.escape();
        assert_eq!(h.decided(task), Some(Guarded::Cancelled));
        assert_eq!(executed.get(), 0, "a refused unlock runs nothing");

        let (task, executed) =
            h.start_context(context_request(read_only, "SELECT 1", Some("readOnlyUnlock.sourceSqlFile")));
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(Guarded::Done(7)));
        assert_eq!(executed.get(), 1);
    }

    /// P3.8 dispatch contract: the SQL-file unlock (`SFD:442-444`, no `sql`) shows no SQL; the
    /// production review that follows shows the review text.
    #[gpui_kit::test]
    fn sql_file_unlock_shows_no_sql_but_production_review_does(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let mut request =
            context_request(config("postgres", true, true), "DELETE FROM t", Some("readOnlyUnlock.sourceSqlFile"));
        request.unlock_shows_review = false;
        let (task, executed) = h.start_context(request);
        assert_eq!(h.title(), "Unlock writes");
        let unlock = h.dialog().expect("the unlock prompt");
        let shown = h.cx.update(|_, cx| unlock.read(cx).preview().head.clone());
        assert!(shown.is_empty(), "the unlock prompt shows no SQL: {shown:?}");
        // The queue frees the slot on release of the dialog entity, so hold no handle across the answer.
        drop(unlock);
        h.click("danger-confirm-confirm");
        assert_eq!(h.title(), "Confirm production write");
        let review = h.dialog().expect("the production prompt");
        let shown = h.cx.update(|_, cx| review.read(cx).preview().head.clone());
        assert_eq!(shown, "DELETE FROM t");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(Guarded::Done(7)));
        assert_eq!(executed.get(), 1);
    }

    #[gpui_kit::test]
    fn context_guard_without_read_only_key_skips_unlock(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let (task, executed) = h.start_context(context_request(config("postgres", true, false), "INSERT rows", None));
        assert!(h.dialog().is_none(), "the transfer variant unlocks its target earlier");
        assert_eq!(h.decided(task), Some(Guarded::Done(7)));
        assert_eq!(executed.get(), 1);
    }

    #[gpui_kit::test]
    fn context_guard_asks_for_marked_production_database(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let mut marked = config("postgres", false, false);
        marked.production_databases = vec!["app".into()];

        // `productionContextForDatabase` is active: always asks, whatever the review text.
        let (task, executed) = h.start_context(context_request(marked.clone(), "SELECT 1", None));
        assert_eq!(h.title(), "Confirm production write");
        assert_eq!(h.details(), "Connection: Prod DB\nDatabase: app\nSource: SQL file execution");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(Guarded::Done(7)));
        assert_eq!(executed.get(), 1);

        // Another database of the same connection is not production.
        let mut other = context_request(marked, "DELETE FROM t", None);
        other.database = "staging".into();
        let (task, executed) = h.start_context(other);
        assert!(h.dialog().is_none());
        assert_eq!(h.decided(task), Some(Guarded::Done(7)));
        assert_eq!(executed.get(), 1);
    }

    // ---- dispatch

    #[gpui_kit::test]
    fn cancelled_before_dispatch_never_reaches_runner(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let run = DangerRun::new();
        let task = h.start(guarded_sql(config("postgres", false, true), "DROP TABLE t", QUERY), Some(run.clone()));
        assert_eq!(h.title(), "Confirm production write");
        // Cancel Query while the production prompt is still open.
        let outcome = h.cancel(&run);
        assert_eq!(h.decided(outcome), Some(CancelOutcome::BeforeDispatch));
        assert!(run.was_cancelled() && run.cancelled_before_dispatch());
        assert!(run.cancel_confirmed(), "finalizeConfirmedCancel: nothing reached the backend");
        h.click("danger-confirm-confirm");
        assert_eq!(h.decided(task), Some(Guarded::Failed(CANCELLED_BEFORE_DISPATCH.to_string())));
        assert!(h.fake.calls().is_empty(), "no execute and no backend cancel");
        assert_eq!(
            danger_failure_toast_key(run.was_cancelled(), run.cancel_confirmed(), false),
            "contextMenu.tableOperationCancelled"
        );
    }

    #[gpui_kit::test]
    fn query_mode_passes_execution_id_and_timeout(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        let run = DangerRun::new();
        let mut sql = guarded_sql(
            config("postgres", false, false),
            "UPDATE t SET a = 1",
            GuardedSqlMode::Query { timeout_secs: 45 },
        );
        sql.schema = Some("public".into());
        let task = h.start(sql, Some(run.clone()));
        assert!(h.dialog().is_none(), "no production, no read-only: no dialog");
        assert_eq!(h.decided(task), Some(Guarded::Done(1)));
        assert_eq!(
            h.fake.calls(),
            [Call::Execute {
                target: QueryTarget {
                    connection_id: "c1".into(),
                    database: "app".into(),
                    schema: Some("public".into()),
                    catalog: None,
                },
                sql: "UPDATE t SET a = 1".into(),
                execution_id: Some(run.execution_id().to_string()),
                timeout_secs: Some(45),
            }]
        );
        assert!(uuid::Uuid::parse_str(run.execution_id()).is_ok());
    }

    #[gpui_kit::test]
    fn script_mode_uses_execute_script(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        h.fake.answer_execute(Ok(2));
        let script = "ALTER DATABASE a RENAME TO b;";
        let task = h.start(guarded_sql(config("postgres", false, false), script, GuardedSqlMode::Script), None);
        assert_eq!(h.decided(task), Some(Guarded::Done(2)));
        assert_eq!(
            h.fake.calls(),
            [Call::Script {
                target: QueryTarget { connection_id: "c1".into(), database: "app".into(), schema: None, catalog: None },
                sql: script.into(),
            }]
        );
    }

    #[gpui_kit::test]
    fn execute_error_is_failed_not_cancelled(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        h.fake.answer_execute(Err("relation \"t\" does not exist".into()));
        let run = DangerRun::new();
        let task = h.start(guarded_sql(config("postgres", false, false), "DROP TABLE t", QUERY), Some(run.clone()));
        assert_eq!(h.decided(task), Some(Guarded::Failed("relation \"t\" does not exist".into())));
        assert!(!run.was_cancelled() && !run.cancel_confirmed());
        assert_eq!(
            danger_failure_toast_key(run.was_cancelled(), run.cancel_confirmed(), false),
            "contextMenu.tableOperationFailed"
        );
    }

    // ---- Cancel Query after dispatch

    fn dispatched_run() -> Rc<DangerRun> {
        let run = DangerRun::new();
        run.mark_dispatched();
        run
    }

    fn spawn_cancel(cx: &mut TestAppContext, run: &Rc<DangerRun>, fake: &Rc<FakeRunner>) -> Task<CancelOutcome> {
        let (run, runner) = (run.clone(), fake.clone() as Rc<dyn SqlRunner>);
        let task = cx.update(|cx| cx.spawn(async move |cx| run.request_cancel(runner, cx).await));
        cx.run_until_parked();
        task
    }

    fn advance(cx: &mut TestAppContext, ms: u64) {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn cancel_confirmed_on_second_attempt(cx: &mut TestAppContext) {
        let fake = Rc::new(FakeRunner::default());
        fake.answer_cancel(CancelAnswer::Now(false));
        fake.answer_cancel(CancelAnswer::Now(true));
        let run = dispatched_run();
        let mut task = spawn_cancel(cx, &run, &fake);
        assert_eq!((&mut task).now_or_never(), Some(CancelOutcome::Confirmed));
        assert_eq!(fake.calls(), [Call::Cancel(run.execution_id().into()), Call::Cancel(run.execution_id().into())]);
        assert!(run.was_cancelled() && run.cancel_confirmed());
        assert!(!run.cancelled_before_dispatch());
    }

    #[gpui_kit::test]
    fn cancel_unconfirmed_after_five_attempts_is_pending(cx: &mut TestAppContext) {
        let fake = Rc::new(FakeRunner::default());
        for _ in 0..CANCEL_QUERY_MAX_ATTEMPTS {
            fake.answer_cancel(CancelAnswer::Never);
        }
        let run = dispatched_run();
        let mut task = spawn_cancel(cx, &run, &fake);
        assert_eq!(fake.cancels(), 1);
        // One attempt every 2 s while none answers.
        for attempt in 2..=CANCEL_QUERY_MAX_ATTEMPTS {
            advance(cx, 2_000);
            assert_eq!(fake.cancels(), attempt);
            assert_eq!((&mut task).now_or_never(), None, "still inside the 10 s window");
        }
        advance(cx, 2_000);
        assert_eq!((&mut task).now_or_never(), Some(CancelOutcome::Pending));
        assert_eq!(fake.cancels(), CANCEL_QUERY_MAX_ATTEMPTS, "never more than five attempts");
        assert!(run.was_cancelled() && !run.cancel_confirmed());
        assert_eq!(
            danger_failure_toast_key(run.was_cancelled(), run.cancel_confirmed(), true),
            "contextMenu.tableOperationCancelUnconfirmed"
        );
    }

    #[gpui_kit::test]
    fn late_cancel_success_still_confirms(cx: &mut TestAppContext) {
        let fake = Rc::new(FakeRunner::default());
        let (late, answer) = oneshot::channel();
        fake.answer_cancel(CancelAnswer::Later(answer));
        for _ in 1..CANCEL_QUERY_MAX_ATTEMPTS {
            fake.answer_cancel(CancelAnswer::Now(false));
        }
        let run = dispatched_run();
        let mut task = spawn_cancel(cx, &run, &fake);
        // The first attempt is slow; after 2 s the other four answer `false` at once.
        advance(cx, 2_000);
        assert_eq!(fake.cancels(), CANCEL_QUERY_MAX_ATTEMPTS);
        assert_eq!((&mut task).now_or_never(), None, "still waiting for the outstanding attempt");
        advance(cx, 8_000);
        assert_eq!((&mut task).now_or_never(), Some(CancelOutcome::Pending));
        assert!(!run.cancel_confirmed());
        // The first attempt answers after the race was lost: still a confirmed cancel.
        late.send(true).unwrap();
        cx.run_until_parked();
        assert!(run.cancel_confirmed());
        assert_eq!(fake.cancels(), CANCEL_QUERY_MAX_ATTEMPTS);
    }

    /// Review Focus 1.
    #[gpui_kit::test]
    fn cancel_after_completion_is_ignored(cx: &mut TestAppContext) {
        let fake = Rc::new(FakeRunner::default());
        let run = dispatched_run();
        run.mark_settled();
        let mut task = spawn_cancel(cx, &run, &fake);
        assert_eq!((&mut task).now_or_never(), Some(CancelOutcome::Confirmed));
        assert!(fake.calls().is_empty(), "no backend cancel for a finished run");
        assert!(!run.was_cancelled());

        // `run_guarded` settles the run when it returns.
        let mut h = harness(cx, None);
        let run = DangerRun::new();
        let task = h.start(guarded_sql(config("postgres", false, false), "TRUNCATE TABLE t", QUERY), Some(run.clone()));
        assert_eq!(h.decided(task), Some(Guarded::Done(1)));
        let outcome = h.cancel(&run);
        assert_eq!(h.decided(outcome), Some(CancelOutcome::Confirmed));
        assert_eq!(h.fake.cancels(), 0);
        assert!(!run.was_cancelled() && !run.cancel_confirmed());
    }

    /// No attempt is fired once the run settles mid-sequence (the outstanding one still counts).
    #[gpui_kit::test]
    fn settling_stops_further_cancel_attempts(cx: &mut TestAppContext) {
        let fake = Rc::new(FakeRunner::default());
        fake.answer_cancel(CancelAnswer::Never);
        let run = dispatched_run();
        let mut task = spawn_cancel(cx, &run, &fake);
        assert_eq!(fake.cancels(), 1);
        run.mark_settled();
        advance(cx, 10_000);
        assert_eq!(fake.cancels(), 1);
        assert_eq!((&mut task).now_or_never(), Some(CancelOutcome::Pending));
    }

    #[test]
    fn danger_failure_toast_keys_match_vue() {
        // `cancelConfirmed` wins, then `wasCancelled`, then the timeout, then the plain failure.
        assert_eq!(danger_failure_toast_key(true, true, true), "contextMenu.tableOperationCancelled");
        assert_eq!(danger_failure_toast_key(false, true, false), "contextMenu.tableOperationCancelled");
        assert_eq!(danger_failure_toast_key(true, false, true), "contextMenu.tableOperationCancelUnconfirmed");
        assert_eq!(danger_failure_toast_key(true, false, false), "contextMenu.tableOperationCancelUnconfirmed");
        assert_eq!(danger_failure_toast_key(false, false, true), "contextMenu.tableOperationTimedOut");
        assert_eq!(danger_failure_toast_key(false, false, false), "contextMenu.tableOperationFailed");
    }

    fn timed_out_code(stage: Option<&str>) -> FailureCode {
        FailureCode { message_key: OPERATION_TIMED_OUT.into(), stage: stage.map(str::to_string) }
    }

    /// `isQueryTimeoutErrorMessage` (`queryError.ts:19-43`): a structured `operationTimedOut` decides
    /// by its stage and ignores the text; anything else falls back to the text.
    #[test]
    fn structured_timeout_follows_vue() {
        assert!(is_query_timeout_failure("DBX-JDBC-2002", Some(&timed_out_code(Some("execute")))));
        assert!(is_query_timeout_failure("", Some(&timed_out_code(Some("fetch")))));
        assert!(!is_query_timeout_failure("Query timed out", Some(&timed_out_code(Some("connect")))));
        assert!(!is_query_timeout_failure("Query timed out", Some(&timed_out_code(None))));
        let other = FailureCode { message_key: "backendErrors.legacy".into(), stage: None };
        assert!(is_query_timeout_failure("Query timed out after 30s", Some(&other)));
        assert!(is_query_timeout_failure("agent rpc call timed out at execute", None));
        assert!(!is_query_timeout_failure("agent rpc call timed out at connect", None));
        assert!(!is_query_timeout_failure("permission denied", None));
    }

    /// Ledger (a): a failed query records its structured code on the danger run; `Guarded::Failed`
    /// keeps the message.
    #[gpui_kit::test]
    fn failed_query_records_its_code_on_the_run(cx: &mut TestAppContext) {
        let mut h = harness(cx, None);
        h.fake.answer_execute_failure("DBX-JDBC-2002", timed_out_code(Some("execute")));
        let run = DangerRun::new();
        let task = h.start(guarded_sql(config("postgres", false, false), "TRUNCATE TABLE t", QUERY), Some(run.clone()));
        assert_eq!(h.decided(task), Some(Guarded::Failed("DBX-JDBC-2002".into())));
        assert_eq!(run.failure_code(), Some(timed_out_code(Some("execute"))));
        assert!(run.failed_by_query_timeout("DBX-JDBC-2002"));

        // A plain error records nothing; the text decides.
        h.fake.answer_execute(Err("permission denied".into()));
        let run = DangerRun::new();
        let task = h.start(guarded_sql(config("postgres", false, false), "TRUNCATE TABLE t", QUERY), Some(run.clone()));
        assert_eq!(h.decided(task), Some(Guarded::Failed("permission denied".into())));
        assert_eq!(run.failure_code(), None);
        assert!(!run.failed_by_query_timeout("permission denied"));
    }

    /// Review A m6: `executeMultiWithProgress(connectionId, database, sql, onProgress)` (`RH:3364`)
    /// sends no schema and no catalog, whatever the caller's target holds.
    #[test]
    fn execute_multi_target_drops_schema_and_catalog() {
        let target = QueryTarget {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: Some("audit".into()),
            catalog: Some("hive".into()),
        };
        assert_eq!(
            multi_target(&target),
            QueryTarget { connection_id: "c1".into(), database: "app".into(), schema: None, catalog: None }
        );
    }
}
