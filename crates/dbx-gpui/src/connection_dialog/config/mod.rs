//! The config step body (`ConnectionDialog.vue`, CD:5991-8927): the tab strip (CD:5993-6001),
//! the scrolling form body of the current tab, and `render_row`, the one dispatch over
//! `form_rows(..)`, so the dialog cannot show a row Vue would hide.
//!
//! - Config step: `connection-config-step flex min-h-0 flex-1 flex-col gap-4 overflow-hidden`,
//!   `Tabs` `flex gap-2 flex-col`, the strip `flex items-center justify-between border-b pb-2`.
//! - `TabsList` (`components/ui/tabs/index.ts`): `h-8 rounded-md p-[3px] bg-muted w-fit`;
//!   `TabsTrigger.vue`: `flex-1 h-[calc(100%-1px)] px-1.5 py-0.5 text-sm font-medium border
//!   border-transparent text-foreground/60 hover:text-foreground`, active `bg-background
//!   text-foreground shadow-sm` (dark: `border-input bg-input/30`); both 4 px radius (CD:9373).
//! - Form body: `grid min-h-0 flex-1 gap-4 overflow-y-auto pt-4 pr-2 pb-6`, `align-content:
//!   start` (CD:9308); in the wide dialog `width: min(100%, 36rem); margin-inline: auto`
//!   (CD:9381).
//!
//! The inputs live in [`ConfigInputs`]. Each one writes its form field on change (Vue
//! `v-model`), and [`ConnectionDialog::sync_inputs`] pushes programmatic form changes (type
//! switch, URL apply, …) back before every frame. `set_value` emits no change event, so the two
//! never loop.

pub mod advanced_tab;
pub mod connection_tab;
pub mod forms;
pub mod tls_tab;
pub mod tunnel_tab;

use crate::workspace::metrics::{ds, ds_px, ds_px_cx};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use dbx_core::models::connection::TransportLayerConfig;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::select::{SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, Anchor, AnyElement, App, Bounds, BoxShadow, Context,
    Entity, FontWeight, Hsla, IntoElement, PathPromptOptions, Pixels, SharedString, Subscription, Window,
};

use super::dialog::ConnectionDialog;
use super::widgets::{form_label, form_row, CONTROL_RADIUS};
use crate::connections::form::ConnectionForm;
use crate::connections::form_rows::{form_rows, visible_tabs, ConfigTab, RowContext, RowId};
use crate::connections::rules::database_placeholder;
use crate::connections::url::connection_url_placeholder;
use crate::i18n::{t, t_args};
use crate::theme::{with_opacity, DbxTheme};

gpui_kit::actions!(connection_dialog, [ClosePopover]);

/// The key context of an open config-step popover (Esc closes the popover, not the dialog).
pub const POPOVER_CONTEXT: &str = "ConnectionDialogPopover";
/// CD:9382: the wide dialog's form body is at most `36rem` wide.
pub const WIDE_BODY_MAX: f32 = 576.;

/// Binds Esc inside a config-step popover.
pub fn init(cx: &mut App) {
    cx.bind_keys([gpui_kit::KeyBinding::new("escape", ClosePopover, Some(POPOVER_CONTEXT))]);
}

/// The text inputs bound to one form field each.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Field {
    /// `connectionUrlInput`.
    Url,
    Name,
    /// `customDriverName`.
    DriverName,
    Host,
    Port,
    User,
    Password,
    Database,
    UrlParams,
    InformixServer,
    /// `customColorInput || form.color`.
    CustomColor,
    // Advanced (advanced_tab.rs).
    /// `editGlobalConnectTimeoutSecs` / `editGlobalQueryTimeoutSecs`.
    GlobalConnectTimeout,
    ConnectTimeout,
    GlobalQueryTimeout,
    QueryTimeout,
    IdleTimeout,
    KeepaliveInterval,
    DocsNotesPath,
    // TLS/SSL (tls_tab.rs).
    CaCertPath,
    MysqlClientCert,
    MysqlClientKey,
    PostgresRootCert,
    PostgresClientCert,
    PostgresClientKey,
    CassandraTruststorePath,
    CassandraTruststorePassword,
    CassandraKeystorePath,
    CassandraKeystorePassword,
    // Tunnel / Proxy, the selected layer's fields (tunnel_tab.rs).
    HopName,
    SshHost,
    SshPort,
    SshUser,
    SshKeyPath,
    SshKeyPassphrase,
    SshPassword,
    SshAgentSockPath,
    SshConnectTimeout,
    ProxyHost,
    ProxyPort,
    ProxyUsername,
    ProxyPassword,
    HttpTunnelUrl,
    HttpTunnelToken,
    HttpTunnelConnectTimeout,
    // The special forms (forms/).
    /// SQLite `form.host` (`connection.filePath`).
    FilePath,
    /// `sqliteWorkerPath` (`dbx_sqlite_worker_path`).
    SqliteWorkerPath,
    /// SQLite `form.password` (`connection.sqliteCipherKey`).
    SqliteCipherKey,
    /// `oracleTnsAdminPath`.
    OracleTnsAdmin,
    SpannerProject,
    SpannerInstance,
    SpannerDatabase,
    /// `SpannerConnectionFields.vue` `resourcePath` (`form.database`).
    SpannerResourcePath,
    /// JDBC `form.connection_string`.
    JdbcUrl,
    /// JDBC `form.username` (placeholder `sa`).
    JdbcUser,
    JdbcDriverClass,
    /// Redis `form.username` (placeholder `default`).
    RedisUser,
    /// Redis `form.password` (placeholder `connection.databasePlaceholder`).
    RedisPassword,
    RedisSentinelMaster,
    RedisSentinelUser,
    RedisSentinelPassword,
    RedisKeySeparator,
    /// DynamoDB `form.host` (placeholder `dynamodb.us-east-1.amazonaws.com`).
    DynamoEndpoint,
    /// DynamoDB `form.database`.
    DynamoRegion,
    /// DynamoDB `form.connection_string`.
    DynamoSessionToken,
    /// `mongoAuthDatabase` (the `authSource` URL param).
    MongoAuthDatabase,
    /// `elasticsearchKibanaBasePath`.
    EsKibanaBasePath,
    /// `elasticsearchConnectivityCheckPath`.
    EsConnectivityCheckPath,
    /// `elasticsearchIndexGroupingPattern`.
    EsIndexGroupingPattern,
    /// `victoriaMetricsApiPath`.
    VmApiPath,
    /// `victoriaMetricsLookback`.
    VmLookback,
}

const FIELDS: &[Field] = &[
    Field::Url,
    Field::Name,
    Field::DriverName,
    Field::Host,
    Field::Port,
    Field::User,
    Field::Password,
    Field::Database,
    Field::UrlParams,
    Field::InformixServer,
    Field::CustomColor,
    Field::GlobalConnectTimeout,
    Field::ConnectTimeout,
    Field::GlobalQueryTimeout,
    Field::QueryTimeout,
    Field::IdleTimeout,
    Field::KeepaliveInterval,
    Field::DocsNotesPath,
    Field::CaCertPath,
    Field::MysqlClientCert,
    Field::MysqlClientKey,
    Field::PostgresRootCert,
    Field::PostgresClientCert,
    Field::PostgresClientKey,
    Field::CassandraTruststorePath,
    Field::CassandraTruststorePassword,
    Field::CassandraKeystorePath,
    Field::CassandraKeystorePassword,
    Field::HopName,
    Field::SshHost,
    Field::SshPort,
    Field::SshUser,
    Field::SshKeyPath,
    Field::SshKeyPassphrase,
    Field::SshPassword,
    Field::SshAgentSockPath,
    Field::SshConnectTimeout,
    Field::ProxyHost,
    Field::ProxyPort,
    Field::ProxyUsername,
    Field::ProxyPassword,
    Field::HttpTunnelUrl,
    Field::HttpTunnelToken,
    Field::HttpTunnelConnectTimeout,
    Field::FilePath,
    Field::SqliteWorkerPath,
    Field::SqliteCipherKey,
    Field::OracleTnsAdmin,
    Field::SpannerProject,
    Field::SpannerInstance,
    Field::SpannerDatabase,
    Field::SpannerResourcePath,
    Field::JdbcUrl,
    Field::JdbcUser,
    Field::JdbcDriverClass,
    Field::RedisUser,
    Field::RedisPassword,
    Field::RedisSentinelMaster,
    Field::RedisSentinelUser,
    Field::RedisSentinelPassword,
    Field::RedisKeySeparator,
    Field::DynamoEndpoint,
    Field::DynamoRegion,
    Field::DynamoSessionToken,
    Field::MongoAuthDatabase,
    Field::EsKibanaBasePath,
    Field::EsConnectivityCheckPath,
    Field::EsIndexGroupingPattern,
    Field::VmApiPath,
    Field::VmLookback,
];

/// The masked (`PasswordInput`) fields.
fn is_masked(field: Field) -> bool {
    matches!(
        field,
        Field::Password
            | Field::CassandraTruststorePassword
            | Field::CassandraKeystorePassword
            | Field::SshKeyPassphrase
            | Field::SshPassword
            | Field::ProxyPassword
            | Field::HttpTunnelToken
            | Field::SqliteCipherKey
            | Field::RedisPassword
            | Field::RedisSentinelPassword
            | Field::DynamoSessionToken
    )
}

/// How a `v-model.number` input reads an emptied text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EmptyNumber {
    /// The field holds 0 (`Number("")`).
    Zero,
    /// The field takes its default when submitted (`normalizeConnectTimeoutSecs("")`); the
    /// input stays empty meanwhile.
    Default,
}

fn number_input(field: Field) -> Option<EmptyNumber> {
    match field {
        Field::Port
        | Field::IdleTimeout
        | Field::KeepaliveInterval
        | Field::SshPort
        | Field::SshConnectTimeout
        | Field::ProxyPort
        | Field::HttpTunnelConnectTimeout => Some(EmptyNumber::Zero),
        Field::GlobalConnectTimeout | Field::ConnectTimeout | Field::GlobalQueryTimeout | Field::QueryTimeout => {
            Some(EmptyNumber::Default)
        }
        _ => None,
    }
}

/// A typed whole number; `None` for an empty text or one that is not a number.
pub(crate) fn parse_number(value: &str) -> Option<u64> {
    value.trim().parse().ok()
}

/// Whether the input text `shown` already shows the field's value `value`.
fn shows_value(field: Field, shown: &str, value: &str) -> bool {
    if let Some(shows) = forms::shows_value(field, shown, value).or_else(|| tls_tab::shows_value(field, shown, value)) {
        return shows;
    }
    match number_input(field) {
        None => shown == value,
        Some(empty) => match parse_number(shown) {
            Some(n) => parse_number(value) == Some(n),
            None if shown.trim().is_empty() => empty == EmptyNumber::Default || value == "0",
            None => false,
        },
    }
}

/// The static placeholder of a field (the form-dependent ones are set in `sync_inputs`).
fn static_placeholder(field: Field, cx: &App) -> Option<SharedString> {
    let key = match field {
        Field::Name => "connection.namePlaceholder",
        Field::DriverName => "connection.driverNamePlaceholder",
        Field::CustomColor => "connection.customColorPlaceholder",
        Field::InformixServer => return Some("ol_informix1170".into()),
        _ => {
            return advanced_tab::placeholder(field, cx)
                .or_else(|| tls_tab::placeholder(field, cx))
                .or_else(|| tunnel_tab::placeholder(field, cx))
                .or_else(|| forms::placeholder(field, cx))
        }
    };
    Some(t(cx, key))
}

/// What the input shows for `field`.
fn field_value(form: &ConnectionForm, field: Field) -> String {
    let c = &form.config;
    if let Some(value) = advanced_tab::value(form, field)
        .or_else(|| tls_tab::value(form, field))
        .or_else(|| tunnel_tab::value(form, field))
        .or_else(|| forms::value(form, field))
    {
        return value;
    }
    match field {
        Field::Url => form.url_input.clone(),
        Field::Name => c.name.clone(),
        Field::DriverName => form.custom_driver_name.clone(),
        Field::Host => c.host.clone(),
        Field::Port => c.port.to_string(),
        Field::User => c.username.clone(),
        Field::Password => c.password.clone(),
        Field::Database => c.database.clone().unwrap_or_default(),
        Field::UrlParams => c.url_params.clone().unwrap_or_default(),
        Field::InformixServer => c.informix_server.clone(),
        Field::CustomColor => {
            if form.custom_color_input.is_empty() {
                c.color.clone().unwrap_or_default()
            } else {
                form.custom_color_input.clone()
            }
        }
        // Drawn by the tab modules above.
        _ => String::new(),
    }
}

/// `v-model.number` on the Port input: an empty input is 0, text that is not a port is ignored.
fn parse_port(value: &str) -> Option<u16> {
    let value = value.trim();
    if value.is_empty() {
        return Some(0);
    }
    value.parse().ok()
}

/// Writes a typed `value` into the form (the `v-model` and `@input` handlers of each input).
pub(crate) fn apply_field(form: &mut ConnectionForm, field: Field, value: &str) {
    if advanced_tab::apply(form, field, value)
        || tls_tab::apply(form, field, value)
        || tunnel_tab::apply(form, field, value)
        || forms::apply(form, field, value)
    {
        return;
    }
    let c = &mut form.config;
    match field {
        Field::Url => form.url_input = value.to_string(),
        Field::Name => c.name = value.to_string(),
        Field::DriverName => form.set_custom_driver_name(value),
        Field::Host => {
            c.host = value.to_string();
            form.sync_visible_object_filters();
        }
        Field::Port => {
            // `@input="markSqlServerPortExplicit"` (CD:7515).
            if let Some(port) = parse_port(value) {
                form.set_port(port);
            }
        }
        Field::User => form.set_username(value),
        Field::Password => c.password = value.to_string(),
        Field::Database => {
            // `v-model="form.database"`: an emptied input keeps "", not null.
            c.database = Some(value.to_string());
            form.sync_visible_object_filters();
        }
        Field::UrlParams => {
            c.url_params = Some(value.to_string());
            form.sync_visible_object_filters();
        }
        Field::InformixServer => c.informix_server = value.to_string(),
        // `handleCustomColorInput` → `applyCustomColor` (CD:1105-1121).
        Field::CustomColor => {
            c.color = Some(value.to_string());
            form.custom_color_input = value.to_string();
        }
        _ => {}
    }
}

/// The selects of the TLS, Tunnel / Proxy and Advanced tabs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SelectField {
    /// `mysqlTlsMode` (CD:8094).
    MysqlTlsMode,
    /// `postgresTlsMode` (CD:8176).
    PostgresSslMode,
    /// `form.redis_scan_page_size` (CD:8660).
    RedisScanPageSize,
    /// `selectedLayerProfileId || 'custom'` (CD:8757).
    TunnelProfile,
    /// `selectedTransportLayer.type` (CD:8783).
    HopType,
    /// `selectedSshLayer.auth_method || 'password'` (CD:8808).
    SshAuthMethod,
    /// `selectedProxyLayer.proxy_type || 'socks5'` (CD:8869).
    ProxyType,
    /// `mongoAuthMechanism` (CD:7150).
    MongoAuthMechanism,
}

const SELECT_FIELDS: [SelectField; 8] = [
    SelectField::MysqlTlsMode,
    SelectField::PostgresSslMode,
    SelectField::RedisScanPageSize,
    SelectField::TunnelProfile,
    SelectField::HopType,
    SelectField::SshAuthMethod,
    SelectField::ProxyType,
    SelectField::MongoAuthMechanism,
];

/// A `SelectItem`: its value and label.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: SharedString,
    pub label: SharedString,
}

impl SelectItem for Choice {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &SharedString {
        &self.value
    }
}

pub(crate) type ChoiceSelect = Entity<SelectState<Vec<Choice>>>;

/// The fixed options of a select (the tunnel profiles are set by `sync_selects`).
fn select_choices(field: SelectField, cx: &App) -> Vec<Choice> {
    let keyed = |options: &[(&str, &str)]| {
        options.iter().map(|(value, key)| Choice { value: (*value).into(), label: t(cx, key) }).collect()
    };
    let literal = |options: &[(&str, SharedString)]| {
        options.iter().map(|(value, label)| Choice { value: (*value).into(), label: label.clone() }).collect()
    };
    match field {
        SelectField::MysqlTlsMode => keyed(&tls_tab::MYSQL_TLS_MODES),
        SelectField::PostgresSslMode => keyed(&tls_tab::POSTGRES_SSL_MODES),
        SelectField::RedisScanPageSize => advanced_tab::REDIS_SCAN_PAGE_SIZE_OPTIONS
            .iter()
            .map(|size| {
                let count = size.to_string();
                let label = t_args(cx, "settings.redisScanPageSizeOption", &[("count", &count)]);
                Choice { value: count.into(), label }
            })
            .collect(),
        SelectField::TunnelProfile => tunnel_tab::profile_choices(&[], cx),
        SelectField::HopType => literal(&[
            ("ssh", "SSH".into()),
            ("proxy", "Proxy".into()),
            ("http_tunnel", t(cx, "connection.httpTunnel")),
        ]),
        SelectField::SshAuthMethod => keyed(&tunnel_tab::SSH_AUTH_METHODS),
        SelectField::ProxyType => literal(&[("socks5", "SOCKS5".into()), ("http", "HTTP CONNECT".into())]),
        SelectField::MongoAuthMechanism => literal(&[
            ("default", t(cx, "connection.authMechanismDefault")),
            ("SCRAM-SHA-1", "SCRAM-SHA-1".into()),
            ("SCRAM-SHA-256", "SCRAM-SHA-256".into()),
            ("MONGODB-OIDC", "MONGODB-OIDC".into()),
        ]),
    }
}

/// The config step's inputs (one entity per bound field), the note textarea and the selects.
pub(crate) struct ConfigInputs {
    inputs: Vec<(Field, Entity<InputState>)>,
    pub(crate) note: Entity<TextareaState>,
    /// The form-dependent placeholders last set (URL, Database, URL params).
    placeholders: HashMap<Field, SharedString>,
    /// Each select and the options it was last given.
    selects: Vec<(SelectField, ChoiceSelect)>,
    choices: HashMap<SelectField, Vec<Choice>>,
    /// The special forms' textareas and state (forms/).
    pub(crate) forms: forms::FormInputs,
}

impl ConfigInputs {
    pub(crate) fn new(
        form: &ConnectionForm,
        window: &mut Window,
        cx: &mut Context<ConnectionDialog>,
    ) -> (ConfigInputs, Vec<Subscription>) {
        let mut subscriptions = Vec::new();
        let mut inputs = Vec::new();
        for &field in FIELDS {
            let placeholder = static_placeholder(field, cx);
            let value = field_value(form, field);
            let input = cx.new(|cx| {
                let state = InputState::new(window, cx).masked(is_masked(field)).default_value(value);
                match placeholder {
                    Some(placeholder) => state.placeholder(placeholder),
                    None => state,
                }
            });
            subscriptions.push(cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => {
                        let value = input.read(cx).value().to_string();
                        apply_field(&mut this.form, field, &value);
                        cx.notify();
                    }
                    // `@keydown.enter.prevent="applyConnectionUrl"` (CD:6008).
                    InputEvent::PressEnter { .. } if field == Field::Url => this.apply_connection_url(window, cx),
                    InputEvent::Focus if field == Field::SshHost => {
                        this.ssh_host_focused = true;
                        cx.notify();
                    }
                    // The SSH host's `@change` (blur or Enter): the `~/.ssh/config` prefill.
                    InputEvent::Blur | InputEvent::PressEnter { .. } if field == Field::SshHost => {
                        if matches!(event, InputEvent::Blur) {
                            this.ssh_host_focused = false;
                        }
                        this.apply_ssh_config_prefill(cx)
                    }
                    _ => {}
                }
            }));
            inputs.push((field, input));
        }
        let note_placeholder = t(cx, "connection.notePlaceholder");
        let note_value = form.config.note.clone();
        let note = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(1, 1000).placeholder(note_placeholder).default_value(note_value)
        });
        subscriptions.push(cx.subscribe(&note, |this, note, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.form.config.note = note.read(cx).value().to_string();
                cx.notify();
            }
        }));
        let mut selects = Vec::new();
        let mut all_choices = HashMap::new();
        for field in SELECT_FIELDS {
            let choices = select_choices(field, cx);
            all_choices.insert(field, choices.clone());
            let select = cx.new(|cx| SelectState::new(choices, None, window, cx));
            subscriptions.push(cx.subscribe_in(
                &select,
                window,
                move |this, _, event: &SelectEvent<Vec<Choice>>, window, cx| {
                    if let SelectEvent::Confirm(Some(value)) = event {
                        this.on_select(field, value, window, cx);
                    }
                },
            ));
            selects.push((field, select));
        }
        let forms = forms::FormInputs::new(form, window, cx, &mut subscriptions);
        (
            ConfigInputs { inputs, note, placeholders: HashMap::new(), selects, choices: all_choices, forms },
            subscriptions,
        )
    }

    pub(crate) fn input(&self, field: Field) -> &Entity<InputState> {
        &self.inputs.iter().find(|(f, _)| *f == field).expect("every field has an input").1
    }

    pub(crate) fn select(&self, field: SelectField) -> &ChoiceSelect {
        &self.selects.iter().find(|(f, _)| *f == field).expect("every select field has a select").1
    }
}

/// `Label :class="connectionLabelSmallPaddedClass"` holding `<span class="inline-flex
/// items-center justify-end gap-1">` with a 14 px icon (`ShieldCheck` / `KeyRound` /
/// `ShieldAlert`) and the text.
pub(crate) fn icon_label(name: crate::icons::IconName, text: SharedString, theme: &DbxTheme) -> gpui_kit::Div {
    h_flex()
        .pt(ds(8.))
        .gap(ds(4.))
        .text_size(ds(12.))
        .line_height(ds(12.))
        .font_weight(FontWeight::MEDIUM)
        .child(super::widgets::icon(name, 14., theme.foreground))
        .child(text)
}

/// A file a Browse button fills (CD:5481-5607).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BrowseTarget {
    /// `browseSshKeyPath`: the key of the layer selected when the button was clicked.
    SshKey,
    /// `browseCaCertPath`.
    CaCert,
    /// `browseMysqlTlsFile`.
    MysqlCert,
    MysqlKey,
    /// `browsePostgresTlsFile`.
    PostgresRoot,
    PostgresCert,
    PostgresKey,
    /// `browseCassandraStore`.
    CassandraTruststore,
    CassandraKeystore,
}

impl BrowseTarget {
    fn field(self) -> Field {
        match self {
            BrowseTarget::SshKey => Field::SshKeyPath,
            BrowseTarget::CaCert => Field::CaCertPath,
            BrowseTarget::MysqlCert => Field::MysqlClientCert,
            BrowseTarget::MysqlKey => Field::MysqlClientKey,
            BrowseTarget::PostgresRoot => Field::PostgresRootCert,
            BrowseTarget::PostgresCert => Field::PostgresClientCert,
            BrowseTarget::PostgresKey => Field::PostgresClientKey,
            BrowseTarget::CassandraTruststore => Field::CassandraTruststorePath,
            BrowseTarget::CassandraKeystore => Field::CassandraKeystorePath,
        }
    }
}

/// A config-step popover (Reka `Popover`): the custom colour and the database information.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfigPopover {
    CustomColor,
    DatabaseInfo,
}

/// Where each popover's trigger was last painted (the popover anchors to it).
#[derive(Clone, Default)]
pub(crate) struct PopoverAnchors {
    pub(crate) custom_color: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) database_info: Rc<Cell<Bounds<Pixels>>>,
}

impl PopoverAnchors {
    fn of(&self, popover: ConfigPopover) -> &Rc<Cell<Bounds<Pixels>>> {
        match popover {
            ConfigPopover::CustomColor => &self.custom_color,
            ConfigPopover::DatabaseInfo => &self.database_info,
        }
    }
}

/// `shadow-md ring-1 ring-foreground/10`: the ring is a 1 px spread outside the box (it takes
/// no layout space), under Tailwind's two `shadow-md` layers.
fn popover_shadow(theme: &DbxTheme, cx: &App) -> Vec<BoxShadow> {
    let black = |alpha: f32| Hsla::from(gpui_kit::Rgba { r: 0., g: 0., b: 0., a: alpha });
    vec![
        BoxShadow::new(px(0.), ds_px_cx(4., cx), black(0.1))
            .blur_radius(ds_px_cx(6., cx))
            .spread_radius(ds_px_cx(-1., cx)),
        BoxShadow::new(px(0.), ds_px_cx(2., cx), black(0.1))
            .blur_radius(ds_px_cx(4., cx))
            .spread_radius(ds_px_cx(-2., cx)),
        BoxShadow::new(px(0.), px(0.), Hsla::from(with_opacity(theme.foreground, 0.1))).spread_radius(ds_px_cx(1., cx)),
    ]
}

/// A canvas over its parent (a popover trigger with a 1 px border) that records the trigger's
/// border box into `cell`.
pub(crate) fn bounds_probe(cell: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    let cell = cell.clone();
    let edge = ds(-1.);
    canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {})
        .absolute()
        .top(edge)
        .left(edge)
        .right(edge)
        .bottom(edge)
}

impl ConnectionDialog {
    /// Pushes the form values the inputs do not show yet (a programmatic change) into them, and
    /// refreshes the placeholders that depend on the type.
    pub(crate) fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for &field in FIELDS {
            let input = self.inputs.input(field).clone();
            let shown = input.read(cx).value().to_string();
            let value = field_value(&self.form, field);
            if !shows_value(field, &shown, &value) {
                input.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        self.sync_selects(window, cx);
        self.sync_form_inputs(window, cx);
        let note = self.inputs.note.clone();
        if note.read(cx).value().as_ref() != self.form.config.note {
            let value = self.form.config.note.clone();
            note.update(cx, |note, cx| note.set_value(value, window, cx));
        }
        let c = &self.form.config;
        let url_placeholder: SharedString =
            connection_url_placeholder(c.db_type.as_str(), c.driver_profile.as_deref()).into();
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let database_placeholder: SharedString = database_placeholder(
            c.db_type.as_str(),
            c.oracle_connection_type.as_deref(),
            &self.form.picker_value,
            &translate,
        )
        .into();
        for (field, placeholder) in [(Field::Url, url_placeholder), (Field::Database, database_placeholder)] {
            self.set_input_placeholder(field, placeholder, window, cx);
        }
    }

    /// Sets a placeholder that depends on the form, only when it changed (setting it notifies the
    /// input, which would redraw every frame).
    pub(crate) fn set_input_placeholder(
        &mut self,
        field: Field,
        placeholder: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inputs.placeholders.get(&field) == Some(&placeholder) {
            return;
        }
        self.inputs.placeholders.insert(field, placeholder.clone());
        self.inputs.input(field).update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
    }

    /// The `RowContext` the template conditions read outside the form.
    pub(crate) fn row_context(&self) -> RowContext {
        RowContext {
            editing: self.is_editing(),
            groups_exist: !self.group.options.is_empty(),
            has_database_info: true,
            tunnel_profiles_exist: !self.visible_tunnel_profiles().is_empty(),
            // `agentDrivers` (CD:741) is Driver Manager state, a later phase: no agent driver is
            // known to be installed, so the install hint shows where Vue shows it uninstalled.
            agent_driver_installed: false,
        }
    }

    /// The rows of the current tab, in order (`form_rows`).
    pub fn config_rows(&self) -> Vec<RowId> {
        form_rows(&self.form, self.config_tab, &self.row_context())
    }

    /// `v-model="configTab"`.
    pub(crate) fn set_config_tab(&mut self, tab: ConfigTab, cx: &mut Context<Self>) {
        self.config_tab = tab;
        self.popover = None;
        cx.notify();
    }

    /// The config step: the tab strip and the current tab's form body.
    pub(crate) fn render_config_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let tabs = visible_tabs(&self.form);
        if !tabs.contains(&self.config_tab) {
            self.config_tab = ConfigTab::Connection;
        }
        let wide = super::dialog::uses_wide_config(&self.form);
        let rows: Vec<AnyElement> =
            self.config_rows().into_iter().map(|row| self.render_row(row, wide, &theme, window, cx)).collect();
        // `connection-form-body grid min-h-0 flex-1 scroll-pb-6 gap-4 overflow-y-auto pt-4 pr-2
        // pb-6`; wide: `width: min(100%, 36rem); margin-inline: auto`.
        let body = v_flex()
            .id("connection-form-body")
            .debug_selector(|| "connection-form-body".into())
            .w_full()
            .when(wide, |body| body.max_w(ds(WIDE_BODY_MAX)))
            .flex_grow(1.)
            .min_h_0()
            .overflow_y_scroll()
            .gap(ds(16.))
            .pt(ds(16.))
            .pr(ds(8.))
            .pb(ds(24.))
            .children(rows);
        v_flex()
            .debug_selector(|| "connection-config-step".into())
            .flex_grow(1.)
            .min_h_0()
            .overflow_hidden()
            .gap(ds(8.))
            .child(self.render_tab_strip(&tabs, &theme, cx))
            .child(v_flex().flex_grow(1.).min_h_0().items_center().overflow_hidden().child(body))
            .children(self.render_popover(&theme, window, cx))
            .into_any_element()
    }

    /// CD:5994-6000.
    fn render_tab_strip(&self, tabs: &[ConfigTab], theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let triggers = tabs.iter().map(|tab| {
            let tab = *tab;
            let (key, id) = match tab {
                ConfigTab::Connection => ("connection.basicTab", "connection-tab-connection"),
                ConfigTab::Tls => ("connection.tlsTab", "connection-tab-tls"),
                ConfigTab::Transport => ("connection.sshTunnel", "connection-tab-transport"),
                ConfigTab::Advanced => ("connection.advancedTab", "connection-tab-advanced"),
            };
            let active = tab == self.config_tab;
            let hover = theme.foreground;
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .flex_grow(1.)
                .h(ds(25.))
                .px(ds(6.))
                .py(ds(2.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(ds(CONTROL_RADIUS))
                .border_1()
                .text_size(ds(14.))
                .line_height(ds(20.))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .cursor_pointer()
                .map(|trigger| match (active, theme.dark) {
                    (true, false) => trigger.border_color(gpui_kit::rgba(0x00000000)).bg(theme.background).shadow_sm(),
                    (true, true) => trigger.border_color(theme.input).bg(with_opacity(theme.input, 0.3)),
                    (false, _) => trigger.border_color(gpui_kit::rgba(0x00000000)),
                })
                .map(|trigger| match (active, theme.dark) {
                    (true, _) => trigger.text_color(theme.foreground),
                    (false, true) => trigger.text_color(theme.muted_foreground).hover(move |s| s.text_color(hover)),
                    (false, false) => {
                        trigger.text_color(with_opacity(theme.foreground, 0.6)).hover(move |s| s.text_color(hover))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| this.set_config_tab(tab, cx)))
                .child(t(cx, key))
        });
        h_flex()
            .debug_selector(|| "connection-tab-strip".into())
            .flex_shrink_0()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .pb(ds(8.))
            .child(
                h_flex()
                    .debug_selector(|| "connection-tab-list".into())
                    .h(ds(32.))
                    .p(ds(3.))
                    .rounded(ds(CONTROL_RADIUS))
                    .bg(theme.muted)
                    .text_color(theme.muted_foreground)
                    .children(triggers),
            )
    }

    /// One row of the current tab. Rows of tabs and types later tasks build render as their
    /// label only, so the row order stays the Vue order meanwhile.
    fn render_row(
        &mut self,
        row: RowId,
        wide: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element = match self.config_tab {
            ConfigTab::Connection => self.render_connection_row(row, wide, theme, window, cx),
            ConfigTab::Tls => self.render_tls_row(row, wide, theme, cx),
            ConfigTab::Transport => self.render_transport_row(row, wide, theme, cx),
            ConfigTab::Advanced => self.render_advanced_row(row, wide, theme, cx),
        };
        if let Some(element) = element {
            return element;
        }
        let label = match row.split_once(':') {
            Some(("text", text)) => SharedString::from(text.to_string()),
            Some(_) => SharedString::default(),
            None => t(cx, row),
        };
        form_row(row, wide, false, form_label(label, false), div()).into_any_element()
    }

    /// Opens (or, from its own trigger, closes) `popover`.
    pub(crate) fn toggle_popover(&mut self, popover: ConfigPopover, window: &mut Window, cx: &mut Context<Self>) {
        if self.popover == Some(popover) {
            self.close_popover(window, cx);
            return;
        }
        self.popover = Some(popover);
        self.popover_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.popover.take().is_some() {
            if self.popover_focus.contains_focused(window, cx) || window.focused(cx).is_none() {
                self.focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn on_close_popover(&mut self, _: &ClosePopover, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popover(window, cx);
    }

    /// The open popover, anchored to its trigger: `PopoverContent` `bg-popover rounded-md
    /// shadow-md ring-1 ring-foreground/10`, 4 px from the trigger (`sideOffset`).
    fn render_popover(&mut self, theme: &DbxTheme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popover = self.popover?;
        let trigger = self.popover_anchors.of(popover).get();
        let (anchor, position, content) = match popover {
            // `PopoverContent class="w-auto p-2"`, side bottom, align center.
            ConfigPopover::CustomColor => {
                let content = self.render_custom_color_popover(theme, window, cx);
                (Anchor::TopCenter, point(trigger.center().x, trigger.bottom() + ds_px(4., window)), content)
            }
            // `side="top" align="start"`.
            ConfigPopover::DatabaseInfo => {
                let content = self.render_database_info_popover(theme, cx);
                (Anchor::BottomLeft, point(trigger.left(), trigger.top() - ds_px(4., window)), content)
            }
        };
        let this = cx.entity().downgrade();
        let surface = div()
            .id("connection-popover")
            .debug_selector(|| "connection-popover".into())
            .key_context(POPOVER_CONTEXT)
            .track_focus(&self.popover_focus)
            .on_action(cx.listener(Self::on_close_popover))
            .occlude()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .rounded(theme.radius_md)
            .shadow(popover_shadow(theme, cx))
            .text_size(ds(14.))
            .line_height(ds(20.))
            .on_mouse_down_out(move |event, window, cx| {
                let _ = this.update(cx, |dialog, cx| {
                    // A click on the trigger toggles it; a click in the colour picker's own
                    // popup belongs to this popover.
                    let on_trigger = dialog.popover_anchors.of(popover).get().contains(&event.position);
                    let in_picker = dialog.color_picker.read(cx).is_open();
                    if !on_trigger && !in_picker {
                        dialog.close_popover(window, cx);
                    }
                });
            })
            .child(content);
        Some(
            deferred(
                anchored()
                    .anchor(anchor)
                    .position(position)
                    .snap_to_window_with_margin(ds_px(8., window))
                    .child(surface),
            )
            // Above the dialog layer it belongs to.
            .with_priority(super::overlay::DIALOG_PRIORITY + 1)
            .into_any_element(),
        )
    }
}

/// The selects, the file pickers and the Tunnel / Proxy tab's sources (tunnel profiles,
/// `~/.ssh/config` hosts).
impl ConnectionDialog {
    /// The value a select shows for the current form (`None`: the select has no row now).
    fn desired_select_value(&self, field: SelectField) -> Option<String> {
        let form = &self.form;
        let layer = form.selected_hop_index().map(|ix| &form.config.transport_layers[ix]);
        match field {
            SelectField::MysqlTlsMode => Some(tls_tab::mysql_tls_mode(form)),
            SelectField::PostgresSslMode => Some(tls_tab::postgres_tls_mode(form)),
            SelectField::RedisScanPageSize => Some(
                form.config
                    .redis_scan_page_size
                    .unwrap_or(crate::connections::form::REDIS_SCAN_PAGE_SIZE_DEFAULT)
                    .to_string(),
            ),
            SelectField::TunnelProfile => {
                layer.map(|l| if l.profile_id().is_empty() { "custom".into() } else { l.profile_id().to_string() })
            }
            SelectField::HopType => layer.map(|l| crate::connections::form::HopType::of(l).as_str().to_string()),
            SelectField::SshAuthMethod => match layer {
                Some(TransportLayerConfig::Ssh(ssh)) if !ssh.auth_method.is_empty() => Some(ssh.auth_method.clone()),
                Some(TransportLayerConfig::Ssh(_)) => Some("password".into()),
                _ => None,
            },
            SelectField::ProxyType => match layer {
                Some(TransportLayerConfig::Proxy(proxy)) => Some(match proxy.proxy_type {
                    dbx_core::models::connection::ProxyType::Http => "http".into(),
                    dbx_core::models::connection::ProxyType::Socks5 => "socks5".into(),
                }),
                _ => None,
            },
            SelectField::MongoAuthMechanism => {
                (form.config.db_type.as_str() == "mongodb").then(|| forms::mongodb::mongo_auth_mechanism(form))
            }
        }
    }

    /// Pushes the form into the selects (and the tunnel profiles into their options). A value
    /// the options lack (a Redis page size typed elsewhere) shows no selection, as Reka does.
    fn sync_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The Group select follows `group.selected` (a type switch on a new connection resets it).
        if let Some(select) = self.group.select.clone() {
            let shown =
                self.group.selected.clone().unwrap_or_else(|| connection_tab::UNGROUPED_CONNECTION_GROUP.to_string());
            if select.read(cx).selected_value() != Some(&shown) {
                select.update(cx, |select, cx| select.set_selected_value(&shown, window, cx));
            }
        }
        let profiles = tunnel_tab::profile_choices(&self.visible_tunnel_profiles(), cx);
        if self.inputs.choices.get(&SelectField::TunnelProfile) != Some(&profiles) {
            let select = self.inputs.select(SelectField::TunnelProfile).clone();
            let items = profiles.clone();
            select.update(cx, |select, cx| select.set_items(items, window, cx));
            self.inputs.choices.insert(SelectField::TunnelProfile, profiles);
        }
        for field in SELECT_FIELDS {
            let Some(desired) = self.desired_select_value(field) else { continue };
            let select = self.inputs.select(field).clone();
            let current = select.read(cx).selected_value().map(|value| value.to_string());
            if current.as_deref() == Some(desired.as_str()) {
                continue;
            }
            let known = self.inputs.choices.get(&field).is_some_and(|c| c.iter().any(|c| c.value == desired.as_str()));
            if known {
                let value = SharedString::from(desired);
                select.update(cx, |select, cx| select.set_selected_value(&value, window, cx));
            } else if current.is_some() {
                select.update(cx, |select, cx| select.set_selected_index(None, window, cx));
            }
        }
    }

    /// A select's `@update:model-value`.
    pub(crate) fn on_select(&mut self, field: SelectField, value: &str, _window: &mut Window, cx: &mut Context<Self>) {
        let index = self.form.selected_hop_index();
        match field {
            SelectField::MysqlTlsMode | SelectField::PostgresSslMode => {
                tls_tab::apply_select(&mut self.form, field, value)
            }
            SelectField::RedisScanPageSize => {
                if let Some(size) = parse_number(value) {
                    self.form.config.redis_scan_page_size = Some(size);
                }
            }
            SelectField::TunnelProfile => {
                if let Some(index) = index {
                    let profiles = self.tunnel_profiles.clone();
                    self.form.link_profile(index, Some(value), &profiles);
                }
            }
            SelectField::HopType => {
                if let (Some(index), Some(kind)) = (index, crate::connections::form::HopType::parse(value)) {
                    self.form.change_hop_type(index, kind);
                }
            }
            SelectField::SshAuthMethod => {
                if let Some(index) = index {
                    self.form.set_hop_auth_method(index, value);
                }
            }
            SelectField::ProxyType => {
                if let Some(index) = index {
                    self.form.set_hop_proxy_type(index, value == "http");
                }
            }
            SelectField::MongoAuthMechanism => forms::mongodb::set_mongo_auth_mechanism(&mut self.form, value),
        }
        cx.notify();
    }

    /// The selected value of a select, as drawn.
    pub fn select_value(&self, field: SelectField, cx: &App) -> Option<String> {
        self.inputs.select(field).read(cx).selected_value().map(|value| value.to_string())
    }

    /// The option labels of a select, in order.
    pub fn select_labels(&self, field: SelectField, _cx: &App) -> Vec<String> {
        self.inputs.choices.get(&field).map(|c| c.iter().map(|c| c.label.to_string()).collect()).unwrap_or_default()
    }

    /// `tunnelProfiles` (CD:2715-2719): every saved profile, SSH ones only for SQLite.
    pub(crate) fn visible_tunnel_profiles(&self) -> Vec<TransportLayerConfig> {
        let ssh_only = self.form.sqlite_ssh_only_transport();
        self.tunnel_profiles
            .iter()
            .filter(|profile| !ssh_only || matches!(profile, TransportLayerConfig::Ssh(_)))
            .cloned()
            .collect()
    }

    /// The tunnel profile store's profiles (`tunnelProfileStore.profiles`).
    pub(crate) fn set_tunnel_profiles(
        &mut self,
        profiles: Vec<TransportLayerConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tunnel_profiles = profiles;
        self.sync_selects(window, cx);
        cx.notify();
    }

    /// `tunnelProfileStore.init()` (CD:5846) and `loadSshConfigHosts` (CD:5147, 5779-5785): the
    /// profiles from the repository and the `~/.ssh/config` aliases, both on the runtime.
    pub(crate) fn load_transport_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(services) = cx.try_global::<crate::services::Services>().cloned() else { return };
        let Ok(runtime) = crate::services::runtime() else { return };
        let profiles = runtime.spawn(async move { services.connections().load_tunnel_profiles().await });
        // Tests read only the file `SshConfigPath` names, never the developer's own `~/.ssh/config`.
        let hosts = crate::connections::ssh_hosts::load(cx);
        cx.spawn_in(window, async move |this, cx| {
            let profiles = match profiles.await {
                Ok(Ok(profiles)) => profiles,
                Ok(Err(error)) => {
                    eprintln!("DBX_GPUI connection-dialog tunnel-profiles {error}");
                    Vec::new()
                }
                Err(error) => {
                    eprintln!("DBX_GPUI connection-dialog tunnel-profiles {error}");
                    Vec::new()
                }
            };
            // A failed read leaves no suggestions, as Vue's catch does.
            let hosts = hosts.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.ssh_config_hosts = hosts;
                if !profiles.is_empty() {
                    this.set_tunnel_profiles(profiles, window, cx);
                }
            });
        })
        .detach();
    }

    /// The SSH host input's `@change` (`applySshConfigHostAliasPrefill`).
    pub(crate) fn apply_ssh_config_prefill(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.form.selected_hop_index() {
            let hosts = std::mem::take(&mut self.ssh_config_hosts);
            self.form.apply_ssh_config_prefill(index, &hosts);
            self.ssh_config_hosts = hosts;
            cx.notify();
        }
    }

    /// A Browse button: the platform "Open" panel for one file. gpui's `PathPromptOptions` has
    /// no extension filter (docs/gpui/parity-gaps.md), so every file type can be picked.
    pub(crate) fn browse(&mut self, target: BrowseTarget, window: &mut Window, cx: &mut Context<Self>) {
        let layer_id = (target == BrowseTarget::SshKey)
            .then(|| self.form.selected_hop_index().map(|ix| self.form.config.transport_layers[ix].id().to_string()))
            .flatten();
        let receiver =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let path = path.to_string_lossy().into_owned();
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(id) = &layer_id {
                    // `target.key_path = selected` on the layer the click was for.
                    if let Some(TransportLayerConfig::Ssh(ssh)) =
                        this.form.config.transport_layers.iter_mut().find(|layer| layer.id() == id)
                    {
                        ssh.key_path = path;
                    }
                } else {
                    apply_field(&mut this.form, target.field(), &path);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
