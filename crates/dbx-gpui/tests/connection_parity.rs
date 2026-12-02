//! Replays the Vue connection helpers recorded by `scripts/gpui/connection-parity.mjs`
//! (`lib/connection/*.ts`, `i18n/backend-errors.ts`) against the Rust port.

use dbx_core::models::connection::{ConnectionConfig, DatabaseConnectionInfo, SshTunnelConfig, TransportLayerConfig};
use dbx_gpui::connections::{rules, type_options as opts, url};
use dbx_gpui::i18n::{backend_errors::translate_backend_error, I18n, Locale};
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/connection-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn cases(name: &str) -> Vec<Value> {
    fixture()[name].as_array().unwrap_or_else(|| panic!("fixture lacks {name}")).clone()
}

fn english() -> I18n {
    I18n::new(Locale::En)
}

/// A JSON config from the fixture as a `ConnectionConfig` (the TS objects have no `id` sometimes).
fn config(value: &Value) -> ConnectionConfig {
    let mut value = value.clone();
    let object = value.as_object_mut().expect("config object");
    object.entry("id").or_insert_with(|| json!(""));
    object.entry("name").or_insert_with(|| json!(""));
    serde_json::from_value(value).expect("config deserializes")
}

fn opt_str(value: &Value) -> Option<&str> {
    value.as_str()
}

/// `"NaN"` / `"Infinity"` stand for the JS values JSON cannot hold; `null` for `undefined`.
fn js_number(value: &Value) -> Option<f64> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(match s.as_str() {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            other => panic!("unexpected number stand-in {other}"),
        }),
        other => other.as_f64(),
    }
}

/// The fields `applyParsedConnectionUrl` writes, in the generator's shape (undefined omitted).
fn applied_fields(c: &ConnectionConfig) -> Value {
    let mut m = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            m.insert(key.to_string(), value);
        }
    };
    put("db_type", Some(json!(c.db_type.as_str())));
    put("driver_profile", c.driver_profile.as_ref().map(|v| json!(v)));
    put("driver_label", c.driver_label.as_ref().map(|v| json!(v)));
    put("host", Some(json!(c.host)));
    put("port", Some(json!(c.port)));
    put("name", Some(json!(c.name)));
    put("username", Some(json!(c.username)));
    put("password", Some(json!(c.password)));
    put("database", c.database.as_ref().map(|v| json!(v)));
    put("url_params", c.url_params.as_ref().map(|v| json!(v)));
    put("ssl", Some(json!(c.ssl)));
    put("connection_string", c.connection_string.as_ref().map(|v| json!(v)));
    put("oracle_connection_type", c.oracle_connection_type.as_ref().map(|v| json!(v)));
    put("external_config", c.external_config.clone());
    Value::Object(m)
}

/// Compares JSON numbers by value (fixture numbers vs. Rust integers).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn report(failures: Vec<String>, total: usize) {
    assert!(failures.is_empty(), "{} of {total} cases differ from Vue:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn url_cases_match_vue() {
    let fixture = fixture();
    let default_form = &fixture["defaultForm"];
    let mut failures = Vec::new();
    let cases = cases("url");
    for case in &cases {
        let input = case["input"].as_str().unwrap();
        let preferred = opt_str(&case["preferredProfile"]);
        match (url::parse_connection_url(input, preferred), case.get("output")) {
            (Ok(parsed), Some(expected)) => {
                let got = serde_json::to_value(&parsed).unwrap();
                if !same(&got, expected) {
                    failures.push(format!("{input:?} ({preferred:?}): got {got}, want {expected}"));
                    continue;
                }
                let mut form = config(default_form);
                url::apply_parsed_connection_url(&mut form, &parsed);
                let applied = applied_fields(&form);
                if !same(&applied, &case["applied"]) {
                    failures.push(format!("apply {input:?}: got {applied}, want {}", case["applied"]));
                }
            }
            (Err(error), None) => {
                if error.to_string() != case["error"].as_str().unwrap() {
                    failures.push(format!("{input:?}: error {error}, want {}", case["error"]));
                }
            }
            (Ok(parsed), None) => failures.push(format!("{input:?}: parsed {parsed:?}, want error {}", case["error"])),
            (Err(error), Some(_)) => failures.push(format!("{input:?}: error {error}, want {}", case["output"])),
        }
    }
    let apply = cases_apply();
    for case in &apply {
        let parsed =
            url::parse_connection_url(case["input"].as_str().unwrap(), opt_str(&case["preferredProfile"])).unwrap();
        let mut form = config(&case["base"]);
        url::apply_parsed_connection_url(&mut form, &parsed);
        let applied = applied_fields(&form);
        if !same(&applied, &case["applied"]) {
            failures.push(format!("{}: got {applied}, want {}", case["name"], case["applied"]));
        }
    }
    report(failures, cases.len() + apply.len());
}

fn cases_apply() -> Vec<Value> {
    cases("urlApply")
}

#[test]
fn non_lite_scheme_is_unsupported() {
    // Deliberate gap (docs/gpui/parity-gaps.md): Vue parses OceanBase URLs, Lite does not offer the type.
    assert_eq!(
        url::parse_connection_url("oceanbase://h", None),
        Err(url::UrlError::UnsupportedScheme("oceanbase".into()))
    );
    assert_eq!(
        url::UrlError::UnsupportedScheme("oceanbase".into()).to_string(),
        "Unsupported connection URL scheme: oceanbase"
    );
}

#[test]
fn placeholders_match_vue() {
    let cases = cases("placeholders");
    let mut failures = Vec::new();
    for case in &cases {
        let got = url::connection_url_placeholder(case["dbType"].as_str().unwrap(), opt_str(&case["profile"]));
        if got != case["output"].as_str().unwrap() {
            failures.push(format!("{}: got {got}, want {}", case["profile"], case["output"]));
        }
    }
    report(failures, cases.len());
}

#[test]
fn timeout_cases_match_vue() {
    let cases = cases("timeouts");
    let mut failures = Vec::new();
    for case in &cases {
        let input = js_number(&case["input"]);
        let (connect, query) =
            (rules::normalize_connect_timeout_secs(input), rules::normalize_query_timeout_secs(input));
        if connect != case["connect"].as_u64().unwrap() || query != case["query"].as_u64().unwrap() {
            failures.push(format!(
                "{}: got ({connect}, {query}), want ({}, {})",
                case["input"], case["connect"], case["query"]
            ));
        }
    }
    report(failures, cases.len());
}

/// A JS number field that `ConnectionConfig` (u64) can hold.
fn representable(value: Option<f64>) -> Option<u64> {
    value.filter(|v| v.is_finite() && *v >= 0.0 && v.fract() == 0.0).map(|v| v as u64)
}

#[test]
fn normalization_cases_match_vue() {
    let cases = cases("normalization");
    let mut failures = Vec::new();
    for case in &cases {
        let input = &case["config"];
        let expected = &case["output"];
        match case["fn"].as_str().unwrap() {
            "normalizeConnectionTimeouts" => {
                // GPUI keeps the inherit flags outside ConnectionConfig: the caller passes the
                // value the form resolved (the global one when inheriting).
                let effective = |inherit: &str, field: &str, global: &str| {
                    if input[inherit] == json!(true) {
                        js_number(&case[global])
                    } else {
                        js_number(&input[field]).or(Some(f64::NAN))
                    }
                };
                let connect = effective("connect_timeout_inherit", "connect_timeout_secs", "connectSecs");
                let query = effective("query_timeout_inherit", "query_timeout_secs", "querySecs");
                let want = |key: &str| expected[key].as_u64().unwrap();
                if rules::normalize_connect_timeout_secs(connect) != want("connect_timeout_secs")
                    || rules::normalize_query_timeout_secs(query) != want("query_timeout_secs")
                {
                    failures.push(format!("timeouts {input}: clamps differ from {expected}"));
                }
                let mut fields = input.clone();
                let object = fields.as_object_mut().unwrap();
                for key in
                    ["connect_timeout_secs", "query_timeout_secs", "idle_timeout_secs", "keepalive_interval_secs"]
                {
                    match representable(js_number(object.get(key).unwrap_or(&Value::Null))) {
                        Some(v) => object.insert(key.into(), json!(v)),
                        None => object.remove(key),
                    };
                }
                let mut c = config(&fields);
                if let (Some(connect), Some(query)) = (representable(connect), representable(query)) {
                    rules::normalize_connection_timeouts(&mut c, connect, query);
                    let got = json!({
                        "connect_timeout_secs": c.connect_timeout_secs, "query_timeout_secs": c.query_timeout_secs,
                        "idle_timeout_secs": c.idle_timeout_secs, "keepalive_interval_secs": c.keepalive_interval_secs,
                    });
                    if !same(&got, expected) {
                        failures.push(format!("timeouts {input}: got {got}, want {expected}"));
                    }
                } else if c.idle_timeout_secs != want("idle_timeout_secs")
                    || c.keepalive_interval_secs != want("keepalive_interval_secs")
                {
                    failures.push(format!("timeouts {input}: idle/keepalive differ from {expected}"));
                }
            }
            "normalizeConnectionScope" => {
                let mut c = config(input);
                rules::normalize_connection_scope(&mut c);
                let got = json!({
                    "one_time": c.one_time, "read_only": c.read_only, "save_password": c.save_password,
                    "is_production": c.is_production, "production_databases": c.production_databases,
                });
                let want = json!({
                    "one_time": expected["one_time"].as_bool().unwrap_or(false),
                    "read_only": expected["read_only"].as_bool().unwrap_or(false),
                    "save_password": expected["save_password"],
                    "is_production": expected["is_production"].as_bool().unwrap_or(false),
                    "production_databases": expected.get("production_databases").cloned().unwrap_or(json!([])),
                });
                if got != want {
                    failures.push(format!("scope {input}: got {got}, want {want}"));
                }
            }
            other => panic!("unknown normalization case {other}"),
        }
    }
    report(failures, cases.len());
}

#[test]
fn password_prompt_cases_match_vue() {
    let cases = cases("passwordPrompt");
    let mut failures = Vec::new();
    for case in &cases {
        let c = config(&case["config"]);
        let got = (rules::connection_needs_password_prompt(&c), rules::connection_uses_passwordless_authentication(&c));
        let want = (case["needsPrompt"].as_bool().unwrap(), case["passwordless"].as_bool().unwrap());
        if got != want {
            failures.push(format!("{}: got {got:?}, want {want:?}", case["config"]));
        }
    }
    report(failures, cases.len());
}

#[test]
fn error_hint_cases_match_vue() {
    let i18n = english();
    let t = |key: &str, args: &[(&str, &str)]| i18n.translate(key, args);
    let cases = cases("errorHints");
    let mut failures = Vec::new();
    for case in &cases {
        let message = case["message"].as_str().unwrap();
        let c = (!case["config"].is_null()).then(|| config(&case["config"]));
        let got = match case["fn"].as_str().unwrap() {
            "appendConnectionErrorHints" => json!(rules::append_connection_error_hints(c.as_ref(), message, &t)),
            "isSqliteMissingEncryptionPasswordFailure" => {
                json!(rules::is_sqlite_missing_encryption_password_failure(c.as_ref().unwrap(), message))
            }
            "isMysqlMissingPasswordFailure" => {
                json!(rules::is_mysql_missing_password_failure(c.as_ref().unwrap(), message))
            }
            other => panic!("unknown error hint case {other}"),
        };
        if got != case["output"] {
            failures.push(format!("{} {message:?}: got {got}, want {}", case["fn"], case["output"]));
        }
    }
    report(failures, cases.len());
}

#[test]
fn backend_error_cases_match_vue() {
    let i18n = english();
    let t = |key: &str, args: &[(&str, &str)]| i18n.translate(key, args);
    let cases = cases("backendErrors");
    let mut failures = Vec::new();
    for case in &cases {
        let input = case["input"].as_str().unwrap();
        let got = translate_backend_error(&t, input);
        if got != case["output"].as_str().unwrap() {
            failures.push(format!("{input:?}: got {got:?}, want {}", case["output"]));
        }
    }
    report(failures, cases.len());
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("expected a string, got {value}"))
}

fn layer(value: &Value) -> TransportLayerConfig {
    serde_json::from_value(value.clone()).expect("transport layer")
}

/// Fresh uuids are recorded as `<uuid>`.
fn mask_layer_id(value: Value, expected: &Value) -> Value {
    let mut value = value;
    if expected["id"] == json!("<uuid>") {
        let id = value["id"].as_str().unwrap_or_default().to_string();
        assert!(uuid_like(&id), "{id:?} is not a fresh uuid");
        value["id"] = json!("<uuid>");
    }
    value
}

fn uuid_like(id: &str) -> bool {
    id.len() == 36 && id.chars().filter(|c| *c == '-').count() == 4
}

fn database_info(value: &Value) -> DatabaseConnectionInfo {
    serde_json::from_value(value.clone()).expect("database info")
}

/// Runs one recorded per-type helper call; returns the JSON the TS function produced.
fn run_type_option(name: &str, args: &[Value], expected: &Value) -> Value {
    let arg = |i: usize| &args[i];
    match name {
        "postgresTlsModeForForm" => json!(opts::postgres_tls_mode_for_form(opt_str(arg(0)), arg(1).as_bool().unwrap())),
        "postgresLegacyTlsEnabled" => json!(opts::postgres_legacy_tls_enabled(opt_str(arg(0)))),
        "setPostgresLegacyTlsEnabled" => {
            json!(opts::set_postgres_legacy_tls_enabled(opt_str(arg(0)), arg(1).as_bool().unwrap()))
        }
        "cassandraTlsConfigFromExternalConfig" => {
            let value = (!arg(0).is_null()).then(|| arg(0));
            serde_json::to_value(opts::cassandra_tls_config_from_external_config(value)).unwrap()
        }
        "buildCassandraExternalConfig" => {
            let tls: opts::CassandraTlsConfig = serde_json::from_value(arg(0).clone()).unwrap();
            opts::build_cassandra_external_config(&tls).unwrap_or(Value::Null)
        }
        "normalizeKibanaBasePath" => json!(opts::normalize_kibana_base_path(s(arg(0)))),
        "normalizeElasticsearchConnectivityCheckPath" => {
            json!(opts::normalize_elasticsearch_connectivity_check_path(s(arg(0))))
        }
        "elasticsearchConnectionModeFromConfig" => json!(opts::elasticsearch_connection_mode_from_config(Some(arg(0)))),
        "elasticsearchKibanaBasePathFromConfig" => {
            json!(opts::elasticsearch_kibana_base_path_from_config(Some(arg(0))))
        }
        "elasticsearchConnectivityCheckPathFromConfig" => {
            json!(opts::elasticsearch_connectivity_check_path_from_config(Some(arg(0))))
        }
        "elasticsearchConnectivityCheckDisabledFromConfig" => {
            json!(opts::elasticsearch_connectivity_check_disabled_from_config(Some(arg(0))))
        }
        "elasticsearchIndexGroupingPatternFromConfig" => {
            json!(opts::elasticsearch_index_grouping_pattern_from_config(Some(arg(0))))
        }
        "buildElasticsearchExternalConfig" => opts::build_elasticsearch_external_config(
            s(arg(0)),
            s(arg(1)),
            s(arg(2)),
            s(arg(3)),
            arg(4).as_bool().unwrap(),
        )
        .unwrap_or(Value::Null),
        "isSpannerConnection" => json!(opts::is_spanner_connection(s(arg(0)))),
        "parseSpannerResourcePath" => serde_json::to_value(opts::parse_spanner_resource_path(opt_str(arg(0)))).unwrap(),
        "spannerResourceParts" => serde_json::to_value(opts::spanner_resource_parts(opt_str(arg(0)))).unwrap(),
        "hasSpannerResourcePath" => json!(opts::has_spanner_resource_path(opt_str(arg(0)))),
        "spannerDisplayDatabase" => json!(opts::spanner_display_database(opt_str(arg(0)))),
        "formatSpannerResourcePath" => {
            json!(opts::format_spanner_resource_path(&serde_json::from_value(arg(0).clone()).unwrap()))
        }
        "withSpannerResourcePart" => json!(opts::with_spanner_resource_part(opt_str(arg(0)), s(arg(1)), s(arg(2)))),
        "normalizeSpannerConnection" => {
            let mut fields = arg(0).clone();
            fields["db_type"] = json!("spanner");
            let mut c = config(&fields);
            opts::normalize_spanner_connection(&mut c);
            let mut got = json!({ "host": c.host, "port": c.port, "username": c.username, "password": c.password });
            if let Some(database) = &c.database {
                got["database"] = json!(database);
            }
            if let Some(params) = &c.url_params {
                got["url_params"] = json!(params);
            }
            got
        }
        "spannerSchemaDisplayName" => json!(opts::spanner_schema_display_name(s(arg(0)))),
        "encodeSpannerResourcePath" => json!(opts::encode_spanner_resource_path(s(arg(0)))),
        "parseOracleTnsConnectionString" => {
            serde_json::to_value(opts::parse_oracle_tns_connection_string(opt_str(arg(0)))).unwrap()
        }
        "buildOracleTnsConnectionString" => json!(opts::build_oracle_tns_connection_string(s(arg(0)), s(arg(1)))),
        "normalizeOracleTnsAdminPath" => json!(opts::normalize_oracle_tns_admin_path(s(arg(0)))),
        "isSqlServerNativeEncryptionDisabled" => json!(opts::is_sql_server_native_encryption_disabled(opt_str(arg(0)))),
        "setSqlServerNativeEncryptionDisabled" => {
            json!(opts::set_sql_server_native_encryption_disabled(opt_str(arg(0)), arg(1).as_bool().unwrap()))
        }
        "migrateSqlServerLegacyCompatibilityConfig" | "setSqlServerLegacyCompatibilityConfig" => {
            let mut c = config(arg(0));
            if name == "migrateSqlServerLegacyCompatibilityConfig" {
                opts::migrate_sql_server_legacy_compatibility_config(&mut c);
            } else {
                opts::set_sql_server_legacy_compatibility_config(&mut c, arg(1).as_bool().unwrap());
            }
            json!({ "db_type": c.db_type.as_str(), "driver_profile": c.driver_profile, "driver_label": c.driver_label, "url_params": c.url_params })
        }
        "sqlServerUsesLegacyCompatibility" => json!(opts::sql_server_uses_legacy_compatibility(&config(arg(0)))),
        "requiresSqlServerLegacyCompatibilityComponent" => {
            json!(opts::requires_sql_server_legacy_compatibility_component(&config(arg(0))))
        }
        "applySshAuthMethod" => {
            let mut hop: SshTunnelConfig = serde_json::from_value(arg(0).clone()).unwrap();
            opts::apply_ssh_auth_method(&mut hop, opt_str(arg(1)));
            let want: SshTunnelConfig = serde_json::from_value(expected.clone()).unwrap();
            if hop == want {
                expected.clone()
            } else {
                serde_json::to_value(hop).unwrap()
            }
        }
        "inferSshAuthMethod" => json!(opts::infer_ssh_auth_method(&serde_json::from_value(arg(0).clone()).unwrap())),
        "createTunnelProfile" | "tunnelProfileReferenceLayer" | "detachTunnelProfileLayer" => {
            let got = match name {
                "createTunnelProfile" => opts::create_tunnel_profile(s(arg(0))),
                "tunnelProfileReferenceLayer" => {
                    let previous =
                        arg(1).as_object().map(|p| (p["id"].as_str().unwrap(), p["enabled"].as_bool().unwrap()));
                    opts::tunnel_profile_reference_layer(&layer(arg(0)), previous)
                }
                _ => {
                    let profile = (!arg(1).is_null()).then(|| layer(arg(1)));
                    opts::detach_tunnel_profile_layer(&layer(arg(0)), profile.as_ref())
                }
            };
            let got = mask_layer_id(serde_json::to_value(got).unwrap(), expected);
            if layer(&got) == layer(expected) {
                expected.clone()
            } else {
                got
            }
        }
        "tunnelProfileSummary" => json!(opts::tunnel_profile_summary(&layer(arg(0)))),
        "layerReferencesProfile" => json!(opts::layer_references_profile(&layer(arg(0)))),
        "normalizeConnectionTestResult" => match rules::normalize_connection_test_result(arg(0), &config(arg(1))) {
            Ok(result) => serde_json::to_value(result).unwrap(),
            Err(error) => json!({ "error": error }),
        },
        "databaseInfoRows" => {
            let rows = rules::database_info_rows(&database_info(arg(0)));
            json!(rows.iter().map(|(key, value)| json!({ "key": key, "value": value })).collect::<Vec<_>>())
        }
        "databaseInfoSummary" => json!(rules::database_info_summary(&database_info(arg(0)))),
        "databaseInfoCopyText" => {
            json!(rules::database_info_copy_text(&database_info(arg(0)), &|field| format!("[{field}]"), &|value| value
                .to_uppercase()))
        }
        "connectionConfigFingerprint" => {
            let source = arg(1).as_str().unwrap_or_else(|| s(&arg(0)["name"]));
            json!(rules::connection_config_fingerprint_value(arg(0), source))
        }
        other => panic!("unknown type option {other}"),
    }
}

#[test]
fn type_option_cases_match_vue() {
    let cases = cases("typeOptions");
    let mut failures = Vec::new();
    for case in &cases {
        let name = s(&case["fn"]);
        let args = case["args"].as_array().unwrap();
        let got = run_type_option(name, args, &case["output"]);
        if !same(&got, &case["output"]) {
            failures.push(format!("{name}({}): got {got}, want {}", case["args"], case["output"]));
        }
    }
    report(failures, cases.len());
}

#[test]
fn fingerprint_of_config_ignores_info_note_and_default_schema() {
    let base = config(
        &json!({ "id": "c", "name": "n", "db_type": "mysql", "host": "h", "port": 3306, "username": "u", "password": "p" }),
    );
    let mut changed = base.clone();
    changed.note = "note".into();
    changed.default_schema = Some("s".into());
    changed.database_info = Some(DatabaseConnectionInfo { product_name: Some("MySQL".into()), ..Default::default() });
    assert_eq!(rules::connection_config_fingerprint(&base, "n"), rules::connection_config_fingerprint(&changed, "n"));
    changed.password = "other".into();
    assert_ne!(rules::connection_config_fingerprint(&base, "n"), rules::connection_config_fingerprint(&changed, "n"));
    assert_ne!(rules::connection_config_fingerprint(&base, "n"), rules::connection_config_fingerprint(&base, ""));
}
