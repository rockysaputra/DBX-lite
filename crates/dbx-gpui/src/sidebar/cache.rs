//! The persisted tree cache (`lib/metadata/schemaTreeCache.ts`, `schema_cache` rows in dbx.db):
//! the envelope, the cache keys and the storage calls. Only tree data goes in a row (node ids,
//! labels, types and the scope fields the builders set); no connection config, so no password or
//! other secret can reach it (`cache_rows_hold_no_secrets`).
//!
//! The same table is read by the Tauri build, so the key format and the envelope are Vue's:
//! `schemaCacheKey` joins the `encodeURIComponent`-ed parts with `:` (connectionStore.ts:1853),
//! version 3 is written, versions 2 and 3 and a bare array are read.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dbx_core::models::connection::ConnectionConfig;
use regex::Regex;
use serde_json::{json, Value};

use super::children::{linked_runtime_database, linked_server_root_node, object_kinds_for_group};
use super::loader::{connection_lists_root_schemas, database_level, DatabaseLevel};
use super::node::{NodeType, TreeNode};
use crate::connections::js;
use crate::services::Services;

/// `SCHEMA_TREE_CACHE_TTL_MS` (schemaTreeCache.ts:1).
pub const SCHEMA_TREE_CACHE_TTL: Duration = Duration::from_secs(15 * 60);

fn ttl_ms() -> i64 {
    SCHEMA_TREE_CACHE_TTL.as_millis() as i64
}

// ---------------------------------------------------------------------------------------------
// Keys
// ---------------------------------------------------------------------------------------------

/// `schemaCacheKey`.
pub fn schema_cache_key(parts: &[&str]) -> String {
    parts.iter().map(|part| js::encode_uri_component(part)).collect::<Vec<_>>().join(":")
}

/// `ownerAwareMetadataCacheVersion` (connectionStore.ts:1857).
fn owner_aware(config: &ConnectionConfig, version: &str) -> String {
    if config.db_type.as_str() == "informix" {
        format!("{version}-informix-owner-v2")
    } else {
        version.to_string()
    }
}

fn system_flag(config: &ConnectionConfig) -> &'static str {
    if config.show_system_schemas {
        "show-system"
    } else {
        "hide-system"
    }
}

/// The key a node's children are cached under, or `None` when Vue does not cache that level
/// (table groups, leaves, extensions, linked servers, `load-more`, …).
///
/// - connection (`connectionRootCacheKey`, :2936): `databases-v2`, or `schemas` / `schemas-v2`
///   (Oracle) plus `show-system` / `hide-system` for connection-root-schema types;
/// - database: `sqlserver-schemas-grouped-v4` / `schemas-v3` / (folders) `objects-grouped-v8`;
/// - schema: `objects-grouped-v8`;
/// - object folders (`objectGroupCacheKey`, :1909): the folder's type and `objects-v8`
///   (`objects-v7` for Oracle).
///
/// The driver-profile suffix (`objectTreeProfile.cacheKey`) and the Xugu scopes belong to types
/// the Lite build does not offer.
pub fn cache_key(node: &TreeNode, config: &ConnectionConfig) -> Option<String> {
    cache_key_for(node, config, false)
}

/// [`cache_key`] for the display mode: the simple display keeps its rows under `objects-simple-v8`
/// (`sidebarObjectDisplay`), so the two modes never read each other's rows.
pub fn cache_key_for(node: &TreeNode, config: &ConnectionConfig, simple_display: bool) -> Option<String> {
    let objects_version = if simple_display { "objects-simple-v8" } else { "objects-grouped-v8" };
    let connection_id = node.connection_id.as_deref()?;
    let database = node.database.as_deref();
    match &node.node_type {
        NodeType::Connection => Some(if connection_lists_root_schemas(config) {
            let version = if config.db_type.as_str() == "oracle" { "schemas-v2" } else { "schemas" };
            schema_cache_key(&[connection_id, config.database.as_deref().unwrap_or(""), version, system_flag(config)])
        } else {
            schema_cache_key(&[connection_id, "databases-v2"])
        }),
        NodeType::Database => {
            let database = database?;
            Some(match database_level(config) {
                DatabaseLevel::SqlServerSchemas => {
                    schema_cache_key(&[connection_id, database, "sqlserver-schemas-grouped-v4", system_flag(config)])
                }
                DatabaseLevel::Schemas => schema_cache_key(&[
                    connection_id,
                    database,
                    &owner_aware(config, "schemas-v3"),
                    system_flag(config),
                ]),
                DatabaseLevel::Folders => {
                    schema_cache_key(&[connection_id, database, "", &owner_aware(config, objects_version)])
                }
            })
        }
        NodeType::Schema => {
            let database = database?;
            Some(schema_cache_key(&[
                connection_id,
                database,
                node.schema.as_deref().unwrap_or(""),
                &owner_aware(config, objects_version),
            ]))
        }
        NodeType::GroupExtensions => None,
        other => {
            object_kinds_for_group(other)?;
            let database = database?;
            let version = if config.db_type.as_str() == "oracle" {
                "objects-v7".to_string()
            } else {
                owner_aware(config, "objects-v8")
            };
            Some(schema_cache_key(&[
                connection_id,
                database,
                node.schema.as_deref().unwrap_or(""),
                other.as_str(),
                &version,
            ]))
        }
    }
}

/// `treeNodeSchemaCachePrefix` (lib/sidebar/treeNodeContext.ts:15): the prefix of every row under a
/// connection, database or schema row.
pub fn prefix_for_node(node: &TreeNode) -> Option<String> {
    let connection_id = node.connection_id.as_deref()?;
    match &node.node_type {
        NodeType::Connection => Some(format!("{}:", schema_cache_key(&[connection_id]))),
        NodeType::Database => Some(format!("{}:", schema_cache_key(&[connection_id, node.database.as_deref()?]))),
        NodeType::Schema => {
            let schema = node.schema.as_deref().filter(|schema| !schema.is_empty())?;
            Some(format!("{}:", schema_cache_key(&[connection_id, node.database.as_deref()?, schema])))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Envelope
// ---------------------------------------------------------------------------------------------

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// `new Date(ms).toISOString()` for years 0000-9999.
pub fn iso_string(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let of_day = ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3_600_000,
        of_day / 60_000 % 60,
        of_day / 1000 % 60,
        of_day % 1000
    )
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `Date.parse` for the ISO forms `toISOString` and `Date.parse` accept (date-only is UTC; a
/// date-time without an offset is read as UTC here, local time in JS). `None` is `NaN`.
pub fn parse_iso_ms(text: &str) -> Option<i64> {
    use std::sync::OnceLock;
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?(?:[T ](\d{2}):(\d{2})(?::(\d{2})(?:[.,](\d{1,9}))?)?)?\s*(Z|[+-]\d{2}:?\d{2})?$")
            .expect("ISO date pattern")
    });
    let caps = pattern.captures(text.trim())?;
    let number = |at: usize, default: i64| caps.get(at).map_or(default, |m| m.as_str().parse().unwrap_or(default));
    let (year, month, day) = (number(1, 0), number(2, 1), number(3, 1));
    if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    let (hour, minute, second) = (number(4, 0), number(5, 0), number(6, 0));
    let millis = caps.get(7).map_or(0, |m| {
        let digits = format!("{:0<3}", m.as_str());
        digits[..3].parse().unwrap_or(0)
    });
    if hour > 24 || minute > 59 || second > 59 || (hour == 24 && (minute, second, millis) != (0, 0, 0)) {
        return None;
    }
    let offset_minutes = match caps.get(8).map(|m| m.as_str()) {
        None | Some("Z") => 0,
        Some(offset) => {
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            let digits: String = offset.chars().filter(char::is_ascii_digit).collect();
            let (hours, minutes): (i64, i64) = (digits[..2].parse().ok()?, digits[2..].parse().ok()?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            sign * (hours * 60 + minutes)
        }
    };
    let day_ms = days_from_civil(year, month, day) * 86_400_000;
    Some(day_ms + ((hour * 60 + minute - offset_minutes) * 60 + second) * 1000 + millis)
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// `encodeSchemaTreeCache` (version 3).
pub fn encode(children: &[TreeNode], now_ms: i64) -> Value {
    json!({
        "version": 3,
        "cachedAt": iso_string(now_ms),
        "children": serde_json::to_value(children).unwrap_or_else(|_| json!([])),
    })
}

/// A decoded row: the children and whether the row is older than the TTL.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    pub children: Vec<TreeNode>,
    pub stale: bool,
    /// `tableSearchIndex` when present and well formed (Task 7 reads it).
    pub table_search_index: Option<Value>,
}

fn decode_table_search_index(value: Option<&Value>) -> Option<Value> {
    let index = value?.as_object()?;
    if index.get("complete") != Some(&json!(true)) || !index.get("indexedAt")?.is_string() {
        return None;
    }
    let entries = index.get("entries")?.as_array()?;
    let valid = entries.iter().all(|entry| {
        entry.as_object().is_some_and(|entry| {
            entry.get("name").is_some_and(Value::is_string)
                && entry.get("tableType").is_some_and(Value::is_string)
                && entry.get("comment").is_none_or(|comment| comment.is_null() || comment.is_string())
        })
    });
    valid.then(|| value.cloned()).flatten()
}

fn nodes_of(value: &Value) -> Option<Vec<TreeNode>> {
    serde_json::from_value(value.clone()).ok()
}

/// `decodeSchemaTreeCache`: version 2 or 3 with a parseable `cachedAt`, or a legacy bare array
/// (always stale). Anything else, and children that are not tree nodes, is a miss.
pub fn decode(payload: &Value, now_ms: i64) -> Option<Decoded> {
    if payload.is_array() {
        return Some(Decoded { children: nodes_of(payload)?, stale: true, table_search_index: None });
    }
    let envelope = payload.as_object()?;
    let version = envelope.get("version")?.as_f64()?;
    if version != 2.0 && version != 3.0 {
        return None;
    }
    let children = envelope.get("children").filter(|children| children.is_array())?;
    let cached_at = parse_iso_ms(envelope.get("cachedAt")?.as_str()?)?;
    Some(Decoded {
        children: nodes_of(children)?,
        stale: now_ms - cached_at >= ttl_ms(),
        table_search_index: decode_table_search_index(envelope.get("tableSearchIndex")),
    })
}

/// `stripTreeNodeExpansionState` (connectionStore.ts:2511): the cache never keeps UI state.
pub fn strip_expansion(nodes: &mut [TreeNode]) {
    for node in nodes {
        node.is_expanded = Some(false);
        if let Some(children) = node.children.as_mut() {
            strip_expansion(children);
        }
    }
}

fn is_saved_sql(node_type: &str) -> bool {
    matches!(node_type, "saved-sql-root" | "saved-sql-file" | "saved-sql-folder")
}

/// `stripDatabaseSavedSqlTreeNodes` (savedSqlDatabaseTree.ts:131): the Queries rows come from the
/// saved-SQL library, not from the database.
pub fn strip_saved_sql(nodes: Vec<TreeNode>) -> Vec<TreeNode> {
    nodes
        .into_iter()
        .filter(|node| !is_saved_sql(node.node_type.as_str()))
        .map(|mut node| {
            node.children = node.children.take().map(strip_saved_sql);
            if let Some(Value::Array(hidden)) = node.extra.get_mut("hiddenChildren") {
                hidden.retain(|child| !child.get("type").and_then(Value::as_str).is_some_and(is_saved_sql));
            }
            node
        })
        .collect()
}

/// `isConnectionUtilityNode` for the Lite types: the user-admin and Queries rows.
fn is_connection_utility(node: &TreeNode) -> bool {
    node.node_type == NodeType::UserAdmin || is_saved_sql(node.node_type.as_str())
}

/// What is written for a node's children: no UI state, no Queries rows, and for a connection
/// only the metadata rows, never an empty list (`savePersistedConnectionTreeChildren`, :2930).
pub fn rows_to_store(node: &TreeNode, children: &[TreeNode]) -> Option<Vec<TreeNode>> {
    let metadata: Vec<TreeNode> = if node.node_type == NodeType::Connection {
        children.iter().filter(|child| !is_connection_utility(child)).cloned().collect()
    } else {
        children.to_vec()
    };
    if node.node_type == NodeType::Connection && metadata.is_empty() {
        return None;
    }
    let mut rows = strip_saved_sql(metadata);
    strip_expansion(&mut rows);
    Some(rows)
}

/// What a hit shows (`loadPersistedTreeChildren`, :2519-2557): the stored rows with their
/// expansion cleared, then the rows the cache never holds put back: SQL Server's Linked Servers
/// row, every database's Queries row and the connection's user-admin row. A connection whose row
/// has no metadata children is a miss.
pub fn hydrate(node: &TreeNode, config: &ConnectionConfig, mut children: Vec<TreeNode>) -> Option<Vec<TreeNode>> {
    use super::children::{decorate_databases_with_queries, with_connection_utility_nodes, with_queries_root};
    use super::ordering::sort_children_for_parent;
    strip_expansion(&mut children);
    match node.node_type {
        NodeType::Connection => {
            let connection_id = node.connection_id.as_deref()?;
            if !children.iter().any(|child| !is_connection_utility(child)) {
                return None;
            }
            if config.db_type.as_str() == "sqlserver"
                && !children.iter().any(|child| child.node_type == NodeType::LinkedServerRoot)
            {
                children.push(linked_server_root_node(connection_id, &linked_runtime_database(config)));
            }
            let children = sort_children_for_parent(&node.node_type, children, Some(config.db_type.as_str()));
            Some(with_connection_utility_nodes(connection_id, config, decorate_databases_with_queries(children)))
        }
        NodeType::Database => Some(with_queries_root(
            node,
            sort_children_for_parent(&node.node_type, children, Some(config.db_type.as_str())),
        )),
        _ => Some(sort_children_for_parent(&node.node_type, children, Some(config.db_type.as_str()))),
    }
}

/// Whether a hit is always refreshed in the background, fresh or not: the connection root
/// (`loadDatabases` :4394) and object folders (`loadObjectGroupChildren` :5749-5753). Other
/// levels refresh only a stale row.
pub fn always_revalidates(node: &TreeNode) -> bool {
    node.node_type == NodeType::Connection
        || (node.node_type != NodeType::GroupExtensions && object_kinds_for_group(&node.node_type).is_some())
}

// ---------------------------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------------------------

/// `loadSchemaCache` + `decodeSchemaTreeCache`. A storage error is a miss (Vue's `.catch(() => null)`).
pub async fn read(services: &Services, key: &str) -> Option<Decoded> {
    match services.storage.load_schema_cache(key).await {
        Ok(Some(payload)) => decode(&payload, now_ms()),
        Ok(None) => None,
        Err(error) => {
            eprintln!("schema cache read failed: {error}");
            None
        }
    }
}

/// `savePersistedTreeChildren` (:2559): expansion and Queries rows are stripped; an error is swallowed.
pub async fn write(services: &Services, key: &str, children: &[TreeNode]) {
    let mut rows = strip_saved_sql(children.to_vec());
    strip_expansion(&mut rows);
    save(services, key, &rows).await;
}

/// [`write`] for a node's children (see [`rows_to_store`]).
pub async fn write_for_node(services: &Services, key: &str, node: &TreeNode, children: &[TreeNode]) {
    if let Some(rows) = rows_to_store(node, children) {
        save(services, key, &rows).await;
    }
}

async fn save(services: &Services, key: &str, rows: &[TreeNode]) {
    if let Err(error) = services.storage.save_schema_cache(key, &encode(rows, now_ms())).await {
        eprintln!("schema cache write failed: {error}");
    }
}

async fn delete_prefix(services: &Services, prefix: &str) {
    if let Err(error) = services.storage.delete_schema_cache_prefix(prefix).await {
        eprintln!("schema cache delete failed: {error}");
    }
}

/// `clearLoadedChildrenCache`'s persisted half (connectionStore.ts:3128-3136): deletes the raw and
/// the encoded prefix of the id (`delete_schema_cache_prefix`).
pub async fn invalidate_connection(services: &Services, connection_id: &str) {
    let raw = format!("{connection_id}:");
    let encoded = format!("{}:", schema_cache_key(&[connection_id]));
    delete_prefix(services, &raw).await;
    if encoded != raw {
        delete_prefix(services, &encoded).await;
    }
}

/// A refresh of a connection, database or schema row clears the rows under it first; other rows
/// are rewritten by the forced load.
pub async fn invalidate_node(services: &Services, node: &TreeNode) {
    if let Some(prefix) = prefix_for_node(node) {
        delete_prefix(services, &prefix).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database(id: &str) -> TreeNode {
        let mut node = TreeNode::new(id, "db", NodeType::Database);
        node.connection_id = Some("c1".into());
        node.database = Some("db".into());
        node.is_expanded = Some(true);
        node.children = Some(Vec::new());
        node
    }

    #[test]
    fn iso_round_trips() {
        assert_eq!(iso_string(1_794_052_800_000), "2026-11-07T12:00:00.000Z");
        assert_eq!(iso_string(0), "1970-01-01T00:00:00.000Z");
        for text in ["2026-11-07T12:00:00.000Z", "2024-02-29T23:59:59.999Z", "1999-12-31T00:00:00.001Z"] {
            assert_eq!(iso_string(parse_iso_ms(text).unwrap()), text);
        }
        assert_eq!(parse_iso_ms("2026-11-07"), Some(1_794_009_600_000));
        assert_eq!(parse_iso_ms("2026-11-07T13:00:00+01:00"), Some(1_794_052_800_000));
        assert_eq!(parse_iso_ms("not a date"), None);
        assert_eq!(parse_iso_ms("2026-13-01"), None);
        assert_eq!(parse_iso_ms("2026-02-30"), None);
    }

    #[test]
    fn decode_edges() {
        let now = 1_794_052_800_000;
        let row = |version: Value, cached_at: Value, children: Value| json!({ "version": version, "cachedAt": cached_at, "children": children });
        assert!(decode(&row(json!(3), json!("2026-11-07T11:45:00.001Z"), json!([])), now).is_some_and(|d| !d.stale));
        assert!(decode(&row(json!(3), json!("2026-11-07T11:45:00.000Z"), json!([])), now).is_some_and(|d| d.stale));
        assert!(decode(&row(json!(2), json!("2026-11-07T12:01:00.000Z"), json!([])), now).is_some_and(|d| !d.stale));
        assert!(decode(&row(json!(1), json!("2026-11-07T12:00:00.000Z"), json!([])), now).is_none());
        assert!(decode(&row(json!("3"), json!("2026-11-07T12:00:00.000Z"), json!([])), now).is_none());
        assert!(decode(&row(json!(3), json!(5), json!([])), now).is_none());
        assert!(decode(&row(json!(3), json!("2026-11-07T12:00:00.000Z"), json!({})), now).is_none());
        assert!(decode(&json!([]), now).is_some_and(|d| d.stale));
        assert!(decode(&Value::Null, now).is_none() && decode(&json!("cached"), now).is_none());
    }

    #[test]
    fn expansion_and_queries_are_not_stored() {
        let mut db = database("c1:db");
        let mut queries = TreeNode::new("c1:db:__queries", "tree.queries", NodeType::Other("saved-sql-root".into()));
        queries.children = Some(vec![TreeNode::new("f", "f", NodeType::Other("saved-sql-file".into()))]);
        let mut schema = TreeNode::new("c1:db:s", "s", NodeType::Schema);
        schema.is_expanded = Some(true);
        db.children = Some(vec![schema, queries]);
        let rows = rows_to_store(&TreeNode::new("c1", "c", NodeType::Database), &[db]).unwrap();
        assert_eq!(rows[0].is_expanded, Some(false));
        let inner = rows[0].children.as_ref().unwrap();
        assert_eq!(inner.len(), 1);
        assert_eq!(inner[0].is_expanded, Some(false));

        let mut connection = TreeNode::new("c1", "c", NodeType::Connection);
        connection.connection_id = Some("c1".into());
        assert!(rows_to_store(&connection, &[]).is_none(), "an empty connection root is never stored");
    }
}
