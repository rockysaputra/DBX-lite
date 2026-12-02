//! The text helpers of `redisValuePresentation.ts` (RVP): display sanitising, the byte escapes, and
//! the JSON-to-YAML / JSON-to-XML renderers. Pure, no GPUI.
//!
//! JSON trees come in two readings, as in Vue:
//!
//! - **JS reading** ([`json_to_yaml_text`], [`json_to_xml_text`]): a `serde_json::Value` whose numbers are
//!   JS `Number`s, printed through `js_number_string` (`18000.0` prints `18000`, `1e21` prints `1e+21`,
//!   `-0` prints `0`). The `value` of a non-string Redis value (`from_json_value`) and the Vue spec calls.
//! - **Lossless reading** ([`json_source_to_yaml_text`], [`json_source_to_xml_text`]): the viewer's JSON
//!   text goes through `parseJsonPreservingLargeNumbers` (RVP:238-258). serde_json would print `-0` as `0` and
//!   `1e400` as `1e+400`, so the tree is read from the source text, never through `Value`.
//!
//! A lossless number (RVP's `isLosslessJsonNumber`) is an *object* `{ raw }` to the renderers: `isPlainObject`
//! is checked before `yamlScalar`'s lossless branch (RVP:289-327, :331-353), so it renders as a nested
//! `raw: "<literal>"` / `<raw>` element. That is Vue's actual output, kept as is (the plan's "literal
//! numbers" wording does not hold).

use std::collections::HashMap;

use serde_json::Value;

use crate::grid::edit::coercion::js_number_string;

/// `sanitizeRedisDisplayText` (RVP:569-581): keeps `\n`, `\r`, `\t`; drops every other `Cc` character
/// (C0, DEL, C1).
pub fn sanitize_display_text(value: &str) -> String {
    value.chars().filter(|c| matches!(c, '\n' | '\r' | '\t') || !c.is_control()).collect()
}

/// `escapeRedisBytes` (RVP:673-687): `\\` for 0x5c, printable ASCII kept, others `\xNN` (lower case).
pub fn escape_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        match byte {
            0x5c => out.push_str("\\\\"),
            0x20..=0x7e => out.push(byte as char),
            _ => push_hex_escape(&mut out, byte),
        }
    }
    out
}

/// `asciiBytesToText` (RVP:701-723): `\n`, `\r`, `\t` and printable ASCII kept, others `\xNN`.
pub fn ascii_text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        match byte {
            b'\n' | b'\r' | b'\t' | 0x20..=0x7e => out.push(byte as char),
            _ => push_hex_escape(&mut out, byte),
        }
    }
    out
}

/// `binaryBytesToText` (RVP:725-727): eight bits per byte, no separator.
pub fn binary_text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 8);
    for &byte in bytes {
        for shift in (0..8).rev() {
            out.push(if byte >> shift & 1 == 1 { '1' } else { '0' });
        }
    }
    out
}

fn push_hex_escape(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push_str("\\x");
    out.push(HEX[(byte >> 4) as usize] as char);
    out.push(HEX[(byte & 15) as usize] as char);
}

// ---------------------------------------------------------------------------------------------
// The tree the renderers walk
// ---------------------------------------------------------------------------------------------

/// A JSON value as the renderers see it: numbers are already their JS `String(n)` text, objects are in
/// JS key order.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Node>),
    Obj(Vec<(String, Node)>),
}

/// `Number(literal)`: an out-of-range literal such as `1e400` is infinity, as in JS (`as_f64` says NaN).
pub(crate) fn number_f64(number: &serde_json::Number) -> f64 {
    number.to_string().parse().unwrap_or(f64::NAN)
}

/// Keys that are canonical array indices (`"0"`, `"12"`, not `"01"`, below 2^32 - 1) come first in
/// ascending numeric order, then the other keys in insertion order (a JS object's own-key order).
pub(crate) fn is_array_index(key: &str) -> Option<u64> {
    let bytes = key.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 10
        || !bytes.iter().all(u8::is_ascii_digit)
        || (bytes[0] == b'0' && bytes.len() > 1)
    {
        return None;
    }
    key.parse::<u64>().ok().filter(|index| *index < 4_294_967_295)
}

fn js_key_order(entries: Vec<(String, Node)>) -> Vec<(String, Node)> {
    if !entries.iter().any(|(key, _)| is_array_index(key).is_some()) {
        return entries;
    }
    let (mut indexed, rest): (Vec<_>, Vec<_>) = entries.into_iter().partition(|(key, _)| is_array_index(key).is_some());
    indexed.sort_by_key(|(key, _)| is_array_index(key));
    indexed.extend(rest);
    indexed
}

impl Node {
    /// The JS reading of a `Value`: every number goes through `Number` (f64).
    pub(crate) fn from_value(value: &Value) -> Node {
        match value {
            Value::Null => Node::Null,
            Value::Bool(flag) => Node::Bool(*flag),
            Value::Number(number) => Node::Num(js_number_string(number_f64(number))),
            Value::String(text) => Node::Str(text.clone()),
            Value::Array(items) => Node::Arr(items.iter().map(Node::from_value).collect()),
            Value::Object(map) => {
                Node::Obj(js_key_order(map.iter().map(|(key, item)| (key.clone(), Node::from_value(item))).collect()))
            }
        }
    }

    /// The lossless reading of JSON source text (`parseJsonPreservingLargeNumbers`, SJF:23-27, :375-439).
    /// `None` for text that is not JSON.
    pub(crate) fn from_source(text: &str) -> Option<Node> {
        let mut parser = Parser { bytes: text.as_bytes(), at: 0 };
        let node = parser.value(0)?;
        parser.skip_space();
        (parser.at == parser.bytes.len()).then_some(node)
    }
}

/// `shouldPreserveJsonNumber` (SJF:429-439).
fn preserves_literal(raw: &str) -> bool {
    const MAX_SAFE: &str = "9007199254740991";
    if raw.contains(['.', 'e', 'E']) || raw == "-0" {
        return true;
    }
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    let digits = digits.trim_start_matches('0');
    digits.len() > MAX_SAFE.len() || (digits.len() == MAX_SAFE.len() && digits > MAX_SAFE)
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.skip_space();
        if self.bytes.get(self.at) == Some(&byte) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn word(&mut self, word: &str) -> bool {
        if self.bytes[self.at..].starts_with(word.as_bytes()) {
            self.at += word.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Option<Node> {
        // `format_json_source` already refuses deeper text; this keeps a direct call safe too.
        if depth > 1000 {
            return None;
        }
        self.skip_space();
        match *self.bytes.get(self.at)? {
            b'{' => {
                self.at += 1;
                let mut entries: Vec<(String, Node)> = Vec::new();
                let mut seen: HashMap<String, usize> = HashMap::new();
                if self.eat(b'}') {
                    return Some(Node::Obj(entries));
                }
                loop {
                    self.skip_space();
                    let key = self.string()?;
                    if !self.eat(b':') {
                        return None;
                    }
                    let item = self.value(depth + 1)?;
                    // A JS object keeps the first position and the last value of a repeated key.
                    match seen.get(&key) {
                        Some(&ix) => entries[ix].1 = item,
                        None => {
                            seen.insert(key.clone(), entries.len());
                            entries.push((key, item));
                        }
                    }
                    if self.eat(b',') {
                        continue;
                    }
                    return self.eat(b'}').then(|| Node::Obj(js_key_order(entries)));
                }
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                if self.eat(b']') {
                    return Some(Node::Arr(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if self.eat(b',') {
                        continue;
                    }
                    return self.eat(b']').then_some(Node::Arr(items));
                }
            }
            b'"' => self.string().map(Node::Str),
            b't' => self.word("true").then_some(Node::Bool(true)),
            b'f' => self.word("false").then_some(Node::Bool(false)),
            b'n' => self.word("null").then_some(Node::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn number(&mut self) -> Option<Node> {
        let start = self.at;
        if self.bytes.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        match self.bytes.get(self.at)? {
            b'0' => self.at += 1,
            b'1'..=b'9' => self.digits(),
            _ => return None,
        }
        if self.bytes.get(self.at) == Some(&b'.') {
            self.at += 1;
            let before = self.at;
            self.digits();
            if self.at == before {
                return None;
            }
        }
        if matches!(self.bytes.get(self.at), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.bytes.get(self.at), Some(b'+' | b'-')) {
                self.at += 1;
            }
            let before = self.at;
            self.digits();
            if self.at == before {
                return None;
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.at]).ok()?;
        // A number JS cannot hold exactly becomes a lossless `{ raw }` object (see the module docs).
        Some(if preserves_literal(raw) {
            Node::Obj(vec![("raw".to_owned(), Node::Str(raw.to_owned()))])
        } else {
            Node::Num(raw.to_owned())
        })
    }

    fn digits(&mut self) {
        while self.bytes.get(self.at).is_some_and(u8::is_ascii_digit) {
            self.at += 1;
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.bytes.get(self.at..self.at + 4)?;
        let text = std::str::from_utf8(digits).ok()?;
        let unit = u32::from_str_radix(text, 16).ok()?;
        self.at += 4;
        Some(unit)
    }

    /// A JSON string literal at `self.at`, unescaped. A lone surrogate escape becomes U+FFFD (a Rust
    /// `String` cannot hold one).
    fn string(&mut self) -> Option<String> {
        if self.bytes.get(self.at) != Some(&b'"') {
            return None;
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let run = self.at;
            while !matches!(self.bytes.get(self.at)?, b'"' | b'\\') {
                self.at += 1;
            }
            out.push_str(std::str::from_utf8(&self.bytes[run..self.at]).ok()?);
            if self.bytes[self.at] == b'"' {
                self.at += 1;
                return Some(out);
            }
            self.at += 1;
            match *self.bytes.get(self.at)? {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{8}'),
                b'f' => out.push('\u{c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    self.at += 1;
                    let unit = self.hex4()?;
                    self.at -= 1;
                    let ch = match unit {
                        0xD800..=0xDBFF if self.bytes[self.at + 1..].starts_with(b"\\u") => {
                            let save = self.at;
                            self.at += 3;
                            match self.hex4() {
                                Some(low @ 0xDC00..=0xDFFF) => {
                                    self.at -= 1;
                                    char::from_u32(0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00))
                                }
                                _ => {
                                    self.at = save;
                                    None
                                }
                            }
                        }
                        _ => char::from_u32(unit),
                    };
                    out.push(ch.unwrap_or('\u{FFFD}'));
                }
                _ => return None,
            }
            self.at += 1;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// YAML
// ---------------------------------------------------------------------------------------------

/// JS `\s` (ECMAScript WhiteSpace + LineTerminator; not U+0085, which Rust's `is_whitespace` has).
fn is_js_space(c: char) -> bool {
    matches!(c, '\u{9}'..='\u{d}' | '\u{20}' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// `yamlScalar` for a string (RVP:289-299): quote what YAML would read as another type.
fn yaml_string(text: &str) -> String {
    let bytes = text.as_bytes();
    let starts_like_scalar = {
        let has = |word: &str| bytes.len() >= word.len() && bytes[..word.len()].eq_ignore_ascii_case(word.as_bytes());
        let digit_after_sign = {
            let rest = if bytes.first() == Some(&b'-') { &bytes[1..] } else { bytes };
            rest.first().is_some_and(u8::is_ascii_digit)
        };
        has("null") || has("true") || has("false") || bytes.first() == Some(&b'~') || digit_after_sign
    };
    let special = |c: char| {
        matches!(
            c,
            ':' | '#' | '{' | '}' | '[' | ']' | ',' | '&' | '*' | '?' | '|' | '>' | '\'' | '"' | '%' | '@' | '`'
        )
    };
    if text.is_empty() || starts_like_scalar || text.chars().any(|c| special(c) || is_js_space(c)) {
        // `JSON.stringify` of a string; a Rust `String` has no lone surrogates to escape.
        serde_json::to_string(text).unwrap_or_else(|_| format!("\"{text}\""))
    } else {
        text.to_owned()
    }
}

fn yaml_scalar(node: &Node) -> String {
    match node {
        Node::Null => "null".to_owned(),
        Node::Bool(flag) => flag.to_string(),
        Node::Num(text) => text.clone(),
        Node::Str(text) => yaml_string(text),
        // Containers never reach a scalar position; `toYamlLines` takes them first.
        Node::Arr(_) | Node::Obj(_) => String::new(),
    }
}

fn is_container(node: &Node) -> bool {
    matches!(node, Node::Arr(_) | Node::Obj(_))
}

fn is_empty_container(node: &Node) -> bool {
    matches!(node, Node::Arr(items) if items.is_empty()) || matches!(node, Node::Obj(entries) if entries.is_empty())
}

/// `toYamlLines` (RVP:301-326).
fn yaml_lines(node: &Node, indent: usize) -> Vec<String> {
    let pad = "  ".repeat(indent);
    match node {
        Node::Arr(items) if items.is_empty() => vec![format!("{pad}[]")],
        Node::Arr(items) => items
            .iter()
            .flat_map(|item| {
                if is_container(item) {
                    let nested = yaml_lines(item, indent + 1);
                    let first = format!("{pad}- {}", nested[0].trim_start_matches(is_js_space));
                    std::iter::once(first).chain(nested.into_iter().skip(1)).collect::<Vec<_>>()
                } else {
                    vec![format!("{pad}- {}", yaml_scalar(item))]
                }
            })
            .collect(),
        Node::Obj(entries) if entries.is_empty() => vec![format!("{pad}{{}}")],
        Node::Obj(entries) => entries
            .iter()
            .flat_map(|(key, item)| {
                let key = yaml_string(key);
                if is_empty_container(item) {
                    vec![format!("{pad}{key}: {}", if matches!(item, Node::Arr(_)) { "[]" } else { "{}" })]
                } else if is_container(item) {
                    std::iter::once(format!("{pad}{key}:")).chain(yaml_lines(item, indent + 1)).collect()
                } else {
                    vec![format!("{pad}{key}: {}", yaml_scalar(item))]
                }
            })
            .collect(),
        scalar => vec![format!("{pad}{}", yaml_scalar(scalar))],
    }
}

pub(crate) fn node_to_yaml(node: &Node) -> String {
    format!("{}\n", yaml_lines(node, 0).join("\n"))
}

// ---------------------------------------------------------------------------------------------
// XML
// ---------------------------------------------------------------------------------------------

fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// `xmlTag` (RVP:331-335). The `[^\w.-]` replacement runs per UTF-16 code unit, so an astral character
/// becomes two underscores.
fn xml_tag(name: &str) -> String {
    let mut tag = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
            tag.push(c);
        } else {
            for _ in 0..c.len_utf16() {
                tag.push('_');
            }
        }
    }
    if tag.is_empty() {
        return "item".to_owned();
    }
    if tag.starts_with('-') || tag.contains('.') || tag.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{tag}")
    } else {
        tag
    }
}

/// `toXmlNodes` (RVP:337-353).
fn xml_nodes(node: &Node, name: &str, indent: usize) -> String {
    let pad = "  ".repeat(indent);
    let tag = xml_tag(name);
    match node {
        Node::Arr(items) => items
            .iter()
            .map(|item| xml_nodes(item, if tag == "root" { "item" } else { &tag }, indent))
            .collect::<Vec<_>>()
            .join("\n"),
        Node::Obj(entries) => {
            let inner =
                entries.iter().map(|(key, item)| xml_nodes(item, key, indent + 1)).collect::<Vec<_>>().join("\n");
            format!("{pad}<{tag}>\n{inner}\n{pad}</{tag}>")
        }
        scalar => {
            let text = match scalar {
                Node::Null => String::new(),
                Node::Bool(flag) => xml_escape(&flag.to_string()),
                Node::Num(text) | Node::Str(text) => xml_escape(text),
                Node::Arr(_) | Node::Obj(_) => String::new(),
            };
            format!("{pad}<{tag}>{text}</{tag}>")
        }
    }
}

pub(crate) fn node_to_xml(node: &Node) -> String {
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{}", xml_nodes(node, "root", 0))
}

/// `jsonToYamlText` (RVP:282-284) over a JS-read value: JS-number values only (msgpack / non-string
/// values), never a `parse_json_lossless` tree. Decoded JSON text goes through
/// `JsonDetail::yaml_text`.
pub fn json_to_yaml_text(value: &Value) -> String {
    node_to_yaml(&Node::from_value(value))
}

/// `jsonToXmlText` (RVP:286-288) over a JS-read value: JS-number values only, never a
/// `parse_json_lossless` tree. Decoded JSON text goes through `JsonDetail::xml_text`.
pub fn json_to_xml_text(value: &Value) -> String {
    node_to_xml(&Node::from_value(value))
}

/// `jsonToYamlText(parseJsonPreservingLargeNumbers(text))`: the lossless reading. `None` when `text` is
/// not JSON.
pub fn json_source_to_yaml_text(text: &str) -> Option<String> {
    Node::from_source(text).map(|node| node_to_yaml(&node))
}

/// `jsonToXmlText(parseJsonPreservingLargeNumbers(text))`. `None` when `text` is not JSON.
pub fn json_source_to_xml_text(text: &str) -> Option<String> {
    Node::from_source(text).map(|node| node_to_xml(&node))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn sanitize_strips_c1_and_nul() {
        // spec :22-48
        assert_eq!(sanitize_display_text("before\u{85}after"), "beforeafter");
        assert_eq!(
            sanitize_display_text("send_message_to_esb\u{6}\u{16}\u{6}\u{16}send_message_to_esb"),
            "send_message_to_esbsend_message_to_esb"
        );
        assert_eq!(sanitize_display_text("a\0b\u{7f}c\u{9f}d"), "abcd");
        assert_eq!(sanitize_display_text("emoji 😀 \u{a0}\u{ad}"), "emoji 😀 \u{a0}\u{ad}");
    }

    #[test]
    fn sanitize_keeps_whitespace() {
        // spec :31-34
        assert_eq!(sanitize_display_text("line1\nline2\tvalue\r\n"), "line1\nline2\tvalue\r\n");
    }

    #[test]
    fn ascii_text_escapes_non_printable() {
        assert_eq!(ascii_text(b"ab\n\r\t\x06\x16 ~\x7f\xff\\"), "ab\n\r\t\\x06\\x16 ~\\x7f\\xff\\");
        assert_eq!(ascii_text(&[]), "");
    }

    #[test]
    fn binary_text_is_8_bits_per_byte_no_separator() {
        assert_eq!(binary_text(&[0xac, 0xed, 0x00, 0x05]), "10101100111011010000000000000101");
        assert_eq!(binary_text(&[]), "");
        assert_eq!(binary_text(b"s"), "01110011");
    }

    #[test]
    fn escape_bytes_doubles_backslash() {
        assert_eq!(escape_bytes(&[0x5c, 0x41, 0x00, 0x7f, 0x20, 0x7e, 0xac]), "\\\\A\\x00\\x7f ~\\xac");
        assert_eq!(escape_bytes(&[0xac, 0xed, 0x00, 0x05]), "\\xac\\xed\\x00\\x05");
    }

    #[test]
    fn yaml_scalars_quote_like_vue() {
        // spec :333-336
        let value = json!({ "port": "6379", "flag": "true", "label": "hello world", "none": "null" });
        assert_eq!(
            json_to_yaml_text(&value),
            "port: \"6379\"\nflag: \"true\"\nlabel: \"hello world\"\nnone: \"null\"\n"
        );
        assert_eq!(yaml_string(""), "\"\"");
        assert_eq!(yaml_string("~x"), "\"~x\"");
        assert_eq!(yaml_string("-1"), "\"-1\"");
        assert_eq!(yaml_string("-"), "-");
        assert_eq!(yaml_string("NULL"), "\"NULL\"");
        assert_eq!(yaml_string("a:b"), "\"a:b\"");
        assert_eq!(yaml_string("a\u{a0}b"), "\"a\u{a0}b\"");
        assert_eq!(yaml_string("a\u{85}b"), "a\u{85}b");
        assert_eq!(yaml_string("é"), "é");
        assert_eq!(yaml_string("nullable"), "\"nullable\"");
    }

    #[test]
    fn yaml_renders_json_values() {
        // spec :320-332
        let value = json!({ "id": 1, "name": "Ada", "tags": ["redis", "db"], "meta": { "host": "localhost", "port": 6379 }, "empty": {}, "items": [] });
        assert_eq!(
            json_to_yaml_text(&value),
            "id: 1\nname: Ada\ntags:\n  - redis\n  - db\nmeta:\n  host: localhost\n  port: 6379\nempty: {}\nitems: []\n"
        );
        assert_eq!(
            json_to_yaml_text(&json!([{ "a": 1, "b": [{ "c": 2 }] }, [1, [2, 3]], "x"])),
            "- a: 1\n  b:\n    - c: 2\n- - 1\n  - - 2\n    - 3\n- x\n"
        );
        assert_eq!(json_to_yaml_text(&json!([])), "[]\n");
        assert_eq!(json_to_yaml_text(&json!("scalar")), "scalar\n");
    }

    #[test]
    fn xml_renders_json_values() {
        // spec :337-340
        assert_eq!(
            json_to_xml_text(&json!({ "id": 1, "name": "Ada", "tags": ["redis", "db"] })),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root>\n  <id>1</id>\n  <name>Ada</name>\n  <tags>redis</tags>\n  <tags>db</tags>\n</root>"
        );
    }

    #[test]
    fn xml_escapes_text_and_sanitizes_tags() {
        // spec :341-344
        assert_eq!(
            json_to_xml_text(&json!({ "query": "a < \"b\" & c", "1st": "entry" })),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root>\n  <query>a &lt; &quot;b&quot; &amp; c</query>\n  <_1st>entry</_1st>\n</root>"
        );
        assert_eq!(xml_tag("x.y"), "_x.y");
        assert_eq!(xml_tag("-z"), "_-z");
        assert_eq!(xml_tag("a b"), "a_b");
        assert_eq!(xml_tag("😀"), "__");
        assert_eq!(xml_tag("é"), "_");
    }

    #[test]
    fn xml_empty_key_uses_item() {
        // spec :345-348
        assert_eq!(
            json_to_xml_text(&json!({ "": 1 })),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root>\n  <item>1</item>\n</root>"
        );
    }

    #[test]
    fn yaml_xml_order_integer_keys_first() {
        let text = r#"{"b":1,"2":"c","0":"a","01":"d","1":"e","4294967295":"x","4294967294":"y"}"#;
        let expected = "\"0\": a\n\"1\": e\n\"2\": c\n\"4294967294\": y\nb: 1\n\"01\": d\n\"4294967295\": x\n";
        assert_eq!(json_source_to_yaml_text(text).unwrap(), expected);
        let value: Value = serde_json::from_str(text).unwrap();
        assert_eq!(json_to_yaml_text(&value), expected);
        assert!(json_source_to_xml_text(text)
            .unwrap()
            .starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root>\n  <_0>a</_0>\n  <_1>e</_1>"));
        // A repeated key keeps its first position and its last value.
        assert_eq!(json_source_to_yaml_text(r#"{"dup":1,"x":2,"dup":3}"#).unwrap(), "dup: 3\nx: 2\n");
    }

    #[test]
    fn numbers_print_like_js() {
        // The JS reading: `String(Number)`.
        let value: Value = serde_json::from_str("[1e21,-0,18000.0,1e-7,123456789012345678901234567890,1.5]").unwrap();
        assert_eq!(json_to_yaml_text(&value), "- 1e+21\n- 0\n- 18000\n- 1e-7\n- 1.2345678901234568e+29\n- 1.5\n");
        // The lossless reading keeps a literal JS cannot hold exactly, as the nested `raw` object Vue renders
        // (an object is tested before `yamlScalar`'s lossless branch), and a safe integer as `String(n)`.
        let source = r#"[1e21,-0,18000.0,12,-12,87712409002717401,1e400,9007199254740991,9007199254740992]"#;
        assert_eq!(
            json_source_to_yaml_text(source).unwrap(),
            "- raw: \"1e21\"\n- raw: \"-0\"\n- raw: \"18000.0\"\n- 12\n- -12\n- raw: \"87712409002717401\"\n- raw: \"1e400\"\n- 9007199254740991\n- raw: \"9007199254740992\"\n"
        );
        assert_eq!(
            json_source_to_xml_text("[1e400]").unwrap(),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<item>\n  <raw>1e400</raw>\n</item>"
        );
    }

    #[test]
    fn source_parser_unescapes_strings() {
        let node = Node::from_source(r#"{"a\u0041":"\ud83d\ude00\n\"\\\/\u5f20","lone":"\ud83d"}"#).unwrap();
        assert_eq!(
            node,
            Node::Obj(vec![
                ("aA".into(), Node::Str("😀\n\"\\/张".into())),
                ("lone".into(), Node::Str("\u{FFFD}".into())),
            ])
        );
        assert!(Node::from_source("{").is_none());
        assert!(Node::from_source("[1,]").is_none());
        assert!(Node::from_source("1 2").is_none());
    }
}
