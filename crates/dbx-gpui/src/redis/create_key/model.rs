//! The pure state of the Create key dialog and its write plan (`RedisKeyBrowser.vue:2004-2260`), and the list
//! record of a written key (`redisValueSize` / `redisValuePreview`, `lib/redis/redisValuePresentation.ts:459-520`).
//!
//! `record_from_value`, `value_size` and `value_preview` are the one implementation of the list metadata of a
//! `RedisValue`: P5.3 re-exports them from its `V:model.rs`.

use std::sync::Arc;

use base64::Engine as _;
use dbx_app::redis::{RedisBlob, RedisValue, RedisValueData};
use dbx_core::db::redis_driver::RedisBlobEncoding;

use super::help::CreateKeyType;
use crate::redis::backend::KeyWrite;
use crate::redis::expiry::ExpiryMode;
use crate::redis::keylist::pattern::js_trim;
use crate::redis::keylist::KeyRecord;
use crate::widgets::date_time_picker::LocalDateTime;
use crate::widgets::value_view::text::escape_bytes;

/// `previewText`: the preview is cut to this many UTF-16 code units (JS `length`), then `…`.
pub const MAX_PREVIEW_UNITS: usize = 160;

/// One row of the entries area (`CreateKeyEntry`).
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: u32,
    pub value: String,
    pub field: String,
    /// `"0"` for a new entry.
    pub score: String,
}

impl std::fmt::Debug for Entry {
    /// The id and the text lengths only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry")
            .field("id", &self.id)
            .field("value_len", &self.value.len())
            .field("field_len", &self.field.len())
            .finish_non_exhaustive()
    }
}

/// What `change_type` asks of the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeChange {
    /// Ignored: a create is running or part of the key is already written.
    Ignored,
    /// The type changed; nothing else to do.
    Changed,
    /// JSON was chosen: ask the server whether the module exists, then report back with the generation.
    CheckJson { generation: u64 },
}

/// The dialog's form (`createKey*` refs).
#[derive(Clone)]
pub struct CreateKeyForm {
    pub name: String,
    pub ty: CreateKeyType,
    pub value: String,
    pub field: String,
    pub score: String,
    pub raw_mode: bool,
    /// `"*"`.
    pub entry_id: String,
    pub entries: Vec<Entry>,
    pub expiry: ExpiryMode,
    pub ttl: String,
    pub expire_at: Option<LocalDateTime>,
    pub error: String,
    pub partially_written: bool,
    /// `creatingKey`.
    pub creating: bool,
    /// `checkingJsonModule`.
    pub checking_json: bool,
    /// `jsonModuleAvailable`: `None` until the check answered.
    pub json_module: Option<bool>,
    json_generation: u64,
    next_entry_id: u32,
}

impl std::fmt::Debug for CreateKeyForm {
    /// The type, flags and counts: never the name, value, field, score or entries.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateKeyForm")
            .field("ty", &self.ty)
            .field("has_name", &!self.name.is_empty())
            .field("entries", &self.entries.len())
            .field("creating", &self.creating)
            .field("partially_written", &self.partially_written)
            .finish_non_exhaustive()
    }
}

impl Default for CreateKeyForm {
    fn default() -> Self {
        CreateKeyForm::new("")
    }
}

impl CreateKeyForm {
    /// `resetCreateKeyForm` + the initial name.
    pub fn new(name: &str) -> Self {
        let mut form = CreateKeyForm {
            name: name.to_string(),
            ty: CreateKeyType::String,
            value: String::new(),
            field: String::new(),
            score: "0".into(),
            raw_mode: false,
            entry_id: "*".into(),
            entries: Vec::new(),
            expiry: ExpiryMode::None,
            ttl: String::new(),
            expire_at: None,
            error: String::new(),
            partially_written: false,
            creating: false,
            checking_json: false,
            json_module: None,
            json_generation: 0,
            next_entry_id: 0,
        };
        form.reset_entries();
        form
    }

    fn make_entry(&mut self) -> Entry {
        let id = self.next_entry_id;
        self.next_entry_id += 1;
        Entry { id, value: String::new(), field: String::new(), score: "0".into() }
    }

    /// `resetEntries`.
    pub fn reset_entries(&mut self) {
        let entry = self.make_entry();
        self.entries = vec![entry];
    }

    /// `addEntry`.
    pub fn add_entry(&mut self) {
        let entry = self.make_entry();
        self.entries.push(entry);
    }

    /// `removeEntry`: never below one row.
    pub fn remove_entry(&mut self, ix: usize) {
        if self.entries.len() > 1 && ix < self.entries.len() {
            self.entries.remove(ix);
        }
    }

    /// `removeWrittenCreateKeyEntry`.
    pub fn remove_written(&mut self, id: u32) {
        self.entries.retain(|entry| entry.id != id);
    }

    /// A structured entry was written: the name and type lock and the row leaves the form.
    pub fn mark_written(&mut self, id: u32) {
        self.partially_written = true;
        self.remove_written(id);
    }

    /// `onCreateKeyTypeChange`: ignored while creating or partially written; otherwise the raw toggle, the
    /// entries and the module check reset, and JSON starts its check.
    pub fn change_type(&mut self, ty: CreateKeyType) -> TypeChange {
        if self.creating || self.partially_written {
            return TypeChange::Ignored;
        }
        self.ty = ty;
        self.raw_mode = false;
        self.json_module = None;
        self.checking_json = false;
        self.json_generation += 1;
        self.reset_entries();
        self.error.clear();
        if ty == CreateKeyType::Json {
            self.checking_json = true;
            return TypeChange::CheckJson { generation: self.json_generation };
        }
        TypeChange::Changed
    }

    /// The module check answered. A late answer of an older type choice is dropped (false). `message` is the
    /// translated `redis.jsonModuleNotAvailable`; it is shown when the module is missing or the check failed.
    pub fn json_check_done(&mut self, generation: u64, available: bool, message: &str) -> bool {
        if generation != self.json_generation || self.ty != CreateKeyType::Json {
            return false;
        }
        self.json_module = Some(available);
        if !available {
            self.error = message.to_string();
        }
        self.checking_json = false;
        true
    }

    /// The Create button's disabled state: `creatingKey || checkingJsonModule || (json && jsonModuleAvailable !== true)`.
    pub fn submit_disabled(&self) -> bool {
        self.creating || self.checking_json || (self.ty == CreateKeyType::Json && self.json_module != Some(true))
    }

    /// `createKeyName.trim()`.
    pub fn trimmed_name(&self) -> &str {
        js_trim(&self.name)
    }

    /// Whether the entries area is shown: `type != string && type != json && !rawMode`.
    pub fn shows_entries(&self) -> bool {
        !matches!(self.ty, CreateKeyType::String | CreateKeyType::Json) && !self.raw_mode
    }

    /// Whether the value textarea is shown: string, json or raw mode.
    pub fn shows_value_area(&self) -> bool {
        matches!(self.ty, CreateKeyType::String | CreateKeyType::Json) || self.raw_mode
    }

    /// Whether the raw toggle is shown: not for string, stream or json.
    pub fn shows_raw_toggle(&self) -> bool {
        !matches!(self.ty, CreateKeyType::String | CreateKeyType::Stream | CreateKeyType::Json)
    }

    /// The error when nothing was written: `redis.fieldRequired` for hash and stream, else `redis.valueRequired`.
    pub fn nothing_written_key(&self) -> &'static str {
        match self.ty {
            CreateKeyType::Hash | CreateKeyType::Stream => "redis.fieldRequired",
            _ => "redis.valueRequired",
        }
    }

    /// Whether the writes are the structured entry loop (`writingStructuredEntries`).
    pub fn is_structured(&self) -> bool {
        !(matches!(self.ty, CreateKeyType::String | CreateKeyType::Json) || self.raw_mode)
    }

    /// The ordered writes of `createRedisKey` (`RKB:2158-2260`), each with the entry it comes from (`None` for a
    /// single value and for the stream's one XADD, which keeps its rows).
    ///
    /// A single value (string, json or raw mode) is sent as typed, without checks: a raw hash sends `field` even
    /// when blank, a raw list or set an empty value, a raw zset `parseFloat(score || "0")` (NaN included).
    /// Structured: hash = entries with a non-blank field (sent untrimmed); list and set = entries with a
    /// non-empty value; zset = a non-empty value and a score that is not NaN (blank = 0); stream = one XADD of
    /// every entry with a non-blank field (trimmed), id = the trimmed entry id or `*`.
    pub fn plan_writes(&self, key_raw: &str) -> Vec<(Option<u32>, KeyWrite)> {
        let key_raw = key_raw.to_string();
        if !self.is_structured() {
            let write = match self.ty {
                CreateKeyType::String => KeyWrite::SetString { key_raw, value: self.value.clone() },
                CreateKeyType::Json => KeyWrite::JsonSet { key_raw, value: self.value.clone() },
                CreateKeyType::Hash => {
                    KeyWrite::HashSet { key_raw, field: self.field.clone(), value: self.value.clone() }
                }
                CreateKeyType::List => KeyWrite::ListPush { key_raw, value: self.value.clone() },
                CreateKeyType::Set => KeyWrite::SetAdd { key_raw, member: self.value.clone() },
                CreateKeyType::Zset => KeyWrite::Zadd {
                    key_raw,
                    member: self.value.clone(),
                    score: js_parse_float(score_text(&self.score)),
                },
                // The raw toggle is not offered for a stream: Vue writes nothing in this case.
                CreateKeyType::Stream => return Vec::new(),
            };
            return vec![(None, write)];
        }
        match self.ty {
            CreateKeyType::Hash => self
                .entries
                .iter()
                .filter(|entry| !js_trim(&entry.field).is_empty())
                .map(|entry| {
                    (
                        Some(entry.id),
                        KeyWrite::HashSet {
                            key_raw: key_raw.clone(),
                            field: entry.field.clone(),
                            value: entry.value.clone(),
                        },
                    )
                })
                .collect(),
            CreateKeyType::List => self
                .entries
                .iter()
                .filter(|entry| !entry.value.is_empty())
                .map(|entry| {
                    (Some(entry.id), KeyWrite::ListPush { key_raw: key_raw.clone(), value: entry.value.clone() })
                })
                .collect(),
            CreateKeyType::Set => self
                .entries
                .iter()
                .filter(|entry| !entry.value.is_empty())
                .map(|entry| {
                    (Some(entry.id), KeyWrite::SetAdd { key_raw: key_raw.clone(), member: entry.value.clone() })
                })
                .collect(),
            CreateKeyType::Zset => self
                .entries
                .iter()
                .filter(|entry| !entry.value.is_empty())
                .filter_map(|entry| {
                    let score = js_parse_float(score_text(&entry.score));
                    (!score.is_nan()).then(|| {
                        (
                            Some(entry.id),
                            KeyWrite::Zadd { key_raw: key_raw.clone(), member: entry.value.clone(), score },
                        )
                    })
                })
                .collect(),
            CreateKeyType::Stream => {
                let fields: Vec<(String, String)> = self
                    .entries
                    .iter()
                    .filter(|entry| !js_trim(&entry.field).is_empty())
                    .map(|entry| (js_trim(&entry.field).to_string(), entry.value.clone()))
                    .collect();
                if fields.is_empty() {
                    return Vec::new();
                }
                let entry_id = match js_trim(&self.entry_id) {
                    "" => "*".to_string(),
                    id => id.to_string(),
                };
                vec![(None, KeyWrite::StreamAdd { key_raw, entry_id, fields })]
            }
            CreateKeyType::String | CreateKeyType::Json => Vec::new(),
        }
    }
}

/// `entry.score || "0"`.
fn score_text(score: &str) -> &str {
    if score.is_empty() {
        "0"
    } else {
        score
    }
}

fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

/// `Number.parseFloat`: the longest decimal literal at the start (after white space), `NaN` when there is none.
pub fn js_parse_float(text: &str) -> f64 {
    let text = text.trim_start_matches(is_js_space);
    let bytes = text.as_bytes();
    let mut i = 0;
    let negative = match bytes.first() {
        Some(b'-') => {
            i = 1;
            true
        }
        Some(b'+') => {
            i = 1;
            false
        }
        _ => false,
    };
    if text[i..].starts_with("Infinity") {
        return if negative { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let digits = |from: usize| bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let int_digits = digits(i);
    let mut end = i + int_digits;
    let mut frac_digits = 0;
    if bytes.get(end) == Some(&b'.') {
        frac_digits = digits(end + 1);
        if int_digits > 0 || frac_digits > 0 {
            end += 1 + frac_digits;
        }
    }
    if int_digits == 0 && frac_digits == 0 {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exp = end + 1;
        if matches!(bytes.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        let exp_digits = digits(exp);
        if exp_digits > 0 {
            end = exp + exp_digits;
        }
    }
    text[..end].parse::<f64>().unwrap_or(f64::NAN)
}

// ---------------------------------------------------------------------------------------------------------
// The list record of a written key
// ---------------------------------------------------------------------------------------------------------

/// `redisBlobRawText`: the UTF-8 text of a utf8 blob that decodes strictly, else the escaped bytes.
fn blob_text(blob: &RedisBlob) -> String {
    let bytes = base64::engine::general_purpose::STANDARD.decode(blob.raw_base64.as_bytes()).unwrap_or_default();
    if blob.encoding == RedisBlobEncoding::Utf8 {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            // `TextDecoder` drops one leading byte order mark.
            return text.strip_prefix('\u{FEFF}').unwrap_or(text).to_string();
        }
    }
    escape_bytes(&bytes)
}

fn blob_len(blob: &RedisBlob) -> u64 {
    base64::engine::general_purpose::STANDARD.decode(blob.raw_base64.as_bytes()).map_or(0, |bytes| bytes.len() as u64)
}

/// `redisValueSize`: a string's `total_bytes` or decoded length, a JSON document's UTF-8 length, a
/// collection's `total`, a stream's `total` or entry count.
pub fn value_size(value: &RedisValue) -> u64 {
    match &value.data {
        RedisValueData::String { content, total_bytes, .. } => total_bytes.unwrap_or_else(|| blob_len(content)),
        RedisValueData::Json { value } => value.len() as u64,
        RedisValueData::List { total, .. }
        | RedisValueData::Set { total, .. }
        | RedisValueData::Hash { total, .. }
        | RedisValueData::Zset { total, .. } => *total,
        RedisValueData::Stream { entries, total, .. } => total.unwrap_or(entries.len() as u64),
        RedisValueData::Unknown => 0,
    }
}

/// `previewText`: runs of white space become one space, trimmed, cut at 160 UTF-16 units plus `…`.
fn preview_text(text: &str) -> String {
    let mut single = String::new();
    let mut in_space = false;
    for c in text.chars() {
        if is_js_space(c) {
            in_space = true;
        } else {
            if in_space {
                single.push(' ');
            }
            in_space = false;
            single.push(c);
        }
    }
    // A leading run of spaces is dropped by the trim, a trailing one by never being flushed.
    let single = single.trim_start_matches(' ');
    if single.encode_utf16().count() <= MAX_PREVIEW_UNITS {
        return single.to_string();
    }
    let mut out = String::new();
    let mut units = 0;
    for c in single.chars() {
        units += c.len_utf16();
        // A pair that straddles the cut would be half a character; JS keeps the lone surrogate, we drop it.
        if units > MAX_PREVIEW_UNITS {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

/// `redisValuePreview`: the first item as one line of text.
pub fn value_preview(value: &RedisValue) -> String {
    match &value.data {
        RedisValueData::String { content, .. } => preview_text(&blob_text(content)),
        RedisValueData::Json { value } => preview_text(value),
        RedisValueData::List { items, .. } => {
            items.first().map_or(String::new(), |item| preview_text(&blob_text(&item.value)))
        }
        RedisValueData::Set { items, .. } => {
            items.first().map_or(String::new(), |item| preview_text(&blob_text(&item.member)))
        }
        RedisValueData::Hash { items, .. } => items.first().map_or(String::new(), |item| {
            preview_text(&format!("{} {}", blob_text(&item.field), blob_text(&item.value)))
        }),
        RedisValueData::Zset { items, .. } => items
            .first()
            .map_or(String::new(), |item| preview_text(&format!("{} {}", item.score, blob_text(&item.member)))),
        RedisValueData::Stream { entries, .. } => entries.first().map_or(String::new(), |entry| {
            let joined: Vec<String> = entry.fields.iter().map(|f| format!("{} {}", f.field, f.value)).collect();
            preview_text(&joined.join(" "))
        }),
        RedisValueData::Unknown => String::new(),
    }
}

/// `upsertCreatedKey`'s `keyInfo`: what the list row of a written key shows.
pub fn record_from_value(value: &RedisValue) -> KeyRecord {
    KeyRecord {
        key_raw: Arc::from(value.key_raw.as_str()),
        display: Arc::from(value.key_display.as_str()),
        key_type: Arc::from(value.redis_type.as_str()),
        ttl: value.ttl,
        size: value_size(value),
        preview: Arc::from(value_preview(value).as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_float_reads_a_prefix() {
        assert_eq!(js_parse_float("1.5x"), 1.5);
        assert_eq!(js_parse_float("1e3"), 1000.0);
        assert_eq!(js_parse_float("  -2"), -2.0);
        assert_eq!(js_parse_float(".5"), 0.5);
        assert_eq!(js_parse_float("5."), 5.0);
        assert_eq!(js_parse_float("1e"), 1.0);
        assert_eq!(js_parse_float("-Infinityx"), f64::NEG_INFINITY);
        assert!(js_parse_float("").is_nan());
        assert!(js_parse_float(" ").is_nan());
        assert!(js_parse_float("abc").is_nan());
        assert!(js_parse_float(".").is_nan());
        assert!(js_parse_float("+").is_nan());
    }

    #[test]
    fn preview_collapses_white_space() {
        assert_eq!(preview_text("  a \n\t b  "), "a b");
        assert_eq!(preview_text(""), "");
    }
}

/// `isRedisMissingKeyError`: `/^Redis(?:JSON)? key no longer exists(?:;|$)/`.
pub fn is_missing_key_error(message: &str) -> bool {
    let Some(rest) = message.strip_prefix("Redis") else { return false };
    let rest = rest.strip_prefix("JSON").unwrap_or(rest);
    match rest.strip_prefix(" key no longer exists") {
        Some(tail) => tail.is_empty() || tail.starts_with(';'),
        None => false,
    }
}
