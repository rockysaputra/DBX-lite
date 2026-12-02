//! `lib/imports/navicatImport.ts`: a Navicat connection export (`.ncx` / `.xml`).
//!
//! Every element of the document is a connection candidate; its attributes and the attributes,
//! text and `Member` children of its children become a flat, normalised key map (`getAny` looks
//! the Navicat spellings up in it). Passwords are AES-128-CBC with Navicat's fixed key and IV and
//! hex encoded.

use std::collections::{HashMap, HashSet};

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use cbc::Decryptor as Aes128CbcDecryptor;
use dbx_core::models::connection::ConnectionConfig;
use roxmltree::Node;
use serde_json::{json, Map, Value};

use super::common::{config_from_map, new_id, normalize_key, port_or, profile, Profile};
use super::{parse_xml_bounded, TransferError};
use crate::connections::js::{self, SearchParams};
use crate::connections::rules::DEFAULT_QUERY_TIMEOUT_SECS;

type Values = HashMap<String, String>;

/// `typeMap` in `Object.entries` order: the numeric type codes first (JS orders integer-like
/// keys ascending before the others), then the names as written.
const TYPE_MAP: &[(&str, Profile)] = &[
    ("1", profile("mysql", "mysql", "MySQL", 3306, "root")),
    ("2", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("3", profile("sqlite", "sqlite", "SQLite", 0, "")),
    ("4", profile("oracle", "oracle", "Oracle", 1521, "system")),
    ("5", profile("mysql", "mariadb", "MariaDB", 3306, "root")),
    ("7", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("8", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("9", profile("redis", "redis", "Redis", 6379, "")),
    ("mysql", profile("mysql", "mysql", "MySQL", 3306, "root")),
    ("mariadb", profile("mysql", "mariadb", "MariaDB", 3306, "root")),
    ("postgresql", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("postgres", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("sqlite", profile("sqlite", "sqlite", "SQLite", 0, "")),
    ("sqlserver", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("mssql", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("oracle", profile("oracle", "oracle", "Oracle", 1521, "system")),
    ("redis", profile("redis", "redis", "Redis", 6379, "")),
    ("mongodb", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("mongo", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("dameng", profile("dameng", "dm", "达梦 Dameng", 5236, "SYSDBA")),
    ("dm", profile("dameng", "dm", "达梦 Dameng", 5236, "SYSDBA")),
    ("clickhouse", profile("clickhouse", "clickhouse", "ClickHouse", 8123, "default")),
    ("snowflake", profile("snowflake", "snowflake", "Snowflake", 443, "")),
    ("kingbase", profile("kingbase", "kingbase", "KingbaseES", 54321, "SYSTEM")),
    ("kingbasees", profile("kingbase", "kingbase", "KingbaseES", 54321, "SYSTEM")),
    ("gaussdb", profile("gaussdb", "gaussdb", "GaussDB", 8000, "root")),
    ("oceanbase", profile("oceanbase-oracle", "oceanbase", "OceanBase", 2883, "root")),
];

const UNSUPPORTED_TYPES: &[&str] = &["http", "https", "ftp", "sftp", "ssh"];
/// Navicat's fixed password key and IV (`libcckeylibcckey`, `libcciv libcciv `).
const NAVICAT_KEY: &[u8; 16] = b"libcckeylibcckey";
const NAVICAT_IV: &[u8; 16] = b"libcciv libcciv ";

struct Member {
    host: String,
    port: u16,
}

struct ParsedNode {
    tag: String,
    values: Values,
    members: Vec<Member>,
}

fn get_any(values: &Values, keys: &[&str]) -> String {
    for key in keys {
        if let Some(value) = values.get(&normalize_key(key)) {
            let value = js::trim(value);
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    String::new()
}

fn sqlite_path(values: &Values) -> String {
    get_any(
        values,
        &[
            "databaseFile",
            "databaseFileName",
            "databaseFilename",
            "filename",
            "fileName",
            "path",
            "databasePath",
            "dbPath",
            "dbFile",
            "sqliteFile",
            "sqlitePath",
            "database",
            "databaseName",
        ],
    )
}

fn truthy_flag(value: &str) -> bool {
    ["1", "true", "yes", "y", "on", "checked"].contains(&js::trim(value).to_lowercase().as_str())
}

fn optional_flag(value: &str) -> Option<bool> {
    (!js::trim(value).is_empty()).then(|| truthy_flag(value))
}

fn hex_to_bytes(hex: &str) -> Option<Vec<u8>> {
    let clean = js::trim(hex);
    if clean.is_empty() || clean.len() % 2 != 0 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(
        clean
            .as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap_or("0"), 16).unwrap_or(0))
            .collect(),
    )
}

/// `stripPkcs7`: a second, lenient strip over the already unpadded bytes (Vue does it too).
fn strip_pkcs7(bytes: &[u8]) -> &[u8] {
    let Some(&pad) = bytes.last() else { return bytes };
    let pad = usize::from(pad);
    if pad == 0 || pad > 16 || pad > bytes.len() {
        return bytes;
    }
    if bytes[bytes.len() - pad..].iter().any(|&b| usize::from(b) != pad) {
        return bytes;
    }
    &bytes[..bytes.len() - pad]
}

/// `decryptNavicatPassword`: "" for anything that does not decrypt.
pub(super) fn decrypt_navicat_password(value: &str) -> String {
    let Some(encrypted) = hex_to_bytes(value) else { return String::new() };
    let mut buffer = vec![0u8; encrypted.len()];
    let decrypted = Aes128CbcDecryptor::<aes::Aes128>::new(NAVICAT_KEY.into(), NAVICAT_IV.into())
        .decrypt_padded_b2b_mut::<Pkcs7>(&encrypted, &mut buffer);
    match decrypted {
        Ok(bytes) => String::from_utf8_lossy(strip_pkcs7(bytes)).into_owned(),
        Err(_) => String::new(),
    }
}

fn parse_port(value: &str, fallback: u16) -> u16 {
    let number = js::number(value);
    if number > 0.0 {
        js::port(number).unwrap_or(fallback)
    } else {
        fallback
    }
}

fn parse_ssh_tunnel(values: &Values) -> Option<Value> {
    let enabled = get_any(values, &["ssh", "useSsh", "sshEnabled", "enableSsh", "useSshTunnel", "sshTunnelEnabled"]);
    if !truthy_flag(&enabled) {
        return None;
    }
    let host = get_any(values, &["sshHost", "sshTunnelHost", "tunnelHost"]);
    let user = get_any(
        values,
        &["sshUserName", "sshUsername", "sshUser", "sshTunnelUserName", "sshTunnelUsername", "tunnelUserName"],
    );
    // A half-populated tunnel makes an otherwise valid imported connection unusable.
    if host.is_empty() || user.is_empty() {
        return None;
    }
    let auth = normalize_key(&get_any(
        values,
        &["sshAuthenMethod", "sshAuthMethod", "sshAuthenticationMethod", "sshAuthentication", "sshAuthType"],
    ));
    let key_path =
        get_any(values, &["sshPrivateKey", "sshKeyFile", "sshKeyPath", "sshIdentityFile", "sshTunnelPrivateKey"]);
    let uses_key = auth.contains("key") || (!auth.contains("password") && !key_path.is_empty());
    let password = if uses_key {
        String::new()
    } else {
        decrypt_navicat_password(&get_any(values, &["sshPassword", "sshTunnelPassword"]))
    };
    let key_passphrase = if uses_key {
        decrypt_navicat_password(&get_any(values, &["sshPassphrase", "sshKeyPassphrase", "sshPrivateKeyPassphrase"]))
    } else {
        String::new()
    };
    Some(json!({
        "type": "ssh",
        "id": new_id(),
        "enabled": true,
        "host": host,
        "port": parse_port(&get_any(values, &["sshPort", "sshTunnelPort", "tunnelPort"]), 22),
        "user": user,
        "password": password,
        "key_path": if uses_key { key_path } else { String::new() },
        "key_passphrase": key_passphrase,
        "auth_method": if uses_key { "key" } else { "password" },
    }))
}

fn infer_profile(raw_type: &str, tag: &str, port: Option<f64>) -> Option<Profile> {
    let key = normalize_key(if raw_type.is_empty() { tag } else { raw_type });
    for (needle, profile) in TYPE_MAP {
        if key.contains(needle) {
            return Some(*profile);
        }
    }
    if UNSUPPORTED_TYPES.contains(&key.as_str()) {
        return None;
    }
    let by_name = |name: &str| TYPE_MAP.iter().find(|(needle, _)| *needle == name).map(|(_, profile)| *profile);
    let port = port.filter(|port| port.fract() == 0.0)?;
    match port as u64 {
        6379 => by_name("redis"),
        27017 => by_name("mongodb"),
        5432 => by_name("postgresql"),
        3306 => by_name("mysql"),
        1433 => by_name("sqlserver"),
        1521 => by_name("oracle"),
        _ => None,
    }
}

fn attributes(node: Node) -> Values {
    node.attributes().map(|attr| (normalize_key(attr.name()), attr.value().to_string())).collect()
}

fn text_content(node: Node) -> String {
    node.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

fn read_node(element: Node) -> ParsedNode {
    let mut values = attributes(element);
    let mut members = Vec::new();
    for child in element.children().filter(Node::is_element) {
        let child_tag = normalize_key(child.tag_name().name());
        if child_tag == "member" {
            let child_values = attributes(child);
            let host = get_any(&child_values, &["hostname", "host", "address"]);
            if !host.is_empty() {
                members.push(Member { host, port: parse_port(&get_any(&child_values, &["port"]), 27017) });
            }
            // Skip flattening so multiple members don't collapse onto one key.
            continue;
        }
        let child_values = attributes(child);
        let key = get_any(&child_values, &["name", "key", "property", "field"]);
        let mut value = get_any(&child_values, &["value", "val", "text", "data"]);
        if value.is_empty() {
            value = js::trim(&text_content(child)).to_string();
        }
        if !key.is_empty() && !value.is_empty() {
            values.insert(normalize_key(&key), value);
        }
        let has_elements = child.children().any(|n| n.is_element());
        let text = if has_elements { String::new() } else { js::trim(&text_content(child)).to_string() };
        if !text.is_empty() && values.get(&child_tag).is_none_or(String::is_empty) {
            values.insert(child_tag.clone(), text);
        }
        for attr in child.attributes() {
            values.insert(format!("{child_tag}{}", normalize_key(attr.name())), attr.value().to_string());
        }
    }
    ParsedNode { tag: element.tag_name().name().to_string(), values, members }
}

fn is_connection_candidate(node: &ParsedNode) -> bool {
    // <Member>/<Advance> are nested metadata, not standalone connections.
    if ["member", "advance"].contains(&normalize_key(&node.tag).as_str()) {
        return false;
    }
    let values = &node.values;
    let kind = get_any(values, &["connType", "databaseType", "driver", "connectionType", "type"]);
    let name = get_any(values, &["name", "connectionName", "connName", "caption", "title"]);
    let host = get_any(values, &["host", "server", "hostname", "serverHost", "address"]);
    let file = sqlite_path(values);
    (!name.is_empty() || !host.is_empty() || !file.is_empty())
        && (!kind.is_empty() || !host.is_empty() || !file.is_empty())
}

fn normalize_auth_mechanism(value: &str) -> String {
    let trimmed = js::trim(value);
    if trimmed.is_empty() {
        return String::new();
    }
    // "Password" is the SCRAM default; let the driver negotiate it.
    if ["password", "default", "none", "scram"].contains(&trimmed.to_lowercase().as_str()) {
        return String::new();
    }
    trimmed.to_uppercase()
}

fn normalize_read_preference(value: &str) -> String {
    let trimmed = js::trim(value);
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("primary") {
        return String::new();
    }
    let mut chars = trimmed.chars();
    chars.next().map(|first| first.to_lowercase().chain(chars).collect()).unwrap_or_default()
}

struct MongoOptions<'a> {
    use_srv: bool,
    username: &'a str,
    password: &'a str,
    members: &'a [Member],
    database: &'a str,
    replica_set: &'a str,
    auth_source: &'a str,
    auth_mechanism: &'a str,
    read_preference: &'a str,
    retry_reads: Option<bool>,
    retry_writes: Option<bool>,
    ssl: bool,
}

fn build_mongo_replica_set_connection_string(opts: &MongoOptions) -> String {
    let scheme = if opts.use_srv { "mongodb+srv://" } else { "mongodb://" };
    let user_info = if opts.username.is_empty() {
        String::new()
    } else {
        format!("{}:{}@", js::encode_uri_component(opts.username), js::encode_uri_component(opts.password))
    };
    let hosts = if opts.use_srv {
        // SRV forbids ports; DNS resolves the seed list.
        js::encode_uri_component(opts.members.first().map_or("", |member| member.host.as_str()))
    } else {
        opts.members
            .iter()
            .map(|member| {
                if member.host.contains(':') {
                    format!("[{}]:{}", member.host, member.port)
                } else {
                    format!("{}:{}", member.host, member.port)
                }
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    let path =
        if opts.database.is_empty() { String::new() } else { format!("/{}", js::encode_uri_component(opts.database)) };
    let mut params = SearchParams::default();
    if !opts.replica_set.is_empty() {
        params.set("replicaSet", opts.replica_set);
    }
    if !opts.auth_source.is_empty() {
        params.set("authSource", opts.auth_source);
    }
    let mechanism = normalize_auth_mechanism(opts.auth_mechanism);
    if !mechanism.is_empty() {
        params.set("authMechanism", &mechanism);
    }
    let preference = normalize_read_preference(opts.read_preference);
    if !preference.is_empty() {
        params.set("readPreference", &preference);
    }
    if let Some(retry) = opts.retry_writes {
        params.set("retryWrites", &retry.to_string());
    }
    if let Some(retry) = opts.retry_reads {
        params.set("retryReads", &retry.to_string());
    }
    if opts.ssl {
        params.set("tls", "true");
    }
    let query = params.serialize();
    let query = if query.is_empty() { String::new() } else { format!("?{query}") };
    format!("{scheme}{user_info}{hosts}{path}{query}")
}

fn parse_connection(node: &ParsedNode) -> Option<ConnectionConfig> {
    let values = &node.values;
    let raw_type = get_any(values, &["connType", "databaseType", "driver", "dbType", "connectionType", "type"]);
    let port_value = js::number(&get_any(values, &["port", "serverPort"]));
    let port = (port_value.is_finite() && port_value > 0.0).then_some(port_value);
    let profile = infer_profile(&raw_type, &node.tag, port)?;

    // Navicat NCX uses ServiceProvider to distinguish vendor-specific database providers, e.g.
    // OceanBase MySQL reports ConnType="MYSQL" ServiceProvider="AliyunOceanBase".
    let provider = get_any(values, &["serviceprovider"]);
    let mut effective = profile;
    if !provider.is_empty() {
        let provider = provider.to_lowercase();
        if provider.contains("oceanbase") {
            let oracle_mode = normalize_key(&raw_type).contains("oracle") || profile.db_type == "oracle";
            effective = if oracle_mode {
                Profile {
                    db_type: "oceanbase-oracle",
                    profile: "oceanbase-oracle",
                    label: "OceanBase Oracle Mode",
                    port: 2883,
                    ..profile
                }
            } else {
                Profile { db_type: "mysql", profile: "oceanbase", label: "OceanBase", port: 2883, ..profile }
            };
        } else if provider.contains("gaussdb") || provider.contains("huaweicloudgauss") {
            effective = Profile { db_type: "gaussdb", profile: "gaussdb", label: "GaussDB", port: 8000, ..profile };
        }
    }

    let is_sqlite = effective.db_type == "sqlite";
    let sqlite = if is_sqlite { sqlite_path(values) } else { String::new() };
    let first = |keys: &[&str]| get_any(values, keys);
    let mut name = first(&["name", "connectionName", "connName", "caption", "title"]);
    if name.is_empty() {
        name = first(&["host", "server", "hostname"]);
    }
    if name.is_empty() {
        name = sqlite.clone();
    }
    if name.is_empty() {
        name = effective.label.to_string();
    }
    let mut host =
        if sqlite.is_empty() { first(&["host", "server", "hostname", "serverHost", "address"]) } else { sqlite };
    if host.is_empty() && !is_sqlite {
        host = "127.0.0.1".to_string();
    }
    let database = if is_sqlite || effective.db_type == "oceanbase-oracle" {
        String::new()
    } else {
        first(&["database", "databaseName", "initialDatabase", "serviceName", "sid", "schema"])
    };
    let oracle_like = effective.db_type == "oracle" || effective.db_type == "oceanbase-oracle";
    let oracle_connection_type =
        if oracle_like { Some(if first(&["sid"]).is_empty() { "service_name" } else { "sid" }) } else { None };
    let mut username = first(&["user", "username", "userName", "uid"]);
    if username.is_empty() {
        username = profile.user.to_string();
    }
    let password = decrypt_navicat_password(&first(&["password"]));
    let keepalive_value =
        js::number(&first(&["keepAliveInterval", "keepaliveInterval", "keepAliveTime", "keepaliveTime"]));
    let keepalive_flag = first(&["keepAlive", "keepalive", "useKeepAlive", "enableKeepAlive"]);
    let keepalive_enabled = keepalive_flag.is_empty() || truthy_flag(&keepalive_flag);
    let keepalive = if keepalive_value.is_finite() && keepalive_value > 0.0 && keepalive_enabled {
        js::round(keepalive_value) as u64
    } else {
        0
    };
    let ssh = parse_ssh_tunnel(values);

    let mut map = Map::new();
    map.insert("id".into(), Value::String(new_id()));
    map.insert("name".into(), Value::String(name));
    map.insert("db_type".into(), json!(effective.db_type));
    map.insert("driver_profile".into(), json!(effective.profile));
    map.insert("driver_label".into(), json!(effective.label));
    map.insert("url_params".into(), json!(""));
    map.insert("host".into(), Value::String(host));
    map.insert("port".into(), json!(port_or(port.unwrap_or(0.0), effective.port)));
    map.insert("username".into(), Value::String(username.clone()));
    map.insert("password".into(), Value::String(password.clone()));
    map.insert("database".into(), if database.is_empty() { Value::Null } else { Value::String(database) });
    map.insert("color".into(), json!(""));
    map.insert("transport_layers".into(), Value::Array(ssh.into_iter().collect()));
    map.insert("connect_timeout_secs".into(), json!(10));
    map.insert("query_timeout_secs".into(), json!(DEFAULT_QUERY_TIMEOUT_SECS));
    map.insert("keepalive_interval_secs".into(), json!(keepalive));
    map.insert("ssl".into(), json!(false));
    if let Some(kind) = oracle_connection_type {
        map.insert("oracle_connection_type".into(), json!(kind));
    }
    map.insert("jdbc_driver_paths".into(), json!([]));

    // Navicat leaves <Connection Host> as a "localhost" placeholder; rebuild a multi-host URL
    // from the real <Member> seeds.
    if effective.db_type == "mongodb" && !node.members.is_empty() {
        let replica_database = first(&["advanceDatabase", "database", "databaseName"]);
        let connection_string = build_mongo_replica_set_connection_string(&MongoOptions {
            use_srv: truthy_flag(&first(&["useSRVRecord", "srvRecord"])),
            username: &username,
            password: &password,
            members: &node.members,
            database: &replica_database,
            replica_set: &first(&["replicaSetName", "replicaSet"]),
            auth_source: &first(&["authSource"]),
            auth_mechanism: &first(&["authMechanism"]),
            read_preference: &first(&["readPreference"]),
            retry_reads: optional_flag(&first(&["retryReads"])),
            retry_writes: optional_flag(&first(&["retryWrites"])),
            ssl: truthy_flag(&first(&["ssl", "useSsl"])),
        });
        map.insert("connection_string".into(), Value::String(connection_string));
        map.insert("host".into(), Value::String(node.members[0].host.clone()));
        map.insert("port".into(), json!(node.members[0].port));
        map.insert(
            "database".into(),
            if replica_database.is_empty() { Value::Null } else { Value::String(replica_database) },
        );
        map.insert("url_params".into(), json!(""));
    }
    config_from_map(map)
}

/// `parseNavicatConnections`. A document that is not well-formed XML is "Invalid Navicat
/// connection file". Leading whitespace is dropped first (the XML declaration must start the
/// document; the Vue parser tolerates it).
pub fn parse_navicat_connections(content: &str) -> Result<Vec<ConnectionConfig>, TransferError> {
    let document = parse_xml_bounded(content).ok_or(TransferError::InvalidNavicat)?;
    let mut seen = HashSet::new();
    let mut configs = Vec::new();
    for element in document.descendants().filter(Node::is_element) {
        let node = read_node(element);
        if !is_connection_candidate(&node) {
            continue;
        }
        let Some(config) = parse_connection(&node) else { continue };
        let key = [
            config.name.clone(),
            config.db_type.as_str().to_string(),
            config.host.clone(),
            config.port.to_string(),
            config.database.clone().unwrap_or_default(),
            config.connection_string.clone().unwrap_or_default(),
        ]
        .join("\u{0}");
        if seen.insert(key) {
            configs.push(config);
        }
    }
    Ok(configs)
}
