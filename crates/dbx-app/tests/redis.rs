mod common;

use dbx_app::redis::*;

use common::{sqlite_state, CONNECTION_ID};

fn read_only_msg(action: &str) -> String {
    format!("Read-only mode: connection 'SQLite' has read-only protection enabled. {action} blocked.")
}

async fn read_only_state(dir: &std::path::Path) -> std::sync::Arc<dbx_core::connection::AppState> {
    let (state, id) = sqlite_state(dir).await;
    assert_eq!(id, CONNECTION_ID);
    state.configs.write().await.get_mut(CONNECTION_ID).expect("config").read_only = true;
    state
}

#[tokio::test]
async fn every_write_is_rejected_on_read_only_with_exact_text() {
    let dir = tempfile::tempdir().unwrap();
    let state = read_only_state(dir.path()).await;
    let s = &*state;
    let c = CONNECTION_ID;
    let keys = vec!["a".to_string()];
    let results: Vec<(&str, Result<(), String>)> = vec![
        (ACTION_SET, set_string(s, c, 0, "k", "v", None).await),
        (ACTION_DELETE_KEY, delete_key(s, c, 0, "k").await),
        (ACTION_RENAME_KEY, rename_key(s, c, 0, "k", "n").await),
        (ACTION_HASH_SET, hash_set(s, c, 0, "k", "f", "v", None).await),
        (ACTION_HASH_DEL, hash_del(s, c, 0, "k", "f").await),
        (ACTION_HASH_FIELD_UPDATE, hash_field_update(s, c, 0, "k", "a", "b", "v").await),
        (ACTION_HASH_FIELD_SET_TTL, hash_field_set_ttl(s, c, 0, "k", "f", 1).await),
        (ACTION_HASH_FIELD_SET_EXPIRE_AT, hash_field_set_expire_at(s, c, 0, "k", "f", 1).await),
        (ACTION_LIST_PUSH, list_push(s, c, 0, "k", "v", None).await),
        (ACTION_LIST_SET, list_set(s, c, 0, "k", 0, "v").await),
        (ACTION_LIST_REMOVE, list_remove(s, c, 0, "k", 0).await),
        (ACTION_SET_ADD, set_add(s, c, 0, "k", "m", None).await),
        (ACTION_SET_REMOVE, set_remove(s, c, 0, "k", "m").await),
        (ACTION_ZADD, zadd(s, c, 0, "k", "m", 1.0, None).await),
        (ACTION_ZREM, zrem(s, c, 0, "k", "m").await),
        (ACTION_ZSET_UPDATE, zset_update(s, c, 0, "k", "a", "1", "b", "2").await.map(|_| ())),
        (ACTION_STREAM_ADD, stream_add(s, c, 0, "k", "*", vec![], None).await),
        (ACTION_JSON_SET, json_set(s, c, 0, "k", "{}", None).await),
        (ACTION_EXPIRE, set_ttl(s, c, 0, "k", 1).await),
        (ACTION_EXPIREAT, set_expire_at(s, c, 0, "k", 1).await),
        (ACTION_EXPIRE, set_keys_ttl(s, c, 0, &keys, 1).await.map(|_| ())),
        (ACTION_EXPIREAT, set_keys_expire_at(s, c, 0, &keys, 1).await.map(|_| ())),
        (ACTION_DELETE_KEYS, delete_keys(s, c, 0, &keys).await.map(|_| ())),
        (ACTION_FLUSH_DB, flush_db(s, c, 0).await),
        (ACTION_PUBLISH, publish(s, c, 0, "ch", "m").await.map(|_| ())),
    ];
    assert_eq!(results.len(), 25);
    for (action, result) in results {
        assert_eq!(result.unwrap_err(), read_only_msg(action));
    }
}

#[test]
fn action_strings_are_verbatim() {
    assert_eq!(ACTION_RENAME_KEY, "RENAMENX");
    assert_eq!(ACTION_HASH_FIELD_UPDATE, "Atomic hash field update");
    assert_eq!(ACTION_ZSET_UPDATE, "ZADD/ZREM");
    assert_eq!(ACTION_DELETE_KEYS, "Delete keys");
}

#[test]
fn parse_command_upper_cases_and_classifies() {
    let p = parse_command("get k").unwrap();
    assert_eq!((p.cmd_name.as_str(), p.safety.clone()), ("GET", RedisCommandSafety::Allowed));
    let p = parse_command("flushall").unwrap();
    assert_eq!(p.cmd_name, "FLUSHALL");
    assert!(matches!(p.safety, RedisCommandSafety::Blocked | RedisCommandSafety::Confirm));
    assert_eq!(parse_command("set k v").unwrap().safety, RedisCommandSafety::Write);
    assert!(parse_command("get k").unwrap().read_only_error("x").is_none());
    assert_eq!(
        parse_command("set k v").unwrap().read_only_error("x").unwrap(),
        "Read-only mode: connection 'x' has read-only protection enabled. Command 'SET' blocked."
    );
}

#[tokio::test]
async fn execute_command_invalid_text_message() {
    let dir = tempfile::tempdir().unwrap();
    let (state, id) = sqlite_state(dir.path()).await;
    let err = execute_command(&state, &id, 0, "GET \"x", false).await.unwrap_err();
    assert_eq!(err, "Invalid Redis command: Redis command has an unterminated quote");
}

#[tokio::test]
async fn execute_command_empty_is_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let (state, id) = sqlite_state(dir.path()).await;
    let err = execute_command(&state, &id, 0, "  ;", false).await.unwrap_err();
    assert_eq!(err, "Invalid Redis command: Redis command is empty");
}

#[tokio::test]
async fn execute_command_blocks_non_allowed_on_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let state = read_only_state(dir.path()).await;
    let err = execute_command(&state, CONNECTION_ID, 0, "set k v", false).await.unwrap_err();
    assert_eq!(err, "Read-only mode: connection 'SQLite' has read-only protection enabled. Command 'SET' blocked.");
}

#[tokio::test]
async fn execute_command_allowed_passes_check_then_fails_not_redis() {
    let dir = tempfile::tempdir().unwrap();
    let state = read_only_state(dir.path()).await;
    let err = execute_command(&state, CONNECTION_ID, 0, "get k", false).await.unwrap_err();
    assert_eq!(err, "Not a Redis connection");
}

#[tokio::test]
async fn skip_safety_check_does_not_bypass_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let state = read_only_state(dir.path()).await;
    let err = execute_command(&state, CONNECTION_ID, 0, "flushall", true).await.unwrap_err();
    assert!(err.starts_with("Read-only mode:"), "{err}");
}

#[tokio::test]
async fn parse_error_wins_over_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let state = read_only_state(dir.path()).await;
    let err = execute_command(&state, CONNECTION_ID, 0, "SET \"x", false).await.unwrap_err();
    assert_eq!(err, "Invalid Redis command: Redis command has an unterminated quote");
}

#[tokio::test]
async fn reads_on_a_sqlite_connection_say_not_a_redis_connection() {
    let dir = tempfile::tempdir().unwrap();
    let (state, id) = sqlite_state(dir.path()).await;
    assert_eq!(list_databases(&state, &id).await.unwrap_err(), "Not a Redis connection");
    assert_eq!(scan_keys_batch(&state, &id, 0, 0, "*", 10, 1, None).await.unwrap_err(), "Not a Redis connection");
}
