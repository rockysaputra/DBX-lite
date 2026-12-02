//! Connection form rules that do not depend on the UI:
//! - `lib/connection/timeoutLimits.ts`, `connectionSubmitNormalization.ts`, `connectionPassword.ts`,
//!   `connectionErrorHints.ts:70-109` and `connectionDatabaseInfo.ts:28-116` (replayed against Vue
//!   by `tests/connection_parity.rs`);
//! - the SFC-local rules of `components/connection/ConnectionDialog.vue` (CD), ported by hand and
//!   pinned verbatim in `tests/fixtures/connection-parity.json` (`sfcSources`) so a Vue edit fails
//!   `scripts/gpui/connection-parity.mjs --check`.

use std::collections::HashSet;
use std::sync::OnceLock;

use dbx_core::models::connection::{
    ConnectionConfig, ConnectionTestResult, DatabaseConnectionInfo, IdentifierCase, TransportLayerConfig,
};
use serde_json::{json, Map, Value};

use super::js::{self, js_regex, WS};
use super::type_options::{has_spanner_resource_path, search_params};
use crate::i18n::Translate;

pub const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 10;
pub const MAX_CONNECT_TIMEOUT_SECS: u64 = 300;
pub const DEFAULT_QUERY_TIMEOUT_SECS: u64 = 60;
pub const MAX_QUERY_TIMEOUT_SECS: u64 = 3600;

/// `normalizeConnectTimeoutSecs`; `None` stands for a non-number.
pub fn normalize_connect_timeout_secs(value: Option<f64>) -> u64 {
    match value.filter(|v| v.is_finite()) {
        Some(v) => js::round(v).clamp(1.0, MAX_CONNECT_TIMEOUT_SECS as f64) as u64,
        None => DEFAULT_CONNECT_TIMEOUT_SECS,
    }
}

/// `normalizeQueryTimeoutSecs` (0 = no limit).
pub fn normalize_query_timeout_secs(value: Option<f64>) -> u64 {
    match value.filter(|v| v.is_finite()) {
        Some(v) => js::round(v).clamp(0.0, MAX_QUERY_TIMEOUT_SECS as f64) as u64,
        None => DEFAULT_QUERY_TIMEOUT_SECS,
    }
}

/// `normalizeConnectionTimeouts`. GPUI keeps the "Global"/"Connection" choice outside
/// `ConnectionConfig`, so the caller passes the value the form resolved: the global timeout when
/// the card inherits it, else the connection's own. Idle and keepalive are `u64`, so Vue's
/// fallbacks for negative or non-numeric values cannot arise.
pub fn normalize_connection_timeouts(config: &mut ConnectionConfig, connect_secs: u64, query_secs: u64) {
    config.connect_timeout_secs = normalize_connect_timeout_secs(Some(connect_secs as f64));
    config.query_timeout_secs = normalize_query_timeout_secs(Some(query_secs as f64));
}

fn single_database_types() -> &'static HashSet<String> {
    static TYPES: OnceLock<HashSet<String>> = OnceLock::new();
    TYPES.get_or_init(|| {
        // The same manifest `databaseTypesWithTrait("singleDatabase")` reads.
        let manifest: Value =
            serde_json::from_str(include_str!("../../../dbx-core/assets/database-drivers.manifest.json"))
                .expect("driver manifest is JSON");
        manifest["drivers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|entry| entry["traits"]["singleDatabase"] == json!(true))
            .filter_map(|entry| entry["dbType"].as_str().map(str::to_string))
            .collect()
    })
}

/// `normalizeConnectionScope`. `one_time`, `read_only` and `save_password` are already booleans.
pub fn normalize_connection_scope(config: &mut ConnectionConfig) {
    let db_type = config.db_type.as_str();
    if (single_database_types().contains(db_type) || db_type == "mq" || db_type == "mqtt")
        && !config.production_databases.is_empty()
    {
        config.is_production = true;
        config.production_databases.clear();
    }
    let mut seen = HashSet::new();
    let databases = std::mem::take(&mut config.production_databases);
    config.production_databases =
        databases.iter().map(|d| js::trim(d).to_string()).filter(|d| !d.is_empty() && seen.insert(d.clone())).collect();
}

/// CD:3793 `generateConnectionName`: `"{label}_{4 base36 chars}"`. Vue slices
/// `Math.random().toString(36)`; here each character is `random() % 36`.
pub fn generate_connection_name(label: &str, random: &mut dyn FnMut() -> u32) -> String {
    let suffix: String = (0..4).map(|_| char::from_digit(random() % 36, 36).expect("base36 digit")).collect();
    format!("{label}_{suffix}")
}

/// `hiveServerUrlParams` (connectionPassword.ts).
fn hive_server_url_params(url_params: Option<&str>) -> Vec<(String, String)> {
    let trimmed = url_params.unwrap_or_default().trim_matches(['?', '&', ';']);
    let mut params: Vec<(String, String)> = Vec::new();
    for part in trimmed.split([';', '&']) {
        let part = js::trim(part);
        if part.is_empty() {
            continue;
        }
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let key = js::trim(key).to_lowercase();
        if key.is_empty() {
            continue;
        }
        let value = js::trim(value).to_string();
        match params.iter_mut().find(|(k, _)| *k == key) {
            Some(entry) => entry.1 = value,
            None => params.push((key, value)),
        }
    }
    params
}

/// `connectionUsesPasswordlessAuthentication` (Impala NOSASL, Kyuubi NONE/NOSASL).
pub fn connection_uses_passwordless_authentication(config: &ConnectionConfig) -> bool {
    let db_type = config.db_type.as_str();
    let profile = config.driver_profile.as_deref().filter(|p| !p.is_empty()).unwrap_or(db_type);
    let is_impala = db_type == "impala" || profile == "impala";
    let is_kyuubi = db_type == "kyuubi" || profile == "kyuubi";
    if !is_impala && !is_kyuubi {
        return false;
    }
    let params = hive_server_url_params(config.url_params.as_deref());
    let get = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty());
    if get("principal").is_some() {
        return false;
    }
    let auth = get("auth").unwrap_or(if is_kyuubi { "none" } else { "nosasl" }).to_lowercase();
    if is_kyuubi {
        auth == "none" || auth == "nosasl"
    } else {
        auth == "nosasl"
    }
}

/// `connectionNeedsPasswordPrompt`.
pub fn connection_needs_password_prompt(config: &ConnectionConfig) -> bool {
    !config.save_password && config.password.is_empty() && !connection_uses_passwordless_authentication(config)
}

/// `mysqlTlsMode` (connectionErrorHints.ts).
fn mysql_tls_mode(config: &ConnectionConfig) -> String {
    let parsed = search_params(config.url_params.as_deref());
    let normalize = |key: &str| js::trim(key).to_lowercase().replace(['-', '_'], "");
    let url_param_value = |key: &str| {
        let key = normalize(key);
        parsed.0.iter().rfind(|(k, _)| normalize(k) == key).map(|(_, v)| v.clone()).unwrap_or_default()
    };
    let jdbc_key = |key: &str| js::trim(key).to_lowercase();
    let jdbc_param_value = |key: &str| {
        let key = jdbc_key(key);
        parsed.0.iter().rfind(|(k, _)| jdbc_key(k) == key).map(|(_, v)| v.clone()).unwrap_or_default()
    };
    let has_jdbc_param = |key: &str| parsed.0.iter().any(|(k, _)| jdbc_key(k) == jdbc_key(key));
    let mode = js::trim(&url_param_value("ssl-mode")).to_lowercase().replacen('-', "_", 1);
    match mode.as_str() {
        "disabled" | "disable" => return "disabled".into(),
        "preferred" | "prefer" => return "preferred".into(),
        "required" | "require" | "verify_ca" | "verify_identity" => return mode,
        _ => {}
    }
    let is_true = |v: &str| matches!(v, "true" | "1" | "yes" | "on");
    let is_false = |v: &str| matches!(v, "false" | "0" | "no" | "off");
    let value = |key: &str| js::trim(&jdbc_param_value(key)).to_lowercase();
    let native_require_ssl = value("require_ssl");
    if is_false(&native_require_ssl) {
        return "disabled".into();
    }
    if is_true(&native_require_ssl) {
        return "required".into();
    }
    if is_false(&value("useSSL")) {
        return "disabled".into();
    }
    if is_true(&value("verifyServerCertificate")) {
        return "verify_ca".into();
    }
    if is_true(&value("requireSSL")) {
        return "required".into();
    }
    if has_jdbc_param("useSSL") || has_jdbc_param("requireSSL") || has_jdbc_param("verifyServerCertificate") {
        return "preferred".into();
    }
    if config.ssl { "required" } else { "disabled" }.into()
}

fn is_mysql_tls_like_failure(message: &str) -> bool {
    let text = message.to_lowercase();
    let has = |s: &str| text.contains(s);
    (has("mysql") || has("mariadb") || has("tidb") || has("tls") || has("ssl"))
        && (has("tls")
            || has("ssl")
            || has("handshake")
            || has("certificate")
            || has("cert")
            || has("unknown ca")
            || has("self signed"))
}

/// `isMysqlMissingPasswordFailure`.
pub fn is_mysql_missing_password_failure(config: &ConnectionConfig, message: &str) -> bool {
    if config.db_type.as_str() != "mysql" || !config.password.is_empty() {
        return false;
    }
    js_regex!(format!(r"(?i)access denied for user[\s\S]*using password:{WS}*no")).is_match(message)
}

/// `isSqliteMissingEncryptionPasswordFailure`.
pub fn is_sqlite_missing_encryption_password_failure(config: &ConnectionConfig, message: &str) -> bool {
    if config.db_type.as_str() != "sqlite" || !config.password.is_empty() {
        return false;
    }
    js_regex!(r"(?i)Selected file is not a valid SQLite database file").is_match(message)
}

/// `isJdbcMissingRuntimeDependencyError`.
pub fn is_jdbc_missing_runtime_dependency_error(message: &str) -> bool {
    js_regex!(r"(?i)Missing Java class|NoClassDefFoundError|ClassNotFoundException").is_match(message)
}

fn append_hint(message: &str, hint: &str) -> String {
    if message.contains(hint) {
        message.to_string()
    } else {
        format!("{message}\n\n{hint}")
    }
}

/// `appendConnectionErrorHints`.
pub fn append_connection_error_hints(config: Option<&ConnectionConfig>, message: &str, t: Translate) -> String {
    let Some(config) = config else { return message.to_string() };
    let mut result = message.to_string();
    let db_type = config.db_type.as_str();
    if db_type == "jdbc" && is_jdbc_missing_runtime_dependency_error(message) {
        result = append_hint(&result, &t("connection.jdbcMissingRuntimeDependencyHint", &[]));
    }
    if db_type != "mysql" {
        return result;
    }
    if is_mysql_missing_password_failure(config, message) {
        return t("connection.mysqlMissingPasswordHint", &[]);
    }
    if mysql_tls_mode(config) == "disabled" || !is_mysql_tls_like_failure(message) {
        return message.to_string();
    }
    if message.to_lowercase().contains("unsupportedcertversion") {
        return append_hint(message, &t("connection.mysqlUnsupportedCertVersionHint", &[]));
    }
    append_hint(message, &t("connection.mysqlTlsConnectionFailureHint", &[]))
}

/// `stableValue`: object keys sorted recursively.
fn stable_value(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(stable_value).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            Value::Object(keys.into_iter().map(|k| (k.clone(), stable_value(&map[k]))).collect::<Map<_, _>>())
        }
        other => other.clone(),
    }
}

fn fnv1a(units: &[u16], seed: u32) -> u32 {
    units.iter().fold(seed, |hash, unit| (hash ^ *unit as u32).wrapping_mul(0x0100_0193))
}

/// `connectionConfigFingerprint` over the config as JSON (the shape Vue hashes).
pub fn connection_config_fingerprint_value(config: &Value, source_name: &str) -> String {
    let mut submitted = config.clone();
    if let Some(object) = submitted.as_object_mut() {
        for key in ["database_info", "default_schema", "note"] {
            object.remove(key);
        }
    }
    let serialized = serde_json::to_string(&stable_value(&json!({ "config": submitted, "sourceName": source_name })))
        .expect("JSON values serialize");
    let units: Vec<u16> = serialized.encode_utf16().collect();
    format!("{:08x}{:08x}", fnv1a(&units, 0x811c_9dc5), fnv1a(&units, 0x9e37_79b9))
}

/// `connectionConfigFingerprint`: identifies the tested config (database info, default schema
/// and note excluded) so the database-info row can tell "Tested" from "Current configuration".
pub fn connection_config_fingerprint(config: &ConnectionConfig, source_name: &str) -> String {
    connection_config_fingerprint_value(&serde_json::to_value(config).expect("config serializes"), source_name)
}

const DATABASE_INFO_FIELDS: [&str; 11] = [
    "productName",
    "productVersion",
    "currentDatabase",
    "serverComment",
    "serverCharset",
    "serverCollation",
    "unquotedIdentifierCase",
    "quotedIdentifierCase",
    "driverName",
    "driverVersion",
    "jdbcVersion",
];

/// `configuredDatabaseProductName`.
pub fn configured_database_product_name(config: &ConnectionConfig) -> String {
    config
        .driver_label
        .as_deref()
        .map(js::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or(config.db_type.as_str())
        .to_string()
}

fn non_blank(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(js::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn identifier_case(value: Option<&Value>) -> Option<IdentifierCase> {
    match non_blank(value)?.to_lowercase().as_str() {
        "lower" => Some(IdentifierCase::Lower),
        "upper" => Some(IdentifierCase::Upper),
        "mixed" => Some(IdentifierCase::Mixed),
        _ => None,
    }
}

/// `normalizeDatabaseConnectionInfo`.
pub fn normalize_database_connection_info(
    value: Option<&Value>,
    fallback_product_name: Option<&str>,
    fallback_current_database: Option<&str>,
) -> Option<DatabaseConnectionInfo> {
    let empty = Map::new();
    let source = value.and_then(Value::as_object).unwrap_or(&empty);
    let field = |key: &str| non_blank(source.get(key));
    let fallback = |v: Option<&str>| non_blank(v.map(|s| json!(s)).as_ref());
    let info = DatabaseConnectionInfo {
        product_name: field("productName").or_else(|| fallback(fallback_product_name)),
        product_version: field("productVersion"),
        current_database: field("currentDatabase").or_else(|| fallback(fallback_current_database)),
        server_comment: field("serverComment"),
        server_charset: field("serverCharset"),
        server_collation: field("serverCollation"),
        unquoted_identifier_case: identifier_case(source.get("unquotedIdentifierCase")),
        quoted_identifier_case: identifier_case(source.get("quotedIdentifierCase")),
        driver_name: field("driverName"),
        driver_version: field("driverVersion"),
        jdbc_version: field("jdbcVersion"),
    };
    (info != DatabaseConnectionInfo::default()).then_some(info)
}

/// `normalizeConnectionTestResult`: a backend reply (plain message or `{message, databaseInfo}`).
pub fn normalize_connection_test_result(
    value: &Value,
    config: &ConnectionConfig,
) -> Result<ConnectionTestResult, String> {
    let product = configured_database_product_name(config);
    let database = config.database.as_deref();
    let (message, info) = match value {
        Value::String(message) => (message.clone(), None),
        Value::Object(map) => match map.get("message") {
            Some(Value::String(message)) => (message.clone(), map.get("databaseInfo")),
            _ => return Err("Invalid connection test response".into()),
        },
        _ => return Err("Invalid connection test response".into()),
    };
    Ok(ConnectionTestResult::success(message).with_database_info(normalize_database_connection_info(
        info,
        Some(&product),
        database,
    )))
}

fn case_name(case: IdentifierCase) -> &'static str {
    match case {
        IdentifierCase::Lower => "lower",
        IdentifierCase::Upper => "upper",
        IdentifierCase::Mixed => "mixed",
    }
}

/// `databaseInfoRows`: `(camelCase field, value)` for the filled fields, in display order.
pub fn database_info_rows(info: &DatabaseConnectionInfo) -> Vec<(&'static str, String)> {
    let values = [
        info.product_name.clone(),
        info.product_version.clone(),
        info.current_database.clone(),
        info.server_comment.clone(),
        info.server_charset.clone(),
        info.server_collation.clone(),
        info.unquoted_identifier_case.map(|c| case_name(c).to_string()),
        info.quoted_identifier_case.map(|c| case_name(c).to_string()),
        info.driver_name.clone(),
        info.driver_version.clone(),
        info.jdbc_version.clone(),
    ];
    DATABASE_INFO_FIELDS
        .into_iter()
        .zip(values)
        .filter_map(|(key, value)| value.filter(|v| !v.is_empty()).map(|v| (key, v)))
        .collect()
}

/// `databaseInfoSummary`: "{product} {version}".
pub fn database_info_summary(info: &DatabaseConnectionInfo) -> String {
    [info.product_name.as_deref(), info.product_version.as_deref()]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `databaseInfoCopyText`.
pub fn database_info_copy_text(
    info: &DatabaseConnectionInfo,
    field_label: &dyn Fn(&str) -> String,
    case_label: &dyn Fn(&str) -> String,
) -> String {
    database_info_rows(info)
        .into_iter()
        .map(|(key, value)| {
            let value = if key.ends_with("IdentifierCase") { case_label(&value) } else { value };
            format!("{}: {value}", field_label(key))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// CD:3006-3031 `tlsCapableDatabaseTypes`.
const TLS_CAPABLE_DATABASE_TYPES: &[&str] = &[
    "mysql",
    "starrocks",
    "postgres",
    "redshift",
    "gaussdb",
    "kwdb",
    "opengauss",
    "questdb",
    "dameng",
    "redis",
    "etcd",
    "consul",
    "clickhouse",
    "elasticsearch",
    "easysearch",
    "meilisearch",
    "hbase",
    "qdrant",
    "milvus",
    "weaviate",
    "chromadb",
    "influxdb",
    "victoriametrics",
    "cassandra",
];

/// CD:3032 `supportsTlsToggle`: whether the TLS/SSL tab is shown.
pub fn supports_tls_toggle(db_type: &str) -> bool {
    TLS_CAPABLE_DATABASE_TYPES.contains(&db_type)
}

/// CD:3037-3038 `supportsMysqlTlsOptions`; `profile` is the picker selection (`selectedType`).
pub fn supports_mysql_tls_options(db_type: &str, profile: Option<&str>) -> bool {
    const BARE_MYSQL_PROFILES: &[&str] = &["doris", "selectdb", "oceanbase"];
    db_type == "starrocks" || (db_type == "mysql" && !BARE_MYSQL_PROFILES.contains(&profile.unwrap_or_default()))
}

/// CD:3103 `nativePostgresTlsDatabaseTypes`.
pub fn uses_native_postgres_tls(db_type: &str) -> bool {
    matches!(db_type, "postgres" | "redshift" | "gaussdb" | "kwdb" | "opengauss")
}

/// CD:2766-2780 `defaultDatabaseForProfile`; `profile` is the picker selection. The H2 TCP
/// default ("test") needs the H2 mode, which Lite does not offer.
pub fn default_database_for_profile(profile: &str, db_type: &str) -> &'static str {
    match db_type {
        "redshift" => "dev",
        "gaussdb" => "postgres",
        "kwdb" => "defaultdb",
        "databend" => "default",
        _ if profile == "cockroachdb" => "defaultdb",
        "highgo" => "highgo",
        "uxdb" => "uxdb",
        "yashandb" => "yasdb",
        "postgres" | "vastbase" => "postgres",
        "sqlserver" => "master",
        "oracle" => "ORCL",
        _ => "",
    }
}

fn is_oracle_tns(db_type: &str, oracle_connection_type: Option<&str>) -> bool {
    db_type == "oracle" && oracle_connection_type == Some("tns")
}

/// CD:2690-2695 `databaseLabel` i18n key (InfluxDB 2's literal "Bucket" is not Lite).
pub fn database_label_key(db_type: &str, oracle_connection_type: Option<&str>) -> &'static str {
    if is_oracle_tns(db_type, oracle_connection_type) {
        "connection.oracleTnsAlias"
    } else if db_type == "oracle" {
        "connection.serviceName"
    } else {
        "connection.database"
    }
}

/// CD:2697-2703 `databasePlaceholder`.
pub fn database_placeholder(
    db_type: &str,
    oracle_connection_type: Option<&str>,
    profile: &str,
    t: Translate,
) -> String {
    if is_oracle_tns(db_type, oracle_connection_type) {
        return t("connection.oracleTnsAliasPlaceholder", &[]);
    }
    if db_type == "kingbase" {
        return t("connection.databasePlaceholderRequired", &[]);
    }
    match default_database_for_profile(profile, db_type) {
        "" => t("connection.databasePlaceholder", &[]),
        fallback => t("connection.databasePlaceholderWithDefault", &[("database", fallback)]),
    }
}

/// CD:3173-3181 `canUseTransportLayers`: whether the Tunnel / Proxy tab is shown. SQLite keeps
/// it on the desktop (`isDesktop`), which GPUI always is. H2 file mode is not Lite.
pub fn can_use_transport_layers(config: &ConnectionConfig) -> bool {
    let db_type = config.db_type.as_str();
    !(db_type == "access"
        || db_type == "cloudflare-d1"
        || is_oracle_tns(db_type, config.oracle_connection_type.as_deref()))
}

/// CD:3455-3473 `hasRequiredConnectionTarget` (gates Save) for the Lite forms: Spanner needs a
/// full resource path; the rest need a host, a MongoDB URL in URL mode, a JDBC URL, or a typed
/// connection URL. The MQ, MQTT, Nacos, Consul, D1 and H2 branches read form state of types Lite
/// does not offer.
pub fn has_required_connection_target(
    config: &ConnectionConfig,
    mongo_use_url: bool,
    connection_url_input: &str,
) -> bool {
    let db_type = config.db_type.as_str();
    let connection_string = config.connection_string.as_deref().is_some_and(|s| !s.is_empty());
    if db_type == "zookeeper" {
        return !config.host.is_empty() || connection_string || !js::trim(connection_url_input).is_empty();
    }
    if db_type == "spanner" {
        return has_spanner_resource_path(config.database.as_deref());
    }
    !config.host.is_empty()
        || (mongo_use_url && connection_string)
        || (db_type == "jdbc" && connection_string)
        || !js::trim(connection_url_input).is_empty()
}

/// CD:2741-2745 `transportLayerDefaultName` (`index` is zero-based).
pub fn transport_layer_default_name(layer: &TransportLayerConfig, index: usize, t: Translate) -> String {
    let n = (index + 1).to_string();
    match layer {
        TransportLayerConfig::Proxy(_) => format!("Proxy {n}"),
        TransportLayerConfig::HttpTunnel(_) => t("connection.httpTunnelDefaultName", &[("index", &n)]),
        TransportLayerConfig::Ssh(_) => t("connection.sshHopDefaultName", &[("index", &n)]),
    }
}

/// CD:193 `DEFAULT_SSH_USER`.
const DEFAULT_SSH_USER: &str = "root";

/// CD:5327-5365 `validateTransportLayers`; like Vue it fills an empty SSH user with "root".
// Indexes: each layer is read, then borrowed mutably, and its position names it.
#[allow(clippy::needless_range_loop)]
pub fn validate_transport_layers(config: &mut ConnectionConfig, t: Translate) -> Result<(), String> {
    let layers = &mut config.transport_layers;
    if config.db_type.as_str() == "sqlite"
        && layers.iter().any(|l| l.enabled() && !matches!(l, TransportLayerConfig::Ssh(_)))
    {
        return Err(t("connection.sqliteTransportSshOnly", &[]));
    }
    for index in 0..layers.len() {
        let layer = &layers[index];
        if !layer.enabled() || !layer.profile_id().is_empty() {
            continue;
        }
        let label = match js::trim(layer.name()) {
            "" => transport_layer_default_name(layer, index, t),
            name => name.to_string(),
        };
        let fail = |key: &str| Err(t(key, &[("hop", &label)]));
        let in_range = |timeout: u64| (1..=300).contains(&timeout);
        match &mut layers[index] {
            TransportLayerConfig::HttpTunnel(http) => {
                if index != 0 {
                    return fail("connection.httpTunnelInvalidOrder");
                }
                if js::trim(&http.url).is_empty() {
                    return fail("connection.httpTunnelInvalidUrl");
                }
                if !in_range(http.connect_timeout_secs) {
                    return fail("connection.httpTunnelInvalidTimeout");
                }
            }
            TransportLayerConfig::Proxy(proxy) => {
                if js::trim(&proxy.host).is_empty() {
                    return fail("connection.sshHopInvalidHost");
                }
                if proxy.port < 1 {
                    return fail("connection.sshHopInvalidPort");
                }
            }
            TransportLayerConfig::Ssh(ssh) => {
                if js::trim(&ssh.host).is_empty() {
                    return fail("connection.sshHopInvalidHost");
                }
                if ssh.port < 1 {
                    return fail("connection.sshHopInvalidPort");
                }
                ssh.user = match js::trim(&ssh.user) {
                    "" => DEFAULT_SSH_USER.to_string(),
                    user => user.to_string(),
                };
                if !in_range(ssh.connect_timeout_secs) {
                    return fail("connection.sshHopInvalidTimeout");
                }
            }
        }
    }
    Ok(())
}

/// CD:1492-1499 `buildVictoriaMetricsExternalConfig` (`{apiPath, lookback}`).
pub fn build_victoriametrics_external_config(api_path: &str, lookback: &str, t: Translate) -> Result<Value, String> {
    let api_path = js::trim(api_path).trim_end_matches('/');
    if !api_path.is_empty() && !api_path.starts_with('/') {
        return Err(t("connection.victoriametricsInvalidApiPath", &[]));
    }
    let lookback = js::trim(lookback);
    if !js_regex!(r"^[0-9]+(?:ms|[smhdwy])$").is_match(lookback) || lookback.starts_with('0') {
        return Err(t("connection.victoriametricsInvalidLookback", &[]));
    }
    Ok(json!({ "apiPath": api_path, "lookback": lookback }))
}

/// `CONNECTION_ROOT_SCHEMA_TYPES` (lib/database/jdbcDialect.ts:19).
const CONNECTION_ROOT_SCHEMA_TYPES: [&str; 3] = ["oracle", "dameng", "oceanbase-oracle"];

/// `JDBC_DIALECT_MATCHERS` (jdbcDialect.ts:21-48), first match wins, as one case-insensitive
/// regex per entry, `\b` being JS's ASCII word boundary. The gbase entry's
/// `gbase(?!dbt)(?!8s).*jdbc` needs a lookahead and is [`gbase_8a_jdbc`].
fn jdbc_dialect_matchers() -> &'static [(&'static str, regex::Regex)] {
    static MATCHERS: OnceLock<Vec<(&'static str, regex::Regex)>> = OnceLock::new();
    MATCHERS.get_or_init(|| {
        let b = r"(?-u:\b)";
        [
            ("databend", r"jdbc:databend:|com\.databend\.jdbc\.DatabendDriver|databend-jdbc".to_string()),
            ("starrocks", "starrocks".into()),
            ("jdbc", "phoenix".into()),
            ("doris", "doris".into()),
            ("goldendb", "jdbc:goldendb:|goldendb".into()),
            ("gbase", r"jdbc:gbase:|cn\.gbase\.".into()),
            ("mysql", "kyuubi".into()),
            ("hive", format!(r"inceptor|{b}apache{WS}+hive{b}|org\.apache\.hive\.jdbc\.HiveDriver|hive-jdbc")),
            ("mysql", "jdbc:mysql:|mysql|mariadb|hive2".into()),
            ("gaussdb", r"jdbc:gaussdb:|com\.huawei\.gaussdb|gaussdb".into()),
            ("dameng", r"jdbc:dm:|dm\.jdbc\.driver|dameng".into()),
            ("opengauss", r"jdbc:opengauss:|org\.opengauss|opengauss".into()),
            ("postgres", "jdbc:postgresql:|postgres".into()),
            ("sqlserver", "jdbc:sqlserver:|sqlserver|mssql".into()),
            ("oracle", "jdbc:oracle:|oracle".into()),
            ("clickhouse", "jdbc:clickhouse:|clickhouse".into()),
            ("tdengine", "jdbc:taos(?:-rs|-ws)?:|taosdata|tdengine".into()),
            ("h2", format!("jdbc:h2:|{b}h2{b}")),
            ("sqlite", "jdbc:sqlite:|sqlite".into()),
            ("db2", format!("jdbc:db2:|{b}db2{b}")),
            ("informix", "jdbc:informix|informix".into()),
            (
                "iris",
                format!(r"jdbc:(?:iris|cache):|com\.intersystems\.jdbc\.(?:IRIS|Cache)Driver|intersystems-jdbc|{b}cache(?:db)?{b}"),
            ),
        ]
        .into_iter()
        .map(|(db_type, pattern)| (db_type, regex::Regex::new(&format!("(?i){pattern}")).expect("valid regex")))
        .collect()
    })
}

/// `/gbase(?!dbt)(?!8s).*jdbc/i`: GBase 8a, not 8s (`gbasedbt`).
fn gbase_8a_jdbc(haystack: &str) -> bool {
    let lower = haystack.to_ascii_lowercase();
    lower.match_indices("gbase").any(|(at, _)| {
        let rest = &lower[at + "gbase".len()..];
        let line = rest.split(['\n', '\r', '\u{2028}', '\u{2029}']).next().unwrap_or_default();
        !rest.starts_with("dbt") && !rest.starts_with("8s") && line.contains("jdbc")
    })
}

/// `inferJdbcDialect` (jdbcDialect.ts:56-64).
pub fn infer_jdbc_dialect(config: &ConnectionConfig) -> Option<&'static str> {
    if config.db_type.as_str() != "jdbc" || config.driver_profile.as_deref() == Some("gbase8s") {
        return None;
    }
    let info = config.database_info.as_ref();
    let haystack =
        [config.driver_profile.as_deref(), config.driver_label.as_deref(), config.connection_string.as_deref()]
            .into_iter()
            .chain([config.jdbc_driver_class.as_deref()])
            .chain(config.jdbc_driver_paths.iter().map(|path| Some(path.as_str())))
            .chain([
                info.and_then(|info| info.product_name.as_deref()),
                info.and_then(|info| info.server_comment.as_deref()),
                info.and_then(|info| info.driver_name.as_deref()),
            ])
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
    if haystack.is_empty() {
        return None;
    }
    jdbc_dialect_matchers()
        .iter()
        .find(|(db_type, regex)| regex.is_match(&haystack) || (*db_type == "gbase" && gbase_8a_jdbc(&haystack)))
        .map(|(db_type, _)| *db_type)
}

/// `effectiveDatabaseTypeForConnection` (jdbcDialect.ts:70-85): GBase 8s → informix, GBase 8a →
/// mysql, a MySQL connection with a Doris/SelectDB/StarRocks profile → that engine, a generic
/// JDBC connection → its inferred dialect (else `jdbc`).
pub fn effective_database_type(config: &ConnectionConfig) -> &str {
    let db_type = config.db_type.as_str();
    match db_type {
        "gbase" if config.driver_profile.as_deref() == Some("gbase8s") => "informix",
        "gbase" => "mysql",
        "mysql" => match config.driver_profile.as_deref().map(str::to_lowercase).as_deref() {
            Some("starrocks") => "starrocks",
            Some("doris" | "selectdb") => "doris",
            _ => db_type,
        },
        "jdbc" => infer_jdbc_dialect(config).unwrap_or("jdbc"),
        _ => db_type,
    }
}

/// `connectionUsesConnectionRootSchemaMode` (jdbcDialect.ts:101-104), which is
/// `connectionUsesVisibleSchemaFilter`: Oracle-like connections whose schemas sit directly under
/// the connection, including a generic JDBC connection whose URL or driver infers Oracle or
/// Dameng.
pub fn connection_uses_connection_root_schema_mode(config: &ConnectionConfig) -> bool {
    CONNECTION_ROOT_SCHEMA_TYPES.contains(&effective_database_type(config))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{I18n, Locale};

    fn config(fields: Value) -> ConnectionConfig {
        let mut fields = fields;
        for (key, value) in [
            ("id", json!("c")),
            ("name", json!("n")),
            ("host", json!("")),
            ("port", json!(0)),
            ("username", json!("")),
            ("password", json!("")),
        ] {
            fields.as_object_mut().unwrap().entry(key).or_insert(value);
        }
        serde_json::from_value(fields).unwrap()
    }

    // jdbcDialect.ts:19-48, 101-104.
    #[test]
    fn connection_root_schema_mode_covers_inferred_jdbc_dialects() {
        let root = |fields: Value| connection_uses_connection_root_schema_mode(&config(fields));
        assert!(root(json!({ "db_type": "oracle" })));
        assert!(!root(json!({ "db_type": "postgres" })));
        assert!(!root(json!({ "db_type": "jdbc" })));
        assert!(root(json!({ "db_type": "jdbc", "connection_string": "jdbc:oracle:thin:@h:1521/XE" })));
        assert!(root(json!({ "db_type": "jdbc", "connection_string": "jdbc:dm://h:5236" })));
        assert!(root(json!({ "db_type": "jdbc", "jdbc_driver_class": "oracle.jdbc.OracleDriver" })));
        // First match wins: a MySQL URL beats an `oracle` driver jar further down the haystack.
        assert!(!root(json!({ "db_type": "jdbc", "connection_string": "jdbc:mysql://h/db",
            "jdbc_driver_paths": ["/drivers/oracle-ojdbc8.jar"] })));
        assert!(!root(json!({ "db_type": "jdbc", "connection_string": "jdbc:gbase://h/db;x=oracle" })));
        assert!(!root(json!({ "db_type": "jdbc", "driver_profile": "gbase8s", "connection_string": "jdbc:oracle:x" })));
        assert!(gbase_8a_jdbc("GBase8a jdbc") && !gbase_8a_jdbc("gbasedbt jdbc") && !gbase_8a_jdbc("gbase\njdbc"));
    }

    // jdbcDialect.ts:21-48, 56-85.
    #[test]
    fn effective_database_type_follows_vue() {
        let effective = |fields: Value| effective_database_type(&config(fields)).to_string();
        assert_eq!(effective(json!({ "db_type": "postgres" })), "postgres");
        assert_eq!(effective(json!({ "db_type": "gbase" })), "mysql");
        assert_eq!(effective(json!({ "db_type": "gbase", "driver_profile": "gbase8s" })), "informix");
        assert_eq!(effective(json!({ "db_type": "mysql", "driver_profile": "StarRocks" })), "starrocks");
        assert_eq!(effective(json!({ "db_type": "mysql", "driver_profile": "selectdb" })), "doris");
        assert_eq!(effective(json!({ "db_type": "jdbc" })), "jdbc");
        assert_eq!(effective(json!({ "db_type": "jdbc", "connection_string": "jdbc:clickhouse://h" })), "clickhouse");
        assert_eq!(effective(json!({ "db_type": "jdbc", "connection_string": "jdbc:taos-ws://h" })), "tdengine");
        assert_eq!(effective(json!({ "db_type": "jdbc", "driver_label": "H2 Database" })), "h2");
        assert_eq!(effective(json!({ "db_type": "jdbc", "driver_label": "h2o" })), "jdbc");
        assert_eq!(effective(json!({ "db_type": "jdbc", "jdbc_driver_paths": ["/x/CacheDB.jar"] })), "iris");
        assert_eq!(effective(json!({ "db_type": "jdbc", "connection_string": "jdbc:db2://h:50000/x" })), "db2");
    }

    // CD:3793-3797.
    #[test]
    fn generated_name_is_label_and_four_base36() {
        let mut calls = [0u32, 10, 35, 36 + 7].into_iter();
        let name = generate_connection_name("MySQL", &mut || calls.next().unwrap());
        assert_eq!(name, "MySQL_0az7");
        let mut seed = 12345u32;
        let name = generate_connection_name("SQL Server", &mut || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            seed
        });
        let suffix = name.strip_prefix("SQL Server_").unwrap();
        assert_eq!(suffix.len(), 4);
        assert!(suffix.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()));
    }

    // CD:2766-2780, CD:2690-2703.
    #[test]
    fn database_defaults_per_profile() {
        assert_eq!(default_database_for_profile("postgres", "postgres"), "postgres");
        assert_eq!(default_database_for_profile("custom_postgres", "postgres"), "postgres");
        assert_eq!(default_database_for_profile("cockroachdb", "postgres"), "defaultdb");
        assert_eq!(default_database_for_profile("sqlserver", "sqlserver"), "master");
        assert_eq!(default_database_for_profile("oracle", "oracle"), "ORCL");
        assert_eq!(default_database_for_profile("mysql", "mysql"), "");
        assert_eq!(default_database_for_profile("redis", "redis"), "");

        let i18n = I18n::new(Locale::En);
        let t = |k: &str, a: &[(&str, &str)]| i18n.translate(k, a);
        assert_eq!(database_placeholder("postgres", None, "cockroachdb", &t), "Optional, defaults to defaultdb");
        assert_eq!(database_placeholder("mysql", None, "mysql", &t), "Optional");
        assert_eq!(database_placeholder("kingbase", None, "kingbase", &t), "Required, enter an existing database");
        assert_eq!(
            database_placeholder("oracle", Some("tns"), "oracle", &t),
            i18n.translate("connection.oracleTnsAliasPlaceholder", &[])
        );
        assert_eq!(database_label_key("oracle", Some("tns")), "connection.oracleTnsAlias");
        assert_eq!(database_label_key("oracle", Some("sid")), "connection.serviceName");
        assert_eq!(database_label_key("mysql", None), "connection.database");
    }

    // CD:3006-3038, CD:3103, CD:3173-3181.
    #[test]
    fn tls_tab_types() {
        assert!(supports_tls_toggle("mysql"));
        assert!(!supports_tls_toggle("sqlserver"));
        assert!(supports_tls_toggle("victoriametrics"));
        for db_type in ["postgres", "redis", "clickhouse", "elasticsearch", "cassandra"] {
            assert!(supports_tls_toggle(db_type), "{db_type}");
        }
        for db_type in [
            "oracle",
            "mongodb",
            "dynamodb",
            "sqlite",
            "db2",
            "firebird",
            "informix",
            "iris",
            "snowflake",
            "databricks",
            "spanner",
            "jdbc",
        ] {
            assert!(!supports_tls_toggle(db_type), "{db_type}");
        }
        assert!(supports_mysql_tls_options("mysql", Some("mariadb")));
        assert!(supports_mysql_tls_options("mysql", Some("dolt")));
        assert!(!supports_mysql_tls_options("mysql", Some("oceanbase")));
        assert!(supports_mysql_tls_options("starrocks", Some("starrocks")));
        assert!(!supports_mysql_tls_options("postgres", Some("postgres")));
        assert!(uses_native_postgres_tls("postgres"));
        assert!(!uses_native_postgres_tls("mysql"));

        assert!(can_use_transport_layers(&config(json!({ "db_type": "sqlite" }))));
        assert!(can_use_transport_layers(&config(json!({ "db_type": "oracle", "oracle_connection_type": "sid" }))));
        assert!(!can_use_transport_layers(&config(json!({ "db_type": "oracle", "oracle_connection_type": "tns" }))));
        assert!(!can_use_transport_layers(&config(json!({ "db_type": "access" }))));
    }

    // CD:5327-5365.
    #[test]
    fn transport_layer_validation_messages() {
        let i18n = I18n::new(Locale::En);
        let t = |k: &str, a: &[(&str, &str)]| i18n.translate(k, a);
        let check = |db_type: &str, layers: Value| {
            let mut c = config(json!({ "db_type": db_type, "transport_layers": layers }));
            validate_transport_layers(&mut c, &t).map(|_| c)
        };
        let ssh = |extra: Value| {
            let mut layer =
                json!({ "type": "ssh", "id": "s", "host": "jump", "port": 22, "user": "", "connect_timeout_secs": 5 });
            layer.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            layer
        };
        let hop = |key: &str, label: &str| i18n.translate(key, &[("hop", label)]);

        let ok = check("mysql", json!([ssh(json!({}))])).unwrap();
        let TransportLayerConfig::Ssh(layer) = &ok.transport_layers[0] else { panic!() };
        assert_eq!(layer.user, "root");

        assert_eq!(
            check("mysql", json!([ssh(json!({ "host": " " }))])).unwrap_err(),
            hop("connection.sshHopInvalidHost", "Layer 1")
        );
        assert_eq!(
            check("mysql", json!([ssh(json!({ "port": 0, "name": " Bastion " }))])).unwrap_err(),
            hop("connection.sshHopInvalidPort", "Bastion")
        );
        assert_eq!(
            check("mysql", json!([ssh(json!({ "connect_timeout_secs": 301 }))])).unwrap_err(),
            hop("connection.sshHopInvalidTimeout", "Layer 1")
        );
        assert_eq!(
            check("mysql", json!([ssh(json!({})), { "type": "http_tunnel", "id": "h", "url": "https://x" }]))
                .unwrap_err(),
            hop("connection.httpTunnelInvalidOrder", "HTTP Tunnel 2")
        );
        assert_eq!(
            check("mysql", json!([{ "type": "http_tunnel", "id": "h", "url": " " }])).unwrap_err(),
            hop("connection.httpTunnelInvalidUrl", "HTTP Tunnel 1")
        );
        assert_eq!(
            check("mysql", json!([{ "type": "http_tunnel", "id": "h", "url": "u", "connect_timeout_secs": 0 }]))
                .unwrap_err(),
            hop("connection.httpTunnelInvalidTimeout", "HTTP Tunnel 1")
        );
        assert_eq!(
            check("mysql", json!([{ "type": "proxy", "id": "p", "host": "" }])).unwrap_err(),
            hop("connection.sshHopInvalidHost", "Proxy 1")
        );
        assert_eq!(
            check("sqlite", json!([{ "type": "proxy", "id": "p", "host": "h" }])).unwrap_err(),
            i18n.translate("connection.sqliteTransportSshOnly", &[])
        );
        // Disabled and profile-backed layers are skipped.
        assert!(check("sqlite", json!([{ "type": "proxy", "id": "p", "host": "", "enabled": false }])).is_ok());
        assert!(check("mysql", json!([ssh(json!({ "host": "", "profile_id": "shared" }))])).is_ok());
        assert_eq!(hop("connection.sshHopInvalidHost", "Layer 1"), "Layer 1: SSH host is required");

        // CD:1492-1499.
        assert_eq!(
            build_victoriametrics_external_config(" /prometheus/ ", "1h", &t).unwrap(),
            json!({ "apiPath": "/prometheus", "lookback": "1h" })
        );
        assert_eq!(
            build_victoriametrics_external_config("prom", "1h", &t).unwrap_err(),
            i18n.translate("connection.victoriametricsInvalidApiPath", &[])
        );
        for bad in ["0h", "1", "15min", ""] {
            assert_eq!(
                build_victoriametrics_external_config("", bad, &t).unwrap_err(),
                i18n.translate("connection.victoriametricsInvalidLookback", &[]),
                "{bad}"
            );
        }
        assert!(build_victoriametrics_external_config("", "250ms", &t).is_ok());
    }

    // CD:3455-3473.
    #[test]
    fn required_target_rules() {
        let target = |fields: Value, mongo_url: bool, typed: &str| {
            has_required_connection_target(&config(fields), mongo_url, typed)
        };
        assert!(target(json!({ "db_type": "mysql", "host": "127.0.0.1" }), false, ""));
        assert!(!target(json!({ "db_type": "mysql" }), false, ""));
        assert!(target(json!({ "db_type": "mysql" }), false, " mysql://h "));
        assert!(!target(json!({ "db_type": "mysql" }), false, "   "));
        assert!(target(json!({ "db_type": "mongodb", "connection_string": "mongodb://h" }), true, ""));
        assert!(!target(json!({ "db_type": "mongodb", "connection_string": "mongodb://h" }), false, ""));
        assert!(target(json!({ "db_type": "jdbc", "connection_string": "jdbc:x://h" }), false, ""));
        assert!(!target(json!({ "db_type": "jdbc", "connection_string": "" }), false, ""));
        assert!(target(json!({ "db_type": "spanner", "database": "projects/p/instances/i/databases/d" }), false, ""));
        assert!(!target(
            json!({ "db_type": "spanner", "host": "localhost", "database": "projects/p/instances//databases/d" }),
            false,
            "x"
        ));
    }
}
