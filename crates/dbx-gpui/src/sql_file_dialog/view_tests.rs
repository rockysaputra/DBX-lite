//! `SqlFileDialog` over a scripted backend (`FakeSqlFileBackend`): the `SqlFileExecutionDialog.retry.spec.ts`
//! ports, the guards (Review Focus 1), cancel (Review Focus 2) and the background run (Review Focus 3).
//! The dialog is not drawn: the tests drive its methods; the guard prompts open in the window's
//! prompt layer.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use dbx_app::sql_file_exec::{SqlFilePreview, SqlFileProgress, SqlFileRequest, SqlFileStatus, SqlFileTable};
use dbx_core::models::connection::ConnectionConfig;
use futures::channel::{mpsc, oneshot};
use futures::future::LocalBoxFuture;
use gpui_kit::{App, Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::connection_dialog::modal_queue::active_view;
use crate::connection_dialog::modal_queue::test_support::{click, window};
use crate::query::guards::tests::ManualClock;
use crate::query::guards::{Clock, ReadOnlyUnlocks};
use crate::settings::editor::EditorSettingsView;
use crate::sql_file_dialog::backend::SqlFileBackend;
use crate::tasks::model::{BackgroundTask, TaskStatus};
use crate::widgets::danger_confirm::DangerConfirmDialog;

// ---------------------------------------------------------------------- the fake backend

/// An answer now, or when the test sends it.
enum Answer<T> {
    Now(T),
    Later(oneshot::Receiver<T>),
}

impl<T: 'static> Answer<T> {
    fn into_future(self, dropped: T) -> LocalBoxFuture<'static, T> {
        match self {
            Answer::Now(value) => futures::future::ready(value).boxed_local(),
            Answer::Later(receiver) => receiver.map(move |value| value.unwrap_or(dropped)).boxed_local(),
        }
    }
}

/// One `execute`: the events sent before the gate, the gate, the events after it, the result.
struct ScriptedRun {
    before: Vec<SqlFileProgress>,
    gate: Option<oneshot::Receiver<()>>,
    after: Vec<SqlFileProgress>,
    result: Result<(), String>,
}

impl ScriptedRun {
    fn now(events: Vec<SqlFileProgress>) -> Self {
        Self { before: events, gate: None, after: Vec::new(), result: Ok(()) }
    }

    /// `Started`, then the gate, then `after`.
    fn gated(after: Vec<SqlFileProgress>) -> (Self, oneshot::Sender<()>) {
        let (sender, receiver) = oneshot::channel();
        let run =
            Self { before: vec![ev(SqlFileStatus::Started, 0, 0, 0)], gate: Some(receiver), after, result: Ok(()) };
        (run, sender)
    }
}

/// Records every call; answers from scripts (defaults: a `SELECT 1;` preview, connected, no
/// options, `Started` + `Done`, cancel refused).
#[derive(Default)]
pub(crate) struct FakeSqlFileBackend {
    calls: RefCell<Vec<String>>,
    preview_texts: RefCell<HashMap<String, String>>,
    tables: RefCell<VecDeque<Answer<Result<Vec<SqlFileTable>, String>>>>,
    connects: RefCell<VecDeque<Answer<Result<(), String>>>>,
    options: RefCell<VecDeque<Result<Vec<String>, String>>>,
    runs: RefCell<VecDeque<ScriptedRun>>,
    requests: RefCell<Vec<(SqlFileRequest, Vec<String>)>>,
    cancels: RefCell<VecDeque<bool>>,
}

impl FakeSqlFileBackend {
    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    pub(crate) fn count(&self, prefix: &str) -> usize {
        self.calls.borrow().iter().filter(|call| call.starts_with(prefix)).count()
    }

    fn requests(&self) -> Vec<(SqlFileRequest, Vec<String>)> {
        self.requests.borrow().clone()
    }

    fn preview_text(&self, path: &str, text: &str) {
        self.preview_texts.borrow_mut().insert(path.into(), text.into());
    }

    fn answer_connect(&self, answer: Answer<Result<(), String>>) {
        self.connects.borrow_mut().push_back(answer);
    }

    fn answer_options(&self, answer: Result<Vec<String>, String>) {
        self.options.borrow_mut().push_back(answer);
    }

    fn answer_tables(&self, answer: Answer<Result<Vec<SqlFileTable>, String>>) {
        self.tables.borrow_mut().push_back(answer);
    }

    fn answer_run(&self, run: ScriptedRun) {
        self.runs.borrow_mut().push_back(run);
    }

    fn answer_cancel(&self, accepted: bool) {
        self.cancels.borrow_mut().push_back(accepted);
    }
}

impl SqlFileBackend for FakeSqlFileBackend {
    fn preview(&self, path: String) -> LocalBoxFuture<'static, Result<SqlFilePreview, String>> {
        self.calls.borrow_mut().push(format!("preview:{path}"));
        let text = self.preview_texts.borrow().get(&path).cloned().unwrap_or_else(|| "SELECT 1;".into());
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        futures::future::ready(Ok(SqlFilePreview {
            file_name: name,
            file_path: path,
            size_bytes: text.len() as u64,
            preview: text,
            can_execute_without_selected_database: false,
            establishes_database_context: false,
        }))
        .boxed_local()
    }

    fn inspect_tables(&self, path: String) -> LocalBoxFuture<'static, Result<Vec<SqlFileTable>, String>> {
        self.calls.borrow_mut().push(format!("inspect:{path}"));
        let answer = self.tables.borrow_mut().pop_front().unwrap_or(Answer::Now(Ok(Vec::new())));
        answer.into_future(Err("dropped".into()))
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>> {
        self.calls.borrow_mut().push(format!("connect:{}", config.id));
        let answer = self.connects.borrow_mut().pop_front().unwrap_or(Answer::Now(Ok(())));
        answer.into_future(Err("dropped".into()))
    }

    fn target_options(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.calls.borrow_mut().push(format!("options:{}", config.id));
        let answer = self.options.borrow_mut().pop_front().unwrap_or(Ok(Vec::new()));
        futures::future::ready(answer).boxed_local()
    }

    fn execute(
        &self,
        request: SqlFileRequest,
        paths: Vec<String>,
        progress: mpsc::UnboundedSender<SqlFileProgress>,
    ) -> LocalBoxFuture<'static, Result<(), String>> {
        self.calls.borrow_mut().push(format!("execute:{}", request.connection_id));
        self.requests.borrow_mut().push((request.clone(), paths));
        let run = self.runs.borrow_mut().pop_front().unwrap_or_else(|| {
            ScriptedRun::now(vec![ev(SqlFileStatus::Started, 0, 0, 0), ev(SqlFileStatus::Done, 1, 1, 0)])
        });
        let id = request.execution_id;
        async move {
            let send = |events: Vec<SqlFileProgress>| {
                for mut event in events {
                    event.execution_id = id.clone();
                    let _ = progress.unbounded_send(event);
                }
            };
            send(run.before);
            if let Some(gate) = run.gate {
                let _ = gate.await;
            }
            send(run.after);
            // The sender drops with the run.
            drop(progress);
            run.result
        }
        .boxed_local()
    }

    fn cancel(&self, execution_id: String) -> LocalBoxFuture<'static, bool> {
        self.calls.borrow_mut().push(format!("cancel:{execution_id}"));
        let accepted = self.cancels.borrow_mut().pop_front().unwrap_or(false);
        futures::future::ready(accepted).boxed_local()
    }
}

/// A progress event (the fake fills the execution id).
fn ev(status: SqlFileStatus, statement_index: usize, success_count: usize, failure_count: usize) -> SqlFileProgress {
    SqlFileProgress {
        execution_id: String::new(),
        status,
        statement_index,
        success_count,
        failure_count,
        affected_rows: 0,
        elapsed_ms: 10,
        statement_summary: String::new(),
        error: None,
        file_index: None,
        file_name: None,
    }
}

fn failed(statement_index: usize, failures: usize, summary: &str, error: &str) -> SqlFileProgress {
    SqlFileProgress {
        statement_summary: summary.into(),
        error: Some(error.into()),
        ..ev(SqlFileStatus::StatementFailed, statement_index, 0, failures)
    }
}

fn in_file(mut event: SqlFileProgress, file_index: usize, name: &str) -> SqlFileProgress {
    event.file_index = Some(file_index);
    event.file_name = Some(name.into());
    event
}

fn conn(id: &str, db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": id, "db_type": db_type, "host": "db.example.com", "port": 1,
        "username": "u", "password": "",
    }))
    .expect("config")
}

fn prefill(connection: &str, database: &str, file: Option<&str>) -> SqlFilePrefill {
    SqlFilePrefill {
        connection_id: Some(connection.into()),
        database: Some(database.into()),
        file_path: file.map(str::to_string),
    }
}

fn table(database: &str, name: &str) -> SqlFileTable {
    SqlFileTable { database: Some(database.into()), name: name.into() }
}

// ---------------------------------------------------------------------- the rig

struct Rig {
    cx: VisualTestContext,
    backend: Rc<FakeSqlFileBackend>,
    dialog: Option<Entity<SqlFileDialog>>,
    events: Rc<RefCell<Vec<SqlFileDialogEvent>>>,
}

fn rig(cx: &mut TestAppContext) -> Rig {
    let mut vcx = window(cx);
    let clock: Arc<dyn Clock> = Arc::new(Arc::new(ManualClock::default()));
    vcx.update(|window, cx| {
        window.activate_window();
        cx.set_global(ReadOnlyUnlocks::new(clock, None));
        cx.set_global(EditorSettingsView::defaults());
        crate::tasks::install(cx);
    });
    vcx.run_until_parked();
    Rig { cx: vcx, backend: Rc::new(FakeSqlFileBackend::default()), dialog: None, events: Rc::default() }
}

impl Rig {
    /// Opens the dialog over `connections` with `prefill`; the database options answer `options`.
    fn open(&mut self, connections: Vec<ConnectionConfig>, prefill: SqlFilePrefill) -> Entity<SqlFileDialog> {
        let backend: Rc<dyn SqlFileBackend> = self.backend.clone();
        let dialog = self.cx.update(|window, cx| {
            cx.new(|cx| SqlFileDialog::new(connections, SidebarLayout::default(), prefill, backend, window, cx))
        });
        let sink = self.events.clone();
        self.cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &SqlFileDialogEvent, _| sink.borrow_mut().push(event.clone()))
                .detach()
        });
        self.cx.run_until_parked();
        self.dialog = Some(dialog.clone());
        dialog
    }

    fn dialog(&self) -> Entity<SqlFileDialog> {
        self.dialog.clone().expect("open first")
    }

    fn read<R>(&mut self, f: impl FnOnce(&SqlFileDialog, &App) -> R) -> R {
        let dialog = self.dialog();
        self.cx.update(|_, cx| f(dialog.read(cx), cx))
    }

    fn act(&mut self, f: impl FnOnce(&mut SqlFileDialog, &mut Window, &mut Context<SqlFileDialog>)) {
        let dialog = self.dialog();
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| f(dialog, window, cx)));
        self.cx.run_until_parked();
    }

    fn load(&mut self, paths: &[&str]) {
        let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
        self.act(|dialog, _, cx| dialog.load_previews(paths, cx));
    }

    fn start(&mut self) {
        self.act(|dialog, window, cx| dialog.start(window, cx));
    }

    fn cancel(&mut self) {
        self.act(|dialog, _, cx| dialog.cancel(cx));
    }

    fn can_start(&mut self) -> bool {
        self.read(|dialog, _| dialog.can_start())
    }

    fn run(&mut self) -> RunState {
        self.read(|dialog, _| dialog.run_state().clone())
    }

    fn failures(&mut self) -> Vec<crate::tasks::model::SqlFileFailure> {
        self.read(|dialog, cx| dialog.failures(cx).0)
    }

    fn tasks(&mut self) -> Vec<BackgroundTask> {
        self.cx.update(|_, cx| crate::tasks::tracker(cx).expect("installed").read(cx).model.tasks().to_vec())
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| crate::workspace::title_bar::Toast::message(cx)).map(|message| message.to_string())
    }

    fn prompt(&mut self) -> Option<Entity<DangerConfirmDialog>> {
        self.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx))
    }

    fn prompt_title(&mut self) -> String {
        let prompt = self.prompt().expect("a prompt is open");
        self.cx.update(|_, cx| prompt.read(cx).title_text(cx).to_string())
    }

    fn escape(&mut self) {
        self.cx.simulate_keystrokes("escape");
        self.cx.run_until_parked();
    }

    fn refreshes(&self) -> Vec<SqlFileDialogEvent> {
        self.events
            .borrow()
            .iter()
            .filter(|event| matches!(event, SqlFileDialogEvent::RefreshTarget { .. }))
            .cloned()
            .collect()
    }

    /// `c1` (MySQL) on database `app`, with `files` previewed.
    fn ready(&mut self, files: &[&str]) {
        self.backend.answer_options(Ok(vec!["app".into(), "crm".into()]));
        self.open(vec![conn("c1", "mysql")], prefill("c1", "app", None));
        self.load(files);
        assert_eq!(self.read(|dialog, _| dialog.database().to_string()), "app");
        assert!(self.can_start(), "ready to run");
    }
}

// ---------------------------------------------------------------------- SFDS ports

/// SFD:270-276: a prefilled file without a listed connection selects none, loads its preview and
/// never connects; Execute stays disabled.
#[gpui_kit::test]
fn unassociated_prefill_file_selects_no_connection(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.open(
        vec![conn("c1", "mysql")],
        SqlFilePrefill { connection_id: None, database: None, file_path: Some("/tmp/a.sql".into()) },
    );
    assert_eq!(r.read(|dialog, _| dialog.connection_id().to_string()), "");
    let paths: Vec<String> = r.read(|dialog, _| dialog.previews().iter().map(|p| p.file_path.clone()).collect());
    assert_eq!(paths, ["/tmp/a.sql"]);
    assert_eq!(r.backend.calls(), ["preview:/tmp/a.sql"], "no ensure_connected, no target options");
    assert!(!r.can_start());
}

/// SFDS retry: a retry whose connect fails shows its error and not the previous run's table.
#[gpui_kit::test]
fn retry_connect_failure_hides_previous_file_summary(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql", "/s/b.sql"]);
    r.backend.answer_run(ScriptedRun::now(vec![
        ev(SqlFileStatus::Started, 0, 0, 0),
        in_file(ev(SqlFileStatus::Running, 0, 0, 0), 0, "a.sql"),
        in_file(ev(SqlFileStatus::StatementDone, 1, 1, 0), 0, "a.sql"),
        in_file(ev(SqlFileStatus::Running, 1, 1, 0), 1, "b.sql"),
        in_file(ev(SqlFileStatus::StatementDone, 1, 1, 0), 1, "b.sql"),
        ev(SqlFileStatus::Done, 2, 2, 0),
    ]));
    r.start();
    let run = r.run();
    assert_eq!(run.terminal, TerminalStatus::Status(SqlFileStatus::Done));
    let names: Vec<String> = run.per_file_rows().iter().map(|row| row.file_name.clone()).collect();
    assert_eq!(names, ["a.sql", "b.sql"], "the per-file table shows after a multi-file run");

    r.backend.answer_connect(Answer::Now(Err("connect refused".into())));
    r.start();
    let run = r.run();
    assert_eq!(run.terminal, TerminalStatus::Status(SqlFileStatus::Error));
    assert_eq!(run.terminal_error, "connect refused");
    assert!(run.per_file_rows().is_empty(), "no stale table");
    assert!(!run.running);
    assert_eq!(r.toast().as_deref(), Some("connect refused"));
    assert_eq!(r.backend.count("execute:"), 1, "the failed retry never executes");
}

/// Review Focus 2 (SFD:478-481, 592-596): a Cancel while connecting stops the run before
/// `execute_sql_files`.
#[gpui_kit::test]
fn cancel_during_connect_never_executes(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    r.start();
    assert_eq!(r.backend.count("execute:"), 1, "the first run");

    let (release, gate) = oneshot::channel();
    r.backend.answer_connect(Answer::Later(gate));
    r.start();
    assert!(r.run().running && !r.run().execution_started, "held in its connect");
    r.cancel();
    assert!(r.run().cancelling && r.run().cancel_requested);
    assert_eq!(r.backend.count("cancel:"), 0, "nothing registered yet: no backend cancel");
    release.send(Ok(())).unwrap();
    r.cx.run_until_parked();
    let run = r.run();
    assert_eq!(run.terminal, TerminalStatus::Status(SqlFileStatus::Cancelled));
    assert_eq!(status_label_key(run.terminal), "sqlFile.status.cancelled");
    assert!(!run.running && !run.cancelling);
    assert!(run.per_file_rows().is_empty());
    assert_eq!(r.backend.count("execute:"), 1, "execute ran once in total");
    let id = run.execution_id.clone();
    let task = r.tasks().into_iter().find(|task| task.id == id).expect("the tracker row");
    assert_eq!(task.status, TaskStatus::Cancelled, "the row does not stay running (parity-gaps.md)");
}

/// Continue on error: every failure is listed in event order (read from the tracker task).
#[gpui_kit::test]
fn continue_on_error_lists_every_failure_in_order(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    r.act(|dialog, _, cx| dialog.set_continue_on_error(true, cx));
    r.backend.answer_run(ScriptedRun::now(vec![
        ev(SqlFileStatus::Started, 0, 0, 0),
        failed(1, 1, "INSERT one", "e1"),
        failed(2, 2, "INSERT two", "e2"),
        failed(3, 3, "INSERT three", "e3"),
        ev(SqlFileStatus::Done, 3, 0, 3),
    ]));
    r.start();
    assert!(r.backend.requests()[0].0.continue_on_error);
    let errors: Vec<String> = r.failures().iter().map(|failure| failure.error.clone()).collect();
    assert_eq!(errors, ["e1", "e2", "e3"]);
    assert!(r.run().failure_details_expanded, "a failed statement opens the details");
}

/// Stop on error: the failure shows once, in the details, not again as the terminal error.
#[gpui_kit::test]
fn stop_on_error_shows_the_failure_once(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    let mut terminal = failed(2, 1, "INSERT stop_here", "duplicate key");
    terminal.status = SqlFileStatus::Error;
    r.backend.answer_run(ScriptedRun::now(vec![
        ev(SqlFileStatus::Started, 0, 0, 0),
        failed(2, 1, "INSERT stop_here", "duplicate key"),
        terminal,
    ]));
    r.start();
    let failures = r.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].statement_summary, "INSERT stop_here");
    let run = r.run();
    assert_eq!(run.terminal, TerminalStatus::Status(SqlFileStatus::Error));
    assert_eq!(unlisted_terminal_error(&run, &failures), None, "the listed failure is not repeated");
    assert_eq!(r.toast().as_deref(), Some("duplicate key"));
}

/// A retry's details are its own: the previous run's failures go.
#[gpui_kit::test]
fn retry_failure_clears_stale_failure_details(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    r.backend.answer_run(ScriptedRun::now(vec![
        ev(SqlFileStatus::Started, 0, 0, 0),
        failed(1, 1, "INSERT a", "boom"),
        ev(SqlFileStatus::Done, 1, 0, 1),
    ]));
    r.start();
    assert_eq!(r.failures().len(), 1);
    r.start();
    let run = r.run();
    assert_eq!(run.terminal, TerminalStatus::Status(SqlFileStatus::Done));
    assert!(r.failures().is_empty());
    assert!(!run.failure_details_expanded);
    assert_eq!(unlisted_terminal_error(&run, &[]), None);
}

/// SFD:189: a failed table scan blocks Execute until the scope is back to everything.
#[gpui_kit::test]
fn restore_scan_failure_blocks_until_full_restore(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/tmp/backup.sql"]);
    r.backend.answer_tables(Answer::Now(Err("not a dump".into())));
    r.act(|dialog, _, cx| dialog.set_restore_selected(true, cx));
    assert_eq!(r.read(|dialog, _| dialog.restore().error().map(str::to_string)), Some("not a dump".into()));
    assert!(!r.can_start());
    r.act(|dialog, _, cx| dialog.set_restore_selected(false, cx));
    assert!(r.can_start());
}

/// SFD:541-552: the checked tables and the file paths reach the request.
#[gpui_kit::test]
fn restore_scan_sends_checked_tables(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.backend.answer_options(Ok(vec!["app".into()]));
    r.open(vec![conn("mysql-1", "mysql")], prefill("mysql-1", "app", Some("/tmp/backup.sql.gz")));
    r.backend.answer_tables(Answer::Now(Ok(vec![table("app", "users"), table("app", "orders")])));
    r.act(|dialog, _, cx| dialog.set_restore_selected(true, cx));
    assert_eq!(r.read(|dialog, _| dialog.restore().total()), 2);
    assert!(!r.can_start(), "nothing checked yet");
    r.act(|dialog, _, cx| dialog.toggle_table(&table("app", "users"), cx));
    assert!(r.can_start());
    r.start();
    let (request, paths) = r.backend.requests().pop().expect("executed");
    assert_eq!(request.selected_tables, Some(vec![table("app", "users")]));
    assert_eq!(paths, ["/tmp/backup.sql.gz"]);
    assert_eq!((request.connection_id.as_str(), request.database.as_str()), ("mysql-1", "app"));
}

/// SFD:178: a scan answering after the scope went back to everything is dropped.
#[gpui_kit::test]
fn stale_scan_ignored_after_switch_to_all(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/tmp/backup.sql"]);
    let (answer, scan) = oneshot::channel();
    r.backend.answer_tables(Answer::Later(scan));
    r.act(|dialog, _, cx| dialog.set_restore_selected(true, cx));
    assert!(r.read(|dialog, _| dialog.restore().loading()));
    r.act(|dialog, _, cx| dialog.set_restore_selected(false, cx));
    answer.send(Ok(vec![table("app", "users")])).unwrap();
    r.cx.run_until_parked();
    assert_eq!(r.read(|dialog, _| dialog.restore().total()), 0);
    r.start();
    let (request, _) = r.backend.requests().pop().expect("executed");
    assert_eq!(request.selected_tables, None);
}

// ---------------------------------------------------------------------- guards (Review Focus 1)

/// SFD:442-445: a refused unlock (Esc) sends nothing: no tracker row, no connect, no execute. The
/// unlock prompt shows no SQL.
#[gpui_kit::test]
fn read_only_refused_unlock_never_executes(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let mut config = conn("c1", "mysql");
    config.read_only = true;
    r.backend.answer_options(Ok(vec!["app".into()]));
    r.open(vec![config], prefill("c1", "app", Some("/s/a.sql")));
    let before = r.backend.calls();
    r.start();
    assert_eq!(r.prompt_title(), "Unlock writes");
    let prompt = r.prompt().unwrap();
    assert!(r.cx.update(|_, cx| prompt.read(cx).preview().head.is_empty()), "the unlock shows no SQL");
    // The queue frees the slot on release of the dialog entity, so hold no handle across Esc.
    drop(prompt);
    r.escape();
    assert!(r.prompt().is_none());
    assert_eq!(r.backend.calls(), before, "no ensure_connected, no execute");
    assert!(r.tasks().is_empty(), "no tracker row");
    assert!(!r.run().running && r.run().terminal == TerminalStatus::Idle);
}

/// SFD:446-458: a production target always reviews the joined previews, then runs on confirm.
#[gpui_kit::test]
fn production_prompt_reviews_joined_previews(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let mut config = conn("c1", "mysql");
    config.is_production = true;
    r.backend.preview_text("/s/a.sql", "SELECT 1;");
    r.backend.preview_text("/s/b.sql", "SELECT 2;");
    r.backend.answer_options(Ok(vec!["app".into()]));
    r.open(vec![config], prefill("c1", "app", None));
    r.load(&["/s/a.sql", "/s/b.sql"]);
    r.start();
    assert_eq!(r.prompt_title(), "Confirm production write");
    let prompt = r.prompt().unwrap();
    let (details, head) = r.cx.update(|_, cx| {
        let prompt = prompt.read(cx);
        (prompt.details_text().unwrap_or_default().to_string(), prompt.preview().head.clone())
    });
    assert!(details.contains("Source: SQL file execution"), "{details}");
    assert_eq!(head, "SELECT 1;\n\nSELECT 2;");
    assert_eq!(r.backend.count("execute:"), 0, "nothing runs while the prompt is open");
    click(&mut r.cx, "danger-confirm-confirm");
    assert_eq!(r.backend.count("execute:"), 1);
    assert_eq!(r.run().terminal, TerminalStatus::Status(SqlFileStatus::Done));
}

/// Esc on the production review leaves the dialog idle and tracks nothing.
#[gpui_kit::test]
fn production_esc_leaves_dialog_idle(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let mut config = conn("c1", "mysql");
    config.is_production = true;
    r.backend.answer_options(Ok(vec!["app".into()]));
    r.open(vec![config], prefill("c1", "app", Some("/s/a.sql")));
    r.start();
    assert_eq!(r.prompt_title(), "Confirm production write");
    r.escape();
    assert!(r.can_start());
    assert!(r.tasks().is_empty());
    assert_eq!(r.run().terminal, TerminalStatus::Idle);
    assert_eq!(r.backend.count("execute:"), 0);
}

// ---------------------------------------------------------------------- background (Review Focus 3)

/// "Run in background" closes the dialog; the run keeps reporting to the tracker and refreshes
/// its target once.
#[gpui_kit::test]
fn close_while_running_keeps_run_and_tracker_task(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    let (run, release) = ScriptedRun::gated(vec![ev(SqlFileStatus::Done, 1, 1, 0)]);
    r.backend.answer_run(run);
    r.start();
    assert!(r.run().running);
    r.act(|dialog, _, cx| dialog.request_close(cx));
    assert_eq!(r.events.borrow().first(), Some(&SqlFileDialogEvent::Close));
    r.act(|dialog, _, cx| dialog.closed(cx));
    assert!(r.run().running, "closing does not stop the run");
    release.send(()).unwrap();
    r.cx.run_until_parked();
    let id = r.run().execution_id.clone();
    let task = r.tasks().into_iter().find(|task| task.id == id).expect("the tracker row");
    assert_eq!(task.status, TaskStatus::Done);
    assert_eq!(
        r.refreshes(),
        [SqlFileDialogEvent::RefreshTarget { connection_id: "c1".into(), database: "app".into() }]
    );
}

/// SFD:624: a reopen while running shows the run and ignores the new prefill.
#[gpui_kit::test]
fn reopen_while_running_keeps_progress_and_ignores_prefill(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    let (run, release) = ScriptedRun::gated(vec![ev(SqlFileStatus::Done, 1, 1, 0)]);
    r.backend.answer_run(run);
    r.start();
    r.act(|dialog, _, cx| dialog.closed(cx));
    r.act(|dialog, window, cx| {
        dialog.reopen(
            prefill("c2", "crm", Some("/s/other.sql")),
            vec![conn("c1", "mysql"), conn("c2", "mysql")],
            window,
            cx,
        )
    });
    assert!(r.read(|dialog, _| dialog.is_open()));
    let run = r.run();
    assert!(run.running && run.progress.is_some(), "the run's progress stays");
    assert_eq!(r.read(|dialog, _| dialog.connection_id().to_string()), "c1");
    let paths: Vec<String> = r.read(|dialog, _| dialog.previews().iter().map(|p| p.file_path.clone()).collect());
    assert_eq!(paths, ["/s/a.sql"]);
    assert_eq!(r.backend.count("preview:/s/other.sql"), 0);
    release.send(()).unwrap();
    r.cx.run_until_parked();
    assert_eq!(r.run().terminal, TerminalStatus::Status(SqlFileStatus::Done));
}

/// SFD:427-435: a successful run refreshes its database row once, even with a repeated terminal event.
#[gpui_kit::test]
fn success_refreshes_database_node_once(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    r.backend.answer_run(ScriptedRun::now(vec![
        ev(SqlFileStatus::Started, 0, 0, 0),
        ev(SqlFileStatus::Done, 1, 1, 0),
        ev(SqlFileStatus::Done, 1, 1, 0),
    ]));
    r.start();
    assert_eq!(r.refreshes().len(), 1);
    // A failed run refreshes nothing.
    let mut error = ev(SqlFileStatus::Error, 1, 0, 1);
    error.error = Some("boom".into());
    r.backend.answer_run(ScriptedRun::now(vec![ev(SqlFileStatus::Started, 0, 0, 0), error]));
    r.start();
    assert_eq!(r.refreshes().len(), 1);
}

/// Review Focus 2 (SFD:597-605): a cancel the backend does not take toasts and keeps running.
#[gpui_kit::test]
fn cancel_not_accepted_toasts_and_keeps_running(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    let (run, release) = ScriptedRun::gated(vec![ev(SqlFileStatus::Done, 1, 1, 0)]);
    r.backend.answer_run(run);
    r.start();
    assert!(r.run().execution_started);
    r.backend.answer_cancel(false);
    r.cancel();
    assert_eq!(r.backend.count("cancel:"), 1);
    assert_eq!(r.toast().as_deref(), Some(CANCEL_NOT_ACCEPTED));
    let run = r.run();
    assert!(run.running && !run.cancelling && !run.cancel_requested);
    release.send(()).unwrap();
    r.cx.run_until_parked();
    assert_eq!(r.run().terminal, TerminalStatus::Status(SqlFileStatus::Done));
}

// ---------------------------------------------------------------------- the end review fixes

impl Rig {
    fn popover_cancel(&mut self, id: &str) {
        let id = id.to_string();
        self.cx.update(|_, cx| {
            let tracker = crate::tasks::tracker(cx).expect("installed");
            tracker.update(cx, |view, cx| view.cancel(&id, cx));
        });
        self.cx.run_until_parked();
    }

    fn task_status(&mut self, id: &str) -> Option<TaskStatus> {
        self.tasks().into_iter().find(|task| task.id == id).map(|task| task.status)
    }
}

/// Review A 2: a Cancel after a terminal `Error` event (the run only waits for its sender to drop)
/// changes nothing: the dialog and the row stay `Error` and the error toasts.
#[gpui_kit::test]
fn cancel_after_terminal_error_is_ignored(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    let mut terminal = ev(SqlFileStatus::Error, 1, 0, 1);
    terminal.error = Some("duplicate key".into());
    let (gate, release) = oneshot::channel();
    r.backend.answer_run(ScriptedRun {
        before: vec![ev(SqlFileStatus::Started, 0, 0, 0), terminal],
        gate: Some(release),
        after: Vec::new(),
        result: Ok(()),
    });
    r.start();
    assert!(r.run().running, "still waiting for the run to unwind");
    r.backend.answer_cancel(true);
    r.cancel();
    assert_eq!(r.backend.count("cancel:"), 0, "no cancel is sent for a finished run");
    assert!(!r.run().cancel_requested);
    gate.send(()).unwrap();
    r.cx.run_until_parked();
    let run = r.run();
    assert_eq!(run.terminal, TerminalStatus::Status(SqlFileStatus::Error));
    assert_eq!(r.task_status(&run.execution_id), Some(TaskStatus::Error));
    assert_eq!(r.toast().as_deref(), Some("duplicate key"));
}

/// Review A 3: a run that returns `Ok` without a terminal event ends its tracker row (it neither
/// spins nor keeps a dead Cancel) and "Clear finished" removes it.
#[gpui_kit::test]
fn run_without_terminal_event_finishes_tracker_row(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    r.backend.answer_run(ScriptedRun::now(vec![ev(SqlFileStatus::Started, 0, 0, 0)]));
    r.start();
    let run = r.run();
    assert!(!run.running);
    let status = r.task_status(&run.execution_id).expect("the tracker row");
    assert_ne!(status, TaskStatus::Running);
    assert!(status.is_finished());
    r.cx.update(|_, cx| {
        let tracker = crate::tasks::tracker(cx).expect("installed");
        tracker.update(cx, |view, cx| view.clear_finished(cx));
    });
    assert!(r.tasks().is_empty(), "Clear finished removes it");
}

/// Review A 4a: the popover's Cancel during the connect phase (nothing registered yet) stops the run
/// before `execute_sql_files`.
#[gpui_kit::test]
fn popover_cancel_during_connect_never_executes(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    let (release, gate) = oneshot::channel();
    r.backend.answer_connect(Answer::Later(gate));
    r.start();
    assert!(r.run().running && !r.run().execution_started, "held in its connect");
    let id = r.run().execution_id.clone();
    r.popover_cancel(&id);
    assert!(r.run().cancel_requested, "the popover reached the dialog's cancel");
    release.send(Ok(())).unwrap();
    r.cx.run_until_parked();
    assert_eq!(r.backend.count("execute:"), 0, "never executed");
    assert_eq!(r.task_status(&id), Some(TaskStatus::Cancelled));
}

/// Review A 4b: a cancel the backend refuses before any event (the run is not registered yet) is not
/// dropped or toasted: it is sent again when the first event arrives.
#[gpui_kit::test]
fn cancel_before_registration_is_resent_on_started(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    let (gate, release) = oneshot::channel();
    r.backend.answer_run(ScriptedRun {
        before: Vec::new(),
        gate: Some(release),
        after: vec![ev(SqlFileStatus::Started, 0, 0, 0), ev(SqlFileStatus::Cancelled, 0, 0, 0)],
        result: Ok(()),
    });
    r.backend.answer_cancel(false);
    r.backend.answer_cancel(true);
    r.start();
    assert!(r.run().execution_started && r.run().progress.is_none(), "no event yet");
    r.cancel();
    assert_eq!(r.backend.count("cancel:"), 1);
    assert_eq!(r.toast(), None, "the refusal is not toasted");
    assert!(r.run().cancelling && r.run().cancel_requested);
    gate.send(()).unwrap();
    r.cx.run_until_parked();
    assert_eq!(r.backend.count("cancel:"), 2, "sent again after Started");
    assert_eq!(r.toast(), None);
    assert_eq!(r.run().terminal, TerminalStatus::Status(SqlFileStatus::Cancelled));
}

/// Review A 5: the failure details are copied when the run ends, so clearing the finished task from
/// the tracker does not empty them.
#[gpui_kit::test]
fn failure_details_survive_tracker_clear(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready(&["/s/a.sql"]);
    r.act(|dialog, _, cx| dialog.set_continue_on_error(true, cx));
    r.backend.answer_run(ScriptedRun::now(vec![
        ev(SqlFileStatus::Started, 0, 0, 0),
        failed(1, 1, "INSERT one", "e1"),
        failed(2, 2, "INSERT two", "e2"),
        failed(3, 3, "INSERT three", "e3"),
        ev(SqlFileStatus::Done, 3, 0, 3),
    ]));
    r.start();
    assert_eq!(r.failures().len(), 3);
    r.cx.update(|_, cx| {
        let tracker = crate::tasks::tracker(cx).expect("installed");
        tracker.update(cx, |view, cx| view.clear_finished(cx));
    });
    assert!(r.tasks().is_empty());
    assert_eq!(r.failures().len(), 3, "the dialog keeps the run's details");
}
