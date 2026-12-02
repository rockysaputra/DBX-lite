//! Save / Test / Connect from the connection dialog (P2.2 Task 5). Temp data dirs, a
//! `MemorySecretStore` and local SQLite files only.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::{ConnectionConfig, DatabaseConnectionInfo, TransportLayerConfig};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{
    connect_with_prompt, PasswordAnswer, PasswordPrompter, CONNECTION_PASSWORD_REQUIRED_MESSAGE,
};
use dbx_gpui::connections::form::{GlobalTimeouts, TimeoutInheritance};
use dbx_gpui::connections::group_options;
use dbx_gpui::connections::service::{delete_connections, save_connection, test_connection, SaveMode};
use dbx_gpui::connections::submit::SubmitConfig;
use dbx_gpui::connections::timeout_inheritance::{
    inherit_ids, inheritance_for, merge_connection_keys, persist, prune, CONNECT_IDS_KEY, QUERY_IDS_KEY,
};
use dbx_gpui::connections::ConnectionRepository;
use dbx_gpui::secrets::{split_tunnel_profile, MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::{EditorSettingsView, Platform};
use futures::future::BoxFuture;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use tempfile::TempDir;

const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };
const INHERIT: TimeoutInheritance = TimeoutInheritance { connect: true, query: true };
const OWN: TimeoutInheritance = TimeoutInheritance { connect: false, query: false };

struct Fixture {
    dir: TempDir,
    services: Services,
    store: Arc<Mutex<MemorySecretStore>>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let store = Arc::new(Mutex::new(MemorySecretStore::default()));
    let dyn_store: Arc<Mutex<dyn SecretStore>> = store.clone();
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), dyn_store).expect("services");
    Fixture { dir, services, store }
}

impl Fixture {
    fn settings(&self) -> EditorSettingsView {
        EditorSettingsView::load(&self.services.storage, services::runtime().unwrap())
    }

    fn account(&self, id: &str, key: &str) -> Option<String> {
        self.store.lock().unwrap().items.get(&format!("connection:{id}:{key}")).cloned()
    }

    fn secret_rows(&self) -> i64 {
        let db = Connection::open_with_flags(&self.services.paths.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        db.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).unwrap()
    }

    fn config_json(&self) -> Vec<String> {
        let db = Connection::open_with_flags(&self.services.paths.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let mut statement = db.prepare("SELECT config_json FROM connections").unwrap();
        statement.query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    }

    fn save(&self, config: ConnectionConfig, mode: SaveMode) -> ConnectionConfig {
        let mut settings = self.settings();
        let submit = SubmitConfig { config, inherit: OWN, global: GLOBAL };
        block(save_connection(&self.services, &submit, mode, &mut settings)).expect("save")
    }

    fn get(&self, id: &str) -> ConnectionConfig {
        block(self.services.connections().get(id)).unwrap().expect("saved connection")
    }

    fn sqlite_file(&self, name: &str, contents: &[u8]) -> String {
        let path = self.dir.path().join(name);
        std::fs::write(&path, contents).unwrap();
        path.to_string_lossy().into_owned()
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn connection(fields: Value) -> ConnectionConfig {
    let mut config = json!({ "id": "c1", "name": "Main", "host": "127.0.0.1", "port": 3306, "username": "root",
        "password": "", "database": null, "db_type": "mysql" });
    for (key, value) in fields.as_object().unwrap() {
        config[key] = value.clone();
    }
    serde_json::from_value(config).unwrap()
}

fn sqlite(id: &str, file: &str, fields: Value) -> ConnectionConfig {
    let mut config = connection(json!({ "id": id, "name": format!("Lite {id}"), "db_type": "sqlite", "host": file,
        "port": 0, "username": "" }));
    let mut value = serde_json::to_value(&config).unwrap();
    for (key, field) in fields.as_object().unwrap() {
        value[key] = field.clone();
    }
    config = serde_json::from_value(value).unwrap();
    config
}

fn new_top() -> SaveMode {
    SaveMode::New { group_id: None }
}

/// Answers each request from `answers` in turn and records `(id, name)`.
struct FakePrompter {
    answers: Mutex<Vec<Option<PasswordAnswer>>>,
    calls: Mutex<Vec<(String, String)>>,
}

impl FakePrompter {
    fn new(answers: Vec<Option<PasswordAnswer>>) -> Self {
        FakePrompter { answers: Mutex::new(answers), calls: Mutex::new(Vec::new()) }
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl PasswordPrompter for FakePrompter {
    fn request(&self, connection_id: String, connection_name: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        self.calls.lock().unwrap().push((connection_id, connection_name));
        let mut answers = self.answers.lock().unwrap();
        let answer = if answers.is_empty() { None } else { answers.remove(0) };
        Box::pin(async move { answer })
    }
}

fn answer(password: &str, remember: bool) -> Option<PasswordAnswer> {
    Some(PasswordAnswer { password: password.into(), remember })
}

const MAIN_PW: &str = "main-pw-1";
const SSH_PW: &str = "ssh-pw-2";
const URL_PW: &str = "url-pw-3";

fn secret_connection() -> ConnectionConfig {
    connection(json!({
        "password": MAIN_PW,
        "url_params": format!("useSSL=false&password={URL_PW}"),
        "transport_layers": [{ "type": "ssh", "id": "hop1", "host": "jump", "user": "u", "password": SSH_PW }],
    }))
}

#[test]
fn save_new_keeps_connection_secrets_empty() {
    let f = fixture();
    f.save(secret_connection(), new_top());

    assert_eq!(f.secret_rows(), 0);
    let rows = f.config_json();
    assert_eq!(rows.len(), 1);
    for secret in [MAIN_PW, SSH_PW, URL_PW] {
        assert!(!rows[0].contains(secret), "{secret} leaked into config_json");
    }
    assert_eq!(f.account("c1", "password").as_deref(), Some(MAIN_PW));
    let saved = f.get("c1");
    assert_eq!(saved.password, MAIN_PW);
    assert_eq!(saved.url_params.as_deref(), Some(format!("useSSL=false&password={URL_PW}").as_str()));
}

#[test]
fn save_password_off_stores_no_password_account() {
    let f = fixture();
    // Saved with the password first, then edited with "Save password" off.
    f.save(connection(json!({ "password": MAIN_PW })), new_top());
    assert_eq!(f.account("c1", "password").as_deref(), Some(MAIN_PW));

    let saved = f.save(connection(json!({ "password": "typed-pw", "save_password": false })), SaveMode::Edit);
    assert!(saved.password.is_empty(), "the returned copy is the persisted one");
    assert_eq!(f.account("c1", "password"), None);
    assert!(f.get("c1").password.is_empty());
    let runtime = block(async { f.services.state.configs.read().await.get("c1").cloned() }).expect("runtime config");
    assert!(runtime.password.is_empty());
    assert!(!f.config_json()[0].contains("typed-pw"));
    assert_eq!(f.secret_rows(), 0);

    // A new connection with the option off never gets an account either.
    f.save(connection(json!({ "id": "c2", "password": "typed-2", "save_password": false })), new_top());
    assert_eq!(f.account("c2", "password"), None);
    assert!(f.store.lock().unwrap().items.values().all(|value| value != "typed-2"));
}

#[test]
fn edit_save_keeps_untouched_secrets() {
    let f = fixture();
    f.save(secret_connection(), new_top());
    let accounts_before = f.store.lock().unwrap().items.clone();

    let mut edited = f.get("c1");
    edited.name = "Renamed".into();
    f.save(edited, SaveMode::Edit);

    assert_eq!(f.store.lock().unwrap().items, accounts_before);
    let reloaded = f.get("c1");
    assert_eq!(reloaded.name, "Renamed");
    assert_eq!(reloaded.password, MAIN_PW);
    assert_eq!(f.secret_rows(), 0);
}

#[test]
fn edit_of_missing_connection_saves_nothing() {
    let f = fixture();
    f.save(connection(json!({ "id": "gone" })), SaveMode::Edit);
    assert!(block(f.services.connections().get("gone")).unwrap().is_none());
}

fn grouped_layout() -> Value {
    json!({
        "groups": [{ "id": "g1", "name": "A", "collapsed": true }, { "id": "g2", "name": "B", "collapsed": true }],
        "order": [
            { "type": "group", "id": "g1", "children": [
                { "type": "connection", "id": "a" },
                { "type": "group", "id": "g2", "children": [{ "type": "connection", "id": "b" }] }
            ] },
            { "type": "connection", "id": "c" }
        ]
    })
}

#[test]
fn upsert_in_group_appends_to_target_group() {
    let f = fixture();
    let repo = f.services.connections();
    for id in ["a", "b", "c"] {
        block(repo.upsert(connection(json!({ "id": id })))).unwrap();
    }
    block(repo.save_layout(&grouped_layout())).unwrap();

    f.save(connection(json!({ "id": "n1" })), SaveMode::New { group_id: Some("g2".into()) });
    let layout = block(repo.load_layout()).unwrap().unwrap();
    assert_eq!(
        layout["order"][0]["children"][1]["children"],
        json!([{ "type": "connection", "id": "b" }, { "type": "connection", "id": "n1" }])
    );
    assert_eq!(layout["groups"][1]["collapsed"], json!(false), "the target group is expanded");

    f.save(connection(json!({ "id": "n2" })), new_top());
    let layout = block(repo.load_layout()).unwrap().unwrap();
    assert_eq!(layout["order"].as_array().unwrap().last(), Some(&json!({ "type": "connection", "id": "n2" })));

    // An unknown group falls back to the top level.
    block(repo.upsert_in_group(connection(json!({ "id": "n3" })), Some("missing"))).unwrap();
    let layout = block(repo.load_layout()).unwrap().unwrap();
    assert_eq!(layout["order"].as_array().unwrap().last(), Some(&json!({ "type": "connection", "id": "n3" })));

    // Edit (and an upsert of an existing id) leaves the layout byte-identical.
    let before = block(repo.load_layout()).unwrap().unwrap().to_string();
    let mut edited = f.get("n1");
    edited.name = "Edited".into();
    f.save(edited.clone(), SaveMode::Edit);
    block(repo.upsert_in_group(edited, Some("g1"))).unwrap();
    assert_eq!(block(repo.load_layout()).unwrap().unwrap().to_string(), before);
}

#[test]
fn group_options_paths() {
    assert_eq!(
        group_options(Some(&grouped_layout())),
        vec![("g1".to_string(), "A".to_string()), ("g2".to_string(), "A / B".to_string())]
    );
    assert!(group_options(None).is_empty());
    // A group missing from `groups` is skipped with its subtree.
    let orphan = json!({ "groups": [{ "id": "g2", "name": "B" }], "order": [
        { "type": "group", "id": "g1", "children": [{ "type": "group", "id": "g2", "children": [] }] }] });
    assert!(group_options(Some(&orphan)).is_empty());
}

#[test]
fn timeout_inheritance_persisted_and_pruned() {
    let mut settings = EditorSettingsView::from_stored(None, Platform::Other);
    assert!(persist("x", INHERIT, GLOBAL, &mut settings));
    assert_eq!(inherit_ids(&settings, CONNECT_IDS_KEY), ["x"]);
    assert_eq!(inherit_ids(&settings, QUERY_IDS_KEY), ["x"]);
    assert_eq!(inheritance_for("x", &settings), INHERIT);
    assert!(!persist("x", INHERIT, GLOBAL, &mut settings), "unchanged");

    assert!(persist("y", TimeoutInheritance { connect: true, query: false }, GLOBAL, &mut settings));
    assert_eq!(inherit_ids(&settings, CONNECT_IDS_KEY), ["x", "y"]);
    assert!(persist("x", OWN, GLOBAL, &mut settings));
    assert_eq!(inheritance_for("x", &settings), OWN);
    assert_eq!(inherit_ids(&settings, CONNECT_IDS_KEY), ["y"]);

    assert!(prune(&["x".to_string()], &mut settings));
    assert!(inherit_ids(&settings, CONNECT_IDS_KEY).is_empty());
    assert!(!prune(&["x".to_string()], &mut settings));
}

#[test]
fn save_persists_inheritance_and_applies_global_timeouts() {
    let f = fixture();
    let mut settings = f.settings();
    let inherit = |config: ConnectionConfig| SubmitConfig { config, inherit: INHERIT, global: GLOBAL };
    block(save_connection(&f.services, &inherit(connection(json!({ "id": "a" }))), new_top(), &mut settings)).unwrap();
    assert_eq!(inheritance_for("a", &f.settings()), INHERIT, "saved to storage");

    // Editing another connection with a new global connect timeout updates "a" too.
    let submit = SubmitConfig {
        config: connection(json!({ "id": "b", "connect_timeout_secs": 25 })),
        inherit: OWN,
        global: GlobalTimeouts { connect_secs: 25, query_secs: 60 },
    };
    block(save_connection(&f.services, &submit, new_top(), &mut settings)).unwrap();
    assert_eq!(f.get("a").connect_timeout_secs, 25);
    assert_eq!(f.settings().get("globalConnectTimeoutSecs"), Some(&json!(25)));
    assert_eq!(inheritance_for("b", &f.settings()), OWN);
}

#[test]
fn save_writes_only_its_keys_over_a_newer_settings_change() {
    let f = fixture();
    let mut snapshot = f.settings();
    let base = snapshot.clone();
    // The settings page commits a change after the dialog's Save took its copy.
    let mut newer = f.settings();
    newer.set_raw("fontSize", json!(21));
    newer.save(&f.services.storage, services::runtime().unwrap()).unwrap();

    let submit = SubmitConfig {
        config: connection(json!({ "id": "a" })),
        inherit: INHERIT,
        global: GlobalTimeouts { connect_secs: 25, query_secs: 60 },
    };
    block(save_connection(&f.services, &submit, new_top(), &mut snapshot)).unwrap();

    let stored = f.settings();
    assert_eq!(stored.get("fontSize"), Some(&json!(21)), "the newer change is kept");
    assert_eq!(stored.get("globalConnectTimeoutSecs"), Some(&json!(25)));
    assert_eq!(inheritance_for("a", &stored), INHERIT);

    // In memory: only the keys this save changed land on the live global.
    let mut live = newer.clone();
    assert!(merge_connection_keys(&base, &snapshot, &mut live));
    assert_eq!(live.get("fontSize"), Some(&json!(21)));
    assert_eq!(live.get("globalConnectTimeoutSecs"), Some(&json!(25)));
    assert_eq!(inheritance_for("a", &live), INHERIT);
}

#[test]
fn failed_connection_save_leaves_settings_saved_first() {
    // Vue order: persistGlobalTimeoutDrafts and persistTimeoutInheritance save the settings
    // before persistConnections, so a rejected connection list leaves them saved.
    let f = fixture();
    let mut settings = f.settings();
    // SQLite in memory with a persistent attachment: the repository's validation rejects it.
    let mut config = sqlite("bad", ":memory:", json!({}));
    config.attached_databases =
        serde_json::from_value(json!([{ "name": "aux", "path": "/tmp/aux.db" }])).expect("attachment");
    let submit = SubmitConfig { config, inherit: INHERIT, global: GlobalTimeouts { connect_secs: 30, query_secs: 60 } };
    let error = block(save_connection(&f.services, &submit, new_top(), &mut settings)).unwrap_err();
    assert!(error.contains("in-memory"), "{error}");

    let stored = f.settings();
    assert_eq!(stored.get("globalConnectTimeoutSecs"), Some(&json!(30)));
    assert_eq!(inheritance_for("bad", &stored), INHERIT);
    assert_eq!(inheritance_for("bad", &settings), INHERIT, "the caller's copy matches what is stored");
    assert!(block(f.services.connections().get("bad")).unwrap().is_none());
    assert!(f.config_json().is_empty());
    assert_eq!(f.secret_rows(), 0);
}

#[test]
fn delete_prunes_timeout_inheritance() {
    let f = fixture();
    let mut settings = f.settings();
    for id in ["a", "b"] {
        let submit = SubmitConfig {
            config: connection(json!({ "id": id, "password": MAIN_PW })),
            inherit: INHERIT,
            global: GLOBAL,
        };
        block(save_connection(&f.services, &submit, new_top(), &mut settings)).unwrap();
    }
    assert_eq!(inherit_ids(&f.settings(), CONNECT_IDS_KEY), ["a", "b"]);

    block(delete_connections(&f.services, &["a".to_string()], &mut settings)).unwrap();
    let stored = f.settings();
    assert_eq!(inherit_ids(&stored, CONNECT_IDS_KEY), ["b"]);
    assert_eq!(inherit_ids(&stored, QUERY_IDS_KEY), ["b"]);
    assert_eq!(inherit_ids(&settings, CONNECT_IDS_KEY), ["b"]);
    assert!(block(f.services.connections().get("a")).unwrap().is_none());
    assert_eq!(f.account("a", "password"), None, "secrets go with the connection");
    assert_eq!(f.account("b", "password").as_deref(), Some(MAIN_PW));
}

/// `removeSidebarTableNameFiltersForConnections`: deleting a connection drops its table-name
/// filter scopes and keeps the other connections'.
#[test]
fn delete_drops_table_name_filters() {
    use dbx_gpui::sidebar::table_name_filter::STORAGE_KEY;
    let f = fixture();
    let mut settings = f.settings();
    for id in ["a", "b"] {
        let submit = SubmitConfig {
            config: connection(json!({ "id": id, "password": MAIN_PW })),
            inherit: INHERIT,
            global: GLOBAL,
        };
        block(save_connection(&f.services, &submit, new_top(), &mut settings)).unwrap();
    }
    let filter = json!({ "includePatterns": ["t*"], "excludePatterns": [] });
    let stored = json!({ "a:db:": filter.clone(), "b:db:": filter.clone() });
    block(f.services.storage.save_open_tabs_state_with_key(STORAGE_KEY, &stored)).unwrap();
    block(delete_connections(&f.services, &["a".to_string()], &mut settings)).unwrap();
    let after = block(f.services.storage.load_open_tabs_state_with_key(STORAGE_KEY)).unwrap().unwrap();
    let keys: Vec<&String> = after.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["b:db:"]);
}

#[test]
fn save_database_info_keeps_secrets_out() {
    let f = fixture();
    f.save(secret_connection(), new_top());
    let info: DatabaseConnectionInfo =
        serde_json::from_value(json!({ "product_name": "MySQL", "product_version": "8.0.36" })).expect("database info");
    block(f.services.connections().save_database_info("c1", Some(info.clone()))).unwrap();
    assert_eq!(f.secret_rows(), 0);
    assert_eq!(f.get("c1").database_info, Some(info));
    assert_eq!(f.get("c1").password, MAIN_PW);
}

#[test]
fn tunnel_profiles_come_from_the_hydrated_override() {
    let f = fixture();
    let profile: TransportLayerConfig = serde_json::from_value(json!({ "type": "ssh", "id": "tp1", "name": "T",
        "host": "h", "password": "tp-pw-1" }))
    .unwrap();
    let (blanked, secrets) = split_tunnel_profile(&profile);
    {
        let mut store = f.store.lock().unwrap();
        for (account, secret) in &secrets {
            store.items.insert(account.clone(), secret.clone());
        }
    }
    block(f.services.storage.save_tunnel_profiles(&[blanked])).expect("save profiles");

    assert!(block(f.services.connections().tunnel_profiles()).unwrap().is_empty(), "empty before load_all");
    block(f.services.connections().load_all()).unwrap();
    let profiles = block(f.services.connections().tunnel_profiles()).unwrap();
    assert_eq!(profiles, vec![profile]);
    match &profiles[0] {
        TransportLayerConfig::Ssh(ssh) => assert_eq!(ssh.password, "tp-pw-1"),
        other => panic!("unexpected profile {other:?}"),
    }
}

#[test]
fn test_connection_uses_the_given_config() {
    let f = fixture();
    let file = f.sqlite_file("test.db", b"");
    let result = block(test_connection(&f.services, sqlite("t1", &file, json!({}))));
    assert!(result.is_ok(), "{result:?}");
    assert!(f.config_json().is_empty(), "Test saves nothing");
}

#[test]
fn connect_sqlite_without_prompt() {
    let f = fixture();
    let file = f.sqlite_file("plain.db", b"");
    let config = sqlite("s1", &file, json!({}));
    f.save(config.clone(), new_top());
    let prompter = FakePrompter::new(vec![]);
    assert_eq!(block(connect_with_prompt(&f.services, config, &prompter)), Ok("s1".to_string()));
    assert!(prompter.calls().is_empty());
}

#[test]
fn connect_prompts_when_password_not_saved() {
    let f = fixture();
    let file = f.sqlite_file("locked.db", b"");
    let config = sqlite("s2", &file, json!({ "save_password": false }));
    f.save(config.clone(), new_top());
    let prompter = FakePrompter::new(vec![None]);
    let result = block(connect_with_prompt(&f.services, f.get("s2"), &prompter));
    assert_eq!(result, Err(CONNECTION_PASSWORD_REQUIRED_MESSAGE.to_string()));
    assert_eq!(prompter.calls(), vec![("s2".to_string(), "Lite s2".to_string())]);
}

#[test]
fn prompted_password_is_kept_for_the_session_only() {
    let f = fixture();
    let file = f.sqlite_file("session.db", b"");
    f.save(sqlite("s3", &file, json!({ "save_password": false })), new_top());
    let prompter = FakePrompter::new(vec![answer("session-pw", false)]);
    assert_eq!(block(connect_with_prompt(&f.services, f.get("s3"), &prompter)), Ok("s3".to_string()));
    assert!(block(dbx_app::connect::session_credential_status(&f.services.state, "s3")));
    assert_eq!(f.account("s3", "password"), None);
    assert!(!f.get("s3").save_password);
    assert!(f.store.lock().unwrap().items.values().all(|value| value != "session-pw"));

    // The session credential skips the prompt next time.
    let again = FakePrompter::new(vec![]);
    assert_eq!(block(connect_with_prompt(&f.services, f.get("s3"), &again)), Ok("s3".to_string()));
    assert!(again.calls().is_empty());
}

#[test]
fn remembered_prompt_password_goes_to_keychain() {
    let f = fixture();
    let file = f.sqlite_file("remember.db", b"");
    f.save(sqlite("s4", &file, json!({ "save_password": false })), new_top());
    let prompter = FakePrompter::new(vec![answer("remember-pw", true)]);
    assert_eq!(block(connect_with_prompt(&f.services, f.get("s4"), &prompter)), Ok("s4".to_string()));

    let saved = f.get("s4");
    assert!(saved.save_password);
    assert_eq!(saved.password, "remember-pw");
    assert_eq!(f.account("s4", "password").as_deref(), Some("remember-pw"));
    assert_eq!(f.secret_rows(), 0);
    assert!(f.config_json().iter().all(|json| !json.contains("remember-pw")));
}

/// Writes database info for its connection while the prompt is open (P2.3's
/// `refreshConnectedDatabaseInfo` can do that during a connect), then answers.
struct InfoWritingPrompter {
    repo: Arc<ConnectionRepository>,
    answer: Option<PasswordAnswer>,
}

impl PasswordPrompter for InfoWritingPrompter {
    fn request(&self, connection_id: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        let repo = self.repo.clone();
        let answer = self.answer.clone();
        Box::pin(async move {
            let info: DatabaseConnectionInfo =
                serde_json::from_value(json!({ "product_name": "SQLite", "product_version": "3" })).unwrap();
            repo.save_database_info(&connection_id, Some(info)).await.unwrap();
            answer
        })
    }
}

#[test]
fn remembered_password_survives_a_database_info_change() {
    let f = fixture();
    let file = f.sqlite_file("remember-info.db", b"");
    f.save(sqlite("s4i", &file, json!({ "save_password": false })), new_top());
    let prompter = InfoWritingPrompter { repo: f.services.connections().clone(), answer: answer("remember-pw", true) };
    assert_eq!(block(connect_with_prompt(&f.services, f.get("s4i"), &prompter)), Ok("s4i".to_string()));

    // `connectionConfigFingerprint` leaves out database_info, so the save still happens.
    let saved = f.get("s4i");
    assert!(saved.save_password);
    assert!(saved.database_info.is_some());
    assert_eq!(f.account("s4i", "password").as_deref(), Some("remember-pw"));
}

#[test]
fn sqlite_missing_encryption_password_prompts_again_once() {
    let f = fixture();
    let file = f.sqlite_file("garbage.db", b"this is not a sqlite database at all.....");
    let config = sqlite("s5", &file, json!({}));
    f.save(config.clone(), new_top());

    let cancelled = FakePrompter::new(vec![None]);
    assert_eq!(
        block(connect_with_prompt(&f.services, config.clone(), &cancelled)),
        Err(CONNECTION_PASSWORD_REQUIRED_MESSAGE.to_string())
    );
    assert_eq!(cancelled.calls().len(), 1);

    let wrong = FakePrompter::new(vec![answer("wrong", false), answer("again", false)]);
    let result = block(connect_with_prompt(&f.services, config, &wrong));
    assert!(result.is_err());
    assert_eq!(wrong.calls().len(), 1, "one retry only");
}
