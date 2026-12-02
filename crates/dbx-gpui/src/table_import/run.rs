//! The import run (`TableImportDialog.vue` `startImport` `:786-866`, `startBatchImport` `:868-976`,
//! `cancelImport` `:987-991`, the elapsed clock `:249-254`).
//!
//! Run contract (P3.1, `dispatch-notes.md`):
//! - the import is a `services::runtime()` task started by [`TableImportBackend::import`]; this file
//!   only awaits it and never aborts or drops it before it ends, and a cancel goes through
//!   [`TableImportBackend::cancel`] alone;
//! - progress reaches the dialog through a channel; the backend's callback only sends, so no entity is
//!   touched on the runtime;
//! - the channel is drained before the summary is applied (the backend sends its terminal event before
//!   it returns), so a late event cannot overwrite a finished run;
//! - every answer carries the epoch of its run and is dropped when the dialog started another;
//! - a cancel is ignored unless a run is going, so it cannot flip a finished one.
//!
//! Vue does not register an import with the task tracker (`TID` has no tracker call); neither does this.
//! The only gate is the read-only unlock (owner ruling Q3): `ensureReadOnlyWriteAccess` with
//! `treatAsMutation` and no SQL text, so the prompt shows no review.

use std::time::{Duration, Instant};

use dbx_app::table_import::{TableImportProgress, TableImportStatus};
use futures::channel::mpsc;
use futures::future::LocalBoxFuture;
use futures::{select_biased, FutureExt as _, StreamExt as _};
use gpui_kit::{AsyncApp, Context, WeakEntity, Window};

use super::dialog::{TableImportDialog, TableImportEvent};
use super::model::{WizardStep, ELAPSED_TICK_MS};
use crate::i18n::{t, t_args};
use crate::query::guards::ensure_write_access_for_mutation;
use crate::settings::editor::EditorSettingsView;
use crate::workspace::title_bar::Toast;

/// The backend's text for a cancelled import (`dbx-core table_import.rs`), used when the batch stops itself.
const CANCELLED_MESSAGE: &str = "Import cancelled";

/// `toast(t("tableImport.success", ..), 2500)`.
const SUCCESS_TOAST_MS: u64 = 2_500;

/// Awaits `import` while applying every progress event to `apply`; the events still queued when the
/// import returns are applied before its result is handed back.
async fn drive<T>(
    import: LocalBoxFuture<'static, Result<T, String>>,
    events: mpsc::UnboundedReceiver<TableImportProgress>,
    mut apply: impl FnMut(TableImportProgress),
) -> Result<T, String> {
    let mut import = import.fuse();
    let mut events = events.fuse();
    let result = loop {
        select_biased! {
            event = events.next() => {
                if let Some(event) = event {
                    apply(event);
                }
            }
            result = import => break result,
        }
    };
    while let Ok(event) = events.get_mut().try_recv() {
        apply(event);
    }
    result
}

/// `ensureReadOnlyWriteAccess({ connection, source: sourceImport, treatAsMutation: true })` (`TID:788`).
/// Without a connection config there is nothing to unlock.
async fn unlocked(this: &WeakEntity<TableImportDialog>, cx: &mut AsyncApp) -> bool {
    let Ok(config) = this.update(cx, |dialog, cx| dialog.current_config(cx)) else { return false };
    let Some(config) = config else { return true };
    let source = cx.update(|cx| t(cx, "readOnlyUnlock.sourceImport"));
    ensure_write_access_for_mutation(&config, String::new(), &source, cx).await
}

impl TableImportDialog {
    /// Whether Esc, the X, the backdrop and Cancel may close the dialog (R3): never while a run goes or
    /// its gate is open.
    pub fn can_close(&self) -> bool {
        !(self.run.running || self.wizard.running || self.starting)
    }

    /// The Start Import button (`TID:1613`): the gate, then the single or batch run.
    pub fn start(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.starting || self.run.running || !self.wizard.can_import() {
            return;
        }
        self.starting = true;
        cx.notify();
        self.wizard.save_active_batch_task();
        let batch = self.wizard.is_batch();
        cx.spawn(async move |this, cx| {
            if batch {
                run_batch_import(this, cx).await;
            } else {
                run_single_import(this, cx).await;
            }
        })
        .detach();
    }

    /// `cancelImport` (`TID:987-991`): ignored unless a run goes and has not been asked to stop.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.run.running || self.run.cancelling {
            return;
        }
        let Some(import_id) = self.run.request_cancel() else { return };
        let cancelled = self.backend.cancel(import_id);
        cx.notify();
        cx.spawn(async move |_, _| {
            cancelled.await;
        })
        .detach();
    }

    /// The common start of both runs (`TID:798-815`, `:870-882`): the state of the execution step and
    /// the clock. Returns the run's epoch.
    fn begin_run(
        &mut self,
        import_id: String,
        total_rows: usize,
        exact: bool,
        total_bytes: u64,
        cx: &mut Context<Self>,
    ) -> u64 {
        self.starting = false;
        self.run_epoch += 1;
        let epoch = self.run_epoch;
        self.wizard.running = true;
        self.wizard.error_message.clear();
        self.wizard.columns_timeout = false;
        self.wizard.step = WizardStep::Execution;
        self.run.begin(import_id, total_rows, exact, total_bytes);
        self.run_started = Some(Instant::now());
        self.clock_ticks = 0;
        // `startImportElapsedClock`: a 100 ms tick that notifies only this entity.
        self.clock = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(ELAPSED_TICK_MS)).await;
            let alive = this
                .update(cx, |dialog, cx| {
                    if dialog.run_epoch != epoch || !dialog.run.running {
                        return false;
                    }
                    dialog.clock_ticks += 1;
                    dialog.refresh_clock();
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        }));
        cx.notify();
        epoch
    }

    /// `refreshImportElapsedClock`: the larger of the wall clock and the counted ticks (a stalled UI
    /// loses ticks, virtual time loses the wall clock).
    pub(super) fn refresh_clock(&mut self) {
        let wall = self.run_started.map_or(0, |started| started.elapsed().as_millis() as u64);
        self.run.live_elapsed_ms = self.run.live_elapsed_ms.max(wall.max(self.clock_ticks * ELAPSED_TICK_MS));
    }

    /// The `finally` of a run (`TID:862-866`): a last clock refresh, then the clock stops.
    fn end_run(&mut self) {
        self.refresh_clock();
        self.clock = None;
        self.wizard.running = false;
        self.starting = false;
    }

    fn date_time_format(cx: &gpui_kit::App) -> Option<String> {
        cx.try_global::<EditorSettingsView>().and_then(EditorSettingsView::date_time_import_format)
    }

    fn success_toast(rows: usize, cx: &mut gpui_kit::App) {
        let message = t_args(cx, "tableImport.success", &[("count", &rows.to_string())]);
        Toast::show(message, Duration::from_millis(SUCCESS_TOAST_MS), cx);
    }

    /// The event of finished tables: the workspace invalidates each table's metadata (R7) and, when
    /// `created`, refreshes the tree.
    fn emit_imported(&self, tables: Vec<String>, created: bool, cx: &mut Context<Self>) {
        let prefill = &self.wizard.prefill;
        cx.emit(TableImportEvent::Imported {
            connection_id: prefill.connection_id.clone(),
            database: prefill.database.clone(),
            schema: prefill.schema.clone().filter(|schema| !schema.is_empty()),
            tables,
            created,
        });
    }
}

/// `startImport` for one file (`TID:786-866`).
pub async fn run_single_import(this: WeakEntity<TableImportDialog>, cx: &mut AsyncApp) {
    if !unlocked(&this, cx).await {
        let _ = this.update(cx, |dialog, cx| {
            dialog.starting = false;
            cx.notify();
        });
        return;
    }
    let started = this.update(cx, |dialog, cx| {
        let import_id = uuid::Uuid::new_v4().to_string();
        let format = TableImportDialog::date_time_format(cx);
        let request = dialog.wizard.single_request(&import_id, format);
        let Some(request) = request else {
            dialog.starting = false;
            cx.notify();
            return None;
        };
        let preview = dialog.wizard.preview.clone()?;
        let created = request.create_table;
        let epoch = dialog.begin_run(import_id, preview.total_rows, preview.total_rows_exact, preview.size_bytes, cx);
        let (sender, events) = mpsc::unbounded();
        let import = dialog.backend.import(request.clone(), sender);
        Some((epoch, import, events, request.table, created, preview.total_rows))
    });
    let Ok(Some((epoch, import, events, table, created, total_rows))) = started else { return };

    let result = drive(import, events, |event| {
        let _ = this.update(cx, |dialog, cx| {
            if dialog.run_epoch == epoch && dialog.run.running {
                dialog.run.apply(&event);
                cx.notify();
            }
        });
    })
    .await;

    let _ = this.update(cx, |dialog, cx| {
        if dialog.run_epoch != epoch {
            return;
        }
        dialog.refresh_clock();
        match result {
            Ok(summary) => {
                dialog.run.finish_done(&summary);
                dialog.end_run();
                TableImportDialog::success_toast(summary.rows_imported, cx);
                dialog.emit_imported(vec![table], created, cx);
            }
            Err(message) => {
                dialog.run.fail(message.clone(), total_rows);
                dialog.wizard.fail_import(&message);
                dialog.end_run();
            }
        }
        cx.notify();
    });
}

/// `startBatchImport` (`TID:868-976`): the files one after the other, each its own import id.
pub async fn run_batch_import(this: WeakEntity<TableImportDialog>, cx: &mut AsyncApp) {
    if !unlocked(&this, cx).await {
        let _ = this.update(cx, |dialog, cx| {
            dialog.starting = false;
            cx.notify();
        });
        return;
    }
    let plan = this.update(cx, |dialog, cx| {
        if dialog.wizard.batch_tasks.is_empty() || dialog.wizard.prefill.connection_id.is_empty() {
            dialog.starting = false;
            cx.notify();
            return None;
        }
        let tasks = &dialog.wizard.batch_tasks;
        let exact = tasks.iter().all(|task| task.preview.total_rows_exact);
        let total_rows = if exact { tasks.iter().map(|task| task.preview.total_rows).sum() } else { 0 };
        let total_bytes: u64 = tasks.iter().map(|task| task.preview.size_bytes).sum();
        let count = tasks.len();
        let epoch = dialog.begin_run(uuid::Uuid::new_v4().to_string(), total_rows, exact, total_bytes, cx);
        Some((epoch, count, total_rows, exact, total_bytes, TableImportDialog::date_time_format(cx)))
    });
    let Ok(Some((epoch, count, total_rows, exact, total_bytes, date_time_format))) = plan else { return };

    let mut completed_rows = 0usize;
    let mut completed_bytes = 0u64;
    let mut done_tables: Vec<String> = Vec::new();
    for index in 0..count {
        let step = this.update(cx, |dialog, _| {
            if dialog.run_epoch != epoch {
                return None;
            }
            dialog.wizard.start_batch_task(index);
            // A cancel that landed as the last file finished cancelled that file's id, not this one's: stop
            // here as Cancelled (safer than Vue, which keeps `cancelling` and runs the rest, `TID:987-991`).
            if dialog.run.cancelling {
                dialog.run.progress.get_or_insert_with(Default::default).status = Some(TableImportStatus::Cancelled);
                return Some(Err(CANCELLED_MESSAGE.to_string()));
            }
            let import_id = uuid::Uuid::new_v4().to_string();
            dialog.run.import_id = import_id.clone();
            let size = dialog.wizard.batch_tasks.get(index).map_or(0, |task| task.preview.size_bytes);
            let request = dialog.wizard.batch_request(index, &import_id, date_time_format.clone());
            Some(request.map(|request| {
                let (sender, events) = mpsc::unbounded();
                (dialog.backend.import(request.clone(), sender), events, request.table, size)
            }))
        });
        let (import, events, table, size) = match step {
            Ok(Some(Ok(started))) => started,
            Ok(Some(Err(message))) => {
                fail_batch(&this, cx, epoch, message, total_rows, &done_tables);
                return;
            }
            _ => return,
        };
        let has_remaining = index + 1 < count;
        let result = drive(import, events, |event| {
            let _ = this.update(cx, |dialog, cx| {
                if dialog.run_epoch == epoch && dialog.run.running {
                    dialog.wizard.set_batch_task_rows(index, event.rows_imported);
                    dialog.run.apply_batch(
                        &event,
                        has_remaining,
                        completed_rows,
                        completed_bytes,
                        total_rows,
                        exact,
                        total_bytes,
                    );
                    cx.notify();
                }
            });
        })
        .await;
        match result {
            Ok(summary) => {
                completed_rows += summary.rows_imported;
                completed_bytes += size;
                done_tables.push(table);
                let _ = this.update(cx, |dialog, cx| {
                    if dialog.run_epoch == epoch {
                        dialog.wizard.finish_batch_task(index, summary.rows_imported);
                        cx.notify();
                    }
                });
            }
            Err(message) => {
                fail_batch(&this, cx, epoch, message, total_rows, &done_tables);
                return;
            }
        }
    }
    let _ = this.update(cx, |dialog, cx| {
        if dialog.run_epoch != epoch {
            return;
        }
        dialog.refresh_clock();
        dialog.run.finish_batch_done(completed_rows, total_bytes);
        dialog.end_run();
        TableImportDialog::success_toast(completed_rows, cx);
        dialog.emit_imported(done_tables, true, cx);
        cx.notify();
    });
}

/// The catch of `startBatchImport` (`TID:953-968`). The tables finished before the failure were
/// invalidated one by one in Vue, so they are reported without a tree refresh.
fn fail_batch(
    this: &WeakEntity<TableImportDialog>,
    cx: &mut AsyncApp,
    epoch: u64,
    message: String,
    total_rows: usize,
    done_tables: &[String],
) {
    let done_tables = done_tables.to_vec();
    let _ = this.update(cx, |dialog, cx| {
        if dialog.run_epoch != epoch {
            return;
        }
        dialog.refresh_clock();
        let cancelled =
            dialog.run.progress.as_ref().and_then(|progress| progress.status) == Some(TableImportStatus::Cancelled);
        dialog.wizard.fail_active_batch_task(cancelled, &message);
        dialog.run.fail(message, total_rows);
        dialog.end_run();
        if !done_tables.is_empty() {
            dialog.emit_imported(done_tables, false, cx);
        }
        cx.notify();
    });
}
