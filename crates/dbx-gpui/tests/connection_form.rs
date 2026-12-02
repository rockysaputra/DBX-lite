//! The connection dialog form model and submit pipeline against `ConnectionDialog.vue` (CD).

use dbx_core::models::connection::{ConnectionConfig, SshTunnelConfig, TransportLayerConfig};
use dbx_gpui::connections::form::{
    ConnectionForm, ElasticsearchMode, GlobalTimeouts, OracleMode, RedisMode, SpannerMode, TimeoutInheritance,
};
use dbx_gpui::connections::submit::{connection_config_for_submit, SubmitConfig, SubmitError};
use dbx_gpui::connections::{profiles, rules, type_options as opts};
use dbx_gpui::i18n::{I18n, Locale};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/connection-parity.json");
const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };
const OWN: TimeoutInheritance = TimeoutInheritance { connect: false, query: false };

fn new_form() -> ConnectionForm {
    ConnectionForm::new_default(GLOBAL, true)
}

fn new_form_for(key: &str) -> ConnectionForm {
    let mut form = new_form();
    form.select_profile(key, false);
    form
}

fn zeros() -> impl FnMut() -> u32 {
    || 0
}

fn submit(form: &ConnectionForm) -> Result<SubmitConfig, SubmitError> {
    connection_config_for_submit(form, "id-1", &mut zeros())
}

fn submitted(form: &ConnectionForm) -> ConnectionConfig {
    submit(form).expect("submit succeeds").config
}

fn message(form: &ConnectionForm) -> (&'static str, Vec<(&'static str, String)>) {
    match submit(form) {
        Err(SubmitError::Message { key, args }) => (key, args),
        other => panic!("expected a validation message, got {other:?}"),
    }
}

fn english(error: &SubmitError) -> String {
    let i18n = I18n::new(Locale::En);
    error.render(&|key, args| i18n.translate(key, args))
}

fn ssh(name: &str, host: &str, timeout: u64) -> TransportLayerConfig {
    TransportLayerConfig::Ssh(SshTunnelConfig {
        id: format!("ssh-{name}-{host}"),
        name: name.into(),
        enabled: true,
        host: host.into(),
        port: 22,
        user: "root".into(),
        password: String::new(),
        key_path: String::new(),
        key_passphrase: String::new(),
        connect_timeout_secs: timeout,
        expose_lan: false,
        use_ssh_agent: false,
        ssh_agent_sock_path: String::new(),
        auth_method: "password".into(),
        allow_exec_channel_proxy: false,
        profile_id: String::new(),
    })
}

fn layer(value: Value) -> TransportLayerConfig {
    serde_json::from_value(value).expect("layer deserializes")
}

// CD:347-399 `defaultForm`, recorded from Vue in the parity fixture.
#[test]
fn default_form_matches_vue() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut vue = fixture["defaultForm"].clone();
    vue["id"] = json!("");
    let vue: ConnectionConfig = serde_json::from_value(vue).unwrap();

    let form = new_form();
    assert_eq!(form.config, vue);
    assert_eq!(form.config.host, "127.0.0.1");
    assert_eq!((form.config.port, form.config.username.as_str()), (3306, "root"));
    assert!(form.config.save_password);
    assert_eq!(form.picker_value, "mysql");
    assert_eq!(form.inherit, TimeoutInheritance { connect: true, query: true });
    assert_eq!(form.global_drafts, GLOBAL);
    assert!(form.show_note_in_sidebar);

    let custom = ConnectionForm::new_default(GlobalTimeouts { connect_secs: 25, query_secs: 90 }, false);
    assert_eq!((custom.config.connect_timeout_secs, custom.config.query_timeout_secs), (25, 90));
    assert!(!custom.show_note_in_sidebar);
}

// CD:2782-2793 with CD:4998-5033 (`resetForm`) and CD:2347-2353 (profile port, user, URL params).
#[test]
fn new_profile_switch_resets_fields() {
    let mut form = new_form();
    form.config.name = "draft".into();
    form.config.host = "db.internal".into();
    form.config.password = "secret".into();
    form.config.url_params = Some("charset=latin1".into());
    form.url_input = "mysql://x".into();
    form.inherit.connect = false;
    form.global_drafts.connect_secs = 99;
    form.show_note_in_sidebar = false;
    let before = form.clone();

    form.select_profile("postgres", false);

    assert_eq!(form.config.host, "127.0.0.1");
    assert_eq!(form.config.password, "");
    assert_eq!(form.config.name, "");
    assert_eq!((form.config.port, form.config.username.as_str()), (5432, "postgres"));
    assert_eq!(form.config.url_params.as_deref(), Some(""));
    assert_eq!(form.config.db_type.as_str(), "postgres");
    assert_eq!(form.config.driver_profile.as_deref(), Some("postgres"));
    assert_eq!(form.config.driver_label.as_deref(), Some("PostgreSQL"));
    assert_eq!(form.picker_value, "postgres");
    assert_eq!(form.url_input, "");
    assert_eq!(form.inherit, TimeoutInheritance { connect: true, query: true });
    assert_eq!(form.global_drafts, GLOBAL);
    assert!(form.show_note_in_sidebar);
    assert!(form.test_identity_changed(&before));
    // Every field equals a fresh form switched to the same profile.
    assert_eq!(form.config, new_form_for("postgres").config);

    // connectionDialogProfileSwitch.spec.ts: reselecting the current profile keeps the draft.
    form.config.host = "kept".into();
    let before = form.clone();
    form.select_profile("postgres", false);
    assert_eq!(form, before);
}

// CD:2790 `applyProfile(val, !!editingId)`: preserveConnectionFields keeps the values.
#[test]
fn edit_profile_switch_preserves_fields() {
    let saved = saved(
        "mysql",
        json!({ "host": "db.example.com", "port": 3307, "username": "app", "password": "pw",
        "database": "shop" }),
    );
    let mut form = ConnectionForm::from_config(&saved, OWN, GLOBAL, true);
    form.select_profile("postgres", true);

    assert_eq!(form.config.host, "db.example.com");
    assert_eq!(form.config.port, 3307);
    assert_eq!(form.config.username, "app");
    assert_eq!(form.config.password, "pw");
    assert_eq!(form.config.database.as_deref(), Some("shop"));
    assert_eq!(form.config.db_type.as_str(), "postgres");
    assert_eq!(form.config.driver_profile.as_deref(), Some("postgres"));
    assert_eq!(form.config.driver_label.as_deref(), Some("PostgreSQL"));
    assert_eq!(form.config.id, "c1");

    // Reselecting while editing re-applies with preserved fields (spec: "apply:custom_mysql:true").
    let before = form.clone();
    form.select_profile("postgres", true);
    assert_eq!(form.config, before.config);
    assert!(form.test_identity_changed(&before));
}

// CD:7515 `@input="markSqlServerPortExplicit"`, CD:4017-4018.
#[test]
fn sqlserver_explicit_port_is_remembered() {
    let mut form = new_form_for("sqlserver");
    assert!(!form.sqlserver_port_explicit());
    assert_eq!(submitted(&form).external_config, None);

    form.set_port(1444);
    assert!(form.sqlserver_port_explicit());
    let config = submitted(&form);
    assert_eq!(config.port, 1444);
    assert_eq!(config.external_config, Some(json!({ "portExplicit": true })));

    // A new profile switch forgets it (CD:2350); other types never record it (CD:705).
    form.select_profile("mysql", false);
    form.select_profile("sqlserver", false);
    assert_eq!(submitted(&form).external_config, None);
    let mut mysql = new_form();
    mysql.set_port(3307);
    assert_eq!(submitted(&mysql).external_config, None);
}

// CD:429-435 `switchElasticsearchConnectionMode`. Vue keeps one port per mode: the switch stores
// the current port for the mode it leaves and loads the other mode's port. A typed 9300 is kept
// by Direct and comes back when the user returns to Direct; Kibana still opens on 5601.
#[test]
fn elasticsearch_mode_swaps_untouched_port_only() {
    let mut form = new_form_for("elasticsearch");
    assert_eq!(form.config.port, 9200);
    let before = form.clone();
    form.set_elasticsearch_mode(ElasticsearchMode::Kibana);
    assert_eq!(form.config.port, 5601);
    assert!(form.test_identity_changed(&before));
    form.set_elasticsearch_mode(ElasticsearchMode::Direct);
    assert_eq!(form.config.port, 9200);

    form.set_port(9300);
    form.set_elasticsearch_mode(ElasticsearchMode::Kibana);
    assert_eq!(form.config.port, 5601);
    form.set_elasticsearch_mode(ElasticsearchMode::Direct);
    assert_eq!(form.config.port, 9300);

    // A saved Kibana connection on 8080 keeps 8080 for Kibana (CD:423-426).
    let saved = saved("elasticsearch", json!({ "port": 8080, "external_config": { "mode": "kibana" } }));
    let mut form = ConnectionForm::from_config(&saved, OWN, GLOBAL, true);
    assert_eq!(form.es_mode, ElasticsearchMode::Kibana);
    form.set_elasticsearch_mode(ElasticsearchMode::Direct);
    assert_eq!(form.config.port, 9200);
    form.set_elasticsearch_mode(ElasticsearchMode::Kibana);
    assert_eq!(form.config.port, 8080);
    assert_eq!(submitted(&form).external_config, Some(json!({ "mode": "kibana" })));
}

// CD:3620-3667 `applyConnectionUrlToForm`.
#[test]
fn apply_url_fills_form_and_switches_profile() {
    let mut form = new_form();
    form.url_input = "postgresql://u:p%40ss@db:6543/app?sslmode=require".into();
    let before = form.clone();
    form.apply_url().unwrap();

    assert_eq!(form.config.db_type.as_str(), "postgres");
    assert_eq!(form.picker_value, "postgres");
    assert_eq!(form.config.host, "db");
    assert_eq!(form.config.port, 6543);
    assert_eq!(form.config.username, "u");
    assert_eq!(form.config.password, "p@ss");
    assert_eq!(form.config.database.as_deref(), Some("app"));
    assert_eq!(form.config.url_params.as_deref(), Some("sslmode=require"));
    assert_eq!(form.config.name, "app", "CD:3658 names an unnamed connection after the database");
    assert_eq!(form.applied_url_input, form.url_input);
    assert!(!form.has_pending_url_input());
    assert!(form.test_identity_changed(&before));

    let mut bad = new_form();
    bad.url_input = "snowflake://x".into();
    let unchanged = bad.clone();
    assert!(bad.apply_url().is_err());
    assert_eq!(bad, unchanged);
}

// CD:3698-3714 `formValueForSubmit` and CD:3692 `ensureConnectionHostResolvedFromUrl`.
#[test]
fn pending_url_is_parsed_on_submit() {
    let mut form = new_form();
    form.config.name = "n".into();
    form.url_input = " mysql://admin:pw@db.example.com:3307/shop ".into();
    assert!(form.has_pending_url_input());
    let before = form.clone();

    let config = submitted(&form);
    assert_eq!(config.host, "db.example.com");
    assert_eq!(config.port, 3307);
    assert_eq!(config.username, "admin");
    assert_eq!(config.password, "pw");
    assert_eq!(config.database.as_deref(), Some("shop"));
    assert_eq!(form, before, "submit does not mutate the form");

    form.ensure_url_resolved().unwrap();
    assert_eq!(form.config.host, "db.example.com");
    assert!(!form.has_pending_url_input());

    let mut bad = new_form();
    bad.url_input = "snowflake://x".into();
    let error = submit(&bad).unwrap_err();
    assert!(matches!(error, SubmitError::Url(_)));
    assert_eq!(english(&error), "Failed to parse connection URL: Unsupported connection URL scheme: snowflake");
}

// CD:3825-3827 / CD:3793 `generateConnectionName`.
#[test]
fn empty_name_is_generated() {
    let mut form = new_form();
    form.config.name = "   ".into();
    let mut seed = [10u32, 35, 0, 7].into_iter();
    let config = connection_config_for_submit(&form, "id", &mut || seed.next().unwrap()).unwrap().config;
    assert_eq!(config.name, "MySQL_az07");

    form.select_profile("custom_postgres", false);
    let name = submitted(&form).name;
    assert_eq!(name, format!("{}_0000", profiles::profile("custom_postgres").unwrap().label));

    form.config.name = "Named".into();
    assert_eq!(submitted(&form).name, "Named");
}

// r2 §3, each Lite message thrown by CD:3817-4256 and `validateTransportLayers` CD:5327-5365.
#[test]
fn submit_validation_messages() {
    let none: Vec<(&str, String)> = Vec::new();

    let mut dynamo = new_form_for("dynamodb");
    dynamo.config.username = "AKIA".into();
    assert_eq!(message(&dynamo), ("connection.dynamodbCredentialsRequired", none.clone()));

    let mut spanner = new_form_for("spanner");
    spanner.config.database = Some("projects/p/instances/i".into());
    assert_eq!(message(&spanner), ("connection.spannerFieldsRequired", none.clone()));

    let mut oracle = new_form_for("oracle");
    oracle.set_oracle_mode(OracleMode::Tns);
    oracle.config.database = Some("  ".into());
    assert_eq!(message(&oracle), ("connection.oracleTnsAliasRequired", none.clone()));
    oracle.config.database = Some("ORCL_ALIAS".into());
    assert_eq!(message(&oracle), ("connection.oracleTnsAdminRequired", none.clone()));
    oracle.oracle_tns_admin = "/opt/oracle/network/admin".into();
    oracle.config.transport_layers = vec![ssh("Jump", "bastion", 5)];
    assert_eq!(message(&oracle), ("connection.oracleTnsTransportUnsupported", none.clone()));

    let mut cassandra = new_form_for("cassandra");
    cassandra.cassandra_tls.truststore_password = "secret".into();
    assert_eq!(message(&cassandra), ("connection.cassandraTruststorePasswordRequiresPath", none.clone()));
    cassandra.cassandra_tls.truststore_path = "/certs/trust.jks".into();
    cassandra.cassandra_tls.keystore_password = "secret".into();
    assert_eq!(message(&cassandra), ("connection.cassandraKeystorePasswordRequiresPath", none.clone()));

    let mut vm = new_form_for("victoriametrics");
    vm.victoriametrics_api_path = "prometheus".into();
    assert_eq!(message(&vm), ("connection.victoriametricsInvalidApiPath", none.clone()));
    vm.victoriametrics_api_path = "/prometheus/".into();
    vm.victoriametrics_lookback = "0h".into();
    assert_eq!(message(&vm), ("connection.victoriametricsInvalidLookback", none.clone()));

    let mut sqlite = new_form_for("sqlite");
    sqlite.config.host = "/tmp/a.db".into();
    sqlite.config.transport_layers =
        vec![layer(json!({ "type": "proxy", "id": "p1", "name": "", "host": "proxy", "port": 1080 }))];
    assert_eq!(message(&sqlite), ("connection.sqliteTransportSshOnly", none.clone()));

    // Transport-layer messages name the layer; an unnamed one is named at render time.
    let mut form = new_form();
    let http = |name: &str, url: &str, timeout: u64| {
        layer(json!({ "type": "http_tunnel", "id": format!("h-{name}"), "name": name, "url": url,
            "connect_timeout_secs": timeout }))
    };
    form.config.transport_layers = vec![ssh("Jump", "bastion", 5), http("Edge", "https://t/x.php", 10)];
    assert_eq!(message(&form), ("connection.httpTunnelInvalidOrder", vec![("hop", "Edge".to_string())]));

    form.config.transport_layers = vec![http("", " ", 10)];
    let (key, args) = message(&form);
    assert_eq!(key, "connection.httpTunnelInvalidUrl");
    assert_eq!(
        args,
        vec![("hop", String::new()), ("hopKey", "connection.httpTunnelDefaultName".into()), ("index", "1".into())]
    );
    assert_eq!(english(&submit(&form).unwrap_err()), "HTTP Tunnel 1: tunnel script URL is required");

    form.config.transport_layers = vec![http("Edge", "https://t/x.php", 301)];
    assert_eq!(message(&form), ("connection.httpTunnelInvalidTimeout", vec![("hop", "Edge".to_string())]));

    form.config.transport_layers = vec![ssh("Jump", " ", 5)];
    assert_eq!(message(&form), ("connection.sshHopInvalidHost", vec![("hop", "Jump".to_string())]));

    form.config.transport_layers = vec![ssh("Jump", "bastion", 5), ssh("", "inner", 301)];
    let error = submit(&form).unwrap_err();
    assert_eq!(
        error,
        SubmitError::Message {
            key: "connection.sshHopInvalidTimeout",
            args: vec![
                ("hop", String::new()),
                ("hopKey", "connection.sshHopDefaultName".into()),
                ("index", "2".into())
            ],
        }
    );
    assert_eq!(english(&error), "Layer 2: SSH timeout must be between 1 and 300 seconds");

    // A proxy layer is named "Proxy {n}" without i18n (CD:2746).
    form.config.transport_layers =
        vec![layer(json!({ "type": "proxy", "id": "p1", "name": "", "host": "", "port": 1080 }))];
    assert_eq!(message(&form), ("connection.sshHopInvalidHost", vec![("hop", "Proxy 1".to_string())]));
    // `sshHopInvalidPort` needs a port below 1: a `u16` port of 0 is normalised to 22 / 1080 first
    // (CD:463, CD:509), as Vue does for 0 and NaN.

    // A non-Lite type is a programming guard, not a user message.
    let duckdb = saved("duckdb", json!({}));
    let form = ConnectionForm::from_config(&duckdb, OWN, GLOBAL, true);
    assert_eq!(submit(&form).unwrap_err(), SubmitError::Unsupported("duckdb".into()));
}

// `normalizeConnectionTimeouts` (connectionSubmitNormalization.ts:5-13) after the form resolves
// Global vs Connection, and `normalizeConnectionScope` (:15-28).
#[test]
fn submit_normalizes_timeouts_and_scope() {
    let mut form = new_form();
    form.config.connect_timeout_secs = 42;
    form.global_drafts = GlobalTimeouts { connect_secs: 400, query_secs: 120 };
    let result = submit(&form).unwrap();
    assert_eq!((result.config.connect_timeout_secs, result.config.query_timeout_secs), (300, 120));
    assert_eq!(result.inherit, TimeoutInheritance { connect: true, query: true });
    assert_eq!(result.global, GlobalTimeouts { connect_secs: 400, query_secs: 120 });

    form.inherit = OWN;
    form.config.connect_timeout_secs = 0;
    form.config.query_timeout_secs = 5000;
    let config = submitted(&form);
    assert_eq!((config.connect_timeout_secs, config.query_timeout_secs), (1, 3600));
    form.config.connect_timeout_secs = 45;
    form.config.query_timeout_secs = 0;
    let config = submitted(&form);
    assert_eq!((config.connect_timeout_secs, config.query_timeout_secs), (45, 0));

    form.config.production_databases = vec![" a ".into(), "a".into(), "".into(), "b".into()];
    assert_eq!(submitted(&form).production_databases, vec!["a".to_string(), "b".to_string()]);
    // A single-database type (driver manifest `singleDatabase`) marks the whole connection.
    let mut firebird = new_form_for("firebird");
    firebird.config.production_databases = vec!["main".into()];
    let config = submitted(&firebird);
    assert!(config.is_production);
    assert!(config.production_databases.is_empty());
}

// Test (CD:3561) and connect use the submit output with its password; the Vue store blanks only
// the persisted copy of a "don't save" connection (connectionStore.ts:3240 / :3425).
#[test]
fn save_password_off_submits_blank_password() {
    let mut form = new_form();
    form.config.password = "typed".into();
    form.config.save_password = false;
    let result = submit(&form).unwrap();
    assert_eq!(result.config.password, "typed");
    let persisted = result.for_persist();
    assert_eq!(persisted.password, "");
    assert!(!persisted.save_password);
    assert_eq!(ConnectionConfig { password: "typed".into(), ..persisted }, result.config, "only the password differs");

    form.config.save_password = true;
    assert_eq!(submit(&form).unwrap().for_persist().password, "typed");

    // The submit output carries the password the form does not: a pending URL's (CD:3706) and the
    // trimmed DynamoDB secret (CD:3837).
    let mut pending = new_form();
    pending.config.save_password = false;
    pending.url_input = "mysql://admin:fromurl@db/shop".into();
    let result = submit(&pending).unwrap();
    assert_eq!(result.config.password, "fromurl");
    assert_eq!(result.for_persist().password, "");
    let mut dynamo = new_form_for("dynamodb");
    dynamo.config.save_password = false;
    dynamo.config.username = "AKIA".into();
    dynamo.config.password = " secret ".into();
    assert_eq!(submit(&dynamo).unwrap().config.password, "secret");
}

/// A saved config in the shape Vue submits it (CD:3817-4256), built on the profile `key`.
fn saved(key: &str, fields: Value) -> ConnectionConfig {
    let (db_type, label) = match profiles::profile(key) {
        Some(profile) => (profile.db_type, profile.label),
        None => (key, key),
    };
    let mut value = json!({
        "id": "c1", "name": "Saved", "note": "", "db_type": db_type, "driver_profile": key, "driver_label": label,
        "url_params": "", "host": "db.example.com", "port": 4000, "username": "app", "password": "pw",
        "database": null, "color": "", "connect_timeout_secs": 15, "query_timeout_secs": 120,
        "idle_timeout_secs": 60, "keepalive_interval_secs": 30, "save_password": true,
    });
    for (k, v) in fields.as_object().unwrap() {
        value[k] = v.clone();
    }
    serde_json::from_value(value).unwrap()
}

fn round_trip(config: &ConnectionConfig, inherit: TimeoutInheritance) -> ConnectionConfig {
    let form = ConnectionForm::from_config(config, inherit, GLOBAL, true);
    connection_config_for_submit(&form, &config.id, &mut zeros()).unwrap_or_else(|e| panic!("{e:?}")).config
}

// CD:2507-2646 hydration followed by CD:3817-4256 submit gives the saved config back.
#[test]
fn edit_hydration_round_trips() {
    let tns = opts::build_oracle_tns_connection_string("SALES", "/opt/oracle/network/admin");
    let cases = vec![
        saved(
            "mysql",
            json!({ "database": "shop", "ca_cert_path": "/ca.pem", "color": "#22c55e",
            "note": "primary", "read_only": true, "transport_layers": [
                { "type": "ssh", "id": "l1", "name": "Jump", "enabled": true, "host": "bastion", "port": 22,
                  "user": "deploy", "connect_timeout_secs": 5, "auth_method": "key", "key_path": "~/.ssh/id" }] }),
        ),
        saved("mariadb", json!({ "url_params": "charset=utf8mb4" })),
        saved("dolt", json!({ "external_config": { "showSystemTables": true } })),
        saved("custom_mysql", json!({ "driver_label": "My Fork" })),
        saved(
            "postgres",
            json!({ "database": "app", "url_params": "sslmode=require", "show_system_schemas": true,
            "visible_databases": ["app"], "production_databases": ["app"] }),
        ),
        saved("cockroachdb", json!({ "database": "defaultdb" })),
        saved("custom_postgres", json!({ "driver_label": "Fork PG" })),
        saved("sqlserver", json!({ "port": 1444, "external_config": { "portExplicit": true }, "database": "master" })),
        saved(
            "sqlserver",
            json!({ "driver_profile": "sqlserver-legacy",
            "driver_label": "SQL Server legacy compatibility component" }),
        ),
        saved("oracle", json!({ "oracle_connection_type": "service_name", "database": "ORCLPDB1" })),
        saved(
            "oracle",
            json!({ "oracle_connection_type": "sid", "database": "ORCL", "username": "SYS", "sysdba": true }),
        ),
        saved("oracle", json!({ "oracle_connection_type": "tns", "database": "SALES", "connection_string": tns })),
        saved("firebird", json!({ "database": "/data/app.fdb" })),
        saved("db2", json!({ "database": "SAMPLE" })),
        saved("informix", json!({ "informix_server": "ol_srv", "url_params": "DB_LOCALE=en_US.utf8" })),
        saved("iris", json!({ "database": "USER" })),
        saved("cache", json!({ "database": "USER" })),
        saved(
            "jdbcx",
            json!({ "host": "", "port": 0, "connection_string": "jdbcx:mysql://h/db",
            "jdbc_driver_class": "io.github.jdbcx.WrappedDriver", "jdbc_driver_paths": ["/drivers/a.jar"],
            "agent_java_options": ["-Djdbcx.ext=true"] }),
        ),
        saved(
            "jdbc",
            json!({ "host": "", "port": 0, "connection_string": "jdbc:foo://h/db",
            "jdbc_driver_class": "org.foo.Driver", "jdbc_driver_paths": ["/drivers/foo.jar", "/drivers/dep.jar"] }),
        ),
        saved(
            "spanner",
            json!({ "host": "", "port": 443, "username": "", "password": "",
            "database": "projects/p/instances/i/databases/d" }),
        ),
        saved("clickhouse", json!({ "ssl": true, "ca_cert_path": "/ca.pem", "url_params": "secure=true" })),
        saved("snowflake", json!({ "database": "ANALYTICS" })),
        saved("databricks", json!({ "username": "token" })),
        saved(
            "sqlite",
            json!({ "host": "/tmp/app.db", "port": 0, "username": "", "password": "",
            "init_script": "PRAGMA foreign_keys=ON;", "transport_layers": [
                { "type": "ssh", "id": "l1", "name": "Remote", "enabled": true, "host": "files", "port": 2222,
                  "user": "root", "connect_timeout_secs": 7, "auth_method": "password" }] }),
        ),
        saved(
            "redis",
            json!({ "redis_connection_mode": "standalone", "redis_scan_page_size": 500,
            "redis_key_templates": ["user:*", "session:*"], "redis_key_separator": "::", "database": "2" }),
        ),
        saved(
            "redis",
            json!({ "redis_connection_mode": "sentinel", "redis_sentinel_master": "mymaster",
            "redis_sentinel_nodes": "s1:26379\ns2:26380", "redis_sentinel_tls": true, "host": "s1", "port": 26379,
            "redis_scan_page_size": 1000 }),
        ),
        saved(
            "redis",
            json!({ "redis_connection_mode": "cluster", "redis_cluster_nodes": "c1:7000\nc2:7001",
            "host": "c1", "port": 7000, "redis_scan_page_size": 1000 }),
        ),
        saved("mongodb", json!({ "url_params": "authSource=admin", "database": "app" })),
        saved("mongodb", json!({ "connection_string": "mongodb://u:p@h1:27017,h2:27018/app?replicaSet=rs0" })),
        saved("mongodb-legacy", json!({ "ssl": true, "ca_cert_path": "/ca.pem" })),
        saved(
            "dynamodb",
            json!({ "host": "dynamodb.eu-west-1.amazonaws.com", "port": 443, "ssl": true,
            "database": "eu-west-1", "username": "AKIA", "password": "secret", "connection_string": "token" }),
        ),
        saved(
            "elasticsearch",
            json!({ "port": 9200, "external_config": {
            "connectivityCheckPath": "/_cluster/health", "indexGroupingPattern": "^(.*)-\\d+$" } }),
        ),
        saved(
            "elasticsearch",
            json!({ "port": 5601, "external_config": { "mode": "kibana", "kibanaBasePath": "/kbn" } }),
        ),
        saved(
            "cassandra",
            json!({ "ssl": true, "external_config": { "tls": { "truststore_path": "/t.jks",
            "truststore_password": "tp", "keystore_path": "/k.jks", "keystore_password": "kp" } } }),
        ),
        saved(
            "victoriametrics",
            json!({ "port": 8428, "database": "metrics", "password": "",
            "external_config": { "apiPath": "/select/0/prometheus", "lookback": "15m" } }),
        ),
        saved("mysql", json!({ "save_password": false, "password": "" })),
    ];
    for config in &cases {
        let got = round_trip(config, OWN);
        assert_eq!(
            got.canonicalized(),
            config.canonicalized(),
            "{} / {:?}",
            config.db_type.as_str(),
            config.driver_profile
        );
    }

    // Inherited timeouts come back as the global values.
    let inherited = saved("postgres", json!({ "connect_timeout_secs": 10, "query_timeout_secs": 60 }));
    let both = TimeoutInheritance { connect: true, query: true };
    assert_eq!(round_trip(&inherited, both), inherited);

    // Fields Vue rewrites on an edit save:
    let mut legacy = saved(
        "mysql",
        json!({ "default_schema": "s", "visible_database_patterns": ["a*"],
        "one_time": true, "database_info": { "productName": "MySQL" } }),
    );
    legacy.url_params = None;
    legacy.color = None;
    let got = round_trip(&legacy, OWN);
    // CD:2515-2570: the form object has no default_schema, visible_database_patterns or one_time, and
    // CD:3819 clears database_info (Save re-adds it, CD:4258). redis_database_aliases is kept (R12, P5.2;
    // `redis_tabs.rs::edit_connection_keeps_redis_aliases`).
    assert_eq!(got.default_schema, None);
    assert_eq!(got.visible_database_patterns, None);
    assert!(!got.one_time);
    assert_eq!(got.database_info, None);
    // CD:2521 / CD:2528: `url_params || ""`, `color || ""`.
    assert_eq!(got.url_params.as_deref(), Some(""));
    assert_eq!(got.color.as_deref(), Some(""));
    // CD:2530: a stored connect timeout of 0 hydrates as 10.
    let zero = saved("mysql", json!({ "connect_timeout_secs": 0 }));
    assert_eq!(round_trip(&zero, OWN).connect_timeout_secs, 10);
}

// CD:7714 sets the field only; TNS hides the host row and the Tunnel tab (CD:3174), and the hidden
// host keeps its default, so Save stays enabled (CD:3470). Submit builds the TNS URL (CD:3864-3874).
#[test]
fn oracle_tns_mode_clears_host_requirement() {
    let mut form = new_form_for("oracle");
    assert_eq!(form.oracle_mode(), OracleMode::ServiceName);
    let before = form.clone();
    form.set_oracle_mode(OracleMode::Tns);
    assert_eq!(form.oracle_mode(), OracleMode::Tns);
    assert!(!form.test_identity_changed(&before));
    assert!(!rules::can_use_transport_layers(&form.config));
    assert_eq!(
        rules::database_label_key("oracle", form.config.oracle_connection_type.as_deref()),
        "connection.oracleTnsAlias"
    );
    assert!(form.has_required_connection_target());

    form.config.database = Some(" SALES ".into());
    form.oracle_tns_admin = "/opt/oracle/network/admin/tnsnames.ora".into();
    let config = submitted(&form);
    assert_eq!(config.database.as_deref(), Some("SALES"));
    assert_eq!(
        config.connection_string.as_deref(),
        Some("jdbc:oracle:thin:@SALES?TNS_ADMIN=%2Fopt%2Foracle%2Fnetwork%2Fadmin")
    );
    assert_eq!(config.oracle_connection_type.as_deref(), Some("tns"));

    form.config.connection_string = config.connection_string.clone();
    form.set_oracle_mode(OracleMode::Sid);
    let config = submitted(&form);
    assert_eq!(config.connection_string, None, "CD:3871-3874 drops the generated TNS URL");
    assert_eq!(config.oracle_connection_type.as_deref(), Some("sid"));
}

// CD:6773-6781 set the mode only; submit keeps the active mode's nodes (CD:4074-4104).
#[test]
fn redis_mode_switch_keeps_nodes() {
    let mut form = new_form_for("redis");
    assert_eq!(form.redis_mode(), RedisMode::Standalone);
    form.set_redis_mode(RedisMode::Sentinel);
    form.config.redis_sentinel_nodes = "s1:26379, s2".into();
    form.config.redis_sentinel_master = " mymaster ".into();
    let before = form.clone();
    form.set_redis_mode(RedisMode::Cluster);
    form.config.redis_cluster_nodes = "c1:7000".into();
    assert!(!form.test_identity_changed(&before));
    assert_eq!(form.config.redis_sentinel_nodes, "s1:26379, s2");
    form.set_redis_mode(RedisMode::Sentinel);
    assert_eq!(form.config.redis_cluster_nodes, "c1:7000");

    let config = submitted(&form);
    assert_eq!(config.redis_sentinel_nodes, "s1:26379\ns2");
    assert_eq!(config.redis_sentinel_master, "mymaster");
    assert_eq!(config.redis_cluster_nodes, "");
    assert_eq!((config.host.as_str(), config.port), ("s1", 26379));

    form.set_redis_mode(RedisMode::Cluster);
    let config = submitted(&form);
    assert_eq!((config.host.as_str(), config.port), ("c1", 7000));
    assert_eq!(config.redis_sentinel_nodes, "");
}

// CD:7068-7069 toggle `mongoUseUrl`; CD:4030-4034 keeps the URL only in URL mode.
#[test]
fn mongo_url_mode_toggle() {
    let mut form = new_form_for("mongodb");
    form.config.host.clear();
    assert!(!form.has_required_connection_target());
    form.set_mongo_use_url(true);
    form.config.connection_string = Some(" mongodb://h:27017/app ".into());
    assert!(form.has_required_connection_target());
    let config = submitted(&form);
    assert_eq!(config.connection_string.as_deref(), Some("mongodb://h:27017/app"));

    form.set_mongo_use_url(false);
    assert!(!form.has_required_connection_target());
    assert_eq!(submitted(&form).connection_string, None);

    // CD:3508-3514 driver mode.
    form.set_mongo_driver_mode(true);
    assert_eq!(form.config.driver_profile.as_deref(), Some("mongodb-legacy"));
    assert_eq!(submitted(&form).driver_label.as_deref(), Some("MongoDB (Legacy)"));
    form.set_mongo_driver_mode(false);
    assert_eq!(form.config.driver_profile.as_deref(), Some("mongodb"));
}

// SpannerConnectionFields.vue:15 and `setRawMode`: the path stays in `config.database`.
#[test]
fn spanner_mode_toggle_keeps_path() {
    let mut form = new_form_for("spanner");
    assert_eq!(form.spanner_mode, SpannerMode::Structured);
    assert_eq!((form.config.host.as_str(), form.config.username.as_str()), ("", ""));
    form.config.database = Some("projects/p/instances/i/databases/d".into());
    form.set_spanner_mode(SpannerMode::ResourcePath);
    assert_eq!(form.spanner_mode, SpannerMode::ResourcePath);
    assert_eq!(form.config.database.as_deref(), Some("projects/p/instances/i/databases/d"));
    form.set_spanner_mode(SpannerMode::Structured);
    assert!(form.has_required_connection_target());

    let raw = saved(
        "spanner",
        json!({ "host": "", "port": 443, "username": "", "password": "",
        "database": "custom/path" }),
    );
    assert_eq!(ConnectionForm::from_config(&raw, OWN, GLOBAL, true).spanner_mode, SpannerMode::ResourcePath);
}

// CD:3183 `sqliteUsesSsh` follows the enabled SSH layers; CD:5239 `addSshTunnel`.
#[test]
fn sqlite_ssh_toggle() {
    let mut form = new_form_for("sqlite");
    assert!(!form.sqlite_uses_ssh());
    let before = form.clone();
    form.set_sqlite_uses_ssh(true);
    assert!(form.sqlite_uses_ssh());
    assert!(form.test_identity_changed(&before));
    assert_eq!(form.config.transport_layers.len(), 1);
    let id = form.config.transport_layers[0].id().to_string();
    assert_eq!(form.selected_transport_layer_id.as_deref(), Some(id.as_str()));
    match &form.config.transport_layers[0] {
        TransportLayerConfig::Ssh(ssh) => {
            assert_eq!((ssh.port, ssh.user.as_str(), ssh.connect_timeout_secs), (22, "root", 5));
            assert_eq!(ssh.auth_method, "password");
        }
        other => panic!("expected SSH, got {other:?}"),
    }

    form.set_sqlite_uses_ssh(false);
    assert!(!form.sqlite_uses_ssh());
    assert_eq!(form.config.transport_layers.len(), 1, "the layer is disabled, not removed");
    form.set_sqlite_uses_ssh(true);
    assert_eq!(form.config.transport_layers.len(), 1);
    assert!(form.sqlite_uses_ssh());

    let mut mysql = new_form();
    mysql.set_sqlite_uses_ssh(true);
    assert!(mysql.config.transport_layers.is_empty());
}

// CD:1999-2021 `setSqlServerDriverMode` (the component install is the caller's step).
#[test]
fn sqlserver_driver_mode_sets_profile() {
    let mut form = new_form_for("sqlserver");
    let before = form.clone();
    form.set_sqlserver_driver_mode(true);
    assert!(form.test_identity_changed(&before));
    assert_eq!(form.config.driver_profile.as_deref(), Some("sqlserver-legacy"));
    assert_eq!(form.config.driver_label.as_deref(), Some("SQL Server legacy compatibility component"));
    assert!(opts::sql_server_uses_legacy_compatibility(&submitted(&form)));

    form.set_sqlserver_driver_mode(false);
    assert_eq!(form.config.driver_profile.as_deref(), Some("sqlserver"));
    assert_eq!(form.config.driver_label.as_deref(), Some("SQL Server"));

    let mut mysql = new_form();
    let before = mysql.clone();
    mysql.set_sqlserver_driver_mode(true);
    assert_eq!(mysql, before);
}

// Debug output never carries a secret typed into the form.
#[test]
fn debug_output_redacts_secrets() {
    let mut form = new_form_for("cassandra");
    form.url_input = "cassandra://admin:url-secret@h:9042".into();
    form.applied_url_input = "mysql://u:applied-secret@h/db".into();
    form.config.password = "config-secret".into();
    form.config.redis_sentinel_password = "sentinel-secret".into();
    form.cassandra_tls.truststore_password = "trust-secret".into();
    form.cassandra_tls.keystore_password = "key-secret".into();
    form.config.transport_layers = vec![{
        let mut layer = ssh("Jump", "bastion", 5);
        if let TransportLayerConfig::Ssh(ssh) = &mut layer {
            ssh.password = "ssh-secret".into();
            ssh.key_passphrase = "pass-secret".into();
        }
        layer
    }];
    form.config.url_params = Some("sslmode=require&password=params-secret".into());
    form.config.connection_string = Some("mongodb://u:conn-secret@h/db".into());
    // The visible-filter baseline snapshots url_params and connection_string.
    form.sync_visible_object_filters();
    let debug = format!("{form:?}");
    for secret in [
        "url-secret",
        "applied-secret",
        "config-secret",
        "sentinel-secret",
        "trust-secret",
        "key-secret",
        "ssh-secret",
        "pass-secret",
        "params-secret",
        "conn-secret",
    ] {
        assert!(!debug.contains(secret), "{secret} leaked: {debug}");
    }
    assert!(debug.contains("[REDACTED]"));
    assert!(debug.contains("bastion"), "non-secret fields stay visible");
    let pretty = format!("{form:#?}");
    assert!(!pretty.contains("url-secret") && !pretty.contains("trust-secret"));
}

// CD:5174-5183 with `visibleObjectFiltersNeedReset` (connectionVisibleDatabases.ts:39-66).
#[test]
fn identity_change_resets_visible_object_filters() {
    let saved = saved(
        "postgres",
        json!({ "database": "app", "visible_databases": ["app", "audit"],
        "visible_schemas": { "app": ["public"] } }),
    );
    let mut form = ConnectionForm::from_config(&saved, OWN, GLOBAL, true);
    // Hydration keeps the saved filters, and edits outside the identity keep them too.
    assert_eq!(form.config.visible_databases, Some(vec!["app".to_string(), "audit".to_string()]));
    form.config.name = "Renamed".into();
    form.config.read_only = true;
    form.set_oracle_mode(OracleMode::Sid);
    assert!(!form.sync_visible_object_filters());
    assert!(form.config.visible_databases.is_some() && form.config.visible_schemas.is_some());

    // A direct identity edit, then the watcher run, clears both filters.
    form.config.host = "other.example.com".into();
    assert!(form.sync_visible_object_filters());
    assert_eq!(form.config.visible_databases, None);
    assert_eq!(form.config.visible_schemas, None);

    // Choosing filters for the new target and changing nothing keeps them.
    form.config.visible_databases = Some(vec!["app".into()]);
    assert!(!form.sync_visible_object_filters());
    assert!(form.config.visible_databases.is_some());

    // The setters run the watcher themselves.
    form.set_port(5433);
    assert_eq!(form.config.visible_databases, None);
    form.config.visible_databases = Some(vec![]);
    form.sync_visible_object_filters();
    form.select_profile("cockroachdb", true);
    assert_eq!(form.config.visible_databases, None, "an empty list is still a filter (Array.isArray)");

    // No filter set: an identity change has nothing to clear.
    let mut plain = new_form();
    plain.config.host = "x".into();
    assert!(!plain.sync_visible_object_filters());
}

// CD:3544-3548 and CD:2336: a custom profile's label follows the Driver Name input.
#[test]
fn custom_driver_name_sets_label() {
    let mut form = new_form_for("custom_mysql");
    form.set_custom_driver_name("  My Fork ");
    assert_eq!(form.config.driver_label.as_deref(), Some("My Fork"));
    form.set_custom_driver_name(" ");
    assert_eq!(form.config.driver_label.as_deref(), Some(profiles::profile("custom_mysql").unwrap().label));
}
