//! Dates for the History panel: `lib/history/historyTimeRange.ts` and the local-time handling of
//! `QueryHistory.vue` (`localDateBoundary` `:247-252`, `formatTime` `:126-130`, `formatFullTime` `:132-135`).
//!
//! JavaScript's `Date` works in the machine's time zone; here every function takes `offset_at`, the
//! local UTC offset in seconds at a Unix time (`platform::local_utc_offset_secs`, or a constant in
//! tests), so the rules are testable in any zone. The parity fixture records them in UTC.

use std::sync::OnceLock;

use regex::Regex;

/// `HistoryDateRange`: `yyyy-mm-dd` strings, empty when unbounded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DateRange {
    pub start_date: String,
    pub end_date: String,
}

/// The local UTC offset in seconds at a Unix time in seconds.
pub type OffsetAt<'a> = &'a dyn Fn(i64) -> i32;

/// `hasHistoryDateRange`.
pub fn has_range(range: &DateRange) -> bool {
    !range.start_date.is_empty() || !range.end_date.is_empty()
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_index = i64::from((month + 9) % 12);
    let day_of_year = (153 * month_index + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The civil date of a day count since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// `parseDateInput`: `^(\d{4})-(\d{2})-(\d{2})$` after trimming, and a real calendar date.
pub fn parse_date_input(value: &str) -> Option<(i64, u32, u32)> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})$").expect("date pattern"));
    let captures = pattern.captures(value.trim())?;
    let year: i64 = captures[1].parse().ok()?;
    let month: u32 = captures[2].parse().ok()?;
    let day: u32 = captures[3].parse().ok()?;
    ((1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)).then_some((year, month, day))
}

/// A local wall-clock time (seconds since the epoch as if it were UTC) to the Unix time.
fn local_to_unix(local_secs: i64, offset_at: OffsetAt) -> i64 {
    let guess = local_secs - i64::from(offset_at(local_secs));
    local_secs - i64::from(offset_at(guess))
}

/// `startOfLocalDate` / `endOfLocalDate` in epoch milliseconds.
fn local_boundary_ms(value: &str, end_of_day: bool, offset_at: OffsetAt) -> Option<i64> {
    let (year, month, day) = parse_date_input(value)?;
    let midnight = days_from_civil(year, month, day) * 86_400;
    let local = if end_of_day { midnight + 86_399 } else { midnight };
    Some(local_to_unix(local, offset_at) * 1000 + if end_of_day { 999 } else { 0 })
}

/// `historyDateRangeIsValid`: a bound that is not a date does not constrain.
pub fn is_valid(range: &DateRange, offset_at: OffsetAt) -> bool {
    match (local_boundary_ms(&range.start_date, false, offset_at), local_boundary_ms(&range.end_date, true, offset_at))
    {
        (Some(start), Some(end)) => start <= end,
        _ => true,
    }
}

/// `new Date(text).getTime()` for the forms history rows carry: `YYYY-MM-DD` (UTC), and
/// `YYYY-MM-DD[T ]HH:MM[:SS[.fff]]` with `Z`, an offset, or none (local time). `None` is NaN.
pub fn parse_js_date_ms(text: &str, offset_at: OffsetAt) -> Option<i64> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(
            r"^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,9}))?)?\s*(Z|[+-]\d{2}:?\d{2})?)?$",
        )
        .expect("date time pattern")
    });
    let captures = pattern.captures(text.trim())?;
    let year: i64 = captures[1].parse().ok()?;
    let month: u32 = captures[2].parse().ok()?;
    let day: u32 = captures[3].parse().ok()?;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    let number = |index: usize| captures.get(index).and_then(|value| value.as_str().parse::<i64>().ok());
    let (hour, minute, second) = (number(4).unwrap_or(0), number(5).unwrap_or(0), number(6).unwrap_or(0));
    if hour > 24 || minute > 59 || second > 59 {
        return None;
    }
    let millis = captures.get(7).map_or(0, |fraction| {
        let digits: String = fraction.as_str().chars().chain("000".chars()).take(3).collect();
        digits.parse::<i64>().unwrap_or(0)
    });
    let local = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    let unix = match captures.get(8).map(|zone| zone.as_str()) {
        Some("Z") => local,
        Some(zone) => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let digits: String = zone.chars().filter(char::is_ascii_digit).collect();
            let hours: i64 = digits[..2].parse().ok()?;
            let minutes: i64 = digits[2..].parse().ok()?;
            local - sign * (hours * 3600 + minutes * 60)
        }
        // Date-only forms are UTC; date-time forms without a zone are local.
        None if captures.get(4).is_none() => local,
        None => local_to_unix(local, offset_at),
    };
    Some(unix * 1000 + millis)
}

/// `historyEntryMatchesDateRange`.
pub fn entry_matches(executed_at: &str, range: &DateRange, offset_at: OffsetAt) -> bool {
    if !has_range(range) {
        return true;
    }
    let Some(executed) = parse_js_date_ms(executed_at, offset_at) else {
        return false;
    };
    let start = local_boundary_ms(&range.start_date, false, offset_at);
    let end = local_boundary_ms(&range.end_date, true, offset_at);
    !(start.is_some_and(|start| executed < start) || end.is_some_and(|end| executed > end))
}

/// `Date#toISOString`.
pub fn iso_from_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let in_day = secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        in_day / 3600,
        in_day % 3600 / 60,
        in_day % 60,
        ms.rem_euclid(1000)
    )
}

/// `localDateBoundary` (`QH:247-252`): the local-day boundary of a date as a UTC ISO timestamp.
pub fn local_date_boundary(value: &str, end_of_day: bool, offset_at: OffsetAt) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    // The picker only yields `yyyy-mm-dd`; anything else sends no bound, as `split("-").map(Number)` of junk.
    local_boundary_ms(value, end_of_day, offset_at).map(iso_from_ms)
}

/// A local date and time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// `new Date(iso)` in local time; `None` for text `Date` cannot read.
pub fn local_time(iso: &str, offset_at: OffsetAt) -> Option<LocalTime> {
    let ms = parse_js_date_ms(iso, offset_at)?;
    let unix = ms.div_euclid(1000);
    let local = unix + i64::from(offset_at(unix));
    let (year, month, day) = civil_from_days(local.div_euclid(86_400));
    let in_day = local.rem_euclid(86_400);
    Some(LocalTime {
        year,
        month,
        day,
        hour: (in_day / 3600) as u32,
        minute: (in_day % 3600 / 60) as u32,
        second: (in_day % 60) as u32,
    })
}

/// `formatTime`: `MM-DD HH:mm` local; the original text when it is not a date.
pub fn format_time(iso: &str, offset_at: OffsetAt) -> String {
    match local_time(iso, offset_at) {
        Some(time) => format!("{:02}-{:02} {:02}:{:02}", time.month, time.day, time.hour, time.minute),
        None => iso.to_string(),
    }
}

/// `formatFullTime`: `toLocaleString()` as an en-US browser prints it (`M/D/YYYY, h:mm:ss AM`); the
/// original text when it is not a date.
pub fn format_full_time(iso: &str, offset_at: OffsetAt) -> String {
    match local_time(iso, offset_at) {
        Some(time) => {
            let hour12 = match time.hour % 12 {
                0 => 12,
                hour => hour,
            };
            format!(
                "{}/{}/{}, {}:{:02}:{:02} {}",
                time.month,
                time.day,
                time.year,
                hour12,
                time.minute,
                time.second,
                if time.hour < 12 { "AM" } else { "PM" }
            )
        }
        None => iso.to_string(),
    }
}

/// `dateFieldLabel`: `yyyy/mm/dd` placeholder or the date with slashes.
pub fn date_field_label(value: &str) -> String {
    if value.is_empty() {
        "yyyy/mm/dd".to_string()
    } else {
        value.replace('-', "/")
    }
}

/// A typed date (`2026/11/07` or `2026-11-07`) as the `yyyy-mm-dd` the range keeps; `None` when it is
/// not a date. The empty text is the unbounded side.
pub fn normalize_typed_date(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return Some(String::new());
    }
    let dashed = text.replace('/', "-");
    parse_date_input(&dashed).map(|(year, month, day)| format!("{year:04}-{month:02}-{day:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const UTC: &dyn Fn(i64) -> i32 = &|_| 0;

    #[test]
    fn civil_round_trip() {
        for days in [-1_000_000, -1, 0, 1, 19_000, 20_400, 2_932_896] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    #[test]
    fn iso_and_parse_agree() {
        let ms = parse_js_date_ms("2026-11-07T23:59:59.999Z", UTC).unwrap();
        assert_eq!(iso_from_ms(ms), "2026-11-07T23:59:59.999Z");
        assert_eq!(parse_js_date_ms("2026-11-07T10:00:00+02:00", UTC), parse_js_date_ms("2026-11-07T08:00:00Z", UTC));
        assert_eq!(parse_js_date_ms("not a date", UTC), None);
    }

    #[test]
    fn local_boundaries_use_the_zone() {
        let plus_eight: &dyn Fn(i64) -> i32 = &|_| 8 * 3600;
        assert_eq!(local_date_boundary("2026-11-07", false, plus_eight).as_deref(), Some("2026-11-06T16:00:00.000Z"));
        assert_eq!(local_date_boundary("2026-11-07", true, plus_eight).as_deref(), Some("2026-11-07T15:59:59.999Z"));
        assert_eq!(local_date_boundary("", false, UTC), None);
    }

    #[test]
    fn formatting() {
        assert_eq!(format_time("2026-11-07T08:09:10.123Z", UTC), "11-07 08:09");
        assert_eq!(format_full_time("2026-11-07T20:09:10Z", UTC), "11/7/2026, 8:09:10 PM");
        assert_eq!(format_full_time("2026-11-07T00:09:10Z", UTC), "11/7/2026, 12:09:10 AM");
        assert_eq!(format_time("junk", UTC), "junk");
    }

    #[test]
    fn typed_dates() {
        assert_eq!(normalize_typed_date("2026/11/07").as_deref(), Some("2026-11-07"));
        assert_eq!(normalize_typed_date(" ").as_deref(), Some(""));
        assert_eq!(normalize_typed_date("2026-02-30"), None);
        assert_eq!(date_field_label(""), "yyyy/mm/dd");
        assert_eq!(date_field_label("2026-11-07"), "2026/11/07");
    }
}
