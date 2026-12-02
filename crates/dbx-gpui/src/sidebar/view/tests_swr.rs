//! The tree view over the persisted cache (P2.3 Task 4): stale-while-revalidate, refresh with
//! `force` and `restoreExpandedChildren`, "load more", and a real SQLite connection loaded
//! through [`ServicesBackend`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use gpui_kit::{px, size, AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::backend::{LoadMode, ServicesBackend, SwrLoad};
use super::{SidebarBackend, SidebarTree};
use crate::app_paths::AppPaths;
use crate::i18n::{I18n, Locale};
use crate::secrets::{MemorySecretStore, SecretStore};
use crate::services;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::children::load_more_node;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::theme::DbxTheme;

type Rows = Vec<TreeNode>;

#[derive(Default)]
struct Script {
    modes: RefCell<Vec<(String, LoadMode)>>,
    /// The rows each node loads, in every mode.
    rows: RefCell<HashMap<String, Rows>>,
    /// Cached mode: the stored rows shown first and what the background load returns.
    stale: RefCell<HashMap<String, (Rows, Result<Rows, String>)>>,
    /// `load_next_page`: the folder's whole new list.
    pages: RefCell<HashMap<String, Rows>>,
}

struct Backend(Rc<Script>);

impl SidebarBackend for Backend {
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async move { Ok(config.id) })
    }

    fn disconnect(&self, _: String) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn load_children(&self, _: ConnectionConfig, node: TreeNode) -> BoxFuture<'static, Result<Option<Rows>, String>> {
        let rows = self.0.rows.borrow().get(&node.id).cloned();
        Box::pin(async move { Ok(rows) })
    }

    fn load_children_swr(
        &self,
        _: ConnectionConfig,
        node: TreeNode,
        mode: LoadMode,
    ) -> BoxFuture<'static, Result<SwrLoad, String>> {
        self.0.modes.borrow_mut().push((node.id.clone(), mode));
        if mode == LoadMode::Cached {
            if let Some((cached, fresh)) = self.0.stale.borrow().get(&node.id).cloned() {
                let revalidate: BoxFuture<'static, Result<Option<Rows>, String>> =
                    Box::pin(async move { fresh.map(Some) });
                return Box::pin(async move { Ok(SwrLoad { children: Some(cached), revalidate: Some(revalidate) }) });
            }
        }
        let rows = self.0.rows.borrow().get(&node.id).cloned();
        Box::pin(async move { Ok(SwrLoad { children: rows, revalidate: None }) })
    }

    fn load_next_page(
        &self,
        _: ConnectionConfig,
        folder: TreeNode,
        _offset: usize,
    ) -> BoxFuture<'static, Result<Rows, String>> {
        let rows = self.0.pages.borrow().get(&folder.id).cloned().unwrap_or_default();
        Box::pin(async move { Ok(rows) })
    }
}

fn sqlite(id: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": id, "db_type": "sqlite", "host": "/tmp/x.sqlite", "port": 0, "username": "", "password": "",
    }))
    .expect("config")
}

fn node(id: &str, label: &str, node_type: NodeType) -> TreeNode {
    let mut node = TreeNode::new(id, label, node_type);
    node.connection_id = Some("c1".into());
    node.database = Some("db".into());
    node
}

fn tree_over(
    cx: &mut TestAppContext,
    backend: Rc<dyn SidebarBackend>,
    configs: Vec<ConnectionConfig>,
) -> (Entity<SidebarTree>, VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(EditorSettingsView::from_stored(None, Platform::current()));
        cx.set_global(DbxTheme::light());
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let tree = cx.new(|cx| SidebarTree::with_backend(backend, window, cx));
        *out.borrow_mut() = Some(tree.clone());
        gpui_kit::component::Root::new(tree, window, cx)
    });
    let tree = slot.borrow_mut().take().expect("tree");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(320.), px(800.)));
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.set_connections(configs, None, Vec::new(), cx)));
    cx.run_until_parked();
    (tree, cx)
}

fn toggle(tree: &Entity<SidebarTree>, cx: &mut VisualTestContext, id: &str) {
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.toggle(id, cx)));
    cx.run_until_parked();
}

fn label_of(tree: &Entity<SidebarTree>, cx: &mut VisualTestContext, id: &str) -> Option<String> {
    let handle = tree.clone();
    cx.update(|_, cx| handle.read(cx).node(id).map(|node| node.label.clone()))
}

#[gpui_kit::test]
fn stale_hit_renders_then_revalidates(cx: &mut TestAppContext) {
    let script = Rc::new(Script::default());
    script.stale.borrow_mut().insert(
        "c1".into(),
        (
            vec![node("c1:db", "cached", NodeType::Database)],
            Ok(vec![node("c1:db", "live", NodeType::Database), node("c1:db2", "db2", NodeType::Database)]),
        ),
    );
    let (tree, mut cx) = tree_over(cx, Rc::new(Backend(script.clone())), vec![sqlite("c1")]);
    toggle(&tree, &mut cx, "c1");

    // The stored rows were replaced by the background load, which was asked for once and not as the first load.
    assert_eq!(label_of(&tree, &mut cx, "c1:db").as_deref(), Some("live"));
    assert_eq!(label_of(&tree, &mut cx, "c1:db2").as_deref(), Some("db2"));
    assert_eq!(*script.modes.borrow(), vec![("c1".to_string(), LoadMode::Cached)]);
    let handle = tree.clone();
    let (loading, loaded) = cx.update(|_, cx| {
        let state = handle.read(cx).state();
        (state.loading.contains("c1"), state.loaded.contains("c1"))
    });
    assert!(!loading && loaded);
}

#[gpui_kit::test]
fn failed_revalidation_keeps_the_stored_rows(cx: &mut TestAppContext) {
    let script = Rc::new(Script::default());
    script
        .stale
        .borrow_mut()
        .insert("c1".into(), (vec![node("c1:db", "cached", NodeType::Database)], Err("offline".into())));
    let (tree, mut cx) = tree_over(cx, Rc::new(Backend(script)), vec![sqlite("c1")]);
    toggle(&tree, &mut cx, "c1");
    assert_eq!(label_of(&tree, &mut cx, "c1:db").as_deref(), Some("cached"));
    let handle = tree.clone();
    let (loading, expanded, error) = cx.update(|_, cx| {
        let state = handle.read(cx).state();
        (state.loading.contains("c1"), state.expanded.contains("c1"), state.errors.contains_key("c1"))
    });
    assert!(!loading && expanded && !error, "a background failure is silent");
}

#[gpui_kit::test]
fn force_refresh_skips_cache_and_keeps_expanded_children(cx: &mut TestAppContext) {
    let script = Rc::new(Script::default());
    let mut folder = node("c1:db:__tables", "tree.tables", NodeType::GroupTables);
    folder.object_count = Some(1);
    script.rows.borrow_mut().insert("c1".into(), vec![node("c1:db", "db", NodeType::Database)]);
    script.rows.borrow_mut().insert("c1:db".into(), vec![folder]);
    script.rows.borrow_mut().insert("c1:db:__tables".into(), vec![node("c1:db:__tables:t1", "t1", NodeType::Table)]);
    let (tree, mut cx) = tree_over(cx, Rc::new(Backend(script.clone())), vec![sqlite("c1")]);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        toggle(&tree, &mut cx, id);
    }
    script.modes.borrow_mut().clear();

    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.refresh_node("c1", cx)));
    cx.run_until_parked();

    // The root skips the cache (and clears its stored rows); everything that was open is loaded again with `force`.
    let modes = script.modes.borrow().clone();
    assert_eq!(
        modes,
        vec![
            ("c1".to_string(), LoadMode::Refresh),
            ("c1:db".to_string(), LoadMode::Force),
            ("c1:db:__tables".to_string(), LoadMode::Force)
        ]
    );
    let handle = tree.clone();
    cx.update(|_, cx| {
        let tree = handle.read(cx);
        for id in ["c1", "c1:db", "c1:db:__tables"] {
            assert!(
                tree.state().expanded.contains(id)
                    && tree.state().loaded.contains(id)
                    && !tree.state().loading.contains(id),
                "{id}"
            );
        }
        assert!(tree.node("c1:db:__tables:t1").is_some(), "the folder's rows are back");
        let rows: Vec<String> = tree.flat_rows().into_iter().map(|row| row.id).collect();
        assert_eq!(rows, ["c1", "c1:db", "c1:db:__tables", "c1:db:__tables:t1"]);
    });
}

#[gpui_kit::test]
fn load_more_replaces_the_folders_rows(cx: &mut TestAppContext) {
    let script = Rc::new(Script::default());
    let mut folder = node("c1:db:__tables", "tree.tables", NodeType::GroupTables);
    folder.object_count = Some(1);
    folder.children = None;
    script.rows.borrow_mut().insert("c1".into(), vec![node("c1:db", "db", NodeType::Database)]);
    script.rows.borrow_mut().insert("c1:db".into(), vec![folder.clone()]);
    let more = load_more_node(&folder, 1, 1);
    let more_id = more.id.clone();
    script
        .rows
        .borrow_mut()
        .insert("c1:db:__tables".into(), vec![node("c1:db:__tables:t1", "t1", NodeType::Table), more]);
    script.pages.borrow_mut().insert(
        "c1:db:__tables".into(),
        vec![node("c1:db:__tables:t1", "t1", NodeType::Table), node("c1:db:__tables:t2", "t2", NodeType::Table)],
    );
    let (tree, mut cx) = tree_over(cx, Rc::new(Backend(script)), vec![sqlite("c1")]);
    for id in ["c1", "c1:db", "c1:db:__tables"] {
        toggle(&tree, &mut cx, id);
    }
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.load_more(&more_id, cx)));
    cx.run_until_parked();
    let handle = tree.clone();
    cx.update(|_, cx| {
        let tree = handle.read(cx);
        let rows: Vec<String> = tree.flat_rows().into_iter().map(|row| row.id).collect();
        assert_eq!(rows, ["c1", "c1:db", "c1:db:__tables", "c1:db:__tables:t1", "c1:db:__tables:t2"]);
        assert_eq!(tree.node("c1:db:__tables").unwrap().object_count, Some(2));
        assert!(tree.state().loading.is_empty());
    });
}

/// Waits for work on the dbx-core runtime, which `run_until_parked` cannot see.
fn wait_until(cx: &mut VisualTestContext, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Expanding a SQLite connection connects it and shows its database; opening the database shows
/// the folders; both are stored in the schema cache for the next session.
#[gpui_kit::test]
fn expanding_a_connected_sqlite_connection_shows_children(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let secrets: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), secrets).expect("services");
    let database = dir.path().join("shop.db");
    rusqlite::Connection::open(&database)
        .unwrap()
        .execute_batch("CREATE TABLE t1 (id INTEGER PRIMARY KEY); CREATE VIEW v1 AS SELECT id FROM t1;")
        .unwrap();
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Shop", "db_type": "sqlite", "host": database.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .unwrap();

    let backend = Rc::new(ServicesBackend::new(services.clone(), None));
    let (tree, mut cx) = tree_over(cx, backend, vec![config]);
    toggle(&tree, &mut cx, "c1");
    let handle = tree.clone();
    wait_until(&mut cx, "the database row", move |cx| cx.update(|_, cx| handle.read(cx).node("c1:main").is_some()));
    let handle = tree.clone();
    let rows: Vec<String> = cx.update(|_, cx| handle.read(cx).flat_rows().into_iter().map(|row| row.id).collect());
    assert_eq!(rows, ["c1", "c1:main"]);

    toggle(&tree, &mut cx, "c1:main");
    let handle = tree.clone();
    wait_until(&mut cx, "the object folders", move |cx| {
        cx.update(|_, cx| handle.read(cx).node("c1:main:__tables").is_some())
    });

    // The connection root and the database's folders were stored under Vue's keys.
    let runtime = services::runtime().expect("runtime");
    for key in ["c1:databases-v2", "c1:main::objects-grouped-v8"] {
        let stored = runtime.block_on(services.storage.load_schema_cache(key)).unwrap();
        assert!(stored.is_some_and(|payload| payload["version"] == 3), "{key} is stored");
    }
}
