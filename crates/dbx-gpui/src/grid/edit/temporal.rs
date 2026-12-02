//! Temporal cell editor rules (R6): which columns get a date / time / datetime editor, and how its
//! text is normalised, parsed and stepped. Mirrors `lib/dataGrid/dataGridTemporalEditor.ts:1-138`.

use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::Value;

use super::coercion::{cell_editor_text, js_trim};
use crate::widgets::date_time_picker::{current_local_date_time, LocalDateTime};

/// `TemporalCellEditorKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemporalKind {
    Date,
    Time,
    Datetime,
}

/// `TemporalCellEditorConfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemporalConfig {
    pub kind: TemporalKind,
    pub fraction_precision: u8,
}

/// `TemporalCellEditorPart`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemporalPart {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
}

fn re(pattern: &'static str) -> Regex {
    Regex::new(pattern).unwrap()
}

/// `normalizeTemporalType`.
fn normalize_temporal_type(data_type: Option<&str>) -> String {
    let lowered = data_type.unwrap_or("").to_lowercase().replace('_', "").replace(['(', ')', ','], " ");
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clamp_fraction_precision(value: i64) -> u8 {
    value.clamp(0, 9) as u8
}

/// `temporalFractionPrecision`: the column scale wins, else the `(n` of the type text.
fn temporal_fraction_precision(data_type: Option<&str>, numeric_scale: Option<i64>) -> u8 {
    static PRECISION: LazyLock<Regex> = LazyLock::new(|| re(r"\(([0-9]{1,2})"));
    if let Some(scale) = numeric_scale {
        return clamp_fraction_precision(scale);
    }
    data_type
        .and_then(|ty| PRECISION.captures(ty))
        .and_then(|caps| caps[1].parse::<i64>().ok())
        .map_or(0, clamp_fraction_precision)
}

/// `temporalCellEditorConfig`: `numeric_scale` is the column's `numeric_scale` (`None` for null,
/// undefined, or a bare type string).
pub fn temporal_cell_editor_config(data_type: Option<&str>, numeric_scale: Option<i64>) -> Option<TemporalConfig> {
    static DATETIME: LazyLock<Regex> = LazyLock::new(|| {
        re(r"(?-u:\b)(?:datetime|datetime2|datetime64|smalldatetime|datetimeoffset|timestamp|timestamptz)(?-u:\b)")
    });
    static DATE: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)date(?:32)?(?-u:\b)"));
    static TIME: LazyLock<Regex> = LazyLock::new(|| re(r"(?-u:\b)(?:time|timetz|time64)(?-u:\b)"));
    let normalized = normalize_temporal_type(data_type);
    if normalized.is_empty() {
        return None;
    }
    if DATETIME.is_match(&normalized) {
        let fraction_precision = if normalized.contains("smalldatetime") {
            0
        } else {
            temporal_fraction_precision(data_type, numeric_scale)
        };
        return Some(TemporalConfig { kind: TemporalKind::Datetime, fraction_precision });
    }
    if DATE.is_match(&normalized) {
        return Some(TemporalConfig { kind: TemporalKind::Date, fraction_precision: 0 });
    }
    if TIME.is_match(&normalized) {
        return Some(TemporalConfig {
            kind: TemporalKind::Time,
            fraction_precision: temporal_fraction_precision(data_type, numeric_scale),
        });
    }
    None
}

/// `temporalCellEditorKind`.
pub fn temporal_cell_editor_kind(data_type: Option<&str>) -> Option<TemporalKind> {
    temporal_cell_editor_config(data_type, None).map(|config| config.kind)
}

/// `normalizeTimeInput`.
fn normalize_time_input(text: &str) -> String {
    static TIME: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{2}:[0-9]{2})(?::([0-9]{2})(\.[0-9]{1,9})?)?"));
    TIME.captures(text).map_or_else(String::new, |caps| {
        format!("{}:{}{}", &caps[1], caps.get(2).map_or("00", |m| m.as_str()), caps.get(3).map_or("", |m| m.as_str()))
    })
}

/// `formatTemporalInputValue`: the value as the editor's input text (`""` when it does not parse).
/// A datetime comes back as `YYYY-MM-DDTHH:MM:SS[.fff]`.
pub fn format_temporal_input_value(value: &Value, kind: TemporalKind) -> String {
    static DATE: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{4}-[0-9]{2}-[0-9]{2})"));
    static DATETIME: LazyLock<Regex> =
        LazyLock::new(|| re(r"^([0-9]{4}-[0-9]{2}-[0-9]{2})[ T]([0-9]{2}:[0-9]{2})(?::([0-9]{2})(\.[0-9]{1,9})?)?"));
    if value.is_null() {
        return String::new();
    }
    let text = cell_editor_text(Some(value), None, None);
    let text = js_trim(&text);
    if text.is_empty() {
        return String::new();
    }
    match kind {
        TemporalKind::Date => DATE.captures(text).map_or_else(String::new, |caps| caps[1].to_owned()),
        TemporalKind::Time => normalize_time_input(text),
        TemporalKind::Datetime => DATETIME.captures(text).map_or_else(String::new, |caps| {
            format!(
                "{}T{}:{}{}",
                &caps[1],
                &caps[2],
                caps.get(3).map_or("00", |m| m.as_str()),
                caps.get(4).map_or("", |m| m.as_str())
            )
        }),
    }
}

/// `parseTemporalInputValue`: the editor text back to the pending value (`None` is NULL).
pub fn parse_temporal_input_value(value: &str, kind: TemporalKind) -> Option<String> {
    static DATETIME: LazyLock<Regex> =
        LazyLock::new(|| re(r"^([0-9]{4}-[0-9]{2}-[0-9]{2})[ T]([0-9]{2}:[0-9]{2})(?::([0-9]{2})(\.[0-9]{1,9})?)?$"));
    let text = js_trim(value);
    if text.is_empty() {
        return None;
    }
    match kind {
        TemporalKind::Date => Some(text.to_owned()),
        TemporalKind::Time => {
            let normalized = normalize_time_input(text);
            Some(if normalized.is_empty() { text.to_owned() } else { normalized })
        }
        TemporalKind::Datetime => Some(DATETIME.captures(text).map_or_else(
            || text.to_owned(),
            |caps| {
                format!(
                    "{} {}:{}{}",
                    &caps[1],
                    &caps[2],
                    caps.get(3).map_or("00", |m| m.as_str()),
                    caps.get(4).map_or("", |m| m.as_str())
                )
            },
        )),
    }
}

struct DateParts {
    year: i64,
    month: i64,
    day: i64,
}

struct TimeParts {
    hour: i64,
    minute: i64,
    second: i64,
    fraction: String,
}

/// Today in UTC, the fallback of `temporalDateParts` for an unparsable value.
fn today() -> DateParts {
    let days = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| (elapsed.as_secs() / 86_400) as i64);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    DateParts { year, month, day }
}

fn temporal_date_parts(value: &str) -> DateParts {
    static DATE: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})$"));
    let text = format_temporal_input_value(&Value::from(value), TemporalKind::Date);
    match DATE.captures(&text) {
        Some(caps) => DateParts {
            year: caps[1].parse().unwrap_or(0),
            month: caps[2].parse().unwrap_or(0),
            day: caps[3].parse().unwrap_or(0),
        },
        None => today(),
    }
}

fn temporal_time_parts(value: &str, kind: TemporalKind) -> TimeParts {
    static TIME: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]{2}):([0-9]{2}):([0-9]{2})(\.[0-9]{1,9})?$"));
    let time = if kind == TemporalKind::Time {
        Some(format_temporal_input_value(&Value::from(value), TemporalKind::Time)).filter(|text| !text.is_empty())
    } else {
        format_temporal_input_value(&Value::from(value), TemporalKind::Datetime)
            .split('T')
            .nth(1)
            .map(str::to_owned)
            .filter(|text| !text.is_empty())
    }
    .unwrap_or_else(|| "00:00:00".to_owned());
    match TIME.captures(&time) {
        Some(caps) => TimeParts {
            hour: caps[1].parse().unwrap_or(0),
            minute: caps[2].parse().unwrap_or(0),
            second: caps[3].parse().unwrap_or(0),
            fraction: caps.get(4).map_or_else(String::new, |m| m.as_str().to_owned()),
        },
        None => TimeParts { hour: 0, minute: 0, second: 0, fraction: String::new() },
    }
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `stepTemporalInputValue`: one arrow-key step of `part` by `delta`. Year, month and day clamp;
/// hour, minute and second wrap. The day is then clamped to the month.
pub fn step_temporal_input_value(value: &str, kind: TemporalKind, part: TemporalPart, delta: i64) -> String {
    let mut date = temporal_date_parts(value);
    let mut time = temporal_time_parts(value, kind);
    match part {
        TemporalPart::Year => date.year = (date.year + delta).clamp(1, 9999),
        TemporalPart::Month => date.month = (date.month + delta).clamp(1, 12),
        TemporalPart::Day => date.day = (date.day + delta).clamp(1, 31),
        TemporalPart::Hour => time.hour = (time.hour + delta + 24) % 24,
        TemporalPart::Minute => time.minute = (time.minute + delta + 60) % 60,
        TemporalPart::Second => time.second = (time.second + delta + 60) % 60,
    }
    date.day = date.day.clamp(1, days_in_month(date.year, date.month));
    let date_text = format!("{:04}-{:02}-{:02}", date.year, date.month, date.day);
    let time_text = format!("{:02}:{:02}:{:02}{}", time.hour, time.minute, time.second, time.fraction);
    match kind {
        TemporalKind::Date => date_text,
        TemporalKind::Time => time_text,
        TemporalKind::Datetime => format!("{date_text} {time_text}"),
    }
}

/// What the picker popover shows for the editor text (`TemporalCellEditor.vue:41-82`, `:306-386`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopoverFields {
    /// `hasDate`: year, month and day as drawn (`dateParts`, month and day two digits).
    pub date: Option<[String; 3]>,
    /// `hasTime`: hour, minute and second, two digits.
    pub time: Option<[String; 3]>,
    /// `showFractionInput`: the fraction digits after the dot.
    pub fraction: Option<String>,
}

/// The popover fields for `text` (`dateParts`, `timeParts`, `existingFractionDigits`).
pub fn temporal_popover_fields(text: &str, config: TemporalConfig) -> PopoverFields {
    let date = (config.kind != TemporalKind::Time).then(|| {
        let parts = temporal_date_parts(text);
        [parts.year.to_string(), format!("{:02}", parts.month), format!("{:02}", parts.day)]
    });
    let time_parts = (config.kind != TemporalKind::Date).then(|| temporal_time_parts(text, config.kind));
    let precision = usize::from(config.fraction_precision.min(9));
    let fraction = time_parts.as_ref().and_then(|parts| {
        let digits = parts.fraction.trim_start_matches('.').to_owned();
        (precision > 0 || !digits.is_empty()).then_some(digits)
    });
    let time = time_parts
        .map(|parts| [format!("{:02}", parts.hour), format!("{:02}", parts.minute), format!("{:02}", parts.second)]);
    PopoverFields { date, time, fraction }
}

/// The `Now` button (`setNow`, `TemporalCellEditor.vue:191-198`): the local date and time, the
/// fraction as `nowFractionSuffix` (milliseconds padded to the column's precision).
pub fn temporal_now_text(config: TemporalConfig, now: LocalDateTime, millis: u32) -> String {
    let date = format!("{:04}-{:02}-{:02}", now.year, now.month, now.day);
    let precision = usize::from(config.fraction_precision.min(9));
    let fraction = if precision == 0 {
        String::new()
    } else {
        let digits = format!("{millis:03}");
        format!(".{}", format!("{digits:0<precision$}").chars().take(precision).collect::<String>())
    };
    let time = format!("{:02}:{:02}:{:02}{fraction}", now.hour, now.minute, now.second);
    match config.kind {
        TemporalKind::Date => date,
        TemporalKind::Time => time,
        TemporalKind::Datetime => format!("{date} {time}"),
    }
}

/// `setNull`: the picker writes the text `NULL`, which the commit coerces to a NULL value.
pub const POPOVER_NULL_TEXT: &str = "NULL";

/// [`temporal_now_text`] for the present moment, in the system time zone.
pub fn temporal_now_text_current(config: TemporalConfig) -> String {
    let millis = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.subsec_millis());
    temporal_now_text(config, current_local_date_time(), millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popover_fields_and_now() {
        let datetime = TemporalConfig { kind: TemporalKind::Datetime, fraction_precision: 3 };
        let fields = temporal_popover_fields("2024-02-09 03:04:05.12", datetime);
        assert_eq!(fields.date, Some(["2024".to_owned(), "02".to_owned(), "09".to_owned()]));
        assert_eq!(fields.time, Some(["03".to_owned(), "04".to_owned(), "05".to_owned()]));
        assert_eq!(fields.fraction.as_deref(), Some("12"));
        let date = TemporalConfig { kind: TemporalKind::Date, fraction_precision: 0 };
        assert_eq!(temporal_popover_fields("2024-02-09", date).time, None);
        let time = TemporalConfig { kind: TemporalKind::Time, fraction_precision: 0 };
        let fields = temporal_popover_fields("", time);
        assert_eq!((fields.date, fields.fraction), (None, None));
        assert_eq!(fields.time, Some(["00".to_owned(), "00".to_owned(), "00".to_owned()]));
        let now = LocalDateTime::new(2026, 11, 7, 8, 9, 10);
        assert_eq!(temporal_now_text(datetime, now, 7), "2026-11-07 08:09:10.007");
        assert_eq!(
            temporal_now_text(TemporalConfig { fraction_precision: 2, ..datetime }, now, 120),
            "2026-11-07 08:09:10.12"
        );
        assert_eq!(
            temporal_now_text(TemporalConfig { fraction_precision: 6, ..datetime }, now, 120),
            "2026-11-07 08:09:10.120000"
        );
        assert_eq!(temporal_now_text(date, now, 0), "2026-11-07");
        assert_eq!(temporal_now_text(time, now, 0), "08:09:10");
    }

    #[test]
    fn config_reads_the_type_and_the_scale() {
        let config = temporal_cell_editor_config(Some("timestamp(3) without time zone"), None).unwrap();
        assert_eq!(config, TemporalConfig { kind: TemporalKind::Datetime, fraction_precision: 3 });
        assert_eq!(temporal_cell_editor_config(Some("time"), Some(6)).unwrap().fraction_precision, 6);
        assert_eq!(temporal_cell_editor_config(Some("smalldatetime"), Some(6)).unwrap().fraction_precision, 0);
        assert!(temporal_cell_editor_config(Some("varchar"), None).is_none());
    }

    #[test]
    fn stepping_clamps_the_day_to_the_month() {
        assert_eq!(step_temporal_input_value("2024-01-31", TemporalKind::Date, TemporalPart::Month, 1), "2024-02-29");
        assert_eq!(step_temporal_input_value("10:59:59", TemporalKind::Time, TemporalPart::Second, 1), "10:59:00");
    }
}
