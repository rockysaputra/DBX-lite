//! P5.5 Task 5: the custom-save variant of the grid editor (`grid::edit::custom_save`): the
//! pipeline order with fake ports (`UE:1822-1884`), the target flags (`DG:3119-3133`), and the grid
//! with a custom target against a fake handler (the SQL `prepare` is never reached). The live-ports
//! contract test sits next to the code (`custom_save::tests`), it needs the crate's dialog helpers.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_gpui::grid::edit::custom_save::{
    run_custom_pipeline, CustomSaveHandler, CustomSaveInput, CustomSavePorts, CustomStep, DocumentGridChanges,
    NewRowMeta,
};
use dbx_gpui::grid::edit::pending::RowRef;
use dbx_gpui::grid::edit::save::{normalize_save_error, ChangeCounts, SaveBinding, SaveOutcome};
use dbx_gpui::grid::edit::save_options::SaveActionMode;
use dbx_gpui::grid::edit::{EditState, EditTarget};
use dbx_gpui::grid::{CompactResult, DataGrid, DataGridEvent, GridContext, GridSource};
use dbx_gpui::query::executor::Executor;
use dbx_gpui::query::safety::ProductionAssessment;
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services;
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;
use gpui_kit::{
    div, prelude::*, px, size, Context, Entity, IntoElement, Render, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

// ---------------------------------------------------------------- fakes

/// A handler that records what it is given and answers from its fields.
struct Fake {
    saves: RefCell<Vec<DocumentGridChanges>>,
    previews: Cell<usize>,
    applied: RefCell<Vec<(Vec<u32>, Vec<String>)>>,
    insert: bool,
    delete: bool,
    readonly: Vec<String>,
    /// The next save waits for this.
    gate: RefCell<Option<oneshot::Receiver<Result<(), String>>>>,
    statements: Vec<String>,
}

impl Fake {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            saves: RefCell::default(),
            previews: Cell::new(0),
            applied: RefCell::default(),
            insert: true,
            delete: true,
            readonly: Vec::new(),
            gate: RefCell::default(),
            statements: vec!["db.items.updateOne({_id: 1}, {$set: {name: 'x'}})".into()],
        })
    }

    fn with(edit: impl FnOnce(&mut Fake)) -> Rc<Self> {
        let mut fake = Rc::try_unwrap(Self::new()).ok().expect("fresh");
        edit(&mut fake);
        Rc::new(fake)
    }
}

impl CustomSaveHandler for Fake {
    fn save(&self, changes: DocumentGridChanges) -> LocalBoxFuture<'static, Result<(), String>> {
        self.saves.borrow_mut().push(changes);
        match self.gate.borrow_mut().take() {
            Some(gate) => async move { gate.await.unwrap_or(Err("gate dropped".into())) }.boxed_local(),
            None => futures::future::ready(Ok(())).boxed_local(),
        }
    }

    fn preview(&self, _: DocumentGridChanges) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.previews.set(self.previews.get() + 1);
        futures::future::ready(Ok(self.statements.clone())).boxed_local()
    }

    fn applied(&self, dirty: &BTreeMap<u32, BTreeMap<u16, Value>>, columns: &[String]) {
        self.applied.borrow_mut().push((dirty.keys().copied().collect(), columns.to_vec()));
    }

    fn supports_insert(&self) -> bool {
        self.insert
    }

    fn can_delete(&self) -> bool {
        self.delete
    }

    fn readonly_columns(&self) -> &[String] {
        &self.readonly
    }

    fn target_label(&self) -> &str {
        "items"
    }
}

/// Records every port call; answers from the fields.
struct Ports {
    log: Rc<RefCell<Vec<String>>>,
    unlock: bool,
    production: bool,
    saved: Result<(), String>,
}

impl Ports {
    fn new() -> Self {
        Self { log: Rc::default(), unlock: true, production: true, saved: Ok(()) }
    }

    fn log(&self) -> Vec<String> {
        self.log.borrow().clone()
    }
}

impl CustomSavePorts for Ports {
    fn unlock_read_only(&mut self, _: &ConnectionConfig, describe: String) -> LocalBoxFuture<'static, bool> {
        self.log.borrow_mut().push(format!("unlock:{describe}"));
        futures::future::ready(self.unlock).boxed_local()
    }

    fn confirm_production(
        &mut self,
        review: String,
        assessment: ProductionAssessment,
    ) -> LocalBoxFuture<'static, bool> {
        self.log.borrow_mut().push(format!("production:{review}:{}", assessment.databases.join(",")));
        futures::future::ready(self.production).boxed_local()
    }

    fn save(&mut self) -> LocalBoxFuture<'static, Result<(), String>> {
        self.log.borrow_mut().push("save".into());
        futures::future::ready(self.saved.clone()).boxed_local()
    }

    fn applied(&mut self) {
        self.log.borrow_mut().push("applied".into());
    }

    fn scrub(&mut self, text: String) -> LocalBoxFuture<'static, String> {
        futures::future::ready(text.replace("hunter2", "******")).boxed_local()
    }

    fn insert_not_supported_text(&mut self) -> String {
        "Inserting rows is not supported here".into()
    }
}

fn config(read_only: bool, production: bool) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Conn", "db_type": "mongodb", "host": "127.0.0.1", "port": 27017,
        "username": "u", "password": "hunter2", "read_only": read_only, "is_production": production,
    }))
    .expect("config")
}

fn input(config: Option<ConnectionConfig>) -> CustomSaveInput {
    CustomSaveInput {
        config,
        database: "app".into(),
        db_type: Some(DatabaseType::MongoDb),
        counts: ChangeCounts { inserted: 0, updated: 1, deleted: 0 },
        has_new_rows: false,
        supports_insert: true,
    }
}

fn run(input: CustomSaveInput, ports: &mut Ports) -> dbx_gpui::grid::edit::custom_save::CustomReport {
    futures::executor::block_on(run_custom_pipeline(input, ports))
}

// ---------------------------------------------------------------- the pipeline

/// `UE:1824-1844`, then the insert check, then the write, then `applySavedChanges`.
#[test]
fn custom_pipeline_order_unlock_then_production_then_save() {
    let mut ports = Ports::new();
    let mut input = input(Some(config(true, true)));
    input.counts = ChangeCounts { inserted: 1, updated: 2, deleted: 0 };
    input.has_new_rows = true;
    let report = run(input, &mut ports);
    assert_eq!(report.outcome, SaveOutcome::Saved { affected: None });
    assert_eq!(
        report.steps,
        [
            CustomStep::ReadOnlyUnlock,
            CustomStep::Production,
            CustomStep::InsertCheck,
            CustomStep::Save,
            CustomStep::Applied
        ]
    );
    // Both dialogs show `describeDataGridChanges`; a production connection names the active database.
    let review = "INSERT: 1 row(s)\nUPDATE: 2 row(s)";
    assert_eq!(
        ports.log(),
        [format!("unlock:{review}"), format!("production:{review}:app"), "save".into(), "applied".into()]
    );
}

#[test]
fn read_only_unlock_declined_cancels_without_saving() {
    let mut ports = Ports::new();
    ports.unlock = false;
    let report = run(input(Some(config(true, true))), &mut ports);
    assert_eq!(report.outcome, SaveOutcome::Cancelled);
    assert_eq!(report.steps, [CustomStep::ReadOnlyUnlock]);
    assert_eq!(ports.log(), ["unlock:UPDATE: 1 row(s)"], "no production dialog, no write");
}

#[test]
fn writable_or_no_config_skips_the_unlock_step() {
    for config in [Some(config(false, false)), None] {
        let mut ports = Ports::new();
        let report = run(input(config), &mut ports);
        assert_eq!(report.steps, [CustomStep::Save, CustomStep::Applied]);
        assert!(!ports.log().iter().any(|entry| entry.starts_with("unlock")));
    }
}

/// `UE:1831`: unlike the SQL path (`active && is_mutation`), an update asks too.
#[test]
fn production_active_always_asks_even_for_updates() {
    let mut ports = Ports::new();
    let report = run(input(Some(config(false, true))), &mut ports);
    assert_eq!(report.steps, [CustomStep::Production, CustomStep::Save, CustomStep::Applied]);
    assert_eq!(ports.log()[0], "production:UPDATE: 1 row(s):app");
    // A marked production database asks as well, and names that database.
    let mut marked = config(false, false);
    marked.production_databases = vec!["app".into()];
    let mut ports = Ports::new();
    let report = run(input(Some(marked)), &mut ports);
    assert!(report.steps.contains(&CustomStep::Production));
}

#[test]
fn production_declined_cancels_without_saving() {
    let mut ports = Ports::new();
    ports.production = false;
    let report = run(input(Some(config(false, true))), &mut ports);
    assert_eq!(report.outcome, SaveOutcome::Cancelled);
    assert_eq!(report.steps, [CustomStep::Production]);
    assert!(!ports.log().contains(&"save".to_string()));
}

#[test]
fn production_inactive_never_asks() {
    let mut other_database = config(false, false);
    other_database.production_databases = vec!["staging".into()];
    for config in [Some(config(false, false)), Some(other_database), None] {
        let mut ports = Ports::new();
        let report = run(input(config), &mut ports);
        assert!(!report.steps.contains(&CustomStep::Production));
        assert_eq!(report.outcome, SaveOutcome::Saved { affected: None });
    }
}

#[test]
fn insert_without_support_interrupts_with_the_grid_text() {
    let mut ports = Ports::new();
    let mut input = input(Some(config(false, false)));
    input.counts = ChangeCounts { inserted: 1, updated: 0, deleted: 0 };
    input.has_new_rows = true;
    input.supports_insert = false;
    let report = run(input, &mut ports);
    assert_eq!(report.outcome, SaveOutcome::Interrupted(Some("Inserting rows is not supported here".into())));
    assert_eq!(report.steps, [CustomStep::InsertCheck]);
    assert!(ports.log().is_empty(), "nothing is written");
}

#[test]
fn save_error_keeps_the_changes_and_scrubs_the_banner() {
    let mut ports = Ports::new();
    ports.saved = Err("auth failed for hunter2".into());
    let report = run(input(Some(config(false, false))), &mut ports);
    assert_eq!(report.outcome, SaveOutcome::Interrupted(Some("auth failed for ******".into())));
    assert_eq!(report.steps, [CustomStep::Save], "no applied step");
    assert!(!ports.log().contains(&"applied".to_string()));
    // `normalizeDataGridSaveError` is the SQL one: Hive's text is explained, others stay.
    assert_eq!(normalize_save_error(Some(DatabaseType::MongoDb), "boom"), "boom");
}

#[test]
fn success_reports_saved_and_applies_dirty_rows() {
    let mut ports = Ports::new();
    let report = run(input(Some(config(false, false))), &mut ports);
    assert_eq!(report.outcome, SaveOutcome::Saved { affected: None });
    assert_eq!(ports.log(), ["save", "applied"]);
}

/// The custom branch records no history row: the ports have no history call at all, and the steps
/// stop at `Applied`.
#[test]
fn no_history_row_is_recorded() {
    let mut ports = Ports::new();
    let report = run(input(Some(config(false, false))), &mut ports);
    assert_eq!(report.steps.last(), Some(&CustomStep::Applied));
    assert!(!ports.log().iter().any(|entry| entry.contains("history")));
}

#[test]
fn nothing_pending_is_nothing() {
    let mut ports = Ports::new();
    let mut input = input(Some(config(true, true)));
    input.counts = ChangeCounts::default();
    let report = run(input, &mut ports);
    assert_eq!(report.outcome, SaveOutcome::Nothing);
    assert!(report.steps.is_empty() && ports.log().is_empty());
}

// ---------------------------------------------------------------- the target

fn compact(value: Value) -> Arc<CompactResult> {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(1);
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
    Arc::new(CompactResult::from(result))
}

fn docs() -> Arc<CompactResult> {
    compact(json!({
        "columns": ["_id", "Name", "_routing"],
        "column_types": ["string", "string", "string"],
        "rows": [["a", "x", "r1"], ["b", "y", "r2"], ["c", "z", "r3"]],
    }))
}

fn target(handler: Rc<dyn CustomSaveHandler>, allow_insert: bool, allow_delete: bool) -> EditTarget {
    EditTarget::custom(
        "c1".into(),
        "app".into(),
        Some(DatabaseType::MongoDb),
        "items",
        handler,
        allow_insert,
        allow_delete,
    )
}

#[test]
fn custom_target_flags_follow_the_handler() {
    let t = target(Fake::new(), true, true);
    assert!(!t.keyless, "Mongo has no keyless predicate");
    assert!(t.can_edit_existing && t.can_delete_existing);
    assert!(t.can_insert && t.can_delete);
    assert!(t.custom.is_some());
    assert_eq!(t.connection_id, "c1");
    assert_eq!(t.database, "app");
    assert!(t.table_meta.columns.is_empty() && t.table_meta.primary_keys.is_empty());
    assert_eq!(t.table_meta.table_name, "items", "the placeholder meta is named after the collection");
    // The allow flags and the handler both gate.
    let t = target(Fake::new(), false, false);
    assert!(!t.can_insert && !t.can_delete);
    let handler = Fake::with(|fake| {
        fake.insert = false;
        fake.delete = false;
    });
    let t = target(handler, true, true);
    assert!(!t.can_insert && !t.can_delete);
    assert!(t.can_edit_existing && t.can_delete_existing, "existing rows stay editable");
}

/// Vue checks `customReadonlyColumns` before the new-row split (`DG:3811`), so the column is closed
/// on new rows too; the existing-row mark is the brief's `readonly_existing`.
#[test]
fn readonly_columns_are_case_insensitive_and_close_the_column() {
    use dbx_gpui::grid::edit::pending::RowStatus;
    let handler = Fake::with(|fake| fake.readonly = vec!["_ROUTING".into()]);
    let result = docs();
    let mut state = EditState::default();
    state.configure(Some(target(handler, true, true)), None, &result);
    let flags = state.flags();
    assert_eq!(flags.readonly_existing, [false, false, true]);
    assert_eq!(flags.editable_columns, [true, true, false]);
    assert!(flags.can_edit_cell(RowStatus::Clean, 1));
    assert!(!flags.can_edit_cell(RowStatus::Clean, 2));
    assert!(!flags.can_edit_cell(RowStatus::New, 2));
    assert!(flags.can_edit_cell(RowStatus::New, 1));
}

#[test]
fn custom_target_does_not_change_sql_targets() {
    let meta = Arc::new(dbx_gpui::table_data::TableMeta {
        catalog: None,
        database: "main".into(),
        schema: None,
        table_name: "items".into(),
        table_type: "TABLE".into(),
        columns: Vec::new(),
        indexes: Vec::new(),
        primary_keys: vec!["id".into()],
    });
    let target = EditTarget::new(
        meta,
        Some(DatabaseType::Postgres),
        None,
        None,
        "c1".into(),
        &["id".to_owned()],
        None,
        true,
        true,
    );
    assert!(target.custom.is_none());
    assert!(!target.keyless && target.can_insert && target.can_delete && target.can_edit_existing);
    assert!(target.use_transaction);
    // The custom handler is never printed by `Debug` (the label is a collection name).
    let custom = format!("{:?}", custom_target_debug());
    assert!(!custom.contains("items"), "{custom}");
}

fn custom_target_debug() -> impl std::fmt::Debug {
    target(Fake::new(), true, true).custom
}

// ---------------------------------------------------------------- the grid

struct Host(Entity<DataGrid>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

struct Mounted {
    grid: Entity<DataGrid>,
    cx: VisualTestContext,
    events: Rc<RefCell<Vec<DataGridEvent>>>,
    _dir: tempfile::TempDir,
}

fn mount(cx: &mut TestAppContext, handler: Rc<dyn CustomSaveHandler>) -> Mounted {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(dbx_gpui::i18n::I18n::new(dbx_gpui::i18n::Locale::En));
    });
    let dir = tempfile::tempdir().expect("temp dir");
    let secrets: Arc<std::sync::Mutex<dyn SecretStore>> = Arc::new(std::sync::Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(dbx_gpui::app_paths::AppPaths::at(dir.path().join("data")), secrets)
        .expect("services");
    let executor = Executor::new(services.state.clone(), services.storage.clone());
    let result = docs();
    let edit = Some(target(handler, true, true));
    let source = GridSource {
        db_type: Some(DatabaseType::MongoDb),
        context: GridContext::TableData,
        edit,
        ..GridSource::new(result)
    };
    let events: Rc<RefCell<Vec<DataGridEvent>>> = Rc::default();
    let sink = events.clone();
    let slot: Rc<RefCell<Option<Entity<DataGrid>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let grid = cx.new(|cx| DataGrid::new(source, window, cx));
        grid.update(cx, |grid, _| grid.set_save_binding(Some(SaveBinding::new(executor))));
        cx.subscribe(&grid, move |_, _, event: &DataGridEvent, _| sink.borrow_mut().push(event.clone())).detach();
        *out.borrow_mut() = Some(grid.clone());
        let host = cx.new(|_| Host(grid));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let grid = slot.borrow_mut().take().expect("grid");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1200.), px(600.)));
    cx.run_until_parked();
    Mounted { grid, cx, events, _dir: dir }
}

impl Mounted {
    fn grid<R>(&mut self, f: impl FnOnce(&mut DataGrid, &mut Context<DataGrid>) -> R) -> R {
        let grid = self.grid.clone();
        let out = self.cx.update(|_, cx| grid.update(cx, f));
        self.cx.run_until_parked();
        out
    }

    fn read<R>(&mut self, f: impl FnOnce(&DataGrid) -> R) -> R {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| f(grid.read(cx)))
    }

    fn edit(&mut self, row: u32, value: &str) {
        let value = value.to_string();
        self.grid(move |grid, cx| {
            grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(row), 1, json!(value), &json!("orig")))
        });
    }

    fn reloads(&self) -> usize {
        self.events.borrow().iter().filter(|event| matches!(event, DataGridEvent::Reload { .. })).count()
    }

    /// Presses Save; the receiver fills with the outcome.
    fn commit(&mut self) -> Rc<RefCell<Option<SaveOutcome>>> {
        let out = Rc::new(RefCell::new(None));
        let sink = out.clone();
        let grid = self.grid.clone();
        self.cx.update(|_, cx| {
            let task = grid.update(cx, |grid, cx| grid.commit_changes(cx));
            cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
        });
        out
    }

    fn wait(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..1_000 {
            self.cx.executor().advance_clock(Duration::from_millis(100));
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out");
    }
}

/// The save goes to the handler with the snapshot, never to `prepare`; the grid then reloads once
/// (R3: the handler does not reload) and `applied` saw the dirty rows.
#[gpui_kit::test]
fn commit_with_a_custom_target_calls_the_handler_not_prepare(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let mut m = mount(cx, fake.clone());
    m.edit(1, "changed");
    let out = m.commit();
    m.wait(|_| out.borrow().is_some());
    // A SQL save of this placeholder target would have ended in a validation error.
    assert_eq!(out.borrow().clone(), Some(SaveOutcome::Saved { affected: None }));
    assert_eq!(fake.saves.borrow().len(), 1);
    let saves = fake.saves.borrow();
    let changes = &saves[0];
    assert_eq!(changes.dirty_rows[&1][&1], json!("changed"));
    assert_eq!(changes.columns, ["_id", "Name", "_routing"]);
    assert_eq!(changes.rows.rows.len(), 3);
    assert_eq!(*fake.applied.borrow(), [(vec![1], vec!["_id".to_owned(), "Name".into(), "_routing".into()])]);
    assert_eq!(m.reloads(), 1, "one reload, from finish_save");
    assert_eq!(m.read(|grid| grid.pending().count()), 0);
    assert!(!m.read(|grid| grid.is_saving()));
}

#[gpui_kit::test]
fn save_error_keeps_the_changes_in_the_grid(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let (tx, rx) = oneshot::channel();
    *fake.gate.borrow_mut() = Some(rx);
    let mut m = mount(cx, fake.clone());
    m.edit(0, "x");
    let out = m.commit();
    m.cx.run_until_parked();
    tx.send(Err("duplicate key".into())).ok();
    m.wait(|_| out.borrow().is_some());
    assert_eq!(out.borrow().clone(), Some(SaveOutcome::Interrupted(Some("duplicate key".into()))));
    assert_eq!(m.read(|grid| grid.save_error().map(str::to_owned)), Some("duplicate key".into()));
    assert_eq!(m.read(|grid| grid.pending().count()), 1, "the changes stay");
    assert_eq!(m.reloads(), 0);
    assert!(fake.applied.borrow().is_empty());
}

#[gpui_kit::test]
fn second_save_while_running_is_ignored(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let (tx, rx) = oneshot::channel();
    *fake.gate.borrow_mut() = Some(rx);
    let mut m = mount(cx, fake.clone());
    m.edit(0, "x");
    let first = m.commit();
    m.wait(|m| m.read(|grid| grid.is_saving()));
    let second = m.commit();
    m.cx.run_until_parked();
    assert_eq!(second.borrow().clone(), Some(SaveOutcome::Nothing), "a running save ignores the press");
    tx.send(Ok(())).ok();
    m.wait(|_| first.borrow().is_some());
    assert_eq!(fake.saves.borrow().len(), 1);
}

/// A new result while the save runs: the answer only ends the saving state (Review Focus 1).
#[gpui_kit::test]
fn stale_save_answer_only_ends_saving(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let (tx, rx) = oneshot::channel();
    *fake.gate.borrow_mut() = Some(rx);
    let mut m = mount(cx, fake.clone());
    m.edit(0, "x");
    let out = m.commit();
    m.wait(|m| m.read(|grid| grid.is_saving()));
    let other = target(fake.clone(), true, true);
    m.grid(move |grid, cx| {
        let source = GridSource {
            db_type: Some(DatabaseType::MongoDb),
            context: GridContext::TableData,
            edit: Some(other),
            ..GridSource::new(docs())
        };
        grid.set_source(source, cx);
    });
    let reloads = m.reloads();
    tx.send(Ok(())).ok();
    m.wait(|_| out.borrow().is_some());
    assert!(!m.read(|grid| grid.is_saving()));
    assert_eq!(m.reloads(), reloads, "the stale answer does not reload");
    assert!(m.read(|grid| grid.save_error().is_none()));
    assert!(fake.applied.borrow().is_empty(), "applied is for the rows that were saved");
}

#[gpui_kit::test]
fn preview_for_a_custom_target_uses_the_handler(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let mut m = mount(cx, fake.clone());
    m.edit(0, "x");
    m.grid(|grid, cx| grid.open_sql_preview(cx));
    m.wait(|m| m.read(|grid| grid.preview_open()));
    assert_eq!(fake.previews.get(), 1);
    let shown = m.read(|grid| grid.preview_sql().to_owned());
    assert_eq!(shown, fake.statements.join("\n"));
}

/// A cloned pending row carries its source and the columns edited since.
#[gpui_kit::test]
fn new_row_meta_carries_source_and_edited_columns(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let mut m = mount(cx, fake.clone());
    m.grid(|grid, cx| {
        let result = grid.result().clone();
        grid.update_pending(cx, |pending| {
            let source = |row: RowRef| match row {
                RowRef::Source(index) => result.rows.row(index as usize).map(|cell| cell.to_value()).collect(),
                RowRef::New(_) => Vec::new(),
            };
            let baseline =
                |row: u32, col: usize| result.rows.cell(row as usize, col).map_or(Value::Null, |cell| cell.to_value());
            let cloned = pending.clone_rows(&[RowRef::Source(1)], &source, &[false, false, false], &baseline);
            let cloned = cloned.expect("a cloned row");
            pending.set_cell(cloned, 1, json!("edited"), &json!("y"));
            // A blank new row has no source.
            pending.add_rows(1, None, 3).expect("a new row");
        });
    });
    let out = m.commit();
    m.wait(|_| out.borrow().is_some());
    let saves = fake.saves.borrow();
    let changes = &saves[0];
    assert_eq!(changes.new_rows.len(), changes.new_row_meta.len());
    assert_eq!(changes.new_row_meta[0], NewRowMeta { source_index: Some(1), edited_columns: BTreeSet::from([1]) });
    assert_eq!(changes.new_row_meta[1], NewRowMeta::default());
    assert_eq!(changes.new_rows[0][1], json!("edited"));
}

/// Vue's `supportsDataGridTransaction(mongodb)` is the default capability (`transaction: true`), so
/// the custom grid shows Commit / Rollback, not Save / Discard (the brief's test name had it the
/// other way; `UE:375` follows the capability table).
#[gpui_kit::test]
fn custom_save_follows_the_capability_for_commit_or_save_labels(cx: &mut TestAppContext) {
    let mut m = mount(cx, Fake::new());
    assert_eq!(m.read(|grid| grid.save_action_mode()), SaveActionMode::Commit);
    assert!(!m.read(|grid| grid.edit_state().keyless_badge()), "no keyless warning for a collection");
}
