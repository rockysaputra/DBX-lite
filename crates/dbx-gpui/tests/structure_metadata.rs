//! The structure metadata load service (plan P3.3 Task 4): facet keys, refresh scopes, the
//! in-memory facet cache (R5), `load_structure`, the revalidation rules, the comment fallback,
//! the charset options and the data-type options cache.
//!
//! Every backend here is a fake: no runtime, no server. Futures run on `futures::executor`; a
//! held answer is a oneshot the test releases, and `futures::poll!` drives a load to its first
//! await, so no test waits on time.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::rc::Rc;

use dbx_core::models::connection::DatabaseType;
use dbx_core::schema::TablePartitionStatus;
use dbx_core::types::{ColumnInfo, ConstraintInfo, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, TriggerInfo};
use dbx_gpui::objects::charset::{
    collation_options_for_charset, default_create_database_collation_for_charset,
    fallback_create_database_charset_metadata, next_create_database_collation, normalize_create_database_charset,
    parse_create_database_charset_metadata,
};
use dbx_gpui::structure::capabilities::{structure_capabilities, StructureCaps, TableInfoTab, TableMetadataCaps};
use dbx_gpui::structure::draft::RefreshScope;
use dbx_gpui::structure::metadata::{
    facet_cache, has_refresh_work, install_facet_cache, invalidation_prefix, load_charset_metadata,
    load_mysql_table_default_collation, load_mysql_table_engine, load_structure, load_table_comment,
    load_table_owner_roles, revalidate, revalidation_apply, revalidation_scope, unloaded_refresh_scope,
    visible_refresh_scope, with_required_postgres_primary_key_metadata, CacheStatus, DataTypeOptionsCache, FacetCache,
    MetadataFacet, PartitionProbe, RevalidationApply, Sequencer, StructureMetadataBackend, StructureTarget,
    POSTGRES_LIST_ROLES_SQL,
};
use dbx_gpui::structure::mysql::{mysql_table_collation_sql, mysql_table_engine_sql, MYSQL_STORAGE_ENGINES_SQL};
use dbx_gpui::structure::runtime::apply_facet_cache_budget;
use futures::channel::oneshot;
use futures::future::{FutureExt, LocalBoxFuture};
use gpui_kit::TestAppContext;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------------
// Fake backend
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct FakeState {
    calls: RefCell<HashMap<String, usize>>,
    answers: RefCell<HashMap<String, Result<Value, String>>>,
    gates: RefCell<HashMap<String, VecDeque<oneshot::Receiver<()>>>>,
    /// `query:<sql>` to the `max_rows` the last such call sent.
    max_rows: RefCell<HashMap<String, Option<usize>>>,
}

/// Answers each method from a script (`answer`); a method with no answer fails, except
/// `ensure_connected`, which succeeds. Calls are counted when the future is first polled (the
/// backend contract: no work before a poll). `hold` makes the next call wait for its sender.
#[derive(Clone, Default)]
struct FakeBackend(Rc<FakeState>);

impl FakeBackend {
    fn answer(&self, method: &str, answer: Result<Value, String>) {
        self.0.answers.borrow_mut().insert(method.to_string(), answer);
    }

    fn ok<T: Serialize>(&self, method: &str, value: T) {
        self.answer(method, Ok(serde_json::to_value(value).expect("serializable answer")));
    }

    fn fail(&self, method: &str) {
        self.answer(method, Err(format!("{method} failed")));
    }

    fn hold(&self, method: &str) -> oneshot::Sender<()> {
        let (tx, rx) = oneshot::channel();
        self.0.gates.borrow_mut().entry(method.to_string()).or_default().push_back(rx);
        tx
    }

    fn calls(&self, method: &str) -> usize {
        self.0.calls.borrow().get(method).copied().unwrap_or(0)
    }

    fn reply<T: DeserializeOwned + 'static>(&self, method: String) -> LocalBoxFuture<'static, Result<T, String>> {
        let state = self.0.clone();
        async move {
            *state.calls.borrow_mut().entry(method.clone()).or_default() += 1;
            let gate = state.gates.borrow_mut().get_mut(&method).and_then(VecDeque::pop_front);
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            let answer = state.answers.borrow().get(&method).cloned();
            let answer = match answer {
                Some(answer) => answer,
                None if method == "ensure_connected" => Ok(Value::Null),
                None => Err(format!("no answer for {method}")),
            };
            answer.and_then(|value| serde_json::from_value(value).map_err(|error| error.to_string()))
        }
        .boxed_local()
    }
}

impl StructureMetadataBackend for FakeBackend {
    fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        self.reply("ensure_connected".into())
    }
    fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        self.reply("columns".into())
    }
    fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
        self.reply("indexes".into())
    }
    fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
        self.reply("foreign_keys".into())
    }
    fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
        self.reply("constraints".into())
    }
    fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
        self.reply("triggers".into())
    }
    fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.reply("table_comment".into())
    }
    fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        self.reply("list_tables".into())
    }
    fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.reply("table_owner".into())
    }
    fn partition_status(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
        self.reply("partition_status".into())
    }
    fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
        self.reply("mysql_auto_increment".into())
    }
    fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        self.reply("data_types".into())
    }
    /// Keyed by the SQL: `query:<sql>`. The row cap of each call is recorded under the same key.
    fn query(
        &self,
        _: &str,
        _: &str,
        sql: String,
        max_rows: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        self.0.max_rows.borrow_mut().insert(format!("query:{sql}"), max_rows);
        self.reply(format!("query:{sql}"))
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

fn run<F: Future>(future: F) -> F::Output {
    futures::executor::block_on(future)
}

fn target(db: DatabaseType, table: &str) -> StructureTarget {
    StructureTarget {
        connection_id: "c1".into(),
        database: "app".into(),
        catalog: None,
        schema: Some("public".into()),
        metadata_schema: "public".into(),
        table_name: table.into(),
        db_type: Some(db),
        connection_db_type: Some(db),
        driver_profile: None,
        product_version: None,
    }
}

fn caps(db: DatabaseType) -> StructureCaps {
    structure_capabilities(Some(db), Some(db), None)
}

fn all_meta_caps() -> TableMetadataCaps {
    TableMetadataCaps { columns: true, indexes: true, foreign_keys: true, constraints: true, triggers: true, ddl: true }
}

fn column(name: &str) -> ColumnInfo {
    ColumnInfo { name: name.into(), data_type: "integer".into(), ..Default::default() }
}

fn trigger(name: &str) -> Value {
    json!({ "name": name, "event": "INSERT", "timing": "BEFORE" })
}

fn columns_only() -> RefreshScope {
    RefreshScope { columns: true, ..RefreshScope::default() }
}

/// A loader that counts its calls and answers `value` at once.
fn counted<T: 'static>(
    calls: &Rc<Cell<usize>>,
    value: Option<T>,
) -> impl FnOnce() -> LocalBoxFuture<'static, Result<Option<T>, String>> {
    let calls = calls.clone();
    move || {
        calls.set(calls.get() + 1);
        async move { Ok(value) }.boxed_local()
    }
}

/// [`counted`], answering only once `gate` is released.
fn gated<T: 'static>(
    calls: &Rc<Cell<usize>>,
    value: Option<T>,
    gate: oneshot::Receiver<()>,
) -> impl FnOnce() -> LocalBoxFuture<'static, Result<Option<T>, String>> {
    let calls = calls.clone();
    move || {
        calls.set(calls.get() + 1);
        async move {
            let _ = gate.await;
            Ok(value)
        }
        .boxed_local()
    }
}

fn fixture() -> &'static Value {
    static FIXTURE: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("fixtures/structure-parity.json")).expect("valid fixture"))
}

fn harvest(module: &str) -> Vec<&'static Value> {
    let cases: Vec<&Value> = fixture()["harvest"]
        .as_array()
        .expect("harvest array")
        .iter()
        .filter(|case| case["module"].as_str() == Some(module))
        .collect();
    assert!(!cases.is_empty(), "the fixture has no case of {module}");
    cases
}

fn parse<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone())
        .unwrap_or_else(|error| panic!("fixture value does not parse ({error}): {value}"))
}

fn query_result(value: &Value) -> QueryResult {
    let mut value = value.clone();
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(0);
    parse(&value)
}

// ---------------------------------------------------------------------------------------------
// Keys and scopes
// ---------------------------------------------------------------------------------------------

#[test]
fn facet_key_matches_vue() {
    let mut t = target(DatabaseType::Postgres, "users");
    t.connection_id = "c 1".into();
    assert_eq!(t.facet_key(MetadataFacet::Columns), "object-meta:v1:c%201:app:public:users::TABLE:columns:");
    assert_eq!(t.facet_key(MetadataFacet::ForeignKeys), "object-meta:v1:c%201:app:public:users::TABLE:foreign-keys:");
    t.catalog = Some("cat x".into());
    assert_eq!(t.facet_key(MetadataFacet::Owner), "object-meta:v1:c%201:app:public:users:cat%20x:TABLE:owner:");
    assert_eq!(serde_json::to_value(MetadataFacet::ForeignKeys).unwrap(), json!("foreign-keys"));
}

#[test]
fn invalidation_prefix_matches_vue() {
    assert_eq!(invalidation_prefix("c 1", "app", "public", "users"), "object-meta:v1:c%201:app:public:users:");
    assert_eq!(invalidation_prefix("c 1", "app", "", "users"), "object-meta:v1:c%201:app:");
    assert_eq!(invalidation_prefix("c 1", "", "public", "users"), "object-meta:v1:c%201:");
    assert_eq!(invalidation_prefix("", "app", "public", "users"), "object-meta:v1:");
    let t = target(DatabaseType::Postgres, "users");
    assert_eq!(t.table_prefix(), "object-meta:v1:c1:app:public:users:");
    assert!(t.facet_key(MetadataFacet::Comment).starts_with(&t.table_prefix()));
}

#[test]
fn refresh_scope_helpers_match_vue() {
    let mut tabs_seen = HashSet::new();
    for case in harvest("lib/table/tableStructureMetadataLoading.ts") {
        let args = case["args"].as_array().expect("args");
        let result = match case["fn"].as_str() {
            Some("visibleTableStructureRefreshScope") => {
                let tab: TableInfoTab = parse(&args[0]);
                tabs_seen.insert(tab);
                serde_json::to_value(visible_refresh_scope(tab)).unwrap()
            }
            Some("unloadedTableStructureRefreshScope") => {
                let loaded: HashSet<MetadataFacet> = parse(&args[1]);
                serde_json::to_value(unloaded_refresh_scope(parse(&args[0]), &loaded)).unwrap()
            }
            Some("hasTableStructureRefreshWork") => json!(has_refresh_work(&parse(&args[0]))),
            other => panic!("unexpected function {other:?}"),
        };
        assert_eq!(result, case["result"], "{}", case["test"]);
    }
    for tab in TableInfoTab::ALL {
        assert!(tabs_seen.contains(&tab), "no visible scope case for {tab:?}");
    }
}

#[test]
fn postgres_columns_scope_pulls_indexes() {
    let pg = target(DatabaseType::Postgres, "users");
    let none = HashSet::new();
    let with_indexes: HashSet<MetadataFacet> = [MetadataFacet::Indexes].into_iter().collect();
    let comment_only = RefreshScope { table_comment: true, ..RefreshScope::default() };

    let scope = with_required_postgres_primary_key_metadata(columns_only(), &pg, TableInfoTab::Ddl, &with_indexes);
    assert!(scope.indexes && scope.columns);
    // The Columns tab before indexes loaded pulls them in even without a columns load.
    assert!(with_required_postgres_primary_key_metadata(comment_only, &pg, TableInfoTab::Columns, &none).indexes);
    assert!(
        !with_required_postgres_primary_key_metadata(comment_only, &pg, TableInfoTab::Columns, &with_indexes).indexes
    );
    assert!(!with_required_postgres_primary_key_metadata(comment_only, &pg, TableInfoTab::Triggers, &none).indexes);

    let mysql = target(DatabaseType::Mysql, "users");
    assert_eq!(
        with_required_postgres_primary_key_metadata(columns_only(), &mysql, TableInfoTab::Columns, &none),
        columns_only()
    );
    let create = target(DatabaseType::Postgres, "");
    assert_eq!(
        with_required_postgres_primary_key_metadata(columns_only(), &create, TableInfoTab::Columns, &none),
        columns_only()
    );

    // load_structure applies the columns rule too.
    let fake = FakeBackend::default();
    fake.ok("columns", vec![column("id")]);
    fake.ok("indexes", Vec::<Value>::new());
    fake.ok("partition_status", json!({ "isPartitionedParent": false, "isPartition": false }));
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let load = run(load_structure(
        &fake,
        &cache,
        &seq,
        &pg,
        &caps(DatabaseType::Postgres),
        &all_meta_caps(),
        columns_only(),
        false,
    ))
    .expect("load");
    assert!(load.scope.indexes);
    let secondary = run(load.secondary);
    assert_eq!(fake.calls("indexes"), 1);
    assert!(secondary.loaded_facets.contains(&MetadataFacet::Indexes));
}

// ---------------------------------------------------------------------------------------------
// Facet cache
// ---------------------------------------------------------------------------------------------

#[test]
fn memory_hit_skips_loader_and_reports_memory() {
    let cache = FacetCache::default();
    let key = target(DatabaseType::Mysql, "t").facet_key(MetadataFacet::Columns);
    let calls = Rc::new(Cell::new(0));
    let first = run(cache.load(key.clone(), "c1", false, counted(&calls, Some(vec!["a".to_string()])))).unwrap();
    assert_eq!(first, (Some(vec!["a".to_string()]), CacheStatus::Remote));
    let second = run(cache.load(key, "c1", false, counted(&calls, Some(vec!["b".to_string()])))).unwrap();
    assert_eq!(second, (Some(vec!["a".to_string()]), CacheStatus::Memory));
    assert_eq!(calls.get(), 1);
}

#[test]
fn concurrent_loads_share_one_fetch() {
    let cache = FacetCache::default();
    let key = target(DatabaseType::Mysql, "t").facet_key(MetadataFacet::Indexes);
    let calls = Rc::new(Cell::new(0));
    run(async {
        let (release, gate) = oneshot::channel();
        let mut a = Box::pin(cache.load(key.clone(), "c1", false, gated(&calls, Some(1_u32), gate)));
        assert!(futures::poll!(a.as_mut()).is_pending());
        let mut b = Box::pin(cache.load(key.clone(), "c1", false, counted(&calls, Some(2_u32))));
        assert!(futures::poll!(b.as_mut()).is_pending(), "the second load joins the first");
        release.send(()).unwrap();
        let (a, b) = futures::join!(a, b);
        assert_eq!(a.unwrap(), (Some(1), CacheStatus::Remote));
        assert_eq!(b.unwrap(), (Some(1), CacheStatus::Remote));
    });
    assert_eq!(calls.get(), 1);
}

#[test]
fn force_bypasses_cache_and_replaces_entry() {
    let cache = FacetCache::default();
    let key = target(DatabaseType::Mysql, "t").facet_key(MetadataFacet::Comment);
    let calls = Rc::new(Cell::new(0));
    run(cache.load(key.clone(), "c1", false, counted(&calls, Some("v1".to_string())))).unwrap();
    let forced = run(cache.load(key.clone(), "c1", true, counted(&calls, Some("v2".to_string())))).unwrap();
    assert_eq!(forced, (Some("v2".to_string()), CacheStatus::Remote));
    assert_eq!(calls.get(), 2);
    let after = run(cache.load(key.clone(), "c1", false, counted(&calls, Some("v3".to_string())))).unwrap();
    assert_eq!(after, (Some("v2".to_string()), CacheStatus::Memory));

    // A forced load drops a non-forced load in flight: the old one still answers its caller but
    // never writes back over the forced value.
    let key = target(DatabaseType::Mysql, "u").facet_key(MetadataFacet::Comment);
    run(async {
        let (release, gate) = oneshot::channel();
        let mut old = Box::pin(cache.load(key.clone(), "c1", false, gated(&calls, Some("old".to_string()), gate)));
        assert!(futures::poll!(old.as_mut()).is_pending());
        let forced = cache.load(key.clone(), "c1", true, counted(&calls, Some("forced".to_string()))).await.unwrap();
        assert_eq!(forced, (Some("forced".to_string()), CacheStatus::Remote));
        release.send(()).unwrap();
        assert_eq!(old.await.unwrap(), (Some("old".to_string()), CacheStatus::Remote));
    });
    let cached = run(cache.load(key, "c1", false, counted(&calls, Some("next".to_string())))).unwrap();
    assert_eq!(cached, (Some("forced".to_string()), CacheStatus::Memory));
}

#[test]
fn none_result_is_not_cached() {
    let cache = FacetCache::default();
    let key = target(DatabaseType::Mysql, "t").facet_key(MetadataFacet::Comment);
    let calls = Rc::new(Cell::new(0));
    let first = run(cache.load::<String>(key.clone(), "c1", false, counted(&calls, None))).unwrap();
    assert_eq!(first, (None, CacheStatus::Remote));
    let second = run(cache.load::<String>(key, "c1", false, counted(&calls, None))).unwrap();
    assert_eq!(second, (None, CacheStatus::Remote));
    assert_eq!(calls.get(), 2);
}

/// Review Focus 3.
#[test]
fn invalidate_during_load_does_not_write_back() {
    let cache = FacetCache::default();
    let t = target(DatabaseType::Mysql, "t");
    let key = t.facet_key(MetadataFacet::Columns);
    let calls = Rc::new(Cell::new(0));
    run(async {
        let (release, gate) = oneshot::channel();
        let mut stale = Box::pin(cache.load(key.clone(), "c1", false, gated(&calls, Some("stale".to_string()), gate)));
        assert!(futures::poll!(stale.as_mut()).is_pending());
        cache.invalidate_prefix(&t.table_prefix());
        release.send(()).unwrap();
        assert_eq!(
            stale.await.unwrap(),
            (Some("stale".to_string()), CacheStatus::Remote),
            "the caller still gets its value"
        );
    });
    let next = run(cache.load(key.clone(), "c1", false, counted(&calls, Some("fresh".to_string())))).unwrap();
    assert_eq!(next, (Some("fresh".to_string()), CacheStatus::Remote), "nothing was written back");
    assert_eq!(calls.get(), 2);

    // A disconnect orphans the load too; a load started after it does not join the orphan.
    let key = t.facet_key(MetadataFacet::Indexes);
    run(async {
        let (release, gate) = oneshot::channel();
        let mut orphan =
            Box::pin(cache.load(key.clone(), "c1", false, gated(&calls, Some("orphan".to_string()), gate)));
        assert!(futures::poll!(orphan.as_mut()).is_pending());
        cache.cancel_connection("c1");
        let after = cache.load(key.clone(), "c1", false, counted(&calls, Some("after".to_string()))).await.unwrap();
        assert_eq!(after, (Some("after".to_string()), CacheStatus::Remote));
        release.send(()).unwrap();
        assert_eq!(orphan.await.unwrap().0, Some("orphan".to_string()));
    });
    assert_eq!(calls.get(), 4);
    let cached = run(cache.load(key, "c1", false, counted(&calls, Some("x".to_string())))).unwrap();
    assert_eq!(cached, (Some("after".to_string()), CacheStatus::Memory));
}

#[test]
fn entry_over_one_mib_is_not_cached() {
    let cache = FacetCache::default();
    let key = target(DatabaseType::Mysql, "t").facet_key(MetadataFacet::Columns);
    let calls = Rc::new(Cell::new(0));
    // Vue's estimate is max(256, utf8(JSON) * 2 + 512): 600 000 chars give ~1.2 MB > 1 MiB.
    let big = "x".repeat(600_000);
    for _ in 0..2 {
        let (value, status) = run(cache.load(key.clone(), "c1", false, counted(&calls, Some(big.clone())))).unwrap();
        assert_eq!((value.map(|v| v.len()), status), (Some(600_000), CacheStatus::Remote));
    }
    assert_eq!(calls.get(), 2);
    // Just under the limit is cached.
    let small = "x".repeat(500_000);
    let key = target(DatabaseType::Mysql, "u").facet_key(MetadataFacet::Columns);
    run(cache.load(key.clone(), "c1", false, counted(&calls, Some(small.clone())))).unwrap();
    assert_eq!(run(cache.load(key, "c1", false, counted(&calls, Some(small)))).unwrap().1, CacheStatus::Memory);
}

#[test]
fn budget_evicts_oldest_within_connection_share() {
    let cache = FacetCache::default();
    // 16 MB: each connection may hold 25 % = 4 194 304 bytes.
    cache.set_budget_mb(16);
    let calls = Rc::new(Cell::new(0));
    // 499 000 chars: estimate (499 002 * 2 + 512) = 998 516 bytes; four fit, a fifth does not.
    let value = "x".repeat(499_000);
    let key = |table: &str| target(DatabaseType::Mysql, table).facet_key(MetadataFacet::Columns);
    let load = |k: String, connection: &'static str| {
        run(cache.load(k, connection, false, counted(&calls, Some(value.clone())))).unwrap().1
    };

    assert_eq!(load(key("other"), "c2"), CacheStatus::Remote);
    for table in ["t1", "t2", "t3", "t4"] {
        assert_eq!(load(key(table), "c1"), CacheStatus::Remote);
    }
    // Touch t1: t2 becomes the oldest of c1.
    assert_eq!(load(key("t1"), "c1"), CacheStatus::Memory);
    assert_eq!(load(key("t5"), "c1"), CacheStatus::Remote);
    assert_eq!(load(key("t5"), "c1"), CacheStatus::Memory);
    assert_eq!(load(key("t1"), "c1"), CacheStatus::Memory);
    assert_eq!(load(key("other"), "c2"), CacheStatus::Memory, "another connection's share is untouched");
    let before = calls.get();
    assert_eq!(load(key("t2"), "c1"), CacheStatus::Remote, "the oldest entry of c1 was evicted");
    assert_eq!(calls.get(), before + 1);
}

// ---------------------------------------------------------------------------------------------
// load_structure
// ---------------------------------------------------------------------------------------------

#[test]
fn load_structure_fetches_only_scope_facets() {
    let fake = FakeBackend::default();
    fake.ok("columns", vec![column("id")]);
    let t = target(DatabaseType::Mysql, "users");
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let load = run(load_structure(
        &fake,
        &cache,
        &seq,
        &t,
        &caps(DatabaseType::Mysql),
        &all_meta_caps(),
        columns_only(),
        false,
    ))
    .expect("load");
    for method in ["indexes", "foreign_keys", "constraints", "triggers", "table_comment", "partition_status"] {
        assert_eq!(fake.calls(method), 0, "{method}");
    }
    assert_eq!(fake.calls("columns"), 1);
    assert_eq!(load.columns.as_ref().map(Vec::len), Some(1));
    assert_eq!(load.loaded_facets, vec![MetadataFacet::Columns]);
    assert_eq!(load.columns_signature, serde_json::to_string(&vec![column("id")]).ok());
    let secondary = run(load.secondary);
    assert_eq!(secondary.request_id, load.request_id);
    assert!(
        secondary.indexes.is_none()
            && secondary.foreign_keys.is_none()
            && secondary.constraints.is_none()
            && secondary.triggers.is_none()
    );
    assert!(secondary.loaded_facets.is_empty());

    // A facet the metadata capabilities disable resolves to [] without a call (TSE:2131-2135).
    let meta = TableMetadataCaps { triggers: false, ..all_meta_caps() };
    let scope = RefreshScope { triggers: true, ..RefreshScope::default() };
    let load =
        run(load_structure(&fake, &cache, &seq, &t, &caps(DatabaseType::Mysql), &meta, scope, false)).expect("load");
    let secondary = run(load.secondary);
    assert!(matches!(&secondary.triggers, Some(Ok(triggers)) if triggers.is_empty()));
    assert_eq!(fake.calls("triggers"), 0);
    assert!(secondary.loaded_facets.contains(&MetadataFacet::Triggers));

    // Create mode loads nothing and begins no request.
    let before = seq.current();
    let create = run(load_structure(
        &fake,
        &cache,
        &seq,
        &target(DatabaseType::Mysql, ""),
        &caps(DatabaseType::Mysql),
        &meta,
        columns_only(),
        false,
    ))
    .expect("create");
    assert!(create.columns.is_none() && create.loaded_facets.is_empty());
    assert_eq!(seq.current(), before);
}

#[test]
fn partition_probe_failure_is_unknown_not_error() {
    let fake = FakeBackend::default();
    fake.ok("columns", vec![column("id")]);
    fake.ok("indexes", Vec::<Value>::new());
    fake.fail("partition_status");
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let pg = target(DatabaseType::Postgres, "users");
    let load = run(load_structure(
        &fake,
        &cache,
        &seq,
        &pg,
        &caps(DatabaseType::Postgres),
        &all_meta_caps(),
        columns_only(),
        false,
    ))
    .expect("a failed probe does not fail the load");
    assert_eq!(load.partition, PartitionProbe { known: false, is_partitioned_parent: false });
    assert_eq!(fake.calls("partition_status"), 1);

    fake.ok("partition_status", json!({ "isPartitionedParent": true, "isPartition": false }));
    let load = run(load_structure(
        &fake,
        &cache,
        &seq,
        &pg,
        &caps(DatabaseType::Postgres),
        &all_meta_caps(),
        columns_only(),
        false,
    ))
    .expect("load");
    assert_eq!(load.partition, PartitionProbe { known: true, is_partitioned_parent: true });

    let mysql = target(DatabaseType::Mysql, "users");
    let load = run(load_structure(
        &fake,
        &cache,
        &seq,
        &mysql,
        &caps(DatabaseType::Mysql),
        &all_meta_caps(),
        columns_only(),
        false,
    ))
    .expect("load");
    assert_eq!(load.partition, PartitionProbe { known: true, is_partitioned_parent: false });
    assert_eq!(fake.calls("partition_status"), 2, "mysql makes no probe call");
}

#[test]
fn secondary_failure_is_per_facet() {
    let fake = FakeBackend::default();
    fake.fail("indexes");
    fake.ok("triggers", vec![trigger("trg")]);
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let scope = RefreshScope { indexes: true, triggers: true, ..RefreshScope::default() };
    let load = run(load_structure(
        &fake,
        &cache,
        &seq,
        &target(DatabaseType::Mysql, "users"),
        &caps(DatabaseType::Mysql),
        &all_meta_caps(),
        scope,
        false,
    ))
    .expect("a secondary failure does not fail the load");
    let secondary = run(load.secondary);
    assert!(matches!(&secondary.indexes, Some(Err(message)) if message == "indexes failed"));
    assert!(matches!(&secondary.triggers, Some(Ok(triggers)) if triggers.len() == 1));
    assert!(secondary.loaded_facets.contains(&MetadataFacet::Triggers));
    assert!(!secondary.loaded_facets.contains(&MetadataFacet::Indexes));

    // A columns failure fails the whole load (TSE:2144, 2255).
    fake.fail("columns");
    let failed = run(load_structure(
        &fake,
        &cache,
        &seq,
        &target(DatabaseType::Mysql, "orders"),
        &caps(DatabaseType::Mysql),
        &all_meta_caps(),
        columns_only(),
        false,
    ));
    let error = failed.expect_err("columns failure");
    assert_eq!(error.message, "columns failed");
    assert!(seq.is_current(error.request_id), "the error carries the id it ran under");
}

/// Review Focus 3.
#[test]
fn older_load_result_is_dropped() {
    let fake = FakeBackend::default();
    fake.ok("columns", vec![column("id")]);
    let t = target(DatabaseType::Mysql, "users");
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let meta = all_meta_caps();
    let structure_caps = caps(DatabaseType::Mysql);
    let release = fake.hold("columns");
    let (first, second) = run(async {
        let mut first =
            Box::pin(load_structure(&fake, &cache, &seq, &t, &structure_caps, &meta, columns_only(), false));
        assert!(futures::poll!(first.as_mut()).is_pending());
        let mut second =
            Box::pin(load_structure(&fake, &cache, &seq, &t, &structure_caps, &meta, columns_only(), false));
        assert!(futures::poll!(second.as_mut()).is_pending());
        release.send(()).unwrap();
        futures::join!(first, second)
    });
    let (first, second) = (first.expect("first"), second.expect("second"));
    assert!(!seq.is_current(first.request_id), "the older load must not be applied");
    assert!(seq.is_current(second.request_id));
    assert_eq!(fake.calls("columns"), 1, "the second load joined the first fetch");

    // A bump (the editor closed or the target changed) supersedes the newest load too.
    seq.bump();
    assert!(!seq.is_current(second.request_id));
}

// ---------------------------------------------------------------------------------------------
// Revalidation
// ---------------------------------------------------------------------------------------------

fn comment_scope() -> RefreshScope {
    RefreshScope { columns: true, table_comment: true, ..RefreshScope::default() }
}

#[test]
fn cache_served_columns_schedule_revalidation() {
    let fake = FakeBackend::default();
    fake.ok("columns", vec![column("id")]);
    fake.ok("table_comment", Some("people"));
    let t = target(DatabaseType::Mysql, "users");
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let mysql = caps(DatabaseType::Mysql);
    assert!(mysql.caps.comment);
    run(load_structure(&fake, &cache, &seq, &t, &mysql, &all_meta_caps(), comment_scope(), false)).expect("first");
    let load =
        run(load_structure(&fake, &cache, &seq, &t, &mysql, &all_meta_caps(), comment_scope(), false)).expect("second");
    assert!(load.columns_from_cache && load.comment_from_cache);
    assert_eq!(load.comment.as_deref(), Some("people"));
    assert_eq!(revalidation_scope(&load, false), Some((true, true)));
    assert_eq!(fake.calls("columns"), 1);

    // The revalidation drops the table prefix and refetches what was cache-served.
    fake.ok("columns", vec![column("id"), column("email")]);
    let (columns, comment) = run(revalidate(&fake, &cache, &t, true, true));
    assert_eq!(columns.map(|columns| columns.len()), Some(2));
    assert_eq!(comment.as_deref(), Some("people"));
    assert_eq!(fake.calls("columns"), 2);
    assert_eq!(fake.calls("table_comment"), 2);
}

#[test]
fn remote_load_does_not_revalidate() {
    let fake = FakeBackend::default();
    fake.ok("columns", vec![column("id")]);
    fake.ok("table_comment", Some("people"));
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let load = run(load_structure(
        &fake,
        &cache,
        &seq,
        &target(DatabaseType::Mysql, "users"),
        &caps(DatabaseType::Mysql),
        &all_meta_caps(),
        comment_scope(),
        false,
    ))
    .expect("load");
    assert!(!load.columns_from_cache && !load.comment_from_cache);
    assert_eq!(revalidation_scope(&load, false), None);
}

#[test]
fn forced_load_does_not_revalidate() {
    let fake = FakeBackend::default();
    fake.ok("columns", vec![column("id")]);
    fake.ok("table_comment", Some("people"));
    let t = target(DatabaseType::Mysql, "users");
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let mysql = caps(DatabaseType::Mysql);
    run(load_structure(&fake, &cache, &seq, &t, &mysql, &all_meta_caps(), comment_scope(), false)).expect("warm");
    let forced =
        run(load_structure(&fake, &cache, &seq, &t, &mysql, &all_meta_caps(), comment_scope(), true)).expect("forced");
    assert!(!forced.columns_from_cache && !forced.comment_from_cache);
    assert_eq!(revalidation_scope(&forced, true), None);
    // `force` alone rules it out (TSE:2252 `!forceMetadata`).
    let cached =
        run(load_structure(&fake, &cache, &seq, &t, &mysql, &all_meta_caps(), comment_scope(), false)).expect("cached");
    assert!(cached.columns_from_cache);
    assert_eq!(revalidation_scope(&cached, true), None);
}

/// Review Focus 3 (`metadataRevalidation.spec.ts:349`).
#[test]
fn revalidation_keeps_dirty_columns() {
    let applied = serde_json::to_string(&vec![column("id")]).unwrap();
    let rebuilt = vec![column("id"), column("email")];
    let apply = revalidation_apply(true, Some(&applied), Some(&rebuilt), true, "", None);
    assert_eq!(apply, RevalidationApply { columns: false, comment: false });
    // The same answer on a clean draft is applied.
    assert!(revalidation_apply(false, Some(&applied), Some(&rebuilt), true, "", None).columns);
    // A dirty comment is kept as well.
    assert!(!revalidation_apply(false, Some(&applied), None, false, "old", Some("new")).comment);
}

/// `metadataRevalidation.spec.ts:385`.
#[test]
fn revalidation_applies_columns_when_comment_fails() {
    let fake = FakeBackend::default();
    let rebuilt = vec![column("id"), column("email")];
    fake.ok("columns", rebuilt.clone());
    fake.fail("table_comment");
    fake.fail("list_tables");
    let cache = FacetCache::default();
    let t = target(DatabaseType::Mysql, "users");
    let (columns, comment) = run(revalidate(&fake, &cache, &t, true, true));
    assert_eq!(comment, None);
    let columns = columns.expect("fresh columns despite the comment failure");
    let applied = serde_json::to_string(&vec![column("id")]).unwrap();
    let apply = revalidation_apply(false, Some(&applied), Some(&columns), true, "", comment.as_deref());
    assert_eq!(apply, RevalidationApply { columns: true, comment: false });
}

#[test]
fn revalidation_skips_identical_signature() {
    let columns = vec![column("id")];
    let signature = serde_json::to_string(&columns).unwrap();
    let apply = revalidation_apply(false, Some(&signature), Some(&columns), true, "same", Some("same"));
    assert_eq!(apply, RevalidationApply { columns: false, comment: false });
    // No applied signature (the load had no columns): any fresh columns differ.
    assert!(revalidation_apply(false, None, Some(&columns), true, "", None).columns);
    // A different comment on a clean draft is applied; no fresh comment never is.
    assert!(revalidation_apply(false, Some(&signature), None, true, "old", Some("new")).comment);
    assert!(!revalidation_apply(false, Some(&signature), None, true, "old", None).comment);
}

// ---------------------------------------------------------------------------------------------
// Comment, charset, data types, global
// ---------------------------------------------------------------------------------------------

#[test]
fn table_comment_falls_back_to_list_tables() {
    let t = target(DatabaseType::Mysql, "users");
    let fake = FakeBackend::default();
    fake.ok("table_comment", Option::<String>::None);
    let cache = FacetCache::default();
    assert_eq!(run(load_table_comment(&fake, &cache, &t, false)).unwrap(), (Some(String::new()), CacheStatus::Remote));
    assert_eq!(fake.calls("list_tables"), 0, "the fallback runs only on an error");

    let fake = FakeBackend::default();
    fake.fail("table_comment");
    fake.ok(
        "list_tables",
        json!([
            { "name": "USERS", "table_type": "VIEW", "comment": "a view", "parent_schema": null, "parent_name": null },
            { "name": "Users", "table_type": "TABLE", "comment": "from list", "parent_schema": null, "parent_name": null }
        ]),
    );
    let cache = FacetCache::default();
    assert_eq!(
        run(load_table_comment(&fake, &cache, &t, false)).unwrap(),
        (Some("from list".to_string()), CacheStatus::Remote)
    );

    // Both fail: no value, not cached.
    let fake = FakeBackend::default();
    fake.fail("table_comment");
    fake.fail("list_tables");
    let cache = FacetCache::default();
    assert_eq!(run(load_table_comment(&fake, &cache, &t, false)).unwrap(), (None, CacheStatus::Remote));
    assert_eq!(run(load_table_comment(&fake, &cache, &t, false)).unwrap(), (None, CacheStatus::Remote));
    assert_eq!(fake.calls("table_comment"), 2);
}

#[test]
fn charset_metadata_falls_back_on_error() {
    let t = target(DatabaseType::Mysql, "users");
    let fake = FakeBackend::default();
    fake.fail("query:SHOW CHARACTER SET");
    fake.ok("query:SHOW COLLATION", json!({ "columns": ["Collation", "Charset", "Default"], "rows": [], "affected_rows": 0, "execution_time_ms": 0 }));
    assert_eq!(run(load_charset_metadata(&fake, &t)), fallback_create_database_charset_metadata());

    let fake = FakeBackend::default();
    fake.fail("ensure_connected");
    assert_eq!(run(load_charset_metadata(&fake, &t)), fallback_create_database_charset_metadata());
    assert_eq!(fake.calls("query:SHOW CHARACTER SET"), 0);

    let fake = FakeBackend::default();
    fake.ok(
        "query:SHOW CHARACTER SET",
        json!({ "columns": ["Charset", "Default collation"], "rows": [["latin1", "latin1_swedish_ci"]], "affected_rows": 0, "execution_time_ms": 0 }),
    );
    fake.ok(
        "query:SHOW COLLATION",
        json!({ "columns": ["Collation", "Charset", "Default"], "rows": [["latin1_bin", "latin1", ""], ["latin1_swedish_ci", "latin1", "Yes"]], "affected_rows": 0, "execution_time_ms": 0 }),
    );
    let meta = run(load_charset_metadata(&fake, &t));
    assert_eq!(meta.charsets, vec!["latin1"]);
    assert_eq!(collation_options_for_charset(Some(&meta), "LATIN1"), vec!["latin1_swedish_ci", "latin1_bin"]);
}

#[test]
fn charset_options_match_vue() {
    let mut functions = HashSet::new();
    for case in harvest("lib/database/createDatabaseCharsetOptions.ts") {
        let args = case["args"].as_array().expect("args");
        let text = |index: usize| args[index].as_str().expect("string argument").to_string();
        let name = case["fn"].as_str().expect("fn");
        functions.insert(name);
        let result = match name {
            "normalizeCreateDatabaseCharset" => json!(normalize_create_database_charset(&text(0))),
            "createDatabaseCollationOptionsForCharset" => {
                assert_eq!(args.len(), 1, "only the fallback table is harvested");
                json!(collation_options_for_charset(None, &text(0)))
            }
            "defaultCreateDatabaseCollationForCharset" => {
                json!(default_create_database_collation_for_charset(None, &text(0)))
            }
            "nextCreateDatabaseCollation" => json!(next_create_database_collation(&text(0), &text(1), &text(2), None)),
            "parseCreateDatabaseCharsetMetadata" => serde_json::to_value(parse_create_database_charset_metadata(
                &query_result(&args[0]),
                &query_result(&args[1]),
            ))
            .unwrap(),
            other => panic!("unexpected function {other}"),
        };
        assert_eq!(result, case["result"], "{}", case["test"]);
    }
    assert_eq!(functions.len(), 5);

    // Beyond the spec: server metadata replaces the fallback, `utf8` reads as `utf8mb3`, and an
    // empty server answer falls back (CDC:88-91).
    let meta = parse_create_database_charset_metadata(
        &query_result(
            &json!({ "columns": ["Charset", "Default collation"], "rows": [["utf8mb3", "utf8mb3_general_ci"]] }),
        ),
        &query_result(
            &json!({ "columns": ["Collation", "Charset", "Default"], "rows": [["utf8mb3_bin", "utf8", ""]] }),
        ),
    );
    assert_eq!(collation_options_for_charset(Some(&meta), "utf8"), vec!["utf8mb3_general_ci", "utf8mb3_bin"]);
    assert_eq!(collation_options_for_charset(Some(&meta), "gbk"), Vec::<String>::new());
    assert_eq!(next_create_database_collation("utf8", "x", "", Some(&meta)), "utf8mb3_general_ci");
    assert_eq!(next_create_database_collation("none", "x", "", Some(&meta)), "");
    let empty = parse_create_database_charset_metadata(
        &query_result(&json!({ "columns": [], "rows": [] })),
        &query_result(&json!({ "columns": [], "rows": [] })),
    );
    assert_eq!(empty, fallback_create_database_charset_metadata());
}

#[gpui_kit::test]
fn facet_cache_global_is_shared(cx: &mut TestAppContext) {
    cx.update(|cx| {
        install_facet_cache(cx);
        install_facet_cache(cx);
    });
    let (a, b) = cx.update(|cx| (facet_cache(cx), facet_cache(cx)));
    let key = target(DatabaseType::Mysql, "t").facet_key(MetadataFacet::Columns);
    let calls = Rc::new(Cell::new(0));
    run(a.load(key.clone(), "c1", false, counted(&calls, Some(7_u32)))).unwrap();
    assert_eq!(
        run(b.load(key.clone(), "c1", false, counted(&calls, Some(8_u32)))).unwrap(),
        (Some(7), CacheStatus::Memory)
    );
    assert_eq!(calls.get(), 1);
    // An invalidation through one clone is seen by the other.
    b.invalidate_prefix("object-meta:v1:c1:");
    assert_eq!(run(a.load(key, "c1", false, counted(&calls, Some(9_u32)))).unwrap(), (Some(9), CacheStatus::Remote));
}

#[test]
fn data_type_options_cached_per_connection_and_database() {
    let fake = FakeBackend::default();
    fake.ok("data_types", vec!["int", " INT ", "", "text"]);
    let cache = DataTypeOptionsCache::default();
    assert_eq!(run(cache.load(&fake, "c1", "app", &|| true)), vec!["int", "text"]);
    assert_eq!(run(cache.load(&fake, "c1", "app", &|| true)), vec!["int", "text"]);
    assert_eq!(fake.calls("data_types"), 1);
    run(cache.load(&fake, "c1", "other", &|| true));
    assert_eq!(fake.calls("data_types"), 2, "the key is connection and database");
    // A clone shares the entries.
    assert_eq!(run(cache.clone().load(&fake, "c1", "other", &|| true)), vec!["int", "text"]);
    assert_eq!(fake.calls("data_types"), 2);

    // An empty answer is not cached; an error reads as [].
    fake.ok("data_types", Vec::<String>::new());
    assert!(run(cache.load(&fake, "c2", "app", &|| true)).is_empty());
    assert!(run(cache.load(&fake, "c2", "app", &|| true)).is_empty());
    assert_eq!(fake.calls("data_types"), 4);
    fake.fail("data_types");
    assert!(run(cache.load(&fake, "c3", "app", &|| true)).is_empty());
    assert!(run(cache.load(&fake, "", "app", &|| true)).is_empty());
    assert_eq!(fake.calls("data_types"), 5);
}

/// M1: Vue caches only a current answer (TSE:1617-1619).
#[test]
fn superseded_data_type_answer_is_not_cached() {
    let fake = FakeBackend::default();
    fake.ok("data_types", vec!["int"]);
    let cache = DataTypeOptionsCache::default();
    assert!(run(cache.load(&fake, "c1", "app", &|| false)).is_empty(), "a superseded answer is dropped");
    assert_eq!(run(cache.load(&fake, "c1", "app", &|| true)), vec!["int"]);
    assert_eq!(fake.calls("data_types"), 2, "the superseded answer warmed nothing");
}

/// Fix item (a): the editor's metadata queries send Vue's row caps (TSE:989, :1005, :1997-1998, :2051).
#[test]
fn editor_metadata_queries_send_vue_row_caps() {
    let fake = FakeBackend::default();
    let t = target(DatabaseType::Mysql, "users");
    let cap = |sql: &str| fake.0.max_rows.borrow().get(&format!("query:{sql}")).copied();
    let _ = run(load_mysql_table_engine(&fake, &t));
    assert_eq!(cap(MYSQL_STORAGE_ENGINES_SQL), Some(Some(100)));
    assert_eq!(cap(&mysql_table_engine_sql("app", "users")), Some(Some(1)));
    assert_eq!(run(load_mysql_table_default_collation(&fake, &t)), "");
    assert_eq!(cap(&mysql_table_collation_sql("app", "users")), Some(Some(1)));
    let _ = run(load_table_owner_roles(&fake, &target(DatabaseType::Postgres, "users")));
    assert_eq!(cap(POSTGRES_LIST_ROLES_SQL), Some(Some(5000)));
    run(load_charset_metadata(&fake, &t));
    assert_eq!(cap("SHOW CHARACTER SET"), Some(None), "loadCharsetMetadata sends no options");
    assert_eq!(cap("SHOW COLLATION"), Some(None));
}

/// I1: an older load's failure carries its own, no longer current, id.
#[test]
fn older_load_error_is_dropped() {
    let fake = FakeBackend::default();
    fake.fail("columns");
    let t = target(DatabaseType::Mysql, "users");
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let meta = all_meta_caps();
    let structure_caps = caps(DatabaseType::Mysql);
    let release = fake.hold("columns");
    let (first, second) = run(async {
        let mut first =
            Box::pin(load_structure(&fake, &cache, &seq, &t, &structure_caps, &meta, columns_only(), false));
        assert!(futures::poll!(first.as_mut()).is_pending());
        let mut second =
            Box::pin(load_structure(&fake, &cache, &seq, &t, &structure_caps, &meta, columns_only(), false));
        assert!(futures::poll!(second.as_mut()).is_pending());
        release.send(()).unwrap();
        futures::join!(first, second)
    });
    let (first, second) = (first.expect_err("first fails"), second.expect_err("second joins the failed fetch"));
    assert_eq!(first.message, "columns failed");
    assert!(!seq.is_current(first.request_id), "the older error must be dropped");
    assert!(seq.is_current(second.request_id), "the current error clears the loading state");

    // An `ensure_connected` failure carries the id too.
    let fake = FakeBackend::default();
    fake.fail("ensure_connected");
    let error = run(load_structure(&fake, &cache, &seq, &t, &structure_caps, &meta, columns_only(), false))
        .expect_err("not connected");
    assert_eq!(error.message, "ensure_connected failed");
    assert!(seq.is_current(error.request_id));
}

/// I4: the columns land before the secondary facets settle (TSE:2144-2189 vs :2190-2245).
#[test]
fn columns_return_before_secondary_facets() {
    let fake = FakeBackend::default();
    fake.ok("columns", vec![column("id")]);
    fake.ok("table_comment", Some("people"));
    fake.ok("indexes", Vec::<Value>::new());
    fake.ok("foreign_keys", Vec::<Value>::new());
    fake.ok("constraints", Vec::<Value>::new());
    fake.ok("triggers", vec![trigger("trg")]);
    let release = fake.hold("triggers");
    let (cache, seq) = (FacetCache::default(), Sequencer::default());
    let mysql = caps(DatabaseType::Mysql);
    let meta = all_meta_caps();
    let t = target(DatabaseType::Mysql, "users");
    let secondary = run(async {
        let mut load = Box::pin(load_structure(&fake, &cache, &seq, &t, &mysql, &meta, RefreshScope::ALL, false));
        let load = match futures::poll!(load.as_mut()) {
            std::task::Poll::Ready(load) => load.expect("primary"),
            std::task::Poll::Pending => panic!("the primary part must not wait for the held triggers"),
        };
        assert_eq!(load.columns.as_ref().map(Vec::len), Some(1));
        assert_eq!(load.comment.as_deref(), Some("people"));
        assert_eq!(load.loaded_facets, vec![MetadataFacet::Columns, MetadataFacet::Comment]);
        let mut secondary = load.secondary.clone();
        assert!(futures::poll!(&mut secondary).is_pending(), "the triggers are still held");
        assert_eq!(fake.calls("indexes"), 1, "the secondary facets started with the primary ones");
        release.send(()).unwrap();
        secondary.await
    });
    assert!(matches!(&secondary.triggers, Some(Ok(triggers)) if triggers.len() == 1));
    assert_eq!(
        secondary.loaded_facets,
        vec![MetadataFacet::Indexes, MetadataFacet::ForeignKeys, MetadataFacet::Constraints, MetadataFacet::Triggers]
    );
    assert!(seq.is_current(secondary.request_id));
}

/// Fix item (b): a settings save re-applies the budget (`settingsStore.ts:1862`).
#[gpui_kit::test]
fn settings_save_reapplies_cache_budget(cx: &mut TestAppContext) {
    cx.update(|cx| {
        // Before the cache is installed there is nothing to configure.
        apply_facet_cache_budget(32, cx);
        install_facet_cache(cx);
    });
    let cache = cx.update(|cx| facet_cache(cx));
    assert_eq!(cache.budget_mb(), 64);
    cx.update(|cx| apply_facet_cache_budget(128, cx));
    assert_eq!(cache.budget_mb(), 128);
    cx.update(|cx| apply_facet_cache_budget(4096, cx));
    assert_eq!(cache.budget_mb(), 64, "normalizeMetadataCacheMemoryMb: over 512 reads as the default");
    cx.update(|cx| apply_facet_cache_budget(3, cx));
    assert_eq!(cache.budget_mb(), 16);
}
