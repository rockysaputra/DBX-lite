//! ConnectionRepository keeps every secret in the SecretStore: dbx-core Storage
//! only ever sees blanked configs. Temp data dirs and a MemorySecretStore only.

use std::sync::{Arc, Mutex};

use dbx_core::models::connection::{ConnectionConfig, DatabaseType, TransportLayerConfig};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::ConnectionRepository;
use dbx_gpui::secrets::{connection_account, split_tunnel_profile, MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    services: Services,
    store: Arc<Mutex<MemorySecretStore>>,
    repo: ConnectionRepository,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp data dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("open services");
    let store = Arc::new(Mutex::new(MemorySecretStore::default()));
    let dyn_store: Arc<Mutex<dyn SecretStore>> = store.clone();
    let repo = ConnectionRepository::new(services.state.clone(), dyn_store);
    Fixture { _dir: dir, services, store, repo }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn db(db_type: DatabaseType) -> Value {
    serde_json::to_value(db_type).unwrap()
}

fn connection(fields: Value) -> ConnectionConfig {
    let mut config = json!({ "name": "n", "host": "h", "port": 3306, "username": "u", "password": "",
        "database": null, "db_type": "mysql" });
    for (key, value) in fields.as_object().unwrap() {
        config[key] = value.clone();
    }
    serde_json::from_value(config).unwrap()
}

const SECRETS: &[&str] = &[
    "pw-main-1",
    "rs-pw-2",
    "cs-pw-3",
    "is-pw-4",
    "ssh-pw-5",
    "kp-pw-6",
    "px-pw-7",
    "tok-pw-8",
    "url-pw-9",
    "mqtt-pw-10",
    "jdbc-pw-11",
];

/// Configs that between them carry every secret in `SECRETS`.
fn secret_configs() -> Vec<ConnectionConfig> {
    vec![
        connection(json!({
            "id": "c1", "name": "Main", "password": "pw-main-1", "redis_sentinel_password": "rs-pw-2",
            "connection_string": "postgres://u:cs-pw-3@h/db", "init_script": "CREATE SECRET (SECRET 'is-pw-4');",
            "url_params": "useSSL=true&password=url-pw-9",
            "transport_layers": [
                { "type": "ssh", "id": "hop1", "host": "j", "password": "ssh-pw-5", "key_passphrase": "kp-pw-6" },
                { "type": "proxy", "id": "px", "host": "p", "password": "px-pw-7" },
                { "type": "http_tunnel", "id": "ht", "url": "https://t.example/t.php", "token": "tok-pw-8" }
            ]
        })),
        connection(json!({ "id": "mqtt1", "name": "Broker", "db_type": db(DatabaseType::Mqtt),
            "external_config": { "auth": { "kind": "basic", "password": "mqtt-pw-10" } } })),
        connection(json!({ "id": "jdbc1", "name": "Jdbc", "db_type": db(DatabaseType::Jdbc),
            "url_params": "jdbc:sqlserver://h;user=u;PWD=jdbc-pw-11;" })),
    ]
}

fn by_id(mut configs: Vec<ConnectionConfig>) -> Vec<ConnectionConfig> {
    configs.sort_by(|a, b| a.id.cmp(&b.id));
    configs
}

fn stored(fixture: &Fixture, account: &str) -> Option<String> {
    fixture.store.lock().unwrap().items.get(account).cloned()
}

#[test]
fn save_keeps_connection_secrets_table_empty() {
    let fixture = fixture();
    block(fixture.repo.save_all(&secret_configs())).expect("save");

    let db = Connection::open_with_flags(&fixture.services.paths.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open dbx.db read-only");
    let secret_rows: i64 = db.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).unwrap();
    assert_eq!(secret_rows, 0);
    let mut statement = db.prepare("SELECT config_json FROM connections").unwrap();
    let rows: Vec<String> = statement.query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(rows.len(), 3);
    for json in &rows {
        for secret in SECRETS {
            assert!(!json.contains(secret), "{secret} leaked into config_json {json}");
        }
    }
    assert_eq!(stored(&fixture, "connection:c1:password").as_deref(), Some("pw-main-1"));
}

#[test]
fn load_hydrates_from_store() {
    let fixture = fixture();
    let configs = secret_configs();
    block(fixture.repo.save_all(&configs)).expect("save");

    let loaded = block(fixture.repo.load_all()).expect("load");
    let expected: Vec<ConnectionConfig> = configs.iter().map(ConnectionConfig::canonicalized).collect();
    assert_eq!(by_id(loaded), by_id(expected));
}

#[test]
fn runtime_configs_hold_hydrated_secrets() {
    let fixture = fixture();
    let configs = vec![connection(json!({ "id": "c1", "password": "pw" }))];
    block(fixture.repo.save_all(&configs)).expect("save");
    let password = |fixture: &Fixture| block(fixture.services.state.configs.read()).get("c1").unwrap().password.clone();
    assert_eq!(password(&fixture), "pw");

    block(fixture.services.state.configs.write()).clear();
    block(fixture.repo.load_all()).expect("load");
    assert_eq!(password(&fixture), "pw");
}

#[test]
fn missing_store_item_leaves_field_blank_without_failing_load() {
    let fixture = fixture();
    block(fixture.repo.save_all(&secret_configs())).expect("save");
    fixture.store.lock().unwrap().items.remove("connection:c1:password");

    let loaded = block(fixture.repo.load_all()).expect("load despite a missing item");
    let main = loaded.iter().find(|config| config.id == "c1").unwrap();
    assert_eq!(main.password, "");
    assert_eq!(main.redis_sentinel_password, "rs-pw-2");
}

#[test]
fn save_password_false_never_stores_password() {
    let fixture = fixture();
    let configs = vec![connection(json!({ "id": "c1", "password": "pw", "save_password": false }))];
    block(fixture.repo.save_all(&configs)).expect("save");

    assert_eq!(stored(&fixture, "connection:c1:password"), None);
    let loaded = block(fixture.repo.load_all()).expect("load");
    assert_eq!(loaded[0].password, "");
    assert!(!loaded[0].save_password);
}

#[test]
fn cleared_secret_deletes_account() {
    let fixture = fixture();
    let account = connection_account("c1", "password");
    block(fixture.repo.save_all(&[connection(json!({ "id": "c1", "password": "pw" }))])).expect("save");
    assert_eq!(stored(&fixture, &account).as_deref(), Some("pw"));

    block(fixture.repo.save_all(&[connection(json!({ "id": "c1", "password": "" }))])).expect("save cleared");
    assert_eq!(stored(&fixture, &account), None);
}

#[test]
fn removed_transport_layer_deletes_its_accounts() {
    let fixture = fixture();
    let ssh = connection_account("c1", "transport_layers.hop1.ssh_password");
    let with_layer = connection(json!({ "id": "c1", "password": "pw", "transport_layers": [
        { "type": "ssh", "id": "hop1", "host": "j", "password": "ssh-pw" }] }));
    block(fixture.repo.save_all(&[with_layer])).expect("save");
    assert_eq!(stored(&fixture, &ssh).as_deref(), Some("ssh-pw"));

    block(fixture.repo.save_all(&[connection(json!({ "id": "c1", "password": "pw" }))])).expect("save without layer");
    assert_eq!(stored(&fixture, &ssh), None);
    assert_eq!(stored(&fixture, "connection:c1:password").as_deref(), Some("pw"));
}

#[test]
fn concurrent_operations_keep_every_connection() {
    let fixture = fixture();
    let configs = vec![
        connection(json!({ "id": "a", "name": "Alpha" })),
        connection(json!({ "id": "b", "name": "Beta", "password": "pw-b" })),
    ];
    block(fixture.repo.save_all(&configs)).expect("save");

    let (upserted, copy) = block(async {
        futures::join!(
            fixture.repo.upsert(connection(json!({ "id": "c", "name": "Gamma", "password": "pw-c" }))),
            fixture.repo.duplicate("b"),
        )
    });
    upserted.expect("upsert");
    let copy = copy.expect("duplicate");

    let loaded = block(fixture.repo.load_all()).expect("load");
    let ids: Vec<&str> = loaded.iter().map(|config| config.id.as_str()).collect();
    assert_eq!(loaded.len(), 4, "lost a connection: {ids:?}");
    assert!(ids.contains(&"c") && ids.contains(&copy.id.as_str()), "{ids:?}");
    assert_eq!(stored(&fixture, "connection:c:password").as_deref(), Some("pw-c"));
    assert_eq!(stored(&fixture, &connection_account(&copy.id, "password")).as_deref(), Some("pw-b"));
}

#[test]
fn failed_storage_write_keeps_old_secrets() {
    let fixture = fixture();
    let ssh = connection_account("c1", "transport_layers.hop1.ssh_password");
    let with_layer = connection(json!({ "id": "c1", "password": "pw", "transport_layers": [
        { "type": "ssh", "id": "hop1", "host": "j", "password": "ssh-pw" }] }));
    block(fixture.repo.save_all(&[with_layer])).expect("save");
    // Make the next Storage::save_connections fail inside its transaction.
    Connection::open(&fixture.services.paths.db_path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_save BEFORE INSERT ON connections BEGIN SELECT RAISE(ABORT, 'forced'); END;",
        )
        .unwrap();

    let result = block(fixture.repo.save_all(&[connection(json!({ "id": "c1", "password": "" }))]));

    assert!(result.is_err(), "save must fail");
    assert_eq!(stored(&fixture, "connection:c1:password").as_deref(), Some("pw"));
    assert_eq!(stored(&fixture, &ssh).as_deref(), Some("ssh-pw"));
}

#[test]
fn remove_deletes_accounts() {
    let fixture = fixture();
    block(fixture.repo.save_all(&secret_configs())).expect("save");
    block(fixture.repo.save_layout(&json!({ "groups": [],
        "order": [{ "type": "connection", "id": "c1" }, { "type": "connection", "id": "mqtt1" }] })))
    .expect("save layout");

    block(fixture.repo.remove(&["c1".to_string()])).expect("remove");

    let items = fixture.store.lock().unwrap().items.clone();
    assert!(items.keys().all(|account| !account.starts_with("connection:c1:")), "c1 accounts left: {items:?}");
    assert_eq!(items.get("connection:mqtt1:mqtt.auth.password").map(String::as_str), Some("mqtt-pw-10"));
    let ids: Vec<String> = block(fixture.repo.load_all()).unwrap().into_iter().map(|config| config.id).collect();
    assert!(!ids.contains(&"c1".to_string()));
    assert_eq!(ids.len(), 2);
    let layout = block(fixture.repo.load_layout()).unwrap().unwrap();
    assert_eq!(layout["order"], json!([{ "type": "connection", "id": "mqtt1" }]));
}

#[test]
fn duplicate_copies_with_suffix_and_secrets() {
    let fixture = fixture();
    let configs = vec![
        connection(json!({ "id": "a", "name": "Alpha", "password": "pw-a" })),
        connection(json!({ "id": "b", "name": "Beta" })),
        connection(json!({ "id": "c", "name": "Gamma" })),
    ];
    block(fixture.repo.save_all(&configs)).expect("save");
    block(fixture.repo.save_layout(&json!({
        "groups": [{ "id": "g1", "name": "G", "collapsed": true }],
        "order": [
            { "type": "connection", "id": "c" },
            { "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "a" }] }
        ]
    })))
    .expect("save layout");

    let copy = block(fixture.repo.duplicate("a")).expect("duplicate");

    assert_ne!(copy.id, "a");
    assert_eq!(copy.name, "Alpha (Copy)");
    assert_eq!(copy.password, "pw-a");
    assert_eq!(stored(&fixture, &connection_account(&copy.id, "password")), stored(&fixture, "connection:a:password"));
    let loaded = block(fixture.repo.load_all()).unwrap();
    assert_eq!(loaded.len(), 4);
    assert!(loaded.iter().any(|config| config.id == copy.id && config.password == "pw-a"));
    // Vue pasteConnectionClipboard + appendConnectionToLayout: the copy goes to the
    // end of the source's group (right after the source here), and the group expands.
    let layout = block(fixture.repo.load_layout()).unwrap().unwrap();
    assert_eq!(
        layout["order"],
        json!([
            { "type": "connection", "id": "c" },
            { "type": "group", "id": "g1",
                "children": [{ "type": "connection", "id": "a" }, { "type": "connection", "id": copy.id }] }
        ])
    );
    assert_eq!(layout["groups"][0]["collapsed"], json!(false));
}

#[test]
fn duplicate_appends_to_end_of_source_group() {
    let fixture = fixture();
    let configs =
        vec![connection(json!({ "id": "a", "name": "Alpha" })), connection(json!({ "id": "b", "name": "Beta" }))];
    block(fixture.repo.save_all(&configs)).expect("save");
    // Legacy `connectionIds` group form, as Vue's entryChildren still reads it.
    block(fixture.repo.save_layout(&json!({
        "groups": [{ "id": "g1", "name": "G", "collapsed": false }],
        "order": [{ "type": "group", "id": "g1", "connectionIds": ["a", "b"] }]
    })))
    .expect("save layout");

    let copy = block(fixture.repo.duplicate("a")).expect("duplicate");

    let layout = block(fixture.repo.load_layout()).unwrap().unwrap();
    assert_eq!(
        layout["order"],
        json!([{ "type": "group", "id": "g1", "children": [
            { "type": "connection", "id": "a" }, { "type": "connection", "id": "b" },
            { "type": "connection", "id": copy.id }
        ] }])
    );
}

#[test]
fn tunnel_profile_secrets_are_hydrated() {
    let fixture = fixture();
    let profile: TransportLayerConfig = serde_json::from_value(json!({ "type": "ssh", "id": "tp1", "name": "T",
        "host": "h", "password": "tp-pw-1", "key_passphrase": "tp-kp-2" }))
    .unwrap();
    let (blanked, secrets) = split_tunnel_profile(&profile);
    {
        let mut store = fixture.store.lock().unwrap();
        for (account, secret) in &secrets {
            store.items.insert(account.clone(), secret.clone());
        }
    }
    block(fixture.services.storage.save_tunnel_profiles(&[blanked])).expect("save profiles");

    block(fixture.repo.load_all()).expect("load");

    let profiles = block(fixture.services.state.tunnel_profiles_override()).expect("override set");
    assert_eq!(profiles, vec![profile.clone()]);
    match &profiles[0] {
        TransportLayerConfig::Ssh(ssh) => assert_eq!(ssh.password, "tp-pw-1"),
        other => panic!("unexpected profile {other:?}"),
    }
}
