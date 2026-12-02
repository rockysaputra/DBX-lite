//! The import run, the review step's rules and the gate (P3.9 Task 4), over the scripted
//! `FakeImportBackend` of `dialog_tests.rs`. The dialog is not drawn: the tests drive its methods.

use dbx_app::table_import::{TableImportPhase, TableImportStatus};
use dbx_core::table_import::TableImportMode;

use super::*;
use crate::connection_dialog::modal_queue::active_view;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::widgets::danger_confirm::DangerConfirmDialog;

fn progress(status: TableImportStatus, phase: TableImportPhase, rows: usize, total: usize) -> TableImportProgress {
    TableImportProgress {
        import_id: "i".into(),
        status,
        phase,
        rows_imported: rows,
        total_rows: total,
        total_rows_exact: true,
        bytes_read: 0,
        total_bytes: 0,
        elapsed_ms: 5,
        error: None,
    }
}

fn summary(rows: usize) -> TableImportSummary {
    TableImportSummary { import_id: "i".into(), rows_imported: rows, total_rows: rows, elapsed_ms: 12 }
}

/// Opens a create-mode dialog on one file and goes Options, Mapping, Review.
fn to_review(rig: &mut Rig) {
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    assert_eq!(rig.step(), WizardStep::Review);
}

/// Two files in create mode (a batch of two), at Review.
fn batch_to_review(rig: &mut Rig) {
    rig.select(&["/tmp/a.csv", "/tmp/b.csv"]);
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    assert_eq!(rig.step(), WizardStep::Review);
}

impl Rig {
    fn start(&mut self) {
        self.act(|dialog, window, cx| dialog.start(window, cx));
    }

    fn events(&mut self) -> Rc<RefCell<Vec<TableImportEvent>>> {
        let events: Rc<RefCell<Vec<TableImportEvent>>> = Rc::default();
        let sink = events.clone();
        let dialog = self.dialog.clone();
        self.cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &TableImportEvent, _| sink.borrow_mut().push(event.clone())).detach();
        });
        events
    }

    fn run_state(&mut self) -> ImportRun {
        self.read(|dialog, _| dialog.run().clone())
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| crate::workspace::title_bar::Toast::message(cx)).map(|message| message.to_string())
    }

    fn prompt_title(&mut self) -> Option<String> {
        let prompt = self.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx))?;
        Some(self.cx.update(|_, cx| prompt.read(cx).title_text(cx).to_string()))
    }
}

// ---------------------------------------------------------------------- review

#[gpui_kit::test]
fn truncate_mode_only_offered_for_existing_target(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    to_review(&mut rig);
    rig.act(|dialog, _, _| dialog.wizard.set_import_mode(true));
    assert!(!rig.read(|dialog, _| dialog.wizard().is_truncate()), "a create target stays append");

    let mut existing = rig_setup(cx, prefill(Some("users")), conn(), |backend| {
        backend.script_columns("users", Answer::Now(Ok(vec![column("id"), column("name")])));
    });
    existing.select(&["/tmp/a.csv"]);
    existing.act(|dialog, _, _| dialog.wizard.set_import_mode(true));
    assert!(existing.read(|dialog, _| dialog.wizard().is_truncate()));
}

#[gpui_kit::test]
fn create_columns_table_lists_mapped_types(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    to_review(&mut rig);
    rig.read(|dialog, _| {
        let columns = dialog.wizard().mapped_columns();
        assert_eq!(columns.iter().map(|c| c.source_column.as_str()).collect::<Vec<_>>(), ["id", "name"]);
        assert!(columns.iter().all(|c| c.target_data_type.as_deref().is_some_and(|t| !t.is_empty())), "{columns:?}");
    });
}

#[gpui_kit::test]
fn batch_size_below_one_sends_500(cx: &mut TestAppContext) {
    for text in ["0", "", "abc"] {
        let mut rig = rig(cx, None);
        rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
        to_review(&mut rig);
        rig.act(|dialog, _, _| dialog.wizard.set_batch_size_text(text));
        rig.start();
        assert_eq!(rig.backend.imports()[0].batch_size, 500, "{text:?}");
    }
    let mut rig = rig(cx, None);
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    to_review(&mut rig);
    rig.act(|dialog, _, _| dialog.wizard.set_batch_size_text("25"));
    rig.start();
    assert_eq!(rig.backend.imports()[0].batch_size, 25);
}

// ---------------------------------------------------------------------- the gate

#[gpui_kit::test]
fn read_only_refused_unlock_never_imports(cx: &mut TestAppContext) {
    let mut config = conn();
    config.read_only = true;
    let mut rig = rig_setup(cx, prefill(None), config, |_| {});
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    to_review(&mut rig);
    rig.start();
    assert_eq!(rig.prompt_title().as_deref(), Some("Unlock writes"), "the unlock prompt asks");
    assert!(!rig.read(|dialog, _| dialog.can_close()), "the dialog stays open under the prompt");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(rig.prompt_title().is_none());
    assert_eq!(rig.backend.count("import:"), 0, "a refused unlock calls no backend import");
    assert_eq!(rig.step(), WizardStep::Review, "the step stays Review");
    assert!(!rig.run_state().running);
    assert!(rig.read(|dialog, _| dialog.can_close()), "the lock is released");
}

/// Q3: Vue asks for the unlock only; a production connection imports with no prompt.
#[gpui_kit::test]
fn production_connection_imports_without_prompt(cx: &mut TestAppContext) {
    let mut config = conn();
    config.is_production = true;
    let mut rig = rig_setup(cx, prefill(None), config, |_| {});
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    to_review(&mut rig);
    rig.start();
    assert!(rig.prompt_title().is_none());
    assert_eq!(rig.backend.count("import:"), 1);
}

// ---------------------------------------------------------------------- the single run

#[gpui_kit::test]
fn create_mode_request_is_append_with_create_table(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.cx.update(|_, cx| {
        cx.set_global(EditorSettingsView::from_stored(
            Some(&json!({ "globalDateTimeImportFormat": "yyyy-MM-dd" })),
            Platform::current(),
        ));
    });
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    to_review(&mut rig);
    rig.start();
    let request = rig.backend.imports().remove(0);
    assert!(matches!(request.mode, TableImportMode::Append));
    assert!(request.create_table);
    assert_eq!(request.batch_size, 500);
    assert_eq!(request.date_time_format.as_deref(), Some("yyyy-MM-dd"));
    assert_eq!(request.table, "a");
    assert!(!request.retain_source, "a single import releases its source");
}

#[gpui_kit::test]
fn request_carries_prepared_source_of_the_shown_preview(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    to_review(&mut rig);
    rig.start();
    let request = rig.backend.imports().remove(0);
    let prepared = request.prepared_source.expect("a prepared source");
    assert_eq!(prepared.fingerprint, "fp");
    assert_eq!(prepared.columns, ["id", "name"]);
    assert_eq!(prepared.rows.len(), 1);
    assert_eq!(request.file_path, "/tmp/a.csv");
}

/// Review Focus 3: a preview that reloaded after the batch task was made is the one executed, with the
/// encoding it detected, not the task's first preview.
#[gpui_kit::test]
fn request_follows_the_reloaded_preview_not_the_first_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(2))));
    to_review(&mut rig);
    let mut second = sample_preview("/tmp/a.csv", &["id", "name"], Vec::new());
    second.source_fingerprint = "fp2".into();
    second.rows = vec![vec![json!(7), json!("x")], vec![json!(8), json!("y")]];
    second.total_rows = 2;
    second.effective_encoding = Some(dbx_core::table_import::TableImportTextEncoding::Gbk);
    rig.backend.script_preview(Answer::Now(Ok(second)));
    rig.act(|dialog, _, cx| dialog.set_trim_values(true, cx));
    rig.advance(250);
    assert_eq!(
        rig.read(|dialog, _| dialog.wizard().preview.as_ref().map(|p| p.source_fingerprint.clone())).as_deref(),
        Some("fp2")
    );
    rig.start();
    let request = rig.backend.imports().remove(0);
    let prepared = request.prepared_source.expect("a prepared source");
    assert_eq!(prepared.fingerprint, "fp2");
    assert_eq!(prepared.rows.len(), 2);
    assert_eq!(request.parse_options.encoding, Some(dbx_core::table_import::TableImportTextEncoding::Gbk));
}

#[gpui_kit::test]
fn progress_events_drive_bar_and_label(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let (send, receive) = oneshot::channel();
    rig.backend.script_import(
        vec![progress(TableImportStatus::Running, TableImportPhase::Writing, 5, 10)],
        Answer::Later(receive),
    );
    to_review(&mut rig);
    rig.start();
    assert_eq!(rig.step(), WizardStep::Execution);
    let run = rig.run_state();
    assert!(run.running);
    assert_eq!(run.progress.as_ref().map(|p| p.rows_imported), Some(5));
    assert!(run.percent() >= 10, "the bar follows the rows: {}", run.percent());
    assert_eq!(run.progress_label_key(), "tableImport.phase_writing");
    assert!(!rig.read(|dialog, _| dialog.can_close()), "R3: closing is locked while running");
    let _ = send.send(Ok(summary(10)));
    rig.cx.run_until_parked();
    let run = rig.run_state();
    assert!(!run.running && run.is_terminal());
    assert_eq!(run.percent(), 100);
    assert_eq!(run.progress_label_key(), "tableImport.status_done");
    assert!(rig.read(|dialog, _| dialog.can_close()));
}

#[gpui_kit::test]
fn elapsed_ticks_every_100_ms_while_running(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let (send, receive) = oneshot::channel();
    rig.backend.script_import(vec![], Answer::Later(receive));
    to_review(&mut rig);
    rig.start();
    let before = rig.run_state().live_elapsed_ms;
    rig.advance(350);
    let during = rig.run_state().live_elapsed_ms;
    assert!(during >= before + 300, "R12: {before} -> {during}");
    let _ = send.send(Ok(summary(1)));
    rig.cx.run_until_parked();
    let after = rig.run_state().live_elapsed_ms;
    rig.advance(500);
    assert_eq!(rig.run_state().live_elapsed_ms, after, "the clock stops with the run");
}

#[gpui_kit::test]
fn done_toasts_and_emits_imported_once(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let events = rig.events();
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(3))));
    to_review(&mut rig);
    rig.start();
    assert_eq!(rig.toast().as_deref(), Some("Imported 3 rows"));
    assert_eq!(
        *events.borrow(),
        vec![TableImportEvent::Imported {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            tables: vec!["a".into()],
            created: true,
        }]
    );
}

#[gpui_kit::test]
fn error_shows_message_and_keeps_execution_step(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let events = rig.events();
    rig.backend.script_import(vec![], Answer::Now(Err("boom".into())));
    to_review(&mut rig);
    rig.start();
    assert_eq!(rig.step(), WizardStep::Execution);
    let run = rig.run_state();
    assert_eq!(run.error, "boom");
    assert_eq!(run.progress.as_ref().and_then(|p| p.status), Some(TableImportStatus::Error));
    assert!(!run.running);
    assert!(events.borrow().is_empty(), "a failed import refreshes nothing");
    assert!(rig.toast().is_none());
}

#[gpui_kit::test]
fn cancel_sends_backend_cancel_and_shows_cancelling(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let (send, receive) = oneshot::channel();
    rig.backend.script_import(vec![], Answer::Later(receive));
    to_review(&mut rig);
    rig.start();
    rig.act(|dialog, _, cx| dialog.cancel(cx));
    let run = rig.run_state();
    assert!(run.cancelling);
    assert_eq!(*rig.backend.cancels.borrow(), vec![run.import_id.clone()]);
    rig.act(|dialog, _, cx| dialog.cancel(cx));
    assert_eq!(rig.backend.cancels.borrow().len(), 1, "asking again does nothing");
    let _ = send.send(Err("cancelled".into()));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn cancelled_terminal_shows_cancelled_status(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.backend.script_import(
        vec![progress(TableImportStatus::Cancelled, TableImportPhase::Writing, 3, 10)],
        Answer::Now(Err("Import cancelled".into())),
    );
    to_review(&mut rig);
    rig.start();
    let run = rig.run_state();
    assert_eq!(run.progress.as_ref().and_then(|p| p.status), Some(TableImportStatus::Cancelled));
    assert_eq!(run.progress_label_key(), "tableImport.status_cancelled");
    // A cancel after the end does not flip the finished run.
    rig.act(|dialog, _, cx| dialog.cancel(cx));
    assert!(!rig.run_state().cancelling);
    assert!(rig.backend.cancels.borrow().is_empty());
}

#[gpui_kit::test]
fn esc_ignored_while_running(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let events = rig.events();
    let (send, receive) = oneshot::channel();
    rig.backend.script_import(vec![], Answer::Later(receive));
    to_review(&mut rig);
    rig.start();
    assert!(
        !rig.read(|dialog, _| dialog.can_close()),
        "the workspace's dialog builder reads this for Esc and the backdrop"
    );
    rig.act(|dialog, _, cx| dialog.request_close(cx));
    assert!(events.borrow().is_empty(), "R3: Cancel, X and Esc are ignored");
    let _ = send.send(Ok(summary(1)));
    rig.cx.run_until_parked();
}

// ---------------------------------------------------------------------- the batch

/// M3: a cancel that lands as a file finishes must not let the rest of the batch run.
#[gpui_kit::test]
fn batch_cancel_between_files_stops_the_batch(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let (first_send, first) = oneshot::channel();
    rig.backend.script_import(vec![], Answer::Later(first));
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    batch_to_review(&mut rig);
    rig.start();
    rig.act(|dialog, _, cx| dialog.cancel(cx));
    assert!(rig.run_state().cancelling);
    // The backend finished the file before it saw the cancel.
    let _ = first_send.send(Ok(summary(1)));
    rig.cx.run_until_parked();
    assert_eq!(rig.backend.count("import:"), 1, "the second file never starts");
    rig.read(|dialog, _| {
        let tasks = &dialog.wizard().batch_tasks;
        assert_eq!(tasks[0].status, BatchTaskStatus::Done);
        assert_eq!(tasks[1].status, BatchTaskStatus::Cancelled);
        assert_eq!(dialog.run().progress.as_ref().and_then(|p| p.status), Some(TableImportStatus::Cancelled));
        assert!(!dialog.run().running && !dialog.run().cancelling);
        assert!(dialog.can_close());
    });
}

/// M4: the unlock gate asks about the connection as it is at Start, not as it was when the dialog opened.
#[gpui_kit::test]
fn gate_uses_the_config_at_start(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    to_review(&mut rig);
    let mut read_only = conn();
    read_only.read_only = true;
    rig.act(|dialog, _, _| dialog.set_config_lookup(Rc::new(move |_| Some(read_only.clone()))));
    rig.start();
    assert_eq!(rig.prompt_title().as_deref(), Some("Unlock writes"), "the lookup's read-only config asks");
    assert_eq!(rig.backend.count("import:"), 0);
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
}

/// M10: an unready request after the gate releases the lock and redraws.
#[gpui_kit::test]
fn start_with_unready_request_releases_the_lock(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    to_review(&mut rig);
    let notified = Rc::new(RefCell::new(0usize));
    let counter = notified.clone();
    let dialog = rig.dialog.clone();
    rig.cx.update(|_, cx| {
        cx.observe(&dialog, move |_, _| *counter.borrow_mut() += 1).detach();
    });
    // The preview goes away between the click and the gate's answer.
    rig.act(|dialog, window, cx| {
        dialog.start(window, cx);
        dialog.wizard.preview = None;
    });
    assert_eq!(rig.backend.count("import:"), 0);
    rig.read(|dialog, _| assert!(!dialog.starting && dialog.can_close()));
    assert!(*notified.borrow() >= 2, "the start and the early return each redraw: {}", notified.borrow());
}

fn imported(events: &Rc<RefCell<Vec<TableImportEvent>>>) -> Vec<TableImportEvent> {
    events.borrow().iter().filter(|event| matches!(event, TableImportEvent::Imported { .. })).cloned().collect()
}

#[gpui_kit::test]
fn batch_duplicate_table_names_block_start(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    batch_to_review(&mut rig);
    rig.act(|dialog, _, _| dialog.wizard.batch_tasks[1].table_name = "A".into());
    assert!(!rig.read(|dialog, _| dialog.wizard().can_import()), "names are compared without case");
    rig.start();
    assert_eq!(rig.backend.count("import:"), 0);
    assert_eq!(rig.step(), WizardStep::Review);
}

#[gpui_kit::test]
fn batch_runs_files_in_order_with_aggregate_progress(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let (first_send, first) = oneshot::channel();
    let (second_send, second) = oneshot::channel();
    rig.backend
        .script_import(vec![progress(TableImportStatus::Done, TableImportPhase::Done, 1, 1)], Answer::Later(first));
    rig.backend.script_import(
        vec![progress(TableImportStatus::Running, TableImportPhase::Writing, 1, 1)],
        Answer::Later(second),
    );
    batch_to_review(&mut rig);
    rig.start();
    // Between the files the label is Preparing and the file's Done reads as Running.
    let run = rig.run_state();
    assert_eq!(run.progress_label_key(), "tableImport.phase_preparing");
    assert_eq!(run.progress.as_ref().and_then(|p| p.status), Some(TableImportStatus::Running));
    assert_eq!(rig.backend.imports().len(), 1, "the second file waits for the first");
    let _ = first_send.send(Ok(summary(1)));
    rig.cx.run_until_parked();
    assert_eq!(rig.backend.imports().len(), 2);
    let imports = rig.backend.imports();
    assert_eq!((imports[0].table.as_str(), imports[1].table.as_str()), ("a", "b"));
    assert_ne!(imports[0].import_id, imports[1].import_id, "each file has its own id");
    assert!(imports.iter().all(|request| request.create_table && request.retain_source));
    // The second file's rows add to the first's.
    assert_eq!(rig.run_state().progress.as_ref().map(|p| p.rows_imported), Some(2));
    assert_eq!(rig.run_state().import_id, imports[1].import_id, "cancel targets the running file");
    let _ = second_send.send(Ok(summary(1)));
    rig.cx.run_until_parked();
    let run = rig.run_state();
    assert_eq!(run.progress.as_ref().map(|p| p.rows_imported), Some(2));
    assert_eq!(run.progress_label_key(), "tableImport.status_done");
}

#[gpui_kit::test]
fn batch_failure_marks_task_error_and_stops(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let events = rig.events();
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    rig.backend.script_import(vec![], Answer::Now(Err("bad row".into())));
    batch_to_review(&mut rig);
    rig.start();
    rig.read(|dialog, _| {
        let tasks = &dialog.wizard().batch_tasks;
        assert_eq!(tasks[0].status, BatchTaskStatus::Done);
        assert_eq!(tasks[1].status, BatchTaskStatus::Error);
        assert_eq!(tasks[1].error.as_deref(), Some("bad row"));
        assert_eq!(dialog.run().error, "bad row");
    });
    // The finished table is still reported (Vue invalidated it as it finished), without a tree refresh.
    assert_eq!(
        imported(&events),
        vec![TableImportEvent::Imported {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            tables: vec!["a".into()],
            created: false,
        }]
    );
}

#[gpui_kit::test]
fn batch_done_refreshes_object_list_once(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    let events = rig.events();
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    rig.backend.script_import(vec![], Answer::Now(Ok(summary(1))));
    batch_to_review(&mut rig);
    rig.start();
    assert_eq!(
        imported(&events),
        vec![TableImportEvent::Imported {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            tables: vec!["a".into(), "b".into()],
            created: true,
        }],
        "one event, so the workspace refreshes the tree once"
    );
    assert_eq!(rig.toast().as_deref(), Some("Imported 2 rows"));
}

// ---------------------------------------------------------------------- the mapping rows

#[gpui_kit::test]
fn mapping_rows_follow_the_preview_and_mode(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.select(&["/tmp/a.csv"]);
    assert_eq!(rig.step(), WizardStep::Options, "a prepared source lands on Options");
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    assert_eq!(rig.step(), WizardStep::Mapping, "the preview is already there, so Next goes straight on");
    rig.act(|dialog, window, cx| dialog.ensure_mapping_rows_for_test(window, cx));
    assert_eq!(rig.read(|dialog, _| dialog.mapping.len()), 2, "one row per source column");
    assert_eq!(
        rig.read(|dialog, _| dialog.mapping.shape_for_test()),
        vec![(false, true); 2],
        "create: an input and a type select"
    );

    // The mode half: an existing target rebuilds the rows as target selects without a type select.
    rig.act(|dialog, _, _| dialog.wizard.target_mode = TargetMode::Existing);
    rig.act(|dialog, _, _| {
        dialog.wizard.selected_existing_table = "users".into();
        dialog.wizard.loaded_target_table_name = "users".into();
        dialog.wizard.target_columns = vec![column("id"), column("name")];
    });
    rig.act(|dialog, window, cx| dialog.ensure_mapping_rows_for_test(window, cx));
    assert_eq!(rig.read(|dialog, _| dialog.mapping.len()), 2);
    assert_eq!(
        rig.read(|dialog, _| dialog.mapping.shape_for_test()),
        vec![(true, false); 2],
        "existing: a target select, no type select"
    );
}

/// M8: the type combobox has no empty text (`TID:1590-1606`) and each keystroke is the value (`TID:1433`).
#[gpui_kit::test]
fn type_select_is_a_typed_field_without_an_empty_text(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    rig.act(|dialog, window, cx| dialog.ensure_mapping_rows_for_test(window, cx));
    let empty =
        rig.cx.update(|_, cx| rig_first_type_select(&rig.dialog, cx).read(cx).empty_text_for_test().to_string());
    assert_eq!(empty, "", "an unmatched filter shows no \"No tables\" under a data type");
}

fn rig_first_type_select(
    dialog: &Entity<TableImportDialog>,
    cx: &App,
) -> Entity<crate::widgets::searchable_select::SearchableSelect> {
    dialog.read(cx).mapping.first_type_select_for_test().expect("a type select")
}

/// M9: the options reach the type selects once per change, not on every frame.
#[gpui_kit::test]
fn type_options_are_set_once_per_change(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    rig.act(|dialog, window, cx| dialog.sync_mapping_rows_for_test(window, cx));
    let first = rig.read(|dialog, _| dialog.mapping.type_option_sets);
    assert_eq!(first, 1);
    rig.act(|dialog, window, cx| dialog.sync_mapping_rows_for_test(window, cx));
    rig.act(|dialog, window, cx| dialog.sync_mapping_rows_for_test(window, cx));
    assert_eq!(rig.read(|dialog, _| dialog.mapping.type_option_sets), 1, "two more draws with no change set nothing");
    rig.act(|dialog, window, cx| {
        dialog.wizard.update_data_type("id", "VARCHAR(9)");
        dialog.sync_mapping_rows_for_test(window, cx);
    });
    assert_eq!(rig.read(|dialog, _| dialog.mapping.type_option_sets), 2, "a value in use joins the options once");
}

/// Ledger (c): typing in the type field commits each keystroke, as Vue's `@input` does.
#[gpui_kit::test]
fn typing_in_the_type_field_commits_every_keystroke(cx: &mut TestAppContext) {
    let mut rig = rig(cx, None);
    rig.select(&["/tmp/a.csv"]);
    rig.act(|dialog, _, cx| dialog.go_next(cx));
    rig.act(|dialog, window, cx| dialog.ensure_mapping_rows_for_test(window, cx));
    let select = rig.cx.update(|_, cx| rig_first_type_select(&rig.dialog, cx));
    rig.act(|_, window, cx| select.update(cx, |select, cx| select.open(window, cx)));
    for typed in ["V", "VA", "VAR"] {
        rig.act(|_, window, cx| select.update(cx, |select, cx| select.set_search_for_test(typed, window, cx)));
        let stored = rig.read(|dialog, _| dialog.wizard().column_data_types.get("id").cloned());
        assert_eq!(stored.as_deref(), Some(typed), "committed before Enter or a click");
    }
    rig.act(|_, window, cx| select.update(cx, |select, cx| select.set_search_for_test("", window, cx)));
    assert_eq!(
        rig.read(|dialog, _| dialog.wizard().column_data_types.get("id").cloned()).as_deref(),
        Some(""),
        "clearing the text clears the value"
    );
}

impl TableImportDialog {
    /// The Review step of an existing target in Truncate or Append mode (the workspace test draws it).
    pub(crate) fn show_review_for_test(&mut self, truncate: bool, cx: &mut Context<Self>) {
        self.wizard.set_import_mode(truncate);
        self.wizard.step = WizardStep::Review;
        cx.notify();
    }
}

fn column(name: &str) -> dbx_core::db::ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": "TEXT", "is_nullable": true, "column_default": null,
        "is_primary_key": false, "extra": null, "comment": null,
        "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null
    }))
    .unwrap()
}
