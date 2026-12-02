//! Replays `tests/fixtures/editor-themes.json` (recorded by `scripts/gpui/editor-themes.mjs` from
//! the real CodeMirror theme extensions) against `dbx_gpui::editor::themes`.

use dbx_gpui::editor::themes::{
    base_theme_fallback, editor_theme, editor_theme_appearance_for, editor_theme_tokens, parse_css_color,
    resolve_editor_theme, sql_variable_syntax_database_types, Appearance, CustomThemeColors, EditorChrome,
    EditorThemeId, BUILTIN_THEMES, CHROME_KEYS, TOKEN_HIGHLIGHTS,
};
use dbx_gpui::settings::editor::EDITOR_THEME_VALUES;
use gpui_kit::{Hsla, Rgba};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/editor-themes.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn appearance(value: &str) -> Appearance {
    Appearance::from_dark(value == "dark")
}

fn parse_id(value: &str) -> EditorThemeId {
    EditorThemeId::parse(value, "default").unwrap_or_else(|| panic!("unknown theme {value}"))
}

fn chrome_field(chrome: &EditorChrome, key: &str) -> Hsla {
    match key {
        "background" => chrome.background,
        "foreground" => chrome.foreground,
        "caret" => chrome.caret,
        "selection" => chrome.selection,
        "activeLine" => chrome.active_line,
        "gutterBackground" => chrome.gutter_background,
        "gutterForeground" => chrome.gutter_foreground,
        "selectionMatch" => chrome.selection_match,
        "searchMatch" => chrome.search_match,
        _ => unreachable!("{key}"),
    }
}

fn same(a: Hsla, b: Rgba) -> bool {
    let a = a.to_rgb();
    let close = |x: f32, y: f32| (x - y).abs() < 0.01;
    close(a.r, b.r) && close(a.g, b.g) && close(a.b, b.b) && close(a.a, b.a)
}

/// The recorded chrome colour (or CodeMirror's base theme where the theme sets none).
fn expected_chrome(recorded: &Value, key: &str, dark: bool) -> Rgba {
    let css = recorded[key].as_str().unwrap_or_else(|| base_theme_fallback(key, dark));
    parse_css_color(css).unwrap_or_else(|| panic!("{key}: cannot parse {css:?}"))
}

fn check_theme(
    name: &str,
    recorded: &Value,
    tokens: &[(String, Option<dbx_gpui::editor::themes::TokenStyle>)],
    chrome: &EditorChrome,
    dark: bool,
) {
    for key in CHROME_KEYS {
        let expected = expected_chrome(&recorded["chrome"], key, dark);
        assert!(
            same(chrome_field(chrome, key), expected),
            "{name} chrome {key}: {:?} != {expected:?}",
            chrome_field(chrome, key)
        );
    }
    let recorded_tags: Vec<&str> = recorded["tokens"].as_object().unwrap().keys().map(String::as_str).collect();
    let our_tags: Vec<&str> = tokens.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(our_tags, recorded_tags, "{name}: tag list");
    for (tag, style) in tokens {
        let want = &recorded["tokens"][tag.as_str()];
        match style {
            None => assert!(want.is_null(), "{name} {tag}: expected {want}"),
            Some(style) => {
                assert_eq!(style.color.as_deref(), want["color"].as_str(), "{name} {tag} colour");
                assert_eq!(style.italic, want["fontStyle"] == "italic", "{name} {tag} italic");
                assert_eq!(style.bold, want["fontWeight"] == "bold", "{name} {tag} bold");
            }
        }
    }
}

/// Every theme x every recorded tag and chrome colour, and the highlight theme built from them.
#[test]
fn editor_themes_match_vue() {
    let fixture = fixture();
    let themes = fixture["themes"].as_object().unwrap();
    assert_eq!(themes.len(), 18);
    for (value, recorded) in themes {
        let id = parse_id(value);
        let dark = recorded["dark"].as_bool().unwrap();
        // A concrete theme ignores the app appearance.
        for app in [Appearance::Light, Appearance::Dark] {
            let (tokens, chrome) = editor_theme_tokens(&id, None, app);
            check_theme(value, recorded, &tokens, &chrome, dark);
        }
        // Every recorded colour parses, and lands on its gpui-component highlight name.
        let (highlight, _) = editor_theme(&id, None, Appearance::Dark);
        for (tag, name) in TOKEN_HIGHLIGHTS {
            let Some(css) = recorded["tokens"][tag]["color"].as_str() else { continue };
            let want = parse_css_color(css).unwrap_or_else(|| panic!("{value} {tag}: cannot parse {css}"));
            let got =
                highlight.style(name).and_then(|s| s.color).unwrap_or_else(|| panic!("{value}: no {name} colour"));
            assert!(same(got, want), "{value} {tag} -> {name}");
        }
    }
    for case in fixture["custom"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let colors = case["colors"].as_object().map(|m| CustomThemeColors(m.clone()));
        let app = appearance(case["appearance"].as_str().unwrap());
        let (tokens, chrome) = editor_theme_tokens(&EditorThemeId::Custom("x".into()), colors.as_ref(), app);
        check_theme(name, case, &tokens, &chrome, app.is_dark());
    }
}

/// `resolveEditorTheme` for every theme x palette x appearance.
#[test]
fn follow_app_theme_resolves_like_vue() {
    let fixture = fixture();
    let cases = fixture["resolve"].as_array().unwrap();
    assert_eq!(cases.len(), 20 * 14 * 2);
    for case in cases {
        let theme = parse_id(case["theme"].as_str().unwrap());
        let resolved = resolve_editor_theme(
            &theme,
            appearance(case["appearance"].as_str().unwrap()),
            case["palette"].as_str().unwrap(),
        );
        assert_eq!(resolved.value(), case["resolved"].as_str().unwrap(), "{case}");
        assert_ne!(resolved, EditorThemeId::App);
    }
    for case in fixture["appearanceFor"].as_array().unwrap() {
        let result = editor_theme_appearance_for(
            appearance(case["appearance"].as_str().unwrap()),
            case["palette"].as_str().unwrap(),
            case["background"].as_str(),
        );
        assert_eq!(result.as_str(), case["result"].as_str().unwrap(), "{case}");
    }
}

/// `EDITOR_THEMES` (values, labels, dark flags) and the settings lists.
#[test]
fn editor_theme_list_matches_vue() {
    let fixture = fixture();
    let entries = fixture["editorThemes"].as_array().unwrap();
    let values: Vec<&str> = entries.iter().map(|e| e["value"].as_str().unwrap()).collect();
    assert_eq!(values, EDITOR_THEME_VALUES);
    let builtin: Vec<&str> = BUILTIN_THEMES.iter().map(EditorThemeId::value).collect();
    assert_eq!(builtin, values[..19]);
    for (theme, entry) in BUILTIN_THEMES.iter().zip(entries) {
        assert_eq!(theme.label(), entry["label"].as_str().unwrap());
        assert_eq!(theme.is_dark(), entry["dark"].as_bool().unwrap());
    }
    // The settings select lists every connectable type, in manifest order.
    let core: Vec<&str> = dbx_core::models::connection::DatabaseType::ALL.iter().map(|t| t.as_str()).collect();
    assert_eq!(sql_variable_syntax_database_types(), core);
    let keys: Vec<&str> =
        fixture["sqlVariableSyntaxKeys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap()).collect();
    assert_eq!(keys, dbx_gpui::settings::editor::SQL_VARIABLE_SYNTAX_KEYS);
    for key in keys {
        assert_eq!(
            dbx_gpui::settings::editor::sql_variable_syntax_token(key),
            fixture["sqlVariableSyntaxTokens"][key].as_str().unwrap()
        );
    }
    assert_eq!(
        CustomThemeColors::defaults().0,
        *dbx_gpui::settings::editor::editor_defaults()["customThemeColors"].as_object().unwrap()
    );
}
