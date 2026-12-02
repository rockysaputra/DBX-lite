//! `DataTransferDialog` over a scripted backend (`FakeTransferBackend`): the `DataTransferDialog.spec.ts`
//! behaviour ports, the stale-result rule (Review Focus), the swap and the option rules. The loads
//! complete through `run_until_parked` because the fake answers on the foreground executor.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dbx_app::transfer::{TransferOwnershipPreview, TransferProgress, TransferRequest};
use dbx_core::db::{CatalogInfo, TableInfo};
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::transfer::{TransferContent, TransferObjectKind};
use futures::channel::{mpsc, oneshot};
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::connection_dialog::modal_queue::test_support::window;
use crate::data_transfer::model::{RebuildUnavailable, TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE};

// ---------------------------------------------------------------------- the fake backend

type Names = Result<Vec<String>, String>;

#[derive(Default)]
struct FakeTransferBackend {
    calls: RefCell<Vec<String>>,
    catalogs: RefCell<HashMap<String, Vec<CatalogInfo>>>,
    /// The raw namespace names of a connection.
    databases: RefCell<HashMap<String, Vec<String>>>,
    catalog_databases: RefCell<HashMap<(String, String), Vec<String>>>,
    /// An answer the test sends: `namespace_options` of this connection waits for it.
    database_gates: RefCell<HashMap<String, oneshot::Receiver<Names>>>,
    schemas: RefCell<HashMap<(String, String), Vec<String>>>,
    /// `(connection, database, schema)` to `(name, table_type)`.
    tables: RefCell<HashMap<(String, String, String), Vec<(String, String)>>>,
    objects: RefCell<HashMap<(String, String, String, TransferObjectKind), Vec<String>>>,
    collections: RefCell<HashMap<(String, String), Vec<String>>>,
}

fn key3(a: &str, b: &str, c: &str) -> (String, String, String) {
    (a.into(), b.into(), c.into())
}

impl FakeTransferBackend {
    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    fn count(&self, prefix: &str) -> usize {
        self.calls.borrow().iter().filter(|call| call.starts_with(prefix)).count()
    }

    fn databases(&self, id: &str, names: &[&str]) {
        self.databases.borrow_mut().insert(id.into(), names.iter().map(|name| name.to_string()).collect());
    }

    fn schemas(&self, id: &str, database: &str, names: &[&str]) {
        self.schemas
            .borrow_mut()
            .insert((id.into(), database.into()), names.iter().map(|name| name.to_string()).collect());
    }

    fn tables(&self, id: &str, database: &str, schema: &str, tables: &[&str]) {
        self.tables.borrow_mut().insert(
            key3(id, database, schema),
            tables.iter().map(|name| (name.to_string(), "TABLE".to_string())).collect(),
        );
    }

    fn typed_tables(&self, id: &str, database: &str, schema: &str, tables: &[(&str, &str)]) {
        self.tables.borrow_mut().insert(
            key3(id, database, schema),
            tables.iter().map(|(name, kind)| (name.to_string(), kind.to_string())).collect(),
        );
    }

    fn objects(&self, id: &str, database: &str, schema: &str, kind: TransferObjectKind, names: &[&str]) {
        self.objects.borrow_mut().insert(
            (id.into(), database.into(), schema.into(), kind),
            names.iter().map(|name| name.to_string()).collect(),
        );
    }

    fn hold_databases(&self, id: &str) -> oneshot::Sender<Names> {
        let (sender, receiver) = oneshot::channel();
        self.database_gates.borrow_mut().insert(id.into(), receiver);
        sender
    }
}

fn catalog(name: &str, kind: &str) -> CatalogInfo {
    CatalogInfo { name: name.into(), catalog_type: kind.into(), is_current: false, comment: None }
}

impl TransferBackend for FakeTransferBackend {
    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>> {
        self.calls.borrow_mut().push(format!("connect:{}", config.id));
        futures::future::ready(Ok(())).boxed_local()
    }

    fn catalogs(&self, connection_id: String) -> LocalBoxFuture<'static, Result<Vec<CatalogInfo>, String>> {
        self.calls.borrow_mut().push(format!("catalogs:{connection_id}"));
        let catalogs = self.catalogs.borrow().get(&connection_id).cloned().unwrap_or_default();
        futures::future::ready(Ok(catalogs)).boxed_local()
    }

    fn namespace_options(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Names> {
        self.calls.borrow_mut().push(format!("databases:{}", config.id));
        if let Some(gate) = self.database_gates.borrow_mut().remove(&config.id) {
            return gate.map(|answer| answer.unwrap_or_else(|_| Err("dropped".into()))).boxed_local();
        }
        let names = self.databases.borrow().get(&config.id).cloned().unwrap_or_default();
        futures::future::ready(Ok(names)).boxed_local()
    }

    fn catalog_namespace_options(&self, config: ConnectionConfig, catalog: String) -> LocalBoxFuture<'static, Names> {
        self.calls.borrow_mut().push(format!("catalog-databases:{}:{catalog}", config.id));
        let names = self.catalog_databases.borrow().get(&(config.id.clone(), catalog)).cloned().unwrap_or_default();
        futures::future::ready(Ok(names)).boxed_local()
    }

    fn schemas(&self, connection_id: String, database: String) -> LocalBoxFuture<'static, Names> {
        self.calls.borrow_mut().push(format!("schemas:{connection_id}:{database}"));
        let names = self.schemas.borrow().get(&(connection_id, database)).cloned().unwrap_or_default();
        futures::future::ready(Ok(names)).boxed_local()
    }

    fn tables(
        &self,
        connection_id: String,
        database: String,
        schema: String,
        catalog: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        self.calls
            .borrow_mut()
            .push(format!("tables:{connection_id}:{database}:{schema}:{}", catalog.as_deref().unwrap_or("")));
        let tables = self
            .tables
            .borrow()
            .get(&key3(&connection_id, &database, &schema))
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|(name, table_type)| TableInfo {
                name,
                table_type,
                comment: None,
                parent_schema: None,
                parent_name: None,
            })
            .collect();
        futures::future::ready(Ok(tables)).boxed_local()
    }

    fn objects(
        &self,
        connection_id: String,
        database: String,
        schema: String,
        kind: TransferObjectKind,
        catalog: Option<String>,
    ) -> LocalBoxFuture<'static, Names> {
        self.calls.borrow_mut().push(format!(
            "objects:{connection_id}:{database}:{schema}:{}:{}",
            crate::data_transfer::library::kind_name(kind),
            catalog.as_deref().unwrap_or("")
        ));
        let names = self.objects.borrow().get(&(connection_id, database, schema, kind)).cloned().unwrap_or_default();
        futures::future::ready(Ok(names)).boxed_local()
    }

    fn mongo_collections(&self, connection_id: String, database: String) -> LocalBoxFuture<'static, Names> {
        self.calls.borrow_mut().push(format!("mongo:{connection_id}:{database}"));
        let names = self.collections.borrow().get(&(connection_id, database)).cloned().unwrap_or_default();
        futures::future::ready(Ok(names)).boxed_local()
    }

    fn preview_ownership(
        &self,
        _request: TransferRequest,
    ) -> LocalBoxFuture<'static, Result<TransferOwnershipPreview, String>> {
        futures::future::ready(Err("not used by the dialog".to_string())).boxed_local()
    }

    fn start(
        &self,
        _request: TransferRequest,
        _progress: mpsc::UnboundedSender<TransferProgress>,
    ) -> LocalBoxFuture<'static, Result<(), String>> {
        futures::future::ready(Err("not used by the dialog".to_string())).boxed_local()
    }
}

fn conn(id: &str, db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": id, "db_type": db_type, "host": "db.example.com", "port": 1,
        "username": "u", "password": "",
    }))
    .expect("config")
}

fn profiled(id: &str, db_type: &str, profile: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": id, "db_type": db_type, "driver_profile": profile, "host": "db.example.com",
        "port": 1, "username": "u", "password": "",
    }))
    .expect("config")
}

// ---------------------------------------------------------------------- the rig

struct Rig {
    cx: VisualTestContext,
    backend: Rc<FakeTransferBackend>,
    dialog: Option<Entity<DataTransferDialog>>,
    events: Rc<RefCell<Vec<DataTransferEvent>>>,
}

fn rig(cx: &mut TestAppContext) -> Rig {
    let mut vcx = window(cx);
    vcx.update(|window, _| window.activate_window());
    Rig { cx: vcx, backend: Rc::new(FakeTransferBackend::default()), dialog: None, events: Rc::default() }
}

fn prefill(source: (&str, &str), target: Option<(&str, &str)>) -> TransferPrefill {
    TransferPrefill {
        connection_id: Some(source.0.into()),
        database: Some(source.1.into()),
        target_connection_id: target.map(|(id, _)| id.into()),
        target_database: target.map(|(_, database)| database.into()),
        ..TransferPrefill::default()
    }
}

impl Rig {
    fn open(&mut self, configs: Vec<ConnectionConfig>, prefill: TransferPrefill) -> Entity<DataTransferDialog> {
        let backend: Rc<dyn TransferBackend> = self.backend.clone();
        let dialog = self.cx.update(|window, cx| {
            cx.new(|cx| DataTransferDialog::new(configs, SidebarLayout::default(), prefill, backend, window, cx))
        });
        let sink = self.events.clone();
        self.cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &DataTransferEvent, _| sink.borrow_mut().push(event.clone())).detach()
        });
        self.cx.run_until_parked();
        self.dialog = Some(dialog.clone());
        dialog
    }

    fn dialog(&self) -> Entity<DataTransferDialog> {
        self.dialog.clone().expect("open first")
    }

    fn read<R>(&mut self, f: impl FnOnce(&DataTransferDialog) -> R) -> R {
        let dialog = self.dialog();
        self.cx.update(|_, cx| f(dialog.read(cx)))
    }

    fn act(&mut self, f: impl FnOnce(&mut DataTransferDialog, &mut Context<DataTransferDialog>)) {
        let dialog = self.dialog();
        self.cx.update(|_, cx| dialog.update(cx, f));
        self.cx.run_until_parked();
    }

    /// The dialog drawn in the root dialog layer.
    fn show(&mut self) {
        // A tall window: the whole options block is inside the scroll pane's clip, so clicks reach it.
        self.cx.simulate_resize(gpui_kit::size(gpui_kit::px(1600.), gpui_kit::px(1600.)));
        let dialog = self.dialog();
        self.cx.update(|window, cx| {
            let (width, _) = dialog_size(window, cx);
            window.open_dialog(cx, move |layer, window, _| {
                layer
                    .w(crate::workspace::metrics::ds_px(width, window))
                    .centered()
                    .p_0()
                    .close_button(false)
                    .overlay_closable(false)
                    .entrance(DialogEntrance::None)
                    .child(dialog.clone())
            });
        });
        self.cx.run_until_parked();
    }

    fn rendered(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn select_table(&mut self, name: &'static str) {
        let tree = self.read(|dialog| dialog.object_tree().clone());
        self.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.toggle_item(TransferObjectKind::Table, name, cx)));
        self.cx.run_until_parked();
    }
}

fn group_names(groups: &[(TransferObjectKind, Vec<String>)], kind: TransferObjectKind) -> Vec<String> {
    groups.iter().find(|(group, _)| *group == kind).map(|(_, names)| names.clone()).unwrap_or_default()
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

// ---------------------------------------------------------------------- DTDS ports

/// DTDS "accepts source, target, schema, and selected-table prefills".
#[gpui_kit::test]
fn accepts_source_target_schema_and_table_prefills(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &["app", "other"]);
    rig.backend.databases("c2", &["dst", "other"]);
    rig.backend.schemas("c1", "app", &["public", "sales"]);
    rig.backend.schemas("c2", "dst", &["public", "reports"]);
    rig.backend.tables("c1", "app", "sales", &["orders", "users"]);
    rig.open(
        vec![conn("c1", "postgres"), conn("c2", "postgres")],
        TransferPrefill {
            connection_id: Some("c1".into()),
            database: Some("app".into()),
            schema: Some("sales".into()),
            tables: strings(&["orders"]),
            target_connection_id: Some("c2".into()),
            target_database: Some("dst".into()),
            target_schema: Some("reports".into()),
            ..TransferPrefill::default()
        },
    );
    rig.read(|dialog| {
        let form = dialog.form();
        assert_eq!((form.source.connection_id.as_str(), form.source.database.as_str()), ("c1", "app"));
        assert_eq!(form.source.schema, "sales");
        assert_eq!((form.target.connection_id.as_str(), form.target.database.as_str()), ("c2", "dst"));
        assert_eq!(form.target.schema, "reports");
        assert_eq!(form.selected_tables(), strings(&["orders"]));
        assert_eq!(form.source.databases, strings(&["app", "other"]), "the source's own list");
        assert!(form.pending_tables.is_none() && form.source.pending_schema.is_empty());
    });
    assert_eq!(rig.backend.count("connect:c1"), 1);
}

/// DTDS "keeps only copied tables selected after loading the source list".
#[gpui_kit::test]
fn keeps_only_copied_tables_selected_after_load(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &["shop"]);
    rig.backend.tables("c1", "shop", "shop", &["a", "b", "c"]);
    rig.open(
        vec![conn("c1", "mysql")],
        TransferPrefill { tables: strings(&["b", "gone"]), ..prefill(("c1", "shop"), None) },
    );
    rig.read(|dialog| {
        assert_eq!(dialog.form().selected_tables(), strings(&["b"]), "a and c were not copied, gone is missing");
        assert!(dialog.form().pending_tables.is_none(), "applied once");
    });
}

/// DTDS "loads non-table object groups per source database kind" (mysql: six groups).
#[gpui_kit::test]
fn loads_non_table_groups_per_source_kind(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &["shop"]);
    rig.backend.typed_tables(
        "c1",
        "shop",
        "shop",
        &[("orders", "TABLE"), ("legacy", "BASE TABLE"), ("v_orders", "VIEW")],
    );
    rig.backend.objects("c1", "shop", "shop", TransferObjectKind::View, &["v_orders"]);
    rig.backend.objects("c1", "shop", "shop", TransferObjectKind::Procedure, &["p1"]);
    rig.backend.objects("c1", "shop", "shop", TransferObjectKind::Event, &["e1"]);
    rig.open(vec![conn("c1", "mysql")], prefill(("c1", "shop"), None));
    rig.read(|dialog| {
        let groups = &dialog.form().object_groups;
        let kinds: Vec<_> = groups.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            vec![
                TransferObjectKind::Table,
                TransferObjectKind::View,
                TransferObjectKind::Procedure,
                TransferObjectKind::Function,
                TransferObjectKind::Trigger,
                TransferObjectKind::Event,
            ]
        );
        assert_eq!(
            group_names(groups, TransferObjectKind::Table),
            strings(&["orders", "legacy"]),
            "views filtered out"
        );
        assert_eq!(group_names(groups, TransferObjectKind::View), strings(&["v_orders"]));
        assert_eq!(
            group_names(groups, TransferObjectKind::Function),
            Vec::<String>::new(),
            "a kind without objects is an empty group"
        );
    });
    assert_eq!(rig.backend.count("tables:"), 1);
    assert_eq!(rig.backend.count("objects:"), 5, "one list_objects call per non-table kind");
}

/// DTDS "routes table-only database kinds through the table-list request".
#[gpui_kit::test]
fn table_only_kinds_use_table_list(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &["main"]);
    rig.backend.tables("c1", "main", "main", &["t"]);
    rig.open(vec![conn("c1", "sqlite")], prefill(("c1", "main"), None));
    rig.read(|dialog| {
        assert_eq!(dialog.form().object_groups, vec![(TransferObjectKind::Table, strings(&["t"]))]);
    });
    assert_eq!(rig.backend.count("objects:"), 0);
}

/// DTDS "keeps MongoDB collection loading ahead of the generic object-kind path" (R2).
#[gpui_kit::test]
fn mongodb_loads_collections_before_generic_path(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &["app"]);
    rig.backend.collections.borrow_mut().insert(("c1".into(), "app".into()), strings(&["users", "logs"]));
    rig.open(vec![conn("c1", "mongodb")], prefill(("c1", "app"), None));
    rig.read(|dialog| {
        assert_eq!(dialog.picker_connection_ids(), strings(&["c1"]), "MongoDB is a transfer endpoint (R2)");
        assert_eq!(dialog.form().object_groups, vec![(TransferObjectKind::Table, strings(&["users", "logs"]))]);
        assert_eq!(dialog.form().source.schema, "app", "the schema of a MongoDB side is its database");
    });
    assert_eq!(rig.backend.count("mongo:c1:app"), 1);
    assert_eq!(rig.backend.count("tables:") + rig.backend.count("objects:") + rig.backend.count("schemas:"), 0);
}

/// DTDS "admits connections via the transfer resolver so doris-family mysql connections stay selectable" (R9).
#[gpui_kit::test]
fn doris_family_mysql_connection_stays_selectable(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend
        .catalogs
        .borrow_mut()
        .insert("c1".into(), vec![catalog("internal", "internal"), catalog("hive", "hms")]);
    rig.backend.catalog_databases.borrow_mut().insert(("c1".into(), "hive".into()), strings(&["h_db"]));
    rig.backend.tables("c1", "h_db", "h_db", &["h_t"]);
    rig.open(
        vec![profiled("c1", "mysql", "doris"), conn("c2", "redis"), conn("c3", "postgres")],
        TransferPrefill { connection_id: Some("c1".into()), ..TransferPrefill::default() },
    );
    rig.read(|dialog| {
        assert_eq!(
            dialog.picker_connection_ids(),
            strings(&["c1", "c3"]),
            "redis does not transfer, the doris profile does"
        );
        assert_eq!(dialog.form().source.db_type.as_deref(), Some("mysql"), "the raw type stays mysql");
        assert_eq!(dialog.form().source.transfer_type.as_deref(), Some("mysql"));
        assert!(dialog.shows_catalog_select(Side::Source), "two catalogs");
        assert!(dialog.database_select_disabled(Side::Source), "no database until a catalog is chosen");
    });
    rig.act(|dialog, cx| dialog.set_catalog(Side::Source, "hive".into(), cx));
    rig.read(|dialog| {
        assert_eq!(dialog.form().source.database, "h_db", "a single database is selected");
        assert_eq!(dialog.form().selected_tables(), Vec::<String>::new());
        assert_eq!(group_names(&dialog.form().object_groups, TransferObjectKind::Table), strings(&["h_t"]));
    });
    assert!(
        rig.backend.calls().contains(&"tables:c1:h_db:h_db:hive".to_string()),
        "the catalog travels: {:?}",
        rig.backend.calls()
    );
}

/// DTDS "discards stale async results after the connection changes".
#[gpui_kit::test]
fn stale_results_after_connection_change_are_discarded(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let slow = rig.backend.hold_databases("c1");
    rig.backend.databases("c2", &["b"]);
    rig.backend.tables("c2", "b", "b", &["tb"]);
    rig.backend.tables("c1", "a", "a", &["ta"]);
    rig.open(vec![conn("c1", "mysql"), conn("c2", "mysql")], TransferPrefill::default());

    rig.act(|dialog, cx| dialog.set_source_connection("c1".into(), cx));
    rig.act(|dialog, cx| dialog.set_source_connection("c2".into(), cx));
    rig.read(|dialog| assert_eq!(dialog.form().source.database, "b", "c2's single database is selected"));

    slow.send(Ok(strings(&["a"]))).expect("the dialog still waits");
    rig.cx.run_until_parked();
    rig.read(|dialog| {
        let source = &dialog.form().source;
        assert_eq!(source.connection_id, "c2");
        assert_eq!(source.databases, strings(&["b"]), "c1's late list is dropped");
        assert_eq!(source.database, "b");
        assert_eq!(group_names(&dialog.form().object_groups, TransferObjectKind::Table), strings(&["tb"]));
    });
    assert_eq!(rig.backend.count("tables:c1"), 0, "nothing was loaded for the replaced connection");
}

/// DTDS "keeps catalog filtering and completion refresh catalog-aware": the select only for several catalogs.
#[gpui_kit::test]
fn catalog_select_only_with_multiple_catalogs(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.catalogs.borrow_mut().insert("one".into(), vec![catalog("internal", "internal")]);
    rig.backend
        .catalogs
        .borrow_mut()
        .insert("two".into(), vec![catalog("internal", "internal"), catalog("hive", "hms")]);
    rig.backend.catalog_databases.borrow_mut().insert(("one".into(), "internal".into()), strings(&["d"]));
    rig.open(
        vec![profiled("one", "mysql", "doris"), profiled("two", "mysql", "starrocks")],
        TransferPrefill {
            connection_id: Some("one".into()),
            target_connection_id: Some("two".into()),
            ..TransferPrefill::default()
        },
    );
    rig.read(|dialog| {
        assert!(!dialog.shows_catalog_select(Side::Source), "one catalog: no select");
        assert_eq!(dialog.form().source.catalog, "internal", "the only catalog is selected");
        assert_eq!(dialog.form().source.database, "d");
        assert!(dialog.shows_catalog_select(Side::Target), "two catalogs: the select shows");
        assert_eq!(dialog.form().target.catalog, "", "none selected for several");
    });
}

/// DTDS "keeps default tree-schema databases selectable without leaking sentinels".
#[gpui_kit::test]
fn default_tree_schema_database_has_no_sentinel_leak(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &[""]);
    rig.backend.databases("c2", &[""]);
    rig.backend.schemas("c1", "", &["public"]);
    rig.backend.schemas("c2", "", &["public", "audit"]);
    rig.backend.tables("c1", "", "public", &["t1"]);
    rig.open(
        vec![conn("c1", "postgres"), conn("c2", "postgres")],
        TransferPrefill {
            connection_id: Some("c1".into()),
            target_connection_id: Some("c2".into()),
            ..TransferPrefill::default()
        },
    );
    rig.read(|dialog| {
        let form = dialog.form();
        assert_eq!(form.source.database, TREE_SCHEMA_DEFAULT_DATABASE_SELECT_VALUE, "the option is the sentinel");
        assert_eq!(form.source.database_name(), "");
        assert_eq!(form.source.schema, "public");
        assert_eq!(group_names(&form.object_groups, TransferObjectKind::Table), strings(&["t1"]));
        let request = {
            let mut form = form.clone();
            form.selected = vec![(TransferObjectKind::Table, strings(&["t1"]))];
            form.target.schema = "audit".into();
            form.build_request("id".into())
        };
        assert_eq!((request.source_database.as_str(), request.target_database.as_str()), ("", ""));
        assert!(!format!("{request:?}").contains("__dbx"), "no sentinel in the request");
    });
    assert!(
        rig.backend.calls().iter().all(|call| !call.contains("__dbx")),
        "none in a backend call: {:?}",
        rig.backend.calls()
    );
    assert!(rig.backend.calls().contains(&"tables:c1::public:".to_string()));
}

// ---------------------------------------------------------------------- dialog behaviour

/// `swapSourceAndTarget` (DTD:688-764): the sides trade places, the old selection is gone and the
/// objects come from the new source.
#[gpui_kit::test]
fn swap_reloads_objects_from_new_source(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &["a"]);
    rig.backend.databases("c2", &["b"]);
    rig.backend.tables("c1", "a", "a", &["t1"]);
    rig.backend.tables("c2", "b", "b", &["t2"]);
    rig.open(vec![conn("c1", "mysql"), conn("c2", "mysql")], prefill(("c1", "a"), Some(("c2", "b"))));
    rig.select_table("t1");
    rig.read(|dialog| {
        assert_eq!(dialog.form().selected_tables(), strings(&["t1"]));
        assert_eq!(group_names(&dialog.form().object_groups, TransferObjectKind::Table), strings(&["t1"]));
    });

    rig.act(|dialog, cx| dialog.swap(cx));
    rig.read(|dialog| {
        let form = dialog.form();
        assert_eq!((form.source.connection_id.as_str(), form.source.database.as_str()), ("c2", "b"));
        assert_eq!((form.target.connection_id.as_str(), form.target.database.as_str()), ("c1", "a"));
        assert_eq!(
            group_names(&form.object_groups, TransferObjectKind::Table),
            strings(&["t2"]),
            "the new source's tables"
        );
        assert!(form.selected.is_empty(), "the old selection is void");
        assert!(!form.loading_objects);
    });
    let calls = rig.backend.calls();
    assert_eq!(calls.iter().filter(|call| call.starts_with("tables:c2:b")).count(), 1, "{calls:?}");
    assert_eq!(rig.backend.count("databases:"), 2, "the swap lists no databases again");
}

/// `loadSchemas` (DTD:351-391): the prefill schema when the source has it, else `public`, else the first.
#[gpui_kit::test]
fn schema_aware_source_prefers_prefill_then_public(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let mut chosen = |schemas: &[&str], wanted: Option<&str>| {
        rig.backend.databases("c1", &["app"]);
        rig.backend.schemas("c1", "app", schemas);
        rig.open(
            vec![conn("c1", "postgres")],
            TransferPrefill { schema: wanted.map(str::to_string), ..prefill(("c1", "app"), None) },
        );
        let (schema, listed) =
            rig.read(|dialog| (dialog.form().source.schema.clone(), dialog.form().source.schemas.clone()));
        assert_eq!(listed, strings(schemas));
        schema
    };
    assert_eq!(chosen(&["audit", "public", "sales"], Some("sales")), "sales", "the prefill");
    assert_eq!(chosen(&["audit", "public", "sales"], None), "public");
    assert_eq!(chosen(&["audit", "public", "sales"], Some("missing")), "public", "a prefill the source lacks");
    assert_eq!(chosen(&["b_schema", "a_schema"], None), "b_schema", "the first without public");
}

/// DTD:210, :1356: rebuild is refused with a reason (the drawn hint), and works for a capable target.
#[gpui_kit::test]
fn rebuild_option_disabled_with_reason(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &["a"]);
    rig.open(
        vec![conn("c1", "mysql"), conn("c2", "oracle")],
        TransferPrefill {
            connection_id: Some("c1".into()),
            target_connection_id: Some("c2".into()),
            ..TransferPrefill::default()
        },
    );
    rig.show();
    rig.read(|dialog| assert_eq!(dialog.form().rebuild_unavailable(), Some(RebuildUnavailable::Unsupported)));
    assert!(rig.rendered("transfer-rebuild-hint"), "the unsupported-target hint shows");
    let select = rig.read(|dialog| dialog.strategy_select.clone());
    assert!(rig.cx.update(|_, cx| select.read(cx).is_option_disabled("rebuild")), "greyed in the list");
    rig.act(|dialog, cx| dialog.set_strategy(TransferStrategy::Rebuild, cx));
    rig.read(|dialog| assert_eq!(dialog.form().selected_strategy, TransferStrategy::Append, "refused"));

    // A capable target takes it; data-only turns it off again.
    rig.act(|dialog, cx| dialog.set_target_connection("c1".into(), cx));
    rig.read(|dialog| assert_eq!(dialog.form().rebuild_unavailable(), None));
    assert!(!rig.rendered("transfer-rebuild-hint"), "no hint when rebuild is possible");
    assert!(!rig.cx.update(|_, cx| select.read(cx).is_option_disabled("rebuild")), "enabled again");
    rig.act(|dialog, cx| dialog.set_strategy(TransferStrategy::Rebuild, cx));
    rig.read(|dialog| assert_eq!(dialog.form().selected_strategy, TransferStrategy::Rebuild));
    rig.act(|dialog, cx| dialog.set_content(TransferContent::DataOnly, cx));
    rig.read(|dialog| assert_eq!(dialog.form().rebuild_unavailable(), Some(RebuildUnavailable::DataOnly)));
    assert!(rig.rendered("transfer-rebuild-hint"), "the data-only hint shows");
}

/// DTD:208, :1374-1377: the quote switch shows for GaussDB and openGauss targets only.
#[gpui_kit::test]
fn quote_column_option_only_for_gaussdb_family(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.open(
        vec![conn("c1", "mysql"), conn("g", "gaussdb"), conn("o", "opengauss"), conn("p", "postgres")],
        TransferPrefill::default(),
    );
    rig.show();
    assert!(!rig.rendered("transfer-quote-target-column-names"), "no target");
    for (id, shown) in [("g", true), ("o", true), ("p", false), ("c1", false)] {
        rig.act(|dialog, cx| dialog.set_target_connection(id.into(), cx));
        assert_eq!(rig.rendered("transfer-quote-target-column-names"), shown, "{id}");
        assert_eq!(rig.read(|dialog| dialog.form().show_target_column_quote_option()), shown, "{id}");
    }
    rig.act(|dialog, cx| dialog.set_target_connection("g".into(), cx));
    assert!(rig.read(|dialog| dialog.form().quote_target_column_names), "on by default");
    rig.click("transfer-quote-target-column-names");
    assert!(!rig.read(|dialog| dialog.form().quote_target_column_names), "the switch turns it off");
}

/// `:disabled="!canStart || isSubmitting"` (DTD:1397): Start does nothing until the form can start.
#[gpui_kit::test]
fn start_disabled_until_can_start(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.backend.databases("c1", &["a"]);
    rig.backend.databases("c2", &["b"]);
    rig.backend.tables("c1", "a", "a", &["t1"]);
    rig.open(vec![conn("c1", "mysql"), conn("c2", "mysql")], TransferPrefill::default());
    rig.show();
    assert!(!rig.read(|dialog| dialog.start_enabled()));
    rig.click("transfer-start");
    assert!(rig.events.borrow().is_empty(), "a disabled Start emits nothing");

    rig.act(|dialog, cx| {
        dialog.set_source_connection("c1".into(), cx);
        dialog.set_target_connection("c2".into(), cx);
    });
    assert!(!rig.read(|dialog| dialog.start_enabled()), "no object selected yet");
    assert!(rig.read(|dialog| dialog.save_enabled()), "both databases chosen: Save is enabled");
    rig.select_table("t1");
    assert!(rig.read(|dialog| dialog.start_enabled()));
    rig.act(|dialog, cx| dialog.set_submitting(true, cx));
    assert!(!rig.read(|dialog| dialog.start_enabled()), "isSubmitting disables it");
    rig.click("transfer-start");
    assert!(rig.events.borrow().is_empty());
    rig.act(|dialog, cx| dialog.set_submitting(false, cx));
    rig.click("transfer-start");
    assert_eq!(rig.events.borrow().as_slice(), &[DataTransferEvent::StartRequested]);
    rig.click("transfer-cancel");
    assert_eq!(rig.events.borrow().last(), Some(&DataTransferEvent::Close));
}

/// R4: `min(1120, viewport - 32)` by `min(80 % viewport, viewport - 32)`, raised to `min(780/480, viewport - 32)`.
#[test]
fn dialog_size_follows_r4() {
    assert_eq!(transfer_dialog_size(1280., 800.), (1120., 640.));
    assert_eq!(transfer_dialog_size(2000., 1400.), (1120., 1120.));
    // A short viewport: 80 % is 400 but the minimum 480 wins up to `viewport - 32`.
    assert_eq!(transfer_dialog_size(1000., 500.), (968., 468.));
    assert_eq!(transfer_dialog_size(1000., 700.), (968., 560.));
    // Narrower than the minimum plus margin: the margin wins.
    assert_eq!(transfer_dialog_size(600., 600.), (568., 480.));
    assert_eq!(transfer_dialog_size(840., 600.).0, 808.);
}
