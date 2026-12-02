//! What a codec shows (P5.3 Task 3): the decode state of a string value, the pure codec runner (it runs on the
//! background executor, rule 3) and the view-text rules of `RedisValueViewer.vue:449-575`.
//!
//! Decoded JSON (Base64 and decompress output) goes through `JsonDetail::{formatted_text, yaml_text, xml_text}`,
//! the lossless reading (a large integer prints exactly); MessagePack values are JS numbers and keep
//! `json_to_yaml_text` / `json_to_xml_text`. Hand-written `Debug` impls print byte counts only (rule 7).

use std::fmt;
use std::sync::Arc;

use serde_json::Value;

use super::codec::{
    decode_base64_redis_value, decode_msgpack, decompress, is_gzip_magic, Algorithm, Codec, DecompressFail,
    DecompressOptions,
};
use crate::widgets::json_editor::source::decode_json_unicode_escapes;
use crate::widgets::value_view::text::{json_to_xml_text, json_to_yaml_text};
use crate::widgets::value_view::{parse_json_detail, JsonDetail, ValueDetail, ValueView};

/// `RedisDecompressedState` (`RVV:215`).
#[derive(Clone, PartialEq)]
pub enum DecodeState {
    Idle,
    Loading,
    Success { text: Arc<str>, algorithm: Algorithm },
    Error(DecompressFail),
}

impl fmt::Debug for DecodeState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeState::Idle => write!(f, "Idle"),
            DecodeState::Loading => write!(f, "Loading"),
            DecodeState::Success { text, algorithm } => write!(f, "Success({} bytes, {algorithm:?})", text.len()),
            DecodeState::Error(reason) => write!(f, "Error({reason:?})"),
        }
    }
}

/// What a codec produces for a source byte string.
pub enum CodecOutput {
    /// Base64: the decoded text and its JSON reading (`parseRedisJsonDetail`).
    Text {
        text: Arc<str>,
        json: Option<JsonDetail>,
    },
    /// MessagePack: the pretty text and the value (JS numbers).
    Structured {
        formatted_text: String,
        value: Value,
    },
    /// The payload does not match the codec (`stringCodecMismatch`, `RVV:518`).
    Mismatch,
    Decompressed {
        text: Arc<str>,
        algorithm: Algorithm,
        json: Option<JsonDetail>,
    },
    Failed(DecompressFail),
}

impl fmt::Debug for CodecOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecOutput::Text { text, json } => write!(f, "Text({} bytes, json={})", text.len(), json.is_some()),
            CodecOutput::Structured { formatted_text, .. } => write!(f, "Structured({} bytes)", formatted_text.len()),
            CodecOutput::Mismatch => write!(f, "Mismatch"),
            CodecOutput::Decompressed { text, algorithm, json } => {
                write!(f, "Decompressed({} bytes, {algorithm:?}, json={})", text.len(), json.is_some())
            }
            CodecOutput::Failed(reason) => write!(f, "Failed({reason:?})"),
        }
    }
}

/// `parseRedisJsonDetail` with the lazy formatted text built now: this runs on the background executor, so the
/// UI thread never formats a decompressed document (rule 3).
fn parse_warm(text: &str) -> Option<JsonDetail> {
    let json = parse_json_detail(text);
    if let Some(json) = &json {
        let _ = json.formatted_text();
    }
    json
}

/// Runs `codec` over `bytes` (`RVV:218-226`, `:456-514`). `forced` is the "Retry as DEFLATE" algorithm; a decompress
/// codec otherwise forces its own algorithm (Vue passes the codec id as the algorithm). `None` and the cut codecs
/// have nothing to run: `Mismatch`.
pub fn run_codec(codec: Codec, bytes: &[u8], forced: Option<Algorithm>) -> CodecOutput {
    match codec {
        Codec::Base64 => match decode_base64_redis_value(bytes) {
            Some(text) => {
                let json = parse_warm(&text);
                CodecOutput::Text { text: Arc::from(text), json }
            }
            None => CodecOutput::Mismatch,
        },
        Codec::Gzip | Codec::Zlib | Codec::Deflate => {
            let options = DecompressOptions { algorithm: forced.or(codec.algorithm()), ..DecompressOptions::default() };
            match decompress(bytes, options) {
                Ok(done) => {
                    let json = parse_warm(&done.text);
                    CodecOutput::Decompressed { text: Arc::from(done.text), algorithm: done.algorithm, json }
                }
                Err(reason) => CodecOutput::Failed(reason),
            }
        }
        Codec::Msgpack => match decode_msgpack(bytes) {
            Some(detail) => CodecOutput::Structured { formatted_text: detail.formatted_text, value: detail.value },
            None => CodecOutput::Mismatch,
        },
        _ => CodecOutput::Mismatch,
    }
}

/// `structuredViewText` (`RVV:520-528`) for a MessagePack value: YAML and XML from the value tree, Unicode JSON
/// from the formatted text, else the formatted text.
pub fn structured_view_text(value: &Value, formatted_text: &str, view: ValueView) -> String {
    match view {
        ValueView::Yaml => json_to_yaml_text(value),
        ValueView::Xml => json_to_xml_text(value),
        ValueView::UnicodeJson => decode_json_unicode_escapes(formatted_text),
        _ => formatted_text.to_owned(),
    }
}

/// `structuredViewText` over a `parseRedisJsonDetail` result: the lossless reading. A text serde cannot hold
/// (nesting past its limit) has no tree, so its YAML and XML fall back to the formatted text.
fn json_view_text(json: &JsonDetail, view: ValueView) -> String {
    match view {
        ValueView::Yaml => json.yaml_text().unwrap_or_else(|| json.formatted_text().to_owned()),
        ValueView::Xml => json.xml_text().unwrap_or_else(|| json.formatted_text().to_owned()),
        ValueView::UnicodeJson => decode_json_unicode_escapes(json.formatted_text()),
        _ => json.formatted_text().to_owned(),
    }
}

/// `stringDecodedText` (`RVV:529-545`) for a finished run.
pub fn decoded_text(out: &CodecOutput, view: ValueView) -> Option<String> {
    match out {
        CodecOutput::Structured { formatted_text, value } => Some(structured_view_text(value, formatted_text, view)),
        CodecOutput::Text { text, json } | CodecOutput::Decompressed { text, json, .. } => {
            Some(json.as_ref().map_or_else(|| text.to_string(), |json| json_view_text(json, view)))
        }
        CodecOutput::Mismatch | CodecOutput::Failed(_) => None,
    }
}

/// `canRenderStringValueView` (`RVV:1429-1443`).
pub fn can_render_view(detail: &ValueDetail, codec: Codec, out: Option<&CodecOutput>, view: ValueView) -> bool {
    if !view.is_json_derived() {
        return true;
    }
    if detail.json.is_some() {
        return true;
    }
    match out {
        Some(CodecOutput::Structured { .. }) if codec.is_structured() => true,
        Some(CodecOutput::Text { json, .. }) if codec == Codec::Base64 => json.is_some(),
        Some(CodecOutput::Decompressed { json, .. }) if codec.is_decompress() => json.is_some(),
        _ => false,
    }
}

/// `stringGzipBadge`: the bytes start with the gzip magic.
pub fn gzip_badge(bytes: &[u8]) -> bool {
    is_gzip_magic(bytes)
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use serde_json::json;

    use super::*;
    use crate::widgets::value_view::DetailOptions;

    fn gzip(text: &str) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn base64_of_json_has_a_json_reading() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(br#"{"a":12345678901234567890123}"#);
        let out = run_codec(Codec::Base64, encoded.as_bytes(), None);
        let yaml = decoded_text(&out, ValueView::Yaml).unwrap();
        assert!(yaml.contains("12345678901234567890123"), "a large integer stays exact: {yaml}");
        assert!(decoded_text(&out, ValueView::Json).unwrap().contains("\"a\": "));
    }

    #[test]
    fn base64_of_plain_text_is_the_text() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(b"hello");
        let out = run_codec(Codec::Base64, encoded.as_bytes(), None);
        assert_eq!(decoded_text(&out, ValueView::Yaml).as_deref(), Some("hello"));
        assert!(matches!(run_codec(Codec::Base64, b"not base64 !!", None), CodecOutput::Mismatch));
    }

    #[test]
    fn gzip_decompresses_and_a_wrong_algorithm_fails() {
        let bytes = gzip(r#"{"k":"v"}"#);
        match run_codec(Codec::Gzip, &bytes, None) {
            CodecOutput::Decompressed { algorithm, json, .. } => {
                assert_eq!(algorithm, Algorithm::Gzip);
                assert!(json.is_some());
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(run_codec(Codec::Zlib, &bytes, None), CodecOutput::Failed(DecompressFail::Corrupt)));
        assert!(matches!(run_codec(Codec::Deflate, &bytes, Some(Algorithm::Deflate)), CodecOutput::Failed(_)));
        assert!(gzip_badge(&bytes));
    }

    #[test]
    fn msgpack_values_keep_js_numbers() {
        // fixmap {"a": 1}
        let out = run_codec(Codec::Msgpack, &[0x81, 0xa1, b'a', 0x01], None);
        assert_eq!(decoded_text(&out, ValueView::Yaml).as_deref(), Some(json_to_yaml_text(&json!({"a": 1})).as_str()));
        assert!(matches!(run_codec(Codec::Msgpack, b"plain text", None), CodecOutput::Mismatch));
    }

    #[test]
    fn can_render_follows_the_codec_output() {
        let detail = ValueDetail::from_text("plain", DetailOptions { allow_json_text: true });
        assert!(can_render_view(&detail, Codec::None, None, ValueView::Hex));
        assert!(!can_render_view(&detail, Codec::None, None, ValueView::Json));
        let encoded = base64::engine::general_purpose::STANDARD.encode(b"[1]");
        let out = run_codec(Codec::Base64, encoded.as_bytes(), None);
        assert!(can_render_view(&detail, Codec::Base64, Some(&out), ValueView::Yaml));
        let plain = run_codec(Codec::Base64, base64::engine::general_purpose::STANDARD.encode(b"x").as_bytes(), None);
        assert!(!can_render_view(&detail, Codec::Base64, Some(&plain), ValueView::Yaml));
        let mp = run_codec(Codec::Msgpack, &[0x81, 0xa1, b'a', 0x01], None);
        assert!(can_render_view(&detail, Codec::Msgpack, Some(&mp), ValueView::Xml));
    }

    #[test]
    fn debug_prints_counts_only() {
        let state = DecodeState::Success { text: Arc::from("secret-text"), algorithm: Algorithm::Gzip };
        assert!(!format!("{state:?}").contains("secret"));
        let out = CodecOutput::Text { text: Arc::from("secret-text"), json: None };
        assert!(!format!("{out:?}").contains("secret"));
    }
}
