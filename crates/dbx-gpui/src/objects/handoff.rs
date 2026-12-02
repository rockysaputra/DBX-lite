//! One destructive sidebar run at a time, and the client-timeout hand-off (ruling R10).
//!
//! - [`DangerSlot`] is `sidebarDangerRunningExecutionId` (`sidebarTreeDialogState.ts:17`): the drop
//!   table / truncate / empty run in progress. While it is busy a new danger dialog is refused with
//!   `contextMenu.dangerOperationAlreadyRunning` (`ConnectionTree.vue:1913-1917`).
//! - [`confirm_and_run_with_handoff`] is `confirm_and_run` for those three kinds plus
//!   `runDangerOperation`'s hand-off (`useSidebarTableMutationRuntime.ts:474-533`): a run that fails with
//!   a client-observed timeout and no confirmed cancel keeps its dialog loading with Cancel Query live
//!   (`CT:1933-1958`) and the slot busy. A later confirmed cancel, direct or late, closes the dialog,
//!   frees the slot and is reported once (`finalizeConfirmedCancel`, `TM:358-364`).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use futures::future::{self, Either};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Global, Task};

use super::confirm::{apply_check, confirm_and_run, confirm_spec, show, shown, ObjectConfirm, ObjectConfirmOutcome};
use super::ops::success_toast_key;
use crate::i18n::t;
use crate::query::guarded::{danger_failure_toast_key, run_guarded_sql, CancelOutcome, DangerRun, Guarded, SqlRunner};
use crate::widgets::danger_confirm::{open_danger_dialog, DangerConfirmEvent, DangerHandle, DangerTicket};
use crate::workspace::title_bar::Toast;

/// `toast(t("contextMenu.dangerOperationAlreadyRunning"), 4000)` (`CT:1915`).
const ALREADY_RUNNING_TOAST: Duration = Duration::from_millis(4_000);

/// `sidebarDangerRunningExecutionId`: the one running destructive statement of the sidebar.
#[derive(Default)]
pub struct DangerSlot {
    running: Option<Rc<DangerRun>>,
    handed_off: bool,
}

impl Global for DangerSlot {}

impl DangerSlot {
    /// Whether the run in the slot was handed off after a client timeout.
    pub fn handed_off(&self) -> bool {
        self.handed_off
    }
}

/// Whether a destructive run holds the slot (`!!sidebarDangerRunningExecutionId`).
pub fn danger_slot_busy(cx: &App) -> bool {
    cx.try_global::<DangerSlot>().is_some_and(|slot| slot.running.is_some())
}

/// `openSidebarDangerDialog` (`CT:1913-1917`): false, with the "already running" toast, while a
/// destructive run holds the slot.
pub fn may_open_danger_dialog(cx: &mut App) -> bool {
    if !danger_slot_busy(cx) {
        return true;
    }
    Toast::show(t(cx, "contextMenu.dangerOperationAlreadyRunning"), ALREADY_RUNNING_TOAST, cx);
    false
}

/// `beginDangerRunningExecution` (`TM:366`): `run` holds the slot.
fn begin(run: &Rc<DangerRun>, cx: &mut App) {
    let slot = cx.default_global::<DangerSlot>();
    slot.running = Some(run.clone());
    slot.handed_off = false;
}

/// Whether `run` still holds the slot (`sidebarDangerRunningExecutionId === executionId`).
fn is_current(run: &Rc<DangerRun>, cx: &App) -> bool {
    cx.try_global::<DangerSlot>().and_then(|slot| slot.running.as_ref()).is_some_and(|held| Rc::ptr_eq(held, run))
}

/// `endDangerRunningExecution` (`TM:431-434`) for `run` only.
fn end(run: &Rc<DangerRun>, cx: &mut App) {
    if is_current(run, cx) {
        let slot = cx.default_global::<DangerSlot>();
        slot.running = None;
        slot.handed_off = false;
    }
}

fn mark_handed_off(run: &Rc<DangerRun>, cx: &mut App) {
    if is_current(run, cx) {
        cx.default_global::<DangerSlot>().handed_off = true;
    }
}

/// What a handed-off run tells its owner, which toasts it.
#[derive(Clone, Debug, PartialEq)]
pub enum HandOffEvent {
    /// The run failed with a client-observed timeout and no confirmed cancel; the dialog stays
    /// loading. `toast_key` is the toast Vue shows then (`toastDangerOperationError`, `TM:436-446`):
    /// `contextMenu.tableOperationTimedOut`, or `contextMenu.tableOperationCancelUnconfirmed` when a
    /// cancel was requested; both `{ name, message }`, 8000 ms.
    TimedOut { toast_key: &'static str, message: String },
    /// A Cancel Query click got no confirmation within 10 s while this run still held the slot
    /// (`contextMenu.tableOperationCancelPending`, 6000 ms, `TM:388-399`).
    CancelPending,
}

/// The dialog's Cancel Query button (`cancelSidebarDangerDialogRunning`, `CT:1960-1974`): one
/// `request_cancel` at a time, the button busy while it runs.
struct CancelButton {
    run: Rc<DangerRun>,
    runner: Rc<dyn SqlRunner>,
    handle: DangerHandle,
    on_event: Rc<dyn Fn(HandOffEvent, &mut AsyncApp)>,
    busy: Rc<Cell<bool>>,
}

impl CancelButton {
    fn click(&self, cx: &mut AsyncApp) {
        if self.busy.replace(true) {
            return;
        }
        self.handle.update(cx, |dialog, cx| dialog.set_cancel_running_loading(true, cx));
        let (run, runner, handle, busy, on_event) =
            (self.run.clone(), self.runner.clone(), self.handle.clone(), self.busy.clone(), self.on_event.clone());
        cx.spawn(async move |cx| {
            let outcome = run.request_cancel(runner, cx).await;
            busy.set(false);
            handle.update(cx, |dialog, cx| dialog.set_cancel_running_loading(false, cx));
            // `TM:388-399`: the warning only while this run is still the one tracked.
            if outcome == CancelOutcome::Pending && cx.update(|cx| is_current(&run, cx)) {
                on_event(HandOffEvent::CancelPending, cx);
            }
        })
        .detach();
    }
}

/// `confirm_and_run` with R10 for the kinds that hand off ([`super::confirm::ConfirmKind::hands_off`]);
/// any other kind runs [`confirm_and_run`] unchanged (no `on_kept_open` report).
///
/// - Confirm takes the [`DangerSlot`] (`TM:366`) and runs the SQL with a [`DangerRun`].
/// - `finish` gets every final outcome (the caller's toasts and follow-ups), and its task is awaited
///   while the dialog stays loading and the slot busy; only then is the slot freed and the dialog
///   closed. This is `runDangerOperation`'s `await onSuccess(node); endDangerRunningExecution()`
///   (`TM:503-504`): a truncate's data tabs finish refreshing before another danger dialog may open.
/// - A failure picks Vue's toast key after awaiting a cancel still in flight (`TM:474-479`). The
///   timeout test is `isQueryTimeoutErrorMessage(message, backendError)` with the structured code the
///   run recorded ([`DangerRun::failed_by_query_timeout`]). When it is a query timeout and no cancel
///   was confirmed, the run is handed off (`TM:513-519`): `on_event(TimedOut)`, the dialog stays open,
///   loading and cancelable, the slot stays busy. A Cancel Query clicked before the timeout keeps
///   retrying through that wait (Review A m4).
/// - Cancel Query calls `request_cancel` (before and after the hand-off); a `Pending` answer while the
///   run holds the slot reports `on_event(CancelPending)` and the dialog stays.
/// - A confirmed cancel of the handed-off run (at once, or a late success after `Pending`) closes the
///   dialog, frees the slot and returns [`ObjectConfirmOutcome::CancelledAfterHandOff`] once.
/// - A handed-off run whose dialog went away (its window closed) frees the slot and returns
///   `Dismissed`: nothing can send a cancel any more (in Vue the slot dies with its owner).
pub async fn confirm_and_run_with_handoff(
    confirm: ObjectConfirm,
    runner: Rc<dyn SqlRunner>,
    window: AnyWindowHandle,
    on_event: Rc<dyn Fn(HandOffEvent, &mut AsyncApp)>,
    finish: impl FnOnce(ObjectConfirmOutcome, &mut AsyncApp) -> Task<()>,
    cx: &mut AsyncApp,
) -> ObjectConfirmOutcome {
    let settled = drive(confirm, runner, window, on_event, cx).await;
    finish(settled.outcome.clone(), cx).await;
    if let Some(run) = &settled.run {
        cx.update(|cx| end(run, cx));
    }
    if let Some(ticket) = &settled.ticket {
        ticket.close(cx);
    }
    settled.outcome
}

/// How a confirm ended: its outcome, the run holding the slot (freed after `finish`) and the dialog
/// still open (closed after `finish`).
struct Settled {
    outcome: ObjectConfirmOutcome,
    run: Option<Rc<DangerRun>>,
    ticket: Option<DangerTicket>,
}

impl Settled {
    fn bare(outcome: ObjectConfirmOutcome) -> Self {
        Self { outcome, run: None, ticket: None }
    }
}

async fn drive(
    mut confirm: ObjectConfirm,
    runner: Rc<dyn SqlRunner>,
    window: AnyWindowHandle,
    on_event: Rc<dyn Fn(HandOffEvent, &mut AsyncApp)>,
    cx: &mut AsyncApp,
) -> Settled {
    if !confirm.kind.hands_off() {
        let outcome = confirm_and_run(confirm, runner, window, |_: &ObjectConfirmOutcome, _: &mut App| {}, cx).await;
        return Settled::bare(outcome);
    }
    let spec = match cx.update(|cx| confirm_spec(&confirm, cx)) {
        Ok(spec) => spec,
        Err(message) => {
            return Settled::bare(ObjectConfirmOutcome::Failed { toast_key: super::confirm::FAILED_KEY, message });
        }
    };
    let mut current = spec.sql.clone();
    let opened = cx.update(|cx| window.update(cx, |_, window, cx| open_danger_dialog(spec, window, cx)));
    let Ok(mut ticket) = opened else { return Settled::bare(ObjectConfirmOutcome::Dismissed) };

    loop {
        match ticket.next().await {
            None | Some(DangerConfirmEvent::Cancelled) => return Settled::bare(ObjectConfirmOutcome::Dismissed),
            Some(DangerConfirmEvent::CheckToggled { id, checked }) => {
                apply_check(&mut confirm.op, id, checked);
                if let Ok(next) = cx.update(|cx| shown(&confirm, false, cx)) {
                    current = next.sql.clone();
                    show(&ticket, &next, cx);
                }
            }
            // Drop table, truncate and empty have no text input.
            Some(DangerConfirmEvent::CancelRunning | DangerConfirmEvent::TextChanged(_)) => {}
            Some(DangerConfirmEvent::Confirmed { .. }) => {
                confirm.sql.sql = current.clone();
                ticket.update(cx, |dialog, cx| dialog.set_loading(true, cx));
                let run = DangerRun::new();
                cx.update(|cx| begin(&run, cx));
                let cancel = CancelButton {
                    run: run.clone(),
                    runner: runner.clone(),
                    handle: ticket.handle(),
                    on_event: on_event.clone(),
                    busy: Rc::default(),
                };
                let task = {
                    let (sql, runner, run) = (confirm.sql.clone(), runner.clone(), run.clone());
                    cx.spawn(async move |cx| run_guarded_sql(sql, runner, Some(run), cx).await)
                };
                let guarded = await_run(task, &mut ticket, &cancel, cx).await;
                let outcome = match guarded {
                    Guarded::Done(affected_rows) => ObjectConfirmOutcome::Done {
                        affected_rows,
                        toast_key: success_toast_key(&confirm.target, &confirm.op),
                    },
                    Guarded::Cancelled => ObjectConfirmOutcome::Declined,
                    Guarded::Failed(message) => {
                        // `isQueryTimeoutErrorMessage(message, backendError)` (`TM:510-516`).
                        let timed_out = run.failed_by_query_timeout(&message);
                        // Review A m4: `run_guarded` settled the run, which stops a confirmation
                        // sequence started before the timeout. A run that may still be handed off is
                        // live again while that sequence is awaited, so it keeps retrying (`TM:268-313`).
                        let may_hand_off = timed_out && !run.cancel_confirmed();
                        if may_hand_off {
                            run.mark_handed_off();
                        }
                        // `TM:474-479`: a cancel RPC still in flight decides before the toast.
                        let was_cancelled = run.was_cancelled();
                        let cancel_confirmed =
                            run.cancel_confirmed() || (was_cancelled && run.wait_for_cancel_confirmation().await);
                        let toast_key = danger_failure_toast_key(was_cancelled, cancel_confirmed, timed_out);
                        if !cancel_confirmed && timed_out {
                            return hand_off(run, ticket, &cancel, toast_key, message, cx).await;
                        }
                        if may_hand_off {
                            // The cancel was confirmed after all: nothing is left to cancel.
                            run.mark_settled();
                        }
                        ObjectConfirmOutcome::Failed { toast_key, message }
                    }
                };
                return Settled { outcome, run: Some(run), ticket: Some(ticket) };
            }
        }
    }
}

/// Awaits the guarded run while Cancel Query works.
async fn await_run(
    mut task: Task<Guarded<i64>>,
    ticket: &mut DangerTicket,
    cancel: &CancelButton,
    cx: &mut AsyncApp,
) -> Guarded<i64> {
    let mut watching = true;
    loop {
        if !watching {
            return task.await;
        }
        let event = match future::select(&mut task, Box::pin(ticket.next())).await {
            Either::Left((guarded, _)) => return guarded,
            Either::Right((event, _)) => event,
        };
        match event {
            Some(DangerConfirmEvent::CancelRunning) => cancel.click(cx),
            Some(_) => {}
            // The dialog went away (its window closed): only the run is left to wait for.
            None => watching = false,
        }
    }
}

/// `markHandedOff` and the `confirmSidebarDangerDialog` `finally` (`CT:1933-1947`): the dialog stays
/// loading with Cancel Query live and the slot busy until a cancel is confirmed (the
/// `watch(sidebarDangerRunningExecutionId)` close, `CT:1953-1958`).
///
/// When the dialog goes away first (Review A m3), nothing can send a cancel any more: the run settles
/// and the outcome is `Dismissed`, so the slot is freed.
async fn hand_off(
    run: Rc<DangerRun>,
    mut ticket: DangerTicket,
    cancel: &CancelButton,
    toast_key: &'static str,
    message: String,
    cx: &mut AsyncApp,
) -> Settled {
    run.mark_handed_off();
    cx.update(|cx| mark_handed_off(&run, cx));
    (cancel.on_event)(HandOffEvent::TimedOut { toast_key, message }, cx);
    let mut confirmed = run.wait_cancel_confirmed();
    let outcome = loop {
        let event = match future::select(&mut confirmed, Box::pin(ticket.next())).await {
            Either::Left(_) => break ObjectConfirmOutcome::CancelledAfterHandOff,
            Either::Right((event, _)) => event,
        };
        match event {
            Some(DangerConfirmEvent::CancelRunning) => cancel.click(cx),
            Some(_) => {}
            None => break ObjectConfirmOutcome::Dismissed,
        }
    };
    // Nothing is left to cancel.
    run.mark_settled();
    let ticket = (outcome == ObjectConfirmOutcome::CancelledAfterHandOff).then_some(ticket);
    Settled { outcome, run: Some(run), ticket }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;

    use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
    use futures::FutureExt as _;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};
    use crate::connection_dialog::overlay;
    use crate::objects::confirm::ConfirmKind;
    use crate::objects::ops::{ObjectOp, OpTarget, TableRef};
    use crate::query::guarded::tests::{CancelAnswer, FakeRunner};
    use crate::query::guarded::{FailureCode, GuardedSql, GuardedSqlMode, CANCEL_QUERY_MAX_ATTEMPTS};
    use crate::query::guards::tests::{config, ManualClock};
    use crate::query::guards::{Clock, ReadOnlyUnlocks};
    use crate::settings::editor::EditorSettingsView;
    use crate::widgets::danger_confirm::DangerConfirmDialog;
    use dbx_core::db_admin_sql::DatabaseObjectType;

    const TIMED_OUT: &str = "Query timed out after 30s";

    fn table() -> TableRef {
        TableRef { schema: Some("public".into()), name: "t".into() }
    }

    fn object_confirm(kind: ConfirmKind, op: ObjectOp, config: ConnectionConfig) -> ObjectConfirm {
        ObjectConfirm {
            kind,
            name: "t".into(),
            target: OpTarget { db_type: DatabaseType::Postgres, driver_profile: None, identifier_quote: None },
            op,
            sql: GuardedSql {
                config,
                database: "app".into(),
                schema: Some("public".into()),
                sql: String::new(),
                source_key: "production.sourceSidebar",
                mode: GuardedSqlMode::Query { timeout_secs: 30 },
            },
        }
    }

    fn truncate() -> ObjectConfirm {
        object_confirm(
            ConfirmKind::Truncate,
            ObjectOp::Truncate { table: table(), cascade: false },
            config("postgres", false, false),
        )
    }

    struct Harness {
        cx: VisualTestContext,
        fake: Rc<FakeRunner>,
        events: Rc<RefCell<Vec<HandOffEvent>>>,
        /// Every outcome `finish` got.
        finished: Rc<RefCell<Vec<ObjectConfirmOutcome>>>,
        /// When set, `finish`'s task (the caller's follow-ups) runs until this answers.
        finish_gate: Rc<RefCell<Option<futures::channel::oneshot::Receiver<()>>>>,
    }

    fn harness(cx: &mut TestAppContext) -> Harness {
        let mut cx = window(cx);
        let clock: Arc<dyn Clock> = Arc::new(Arc::new(ManualClock::default()));
        cx.update(|window, cx| {
            window.activate_window();
            cx.set_global(ReadOnlyUnlocks::new(clock, None));
            cx.set_global(EditorSettingsView::defaults());
        });
        cx.run_until_parked();
        Harness {
            cx,
            fake: Rc::new(FakeRunner::default()),
            events: Rc::default(),
            finished: Rc::default(),
            finish_gate: Rc::default(),
        }
    }

    impl Harness {
        fn start(&mut self, confirm: ObjectConfirm) -> Task<ObjectConfirmOutcome> {
            let runner: Rc<dyn SqlRunner> = self.fake.clone();
            let handle = self.cx.update(|window, _| window.window_handle());
            let events = self.events.clone();
            let on_event: Rc<dyn Fn(HandOffEvent, &mut AsyncApp)> =
                Rc::new(move |event, _: &mut AsyncApp| events.borrow_mut().push(event));
            let (finished, gate) = (self.finished.clone(), self.finish_gate.clone());
            let finish = move |outcome: ObjectConfirmOutcome, cx: &mut AsyncApp| -> Task<()> {
                finished.borrow_mut().push(outcome);
                match gate.borrow_mut().take() {
                    Some(follow_ups) => cx.spawn(async move |_: &mut AsyncApp| {
                        let _ = follow_ups.await;
                    }),
                    None => Task::ready(()),
                }
            };
            let task = self.cx.update(|_, cx| {
                cx.spawn(async move |cx| {
                    confirm_and_run_with_handoff(confirm, runner, handle, on_event, finish, cx).await
                })
            });
            self.cx.run_until_parked();
            task
        }

        fn finished(&self) -> Vec<ObjectConfirmOutcome> {
            self.finished.borrow().clone()
        }

        fn events(&self) -> Vec<HandOffEvent> {
            self.events.borrow().clone()
        }

        fn dialog(&mut self) -> Option<Entity<DangerConfirmDialog>> {
            self.cx.update(|window, cx| overlay::host(window, cx)?.read(cx).dialog().cloned()?.downcast().ok())
        }

        fn open(&mut self) -> bool {
            self.cx.debug_bounds("object-confirm").is_some()
        }

        fn loading(&mut self) -> bool {
            self.dialog().expect("the confirm is open").read_with(&self.cx, |dialog, _| dialog.is_loading())
        }

        fn busy(&mut self) -> bool {
            self.cx.update(|_, cx| danger_slot_busy(cx))
        }

        fn click(&mut self, selector: &'static str) {
            click(&mut self.cx, selector);
        }

        fn advance(&mut self, ms: u64) {
            self.cx.executor().advance_clock(Duration::from_millis(ms));
            self.cx.run_until_parked();
        }

        fn decided(&mut self, task: &mut Task<ObjectConfirmOutcome>) -> Option<ObjectConfirmOutcome> {
            self.cx.run_until_parked();
            (&mut *task).now_or_never()
        }

        fn toast(&mut self) -> Option<String> {
            self.cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
        }

        /// Truncate, Confirm, and the runner answers a client timeout.
        fn hand_off(&mut self) -> Task<ObjectConfirmOutcome> {
            self.fake.answer_execute(Err(TIMED_OUT.into()));
            let mut task = self.start(truncate());
            self.click("object-confirm-confirm");
            assert_eq!(self.decided(&mut task), None, "handed off: still running");
            task
        }
    }

    #[test]
    fn kinds_close_and_hand_off_as_vue() {
        use ConfirmKind::*;
        for kind in [DropObject, DropChild, AutoIncrement] {
            assert!(kind.closes_on_confirm() && !kind.hands_off(), "{kind:?}");
        }
        for kind in [DropTable, Truncate, Empty] {
            assert!(!kind.closes_on_confirm() && kind.hands_off(), "{kind:?}");
        }
        assert!(!Vacuum.closes_on_confirm() && !Vacuum.hands_off());
    }

    /// Review Focus 3: a client timeout with no confirmed cancel keeps the dialog loading with Cancel
    /// Query live, and the slot busy (`TM:513-519`, `CT:1933-1947`).
    #[gpui_kit::test]
    fn timeout_without_confirmed_cancel_hands_off(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        assert!(!h.busy());
        let _task = h.hand_off();
        assert_eq!(
            h.events(),
            [HandOffEvent::TimedOut { toast_key: "contextMenu.tableOperationTimedOut", message: TIMED_OUT.into() }]
        );
        assert!(h.open(), "the dialog stays");
        assert!(h.loading(), "loading: Esc, X and Cancel do nothing");
        assert!(h.cx.debug_bounds("object-confirm-cancel-running").is_some(), "Cancel Query is shown");
        assert!(h.busy(), "the slot stays busy");
        assert!(h.cx.update(|_, cx| cx.global::<DangerSlot>().handed_off()));
        // Esc does not close it.
        h.cx.simulate_keystrokes("escape");
        h.cx.run_until_parked();
        assert!(h.open());
        assert_eq!(h.events().len(), 1, "reported once");
    }

    #[gpui_kit::test]
    fn handed_off_cancel_confirmed_closes_and_frees_slot(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.hand_off();
        h.fake.answer_cancel(CancelAnswer::Now(true));
        h.click("object-confirm-cancel-running");
        assert_eq!(h.fake.cancels(), 1, "the backend is asked again after the hand-off");
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::CancelledAfterHandOff));
        assert!(!h.open());
        assert!(!h.busy());
        assert_eq!(h.events().len(), 1, "no pending warning");
    }

    /// Review Focus 3: five unconfirmed attempts warn once; the first attempt's late `true` closes the
    /// dialog and the outcome comes once (`TM:381-385`).
    #[gpui_kit::test]
    fn late_cancel_success_after_pending_finalizes_once(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.hand_off();
        let (late, answer) = futures::channel::oneshot::channel();
        h.fake.answer_cancel(CancelAnswer::Later(answer));
        for _ in 1..CANCEL_QUERY_MAX_ATTEMPTS {
            h.fake.answer_cancel(CancelAnswer::Now(false));
        }
        h.click("object-confirm-cancel-running");
        h.advance(2_000);
        assert_eq!(h.fake.cancels(), CANCEL_QUERY_MAX_ATTEMPTS);
        h.advance(8_000);
        assert_eq!(h.events().last(), Some(&HandOffEvent::CancelPending));
        assert_eq!(h.events().iter().filter(|event| **event == HandOffEvent::CancelPending).count(), 1);
        assert_eq!(h.decided(&mut task), None);
        assert!(h.open() && h.busy(), "still handed off");

        late.send(true).unwrap();
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::CancelledAfterHandOff));
        assert!(!h.open());
        assert!(!h.busy());
        assert_eq!(h.events().len(), 2, "TimedOut and one CancelPending, nothing more");
        assert_eq!(h.fake.cancels(), CANCEL_QUERY_MAX_ATTEMPTS);
    }

    /// Review Focus 3 (`ConnectionTree.dangerDialogGuard.spec.ts:7`): a new danger dialog is refused
    /// while a run holds the slot.
    #[gpui_kit::test]
    fn danger_dialog_refused_while_running(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        assert!(h.cx.update(|_, cx| may_open_danger_dialog(cx)), "free slot");
        assert_eq!(h.toast(), None);
        let _task = h.hand_off();
        assert!(!h.cx.update(|_, cx| may_open_danger_dialog(cx)));
        let expected = h.cx.update(|_, cx| t(cx, "contextMenu.dangerOperationAlreadyRunning").to_string());
        assert_eq!(h.toast(), Some(expected));
    }

    #[gpui_kit::test]
    fn non_timeout_failure_does_not_hand_off(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.fake.answer_execute(Err("permission denied".into()));
        let mut task = h.start(truncate());
        h.click("object-confirm-confirm");
        assert_eq!(
            h.decided(&mut task),
            Some(ObjectConfirmOutcome::Failed {
                toast_key: "contextMenu.tableOperationFailed",
                message: "permission denied".into()
            })
        );
        assert!(!h.open());
        assert!(!h.busy());
        assert!(h.events().is_empty());
    }

    #[gpui_kit::test]
    fn success_frees_the_slot(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.start(truncate());
        h.click("object-confirm-confirm");
        assert_eq!(
            h.decided(&mut task),
            Some(ObjectConfirmOutcome::Done { affected_rows: 1, toast_key: Some("contextMenu.truncateTableSuccess") })
        );
        assert!(!h.open() && !h.busy());
    }

    /// `closeOnConfirm` (`CT:1931`): a drop object closes at once, while the production prompt shows.
    #[gpui_kit::test]
    fn close_on_confirm_kind_closes_before_the_guard(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let op = ObjectOp::DropObject {
            object_type: DatabaseObjectType::View,
            schema: Some("public".into()),
            name: "v".into(),
            signature: None,
        };
        let mut task = h.start(object_confirm(ConfirmKind::DropObject, op, config("postgres", false, true)));
        assert!(h.open());
        h.click("object-confirm-confirm");
        assert!(!h.open(), "closed on Confirm");
        assert!(h.cx.debug_bounds("prompt-surface").is_some(), "the production prompt shows");
        assert!(!h.busy(), "a drop object takes no slot");
        assert_eq!(h.decided(&mut task), None);
        h.cx.simulate_keystrokes("escape");
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Declined));
        assert!(h.fake.calls().is_empty());
        assert_eq!(h.finished(), [ObjectConfirmOutcome::Declined], "finish gets the non-hand-off kinds too");
    }

    /// Ledger (b): `await onSuccess(node); endDangerRunningExecution()` (`TM:503-504`). The dialog
    /// stays loading and the slot busy until the caller's follow-ups (the data-tab refresh) finish.
    #[gpui_kit::test]
    fn slot_frees_after_the_follow_ups(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let (follow_ups_done, gate) = futures::channel::oneshot::channel();
        *h.finish_gate.borrow_mut() = Some(gate);
        let mut task = h.start(truncate());
        h.click("object-confirm-confirm");
        let done = ObjectConfirmOutcome::Done { affected_rows: 1, toast_key: Some("contextMenu.truncateTableSuccess") };
        assert_eq!(h.finished(), [done.clone()], "the follow-ups started");
        assert_eq!(h.decided(&mut task), None, "waits for the follow-ups");
        assert!(h.busy(), "the slot stays busy while the data tabs refresh");
        assert!(h.open() && h.loading(), "the dialog stays loading");
        assert!(!h.cx.update(|_, cx| may_open_danger_dialog(cx)), "a second danger dialog is refused");

        follow_ups_done.send(()).unwrap();
        assert_eq!(h.decided(&mut task), Some(done));
        assert!(!h.busy() && !h.open());
        assert_eq!(h.finished().len(), 1, "finished once");
    }

    /// Review A m3: a handed-off run whose dialog went away (its window closed) frees the slot; nothing
    /// is left that could send a cancel.
    #[gpui_kit::test]
    fn hand_off_frees_slot_when_dialog_goes_away(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.hand_off();
        assert!(h.busy());
        let dialog = h.dialog().expect("the handed-off dialog is open");
        dialog.update(&mut h.cx, |dialog, _| dialog.drop_ticket_sender());
        drop(dialog);
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Dismissed));
        assert!(!h.busy(), "the slot is free again");
        assert!(h.cx.update(|_, cx| may_open_danger_dialog(cx)), "a new danger dialog may open");
        assert_eq!(h.finished(), [ObjectConfirmOutcome::Dismissed]);
        assert!(h.fake.cancels() == 0, "no cancel is sent on its own");
    }

    /// Review A m4: a Cancel Query clicked before the client timeout keeps firing its attempts after
    /// the run fails with the timeout (`TM:268-313`: up to five within 10 s).
    #[gpui_kit::test]
    fn pre_timeout_cancel_keeps_retrying_after_hand_off(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let execute = h.fake.answer_execute_later();
        let (_slow, slow_answer) = futures::channel::oneshot::channel();
        h.fake.answer_cancel(CancelAnswer::Later(slow_answer));
        for _ in 1..CANCEL_QUERY_MAX_ATTEMPTS {
            h.fake.answer_cancel(CancelAnswer::Now(false));
        }
        let mut task = h.start(truncate());
        h.click("object-confirm-confirm");
        h.click("object-confirm-cancel-running");
        assert_eq!(h.fake.cancels(), 1, "attempt 1 is slow");
        h.advance(1_000);
        execute.send(Err(TIMED_OUT.into())).unwrap();
        h.cx.run_until_parked();
        h.advance(1_000);
        assert_eq!(h.fake.cancels(), CANCEL_QUERY_MAX_ATTEMPTS, "the retries go on after the timeout");
        h.advance(8_000);
        assert_eq!(h.decided(&mut task), None, "handed off: no attempt was confirmed");
        // The click's own `Pending` warning may come before or after the hand-off report.
        assert!(h.events().contains(&HandOffEvent::TimedOut {
            toast_key: "contextMenu.tableOperationCancelUnconfirmed",
            message: TIMED_OUT.into()
        }));
        assert!(h.open() && h.busy());
        assert_eq!(h.fake.cancels(), CANCEL_QUERY_MAX_ATTEMPTS);
    }

    /// Ledger (a): a structured JDBC / agent timeout at the execute stage hands off even when its text
    /// says nothing about a query (`queryError.ts:20-22`).
    #[gpui_kit::test]
    fn structured_execute_timeout_hands_off(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let code =
            FailureCode { message_key: "backendErrors.jdbc.operationTimedOut".into(), stage: Some("execute".into()) };
        h.fake.answer_execute_failure("DBX-JDBC-2002", code);
        let mut task = h.start(truncate());
        h.click("object-confirm-confirm");
        assert_eq!(h.decided(&mut task), None, "handed off");
        assert_eq!(
            h.events(),
            [HandOffEvent::TimedOut {
                toast_key: "contextMenu.tableOperationTimedOut",
                message: "DBX-JDBC-2002".into()
            }]
        );
        assert!(h.open() && h.busy());
    }

    /// Ledger (a): the structured stage wins over the text. A connect-stage timeout is not a query
    /// timeout, so the run settles with the plain failure toast.
    #[gpui_kit::test]
    fn structured_connect_timeout_does_not_hand_off(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let code =
            FailureCode { message_key: "backendErrors.jdbc.operationTimedOut".into(), stage: Some("connect".into()) };
        h.fake.answer_execute_failure(TIMED_OUT, code);
        let mut task = h.start(truncate());
        h.click("object-confirm-confirm");
        assert_eq!(
            h.decided(&mut task),
            Some(ObjectConfirmOutcome::Failed {
                toast_key: "contextMenu.tableOperationFailed",
                message: TIMED_OUT.into()
            })
        );
        assert!(!h.open() && !h.busy());
        assert!(h.events().is_empty());
    }
}
