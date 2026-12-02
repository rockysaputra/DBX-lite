//! The tree over the Redis bus (P5.2 Task 2): key stats and alias edits relabel the `redis-db`
//! rows by id.

use std::cell::RefCell;
use std::rc::Rc;

use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use gpui_kit::{px, size, AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::{SidebarBackend, SidebarTree};
use crate::i18n::{I18n, Locale};
use crate::redis::alias::Aliases;
use crate::redis::bus::{redis_bus, KeyStats, RedisBusEvent};
use crate::redis::sidebar::redis_database_nodes;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::node::TreeNode;
use crate::theme::DbxTheme;

fn redis_config() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Cache", "db_type": "redis", "host": "127.0.0.1", "port": 6379, "username": "", "password": "",
    }))
    .expect("config")
}

/// Loads the rows `redis_database_nodes` builds for two databases.
struct Backend;

impl SidebarBackend for Backend {
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async move { Ok(config.id) })
    }

    fn disconnect(&self, _: String) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn load_children(
        &self,
        config: ConnectionConfig,
        node: TreeNode,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        let rows = (node.id == "c1").then(|| {
            let dbs = vec![
                dbx_app::redis::RedisDatabaseInfo { db: 0, keys: 3 },
                dbx_app::redis::RedisDatabaseInfo { db: 1, keys: 7 },
            ];
            redis_database_nodes("c1", &config, &dbs)
        });
        Box::pin(async move { Ok(rows) })
    }
}

fn expanded_tree(cx: &mut TestAppContext) -> (Entity<SidebarTree>, VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(EditorSettingsView::from_stored(None, Platform::current()));
        cx.set_global(DbxTheme::light());
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let tree = cx.new(|cx| SidebarTree::with_backend(Rc::new(Backend), window, cx));
        *out.borrow_mut() = Some(tree.clone());
        gpui_kit::component::Root::new(tree, window, cx)
    });
    let tree = slot.borrow_mut().take().expect("tree");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(320.), px(800.)));
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.set_connections(vec![redis_config()], None, Vec::new(), cx)));
    cx.run_until_parked();
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.toggle("c1", cx)));
    cx.run_until_parked();
    (tree, cx)
}

fn label_of(tree: &Entity<SidebarTree>, cx: &mut VisualTestContext, id: &str) -> Option<String> {
    let handle = tree.clone();
    cx.update(|_, cx| handle.read(cx).node(id).map(|node| node.label.clone()))
}

fn emit(cx: &mut VisualTestContext, event: RedisBusEvent) {
    cx.update(|_, cx| {
        let bus = redis_bus(cx);
        bus.update(cx, |_, cx| cx.emit(event));
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn bus_event_updates_tree_label(cx: &mut TestAppContext) {
    let (tree, mut cx) = expanded_tree(cx);
    assert_eq!(label_of(&tree, &mut cx, "c1:db0").as_deref(), Some("db0 (3)"));

    emit(
        &mut cx,
        RedisBusEvent::KeyStats {
            connection_id: "c1".into(),
            db: 0,
            stats: KeyStats { total: Some(5), ..Default::default() },
        },
    );
    assert_eq!(label_of(&tree, &mut cx, "c1:db0").as_deref(), Some("db0 (5)"));

    emit(
        &mut cx,
        RedisBusEvent::KeyStats {
            connection_id: "c1".into(),
            db: 0,
            stats: KeyStats { total_delta: Some(-1), ..Default::default() },
        },
    );
    assert_eq!(label_of(&tree, &mut cx, "c1:db0").as_deref(), Some("db0 (4)"));
    // The other database and an unknown one are untouched.
    emit(
        &mut cx,
        RedisBusEvent::KeyStats {
            connection_id: "c1".into(),
            db: 9,
            stats: KeyStats { total: Some(1), ..Default::default() },
        },
    );
    assert_eq!(label_of(&tree, &mut cx, "c1:db1").as_deref(), Some("db1 (7)"));
    assert_eq!(label_of(&tree, &mut cx, "c1:db9"), None);
}

#[gpui_kit::test]
fn alias_changed_relabels_nodes(cx: &mut TestAppContext) {
    let (tree, mut cx) = expanded_tree(cx);
    let aliases: Aliases = [("1".to_string(), " sessions ".to_string())].into_iter().collect();
    emit(&mut cx, RedisBusEvent::AliasChanged { connection_id: "c1".into(), aliases });
    assert_eq!(label_of(&tree, &mut cx, "c1:db1").as_deref(), Some("db1 · sessions (7)"));
    assert_eq!(label_of(&tree, &mut cx, "c1:db0").as_deref(), Some("db0 (3)"));

    // Counts keep working after the relabel, and an empty map clears the alias.
    emit(
        &mut cx,
        RedisBusEvent::KeyStats {
            connection_id: "c1".into(),
            db: 1,
            stats: KeyStats { total: Some(8), ..Default::default() },
        },
    );
    assert_eq!(label_of(&tree, &mut cx, "c1:db1").as_deref(), Some("db1 · sessions (8)"));
    emit(&mut cx, RedisBusEvent::AliasChanged { connection_id: "c1".into(), aliases: Aliases::new() });
    assert_eq!(label_of(&tree, &mut cx, "c1:db1").as_deref(), Some("db1 (8)"));
}

/// `RH:930-935` (P5.2 Task 3): a click on a `redis-db` row opens its tab and never expands it.
#[gpui_kit::test]
fn redis_db_click_emits_open_not_expand(cx: &mut TestAppContext) {
    let (tree, mut cx) = expanded_tree(cx);
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let handle = tree.clone();
    cx.update(|_, cx| {
        cx.subscribe(&handle, move |_, event: &super::SidebarEvent, _| {
            if let super::SidebarEvent::OpenRedisDb { node } = event {
                sink.borrow_mut().push(node.id.clone());
            }
        })
        .detach();
    });
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.toggle("c1:db0", cx)));
    cx.run_until_parked();
    assert_eq!(*events.borrow(), vec!["c1:db0".to_string()]);
    let handle = tree.clone();
    let expanded = cx.update(|_, cx| handle.read(cx).state().expanded.contains("c1:db0"));
    assert!(!expanded, "a redis-db row never expands");
    // A second click opens (focuses) again.
    let handle = tree.clone();
    cx.update(|_, cx| handle.update(cx, |tree, cx| tree.toggle("c1:db0", cx)));
    assert_eq!(events.borrow().len(), 2);
}
