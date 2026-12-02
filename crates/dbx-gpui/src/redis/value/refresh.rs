//! The auto-refresh decisions of the value viewer (P5.3 Task 1): the interval clamp, the countdown tick and the
//! pause rule. Pure: the timers live in `viewer.rs`.
//!
//! Vue: `lib/redis/redisAutoRefresh.ts` (`RAR`) and `RedisValueViewer.vue:780-785` (`shouldPauseAutoValueRefresh`).
//! `ttl_countdown_value`, `display_ttl` and `ttl_for_expiry_edit` are P5.2's (R15) and re-exported.

pub use crate::redis::keylist::ttl::{display_ttl, ttl_countdown_value, ttl_for_expiry_edit};

pub const MIN_AUTO_REFRESH_INTERVAL_SECONDS: u32 = 1;
pub const MAX_AUTO_REFRESH_INTERVAL_SECONDS: u32 = 3600;
pub const DEFAULT_AUTO_REFRESH_INTERVAL_SECONDS: u32 = 5;
/// `REDIS_AUTO_REFRESH_INTERVAL_OPTIONS` (`RVV:101`).
pub const AUTO_REFRESH_INTERVAL_OPTIONS: [u32; 4] = [1, 3, 5, 10];

/// `normalizeRedisAutoRefreshInterval` (`RAR:16-21`): a number that is not finite is the default, anything
/// else is floored and clamped to 1..3600 seconds.
pub fn normalize_auto_refresh_interval(value: f64) -> u32 {
    if !value.is_finite() {
        return DEFAULT_AUTO_REFRESH_INTERVAL_SECONDS;
    }
    value.floor().clamp(MIN_AUTO_REFRESH_INTERVAL_SECONDS as f64, MAX_AUTO_REFRESH_INTERVAL_SECONDS as f64) as u32
}

/// `TtlCountdownTickAction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickAction {
    Idle,
    Decrement,
}

/// `computeTtlCountdownTick` (`RAR:28-30`).
pub fn ttl_countdown_tick(countdown: i64) -> TickAction {
    if countdown > 0 {
        TickAction::Decrement
    } else {
        TickAction::Idle
    }
}

/// What holds the poll back while the user works inside the value (`RVV:780-785`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PauseInputs {
    /// `showMemberDetail`.
    pub member_dialog: bool,
    /// `editingZsetMemberKey !== null`.
    pub zset_inline_edit: bool,
    /// `showHashFieldTtlDialog`.
    pub hash_ttl_dialog: bool,
    /// `valueSearchOpen` (the find bar).
    pub find_open: bool,
    /// `collectionSearchQuery.trim()` is not empty.
    pub collection_query: bool,
    /// `activeCollectionSearchQuery` is not empty.
    pub active_filter: bool,
    /// `searchLoading`.
    pub search_loading: bool,
    /// `loadingMore`.
    pub loading_more: bool,
    /// More rows are shown than the first page held.
    pub expanded_past_first_page: bool,
}

/// `shouldPauseAutoValueRefresh` (`RVV:780-785`).
pub fn should_pause_auto_refresh(inputs: &PauseInputs) -> bool {
    inputs.member_dialog
        || inputs.zset_inline_edit
        || inputs.hash_ttl_dialog
        || inputs.find_open
        || inputs.collection_query
        || inputs.active_filter
        || inputs.search_loading
        || inputs.loading_more
        || inputs.expanded_past_first_page
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn number(value: &Value) -> f64 {
        match value {
            Value::Number(n) => n.as_f64().unwrap(),
            Value::String(s) => match s.as_str() {
                "NaN" => f64::NAN,
                "Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                other => panic!("unexpected number text {other}"),
            },
            Value::Null => f64::NAN,
            other => panic!("unexpected {other}"),
        }
    }

    #[test]
    fn autorefresh_cases_replay_fixture() {
        let fixture: Value = serde_json::from_str(include_str!("../../../tests/fixtures/redis-value-parity.json"))
            .expect("fixture parses");
        let section = &fixture["autoRefresh"];
        let mut count = 0;
        for case in section["normalizeInterval"].as_array().expect("normalizeInterval") {
            let input = number(&case["number"]);
            assert_eq!(normalize_auto_refresh_interval(input) as f64, number(&case["result"]), "{case}");
            count += 1;
        }
        for case in section["countdownValue"].as_array().expect("countdownValue") {
            let (ttl, observed, now) = (&case["serverTtl"], &case["observedAtMs"], &case["nowMs"]);
            let got = ttl_countdown_value(ttl.as_i64().unwrap(), observed.as_i64().unwrap(), now.as_i64().unwrap());
            assert_eq!(got, case["result"].as_i64().unwrap(), "{case}");
            count += 1;
        }
        for case in section["displayTtl"].as_array().expect("displayTtl") {
            let got = display_ttl(case["countdown"].as_i64().unwrap(), case["serverTtl"].as_i64().unwrap());
            assert_eq!(got, case["result"].as_i64().unwrap(), "{case}");
            count += 1;
        }
        for case in section["ttlForExpiryEdit"].as_array().expect("ttlForExpiryEdit") {
            let got = ttl_for_expiry_edit(case["countdown"].as_i64().unwrap(), case["serverTtl"].as_i64().unwrap());
            assert_eq!(got, case["result"].as_i64().unwrap(), "{case}");
            count += 1;
        }
        for case in section["tick"].as_array().expect("tick") {
            let want = case["result"].as_str().unwrap();
            let got = match ttl_countdown_tick(case["countdown"].as_i64().unwrap()) {
                TickAction::Idle => "idle",
                TickAction::Decrement => "decrement",
            };
            assert_eq!(got, want, "{case}");
            count += 1;
        }
        for case in section["formatBytes"].as_array().expect("formatBytes") {
            let got = crate::redis::value::model::format_bytes(case["value"].as_u64().unwrap());
            assert_eq!(got, case["result"].as_str().unwrap(), "{case}");
            count += 1;
        }
        assert!(count >= 60, "{count} cases replayed");
    }

    #[test]
    fn pause_rule_is_any_input() {
        assert!(!should_pause_auto_refresh(&PauseInputs::default()));
        let each: [fn(&mut PauseInputs); 9] = [
            |p| p.member_dialog = true,
            |p| p.zset_inline_edit = true,
            |p| p.hash_ttl_dialog = true,
            |p| p.find_open = true,
            |p| p.collection_query = true,
            |p| p.active_filter = true,
            |p| p.search_loading = true,
            |p| p.loading_more = true,
            |p| p.expanded_past_first_page = true,
        ];
        for set in each {
            let mut inputs = PauseInputs::default();
            set(&mut inputs);
            assert!(should_pause_auto_refresh(&inputs));
        }
    }
}
