//! The pure text helpers of the Redis value viewer (P5.3 Task 1): blob text, member editability, the copy text
//! and the insert statements of a value, the clipboard-safe escapes and `formatBytes`.
//!
//! Vue: `lib/redis/redisValuePresentation.ts` (`RVP`) and `RedisValueViewer.vue` (`RVV`),
//! `lib/database/serverMetrics.ts:62-67`. `value_size` and `value_preview` are P5.2's (R12) and only re-exported.

use base64::Engine as _;
use dbx_app::redis::{
    RedisBlob, RedisHashItem, RedisListItem, RedisSetItem, RedisStreamEntry, RedisValue, RedisValueData, RedisZsetItem,
};
use dbx_core::db::redis_driver::RedisBlobEncoding;

use crate::explain::js::to_fixed;
pub use crate::redis::create_key::model::{value_preview, value_size};
use crate::widgets::json_editor::source::format_json_source;
use crate::widgets::value_view::text::escape_bytes;
use crate::widgets::value_view::{DetailOptions, ValueDetail};

// ---------------------------------------------------------------------------------------------------------
// Blobs
// ---------------------------------------------------------------------------------------------------------

/// `decodeRedisBlob`: the bytes of a blob; an error for text that is not base64.
pub fn blob_bytes(blob: &RedisBlob) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(blob.raw_base64.as_bytes())
        .map_err(|error| format!("invalid base64: {error}"))
}

/// `redisBlobText` (`RVP:106`): `None` for a `binary` blob and for bytes that are not strict UTF-8. A leading
/// byte order mark is dropped, as `TextDecoder` does.
pub fn blob_text(blob: &RedisBlob) -> Option<String> {
    if blob.encoding == RedisBlobEncoding::Binary {
        return None;
    }
    let bytes = blob_bytes(blob).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    Some(text.strip_prefix('\u{FEFF}').unwrap_or(text).to_string())
}

/// `redisBlobRawText` (`RVP:111`): the text, or the escaped bytes of a binary blob.
pub fn blob_raw_text(blob: &RedisBlob) -> String {
    match blob_text(blob) {
        Some(text) => text,
        None => escape_bytes(&blob_bytes(blob).unwrap_or_default()),
    }
}

/// `formatRedisMemberDetail(blob, options)`: the view-side detail of one blob.
pub fn blob_detail(blob: &RedisBlob, options: DetailOptions) -> ValueDetail {
    ValueDetail::from_blob(blob_bytes(blob).unwrap_or_default(), blob.encoding == RedisBlobEncoding::Binary, options)
}

/// `RedisMemberDetailKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberKind {
    List,
    Set,
    Hash,
    Zset,
    Stream,
}

/// `canEditRedisMemberDetail` (`RVP:87-91`): a stream member never; no value yes; a binary blob no.
pub fn can_edit_member(kind: MemberKind, value: Option<&RedisBlob>) -> bool {
    if kind == MemberKind::Stream {
        return false;
    }
    match value {
        None => true,
        Some(blob) => blob.encoding != RedisBlobEncoding::Binary,
    }
}

// ---------------------------------------------------------------------------------------------------------
// Collections
// ---------------------------------------------------------------------------------------------------------

/// `collectionItems`: the loaded rows of a list, set, hash or zset (the first page, then the pages
/// `load_more` appended).
#[derive(Clone, Default)]
pub enum CollectionItems {
    #[default]
    None,
    List(Vec<RedisListItem>),
    Set(Vec<RedisSetItem>),
    Hash(Vec<RedisHashItem>),
    Zset(Vec<RedisZsetItem>),
}

impl CollectionItems {
    /// `redisValueCollectionItems`.
    pub fn from_value(value: &RedisValue) -> Self {
        match &value.data {
            RedisValueData::List { items, .. } => CollectionItems::List(items.clone()),
            RedisValueData::Set { items, .. } => CollectionItems::Set(items.clone()),
            RedisValueData::Hash { items, .. } => CollectionItems::Hash(items.clone()),
            RedisValueData::Zset { items, .. } => CollectionItems::Zset(items.clone()),
            _ => CollectionItems::None,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            CollectionItems::None => 0,
            CollectionItems::List(items) => items.len(),
            CollectionItems::Set(items) => items.len(),
            CollectionItems::Hash(items) => items.len(),
            CollectionItems::Zset(items) => items.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// `redisValueCollectionTotal`.
pub fn collection_total(value: &RedisValue) -> Option<u64> {
    match &value.data {
        RedisValueData::List { total, .. }
        | RedisValueData::Set { total, .. }
        | RedisValueData::Hash { total, .. }
        | RedisValueData::Zset { total, .. } => Some(*total),
        _ => None,
    }
}

/// `redisValueCollectionScanCursor`.
pub fn collection_scan_cursor(value: &RedisValue) -> Option<u64> {
    match &value.data {
        RedisValueData::List { scan_cursor, .. }
        | RedisValueData::Set { scan_cursor, .. }
        | RedisValueData::Hash { scan_cursor, .. }
        | RedisValueData::Zset { scan_cursor, .. } => *scan_cursor,
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------------------
// Copy text
// ---------------------------------------------------------------------------------------------------------

/// `JSON.stringify(value, null, 2)` of a string list.
fn pretty(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// `redisValueCopyText` (`RVP:520-570`). `stream` are the entries the stream body holds (Vue's `copyValue`
/// swaps them into the value before the call).
pub fn value_copy_text(value: &RedisValue, items: &CollectionItems, stream: &[RedisStreamEntry]) -> String {
    use serde_json::{json, Value};
    match (&value.data, items) {
        (RedisValueData::String { content, .. }, _) => blob_raw_text(content),
        (RedisValueData::Json { value: raw }, _) => format_json_source(raw, Some(2)).unwrap_or_else(|_| raw.clone()),
        (RedisValueData::List { .. }, CollectionItems::List(items)) => {
            pretty(&Value::Array(items.iter().map(|item| Value::String(blob_raw_text(&item.value))).collect()))
        }
        (RedisValueData::Set { .. }, CollectionItems::Set(items)) => {
            pretty(&Value::Array(items.iter().map(|item| Value::String(blob_raw_text(&item.member))).collect()))
        }
        (RedisValueData::Hash { .. }, CollectionItems::Hash(items)) => pretty(&Value::Array(
            items
                .iter()
                .map(|item| json!({ "field": blob_raw_text(&item.field), "value": blob_raw_text(&item.value) }))
                .collect(),
        )),
        (RedisValueData::Zset { .. }, CollectionItems::Zset(items)) => pretty(&Value::Array(
            items.iter().map(|item| json!({ "score": item.score, "member": blob_raw_text(&item.member) })).collect(),
        )),
        // The collection of the wrong shape (a body that has not been told about its page yet): no rows.
        (RedisValueData::List { .. } | RedisValueData::Set { .. } | RedisValueData::Hash { .. } | RedisValueData::Zset { .. }, _) => {
            "[]".to_string()
        }
        (RedisValueData::Stream { .. }, _) => pretty(&Value::Array(
            stream
                .iter()
                .map(|entry| {
                    json!({
                        "id": entry.id,
                        "fields": entry.fields.iter().map(|f| json!({ "field": f.field, "value": f.value })).collect::<Vec<_>>(),
                    })
                })
                .collect(),
        )),
        (RedisValueData::Unknown, _) => pretty(&json!({ "kind": "unknown" })),
    }
}

/// A cheap upper estimate of the characters [`value_copy_text`] and [`insert_statements`] build (the base64 length
/// of every blob, no decoding): the viewer sends a copy above 256,000 to the background executor.
pub fn copy_payload_len(value: &RedisValue, items: &CollectionItems, stream: &[RedisStreamEntry]) -> usize {
    let blob = |blob: &RedisBlob| blob.raw_base64.len();
    let rows = match items {
        CollectionItems::None => 0,
        CollectionItems::List(items) => items.iter().map(|item| blob(&item.value)).sum(),
        CollectionItems::Set(items) => items.iter().map(|item| blob(&item.member)).sum(),
        CollectionItems::Hash(items) => items.iter().map(|item| blob(&item.field) + blob(&item.value)).sum(),
        CollectionItems::Zset(items) => items.iter().map(|item| blob(&item.member) + item.score.len()).sum(),
    };
    let entries: usize = stream
        .iter()
        .map(|entry| entry.id.len() + entry.fields.iter().map(|f| f.field.len() + f.value.len()).sum::<usize>())
        .sum();
    let own = match &value.data {
        RedisValueData::String { content, .. } => blob(content),
        RedisValueData::Json { value: raw } => raw.len(),
        _ => 0,
    };
    rows + entries + own
}

/// `escapeRedisArg` (`RVV:1752`).
pub fn escape_redis_arg(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `generateInsertStatements` (`RVV:1770-1845`): the commands that rebuild the value, `None` when a member is
/// binary (it has no text to write) or the kind has no statement.
pub fn insert_statements(value: &RedisValue, items: &CollectionItems, stream: &[RedisStreamEntry]) -> Option<String> {
    let key = &value.key_display;
    let arg = escape_redis_arg;
    let mut commands: Vec<String> = Vec::new();
    if let Some(total) = collection_total(value) {
        if total > items.len() as u64 {
            commands.push(format!("-- Note: Only {} of {} items included", items.len(), total));
        }
    }
    match (&value.data, items) {
        (RedisValueData::String { content, .. }, _) => {
            let text = blob_text(content)?;
            commands.push(format!("SET {} {}", arg(key), arg(&text)));
        }
        (RedisValueData::Json { value: raw }, _) => commands.push(format!("JSON.SET {} $ {}", arg(key), arg(raw))),
        (RedisValueData::List { .. }, CollectionItems::List(items)) => {
            let texts: Option<Vec<String>> = items.iter().map(|item| blob_text(&item.value).map(|t| arg(&t))).collect();
            commands.push(format!("RPUSH {} {}", arg(key), texts?.join(" ")));
        }
        (RedisValueData::Set { .. }, CollectionItems::Set(items)) => {
            let texts: Option<Vec<String>> =
                items.iter().map(|item| blob_text(&item.member).map(|t| arg(&t))).collect();
            commands.push(format!("SADD {} {}", arg(key), texts?.join(" ")));
        }
        (RedisValueData::Zset { .. }, CollectionItems::Zset(items)) => {
            let pairs: Option<Vec<String>> = items
                .iter()
                .map(|item| blob_text(&item.member).map(|m| format!("{} {}", item.score, arg(&m))))
                .collect();
            commands.push(format!("ZADD {} {}", arg(key), pairs?.join(" ")));
        }
        (RedisValueData::Hash { .. }, CollectionItems::Hash(items)) => {
            let pairs: Option<Vec<String>> = items
                .iter()
                .map(|item| {
                    let field = blob_text(&item.field)?;
                    let text = blob_text(&item.value)?;
                    Some(format!("{} {}", arg(&field), arg(&text)))
                })
                .collect();
            commands.push(format!("HSET {} {}", arg(key), pairs?.join(" ")));
            for item in items {
                if let (Some(field), Some(ttl)) = (blob_text(&item.field), item.field_ttl) {
                    if ttl > 0 {
                        commands.push(format!("HEXPIRE {} {} FIELDS 1 {}", arg(key), ttl, arg(&field)));
                    }
                }
            }
        }
        (RedisValueData::Stream { .. }, _) => {
            for entry in stream {
                let fields: Vec<String> =
                    entry.fields.iter().map(|f| format!("{} {}", arg(&f.field), arg(&f.value))).collect();
                commands.push(format!("XADD {} * {}", arg(key), fields.join(" ")));
            }
        }
        _ => return None,
    }
    if value.ttl > 0 {
        commands.push(format!("EXPIRE {} {}", arg(key), value.ttl));
    }
    Some(commands.join("\n"))
}

/// `redisClipboardSafeText` (`RVP:408-424`): tab, line feeds and printable characters stay, every other
/// control character (`\p{Cc}`) becomes `\xNN` or `\u{N}`.
pub fn clipboard_safe_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\n' | '\r' | '\t') || !ch.is_control() {
            out.push(ch);
            continue;
        }
        let code = ch as u32;
        if code <= 0xff {
            out.push_str(&format!("\\x{code:02x}"));
        } else {
            out.push_str(&format!("\\u{{{code:x}}}"));
        }
    }
    out
}

/// One member as the copy helpers see it: a blob (`redisBlobRawText`) or a plain string (a stream field).
#[derive(Clone, Copy)]
pub enum Member<'a> {
    Blob(&'a RedisBlob),
    Text(&'a str),
}

/// `redisMemberCopyText` (`RVP:379`).
pub fn member_copy_text(member: Member<'_>) -> String {
    let text = match member {
        Member::Blob(blob) => blob_raw_text(blob),
        Member::Text(text) => text.to_string(),
    };
    clipboard_safe_text(&text)
}

/// `RedisHashRowCopyTarget`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashCopyTarget {
    Field,
    Value,
    FieldValue,
}

/// `redisHashRowCopyText` (`RVP:395-405`): a field and a value joined by a tab paste as two spreadsheet columns.
pub fn hash_row_copy_text(field: Member<'_>, value: Member<'_>, target: HashCopyTarget) -> String {
    match target {
        HashCopyTarget::Value => member_copy_text(value),
        HashCopyTarget::Field => member_copy_text(field),
        HashCopyTarget::FieldValue => format!("{}\t{}", member_copy_text(field), member_copy_text(value)),
    }
}

// ---------------------------------------------------------------------------------------------------------
// formatBytes
// ---------------------------------------------------------------------------------------------------------

const BYTE_UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

/// `formatBytes` (`serverMetrics.ts:62-67`, R14): `0 B` for 0, one decimal from the KB up, `toFixed` rounding.
pub fn format_bytes(value: u64) -> String {
    if value == 0 {
        return "0 B".to_string();
    }
    let value = value as f64;
    let exponent = ((value.ln() / 1024f64.ln()).floor().max(0.0) as usize).min(BYTE_UNITS.len() - 1);
    let scaled = value / 1024f64.powi(exponent as i32);
    format!("{} {}", to_fixed(scaled, if exponent == 0 { 0 } else { 1 }), BYTE_UNITS[exponent])
}

#[cfg(test)]
mod tests {
    use dbx_app::redis::RedisStreamField;

    use super::*;

    fn blob(text: &str) -> RedisBlob {
        RedisBlob {
            raw_base64: base64::engine::general_purpose::STANDARD.encode(text.as_bytes()),
            encoding: RedisBlobEncoding::Utf8,
        }
    }

    fn binary(bytes: &[u8]) -> RedisBlob {
        RedisBlob {
            raw_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
            encoding: RedisBlobEncoding::Binary,
        }
    }

    fn value(ttl: i64, data: RedisValueData) -> RedisValue {
        let redis_type = match &data {
            RedisValueData::String { .. } => "string",
            RedisValueData::Json { .. } => "ReJSON-RL",
            RedisValueData::List { .. } => "list",
            RedisValueData::Set { .. } => "set",
            RedisValueData::Hash { .. } => "hash",
            RedisValueData::Zset { .. } => "zset",
            RedisValueData::Stream { .. } => "stream",
            RedisValueData::Unknown => "unknown",
        };
        RedisValue { key_display: "k\\1".into(), key_raw: "azEx".into(), ttl, redis_type: redis_type.into(), data }
    }

    fn string_value(text: &str, ttl: i64) -> RedisValue {
        value(ttl, RedisValueData::String { content: blob(text), total_bytes: None, truncated: false })
    }

    #[test]
    fn view_text_helpers_match_vue() {
        // String: raw text; the escape of a binary blob.
        let s = string_value("a\"b", 100);
        assert_eq!(value_copy_text(&s, &CollectionItems::None, &[]), "a\"b");
        assert_eq!(blob_raw_text(&binary(&[0x61, 0x5c, 0xff, 0x0a])), "a\\\\\\xff\\x0a");
        assert_eq!(
            insert_statements(&s, &CollectionItems::None, &[]).unwrap(),
            "SET \"k\\\\1\" \"a\\\"b\"\nEXPIRE \"k\\\\1\" 100"
        );
        // Json: formatted copy, `JSON.SET key $ "raw"`.
        let json = value(-1, RedisValueData::Json { value: "{\"a\":1}".into() });
        assert_eq!(value_copy_text(&json, &CollectionItems::None, &[]), "{\n  \"a\": 1\n}");
        assert_eq!(
            insert_statements(&json, &CollectionItems::None, &[]).unwrap(),
            "JSON.SET \"k\\\\1\" $ \"{\\\"a\\\":1}\""
        );
        // List, set, zset, hash (+ HEXPIRE per field with a positive field ttl), stream.
        let list = value(
            -1,
            RedisValueData::List {
                items: vec![RedisListItem { index: 0, value: blob("x") }, RedisListItem { index: 1, value: blob("y") }],
                total: 2,
                scan_cursor: None,
            },
        );
        let items = CollectionItems::from_value(&list);
        assert_eq!(value_copy_text(&list, &items, &[]), "[\n  \"x\",\n  \"y\"\n]");
        assert_eq!(insert_statements(&list, &items, &[]).unwrap(), "RPUSH \"k\\\\1\" \"x\" \"y\"");
        let set = value(
            -1,
            RedisValueData::Set { items: vec![RedisSetItem { member: blob("m") }], total: 1, scan_cursor: None },
        );
        assert_eq!(insert_statements(&set, &CollectionItems::from_value(&set), &[]).unwrap(), "SADD \"k\\\\1\" \"m\"");
        let zset = value(
            5,
            RedisValueData::Zset {
                items: vec![RedisZsetItem { score: "1.5".into(), member: blob("m") }],
                total: 1,
                scan_cursor: None,
            },
        );
        let zitems = CollectionItems::from_value(&zset);
        assert_eq!(
            value_copy_text(&zset, &zitems, &[]),
            "[\n  {\n    \"score\": \"1.5\",\n    \"member\": \"m\"\n  }\n]"
        );
        assert_eq!(insert_statements(&zset, &zitems, &[]).unwrap(), "ZADD \"k\\\\1\" 1.5 \"m\"\nEXPIRE \"k\\\\1\" 5");
        let hash = value(
            -1,
            RedisValueData::Hash {
                items: vec![
                    RedisHashItem { field: blob("f"), value: blob("v"), field_ttl: Some(30) },
                    RedisHashItem { field: blob("g"), value: blob("w"), field_ttl: Some(-1) },
                    RedisHashItem { field: blob("h"), value: blob("z"), field_ttl: None },
                ],
                total: 3,
                scan_cursor: None,
            },
        );
        assert_eq!(
            insert_statements(&hash, &CollectionItems::from_value(&hash), &[]).unwrap(),
            "HSET \"k\\\\1\" \"f\" \"v\" \"g\" \"w\" \"h\" \"z\"\nHEXPIRE \"k\\\\1\" 30 FIELDS 1 \"f\""
        );
        let entries = vec![RedisStreamEntry {
            id: "1-0".into(),
            fields: vec![RedisStreamField { field: "a".into(), value: "b".into() }],
        }];
        let stream = value(-1, RedisValueData::Stream { entries: entries.clone(), total: Some(1), next_cursor: None });
        assert_eq!(
            insert_statements(&stream, &CollectionItems::None, &entries).unwrap(),
            "XADD \"k\\\\1\" * \"a\" \"b\""
        );
        assert_eq!(
            value_copy_text(&stream, &CollectionItems::None, &entries),
            "[\n  {\n    \"id\": \"1-0\",\n    \"fields\": [\n      {\n        \"field\": \"a\",\n        \"value\": \"b\"\n      }\n    ]\n  }\n]"
        );
        let unknown = value(-1, RedisValueData::Unknown);
        assert_eq!(value_copy_text(&unknown, &CollectionItems::None, &[]), "{\n  \"kind\": \"unknown\"\n}");
        assert!(insert_statements(&unknown, &CollectionItems::None, &[]).is_none());
        // Clipboard escapes and the hash row targets.
        assert_eq!(clipboard_safe_text("a\0b\u{7}\u{85}\tc\nd"), "a\\x00b\\x07\\x85\tc\nd");
        assert_eq!(clipboard_safe_text("\u{200b}"), "\u{200b}");
        let (f, v) = (blob("f"), binary(&[0, 1]));
        assert_eq!(hash_row_copy_text(Member::Blob(&f), Member::Blob(&v), HashCopyTarget::FieldValue), "f\t\\x00\\x01");
        assert_eq!(hash_row_copy_text(Member::Blob(&f), Member::Blob(&v), HashCopyTarget::Field), "f");
        assert_eq!(member_copy_text(Member::Text("a\u{1}")), "a\\x01");
    }

    #[test]
    fn insert_statement_is_none_for_binary_member() {
        let list = value(
            -1,
            RedisValueData::List {
                items: vec![RedisListItem { index: 0, value: binary(&[0xff, 0xfe]) }],
                total: 1,
                scan_cursor: None,
            },
        );
        assert!(insert_statements(&list, &CollectionItems::from_value(&list), &[]).is_none());
        let string =
            value(-1, RedisValueData::String { content: binary(&[0xff]), total_bytes: None, truncated: false });
        assert!(insert_statements(&string, &CollectionItems::None, &[]).is_none());
        // A utf8-tagged blob with invalid bytes has no text either.
        let bad = RedisBlob { raw_base64: "/w==".into(), encoding: RedisBlobEncoding::Utf8 };
        assert!(blob_text(&bad).is_none());
    }

    #[test]
    fn insert_statement_notes_partial_page() {
        let set = value(
            -1,
            RedisValueData::Set { items: vec![RedisSetItem { member: blob("m") }], total: 5, scan_cursor: Some(7) },
        );
        let text = insert_statements(&set, &CollectionItems::from_value(&set), &[]).unwrap();
        assert_eq!(text, "-- Note: Only 1 of 5 items included\nSADD \"k\\\\1\" \"m\"");
    }

    #[test]
    fn format_bytes_matches_vue() {
        let cases: [(u64, &str); 12] = [
            (0, "0 B"),
            (1, "1 B"),
            (1023, "1023 B"),
            (1024, "1.0 KB"),
            (1280, "1.3 KB"),
            (1536, "1.5 KB"),
            (1048575, "1024.0 KB"),
            (1048576, "1.0 MB"),
            (5 * 1024 * 1024, "5.0 MB"),
            (1073741824, "1.0 GB"),
            (1099511627776, "1.0 TB"),
            (2 * 1099511627776 * 1024, "2048.0 TB"),
        ];
        for (input, expected) in cases {
            assert_eq!(format_bytes(input), expected, "{input}");
        }
    }

    #[test]
    fn members_edit_rules() {
        assert!(can_edit_member(MemberKind::Hash, None));
        assert!(can_edit_member(MemberKind::List, Some(&blob("x"))));
        assert!(!can_edit_member(MemberKind::Zset, Some(&binary(&[1]))));
        assert!(!can_edit_member(MemberKind::Stream, None));
    }
}
