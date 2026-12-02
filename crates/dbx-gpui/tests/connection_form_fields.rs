//! The rows and tabs `form_rows` / `visible_tabs` list for each Lite form variant against
//! `fixtures/connection-form-fields.json`, which scripts/gpui/connection-form-fields.mjs reads from
//! `ConnectionDialog.vue`'s template.

use dbx_core::models::connection::TransportLayerConfig;
use dbx_gpui::connections::form::{
    ConnectionForm, ElasticsearchMode, GlobalTimeouts, OracleMode, RedisMode, SpannerMode, TimeoutInheritance,
};
use dbx_gpui::connections::form_rows::{
    agent_driver_install_key, form_rows, selected_hop, visible_tabs, ConfigTab, HopKind, RowContext,
    DRIVER_MANAGEMENT_TYPES, SCHEMA_AWARE_TYPES,
};
use dbx_gpui::connections::type_options as opts;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/connection-form-fields.json");
const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };
const TABS: [(ConfigTab, &str); 4] = [
    (ConfigTab::Connection, "connection"),
    (ConfigTab::Tls, "tls"),
    (ConfigTab::Transport, "transport"),
    (ConfigTab::Advanced, "advanced"),
];

fn variants() -> Vec<(String, Value)> {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture parses");
    assert_eq!(fixture["generatedBy"], "scripts/gpui/connection-form-fields.mjs");
    let variants = fixture["variants"].as_object().expect("variants object");
    assert!(variants.len() >= 50, "expected every Lite variant, got {}", variants.len());
    variants.iter().map(|(name, value)| (name.clone(), value.clone())).collect()
}

fn hop_layer(kind: &str) -> TransportLayerConfig {
    let (layer_kind, auth) = match kind {
        "ssh_password" => ("ssh", "password"),
        "ssh_key" => ("ssh", "key"),
        "ssh_key_password" => ("ssh", "key+password"),
        "ssh_agent" => ("ssh", "agent"),
        "ssh_none" => ("ssh", "none"),
        "proxy" => ("proxy", ""),
        "http_tunnel" => ("http_tunnel", ""),
        other => panic!("unknown hop kind {other}"),
    };
    let mut layer = opts::create_tunnel_profile(layer_kind);
    if let TransportLayerConfig::Ssh(ssh) = &mut layer {
        opts::apply_ssh_auth_method(ssh, Some(auth));
    }
    layer
}

/// Rebuilds a variant the way the dialog reaches it: `new_default`, `select_profile`, the mode
/// setters, and the selected transport layer.
fn build(setup: &Value) -> (ConnectionForm, RowContext) {
    let text = |key: &str| setup[key].as_str().map(str::to_string);
    let flag = |key: &str| setup[key].as_bool().unwrap_or(false);
    let picker = text("picker").expect("picker");
    let mut form = ConnectionForm::new_default(GLOBAL, true);
    form.select_profile(&picker, false);
    match (picker.as_str(), text("mode").as_deref()) {
        (_, None) => {}
        ("oracle", Some("service_name")) => form.set_oracle_mode(OracleMode::ServiceName),
        ("oracle", Some("sid")) => form.set_oracle_mode(OracleMode::Sid),
        ("oracle", Some("tns")) => form.set_oracle_mode(OracleMode::Tns),
        ("spanner", Some("structured")) => form.set_spanner_mode(SpannerMode::Structured),
        ("spanner", Some("path")) => form.set_spanner_mode(SpannerMode::ResourcePath),
        ("sqlite", Some("local")) => form.set_sqlite_uses_ssh(false),
        ("sqlite", Some("ssh")) => form.set_sqlite_uses_ssh(true),
        ("redis", Some("standalone")) => form.set_redis_mode(RedisMode::Standalone),
        ("redis", Some("sentinel")) => form.set_redis_mode(RedisMode::Sentinel),
        ("redis", Some("cluster")) => form.set_redis_mode(RedisMode::Cluster),
        ("mongodb", Some("form")) => form.set_mongo_use_url(false),
        ("mongodb", Some("url")) => form.set_mongo_use_url(true),
        ("elasticsearch", Some("direct")) => form.set_elasticsearch_mode(ElasticsearchMode::Direct),
        ("elasticsearch", Some("kibana")) => form.set_elasticsearch_mode(ElasticsearchMode::Kibana),
        (picker, Some(mode)) => panic!("unknown mode {picker}@{mode}"),
    }
    if let Some(kind) = text("hop") {
        if form.config.transport_layers.is_empty() {
            let layer = hop_layer(&kind);
            form.selected_transport_layer_id = Some(layer.id().to_string());
            form.config.transport_layers.push(layer);
        } else if let Some(TransportLayerConfig::Ssh(ssh)) = form.config.transport_layers.first_mut() {
            // sqlite@ssh already added its SSH layer; set its auth method.
            let TransportLayerConfig::Ssh(template) = hop_layer(&kind) else { panic!("sqlite@ssh has an SSH hop") };
            opts::apply_ssh_auth_method(ssh, Some(&template.auth_method));
        }
    }
    if flag("editing") {
        let mut saved = form.config.clone();
        saved.id = "connection-id".into();
        form = ConnectionForm::from_config(&saved, TimeoutInheritance { connect: true, query: true }, GLOBAL, true);
    }
    let ctx = RowContext {
        editing: flag("editing"),
        groups_exist: flag("groups"),
        has_database_info: flag("databaseInfo"),
        ..RowContext::default()
    };
    (form, ctx)
}

fn ids(value: &Value) -> Vec<String> {
    value.as_array().expect("row list").iter().map(|v| v.as_str().expect("row id").to_string()).collect()
}

#[test]
fn form_rows_match_vue_manifest() {
    let mut failures = Vec::new();
    for (name, variant) in variants() {
        let (form, ctx) = build(&variant["setup"]);
        for (tab, key) in TABS {
            let actual: Vec<String> = form_rows(&form, tab, &ctx).into_iter().map(str::to_string).collect();
            let expected = ids(&variant[key]);
            if actual != expected {
                failures.push(format!("{name} / {key}\n  vue:  {expected:?}\n  gpui: {actual:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn visible_tabs_match_vue_manifest() {
    let mut failures = Vec::new();
    for (name, variant) in variants() {
        let (form, _) = build(&variant["setup"]);
        let actual: Vec<&str> =
            visible_tabs(&form).into_iter().map(|tab| TABS.iter().find(|(t, _)| *t == tab).unwrap().1).collect();
        let expected = ids(&variant["tabs"]);
        if actual != expected {
            failures.push(format!("{name}: vue {expected:?}, gpui {actual:?}"));
        }
    }
    assert!(failures.is_empty(), "{} mismatches:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn selected_hop_follows_the_selected_layer() {
    let mut form = ConnectionForm::new_default(GLOBAL, true);
    assert_eq!(selected_hop(&form), None);
    let proxy = hop_layer("proxy");
    let key = hop_layer("ssh_key");
    form.config.transport_layers = vec![proxy, key.clone()];
    // No selection: the first layer (CD:2709).
    assert_eq!(selected_hop(&form), Some(HopKind::Proxy));
    form.selected_transport_layer_id = Some(key.id().to_string());
    assert_eq!(selected_hop(&form), Some(HopKind::SshKey));
}

/// The hop rows take the kind and the profile link from one layer, never a kind from one layer
/// and the link from another.
#[test]
fn hop_kind_and_profile_link_come_from_the_same_layer() {
    let mut form = ConnectionForm::new_default(GLOBAL, true);
    let proxy = hop_layer("proxy");
    let mut linked_ssh = hop_layer("ssh_key");
    if let TransportLayerConfig::Ssh(ssh) = &mut linked_ssh {
        ssh.profile_id = "profile-1".into();
    }
    form.config.transport_layers = vec![proxy.clone(), linked_ssh.clone()];
    let ctx = RowContext::default();
    let proxy_rows = [
        "connection.sshHops",
        "connection.sshHopName",
        "text:Type",
        "connection.proxyType",
        "connection.proxyHost",
        "connection.proxyUsername",
        "connection.proxyPassword",
        "hint:connection.sshTunnelTesting",
    ];
    // No selection, and a stale selected id: the first layer (the unlinked proxy).
    assert_eq!(form_rows(&form, ConfigTab::Transport, &ctx), proxy_rows);
    form.selected_transport_layer_id = Some("gone".into());
    assert_eq!(form_rows(&form, ConfigTab::Transport, &ctx), proxy_rows);
    // The linked SSH layer: managed hint, no SSH key fields.
    form.selected_transport_layer_id = Some(linked_ssh.id().to_string());
    assert_eq!(
        form_rows(&form, ConfigTab::Transport, &ctx),
        [
            "connection.sshHops",
            "connection.sshHopName",
            "connection.tunnelProfile",
            "hint:connection.tunnelProfileManaged",
            "hint:connection.sshTunnelTesting",
        ]
    );
    form.selected_transport_layer_id = Some(proxy.id().to_string());
    assert_eq!(form_rows(&form, ConfigTab::Transport, &ctx), proxy_rows);
}

#[test]
fn capability_sets_match_the_vue_helpers() {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture parses");
    let sets = &fixture["capabilitySets"];
    assert_eq!(ids(&sets["schemaAware"]), SCHEMA_AWARE_TYPES, "isSchemaAware drifted");
    assert_eq!(ids(&sets["driverManagement"]), DRIVER_MANAGEMENT_TYPES, "supportsDriverManagement drifted");
}

#[test]
fn profile_linked_hop_shows_managed_hint_instead_of_fields() {
    let mut form = ConnectionForm::new_default(GLOBAL, true);
    let mut layer = hop_layer("ssh_password");
    if let TransportLayerConfig::Ssh(ssh) = &mut layer {
        ssh.profile_id = "profile-1".into();
    }
    form.config.transport_layers.push(layer);
    let ctx = RowContext::default();
    // CD:8749-8794: name, profile select (a linked id shows it), managed hint; no Type or SSH fields.
    assert_eq!(
        form_rows(&form, ConfigTab::Transport, &ctx),
        vec![
            "connection.sshHops",
            "connection.sshHopName",
            "connection.tunnelProfile",
            "hint:connection.tunnelProfileManaged",
            "hint:connection.sshTunnelTesting",
        ]
    );
}

#[test]
fn saved_tunnel_profiles_show_the_profile_select() {
    let mut form = ConnectionForm::new_default(GLOBAL, true);
    form.config.transport_layers.push(hop_layer("proxy"));
    let ctx = RowContext { tunnel_profiles_exist: true, ..RowContext::default() };
    let rows = form_rows(&form, ConfigTab::Transport, &ctx);
    assert_eq!(&rows[..4], ["connection.sshHops", "connection.sshHopName", "connection.tunnelProfile", "text:Type"]);
}

#[test]
fn installed_agent_driver_hides_the_install_hint() {
    let mut form = ConnectionForm::new_default(GLOBAL, true);
    form.select_profile("oracle", false);
    let hint = "hint:connection.driverInstallHintPrefix";
    assert!(form_rows(&form, ConfigTab::Connection, &RowContext::default()).contains(&hint));
    let installed = RowContext { agent_driver_installed: true, ..RowContext::default() };
    assert!(!form_rows(&form, ConfigTab::Connection, &installed).contains(&hint));
    assert_eq!(agent_driver_install_key(&form).as_deref(), Some("oracle"));
    form.select_profile("cache", false);
    assert_eq!(agent_driver_install_key(&form).as_deref(), Some("cache"));
}
