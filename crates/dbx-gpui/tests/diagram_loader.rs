//! P4.5 Task 3: the diagram metadata loader (`loadDiagram`, `SDD:1348-1470`). The backend is a fake:
//! nothing connects. Every fake call yields once before it answers, so the calls of a batch overlap
//! and the in-flight count is observable. Driven with `futures::executor::block_on`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::diagram::loader::{
    load_diagram, DiagramLoadRequest, LoadEnd, LoadProgress, LoadedDiagram, METADATA_BATCH_SIZE,
};
use dbx_gpui::structure::metadata::{Sequencer, StructureMetadataBackend, StructureTarget};
use futures::future::{FutureExt, LocalBoxFuture};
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

#[derive(Default)]
struct State {
    /// schema -> its table list answer.
    lists: RefCell<HashMap<String, Result<Vec<(String, String)>, String>>>,
    connect_error: RefCell<Option<String>>,
    columns_fail: RefCell<HashSet<String>>,
    fk_fail: Cell<bool>,
    index_fail: Cell<bool>,
    columns_calls: Cell<usize>,
    fk_calls: Cell<usize>,
    index_calls: Cell<usize>,
    in_flight: Cell<usize>,
    max_in_flight: Cell<usize>,
    /// `(metadata_schema, table_name)` of every `columns` call.
    column_targets: RefCell<Vec<(String, String)>>,
}

#[derive(Clone, Default)]
struct Fake(Rc<State>);

impl Fake {
    fn tables(&self, schema: &str, tables: &[(&str, &str)]) {
        let list = tables.iter().map(|(name, kind)| (name.to_string(), kind.to_string())).collect();
        self.0.lists.borrow_mut().insert(schema.to_string(), Ok(list));
    }

    fn plain(&self, schema: &str, names: &[&str]) {
        let list: Vec<(&str, &str)> = names.iter().map(|name| (*name, "TABLE")).collect();
        self.tables(schema, &list);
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
            state.columns_calls.set(state.columns_calls.get() + 1);
            state.column_targets.borrow_mut().push((schema, table.clone()));
            let now = state.in_flight.get() + 1;
            state.in_flight.set(now);
            state.max_in_flight.set(state.max_in_flight.get().max(now));
            Yield(false).await;
            state.in_flight.set(state.in_flight.get() - 1);
            if state.columns_fail.borrow().contains(&table) {
                return Err("columns failed".to_string());
            }
            Ok(vec![ColumnInfo { name: "id".into(), data_type: "integer".into(), ..Default::default() }])
        }
        .boxed_local()
    }

    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        let state = self.0.clone();
        async move {
            state.index_calls.set(state.index_calls.get() + 1);
            Yield(false).await;
            if state.index_fail.get() {
                return Err("indexes failed".to_string());
            }
            Ok(Vec::new())
        }
        .boxed_local()
    }

    fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        let state = self.0.clone();
        async move {
            state.fk_calls.set(state.fk_calls.get() + 1);
            Yield(false).await;
            if state.fk_fail.get() {
                return Err("foreign keys failed".to_string());
            }
            Ok(Vec::new())
        }
        .boxed_local()
    }

    fn list_tables(&self, t: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        let answer = self.0.lists.borrow().get(&t.metadata_schema).cloned().unwrap_or(Ok(Vec::new()));
        async move {
            Yield(false).await;
            answer.map(|list| {
                list.into_iter()
                    .map(|(name, table_type)| TableInfo {
                        name,
                        table_type,
                        comment: None,
                        parent_schema: None,
                        parent_name: None,
                    })
                    .collect()
            })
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

fn config(db_type: DatabaseType) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Main", "db_type": db_type.as_str(), "host": "localhost", "port": 1,
        "username": "", "password": "",
    }))
    .expect("config")
}

fn request(schemas: &[&str]) -> DiagramLoadRequest {
    DiagramLoadRequest {
        config: config(DatabaseType::Postgres),
        database: "app".into(),
        query_schemas: schemas.iter().map(|schema| schema.to_string()).collect(),
    }
}

/// Runs a load with a fresh sequencer, collecting progress.
fn load(fake: &Fake, req: &DiagramLoadRequest) -> (Result<LoadEnd, String>, Vec<LoadProgress>) {
    let sequencer = Sequencer::default();
    let id = sequencer.begin();
    let mut progress = Vec::new();
    let end = futures::executor::block_on(load_diagram(fake, req, &sequencer, id, &mut |p| progress.push(p)));
    (end, progress)
}

fn done(end: Result<LoadEnd, String>) -> LoadedDiagram {
    match end {
        Ok(LoadEnd::Done(loaded)) => loaded,
        other => panic!("expected Done, got {other:?}"),
    }
}

fn names(loaded: &LoadedDiagram) -> Vec<(String, String)> {
    loaded.tables.iter().map(|table| (table.schema.clone().unwrap_or_default(), table.name.clone())).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(schema, name)| (schema.to_string(), name.to_string())).collect()
}

#[test]
fn load_filters_views_and_sorts() {
    let fake = Fake::default();
    fake.tables(
        "public",
        &[
            ("Zeta", "TABLE"),
            ("alpha", "TABLE"),
            ("_x", "TABLE"),
            ("v_orders", "VIEW"),
            ("mv_orders", "MATERIALIZED_VIEW"),
            ("view_lower", "view"),
        ],
    );
    fake.plain("audit", &["log"]);
    let (end, _) = load(&fake, &request(&["public", "audit"]));
    // schema first, then ICU root order: "_x" (punctuation) < "alpha" < "Zeta"; a lowercase `view` is kept.
    assert_eq!(
        names(&done(end)),
        pairs(
            &[("audit", "log"), ("public", "_x"), ("public", "alpha"), ("public", "view_lower"), ("public", "Zeta"),]
        )
    );
}

#[test]
fn in_flight_tables_never_exceed_four() {
    let fake = Fake::default();
    fake.plain("public", &["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"]);
    let (end, _) = load(&fake, &request(&["public"]));
    assert_eq!(done(end).tables.len(), 9);
    assert_eq!(METADATA_BATCH_SIZE, 4);
    assert_eq!(fake.0.max_in_flight.get(), 4);
    let calls = fake.0.columns_calls.get() + fake.0.fk_calls.get() + fake.0.index_calls.get();
    assert_eq!(calls, 27);
}

#[test]
fn progress_after_each_batch() {
    let fake = Fake::default();
    fake.plain("public", &["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"]);
    let (_, progress) = load(&fake, &request(&["public"]));
    // `0/N` first (the list is known), then one entry per batch.
    let expected: Vec<LoadProgress> =
        [0, 4, 8, 9].iter().map(|loaded| LoadProgress { loaded: *loaded, total: 9 }).collect();
    assert_eq!(progress, expected);
}

#[test]
fn initial_progress_is_zero_of_total_before_any_batch() {
    let fake = Fake::default();
    fake.plain("public", &["a", "b"]);
    let req = request(&["public"]);
    let sequencer = Sequencer::default();
    let id = sequencer.begin();
    let columns_seen_at_first = std::cell::Cell::new(usize::MAX);
    let mut first = true;
    let _ = futures::executor::block_on(load_diagram(&fake, &req, &sequencer, id, &mut |p| {
        if first {
            first = false;
            assert_eq!(p, LoadProgress { loaded: 0, total: 2 });
            columns_seen_at_first.set(fake.0.columns_calls.get());
        }
    }));
    assert_eq!(columns_seen_at_first.get(), 0, "announced before the first batch is requested");
}

#[test]
fn empty_scope_announces_zero_of_zero() {
    let fake = Fake::default();
    fake.plain("public", &[]);
    let (_, progress) = load(&fake, &request(&["public"]));
    assert_eq!(progress, vec![LoadProgress { loaded: 0, total: 0 }]);
}

#[test]
fn columns_error_counts_failed_and_keeps_table() {
    let fake = Fake::default();
    fake.plain("public", &["a", "b", "c"]);
    fake.0.columns_fail.borrow_mut().insert("b".into());
    let (end, _) = load(&fake, &request(&["public"]));
    let loaded = done(end);
    assert_eq!(loaded.failed_table_count, 1);
    assert_eq!(loaded.tables.len(), 3);
    let broken = loaded.tables.iter().find(|table| table.name == "b").expect("b kept");
    assert!(broken.columns.is_empty() && broken.foreign_keys.is_empty() && broken.indexes.is_empty());
    assert_eq!(loaded.tables.iter().find(|table| table.name == "a").expect("a").columns.len(), 1);
}

#[test]
fn fk_and_index_errors_are_swallowed() {
    let fake = Fake::default();
    fake.plain("public", &["a", "b"]);
    fake.0.fk_fail.set(true);
    fake.0.index_fail.set(true);
    let (end, _) = load(&fake, &request(&["public"]));
    let loaded = done(end);
    assert_eq!(loaded.failed_table_count, 0);
    assert!(loaded.tables.iter().all(|table| table.columns.len() == 1));
}

#[test]
fn schema_list_failure_is_empty_not_fatal() {
    let fake = Fake::default();
    fake.0.lists.borrow_mut().insert("broken".into(), Err("denied".into()));
    fake.plain("public", &["a"]);
    let (end, progress) = load(&fake, &request(&["broken", "public"]));
    assert_eq!(names(&done(end)), pairs(&[("public", "a")]));
    assert_eq!(progress, vec![LoadProgress { loaded: 0, total: 1 }, LoadProgress { loaded: 1, total: 1 }]);
}

#[test]
fn connect_failure_is_err() {
    let fake = Fake::default();
    fake.plain("public", &["a"]);
    *fake.0.connect_error.borrow_mut() = Some("no route".into());
    let (end, progress) = load(&fake, &request(&["public"]));
    assert_eq!(end.expect_err("connect failure"), "no route");
    assert!(progress.is_empty());
    assert_eq!(fake.0.columns_calls.get(), 0);
}

#[test]
fn stale_load_stops_calling_backend() {
    let fake = Fake::default();
    fake.plain("public", &["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"]);
    let req = request(&["public"]);
    let sequencer = Sequencer::default();
    let id = sequencer.begin();
    let mut progress = Vec::new();
    let end = futures::executor::block_on(load_diagram(&fake, &req, &sequencer, id, &mut |p| {
        progress.push(p);
        if p.loaded > 0 {
            sequencer.bump();
        }
    }));
    assert!(matches!(end, Ok(LoadEnd::Stale)));
    assert_eq!(fake.0.columns_calls.get(), 4);
    assert_eq!(progress, vec![LoadProgress { loaded: 0, total: 9 }, LoadProgress { loaded: 4, total: 9 }]);
}

#[test]
fn query_schema_is_raw() {
    let fake = Fake::default();
    fake.plain("main", &["a"]);
    // A sqlite config: the tree's query schema (`object_tree_query_schema`) is not the raw schema.
    let req = DiagramLoadRequest {
        config: config(DatabaseType::Sqlite),
        database: "app.db".into(),
        query_schemas: vec!["main".into()],
    };
    let (end, _) = load(&fake, &req);
    assert_eq!(done(end).tables[0].schema.as_deref(), Some("main"));
    assert_eq!(*fake.0.column_targets.borrow(), vec![("main".to_string(), "a".to_string())]);
}
