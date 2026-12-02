//! The Advanced tab (`ConnectionDialog.vue` CD:8279-8675) for the Lite types:
//!
//! - Elasticsearch "disable connectivity check" (CD:8281-8295);
//! - the connect and query timeout radio cards (CD:8516-8580): "Global" edits the
//!   `editGlobal*TimeoutSecs` drafts, which only Save writes to the settings
//!   (`persistGlobalTimeoutDrafts` CD:5385-5402, `services::save_connection`); the inputs clamp
//!   above the maximum at once (`clampConnectTimeoutInput` / `clampQueryTimeoutInput`
//!   CD:5365-5383), and the submit normalises the rest (`normalizeConnectTimeoutSecs`);
//! - MongoDB's idle timeout, the keepalive switch and interval (`keepaliveEnabled` CD:720-730);
//! - Dolt system tables (`lib/database/doltProfile.ts:141-155`), Read Only, Show System Schemas,
//!   the documentation notes path (schema-aware types);
//! - the PROD block (CD:8624-8655, `setProductionProtectionEnabled` / `productionScope`
//!   CD:3304-3329). Its database picker is [`super::super::production_databases`];
//! - the Redis SCAN page size (CD:8657-8672).

use crate::workspace::metrics::ds;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, px, rgb, AnyElement, Context, FontWeight, IntoElement, Rgba, SharedString};
use serde_json::{Map, Value};

use super::super::dialog::ConnectionDialog;
use super::super::widgets::{
    checkbox_label, form_label, form_row, help_icon, icon, native_radio, switch, text_input, CONTROL_RADIUS,
};
use super::{parse_number, Field, SelectField};
use crate::connections::form::ConnectionForm;
use crate::connections::rules::{
    DEFAULT_CONNECT_TIMEOUT_SECS, DEFAULT_QUERY_TIMEOUT_SECS, MAX_CONNECT_TIMEOUT_SECS, MAX_QUERY_TIMEOUT_SECS,
};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// `REDIS_SCAN_PAGE_SIZE_OPTIONS` (`lib/redis/redisKeyPattern.ts:40`).
pub const REDIS_SCAN_PAGE_SIZE_OPTIONS: [u64; 5] = [200, 1000, 2000, 5000, 10_000];
/// `SINGLE_DATABASE_TYPES`: the `singleDatabase` trait of
/// `crates/dbx-core/assets/database-drivers.manifest.json` (`databaseCapabilitySets.ts:10`).
pub const SINGLE_DATABASE_TYPES: &[&str] =
    &["oracle", "dameng", "firebird", "questdb", "oceanbase-oracle", "access", "victoriametrics"];
/// `DOLT_SHOW_SYSTEM_TABLES_CONFIG_KEY` (`lib/database/doltProfile.ts:5`).
const DOLT_SHOW_SYSTEM_TABLES_KEY: &str = "doltShowSystemTables";
/// `red-500`, `red-700`, `red-300` (Tailwind v4 sRGB).
use crate::connection_dialog::widgets::{RED_300, RED_500, RED_700};

pub(super) fn placeholder(field: Field, cx: &gpui_kit::App) -> Option<SharedString> {
    (field == Field::DocsNotesPath).then(|| t(cx, "connection.docsNotesPathPlaceholder"))
}

pub(super) fn value(form: &ConnectionForm, field: Field) -> Option<String> {
    let c = &form.config;
    Some(match field {
        Field::GlobalConnectTimeout => form.global_drafts.connect_secs.to_string(),
        Field::ConnectTimeout => c.connect_timeout_secs.to_string(),
        Field::GlobalQueryTimeout => form.global_drafts.query_secs.to_string(),
        Field::QueryTimeout => c.query_timeout_secs.to_string(),
        Field::IdleTimeout => c.idle_timeout_secs.to_string(),
        Field::KeepaliveInterval => c.keepalive_interval_secs.to_string(),
        Field::DocsNotesPath => c.docs_notes_path.clone().unwrap_or_default(),
        _ => return None,
    })
}

/// `v-model.number` with the clamp handlers: above the maximum becomes the maximum, an empty
/// text submits the default, a text that is not a number is ignored.
fn timeout(value: &str, default: u64, max: u64) -> Option<u64> {
    if value.trim().is_empty() {
        return Some(default);
    }
    parse_number(value).map(|n| n.min(max))
}

pub(super) fn apply(form: &mut ConnectionForm, field: Field, value: &str) -> bool {
    let c = &mut form.config;
    let (connect, query) = (
        (DEFAULT_CONNECT_TIMEOUT_SECS, MAX_CONNECT_TIMEOUT_SECS),
        (DEFAULT_QUERY_TIMEOUT_SECS, MAX_QUERY_TIMEOUT_SECS),
    );
    let number = || if value.trim().is_empty() { Some(0) } else { parse_number(value) };
    match field {
        Field::GlobalConnectTimeout => {
            if let Some(n) = timeout(value, connect.0, connect.1) {
                form.global_drafts.connect_secs = n;
            }
        }
        Field::ConnectTimeout => {
            if let Some(n) = timeout(value, connect.0, connect.1) {
                c.connect_timeout_secs = n;
            }
        }
        Field::GlobalQueryTimeout => {
            if let Some(n) = timeout(value, query.0, query.1) {
                form.global_drafts.query_secs = n;
            }
        }
        Field::QueryTimeout => {
            if let Some(n) = timeout(value, query.0, query.1) {
                c.query_timeout_secs = n;
            }
        }
        Field::IdleTimeout => {
            if let Some(n) = number() {
                c.idle_timeout_secs = n;
            }
        }
        Field::KeepaliveInterval => {
            if let Some(n) = number() {
                c.keepalive_interval_secs = n;
            }
        }
        Field::DocsNotesPath => c.docs_notes_path = Some(value.to_string()),
        _ => return false,
    }
    true
}

fn external_record(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn is_dolt(form: &ConnectionForm) -> bool {
    form.config.driver_profile.as_deref().is_some_and(|p| p.to_lowercase() == "dolt")
}

/// `doltSystemTablesVisible` (`doltProfile.ts:141-144`).
pub fn dolt_system_tables_visible(form: &ConnectionForm) -> bool {
    is_dolt(form)
        && external_record(form.config.external_config.as_ref()).get(DOLT_SHOW_SYSTEM_TABLES_KEY)
            == Some(&Value::Bool(true))
}

/// `setDoltSystemTablesVisible` (`doltProfile.ts:146-152`).
fn set_dolt_system_tables_visible(form: &mut ConnectionForm, visible: bool) {
    if !is_dolt(form) {
        return;
    }
    let mut external = external_record(form.config.external_config.as_ref());
    if visible {
        external.insert(DOLT_SHOW_SYSTEM_TABLES_KEY.into(), Value::Bool(true));
    } else {
        external.remove(DOLT_SHOW_SYSTEM_TABLES_KEY);
    }
    form.config.external_config = (!external.is_empty()).then_some(Value::Object(external));
}

/// Connection-scoped only: single-database types, MQ and MQTT (CD:3310-3317).
fn connection_scope_only(db_type: &str) -> bool {
    SINGLE_DATABASE_TYPES.contains(&db_type) || db_type == "mq" || db_type == "mqtt"
}

/// Which timeout card row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TimeoutKind {
    Connect,
    Query,
}

impl ConnectionDialog {
    /// `canSelectProductionDatabases` (CD:3317).
    pub fn can_select_production_databases(&self) -> bool {
        !connection_scope_only(self.form.config.db_type.as_str())
    }

    /// `setProductionProtectionEnabled` (CD:3319-3329).
    fn set_production_protection(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.form.production_protection_enabled = enabled;
        let c = &mut self.form.config;
        if !enabled {
            c.is_production = false;
            c.production_databases.clear();
        } else if !c.is_production && c.production_databases.is_empty() {
            c.is_production = true;
        }
        cx.notify();
    }

    /// `productionScope` (CD:3310-3316): `true` = the whole connection.
    fn production_scope_is_connection(&self) -> bool {
        connection_scope_only(self.form.config.db_type.as_str()) || self.form.config.is_production
    }

    fn set_production_scope(&mut self, connection: bool, cx: &mut Context<Self>) {
        self.form.config.is_production = connection_scope_only(self.form.config.db_type.as_str()) || connection;
        cx.notify();
    }

    /// The Advanced rows; `None` for a row this tab does not draw.
    pub(crate) fn render_advanced_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let small = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), true);
        let this = cx.entity().downgrade();
        let c = &self.form.config;
        let element = match row {
            "connection.elasticsearchConnectivityCheckDisabled" => {
                let on = self.form.es_connectivity_check_disabled;
                // CD:8282-8283 `flex items-center gap-1` around the `Label`: in a flex row the label
                // shrinks to its min-content width and wraps beside the 14 px icon. A gpui text
                // measures its min-content unwrapped, so `min_w_0` stands for the browser's
                // automatic minimum (the longest word) and lets the label wrap in the column.
                let label = h_flex().gap(ds(4.)).child(small(row, cx).min_w_0()).child(help_icon(
                    "connection-es-check-help",
                    t(cx, "connection.elasticsearchConnectivityCheckDisabledHint"),
                    theme,
                ));
                let toggle = switch("connection-es-check-disabled", on, theme, cx, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.form.es_connectivity_check_disabled = !on;
                        this.reset_test_state();
                        cx.notify();
                    });
                });
                form_row(row, wide, false, label, toggle)
            }
            "connection.connectTimeout" => {
                form_row(row, wide, false, small(row, cx), self.render_timeout_cards(TimeoutKind::Connect, theme, cx))
            }
            "connection.queryTimeout" => {
                form_row(row, wide, false, small(row, cx), self.render_timeout_cards(TimeoutKind::Query, theme, cx))
            }
            "connection.idleTimeout" => {
                form_row(row, wide, false, small(row, cx), text_input(self.inputs.input(Field::IdleTimeout)).w_full())
            }
            "connection.keepaliveInterval" => {
                // `keepaliveEnabled` CD:720-730.
                let enabled = c.keepalive_interval_secs > 0;
                let toggle = switch("connection-keepalive-enabled", enabled, theme, cx, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        let c = &mut this.form.config;
                        c.keepalive_interval_secs = if enabled {
                            0
                        } else if c.keepalive_interval_secs > 0 {
                            c.keepalive_interval_secs
                        } else {
                            30
                        };
                        cx.notify();
                    });
                });
                let input = text_input(self.inputs.input(Field::KeepaliveInterval)).disabled(!enabled).w_full();
                let control = h_flex().gap(ds(8.)).child(toggle).child(div().flex_1().min_w_0().child(input));
                form_row(row, wide, false, small(row, cx), control)
            }
            "connection.doltShowSystemTables" => {
                let on = dolt_system_tables_visible(&self.form);
                let control = checkbox_label(
                    "connection-dolt-system-tables",
                    on,
                    false,
                    false,
                    t(cx, "connection.doltShowSystemTablesHint"),
                    theme,
                    move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            set_dolt_system_tables_visible(&mut this.form, !on);
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, false, small(row, cx), control)
            }
            "connection.readOnly" | "connection.showSystemSchemas" => {
                let read_only = row == "connection.readOnly";
                let (id, on, hint) = if read_only {
                    ("connection-read-only", c.read_only, "connection.readOnlyHint")
                } else {
                    ("connection-show-system-schemas", c.show_system_schemas, "connection.showSystemSchemasHint")
                };
                let control = checkbox_label(id, on, false, false, t(cx, hint), theme, move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if read_only {
                            this.form.config.read_only = !on;
                        } else {
                            this.form.config.show_system_schemas = !on;
                        }
                        cx.notify();
                    });
                });
                form_row(row, wide, false, small(row, cx), control)
            }
            "connection.docsNotesPath" => {
                // CD:8615-8623: `connectionLabelTopClass`, the input and a `text-xs` hint.
                let control =
                    v_flex().gap(ds(4.)).child(text_input(self.inputs.input(Field::DocsNotesPath)).w_full()).child(
                        div()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "connection.docsNotesPathHint")),
                    );
                form_row(row, wide, true, form_label(t(cx, row), false).mt(ds(8.)), control)
            }
            "text:PROD" => self.render_production_row(wide, theme, cx),
            "settings.redisScanPageSize" => {
                let control =
                    v_flex().gap(ds(4.)).child(self.render_select(SelectField::RedisScanPageSize, false)).child(
                        div()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "settings.redisScanPageSizeDescription")),
                    );
                form_row(row, wide, false, small(row, cx), control)
            }
            _ => return None,
        };
        Some(element.into_any_element())
    }

    /// CD:8519-8580: `col-span-3 grid grid-cols-2 gap-2`, a "Global" and a "Connection" card.
    /// Each card is `rounded border px-2 py-1.5 sm:flex gap-x-2 items-center`, the checked one
    /// `border-primary/60 bg-background`, the other `border-border bg-muted/30
    /// text-muted-foreground`; its input is `h-7 sm:w-20`, disabled on the other card.
    fn render_timeout_cards(&self, kind: TimeoutKind, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let inherit = match kind {
            TimeoutKind::Connect => self.form.inherit.connect,
            TimeoutKind::Query => self.form.inherit.query,
        };
        let (prefix, global_field, own_field, hint) = match kind {
            TimeoutKind::Connect => (
                "connection-connect-timeout",
                Field::GlobalConnectTimeout,
                Field::ConnectTimeout,
                "connection.globalConnectTimeoutHint",
            ),
            TimeoutKind::Query => (
                "connection-query-timeout",
                Field::GlobalQueryTimeout,
                Field::QueryTimeout,
                "connection.globalQueryTimeoutHint",
            ),
        };
        let card = |global: bool, cx: &mut Context<Self>| {
            let checked = global == inherit;
            let key = if global { "connection.useGlobalQueryTimeout" } else { "connection.useConnectionQueryTimeout" };
            let id: SharedString = format!("{prefix}-{}", if global { "global" } else { "connection" }).into();
            let selector = id.clone();
            let this = cx.entity().downgrade();
            let text = div().min_w_0().truncate().text_size(ds(12.)).line_height(ds(16.)).child(t(cx, key));
            let choose = h_flex()
                .id(id)
                .debug_selector(move || selector.to_string())
                .flex_1()
                .min_w_0()
                .gap(ds(8.))
                .cursor_pointer()
                .child(native_radio(checked, theme))
                .child(
                    h_flex()
                        .min_w_0()
                        .flex_1()
                        .gap(ds(4.))
                        .child(text)
                        .when(global, |label| label.child(help_icon(format!("{prefix}-help"), t(cx, hint), theme))),
                )
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        match kind {
                            TimeoutKind::Connect => this.form.inherit.connect = global,
                            TimeoutKind::Query => this.form.inherit.query = global,
                        }
                        cx.notify();
                    });
                });
            let field = if global { global_field } else { own_field };
            let input = Styled::h(text_input(self.inputs.input(field)), ds(28.)).w(ds(80.)).disabled(!checked);
            h_flex()
                .flex_1()
                .flex_basis(px(0.))
                .min_w_0()
                .gap(ds(8.))
                .px(ds(8.))
                .py(ds(6.))
                .rounded(ds(CONTROL_RADIUS))
                .border_1()
                .map(|card| {
                    if checked {
                        card.border_color(with_opacity(theme.primary, 0.6)).bg(theme.background)
                    } else {
                        card.border_color(theme.border)
                            .bg(with_opacity(theme.muted, 0.3))
                            .text_color(theme.muted_foreground)
                    }
                })
                .child(choose)
                .child(div().flex_shrink_0().child(input))
        };
        h_flex().w_full().min_w_0().gap(ds(8.)).child(card(true, cx)).child(card(false, cx))
    }

    /// The PROD block (CD:8624-8655): `rounded-[6px] border border-red-500/25
    /// bg-red-500/[0.035] px-3 py-2.5`.
    fn render_production_row(&self, wide: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> gpui_kit::Div {
        let red = |hex: u32, alpha: f32| with_opacity(rgb(hex), alpha);
        let label_color: Rgba = if theme.dark { rgb(RED_300) } else { rgb(RED_700) };
        let label = h_flex()
            .pt(ds(2.))
            .gap(ds(4.))
            .text_size(ds(12.))
            .line_height(ds(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(label_color)
            .child(icon(IconName::ShieldAlert, 14., label_color))
            .child("PROD");
        let enabled = self.form.production_protection_enabled;
        let this = cx.entity().downgrade();
        let description = |key: &str, cx: &mut Context<Self>| {
            div().text_size(ds(12.)).line_height(ds(20.)).text_color(theme.muted_foreground).child(t(cx, key))
        };
        let toggle = switch("connection-production-enable", enabled, theme, cx, move |_, cx| {
            let _ = this.update(cx, |this, cx| this.set_production_protection(!enabled, cx));
        });
        let header =
            h_flex().justify_between().gap(ds(12.)).child(form_label(t(cx, "production.enable"), false)).child(toggle);
        let mut body = v_flex().gap(ds(8.)).min_w_0().child(header);
        if !enabled {
            body = body.child(description("production.disabledDescription", cx));
        } else {
            let connection_scope = self.production_scope_is_connection();
            let can_select = self.can_select_production_databases();
            body = body
                .child(form_label(t(cx, "production.scope"), true))
                .child(self.render_production_scope(connection_scope, can_select, theme, cx))
                .child(description(
                    if connection_scope {
                        "production.connectionDescription"
                    } else {
                        "production.databaseDescription"
                    },
                    cx,
                ));
            if !connection_scope {
                // `productionDatabaseSummary` (CD:3304-3309) and the picker button (CD:8648-8652).
                let summary = self.production_summary(cx);
                let picker = self.render_production_picker_button(theme, cx);
                body = body.child(
                    v_flex()
                        .gap(ds(6.))
                        .child(
                            h_flex()
                                .justify_between()
                                .gap(ds(12.))
                                .child(form_label(t(cx, "production.databases"), true))
                                .child(
                                    div()
                                        .text_size(ds(12.))
                                        .line_height(ds(16.))
                                        .text_color(theme.muted_foreground)
                                        .child(summary),
                                ),
                        )
                        .child(picker),
                );
            }
        }
        form_row("text:PROD", wide, true, label, body)
            .rounded(ds(6.))
            .border_1()
            .border_color(red(RED_500, 0.25))
            .bg(red(RED_500, 0.035))
            .px(ds(12.))
            .py(ds(10.))
    }

    /// The scope `Tabs` (`TabsList class="grid h-8 w-full grid-cols-2"`, triggers `text-xs`).
    fn render_production_scope(
        &self,
        connection_scope: bool,
        can_select: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let trigger = |connection: bool, cx: &mut Context<Self>| {
            let active = connection == connection_scope;
            let disabled = !connection && !can_select;
            let id = if connection {
                "connection-production-scope-connection"
            } else {
                "connection-production-scope-databases"
            };
            let key = if connection { "production.allDatabases" } else { "production.selectedDatabases" };
            let this = cx.entity().downgrade();
            let hover = theme.foreground;
            let trigger = div()
                .id(id)
                .debug_selector(move || id.to_string())
                .flex_1()
                .flex_basis(px(0.))
                .h(ds(25.))
                .px(ds(6.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(ds(CONTROL_RADIUS))
                .border_1()
                .border_color(gpui_kit::rgba(0x00000000))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .map(|trigger| match (active, theme.dark) {
                    (true, false) => trigger.bg(theme.background).text_color(theme.foreground).shadow_sm(),
                    (true, true) => trigger
                        .border_color(theme.input)
                        .bg(with_opacity(theme.input, 0.3))
                        .text_color(theme.foreground),
                    // `text-foreground/60 dark:text-muted-foreground` (TabsTrigger.vue).
                    (false, true) => trigger.text_color(theme.muted_foreground),
                    (false, false) => trigger.text_color(with_opacity(theme.foreground, 0.6)),
                })
                .map(|trigger| {
                    if disabled {
                        trigger.opacity(0.5)
                    } else {
                        trigger.cursor_pointer().hover(move |s| s.text_color(hover)).on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.set_production_scope(connection, cx));
                        })
                    }
                })
                .child(t(cx, key));
            // CD:8639 sets `:title` only on the disabled trigger, and a disabled `TabsTrigger` has
            // `disabled:pointer-events-none`, so Tauri never shows that hint: no tooltip here.
            trigger
        };
        h_flex()
            .debug_selector(|| "connection-production-scope".into())
            .w_full()
            .h(ds(32.))
            .p(ds(3.))
            .rounded(ds(CONTROL_RADIUS))
            .bg(theme.muted)
            .child(trigger(true, cx))
            .child(trigger(false, cx))
    }
}
