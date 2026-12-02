//! P3.5 Task 5: the Object Source dialog (`ObjectSourceDialog.vue`, "OSD"). The backend, the save
//! ports and the SQL formatter are fakes: nothing here connects, formats through the JS engine or
//! touches the owner's data. The formatter prefixes `-- fmt` so the formatted text differs from the
//! editable text (the MySQL view draft rule, `OSD:107`, tells them apart).
//!
//! `RoutineMetadataPanel` is not built (R10, owner ruling), so its `default_label` test is not
//! written; `routine_panel_hidden_in_lite` checks that no panel is drawn.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::db::{ObjectSource, ObjectSourceKind};
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::i18n::{t, I18n, Locale};
use dbx_gpui::object_source::dialog::{
    DialogDeps, ObjectSourceDialog, ObjectSourceDialogEvent, SavePortsFactory, SourceDialogFooter, SourceDialogState,
};
use dbx_gpui::object_source::service::{ObjectSourceBackend, ObjectSourceSavePorts, ObjectSourceTarget, SaveRequest};
use dbx_gpui::query::guarded::Guarded;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::workspace::shortcuts::SaveSql;
use dbx_gpui::workspace::title_bar::Toast;
use futures::channel::oneshot;
use futures::future::{self, LocalBoxFuture};
use futures::FutureExt as _;
use gpui_kit::{px, size, AppContext as _, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;

// ---------------------------------------------------------------------------- pure state

fn state(editing: bool, editable: bool) -> SourceDialogState {
    SourceDialogState {
        content: "c".into(),
        editable_text: "e".into(),
        editing,
        source_editable: editable,
        ..SourceDialogState::default()
    }
}

#[test]
fn can_edit_uses_requested_type_and_driver_flag() {
    let editable = state(false, true);
    assert!(editable.can_edit(&ObjectSourceKind::View));
    assert!(editable.can_edit(&ObjectSourceKind::Procedure));
    // OSD:65: SEQUENCE is never editable, whatever the driver says.
    assert!(!editable.can_edit(&ObjectSourceKind::Sequence));
    // `editable: false` from the driver never is.
    assert!(!state(false, false).can_edit(&ObjectSourceKind::View));
    // The requested type decides, not the resolved one.
    let mut resolved_sequence = state(false, true);
    resolved_sequence.resolved_type = Some(ObjectSourceKind::Sequence);
    assert!(resolved_sequence.can_edit(&ObjectSourceKind::View));
}

#[test]
fn footer_matches_vue_states() {
    let view = ObjectSourceKind::View;
    // Viewing: Copy and Edit View (OSD:251-258), no Cancel or Save.
    assert_eq!(
        state(false, true).footer(&view, true),
        SourceDialogFooter { copy: Some(true), edit: Some(true), cancel_edit: None, save: None }
    );
    // Copy needs content, Edit View needs the editable text.
    let mut empty = state(false, true);
    empty.content.clear();
    empty.editable_text.clear();
    assert_eq!(empty.footer(&view, true).copy, Some(false));
    assert_eq!(empty.footer(&view, true).edit, Some(false));
    // A sequence or a read-only source has no Edit View.
    assert_eq!(state(false, true).footer(&ObjectSourceKind::Sequence, true).edit, None);
    assert_eq!(state(false, false).footer(&view, true).edit, None);
    // Editing: Cancel Edit and Save Source (OSD:259-265).
    assert_eq!(
        state(true, true).footer(&view, false),
        SourceDialogFooter { copy: None, edit: None, cancel_edit: Some(true), save: Some(true) }
    );
    // Save is disabled for a blank draft, and both while saving.
    assert_eq!(state(true, true).footer(&view, true).save, Some(false));
    let mut saving = state(true, true);
    saving.saving = true;
    let footer = saving.footer(&view, false);
    assert_eq!((footer.cancel_edit, footer.save), (Some(false), Some(false)));
}

#[test]
fn title_follows_editing() {
    assert_eq!(state(false, true).title_key(), "contextMenu.viewSource");
    assert_eq!(state(true, true).title_key(), "contextMenu.editView");
}

// ---------------------------------------------------------------------------------- fakes

type Answer = Result<(String, Option<bool>), String>;

/// Answers per requested kind (an error when unscripted); the answers can change between loads.
#[derive(Default)]
struct FakeBackend {
    answers: RefCell<Vec<(ObjectSourceKind, Answer)>>,
    calls: Cell<usize>,
}

impl FakeBackend {
    fn with(kind: ObjectSourceKind, source: &str, editable: Option<bool>) -> Rc<Self> {
        let backend = Rc::new(Self::default());
        backend.set(kind, Ok((source.to_string(), editable)));
        backend
    }

    fn set(&self, kind: ObjectSourceKind, answer: Answer) {
        let mut answers = self.answers.borrow_mut();
        answers.retain(|(scripted, _)| *scripted != kind);
        answers.push((kind, answer));
    }
}

fn source_of(t: &ObjectSourceTarget, kind: ObjectSourceKind, source: String, editable: Option<bool>) -> ObjectSource {
    ObjectSource { name: t.name.clone(), object_type: kind, schema: t.schema.clone(), source, editable }
}

impl ObjectSourceBackend for FakeBackend {
    fn object_source(
        &self,
        t: &ObjectSourceTarget,
        kind: ObjectSourceKind,
    ) -> LocalBoxFuture<'static, Result<ObjectSource, String>> {
        self.calls.set(self.calls.get() + 1);
        let answer = self
            .answers
            .borrow()
            .iter()
            .find(|(scripted, _)| *scripted == kind)
            .map(|(_, answer)| answer.clone())
            .unwrap_or_else(|| Err("no source".to_string()));
        future::ready(answer.map(|(source, editable)| source_of(t, kind, source, editable))).boxed_local()
    }
}

/// Each call takes the next receiver the test queued, so the test decides the order of the answers.
#[derive(Default)]
struct GatedBackend {
    queue: RefCell<VecDeque<oneshot::Receiver<Result<ObjectSource, String>>>>,
}

impl ObjectSourceBackend for GatedBackend {
    fn object_source(
        &self,
        _: &ObjectSourceTarget,
        _: ObjectSourceKind,
    ) -> LocalBoxFuture<'static, Result<ObjectSource, String>> {
        let receiver = self.queue.borrow_mut().pop_front().expect("a queued answer");
        receiver.map(|answer| answer.unwrap_or_else(|_| Err("dropped".to_string()))).boxed_local()
    }
}

/// What the fake save ports saw and how they answer.
#[derive(Default)]
struct PortsScript {
    /// The statements the guard reviewed, one entry per save.
    reviewed: RefCell<Vec<String>>,
    /// The statements that ran.
    executed: RefCell<Vec<String>>,
    refuse: Cell<bool>,
    fail_with: RefCell<Option<String>>,
    /// When set, the first statement built waits for it before it runs.
    gate: RefCell<Option<oneshot::Receiver<()>>>,
}

struct FakePorts(Rc<PortsScript>);

impl ObjectSourceSavePorts for FakePorts {
    fn run_guarded(
        &mut self,
        review_sql: String,
        execute: LocalBoxFuture<'static, Result<(), String>>,
    ) -> LocalBoxFuture<'static, Guarded<()>> {
        self.0.reviewed.borrow_mut().push(review_sql);
        if self.0.refuse.get() {
            return future::ready(Guarded::Cancelled).boxed_local();
        }
        async move {
            match execute.await {
                Ok(()) => Guarded::Done(()),
                Err(message) => Guarded::Failed(message),
            }
        }
        .boxed_local()
    }

    fn execute_statement(&self, sql: String) -> LocalBoxFuture<'static, Result<(), String>> {
        let script = self.0.clone();
        // The save builds every statement's future before the guard, in order: the first takes the gate.
        let gate = script.gate.borrow_mut().take();
        async move {
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            script.executed.borrow_mut().push(sql);
            match script.fail_with.borrow().clone() {
                Some(message) => Err(message),
                None => Ok(()),
            }
        }
        .boxed_local()
    }

    fn execute_in_transaction(&self, statements: Vec<String>) -> LocalBoxFuture<'static, Result<(), String>> {
        let script = self.0.clone();
        async move {
            script.executed.borrow_mut().extend(statements);
            Ok(())
        }
        .boxed_local()
    }
}

// -------------------------------------------------------------------------------- harness

struct Harness {
    dialog: Entity<ObjectSourceDialog>,
    cx: VisualTestContext,
    script: Rc<PortsScript>,
    events: Rc<RefCell<Vec<ObjectSourceDialogEvent>>>,
}

fn target(kind: ObjectSourceKind) -> ObjectSourceTarget {
    ObjectSourceTarget {
        connection_id: "c1".into(),
        database: "app".into(),
        catalog: None,
        schema: Some("public".into()),
        name: "v1".into(),
        object_type: kind,
        signature: None,
        relation_name: None,
    }
}

fn config(db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config")
}

fn open(
    cx: &mut TestAppContext,
    db_type: &str,
    kind: ObjectSourceKind,
    initial_editing: bool,
    backend: Rc<dyn ObjectSourceBackend>,
) -> Harness {
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            dbx_gpui::editor::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        cx.set_global(EditorSettingsView::defaults());
    });
    let script = Rc::new(PortsScript::default());
    let ports: SavePortsFactory = {
        let script = script.clone();
        Rc::new(move |_: &SaveRequest, _| Box::new(FakePorts(script.clone())) as Box<dyn ObjectSourceSavePorts>)
    };
    let deps = DialogDeps::new(backend, ports)
        .with_formatter(Rc::new(|sql, _, _| Box::pin(async move { format!("-- fmt\n{sql}") })));
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let (target, config) = (target(kind), config(db_type));
    let window = cx.add_window(move |window, cx| {
        let dialog = cx.new(|cx| ObjectSourceDialog::new(target, initial_editing, config, deps, window, cx));
        *out.borrow_mut() = Some(dialog.clone());
        gpui_kit::component::Root::new(dialog, window, cx)
    });
    let dialog = slot.borrow_mut().take().expect("dialog");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1000.), px(900.)));
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &ObjectSourceDialogEvent, _| sink.borrow_mut().push(*event)).detach()
    });
    Harness { dialog, cx, script, events }
}

fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..800 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

impl Harness {
    fn state(&mut self) -> SourceDialogState {
        let dialog = self.dialog.clone();
        self.cx.update(|_, cx| dialog.read(cx).state().clone())
    }

    /// Until the load has finished.
    fn loaded(&mut self) {
        let dialog = self.dialog.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| !dialog.read(cx).state().loading));
    }

    fn draft_text(&mut self) -> String {
        let dialog = self.dialog.clone();
        self.cx.update(|_, cx| dialog.read(cx).draft_text(cx))
    }

    fn update(
        &mut self,
        f: impl FnOnce(&mut ObjectSourceDialog, &mut gpui_kit::Window, &mut gpui_kit::Context<ObjectSourceDialog>),
    ) {
        let dialog = self.dialog.clone();
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| f(dialog, window, cx)));
        self.cx.run_until_parked();
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx)).map(|message| message.to_string())
    }

    fn text(&mut self, key: &str) -> String {
        self.cx.update(|_, cx| t(cx, key).to_string())
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }
}

// ------------------------------------------------------------------------------------ tests

#[gpui_kit::test]
fn initial_editing_starts_in_edit_mode_with_draft_rule(cx: &mut TestAppContext) {
    // A MySQL view edits the formatted text (issue #5057, OSD:107).
    let backend = FakeBackend::with(ObjectSourceKind::View, "SELECT 1", None);
    let mut mysql = open(cx, "mysql", ObjectSourceKind::View, true, backend.clone());
    mysql.loaded();
    let loaded = mysql.state();
    assert!(loaded.editing && mysql.has("object-source-editor"));
    assert_eq!(loaded.content, format!("-- fmt\n{}", loaded.editable_text));
    assert_eq!(mysql.draft_text(), loaded.content);
    assert_ne!(mysql.draft_text(), loaded.editable_text);

    // Any other type edits the editable source.
    let mut pg = open(cx, "postgres", ObjectSourceKind::View, true, backend);
    pg.loaded();
    let loaded = pg.state();
    assert!(loaded.editing);
    assert_eq!(pg.draft_text(), loaded.editable_text);
}

#[gpui_kit::test]
fn initial_editing_on_read_only_toasts(cx: &mut TestAppContext) {
    // The driver marks the source read-only: OSD:109-111 toasts (3000 ms) and stays in view mode.
    let backend = FakeBackend::with(ObjectSourceKind::View, "SELECT 1", Some(false));
    let mut h = open(cx, "postgres", ObjectSourceKind::View, true, backend);
    h.loaded();
    let loaded = h.state();
    assert!(!loaded.editing && !loaded.source_editable);
    assert!(h.dialog.read_with(&h.cx, |dialog, _| dialog.draft_editor().is_none()));
    let expected = h.text("objects.sourceReadOnly");
    assert_eq!(h.toast().as_deref(), Some(expected.as_str()));
    // No Edit View button on a read-only source.
    assert!(!h.has("object-source-edit"));
    assert!(h.has("object-source-copy"));
}

#[gpui_kit::test]
fn stale_load_is_ignored(cx: &mut TestAppContext) {
    // OSD:100: two loads are in flight; the older answer arrives last and changes nothing.
    let gated = Rc::new(GatedBackend::default());
    let (first_tx, first_rx) = oneshot::channel();
    let (second_tx, second_rx) = oneshot::channel();
    gated.queue.borrow_mut().extend([first_rx, second_rx]);
    let mut h = open(cx, "postgres", ObjectSourceKind::View, false, gated);
    // The first load has taken its receiver before the second begins.
    h.cx.run_until_parked();
    h.update(|dialog, window, cx| dialog.load(false, window, cx));
    let answer = |source: &str| {
        Ok(ObjectSource {
            name: "v1".into(),
            object_type: ObjectSourceKind::View,
            schema: Some("public".into()),
            source: source.into(),
            editable: None,
        })
    };
    second_tx.send(answer("SELECT 'new'")).expect("second load waits");
    h.loaded();
    let newest = h.state();
    assert!(newest.content.contains("new"));
    first_tx.send(answer("SELECT 'old'")).expect("first load waits");
    h.cx.run_until_parked();
    let after = h.state();
    assert_eq!(after, newest);
    assert!(!after.content.contains("old"));
}

#[gpui_kit::test]
fn error_then_retry_reloads(cx: &mut TestAppContext) {
    let backend = Rc::new(FakeBackend::default());
    backend.set(ObjectSourceKind::View, Err("connection refused".into()));
    let mut h = open(cx, "postgres", ObjectSourceKind::View, false, backend.clone());
    h.loaded();
    let failed = h.state();
    assert_eq!(failed.error.as_deref(), Some("connection refused"));
    assert!(h.has("object-source-error") && h.has("object-source-retry"));
    assert!(!h.has("object-source-preview"));

    backend.set(ObjectSourceKind::View, Ok(("SELECT 2".into(), None)));
    h.click("object-source-retry");
    h.loaded();
    let loaded = h.state();
    assert_eq!(loaded.error, None);
    assert!(loaded.content.contains("SELECT 2"));
    assert!(h.has("object-source-preview") && !h.has("object-source-error"));
    assert_eq!(backend.calls.get(), 2);
}

#[gpui_kit::test]
fn save_success_toasts_emits_saved_and_reloads_in_view_mode(cx: &mut TestAppContext) {
    // OSD:179-181: the toast, `saved`, then `loadSource(false)`.
    let backend = FakeBackend::with(ObjectSourceKind::View, "SELECT 1", None);
    let mut h = open(cx, "postgres", ObjectSourceKind::View, true, backend.clone());
    h.loaded();
    assert!(h.state().editing);
    let calls_before = backend.calls.get();
    h.update(|dialog, window, cx| dialog.save(window, cx));
    wait_until(&mut h.cx, |_| !h.events.borrow().is_empty());
    h.loaded();
    h.cx.run_until_parked();
    let saved = h.state();
    assert!(!saved.editing && !saved.saving, "the dialog is back in view mode");
    assert_eq!(*h.events.borrow(), [ObjectSourceDialogEvent::Saved]);
    let expected = h.text("objects.sourceSaved");
    assert_eq!(h.toast().as_deref(), Some(expected.as_str()));
    assert_eq!(h.script.reviewed.borrow().len(), 1, "the guard reviewed the statements once");
    assert_eq!(backend.calls.get(), calls_before + 1, "the source was loaded again");
    assert!(h.has("object-source-preview"));
}

#[gpui_kit::test]
fn save_failure_shows_hinted_error_under_editor(cx: &mut TestAppContext) {
    // OSD:183: a PostgreSQL view column error gets `objects.postgresViewColumnChangeHint`.
    let backend = FakeBackend::with(ObjectSourceKind::View, "SELECT 1", None);
    let mut h = open(cx, "postgres", ObjectSourceKind::View, true, backend);
    h.loaded();
    let message = "ERROR: cannot drop columns from view";
    *h.script.fail_with.borrow_mut() = Some(message.to_string());
    h.update(|dialog, window, cx| dialog.save(window, cx));
    wait_until(&mut h.cx, |_| !h.script.executed.borrow().is_empty());
    h.cx.run_until_parked();
    let failed = h.state();
    let hint = h.text("objects.postgresViewColumnChangeHint");
    assert!(failed.save_error.starts_with(message), "{}", failed.save_error);
    assert!(failed.save_error.contains(&hint));
    assert!(failed.editing && !failed.saving, "the dialog stays editing");
    assert!(h.has("object-source-save-error"));
    assert!(h.events.borrow().is_empty());
    let saved = h.text("objects.sourceSaved");
    assert_ne!(h.toast().as_deref(), Some(saved.as_str()));
}

#[gpui_kit::test]
fn declined_guard_keeps_editing_without_toast(cx: &mut TestAppContext) {
    // A refused read-only unlock or production confirm: nothing runs, nothing is said.
    let backend = FakeBackend::with(ObjectSourceKind::View, "SELECT 1", None);
    let mut h = open(cx, "postgres", ObjectSourceKind::View, true, backend);
    h.loaded();
    h.script.refuse.set(true);
    h.update(|dialog, window, cx| dialog.save(window, cx));
    wait_until(&mut h.cx, |_| !h.script.reviewed.borrow().is_empty());
    h.cx.run_until_parked();
    let after = h.state();
    assert!(after.editing && !after.saving);
    assert_eq!(after.save_error, "");
    assert!(h.script.executed.borrow().is_empty());
    assert_eq!(h.toast(), None);
    assert!(h.events.borrow().is_empty());
}

#[gpui_kit::test]
fn mod_s_in_edit_editor_saves(cx: &mut TestAppContext) {
    // R11 / OSD:224: `saveSql` with the edit editor focused saves.
    let backend = FakeBackend::with(ObjectSourceKind::View, "SELECT 1", None);
    let mut h = open(cx, "postgres", ObjectSourceKind::View, true, backend);
    h.loaded();
    let dialog = h.dialog.clone();
    h.cx.update(|window, cx| {
        // Focus only takes in an active test window (review B4).
        window.activate_window();
        let draft = dialog.read(cx).draft_editor().expect("the edit editor").clone();
        window.focus(&draft.focus_handle(cx), cx);
    });
    h.cx.run_until_parked();
    h.cx.dispatch_action(SaveSql);
    wait_until(&mut h.cx, |_| !h.script.reviewed.borrow().is_empty());
    assert_eq!(h.script.reviewed.borrow().len(), 1);
}

/// Review B1: a save outlives its dialog. A MySQL routine saves as DROP then CREATE (`OSE:87-93`);
/// the dialog's last handle goes while the DROP runs, and the CREATE is still sent, the saved toast
/// shows and the host's saved handling runs (Vue's dialog stays mounted after `update:open false`,
/// `CT:2719-2734`, so `saveSource` ends and emits `saved`).
#[gpui_kit::test]
fn closing_dialog_mid_save_still_runs_every_statement(cx: &mut TestAppContext) {
    let source = "CREATE PROCEDURE v1() BEGIN SELECT 1; END";
    let backend = FakeBackend::with(ObjectSourceKind::Procedure, source, None);
    // The harness window and globals; its own dialog is not used.
    let mut h = open(cx, "mysql", ObjectSourceKind::Procedure, false, backend.clone());
    h.loaded();

    let script = Rc::new(PortsScript::default());
    let (release, gate) = oneshot::channel();
    *script.gate.borrow_mut() = Some(gate);
    let ports: SavePortsFactory = {
        let script = script.clone();
        Rc::new(move |_: &SaveRequest, _| Box::new(FakePorts(script.clone())) as Box<dyn ObjectSourceSavePorts>)
    };
    let deps = DialogDeps::new(backend, ports).with_formatter(Rc::new(|sql, _, _| Box::pin(async move { sql })));
    let hooks = Rc::new(Cell::new(0usize));
    let count = hooks.clone();
    let lone = h.cx.update(|window, cx| {
        let dialog = cx.new(|cx| {
            ObjectSourceDialog::new(target(ObjectSourceKind::Procedure), true, config("mysql"), deps, window, cx)
        });
        dialog.update(cx, |dialog, _| {
            dialog.set_on_saved(Rc::new(move |_: &mut gpui_kit::App| count.set(count.get() + 1)))
        });
        dialog
    });
    let probe = lone.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| !probe.read(cx).state().loading));
    drop(probe);
    assert!(h.cx.update(|_, cx| lone.read(cx).state().editing), "initial editing on an editable routine");

    h.cx.update(|window, cx| lone.update(cx, |dialog, cx| dialog.save(window, cx)));
    h.cx.run_until_parked();
    assert_eq!(script.reviewed.borrow().len(), 1, "the guard passed");
    assert!(script.executed.borrow().is_empty(), "the DROP is still running");

    // Close: the host drops the only strong handle.
    let weak = lone.downgrade();
    drop(lone);
    h.cx.run_until_parked();
    assert!(weak.upgrade().is_none(), "the dialog is gone");

    release.send(()).expect("the DROP waits");
    wait_until(&mut h.cx, |_| script.executed.borrow().len() == 2);
    let executed = script.executed.borrow().clone();
    assert!(executed[0].starts_with("DROP PROCEDURE IF EXISTS"), "{executed:?}");
    assert!(executed[1].starts_with("CREATE PROCEDURE"), "{executed:?}");
    h.cx.run_until_parked();
    assert_eq!(hooks.get(), 1, "the host's saved handling ran once");
    let expected = h.text("objects.sourceSaved");
    assert_eq!(h.toast().as_deref(), Some(expected.as_str()));
}

#[gpui_kit::test]
fn copy_copies_formatted_content(cx: &mut TestAppContext) {
    let backend = FakeBackend::with(ObjectSourceKind::View, "SELECT 1", None);
    let mut h = open(cx, "postgres", ObjectSourceKind::View, false, backend);
    h.loaded();
    let content = h.state().content;
    assert!(content.starts_with("-- fmt\n"));
    h.update(|dialog, _, cx| dialog.copy(cx));
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some(content.as_str()));
    let expected = h.text("grid.copied");
    assert_eq!(h.toast().as_deref(), Some(expected.as_str()));
}

#[gpui_kit::test]
fn routine_panel_hidden_in_lite(cx: &mut TestAppContext) {
    // R10: Vue feeds the panel only for Xugu; Lite never draws it for PostgreSQL or MySQL routines.
    for db_type in ["postgres", "mysql"] {
        let backend = FakeBackend::with(ObjectSourceKind::Procedure, "CREATE PROCEDURE p(IN a int) BEGIN END", None);
        let mut h = open(cx, db_type, ObjectSourceKind::Procedure, false, backend);
        h.loaded();
        assert!(h.has("object-source-preview"), "{db_type}");
        assert!(!h.has("object-source-routine-panel"), "{db_type}");
    }
}
