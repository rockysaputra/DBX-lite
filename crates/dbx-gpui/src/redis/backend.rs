//! The one backend trait of the Redis key browser (R16): every call the key list, the pane, the row
//! actions, batch expiry and create key make. Decided once; later tasks add no method. Cancel is not a
//! call: a stale scan is dropped by its generation (the model never asks the server to stop).
//!
//! Logs and `Debug` carry connection ids, db numbers and counts only: the derived `Debug` of the request
//! structs would print patterns and key names, so they are written by hand.

use std::fmt;

use dbx_app::redis::{RedisKeysExpiryResult, RedisScanResult, RedisValue};
use dbx_core::connection::AppState;
use futures::future::BoxFuture;
use std::sync::Arc;

use crate::connection_dialog::footer::on_runtime;
use crate::query::executor::Executor;
use crate::services::Services;

/// `redis_scan_keys_batch` arguments.
#[derive(Clone)]
pub struct ScanKeys {
    pub connection_id: String,
    pub db: u32,
    pub cursor: u64,
    pub pattern: String,
    pub count: usize,
    pub max_iterations: usize,
    pub include_types: bool,
}

/// `redis_scan_values` arguments.
#[derive(Clone)]
pub struct ScanValues {
    pub connection_id: String,
    pub db: u32,
    pub cursor: u64,
    pub pattern: String,
    pub query: String,
    pub include_key_matches: bool,
    pub count: usize,
}

impl fmt::Debug for ScanKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScanKeys")
            .field("connection_id", &self.connection_id)
            .field("db", &self.db)
            .field("cursor", &self.cursor)
            .field("count", &self.count)
            .field("max_iterations", &self.max_iterations)
            .field("include_types", &self.include_types)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for ScanValues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScanValues")
            .field("connection_id", &self.connection_id)
            .field("db", &self.db)
            .field("cursor", &self.cursor)
            .field("include_key_matches", &self.include_key_matches)
            .field("count", &self.count)
            .finish_non_exhaustive()
    }
}

/// The single-key writes create key makes. The TTL is applied afterwards through `set_ttl` /
/// `set_expire_at`, so none carries one.
#[derive(Clone)]
pub enum KeyWrite {
    SetString { key_raw: String, value: String },
    JsonSet { key_raw: String, value: String },
    HashSet { key_raw: String, field: String, value: String },
    ListPush { key_raw: String, value: String },
    SetAdd { key_raw: String, member: String },
    Zadd { key_raw: String, member: String, score: f64 },
    StreamAdd { key_raw: String, entry_id: String, fields: Vec<(String, String)> },
}

impl fmt::Debug for KeyWrite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            KeyWrite::SetString { .. } => "SetString",
            KeyWrite::JsonSet { .. } => "JsonSet",
            KeyWrite::HashSet { .. } => "HashSet",
            KeyWrite::ListPush { .. } => "ListPush",
            KeyWrite::SetAdd { .. } => "SetAdd",
            KeyWrite::Zadd { .. } => "Zadd",
            KeyWrite::StreamAdd { .. } => "StreamAdd",
        };
        f.write_str(kind)
    }
}

pub trait RedisKeyBackend: 'static {
    fn ensure_connected(&self, connection_id: &str) -> BoxFuture<'static, Result<(), String>>;
    fn scan_keys_batch(&self, r: ScanKeys) -> BoxFuture<'static, Result<RedisScanResult, String>>;
    fn scan_values(&self, r: ScanValues) -> BoxFuture<'static, Result<RedisScanResult, String>>;
    fn get_value(&self, connection_id: &str, db: u32, key_raw: &str) -> BoxFuture<'static, Result<RedisValue, String>>;
    fn delete_keys(
        &self,
        connection_id: &str,
        db: u32,
        key_raws: Vec<String>,
    ) -> BoxFuture<'static, Result<u64, String>>;
    fn set_keys_ttl(
        &self,
        connection_id: &str,
        db: u32,
        key_raws: Vec<String>,
        ttl: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>>;
    fn set_keys_expire_at(
        &self,
        connection_id: &str,
        db: u32,
        key_raws: Vec<String>,
        expire_at: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>>;
    fn set_ttl(&self, connection_id: &str, db: u32, key_raw: &str, ttl: i64) -> BoxFuture<'static, Result<(), String>>;
    fn set_expire_at(
        &self,
        connection_id: &str,
        db: u32,
        key_raw: &str,
        expire_at: i64,
    ) -> BoxFuture<'static, Result<(), String>>;
    fn check_json_module(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<bool, String>>;
    fn write(&self, connection_id: &str, db: u32, w: KeyWrite) -> BoxFuture<'static, Result<(), String>>;
}

/// The production backend: each call runs on `services::runtime()` over `dbx_app::redis`; the answer
/// resolves on any executor (the GPUI foreground applies it with `cx.spawn`).
#[derive(Clone)]
pub struct CoreKeyBackend {
    executor: Executor,
    state: Arc<AppState>,
}

impl CoreKeyBackend {
    pub fn new(executor: Executor, services: &Services) -> Self {
        CoreKeyBackend { executor, state: services.state.clone() }
    }

    fn run<T: Send + 'static>(
        &self,
        call: impl FnOnce(Arc<AppState>) -> BoxFuture<'static, Result<T, String>> + Send + 'static,
    ) -> BoxFuture<'static, Result<T, String>> {
        let state = self.state.clone();
        Box::pin(async move { on_runtime(async move { call(state).await }).await? })
    }
}

impl RedisKeyBackend for CoreKeyBackend {
    fn ensure_connected(&self, connection_id: &str) -> BoxFuture<'static, Result<(), String>> {
        let executor = self.executor.clone();
        let id = connection_id.to_string();
        Box::pin(async move { executor.ensure_connected(&id).await })
    }

    fn scan_keys_batch(&self, r: ScanKeys) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::scan_keys_batch(
                    &state,
                    &r.connection_id,
                    r.db,
                    r.cursor,
                    &r.pattern,
                    r.count,
                    r.max_iterations,
                    Some(r.include_types),
                )
                .await
            })
        })
    }

    fn scan_values(&self, r: ScanValues) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::scan_values(
                    &state,
                    &r.connection_id,
                    r.db,
                    r.cursor,
                    &r.pattern,
                    &r.query,
                    Some(r.include_key_matches),
                    r.count,
                )
                .await
            })
        })
    }

    fn get_value(&self, connection_id: &str, db: u32, key_raw: &str) -> BoxFuture<'static, Result<RedisValue, String>> {
        let (id, key) = (connection_id.to_string(), key_raw.to_string());
        self.run(move |state| Box::pin(async move { dbx_app::redis::get_value(&state, &id, db, &key).await }))
    }

    fn delete_keys(
        &self,
        connection_id: &str,
        db: u32,
        key_raws: Vec<String>,
    ) -> BoxFuture<'static, Result<u64, String>> {
        let id = connection_id.to_string();
        self.run(move |state| Box::pin(async move { dbx_app::redis::delete_keys(&state, &id, db, &key_raws).await }))
    }

    fn set_keys_ttl(
        &self,
        connection_id: &str,
        db: u32,
        key_raws: Vec<String>,
        ttl: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>> {
        let id = connection_id.to_string();
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::set_keys_ttl(&state, &id, db, &key_raws, ttl).await })
        })
    }

    fn set_keys_expire_at(
        &self,
        connection_id: &str,
        db: u32,
        key_raws: Vec<String>,
        expire_at: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>> {
        let id = connection_id.to_string();
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::set_keys_expire_at(&state, &id, db, &key_raws, expire_at).await })
        })
    }

    fn set_ttl(&self, connection_id: &str, db: u32, key_raw: &str, ttl: i64) -> BoxFuture<'static, Result<(), String>> {
        let (id, key) = (connection_id.to_string(), key_raw.to_string());
        self.run(move |state| Box::pin(async move { dbx_app::redis::set_ttl(&state, &id, db, &key, ttl).await }))
    }

    fn set_expire_at(
        &self,
        connection_id: &str,
        db: u32,
        key_raw: &str,
        expire_at: i64,
    ) -> BoxFuture<'static, Result<(), String>> {
        let (id, key) = (connection_id.to_string(), key_raw.to_string());
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::set_expire_at(&state, &id, db, &key, expire_at).await })
        })
    }

    fn check_json_module(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<bool, String>> {
        let id = connection_id.to_string();
        self.run(move |state| Box::pin(async move { dbx_app::redis::check_json_module(&state, &id, db).await }))
    }

    fn write(&self, connection_id: &str, db: u32, w: KeyWrite) -> BoxFuture<'static, Result<(), String>> {
        let id = connection_id.to_string();
        self.run(move |state| {
            Box::pin(async move {
                use dbx_app::redis as r;
                match w {
                    KeyWrite::SetString { key_raw, value } => {
                        r::set_string(&state, &id, db, &key_raw, &value, None).await
                    }
                    KeyWrite::JsonSet { key_raw, value } => r::json_set(&state, &id, db, &key_raw, &value, None).await,
                    KeyWrite::HashSet { key_raw, field, value } => {
                        r::hash_set(&state, &id, db, &key_raw, &field, &value, None).await
                    }
                    KeyWrite::ListPush { key_raw, value } => {
                        r::list_push(&state, &id, db, &key_raw, &value, None).await
                    }
                    KeyWrite::SetAdd { key_raw, member } => r::set_add(&state, &id, db, &key_raw, &member, None).await,
                    KeyWrite::Zadd { key_raw, member, score } => {
                        r::zadd(&state, &id, db, &key_raw, &member, score, None).await
                    }
                    KeyWrite::StreamAdd { key_raw, entry_id, fields } => {
                        r::stream_add(&state, &id, db, &key_raw, &entry_id, fields, None).await
                    }
                }
            })
        })
    }
}
