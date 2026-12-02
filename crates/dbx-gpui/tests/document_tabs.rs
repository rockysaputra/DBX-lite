//! P5.5 Task 3: the `mongo` tab shell over a real workspace (temp data dir, a saved MongoDB connection
//! `c1` and a saved PostgreSQL one `c2`). `c1` is never really connected: the tests mark it open
//! (`mark_connected_for_test`) where the browser must start, or let the connect fail where the error is
//! the subject. The stub browser (`document/browser.rs`) records `started`, `closed` and the error.
//! Written, not run until Build 6 unless the owner asks.
//!
//! The pure record, dedupe and target rules are unit tests in `document/tab.rs`.
//!
//! Vue: `SidebarTreeRuntimeHost.vue:1515-1553` (`openMongoTreeData`), `queryStore.ts:3192-3202`
//! (`isTabDirty`: pending grid edits never ask on close).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::document::browser::DocumentBrowser;
use dbx_gpui::grid::edit::pending::RowRef;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::table_data::meta::TableMetaCache;
use dbx_gpui::tabs::model::{new_tab_id, RegisterOptions, TabMode, TabRecord, TabStore};
use dbx_gpui::tabs::persist::RestoredTabs;
use dbx_gpui::workspace::editor_group::TabContent;
use dbx_gpui::workspace::Workspace;
use gpui_kit::{px, size, AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

// ---------------------------------------------------------------------------------------- harness

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn config(id: &str, db_type: &str, extra: Value) -> ConnectionConfig {
    let mut base = json!({
        "id": id, "name": id, "db_type": db_type, "host": "127.0.0.1", "port": 1,
        "username": "", "password": "",
    });
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        base[key] = value;
    }
    serde_json::from_value(base).expect("config")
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

struct Harness {
    workspace: Entity<Workspace>,
    services: services::Services,
    cx: VisualTestContext,
}

fn open_workspace(cx: &mut TestAppContext, dir: &Path, c1_extra: Value) -> Harness {
    cx.executor().allow_parking();
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    block(services.connections().upsert(config("c1", "mongodb", c1_extra))).expect("save c1");
    block(services.connections().upsert(config("c2", "postgres", json!({})))).expect("save c2");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services.clone());
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(TableMetaCache::new());
        dbx_gpui::ddl::install(&services, cx);
        dbx_gpui::workspace::shortcuts::init(cx);
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace = slot.borrow_mut().take().expect("workspace");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let ready = workspace.clone();
    wait_until(&mut cx, |cx| {
        cx.update(|_, cx| ready.read(cx).connections_loaded() && ready.read(cx).open_tabs_ready())
    });
    Harness { workspace, services, cx }
}

fn collection(connection: &str, database: &str, name: &str, kind: &str) -> TreeNode {
    let mut node =
        TreeNode::new(format!("{connection}:{database}:{name}"), name, NodeType::Other("mongo-collection".into()));
    node.connection_id = Some(connection.into());
    node.database = Some(database.into());
    node.meta = Some(json!({ "collectionKind": kind }));
    node
}

impl Harness {
    fn connect(&mut self, id: &str) {
        let workspace = self.workspace.clone();
        self.cx.update(|_, cx| {
            let tree = workspace.read(cx).sidebar_tree().clone();
            tree.update(cx, |tree, _| tree.mark_connected_for_test(id));
        });
    }

    fn open(&mut self, node: TreeNode) -> Option<String> {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_document_browser(node, window, cx))
        })
    }

    fn tabs(&mut self) -> Vec<TabRecord> {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).tabs().to_vec())
    }

    fn active_id(&mut self) -> Option<String> {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).active_tab_id().map(str::to_string))
    }

    fn browser(&mut self, id: &str) -> Entity<DocumentBrowser> {
        let workspace = self.workspace.clone();
        let id = id.to_string();
        self.cx
            .update(|_, cx| workspace.read(cx).document_browser(&id))
            .unwrap_or_else(|| panic!("no document browser for {id}"))
    }

    fn started(&mut self, id: &str) -> bool {
        let browser = self.browser(id);
        self.cx.update(|_, cx| browser.read(cx).is_started())
    }

    fn restore(&mut self, records: Vec<TabRecord>) {
        let mut store = TabStore::new();
        for (index, record) in records.into_iter().enumerate() {
            store.register(record, RegisterOptions { activate: index == 0, insert_after: None });
        }
        let restored = RestoredTabs { store, per_tab: HashMap::new() };
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.apply_restored_tabs(restored, window, cx))
        });
        self.cx.run_until_parked();
    }

    fn close(&mut self, ids: Vec<String>) {
        let workspace = self.workspace.clone();
        self.cx
            .update(|window, cx| workspace.update(cx, |workspace, cx| workspace.request_close_tabs(ids, window, cx)));
        self.cx.run_until_parked();
    }

    /// The saved `app_state.open_tabs` after a flush.
    fn saved_tabs(&mut self) -> Vec<Value> {
        let workspace = self.workspace.clone();
        self.cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.flush_open_tabs(cx))).detach();
        let storage = self.services.storage.clone();
        let seen: Rc<RefCell<Vec<Value>>> = Rc::default();
        let out = seen.clone();
        wait_until(&mut self.cx, move |_| {
            let saved = block(storage.load_open_tabs_state()).expect("load");
            let tabs = saved.and_then(|saved| saved["tabs"].as_array().cloned()).unwrap_or_default();
            let done = !tabs.is_empty();
            *out.borrow_mut() = tabs;
            done
        });
        let tabs = seen.borrow().clone();
        tabs
    }
}

fn mongo_record(database: &str, collection: &str, connection: &str) -> TabRecord {
    let mut record = TabRecord::blank(new_tab_id(), 1, connection, database, TabMode::Other("mongo".into()));
    record.title = format!("{database}.{collection}");
    record.sql = collection.into();
    record.table_name = Some(collection.into());
    record.extra.insert("tableMeta".into(), json!({ "tableName": collection, "tableType": "TABLE" }));
    record
}

// ------------------------------------------------------------------------------------------ tabs

#[gpui_kit::test]
fn open_registers_one_tab_and_second_click_focuses_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    let first = h.open(collection("c1", "app", "users", "collection")).expect("tab");
    let tabs = h.tabs();
    assert_eq!(tabs.len(), 1);
    assert_eq!((tabs[0].title.as_str(), tabs[0].mode.as_str()), ("app.users", "mongo"));
    assert_eq!(tabs[0].sql, "users");
    assert!(h.started(&first), "the connection is open, so the browser started");

    let second = h.open(collection("c1", "app", "orders", "collection")).expect("tab");
    assert_ne!(first, second);
    assert_eq!(h.active_id().as_deref(), Some(second.as_str()));
    assert_eq!(h.open(collection("c1", "app", "users", "collection")).as_deref(), Some(first.as_str()));
    assert_eq!(h.tabs().len(), 2, "no third tab");
    assert_eq!(h.active_id().as_deref(), Some(first.as_str()));
}

#[gpui_kit::test]
fn renamed_tab_title_does_not_break_dedupe(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    let id = h.open(collection("c1", "app", "users", "collection")).expect("tab");
    let workspace = h.workspace.clone();
    let renamed = id.clone();
    h.cx.update(|_, cx| {
        let store = workspace.read(cx).tab_store().clone();
        store.update(cx, |store, cx| {
            store.tab_mut(&renamed).expect("tab").title = "my users".into();
            cx.notify();
        });
    });
    assert_eq!(h.open(collection("c1", "app", "users", "collection")).as_deref(), Some(id.as_str()));
    assert_eq!(h.tabs().len(), 1);
}

#[gpui_kit::test]
fn different_database_same_collection_is_a_new_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    let first = h.open(collection("c1", "app", "users", "collection")).expect("tab");
    let second = h.open(collection("c1", "other", "users", "collection")).expect("tab");
    assert_ne!(first, second);
    let titles: Vec<String> = h.tabs().into_iter().map(|tab| tab.title).collect();
    assert_eq!(titles, ["app.users", "other.users"]);
}

#[gpui_kit::test]
fn view_collection_tab_records_table_type_view(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    h.open(collection("c1", "app", "recent", "view")).expect("tab");
    assert_eq!(h.tabs()[0].table_type(), Some("VIEW"));
}

#[gpui_kit::test]
fn open_on_a_non_mongo_connection_does_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    assert_eq!(h.open(collection("c2", "app", "users", "collection")), None);
    assert_eq!(h.open(collection("gone", "app", "users", "collection")), None);
    let mut no_database = collection("c1", "app", "users", "collection");
    no_database.database = None;
    assert_eq!(h.open(no_database), None);
    let mut table = collection("c1", "app", "users", "collection");
    table.node_type = NodeType::Table;
    assert_eq!(h.open(table), None);
    assert!(h.tabs().is_empty());
}

#[gpui_kit::test]
fn second_open_while_connecting_focuses_the_same_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    // `c1` is not connected: the first open registers the tab at once and waits on the connect.
    let first = h.open(collection("c1", "app", "users", "collection")).expect("tab");
    assert_eq!(h.open(collection("c1", "app", "users", "collection")).as_deref(), Some(first.as_str()));
    assert_eq!(h.tabs().len(), 1);
}

#[gpui_kit::test]
fn connect_error_is_shown_in_the_browser(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    // An unparsable URI fails at once, without a server-selection wait.
    let mut h = open_workspace(cx, dir.path(), json!({ "connection_string": "mongodb://[unclosed" }));
    let id = h.open(collection("c1", "app", "users", "collection")).expect("tab");
    let browser = h.browser(&id);
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).error_message().is_some()));
    assert!(!h.started(&id), "a failed connect never starts the browser");
}

// ---------------------------------------------------------------------------------------- restore

#[gpui_kit::test]
fn restored_mongo_tab_builds_a_browser_and_starts_on_first_activation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    let front = mongo_record("app", "users", "c1");
    let back = mongo_record("app", "orders", "c1");
    let (front_id, back_id) = (front.id.clone(), back.id.clone());
    h.restore(vec![front, back]);
    assert_eq!(h.tabs().len(), 2);
    let target = {
        let browser = h.browser(&back_id);
        h.cx.update(|_, cx| browser.read(cx).target().clone())
    };
    assert_eq!((target.database.as_str(), target.collection.as_str()), ("app", "orders"));
    assert!(h.started(&front_id), "the tab in front starts");
    assert!(!h.started(&back_id), "a hidden restored tab does not");
    let workspace = h.workspace.clone();
    let id = back_id.clone();
    h.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab(&id, window, cx)));
    h.cx.run_until_parked();
    assert!(h.started(&back_id), "its first activation starts it");
}

#[gpui_kit::test]
fn restored_mongo_tab_without_a_saved_connection_is_dropped(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.restore(vec![mongo_record("app", "users", "deleted")]);
    assert!(h.tabs().is_empty());
}

#[gpui_kit::test]
fn restored_gridfs_and_bucket_tabs_stay_parked(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let mut gridfs = mongo_record("app", "fs", "c1");
    gridfs.mode = TabMode::Other("mongo-gridfs".into());
    let mut bucket = mongo_record("app", "fs", "c1");
    bucket.mode = TabMode::Other("mongo-bucket".into());
    h.restore(vec![gridfs, bucket]);
    assert!(h.tabs().is_empty(), "no content is built for them");
    let modes: Vec<String> =
        h.saved_tabs().iter().filter_map(|tab| tab.get("mode").and_then(Value::as_str).map(str::to_string)).collect();
    assert!(modes.contains(&"mongo-gridfs".to_string()) && modes.contains(&"mongo-bucket".to_string()), "{modes:?}");
}

#[gpui_kit::test]
fn a_document_tab_saves_no_live_state(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    h.open(collection("c1", "app", "users", "collection")).expect("tab");
    let saved = h.saved_tabs();
    let mongo: Vec<&Value> = saved.iter().filter(|tab| tab["mode"] == "mongo").collect();
    assert_eq!(mongo.len(), 1);
    assert!(mongo[0].get("uiState").is_none_or(Value::is_null), "live_tab_state is None: {:?}", mongo[0]);
    assert_eq!(mongo[0]["sql"], "users");
}

// ------------------------------------------------------------------------------------------ close

#[gpui_kit::test]
fn close_tab_closes_the_browser(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    let id = h.open(collection("c1", "app", "users", "collection")).expect("tab");
    let browser = h.browser(&id);
    h.close(vec![id]);
    assert!(h.tabs().is_empty());
    assert!(h.cx.update(|_, cx| browser.read(cx).is_closed()));
}

/// Vue's `isTabDirty` is false for a data or mongo tab: pending edits show on the tab (the store's
/// activity) but closing never asks.
#[gpui_kit::test]
fn pending_changes_show_on_the_tab_and_never_ask_on_close(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    let id = h.open(collection("c1", "app", "users", "collection")).expect("tab");
    let browser = h.browser(&id);
    // The count comes from the grid's own edit path: a page is applied, then three rows are edited.
    let docs: Vec<Value> = (0..3).map(|i| json!({ "_id": i, "name": format!("n{i}") })).collect();
    h.cx.update(|_, cx| {
        browser.update(cx, |browser, cx| browser.apply_documents(std::sync::Arc::new(docs), 1, cx).detach())
    });
    let grid_browser = browser.clone();
    wait_until(&mut h.cx, move |cx| cx.update(|_, cx| grid_browser.read(cx).grid().is_some()));
    let grid = h.cx.update(|_, cx| browser.read(cx).grid().cloned()).expect("grid");
    h.cx.update(|_, cx| {
        grid.update(cx, |grid, cx| {
            grid.update_pending(cx, |pending| {
                for row in 0..3 {
                    pending.set_cell(RowRef::Source(row), 1, json!("edited"), &json!("orig"));
                }
            })
        })
    });
    h.cx.run_until_parked();
    assert_eq!(h.tabs()[0].activity.pending_changes, 3);
    h.close(vec![id]);
    assert!(h.tabs().is_empty(), "closed without a dialog");
    let workspace = h.workspace.clone();
    assert!(h.cx.update(|_, cx| workspace.read(cx).close_confirm().is_none()));
}

#[gpui_kit::test]
fn the_tab_content_is_a_document_variant(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    h.connect("c1");
    let id = h.open(collection("c1", "app", "users", "collection")).expect("tab");
    let workspace = h.workspace.clone();
    let content = h.cx.update(|_, cx| workspace.read(cx).content(&id).cloned());
    assert!(matches!(content, Some(TabContent::Document(_))));
    assert!(content.is_some_and(|content| content.document().is_some()));
}

// ------------------------------------------------------------- the hidden-tab memory bound (R4, fix F1)

mod hidden_payloads {
    use std::sync::{Arc, Mutex};

    use dbx_app::documents::{DocumentQueryResult, FindRequest};
    use dbx_gpui::document::browser::LoadIntent;
    use dbx_gpui::document::load::DocumentBackend;
    use futures::future::BoxFuture;

    use super::*;

    /// Answers every find with two documents and records each request.
    #[derive(Default)]
    struct Counting(Mutex<Vec<FindRequest>>);

    impl DocumentBackend for Counting {
        fn find(&self, req: FindRequest) -> BoxFuture<'static, Result<DocumentQueryResult, String>> {
            self.0.lock().unwrap().push(req);
            Box::pin(async {
                Ok(DocumentQueryResult {
                    documents: vec![json!({ "_id": 1, "n": 1 }), json!({ "_id": 2, "n": 2 })],
                    raw_documents: None,
                    extended_documents: None,
                    total: 2,
                    total_is_exact: true,
                    next_cursor: None,
                })
            })
        }

        fn count(
            &self,
            _: String,
            _: String,
            _: String,
            _: Option<String>,
            _: String,
        ) -> BoxFuture<'static, Result<u64, String>> {
            Box::pin(async { Ok(2) })
        }

        fn cancel(&self, _: String) -> BoxFuture<'static, bool> {
            Box::pin(async { true })
        }
    }

    fn holds(h: &mut Harness, id: &str) -> bool {
        let browser = h.browser(id);
        h.cx.update(|_, cx| browser.read(cx).holds_payload())
    }

    fn open_loaded(h: &mut Harness, backend: &Arc<Counting>, name: &str) -> String {
        let id = h.open(collection("c1", "app", name, "collection")).expect("tab");
        let browser = h.browser(&id);
        let backend: Arc<dyn DocumentBackend> = backend.clone();
        // The load the open started went to the real backend; this one replaces it with the fake's rows.
        h.cx.update(|_, cx| {
            browser.update(cx, |browser, cx| {
                browser.set_backend(backend);
                browser.load(0, LoadIntent::Open, cx).detach();
            })
        });
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).holds_payload()));
        id
    }

    #[gpui_kit::test]
    fn hidden_tabs_beyond_eight_drop_their_rows_and_reload_on_activation(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({}));
        h.connect("c1");
        let backend = Arc::new(Counting::default());
        let ids: Vec<String> = (0..11).map(|i| open_loaded(&mut h, &backend, &format!("coll{i}"))).collect();
        // Eleven tabs, the last in front: ten hidden, eight of them keep their rows (the two oldest let go).
        let kept: Vec<bool> = ids.iter().map(|id| holds(&mut h, id)).collect();
        assert_eq!(kept, [false, false, true, true, true, true, true, true, true, true, true], "{kept:?}");
        let dropped = h.browser(&ids[0]);
        h.cx.update(|_, cx| {
            let browser = dropped.read(cx);
            assert!(browser.documents().is_empty(), "no documents");
            assert!(browser.copy_documents().is_none(), "no extended copies");
            let rows = browser.grid().map(|grid| grid.read(cx).result().rows.len());
            assert!(rows.is_none_or(|rows| rows == 0), "the grid shows no rows: {rows:?}");
        });

        // Showing the dropped tab again reloads its page once.
        let finds_before = backend.0.lock().unwrap().len();
        let (workspace, id) = (h.workspace.clone(), ids[0].clone());
        h.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab(&id, window, cx)));
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| dropped.read(cx).holds_payload()));
        assert_eq!(backend.0.lock().unwrap().len(), finds_before + 1, "one find reloads the page");
        assert!(holds(&mut h, &ids[0]));
    }
}

// ------------------------------------------------------- review B fixes: retry, revive, restore, tab switch

mod review_b {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use dbx_app::documents::{DocumentQueryResult, FindRequest};
    use dbx_gpui::document::load::DocumentBackend;
    use futures::future::BoxFuture;
    use tokio::sync::Notify;

    use super::*;

    #[derive(Default)]
    struct State {
        finds: usize,
        error: Option<String>,
        gates: VecDeque<Arc<Notify>>,
    }

    /// Answers every find with two documents; a find can fail or wait on a gate.
    #[derive(Default)]
    struct Scripted(Mutex<State>);

    impl Scripted {
        fn finds(&self) -> usize {
            self.0.lock().unwrap().finds
        }

        fn fail_with(&self, message: Option<&str>) {
            self.0.lock().unwrap().error = message.map(str::to_string);
        }

        fn gate(&self) -> Arc<Notify> {
            let gate = Arc::new(Notify::new());
            self.0.lock().unwrap().gates.push_back(gate.clone());
            gate
        }
    }

    impl DocumentBackend for Scripted {
        fn find(&self, _: FindRequest) -> BoxFuture<'static, Result<DocumentQueryResult, String>> {
            let (gate, error) = {
                let mut state = self.0.lock().unwrap();
                state.finds += 1;
                (state.gates.pop_front(), state.error.clone())
            };
            Box::pin(async move {
                if let Some(gate) = gate {
                    gate.notified().await;
                }
                match error {
                    Some(message) => Err(message),
                    None => Ok(DocumentQueryResult {
                        documents: vec![json!({ "_id": 1, "n": 1 }), json!({ "_id": 2, "n": 2 })],
                        raw_documents: None,
                        extended_documents: None,
                        total: 2,
                        total_is_exact: true,
                        next_cursor: None,
                    }),
                }
            })
        }

        fn count(
            &self,
            _: String,
            _: String,
            _: String,
            _: Option<String>,
            _: String,
        ) -> BoxFuture<'static, Result<u64, String>> {
            Box::pin(async { Ok(2) })
        }

        fn cancel(&self, _: String) -> BoxFuture<'static, bool> {
            Box::pin(async { true })
        }
    }

    fn install(h: &mut Harness, id: &str) -> Arc<Scripted> {
        let backend = Arc::new(Scripted::default());
        let browser = h.browser(id);
        let seam: Arc<dyn DocumentBackend> = backend.clone();
        h.cx.update(|_, cx| browser.update(cx, |browser, _| browser.set_backend(seam)));
        backend
    }

    fn activate(h: &mut Harness, id: &str) {
        let (workspace, id) = (h.workspace.clone(), id.to_string());
        h.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.activate_tab(&id, window, cx)));
        h.cx.run_until_parked();
    }

    /// A restored pair: `front` starts with the real backend, `back` waits for its first activation, so the
    /// test can put a fake under it first.
    fn restore_pair(h: &mut Harness) -> (String, String) {
        h.connect("c1");
        let front = mongo_record("app", "front", "c1");
        let back = mongo_record("app", "back", "c1");
        let ids = (front.id.clone(), back.id.clone());
        h.restore(vec![front, back]);
        ids
    }

    /// I3 (a failed connect): the tab is not dead. Opening the collection again connects and loads.
    #[gpui_kit::test]
    fn connect_error_retries_on_reopen(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({ "connection_string": "mongodb://[unclosed" }));
        let node = collection("c1", "app", "users", "collection");
        let id = h.open(node.clone()).expect("tab");
        let browser = h.browser(&id);
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).error_message().is_some()));
        assert!(!h.started(&id));
        let backend = install(&mut h, &id);
        h.connect("c1");
        assert_eq!(h.open(node).as_deref(), Some(id.as_str()), "the same tab");
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).documents().len() == 2));
        assert!(h.started(&id));
        assert_eq!(backend.finds(), 1);
        assert!(h.cx.update(|_, cx| browser.read(cx).error_message().is_none()));
    }

    /// I3 (the Retry button): a failed connect and then Retry connects and starts the same browser.
    #[gpui_kit::test]
    fn retry_button_after_a_failed_connect_starts_the_browser(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({ "connection_string": "mongodb://[unclosed" }));
        let id = h.open(collection("c1", "app", "users", "collection")).expect("tab");
        let browser = h.browser(&id);
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).error_message().is_some()));
        let backend = install(&mut h, &id);
        h.connect("c1");
        h.cx.update(|_, cx| browser.update(cx, |browser, cx| browser.retry(cx)));
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).documents().len() == 2));
        assert_eq!(backend.finds(), 1);
    }

    /// I3 (a stopped first load): coming back to the tab loads it again, as Vue's remount does.
    #[gpui_kit::test]
    fn cancelled_first_load_restarts_on_activation(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({}));
        let (front, back) = restore_pair(&mut h);
        let backend = install(&mut h, &back);
        let _gate = backend.gate();
        activate(&mut h, &back);
        wait_until(&mut h.cx, |_| backend.finds() == 1);
        let browser = h.browser(&back);
        h.cx.update(|_, cx| browser.update(cx, |browser, cx| browser.cancel_load(cx)));
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| !browser.read(cx).is_loading()));
        activate(&mut h, &front);
        activate(&mut h, &back);
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).documents().len() == 2));
        assert_eq!(backend.finds(), 2);
    }

    /// I2/I3: a tab whose last load failed loads again when it is shown.
    #[gpui_kit::test]
    fn activating_a_tab_whose_last_load_failed_reloads_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({}));
        let (front, back) = restore_pair(&mut h);
        let backend = install(&mut h, &back);
        backend.fail_with(Some("the server went away"));
        activate(&mut h, &back);
        wait_until(&mut h.cx, |_| backend.finds() == 1);
        let browser = h.browser(&back);
        wait_until(&mut h.cx, |cx| {
            cx.update(|_, cx| {
                let browser = browser.read(cx);
                !browser.is_loading() && browser.error().is_some()
            })
        });
        backend.fail_with(None);
        activate(&mut h, &front);
        activate(&mut h, &back);
        wait_until(&mut h.cx, |cx| {
            cx.update(|_, cx| {
                let browser = browser.read(cx);
                browser.error().is_none() && browser.documents().len() == 2
            })
        });
        assert_eq!(backend.finds(), 2);
    }

    /// The hidden-tab reload must not fire for a tab that is as it was: no query on a plain switch back.
    #[gpui_kit::test]
    fn activating_an_unchanged_tab_sends_no_query(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({}));
        let (front, back) = restore_pair(&mut h);
        let backend = install(&mut h, &back);
        activate(&mut h, &back);
        let browser = h.browser(&back);
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).documents().len() == 2));
        activate(&mut h, &front);
        activate(&mut h, &back);
        h.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
        h.cx.run_until_parked();
        assert_eq!(backend.finds(), 1, "the rows on screen are the query's rows");
    }

    /// A tab that is still loading is left alone when it is shown again.
    #[gpui_kit::test]
    fn activating_a_tab_that_is_loading_sends_no_second_query(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({}));
        let (front, back) = restore_pair(&mut h);
        let backend = install(&mut h, &back);
        let gate = backend.gate();
        activate(&mut h, &back);
        wait_until(&mut h.cx, |_| backend.finds() == 1);
        activate(&mut h, &front);
        activate(&mut h, &back);
        assert_eq!(backend.finds(), 1);
        gate.notify_one();
        let browser = h.browser(&back);
        wait_until(&mut h.cx, |cx| cx.update(|_, cx| browser.read(cx).documents().len() == 2));
    }

    /// M5: a `mongo` record of a DynamoDB table, or on a connection that is no longer MongoDB, builds no browser
    /// and stays in the saved tabs.
    #[gpui_kit::test]
    fn restored_mongo_mode_tab_on_a_non_mongo_connection_is_not_built(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({}));
        let on_postgres = mongo_record("app", "users", "c2");
        let mut dynamo = mongo_record("app", "table", "c1");
        dynamo.extra.insert("tableMeta".into(), json!({ "tableName": "table", "tableType": "DYNAMODB TABLE" }));
        let (postgres_id, dynamo_id) = (on_postgres.id.clone(), dynamo.id.clone());
        h.restore(vec![on_postgres, dynamo]);
        assert!(h.tabs().is_empty(), "no browser for either");
        let saved = h.saved_tabs();
        let ids: Vec<&str> = saved.iter().filter_map(|tab| tab["id"].as_str()).collect();
        assert!(ids.contains(&postgres_id.as_str()) && ids.contains(&dynamo_id.as_str()), "kept as saved: {ids:?}");
    }

    /// M1: an open cell editor of the collection grid commits when another tab comes to the front
    /// (`useDataGridEditor.ts:2084-2098`).
    #[gpui_kit::test]
    fn tab_switch_commits_the_mongo_grid_cell_editor(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut h = open_workspace(cx, dir.path(), json!({}));
        let (front, back) = restore_pair(&mut h);
        install(&mut h, &back);
        activate(&mut h, &back);
        let browser = h.browser(&back);
        wait_until(&mut h.cx, |cx| {
            cx.update(|_, cx| browser.read(cx).grid().is_some() && browser.read(cx).documents().len() == 2)
        });
        h.cx.run_until_parked();
        let cell = h.cx.debug_bounds("grid-td-0-1").expect("a cell");
        h.cx.simulate_click(cell.center(), gpui_kit::Modifiers::none());
        h.cx.simulate_keystrokes("enter");
        h.cx.run_until_parked();
        h.cx.simulate_input("changed");
        h.cx.run_until_parked();
        assert_eq!(h.cx.update(|_, cx| browser.read(cx).pending_change_count(cx)), 0, "still open, not committed");
        activate(&mut h, &front);
        assert_eq!(h.cx.update(|_, cx| browser.read(cx).pending_change_count(cx)), 1, "committed by the switch");
    }
}
