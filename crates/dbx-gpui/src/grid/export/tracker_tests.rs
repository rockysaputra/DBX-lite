//! The grid export and the background tracker (P3.1 Task 6, Ruling R9). The backend is replaced by a
//! channel the test feeds, so nothing here touches a database: it checks what `export_attach`
//! does with the events, the cancel handler and the dialog's Minimize. Written, not run.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use dbx_app::export::{ExportStatus, TableExportProgress};
use futures::channel::mpsc;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

use super::progress::{ExportProgressDialog, ExportProgressState, EXPORT_PROGRESS_WIDTH};
use super::*;
use crate::connection_dialog::modal_queue::test_support::{click, window};
use crate::grid::{CompactResult, GridSource};
use crate::tasks::model::{CancelRoute, TaskKind, TaskStatus};
use crate::tasks::TaskTrackerView;
use crate::workspace::title_bar::Toast;

fn ints() -> Arc<CompactResult> {
    let rows: Vec<Value> = (0..3).map(|i| json!([i, i * 2])).collect();
    let result: dbx_core::db::QueryResult = serde_json::from_value(json!({
        "columns": ["a", "b"], "column_types": ["int4", "int4"], "rows": rows,
        "affected_rows": 0, "execution_time_ms": 7,
    }))
    .expect("result");
    Arc::new(CompactResult::from(result))
}

fn progress(id: &str, status: ExportStatus, rows: u64, total: Option<u64>) -> TableExportProgress {
    TableExportProgress {
        export_id: id.to_string(),
        table_name: String::new(),
        rows_exported: rows,
        total_rows: total,
        status,
        error_message: None,
    }
}

/// One started export: the sender is the backend, `cancels` counts its cancel handler's calls.
struct Started {
    tx: mpsc::UnboundedSender<TableExportProgress>,
    cancels: Rc<Cell<usize>>,
}

struct Rig {
    cx: VisualTestContext,
    grid: Entity<DataGrid>,
    tracker: Entity<TaskTrackerView>,
}

fn rig(cx: &mut TestAppContext) -> Rig {
    let mut cx = window(cx);
    cx.update(|_, cx| tasks::install(cx));
    let tracker = cx.update(|_, cx| tasks::tracker(cx).expect("tracker"));
    let grid = cx.update(|window, cx| cx.new(|cx| DataGrid::new(GridSource::new(ints()), window, cx)));
    cx.run_until_parked();
    Rig { cx, grid, tracker }
}

impl Rig {
    /// `export_start_backend` after the request went out: the dialog (shown in the prompt layer when
    /// `show`), the tracker row and the cancel handler.
    fn start(&mut self, export_id: &str, file_path: &str, show: bool) -> Started {
        self.start_with(export_id, file_path, show, false)
    }

    fn start_with(&mut self, export_id: &str, file_path: &str, show: bool, toast_on_error: bool) -> Started {
        let (tx, rx) = mpsc::unbounded();
        let cancels = Rc::new(Cell::new(0));
        let seen = cancels.clone();
        let tracking = ExportTracking {
            table_name: "users".into(),
            format: "csv".into(),
            file_path: file_path.into(),
            export_id: export_id.into(),
            cancel: Rc::new(move |_| seen.set(seen.get() + 1)),
            toast_on_error,
            stopped_message: "Export task stopped".into(),
        };
        let grid = self.grid.clone();
        let file_path = file_path.to_string();
        self.cx.update(|window, cx| {
            grid.update(cx, |grid, cx| {
                grid.export.busy = true;
                let mut state = ExportProgressState::running("Exporting Table Data".into(), "users", "csv", &file_path);
                // As `export_start_backend` does (`UX:1205`): the tracker carries a minimized export.
                state.can_minimize = true;
                let dialog: Entity<ExportProgressDialog> = cx.new(|cx| ExportProgressDialog::new(state, cx));
                let focus = dialog.read(cx).focus_handle().clone();
                let shown = show && show_prompt(&dialog, EXPORT_PROGRESS_WIDTH, &focus, window, cx);
                assert_eq!(shown, show, "the progress prompt opens");
                grid.export_attach(dialog, shown, rx, tracking, window, cx);
            });
        });
        self.cx.run_until_parked();
        Started { tx, cancels }
    }

    fn send(&mut self, started: &Started, progress: TableExportProgress) {
        started.tx.unbounded_send(progress).expect("the export is listening");
        self.cx.run_until_parked();
    }

    fn status(&mut self, id: &str) -> Option<TaskStatus> {
        self.cx.update(|_, cx| self.tracker.read(cx).model.task(id).map(|task| task.status))
    }

    fn cancel(&mut self, id: &str) {
        self.tracker.update(&mut self.cx, |view, cx| view.cancel(id, cx));
    }

    fn busy(&mut self) -> bool {
        self.cx.update(|_, cx| self.grid.read(cx).export_busy())
    }
}

#[gpui_kit::test]
fn grid_table_export_registers_task_and_tracks_progress(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let export = rig.start("e1", "/tmp/out/users.csv", false);
    // Registered at the start (`UX:1207`): the row, its file and the custom cancel handler.
    rig.cx.update(|_, cx| {
        let view = rig.tracker.read(cx);
        let task = view.model.task("e1").expect("the task is registered at the start");
        assert_eq!(
            (task.kind, task.status, task.label.as_str(), task.format.as_str(), task.file_path.as_str()),
            (TaskKind::TableExport, TaskStatus::Running, "users", "csv", "/tmp/out/users.csv")
        );
        assert_eq!(view.model.cancel_route("e1"), Some(CancelRoute::Handler));
    });
    rig.send(&export, progress("e1", ExportStatus::Writing, 50, Some(100)));
    rig.cx.update(|_, cx| {
        let task = rig.tracker.read(cx).model.task("e1").unwrap().clone();
        assert_eq!((task.rows_exported, task.total_rows, task.status), (50, Some(100), TaskStatus::Writing));
    });
    rig.send(&export, progress("e1", ExportStatus::Done, 100, Some(100)));
    assert_eq!(rig.status("e1"), Some(TaskStatus::Done));
    let toast = rig.cx.update(|_, cx| Toast::message(cx));
    assert_eq!(toast.as_deref(), Some("Exported"), "grid.exported");
}

#[gpui_kit::test]
fn minimize_hides_dialog_and_export_continues(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let export = rig.start("e1", "/tmp/out/users.csv", true);
    assert!(rig.cx.debug_bounds("export-progress").is_some(), "the dialog shows");
    click(&mut rig.cx, "export-progress-minimize");
    assert!(rig.cx.debug_bounds("export-progress").is_none(), "Minimize hides it");
    assert!(!rig.busy(), "the grid is free for another export (no guard after Minimize in Vue)");
    assert_eq!(rig.status("e1"), Some(TaskStatus::Running), "the export is still running");
    rig.send(&export, progress("e1", ExportStatus::Writing, 10, Some(100)));
    assert_eq!(rig.status("e1"), Some(TaskStatus::Writing));
    // The terminal event: the task is Done, the toast shows, and nothing waits for a dialog Close.
    rig.send(&export, progress("e1", ExportStatus::Done, 100, Some(100)));
    assert_eq!(rig.status("e1"), Some(TaskStatus::Done));
    assert_eq!(rig.cx.update(|_, cx| Toast::message(cx)).as_deref(), Some("Exported"));
    assert!(!rig.busy());
    assert!(rig.cx.update(|_, cx| rig.grid.read(cx).export.progress_subscriptions.is_empty()));
}

/// Review B I4: after Minimize the same grid starts another export (`DataGrid.vue:13592`, no busy
/// guard in `useDataGridExport`); both run as tracker rows, and the first one ending leaves the
/// second's dialog wired.
#[gpui_kit::test]
fn minimized_export_frees_the_grid_for_another_export(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let e1 = rig.start("e1", "/tmp/out/users.csv", true);
    click(&mut rig.cx, "export-progress-minimize");
    assert!(!rig.busy());

    let e2 = rig.start("e2", "/tmp/out/users.json", true);
    assert!(rig.cx.debug_bounds("export-progress").is_some(), "e2's dialog shows");
    assert_eq!((rig.status("e1"), rig.status("e2")), (Some(TaskStatus::Running), Some(TaskStatus::Running)));

    rig.send(&e1, progress("e1", ExportStatus::Done, 100, Some(100)));
    assert_eq!(rig.status("e1"), Some(TaskStatus::Done));
    assert!(rig.busy(), "e2's open dialog still holds the grid");

    // e2's dialog Cancel still reaches e2's handler (e1's end dropped only its own subscription).
    click(&mut rig.cx, "export-progress-cancel");
    assert_eq!((e1.cancels.get(), e2.cancels.get()), (0, 1));
    rig.send(&e2, progress("e2", ExportStatus::Cancelled, 10, Some(100)));
    click(&mut rig.cx, "export-progress-close");
    assert!(!rig.busy());
    assert!(rig.cx.update(|_, cx| rig.grid.read(cx).export.progress_subscriptions.is_empty()));
}

/// Review B M11: the query-result row is "Query Result" (`UX:1330`) even when the grid shows a
/// table; a table export keeps the table name (`UX:1207`).
#[test]
fn query_result_export_row_is_labelled_query_result() {
    assert_eq!(tracker_label(false, "users"), "Query Result");
    assert_eq!(tracker_label(true, "users"), "users");
}

#[gpui_kit::test]
fn cancel_from_popover_cancels_grid_export(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let export = rig.start("e1", "/tmp/out/users.csv", false);
    rig.cancel("e1");
    assert_eq!(export.cancels.get(), 1, "the custom handler ran");
}

#[gpui_kit::test]
fn dialog_cancel_runs_the_same_handler(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let export = rig.start("e1", "/tmp/out/users.csv", true);
    click(&mut rig.cx, "export-progress-cancel");
    assert_eq!(export.cancels.get(), 1);
}

#[gpui_kit::test]
fn handler_unregistered_after_terminal(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let export = rig.start("e1", "/tmp/out/users.csv", false);
    assert!(rig.cx.update(|_, cx| rig.tracker.read(cx).has_cancel_handler("e1")));
    rig.send(&export, progress("e1", ExportStatus::Cancelled, 10, Some(100)));
    assert!(!rig.cx.update(|_, cx| rig.tracker.read(cx).has_cancel_handler("e1")));
    assert_eq!(rig.status("e1"), Some(TaskStatus::Cancelled));
    assert!(!rig.busy(), "a hidden dialog finishes the export at the terminal event");
}

/// Review Focus 1: a cancel that lands after `Done` sends nothing.
#[gpui_kit::test]
fn cancel_after_done_sends_nothing(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let export = rig.start("e1", "/tmp/out/users.csv", false);
    rig.send(&export, progress("e1", ExportStatus::Done, 100, Some(100)));
    rig.cancel("e1");
    assert_eq!(export.cancels.get(), 0, "no handler call for a finished task");
    assert_eq!(rig.status("e1"), Some(TaskStatus::Done), "and Done stays Done");
}

/// Review Focus 2: two exports to one file are two rows, and a cancel reaches one of them.
#[gpui_kit::test]
fn two_grid_exports_same_path_cancel_one_keeps_other(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let a = rig.start("a", "/tmp/out/users.csv", false);
    let b = rig.start("b", "/tmp/out/users.csv", false);
    assert_eq!(rig.cx.update(|_, cx| rig.tracker.read(cx).model.tasks().len()), 2);
    rig.cancel("a");
    assert_eq!((a.cancels.get(), b.cancels.get()), (1, 0), "only A's handler runs");
    assert_eq!(rig.status("b"), Some(TaskStatus::Running), "B keeps running");
    assert!(rig.cx.update(|_, cx| rig.tracker.read(cx).has_cancel_handler("b")));
}

/// The run ended without a terminal event (the task was dropped): the row does not spin forever.
#[gpui_kit::test]
fn a_run_that_stops_without_a_terminal_event_fails_the_row(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let export = rig.start("e1", "/tmp/out/users.csv", false);
    drop(export.tx);
    rig.cx.run_until_parked();
    assert_eq!(rig.status("e1"), Some(TaskStatus::Error));
    assert!(!rig.cx.update(|_, cx| rig.tracker.read(cx).has_cancel_handler("e1")));
    assert!(!rig.busy());
}

// ---------------------------------------------------------------- the full-result path (P5.5 Task 8, fix F2)

/// What a [`Scripted`] source saw and when it answers.
#[derive(Default)]
struct Probe {
    threads: std::sync::Mutex<Vec<String>>,
    open: std::sync::atomic::AtomicBool,
}

/// A source that answers `Err` at once, or waits until the test opens the gate and then answers "no full result".
struct Scripted {
    error: Option<String>,
    probe: Arc<Probe>,
}

impl FullResultSource for Scripted {
    fn fetch(
        &self,
        _: ExportSettings,
        _: FullResultProgress,
        _: ExportCancel,
    ) -> futures::future::BoxFuture<'static, Result<Option<FullResult>, String>> {
        let error = self.error.clone();
        let probe = self.probe.clone();
        Box::pin(async move {
            probe.threads.lock().unwrap().push(std::thread::current().name().unwrap_or("").to_string());
            if let Some(error) = error {
                return Err(error);
            }
            while !probe.open.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            Ok(None)
        })
    }
}

fn full_result_run(source: Scripted) -> ExportRun {
    ExportRun {
        item: ExportItem::from_menu_key("grid.exportCsv").expect("item"),
        context: GridContext::Results,
        path: ExportPath::FullResult,
        setup: Some(Arc::new(ExportSetup {
            connection_id: "c1".into(),
            db_type: Some(DatabaseType::MongoDb),
            table: Some(ExportTable { schema: None, name: "users".into(), primary_keys: Vec::new() }),
            full_result: Some(Arc::new(source)),
            ..Default::default()
        })),
        result: ints(),
        columns: vec![0, 1],
        rows: Some(vec![0, 1, 2]),
        sql: String::new(),
        where_input: None,
        order_by: None,
        comments: Vec::new(),
        settings: ExportSettings::from_view(&EditorSettingsView::defaults()),
        mongo: true,
    }
}

impl Rig {
    fn start_full_result(&mut self, error: Option<&str>) -> Arc<Probe> {
        // The fetch runs on the dbx-core runtime, a real thread.
        self.cx.executor().allow_parking();
        let probe = Arc::new(Probe::default());
        let source = Scripted { error: error.map(str::to_string), probe: probe.clone() };
        let grid = self.grid.clone();
        let run = full_result_run(source);
        self.cx.update(|window, cx| {
            grid.update(cx, |grid, cx| {
                grid.export.busy = true;
                grid.export_fetch_full_result(run, ExportOptions::default(), window, cx);
            });
        });
        self.cx.run_until_parked();
        probe
    }

    fn wait_until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..800 {
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never reached: {what}");
    }

    fn panel_opened(&mut self) -> bool {
        self.cx.did_prompt_for_new_path()
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx)).map(|message| message.to_string())
    }

    fn no_tracker_row(&mut self) -> bool {
        self.cx.update(|_, cx| self.tracker.read(cx).model.tasks().is_empty())
    }
}

/// Vue's full fetch opens only the progress dialog (`useDataGridExport.ts:770-790`): no tracker row, no Minimize,
/// Cancel disabled (`exportCancelHandler` null), and the save panel opens after the fetch, not before.
#[gpui_kit::test]
fn mongo_export_all_has_no_tracker_row_and_no_minimize_or_cancel(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let file = tempfile::tempdir().expect("temp dir").keep().join("users.csv");
    let probe = rig.start_full_result(None);
    assert!(rig.cx.debug_bounds("export-progress").is_some(), "the dialog shows while the fetch runs");
    assert!(rig.cx.debug_bounds("export-progress-minimize").is_none(), "no Minimize (exportCanMinimize stays false)");
    assert!(rig.cx.debug_bounds("export-progress-cancel").is_some(), "Cancel is drawn, disabled");
    click(&mut rig.cx, "export-progress-cancel");
    assert!(rig.no_tracker_row(), "no tracker row (addTask is never called)");
    assert!(!rig.panel_opened(), "the save panel opens after the fetch");
    assert!(rig.cx.debug_bounds("export-progress").is_some(), "a disabled Cancel does not end the export");

    probe.open.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.wait_until("the save panel", |rig| rig.panel_opened());
    assert!(rig.no_tracker_row());
    assert!(rig.cx.debug_bounds("export-progress").is_some(), "the dialog stays behind the save panel");

    rig.cx.simulate_new_path_selection({
        let file = file.clone();
        move |_| Some(file.clone())
    });
    rig.wait_until("the export toast", |rig| rig.toast().as_deref() == Some("Exported"));
    assert!(file.exists(), "the file is written after the path is chosen");
    assert!(rig.no_tracker_row(), "still no tracker row after the write");
}

/// `if (!path) { exportProgressDialog.value = false; return; }` (`useDataGridExport.ts:819-823`).
#[gpui_kit::test]
fn full_result_save_panel_cancel_writes_nothing_and_closes_the_dialog(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let probe = rig.start_full_result(None);
    probe.open.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.wait_until("the save panel", |rig| rig.panel_opened());
    rig.cx.simulate_new_path_selection(|_| None);
    rig.wait_until("the dialog closing", |rig| rig.cx.debug_bounds("export-progress").is_none());
    assert!(!rig.busy(), "the grid is free again");
    assert!(rig.no_tracker_row());
    assert_eq!(rig.toast(), None, "a cancelled panel is silent");
}

/// A failed fetch writes nothing, never opens the save panel and toasts `grid.exportFailed`; the dialog shows the
/// error until it is closed.
#[gpui_kit::test]
fn full_result_failure_never_asks_for_a_path_and_toasts(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.start_full_result(Some("connection lost"));
    rig.wait_until("the failure toast", |rig| rig.toast().as_deref() == Some("Export failed: connection lost"));
    assert!(!rig.panel_opened(), "no path is asked for after a failed fetch");
    assert!(rig.no_tracker_row());
    click(&mut rig.cx, "export-progress-close");
    assert!(!rig.busy());
}

/// The grid spawns the fetch on `services::runtime()`: the source sees a `dbx-core` thread, never the test's
/// foreground thread.
#[gpui_kit::test]
fn grid_export_all_fetch_runs_on_the_runtime(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let probe = rig.start_full_result(Some("stop here"));
    rig.wait_until("the fetch", |_| !probe.threads.lock().unwrap().is_empty());
    let names = probe.threads.lock().unwrap().clone();
    assert!(names.iter().all(|name| name == "dbx-core"), "{names:?}");
}

/// A backend export error can echo the connection URL: the toast and the tracker row show it scrubbed (the
/// consumer's generic rules; the per-export scrub is tested by the `a_fetch_error_echoing...` test).
#[gpui_kit::test]
fn export_error_with_a_url_password_reaches_the_toast_and_tracker_scrubbed(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let export = rig.start_with("e1", "/tmp/out/users.csv", true, true);
    let mut failed = progress("e1", ExportStatus::Error, 0, None);
    failed.error_message = Some("connect to postgres://app:fake-pw-5521@db.internal:5432/main failed".into());
    rig.send(&export, failed);
    let toast = rig.cx.update(|_, cx| Toast::message(cx)).map(|message| message.to_string()).unwrap_or_default();
    assert!(toast.contains("db.internal"), "the toast still says what failed: {toast}");
    assert!(!toast.contains("fake-pw-5521"), "toast leaked: {toast}");
    let shown = rig.cx.update(|_, cx| {
        let view = rig.tracker.read(cx);
        format!("{:?}", view.model.task("e1").map(|task| task.error_message.clone()))
    });
    assert!(!shown.contains("fake-pw-5521"), "tracker leaked: {shown}");
}

#[test]
fn scrub_progress_removes_configured_secrets_and_url_passwords() {
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "c1", "db_type": "mysql", "host": "db.internal", "port": 3306,
        "username": "root", "password": "fake-pw-9002",
    }))
    .expect("config");
    let mut event = progress("e1", ExportStatus::Error, 0, None);
    event.error_message = Some("Access denied (using password fake-pw-9002) mysql://root:other-pw-1@h/db".into());
    let shown = scrub_progress(event, &[config]).error_message.unwrap();
    assert!(!shown.contains("fake-pw-9002") && !shown.contains("other-pw-1"), "leaked: {shown}");
}

// ---------------------------------------------------------------- P2 polish review I1, I2

/// Services over a counting vault with `c1` saved under `password`, installed as the global.
fn with_vault(rig: &mut Rig, password: &str) -> (tempfile::TempDir, Arc<std::sync::atomic::AtomicUsize>) {
    let dir = tempfile::tempdir().expect("temp dir");
    let (services, loads) = crate::secrets::lookup_test_support::counting_services(dir.path());
    crate::secrets::lookup_test_support::save_connection(&services, "c1", password);
    rig.cx.update(|_, cx| cx.set_global(services));
    (dir, loads)
}

/// I2: the full-result fetch fails with a text that echoes the connection's password in plain text. The
/// dialog (the toast reads its `error_message`) and the toast show it scrubbed, by the per-export scrub
/// alone: the consumer's generic URL rules do not know a bare password.
#[gpui_kit::test]
fn a_fetch_error_echoing_the_password_reaches_the_dialog_and_toast_scrubbed(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_dir, loads) = with_vault(&mut rig, "Fetch-Pw-6108");
    let baseline = loads.load(std::sync::atomic::Ordering::SeqCst);
    rig.start_full_result(Some("login failed for root, password Fetch-Pw-6108"));
    rig.wait_until("the failure toast", |rig| rig.toast().is_some_and(|toast| toast.starts_with("Export failed")));
    let toast = rig.toast().unwrap();
    assert!(toast.contains("login failed for root"), "the toast still says what failed: {toast}");
    assert!(!toast.contains("Fetch-Pw-6108"), "leaked: {toast}");
    assert!(loads.load(std::sync::atomic::Ordering::SeqCst) > baseline, "the error read the vault");
}

/// I1: an export that does not fail never reads the vault.
#[gpui_kit::test]
fn a_successful_export_all_reads_no_secrets(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (_dir, loads) = with_vault(&mut rig, "Fetch-Pw-6108");
    let baseline = loads.load(std::sync::atomic::Ordering::SeqCst);
    let file = tempfile::tempdir().expect("temp dir").keep().join("users.csv");
    let probe = rig.start_full_result(None);
    probe.open.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.wait_until("the save panel", |rig| rig.panel_opened());
    rig.cx.simulate_new_path_selection({
        let file = file.clone();
        move |_| Some(file.clone())
    });
    rig.wait_until("the export toast", |rig| rig.toast().as_deref() == Some("Exported"));
    assert_eq!(loads.load(std::sync::atomic::Ordering::SeqCst), baseline, "no vault read");
}
