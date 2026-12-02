//! The expiry policy of Redis keys (`lib/redis/redisExpiry.ts`): parsing, validation and the one mapping of a
//! policy to a backend call. Create key (P5.2 Task 8) applies it after the writes, the batch expiry dialog
//! (Task 7) and the value editors (P5.3) reuse it.
//!
//! Task 8 created this file with the single-key part because it ran before Task 7; Task 7 added the batch part
//! (`apply_batch_policy`, `BatchExpirySummary`, `mode_for_ttl`).

use std::collections::HashSet;

use crate::redis::backend::RedisKeyBackend;
use crate::redis::keylist::pattern::js_trim;
use crate::redis::keylist::{chunk_key_raws, RawKey, KEY_MUTATION_BATCH_SIZE};
use crate::widgets::date_time_picker::{calendar_date_time_to_unix_seconds, LocalDateTime};

/// `RedisExpiryMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpiryMode {
    None,
    Ttl,
    At,
}

/// `RedisExpiryPolicy`: `At` holds Unix seconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpiryPolicy {
    None,
    Ttl(i64),
    At(i64),
}

/// The `reason` of an invalid `RedisExpiryValidation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpiryInvalid {
    Ttl,
    Date,
    Past,
}

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// `parseRedisTtl` (`RKX:37-43`): `/^[1-9]\d*$/` after trimming, and a safe integer.
pub fn parse_ttl(text: &str) -> Option<i64> {
    let trimmed = js_trim(text);
    let mut chars = trimmed.chars();
    if !matches!(chars.next(), Some('1'..='9')) || !chars.all(|c| c.is_ascii_digit()) {
        return None;
    }
    // More digits than an i64 holds is also beyond the safe range.
    trimmed.parse::<i64>().ok().filter(|ttl| *ttl <= MAX_SAFE_INTEGER)
}

/// `validateRedisExpiry`: the policy, or why the input is not one. A date is past when its instant is not after
/// `now_ms`; the wall-clock value is read in the machine's zone.
pub fn validate_expiry(
    mode: ExpiryMode,
    ttl_input: &str,
    at: Option<LocalDateTime>,
    now_ms: i64,
) -> Result<ExpiryPolicy, ExpiryInvalid> {
    match mode {
        ExpiryMode::None => Ok(ExpiryPolicy::None),
        ExpiryMode::Ttl => parse_ttl(ttl_input).map(ExpiryPolicy::Ttl).ok_or(ExpiryInvalid::Ttl),
        ExpiryMode::At => {
            let at = at.ok_or(ExpiryInvalid::Date)?;
            let seconds = calendar_date_time_to_unix_seconds(at, &|secs| crate::platform::local_utc_offset_secs(secs))
                .map_err(|_| ExpiryInvalid::Date)?;
            if seconds.saturating_mul(1_000) <= now_ms {
                Err(ExpiryInvalid::Past)
            } else {
                Ok(ExpiryPolicy::At(seconds))
            }
        }
    }
}

/// `expiryValidationMessage`: the locale key of the message.
pub fn invalid_message_key(reason: ExpiryInvalid) -> &'static str {
    match reason {
        ExpiryInvalid::Ttl => "redis.expiryTtlInvalid",
        ExpiryInvalid::Date => "redis.expiryDateRequired",
        ExpiryInvalid::Past => "redis.expiryDatePast",
    }
}

/// The one mapping of a policy to a call, shared with P5.3 (whose backend trait is not `RedisKeyBackend`):
/// None -> `SetTtl(-1)`, Ttl(n) -> `SetTtl(n)`, At(t) -> `SetExpireAt(t)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpiryCall {
    SetTtl(i64),
    SetExpireAt(i64),
}

pub fn policy_call(policy: &ExpiryPolicy) -> ExpiryCall {
    match policy {
        ExpiryPolicy::None => ExpiryCall::SetTtl(-1),
        ExpiryPolicy::Ttl(ttl) => ExpiryCall::SetTtl(*ttl),
        ExpiryPolicy::At(at) => ExpiryCall::SetExpireAt(*at),
    }
}

/// `applyRedisExpiryPolicy`: exactly one post-write command for a validated policy.
pub async fn apply_policy(
    backend: &dyn RedisKeyBackend,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    policy: &ExpiryPolicy,
) -> Result<(), String> {
    match policy_call(policy) {
        ExpiryCall::SetTtl(ttl) => backend.set_ttl(connection_id, db, key_raw, ttl).await,
        ExpiryCall::SetExpireAt(at) => backend.set_expire_at(connection_id, db, key_raw, at).await,
    }
}

/// `redisExpiryModeForTtl`: a positive TTL is a TTL expiry, anything else (-1, -2, 0) is none.
pub fn mode_for_ttl(ttl: i64) -> ExpiryMode {
    if ttl > 0 {
        ExpiryMode::Ttl
    } else {
        ExpiryMode::None
    }
}

/// `RedisBatchExpirySummary`: what a batch confirmed, the keys it did not update and one error per chunk that
/// never returned per-key results. `Debug` carries counts only (the raws are key names).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BatchExpirySummary {
    /// Keys the server confirmed as updated.
    pub applied: u64,
    /// Keys that were not updated, so the caller can keep them checked for a retry.
    pub failed: Vec<RawKey>,
    /// Transport failures, one per chunk.
    pub errors: Vec<String>,
}

impl std::fmt::Debug for BatchExpirySummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatchExpirySummary")
            .field("applied", &self.applied)
            .field("failed", &self.failed.len())
            .field("errors", &self.errors.len())
            .finish()
    }
}

/// `applyRedisBatchExpiryPolicy` (`RKX:88-103`): the keys deduplicated in first-seen order and cut into chunks
/// of [`KEY_MUTATION_BATCH_SIZE`], one backend call per chunk, in the shape of [`policy_call`]. A chunk that
/// fails outright marks the whole chunk failed and keeps what the earlier chunks updated; the next chunks run.
pub async fn apply_batch_policy(
    backend: &dyn RedisKeyBackend,
    connection_id: &str,
    db: u32,
    keys: &[RawKey],
    policy: &ExpiryPolicy,
) -> BatchExpirySummary {
    let mut summary = BatchExpirySummary::default();
    let mut seen = HashSet::new();
    let unique: Vec<RawKey> = keys.iter().filter(|key| seen.insert((*key).clone())).cloned().collect();
    let call = policy_call(policy);
    for chunk in chunk_key_raws(&unique, KEY_MUTATION_BATCH_SIZE) {
        let raws: Vec<String> = chunk.iter().map(|key| key.to_string()).collect();
        let result = match call {
            ExpiryCall::SetTtl(ttl) => backend.set_keys_ttl(connection_id, db, raws, ttl).await,
            ExpiryCall::SetExpireAt(at) => backend.set_keys_expire_at(connection_id, db, raws, at).await,
        };
        match result {
            Ok(result) => {
                summary.applied += result.applied;
                summary.failed.extend(result.missing_key_raws.iter().map(|raw| RawKey::from(raw.as_str())));
            }
            Err(message) => {
                summary.failed.extend(chunk.iter().cloned());
                summary.errors.push(message);
            }
        }
    }
    summary
}
