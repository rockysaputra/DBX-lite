//! Tab organisation (P2.7 Task 4, pure): grouping, group labels and colours, sorting and the strip
//! sections.
//!
//! Mirrors `components/layout/EditorGroupTabBar.vue` (`TB`): `tabGroupKey` / `databaseTabGroupKey`
//! (:372-386), `compareTabGroupKeys` (:388-393), `tabGroupDefaultLabel` (:474-489),
//! `tabGroupId` (:504-506), `defaultTabGroupColor` (:669-674), `sortDisplayedTabs` (:434-456),
//! `buildStripEntries` (:844-862), `stripSections` (:866-873) and `hasHorizontalFixedRows` (:212).
//!
//! The title sort is `localeCompare(…, undefined, { sensitivity: "base", numeric: true })`: an
//! ICU-style collation reduced to what tab titles need (see [`collate`]). The fixture's
//! `titleCollator` (recorded by `scripts/gpui/tabs-parity.mjs` from `Intl.Collator`) is the oracle.

use std::cmp::Ordering;
use std::collections::HashMap;

use dbx_core::models::connection::ConnectionConfig;

use super::model::{TabId, TabRecord, TabStore};
use super::presentation::TabCtx;
use crate::settings::editor::TabPlacement;

/// `tabGroupMode` (`settings.tabGroup`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TabGroupMode {
    #[default]
    None,
    DatabaseType,
    Database,
    Connection,
}

impl TabGroupMode {
    /// `normalizeTabGroupMode`: anything unknown is `none`.
    pub fn parse(value: &str) -> Self {
        match value {
            "database-type" => Self::DatabaseType,
            "database" => Self::Database,
            "connection" => Self::Connection,
            _ => Self::None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::DatabaseType => "database-type",
            Self::Database => "database",
            Self::Connection => "connection",
        }
    }

    pub fn is_on(self) -> bool {
        self != Self::None
    }
}

/// `tabSortMode` (`settings.tabSort`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TabSortMode {
    #[default]
    Manual,
    CreatedAsc,
    TitleAsc,
}

impl TabSortMode {
    /// `normalizeTabSortMode`: anything unknown is `manual`.
    pub fn parse(value: &str) -> Self {
        match value {
            "created-asc" => Self::CreatedAsc,
            "title-asc" => Self::TitleAsc,
            _ => Self::Manual,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::CreatedAsc => "created-asc",
            Self::TitleAsc => "title-asc",
        }
    }
}

/// One `tabGroupCustomizations` value: a name and / or a colour (`#rrggbb`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabGroupCustomization {
    pub name: Option<String>,
    pub color: Option<String>,
}

impl TabGroupCustomization {
    /// `!!(customization?.name || customization?.color)`.
    pub fn is_set(&self) -> bool {
        self.name.as_deref().is_some_and(|name| !name.is_empty())
            || self.color.as_deref().is_some_and(|color| !color.is_empty())
    }
}

/// The customisations as the settings accessor returns them.
pub fn customizations_from_settings(
    raw: &serde_json::Map<String, serde_json::Value>,
) -> HashMap<String, TabGroupCustomization> {
    raw.iter()
        .map(|(key, value)| {
            let field = |name: &str| value.get(name).and_then(|v| v.as_str()).map(str::to_string);
            (key.clone(), TabGroupCustomization { name: field("name"), color: field("color") })
        })
        .collect()
}

/// `tabGroupPalette` (`TB:466`).
pub const TAB_GROUP_PALETTE: [&str; 8] =
    ["#2563eb", "#d97706", "#7c3aed", "#059669", "#dc2626", "#0891b2", "#db2777", "#475569"];

/// `maxlength="80"` of the group name input.
pub const GROUP_NAME_MAX: usize = 80;

/// `databaseTabGroupKey` (`TB:372-379`): JSON `[connectionId, catalog, database]`. Redis ignores the
/// database (its catalog slot stays, the database is the literal `"redis"`); a connection-level tab
/// has no database scope, so its catalog cannot split the group.
fn database_group_key(tab: &TabRecord, connection: Option<&ConnectionConfig>) -> String {
    let catalog = tab.catalog.as_deref().unwrap_or("");
    let key = if connection.is_some_and(|connection| connection.db_type.as_str() == "redis") {
        serde_json::json!([tab.connection_id, catalog, "redis"])
    } else {
        let catalog = if tab.database.is_empty() { "" } else { catalog };
        serde_json::json!([tab.connection_id, catalog, tab.database])
    };
    key.to_string()
}

/// `tabGroupKey` (`TB:381-386`); `None` when grouping is off.
pub fn tab_group_key(mode: TabGroupMode, tab: &TabRecord, connection: Option<&ConnectionConfig>) -> Option<String> {
    match mode {
        TabGroupMode::None => None,
        TabGroupMode::Connection => Some(tab.connection_id.clone()),
        TabGroupMode::Database => Some(database_group_key(tab, connection)),
        TabGroupMode::DatabaseType => {
            let from_connection = connection.and_then(|connection| {
                connection
                    .driver_profile
                    .clone()
                    .filter(|profile| !profile.is_empty())
                    .or_else(|| Some(connection.db_type.as_str().to_string()).filter(|kind| !kind.is_empty()))
            });
            Some(
                from_connection
                    .or_else(|| Some(tab.connection_id.clone()).filter(|id| !id.is_empty()))
                    .unwrap_or_else(|| "unknown".to_string()),
            )
        }
    }
}

/// `tabGroupCustomizationKey`: `"<mode>:<key>"`.
pub fn customization_key(mode: TabGroupMode, key: &str) -> String {
    format!("{}:{key}", mode.as_str())
}

/// `tabGroupId`: pinned and regular tabs form separate clusters even under the same key.
pub fn tab_group_id(pinned: bool, mode: TabGroupMode, key: &str) -> String {
    format!("{}:{}:{key}", if pinned { "fixed" } else { "regular" }, mode.as_str())
}

fn connection_label(tab: &TabRecord, connection: Option<&ConnectionConfig>) -> String {
    connection
        .map(|connection| connection.name.as_str())
        .filter(|name| !name.is_empty())
        .map_or_else(|| tab.connection_id.clone(), str::to_string)
}

fn connection_target_label(tab: &TabRecord, connection: Option<&ConnectionConfig>) -> String {
    match connection {
        Some(connection) if !connection.host.trim().is_empty() => {
            format!("{}:{}", connection.host.trim(), connection.port)
        }
        _ => tab.connection_id.clone(),
    }
}

/// `databaseTabGroupBaseLabel` (`TB:409-413`).
fn database_base_label(tab: &TabRecord, connection: Option<&ConnectionConfig>) -> String {
    if connection.is_some_and(|connection| connection.db_type.as_str() == "redis") || tab.database.is_empty() {
        return connection_label(tab, connection);
    }
    match tab.catalog.as_deref().filter(|catalog| !catalog.is_empty()) {
        Some(catalog) => format!("{} · {catalog}", tab.database),
        None => tab.database.clone(),
    }
}

/// `tabGroupDefaultLabel` (`TB:474-489`) for each key of the pane's tabs, the first tab of a key
/// speaking for it (the header's tab). A custom name wins (`tabGroupLabel`, `TB:499-501`).
///
/// Database mode de-duplicates equal labels of different identities: with the connection name,
/// then with host and port, then with the connection id.
pub fn group_labels(
    mode: TabGroupMode,
    keys: &[(String, TabCtx)],
    custom: &HashMap<String, TabGroupCustomization>,
) -> HashMap<String, String> {
    // base label -> identity key -> (connection label, target label)
    let mut identities: HashMap<String, HashMap<String, (String, String)>> = HashMap::new();
    if mode == TabGroupMode::Database {
        for (key, ctx) in keys {
            identities.entry(database_base_label(ctx.tab, ctx.connection)).or_default().insert(
                key.clone(),
                (connection_label(ctx.tab, ctx.connection), connection_target_label(ctx.tab, ctx.connection)),
            );
        }
    }
    let mut labels = HashMap::new();
    for (key, ctx) in keys {
        if labels.contains_key(key) {
            continue;
        }
        let default = default_label(mode, ctx, &identities);
        let name = custom
            .get(&customization_key(mode, key))
            .and_then(|entry| entry.name.clone())
            .filter(|name| !name.is_empty());
        labels.insert(key.clone(), name.unwrap_or(default));
    }
    labels
}

/// The label before any customisation (also the edit dialog's title and placeholder).
pub fn default_label(
    mode: TabGroupMode,
    ctx: &TabCtx,
    identities: &HashMap<String, HashMap<String, (String, String)>>,
) -> String {
    let (tab, connection) = (ctx.tab, ctx.connection);
    match mode {
        TabGroupMode::Connection => connection_label(tab, connection),
        TabGroupMode::Database => {
            let base = database_base_label(tab, connection);
            let Some(same_label) = identities.get(&base) else { return base };
            if same_label.len() <= 1 {
                return base;
            }
            let connection_name = connection_label(tab, connection);
            let same_name: Vec<&(String, String)> =
                same_label.values().filter(|(name, _)| *name == connection_name).collect();
            if same_name.len() <= 1 {
                return format!("{base} · {connection_name}");
            }
            let target = connection_target_label(tab, connection);
            if same_name.iter().filter(|(_, label)| *label == target).count() <= 1 {
                return format!("{base} · {connection_name} · {target}");
            }
            format!("{base} · {connection_name} · {target} · {}", tab.connection_id)
        }
        _ => connection
            .and_then(|connection| {
                connection
                    .driver_label
                    .clone()
                    .filter(|label| !label.is_empty())
                    .or_else(|| connection.driver_profile.clone().filter(|profile| !profile.is_empty()))
                    .or_else(|| Some(connection.db_type.as_str().to_string()).filter(|kind| !kind.is_empty()))
            })
            .unwrap_or_else(|| tab.connection_id.clone()),
    }
}

/// `defaultTabGroupColor` + `resolvedTabGroupColor` (`TB:669-678`): the customised colour, else the
/// connection's colour in connection mode, else `palette[|hash(key)| % 8]` with the 32-bit
/// `hash = hash * 31 + codePoint` of the key.
pub fn group_colour(
    mode: TabGroupMode,
    key: &str,
    connection: Option<&ConnectionConfig>,
    custom: Option<&TabGroupCustomization>,
) -> String {
    if let Some(color) = custom.and_then(|entry| entry.color.as_deref()).filter(|color| !color.is_empty()) {
        return color.to_string();
    }
    default_group_colour(mode, key, connection)
}

/// The colour with no customisation (the dialog's fallback swatch).
pub fn default_group_colour(mode: TabGroupMode, key: &str, connection: Option<&ConnectionConfig>) -> String {
    if mode == TabGroupMode::Connection {
        if let Some(color) =
            connection.and_then(|connection| connection.color.as_deref()).filter(|color| !color.is_empty())
        {
            return color.to_string();
        }
    }
    let mut hash: i32 = 0;
    for character in key.chars() {
        hash = hash.wrapping_mul(31).wrapping_add(character as i32);
    }
    // `Math.abs(i32::MIN)` is 2147483648, which is 0 mod 8.
    let index = (i64::from(hash).unsigned_abs() % TAB_GROUP_PALETTE.len() as u64) as usize;
    TAB_GROUP_PALETTE[index].to_string()
}

// ---------------------------------------------------------------------------------------------
// Title collation
// ---------------------------------------------------------------------------------------------

/// One collation element: its class (symbols < digits < letters < everything else) and weight.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Element {
    /// Whitespace and punctuation, in the CLDR root order.
    Symbol(u8),
    /// A run of digits with the leading zeros stripped (compared by length, then text).
    Number(String),
    /// A base letter, case and accents ignored.
    Letter(char),
    /// Anything else (CJK ...), by code point.
    Other(u32),
}

/// CLDR root order of the ASCII symbols (`Intl.Collator` with the default non-ignorable
/// alternate handling): whitespace first, then `_ - , ; : ! ? . ' " ( ) [ ] { } @ * / \ & # % ` ^ + < = > | ~ $`.
const SYMBOL_ORDER: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// Folds a Latin letter to its base letter (accents are ignored at `sensitivity: "base"`).
fn base_letter(c: char) -> Option<char> {
    if c.is_ascii_alphabetic() {
        return Some(c.to_ascii_lowercase());
    }
    const FOLDS: &[(&str, char)] = &[
        ("àáâãäåāăąǎ", 'a'),
        ("çćĉċč", 'c'),
        ("ďđ", 'd'),
        ("èéêëēĕėęě", 'e'),
        ("ĝğġģ", 'g'),
        ("ĥħ", 'h'),
        ("ìíîïĩīĭįı", 'i'),
        ("ĵ", 'j'),
        ("ķ", 'k'),
        ("ĺļľŀł", 'l'),
        ("ñńņňŉ", 'n'),
        ("òóôõöøōŏőǒ", 'o'),
        ("ŕŗř", 'r'),
        ("śŝşšß", 's'),
        ("ţťŧ", 't'),
        ("ùúûüũūŭůűųǔ", 'u'),
        ("ŵ", 'w'),
        ("ýÿŷ", 'y'),
        ("źżž", 'z'),
    ];
    let lower = c.to_lowercase().next().unwrap_or(c);
    FOLDS.iter().find(|(chars, _)| chars.contains(lower)).map(|(_, base)| *base)
}

fn elements(text: &str) -> Vec<Element> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            let mut digits = String::from(c);
            while let Some(next) = chars.peek().filter(|next| next.is_ascii_digit()) {
                digits.push(*next);
                chars.next();
            }
            let trimmed = digits.trim_start_matches('0');
            out.push(Element::Number(if trimmed.is_empty() { "0".to_string() } else { trimmed.to_string() }));
        } else if let Some(base) = base_letter(c) {
            out.push(Element::Letter(base));
        } else if let Some(rank) = SYMBOL_ORDER.find(c) {
            out.push(Element::Symbol(rank as u8));
        } else if c.is_whitespace() {
            out.push(Element::Symbol(0));
        } else if c.is_alphanumeric() {
            out.push(Element::Other(c.to_lowercase().next().unwrap_or(c) as u32));
        } else {
            // Unknown punctuation and symbols sort after the ASCII ones, before the digits.
            out.push(Element::Symbol(u8::MAX));
        }
    }
    out
}

fn compare_elements(left: &Element, right: &Element) -> Ordering {
    match (left, right) {
        (Element::Number(a), Element::Number(b)) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
        _ => left.cmp(right),
    }
}

/// `a.localeCompare(b, undefined, { sensitivity: "base", numeric: true })`: case and accents do not
/// matter, digit runs compare by value, a prefix sorts first. `Equal` means "no difference at this
/// level", which the caller breaks with the stored index.
pub fn collate(left: &str, right: &str) -> Ordering {
    let (a, b) = (elements(left), elements(right));
    for (x, y) in a.iter().zip(b.iter()) {
        let order = compare_elements(x, y);
        if order != Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

/// `compareTabGroupKeys` (`TB:388-393`): collation, with the raw text breaking a tie so clusters stay
/// contiguous.
pub fn compare_group_keys(left: &str, right: &str) -> Ordering {
    if left == right {
        return Ordering::Equal;
    }
    collate(left, right).then_with(|| left.cmp(right))
}

// ---------------------------------------------------------------------------------------------
// Sorting and sections
// ---------------------------------------------------------------------------------------------

/// `sortDisplayedTabs` (`TB:434-456`): with a group mode on, the group key comes first; then the
/// sort mode (`manual` keeps the stored order); the stored index breaks every tie (the sort is
/// stable). `titles` holds each tab's display title for the title sort.
pub fn sort_displayed_tabs(
    ids: &[TabId],
    titles: &HashMap<TabId, String>,
    store: &TabStore,
    mode: TabSortMode,
    group: TabGroupMode,
    key_of: &dyn Fn(&TabId) -> Option<String>,
) -> Vec<TabId> {
    let mut entries: Vec<(usize, &TabId)> = ids.iter().enumerate().collect();
    let keys: HashMap<&TabId, String> = if group.is_on() {
        ids.iter().map(|id| (id, key_of(id).unwrap_or_default())).collect()
    } else {
        HashMap::new()
    };
    let title = |id: &TabId| titles.get(id).map(String::as_str).unwrap_or("");
    let created = |index: usize, id: &TabId| store.tab(id).map_or(index as i64, |tab| tab.created_at);
    entries.sort_by(|(left_index, left), (right_index, right)| {
        if group.is_on() {
            let order = compare_group_keys(&keys[*left], &keys[*right]);
            if order != Ordering::Equal {
                return order;
            }
        }
        let order = match mode {
            TabSortMode::Manual => Ordering::Equal,
            TabSortMode::CreatedAsc => created(*left_index, left).cmp(&created(*right_index, right)),
            TabSortMode::TitleAsc => collate(title(left), title(right)),
        };
        order.then_with(|| left_index.cmp(right_index))
    });
    entries.into_iter().map(|(_, id)| id.clone()).collect()
}

/// A strip section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// Pinned tabs (`fixed`).
    Fixed,
    Regular,
}

/// `hasHorizontalFixedRows` (`TB:212`): pinned tabs get their own row only when both pinned and
/// regular (or special) tabs exist, in a horizontal placement.
pub fn has_horizontal_fixed_rows(placement: TabPlacement, has_pinned: bool, has_regular_or_special: bool) -> bool {
    !is_vertical(placement) && has_pinned && has_regular_or_special
}

pub fn is_vertical(placement: TabPlacement) -> bool {
    matches!(placement, TabPlacement::Left | TabPlacement::Right)
}

/// `stripSections` (`TB:866-873`): the vertical bar lists fixed then regular; only pinned tabs (and
/// no special page) show just the fixed row; without a fixed row everything is the regular one;
/// top placement puts the regular row above the fixed row, the others the fixed row first.
pub fn strip_sections(placement: TabPlacement, has_pinned: bool, has_regular_or_special: bool) -> Vec<Section> {
    if is_vertical(placement) {
        return vec![Section::Fixed, Section::Regular];
    }
    if has_pinned && !has_regular_or_special {
        return vec![Section::Fixed];
    }
    if !has_horizontal_fixed_rows(placement, has_pinned, has_regular_or_special) {
        return vec![Section::Regular];
    }
    if placement == TabPlacement::Top {
        vec![Section::Regular, Section::Fixed]
    } else {
        vec![Section::Fixed, Section::Regular]
    }
}

/// `StripEntry` (`TB:818`): a header before each cluster, then its pills.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StripEntry {
    Header { tab: TabId, key: String, pinned: bool, count: usize },
    Tab { tab: TabId, group_first: bool, group_last: bool, grouping: bool },
}

/// `buildStripEntries` (`TB:844-862`) over one sorted section. `keys` is empty when grouping is
/// off, else one key per id.
pub fn build_strip_entries(ids: &[TabId], keys: &[String], pinned: bool) -> Vec<StripEntry> {
    let grouping = !keys.is_empty();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for key in keys {
        *counts.entry(key.as_str()).or_default() += 1;
    }
    let mut entries = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        let first = grouping && (index == 0 || keys[index - 1] != keys[index]);
        let last = grouping && (index == ids.len() - 1 || keys[index + 1] != keys[index]);
        if first {
            entries.push(StripEntry::Header {
                tab: id.clone(),
                key: keys[index].clone(),
                pinned,
                count: counts.get(keys[index].as_str()).copied().unwrap_or(0),
            });
        }
        entries.push(StripEntry::Tab { tab: id.clone(), group_first: first, group_last: last, grouping });
    }
    entries
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::tabs::model::TabMode;

    fn connection(value: serde_json::Value) -> ConnectionConfig {
        let mut base = json!({
            "id": "c1", "name": "Main", "db_type": "postgres", "host": "localhost", "port": 5432,
            "username": "u", "password": ""
        });
        for (key, field) in value.as_object().unwrap() {
            base[key] = field.clone();
        }
        serde_json::from_value(base).expect("connection config")
    }

    fn tab(id: &str, connection_id: &str, database: &str, catalog: Option<&str>) -> TabRecord {
        let mut record = TabRecord::blank(id.into(), 1, connection_id, database, TabMode::Query);
        record.catalog = catalog.map(str::to_string);
        record
    }

    #[test]
    fn group_key_per_mode_and_redis_ignores_db() {
        let pg = connection(json!({}));
        let redis = connection(json!({ "db_type": "redis" }));
        let aurora = connection(json!({ "driver_profile": "aurora" }));
        let t = tab("t", "c1", "app", Some("cat"));
        assert_eq!(tab_group_key(TabGroupMode::None, &t, Some(&pg)), None);
        assert_eq!(tab_group_key(TabGroupMode::Connection, &t, Some(&pg)).as_deref(), Some("c1"));
        assert_eq!(tab_group_key(TabGroupMode::Database, &t, Some(&pg)).as_deref(), Some(r#"["c1","cat","app"]"#));
        // A connection-level tab: the catalog cannot split the group.
        let bare = tab("t", "c1", "", Some("cat"));
        assert_eq!(tab_group_key(TabGroupMode::Database, &bare, Some(&pg)).as_deref(), Some(r#"["c1","",""]"#));
        // Redis keeps the catalog slot and ignores the database.
        let redis_tab = tab("t", "c1", "3", None);
        assert_eq!(
            tab_group_key(TabGroupMode::Database, &redis_tab, Some(&redis)).as_deref(),
            Some(r#"["c1","","redis"]"#)
        );
        let other_db = tab("u", "c1", "7", None);
        assert_eq!(
            tab_group_key(TabGroupMode::Database, &redis_tab, Some(&redis)),
            tab_group_key(TabGroupMode::Database, &other_db, Some(&redis))
        );
        // Type: driver profile, else the database type, else the connection id, else "unknown".
        assert_eq!(tab_group_key(TabGroupMode::DatabaseType, &t, Some(&aurora)).as_deref(), Some("aurora"));
        assert_eq!(tab_group_key(TabGroupMode::DatabaseType, &t, Some(&pg)).as_deref(), Some("postgres"));
        assert_eq!(tab_group_key(TabGroupMode::DatabaseType, &t, None).as_deref(), Some("c1"));
        let orphan = tab("t", "", "", None);
        assert_eq!(tab_group_key(TabGroupMode::DatabaseType, &orphan, None).as_deref(), Some("unknown"));
    }

    fn labels_of(mode: TabGroupMode, tabs: &[(TabRecord, Option<ConnectionConfig>)]) -> HashMap<String, String> {
        let keys: Vec<(String, TabCtx)> = tabs
            .iter()
            .map(|(tab, connection)| {
                (
                    tab_group_key(mode, tab, connection.as_ref()).unwrap(),
                    TabCtx { tab, connection: connection.as_ref(), group_path: None },
                )
            })
            .collect();
        group_labels(mode, &keys, &HashMap::new())
    }

    #[test]
    fn default_labels_dedupe_with_connection_then_host_port_then_id() {
        let a = connection(json!({ "id": "a", "name": "Prod", "host": "h1", "port": 1 }));
        let b = connection(json!({ "id": "b", "name": "Prod", "host": "h2", "port": 2 }));
        let c = connection(json!({ "id": "c", "name": "Staging" }));
        // Same database name on three connections: the label gains the connection name, and
        // the host and port when two connections share the name.
        let tabs = [
            (tab("1", "a", "app", None), Some(a.clone())),
            (tab("2", "b", "app", None), Some(b.clone())),
            (tab("3", "c", "app", None), Some(c.clone())),
        ];
        let labels = labels_of(TabGroupMode::Database, &tabs);
        assert_eq!(labels[r#"["a","","app"]"#], "app · Prod · h1:1");
        assert_eq!(labels[r#"["b","","app"]"#], "app · Prod · h2:2");
        assert_eq!(labels[r#"["c","","app"]"#], "app · Staging");
        // A unique label stays bare; a catalog joins with " · ".
        let single = [(tab("1", "a", "app", Some("cat")), Some(a.clone()))];
        assert_eq!(labels_of(TabGroupMode::Database, &single)[r#"["a","cat","app"]"#], "app · cat");
        // Equal name, host and port: the id closes the label.
        let d = connection(json!({ "id": "d", "name": "Prod", "host": "h1", "port": 1 }));
        let same = [(tab("1", "a", "app", None), Some(a)), (tab("2", "d", "app", None), Some(d))];
        let labels = labels_of(TabGroupMode::Database, &same);
        assert_eq!(labels[r#"["a","","app"]"#], "app · Prod · h1:1 · a");
        assert_eq!(labels[r#"["d","","app"]"#], "app · Prod · h1:1 · d");
        // A connection-level tab and Redis use the connection name.
        let redis = connection(json!({ "id": "r", "name": "Cache", "db_type": "redis" }));
        let redis_tabs = [(tab("1", "r", "3", None), Some(redis))];
        assert_eq!(labels_of(TabGroupMode::Database, &redis_tabs)[r#"["r","","redis"]"#], "Cache");
        // Connection mode: the name, else the id. Type mode: label, profile, type.
        let missing = [(tab("1", "ghost", "x", None), None), (tab("2", "c", "x", None), Some(c))];
        let labels = labels_of(TabGroupMode::Connection, &missing);
        assert_eq!((labels["ghost"].as_str(), labels["c"].as_str()), ("ghost", "Staging"));
        let typed = [(
            tab("1", "a", "x", None),
            Some(connection(json!({ "driver_label": "Aurora MySQL", "driver_profile": "aurora" }))),
        )];
        assert_eq!(labels_of(TabGroupMode::DatabaseType, &typed)["aurora"], "Aurora MySQL");
    }

    #[test]
    fn group_colour_default_and_custom() {
        // Hash of "c1": 99*31 + 49 = 3118 -> 3118 % 8 = 6 -> palette[6].
        assert_eq!(default_group_colour(TabGroupMode::Database, "c1", None), "#db2777");
        assert_eq!(default_group_colour(TabGroupMode::Database, "", None), TAB_GROUP_PALETTE[0]);
        // Wrapping: a long key stays inside the palette.
        let long = "x".repeat(500);
        assert!(TAB_GROUP_PALETTE.contains(&default_group_colour(TabGroupMode::Database, &long, None).as_str()));
        // The connection colour applies in connection mode only.
        let coloured = connection(json!({ "color": "#ff0000" }));
        assert_eq!(group_colour(TabGroupMode::Connection, "c1", Some(&coloured), None), "#ff0000");
        assert_eq!(group_colour(TabGroupMode::Database, "c1", Some(&coloured), None), "#db2777");
        // A customised colour wins; an empty one does not.
        let custom = TabGroupCustomization { name: None, color: Some("#123456".into()) };
        assert_eq!(group_colour(TabGroupMode::Connection, "c1", Some(&coloured), Some(&custom)), "#123456");
        let empty = TabGroupCustomization { name: Some("x".into()), color: Some(String::new()) };
        assert_eq!(group_colour(TabGroupMode::Connection, "c1", Some(&coloured), Some(&empty)), "#ff0000");
        assert!(TabGroupCustomization { name: Some("x".into()), color: None }.is_set());
        assert!(!TabGroupCustomization::default().is_set());
    }

    #[test]
    fn custom_name_overrides_the_default_label() {
        let pg = connection(json!({}));
        let tabs = [(tab("1", "c1", "app", None), Some(pg))];
        let mut custom = HashMap::new();
        custom.insert(
            customization_key(TabGroupMode::Connection, "c1"),
            TabGroupCustomization { name: Some("Mine".into()), color: None },
        );
        let (record, connection) = &tabs[0];
        let keys = vec![("c1".to_string(), TabCtx { tab: record, connection: connection.as_ref(), group_path: None })];
        assert_eq!(group_labels(TabGroupMode::Connection, &keys, &custom)["c1"], "Mine");
        assert_eq!(customization_key(TabGroupMode::Connection, "c1"), "connection:c1");
        assert_eq!(tab_group_id(true, TabGroupMode::Database, "k"), "fixed:database:k");
        assert_eq!(tab_group_id(false, TabGroupMode::Database, "k"), "regular:database:k");
    }

    fn store_with(records: &[(&str, i64)]) -> TabStore {
        let mut store = TabStore::new();
        for (id, created) in records {
            let mut record = TabRecord::blank((*id).into(), *created, "c1", "app", TabMode::Query);
            record.title = (*id).into();
            store.register(record, Default::default());
        }
        store
    }

    fn sorted(
        store: &TabStore,
        ids: &[&str],
        titles: &[(&str, &str)],
        mode: TabSortMode,
        group: TabGroupMode,
        keys: &[(&str, &str)],
    ) -> Vec<String> {
        let ids: Vec<TabId> = ids.iter().map(|id| id.to_string()).collect();
        let titles: HashMap<TabId, String> =
            titles.iter().map(|(id, title)| (id.to_string(), title.to_string())).collect();
        let keys: HashMap<String, String> = keys.iter().map(|(id, key)| (id.to_string(), key.to_string())).collect();
        sort_displayed_tabs(&ids, &titles, store, mode, group, &|id| keys.get(id).cloned())
    }

    #[test]
    fn sort_modes_and_group_first() {
        let store = store_with(&[("a", 30), ("b", 10), ("c", 20), ("d", 10)]);
        let ids = ["a", "b", "c", "d"];
        let titles = [("a", "zeta"), ("b", "Alpha"), ("c", "beta"), ("d", "alpha")];
        // Manual keeps the stored order.
        assert_eq!(sorted(&store, &ids, &titles, TabSortMode::Manual, TabGroupMode::None, &[]), ["a", "b", "c", "d"]);
        // Created ascending; equal times keep the stored index (b before d).
        assert_eq!(
            sorted(&store, &ids, &titles, TabSortMode::CreatedAsc, TabGroupMode::None, &[]),
            ["b", "d", "c", "a"]
        );
        // Title: case-insensitive, equal titles keep the stored index (Alpha = alpha, b before d).
        assert_eq!(sorted(&store, &ids, &titles, TabSortMode::TitleAsc, TabGroupMode::None, &[]), ["b", "d", "c", "a"]);
        // Grouping comes first: keys cluster, then the sort mode applies inside.
        let keys = [("a", "y"), ("b", "x"), ("c", "y"), ("d", "x")];
        assert_eq!(
            sorted(&store, &ids, &titles, TabSortMode::Manual, TabGroupMode::Connection, &keys),
            ["b", "d", "a", "c"]
        );
        assert_eq!(
            sorted(&store, &ids, &titles, TabSortMode::TitleAsc, TabGroupMode::Connection, &keys),
            ["b", "d", "c", "a"]
        );
        // Group keys compare naturally, with the raw text as the tie-break.
        assert_eq!(compare_group_keys("db2", "db10"), Ordering::Less);
        assert_eq!(compare_group_keys("a", "A"), "a".cmp("A"));
        assert_eq!(compare_group_keys("same", "same"), Ordering::Equal);
    }

    /// The fixture's `titleCollator` is `Intl.Collator` output for a fixed title list.
    #[test]
    fn title_sort_matches_vue_collator() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/tabs-parity.json")).expect("fixture");
        let collator = &fixture["titleCollator"];
        let sorted: Vec<String> =
            collator["sorted"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        // A stable sort of the recorded input order reproduces the recorded order.
        let titles_in_input_order = [
            "query_10",
            "query_2",
            "Query_3",
            "query_1",
            "a.sql",
            "A.sql",
            "b",
            "B",
            "ä",
            "a",
            "z",
            "Z",
            "users@app",
            "users@App",
            "file10.sql",
            "file9.sql",
            "file1.sql",
            "item 2",
            "item 10",
            "item-1",
            "_x",
            "1",
            "10",
            "2",
            "",
            " space",
            "Ünïcode",
            "unicode",
            "中文",
            "日本",
        ];
        let mut ours: Vec<String> = titles_in_input_order.iter().map(|title| title.to_string()).collect();
        ours.sort_by(|a, b| collate(a, b));
        assert_eq!(ours, sorted);
        for pair in collator["pairs"].as_array().unwrap() {
            let (a, b) = (pair["a"].as_str().unwrap(), pair["b"].as_str().unwrap());
            let want = pair["cmp"].as_i64().unwrap();
            let got = match collate(a, b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            };
            assert_eq!(got, want, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn strip_sections_per_placement() {
        use Section::*;
        use TabPlacement::*;
        // Only regular, or nothing pinned: one regular row.
        assert_eq!(strip_sections(Top, false, true), [Regular]);
        assert_eq!(strip_sections(Bottom, false, false), [Regular]);
        // Only pinned and no special page: just the fixed row.
        assert_eq!(strip_sections(Top, true, false), [Fixed]);
        assert_eq!(strip_sections(Left, true, false), [Fixed, Regular]);
        // Both: top puts the regular row above the fixed row, the others the fixed row first.
        assert_eq!(strip_sections(Top, true, true), [Regular, Fixed]);
        assert_eq!(strip_sections(Bottom, true, true), [Fixed, Regular]);
        // Vertical bars list fixed then regular, always.
        assert_eq!(strip_sections(Left, false, true), [Fixed, Regular]);
        assert_eq!(strip_sections(Right, true, true), [Fixed, Regular]);
        assert!(has_horizontal_fixed_rows(Top, true, true));
        assert!(!has_horizontal_fixed_rows(Left, true, true));
        assert!(!has_horizontal_fixed_rows(Top, true, false));
    }

    #[test]
    fn strip_entries_put_a_header_before_each_cluster() {
        let ids: Vec<TabId> = ["1", "2", "3", "4"].iter().map(|id| id.to_string()).collect();
        let keys: Vec<String> = ["a", "a", "b", "a"].iter().map(|key| key.to_string()).collect();
        let entries = build_strip_entries(&ids, &keys, false);
        let headers: Vec<(&str, usize)> = entries
            .iter()
            .filter_map(|entry| match entry {
                StripEntry::Header { key, count, .. } => Some((key.as_str(), *count)),
                _ => None,
            })
            .collect();
        // The cluster key "a" appears twice because the section is not contiguous; each header
        // carries the key's total count (`groupCounts`).
        assert_eq!(headers, [("a", 3), ("b", 1), ("a", 3)]);
        assert_eq!(entries.len(), 7);
        assert_eq!(
            entries[1],
            StripEntry::Tab { tab: "1".into(), group_first: true, group_last: false, grouping: true }
        );
        // No grouping: only tabs.
        let plain = build_strip_entries(&ids, &[], false);
        assert!(plain.iter().all(|entry| matches!(entry, StripEntry::Tab { grouping: false, .. })));
        assert_eq!(plain.len(), 4);
    }
}
