//! `lib/imports/dbeaverImport.ts`: DBeaver's `data-sources.json` plus the optional sibling
//! `credentials-config.json` (AES-128-CBC with DBeaver's fixed key, the first 16 bytes are the IV).
//!
//! The file flow packs both into `{format: "dbeaver-import", dataSources, credentialsBase64}`;
//! [`parse_dbeaver_import`] reads that payload.

use std::collections::{HashMap, HashSet};

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::Engine as _;
use cbc::Decryptor as Aes128CbcDecryptor;
use dbx_core::models::connection::ConnectionConfig;
use serde_json::{json, Map, Value};

use super::common::{
    config_from_map, first_truthy, get_number, get_string, js_number, new_id, normalize_key_value, port_or, profile,
    Profile,
};
use super::jdbc_url::parse_dbeaver;
use super::{ImportResult, TransferError};
use crate::connections::form::JDBCX_JDBC_DRIVER_CLASS;
use crate::connections::js::{self, js_regex};
use crate::connections::rules::DEFAULT_QUERY_TIMEOUT_SECS;
use crate::sidebar::layout::SidebarLayout;

const DBEAVER_KEY: [u8; 16] = [186, 187, 74, 159, 119, 74, 184, 83, 201, 108, 45, 101, 61, 254, 84, 74];

/// `profileMap` in insertion order.
const PROFILE_MAP: &[(&str, Profile)] = &[
    ("mysql", profile("mysql", "mysql", "MySQL", 3306, "root")),
    ("mariadb", profile("mysql", "mariadb", "MariaDB", 3306, "root")),
    ("postgresql", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("postgres", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("cloudberry", profile("postgres", "cloudberry", "Apache Cloudberry", 5432, "postgres")),
    ("opentenbase", profile("postgres", "opentenbase", "OpenTenBase", 11000, "opentenbase")),
    ("sqlite", profile("sqlite", "sqlite", "SQLite", 0, "")),
    ("sqlserver", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("mssql", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("oracle", profile("oracle", "oracle", "Oracle", 1521, "system")),
    ("db2", profile("db2", "db2", "IBM DB2", 50000, "db2inst1")),
    ("clickhouse", profile("clickhouse", "clickhouse", "ClickHouse", 8123, "default")),
    ("duckdb", profile("duckdb", "duckdb", "DuckDB", 0, "")),
    ("mongodb", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("mongo", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("redshift", profile("redshift", "redshift", "Redshift", 5439, "awsuser")),
    ("elasticsearch", profile("elasticsearch", "elasticsearch", "Elasticsearch", 9200, "")),
    ("easysearch", profile("easysearch", "easysearch", "Easysearch", 9200, "")),
    ("doris", profile("doris", "doris", "Doris", 9030, "root")),
    ("starrocks", profile("starrocks", "starrocks", "StarRocks", 9030, "root")),
    ("dameng", profile("dameng", "dm", "达梦 Dameng", 5236, "SYSDBA")),
    ("dm", profile("dameng", "dm", "达梦 Dameng", 5236, "SYSDBA")),
    ("gaussdb", profile("gaussdb", "gaussdb", "GaussDB", 5432, "gaussdb")),
    ("kwdb", profile("kwdb", "kwdb", "KWDB", 26257, "root")),
    ("opengauss", profile("gaussdb", "opengauss", "openGauss", 5432, "gaussdb")),
    ("questdb", profile("questdb", "questdb", "QuestDB", 8812, "questdb")),
    ("influxdb", profile("influxdb", "influxdb", "InfluxDB", 8086, "")),
    ("jdbcx", profile("jdbc", "jdbcx", "JDBCX", 0, "")),
];

fn lookup(name: &str) -> Option<Profile> {
    PROFILE_MAP.iter().find(|(key, _)| *key == name).map(|(_, profile)| *profile)
}

/// DBeaver's own driver id (e.g. "db2", "mysql8") is a short internal registry key, not a Java
/// class name; only a package-qualified one is a real custom driver.
fn looks_like_jdbc_driver_class_name(value: &str) -> bool {
    js_regex!(r"^[a-zA-Z_$][A-Za-z0-9_$]*(\.[a-zA-Z_$][A-Za-z0-9_$]*)+$".to_string()).is_match(value)
}

fn first_non_empty_string(values: &[Option<&Value>]) -> String {
    for value in values.iter().flatten() {
        if let Value::String(text) = value {
            let text = js::trim(text);
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    String::new()
}

/// The profile, and the label that replaces its own for an unknown driver (the JDBC fallback).
fn infer_profile(entry: &Map<String, Value>, configuration: Option<&Map<String, Value>>) -> (Profile, Option<String>) {
    let url = configuration.and_then(|c| c.get("url"));
    if js_regex!(r"(?i)^jdbcx:".to_string()).is_match(&get_string(url)) {
        return (lookup("jdbcx").expect("jdbcx profile"), None);
    }
    if normalize_key_value(entry.get("provider")) == "opentenbase" {
        return (lookup("opentenbase").expect("opentenbase profile"), None);
    }
    if let Some(profile) = lookup(&normalize_key_value(entry.get("driver"))) {
        return (profile, None);
    }
    let candidates = [entry.get("provider"), entry.get("driver"), url, entry.get("name")]
        .iter()
        .map(|value| normalize_key_value(*value))
        .collect::<Vec<_>>()
        .join(" ");
    for (needle, profile) in PROFILE_MAP {
        if candidates.contains(needle) {
            return (*profile, None);
        }
    }
    let driver = get_string(entry.get("driver"));
    let label = if driver.is_empty() { "JDBC".to_string() } else { driver };
    (Profile { db_type: "jdbc", profile: "jdbc", label: "JDBC", port: 0, user: "" }, Some(label))
}

/// `atob`: whitespace ignored, padding optional, a length of 1 mod 4 is an error.
fn base64_to_bytes(value: &str) -> Result<Vec<u8>, TransferError> {
    let cleaned: String = value.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let engine = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    engine.decode(cleaned).map_err(|_| TransferError::InvalidDbeaver)
}

/// `decryptCredentialsFile`: `{}` for an empty, short, undecryptable or non-JSON file.
fn decrypt_credentials_file(base64: Option<&Value>) -> Result<Value, TransferError> {
    let empty = Value::Object(Map::new());
    let Some(Value::String(text)) = base64.filter(|value| truthy_text(value)) else { return Ok(empty) };
    let bytes = base64_to_bytes(text)?;
    if bytes.len() <= 16 {
        return Ok(empty);
    }
    let (iv, encrypted) = bytes.split_at(16);
    let mut buffer = vec![0u8; encrypted.len()];
    let decrypted = Aes128CbcDecryptor::<aes::Aes128>::new((&DBEAVER_KEY).into(), iv.into())
        .decrypt_padded_b2b_mut::<Pkcs7>(encrypted, &mut buffer);
    let Ok(decrypted) = decrypted else { return Ok(empty) };
    Ok(serde_json::from_str(&String::from_utf8_lossy(decrypted)).unwrap_or(empty))
}

fn truthy_text(value: &Value) -> bool {
    matches!(value, Value::String(text) if !text.is_empty())
}

fn read_credentials(id: &str, configuration: Option<&Map<String, Value>>, credentials: &Value) -> (String, String) {
    let empty = Map::new();
    let secure =
        credentials.get(id).and_then(|entry| entry.get("#connection")).and_then(Value::as_object).unwrap_or(&empty);
    let inline = configuration.and_then(|c| c.get("credentials")).and_then(Value::as_object).unwrap_or(&empty);
    let username = first_truthy(&[
        secure.get("user"),
        secure.get("username"),
        inline.get("user"),
        inline.get("username"),
        configuration.and_then(|c| c.get("user")),
    ]);
    let password =
        first_truthy(&[secure.get("password"), inline.get("password"), configuration.and_then(|c| c.get("password"))]);
    (get_string(username), get_string(password))
}

struct Entry {
    id: String,
    fields: Map<String, Value>,
}

fn extract_connections(parsed: &Value) -> Vec<Entry> {
    let candidates = [parsed.get("connections"), parsed.get("dataSources"), parsed.get("datasources"), Some(parsed)];
    let Some(source) = first_truthy(&candidates) else { return Vec::new() };
    match source {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_object)
            .map(|entry| {
                let id = get_string(first_truthy(&[entry.get("id"), entry.get("uuid"), entry.get("name")]));
                Entry { id, fields: entry.clone() }
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .filter_map(|(key, entry)| entry.as_object().map(|entry| (key, entry)))
            .map(|(key, entry)| {
                let key_value = Value::String(key.clone());
                let id = get_string(first_truthy(&[entry.get("id"), Some(&key_value)]));
                Entry { id, fields: entry.clone() }
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn extract_folder_paths(parsed: &Value) -> Vec<String> {
    let Some(folders) = parsed.get("folders").filter(|value| value.is_object() || value.is_array()) else {
        return Vec::new();
    };
    let named: Vec<(String, &Value)> = match folders {
        Value::Array(items) => items.iter().map(|item| (get_string(item.get("name")), item)).collect(),
        Value::Object(map) => map.iter().map(|(name, folder)| (name.clone(), folder)).collect(),
        _ => Vec::new(),
    };
    named
        .into_iter()
        .filter_map(|(name, folder)| {
            if name.is_empty() || !folder.is_object() {
                return None;
            }
            let parent = get_string(folder.get("parent"));
            Some(if parent.is_empty() { name } else { format!("{parent}/{name}") })
        })
        .collect()
}

fn build_connection(entry: &Entry, credentials: &Value) -> Option<ConnectionConfig> {
    let configuration = entry.fields.get("configuration").and_then(Value::as_object);
    let (profile, label_override) = infer_profile(&entry.fields, configuration);
    let label = label_override.unwrap_or_else(|| profile.label.to_string());
    let config = |key: &str| configuration.and_then(|c| c.get(key));
    let url = get_string(config("url"));
    let parsed = parse_dbeaver(&url, profile.port);
    let (cred_user, cred_password) = read_credentials(&entry.id, configuration, credentials);

    let parsed_port = Value::from(parsed.port);
    let configured_port =
        get_number(js_number(first_truthy(&[config("port"), config("host-port"), Some(&parsed_port)])));
    let configured_port = if configured_port > 0.0 { configured_port } else { f64::from(profile.port) };
    let parsed_database = parsed.database.clone().map(Value::String);
    let configured_database = first_non_empty_string(&[
        config("database"),
        config("database-name"),
        config("schema"),
        parsed_database.as_ref(),
    ]);
    let is_sqlite = profile.db_type == "sqlite";
    let parsed_host = parsed.host.clone().map(Value::String);
    let host_fallback = Value::String(if is_sqlite { configured_database.clone() } else { "127.0.0.1".to_string() });
    let host =
        get_string(first_truthy(&[config("host"), config("host-name"), parsed_host.as_ref(), Some(&host_fallback)]));
    let database = if is_sqlite { String::new() } else { configured_database };
    // `getString(entry.name || database || host || profile.label)`
    let name = match entry.fields.get("name").filter(|value| super::common::truthy(value)) {
        Some(value) => get_string(Some(value)),
        None if !database.is_empty() => database.clone(),
        None if !host.is_empty() => host.clone(),
        None => js::trim(&label).to_string(),
    };
    if entry.id.is_empty() || name.is_empty() {
        return None;
    }

    let is_jdbc = profile.db_type == "jdbc";
    let is_mongo = profile.db_type == "mongodb";
    let jdbc_driver_class = if is_jdbc {
        let driver = entry.fields.get("driver");
        let fallback = if profile.profile == "jdbcx" {
            Some(Value::String(JDBCX_JDBC_DRIVER_CLASS.to_string()))
        } else if looks_like_jdbc_driver_class_name(&get_string(driver)) {
            driver.cloned()
        } else {
            None
        };
        let class = get_string(first_truthy(&[config("driver-class"), fallback.as_ref()]));
        (!class.is_empty()).then_some(class)
    } else {
        None
    };
    let color = get_string(first_truthy(&[config("color"), config("connection-color")]));
    let username =
        [cred_user, js::trim(parsed.username.as_deref().unwrap_or("")).to_string(), profile.user.to_string()]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or_default();
    let password = [cred_password, js::trim(parsed.password.as_deref().unwrap_or("")).to_string()]
        .into_iter()
        .find(|value| !value.is_empty())
        .unwrap_or_default();

    let mut map = Map::new();
    map.insert("id".into(), Value::String(new_id()));
    map.insert("name".into(), Value::String(name));
    map.insert("db_type".into(), json!(profile.db_type));
    map.insert("driver_profile".into(), json!(profile.profile));
    map.insert("driver_label".into(), Value::String(label));
    map.insert("url_params".into(), Value::String(js::trim(parsed.params.as_deref().unwrap_or("")).to_string()));
    map.insert("host".into(), Value::String(host));
    map.insert("port".into(), json!(port_or(configured_port, profile.port)));
    map.insert("username".into(), Value::String(username));
    map.insert("password".into(), Value::String(password));
    map.insert("database".into(), if database.is_empty() { Value::Null } else { Value::String(database) });
    map.insert("color".into(), Value::String(color));
    map.insert("transport_layers".into(), json!([]));
    map.insert("connect_timeout_secs".into(), json!(10));
    map.insert("query_timeout_secs".into(), json!(DEFAULT_QUERY_TIMEOUT_SECS));
    map.insert("ssl".into(), json!(false));
    if profile.db_type == "oracle" {
        map.insert("oracle_connection_type".into(), json!(parsed.oracle.unwrap_or("service_name")));
    }
    if (is_jdbc || is_mongo) && !url.is_empty() {
        map.insert("connection_string".into(), Value::String(url));
    }
    if let Some(class) = jdbc_driver_class {
        map.insert("jdbc_driver_class".into(), Value::String(class));
    }
    map.insert("jdbc_driver_paths".into(), json!([]));
    config_from_map(map)
}

/// `isDbeaverImportPayload`.
pub fn is_dbeaver_import_payload(content: &str) -> bool {
    serde_json::from_str::<Value>(content).is_ok_and(|parsed| parsed.get("format") == Some(&json!("dbeaver-import")))
}

/// `parseDbeaverImport`.
pub fn parse_dbeaver_import(content: &str) -> Result<ImportResult, TransferError> {
    let payload: Value = serde_json::from_str(content).map_err(|_| TransferError::InvalidJson)?;
    let data_sources = payload.get("dataSources").filter(|value| truthy_text(value));
    if payload.get("format") != Some(&json!("dbeaver-import")) || data_sources.is_none() {
        return Err(TransferError::InvalidDbeaver);
    }
    let data_sources: Value = serde_json::from_str(data_sources.and_then(Value::as_str).unwrap_or(""))
        .map_err(|_| TransferError::InvalidJson)?;
    let credentials = decrypt_credentials_file(payload.get("credentialsBase64"))?;

    let mut configs: Vec<ConnectionConfig> = Vec::new();
    let mut folder_paths: HashMap<String, String> = HashMap::new();
    let mut seen = HashSet::new();
    for entry in extract_connections(&data_sources) {
        let Some(config) = build_connection(&entry, &credentials) else { continue };
        let key = [
            config.name.clone(),
            config.db_type.as_str().to_string(),
            config.host.clone(),
            config.port.to_string(),
            config.database.clone().unwrap_or_default(),
        ]
        .join("\u{0}");
        if !seen.insert(key) {
            continue;
        }
        let folder = get_string(entry.fields.get("folder"));
        if !folder.is_empty() {
            folder_paths.insert(config.id.clone(), folder);
        }
        configs.push(config);
    }

    // DBeaver stores declared folders separately and connections reference full slash-delimited
    // paths; missing ancestors are created, so mirror that for DBX's nested sidebar layout.
    let ids: Vec<String> = configs.iter().map(|config| config.id.clone()).collect();
    let layout =
        SidebarLayout::from_folder_paths(&ids, &extract_folder_paths(&data_sources), &folder_paths, &mut new_id);
    Ok(ImportResult { connections: configs, layout })
}
