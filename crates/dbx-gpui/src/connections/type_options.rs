//! Per-type connection helpers, one function per exported TS helper (same name in snake_case):
//! `lib/connection/postgresTlsMode.ts`, `cassandraTlsOptions.ts`, `elasticsearchKibanaProxy.ts`,
//! `spannerResourcePath.ts`, `oracleTnsConnection.ts`, `sqlServerLegacyCompatibility.ts`,
//! `sshAuthMethod.ts` and `tunnelProfiles.ts:29-118`. Values TS types as `unknown` (external
//! config) are `serde_json::Value`.

use dbx_core::models::connection::{
    ConnectionConfig, HttpTunnelConfig, ProxyTunnelConfig, ProxyType, SshTunnelConfig, TransportLayerConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::js::{self, js_regex, WS};

// ---- postgresTlsMode.ts ----

pub const POSTGRES_LEGACY_TLS_PARAM: &str = "legacy_tls";

/// `postgresTlsModeForForm`.
pub fn postgres_tls_mode_for_form(value: Option<&str>, ssl: bool) -> &'static str {
    match js::trim(value.unwrap_or_default()).to_lowercase().as_str() {
        "disable" => "disable",
        "prefer" => "prefer",
        "require" => "require",
        "verify-ca" => "verify-ca",
        "verify-full" | "verify_identity" | "verify-identity" => "verify-full",
        _ if ssl => "require",
        _ => "prefer",
    }
}

/// `new URLSearchParams((params || "").trim().replace(/^\?/, ""))` (the constructor drops one more `?`).
pub(crate) fn search_params(params: Option<&str>) -> js::SearchParams {
    let trimmed = js::trim(params.unwrap_or_default());
    js::SearchParams::parse(trimmed.strip_prefix('?').unwrap_or(trimmed))
}

/// `postgresLegacyTlsEnabled`.
pub fn postgres_legacy_tls_enabled(params: Option<&str>) -> bool {
    let parsed = search_params(params);
    matches!(
        js::trim(parsed.get(POSTGRES_LEGACY_TLS_PARAM).unwrap_or_default()).to_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// `setPostgresLegacyTlsEnabled`.
pub fn set_postgres_legacy_tls_enabled(params: Option<&str>, enabled: bool) -> String {
    let mut parsed = search_params(params);
    if enabled {
        parsed.set(POSTGRES_LEGACY_TLS_PARAM, "true");
    } else {
        parsed.delete(POSTGRES_LEGACY_TLS_PARAM);
    }
    parsed.serialize()
}

// ---- cassandraTlsOptions.ts ----

/// `CassandraTlsConfig`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CassandraTlsConfig {
    pub truststore_path: String,
    pub truststore_password: String,
    pub keystore_path: String,
    pub keystore_password: String,
}

/// Store passwords are secrets: Debug shows only whether one is set.
impl std::fmt::Debug for CassandraTlsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = |secret: &str| if secret.is_empty() { "" } else { "[REDACTED]" };
        f.debug_struct("CassandraTlsConfig")
            .field("truststore_path", &self.truststore_path)
            .field("truststore_password", &redacted(&self.truststore_password))
            .field("keystore_path", &self.keystore_path)
            .field("keystore_password", &redacted(&self.keystore_password))
            .finish()
    }
}

/// `cassandraTlsConfigFromExternalConfig`.
pub fn cassandra_tls_config_from_external_config(value: Option<&Value>) -> CassandraTlsConfig {
    let tls = value.and_then(|v| v.get("tls"));
    let field = |key: &str| tls.and_then(|t| t.get(key)).and_then(Value::as_str).unwrap_or_default().to_string();
    CassandraTlsConfig {
        truststore_path: field("truststore_path"),
        truststore_password: field("truststore_password"),
        keystore_path: field("keystore_path"),
        keystore_password: field("keystore_password"),
    }
}

/// `buildCassandraExternalConfig`: `{tls: {...}}`, or `None` when nothing is set.
pub fn build_cassandra_external_config(tls: &CassandraTlsConfig) -> Option<Value> {
    let truststore_path = js::trim(&tls.truststore_path);
    let keystore_path = js::trim(&tls.keystore_path);
    if truststore_path.is_empty()
        && tls.truststore_password.is_empty()
        && keystore_path.is_empty()
        && tls.keystore_password.is_empty()
    {
        return None;
    }
    Some(serde_json::json!({
        "tls": {
            "truststore_path": truststore_path,
            "truststore_password": tls.truststore_password,
            "keystore_path": keystore_path,
            "keystore_password": tls.keystore_password,
        }
    }))
}

// ---- elasticsearchKibanaProxy.ts ----

fn external_config_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// `normalizeKibanaBasePath`.
pub fn normalize_kibana_base_path(value: &str) -> String {
    let path = js::trim(value).trim_matches('/');
    if path.is_empty() {
        String::new()
    } else {
        format!("/{path}")
    }
}

/// `normalizeElasticsearchConnectivityCheckPath` (empty means `GET /`).
pub fn normalize_elasticsearch_connectivity_check_path(value: &str) -> String {
    let raw = js::trim(value);
    if raw.is_empty() {
        return String::new();
    }
    let first = raw.split('\n').next().unwrap_or_default();
    let line = js::trim(first.strip_suffix('\r').unwrap_or(first));
    let without_method = js::trim(&js_regex!(format!(r"(?i)^GET{WS}+")).replace(line, "")).to_string();
    if without_method.is_empty() || without_method == "/" {
        return String::new();
    }
    if without_method.starts_with('/') {
        without_method
    } else {
        format!("/{without_method}")
    }
}

/// `elasticsearchConnectionModeFromConfig`: `"kibana"` or `"direct"`.
pub fn elasticsearch_connection_mode_from_config(value: Option<&Value>) -> &'static str {
    match external_config_record(value).and_then(|c| c.get("mode")) {
        Some(Value::String(mode)) if mode == "kibana" => "kibana",
        _ => "direct",
    }
}

/// `elasticsearchKibanaBasePathFromConfig`.
pub fn elasticsearch_kibana_base_path_from_config(value: Option<&Value>) -> String {
    if elasticsearch_connection_mode_from_config(value) != "kibana" {
        return String::new();
    }
    match external_config_record(value).and_then(|c| c.get("kibanaBasePath")) {
        Some(Value::String(path)) => normalize_kibana_base_path(path),
        _ => String::new(),
    }
}

/// `elasticsearchConnectivityCheckPathFromConfig`.
pub fn elasticsearch_connectivity_check_path_from_config(value: Option<&Value>) -> String {
    match external_config_record(value).and_then(|c| c.get("connectivityCheckPath")) {
        Some(Value::String(path)) => normalize_elasticsearch_connectivity_check_path(path),
        _ => String::new(),
    }
}

/// `elasticsearchConnectivityCheckDisabledFromConfig` (also accepts legacy string flags).
pub fn elasticsearch_connectivity_check_disabled_from_config(value: Option<&Value>) -> bool {
    match external_config_record(value).and_then(|c| c.get("connectivityCheckDisabled")) {
        Some(Value::Bool(true)) => true,
        Some(Value::String(flag)) => matches!(js::trim(flag).to_lowercase().as_str(), "true" | "1" | "yes" | "on"),
        _ => false,
    }
}

/// `elasticsearchIndexGroupingPatternFromConfig`.
pub fn elasticsearch_index_grouping_pattern_from_config(value: Option<&Value>) -> String {
    match external_config_record(value).and_then(|c| c.get("indexGroupingPattern")) {
        Some(Value::String(pattern)) => js::trim(pattern).to_string(),
        _ => String::new(),
    }
}

/// `buildElasticsearchExternalConfig`; `mode` is `"direct"` or `"kibana"`.
pub fn build_elasticsearch_external_config(
    mode: &str,
    kibana_base_path: &str,
    connectivity_check_path: &str,
    index_grouping_pattern: &str,
    connectivity_check_disabled: bool,
) -> Option<Value> {
    let check_path = normalize_elasticsearch_connectivity_check_path(connectivity_check_path);
    let grouping = js::trim(index_grouping_pattern);
    let mut config = Map::new();
    if mode == "kibana" {
        config.insert("mode".into(), "kibana".into());
        let path = normalize_kibana_base_path(kibana_base_path);
        if !path.is_empty() {
            config.insert("kibanaBasePath".into(), path.into());
        }
    } else if check_path.is_empty() && grouping.is_empty() && !connectivity_check_disabled {
        return None;
    }
    if !check_path.is_empty() {
        config.insert("connectivityCheckPath".into(), check_path.into());
    }
    if connectivity_check_disabled {
        config.insert("connectivityCheckDisabled".into(), true.into());
    }
    if !grouping.is_empty() {
        config.insert("indexGroupingPattern".into(), grouping.into());
    }
    Some(Value::Object(config))
}

// ---- spannerResourcePath.ts ----

pub const SPANNER_DEFAULT_PORT: u16 = 443;
pub const SPANNER_DEFAULT_SCHEMA_LABEL: &str = "(default)";

/// `SpannerResourceParts`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpannerResourceParts {
    pub project: String,
    pub instance: String,
    pub database: String,
}

/// `isSpannerConnection`.
pub fn is_spanner_connection(db_type: &str) -> bool {
    db_type == "spanner"
}

fn normalize_resource_path(path: Option<&str>) -> &str {
    js::trim(path.unwrap_or_default()).trim_start_matches('/').trim_end_matches('/')
}

/// `spannerResourceParts`: lenient (missing segments are empty).
pub fn spanner_resource_parts(path: Option<&str>) -> SpannerResourceParts {
    let re = js_regex!(r"(?i)^projects/([^/]*)/instances/([^/]*)/databases(?:/([^/]*))?$");
    match re.captures(normalize_resource_path(path)) {
        Some(c) => SpannerResourceParts {
            project: c[1].to_string(),
            instance: c[2].to_string(),
            database: c.get(3).map_or("", |m| m.as_str()).to_string(),
        },
        None => SpannerResourceParts::default(),
    }
}

/// `parseSpannerResourcePath`: strict (all three segments).
pub fn parse_spanner_resource_path(path: Option<&str>) -> Option<SpannerResourceParts> {
    let parts = spanner_resource_parts(path);
    (!parts.project.is_empty() && !parts.instance.is_empty() && !parts.database.is_empty()).then_some(parts)
}

fn normalize_segment(value: &str) -> String {
    let trimmed = js::trim(value);
    if !trimmed.contains('/') {
        return trimmed.to_string();
    }
    trimmed.split('/').map(js::trim).rfind(|s| !s.is_empty()).unwrap_or_default().to_string()
}

/// `formatSpannerResourcePath`.
pub fn format_spanner_resource_path(parts: &SpannerResourceParts) -> String {
    let (project, instance, database) =
        (normalize_segment(&parts.project), normalize_segment(&parts.instance), normalize_segment(&parts.database));
    if project.is_empty() && instance.is_empty() && database.is_empty() {
        return String::new();
    }
    format!("projects/{project}/instances/{instance}/databases/{database}")
}

/// `withSpannerResourcePart`; `key` is `"project"`, `"instance"` or `"database"`.
pub fn with_spanner_resource_part(database: Option<&str>, key: &str, value: &str) -> String {
    if let Some(pasted) = parse_spanner_resource_path(Some(value)) {
        return format_spanner_resource_path(&pasted);
    }
    let mut parts = spanner_resource_parts(database);
    match key {
        "project" => parts.project = value.to_string(),
        "instance" => parts.instance = value.to_string(),
        "database" => parts.database = value.to_string(),
        _ => {}
    }
    format_spanner_resource_path(&parts)
}

/// `hasSpannerResourcePath` (takes `config.database`).
pub fn has_spanner_resource_path(database: Option<&str>) -> bool {
    parse_spanner_resource_path(database).is_some()
}

/// `normalizeSpannerConnection`.
pub fn normalize_spanner_connection(config: &mut ConnectionConfig) {
    let database = match parse_spanner_resource_path(config.database.as_deref()) {
        Some(parts) => format_spanner_resource_path(&parts),
        None => normalize_resource_path(config.database.as_deref()).to_string(),
    };
    config.database = (!database.is_empty()).then_some(database);
    config.host = js::trim(&config.host).to_string();
    config.username.clear();
    config.password.clear();
    if config.port == 0 {
        config.port = SPANNER_DEFAULT_PORT;
    }
}

/// `spannerDisplayDatabase`.
pub fn spanner_display_database(database: Option<&str>) -> String {
    match parse_spanner_resource_path(database) {
        Some(parts) => parts.database,
        None => js::trim(database.unwrap_or_default()).to_string(),
    }
}

/// `spannerSchemaDisplayName`.
pub fn spanner_schema_display_name(schema: &str) -> &str {
    if schema.is_empty() {
        SPANNER_DEFAULT_SCHEMA_LABEL
    } else {
        schema
    }
}

/// `encodeSpannerResourcePath`.
pub fn encode_spanner_resource_path(database: &str) -> String {
    database.split('/').map(js::encode_uri_component).collect::<Vec<_>>().join("/")
}

// ---- oracleTnsConnection.ts ----

const ORACLE_TNS_JDBC_PREFIX: &str = "jdbc:oracle:thin:@";

/// `OracleTnsConnectionConfig`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OracleTnsConnectionConfig {
    pub alias: String,
    pub tns_admin: String,
}

/// `parseOracleTnsConnectionString`.
pub fn parse_oracle_tns_connection_string(value: Option<&str>) -> Option<OracleTnsConnectionConfig> {
    let source = js::trim(value.unwrap_or_default());
    let prefix = source.get(..ORACLE_TNS_JDBC_PREFIX.len()).filter(|p| p.to_lowercase() == ORACLE_TNS_JDBC_PREFIX)?;
    let target = &source[prefix.len()..];
    if target.is_empty() || target.starts_with('(') || target.starts_with("//") || target.contains(':') {
        return None;
    }
    let mut pieces = target.split('?');
    let raw_alias = pieces.next().unwrap_or_default();
    let raw_query = pieces.next().unwrap_or_default();
    let alias = js::trim(&js::decode_uri_component(raw_alias)?).to_string();
    let tns_admin = js::trim(js::SearchParams::parse(raw_query).get("TNS_ADMIN").unwrap_or_default()).to_string();
    (!alias.is_empty()).then_some(OracleTnsConnectionConfig { alias, tns_admin })
}

/// `buildOracleTnsConnectionString`.
pub fn build_oracle_tns_connection_string(alias: &str, tns_admin: &str) -> String {
    let query = js::SearchParams(vec![("TNS_ADMIN".into(), normalize_oracle_tns_admin_path(tns_admin))]).serialize();
    format!("{ORACLE_TNS_JDBC_PREFIX}{}?{query}", js::encode_uri_component(js::trim(alias)))
}

/// `normalizeOracleTnsAdminPath`: a selected `tnsnames.ora` becomes its directory.
pub fn normalize_oracle_tns_admin_path(value: &str) -> String {
    let path = js::trim(value);
    if path.is_empty() {
        return String::new();
    }
    if !js_regex!(r"(?i)(^|[\\/])tnsnames\.ora$").is_match(path) {
        return path.to_string();
    }
    let parent = js_regex!(r"(?i)[\\/]tnsnames\.ora$").replace(path, "");
    if js_regex!(r"^[A-Za-z]:$").is_match(&parent) {
        return format!("{parent}\\");
    }
    if !parent.is_empty() {
        return parent.into_owned();
    }
    if path.starts_with('\\') { "\\" } else { "/" }.to_string()
}

// ---- sqlServerLegacyCompatibility.ts ----

pub const SQLSERVER_LEGACY_COMPATIBILITY_DRIVER_KEY: &str = "sqlserver-legacy";
pub const SQLSERVER_LEGACY_COMPATIBILITY_DRIVER_LABEL: &str = "SQL Server legacy compatibility component";
pub const SQLSERVER_NATIVE_DRIVER_PROFILE: &str = "sqlserver";
pub const SQLSERVER_NATIVE_DRIVER_LABEL: &str = "SQL Server";

fn is_encryption_disabled_value(value: &str) -> bool {
    matches!(value, "disabled" | "disable" | "false" | "0" | "off" | "no")
}

fn sql_server_params(params: Option<&str>) -> js::SearchParams {
    let normalized = js::trim(params.unwrap_or_default());
    js::SearchParams::parse(&normalized.strip_prefix('?').unwrap_or(normalized).replace(';', "&"))
}

fn is_encryption_key(key: &str) -> bool {
    matches!(js::trim(key).to_lowercase().as_str(), "sqlserverencryption" | "encrypt")
}

/// `isSqlServerNativeEncryptionDisabled`.
pub fn is_sql_server_native_encryption_disabled(params: Option<&str>) -> bool {
    sql_server_params(params)
        .0
        .iter()
        .any(|(key, value)| is_encryption_key(key) && is_encryption_disabled_value(&js::trim(value).to_lowercase()))
}

/// `setSqlServerNativeEncryptionDisabled`.
pub fn set_sql_server_native_encryption_disabled(params: Option<&str>, disabled: bool) -> String {
    let mut parsed = sql_server_params(params);
    parsed.0.retain(|(key, _)| !is_encryption_key(key));
    if disabled {
        parsed.set("sqlserverEncryption", "disabled");
    }
    parsed.serialize()
}

/// `splitSqlServerJdbcParams`: `(separator, part)`; braces protect separators, `}}` escapes `}`.
fn split_sql_server_jdbc_params(params: Option<&str>) -> Vec<(&str, &str)> {
    let trimmed = js::trim(params.unwrap_or_default());
    let source = trimmed.strip_prefix('?').unwrap_or(trimmed);
    let bytes = source.as_bytes();
    let (mut parts, mut separator, mut start, mut in_braces) = (Vec::new(), "", 0, false);
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_braces {
            if c == b'}' && bytes.get(i + 1) == Some(&b'}') {
                i += 1;
            } else if c == b'}' {
                in_braces = false;
            }
        } else if c == b'{' {
            in_braces = true;
        } else if c == b'&' || c == b';' {
            parts.push((separator, &source[start..i]));
            separator = &source[i..i + 1];
            start = i + 1;
        }
        i += 1;
    }
    parts.push((separator, &source[start..]));
    parts
}

fn is_sql_server_legacy_compatibility_part(part: &str) -> bool {
    let Some((key, value)) = part.split_once('=') else { return false };
    js::trim(key).to_lowercase() == "sqlserverencryption"
        && is_encryption_disabled_value(&js::trim(value).to_lowercase())
}

/// `sqlServerUsesLegacyCompatibility`.
pub fn sql_server_uses_legacy_compatibility(config: &ConnectionConfig) -> bool {
    config.db_type.as_str() == "sqlserver"
        && config.driver_profile.as_deref() == Some(SQLSERVER_LEGACY_COMPATIBILITY_DRIVER_KEY)
}

/// `setSqlServerLegacyCompatibilityConfig`.
pub fn set_sql_server_legacy_compatibility_config(config: &mut ConnectionConfig, enabled: bool) {
    let (profile, label) = if enabled {
        (SQLSERVER_LEGACY_COMPATIBILITY_DRIVER_KEY, SQLSERVER_LEGACY_COMPATIBILITY_DRIVER_LABEL)
    } else {
        (SQLSERVER_NATIVE_DRIVER_PROFILE, SQLSERVER_NATIVE_DRIVER_LABEL)
    };
    config.driver_profile = Some(profile.into());
    config.driver_label = Some(label.into());
}

/// `migrateSqlServerLegacyCompatibilityConfig`: `sqlserverEncryption=disabled` becomes the legacy profile.
pub fn migrate_sql_server_legacy_compatibility_config(config: &mut ConnectionConfig) {
    let parts = split_sql_server_jdbc_params(config.url_params.as_deref());
    if config.db_type.as_str() != "sqlserver"
        || !parts.iter().any(|(_, part)| is_sql_server_legacy_compatibility_part(part))
    {
        return;
    }
    let kept: String = parts
        .iter()
        .filter(|(_, part)| !js::trim(part).is_empty() && !is_sql_server_legacy_compatibility_part(part))
        .enumerate()
        .map(|(index, (separator, part))| format!("{}{part}", if index == 0 { "" } else { separator }))
        .collect();
    set_sql_server_legacy_compatibility_config(config, true);
    config.url_params = Some(kept);
}

/// `requiresSqlServerLegacyCompatibilityComponent`.
pub fn requires_sql_server_legacy_compatibility_component(config: &ConnectionConfig) -> bool {
    sql_server_uses_legacy_compatibility(config)
}

// ---- sshAuthMethod.ts ----

/// `inferSshAuthMethod` (saved hops without `auth_method`).
pub fn infer_ssh_auth_method(hop: &SshTunnelConfig) -> &'static str {
    if !js::trim(&hop.key_path).is_empty() {
        "key"
    } else if !hop.password.is_empty() {
        "password"
    } else if hop.use_ssh_agent {
        "agent"
    } else {
        "none"
    }
}

/// `applySshAuthMethod`: unknown values mean `"password"`; clears the credentials the method does not use.
pub fn apply_ssh_auth_method(layer: &mut SshTunnelConfig, value: Option<&str>) {
    let method = match value.unwrap_or("password") {
        m @ ("key" | "key+password" | "agent" | "none") => m,
        _ => "password",
    };
    layer.auth_method = method.to_string();
    layer.use_ssh_agent = method == "agent";
    if method != "password" && method != "key+password" {
        layer.password.clear();
    }
    if method != "key" && method != "key+password" {
        layer.key_path.clear();
        layer.key_passphrase.clear();
    }
}

// ---- tunnelProfiles.ts:29-118 ----

/// `createTunnelProfile`: `"proxy"`, `"http_tunnel"`, anything else is SSH.
pub fn create_tunnel_profile(kind: &str) -> TransportLayerConfig {
    let id = uuid::Uuid::new_v4().to_string();
    match kind {
        "proxy" => TransportLayerConfig::Proxy(ProxyTunnelConfig {
            id,
            name: String::new(),
            enabled: true,
            proxy_type: ProxyType::Socks5,
            host: String::new(),
            port: 1080,
            username: String::new(),
            password: String::new(),
            test_target: None,
            profile_id: String::new(),
        }),
        "http_tunnel" => TransportLayerConfig::HttpTunnel(HttpTunnelConfig {
            id,
            name: String::new(),
            enabled: true,
            url: String::new(),
            token: String::new(),
            connect_timeout_secs: 10,
            profile_id: String::new(),
        }),
        _ => TransportLayerConfig::Ssh(SshTunnelConfig {
            id,
            name: String::new(),
            enabled: true,
            host: String::new(),
            port: 22,
            user: "root".into(),
            password: String::new(),
            key_path: String::new(),
            key_passphrase: String::new(),
            connect_timeout_secs: 5,
            expose_lan: false,
            use_ssh_agent: false,
            ssh_agent_sock_path: String::new(),
            auth_method: "password".into(),
            allow_exec_channel_proxy: false,
            profile_id: String::new(),
        }),
    }
}

fn kind(layer: &TransportLayerConfig) -> &'static str {
    match layer {
        TransportLayerConfig::Ssh(_) => "ssh",
        TransportLayerConfig::Proxy(_) => "proxy",
        TransportLayerConfig::HttpTunnel(_) => "http_tunnel",
    }
}

/// `tunnelProfileSummary`: `user@host:port`, `socks5://host:port` or the tunnel URL.
pub fn tunnel_profile_summary(profile: &TransportLayerConfig) -> String {
    match profile {
        TransportLayerConfig::Ssh(ssh) if !ssh.host.is_empty() => {
            let user = if ssh.user.is_empty() { String::new() } else { format!("{}@", ssh.user) };
            format!("{user}{}:{}", ssh.host, if ssh.port == 0 { 22 } else { ssh.port })
        }
        TransportLayerConfig::Proxy(proxy) if !proxy.host.is_empty() => {
            let scheme = match proxy.proxy_type {
                ProxyType::Socks5 => "socks5",
                ProxyType::Http => "http",
            };
            format!("{scheme}://{}:{}", proxy.host, if proxy.port == 0 { 1080 } else { proxy.port })
        }
        TransportLayerConfig::HttpTunnel(http) => http.url.clone(),
        _ => String::new(),
    }
}

/// `layerReferencesProfile`.
pub fn layer_references_profile(layer: &TransportLayerConfig) -> bool {
    !layer.profile_id().is_empty()
}

fn set_identity(
    layer: &mut TransportLayerConfig,
    id: Option<String>,
    enabled: bool,
    name: Option<String>,
    profile_id: String,
) {
    let (layer_id, layer_enabled, layer_name, layer_profile) = match layer {
        TransportLayerConfig::Ssh(l) => (&mut l.id, &mut l.enabled, &mut l.name, &mut l.profile_id),
        TransportLayerConfig::Proxy(l) => (&mut l.id, &mut l.enabled, &mut l.name, &mut l.profile_id),
        TransportLayerConfig::HttpTunnel(l) => (&mut l.id, &mut l.enabled, &mut l.name, &mut l.profile_id),
    };
    if let Some(id) = id {
        *layer_id = id;
    }
    *layer_enabled = enabled;
    if let Some(name) = name {
        *layer_name = name;
    }
    *layer_profile = profile_id;
}

/// `tunnelProfileReferenceLayer`: a stub keeping only identity, enabled state and the reference;
/// `previous` is the replaced layer's `(id, enabled)`.
pub fn tunnel_profile_reference_layer(
    profile: &TransportLayerConfig,
    previous: Option<(&str, bool)>,
) -> TransportLayerConfig {
    let mut stub = create_tunnel_profile(kind(profile));
    let id = previous.map(|(id, _)| id).filter(|id| !id.is_empty()).map(str::to_string);
    let enabled = previous.is_none_or(|(_, enabled)| enabled);
    set_identity(&mut stub, id, enabled, Some(profile.name().to_string()), profile.id().to_string());
    stub
}

/// `detachTunnelProfileLayer`: copies the profile onto the layer (keeping its id and enabled
/// state) and drops the reference; without the profile, only drops the reference.
pub fn detach_tunnel_profile_layer(
    layer: &TransportLayerConfig,
    profile: Option<&TransportLayerConfig>,
) -> TransportLayerConfig {
    let mut detached = profile.unwrap_or(layer).clone();
    set_identity(&mut detached, Some(layer.id().to_string()), layer.enabled(), None, String::new());
    detached
}
