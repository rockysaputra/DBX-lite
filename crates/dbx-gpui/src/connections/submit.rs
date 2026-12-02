//! `connectionConfigForSubmit` (CD:3817-4256) for the Lite types plus `jdbc` / `jdbcx`: turns the
//! dialog form into the config that Test and Save use, or the validation error Vue throws.
//! `formValueForSubmit` CD:3698-3714 and `withSavedDatabaseInfo` CD:4258-4263 live here too.

use std::cell::RefCell;

use dbx_core::models::connection::{ConnectionConfig, DatabaseConnectionInfo, TransportLayerConfig};
use serde_json::json;

use super::form::{
    normalize_redis_key_templates, normalize_transport_layer, split_lines, sql_server_port_explicit_from_config,
    ConnectionForm, GlobalTimeouts, TimeoutInheritance, JDBCX_DEFAULT_URL, JDBCX_DRIVER_PROFILE,
    JDBCX_JDBC_DRIVER_CLASS, REDIS_SCAN_PAGE_SIZE_DEFAULT, REDIS_SCAN_PAGE_SIZE_MAX, REDIS_SCAN_PAGE_SIZE_MIN,
};
use super::js::{self, js_regex, WS};
use super::profiles;
use super::rules;
use super::type_options::{self as opts, search_params};
use super::url::{self, UrlError};
use crate::i18n::Translate;

/// What Test and Save send: the normalised config, plus the timeout inheritance and global
/// drafts the save path persists next to it (GPUI keeps them outside `ConnectionConfig`).
#[derive(Clone, PartialEq)]
pub struct SubmitConfig {
    pub config: ConnectionConfig,
    pub inherit: TimeoutInheritance,
    pub global: GlobalTimeouts,
}

/// Prints the Keychain split's blanked config: dbx-core's own Debug leaves free-text secrets
/// (`url_params`, JDBC properties, URL userinfo) in place.
impl std::fmt::Debug for SubmitConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubmitConfig")
            .field("config", &crate::secrets::split_connection(&self.config).blanked)
            .field("inherit", &self.inherit)
            .field("global", &self.global)
            .finish()
    }
}

impl SubmitConfig {
    /// The copy the store persists: `addConnection` / `updateConnection` blank the password of a
    /// "don't save password" connection (`stores/connectionStore.ts:3240`, `:3425`). That is the
    /// only field they blank; Test and connect keep using `self.config`.
    pub fn for_persist(&self) -> ConnectionConfig {
        let mut config = self.config.clone();
        if !config.save_password {
            config.password.clear();
        }
        config
    }
}

/// A submit failure. `Message` is Vue's `throw new Error(t(key, args))`.
///
/// Transport-layer messages name the layer in `hop`. A layer without a name is named by
/// `t(hopKey, {index})` at render time (`transportLayerDefaultName`, CD:2745), so for those
/// `hop` is empty and the args also carry `hopKey` and `index`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmitError {
    Message {
        key: &'static str,
        args: Vec<(&'static str, String)>,
    },
    /// A typed URL that does not parse (CD:3706).
    Url(UrlError),
    /// A `db_type` (or JDBC profile) the Lite dialog never offers. A programming guard: Edit is
    /// disabled for those connections.
    Unsupported(String),
}

impl SubmitError {
    fn message(key: &'static str) -> SubmitError {
        SubmitError::Message { key, args: Vec::new() }
    }

    /// The text Vue shows. A URL error renders as the toast `ensureConnectionHostResolvedFromUrl`
    /// shows before any submit (`connection.parseConnectionUrlFailed`, CD:3664).
    pub fn render(&self, t: Translate) -> String {
        match self {
            SubmitError::Message { key, args } => {
                let arg = |name: &str| args.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str());
                let hop = match (arg("hop"), arg("hopKey")) {
                    (Some(""), Some(hop_key)) => Some(t(hop_key, &[("index", arg("index").unwrap_or_default())])),
                    (hop, _) => hop.map(str::to_string),
                };
                let mut rendered: Vec<(&str, &str)> =
                    args.iter().filter(|(k, _)| *k != "hop").map(|(k, v)| (*k, v.as_str())).collect();
                if let Some(hop) = &hop {
                    rendered.push(("hop", hop));
                }
                t(key, &rendered)
            }
            SubmitError::Url(error) => t("connection.parseConnectionUrlFailed", &[("message", &error.to_string())]),
            SubmitError::Unsupported(db_type) => db_type.clone(),
        }
    }
}

/// Every i18n key a Task 2 validator can raise through `capture`.
const CAPTURED_KEYS: [&str; 11] = [
    "connection.sqliteTransportSshOnly",
    "connection.httpTunnelInvalidOrder",
    "connection.httpTunnelInvalidUrl",
    "connection.httpTunnelInvalidTimeout",
    "connection.sshHopInvalidHost",
    "connection.sshHopInvalidPort",
    "connection.sshHopInvalidTimeout",
    "connection.victoriametricsInvalidApiPath",
    "connection.victoriametricsInvalidLookback",
    "connection.sshHopDefaultName",
    "connection.httpTunnelDefaultName",
];

fn static_key(key: &str) -> Option<&'static str> {
    CAPTURED_KEYS.iter().copied().find(|k| *k == key)
}

fn static_arg(name: &str) -> Option<&'static str> {
    ["hop", "index"].into_iter().find(|arg| *arg == name)
}

type Call = (String, Vec<(String, String)>);

/// The failing validator call as key and args. `None` when the validator used a key or arg this
/// module does not know (a Task 2 change not mirrored here).
fn captured_message(calls: &[Call]) -> Option<SubmitError> {
    let ((key, args), earlier) = calls.split_last()?;
    let mut out = Vec::new();
    for (k, v) in args {
        out.push((static_arg(k)?, v.clone()));
    }
    if args.iter().any(|(k, v)| k == "hop" && v.is_empty()) {
        if let Some((hop_key, hop_args)) = earlier.iter().rev().find(|(k, _)| k.ends_with("DefaultName")) {
            out.push(("hopKey", static_key(hop_key)?.to_string()));
            for (k, v) in hop_args {
                out.push((static_arg(k)?, v.clone()));
            }
        }
    }
    Some(SubmitError::Message { key: static_key(key)?, args: out })
}

/// Runs a Task 2 validator that renders its error with `t`, and returns the error as key and
/// args instead. Translations render empty, so an unnamed layer shows up as an empty `hop`
/// preceded by its default-name call. An unknown key or arg does not panic: it falls back to
/// `Unsupported` carrying the raw key, like the other programming guard.
fn capture<R>(validate: impl FnOnce(Translate) -> Result<R, String>) -> Result<R, SubmitError> {
    let calls: RefCell<Vec<Call>> = RefCell::new(Vec::new());
    let t = |key: &str, args: &[(&str, &str)]| {
        calls.borrow_mut().push((key.to_string(), args.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()));
        String::new()
    };
    validate(&t).map_err(|rendered| {
        let calls = calls.take();
        captured_message(&calls)
            .unwrap_or_else(|| SubmitError::Unsupported(calls.last().map_or(rendered, |(key, _)| key.clone())))
    })
}

/// The `db_type`s the Lite picker offers, plus `jdbc` (the "JDBC connection" button).
fn is_lite_db_type(db_type: &str) -> bool {
    db_type == "jdbc"
        || profiles::lite_picker_options()
            .iter()
            .any(|option| profiles::profile(option.value).is_some_and(|p| p.db_type == db_type))
}

/// `formValueForSubmit` CD:3698-3714: the form, with a typed but unapplied URL applied to a copy.
pub fn form_value_for_submit(form: &ConnectionForm) -> Result<ConnectionConfig, SubmitError> {
    let mut config = form.config.clone();
    if form.has_pending_url_input() {
        let parsed =
            url::parse_connection_url(js::trim(&form.url_input), Some(&form.picker_value)).map_err(SubmitError::Url)?;
        url::apply_parsed_connection_url(&mut config, &parsed);
    }
    Ok(config)
}

/// `mongoConnectionUsesOidc` (`lib/mongo/mongoConnectionOptions.ts:6-18`).
pub(crate) fn mongo_connection_uses_oidc(url_params: Option<&str>, connection_string: Option<&str>) -> bool {
    let is_oidc = |query: &str| {
        search_params(Some(query))
            .0
            .iter()
            .find(|(k, _)| k.to_lowercase() == "authmechanism")
            .is_some_and(|(_, v)| v.to_uppercase() == "MONGODB-OIDC")
    };
    let input = js::trim(connection_string.unwrap_or_default());
    if !input.is_empty() {
        if !js_regex!(r"(?i)^mongodb(?:\+srv)?://").is_match(input) {
            return false;
        }
        let Some(query_start) = input.find('?') else { return false };
        let rest = &input[query_start + 1..];
        return is_oidc(rest.split('#').next().unwrap_or_default());
    }
    is_oidc(url_params.unwrap_or_default())
}

/// `setMongoUrlParam` (`mongoConnectionOptions.ts:20-29`).
pub(crate) fn set_mongo_url_param(url_params: &str, key: &str, value: &str) -> String {
    let mut params = search_params(Some(url_params));
    let value = js::trim(value);
    if value.is_empty() {
        params.delete(key);
    } else {
        params.set(key, value);
    }
    params.serialize()
}

/// `normalizeMongoTlsFormState` (`mongoConnectionOptions.ts:44-55`): `(url_params, ca_cert_path)`.
fn normalize_mongo_tls_form_state(ssl: bool, url_params: &str, ca_cert_path: &str) -> (String, String) {
    if ssl {
        let ca = js::trim(ca_cert_path).to_string();
        let params =
            if ca.is_empty() { url_params.to_string() } else { set_mongo_url_param(url_params, "tlsCAFile", "") };
        return (params, ca);
    }
    let mut params = url_params.to_string();
    for key in ["tlsAllowInvalidCertificates", "tlsAllowInvalidHostnames", "tlsCAFile"] {
        params = set_mongo_url_param(&params, key, "");
    }
    (params, String::new())
}

/// `isMongoLegacyDriverProfile` (`lib/mongo/mongoCapabilities.ts:7-10`).
pub(crate) fn is_mongo_legacy_driver_profile(profile: Option<&str>) -> bool {
    matches!(
        js::trim(profile.unwrap_or_default()).to_lowercase().as_str(),
        "mongodb-legacy" | "mongodb_legacy" | "legacy"
    )
}

/// `normalizeEndpointLines` CD:4384-4390 (Redis sentinel / cluster node lists).
fn normalize_endpoint_lines(value: &str) -> String {
    value.split(['\n', ',', ';']).map(js::trim).filter(|node| !node.is_empty()).collect::<Vec<_>>().join("\n")
}

/// `firstRedisSentinelEndpoint` / `firstRedisClusterEndpoint` + `parseRedisEndpoint` CD:4392-4429.
/// A port JS keeps but a TCP port cannot hold falls back to the default.
fn first_redis_endpoint(nodes: &str, default_port: u16) -> Option<(String, u16)> {
    let first = nodes.split('\n').find(|line| !line.is_empty())?;
    let endpoint = js::trim(first);
    let endpoint = js_regex!(r"^rediss?://").replace(endpoint, "");
    let endpoint = js_regex!(format!(r"^{}*@", js::DOT)).replace(&endpoint, "");
    let endpoint = js_regex!(format!(r"[/?#]{}*$", js::DOT)).replace(&endpoint, "").into_owned();
    let port = |text: &str| {
        let n = js::number(text);
        if n.is_finite() && n > 0.0 {
            js::port(n).unwrap_or(default_port)
        } else {
            default_port
        }
    };
    if let Some(rest) = endpoint.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let host = rest[..end].to_string();
            let port_text = rest[end + 1..].strip_prefix(':').unwrap_or(&rest[end + 1..]);
            return Some((host, port(port_text)));
        }
    }
    let parts: Vec<&str> = endpoint.split(':').collect();
    if parts.len() == 2 {
        return Some((parts[0].to_string(), port(parts[1])));
    }
    Some((endpoint, default_port))
}

/// CD:3912-3918: drop `INFORMIXSERVER=…` from the URL params when the dedicated field is set.
fn strip_informix_server_param(url_params: &str) -> String {
    let stripped = js_regex!(format!(r"(?i)(?:^|[;]){WS}*INFORMIXSERVER{WS}*=[^;]*")).replace_all(url_params, "");
    let stripped = js_regex!(r"^[;]|[;]$").replace_all(&stripped, "");
    js::trim(&stripped).to_string()
}

/// `withSavedDatabaseInfo` CD:4258-4263.
pub fn with_saved_database_info(config: ConnectionConfig, info: Option<&DatabaseConnectionInfo>) -> ConnectionConfig {
    ConnectionConfig { database_info: info.cloned(), ..config }
}

/// `connectionConfigForSubmit` CD:3817-4256, Lite branches in Vue's order. `random` feeds the
/// generated name (`generateConnectionName`); the app derives it from `uuid::Uuid::new_v4()`.
///
/// The result keeps the password even with "Save password" off: Test (CD:3561) and the
/// post-save connect use it as is. Saving goes through [`SubmitConfig::for_persist`].
pub fn connection_config_for_submit(
    form: &ConnectionForm,
    id: &str,
    random: &mut dyn FnMut() -> u32,
) -> Result<SubmitConfig, SubmitError> {
    let mut config = form_value_for_submit(form)?;
    let db_type = config.db_type.as_str();
    if !is_lite_db_type(db_type) {
        return Err(SubmitError::Unsupported(db_type.to_string()));
    }
    if db_type == "jdbc" {
        let profile = config.driver_profile.as_deref().unwrap_or_default();
        if !matches!(profile, "" | "jdbc" | JDBCX_DRIVER_PROFILE) {
            return Err(SubmitError::Unsupported(profile.to_string()));
        }
    }
    let c = &mut config;
    c.id = id.to_string();
    c.database_info = None;
    // normalizeStoredConnectionDatabase (lib/database/sqliteNamespace.ts:34).
    if db_type == "sqlite" {
        c.database = None;
    }
    c.note = js::trim(&c.note).to_string();
    if js::trim(&c.name).is_empty() {
        c.name = rules::generate_connection_name(form.selected_profile_label(), random);
    }
    if db_type == "dynamodb" {
        c.database = Some(js::trim(c.database.as_deref().unwrap_or_default()).to_string())
            .filter(|d| !d.is_empty())
            .or(Some("us-east-1".into()));
        c.username = js::trim(&c.username).to_string();
        c.password = js::trim(&c.password).to_string();
        c.connection_string =
            c.connection_string.as_deref().map(js::trim).filter(|s| !s.is_empty()).map(str::to_string);
        if c.username.is_empty() || c.password.is_empty() {
            return Err(SubmitError::message("connection.dynamodbCredentialsRequired"));
        }
    }
    if opts::is_spanner_connection(db_type) {
        opts::normalize_spanner_connection(c);
        if !opts::has_spanner_resource_path(c.database.as_deref()) {
            return Err(SubmitError::message("connection.spannerFieldsRequired"));
        }
    }
    // normalizeTransportLayersForSubmit CD:3799-3809.
    c.transport_layers = c.transport_layers.iter().map(normalize_transport_layer).collect();
    capture(|t| rules::validate_transport_layers(c, t))?;
    let oracle_tns = db_type == "oracle" && c.oracle_connection_type.as_deref() == Some("tns");
    if oracle_tns && c.transport_layers.iter().any(TransportLayerConfig::enabled) {
        return Err(SubmitError::message("connection.oracleTnsTransportUnsupported"));
    }
    if oracle_tns {
        let alias = js::trim(c.database.as_deref().unwrap_or_default()).to_string();
        let tns_admin = opts::normalize_oracle_tns_admin_path(&form.oracle_tns_admin);
        if alias.is_empty() {
            return Err(SubmitError::message("connection.oracleTnsAliasRequired"));
        }
        if tns_admin.is_empty() {
            return Err(SubmitError::message("connection.oracleTnsAdminRequired"));
        }
        c.connection_string = Some(opts::build_oracle_tns_connection_string(&alias, &tns_admin));
        c.database = Some(alias);
    } else if db_type == "oracle" && opts::parse_oracle_tns_connection_string(c.connection_string.as_deref()).is_some()
    {
        c.connection_string = None;
    }
    // normalizeConnectionTimeouts: the "Global" card submits the (possibly edited) global draft.
    let connect = if form.inherit.connect { form.global_drafts.connect_secs } else { c.connect_timeout_secs };
    let query = if form.inherit.query { form.global_drafts.query_secs } else { c.query_timeout_secs };
    rules::normalize_connection_timeouts(c, connect, query);
    if !(db_type == "jdbc" && c.driver_profile.as_deref() == Some(JDBCX_DRIVER_PROFILE)) {
        c.agent_java_options.clear();
    }
    if db_type == "informix" && !c.informix_server.is_empty() {
        c.url_params = Some(strip_informix_server_param(c.url_params.as_deref().unwrap_or_default()));
    }
    rules::normalize_connection_scope(c);
    match db_type {
        "cassandra" => {
            let tls = &form.cassandra_tls;
            let has_store = !js::trim(&tls.truststore_path).is_empty()
                || !tls.truststore_password.is_empty()
                || !js::trim(&tls.keystore_path).is_empty()
                || !tls.keystore_password.is_empty();
            if !c.ssl && !has_store {
                c.external_config = None;
            } else {
                if !tls.truststore_password.is_empty() && js::trim(&tls.truststore_path).is_empty() {
                    return Err(SubmitError::message("connection.cassandraTruststorePasswordRequiresPath"));
                }
                if !tls.keystore_password.is_empty() && js::trim(&tls.keystore_path).is_empty() {
                    return Err(SubmitError::message("connection.cassandraKeystorePasswordRequiresPath"));
                }
                c.external_config = opts::build_cassandra_external_config(tls);
            }
        }
        "victoriametrics" => {
            c.external_config = Some(capture(|t| {
                rules::build_victoriametrics_external_config(
                    &form.victoriametrics_api_path,
                    &form.victoriametrics_lookback,
                    t,
                )
            })?);
            c.connection_string = None;
            c.database = Some("metrics".into());
            c.username = js::trim(&c.username).to_string();
        }
        "elasticsearch" => {
            c.external_config = opts::build_elasticsearch_external_config(
                form.es_mode.as_str(),
                &form.es_kibana_base_path,
                &form.es_connectivity_check_path,
                &form.es_index_grouping_pattern,
                form.es_connectivity_check_disabled,
            );
        }
        "sqlserver" => {
            c.external_config = sql_server_port_explicit_from_config(c).then(|| json!({ "portExplicit": true }));
        }
        // isDoltDriverProfile (lib/database/doltProfile.ts:121).
        _ if c.driver_profile.as_deref().is_some_and(|p| p.to_lowercase() == "dolt") => {}
        _ => c.external_config = None,
    }
    if db_type == "mongodb" {
        if form.mongo_use_url {
            c.connection_string = Some(url::normalize_mongo_connection_string(js::trim(
                c.connection_string.as_deref().unwrap_or_default(),
            )));
        } else {
            c.connection_string = None;
        }
        let uses_oidc = if form.mongo_use_url {
            mongo_connection_uses_oidc(None, c.connection_string.as_deref())
        } else {
            mongo_connection_uses_oidc(c.url_params.as_deref(), None)
        };
        let (profile, label) = if uses_oidc {
            c.password.clear();
            ("mongodb", "MongoDB")
        } else if is_mongo_legacy_driver_profile(c.driver_profile.as_deref()) {
            ("mongodb-legacy", "MongoDB (Legacy)")
        } else {
            ("mongodb", "MongoDB")
        };
        c.driver_profile = Some(profile.into());
        c.driver_label = Some(label.into());
        let (url_params, ca_cert_path) =
            normalize_mongo_tls_form_state(c.ssl, c.url_params.as_deref().unwrap_or_default(), &c.ca_cert_path);
        c.url_params = Some(url_params);
        c.ca_cert_path = ca_cert_path;
    }
    if db_type == "oracle" {
        c.sysdba = c.sysdba || super::form::is_oracle_sys_user(c);
        if c.oracle_connection_type.as_deref().is_none_or(str::is_empty) {
            c.oracle_connection_type = Some("service_name".into());
        }
    } else {
        c.sysdba = false;
        c.oracle_connection_type = None;
    }
    if db_type != "redis" {
        c.redis_connection_mode = None;
        c.redis_sentinel_master.clear();
        c.redis_sentinel_nodes.clear();
        c.redis_sentinel_username.clear();
        c.redis_sentinel_password.clear();
        c.redis_sentinel_tls = false;
        c.redis_cluster_nodes.clear();
        c.redis_key_separator = dbx_core::models::connection::default_redis_key_separator();
        c.redis_scan_page_size = None;
        c.redis_database_aliases.clear();
        c.redis_key_templates.clear();
        c.redis_key_grouping = None;
    } else {
        match c.redis_connection_mode.as_deref() {
            Some("sentinel") => {
                c.redis_sentinel_master = js::trim(&c.redis_sentinel_master).to_string();
                c.redis_sentinel_nodes = normalize_endpoint_lines(&c.redis_sentinel_nodes);
                c.redis_sentinel_username = js::trim(&c.redis_sentinel_username).to_string();
                c.redis_cluster_nodes.clear();
                if let Some((host, port)) = first_redis_endpoint(&c.redis_sentinel_nodes, 26379) {
                    c.host = host;
                    c.port = port;
                }
            }
            Some("cluster") => {
                c.redis_sentinel_master.clear();
                c.redis_sentinel_nodes.clear();
                c.redis_sentinel_username.clear();
                c.redis_sentinel_password.clear();
                c.redis_sentinel_tls = false;
                c.redis_cluster_nodes = normalize_endpoint_lines(&c.redis_cluster_nodes);
                if let Some((host, port)) = first_redis_endpoint(&c.redis_cluster_nodes, 6379) {
                    c.host = host;
                    c.port = port;
                }
            }
            _ => {
                c.redis_connection_mode = Some("standalone".into());
                c.redis_sentinel_master.clear();
                c.redis_sentinel_nodes.clear();
                c.redis_sentinel_username.clear();
                c.redis_sentinel_password.clear();
                c.redis_sentinel_tls = false;
                c.redis_cluster_nodes.clear();
            }
        }
        c.redis_key_separator = js::trim(&c.redis_key_separator).to_string();
        c.redis_scan_page_size = Some(match c.redis_scan_page_size {
            Some(size) if (REDIS_SCAN_PAGE_SIZE_MIN..=REDIS_SCAN_PAGE_SIZE_MAX).contains(&size) => size,
            _ => REDIS_SCAN_PAGE_SIZE_DEFAULT,
        });
        c.redis_key_templates = normalize_redis_key_templates(split_lines(&form.redis_key_templates_text));
    }
    // CD:4139-4143: outside etcd / Consul (not Lite) these three are dropped.
    c.etcd_endpoints.clear();
    c.client_cert_path.clear();
    c.client_key_path.clear();
    if matches!(db_type, "mysql" | "clickhouse" | "etcd" | "consul" | "starrocks" | "mongodb" | "victoriametrics") {
        c.ca_cert_path = js::trim(&c.ca_cert_path).to_string();
    } else {
        c.ca_cert_path.clear();
    }
    // jdbcBackedDatabaseTypes (CD:2975): of these, Lite reaches only `jdbc`.
    if db_type == "jdbc" {
        let trimmed = |value: Option<&str>| js::trim(value.unwrap_or_default()).to_string();
        c.host.clear();
        c.port = 0;
        let connection_string = trimmed(c.connection_string.as_deref());
        if c.driver_profile.as_deref() == Some(JDBCX_DRIVER_PROFILE) {
            c.connection_string =
                Some(if connection_string.is_empty() { JDBCX_DEFAULT_URL.into() } else { connection_string });
            let class = trimmed(c.jdbc_driver_class.as_deref());
            c.jdbc_driver_class = Some(if class.is_empty() { JDBCX_JDBC_DRIVER_CLASS.into() } else { class });
        } else {
            c.connection_string = Some(connection_string);
        }
        c.jdbc_driver_class = Some(trimmed(c.jdbc_driver_class.as_deref())).filter(|class| !class.is_empty());
        // parsedJdbcDriverPaths CD:1098-1103.
        c.jdbc_driver_paths = split_lines(&form.jdbc_driver_paths_input)
            .map(js::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect();
    }
    // connectionUsesVisibleSchemaFilter (CD:4247): Oracle-like connection-root schema mode,
    // including a JDBC URL / driver that infers Oracle or Dameng, filters schemas.
    if rules::connection_uses_connection_root_schema_mode(c) || c.visible_databases.as_ref().is_some_and(Vec::is_empty)
    {
        c.visible_databases = None;
    }
    if c.visible_schemas.as_ref().is_some_and(|schemas| schemas.is_empty()) {
        c.visible_schemas = None;
    }
    Ok(SubmitConfig { config, inherit: form.inherit, global: form.global_drafts })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redis_endpoint_parsing_matches_cd_4408() {
        assert_eq!(first_redis_endpoint("redis://u:p@h1:7000/0\nh2", 6379), Some(("h1".into(), 7000)));
        assert_eq!(first_redis_endpoint("[::1]:7001", 6379), Some(("::1".into(), 7001)));
        assert_eq!(first_redis_endpoint("h:abc", 26379), Some(("h".into(), 26379)));
        assert_eq!(first_redis_endpoint("h", 26379), Some(("h".into(), 26379)));
        assert_eq!(first_redis_endpoint("", 6379), None);
        assert_eq!(normalize_endpoint_lines(" a:1 , b:2;\n\nc "), "a:1\nb:2\nc");
    }

    #[test]
    fn informix_server_param_is_stripped() {
        assert_eq!(strip_informix_server_param("INFORMIXSERVER=x;DB_LOCALE=en"), "DB_LOCALE=en");
        assert_eq!(strip_informix_server_param("A=1; informixserver = y"), "A=1");
    }

    #[test]
    fn mongo_oidc_and_tls_state() {
        assert!(mongo_connection_uses_oidc(Some("authmechanism=mongodb-oidc"), None));
        assert!(mongo_connection_uses_oidc(None, Some("mongodb+srv://h/?authMechanism=MONGODB-OIDC#x")));
        assert!(!mongo_connection_uses_oidc(
            Some("authMechanism=MONGODB-OIDC"),
            Some("postgres://h?authMechanism=MONGODB-OIDC")
        ));
        assert_eq!(
            normalize_mongo_tls_form_state(
                false,
                "tlsCAFile=a&retryWrites=false&tlsAllowInvalidCertificates=true",
                "/ca"
            ),
            ("retryWrites=false".into(), String::new())
        );
        assert_eq!(normalize_mongo_tls_form_state(true, "tlsCAFile=a", " /ca "), (String::new(), "/ca".into()));
    }

    #[test]
    fn submit_config_debug_hides_free_text_secrets() {
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": "c", "name": "n", "db_type": "postgres", "host": "h", "port": 5432, "username": "u",
            "password": "pw-s1", "save_password": true, "url_params": "sslmode=require&password=urlp-s2",
            "connection_string": "postgres://u:cs-s3@h/db"
        }))
        .unwrap();
        let submit = SubmitConfig {
            config,
            inherit: TimeoutInheritance { connect: true, query: true },
            global: GlobalTimeouts { connect_secs: 10, query_secs: 30 },
        };
        let debug = format!("{submit:?}");
        for secret in ["pw-s1", "urlp-s2", "cs-s3"] {
            assert!(!debug.contains(secret), "{debug}");
        }
        assert!(debug.contains("sslmode=require"), "{debug}");
    }

    #[test]
    fn every_captured_key_is_static() {
        for key in CAPTURED_KEYS {
            assert_eq!(static_key(key), Some(key));
        }
    }

    #[test]
    fn unknown_validator_output_falls_back_without_panicking() {
        let unknown = capture::<()>(|t| Err(t("connection.somethingNew", &[("hop", "x")])));
        assert_eq!(unknown, Err(SubmitError::Unsupported("connection.somethingNew".into())));
        let unknown_arg = capture::<()>(|t| Err(t("connection.sshHopInvalidHost", &[("layer", "x")])));
        assert_eq!(unknown_arg, Err(SubmitError::Unsupported("connection.sshHopInvalidHost".into())));
        let silent = capture::<()>(|_| Err("raw".into()));
        assert_eq!(silent, Err(SubmitError::Unsupported("raw".into())));
    }
}
