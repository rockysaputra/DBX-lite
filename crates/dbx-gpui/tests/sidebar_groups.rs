//! The data steps behind the sidebar's groups, pins and rename (P2.3 Task 8), over the real
//! `ServicesBackend`: temp data dirs, a `MemorySecretStore`, no network.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::form::{GlobalTimeouts, TimeoutInheritance};
use dbx_gpui::connections::service::{save_connection, SaveMode};
use dbx_gpui::connections::submit::SubmitConfig;
use dbx_gpui::connections::timeout_inheritance::{inherit_ids, CONNECT_IDS_KEY, QUERY_IDS_KEY};
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::sidebar::layout::SidebarLayout;
use dbx_gpui::sidebar::view::{ServicesBackend, SidebarBackend};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use tempfile::TempDir;

const PASSWORD: &str = "main-pw-1";

struct Fixture {
    _dir: TempDir,
    services: Services,
    store: Arc<Mutex<MemorySecretStore>>,
    backend: ServicesBackend,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store = Arc::new(Mutex::new(MemorySecretStore::default()));
    let dyn_store: Arc<Mutex<dyn SecretStore>> = store.clone();
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), dyn_store).expect("services");
    let backend = ServicesBackend::new(services.clone(), None);
    Fixture { _dir: dir, services, store, backend }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

impl Fixture {
    fn settings(&self) -> EditorSettingsView {
        EditorSettingsView::load(&self.services.storage, services::runtime().unwrap())
    }

    fn account(&self, id: &str) -> Option<String> {
        self.store.lock().unwrap().items.get(&format!("connection:{id}:password")).cloned()
    }

    fn secret_rows(&self) -> i64 {
        let db = Connection::open_with_flags(&self.services.paths.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).unwrap()
    }

    /// Saves a MySQL connection with a password that inherits the global timeouts.
    fn add(&self, id: &str) {
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": id, "name": format!("Conn {id}"), "host": "127.0.0.1", "port": 3306, "username": "root",
            "password": PASSWORD, "database": null, "db_type": "mysql",
        }))
        .unwrap();
        let submit = SubmitConfig {
            config,
            inherit: TimeoutInheritance { connect: true, query: true },
            global: GlobalTimeouts { connect_secs: 10, query_secs: 60 },
        };
        let mut settings = self.settings();
        block(save_connection(&self.services, &submit, SaveMode::New { group_id: None }, &mut settings)).expect("save");
    }

    fn get(&self, id: &str) -> Option<ConnectionConfig> {
        block(self.services.connections().get(id)).unwrap()
    }
}

#[test]
fn rename_connection_saves_through_repository() {
    let f = fixture();
    f.add("c1");
    assert_eq!(f.secret_rows(), 0);
    block(f.backend.rename_connection("c1".into(), "Renamed".into())).expect("renamed");

    let saved = f.get("c1").expect("still saved");
    assert_eq!(saved.name, "Renamed");
    assert_eq!(saved.password, PASSWORD, "the secret still hydrates");
    assert_eq!(f.account("c1").as_deref(), Some(PASSWORD), "the password account is unchanged");
    assert_eq!(f.secret_rows(), 0, "Storage never receives secrets");
    assert!(block(f.backend.rename_connection("gone".into(), "x".into())).is_err());
}

#[test]
fn delete_group_with_connections_removes_keychain_accounts() {
    let f = fixture();
    for id in ["c1", "c2", "c3"] {
        f.add(id);
    }
    let mut layout = SidebarLayout::from_value(None).reconcile(&["c1".to_string(), "c2".to_string(), "c3".to_string()]);
    let group = layout.create_group("Prod", None, &mut || "g1".to_string());
    layout.move_connections_to_group(&["c1".to_string(), "c2".to_string()], Some(&group));
    block(f.backend.save_layout(layout.to_value())).expect("layout saved");
    assert_eq!(inherit_ids(&f.settings(), CONNECT_IDS_KEY), ["c1", "c2", "c3"]);

    // The tree's data step: the layout without the group and its connections, then the connections.
    let deleted = layout.delete_groups(&["g1".to_string()], true);
    assert_eq!(deleted, ["c1", "c2"]);
    block(f.backend.save_layout(layout.to_value())).expect("layout saved");
    let pruned =
        block(f.backend.delete_connections(deleted, Some(f.settings()))).expect("deleted").expect("settings back");

    for id in ["c1", "c2"] {
        assert!(f.get(id).is_none(), "{id} is gone");
        assert_eq!(f.account(id), None, "its Keychain account is gone");
    }
    assert!(f.get("c3").is_some());
    assert_eq!(f.account("c3").as_deref(), Some(PASSWORD));
    assert_eq!(f.secret_rows(), 0);
    // The timeout-inheritance ids of the deleted connections are pruned, stored and returned.
    assert_eq!(inherit_ids(&f.settings(), CONNECT_IDS_KEY), ["c3"]);
    assert_eq!(inherit_ids(&f.settings(), QUERY_IDS_KEY), ["c3"]);
    assert_eq!(inherit_ids(&pruned, CONNECT_IDS_KEY), ["c3"]);

    let stored: Value = block(f.services.connections().load_layout()).unwrap().expect("layout");
    assert_eq!(stored["groups"], json!([]));
    assert_eq!(stored["order"], json!([{"type": "connection", "id": "c3"}]));
}

#[test]
fn pins_persist_in_storage_in_order() {
    let f = fixture();
    let keys = vec!["g1".to_string(), "c1:pin:v2:%5B%22db%22%5D".to_string()];
    block(f.backend.save_pinned(keys.clone())).expect("saved");
    assert_eq!(block(f.services.storage.load_pinned_tree_node_ids()).unwrap(), keys);

    let reordered = vec![keys[1].clone(), keys[0].clone()];
    block(f.backend.save_pinned(reordered.clone())).expect("saved");
    assert_eq!(block(f.services.storage.load_pinned_tree_node_ids()).unwrap(), reordered);
}

#[test]
fn layout_saves_through_the_repository() {
    let f = fixture();
    let layout = json!({"groups": [{"id": "g1", "name": "Prod", "collapsed": true}], "order": [{"type": "group", "id": "g1", "children": []}]});
    block(f.backend.save_layout(layout.clone())).expect("saved");
    assert_eq!(block(f.services.connections().load_layout()).unwrap(), Some(layout));
}
