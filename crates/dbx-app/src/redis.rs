//! Redis service layer, moved from `src-tauri/src/commands/redis_cmd.rs`.
//!
//! One function per Tauri Redis command (name minus the `redis_` prefix, the
//! stream reads keep their `get_`). Writes call `ensure_connection_writable`
//! with the action text below, then the core function. Pub/Sub streaming and
//! MONITOR are not wrapped here.

use dbx_core::connection::AppState;
use dbx_core::db::redis_driver::{classify_command, parse_command_argv};
pub use dbx_core::db::redis_driver::{
    RedisBlob, RedisCollectionPage, RedisCommandResult, RedisCommandSafety, RedisDatabaseInfo, RedisHashItem,
    RedisKeyInfo, RedisKeysExpiryResult, RedisListItem, RedisNodeEndpoint, RedisScanResult, RedisSetItem,
    RedisSlowlogEntry, RedisStreamConsumer, RedisStreamEntry, RedisStreamField, RedisStreamGroup, RedisStreamPage,
    RedisStreamPendingEntry, RedisStreamPendingPage, RedisValue, RedisValueData, RedisZsetItem,
};

use crate::connections::ensure_connection_writable;

pub const ACTION_SET: &str = "SET";
pub const ACTION_DELETE_KEY: &str = "Delete key";
pub const ACTION_RENAME_KEY: &str = "RENAMENX";
pub const ACTION_HASH_SET: &str = "HSET";
pub const ACTION_HASH_DEL: &str = "HDEL";
pub const ACTION_HASH_FIELD_UPDATE: &str = "Atomic hash field update";
pub const ACTION_HASH_FIELD_SET_TTL: &str = "HEXPIRE";
pub const ACTION_HASH_FIELD_SET_EXPIRE_AT: &str = "HEXPIREAT";
pub const ACTION_LIST_PUSH: &str = "LPUSH";
pub const ACTION_LIST_SET: &str = "LSET";
pub const ACTION_LIST_REMOVE: &str = "LREM";
pub const ACTION_SET_ADD: &str = "SADD";
pub const ACTION_SET_REMOVE: &str = "SREM";
pub const ACTION_ZADD: &str = "ZADD";
pub const ACTION_ZREM: &str = "ZREM";
pub const ACTION_ZSET_UPDATE: &str = "ZADD/ZREM";
pub const ACTION_STREAM_ADD: &str = "XADD";
pub const ACTION_JSON_SET: &str = "JSON.SET";
/// `set_ttl` and `set_keys_ttl`.
pub const ACTION_EXPIRE: &str = "EXPIRE";
/// `set_expire_at` and `set_keys_expire_at`.
pub const ACTION_EXPIREAT: &str = "EXPIREAT";
pub const ACTION_DELETE_KEYS: &str = "Delete keys";
pub const ACTION_FLUSH_DB: &str = "FLUSHDB";
pub const ACTION_PUBLISH: &str = "PUBLISH";

pub async fn list_databases(state: &AppState, connection_id: &str) -> Result<Vec<RedisDatabaseInfo>, String> {
    dbx_core::redis_ops::redis_list_databases_core(state, connection_id).await
}

pub async fn scan_keys(
    state: &AppState,
    connection_id: &str,
    db: u32,
    cursor: u64,
    pattern: &str,
    count: usize,
) -> Result<RedisScanResult, String> {
    dbx_core::redis_ops::redis_scan_keys_core(state, connection_id, db, cursor, pattern, count).await
}

#[allow(clippy::too_many_arguments)]
pub async fn scan_keys_batch(
    state: &AppState,
    connection_id: &str,
    db: u32,
    cursor: u64,
    pattern: &str,
    count: usize,
    max_iterations: usize,
    include_types: Option<bool>,
) -> Result<RedisScanResult, String> {
    dbx_core::redis_ops::redis_scan_keys_batch_core(
        state,
        connection_id,
        db,
        cursor,
        pattern,
        count,
        max_iterations,
        include_types.unwrap_or(true),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn scan_values(
    state: &AppState,
    connection_id: &str,
    db: u32,
    cursor: u64,
    pattern: &str,
    query: &str,
    include_key_matches: Option<bool>,
    count: usize,
) -> Result<RedisScanResult, String> {
    dbx_core::redis_ops::redis_scan_values_core(
        state,
        connection_id,
        db,
        cursor,
        pattern,
        query,
        include_key_matches.unwrap_or(false),
        count,
    )
    .await
}

pub async fn get_value(state: &AppState, connection_id: &str, db: u32, key_raw: &str) -> Result<RedisValue, String> {
    dbx_core::redis_ops::redis_get_value_in_db_core(state, connection_id, db, key_raw).await
}

pub async fn get_ttl(state: &AppState, connection_id: &str, db: u32, key_raw: &str) -> Result<i64, String> {
    dbx_core::redis_ops::redis_get_ttl_in_db_core(state, connection_id, db, key_raw).await
}

pub async fn get_stream_entries(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    cursor: Option<&str>,
) -> Result<RedisStreamPage, String> {
    dbx_core::redis_ops::redis_stream_entries_in_db_core(state, connection_id, db, key_raw, cursor).await
}

pub async fn get_stream_groups(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
) -> Result<Vec<RedisStreamGroup>, String> {
    dbx_core::redis_ops::redis_stream_groups_in_db_core(state, connection_id, db, key_raw).await
}

pub async fn get_stream_consumers(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    group_raw: &str,
) -> Result<Vec<RedisStreamConsumer>, String> {
    dbx_core::redis_ops::redis_stream_consumers_in_db_core(state, connection_id, db, key_raw, group_raw).await
}

pub async fn get_stream_pending(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    group_raw: &str,
    cursor: Option<&str>,
    consumer_raw: Option<&str>,
) -> Result<RedisStreamPendingPage, String> {
    dbx_core::redis_ops::redis_stream_pending_in_db_core(
        state,
        connection_id,
        db,
        key_raw,
        group_raw,
        cursor,
        consumer_raw,
    )
    .await
}

pub async fn set_string(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    value: &str,
    ttl: Option<i64>,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_SET).await?;
    dbx_core::redis_ops::redis_set_string_in_db_core(state, connection_id, db, key_raw, value, ttl).await
}

pub async fn delete_key(state: &AppState, connection_id: &str, db: u32, key_raw: &str) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_DELETE_KEY).await?;
    dbx_core::redis_ops::redis_delete_key_in_db_core(state, connection_id, db, key_raw).await
}

pub async fn rename_key(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    new_key_raw: &str,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_RENAME_KEY).await?;
    dbx_core::redis_ops::redis_rename_key_in_db_core(state, connection_id, db, key_raw, new_key_raw).await
}

pub async fn hash_set(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    field: &str,
    value: &str,
    ttl: Option<i64>,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_HASH_SET).await?;
    dbx_core::redis_ops::redis_hash_set_in_db_core(state, connection_id, db, key_raw, field, value, ttl).await
}

pub async fn hash_del(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    field: &str,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_HASH_DEL).await?;
    dbx_core::redis_ops::redis_hash_del_in_db_core(state, connection_id, db, key_raw, field).await
}

pub async fn hash_field_update(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    old_field: &str,
    new_field: &str,
    value: &str,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_HASH_FIELD_UPDATE).await?;
    dbx_core::redis_ops::redis_hash_field_update_in_db_core(
        state,
        connection_id,
        db,
        key_raw,
        old_field,
        new_field,
        value,
    )
    .await
}

pub async fn hash_field_set_ttl(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    field: &str,
    ttl: i64,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_HASH_FIELD_SET_TTL).await?;
    dbx_core::redis_ops::redis_hash_field_set_ttl_in_db_core(state, connection_id, db, key_raw, field, ttl).await
}

pub async fn hash_field_set_expire_at(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    field: &str,
    expire_at: i64,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_HASH_FIELD_SET_EXPIRE_AT).await?;
    dbx_core::redis_ops::redis_hash_field_set_expire_at_in_db_core(state, connection_id, db, key_raw, field, expire_at)
        .await
}

pub async fn list_push(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    value: &str,
    ttl: Option<i64>,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_LIST_PUSH).await?;
    dbx_core::redis_ops::redis_list_push_in_db_core(state, connection_id, db, key_raw, value, ttl).await
}

pub async fn list_set(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    index: i64,
    value: &str,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_LIST_SET).await?;
    dbx_core::redis_ops::redis_list_set_in_db_core(state, connection_id, db, key_raw, index, value).await
}

pub async fn list_remove(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    index: i64,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_LIST_REMOVE).await?;
    dbx_core::redis_ops::redis_list_remove_in_db_core(state, connection_id, db, key_raw, index).await
}

pub async fn set_add(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    member: &str,
    ttl: Option<i64>,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_SET_ADD).await?;
    dbx_core::redis_ops::redis_set_add_in_db_core(state, connection_id, db, key_raw, member, ttl).await
}

pub async fn set_remove(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    member: &str,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_SET_REMOVE).await?;
    dbx_core::redis_ops::redis_set_remove_in_db_core(state, connection_id, db, key_raw, member).await
}

pub async fn zadd(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    member: &str,
    score: f64,
    ttl: Option<i64>,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_ZADD).await?;
    dbx_core::redis_ops::redis_zadd_in_db_core(state, connection_id, db, key_raw, member, score, ttl).await
}

pub async fn zrem(state: &AppState, connection_id: &str, db: u32, key_raw: &str, member: &str) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_ZREM).await?;
    dbx_core::redis_ops::redis_zrem_in_db_core(state, connection_id, db, key_raw, member).await
}

#[allow(clippy::too_many_arguments)]
pub async fn zset_update(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    original_member: &str,
    expected_score: &str,
    member: &str,
    score: &str,
) -> Result<bool, String> {
    ensure_connection_writable(state, connection_id, ACTION_ZSET_UPDATE).await?;
    dbx_core::redis_ops::redis_zset_update_in_db_core(
        state,
        connection_id,
        db,
        key_raw,
        original_member,
        expected_score,
        member,
        score,
    )
    .await
}

pub async fn stream_add(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    entry_id: &str,
    fields: Vec<(String, String)>,
    ttl: Option<i64>,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_STREAM_ADD).await?;
    dbx_core::redis_ops::redis_stream_add_in_db_core(state, connection_id, db, key_raw, entry_id, fields, ttl).await
}

pub async fn json_set(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    value: &str,
    ttl: Option<i64>,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_JSON_SET).await?;
    dbx_core::redis_ops::redis_json_set_in_db_core(state, connection_id, db, key_raw, value, ttl).await
}

pub async fn check_json_module(state: &AppState, connection_id: &str, db: u32) -> Result<bool, String> {
    dbx_core::redis_ops::redis_check_json_module_in_db_core(state, connection_id, db).await
}

pub async fn set_ttl(state: &AppState, connection_id: &str, db: u32, key_raw: &str, ttl: i64) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_EXPIRE).await?;
    dbx_core::redis_ops::redis_set_ttl_in_db_core(state, connection_id, db, key_raw, ttl).await
}

pub async fn set_expire_at(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    expire_at: i64,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_EXPIREAT).await?;
    dbx_core::redis_ops::redis_set_expire_at_in_db_core(state, connection_id, db, key_raw, expire_at).await
}

pub async fn set_keys_ttl(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raws: &[String],
    ttl: i64,
) -> Result<RedisKeysExpiryResult, String> {
    ensure_connection_writable(state, connection_id, ACTION_EXPIRE).await?;
    dbx_core::redis_ops::redis_set_keys_ttl_in_db_core(state, connection_id, db, key_raws, ttl).await
}

pub async fn set_keys_expire_at(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raws: &[String],
    expire_at: i64,
) -> Result<RedisKeysExpiryResult, String> {
    ensure_connection_writable(state, connection_id, ACTION_EXPIREAT).await?;
    dbx_core::redis_ops::redis_set_keys_expire_at_in_db_core(state, connection_id, db, key_raws, expire_at).await
}

pub async fn delete_keys(state: &AppState, connection_id: &str, db: u32, key_raws: &[String]) -> Result<u64, String> {
    ensure_connection_writable(state, connection_id, ACTION_DELETE_KEYS).await?;
    dbx_core::redis_ops::redis_delete_keys_in_db_core(state, connection_id, db, key_raws).await
}

pub async fn flush_db(state: &AppState, connection_id: &str, db: u32) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_FLUSH_DB).await?;
    dbx_core::redis_ops::redis_flush_db_core(state, connection_id, db).await
}

/// The parse and classify half of `redis_execute_command` (pure).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCommand {
    /// `argv[0]`, upper-cased.
    pub cmd_name: String,
    pub safety: RedisCommandSafety,
}

/// Err is `Invalid Redis command: {e}`. `parse_command_argv` returns Ok only
/// with a non-empty first token, so `argv[0]` is safe.
pub fn parse_command(command: &str) -> Result<ParsedCommand, String> {
    let argv = parse_command_argv(command).map_err(|error| format!("Invalid Redis command: {error}"))?;
    let cmd_name = argv[0].to_ascii_uppercase();
    let safety = classify_command(&cmd_name);
    Ok(ParsedCommand { cmd_name, safety })
}

impl ParsedCommand {
    /// Some(read-only message) when the safety class is not `Allowed`.
    pub fn read_only_error(&self, connection_name: &str) -> Option<String> {
        (self.safety != RedisCommandSafety::Allowed).then(|| {
            format!(
                "Read-only mode: connection '{}' has read-only protection enabled. Command '{}' blocked.",
                connection_name, self.cmd_name
            )
        })
    }
}

/// Order is fixed: parse, then the read-only check, then the core call
/// (`skip_safety_check` never bypasses read-only).
pub async fn execute_command(
    state: &AppState,
    connection_id: &str,
    db: u32,
    command: &str,
    skip_safety_check: bool,
) -> Result<RedisCommandResult, String> {
    let parsed = parse_command(command)?;
    if let Some(name) = dbx_core::query::connection_readonly_name(state, connection_id).await {
        if let Some(message) = parsed.read_only_error(&name) {
            return Err(message);
        }
    }
    dbx_core::redis_ops::redis_execute_command_core(state, connection_id, db, command, skip_safety_check).await
}

#[allow(clippy::too_many_arguments)]
pub async fn load_more(
    state: &AppState,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    key_type: &str,
    cursor: u64,
    count: usize,
    filter: Option<&str>,
    sort_direction: Option<&str>,
) -> Result<RedisCollectionPage, String> {
    dbx_core::redis_ops::redis_load_more_in_db_core(
        state,
        connection_id,
        db,
        key_raw,
        key_type,
        cursor,
        count,
        filter,
        sort_direction,
    )
    .await
}

/// Wraps `redis_pubsub_publish`.
pub async fn publish(
    state: &AppState,
    connection_id: &str,
    db: u32,
    channel: &str,
    message: &str,
) -> Result<u64, String> {
    ensure_connection_writable(state, connection_id, ACTION_PUBLISH).await?;
    dbx_core::redis_ops::redis_publish_core(state, connection_id, db, channel, message).await
}

pub async fn slowlog_get(
    state: &AppState,
    connection_id: &str,
    count: usize,
    node_host: Option<String>,
    node_port: Option<u16>,
) -> Result<Vec<RedisSlowlogEntry>, String> {
    dbx_core::redis_ops::redis_slowlog_get_core(state, connection_id, count, node_host, node_port).await
}

pub async fn cluster_master_nodes(state: &AppState, connection_id: &str) -> Result<Vec<RedisNodeEndpoint>, String> {
    dbx_core::redis_ops::redis_cluster_master_nodes_core(state, connection_id).await
}
