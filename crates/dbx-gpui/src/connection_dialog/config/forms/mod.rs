//! The Connection tab's special forms (`ConnectionDialog.vue`, CD), one module per type:
//!
//! - `sqlite.rs`: the local file form, CD:6309-6405 (file path, browse, create file, the
//!   `:memory:` hint, the cipher key, the extensions) and remote SQLite over SSH (the remote
//!   path hints and the worker placement, CD:6340-6377);
//! - `oracle.rs`: TNS_ADMIN with its file button, the TNS path hint, the Service Name / SID /
//!   TNS control and SYSDBA (CD:7598-7615, 7688-7735);
//! - `sqlserver.rs`: the driver mode Auto / Legacy with the legacy hint (CD:7453-7467);
//! - `spanner.rs`: the host hint (CD:7591-7594) and `SpannerConnectionFields.vue`;
//! - `jdbc.rs`: the generic JDBC and JDBCX form (CD:6181-6307);
//! - `redis.rs`: Standalone / Sentinel / Cluster, the node lists, key separator and key
//!   templates (CD:6769-6856);
//! - `mongodb.rs`: driver Auto / Legacy, Form / URL, the TLS options, auth database and
//!   mechanism (CD:7049-7175, `lib/mongo/mongoConnectionOptions.ts`);
//! - `dynamodb.rs`: endpoint, region and the AWS credentials (CD:7017-7048);
//! - `elasticsearch.rs`: the Direct / Kibana control and the Kibana base path, connectivity
//!   check path and index grouping rows of the generic branch (CD:7429-7554);
//! - `victoriametrics.rs`: API path and lookback (CD:7270-7307).
//!
//! Cassandra has no form of its own: Vue draws it with the generic branch (CD:7411-7848, the
//! URL params placeholder `localdatacenter=dc1`) and the TLS stores (`tls_tab.rs`).
//!
//! Each form draws only the rows `form_rows` lists for it; a row it does not own (Host, the
//! generic Password, URL params, …) falls through to the generic arms in `connection_tab.rs`.
//! `hint:connection.sslEnable` (the DynamoDB, MongoDB and VictoriaMetrics SSL box) is drawn
//! here for all three.

pub mod dynamodb;
pub mod elasticsearch;
pub mod jdbc;
pub mod mongodb;
pub mod oracle;
pub mod redis;
pub mod spanner;
pub mod sqlite;
pub mod sqlserver;
pub mod victoriametrics;

use crate::workspace::metrics::ds;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::{
    div, prelude::*, AnyElement, Context, Entity, IntoElement, PathPromptOptions, SharedString, Subscription, Window,
};

use super::super::dialog::ConnectionDialog;
use super::Field;
use crate::connections::form::ConnectionForm;
use crate::connections::js;
use crate::connections::submit::set_mongo_url_param;
use crate::connections::type_options::{spanner_resource_parts, with_spanner_resource_part};
use crate::i18n::t;
use crate::theme::DbxTheme;

use super::tls_tab::{get_url_param, set_url_param};

/// Tailwind v4 amber (sRGB): `amber-400`, `amber-500`, `amber-700`.
pub(crate) use crate::connection_dialog::widgets::{AMBER_400, AMBER_500, AMBER_700};

/// A multi-line input of a special form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FormTextarea {
    /// `sqliteExtensionPaths` (CD:3001-3006, the `sqlite_extension` URL params).
    SqliteExtensions,
    /// `jdbcDriverPathsInput` (CD:736).
    JdbcDriverPaths,
    /// `form.redis_sentinel_nodes` (CD:6792).
    RedisSentinelNodes,
    /// `form.redis_cluster_nodes` (CD:6822).
    RedisClusterNodes,
    /// `redisKeyTemplatesText` (CD:6846).
    RedisKeyTemplates,
    /// MongoDB URL mode `form.connection_string` (CD:7075).
    MongoUrl,
}

const TEXTAREAS: [FormTextarea; 6] = [
    FormTextarea::SqliteExtensions,
    FormTextarea::JdbcDriverPaths,
    FormTextarea::RedisSentinelNodes,
    FormTextarea::RedisClusterNodes,
    FormTextarea::RedisKeyTemplates,
    FormTextarea::MongoUrl,
];

/// The MongoDB URL textarea placeholder (CD:7078).
pub const MONGO_URL_PLACEHOLDER: &str = "mongodb+srv://user:pass@cluster.mongodb.net/mydb";

/// The special forms' state outside `ConnectionForm`: their textareas and
/// `jdbcManualClasspathOpen` (CD:743).
pub(crate) struct FormInputs {
    textareas: Vec<(FormTextarea, Entity<TextareaState>)>,
    /// `jdbcManualClasspathOpen`: off for a new connection, on when the saved one has driver
    /// paths (CD:2637; `supportsNativeAgentJdbcDriverConfigType` is never a Lite type).
    pub(crate) jdbc_manual_classpath_open: bool,
}

impl FormInputs {
    pub(crate) fn new(
        form: &ConnectionForm,
        window: &mut Window,
        cx: &mut Context<ConnectionDialog>,
        subscriptions: &mut Vec<Subscription>,
    ) -> FormInputs {
        let mut textareas = Vec::new();
        for kind in TEXTAREAS {
            let (placeholder, rows) = match kind {
                FormTextarea::SqliteExtensions => (t(cx, "connection.sqliteExtensionsPlaceholder"), 2),
                FormTextarea::JdbcDriverPaths => (t(cx, "connection.jdbcDriverPathsPlaceholder"), 2),
                // `placeholder="sentinel-1:26379&#10;sentinel-2:26379"` (CD:6795).
                FormTextarea::RedisSentinelNodes => ("sentinel-1:26379\nsentinel-2:26379".into(), 2),
                FormTextarea::RedisClusterNodes => ("redis-1:6379\nredis-2:6379".into(), 2),
                FormTextarea::RedisKeyTemplates => (t(cx, "connection.redisKeyTemplatesPlaceholder"), 2),
                FormTextarea::MongoUrl => (MONGO_URL_PLACEHOLDER.into(), 2),
            };
            let value = textarea_value(form, kind);
            let state =
                cx.new(|cx| TextareaState::new(window, cx).rows(rows).placeholder(placeholder).default_value(value));
            subscriptions.push(cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    apply_textarea(&mut this.form, kind, &value);
                    cx.notify();
                }
            }));
            textareas.push((kind, state));
        }
        FormInputs { textareas, jdbc_manual_classpath_open: !form.config.jdbc_driver_paths.is_empty() }
    }

    pub(crate) fn textarea(&self, kind: FormTextarea) -> &Entity<TextareaState> {
        &self.textareas.iter().find(|(k, _)| *k == kind).expect("every textarea exists").1
    }
}

/// Splits on `/\r?\n/`, trims each line and drops the empty ones.
fn path_lines(value: &str) -> impl Iterator<Item = &str> {
    value.split('\n').map(|line| js::trim(line.strip_suffix('\r').unwrap_or(line))).filter(|line| !line.is_empty())
}

/// `sqliteExtensionPathsFromParams` CD:4278-4284: every `sqlite_extension`, then every line of
/// every `sqlite_extensions`, trimmed, one per line.
pub fn sqlite_extension_paths_from_params(params: Option<&str>) -> String {
    let parsed = crate::connections::type_options::search_params(params);
    let single = parsed.0.iter().filter(|(key, _)| key == "sqlite_extension").map(|(_, value)| value.as_str());
    let multi = parsed.0.iter().filter(|(key, _)| key == "sqlite_extensions").flat_map(|(_, value)| value.split('\n'));
    single
        .chain(multi)
        .map(|value| js::trim(value.strip_suffix('\r').unwrap_or(value)))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `setSqliteExtensionPaths` CD:4286-4296: the old keys are dropped and each line is appended
/// as a `sqlite_extension`.
pub fn set_sqlite_extension_paths(params: Option<&str>, paths: &str) -> String {
    let mut parsed = crate::connections::type_options::search_params(params);
    parsed.delete("sqlite_extension");
    parsed.delete("sqlite_extensions");
    for path in path_lines(paths) {
        parsed.0.push(("sqlite_extension".into(), path.to_string()));
    }
    parsed.serialize()
}

fn textarea_value(form: &ConnectionForm, kind: FormTextarea) -> String {
    match kind {
        FormTextarea::SqliteExtensions => sqlite_extension_paths_from_params(form.config.url_params.as_deref()),
        FormTextarea::JdbcDriverPaths => form.jdbc_driver_paths_input.clone(),
        FormTextarea::RedisSentinelNodes => form.config.redis_sentinel_nodes.clone(),
        FormTextarea::RedisClusterNodes => form.config.redis_cluster_nodes.clone(),
        FormTextarea::RedisKeyTemplates => form.redis_key_templates_text.clone(),
        FormTextarea::MongoUrl => form.config.connection_string.clone().unwrap_or_default(),
    }
}

/// The textareas' `v-model` setters.
pub(crate) fn apply_textarea(form: &mut ConnectionForm, kind: FormTextarea, value: &str) {
    let c = &mut form.config;
    match kind {
        FormTextarea::SqliteExtensions => {
            c.url_params = Some(set_sqlite_extension_paths(c.url_params.as_deref(), value));
        }
        FormTextarea::JdbcDriverPaths => form.jdbc_driver_paths_input = value.to_string(),
        FormTextarea::RedisSentinelNodes => c.redis_sentinel_nodes = value.to_string(),
        FormTextarea::RedisClusterNodes => c.redis_cluster_nodes = value.to_string(),
        FormTextarea::RedisKeyTemplates => form.redis_key_templates_text = value.to_string(),
        FormTextarea::MongoUrl => c.connection_string = Some(value.to_string()),
    }
    form.sync_visible_object_filters();
}

/// Whether the textarea text `shown` already shows `value`. The extension list is normalised by
/// its getter, so a typed blank line (which leaves `url_params` unchanged, so Vue does not
/// re-render) stays.
fn textarea_shows(kind: FormTextarea, shown: &str, value: &str) -> bool {
    match kind {
        FormTextarea::SqliteExtensions => path_lines(shown).collect::<Vec<_>>().join("\n") == value,
        _ => shown == value,
    }
}

/// Static placeholders of the special forms' inputs.
pub(super) fn placeholder(field: Field, cx: &gpui_kit::App) -> Option<SharedString> {
    let key = match field {
        Field::SqliteCipherKey => "connection.sqliteCipherKeyPlaceholder",
        Field::OracleTnsAdmin => "connection.oracleTnsAdminPlaceholder",
        Field::SpannerProject => return Some("my-project".into()),
        Field::SpannerInstance => return Some("my-instance".into()),
        Field::SpannerDatabase => return Some("my-database".into()),
        Field::SpannerResourcePath => "connection.spannerResourcePathHint",
        Field::JdbcUrl => "connection.jdbcUrlPlaceholder",
        // `jdbcUsernamePlaceholder` CD:2993 (no Dremio or JDBC product profile is Lite).
        Field::JdbcUser => return Some("sa".into()),
        Field::JdbcDriverClass => "connection.jdbcDriverClassPlaceholder",
        Field::RedisUser => return Some("default".into()),
        Field::RedisPassword => "connection.databasePlaceholder",
        Field::RedisSentinelMaster => return Some("mymaster".into()),
        Field::RedisKeySeparator => return Some(":".into()),
        Field::DynamoEndpoint => return Some("dynamodb.us-east-1.amazonaws.com".into()),
        Field::DynamoRegion => return Some("us-east-1".into()),
        Field::DynamoSessionToken => "connection.dynamodbSessionTokenPlaceholder",
        Field::EsKibanaBasePath => return Some("/kibana/s/default".into()),
        Field::EsConnectivityCheckPath => "connection.elasticsearchConnectivityCheckPathPlaceholder",
        Field::EsIndexGroupingPattern => "connection.elasticsearchIndexGroupingPatternPlaceholder",
        Field::VmApiPath => return Some("/prometheus".into()),
        Field::VmLookback => return Some("1h".into()),
        _ => return None,
    };
    Some(t(cx, key))
}

/// What the special forms' inputs show.
pub(super) fn value(form: &ConnectionForm, field: Field) -> Option<String> {
    let c = &form.config;
    let spanner = || spanner_resource_parts(c.database.as_deref());
    Some(match field {
        Field::FilePath => c.host.clone(),
        Field::SqliteWorkerPath => get_url_param(c.url_params.as_deref(), "dbx_sqlite_worker_path"),
        Field::SqliteCipherKey => c.password.clone(),
        Field::OracleTnsAdmin => form.oracle_tns_admin.clone(),
        Field::SpannerProject => spanner().project,
        Field::SpannerInstance => spanner().instance,
        Field::SpannerDatabase => spanner().database,
        Field::SpannerResourcePath => c.database.clone().unwrap_or_default(),
        Field::JdbcUrl => c.connection_string.clone().unwrap_or_default(),
        Field::JdbcUser => c.username.clone(),
        Field::JdbcDriverClass => c.jdbc_driver_class.clone().unwrap_or_default(),
        Field::RedisUser => c.username.clone(),
        Field::RedisPassword => c.password.clone(),
        Field::RedisSentinelMaster => c.redis_sentinel_master.clone(),
        Field::RedisSentinelUser => c.redis_sentinel_username.clone(),
        Field::RedisSentinelPassword => c.redis_sentinel_password.clone(),
        Field::RedisKeySeparator => c.redis_key_separator.clone(),
        Field::DynamoEndpoint => c.host.clone(),
        Field::DynamoRegion => c.database.clone().unwrap_or_default(),
        Field::DynamoSessionToken => c.connection_string.clone().unwrap_or_default(),
        Field::MongoAuthDatabase => mongodb::mongo_url_param(c.url_params.as_deref(), "authSource"),
        Field::EsKibanaBasePath => form.es_kibana_base_path.clone(),
        Field::EsConnectivityCheckPath => form.es_connectivity_check_path.clone(),
        Field::EsIndexGroupingPattern => form.es_index_grouping_pattern.clone(),
        Field::VmApiPath => form.victoriametrics_api_path.clone(),
        Field::VmLookback => form.victoriametrics_lookback.clone(),
        _ => return None,
    })
}

/// Whether `shown` shows `value` for a field whose setter trims (Vue keeps the typed text while
/// the stored value does not change). `None` for the other fields.
pub(super) fn shows_value(field: Field, shown: &str, value: &str) -> Option<bool> {
    match field {
        Field::SqliteWorkerPath
        | Field::SpannerProject
        | Field::SpannerInstance
        | Field::SpannerDatabase
        | Field::MongoAuthDatabase => Some(js::trim(shown) == value),
        _ => None,
    }
}

/// The special forms' `v-model` setters.
pub(super) fn apply(form: &mut ConnectionForm, field: Field, value: &str) -> bool {
    let c = &mut form.config;
    match field {
        Field::FilePath => {
            c.host = value.to_string();
            form.sync_visible_object_filters();
        }
        // `sqliteWorkerPath` setter CD:3197-3202.
        Field::SqliteWorkerPath => {
            c.url_params = Some(set_url_param(c.url_params.as_deref(), "dbx_sqlite_worker_path", value));
            form.sync_visible_object_filters();
        }
        Field::SqliteCipherKey => c.password = value.to_string(),
        Field::OracleTnsAdmin => form.oracle_tns_admin = value.to_string(),
        // `resourcePart(key)` setters: `withSpannerResourcePart(..) || undefined`, then
        // `emit("change")` (`resetTestState`).
        Field::SpannerProject | Field::SpannerInstance | Field::SpannerDatabase => {
            let key = match field {
                Field::SpannerProject => "project",
                Field::SpannerInstance => "instance",
                _ => "database",
            };
            let path = with_spanner_resource_part(c.database.as_deref(), key, value);
            c.database = (!path.is_empty()).then_some(path);
            form.reset_test_state();
            form.sync_visible_object_filters();
        }
        Field::SpannerResourcePath => {
            c.database = (!value.is_empty()).then(|| value.to_string());
            form.reset_test_state();
            form.sync_visible_object_filters();
        }
        Field::JdbcUrl => c.connection_string = Some(value.to_string()),
        Field::JdbcUser => form.set_username(value),
        Field::JdbcDriverClass => c.jdbc_driver_class = Some(value.to_string()),
        Field::RedisUser => form.set_username(value),
        Field::RedisPassword => c.password = value.to_string(),
        Field::RedisSentinelMaster => c.redis_sentinel_master = value.to_string(),
        Field::RedisSentinelUser => c.redis_sentinel_username = value.to_string(),
        Field::RedisSentinelPassword => c.redis_sentinel_password = value.to_string(),
        Field::RedisKeySeparator => c.redis_key_separator = value.to_string(),
        Field::DynamoEndpoint => {
            c.host = value.to_string();
            form.sync_visible_object_filters();
        }
        Field::DynamoRegion => {
            c.database = Some(value.to_string());
            form.sync_visible_object_filters();
        }
        Field::DynamoSessionToken => c.connection_string = Some(value.to_string()),
        // `mongoAuthDatabase` setter CD:3472-3477.
        Field::MongoAuthDatabase => {
            c.url_params = Some(set_mongo_url_param(c.url_params.as_deref().unwrap_or_default(), "authSource", value));
            form.sync_visible_object_filters();
        }
        // `v-model` plus `@input="resetTestState"` (CD:7525, 7530, 7545).
        Field::EsKibanaBasePath | Field::EsConnectivityCheckPath | Field::EsIndexGroupingPattern => {
            let target = match field {
                Field::EsKibanaBasePath => &mut form.es_kibana_base_path,
                Field::EsConnectivityCheckPath => &mut form.es_connectivity_check_path,
                _ => &mut form.es_index_grouping_pattern,
            };
            *target = value.to_string();
            form.reset_test_state();
        }
        Field::VmApiPath => form.victoriametrics_api_path = value.to_string(),
        Field::VmLookback => form.victoriametrics_lookback = value.to_string(),
        _ => return false,
    }
    true
}

/// The DynamoDB, MongoDB and VictoriaMetrics SSL box (CD:7023-7029, 7091-7097, 7276-7282): an
/// empty `<span />`, then `<label class="col-span-3 flex items-center gap-2 text-sm">` with a
/// native checkbox bound to `form.ssl`.
fn ssl_enable_control(
    checked: bool,
    theme: &DbxTheme,
    cx: &mut Context<ConnectionDialog>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let this = cx.entity().downgrade();
    h_flex()
        .id("connection-ssl-enable")
        .debug_selector(|| "connection-ssl-enable".into())
        .gap(ds(8.))
        .text_size(ds(14.))
        .line_height(ds(20.))
        .cursor_pointer()
        .child(super::super::widgets::native_checkbox(checked, false, theme))
        .child(t(cx, "connection.sslEnable"))
        .on_click(move |_, _, cx| {
            let _ = this.update(cx, |this, cx| {
                this.form.config.ssl = !checked;
                cx.notify();
            });
        })
}

/// `Label` `connectionLabelTopClass` (`mt-2`, in an `items-start` row).
pub(crate) fn top_label(text: SharedString) -> gpui_kit::Div {
    super::super::widgets::form_label(text, false).mt(ds(8.))
}

/// `<p class="text-xs text-muted-foreground">`.
pub(crate) fn muted_text(text: SharedString, theme: &DbxTheme) -> gpui_kit::Div {
    div().text_size(ds(12.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(text)
}

/// A config-step textarea: `flex min-h-[..] rounded-md border border-input bg-transparent px-3
/// py-2 text-sm shadow-sm` (the radius is 4 px in the config step, CD:9361).
pub(crate) fn textarea(state: &Entity<TextareaState>, min_height: f32) -> impl IntoElement {
    gpui_kit::component::input::Textarea::new(state)
        .min_h(ds(min_height))
        .px(ds(12.))
        .py(ds(8.))
        .rounded(ds(super::super::widgets::CONTROL_RADIUS))
        .text_size(ds(14.))
        .w_full()
}

/// The driver install hint (`connection.driverInstallHintPrefix` + the Driver Manager link +
/// suffix, `text-xs text-muted-foreground`). The link opens the Driver Manager, a later phase:
/// it is drawn inert (docs/gpui/parity-gaps.md).
pub(crate) fn driver_install_hint(selector: &'static str, theme: &DbxTheme, cx: &gpui_kit::App) -> impl IntoElement {
    h_flex()
        .debug_selector(move || selector.to_string())
        .flex_wrap()
        .text_size(ds(12.))
        .line_height(ds(16.))
        .text_color(theme.muted_foreground)
        .child(t(cx, "connection.driverInstallHintPrefix"))
        .child(div().text_color(theme.primary).underline().opacity(0.5).child(t(cx, "toolbar.driverManager")))
        .child(t(cx, "connection.driverInstallHintSuffix"))
}

impl ConnectionDialog {
    /// The special forms' rows; `None` for a row the generic arms draw.
    pub(crate) fn render_special_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let db_type = self.form.config.db_type.as_str();
        if row == "hint:connection.sslEnable" && matches!(db_type, "dynamodb" | "mongodb" | "victoriametrics") {
            let control = ssl_enable_control(self.form.config.ssl, theme, cx);
            return Some(super::super::widgets::form_row(row, wide, false, div(), control).into_any_element());
        }
        match db_type {
            "sqlite" => self.render_sqlite_row(row, wide, theme, window, cx),
            "oracle" => self.render_oracle_row(row, wide, theme, cx),
            "sqlserver" => self.render_sqlserver_row(row, wide, theme, cx),
            "spanner" => self.render_spanner_row(row, wide, theme, cx),
            "jdbc" => self.render_jdbc_row(row, wide, theme, cx),
            "redis" => self.render_redis_row(row, wide, theme, cx),
            "mongodb" => self.render_mongodb_row(row, wide, theme, window, cx),
            "dynamodb" => self.render_dynamodb_row(row, wide, cx),
            "elasticsearch" => self.render_elasticsearch_row(row, wide, theme, cx),
            "victoriametrics" => self.render_victoriametrics_row(row, wide, theme, cx),
            _ => None,
        }
    }

    /// Pushes programmatic form changes into the special forms' textareas and sets their
    /// form-dependent placeholders (before every config frame, with `sync_inputs`).
    pub(crate) fn sync_form_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for kind in TEXTAREAS {
            let state = self.inputs.forms.textarea(kind).clone();
            let shown = state.read(cx).value().to_string();
            let value = textarea_value(&self.form, kind);
            if !textarea_shows(kind, &shown, &value) {
                state.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
        let (file_path, worker_path) = sqlite::placeholders(&self.form, cx);
        self.set_input_placeholder(Field::FilePath, file_path, window, cx);
        self.set_input_placeholder(Field::SqliteWorkerPath, worker_path, window, cx);
        let auth_database = mongodb::auth_database_placeholder(&self.form, cx);
        self.set_input_placeholder(Field::MongoAuthDatabase, auth_database, window, cx);
    }

    /// The platform "Open" panel (`@tauri-apps/plugin-dialog` `open`). gpui has no title or
    /// extension filter (docs/gpui/parity-gaps.md). `on_pick` gets the chosen paths; a cancel
    /// calls nothing.
    pub(crate) fn pick_files(
        &mut self,
        multiple: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_pick: impl FnOnce(&mut Self, Vec<String>, &mut Context<Self>) + 'static,
    ) {
        let receiver =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let paths: Vec<String> = paths.into_iter().map(|path| path.to_string_lossy().into_owned()).collect();
            if paths.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |this, _, cx| {
                on_pick(this, paths, cx);
                cx.notify();
            });
        })
        .detach();
    }
}
