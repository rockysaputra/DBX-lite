//! JavaScript semantics the Redis codecs depend on: `TextDecoder`, object key order, `parseFloat` and
//! `JSON.stringify` number text (P5.3 Task 2; plan R9 and R11).

use serde_json::Number;

use crate::grid::edit::coercion::js_number_string;

/// `new TextDecoder("utf-8").decode(bytes)`: lossy (U+FFFD per maximal invalid subpart) and a leading
/// U+FEFF is dropped (`ignoreBOM` is false).
pub fn decode_text_lossy(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_owned(),
        None => text.into_owned(),
    }
}

/// [`decode_text_lossy`] over an owned buffer: valid UTF-8 (the common case) is taken without a second copy and
/// the BOM is dropped in place, so a 50 MiB output peaks near 1x, not 2-3x.
pub fn decode_text_lossy_owned(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(mut text) => {
            if text.starts_with('\u{feff}') {
                text.drain(..'\u{feff}'.len_utf8());
            }
            text
        }
        Err(error) => decode_text_lossy(error.as_bytes()),
    }
}

/// `new TextDecoder("utf-8", { fatal: true }).decode(bytes)`: `None` on invalid UTF-8. A valid input
/// also loses a leading U+FEFF.
pub fn decode_text_fatal(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(text).to_owned())
}

/// The array index a property key spells (`"0"`, `"17"`; not `"01"`, not 2^32 - 1 or more).
fn array_index(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    let value: u64 = key.parse().ok()?;
    (value < u64::from(u32::MAX)).then_some(value as u32)
}

/// Positions of `keys` in the order a JS object lists them: canonical array indices ascending, then the
/// rest in insertion order.
pub fn js_key_order_indices(keys: &[String]) -> Vec<usize> {
    let mut indexed: Vec<(u32, usize)> = Vec::new();
    let mut rest: Vec<usize> = Vec::new();
    for (position, key) in keys.iter().enumerate() {
        match array_index(key) {
            Some(index) => indexed.push((index, position)),
            None => rest.push(position),
        }
    }
    indexed.sort_unstable();
    indexed.into_iter().map(|(_, position)| position).chain(rest).collect()
}

/// The keys of a JS object in `Object.keys` order, given the keys in insertion order (distinct).
pub fn js_object_key_order(keys: Vec<String>) -> Vec<String> {
    let order = js_key_order_indices(&keys);
    let mut slots: Vec<Option<String>> = keys.into_iter().map(Some).collect();
    order.into_iter().filter_map(|position| slots[position].take()).collect()
}

/// `JSON.stringify(f)` as a JSON number; `None` for NaN and infinities (they print as `null`, R9).
pub fn json_number(f: f64) -> Option<Number> {
    if !f.is_finite() {
        return None;
    }
    serde_json::from_str::<Number>(&js_number_string(f)).ok()
}

/// ECMAScript WhiteSpace and LineTerminator (not Rust's `char::is_whitespace`: U+FEFF is in, U+0085 is out).
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\u{b}'
            | '\u{c}'
            | '\r'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    ) || ('\u{2000}'..='\u{200a}').contains(&c)
}

/// JS `parseFloat(text)` (R11): skip leading whitespace, read the longest StrDecimalLiteral prefix, NaN
/// when there is none.
pub fn js_parse_float(text: &str) -> f64 {
    let s = text.trim_start_matches(is_js_whitespace);
    let b = s.as_bytes();
    let mut i = 0;
    let negative = match b.first() {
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
    if s[i..].starts_with("Infinity") {
        return if negative { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let int_digits = digits(i);
    let mut end = i + int_digits;
    let mut mantissa_digits = int_digits;
    if b.get(end) == Some(&b'.') {
        let frac = digits(end + 1);
        // "5." is a number, "." alone is not.
        if int_digits > 0 || frac > 0 {
            end += 1 + frac;
            mantissa_digits += frac;
        }
    }
    if mantissa_digits == 0 {
        return f64::NAN;
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let mut exp = end + 1;
        if matches!(b.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        let exp_digits = digits(exp);
        if exp_digits > 0 {
            end = exp + exp_digits;
        }
    }
    s[..end].parse::<f64>().unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossy_strips_one_leading_bom_and_replaces_invalid_bytes() {
        assert_eq!(decode_text_lossy(b"\xef\xbb\xbfab"), "ab");
        assert_eq!(decode_text_lossy("\u{feff}\u{feff}x".as_bytes()), "\u{feff}x");
        assert_eq!(decode_text_lossy(b"a\xffb"), "a\u{fffd}b");
        assert_eq!(decode_text_lossy(b""), "");
    }

    #[test]
    fn fatal_rejects_invalid_and_strips_bom() {
        assert_eq!(decode_text_fatal(b"a\xffb"), None);
        assert_eq!(decode_text_fatal(b"\xef\xbb\xbfhi").as_deref(), Some("hi"));
        assert_eq!(decode_text_fatal("héllo".as_bytes()).as_deref(), Some("héllo"));
    }

    #[test]
    fn key_order_puts_canonical_indices_first() {
        let keys = ["b", "2", "a", "10", "01", "1"].map(String::from).to_vec();
        assert_eq!(js_object_key_order(keys), ["1", "2", "10", "b", "a", "01"]);
        let keys = ["4294967294", "4294967295", "0"].map(String::from).to_vec();
        assert_eq!(js_object_key_order(keys), ["0", "4294967294", "4294967295"]);
    }

    #[test]
    fn json_number_is_none_for_non_finite() {
        assert!(json_number(f64::NAN).is_none());
        assert!(json_number(f64::INFINITY).is_none());
        assert_eq!(json_number(1e21).unwrap().to_string(), "1e+21");
        assert_eq!(json_number(-0.0).unwrap().to_string(), "0");
        assert_eq!(json_number(1.5).unwrap().to_string(), "1.5");
    }

    #[test]
    fn parse_float_matches_js_on_the_named_cases() {
        let cases: [(&str, f64); 10] = [
            ("1.5abc", 1.5),
            (".5", 0.5),
            ("5.", 5.0),
            ("0x10", 0.0),
            ("  7", 7.0),
            ("Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
            ("1e3", 1000.0),
            ("1e", 1.0),
            ("1e3x", 1000.0),
        ];
        for (input, expected) in cases {
            assert_eq!(js_parse_float(input), expected, "{input}");
        }
        for input in ["", "-", ".", "abc", "+", "e5", "\u{85}1", "١٢"] {
            assert!(js_parse_float(input).is_nan(), "{input:?}");
        }
        assert_eq!(js_parse_float("\u{feff}\t7"), 7.0);
        assert!(js_parse_float("-0").is_sign_negative());
    }
}
