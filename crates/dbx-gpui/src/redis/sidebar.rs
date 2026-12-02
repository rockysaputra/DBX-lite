//! The Redis rows of the sidebar tree: the `dbN` rows under a connection and the best-effort
//! key-count refresh. Mirrors `loadRedisDatabases` (connectionStore.ts:4607-4640) and
//! `refreshRedisDbKeyCounts` (:4891-4903).

use std::collections::HashSet;

use dbx_app::redis::RedisDatabaseInfo;
use dbx_core::models::connection::ConnectionConfig;
use serde_json::Value;

use super::alias::database_label;
use crate::connection_dialog::footer::on_runtime;
use crate::services::Services;
use crate::sidebar::children::with_connection_utility_nodes;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::visible::filter_visible_database_names;

/// The id of a database row (`${connectionId}:db${db}`).
pub fn redis_db_node_id(connection_id: &str, db: u32) -> String {
    format!("{connection_id}:db{db}")
}

/// The rows under a Redis connection: one `redis-db` row per database the visible-database list
/// lets through (`filterVisibleDatabaseNames`, the explicit list only), then the utility rows.
pub fn redis_database_nodes(
    connection_id: &str,
    config: &ConnectionConfig,
    dbs: &[RedisDatabaseInfo],
) -> Vec<TreeNode> {
    let names: Vec<String> = dbs.iter().map(|db| db.db.to_string()).collect();
    let visible: HashSet<String> =
        filter_visible_database_names(names, config.visible_databases.as_ref(), None).into_iter().collect();
    let aliases = &config.redis_database_aliases;
    let nodes = dbs
        .iter()
        .filter(|db| visible.contains(&db.db.to_string()))
        .map(|db| {
            let name = db.db.to_string();
            let mut node = TreeNode::new(
                redis_db_node_id(connection_id, db.db),
                database_label(&name, aliases, Some(db.keys)),
                NodeType::Other("redis-db".into()),
            );
            node.connection_id = Some(connection_id.to_string());
            node.children = Some(Vec::new());
            node.is_expanded = Some(false);
            node.extra.insert("loadedKeyCount".into(), Value::from(0));
            node.extra.insert("totalKeyCount".into(), Value::from(db.keys));
            if let Some(alias) = super::alias::alias_of(aliases, &name) {
                node.extra.insert("redisAlias".into(), Value::from(alias));
            }
            node.database = Some(name);
            node
        })
        .collect();
    with_connection_utility_nodes(connection_id, config, nodes)
}

/// `refreshRedisDbKeyCounts`: the authoritative `(db, keys)` per database from INFO keyspace.
/// Best effort: a failure gives an empty list. The caller publishes the counts on the bus and has ensured the
/// connection (Vue awaits `ensureConnected` first, `CS:4895`; the prompt queue lives with the caller). The call
/// runs on the tokio runtime, so it is safe to await from a GPUI `cx.spawn`.
pub async fn refresh_db_key_counts(services: &Services, connection_id: &str) -> Vec<(u32, u64)> {
    let state = services.state.clone();
    let id = connection_id.to_string();
    let listed = on_runtime(async move { dbx_app::redis::list_databases(&state, &id).await }).await;
    match listed {
        Ok(Ok(dbs)) => dbs.into_iter().map(|db| (db.db, db.keys)).collect(),
        _ => Vec::new(),
    }
}
