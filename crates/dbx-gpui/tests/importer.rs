//! Task 16: `import_from_tauri` against fixture WebKit and Tauri data dirs built
//! in temp dirs. Never touches the owner's real stores.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::storage::{DataDbImportResult, Storage};
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::import::convert::{
    import_from_tauri, previous_import, ImportOptions, ImportReport, ImportSources, KeyOutcome,
};
use dbx_gpui::import::secrets::{MemorySecretSink, SecretSink};
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::editor_defaults;
use dbx_gpui::settings::keys::{LOCALE, SIDEBAR_WIDTH, THEME};
use dbx_gpui::settings::{BoolParse, Disposition, SettingKind, SettingsStore, ThemeMode, IMPORT_KEY, REGISTRY};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    sources: ImportSources,
    target: AppPaths,
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(|unit| unit.to_le_bytes()).collect()
}

fn sqlite_connection() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "fixture-sqlite",
        "name": "Fixture",
        "db_type": "sqlite",
        "host": "/tmp/fixture.sqlite",
        "port": 0,
        "username": "",
        "password": "",
        "save_password": false,
    }))
    .unwrap()
}

/// A WebKit website-data tree (modern layout) holding `items`, and a Tauri data
/// dir whose `dbx.db` has one saved SQLite connection (and `tauri_editor`, if any).
fn fixture_raw(items: Vec<(String, Vec<u8>)>, tauri_editor: Option<Value>) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let website = root.path().join("webkit/WebsiteData");
    let origin_dir = website.join("Default/aa/bb");
    fs::create_dir_all(origin_dir.join("LocalStorage")).unwrap();
    fs::write(origin_dir.join("origin"), b"\x00tauri\x00localhost").unwrap();
    let conn = Connection::open(origin_dir.join("LocalStorage/localstorage.sqlite3")).unwrap();
    conn.execute_batch(
        "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL ON CONFLICT FAIL)",
    )
    .unwrap();
    for (key, value) in &items {
        conn.execute("INSERT INTO ItemTable VALUES (?1, ?2)", (key, value)).unwrap();
    }
    drop(conn);

    let tauri = root.path().join("tauri");
    fs::create_dir_all(&tauri).unwrap();
    let rt = services::runtime().unwrap();
    let storage = rt.block_on(Storage::open(&tauri.join("dbx.db"))).unwrap();
    rt.block_on(storage.save_connections(&[sqlite_connection()])).unwrap();
    if let Some(editor) = tauri_editor {
        rt.block_on(storage.save_editor_settings(&editor)).unwrap();
    }
    drop(storage);

    let target = AppPaths::at(root.path().join("target"));
    let sources = ImportSources { webkit_website_data: website, local_storage_override: None, tauri_data_dir: tauri };
    Fixture { root, sources, target }
}

fn fixture(items: &[(&str, &str)]) -> Fixture {
    fixture_raw(items.iter().map(|(k, v)| (k.to_string(), utf16(v))).collect(), None)
}

fn run(fixture: &Fixture, dry_run: bool, reseed: bool) -> ImportReport {
    let mut sink = MemorySecretSink::default();
    run_with(fixture, ImportOptions { dry_run, reseed, ..ImportOptions::default() }, &mut sink).expect("import")
}

fn run_with(fixture: &Fixture, options: ImportOptions, sink: &mut MemorySecretSink) -> Result<ImportReport, String> {
    import_from_tauri(&fixture.sources, &fixture.target, &options, sink)
}

/// Every secret the Tauri fixture of `with_secrets` holds, by Keychain account.
fn expected_secrets() -> BTreeMap<String, String> {
    [
        ("connection:fixture-sqlite:password", "pw-secret-1"),
        ("connection:mqtt1:mqtt.auth.password", "mqtt-secret-2"),
        ("tunnel_profile:tp1:password", "ssh-secret-3"),
        ("tunnel_profile:tp1:key_passphrase", "kp-secret-4"),
        ("ai_config:ai1:apiKey", "sk-secret-5"),
        ("app_settings:local_device_secret", "dev-secret-6"),
        ("connection:rocket1:external_config.extra.secretKey", "rocket-secret-8"),
        ("connection:kafka1:external_config.extra.saslPassword", "kafka-secret-9"),
        ("connection:kafka1:external_config.extra.properties.sasl.jaas.config", KAFKA_JAAS),
        ("connection:rabbit1:external_config.extra.password", "rabbit-secret-11"),
        ("ai_config:ai1:codexCliEnv", r#"{"OPENAI_API_KEY":"env-secret-12"}"#),
        // Free text: only the secret part moves; the field keeps the rest.
        ("connection:free1:url_params#password", "urlp-secret-13"),
        ("connection:free1:agent_java_options[1]#javax.net.ssl.keyStorePassword", "jks-secret-14"),
        ("connection:free1:host#password", "host-secret-15"),
        ("tunnel_profile:tp2:url#password", "tunurl-secret-16"),
        ("connection:pulsar1:external_config.adminUrl#password", "admin-secret-17"),
        ("connection:kafka2:external_config.extra.properties.sasl.jaas.config", KAFKA_OAUTH_JAAS),
        // Secret-named keys holding arrays / numbers, and the dbx-core sensitive names.
        ("connection:free1:external_config.apiKey", r#"["arr-secret-19",20]"#),
        ("connection:free1:external_config.passwd", "9876543210123"),
        ("connection:free1:external_config.pwd", "pwd-secret-20"),
        ("connection:free1:external_config.authorization", "Bearer authz-secret-21"),
        // JDBC-style `;name=value` properties without `?`, and several options in one string.
        ("connection:jdbc1:external_config.url#password", "jdbc-secret-22"),
        ("connection:jdbc1:external_config.endpoint#PWD", "odbc-secret-23"),
        ("connection:jdbc1:external_config.adminUrl#password", "at-secret-24"),
        ("connection:free1:agent_java_options[2]#password", "multi-secret-25"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// A stale inline password dbx-core never reads: scrubbed, not moved.
const STALE_SECRET: &str = "stale-secret-7";
/// An OAuth JAAS config: the secret is a `clientSecret=` option, not a password.
const KAFKA_OAUTH_JAAS: &str = r#"org.apache.kafka.common.security.oauthbearer.OAuthBearerLoginModule required clientId="c" clientSecret="jaas-oauth-secret-18";"#;
/// Kafka `extra.properties` are passed to the Java agent as is (`kafka.rs`).
const KAFKA_JAAS: &str =
    r#"org.apache.kafka.common.security.plain.PlainLoginModule required username="u" password="jaas-secret-10";"#;

/// Adds a secret of every kind to the fixture's Tauri `dbx.db`.
fn with_secrets(fixture: Fixture) -> Fixture {
    let conn = Connection::open(fixture.sources.tauri_data_dir.join("dbx.db")).unwrap();
    let mqtt = serde_json::to_value(dbx_core::models::connection::DatabaseType::Mqtt).unwrap();
    conn.execute("INSERT OR REPLACE INTO connection_secrets VALUES ('fixture-sqlite', 'password', 'pw-secret-1')", [])
        .unwrap();
    let mqtt_config = json!({
        "id": "mqtt1", "name": "MQTT", "db_type": mqtt, "host": "localhost", "port": 1883, "username": "u",
        "password": "", "external_config": { "auth": { "kind": "basic", "password": "mqtt-secret-2" } }
    });
    let stale = json!({ "id": "stale1", "name": "Stale", "db_type": "sqlite", "host": "/tmp/s", "port": 0,
        "username": "", "password": STALE_SECRET });
    // MQ systems keep their client settings under `external_config.extra`
    // (ConnectionDialog.vue; read by mq/adapters/{rocketmq,kafka,rabbitmq}.rs).
    let mq = serde_json::to_value(dbx_core::models::connection::DatabaseType::MessageQueue).unwrap();
    let mq_config = |id: &str, system: &str, extra: Value| {
        json!({ "id": id, "name": id, "db_type": mq, "host": "localhost", "port": 0, "username": "", "password": "",
            "external_config": { "systemKind": system, "adminUrl": "", "auth": { "kind": "none" }, "extra": extra } })
    };
    let rocket = mq_config(
        "rocket1",
        "rocketmq",
        json!({ "namesrvAddr": "h:9876", "accessKey": "rocket-access-id", "secretKey": "rocket-secret-8" }),
    );
    let kafka = mq_config(
        "kafka1",
        "kafka",
        json!({ "bootstrapServers": "h:9092", "saslPassword": "kafka-secret-9",
            "properties": { "sasl.jaas.config": KAFKA_JAAS, "sasl.kerberos.service.name": "kafka" } }),
    );
    let rabbit = mq_config("rabbit1", "rabbitmq", json!({ "addresses": "h:5672", "password": "rabbit-secret-11" }));
    let mut pulsar = mq_config("pulsar1", "pulsar", json!({}));
    pulsar["external_config"]["adminUrl"] = json!("http://admin:admin-secret-17@broker:8080/admin");
    let kafka2 = mq_config(
        "kafka2",
        "kafka",
        json!({ "bootstrapServers": "h:9092", "properties": { "sasl.jaas.config": KAFKA_OAUTH_JAAS } }),
    );
    let free = json!({
        "id": "free1", "name": "Free", "db_type": "mysql", "host": "dbuser:host-secret-15@db.example.com",
        "port": 3306, "username": "u", "password": "",
        "url_params": "useSSL=true&password=urlp-secret-13&serverTimezone=UTC",
        "agent_java_options": ["-Xmx512m", "-Djavax.net.ssl.keyStorePassword=jks-secret-14",
            "a=b password=multi-secret-25"],
        "external_config": { "apiKey": ["arr-secret-19", 20], "passwd": 9876543210123u64, "pwd": "pwd-secret-20",
            "authorization": "Bearer authz-secret-21" }
    });
    // JDBC URLs keep driver properties as `;name=value` after the authority, with no `?`
    // (SQL Server, ODBC-style `PWD=`); the `@` in `user=a@corp` is not userinfo.
    let jdbc = serde_json::to_value(dbx_core::models::connection::DatabaseType::Jdbc).unwrap();
    let jdbc_config = json!({
        "id": "jdbc1", "name": "JDBC", "db_type": jdbc, "host": "h", "port": 1433, "username": "", "password": "",
        "external_config": {
            "url": "jdbc:sqlserver://h:1433;databaseName=x;password=jdbc-secret-22;user=sa",
            "endpoint": "jdbc:odbc:DSN;UID=sa;PWD=odbc-secret-23",
            "adminUrl": "jdbc:sqlserver://h:1433;user=a@corp;password=at-secret-24"
        }
    });
    for (id, config) in [
        ("jdbc1", jdbc_config),
        ("mqtt1", mqtt_config),
        ("stale1", stale),
        ("rocket1", rocket),
        ("kafka1", kafka),
        ("rabbit1", rabbit),
        ("pulsar1", pulsar),
        ("kafka2", kafka2),
        ("free1", free),
    ] {
        conn.execute("INSERT INTO connections (id, config_json) VALUES (?1, ?2)", (id, config.to_string())).unwrap();
    }
    let tunnel = json!({ "type": "ssh", "id": "tp1", "name": "T", "host": "h", "password": "ssh-secret-3",
        "key_passphrase": "kp-secret-4" });
    conn.execute("INSERT INTO tunnel_profiles (id, config_json) VALUES ('tp1', ?1)", [tunnel.to_string()]).unwrap();
    let http_tunnel = json!({ "type": "http_tunnel", "id": "tp2", "name": "H",
        "url": "https://tun:tunurl-secret-16@tunnel.example.com/t.php", "token": "" });
    conn.execute("INSERT INTO tunnel_profiles (id, config_json) VALUES ('tp2', ?1)", [http_tunnel.to_string()])
        .unwrap();
    let ai = json!({ "provider": "openai", "apiKey": "sk-secret-5", "model": "m",
        "codexCliEnv": { "OPENAI_API_KEY": "env-secret-12" }, "codexCliPath": "/usr/local/bin/codex" });
    conn.execute(
        "INSERT INTO ai_configs (id, name, model, models, config_json, is_default) VALUES ('ai1', 'A', 'm', '[]', ?1, 0)",
        [ai.to_string()],
    )
    .unwrap();
    let settings: Option<String> =
        conn.query_row("SELECT settings_json FROM app_settings WHERE id = 1", [], |row| row.get(0)).ok();
    let mut settings: Value = settings.map_or(json!({}), |text| serde_json::from_str(&text).unwrap());
    settings["local_device_secret"] = json!("dev-secret-6");
    conn.execute("INSERT OR REPLACE INTO app_settings (id, settings_json) VALUES (1, ?1)", [settings.to_string()])
        .unwrap();
    drop(conn);
    fixture
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn assert_no_secret_bytes(dir: &Path) {
    let mut files = Vec::new();
    files_under(dir, &mut files);
    assert!(!files.is_empty(), "nothing under {}", dir.display());
    for file in files {
        // A transient SQLite sidecar (-journal) can vanish between listing and reading.
        let Ok(bytes) = fs::read(&file) else { continue };
        let needles = [
            "jaas-secret-10",
            "env-secret-12",
            "jaas-oauth-secret-18",
            "arr-secret-19",
            "authz-secret-21",
            STALE_SECRET,
        ];
        for secret in expected_secrets().values().map(String::as_str).chain(needles) {
            assert!(
                !bytes.windows(secret.len()).any(|window| window == secret.as_bytes()),
                "{secret} found in {}",
                file.display()
            );
        }
    }
}

fn open_target(fixture: &Fixture) -> (Services, SettingsStore) {
    let services = services::open(fixture.target.clone()).unwrap();
    let store = SettingsStore::open(services.storage.clone(), services::runtime().unwrap()).unwrap();
    (services, store)
}

type Row = (String, Vec<u8>, String, i64);

fn ui_rows(target: &AppPaths) -> Vec<Row> {
    let conn = Connection::open_with_flags(&target.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut stmt = conn
        .prepare("SELECT key, value, content_type, version FROM state_store WHERE key LIKE 'ui:%' ORDER BY key")
        .unwrap();
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).unwrap();
    rows.map(Result::unwrap).collect()
}

fn hash_tree(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            hash_tree(&path, out);
        } else {
            out.insert(path.clone(), Sha256::digest(fs::read(&path).unwrap()).to_vec());
        }
    }
}

fn source_hashes(fixture: &Fixture) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    hash_tree(&fixture.sources.webkit_website_data, &mut out);
    hash_tree(&fixture.sources.tauri_data_dir, &mut out);
    out
}

/// A canonical, non-default localStorage string for each registered setting kind.
fn sample(kind: &SettingKind) -> String {
    match *kind {
        SettingKind::Bool { parse: BoolParse::OneOnly, .. } => "1".to_string(),
        SettingKind::Bool { default, .. } => if default { "false" } else { "true" }.to_string(),
        SettingKind::Number { default, min, max, .. } => {
            let value = if max.is_finite() { ((min + max) / 2.0).floor() } else { default + 10.0 };
            format!("{value}")
        }
        SettingKind::Enum { values, .. } | SettingKind::OptionalEnum { values } => values.last().unwrap().to_string(),
        SettingKind::Text { .. } => "fixture-text".to_string(),
        SettingKind::Json => r#"{"k":[1,"two"]}"#.to_string(),
    }
}

#[test]
fn imports_every_registry_setting_key() {
    let mut items: BTreeMap<String, String> = BTreeMap::new();
    for spec in REGISTRY {
        if let Disposition::Setting(kind) = &spec.disposition {
            let key = if spec.prefix { format!("{}fixture", spec.key) } else { spec.key.to_string() };
            items.insert(key, sample(kind));
        }
    }
    items.insert("dbx-sidebar-width".into(), "300".into());
    items.insert("dbx-theme".into(), "dark".into());
    items.insert("dbx-locale".into(), "ja".into());
    let fixture = fixture_raw(items.iter().map(|(k, v)| (k.clone(), utf16(v))).collect(), None);

    let report = run(&fixture, false, false);
    assert_eq!(
        report.local_storage_source.as_deref(),
        Some(fixture.sources.webkit_website_data.join("Default/aa/bb/LocalStorage/localstorage.sqlite3").as_path())
    );
    assert_eq!(report.candidates.len(), 1);

    let (services, store) = open_target(&fixture);
    assert_eq!(store.get(SIDEBAR_WIDTH), 300.0);
    assert_eq!(store.get(THEME), ThemeMode::Dark);
    assert_eq!(store.get(LOCALE), Some("ja".to_string()));
    for (key, raw) in &items {
        assert_eq!(report.keys.get(key), Some(&KeyOutcome::Imported), "{key} = {raw:?}");
        let Disposition::Setting(kind) = dbx_gpui::settings::spec_for(key).unwrap().disposition else { unreachable!() };
        let expected = kind.parse_local_storage(raw).value().unwrap();
        let stored = services::runtime().unwrap().block_on(services.storage.load_state(&format!("ui:{key}"))).unwrap();
        let stored: Value = serde_json::from_slice(&stored.expect(key).0).unwrap();
        assert_eq!(stored, expected, "{key}");
    }

    let import = store.raw(IMPORT_KEY).expect("ui:__import");
    assert_eq!(import["sourcePath"], json!(report.local_storage_source.as_ref().unwrap().display().to_string()));
    assert_eq!(import["sourceSha256"].as_str().map(str::len), Some(64));
    assert!(import["importedAt"].is_number());
    assert_eq!(import["counts"]["imported"], json!(items.len()));
}

#[test]
fn storage_db_is_seeded_once() {
    let fixture = fixture(&[("dbx-theme", "dark")]);
    let first = run(&fixture, false, false);
    assert_eq!(first.storage_db, Some(DataDbImportResult::Imported));
    {
        let (services, _store) = open_target(&fixture);
        let connections = services::runtime()
            .unwrap()
            .block_on(dbx_app::connections::load_connection_configs(&services.state))
            .unwrap();
        assert_eq!(connections.len(), 1);
    }
    let second = run(&fixture, false, false);
    assert_eq!(second.storage_db, Some(DataDbImportResult::SkippedTargetHasData));
}

fn import_without_timestamp(rows: &[Row]) -> Value {
    let row = rows.iter().find(|row| row.0 == IMPORT_KEY).expect("ui:__import row");
    let mut value: Value = serde_json::from_slice(&row.1).unwrap();
    value.as_object_mut().unwrap().remove("importedAt");
    value
}

#[test]
fn import_is_idempotent() {
    let fixture = fixture(&[
        ("dbx-sidebar-width", "-5"),
        ("dbx-theme", "soft-dark"),
        ("dbx-locale", "ja"),
        ("dbx-open-tabs", r#"[{"id":"t1"}]"#),
        ("dbx-editor-settings", r#"{"fontSize":15}"#),
        ("dbx-pinned-tree-nodes", r#"["a","b"]"#),
        ("dbx-data-grid-column-layout:conn:t", r#"{"w":[1]}"#),
        ("dbx-desktop-settings", "{}"),
        ("some-other-key", "x"),
    ]);
    run(&fixture, false, false);
    let first = ui_rows(&fixture.target);
    run(&fixture, false, false);
    let second = ui_rows(&fixture.target);

    let others = |rows: &[Row]| rows.iter().filter(|row| row.0 != IMPORT_KEY).cloned().collect::<Vec<_>>();
    assert_eq!(others(&first), others(&second));
    assert!(others(&first).iter().any(|row| row.0 == "ui:legacy:dbx-open-tabs"));
    assert_eq!(import_without_timestamp(&first), import_without_timestamp(&second));
}

#[test]
fn source_is_never_modified() {
    let fixture = fixture(&[("dbx-theme", "dark"), ("dbx-editor-settings", r#"{"fontSize":15}"#)]);
    let before = source_hashes(&fixture);
    assert!(before.keys().any(|path| path.ends_with("tauri/dbx.db")));
    run(&fixture, true, false);
    run(&fixture, false, false);
    run(&fixture, false, true);
    assert_eq!(source_hashes(&fixture), before);
}

#[test]
fn malformed_and_legacy_values_normalize_and_are_reported() {
    let mut items: Vec<(String, Vec<u8>)> = [
        ("dbx-sidebar-width", "abc"),
        ("dbx-tab-bar-width", "-5"),
        ("dbx-theme", "soft-dark"),
        ("dbx-schema-diff-configs", "[{"),
        ("dbx-locale", "ja"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), utf16(v)))
    .collect();
    items.push(("dbx-corner-style".into(), vec![1, 2, 3]));
    let fixture = fixture_raw(items, None);

    let report = run(&fixture, false, false);
    assert!(matches!(report.keys["dbx-sidebar-width"], KeyOutcome::Invalid { .. }), "{:?}", report.keys);
    assert_eq!(report.keys["dbx-tab-bar-width"], KeyOutcome::Normalized { from: "-5".into(), to: json!(180.0) });
    assert_eq!(report.keys["dbx-theme"], KeyOutcome::Normalized { from: "soft-dark".into(), to: json!("dark") });
    assert!(matches!(report.keys["dbx-schema-diff-configs"], KeyOutcome::Invalid { .. }));
    assert!(matches!(report.keys["dbx-corner-style"], KeyOutcome::Invalid { .. }));
    assert_eq!(report.keys["dbx-locale"], KeyOutcome::Imported);

    let (_services, store) = open_target(&fixture);
    assert_eq!(store.get(SIDEBAR_WIDTH), 260.0);
    assert_eq!(store.raw("dbx-sidebar-width"), None);
    assert_eq!(store.raw("dbx-tab-bar-width"), Some(&json!(180.0)));
    assert_eq!(store.get(THEME), ThemeMode::Dark);
    assert_eq!(store.raw("dbx-schema-diff-configs"), None);
    let text = report.to_string();
    for key in ["dbx-sidebar-width", "dbx-tab-bar-width", "dbx-theme", "dbx-schema-diff-configs", "dbx-corner-style"] {
        assert!(text.contains(key), "{key} missing from:\n{text}");
    }
}

fn stored_editor_settings(fixture: &Fixture) -> Option<Value> {
    let services = services::open(fixture.target.clone()).unwrap();
    services::runtime().unwrap().block_on(services.storage.load_editor_settings()).unwrap()
}

#[test]
fn legacy_editor_settings_applied_only_when_absent() {
    let both = fixture(&[("dbx-editor-settings", r#"{"fontSize":15}"#), ("dbx-query-editor-font-size", "18")]);
    let report = run(&both, false, false);
    assert_eq!(report.keys["dbx-editor-settings"], KeyOutcome::LegacyApplied);
    assert!(matches!(report.keys["dbx-query-editor-font-size"], KeyOutcome::Skipped(_)));
    let stored = stored_editor_settings(&both).expect("editor settings written");
    assert_eq!(stored["fontSize"], json!(15));
    // Default-only keys are never written (Task 8 save rule).
    assert!(stored.get("executeModeDefaultVersion").is_none(), "{stored}");

    let only_font = fixture(&[("dbx-query-editor-font-size", "17px")]);
    let report = run(&only_font, false, false);
    assert_eq!(report.keys["dbx-query-editor-font-size"], KeyOutcome::LegacyApplied);
    assert_eq!(stored_editor_settings(&only_font).unwrap()["fontSize"], json!(17));

    let has_data = fixture_raw(
        vec![("dbx-editor-settings".into(), utf16(r#"{"fontSize":15}"#))],
        Some(json!({ "fontSize": 13, "queryTimeoutSecs": 120 })),
    );
    let report = run(&has_data, false, false);
    assert_eq!(report.keys["dbx-editor-settings"], KeyOutcome::LegacySkippedTargetHasData);
    assert_eq!(stored_editor_settings(&has_data).unwrap()["fontSize"], json!(13));
}

#[test]
fn export_batch_size_legacy_rule() {
    let default = editor_defaults()["exportBatchSize"].clone();
    assert_ne!(default, json!(10000));

    let unflagged = fixture(&[("dbx-editor-settings", r#"{"exportBatchSize":10000}"#)]);
    run(&unflagged, false, false);
    assert_eq!(stored_editor_settings(&unflagged).unwrap()["exportBatchSize"], default);

    let migrated = fixture(&[
        ("dbx-editor-settings", r#"{"exportBatchSize":10000}"#),
        ("dbx-export-batch-size-default-migrated-v1", "1"),
    ]);
    let report = run(&migrated, false, false);
    assert!(matches!(report.keys["dbx-export-batch-size-default-migrated-v1"], KeyOutcome::Skipped(_)));
    assert_eq!(stored_editor_settings(&migrated).unwrap()["exportBatchSize"], json!(10000));
}

#[test]
fn unknown_keys_reported_not_written() {
    let fixture = fixture(&[("some-other-key", "secret-ish"), ("dbx-theme", "dark")]);
    let report = run(&fixture, false, false);
    assert_eq!(report.keys["some-other-key"], KeyOutcome::Unknown);
    let rows = ui_rows(&fixture.target);
    assert!(!rows.iter().any(|row| row.0.contains("some-other-key")), "{rows:?}");
    assert!(rows.iter().any(|row| row.0 == "ui:dbx-theme"));
    assert!(report.to_string().contains("some-other-key"));
}

/// P4.5 R1: the ER diagram's `localStorage` keys import as `ui:` rows through the registry prefix
/// `dbx:diagram:` and the `match-enabled` flag, with no importer change.
#[test]
fn diagram_keys_import_as_ui_rows() {
    let positions_key = "dbx:diagram:positions:v1:c1:db:public";
    let layers_key = "dbx:diagram:layers:v1:c1:db:public";
    let relationships_key = "dbx:diagram:relationships:v1:c1:db:public";
    let positions = r#"{"users":{"x":40,"y":40},"orders":{"x":356,"y":40.5}}"#;
    let layers = r##"[{"id":"layer-1","name":"Core","color":"#3b82f6","tableNames":["users"],"collapsed":false,"visible":true,"layoutMode":"free"}]"##;
    let relationships = r#"[{"id":"custom:a:x:b:y:N:1","name":"n","sourceTable":"a","sourceColumn":"x","targetTable":"b","targetColumn":"y","sourceCardinality":"N","targetCardinality":"1"}]"#;
    let fixture = fixture(&[
        (positions_key, positions),
        (layers_key, layers),
        (relationships_key, relationships),
        ("dbx:diagram:match-enabled", "false"),
    ]);
    let report = run(&fixture, false, false);
    for key in [positions_key, layers_key, relationships_key, "dbx:diagram:match-enabled"] {
        assert!(
            matches!(report.keys[key], KeyOutcome::Imported | KeyOutcome::Normalized { .. }),
            "{key}: {:?}",
            report.keys[key]
        );
    }

    let first = ui_rows(&fixture.target);
    let diagram: Vec<&Row> = first.iter().filter(|row| row.0.starts_with("ui:dbx:diagram:")).collect();
    assert_eq!(diagram.len(), 4, "{diagram:?}");
    let value = |key: &str| -> Value {
        let row = diagram.iter().find(|row| row.0 == format!("ui:{key}")).unwrap_or_else(|| panic!("no ui:{key} row"));
        serde_json::from_slice(&row.1).unwrap()
    };
    assert_eq!(value(positions_key), serde_json::from_str::<Value>(positions).unwrap());
    assert_eq!(value(layers_key), serde_json::from_str::<Value>(layers).unwrap());
    assert_eq!(value(relationships_key), serde_json::from_str::<Value>(relationships).unwrap());
    assert_eq!(value("dbx:diagram:match-enabled"), json!(false));

    // Importing again changes nothing (`import_is_idempotent` holds with these keys).
    run(&fixture, false, false);
    let second = ui_rows(&fixture.target);
    let others = |rows: &[Row]| rows.iter().filter(|row| row.0 != IMPORT_KEY).cloned().collect::<Vec<_>>();
    assert_eq!(others(&first), others(&second));
}

#[test]
fn dry_run_writes_nothing() {
    let fixture = fixture(&[("dbx-theme", "dark"), ("dbx-editor-settings", r#"{"fontSize":15}"#)]);
    let report = run(&fixture, true, false);
    assert!(!fixture.target.db_path.exists());
    assert!(!fixture.target.data_dir.exists());
    // The report still says what a real run would do.
    assert_eq!(report.storage_db, Some(DataDbImportResult::Imported));
    assert_eq!(report.keys["dbx-theme"], KeyOutcome::Imported);
    assert_eq!(report.keys["dbx-editor-settings"], KeyOutcome::LegacyApplied);
    assert!(report.local_storage_source.is_some());
}

#[test]
fn reseed_backs_up_existing_db() {
    let fixture = fixture(&[("dbx-theme", "dark")]);
    run(&fixture, false, false);

    let report = run(&fixture, false, true);
    assert_eq!(report.storage_db, Some(DataDbImportResult::Imported));
    // A second reseed within the same millisecond still gets its own name.
    run(&fixture, false, true);
    let backups: Vec<String> = fs::read_dir(&fixture.target.data_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("dbx.db.bak-"))
        .collect();
    assert_eq!(backups.len(), 2, "{backups:?}");
    for name in &backups {
        let stamp = name.trim_start_matches("dbx.db.bak-");
        assert!(stamp.split('-').next().unwrap().len() >= 13, "milliseconds in {name}");
    }
    let (_services, store) = open_target(&fixture);
    assert_eq!(store.get(THEME), ThemeMode::Dark);
}

struct FailingSink;

impl SecretSink for FailingSink {
    fn store(&mut self, _account: &str, _secret: &str) -> Result<(), String> {
        Err("keychain unavailable".into())
    }
}

#[test]
fn reseed_leaves_the_target_untouched_when_the_sink_fails() {
    let fixture = with_secrets(fixture(&[("dbx-theme", "dark")]));
    run(&fixture, false, false);
    let options = ImportOptions { reseed: true, ..Default::default() };
    let error = import_from_tauri(&fixture.sources, &fixture.target, &options, &mut FailingSink).unwrap_err();
    assert!(error.contains("keychain unavailable"), "{error}");
    // Nothing was moved aside: the first import's dbx.db is still in place.
    let names: Vec<String> = fs::read_dir(&fixture.target.data_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!names.iter().any(|name| name.contains(".bak-")), "{names:?}");
    assert!(fixture.target.db_path.is_file());
    assert!(previous_import(&fixture.target).unwrap().is_some());
}

/// Buffers like the Keychain vault sink: `store` only records, `flush` fails.
#[derive(Default)]
struct UnflushableSink {
    stored: usize,
    flushes: usize,
}

impl SecretSink for UnflushableSink {
    fn store(&mut self, _account: &str, _secret: &str) -> Result<(), String> {
        assert_eq!(self.flushes, 0, "every store comes before the flush");
        self.stored += 1;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        self.flushes += 1;
        Err("keychain vault write refused".into())
    }
}

#[test]
fn a_failed_secret_flush_fails_the_import_before_dbx_db_is_written() {
    let fixture = with_secrets(fixture(&[("dbx-theme", "dark")]));
    let mut sink = UnflushableSink::default();
    let error = import_from_tauri(&fixture.sources, &fixture.target, &ImportOptions::default(), &mut sink).unwrap_err();
    assert!(error.contains("keychain vault write refused"), "{error}");
    assert_eq!((sink.stored, sink.flushes), (expected_secrets().len(), 1));
    assert!(!fixture.target.db_path.exists());
    assert!(previous_import(&fixture.target).unwrap().is_none());
}

#[test]
fn reseed_refuses_a_target_holding_secrets() {
    let fixture = fixture(&[("dbx-theme", "dark")]);
    run(&fixture, false, false);
    let conn = Connection::open(&fixture.target.db_path).unwrap();
    conn.execute("INSERT INTO connection_secrets VALUES ('x', 'password', 'gpui-written')", []).unwrap();
    drop(conn);
    let error =
        run_with(&fixture, ImportOptions { reseed: true, ..Default::default() }, &mut Default::default()).unwrap_err();
    assert!(error.contains("secret"), "{error}");
    assert!(fixture.target.db_path.exists());
}

#[test]
fn refuses_a_tauri_target_dir() {
    let fixture = fixture(&[("dbx-theme", "dark")]);
    let refused = |target: &AppPaths| {
        import_from_tauri(&fixture.sources, target, &ImportOptions::default(), &mut MemorySecretSink::default())
    };
    let tauri_like = AppPaths::at(fixture.root.path().join("com.dbx.lite"));
    let error = refused(&tauri_like).unwrap_err();
    assert!(error.contains("Tauri"), "{error}");
    assert!(!tauri_like.data_dir.exists());

    assert!(refused(&AppPaths::at(fixture.sources.tauri_data_dir.clone())).is_err());

    // A symlink to a Tauri dir, and a dir that does not exist yet inside one.
    let real = fixture.root.path().join("Support/com.dbx.lite");
    fs::create_dir_all(&real).unwrap();
    let alias = fixture.root.path().join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    for target in [alias.clone(), alias.join("new/sub")] {
        let error = refused(&AppPaths::at(target.clone())).unwrap_err();
        assert!(error.contains("Tauri"), "{}: {error}", target.display());
    }
    assert!(!alias.join("new").exists());
}

#[test]
fn secrets_move_to_the_sink_and_never_reach_disk() {
    let fixture = with_secrets(fixture(&[("dbx-theme", "dark")]));
    let mut sink = MemorySecretSink::default();
    let report = run_with(&fixture, ImportOptions::default(), &mut sink).unwrap();
    assert_eq!(report.storage_db, Some(DataDbImportResult::Imported));

    // (b) exactly the expected secrets, under the documented accounts: the 21
    // of rounds 1-3 plus the 4 JDBC-property / multi-option ones.
    assert_eq!(expected_secrets().len(), 25);
    assert_eq!(sink.items.len(), 25, "{:?}", sink.items.keys().collect::<Vec<_>>());
    assert_eq!(sink.items, expected_secrets());
    assert_eq!(report.secrets.values().sum::<usize>(), expected_secrets().len());
    assert_eq!(report.discarded_secrets, 1);
    assert!(!report.to_string().contains("pw-secret-1"));

    // (a) no secret rows, no inline secret fields, no secret bytes in any target file.
    let conn = Connection::open_with_flags(&fixture.target.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 0);
    let tunnel: String =
        conn.query_row("SELECT config_json FROM tunnel_profiles WHERE id = 'tp1'", [], |row| row.get(0)).unwrap();
    let tunnel: Value = serde_json::from_str(&tunnel).unwrap();
    assert_eq!((tunnel["password"].as_str(), tunnel["key_passphrase"].as_str()), (Some(""), Some("")));
    assert_eq!(tunnel["host"], json!("h"));
    let mqtt: String =
        conn.query_row("SELECT config_json FROM connections WHERE id = 'mqtt1'", [], |row| row.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&mqtt).unwrap()["external_config"]["auth"]["password"], json!(""));
    // MQ `extra` keeps its non-secret settings; the secrets are blanked.
    let extra = |id: &str| -> Value {
        let json: String =
            conn.query_row("SELECT config_json FROM connections WHERE id = ?1", [id], |row| row.get(0)).unwrap();
        serde_json::from_str::<Value>(&json).unwrap()["external_config"]["extra"].clone()
    };
    let rocket = extra("rocket1");
    assert_eq!((rocket["accessKey"].as_str(), rocket["secretKey"].as_str()), (Some("rocket-access-id"), Some("")));
    assert_eq!(rocket["namesrvAddr"], json!("h:9876"));
    let kafka = extra("kafka1");
    assert_eq!(kafka["saslPassword"], json!(""));
    assert_eq!(kafka["properties"]["sasl.jaas.config"], json!(""));
    assert_eq!(kafka["properties"]["sasl.kerberos.service.name"], json!("kafka"));
    let ai: String = conn.query_row("SELECT config_json FROM ai_configs", [], |row| row.get(0)).unwrap();
    let ai: Value = serde_json::from_str(&ai).unwrap();
    assert_eq!((ai["codexCliEnv"].clone(), ai["codexCliPath"].clone()), (json!({}), json!("/usr/local/bin/codex")));
    // Free-text fields keep everything but the secret, which becomes the
    // placeholder `$dbx-secret(<account suffix>)`, so they still parse and
    // hydrate puts the secret back in place.
    let config = |id: &str| -> Value {
        let json: String =
            conn.query_row("SELECT config_json FROM connections WHERE id = ?1", [id], |row| row.get(0)).unwrap();
        serde_json::from_str(&json).unwrap()
    };
    let free = config("free1");
    assert_eq!(free["url_params"], json!("useSSL=true&password=$dbx-secret(password)&serverTimezone=UTC"));
    assert_eq!(
        free["agent_java_options"],
        json!([
            "-Xmx512m",
            "-Djavax.net.ssl.keyStorePassword=$dbx-secret(javax.net.ssl.keyStorePassword)",
            "a=b password=$dbx-secret(password)"
        ])
    );
    let jdbc = config("jdbc1");
    assert_eq!(
        jdbc["external_config"]["url"],
        json!("jdbc:sqlserver://h:1433;databaseName=x;password=$dbx-secret(password);user=sa")
    );
    assert_eq!(jdbc["external_config"]["endpoint"], json!("jdbc:odbc:DSN;UID=sa;PWD=$dbx-secret(PWD)"));
    assert_eq!(
        jdbc["external_config"]["adminUrl"],
        json!("jdbc:sqlserver://h:1433;user=a@corp;password=$dbx-secret(password)")
    );
    assert_eq!(free["host"], json!("dbuser:$dbx-secret(password)@db.example.com"));
    assert_eq!(free["external_config"]["apiKey"], json!([]));
    assert_eq!(free["external_config"]["passwd"], Value::Null);
    assert_eq!(
        config("pulsar1")["external_config"]["adminUrl"],
        json!("http://admin:$dbx-secret(password)@broker:8080/admin")
    );
    let tunnel2: String =
        conn.query_row("SELECT config_json FROM tunnel_profiles WHERE id = 'tp2'", [], |row| row.get(0)).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&tunnel2).unwrap()["url"],
        json!("https://tun:$dbx-secret(password)@tunnel.example.com/t.php")
    );
    drop(conn);
    assert_no_secret_bytes(&fixture.target.data_dir);

    // The non-secret data still arrived.
    let services = services::open(fixture.target.clone()).unwrap();
    let rt = services::runtime().unwrap();
    let mut loaded = rt.block_on(services.storage.load_connections()).unwrap();
    assert_eq!(loaded.len(), 10);
    // GPUI's hydrate puts each free-text secret back where the importer cut it.
    let free = loaded.iter_mut().find(|config| config.id == "free1").unwrap();
    assert!(dbx_gpui::secrets::hydrate_connection(free, &sink).unwrap().is_empty());
    assert_eq!(free.host, "dbuser:host-secret-15@db.example.com");
    assert_eq!(free.agent_java_options[1], "-Djavax.net.ssl.keyStorePassword=jks-secret-14");
    assert_eq!(free.agent_java_options[2], "a=b password=multi-secret-25");
    drop(services);

    // A re-run seeds nothing and leaves the target clean.
    let mut again = MemorySecretSink::default();
    let report = run_with(&fixture, ImportOptions::default(), &mut again).unwrap();
    assert_eq!(report.storage_db, Some(DataDbImportResult::SkippedTargetHasData));
    assert!(again.items.is_empty());
    assert_no_secret_bytes(&fixture.target.data_dir);
}

#[test]
fn dry_run_reports_secret_counts_and_writes_nothing() {
    let fixture = with_secrets(fixture(&[("dbx-theme", "dark")]));
    let before = source_hashes(&fixture);
    let mut sink = MemorySecretSink::default();
    let report = run_with(&fixture, ImportOptions { dry_run: true, ..Default::default() }, &mut sink).unwrap();
    assert!(sink.items.is_empty());
    assert!(!fixture.target.data_dir.exists());
    assert_eq!(source_hashes(&fixture), before);
    assert_eq!(report.secrets.get("connection"), Some(&1));
    assert_eq!(report.secrets.get("connection_inline"), Some(&18));
    assert_eq!(report.secrets.get("tunnel_profile"), Some(&3));
    assert_eq!(report.secrets.get("ai"), Some(&2));
    assert_eq!(report.secrets.get("app_settings"), Some(&1));
    let text = report.to_string();
    assert!(text.contains("would move"), "{text}");
    for secret in expected_secrets().values() {
        assert!(!text.contains(secret.as_str()));
    }
}

#[test]
fn uncheckpointed_source_wal_rows_are_imported_and_the_source_is_untouched() {
    // Tauri never checkpoints on quit, so its dbx.db-wal usually holds the latest changes.
    let fixture = fixture(&[("dbx-theme", "dark")]);
    let conn = Connection::open(fixture.sources.tauri_data_dir.join("dbx.db")).unwrap();
    conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    conn.execute("INSERT INTO connection_secrets VALUES ('late', 'password', 'wal-only')", []).unwrap();
    assert!(fs::metadata(fixture.sources.tauri_data_dir.join("dbx.db-wal")).unwrap().len() > 0);
    let before = source_hashes(&fixture);

    let mut sink = MemorySecretSink::default();
    let dry = run_with(&fixture, ImportOptions { dry_run: true, ..Default::default() }, &mut sink).unwrap();
    assert_eq!(dry.storage_db, Some(DataDbImportResult::Imported));
    assert!(sink.items.is_empty());

    let report = run_with(&fixture, ImportOptions::default(), &mut sink).unwrap();
    assert_eq!(report.storage_db, Some(DataDbImportResult::Imported));
    assert!(sink.items.values().any(|secret| secret == "wal-only"), "WAL-only row not imported");
    assert_eq!(source_hashes(&fixture), before);
    drop(conn);
}

#[test]
fn previous_import_is_reported() {
    let fixture = fixture(&[("dbx-theme", "dark")]);
    assert_eq!(previous_import(&fixture.target).unwrap(), None);
    run(&fixture, false, false);
    let record = previous_import(&fixture.target).unwrap().expect("ui:__import");
    assert!(record["importedAt"].is_number());
}

#[test]
fn webdav_endpoint_password_moves_to_the_sink() {
    let fixture = fixture(&[("dbx-webdav-endpoint", "https://alice:wd-secret-77@dav.example.com/remote.php/dav")]);
    let mut sink = MemorySecretSink::default();
    let report = run_with(&fixture, ImportOptions::default(), &mut sink).unwrap();
    assert_eq!(sink.items.len(), 1, "{:?}", sink.items.keys().collect::<Vec<_>>());
    assert_eq!(sink.items.get("app_settings:dbx-webdav-endpoint#password").map(String::as_str), Some("wd-secret-77"));
    assert_eq!(report.secrets.get("app_settings"), Some(&1));
    assert!(!report.to_string().contains("wd-secret-77"));

    let rows = ui_rows(&fixture.target);
    let row = rows.iter().find(|row| row.0 == "ui:dbx-webdav-endpoint").expect("endpoint row");
    assert_eq!(serde_json::from_slice::<Value>(&row.1).unwrap(), json!("https://alice@dav.example.com/remote.php/dav"));

    let mut files = Vec::new();
    files_under(&fixture.target.data_dir, &mut files);
    for file in files {
        let Ok(bytes) = fs::read(&file) else { continue };
        assert!(!bytes.windows(12).any(|window| window == b"wd-secret-77"), "secret in {}", file.display());
    }

    // A dry run counts it without writing.
    let dry = fixture_with_endpoint_dry_run();
    assert_eq!(dry.secrets.get("app_settings"), Some(&1));
}

fn fixture_with_endpoint_dry_run() -> ImportReport {
    let fixture = fixture(&[("dbx-webdav-endpoint", "https://alice:wd-secret-77@dav.example.com/")]);
    let mut sink = MemorySecretSink::default();
    let report = run_with(&fixture, ImportOptions { dry_run: true, ..Default::default() }, &mut sink).unwrap();
    assert!(sink.items.is_empty());
    report
}
