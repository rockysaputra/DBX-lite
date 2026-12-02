//! TTL helpers shared by the list and the value editors (R15): `redisAutoRefresh.ts:34-52`,
//! `lib/common/ttlFormat.ts`, and the badge helpers of `RedisKeyBrowser.vue:592-606`.

/// `computeTtlCountdownValue`: a non-positive TTL is returned as is; a positive one counts down from the
/// time it was observed and stops at 0.
pub fn ttl_countdown_value(server_ttl: i64, observed_at_ms: i64, now_ms: i64) -> i64 {
    if server_ttl <= 0 {
        return server_ttl;
    }
    // JS `Math.floor((now - observed) / 1000)` floors toward minus infinity; clamped at 0 right after.
    let elapsed = (now_ms.saturating_sub(observed_at_ms)).div_euclid(1000).max(0);
    server_ttl.saturating_sub(elapsed).max(0)
}

/// `computeDisplayTtl`: the live countdown while the server TTL is positive, the sentinel otherwise.
pub fn display_ttl(countdown: i64, server_ttl: i64) -> i64 {
    if server_ttl > 0 {
        countdown.max(0)
    } else {
        server_ttl
    }
}

/// `computeTtlForExpiryEdit`.
pub fn ttl_for_expiry_edit(countdown: i64, server_ttl: i64) -> i64 {
    if server_ttl <= 0 {
        return server_ttl;
    }
    let displayed = display_ttl(countdown, server_ttl);
    if displayed > 0 {
        displayed
    } else {
        server_ttl
    }
}

/// `formatTtl`: the two largest non-zero units of days, hours, minutes and seconds, each through
/// `t(key, count)` with the keys `redis.ttlDay`, `redis.ttlHour`, `redis.ttlMinute`, `redis.ttlSecond`.
/// `None` for -1 (no expiry) and for any TTL <= 0.
pub fn format_ttl(ttl: i64, t: &dyn Fn(&str, i64) -> String) -> Option<String> {
    if ttl <= 0 {
        return None;
    }
    let units = [
        (ttl / 86_400, "redis.ttlDay"),
        ((ttl % 86_400) / 3_600, "redis.ttlHour"),
        ((ttl % 3_600) / 60, "redis.ttlMinute"),
        (ttl % 60, "redis.ttlSecond"),
    ];
    let parts: Vec<String> =
        units.iter().filter(|(value, _)| *value > 0).take(2).map(|(value, key)| t(key, *value)).collect();
    Some(parts.join(" "))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TtlTone {
    /// Amber: the key never expires.
    NoExpiry,
    /// Red: expired or within an hour.
    Soon,
    Normal,
}

/// `redisTtlBadgeText`: "no expiry" for -1, "expired" once a positive TTL counted down to 0, else the
/// formatted remaining time; `None` (no badge) for an unknown TTL. Keys without a count get `t(key, 0)`.
pub fn ttl_badge_text(ttl: i64, display: i64, t: &dyn Fn(&str, i64) -> String) -> Option<String> {
    if ttl == -1 {
        return Some(t("redis.noExpiry", 0));
    }
    if ttl > 0 && display <= 0 {
        return Some(t("redis.expired", 0));
    }
    format_ttl(display, t)
}

/// `redisTtlBadgeClass`, as a tone.
pub fn ttl_badge_tone(ttl: i64, display: i64) -> TtlTone {
    if ttl == -1 {
        TtlTone::NoExpiry
    } else if display <= 3600 {
        TtlTone::Soon
    } else {
        TtlTone::Normal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(key: &str, n: i64) -> String {
        format!("{key}:{n}")
    }

    #[test]
    fn countdown_clamps_and_keeps_sentinels() {
        assert_eq!(ttl_countdown_value(60, 10_000, 40_000), 30);
        assert_eq!(ttl_countdown_value(5, 10_000, 20_000), 0);
        assert_eq!(ttl_countdown_value(-1, 10_000, 20_000), -1);
        assert_eq!(ttl_countdown_value(30, 10_000, 5_000), 30);
        assert_eq!(ttl_countdown_value(30, 10_000, 10_999), 30);
    }

    #[test]
    fn format_uses_two_largest_units() {
        assert_eq!(format_ttl(59, &t).unwrap(), "redis.ttlSecond:59");
        assert_eq!(format_ttl(60, &t).unwrap(), "redis.ttlMinute:1");
        assert_eq!(format_ttl(3661, &t).unwrap(), "redis.ttlHour:1 redis.ttlMinute:1");
        assert_eq!(format_ttl(90_061, &t).unwrap(), "redis.ttlDay:1 redis.ttlHour:1");
        assert_eq!(format_ttl(86_400, &t).unwrap(), "redis.ttlDay:1");
        assert_eq!(format_ttl(-1, &t), None);
        assert_eq!(format_ttl(0, &t), None);
    }

    #[test]
    fn badge_text_and_tone() {
        assert_eq!(ttl_badge_text(-1, -1, &t).unwrap(), "redis.noExpiry:0");
        assert_eq!(ttl_badge_text(5, 0, &t).unwrap(), "redis.expired:0");
        assert_eq!(ttl_badge_text(-2, -2, &t), None);
        assert_eq!(ttl_badge_tone(-1, -1), TtlTone::NoExpiry);
        assert_eq!(ttl_badge_tone(100, 3600), TtlTone::Soon);
        assert_eq!(ttl_badge_tone(100_000, 3601), TtlTone::Normal);
    }
}
