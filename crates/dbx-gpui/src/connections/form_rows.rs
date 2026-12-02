//! Which rows and tabs the connection dialog's config step shows, in order, for a form: the
//! `v-if` structure of `ConnectionDialog.vue` (CD) 5990-8924 and `SpannerConnectionFields.vue`,
//! written as ordered rules. The dialog renders exactly `form_rows(..)` through one
//! `render_row(row_id)` match, so it cannot show a row Vue would hide.
//!
//! `tests/connection_form_fields.rs` checks every Lite variant against
//! `tests/fixtures/connection-form-fields.json`, which scripts/gpui/connection-form-fields.mjs
//! reads from the template. Row ids follow that script: a row's first label (`t()` key,
//! `expr:<source>` or `text:<literal>`), or `hint:<first key>` for a row that starts with an
//! empty `<span/>`.
//!
//! Only the branches Lite types reach are written out (CD's MQ, Nacos, Consul, etcd, ZooKeeper,
//! MQTT, InfluxDB, Turso, D1, H2, OceanBase, GBase, Dameng, GaussDB, Hive and Ignite blocks are
//! not); the dialog never opens a form for another type.

use dbx_core::models::connection::TransportLayerConfig;

use super::form::{ConnectionForm, ElasticsearchMode, SpannerMode};
use super::rules;
use super::type_options::search_params;

/// The config-step tabs (CD:5996-5999), in strip order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfigTab {
    Connection,
    Tls,
    Transport,
    Advanced,
}

/// A row id, e.g. `"connection.host"`, `"hint:connection.localInfilePathHint"`, `"expr:databaseLabel"`.
pub type RowId = &'static str;

/// The selected transport layer, as far as the Tunnel / Proxy rows care (CD:8795-8912): its type,
/// and for SSH its `auth_method`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HopKind {
    SshPassword,
    SshKey,
    SshKeyPassword,
    SshAgent,
    SshNone,
    Proxy,
    HttpTunnel,
}

impl HopKind {
    /// An empty or unknown SSH `auth_method` shows the password row (CD:8841), like "password".
    pub fn of(layer: &TransportLayerConfig) -> HopKind {
        match layer {
            TransportLayerConfig::Ssh(ssh) => match ssh.auth_method.as_str() {
                "key" => HopKind::SshKey,
                "key+password" => HopKind::SshKeyPassword,
                "agent" => HopKind::SshAgent,
                "none" => HopKind::SshNone,
                _ => HopKind::SshPassword,
            },
            TransportLayerConfig::Proxy(_) => HopKind::Proxy,
            TransportLayerConfig::HttpTunnel(_) => HopKind::HttpTunnel,
        }
    }

    fn is_ssh(self) -> bool {
        !matches!(self, HopKind::Proxy | HopKind::HttpTunnel)
    }
}

/// Dialog state outside the form that the template conditions read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowContext {
    /// `editingId` set. No row depends on it: the Group select lives inside the Color row.
    pub editing: bool,
    /// `connectionGroupOptions.length > 0`. No row depends on it (see `editing`).
    pub groups_exist: bool,
    /// A tested or saved `DatabaseConnectionInfo` is showing. The row is listed either way:
    /// `visibleDatabaseInfo` falls back to the configured info, which is never empty (CD:3398-3406).
    pub has_database_info: bool,
    /// `tunnelProfiles.length > 0` (CD:2715-2719; for SQLite, saved SSH profiles only).
    pub tunnel_profiles_exist: bool,
    /// The agent driver `agent_driver_install_key(form)` names is installed (`agentDrivers`, CD:741).
    pub agent_driver_installed: bool,
}

/// `expr:` ids: rows whose label is a template expression.
pub const HOST_ROW: RowId = r#"expr:form.db_type === "elasticsearch" && elasticsearchConnectionMode === "kibana" ? t("connection.elasticsearchKibanaHost") : t("connection.host")"#;
pub const PASSWORD_ROW: RowId =
    r#"expr:form.db_type === "meilisearch" ? t("connection.mqAuthApiKey") : t("connection.password")"#;
pub const DATABASE_ROW: RowId = "expr:databaseLabel";
pub const REDIS_HOST_ROW: RowId = r#"expr:form.redis_connection_mode === "sentinel" ? t("connection.redisFirstSentinel") : form.redis_connection_mode === "cluster" ? t("connection.redisFirstClusterNode") : t("connection.host")"#;

/// The types `isSchemaAware` accepts (`apps/desktop/src/lib/database/databaseFeatureSupport.ts:7-9`
/// over `SCHEMA_AWARE_TYPES`, `lib/database/databaseCapabilitySets.ts:3`: the `schemaAware` trait
/// of `crates/dbx-core/assets/database-drivers.manifest.json`), in manifest order. Not
/// `dbx_core::sql_dialect::is_schema_aware`, which also counts SQLite. The fixture's
/// `capabilitySets.schemaAware` pins this list.
pub const SCHEMA_AWARE_TYPES: &[&str] = &[
    "postgres",
    "duckdb",
    "sqlserver",
    "oracle",
    "redshift",
    "dameng",
    "kingbase",
    "highgo",
    "uxdb",
    "vastbase",
    "databend",
    "gaussdb",
    "kwdb",
    "yashandb",
    "databricks",
    "saphana",
    "teradata",
    "vertica",
    "exasol",
    "opengauss",
    "oceanbase-oracle",
    "gbase",
    "h2",
    "snowflake",
    "trino",
    "prestosql",
    "hive",
    "argo",
    "kyuubi",
    "impala",
    "db2",
    "informix",
    "spanner",
    "ignite",
    "ignite3",
    "oscar",
    "xugu",
    "iotdb",
    "iris",
    "jdbc",
    "spark",
];

/// The types `supportsDriverManagement` accepts (`apps/desktop/src/lib/database/databaseFeatureSupport.ts:221-223`
/// -> `supportsDatabaseFeature`, `lib/database/databaseDriverManifest.ts:148-150`: the manifest's
/// `driverManagement` capability), in manifest order. The fixture's
/// `capabilitySets.driverManagement` pins this list.
pub const DRIVER_MANAGEMENT_TYPES: &[&str] = &[
    "duckdb",
    "oracle",
    "dameng",
    "kingbase",
    "highgo",
    "uxdb",
    "vastbase",
    "goldendb",
    "databend",
    "yashandb",
    "databricks",
    "saphana",
    "teradata",
    "vertica",
    "firebird",
    "exasol",
    "oceanbase-oracle",
    "gbase",
    "access",
    "h2",
    "snowflake",
    "trino",
    "hive",
    "argo",
    "kyuubi",
    "impala",
    "db2",
    "informix",
    "neo4j",
    "cassandra",
    "bigquery",
    "spanner",
    "kylin",
    "ignite",
    "ignite3",
    "sundb",
    "oscar",
    "tdengine",
    "xugu",
    "etcd",
    "zookeeper",
    "mq",
    "iotdb",
    "iris",
    "spark",
];

/// The layer CD shows in the hop form: the selected id, else the first (CD:2707-2710).
fn selected_layer(form: &ConnectionForm) -> Option<&TransportLayerConfig> {
    let layers = &form.config.transport_layers;
    form.selected_transport_layer_id
        .as_deref()
        .and_then(|id| layers.iter().find(|layer| layer.id() == id))
        .or_else(|| layers.first())
}

/// The kind of the layer the hop form shows (`selectedTransportLayer`, CD:2707-2710). The Tunnel /
/// Proxy rows read the kind and the profile link from this one layer.
pub fn selected_hop(form: &ConnectionForm) -> Option<HopKind> {
    selected_layer(form).map(HopKind::of)
}

/// `agentDriverInstallKey` (`lib/connection/agentDriverInstallHint.ts:34-50`): the agent driver
/// the form's type needs, for filling `RowContext::agent_driver_installed`.
pub fn agent_driver_install_key(form: &ConnectionForm) -> Option<String> {
    let db_type = form.config.db_type.as_str();
    let profile = form.config.driver_profile.as_deref().filter(|p| !p.is_empty());
    let key = match db_type {
        "sqlite" => return form.sqlite_uses_ssh().then(|| "sqlite-worker".into()),
        "kyuubi" | "impala" => "hive",
        "oracle" | "h2" | "mongodb" | "dameng" => db_type,
        "gbase" => {
            if profile == Some("gbase8s") {
                "gbase8s"
            } else {
                "gbase8a"
            }
        }
        "mq" => return profile.filter(|p| matches!(*p, "kafka" | "rocketmq" | "rabbitmq")).map(str::to_string),
        _ => profile.filter(|p| *p != db_type).unwrap_or(db_type),
    };
    Some(key.to_string())
}

/// `usesManagedAgentDriver` (`agentDriverInstallHint.ts:52-58`).
fn uses_managed_agent_driver(form: &ConnectionForm) -> bool {
    let db_type = form.config.db_type.as_str();
    if db_type == "sqlite" {
        return form.sqlite_uses_ssh();
    }
    if DRIVER_MANAGEMENT_TYPES.contains(&db_type) {
        return true;
    }
    let profile = form.config.driver_profile.as_deref().unwrap_or_default().trim().to_lowercase();
    db_type == "mongodb" && matches!(profile.as_str(), "mongodb-legacy" | "mongodb_legacy" | "legacy")
}

/// `shouldShowAgentDriverInstallHint` CD:3224-3227 with `showAgentDriverInstallHint`
/// (`agentDriverInstallHint.ts:60-65`).
fn should_show_agent_driver_install_hint(form: &ConnectionForm, ctx: &RowContext) -> bool {
    if form.sqlite_uses_ssh() {
        return false;
    }
    uses_managed_agent_driver(form) && agent_driver_install_key(form).is_some() && !ctx.agent_driver_installed
}

/// The tabs in strip order (CD:5996-5999).
pub fn visible_tabs(form: &ConnectionForm) -> Vec<ConfigTab> {
    let mut tabs = vec![ConfigTab::Connection];
    if rules::supports_tls_toggle(form.config.db_type.as_str()) {
        tabs.push(ConfigTab::Tls);
    }
    if rules::can_use_transport_layers(&form.config) {
        tabs.push(ConfigTab::Transport);
    }
    tabs.push(ConfigTab::Advanced);
    tabs
}

/// The rows of `tab`, top to bottom. A tab `visible_tabs` leaves out has no rows.
pub fn form_rows(form: &ConnectionForm, tab: ConfigTab, ctx: &RowContext) -> Vec<RowId> {
    if !visible_tabs(form).contains(&tab) {
        return Vec::new();
    }
    let mut rows = Rows(Vec::new());
    match tab {
        ConfigTab::Connection => connection_rows(form, ctx, &mut rows),
        ConfigTab::Tls => tls_rows(form, &mut rows),
        ConfigTab::Transport => transport_rows(form, ctx, &mut rows),
        ConfigTab::Advanced => advanced_rows(form, &mut rows),
    }
    rows.0
}

struct Rows(Vec<RowId>);

impl Rows {
    fn add(&mut self, id: RowId) {
        self.0.push(id);
    }

    fn add_if(&mut self, condition: bool, id: RowId) {
        if condition {
            self.0.push(id);
        }
    }
}

/// The Connection tab, CD:6004-7916.
fn connection_rows(form: &ConnectionForm, ctx: &RowContext, rows: &mut Rows) {
    let c = &form.config;
    let db_type = c.db_type.as_str();
    // `databaseConnectionFormKind` is "jdbc" for the jdbc type only (`databaseDriverManifest.ts`).
    let is_jdbc = db_type == "jdbc";
    let is_oracle_tns = db_type == "oracle" && c.oracle_connection_type.as_deref() == Some("tns");

    rows.add_if(!is_jdbc, "connection.connectionUrlOptional"); // CD:6005
    rows.add("connection.name"); // CD:6024
    rows.add("connection.type"); // CD:6029
    rows.add_if(form.is_custom_compatible_profile(), "connection.driverName"); // CD:6059
    rows.add("connection.color"); // CD:6064 (the Group select sits inside this row)

    if is_jdbc {
        // CD:6181-6308 (no JDBC product profile is Lite, so CD:6182-6210 never show).
        rows.add("connection.jdbcUrl");
        rows.add_if(
            c.driver_profile.as_deref() == Some(super::form::JDBCX_DRIVER_PROFILE),
            "connection.jdbcxExtensions",
        );
        rows.add("connection.user");
        rows.add("connection.password");
        rows.add("hint:connection.savePassword");
        rows.add("connection.jdbcDriverPaths");
        rows.add("connection.jdbcDriverClass");
        rows.add("hint:connection.jdbcPluginHint");
    } else if db_type == "sqlite" {
        // `usesLocalFilePathInput`, CD:6309-6433.
        rows.add("connection.filePath");
        let ssh = form.sqlite_uses_ssh();
        rows.add_if(ssh, "connection.sqliteWorkerPlacement"); // CD:6351
        rows.add_if(!ssh, "connection.sqliteCipherKey"); // CD:6379
        rows.add_if(!ssh, "connection.sqliteExtensions"); // CD:6383
    } else if db_type == "redis" {
        // CD:6769-6856.
        rows.add("connection.mode");
        rows.add(REDIS_HOST_ROW);
        match c.redis_connection_mode.as_deref() {
            Some("sentinel") => {
                rows.add("connection.redisSentinelNodes");
                rows.add("connection.redisSentinelMaster");
                rows.add("connection.redisSentinelUser");
                rows.add("connection.redisSentinelPassword");
                rows.add("connection.redisSentinelTls");
            }
            Some("cluster") => rows.add("connection.redisClusterNodes"),
            _ => {}
        }
        rows.add("connection.user");
        rows.add("connection.password");
        rows.add("connection.redisKeySeparator");
        rows.add("connection.redisKeyTemplates");
    } else if db_type == "dynamodb" {
        // CD:7017-7048.
        rows.add("connection.dynamodbEndpoint");
        rows.add("hint:connection.sslEnable");
        rows.add("connection.dynamodbRegion");
        rows.add("connection.dynamodbAccessKeyId");
        rows.add("connection.dynamodbSecretAccessKey");
        rows.add("connection.dynamodbSessionToken");
    } else if db_type == "mongodb" {
        // CD:7049-7175.
        rows.add("connection.driverMode");
        rows.add("connection.mode");
        if form.mongo_use_url {
            rows.add("text:URL");
        } else {
            rows.add("connection.host");
            rows.add("hint:connection.sslEnable");
            rows.add_if(c.ssl, "connection.mongoTlsAllowInvalidCertificates");
            rows.add_if(c.ssl, "connection.mongoRetryWrites");
            rows.add_if(c.ssl, "connection.caCertPath");
            rows.add("connection.user");
            // `mongoAuthMechanism` CD:3478-3479 (`mongoUrlParam(url_params, "authMechanism") || "default"`).
            let oidc = search_params(c.url_params.as_deref()).get("authMechanism") == Some("MONGODB-OIDC");
            rows.add_if(!oidc, "connection.password");
            rows.add("connection.defaultDatabase");
            rows.add("connection.authDatabase");
            rows.add("connection.authMechanism");
            rows.add_if(oidc, "hint:connection.oidcBrowserAuthHint");
            rows.add("connection.urlParams");
        }
    } else if db_type == "victoriametrics" {
        // CD:7270-7307.
        rows.add("connection.host");
        rows.add("hint:connection.sslEnable");
        rows.add("connection.user");
        rows.add("connection.password");
        rows.add("connection.victoriametricsApiPath");
        rows.add("connection.victoriametricsLookback");
    } else {
        generic_rows(form, ctx, is_oracle_tns, rows);
    }

    rows.add("connection.databaseInfo.title"); // CD:7849 (`visibleDatabaseInfo` is never null)
    rows.add("connection.note"); // CD:7887
}

/// The generic host / port / user / password / database form, CD:7411-7848.
fn generic_rows(form: &ConnectionForm, ctx: &RowContext, is_oracle_tns: bool, rows: &mut Rows) {
    let c = &form.config;
    let db_type = c.db_type.as_str();
    let is_es = db_type == "elasticsearch";
    let is_spanner = db_type == "spanner";

    rows.add_if(is_es, "connection.mode"); // CD:7429
    rows.add_if(db_type == "sqlserver", "connection.driverMode"); // CD:7453
    rows.add_if(!is_oracle_tns, HOST_ROW); // CD:7512
    rows.add_if(is_es && form.es_mode == ElasticsearchMode::Kibana, "connection.elasticsearchKibanaBasePath"); // CD:7523
    rows.add_if(is_es, "connection.elasticsearchConnectivityCheckPath"); // CD:7528
    rows.add_if(is_es, "connection.elasticsearchIndexGroupingPattern"); // CD:7533
    rows.add_if(db_type == "informix", "connection.informixServer"); // CD:7556
    rows.add_if(!is_spanner, "connection.user"); // CD:7561
    rows.add_if(!is_spanner, PASSWORD_ROW); // CD:7566
    rows.add_if(!is_spanner, "hint:connection.savePassword"); // CD:7571
    rows.add_if(!is_spanner, DATABASE_ROW); // CD:7584
    if is_spanner {
        rows.add("hint:connection.spannerHostHint"); // CD:7591
                                                     // SpannerConnectionFields.vue:46-82.
        rows.add("connection.mode");
        match form.spanner_mode {
            SpannerMode::Structured => {
                rows.add("connection.spannerProject");
                rows.add("connection.spannerInstance");
                rows.add("connection.spannerDatabase");
            }
            SpannerMode::ResourcePath => rows.add("connection.spannerResourcePathMode"),
        }
        rows.add("hint:connection.spannerCredentialsHint");
    }
    rows.add_if(is_oracle_tns, "text:TNS_ADMIN"); // CD:7598
    rows.add_if(is_oracle_tns, "hint:connection.oracleTnsPathHint"); // CD:7613
    rows.add_if(db_type == "oracle", "connection.mode"); // CD:7688
    rows.add_if(should_show_agent_driver_install_hint(form, ctx), "hint:connection.driverInstallHintPrefix"); // CD:7721
    rows.add_if(db_type == "oracle", "text:SYSDBA"); // CD:7729
    rows.add_if(!matches!(db_type, "manticoresearch" | "hbase"), "connection.urlParams");
    // CD:7737 `supportsGenericUrlParams`
}

/// The TLS/SSL tab, CD:7919-8277.
fn tls_rows(form: &ConnectionForm, rows: &mut Rows) {
    let db_type = form.config.db_type.as_str();
    let mysql_tls = rules::supports_mysql_tls_options(db_type, Some(form.picker_value.as_str())); // CD:3038
    let postgres_tls = rules::uses_native_postgres_tls(db_type); // CD:3104
    rows.add_if(!postgres_tls && !mysql_tls && db_type != "consul", "text:SSL/TLS"); // CD:7921
    if db_type == "cassandra" {
        rows.add("connection.cassandraTruststore"); // CD:7965
        rows.add("connection.cassandraKeystore"); // CD:7989
    }
    rows.add_if(db_type == "redis", "connection.redisTlsInsecure"); // CD:8014
    if mysql_tls {
        // CD:8085-8172; `supportsMysqlCleartextPasswordAuth` (CD:3039) is `mysql_tls` minus StarRocks.
        rows.add_if(db_type == "mysql", "connection.mysqlCleartextPasswordAuth");
        rows.add("connection.mysqlTlsMode");
        rows.add("connection.caCertPath");
        rows.add("connection.mysqlClientCert");
    }
    if postgres_tls {
        // CD:8174-8260.
        rows.add("connection.postgresSslMode");
        rows.add("connection.postgresLegacyTls");
        rows.add("connection.postgresServerCert");
        rows.add("connection.postgresClientCert");
    }
    rows.add_if(matches!(db_type, "clickhouse" | "victoriametrics"), "connection.caCertPath");
    // CD:8262
}

/// The Tunnel / Proxy tab, CD:8676-8924.
fn transport_rows(form: &ConnectionForm, ctx: &RowContext, rows: &mut Rows) {
    rows.add("connection.sshHops"); // CD:8678
    if let Some(layer) = selected_layer(form) {
        // CD:8749-8913: the kind and `selectedLayerProfileId` (CD:2720) come from the same layer.
        let hop = HopKind::of(layer);
        let linked = !layer.profile_id().is_empty();
        let sqlite_ssh_only = form.config.db_type.as_str() == "sqlite"; // CD:3182
        rows.add("connection.sshHopName");
        rows.add_if(ctx.tunnel_profiles_exist || linked, "connection.tunnelProfile"); // CD:8754
        rows.add_if(linked, "hint:connection.tunnelProfileManaged"); // CD:8771
        rows.add_if(!linked && !sqlite_ssh_only, "text:Type"); // CD:8782
        if !linked {
            match hop {
                HopKind::Proxy => {
                    rows.add("connection.proxyType");
                    rows.add("connection.proxyHost");
                    rows.add("connection.proxyUsername");
                    rows.add("connection.proxyPassword");
                }
                HopKind::HttpTunnel => {
                    rows.add("connection.httpTunnelUrl");
                    rows.add("connection.httpTunnelToken");
                    rows.add("connection.httpTunnelConnectTimeout");
                }
                ssh => {
                    rows.add("connection.sshHost");
                    rows.add("connection.sshUser");
                    rows.add("connection.sshAuthMethod");
                    let key = matches!(ssh, HopKind::SshKey | HopKind::SshKeyPassword);
                    rows.add_if(key, "connection.sshKeyPath"); // CD:8823
                    rows.add_if(key, "connection.sshKeyPassphrase"); // CD:8837
                    rows.add_if(
                        matches!(ssh, HopKind::SshPassword | HopKind::SshKeyPassword),
                        "connection.sshPassword",
                    ); // CD:8841
                    rows.add_if(ssh == HopKind::SshNone, "hint:connection.sshAuthMethodNoneHint"); // CD:8845
                    rows.add_if(ssh == HopKind::SshAgent, "connection.sshAgentSockPath"); // CD:8849
                    rows.add("hint:connection.sshExposeLan");
                    rows.add("hint:connection.sshAllowExecChannelProxy");
                    rows.add("connection.sshConnectTimeout");
                }
            }
        }
    }
    // CD:8914 `hasEnabledSshLayer` (CD:2706).
    let has_enabled_ssh =
        form.config.transport_layers.iter().any(|layer| layer.enabled() && HopKind::of(layer).is_ssh());
    rows.add_if(has_enabled_ssh, "hint:connection.sshTunnelTesting");
}

/// The Advanced tab, CD:8279-8674.
fn advanced_rows(form: &ConnectionForm, rows: &mut Rows) {
    let c = &form.config;
    let db_type = c.db_type.as_str();
    rows.add_if(db_type == "elasticsearch", "connection.elasticsearchConnectivityCheckDisabled"); // CD:8281
    rows.add("connection.connectTimeout"); // CD:8516
    rows.add("connection.queryTimeout"); // CD:8561
    rows.add_if(db_type == "mongodb", "connection.idleTimeout"); // CD:8581 (v-show)
    rows.add("connection.keepaliveInterval"); // CD:8585
                                              // CD:8592 `supportsDoltSystemTables` = `isDoltDriverProfile` (`lib/database/doltProfile.ts:121`).
    let dolt = c.driver_profile.as_deref().is_some_and(|p| p.to_lowercase() == "dolt");
    rows.add_if(dolt, "connection.doltShowSystemTables");
    rows.add("connection.readOnly"); // CD:8599
    let schema_aware = SCHEMA_AWARE_TYPES.contains(&db_type);
    rows.add_if(schema_aware, "connection.showSystemSchemas"); // CD:8606
    rows.add_if(schema_aware, "connection.docsNotesPath"); // CD:8615
    rows.add("text:PROD"); // CD:8624
    rows.add_if(db_type == "redis", "settings.redisScanPageSize"); // CD:8657 (v-show)
}
