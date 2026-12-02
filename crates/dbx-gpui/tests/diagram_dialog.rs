//! P4.5 Task 5: the ER diagram dialog (`SchemaDiagramDialog.vue`): the load chain, the scope, the derived
//! sets, the actions and the toolbar, over a fake `DiagramBackend` (nothing connects), a temp `Storage` and
//! a `SettingsStore`. Written, not run (runs at Build 4).
//!
//! The metadata futures are polled on the GPUI thread and the saved rows come from `services::runtime()`,
//! so the tests wait in bounded loops (`run_until_parked` does not wait for tokio).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::storage::Storage;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connection_dialog::overlay::OverlayHost;
use dbx_gpui::diagram::dialog::{
    diagram_connections, DiagramDialog, DiagramDialogEvent, DiagramPrefill, OpenTableTarget,
};
use dbx_gpui::diagram::scope::{DiagramBackend, DiagramScopeBackend};
use dbx_gpui::i18n::{t_args, I18n, Locale};
use dbx_gpui::services;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::workspace::title_bar::Toast;
use futures::channel::oneshot;
use futures::future::{FutureExt, LocalBoxFuture};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, size, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{json, Value};
use tempfile::TempDir;

// ---------------------------------------------------------------------------------------------
// Fake backend
// ---------------------------------------------------------------------------------------------

/// Returns `Pending` once (and wakes itself), so sibling futures get polled before it completes.
struct Yield(bool);

impl Future for Yield {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

#[derive(Default)]
struct State {
    databases: RefCell<Option<Result<Vec<String>, String>>>,
    /// database -> its schemas.
    schemas: RefCell<HashMap<String, Vec<String>>>,
    /// metadata schema -> (table name, table type).
    tables: RefCell<HashMap<String, Vec<(String, String)>>>,
    /// table name -> (column, referenced table, referenced column).
    fks: RefCell<HashMap<String, Vec<(String, String, String)>>>,
    columns_fail: RefCell<HashSet<String>>,
    /// `databases`, `schemas:<db>`, `list:<schema>`, `columns:<table>` in the order the futures were polled.
    calls: RefCell<Vec<String>>,
    /// `(metadata_schema, table_name)` of the `columns` calls.
    column_targets: RefCell<Vec<(String, String)>>,
    /// The next `list_tables` call waits for this gate (after it is logged).
    list_gate: RefCell<Option<oneshot::Receiver<()>>>,
    /// The `columns` call of this table waits for the gate.
    columns_gate: RefCell<Option<(String, oneshot::Receiver<()>)>>,
    connect_calls: Cell<usize>,
    /// `ensure_connected` (the loader's connect) fails with this error.
    connect_error: RefCell<Option<String>>,
}

#[derive(Clone, Default)]
struct Fake(Rc<State>);

impl Fake {
    fn with_tables(&self, schema: &str, names: &[&str]) {
        self.0
            .tables
            .borrow_mut()
            .insert(schema.to_string(), names.iter().map(|name| (name.to_string(), "TABLE".to_string())).collect());
    }

    fn with_fk(&self, table: &str, column: &str, ref_table: &str, ref_column: &str) {
        self.0.fks.borrow_mut().entry(table.to_string()).or_default().push((
            column.to_string(),
            ref_table.to_string(),
            ref_column.to_string(),
        ));
    }

    fn with_databases(&self, names: &[&str]) {
        *self.0.databases.borrow_mut() = Some(Ok(names.iter().map(|name| name.to_string()).collect()));
    }

    fn with_schemas(&self, database: &str, names: &[&str]) {
        self.0.schemas.borrow_mut().insert(database.to_string(), names.iter().map(|name| name.to_string()).collect());
    }

    fn hold_list(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        *self.0.list_gate.borrow_mut() = Some(rx);
        tx
    }

    fn hold_columns(&self, table: &str) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        *self.0.columns_gate.borrow_mut() = Some((table.to_string(), rx));
        tx
    }

    fn count(&self, prefix: &str) -> usize {
        self.0.calls.borrow().iter().filter(|call| call.starts_with(prefix)).count()
    }

    fn calls(&self) -> Vec<String> {
        self.0.calls.borrow().clone()
    }
}

fn unsupported<T: 'static>() -> LocalBoxFuture<'static, Result<T, String>> {
    async { Err("unused".to_string()) }.boxed_local()
}

fn column(name: &str, primary_key: bool) -> ColumnInfo {
    serde_json::from_value(json!({
        "name": name, "data_type": "integer", "is_nullable": true, "column_default": null,
        "is_primary_key": primary_key, "is_unique": false, "extra": null, "comment": null,
        "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null
    }))
    .expect("column")
}

fn foreign_key(column: &str, ref_table: &str, ref_column: &str) -> ForeignKeyInfo {
    serde_json::from_value(json!({
        "name": format!("fk_{column}"), "column": column, "ref_table": ref_table, "ref_column": ref_column
    }))
    .expect("foreign key")
}

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        let state = self.0.clone();
        async move {
            state.connect_calls.set(state.connect_calls.get() + 1);
            Yield(false).await;
            state.connect_error.borrow().clone().map_or(Ok(()), Err)
        }
        .boxed_local()
    }

    fn columns(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        let state = self.0.clone();
        let (schema, table) = (t.metadata_schema.clone(), t.table_name.clone());
        async move {
            state.calls.borrow_mut().push(format!("columns:{table}"));
            state.column_targets.borrow_mut().push((schema, table.clone()));
            let gate = {
                let mut slot = state.columns_gate.borrow_mut();
                if slot.as_ref().is_some_and(|(name, _)| *name == table) {
                    slot.take().map(|(_, gate)| gate)
                } else {
                    None
                }
            };
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            Yield(false).await;
            if state.columns_fail.borrow().contains(&table) {
                return Err("columns failed".to_string());
            }
            let mut columns = vec![column("id", true)];
            for (fk_column, _, _) in state.fks.borrow().get(&table).into_iter().flatten() {
                columns.push(column(fk_column, false));
            }
            Ok(columns)
        }
        .boxed_local()
    }

    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        async {
            Yield(false).await;
            Ok(Vec::new())
        }
        .boxed_local()
    }

    fn foreign_keys(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        let state = self.0.clone();
        let table = t.table_name.clone();
        async move {
            Yield(false).await;
            Ok(state
                .fks
                .borrow()
                .get(&table)
                .into_iter()
                .flatten()
                .map(|(column, ref_table, ref_column)| foreign_key(column, ref_table, ref_column))
                .collect())
        }
        .boxed_local()
    }

    fn list_tables(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        let state = self.0.clone();
        let schema = t.metadata_schema.clone();
        async move {
            state.calls.borrow_mut().push(format!("list:{schema}"));
            let gate = state.list_gate.borrow_mut().take();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            Yield(false).await;
            let list = state.tables.borrow().get(&schema).cloned().unwrap_or_default();
            Ok(list
                .into_iter()
                .map(|(name, table_type)| TableInfo {
                    name,
                    table_type,
                    comment: None,
                    parent_schema: None,
                    parent_name: None,
                })
                .collect())
        }
        .boxed_local()
    }

    fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        unsupported()
    }
    fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        unsupported()
    }
    fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        unsupported()
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        unsupported()
    }
    fn partition_status(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        unsupported()
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        unsupported()
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        unsupported()
    }
    fn query(
        &self,
        _: &str,
        _: &str,
        _: String,
        _: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        unsupported()
    }
}

impl DiagramScopeBackend for Fake {
    fn databases(&self, _: &ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.0.clone();
        async move {
            state.calls.borrow_mut().push("databases".to_string());
            Yield(false).await;
            state.databases.borrow().clone().unwrap_or(Ok(Vec::new()))
        }
        .boxed_local()
    }

    fn schemas(&self, _: &str, database: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let state = self.0.clone();
        let database = database.to_string();
        async move {
            state.calls.borrow_mut().push(format!("schemas:{database}"));
            Yield(false).await;
            Ok(state.schemas.borrow().get(&database).cloned().unwrap_or_default())
        }
        .boxed_local()
    }
}

// ---------------------------------------------------------------------------------------------
// Rig and harness
// ---------------------------------------------------------------------------------------------

fn config(id: &str, db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": format!("Conn {id}"), "db_type": db_type, "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config")
}

struct Rig {
    storage: Storage,
    _dir: TempDir,
}

fn block<T>(future: impl Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn rig(cx: &mut TestAppContext) -> Rig {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let storage = services.storage.clone();
    let settings = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).expect("settings");
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
        cx.set_global(services);
        cx.set_global(settings);
    });
    Rig { storage, _dir: dir }
}

impl Rig {
    /// A row as the importer writes it: `ui:` plus the Vue key, the parsed JSON as bytes.
    fn seed(&self, key: &str, value: &Value) {
        block(self.storage.save_state(&format!("ui:{key}"), value.to_string().as_bytes(), "application/json"))
            .expect("seed row");
    }

    fn row(&self, key: &str) -> Option<Value> {
        block(self.storage.load_state(&format!("ui:{key}")))
            .expect("read row")
            .map(|(bytes, _)| serde_json::from_slice(&bytes).expect("json row"))
    }
}

/// The dialog next to the overlay host, as the workspace window carries them.
struct Shell {
    dialog: Entity<DiagramDialog>,
    overlay: Entity<OverlayHost>,
}

impl Render for Shell {
    fn render(&mut self, _: &mut gpui_kit::Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.dialog.clone()).child(self.overlay.clone())
    }
}

struct Harness {
    dialog: Entity<DiagramDialog>,
    cx: VisualTestContext,
    fake: Fake,
    rig: Rig,
    events: Rc<RefCell<Vec<DiagramDialogEvent>>>,
}

fn prefill(connection: &str, database: &str) -> DiagramPrefill {
    DiagramPrefill { connection_id: connection.into(), database: database.into(), ..Default::default() }
}

/// A dialog over `fake` in a 1280x800 window; the load starts at once (the prefill names a connection).
fn open(cx: &mut TestAppContext, fake: Fake, connections: Vec<ConnectionConfig>, prefill: DiagramPrefill) -> Harness {
    let rig = rig(cx);
    open_in(cx, rig, fake, connections, prefill)
}

/// [`open`] over a rig whose rows are already seeded (nothing has read them yet).
fn open_in(
    cx: &mut TestAppContext,
    rig: Rig,
    fake: Fake,
    connections: Vec<ConnectionConfig>,
    prefill: DiagramPrefill,
) -> Harness {
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn DiagramBackend> = Rc::new(fake.clone());
    let window = cx.add_window(move |window, cx| {
        let dialog = cx.new(|cx| DiagramDialog::new(prefill, connections, backend, window, cx));
        *out.borrow_mut() = Some(dialog.clone());
        // The overlay host the danger confirm lands on (the workspace window has one; `modal_queue` drops a
        // prompt when no window hosts it).
        let overlay = OverlayHost::install(window, cx);
        let shell = cx.new(|_| Shell { dialog: dialog.clone(), overlay });
        gpui_kit::component::Root::new(shell, window, cx)
    });
    let dialog = slot.borrow_mut().take().expect("dialog");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let events: Rc<RefCell<Vec<DiagramDialogEvent>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &DiagramDialogEvent, _| sink.borrow_mut().push(event.clone())).detach();
    });
    Harness { dialog, cx, fake, rig, events }
}

impl Harness {
    fn wait(&mut self, mut done: impl FnMut(&DiagramDialog, &gpui_kit::App) -> bool) {
        let dialog = self.dialog.clone();
        for _ in 0..800 {
            self.cx.run_until_parked();
            if self.cx.update(|_, cx| done(dialog.read(cx), cx)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out; calls: {:?}", self.fake.calls());
    }

    /// Nothing is loading any more (the databases, the schemas, the diagram).
    fn settled(&mut self) {
        self.wait(|dialog, _| !dialog.is_loading() && !dialog.is_loading_scope());
    }

    /// A short while for work that must not happen.
    fn idle(&mut self) {
        for _ in 0..30 {
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn read<R>(&mut self, f: impl FnOnce(&DiagramDialog, &gpui_kit::App) -> R) -> R {
        let dialog = self.dialog.clone();
        self.cx.update(|_, cx| f(dialog.read(cx), cx))
    }

    fn update(
        &mut self,
        f: impl FnOnce(&mut DiagramDialog, &mut gpui_kit::Window, &mut gpui_kit::Context<DiagramDialog>),
    ) {
        let dialog = self.dialog.clone();
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| f(dialog, window, cx)));
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn text(&mut self, key: &str, args: &[(&str, &str)]) -> String {
        self.cx.update(|_, cx| t_args(cx, key, args).to_string())
    }

    fn ids(&mut self) -> Vec<String> {
        self.read(|dialog, _| dialog.visible_table_ids())
    }
}

/// users <- orders <- order_items, and an unrelated audit_log, in `public` of a PostgreSQL connection.
fn shop_fake() -> Fake {
    let fake = Fake::default();
    fake.with_databases(&["app", "other"]);
    fake.with_schemas("app", &["audit", "public"]);
    fake.with_tables("public", &["users", "orders", "order_items", "audit_log"]);
    fake.with_fk("orders", "user_id", "users", "id");
    fake.with_fk("order_items", "order_id", "orders", "id");
    fake
}

fn pg() -> Vec<ConnectionConfig> {
    vec![config("c1", "postgres")]
}

// ---------------------------------------------------------------------------------------------
// Scope
// ---------------------------------------------------------------------------------------------

/// `initialize` (`SDD:1613-1648`) and `loadSchemas` (`:1264-1292`): the prefill connection and database,
/// the prefill schema when listed, else `public`, else the first.
#[gpui_kit::test]
fn prefill_selects_connection_database_and_public_schema(cx: &mut TestAppContext) {
    let mut h = open(cx, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    let (connection, database, selected, schemas) = h.read(|dialog, _| {
        (
            dialog.connection_id().to_string(),
            dialog.database().to_string(),
            dialog.selected_schemas().to_vec(),
            dialog.schemas().to_vec(),
        )
    });
    assert_eq!((connection.as_str(), database.as_str()), ("c1", "app"));
    assert_eq!(schemas, ["audit", "public"]);
    assert_eq!(selected, ["public"], "`public` is the default schema");
    assert_eq!(h.ids(), ["audit_log", "order_items", "orders", "users"], "sorted, loaded for `public`");
    assert!(h.fake.0.column_targets.borrow().iter().all(|(schema, _)| schema == "public"));

    // The prefill schema wins when it is listed.
    let mut with_schema = prefill("c1", "app");
    with_schema.schema = Some("audit".into());
    h.update(|dialog, window, cx| dialog.reopen(with_schema, pg(), window, cx));
    h.settled();
    assert_eq!(h.read(|dialog, _| dialog.selected_schemas().to_vec()), ["audit"]);

    // A schema that is not listed falls back to `public`.
    let mut unknown = prefill("c1", "app");
    unknown.schema = Some("nope".into());
    h.update(|dialog, window, cx| dialog.reopen(unknown, pg(), window, cx));
    h.settled();
    assert_eq!(h.read(|dialog, _| dialog.selected_schemas().to_vec()), ["public"]);

    // The first schema when there is no `public`.
    h.fake.with_schemas("app", &["audit", "zeta"]);
    h.update(|dialog, window, cx| dialog.reopen(prefill("c1", "app"), pg(), window, cx));
    h.settled();
    assert_eq!(h.read(|dialog, _| dialog.selected_schemas().to_vec()), ["audit"]);
}

/// `isSchemaAware` false (`SDD:1269-1273`, `:1392`): the database is the schema list and the query schema.
#[gpui_kit::test]
fn non_schema_aware_uses_database_as_query_schema(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    fake.with_tables("app", &["users", "orders"]);
    let mut h = open(cx, fake, vec![config("c1", "mysql")], prefill("c1", "app"));
    h.settled();
    let (selected, query, aware) = h.read(|dialog, _| {
        (dialog.selected_schemas().to_vec(), dialog.query_schemas(), dialog.is_schema_aware_selected())
    });
    assert!(!aware);
    assert_eq!(selected, ["app"]);
    assert_eq!(query, ["app"]);
    assert_eq!(h.fake.count("schemas:"), 0, "no schema list is read");
    assert_eq!(h.fake.count("list:app"), 1);
    assert!(h.fake.0.column_targets.borrow().iter().all(|(schema, _)| schema == "app"), "the raw database name");
    // The persisted rows use the database in the schema slot.
    let key = h.read(|dialog, _| dialog.scope_key()).expect("scope").schema_key;
    assert_eq!(key, "app");
}

/// `sqlConnections` (`SDD:392`): the manifest trait `diagramSql`.
#[test]
fn only_diagram_sql_types_are_listed() {
    let connections = vec![
        config("a", "postgres"),
        config("b", "redis"),
        config("c", "mysql"),
        config("d", "mongodb"),
        config("e", "sqlite"),
    ];
    let listed: Vec<String> = diagram_connections(&connections).into_iter().map(|config| config.id).collect();
    assert_eq!(listed, ["a", "c", "e"]);
}

// ---------------------------------------------------------------------------------------------
// Loading
// ---------------------------------------------------------------------------------------------

/// `loadingText` (`SDD:520`): plain text before the total is known, then `loaded/total` after each batch.
#[gpui_kit::test]
fn loading_text_shows_progress(cx: &mut TestAppContext) {
    let fake = shop_fake();
    fake.with_tables("public", &["t0", "t1", "t2", "t3", "t4", "t5"]);
    let list = fake.hold_list();
    let columns = fake.hold_columns("t0");
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    h.wait(|dialog, _| dialog.is_loading());
    let plain = h.text("diagram.loading", &[]);
    assert_eq!(h.read(|dialog, cx| dialog.loading_text(cx)), Some(plain));

    let _ = list.send(());
    // End-fix (e): `0/6` as soon as the table list is known, while the first batch waits on `t0`.
    let progress = h.text("diagram.loadingProgress", &[("loaded", "0"), ("total", "6")]);
    h.wait(|dialog, cx| dialog.loading_text(cx).as_deref() == Some(progress.as_str()));
    let _ = columns.send(());
    h.settled();
    assert_eq!(h.read(|dialog, cx| dialog.loading_text(cx)), None);
    assert_eq!(h.read(|dialog, _| dialog.loaded_tables_count()), 6);
}

/// `diagram.partialError` (`SDD:1456-1458`): the failed tables are counted, the toast lasts 5000 ms.
#[gpui_kit::test]
fn partial_failure_toast(cx: &mut TestAppContext) {
    let fake = shop_fake();
    fake.0.columns_fail.borrow_mut().extend(["users".to_string(), "audit_log".to_string()]);
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    h.settled();
    let expected = h.text("diagram.partialError", &[("count", "2")]);
    assert_eq!(h.read(|dialog, _| dialog.failed_table_count()), 2);
    assert_eq!(h.read(|dialog, _| dialog.last_toast().cloned()), Some((expected.clone(), 5000)));
    assert_eq!(h.cx.update(|_, cx| Toast::message(cx)).map(|message| message.to_string()), Some(expected));
    assert_eq!(h.read(|dialog, _| dialog.loaded_tables_count()), 4, "a failed table is kept, empty");
}

/// `loadDatabases` (`SDD:1257-1259`): a failing connect toasts the error for 5000 ms and loads nothing.
#[gpui_kit::test]
fn connect_failure_toasts_error_5000(cx: &mut TestAppContext) {
    let fake = shop_fake();
    *fake.0.databases.borrow_mut() = Some(Err("connection refused".to_string()));
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    h.settled();
    assert_eq!(h.read(|dialog, _| dialog.last_toast().cloned()), Some(("connection refused".to_string(), 5000)));
    // No database list; as in Vue (`SDD:1640-1641`) the prefill database is still set and the chain goes on.
    assert!(h.read(|dialog, _| dialog.databases().is_empty()));
    assert_eq!(h.read(|dialog, _| dialog.database().to_string()), "app");
}

/// The `catch` of `loadDiagram` (`SDD:1459-1462`): the loader's connect error toasts for 5000 ms, the
/// loading row goes and nothing is listed.
#[gpui_kit::test]
fn loader_connect_failure_toasts_error_5000(cx: &mut TestAppContext) {
    let fake = shop_fake();
    *fake.0.connect_error.borrow_mut() = Some("refused at connect".to_string());
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    h.settled();
    assert_eq!(h.read(|dialog, _| dialog.last_toast().cloned()), Some(("refused at connect".to_string(), 5000)));
    assert_eq!(h.fake.count("list:"), 0, "nothing is read after a failed connect");
    assert_eq!(h.read(|dialog, _| (dialog.is_loading(), dialog.loaded_tables_count())), (false, 0));
}

/// Closing cancels the load: the sequencer moves on, no batch is issued and nothing lands.
#[gpui_kit::test]
fn closing_cancels_load(cx: &mut TestAppContext) {
    let fake = shop_fake();
    let gate = fake.hold_list();
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    h.wait(|dialog, _| dialog.is_loading());
    let fake = h.fake.clone();
    h.wait(|_, _| fake.count("list:") == 1);

    h.update(|dialog, _, cx| dialog.closed(cx));
    assert!(!h.read(|dialog, _| dialog.is_open()));
    let _ = gate.send(());
    h.idle();
    assert_eq!(h.fake.count("columns:"), 0, "no batch is issued after the close");
    assert_eq!(h.read(|dialog, _| (dialog.is_loading(), dialog.loaded_tables_count())), (false, 0));
    assert!(h.events.borrow().contains(&DiagramDialogEvent::Closed));
}

/// A second load supersedes the first (`SDD:1336-1346`): the first one's result never lands.
#[gpui_kit::test]
fn late_result_after_scope_change_dropped(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    fake.with_schemas("app", &["a", "b"]);
    fake.with_tables("a", &["a_users"]);
    fake.with_tables("b", &["b_orders"]);
    let gate = fake.hold_list();
    let mut with_schema = prefill("c1", "app");
    with_schema.schema = Some("a".into());
    let mut h = open(cx, fake, pg(), with_schema);
    let fake = h.fake.clone();
    h.wait(|_, _| fake.count("list:a") == 1);

    h.update(|dialog, window, cx| dialog.set_selected_schemas(vec!["b".into()], window, cx));
    h.settled();
    assert_eq!(h.ids(), ["b_orders"]);
    let _ = gate.send(());
    h.idle();
    assert_eq!(h.ids(), ["b_orders"], "the first load's tables never land");
    assert_eq!(h.fake.count("columns:a_users"), 0, "and its batches are never issued");
}

/// The loader's own `is_current` checks (review M5): the sequencer moves while the task is alive, the held
/// batch finishes, and nothing lands and no later batch is issued.
#[gpui_kit::test]
fn superseded_load_lands_nothing_and_issues_no_more_batches(cx: &mut TestAppContext) {
    let fake = shop_fake();
    fake.with_tables("public", &["t0", "t1", "t2", "t3", "t4", "t5"]);
    let gate = fake.hold_columns("t0");
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    let probe = h.fake.clone();
    h.wait(move |_, _| probe.count("columns:t0") > 0);
    h.update(|dialog, _, _| dialog.supersede_load());
    let _ = gate.send(());
    h.idle();
    assert_eq!(h.fake.count("columns:t4"), 0, "the second batch is never issued");
    assert_eq!(h.read(|dialog, _| dialog.loaded_tables_count()), 0, "nothing lands");
}

/// `requestRefreshDiagram` / `confirmRefreshDiagram` (`SDD:1603-1611`): the confirmation comes first and a
/// refresh while loading is ignored.
#[gpui_kit::test]
fn refresh_asks_confirmation_and_reloads(cx: &mut TestAppContext) {
    let fake = shop_fake();
    let gate = fake.hold_list();
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    h.wait(|dialog, _| dialog.is_loading());
    h.update(|dialog, _, cx| dialog.request_refresh(cx));
    assert!(!h.read(|dialog, _| dialog.refresh_confirm_pending()), "ignored while loading");
    let _ = gate.send(());
    h.settled();
    assert_eq!(h.fake.count("list:"), 1);

    h.update(|dialog, _, cx| dialog.request_refresh(cx));
    assert!(h.read(|dialog, _| dialog.refresh_confirm_pending()), "the confirm is asked");
    h.idle();
    assert_eq!(h.fake.count("list:"), 1, "nothing reloads before the answer");

    // Cancel: the prompt closes and nothing reloads.
    h.click("danger-confirm-cancel");
    h.idle();
    assert!(!h.read(|dialog, _| dialog.refresh_confirm_pending()), "cancelled");
    assert_eq!(h.fake.count("list:"), 1, "a cancelled confirm never reloads");

    // Confirm through the prompt's button (the ticket path), not `confirm_refresh` directly.
    h.update(|dialog, _, cx| dialog.request_refresh(cx));
    assert!(h.read(|dialog, _| dialog.refresh_confirm_pending()), "asked again");
    h.click("danger-confirm-confirm");
    h.settled();
    assert_eq!(h.fake.count("list:"), 2);
    assert!(!h.read(|dialog, _| dialog.refresh_confirm_pending()));
    assert_eq!(h.read(|dialog, _| dialog.loaded_tables_count()), 4);
}

/// `setSelectedSchemas` (`SDD:1336-1346`): the scope resets and reloads; all schemas key `__all__` and ids
/// are `schema.table`.
#[gpui_kit::test]
fn schema_select_resets_and_reloads(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    fake.with_schemas("app", &["a", "b"]);
    fake.with_tables("a", &["a1"]);
    fake.with_tables("b", &["b1"]);
    let mut with_schema = prefill("c1", "app");
    with_schema.schema = Some("a".into());
    let mut h = open(cx, fake, pg(), with_schema);
    h.settled();
    assert_eq!(h.ids(), ["a1"]);
    assert_eq!(h.read(|dialog, _| dialog.scope_key()).expect("scope").schema_key, "a");

    let gate = h.fake.hold_list();
    h.update(|dialog, window, cx| dialog.set_selected_schemas(vec!["a".into(), "b".into()], window, cx));
    assert!(
        h.read(|dialog, _| dialog.is_loading() && dialog.positions().is_empty() && dialog.loaded_tables_count() == 0)
    );
    let _ = gate.send(());
    h.settled();
    assert_eq!(h.read(|dialog, _| dialog.scope_key()).expect("scope").schema_key, "__all__");
    assert_eq!(h.ids(), ["a.a1", "b.b1"], "multi-schema ids");
    assert_eq!(h.fake.count("list:"), 3, "one list per schema of the second load");

    h.update(|dialog, window, cx| dialog.set_selected_schemas(vec!["b".into()], window, cx));
    h.settled();
    assert_eq!(h.ids(), ["b1"]);
    assert_eq!(h.read(|dialog, _| dialog.scope_key()).expect("scope").schema_key, "b");

    // No schema selected: not ready, nothing loads.
    let before = h.fake.count("list:");
    h.update(|dialog, window, cx| dialog.set_selected_schemas(Vec::new(), window, cx));
    h.idle();
    assert_eq!(h.fake.count("list:"), before);
    assert!(!h.read(|dialog, _| dialog.diagram_ready()));
}

// ---------------------------------------------------------------------------------------------
// Derived sets and actions
// ---------------------------------------------------------------------------------------------

/// `visibleTables` with a search (`SDD:443-455`) and the counts of the toolbar badges.
#[gpui_kit::test]
fn search_filters_tables_and_counts(cx: &mut TestAppContext) {
    let mut h = open(cx, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    assert_eq!(h.read(|dialog, _| (dialog.tables_count(), dialog.relationships_count())), (4, 2));

    h.update(|dialog, _, cx| dialog.set_search("order", cx));
    assert_eq!(h.ids(), ["order_items", "orders"]);
    assert_eq!(h.read(|dialog, _| (dialog.tables_count(), dialog.relationships_count())), (2, 1));
    // `filterDiagramTables` also matches foreign keys' `ref_table`, so "orders" would keep `order_items`.
    h.update(|dialog, _, cx| dialog.set_search("  ORDER_ITEMS ", cx));
    assert_eq!(h.ids(), ["order_items"], "trimmed and case-insensitive");
    h.update(|dialog, _, cx| dialog.set_search("zzz", cx));
    assert_eq!(h.read(|dialog, _| (dialog.tables_count(), dialog.loaded_tables_count())), (0, 4));
    h.update(|dialog, _, cx| dialog.set_search("", cx));
    assert_eq!(h.read(|dialog, _| dialog.tables_count()), 4);
}

/// `relatedTableNames` (`SDD:429-441`) and the Related / All Tables button (`DT:182`).
#[gpui_kit::test]
fn related_scope_toggle_for_focus_table(cx: &mut TestAppContext) {
    let mut focus = prefill("c1", "app");
    focus.table_name = Some("orders".into());
    let mut h = open(cx, shop_fake(), pg(), focus);
    h.settled();
    assert!(h.read(|dialog, _| dialog.has_focus_table()));
    assert_eq!(h.ids(), ["order_items", "orders", "users"], "the focus table and its neighbours");
    h.update(|dialog, _, cx| dialog.toggle_show_all_tables(cx));
    assert_eq!(h.read(|dialog, _| dialog.tables_count()), 4, "All Tables");
    h.update(|dialog, _, cx| dialog.toggle_show_all_tables(cx));
    assert_eq!(h.read(|dialog, _| dialog.tables_count()), 3);
    // A search shows every match, whatever the scope.
    h.update(|dialog, _, cx| dialog.set_search("audit", cx));
    assert_eq!(h.ids(), ["audit_log"]);

    // Several focus names are exactly the focus.
    let mut several = prefill("c1", "app");
    several.table_name = Some("users".into());
    several.table_names = vec!["users".into(), "audit_log".into()];
    h.update(|dialog, window, cx| dialog.reopen(several, pg(), window, cx));
    h.settled();
    assert_eq!(h.ids(), ["audit_log", "users"]);
    h.update(|dialog, _, cx| dialog.toggle_show_all_tables(cx));
    assert_eq!(h.read(|dialog, _| dialog.tables_count()), 4);

    // No focus: no button, every table.
    h.update(|dialog, window, cx| dialog.reopen(prefill("c1", "app"), pg(), window, cx));
    h.settled();
    assert!(!h.read(|dialog, _| dialog.has_focus_table()));
    assert_eq!(h.read(|dialog, _| dialog.tables_count()), 4);
}

/// `copyJoinSql` (`SDD:1227-1238`).
#[gpui_kit::test]
fn copy_sql_blank_toasts_and_nonblank_copies(cx: &mut TestAppContext) {
    // No relationship: blank SQL.
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    fake.with_schemas("app", &["public"]);
    fake.with_tables("public", &["a", "b"]);
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    h.settled();
    assert!(h.read(|dialog, _| dialog.join_sql()).trim().is_empty());
    h.update(|dialog, _, cx| dialog.copy_join_sql(cx));
    let blank = h.text("diagram.noJoinSql", &[]);
    assert_eq!(h.read(|dialog, _| dialog.last_toast().cloned()), Some((blank, 3000)));

    let mut h = open_shop_again(cx);
    let sql = h.read(|dialog, _| dialog.join_sql());
    assert!(sql.contains("JOIN"), "{sql}");
    h.update(|dialog, _, cx| dialog.copy_join_sql(cx));
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some(sql.as_str()));
    let toast = h.text("grid.copied", &[]);
    assert_eq!(h.read(|dialog, _| dialog.last_toast().cloned()), Some((toast, 2000)));
}

fn open_shop_again(cx: &mut TestAppContext) -> Harness {
    let mut h = open(cx, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    h
}

/// `openTableData` (`SDD:672-686`, R8): a schema only for a schema-aware connection; the table by id or
/// bare name; `tableType` is `TABLE`.
#[gpui_kit::test]
fn open_table_emits_target_for_schema_aware_and_not(cx: &mut TestAppContext) {
    let mut h = open(cx, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    h.update(|dialog, _, cx| dialog.open_table("orders", cx));
    let target = |schema: Option<&str>, table: &str| {
        DiagramDialogEvent::OpenTable(OpenTableTarget {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: schema.map(str::to_string),
            catalog: None,
            table_name: table.into(),
            table_type: "TABLE".into(),
            column_name: None,
        })
    };
    assert_eq!(h.events.borrow().last().cloned(), Some(target(Some("public"), "orders")));
    // An unknown name still opens, with the selected schema.
    h.update(|dialog, _, cx| dialog.open_table("ghost", cx));
    assert_eq!(h.events.borrow().last().cloned(), Some(target(Some("public"), "ghost")));
    // Multi-schema: the id `s.t` finds the table and its own schema.
    h.fake.with_schemas("app", &["audit", "public"]);
    h.fake.with_tables("audit", &["trail"]);
    h.update(|dialog, window, cx| dialog.set_selected_schemas(vec!["audit".into(), "public".into()], window, cx));
    h.settled();
    h.update(|dialog, _, cx| dialog.open_table("audit.trail", cx));
    assert_eq!(h.events.borrow().last().cloned(), Some(target(Some("audit"), "trail")));

    // A connection that is not schema-aware: no schema.
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    fake.with_tables("app", &["users"]);
    let mut m = open(cx, fake, vec![config("c1", "mysql")], prefill("c1", "app"));
    m.settled();
    m.update(|dialog, _, cx| dialog.open_table("users", cx));
    assert_eq!(m.events.borrow().last().cloned(), Some(target(None, "users")));
}

// ---------------------------------------------------------------------------------------------
// Layout and storage
// ---------------------------------------------------------------------------------------------

const POSITIONS_ROW: &str = "dbx:diagram:positions:v1:c1:app:public";
const LAYERS_ROW: &str = "dbx:diagram:layers:v1:c1:app:public";

/// `restoreOrInitializeLayout` (`SDD:1474-1498`): saved positions are used as they are (no layout), saved
/// layers load, and the view fits.
#[gpui_kit::test]
fn positions_and_layers_restored_from_rows(cx: &mut TestAppContext) {
    // The rows exist before the dialog (and so before any read or cache of them), as in `load_reads_imported_rows`.
    let rig = rig(cx);
    rig.seed(POSITIONS_ROW, &json!({"users": {"x": 10, "y": 20}, "orders": {"x": 500, "y": 20}}));
    rig.seed(
        LAYERS_ROW,
        &json!([{"id": "l1", "name": "Core", "color": "#3b82f6", "tableNames": ["users"], "collapsed": false,
                  "visible": true, "layoutMode": "free", "position": {"x": 0, "y": 0}, "width": 400, "height": 300}]),
    );
    let mut h = open_in(cx, rig, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    let (users, orders, layers, runs, fits) = h.read(|dialog, _| {
        (
            dialog.positions().get("users").copied(),
            dialog.positions().get("orders").copied(),
            dialog.layers().to_vec(),
            dialog.layout_runs(),
            dialog.fit_requests(),
        )
    });
    assert_eq!((users.map(|p| (p.x, p.y)), orders.map(|p| (p.x, p.y))), (Some((10., 20.)), Some((500., 20.))));
    assert_eq!(layers.len(), 1);
    assert_eq!((layers[0].id.as_str(), layers[0].name.as_str()), ("l1", "Core"));
    assert_eq!(runs, 0, "no layout is recomputed");
    assert_eq!(fits, 1, "the view fits");
    // The tables without a saved position were placed (`fillMissingTablePositions`).
    assert!(h.read(
        |dialog, _| dialog.positions().contains_key("order_items") && dialog.positions().contains_key("audit_log")
    ));
}

/// `diagramPaneWidth` (`SDD:85-93`, review M1): the first layout runs before the canvas is mounted, so it wraps
/// at the dialog width (94 % of 1280) less the open Layers panel, not at the window-less-360 fallback (920).
#[gpui_kit::test]
fn first_layout_wraps_at_the_mounted_pane_width(cx: &mut TestAppContext) {
    let mut h = open(cx, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    let width = h.read(|dialog, _| dialog.last_pane_width());
    assert!(width > 960. && width < 1203.2, "the pane is the dialog less the panel, got {width}");
}

/// `applyInitialLayerAwareLayout` + `persistDraftAndLayers` (`SDD:1546-1601`, `:693-700`): with no saved
/// positions the layout runs and the positions and layers rows are written.
#[gpui_kit::test]
fn initial_layout_persisted_when_no_saved_positions(cx: &mut TestAppContext) {
    let mut h = open(cx, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    let (runs, fits, positions) =
        h.read(|dialog, _| (dialog.layout_runs(), dialog.fit_requests(), dialog.positions().len()));
    assert_eq!((runs, fits, positions), (1, 1, 4));
    h.cx.update(|_, cx| cx.global::<SettingsStore>().flush()).expect("flush settings");
    let row = h.rig.row(POSITIONS_ROW).expect("positions row");
    let names: Vec<&str> = row.as_object().expect("object").keys().map(String::as_str).collect();
    assert_eq!(names, ["audit_log", "order_items", "orders", "users"]);
    assert!(h.rig.row(LAYERS_ROW).is_some(), "the layers row is written too");
    // Only positions and layers are ever written (R2).
    assert!(h.rig.row("dbx:diagram:relationships:v1:c1:app:public").is_none());
    assert!(h.rig.row("dbx:diagram:draft-tables:v1:c1:app:public").is_none());
}

/// R2: the importer's other diagram rows (relationships, drafts, live patches, match settings) are read-only
/// here: a load that lays out and persists leaves them byte-equal.
#[gpui_kit::test]
fn imported_rows_survive_a_load_untouched(cx: &mut TestAppContext) {
    let rig = rig(cx);
    let seeded = [
        ("dbx:diagram:relationships:v1:c1:app:public", json!([{"id": "r1", "sourceTable": "orders"}])),
        ("dbx:diagram:draft-tables:v1:c1:app:public", json!({"tables": [{"name": "draft"}]})),
        ("dbx:diagram:live-patches:v1:c1:app:public", json!({"orders": {"columns": []}})),
        ("dbx:diagram:match-enabled", json!(true)),
    ];
    for (key, value) in &seeded {
        rig.seed(key, value);
    }
    let mut h = open_in(cx, rig, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    h.cx.update(|_, cx| cx.global::<SettingsStore>().flush()).expect("flush settings");
    assert!(h.rig.row(POSITIONS_ROW).is_some(), "the load did persist its own rows");
    for (key, value) in &seeded {
        assert_eq!(h.rig.row(key).as_ref(), Some(value), "{key} is untouched");
    }
}

// ---------------------------------------------------------------------------------------------
// Toolbar
// ---------------------------------------------------------------------------------------------

/// R4: New table, Sync to database, Model Relationships, Auto Layout and Engineering ER are drawn and do
/// nothing; Copy SQL is disabled while the SQL is blank; the Layers toggle works.
#[gpui_kit::test]
fn disabled_buttons_follow_r4(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    fake.with_schemas("app", &["public"]);
    fake.with_tables("public", &["a", "b"]);
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    // Wide enough for every toolbar button to sit inside the window.
    h.cx.simulate_resize(size(px(2400.), px(900.)));
    h.settled();
    h.cx.run_until_parked();
    let (runs, fits, layers) =
        h.read(|dialog, _| (dialog.layout_runs(), dialog.fit_requests(), dialog.show_layers_panel()));
    for selector in [
        "diagram-create-table",
        "diagram-sync",
        "diagram-model-relationships",
        "diagram-auto-layout",
        "diagram-mode-engineering",
        "diagram-copy-sql",
    ] {
        h.click(selector);
    }
    // The enabled state itself (review M4), not only the absence of a reaction.
    for id in [
        "diagram-create-table",
        "diagram-sync",
        "diagram-model-relationships",
        "diagram-auto-layout",
        "diagram-mode-engineering",
        "diagram-copy-sql",
    ] {
        assert!(!h.read(|dialog, _| dialog.toolbar_enabled(id)), "{id} is disabled");
    }
    for id in ["diagram-layers", "diagram-export", "diagram-refresh", "diagram-zoom-in", "diagram-zoom-out"] {
        assert!(h.read(|dialog, _| dialog.toolbar_enabled(id)), "{id} is enabled when ready");
    }
    assert_eq!(h.read(|dialog, _| dialog.last_toast().cloned()), None, "no handler ran, not even Copy SQL");
    assert_eq!(h.read(|dialog, _| (dialog.layout_runs(), dialog.fit_requests())), (runs, fits));
    // Table View is the only mode and it is drawn.
    assert!(h.cx.debug_bounds("diagram-mode-table").is_some());

    // The Layers toggle is live while ready.
    h.click("diagram-layers");
    assert_eq!(h.read(|dialog, _| dialog.show_layers_panel()), !layers);
    h.click("diagram-layers");
    assert_eq!(h.read(|dialog, _| dialog.show_layers_panel()), layers);

    // The search box clears with its button.
    h.update(|dialog, _, cx| dialog.set_search("a", cx));
    h.click("diagram-search-clear");
    assert_eq!(h.read(|dialog, _| dialog.search_text().to_string()), "");

    // The empty states: the title and the counts exist.
    assert!(
        h.cx.debug_bounds("diagram-tables-count").is_some()
            && h.cx.debug_bounds("diagram-relationships-count").is_some()
    );
}

/// `selectedConnection?.name` (`DT:95-99`, review M2): `db2` is offered View Diagram but is not in the select's
/// list, and its trigger still names the connection.
#[gpui_kit::test]
fn trigger_names_a_connection_outside_the_select_list(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    let mut h = open(cx, fake, vec![config("c9", "db2")], prefill("c9", "app"));
    h.settled();
    h.cx.run_until_parked();
    assert_eq!(h.read(|dialog, cx| dialog.connection_trigger_text(cx)), "Conn c9");
}

/// `canCreateDraftTable` (`SDD:2144-2150`, review M7): an empty schema of a capable type draws the (disabled)
/// Create table button; an incapable type keeps the "not supported" text.
#[gpui_kit::test]
fn empty_hint_follows_the_create_table_capability(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    fake.with_schemas("app", &["public"]);
    fake.with_tables("public", &[]);
    let mut h = open(cx, fake, pg(), prefill("c1", "app"));
    h.settled();
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("diagram-empty-hint").is_some());
    assert!(h.cx.debug_bounds("diagram-empty-create-table").is_some(), "PostgreSQL can create a table");
    assert!(h.cx.debug_bounds("diagram-empty-create-unsupported").is_none());
}

#[gpui_kit::test]
fn empty_hint_keeps_the_unsupported_text_for_incapable_types(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.with_databases(&["app"]);
    fake.with_tables("app", &[]);
    let mut h = open(cx, fake, vec![config("c2", "influxdb")], prefill("c2", "app"));
    h.settled();
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("diagram-empty-create-unsupported").is_some(), "InfluxDB cannot");
    assert!(h.cx.debug_bounds("diagram-empty-create-table").is_none());
}
