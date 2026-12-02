//! The TLS/SSL tab (`ConnectionDialog.vue` CD:7919-8277) for the Lite types:
//!
//! - the "SSL/TLS" box (`tlsEnabled`, CD:3052) for every TLS type except the MySQL and native
//!   PostgreSQL families;
//! - Cassandra's truststore and keystore (CD:7965-8012);
//! - Redis "skip certificate verification" (`redisTlsInsecure`, CD:3136, CD:8014-8022);
//! - MySQL: cleartext password auth, TLS mode, CA and client certificate (CD:8085-8172) with
//!   `mysqlTlsModeFromParams` / `applyMysqlTlsMode` (CD:4317-4370) and
//!   `lib/database/mysqlConnectionOptions.ts`;
//! - native PostgreSQL: SSL mode, legacy TLS, server and client certificates (CD:8174-8260);
//! - ClickHouse / VictoriaMetrics: the CA certificate path (CD:8262-8276).
//!
//! The MySQL and PostgreSQL rows keep their state in `form.url_params`, as Vue's computed
//! getters and setters do (`getUrlParam` / `setUrlParam`, CD:4273-4315).

use crate::workspace::metrics::ds;
use gpui_kit::component::h_flex;
use gpui_kit::component::select::Select;
use gpui_kit::{div, prelude::*, AnyElement, Context, IntoElement, SharedString};

use super::super::dialog::ConnectionDialog;
use super::super::widgets::{
    checkbox_label, field_hint, form_label, form_row, help_icon, password_input, switch, text_input, CONTROL_RADIUS,
    INPUT_HEIGHT,
};
use super::{BrowseTarget, Field, SelectField};
use crate::connections::form::ConnectionForm;
use crate::connections::js;
use crate::connections::rules::supports_mysql_tls_options;
use crate::connections::type_options::{
    postgres_legacy_tls_enabled, postgres_tls_mode_for_form, search_params, set_postgres_legacy_tls_enabled,
};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::DbxTheme;

/// The MySQL TLS Mode options (CD:8098-8104): value and label key.
pub const MYSQL_TLS_MODES: [(&str, &str); 5] = [
    ("disabled", "connection.mysqlTlsModeDisabled"),
    ("preferred", "connection.mysqlTlsModePreferred"),
    ("required", "connection.mysqlTlsModeRequired"),
    ("verify_ca", "connection.mysqlTlsModeVerifyCa"),
    ("verify_identity", "connection.mysqlTlsModeVerifyIdentity"),
];

/// The PostgreSQL SSL mode options (CD:8181-8187).
pub const POSTGRES_SSL_MODES: [(&str, &str); 5] = [
    ("disable", "connection.postgresSslModeDisable"),
    ("prefer", "connection.postgresSslModePrefer"),
    ("require", "connection.postgresSslModeRequire"),
    ("verify-ca", "connection.postgresSslModeVerifyCa"),
    ("verify-full", "connection.postgresSslModeVerifyFull"),
];

/// Whether `shown` shows `value` for the certificate / key paths kept in `url_params`. Their
/// setters trim (`setUrlParam`), and Vue keeps the typed text (a trailing space while typing
/// `Application Support`) as long as the trimmed value does not change. `None` for the other
/// fields.
pub(super) fn shows_value(field: Field, shown: &str, value: &str) -> Option<bool> {
    match field {
        Field::MysqlClientCert
        | Field::MysqlClientKey
        | Field::PostgresRootCert
        | Field::PostgresClientCert
        | Field::PostgresClientKey => Some(js::trim(shown) == value),
        _ => None,
    }
}

/// `getUrlParam` CD:4273-4276.
pub fn get_url_param(params: Option<&str>, key: &str) -> String {
    search_params(params).get(key).unwrap_or_default().to_string()
}

/// `setUrlParam` CD:4298-4307: a trimmed value is set, an empty one deletes the key.
pub fn set_url_param(params: Option<&str>, key: &str, value: &str) -> String {
    let mut parsed = search_params(params);
    let value = js::trim(value);
    if value.is_empty() {
        parsed.delete(key);
    } else {
        parsed.set(key, value);
    }
    parsed.serialize()
}

/// `deleteUrlParams` CD:4309-4315.
fn delete_url_params(params: Option<&str>, keys: &[&str]) -> String {
    let mut parsed = search_params(params);
    for key in keys {
        parsed.delete(key);
    }
    parsed.serialize()
}

/// `mysqlTlsModeFromParams` CD:4317-4348.
pub fn mysql_tls_mode_from_params(params: Option<&str>, ssl: bool) -> &'static str {
    let mut ssl_mode = get_url_param(params, "ssl-mode");
    if ssl_mode.is_empty() {
        ssl_mode = get_url_param(params, "sslmode");
    }
    // `.replace("-", "_")` replaces the first dash only.
    match js::trim(&ssl_mode).to_lowercase().replacen('-', "_", 1).as_str() {
        "disabled" | "disable" => return "disabled",
        "preferred" | "prefer" => return "preferred",
        "required" | "require" => return "required",
        "verify_ca" => return "verify_ca",
        "verify_identity" => return "verify_identity",
        _ => {}
    }
    let value = |key: &str| js::trim(&get_url_param(params, key)).to_lowercase();
    let is_true = |v: &str| matches!(v, "true" | "1" | "yes" | "on");
    let (use_ssl, require_ssl, verify) = (value("useSSL"), value("requireSSL"), value("verifyServerCertificate"));
    if is_true(&verify) && (is_true(&use_ssl) || is_true(&require_ssl)) {
        return "verify_ca";
    }
    if is_true(&require_ssl) {
        return "required";
    }
    if matches!(use_ssl.as_str(), "false" | "0" | "no" | "off") {
        return "disabled";
    }
    if is_true(&use_ssl) {
        return "preferred";
    }
    let lower = |key: &str| get_url_param(params, key).to_lowercase();
    if !ssl && lower("require_ssl") != "true" {
        return "disabled";
    }
    if lower("verify_identity") == "true" {
        return "verify_identity";
    }
    if lower("verify_ca") == "true" {
        return "verify_ca";
    }
    "required"
}

/// `applyMysqlTlsMode` CD:4350-4370.
pub fn apply_mysql_tls_mode(params: Option<&str>, mode: &str) -> String {
    let keys = [
        "ssl-mode",
        "sslmode",
        "sslMode",
        "require_ssl",
        "verify_ca",
        "verify_identity",
        "useSSL",
        "requireSSL",
        "verifyServerCertificate",
    ];
    let next = delete_url_params(params, &keys);
    if mode == "disabled" || mode == "preferred" {
        return set_url_param(Some(&next), "ssl-mode", mode);
    }
    let next = set_url_param(Some(&next), "require_ssl", "true");
    let (verify_ca, verify_identity) = match mode {
        "required" => ("false", "false"),
        "verify_ca" => ("true", "false"),
        _ => ("true", "true"),
    };
    let next = set_url_param(Some(&next), "verify_ca", verify_ca);
    set_url_param(Some(&next), "verify_identity", verify_identity)
}

/// `allowcleartextpasswords` / `enable_cleartext_plugin` (`mysqlConnectionOptions.ts:1-2`).
fn is_mysql_cleartext_param(key: &str) -> bool {
    matches!(js::trim(key).to_lowercase().as_str(), "allowcleartextpasswords" | "enable_cleartext_plugin")
}

/// `mysqlCleartextPasswordAuthEnabled` (`mysqlConnectionOptions.ts:16-22`).
pub fn mysql_cleartext_password_auth_enabled(params: Option<&str>) -> bool {
    search_params(params).0.iter().any(|(key, value)| {
        is_mysql_cleartext_param(key) && matches!(js::trim(value).to_lowercase().as_str(), "true" | "1" | "yes" | "on")
    })
}

/// `setMysqlCleartextPasswordAuthEnabled` (`mysqlConnectionOptions.ts:24-32`).
pub fn set_mysql_cleartext_password_auth_enabled(params: Option<&str>, enabled: bool) -> String {
    let mut parsed = search_params(params);
    parsed.0.retain(|(key, _)| !is_mysql_cleartext_param(key));
    if enabled {
        parsed.set("enable_cleartext_plugin", "true");
    }
    parsed.serialize()
}

/// `mysqlTlsMode` (CD:3082).
pub(crate) fn mysql_tls_mode(form: &ConnectionForm) -> String {
    mysql_tls_mode_from_params(form.config.url_params.as_deref(), form.config.ssl).to_string()
}

/// `postgresTlsMode` (CD:3105).
pub(crate) fn postgres_tls_mode(form: &ConnectionForm) -> String {
    let params = form.config.url_params.as_deref();
    postgres_tls_mode_for_form(Some(&get_url_param(params, "sslmode")), form.config.ssl).to_string()
}

/// The `mysqlTlsMode` / `postgresTlsMode` setters (CD:3082-3111).
pub(crate) fn apply_select(form: &mut ConnectionForm, field: SelectField, value: &str) {
    let c = &mut form.config;
    let params = c.url_params.as_deref();
    match field {
        SelectField::MysqlTlsMode => {
            c.ssl = value != "preferred" && value != "disabled";
            c.url_params = Some(apply_mysql_tls_mode(params, value));
        }
        SelectField::PostgresSslMode => {
            c.ssl = value != "disable";
            c.url_params = Some(set_url_param(params, "sslmode", value));
        }
        _ => return,
    }
    form.sync_visible_object_filters();
}

pub(super) fn placeholder(field: Field, cx: &gpui_kit::App) -> Option<SharedString> {
    let key = match field {
        Field::CaCertPath => "connection.caCertPathPlaceholder",
        Field::MysqlClientCert => "connection.mysqlClientCertPlaceholder",
        Field::MysqlClientKey => "connection.mysqlClientKeyPlaceholder",
        Field::PostgresRootCert => "connection.postgresRootCertPlaceholder",
        Field::PostgresClientCert => "connection.postgresClientCertPlaceholder",
        Field::PostgresClientKey => "connection.postgresClientKeyPlaceholder",
        Field::CassandraTruststorePath => "connection.cassandraTruststorePlaceholder",
        Field::CassandraTruststorePassword => "connection.cassandraTruststorePassword",
        Field::CassandraKeystorePath => "connection.cassandraKeystorePlaceholder",
        Field::CassandraKeystorePassword => "connection.cassandraKeystorePassword",
        _ => return None,
    };
    Some(t(cx, key))
}

pub(super) fn value(form: &ConnectionForm, field: Field) -> Option<String> {
    let params = form.config.url_params.as_deref();
    let either = |a: &str, b: &str| {
        let first = get_url_param(params, a);
        if first.is_empty() {
            get_url_param(params, b)
        } else {
            first
        }
    };
    let tls = &form.cassandra_tls;
    Some(match field {
        Field::CaCertPath => form.config.ca_cert_path.clone(),
        Field::MysqlClientCert => either("ssl-cert", "sslcert"),
        Field::MysqlClientKey => either("ssl-key", "sslkey"),
        Field::PostgresRootCert => get_url_param(params, "sslrootcert"),
        Field::PostgresClientCert => get_url_param(params, "sslcert"),
        Field::PostgresClientKey => get_url_param(params, "sslkey"),
        Field::CassandraTruststorePath => tls.truststore_path.clone(),
        Field::CassandraTruststorePassword => tls.truststore_password.clone(),
        Field::CassandraKeystorePath => tls.keystore_path.clone(),
        Field::CassandraKeystorePassword => tls.keystore_password.clone(),
        _ => return None,
    })
}

pub(super) fn apply(form: &mut ConnectionForm, field: Field, value: &str) -> bool {
    let c = &mut form.config;
    let params = c.url_params.clone();
    let params = params.as_deref();
    let url_params = match field {
        Field::CaCertPath => {
            c.ca_cert_path = value.to_string();
            return true;
        }
        // `mysqlClientCertPath` / `mysqlClientKeyPath` setters (CD:3089-3102).
        Field::MysqlClientCert => set_url_param(Some(&set_url_param(params, "sslcert", "")), "ssl-cert", value),
        Field::MysqlClientKey => set_url_param(Some(&set_url_param(params, "sslkey", "")), "ssl-key", value),
        Field::PostgresRootCert => set_url_param(params, "sslrootcert", value),
        Field::PostgresClientCert => set_url_param(params, "sslcert", value),
        Field::PostgresClientKey => set_url_param(params, "sslkey", value),
        Field::CassandraTruststorePath => {
            form.cassandra_tls.truststore_path = value.to_string();
            return true;
        }
        Field::CassandraTruststorePassword => {
            form.cassandra_tls.truststore_password = value.to_string();
            return true;
        }
        Field::CassandraKeystorePath => {
            form.cassandra_tls.keystore_path = value.to_string();
            return true;
        }
        Field::CassandraKeystorePassword => {
            form.cassandra_tls.keystore_password = value.to_string();
            return true;
        }
        _ => return false,
    };
    c.url_params = Some(url_params);
    form.sync_visible_object_filters();
    true
}

impl ConnectionDialog {
    /// CD:8108/8111: the MySQL CA and client paths are disabled in `preferred` and `disabled`.
    pub fn mysql_tls_paths_disabled(&self) -> bool {
        matches!(mysql_tls_mode(&self.form).as_str(), "preferred" | "disabled")
    }

    /// The TLS/SSL rows; `None` for a row this tab does not draw.
    pub(crate) fn render_tls_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let small = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), true);
        let ssl = self.form.config.ssl;
        let db_type = self.form.config.db_type.as_str();
        let this = cx.entity().downgrade();
        let element = match row {
            "text:SSL/TLS" => {
                // CD:7921-7927.
                let control = checkbox_label(
                    "connection-tls-enabled",
                    ssl,
                    false,
                    false,
                    t(cx, "connection.sslEnable"),
                    theme,
                    move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.form.config.ssl = !ssl;
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, false, form_label("SSL/TLS".into(), true), control)
            }
            "connection.cassandraTruststore" | "connection.cassandraKeystore" => {
                // CD:7965-8012.
                let trust = row == "connection.cassandraTruststore";
                let (icon_name, path, password, target, browse_id, browse_key, hint) = if trust {
                    (
                        IconName::ShieldCheck,
                        Field::CassandraTruststorePath,
                        Field::CassandraTruststorePassword,
                        BrowseTarget::CassandraTruststore,
                        "connection-browse-cassandra-truststore",
                        "connection.cassandraTruststoreBrowse",
                        "connection.cassandraTruststoreHint",
                    )
                } else {
                    (
                        IconName::KeyRound,
                        Field::CassandraKeystorePath,
                        Field::CassandraKeystorePassword,
                        BrowseTarget::CassandraKeystore,
                        "connection-browse-cassandra-keystore",
                        "connection.cassandraKeystoreBrowse",
                        "connection.cassandraKeystoreHint",
                    )
                };
                let control = div()
                    .flex()
                    .flex_col()
                    .gap(ds(8.))
                    .child(self.path_control(path, target, browse_id, browse_key, !ssl, theme, cx))
                    .child(password_input(self.inputs.input(password)).disabled(!ssl).w_full())
                    .child(field_hint(t(cx, hint), theme));
                form_row(row, wide, true, super::icon_label(icon_name, t(cx, row), theme), control)
            }
            "connection.redisTlsInsecure" => {
                // CD:8014-8022: the box is disabled while `form.ssl` is off.
                let insecure =
                    get_url_param(self.form.config.url_params.as_deref(), "insecure").to_lowercase() == "true";
                let control = checkbox_label(
                    "connection-redis-tls-insecure",
                    insecure,
                    !ssl,
                    true,
                    t(cx, "connection.redisTlsInsecureHint"),
                    theme,
                    move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            let params = this.form.config.url_params.clone();
                            let value = if insecure { "" } else { "true" };
                            this.form.config.url_params = Some(set_url_param(params.as_deref(), "insecure", value));
                            this.form.sync_visible_object_filters();
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, true, small(row, cx), control)
            }
            "connection.mysqlCleartextPasswordAuth" => {
                // CD:8086-8094.
                let on = mysql_cleartext_password_auth_enabled(self.form.config.url_params.as_deref());
                let toggle = switch("connection-mysql-cleartext", on, theme, cx, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        let params = this.form.config.url_params.clone();
                        this.form.config.url_params =
                            Some(set_mysql_cleartext_password_auth_enabled(params.as_deref(), !on));
                        this.form.sync_visible_object_filters();
                        cx.notify();
                    });
                })
                .mt(ds(2.));
                let control = h_flex()
                    .items_start()
                    .justify_between()
                    .gap(ds(16.))
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(field_hint(t(cx, "connection.mysqlCleartextPasswordAuthHint"), theme)),
                    )
                    .child(toggle);
                form_row(row, wide, true, small(row, cx).pt(ds(8.)), control)
            }
            "connection.mysqlTlsMode" => {
                form_row(row, wide, false, small(row, cx), self.render_select(SelectField::MysqlTlsMode, false))
            }
            "connection.caCertPath" if supports_mysql_tls_options(db_type, Some(self.form.picker_value.as_str())) => {
                // CD:8108-8128.
                let disabled = self.mysql_tls_paths_disabled();
                let control = div()
                    .flex()
                    .flex_col()
                    .gap(ds(8.))
                    .child(self.path_control(
                        Field::CaCertPath,
                        BrowseTarget::CaCert,
                        "connection-browse-ca-cert",
                        "connection.caCertPathBrowse",
                        disabled,
                        theme,
                        cx,
                    ))
                    .child(field_hint(t(cx, "connection.mysqlCaCertHint"), theme));
                form_row(row, wide, true, super::icon_label(IconName::ShieldCheck, t(cx, row), theme), control)
            }
            "connection.caCertPath" => {
                // CD:8262-8276 (ClickHouse, VictoriaMetrics): disabled while `form.ssl` is off.
                let control = self.path_control(
                    Field::CaCertPath,
                    BrowseTarget::CaCert,
                    "connection-browse-ca-cert",
                    "connection.caCertPathBrowse",
                    !ssl,
                    theme,
                    cx,
                );
                form_row(row, wide, false, small(row, cx), control)
            }
            "connection.mysqlClientCert" => {
                // CD:8130-8170.
                let disabled = self.mysql_tls_paths_disabled();
                let control = div()
                    .flex()
                    .flex_col()
                    .gap(ds(8.))
                    .child(self.path_control(
                        Field::MysqlClientCert,
                        BrowseTarget::MysqlCert,
                        "connection-browse-mysql-cert",
                        "connection.mysqlClientCertBrowse",
                        disabled,
                        theme,
                        cx,
                    ))
                    .child(self.path_control(
                        Field::MysqlClientKey,
                        BrowseTarget::MysqlKey,
                        "connection-browse-mysql-key",
                        "connection.mysqlClientKeyBrowse",
                        disabled,
                        theme,
                        cx,
                    ))
                    .child(field_hint(t(cx, "connection.mysqlClientCertHint"), theme));
                form_row(row, wide, true, super::icon_label(IconName::KeyRound, t(cx, row), theme), control)
            }
            "connection.postgresSslMode" => {
                form_row(row, wide, false, small(row, cx), self.render_select(SelectField::PostgresSslMode, false))
            }
            "connection.postgresLegacyTls" => {
                // CD:8192-8200: the switch is disabled in `disable` mode.
                let disabled = postgres_tls_mode(&self.form) == "disable";
                let on = postgres_legacy_tls_enabled(self.form.config.url_params.as_deref());
                let toggle = switch("connection-postgres-legacy-tls", on, theme, cx, move |_, cx| {
                    if disabled {
                        return;
                    }
                    let _ = this.update(cx, |this, cx| {
                        let params = this.form.config.url_params.clone();
                        this.form.config.url_params = Some(set_postgres_legacy_tls_enabled(params.as_deref(), !on));
                        this.form.sync_visible_object_filters();
                        cx.notify();
                    });
                })
                .when(disabled, |toggle| toggle.opacity(0.5).cursor_default());
                let control = h_flex().gap(ds(8.)).child(toggle).child(help_icon(
                    "connection-postgres-legacy-tls-help",
                    t(cx, "connection.postgresLegacyTlsHint"),
                    theme,
                ));
                form_row(row, wide, false, small(row, cx), control)
            }
            "connection.postgresServerCert" => {
                // CD:8202-8222.
                let disabled = postgres_tls_mode(&self.form) == "disable";
                let control = div()
                    .flex()
                    .flex_col()
                    .gap(ds(8.))
                    .child(self.path_control(
                        Field::PostgresRootCert,
                        BrowseTarget::PostgresRoot,
                        "connection-browse-pg-root",
                        "connection.postgresRootCertBrowse",
                        disabled,
                        theme,
                        cx,
                    ))
                    .child(field_hint(t(cx, "connection.postgresRootCertHint"), theme));
                form_row(row, wide, true, super::icon_label(IconName::ShieldCheck, t(cx, row), theme), control)
            }
            "connection.postgresClientCert" => {
                // CD:8224-8259.
                let disabled = postgres_tls_mode(&self.form) == "disable";
                let control = div()
                    .flex()
                    .flex_col()
                    .gap(ds(8.))
                    .child(self.path_control(
                        Field::PostgresClientCert,
                        BrowseTarget::PostgresCert,
                        "connection-browse-pg-cert",
                        "connection.postgresClientCertBrowse",
                        disabled,
                        theme,
                        cx,
                    ))
                    .child(self.path_control(
                        Field::PostgresClientKey,
                        BrowseTarget::PostgresKey,
                        "connection-browse-pg-key",
                        "connection.postgresClientKeyBrowse",
                        disabled,
                        theme,
                        cx,
                    ))
                    .child(field_hint(t(cx, "connection.postgresClientCertHint"), theme));
                form_row(row, wide, true, super::icon_label(IconName::KeyRound, t(cx, row), theme), control)
            }
            _ => return None,
        };
        Some(element.into_any_element())
    }

    /// A select in a row: `SelectTrigger` 32 px (its `data-[size=default]:h-8` outranks the
    /// `h-9` class Vue passes), 4 px radius (CD:9361).
    pub(crate) fn render_select(&self, field: SelectField, disabled: bool) -> impl IntoElement {
        let select = Select::new(self.inputs.select(field)).disabled(disabled);
        let selector: SharedString = format!("connection-select-{field:?}").into();
        div()
            .debug_selector(move || selector.to_string())
            .w_full()
            .min_w_0()
            .child(Styled::h(select, ds(INPUT_HEIGHT)).w_full().rounded(ds(CONTROL_RADIUS)))
    }

    /// `flex items-center gap-1`: the path input (`flex-1`) and its Browse button.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn path_control(
        &self,
        field: Field,
        target: BrowseTarget,
        browse_id: &'static str,
        tooltip_key: &str,
        disabled: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let browse = super::super::widgets::browse_button(
            browse_id,
            t(cx, tooltip_key),
            disabled,
            theme,
            move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.browse(target, window, cx));
            },
        );
        h_flex()
            .w_full()
            .min_w_0()
            .gap(ds(4.))
            .child(div().flex_1().min_w_0().child(text_input(self.inputs.input(field)).disabled(disabled).w_full()))
            .child(browse)
    }
}
