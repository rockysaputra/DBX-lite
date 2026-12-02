//! One `KeySpec` per localStorage key (or key prefix) in
//! `docs/gpui/inventory/persisted-keys.md`, with the Vue read semantics:
//! defaults, ranges, enum values and legacy aliases come from the Vue source
//! file named next to each entry.

use serde_json::Value;

/// How a setting's stored JSON is typed and normalized.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingKind {
    /// JSON bool; a string (localStorage form) is read by `parse`, the key's Vue
    /// reader. `default` is what that reader yields for a missing key.
    Bool { default: bool, parse: BoolParse },
    /// A number read the way its Vue reader reads it: `0` becomes `default` when
    /// `zero_is_default` (`Number(x) || default`), then `rounding` applies, then
    /// a value outside `[min, max]` is clamped or replaced by `default`.
    Number { default: f64, min: f64, max: f64, rounding: Rounding, out_of_range: OutOfRange, zero_is_default: bool },
    /// Unknown values fall back to `default`; `aliases` map legacy values first.
    Enum { values: &'static [&'static str], default: &'static str, aliases: &'static [(&'static str, &'static str)] },
    /// `null` (unset) or one of `values`; anything else reads as unset.
    OptionalEnum { values: &'static [&'static str] },
    /// Trimmed string; an empty string reads as `default`.
    Text { default: &'static str },
    /// Any JSON, untyped until its owning phase types it.
    Json,
}

/// How a `Bool` setting's localStorage string is read, matching its Vue reader.
/// Vue never rejects a value, so every string maps to a bool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolParse {
    /// `value === "true"`: anything else (including `"1"`) is false.
    TrueOnly,
    /// `value !== "false"`: anything else (including a missing key) is true.
    NotFalse,
    /// `value === "1"` (written as `"1"`/`"0"`): anything else is false.
    OneOnly,
}

impl BoolParse {
    /// The bool and whether `text` was that bool's canonical string.
    fn read(self, text: &str) -> (bool, bool) {
        match (self, text) {
            (BoolParse::TrueOnly, "true") | (BoolParse::NotFalse, "true") | (BoolParse::OneOnly, "1") => (true, true),
            (BoolParse::TrueOnly, "false") | (BoolParse::NotFalse, "false") | (BoolParse::OneOnly, "0") => {
                (false, true)
            }
            (BoolParse::NotFalse, _) => (true, false),
            (BoolParse::TrueOnly | BoolParse::OneOnly, _) => (false, false),
        }
    }
}

/// How a `Number` setting is made whole, matching its Vue reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    /// `Number(x)`: kept as is.
    None,
    /// `Math.round` (half up).
    Round,
    /// `Math.floor`.
    Floor,
    /// `parseInt(x, 10)`: the leading integer of the string; whole numbers truncate.
    Trunc,
}

/// What a `Number` setting does with a value outside `[min, max]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutOfRange {
    /// `Math.max(min, Math.min(max, x))`.
    Clamp,
    /// `x >= min && x <= max ? x : default`.
    Default,
}

/// Where a legacy localStorage key's value goes on import (Task 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyTarget {
    EditorSettings,
    EditorFontSize,
    ExportBatchSizeFlag,
    PinnedTreeNodes,
    SavedSqlEditorPositions,
    /// Kept verbatim under `ui:legacy:<key>` for a later phase to migrate.
    PreserveRaw,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Disposition {
    Setting(SettingKind),
    Legacy(LegacyTarget),
    /// Not imported; the reason is reported.
    Skip(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeySpec {
    pub key: &'static str,
    /// `key` is a prefix of runtime-built keys (`dbx-snippet-id-<provider>`).
    pub prefix: bool,
    pub disposition: Disposition,
}

/// Result of normalizing one value against its `SettingKind`.
#[derive(Debug, Clone, PartialEq)]
pub enum Normalized {
    /// Already canonical.
    Exact(Value),
    /// Accepted after a change (alias, clamp, rounding, string → typed, trim).
    Changed(Value),
    /// Unusable; the caller falls back to the default.
    Invalid(String),
}

impl Normalized {
    pub fn value(self) -> Option<Value> {
        match self {
            Normalized::Exact(value) | Normalized::Changed(value) => Some(value),
            Normalized::Invalid(_) => None,
        }
    }
}

impl SettingKind {
    /// The Vue default as stored JSON (`null` for `OptionalEnum` and `Json`).
    pub fn default_value(&self) -> Value {
        match *self {
            SettingKind::Bool { default, .. } => Value::Bool(default),
            SettingKind::Number { default, .. } => Value::from(default),
            SettingKind::Enum { default, .. } | SettingKind::Text { default } => Value::from(default),
            SettingKind::OptionalEnum { .. } | SettingKind::Json => Value::Null,
        }
    }

    /// Canonicalizes a stored JSON value. String forms of bools and numbers
    /// (localStorage's representation) are accepted and reported as `Changed`.
    pub fn normalize(&self, value: &Value) -> Normalized {
        match (*self, value) {
            (SettingKind::Bool { .. }, Value::Bool(_)) => Normalized::Exact(value.clone()),
            (SettingKind::Bool { parse, .. }, Value::String(text)) => {
                Normalized::Changed(Value::Bool(parse.read(text).0))
            }
            (SettingKind::Number { .. }, Value::Number(number)) => match number.as_f64() {
                Some(number) => self.fit_number(number),
                None => Normalized::Invalid(format!("not a number: {number}")),
            },
            (SettingKind::Number { .. }, Value::String(text)) => match self.fit_text(text) {
                Normalized::Exact(fitted) | Normalized::Changed(fitted) => Normalized::Changed(fitted),
                invalid => invalid,
            },
            (SettingKind::Enum { values, aliases, .. }, Value::String(text)) => {
                if values.contains(&text.as_str()) {
                    Normalized::Exact(value.clone())
                } else if let Some((_, to)) = aliases.iter().find(|(from, _)| *from == text) {
                    Normalized::Changed(Value::from(*to))
                } else {
                    Normalized::Invalid(format!("unknown value: {text:?}"))
                }
            }
            (SettingKind::OptionalEnum { .. }, Value::Null) => Normalized::Exact(Value::Null),
            (SettingKind::OptionalEnum { values }, Value::String(text)) if values.contains(&text.as_str()) => {
                Normalized::Exact(value.clone())
            }
            (SettingKind::Text { default }, Value::String(text)) => {
                let trimmed = text.trim();
                let canonical = if trimmed.is_empty() { default } else { trimmed };
                if canonical == text {
                    Normalized::Exact(value.clone())
                } else {
                    Normalized::Changed(Value::from(canonical))
                }
            }
            (SettingKind::Json, _) => Normalized::Exact(value.clone()),
            (_, other) => Normalized::Invalid(format!("unexpected value: {other}")),
        }
    }

    /// Converts a raw localStorage string the way Vue reads it. The usual string
    /// form of a value (`"300"`, `"true"`, `"1"`) is `Exact`; `Json` parses the text.
    pub fn parse_local_storage(&self, raw: &str) -> Normalized {
        match *self {
            SettingKind::Bool { parse, .. } => match parse.read(raw) {
                (flag, true) => Normalized::Exact(Value::Bool(flag)),
                (flag, false) => Normalized::Changed(Value::Bool(flag)),
            },
            SettingKind::Number { .. } => self.fit_text(raw),
            SettingKind::Json => match serde_json::from_str(raw) {
                Ok(value) => Normalized::Exact(value),
                Err(error) => Normalized::Invalid(format!("invalid JSON: {error}")),
            },
            _ => self.normalize(&Value::from(raw)),
        }
    }

    /// Parses a string the way the key's Vue reader does (`parseInt` for
    /// `Rounding::Trunc`, `Number` otherwise) and fits it. `Exact` means the
    /// string already was the canonical number.
    fn fit_text(&self, raw: &str) -> Normalized {
        let parse_int = matches!(self, SettingKind::Number { rounding: Rounding::Trunc, .. });
        let parsed = if parse_int { parse_int_prefix(raw) } else { parse_number(raw) };
        let Some(number) = parsed else {
            return Normalized::Invalid(format!("not a number: {raw:?}"));
        };
        match self.fit_number(number) {
            // parseInt dropped a fraction or trailing text ("70.7", "70px").
            Normalized::Exact(value) if parse_int && parse_number(raw) != Some(number) => Normalized::Changed(value),
            other => other,
        }
    }

    fn fit_number(&self, number: f64) -> Normalized {
        let SettingKind::Number { default, min, max, rounding, out_of_range, zero_is_default } = *self else {
            return Normalized::Invalid("not a number setting".into());
        };
        if !number.is_finite() {
            return Normalized::Invalid(format!("not finite: {number}"));
        }
        let fitted = if zero_is_default && number == 0.0 {
            default
        } else {
            let rounded = match rounding {
                Rounding::None => number,
                // `f64::round` rounds half away from zero; `Math.round` rounds half up.
                Rounding::Round => (number + 0.5).floor(),
                Rounding::Floor => number.floor(),
                Rounding::Trunc => number.trunc(),
            };
            if (min..=max).contains(&rounded) {
                rounded
            } else {
                match out_of_range {
                    OutOfRange::Clamp => rounded.clamp(min, max),
                    OutOfRange::Default => default,
                }
            }
        };
        if fitted == number {
            Normalized::Exact(Value::from(number))
        } else {
            Normalized::Changed(Value::from(fitted))
        }
    }
}

/// Runtime suffixes of a prefix key that the app can enumerate (and so load
/// at startup). Snippet keys are per provider (`EditorSettingsDialog.vue`).
pub fn known_suffixes(prefix: &str) -> &'static [&'static str] {
    match prefix {
        "dbx-snippet-id-" | "dbx-snippet-remember-token-" => SNIPPET_PROVIDERS,
        _ => &[],
    }
}

/// JS `Number(text)` for decimal input: surrounding whitespace is ignored and
/// an empty string is `0`; anything else non-numeric (or infinite) is `None`.
fn parse_number(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(0.0);
    }
    trimmed.parse::<f64>().ok().filter(|number| number.is_finite())
}

/// JS `parseInt(text, 10)`: leading whitespace, an optional sign, then the
/// leading decimal digits; `None` (NaN) when there are no digits.
fn parse_int_prefix(text: &str) -> Option<f64> {
    let trimmed = text.trim_start();
    let (sign, rest) = match trimmed.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits = rest.find(|c: char| !c.is_ascii_digit()).map_or(rest, |end| &rest[..end]);
    digits.parse::<f64>().ok().map(|number| sign * number)
}

/// Exact match wins; otherwise the longest matching prefix spec.
pub fn spec_for(key: &str) -> Option<&'static KeySpec> {
    REGISTRY.iter().find(|spec| spec.key == key).or_else(|| {
        REGISTRY.iter().filter(|spec| spec.prefix && key.starts_with(spec.key)).max_by_key(|spec| spec.key.len())
    })
}

const fn setting(key: &'static str, kind: SettingKind) -> KeySpec {
    KeySpec { key, prefix: false, disposition: Disposition::Setting(kind) }
}

const fn setting_prefix(key: &'static str, kind: SettingKind) -> KeySpec {
    KeySpec { key, prefix: true, disposition: Disposition::Setting(kind) }
}

const fn legacy(key: &'static str, target: LegacyTarget) -> KeySpec {
    KeySpec { key, prefix: false, disposition: Disposition::Legacy(target) }
}

const fn skip(key: &'static str, prefix: bool, reason: &'static str) -> KeySpec {
    KeySpec { key, prefix, disposition: Disposition::Skip(reason) }
}

/// A bool whose default is what its Vue reader yields for a missing key.
const fn flag(parse: BoolParse) -> SettingKind {
    SettingKind::Bool { default: matches!(parse, BoolParse::NotFalse), parse }
}

/// `Number(x) || default`, clamped (at render in Vue) to `[min, max]`.
const fn number_or_default(default: f64, min: f64, max: f64) -> SettingKind {
    SettingKind::Number {
        default,
        min,
        max,
        rounding: Rounding::None,
        out_of_range: OutOfRange::Clamp,
        zero_is_default: true,
    }
}

/// `usePanelResize.ts`: `Number(x) || default`, `PANEL_MIN_WIDTH = 180`, `DEFAULT_PANEL_MAX_WIDTH = 800`.
const fn panel_width(default: f64) -> SettingKind {
    number_or_default(default, 180.0, 800.0)
}

/// `x >= min && x <= max ? x : default` on `Number(x)`.
const fn in_range_or_default(default: f64, min: f64, max: f64) -> SettingKind {
    SettingKind::Number {
        default,
        min,
        max,
        rounding: Rounding::None,
        out_of_range: OutOfRange::Default,
        zero_is_default: false,
    }
}

/// Rounded by `rounding`, then clamped to `[min, max]`.
const fn clamped(default: f64, min: f64, max: f64, rounding: Rounding) -> SettingKind {
    SettingKind::Number { default, min, max, rounding, out_of_range: OutOfRange::Clamp, zero_is_default: false }
}

const fn one_of(values: &'static [&'static str], default: &'static str) -> SettingKind {
    SettingKind::Enum { values, default, aliases: &[] }
}

const fn text(default: &'static str) -> SettingKind {
    SettingKind::Text { default }
}

const JSON: SettingKind = SettingKind::Json;

/// `lib/app/appTheme.ts` `AppThemeMode` and `normalizeAppThemeMode`.
pub const THEME_MODES: &[&str] = &["light", "dark", "system"];
pub const THEME_MODE_ALIASES: &[(&str, &str)] =
    &[("soft-light", "light"), ("soft-dark", "dark"), ("soft-system", "system")];
/// `lib/app/appTheme.ts` `AppThemePalette`.
pub const THEME_PALETTES: &[&str] = &[
    "pearl",
    "mist",
    "graphite",
    "cobalt",
    "sage",
    "amber",
    "blush",
    "vscode",
    "idea",
    "xcode",
    "jetbrains",
    "cursor",
    "claude",
    "custom",
];
/// `lib/app/appTheme.ts` `AppCornerStyle`.
pub const CORNER_STYLES: &[&str] = &["none", "small", "large"];
/// `i18n/index.ts` `supportedLocales`.
pub const LOCALES: &[&str] = &["az", "en", "es", "it", "ja", "ko", "pt-BR", "tr", "zh-CN", "zh-TW"];
/// `EditorSettingsDialog.vue` `SnippetProvider`.
pub const SNIPPET_PROVIDERS: &[&str] = &["github", "gitee"];

const BROWSER_MODE_ONLY: &str = "browser-mode only";
const SESSION_STORAGE: &str = "sessionStorage";
const NOT_LOCAL_STORAGE: &str = "not localStorage";

pub static REGISTRY: &[KeySpec] = &[
    // App shell and layout: App.vue, usePanelResize.ts, ContentArea.vue, SqlEditorWorkspace.vue, AiAssistant.vue.
    setting("dbx-sidebar-open", flag(BoolParse::NotFalse)),
    setting("dbx-sidebar-width", panel_width(260.0)),
    setting("dbx-ai-panel-open", flag(BoolParse::TrueOnly)),
    setting("dbx-ai-panel-width", panel_width(360.0)),
    setting("dbx-history-width", panel_width(288.0)),
    setting("dbx-sql-library-open", flag(BoolParse::TrueOnly)),
    setting("dbx-sql-library-width", panel_width(288.0)),
    setting("dbx-sql-file-panel-open", flag(BoolParse::TrueOnly)),
    setting("dbx-sql-file-panel-width", panel_width(288.0)),
    setting("dbx-tab-bar-width", panel_width(240.0)),
    setting("dbx-tab-bar-collapsed", flag(BoolParse::TrueOnly)),
    // ContentArea.vue: `Number(x) || DEFAULT_QUERY_RESULTS_PANE_SIZE`.
    setting("dbx-results-pane-size", number_or_default(68.0, 0.0, 100.0)),
    // SqlEditorWorkspace.vue: kept only within SHARED_RESULT_PANE_MIN_SIZE..MAX_SIZE, else the default.
    setting("dbx-shared-results-pane-size", in_range_or_default(32.0, 12.0, 80.0)),
    // AiAssistant.vue: parseInt, then clampTextareaHeight (min AI_TEXTAREA_MIN_HEIGHT_PX = 64, also the
    // initial height; max is 50% of the panel, applied at render).
    setting("dbx-ai-textarea-height", clamped(64.0, 64.0, f64::MAX, Rounding::Trunc)),
    // Theme, locale, appearance: lib/app/appTheme.ts, i18n/index.ts.
    setting("dbx-theme", SettingKind::Enum { values: THEME_MODES, default: "light", aliases: THEME_MODE_ALIASES }),
    setting("dbx-theme-palette", one_of(THEME_PALETTES, "pearl")),
    setting("dbx-theme-custom-ui", JSON),
    setting("dbx-theme-custom-ui-dark", JSON),
    setting("dbx-corner-style", one_of(CORNER_STYLES, "large")),
    setting("dbx-locale", SettingKind::OptionalEnum { values: LOCALES }),
    // Editor and application settings: stores/settingsStore.ts, EditorSettingsDialog.vue,
    // lib/webdav/webdavAutoUploadConfig.ts, lib/backend/debugLog.ts, lib/sidebar/sidebarLayoutMonitor.ts.
    legacy("dbx-editor-settings", LegacyTarget::EditorSettings),
    legacy("dbx-query-editor-font-size", LegacyTarget::EditorFontSize),
    legacy("dbx-export-batch-size-default-migrated-v1", LegacyTarget::ExportBatchSizeFlag),
    skip("dbx-desktop-settings", false, BROWSER_MODE_ONLY),
    legacy("dbx-mcp-config-readonly", LegacyTarget::PreserveRaw),
    skip("dbx-mcp-config-scope-connection", false, "removed by Vue"),
    setting("dbx-snippet-provider", one_of(SNIPPET_PROVIDERS, "github")),
    KeySpec { key: "dbx-snippet-id-", prefix: true, disposition: Disposition::Legacy(LegacyTarget::PreserveRaw) },
    setting_prefix("dbx-snippet-remember-token-", flag(BoolParse::TrueOnly)),
    setting("dbx-webdav-endpoint", text("")),
    setting("dbx-webdav-username", text("")),
    setting("dbx-webdav-remote-path", text("DBX/sync/snapshot.json")),
    setting("dbx-webdav-auto-upload-enabled", flag(BoolParse::TrueOnly)),
    // normalizedWebDavAutoUploadInterval: Math.max(1, Math.min(1440, Math.round(n))).
    setting("dbx-webdav-auto-upload-interval-minutes", clamped(30.0, 1.0, 1440.0, Rounding::Round)),
    setting("dbx-webdav-remember-password", flag(BoolParse::TrueOnly)),
    setting("dbx-debug-logging-enabled", flag(BoolParse::OneOnly)),
    skip("dbx-debug-log-entries", false, "ring buffer, not user data"),
    setting("dbx-sidebar-layout-monitor", flag(BoolParse::OneOnly)),
    // Tabs, session, connections.
    legacy("dbx-open-tabs", LegacyTarget::PreserveRaw),
    legacy("dbx-active-tab", LegacyTarget::PreserveRaw),
    skip("dbx-update-restore-tabs", false, "transient"),
    setting("dbx-active-connection", text("")),
    setting("dbx-recent-connection-ids-v1", JSON),
    setting("dbx-connection-picker-view", one_of(&["icon", "list"], "icon")),
    legacy("dbx-pinned-tree-nodes", LegacyTarget::PinnedTreeNodes),
    setting("dbx-sidebar-table-name-filters", JSON),
    setting("dbx-timeout-inheritance-backup-v1", JSON),
    skip("dbx-app-state:", true, BROWSER_MODE_ONLY),
    // Saved SQL, files, history.
    legacy("dbx-saved-sql-library", LegacyTarget::PreserveRaw),
    legacy("dbx-saved-sql-editor-positions", LegacyTarget::SavedSqlEditorPositions),
    setting("dbx-external-sql-file-targets-v1", JSON),
    setting("dbx-sql-file-folders", JSON),
    setting("dbx-sql-file-filter", text("*.sql")),
    setting("dbx-sql-parameter-history", JSON),
    setting("dbx-sql-execution-target-groups", JSON),
    setting("dbx:code-snapshot-settings", JSON),
    setting("dbx:delimited-list-settings", JSON),
    // Data grid.
    setting_prefix("dbx-data-grid-column-layout:", JSON),
    setting_prefix("dbx-data-grid-table-column-order:", JSON),
    setting_prefix("dbx-data-grid-frozen-columns:", JSON),
    setting_prefix("dbx-document-grid-column-visibility:v1:", JSON),
    setting("dbx-data-grid-condition-history", JSON),
    setting("dbx-data-grid-structured-filters", JSON),
    setting("dbx-copy-column-names-separator", one_of(&["tab", "comma", "newline", "comma-newline"], "tab")),
    // DataGrid.vue: `Number(x) || 0`; FORMATTED_JSON_EDIT_WARNING_MAX_COUNT = 3 stops the warning.
    setting("dbx-cell-detail-formatted-json-edit-warning-count", number_or_default(0.0, 0.0, f64::MAX)),
    setting("dbx-filter-builder-value-shortcut-hint-days", JSON),
    skip("dbx-layer-preview-", true, SESSION_STORAGE),
    setting("dbx-structure-editor-column-widths", JSON),
    setting("dbx-structure-editor-index-column-widths", JSON),
    setting("dbx-structure-editor-sql-preview-collapsed", flag(BoolParse::TrueOnly)),
    // Diagram and schema diff.
    setting_prefix("dbx:diagram:", JSON),
    setting("dbx:diagram:match-enabled", flag(BoolParse::NotFalse)),
    setting("dbx-schema-diff-configs", JSON),
    setting("dbx-schema-diff-history", JSON),
    setting("dbx-schema-diff-size", JSON),
    setting("dbx-schema-diff-splitpanes-v2", JSON),
    // Database-specific browsers.
    setting("dbx-redis-key-search-history", JSON),
    setting(
        "dbx-redis-value-format",
        SettingKind::Enum {
            values: &["utf8", "ascii", "binary", "json", "hex", "base64"],
            default: "utf8",
            aliases: &[("raw", "utf8")],
        },
    ),
    setting(
        "dbx-redis-value-codec",
        one_of(
            &[
                "none",
                "gzip",
                "zlib",
                "deflate",
                "base64",
                "msgpack",
                "pickle",
                "phpserialize",
                "protobuf",
                "javaserialize",
            ],
            "none",
        ),
    ),
    setting("dbx-redis-json-word-wrap", flag(BoolParse::NotFalse)),
    setting("dbx-redis-json-unicode-mode", one_of(&["decoded", "raw"], "decoded")),
    setting("dbx-redis-auto-refresh-enabled-v2", flag(BoolParse::TrueOnly)),
    // redisAutoRefresh.ts normalizeRedisAutoRefreshInterval: Math.min(3600, Math.max(1, Math.floor(n))).
    setting("dbx-redis-auto-refresh-interval-seconds-v2", clamped(5.0, 1.0, 3600.0, Rounding::Floor)),
    // KvKeyBrowser.vue: kept only within 20..70, else 38.
    setting("dbx-kv-browser-split-size", in_range_or_default(38.0, 20.0, 70.0)),
    setting("dbx-hbase-row-limit", one_of(&["50", "100", "200", "500"], "100")),
    // NacosAdminConsole.vue: kept only within 20..80, else 42.
    setting("dbx-nacos-admin-split-size", in_range_or_default(42.0, 20.0, 80.0)),
    setting("dbx-nacos-config-page-size", one_of(&["20", "50", "100", "200", "500"], "20")),
    setting("dbx-nacos-config-list-column-widths", JSON),
    setting("dbx-nacos-config-list-hidden-columns", JSON),
    // MqttPublishDialog.vue: parseInt, then clampPayloadHeight (initial 80, MQTT_PAYLOAD_MIN_HEIGHT_PX = 60;
    // max applied at render).
    setting("dbx-mqtt-payload-height", clamped(80.0, 60.0, f64::MAX, Rounding::Trunc)),
    setting("dbx-mqtt-publish-panel-collapsed", flag(BoolParse::TrueOnly)),
    setting("dbx:meilisearch:key-columns:v1", JSON),
    setting("dbx:meilisearch:task-columns:v1", JSON),
    setting("dbx:sqlserver-trace:pending-sessions:v1", JSON),
    // Backup.
    setting("dbx-database-backup-schedules", JSON),
    setting("dbx-database-backup-runs", JSON),
    // Startup and caches (not user data).
    skip("dbx-startup-preload-retry", false, SESSION_STORAGE),
    skip("dbx-metadata-cache:", true, NOT_LOCAL_STORAGE),
    skip("dbx:sidebar-table-search-index-manifest-v1", false, NOT_LOCAL_STORAGE),
];
