//! P4.5 Task 6: the layer operations, the history, the layers panel, the minimap, the zoom controls, the
//! keys and fullscreen of the ER diagram dialog. Written, not run (runs at Build 4). The dialog tests use
//! the same fake `DiagramBackend`, temp `Storage` and `SettingsStore` as `diagram_dialog.rs`.
//!
//! The metadata futures are polled on the GPUI thread and the saved rows come from `services::runtime()`,
//! so the tests wait in bounded loops (`run_until_parked` does not wait for tokio).
#![allow(dead_code, unused_imports)]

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
use dbx_gpui::diagram::dialog::{
    diagram_connections, DiagramDialog, DiagramDialogEvent, DiagramPrefill, OpenTableTarget,
};
use dbx_gpui::diagram::minimap::{MINIMAP_PAD_X, MINIMAP_PAD_Y};
use dbx_gpui::diagram::scope::{DiagramBackend, DiagramScopeBackend};
use dbx_gpui::i18n::{t_args, I18n, Locale};
use dbx_gpui::services;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::structure::metadata::{StructureMetadataBackend, StructureTarget};
use dbx_gpui::workspace::title_bar::Toast;
use futures::channel::oneshot;
use futures::future::{FutureExt, LocalBoxFuture};
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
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
        gpui_kit::component::Root::new(dialog, window, cx)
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

use dbx_gpui::diagram::geometry::CARD_WIDTH;
use dbx_gpui::diagram::history::{DiagramHistory, HistorySnapshot, MAX_HISTORY};
use dbx_gpui::diagram::layer_ops::{
    add_layer, add_tables_to_layer, available_tables, layer_color_for_table, matches_add_table_filter,
    move_table_to_layer, other_layer_tables, remove_layer, remove_table_from_layer, rename_layer, RenameError,
};
use dbx_gpui::diagram::model::{DiagramLayer, DiagramPosition, DiagramTable, LayerLayoutMode, LAYER_COLORS};
use dbx_gpui::widgets::canvas::ViewPoint;
use gpui_kit::{point, MouseButton, ScrollDelta, ScrollEvent, TouchPhase};

const LAYERS_ROW: &str = "dbx:diagram:layers:v1:c1:app:public";

// ---------------------------------------------------------------------------------------------
// Pure: the layer operations and the history
// ---------------------------------------------------------------------------------------------

fn pos(x: f64, y: f64) -> DiagramPosition {
    DiagramPosition { x, y }
}

fn table(name: &str, schema: Option<&str>) -> DiagramTable {
    DiagramTable {
        name: name.to_string(),
        schema: schema.map(str::to_string),
        columns: Vec::new(),
        foreign_keys: Vec::new(),
        indexes: Vec::new(),
    }
}

fn push_layer(layers: &mut Vec<DiagramLayer>, now: u64) -> String {
    add_layer(layers, None, pos(40., 40.), (240., 52.), now, 36).id.clone()
}

/// `getNextLayerName`, `getNextColor`, `addLayer` collapsing the others (`layer-store.ts:6-80`).
#[test]
fn add_layer_names_colours_and_collapses_others() {
    let mut layers = Vec::new();
    let first = add_layer(&mut layers, None, pos(40., 40.), (240., 52.), 1000, 36).clone();
    assert_eq!(first.name, "Layer 1");
    assert_eq!(first.color, LAYER_COLORS[0]);
    assert_eq!(first.id, "layer-1000-10", "layer-{{now}}-{{random in base 36}}");
    assert_eq!(first.layout_mode, LayerLayoutMode::Auto);
    assert!(first.visible && !first.collapsed && first.table_names.is_empty());
    assert_eq!((first.position, first.width, first.height), (Some(pos(40., 40.)), Some(240.), Some(52.)));

    let second = add_layer(&mut layers, None, pos(300., 40.), (240., 52.), 1001, 1).clone();
    assert_eq!((second.name.as_str(), second.color.as_str()), ("Layer 2", LAYER_COLORS[1]));
    assert!(layers[0].collapsed, "every other layer collapses");
    assert!(!layers[1].collapsed);

    // The next name is the highest `Layer N` plus one, so a gap is not refilled.
    let id = layers[1].id.clone();
    rename_layer(&mut layers, &id, "Layer 5").expect("rename");
    push_layer(&mut layers, 1002);
    assert_eq!(layers[2].name, "Layer 6");
    // A custom name is used as given.
    let named = add_layer(&mut layers, Some("Orders".into()), pos(0., 0.), (1., 1.), 1003, 2).clone();
    assert_eq!(named.name, "Orders");

    // Colours: the first unused one; with all eight used, `colors[count % 8]`.
    while layers.len() < 8 {
        let now = 2000 + layers.len() as u64;
        push_layer(&mut layers, now);
    }
    let mut colours: Vec<&str> = layers.iter().map(|layer| layer.color.as_str()).collect();
    colours.sort_unstable();
    let mut palette = LAYER_COLORS.to_vec();
    palette.sort_unstable();
    assert_eq!(colours, palette, "eight layers use eight different colours");
    let ninth = push_layer(&mut layers, 3000);
    let color = layers.iter().find(|layer| layer.id == ninth).map(|layer| layer.color.clone()).expect("ninth");
    assert_eq!(color, LAYER_COLORS[8 % 8]);
}

/// `handleRenameLayer` (`LayerPanel.vue:231-267`): blank, length, characters, another layer's name, same name.
#[test]
fn rename_rules() {
    let mut layers = Vec::new();
    let a = push_layer(&mut layers, 1);
    let b = push_layer(&mut layers, 2);
    assert_eq!(rename_layer(&mut layers, &a, "   "), Err(RenameError::Empty));
    assert_eq!(rename_layer(&mut layers, &a, &"a".repeat(51)), Err(RenameError::TooLong));
    assert_eq!(rename_layer(&mut layers, &a, "!x"), Err(RenameError::Invalid));
    assert_eq!(rename_layer(&mut layers, &a, "_x"), Err(RenameError::Invalid), "must start with a letter or digit");
    assert_eq!(rename_layer(&mut layers, &a, "Layer 2"), Err(RenameError::Exists), "layer b is `Layer 2`");
    assert_eq!(rename_layer(&mut layers, &a, "Layer 1"), Err(RenameError::Unchanged));
    assert_eq!(layers[0].name, "Layer 1", "a failed rename changes nothing");
    assert_eq!(rename_layer(&mut layers, &a, &"a".repeat(50)), Ok(()), "50 is the longest name");
    assert_eq!(rename_layer(&mut layers, &a, "Café_1.a"), Ok(()));
    assert_eq!(layers[0].name, "Café_1.a");
    assert_eq!(rename_layer(&mut layers, &a, "  订单 层-2  "), Ok(()));
    assert_eq!(layers[0].name, "订单 层-2", "trimmed; CJK letters and inner spaces are fine");
    assert_eq!(rename_layer(&mut layers, "nope", "Valid"), Err(RenameError::Empty), "an unknown layer cancels");
    // Messages: only the three real errors toast.
    assert_eq!(RenameError::TooLong.toast_key(), Some("diagram.layerNameTooLong"));
    assert_eq!(RenameError::Invalid.toast_key(), Some("diagram.layerNameInvalid"));
    assert_eq!(RenameError::Exists.toast_key(), Some("diagram.layerNameExists"));
    assert_eq!((RenameError::Empty.toast_key(), RenameError::Unchanged.toast_key()), (None, None));
    let _ = b;
}

/// `handleAddSelectedTables` (`LayerPanel.vue:162-181`): a table leaves every layer that lists it (by key or
/// bare name) before it joins the target.
#[test]
fn add_tables_moves_from_other_layer() {
    let tables = vec![table("users", None), table("orders", None)];
    let mut layers = Vec::new();
    let a = push_layer(&mut layers, 1);
    let b = push_layer(&mut layers, 2);
    layers[0].table_names = vec!["users".into()];
    layers[1].table_names = vec!["orders".into()];
    add_tables_to_layer(&mut layers, &b, &["users".to_string()], &tables, false);
    assert!(layers[0].table_names.is_empty(), "left layer a");
    assert_eq!(layers[1].table_names, ["orders", "users"]);
    // The same table twice is listed once.
    add_tables_to_layer(&mut layers, &b, &["users".to_string()], &tables, false);
    assert_eq!(layers[1].table_names, ["orders", "users"]);

    // Multi-schema: the key is `schema.name`; a layer that still lists the bare name loses it too.
    let tables = vec![table("users", Some("public")), table("orders", Some("sales"))];
    layers[0].table_names = vec!["users".into()];
    layers[1].table_names = vec!["public.users".into()];
    add_tables_to_layer(&mut layers, &a, &["public.users".to_string()], &tables, true);
    assert_eq!(layers[0].table_names, ["public.users"]);
    assert!(layers[1].table_names.is_empty());

    // The store operations on their own.
    move_table_to_layer(&mut layers, "public.users", &b);
    assert!(layers[0].table_names.is_empty());
    assert_eq!(layers[1].table_names, ["public.users"]);
    remove_table_from_layer(&mut layers, &b, "public.users");
    assert!(layers[1].table_names.is_empty());
    remove_layer(&mut layers, &a);
    assert_eq!(layers.len(), 1);
    remove_layer(&mut layers, "nope");
    assert_eq!(layers.len(), 1);
}

fn snapshot(n: usize) -> HistorySnapshot {
    HistorySnapshot { positions: [("t".to_string(), pos(n as f64, 0.))].into_iter().collect(), layers: Vec::new() }
}

/// `pushHistory` (`graph-store.ts:55-62`): oldest dropped past 50, the redo stack cleared.
#[test]
fn history_caps_at_50_and_push_clears_redo() {
    let mut history = DiagramHistory::default();
    for n in 0..60 {
        history.push(snapshot(n));
    }
    assert_eq!(MAX_HISTORY, 50);
    assert_eq!(history.undo_len(), 50);
    // The newest comes back first; the oldest kept one is #10.
    let mut last = None;
    let mut current = snapshot(99);
    while let Some(previous) = history.undo(current.clone()) {
        last = Some(previous.clone());
        current = previous;
    }
    assert_eq!(last, Some(snapshot(10)));
    assert!(!history.can_undo());
    assert_eq!(history.redo_len(), 50);
    history.push(snapshot(1));
    assert!(!history.can_redo(), "a push clears the redo stack");
    assert!(history.can_undo());
    history.clear();
    assert!(!history.can_undo() && !history.can_redo());
}

/// `undo(current)` and `redo(current)` swap states through the two stacks; each restores positions and layers.
#[test]
fn undo_redo_roundtrip_restores_positions_and_layers() {
    let mut with_layer = snapshot(2);
    let mut layers = Vec::new();
    push_layer(&mut layers, 7);
    with_layer.layers = layers;
    let before = snapshot(1);

    let mut history = DiagramHistory::default();
    assert_eq!(history.undo(with_layer.clone()), None, "nothing to undo");
    assert_eq!(history.redo(with_layer.clone()), None, "nothing to redo");
    history.push(before.clone());
    assert_eq!(history.undo(with_layer.clone()), Some(before.clone()));
    assert!(!history.can_undo() && history.can_redo());
    assert_eq!(history.redo(before.clone()), Some(with_layer.clone()), "redo returns the state that was undone");
    assert!(history.can_undo() && !history.can_redo());
    assert_eq!(history.undo(with_layer.clone()), Some(before));
}

/// `availableTables`, `matchesAddTableFilter`, `getOtherLayerTables` (`LayerPanel.vue:104-142`), and the colour
/// lookup the card stripe uses.
#[test]
fn available_tables_exclude_layered_ones_and_filter_matches_schema_dot_name() {
    let tables = vec![table("users", Some("public")), table("orders", Some("public")), table("audit", Some("ops"))];
    let mut layers = Vec::new();
    let a = push_layer(&mut layers, 1);
    let b = push_layer(&mut layers, 2);
    layers[0].table_names = vec!["public.users".into()];
    layers[1].table_names = vec!["audit".into()];

    let names = |list: Vec<&DiagramTable>| list.into_iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    // Multi-schema keys are `schema.name`; a layer listing the bare name counts too.
    assert_eq!(names(available_tables(&layers, &tables, true)), ["orders"]);
    assert_eq!(names(other_layer_tables(&layers, &tables, true, &a)), ["audit"]);
    assert_eq!(names(other_layer_tables(&layers, &tables, true, &b)), ["users"]);
    // Single-schema: the key is the bare name, so `public.users` is not found (as in Vue).
    assert_eq!(names(available_tables(&layers, &tables, false)), ["users", "orders"]);

    let orders = &tables[1];
    assert!(matches_add_table_filter(orders, "", true));
    assert!(matches_add_table_filter(orders, "  ", true));
    assert!(matches_add_table_filter(orders, "ORD", true), "case-insensitive on the name");
    assert!(matches_add_table_filter(orders, "publ", true), "the schema");
    assert!(matches_add_table_filter(orders, "public.ord", true), "schema.name in a multi-schema diagram");
    assert!(!matches_add_table_filter(orders, "public.ord", false), "the key is the bare name otherwise");
    assert!(!matches_add_table_filter(orders, "zzz", true));

    layers[0].color = "#112233".into();
    assert_eq!(layer_color_for_table(&layers, "public.users", "users"), "#112233");
    assert_eq!(layer_color_for_table(&layers, "audit", "audit"), layers[1].color);
    assert_eq!(layer_color_for_table(&layers, "public.orders", "orders"), "#9ca3af");
}

// ---------------------------------------------------------------------------------------------
// The dialog: panel, history, controls, minimap, fullscreen
// ---------------------------------------------------------------------------------------------

fn ready(cx: &mut TestAppContext) -> Harness {
    let mut h = open(cx, shop_fake(), pg(), prefill("c1", "app"));
    h.settled();
    h.settle_view();
    h
}

impl Harness {
    /// Enough passes for the scene, the fit and the deferred measures to land (paint, sync, redraw).
    fn settle_view(&mut self) {
        for _ in 0..6 {
            self.cx.run_until_parked();
        }
    }

    fn layers(&mut self) -> Vec<DiagramLayer> {
        self.read(|dialog, _| dialog.layers().to_vec())
    }

    fn zoom(&mut self) -> f32 {
        self.read(|dialog, cx| dialog.canvas().read(cx).canvas().read(cx).viewport().zoom())
    }

    fn scroll(&mut self) -> (f32, f32) {
        self.read(|dialog, cx| {
            let scroll = dialog.canvas().read(cx).canvas().read(cx).viewport().transform().scroll;
            (scroll.x, scroll.y)
        })
    }

    fn set_zoom(&mut self, zoom: f32) {
        let canvas = self.dialog.read_with(&self.cx, |dialog, cx| dialog.canvas().read(cx).canvas().clone());
        self.cx.update(|_, cx| canvas.update(cx, |canvas, cx| canvas.set_zoom(zoom, None, cx)));
        self.settle_view();
    }

    fn rem(&mut self) -> f32 {
        self.cx.update(|window, _| f32::from(window.rem_size()))
    }

    /// The saved layers row once the writes have landed.
    fn layers_row(&mut self) -> Option<serde_json::Value> {
        self.cx.update(|_, cx| cx.global::<SettingsStore>().flush()).expect("flush settings");
        self.rig.row(LAYERS_ROW)
    }
}

/// `debug_bounds` takes `&'static str`; a test leaks the few runtime selectors it needs.
fn leak(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

fn near(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

/// The Add button records the history, adds `Layer 1` at the first free slot, and writes the layers row;
/// undo and redo move through it.
#[gpui_kit::test]
fn layers_panel_add_layer_records_history_and_persists(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    assert!(h.cx.debug_bounds("diagram-layers-panel").is_some(), "the panel is open by default (`SDD:334`)");
    assert!(h.cx.debug_bounds("diagram-layers-empty").is_some(), "`diagram.noLayersYet`");
    assert!(!h.read(|dialog, _| dialog.can_undo()));

    h.click("diagram-layers-add");
    let layers = h.layers();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].name, "Layer 1");
    assert!(layers[0].position.is_some() && layers[0].width.is_some());
    assert!(h.read(|dialog, _| dialog.can_undo() && !dialog.can_redo()), "the add was recorded");
    assert_eq!(h.read(|dialog, _| dialog.active_layer_id()), Some(layers[0].id.clone()));
    h.settle_view();
    assert!(h.cx.debug_bounds(leak(format!("diagram-layer-row-{}", layers[0].id))).is_some(), "the card is drawn");
    assert!(h.cx.debug_bounds("diagram-layers-empty").is_none());

    let row = h.layers_row().expect("the layers row is written");
    assert_eq!(row.as_array().map(Vec::len), Some(1));
    assert_eq!(row[0]["name"], "Layer 1");

    h.update(|dialog, _, cx| dialog.undo(cx));
    assert!(h.layers().is_empty());
    assert_eq!(h.layers_row().and_then(|row| row.as_array().map(Vec::len)), Some(0), "an undo is persisted");
    assert!(h.read(|dialog, _| !dialog.can_undo() && dialog.can_redo()));
    h.update(|dialog, _, cx| dialog.redo(cx));
    assert_eq!(h.layers().len(), 1);
    // Only the positions and layers rows are ever written (R2).
    assert!(h.rig.row("dbx:diagram:relationships:v1:c1:app:public").is_none());
}

/// A layer-panel round trip: the table picker, "Add N selected", moving a table between layers, rename with
/// its toasts, hide, delete; each mutation is one undo step.
#[gpui_kit::test]
fn panel_actions_mutate_record_history_and_toast(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.update(|dialog, _, cx| dialog.add_layer(cx));
    h.update(|dialog, _, cx| dialog.add_layer(cx));
    let (a, b) = {
        let layers = h.layers();
        (layers[0].id.clone(), layers[1].id.clone())
    };
    assert!(h.layers()[0].collapsed, "adding a layer collapses the others");

    // Nothing is picked: "Add 0 selected" does nothing.
    let undo_before = h.read(|dialog, _| dialog.can_undo());
    h.update(|dialog, _, cx| dialog.add_selected_tables(&a, cx));
    assert!(h.layers()[0].table_names.is_empty() && undo_before);

    // Pick two tables and add them.
    h.update(|dialog, _, cx| {
        dialog.toggle_table_selected(&a, "users", cx);
        dialog.toggle_table_selected(&a, "orders", cx);
        dialog.toggle_table_selected(&a, "orders", cx);
    });
    assert_eq!(h.read(|dialog, _| dialog.selected_table_count(&a)), 1);
    h.update(|dialog, _, cx| dialog.add_selected_tables(&a, cx));
    assert_eq!(h.layers()[0].table_names, ["users"]);
    assert_eq!(h.read(|dialog, _| dialog.selected_table_count(&a)), 0, "the picker resets");
    assert_eq!(h.read(|dialog, _| dialog.available_table_keys()), ["audit_log", "order_items", "orders"]);

    // Select all picks every available table; the filter narrows it.
    h.update(|dialog, _, cx| dialog.set_add_table_filter("ord", cx));
    assert_eq!(h.read(|dialog, _| dialog.available_table_keys()), ["order_items", "orders"]);
    h.update(|dialog, _, cx| dialog.select_all_available(&b, cx));
    assert_eq!(h.read(|dialog, _| dialog.selected_table_count(&b)), 2);
    h.update(|dialog, _, cx| dialog.clear_layer_selection(&b, cx));
    assert_eq!(h.read(|dialog, _| dialog.selected_table_count(&b)), 0);
    h.update(|dialog, _, cx| dialog.set_add_table_filter("", cx));

    // A table of another layer is listed under "tables in other layers" and moves with "Add".
    assert_eq!(h.read(|dialog, _| dialog.other_layer_table_keys(&b)), ["users"]);
    h.update(|dialog, _, cx| {
        dialog.toggle_other_layers(&b, cx);
        dialog.select_all_from_other_layers(&b, cx);
    });
    assert!(h.read(|dialog, _| dialog.other_layers_open(&b)));
    h.update(|dialog, _, cx| dialog.add_selected_tables(&b, cx));
    assert!(h.layers()[0].table_names.is_empty(), "left the first layer");
    assert_eq!(h.layers()[1].table_names, ["users"]);

    // Rename: a bad name toasts 3000 ms; a good one is applied and recorded.
    let toast = |h: &mut Harness| h.read(|dialog, _| dialog.last_toast().cloned());
    let result = h.dialog.update(&mut h.cx, |dialog, cx| dialog.rename_layer(&b, &"x".repeat(51), cx));
    assert_eq!(result, Err(RenameError::TooLong));
    assert_eq!(toast(&mut h), Some((h.text("diagram.layerNameTooLong", &[]), 3000)));
    let result = h.dialog.update(&mut h.cx, |dialog, cx| dialog.rename_layer(&b, "bad!", cx));
    assert_eq!(result, Err(RenameError::Invalid));
    assert_eq!(toast(&mut h), Some((h.text("diagram.layerNameInvalid", &[]), 3000)));
    let result = h.dialog.update(&mut h.cx, |dialog, cx| dialog.rename_layer(&b, "Layer 1", cx));
    assert_eq!(result, Err(RenameError::Exists));
    assert_eq!(toast(&mut h), Some((h.text("diagram.layerNameExists", &[]), 3000)));
    let result = h.dialog.update(&mut h.cx, |dialog, cx| dialog.rename_layer(&b, "Sales", cx));
    assert_eq!(result, Ok(()));
    assert_eq!(h.layers()[1].name, "Sales");

    // Hide, then delete; every step is an undo step.
    h.update(|dialog, _, cx| dialog.toggle_layer_visibility(&b, cx));
    assert!(!h.layers()[1].visible);
    h.update(|dialog, _, cx| dialog.delete_layer(&b, cx));
    assert_eq!(h.layers().len(), 1);
    assert_eq!(h.read(|dialog, _| dialog.active_layer_id()), Some(a.clone()), "the first layer is active again");
    h.update(|dialog, _, cx| dialog.undo(cx));
    assert_eq!(h.layers().len(), 2, "undo brings the deleted layer back");
    h.update(|dialog, _, cx| dialog.undo(cx));
    assert!(h.layers()[1].visible, "undo shows it again");
    h.update(|dialog, _, cx| dialog.undo(cx));
    assert_eq!(h.layers()[1].name, "Layer 2", "undo restores the name");
}

/// Switching a layer to `free` fits it to its tables (`handleLayerLayoutModeChanged`, `SDD:652-668`);
/// switching back re-lays out (no ELK, R4), fits the view and writes the rows. Locking writes nothing: Vue
/// persists on the next drag, add or remove, not on the toggle (ledger (i)).
#[gpui_kit::test]
fn locking_layer_size_fits_it(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.update(|dialog, _, cx| dialog.add_layer(cx));
    let id = h.layers()[0].id.clone();
    h.update(|dialog, _, cx| {
        dialog.toggle_table_selected(&id, "users", cx);
        dialog.add_selected_tables(&id, cx);
    });
    let undo_before = h.read(|dialog, _| dialog.can_undo());
    assert_eq!(h.layers()[0].layout_mode, LayerLayoutMode::Auto);

    h.update(|dialog, _, cx| dialog.toggle_layer_lock(&id, cx));
    let layer = h.layers()[0].clone();
    assert_eq!(layer.layout_mode, LayerLayoutMode::Free);
    let at = h.read(|dialog, _| dialog.positions().get("users").copied()).expect("users position");
    let (x, y) = layer.position.map(|p| (p.x, p.y)).expect("layer position");
    let (w, hgt) = (layer.width.expect("width"), layer.height.expect("height"));
    assert!(x <= at.x && y <= at.y, "the box starts above and left of the table");
    assert!(x + w >= at.x + CARD_WIDTH && y + hgt > at.y, "and reaches past its right and bottom edges");
    assert!(undo_before && h.read(|dialog, _| dialog.can_undo()));
    assert_eq!(h.layers_row().expect("row")[0]["layoutMode"], "auto", "locking does not write the row");

    // Unlocking is `applyAutoLayout`: it persists and fits the view (SDD:570-642, review A6).
    h.set_zoom(0.2);
    h.update(|dialog, _, cx| dialog.toggle_layer_lock(&id, cx));
    h.settle_view();
    assert_eq!(h.layers()[0].layout_mode, LayerLayoutMode::Auto);
    assert_eq!(h.layers_row().expect("row")[0]["layoutMode"], "auto", "unlocking writes the row");
    assert!(h.zoom() > 0.25, "unlocking fits the view again: {}", h.zoom());
    h.update(|dialog, _, cx| dialog.undo(cx));
    assert_eq!(h.layers()[0].layout_mode, LayerLayoutMode::Free);
}

/// `handleFocusLayer` (`SDD:644-654`): a hidden layer toasts `diagram.layerHiddenCannotFocus` (3000 ms), a
/// shown one is fitted in the view and becomes active.
#[gpui_kit::test]
fn focus_hidden_layer_toasts(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.update(|dialog, _, cx| dialog.add_layer(cx));
    h.update(|dialog, _, cx| dialog.add_layer(cx));
    let (a, b) = {
        let layers = h.layers();
        (layers[0].id.clone(), layers[1].id.clone())
    };
    h.update(|dialog, _, cx| {
        dialog.toggle_table_selected(&b, "users", cx);
        dialog.add_selected_tables(&b, cx);
    });
    h.settle_view();

    // A visible layer: no toast, the layer is active, the view moves to it.
    let zoom_before = h.zoom();
    h.update(|dialog, _, cx| dialog.focus_layer(&b, cx));
    h.settle_view();
    assert_eq!(h.read(|dialog, _| dialog.last_toast().cloned()), None);
    assert_eq!(h.read(|dialog, _| dialog.active_layer_id()), Some(b.clone()));
    let layer_rect = h.read(|dialog, cx| dialog.canvas().read(cx).layer_rect(&b)).expect("layer drawn");
    let visible = h.read(|dialog, cx| dialog.canvas().read(cx).canvas().read(cx).viewport().visible_scene_rect());
    let centre = layer_rect.center();
    assert!(near(visible.center().x, centre.x, 1.) && near(visible.center().y, centre.y, 1.), "centred on the layer");
    assert!(h.zoom() > 0. && zoom_before > 0.);

    // A hidden layer: toast, and the view stays.
    h.update(|dialog, _, cx| dialog.toggle_layer_visibility(&a, cx));
    let scroll = h.scroll();
    h.update(|dialog, _, cx| dialog.focus_layer(&a, cx));
    let message = h.text("diagram.layerHiddenCannotFocus", &[]);
    assert_eq!(h.read(|dialog, _| dialog.last_toast().cloned()), Some((message, 3000)));
    assert_eq!(h.scroll(), scroll);
    assert_eq!(h.read(|dialog, _| dialog.active_layer_id()), Some(a), "setActiveLayer runs before the check");
}

/// `ZoomControls.spec.ts`: six buttons in Vue's order; Undo and Redo are disabled while their stacks are
/// empty and run `undo` / `redo`; Fit view and Reset zoom both fit; zoom steps by 1.2 (R5).
#[gpui_kit::test]
fn zoom_controls_buttons_and_disabled_states(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    let order = ["undo", "redo", "zoom-in", "zoom-out", "fit", "reset"];
    let ys: Vec<f32> = order
        .iter()
        .map(|name| {
            let selector = leak(format!("diagram-zc-{name}"));
            f32::from(h.cx.debug_bounds(&selector).unwrap_or_else(|| panic!("{selector} is not drawn")).origin.y)
        })
        .collect();
    assert!(ys.windows(2).all(|pair| pair[0] < pair[1]), "top to bottom in Vue's order: {ys:?}");
    let controls = h.cx.debug_bounds("diagram-zoom-controls").expect("the column");
    let pane = h.cx.debug_bounds("diagram-pane").expect("the pane");
    assert!(controls.origin.x < pane.origin.x + px(20.), "bottom left");
    assert!(controls.bottom() > pane.bottom() - px(20.), "bottom left");

    // Disabled with empty stacks: a click changes nothing.
    assert!(h.read(|dialog, _| !dialog.can_undo() && !dialog.can_redo()));
    h.click("diagram-zc-undo");
    h.click("diagram-zc-redo");
    assert!(h.layers().is_empty());

    // Enabled with a history: Undo then Redo through the buttons.
    h.update(|dialog, _, cx| dialog.add_layer(cx));
    h.settle_view();
    assert_eq!(h.layers().len(), 1);
    h.click("diagram-zc-undo");
    assert!(h.layers().is_empty());
    assert!(h.read(|dialog, _| !dialog.can_undo() && dialog.can_redo()));
    h.click("diagram-zc-redo");
    assert_eq!(h.layers().len(), 1);

    // Zoom in and out step by 1.2 around the centre. A history step redraws without a fit and the new
    // layer box widens the content, so fit once and measure from there (review A14a).
    h.click("diagram-zc-fit");
    h.settle_view();
    let fit_zoom = h.zoom();
    h.click("diagram-zc-zoom-in");
    assert!(near(h.zoom(), (fit_zoom * 1.2).min(2.), 1e-3), "x1.2");
    h.click("diagram-zc-zoom-out");
    assert!(near(h.zoom(), fit_zoom, 1e-3), "/1.2");

    // Fit view and Reset zoom both run `fitView` (padding 0.15, max zoom 2).
    for button in ["diagram-zc-fit", "diagram-zc-reset"] {
        h.set_zoom(0.1);
        assert!(near(h.zoom(), 0.1, 1e-4));
        h.click(button);
        h.settle_view();
        assert!(near(h.zoom(), fit_zoom, 1e-3), "{button} fits: {} vs {fit_zoom}", h.zoom());
    }
}

/// `handleKeydown` (`SDD:1957-1975`): Mod+Z undoes, Mod+Y and Mod+Shift+Z redo, nothing while a text box has
/// the focus.
#[gpui_kit::test]
fn mod_z_and_mod_y_undo_redo_not_while_typing(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.update(|dialog, _, cx| dialog.add_layer(cx));
    h.update(|dialog, window, cx| dialog.focus_canvas(window, cx));
    h.settle_view();
    assert_eq!(h.layers().len(), 1);

    h.cx.simulate_keystrokes("cmd-z");
    h.settle_view();
    assert!(h.layers().is_empty(), "Mod+Z undoes");
    h.cx.simulate_keystrokes("cmd-y");
    h.settle_view();
    assert_eq!(h.layers().len(), 1, "Mod+Y redoes");
    h.cx.simulate_keystrokes("cmd-z");
    h.settle_view();
    assert!(h.layers().is_empty());
    h.cx.simulate_keystrokes("cmd-shift-z");
    h.settle_view();
    assert_eq!(h.layers().len(), 1, "Mod+Shift+Z redoes");
    h.cx.simulate_keystrokes("ctrl-z");
    h.settle_view();
    assert!(h.layers().is_empty(), "Ctrl works as Mod too (`e.ctrlKey || e.metaKey`)");
    h.cx.simulate_keystrokes("ctrl-y");
    h.settle_view();
    assert_eq!(h.layers().len(), 1);

    // The search box has the focus: the shortcut is the box's own undo, the diagram is untouched.
    h.click("diagram-search");
    h.cx.simulate_keystrokes("cmd-z");
    h.settle_view();
    assert_eq!(h.layers().len(), 1, "ignored while typing");
    assert!(h.read(|dialog, _| dialog.can_undo()));
}

/// Pressing the viewport window of the minimap and dragging pans the main viewport (`pannable`), through
/// `window_drag`: the window box follows the pointer in the same direction.
#[gpui_kit::test]
fn minimap_drag_pans_main_viewport(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    let window_box = h.cx.debug_bounds("diagram-minimap-viewport").expect("the viewport box");
    assert!(h.cx.debug_bounds("diagram-minimap").is_some());
    let before = h.scroll();
    let from = window_box.center();
    let to = from + point(px(30.), px(12.));
    h.cx.simulate_mouse_move(from, None, Modifiers::none());
    h.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    h.settle_view();
    assert!(h.read(|dialog, _| dialog.minimap_dragging()));
    assert!(
        near(h.scroll().0, before.0, 1e-3) && near(h.scroll().1, before.1, 1e-3),
        "a press inside the box grabs it"
    );
    h.cx.simulate_mouse_move(from + point(px(15.), px(6.)), MouseButton::Left, Modifiers::none());
    h.settle_view();
    h.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    h.settle_view();
    let during = h.scroll();
    assert!(during.0 > before.0 + 1. && during.1 > before.1 + 0.5, "{before:?} -> {during:?}");
    // The release outside the minimap ends the drag; further moves do nothing.
    let outside = point(px(5.), px(5.));
    h.cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    h.settle_view();
    assert!(!h.read(|dialog, _| dialog.minimap_dragging()));
    let after = h.scroll();
    h.cx.simulate_mouse_move(outside + point(px(40.), px(40.)), None, Modifiers::none());
    h.settle_view();
    assert_eq!(h.scroll(), after);
}

/// `@vue-flow/minimap` binds no `@click` in `SDD:2171`: a press and release outside the window box moves
/// nothing (review A7c); the press only starts the pan drag.
#[gpui_kit::test]
fn minimap_press_outside_the_box_does_not_centre(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.set_zoom(2.);
    let geometry = h.read(|dialog, cx| dialog.minimap_geometry(cx));
    let corner = [(2., 2.), (186., 2.), (2., 136.), (186., 136.)]
        .into_iter()
        .find(|(x, y)| {
            let v = geometry.viewport;
            !(*x >= v.x && *x <= v.right() && *y >= v.y && *y <= v.bottom())
        })
        .expect("a corner of the minimap lies outside the window box");
    let area = h.cx.debug_bounds("diagram-minimap").expect("minimap");
    let rem = h.rem();
    let scale = rem / 16.;
    let at = area.origin + point(px((MINIMAP_PAD_X + corner.0) * scale), px((MINIMAP_PAD_Y + corner.1) * scale));
    let before = h.scroll();
    h.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    h.settle_view();
    h.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    h.settle_view();
    assert_eq!(h.scroll(), before, "a click does not centre the viewport");
}

/// `panHandler` moves by `movement x viewScale x max(1, zoom)` in screen translate: below zoom 1 the viewport
/// moves `1 / zoom` times as far as the pointer would suggest (review A7d).
#[test]
fn minimap_pan_gain_below_zoom_one() {
    use dbx_gpui::diagram::minimap::pan_gain;
    assert_eq!(pan_gain(0.5), 2.);
    assert_eq!(pan_gain(1.), 1.);
    assert_eq!(pan_gain(2.), 1., "above zoom 1 the translate and the zoom cancel");
}

/// A move with no button down ends a minimap drag (a release outside the window may never arrive).
#[gpui_kit::test]
fn minimap_drag_ends_without_a_pressed_button(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    let from = h.cx.debug_bounds("diagram-minimap-viewport").expect("the viewport box").center();
    h.cx.simulate_mouse_move(from, None, Modifiers::none());
    h.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    h.settle_view();
    assert!(h.read(|dialog, _| dialog.minimap_dragging()));
    h.cx.simulate_mouse_move(from + point(px(10.), px(10.)), None, Modifiers::none());
    h.settle_view();
    assert!(!h.read(|dialog, _| dialog.minimap_dragging()));
}

/// The wheel over the minimap zooms the main viewport around its centre (`zoomable`, `zoomStep` 1: `2 ** (-deltaY * 0.002)`).
#[gpui_kit::test]
fn minimap_wheel_zooms(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.set_zoom(0.5);
    let area = h.cx.debug_bounds("diagram-minimap").expect("minimap");
    let rem = h.rem();
    let wheel = |h: &mut Harness, dy: f32| {
        h.cx.simulate_mouse_move(area.center(), None, Modifiers::none());
        h.cx.simulate_event(ScrollEvent {
            position: area.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        h.settle_view();
    };
    let before = h.zoom();
    wheel(&mut h, 30.);
    let design_dy = 30. * 16. / rem;
    let expected = (before * (design_dy * 0.002_f32).exp2()).min(2.);
    assert!(h.zoom() > before && near(h.zoom(), expected, 1e-3), "{before} -> {} (expected {expected})", h.zoom());
    let up = h.zoom();
    wheel(&mut h, -30.);
    assert!(h.zoom() < up, "the other direction zooms out");
    // The wheel never reaches the main canvas under it: the zoom is the minimap's alone.
    assert!(near(h.zoom(), before, 1e-3), "{} vs {before}", h.zoom());
}

fn window_fullscreen(h: &mut Harness) -> bool {
    h.cx.update(|window, _| window.is_fullscreen())
}

/// Fullscreen (R9): the toolbar toggle enters and leaves; closing leaves a fullscreen this dialog entered.
#[gpui_kit::test]
fn fullscreen_toggle_and_exit_on_close(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    // Wide enough for the last toolbar button (the fullscreen toggle) to sit inside the window.
    h.cx.simulate_resize(size(px(2400.), px(900.)));
    h.settle_view();
    assert!(!h.read(|dialog, _| dialog.is_fullscreen()) && !window_fullscreen(&mut h));
    let normal = h.cx.debug_bounds("diagram-dialog").expect("dialog").size.height;
    h.click("diagram-fullscreen");
    h.settle_view();
    assert!(h.read(|dialog, _| dialog.is_fullscreen() && dialog.entered_fullscreen()));
    assert!(window_fullscreen(&mut h));
    let full = h.cx.debug_bounds("diagram-dialog").expect("dialog").size.height;
    assert!(full > normal, "100% of the window instead of 86vh: {normal:?} -> {full:?}");
    // The toolbar button toggles back.
    h.click("diagram-fullscreen");
    h.settle_view();
    assert!(!h.read(|dialog, _| dialog.is_fullscreen() || dialog.entered_fullscreen()));
    assert!(!window_fullscreen(&mut h));
    // Entered again, then closed: the dialog leaves the fullscreen it entered.
    h.update(|dialog, window, cx| dialog.toggle_fullscreen(window, cx));
    h.settle_view();
    assert!(window_fullscreen(&mut h));
    h.update(|dialog, window, cx| dialog.close(window, cx));
    h.settle_view();
    assert!(!window_fullscreen(&mut h), "closing leaves the fullscreen the dialog entered");
}

/// A layer that closes on its own (Escape, the overlay) leaves the fullscreen the dialog entered too.
#[gpui_kit::test]
fn fullscreen_left_when_the_layer_closes_itself(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.update(|dialog, window, cx| dialog.toggle_fullscreen(window, cx));
    h.settle_view();
    assert!(window_fullscreen(&mut h));
    h.update(|dialog, _, cx| dialog.closed(cx));
    h.settle_view();
    assert!(!window_fullscreen(&mut h));
}

/// Fullscreen the dialog did not enter (the OS button) is followed, not owned: closing leaves it on.
#[gpui_kit::test]
fn fullscreen_not_entered_by_the_dialog_stays_on_close(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.cx.update(|window, _| window.toggle_fullscreen());
    h.settle_view();
    h.cx.update(|_, cx| cx.refresh_windows());
    h.settle_view();
    assert!(h.read(|dialog, _| dialog.is_fullscreen() && !dialog.entered_fullscreen()), "followed, not owned");
    h.update(|dialog, window, cx| dialog.close(window, cx));
    h.settle_view();
    assert!(window_fullscreen(&mut h), "someone else's fullscreen is left alone");
}

/// Review A13: collapsing a layer drops its filter box and the subscription that reads it; expanding again
/// does not pile up dead ones.
#[gpui_kit::test]
fn filter_box_subscriptions_do_not_leak(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.update(|dialog, _, cx| dialog.add_layer(cx));
    let id = h.layers()[0].id.clone();
    h.settle_view();
    let baseline = h.read(|dialog, _| dialog.layers_subscription_count());
    assert_eq!(baseline, 2, "the rename box and the one expanded layer's filter box");
    for _ in 0..10 {
        h.update(|dialog, _, cx| dialog.toggle_layer_collapsed(&id, cx));
        h.settle_view();
        assert_eq!(h.read(|dialog, _| dialog.layers_subscription_count()), 1, "collapsed: the filter box is gone");
        h.update(|dialog, _, cx| dialog.toggle_layer_collapsed(&id, cx));
        h.settle_view();
    }
    assert_eq!(h.read(|dialog, _| dialog.layers_subscription_count()), baseline);
}

/// Review A3: a card press blurs a focused text box, so Mod+Z undoes the diagram and not the search text.
#[gpui_kit::test]
fn card_press_blurs_the_search_box_so_mod_z_undoes_the_drag(cx: &mut TestAppContext) {
    let mut h = ready(cx);
    h.cx.update(|window, _| window.activate_window());
    h.settle_view();
    h.click("diagram-search");
    h.cx.simulate_input("u");
    h.settle_view();
    let search = h.read(|dialog, _| dialog.search_text().to_string());
    assert_eq!(search, "u");

    let before = h.read(|dialog, _| dialog.positions().get("users").copied()).expect("users");
    let card = h.cx.debug_bounds("diagram-card-users").expect("the users card");
    let from = card.center();
    h.cx.simulate_mouse_move(from, None, Modifiers::none());
    h.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    h.settle_view();
    h.cx.simulate_mouse_move(from + point(px(40.), px(20.)), MouseButton::Left, Modifiers::none());
    h.settle_view();
    h.cx.simulate_mouse_up(from + point(px(40.), px(20.)), MouseButton::Left, Modifiers::none());
    h.settle_view();
    let moved = h.read(|dialog, _| dialog.positions().get("users").copied()).expect("users");
    assert_ne!(before, moved, "the card moved");

    h.cx.simulate_keystrokes("cmd-z");
    h.settle_view();
    let undone = h.read(|dialog, _| dialog.positions().get("users").copied()).expect("users");
    assert_eq!(undone, before, "Mod+Z undid the drag");
    assert_eq!(h.read(|dialog, _| dialog.search_text().to_string()), "u", "the search text is untouched");
}
