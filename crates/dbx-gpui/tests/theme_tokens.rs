//! `DbxTheme` must match `apps/desktop/src/styles/tokens.css` exactly. The CSS
//! file is parsed at test time, so a token change in the Vue app fails here.

use std::collections::HashMap;

use dbx_gpui::theme::DbxTheme;
use gpui_kit::{px, Pixels, Rgba};

fn tokens_css() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/desktop/src/styles/tokens.css");
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("read {path}: {error}"))
}

/// Custom properties declared directly in the block opened by `selector {`.
fn block_vars(css: &str, selector: &str) -> HashMap<String, String> {
    let open = format!("\n{selector} {{");
    let start = css.find(&open).unwrap_or_else(|| panic!("no `{selector}` block")) + open.len();
    let end = start + css[start..].find("\n}").expect("unterminated block");
    css[start..end]
        .lines()
        .filter_map(|line| {
            let (name, value) = line.trim().strip_suffix(';')?.split_once(':')?;
            name.starts_with("--").then(|| (name.trim().to_string(), value.trim().to_string()))
        })
        .collect()
}

/// `.dark` only overrides colors; everything else (radii) cascades from `:root`.
fn theme_vars(dark: bool) -> HashMap<String, String> {
    let css = tokens_css();
    let mut vars = block_vars(&css, ":root");
    if dark {
        vars.extend(block_vars(&css, ".dark"));
    }
    vars
}

/// `rgb(R G B)` or `rgb(R G B / A)`.
fn css_color(value: &str) -> Rgba {
    let inner = value
        .strip_prefix("rgb(")
        .and_then(|v| v.strip_suffix(')'))
        .unwrap_or_else(|| panic!("not an rgb() color: {value}"));
    let (channels, alpha) = match inner.split_once('/') {
        Some((channels, alpha)) => (channels, alpha.trim().parse::<f32>().expect("alpha")),
        None => (inner, 1.0),
    };
    let c: Vec<f32> = channels.split_whitespace().map(|c| c.parse::<u8>().expect("channel") as f32 / 255.0).collect();
    assert_eq!(c.len(), 3, "{value}");
    Rgba { r: c[0], g: c[1], b: c[2], a: alpha }
}

fn css_px(value: &str) -> Pixels {
    px(value.strip_suffix("px").unwrap_or_else(|| panic!("not px: {value}")).parse().expect("px value"))
}

macro_rules! assert_tokens {
    ($theme:expr, $vars:expr, colors { $($field:ident => $var:literal),* $(,)? }, radii { $($rfield:ident => $rvar:literal),* $(,)? }) => {{
        let theme = $theme;
        let vars = $vars;
        let get = |name: &str| vars.get(name).unwrap_or_else(|| panic!("{name} missing from tokens.css")).clone();
        $(assert_eq!(theme.$field, css_color(&get($var)), "DbxTheme.{} != {}", stringify!($field), $var);)*
        $(assert_eq!(theme.$rfield, css_px(&get($rvar)), "DbxTheme.{} != {}", stringify!($rfield), $rvar);)*
    }};
}

fn check(theme: DbxTheme, dark: bool) {
    check_vars(theme, theme_vars(dark));
}

fn globals_css() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/desktop/src/styles/globals.css");
    std::fs::read_to_string(path).unwrap_or_else(|error| panic!("read {path}: {error}"))
}

/// The cascade of `html.<class>` over `:root` (and `.dark`): a palette block overrides the base
/// tokens, and `html.<class>.dark` overrides the palette's own light block.
fn palette_vars(class: &str, dark: bool) -> HashMap<String, String> {
    let globals = globals_css();
    let mut vars = theme_vars(dark);
    vars.extend(block_vars(&globals, &format!("html.{class}")));
    if dark {
        vars.extend(block_vars(&globals, &format!("html.{class}.dark")));
    }
    vars
}

fn check_palette(value: &str, class: &str, dark: bool) {
    // "small" keeps the `tokens.css` radii, which `check_vars` compares with `:root`.
    check_vars(DbxTheme::resolve(dark, value, None, "small"), palette_vars(class, dark));
}

fn check_vars(theme: DbxTheme, vars: HashMap<String, String>) {
    assert_tokens!(theme, vars,
        colors {
            background => "--background",
            foreground => "--foreground",
            card => "--card",
            popover => "--popover",
            popover_foreground => "--popover-foreground",
            primary => "--primary",
            primary_foreground => "--primary-foreground",
            secondary => "--secondary",
            secondary_foreground => "--secondary-foreground",
            muted => "--muted",
            muted_foreground => "--muted-foreground",
            accent => "--accent",
            accent_foreground => "--accent-foreground",
            destructive => "--destructive",
            border => "--border",
            input => "--input",
            ring => "--ring",
            sidebar => "--sidebar",
            sidebar_foreground => "--sidebar-foreground",
            sidebar_accent => "--sidebar-accent",
            sidebar_accent_foreground => "--sidebar-accent-foreground",
            sidebar_border => "--sidebar-border",
            success => "--success",
            chrome => "--dbx-chrome",
            chrome_muted => "--dbx-chrome-muted",
            content => "--dbx-content",
            editor_toolbar => "--dbx-editor-toolbar",
            gutter => "--dbx-gutter",
            sidebar_header => "--dbx-sidebar-header",
            window_top_border => "--dbx-window-top-border",
        },
        radii {
            radius_sm => "--dbx-radius-sm",
            radius_md => "--dbx-radius-md",
            radius_lg => "--dbx-radius-lg",
        }
    );
}

#[test]
fn light_tokens_match_css() {
    check(DbxTheme::light(), false);
}

#[test]
fn dark_tokens_match_css() {
    check(DbxTheme::dark(), true);
}

/// One light and one dark test per `html.theme-*` block of `globals.css`.
macro_rules! palette_tests {
    ($($name:ident => ($value:literal, $class:literal)),* $(,)?) => {
        mod palette_blocks {
            $(
                mod $name {
                    use crate::check_palette;

                    #[test]
                    fn light() {
                        check_palette($value, $class, false);
                    }

                    #[test]
                    fn dark() {
                        check_palette($value, $class, true);
                    }
                }
            )*
        }
    };
}

palette_tests! {
    mist => ("mist", "theme-soft"),
    graphite => ("graphite", "theme-graphite"),
    cobalt => ("cobalt", "theme-cobalt"),
    sage => ("sage", "theme-sage"),
    amber => ("amber", "theme-amber"),
    blush => ("blush", "theme-blush"),
    vscode => ("vscode", "theme-vscode"),
    idea => ("idea", "theme-idea"),
    xcode => ("xcode", "theme-xcode"),
    jetbrains => ("jetbrains", "theme-jetbrains"),
    cursor => ("cursor", "theme-cursor"),
    claude => ("claude", "theme-claude"),
}

/// Pearl and custom have no palette block: pearl is the base tokens.
#[test]
fn pearl_is_the_base_tokens() {
    check_vars(DbxTheme::resolve(false, "pearl", None, "small"), theme_vars(false));
    check_vars(DbxTheme::resolve(true, "pearl", None, "small"), theme_vars(true));
}

/// `APP_THEME_PALETTES` (`appTheme.ts`): value, label key, class and preview colour, in order;
/// every `html.theme-*` block of `globals.css` belongs to one of them.
#[test]
fn palette_list_matches_app_theme_ts() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/desktop/src/lib/app/appTheme.ts");
    let source = std::fs::read_to_string(path).unwrap();
    let start = source.find("export const APP_THEME_PALETTES").expect("palette list");
    let list = &source[start..source[start..].find("];").map(|end| start + end).unwrap()];
    let mut expected = Vec::new();
    for line in list.lines().filter(|line| line.contains("value: \"")) {
        let field = |name: &str| {
            let marker = format!("{name}: ");
            let rest = &line[line.find(&marker).unwrap() + marker.len()..];
            // The last field ends at ` }` (its `,` follows the brace).
            let end = [rest.find(','), rest.find(" }")].into_iter().flatten().min().unwrap();
            rest[..end].trim().trim_matches('"').to_string()
        };
        expected.push((field("value"), field("labelKey"), field("className"), field("previewColor")));
    }
    assert_eq!(expected.len(), 14);
    let ours: Vec<_> = dbx_gpui::theme::APP_THEME_PALETTES
        .iter()
        .map(|p| {
            (
                p.value.to_string(),
                p.label_key.to_string(),
                p.class_name.unwrap_or("null").to_string(),
                format!("#{:06x}", p.preview_color),
            )
        })
        .collect();
    assert_eq!(ours, expected);
    let globals = globals_css();
    for line in globals.lines().filter(|line| line.starts_with("html.theme-") && line.ends_with(" {")) {
        // The `html.theme-*` part of the selector (a block may go on to style a component).
        let root = line.trim_end_matches(" {").split([' ', ',', ':']).next().unwrap_or_default();
        let class = root.trim_start_matches("html.").trim_end_matches(".dark");
        assert!(
            dbx_gpui::theme::APP_THEME_PALETTES.iter().any(|p| p.class_name == Some(class)),
            "{class} has a block in globals.css but no palette"
        );
    }
}

/// `:root[data-corner-style="large" | "none"]` (`globals.css`) and the `tokens.css` radii (small).
#[test]
fn corner_styles_match_css() {
    let globals = globals_css();
    for (style, selector) in
        [("large", ":root[data-corner-style=\"large\"]"), ("none", ":root[data-corner-style=\"none\"]")]
    {
        let vars = block_vars(&globals, selector);
        let theme = DbxTheme::resolve(false, "pearl", None, style);
        assert_eq!(theme.radius_sm, css_px(&vars["--dbx-radius-sm"]), "{style} sm");
        assert_eq!(theme.radius_md, css_px(&vars["--dbx-radius-md"]), "{style} md");
        assert_eq!(theme.radius_lg, css_px(&vars["--dbx-radius-lg"]), "{style} lg");
    }
    let base = block_vars(&tokens_css(), ":root");
    let small = DbxTheme::resolve(false, "pearl", None, "small");
    assert_eq!(small.radius_sm, css_px(&base["--dbx-radius-sm"]));
    assert_eq!(small.radius_md, css_px(&base["--dbx-radius-md"]));
    assert_eq!(small.radius_lg, css_px(&base["--dbx-radius-lg"]));
}
