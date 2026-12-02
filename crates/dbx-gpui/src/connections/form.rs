//! The connection dialog's form state, ported from `components/connection/ConnectionDialog.vue`
//! (CD). `ConnectionForm::config` is the bound `form` ref; every other field is one CD ref with
//! the same meaning. State that Vue keeps inside `form` (Oracle mode, Redis mode, the SQL Server
//! explicit-port flag) is read from `config` through accessors, so it has one source of truth.
//!
//! Mirrors: `defaultForm` CD:347-399, `resetForm` CD:4998-5033, `applyProfile` CD:2328-2480,
//! `onDbTypeChange` CD:2782-2793, edit hydration `watch(props.editConfig)` CD:2499-2675,
//! `applyConnectionUrlToForm` CD:3620-3667, `ensureConnectionHostResolvedFromUrl` CD:3692-3696,
//! the mode handlers named on each setter, and `resetTestState` CD:4465-4476 (`test_run_id`).

use dbx_core::models::connection::{ConnectionConfig, ProxyType, SshTunnelConfig, TransportLayerConfig};
use dbx_core::ssh_config::SshConfigHostEntry;
use serde_json::{json, Map, Value};

use super::js;
use super::profiles::{self, database_type};
use super::rules;
use super::type_options::{
    self as opts, cassandra_tls_config_from_external_config, parse_oracle_tns_connection_string,
    parse_spanner_resource_path, CassandraTlsConfig,
};
use super::url::{self, UrlError};
use crate::i18n::Translate;

/// `REDIS_SCAN_PAGE_SIZE_DEFAULT` / `_MIN` / `_MAX` (`lib/redis/redisKeyPattern.ts:37-39`).
pub const REDIS_SCAN_PAGE_SIZE_DEFAULT: u64 = 1000;
pub const REDIS_SCAN_PAGE_SIZE_MIN: u64 = 200;
pub const REDIS_SCAN_PAGE_SIZE_MAX: u64 = 10_000;
/// `lib/database/jdbcxBuiltinDriver.ts:3-5`.
pub const JDBCX_DRIVER_PROFILE: &str = "jdbcx";
pub const JDBCX_JDBC_DRIVER_CLASS: &str = "io.github.jdbcx.WrappedDriver";
pub const JDBCX_DEFAULT_URL: &str = "jdbcx:";
/// CD:193 `DEFAULT_SSH_USER`.
const DEFAULT_SSH_USER: &str = "root";

/// `settingsStore.editorSettings.globalConnectTimeoutSecs` / `globalQueryTimeoutSecs`, and the
/// dialog's `editGlobalConnectTimeoutSecs` / `editGlobalQueryTimeoutSecs` drafts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobalTimeouts {
    pub connect_secs: u64,
    pub query_secs: u64,
}

/// `connect_timeout_inherit` / `query_timeout_inherit` (the "Global" radio cards). GPUI keeps
/// them outside `ConnectionConfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeoutInheritance {
    pub connect: bool,
    pub query: bool,
}

/// `form.oracle_connection_type` (CD:7688-7719).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OracleMode {
    ServiceName,
    Sid,
    Tns,
}

impl OracleMode {
    pub fn as_str(self) -> &'static str {
        match self {
            OracleMode::ServiceName => "service_name",
            OracleMode::Sid => "sid",
            OracleMode::Tns => "tns",
        }
    }
}

/// `form.redis_connection_mode` (CD:6769-6783).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedisMode {
    Standalone,
    Sentinel,
    Cluster,
}

impl RedisMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RedisMode::Standalone => "standalone",
            RedisMode::Sentinel => "sentinel",
            RedisMode::Cluster => "cluster",
        }
    }
}

/// `elasticsearchConnectionMode` (CD:407).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElasticsearchMode {
    Direct,
    Kibana,
}

impl ElasticsearchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ElasticsearchMode::Direct => "direct",
            ElasticsearchMode::Kibana => "kibana",
        }
    }
}

/// `SpannerConnectionFields.vue` `rawMode` (false = structured, true = resource path).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpannerMode {
    Structured,
    ResourcePath,
}

/// `elasticsearchConnectionPorts` (CD:412-415): the port each mode returns to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElasticsearchPorts {
    pub direct: u16,
    pub kibana: u16,
}

/// The settings values `resetForm` and the edit watch restore drafts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SettingsBaseline {
    global: GlobalTimeouts,
    show_note_in_sidebar: bool,
}

/// The connection dialog form. `Debug` redacts secrets (see the impl below).
#[derive(Clone, PartialEq)]
pub struct ConnectionForm {
    /// The bound `form` (`id` empty while new; the dialog's `editingId` is `config.id`).
    pub config: ConnectionConfig,
    /// `selectedType`: the selected picker / profile key.
    pub picker_value: String,
    pub inherit: TimeoutInheritance,
    /// `editGlobalConnectTimeoutSecs` / `editGlobalQueryTimeoutSecs`.
    pub global_drafts: GlobalTimeouts,
    /// `connectionUrlInput` / `appliedConnectionUrlInput`.
    pub url_input: String,
    pub applied_url_input: String,
    /// `customDriverName` (Custom (MySQL) / Custom (PostgreSQL)).
    pub custom_driver_name: String,
    /// `oracleTnsAdminPath`. The TNS alias itself is `config.database` (CD:3865).
    pub oracle_tns_admin: String,
    /// `mongoUseUrl`.
    pub mongo_use_url: bool,
    /// `jdbcDriverPathsInput` (one path per line).
    pub jdbc_driver_paths_input: String,
    /// `redisKeyTemplatesText`.
    pub redis_key_templates_text: String,
    /// `elasticsearchConnectionMode` and its companion refs (CD:407-415).
    pub es_mode: ElasticsearchMode,
    pub es_kibana_base_path: String,
    pub es_connectivity_check_path: String,
    pub es_connectivity_check_disabled: bool,
    pub es_index_grouping_pattern: String,
    pub es_ports: ElasticsearchPorts,
    /// `cassandraTls` (CD:401).
    pub cassandra_tls: CassandraTlsConfig,
    /// `victoriaMetricsApiPath` / `victoriaMetricsLookback`.
    pub victoriametrics_api_path: String,
    pub victoriametrics_lookback: String,
    pub spanner_mode: SpannerMode,
    /// `connectionNoteVisibilityDraft` (the Notes "Show" switch).
    pub show_note_in_sidebar: bool,
    /// `productionProtectionEnabled`.
    pub production_protection_enabled: bool,
    /// `customColorInput`.
    pub custom_color_input: String,
    /// `selectedTransportLayerId`.
    pub selected_transport_layer_id: Option<String>,
    /// `testRunId`: bumped by every `resetTestState`, so a result from an older run is stale.
    pub test_run_id: u64,
    settings: SettingsBaseline,
    /// The connection identity the visible-object filters were last checked against (the
    /// `previous` snapshot of the CD:5174-5183 watcher).
    visible_filter_baseline: VisibleFilterFingerprint,
}

/// `visibleDatabaseFingerprint` (`lib/connection/connectionVisibleDatabases.ts:49-66`): the
/// fields whose change makes a visible database / schema selection stale.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct VisibleFilterFingerprint {
    db_type: &'static str,
    driver_profile: String,
    host: String,
    port: u16,
    username: String,
    database: String,
    connection_string: String,
    url_params: String,
    redis_connection_mode: String,
    redis_sentinel_master: String,
    redis_sentinel_nodes: String,
    redis_cluster_nodes: String,
    etcd_endpoints: String,
    jdbc_driver_class: String,
}

impl VisibleFilterFingerprint {
    fn of(c: &ConnectionConfig) -> VisibleFilterFingerprint {
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        VisibleFilterFingerprint {
            db_type: c.db_type.as_str(),
            driver_profile: text(&c.driver_profile),
            host: c.host.clone(),
            port: c.port,
            username: c.username.clone(),
            database: text(&c.database),
            connection_string: text(&c.connection_string),
            url_params: text(&c.url_params),
            redis_connection_mode: text(&c.redis_connection_mode),
            redis_sentinel_master: c.redis_sentinel_master.clone(),
            redis_sentinel_nodes: c.redis_sentinel_nodes.clone(),
            redis_cluster_nodes: c.redis_cluster_nodes.clone(),
            etcd_endpoints: c.etcd_endpoints.clone(),
            jdbc_driver_class: text(&c.jdbc_driver_class),
        }
    }
}

/// Secrets never reach logs: `config` uses `ConnectionConfig`'s redacting `Debug`, the typed URLs
/// (which may hold `user:password@`) are shown only as set / empty, and `cassandra_tls` redacts
/// its store passwords.
impl std::fmt::Debug for ConnectionForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = |secret: &str| if secret.is_empty() { "" } else { "[REDACTED]" };
        f.debug_struct("ConnectionForm")
            // dbx-core's own Debug leaves free-text secrets (url_params, host userinfo, JDBC
            // properties) in place; print the Keychain split's blanked copy instead.
            .field("config", &crate::secrets::split_connection(&self.config).blanked)
            .field("picker_value", &self.picker_value)
            .field("inherit", &self.inherit)
            .field("global_drafts", &self.global_drafts)
            .field("url_input", &redacted(&self.url_input))
            .field("applied_url_input", &redacted(&self.applied_url_input))
            .field("custom_driver_name", &self.custom_driver_name)
            .field("oracle_tns_admin", &self.oracle_tns_admin)
            .field("mongo_use_url", &self.mongo_use_url)
            .field("jdbc_driver_paths_input", &self.jdbc_driver_paths_input)
            .field("redis_key_templates_text", &self.redis_key_templates_text)
            .field("es_mode", &self.es_mode)
            .field("es_kibana_base_path", &self.es_kibana_base_path)
            .field("es_connectivity_check_path", &self.es_connectivity_check_path)
            .field("es_connectivity_check_disabled", &self.es_connectivity_check_disabled)
            .field("es_index_grouping_pattern", &self.es_index_grouping_pattern)
            .field("es_ports", &self.es_ports)
            .field("cassandra_tls", &self.cassandra_tls)
            .field("victoriametrics_api_path", &self.victoriametrics_api_path)
            .field("victoriametrics_lookback", &self.victoriametrics_lookback)
            .field("spanner_mode", &self.spanner_mode)
            .field("show_note_in_sidebar", &self.show_note_in_sidebar)
            .field("production_protection_enabled", &self.production_protection_enabled)
            .field("custom_color_input", &self.custom_color_input)
            .field("selected_transport_layer_id", &self.selected_transport_layer_id)
            .field("test_run_id", &self.test_run_id)
            // `visible_filter_baseline` is left out: it copies `connection_string` and
            // `url_params`, which can hold a password.
            .finish_non_exhaustive()
    }
}

/// `defaultForm()` CD:347-399.
fn default_config(global: GlobalTimeouts) -> ConnectionConfig {
    // Two literals: one would exceed `json!`'s macro recursion limit.
    let mut value = json!({
        "id": "",
        "name": "",
        "note": "",
        "db_type": "mysql",
        "driver_profile": "mysql",
        "driver_label": "MySQL",
        "url_params": "",
        "agent_java_options": [],
        "host": "127.0.0.1",
        "port": 3306,
        "username": "root",
        "password": "",
        "database": null,
        "color": "",
        "transport_layers": [],
        "connect_timeout_secs": global.connect_secs,
        "query_timeout_secs": global.query_secs,
        "idle_timeout_secs": 60,
        "keepalive_interval_secs": 30,
        "ssl": false,
        "ca_cert_path": "",
        "client_cert_path": "",
        "client_key_path": "",
        "sysdba": false,
    });
    let rest = json!({
        "oracle_connection_type": "service_name",
        "connection_string": null,
        "jdbc_driver_class": null,
        "jdbc_driver_paths": [],
        "redis_connection_mode": "standalone",
        "redis_sentinel_master": "",
        "redis_sentinel_nodes": "",
        "redis_sentinel_username": "",
        "redis_sentinel_password": "",
        "redis_sentinel_tls": false,
        "redis_cluster_nodes": "",
        "redis_key_separator": ":",
        "redis_scan_page_size": REDIS_SCAN_PAGE_SIZE_DEFAULT,
        "redis_key_templates": [],
        "etcd_endpoints": "",
        "gbase_server": "",
        "informix_server": "",
        "external_config": null,
        "read_only": false,
        "show_system_schemas": false,
        "is_production": false,
        "production_databases": [],
        "save_password": true,
    });
    if let (Some(value), Value::Object(rest)) = (value.as_object_mut(), rest) {
        value.extend(rest);
    }
    serde_json::from_value(value).expect("defaultForm deserializes")
}

/// JS `a || b` for strings.
fn or_str<'a>(value: Option<&'a str>, fallback: &'a str) -> &'a str {
    value.filter(|v| !v.is_empty()).unwrap_or(fallback)
}

/// `normalizeRedisKeyTemplates` (`lib/redis/redisKeyTemplates.ts:6-18`) over lines or a list.
pub(crate) fn normalize_redis_key_templates<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut templates: Vec<String> = Vec::new();
    for raw in lines {
        let template = js::trim(raw);
        if !template.is_empty() && !templates.iter().any(|t| t == template) {
            templates.push(template.to_string());
        }
    }
    templates
}

/// `"text".split(/\r?\n/)`.
pub(crate) fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line))
}

fn new_layer_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// `normalizeTransportLayer` CD:457-536 over GPUI's typed layers: the JS `||` fallbacks for the
/// fields a typed layer can still leave empty or zero.
pub(crate) fn normalize_transport_layer(layer: &TransportLayerConfig) -> TransportLayerConfig {
    let mut layer = layer.clone();
    match &mut layer {
        TransportLayerConfig::Ssh(ssh) => {
            if ssh.id.is_empty() {
                ssh.id = new_layer_id();
            }
            if ssh.port == 0 {
                ssh.port = 22;
            }
            ssh.user = or_str(Some(js::trim(&ssh.user)), DEFAULT_SSH_USER).to_string();
            if ssh.connect_timeout_secs == 0 {
                ssh.connect_timeout_secs = 5;
            }
            if ssh.auth_method.is_empty() {
                ssh.auth_method = opts::infer_ssh_auth_method(ssh).to_string();
            }
        }
        TransportLayerConfig::Proxy(proxy) => {
            if proxy.id.is_empty() {
                proxy.id = new_layer_id();
            }
            if proxy.port == 0 {
                proxy.port = 1080;
            }
        }
        TransportLayerConfig::HttpTunnel(http) => {
            if http.id.is_empty() {
                http.id = new_layer_id();
            }
            if http.connect_timeout_secs == 0 {
                http.connect_timeout_secs = 10;
            }
        }
    }
    layer
}

/// `defaultSshTunnel` CD:437-455.
fn default_ssh_tunnel() -> SshTunnelConfig {
    SshTunnelConfig {
        id: new_layer_id(),
        name: String::new(),
        enabled: true,
        host: String::new(),
        port: 22,
        user: DEFAULT_SSH_USER.to_string(),
        password: String::new(),
        key_path: String::new(),
        key_passphrase: String::new(),
        connect_timeout_secs: 5,
        expose_lan: false,
        use_ssh_agent: false,
        ssh_agent_sock_path: String::new(),
        auth_method: "password".to_string(),
        allow_exec_channel_proxy: false,
        profile_id: String::new(),
    }
}

/// `profileForConfig` CD:1128-1144 (Lite subset: Oracle, a known driver profile, else the type).
pub fn profile_for_config(config: &ConnectionConfig) -> String {
    if config.db_type.as_str() == "oracle" {
        return "oracle".into();
    }
    match config.driver_profile.as_deref().filter(|p| profiles::profile(p).is_some()) {
        Some(profile) => profile.to_string(),
        None => config.db_type.as_str().to_string(),
    }
}

/// `isOracleSysUser` CD:4461-4463.
pub fn is_oracle_sys_user(config: &ConnectionConfig) -> bool {
    config.db_type.as_str() == "oracle" && js::trim(&config.username).to_lowercase() == "sys"
}

fn external_config_record(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// `sqlServerPortExplicitFromConfig` CD:698-702.
pub fn sql_server_port_explicit_from_config(config: &ConnectionConfig) -> bool {
    if config.db_type.as_str() != "sqlserver" {
        return false;
    }
    let external = external_config_record(config.external_config.as_ref());
    external.get("portExplicit") == Some(&Value::Bool(true))
        || external.get("port_explicit") == Some(&Value::Bool(true))
}

/// `setSqlServerPortExplicit` CD:704-714.
fn set_sql_server_port_explicit(config: &mut ConnectionConfig, explicit: bool) {
    if config.db_type.as_str() != "sqlserver" {
        return;
    }
    let mut next = external_config_record(config.external_config.as_ref());
    next.remove("port_explicit");
    if explicit {
        next.insert("portExplicit".into(), Value::Bool(true));
    } else {
        next.remove("portExplicit");
    }
    config.external_config = (!next.is_empty()).then_some(Value::Object(next));
}

impl ConnectionForm {
    fn blank(global: GlobalTimeouts, show_note_in_sidebar: bool) -> ConnectionForm {
        let config = default_config(global);
        let mut form = ConnectionForm {
            config,
            picker_value: "mysql".into(),
            inherit: TimeoutInheritance { connect: true, query: true },
            global_drafts: global,
            url_input: String::new(),
            applied_url_input: String::new(),
            custom_driver_name: String::new(),
            oracle_tns_admin: String::new(),
            mongo_use_url: false,
            jdbc_driver_paths_input: String::new(),
            redis_key_templates_text: String::new(),
            es_mode: ElasticsearchMode::Direct,
            es_kibana_base_path: String::new(),
            es_connectivity_check_path: String::new(),
            es_connectivity_check_disabled: false,
            es_index_grouping_pattern: String::new(),
            es_ports: ElasticsearchPorts { direct: 9200, kibana: 5601 },
            cassandra_tls: CassandraTlsConfig::default(),
            victoriametrics_api_path: String::new(),
            victoriametrics_lookback: String::new(),
            spanner_mode: SpannerMode::Structured,
            show_note_in_sidebar,
            production_protection_enabled: false,
            custom_color_input: String::new(),
            selected_transport_layer_id: None,
            test_run_id: 0,
            settings: SettingsBaseline { global, show_note_in_sidebar },
            visible_filter_baseline: VisibleFilterFingerprint::default(),
        };
        form.visible_filter_baseline = VisibleFilterFingerprint::of(&form.config);
        form.reset_elasticsearch_proxy_fields(None);
        form.reset_victoriametrics_fields("", "");
        form
    }

    /// A new connection (the `editConfig`-less branch of CD:2647-2671): MySQL, both timeout
    /// cards on "Global", drafts and the note switch from settings.
    pub fn new_default(global: GlobalTimeouts, show_note_in_sidebar: bool) -> Self {
        ConnectionForm::blank(global, show_note_in_sidebar)
    }

    /// Edit hydration, CD:2507-2646 (Lite fields). `inherit` is the saved timeout inheritance;
    /// `global` and `show_note_in_sidebar` are the current settings values.
    pub fn from_config(
        config: &ConnectionConfig,
        inherit: TimeoutInheritance,
        global: GlobalTimeouts,
        show_note_in_sidebar: bool,
    ) -> Self {
        let mut form = ConnectionForm::blank(global, show_note_in_sidebar);
        let profile_key = profile_for_config(config);
        let profile = profiles::profile(&profile_key);
        let mut c = config.clone();
        c.db_type = profile.and_then(|p| database_type(p.db_type)).unwrap_or(config.db_type);
        c.driver_profile = Some(or_str(config.driver_profile.as_deref(), &profile_key).to_string());
        c.driver_label = Some(
            or_str(config.driver_label.as_deref(), or_str(profile.map(|p| p.label), config.db_type.as_str()))
                .to_string(),
        );
        c.url_params = Some(config.url_params.clone().unwrap_or_default());
        c.color = Some(config.color.clone().unwrap_or_default());
        c.transport_layers = config.transport_layers.iter().map(normalize_transport_layer).collect();
        c.connect_timeout_secs = if inherit.connect {
            global.connect_secs
        } else if config.connect_timeout_secs == 0 {
            10
        } else {
            config.connect_timeout_secs
        };
        c.query_timeout_secs = if inherit.query { global.query_secs } else { config.query_timeout_secs };
        c.sysdba = config.sysdba || is_oracle_sys_user(config);
        c.oracle_connection_type = Some(or_str(config.oracle_connection_type.as_deref(), "service_name").to_string());
        c.redis_connection_mode = Some(or_str(config.redis_connection_mode.as_deref(), "standalone").to_string());
        c.redis_scan_page_size = Some(config.redis_scan_page_size.unwrap_or(REDIS_SCAN_PAGE_SIZE_DEFAULT));
        c.redis_key_templates = normalize_redis_key_templates(config.redis_key_templates.iter().map(String::as_str));
        // The Vue form object carries none of these (CD:2515-2570), so an edit drops them. The Redis
        // database aliases are kept (owner ruling R12, P5.2): Set Database Alias writes them from the
        // sidebar, and an Edit must not erase them.
        c.default_schema = None;
        c.visible_database_patterns = None;
        c.one_time = false;
        c.database_info = None;
        form.config = c;
        form.inherit = inherit;

        form.redis_key_templates_text = form.config.redis_key_templates.join("\n");
        form.oracle_tns_admin = parse_oracle_tns_connection_string(config.connection_string.as_deref())
            .map(|tns| tns.tns_admin)
            .unwrap_or_default();
        form.production_protection_enabled = config.is_production || !config.production_databases.is_empty();
        let external_for =
            |db_type: &str| config.external_config.as_ref().filter(|_| config.db_type.as_str() == db_type);
        form.cassandra_tls = cassandra_tls_config_from_external_config(external_for("cassandra"));
        if config.db_type.as_str() == "victoriametrics" {
            form.hydrate_victoriametrics_fields(config.external_config.as_ref());
        } else {
            form.reset_victoriametrics_fields("", "");
        }
        form.reset_elasticsearch_proxy_fields(external_for("elasticsearch"));
        form.custom_color_input = config.color.clone().unwrap_or_default();
        form.selected_transport_layer_id = form.config.transport_layers.first().map(|l| l.id().to_string());
        form.picker_value = profile_key;
        form.mongo_use_url = config.connection_string.as_deref().is_some_and(|s| !s.is_empty());
        form.jdbc_driver_paths_input = config.jdbc_driver_paths.join("\n");
        form.custom_driver_name = if form.is_custom_compatible_profile() {
            config.driver_label.clone().unwrap_or_default()
        } else {
            String::new()
        };
        form.spanner_mode = spanner_mode_for(form.config.database.as_deref());
        // The dialog opens on the MySQL default, so loading a SQLite connection fires the
        // `sqliteSshOnlyTransport` watch.
        form.enforce_sqlite_ssh_only();
        // The CD:5174 watcher starts from the hydrated form, so its saved filters are kept.
        form.visible_filter_baseline = VisibleFilterFingerprint::of(&form.config);
        form.reset_test_state();
        form
    }

    /// The `visibleObjectFiltersNeedReset` watcher (CD:5174-5183): when the connection identity
    /// changed since the last check and a visible database / schema filter is set, both filters
    /// are cleared, since they name objects of the old target. Returns true when it cleared them;
    /// the caller then resets its visible-database and visible-schema picker drafts.
    ///
    /// The setters on this type run it themselves. The UI runs it after editing `config`
    /// directly (host, port, user, database, URL params, …), as Vue's watcher would.
    pub fn sync_visible_object_filters(&mut self) -> bool {
        let current = VisibleFilterFingerprint::of(&self.config);
        let stale = current != self.visible_filter_baseline;
        self.visible_filter_baseline = current;
        let has_filter = self.config.visible_databases.is_some()
            || self.config.visible_schemas.as_ref().is_some_and(|schemas| !schemas.is_empty());
        if !(stale && has_filter) {
            return false;
        }
        self.config.visible_databases = None;
        self.config.visible_schemas = None;
        true
    }

    /// The `visibleDatabaseFingerprint` of the form as text: the names a picker loaded belong to the
    /// target this was taken for, and are stale once it changes (`resetVisibleDatabaseDraftState`).
    pub fn visible_names_key(&self) -> String {
        format!("{:?}", VisibleFilterFingerprint::of(&self.config))
    }

    /// `resetTestState` CD:4465: invalidates any test result shown for the old identity.
    pub fn reset_test_state(&mut self) {
        self.test_run_id += 1;
    }

    /// Whether `resetTestState` ran since `previous` was taken (type, mode or URL apply).
    pub fn test_identity_changed(&self, previous: &ConnectionForm) -> bool {
        self.test_run_id != previous.test_run_id
    }

    /// `isCustomCompatibleProfile` CD:2317-2319.
    pub fn is_custom_compatible_profile(&self) -> bool {
        matches!(self.picker_value.as_str(), "custom_mysql" | "custom_postgres")
    }

    /// `selectedProfile().label` CD:1146-1149.
    pub fn selected_profile_label(&self) -> &'static str {
        profiles::profile(&self.picker_value).or_else(|| profiles::profile("mysql")).map_or("MySQL", |p| p.label)
    }

    /// `form.oracle_connection_type` read as a mode (unset = Service Name, as the CD:7694 button shows).
    pub fn oracle_mode(&self) -> OracleMode {
        match self.config.oracle_connection_type.as_deref() {
            Some("sid") => OracleMode::Sid,
            Some("tns") => OracleMode::Tns,
            _ => OracleMode::ServiceName,
        }
    }

    /// `form.redis_connection_mode` read as a mode (anything else submits as standalone, CD:4096).
    pub fn redis_mode(&self) -> RedisMode {
        match self.config.redis_connection_mode.as_deref() {
            Some("sentinel") => RedisMode::Sentinel,
            Some("cluster") => RedisMode::Cluster,
            _ => RedisMode::Standalone,
        }
    }

    /// `sqliteUsesSsh` CD:3183: SQLite over an enabled SSH layer (remote SQLite).
    pub fn sqlite_uses_ssh(&self) -> bool {
        self.config.db_type.as_str() == "sqlite"
            && self.config.transport_layers.iter().any(|l| l.enabled() && matches!(l, TransportLayerConfig::Ssh(_)))
    }

    /// `sqlServerPortExplicitFromConfig(form)` CD:698.
    pub fn sqlserver_port_explicit(&self) -> bool {
        sql_server_port_explicit_from_config(&self.config)
    }

    /// `resetForm({ preservePickerState: true })` CD:4998-5033 (the picker-step refs live in the UI).
    fn reset_form(&mut self) {
        let settings = self.settings;
        self.config = default_config(settings.global);
        self.redis_key_templates_text.clear();
        self.show_note_in_sidebar = settings.show_note_in_sidebar;
        self.global_drafts = settings.global;
        self.inherit = TimeoutInheritance { connect: true, query: true };
        self.selected_transport_layer_id = None;
        self.picker_value = "mysql".into();
        self.custom_driver_name.clear();
        self.mongo_use_url = false;
        self.jdbc_driver_paths_input.clear();
        self.url_input.clear();
        self.applied_url_input.clear();
        self.oracle_tns_admin.clear();
        self.production_protection_enabled = false;
        self.reset_test_state();
    }

    /// `resetElasticsearchProxyFields` CD:416-427.
    fn reset_elasticsearch_proxy_fields(&mut self, external: Option<&Value>) {
        let mode = if opts::elasticsearch_connection_mode_from_config(external) == "kibana" {
            ElasticsearchMode::Kibana
        } else {
            ElasticsearchMode::Direct
        };
        self.es_mode = mode;
        self.es_kibana_base_path = opts::elasticsearch_kibana_base_path_from_config(external);
        self.es_connectivity_check_path = opts::elasticsearch_connectivity_check_path_from_config(external);
        self.es_connectivity_check_disabled = opts::elasticsearch_connectivity_check_disabled_from_config(external);
        self.es_index_grouping_pattern = opts::elasticsearch_index_grouping_pattern_from_config(external);
        let port = self.config.port;
        self.es_ports = ElasticsearchPorts {
            direct: if mode == ElasticsearchMode::Direct { port } else { 9200 },
            kibana: if mode == ElasticsearchMode::Kibana { port } else { 5601 },
        };
    }

    /// `resetVictoriaMetricsFields` CD:1475-1478.
    fn reset_victoriametrics_fields(&mut self, api_path: &str, lookback: &str) {
        self.victoriametrics_api_path = or_str(Some(js::trim(api_path)), "/prometheus").to_string();
        self.victoriametrics_lookback = or_str(Some(js::trim(lookback)), "1h").to_string();
    }

    /// `hydrateVictoriaMetricsFields` CD:1480-1490.
    fn hydrate_victoriametrics_fields(&mut self, value: Option<&Value>) {
        let Some(record) = value.and_then(Value::as_object) else {
            self.reset_victoriametrics_fields("", "");
            return;
        };
        let text = |key: &str| record.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
        let api_path = text("apiPath").or_else(|| text("api_path")).unwrap_or_default().to_string();
        let lookback = text("lookback").unwrap_or_default().to_string();
        self.reset_victoriametrics_fields(&api_path, &lookback);
    }

    /// `applyProfile` CD:2328-2480 for the Lite profiles (and `jdbc` / `jdbcx`).
    fn apply_profile(&mut self, key: &str, preserve_connection_fields: bool) {
        let Some(profile) = profiles::profile(key) else { return };
        let Some(db_type) = database_type(profile.db_type) else { return };
        let previous_db_type = self.config.db_type.as_str();
        let was_spanner = previous_db_type == "spanner";
        let was_elasticsearch = previous_db_type == "elasticsearch";
        let was_cassandra = previous_db_type == "cassandra";
        self.picker_value = key.to_string();
        let c = &mut self.config;
        c.db_type = db_type;
        c.driver_profile = Some(key.to_string());
        let custom = matches!(key, "custom_mysql" | "custom_postgres");
        c.driver_label = Some(if custom {
            or_str(Some(js::trim(&self.custom_driver_name)), profile.label).to_string()
        } else {
            profile.label.to_string()
        });
        if profile.db_type != "sqlserver" {
            c.external_config = None;
        }
        if profile.db_type != "elasticsearch" || !was_elasticsearch {
            self.reset_elasticsearch_proxy_fields(None);
        }
        if profile.db_type != "cassandra" || !was_cassandra {
            self.cassandra_tls = CassandraTlsConfig::default();
        }
        if !preserve_connection_fields {
            self.oracle_tns_admin.clear();
            let c = &mut self.config;
            c.port = profile.port;
            set_sql_server_port_explicit(c, false);
            c.username = profile.user.to_string();
            c.url_params = Some(profile.url_params.unwrap_or_default().to_string());
            c.agent_java_options.clear();
            if let Some(host) = profile.host.filter(|h| !h.is_empty()) {
                c.host = host.to_string();
            }
            match profile.db_type {
                "sqlite" => {
                    c.host.clear();
                    c.database = None;
                }
                "dynamodb" => {
                    c.database = Some("us-east-1".into());
                    c.connection_string = None;
                    c.ssl = true;
                }
                "jdbc" => {
                    c.host.clear();
                    c.connection_string = Some(String::new());
                    c.jdbc_driver_class = Some(String::new());
                    c.jdbc_driver_paths.clear();
                    self.jdbc_driver_paths_input.clear();
                    if key == JDBCX_DRIVER_PROFILE {
                        let c = &mut self.config;
                        c.connection_string = Some(JDBCX_DEFAULT_URL.into());
                        c.jdbc_driver_class = Some(JDBCX_JDBC_DRIVER_CLASS.into());
                    }
                }
                "spanner" => {
                    c.host.clear();
                    c.username.clear();
                    c.password.clear();
                    c.database = None;
                    c.connection_string = None;
                }
                "victoriametrics" => {
                    c.database = Some("metrics".into());
                    c.password.clear();
                    c.connection_string = None;
                    c.url_params = Some(String::new());
                    self.reset_victoriametrics_fields("", "");
                }
                _ => {}
            }
        }
        // SpannerConnectionFields mounts when the type becomes Spanner and derives its mode then.
        if profile.db_type == "spanner" && !was_spanner {
            self.spanner_mode = spanner_mode_for(self.config.database.as_deref());
        }
    }

    /// `onDbTypeChange` CD:2782-2793. `editing = false` resets every field except the picker
    /// state, then applies the profile; `editing = true` keeps the field values and swaps only
    /// the profile metadata (`preserveConnectionFields`).
    pub fn select_profile(&mut self, key: &str, editing: bool) {
        if !editing && key == self.picker_value {
            return;
        }
        if !editing {
            self.reset_form();
        }
        self.custom_driver_name.clear();
        self.apply_profile(key, editing);
        self.enforce_sqlite_ssh_only();
        self.reset_test_state();
        self.sync_visible_object_filters();
    }

    /// The Port input: `v-model.number="form.port"` plus `@input="markSqlServerPortExplicit"`
    /// (CD:7515, CD:716). Elasticsearch keeps no per-keystroke state: a mode switch stores the
    /// current port for the mode it leaves (CD:431).
    pub fn set_port(&mut self, port: u16) {
        self.config.port = port;
        set_sql_server_port_explicit(&mut self.config, true);
        self.sync_visible_object_filters();
    }

    /// The Custom Driver Name input and its watch (CD:3544-3548).
    pub fn set_custom_driver_name(&mut self, name: &str) {
        self.custom_driver_name = name.to_string();
        if self.is_custom_compatible_profile() {
            self.config.driver_label = Some(or_str(Some(js::trim(name)), self.selected_profile_label()).to_string());
        }
    }

    /// The User input and the SYSDBA watch (CD:5170-5172).
    pub fn set_username(&mut self, username: &str) {
        self.config.username = username.to_string();
        if is_oracle_sys_user(&self.config) {
            self.config.sysdba = true;
        }
        self.sync_visible_object_filters();
    }

    /// `switchElasticsearchConnectionMode` CD:429-435: each mode remembers its own port, so
    /// Direct/Kibana swap 9200/5601 until the user types a port, which that mode then keeps.
    pub fn set_elasticsearch_mode(&mut self, mode: ElasticsearchMode) {
        if mode == self.es_mode {
            return;
        }
        let port = self.config.port;
        match self.es_mode {
            ElasticsearchMode::Direct => self.es_ports.direct = port,
            ElasticsearchMode::Kibana => self.es_ports.kibana = port,
        }
        self.config.port = match mode {
            ElasticsearchMode::Direct => self.es_ports.direct,
            ElasticsearchMode::Kibana => self.es_ports.kibana,
        };
        self.es_mode = mode;
        self.reset_test_state();
        self.sync_visible_object_filters();
    }

    /// The Oracle Mode segmented buttons (CD:7696/7705/7714): they only set the field.
    pub fn set_oracle_mode(&mut self, mode: OracleMode) {
        self.config.oracle_connection_type = Some(mode.as_str().into());
    }

    /// The Redis Mode buttons (CD:6773-6781): they only set the field; the node lists are kept.
    pub fn set_redis_mode(&mut self, mode: RedisMode) {
        self.config.redis_connection_mode = Some(mode.as_str().into());
        self.sync_visible_object_filters();
    }

    /// The MongoDB Form / URL buttons (CD:7068-7069).
    pub fn set_mongo_use_url(&mut self, on: bool) {
        self.mongo_use_url = on;
    }

    /// The MongoDB driver Auto / Legacy buttons: `mongoDriverMode` setter CD:3508-3514.
    pub fn set_mongo_driver_mode(&mut self, legacy: bool) {
        let (profile, label) = if legacy { ("mongodb-legacy", "MongoDB (Legacy)") } else { ("mongodb", "MongoDB") };
        self.config.driver_profile = Some(profile.into());
        self.config.driver_label = Some(label.into());
        self.sync_visible_object_filters();
    }

    /// The Spanner Structured / Resource path switch (`SpannerConnectionFields.vue` `setRawMode`):
    /// the resource path in `config.database` is kept either way.
    pub fn set_spanner_mode(&mut self, mode: SpannerMode) {
        self.spanner_mode = mode;
    }

    /// Remote SQLite on or off. Vue has no switch for it: `sqliteUsesSsh` follows the enabled SSH
    /// layers (CD:3183). On enables the SSH layers, adding one as "Add SSH layer" does (CD:5239)
    /// when there is none; off disables them (the layer checkbox). Both reset the test state.
    pub fn set_sqlite_uses_ssh(&mut self, on: bool) {
        if self.config.db_type.as_str() != "sqlite" || self.sqlite_uses_ssh() == on {
            return;
        }
        let mut has_ssh = false;
        for layer in &mut self.config.transport_layers {
            if let TransportLayerConfig::Ssh(ssh) = layer {
                ssh.enabled = on;
                has_ssh = true;
            }
        }
        if on && !has_ssh {
            let layer = default_ssh_tunnel();
            self.selected_transport_layer_id = Some(layer.id.clone());
            self.config.transport_layers.push(TransportLayerConfig::Ssh(layer));
        }
        self.reset_test_state();
    }

    /// The SQL Server driver Auto / Legacy buttons: `setSqlServerDriverMode` CD:1999-2021. The
    /// legacy component install (and its cancel fallback to Auto) is the caller's step.
    pub fn set_sqlserver_driver_mode(&mut self, legacy: bool) {
        if self.config.db_type.as_str() != "sqlserver" {
            return;
        }
        self.reset_test_state();
        opts::set_sql_server_legacy_compatibility_config(&mut self.config, legacy);
        self.sync_visible_object_filters();
    }

    /// `hasPendingConnectionUrlInput` CD:3669-3672.
    pub fn has_pending_url_input(&self) -> bool {
        let url = js::trim(&self.url_input);
        !url.is_empty() && url != self.applied_url_input
    }

    /// The Parse URL button / Enter: `applyConnectionUrlToForm` CD:3620-3667. On failure the form
    /// is unchanged and the caller shows `connection.parseConnectionUrlFailed`. Deep links
    /// (`parseConnectionDeepLink`) are not parsed here.
    pub fn apply_url(&mut self) -> Result<(), UrlError> {
        let input = js::trim(&self.url_input).to_string();
        let parsed = url::parse_connection_url(&input, Some(&self.picker_value))?;
        url::apply_parsed_connection_url(&mut self.config, &parsed);
        if self.config.db_type.as_str() == "victoriametrics" {
            let external = self.config.external_config.clone();
            self.hydrate_victoriametrics_fields(external.as_ref());
        }
        self.oracle_tns_admin = parse_oracle_tns_connection_string(parsed.connection_string.as_deref())
            .map(|tns| tns.tns_admin)
            .unwrap_or_default();
        self.picker_value = parsed.driver_profile.clone();
        self.custom_driver_name =
            if self.is_custom_compatible_profile() { parsed.driver_label.clone() } else { String::new() };
        self.mongo_use_url = parsed.use_mongo_url.unwrap_or(false);
        if js::trim(&self.config.name).is_empty() {
            let database = parsed.database.as_deref().filter(|d| !d.is_empty());
            self.config.name = database.unwrap_or(or_str(Some(&parsed.host), &parsed.driver_label)).to_string();
        }
        self.reset_test_state();
        self.applied_url_input = input;
        self.sync_visible_object_filters();
        Ok(())
    }

    /// `ensureConnectionHostResolvedFromUrl` CD:3692-3696: Test and Save first apply a typed but
    /// unapplied URL.
    pub fn ensure_url_resolved(&mut self) -> Result<(), UrlError> {
        if self.has_pending_url_input() {
            self.apply_url()?;
        }
        Ok(())
    }

    /// CD:3455-3473 `hasRequiredConnectionTarget` (gates Save).
    pub fn has_required_connection_target(&self) -> bool {
        rules::has_required_connection_target(&self.config, self.mongo_use_url, &self.url_input)
    }
}

/// The Tunnel / Proxy tab's layer editing (CD:5212-5325, 2705-2760). Indexes are positions in
/// `config.transport_layers`; Vue addresses layers by id, which the selection still uses.
impl ConnectionForm {
    /// `sqliteSshOnlyTransport` CD:3182: SQLite tunnels through SSH layers only.
    pub fn sqlite_ssh_only_transport(&self) -> bool {
        self.config.db_type.as_str() == "sqlite"
    }

    /// `selectedTransportLayer` CD:2707-2710: the selected id, else the first layer.
    pub fn selected_hop_index(&self) -> Option<usize> {
        let layers = &self.config.transport_layers;
        let selected = self.selected_transport_layer_id.as_deref();
        layers.iter().position(|layer| Some(layer.id()) == selected).or((!layers.is_empty()).then_some(0))
    }

    /// A click on a layer row (`selectedTransportLayerId = hop.id`).
    pub fn select_hop(&mut self, index: usize) {
        if let Some(layer) = self.config.transport_layers.get(index) {
            self.selected_transport_layer_id = Some(layer.id().to_string());
        }
    }

    /// `ensureSelectedTransportLayer` CD:5233-5237.
    fn ensure_selected_hop(&mut self) {
        let layers = &self.config.transport_layers;
        let selected = self.selected_transport_layer_id.as_deref();
        if selected.is_none() || !layers.iter().any(|layer| Some(layer.id()) == selected) {
            self.selected_transport_layer_id = layers.first().map(|layer| layer.id().to_string());
        }
    }

    /// The `sqliteSshOnlyTransport` watch (CD:5218-5225): becoming SQLite drops the proxy and
    /// HTTP layers and selects the first remaining one.
    fn enforce_sqlite_ssh_only(&mut self) {
        if !self.sqlite_ssh_only_transport() {
            return;
        }
        let before = self.config.transport_layers.len();
        self.config.transport_layers.retain(|layer| matches!(layer, TransportLayerConfig::Ssh(_)));
        if self.config.transport_layers.len() != before {
            self.selected_transport_layer_id = self.config.transport_layers.first().map(|l| l.id().to_string());
        }
    }

    /// `addSshTunnel` / `addProxyTunnel` / `addHttpTunnel` CD:5239-5263. SQLite adds SSH only.
    /// An HTTP tunnel goes first (it must be the first hop), the others last.
    pub fn add_hop(&mut self, kind: HopType, t: Translate) {
        if kind != HopType::Ssh && self.sqlite_ssh_only_transport() {
            return;
        }
        let count = (self.config.transport_layers.len() + 1).to_string();
        let mut layer = match kind {
            HopType::Ssh => TransportLayerConfig::Ssh(default_ssh_tunnel()),
            HopType::Proxy => opts::create_tunnel_profile("proxy"),
            HopType::HttpTunnel => opts::create_tunnel_profile("http_tunnel"),
        };
        let name = match kind {
            HopType::Ssh => t("connection.sshHopDefaultName", &[("index", &count)]),
            HopType::Proxy => format!("Proxy {count}"),
            HopType::HttpTunnel => t("connection.httpTunnelDefaultName", &[("index", "1")]),
        };
        set_layer_name(&mut layer, name);
        self.selected_transport_layer_id = Some(layer.id().to_string());
        if kind == HopType::HttpTunnel {
            self.config.transport_layers.insert(0, layer);
        } else {
            self.config.transport_layers.push(layer);
        }
        self.reset_test_state();
    }

    /// `duplicateTransportLayer` CD:5265-5271: a copy with a new id and "{name} copy", appended.
    pub fn duplicate_hop(&mut self, index: usize) {
        let Some(layer) = self.config.transport_layers.get(index) else { return };
        if self.sqlite_ssh_only_transport() && !matches!(layer, TransportLayerConfig::Ssh(_)) {
            return;
        }
        let mut copy = layer.clone();
        let name = if layer.name().is_empty() { String::new() } else { format!("{} copy", layer.name()) };
        set_layer_name(&mut copy, name);
        set_layer_id(&mut copy, new_layer_id());
        let copy = normalize_transport_layer(&copy);
        self.selected_transport_layer_id = Some(copy.id().to_string());
        self.config.transport_layers.push(copy);
        self.reset_test_state();
    }

    /// `removeTransportLayer` CD:5273-5277.
    pub fn delete_hop(&mut self, index: usize) {
        if index >= self.config.transport_layers.len() {
            return;
        }
        self.config.transport_layers.remove(index);
        self.ensure_selected_hop();
        self.reset_test_state();
    }

    /// `moveTransportLayer` CD:5279-5287: swaps with the neighbour `delta` away.
    pub fn move_hop(&mut self, index: usize, delta: isize) {
        let len = self.config.transport_layers.len() as isize;
        let target = index as isize + delta;
        if index as isize >= len || target < 0 || target >= len {
            return;
        }
        self.config.transport_layers.swap(index, target as usize);
        self.reset_test_state();
    }

    /// `dropTransportLayer` CD:5289-5301: the dragged layer moves to the target's position.
    pub fn drop_hop(&mut self, source_id: &str, target_id: &str) {
        if source_id == target_id {
            return;
        }
        let layers = &mut self.config.transport_layers;
        let (Some(source), Some(target)) = (
            layers.iter().position(|layer| layer.id() == source_id),
            layers.iter().position(|layer| layer.id() == target_id),
        ) else {
            return;
        };
        let layer = layers.remove(source);
        layers.insert(target, layer);
        self.reset_test_state();
    }

    /// `changeSelectedTransportLayerType` CD:5303-5311: a default layer of `kind` that keeps the
    /// id and the name.
    pub fn change_hop_type(&mut self, index: usize, kind: HopType) {
        let Some(layer) = self.config.transport_layers.get(index) else { return };
        if HopType::of(layer) == kind || (kind != HopType::Ssh && self.sqlite_ssh_only_transport()) {
            return;
        }
        let mut replacement = match kind {
            HopType::Ssh => TransportLayerConfig::Ssh(default_ssh_tunnel()),
            HopType::Proxy => opts::create_tunnel_profile("proxy"),
            HopType::HttpTunnel => opts::create_tunnel_profile("http_tunnel"),
        };
        set_layer_id(&mut replacement, layer.id().to_string());
        set_layer_name(&mut replacement, layer.name().to_string());
        self.config.transport_layers[index] = replacement;
        self.reset_test_state();
    }

    /// `applyTunnelProfileSelection` CD:2729-2743: `Some(id)` replaces the layer with a stub
    /// referencing that profile, `None` ("Custom") detaches it, copying the profile's settings.
    pub fn link_profile(&mut self, index: usize, profile_id: Option<&str>, profiles: &[TransportLayerConfig]) {
        let Some(layer) = self.config.transport_layers.get(index) else { return };
        let find = |id: &str| profiles.iter().find(|profile| profile.id() == id);
        let replacement = match profile_id.filter(|id| !id.is_empty() && *id != "custom") {
            None => {
                if layer.profile_id().is_empty() {
                    return;
                }
                opts::detach_tunnel_profile_layer(layer, find(layer.profile_id()))
            }
            Some(id) => {
                let Some(profile) = find(id) else { return };
                opts::tunnel_profile_reference_layer(profile, Some((layer.id(), layer.enabled())))
            }
        };
        self.config.transport_layers[index] = replacement;
        self.reset_test_state();
    }

    /// `updateSelectedSshAuthMethod` CD:5320-5325.
    pub fn set_hop_auth_method(&mut self, index: usize, method: &str) {
        if let Some(TransportLayerConfig::Ssh(ssh)) = self.config.transport_layers.get_mut(index) {
            opts::apply_ssh_auth_method(ssh, Some(method));
            self.reset_test_state();
        }
    }

    /// `updateSelectedProxyType` CD:5313-5318: `http`, else SOCKS5.
    pub fn set_hop_proxy_type(&mut self, index: usize, http: bool) {
        if let Some(TransportLayerConfig::Proxy(proxy)) = self.config.transport_layers.get_mut(index) {
            proxy.proxy_type = if http { ProxyType::Http } else { ProxyType::Socks5 };
            self.reset_test_state();
        }
    }

    /// The row checkbox (`v-model="hop.enabled"`); no `resetTestState`.
    pub fn set_hop_enabled(&mut self, index: usize, enabled: bool) {
        if let Some(layer) = self.config.transport_layers.get_mut(index) {
            match layer {
                TransportLayerConfig::Ssh(l) => l.enabled = enabled,
                TransportLayerConfig::Proxy(l) => l.enabled = enabled,
                TransportLayerConfig::HttpTunnel(l) => l.enabled = enabled,
            }
        }
    }

    /// `applySshConfigHostAliasPrefill` (`lib/connection/sshConfigHosts.ts`), the SSH host
    /// input's `@change`: an alias from `~/.ssh/config` fills the user, port and key that are
    /// still at the form defaults.
    pub fn apply_ssh_config_prefill(&mut self, index: usize, hosts: &[SshConfigHostEntry]) {
        if let Some(TransportLayerConfig::Ssh(ssh)) = self.config.transport_layers.get_mut(index) {
            prefill_ssh_from_config_hosts(ssh, hosts);
        }
    }
}

/// `applySshConfigHostAliasPrefill` (`lib/connection/sshConfigHosts.ts`) on one SSH layer or tunnel
/// profile: the alias from `~/.ssh/config` fills the user, port and key still at the form defaults.
pub fn prefill_ssh_from_config_hosts(ssh: &mut SshTunnelConfig, hosts: &[SshConfigHostEntry]) {
    let Some(entry) = hosts.iter().find(|entry| entry.alias == ssh.host) else { return };
    if let Some(user) = entry.user.as_deref().filter(|user| ssh.user == DEFAULT_SSH_USER && !user.is_empty()) {
        ssh.user = user.to_string();
    }
    if let Some(port) = entry.port.filter(|port| ssh.port == 22 && *port != 0) {
        ssh.port = port;
    }
    if let Some(identity) = entry.identity_file.as_deref().filter(|f| ssh.key_path.is_empty() && !f.is_empty()) {
        ssh.key_path = identity.to_string();
        if (ssh.auth_method.is_empty() || ssh.auth_method == "password") && js::trim(&ssh.password).is_empty() {
            ssh.auth_method = "key".into();
        }
    }
}

/// A transport layer's type (`layer.type`): the kinds the tab adds and the Type select.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HopType {
    Ssh,
    Proxy,
    HttpTunnel,
}

impl HopType {
    pub fn of(layer: &TransportLayerConfig) -> HopType {
        match layer {
            TransportLayerConfig::Ssh(_) => HopType::Ssh,
            TransportLayerConfig::Proxy(_) => HopType::Proxy,
            TransportLayerConfig::HttpTunnel(_) => HopType::HttpTunnel,
        }
    }

    /// The Type select values (CD:8787-8789).
    pub fn as_str(self) -> &'static str {
        match self {
            HopType::Ssh => "ssh",
            HopType::Proxy => "proxy",
            HopType::HttpTunnel => "http_tunnel",
        }
    }

    pub fn parse(value: &str) -> Option<HopType> {
        match value {
            "ssh" => Some(HopType::Ssh),
            "proxy" => Some(HopType::Proxy),
            "http_tunnel" => Some(HopType::HttpTunnel),
            _ => None,
        }
    }
}

fn set_layer_name(layer: &mut TransportLayerConfig, name: String) {
    match layer {
        TransportLayerConfig::Ssh(l) => l.name = name,
        TransportLayerConfig::Proxy(l) => l.name = name,
        TransportLayerConfig::HttpTunnel(l) => l.name = name,
    }
}

fn set_layer_id(layer: &mut TransportLayerConfig, id: String) {
    match layer {
        TransportLayerConfig::Ssh(l) => l.id = id,
        TransportLayerConfig::Proxy(l) => l.id = id,
        TransportLayerConfig::HttpTunnel(l) => l.id = id,
    }
}

/// `SpannerConnectionFields.vue:15`: a value that does not parse opens in the raw editor.
fn spanner_mode_for(database: Option<&str>) -> SpannerMode {
    let raw = database.is_some_and(|d| !js::trim(d).is_empty()) && parse_spanner_resource_path(database).is_none();
    if raw {
        SpannerMode::ResourcePath
    } else {
        SpannerMode::Structured
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::models::connection::{ProxyType, TransportLayerConfig};

    use super::{ConnectionForm, GlobalTimeouts, HopType};

    const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };

    /// `t()` with the English templates of the two default-name keys.
    fn t(key: &str, args: &[(&str, &str)]) -> String {
        let index = args.iter().find(|(k, _)| *k == "index").map_or("", |(_, v)| *v);
        match key {
            "connection.sshHopDefaultName" => format!("Layer {index}"),
            "connection.httpTunnelDefaultName" => format!("HTTP Tunnel {index}"),
            other => other.to_string(),
        }
    }

    fn form() -> ConnectionForm {
        ConnectionForm::new_default(GLOBAL, false)
    }

    fn names(form: &ConnectionForm) -> Vec<String> {
        form.config.transport_layers.iter().map(|layer| layer.name().to_string()).collect()
    }

    fn selected_name(form: &ConnectionForm) -> Option<String> {
        form.selected_hop_index().map(|ix| form.config.transport_layers[ix].name().to_string())
    }

    #[test]
    fn add_hop_defaults() {
        let mut form = form();
        // `addSshTunnel` CD:5239: `defaultSshTunnel` (port 22, user root, password auth, timeout 5),
        // named "Layer {n}", appended and selected.
        let run = form.test_run_id;
        form.add_hop(HopType::Ssh, &t);
        assert!(form.test_run_id > run, "resetTestState");
        let TransportLayerConfig::Ssh(ssh) = &form.config.transport_layers[0] else { panic!("ssh") };
        assert_eq!((ssh.port, ssh.connect_timeout_secs, ssh.user.as_str()), (22, 5, "root"));
        assert_eq!((ssh.auth_method.as_str(), ssh.enabled), ("password", true));
        assert_eq!(ssh.name, "Layer 1");
        // `addProxyTunnel` CD:5247: SOCKS5 on 1080, named "Proxy {n}", appended.
        form.add_hop(HopType::Proxy, &t);
        let TransportLayerConfig::Proxy(proxy) = &form.config.transport_layers[1] else { panic!("proxy") };
        assert_eq!((proxy.proxy_type, proxy.port), (ProxyType::Socks5, 1080));
        assert_eq!(proxy.name, "Proxy 2");
        assert_eq!(selected_name(&form).as_deref(), Some("Proxy 2"));
        // `addHttpTunnel` CD:5256: timeout 10, always "HTTP Tunnel 1", prepended.
        form.add_hop(HopType::HttpTunnel, &t);
        let TransportLayerConfig::HttpTunnel(http) = &form.config.transport_layers[0] else { panic!("http") };
        assert_eq!(http.connect_timeout_secs, 10);
        assert_eq!(names(&form), ["HTTP Tunnel 1", "Layer 1", "Proxy 2"]);
        assert_eq!(form.selected_hop_index(), Some(0));
        // Ids are unique.
        let ids: std::collections::HashSet<&str> = form.config.transport_layers.iter().map(|l| l.id()).collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn sqlite_adds_ssh_hops_only() {
        let mut form = form();
        form.select_profile("sqlite", false);
        form.add_hop(HopType::Proxy, &t);
        form.add_hop(HopType::HttpTunnel, &t);
        assert!(form.config.transport_layers.is_empty(), "CD:5248 / 5257 return for SQLite");
        form.add_hop(HopType::Ssh, &t);
        assert_eq!(names(&form), ["Layer 1"]);
    }

    #[test]
    fn move_hop_bounds() {
        let mut form = form();
        for _ in 0..3 {
            form.add_hop(HopType::Ssh, &t);
        }
        // `moveTransportLayer` CD:5279: swaps with the neighbour; out of range does nothing.
        form.move_hop(0, -1);
        form.move_hop(2, 1);
        assert_eq!(names(&form), ["Layer 1", "Layer 2", "Layer 3"]);
        let run = form.test_run_id;
        form.move_hop(0, 1);
        assert_eq!(names(&form), ["Layer 2", "Layer 1", "Layer 3"]);
        assert!(form.test_run_id > run);
        form.move_hop(2, -1);
        assert_eq!(names(&form), ["Layer 2", "Layer 3", "Layer 1"]);
        // The selection follows the layer id (the last added, "Layer 3").
        assert_eq!(selected_name(&form).as_deref(), Some("Layer 3"));
        // `dropTransportLayer` CD:5289: the dragged layer takes the target's index.
        let (first, last) =
            (form.config.transport_layers[0].id().to_string(), form.config.transport_layers[2].id().to_string());
        form.drop_hop(&last, &first);
        assert_eq!(names(&form), ["Layer 1", "Layer 2", "Layer 3"]);
        form.drop_hop(&first, &first);
        assert_eq!(names(&form), ["Layer 1", "Layer 2", "Layer 3"]);
    }

    /// Vue's `ensureSelectedTransportLayer` (CD:5233-5237) selects the first remaining layer,
    /// not the neighbour of the deleted one.
    #[test]
    fn delete_selected_hop_selects_first_layer() {
        let mut form = form();
        for _ in 0..3 {
            form.add_hop(HopType::Ssh, &t);
        }
        assert_eq!(selected_name(&form).as_deref(), Some("Layer 3"));
        form.delete_hop(2);
        assert_eq!(names(&form), ["Layer 1", "Layer 2"]);
        assert_eq!(selected_name(&form).as_deref(), Some("Layer 1"));
        // Deleting another layer keeps the selection.
        form.select_hop(1);
        form.delete_hop(0);
        assert_eq!(selected_name(&form).as_deref(), Some("Layer 2"));
        form.delete_hop(0);
        assert_eq!(form.selected_hop_index(), None);
        assert_eq!(form.selected_transport_layer_id, None);
    }

    #[test]
    fn duplicate_hop_appends_a_copy() {
        let mut form = form();
        form.add_hop(HopType::Ssh, &t);
        if let TransportLayerConfig::Ssh(ssh) = &mut form.config.transport_layers[0] {
            ssh.host = "bastion".into();
            ssh.name = "Jump".into();
        }
        // `duplicateTransportLayer` CD:5265: a new id, "{name} copy", appended and selected.
        form.duplicate_hop(0);
        assert_eq!(names(&form), ["Jump", "Jump copy"]);
        let layers = &form.config.transport_layers;
        assert_ne!(layers[0].id(), layers[1].id());
        let TransportLayerConfig::Ssh(copy) = &layers[1] else { panic!("ssh") };
        assert_eq!(copy.host, "bastion");
        assert_eq!(form.selected_hop_index(), Some(1));
        // An unnamed layer's copy stays unnamed.
        if let TransportLayerConfig::Ssh(ssh) = &mut form.config.transport_layers[0] {
            ssh.name.clear();
        }
        form.duplicate_hop(0);
        assert_eq!(form.config.transport_layers[2].name(), "");
    }

    #[test]
    fn change_hop_type_keeps_id_and_name() {
        let mut form = form();
        form.add_hop(HopType::Ssh, &t);
        let id = form.config.transport_layers[0].id().to_string();
        // `changeSelectedTransportLayerType` CD:5303.
        form.change_hop_type(0, HopType::Proxy);
        let TransportLayerConfig::Proxy(proxy) = &form.config.transport_layers[0] else { panic!("proxy") };
        assert_eq!((proxy.id.as_str(), proxy.name.as_str(), proxy.port), (id.as_str(), "Layer 1", 1080));
        form.set_hop_proxy_type(0, true);
        let TransportLayerConfig::Proxy(proxy) = &form.config.transport_layers[0] else { panic!("proxy") };
        assert_eq!(proxy.proxy_type, ProxyType::Http);
    }

    #[test]
    fn link_profile_replaces_and_detaches() {
        let mut form = form();
        form.add_hop(HopType::Ssh, &t);
        let id = form.config.transport_layers[0].id().to_string();
        let mut profile = super::opts::create_tunnel_profile("ssh");
        if let TransportLayerConfig::Ssh(ssh) = &mut profile {
            ssh.name = "Shared".into();
            ssh.host = "shared.example".into();
        }
        let profiles = vec![profile.clone()];
        // `applyTunnelProfileSelection` CD:2729: a stub that keeps the layer id.
        form.link_profile(0, Some(profile.id()), &profiles);
        let layer = &form.config.transport_layers[0];
        assert_eq!((layer.id(), layer.profile_id(), layer.name()), (id.as_str(), profile.id(), "Shared"));
        // "Custom" detaches: the profile's settings are copied onto the layer.
        form.link_profile(0, None, &profiles);
        let TransportLayerConfig::Ssh(ssh) = &form.config.transport_layers[0] else { panic!("ssh") };
        assert_eq!((ssh.id.as_str(), ssh.profile_id.as_str(), ssh.host.as_str()), (id.as_str(), "", "shared.example"));
        // An unknown profile id changes nothing.
        let run = form.test_run_id;
        form.link_profile(0, Some("missing"), &profiles);
        assert_eq!(form.config.transport_layers[0].profile_id(), "");
        assert_eq!(form.test_run_id, run);
    }

    #[test]
    fn ssh_config_alias_prefills_defaults_only() {
        use dbx_core::ssh_config::SshConfigHostEntry;
        let mut form = form();
        form.add_hop(HopType::Ssh, &t);
        if let TransportLayerConfig::Ssh(ssh) = &mut form.config.transport_layers[0] {
            ssh.host = "prod".into();
        }
        let hosts = vec![SshConfigHostEntry {
            alias: "prod".into(),
            host_name: Some("10.0.0.1".into()),
            port: Some(2222),
            user: Some("deploy".into()),
            identity_file: Some("~/.ssh/prod".into()),
            proxy_jump: None,
        }];
        // `applySshConfigHostAliasPrefill` (`lib/connection/sshConfigHosts.ts`).
        form.apply_ssh_config_prefill(0, &hosts);
        let TransportLayerConfig::Ssh(ssh) = &form.config.transport_layers[0] else { panic!("ssh") };
        assert_eq!((ssh.user.as_str(), ssh.port, ssh.key_path.as_str()), ("deploy", 2222, "~/.ssh/prod"));
        assert_eq!(ssh.auth_method, "key");
    }

    #[test]
    fn switching_to_sqlite_drops_non_ssh_layers() {
        let mut form = form();
        form.add_hop(HopType::Proxy, &t);
        form.add_hop(HopType::Ssh, &t);
        form.select_profile("sqlite", true);
        // The `sqliteSshOnlyTransport` watch (CD:5218-5225).
        assert_eq!(names(&form), ["Layer 2"]);
        assert_eq!(selected_name(&form).as_deref(), Some("Layer 2"));
    }
}
