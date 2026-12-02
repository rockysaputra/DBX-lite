//! Background tasks (Vue `useExportTracker` + `ExportProgressPopover`).
//!
//! `model` is the pure tracker state (no GPUI types). This module wraps it in an entity
//! ([`TaskTrackerView`], Ruling R5) that owns the per-task callbacks Vue keeps on the task
//! (`onOpen`, `onRemove`) or in `taskCancelHandlers`, and routes Cancel (`cancelTask`,
//! `useExportTracker.ts:761-779`). `popover` is the toolbar button and its panel.

pub mod model;
pub mod popover;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use dbx_app::export::{ExportStatus, TableExportProgress};
use dbx_core::connection::AppState;
use gpui_kit::{App, AppContext as _, Context, Entity, Global, Window};

use self::model::{CancelRoute, TaskTracker};
pub use self::popover::TasksPopover;
use crate::query::guards::{Clock, SystemClock};
use crate::services;

/// The app-wide tracker (`useExportTracker()` is a module singleton in Vue).
pub struct BackgroundTasks(Entity<TaskTrackerView>);

impl Global for BackgroundTasks {}

/// [`TaskTracker`] plus the callbacks that must not live in the pure model (Ruling R5).
pub struct TaskTrackerView {
    pub model: TaskTracker,
    /// `taskCancelHandlers`: a custom cancel wins over the kind's `dbx_app` call.
    cancel_handlers: HashMap<String, Rc<dyn Fn(&mut App)>>,
    /// `task.onOpen`.
    on_open: HashMap<String, Rc<dyn Fn(&mut Window, &mut App)>>,
    /// `task.onRemove`.
    on_remove: HashMap<String, Rc<dyn Fn(&mut App)>>,
}

/// Creates the tracker on the system clock. Idempotent.
pub fn install(cx: &mut App) {
    install_with_clock(cx, Arc::new(SystemClock));
}

/// [`install`] over another clock (tests drive elapsed time with it). Idempotent.
pub fn install_with_clock(cx: &mut App, clock: Arc<dyn Clock>) {
    if cx.try_global::<BackgroundTasks>().is_some() {
        return;
    }
    let view = cx.new(|_| TaskTrackerView::new(clock));
    cx.set_global(BackgroundTasks(view));
}

/// The tracker, once installed.
pub fn tracker(cx: &App) -> Option<Entity<TaskTrackerView>> {
    cx.try_global::<BackgroundTasks>().map(|tasks| tasks.0.clone())
}

impl TaskTrackerView {
    fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            model: TaskTracker::new(clock),
            cancel_handlers: HashMap::new(),
            on_open: HashMap::new(),
            on_remove: HashMap::new(),
        }
    }

    /// Runs `f` on the model and notifies the observers (the popover).
    pub fn update_model(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut TaskTracker)) {
        f(&mut self.model);
        cx.notify();
    }

    /// `registerTaskCancelHandler` / `unregisterTaskCancelHandler` (ET:753-759). [`Self::cancel`]
    /// runs the handler after this entity's update, so the handler may update the tracker.
    pub fn set_cancel_handler(&mut self, id: &str, handler: Option<Rc<dyn Fn(&mut App)>>, cx: &mut Context<Self>) {
        self.model.set_custom_cancel(id, handler.is_some());
        match handler {
            Some(handler) => {
                self.cancel_handlers.insert(id.to_string(), handler);
            }
            None => {
                self.cancel_handlers.remove(id);
            }
        }
        cx.notify();
    }

    /// `task.onOpen`: the row shows its open button while one is set.
    pub fn set_on_open(&mut self, id: &str, handler: Option<Rc<dyn Fn(&mut Window, &mut App)>>) {
        match handler {
            Some(handler) => {
                self.on_open.insert(id.to_string(), handler);
            }
            None => {
                self.on_open.remove(id);
            }
        }
    }

    /// `task.onRemove`: runs when a finished row is removed (ET:724-739).
    pub fn set_on_remove(&mut self, id: &str, handler: Option<Rc<dyn Fn(&mut App)>>) {
        match handler {
            Some(handler) => {
                self.on_remove.insert(id.to_string(), handler);
            }
            None => {
                self.on_remove.remove(id);
            }
        }
    }

    /// A custom cancel handler is registered for `id`.
    pub fn has_cancel_handler(&self, id: &str) -> bool {
        self.cancel_handlers.contains_key(id)
    }

    pub fn has_on_open(&self, id: &str) -> bool {
        self.on_open.contains_key(id)
    }

    pub(crate) fn open_handler(&self, id: &str) -> Option<Rc<dyn Fn(&mut Window, &mut App)>> {
        self.on_open.get(id).cloned()
    }

    /// `cancelTask` (ET:761-779). Nothing for an unknown, finished or non-cancellable task
    /// ([`TaskTracker::cancel_route`], Review Focus 1). A custom handler wins; otherwise the
    /// kind's `dbx_app` cancel runs on the runtime.
    pub fn cancel(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(route) = self.model.cancel_route(id) else { return };
        match route {
            CancelRoute::Handler => {
                // Deferred out of this entity's update, so a handler may update the tracker (mark
                // its row Cancelling, as Vue's database-export dialog does).
                if let Some(handler) = self.cancel_handlers.get(id).cloned() {
                    cx.defer(move |cx| handler(cx));
                }
            }
            route => run_backend_cancel(route, id.to_string()),
        }
    }

    /// `removeTask` (ET:732-739): `onRemove` only for a finished row.
    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let finished = self.model.remove(id);
        let on_remove = self.on_remove.remove(id);
        self.on_open.remove(id);
        self.cancel_handlers.remove(id);
        if finished {
            if let Some(on_remove) = on_remove {
                on_remove(&mut **cx);
            }
        }
        cx.notify();
    }

    /// `clearFinished` (ET:741-751).
    pub fn clear_finished(&mut self, cx: &mut Context<Self>) {
        for id in self.model.clear_finished() {
            self.on_open.remove(&id);
            self.cancel_handlers.remove(&id);
            if let Some(on_remove) = self.on_remove.remove(&id) {
                on_remove(&mut **cx);
            }
        }
        cx.notify();
    }
}

/// The default cancel routes (ET:769-777), each on the dbx-core runtime.
fn run_backend_cancel(route: CancelRoute, id: String) {
    let Ok(runtime) = services::runtime() else { return };
    runtime.spawn(async move {
        match route {
            CancelRoute::DatabaseExport => dbx_app::database_export::cancel_database_export(&id).await,
            CancelRoute::SqlFile => {
                dbx_app::sql_file_exec::cancel_sql_file_execution(&id).await;
            }
            CancelRoute::Transfer => dbx_app::transfer::cancel_transfer(&id).await,
            CancelRoute::TableExport | CancelRoute::Handler => dbx_app::export::cancel_table_export(&id).await,
        }
    });
}

// ---- the grid and editor exports (`UX:1204-1213`, `1329-1335`) ----

/// The cancel of a backend export: `cancel_table_export` (no `execution_id`) or
/// `cancel_query_result_export` (which also cancels the running query).
pub fn table_export_cancel_handler(
    state: Arc<AppState>,
    export_id: String,
    execution_id: Option<String>,
) -> Rc<dyn Fn(&mut App)> {
    Rc::new(move |_| {
        let Ok(runtime) = services::runtime() else { return };
        let state = state.clone();
        let export_id = export_id.clone();
        let execution_id = execution_id.clone();
        runtime.spawn(async move {
            match execution_id {
                None => dbx_app::export::cancel_table_export(&export_id).await,
                Some(execution_id) => {
                    dbx_app::export::cancel_query_result_export(&state, &export_id, Some(&execution_id)).await
                }
            }
        });
    })
}

/// `addTask(label, format, filePath, exportId)` plus its custom cancel handler, when the tracker
/// is installed.
pub fn track_table_export(
    cx: &mut App,
    label: &str,
    format: &str,
    file_path: &str,
    export_id: &str,
    cancel: Rc<dyn Fn(&mut App)>,
) {
    let Some(tracker) = tracker(cx) else { return };
    tracker.update(cx, |view, cx| {
        view.update_model(cx, |model| {
            model.add_table_export(label, format, file_path, Some(export_id.to_string()));
        });
        view.set_cancel_handler(export_id, Some(cancel), cx);
    });
}

/// `updateTableExportTask` for one progress event. A terminal event unregisters the cancel handler
/// (`UX` `finally`), so a late cancel reaches no handler.
pub fn track_table_export_progress(cx: &mut App, export_id: &str, progress: &TableExportProgress) {
    let Some(tracker) = tracker(cx) else { return };
    let terminal = !matches!(progress.status, ExportStatus::Running | ExportStatus::Writing);
    tracker.update(cx, |view, cx| {
        view.update_model(cx, |model| model.update_table_export(export_id, progress));
        if terminal {
            view.set_cancel_handler(export_id, None, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering};

    use gpui_kit::TestAppContext;

    use super::model::{DatabaseExportSource, TaskKind, TaskStatus};
    use super::*;

    #[derive(Default)]
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    pub(crate) fn progress(id: &str, status: ExportStatus) -> TableExportProgress {
        TableExportProgress {
            export_id: id.to_string(),
            table_name: String::new(),
            rows_exported: 0,
            total_rows: None,
            status,
            error_message: None,
        }
    }

    fn counter() -> (Rc<Cell<usize>>, Rc<dyn Fn(&mut App)>) {
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        (calls, Rc::new(move |_| seen.set(seen.get() + 1)))
    }

    #[gpui_kit::test]
    fn install_is_idempotent_and_tracker_is_none_before(cx: &mut TestAppContext) {
        assert!(cx.update(|cx| tracker(cx).is_none()));
        let first = cx.update(|cx| {
            install_with_clock(cx, Arc::new(ManualClock::default()));
            tracker(cx).expect("installed").entity_id()
        });
        let second = cx.update(|cx| {
            install(cx);
            tracker(cx).expect("installed").entity_id()
        });
        assert_eq!(first, second);
    }

    /// `cancelTask`: the custom handler wins and runs once per cancel.
    #[gpui_kit::test]
    fn custom_handler_runs_for_an_active_task_only(cx: &mut TestAppContext) {
        cx.update(|cx| install(cx));
        let tracker = cx.update(|cx| tracker(cx).unwrap());
        let (calls, handler) = counter();
        tracker.update(cx, |view, cx| {
            view.update_model(cx, |model| {
                model.add_table_export("users", "csv", "/tmp/users.csv", Some("a".into()));
            });
            view.set_cancel_handler("a", Some(handler), cx);
            view.cancel("a", cx);
            view.cancel("missing", cx);
        });
        assert_eq!(calls.get(), 1);
        tracker.update(cx, |view, cx| {
            view.update_model(cx, |model| model.update_table_export("a", &progress("a", ExportStatus::Done)));
            view.cancel("a", cx);
        });
        assert_eq!(calls.get(), 1, "a finished task is never cancelled");
    }

    /// `removeTask` / `clearFinished` run `onRemove` for finished rows only.
    #[gpui_kit::test]
    fn on_remove_runs_for_finished_rows_only(cx: &mut TestAppContext) {
        cx.update(|cx| install(cx));
        let tracker = cx.update(|cx| tracker(cx).unwrap());
        let (removed, on_remove) = counter();
        tracker.update(cx, |view, cx| {
            view.update_model(cx, |model| {
                model.add_table_export("a", "csv", "/tmp/a.csv", Some("a".into()));
                model.add_table_export("b", "csv", "/tmp/b.csv", Some("b".into()));
                model.update_table_export("b", &progress("b", ExportStatus::Done));
            });
            view.set_on_remove("a", Some(on_remove.clone()));
            view.set_on_remove("b", Some(on_remove));
            view.remove("a", cx);
            assert_eq!(removed.get(), 0, "a running row's onRemove is dropped, not run");
        });
        tracker.update(cx, |view, cx| view.clear_finished(cx));
        assert_eq!(removed.get(), 1);
        assert!(tracker.read_with(cx, |view, _| view.model.tasks().is_empty()));
    }

    /// Review B M9: a handler that updates the tracker (Vue's database-export dialog marks its row
    /// Cancelling) does not re-enter the tracker's own update.
    #[gpui_kit::test]
    fn cancel_handler_may_update_the_tracker(cx: &mut TestAppContext) {
        cx.update(|cx| install(cx));
        let tracker = cx.update(|cx| tracker(cx).unwrap());
        let handler: Rc<dyn Fn(&mut App)> = Rc::new(|cx| {
            let tracker = crate::tasks::tracker(cx).expect("installed");
            tracker.update(cx, |view, cx| {
                view.update_model(cx, |model| model.mark_database_export_cancelling("backup"));
            });
        });
        tracker.update(cx, |view, cx| {
            view.update_model(cx, |model| {
                model.add_database_export("backup", "Nightly", "/tmp/backups", DatabaseExportSource::Scheduled);
            });
            view.set_cancel_handler("backup", Some(handler), cx);
            view.cancel("backup", cx);
        });
        assert_eq!(
            tracker.read_with(cx, |view, _| view.model.task("backup").map(|task| task.status)),
            Some(TaskStatus::Cancelling)
        );
    }

    #[gpui_kit::test]
    fn terminal_progress_unregisters_the_handler(cx: &mut TestAppContext) {
        cx.update(|cx| install(cx));
        let (calls, handler) = counter();
        cx.update(|cx| {
            track_table_export(cx, "users", "csv", "/tmp/users.csv", "a", handler);
            track_table_export_progress(cx, "a", &progress("a", ExportStatus::Writing));
        });
        let tracker = cx.update(|cx| tracker(cx).unwrap());
        assert_eq!(tracker.read_with(cx, |view, _| view.model.cancel_route("a")), Some(CancelRoute::Handler));
        cx.update(|cx| track_table_export_progress(cx, "a", &progress("a", ExportStatus::Done)));
        tracker.update(cx, |view, cx| view.cancel("a", cx));
        assert_eq!(calls.get(), 0);
        assert_eq!(
            tracker.read_with(cx, |view, _| view.model.task("a").map(|task| (task.kind, task.status))),
            Some((TaskKind::TableExport, TaskStatus::Done))
        );
    }
}
