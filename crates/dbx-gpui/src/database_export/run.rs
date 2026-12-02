//! The two export runs of `DatabaseExportDialog.vue`: `startExport` past its save panel
//! (DED:358-447) and `startAllDatabasesExport` past its directory panel (DED:471-628).
//!
//! A run is a detached foreground task (R4). It reports to the tracker (`tasks::tracker`) and the
//! toasts on its own, and to the dialog only through a weak handle ([`ViewSink`]): once the dialog
//! is closed ("Run in background") the run goes on to its terminal event, its tracker row and its
//! completion toast, and a reopened dialog is a fresh form. The export itself runs on the
//! runtime behind [`DatabaseExportBackend::run_export`]; progress arrives through a channel and is
//! applied here, on the foreground.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use dbx_app::database_export::{BackupSnapshotOptions, DatabaseExportRequest, ExportProgress, ExportStatus};
use dbx_core::models::connection::ConnectionConfig;
use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui_kit::{App, AsyncApp, WeakEntity};

use super::backend::DatabaseExportBackend;
use super::dialog::DatabaseExportDialog;
use super::model::{
    all_completion_toast, build_all_database_export_plan, completion_toast, export_file_name,
    filter_exportable_schemas, join_export_path, preparing_progress, AllDatabaseExportPlanItem, BatchRows, ExportForm,
    ExportView, ToastText,
};
use crate::i18n::t_args;
use crate::sidebar::tables::is_schema_aware;
use crate::tasks::model::{DatabaseExportSource, TaskStatus, TaskTracker};
use crate::tasks::{self};
use crate::workspace::title_bar::Toast;

/// How a run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum RunOutcome {
    Done { error_count: u64, error_summary: Option<String> },
    Error(String),
    Cancelled,
}

/// The all-databases cancel state (`exportCancelled` and `activeDatabaseExportId`, DED:87, :97),
/// shared by the dialog's Cancel and the tracker's cancel handler (R5).
#[derive(Default)]
pub struct BatchCancel {
    cancelled: Cell<bool>,
    active_item: RefCell<Option<String>>,
}

impl BatchCancel {
    /// The all-databases half of `cancelExport` (DED:633-639): the loop stops before its next item
    /// and the running item is cancelled through `cancel_database_export`.
    pub fn cancel(&self, backend: &Rc<dyn DatabaseExportBackend>, cx: &mut App) {
        self.cancelled.set(true);
        if let Some(export_id) = self.active_item.borrow().clone() {
            let cancel = backend.cancel(export_id);
            cx.spawn(async move |_| cancel.await).detach();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.get()
    }

    /// `activeDatabaseExportId`: the item running now.
    pub fn active_item(&self) -> Option<String> {
        self.active_item.borrow().clone()
    }

    fn set_active(&self, export_id: Option<String>) {
        *self.active_item.borrow_mut() = export_id;
    }
}

/// One `startExport` run (DED:358-447).
pub struct SingleJob {
    pub export_id: String,
    /// Built by `ExportForm::single_request`; the backend fills `snapshot_session_id`.
    pub request: DatabaseExportRequest,
    pub snapshot: BackupSnapshotOptions,
    /// `database.value || "database"`: the task title and the fallback `currentObject`.
    pub label: String,
}

/// One `startAllDatabasesExport` run (DED:471-628).
pub struct AllDatabasesJob {
    pub batch_id: String,
    /// The form as it was when the run started; the run never reads the dialog again.
    pub form: ExportForm,
    /// `dbs`: the selected databases, in list order.
    pub databases: Vec<String>,
    pub directory: String,
    /// `shouldUseDatabaseBackupSnapshot(connectionType, includeData)`.
    pub snapshot_enabled: bool,
    /// The connection (the plan lists the schemas of each database through it).
    pub config: ConnectionConfig,
}

/// What the dialog shows; the handle no longer upgrades once the dialog is gone (R4).
pub type ViewSink = WeakEntity<DatabaseExportDialog>;

/// `Date.now()` on the tracker's clock (tests drive it), else the system clock.
pub fn now_ms(cx: &App) -> u64 {
    match tasks::tracker(cx) {
        Some(tracker) => tracker.read(cx).model.now_ms(),
        None => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)),
    }
}

/// Runs `f` on the tracker's model, when the tracker is installed.
fn track(cx: &mut App, f: impl FnOnce(&mut TaskTracker)) {
    if let Some(tracker) = tasks::tracker(cx) {
        tracker.update(cx, |view, cx| view.update_model(cx, f));
    }
}

/// Applies `f` to the dialog's export state, when the dialog is still open.
fn update_view(view: &ViewSink, cx: &mut App, f: impl FnOnce(&mut ExportView, u64)) {
    let now = now_ms(cx);
    let _ = view.update(cx, |dialog, cx| dialog.apply_view(|state| f(state, now), cx));
}

/// `toast(t(key, args), duration)`.
fn show_toast(toast: &ToastText, cx: &mut App) {
    let args: Vec<(&str, &str)> = toast.args.iter().map(|(name, value)| (*name, value.as_str())).collect();
    let message = t_args(cx, toast.key, &args);
    Toast::show(message, Duration::from_millis(toast.duration_ms), cx);
}

/// The event as the screen may show it: without its error text. A run's error reaches the dialog
/// and the tracker only through the backend's scrubbed `Err` result (`run_single`, `finish_error`),
/// never through the raw `Error` event.
fn without_error(event: &ExportProgress) -> ExportProgress {
    ExportProgress { error: None, ..event.clone() }
}

/// `finishExportTiming(); isExporting = false` plus the terminal flag of `status`. An `Error` event
/// ends the timing and the run but leaves the text to the scrubbed `Err`.
fn settle_view(state: &mut ExportView, now: u64, event: &ExportProgress) {
    match event.status {
        ExportStatus::Error => {
            state.finish_timing(now);
            state.warning = None;
            state.exporting = false;
        }
        ExportStatus::Cancelled => {
            state.finish_timing(now);
            state.cancelled = true;
            state.exporting = false;
        }
        _ => {}
    }
}

/// `startExport` after the save panel and `recordDatabaseExportDestination` (DED:358-447).
pub async fn run_single(
    job: SingleJob,
    backend: Rc<dyn DatabaseExportBackend>,
    view: ViewSink,
    cx: &mut AsyncApp,
) -> RunOutcome {
    let SingleJob { export_id, request, snapshot, label } = job;
    let file_path = request.file_path.clone();
    cx.update(|cx| {
        // DED:360-377: the progress view, seeded as preparing.
        update_view(&view, cx, |state, now| state.begin(&export_id, now));
        // DED:379.
        track(cx, |model| model.add_database_export(&export_id, &label, &file_path, DatabaseExportSource::Manual));
    });

    let (sender, mut events) = mpsc::unbounded();
    let run = backend.run_export(request, snapshot, sender);
    let mut last: Option<ExportProgress> = None;
    let drain = async {
        while let Some(event) = events.next().await {
            cx.update(|cx| on_single_progress(&event, &view, cx));
            last = Some(event);
        }
    };
    let (result, ()) = futures::join!(run, drain);

    match result {
        Ok(terminal) => match terminal.status {
            ExportStatus::Cancelled => RunOutcome::Cancelled,
            _ => RunOutcome::Done { error_count: terminal.error_count, error_summary: terminal.error_summary },
        },
        Err(error) => {
            // DED:430-447.
            let last = last.as_ref();
            let fallback = ExportProgress {
                export_id: export_id.clone(),
                current_object: label,
                object_index: last.map_or(0, |progress| progress.object_index),
                total_objects: last.map_or(0, |progress| progress.total_objects),
                rows_exported: last.map_or(0, |progress| progress.rows_exported),
                total_rows: last.and_then(|progress| progress.total_rows),
                status: ExportStatus::Error,
                error: Some(error.clone()),
                preparing: false,
                error_count: 0,
                error_summary: None,
            };
            cx.update(|cx| {
                update_view(&view, cx, |state, now| {
                    state.error = Some(error.clone());
                    state.warning = None;
                    state.finish_timing(now);
                    state.exporting = false;
                });
                track(cx, |model| model.update_database_export(&export_id, &fallback, None));
            });
            RunOutcome::Error(error)
        }
    }
}

/// The single run's progress callback (DED:407-426).
fn on_single_progress(event: &ExportProgress, view: &ViewSink, cx: &mut App) {
    let shown = without_error(event);
    track(cx, |model| model.update_database_export(&event.export_id, &shown, None));
    update_view(view, cx, |state, now| {
        state.progress = Some(shown.clone());
        if matches!(event.status, ExportStatus::Done) {
            state.finish_timing(now);
            state.done = true;
            state.warning = event.error_summary.clone();
            state.exporting = false;
        } else {
            settle_view(state, now, event);
        }
    });
    if matches!(event.status, ExportStatus::Done) {
        show_toast(&completion_toast(event.error_count, event.error_summary.as_deref()), cx);
    }
}

/// The running totals of an all-databases run.
#[derive(Default)]
struct BatchProgress {
    rows: BatchRows,
    lenient_errors: u64,
    first_error_summary: Option<String>,
    /// `batchDatabaseIndex` (1-based, 0 before the first item).
    index: usize,
    /// `batchDatabaseTotal` (0 until the plan is built).
    total: usize,
    /// An item ended `Cancelled`.
    item_cancelled: bool,
    /// The last item of the plan ended `Done`: every file is written, so a later cancel changes
    /// nothing and the row ends `Done`.
    completed: bool,
}

/// `startAllDatabasesExport` after the directory panel and `recordDatabaseExportDestination`
/// (DED:471-628). The batch row cancels through `cancel` (R5); the handler is removed when the
/// run ends, however it ends.
pub async fn run_all(
    job: AllDatabasesJob,
    cancel: Rc<BatchCancel>,
    backend: Rc<dyn DatabaseExportBackend>,
    view: ViewSink,
    cx: &mut AsyncApp,
) -> RunOutcome {
    let batch_id = job.batch_id.clone();
    let count = job.databases.len();
    let label =
        cx.update(|cx| t_args(cx, "databaseExport.allDatabasesTask", &[("count", &count.to_string())]).to_string());
    cx.update(|cx| {
        // DED:471-498.
        update_view(&view, cx, |state, now| state.begin(&batch_id, now));
        let handler: Rc<dyn Fn(&mut App)> = {
            let (cancel, backend) = (cancel.clone(), backend.clone());
            Rc::new(move |cx: &mut App| cancel.cancel(&backend, cx))
        };
        if let Some(tracker) = tasks::tracker(cx) {
            tracker.update(cx, |tracker, cx| {
                tracker.update_model(cx, |model| {
                    model.add_database_export(&batch_id, &label, &job.directory, DatabaseExportSource::Manual);
                });
                tracker.set_cancel_handler(&batch_id, Some(handler), cx);
            });
        }
    });

    let mut batch = BatchProgress::default();
    let result = run_items(&job, &cancel, &backend, &view, &mut batch, cx).await;
    cancel.set_active(None);

    let outcome = cx.update(|cx| {
        let outcome = match result {
            Ok(()) if batch.completed || !(cancel.is_cancelled() || batch.item_cancelled) => {
                finish_done(&job, &label, &batch, &view, cx)
            }
            Ok(()) => finish_cancelled(&batch_id, &label, &batch, &view, cx),
            Err(error) => finish_error(&batch_id, &label, count, &batch, error, &view, cx),
        };
        if let Some(tracker) = tasks::tracker(cx) {
            tracker.update(cx, |tracker, cx| tracker.set_cancel_handler(&batch_id, None, cx));
        }
        outcome
    });
    outcome
}

/// The plan and the item loop (DED:501-586). `Err` is the `catch` (DED:613).
async fn run_items(
    job: &AllDatabasesJob,
    cancel: &BatchCancel,
    backend: &Rc<dyn DatabaseExportBackend>,
    view: &ViewSink,
    batch: &mut BatchProgress,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let form = &job.form;
    let db_type = form.db_type.as_deref();
    // `buildExportPlanForDatabases` (DED:313-324).
    let schema_aware = db_type.is_some_and(is_schema_aware);
    let mut schemas_by_database = HashMap::new();
    if schema_aware {
        for database in &job.databases {
            let schemas = backend.list_schemas(job.config.clone(), database.clone()).await?;
            schemas_by_database.insert(database.clone(), filter_exportable_schemas(schemas, db_type));
        }
    }
    let plan = build_all_database_export_plan(&job.databases, schema_aware, &schemas_by_database, db_type);
    batch.total = plan.len();
    let total = plan.len();
    cx.update(|cx| {
        update_view(view, cx, |state, _| {
            state.batch_total = total;
            state.progress = Some(preparing_progress(&job.batch_id, total));
        });
    });

    let split = form.options.split_sql_output;
    for (index, item) in plan.iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        batch.index = index + 1;
        cx.update(|cx| update_view(view, cx, |state, _| state.batch_index = index + 1));
        let item_id = format!("{}-{}", job.batch_id, index + 1);
        cancel.set_active(Some(item_id.clone()));
        let file_path = join_export_path(&job.directory, &export_file_name(&item.file_stem, split));
        batch.rows.next_item();

        let request = form.item_request(item, &item_id, &file_path, None);
        let snapshot = BackupSnapshotOptions {
            connection_id: form.connection_id.clone(),
            database: item.database.clone(),
            enabled: job.snapshot_enabled,
        };
        let (sender, mut events) = mpsc::unbounded();
        let run = backend.run_export(request, snapshot, sender);
        let rows = &mut batch.rows;
        let drain = async {
            while let Some(event) = events.next().await {
                cx.update(|cx| on_item_progress(&event, item, index, total, &job.batch_id, rows, view, cx));
            }
        };
        let (result, ()) = futures::join!(run, drain);
        let terminal = result?;

        batch.lenient_errors += terminal.error_count;
        if batch.first_error_summary.is_none() {
            batch.first_error_summary = terminal.error_summary.clone();
        }
        if matches!(terminal.status, ExportStatus::Cancelled) {
            batch.item_cancelled = true;
        }
        batch.completed = matches!(terminal.status, ExportStatus::Done) && index + 1 == total;
        // DED:584: `if (exportError.value || exportCancelled.value) break` (an error left above).
        if batch.item_cancelled || cancel.is_cancelled() {
            break;
        }
        cancel.set_active(None);
    }
    Ok(())
}

/// One item's progress callback (DED:549-577): the dialog shows the item's own object under its
/// display name, the tracker row the item as the current object; both show the batch row total.
#[allow(clippy::too_many_arguments)]
fn on_item_progress(
    event: &ExportProgress,
    item: &AllDatabaseExportPlanItem,
    index: usize,
    total: usize,
    batch_id: &str,
    rows: &mut BatchRows,
    view: &ViewSink,
    cx: &mut App,
) {
    let rows_exported = rows.observe(event.rows_exported);
    let object = if event.current_object.is_empty() { &item.display_name } else { &event.current_object };
    let shown = ExportProgress {
        export_id: batch_id.to_string(),
        current_object: format!("{}: {}", item.display_name, object),
        rows_exported,
        ..event.clone()
    };
    // The batch row stays `Running` through an item's `Done`: only `finish_done` ends it `Done`
    // (Vue's row flashes `Done` between items, which would make the popover refuse the cancel, R5).
    // `Error` and `Cancelled` pass through, without the raw error text.
    let status = if matches!(event.status, ExportStatus::Done) { ExportStatus::Running } else { event.status.clone() };
    let tracked = ExportProgress {
        export_id: batch_id.to_string(),
        current_object: item.display_name.clone(),
        object_index: index,
        total_objects: total,
        rows_exported,
        status,
        error: None,
        ..event.clone()
    };
    update_view(view, cx, |state, now| {
        state.progress = Some(ExportProgress { error: None, ..shown });
        state.batch_rows = rows_exported;
        settle_view(state, now, event);
    });
    track(cx, |model| model.update_database_export(batch_id, &tracked, None));
}

/// DED:588-612: the final Done progress and the completion toast.
fn finish_done(job: &AllDatabasesJob, label: &str, batch: &BatchProgress, view: &ViewSink, cx: &mut App) -> RunOutcome {
    let summary = batch.first_error_summary.clone();
    let final_progress = ExportProgress {
        export_id: job.batch_id.clone(),
        current_object: label.to_string(),
        object_index: batch.total,
        total_objects: batch.total,
        rows_exported: batch.rows.total,
        total_rows: None,
        status: ExportStatus::Done,
        error: None,
        preparing: false,
        error_count: batch.lenient_errors,
        error_summary: summary.clone(),
    };
    update_view(view, cx, |state, now| {
        state.done = true;
        state.cancelled = false;
        state.warning = summary.clone();
        state.finish_timing(now);
        state.exporting = false;
        state.progress = Some(final_progress.clone());
    });
    track(cx, |model| model.update_database_export(&job.batch_id, &final_progress, None));
    show_toast(&all_completion_toast(job.databases.len(), batch.lenient_errors, summary.as_deref()), cx);
    RunOutcome::Done { error_count: batch.lenient_errors, error_summary: summary }
}

/// The loop stopped on a cancel. Vue leaves the batch row `Running` when the cancel came before
/// or between items (no item event says `Cancelled`); GPUI ends the row `Cancelled` (R5, logged
/// in `parity-gaps.md`).
fn finish_cancelled(batch_id: &str, label: &str, batch: &BatchProgress, view: &ViewSink, cx: &mut App) -> RunOutcome {
    update_view(view, cx, |state, now| {
        state.cancelled = true;
        state.finish_timing(now);
        state.exporting = false;
    });
    let row_cancelled = tasks::tracker(cx)
        .and_then(|tracker| tracker.read(cx).model.task(batch_id).map(|task| task.status == TaskStatus::Cancelled))
        .unwrap_or(true);
    if !row_cancelled {
        let cancelled = ExportProgress {
            export_id: batch_id.to_string(),
            current_object: label.to_string(),
            object_index: batch.index.saturating_sub(1),
            total_objects: batch.total,
            rows_exported: batch.rows.total,
            total_rows: None,
            status: ExportStatus::Cancelled,
            error: None,
            preparing: false,
            error_count: 0,
            error_summary: None,
        };
        track(cx, |model| model.update_database_export(batch_id, &cancelled, None));
    }
    RunOutcome::Cancelled
}

/// The `catch` (DED:613-628): a plan failure, an item's `Error` or a snapshot error.
fn finish_error(
    batch_id: &str,
    label: &str,
    count: usize,
    batch: &BatchProgress,
    error: String,
    view: &ViewSink,
    cx: &mut App,
) -> RunOutcome {
    update_view(view, cx, |state, now| {
        state.error = Some(error.clone());
        state.warning = None;
        state.finish_timing(now);
        state.exporting = false;
    });
    let failed = ExportProgress {
        export_id: batch_id.to_string(),
        current_object: label.to_string(),
        object_index: batch.index.saturating_sub(1),
        total_objects: if batch.total > 0 { batch.total } else { count },
        rows_exported: batch.rows.total,
        total_rows: None,
        status: ExportStatus::Error,
        error: Some(error.clone()),
        preparing: false,
        error_count: 0,
        error_summary: None,
    };
    track(cx, |model| model.update_database_export(batch_id, &failed, None));
    RunOutcome::Error(error)
}

#[cfg(test)]
mod tests {
    use dbx_app::database_export::ExportStatus;
    use gpui_kit::{Entity, TestAppContext};

    use super::super::dialog::test_support::{harness, progress, Harness};
    use super::super::dialog::DatabaseExportDialog;
    use super::super::model::DatabaseExportPrefill;
    use crate::tasks::model::{BackgroundTask, TaskStatus};

    fn open_all(h: &mut Harness, connection: &str) -> Entity<DatabaseExportDialog> {
        h.open(DatabaseExportPrefill {
            connection_id: Some(connection.into()),
            all_databases: true,
            ..DatabaseExportPrefill::default()
        })
    }

    /// The one task of the run (the batch row).
    fn batch_task(h: &mut Harness) -> BackgroundTask {
        let tracker = h.tracker();
        h.cx.update(|_, cx| {
            let tasks = tracker.read(cx).model.tasks().to_vec();
            assert_eq!(tasks.len(), 1, "one row for the whole batch");
            tasks[0].clone()
        })
    }

    /// DED:516-586: one item at a time, ids `${batch}-${i + 1}`, files `dir/<stem>.sql`.
    #[gpui_kit::test]
    fn all_databases_runs_items_sequentially_with_item_ids(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = open_all(&mut h, "c3");
        let directory = h.dir.path().join("out");
        h.start_all(&dialog, &directory);

        assert_eq!(h.fake.state.borrow().recorded, vec![directory.clone()]);
        let batch = batch_task(&mut h).id;
        assert_eq!(h.cx.update(|_, cx| dialog.read(cx).export_id().to_string()), batch);
        assert_eq!(h.fake.run_count(), 1, "the second item waits for the first");
        let first = h.fake.request(0);
        assert_eq!(first.export_id, format!("{batch}-1"));
        assert_eq!(first.file_path, directory.join("shop.sql").to_string_lossy());
        assert_eq!((first.database.as_str(), first.schema.as_str()), ("shop", "shop"));
        assert!(first.selected_tables.is_empty(), "an item sends no table selection (DED:533-548)");

        h.fake.complete(0, progress(ExportStatus::Done, 2, 2, 7));
        h.cx.run_until_parked();
        assert_eq!(h.fake.run_count(), 2);
        let second = h.fake.request(1);
        assert_eq!(second.export_id, format!("{batch}-2"));
        assert_eq!(second.file_path, directory.join("crm.sql").to_string_lossy());
        h.cx.update(|_, cx| {
            let view = dialog.read(cx).view();
            assert_eq!((view.batch_index, view.batch_total), (2, 2));
        });
        assert!(h.cx.debug_bounds("database-export-batch-line").is_some());
    }

    /// DED:549-566: the row shows the item's display name and the rows of every item so far;
    /// the dialog shows `<item>: <object>`.
    #[gpui_kit::test]
    fn batch_task_shows_display_name_and_accumulated_rows(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = open_all(&mut h, "c3");
        h.start_all(&dialog, &h.dir.path().join("out"));
        let label = h.t_args("databaseExport.allDatabasesTask", &[("count", "2")]);
        assert_eq!(batch_task(&mut h).label, label);

        h.fake.emit(0, progress(ExportStatus::Running, 1, 2, 10));
        h.fake.complete(0, progress(ExportStatus::Done, 2, 2, 25));
        h.cx.run_until_parked();
        h.fake.emit(1, progress(ExportStatus::Running, 1, 4, 5));
        h.cx.run_until_parked();

        let task = batch_task(&mut h);
        assert_eq!(task.current_object, "crm");
        assert_eq!(task.rows_exported, 30, "25 from shop, then 5 from crm");
        assert_eq!((task.object_index, task.total_objects), (1, 2), "the item index over the plan");
        assert_eq!(task.status, TaskStatus::Running);
        h.cx.update(|_, cx| {
            let shown = dialog.read(cx).view().progress.clone().expect("progress");
            assert_eq!(shown.current_object, "crm: t1");
            assert_eq!(shown.rows_exported, 30);
            assert_eq!((shown.object_index, shown.total_objects), (1, 4), "the item's own objects");
        });
        assert!(h.cx.debug_bounds("database-export-rows").is_some());
    }

    /// DED:588-612: the final Done row and the toast with the selected count and the summed
    /// lenient errors; the first summary is the warning.
    #[gpui_kit::test]
    fn all_databases_done_toasts_count_and_error_count(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = open_all(&mut h, "c3");
        h.start_all(&dialog, &h.dir.path().join("out"));
        let mut first = progress(ExportStatus::Done, 2, 2, 3);
        first.error_count = 1;
        first.error_summary = Some("bad view".into());
        h.fake.complete(0, first);
        h.cx.run_until_parked();
        assert_eq!(batch_task(&mut h).status, TaskStatus::Running, "item 1's Done does not end the batch row");
        h.clock.advance(5_000);
        let mut second = progress(ExportStatus::Done, 2, 2, 4);
        second.error_count = 2;
        second.error_summary = Some("bad trigger".into());
        h.fake.complete(1, second);
        h.cx.run_until_parked();

        let expected = h.t_args(
            "databaseExport.exportAllSuccessWithErrors",
            &[("count", "2"), ("errorCount", "3"), ("firstError", "bad view")],
        );
        assert_eq!(h.toasts.borrow().last(), Some(&expected));
        let task = batch_task(&mut h);
        assert_eq!(task.status, TaskStatus::Done);
        assert_eq!(task.current_object, h.t_args("databaseExport.allDatabasesTask", &[("count", "2")]));
        assert_eq!((task.object_index, task.total_objects, task.rows_exported), (2, 2, 7));
        let finished = task.finished_at.expect("finished");
        assert_eq!(
            finished,
            h.cx.update(|_, cx| super::now_ms(cx)),
            "stamped by the batch end, 5 s after item 1's Done"
        );
        let tracker = h.tracker();
        assert!(!h.cx.update(|_, cx| tracker.read(cx).has_cancel_handler(&task.id)), "the R5 handler is removed");
        h.cx.update(|_, cx| {
            let view = dialog.read(cx).view();
            assert!(view.done && !view.exporting);
            assert_eq!(view.warning.as_deref(), Some("bad view"));
        });
    }

    /// DED:613-628: a failed schema listing (the plan) fails the batch row with its error.
    #[gpui_kit::test]
    fn plan_failure_marks_batch_error(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        {
            let mut state = h.fake.state.borrow_mut();
            state.databases.insert("c2".into(), Ok(vec!["app".into(), "logs".into()]));
            state.schemas.insert("app".into(), Err("permission denied".into()));
        }
        let dialog = open_all(&mut h, "c2");
        h.start_all(&dialog, &h.dir.path().join("out"));

        assert_eq!(h.fake.run_count(), 0, "no item starts");
        let task = batch_task(&mut h);
        assert_eq!(task.status, TaskStatus::Error);
        assert_eq!(task.error_message.as_deref(), Some("permission denied"));
        assert_eq!((task.object_index, task.total_objects), (0, 2), "`batchDatabaseTotal || dbs.length`");
        let tracker = h.tracker();
        assert!(!h.cx.update(|_, cx| tracker.read(cx).has_cancel_handler(&task.id)));
        assert_eq!(h.cx.update(|_, cx| dialog.read(cx).view().error.clone()).as_deref(), Some("permission denied"));
        assert!(h.cx.debug_bounds("database-export-error").is_some());
    }

    /// Review Focus 2 (DED:631-639): the dialog's Cancel stops the loop and cancels the item that
    /// runs; no later item starts and the row ends `Cancelled`.
    #[gpui_kit::test]
    fn all_databases_cancel_stops_loop_and_cancels_active_item(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = open_all(&mut h, "c3");
        h.start_all(&dialog, &h.dir.path().join("out"));
        let batch = batch_task(&mut h).id;
        let active = h.cx.update(|_, cx| dialog.read(cx).batch_cancel().and_then(|cancel| cancel.active_item()));
        assert_eq!(active, Some(format!("{batch}-1")));

        h.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.cancel(cx)));
        assert!(h.cx.update(|_, cx| dialog.read(cx).view().cancelled), "the view is cancelled at once (DED:634-636)");
        h.cx.run_until_parked();

        assert_eq!(h.fake.state.borrow().cancelled, vec![format!("{batch}-1")]);
        assert_eq!(h.fake.run_count(), 1, "the loop stops");
        let task = batch_task(&mut h);
        assert_eq!(task.status, TaskStatus::Cancelled);
        let tracker = h.tracker();
        assert!(!h.cx.update(|_, cx| tracker.read(cx).has_cancel_handler(&batch)));
        assert!(h.cx.debug_bounds("database-export-cancelled").is_some());
    }

    /// Review Focus 2, R5: the popover's cancel of the batch row runs the registered handler,
    /// which does what the dialog's Cancel does.
    #[gpui_kit::test]
    fn popover_cancel_of_batch_task_cancels_active_item(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = open_all(&mut h, "c3");
        h.start_all(&dialog, &h.dir.path().join("out"));
        let batch = batch_task(&mut h).id;
        let tracker = h.tracker();
        assert!(h.cx.update(|_, cx| tracker.read(cx).has_cancel_handler(&batch)), "the handler is registered");

        h.cx.update(|_, cx| tracker.update(cx, |tracker, cx| tracker.cancel(&batch, cx)));
        h.cx.run_until_parked();

        assert_eq!(h.fake.state.borrow().cancelled, vec![format!("{batch}-1")], "the item, not the batch id");
        assert_eq!(h.fake.run_count(), 1, "the loop stops");
        assert_eq!(batch_task(&mut h).status, TaskStatus::Cancelled);
        assert!(h.cx.update(|_, cx| dialog.read(cx).view().cancelled));
        assert!(!h.cx.update(|_, cx| tracker.read(cx).has_cancel_handler(&batch)));
    }

    /// R5 fix: the cancel races an item that ends `Done` anyway (the core finished before it saw
    /// the flag), so no item reports `Cancelled`. Vue leaves the batch row on the item's `Done`;
    /// GPUI stops the loop and ends the row `Cancelled`.
    #[gpui_kit::test]
    fn cancel_racing_an_item_done_ends_the_row_cancelled(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        h.fake.state.borrow_mut().ignore_cancel = true;
        let dialog = open_all(&mut h, "c3");
        h.start_all(&dialog, &h.dir.path().join("out"));
        let batch = batch_task(&mut h).id;
        let tracker = h.tracker();

        h.cx.update(|_, cx| tracker.update(cx, |tracker, cx| tracker.cancel(&batch, cx)));
        h.cx.run_until_parked();
        assert_eq!(h.fake.state.borrow().cancelled, vec![format!("{batch}-1")]);
        h.fake.complete(0, progress(ExportStatus::Done, 2, 2, 7));
        h.cx.run_until_parked();

        assert_eq!(h.fake.run_count(), 1, "no second item");
        let task = batch_task(&mut h);
        assert_eq!(task.status, TaskStatus::Cancelled, "the item's Done does not finish the batch");
        assert_eq!(task.rows_exported, 7);
        h.cx.update(|_, cx| {
            let view = dialog.read(cx).view();
            assert!(view.cancelled && !view.done && !view.exporting);
        });
        assert!(!h.cx.update(|_, cx| tracker.read(cx).has_cancel_handler(&batch)));
    }

    /// Review B 1: between item 1's `Done` and item 2's first event the batch row is still
    /// `Running` with its handler, so the popover's cancel is accepted and stops the next item.
    #[gpui_kit::test]
    fn popover_cancel_between_items_cancels_next_item(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = open_all(&mut h, "c3");
        h.start_all(&dialog, &h.dir.path().join("out"));
        let batch = batch_task(&mut h).id;
        let tracker = h.tracker();

        h.fake.complete(0, progress(ExportStatus::Done, 2, 2, 7));
        h.cx.run_until_parked();
        assert_eq!(h.fake.run_count(), 2, "item 2 started and has sent no event");
        let task = batch_task(&mut h);
        assert_eq!(task.status, TaskStatus::Running);
        assert!(task.finished_at.is_none());
        assert!(h.cx.update(|_, cx| tracker.read(cx).has_cancel_handler(&batch)));

        h.cx.update(|_, cx| tracker.update(cx, |tracker, cx| tracker.cancel(&batch, cx)));
        h.cx.run_until_parked();

        assert_eq!(h.fake.state.borrow().cancelled, vec![format!("{batch}-2")]);
        assert_eq!(h.fake.run_count(), 2, "no third run");
        assert_eq!(batch_task(&mut h).status, TaskStatus::Cancelled);
        assert!(!h.cx.update(|_, cx| tracker.read(cx).has_cancel_handler(&batch)));
    }

    /// Review B 1: a batch row never reports a terminal status before its last item, however many
    /// events an item sends.
    #[gpui_kit::test]
    fn batch_row_is_never_terminal_before_the_last_item(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = open_all(&mut h, "c3");
        h.start_all(&dialog, &h.dir.path().join("out"));

        h.fake.emit(0, progress(ExportStatus::Running, 1, 2, 3));
        h.fake.emit(0, progress(ExportStatus::Done, 2, 2, 7));
        h.cx.run_until_parked();
        let task = batch_task(&mut h);
        assert_eq!(task.status, TaskStatus::Running, "an item's Done event only updates the progress");
        assert_eq!(task.rows_exported, 7);
        assert!(task.finished_at.is_none());

        h.fake.finish(0, Ok(progress(ExportStatus::Done, 2, 2, 7)));
        h.cx.run_until_parked();
        assert_eq!(batch_task(&mut h).status, TaskStatus::Running, "between the items");

        h.fake.complete(1, progress(ExportStatus::Done, 1, 1, 2));
        h.cx.run_until_parked();
        assert_eq!(batch_task(&mut h).status, TaskStatus::Done, "only the last item ends the row");
    }

    /// Review B 2: the last item's `Done` is final. A cancel that reaches the run while its
    /// snapshot rolls back leaves the row `Done` with the completion toast.
    #[gpui_kit::test]
    fn cancel_after_last_item_done_keeps_batch_done(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        h.fake.state.borrow_mut().ignore_cancel = true;
        let dialog = open_all(&mut h, "c3");
        h.start_all(&dialog, &h.dir.path().join("out"));
        h.fake.complete(0, progress(ExportStatus::Done, 2, 2, 7));
        h.cx.run_until_parked();

        h.fake.complete(1, progress(ExportStatus::Done, 1, 1, 2));
        h.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.cancel(cx)));
        h.cx.run_until_parked();

        assert_eq!(batch_task(&mut h).status, TaskStatus::Done);
        let expected = h.t_args("databaseExport.exportAllSuccess", &[("count", "2")]);
        assert_eq!(h.toasts.borrow().last(), Some(&expected));
        h.cx.update(|_, cx| {
            let view = dialog.read(cx).view();
            assert!(view.done && !view.cancelled);
        });
    }

    /// Review B 3: an `Error` event's text is never shown. The dialog and the row take the error
    /// only from the backend's (scrubbed) `Err` result.
    #[gpui_kit::test]
    fn error_event_text_is_not_shown_before_scrub(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.mysql_lists();
        let dialog = h.open(DatabaseExportPrefill {
            connection_id: Some("c3".into()),
            database: Some("shop".into()),
            ..DatabaseExportPrefill::default()
        });
        h.start_single(&dialog, &h.dir.path().join("shop.sql"));
        let export_id = h.fake.request(0).export_id;
        let mut failed = progress(ExportStatus::Error, 1, 3, 4);
        failed.error = Some("raw secret S3cr3t".into());
        h.fake.emit(0, failed);
        h.cx.run_until_parked();
        let tracker = h.tracker();
        h.cx.update(|_, cx| {
            let view = dialog.read(cx).view();
            assert_eq!(view.error, None, "the raw event text is not shown");
            assert_eq!(view.progress.as_ref().and_then(|p| p.error.clone()), None);
            let task = tracker.read(cx).model.task(&export_id).cloned().expect("task");
            assert_eq!(task.error_message, None);
        });

        h.fake.finish(0, Err("scrubbed".into()));
        h.cx.run_until_parked();
        h.cx.update(|_, cx| {
            assert_eq!(dialog.read(cx).view().error.as_deref(), Some("scrubbed"));
            let task = tracker.read(cx).model.task(&export_id).cloned().expect("task");
            assert_eq!(task.error_message.as_deref(), Some("scrubbed"));
        });
    }
}
