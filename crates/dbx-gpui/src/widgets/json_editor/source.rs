//! Lossless JSON-source helpers (`lib/common/safeJsonFormat.ts`, "SJF"): no GPUI, no `serde_json::Value`
//! on the formatting path.
//!
//! - [`format_json_source`] (SJF:83): a token scanner that re-emits the source tokens and only changes
//!   insignificant whitespace, so duplicate members, key order, string escapes and number spellings
//!   survive.
//! - [`decode_json_unicode_escapes`] (SJF:107): the Redis "Unicode JSON" view.
//! - [`map_display_to_raw`] (SJF:219): maps a decoded-mode draft back onto the raw source.
//! - [`parse_json_lossless`] (R5): `serde_json` with `arbitrary_precision` keeps number literals, so
//!   `parseJsonPreservingLargeNumbers` needs no port.
//!
//! Error positions are byte offsets (Vue's are UTF-16 offsets); the fixture records errors as
//! `error: true` only.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonSyntaxError {
    pub message: String,
    /// Byte offset into the text.
    pub position: usize,
}

impl fmt::Display for JsonSyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for JsonSyntaxError {}

/// Nesting beyond this is rejected instead of overflowing the stack (V8 throws a RangeError at a
/// similar depth).
const MAX_DEPTH: usize = 1000;

fn error(message: String, position: usize) -> JsonSyntaxError {
    JsonSyntaxError { message, position }
}

struct Scanner<'a> {
    text: &'a str,
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, bytes: text.as_bytes(), position: 0 }
    }

    fn eof(&self) -> bool {
        self.position >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    /// The character at the current position, for messages.
    fn current_char(&self) -> char {
        self.text.get(self.position..).and_then(|rest| rest.chars().next()).unwrap_or('\u{fffd}')
    }

    fn expect(&mut self, byte: u8) -> Result<(), JsonSyntaxError> {
        self.skip_whitespace();
        if self.peek() != Some(byte) {
            return Err(error(format!("Expected '{}' at position {}", byte as char, self.position), self.position));
        }
        self.position += 1;
        Ok(())
    }

    fn read_string_token(&mut self) -> Result<&'a str, JsonSyntaxError> {
        self.skip_whitespace();
        if self.peek() != Some(b'"') {
            return Err(error(format!("Expected string at position {}", self.position), self.position));
        }
        let start = self.position;
        self.position += 1;
        while let Some(byte) = self.peek() {
            match byte {
                b'\\' => {
                    self.position += 1;
                    match self.peek() {
                        Some(b'u') => {
                            if hex4(self.bytes, self.position + 1).is_none() {
                                return Err(error(
                                    format!("Invalid unicode escape at position {}", self.position),
                                    self.position,
                                ));
                            }
                            self.position += 5;
                        }
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => self.position += 1,
                        Some(_) => {
                            return Err(error(
                                format!("Invalid escape sequence at position {}", self.position),
                                self.position,
                            ))
                        }
                        None => break,
                    }
                }
                b'"' => {
                    self.position += 1;
                    return Ok(&self.text[start..self.position]);
                }
                // JSON strings cannot contain raw control characters.
                0..=0x1f => {
                    return Err(error(
                        format!("Invalid control character in string at position {}", self.position),
                        self.position,
                    ))
                }
                _ => self.position += 1,
            }
        }
        Err(error(format!("Unterminated string at position {start}"), start))
    }

    fn is_digit(&self) -> bool {
        self.peek().is_some_and(|b| b.is_ascii_digit())
    }

    fn read_number_token(&mut self) -> Result<&'a str, JsonSyntaxError> {
        self.skip_whitespace();
        let start = self.position;
        let invalid = || error(format!("Invalid number at position {start}"), start);
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        if self.peek() == Some(b'0') {
            self.position += 1;
        } else if self.is_digit() {
            while self.is_digit() {
                self.position += 1;
            }
        } else {
            return Err(invalid());
        }
        if self.peek() == Some(b'.') {
            self.position += 1;
            if !self.is_digit() {
                return Err(invalid());
            }
            while self.is_digit() {
                self.position += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            if !self.is_digit() {
                return Err(invalid());
            }
            while self.is_digit() {
                self.position += 1;
            }
        }
        Ok(&self.text[start..self.position])
    }

    fn read_keyword_token(&mut self, keyword: &'static str) -> Result<&'static str, JsonSyntaxError> {
        self.skip_whitespace();
        if !self.bytes[self.position..].starts_with(keyword.as_bytes()) {
            return Err(error(format!("Expected '{keyword}' at position {}", self.position), self.position));
        }
        self.position += keyword.len();
        Ok(keyword)
    }
}

/// Four hex digits at `at`.
fn hex4(bytes: &[u8], at: usize) -> Option<u32> {
    let digits = bytes.get(at..at + 4)?;
    let mut value = 0u32;
    for byte in digits {
        value = value * 16 + (*byte as char).to_digit(16)?;
    }
    Some(value)
}

struct Writer {
    out: String,
    indent: usize,
}

impl Writer {
    fn newline(&mut self, depth: usize) {
        if self.indent == 0 {
            return;
        }
        self.out.push('\n');
        self.out.extend(std::iter::repeat(' ').take(self.indent * depth));
    }

    fn space(&mut self) {
        if self.indent > 0 {
            self.out.push(' ');
        }
    }
}

/// SJF:83 `formatJsonSource`. A token scanner: only whitespace changes. `indent`: `None` or `Some(0)`
/// is minified; `Some(n)` is `n` spaces and `": "`. Rejects trailing commas, bad tokens and trailing
/// content (SJF:88-90). Never builds a `serde_json::Value`.
pub fn format_json_source(text: &str, indent: Option<usize>) -> Result<String, JsonSyntaxError> {
    let mut scanner = Scanner::new(text);
    let mut writer = Writer { out: String::with_capacity(text.len() + text.len() / 4), indent: indent.unwrap_or(0) };
    write_value(&mut scanner, &mut writer, 0)?;
    scanner.skip_whitespace();
    if !scanner.eof() {
        return Err(error(
            format!("Unexpected trailing content in JSON at position {}", scanner.position),
            scanner.position,
        ));
    }
    Ok(writer.out)
}

fn write_value(scanner: &mut Scanner, writer: &mut Writer, depth: usize) -> Result<(), JsonSyntaxError> {
    scanner.skip_whitespace();
    let Some(byte) = scanner.peek() else {
        return Err(error("Unexpected end of JSON input".into(), scanner.position));
    };
    if depth > MAX_DEPTH {
        return Err(error(format!("JSON is nested too deeply at position {}", scanner.position), scanner.position));
    }
    match byte {
        b'{' => write_object(scanner, writer, depth),
        b'[' => write_array(scanner, writer, depth),
        b'"' => {
            writer.out.push_str(scanner.read_string_token()?);
            Ok(())
        }
        b'-' | b'0'..=b'9' => {
            writer.out.push_str(scanner.read_number_token()?);
            Ok(())
        }
        b't' => Ok(writer.out.push_str(scanner.read_keyword_token("true")?)),
        b'f' => Ok(writer.out.push_str(scanner.read_keyword_token("false")?)),
        b'n' => Ok(writer.out.push_str(scanner.read_keyword_token("null")?)),
        _ => Err(error(
            format!("Unexpected token '{}' at position {}", scanner.current_char(), scanner.position),
            scanner.position,
        )),
    }
}

fn write_object(scanner: &mut Scanner, writer: &mut Writer, depth: usize) -> Result<(), JsonSyntaxError> {
    scanner.expect(b'{')?;
    writer.out.push('{');
    scanner.skip_whitespace();
    if scanner.peek() == Some(b'}') {
        scanner.position += 1;
        writer.out.push('}');
        return Ok(());
    }
    let mut first = true;
    loop {
        if !first {
            scanner.expect(b',')?;
            writer.out.push(',');
        }
        first = false;
        writer.newline(depth + 1);
        writer.out.push_str(scanner.read_string_token()?);
        scanner.expect(b':')?;
        writer.out.push(':');
        writer.space();
        write_value(scanner, writer, depth + 1)?;
        scanner.skip_whitespace();
        match scanner.peek() {
            Some(b'}') => {
                scanner.position += 1;
                writer.newline(depth);
                writer.out.push('}');
                return Ok(());
            }
            Some(b',') => {}
            _ => {
                return Err(error(
                    format!("Expected ',' or '}}' in object at position {}", scanner.position),
                    scanner.position,
                ))
            }
        }
    }
}

fn write_array(scanner: &mut Scanner, writer: &mut Writer, depth: usize) -> Result<(), JsonSyntaxError> {
    scanner.expect(b'[')?;
    writer.out.push('[');
    scanner.skip_whitespace();
    if scanner.peek() == Some(b']') {
        scanner.position += 1;
        writer.out.push(']');
        return Ok(());
    }
    let mut first = true;
    loop {
        if !first {
            scanner.expect(b',')?;
            writer.out.push(',');
        }
        first = false;
        writer.newline(depth + 1);
        write_value(scanner, writer, depth + 1)?;
        scanner.skip_whitespace();
        match scanner.peek() {
            Some(b']') => {
                scanner.position += 1;
                writer.newline(depth);
                writer.out.push(']');
                return Ok(());
            }
            Some(b',') => {}
            _ => {
                return Err(error(
                    format!("Expected ',' or ']' in array at position {}", scanner.position),
                    scanner.position,
                ))
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// decode (SJF:107-214)
// ---------------------------------------------------------------------------------------------

/// The decoded text, plus (when tracked) the raw byte offset every display char originates from;
/// `display_to_raw[display_chars]` is `raw.len()` (SJF:119-128).
struct Decoded {
    display: String,
    display_to_raw: Option<Vec<usize>>,
}

impl Decoded {
    fn push(&mut self, ch: char, raw_start: usize) {
        self.display.push(ch);
        if let Some(map) = &mut self.display_to_raw {
            map.push(raw_start);
        }
    }

    fn push_str(&mut self, text: &str, raw_start: usize) {
        for ch in text.chars() {
            self.push(ch, raw_start);
        }
    }
}

fn char_at(text: &str, index: usize) -> char {
    text[index..].chars().next().expect("index is on a char boundary inside the text")
}

fn decode_source(text: &str, track: bool) -> Decoded {
    let bytes = text.as_bytes();
    let mut out = Decoded { display: String::with_capacity(text.len()), display_to_raw: track.then(Vec::new) };
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'"' {
            let ch = char_at(text, index);
            out.push(ch, index);
            index += ch.len_utf8();
            continue;
        }
        // One JSON string token, with its escapes decoded.
        out.push('"', index);
        index += 1;
        while index < bytes.len() {
            let byte = bytes[index];
            if byte == b'"' {
                out.push('"', index);
                index += 1;
                break;
            }
            if byte != b'\\' {
                let ch = char_at(text, index);
                out.push(ch, index);
                index += ch.len_utf8();
                continue;
            }
            let Some(&next) = bytes.get(index + 1) else {
                out.push('\\', index);
                index += 1;
                break;
            };
            let code = if next == b'u' { hex4(bytes, index + 2) } else { None };
            let Some(code) = code else {
                // Not a unicode escape (escaped backslash, escaped quote, ...): copied verbatim.
                let ch = char_at(text, index + 1);
                out.push('\\', index);
                out.push(ch, index);
                index += 1 + ch.len_utf8();
                continue;
            };
            if (0xd800..=0xdbff).contains(&code)
                && bytes.get(index + 6) == Some(&b'\\')
                && bytes.get(index + 7) == Some(&b'u')
            {
                if let Some(low) = hex4(bytes, index + 8).filter(|low| (0xdc00..=0xdfff).contains(low)) {
                    let combined = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                    out.push(char::from_u32(combined).expect("a combined surrogate pair is a scalar value"), index);
                    index += 12;
                    continue;
                }
            }
            if (0xd800..=0xdfff).contains(&code) || code < 0x80 {
                // An unpaired surrogate and an ASCII control escape stay escaped (valid JSON).
                out.push_str(&text[index..index + 6], index);
            } else {
                out.push(char::from_u32(code).expect("a non-surrogate BMP code point"), index);
            }
            index += 6;
        }
    }
    if let Some(map) = &mut out.display_to_raw {
        map.push(text.len());
    }
    out
}

/// SJF:107. Non-ASCII `\uXXXX` in string tokens become characters; ASCII escapes, unpaired
/// surrogates and escaped backslashes stay; a surrogate pair combines. A view-layer transform only.
pub fn decode_json_unicode_escapes(text: &str) -> String {
    decode_source(text, false).display
}

// ---------------------------------------------------------------------------------------------
// display -> raw (SJF:219-)
// ---------------------------------------------------------------------------------------------

// Beyond this combined size, fall back to a single replace (SJF `MAX_DIFF_UNITS`).
const MAX_DIFF_UNITS: usize = 200_000;
// Caps the Myers edit distance so adversarial edits stay bounded (SJF `MAX_DIFF_DISTANCE`).
const MAX_DIFF_DISTANCE: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpKind {
    Equal,
    Delete,
    Insert,
}

/// A span edit in char indices of the baseline (`a`) and the draft (`b`).
#[derive(Clone, Copy, Debug)]
struct Op {
    kind: OpKind,
    a_from: usize,
    a_to: usize,
    b_from: usize,
    b_to: usize,
}

fn diff_text(a: &[char], b: &[char]) -> Vec<Op> {
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix && suffix < b.len() - prefix && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix] {
        suffix += 1;
    }
    let a_end = a.len() - suffix;
    let b_end = b.len() - suffix;
    let mut ops = Vec::new();
    if prefix > 0 {
        ops.push(Op { kind: OpKind::Equal, a_from: 0, a_to: prefix, b_from: 0, b_to: prefix });
    }
    if prefix < a_end || prefix < b_end {
        let middle_a = &a[prefix..a_end];
        let middle_b = &b[prefix..b_end];
        let middle =
            (middle_a.len() + middle_b.len() <= MAX_DIFF_UNITS).then(|| myers_diff(middle_a, middle_b)).flatten();
        match middle {
            None => {
                ops.push(Op { kind: OpKind::Delete, a_from: prefix, a_to: a_end, b_from: prefix, b_to: prefix });
                ops.push(Op { kind: OpKind::Insert, a_from: prefix, a_to: prefix, b_from: prefix, b_to: b_end });
            }
            Some(middle) => ops.extend(middle.into_iter().map(|op| Op {
                kind: op.kind,
                a_from: prefix + op.a_from,
                a_to: prefix + op.a_to,
                b_from: prefix + op.b_from,
                b_to: prefix + op.b_to,
            })),
        }
    }
    if suffix > 0 {
        ops.push(Op { kind: OpKind::Equal, a_from: a_end, a_to: a.len(), b_from: b_end, b_to: b.len() });
    }
    ops
}

/// Myers' O(ND) diff over chars, as SJF's `myersDiff`; `None` once the edit distance passes the cap.
fn myers_diff(a: &[char], b: &[char]) -> Option<Vec<Op>> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    if n == 0 && m == 0 {
        return Some(Vec::new());
    }
    let max = n + m;
    let offset = max + 1;
    let mut v = vec![0isize; (2 * max + 3) as usize];
    let at = |k: isize| (k + offset) as usize;
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    let mut d = 0isize;
    while d <= max && d as usize <= MAX_DIFF_DISTANCE {
        // Snapshot V[d-1] for backtracking: reachable k at depth d have parity d.
        let mut level = vec![0isize; (2 * d + 1) as usize];
        let mut k = -(d - 1);
        while k <= d - 1 {
            level[(k + d) as usize] = v[at(k)];
            k += 2;
        }
        trace.push(level);
        let mut k = -d;
        while k <= d {
            let from_down = k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]);
            let mut x = if from_down { v[at(k + 1)] } else { v[at(k - 1)] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                found = Some(d);
                break;
            }
            k += 2;
        }
        if found.is_some() {
            break;
        }
        d += 1;
    }
    let found = found?;

    let mut ops: Vec<Op> = Vec::new();
    let (mut x, mut y) = (n, m);
    let mut d = found;
    while d > 0 {
        let level = &trace[d as usize];
        let k = x - y;
        let from_down = k == -d || (k != d && level[(k - 1 + d) as usize] < level[(k + 1 + d) as usize]);
        let prev_k = if from_down { k + 1 } else { k - 1 };
        let prev_x = level[(prev_k + d) as usize];
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            ops.push(Op {
                kind: OpKind::Equal,
                a_from: (x - 1) as usize,
                a_to: x as usize,
                b_from: (y - 1) as usize,
                b_to: y as usize,
            });
            x -= 1;
            y -= 1;
        }
        if x == prev_x {
            ops.push(Op {
                kind: OpKind::Insert,
                a_from: x as usize,
                a_to: x as usize,
                b_from: prev_y as usize,
                b_to: y as usize,
            });
        } else {
            ops.push(Op {
                kind: OpKind::Delete,
                a_from: prev_x as usize,
                a_to: x as usize,
                b_from: y as usize,
                b_to: y as usize,
            });
        }
        x = prev_x;
        y = prev_y;
        d -= 1;
    }
    ops.reverse();
    // The leading diagonal (d == 0) has no op above; it is the common prefix, which `diff_text` already took.
    Some(coalesce(ops))
}

fn coalesce(ops: Vec<Op>) -> Vec<Op> {
    let mut out: Vec<Op> = Vec::new();
    for op in ops {
        match out.last_mut() {
            Some(last) if last.kind == op.kind && last.a_to == op.a_from && last.b_to == op.b_from => {
                last.a_to = op.a_to;
                last.b_to = op.b_to;
            }
            _ => out.push(op),
        }
    }
    out
}

/// SJF:219. The raw source for a decoded-mode draft: untouched escapes survive, inserted text is
/// written back verbatim (it is already JSON source). A draft equal to the baseline returns `raw`.
/// Only valid JSON when the draft is; callers validate with [`format_json_source`] before saving.
pub fn map_display_to_raw(raw: &str, display_current: &str) -> String {
    let decoded = decode_source(raw, true);
    if display_current == decoded.display {
        return raw.to_string();
    }
    let display_to_raw = decoded.display_to_raw.expect("tracked");
    let baseline: Vec<char> = decoded.display.chars().collect();
    let draft: Vec<char> = display_current.chars().collect();
    // Byte offset of every draft char, to slice inserted text.
    let mut draft_offsets: Vec<usize> = display_current.char_indices().map(|(at, _)| at).collect();
    draft_offsets.push(display_current.len());
    let mut out = String::with_capacity(raw.len().max(display_current.len()));
    for op in diff_text(&baseline, &draft) {
        match op.kind {
            OpKind::Equal => out.push_str(&raw[display_to_raw[op.a_from]..display_to_raw[op.a_to]]),
            // The deleted display span's raw source is dropped with it.
            OpKind::Delete => {}
            OpKind::Insert => out.push_str(&display_current[draft_offsets[op.b_from]..draft_offsets[op.b_to]]),
        }
    }
    out
}

/// R5. `serde_json::from_str`: with `arbitrary_precision` (the workspace turns it on through
/// `dbx-core`) a number keeps its literal, so a 17-digit integer or `1.234567890123456789e20` prints
/// back unchanged. Anything that must keep duplicate members uses [`format_json_source`].
pub fn parse_json_lossless(text: &str) -> Result<serde_json::Value, JsonSyntaxError> {
    serde_json::from_str(text).map_err(|e| {
        // Byte offset of serde's (line, column): lines split at '\n', columns count bytes from 1.
        let line_start: usize = text.split_inclusive('\n').take(e.line().saturating_sub(1)).map(str::len).sum();
        error(e.to_string(), (line_start + e.column().saturating_sub(1)).min(text.len()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(text: &str, indent: Option<usize>) -> String {
        format_json_source(text, indent).expect("valid JSON")
    }

    #[test]
    fn format_minifies_only_whitespace() {
        let input = "{\n      \"name\": \"Ada\",\n      \"items\": [1, 2, 3]\n    }";
        assert_eq!(fmt(input, None), r#"{"name":"Ada","items":[1,2,3]}"#);
        assert_eq!(fmt(input, Some(0)), r#"{"name":"Ada","items":[1,2,3]}"#);
    }

    #[test]
    fn format_pretty_uses_indent_and_colon_space() {
        assert_eq!(
            fmt(r#"{"a":[1,{"b":null}],"c":true}"#, Some(2)),
            "{\n  \"a\": [\n    1,\n    {\n      \"b\": null\n    }\n  ],\n  \"c\": true\n}"
        );
        assert_eq!(fmt("[1]", Some(4)), "[\n    1\n]");
    }

    #[test]
    fn format_keeps_duplicate_members() {
        let pretty = "{\n  \"role\": \"reader\",\n  \"role\": \"writer\"\n}";
        assert_eq!(fmt(r#"{"role":"reader","role":"writer"}"#, Some(2)), pretty);
        assert_eq!(fmt(pretty, None), r#"{"role":"reader","role":"writer"}"#);
        let mixed = r#"{"a":1,"role":"reader","b":2,"role":"writer","c":3}"#;
        assert_eq!(fmt(mixed, None), mixed);
        assert_eq!(
            fmt(mixed, Some(2)),
            "{\n  \"a\": 1,\n  \"role\": \"reader\",\n  \"b\": 2,\n  \"role\": \"writer\",\n  \"c\": 3\n}"
        );
    }

    #[test]
    fn format_keeps_number_spellings() {
        let compact =
            r#"{"id":87712409002717401,"fraction":0.123456789012345678901234,"scientific":1.234567890123456789e20}"#;
        let pretty = "{\n  \"id\": 87712409002717401,\n  \"fraction\": 0.123456789012345678901234,\n  \"scientific\": 1.234567890123456789e20\n}";
        assert_eq!(fmt(pretty, None), compact);
        assert_eq!(fmt(compact, Some(2)), pretty);
        assert_eq!(fmt("[-0,1E+5,1e999,0.0]", None), "[-0,1E+5,1e999,0.0]");
    }

    #[test]
    fn format_keeps_string_escapes() {
        let input = r#"{"path":"C:\\Users\\path","quote":"say \"hi\"","unicode":"\u4e2d","slash":"\/"}"#;
        assert_eq!(fmt(input, None), input);
    }

    #[test]
    fn format_rejects_invalid() {
        for bad in [
            r#"{"name": }"#,
            r#"{"a":1,}"#,
            "[1,]",
            "01",
            r#"{"a":1} x"#,
            r#"{"a":1} trailing"#,
            "",
            "-",
            "1.",
            "1e",
            "nul",
            "[1 2]",
            r#"{"a" 1}"#,
            r#""\x""#,
            r#""\u12""#,
            "\"a\nb\"",
            "\"open",
            ",",
        ] {
            assert!(format_json_source(bad, None).is_err(), "{bad:?} must be rejected");
        }
        let err = format_json_source(r#"{"a":1} x"#, None).unwrap_err();
        assert_eq!(err.position, 8);
        assert!(err.to_string().contains("trailing"));
    }

    #[test]
    fn format_empty_containers_stay_tight() {
        assert_eq!(fmt("{ }", Some(2)), "{}");
        assert_eq!(fmt("[ ]", Some(2)), "[]");
        assert_eq!(fmt(r#"{"a":[],"b":{}}"#, Some(2)), "{\n  \"a\": [],\n  \"b\": {}\n}");
    }

    #[test]
    fn format_rejects_runaway_nesting_instead_of_overflowing() {
        let deep = "[".repeat(MAX_DEPTH + 10);
        assert!(format_json_source(&deep, None).is_err());
    }

    fn decoded(text: &str) -> String {
        decode_json_unicode_escapes(text)
    }

    #[test]
    fn decode_cases_from_spec() {
        // The twelve `decodeJsonUnicodeEscapes` cases of safeJsonFormat.spec.ts, in order.
        assert_eq!(decoded(r#"{"\u59d3\u540d":"\u5f20\u4e09"}"#), r#"{"姓名":"张三"}"#);
        assert_eq!(decoded(r#"{"e":"\ud83d\ude00"}"#), r#"{"e":"😀"}"#);
        let controls = r#"{"a":"\u0000\u000a\u005f"}"#;
        assert_eq!(decoded(controls), controls);
        let literal = r#"{"text":"\\u5f20"}"#;
        assert_eq!(decoded(literal), literal);
        assert_eq!(decoded(r#"{"a":"\\\u5f20"}"#), r#"{"a":"\\张"}"#);
        assert_eq!(decoded(r#"{"a":"\ud83d"}"#), r#"{"a":"\ud83d"}"#);
        assert_eq!(decoded(r#"{"a":"\ude00"}"#), r#"{"a":"\ude00"}"#);
        let utf8 = "{\n  \"name\": \"张三\",\n  \"n\": 9007199254740992,\n  \"b\": [true, null]\n}";
        assert_eq!(decoded(utf8), utf8);
        assert_eq!(decoded(r#"{"name":"\u5f20\u4e09"}"#), r#"{"name":"张三"}"#);
        assert_eq!(decoded(r#"{"v":"say \"\u5f20"}"#), r#"{"v":"say \"张"}"#);
        assert_eq!(decoded(r#"{"v":"say \\\u5f20"}"#), r#"{"v":"say \\张"}"#);
        assert_eq!(decoded(r#"{"a":"x\"y\u4e2d","b":1}"#), r#"{"a":"x\"y中","b":1}"#);
        assert_eq!(decoded(r#"{"v":"say \\\"\u5f20"}"#), r#"{"v":"say \\\"张"}"#);
    }

    #[test]
    fn decode_keeps_ascii_control_escapes() {
        for input in [r#"["\u0000","\u001F","\u007f","\u0041"]"#, r#"{"k\u0009":"\n\t\r"}"#] {
            assert_eq!(decoded(input), input);
        }
        // Only string tokens are touched: a backslash outside a string stays as it is.
        assert_eq!(decoded(r"\u5f20"), r"\u5f20");
        // An unterminated string and a trailing backslash do not panic.
        assert_eq!(decoded(r#""\u5f20"#), "\"张");
        assert_eq!(decoded("\"ab\\"), "\"ab\\");
        // A high surrogate followed by a non-low escape stays escaped, the next escape decodes.
        assert_eq!(decoded(r#""\ud83d\u5f20""#), r#""\ud83d张""#);
    }

    #[test]
    fn map_display_to_raw_keeps_untouched_escapes() {
        // `a` holds a raw non-ASCII character, an ASCII escape and an escaped backslash; only `b` is edited.
        let raw = r#"{"a":"张A\\u4e2d","b":"中"}"#;
        let display = decoded(raw);
        assert_eq!(display, r#"{"a":"张A\\u4e2d","b":"中"}"#);
        let edited = display.replace("\"b\":\"中\"", "\"b\":\"文\"");
        let mapped = map_display_to_raw(raw, &edited);
        let a_span = |text: &str| text[..text.find(",\"b\"").unwrap()].to_owned();
        assert_eq!(a_span(&mapped), a_span(raw), "the `a` member is byte-identical");
        assert_eq!(mapped, r#"{"a":"张A\\u4e2d","b":"文"}"#);
    }

    #[test]
    fn map_display_to_raw_cases_from_spec() {
        let raw = r#"{"name":"\u5f20\u4e09"}"#;
        assert_eq!(map_display_to_raw(raw, &decoded(raw)), raw);

        let raw = r#"{"name":"\u5f20","age":30}"#;
        let current = r#"{"name":"张","age":31}"#;
        let mapped = map_display_to_raw(raw, current);
        assert_eq!(mapped, r#"{"name":"\u5f20","age":31}"#);
        assert_eq!(decoded(&mapped), current);

        let raw = r#"{"a":"\u5f20","b":"\u4e2d"}"#;
        let edited = r#"{"a":"张","b":"文"}"#;
        let mapped = map_display_to_raw(raw, edited);
        assert_eq!(mapped, r#"{"a":"\u5f20","b":"文"}"#);
        assert_eq!(decoded(&mapped), edited);

        let raw = r#"{"a":"\u5f20"}"#;
        let edited = r#"{"a":"张","b":1}"#;
        let mapped = map_display_to_raw(raw, edited);
        assert_eq!(mapped, r#"{"a":"\u5f20","b":1}"#);
        assert_eq!(decoded(&mapped), edited);

        // Inserted JSON escapes are source: written back verbatim.
        let mapped = map_display_to_raw(r#"{"v":"hi"}"#, r#"{"v":"h\\i"}"#);
        assert_eq!(mapped, r#"{"v":"h\\i"}"#);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&mapped).unwrap()["v"], "h\\i");
        assert_eq!(fmt(&mapped, None), mapped);

        let mapped = map_display_to_raw(r#"{"v":"a"}"#, r#"{"v":"a \"b"}"#);
        assert_eq!(mapped, r#"{"v":"a \"b"}"#);

        let mapped = map_display_to_raw(r#"{"v":"a"}"#, r#"{"v":"a\nb"}"#);
        assert_eq!(mapped, r#"{"v":"a\nb"}"#);

        let raw = r#"{"name":"\u5f20","v":"a"}"#;
        let edited = r#"{"name":"张","v":"a\\b \"c\nd"}"#;
        let mapped = map_display_to_raw(raw, edited);
        assert_eq!(mapped, r#"{"name":"\u5f20","v":"a\\b \"c\nd"}"#);
        assert_eq!(decoded(&mapped), edited);

        let raw = r#"{"e":"\ud83d\ude00"}"#;
        assert_eq!(map_display_to_raw(raw, &decoded(raw)), raw);
        let edited = r#"{"e":"x😀y"}"#;
        let mapped = map_display_to_raw(raw, edited);
        assert_eq!(mapped, r#"{"e":"x\ud83d\ude00y"}"#);
        assert_eq!(decoded(&mapped), edited);

        let edited = r#"{"e":"😁"}"#;
        assert_eq!(map_display_to_raw(raw, edited), edited);

        let raw = r#"{"name":"\u5f20","nested":{"list":[1,2],"note":"\u4e2d"}}"#;
        assert_eq!(fmt(&map_display_to_raw(raw, &decoded(raw)), None), fmt(raw, None));

        let raw = r#"{"name":"\u5f20"}"#;
        let edited = r#"{"name":"李四"}"#;
        assert_eq!(map_display_to_raw(raw, edited), edited);
    }

    #[test]
    fn map_display_to_raw_handles_empty_and_long_inputs() {
        assert_eq!(map_display_to_raw("", ""), "");
        assert_eq!(map_display_to_raw("", "{}"), "{}");
        assert_eq!(map_display_to_raw(r#"{"a":1}"#, ""), "");
        // Past MAX_DIFF_UNITS the edit is one replace; the result is still the draft's source.
        let raw = format!("[{}]", "\"\\u5f20\",".repeat(30_000) + "1");
        let draft = decoded(&raw).replacen("张", "李", 1) + " ";
        let mapped = map_display_to_raw(&raw, &draft);
        assert_eq!(decoded(&mapped), draft);
    }

    #[test]
    fn parse_json_lossless_keeps_large_integers() {
        let value = parse_json_lossless(r#"{"id":87712409002717401,"sci":1.234567890123456789e20,"s":"1"}"#).unwrap();
        let text = value.to_string();
        assert!(text.contains("87712409002717401"), "{text}");
        // Digits are kept; serde_json normalises only the exponent marker (`e20` prints `e+20`), so
        // R5's "prints back unchanged" holds for the digits, not for the exponent's spelling.
        assert!(text.contains("1.234567890123456789e+20"), "{text}");
        let more = parse_json_lossless("[-87712409002717401.50,0.123456789012345678901234,1.0,1E5,1e999,-0]")
            .unwrap()
            .to_string();
        assert_eq!(more, "[-87712409002717401.50,0.123456789012345678901234,1.0,1e+5,1e+999,0]");
        assert_eq!(parse_json_lossless("[1,]").unwrap_err().position, 3);
        assert!(parse_json_lossless("{\n\"a\": }").is_err());
    }
}
