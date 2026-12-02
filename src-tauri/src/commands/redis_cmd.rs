use std::sync::Arc;
use tauri::State;

use crate::commands::connection::AppState;
use dbx_core::db::redis_driver::{
    RedisCollectionPage, RedisCommandResult, RedisDatabaseInfo, RedisKeysExpiryResult, RedisScanResult,
    RedisStreamConsumer, RedisStreamGroup, RedisStreamPage, RedisStreamPendingPage, RedisValue,
};

#[tauri::command]
pub async fn redis_list_databases(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
) -> Result<Vec<RedisDatabaseInfo>, String> {
    dbx_app::redis::list_databases(&state, &connection_id).await
}

#[tauri::command]
pub async fn redis_scan_keys(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    cursor: u64,
    pattern: String,
    count: usize,
) -> Result<RedisScanResult, String> {
    dbx_app::redis::scan_keys(&state, &connection_id, db, cursor, &pattern, count).await
}

#[tauri::command]
pub async fn redis_scan_keys_batch(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    cursor: u64,
    pattern: String,
    count: usize,
    max_iterations: usize,
    include_types: Option<bool>,
) -> Result<RedisScanResult, String> {
    dbx_app::redis::scan_keys_batch(
        &state,
        &connection_id,
        db,
        cursor,
        &pattern,
        count,
        max_iterations,
        include_types,
    )
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn redis_scan_values(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    cursor: u64,
    pattern: String,
    query: String,
    include_key_matches: Option<bool>,
    count: usize,
) -> Result<RedisScanResult, String> {
    dbx_app::redis::scan_values(
        &state,
        &connection_id,
        db,
        cursor,
        &pattern,
        &query,
        include_key_matches,
        count,
    )
    .await
}

#[tauri::command]
pub async fn redis_get_value(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
) -> Result<RedisValue, String> {
    dbx_app::redis::get_value(&state, &connection_id, db, &key_raw).await
}

#[tauri::command]
pub async fn redis_get_ttl(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
) -> Result<i64, String> {
    dbx_app::redis::get_ttl(&state, &connection_id, db, &key_raw).await
}

#[tauri::command]
pub async fn redis_get_stream_entries(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    cursor: Option<String>,
) -> Result<RedisStreamPage, String> {
    dbx_app::redis::get_stream_entries(&state, &connection_id, db, &key_raw, cursor.as_deref()).await
}

#[tauri::command]
pub async fn redis_get_stream_groups(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
) -> Result<Vec<RedisStreamGroup>, String> {
    dbx_app::redis::get_stream_groups(&state, &connection_id, db, &key_raw).await
}

#[tauri::command]
pub async fn redis_get_stream_consumers(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    group_raw: String,
) -> Result<Vec<RedisStreamConsumer>, String> {
    dbx_app::redis::get_stream_consumers(&state, &connection_id, db, &key_raw, &group_raw).await
}

#[tauri::command]
pub async fn redis_get_stream_pending(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    group_raw: String,
    cursor: Option<String>,
    consumer_raw: Option<String>,
) -> Result<RedisStreamPendingPage, String> {
    dbx_app::redis::get_stream_pending(
        &state,
        &connection_id,
        db,
        &key_raw,
        &group_raw,
        cursor.as_deref(),
        consumer_raw.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn redis_set_string(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    value: String,
    ttl: Option<i64>,
) -> Result<(), String> {
    dbx_app::redis::set_string(&state, &connection_id, db, &key_raw, &value, ttl).await
}

#[tauri::command]
pub async fn redis_delete_key(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
) -> Result<(), String> {
    dbx_app::redis::delete_key(&state, &connection_id, db, &key_raw).await
}

#[tauri::command]
pub async fn redis_rename_key(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    new_key_raw: String,
) -> Result<(), String> {
    dbx_app::redis::rename_key(&state, &connection_id, db, &key_raw, &new_key_raw).await
}

#[tauri::command]
pub async fn redis_hash_set(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    field: String,
    value: String,
    ttl: Option<i64>,
) -> Result<(), String> {
    dbx_app::redis::hash_set(&state, &connection_id, db, &key_raw, &field, &value, ttl).await
}

#[tauri::command]
pub async fn redis_hash_del(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    field: String,
) -> Result<(), String> {
    dbx_app::redis::hash_del(&state, &connection_id, db, &key_raw, &field).await
}

#[tauri::command]
pub async fn redis_hash_field_update(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    old_field: String,
    new_field: String,
    value: String,
) -> Result<(), String> {
    dbx_app::redis::hash_field_update(&state, &connection_id, db, &key_raw, &old_field, &new_field, &value).await
}

#[tauri::command]
pub async fn redis_hash_field_set_ttl(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    field: String,
    ttl: i64,
) -> Result<(), String> {
    dbx_app::redis::hash_field_set_ttl(&state, &connection_id, db, &key_raw, &field, ttl).await
}

#[tauri::command]
pub async fn redis_hash_field_set_expire_at(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    field: String,
    expire_at: i64,
) -> Result<(), String> {
    dbx_app::redis::hash_field_set_expire_at(&state, &connection_id, db, &key_raw, &field, expire_at).await
}

#[tauri::command]
pub async fn redis_list_push(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    value: String,
    ttl: Option<i64>,
) -> Result<(), String> {
    dbx_app::redis::list_push(&state, &connection_id, db, &key_raw, &value, ttl).await
}

#[tauri::command]
pub async fn redis_list_set(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    index: i64,
    value: String,
) -> Result<(), String> {
    dbx_app::redis::list_set(&state, &connection_id, db, &key_raw, index, &value).await
}

#[tauri::command]
pub async fn redis_list_remove(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    index: i64,
) -> Result<(), String> {
    dbx_app::redis::list_remove(&state, &connection_id, db, &key_raw, index).await
}

#[tauri::command]
pub async fn redis_set_add(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    member: String,
    ttl: Option<i64>,
) -> Result<(), String> {
    dbx_app::redis::set_add(&state, &connection_id, db, &key_raw, &member, ttl).await
}

#[tauri::command]
pub async fn redis_set_remove(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    member: String,
) -> Result<(), String> {
    dbx_app::redis::set_remove(&state, &connection_id, db, &key_raw, &member).await
}

#[tauri::command]
pub async fn redis_zadd(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    member: String,
    score: f64,
    ttl: Option<i64>,
) -> Result<(), String> {
    dbx_app::redis::zadd(&state, &connection_id, db, &key_raw, &member, score, ttl).await
}

#[tauri::command]
pub async fn redis_zrem(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    member: String,
) -> Result<(), String> {
    dbx_app::redis::zrem(&state, &connection_id, db, &key_raw, &member).await
}

#[tauri::command]
pub async fn redis_zset_update(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    original_member: String,
    expected_score: String,
    member: String,
    score: String,
) -> Result<bool, String> {
    dbx_app::redis::zset_update(
        &state,
        &connection_id,
        db,
        &key_raw,
        &original_member,
        &expected_score,
        &member,
        &score,
    )
    .await
}

#[tauri::command]
pub async fn redis_stream_add(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    entry_id: String,
    fields: Vec<(String, String)>,
    ttl: Option<i64>,
) -> Result<(), String> {
    dbx_app::redis::stream_add(&state, &connection_id, db, &key_raw, &entry_id, fields, ttl).await
}

#[tauri::command]
pub async fn redis_json_set(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    value: String,
    ttl: Option<i64>,
) -> Result<(), String> {
    dbx_app::redis::json_set(&state, &connection_id, db, &key_raw, &value, ttl).await
}

#[tauri::command]
pub async fn redis_check_json_module(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
) -> Result<bool, String> {
    dbx_app::redis::check_json_module(&state, &connection_id, db).await
}

#[tauri::command]
pub async fn redis_set_ttl(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    ttl: i64,
) -> Result<(), String> {
    dbx_app::redis::set_ttl(&state, &connection_id, db, &key_raw, ttl).await
}

#[tauri::command]
pub async fn redis_set_expire_at(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    expire_at: i64,
) -> Result<(), String> {
    dbx_app::redis::set_expire_at(&state, &connection_id, db, &key_raw, expire_at).await
}

#[tauri::command]
pub async fn redis_set_keys_ttl(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raws: Vec<String>,
    ttl: i64,
) -> Result<RedisKeysExpiryResult, String> {
    dbx_app::redis::set_keys_ttl(&state, &connection_id, db, &key_raws, ttl).await
}

#[tauri::command]
pub async fn redis_set_keys_expire_at(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raws: Vec<String>,
    expire_at: i64,
) -> Result<RedisKeysExpiryResult, String> {
    dbx_app::redis::set_keys_expire_at(&state, &connection_id, db, &key_raws, expire_at).await
}

#[tauri::command]
pub async fn redis_delete_keys(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raws: Vec<String>,
) -> Result<u64, String> {
    dbx_app::redis::delete_keys(&state, &connection_id, db, &key_raws).await
}

#[tauri::command]
pub async fn redis_flush_db(state: State<'_, Arc<AppState>>, connection_id: String, db: u32) -> Result<(), String> {
    dbx_app::redis::flush_db(&state, &connection_id, db).await
}

#[tauri::command]
pub async fn redis_execute_command(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    command: String,
    skip_safety_check: Option<bool>,
) -> Result<RedisCommandResult, String> {
    dbx_app::redis::execute_command(&state, &connection_id, db, &command, skip_safety_check.unwrap_or(false)).await
}

#[tauri::command]
pub async fn redis_load_more(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    key_raw: String,
    key_type: String,
    cursor: u64,
    count: usize,
    filter: Option<String>,
    sort_direction: Option<String>,
) -> Result<RedisCollectionPage, String> {
    dbx_app::redis::load_more(
        &state,
        &connection_id,
        db,
        &key_raw,
        &key_type,
        cursor,
        count,
        filter.as_deref(),
        sort_direction.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn redis_pubsub_publish(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    db: u32,
    channel: String,
    message: String,
) -> Result<u64, String> {
    dbx_app::redis::publish(&state, &connection_id, db, &channel, &message).await
}

#[tauri::command]
pub async fn redis_slowlog_get(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    count: usize,
    node_host: Option<String>,
    node_port: Option<u16>,
) -> Result<Vec<dbx_core::db::redis_driver::RedisSlowlogEntry>, String> {
    dbx_app::redis::slowlog_get(&state, &connection_id, count, node_host, node_port).await
}

#[tauri::command]
pub async fn redis_cluster_master_nodes(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
) -> Result<Vec<dbx_core::db::redis_driver::RedisNodeEndpoint>, String> {
    dbx_app::redis::cluster_master_nodes(&state, &connection_id).await
}
