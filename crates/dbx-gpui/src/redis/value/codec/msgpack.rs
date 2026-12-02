//! MessagePack decoding, hand written (`lib/redis/codec/msgpack.ts:1-55` over `@msgpack/msgpack` 3.1.3 with
//! its defaults). The decoder is iterative, so a crafted nesting cannot overflow the stack.
//!
//! Library semantics kept here (`node_modules/@msgpack/msgpack/src/Decoder.ts`):
//! - `useBigInt64` is false: int64 / uint64 are `high * 2^32 + low` in `f64`.
//! - A map key must be a string or a number (`String(key)` is the property); `"__proto__"` is an error.
//! - Trailing bytes are an error; every other malformed input is too (all of them map to `None`).
//! - Ext `-1` is a timestamp (`Date`, length 4, 8 or 12; `toJsonable` turns it into `{}`); any other ext is
//!   `{ type, data }`.
//! - A `str` of up to 200 bytes goes through `utf8DecodeJs` (lax: it never rejects, it can read past its own
//!   end, and it can build lone surrogates); a longer one through `TextDecoder` (lossy, BOM stripped).
//!
//! A Rust `String` cannot hold a lone surrogate, so U+FFFD stands in for one (R9).

use serde_json::{Map, Value};

use super::base64::encode_base64;
use super::js::{decode_text_fatal, decode_text_lossy, js_key_order_indices, json_number};
use crate::grid::edit::coercion::js_number_string;

#[derive(Clone, PartialEq)]
pub struct MsgpackDetail {
    pub formatted_text: String,
    pub value: Value,
}

// Rule 7: the decoded value is user data, only the text length and the value's kind are printed.
impl std::fmt::Debug for MsgpackDetail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match &self.value {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        f.debug_struct("MsgpackDetail")
            .field("formatted_len", &self.formatted_text.len())
            .field("value_kind", &kind)
            .finish()
    }
}

/// `@msgpack/msgpack`'s Decoder has no depth limit, but `toJsonable` and `JSON.stringify` overflow Node's stack
/// near 1,490 nested arrays or 3,820 nested maps (measured on Node 26), so Vue shows such a value as undecodable.
/// The brief's 10,000 does not fit a 2 MiB thread (`serde_json` recursion overflows it in a debug build between
/// 3,000 and 4,000 levels, and the pretty text grows with depth squared), so the bound is 2,000 and a deeper value is
/// `None`. Only a map nested more than 2,000 deep (Node copes to about 3,800) differs from Vue.
const MAX_DEPTH: usize = 2_000;

/// `decodeMsgpack` (`MSG:7-20`). `None` for empty input and for any decode error (including trailing bytes).
/// A top-level string's `formatted_text` is the string itself, otherwise `JSON.stringify(value, null, 2)`.
pub fn decode_msgpack(bytes: &[u8]) -> Option<MsgpackDetail> {
    if bytes.is_empty() {
        return None;
    }
    let (value, trailing) = Decoder { bytes, pos: 0 }.decode()?;
    if trailing {
        return None;
    }
    let formatted_text = match &value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).ok()?,
    };
    Some(MsgpackDetail { formatted_text, value })
}

/// A decoded item: its `toJsonable` value, plus the property text when it can be a map key (a string or a
/// number).
struct Item {
    value: Value,
    key: Option<String>,
}

impl Item {
    fn plain(value: Value) -> Self {
        Self { value, key: None }
    }
}

enum Frame {
    Array { size: usize, items: Vec<Value> },
    Map { size: usize, count: usize, pairs: Map<String, Value>, key: Option<String> },
}

struct Decoder<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Decoder<'_> {
    fn take(&mut self, len: usize) -> Option<&[u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn be<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn len8(&mut self) -> Option<usize> {
        Some(usize::from(self.u8()?))
    }

    fn len16(&mut self) -> Option<usize> {
        Some(usize::from(u16::from_be_bytes(self.be()?)))
    }

    fn len32(&mut self) -> Option<usize> {
        Some(u32::from_be_bytes(self.be()?) as usize)
    }

    fn number(&mut self, f: f64, as_key: bool) -> Item {
        Item { value: json_number(f).map_or(Value::Null, Value::Number), key: as_key.then(|| js_number_string(f)) }
    }

    /// Decodes one value; `(value, trailing)` where `trailing` says bytes remain after it.
    fn decode(mut self) -> Option<(Value, bool)> {
        let mut stack: Vec<Frame> = Vec::new();
        loop {
            let as_key = matches!(stack.last(), Some(Frame::Map { key: None, .. }));
            let head = self.u8()?;
            let mut item = match head {
                0x00..=0x7f => self.number(f64::from(head), as_key),
                0xe0..=0xff => self.number(f64::from(head as i8), as_key),
                0x80..=0x8f | 0xde | 0xdf => {
                    let size = match head {
                        0xde => self.len16()?,
                        0xdf => self.len32()?,
                        _ => usize::from(head - 0x80),
                    };
                    if size == 0 {
                        Item::plain(Value::Object(Map::new()))
                    } else {
                        if as_key || stack.len() >= MAX_DEPTH {
                            return None;
                        }
                        stack.push(Frame::Map { size, count: 0, pairs: Map::new(), key: None });
                        continue;
                    }
                }
                0x90..=0x9f | 0xdc | 0xdd => {
                    let size = match head {
                        0xdc => self.len16()?,
                        0xdd => self.len32()?,
                        _ => usize::from(head - 0x90),
                    };
                    if size == 0 {
                        Item::plain(Value::Array(Vec::new()))
                    } else {
                        if as_key || stack.len() >= MAX_DEPTH {
                            return None;
                        }
                        // The declared size is untrusted: never reserve more than the input could fill.
                        let items = Vec::with_capacity(size.min(self.bytes.len() - self.pos));
                        stack.push(Frame::Array { size, items });
                        continue;
                    }
                }
                0xa0..=0xbf => self.string(usize::from(head - 0xa0), as_key)?,
                0xd9 => {
                    let len = self.len8()?;
                    self.string(len, as_key)?
                }
                0xda => {
                    let len = self.len16()?;
                    self.string(len, as_key)?
                }
                0xdb => {
                    let len = self.len32()?;
                    self.string(len, as_key)?
                }
                0xc0 => Item::plain(Value::Null),
                0xc2 => Item::plain(Value::Bool(false)),
                0xc3 => Item::plain(Value::Bool(true)),
                0xca => {
                    let v = f32::from_be_bytes(self.be()?);
                    self.number(f64::from(v), as_key)
                }
                0xcb => {
                    let v = f64::from_be_bytes(self.be()?);
                    self.number(v, as_key)
                }
                0xcc => {
                    let v = self.u8()?;
                    self.number(f64::from(v), as_key)
                }
                0xcd => {
                    let v = u16::from_be_bytes(self.be()?);
                    self.number(f64::from(v), as_key)
                }
                0xce => {
                    let v = u32::from_be_bytes(self.be()?);
                    self.number(f64::from(v), as_key)
                }
                0xcf => {
                    let v = self.be::<8>()?;
                    let high = u32::from_be_bytes(v[..4].try_into().ok()?);
                    let low = u32::from_be_bytes(v[4..].try_into().ok()?);
                    self.number(f64::from(high) * 4_294_967_296.0 + f64::from(low), as_key)
                }
                0xd0 => {
                    let v = self.u8()? as i8;
                    self.number(f64::from(v), as_key)
                }
                0xd1 => {
                    let v = i16::from_be_bytes(self.be()?);
                    self.number(f64::from(v), as_key)
                }
                0xd2 => {
                    let v = i32::from_be_bytes(self.be()?);
                    self.number(f64::from(v), as_key)
                }
                0xd3 => {
                    let v = self.be::<8>()?;
                    let high = i32::from_be_bytes(v[..4].try_into().ok()?);
                    let low = u32::from_be_bytes(v[4..].try_into().ok()?);
                    self.number(f64::from(high) * 4_294_967_296.0 + f64::from(low), as_key)
                }
                0xc4 | 0xc5 | 0xc6 => {
                    let len = match head {
                        0xc4 => self.len8()?,
                        0xc5 => self.len16()?,
                        _ => self.len32()?,
                    };
                    let data = self.take(len)?;
                    if as_key {
                        return None;
                    }
                    Item::plain(bin_value(data))
                }
                0xd4..=0xd8 => {
                    let len = 1usize << (head - 0xd4);
                    self.extension(len, as_key)?
                }
                0xc7 | 0xc8 | 0xc9 => {
                    let len = match head {
                        0xc7 => self.len8()?,
                        0xc8 => self.len16()?,
                        _ => self.len32()?,
                    };
                    self.extension(len, as_key)?
                }
                // 0xc1 (never used) is the only byte left.
                _ => return None,
            };
            // Hand the finished item to its parents.
            loop {
                match stack.last_mut() {
                    None => return Some((item.value, self.pos < self.bytes.len())),
                    Some(Frame::Array { size, items }) => {
                        items.push(item.value);
                        if items.len() < *size {
                            break;
                        }
                        let Some(Frame::Array { items, .. }) = stack.pop() else { return None };
                        item = Item::plain(Value::Array(items));
                    }
                    Some(Frame::Map { key, .. }) if key.is_none() => {
                        let text = item.key?;
                        if text == "__proto__" {
                            return None;
                        }
                        *key = Some(text);
                        break;
                    }
                    Some(Frame::Map { size, count, pairs, key }) => {
                        // A repeated key keeps its first position and takes the later value.
                        pairs.insert(key.take()?, item.value);
                        *count += 1;
                        if *count < *size {
                            break;
                        }
                        let Some(Frame::Map { pairs, .. }) = stack.pop() else { return None };
                        item = Item::plain(Value::Object(in_js_order(pairs)));
                    }
                }
            }
        }
    }

    /// `str` of `len` bytes starting here (the length header is already read).
    fn string(&mut self, len: usize, as_key: bool) -> Option<Item> {
        let start = self.pos;
        self.take(len)?;
        let text = if len > 200 {
            decode_text_lossy(&self.bytes[start..start + len])
        } else {
            utf8_decode_js(self.bytes, start, len)
        };
        Some(Item { key: as_key.then(|| text.clone()), value: Value::String(text) })
    }

    /// `ext` of `len` data bytes (the length header is read; the type byte comes next).
    fn extension(&mut self, len: usize, as_key: bool) -> Option<Item> {
        let ext_type = self.u8()? as i8;
        let data = self.take(len)?;
        if as_key {
            return None;
        }
        if ext_type == -1 {
            // timestamp: a `Date`, which `toJsonable` turns into `{}`.
            return matches!(len, 4 | 8 | 12).then(|| Item::plain(Value::Object(Map::new())));
        }
        let mut object = Map::new();
        object.insert("type".to_owned(), Value::Number(i64::from(ext_type).into()));
        object.insert("data".to_owned(), bin_value(data));
        Some(Item::plain(Value::Object(object)))
    }
}

/// `toJsonable` of a `Uint8Array`: a UTF-8 text (fatal decode), else `{ "$bytes": base64 }`.
fn bin_value(data: &[u8]) -> Value {
    match decode_text_fatal(data) {
        Some(text) => Value::String(text),
        None => {
            let mut object = Map::new();
            object.insert("$bytes".to_owned(), Value::String(encode_base64(data)));
            Value::Object(object)
        }
    }
}

/// `Object.entries` order of a plain object built from `pairs` (insertion order).
fn in_js_order(pairs: Map<String, Value>) -> Map<String, Value> {
    let entries: Vec<(String, Value)> = pairs.into_iter().collect();
    let keys: Vec<String> = entries.iter().map(|(key, _)| key.clone()).collect();
    let order = js_key_order_indices(&keys);
    if order.iter().enumerate().all(|(slot, &position)| slot == position) {
        return entries.into_iter().collect();
    }
    let mut slots: Vec<Option<(String, Value)>> = entries.into_iter().map(Some).collect();
    order.into_iter().filter_map(|position| slots[position].take()).collect()
}

/// `utf8DecodeJs` (`utils/utf8.ts:109-150`) over `bytes[offset..offset + len]`. It pushes raw UTF-16 code
/// units and never fails: a stray byte becomes the code unit of the same value, and a lead byte reads its
/// continuation bytes from whatever follows (past `end`, and past the buffer as zeros).
fn utf8_decode_js(bytes: &[u8], offset: usize, len: usize) -> String {
    let end = offset + len;
    let at = |i: usize| u32::from(bytes.get(i).copied().unwrap_or(0));
    let mut units: Vec<u16> = Vec::with_capacity(len);
    let mut i = offset;
    while i < end {
        let byte1 = at(i);
        i += 1;
        if byte1 & 0x80 == 0 {
            units.push(byte1 as u16);
        } else if byte1 & 0xe0 == 0xc0 {
            let byte2 = at(i) & 0x3f;
            i += 1;
            units.push((((byte1 & 0x1f) << 6) | byte2) as u16);
        } else if byte1 & 0xf0 == 0xe0 {
            let byte2 = at(i) & 0x3f;
            let byte3 = at(i + 1) & 0x3f;
            i += 2;
            // `fromCharCode` keeps the low 16 bits (the lead's 0x1f mask leaves bit 16 set).
            units.push((((byte1 & 0x1f) << 12) | (byte2 << 6) | byte3) as u16);
        } else if byte1 & 0xf8 == 0xf0 {
            let byte2 = at(i) & 0x3f;
            let byte3 = at(i + 1) & 0x3f;
            let byte4 = at(i + 2) & 0x3f;
            i += 3;
            let mut unit = ((byte1 & 0x07) << 18) | (byte2 << 12) | (byte3 << 6) | byte4;
            if unit > 0xffff {
                unit -= 0x10000;
                units.push((((unit >> 10) & 0x3ff) | 0xd800) as u16);
                unit = 0xdc00 | (unit & 0x3ff);
            }
            units.push(unit as u16);
        } else {
            units.push(byte1 as u16);
        }
    }
    String::from_utf16(&units).unwrap_or_else(|_| String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: &[u8]) -> Option<String> {
        decode_msgpack(bytes).map(|d| d.formatted_text)
    }

    #[test]
    fn scalars_and_containers() {
        assert_eq!(text(&[0xc0]).as_deref(), Some("null"));
        assert_eq!(text(&[0x93, 1, 2, 3]).as_deref(), Some("[\n  1,\n  2,\n  3\n]"));
        assert_eq!(text(&[0xa2, b'h', b'i']).as_deref(), Some("hi"));
        assert_eq!(text(&[0xcb, 0x7f, 0xf8, 0, 0, 0, 0, 0, 0]).as_deref(), Some("null"));
    }

    #[test]
    fn errors_are_none() {
        assert!(decode_msgpack(&[]).is_none());
        assert!(decode_msgpack(&[0xc1]).is_none());
        assert!(decode_msgpack(&[0x01, 0x02]).is_none());
        assert!(decode_msgpack(&[0x92, 0x01]).is_none());
        // a bin key, a nil key, a __proto__ key
        assert!(decode_msgpack(&[0x81, 0xc4, 0x01, 0x61, 0x01]).is_none());
        assert!(decode_msgpack(&[0x81, 0xc0, 0x01]).is_none());
        assert!(decode_msgpack(&[0x81, 0xa9, b'_', b'_', b'p', b'r', b'o', b't', b'o', b'_', b'_', 0x01]).is_none());
    }

    #[test]
    fn integer_keys_come_first_and_duplicates_keep_the_first_slot() {
        // { "b": 1, 2: 2, "a": 3, 1: 4, "b": 5 }
        let bytes = [0x85, 0xa1, b'b', 1, 2, 2, 0xa1, b'a', 3, 1, 4, 0xa1, b'b', 5];
        assert_eq!(decode_msgpack(&bytes).unwrap().value.to_string(), r#"{"1":4,"2":2,"b":5,"a":3}"#);
    }

    #[test]
    fn int64_beyond_2_53_is_a_double() {
        let max = [0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(text(&max).as_deref(), Some("18446744073709552000"));
        let min = [0xd3, 0x80, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(text(&min).as_deref(), Some("-9223372036854776000"));
    }

    #[test]
    fn short_strings_use_the_lax_decoder() {
        assert_eq!(text(&[0xa3, b'a', 0xff, b'b']).as_deref(), Some("a\u{ff}b"));
        // 0xe2 0x82 is a truncated 3-byte sequence: it reads the next byte too (here the `x`).
        assert_eq!(text(&[0xa3, 0xe2, 0x82, b'x']).map(|s| s.chars().count()), Some(1));
        // a long invalid string is lossy instead
        let mut long = vec![0xd9, 201];
        long.extend(std::iter::repeat(0xffu8).take(201));
        assert_eq!(text(&long).unwrap().chars().filter(|c| *c == '\u{fffd}').count(), 201);
    }

    #[test]
    fn lone_surrogates_become_replacement_characters() {
        // ED A0 80 is U+D800 under the lax decoder.
        assert_eq!(text(&[0xa3, 0xed, 0xa0, 0x80]).as_deref(), Some("\u{fffd}"));
    }

    #[test]
    fn timestamp_ext_is_an_empty_object_and_other_ext_is_type_and_data() {
        assert_eq!(text(&[0xd6, 0xff, 0, 0, 0, 1]).as_deref(), Some("{}"));
        assert!(decode_msgpack(&[0xd5, 0xff, 0, 1]).is_none());
        assert_eq!(decode_msgpack(&[0xd4, 5, b'x']).unwrap().value.to_string(), r#"{"type":5,"data":"x"}"#);
        assert_eq!(
            decode_msgpack(&[0xd4, 5, 0xff]).unwrap().value.to_string(),
            r#"{"type":5,"data":{"$bytes":"/w=="}}"#
        );
    }

    #[test]
    fn bin_is_text_when_valid_utf8() {
        assert_eq!(text(&[0xc4, 2, b'o', b'k']).as_deref(), Some("ok"));
        assert_eq!(decode_msgpack(&[0xc4, 1, 0xff]).unwrap().value.to_string(), r#"{"$bytes":"/w=="}"#);
    }
}
