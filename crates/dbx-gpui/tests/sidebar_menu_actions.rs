//! The data steps behind the sidebar context menu (P2.3 Task 9), over the real
//! `ServicesBackend`: temp data dirs, a `MemorySecretStore`, no network. The menu model is tested in
//! `sidebar/menus.rs` and the click-to-action wiring in `sidebar/view/tests_menu.rs`.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::form::{GlobalTimeouts, TimeoutInheritance};
use dbx_gpui::connections::service::{save_connection, SaveMode};
use dbx_gpui::connections::submit::SubmitConfig;
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::sidebar::view::{DefaultEdit, DefaultOutcome, ServicesBackend, SidebarBackend};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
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
    fn account(&self, id: &str) -> Option<String> {
        self.store.lock().unwrap().items.get(&format!("connection:{id}:password")).cloned()
    }

    fn secret_rows(&self) -> i64 {
        let db = Connection::open_with_flags(&self.services.paths.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).unwrap()
    }

    /// Saves a MySQL connection with a password (`save_password` as given).
    fn add(&self, id: &str, save_password: bool) {
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": id, "name": format!("Conn {id}"), "host": "127.0.0.1", "port": 3306, "username": "root",
            "password": PASSWORD, "database": null, "db_type": "mysql", "save_password": save_password,
        }))
        .unwrap();
        let submit = SubmitConfig {
            config,
            inherit: TimeoutInheritance { connect: false, query: false },
            global: GlobalTimeouts { connect_secs: 10, query_secs: 60 },
        };
        let mut settings = EditorSettingsView::load(&self.services.storage, services::runtime().unwrap());
        block(save_connection(&self.services, &submit, SaveMode::New { group_id: None }, &mut settings)).expect("save");
    }

    fn get(&self, id: &str) -> ConnectionConfig {
        block(self.services.connections().get(id)).unwrap().expect("saved")
    }
}

#[test]
fn set_default_database_keeps_secrets() {
    let f = fixture();
    f.add("c1", true);
    assert_eq!(f.get("c1").database, None);
    assert_eq!(f.secret_rows(), 0);

    let outcome =
        block(f.backend.set_connection_default("c1".into(), DefaultEdit::Database(Some("shop".into())))).expect("set");
    // The database is part of the runtime fingerprint, so the cached tree rows go.
    assert_eq!(outcome, DefaultOutcome { changed: true, fingerprint_changed: true });
    let saved = f.get("c1");
    assert_eq!(saved.database.as_deref(), Some("shop"));
    assert_eq!(saved.password, PASSWORD, "the secret still hydrates");
    assert_eq!(f.account("c1").as_deref(), Some(PASSWORD), "the password account is unchanged");
    assert_eq!(f.secret_rows(), 0, "Storage never receives secrets");

    // The same value again is a no-op; clearing sets `None`.
    let again =
        block(f.backend.set_connection_default("c1".into(), DefaultEdit::Database(Some("shop".into())))).unwrap();
    assert_eq!(again, DefaultOutcome::default());
    let cleared = block(f.backend.set_connection_default("c1".into(), DefaultEdit::Database(None))).unwrap();
    assert!(cleared.changed && cleared.fingerprint_changed);
    assert_eq!(f.get("c1").database, None);
    assert_eq!(f.account("c1").as_deref(), Some(PASSWORD));
    // Clearing what is not set is a no-op, and an unknown connection changes nothing.
    assert_eq!(
        block(f.backend.set_connection_default("c1".into(), DefaultEdit::Database(None))).unwrap(),
        DefaultOutcome::default()
    );
    assert_eq!(
        block(f.backend.set_connection_default("gone".into(), DefaultEdit::Database(Some("x".into())))).unwrap(),
        DefaultOutcome::default()
    );
}

#[test]
fn clear_default_schema() {
    let f = fixture();
    f.add("c1", true);
    let set =
        block(f.backend.set_connection_default("c1".into(), DefaultEdit::Schema(Some("  public ".into())))).unwrap();
    // `default_schema` is excluded from the runtime fingerprint: nothing reconnects.
    assert_eq!(set, DefaultOutcome { changed: true, fingerprint_changed: false });
    assert_eq!(f.get("c1").default_schema.as_deref(), Some("public"), "the schema is trimmed");
    // A blank schema is refused (`defaultSchema` empty).
    assert_eq!(
        block(f.backend.set_connection_default("c1".into(), DefaultEdit::Schema(Some("   ".into())))).unwrap(),
        DefaultOutcome::default()
    );
    let cleared = block(f.backend.set_connection_default("c1".into(), DefaultEdit::Schema(None))).unwrap();
    assert_eq!(cleared, DefaultOutcome { changed: true, fingerprint_changed: false });
    assert_eq!(f.get("c1").default_schema, None);
    assert_eq!(f.account("c1").as_deref(), Some(PASSWORD));
    assert_eq!(f.secret_rows(), 0);
}

#[test]
fn disconnect_and_forget_password() {
    let f = fixture();
    f.add("c1", false);
    let mut config = f.get("c1");
    config.password = PASSWORD.into();
    // A connection that asked not to save its password keeps the typed one in memory this run.
    dbx_app::connect::record_session_credential(&f.services.state, &config, "c1");
    assert!(block(dbx_app::connect::session_credential_status(&f.services.state, "c1")));

    block(f.backend.forget_session_credential("c1".into())).expect("forgotten");
    assert!(!block(dbx_app::connect::session_credential_status(&f.services.state, "c1")));
    // Forgetting a credential that is not there fails loudly (the menu shows `connection.saveFailed`).
    assert!(block(f.backend.forget_session_credential("c1".into())).is_err());
    // The saved configuration is untouched.
    assert_eq!(f.get("c1").name, "Conn c1");
}

#[test]
fn close_database_connection_without_a_pool_is_ok() {
    let f = fixture();
    f.add("c1", true);
    block(f.backend.close_database_connection("c1".into(), "shop".into())).expect("nothing to close");
}
