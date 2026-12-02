//! `RedisMemberDetail` without the codec fields (RVP:7-35, :119-196, :355-377, :595-657), over bytes.
//! R7: Vue builds every view's text eagerly; a [`ValueDetail`] keeps the bytes and builds the text of
//! one view per [`ValueDetail::text_for`] call, so a 50 MiB value costs nothing until a view is chosen.

use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use base64::Engine as _;
use serde_json::Value;

use super::text::{
    ascii_text, binary_text, escape_bytes, is_array_index, json_source_to_xml_text, json_source_to_yaml_text,
    json_to_xml_text, json_to_yaml_text, number_f64, sanitize_display_text,
};
use crate::grid::edit::coercion::{js_number_string, js_trim};
use crate::widgets::json_editor::source::{decode_json_unicode_escapes, format_json_source, parse_json_lossless};

/// `RedisValueView` (RVP:7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ValueView {
    Utf8,
    Ascii,
    Binary,
    Json,
    UnicodeJson,
    Yaml,
    Xml,
    Hex,
    Base64,
}

/// `REDIS_VALUE_VIEW_DISPLAY_ORDER` (RVP:12), the order of the switcher row.
pub const VALUE_VIEW_DISPLAY_ORDER: [ValueView; 9] = [
    ValueView::Utf8,
    ValueView::Ascii,
    ValueView::Binary,
    ValueView::Json,
    ValueView::UnicodeJson,
    ValueView::Yaml,
    ValueView::Xml,
    ValueView::Hex,
    ValueView::Base64,
];

/// `JSON_DERIVED_FORMATS` (RVP:276).
const JSON_DERIVED: [ValueView; 4] = [ValueView::Json, ValueView::UnicodeJson, ValueView::Yaml, ValueView::Xml];

impl ValueView {
    /// The id Vue stores and compares (`"utf8"`, `"unicodejson"`, ...).
    pub fn id(self) -> &'static str {
        match self {
            ValueView::Utf8 => "utf8",
            ValueView::Ascii => "ascii",
            ValueView::Binary => "binary",
            ValueView::Json => "json",
            ValueView::UnicodeJson => "unicodejson",
            ValueView::Yaml => "yaml",
            ValueView::Xml => "xml",
            ValueView::Hex => "hex",
            ValueView::Base64 => "base64",
        }
    }

    /// `isRedisValueView` (RVP:16-18).
    pub fn parse(id: &str) -> Option<ValueView> {
        VALUE_VIEW_DISPLAY_ORDER.into_iter().find(|view| view.id() == id)
    }

    /// `isJsonDerivedView` (RVP:29-31): the views that render a JSON-able value.
    pub fn is_json_derived(self) -> bool {
        JSON_DERIVED.contains(&self)
    }
}

/// `RedisMemberDetailOptions` (RVP:77).
#[derive(Clone, Copy, Debug, Default)]
pub struct DetailOptions {
    pub allow_json_text: bool,
}

/// `RedisJsonDetail` (RVP:61). Holds the text once (shared with the [`ValueDetail`] bytes); the
/// formatted text and the lossless `Value` tree are built on first use, so a 20 MiB JSON string costs
/// one validation pass until a JSON view is chosen (R7).
#[derive(Clone)]
pub struct JsonDetail {
    /// The stored text as UTF-8 bytes, from `start` (a decoded blob drops its BOM).
    bytes: Arc<[u8]>,
    start: usize,
    formatted: OnceLock<String>,
    /// `None` inside: serde_json cannot hold the text (nesting past its recursion limit).
    value: OnceLock<Option<Value>>,
    /// Built from a JS value (`from_json_value`): its numbers are already JS numbers.
    from_value: bool,
}

// Counts only: the text is user data and never reaches a log.
impl fmt::Debug for JsonDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsonDetail").field("byte_count", &(self.bytes.len() - self.start)).finish()
    }
}

impl JsonDetail {
    /// `format_json_source` validates the JSON grammar, so no `Value` is built here.
    fn from_shared(bytes: Arc<[u8]>, start: usize) -> Option<Self> {
        let text = std::str::from_utf8(&bytes[start..]).ok()?;
        let trimmed = js_trim(text);
        if trimmed.is_empty() {
            return None;
        }
        format_json_source(trimmed, None).ok()?;
        Some(JsonDetail { bytes, start, formatted: OnceLock::new(), value: OnceLock::new(), from_value: false })
    }

    /// The text as stored (untrimmed).
    pub fn raw_text(&self) -> &str {
        std::str::from_utf8(&self.bytes[self.start..]).unwrap_or("")
    }

    /// The trimmed text formatted from its source tokens with two-space indent (`formatJsonSource`),
    /// built on the first call.
    pub fn formatted_text(&self) -> &str {
        self.formatted.get_or_init(|| format_json_source(js_trim(self.raw_text()), Some(2)).unwrap_or_default())
    }

    /// The lossless tree (`parseJsonPreservingLargeNumbers`), built on the first call. No view of a text
    /// value reads it (they read the source). `None` when serde_json cannot hold the text.
    pub fn value(&self) -> Option<&Value> {
        self.value.get_or_init(|| parse_json_lossless(js_trim(self.raw_text())).ok()).as_ref()
    }

    /// `jsonToYamlText` over the lossless reading (`structuredViewText`, RVV:535): a large integer
    /// prints as `raw: "..."`. A detail built with `from_json_value` reads as JS numbers.
    pub fn yaml_text(&self) -> Option<String> {
        if self.from_value {
            return self.value().map(json_to_yaml_text);
        }
        json_source_to_yaml_text(js_trim(self.raw_text()))
    }

    /// `jsonToXmlText` over the lossless reading; see [`JsonDetail::yaml_text`].
    pub fn xml_text(&self) -> Option<String> {
        if self.from_value {
            return self.value().map(json_to_xml_text);
        }
        json_source_to_xml_text(js_trim(self.raw_text()))
    }
}

/// `parseRedisJsonDetail` (RVP:243-260): the trimmed text must be valid JSON. Use it for text a codec
/// decoded (Base64, decompress) and render its YAML / XML with [`JsonDetail::yaml_text`] and
/// [`JsonDetail::xml_text`], never with `json_to_*_text` over a `parse_json_lossless` tree.
pub fn parse_json_detail(value: &str) -> Option<JsonDetail> {
    JsonDetail::from_shared(Arc::from(value.as_bytes()), 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A plain string value.
    Text,
    /// A blob that is valid UTF-8 and not marked binary.
    Utf8Blob,
    /// A blob that is marked binary or is not valid UTF-8.
    BinaryBlob,
    /// A JSON value or a non-string value, held as its pretty-printed text.
    JsonValue,
}

/// The view-side fields of `RedisMemberDetail`. The bytes are held once; no view text is stored.
#[derive(Clone)]
pub struct ValueDetail {
    /// `"ASCII"`, `"UTF-8"`, `"Binary"` or `"Raw"`.
    pub raw_label: &'static str,
    pub json: Option<JsonDetail>,
    pub available_views: Vec<ValueView>,
    pub default_view: ValueView,
    pub byte_count: usize,
    pub editable: bool,
    pub binary: bool,
    bytes: Arc<[u8]>,
    kind: Kind,
    /// `TextDecoder` drops a leading BOM (EF BB BF) from a decoded blob.
    bom: usize,
    /// The escaped bytes of a binary blob, built on the first `raw_text` call.
    escaped: OnceLock<String>,
}

// Counts only: a value is user data and never reaches a log.
impl fmt::Debug for ValueDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValueDetail")
            .field("raw_label", &self.raw_label)
            .field("available_views", &self.available_views)
            .field("default_view", &self.default_view)
            .field("byte_count", &self.byte_count)
            .field("editable", &self.editable)
            .field("binary", &self.binary)
            .field("has_json", &self.json.is_some())
            .finish()
    }
}

/// `formatOrderForValue` (RVP:636-639): the default first, then text views, JSON-derived views, hex, base64.
fn order_views(default: ValueView, text_views: &[ValueView], json: bool) -> Vec<ValueView> {
    let mut all: Vec<ValueView> = text_views.to_vec();
    if json {
        all.extend(JSON_DERIVED);
    }
    all.extend([ValueView::Hex, ValueView::Base64]);
    std::iter::once(default).chain(all.into_iter().filter(|view| *view != default)).collect()
}

/// What `JSON.stringify` / `JSON.parse` do to numbers: every number is a JS `Number`.
fn js_numbers(value: &Value) -> Value {
    match value {
        Value::Number(number) => {
            let n = number_f64(number);
            if !n.is_finite() {
                return Value::Null;
            }
            serde_json::Number::from_str(&js_number_string(n)).map(Value::Number).unwrap_or(Value::Null)
        }
        Value::Array(items) => Value::Array(items.iter().map(js_numbers).collect()),
        Value::Object(map) => {
            // A JS object lists its integer-like keys first, ascending.
            let mut entries: Vec<(&String, Value)> = map.iter().map(|(key, item)| (key, js_numbers(item))).collect();
            entries.sort_by_key(|(key, _)| is_array_index(key).map_or((1, 0), |index| (0, index)));
            Value::Object(entries.into_iter().map(|(key, item)| (key.clone(), item)).collect())
        }
        other => other.clone(),
    }
}

impl ValueDetail {
    /// RVP:123-150. A plain string value.
    pub fn from_text(value: &str, options: DetailOptions) -> Self {
        Self::from_shared_text(Arc::from(value.as_bytes()), options)
    }

    /// [`ValueDetail::from_text`] over a buffer the host already shares: the text is not copied.
    pub fn from_text_arc(value: Arc<str>, options: DetailOptions) -> Self {
        Self::from_shared_text(Arc::<[u8]>::from(value), options)
    }

    fn from_shared_text(bytes: Arc<[u8]>, options: DetailOptions) -> Self {
        let json = options.allow_json_text.then(|| JsonDetail::from_shared(bytes.clone(), 0)).flatten();
        let default_view = ValueView::Utf8;
        ValueDetail {
            raw_label: if bytes.is_ascii() { "ASCII" } else { "UTF-8" },
            available_views: order_views(
                default_view,
                &[ValueView::Utf8, ValueView::Ascii, ValueView::Binary],
                json.is_some(),
            ),
            json,
            default_view,
            byte_count: bytes.len(),
            editable: true,
            binary: false,
            bytes,
            kind: Kind::Text,
            bom: 0,
            escaped: OnceLock::new(),
        }
    }

    /// RVP:595-630. `binary_encoding`: the blob's `encoding == "binary"` (never valid UTF-8 text).
    pub fn from_blob(bytes: Vec<u8>, binary_encoding: bool, options: DetailOptions) -> Self {
        Self::from_blob_shared(Arc::from(bytes), binary_encoding, options)
    }

    /// [`ValueDetail::from_blob`] over a buffer the host already shares (for example with
    /// `HexViewer::new(detail.bytes().clone())`): the bytes are not copied.
    pub fn from_blob_shared(bytes: Arc<[u8]>, binary_encoding: bool, options: DetailOptions) -> Self {
        let valid = !binary_encoding && std::str::from_utf8(&bytes).is_ok();
        let bom = if bytes.starts_with(&[0xef, 0xbb, 0xbf]) { 3 } else { 0 };
        let (default_view, text_views): (ValueView, &[ValueView]) = if valid {
            (ValueView::Utf8, &[ValueView::Utf8, ValueView::Ascii, ValueView::Binary])
        } else {
            (ValueView::Hex, &[ValueView::Binary])
        };
        let json = if options.allow_json_text && valid { JsonDetail::from_shared(bytes.clone(), bom) } else { None };
        ValueDetail {
            raw_label: if binary_encoding {
                "Binary"
            } else if bytes.is_ascii() {
                "ASCII"
            } else {
                "UTF-8"
            },
            available_views: order_views(default_view, text_views, json.is_some()),
            json,
            default_view,
            byte_count: bytes.len(),
            editable: valid,
            binary: !valid,
            bytes,
            kind: if valid { Kind::Utf8Blob } else { Kind::BinaryBlob },
            bom,
            escaped: OnceLock::new(),
        }
    }

    /// RVP:152-175. A JSON value or a non-string value: `JSON.stringify(value, null, 2)` is its text.
    pub fn from_json_value(value: &Value) -> Self {
        let value = js_numbers(value);
        let formatted_text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "null".to_owned());
        let bytes: Arc<[u8]> = Arc::from(formatted_text.as_bytes());
        let default_view = ValueView::Json;
        ValueDetail {
            raw_label: "Raw",
            available_views: order_views(default_view, &[ValueView::Utf8], true),
            default_view,
            byte_count: bytes.len(),
            editable: false,
            binary: false,
            json: Some(JsonDetail {
                bytes: bytes.clone(),
                start: 0,
                formatted: OnceLock::from(formatted_text),
                value: OnceLock::from(Some(value)),
                from_value: true,
            }),
            bytes,
            kind: Kind::JsonValue,
            bom: 0,
            escaped: OnceLock::new(),
        }
    }

    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    /// The member's text: the string, the decoded blob, or the escaped bytes of a binary blob
    /// (`redisBlobRawText`, the text a copy puts on the clipboard). Vue's `detail.rawText` field is the
    /// bit string for a binary blob (a selection key only); that quirk is not carried.
    pub fn raw_text(&self) -> &str {
        match self.kind {
            Kind::BinaryBlob => self.escaped.get_or_init(|| escape_bytes(&self.bytes)),
            Kind::Text | Kind::Utf8Blob | Kind::JsonValue => std::str::from_utf8(&self.bytes[self.bom..]).unwrap_or(""),
        }
    }

    /// `RedisMemberDetail.text` (RVP:121): the raw text without control characters. A JSON value keeps
    /// its `JSON.stringify` text as is (RVP:155-158): DEL and C1 characters stay.
    pub fn display_text(&self) -> String {
        match self.kind {
            Kind::JsonValue => self.raw_text().to_owned(),
            _ => sanitize_display_text(self.raw_text()),
        }
    }

    /// The text a text view shows, built now. `Hex` is `None` (the hex viewer draws it); a JSON-derived
    /// view without JSON is `None`.
    pub fn text_for(&self, view: ValueView) -> Option<String> {
        match view {
            ValueView::Utf8 => Some(match self.kind {
                Kind::BinaryBlob => String::from_utf8_lossy(&self.bytes[self.bom..]).into_owned(),
                _ => self.raw_text().to_owned(),
            }),
            ValueView::Ascii => Some(ascii_text(&self.bytes)),
            ValueView::Binary => Some(binary_text(&self.bytes)),
            ValueView::Base64 => Some(base64::engine::general_purpose::STANDARD.encode(&*self.bytes)),
            ValueView::Hex => None,
            ValueView::Json => self.json.as_ref().map(|json| json.formatted_text().to_owned()),
            ValueView::UnicodeJson => self.json.as_ref().map(|json| decode_json_unicode_escapes(json.formatted_text())),
            // A pasted text reads lossless, a value as JS numbers (see `JsonDetail::yaml_text`).
            ValueView::Yaml => self.json.as_ref().and_then(JsonDetail::yaml_text),
            ValueView::Xml => self.json.as_ref().and_then(JsonDetail::xml_text),
        }
    }

    /// `canRenderRedisValueView` (RVP:361-367).
    pub fn can_render(&self, view: ValueView) -> bool {
        !view.is_json_derived() || self.json.is_some()
    }
}

/// `shouldReuseRedisValueFormatPreference` (RVP:659).
fn reuses_preference(detail: &ValueDetail, view: ValueView) -> bool {
    !detail.editable || matches!(view, ValueView::Utf8 | ValueView::Json)
}

/// `preferredRedisValueFormat` (RVP:355-359): a stored preference is reused only when the detail offers
/// the view and it is not editable, or the view is utf8 or json.
pub fn preferred_view(detail: &ValueDetail, preferred: Option<ValueView>) -> ValueView {
    match preferred {
        Some(view) if detail.available_views.contains(&view) && reuses_preference(detail, view) => view,
        _ => detail.default_view,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const JSON_ON: DetailOptions = DetailOptions { allow_json_text: true };

    fn blob(bytes: &[u8], binary: bool, options: DetailOptions) -> ValueDetail {
        ValueDetail::from_blob(bytes.to_vec(), binary, options)
    }

    #[test]
    fn view_ids_round_trip() {
        let ids = ["utf8", "ascii", "binary", "json", "unicodejson", "yaml", "xml", "hex", "base64"];
        assert_eq!(VALUE_VIEW_DISPLAY_ORDER.map(ValueView::id), ids);
        for view in VALUE_VIEW_DISPLAY_ORDER {
            assert_eq!(ValueView::parse(view.id()), Some(view));
        }
        assert_eq!(ValueView::parse("raw"), None);
        assert_eq!(ValueView::parse(""), None);
        assert_eq!(ValueView::parse("UTF8"), None);
    }

    #[test]
    fn json_derived_views() {
        let derived: Vec<_> = VALUE_VIEW_DISPLAY_ORDER.into_iter().filter(|view| view.is_json_derived()).collect();
        assert_eq!(derived, [ValueView::Json, ValueView::UnicodeJson, ValueView::Yaml, ValueView::Xml]);
    }

    #[test]
    fn formats_ordered_default_first() {
        // spec :216-230
        use ValueView::*;
        let detail = blob(br#"{"id":1}"#, false, DetailOptions::default());
        assert_eq!(detail.available_views, [Utf8, Ascii, Binary, Hex, Base64]);
        let detail = blob(&[0xac, 0xed, 0x00, 0x05], true, DetailOptions::default());
        assert_eq!(detail.available_views, [Hex, Binary, Base64]);
        assert_eq!(
            ValueDetail::from_text("x", DetailOptions::default()).available_views,
            [Utf8, Ascii, Binary, Hex, Base64]
        );
        assert_eq!(
            ValueDetail::from_json_value(&json!({"a": 1})).available_views,
            [Json, Utf8, UnicodeJson, Yaml, Xml, Hex, Base64]
        );
    }

    #[test]
    fn blob_invalid_utf8_default_hex_only_binary_text_view() {
        // spec :231-239
        let detail = blob(&[0xac, 0xed, 0x00, 0x05], true, JSON_ON);
        assert_eq!(detail.default_view, ValueView::Hex);
        assert!(detail.binary && !detail.editable && detail.json.is_none());
        assert_eq!(detail.raw_label, "Binary");
        // `utf8Text` stays a lossy decoding even for a binary blob.
        assert_eq!(detail.text_for(ValueView::Utf8).unwrap(), "\u{fffd}\u{fffd}\u{0}\u{5}");
        // Invalid UTF-8 in a blob not marked binary lands in the same place.
        let invalid = blob(&[0xff, 0xfe, 0x41], false, DetailOptions::default());
        assert_eq!((invalid.default_view, invalid.binary, invalid.raw_label), (ValueView::Hex, true, "UTF-8"));
        assert_eq!(invalid.available_views, [ValueView::Hex, ValueView::Binary, ValueView::Base64]);
        // Valid text marked binary is binary.
        let marked = blob(b"hello", true, DetailOptions::default());
        assert_eq!((marked.default_view, marked.binary, marked.raw_label), (ValueView::Hex, true, "Binary"));
        assert_eq!(marked.raw_text(), "hello");
    }

    #[test]
    fn json_views_only_with_allow_json_text() {
        // spec :240-251
        use ValueView::*;
        let all = [Utf8, Ascii, Binary, Json, UnicodeJson, Yaml, Xml, Hex, Base64];
        assert_eq!(blob(br#"{"id":1}"#, false, JSON_ON).available_views, all);
        assert!(!blob(br#"{"id":1}"#, false, DetailOptions::default()).can_render(Json));
        assert!(blob(br#"{"id":1}"#, false, JSON_ON).can_render(Yaml));
        // Text that is not JSON, empty text and blank text have no JSON views.
        for text in ["Ada", "", "  \n", r#"{"a":1"#] {
            let detail = ValueDetail::from_text(text, JSON_ON);
            assert!(detail.json.is_none(), "{text:?}");
            assert!(!detail.can_render(Json) && detail.text_for(Json).is_none() && detail.text_for(Yaml).is_none());
        }
        assert!(ValueDetail::from_text(" \u{feff}[1]\u{a0}", JSON_ON).json.is_some());
    }

    #[test]
    fn binary_preference_falls_back_to_utf8_for_editable_text() {
        // spec :252-263
        use ValueView::*;
        let ada = blob(b"Ada", false, JSON_ON);
        for preferred in [Hex, Base64, Binary, Json] {
            assert_eq!(preferred_view(&ada, Some(preferred)), Utf8, "{preferred:?}");
        }
        assert_eq!(preferred_view(&ada, None), Utf8);
        // A view the detail does not offer is ignored; a non-editable detail reuses any offered view.
        let java = blob(&[0xac, 0xed, 0x00, 0x05], true, DetailOptions::default());
        assert_eq!(preferred_view(&java, Some(Binary)), Binary);
        assert_eq!(preferred_view(&java, Some(Utf8)), Hex);
        assert_eq!(preferred_view(&java, Some(Json)), Hex);
        // An editable detail reuses json and utf8 only.
        let json = ValueDetail::from_text(r#"{"a":1}"#, JSON_ON);
        assert_eq!(preferred_view(&json, Some(Json)), Json);
        assert_eq!(preferred_view(&json, Some(Yaml)), Utf8);
    }

    #[test]
    fn editable_text_keeps_ascii_and_binary_views() {
        // spec :300-310
        let detail = blob(b"send_message_to_esb\x06\x16", false, DetailOptions::default());
        assert_eq!(detail.raw_text(), "send_message_to_esb\u{6}\u{16}");
        assert_eq!(detail.text_for(ValueView::Ascii).unwrap(), "send_message_to_esb\\x06\\x16");
        assert_eq!(
            detail.text_for(ValueView::Binary).unwrap(),
            "011100110110010101101110011001000101111101101101011001010111001101110011011000010110011101100101010111110111010001101111010111110110010101110011011000100000011000010110"
        );
        assert!(detail.editable && !detail.binary);
    }

    #[test]
    fn raw_label_by_encoding() {
        // spec :200-215
        assert_eq!(ValueDetail::from_text("plain-text", DetailOptions::default()).raw_label, "ASCII");
        assert_eq!(ValueDetail::from_text("你好", DetailOptions::default()).raw_label, "UTF-8");
        assert_eq!(blob("你好".as_bytes(), false, DetailOptions::default()).raw_label, "UTF-8");
        assert_eq!(blob(&[0xac, 0xed, 0x00, 0x05], true, DetailOptions::default()).raw_label, "Binary");
        assert_eq!(ValueDetail::from_json_value(&json!(1)).raw_label, "Raw");
    }

    #[test]
    fn unicode_json_decodes_non_ascii_escapes() {
        let detail = ValueDetail::from_text(r#"{"name":"\u5f20\u4e09","e":"\ud83d\ude00","nul":"\u0000"}"#, JSON_ON);
        assert_eq!(
            detail.text_for(ValueView::UnicodeJson).unwrap(),
            "{\n  \"name\": \"张三\",\n  \"e\": \"😀\",\n  \"nul\": \"\\u0000\"\n}"
        );
        assert!(detail.text_for(ValueView::Json).unwrap().contains(r"\u5f20"));
    }

    #[test]
    fn blob_raw_text_and_bom() {
        let detail = blob(&[0xef, 0xbb, 0xbf, b'h', b'i'], false, DetailOptions::default());
        assert_eq!(detail.raw_text(), "hi");
        assert_eq!(detail.byte_count, 5);
        let escaped = blob(&[0x5c, 0x41, 0x00], true, DetailOptions::default());
        assert_eq!(escaped.raw_text(), "\\\\A\\x00");
        assert_eq!(escaped.display_text(), "\\\\A\\x00");
        assert_eq!(ValueDetail::from_text("a\u{0}b\u{85}c", DetailOptions::default()).display_text(), "abc");
    }

    #[test]
    fn json_value_reads_numbers_like_js() {
        let value: Value = serde_json::from_str(r#"{"a":18000.0,"b":[1e21,-0],"c":1.5}"#).unwrap();
        let detail = ValueDetail::from_json_value(&value);
        assert_eq!(
            detail.text_for(ValueView::Json).unwrap(),
            "{\n  \"a\": 18000,\n  \"b\": [\n    1e+21,\n    0\n  ],\n  \"c\": 1.5\n}"
        );
        assert_eq!(detail.text_for(ValueView::Yaml).unwrap(), "a: 18000\nb:\n  - 1e+21\n  - 0\nc: 1.5\n");
        assert_eq!(detail.default_view, ValueView::Json);
        assert!(!detail.editable);
    }

    #[test]
    fn debug_prints_counts_only() {
        let detail = ValueDetail::from_text("super-secret-value", JSON_ON);
        assert!(!format!("{detail:?}").contains("secret"));
    }
}
