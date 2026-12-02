//! The destructive confirm dialogs of the sidebar and the Object Browser (drop table, drop object,
//! truncate, empty, vacuum, drop child, AUTO_INCREMENT), built on [`DangerConfirm`].
//!
//! `SidebarTreeRuntimeHost.vue:4672-4700` (drop table), `:4730-4780` (empty, truncate), `:4781-4823`
//! (vacuum), `:4873-4895` (drop object, drop child) describe each dialog; `ConnectionTree.vue:2822-2839`
//! draws the option checkboxes and `:1928-1948` closes the dialog when the run settles.
//!
//! The dialog opens in the overlay dialog layer, and the guard prompts of [`run_guarded_sql`] (read-only
//! unlock, production confirm) stack above it in the prompt layer (ruling R6). Every option change rebuilds
//! the SQL synchronously (R8), so Confirm always runs the SQL currently shown. The caller (P3.2) owns the
//! follow-ups and the toasts. The client-timeout hand-off of a danger run (R10) is
//! [`confirm_and_run_with_handoff`] (`objects::handoff`).

use std::cell::Cell;
use std::rc::Rc;

use futures::future::{self, Either};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, SharedString, Task};

use super::ops::{
    build_sql, success_toast_key, supports_drop_table_cascade, supports_truncate_table_cascade, ObjectOp, OpTarget,
};
use crate::i18n::{t, t_args};
use crate::query::guarded::{danger_failure_toast_key, run_guarded_sql, DangerRun, Guarded, GuardedSql, SqlRunner};
use crate::widgets::danger_confirm::{
    open_danger_dialog, DangerCheck, DangerConfirm, DangerConfirmEvent, DangerLayer, DangerTextInput, DangerTicket,
};
use dbx_core::db_admin_sql::{DatabaseObjectType, TableChildObjectType};

/// `contextMenu.tableOperationFailed`: the toast of every failure that is not a cancel or a timeout.
pub(super) const FAILED_KEY: &str = "contextMenu.tableOperationFailed";

/// The checkbox ids of the dialogs.
const CASCADE: &str = "cascade";
const ANALYZE: &str = "analyze";
const FULL: &str = "full";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmKind {
    DropTable,
    DropObject,
    Truncate,
    Empty,
    Vacuum,
    DropChild,
    AutoIncrement,
}

pub struct ObjectConfirm {
    pub kind: ConfirmKind,
    /// `activeNode.label`, the `{ name }` of the titles and messages.
    pub name: String,
    pub target: OpTarget,
    pub op: ObjectOp,
    /// `config`, `database`, `schema`, `source_key` and `mode` are used as given; `sql.sql` is overwritten from `op`.
    pub sql: GuardedSql,
}

impl ConfirmKind {
    /// Vue `closeOnConfirm !== false` (`CT:1931`): drop object, drop child and AUTO_INCREMENT close on
    /// Confirm; drop table, truncate, empty and vacuum (`closeOnConfirm: false`,
    /// `RH:4691,4738,4775,4796`) stay until the run settles.
    pub fn closes_on_confirm(self) -> bool {
        matches!(self, ConfirmKind::DropObject | ConfirmKind::DropChild | ConfirmKind::AutoIncrement)
    }

    /// The dialogs that pass `cancelRunning` (`RH:4691-4692,4738-4739,4775-4776`) and may hand off
    /// after a client timeout (R10): drop table, truncate and empty.
    pub fn hands_off(self) -> bool {
        matches!(self, ConfirmKind::DropTable | ConfirmKind::Truncate | ConfirmKind::Empty)
    }
}

pub use super::handoff::{confirm_and_run_with_handoff, HandOffEvent};

/// The dialogs that pass `cancelRunning` (`RH:4692,4739,4776`): drop table, empty and truncate.
fn is_danger_run(kind: ConfirmKind) -> bool {
    kind.hands_off()
}

/// `closeOnConfirm: false` (`RH:4691,4738,4775,4796`): the dialog stays until the run settles.
fn stays_open_on_confirm(kind: ConfirmKind) -> bool {
    !kind.closes_on_confirm()
}

/// The dialog of `confirm`: title, message, options, details and label per kind.
pub fn confirm_spec(confirm: &ObjectConfirm, cx: &App) -> Result<DangerConfirm, String> {
    let sql = build_sql(&confirm.target, &confirm.op)?;
    let name = confirm.name.as_str();
    let mut spec = DangerConfirm::new(sql);
    spec.layer = DangerLayer::Dialog;
    spec.close_on_confirm = !stays_open_on_confirm(confirm.kind);
    spec.cancelable = is_danger_run(confirm.kind);
    let message = |key: &str| t_args(cx, key, &[("name", name)]);
    match (confirm.kind, &confirm.op) {
        (ConfirmKind::DropTable, ObjectOp::DropTable { cascade, .. }) => {
            spec.title = Some(t(cx, "contextMenu.confirmDropTableTitle"));
            spec.message = Some(message("contextMenu.confirmDropTableMessage"));
            spec.confirm_label = Some(t(cx, "contextMenu.dropTable"));
            if supports_drop_table_cascade(Some(confirm.target.db_type)) {
                spec.checks.push(cascade_check(
                    *cascade,
                    t(cx, "contextMenu.dropTableCascade"),
                    t(cx, "contextMenu.dropTableCascadeHint"),
                ));
            }
        }
        (ConfirmKind::Truncate, ObjectOp::Truncate { cascade, .. }) => {
            spec.title = Some(t(cx, "contextMenu.confirmTruncateTableTitle"));
            spec.message = Some(message("contextMenu.confirmTruncateTableMessage"));
            spec.confirm_label = Some(t(cx, "contextMenu.truncateTable"));
            if supports_truncate_table_cascade(Some(confirm.target.db_type)) {
                spec.checks.push(cascade_check(
                    *cascade,
                    t(cx, "contextMenu.truncateTableCascade"),
                    t(cx, "contextMenu.truncateTableCascadeHint"),
                ));
            }
        }
        (ConfirmKind::Empty, ObjectOp::Empty { .. }) => {
            spec.title = Some(t(cx, "contextMenu.confirmEmptyTableTitle"));
            spec.message = Some(message("contextMenu.confirmEmptyTableMessage"));
            spec.confirm_label = Some(t(cx, "contextMenu.emptyTable"));
        }
        (ConfirmKind::Vacuum, ObjectOp::Vacuum { full, analyze, .. }) => {
            spec.title = Some(t(cx, "contextMenu.vacuumTableTitle"));
            spec.message = Some(message("contextMenu.vacuumTableMessage"));
            let (details, label) = vacuum_texts(*full, *analyze, false, cx);
            spec.details = Some(details);
            spec.confirm_label = Some(label);
            spec.checks = vec![
                DangerCheck {
                    id: ANALYZE,
                    label: t(cx, "contextMenu.vacuumTableAnalyze"),
                    hint: t(cx, "contextMenu.vacuumTableAnalyzeHint"),
                    checked: *analyze,
                    compact: true,
                    danger: false,
                },
                DangerCheck {
                    id: FULL,
                    label: t(cx, "contextMenu.vacuumTableFull"),
                    hint: t(cx, "contextMenu.vacuumTableFullHint"),
                    checked: *full,
                    compact: true,
                    danger: true,
                },
            ];
        }
        (ConfirmKind::DropObject, ObjectOp::DropObject { object_type, .. }) => {
            // `dropObjectConfirmTitle` / `Message` / `dropObjectMenuLabel` (`RH:2436-2459`).
            let (title, message_key, label) = match object_type {
                DatabaseObjectType::View | DatabaseObjectType::MaterializedView => {
                    ("confirmDropViewTitle", "confirmDropViewMessage", "dropView")
                }
                DatabaseObjectType::Procedure => {
                    ("confirmDropProcedureTitle", "confirmDropProcedureMessage", "dropProcedure")
                }
                DatabaseObjectType::Function => {
                    ("confirmDropFunctionTitle", "confirmDropFunctionMessage", "dropFunction")
                }
                DatabaseObjectType::Table | DatabaseObjectType::Event => {
                    ("confirmDropObjectTitle", "confirmDropObjectMessage", "dropObject")
                }
            };
            spec.title = Some(t(cx, &format!("contextMenu.{title}")));
            spec.message = Some(message(&format!("contextMenu.{message_key}")));
            spec.confirm_label = Some(t(cx, &format!("contextMenu.{label}")));
        }
        (ConfirmKind::DropChild, ObjectOp::DropChild { object_type, table_name, name: child, .. }) => {
            // `dropTableChildObjectConfirmTitle` / `MenuLabel` (`RH:2461-2482`).
            let (title, label) = match object_type {
                TableChildObjectType::Column => ("confirmDropColumnTitle", "dropColumn"),
                TableChildObjectType::Index => ("confirmDropIndexTitle", "dropIndex"),
                TableChildObjectType::ForeignKey => ("confirmDropForeignKeyTitle", "dropForeignKey"),
                TableChildObjectType::Trigger => ("confirmDropTriggerTitle", "dropTrigger"),
            };
            spec.title = Some(t(cx, &format!("contextMenu.{title}")));
            spec.message = Some(t_args(
                cx,
                "contextMenu.confirmDropTableChildObjectMessage",
                &[("name", child.as_str()), ("table", table_name.as_str())],
            ));
            spec.confirm_label = Some(t(cx, &format!("contextMenu.{label}")));
        }
        // `RH:4824-4846`: the requested value is a text input seeded with the op's value (P3.2 Task 3).
        (ConfirmKind::AutoIncrement, ObjectOp::AutoIncrement { value, .. }) => {
            spec.title = Some(t(cx, "contextMenu.mysqlAutoIncrementTitle"));
            spec.message = Some(message("contextMenu.mysqlAutoIncrementMessage"));
            spec.details = Some(t(cx, "contextMenu.mysqlAutoIncrementNonemptyHint").to_string());
            spec.confirm_label = Some(t(cx, "contextMenu.mysqlAutoIncrement"));
            spec.text_input = Some(auto_increment_input(value, cx));
        }
        (kind, _) => return Err(format!("the {kind:?} confirm does not match its operation")),
    }
    Ok(spec)
}

/// The AUTO_INCREMENT value input (`RH:4833-4843`, `:4859-4869`): `contextMenu.mysqlAutoIncrementValue`,
/// placeholder `1`, numeric.
pub fn auto_increment_input(value: &str, cx: &App) -> DangerTextInput {
    DangerTextInput {
        label: t(cx, "contextMenu.mysqlAutoIncrementValue"),
        value: value.to_string(),
        placeholder: "1".into(),
        numeric: true,
    }
}

/// A text edit (`onInput`): the AUTO_INCREMENT value of `op`; other operations have no text.
pub fn apply_text(op: &mut ObjectOp, text: &str) {
    if let ObjectOp::AutoIncrement { value, .. } = op {
        *value = text.to_string();
    }
}

/// A full-width CASCADE checkbox (`RH:4680-4689`, `:4764-4773`).
fn cascade_check(checked: bool, label: SharedString, hint: SharedString) -> DangerCheck {
    DangerCheck { id: CASCADE, label, hint, checked, compact: false, danger: false }
}

/// `detailsText` and `confirmLabel` of the vacuum dialog (`RH:4785-4794`).
fn vacuum_texts(full: bool, analyze: bool, executing: bool, cx: &App) -> (String, SharedString) {
    let details = if executing {
        "contextMenu.vacuumTableRunningHint"
    } else if full {
        "contextMenu.vacuumTableFullRisk"
    } else if analyze {
        "contextMenu.vacuumTableAnalyzeRisk"
    } else {
        "contextMenu.vacuumTableDefaultRisk"
    };
    let label = if executing {
        "contextMenu.vacuumTableRunning"
    } else if full {
        "contextMenu.vacuumTableFullConfirm"
    } else {
        "contextMenu.vacuumTable"
    };
    (t(cx, details).to_string(), t(cx, label))
}

/// An option change (`onChange` of the Vue options): the checkbox `id` sets its field of `op`.
/// An unknown id, or one the operation does not have, changes nothing.
pub fn apply_check(op: &mut ObjectOp, id: &str, checked: bool) {
    match (op, id) {
        (ObjectOp::DropTable { cascade, .. } | ObjectOp::Truncate { cascade, .. }, CASCADE) => *cascade = checked,
        (ObjectOp::Vacuum { analyze, .. }, ANALYZE) => *analyze = checked,
        (ObjectOp::Vacuum { full, .. }, FULL) => *full = checked,
        _ => {}
    }
}

/// What the dialog shows for the current options.
pub(super) struct Shown {
    pub(super) sql: String,
    /// `Some` only for the vacuum dialog, whose details and label follow its options and its run.
    texts: Option<(String, SharedString)>,
}

pub(super) fn shown(confirm: &ObjectConfirm, executing: bool, cx: &App) -> Result<Shown, String> {
    let sql = build_sql(&confirm.target, &confirm.op)?;
    let texts = match &confirm.op {
        ObjectOp::Vacuum { full, analyze, .. } => Some(vacuum_texts(*full, *analyze, executing, cx)),
        _ => None,
    };
    Ok(Shown { sql, texts })
}

/// Puts `shown` on the dialog (R8: synchronous, in step with the options).
pub(super) fn show(ticket: &DangerTicket, shown: &Shown, cx: &mut AsyncApp) {
    let (sql, texts) = (shown.sql.clone(), shown.texts.clone());
    ticket.update(cx, move |dialog, cx| {
        dialog.set_sql(sql, cx);
        if let Some((details, label)) = texts {
            dialog.set_details(Some(details), cx);
            dialog.set_confirm_label(Some(label), cx);
        }
    });
}

#[derive(Clone, Debug, PartialEq)]
pub enum ObjectConfirmOutcome {
    /// Closed before Confirm, or a kept-open vacuum closed after its failed or declined attempts.
    Dismissed,
    /// A guard prompt was refused and the dialog closed. A kept-open vacuum reports it through
    /// `on_kept_open` instead.
    Declined,
    Done {
        affected_rows: i64,
        toast_key: Option<&'static str>,
    },
    Failed {
        toast_key: &'static str,
        message: String,
    },
    /// A handed-off run (R10) whose cancel was confirmed later (`finalizeConfirmedCancel`, `TM:358-364`):
    /// the dialog closed; the caller toasts `contextMenu.tableOperationCancelled` once.
    CancelledAfterHandOff,
}

/// `isQueryTimeoutErrorMessage` without the structured JDBC stage (`lib/sql/queryError.ts:19-40`): the
/// message texts only.
fn is_query_timeout(message: &str) -> bool {
    let lower = message.to_lowercase();
    ["query timed out", "查询超时", "查詢逾時", "请求执行超时", "請求執行逾時", "agent rpc call timed out"]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// Opens the confirm (dialog layer), keeps the preview in step with the options, and on Confirm runs
/// `run_guarded_sql` with a `DangerRun`; CancelRunning calls `run.request_cancel`. Follow-ups and toasts
/// are the caller's (P3.2).
///
/// - Drop table, truncate and empty close when the run settles, the declined guard included
///   (`CT:1928-1947`). Drop object, drop child and AUTO_INCREMENT close on Confirm, as Vue does.
/// - Vacuum stays open with loading cleared when the guard is declined or the run fails, and closes on
///   success (`TM:214-233`). Each attempt that leaves it open is reported at once through
///   `on_kept_open` (`Failed` or `Declined`), so the caller toasts a failure as Vue does (`TM:226-229`);
///   dismissing it afterwards returns `Dismissed`, so nothing is reported twice. No other kind calls
///   `on_kept_open`.
/// - A failed danger run whose cancel was requested waits for the cancel confirmation still in flight
///   before it picks the toast key (`waitForCancelConfirmation`, `TM:474-475`).
pub async fn confirm_and_run(
    mut confirm: ObjectConfirm,
    runner: Rc<dyn SqlRunner>,
    window: AnyWindowHandle,
    on_kept_open: impl Fn(&ObjectConfirmOutcome, &mut App) + 'static,
    cx: &mut AsyncApp,
) -> ObjectConfirmOutcome {
    let spec = match cx.update(|cx| confirm_spec(&confirm, cx)) {
        Ok(spec) => spec,
        Err(message) => return ObjectConfirmOutcome::Failed { toast_key: FAILED_KEY, message },
    };
    let mut current = spec.sql.clone();
    let opened = cx.update(|cx| window.update(cx, |_, window, cx| open_danger_dialog(spec, window, cx)));
    let Ok(mut ticket) = opened else { return ObjectConfirmOutcome::Dismissed };

    let kind = confirm.kind;
    let keeps_open = kind == ConfirmKind::Vacuum;
    loop {
        match ticket.next().await {
            None | Some(DangerConfirmEvent::Cancelled) => return ObjectConfirmOutcome::Dismissed,
            Some(DangerConfirmEvent::CheckToggled { id, checked }) => {
                apply_check(&mut confirm.op, id, checked);
                if let Ok(next) = cx.update(|cx| shown(&confirm, false, cx)) {
                    current = next.sql.clone();
                    show(&ticket, &next, cx);
                }
            }
            // `refreshMysqlAutoIncrementPreviewSql` (`TM:137-147`): an invalid value shows no SQL.
            Some(DangerConfirmEvent::TextChanged(text)) => {
                apply_text(&mut confirm.op, &text);
                current = build_sql(&confirm.target, &confirm.op).unwrap_or_default();
                let sql = current.clone();
                ticket.update(cx, move |dialog, cx| dialog.set_sql(sql, cx));
            }
            Some(DangerConfirmEvent::CancelRunning) => {}
            Some(DangerConfirmEvent::Confirmed { .. }) => {
                // `confirmMysqlAutoIncrement` builds again and throws on an invalid value (`TM:164`).
                if kind == ConfirmKind::AutoIncrement {
                    if let Err(message) = build_sql(&confirm.target, &confirm.op) {
                        ticket.close(cx);
                        return ObjectConfirmOutcome::Failed { toast_key: FAILED_KEY, message };
                    }
                }
                confirm.sql.sql = current.clone();
                ticket.update(cx, |dialog, cx| dialog.set_loading(true, cx));
                if keeps_open {
                    if let Ok(running) = cx.update(|cx| shown(&confirm, true, cx)) {
                        show(&ticket, &running, cx);
                    }
                }
                let run = is_danger_run(kind).then(DangerRun::new);
                let task = {
                    let (sql, runner, run) = (confirm.sql.clone(), runner.clone(), run.clone());
                    cx.spawn(async move |cx| run_guarded_sql(sql, runner, run, cx).await)
                };
                let guarded = await_run(task, &mut ticket, run.as_ref(), &runner, cx).await;
                let outcome = match guarded {
                    Guarded::Done(affected_rows) => ObjectConfirmOutcome::Done {
                        affected_rows,
                        toast_key: success_toast_key(&confirm.target, &confirm.op),
                    },
                    Guarded::Cancelled => ObjectConfirmOutcome::Declined,
                    Guarded::Failed(message) => {
                        let toast_key = match &run {
                            Some(run) => {
                                // `TM:474-475`: a requested cancel whose RPC is still in flight decides
                                // the toast once it answers.
                                let was_cancelled = run.was_cancelled();
                                let cancel_confirmed = run.cancel_confirmed()
                                    || (was_cancelled && run.wait_for_cancel_confirmation().await);
                                danger_failure_toast_key(was_cancelled, cancel_confirmed, is_query_timeout(&message))
                            }
                            None => FAILED_KEY,
                        };
                        ObjectConfirmOutcome::Failed { toast_key, message }
                    }
                };
                if keeps_open && !matches!(outcome, ObjectConfirmOutcome::Done { .. }) {
                    // Reported before loading clears (`TM:226-229` toasts, then `finally`).
                    cx.update(|cx| on_kept_open(&outcome, cx));
                    // The dialog stays: loading cleared, the options and the SQL as they were.
                    ticket.update(cx, |dialog, cx| {
                        dialog.set_loading(false, cx);
                        dialog.set_cancel_running_loading(false, cx);
                    });
                    if let Ok(idle) = cx.update(|cx| shown(&confirm, false, cx)) {
                        show(&ticket, &idle, cx);
                    }
                    continue;
                }
                ticket.close(cx);
                return outcome;
            }
        }
    }
}

/// Awaits the guarded run while the dialog's Cancel Query button works: the first click marks the
/// button busy and runs `request_cancel` on its own task (a second click is ignored while it runs).
async fn await_run(
    mut task: Task<Guarded<i64>>,
    ticket: &mut DangerTicket,
    run: Option<&Rc<DangerRun>>,
    runner: &Rc<dyn SqlRunner>,
    cx: &mut AsyncApp,
) -> Guarded<i64> {
    let cancelling = Rc::new(Cell::new(false));
    let mut watching = true;
    loop {
        if !watching {
            return task.await;
        }
        // A separate statement: the select's temporaries borrow `ticket` until the end of it.
        let event = match future::select(&mut task, Box::pin(ticket.next())).await {
            Either::Left((guarded, _)) => return guarded,
            Either::Right((event, _)) => event,
        };
        match event {
            Some(DangerConfirmEvent::CancelRunning) => {
                let Some(run) = run else { continue };
                if cancelling.replace(true) {
                    continue;
                }
                ticket.update(cx, |dialog, cx| dialog.set_cancel_running_loading(true, cx));
                let (run, runner, handle, cancelling) =
                    (run.clone(), runner.clone(), ticket.handle(), cancelling.clone());
                cx.spawn(async move |cx| {
                    run.request_cancel(runner, cx).await;
                    cancelling.set(false);
                    handle.update(cx, |dialog, cx| dialog.set_cancel_running_loading(false, cx));
                })
                .detach();
            }
            Some(_) => {}
            // The dialog went away (its window closed): only the run is left to wait for.
            None => watching = false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;

    use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
    use futures::FutureExt as _;
    use gpui_kit::{Entity, Task, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};
    use crate::connection_dialog::overlay;
    use crate::objects::ops::TableRef;
    use crate::query::guarded::tests::{Call, CancelAnswer, FakeRunner};
    use crate::query::guarded::{GuardedSqlMode, CANCELLED_BEFORE_DISPATCH};
    use crate::query::guards::tests::{config, ManualClock};
    use crate::query::guards::{Clock, ReadOnlyUnlocks};
    use crate::settings::editor::EditorSettingsView;
    use crate::widgets::danger_confirm::DangerConfirmDialog;

    const DONE_KEY: &str = "contextMenu.dropTableSuccess";

    fn table() -> TableRef {
        TableRef { schema: Some("public".into()), name: "t".into() }
    }

    fn object_confirm(
        kind: ConfirmKind,
        op: ObjectOp,
        db_type: DatabaseType,
        config: ConnectionConfig,
    ) -> ObjectConfirm {
        ObjectConfirm {
            kind,
            name: "t".into(),
            target: OpTarget { db_type, driver_profile: None, identifier_quote: None },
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

    fn drop_table(cascade: bool) -> ObjectOp {
        ObjectOp::DropTable { table: table(), cascade }
    }

    fn vacuum() -> ObjectOp {
        ObjectOp::Vacuum { table: table(), full: false, analyze: false }
    }

    fn pg(kind: ConfirmKind, op: ObjectOp) -> ObjectConfirm {
        object_confirm(kind, op, DatabaseType::Postgres, config("postgres", false, false))
    }

    fn production(kind: ConfirmKind, op: ObjectOp) -> ObjectConfirm {
        object_confirm(kind, op, DatabaseType::Postgres, config("postgres", false, true))
    }

    struct Harness {
        cx: VisualTestContext,
        fake: Rc<FakeRunner>,
        /// Every `on_kept_open` report, in order.
        kept: Rc<RefCell<Vec<ObjectConfirmOutcome>>>,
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
        Harness { cx, fake: Rc::new(FakeRunner::default()), kept: Rc::default() }
    }

    impl Harness {
        fn start(&mut self, confirm: ObjectConfirm) -> Task<ObjectConfirmOutcome> {
            let runner: Rc<dyn SqlRunner> = self.fake.clone();
            let handle = self.cx.update(|window, _| window.window_handle());
            let kept = self.kept.clone();
            let on_kept_open =
                move |outcome: &ObjectConfirmOutcome, _: &mut App| kept.borrow_mut().push(outcome.clone());
            let task = self.cx.update(|_, cx| {
                cx.spawn(async move |cx| confirm_and_run(confirm, runner, handle, on_kept_open, cx).await)
            });
            self.cx.run_until_parked();
            task
        }

        fn kept(&self) -> Vec<ObjectConfirmOutcome> {
            self.kept.borrow().clone()
        }

        fn loading(&mut self) -> bool {
            self.dialog().expect("the confirm is open").read_with(&self.cx, |dialog, _| dialog.is_loading())
        }

        /// The object confirm (dialog layer), if open.
        fn dialog(&mut self) -> Option<Entity<DangerConfirmDialog>> {
            self.cx.update(|window, cx| overlay::host(window, cx)?.read(cx).dialog().cloned()?.downcast().ok())
        }

        fn open(&mut self) -> bool {
            self.cx.debug_bounds("object-confirm").is_some()
        }

        fn click(&mut self, selector: &'static str) {
            click(&mut self.cx, selector);
        }

        fn escape(&mut self) {
            self.cx.simulate_keystrokes("escape");
            self.cx.run_until_parked();
        }

        fn shown_sql(&mut self) -> String {
            let dialog = self.dialog().expect("the confirm is open");
            self.cx.update(|_, cx| dialog.read(cx).preview().head.clone())
        }

        fn details(&mut self) -> String {
            let dialog = self.dialog().expect("the confirm is open");
            self.cx.update(|_, cx| dialog.read(cx).details_text().unwrap_or_default().to_string())
        }

        fn label(&mut self) -> String {
            let dialog = self.dialog().expect("the confirm is open");
            self.cx.update(|_, cx| dialog.read(cx).confirm_text(cx).to_string())
        }

        fn text(&mut self, key: &str) -> String {
            self.cx.update(|_, cx| t(cx, key).to_string())
        }

        fn decided(&mut self, task: &mut Task<ObjectConfirmOutcome>) -> Option<ObjectConfirmOutcome> {
            self.cx.run_until_parked();
            (&mut *task).now_or_never()
        }
    }

    // ---- the specs

    #[gpui_kit::test]
    fn drop_table_cascade_check_only_for_pg_family(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mysql = object_confirm(
            ConfirmKind::DropTable,
            drop_table(false),
            DatabaseType::Mysql,
            config("postgres", false, false),
        );
        let spec = h.cx.update(|_, cx| confirm_spec(&mysql, cx)).unwrap();
        assert!(spec.checks.is_empty(), "MySQL has no CASCADE");

        let spec = h.cx.update(|_, cx| confirm_spec(&pg(ConfirmKind::DropTable, drop_table(false)), cx)).unwrap();
        assert_eq!(spec.checks.len(), 1);
        let check = &spec.checks[0];
        assert_eq!(check.id, "cascade");
        assert_eq!(check.label.as_ref(), "Use CASCADE");
        assert!(!check.compact && !check.danger && !check.checked);
        assert_eq!(spec.title.as_deref(), Some("Drop Table"));
        assert_eq!(spec.layer, DangerLayer::Dialog);
        assert!(spec.cancelable && !spec.close_on_confirm);

        // Truncate offers it too, but not on Redshift (`TRUNCATE_TABLE_CASCADE_DATABASE_TYPES`).
        let truncate = ObjectOp::Truncate { table: table(), cascade: false };
        let spec = h.cx.update(|_, cx| confirm_spec(&pg(ConfirmKind::Truncate, truncate.clone()), cx)).unwrap();
        assert_eq!(spec.checks.len(), 1);
        let redshift =
            object_confirm(ConfirmKind::Truncate, truncate, DatabaseType::Redshift, config("postgres", false, false));
        assert!(h.cx.update(|_, cx| confirm_spec(&redshift, cx)).unwrap().checks.is_empty());
    }

    #[gpui_kit::test]
    fn empty_has_no_checks(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let confirm = pg(ConfirmKind::Empty, ObjectOp::Empty { table: table() });
        let spec = h.cx.update(|_, cx| confirm_spec(&confirm, cx)).unwrap();
        assert!(spec.checks.is_empty());
        assert_eq!(spec.title.as_deref(), Some("Empty Table"));
        assert!(spec.cancelable);
        // A kind that does not match its operation is refused, not guessed.
        let wrong = pg(ConfirmKind::Empty, drop_table(false));
        assert!(h.cx.update(|_, cx| confirm_spec(&wrong, cx)).is_err());
    }

    #[gpui_kit::test]
    fn drop_object_and_child_have_no_options_and_close_on_confirm(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let object = ObjectOp::DropObject {
            object_type: DatabaseObjectType::View,
            schema: Some("public".into()),
            name: "v".into(),
            signature: None,
        };
        let spec = h.cx.update(|_, cx| confirm_spec(&pg(ConfirmKind::DropObject, object), cx)).unwrap();
        assert!(spec.checks.is_empty() && spec.close_on_confirm && !spec.cancelable);
        assert_eq!(spec.title.as_deref(), Some("Drop View"));
        assert_eq!(spec.confirm_label.as_deref(), Some("Drop View"));

        let child = ObjectOp::DropChild {
            object_type: TableChildObjectType::Index,
            schema: Some("public".into()),
            table_name: "t".into(),
            name: "idx".into(),
        };
        let spec = h.cx.update(|_, cx| confirm_spec(&pg(ConfirmKind::DropChild, child), cx)).unwrap();
        assert!(spec.checks.is_empty() && spec.close_on_confirm);
        assert_eq!(spec.title.as_deref(), Some("Drop Index"));
        assert_eq!(spec.message.as_deref(), Some("Are you sure you want to drop \"idx\" from \"t\"?"));
    }

    // ---- the options keep the preview in step

    #[gpui_kit::test]
    fn toggling_cascade_refreshes_preview(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.start(pg(ConfirmKind::DropTable, drop_table(false)));
        let plain = h.shown_sql();
        assert!(!plain.contains("CASCADE"), "{plain}");

        h.click("danger-check-cascade");
        let cascaded = h.shown_sql();
        assert_eq!(cascaded, plain.replace(';', " CASCADE;"), "the preview gains ` CASCADE`");

        h.click("danger-check-cascade");
        assert_eq!(h.shown_sql(), plain);
        assert!(h.fake.calls().is_empty());

        h.click("object-confirm-cancel");
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Dismissed));
    }

    #[gpui_kit::test]
    fn vacuum_options_refresh_sql_details_and_label(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.start(pg(ConfirmKind::Vacuum, vacuum()));
        let (default_risk, analyze_risk, full_risk) = (
            h.text("contextMenu.vacuumTableDefaultRisk"),
            h.text("contextMenu.vacuumTableAnalyzeRisk"),
            h.text("contextMenu.vacuumTableFullRisk"),
        );
        let (plain, full_confirm) = (h.text("contextMenu.vacuumTable"), h.text("contextMenu.vacuumTableFullConfirm"));
        assert_eq!((h.details(), h.label()), (default_risk, plain.clone()));
        let base = h.shown_sql();
        assert!(!base.contains("FULL") && !base.contains("ANALYZE"), "{base}");

        // ANALYZE alone: its risk text, the plain label.
        h.click("danger-check-analyze");
        assert_eq!((h.details(), h.label()), (analyze_risk, plain.clone()));
        assert!(h.shown_sql().contains("ANALYZE"));

        // FULL wins over ANALYZE: the full risk and "Run VACUUM FULL".
        h.click("danger-check-full");
        assert_eq!((h.details(), h.label()), (full_risk, full_confirm));
        let sql = h.shown_sql();
        assert!(sql.contains("FULL") && sql.contains("ANALYZE"), "{sql}");

        // Both off again: the default text and the first SQL.
        h.click("danger-check-full");
        h.click("danger-check-analyze");
        assert_eq!(h.label(), plain);
        assert_eq!(h.shown_sql(), base);

        // The two options are compact and share a row.
        let analyze = h.cx.debug_bounds("danger-check-analyze").unwrap();
        let full = h.cx.debug_bounds("danger-check-full").unwrap();
        assert_eq!(analyze.top(), full.top());

        h.click("object-confirm-cancel");
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Dismissed));
    }

    #[gpui_kit::test]
    fn confirm_runs_the_sql_shown(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.start(pg(ConfirmKind::DropTable, drop_table(false)));
        h.click("danger-check-cascade");
        let shown = h.shown_sql();
        assert!(shown.contains("CASCADE"));

        h.click("object-confirm-confirm");
        assert_eq!(
            h.decided(&mut task),
            Some(ObjectConfirmOutcome::Done { affected_rows: 1, toast_key: Some(DONE_KEY) })
        );
        let calls = h.fake.calls();
        assert_eq!(calls.len(), 1);
        let Call::Execute { sql, execution_id, timeout_secs, .. } = &calls[0] else { panic!("{calls:?}") };
        assert_eq!(sql, &shown, "the runner gets the last preview byte for byte");
        assert!(execution_id.is_some(), "a danger run carries an execution id");
        assert_eq!(*timeout_secs, Some(30));
        assert!(!h.open(), "closed when the run settled");
    }

    // ---- close rules

    #[gpui_kit::test]
    fn esc_on_object_confirm_returns_dismissed(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.start(pg(ConfirmKind::Empty, ObjectOp::Empty { table: table() }));
        assert!(h.open());
        h.escape();
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Dismissed));
        assert!(!h.open());
        assert!(h.fake.calls().is_empty());
    }

    #[gpui_kit::test]
    fn production_esc_closes_drop_confirm_without_running(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.start(production(ConfirmKind::DropTable, drop_table(false)));
        h.click("object-confirm-confirm");
        // The production prompt stacks above the confirm, which shows loading.
        assert!(h.cx.debug_bounds("prompt-surface").is_some());
        assert!(h.open());
        assert!(h.dialog().unwrap().read_with(&h.cx, |dialog, _| dialog.is_loading()));
        assert_eq!(h.decided(&mut task), None);

        h.escape();
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Declined));
        assert!(!h.open(), "drop closes when the run settles, the declined guard included");
        assert!(h.cx.debug_bounds("prompt-surface").is_none());
        assert!(h.fake.calls().is_empty());
    }

    #[gpui_kit::test]
    fn production_esc_keeps_vacuum_open(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.start(production(ConfirmKind::Vacuum, vacuum()));
        h.click("object-confirm-confirm");
        assert!(h.cx.debug_bounds("prompt-surface").is_some());
        // While it runs the details and label say so.
        let (running_hint, running) =
            (h.text("contextMenu.vacuumTableRunningHint"), h.text("contextMenu.vacuumTableRunning"));
        assert_eq!((h.details(), h.label()), (running_hint, running));

        h.escape();
        assert_eq!(h.decided(&mut task), None, "vacuum stays open");
        assert!(h.fake.calls().is_empty());
        assert!(h.open());
        assert!(!h.loading(), "loading cleared");
        let (default_risk, plain) = (h.text("contextMenu.vacuumTableDefaultRisk"), h.text("contextMenu.vacuumTable"));
        assert_eq!((h.details(), h.label()), (default_risk, plain));
        // The declined guard is reported at once (the caller shows no toast for it, as Vue).
        assert_eq!(h.kept(), [ObjectConfirmOutcome::Declined]);

        // Dismissing it afterwards reports nothing more.
        h.escape();
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Dismissed));
        assert!(!h.open());
        assert_eq!(h.kept().len(), 1);
    }

    #[gpui_kit::test]
    fn read_only_unlock_cancel_runs_nothing(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let read_only = object_confirm(
            ConfirmKind::Empty,
            ObjectOp::Empty { table: table() },
            DatabaseType::Postgres,
            config("postgres", true, false),
        );
        let mut task = h.start(read_only);
        h.click("object-confirm-confirm");
        assert!(h.cx.debug_bounds("prompt-surface").is_some(), "the unlock prompt is open");
        h.escape();
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Declined));
        assert!(h.fake.calls().is_empty(), "a refused unlock sends nothing");
        assert!(!h.open());
    }

    #[gpui_kit::test]
    fn cancel_running_before_dispatch_skips_backend(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let mut task = h.start(production(ConfirmKind::DropTable, drop_table(false)));
        h.click("object-confirm-confirm");
        assert!(h.cx.debug_bounds("prompt-surface").is_some());

        // Cancel Query while the production prompt is still open (the prompt takes the clicks, so
        // the button's handler is called).
        let dialog = h.dialog().unwrap();
        h.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.cancel_running(cx)));
        h.cx.run_until_parked();
        assert_eq!(h.decided(&mut task), None);

        h.click("danger-confirm-confirm");
        assert_eq!(
            h.decided(&mut task),
            Some(ObjectConfirmOutcome::Failed {
                toast_key: "contextMenu.tableOperationCancelled",
                message: CANCELLED_BEFORE_DISPATCH.to_string(),
            })
        );
        assert!(h.fake.calls().is_empty(), "no execute and no backend cancel");
        assert!(!h.open());
    }

    #[gpui_kit::test]
    fn run_failure_reports_toast_key(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.fake.answer_execute(Err("boom".into()));
        let mut task = h.start(pg(ConfirmKind::DropTable, drop_table(false)));
        h.click("object-confirm-confirm");
        assert_eq!(
            h.decided(&mut task),
            Some(ObjectConfirmOutcome::Failed {
                toast_key: "contextMenu.tableOperationFailed",
                message: "boom".into()
            })
        );
        assert!(!h.open(), "drop closes when the run settles");
        assert!(h.kept().is_empty(), "only a kept-open vacuum reports through on_kept_open");
    }

    /// Review B I1: the run fails (the backend killed the statement) while the cancel RPC is still in
    /// flight; the toast waits for the cancel's answer (`TM:474-475`).
    #[gpui_kit::test]
    fn cancel_running_after_dispatch_waits_for_the_confirmation(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let execute = h.fake.answer_execute_later();
        let (cancel, cancel_answer) = futures::channel::oneshot::channel();
        h.fake.answer_cancel(CancelAnswer::Later(cancel_answer));
        let mut task = h.start(pg(ConfirmKind::DropTable, drop_table(false)));
        h.click("object-confirm-confirm");
        assert!(matches!(h.fake.calls()[..], [Call::Execute { .. }]), "dispatched; the execute is pending");
        assert!(h.loading());

        h.click("object-confirm-cancel-running");
        assert_eq!(h.fake.cancels(), 1, "the first cancel RPC is in flight");

        execute.send(Err("canceling statement due to user request".into())).unwrap();
        assert_eq!(h.decided(&mut task), None, "still waiting for the cancel's answer");
        assert!(h.open());

        cancel.send(true).unwrap();
        assert_eq!(
            h.decided(&mut task),
            Some(ObjectConfirmOutcome::Failed {
                toast_key: "contextMenu.tableOperationCancelled",
                message: "canceling statement due to user request".into(),
            })
        );
        assert_eq!(h.fake.cancels(), 1);
        assert!(!h.open());
    }

    /// Review B M6: loading is set by the click itself, so a second Confirm queued in the same frame is
    /// ignored (`CT:1930-1932`).
    #[gpui_kit::test]
    fn double_confirm_runs_once(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.fake.answer_execute(Err("no space".into()));
        let mut task = h.start(pg(ConfirmKind::Vacuum, vacuum()));
        let dialog = h.dialog().unwrap();
        h.cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.confirm(window, cx);
                assert!(dialog.is_loading(), "loading before the owner sees the event");
                dialog.confirm(window, cx);
            })
        });
        assert_eq!(h.decided(&mut task), None, "the failed vacuum stays open");
        assert_eq!(h.fake.calls().len(), 1, "one execute for two clicks");
        assert!(!h.loading());
        assert_eq!(h.kept().len(), 1);
    }

    #[gpui_kit::test]
    fn vacuum_failure_stays_open_and_success_closes(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.fake.answer_execute(Err("no space".into()));
        let mut task = h.start(pg(ConfirmKind::Vacuum, vacuum()));
        h.click("object-confirm-confirm");
        assert_eq!(h.decided(&mut task), None, "a failed vacuum stays open");
        assert!(h.open());
        assert!(!h.loading());

        // Again: the second run succeeds and closes it.
        h.click("object-confirm-confirm");
        assert_eq!(
            h.decided(&mut task),
            Some(ObjectConfirmOutcome::Done { affected_rows: 1, toast_key: Some("contextMenu.vacuumTableSuccess") })
        );
        assert!(!h.open());
        assert_eq!(h.fake.calls().len(), 2);
        assert_eq!(h.kept().len(), 1, "only the failed attempt was reported");
    }

    /// Ruling (a): a failed VACUUM is reported at once and the dialog stays (`TM:226-229`).
    #[gpui_kit::test]
    fn vacuum_failure_reports_at_once_and_stays_open(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.fake.answer_execute(Err("no space".into()));
        let mut task = h.start(pg(ConfirmKind::Vacuum, vacuum()));
        h.click("object-confirm-confirm");
        assert_eq!(h.decided(&mut task), None);
        assert_eq!(h.kept(), [ObjectConfirmOutcome::Failed { toast_key: FAILED_KEY, message: "no space".into() }]);
        assert!(h.open());
        assert!(!h.loading());

        h.click("object-confirm-cancel");
        assert_eq!(h.decided(&mut task), Some(ObjectConfirmOutcome::Dismissed), "the failure is not reported twice");
        assert_eq!(h.kept().len(), 1);
    }

    #[test]
    fn timeout_messages_are_recognised() {
        assert!(is_query_timeout("Query timed out after 30s"));
        assert!(is_query_timeout("查询超时"));
        assert!(!is_query_timeout("permission denied"));
    }
}
