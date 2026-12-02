//! Shared harness of the live structure-editor tests (`structure_ui_sqlite.rs`, `structure_ui_servers.rs`):
//! a real `StructureEditor` (`CoreStructureBackend`, `CoreApplyPorts`) over temp services, an in-memory
//! secret store and a real connection `c1`. No real DBX data, no Keychain.

#![allow(dead_code)]

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::types::ColumnInfo;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::executor::{Executor, QueryTarget};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::structure::draft::{ColumnDraft, StructureDraftState};
use dbx_gpui::structure::metadata::{FacetCache, StructureTarget};
use dbx_gpui::structure_editor::state::EditorContext;
use dbx_gpui::structure_editor::tab::InitialTabRequest;
use dbx_gpui::structure_editor::{StructureEditor, StructureEditorEvent};
use dbx_gpui::table_data::meta::TableMetaCache;
use futures::future::BoxFuture;
use gpui_kit::{px, size, App, AppContext as _, Context, Entity, TestAppContext, VisualTestContext, Window};
use serde_json::{json, Value};
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };

pub struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

pub struct Fixture {
    pub dir: TempDir,
    pub services: Services,
    pub executor: Executor,
    pub config: ConnectionConfig,
}

pub fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

/// Runs `future` on the dbx-core runtime (a worker thread, big stack) and waits for it.
pub fn on_runtime<T: Send + 'static>(future: impl std::future::Future<Output = T> + Send + 'static) -> T {
    let runtime = services::runtime().expect("runtime");
    runtime.block_on(runtime.spawn(future)).expect("runtime task")
}

fn open_services(dir: &Path) -> Services {
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    services::open_with_secrets(AppPaths::at(dir.join("data")), store).expect("services")
}

fn connect(dir: TempDir, services: Services, config: ConnectionConfig) -> Fixture {
    block(services.connections().upsert(config.clone())).expect("save connection");
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    block(executor.ensure_connected(&config.id)).expect("connect");
    Fixture { dir, services, executor, config }
}

/// A temp data dir and a saved native SQLite connection `c1` on `<dir>/main.sqlite`, connected.
pub fn sqlite_fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let services = open_services(dir.path());
    let file = dir.path().join("main.sqlite");
    std::fs::File::create(&file).expect("create the sqlite file");
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Live SQLite", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config");
    connect(dir, services, config)
}

/// The URL in `var`, or `None` (and a skip note) when it is unset.
pub fn server_url(var: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(url) if !url.trim().is_empty() => Some(url),
        _ => {
            eprintln!("skipped: {var} is not set");
            None
        }
    }
}

/// The config the connection dialog builds from a pasted Connection URL, saved as `c1` and connected.
pub fn server_fixture(url: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let services = open_services(dir.path());
    let mut form = ConnectionForm::new_default(GLOBAL, false);
    form.url_input = url.to_string();
    form.apply_url().unwrap_or_else(|error| panic!("the URL does not parse: {error}"));
    let mut random = || 7u32;
    let config = connection_config_for_submit(&form, "c1", &mut random)
        .unwrap_or_else(|error| panic!("submit: {error:?}"))
        .config;
    connect(dir, services, config)
}

pub fn query_target(database: &str, schema: Option<&str>) -> QueryTarget {
    QueryTarget {
        connection_id: "c1".into(),
        database: database.into(),
        schema: schema.map(str::to_string),
        catalog: None,
    }
}

/// Runs `sql` as a script; panics with the error.
pub fn script(f: &Fixture, database: &str, sql: &str) {
    block(f.executor.execute_script(&query_target(database, None), sql.to_string()))
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

/// The first column of the first row of `sql`, as text.
pub fn scalar(f: &Fixture, database: &str, sql: &str) -> String {
    let result = block(f.executor.query_rows(&query_target(database, None), sql.to_string(), Some(1)))
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
    match result.rows.first().and_then(|row| row.first()) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// `dbx_core::schema::get_columns_core` of one table.
pub fn table_columns(f: &Fixture, database: &str, schema: &str, table: &str) -> Vec<ColumnInfo> {
    let state = f.services.state.clone();
    let (database, schema, table) = (database.to_string(), schema.to_string(), table.to_string());
    on_runtime(async move { dbx_core::schema::get_columns_core(&state, "c1", &database, &schema, &table).await })
        .expect("columns")
}

/// Runs the closure when dropped (also when an assertion fails).
pub struct Cleanup<'a>(pub Box<dyn FnMut() + 'a>);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// A new column draft, as Add Column then typing makes it.
pub fn new_column(name: &str, data_type: &str, primary: bool) -> ColumnDraft {
    serde_json::from_value(json!({
        "id": format!("new:{name}"), "name": name, "dataType": data_type, "isNullable": !primary,
        "isPrimaryKey": primary,
    }))
    .expect("column draft")
}

/// A real editor in a 1280x800 window.
pub struct Live {
    pub editor: Entity<StructureEditor>,
    pub cx: VisualTestContext,
    pub events: Rc<RefCell<Vec<String>>>,
}

/// An editor of `table` (`""` = create mode) on `c1`, built as the workspace builds it
/// (`StructureEditor::new` over the core backend and apply ports), and started.
pub fn open_editor(cx: &mut TestAppContext, f: &Fixture, database: &str, schema: Option<&str>, table: &str) -> Live {
    cx.executor().allow_parking();
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        cx.set_global(EditorSettingsView::defaults());
    });
    let target = StructureTarget::from_config(&f.config, database, None, schema, table);
    let ctx = EditorContext::new(target, f.config.clone(), false);
    let (services, executor) = (f.services.clone(), f.executor.clone());
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let editor = cx.new(|cx| {
            StructureEditor::new(
                "live".into(),
                ctx,
                InitialTabRequest::default(),
                None,
                services,
                executor,
                FacetCache::default(),
                TableMetaCache::new(),
                window,
                cx,
            )
        });
        *out.borrow_mut() = Some(editor.clone());
        gpui_kit::component::Root::new(editor, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let events: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&editor, move |_, event: &StructureEditorEvent, _| {
            sink.borrow_mut().push(match event {
                StructureEditorEvent::DraftChanged(Value::Null) => "draft:null".to_string(),
                StructureEditorEvent::DraftChanged(_) => "draft".to_string(),
                StructureEditorEvent::Saved { comment_changed } => format!("saved:{comment_changed}"),
                StructureEditorEvent::Close => "close".to_string(),
                StructureEditorEvent::OpenSettings { .. } => "open-settings".to_string(),
            });
        })
        .detach();
    });
    let mut live = Live { editor, cx, events };
    live.update(|editor, window, cx| editor.ensure_started(window, cx));
    live
}

impl Live {
    /// Polls `done` while the runtime works (real I/O: `run_until_parked` does not wait for it).
    pub fn wait(&mut self, what: &str, mut done: impl FnMut(&StructureEditor, &App) -> bool) {
        let editor = self.editor.clone();
        for _ in 0..3_000 {
            self.cx.run_until_parked();
            if self.cx.update(|_, cx| done(editor.read(cx), cx)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let error = self.read(|editor, _| editor.state().error_message.clone());
        panic!("timed out waiting for {what} (error bar: {error:?})");
    }

    pub fn wait_loaded(&mut self) {
        self.wait("the structure load", |editor, _| !editor.state().loading && !editor.state().secondary.any());
    }

    pub fn read<R>(&mut self, f: impl FnOnce(&StructureEditor, &App) -> R) -> R {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| f(editor.read(cx), cx))
    }

    pub fn update(&mut self, f: impl FnOnce(&mut StructureEditor, &mut Window, &mut Context<StructureEditor>)) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| f(editor, window, cx)));
        self.cx.run_until_parked();
    }

    /// A draft change the way the grid and the header make one.
    pub fn edit(&mut self, f: impl FnOnce(&mut StructureDraftState)) {
        self.update(|editor, window, cx| editor.update_draft(f, window, cx));
    }

    /// The 300 ms debounce, then the settled preview (a rebuild plan is read from the database).
    pub fn settle(&mut self) -> Vec<String> {
        self.cx.executor().advance_clock(Duration::from_millis(300));
        self.wait("the SQL preview", |editor, _| !editor.state().preview.pending && !editor.state().preview.loading);
        self.read(|editor, _| editor.state().preview.statements.clone())
    }

    /// Apply (`applyChanges`), then until it and its post-save refresh finished; the result.
    pub fn apply(&mut self) -> bool {
        let done: Rc<RefCell<Option<bool>>> = Rc::default();
        let sink = done.clone();
        let editor = self.editor.clone();
        self.cx.update(|window, cx| {
            let task = editor.update(cx, |editor, cx| editor.apply_changes(window, cx));
            cx.spawn(async move |_| {
                let saved = task.await;
                *sink.borrow_mut() = Some(saved);
            })
            .detach();
        });
        self.wait("the apply", |_, _| done.borrow().is_some());
        let saved = done.borrow().unwrap_or(false);
        saved
    }

    pub fn names(&mut self) -> Vec<String> {
        self.read(|editor, _| editor.state().draft.columns.iter().map(|column| column.name.clone()).collect())
    }

    pub fn error(&mut self) -> String {
        self.read(|editor, _| editor.state().error_message.clone())
    }
}
