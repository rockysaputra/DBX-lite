//! The SQL editor themes of `lib/editor/editorThemes.ts`.
//!
//! - [`EditorThemeId`] is `EditorTheme` (`stores/settingsStore.ts:612`, `EDITOR_THEMES` `:951`).
//! - [`resolve_editor_theme`] is `resolveEditorTheme` (`editorThemes.ts:667`, "Follow app theme"),
//!   [`editor_theme_appearance_for`] is `editorThemeAppearanceFor` (`:702`) and
//!   [`editor_diagnostic_colors`] is `editorDiagnosticColors` (`:712`).
//! - [`editor_theme`] is `loadEditorTheme` (`:717`) turned into a gpui-component
//!   [`HighlightTheme`] plus the editor chrome ([`EditorChrome`]).
//!
//! The 18 packaged themes (`@codemirror/theme-one-dark`, the `@uiw/codemirror-theme-*` packages and
//! `IDE_EDITOR_THEMES` `:263`) are not copied by hand: `scripts/gpui/editor-themes.mjs` loads each
//! extension, walks it and records every lezer tag's colour and the chrome colours into
//! `tests/fixtures/editor-themes.json`, which is embedded here. The custom theme builder
//! (`createCustomTheme`, `:100`) depends on the user's colours, so it is ported
//! ([`custom_theme_tokens`]); `tests/editor_themes.rs` replays the recorded custom cases.
//!
//! Lezer tags become gpui-component highlight names ([`TOKEN_HIGHLIGHTS`]). The GPUI editor
//! highlights with tree-sitter-sequel, whose captures differ from lang-sql's tokens (tables are
//! `type`, column names `field`, which gpui-component does not style); see
//! `docs/gpui/parity-gaps.md` ("Editor").

use crate::workspace::metrics::ds;
use std::sync::{Arc, OnceLock};

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::{Hsla, Rgba};
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("../../tests/fixtures/editor-themes.json");

fn fixture() -> &'static Value {
    static VALUE: OnceLock<Value> = OnceLock::new();
    VALUE.get_or_init(|| serde_json::from_str(FIXTURE).expect("editor-themes.json is valid JSON"))
}

/// `AppThemeAppearance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    pub fn from_dark(dark: bool) -> Self {
        if dark {
            Self::Dark
        } else {
            Self::Light
        }
    }

    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// `EditorTheme`. `Custom` carries the active custom theme id (`activeCustomThemeId`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EditorThemeId {
    App,
    OneDark,
    VscodeDark,
    VscodeLight,
    Nord,
    Okaidia,
    Material,
    DuotoneLight,
    DuotoneDark,
    Xcode,
    XcodeDark,
    IdeaLight,
    IdeaDark,
    JetbrainsLight,
    JetbrainsDark,
    CursorLight,
    CursorDark,
    ClaudeLight,
    ClaudeDark,
    Custom(String),
}

/// `EDITOR_THEMES` without `custom`, in its order (the theme select lists these first).
pub const BUILTIN_THEMES: [EditorThemeId; 19] = [
    EditorThemeId::App,
    EditorThemeId::OneDark,
    EditorThemeId::VscodeDark,
    EditorThemeId::VscodeLight,
    EditorThemeId::Nord,
    EditorThemeId::Okaidia,
    EditorThemeId::Material,
    EditorThemeId::DuotoneLight,
    EditorThemeId::DuotoneDark,
    EditorThemeId::Xcode,
    EditorThemeId::XcodeDark,
    EditorThemeId::IdeaLight,
    EditorThemeId::IdeaDark,
    EditorThemeId::JetbrainsLight,
    EditorThemeId::JetbrainsDark,
    EditorThemeId::CursorLight,
    EditorThemeId::CursorDark,
    EditorThemeId::ClaudeLight,
    EditorThemeId::ClaudeDark,
];

impl EditorThemeId {
    /// The stored `theme` value.
    pub fn value(&self) -> &'static str {
        match self {
            Self::App => "app",
            Self::OneDark => "one-dark",
            Self::VscodeDark => "vscode-dark",
            Self::VscodeLight => "vscode-light",
            Self::Nord => "nord",
            Self::Okaidia => "okaidia",
            Self::Material => "material",
            Self::DuotoneLight => "duotone-light",
            Self::DuotoneDark => "duotone-dark",
            Self::Xcode => "xcode",
            Self::XcodeDark => "xcode-dark",
            Self::IdeaLight => "idea-light",
            Self::IdeaDark => "idea-dark",
            Self::JetbrainsLight => "jetbrains-light",
            Self::JetbrainsDark => "jetbrains-dark",
            Self::CursorLight => "cursor-light",
            Self::CursorDark => "cursor-dark",
            Self::ClaudeLight => "claude-light",
            Self::ClaudeDark => "claude-dark",
            Self::Custom(_) => "custom",
        }
    }

    /// A stored `theme` value (`EDITOR_THEME_VALUES.has`); `custom` takes `active_custom_id`.
    pub fn parse(value: &str, active_custom_id: &str) -> Option<Self> {
        if value == "custom" {
            return Some(Self::Custom(active_custom_id.to_string()));
        }
        BUILTIN_THEMES.into_iter().find(|theme| theme.value() == value)
    }

    /// `themeSelectValue` (`EditorSettingsDialog.vue:2059`): `custom:<id>` for a custom theme.
    pub fn select_value(&self) -> String {
        match self {
            Self::Custom(id) => format!("custom:{id}"),
            other => other.value().to_string(),
        }
    }

    /// `onThemeChange` (`EditorSettingsDialog.vue:2081`).
    pub fn from_select_value(value: &str) -> Option<Self> {
        match value.strip_prefix("custom:") {
            Some(id) => Some(Self::Custom(id.to_string())),
            None => BUILTIN_THEMES.into_iter().find(|theme| theme.value() == value),
        }
    }

    /// `EDITOR_THEMES[].label` (a literal, not an i18n key; "app" shows
    /// `settings.followAppTheme` instead).
    pub fn label(&self) -> &'static str {
        theme_entry(self.value()).and_then(|e| e["label"].as_str()).unwrap_or_default()
    }

    /// `EDITOR_THEMES[].dark` (the swatch in the theme select).
    pub fn is_dark(&self) -> bool {
        theme_entry(self.value()).and_then(|e| e["dark"].as_bool()).unwrap_or(false)
    }
}

fn theme_entry(value: &str) -> Option<&'static Value> {
    fixture()["editorThemes"].as_array()?.iter().find(|e| e["value"] == value)
}

/// `resolveEditorTheme(theme, appearance, palette)`: never `App`.
pub fn resolve_editor_theme(theme: &EditorThemeId, appearance: Appearance, palette: &str) -> EditorThemeId {
    use EditorThemeId::*;
    if *theme != App {
        return theme.clone();
    }
    let dark = appearance.is_dark();
    let pick = |d: EditorThemeId, l: EditorThemeId| if dark { d } else { l };
    match palette {
        "vscode" => pick(VscodeDark, VscodeLight),
        "idea" => pick(IdeaDark, IdeaLight),
        "xcode" => pick(XcodeDark, Xcode),
        "jetbrains" => pick(JetbrainsDark, JetbrainsLight),
        "cursor" => pick(CursorDark, CursorLight),
        "claude" => pick(ClaudeDark, ClaudeLight),
        // "custom" and every other palette.
        _ => pick(OneDark, VscodeLight),
    }
}

/// `hexRelativeLuminance` (`lib/app/appTheme.ts:236`), `#rrggbb` or `rgb(r g b)`.
fn hex_relative_luminance(color: &str) -> f64 {
    let trimmed = color.trim();
    let channels: [f64; 3] = if let Some(inner) = trimmed.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<f64> = inner.split_whitespace().filter_map(|p| p.parse().ok()).collect();
        if parts.len() == 3 {
            [parts[0], parts[1], parts[2]]
        } else {
            [f64::NAN; 3]
        }
    } else {
        let hex = trimmed.replacen('#', "", 1);
        let channel =
            |i: usize| hex.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).map_or(f64::NAN, f64::from);
        [channel(0), channel(2), channel(4)]
    };
    let linear = |c: f64| {
        let c = c / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(channels[0]) + 0.7152 * linear(channels[1]) + 0.0722 * linear(channels[2])
}

/// `editorThemeAppearanceFor`: with the custom UI palette the custom background's luminance
/// decides (`customUiAppearance`: `< 0.2` is dark); other palettes keep `appearance`.
pub fn editor_theme_appearance_for(
    appearance: Appearance,
    palette: &str,
    custom_ui_background: Option<&str>,
) -> Appearance {
    match (palette, custom_ui_background) {
        // `NaN < 0.2` is false, as in JS.
        ("custom", Some(background)) => Appearance::from_dark(hex_relative_luminance(background) < 0.2),
        _ => appearance,
    }
}

/// `editorDiagnosticColors`: (error, warning).
pub fn editor_diagnostic_colors(appearance: Appearance) -> (Rgba, Rgba) {
    let colors = &fixture()["diagnosticColors"][appearance.as_str()];
    let color = |k: &str| colors[k].as_str().and_then(parse_css_color).unwrap_or_else(|| gpui_kit::rgb(0));
    (color("error"), color("warning"))
}

// ---------------------------------------------------------------- colours

/// A CSS colour as the editor themes write them: `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`,
/// `rgb()`/`rgba()` (comma or space syntax, `/ alpha` as a number or percentage), `transparent`,
/// `white`, `black`. `None` for anything else (CSS drops an invalid colour).
pub fn parse_css_color(value: &str) -> Option<Rgba> {
    let v = value.trim().to_ascii_lowercase();
    match v.as_str() {
        "transparent" => return Some(Rgba { r: 0., g: 0., b: 0., a: 0. }),
        "white" => return Some(Rgba { r: 1., g: 1., b: 1., a: 1. }),
        "black" => return Some(Rgba { r: 0., g: 0., b: 0., a: 1. }),
        _ => {}
    }
    if let Some(hex) = v.strip_prefix('#') {
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let nibble = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).ok().map(|n| f32::from(n * 17) / 255.);
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(|n| f32::from(n) / 255.);
        return match hex.len() {
            3 => Some(Rgba { r: nibble(0)?, g: nibble(1)?, b: nibble(2)?, a: 1. }),
            4 => Some(Rgba { r: nibble(0)?, g: nibble(1)?, b: nibble(2)?, a: nibble(3)? }),
            6 => Some(Rgba { r: byte(0)?, g: byte(2)?, b: byte(4)?, a: 1. }),
            8 => Some(Rgba { r: byte(0)?, g: byte(2)?, b: byte(4)?, a: byte(6)? }),
            _ => None,
        };
    }
    let inner = v.strip_prefix("rgba(").or_else(|| v.strip_prefix("rgb("))?.strip_suffix(')')?;
    let (channels, alpha) = match inner.split_once('/') {
        Some((channels, alpha)) => (channels, Some(alpha.trim())),
        None => (inner, None),
    };
    let mut parts: Vec<&str> =
        channels.split(|c: char| c == ',' || c.is_whitespace()).filter(|p| !p.is_empty()).collect();
    let alpha = match (alpha, parts.len()) {
        (Some(alpha), 3) => Some(alpha),
        (None, 4) => parts.pop(),
        (None, 3) => None,
        _ => return None,
    };
    let channel = |p: &str| -> Option<f32> {
        match p.strip_suffix('%') {
            Some(percent) => percent.parse::<f32>().ok().map(|n| (n / 100.).clamp(0., 1.)),
            None => p.parse::<f32>().ok().map(|n| (n / 255.).clamp(0., 1.)),
        }
    };
    let a = match alpha {
        None => 1.,
        Some(a) => match a.strip_suffix('%') {
            Some(percent) => percent.parse::<f32>().ok()? / 100.,
            None => a.parse::<f32>().ok()?,
        }
        .clamp(0., 1.),
    };
    Some(Rgba { r: channel(parts[0])?, g: channel(parts[1])?, b: channel(parts[2])?, a })
}

/// `#rrggbbaa` (what gpui's `Rgba` deserializes).
fn hex(color: Rgba) -> String {
    let byte = |c: f32| (c.clamp(0., 1.) * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}{:02x}", byte(color.r), byte(color.g), byte(color.b), byte(color.a))
}

// ---------------------------------------------------------------- chrome

/// The editor surface colours of a theme (its `EditorView.theme` spec).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorChrome {
    pub background: Hsla,
    pub foreground: Hsla,
    pub caret: Hsla,
    pub selection: Hsla,
    pub active_line: Hsla,
    pub gutter_background: Hsla,
    pub gutter_foreground: Hsla,
    pub selection_match: Hsla,
    pub search_match: Hsla,
}

/// The chrome keys of the fixture, in [`EditorChrome`] order.
pub const CHROME_KEYS: [&str; 9] = [
    "background",
    "foreground",
    "caret",
    "selection",
    "activeLine",
    "gutterBackground",
    "gutterForeground",
    "selectionMatch",
    "searchMatch",
];

/// CodeMirror's base theme where a theme sets nothing: `@codemirror/view` 6.43.0
/// (`.cm-cursor` black / `&dark` `#ddd`, `&light .cm-activeLine` `#cceeff44` / `&dark` `#99eeff33`,
/// `&light .cm-gutters` `#f5f5f5` `#6c6c6c` / `&dark` `#333338` `#ccc`) and `@codemirror/search`
/// 6.7.0 (`.cm-selectionMatch` `#99ff7780`, `&light .cm-searchMatch` `#ffff0054` / `&dark`
/// `#00ffff8a`). Background and foreground are always set by DBX's themes.
pub fn base_theme_fallback(key: &str, dark: bool) -> &'static str {
    match (key, dark) {
        ("caret", false) => "black",
        ("caret", true) => "#ddd",
        ("activeLine", false) => "#cceeff44",
        ("activeLine", true) => "#99eeff33",
        ("gutterBackground", false) => "#f5f5f5",
        ("gutterBackground", true) => "#333338",
        ("gutterForeground", false) => "#6c6c6c",
        ("gutterForeground", true) => "#ccc",
        ("selectionMatch", _) => "#99ff7780",
        ("searchMatch", false) => "#ffff0054",
        ("searchMatch", true) => "#00ffff8a",
        ("background", false) => "#ffffff",
        ("background", true) => "#000000",
        ("foreground", false) => "#000000",
        ("foreground", true) => "#ffffff",
        // `.cm-trimmedSelection` fallback (`buildEditorFontThemeRules`).
        _ => "rgb(148 163 184 / 38%)",
    }
}

fn chrome_from(values: &dyn Fn(&str) -> Option<String>, dark: bool) -> EditorChrome {
    let color = |key: &str| -> Hsla {
        values(key)
            .and_then(|v| parse_css_color(&v))
            .or_else(|| parse_css_color(base_theme_fallback(key, dark)))
            .unwrap_or_else(|| gpui_kit::rgb(0))
            .into()
    };
    EditorChrome {
        background: color("background"),
        foreground: color("foreground"),
        caret: color("caret"),
        selection: color("selection"),
        active_line: color("activeLine"),
        gutter_background: color("gutterBackground"),
        gutter_foreground: color("gutterForeground"),
        selection_match: color("selectionMatch"),
        search_match: color("searchMatch"),
    }
}

// ---------------------------------------------------------------- tokens

/// One lezer tag's style.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TokenStyle {
    pub color: Option<String>,
    pub italic: bool,
    pub bold: bool,
}

/// Fixture tag name -> gpui-component highlight name. `null`, `special(name)` and
/// `special(string)` have no tree-sitter-sequel capture and are not mapped.
pub const TOKEN_HIGHLIGHTS: [(&str, &str); 12] = [
    ("keyword", "keyword"),
    ("string", "string"),
    ("number", "number"),
    ("comment", "comment"),
    ("operator", "operator"),
    ("typeName", "type"),
    ("function", "function"),
    ("name", "variable"),
    ("propertyName", "property"),
    ("punctuation", "punctuation"),
    ("bool", "boolean"),
    // `SQL_BUILTIN_HIGHLIGHT_TAG` (`tags.standard(tags.name)`).
    ("builtin", "variable.special"),
];

fn recorded_tokens(value: &str) -> Vec<(String, Option<TokenStyle>)> {
    let Some(tokens) = fixture()["themes"][value]["tokens"].as_object() else { return Vec::new() };
    tokens
        .iter()
        .map(|(tag, style)| {
            let style = style.as_object().map(|s| TokenStyle {
                color: s.get("color").and_then(Value::as_str).map(String::from),
                italic: s.get("fontStyle").and_then(Value::as_str) == Some("italic"),
                bold: s.get("fontWeight").and_then(Value::as_str) == Some("bold"),
            });
            (tag.clone(), style)
        })
        .collect()
}

// ---------------------------------------------------------------- custom theme

/// `CustomThemeColors` as stored: the JSON object, kept as is (the builder spreads every key).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CustomThemeColors(pub Map<String, Value>);

impl CustomThemeColors {
    /// `DEFAULT_CUSTOM_THEME_COLORS`.
    pub fn defaults() -> Self {
        Self(fixture()["defaultCustomThemeColors"].as_object().cloned().unwrap_or_default())
    }

    /// `{ ...DEFAULT_CUSTOM_THEME_COLORS, ...value }`, with JS spread semantics for a value that is
    /// not an object (an array or string spreads its indices; anything else adds nothing).
    pub fn merged_over_defaults(value: &Value) -> Self {
        let mut map = Self::defaults().0;
        match value {
            Value::Object(object) => map.extend(object.clone()),
            Value::Array(items) => map.extend(items.iter().enumerate().map(|(i, v)| (i.to_string(), v.clone()))),
            Value::String(s) => {
                map.extend(s.chars().enumerate().map(|(i, c)| (i.to_string(), Value::String(c.to_string()))))
            }
            _ => {}
        }
        Self(map)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }
}

/// `customThemeColors` in `editorThemes.ts:60`.
fn custom_theme_base() -> Map<String, Value> {
    match json!({
        "lineNumber": "#6c7086", "lineNumberActive": "#cdd6f4", "selection": "#313244", "cursor": "#f5e0dc",
        "keyword": "#cba6f7", "string": "#a6e3a1", "number": "#fab387", "comment": "#6c7086", "type": "#89b4fa",
        "variable": "#f38ba8", "function": "#89dceb", "operator": "#89b4fa", "punctuation": "#9399b2",
        "property": "#f9e2af", "tag": "#cba6f7", "attribute": "#fab387", "className": "#f9e2af",
        "gutterBackground": "#181825", "activeLine": "#313244", "matchingBracket": "#45475a",
        "builtin": "#89dceb", "meta": "#cdd6f4", "invalid": "#f38ba8"
    }) {
        Value::Object(map) => map,
        _ => unreachable!(),
    }
}

/// `c` in `createCustomTheme`: `{ background, foreground, ...customThemeColors, ...colors,
/// gutterBackground }`, then `field` copied to `variable` and `property` when set.
fn custom_theme_values(colors: Option<&CustomThemeColors>, dark: bool) -> Map<String, Value> {
    let user = colors.map(|c| &c.0);
    // `colors?.background ?? (dark ? "#1e1e2e" : "#fafafa")` (`resolveCustomThemeBackgrounds`).
    let user_background = user.and_then(|m| m.get("background")).filter(|v| !v.is_null()).cloned();
    let background = user_background.clone().unwrap_or_else(|| Value::from(if dark { "#1e1e2e" } else { "#fafafa" }));
    let gutter_background = user_background.unwrap_or_else(|| Value::from("#181825"));
    let mut c = Map::new();
    c.insert("background".into(), background);
    c.insert("foreground".into(), Value::from(if dark { "#cdd6f4" } else { "#242424" }));
    c.extend(custom_theme_base());
    if let Some(user) = user {
        c.extend(user.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())));
        // `if (colors.field)`: truthy.
        if let Some(field) = user.get("field").filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
            c.insert("variable".into(), field.clone());
            c.insert("property".into(), field.clone());
        }
    }
    c.insert("gutterBackground".into(), gutter_background);
    c
}

/// The custom theme's `HighlightStyle` for the recorded tags (`createCustomTheme`, `:153`).
pub fn custom_theme_tokens(colors: Option<&CustomThemeColors>, dark: bool) -> Vec<(String, Option<TokenStyle>)> {
    let c = custom_theme_values(colors, dark);
    let style = |key: &str, italic: bool| {
        Some(TokenStyle { color: c.get(key).and_then(Value::as_str).map(String::from), italic, bold: false })
    };
    [
        ("keyword", style("keyword", false)),
        ("string", style("string", false)),
        ("number", style("number", false)),
        ("comment", style("comment", true)),
        ("operator", style("operator", false)),
        ("typeName", style("type", false)),
        ("function", style("function", false)),
        ("name", style("variable", false)),
        ("propertyName", style("property", false)),
        ("punctuation", style("punctuation", false)),
        ("bool", style("keyword", false)),
        ("null", style("keyword", false)),
        ("builtin", style("builtin", false)),
        ("specialName", style("builtin", false)),
        ("quotedIdentifier", style("string", false)),
    ]
    .into_iter()
    .map(|(tag, style)| (tag.to_string(), style))
    .collect()
}

/// The custom theme's chrome (`createCustomTheme`'s `EditorView.theme`).
fn custom_theme_chrome_value(colors: Option<&CustomThemeColors>, dark: bool, key: &str) -> Option<String> {
    let c = custom_theme_values(colors, dark);
    let field = match key {
        "background" => "background",
        "foreground" => "foreground",
        "caret" => "cursor",
        // `--dbx-editor-selection-background: c.selection`.
        "selection" => "selection",
        "activeLine" => "activeLine",
        "gutterBackground" => "gutterBackground",
        "gutterForeground" => "lineNumber",
        _ => return None,
    };
    c.get(field).and_then(Value::as_str).map(String::from)
}

// ---------------------------------------------------------------- theme

/// The resolved theme's tokens and chrome.
fn theme_parts(
    id: &EditorThemeId,
    custom: Option<&CustomThemeColors>,
    appearance: Appearance,
) -> (EditorThemeId, bool, Vec<(String, Option<TokenStyle>)>, EditorChrome) {
    let resolved = resolve_editor_theme(id, appearance, "pearl");
    if let EditorThemeId::Custom(_) = resolved {
        let dark = appearance.is_dark();
        let chrome = chrome_from(&|key: &str| custom_theme_chrome_value(custom, dark, key), dark);
        return (resolved, dark, custom_theme_tokens(custom, dark), chrome);
    }
    let record = &fixture()["themes"][resolved.value()];
    let dark = record["dark"].as_bool().unwrap_or(false);
    let chrome = record["chrome"].clone();
    let chrome = chrome_from(&|key: &str| chrome[key].as_str().map(String::from), dark);
    (resolved.clone(), dark, recorded_tokens(resolved.value()), chrome)
}

/// `loadEditorTheme(theme, appearance, customColors)` as a gpui-component highlight theme and
/// editor chrome. `App` resolves with the `pearl` palette; resolve first for another palette.
pub fn editor_theme(
    id: &EditorThemeId,
    custom: Option<&CustomThemeColors>,
    appearance: Appearance,
) -> (HighlightTheme, EditorChrome) {
    let (resolved, dark, tokens, chrome) = theme_parts(id, custom, appearance);
    let mut syntax = Map::new();
    for (tag, name) in TOKEN_HIGHLIGHTS {
        let Some(Some(style)) = tokens.iter().find(|(t, _)| t == tag).map(|(_, s)| s.clone()) else { continue };
        let mut entry = Map::new();
        if let Some(color) = style.color.as_deref().and_then(parse_css_color) {
            entry.insert("color".into(), Value::from(hex(color)));
        }
        if style.italic {
            entry.insert("font_style".into(), Value::from("italic"));
        }
        if style.bold {
            entry.insert("font_weight".into(), Value::from(700));
        }
        if !entry.is_empty() {
            syntax.insert(name.into(), Value::Object(entry));
        }
    }
    let (error, warning) = editor_diagnostic_colors(Appearance::from_dark(dark));
    let h = |c: Hsla| Value::from(hex(c.to_rgb()));
    let theme = json!({
        "name": format!("dbx-{}", resolved.value()),
        "appearance": if dark { "dark" } else { "light" },
        "style": {
            "editor.background": h(chrome.background),
            "editor.foreground": h(chrome.foreground),
            "editor.active_line.background": h(chrome.active_line),
            "editor.line_number": h(chrome.gutter_foreground),
            "editor.active_line_number": h(chrome.foreground),
            "editor.gutter.background": h(chrome.gutter_background),
            "error": hex(error),
            "warning": hex(warning),
            "syntax": syntax,
        }
    });
    let theme = serde_json::from_value(theme).expect("the DBX highlight theme deserializes");
    (theme, chrome)
}

/// [`editor_theme`] with the highlight theme in an `Arc` (what the editor style shares).
pub fn editor_theme_arc(
    id: &EditorThemeId,
    custom: Option<&CustomThemeColors>,
    appearance: Appearance,
) -> (Arc<HighlightTheme>, EditorChrome) {
    let (theme, chrome) = editor_theme(id, custom, appearance);
    (Arc::new(theme), chrome)
}

/// The tokens and chrome before conversion (what `tests/editor_themes.rs` compares with Vue).
pub fn editor_theme_tokens(
    id: &EditorThemeId,
    custom: Option<&CustomThemeColors>,
    appearance: Appearance,
) -> (Vec<(String, Option<TokenStyle>)>, EditorChrome) {
    let (_, _, tokens, chrome) = theme_parts(id, custom, appearance);
    (tokens, chrome)
}

/// `SQL_VARIABLE_SYNTAX_DATABASE_TYPES` (`lib/sql/sqlVariableSyntax.ts:53`, `manifestDatabaseTypes()`).
pub fn sql_variable_syntax_database_types() -> Vec<&'static str> {
    fixture()["sqlVariableSyntaxDatabaseTypes"]
        .as_array()
        .map(|types| types.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------- applying a theme to the editor

/// `buildEditorFontThemeRules`: `.cm-content { lineHeight: "1.6" }`.
pub const EDITOR_LINE_HEIGHT: f32 = 1.6;

/// What the SQL editor takes from the editor settings besides its behavior: `fontFamily`,
/// `fontSize`, `theme` and the active custom theme's colours.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorLook {
    /// The CSS font stack (`fontFamily`).
    pub font_family: String,
    pub font_size: f32,
    pub theme: EditorThemeId,
    pub custom: CustomThemeColors,
}

impl EditorLook {
    pub fn from_settings(view: &crate::settings::editor::EditorSettingsView) -> Self {
        let theme = EditorThemeId::parse(&view.theme(), &view.active_custom_theme_id()).unwrap_or(EditorThemeId::App);
        Self {
            font_family: view.font_family(),
            // `fontSize ?? 13`; a size that cannot render falls back to the default.
            font_size: Some(view.font_size()).filter(|s| s.is_finite() && *s > 0.).unwrap_or(13.),
            theme,
            custom: CustomThemeColors(view.active_custom_theme_colors()),
        }
    }

    pub fn defaults() -> Self {
        Self::from_settings(&crate::settings::editor::EditorSettingsView::defaults())
    }

    /// The first family of the stack the system has; the theme's monospace font for a generic
    /// family (`monospace`) or when none is installed.
    pub fn resolved_font_family(&self, cx: &gpui_kit::App) -> gpui_kit::SharedString {
        use gpui_kit::component::ActiveTheme as _;
        thread_local! {
            static FONTS: std::cell::RefCell<Option<std::collections::HashSet<String>>> = const { std::cell::RefCell::new(None) };
        }
        let family = FONTS.with(|fonts| {
            let mut fonts = fonts.borrow_mut();
            let fonts = fonts.get_or_insert_with(|| cx.text_system().all_font_names().into_iter().collect());
            resolve_font_family(&self.font_family, &|name| fonts.contains(name))
        });
        family.map_or_else(|| cx.theme().mono_font_family.clone(), Into::into)
    }
}

/// The first family of a CSS font stack for which `available` holds, unquoted; `None` when the
/// stack reaches a generic family (`monospace`, `sans-serif`, …) or ends first.
pub fn resolve_font_family(stack: &str, available: &dyn Fn(&str) -> bool) -> Option<String> {
    const GENERIC: [&str; 8] =
        ["monospace", "sans-serif", "serif", "system-ui", "ui-monospace", "cursive", "fantasy", "-apple-system"];
    for part in stack.split(',') {
        let family = part.trim().trim_matches(|c| c == '\'' || c == '"').trim();
        if family.is_empty() {
            continue;
        }
        if GENERIC.contains(&family.to_ascii_lowercase().as_str()) {
            return None;
        }
        if available(family) {
            return Some(family.to_string());
        }
    }
    None
}

/// The editor theme resolved for the app's current appearance and palette.
#[derive(Clone)]
pub struct ResolvedEditorTheme {
    key: (EditorThemeId, CustomThemeColors, Appearance),
    pub resolved: EditorThemeId,
    pub appearance: Appearance,
    pub highlight: Arc<HighlightTheme>,
    pub chrome: EditorChrome,
}

impl ResolvedEditorTheme {
    /// `loadEditorTheme(theme, appAppearance, customColors, appPalette)` for `look`, reusing
    /// `cache` when nothing it depends on changed.
    pub fn current(look: &EditorLook, cache: Option<Self>, cx: &gpui_kit::App) -> Self {
        let dark = crate::theme::DbxTheme::get(cx).dark;
        // `themePalette` (a hover preview included) and the active custom colours (`useTheme`).
        let palette = crate::theme::effective_palette(cx);
        let custom_background =
            (palette == "custom").then(|| crate::theme::active_custom_ui_colors(dark, cx).background);
        let appearance =
            editor_theme_appearance_for(Appearance::from_dark(dark), &palette, custom_background.as_deref());
        let resolved = resolve_editor_theme(&look.theme, appearance, &palette);
        let key = (resolved.clone(), look.custom.clone(), appearance);
        if let Some(cache) = cache.filter(|c| c.key == key) {
            return cache;
        }
        let (highlight, chrome) = editor_theme_arc(&resolved, Some(&look.custom), appearance);
        Self { key, resolved, appearance, highlight, chrome }
    }

    /// The gpui-base editor style for this theme (what gpui-component's `Input` would project
    /// from the app theme).
    pub fn input_style(&self, cx: &gpui_kit::App) -> gpui_kit::base::input::InputEditorStyle {
        use gpui_kit::base::input::{DiagnosticColors, InputEditorStyle};
        use gpui_kit::component::ActiveTheme as _;
        let theme = cx.theme();
        let (error, warning) = editor_diagnostic_colors(self.appearance);
        let chrome = &self.chrome;
        InputEditorStyle {
            foreground: chrome.foreground,
            muted_foreground: chrome.gutter_foreground,
            background: chrome.background,
            border: theme.border,
            selection: chrome.selection,
            caret: chrome.caret,
            diagnostics: DiagnosticColors {
                error: error.into(),
                warning: warning.into(),
                info: theme.highlight_theme.style.status.info(cx),
                hint: theme.highlight_theme.style.status.hint(cx),
            },
            highlight_styles: self.highlight.clone(),
            editor_invisible: None,
            editor_active_line: Some(chrome.active_line),
            editor_gutter_background: Some(chrome.gutter_background),
            fold_icon_renderer: Some(fold_icon_renderer()),
        }
    }
}

/// gpui-component's fold toggle (`input.rs`, `fold_icon_renderer`), which the editor style
/// replaces wholesale.
fn fold_icon_renderer() -> gpui_kit::base::input::FoldIconRenderer {
    use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
    use gpui_kit::component::{IconName, Selectable as _, Sizable as _};
    use gpui_kit::{IntoElement as _, Styled as _};
    std::rc::Rc::new(|ix, is_folded| {
        Button::new(("fold-icon", ix))
            .ghost()
            .icon(if is_folded { IconName::ChevronRight } else { IconName::ChevronDown })
            .xsmall()
            .rounded(ButtonRounded::Small)
            .size(ds(14.))
            .selected(is_folded)
            .into_any_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::highlighter::HighlightTheme;

    fn rgba(c: Option<Rgba>) -> Option<(u8, u8, u8, u8)> {
        let b = |x: f32| (x * 255.).round() as u8;
        c.map(|c| (b(c.r), b(c.g), b(c.b), b(c.a)))
    }

    #[test]
    fn css_colours_parse_like_the_browser() {
        assert_eq!(rgba(parse_css_color("#282c34")), Some((0x28, 0x2c, 0x34, 255)));
        assert_eq!(rgba(parse_css_color("#fff")), Some((255, 255, 255, 255)));
        assert_eq!(rgba(parse_css_color("#6699ff0b")), Some((0x66, 0x99, 0xff, 0x0b)));
        assert_eq!(rgba(parse_css_color("rgb(148 163 184 / 38%)")), Some((148, 163, 184, 97)));
        assert_eq!(rgba(parse_css_color("rgba(1, 2, 3, 0.5)")), Some((1, 2, 3, 128)));
        assert_eq!(rgba(parse_css_color("transparent")), Some((0, 0, 0, 0)));
        assert_eq!(parse_css_color(""), None);
        assert_eq!(parse_css_color("#12"), None);
        assert_eq!(parse_css_color("var(--x)"), None);
    }

    #[test]
    fn theme_values_round_trip() {
        for theme in BUILTIN_THEMES {
            assert_eq!(EditorThemeId::parse(theme.value(), "x"), Some(theme.clone()));
            assert_eq!(EditorThemeId::from_select_value(&theme.select_value()), Some(theme.clone()));
            assert!(!theme.label().is_empty(), "{theme:?} has an EDITOR_THEMES label");
        }
        let custom = EditorThemeId::Custom("custom-1".into());
        assert_eq!(custom.select_value(), "custom:custom-1");
        assert_eq!(EditorThemeId::from_select_value("custom:custom-1"), Some(custom.clone()));
        assert_eq!(EditorThemeId::parse("custom", "custom-1"), Some(custom));
        assert_eq!(EditorThemeId::parse("solarized", "x"), None);
        assert_eq!(EditorThemeId::App.label(), "Follow app theme");
        assert!(EditorThemeId::OneDark.is_dark() && !EditorThemeId::VscodeLight.is_dark());
    }

    #[test]
    fn every_theme_builds_a_highlight_theme() {
        for theme in BUILTIN_THEMES.into_iter().chain([EditorThemeId::Custom("default".into())]) {
            for appearance in [Appearance::Light, Appearance::Dark] {
                let (highlight, _): (HighlightTheme, _) = editor_theme(&theme, None, appearance);
                assert!(highlight.style.syntax.keyword.is_some(), "{theme:?} {appearance:?} colours keywords");
            }
        }
    }

    #[test]
    fn ide_keywords_are_bold() {
        let (highlight, _) = editor_theme(&EditorThemeId::IdeaLight, None, Appearance::Light);
        let style = highlight.style("keyword").expect("keyword style");
        assert_eq!(style.font_weight, Some(gpui_kit::FontWeight::BOLD));
        let (highlight, _) = editor_theme(&EditorThemeId::OneDark, None, Appearance::Dark);
        assert_eq!(highlight.style("keyword").and_then(|s| s.font_weight), None);
    }

    #[test]
    fn custom_colours_merge_like_the_customizer() {
        let merged = CustomThemeColors::merged_over_defaults(&json!({ "keyword": "#000000", "extra": 1 }));
        assert_eq!(merged.get("keyword"), Some("#000000"));
        assert_eq!(merged.get("string"), CustomThemeColors::defaults().get("string"));
        assert_eq!(merged.0.get("extra"), Some(&json!(1)));
        assert_eq!(CustomThemeColors::merged_over_defaults(&json!(5)), CustomThemeColors::defaults());
        assert_eq!(CustomThemeColors::merged_over_defaults(&json!("ab")).get("1"), Some("b"));
    }
}
