//! The viewer's stored preferences (P5.3 Task 3, R7): the six `dbx-redis-*` rows, read and written through
//! `SettingsStore::{raw, set_raw}`.
//!
//! Vue: `RedisValueViewer.vue:1161-1240` (the readers) and `:1338-1345`, `:1223-1236` (the writers). A `set_raw`
//! error is ignored: the toggle still works for the session (Vue's empty `catch`).

use serde_json::Value;

use super::codec::Codec;
use super::refresh::{normalize_auto_refresh_interval, DEFAULT_AUTO_REFRESH_INTERVAL_SECONDS};
use gpui_kit::BorrowAppContext;

use crate::settings::SettingsStore;
use crate::widgets::value_view::{JsonTextMode, ValueView};

pub const VALUE_FORMAT_KEY: &str = "dbx-redis-value-format";
pub const VALUE_CODEC_KEY: &str = "dbx-redis-value-codec";
pub const JSON_WRAP_KEY: &str = "dbx-redis-json-word-wrap";
pub const JSON_MODE_KEY: &str = "dbx-redis-json-unicode-mode";
pub const AUTO_REFRESH_ENABLED_KEY: &str = "dbx-redis-auto-refresh-enabled-v2";
pub const AUTO_REFRESH_INTERVAL_KEY: &str = "dbx-redis-auto-refresh-interval-seconds-v2";

#[derive(Clone, Debug, PartialEq)]
pub struct ViewerPrefs {
    pub value_format: ValueView,
    pub codec: Codec,
    pub word_wrap: bool,
    pub json_mode: JsonTextMode,
    pub auto_refresh_enabled: bool,
    pub auto_refresh_secs: u32,
}

impl Default for ViewerPrefs {
    /// An empty store: UTF-8, no codec, word wrap on, Decoded, auto-refresh off at 5 s.
    fn default() -> Self {
        ViewerPrefs {
            value_format: ValueView::Utf8,
            codec: Codec::None,
            word_wrap: true,
            json_mode: JsonTextMode::Decoded,
            auto_refresh_enabled: false,
            auto_refresh_secs: DEFAULT_AUTO_REFRESH_INTERVAL_SECONDS,
        }
    }
}

fn text<'a>(store: &'a SettingsStore, key: &str) -> Option<&'a str> {
    store.raw(key).and_then(Value::as_str)
}

/// `localStorage.getItem(key) !== "false"` for a row that may hold a bool or its text.
fn not_false(value: Option<&Value>) -> bool {
    !matches!(value, Some(Value::Bool(false))) && value.and_then(Value::as_str) != Some("false")
}

fn is_true(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true))) || value.and_then(Value::as_str) == Some("true")
}

impl ViewerPrefs {
    /// `readPreferredRedisValueFormat` (`RVV:1222-1230`): only utf8, ascii, binary, json, hex and base64 are
    /// kept, `raw` reads as utf8, anything else is utf8. `readPreferredRedisValueCodec`: a cut or unknown codec
    /// reads as `none` (the row is left in storage).
    pub fn read(store: &SettingsStore) -> Self {
        let value_format = match text(store, VALUE_FORMAT_KEY) {
            Some(id @ ("utf8" | "ascii" | "binary" | "json" | "hex" | "base64")) => {
                ValueView::parse(id).unwrap_or(ValueView::Utf8)
            }
            _ => ValueView::Utf8,
        };
        let codec = text(store, VALUE_CODEC_KEY)
            .and_then(Codec::parse)
            .filter(|codec| codec.is_enabled())
            .unwrap_or(Codec::None);
        let json_mode =
            if text(store, JSON_MODE_KEY) == Some("raw") { JsonTextMode::Raw } else { JsonTextMode::Decoded };
        let auto_refresh_secs = match store.raw(AUTO_REFRESH_INTERVAL_KEY) {
            Some(Value::Number(number)) => normalize_auto_refresh_interval(number.as_f64().unwrap_or(f64::NAN)),
            Some(Value::String(stored)) => {
                normalize_auto_refresh_interval(stored.trim().parse::<f64>().unwrap_or(f64::NAN))
            }
            _ => DEFAULT_AUTO_REFRESH_INTERVAL_SECONDS,
        };
        ViewerPrefs {
            value_format,
            codec,
            word_wrap: not_false(store.raw(JSON_WRAP_KEY)),
            json_mode,
            auto_refresh_enabled: is_true(store.raw(AUTO_REFRESH_ENABLED_KEY)),
            auto_refresh_secs,
        }
    }
}

fn write(store: &mut SettingsStore, key: &str, value: Value) {
    if let Err(error) = store.set_raw(key, value) {
        eprintln!("redis: preference not stored: {error}");
    }
}

/// `rememberRedisValueFormat` (R7): yaml, xml and unicodejson are stored as `utf8` (Vue stores them and reads
/// them back as utf8; the registry takes only the six ids).
pub fn remember_value_format(store: &mut SettingsStore, view: ValueView) {
    let id = match view {
        ValueView::Yaml | ValueView::Xml | ValueView::UnicodeJson => "utf8",
        other => other.id(),
    };
    write(store, VALUE_FORMAT_KEY, Value::String(id.to_owned()));
}

pub fn remember_codec(store: &mut SettingsStore, codec: Codec) {
    write(store, VALUE_CODEC_KEY, Value::String(codec.id().to_owned()));
}

pub fn remember_word_wrap(store: &mut SettingsStore, wrap: bool) {
    write(store, JSON_WRAP_KEY, Value::Bool(wrap));
}

pub fn remember_json_mode(store: &mut SettingsStore, mode: JsonTextMode) {
    let id = if mode == JsonTextMode::Raw { "raw" } else { "decoded" };
    write(store, JSON_MODE_KEY, Value::String(id.to_owned()));
}

/// `disableAutoRefresh` and the enable half of `selectAutoRefreshInterval` (`RVV:283-296`).
pub fn remember_auto_refresh_enabled(store: &mut SettingsStore, enabled: bool) {
    write(store, AUTO_REFRESH_ENABLED_KEY, Value::Bool(enabled));
}

/// The interval half of `selectAutoRefreshInterval`.
pub fn remember_auto_refresh_interval(store: &mut SettingsStore, secs: u32) {
    write(store, AUTO_REFRESH_INTERVAL_KEY, Value::from(normalize_auto_refresh_interval(f64::from(secs))));
}

pub fn remember_auto_refresh(store: &mut SettingsStore, enabled: bool, secs: u32) {
    remember_auto_refresh_enabled(store, enabled);
    remember_auto_refresh_interval(store, secs);
}

/// The app's store, when one is installed.
pub fn read_prefs(cx: &gpui_kit::App) -> ViewerPrefs {
    cx.try_global::<SettingsStore>().map(ViewerPrefs::read).unwrap_or_default()
}

/// Runs a writer against the app's store; nothing happens without one.
pub fn update_store(cx: &mut gpui_kit::App, write: impl FnOnce(&mut SettingsStore)) {
    if cx.has_global::<SettingsStore>() {
        cx.update_global::<SettingsStore, _>(|store, _| write(store));
    }
}
