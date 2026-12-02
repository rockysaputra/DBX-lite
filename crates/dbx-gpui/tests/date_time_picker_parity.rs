//! Replays `datePicker` of `fixtures/settings-parity.json` (recorded from `DateTimePicker.vue` and
//! `dateTimePicker.ts` by `scripts/gpui/settings-parity.mjs`): `parseLocalDateTime`,
//! `formatLocalDateTime`, the Unix-second conversions, the calendar weeks, the month navigation and
//! the calendar focus. The fixture's New York and Shanghai cases need a time zone database, so only
//! the UTC cases are replayed.

use dbx_gpui::widgets::date_time_picker::{
    build_calendar_weeks, calendar_date_time_to_unix_seconds, calendar_focus_for_month, calendar_week_days,
    format_local_date_time, format_month, is_calendar_date_selectable, is_valid_local_date_time, is_within_range,
    parse_local_date_time, unix_seconds_to_calendar_date_time, LocalDateTime,
};
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str::<Value>(include_str!("fixtures/settings-parity.json"))
        .expect("settings-parity.json is valid JSON")["datePicker"]
        .clone()
}

fn cases<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().unwrap_or_else(|| panic!("fixture lacks {key}"))
}

fn utc(_: i64) -> i32 {
    0
}

/// A recorded `YYYY-MM-DD HH:mm:ss` wall clock.
fn local(text: &str) -> LocalDateTime {
    parse_local_date_time(text).unwrap_or_else(|| panic!("fixture date {text}"))
}

fn opt(value: &Value) -> Option<LocalDateTime> {
    value.as_str().map(local)
}

#[test]
fn date_time_picker_helpers_match_vue() {
    let fixture = fixture();

    // parse / format.
    for case in cases(&fixture, "parse") {
        let input = case["input"].as_str().unwrap();
        let parsed = parse_local_date_time(input);
        match case["parsed"].as_object() {
            None => assert!(parsed.is_none(), "{input:?} must not parse"),
            Some(expected) => {
                let parsed = parsed.unwrap_or_else(|| panic!("{input:?} must parse"));
                let field = |name: &str| expected[name].as_i64().unwrap();
                assert_eq!(
                    (parsed.year, i64::from(parsed.month), i64::from(parsed.day)),
                    (field("year"), field("month"), field("day")),
                    "{input:?}"
                );
                assert_eq!(
                    (
                        i64::from(parsed.hour),
                        i64::from(parsed.minute),
                        i64::from(parsed.second),
                        i64::from(parsed.millisecond)
                    ),
                    (field("hour"), field("minute"), field("second"), field("millisecond")),
                    "{input:?}"
                );
                assert_eq!(Some(format_local_date_time(parsed)).as_deref(), case["formatted"].as_str(), "{input:?}");
            }
        }
    }

    // Unix seconds, UTC only.
    let mut replayed = 0;
    for case in cases(&fixture, "unix") {
        if case["zone"] != "UTC" {
            continue;
        }
        replayed += 1;
        if let Some(text) = case["text"].as_str() {
            let value = local(text);
            let result = calendar_date_time_to_unix_seconds(value, &utc);
            assert_eq!(result.is_ok(), case["valid"].as_bool().unwrap(), "{text}");
            assert_eq!(is_valid_local_date_time(value, &utc), case["valid"].as_bool().unwrap(), "{text}");
            if let Some(seconds) = case["seconds"].as_i64() {
                assert_eq!(result.unwrap(), seconds, "{text}");
            }
        } else {
            let seconds = case["fromSeconds"].as_f64().unwrap();
            let value = unix_seconds_to_calendar_date_time(seconds, &utc).unwrap();
            assert_eq!(format_local_date_time(value), case["value"].as_str().unwrap(), "{seconds}");
        }
    }
    assert!(replayed >= 10, "only {replayed} UTC unix cases replayed");

    // Calendar weeks. The heading and weekday names are replayed for every fixture locale.
    for case in cases(&fixture["calendar"], "weeks") {
        let locale = case["locale"].as_str().unwrap();
        let month = local(case["month"].as_str().unwrap());
        assert_eq!(format_month(month, locale), case["heading"].as_str().unwrap(), "{locale} {month:?}");
        let week_days: Vec<&str> =
            case["weekDays"].as_array().unwrap().iter().map(|day| day.as_str().unwrap()).collect();
        assert_eq!(calendar_week_days(locale), week_days, "{locale}");
        let weeks: Vec<Vec<String>> = build_calendar_weeks(month, locale)
            .into_iter()
            .map(|week| week.into_iter().map(|day| format_local_date_time(day)[..10].to_owned()).collect())
            .collect();
        let expected: Vec<Vec<String>> = case["weeks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|week| week.as_array().unwrap().iter().map(|day| day.as_str().unwrap().to_owned()).collect())
            .collect();
        assert_eq!(weeks, expected, "{locale} {month:?}");
    }

    // Month navigation: the visible month moves to the 1st, the focus keeps the day, clamped.
    for case in cases(&fixture["calendar"], "navigation") {
        let start = local(case["start"].as_str().unwrap());
        let months = if case["direction"] == "previous" { -1 } else { 1 };
        let visible = start.add_months(months).start_of_month();
        assert_eq!(format_local_date_time(visible), case["visibleMonth"].as_str().unwrap(), "{case}");
        let focus = calendar_focus_for_month(visible, start, None, None);
        assert_eq!(focus.map(format_local_date_time).as_deref(), case["focus"].as_str(), "{case}");
    }

    // Calendar focus and selectable days.
    for case in cases(&fixture["calendar"], "focus") {
        let (min, max) = (opt(&case["min"]), opt(&case["max"]));
        let month = local(case["month"].as_str().unwrap());
        let preferred = local(case["preferred"].as_str().unwrap());
        let focus = calendar_focus_for_month(month, preferred, min, max);
        assert_eq!(focus.map(format_local_date_time).as_deref(), case["focus"].as_str(), "{case}");
        for day in case["selectable"].as_array().unwrap() {
            let value = local(day["day"].as_str().unwrap());
            assert_eq!(is_calendar_date_selectable(value, min, max), day["selectable"].as_bool().unwrap(), "{day}");
            assert_eq!(is_within_range(value, min, max), day["withinRange"].as_bool().unwrap(), "{day}");
        }
    }
}
