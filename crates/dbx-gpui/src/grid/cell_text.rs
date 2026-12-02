//! Display text for one result cell, matching the Vue data grid.

use gpui_kit::SharedString;
use serde_json::Value;

use super::compact::CellRef;

/// Longest cell text the grid renders, in chars (plus the "..." suffix)
/// (`DATA_GRID_CELL_DISPLAY_MAX_LENGTH`, `lib/dataGrid/cellValue.ts:3`).
pub const CELL_MAX_CHARS: usize = 256;

/// `SQLSERVER_DATA_GRID_CELL_DISPLAY_MAX_LENGTH` (`lib/dataGrid/cellValue.ts:4`).
pub const SQLSERVER_CELL_MAX_CHARS: usize = 8_000;

/// The cap `formatCell` passes to `limitDataGridCellDisplay` (`DG:6205, 6220`): 8,000 chars when
/// the grid's `resolvedDatabaseType` is `sqlserver`, else 256. The search text uses the same
/// display text (`rowLowerTextCache` over `formatCellCached`, `DG:1019, 6168`).
pub fn cell_max_chars(db_type: Option<dbx_core::models::connection::DatabaseType>) -> usize {
    match db_type {
        Some(dbx_core::models::connection::DatabaseType::SqlServer) => SQLSERVER_CELL_MAX_CHARS,
        _ => CELL_MAX_CHARS,
    }
}

/// Display text for a cell when the column type is unknown.
pub fn cell_text(value: &Value, max_chars: usize) -> SharedString {
    cell_text_for_column(value, None, max_chars)
}

/// Display text for a cell; `column_type` enables the binary-column rules.
///
/// Rules follow apps/desktop/src/lib/dataGrid/cellValue.ts (`displayCellValue`,
/// `firstLineCellDisplayValue`) and binaryCellDownload.ts (`binaryCellDisplayText`).
/// Binary-typed cells scan the full hex text (bounded upstream by dbx-core's hex
/// truncation) before capping; all other values are capped at `max_chars`.
pub fn cell_text_for_column(value: &Value, column_type: Option<&str>, max_chars: usize) -> SharedString {
    match value {
        Value::Null => SharedString::new_static("NULL"),
        Value::Bool(true) => SharedString::new_static("true"),
        Value::Bool(false) => SharedString::new_static("false"),
        Value::Number(number) => capped(&js_number_text(number), max_chars),
        Value::String(text) => string_cell_text(text, column_type, max_chars),
        Value::Array(_) | Value::Object(_) => capped_json(value, max_chars),
    }
}

/// [`cell_text_for_column`] for a cell of the compact row storage: strings, the common case, are
/// read in place; every other kind goes through its `Value`, so both paths share one rule set.
pub fn cell_text_for_ref(cell: CellRef<'_>, column_type: Option<&str>, max_chars: usize) -> SharedString {
    match cell {
        CellRef::Str(text) => string_cell_text(text, column_type, max_chars),
        other => cell_text_for_column(&other.to_value(), column_type, max_chars),
    }
}

fn string_cell_text(text: &str, column_type: Option<&str>, max_chars: usize) -> SharedString {
    match column_type.and_then(|ty| binary_display_text(text, ty)) {
        Some(binary) => capped(first_line(&binary), max_chars),
        None => capped(first_line(text), max_chars),
    }
}

/// `Math.min(text.length, limit)` for the width sample text of a cell
/// (`dataGridColumnWidth.ts:79-82, 129`): `String(value)`, or `JSON.stringify` for arrays and
/// objects, measured in UTF-16 units. `None` for NULL. Stops reading once `limit` is reached.
pub(super) fn js_text_len(value: &Value, limit: usize) -> Option<usize> {
    let utf16 = |text: &str| {
        let mut units = 0;
        for ch in text.chars() {
            if units >= limit {
                break;
            }
            units += ch.len_utf16();
        }
        units.min(limit)
    };
    match value {
        Value::Null => None,
        Value::Bool(true) => Some(4.min(limit)),
        Value::Bool(false) => Some(5.min(limit)),
        Value::Number(number) => Some(js_number_text(number).len().min(limit)),
        Value::String(text) => Some(utf16(text)),
        Value::Array(_) | Value::Object(_) => {
            // `limit` UTF-16 units need at most 3 bytes each (a 4-byte char is 2 units).
            let mut sink = BoundedSink { buf: Vec::new(), limit: limit.saturating_add(1).saturating_mul(3) };
            let _ = write_js_json(value, &mut sink);
            let text = match std::str::from_utf8(&sink.buf) {
                Ok(text) => text,
                Err(err) => std::str::from_utf8(&sink.buf[..err.valid_up_to()]).unwrap_or_default(),
            };
            Some(utf16(text))
        }
    }
}

const ELLIPSIS: &str = "...";

/// `max_chars` chars of `text`, plus "..." when cut.
fn capped(text: &str, max_chars: usize) -> SharedString {
    match text.char_indices().nth(max_chars) {
        None => SharedString::from(text.to_owned()),
        Some((cut, _)) => {
            let mut out = String::with_capacity(cut + ELLIPSIS.len());
            out.push_str(&text[..cut]);
            out.push_str(ELLIPSIS);
            SharedString::from(out)
        }
    }
}

/// Compact JSON (JSON.stringify), serialized only as far as the cap needs.
fn capped_json(value: &Value, max_chars: usize) -> SharedString {
    // (max_chars + 1) chars fit in at most 4 bytes each; stop writing after that.
    let mut sink = BoundedSink { buf: Vec::new(), limit: max_chars.saturating_add(1).saturating_mul(4) };
    // An Err here only means the sink filled up.
    let _ = write_js_json(value, &mut sink);
    let text = match std::str::from_utf8(&sink.buf) {
        Ok(text) => text,
        // The cut may split the last UTF-8 sequence; keep the valid prefix.
        Err(err) => std::str::from_utf8(&sink.buf[..err.valid_up_to()]).unwrap_or_default(),
    };
    capped(text, max_chars)
}

struct BoundedSink {
    buf: Vec<u8>,
    limit: usize,
}

impl std::io::Write for BoundedSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let room = self.limit - self.buf.len();
        if room == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "cell text cap reached"));
        }
        let take = bytes.len().min(room);
        self.buf.extend_from_slice(&bytes[..take]);
        Ok(take)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `JS_MAX_SAFE_INTEGER` (dbx-core `db/mod.rs:134`).
const JS_MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// Whether dbx-core's transport sends this number as its decimal string: an integer that fits
/// i64 or u64 but lies outside ±(2^53 - 1) (`JsSafeCell`, `crates/dbx-core/src/types.rs:534-575`).
fn is_unsafe_integer(number: &serde_json::Number) -> bool {
    if let Some(int) = number.as_i64() {
        return !(-JS_MAX_SAFE_INTEGER..=JS_MAX_SAFE_INTEGER).contains(&int);
    }
    number.as_u64().is_some_and(|int| int > JS_MAX_SAFE_INTEGER as u64)
}

/// What the Vue grid shows for a JSON cell: `JSON.stringify` of the value the webview got.
///
/// That value went through dbx-core's `JsSafeCell` serializer (unsafe integers become strings,
/// at any depth) and then `JSON.parse` (every other number becomes a JS number). So an unsafe
/// integer is written quoted, and every other number is written as JS prints it (`1.0` -> `1`,
/// `1e21` -> `1e+21`). serde's own number output cannot do the latter, so this writes the JSON
/// by hand; strings and keys still go through serde_json, whose escapes match `JSON.stringify`.
/// Writing stops at the first error, which is how a full [`BoundedSink`] ends it early.
fn write_js_json<W: std::io::Write>(value: &Value, out: &mut W) -> std::io::Result<()> {
    match value {
        Value::Null => out.write_all(b"null"),
        Value::Bool(true) => out.write_all(b"true"),
        Value::Bool(false) => out.write_all(b"false"),
        Value::Number(number) if is_unsafe_integer(number) => write_json_string(&js_number_text(number), out),
        Value::Number(number) => out.write_all(js_number_text(number).as_bytes()),
        Value::String(text) => write_json_string(text, out),
        Value::Array(values) => {
            out.write_all(b"[")?;
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    out.write_all(b",")?;
                }
                write_js_json(value, out)?;
            }
            out.write_all(b"]")
        }
        Value::Object(entries) => {
            out.write_all(b"{")?;
            for (index, (key, value)) in entries.iter().enumerate() {
                if index > 0 {
                    out.write_all(b",")?;
                }
                write_json_string(key, out)?;
                out.write_all(b":")?;
                write_js_json(value, out)?;
            }
            out.write_all(b"}")
        }
    }
}

fn write_json_string<W: std::io::Write>(text: &str, out: &mut W) -> std::io::Result<()> {
    serde_json::to_writer(&mut *out, text).map_err(std::io::Error::other)
}

/// `String(Number(text))` in JS: the Vue grid gets numbers through JSON.parse.
/// i64 and u64 print exactly: beyond ±(2^53 - 1) they reach Vue as strings (see
/// [`is_unsafe_integer`]), so Tauri shows the exact digits too.
pub(super) fn js_number_text(number: &serde_json::Number) -> String {
    if let Some(int) = number.as_i64() {
        return int.to_string();
    }
    if let Some(int) = number.as_u64() {
        return int.to_string();
    }
    let Some(float) = number.as_f64().filter(|f| f.is_finite()) else {
        return number.to_string();
    };
    if float == 0.0 {
        return "0".to_owned();
    }
    let magnitude = float.abs();
    if (1e-6..1e21).contains(&magnitude) {
        // Rust's shortest round-trip Display, never exponential: same digits as JS.
        return float.to_string();
    }
    // JS writes exponents as e+N / e-N.
    let exp = format!("{float:e}");
    match exp.split_once('e') {
        Some((mantissa, power)) if !power.starts_with('-') => format!("{mantissa}e+{power}"),
        _ => exp,
    }
}

/// cellValue.ts `firstLineCellDisplayValue(value, false)`: the first line with
/// a non-blank char, or the whole value when every line is blank.
fn first_line(text: &str) -> &str {
    if !text.contains(['\r', '\n']) {
        return text;
    }
    text.split(['\r', '\n']).find(|line| line.chars().any(|c| !c.is_whitespace())).unwrap_or(text)
}

/// binaryCellDownload.ts `binaryCellDisplayText`, for values dbx-core sends as
/// `0x<hex>` / `\x<hex>` strings (or bare hex) in a binary-typed column.
fn binary_display_text(value: &str, column_type: &str) -> Option<String> {
    let column_type = column_type.trim();
    if !is_binary_column_type(column_type) {
        return None;
    }
    let trimmed = value.trim();
    let hex_digits = strip_hex_prefix(trimmed);
    if let Some(digits) = hex_digits.and_then(|d| d.strip_suffix("...")) {
        // TRUNCATED_HEX_VALUE_RE: the backend cut the value; byte size unknown here.
        if !digits.is_empty() && is_hex_body(digits) {
            return Some(format!("{} [...]", binary_label(column_type)));
        }
    }
    // HEX_VALUE_RE (prefixed) or BARE_HEX_RE (binary columns only).
    let digits = hex_digits.unwrap_or(trimmed);
    if hex_digits.is_none() && digits.is_empty() {
        return None;
    }
    let digit_count = is_hex_body(digits).then(|| digits.chars().filter(|c| !c.is_whitespace()).count())?;
    if digit_count % 2 != 0 {
        return None;
    }
    if starts_with_type(column_type, "binary") || starts_with_type(column_type, "varbinary") {
        let mut bytes = decode_hex(digits);
        if starts_with_type(column_type, "binary") {
            while bytes.last() == Some(&0) {
                bytes.pop();
            }
        }
        if let Some(text) = printable_utf8(bytes) {
            return Some(text);
        }
    }
    Some(format!("{} [{}]", binary_label(column_type), format_byte_size(digit_count / 2)))
}

pub(super) fn strip_hex_prefix(value: &str) -> Option<&str> {
    value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")).or_else(|| value.strip_prefix("\\x"))
}

pub(super) fn is_hex_body(digits: &str) -> bool {
    digits.chars().all(|c| c.is_ascii_hexdigit() || c.is_whitespace())
}

pub(super) fn decode_hex(digits: &str) -> Vec<u8> {
    let nibbles: Vec<u8> = digits.chars().filter_map(|c| c.to_digit(16)).map(|d| d as u8).collect();
    nibbles.as_chunks::<2>().0.iter().map(|[high, low]| high << 4 | low).collect()
}

/// binaryCellDownload.ts `printableUtf8Text`.
fn printable_utf8(bytes: Vec<u8>) -> Option<String> {
    let text = String::from_utf8(bytes).ok()?;
    let printable = text.chars().all(|c| {
        let code = c as u32;
        matches!(code, 9 | 10 | 13) || !(code <= 31 || (127..=159).contains(&code))
    });
    printable.then_some(text)
}

/// binaryCellDownload.ts `BINARY_TYPE_RE`.
pub(super) fn is_binary_column_type(column_type: &str) -> bool {
    const PREFIXES: [&str; 10] =
        ["blob", "tinyblob", "mediumblob", "longblob", "bytea", "bytes", "binary", "varbinary", "image", "raw"];
    if PREFIXES.iter().any(|prefix| starts_with_type(column_type, prefix)) {
        return true;
    }
    // `long\s+raw`
    let lower = column_type.to_ascii_lowercase();
    lower
        .strip_prefix("long")
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .is_some_and(|rest| starts_with_type(rest.trim_start(), "raw"))
}

/// Case-insensitive `^prefix(?:\b|\()`.
fn starts_with_type(column_type: &str, prefix: &str) -> bool {
    column_type.len() >= prefix.len()
        && column_type.is_char_boundary(prefix.len())
        && column_type[..prefix.len()].eq_ignore_ascii_case(prefix)
        && column_type[prefix.len()..].chars().next().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
}

/// binaryCellDownload.ts `binaryCellDisplayLabel`.
fn binary_label(column_type: &str) -> String {
    let base = column_type.split(|c: char| c == '(' || c == ':' || c.is_whitespace()).next().unwrap_or("");
    let base = base.to_uppercase();
    if base.is_empty() || base.contains("BLOB") {
        "BLOB".to_owned()
    } else {
        base
    }
}

/// binaryCellDownload.ts `formatBinaryCellByteSize`, with JS `toFixed`
/// round-half-up done in exact integer math.
fn format_byte_size(bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = 1024 * 1024;
    let (unit, scale) = match bytes {
        b if b < KB => return format!("{b} bytes"),
        b if b < MB => ("KB", KB),
        _ => ("MB", MB),
    };
    let round = |num: usize, den: usize| (2 * num + den) / (2 * den);
    if bytes < 10 * scale {
        let tenths = round(bytes * 10, scale);
        format!("{}.{} {unit}", tenths / 10, tenths % 10)
    } else {
        format!("{} {unit}", round(bytes, scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A3: SQL Server cells show up to 8,000 chars, every other database 256 (`DG:6205, 6220`).
    #[test]
    fn sql_server_cells_cap_at_8000() {
        use dbx_core::models::connection::DatabaseType;
        assert_eq!(cell_max_chars(Some(DatabaseType::SqlServer)), 8_000);
        assert_eq!(cell_max_chars(Some(DatabaseType::Postgres)), 256);
        assert_eq!(cell_max_chars(None), 256);
        let long = "a".repeat(9_000);
        let text = cell_text(&json!(long), cell_max_chars(Some(DatabaseType::SqlServer)));
        assert_eq!(text.len(), 8_000 + "...".len());
        assert!(text.ends_with("..."));
    }

    // Vue source for the base rules: apps/desktop/src/lib/dataGrid/cellValue.ts
    // `displayCellValue` (NULL / "true" / "false" / JSON.stringify / String).

    #[test]
    fn null_renders_as_null() {
        assert_eq!(cell_text(&Value::Null, CELL_MAX_CHARS), "NULL");
    }

    #[test]
    fn booleans_render_as_true_false() {
        assert_eq!(cell_text(&json!(true), CELL_MAX_CHARS), "true");
        assert_eq!(cell_text(&json!(false), CELL_MAX_CHARS), "false");
    }

    #[test]
    fn json_object_and_array_render_compact_in_key_order() {
        // JSON.stringify output: no spaces, insertion order (dbx-core enables
        // serde_json `preserve_order`).
        let value: Value = serde_json::from_str(r#"{"b": 1, "a": [1, "x", null]}"#).unwrap();
        assert_eq!(cell_text(&value, CELL_MAX_CHARS), r#"{"b":1,"a":[1,"x",null]}"#);
    }

    #[test]
    fn numbers_render_like_js_string_of_number() {
        // The Vue grid receives numbers through JSON.parse, so it shows
        // String(Number(text)).
        let n = |text: &str| -> Value { serde_json::from_str(text).unwrap() };
        assert_eq!(cell_text(&n("42"), CELL_MAX_CHARS), "42");
        assert_eq!(cell_text(&n("-7"), CELL_MAX_CHARS), "-7");
        assert_eq!(cell_text(&n("1.0"), CELL_MAX_CHARS), "1");
        assert_eq!(cell_text(&n("123.4500"), CELL_MAX_CHARS), "123.45");
        assert_eq!(cell_text(&n("0.1"), CELL_MAX_CHARS), "0.1");
        assert_eq!(cell_text(&n("1e21"), CELL_MAX_CHARS), "1e+21");
        assert_eq!(cell_text(&n("1.5e-7"), CELL_MAX_CHARS), "1.5e-7");
        assert_eq!(cell_text(&n("-0.0"), CELL_MAX_CHARS), "0");
    }

    /// Plan ruling R1 (Q2): Tauri ships integers beyond ±(2^53 - 1) as decimal strings
    /// (dbx-core `impl Serialize for QueryResult`), and Vue shows a string verbatim.
    #[test]
    fn big_integers_show_exact_digits() {
        let n = |text: &str| -> Value { serde_json::from_str(text).unwrap() };
        assert_eq!(cell_text(&n("9007199254740991"), CELL_MAX_CHARS), "9007199254740991");
        assert_eq!(cell_text(&n("9007199254740993"), CELL_MAX_CHARS), "9007199254740993");
        assert_eq!(cell_text(&n("-9007199254740992"), CELL_MAX_CHARS), "-9007199254740992");
        assert_eq!(cell_text(&n("9223372036854775807"), CELL_MAX_CHARS), "9223372036854775807");
        assert_eq!(cell_text(&n("18446744073709551615"), CELL_MAX_CHARS), "18446744073709551615");
        // Past u64 the transport keeps a number, so JS rounds it.
        assert_eq!(cell_text(&n("18446744073709551616"), CELL_MAX_CHARS), "18446744073709552000");
    }

    /// dbx-core `types.rs` test `query_result_stringifies_unsafe_integers_nested_in_json_cells`:
    /// the webview gets the nested value as a string, so `JSON.stringify` quotes it.
    #[test]
    fn nested_big_integer_is_quoted_like_tauri() {
        let cell: Value = serde_json::from_str(r#"{"snowflake": 1391198305898897409, "safe": 42}"#).unwrap();
        assert_eq!(cell_text(&cell, CELL_MAX_CHARS), r#"{"snowflake":"1391198305898897409","safe":42}"#);
        let array: Value = serde_json::from_str("[9007199254740993, -9007199254740992, 9007199254740991]").unwrap();
        assert_eq!(cell_text(&array, CELL_MAX_CHARS), r#"["9007199254740993","-9007199254740992",9007199254740991]"#);
        // Other nested numbers print as JS numbers after JSON.parse.
        let floats: Value = serde_json::from_str("[1.0, 123.4500, -0.0, 1e21, 1.5e-7]").unwrap();
        assert_eq!(cell_text(&floats, CELL_MAX_CHARS), "[1,123.45,0,1e+21,1.5e-7]");
        // Strings keep JSON.stringify escapes.
        let text: Value = serde_json::from_str(r#"{"q": "a\"b\\c", "ctl": "\u0001"}"#).unwrap();
        assert_eq!(cell_text(&text, CELL_MAX_CHARS), r#"{"q":"a\"b\\c","ctl":"\u0001"}"#);
    }

    #[test]
    fn multiline_string_shows_first_non_blank_line() {
        // cellValue.ts `firstLineCellDisplayValue` with the default
        // `flatteningMultiLineText: false` (stores/settingsStore.ts).
        assert_eq!(cell_text(&json!("first\nsecond"), CELL_MAX_CHARS), "first");
        assert_eq!(cell_text(&json!("\r\n  \nthird\r\nfourth"), CELL_MAX_CHARS), "third");
        assert_eq!(cell_text(&json!(" \n \n"), CELL_MAX_CHARS), " \n \n");
    }

    #[test]
    fn binary_renders_like_vue_grid() {
        // dbx-core encodes BLOB bytes as "0x<hex>" (db/mod.rs
        // `binary_value_to_json`). Vue: apps/desktop/src/lib/dataGrid/binaryCellDownload.ts
        // `binaryCellDisplayText` -> `${binaryCellDisplayLabel(type)} [${formatBinaryCellByteSize(n)}]`
        // for binary column types; any other column falls through to
        // cellValue.ts `displayCellValue` (the raw hex string).
        let blob = json!("0x7b227469746c65223a22e4b8ade69687227d"); // 18 bytes
        assert_eq!(cell_text_for_column(&blob, Some("BLOB"), CELL_MAX_CHARS), "BLOB [18 bytes]");
        assert_eq!(cell_text_for_column(&blob, Some("longblob"), CELL_MAX_CHARS), "BLOB [18 bytes]");
        assert_eq!(cell_text_for_column(&blob, Some("bytea"), CELL_MAX_CHARS), "BYTEA [18 bytes]");
        assert_eq!(cell_text_for_column(&blob, Some("long raw"), CELL_MAX_CHARS), "LONG [18 bytes]");
        assert_eq!(cell_text(&blob, CELL_MAX_CHARS), "0x7b227469746c65223a22e4b8ade69687227d");
        assert_eq!(cell_text_for_column(&blob, Some("TEXT"), CELL_MAX_CHARS), "0x7b227469746c65223a22e4b8ade69687227d");

        // binary/varbinary preview printable UTF-8 (`isBinaryCellTextPreviewColumn`);
        // fixed BINARY drops trailing NUL padding.
        assert_eq!(cell_text_for_column(&json!("0x6869"), Some("varbinary(16)"), CELL_MAX_CHARS), "hi");
        assert_eq!(cell_text_for_column(&json!("0x68690000"), Some("binary(4)"), CELL_MAX_CHARS), "hi");
        assert_eq!(cell_text_for_column(&json!("0x00ff"), Some("varbinary"), CELL_MAX_CHARS), "VARBINARY [2 bytes]");

        // Truncated hex from the backend preview path: size unknown.
        assert_eq!(cell_text_for_column(&json!("0x0102..."), Some("blob"), CELL_MAX_CHARS), "BLOB [...]");
    }

    #[test]
    fn binary_byte_size_matches_vue_format() {
        // binaryCellDownload.ts `formatBinaryCellByteSize` (JS toFixed rounds ties up).
        let hex = |bytes: usize| -> Value { Value::String(format!("0x{}", "ab".repeat(bytes))) };
        let shown = |bytes: usize| cell_text_for_column(&hex(bytes), Some("blob"), CELL_MAX_CHARS);
        assert_eq!(shown(0), "BLOB [0 bytes]");
        assert_eq!(shown(1023), "BLOB [1023 bytes]");
        assert_eq!(shown(1024), "BLOB [1.0 KB]");
        assert_eq!(shown(1280), "BLOB [1.3 KB]");
        assert_eq!(shown(10 * 1024), "BLOB [10 KB]");
        assert_eq!(shown(1024 * 1024), "BLOB [1.0 MB]");
    }

    #[test]
    fn long_text_is_capped_at_256_with_ascii_ellipsis() {
        let s = "abcdefghij".repeat(30);
        assert_eq!(CELL_MAX_CHARS, 256);
        assert_eq!(cell_text(&Value::String(s.clone()), CELL_MAX_CHARS), format!("{}...", &s[..256]));
    }

    #[test]
    fn long_value_is_capped() {
        let text = cell_text(&Value::String("y".repeat(100_000)), CELL_MAX_CHARS);
        assert!(text.chars().count() <= CELL_MAX_CHARS + 3, "{} chars", text.chars().count());
        assert!(text.ends_with("..."));

        let wide = cell_text(&Value::String("中".repeat(100_000)), CELL_MAX_CHARS);
        assert_eq!(wide.chars().count(), CELL_MAX_CHARS + 3);

        let array = Value::Array((0..100_000).map(|i| json!(i)).collect());
        let json_text = cell_text(&array, CELL_MAX_CHARS);
        assert_eq!(json_text.chars().count(), CELL_MAX_CHARS + 3);
        assert!(json_text.starts_with("[0,1,2,"));

        assert_eq!(cell_text(&json!("abc"), 3), "abc");
        assert_eq!(cell_text(&json!("abcd"), 3), "abc...");
    }
}
