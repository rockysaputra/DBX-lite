//! `components/ui/date-time-picker/DateTimePicker.vue` (480 l) and its helpers `dateTimePicker.ts`
//! (P2.8 Task 1p; P2.6 Ruling R6 deferral): the local date-time text field, the month grid with
//! previous / next navigation, the hour / minute / second fields and Cancel / Apply.
//!
//! The file has three layers:
//! - the helpers of `dateTimePicker.ts` and the calendar functions of the SFC (pure, replayed
//!   against `fixtures/settings-parity.json` by `tests/date_time_picker_parity.rs`);
//! - [`DateTimePickerModel`]: the SFC's state and handlers (`beginDraft`, `updateTextInput`,
//!   `selectDate`, `showPreviousMonth`, `updateTimeInput`, `applyDraft`, ...), without any view;
//! - [`DateTimePicker`]: the popover content as a GPUI entity. It emits [`DateTimePickerEvent`]
//!   (`apply` / `cancel`); the owner opens and closes the popover around it.
//!
//! Vue's picker has no Now or Clear button (those two live in `TemporalCellEditor.vue`, see
//! `grid/edit/temporal.rs`): the footer is Cancel / Apply.

use crate::workspace::metrics::ds;
use std::sync::LazyLock;

use dbx_core::temporal_format::format_temporal_export_value;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, svg, Context, Entity, EventEmitter, FontWeight, KeyDownEvent, SharedString, Subscription, Window,
};
use regex::Regex;
use serde_json::Value;

use crate::connections::js::trim as js_trim;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

// ---------------------------------------------------------------- LocalDateTime

/// `CalendarDateTimeLike`: a timezone-free wall-clock value. The field order makes the derived
/// ordering chronological (`CalendarDateTime#compare`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalDateTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millisecond: u32,
}

impl LocalDateTime {
    pub fn new(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Self {
        LocalDateTime { year, month, day, hour, minute, second, millisecond: 0 }
    }

    /// `CalendarDateTime#set({year, month, day})`.
    pub fn with_date(self, year: i64, month: u32, day: u32) -> Self {
        LocalDateTime { year, month, day, ..self }
    }

    fn with_time(self, hour: u32, minute: u32, second: u32, millisecond: u32) -> Self {
        LocalDateTime { hour, minute, second, millisecond, ..self }
    }

    fn with_part(self, part: TimePart, value: u32) -> Self {
        match part {
            TimePart::Hour => LocalDateTime { hour: value, ..self },
            TimePart::Minute => LocalDateTime { minute: value, ..self },
            TimePart::Second => LocalDateTime { second: value, ..self },
        }
    }

    fn part(self, part: TimePart) -> u32 {
        match part {
            TimePart::Hour => self.hour,
            TimePart::Minute => self.minute,
            TimePart::Second => self.second,
        }
    }

    /// Whole days since 1970-01-01.
    fn epoch_day(self) -> i64 {
        crate::panels::history::time::days_from_civil(self.year, self.month, self.day)
    }

    /// The same wall clock read as UTC seconds (`toDate("UTC")`).
    fn wall_seconds(self) -> i64 {
        self.epoch_day() * 86_400 + i64::from(self.hour) * 3600 + i64::from(self.minute) * 60 + i64::from(self.second)
    }

    /// `CalendarDateTime#add({days})`.
    pub fn add_days(self, days: i64) -> Self {
        let (year, month, day) = crate::panels::history::time::civil_from_days(self.epoch_day() + days);
        self.with_date(year, month, day)
    }

    /// `CalendarDateTime#add({months})`: the day is constrained to the target month.
    pub fn add_months(self, months: i64) -> Self {
        let total = self.year * 12 + i64::from(self.month) - 1 + months;
        let (year, month) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
        self.with_date(year, month, self.day.min(days_in_month(year, month)))
    }

    /// `startOfMonth`: the time is kept.
    pub fn start_of_month(self) -> Self {
        self.with_date(self.year, self.month, 1)
    }

    /// `endOfMonth`: the time is kept.
    pub fn end_of_month(self) -> Self {
        self.with_date(self.year, self.month, days_in_month(self.year, self.month))
    }

    /// `startOfWeek(date, locale)`; `week_start` is 0 for Sunday.
    pub fn start_of_week(self, week_start: u32) -> Self {
        let weekday = (self.epoch_day() + 4).rem_euclid(7) as u32;
        self.add_days(-i64::from((weekday + 7 - week_start) % 7))
    }

    /// `isSameDay`.
    pub fn same_day(self, other: LocalDateTime) -> bool {
        self.year == other.year && self.month == other.month && self.day == other.day
    }
}

/// `TimePart`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimePart {
    Hour,
    Minute,
    Second,
}

impl TimePart {
    const ALL: [TimePart; 3] = [TimePart::Hour, TimePart::Minute, TimePart::Second];

    fn index(self) -> usize {
        self as usize
    }

    fn max(self) -> u32 {
        if self == TimePart::Hour {
            23
        } else {
            59
        }
    }
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

// ---------------------------------------------------------------- dateTimePicker.ts

/// `parseLocalDateTime` (`dateTimePicker.ts:24-43`): both `T` and a space separate date and time,
/// a missing seconds segment is zero, and `parseDateTime` rejects a day the month does not have.
pub fn parse_local_date_time(value: &str) -> Option<LocalDateTime> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})[ T]([0-9]{2}):([0-9]{2})(?::([0-9]{2}))?$").unwrap()
    });
    let caps = PATTERN.captures(js_trim(value))?;
    let number = |index: usize| caps.get(index).map_or(0u32, |m| m.as_str().parse().unwrap_or(0));
    let year: i64 = caps[1].parse().ok()?;
    let (month, day, hour, minute, second) = (number(2), number(3), number(4), number(5), number(6));
    if year < 1 || !(1..=12).contains(&month) || day < 1 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    if day > days_in_month(year, month) {
        return None;
    }
    Some(LocalDateTime::new(year, month, day, hour, minute, second))
}

/// `formatLocalDateTime` (`dateTimePicker.ts:46-48`): `YYYY-MM-DD HH:mm:ss`.
pub fn format_local_date_time(value: LocalDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        value.year, value.month, value.day, value.hour, value.minute, value.second
    )
}

/// The local UTC offset in seconds at a Unix time.
pub type OffsetAt<'a> = &'a dyn Fn(i64) -> i32;

/// `calendarDateTimeToUnixSeconds` (`dateTimePicker.ts:54-58`): the wall clock read in the zone
/// of `offset_at`, rejecting a DST gap or overlap (`toDate(zone, "reject")`).
pub fn calendar_date_time_to_unix_seconds(value: LocalDateTime, offset_at: OffsetAt) -> Result<i64, String> {
    let wall = value.wall_seconds();
    let mut instants: Vec<i64> = Vec::new();
    for probe in [wall - 86_400, wall, wall + 86_400] {
        let offset = i64::from(offset_at(probe));
        let instant = wall - offset;
        if i64::from(offset_at(instant)) == offset && !instants.contains(&instant) {
            instants.push(instant);
        }
    }
    match instants.as_slice() {
        [only] => Ok(*only),
        [] => Err("the local time does not exist (DST gap)".to_owned()),
        _ => Err("the local time is ambiguous (DST overlap)".to_owned()),
    }
}

/// `isValidLocalDateTime` (`dateTimePicker.ts:61-68`).
pub fn is_valid_local_date_time(value: LocalDateTime, offset_at: OffsetAt) -> bool {
    calendar_date_time_to_unix_seconds(value, offset_at).is_ok()
}

/// `unixSecondsToCalendarDateTime` (`dateTimePicker.ts:71-79`): seconds truncate toward zero, the
/// milliseconds are 0. Err is the `RangeError` (not finite, or outside the `Date` range).
pub fn unix_seconds_to_calendar_date_time(seconds: f64, offset_at: OffsetAt) -> Result<LocalDateTime, String> {
    if !seconds.is_finite() {
        return Err("Unix seconds must be a finite number".to_owned());
    }
    let seconds = seconds.trunc();
    if (seconds * 1000.).abs() > 8.64e15 {
        return Err("Unix seconds are outside the Date range".to_owned());
    }
    let seconds = seconds as i64;
    let local = seconds + i64::from(offset_at(seconds));
    let days = local.div_euclid(86_400);
    let rest = local.rem_euclid(86_400);
    let (year, month, day) = crate::panels::history::time::civil_from_days(days);
    Ok(LocalDateTime::new(year, month, day, (rest / 3600) as u32, (rest % 3600 / 60) as u32, (rest % 60) as u32))
}

/// `currentLocalDateTime` (`dateTimePicker.ts:81-83`), in the system time zone.
pub fn current_local_date_time() -> LocalDateTime {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    unix_seconds_to_calendar_date_time(now as f64, &|secs| crate::platform::local_utc_offset_secs(secs))
        .unwrap_or_else(|_| LocalDateTime::new(1970, 1, 1, 0, 0, 0))
}

/// The picked value in the `globalDateTimeDisplayFormat` pattern (a Day.js pattern, `""` for none):
/// `YYYY-MM-DD HH:mm:ss` when the pattern is empty or not a pattern the formatter knows.
pub fn format_with_display_pattern(value: LocalDateTime, pattern: &str) -> String {
    let local = format_local_date_time(value);
    match format_temporal_export_value(&Value::String(local.clone()), Some("datetime"), Some(pattern)) {
        Value::String(text) => text,
        _ => local,
    }
}

// ---------------------------------------------------------------- calendar helpers

/// The first weekday of `locale`'s week (`Intl.Locale#getWeekInfo`), 0 for Sunday. Covers the
/// app's locales and the fixture's `en-GB`, `de`.
pub fn week_start(locale: &str) -> u32 {
    match locale {
        "en-GB" | "zh-CN" | "de" | "es" | "it" | "tr" | "az" => 1,
        _ => 0,
    }
}

const EN_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DE_MONTHS: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];
const EN_WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const DE_WEEKDAYS: [&str; 7] = ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"];
const ZH_WEEKDAYS: [&str; 7] = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];

fn language(locale: &str) -> &str {
    locale.split('-').next().unwrap_or("en")
}

/// `formatMonth`: `Intl.DateTimeFormat(locale, {month: "long", year: "numeric"})`. Month names exist
/// for `en`, `de` and `zh`; another locale shows the English name (parity gap, `Intl` has no
/// counterpart without ICU data).
pub fn format_month(value: LocalDateTime, locale: &str) -> String {
    let index = value.month as usize - 1;
    match language(locale) {
        "zh" => format!("{}年{}月", value.year, value.month),
        "de" => format!("{} {}", DE_MONTHS[index], value.year),
        _ => format!("{} {}", EN_MONTHS[index], value.year),
    }
}

/// `calendarWeekDays`: the short weekday names, in the locale's week order.
pub fn calendar_week_days(locale: &str) -> Vec<String> {
    let names: &[&str; 7] = match language(locale) {
        "zh" => &ZH_WEEKDAYS,
        "de" => &DE_WEEKDAYS,
        _ => &EN_WEEKDAYS,
    };
    let start = week_start(locale) as usize;
    (0..7).map(|index| names[(start + index) % 7].to_owned()).collect()
}

/// `buildCalendarWeeks`: 4 to 6 rows of 7 days from the first day of the week of the month's first.
pub fn build_calendar_weeks(month: LocalDateTime, locale: &str) -> Vec<Vec<LocalDateTime>> {
    let first = month.start_of_month().start_of_week(week_start(locale));
    let last = month.end_of_month();
    let span = (last.wall_seconds() - first.wall_seconds()).div_euclid(86_400);
    let rows = (((span + 1) as f64) / 7.).ceil().clamp(4., 6.) as i64;
    (0..rows).map(|week| (0..7).map(|day| first.add_days(week * 7 + day)).collect()).collect()
}

/// `isWithinRange`.
pub fn is_within_range(value: LocalDateTime, min: Option<LocalDateTime>, max: Option<LocalDateTime>) -> bool {
    min.is_none_or(|min| value >= min) && max.is_none_or(|max| value <= max)
}

/// `isCalendarDateSelectable`: some second of the day is inside the range.
pub fn is_calendar_date_selectable(
    value: LocalDateTime,
    min: Option<LocalDateTime>,
    max: Option<LocalDateTime>,
) -> bool {
    let first = value.with_time(0, 0, 0, 0);
    let last = value.with_time(23, 59, 59, 0);
    min.is_none_or(|min| last >= min) && max.is_none_or(|max| first <= max)
}

/// `calendarFocusForMonth`: the day that takes the grid's tab stop (`preferred` carried into
/// `month`, else the range's edge, else none when the month is outside the range).
pub fn calendar_focus_for_month(
    month: LocalDateTime,
    preferred: LocalDateTime,
    min: Option<LocalDateTime>,
    max: Option<LocalDateTime>,
) -> Option<LocalDateTime> {
    let first = month.with_date(month.year, month.month, 1).with_time(0, 0, 0, 0);
    let last = month.end_of_month().with_time(23, 59, 59, 0);
    if min.is_some_and(|min| last < min) || max.is_some_and(|max| first > max) {
        return None;
    }
    let candidate = preferred.with_date(month.year, month.month, preferred.day.min(last.day));
    if is_calendar_date_selectable(candidate, min, max) {
        return Some(candidate);
    }
    if let Some(min) = min.filter(|min| first < *min) {
        return Some(min);
    }
    if let Some(max) = max.filter(|max| last > *max) {
        return Some(max);
    }
    None
}

// ---------------------------------------------------------------- the model

/// What stops Apply (`validationMessage`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Validation {
    /// `invalidDateTime`.
    Invalid,
    /// `outOfRange`.
    OutOfRange,
}

/// The SFC's state and handlers.
#[derive(Clone)]
pub struct DateTimePickerModel {
    /// `modelValue`.
    pub value: Option<LocalDateTime>,
    pub min: Option<LocalDateTime>,
    pub max: Option<LocalDateTime>,
    pub disabled: bool,
    pub locale: String,
    /// `draft`.
    pub draft: Option<LocalDateTime>,
    /// `localInputText`.
    pub text: String,
    /// `visibleMonth`.
    pub visible_month: LocalDateTime,
    /// `calendarFocus`.
    pub focus: Option<LocalDateTime>,
    /// `timeInputs` (hour, minute, second).
    pub time_inputs: [String; 3],
    /// `invalidTimeInputs`.
    pub invalid_time: [bool; 3],
    /// `currentLocalDateTime()`, taken when the draft begins.
    pub now: LocalDateTime,
    offset_at: fn(i64) -> i32,
}

impl DateTimePickerModel {
    /// A picker over `value`; the draft starts as in `beginDraft`.
    pub fn new(value: Option<LocalDateTime>, locale: &str, now: LocalDateTime, offset_at: fn(i64) -> i32) -> Self {
        let mut model = DateTimePickerModel {
            value,
            min: None,
            max: None,
            disabled: false,
            locale: locale.to_owned(),
            draft: None,
            text: String::new(),
            visible_month: now,
            focus: None,
            time_inputs: ["00".to_owned(), "00".to_owned(), "00".to_owned()],
            invalid_time: [false; 3],
            now,
            offset_at,
        };
        model.reset_draft();
        model
    }

    /// `beginDraft` / `resetDraft` (the same body).
    pub fn reset_draft(&mut self) {
        let value = self.value.unwrap_or(self.now);
        self.draft = Some(value);
        self.text = format_local_date_time(value);
        self.visible_month = value.start_of_month();
        self.focus = calendar_focus_for_month(self.visible_month, value, self.min, self.max);
        self.sync_time_inputs(value);
        self.invalid_time = [false; 3];
    }

    fn sync_time_inputs(&mut self, value: LocalDateTime) {
        for part in TimePart::ALL {
            self.time_inputs[part.index()] = format!("{:02}", value.part(part));
        }
    }

    fn set_draft(&mut self, value: LocalDateTime) {
        self.draft = Some(value);
        self.text = format_local_date_time(value);
        self.sync_time_inputs(value);
        self.invalid_time = [false; 3];
    }

    /// `parsedInput`.
    pub fn parsed_input(&self) -> Option<LocalDateTime> {
        parse_local_date_time(&self.text)
    }

    /// `validationMessage`.
    pub fn validation(&self) -> Option<Validation> {
        let Some(parsed) = self.parsed_input().filter(|_| !self.invalid_time.iter().any(|invalid| *invalid)) else {
            return Some(Validation::Invalid);
        };
        if !is_valid_local_date_time(parsed, &self.offset_at) {
            return Some(Validation::Invalid);
        }
        if !is_within_range(parsed, self.min, self.max) {
            return Some(Validation::OutOfRange);
        }
        None
    }

    /// `canApply`.
    pub fn can_apply(&self) -> bool {
        !self.disabled && self.validation().is_none()
    }

    /// `triggerText`.
    pub fn trigger_text(&self, placeholder: &str) -> String {
        self.value.map_or_else(|| placeholder.to_owned(), format_local_date_time)
    }

    /// `updateTextInput`.
    pub fn update_text_input(&mut self, text: &str) {
        self.text = text.to_owned();
        let Some(parsed) = parse_local_date_time(text) else { return };
        self.draft = Some(parsed);
        self.visible_month = parsed.start_of_month();
        self.focus = calendar_focus_for_month(self.visible_month, parsed, self.min, self.max);
        self.sync_time_inputs(parsed);
        self.invalid_time = [false; 3];
    }

    /// `normalizeTextInput` (blur).
    pub fn normalize_text_input(&mut self) {
        if let Some(parsed) = self.parsed_input() {
            self.set_draft(parsed);
        }
    }

    /// `isCalendarDateSelectable` under this picker's range.
    pub fn is_selectable(&self, day: LocalDateTime) -> bool {
        is_calendar_date_selectable(day, self.min, self.max)
    }

    /// `selectDate`.
    pub fn select_date(&mut self, day: LocalDateTime) {
        if self.disabled || !self.is_selectable(day) {
            return;
        }
        let base = self.draft.unwrap_or(self.now);
        let next = base.with_date(day.year, day.month, day.day);
        self.set_draft(next);
        self.visible_month = next.start_of_month();
        self.focus = calendar_focus_for_month(self.visible_month, next, self.min, self.max);
    }

    fn preferred_focus(&self) -> LocalDateTime {
        self.focus.or(self.draft).unwrap_or(self.visible_month)
    }

    /// `showPreviousMonth`.
    pub fn show_previous_month(&mut self) {
        self.visible_month = self.visible_month.add_months(-1).start_of_month();
        self.focus = calendar_focus_for_month(self.visible_month, self.preferred_focus(), self.min, self.max);
    }

    /// `showNextMonth`.
    pub fn show_next_month(&mut self) {
        self.visible_month = self.visible_month.add_months(1).start_of_month();
        self.focus = calendar_focus_for_month(self.visible_month, self.preferred_focus(), self.min, self.max);
    }

    /// `onCalendarDayKeydown`: the arrow keys move the selection by a day or a week.
    pub fn key_move(&mut self, from: LocalDateTime, key: &str) -> Option<LocalDateTime> {
        let offset = match key {
            "left" => -1,
            "right" => 1,
            "up" => -7,
            "down" => 7,
            _ => return None,
        };
        let next = from.add_days(offset);
        if !self.is_selectable(next) {
            return None;
        }
        self.select_date(next);
        Some(next)
    }

    /// `updateTimeInput`: digits only, two at most; a field that is empty or above its maximum is
    /// invalid and leaves the draft alone.
    pub fn update_time_input(&mut self, part: TimePart, raw: &str) {
        let digits: String = raw.chars().filter(char::is_ascii_digit).take(2).collect();
        let value = digits.parse::<u32>().ok();
        self.time_inputs[part.index()] = digits;
        let invalid = value.is_none_or(|value| value > part.max());
        self.invalid_time[part.index()] = invalid;
        let Some(value) = value.filter(|_| !invalid) else { return };
        let next = self.draft.unwrap_or(self.now).with_part(part, value);
        self.draft = Some(next);
        self.text = format_local_date_time(next);
    }

    /// `normalizeTimeInput` (blur, Enter).
    pub fn normalize_time_input(&mut self, part: TimePart) {
        let value = self.draft.unwrap_or(self.now);
        self.time_inputs[part.index()] = format!("{:02}", value.part(part));
        self.invalid_time[part.index()] = false;
    }

    /// `applyDraft`: the value to write, when Apply is allowed.
    pub fn apply(&self) -> Option<LocalDateTime> {
        self.can_apply().then(|| self.parsed_input()).flatten()
    }

    /// The text Apply writes (`pattern` is `globalDateTimeDisplayFormat`).
    pub fn apply_text(&self, pattern: &str) -> Option<String> {
        self.apply().map(|value| format_with_display_pattern(value, pattern))
    }

    pub fn weeks(&self) -> Vec<Vec<LocalDateTime>> {
        build_calendar_weeks(self.visible_month, &self.locale)
    }
}

// ---------------------------------------------------------------- the view

/// What the picker tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DateTimePickerEvent {
    /// `apply` / `update:modelValue`.
    Apply(LocalDateTime),
    /// `cancel`.
    Cancel,
}

/// `PopoverContent` `w-[19.5rem]`.
pub const PICKER_WIDTH: f32 = 312.;

/// The popover content of `DateTimePicker.vue` (`:361-478`).
pub struct DateTimePicker {
    pub model: DateTimePickerModel,
    text_input: Entity<InputState>,
    time_inputs: [Entity<InputState>; 3],
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DateTimePickerEvent> for DateTimePicker {}

impl DateTimePicker {
    pub fn new(model: DateTimePickerModel, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = crate::i18n::t(cx, "dateTimePicker.inputPlaceholder");
        let text_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(placeholder);
            state.set_value(model.text.clone(), window, cx);
            state
        });
        let time_inputs = TimePart::ALL.map(|part| {
            let text = model.time_inputs[part.index()].clone();
            cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(text, window, cx);
                state
            })
        });
        let mut subscriptions =
            vec![cx.subscribe_in(&text_input, window, |this, input, event: &InputEvent, window, cx| match event {
                // `updateTextInput`; an echo of the model's own text is ignored.
                InputEvent::Change => {
                    let value = input.read(cx).value().to_string();
                    if value != this.model.text {
                        this.model.update_text_input(&value);
                        this.sync_inputs(window, cx);
                        cx.notify();
                    }
                }
                InputEvent::Blur => {
                    this.model.normalize_text_input();
                    this.sync_inputs(window, cx);
                    cx.notify();
                }
                _ => {}
            })];
        for part in TimePart::ALL {
            subscriptions.push(cx.subscribe_in(
                &time_inputs[part.index()],
                window,
                move |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        let value = input.read(cx).value().to_string();
                        if value != this.model.time_inputs[part.index()] {
                            this.model.update_time_input(part, &value);
                            this.sync_inputs(window, cx);
                            cx.notify();
                        }
                    }
                    InputEvent::Blur => {
                        this.model.normalize_time_input(part);
                        this.sync_inputs(window, cx);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        this.model.normalize_time_input(part);
                        this.sync_inputs(window, cx);
                        cx.notify();
                    }
                    _ => {}
                },
            ));
        }
        DateTimePicker { model, text_input, time_inputs, _subscriptions: subscriptions }
    }

    /// Writes the model into the inputs whose text differs (the echo guard above ignores the
    /// resulting change events).
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.model.text.clone();
        self.text_input.update(cx, |input, cx| {
            if input.value().to_string() != text {
                input.set_value(text, window, cx);
            }
        });
        for part in TimePart::ALL {
            let text = self.model.time_inputs[part.index()].clone();
            self.time_inputs[part.index()].update(cx, |input, cx| {
                if input.value().to_string() != text {
                    input.set_value(text, window, cx);
                }
            });
        }
    }

    /// The popover's autofocus: Reka focuses the first field (the text input) when the content opens.
    pub fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = gpui_kit::Focusable::focus_handle(self.text_input.read(cx), cx);
        window.focus(&handle, cx);
    }

    /// `requestClose("cancel")`.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.reset_draft();
        self.sync_inputs(window, cx);
        cx.emit(DateTimePickerEvent::Cancel);
        cx.notify();
    }

    /// `applyDraft`.
    pub fn apply(&mut self, cx: &mut Context<Self>) {
        if let Some(value) = self.model.apply() {
            cx.emit(DateTimePickerEvent::Apply(value));
        }
    }

    fn label(cx: &gpui_kit::App, key: &str) -> SharedString {
        crate::i18n::t(cx, &format!("dateTimePicker.{key}"))
    }
}

impl gpui_kit::Render for DateTimePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let disabled = self.model.disabled;
        let today = self.model.now;
        let draft = self.model.draft;
        let visible = self.model.visible_month;
        let validation = self.model.validation();
        let weeks = self.model.weeks();
        let week_days = calendar_week_days(&self.model.locale);

        let input_box = |state: &Entity<InputState>, invalid: bool, mono_size: f32, centered: bool| {
            div()
                .h(ds(32.))
                .min_w_0()
                .w_full()
                .flex()
                .items_center()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(if invalid { theme.destructive } else { theme.input })
                .bg(theme.background)
                .px(ds(if centered { 4. } else { 10. }))
                .when(centered, |box_| box_.justify_center())
                .child(Input::new(state).appearance(false).bordered(false).text_size(ds(mono_size)).py_0())
        };
        let icon_button = |id: &'static str, icon: IconName, on_click: fn(&mut DateTimePickerModel)| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(ds(28.))
                .rounded(theme.radius_md)
                .when(disabled, |button| button.opacity(0.5))
                .when(!disabled, |button| {
                    let hover = theme.accent;
                    button.cursor_pointer().hover(move |style| style.bg(hover)).on_click(cx.listener(
                        move |this, _, _, cx| {
                            on_click(&mut this.model);
                            cx.notify();
                        },
                    ))
                })
                .child(svg().path(icon.path()).size(ds(16.)).text_color(theme.foreground))
        };

        let day_rows: Vec<_> = weeks
            .into_iter()
            .map(|week| {
                h_flex().gap(ds(2.)).children(week.into_iter().map(|day| {
                    let selected = draft.is_some_and(|draft| day.same_day(draft));
                    let is_today = day.same_day(today);
                    let outside = day.year != visible.year || day.month != visible.month;
                    let selectable = !disabled && self.model.is_selectable(day);
                    let (primary, primary_fg, muted) = (theme.primary, theme.primary_foreground, theme.muted);
                    div()
                        .id(SharedString::from(format!("date-time-picker-day-{}", &format_local_date_time(day)[..10])))
                        .flex_1()
                        .flex()
                        .h(ds(32.))
                        .items_center()
                        .justify_center()
                        .rounded(theme.radius_md)
                        .text_size(ds(12.))
                        .text_color(if outside { theme.muted_foreground } else { theme.foreground })
                        .when(selected, |cell| cell.bg(primary).text_color(primary_fg))
                        .when(is_today && !selected, |cell| cell.border_1().border_color(with_opacity(primary, 0.5)))
                        .when(!selectable, |cell| cell.opacity(0.5))
                        .when(selectable, |cell| {
                            cell.cursor_pointer()
                                .hover(
                                    move |style| {
                                        if selected {
                                            style.bg(with_opacity(primary, 0.9))
                                        } else {
                                            style.bg(muted)
                                        }
                                    },
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.model.select_date(day);
                                    this.sync_inputs(window, cx);
                                    cx.notify();
                                }))
                        })
                        .child(day.day.to_string())
                }))
            })
            .collect();

        let previous_button =
            icon_button("date-time-picker-previous", IconName::ChevronLeft, |model| model.show_previous_month());
        let next_button = icon_button("date-time-picker-next", IconName::ChevronRight, |model| model.show_next_month());

        let time_row = h_flex()
            .items_center()
            .gap_1()
            .child(div().flex_1().child(input_box(&self.time_inputs[0], self.model.invalid_time[0], 14., true)))
            .child(div().text_color(theme.muted_foreground).child(":"))
            .child(div().flex_1().child(input_box(&self.time_inputs[1], self.model.invalid_time[1], 14., true)))
            .child(div().text_color(theme.muted_foreground).child(":"))
            .child(div().flex_1().child(input_box(&self.time_inputs[2], self.model.invalid_time[2], 14., true)));

        let can_apply = self.model.can_apply();
        let cancel_button = div()
            .id("date-time-picker-cancel")
            .debug_selector(|| "date-time-picker-cancel".to_owned())
            .flex()
            .items_center()
            .h(ds(28.))
            .px(ds(10.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_size(ds(13.))
            .when(disabled, |button| button.opacity(0.5))
            .when(!disabled, |button| {
                let hover = theme.accent;
                button.cursor_pointer().hover(move |style| style.bg(hover)).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.cancel(window, cx);
                    },
                ))
            })
            .child(Self::label(cx, "cancel"));
        let apply_button = div()
            .id("date-time-picker-apply")
            .debug_selector(|| "date-time-picker-apply".to_owned())
            .flex()
            .items_center()
            .h(ds(28.))
            .px(ds(10.))
            .rounded(theme.radius_md)
            .bg(theme.primary)
            .text_color(theme.primary_foreground)
            .text_size(ds(13.))
            .when(!can_apply, |button| button.opacity(0.5))
            .when(can_apply, |button| {
                let hover = with_opacity(theme.primary, 0.9);
                button.cursor_pointer().hover(move |style| style.bg(hover)).on_click(cx.listener(|this, _, _, cx| {
                    this.apply(cx);
                }))
            })
            .child(Self::label(cx, "apply"));

        let message = validation.map(|validation| match validation {
            Validation::Invalid => Self::label(cx, "invalidDateTime"),
            Validation::OutOfRange => Self::label(cx, "outOfRange"),
        });

        v_flex()
            .id("date-time-picker")
            .debug_selector(|| "date-time-picker".to_owned())
            .w(ds(PICKER_WIDTH))
            .max_w_full()
            .gap_3()
            .p_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(with_opacity(theme.foreground, 0.1))
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            // `@escape-key-down="handleEscape"`.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.cancel(window, cx);
                }
            }))
            .child(
                v_flex()
                    .gap(ds(6.))
                    .child(
                        div().text_size(ds(12.)).font_weight(FontWeight::MEDIUM).child(Self::label(cx, "inputLabel")),
                    )
                    .child(input_box(&self.text_input, validation.is_some(), 12., false)),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(previous_button)
                            .child(
                                div()
                                    .text_size(ds(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format_month(visible, &self.model.locale)),
                            )
                            .child(next_button),
                    )
                    .child(
                        v_flex()
                            .gap(ds(2.))
                            .text_size(ds(11.))
                            .child(h_flex().gap(ds(2.)).children(week_days.into_iter().map(|name| {
                                div()
                                    .flex_1()
                                    .flex()
                                    .justify_center()
                                    .py(ds(2.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child(name)
                            })))
                            .children(day_rows),
                    ),
            )
            .child(
                v_flex()
                    .gap(ds(6.))
                    .child(div().text_size(ds(12.)).font_weight(FontWeight::MEDIUM).child(Self::label(cx, "timeLabel")))
                    .child(time_row),
            )
            .children(message.map(|message| div().text_size(ds(12.)).text_color(theme.destructive).child(message)))
            .child(
                h_flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt(ds(10.))
                    .child(cancel_button)
                    .child(apply_button),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(_: i64) -> i32 {
        0
    }

    fn at(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> LocalDateTime {
        LocalDateTime::new(y, mo, d, h, mi, s)
    }

    fn model(value: Option<LocalDateTime>) -> DateTimePickerModel {
        DateTimePickerModel::new(value, "en", at(2026, 11, 7, 8, 9, 10), utc)
    }

    #[test]
    fn picker_writes_display_format() {
        let mut picker = model(Some(at(2024, 2, 29, 13, 45, 6)));
        picker.select_date(at(2024, 3, 5, 0, 0, 0));
        picker.update_time_input(TimePart::Minute, "07");
        // The draft keeps the time of the previous value; the text is the local format.
        assert_eq!(picker.text, "2024-03-05 13:07:06");
        assert_eq!(picker.apply_text("YYYY/MM/DD HH:mm:ss").as_deref(), Some("2024/03/05 13:07:06"));
        // No pattern, or one the formatter does not know, writes the local format.
        assert_eq!(picker.apply_text("").as_deref(), Some("2024-03-05 13:07:06"));
        assert_eq!(picker.apply_text("nonsense").as_deref(), Some("2024-03-05 13:07:06"));
        // An invalid field blocks Apply.
        picker.update_time_input(TimePart::Hour, "25");
        assert!(picker.apply().is_none());
        assert_eq!(picker.validation(), Some(Validation::Invalid));
    }

    #[test]
    fn now_and_clear() {
        // Vue's picker starts a draft at "now" when it has no value (`beginDraft`), and Apply stays
        // enabled for it; clearing the text leaves nothing to apply.
        let mut picker = model(None);
        assert_eq!(picker.text, "2026-11-07 08:09:10");
        assert_eq!(picker.apply(), Some(at(2026, 11, 7, 8, 9, 10)));
        picker.update_text_input("");
        assert!(picker.apply().is_none());
        assert_eq!(picker.validation(), Some(Validation::Invalid));
        // Cancel restores the draft (`resetDraft`).
        picker.reset_draft();
        assert_eq!(picker.text, "2026-11-07 08:09:10");
        assert_eq!(picker.trigger_text("YYYY-MM-DD HH:mm:ss"), "YYYY-MM-DD HH:mm:ss");
    }

    #[test]
    fn month_navigation_wraps_year() {
        let mut picker = model(Some(at(2026, 1, 31, 10, 20, 30)));
        picker.show_previous_month();
        assert_eq!(picker.visible_month, at(2025, 12, 1, 10, 20, 30));
        assert_eq!(picker.focus, Some(at(2025, 12, 31, 10, 20, 30)));
        picker.show_next_month();
        picker.show_next_month();
        assert_eq!(picker.visible_month, at(2026, 2, 1, 10, 20, 30));
        assert_eq!(picker.focus, Some(at(2026, 2, 28, 10, 20, 30)));
        assert_eq!(format_month(picker.visible_month, "en"), "February 2026");
    }

    #[test]
    fn calendar_has_four_to_six_rows() {
        let weeks = build_calendar_weeks(at(2024, 2, 1, 0, 0, 0), "en");
        assert_eq!(weeks.len(), 5);
        assert_eq!(weeks[0][0], at(2024, 1, 28, 0, 0, 0));
        let feb_2026 = build_calendar_weeks(at(2026, 2, 1, 0, 0, 0), "en");
        assert_eq!(feb_2026.len(), 4);
    }
}
