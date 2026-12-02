//! What a tab shows: title, tooltip, mode label, icon, colour wash and dirty style (P2.7 Task 1, pure).
//!
//! Mirrors `lib/tabs/tabPresentation.ts` (`TP`): `tabDisplayTitle` (:79-178), `tabTooltipLines`
//! (:180-218), `tabModeLabel` (:472-494), `tabDatabaseIconType` (:496-509), `tabIconClass` (:511-539),
//! `tabColorStyle` (:541-562), `dirtyTabTitleStyle` (:564-574), `databaseDisplayNameForTab` (:56-62),
//! `isPreviewTab` (:64-68), `isEventObjectBrowserTab` (:70-72), and the icon chain of
//! `components/layout/TabModeIcon.vue`. Every mode Vue knows is ported for its title branch, so a
//! restored Tauri tab (mongo, redis, etcd, ...) shows the right title. Fixture replay:
//! `tests/tabs_parity.rs`.

use dbx_core::models::connection::ConnectionConfig;

use super::model::TabRecord;
use crate::i18n::Translate;
use crate::query::rules::js_trim;
use crate::query::target::{connection_display_name, database_display_name};
use crate::sidebar::layout::{OrderEntry, SidebarLayout};
use crate::sidebar::view::parse_connection_color;

/// Everything the presentation reads besides the tab: its connection (`getConfig(connectionId)`)
/// and its group path. `group_path` is `findConnectionGroupPath` joined with `" / "`: `None` when the
/// layout does not place the connection, `Some("")` for a top-level connection.
pub struct TabCtx<'a> {
    pub tab: &'a TabRecord,
    pub connection: Option<&'a ConnectionConfig>,
    pub group_path: Option<&'a str>,
}

/// `findConnectionGroupPath` (`lib/sidebar/sidebarLayout.ts:297-316`): the display names of the groups
/// holding a connection, outermost first; empty at top level; `None` when it is not in the layout.
pub fn connection_group_path(layout: &SidebarLayout, connection_id: &str) -> Option<Vec<String>> {
    fn visit(layout: &SidebarLayout, entries: &[OrderEntry], id: &str, path: &mut Vec<String>) -> Option<Vec<String>> {
        for entry in entries {
            match entry {
                OrderEntry::Connection { id: entry_id } => {
                    if entry_id == id {
                        return Some(path.clone());
                    }
                }
                OrderEntry::Group { id: group_id, children } => {
                    let Some(group) = layout.groups.iter().find(|group| &group.id == group_id) else { continue };
                    path.push(group.name.clone());
                    if let Some(found) = visit(layout, children, id, path) {
                        return Some(found);
                    }
                    path.pop();
                }
            }
        }
        None
    }
    visit(layout, &layout.order, connection_id, &mut Vec::new())
}

fn connection_name(c: &TabCtx) -> String {
    connection_display_name(c.connection, &c.tab.connection_id)
}

fn database_name(c: &TabCtx, t: Translate) -> String {
    database_display_name(c.connection, &c.tab.database, t)
}

/// `isPreviewTab`.
pub fn is_preview_tab(c: &TabCtx) -> bool {
    c.connection.is_some_and(|connection| connection.name.starts_with("[Preview]"))
}

/// `isEventObjectBrowserTab`.
pub fn is_event_object_browser_tab(tab: &TabRecord) -> bool {
    tab.mode.as_str() == "objects"
        && (tab.object_browser_str("initialObjectFilter") == Some("events")
            || tab.object_browser_has("eventName")
            || tab.object_browser_has("eventCreateRequestId"))
}

/// `queryTitle`: the tab's own title when it is named, saved or an object's source.
fn query_title(tab: &TabRecord) -> Option<&str> {
    if tab.custom_title || tab.saved_sql_id.is_some() || tab.has_object_source() {
        Some(js_trim(&tab.title)).filter(|title| !title.is_empty())
    } else {
        None
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// `name@database` or just `name` when compact.
fn at(compact: bool, name: &str, suffix: &str) -> String {
    if compact {
        name.to_string()
    } else {
        format!("{name}@{suffix}")
    }
}

/// `tabDisplayTitle`.
pub fn display_title(c: &TabCtx, compact: bool, t: Translate) -> String {
    let tab = c.tab;
    let database = database_name(c, t);
    let conn = connection_name(c);
    if is_preview_tab(c) {
        return tab.title.clone();
    }
    if c.connection.is_some_and(|connection| connection.db_type.as_str() == "redis") {
        return if tab.database.is_empty() { conn } else { database };
    }
    let mode = tab.mode.as_str();
    if mode == "data" {
        if let Some(table) = non_empty(tab.table_name.as_deref()) {
            if compact {
                return table.to_string();
            }
            return match non_empty(tab.table_meta_schema()).filter(|schema| *schema != tab.database) {
                Some(schema) => format!("{table}@{database}.{schema}"),
                None => format!("{table}@{database}"),
            };
        }
    }
    if mode == "query" {
        if let Some(title) = query_title(tab) {
            return title.to_string();
        }
        return at(compact, &conn, &database);
    }
    let sql = non_empty(Some(&tab.sql));
    match mode {
        "mongo" | "vector" | "hbase" if sql.is_some() => return at(compact, sql.unwrap_or_default(), &database),
        "mongo-gridfs" => return at(compact, &t("tabs.gridfs", &[]), &database),
        "mongo-bucket" => {
            let last = tab.title.rsplit('.').next().filter(|last| !last.is_empty());
            let bucket = non_empty(tab.mongo_bucket_name()).or(sql).or(last).unwrap_or(&tab.title);
            return at(compact, bucket, &database);
        }
        "redis" => return at(compact, &conn, &database),
        "etcd" | "zookeeper" | "consul" => return at(compact, &conn, "keys"),
        "etcd-dashboard" => return at(compact, &conn, "dashboard"),
        "etcd-access-control" => return at(compact, &conn, &t("tabs.etcdAccessControl", &[])),
        "nacos-access-control" => return at(compact, &conn, &t("tabs.nacosAccessControl", &[])),
        "consul-overview" => return at(compact, &conn, &t("consul.ui.overview", &[])),
        "mqtt" => return format!("{conn} - {}", t("connection.mqttConsoleTitle", &[])),
        "dolt-version-control" => {
            let branch = tab.workspace_branch().map(js_trim).filter(|branch| !branch.is_empty());
            return format!("{conn} VCS@{database}{}", branch.map_or(String::new(), |branch| format!(".{branch}")));
        }
        "databases" => {
            let label = t("tabs.databases", &[]);
            return if compact { label } else { format!("{label}@{conn}") };
        }
        "objects" => {
            if is_event_object_browser_tab(tab) {
                let event = non_empty(tab.object_browser_str("eventName"))
                    .map_or_else(|| t("tree.events", &[]), str::to_string);
                return at(compact, &event, &database);
            }
            let schema = non_empty(tab.object_browser_str("schema"));
            let scope = match non_empty(tab.catalog.as_deref()) {
                Some(catalog) => format!("{catalog}.{database}"),
                None => database.clone(),
            };
            return if compact {
                schema.map_or(scope, str::to_string)
            } else {
                schema.map_or(scope.clone(), |schema| format!("{schema}@{scope}"))
            };
        }
        "users" => {
            let label = t("tabs.users", &[]);
            return if compact { label } else { format!("{label}@{conn}") };
        }
        _ => {}
    }
    tab.title.clone()
}

/// `tableCommentTooltipValue`: whitespace collapsed, at most 50 characters, with an ellipsis.
fn table_comment_tooltip(comment: Option<&str>) -> Option<String> {
    const MAX: usize = 50;
    let normalized = comment?.split(is_js_space).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    let chars: Vec<char> = normalized.chars().collect();
    Some(if chars.len() <= MAX { normalized } else { format!("{}…", chars[..MAX - 1].iter().collect::<String>()) })
}

/// JS `\s`.
fn is_js_space(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}'
}

/// `tabTooltipLines`: `(label, value)` rows.
pub fn tooltip_lines(c: &TabCtx, t: Translate) -> Vec<(String, String)> {
    let tab = c.tab;
    let mut lines = vec![(t("tabs.tooltipConnection", &[]), connection_name(c))];
    if let Some(group) = c.group_path {
        let group = if group.is_empty() { t("connectionGroup.ungroupedLabel", &[]) } else { group.to_string() };
        if !group.is_empty() {
            lines.push((t("tabs.tooltipGroup", &[]), group));
        }
    }
    lines.push((t("tabs.tooltipDatabase", &[]), database_name(c, t)));
    let mode = tab.mode.as_str();
    if mode == "query" && query_title(tab).is_some() {
        lines.insert(0, (t("tabs.tooltipTitle", &[]), tab.title.clone()));
    }
    if mode == "query" {
        if let Some(path) = tab.external_path() {
            lines.push((t("tabs.tooltipFilePath", &[]), path.to_string()));
            if tab.external.as_ref().is_some_and(|link| link.missing) {
                lines.push((t("tabs.tooltipFileStatus", &[]), t("tabs.externalFileMissing", &[])));
            }
        }
    }
    if mode == "data" {
        if let Some(table) = non_empty(tab.table_name.as_deref()) {
            lines.push((t("tabs.tooltipTable", &[]), table.to_string()));
            if let Some(comment) = table_comment_tooltip(tab.table_comment.as_deref()) {
                lines.push((t("tabs.tooltipTableComment", &[]), comment));
            }
        }
    }
    let sql = non_empty(Some(&tab.sql));
    match mode {
        "mongo" | "vector" if sql.is_some() => {
            lines.push((t("tabs.tooltipCollection", &[]), tab.sql.clone()));
        }
        "hbase" if sql.is_some() => lines.push((t("tabs.tooltipTable", &[]), tab.sql.clone())),
        "mongo-gridfs" => lines.push((t("tabs.gridfs", &[]), t("tabs.gridfs", &[]))),
        "mongo-bucket" => {
            let value = non_empty(tab.mongo_bucket_name()).or(sql).unwrap_or(&tab.title).to_string();
            lines.push((t("tabs.gridfs", &[]), value));
        }
        "objects" => {
            if let Some(schema) = non_empty(tab.object_browser_str("schema")) {
                lines.push((t("tabs.tooltipSchema", &[]), schema.to_string()));
            }
        }
        _ => {}
    }
    lines
}

/// `tabModeLabel`.
pub fn mode_label(c: &TabCtx, t: Translate) -> String {
    let tab = c.tab;
    let key = match tab.mode.as_str() {
        "data" => "tabs.table",
        "query" => "tabs.sql",
        "mongo" => "tabs.mongo",
        "mongo-gridfs" | "mongo-bucket" => "tabs.gridfs",
        "vector" => "tabs.vector",
        "hbase" => return "HBase".to_string(),
        "redis" => "tabs.redis",
        "etcd" => "tabs.etcd",
        "etcd-dashboard" => "tabs.etcdDashboard",
        "etcd-access-control" => "tabs.etcdAccessControl",
        "nacos-access-control" => "tabs.nacosAccessControl",
        "zookeeper" => "tabs.zookeeper",
        "consul" => "tabs.consul",
        "consul-overview" => "consul.ui.overview",
        "nacos" => return "Nacos".to_string(),
        "databases" => "tabs.databases",
        _ if is_event_object_browser_tab(tab) => "tree.events",
        "objects" => "tabs.objects",
        "users" => "tabs.users",
        "dolt-version-control" => "doltVersionControl.title",
        other => return other.to_string(),
    };
    t(key, &[])
}

/// `tabDatabaseIconType`: the `DatabaseIcon` type; `mq` for a connection that is gone, and the MQ
/// brand from the profile or `external_config.systemKind`.
pub fn database_icon_type(c: &TabCtx) -> String {
    let Some(connection) = c.connection else { return "mq".to_string() };
    if connection.db_type.as_str() == "mq" {
        let kind = connection
            .external_config
            .as_ref()
            .and_then(|config| config.get("systemKind"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let profile = connection.driver_profile.as_deref();
        for brand in ["kafka", "rocketmq", "rabbitmq", "pulsar"] {
            if profile == Some(brand) || kind == brand {
                return brand.to_string();
            }
        }
    }
    non_empty(connection.driver_profile.as_deref()).unwrap_or(connection.db_type.as_str()).to_string()
}

/// The glyph `TabModeIcon.vue` draws (lucide names, `DbIcon` is `DatabaseIcon.vue`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabIcon {
    AlertTriangle,
    Eye,
    /// lucide `Database`.
    Database,
    /// `DatabaseIcon` for an MQ tab, by `database_icon_type`.
    DbIcon(String),
    Table,
    TableProperties,
    KeyRound,
    Gauge,
    ShieldCheck,
    Network,
    Clock,
    UsersRound,
    PencilRuler,
    ScrollText,
    Braces,
    Zap,
    ListTree,
    Link2,
    Package,
    FileCode,
    CalendarClock,
    Activity,
    Code2,
}

/// `TabModeIcon.vue`'s `v-if` chain, in order.
pub fn tab_icon(c: &TabCtx) -> TabIcon {
    let tab = c.tab;
    let mode = tab.mode.as_str();
    let object = tab.object_source_type();
    let table_type = tab.table_type().map(str::to_uppercase);
    if tab.external.as_ref().is_some_and(|link| link.missing) {
        return TabIcon::AlertTriangle;
    }
    if matches!(object, Some("VIEW" | "MATERIALIZED_VIEW"))
        || matches!(table_type.as_deref(), Some("VIEW" | "MATERIALIZED_VIEW"))
    {
        return TabIcon::Eye;
    }
    match mode {
        "redis" => return TabIcon::Database,
        "data" | "mongo" | "hbase" => return TabIcon::Table,
        "mq" => return TabIcon::DbIcon(database_icon_type(c)),
        "vector" => return TabIcon::TableProperties,
        "etcd" | "zookeeper" | "consul" => return TabIcon::KeyRound,
        "consul-overview" | "etcd-dashboard" | "mysql-dashboard" | "postgres-dashboard" | "nacos-dashboard" => {
            return TabIcon::Gauge
        }
        "etcd-access-control" => return TabIcon::ShieldCheck,
        "nacos" => return TabIcon::Network,
        "databases" => return TabIcon::Database,
        _ => {}
    }
    if is_event_object_browser_tab(tab) {
        return TabIcon::Clock;
    }
    match mode {
        "objects" => return TabIcon::TableProperties,
        "users" => return TabIcon::UsersRound,
        "structure" => return TabIcon::PencilRuler,
        _ => {}
    }
    match object {
        Some("PROCEDURE") => return TabIcon::ScrollText,
        Some("FUNCTION" | "TYPE") => return TabIcon::Braces,
        Some("TRIGGER") => return TabIcon::Zap,
        Some("EVENT" | "JOB") => return TabIcon::Clock,
        Some("SEQUENCE") => return TabIcon::ListTree,
        Some("SYNONYM") => return TabIcon::Link2,
        Some("PACKAGE") => return TabIcon::Package,
        Some("PACKAGE_BODY" | "TYPE_BODY") => return TabIcon::FileCode,
        _ => {}
    }
    match mode {
        "dameng-jobs" => TabIcon::CalendarClock,
        "processlist" | "sqlserver-trace" => TabIcon::Activity,
        "dolt-version-control" => TabIcon::Gauge,
        _ => TabIcon::Code2,
    }
}

/// The Tailwind colour class `tabIconClass` picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconTone {
    /// `""`: the icon keeps its own colours.
    None,
    /// `text-amber-600 dark:text-amber-400`: the linked file is missing.
    MissingFile,
    Purple500,
    Indigo500,
    Blue500,
    Amber500,
    Orange300,
    Orange400,
    Emerald500,
    Sky500,
    Cyan500,
    Cyan400,
    Violet500,
    Violet400,
    /// `text-primary`.
    Primary,
    Red400,
    Green500,
    Green400,
    /// `text-amber-500 dark:text-amber-400`: databases and object browsers.
    Folder,
    /// `text-blue-600 dark:text-blue-400`: the default (SQL).
    Default,
}

impl IconTone {
    /// The class string, as Vue writes it.
    pub fn class(self) -> &'static str {
        match self {
            IconTone::None => "",
            IconTone::MissingFile => "text-amber-600 dark:text-amber-400",
            IconTone::Purple500 => "text-purple-500",
            IconTone::Indigo500 => "text-indigo-500",
            IconTone::Blue500 => "text-blue-500",
            IconTone::Amber500 => "text-amber-500",
            IconTone::Orange300 => "text-orange-300",
            IconTone::Orange400 => "text-orange-400",
            IconTone::Emerald500 => "text-emerald-500",
            IconTone::Sky500 => "text-sky-500",
            IconTone::Cyan500 => "text-cyan-500",
            IconTone::Cyan400 => "text-cyan-400",
            IconTone::Violet500 => "text-violet-500",
            IconTone::Violet400 => "text-violet-400",
            IconTone::Primary => "text-primary",
            IconTone::Red400 => "text-red-400",
            IconTone::Green500 => "text-green-500",
            IconTone::Green400 => "text-green-400",
            IconTone::Folder => "text-amber-500 dark:text-amber-400",
            IconTone::Default => "text-blue-600 dark:text-blue-400",
        }
    }

    /// The Tailwind v4 palette colour as `0xRRGGBB`, for `dark`; `None` for the tones that follow the
    /// theme (`None`, `Primary`).
    pub fn rgb(self, dark: bool) -> Option<u32> {
        Some(match self {
            IconTone::None | IconTone::Primary => return None,
            IconTone::MissingFile | IconTone::Folder if dark => 0xffb900,
            IconTone::MissingFile => 0xe17100,
            IconTone::Folder => 0xfe9a00,
            IconTone::Purple500 => 0xad46ff,
            IconTone::Indigo500 => 0x615fff,
            IconTone::Blue500 => 0x3080ff,
            IconTone::Amber500 => 0xfe9a00,
            IconTone::Orange300 => 0xffb86a,
            IconTone::Orange400 => 0xff8904,
            IconTone::Emerald500 => 0x00bc7d,
            IconTone::Sky500 => 0x00a6f4,
            IconTone::Cyan500 => 0x00b8db,
            IconTone::Cyan400 => 0x00d3f3,
            IconTone::Violet500 => 0x8e51ff,
            IconTone::Violet400 => 0xa684ff,
            IconTone::Red400 => 0xff6467,
            IconTone::Green500 => 0x00c950,
            IconTone::Green400 => 0x05df72,
            IconTone::Default if dark => 0x54a2ff,
            IconTone::Default => 0x155dfc,
        })
    }
}

/// `tabIconClass`.
pub fn icon_tone(c: &TabCtx) -> IconTone {
    let tab = c.tab;
    let mode = tab.mode.as_str();
    if tab.external.as_ref().is_some_and(|link| link.missing) {
        return IconTone::MissingFile;
    }
    if mode == "mq" {
        return IconTone::None;
    }
    match tab.object_source_type() {
        Some("VIEW") => return IconTone::Purple500,
        Some("MATERIALIZED_VIEW") => return IconTone::Indigo500,
        Some("PROCEDURE") => return IconTone::Blue500,
        Some("FUNCTION") => return IconTone::Amber500,
        Some("TRIGGER") => return IconTone::Orange300,
        Some("EVENT" | "JOB") => return IconTone::Orange400,
        Some("SEQUENCE") => return IconTone::Emerald500,
        Some("SYNONYM") => return IconTone::Sky500,
        Some("PACKAGE") => return IconTone::Cyan500,
        Some("PACKAGE_BODY") => return IconTone::Cyan400,
        Some("TYPE") => return IconTone::Violet500,
        Some("TYPE_BODY") => return IconTone::Violet400,
        _ => {}
    }
    if is_event_object_browser_tab(tab) {
        return IconTone::Orange400;
    }
    if mode == "users" {
        return IconTone::Primary;
    }
    if mode == "redis" {
        return IconTone::Red400;
    }
    let table_type = tab.table_type().map(str::to_uppercase);
    if mode == "data" && table_type.as_deref() == Some("VIEW") {
        return IconTone::Purple500;
    }
    if mode == "data" && table_type.as_deref() == Some("MATERIALIZED_VIEW") {
        return IconTone::Indigo500;
    }
    if mode == "databases" || mode == "objects" {
        return IconTone::Folder;
    }
    if mode == "data" && c.connection.is_some_and(|connection| connection.db_type.as_str() == "dynamodb") {
        return IconTone::Amber500;
    }
    match mode {
        "data" | "hbase" => IconTone::Green500,
        "mongo" => IconTone::Green400,
        "vector" => IconTone::Cyan400,
        "structure" => IconTone::Blue500,
        _ => IconTone::Default,
    }
}

/// `tabColorStyle` as data. Colours are `("#rrggbb", alpha)`, or `("foreground", alpha)` for the
/// foreground tint over the background (`color-mix(in srgb, var(--foreground) 18%, var(--background))`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wash {
    /// `--app-tab-background`.
    pub background: Option<(String, f32)>,
    /// `--app-tab-hover-background`.
    pub hover: Option<(String, f32)>,
    /// `borderColor` as a colour.
    pub border: Option<(String, f32)>,
    /// `boxShadow: inset 0 -2px 0 color-mix(in srgb, var(--foreground) 72%, transparent)`.
    pub inset_indicator: bool,
    /// `borderColor: var(--ring)`.
    pub ring_border: bool,
}

impl Wash {
    /// Vue returns `undefined`: nothing to apply.
    pub fn is_empty(&self) -> bool {
        *self == Wash::default()
    }
}

/// `tabColorStyle(tab, active, isClassic)` for a connection colour (`connectionColor`, `""` for none).
pub fn colour_wash(color: Option<&str>, active: bool, classic: bool) -> Wash {
    let tint = |alpha: f32| {
        color
            .filter(|color| !color.is_empty())
            .and_then(parse_connection_color)
            .map(|[r, g, b]| (format!("#{r:02x}{g:02x}{b:02x}"), alpha))
    };
    if color.is_none_or(str::is_empty) {
        if !active {
            return Wash::default();
        }
        let background = Some(("foreground".to_string(), 0.18));
        return if classic {
            Wash { background, inset_indicator: true, ..Wash::default() }
        } else {
            Wash { background, ring_border: true, ..Wash::default() }
        };
    }
    if classic {
        return Wash {
            background: tint(if active { 0.24 } else { 0.07 }),
            hover: tint(0.14),
            inset_indicator: active,
            ..Wash::default()
        };
    }
    Wash {
        background: tint(if active { 0.24 } else { 0.09 }),
        hover: tint(0.16),
        border: tint(if active { 0.72 } else { 0.18 }),
        ..Wash::default()
    }
}

/// `dirtyTabTitleStyle`: italic, weight 700, `skewX(-8deg)` about the left centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DirtyStyle {
    pub italic: bool,
    pub font_weight: u16,
    pub skew_x_deg: f32,
}

pub fn dirty_title_style(dirty: bool) -> Option<DirtyStyle> {
    dirty.then_some(DirtyStyle { italic: true, font_weight: 700, skew_x_deg: -8.0 })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::model::TabMode;
    use super::*;

    fn english(key: &str, args: &[(&str, &str)]) -> String {
        use crate::i18n::{I18n, Locale};
        static TABLE: std::sync::OnceLock<I18n> = std::sync::OnceLock::new();
        TABLE.get_or_init(|| I18n::new(Locale::En)).translate(key, args)
    }

    fn connection(fields: serde_json::Value) -> ConnectionConfig {
        let mut base = json!({ "id": "c1", "name": "Prod", "db_type": "postgres", "host": "h", "port": 1, "username": "u", "password": "" });
        for (key, value) in fields.as_object().expect("object") {
            base[key] = value.clone();
        }
        serde_json::from_value(base).expect("config")
    }

    fn tab(mode: &str) -> TabRecord {
        TabRecord::blank("t".into(), 1, "c1", "app", TabMode::from_vue(mode))
    }

    #[test]
    fn titles_follow_vue() {
        fn c(tab: &TabRecord) -> TabCtx<'_> {
            static CONN: std::sync::OnceLock<ConnectionConfig> = std::sync::OnceLock::new();
            TabCtx { tab, connection: Some(CONN.get_or_init(|| connection(json!({})))), group_path: None }
        }
        let mut q = tab("query");
        assert_eq!(display_title(&c(&q), false, &english), "Prod@app");
        assert_eq!(display_title(&c(&q), true, &english), "Prod");
        q.custom_title = true;
        q.title = " Mine ".into();
        assert_eq!(display_title(&c(&q), true, &english), "Mine");
        let mut d = tab("data");
        d.table_name = Some("users".into());
        d.schema = Some("public".into());
        assert_eq!(display_title(&c(&d), false, &english), "users@app.public");
        assert_eq!(display_title(&c(&d), true, &english), "users");
        let mut e = tab("objects");
        e.extra.insert("objectBrowser".into(), json!({ "eventName": "ev" }));
        assert_eq!(display_title(&c(&e), false, &english), "ev@app");
        assert_eq!(mode_label(&c(&e), &english), "Events");
        let o = tab("something-new");
        assert_eq!(mode_label(&c(&o), &english), "something-new");
    }

    #[test]
    fn group_path_and_tooltip_group_line() {
        let layout = SidebarLayout::from_value(Some(&json!({
            "groups": [{ "id": "g1", "name": "Team", "collapsed": false }, { "id": "g2", "name": "Backend", "collapsed": false }],
            "order": [
                { "type": "group", "id": "g1", "children": [{ "type": "group", "id": "g2", "connectionIds": ["c1"] }] },
                { "type": "connection", "id": "c2" }
            ]
        })));
        assert_eq!(connection_group_path(&layout, "c1"), Some(vec!["Team".to_string(), "Backend".to_string()]));
        assert_eq!(connection_group_path(&layout, "c2"), Some(vec![]));
        assert_eq!(connection_group_path(&layout, "zz"), None);
        let conn = connection(json!({}));
        let t = tab("query");
        let lines = |path| tooltip_lines(&TabCtx { tab: &t, connection: Some(&conn), group_path: path }, &english);
        assert_eq!(lines(Some("Team / Backend"))[1].1, "Team / Backend");
        assert_eq!(lines(Some(""))[1].0, english("tabs.tooltipGroup", &[]));
        assert_eq!(lines(None).len(), 2);
    }

    #[test]
    fn wash_and_dirty_style() {
        assert!(colour_wash(None, false, true).is_empty());
        assert!(colour_wash(Some(""), false, false).is_empty());
        assert_eq!(colour_wash(Some("#ff0000"), true, true).background, Some(("#ff0000".to_string(), 0.24)));
        assert!(colour_wash(Some("#ff0000"), true, true).inset_indicator);
        assert_eq!(colour_wash(Some("#f00"), false, false).border, Some(("#ff0000".to_string(), 0.18)));
        assert!(colour_wash(None, true, false).ring_border);
        assert_eq!(dirty_title_style(true).map(|s| s.font_weight), Some(700));
        assert_eq!(dirty_title_style(false), None);
    }

    #[test]
    fn icons_follow_the_vue_chain() {
        let conn = connection(json!({ "db_type": "mq", "driver_profile": "kafka" }));
        let mut m = tab("mq");
        let c = TabCtx { tab: &m, connection: Some(&conn), group_path: None };
        assert_eq!(tab_icon(&c), TabIcon::DbIcon("kafka".into()));
        assert_eq!(icon_tone(&c), IconTone::None);
        m.external = Some(super::super::model::ExternalLink {
            path: String::new(),
            version: None,
            ignored_version: None,
            missing: true,
        });
        let c = TabCtx { tab: &m, connection: None, group_path: None };
        assert_eq!(tab_icon(&c), TabIcon::AlertTriangle);
        assert_eq!(icon_tone(&c).class(), "text-amber-600 dark:text-amber-400");
        assert_eq!(database_icon_type(&c), "mq");
    }
}
