//! The JavaScript built-ins the Vue connection helpers lean on, with their exact edge
//! cases: `String.prototype.trim`, `decodeURIComponent` / `encodeURIComponent`, `Number()`,
//! `Math.round` and `URLSearchParams`.

use url::form_urlencoded;

/// A process-wide compiled `Regex`. Patterns translate JS syntax: `.` becomes [`DOT`], `\s`
/// becomes [`WS`] and `\d` becomes `[0-9]` (Rust's are Unicode-wide).
macro_rules! js_regex {
    ($pattern:expr) => {{
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex::Regex::new(&$pattern).expect("valid regex"))
    }};
}
pub(crate) use js_regex;

/// JS `.` without the `s` flag.
pub(crate) const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";
/// JS `\s`.
pub(crate) const WS: &str =
    r"[\t\n\x0B\x0C\r \xA0\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

/// ECMAScript WhiteSpace + LineTerminator (what `trim()` and `\s` match). Unlike
/// `char::is_whitespace` it includes U+FEFF and excludes U+0085.
pub(crate) fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
pub(crate) fn trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

/// `String.prototype.trimEnd`.
pub(crate) fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_js_whitespace)
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

/// `decodeURIComponent`; `None` where JS throws `URIError` (a bad escape or bad UTF-8).
pub(crate) fn decode_uri_component(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let escaped = |i: usize| -> Option<u8> {
        if bytes.get(i) != Some(&b'%') {
            return None;
        }
        Some(hex(*bytes.get(i + 1)?)? << 4 | hex(*bytes.get(i + 2)?)?)
    };
    while i < bytes.len() {
        if bytes[i] != b'%' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let lead = escaped(i)?;
        i += 3;
        let len = match lead {
            0x00..=0x7F => 1,
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return None,
        };
        let mut seq = vec![lead];
        for _ in 1..len {
            let next = escaped(i)?;
            if next & 0xC0 != 0x80 {
                return None;
            }
            seq.push(next);
            i += 3;
        }
        // Rejects overlong forms, surrogates and code points above U+10FFFF, as JS does.
        std::str::from_utf8(&seq).ok()?;
        out.extend_from_slice(&seq);
    }
    String::from_utf8(out).ok()
}

/// `try { decodeURIComponent(v) } catch { v }` (connectionUrl.ts `decodeUrlPart`).
pub(crate) fn decode_url_part(s: &str) -> String {
    decode_uri_component(s).unwrap_or_else(|| s.to_string())
}

/// `encodeURIComponent` (Rust strings hold no lone surrogates, so it never throws).
pub(crate) fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `Number(string)`: `NaN` when JS would give `NaN`.
pub(crate) fn number(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = t.strip_prefix(prefix) {
            return if !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix)) {
                digits.chars().fold(0.0, |acc, c| acc * radix as f64 + c.to_digit(radix).unwrap() as f64)
            } else {
                f64::NAN
            };
        }
    }
    let unsigned = t.strip_prefix(['+', '-']).unwrap_or(t);
    if unsigned == "Infinity" {
        return if t.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    // StrDecimalLiteral: digits, optional fraction, optional exponent; no "inf"/"nan" words.
    let valid = unsigned.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        && unsigned.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.')
        && unsigned != ".";
    if !valid {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// `Math.round` (halves round toward +Infinity).
pub(crate) fn round(v: f64) -> f64 {
    let floor = v.floor();
    if v - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// A port number from a JS `Number`, `None` when it is not a valid TCP port.
pub(crate) fn port(v: f64) -> Option<u16> {
    (v.fract() == 0.0 && (0.0..=65535.0).contains(&v)).then_some(v as u16)
}

/// `URLSearchParams` over an ordered list of pairs.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct SearchParams(pub(crate) Vec<(String, String)>);

/// Keys only: values may be secrets (`password=`).
impl std::fmt::Debug for SearchParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SearchParams").field(&self.0.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>()).finish()
    }
}

impl SearchParams {
    /// `new URLSearchParams(string)` (a leading `?` is dropped, as the constructor does).
    pub(crate) fn parse(s: &str) -> SearchParams {
        let s = s.strip_prefix('?').unwrap_or(s);
        SearchParams(form_urlencoded::parse(s.as_bytes()).into_owned().collect())
    }

    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub(crate) fn delete(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key);
    }

    /// Replaces the first `key` and drops the rest, or appends.
    pub(crate) fn set(&mut self, key: &str, value: &str) {
        match self.0.iter().position(|(k, _)| k == key) {
            Some(first) => {
                self.0[first].1 = value.to_string();
                let mut index = 0;
                self.0.retain(|(k, _)| {
                    index += 1;
                    index - 1 == first || k != key
                });
            }
            None => self.0.push((key.to_string(), value.to_string())),
        }
    }

    /// `toString()` (application/x-www-form-urlencoded).
    pub(crate) fn serialize(&self) -> String {
        form_urlencoded::Serializer::new(String::new()).extend_pairs(&self.0).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_uri_component_matches_js() {
        assert_eq!(decode_uri_component("a%20b%E4%BD%A0").as_deref(), Some("a b你"));
        assert_eq!(decode_uri_component("%2F%3a"), Some("/:".into()));
        assert_eq!(decode_uri_component("%ZZ"), None);
        assert_eq!(decode_uri_component("%C3"), None);
        assert_eq!(decode_uri_component("%C0%AF"), None);
        assert_eq!(decode_uri_component("%ED%A0%80"), None);
        assert_eq!(decode_uri_component("100%"), None);
        assert_eq!(decode_url_part("%ZZ"), "%ZZ");
    }

    #[test]
    fn encode_uri_component_matches_js() {
        assert_eq!(encode_uri_component("a b/é~*'()!"), "a%20b%2F%C3%A9~*'()!");
    }

    #[test]
    fn number_matches_js() {
        assert_eq!(number(" 12 "), 12.0);
        assert_eq!(number(""), 0.0);
        assert_eq!(number("0x10"), 16.0);
        assert_eq!(number("1e3"), 1000.0);
        assert!(number("12abc").is_nan());
        assert!(number("inf").is_nan());
        assert!(number("0x").is_nan());
    }

    #[test]
    fn round_matches_js() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(0.49999999999999994), 0.0);
    }

    #[test]
    fn search_params_set_and_serialize() {
        let mut p = SearchParams::parse("?a=1&b=x y&a=2");
        p.set("a", "3");
        assert_eq!(p.serialize(), "a=3&b=x+y");
        p.delete("b");
        p.set("c", "é");
        assert_eq!(p.serialize(), "a=3&c=%C3%A9");
    }
}
