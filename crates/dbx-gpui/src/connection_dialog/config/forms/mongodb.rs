//! MongoDB (CD:7049-7175, `lib/mongo/mongoConnectionOptions.ts`):
//!
//! - the driver mode Auto / Legacy (`mongoDriverMode` CD:3508-3514; Legacy is disabled while
//!   the connection uses OIDC) with the legacy hint, and the Form / URL buttons (`mongoUseUrl`);
//! - URL mode: the URL textarea (`form.connection_string`, a Keychain secret) and, for an OIDC
//!   URL, the browser sign-in hint under it (CD:7072-7084);
//! - Form mode: Host + Port, the SSL box (`forms/mod.rs`); with SSL on, allow invalid
//!   certificates, retryWrites and the CA file (CD:7098-7131); User, Password (hidden for
//!   OIDC), the default database, the auth database (`authSource`, disabled for OIDC), the
//!   auth mechanism select (CD:3478-3492), the OIDC hint and URL params.
//!
//! The TLS options, auth database and mechanism all live in `form.url_params`
//! (`mongoUrlParam` / `setMongoUrlParam`, URLSearchParams semantics).

use crate::workspace::metrics::ds;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, AnyElement, ClickEvent, Context, SharedString, Window};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{
    button_frame, button_pair, checkbox_label, form_label, form_row, help_icon, split_controls, text_input,
    ButtonVariant,
};
use super::super::{BrowseTarget, Field, SelectField};
use super::{muted_text, textarea, top_label, FormTextarea};
use crate::connections::form::ConnectionForm;
use crate::connections::submit::{is_mongo_legacy_driver_profile, mongo_connection_uses_oidc, set_mongo_url_param};
use crate::connections::type_options::search_params;
use crate::i18n::t;
use crate::theme::DbxTheme;

/// The MongoDB URL params placeholder (CD:7170).
pub const MONGO_URL_PARAMS_PLACEHOLDER: &str = "replicaSet=rs0&authSource=admin";

/// `mongoUrlParam` (`mongoConnectionOptions.ts:1-4`).
pub fn mongo_url_param(url_params: Option<&str>, key: &str) -> String {
    search_params(url_params).get(key).unwrap_or_default().to_string()
}

/// `mongoUrlParamIsTrue` (`mongoConnectionOptions.ts:31-35`).
pub fn mongo_url_param_is_true(url_params: Option<&str>, key: &str, default_value: bool) -> bool {
    let value = mongo_url_param(url_params, key);
    if value.is_empty() {
        return default_value;
    }
    matches!(value.to_lowercase().as_str(), "true" | "1" | "yes")
}

/// `setMongoUrlParamBoolean` (`mongoConnectionOptions.ts:37-42`): the default value removes
/// the key.
pub fn set_mongo_url_param_boolean(
    url_params: Option<&str>,
    key: &str,
    value: bool,
    default_when_enabled: bool,
) -> String {
    let params = url_params.unwrap_or_default();
    if value == default_when_enabled {
        return set_mongo_url_param(params, key, "");
    }
    set_mongo_url_param(params, key, if value { "true" } else { "false" })
}

/// `mongoAuthMechanism` getter (CD:3479).
pub fn mongo_auth_mechanism(form: &ConnectionForm) -> String {
    let mechanism = mongo_url_param(form.config.url_params.as_deref(), "authMechanism");
    if mechanism.is_empty() {
        "default".into()
    } else {
        mechanism
    }
}

/// `mongoAuthMechanism` setter (CD:3480-3491): OIDC clears the password, switches the driver to
/// Auto and sets `authSource=$external`; leaving OIDC drops that `$external`.
pub fn set_mongo_auth_mechanism(form: &mut ConnectionForm, value: &str) {
    let params = form.config.url_params.clone().unwrap_or_default();
    let previous = mongo_url_param(Some(&params), "authMechanism");
    let mut next = set_mongo_url_param(&params, "authMechanism", if value == "default" { "" } else { value });
    if value == "MONGODB-OIDC" {
        form.config.password.clear();
        form.set_mongo_driver_mode(false);
        next = set_mongo_url_param(&next, "authSource", "$external");
    } else if previous == "MONGODB-OIDC" && mongo_url_param(Some(&next), "authSource") == "$external" {
        next = set_mongo_url_param(&next, "authSource", "");
    }
    form.config.url_params = Some(next);
    form.sync_visible_object_filters();
}

/// `mongoUsesOidc` (CD:3493): the URL in URL mode, the URL params in Form mode.
pub fn mongo_uses_oidc(form: &ConnectionForm) -> bool {
    let c = &form.config;
    if form.mongo_use_url {
        mongo_connection_uses_oidc(None, c.connection_string.as_deref())
    } else {
        mongo_connection_uses_oidc(c.url_params.as_deref(), None)
    }
}

/// `mongoTlsAllowInvalidCertificates` setter (CD:3496-3500): also drops
/// `tlsAllowInvalidHostnames`, which the Rust driver rejects.
fn set_mongo_tls_allow_invalid_certificates(form: &mut ConnectionForm, value: bool) {
    let next =
        set_mongo_url_param_boolean(form.config.url_params.as_deref(), "tlsAllowInvalidCertificates", value, false);
    form.config.url_params = Some(set_mongo_url_param(&next, "tlsAllowInvalidHostnames", ""));
    form.sync_visible_object_filters();
}

/// `mongoRetryWrites` setter (CD:3504-3506): on is the default (no param).
fn set_mongo_retry_writes(form: &mut ConnectionForm, value: bool) {
    form.config.url_params =
        Some(set_mongo_url_param_boolean(form.config.url_params.as_deref(), "retryWrites", value, true));
    form.sync_visible_object_filters();
}

/// The auth database placeholder (CD:7146): `$external` for OIDC, else
/// `connection.authDatabasePlaceholder`.
pub(crate) fn auth_database_placeholder(form: &ConnectionForm, cx: &gpui_kit::App) -> SharedString {
    if mongo_auth_mechanism(form) == "MONGODB-OIDC" {
        "$external".into()
    } else {
        t(cx, "connection.authDatabasePlaceholder")
    }
}

impl ConnectionDialog {
    /// The MongoDB rows; `None` for a row the generic arms draw (User, Password).
    pub(crate) fn render_mongodb_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let label = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), false);
        let small = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), true);
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).w_full();
        let oidc_mechanism = mongo_auth_mechanism(&self.form) == "MONGODB-OIDC";
        let element = match row {
            "connection.driverMode" => {
                let control = self.render_mongo_driver_mode(theme, cx);
                form_row(row, wide, false, small(row, cx), control).into_any_element()
            }
            "connection.mode" => {
                let options: [(bool, SharedString); 2] =
                    [(false, t(cx, "connection.modeForm")), (true, SharedString::from("URL"))];
                let this = cx.entity().downgrade();
                let control = button_pair(
                    "connection-mongo-mode",
                    &options,
                    &self.form.mongo_use_url,
                    theme,
                    move |on, _, cx| {
                        let on = *on;
                        let _ = this.update(cx, |this, cx| {
                            this.form.set_mongo_use_url(on);
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, false, small(row, cx), control).into_any_element()
            }
            "text:URL" => {
                // `items-start`; the OIDC hint is `col-start-2 col-span-3` on the next grid row.
                let area = textarea(self.inputs.forms.textarea(FormTextarea::MongoUrl), 80.);
                let hint = mongo_uses_oidc(&self.form).then(|| {
                    muted_text(t(cx, "connection.oidcBrowserAuthHint"), theme)
                        .debug_selector(|| "connection-mongo-url-oidc-hint".into())
                });
                let control = v_flex().gap(ds(16.)).child(area).children(hint);
                form_row(row, wide, true, top_label("URL".into()), control).into_any_element()
            }
            "connection.host" => {
                let controls = split_controls(input(Field::Host, self), input(Field::Port, self));
                form_row(row, wide, false, label(row, cx), controls).into_any_element()
            }
            "connection.mongoTlsAllowInvalidCertificates" | "connection.mongoRetryWrites" => {
                // `items-start`: `<label class="col-span-3 flex items-start gap-2">`, the box at
                // `mt-0.5` and a `text-xs leading-5` hint.
                let invalid = row == "connection.mongoTlsAllowInvalidCertificates";
                let params = self.form.config.url_params.as_deref();
                let (id, checked, hint) = if invalid {
                    (
                        "connection-mongo-tls-allow-invalid",
                        mongo_url_param_is_true(params, "tlsAllowInvalidCertificates", false),
                        "connection.mongoTlsAllowInvalidCertificatesHint",
                    )
                } else {
                    (
                        "connection-mongo-retry-writes",
                        mongo_url_param_is_true(params, "retryWrites", true),
                        "connection.mongoRetryWritesHint",
                    )
                };
                let this = cx.entity().downgrade();
                let control = checkbox_label(id, checked, false, true, t(cx, hint), theme, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if invalid {
                            set_mongo_tls_allow_invalid_certificates(&mut this.form, !checked);
                        } else {
                            set_mongo_retry_writes(&mut this.form, !checked);
                        }
                        cx.notify();
                    });
                });
                form_row(row, wide, true, label(row, cx), control).into_any_element()
            }
            "connection.caCertPath" => {
                // CD:7117-7130: `flex items-center gap-1`, the input and the `h-9 w-9` browse button.
                let control = self.path_control(
                    Field::CaCertPath,
                    BrowseTarget::CaCert,
                    "connection-mongo-browse-ca-cert",
                    "connection.caCertPathBrowse",
                    false,
                    theme,
                    cx,
                );
                form_row(row, wide, false, label(row, cx), control).into_any_element()
            }
            "connection.defaultDatabase" => {
                form_row(row, wide, false, label(row, cx), input(Field::Database, self)).into_any_element()
            }
            "connection.authDatabase" => {
                let control = text_input(self.inputs.input(Field::MongoAuthDatabase)).disabled(oidc_mechanism).w_full();
                form_row(row, wide, false, label(row, cx), control).into_any_element()
            }
            "connection.authMechanism" => {
                let control = self.render_select(SelectField::MongoAuthMechanism, false);
                form_row(row, wide, false, label(row, cx), control).into_any_element()
            }
            "hint:connection.oidcBrowserAuthHint" => {
                // `grid items-start`: `<span />` and `<p class="col-span-3 text-xs
                // text-muted-foreground">`.
                let text = muted_text(t(cx, "connection.oidcBrowserAuthHint"), theme);
                form_row(row, wide, true, div(), text).into_any_element()
            }
            "connection.urlParams" => {
                self.set_input_placeholder(Field::UrlParams, MONGO_URL_PARAMS_PLACEHOLDER.into(), window, cx);
                form_row(row, wide, false, label(row, cx), input(Field::UrlParams, self)).into_any_element()
            }
            _ => return None,
        };
        Some(element)
    }

    /// CD:7050-7064: `Button size="sm"` Auto and Legacy (`variant` from `mongoDriverMode`,
    /// Legacy `:disabled="mongoUsesOidc"`), then the `CircleHelp` legacy hint.
    fn render_mongo_driver_mode(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let legacy = is_mongo_legacy_driver_profile(self.form.config.driver_profile.as_deref());
        let oidc = mongo_uses_oidc(&self.form);
        let options =
            [(false, t(cx, "connection.mongoDriverAuto"), false), (true, t(cx, "connection.mongoDriverLegacy"), oidc)];
        let buttons = options.into_iter().enumerate().map(|(ix, (value, text, disabled))| {
            let variant = if value == legacy { ButtonVariant::Default } else { ButtonVariant::Outline };
            let button = button_frame(
                SharedString::from(format!("connection-mongo-driver-mode-{ix}")),
                variant,
                disabled,
                theme,
            )
            .h(ds(28.))
            .px(ds(10.))
            .gap(ds(4.))
            .text_size(ds(12.8))
            .line_height(ds(16.))
            .child(text);
            if disabled {
                return button;
            }
            let this = cx.entity().downgrade();
            button.on_click(move |_: &ClickEvent, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.form.set_mongo_driver_mode(value);
                    cx.notify();
                });
            })
        });
        let buttons: Vec<_> = buttons.collect();
        h_flex().gap(ds(8.)).children(buttons).child(help_icon(
            "connection-mongo-legacy-help",
            t(cx, "connection.mongoLegacyHint"),
            theme,
        ))
    }
}
