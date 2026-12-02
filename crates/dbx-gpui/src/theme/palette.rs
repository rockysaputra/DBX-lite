//! App palettes, custom UI colours and corner styles (P2.8 Task 3).
//!
//! - `lib/app/appTheme.ts`: `APP_THEME_PALETTES` (generated in [`super::palettes`]), the custom UI
//!   colours (`APP_CUSTOM_UI_COLOR_DEFS`, defaults, `deriveCustomUiColors`, `mixHex`,
//!   `readableTextOn`, `wcagContrastRatio`), `normalizeAppCornerStyle`;
//! - `composables/useTheme.ts`: the palette class on `html` (a palette block overrides the `:root`
//!   and `.dark` custom properties, and `html.theme-x.dark` overrides `html.theme-x`), the custom
//!   colours as inline custom properties, `previewThemePalette`, `setCornerStyle`;
//! - `styles/globals.css:155-175`: `:root[data-corner-style="large" | "none"]`. There is no rule
//!   for "small": it keeps the `tokens.css` radii (4 / 4 / 6).
//!
//! [`DbxTheme::resolve`] is the cascade for one palette, mode, custom colour set and corner style.
//! `tests/theme_tokens.rs` checks every palette block of `globals.css` against it.

use gpui_kit::{px, Rgba};
use serde_json::{Map, Value};

use super::palettes::APP_THEME_PALETTES;
use super::{rgb8, DbxTheme};

/// `AppCustomUiColors` keys, in `APP_CUSTOM_UI_COLOR_DEFS` order.
pub const CUSTOM_UI_KEYS: [&str; 5] = ["background", "foreground", "primary", "border", "sidebar"];

/// `APP_CUSTOM_UI_COLOR_DEFS`: (key, CSS custom property, label key).
pub const CUSTOM_UI_COLOR_DEFS: [(&str, &str, &str); 5] = [
    ("background", "--background", "settings.customUiBackground"),
    ("foreground", "--foreground", "settings.customUiForeground"),
    ("primary", "--primary", "settings.customUiPrimary"),
    ("border", "--border", "settings.customUiBorder"),
    ("sidebar", "--sidebar", "settings.customUiSidebar"),
];

/// `AppCustomUiColors`: five `#rrggbb` strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomUiColors {
    pub background: String,
    pub foreground: String,
    pub primary: String,
    pub border: String,
    pub sidebar: String,
}

impl CustomUiColors {
    pub fn get(&self, key: &str) -> &str {
        match key {
            "background" => &self.background,
            "foreground" => &self.foreground,
            "primary" => &self.primary,
            "border" => &self.border,
            _ => &self.sidebar,
        }
    }

    pub fn with(&self, key: &str, value: &str) -> Self {
        let mut next = self.clone();
        match key {
            "background" => next.background = value.to_string(),
            "foreground" => next.foreground = value.to_string(),
            "primary" => next.primary = value.to_string(),
            "border" => next.border = value.to_string(),
            "sidebar" => next.sidebar = value.to_string(),
            _ => {}
        }
        next
    }

    /// The stored JSON (`JSON.stringify(next)`).
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        for key in CUSTOM_UI_KEYS {
            map.insert(key.to_string(), Value::from(self.get(key)));
        }
        Value::Object(map)
    }

    /// `DEFAULT_APP_CUSTOM_UI_COLORS` (light) or `_DARK`.
    pub fn defaults(dark: bool) -> Self {
        let (background, foreground, primary, border, sidebar) = if dark {
            ("#131416", "#d7d7db", "#d0d0d6", "#6e6e72", "#19191c")
        } else {
            ("#ffffff", "#0a0a0a", "#171717", "#e5e5e5", "#fafafa")
        };
        Self {
            background: background.into(),
            foreground: foreground.into(),
            primary: primary.into(),
            border: border.into(),
            sidebar: sidebar.into(),
        }
    }
}

/// `/^#[0-9a-fA-F]{6}$/`.
pub fn is_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// `normalizeAppCustomUiColors`: each key keeps a valid `#rrggbb` string, else the light default.
pub fn normalize_custom_ui_colors(value: &Value) -> CustomUiColors {
    let defaults = CustomUiColors::defaults(false);
    let pick = |key: &str| match value.get(key).and_then(Value::as_str) {
        Some(candidate) if is_hex_color(candidate) => candidate.to_string(),
        _ => defaults.get(key).to_string(),
    };
    CustomUiColors {
        background: pick("background"),
        foreground: pick("foreground"),
        primary: pick("primary"),
        border: pick("border"),
        sidebar: pick("sidebar"),
    }
}

/// `parseStoredCustomUiColors`: the stored JSON text or value, else `None`.
pub fn parse_stored_custom_ui_colors(value: Option<&Value>) -> Option<CustomUiColors> {
    match value? {
        Value::String(text) if !text.is_empty() => {
            serde_json::from_str::<Value>(text).ok().map(|parsed| normalize_custom_ui_colors(&parsed))
        }
        Value::Object(_) => Some(normalize_custom_ui_colors(value?)),
        _ => None,
    }
}

fn hex_channels(hex: &str) -> [u8; 3] {
    let channel = |i: usize| hex.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0);
    [channel(1), channel(3), channel(5)]
}

/// `Math.round` for the non-negative numbers `mixHex` produces.
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// `mixHex`: `a + (b - a) * weight` per channel, rounded.
pub fn mix_hex(a: &str, b: &str, weight: f64) -> [u8; 3] {
    let (a, b) = (hex_channels(a), hex_channels(b));
    let mix = |i: usize| js_round(f64::from(a[i]) + (f64::from(b[i]) - f64::from(a[i])) * weight) as u8;
    [mix(0), mix(1), mix(2)]
}

fn hex_of(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// `hexRelativeLuminance` (WCAG 2.x, 0..1).
pub fn relative_luminance(rgb: [u8; 3]) -> f64 {
    let linear = |c: u8| {
        let c = f64::from(c) / 255.;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

/// `wcagContrastRatio`.
pub fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `readableTextOn`: white or near-black, whichever contrasts more.
pub fn readable_text_on(rgb: [u8; 3]) -> [u8; 3] {
    let white = [255, 255, 255];
    let black = [10, 10, 10];
    if contrast_ratio(rgb, white) >= contrast_ratio(rgb, black) {
        white
    } else {
        black
    }
}

/// `customUiAppearance`: a background darker than luminance 0.2 is a dark appearance.
pub fn custom_ui_is_dark(colors: &CustomUiColors) -> bool {
    relative_luminance(hex_channels(&colors.background)) < 0.2
}

/// A `#rrggbb` colour (black for anything else).
pub fn parse_hex(hex: &str) -> Rgba {
    color(hex_channels(hex))
}

fn color(rgb: [u8; 3]) -> Rgba {
    rgb8(rgb[0], rgb[1], rgb[2])
}

/// `deriveCustomUiColors` plus the five chosen colours: the custom properties `useTheme` sets on
/// `html` for the custom palette, as far as `DbxTheme` carries them.
pub fn custom_ui_tokens(colors: &CustomUiColors) -> Vec<(&'static str, Rgba)> {
    let (background, foreground, primary, border, sidebar) =
        (&colors.background, &colors.foreground, &colors.primary, &colors.border, &colors.sidebar);
    let own = |hex: &String| color(hex_channels(hex));
    let mix = |a: &str, b: &str, w: f64| color(mix_hex(a, b, w));
    let primary_fg = color(readable_text_on(hex_channels(primary)));
    let secondary = mix(background, foreground, 0.06);
    let card = mix(background, foreground, 0.03);
    vec![
        ("--background", own(background)),
        ("--foreground", own(foreground)),
        ("--primary", own(primary)),
        ("--border", own(border)),
        ("--sidebar", own(sidebar)),
        ("--card", card),
        ("--popover", card),
        ("--popover-foreground", own(foreground)),
        ("--secondary", secondary),
        ("--secondary-foreground", own(foreground)),
        ("--muted", secondary),
        ("--muted-foreground", mix(foreground, background, 0.58)),
        ("--accent", mix(background, foreground, 0.12)),
        ("--accent-foreground", own(foreground)),
        ("--primary-foreground", primary_fg),
        ("--sidebar-foreground", own(foreground)),
        ("--sidebar-accent", mix(sidebar, foreground, 0.06)),
        ("--sidebar-accent-foreground", own(foreground)),
        ("--sidebar-border", own(border)),
        ("--input", own(border)),
        ("--dbx-chrome", mix(background, foreground, 0.02)),
        ("--dbx-chrome-muted", mix(background, foreground, 0.035)),
        ("--dbx-content", own(background)),
        ("--dbx-editor-toolbar", mix(background, foreground, 0.02)),
        ("--dbx-gutter", mix(background, foreground, 0.035)),
        ("--dbx-sidebar-header", mix(sidebar, foreground, 0.02)),
    ]
}

/// `normalizeAppCornerStyle`: "none" and "small" are kept, anything else is "large".
pub fn normalize_corner_style(value: &str) -> &'static str {
    match value {
        "none" => "none",
        "small" => "small",
        _ => "large",
    }
}

/// The radius tokens (`--dbx-radius-sm`, `-md`, `-lg`) of a corner style: `globals.css:155-175`
/// for "large" and "none", the `tokens.css` `:root` values for "small".
pub fn corner_radii(style: &str) -> (f32, f32, f32) {
    match normalize_corner_style(style) {
        "none" => (0., 0., 0.),
        "small" => (4., 4., 6.),
        _ => (6., 6., 10.),
    }
}

/// The palette with `value`, pearl for an unknown one (`normalizeAppThemePalette`).
pub fn palette(value: &str) -> &'static super::palettes::Palette {
    APP_THEME_PALETTES.iter().find(|p| p.value == value).unwrap_or(&APP_THEME_PALETTES[0])
}

impl DbxTheme {
    /// Sets one `tokens.css` custom property; names `DbxTheme` does not carry are ignored.
    pub fn set_token(&mut self, name: &str, value: Rgba) {
        match name {
            "--background" => self.background = value,
            "--foreground" => self.foreground = value,
            "--card" => self.card = value,
            "--popover" => self.popover = value,
            "--popover-foreground" => self.popover_foreground = value,
            "--primary" => self.primary = value,
            "--primary-foreground" => self.primary_foreground = value,
            "--secondary" => self.secondary = value,
            "--secondary-foreground" => self.secondary_foreground = value,
            "--muted" => self.muted = value,
            "--muted-foreground" => self.muted_foreground = value,
            "--accent" => self.accent = value,
            "--accent-foreground" => self.accent_foreground = value,
            "--destructive" => self.destructive = value,
            "--border" => self.border = value,
            "--input" => self.input = value,
            "--ring" => self.ring = value,
            "--sidebar" => self.sidebar = value,
            "--sidebar-foreground" => self.sidebar_foreground = value,
            "--sidebar-accent" => self.sidebar_accent = value,
            "--sidebar-accent-foreground" => self.sidebar_accent_foreground = value,
            "--sidebar-border" => self.sidebar_border = value,
            "--success" => self.success = value,
            "--dbx-chrome" => self.chrome = value,
            "--dbx-chrome-muted" => self.chrome_muted = value,
            "--dbx-content" => self.content = value,
            "--dbx-editor-toolbar" => self.editor_toolbar = value,
            "--dbx-gutter" => self.gutter = value,
            "--dbx-sidebar-header" => self.sidebar_header = value,
            "--dbx-window-top-border" => self.window_top_border = value,
            _ => {}
        }
    }

    /// The tokens of `palette` (and `custom` colours for the "custom" palette) in `dark` or light
    /// mode, with the radii of `corner_style`: `:root`, then `.dark`, then `html.theme-x`, then
    /// `html.theme-x.dark`, then the inline custom colours.
    pub fn resolve(dark: bool, palette_value: &str, custom: Option<&CustomUiColors>, corner_style: &str) -> Self {
        let mut theme = if dark { Self::dark() } else { Self::light() };
        let palette = palette(palette_value);
        for (name, [r, g, b], a) in palette.light {
            theme.set_token(name, super::rgba8(*r, *g, *b, *a));
        }
        if dark {
            for (name, [r, g, b], a) in palette.dark {
                theme.set_token(name, super::rgba8(*r, *g, *b, *a));
            }
        }
        if palette.value == "custom" {
            let colors = custom.cloned().unwrap_or_else(|| CustomUiColors::defaults(dark));
            for (name, value) in custom_ui_tokens(&colors) {
                theme.set_token(name, value);
            }
        }
        let (sm, md, lg) = corner_radii(corner_style);
        theme.radius_sm = px(sm);
        theme.radius_md = px(md);
        theme.radius_lg = px(lg);
        theme
    }
}

/// `mixHex` as the `rgb(r g b)` text the CSS carries (a test helper for the derived values).
#[cfg(test)]
fn mix_hex_css(a: &str, b: &str, weight: f64) -> String {
    let [r, g, bl] = mix_hex(a, b, weight);
    format!("rgb({r} {g} {bl})")
}

/// The hex text of a colour (`#rrggbb`), for the pickers.
pub fn to_hex(color: Rgba) -> String {
    hex_of([(color.r * 255.).round() as u8, (color.g * 255.).round() as u8, (color.b * 255.).round() as u8])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn corner_styles_set_the_radius_tokens() {
        assert_eq!(corner_radii("none"), (0., 0., 0.));
        assert_eq!(corner_radii("small"), (4., 4., 6.));
        assert_eq!(corner_radii("large"), (6., 6., 10.));
        // `normalizeAppCornerStyle`: anything else is large.
        assert_eq!(corner_radii("round"), (6., 6., 10.));
        let none = DbxTheme::resolve(false, "pearl", None, "none");
        assert_eq!((none.radius_sm, none.radius_md, none.radius_lg), (px(0.), px(0.), px(0.)));
        let small = DbxTheme::resolve(true, "mist", None, "small");
        assert_eq!((small.radius_sm, small.radius_md, small.radius_lg), (px(4.), px(4.), px(6.)));
        // The colours do not depend on the corner style.
        assert_eq!(none.background, DbxTheme::light().background);
    }

    #[test]
    fn custom_colours_normalize_and_derive_like_vue() {
        let colors = normalize_custom_ui_colors(&json!({ "background": "#112233", "foreground": "red", "primary": 3 }));
        assert_eq!(colors.background, "#112233");
        assert_eq!(colors.foreground, "#0a0a0a", "an invalid colour falls back to the light default");
        assert_eq!(colors.primary, "#171717");
        assert_eq!(normalize_custom_ui_colors(&Value::Null), CustomUiColors::defaults(false));
        // `mixHex`.
        assert_eq!(mix_hex("#000000", "#ffffff", 0.5), [128, 128, 128]);
        assert_eq!(mix_hex_css("#ffffff", "#0a0a0a", 0.03), "rgb(248 248 248)");
        // `readableTextOn`.
        assert_eq!(readable_text_on([255, 255, 255]), [10, 10, 10]);
        assert_eq!(readable_text_on([0, 0, 0]), [255, 255, 255]);
        // `customUiAppearance`.
        assert!(custom_ui_is_dark(&CustomUiColors::defaults(true)));
        assert!(!custom_ui_is_dark(&CustomUiColors::defaults(false)));
        // Stored JSON text or an object.
        let stored = Value::from(colors.to_json().to_string());
        assert_eq!(parse_stored_custom_ui_colors(Some(&stored)), Some(colors.clone()));
        assert_eq!(parse_stored_custom_ui_colors(Some(&Value::from("not json"))), None);
        assert_eq!(parse_stored_custom_ui_colors(None), None);
        // The custom palette resolves its tokens from the colours.
        let theme = DbxTheme::resolve(false, "custom", Some(&colors), "large");
        assert_eq!(theme.background, rgb8(0x11, 0x22, 0x33));
        assert_eq!(theme.content, rgb8(0x11, 0x22, 0x33));
        assert_eq!(theme.input, theme.border);
    }

    #[test]
    fn palettes_are_the_fourteen_of_vue() {
        let values: Vec<&str> = APP_THEME_PALETTES.iter().map(|p| p.value).collect();
        assert_eq!(
            values,
            [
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
                "custom"
            ]
        );
        assert_eq!(palette("nope").value, "pearl");
        assert_eq!(palette("mist").class_name, Some("theme-soft"));
        assert!(APP_THEME_PALETTES.iter().filter(|p| p.class_name.is_some()).all(|p| !p.light.is_empty()));
    }
}
