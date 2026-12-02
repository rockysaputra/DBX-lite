//! The tree over MongoDB collection rows (P5.5 Task 2): a click, a double click and View Data open the
//! document browser (`SidebarEvent::OpenDocument`) and a collection row never toggles. Enter is not a
//! row key in Vue (`RH:1143-1195`), so it does nothing.

use std::cell::RefCell;
use std::rc::Rc;

use dbx_app::documents::CollectionInfo;
use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

use super::{SidebarBackend, SidebarEvent, SidebarTree};
use crate::document::sidebar::{mongo_collection_nodes, mongo_database_nodes};
use crate::i18n::{I18n, Locale};
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::actions::KeyInput;
use crate::sidebar::menus::{DocumentMenuAction, MenuAction};
use crate::sidebar::node::TreeNode;
use crate::theme::DbxTheme;

const COLLECTION: &str = "c1:app:people";

fn mongo_config() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Docs", "db_type": "mongodb", "host": "127.0.0.1", "port": 27017, "username": "", "password": "",
    }))
    .expect("config")
}

/// Loads the rows the Mongo builders produce: one database, two collections.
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
        let rows = match node.node_type.as_str() {
            "connection" => Some(mongo_database_nodes("c1", &config, vec!["app".into(), "admin".into()])),
            "mongo-db" => {
                let infos = ["people", "orders"]
                    .map(|name| CollectionInfo { name: name.into(), ..Default::default() })
                    .into_iter()
                    .collect();
                Some(mongo_collection_nodes("c1", "app", infos))
            }
            _ => None,
        };
        Box::pin(async move { Ok(rows) })
    }
}

struct Harness {
    tree: Entity<SidebarTree>,
    cx: VisualTestContext,
    opened: Rc<RefCell<Vec<String>>>,
}

fn harness(cx: &mut TestAppContext, settings: Value) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(EditorSettingsView::from_stored(Some(&settings), Platform::current()));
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
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    let handle = tree.clone();
    cx.update(|_, cx| {
        handle.update(cx, |tree, cx| tree.set_connections(vec![mongo_config()], None, Vec::new(), cx));
        cx.subscribe(&handle, move |_, event: &SidebarEvent, _| {
            if let SidebarEvent::OpenDocument { node } = event {
                sink.borrow_mut().push(node.id.clone());
            }
        })
        .detach();
    });
    cx.run_until_parked();
    for id in ["c1", "c1:app"] {
        let handle = tree.clone();
        cx.update(|_, cx| handle.update(cx, |tree, cx| tree.toggle(id, cx)));
        cx.run_until_parked();
    }
    Harness { tree, cx, opened }
}

impl Harness {
    fn click(&mut self, id: &str, click_count: usize) {
        let handle = self.tree.clone();
        self.cx.update(|_, cx| handle.update(cx, |tree, cx| tree.row_clicked(id, Modifiers::none(), click_count, cx)));
        self.cx.run_until_parked();
    }

    fn expanded(&mut self, id: &str) -> bool {
        let handle = self.tree.clone();
        self.cx.update(|_, cx| handle.read(cx).state().expanded.contains(id))
    }

    fn has_row(&mut self, id: &str) -> bool {
        let handle = self.tree.clone();
        self.cx.update(|_, cx| handle.read(cx).node(id).is_some())
    }
}

#[gpui_kit::test]
fn collection_rows_load_under_the_database(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    assert!(h.has_row("c1:app") && !h.has_row("c1:admin"), "system databases stay hidden");
    assert!(h.has_row(COLLECTION) && h.has_row("c1:app:orders"));
    // A non-zero view: the rows are painted in the sized window.
    let bounds =
        h.cx.debug_bounds(Box::leak(format!("sidebar-row-{COLLECTION}").into_boxed_str()))
            .expect("collection row is painted");
    assert!(bounds.size.height > px(0.) && bounds.size.width > px(0.));
}

#[gpui_kit::test]
fn single_click_on_a_collection_opens_without_toggling(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    h.click(COLLECTION, 1);
    assert_eq!(*h.opened.borrow(), [COLLECTION]);
    assert!(!h.expanded(COLLECTION), "a collection row never toggles");
}

#[gpui_kit::test]
fn second_click_of_a_pair_does_not_open_twice(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    h.click(COLLECTION, 1);
    h.click(COLLECTION, 2);
    assert_eq!(h.opened.borrow().len(), 1);
    assert!(!h.expanded(COLLECTION));
}

#[gpui_kit::test]
fn double_activation_single_click_only_selects(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({ "sidebarActivation": "double" }));
    h.click(COLLECTION, 1);
    assert!(h.opened.borrow().is_empty());
    h.click(COLLECTION, 2);
    assert_eq!(*h.opened.borrow(), [COLLECTION]);
    assert!(!h.expanded(COLLECTION));
}

/// Vue binds no Enter key on a row (`RH:1143-1195`), so the tree ignores it for a collection too.
#[gpui_kit::test]
fn enter_on_a_collection_does_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    h.click(COLLECTION, 1);
    h.opened.borrow_mut().clear();
    let handle = h.tree.clone();
    let handled = h.cx.update(|_, cx| handle.update(cx, |tree, cx| tree.handle_key(&KeyInput::new("Enter"), cx)));
    assert!(!handled);
    assert!(h.opened.borrow().is_empty());
}

#[gpui_kit::test]
fn view_data_menu_row_emits_open_document(cx: &mut TestAppContext) {
    let mut h = harness(cx, json!({}));
    let handle = h.tree.clone();
    h.cx.update(|window, cx| {
        handle.update(cx, |tree, cx| {
            tree.menu.target = Some(COLLECTION.to_string());
            tree.menu_activated(MenuAction::Document(DocumentMenuAction::ViewData), window, cx);
        })
    });
    h.cx.run_until_parked();
    assert_eq!(*h.opened.borrow(), [COLLECTION]);
    assert!(!h.expanded(COLLECTION));
}
