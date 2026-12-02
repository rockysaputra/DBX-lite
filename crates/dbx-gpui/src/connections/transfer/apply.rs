//! `applyConnectionsImport` (connectionStore.ts:8818-8854) and `applyDataGripKeychainPasswords`
//! (:8862-8914), over the repository.
//!
//! Every imported password reaches the Keychain through
//! [`ConnectionRepository::import_connections`](crate::connections::ConnectionRepository), which
//! splits the secrets out of the configs it writes to Storage. The DataGrip step reads the
//! passwords DataGrip keeps in the macOS Keychain and saves them the same way.
//!
//! Run both on `services::runtime()`.

use std::collections::{HashMap, HashSet};

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use serde_json::Value;

use super::{select_bundle, ConnectionBundle, DatagripPayload};
use crate::connections::form::TimeoutInheritance;
use crate::connections::timeout_inheritance::{global_timeouts, persist_inheritance, save_connection_keys};
use crate::connections::transfer::datagrip::{datagrip_keychain_service, datagrip_uuid_map};
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::layout::SidebarLayout;

/// What [`apply_connections_import`] returns: `{ count, layout }`.
pub struct ImportOutcome {
    /// The connections added (duplicates are skipped).
    pub count: usize,
    /// The imported layout, remapped to the saved ids and pruned to them; the import-layout
    /// confirm offers it.
    pub layout: Option<SidebarLayout>,
}

/// `labelMap` of `normalizeConnection` (connectionStore.ts:1310-1375).
const LABELS: &[(&str, &str)] = &[
    ("mysql", "MySQL"),
    ("postgres", "PostgreSQL"),
    ("sqlite", "SQLite"),
    ("redis", "Redis"),
    ("etcd", "etcd"),
    ("zookeeper", "Apache ZooKeeper"),
    ("consul", "Consul"),
    ("duckdb", "DuckDB"),
    ("clickhouse", "ClickHouse"),
    ("sqlserver", "SQL Server"),
    ("mongodb", "MongoDB"),
    ("oracle", "Oracle"),
    ("elasticsearch", "Elasticsearch"),
    ("easysearch", "Easysearch"),
    ("meilisearch", "Meilisearch"),
    ("qdrant", "Qdrant"),
    ("milvus", "Milvus"),
    ("weaviate", "Weaviate"),
    ("chromadb", "ChromaDB"),
    ("doris", "Doris"),
    ("starrocks", "StarRocks"),
    ("manticoresearch", "Manticore Search"),
    ("redshift", "Redshift"),
    ("dameng", "达梦 Dameng"),
    ("gaussdb", "GaussDB"),
    ("questdb", "QuestDB"),
    ("kwdb", "KWDB"),
    ("kingbase", "金仓KingbaseES"),
    ("highgo", "瀚高 HighGo"),
    ("uxdb", "优炫 UXDB"),
    ("yashandb", "崖山 YashanDB"),
    ("vastbase", "海量 Vastbase"),
    ("goldendb", "金篆 GoldenDB"),
    ("access", "Microsoft Access"),
    ("h2", "H2"),
    ("snowflake", "Snowflake"),
    ("trino", "Trino"),
    ("prestosql", "PrestoSQL"),
    ("hive", "Hive"),
    ("kyuubi", "Apache Kyuubi"),
    ("impala", "Apache Impala"),
    ("spark", "Apache Spark"),
    ("db2", "DB2"),
    ("informix", "Informix"),
    ("phoenix", "Apache Phoenix"),
    ("neo4j", "Neo4j"),
    ("cassandra", "Cassandra"),
    ("bigquery", "BigQuery"),
    ("spanner", "Cloud Spanner"),
    ("kylin", "Kylin"),
    ("ignite", "Apache Ignite"),
    ("ignite3", "Apache Ignite 3"),
    ("sundb", "科蓝 SUNDB"),
    ("oscar", "神通 OSCAR"),
    ("influxdb", "InfluxDB"),
    ("victoriametrics", "VictoriaMetrics"),
];

fn db_type_name(db_type: DatabaseType) -> String {
    match serde_json::to_value(db_type) {
        Ok(Value::String(name)) => name,
        _ => String::new(),
    }
}

fn db_type_from(name: &str) -> Option<DatabaseType> {
    serde_json::from_value(Value::String(name.to_string())).ok()
}

/// The parts of `normalizeConnection` (connectionStore.ts:1305-1409) that apply to a connection read
/// from a file: the driver profile and label, the Postgres-family and GoldenDB type promotion,
/// `url_params`, the attached databases and blank paths, and the timeouts (the global value when the
/// connection inherits it, 10 s for a zero connect timeout).
pub fn normalize_imported(
    mut config: ConnectionConfig,
    inherit: TimeoutInheritance,
    global: (u64, u64),
) -> ConnectionConfig {
    let type_name = db_type_name(config.db_type);
    let profile =
        config.driver_profile.clone().filter(|profile| !profile.is_empty()).unwrap_or_else(|| type_name.clone());
    let promoted = match (profile.as_str(), type_name.as_str()) {
        ("gaussdb" | "opengauss", "postgres") => Some("gaussdb"),
        ("kwdb", "postgres") => Some("kwdb"),
        ("questdb", "postgres") => Some("questdb"),
        ("redshift", "postgres") => Some("redshift"),
        ("kingbase", "postgres") => Some("kingbase"),
        ("highgo", "postgres") => Some("highgo"),
        ("uxdb", "postgres") => Some("uxdb"),
        ("vastbase", "postgres") => Some("vastbase"),
        ("goldendb", "mysql") => Some("goldendb"),
        _ => None,
    };
    if let Some(db_type) = promoted.and_then(db_type_from) {
        config.db_type = db_type;
    }
    if config.driver_label.as_deref().is_none_or(str::is_empty) {
        let label = LABELS.iter().find(|(key, _)| *key == profile).map_or(type_name, |(_, label)| (*label).to_string());
        config.driver_label = Some(label);
    }
    config.driver_profile = Some(profile);
    if config.url_params.is_none() {
        config.url_params = Some(String::new());
    }
    config.attached_databases.retain(|database| !database.name.trim().is_empty() && !database.path.trim().is_empty());
    if config.init_script.as_deref().is_some_and(|script| script.trim().is_empty()) {
        config.init_script = None;
    }
    config.docs_notes_path =
        config.docs_notes_path.take().map(|path| path.trim().to_string()).filter(|path| !path.is_empty());
    config.connect_timeout_secs = if inherit.connect {
        global.0
    } else if config.connect_timeout_secs == 0 {
        10
    } else {
        config.connect_timeout_secs
    };
    if inherit.query {
        config.query_timeout_secs = global.1;
    }
    config
}

/// `applyConnectionsImport(preview, selectedIds)`: the selected connections are saved as new
/// connections (new ids; a duplicate by name, host and port is skipped), their tunnel profiles are
/// merged, and the "Global" timeout choice an imported connection carries is kept in `settings`.
/// The layout is not applied: the caller offers it (`showImportLayoutConfirm`).
///
/// `settings` is the caller's copy of the global `EditorSettingsView`; it holds what was stored
/// even when this fails, and the caller merges the changed keys back
/// (`timeout_inheritance::merge_connection_keys`).
pub async fn apply_connections_import(
    services: &Services,
    preview: &ConnectionBundle,
    selected: Option<&[String]>,
    settings: &mut EditorSettingsView,
) -> Result<ImportOutcome, String> {
    let selected = select_bundle(preview, selected);
    let globals = global_timeouts(settings);
    let incoming: Vec<(String, ConnectionConfig)> = selected
        .connections
        .iter()
        .map(|config| {
            let (connect, query) = selected.timeout_inherit.get(&config.id).copied().unwrap_or_default();
            let normalized = normalize_imported(
                config.clone(),
                TimeoutInheritance { connect, query },
                (globals.connect_secs, globals.query_secs),
            );
            (config.id.clone(), normalized)
        })
        .collect();

    let base = settings.clone();
    let repository = services.connections();
    let imported = repository.import_connections(incoming).await?;

    // The profiles the added connections reference (a duplicate's stay as they are).
    let added: HashSet<&str> = imported.added.iter().map(|(old, _)| old.as_str()).collect();
    let referenced: HashSet<&str> = selected
        .connections
        .iter()
        .filter(|config| added.contains(config.id.as_str()))
        .flat_map(|config| config.transport_layers.iter())
        .map(|layer| layer.profile_id())
        .filter(|id| !id.is_empty())
        .collect();
    let profiles: Vec<_> =
        selected.tunnel_profiles.iter().filter(|profile| referenced.contains(profile.id())).cloned().collect();
    if !profiles.is_empty() {
        repository.merge_tunnel_profiles(profiles).await?;
    }

    let mut inheritance_changed = false;
    for (old, new) in &imported.added {
        let (connect, query) = selected.timeout_inherit.get(old).copied().unwrap_or_default();
        inheritance_changed |= persist_inheritance(new, TimeoutInheritance { connect, query }, settings);
    }
    if inheritance_changed {
        save_connection_keys(&base, settings, &services.storage).await?;
    }

    let layout = selected.layout.as_ref().map(|layout| {
        let ids: Vec<String> = imported.id_map.values().cloned().collect();
        layout.remap_connection_ids(&imported.id_map).filter_by_connection_ids(&ids)
    });
    services.secrets().lock().map_err(|_| "Secret store lock poisoned".to_string())?.flush()?;
    Ok(ImportOutcome { count: imported.added.len(), layout })
}

/// The password of the macOS Keychain item `service`, "" when there is none or the user declined
/// the system prompt (`read_keychain_password`: `security find-generic-password -s <service> -w`).
#[cfg(target_os = "macos")]
pub fn read_system_keychain_password(service: &str) -> String {
    let output =
        dbx_core::process::new_std_command("security").args(["find-generic-password", "-s", service, "-w"]).output();
    match output {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout).trim().to_string(),
        _ => String::new(),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn read_system_keychain_password(_service: &str) -> String {
    String::new()
}

/// `applyDataGripKeychainPasswords`: DataGrip keeps passwords in the macOS Keychain under
/// `IntelliJ Platform DB — <data source uuid>`. Every saved connection whose name, host, port and
/// database match an imported data source (Vue matches across the whole list) takes the password
/// found; the rest are left alone. Returns how many were filled. `read` is the Keychain lookup
/// ([`read_system_keychain_password`] in the app; tests pass a fake).
///
/// The passwords go to the vault through the repository (never to Storage); nothing is logged.
pub async fn apply_datagrip_keychain_passwords(
    services: &Services,
    payload: &DatagripPayload,
    read: impl Fn(&str) -> String + Send + 'static,
) -> usize {
    let uuid_map = datagrip_uuid_map(payload);
    if uuid_map.is_empty() {
        return 0;
    }
    // One lookup per data source; a system prompt can wait on the user, so not on a runtime worker.
    let lookups = tokio::task::spawn_blocking(move || {
        let mut passwords: HashMap<String, String> = HashMap::new();
        for (key, uuid) in &uuid_map {
            let password = read(&datagrip_keychain_service(uuid));
            if !password.is_empty() {
                passwords.insert(key.clone(), password);
            }
        }
        passwords
    })
    .await;
    let passwords = lookups.unwrap_or_default();
    if passwords.is_empty() {
        return 0;
    }
    let mut filled = 0usize;
    let saved = services
        .connections()
        .update_each(|connection| {
            let key = [
                connection.name.clone(),
                connection.host.clone(),
                connection.port.to_string(),
                connection.database.clone().unwrap_or_default(),
            ]
            .join("\u{0}");
            match passwords.get(&key) {
                Some(password) => {
                    connection.password = password.clone();
                    filled += 1;
                    true
                }
                None => false,
            }
        })
        .await;
    match saved {
        Ok(true) => filled,
        Ok(false) => 0,
        Err(error) => {
            eprintln!("DBX_GPUI datagrip-keychain-failed {error}");
            0
        }
    }
}

/// `connectionStore.applySidebarLayout` (:8916-8922): the imported layout merged into the stored
/// one (folders matched by name), reconciled with the saved connections, and saved.
pub async fn apply_sidebar_layout(services: &Services, layout: &SidebarLayout) -> Result<(), String> {
    let repository = services.connections();
    let current = SidebarLayout::from_value(repository.load_layout().await?.as_ref());
    let ids = repository.saved_ids().await?;
    let merged = current.merge(layout, &mut || uuid::Uuid::new_v4().to_string()).reconcile(&ids);
    repository.save_layout(&merged.to_value()).await
}
