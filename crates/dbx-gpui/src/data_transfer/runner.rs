//! The transfer runner: `startDataTransferTask` (`useExportTracker.ts:563-621`) over the tracker's pure
//! half ([`TaskTracker::begin_data_transfer`] and friends, P3.1 Task 5).
//!
//! The run is owned by the tracker entity, not by the dialog: it is a detached task on
//! [`TaskTrackerView`], so it outlives the dialog that started it (the dialog closes on start).
//!
//! - **Running.** [`TransferBackend::start`] has already spawned the run on `services::runtime()` when
//!   it returns its future, and the runner drives that future to its end. Nothing is dropped or aborted
//!   from here: an early end goes through `cancel_transfer` (the tracker's default `Transfer` route).
//!   The backend's progress callback only sends into a channel, and every entity update happens here.
//! - **A start failure** (Vue's `catch`) marks the task Error through `fail_transfer_start`, and the
//!   `finally` ends the run set through `end_transfer_run`. Every exit path ends the run set.
//! - **R11.** A channel that closes without a terminal event marks the task Error with an empty message
//!   (the row shows the Error status). Only the transfer id is logged.
//! - **R2.** The Mongo structure-only code and the two Chinese skip suffixes of the backend are shown as
//!   GPUI English keys; the wire values are unchanged.

use std::rc::Rc;

use dbx_app::transfer::{
    tauri_start_error, TransferProgress, TransferRequest, TransferStatus, MONGO_STRUCTURE_ONLY_UNSUPPORTED,
};
use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui_kit::{App, AsyncApp, WeakEntity};

use super::backend::TransferBackend;
use crate::i18n::I18n;
use crate::tasks::model::{is_terminal_transfer_progress, TaskStatus, TransferBegin};
use crate::tasks::{tracker, TaskTrackerView};

/// What runs after a terminal Done whose task is still Done (`options.onDone`).
pub type OnTransferDone = Box<dyn FnOnce(&TransferRequest, &mut App)>;

/// The i18n key of the Mongo structure-only error (R2, adopted as English).
pub const MONGO_STRUCTURE_ONLY_KEY: &str = "gpui.transfer.mongoStructureOnlyUnsupported";

/// `startDataTransferTask`. [`TransferBegin::Start`] means the run was started; the other two leave the
/// backend untouched (`AlreadyRunning`: the id is already running; `Blocked`: an active transfer writes
/// an overlapping target table, and the task is Error with `transfer.targetTableBusy`).
pub fn start_data_transfer_task(
    request: TransferRequest,
    label: String,
    backend: Rc<dyn TransferBackend>,
    on_done: Option<OnTransferDone>,
    cx: &mut App,
) -> TransferBegin {
    let Some(tracker) = tracker(cx) else {
        return TransferBegin::Blocked;
    };
    let i18n = cx.try_global::<I18n>().cloned();
    let translate = {
        let i18n = i18n.clone();
        move |key: &str, args: &[(&str, &str)]| match &i18n {
            Some(i18n) => i18n.translate(key, args),
            None => key.to_string(),
        }
    };
    let id = request.transfer_id.clone();
    let begin = tracker.update(cx, |view, cx| {
        let mut begin = TransferBegin::Blocked;
        view.update_model(cx, |model| {
            begin = model.begin_data_transfer(&request, &label, |tables| {
                translate("transfer.targetTableBusy", &[("tables", &tables.join(", "))])
            });
        });
        begin
    });
    if begin != TransferBegin::Start {
        return begin;
    }
    // The backend spawns the run now; the future below only reports how it began.
    let (sender, events) = mpsc::unbounded();
    let started = backend.start(request.clone(), sender);
    let weak = tracker.downgrade();
    tracker.update(cx, |_, cx| {
        cx.spawn(async move |_, cx| {
            let outcome = started.await;
            drive(weak, id, request, outcome, events, on_done, i18n, cx).await;
        })
        .detach();
    });
    begin
}

/// The task body: the start outcome, the events until the terminal one, the on-done hook, the `finally`.
#[allow(clippy::too_many_arguments)]
async fn drive(
    view: WeakEntity<TaskTrackerView>,
    id: String,
    request: TransferRequest,
    started: Result<(), String>,
    mut events: mpsc::UnboundedReceiver<TransferProgress>,
    on_done: Option<OnTransferDone>,
    i18n: Option<I18n>,
    cx: &mut AsyncApp,
) {
    let translate = |key: &str, args: &[(&str, &str)]| match &i18n {
        Some(i18n) => i18n.translate(key, args),
        None => key.to_string(),
    };
    let update = |cx: &mut AsyncApp, f: &mut dyn FnMut(&mut crate::tasks::model::TaskTracker)| {
        let _ = view.update(cx, |view, cx| view.update_model(cx, |model| f(model)));
    };

    if let Err(error) = started {
        // `catch`, then `finally`.
        let message = start_error_text(error, &translate);
        update(cx, &mut |model| {
            model.fail_transfer_start(&id, message.clone());
            model.end_transfer_run(&id);
        });
        return;
    }

    let mut terminal: Option<TransferStatus> = None;
    while let Some(event) = events.next().await {
        // The listener of `api.startTransfer` ignores another transfer's events.
        if event.transfer_id != id {
            continue;
        }
        let event = localize_progress(event, &translate);
        let is_terminal = is_terminal_transfer_progress(&event);
        if is_terminal {
            terminal = Some(event.status.clone());
        }
        update(cx, &mut |model| model.update_data_transfer(&id, &event, None));
        if is_terminal {
            break;
        }
    }

    if terminal.is_none() {
        // R11: the run ended without telling us how.
        eprintln!("[DBX][transfer] progress channel closed without a terminal event: {id}");
        update(cx, &mut |model| model.fail_transfer_start(&id, String::new()));
    }

    let finished_ok = matches!(terminal, Some(TransferStatus::Done))
        && view
            .read_with(cx, |view, _| view.model.task(&id).is_some_and(|task| task.status == TaskStatus::Done))
            .unwrap_or(false);
    if finished_ok {
        if let Some(on_done) = on_done {
            cx.update(|cx| on_done(&request, cx));
        }
    }
    // `finally`.
    update(cx, &mut |model| model.end_transfer_run(&id));
}

/// The text of a start failure. The Mongo structure-only code is the GPUI English key (R2); any other
/// error goes through `tauri_start_error` as Vue's catch receives it.
pub fn start_error_text(error: String, translate: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
    if error == MONGO_STRUCTURE_ONLY_UNSUPPORTED {
        return translate(MONGO_STRUCTURE_ONLY_KEY, &[]);
    }
    tauri_start_error(error)
}

/// A terminal event with the skip suffix of its error translated (R2).
fn localize_progress(
    mut event: TransferProgress,
    translate: &dyn Fn(&str, &[(&str, &str)]) -> String,
) -> TransferProgress {
    if event.terminal {
        event.error = event.error.take().map(|error| localize_skip_suffix(&error, translate));
    }
    event
}

/// `，跳过 N 个已存在对象` (a Done that only skipped: the whole message) and `；跳过 N 个已存在对象` (after a
/// failure summary) as `transfer.skippedExistingObjects`. Text without the suffix is unchanged.
pub fn localize_skip_suffix(text: &str, translate: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
    const TAIL: &str = " 个已存在对象";
    const COUNT_PREFIX: &str = "跳过 ";
    let Some(body) = text.strip_suffix(TAIL) else { return text.to_string() };
    let Some(at) = body.rfind(['，', '；']) else { return text.to_string() };
    let Some(separator) = body[at..].chars().next() else { return text.to_string() };
    let head = &body[..at];
    let Some(count) = body[at + separator.len_utf8()..].strip_prefix(COUNT_PREFIX) else {
        return text.to_string();
    };
    if count.is_empty() || !count.chars().all(|c| c.is_ascii_digit()) {
        return text.to_string();
    }
    let skipped = translate("transfer.skippedExistingObjects", &[("count", count)]);
    match (separator, head.is_empty()) {
        ('，', true) => skipped,
        ('，', false) => format!("{head}, {skipped}"),
        _ => format!("{head}; {skipped}"),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use dbx_core::transfer::TransferContent;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::window;
    use crate::data_transfer::test_support::{progress, request, ScriptedBackend};
    use crate::tasks::model::{CancelRoute, TaskKind};

    struct Rig {
        cx: VisualTestContext,
        backend: Rc<ScriptedBackend>,
        tracker: Entity<TaskTrackerView>,
        /// The request each id started with: the probe replays its target.
        started: std::collections::HashMap<String, TransferRequest>,
    }

    fn rig(cx: &mut TestAppContext) -> Rig {
        let mut cx = window(cx);
        cx.update(|_, cx| crate::tasks::install(cx));
        let tracker = cx.update(|_, cx| crate::tasks::tracker(cx).expect("installed"));
        Rig { cx, backend: Rc::new(ScriptedBackend::default()), tracker, started: Default::default() }
    }

    impl Rig {
        fn start(&mut self, request: TransferRequest, on_done: Option<OnTransferDone>) -> TransferBegin {
            self.started.insert(request.transfer_id.clone(), request.clone());
            let backend: Rc<dyn TransferBackend> = self.backend.clone();
            let begin = self.cx.update(|_, cx| {
                start_data_transfer_task(request.clone(), "shop \u{2192} warehouse".into(), backend, on_done, cx)
            });
            self.cx.run_until_parked();
            begin
        }

        fn task(&mut self, id: &str) -> Option<crate::tasks::model::BackgroundTask> {
            let tracker = self.tracker.clone();
            self.cx.update(|_, cx| tracker.read(cx).model.task(id).cloned())
        }

        /// Whether the run set holds `id`: beginning it again answers `AlreadyRunning`. A probe that did
        /// begin is ended again.
        fn run_set_has(&mut self, id: &str) -> bool {
            // The same target as the run: beginning rewrites the task's target to the probe's.
            let probe = self.started.get(id).cloned().unwrap_or_else(|| request(id, &["probe-table"]));
            let tracker = self.tracker.clone();
            self.cx.update(|_, cx| {
                tracker.update(cx, |view, _| {
                    let begin = view.model.begin_data_transfer(&probe, "probe", |_| String::new());
                    if begin == TransferBegin::Start {
                        view.model.end_transfer_run(id);
                    }
                    begin == TransferBegin::AlreadyRunning
                })
            })
        }

        fn counter(&self) -> (Rc<Cell<usize>>, OnTransferDone) {
            let calls = Rc::new(Cell::new(0));
            let seen = calls.clone();
            (calls, Box::new(move |_, _| seen.set(seen.get() + 1)))
        }
    }

    /// `findActiveOverlappingTransfer` (ET:366-381): two transfers into `warehouse.public.orders`.
    #[gpui_kit::test]
    fn overlapping_target_table_is_blocked_without_backend_call(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        assert_eq!(rig.start(request("a", &["orders"]), None), TransferBegin::Start);
        assert_eq!(rig.start(request("b", &["orders", "items"]), None), TransferBegin::Blocked);
        assert_eq!(rig.backend.start_count(), 1, "the blocked transfer never reaches the backend");
        let blocked = rig.task("b").expect("the blocked task is listed");
        assert_eq!(blocked.status, TaskStatus::Error);
        assert_eq!(
            blocked.error_message.as_deref(),
            Some("Another transfer is already writing target table(s): orders")
        );
        assert!(blocked.finished_at.is_some(), "the overlap freezes the duration");
        assert_eq!(rig.task("a").map(|task| task.status), Some(TaskStatus::Running));
    }

    /// R2: the Mongo code reaches the task as the GPUI English text, the run set ends, and the status is Error.
    #[gpui_kit::test]
    fn start_error_marks_task_error_with_mongo_english_text(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        *rig.backend.start_answer.borrow_mut() = Some(Err(MONGO_STRUCTURE_ONLY_UNSUPPORTED.to_string()));
        let mut mongo = request("m", &["docs"]);
        mongo.content = TransferContent::StructureOnly;
        assert_eq!(rig.start(mongo, None), TransferBegin::Start);
        let task = rig.task("m").expect("task");
        assert_eq!(task.status, TaskStatus::Error);
        assert_eq!(task.error_message.as_deref(), Some("MongoDB does not support structure-only transfer"));
        assert!(!rig.run_set_has("m"), "the run set ended");
    }

    /// `catch`: another start failure keeps the backend's text.
    #[gpui_kit::test]
    fn start_error_keeps_other_messages(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        *rig.backend.start_answer.borrow_mut() =
            Some(Err("Read-only mode: connection 'x' has read-only protection enabled. Transfer blocked.".into()));
        rig.start(request("r", &["orders"]), None);
        let task = rig.task("r").expect("task");
        assert_eq!(task.status, TaskStatus::Error);
        assert_eq!(
            task.error_message.as_deref(),
            Some("Read-only mode: connection 'x' has read-only protection enabled. Transfer blocked.")
        );
        assert!(!rig.run_set_has("r"));
    }

    #[gpui_kit::test]
    fn progress_updates_task_until_terminal(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.start(request("p", &["a", "b"]), None);
        assert!(rig.run_set_has("p"), "the run set holds the id while it runs");
        assert_eq!(
            rig.start(request("q", &["a"]), None),
            TransferBegin::Blocked,
            "the probe left the running task's target tables alone"
        );
        let mut running = progress("p", TransferStatus::Running, false);
        running.table = "a".into();
        running.table_index = 1;
        running.total_tables = 2;
        running.rows_transferred = 40;
        running.total_rows = Some(100);
        rig.backend.push(running);
        rig.cx.run_until_parked();
        let task = rig.task("p").expect("task");
        assert_eq!((task.status, task.current_table.as_str(), task.rows_exported), (TaskStatus::Running, "a", 40));
        assert_eq!(task.kind, TaskKind::DataTransfer);
        assert!(rig.run_set_has("p"));

        rig.backend.push(progress("p", TransferStatus::Done, true));
        rig.cx.run_until_parked();
        let task = rig.task("p").expect("task");
        assert_eq!(task.status, TaskStatus::Done);
        assert!(task.finished_at.is_some());
        assert!(!rig.run_set_has("p"), "the terminal event ends the run");
    }

    #[gpui_kit::test]
    fn done_refreshes_target_tree_once(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        let (calls, on_done) = rig.counter();
        rig.start(request("d", &["orders"]), Some(on_done));
        rig.backend.push(progress("d", TransferStatus::TableDone, false));
        rig.backend.push(progress("d", TransferStatus::Done, true));
        rig.cx.run_until_parked();
        rig.backend.close();
        rig.cx.run_until_parked();
        assert_eq!(calls.get(), 1);
    }

    /// `terminalStatus === "done" && task.status === "Done"`: no hook without a hook, and none for a
    /// transfer that ended Error or Cancelled.
    #[gpui_kit::test]
    fn error_terminal_does_not_refresh(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        let (error_calls, on_error) = rig.counter();
        rig.start(request("e", &["orders"]), Some(on_error));
        let mut failed = progress("e", TransferStatus::Error, true);
        failed.error = Some("1 table(s) failed: orders".into());
        rig.backend.push(failed);
        rig.cx.run_until_parked();
        assert_eq!(rig.task("e").map(|task| task.status), Some(TaskStatus::Error));
        assert_eq!(error_calls.get(), 0);

        let (cancel_calls, on_cancel) = rig.counter();
        rig.start(request("c", &["items"]), Some(on_cancel));
        rig.backend.push(progress("c", TransferStatus::Cancelled, true));
        rig.cx.run_until_parked();
        assert_eq!(rig.task("c").map(|task| task.status), Some(TaskStatus::Cancelled));
        assert_eq!(cancel_calls.get(), 0);
    }

    /// R2 / `A:transfer.rs:469-475` (`dbx-app`): both Chinese suffixes reach the task as English.
    #[gpui_kit::test]
    fn skip_suffix_reaches_task_error_in_english(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.start(request("s", &["orders"]), None);
        let mut done = progress("s", TransferStatus::Done, true);
        done.error = Some("\u{ff0c}\u{8df3}\u{8fc7} 3 \u{4e2a}\u{5df2}\u{5b58}\u{5728}\u{5bf9}\u{8c61}".into());
        rig.backend.push(done);
        rig.cx.run_until_parked();
        let task = rig.task("s").expect("task");
        assert_eq!(task.status, TaskStatus::Done);
        assert_eq!(task.error_message.as_deref(), Some("Skipped 3 existing object(s)"));

        rig.backend.close();
        rig.start(request("f", &["items"]), None);
        let mut failed = progress("f", TransferStatus::Error, true);
        failed.error = Some(
            "1 table(s) failed: items\u{ff1b}\u{8df3}\u{8fc7} 2 \u{4e2a}\u{5df2}\u{5b58}\u{5728}\u{5bf9}\u{8c61}"
                .into(),
        );
        rig.backend.push(failed);
        rig.cx.run_until_parked();
        let task = rig.task("f").expect("task");
        assert_eq!(task.status, TaskStatus::Error);
        assert_eq!(task.error_message.as_deref(), Some("1 table(s) failed: items; Skipped 2 existing object(s)"));
    }

    /// R11: the channel closes with no terminal event.
    #[gpui_kit::test]
    fn channel_closed_without_terminal_marks_error(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        let (calls, on_done) = rig.counter();
        rig.start(request("x", &["orders"]), Some(on_done));
        rig.backend.push(progress("x", TransferStatus::Running, false));
        rig.cx.run_until_parked();
        assert_eq!(rig.task("x").map(|task| task.status), Some(TaskStatus::Running));
        rig.backend.close();
        rig.cx.run_until_parked();
        let task = rig.task("x").expect("task");
        assert_eq!(task.status, TaskStatus::Error);
        assert!(task.error_message.as_deref().is_none_or(str::is_empty), "an empty message");
        assert!(task.finished_at.is_some());
        assert_eq!(calls.get(), 0);
        assert!(!rig.run_set_has("x"), "the run set ended");
    }

    /// The default cancel route of a runner task is `cancel_transfer`.
    #[gpui_kit::test]
    fn popover_cancel_routes_to_cancel_transfer(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.start(request("k", &["orders"]), None);
        let tracker = rig.tracker.clone();
        let (route, custom) =
            rig.cx.update(|_, cx| (tracker.read(cx).model.cancel_route("k"), tracker.read(cx).has_cancel_handler("k")));
        assert_eq!(route, Some(CancelRoute::Transfer));
        assert!(!custom, "no custom handler");
        rig.cx.update(|_, cx| tracker.update(cx, |view, cx| view.cancel("k", cx)));
        // The default route sets the core's cancel flag on the runtime.
        let runtime = crate::services::runtime().expect("runtime");
        let mut seen = false;
        for _ in 0..100 {
            seen = runtime.block_on(dbx_core::transfer::is_cancelled("k"));
            if seen {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        runtime.block_on(dbx_core::transfer::clear_cancelled("k"));
        assert!(seen, "cancel_transfer set the flag");
    }

    #[test]
    fn skip_suffix_translation_rules() {
        let tr = |key: &str, args: &[(&str, &str)]| {
            assert_eq!(key, "transfer.skippedExistingObjects");
            format!("Skipped {} existing object(s)", args[0].1)
        };
        assert_eq!(localize_skip_suffix("plain error", &tr), "plain error");
        assert_eq!(
            localize_skip_suffix("\u{ff0c}\u{8df3}\u{8fc7} 12 \u{4e2a}\u{5df2}\u{5b58}\u{5728}\u{5bf9}\u{8c61}", &tr),
            "Skipped 12 existing object(s)"
        );
        assert_eq!(
            localize_skip_suffix("a\u{ff1b}\u{8df3}\u{8fc7} 1 \u{4e2a}\u{5df2}\u{5b58}\u{5728}\u{5bf9}\u{8c61}", &tr),
            "a; Skipped 1 existing object(s)"
        );
        // Not the suffix: no digits, or another prefix.
        assert_eq!(
            localize_skip_suffix("\u{ff0c}\u{8df3}\u{8fc7} x \u{4e2a}\u{5df2}\u{5b58}\u{5728}\u{5bf9}\u{8c61}", &tr)
                .contains('x'),
            true
        );
        assert_eq!(
            localize_skip_suffix("\u{ff0c}\u{8df3}\u{8fc7}  \u{4e2a}\u{5df2}\u{5b58}\u{5728}\u{5bf9}\u{8c61}", &tr)
                .contains("Skipped"),
            false
        );
    }
}
