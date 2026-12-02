//! The pure half of the Instance Info dashboard (`RedisDashboard.vue`): INFO parsing, the six stat
//! cards, the filter, section titles and the choice of the node's INFO text. Every function is a
//! port of the SFC helper named next to it.

use serde_json::Value;

use crate::explain::js::to_fixed;
use crate::redis::safety::is_js_space;

#[derive(Clone, PartialEq, Eq)]
pub struct InfoEntry {
    pub key: String,
    pub value: String,
}

/// Lengths only: INFO carries paths, client addresses and key counts.
impl std::fmt::Debug for InfoEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InfoEntry").field("key_len", &self.key.len()).field("value_len", &self.value.len()).finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct InfoSection {
    pub name: String,
    pub entries: Vec<InfoEntry>,
}

impl std::fmt::Debug for InfoSection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InfoSection").field("name_len", &self.name.len()).field("entries", &self.entries.len()).finish()
    }
}

/// The select's options (`RD:392-396`), in seconds.
pub const AUTO_REFRESH_OPTIONS: [u32; 5] = [0, 1, 5, 15, 30];
/// The intervals a restore accepts (`RD:59`, R14): not the same list as the select's.
pub const RESTORABLE_INTERVALS: [u32; 5] = [0, 5, 10, 30, 60];

/// `parseInfoText` (`RD:112-125`).
pub fn parse_info_text(text: &str) -> Vec<InfoSection> {
    let mut sections: Vec<InfoSection> = Vec::new();
    for line in text.split('\n') {
        if let Some(name) = line.strip_prefix("# ") {
            sections.push(InfoSection { name: name.trim_matches(is_js_space).to_string(), entries: Vec::new() });
        } else if let (Some(current), Some(at)) = (sections.last_mut(), line.find(':')) {
            let value = &line[at + 1..];
            let value = value.strip_suffix('\r').unwrap_or(value);
            current.entries.push(InfoEntry { key: line[..at].to_string(), value: value.to_string() });
        }
    }
    sections
}

/// `findValue` (`RD:195-204`): the first entry named `key` in a section named `section`.
pub fn find_value<'a>(sections: &'a [InfoSection], section: &str, key: &str) -> Option<&'a str> {
    sections
        .iter()
        .filter(|candidate| candidate.name == section)
        .flat_map(|candidate| candidate.entries.iter())
        .find(|entry| entry.key == key)
        .map(|entry| entry.value.as_str())
}

/// `parseInt(text, 10)`: `None` is NaN. Leading white space, an optional sign, then the longest run of
/// ASCII digits; a run too long for a double is `Infinity`.
pub fn js_parse_int(text: &str) -> Option<f64> {
    let rest = text.trim_start_matches(is_js_space);
    let (negative, rest) = match rest.as_bytes().first() {
        Some(b'-') => (true, &rest[1..]),
        Some(b'+') => (false, &rest[1..]),
        _ => (false, rest),
    };
    let digits: &str = &rest[..rest.bytes().take_while(u8::is_ascii_digit).count()];
    if digits.is_empty() {
        return None;
    }
    let magnitude = digits.parse::<f64>().ok()?;
    Some(if negative { -magnitude } else { magnitude })
}

/// `Number.prototype.toLocaleString()` in en-US for an integral double: the shortest round-trip digits
/// (ICU pads a big double with zeros, `2**64` is `18,446,744,073,709,552,000`) grouped by three.
pub fn to_locale_en_us(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value < 0. { "-∞" } else { "∞" }.into();
    }
    let negative = value.is_sign_negative();
    let digits = format!("{}", value.abs());
    let (int, frac) = digits.split_once('.').unwrap_or((digits.as_str(), ""));
    let mut grouped = String::with_capacity(int.len() + int.len() / 3 + 1);
    for (at, digit) in int.chars().enumerate() {
        if at > 0 && (int.len() - at) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let frac = frac.get(..frac.len().min(3)).unwrap_or("").trim_end_matches('0');
    format!("{}{grouped}{}{frac}", if negative { "-" } else { "" }, if frac.is_empty() { "" } else { "." })
}

#[derive(Clone, PartialEq, Eq)]
pub struct StatCards {
    pub total_memory: String,
    pub used_memory: String,
    pub operations: String,
    pub hit_ratio: String,
    pub key_count: String,
    pub clients: String,
}

impl std::fmt::Debug for StatCards {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatCards")
            .field("total_memory_len", &self.total_memory.len())
            .field("used_memory_len", &self.used_memory.len())
            .field("operations_len", &self.operations.len())
            .field("hit_ratio_len", &self.hit_ratio.len())
            .field("key_count_len", &self.key_count.len())
            .field("clients_len", &self.clients.len())
            .finish()
    }
}

const NOT_AVAILABLE: &str = "N/A";

/// `||` of the memory cards: undefined and the empty string both fall through.
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.is_empty())
}

/// The `operation` and `connectedClients` cards: undefined is "N/A", NaN keeps the raw text.
fn grouped_count(value: Option<&str>) -> String {
    match value {
        None => NOT_AVAILABLE.into(),
        Some(text) => js_parse_int(text).map_or_else(|| text.to_string(), to_locale_en_us),
    }
}

/// `toFixed(2)` of any double, signs and non-finite values included.
fn to_fixed_2(x: f64) -> String {
    if x.is_nan() {
        "NaN".into()
    } else if x.is_infinite() {
        if x < 0. { "-Infinity" } else { "Infinity" }.into()
    } else if x < 0. {
        format!("-{}", to_fixed(-x, 2))
    } else {
        to_fixed(x, 2)
    }
}

/// `/keys=(\d+)/` on one value: the digits after the first `keys=` that has some.
fn keys_equals(value: &str) -> Option<f64> {
    let mut from = 0;
    while let Some(at) = value[from..].find("keys=") {
        let start = from + at + "keys=".len();
        let digits = value[start..].bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            return value[start..start + digits].parse().ok();
        }
        from = start;
    }
    None
}

/// The six card computeds (`RD:206-249`).
pub fn stat_cards(sections: &[InfoSection]) -> StatCards {
    let find = |section: &str, key: &str| find_value(sections, section, key);
    let hit_ratio = match (find("Stats", "keyspace_hits"), find("Stats", "keyspace_misses")) {
        (Some(hits), Some(misses)) => match (js_parse_int(hits), js_parse_int(misses)) {
            (Some(h), Some(m)) if h + m != 0. => format!("{}%", to_fixed_2(h / (h + m) * 100.)),
            _ => NOT_AVAILABLE.into(),
        },
        _ => NOT_AVAILABLE.into(),
    };
    let key_count = match sections.iter().find(|section| section.name == "Keyspace") {
        None => NOT_AVAILABLE.into(),
        Some(section) => to_locale_en_us(
            section.entries.iter().filter_map(|entry| keys_equals(&entry.value)).fold(0., |total, keys| total + keys),
        ),
    };
    StatCards {
        total_memory: non_empty(find("Memory", "total_system_memory_human"))
            .or_else(|| non_empty(find("Memory", "maxmemory_human")))
            .unwrap_or(NOT_AVAILABLE)
            .to_string(),
        used_memory: non_empty(find("Memory", "used_memory_human")).unwrap_or(NOT_AVAILABLE).to_string(),
        operations: grouped_count(find("Stats", "total_commands_processed")),
        hit_ratio,
        key_count,
        clients: grouped_count(find("Clients", "connected_clients")),
    }
}

/// `filteredSections` (`RD:254-263`): the trimmed, lower-cased query against the keys only; with no query
/// the sections come back as they are (empty ones included), with one the empty ones are dropped.
pub fn filter_sections(sections: &[InfoSection], query: &str) -> Vec<InfoSection> {
    let query = query.trim_matches(is_js_space).to_lowercase();
    if query.is_empty() {
        return sections.to_vec();
    }
    sections
        .iter()
        .map(|section| InfoSection {
            name: section.name.clone(),
            entries: section
                .entries
                .iter()
                .filter(|entry| entry.key.to_lowercase().contains(&query))
                .cloned()
                .collect(),
        })
        .filter(|section| !section.entries.is_empty())
        .collect()
}

/// `infoSectionI18nKeys` (`RD:63-77`).
pub fn section_title_key(name: &str) -> Option<&'static str> {
    Some(match name {
        "Server" => "redis.dashboard.sections.server",
        "Clients" => "redis.dashboard.sections.clients",
        "Memory" => "redis.dashboard.sections.memory",
        "Persistence" => "redis.dashboard.sections.persistence",
        "Stats" => "redis.dashboard.sections.stats",
        "Replication" => "redis.dashboard.sections.replication",
        "CPU" => "redis.dashboard.sections.cpu",
        "Modules" => "redis.dashboard.sections.modules",
        "Commandstats" => "redis.dashboard.sections.commandstats",
        "Errorstats" => "redis.dashboard.sections.errorstats",
        "Latencystats" => "redis.dashboard.sections.latencystats",
        "Cluster" => "redis.dashboard.sections.cluster",
        "Keyspace" => "redis.dashboard.sections.keyspace",
        _ => return None,
    })
}

#[derive(Clone, PartialEq, Eq)]
pub struct NodeAddr {
    pub host: String,
    pub port: u16,
}

impl std::fmt::Debug for NodeAddr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeAddr").field("host_len", &self.host.len()).finish_non_exhaustive()
    }
}

impl NodeAddr {
    /// `${host}:${port}` (`nodeOptions`).
    pub fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// `String(value)` of one element of the reply.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { js_string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `fetchInfo` `RD:138-166`: the INFO text of the selected node and, when no node list exists yet, the
/// nodes derived from the pairs (`addr.split(':')`, the port `parseInt || 6379`). `selected_addr` is the
/// node the select shows; with no list yet it is the restored address, which Vue selects right after it
/// derives the list (`restoreSelectedNode`) and before it reads the selection.
pub fn select_info_text(
    value: &Value,
    cluster_mode: bool,
    have_nodes: bool,
    selected_addr: Option<&str>,
) -> (String, Option<Vec<NodeAddr>>) {
    if let (true, Value::Array(items)) = (cluster_mode, value) {
        let pairs: Vec<(String, String)> = items
            .iter()
            .map(|item| match item {
                Value::Array(pair) if pair.len() >= 2 => (js_string(&pair[0]), js_string(&pair[1])),
                _ => (String::new(), String::new()),
            })
            .collect();
        let derived = (!have_nodes).then(|| {
            pairs
                .iter()
                .map(|(addr, _)| {
                    let mut parts = addr.split(':');
                    let host = parts.next().unwrap_or("").to_string();
                    let port = parts
                        .next()
                        .and_then(js_parse_int)
                        .filter(|port| (1. ..=65535.).contains(port))
                        .map_or(6379, |port| port as u16);
                    NodeAddr { host, port }
                })
                .collect::<Vec<_>>()
        });
        let found = selected_addr.and_then(|addr| pairs.iter().find(|(candidate, _)| candidate == addr));
        let text = found.or(pairs.first()).map(|(_, text)| text.clone()).unwrap_or_default();
        return (text, derived);
    }
    (value.as_str().map(str::to_string).unwrap_or_default(), None)
}
