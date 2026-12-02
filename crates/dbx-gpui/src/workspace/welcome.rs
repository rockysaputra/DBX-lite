//! Empty-group content (`components/layout/WelcomeScreen.vue`, mounted by
//! `App.vue` in `SqlEditorWorkspace`'s `#empty` slot).
//!
//! Stats come from the saved connections (`App.vue` `connectionStats`), the
//! quick-start list from `dbx-recent-connection-ids-v1`
//! (`lib/connection/recentConnections.ts`). The saved connections are the
//! sidebar's (`ConnectionRepository::load_all`), in their saved order: Vue
//! ranks `connectionStore.connections`, not the sidebar layout. The workspace
//! replaces the screen once they load ([`WelcomeScreen::new`]). The "New
//! Connection" shortcut emits [`WelcomeEvent::NewConnection`] (`emit('new-connection')`).
//! "Import Connections" emits [`WelcomeEvent::ImportConnections`]. The History shortcut emits
//! [`WelcomeEvent::ShowHistory`] (the workspace opens the History panel).

use crate::workspace::metrics::{ds, ds_px};
use std::collections::HashSet;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, px, rems, svg, App, Context, Div, EventEmitter, FontWeight, Rgba, SharedString, Stateful, Window,
};
use serde_json::Value;

use super::title_bar::GITHUB_URL;
use super::{text_sm, text_xs};
use crate::app_paths::APP_VERSION;
use crate::database_icon::{connection_icon_type, database_icon};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// `RECENT_CONNECTION_IDS_STORAGE_KEY`.
pub const RECENT_CONNECTION_IDS_KEY: &str = "dbx-recent-connection-ids-v1";
/// `MAX_RECENT_CONNECTION_IDS`.
pub const MAX_RECENT_CONNECTIONS: usize = 5;
/// `App.vue` `openMcpGuide`.
pub const MCP_GUIDE_URL: &str = "https://dbxio.com/cn/docs/mcp";
/// `connectionPresentation.ts` redaction markers.
const REDACTED_HOST_SEGMENT: &str = "***";
const REDACTED_PORT: &str = "****";

/// `App.vue` `connectionStats` (`total`, `connected`, `types`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConnectionStats {
    pub connections: usize,
    pub connected: usize,
    pub database_types: usize,
}

/// `config.db_type` as Vue sees it (the serde name, e.g. "sqlite").
pub(super) fn db_type_name(config: &ConnectionConfig) -> String {
    match serde_json::to_value(config.db_type) {
        Ok(Value::String(name)) => name,
        _ => String::new(),
    }
}

/// `types` = distinct `c.driver_profile || c.db_type`; `connected` = the
/// connected ids (`connectionStore.connectedIds.size`).
pub fn stats(configs: &[ConnectionConfig], connected_ids: &HashSet<String>) -> ConnectionStats {
    let types: HashSet<String> = configs
        .iter()
        .map(|config| {
            config.driver_profile.clone().filter(|profile| !profile.is_empty()).unwrap_or_else(|| db_type_name(config))
        })
        .collect();
    ConnectionStats { connections: configs.len(), connected: connected_ids.len(), database_types: types.len() }
}

/// `parseRecentConnectionIds` on the stored value: a JSON array (or a string
/// holding one); trimmed, de-duplicated, non-string entries dropped, at most 5.
pub fn parse_recent_connection_ids(stored: Option<&Value>) -> Vec<String> {
    let parsed;
    let array = match stored {
        Some(Value::Array(array)) => array,
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Array(array)) => {
                parsed = array;
                &parsed
            }
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    normalize_ids(array.iter().filter_map(Value::as_str))
}

fn normalize_ids<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids.map(str::trim).filter(|id| !id.is_empty()) {
        if seen.insert(id.to_string()) {
            out.push(id.to_string());
            if out.len() == MAX_RECENT_CONNECTIONS {
                break;
            }
        }
    }
    out
}

/// `recordRecentConnection`: the id goes first, the history keeps its order after it, repeats
/// drop and at most 5 stay. The history itself when nothing changed.
pub fn record_recent_connection(history: &[String], connection_id: &str) -> Vec<String> {
    let id = connection_id.trim();
    if id.is_empty() {
        return history.to_vec();
    }
    normalize_ids(std::iter::once(id).chain(history.iter().map(String::as_str)))
}

/// `rankRecentConnections`: history order first, then the remaining saved
/// connections in order, up to `MAX_RECENT_CONNECTIONS`.
pub fn rank_recent_connections<'a>(configs: &'a [ConnectionConfig], history: &[String]) -> Vec<&'a ConnectionConfig> {
    let mut ranked: Vec<&ConnectionConfig> = Vec::new();
    for id in normalize_ids(history.iter().map(String::as_str)) {
        if let Some(config) = configs.iter().find(|config| config.id == id) {
            ranked.push(config);
        }
    }
    for config in configs {
        if ranked.len() == MAX_RECENT_CONNECTIONS {
            break;
        }
        if !ranked.iter().any(|picked| picked.id == config.id) {
            ranked.push(config);
        }
    }
    ranked.truncate(MAX_RECENT_CONNECTIONS);
    ranked
}

/// `isLocalFilePresentationConnection` (`localFile` in
/// `database-drivers.manifest.json`: sqlite, duckdb, access, h2 with port 0).
pub(super) fn is_local_file(db_type: &str, port: u16) -> bool {
    matches!(db_type, "sqlite" | "duckdb" | "access") || (db_type == "h2" && port == 0)
}

fn redact_single_host(host: &str) -> String {
    let unwrapped = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    let separator = if unwrapped.contains(':') { ':' } else { '.' };
    let segments: Vec<&str> = unwrapped.split(separator).filter(|s| !s.is_empty()).collect();
    match segments.len() {
        0 | 1 => REDACTED_HOST_SEGMENT.to_string(),
        2 => format!("{}{separator}{REDACTED_HOST_SEGMENT}", segments[0]),
        n => {
            let mut parts = vec![segments[0].to_string()];
            parts.extend(std::iter::repeat_n(REDACTED_HOST_SEGMENT.to_string(), n - 2));
            parts.push(segments[n - 1].to_string());
            parts.join(&separator.to_string())
        }
    }
}

fn redact_host(host: &str) -> String {
    let host = host.trim();
    if host.is_empty() {
        return String::new();
    }
    if host.contains(',') {
        return host
            .split(',')
            .map(|part| {
                let part = part.trim();
                match part.rfind(':') {
                    Some(colon) if colon > 0 => format!("{}:{REDACTED_PORT}", redact_single_host(&part[..colon])),
                    _ => redact_single_host(part),
                }
            })
            .collect::<Vec<_>>()
            .join(",");
    }
    redact_single_host(host)
}

/// `connectionDriverLabel`.
pub(super) fn driver_label(config: &ConnectionConfig) -> String {
    config.driver_label.clone().filter(|label| !label.is_empty()).unwrap_or_else(|| db_type_name(config).to_uppercase())
}

/// `connectionRedactedEndpointLabel` (the gaussdb / spanner / cloudflare-d1
/// special cases are not ported; see parity-gaps.md).
fn redacted_endpoint(config: &ConnectionConfig) -> String {
    let db_type = db_type_name(config);
    if is_local_file(&db_type, config.port) {
        let database = config.database.clone().unwrap_or_default();
        return [config.host.as_str(), database.as_str()]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or("local")
            .to_string();
    }
    let host = redact_host(&config.host);
    if !host.is_empty() && config.port != 0 {
        if host.contains(',') {
            return host;
        }
        let host = if host.contains(':') { format!("[{host}]") } else { host };
        return format!("{host}:{REDACTED_PORT}");
    }
    if host.is_empty() {
        config.database.clone().unwrap_or_default()
    } else {
        host
    }
}

/// `connectionRedactedNameLabel`: a name that is just the host is redacted.
pub(super) fn redacted_name(config: &ConnectionConfig) -> String {
    let name = config.name.trim().to_string();
    if name.is_empty() || is_local_file(&db_type_name(config), config.port) {
        return name;
    }
    let host = config.host.trim();
    if host.is_empty() {
        return name;
    }
    let unwrapped = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    let mut host_names = vec![host.to_string(), unwrapped.to_string()];
    if config.port != 0 {
        host_names.push(format!("{host}:{}", config.port));
        if unwrapped.contains(':') {
            host_names.push(format!("[{unwrapped}]:{}", config.port));
        }
    }
    if host_names.contains(&name) {
        redacted_endpoint(config)
    } else {
        name
    }
}

/// One quick-start row.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentConnection {
    pub id: String,
    pub name: SharedString,
    pub subtitle: SharedString,
    pub color: Option<String>,
    pub db_type: String,
}

impl RecentConnection {
    fn from_config(config: &ConnectionConfig) -> Self {
        // `welcomeConnectionSubtitle`: the redacted option subtitle, else the driver label.
        let subtitle = [driver_label(config), redacted_endpoint(config)]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        RecentConnection {
            id: config.id.clone(),
            name: redacted_name(config).into(),
            subtitle: subtitle.into(),
            color: config.color.clone().filter(|color| !color.is_empty()),
            db_type: connection_icon_type(&db_type_name(config), config.driver_profile.as_deref()).to_string(),
        }
    }
}

/// `WelcomeSavedSqlHistoryItem` (`WelcomeScreen.vue:9-17`, mapped at `App.vue:1113-1136`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedSqlHistoryItem {
    pub id: String,
    pub name: String,
    pub connection_name: String,
    pub database: String,
    pub folder_name: Option<String>,
    pub open_count: i64,
}

pub struct WelcomeScreen {
    stats: ConnectionStats,
    recent: Vec<RecentConnection>,
    has_connections: bool,
    /// `savedSqlHistoryItems`: the top six saved SQL files (`rankSavedSqlHistory`, limit 6).
    saved_sql: Vec<SavedSqlHistoryItem>,
}

/// `WelcomeScreen.vue` emits handled by the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WelcomeEvent {
    /// `emit('new-connection')` (`App.vue:3767`: `showConnectionDialog = true`).
    NewConnection,
    /// `emit('new-query')` (`App.vue:3768`: `newQuery`).
    NewQuery,
    /// `emit('open-connection-query', id)`: a quick-start row (`App.vue` `openConnectionQuery`).
    OpenConnection(String),
    /// `emit('import-config')` (`App.vue:3770`: `dialogs.onImportClick`, the DBX source).
    ImportConnections,
    /// `emit('show-history')` (`App.vue:3769`: `openRightSidebarPanel('history')`).
    ShowHistory,
    /// `emit('open-saved-sql', id)` (`App.vue:2442`: `openSavedSqlFromWelcome`).
    OpenSavedSql(String),
}

impl EventEmitter<WelcomeEvent> for WelcomeScreen {}

impl WelcomeScreen {
    pub fn new(configs: &[ConnectionConfig], connected_ids: &HashSet<String>, recent_ids: &[String]) -> Self {
        WelcomeScreen {
            stats: stats(configs, connected_ids),
            recent: rank_recent_connections(configs, recent_ids)
                .into_iter()
                .map(RecentConnection::from_config)
                .collect(),
            has_connections: !configs.is_empty(),
            saved_sql: Vec::new(),
        }
    }

    /// The SQL history rows (a library change, or the connection names changing).
    pub fn set_saved_sql(&mut self, items: Vec<SavedSqlHistoryItem>) -> bool {
        let changed = self.saved_sql != items;
        self.saved_sql = items;
        changed
    }

    pub fn saved_sql(&self) -> &[SavedSqlHistoryItem] {
        &self.saved_sql
    }

    pub fn stats(&self) -> ConnectionStats {
        self.stats
    }

    /// `connectedIds.size` changed (a connect or a disconnect). True when the count differs.
    /// `recentConnectionIds` changed: the quick-start list is ranked again.
    pub fn set_recent(&mut self, configs: &[ConnectionConfig], recent_ids: &[String]) {
        self.recent =
            rank_recent_connections(configs, recent_ids).into_iter().map(RecentConnection::from_config).collect();
    }

    pub fn set_connected(&mut self, connected: usize) -> bool {
        let changed = self.stats.connected != connected;
        self.stats.connected = connected;
        changed
    }

    pub fn recent_connections(&self) -> &[RecentConnection] {
        &self.recent
    }

    pub fn has_connections(&self) -> bool {
        self.has_connections
    }
}

/// `#rrggbb` (or `#rgb`) to a color; `#9ca3af` otherwise (Vue's fallback).
fn parse_hex(color: Option<&str>) -> Rgba {
    let hex = color.and_then(|c| c.strip_prefix('#')).unwrap_or("");
    let expanded: String = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect() } else { hex.to_string() };
    u32::from_str_radix(&expanded, 16)
        .ok()
        .filter(|_| expanded.len() == 6)
        .map_or(gpui_kit::rgb(0x9ca3af), gpui_kit::rgb)
}

/// `rounded-lg border` card.
fn card(theme: &DbxTheme) -> Div {
    v_flex().min_w_0().overflow_hidden().rounded(theme.radius_lg).border_1().border_color(theme.border)
}

/// Card header `border-b px-4 py-3 text-sm font-medium`.
fn card_header(theme: &DbxTheme) -> Div {
    text_sm(h_flex().items_center().gap_2().px_4().py_3().border_b_1().border_color(theme.border))
        .font_weight(FontWeight::MEDIUM)
}

fn icon(name: IconName, size: f32, color: Rgba) -> gpui_kit::Svg {
    svg().path(name.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

/// Shortcut button `rounded-md px-3 py-2 text-sm hover:bg-muted/50`. Only
/// "New Connection" is built; the other targets are later phases and render disabled.
fn shortcut(id: &'static str, name: IconName, label: SharedString, enabled: bool, theme: &DbxTheme) -> Stateful<Div> {
    let hover = with_opacity(theme.muted, 0.5);
    text_sm(h_flex().id(id).debug_selector(move || id.to_string()).min_w_0().items_center().gap_2().px_3().py_2())
        .rounded(theme.radius_md)
        .when(enabled, |button| button.hover(move |style| style.bg(hover)))
        .when(!enabled, |button| button.opacity(0.5))
        .child(icon(name, 16., theme.foreground))
        .child(div().min_w_0().truncate().child(label))
}

impl Render for WelcomeScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let viewport = window.viewport_size().width;
        // `sm:grid-cols-3` (640 px) and `lg:grid-cols-[1.2fr_0.8fr]` (1024 px) are viewport media queries.
        let wide_stats = viewport >= ds_px(640., window);
        let wide_main = viewport >= ds_px(1024., window);
        let muted = theme.muted_foreground;

        let stat = |id: &'static str, name: IconName, label: SharedString, value: usize| {
            card(&theme)
                .id(id)
                .when(wide_stats, |card| card.flex_1().flex_basis(px(0.)))
                .bg(with_opacity(theme.muted, 0.2))
                .px_4()
                .py_3()
                .child(
                    text_xs(h_flex().min_w_0().items_center().gap_2())
                        .text_color(muted)
                        .child(icon(name, 14., muted))
                        .child(div().min_w_0().truncate().child(label)),
                )
                .child(
                    div()
                        .mt_2()
                        .text_size(rems(1.5))
                        .line_height(ds(32.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value.to_string()),
                )
        };
        let stats = div()
            .flex()
            .when(wide_stats, |grid| grid.flex_row())
            .when(!wide_stats, |grid| grid.flex_col())
            .min_w_0()
            .gap_3()
            .child(stat(
                "welcome-stat-connections",
                IconName::Database,
                t(cx, "welcome.connections"),
                self.stats.connections,
            ))
            .child(stat(
                "welcome-stat-connected",
                IconName::ShieldCheck,
                t(cx, "welcome.connected"),
                self.stats.connected,
            ))
            .child(stat(
                "welcome-stat-types",
                IconName::Sparkles,
                t(cx, "welcome.databaseTypes"),
                self.stats.database_types,
            ));

        let rows = self.recent.iter().map(|connection| {
            let selector = format!("welcome-recent-{}", connection.id);
            // `<DatabaseIcon :db-type="connectionIconType(connection)" class="h-4 w-4 shrink-0" />`.
            let db_icon = database_icon(&connection.db_type, ds(16.), cx);
            let connection_id = connection.id.clone();
            let hover = with_opacity(theme.muted, 0.4);
            h_flex()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .w_full()
                .min_w_0()
                .items_center()
                .gap_3()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(theme.border)
                // `<button ... hover:bg-muted/40 @click="emit('open-connection-query', id)">`.
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(WelcomeEvent::OpenConnection(connection_id.clone()))))
                .child(db_icon)
                .child(div().h(ds(20.)).w_1().flex_shrink_0().rounded_full().bg(parse_hex(connection.color.as_deref())))
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(text_sm(div()).font_weight(FontWeight::MEDIUM).truncate().child(connection.name.clone()))
                        .child(text_xs(div()).text_color(muted).truncate().child(connection.subtitle.clone())),
                )
                .child(icon(IconName::FilePlusCorner, 16., muted))
        });
        let quick = card(&theme)
            // `grid-cols-[minmax(0,1.2fr)_minmax(0,0.8fr)]`.
            .when(wide_main, |card| card.flex_basis(px(0.)).flex_grow(1.2))
            .child(card_header(&theme).child(t(cx, "welcome.quickConnections")))
            .children(rows)
            .when(self.recent.is_empty(), |card| {
                card.child(text_sm(div().px_4().py_8()).text_color(muted).child(t(cx, "sidebar.noConnections")))
            });

        let shortcuts = card(&theme)
            .when(wide_main, |card| card.flex_basis(px(0.)).flex_grow(0.8))
            .child(card_header(&theme).child(t(cx, "welcome.shortcuts")))
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .p_2()
                    .child(
                        shortcut(
                            "welcome-new-connection",
                            IconName::Plus,
                            t(cx, "toolbar.newConnection"),
                            true,
                            &theme,
                        )
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::NewConnection))),
                    )
                    .child({
                        // `:disabled="!hasConnections"`.
                        let has_connections = self.stats.connections > 0;
                        shortcut(
                            "welcome-new-query",
                            IconName::FilePlusCorner,
                            t(cx, "toolbar.newQuery"),
                            has_connections,
                            &theme,
                        )
                        .when(has_connections, |button| {
                            button.on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::NewQuery)))
                        })
                    })
                    .child(
                        shortcut("welcome-history", IconName::History, t(cx, "history.title"), true, &theme)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::ShowHistory))),
                    )
                    .child(
                        shortcut("welcome-import", IconName::Download, t(cx, "sidebar.import"), true, &theme)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::ImportConnections))),
                    )
                    .child(
                        text_xs(div().mt_2().min_w_0().px_3().py_2())
                            .line_height(ds(20.))
                            .rounded(theme.radius_md)
                            .bg(with_opacity(theme.muted, 0.3))
                            .text_color(muted)
                            .child(
                                h_flex()
                                    .items_start()
                                    .gap_1()
                                    .child(div().pt(ds(3.)).child(icon(IconName::Search, 14., muted)))
                                    .child(div().flex_1().min_w_0().child(t(cx, "welcome.tip"))),
                            ),
                    ),
            );
        let main = div()
            .flex()
            .when(wide_main, |grid| grid.flex_row().items_start())
            .when(!wide_main, |grid| grid.flex_col())
            .min_w_0()
            .gap_4()
            .child(quick)
            .child(shortcuts);

        // `WelcomeScreen.vue:121-137`: one row per ranked file, divided by a border.
        let saved_rows = self.saved_sql.iter().enumerate().map(|(index, item)| {
            let selector = format!("welcome-sql-history-{index}");
            let id = item.id.clone();
            let hover = with_opacity(theme.muted, 0.4);
            let mut detail = vec![item.connection_name.clone()];
            if !item.database.is_empty() {
                detail.push(item.database.clone());
            }
            if let Some(folder) = item.folder_name.as_ref().filter(|f| !f.is_empty()) {
                detail.push(folder.clone());
            }
            if item.open_count > 0 {
                detail.push(
                    crate::i18n::t_args(cx, "welcome.sqlHistoryOpenCount", &[("count", &item.open_count.to_string())])
                        .to_string(),
                );
            }
            h_flex()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .w_full()
                .min_w_0()
                .items_center()
                .gap_3()
                .overflow_hidden()
                .px_4()
                .py_3()
                .when(index > 0, |row| row.border_t_1().border_color(theme.border))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(WelcomeEvent::OpenSavedSql(id.clone()))))
                .child(icon(IconName::History, 16., muted))
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(text_sm(div()).font_weight(FontWeight::MEDIUM).truncate().child(item.name.clone()))
                        .child(text_xs(div()).text_color(muted).truncate().child(detail.join(" · "))),
                )
                .child(icon(IconName::FilePlusCorner, 16., muted))
        });
        let history = card(&theme)
            .child(
                card_header(&theme)
                    .child(icon(IconName::History, 16., theme.foreground))
                    .child(div().min_w_0().truncate().child(t(cx, "welcome.sqlHistory"))),
            )
            .children(saved_rows)
            .when(self.saved_sql.is_empty(), |card| {
                card.child(
                    text_sm(div().debug_selector(|| "welcome-sql-history-empty".into()).px_4().py_8())
                        .text_color(muted)
                        .child(t(cx, "welcome.sqlHistoryEmpty")),
                )
            });

        let link_color = theme.primary;
        let mcp = card(&theme).bg(with_opacity(theme.muted, 0.1)).px_5().py_4().child(
            h_flex()
                .min_w_0()
                .items_start()
                .gap_3()
                .child(div().mt(ds(2.)).child(icon(IconName::Sparkles, 16., muted)))
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(text_sm(div()).font_weight(FontWeight::MEDIUM).child(t(cx, "welcome.mcpTitle")))
                        .child(
                            text_xs(div().mt_1())
                                .line_height(ds(20.))
                                .text_color(muted)
                                .child(t(cx, "welcome.mcpDescription")),
                        )
                        .child(
                            h_flex()
                                .mt_2()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .rounded(theme.radius_sm)
                                        .bg(theme.muted)
                                        .px_2()
                                        .py(ds(2.))
                                        .text_size(ds(11.))
                                        .font_family("Menlo")
                                        .child("npx @dbx-app/mcp-server"),
                                )
                                .child(
                                    text_xs(div().id("welcome-mcp-learn-more"))
                                        .text_color(link_color)
                                        .cursor_pointer()
                                        .hover(|style| style.underline())
                                        .on_click(|_, _, cx| cx.open_url(MCP_GUIDE_URL))
                                        .child(t(cx, "welcome.mcpLearnMore")),
                                ),
                        ),
                ),
        );

        let footer_color = with_opacity(muted, 0.6);
        let foreground = theme.foreground;
        let footer = h_flex()
            .mt_2()
            .justify_center()
            .items_center()
            .gap_3()
            .text_size(ds(11.))
            .text_color(footer_color)
            .child(format!("DBX v{APP_VERSION}"))
            .child("·")
            .child(
                div()
                    .id("welcome-github")
                    .cursor_pointer()
                    .hover(move |style| style.text_color(foreground))
                    .on_click(|_, _, cx| cx.open_url(GITHUB_URL))
                    .child("GitHub"),
            );

        div()
            .id("welcome-screen")
            .debug_selector(|| "welcome-screen".into())
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .mx_auto()
                    .min_h_full()
                    .w_full()
                    .max_w(ds(1024.))
                    .justify_center()
                    .gap_6()
                    .px_8()
                    .py_10()
                    .child(stats)
                    .child(main)
                    .child(history)
                    .child(mcp)
                    .child(footer),
            )
    }
}

/// Reads the recent ids from the settings store, if present.
pub(super) fn stored_recent_ids(cx: &App) -> Vec<String> {
    cx.try_global::<crate::settings::SettingsStore>()
        .map(|store| parse_recent_connection_ids(store.raw(RECENT_CONNECTION_IDS_KEY)))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(value: Value) -> ConnectionConfig {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn recent_ids_parse_like_vue() {
        assert_eq!(parse_recent_connection_ids(Some(&json!([" a ", "a", 3, "b"]))), ["a", "b"]);
        assert_eq!(parse_recent_connection_ids(Some(&json!("[\"x\",\"y\"]"))), ["x", "y"]);
        assert!(parse_recent_connection_ids(Some(&json!("{bad"))).is_empty());
        assert!(parse_recent_connection_ids(None).is_empty());
        let many = json!(["1", "2", "3", "4", "5", "6"]);
        assert_eq!(parse_recent_connection_ids(Some(&many)).len(), MAX_RECENT_CONNECTIONS);
    }

    #[test]
    fn recording_a_recent_connection_puts_it_first() {
        let history = vec!["a".to_string(), "b".to_string()];
        assert_eq!(record_recent_connection(&history, "b"), ["b", "a"]);
        assert_eq!(record_recent_connection(&history, " c "), ["c", "a", "b"]);
        assert_eq!(record_recent_connection(&history, "  "), history);
        let full: Vec<String> = ["1", "2", "3", "4", "5"].iter().map(|s| s.to_string()).collect();
        assert_eq!(record_recent_connection(&full, "6"), ["6", "1", "2", "3", "4"]);
    }

    #[test]
    fn remote_endpoints_are_redacted_like_vue() {
        let remote = config(json!({
            "id": "p", "name": "db.example.com", "db_type": "postgres", "host": "db.example.com",
            "port": 5432, "username": "", "password": "",
        }));
        let row = RecentConnection::from_config(&remote);
        assert_eq!(row.name, "db.***.com:****");
        assert_eq!(row.subtitle, "POSTGRES · db.***.com:****");
        let local = config(json!({
            "id": "s", "name": "Local", "db_type": "sqlite", "host": "/tmp/a.sqlite",
            "port": 0, "username": "", "password": "",
        }));
        assert_eq!(RecentConnection::from_config(&local).subtitle, "SQLITE · /tmp/a.sqlite");
        assert_eq!(redact_host("10.0.0.1"), "10.***.***.1");
        assert_eq!(redact_host("localhost"), "***");
    }

    #[test]
    fn hex_colors_fall_back_to_gray() {
        assert_eq!(parse_hex(Some("#ff0000")), gpui_kit::rgb(0xff0000));
        assert_eq!(parse_hex(Some("#f00")), gpui_kit::rgb(0xff0000));
        assert_eq!(parse_hex(None), gpui_kit::rgb(0x9ca3af));
    }
}
