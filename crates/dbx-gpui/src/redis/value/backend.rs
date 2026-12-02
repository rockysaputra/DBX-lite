//! The one backend trait of the Redis value viewers (P5.3 R1): every call the viewer and its editors make. Decided
//! once; later tasks add no method. `RedisKeyBackend` (P5.2 R16) stays frozen.
//!
//! Cancel is not a call: a stale read is dropped by its generation. Writes always pass `ttl: None` (the Vue calls
//! omit it, and the core then keeps the key's TTL, `redis_driver.rs:3132-3148`).
//!
//! Logs and `Debug` carry connection ids, db numbers and counts only: the request structs hold key names, so their
//! `Debug` is written by hand (rule 7).

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dbx_app::redis::{RedisCollectionPage, RedisStreamPage, RedisValue};
use dbx_core::connection::AppState;
use futures::future::BoxFuture;

use crate::connection_dialog::footer::on_runtime;
use crate::redis::expiry::{policy_call, ExpiryCall, ExpiryPolicy};
use crate::redis::keylist::RawKey;
use crate::services::Services;

/// The key a call addresses: the connection, the database and the key's identity (base64 of its bytes).
#[derive(Clone, PartialEq, Eq)]
pub struct KeyRef {
    pub connection_id: String,
    pub db: u32,
    pub key_raw: RawKey,
}

impl fmt::Debug for KeyRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyRef")
            .field("connection_id", &self.connection_id)
            .field("db", &self.db)
            .field("key_len", &self.key_raw.len())
            .finish()
    }
}

/// Wall-clock time in Unix milliseconds. Every timer, countdown and expiry date of the viewer reads the one clock
/// it is given (rule 6): production is [`SystemClock`], tests advance a fake together with the gpui test clock.
pub trait Clock {
    fn now_ms(&self) -> i64;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64)
    }
}

/// `redis_load_more` arguments.
#[derive(Clone)]
pub struct LoadMore {
    pub key: KeyRef,
    pub key_type: String,
    pub cursor: u64,
    pub count: usize,
    pub filter: Option<String>,
    pub sort_direction: Option<String>,
}

impl fmt::Debug for LoadMore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadMore")
            .field("key", &self.key)
            .field("key_type", &self.key_type)
            .field("cursor", &self.cursor)
            .field("count", &self.count)
            .field("filter_len", &self.filter.as_ref().map(String::len))
            .field("sort_direction", &self.sort_direction)
            .finish()
    }
}

pub type Fut<T> = BoxFuture<'static, Result<T, String>>;

pub trait RedisValueBackend: 'static {
    fn get_value(&self, k: KeyRef) -> Fut<RedisValue>;
    fn load_more(&self, r: LoadMore) -> Fut<RedisCollectionPage>;
    fn stream_entries(&self, k: KeyRef, cursor: Option<String>) -> Fut<RedisStreamPage>;
    fn set_string(&self, k: KeyRef, value: String) -> Fut<()>;
    fn json_set(&self, k: KeyRef, value: String) -> Fut<()>;
    fn delete_key(&self, k: KeyRef) -> Fut<()>;
    fn rename_key(&self, k: KeyRef, new_raw: RawKey) -> Fut<()>;
    fn set_ttl(&self, k: KeyRef, ttl: i64) -> Fut<()>;
    fn set_expire_at(&self, k: KeyRef, at: i64) -> Fut<()>;
    fn hash_set(&self, k: KeyRef, field: String, value: String) -> Fut<()>;
    fn hash_del(&self, k: KeyRef, field: String) -> Fut<()>;
    fn hash_field_update(&self, k: KeyRef, old_field: String, new_field: String, value: String) -> Fut<()>;
    fn hash_field_set_ttl(&self, k: KeyRef, field: String, ttl: i64) -> Fut<()>;
    fn hash_field_set_expire_at(&self, k: KeyRef, field: String, at: i64) -> Fut<()>;
    fn list_push(&self, k: KeyRef, value: String) -> Fut<()>;
    fn list_set(&self, k: KeyRef, index: i64, value: String) -> Fut<()>;
    fn list_remove(&self, k: KeyRef, index: i64) -> Fut<()>;
    fn set_add(&self, k: KeyRef, member: String) -> Fut<()>;
    fn set_remove(&self, k: KeyRef, member: String) -> Fut<()>;
    fn zadd(&self, k: KeyRef, member: String, score: f64) -> Fut<()>;
    fn zrem(&self, k: KeyRef, member: String) -> Fut<()>;
    /// `true` = the ACL-compatibility path was used (toast `redis.zsetAclCompatibilityWarning`, 5000 ms).
    fn zset_update(
        &self,
        k: KeyRef,
        original_member: String,
        expected_score: String,
        member: String,
        score: String,
    ) -> Fut<bool>;
}

/// `applyRedisExpiryPolicy` over the value backend: exactly one command for a validated policy. The mapping is
/// P5.2's [`policy_call`]; its own `apply_policy` takes `RedisKeyBackend`.
pub fn apply_expiry(backend: &dyn RedisValueBackend, key: &KeyRef, policy: &ExpiryPolicy) -> Fut<()> {
    match policy_call(policy) {
        ExpiryCall::SetTtl(ttl) => backend.set_ttl(key.clone(), ttl),
        ExpiryCall::SetExpireAt(at) => backend.set_expire_at(key.clone(), at),
    }
}

/// The production backend: each call runs on `services::runtime()` over `dbx_app::redis`; the answer resolves on
/// any executor (the GPUI foreground applies it with `cx.spawn`). The browser has already connected the tab
/// (`ensure_connected`), so no call connects.
#[derive(Clone)]
pub struct CoreValueBackend {
    state: Arc<AppState>,
}

impl CoreValueBackend {
    pub fn new(services: &Services) -> Self {
        CoreValueBackend { state: services.state.clone() }
    }

    fn run<T: Send + 'static>(
        &self,
        call: impl FnOnce(Arc<AppState>) -> BoxFuture<'static, Result<T, String>> + Send + 'static,
    ) -> Fut<T> {
        let state = self.state.clone();
        Box::pin(async move { on_runtime(async move { call(state).await }).await? })
    }
}

impl RedisValueBackend for CoreValueBackend {
    fn get_value(&self, k: KeyRef) -> Fut<RedisValue> {
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::get_value(&state, &k.connection_id, k.db, &k.key_raw).await })
        })
    }

    fn load_more(&self, r: LoadMore) -> Fut<RedisCollectionPage> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::load_more(
                    &state,
                    &r.key.connection_id,
                    r.key.db,
                    &r.key.key_raw,
                    &r.key_type,
                    r.cursor,
                    r.count,
                    r.filter.as_deref(),
                    r.sort_direction.as_deref(),
                )
                .await
            })
        })
    }

    fn stream_entries(&self, k: KeyRef, cursor: Option<String>) -> Fut<RedisStreamPage> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::get_stream_entries(&state, &k.connection_id, k.db, &k.key_raw, cursor.as_deref()).await
            })
        })
    }

    fn set_string(&self, k: KeyRef, value: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::set_string(&state, &k.connection_id, k.db, &k.key_raw, &value, None).await
            })
        })
    }

    fn json_set(&self, k: KeyRef, value: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(
                async move { dbx_app::redis::json_set(&state, &k.connection_id, k.db, &k.key_raw, &value, None).await },
            )
        })
    }

    fn delete_key(&self, k: KeyRef) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::delete_key(&state, &k.connection_id, k.db, &k.key_raw).await })
        })
    }

    fn rename_key(&self, k: KeyRef, new_raw: RawKey) -> Fut<()> {
        self.run(move |state| {
            Box::pin(
                async move { dbx_app::redis::rename_key(&state, &k.connection_id, k.db, &k.key_raw, &new_raw).await },
            )
        })
    }

    fn set_ttl(&self, k: KeyRef, ttl: i64) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::set_ttl(&state, &k.connection_id, k.db, &k.key_raw, ttl).await })
        })
    }

    fn set_expire_at(&self, k: KeyRef, at: i64) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::set_expire_at(&state, &k.connection_id, k.db, &k.key_raw, at).await })
        })
    }

    fn hash_set(&self, k: KeyRef, field: String, value: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::hash_set(&state, &k.connection_id, k.db, &k.key_raw, &field, &value, None).await
            })
        })
    }

    fn hash_del(&self, k: KeyRef, field: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::hash_del(&state, &k.connection_id, k.db, &k.key_raw, &field).await })
        })
    }

    fn hash_field_update(&self, k: KeyRef, old_field: String, new_field: String, value: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::hash_field_update(
                    &state,
                    &k.connection_id,
                    k.db,
                    &k.key_raw,
                    &old_field,
                    &new_field,
                    &value,
                )
                .await
            })
        })
    }

    fn hash_field_set_ttl(&self, k: KeyRef, field: String, ttl: i64) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::hash_field_set_ttl(&state, &k.connection_id, k.db, &k.key_raw, &field, ttl).await
            })
        })
    }

    fn hash_field_set_expire_at(&self, k: KeyRef, field: String, at: i64) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::hash_field_set_expire_at(&state, &k.connection_id, k.db, &k.key_raw, &field, at).await
            })
        })
    }

    fn list_push(&self, k: KeyRef, value: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::list_push(&state, &k.connection_id, k.db, &k.key_raw, &value, None).await
            })
        })
    }

    fn list_set(&self, k: KeyRef, index: i64, value: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::list_set(&state, &k.connection_id, k.db, &k.key_raw, index, &value).await
            })
        })
    }

    fn list_remove(&self, k: KeyRef, index: i64) -> Fut<()> {
        self.run(move |state| {
            Box::pin(
                async move { dbx_app::redis::list_remove(&state, &k.connection_id, k.db, &k.key_raw, index).await },
            )
        })
    }

    fn set_add(&self, k: KeyRef, member: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(
                async move { dbx_app::redis::set_add(&state, &k.connection_id, k.db, &k.key_raw, &member, None).await },
            )
        })
    }

    fn set_remove(&self, k: KeyRef, member: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(
                async move { dbx_app::redis::set_remove(&state, &k.connection_id, k.db, &k.key_raw, &member).await },
            )
        })
    }

    fn zadd(&self, k: KeyRef, member: String, score: f64) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::zadd(&state, &k.connection_id, k.db, &k.key_raw, &member, score, None).await
            })
        })
    }

    fn zrem(&self, k: KeyRef, member: String) -> Fut<()> {
        self.run(move |state| {
            Box::pin(async move { dbx_app::redis::zrem(&state, &k.connection_id, k.db, &k.key_raw, &member).await })
        })
    }

    fn zset_update(
        &self,
        k: KeyRef,
        original_member: String,
        expected_score: String,
        member: String,
        score: String,
    ) -> Fut<bool> {
        self.run(move |state| {
            Box::pin(async move {
                dbx_app::redis::zset_update(
                    &state,
                    &k.connection_id,
                    k.db,
                    &k.key_raw,
                    &original_member,
                    &expected_score,
                    &member,
                    &score,
                )
                .await
            })
        })
    }
}
