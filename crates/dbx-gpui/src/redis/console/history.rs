//! The history row of a console command (`persistRedisHistory`, `RedisKeyBrowser.vue:1975-1995`). Pure.

use std::time::SystemTime;

use dbx_core::history::HistoryEntry;
use serde_json::Value;

use super::session::next_command_db;
use crate::query::executor::iso_timestamp_ms;

/// R7: Vue stores a result of any size; a `details_json` past this many bytes is dropped.
pub const HISTORY_DETAILS_MAX_BYTES: usize = 262_144;

/// `db` is the database the command ran on; the row's `database` is the one after the command
/// (`nextRedisCommandDb`, as `commandDb.value` has advanced before Vue persists). `connection_name` may be empty:
/// `CoreConsoleBackend::save_history` fills it from the saved connection. A `null` result stores no details.
pub fn redis_history_entry(
    connection_id: &str,
    connection_name: &str,
    db: u32,
    command: &str,
    success: bool,
    error: Option<String>,
    result: Option<&Value>,
) -> HistoryEntry {
    let database = result.map_or(db, |value| next_command_db(db, command, value));
    let details_json = result
        .filter(|value| !value.is_null())
        .and_then(|value| serde_json::to_string(value).ok())
        .filter(|text| text.len() <= HISTORY_DETAILS_MAX_BYTES);
    HistoryEntry {
        id: uuid::Uuid::new_v4().to_string(),
        connection_id: connection_id.to_string(),
        connection_name: connection_name.to_string(),
        database: database.to_string(),
        sql: command.to_string(),
        executed_at: iso_timestamp_ms(SystemTime::now()),
        execution_time_ms: 0,
        success,
        error,
        activity_kind: "redis_command".to_string(),
        operation: command.split(' ').next().unwrap_or_default().to_uppercase(),
        target: String::new(),
        affected_rows: None,
        rollback_sql: None,
        details_json,
    }
}
