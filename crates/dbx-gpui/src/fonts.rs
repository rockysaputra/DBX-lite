//! Font families of the Appearance page and the grid wrench popover (P2.8 Task 3).
//!
//! - `lib/app/appFonts.ts`: the default stacks, `FONT_FAMILIES`, `cssFontFamilyForName`,
//!   `readableFontFamily`, `normalizeCustomFontFamilyInput`;
//! - `lib/app/fontFamilyOptions.ts`: `buildFontFamilyOptions`, `displayFontFamily`,
//!   `isPresetFontFamily`, `loadSystemFontNames` (cached, loaded on the first open);
//! - [`font_stack_to_family`]: what a CSS family list means for GPUI, which draws one family (plus
//!   fallbacks) and has no CSS font matching.
//!
//! `tests/settings_parity.rs` replays the `fontOptions` fixture of `settings-parity.json`.
//!
//! ## Generic families (`font_stack_to_family`)
//!
//! Tauri renders in WKWebView, so `monospace`, `sans-serif` and the other generic names resolve to
//! WebKit's default font settings on macOS, not to Chrome's:
//!
//! | CSS generic | GPUI family | why |
//! |---|---|---|
//! | `monospace`, `ui-monospace` | `Courier` | WebKit's default fixed-width font on macOS (`Courier`); `ui-monospace` is `SF Mono` where installed, else the same |
//! | `sans-serif`, `ui-sans-serif` | `Helvetica` | WebKit's default sans-serif font |
//! | `serif`, `ui-serif` | `Times` | WebKit's default serif font |
//! | `system-ui`, `-apple-system`, `BlinkMacSystemFont` | `.AppleSystemUIFont` | the system UI font, as WKWebView |
//! | `cursive`, `fantasy` | `Apple Chancery`, `Papyrus` | WebKit's defaults |
//!
//! A generic name ends the search (the CSS cascade would stop there, too), so
//! `'Missing', monospace` is `Courier`. Scenario S5 compares the editor and grid text with Tauri.

use std::collections::HashSet;
use std::sync::Arc;

use futures::future::{BoxFuture, FutureExt, Shared};
use gpui_kit::{App, Global, SharedString, Task};

/// `appFonts.ts`: `DEFAULT_UI_FONT_FAMILY`.
pub const DEFAULT_UI_FONT_FAMILY: &str =
    r#""Geist Variable", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Segoe UI", system-ui, sans-serif"#;
/// `appFonts.ts`: `SYSTEM_UI_FONT_FAMILY`.
pub const SYSTEM_UI_FONT_FAMILY: &str = r#"system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif"#;
/// `appFonts.ts`: `DEFAULT_DATA_GRID_FONT_FAMILY`.
pub const DEFAULT_DATA_GRID_FONT_FAMILY: &str =
    r#""Geist Variable Tabular", "Geist Variable", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", sans-serif"#;

/// `FONT_FAMILIES` (value, label).
pub const FONT_FAMILIES: [(&str, &str); 7] = [
    ("'Fira Code', 'Cascadia Code', 'Cascadia Mono', 'JetBrains Mono', monospace", "Fira Code"),
    ("'JetBrains Mono', 'Fira Code', monospace", "JetBrains Mono"),
    ("'Cascadia Code', 'Cascadia Mono', monospace", "Cascadia Code"),
    ("'Source Code Pro', monospace", "Source Code Pro"),
    ("'SF Mono', 'Menlo', monospace", "SF Mono / Menlo"),
    ("'Consolas', 'Courier New', monospace", "Consolas"),
    ("monospace", "System Monospace"),
];

/// `cssFontFamilyForName`: `'<name>', monospace` with `\` and `'` escaped.
pub fn css_font_family_for_name(name: &str) -> String {
    format!("'{}', monospace", name.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// `readableFontFamily`: the first family, unquoted (one leading and one trailing quote, as the
/// regex `^['"]|['"]$` strips them) and with `\'` unescaped.
pub fn readable_font_family(value: &str) -> String {
    let first = crate::connections::js::trim(value.split(',').next().unwrap_or(value));
    let first = first.strip_prefix(['\'', '"']).unwrap_or(first);
    let first = first.strip_suffix(['\'', '"']).unwrap_or(first);
    first.replace("\\'", "'")
}

/// `normalizeCustomFontFamilyInput`: a bare name becomes a `cssFontFamilyForName` list; text that
/// already has a comma or a quote is kept (trimmed).
pub fn normalize_custom_font_family_input(value: &str) -> String {
    let trimmed = crate::connections::js::trim(value);
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains(',') || trimmed.contains('\'') || trimmed.contains('"') {
        return trimmed.to_string();
    }
    css_font_family_for_name(trimmed)
}

/// `isPresetFontFamily`.
pub fn is_preset_font_family(value: &str) -> bool {
    FONT_FAMILIES.iter().any(|(preset, _)| *preset == value)
}

/// `displayFontFamily`: a preset's label, else the readable first family.
pub fn display_font_family(value: &str) -> String {
    FONT_FAMILIES
        .iter()
        .find(|(preset, _)| *preset == value)
        .map_or_else(|| readable_font_family(value), |(_, label)| (*label).to_string())
}

/// `buildFontFamilyOptions`: the leading values, the presets, one `cssFontFamilyForName` per system
/// font and the non-empty selected values, without duplicates, in that order.
pub fn build_font_family_options(system: &[String], selected: &[&str], leading: &[&str]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let all = leading
        .iter()
        .map(|v| (*v).to_string())
        .chain(FONT_FAMILIES.iter().map(|(v, _)| (*v).to_string()))
        .chain(system.iter().map(|name| css_font_family_for_name(name)))
        .chain(selected.iter().filter(|v| !v.is_empty()).map(|v| (*v).to_string()));
    for value in all {
        if seen.insert(value.clone()) {
            out.push(value);
        }
    }
    out
}

/// One entry of a font select.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontOption {
    /// The CSS family list stored in the setting.
    pub value: String,
    /// What the list and the trigger show (`displayFontFamily`).
    pub label: String,
    /// The family comes from the system font listing.
    pub system: bool,
}

fn option(value: String, system_values: &HashSet<String>) -> FontOption {
    FontOption {
        label: display_font_family(&value),
        system: system_values.contains(&value) && !is_preset_font_family(&value),
        value,
    }
}

fn options_from(values: Vec<String>, system: &[String]) -> Vec<FontOption> {
    let system_values: HashSet<String> = system.iter().map(|name| css_font_family_for_name(name)).collect();
    values.into_iter().map(|value| option(value, &system_values)).collect()
}

/// The options of a font select over `stored`: `buildFontFamilyOptions(system, [stored])`.
pub fn font_options(stored: &str, system: &[String]) -> Vec<FontOption> {
    options_from(build_font_family_options(system, &[stored], &[]), system)
}

/// The data grid font select (`tableFontOptions`, `SD:1174`): the default stack leads.
pub fn table_font_options(stored: &str, system: &[String]) -> Vec<FontOption> {
    options_from(build_font_family_options(system, &[stored], &[DEFAULT_DATA_GRID_FONT_FAMILY]), system)
}

/// The UI font select (`uiFontOptions`, `SD:1176`): the system UI stack, the app default, then the
/// same options as [`font_options`], then the stored value.
pub fn ui_font_options(stored: &str, system: &[String]) -> Vec<FontOption> {
    let mut values = vec![SYSTEM_UI_FONT_FAMILY.to_string(), DEFAULT_UI_FONT_FAMILY.to_string()];
    values.extend(build_font_family_options(system, &[stored], &[]));
    if !stored.is_empty() {
        values.push(stored.to_string());
    }
    let mut seen = HashSet::new();
    values.retain(|v| seen.insert(v.clone()));
    options_from(values, system)
}

/// `displayUiFontFamily` without the i18n lookup: `None` for the two stacks that have a translated name.
pub fn ui_font_label_key(value: &str) -> Option<&'static str> {
    match value {
        SYSTEM_UI_FONT_FAMILY => Some("settings.uiFontSystemDefault"),
        DEFAULT_UI_FONT_FAMILY => Some("settings.uiFontAppDefault"),
        _ => None,
    }
}

/// `fontOptionStyle`: whether an option draws in its own face (a preset, one of the two UI stacks,
/// or the selected value).
pub fn option_draws_own_face(value: &str, selected: &str) -> bool {
    is_preset_font_family(value)
        || value == SYSTEM_UI_FONT_FAMILY
        || value == DEFAULT_UI_FONT_FAMILY
        || value == selected
}

/// WebKit's face for a CSS generic family on macOS (see the module docs).
pub(crate) fn generic_family(name: &str) -> Option<&'static str> {
    Some(match name {
        "monospace" | "ui-monospace" => "Courier",
        "sans-serif" | "ui-sans-serif" => "Helvetica",
        "serif" | "ui-serif" => "Times",
        "system-ui" | "-apple-system" | "blinkmacsystemfont" | "ui-rounded" => ".AppleSystemUIFont",
        "cursive" => "Apple Chancery",
        "fantasy" => "Papyrus",
        _ => return None,
    })
}

/// Splits a CSS `font-family` list into its families: commas outside quotes separate, quotes are
/// removed, `\'` and `\\` inside quotes are unescaped, white space is trimmed.
pub fn parse_font_stack(stack: &str) -> Vec<String> {
    let mut families = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = stack.chars().peekable();
    let mut push = |current: &mut String| {
        let family = crate::connections::js::trim(current).to_string();
        if !family.is_empty() {
            families.push(family);
        }
        current.clear();
    };
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(_), '\\') => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => quote = Some(ch),
            (None, ',') => push(&mut current),
            (None, c) => current.push(c),
        }
    }
    push(&mut current);
    families
}

/// The first family of a CSS list that GPUI can draw: the first installed family; a generic name
/// maps to the WebKit face for it (when installed) and ends the search. `None` when nothing in the
/// list is installed.
pub fn font_stack_to_family(stack: &str, installed: &dyn Fn(&str) -> bool) -> Option<String> {
    for family in parse_font_stack(stack) {
        if let Some(face) = generic_family(&family.to_ascii_lowercase()) {
            // `.AppleSystemUIFont` is a hidden system face: it is not in the listing but resolves.
            return (face.starts_with('.') || installed(face)).then(|| face.to_string());
        }
        if installed(&family) {
            return Some(family);
        }
    }
    None
}

/// [`font_stack_to_family`] over the fonts GPUI's text system knows.
pub fn resolve_stack(stack: &str, cx: &App) -> Option<String> {
    let names: HashSet<String> = cx.text_system().all_font_names().into_iter().collect();
    font_stack_to_family(stack, &|name| names.contains(name))
}

type Listing = Shared<BoxFuture<'static, Arc<Vec<String>>>>;

/// The cached system font listing (`loadSystemFontNames`): loaded on the first open of a font
/// select, once, on `services::runtime()`. A result that arrives after a newer request is still the
/// same list, so nothing needs a generation here.
#[derive(Default)]
pub struct SystemFonts {
    loaded: Option<Arc<Vec<String>>>,
    pending: Option<Listing>,
    loads: usize,
}

impl Global for SystemFonts {}

impl SystemFonts {
    /// The listing, started on first use and shared by every caller until it finishes.
    pub fn get_or_load(cx: &mut App) -> Task<Arc<Vec<String>>> {
        let state = cx.default_global::<SystemFonts>();
        if let Some(list) = &state.loaded {
            return Task::ready(list.clone());
        }
        let listing = match &state.pending {
            Some(pending) => pending.clone(),
            None => {
                let Ok(runtime) = crate::services::runtime() else {
                    return Task::ready(Arc::new(Vec::new()));
                };
                state.loads += 1;
                let job = runtime.spawn_blocking(dbx_core::jdbc::list_system_fonts);
                let listing: Listing = async move { Arc::new(job.await.unwrap_or_default()) }.boxed().shared();
                state.pending = Some(listing.clone());
                listing
            }
        };
        cx.spawn(async move |cx| {
            let list = listing.await;
            cx.update(|cx| {
                let state = cx.default_global::<SystemFonts>();
                state.pending = None;
                state.loaded = Some(list.clone());
            });
            list
        })
    }

    /// The listing when it has loaded.
    pub fn loaded(cx: &App) -> Option<Arc<Vec<String>>> {
        cx.try_global::<SystemFonts>().and_then(|state| state.loaded.clone())
    }

    /// How many listings were started (a test hook for "load once").
    pub fn loads(cx: &App) -> usize {
        cx.try_global::<SystemFonts>().map_or(0, |state| state.loads)
    }
}

/// The family GPUI draws for a stored CSS list (`SharedString`), or `fallback` when none is installed.
pub fn family_or(stack: &str, fallback: &SharedString, cx: &App) -> SharedString {
    resolve_stack(stack, cx).map_or_else(|| fallback.clone(), Into::into)
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use serde_json::Value;

    use super::*;

    fn fixture() -> Value {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-parity.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn strings(value: &Value) -> Vec<String> {
        value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn font_options_match_vue() {
        let fixture = fixture();
        let fonts = &fixture["fontOptions"];
        let constants = &fonts["constants"];
        assert_eq!(constants["DEFAULT_UI_FONT_FAMILY"], DEFAULT_UI_FONT_FAMILY);
        assert_eq!(constants["DEFAULT_DATA_GRID_FONT_FAMILY"], DEFAULT_DATA_GRID_FONT_FAMILY);
        assert_eq!(constants["SYSTEM_UI_FONT_FAMILY"], SYSTEM_UI_FONT_FAMILY);
        let presets: Vec<(String, String)> = constants["FONT_FAMILIES"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["value"].as_str().unwrap().to_string(), f["label"].as_str().unwrap().to_string()))
            .collect();
        let ours: Vec<(String, String)> =
            FONT_FAMILIES.iter().map(|(v, l)| ((*v).to_string(), (*l).to_string())).collect();
        assert_eq!(ours, presets);

        for case in fonts["build"].as_array().unwrap() {
            let system = strings(&case["system"]);
            let selected = strings(&case["selected"]);
            let leading = strings(&case["leading"]);
            let got = build_font_family_options(
                &system,
                &selected.iter().map(String::as_str).collect::<Vec<_>>(),
                &leading.iter().map(String::as_str).collect::<Vec<_>>(),
            );
            assert_eq!(got, strings(&case["options"]), "build {case}");
        }
        for case in fonts["values"].as_array().unwrap() {
            let value = case["value"].as_str().unwrap();
            assert_eq!(display_font_family(value), case["display"].as_str().unwrap(), "display {value:?}");
            assert_eq!(is_preset_font_family(value), case["isPreset"].as_bool().unwrap(), "preset {value:?}");
            assert_eq!(readable_font_family(value), case["readable"].as_str().unwrap(), "readable {value:?}");
            assert_eq!(
                normalize_custom_font_family_input(value),
                case["customInput"].as_str().unwrap(),
                "custom {value:?}"
            );
        }
        for case in fonts["cssFontFamilyForName"].as_array().unwrap() {
            assert_eq!(css_font_family_for_name(case["name"].as_str().unwrap()), case["css"].as_str().unwrap());
        }
    }

    #[test]
    fn option_lists_lead_like_vue() {
        let system = vec!["Menlo".to_string()];
        let ui = ui_font_options("'Custom', monospace", &system);
        assert_eq!(ui[0].value, SYSTEM_UI_FONT_FAMILY);
        assert_eq!(ui[1].value, DEFAULT_UI_FONT_FAMILY);
        assert_eq!(ui.last().unwrap().value, "'Custom', monospace");
        assert!(ui.iter().any(|o| o.value == "'Menlo', monospace" && o.system));
        assert!(!ui.iter().find(|o| o.value == "monospace").unwrap().system);
        let table = table_font_options("", &system);
        assert_eq!(table[0].value, DEFAULT_DATA_GRID_FONT_FAMILY);
        assert_eq!(table[0].label, "Geist Variable Tabular");
        let plain = font_options("", &[]);
        assert_eq!(plain.len(), FONT_FAMILIES.len());
        // `fontOptionStyle`.
        assert!(option_draws_own_face(FONT_FAMILIES[0].0, ""));
        assert!(option_draws_own_face("'X', monospace", "'X', monospace"));
        assert!(!option_draws_own_face("'X', monospace", ""));
        assert_eq!(ui_font_label_key(SYSTEM_UI_FONT_FAMILY), Some("settings.uiFontSystemDefault"));
    }

    #[test]
    fn font_stack_to_family_picks_first_installed() {
        let installed =
            |name: &str| matches!(name, "Menlo" | "Fira Code" | "Courier" | "Helvetica" | ".AppleSystemUIFont");
        // Quotes and commas.
        assert_eq!(font_stack_to_family("'Fira Code', 'Menlo', monospace", &installed).as_deref(), Some("Fira Code"));
        assert_eq!(font_stack_to_family("\"Menlo\"", &installed).as_deref(), Some("Menlo"));
        assert_eq!(font_stack_to_family("  Menlo  ,serif", &installed).as_deref(), Some("Menlo"));
        // An unknown first name falls through to the next installed one.
        assert_eq!(font_stack_to_family("'Nope Sans', 'Menlo', monospace", &installed).as_deref(), Some("Menlo"));
        // A comma inside quotes does not split.
        assert_eq!(font_stack_to_family("'A, B', Menlo", &installed).as_deref(), Some("Menlo"));
        assert_eq!(parse_font_stack(r#"'O\'Brien Sans', "X, Y", Z"#), ["O'Brien Sans", "X, Y", "Z"]);
        // Generics map to the WebKit faces and end the search.
        assert_eq!(font_stack_to_family("'Nope', monospace", &installed).as_deref(), Some("Courier"));
        assert_eq!(font_stack_to_family("sans-serif", &installed).as_deref(), Some("Helvetica"));
        assert_eq!(font_stack_to_family("system-ui, sans-serif", &installed).as_deref(), Some(".AppleSystemUIFont"));
        assert_eq!(font_stack_to_family("monospace, 'Menlo'", &installed).as_deref(), Some("Courier"));
        // Nothing installed, or an empty list.
        assert_eq!(font_stack_to_family("'Nope', 'Nada'", &installed), None);
        assert_eq!(font_stack_to_family("", &installed), None);
        assert_eq!(font_stack_to_family("serif", &installed), None);
        let none = |_: &str| false;
        assert_eq!(font_stack_to_family("monospace", &none), None);
        // The hidden system UI face needs no listing entry.
        assert_eq!(font_stack_to_family("system-ui", &none).as_deref(), Some(".AppleSystemUIFont"));
    }

    #[gpui_kit::test]
    fn system_fonts_load_once(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let first = cx.update(SystemFonts::get_or_load);
        let second = cx.update(SystemFonts::get_or_load);
        assert_eq!(cx.update(|cx| SystemFonts::loads(cx)), 1, "two requests share one listing");
        let a = cx.foreground_executor().block_test(first);
        let b = cx.foreground_executor().block_test(second);
        assert_eq!(a, b);
        assert!(cx.update(|cx| SystemFonts::loaded(cx)).is_some());
        let third = cx.update(SystemFonts::get_or_load);
        let c = cx.foreground_executor().block_test(third);
        assert_eq!(a, c);
        assert_eq!(cx.update(|cx| SystemFonts::loads(cx)), 1, "a loaded listing is not read again");
    }
}
