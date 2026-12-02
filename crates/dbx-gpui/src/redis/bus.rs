//! The app-wide Redis event bus: the GPUI twin of `updateRedisDbKeyStats` (connectionStore.ts:4876)
//! and the `dbx-redis-db-flushed` window event (useSidebarDatabaseSpecificMutationRuntime.ts:994).
//! The sidebar tree and every open Redis browser subscribe.

use gpui_kit::{App, AppContext as _, Entity, EventEmitter, Global};

use super::alias::{label_for, Aliases};
use crate::sidebar::node::TreeNode;

/// What `updateRedisDbKeyStats` takes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KeyStats {
    pub loaded: Option<u64>,
    pub total: Option<u64>,
    pub total_delta: Option<i64>,
}

/// Logs and `Debug` carry connection ids and db numbers only.
#[derive(Clone, Debug, PartialEq)]
pub enum RedisBusEvent {
    /// `updateRedisDbKeyStats`.
    KeyStats { connection_id: String, db: u32, stats: KeyStats },
    /// `dbx-redis-db-flushed`.
    DbFlushed { connection_id: String, db: u32 },
    /// A connection's aliases changed: the rows relabel.
    AliasChanged { connection_id: String, aliases: Aliases },
}

pub struct RedisBus;

impl EventEmitter<RedisBusEvent> for RedisBus {}

struct GlobalRedisBus(Entity<RedisBus>);

impl Global for GlobalRedisBus {}

/// The bus, created on first use.
pub fn redis_bus(cx: &mut App) -> Entity<RedisBus> {
    if let Some(bus) = cx.try_global::<GlobalRedisBus>() {
        return bus.0.clone();
    }
    let bus = cx.new(|_| RedisBus);
    cx.set_global(GlobalRedisBus(bus.clone()));
    bus
}

/// `redis-db` rows only (`node.type !== "redis-db"` returns in Vue).
fn is_redis_db(node: &TreeNode) -> bool {
    node.node_type.as_str() == "redis-db"
}

fn extra_count(node: &TreeNode, key: &str) -> Option<u64> {
    node.extra.get(key).and_then(|value| value.as_u64())
}

fn rebuild_label(node: &mut TreeNode) {
    let alias = node.extra.get("redisAlias").and_then(|value| value.as_str()).map(str::to_string);
    let db = node.database.clone().unwrap_or_default();
    node.label = label_for(&db, alias.as_deref(), extra_count(node, "totalKeyCount"));
}

/// Pure: loaded set, total set, or `total_delta` added (clamped at 0), then the label is rebuilt
/// (CS:4876-4885). A delta needs a total (`node.totalKeyCount != null`).
pub fn apply_key_stats(node: &mut TreeNode, stats: &KeyStats) {
    if !is_redis_db(node) {
        return;
    }
    if let Some(loaded) = stats.loaded {
        node.extra.insert("loadedKeyCount".into(), loaded.into());
    }
    if let Some(total) = stats.total {
        node.extra.insert("totalKeyCount".into(), total.into());
    }
    if let (Some(delta), Some(total)) = (stats.total_delta, extra_count(node, "totalKeyCount")) {
        let next = (i128::from(total) + i128::from(delta)).max(0) as u64;
        node.extra.insert("totalKeyCount".into(), next.into());
    }
    rebuild_label(node);
}

/// A connection's new alias map: the row keeps its counts and takes the alias of its database.
pub fn apply_alias(node: &mut TreeNode, aliases: &Aliases) {
    if !is_redis_db(node) {
        return;
    }
    let db = node.database.clone().unwrap_or_default();
    match super::alias::alias_of(aliases, &db) {
        Some(alias) => node.extra.insert("redisAlias".into(), alias.into()),
        None => node.extra.remove("redisAlias"),
    };
    rebuild_label(node);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::node::NodeType;

    fn db_node(db: u32, total: Option<u64>, alias: Option<&str>) -> TreeNode {
        let mut node = TreeNode::new(format!("c1:db{db}"), "", NodeType::Other("redis-db".into()));
        node.database = Some(db.to_string());
        node.extra.insert("loadedKeyCount".into(), 0.into());
        if let Some(total) = total {
            node.extra.insert("totalKeyCount".into(), total.into());
        }
        if let Some(alias) = alias {
            node.extra.insert("redisAlias".into(), alias.into());
        }
        rebuild_label(&mut node);
        node
    }

    #[test]
    fn key_stats_loaded_total_and_delta() {
        let mut node = db_node(3, Some(12), Some("prod"));
        assert_eq!(node.label, "db3 · prod (12)");
        apply_key_stats(&mut node, &KeyStats { loaded: Some(7), ..Default::default() });
        assert_eq!(extra_count(&node, "loadedKeyCount"), Some(7));
        assert_eq!(node.label, "db3 · prod (12)");
        apply_key_stats(&mut node, &KeyStats { total: Some(20), ..Default::default() });
        assert_eq!(node.label, "db3 · prod (20)");
        apply_key_stats(&mut node, &KeyStats { total_delta: Some(-5), ..Default::default() });
        assert_eq!(node.label, "db3 · prod (15)");
        // Clamped at 0.
        apply_key_stats(&mut node, &KeyStats { total_delta: Some(-100), ..Default::default() });
        assert_eq!(node.label, "db3 · prod (0)");
        // Total and delta in one call: the total is set first.
        apply_key_stats(&mut node, &KeyStats { total: Some(10), total_delta: Some(2), loaded: None });
        assert_eq!(node.label, "db3 · prod (12)");
    }

    #[test]
    fn delta_without_a_total_changes_nothing() {
        let mut node = db_node(0, None, None);
        assert_eq!(node.label, "db0");
        apply_key_stats(&mut node, &KeyStats { total_delta: Some(3), ..Default::default() });
        assert_eq!(node.label, "db0");
        assert_eq!(extra_count(&node, "totalKeyCount"), None);
    }

    #[test]
    fn other_node_types_are_left_alone() {
        let mut node = TreeNode::new("c1:db0", "db0", NodeType::Database);
        apply_key_stats(&mut node, &KeyStats { total: Some(5), ..Default::default() });
        apply_alias(&mut node, &Aliases::from([("0".to_string(), "x".to_string())]));
        assert_eq!(node.label, "db0");
        assert!(node.extra.is_empty());
    }

    #[test]
    fn alias_applies_and_clears() {
        let mut node = db_node(2, Some(4), None);
        apply_alias(&mut node, &Aliases::from([("2".to_string(), "cache".to_string())]));
        assert_eq!(node.label, "db2 · cache (4)");
        assert_eq!(node.extra.get("redisAlias").and_then(|v| v.as_str()), Some("cache"));
        apply_alias(&mut node, &Aliases::new());
        assert_eq!(node.label, "db2 (4)");
        assert!(!node.extra.contains_key("redisAlias"));
    }
}
