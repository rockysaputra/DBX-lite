//! `lib/imports/datagripImport.ts`: DataGrip's `dataSources.xml` (shared sources), the optional
//! `dataSources.local.xml` (user names, product) and `db-forest-config.xml` (the legacy group tree).
//!
//! The file flow packs them into `{format: "datagrip-import", dataSources, dataSourcesLocal,
//! dbForestConfig}`. DataGrip keeps passwords in the macOS Keychain; [`datagrip_uuid_map`] gives
//! the data source ids a later step reads them by.

use std::collections::{HashMap, HashSet};

use dbx_core::models::connection::ConnectionConfig;
use roxmltree::{Document, Node};
use serde_json::{json, Map, Value};

use super::common::{config_from_map, new_id, port_or, profile, Profile};
use super::jdbc_url::{extract_subprotocol, parse_datagrip};
use super::{parse_xml_bounded, ImportResult, TransferError};
use crate::connections::js::{self, js_regex, DOT};
use crate::connections::rules::DEFAULT_QUERY_TIMEOUT_SECS;
use crate::sidebar::layout::SidebarLayout;

/// `driverRefMap` (driver-ref prefix to profile).
const DRIVER_REF_MAP: &[(&str, Profile)] = &[
    ("mysql", profile("mysql", "mysql", "MySQL", 3306, "root")),
    ("mariadb", profile("mysql", "mariadb", "MariaDB", 3306, "root")),
    ("postgresql", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("postgres", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("sqlite", profile("sqlite", "sqlite", "SQLite", 0, "")),
    ("sqlserver", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("mssql", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("jtds", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("oracle", profile("oracle", "oracle", "Oracle", 1521, "system")),
    ("mongo", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("mongodb", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("redis", profile("redis", "redis", "Redis", 6379, "")),
    ("clickhouse", profile("clickhouse", "clickhouse", "ClickHouse", 8123, "default")),
    ("cassandra", profile("cassandra", "cassandra", "Cassandra", 9042, "")),
    ("duckdb", profile("duckdb", "duckdb", "DuckDB", 0, "")),
    ("bigquery", profile("bigquery", "bigquery", "BigQuery", 443, "")),
    ("cockroach", profile("postgres", "cockroachdb", "CockroachDB", 26257, "root")),
    ("cockroachdb", profile("postgres", "cockroachdb", "CockroachDB", 26257, "root")),
    ("redshift", profile("redshift", "redshift", "Redshift", 5439, "awsuser")),
    ("elasticsearch", profile("elasticsearch", "elasticsearch", "Elasticsearch", 9200, "")),
    ("easysearch", profile("easysearch", "easysearch", "Easysearch", 9200, "")),
    ("h2", profile("h2", "h2", "H2", 9092, "sa")),
    ("snowflake", profile("snowflake", "snowflake", "Snowflake", 443, "")),
    ("kingbase", profile("kingbase", "kingbase", "KingbaseES", 54321, "SYSTEM")),
    ("kingbase8", profile("kingbase", "kingbase", "KingbaseES", 54321, "SYSTEM")),
];

/// `productMap` (`<database-info product>`), matched by substring in order.
const PRODUCT_MAP: &[(&str, Profile)] = &[
    ("mysql", profile("mysql", "mysql", "MySQL", 3306, "root")),
    ("mariadb", profile("mysql", "mariadb", "MariaDB", 3306, "root")),
    ("postgresql", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("postgres", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("sqlite", profile("sqlite", "sqlite", "SQLite", 0, "")),
    ("oracle", profile("oracle", "oracle", "Oracle", 1521, "system")),
    ("sql server", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("mongodb", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("redis", profile("redis", "redis", "Redis", 6379, "")),
    ("clickhouse", profile("clickhouse", "clickhouse", "ClickHouse", 8123, "default")),
    ("cassandra", profile("cassandra", "cassandra", "Cassandra", 9042, "")),
    ("duckdb", profile("duckdb", "duckdb", "DuckDB", 0, "")),
    ("bigquery", profile("bigquery", "bigquery", "BigQuery", 443, "")),
    ("redshift", profile("redshift", "redshift", "Redshift", 5439, "awsuser")),
    ("elasticsearch", profile("elasticsearch", "elasticsearch", "Elasticsearch", 9200, "")),
    ("easysearch", profile("easysearch", "easysearch", "Easysearch", 9200, "")),
    ("snowflake", profile("snowflake", "snowflake", "Snowflake", 443, "")),
    ("kingbase", profile("kingbase", "kingbase", "KingbaseES", 54321, "SYSTEM")),
];

/// `subprotocolMap` (JDBC subprotocol, exact match).
const SUBPROTOCOL_MAP: &[(&str, Profile)] = &[
    ("mysql", profile("mysql", "mysql", "MySQL", 3306, "root")),
    ("mariadb", profile("mysql", "mariadb", "MariaDB", 3306, "root")),
    ("postgresql", profile("postgres", "postgres", "PostgreSQL", 5432, "postgres")),
    ("sqlite", profile("sqlite", "sqlite", "SQLite", 0, "")),
    ("sqlserver", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("jtds", profile("sqlserver", "sqlserver", "SQL Server", 1433, "sa")),
    ("oracle", profile("oracle", "oracle", "Oracle", 1521, "system")),
    ("mongodb", profile("mongodb", "mongodb", "MongoDB", 27017, "")),
    ("redis", profile("redis", "redis", "Redis", 6379, "")),
    ("clickhouse", profile("clickhouse", "clickhouse", "ClickHouse", 8123, "default")),
    ("cassandra", profile("cassandra", "cassandra", "Cassandra", 9042, "")),
    ("duckdb", profile("duckdb", "duckdb", "DuckDB", 0, "")),
    ("bigquery", profile("bigquery", "bigquery", "BigQuery", 443, "")),
    ("redshift", profile("redshift", "redshift", "Redshift", 5439, "awsuser")),
    ("kingbase", profile("kingbase", "kingbase", "KingbaseES", 54321, "SYSTEM")),
    ("kingbase8", profile("kingbase", "kingbase", "KingbaseES", 54321, "SYSTEM")),
];

fn find(table: &[(&str, Profile)], name: &str) -> Option<Profile> {
    table.iter().find(|(key, _)| *key == name).map(|(_, profile)| *profile)
}

/// `DataGripImportPayload`. The XML texts can be large; they are not part of any `Debug`.
#[derive(Clone, Default)]
pub struct DatagripPayload {
    pub data_sources: String,
    pub data_sources_local: Option<String>,
    pub db_forest_config: Option<String>,
}

/// `isDataGripImportPayload`.
pub fn is_datagrip_import_payload(content: &str) -> bool {
    serde_json::from_str::<Value>(content).is_ok_and(|parsed| parsed.get("format") == Some(&json!("datagrip-import")))
}

/// The payload a `datagrip-import` JSON text carries.
pub fn datagrip_payload(content: &str) -> Result<DatagripPayload, TransferError> {
    let value: Value = serde_json::from_str(content).map_err(|_| TransferError::InvalidJson)?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
    Ok(DatagripPayload {
        data_sources: value.get("dataSources").and_then(Value::as_str).unwrap_or("").to_string(),
        data_sources_local: text("dataSourcesLocal"),
        db_forest_config: text("dbForestConfig"),
    })
}

#[derive(Clone, Default)]
struct Partial {
    uuid: String,
    name: Option<String>,
    driver_ref: Option<String>,
    jdbc_url: Option<String>,
    driver_class: Option<String>,
    username: Option<String>,
    product: Option<String>,
    group_name: Option<String>,
}

struct Fragment {
    uuid: String,
    name: String,
    driver_ref: String,
    jdbc_url: String,
    driver_class: String,
    username: String,
    product: String,
    group_name: Option<String>,
}

/// A JS `Map`: insertion order kept, a repeated key replaces the value in place.
struct Ordered<T> {
    items: Vec<(String, T)>,
    index: HashMap<String, usize>,
}

impl<T> Ordered<T> {
    fn new() -> Self {
        Ordered { items: Vec::new(), index: HashMap::new() }
    }

    fn set(&mut self, key: String, value: T) {
        match self.index.get(&key) {
            Some(&at) => self.items[at].1 = value,
            None => {
                self.index.insert(key.clone(), self.items.len());
                self.items.push((key, value));
            }
        }
    }

    fn get(&self, key: &str) -> Option<&T> {
        self.index.get(key).map(|&at| &self.items[at].1)
    }
}

fn parse_xml(xml: &str) -> Option<Document<'_>> {
    parse_xml_bounded(xml)
}

fn elements_named<'a, 'input>(
    document: &'a Document<'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    document.descendants().filter(move |node| node.is_element() && node.tag_name().name() == name)
}

/// `getText`: the first descendant element of that name, its text trimmed.
fn get_text(element: Node, name: &str) -> String {
    element
        .descendants()
        .skip(1)
        .find(|node| node.is_element() && node.tag_name().name() == name)
        .map(|node| {
            let text: String = node.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect();
            js::trim(&text).to_string()
        })
        .unwrap_or_default()
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

fn attribute(element: Node, name: &str) -> Option<String> {
    element.attribute(name).map(str::to_string).and_then(non_empty)
}

fn parse_data_sources_xml(xml: &str) -> Ordered<Partial> {
    let mut result = Ordered::new();
    let Some(document) = parse_xml(xml) else { return result };
    for element in elements_named(&document, "data-source") {
        let Some(uuid) = attribute(element, "uuid") else { continue };
        let fragment = Partial {
            uuid: uuid.clone(),
            name: attribute(element, "name"),
            driver_ref: non_empty(get_text(element, "driver-ref")),
            jdbc_url: non_empty(get_text(element, "jdbc-url")),
            driver_class: non_empty(get_text(element, "jdbc-driver")),
            username: non_empty(get_text(element, "user-name")),
            // DataGrip stores the folder grouping as a `group` attribute on each <data-source>.
            // `group-name` is kept as a legacy fallback for older exports.
            group_name: attribute(element, "group").or_else(|| attribute(element, "group-name")),
            product: None,
        };
        result.set(uuid, fragment);
    }
    result
}

fn parse_data_sources_local_xml(xml: &str) -> Ordered<Partial> {
    let mut result = Ordered::new();
    let Some(document) = parse_xml(xml) else { return result };
    for element in elements_named(&document, "data-source") {
        let Some(uuid) = attribute(element, "uuid") else { continue };
        let product = element
            .descendants()
            .skip(1)
            .find(|node| node.is_element() && node.tag_name().name() == "database-info")
            .and_then(|info| attribute(info, "product"));
        let fragment = Partial {
            uuid: uuid.clone(),
            name: attribute(element, "name"),
            username: non_empty(get_text(element, "user-name")),
            product,
            ..Partial::default()
        };
        result.set(uuid, fragment);
    }
    result
}

fn parse_db_forest_group_paths(xml: &str) -> HashMap<String, String> {
    let Some(document) = parse_xml(xml) else { return HashMap::new() };
    let Some(data) = elements_named(&document, "data").next() else { return HashMap::new() };
    let data: String = data.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect();
    if data.is_empty() {
        return HashMap::new();
    }

    let record = js_regex!(format!(r"^([0-9]+):([0-9]+):([^:]+)(?::({DOT}*))?$"));
    let rule = js_regex!(r"^-{8,}$".to_string());
    let mut groups: HashMap<String, (String, String)> = HashMap::new();
    let mut connections: Vec<(String, String)> = Vec::new();
    let mut reading_connections = false;
    for raw_line in data.split('\n') {
        let line = js::trim(raw_line);
        if line.is_empty() || line == "." {
            continue;
        }
        if rule.is_match(line) {
            reading_connections = true;
            continue;
        }
        let Some(m) = record.captures(line) else { continue };
        let (record_id, parent_id, uuid) = (m[1].to_string(), m[2].to_string(), m[3].to_string());
        let raw_name = m.get(4).map_or("", |g| g.as_str());
        if !reading_connections && !raw_name.is_empty() {
            let name = js::trim(raw_name.trim_start_matches(['\u{200B}', '\u{FEFF}'])).to_string();
            if !name.is_empty() {
                groups.insert(record_id, (parent_id, name));
            }
        } else if reading_connections {
            connections.push((uuid, parent_id));
        }
    }

    fn resolve(
        record_id: &str,
        groups: &HashMap<String, (String, String)>,
        cache: &mut HashMap<String, String>,
        visiting: &mut HashSet<String>,
    ) -> String {
        if let Some(cached) = cache.get(record_id).filter(|path| !path.is_empty()) {
            return cached.clone();
        }
        let Some((parent_id, name)) = groups.get(record_id) else { return String::new() };
        if visiting.contains(record_id) {
            return String::new();
        }
        visiting.insert(record_id.to_string());
        let parent_path = if parent_id == "0" { String::new() } else { resolve(parent_id, groups, cache, visiting) };
        visiting.remove(record_id);
        let path = if parent_path.is_empty() { name.clone() } else { format!("{parent_path}/{name}") };
        cache.insert(record_id.to_string(), path.clone());
        path
    }

    let mut cache = HashMap::new();
    let mut paths = HashMap::new();
    for (uuid, parent_id) in connections {
        let path = resolve(&parent_id, &groups, &mut cache, &mut HashSet::new());
        if !path.is_empty() {
            paths.insert(uuid, path);
        }
    }
    paths
}

/// `mergeFragments`: shared sources first, then the local file's additions.
fn merge_fragments(shared: Ordered<Partial>, local: Ordered<Partial>) -> Vec<Fragment> {
    let mut merged = shared;
    for (uuid, local_fragment) in local.items {
        let existing =
            merged.get(&uuid).cloned().unwrap_or_else(|| Partial { uuid: uuid.clone(), ..Partial::default() });
        let combined = Partial {
            uuid: uuid.clone(),
            // Keep the shared name if the local file has it too (they are usually the same).
            name: existing.name.clone().or(local_fragment.name),
            username: local_fragment.username.or(existing.username.clone()),
            product: local_fragment.product.or(existing.product.clone()),
            // The shared file has the driver-ref and jdbc-url; the local one does not.
            driver_ref: existing.driver_ref.clone(),
            jdbc_url: existing.jdbc_url.clone(),
            driver_class: existing.driver_class.clone(),
            group_name: existing.group_name.clone(),
        };
        merged.set(uuid, combined);
    }
    merged
        .items
        .into_iter()
        .filter_map(|(_, fragment)| {
            let jdbc_url = fragment.jdbc_url?;
            if fragment.uuid.is_empty() {
                return None;
            }
            Some(Fragment {
                name: fragment.name.unwrap_or_else(|| fragment.uuid.clone()),
                uuid: fragment.uuid,
                driver_ref: fragment.driver_ref.unwrap_or_default(),
                jdbc_url,
                driver_class: fragment.driver_class.unwrap_or_default(),
                username: fragment.username.unwrap_or_default(),
                product: fragment.product.unwrap_or_default(),
                group_name: fragment.group_name,
            })
        })
        .collect()
}

/// `inferProfile`, with the JDBC fallback's label (the driver class) returned beside it.
fn infer_profile(driver_ref: &str, subprotocol: &str, driver_class: &str, product: &str) -> (Profile, Option<String>) {
    // 1. the driver-ref prefix (most specific)
    let ref_key = driver_ref.split('.').next().unwrap_or("").to_lowercase();
    if let Some(profile) = find(DRIVER_REF_MAP, &ref_key) {
        return (profile, None);
    }
    // 2. the product name from <database-info>
    let product_key = product.to_lowercase();
    for (needle, profile) in PRODUCT_MAP {
        if product_key.contains(needle) {
            return (*profile, None);
        }
    }
    // 3. the JDBC subprotocol
    if let Some(profile) = find(SUBPROTOCOL_MAP, &subprotocol.to_lowercase()) {
        return (profile, None);
    }
    // 4. the driver class name
    let class = driver_class.to_lowercase();
    let by_class = |name: &str| find(DRIVER_REF_MAP, name);
    let guess = [
        (class.contains("mysql"), "mysql"),
        (class.contains("postgres"), "postgresql"),
        (class.contains("sqlite"), "sqlite"),
        (class.contains("oracle"), "oracle"),
        (class.contains("sqlserver") || class.contains("mssql"), "sqlserver"),
        (class.contains("mongo"), "mongodb"),
        (class.contains("redis"), "redis"),
        (class.contains("clickhouse"), "clickhouse"),
        (class.contains("kingbase"), "kingbase"),
    ]
    .into_iter()
    .find(|(hit, _)| *hit)
    .and_then(|(_, name)| by_class(name));
    if let Some(profile) = guess {
        return (profile, None);
    }
    // 5. the JDBC fallback
    let label = if driver_class.is_empty() { "JDBC".to_string() } else { driver_class.to_string() };
    (Profile { db_type: "jdbc", profile: "jdbc", label: "JDBC", port: 0, user: "" }, Some(label))
}

/// `None` for a profile this build's `DatabaseType` does not know.
fn build_connection(fragment: &Fragment) -> Option<ConnectionConfig> {
    let subprotocol = extract_subprotocol(&fragment.jdbc_url);
    let (profile, label_override) =
        infer_profile(&fragment.driver_ref, &subprotocol, &fragment.driver_class, &fragment.product);
    let label = label_override.unwrap_or_else(|| profile.label.to_string());
    let parsed = parse_datagrip(&fragment.jdbc_url);

    let host = if !parsed.host.is_empty() {
        parsed.host.clone()
    } else if profile.db_type == "sqlite" {
        String::new()
    } else {
        "127.0.0.1".to_string()
    };
    let port = if parsed.port > 0.0 { parsed.port } else { f64::from(profile.port) };
    let username = if fragment.username.is_empty() { profile.user.to_string() } else { fragment.username.clone() };
    let name = [fragment.name.clone(), parsed.database.clone(), host.clone(), label.clone()]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default();

    let mut map = Map::new();
    map.insert("id".into(), Value::String(new_id()));
    map.insert("name".into(), Value::String(name));
    map.insert("db_type".into(), json!(profile.db_type));
    map.insert("driver_profile".into(), json!(profile.profile));
    map.insert("driver_label".into(), Value::String(label));
    map.insert("url_params".into(), json!(""));
    map.insert("host".into(), Value::String(host));
    map.insert("port".into(), json!(port_or(port, profile.port)));
    map.insert("username".into(), Value::String(username));
    map.insert("password".into(), json!(""));
    map.insert(
        "database".into(),
        if parsed.database.is_empty() { Value::Null } else { Value::String(parsed.database.clone()) },
    );
    map.insert("color".into(), json!(""));
    map.insert("transport_layers".into(), json!([]));
    map.insert("connect_timeout_secs".into(), json!(10));
    map.insert("query_timeout_secs".into(), json!(DEFAULT_QUERY_TIMEOUT_SECS));
    map.insert("ssl".into(), json!(false));
    if profile.db_type == "oracle" {
        map.insert("oracle_connection_type".into(), json!(parsed.oracle.unwrap_or("service_name")));
    }
    if profile.db_type == "jdbc" || profile.db_type == "mongodb" {
        let stripped = js_regex!(r"(?i)^jdbc:".to_string()).replace(&fragment.jdbc_url, "").into_owned();
        map.insert("connection_string".into(), Value::String(stripped));
    }
    if profile.db_type == "jdbc" && !fragment.driver_class.is_empty() {
        map.insert("jdbc_driver_class".into(), Value::String(fragment.driver_class.clone()));
    }
    map.insert("jdbc_driver_paths".into(), json!([]));
    config_from_map(map)
}

fn fragments_of(payload: &DatagripPayload) -> Vec<Fragment> {
    let shared = parse_data_sources_xml(&payload.data_sources);
    let local = payload.data_sources_local.as_deref().map_or_else(Ordered::new, parse_data_sources_local_xml);
    merge_fragments(shared, local)
}

/// `parseDataGripImport`.
pub fn parse_datagrip_import(payload: &DatagripPayload) -> Result<ImportResult, TransferError> {
    let forest = payload.db_forest_config.as_deref().map(parse_db_forest_group_paths).unwrap_or_default();
    let mut configs: Vec<ConnectionConfig> = Vec::new();
    let mut group_paths: Vec<(String, String)> = Vec::new();
    let mut seen = HashSet::new();
    for fragment in fragments_of(payload) {
        let Some(config) = build_connection(&fragment) else { continue };
        // Custom-driver sources without a <driver-ref> are kept only when a concrete database type
        // is recognised: an unrecognised custom driver falls back to "jdbc" and is dropped here.
        if fragment.driver_ref.is_empty() && config.db_type.as_str() == "jdbc" {
            continue;
        }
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
        let group = forest.get(&fragment.uuid).cloned().or_else(|| fragment.group_name.clone());
        if let Some(path) = group.filter(|path| !path.is_empty()) {
            group_paths.push((config.id.clone(), path));
        }
        configs.push(config);
    }

    // DataGrip stores the selected group on each data source rather than in a separate folder
    // registry, so rebuild the layout from those references.
    let ids: Vec<String> = configs.iter().map(|config| config.id.clone()).collect();
    let mut folders: Vec<String> = Vec::new();
    for (_, path) in &group_paths {
        if !folders.contains(path) {
            folders.push(path.clone());
        }
    }
    let by_connection: HashMap<String, String> = group_paths.into_iter().collect();
    let layout = SidebarLayout::from_folder_paths(&ids, &folders, &by_connection, &mut new_id);
    Ok(ImportResult { connections: configs, layout })
}

/// `getDataGripUuidMap`: `name\0host\0port\0database` of each imported source to its DataGrip uuid.
pub fn datagrip_uuid_map(payload: &DatagripPayload) -> Vec<(String, String)> {
    let mut map: Vec<(String, String)> = Vec::new();
    let mut seen = HashSet::new();
    for fragment in fragments_of(payload) {
        let subprotocol = extract_subprotocol(&fragment.jdbc_url);
        let (profile, label_override) =
            infer_profile(&fragment.driver_ref, &subprotocol, &fragment.driver_class, &fragment.product);
        if fragment.driver_ref.is_empty() && profile.db_type == "jdbc" {
            continue;
        }
        let parsed = parse_datagrip(&fragment.jdbc_url);
        let host = if !parsed.host.is_empty() {
            parsed.host.clone()
        } else if profile.db_type == "sqlite" {
            String::new()
        } else {
            "127.0.0.1".to_string()
        };
        let port = if parsed.port > 0.0 { parsed.port } else { f64::from(profile.port) };
        let label = label_override.unwrap_or_else(|| profile.label.to_string());
        let name = [fragment.name.clone(), parsed.database.clone(), host.clone(), label]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_default();
        let key = [name, host, port_text(port), parsed.database].join("\u{0}");
        if seen.insert(key.clone()) {
            map.push((key, fragment.uuid.clone()));
        }
    }
    map
}

fn port_text(port: f64) -> String {
    if port.fract() == 0.0 {
        format!("{}", port as i64)
    } else {
        port.to_string()
    }
}

/// `datagripKeychainService`: the Keychain service name DataGrip stores a source's password under.
pub fn datagrip_keychain_service(uuid: &str) -> String {
    format!("IntelliJ Platform DB \u{2014} {uuid}")
}

/// `matchDataGripImportFiles`: picks the DataGrip files by name from the dialog's selection.
/// `dataSources.xml` is required; the other two are optional. Names match case-insensitively
/// on both path styles.
pub struct DatagripFiles<'a> {
    pub data_sources: &'a str,
    pub local: Option<&'a str>,
    pub forest: Option<&'a str>,
}

pub fn match_datagrip_import_files<'a>(paths: &'a [String]) -> Result<DatagripFiles<'a>, TransferError> {
    let file_name = |path: &str| path.rsplit(['/', '\\']).next().unwrap_or("").to_lowercase();
    let find = |name: &str| paths.iter().find(|path| file_name(path) == name.to_lowercase()).map(String::as_str);
    let data_sources = find("dataSources.xml").ok_or(TransferError::DatagripMissingDataSources)?;
    Ok(DatagripFiles { data_sources, local: find("dataSources.local.xml"), forest: find("db-forest-config.xml") })
}
