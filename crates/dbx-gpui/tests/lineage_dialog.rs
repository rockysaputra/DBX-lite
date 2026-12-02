//! P4.5 Task 8: the field lineage loader (`loadLineage`, `FLD:114-189`) and dialog (`FLD:158-401`).
//! The backend is a fake (`LineageBackend` over a fake `StructureMetadataBackend`): nothing connects,
//! no database, no Keychain. Every fake call yields once before it answers, so the calls of a batch
//! overlap. The loader tests drive `load_lineage` with `futures::executor::block_on`; the dialog
//! tests run it through a GPUI window.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::diagram::lineage_dialog::{LineageDialog, LineageDialogEvent, LineageOpenTarget, LineagePrefill};
use dbx_gpui::diagram::lineage_loader::{
    load_lineage, HistoryRow, LineageBackend, LineageProgress, LineageRequest, BATCH_SIZE, MAX_TABLES,
};
use dbx_gpui::diagram::lineage_logic::{Confidence, LineageItem, LineageKind, LineageResult};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::structure::metadata::{Sequencer, StructureMetadataBackend, StructureTarget};
use dbx_gpui::workspace::title_bar::Toast;
use futures::channel::oneshot;
use futures::future::{FutureExt, LocalBoxFuture};
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;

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

// ---------------------------------------------------------------------------------------------
// Fake backend
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct State {
    /// `(name, table_type)` of the table list answer.
    tables: RefCell<Vec<(String, String)>>,
    list_error: RefCell<Option<String>>,
    connect_error: RefCell<Option<String>>,
    /// Tables whose `columns` call fails, and whose `foreign_keys` call fails.
    columns_fail: RefCell<HashSet<String>>,
    fks_fail: RefCell<HashSet<String>>,
    /// Views whose DDL fails; the DDL answer of the others.
    ddl_fail: RefCell<HashSet<String>>,
    ddl: RefCell<std::collections::HashMap<String, String>>,
    history: RefCell<Vec<HistoryRow>>,
    history_error: RefCell<Option<String>>,
    /// Every call, in the order the futures were first polled: `list`, `columns:<t>`, `fks:<t>`,
    /// `ddl:<t>`, `history:<limit>`.
    calls: RefCell<Vec<String>>,
    /// `(metadata_schema, table_name)` of the `columns` calls.
    column_targets: RefCell<Vec<(String, String)>>,
    /// Bumped by the first `columns` call of a table when set: a cancel in the middle of a batch.
    bump_on_columns: RefCell<Option<Rc<Sequencer>>>,
    bumped: Cell<bool>,
    /// The next table list call waits for this gate (after it is logged).
    list_gate: RefCell<Option<oneshot::Receiver<()>>>,
}

#[derive(Clone, Default)]
struct Fake(Rc<State>);

impl Fake {
    fn with_tables(&self, tables: &[(&str, &str)]) {
        *self.0.tables.borrow_mut() = tables.iter().map(|(n, k)| (n.to_string(), k.to_string())).collect();
    }

    fn numbered(&self, tables: usize, views: usize) {
        let mut list: Vec<(String, String)> = (0..tables).map(|i| (format!("t{i}"), "TABLE".to_string())).collect();
        list.extend((0..views).map(|i| (format!("v{i}"), "VIEW".to_string())));
        *self.0.tables.borrow_mut() = list;
    }

    /// The next `list_tables` call waits until the sender answers or is dropped.
    fn hold_list(&self) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        *self.0.list_gate.borrow_mut() = Some(rx);
        tx
    }

    fn calls(&self) -> Vec<String> {
        self.0.calls.borrow().clone()
    }

    fn count(&self, prefix: &str) -> usize {
        self.0.calls.borrow().iter().filter(|call| call.starts_with(prefix)).count()
    }
}

fn unsupported<T: 'static>() -> LocalBoxFuture<'static, Result<T, String>> {
    async { Err("unused".to_string()) }.boxed_local()
}

impl StructureMetadataBackend for Fake {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        let error = self.0.connect_error.borrow().clone();
        async move {
            Yield(false).await;
            error.map_or(Ok(()), Err)
        }
        .boxed_local()
    }

    fn columns(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        let state = self.0.clone();
        let (schema, table) = (t.metadata_schema.clone(), t.table_name.clone());
        async move {
            state.calls.borrow_mut().push(format!("columns:{table}"));
            state.column_targets.borrow_mut().push((schema, table.clone()));
            if let Some(sequencer) = state.bump_on_columns.borrow().clone() {
                if !state.bumped.replace(true) {
                    sequencer.bump();
                }
            }
            Yield(false).await;
            if state.columns_fail.borrow().contains(&table) {
                return Err("columns failed".to_string());
            }
            Ok(vec![ColumnInfo { name: "id".into(), data_type: "integer".into(), ..Default::default() }])
        }
        .boxed_local()
    }

    fn foreign_keys(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        let state = self.0.clone();
        let table = t.table_name.clone();
        async move {
            state.calls.borrow_mut().push(format!("fks:{table}"));
            Yield(false).await;
            if state.fks_fail.borrow().contains(&table) {
                return Err("foreign keys failed".to_string());
            }
            Ok(Vec::new())
        }
        .boxed_local()
    }

    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        let state = self.0.clone();
        let gate = self.0.list_gate.borrow_mut().take();
        async move {
            state.calls.borrow_mut().push("list".to_string());
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            Yield(false).await;
            if let Some(error) = state.list_error.borrow().clone() {
                return Err(error);
            }
            Ok(state
                .tables
                .borrow()
                .iter()
                .map(|(name, table_type)| TableInfo {
                    name: name.clone(),
                    table_type: table_type.clone(),
                    comment: None,
                    parent_schema: None,
                    parent_name: None,
                })
                .collect())
        }
        .boxed_local()
    }

    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        unsupported()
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

impl LineageBackend for Fake {
    fn meta(&self) -> &dyn StructureMetadataBackend {
        self
    }

    fn table_ddl(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<String, String>> {
        let state = self.0.clone();
        let table = t.table_name.clone();
        async move {
            state.calls.borrow_mut().push(format!("ddl:{table}"));
            Yield(false).await;
            if state.ddl_fail.borrow().contains(&table) {
                return Err("ddl failed".to_string());
            }
            Ok(state.ddl.borrow().get(&table).cloned().unwrap_or_else(|| format!("CREATE VIEW {table} AS SELECT 1")))
        }
        .boxed_local()
    }

    fn history(&self, limit: usize) -> LocalBoxFuture<'static, Result<Vec<HistoryRow>, String>> {
        let state = self.0.clone();
        async move {
            state.calls.borrow_mut().push(format!("history:{limit}"));
            Yield(false).await;
            if let Some(error) = state.history_error.borrow().clone() {
                return Err(error);
            }
            Ok(state.history.borrow().clone())
        }
        .boxed_local()
    }
}

fn config() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": "postgres", "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config")
}

fn request(table: &str, column: &str) -> LineageRequest {
    LineageRequest {
        config: config(),
        database: "app".into(),
        schema: Some("public".into()),
        table: table.into(),
        column: column.into(),
    }
}

fn row(id: &str, database: &str, sql: &str) -> HistoryRow {
    HistoryRow { id: id.into(), database: database.into(), sql: sql.into(), executed_at: "2026-11-24 10:00:00".into() }
}

/// Runs a load with a fresh sequencer, collecting progress.
fn load(fake: &Fake, req: &LineageRequest) -> (Result<Option<LineageResult>, String>, Vec<LineageProgress>) {
    let sequencer = Sequencer::default();
    let id = sequencer.begin();
    let mut progress = Vec::new();
    let outcome = futures::executor::block_on(load_lineage(fake, req, &sequencer, id, &mut |p| progress.push(p)));
    (outcome, progress)
}

// ---------------------------------------------------------------------------------------------
// Loader
// ---------------------------------------------------------------------------------------------

/// `FLD:128-171`: the progress is the total at once (`done` 0), 6, 12, 14 after the batches, one per
/// view and one for the history; the total is `tables + views + 1`, the views being among the tables.
/// Per table `columns` precedes `foreign_keys`; views, then history, follow the tables.
#[test]
fn loader_order_batches_and_progress() {
    let fake = Fake::default();
    fake.numbered(12, 2);
    fake.0.history.replace(vec![row("h1", "", "SELECT id FROM t0")]);

    let (outcome, progress) = load(&fake, &request("t0", "id"));
    let result = outcome.expect("loaded").expect("not stale");

    let done: Vec<usize> = progress.iter().map(|p| p.done).collect();
    assert_eq!(done, [0, 6, 12, 14, 15, 16, 17]);
    assert!(progress.iter().all(|p| p.total == 17), "{progress:?}");
    assert_eq!(BATCH_SIZE, 6);

    let calls = fake.calls();
    assert_eq!(calls[0], "list");
    for i in 0..12 {
        let columns = calls.iter().position(|c| *c == format!("columns:t{i}")).expect("columns call");
        let fks = calls.iter().position(|c| *c == format!("fks:t{i}")).expect("fks call");
        assert!(columns < fks, "t{i}: columns before foreign keys");
    }
    // The second batch starts after the first one's foreign keys.
    let last_of_first_batch = calls.iter().position(|c| c == "fks:t5").unwrap();
    let first_of_second_batch = calls.iter().position(|c| c == "columns:t6").unwrap();
    assert!(last_of_first_batch < first_of_second_batch);
    // The two views are tables too: they get `columns`; their DDL comes after every table.
    let ddl: Vec<usize> = calls.iter().enumerate().filter(|(_, c)| c.starts_with("ddl:")).map(|(i, _)| i).collect();
    assert_eq!(ddl.len(), 2);
    let last_fks = calls.iter().rposition(|c| c.starts_with("fks:")).unwrap();
    assert!(ddl[0] > last_fks);
    assert_eq!(calls.last().map(String::as_str), Some("history:200"));
    assert_eq!(result.target.schema.as_deref(), Some("public"));
    assert!(result.items.iter().any(|item| item.id == "history:h1"));
    // The schema is raw on every table call.
    assert!(fake.0.column_targets.borrow().iter().all(|(schema, _)| schema == "public"));
}

/// `prioritizeTargetTable` then `slice(0, 180)`: the target survives the cap and is read first.
#[test]
fn target_table_loaded_first_and_cap_180() {
    let fake = Fake::default();
    fake.numbered(200, 0);
    let (outcome, progress) = load(&fake, &request("t199", "id"));
    outcome.expect("loaded").expect("not stale");

    assert_eq!(MAX_TABLES, 180);
    assert_eq!(fake.count("columns:"), 180);
    assert_eq!(fake.calls()[1], "columns:t199", "the target is first in the first batch");
    assert!(!fake.calls().contains(&"columns:t179".to_string()), "t179 fell off the cap");
    assert_eq!(progress.first().map(|p| p.total), Some(181));
    assert_eq!(progress.last().map(|p| p.done), Some(181));
}

/// `FLD:139-149`, `:158-169`: a failing table gives an empty entry (no same-name hit, even when only
/// its foreign keys failed), a failing view DDL skips the view; both still count as done.
#[test]
fn table_error_gives_empty_entry_view_error_skips() {
    let fake = Fake::default();
    fake.with_tables(&[
        ("orders", "TABLE"),
        ("a", "TABLE"),
        ("bad", "TABLE"),
        ("badfk", "TABLE"),
        ("v_ok", "VIEW"),
        ("v_bad", "VIEW"),
    ]);
    fake.0.columns_fail.borrow_mut().insert("bad".into());
    fake.0.fks_fail.borrow_mut().insert("badfk".into());
    fake.0.ddl_fail.borrow_mut().insert("v_bad".into());
    fake.0.ddl.borrow_mut().insert("v_ok".into(), "CREATE VIEW v_ok AS SELECT id FROM orders".into());

    let (outcome, progress) = load(&fake, &request("orders", "id"));
    let result = outcome.expect("loaded").expect("not stale");

    let ids: Vec<&str> = result.items.iter().map(|item| item.id.as_str()).collect();
    assert!(ids.contains(&"same:public:a:id"), "{ids:?}");
    assert!(!ids.contains(&"same:public:bad:id") && !ids.contains(&"same:public:badfk:id"), "{ids:?}");
    assert!(ids.contains(&"view:public:v_ok"), "{ids:?}");
    assert!(!ids.contains(&"view:public:v_bad"), "{ids:?}");
    // 6 tables + 2 views + history = 9; every step counted.
    assert_eq!(progress.last(), Some(&LineageProgress { done: 9, total: 9 }));
}

/// `FLD:170`: `loadHistory(200, 0)`, rows with no database or the target database stay.
#[test]
fn history_filtered_by_database() {
    let fake = Fake::default();
    fake.numbered(1, 0);
    fake.0.history.replace(vec![
        row("keep-empty", "", "SELECT id FROM t0"),
        row("keep-same", "app", "SELECT id FROM t0"),
        row("drop-other", "other", "SELECT id FROM t0"),
    ]);
    let (outcome, _) = load(&fake, &request("t0", "id"));
    let result = outcome.expect("loaded").expect("not stale");

    let history: Vec<&str> =
        result.items.iter().filter(|item| item.kind == LineageKind::HistoryReference).map(|i| i.id.as_str()).collect();
    assert_eq!(history, ["history:keep-empty", "history:keep-same"]);
    assert!(fake.calls().contains(&"history:200".to_string()));
}

/// `FLD:150-152`, `:184-185`: a failing table list, connect or history is the dialog's error text.
#[test]
fn list_tables_error_is_dialog_error() {
    let fake = Fake::default();
    fake.numbered(2, 0);
    *fake.0.list_error.borrow_mut() = Some("permission denied".into());
    let (outcome, progress) = load(&fake, &request("t0", "id"));
    assert_eq!(outcome.err().as_deref(), Some("permission denied"));
    assert!(progress.is_empty());
    assert_eq!(fake.count("columns:"), 0);

    let fake = Fake::default();
    *fake.0.connect_error.borrow_mut() = Some("no route".into());
    let (outcome, _) = load(&fake, &request("t0", "id"));
    assert_eq!(outcome.err().as_deref(), Some("no route"));
    assert_eq!(fake.count("list"), 0, "nothing is read after a failed connect");

    let fake = Fake::default();
    fake.numbered(1, 0);
    *fake.0.history_error.borrow_mut() = Some("history unreadable".into());
    let (outcome, _) = load(&fake, &request("t0", "id"));
    assert_eq!(outcome.err().as_deref(), Some("history unreadable"));
}

/// A cancel in the middle of the first batch: the batch's calls were already issued, no further
/// batch, view or history call is, and no result comes back.
#[test]
fn stale_load_returns_none() {
    let fake = Fake::default();
    fake.numbered(14, 2);
    let sequencer = Rc::new(Sequencer::default());
    *fake.0.bump_on_columns.borrow_mut() = Some(sequencer.clone());
    let id = sequencer.begin();
    let mut progress = Vec::new();
    let outcome = futures::executor::block_on(load_lineage(&fake, &request("t0", "id"), &sequencer, id, &mut |p| {
        progress.push(p)
    }));

    assert_eq!(outcome, Ok(None));
    assert_eq!(fake.count("columns:"), BATCH_SIZE, "only the first batch was issued");
    assert_eq!(fake.count("ddl:"), 0);
    assert_eq!(fake.count("history:"), 0);
    // The total is announced before the batch; nothing after it.
    assert_eq!(progress.iter().map(|p| p.done).collect::<Vec<_>>(), [0]);
}

// ---------------------------------------------------------------------------------------------
// Dialog
// ---------------------------------------------------------------------------------------------

struct Harness {
    dialog: Entity<LineageDialog>,
    cx: VisualTestContext,
    fake: Fake,
    events: Rc<RefCell<Vec<String>>>,
    opened: Rc<RefCell<Vec<LineageOpenTarget>>>,
}

fn prefill() -> LineagePrefill {
    LineagePrefill {
        connection_id: "c1".into(),
        database: "app".into(),
        schema: Some("public".into()),
        table_name: "orders".into(),
        column_name: "id".into(),
    }
}

/// A dialog over `fake` in a 1280x800 window.
fn open_dialog(cx: &mut TestAppContext, fake: Fake) -> Harness {
    cx.update(|cx| {
        if !cx.has_global::<I18n>() {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        }
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let backend: Rc<dyn LineageBackend> = Rc::new(fake.clone());
    let window = cx.add_window(move |window, cx| {
        let dialog = cx.new(|cx| LineageDialog::new(prefill(), Some(config()), backend, window, cx));
        *out.borrow_mut() = Some(dialog.clone());
        gpui_kit::component::Root::new(dialog, window, cx)
    });
    let dialog = slot.borrow_mut().take().expect("dialog");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let events: Rc<RefCell<Vec<String>>> = Rc::default();
    let opened: Rc<RefCell<Vec<LineageOpenTarget>>> = Rc::default();
    let (sink, targets) = (events.clone(), opened.clone());
    cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &LineageDialogEvent, _| match event {
            LineageDialogEvent::OpenTable(target) => {
                sink.borrow_mut().push("open".to_string());
                targets.borrow_mut().push(target.clone());
            }
            LineageDialogEvent::Closed => sink.borrow_mut().push("closed".to_string()),
        })
        .detach();
    });
    Harness { dialog, cx, fake, events, opened }
}

impl Harness {
    fn wait(&mut self, mut done: impl FnMut(&LineageDialog) -> bool) {
        let dialog = self.dialog.clone();
        for _ in 0..800 {
            self.cx.run_until_parked();
            if self.cx.update(|_, cx| done(dialog.read(cx))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out");
    }

    fn loaded(&mut self) {
        self.wait(|dialog| !dialog.is_loading() && (dialog.result().is_some() || dialog.error().is_some()));
    }

    fn read<R>(&mut self, f: impl FnOnce(&LineageDialog, &gpui_kit::App) -> R) -> R {
        let dialog = self.dialog.clone();
        self.cx.update(|_, cx| f(dialog.read(cx), cx))
    }

    fn update(
        &mut self,
        f: impl FnOnce(&mut LineageDialog, &mut gpui_kit::Window, &mut gpui_kit::Context<LineageDialog>),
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

    fn rendered(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }
}

/// A fake with an incoming foreign key, a view and a history row for `orders.id`.
fn shop_fake() -> Fake {
    let fake = Fake::default();
    fake.with_tables(&[("orders", "TABLE"), ("invoices", "TABLE"), ("v_orders", "VIEW")]);
    fake.0.ddl.borrow_mut().insert("v_orders".into(), "CREATE VIEW v_orders AS SELECT id FROM orders".into());
    fake.0.history.replace(vec![row("h1", "app", "SELECT id FROM orders")]);
    fake
}

/// `FLD:94-106`: opening loads; reopening resets the filter and the search first.
#[gpui_kit::test]
fn open_resets_filter_and_loads(cx: &mut TestAppContext) {
    let mut h = open_dialog(cx, shop_fake());
    assert!(h.read(|dialog, _| dialog.is_loading()));
    h.loaded();
    let ids: Vec<String> = h.read(|dialog, _| dialog.shown_items().into_iter().map(|item| item.id).collect());
    assert!(ids.contains(&"view:public:v_orders".to_string()) && ids.contains(&"history:h1".to_string()), "{ids:?}");
    assert!(
        ids.contains(&"same:public:invoices:id".to_string()) || ids.iter().any(|id| id.starts_with("same:")),
        "{ids:?}"
    );

    h.update(|dialog, _, cx| {
        dialog.set_filter(Some(Confidence::Likely), cx);
        dialog.set_search("orders", cx);
    });
    assert_eq!(
        h.read(|dialog, _| (dialog.filter(), dialog.search_text().to_string())),
        (Some(Confidence::Likely), "orders".into())
    );

    h.update(|dialog, window, cx| dialog.reopen(prefill(), Some(config()), window, cx));
    assert_eq!(h.read(|dialog, _| (dialog.filter(), dialog.search_text().to_string())), (None, String::new()));
    h.loaded();
    assert_eq!(h.fake.count("list"), 2, "the reopen loaded again");
}

/// `FLD:108-112`, `:389-396`: Cancel stops the load (no result, the Analyze Again button returns),
/// Analyze Again loads from scratch.
#[gpui_kit::test]
fn cancel_button_cancels_and_refresh_reloads(cx: &mut TestAppContext) {
    let fake = shop_fake();
    fake.numbered(14, 0);
    // The table list never answers while the gate is held: the dialog stays loading.
    let gate = fake.hold_list();
    let mut h = open_dialog(cx, fake);
    h.cx.run_until_parked();
    assert!(h.rendered("lineage-cancel"), "Cancel shows while loading");
    assert!(!h.rendered("lineage-refresh"));

    h.click("lineage-cancel");
    assert!(!h.read(|dialog, _| dialog.is_loading()));
    assert!(h.read(|dialog, _| dialog.result().is_none() && dialog.error().is_none()));
    // The held list answers late: it must land nowhere and start no batch.
    let _ = gate.send(());
    let calls_after_cancel = h.fake.calls().len();
    h.cx.run_until_parked();
    assert_eq!(h.fake.calls().len(), calls_after_cancel, "a cancelled load issues no more calls");
    assert!(h.rendered("lineage-refresh") && !h.rendered("lineage-cancel"));

    h.click("lineage-refresh");
    h.loaded();
    assert!(h.read(|dialog, _| dialog.result().is_some()));
    assert_eq!(h.fake.count("list"), 2);
    assert!(h.rendered("lineage-refresh"), "loaded: Analyze Again");
}

/// `FLD:265-275`: a view item opens as `VIEW`, a table item as `TABLE`; the schema and column fall
/// back to the prefill; an item with no table is ignored.
#[gpui_kit::test]
fn open_item_target_for_view_and_table(cx: &mut TestAppContext) {
    let mut h = open_dialog(cx, shop_fake());
    h.loaded();

    h.update(|dialog, _, cx| dialog.open_item("view:public:v_orders", cx));
    h.update(|dialog, _, cx| dialog.open_item("same:public:invoices:id", cx));
    h.update(|dialog, _, cx| dialog.open_item("history:h1", cx));
    h.update(|dialog, _, cx| dialog.open_item("no-such-item", cx));

    let opened = h.opened.borrow().clone();
    assert_eq!(opened.len(), 2, "the history item has no table: {opened:?}");
    assert_eq!(*h.events.borrow(), ["open", "open"]);
    assert_eq!(
        opened[0],
        LineageOpenTarget {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: Some("public".into()),
            catalog: None,
            table_name: "v_orders".into(),
            table_type: "VIEW".into(),
            column_name: Some("id".into()),
        }
    );
    assert_eq!(opened[1].table_name, "invoices");
    assert_eq!(opened[1].table_type, "TABLE");
    assert_eq!(opened[1].column_name.as_deref(), Some("id"));
}

/// `FLD:251-263`: copy writes the primary label (`table.column`, or "Query History"), toasts
/// `lineage.copied` and shows the check for 1400 ms.
#[gpui_kit::test]
fn copy_item_copies_primary_label_and_toasts(cx: &mut TestAppContext) {
    let mut h = open_dialog(cx, shop_fake());
    h.loaded();

    h.update(|dialog, _, cx| dialog.copy_item("same:public:invoices:id", cx));
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("invoices.id"));
    assert_eq!(h.cx.update(|_, cx| Toast::message(cx)).as_deref(), Some("Copied"));
    assert_eq!(h.read(|dialog, _| dialog.copied_id().map(str::to_string)).as_deref(), Some("same:public:invoices:id"));

    h.update(|dialog, _, cx| dialog.copy_item("history:h1", cx));
    let copied = h.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("Query History"));

    h.cx.executor().advance_clock(Duration::from_millis(1500));
    h.cx.run_until_parked();
    assert_eq!(h.read(|dialog, _| dialog.copied_id().map(str::to_string)), None, "the check went after 1400 ms");
}

/// `FLD:319-347`: the loading line (`-` while the total is unknown), the empty state, the filtered
/// empty state and the error box.
#[gpui_kit::test]
fn empty_filtered_and_loading_texts(cx: &mut TestAppContext) {
    // Loading: the total is not known until the table list answers.
    let fake = shop_fake();
    let gate = fake.hold_list();
    let mut h = open_dialog(cx, fake);
    h.cx.run_until_parked();
    assert_eq!(h.read(|dialog, cx| dialog.loading_text(cx)).as_deref(), Some("Reading metadata 0/-"));
    assert!(h.rendered("lineage-loading"));
    let _ = gate.send(());
    h.loaded();
    assert_eq!(h.read(|dialog, cx| dialog.loading_text(cx)), None);
    assert!(h.rendered("lineage-showing"));

    // Filtered empty: a search nothing matches.
    h.update(|dialog, _, cx| dialog.set_search("zzz-no-match", cx));
    assert!(h.read(|dialog, _| dialog.shown_items().is_empty()));
    assert!(h.rendered("lineage-no-filtered") && !h.rendered("lineage-empty"));
    h.update(|dialog, _, cx| dialog.set_search("", cx));
    assert!(!h.rendered("lineage-no-filtered"));

    // The search matches the translated kind label and description too.
    h.update(|dialog, _, cx| dialog.set_search("same name", cx));
    let shown: Vec<LineageItem> = h.read(|dialog, _| dialog.shown_items());
    assert!(!shown.is_empty() && shown.iter().all(|item| item.kind == LineageKind::SameName), "{shown:?}");
}

/// No related fields at all: `lineage.empty`. A failing table list: the error box.
#[gpui_kit::test]
fn empty_result_and_error_box(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.with_tables(&[("orders", "TABLE")]);
    let mut h = open_dialog(cx, fake);
    h.loaded();
    assert!(h.read(|dialog, _| dialog.result().is_some_and(|result| result.items.is_empty())));
    assert!(h.rendered("lineage-empty"));

    let fake = Fake::default();
    *fake.0.list_error.borrow_mut() = Some("permission denied".into());
    let mut h = open_dialog(cx, fake);
    h.loaded();
    assert_eq!(h.read(|dialog, _| dialog.error().map(str::to_string)).as_deref(), Some("permission denied"));
    assert!(h.rendered("lineage-error"));
}

/// `FLD:120-121`, `:184-185` (review M8): a connection gone from the store is an error in the box, not a
/// silent empty dialog.
#[gpui_kit::test]
fn missing_connection_config_shows_an_error(cx: &mut TestAppContext) {
    let mut h = open_dialog(cx, shop_fake());
    h.loaded();
    h.update(|dialog, window, cx| dialog.reopen(prefill(), None, window, cx));
    let (error, loading, result) =
        h.read(|dialog, _| (dialog.error().map(str::to_string), dialog.is_loading(), dialog.result().is_some()));
    assert_eq!(error.as_deref(), Some("Connection not found: c1"));
    assert!(!loading && !result);
}
