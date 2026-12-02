//! `TableImportDialog` over a scripted backend (`FakeImportBackend`): the source and options steps,
//! the batch preparation, the debounce and the stale-preview guard (Review Focus 1). The dialog is not
//! drawn: the tests drive its methods.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use dbx_app::table_import::{
    TableImportPreview, TableImportPreviewRequest, TableImportProgress, TableImportRequest, TableImportSummary,
};
use dbx_core::models::connection::ConnectionConfig;
use futures::channel::{mpsc, oneshot};
use futures::future::LocalBoxFuture;
use gpui_kit::{App, Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::connection_dialog::modal_queue::test_support::window;

// ---------------------------------------------------------------------- the fake backend

/// An answer now, or when the test sends it.
pub(crate) enum Answer<T> {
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

/// Records every call; answers from scripts (defaults: a two-column preview whose sheets come from
/// `sheets`, connected, no tables, no columns, no types).
#[derive(Default)]
pub(crate) struct FakeImportBackend {
    calls: RefCell<Vec<String>>,
    previews: RefCell<VecDeque<Answer<Result<TableImportPreview, String>>>>,
    requests: RefCell<Vec<TableImportPreviewRequest>>,
    sheets: RefCell<HashMap<String, Vec<String>>>,
    tables: RefCell<VecDeque<Result<Vec<String>, String>>>,
    columns: RefCell<HashMap<String, VecDeque<Answer<Result<Vec<dbx_core::db::ColumnInfo>, String>>>>>,
    types: RefCell<VecDeque<Result<Vec<String>, String>>>,
    /// Every `import` request, in order.
    imports: RefCell<Vec<TableImportRequest>>,
    /// The scripted runs: the events sent first, then the answer.
    import_script: RefCell<VecDeque<ImportScript>>,
    /// The ids `cancel` was called with.
    cancels: RefCell<Vec<String>>,
}

/// One scripted `import`: progress events, then the summary (now or when the test sends it).
struct ImportScript {
    events: Vec<TableImportProgress>,
    result: Answer<Result<TableImportSummary, String>>,
}

impl FakeImportBackend {
    pub(crate) fn script_import(
        &self,
        events: Vec<TableImportProgress>,
        result: Answer<Result<TableImportSummary, String>>,
    ) {
        self.import_script.borrow_mut().push_back(ImportScript { events, result });
    }

    pub(crate) fn imports(&self) -> Vec<TableImportRequest> {
        self.imports.borrow().clone()
    }

    pub(crate) fn count(&self, prefix: &str) -> usize {
        self.calls.borrow().iter().filter(|call| call.starts_with(prefix)).count()
    }

    fn script_preview(&self, answer: Answer<Result<TableImportPreview, String>>) {
        self.previews.borrow_mut().push_back(answer);
    }

    fn set_sheets(&self, path: &str, sheets: &[&str]) {
        self.sheets.borrow_mut().insert(path.into(), sheets.iter().map(|s| s.to_string()).collect());
    }

    fn script_tables(&self, answer: Result<Vec<String>, String>) {
        self.tables.borrow_mut().push_back(answer);
    }

    /// The next `columns` call for `table` gets this answer (later calls get an empty column list).
    fn script_columns(&self, table: &str, answer: Answer<Result<Vec<dbx_core::db::ColumnInfo>, String>>) {
        self.columns.borrow_mut().entry(table.to_string()).or_default().push_back(answer);
    }

    fn script_types(&self, answer: Result<Vec<String>, String>) {
        self.types.borrow_mut().push_back(answer);
    }

    fn has_call(&self, call: &str) -> bool {
        self.calls.borrow().iter().any(|c| c == call)
    }

    fn requests(&self) -> Vec<TableImportPreviewRequest> {
        self.requests.borrow().clone()
    }
}

fn sample_preview(path: &str, columns: &[&str], sheets: Vec<String>) -> TableImportPreview {
    TableImportPreview {
        file_name: path.rsplit('/').next().unwrap_or(path).to_string(),
        file_path: path.to_string(),
        source_ref: None,
        file_type: "csv".into(),
        size_bytes: 10,
        columns: columns.iter().map(|c| c.to_string()).collect(),
        rows: vec![vec![json!(1), json!("a")]],
        total_rows: 1,
        total_rows_exact: true,
        source_fingerprint: "fp".into(),
        effective_encoding: None,
        sheets,
    }
}

impl TableImportBackend for FakeImportBackend {
    fn preview(
        &self,
        request: TableImportPreviewRequest,
    ) -> LocalBoxFuture<'static, Result<TableImportPreview, String>> {
        self.calls.borrow_mut().push(format!("preview:{}", request.file_path));
        let sheets = self.sheets.borrow().get(&request.file_path).cloned().unwrap_or_default();
        let default = sample_preview(&request.file_path, &["id", "name"], sheets);
        self.requests.borrow_mut().push(request);
        match self.previews.borrow_mut().pop_front() {
            Some(answer) => answer.into_future(Err("dropped".into())),
            None => futures::future::ready(Ok(default)).boxed_local(),
        }
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>> {
        self.calls.borrow_mut().push(format!("connect:{}", config.id));
        futures::future::ready(Ok(())).boxed_local()
    }

    fn list_tables(
        &self,
        _: String,
        database: String,
        schema: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.calls.borrow_mut().push(format!("tables:{database}.{schema}"));
        let answer = self.tables.borrow_mut().pop_front().unwrap_or(Ok(Vec::new()));
        futures::future::ready(answer).boxed_local()
    }

    fn columns(
        &self,
        _: String,
        _: String,
        _: String,
        table: String,
    ) -> LocalBoxFuture<'static, Result<Vec<dbx_core::db::ColumnInfo>, String>> {
        self.calls.borrow_mut().push(format!("columns:{table}"));
        match self.columns.borrow_mut().get_mut(&table).and_then(VecDeque::pop_front) {
            Some(answer) => answer.into_future(Err("dropped".into())),
            None => futures::future::ready(Ok(Vec::new())).boxed_local(),
        }
    }

    fn data_types(&self, _: String, database: String) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.calls.borrow_mut().push(format!("types:{database}"));
        let answer = self.types.borrow_mut().pop_front().unwrap_or(Ok(Vec::new()));
        futures::future::ready(answer).boxed_local()
    }

    fn import(
        &self,
        request: TableImportRequest,
        progress: mpsc::UnboundedSender<TableImportProgress>,
    ) -> LocalBoxFuture<'static, Result<TableImportSummary, String>> {
        self.calls.borrow_mut().push(format!("import:{}", request.table));
        self.imports.borrow_mut().push(request);
        match self.import_script.borrow_mut().pop_front() {
            Some(script) => {
                for event in script.events {
                    let _ = progress.unbounded_send(event);
                }
                // The sender drops with the future, as the app backend drops it with the run.
                let answer = script.result.into_future(Err("dropped".into()));
                async move {
                    let result = answer.await;
                    drop(progress);
                    result
                }
                .boxed_local()
            }
            None => futures::future::ready(Err("no scripted import".to_string())).boxed_local(),
        }
    }

    fn cancel(&self, import_id: String) -> LocalBoxFuture<'static, bool> {
        self.calls.borrow_mut().push(format!("cancel:{import_id}"));
        self.cancels.borrow_mut().push(import_id);
        futures::future::ready(true).boxed_local()
    }
}

fn conn() -> ConnectionConfig {
    conn_of("mysql")
}

fn conn_of(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "local", "db_type": db_type, "host": "db.example.com", "port": 1,
        "username": "u", "password": "",
    }))
    .expect("config")
}

fn prefill(table: Option<&str>) -> TableImportPrefill {
    TableImportPrefill {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: None,
        table: table.map(str::to_string),
    }
}

// ---------------------------------------------------------------------- the rig

struct Rig {
    cx: VisualTestContext,
    backend: Rc<FakeImportBackend>,
    dialog: Entity<TableImportDialog>,
}

fn rig(cx: &mut TestAppContext, table: Option<&str>) -> Rig {
    rig_setup(cx, prefill(table), conn(), |_| {})
}

/// A dialog over `prefill` and `config`; `setup` scripts the backend before the open watchers run.
fn rig_setup(
    cx: &mut TestAppContext,
    prefill: TableImportPrefill,
    config: ConnectionConfig,
    setup: impl FnOnce(&FakeImportBackend),
) -> Rig {
    let mut vcx = window(cx);
    vcx.update(|window, cx| {
        window.activate_window();
        let clock: std::sync::Arc<dyn crate::query::guards::Clock> =
            std::sync::Arc::new(std::sync::Arc::new(crate::query::guards::tests::ManualClock::default()));
        cx.set_global(crate::query::guards::ReadOnlyUnlocks::new(clock, None));
        cx.set_global(crate::settings::editor::EditorSettingsView::defaults());
    });
    let backend = Rc::new(FakeImportBackend::default());
    setup(&backend);
    let shared: Rc<dyn TableImportBackend> = backend.clone();
    let dialog =
        vcx.update(|window, cx| cx.new(|cx| TableImportDialog::new(prefill, Some(config), shared, window, cx)));
    vcx.run_until_parked();
    Rig { cx: vcx, backend, dialog }
}

impl Rig {
    fn read<R>(&mut self, f: impl FnOnce(&TableImportDialog, &App) -> R) -> R {
        let dialog = self.dialog.clone();
        self.cx.update(|_, cx| f(dialog.read(cx), cx))
    }

    fn act(&mut self, f: impl FnOnce(&mut TableImportDialog, &mut gpui_kit::Window, &mut Context<TableImportDialog>)) {
        let dialog = self.dialog.clone();
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| f(dialog, window, cx)));
        self.cx.run_until_parked();
    }

    fn select(&mut self, paths: &[&str]) {
        let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
        self.act(|dialog, window, cx| dialog.select_files(paths, window, cx));
    }

    fn advance(&mut self, millis: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(millis));
        self.cx.run_until_parked();
    }

    fn set_mode(&mut self, mode: TargetMode) {
        self.act(|dialog, _, cx| dialog.set_target_mode(mode, cx));
    }

    fn pick_table(&mut self, table: &str) {
        let table = table.to_string();
        self.act(|dialog, _, cx| dialog.select_existing_table(&table, cx));
    }

    fn step(&mut self) -> WizardStep {
        self.read(|dialog, _| dialog.wizard().step)
    }
}

// ---------------------------------------------------------------------- opening

#[gpui_kit::test]
fn opens_on_source_step_with_create_mode_without_prefill_table(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert_eq!(wizard.step, WizardStep::Source);
        assert_eq!(wizard.target_mode, TargetMode::Create);
        assert!(!wizard.has_existing_target(), "no table and nothing loaded: the existing card is disabled");
        assert!(wizard.selected_source.is_none());
    });
    assert_eq!(rig.backend.count("columns:"), 0, "a create target loads no columns");
    assert_eq!(rig.backend.count("types:"), 1, "a create target lists the server's types (TID:1056)");
}

#[gpui_kit::test]
fn prefilled_table_opens_existing_mode(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert_eq!(wizard.target_mode, TargetMode::Existing);
        assert_eq!(wizard.selected_existing_table, "users");
        assert!(wizard.has_existing_target());
        assert_eq!(wizard.loaded_target_table_name, "users", "the open watcher loaded the columns");
    });
    assert_eq!(rig.backend.count("connect:c1"), 1);
    assert_eq!(rig.backend.count("columns:users"), 1);
    assert_eq!(rig.backend.count("types:"), 0, "an existing target lists no types");
}

// ---------------------------------------------------------------------- the source

#[gpui_kit::test]
fn select_one_file_moves_to_options_and_detects_format(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.select(&["/tmp/a.json"]);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert_eq!(wizard.step, WizardStep::Options);
        assert_eq!(wizard.source_format, TableImportSourceFormat::Json, "the JSON group shows");
        assert!(wizard.empty_string_as_null, "only Excel defaults empty string to NULL off");
        assert_eq!(wizard.selected_source.as_deref(), Some("/tmp/a.json"));
        assert_eq!(wizard.new_table_name, "a");
        assert!(wizard.preview.is_some(), "create mode previews the file while preparing the batch");
        assert!(!wizard.is_batch(), "one file is not a batch");
        assert_eq!(dialog.selected_source_name(), "a.json");
    });
    assert_eq!(rig.backend.count("preview:/tmp/a.json"), 1);
    assert_eq!(rig.backend.count("tables:"), 1, "entering the options step lists the existing tables");
}

#[gpui_kit::test]
fn create_mode_multiple_files_build_batch_tasks(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.backend.set_sheets("/tmp/c.xlsx", &["S1", "S2"]);
    rig.select(&["/tmp/a.csv", "/tmp/b.csv", "/tmp/c.xlsx"]);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        let names: Vec<&str> = wizard.batch_tasks.iter().map(|task| task.table_name.as_str()).collect();
        assert_eq!(names, vec!["a", "b", "c_S1", "c_S2"], "two csv and one xlsx with two sheets are four chips");
        assert_eq!(wizard.active_task_index, 0);
        assert_eq!(wizard.step, WizardStep::Options);
        assert!(wizard.is_batch());
        assert_eq!(wizard.selected_source.as_deref(), Some("/tmp/a.csv"), "the first task is active");
        assert!(!wizard.loading_preview);
    });
    assert_eq!(rig.backend.count("preview:"), 4, "one preview per source, one more for the second sheet");
    let requests = rig.backend.requests();
    assert_eq!(
        requests[3].parse_options.sheet_name.as_deref(),
        Some("S2"),
        "the first sheet is the one the first preview read (TID:644)"
    );
    assert!(requests[0].parse_options.sheet_name.is_none());
}

#[gpui_kit::test]
fn batch_preview_failure_clears_tasks_and_shows_error(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.backend.script_preview(Answer::Now(Ok(sample_preview("/tmp/a.csv", &["id"], Vec::new()))));
    rig.backend.script_preview(Answer::Now(Err("cannot read b.csv".to_string())));
    rig.select(&["/tmp/a.csv", "/tmp/b.csv"]);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert!(wizard.batch_tasks.is_empty(), "the tasks of the first file are dropped (TID:679)");
        assert_eq!(wizard.error_message, "cannot read b.csv");
        assert!(!wizard.loading_preview);
        assert_eq!(wizard.step, WizardStep::Source, "the wizard stays on the source step");
    });
}

#[gpui_kit::test]
fn single_file_in_existing_mode_assigns_the_source_without_a_preview(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.select(&["/tmp/a.tsv", "/tmp/ignored.csv"]);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert_eq!(wizard.step, WizardStep::Options);
        assert_eq!(wizard.selected_source.as_deref(), Some("/tmp/a.tsv"));
        assert_eq!(wizard.source_format, TableImportSourceFormat::Tsv);
        assert_eq!(wizard.delimiter, "\\t");
        assert!(wizard.preview.is_none());
    });
    assert_eq!(rig.backend.count("preview:"), 0, "assignSelectedSource loads nothing (TID:589)");
    assert_eq!(rig.backend.count("tables:"), 0, "a prefilled table needs no table list");
}

// ---------------------------------------------------------------------- the options

#[gpui_kit::test]
fn option_change_reloads_preview_after_debounce(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    assert_eq!(rig.backend.count("preview:"), 1);
    assert!(rig.read(|dialog, _| dialog.wizard().preview.is_some()));
    rig.act(|dialog, _, cx| dialog.set_trim_values(true, cx));
    rig.advance(249);
    assert_eq!(rig.backend.count("preview:"), 1, "no reload before 250 ms");
    rig.advance(1);
    assert_eq!(rig.backend.count("preview:"), 2, "one reload at 250 ms");
    assert_eq!(rig.backend.requests()[1].parse_options.trim_values, Some(true));
}

/// M5: a batch re-previews every source when a parse option changes, so the run parses what was shown.
#[gpui_kit::test]
fn batch_option_change_reloads_task_previews(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.select(&["/tmp/a.csv", "/tmp/b.csv"]);
    assert_eq!(rig.backend.count("preview:"), 2);
    rig.act(|dialog, _, cx| dialog.set_title_row(2, cx));
    rig.advance(249);
    assert_eq!(rig.backend.count("preview:"), 2, "no reload before 250 ms");
    rig.advance(1);
    assert_eq!(rig.backend.count("preview:"), 4, "both sources reload");
    let requests = rig.backend.requests();
    assert!(requests[2..].iter().all(|request| request.parse_options.title_row == Some(2)));
    assert_eq!(requests[2].file_path, "/tmp/a.csv");
    assert_eq!(requests[3].file_path, "/tmp/b.csv");
    assert_eq!(rig.read(|dialog, _| dialog.wizard().batch_tasks.len()), 2, "the chips stay");
}

#[gpui_kit::test]
fn changes_inside_the_debounce_window_reload_once(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    rig.act(|dialog, _, cx| dialog.set_trim_values(true, cx));
    rig.advance(200);
    rig.act(|dialog, _, cx| dialog.set_title_row(0, cx));
    rig.advance(200);
    assert_eq!(rig.backend.count("preview:"), 1, "the second change restarted the timer");
    rig.advance(50);
    assert_eq!(rig.backend.count("preview:"), 2);
}

#[gpui_kit::test]
fn encoding_change_drops_older_preview(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.select(&["/tmp/a.csv"]);
    let (send_a, receive_a) = oneshot::channel();
    let (send_b, receive_b) = oneshot::channel();
    rig.backend.script_preview(Answer::Later(receive_a));
    rig.backend.script_preview(Answer::Later(receive_b));
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    assert!(rig.read(|dialog, _| dialog.wizard().loading_preview), "preview A is held");
    rig.act(|dialog, _, cx| dialog.set_text_encoding(TableImportTextEncoding::Gbk, cx));
    rig.advance(250);
    assert_eq!(rig.backend.count("preview:"), 2, "the encoding change loads preview B after the debounce");
    assert_eq!(rig.backend.requests()[1].parse_options.encoding, Some(TableImportTextEncoding::Gbk));
    let _ = send_b.send(Ok(sample_preview("/tmp/a.csv", &["b"], Vec::new())));
    rig.cx.run_until_parked();
    let _ = send_a.send(Ok(sample_preview("/tmp/a.csv", &["a"], Vec::new())));
    rig.cx.run_until_parked();
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert_eq!(
            wizard.preview.as_ref().map(|p| p.columns.clone()),
            Some(vec!["b".to_string()]),
            "A finished last and was dropped"
        );
        assert!(!wizard.loading_preview);
    });
}

#[gpui_kit::test]
fn excel_preview_selects_first_sheet(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.backend.set_sheets("/tmp/book.xlsx", &["Sheet1", "Sheet2"]);
    rig.select(&["/tmp/book.xlsx"]);
    assert_eq!(rig.read(|dialog, _| dialog.wizard().source_format), TableImportSourceFormat::Excel);
    assert_eq!(rig.read(|dialog, _| dialog.wizard().selected_sheet.clone()), "");
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    assert_eq!(rig.read(|dialog, _| dialog.wizard().selected_sheet.clone()), "Sheet1", "TID:573-575");
    rig.advance(300);
    assert_eq!(rig.backend.count("preview:"), 1, "choosing the first sheet itself reloads nothing");
}

// ---------------------------------------------------------------------- next

#[gpui_kit::test]
fn next_on_options_loads_preview_first(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.select(&["/tmp/a.csv"]);
    assert_eq!(rig.step(), WizardStep::Options);
    assert!(rig.read(|dialog, _| dialog.wizard().preview.is_none()));
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    assert_eq!(rig.backend.count("preview:"), 1);
    assert_eq!(rig.step(), WizardStep::Mapping, "the step advanced once the preview was there");
}

#[gpui_kit::test]
fn failed_preview_keeps_the_options_step(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.select(&["/tmp/a.csv"]);
    rig.backend.script_preview(Answer::Now(Err("bad file".to_string())));
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    assert_eq!(rig.step(), WizardStep::Options);
    assert_eq!(rig.read(|dialog, _| dialog.wizard().error_message.clone()), "bad file");
}

#[gpui_kit::test]
fn next_disabled_while_loading_preview(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    assert!(rig.read(|dialog, _| dialog.next_enabled()), "a preview, a table name and the columns: Next is on");
    let (send, receive) = oneshot::channel();
    rig.backend.script_preview(Answer::Later(receive));
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    assert!(rig.read(|dialog, _| dialog.wizard().can_go_next()), "the model alone would allow it");
    assert!(!rig.read(|dialog, _| dialog.next_enabled()), "TID:1612: `|| loadingPreview` disables it");
    let _ = send.send(Ok(sample_preview("/tmp/a.csv", &["id"], Vec::new())));
    rig.cx.run_until_parked();
    assert!(rig.read(|dialog, _| dialog.next_enabled()));
}

#[gpui_kit::test]
fn stepper_click_only_on_openable_steps(cx: &mut TestAppContext) {
    let mut rig = rig(cx, Some("users"));
    assert_eq!(rig.read(|dialog, _| dialog.openable_steps()), [true, false, false, false, false]);
    rig.act(|dialog, _, cx| dialog.open_step(WizardStep::Mapping, cx));
    assert_eq!(rig.step(), WizardStep::Source, "no file: nothing past Source opens");
    rig.select(&["/tmp/a.csv"]);
    assert_eq!(
        rig.read(|dialog, _| dialog.openable_steps()),
        [true, true, false, false, false],
        "a file opens Options"
    );
    rig.act(|dialog, _, cx| dialog.open_step(WizardStep::Mapping, cx));
    assert_eq!(rig.step(), WizardStep::Options, "Mapping needs a preview");
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    assert_eq!(
        rig.read(|dialog, _| dialog.openable_steps()),
        [true, true, true, false, false],
        "Review also needs a valid mapping"
    );
    rig.act(|dialog, _, cx| dialog.open_step(WizardStep::Execution, cx));
    assert_eq!(rig.step(), WizardStep::Options, "the run step is never clickable");
    rig.act(|dialog, _, cx| dialog.open_step(WizardStep::Source, cx));
    assert_eq!(rig.step(), WizardStep::Source);
}

#[gpui_kit::test]
fn close_request_ignored_while_an_import_runs(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let events: Rc<RefCell<Vec<TableImportEvent>>> = Rc::default();
    let sink = events.clone();
    let dialog = rig.dialog.clone();
    rig.cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &TableImportEvent, _| sink.borrow_mut().push(event.clone())).detach();
    });
    rig.act(|dialog, _, cx| dialog.request_close(cx));
    assert_eq!(*events.borrow(), vec![TableImportEvent::Close]);
    rig.act(|dialog, _, cx| {
        dialog.run.running = true;
        dialog.request_close(cx);
    });
    assert_eq!(events.borrow().len(), 1, "R3: a running import ignores Esc, X and Cancel");
}

#[test]
fn select_keys_round_trip() {
    for (format, _, _) in FORMAT_OPTIONS {
        assert_eq!(parse_format(format_key(format)), Some(format));
    }
    for (encoding, _) in ENCODING_OPTIONS {
        assert_eq!(parse_encoding(encoding_key(encoding)), Some(encoding));
    }
    for (shape, _) in JSON_SHAPES {
        assert_eq!(parse_shape(shape_key(shape)), Some(shape));
    }
    assert_eq!(parse_format("nope"), None);
}

// ---------------------------------------------------------------------- the target step

fn column(name: &str) -> dbx_core::db::ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": "TEXT", "is_nullable": true, "column_default": null,
        "is_primary_key": false, "extra": null, "comment": null,
        "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null
    }))
    .expect("column")
}

fn columns(names: &[&str]) -> Vec<dbx_core::db::ColumnInfo> {
    names.iter().map(|name| column(name)).collect()
}

fn sqlite_prefill(table: Option<&str>) -> TableImportPrefill {
    TableImportPrefill {
        connection_id: "c1".into(),
        database: "main".into(),
        schema: Some("main".into()),
        table: table.map(str::to_string),
    }
}

fn mapped_targets(dialog: &TableImportDialog) -> Vec<String> {
    dialog.wizard().mapped_columns().into_iter().map(|mapping| mapping.target_column).collect()
}

/// `TIE:260-280`: a database-level import lists the tables, the user picks one, its columns map.
#[gpui_kit::test]
fn database_level_import_chooses_existing_table_and_loads_columns(cx: &mut TestAppContext) {
    let mut rig = rig_setup(cx, sqlite_prefill(None), conn_of("sqlite"), |backend| {
        backend.script_tables(Ok(vec!["existing_target".into(), "archived_target".into()]));
        backend.script_columns("existing_target", Answer::Now(Ok(columns(&["id", "name"]))));
    });
    rig.select(&["/tmp/a.csv"]);
    assert!(rig.backend.has_call("tables:main.main"), "the options step lists the tables of schema main");
    rig.set_mode(TargetMode::Existing);
    assert!(rig.read(|dialog, _| dialog.wizard().has_existing_target()), "the card is offered once tables exist");
    assert!(!rig.read(|dialog, _| dialog.next_enabled()), "no table chosen yet");
    rig.pick_table("existing_target");
    assert!(rig.backend.has_call("columns:existing_target"));
    rig.read(|dialog, _| {
        assert!(dialog.next_enabled());
        assert_eq!(mapped_targets(dialog), vec!["id", "name"]);
        assert_eq!(dialog.wizard().mapping_options(), vec!["__skip__", "id", "name"]);
    });
}

/// Review Focus 1, `TIE:283-315`: only the table last chosen counts.
#[gpui_kit::test]
fn existing_table_switch_waits_for_its_own_columns(cx: &mut TestAppContext) {
    let (send_existing, receive_existing) = oneshot::channel();
    let (send_archived, receive_archived) = oneshot::channel();
    let mut rig = rig_setup(cx, sqlite_prefill(None), conn_of("sqlite"), |backend| {
        backend.script_tables(Ok(vec!["existing_target".into(), "archived_target".into()]));
        backend.script_columns("existing_target", Answer::Later(receive_existing));
        backend.script_columns("archived_target", Answer::Later(receive_archived));
    });
    rig.select(&["/tmp/a.csv"]);
    rig.set_mode(TargetMode::Existing);
    rig.pick_table("existing_target");
    assert!(rig.backend.has_call("columns:existing_target"));
    assert!(!rig.read(|dialog, _| dialog.next_enabled()), "the columns are still loading");
    rig.pick_table("archived_target");
    assert!(rig.backend.has_call("columns:archived_target"));
    let _ = send_archived.send(Ok(columns(&["name"])));
    rig.cx.run_until_parked();
    assert!(rig.read(|dialog, _| dialog.next_enabled()), "the table now chosen answered");
    let _ = send_existing.send(Ok(columns(&["id"])));
    rig.cx.run_until_parked();
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert_eq!(wizard.loaded_target_table_name, "archived_target", "the older answer was ignored");
        assert_eq!(wizard.mapping_options(), vec!["__skip__", "name"], "no id option");
        assert_eq!(mapped_targets(dialog), vec!["name"], "id stays skipped");
        assert!(dialog.next_enabled());
    });
}

/// `TIE:317-330`: a failed column load keeps Next and the mapping step off; Retry loads again.
#[gpui_kit::test]
fn failed_columns_keep_next_and_mapping_disabled(cx: &mut TestAppContext) {
    let mut rig = rig_setup(cx, sqlite_prefill(Some("existing_target")), conn_of("sqlite"), |backend| {
        backend.script_columns("existing_target", Answer::Now(Err("first failure".into())));
        backend.script_columns("existing_target", Answer::Now(Err("metadata unavailable".into())));
        backend.script_columns("existing_target", Answer::Now(Ok(columns(&["id"]))));
    });
    // The preview load clears the banner (TID:564), so the failure under test comes from the Retry.
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    rig.act(|dialog, _, cx| dialog.retry_target_columns(cx));
    assert_eq!(rig.backend.count("columns:existing_target"), 2);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert_eq!(wizard.error_message, "metadata unavailable", "the banner text");
        assert!(
            wizard.target_mode == TargetMode::Existing
                && !wizard.loading_target
                && !wizard.existing_target_metadata_ready(),
            "TID:1575: Retry is shown"
        );
        assert!(wizard.preview.is_some());
        assert!(!dialog.next_enabled());
        assert_eq!(dialog.openable_steps(), [true, true, false, false, false], "Mapping stays closed");
    });
    rig.act(|dialog, _, cx| dialog.retry_target_columns(cx));
    assert_eq!(rig.backend.count("columns:existing_target"), 3, "Retry calls columns again");
    rig.read(|dialog, _| {
        assert!(dialog.wizard().error_message.is_empty(), "the load clears the banner");
        assert!(dialog.wizard().existing_target_metadata_ready());
        assert!(dialog.next_enabled());
    });
}

/// Review Focus 1: 15 s without an answer shows the timeout text; a late answer changes nothing.
#[gpui_kit::test]
fn columns_timeout_shows_message_and_keeps_next_disabled(cx: &mut TestAppContext) {
    let (send, receive) = oneshot::channel();
    let mut rig = rig_setup(cx, sqlite_prefill(Some("existing_target")), conn_of("sqlite"), |backend| {
        backend.script_columns("existing_target", Answer::Later(receive));
    });
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.load_preview(cx));
    assert!(rig.read(|dialog, _| dialog.wizard().loading_target), "the answer is held");
    rig.advance(14_999);
    assert!(rig.read(|dialog, _| dialog.wizard().loading_target), "no timeout before 15 s");
    rig.advance(1);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert!(wizard.columns_timeout, "the banner shows tableImport.targetColumnsTimeout");
        assert!(wizard.error_message.is_empty());
        assert!(!wizard.loading_target);
        assert!(!dialog.next_enabled());
    });
    let _ = send.send(Ok(columns(&["id"])));
    rig.cx.run_until_parked();
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert!(wizard.target_columns.is_empty(), "the late answer is ignored");
        assert!(!wizard.existing_target_metadata_ready());
        assert!(!dialog.next_enabled());
    });
}

/// `TIE:332-340`: a Postgres database-level import lists with an empty schema.
#[gpui_kit::test]
fn postgres_database_level_lists_with_empty_schema(cx: &mut TestAppContext) {
    let prefill =
        TableImportPrefill { connection_id: "c1".into(), database: "dbx_test".into(), schema: None, table: None };
    let mut rig = rig_setup(cx, prefill, conn_of("postgres"), |_| {});
    rig.select(&["/tmp/a.csv"]);
    assert!(rig.backend.has_call("tables:dbx_test."), "schema is the empty string");
    assert_eq!(rig.backend.count("tables:"), 1);
}

/// `TIE:342-348`: a table-level import loads the columns and never lists tables.
#[gpui_kit::test]
fn prefilled_table_loads_columns_without_listing(cx: &mut TestAppContext) {
    let mut rig = rig_setup(cx, sqlite_prefill(Some("existing_target")), conn_of("sqlite"), |_| {});
    assert!(rig.backend.has_call("columns:existing_target"));
    rig.select(&["/tmp/a.csv"]);
    assert_eq!(rig.backend.count("tables:"), 0);
    assert_eq!(rig.backend.count("columns:"), 1);
}

#[gpui_kit::test]
fn create_mode_loads_data_types_once_and_merges_static_list(cx: &mut TestAppContext) {
    let mut rig = rig_setup(cx, sqlite_prefill(None), conn_of("sqlite"), |backend| {
        backend.script_types(Ok(vec!["Custom".into(), "INTEGER".into(), " Text ".into(), "".into()]));
    });
    assert_eq!(rig.backend.count("types:"), 1, "loaded once at open");
    rig.select(&["/tmp/a.csv"]);
    assert_eq!(rig.backend.count("types:"), 1, "choosing a file does not reload them");
    rig.read(|dialog, _| {
        let options = dialog.data_type_options();
        assert_eq!(options[..3], ["Custom", "INTEGER", "Text"], "the server's list comes first, trimmed");
        let count = |name: &str| options.iter().filter(|option| option.to_lowercase() == name).count();
        assert_eq!((count("integer"), count("text")), (1, 1), "the static list adds no case-insensitive duplicate");
        for fixed in ["real", "blob", "numeric"] {
            assert!(options.iter().any(|option| option == fixed), "{fixed} follows from the static list");
        }
    });
}

#[gpui_kit::test]
fn data_type_load_failure_leaves_the_static_list(cx: &mut TestAppContext) {
    let mut rig = rig_setup(cx, sqlite_prefill(None), conn_of("sqlite"), |backend| {
        backend.script_types(Err("no types".into()));
    });
    rig.read(|dialog, _| {
        assert!(dialog.wizard().dynamic_data_type_options.is_empty(), "TID:494: an error gives []");
        assert!(!dialog.wizard().loading_data_type_options);
        assert_eq!(dialog.data_type_options(), vec!["integer", "real", "text", "blob", "numeric"]);
        assert!(dialog.wizard().error_message.is_empty(), "the failure shows no banner");
    });
}

#[gpui_kit::test]
fn switching_to_existing_clears_types_and_loads_columns(cx: &mut TestAppContext) {
    let mut rig = rig_setup(cx, sqlite_prefill(Some("users")), conn_of("sqlite"), |backend| {
        backend.script_types(Ok(vec!["Custom".into()]));
    });
    assert_eq!(rig.backend.count("types:"), 0, "an existing target lists no types");
    rig.set_mode(TargetMode::Create);
    assert_eq!(rig.backend.count("types:"), 1);
    rig.act(|dialog, _, _| {
        dialog.wizard.column_data_types.insert("id".into(), "Custom".into());
    });
    assert_eq!(rig.read(|dialog, _| dialog.wizard().dynamic_data_type_options.clone()), vec!["Custom"]);
    rig.set_mode(TargetMode::Existing);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert!(wizard.dynamic_data_type_options.is_empty());
        assert!(wizard.column_data_types.is_empty());
        assert_eq!(wizard.loaded_target_table_name, "users");
    });
    assert_eq!(rig.backend.count("columns:users"), 2, "the open load, then the switch");
    assert_eq!(rig.backend.count("types:"), 1);
}

#[gpui_kit::test]
fn switching_to_create_resets_mode_to_append(cx: &mut TestAppContext) {
    let mut rig = rig_setup(cx, sqlite_prefill(Some("users")), conn_of("sqlite"), |backend| {
        backend.script_columns("users", Answer::Now(Ok(columns(&["id"]))));
    });
    rig.act(|dialog, _, _| dialog.wizard.import_mode = dbx_core::table_import::TableImportMode::Truncate);
    assert_eq!(rig.read(|dialog, _| dialog.wizard().loaded_target_table_name.clone()), "users");
    rig.set_mode(TargetMode::Create);
    rig.read(|dialog, _| {
        let wizard = dialog.wizard();
        assert!(matches!(wizard.import_mode, dbx_core::table_import::TableImportMode::Append));
        assert!(wizard.target_columns.is_empty());
        assert!(wizard.loaded_target_table_name.is_empty());
        assert!(!wizard.loading_target);
    });
}

#[gpui_kit::test]
fn existing_card_disabled_without_tables(cx: &mut TestAppContext) {
    let mut rig = rig_setup(cx, sqlite_prefill(None), conn_of("sqlite"), |_| {});
    assert!(!rig.read(|dialog, _| dialog.wizard().has_existing_target()), "nothing listed yet");
    rig.select(&["/tmp/a.csv"]);
    assert_eq!(rig.backend.count("tables:"), 1);
    assert!(!rig.read(|dialog, _| dialog.wizard().has_existing_target()), "an empty list keeps the card off");
    assert_eq!(rig.read(|dialog, _| dialog.wizard().target_mode), TargetMode::Create);
}

#[path = "run_tests.rs"]
mod run;
