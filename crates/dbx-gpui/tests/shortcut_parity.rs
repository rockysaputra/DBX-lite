//! Replays `tests/fixtures/shortcut-parity.json` (recorded by `scripts/gpui/shortcut-parity.mjs`
//! from the Vue helpers) against `dbx_gpui::shortcuts`.

use dbx_gpui::settings::editor::{needs_tab_navigation_shortcut_migration, normalize_shortcuts, Platform};
use dbx_gpui::shortcuts::display::{format_shortcut, shortcut_display_keys};
use dbx_gpui::shortcuts::keys::{
    event_to_modifier_only_shortcut_for, is_browser_reload, is_reset_zoom, is_zoom_in, is_zoom_out,
};
use dbx_gpui::shortcuts::sql_shortcuts::{
    enabled_sql_shortcuts, has_sql_shortcut_conflicts, normalize_sql_shortcuts, resolve_template, SqlShortcut,
    SQL_SHORTCUT_TABLE_TOKEN,
};
use dbx_gpui::shortcuts::{
    canonical_shortcut_key, code_mirror_key, conflicting_ids, definitions, event_to_shortcut, find_conflict,
    format_display, matches_modifier_only_shortcut, matches_shortcut, normalize_modifier_only, sql_shortcut_conflicts,
    KeyEventLike, ShortcutScope,
};
use serde_json::{Map, Value};

const FIXTURE: &str = include_str!("fixtures/shortcut-parity.json");
const DEFAULTS: &str = include_str!("../settings-defaults.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn platform(value: &Value) -> Platform {
    match value.as_str() {
        Some("MacIntel") => Platform::Mac,
        Some("Win32") => Platform::Other,
        other => panic!("unknown platform {other:?}"),
    }
}

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn event(value: &Value) -> KeyEventLike<'_> {
    let flag = |k: &str| value.get(k).and_then(Value::as_bool).unwrap_or(false);
    KeyEventLike {
        key: s(&value["key"]),
        code: value.get("code").and_then(Value::as_str).unwrap_or(""),
        meta: flag("metaKey"),
        ctrl: flag("ctrlKey"),
        alt: flag("altKey"),
        shift: flag("shiftKey"),
        composing: flag("isComposing"),
    }
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn scope(value: &str) -> ShortcutScope {
    match value {
        "global" => ShortcutScope::Global,
        "editor" => ShortcutScope::Editor,
        "grid" => ShortcutScope::Grid,
        "search" => ShortcutScope::Search,
        "sidebar" => ShortcutScope::Sidebar,
        other => panic!("unknown scope {other}"),
    }
}

/// `normalize(overrides, platform)` as the fixture builds every map.
fn normalized(overrides: &Value, platform: Platform) -> Map<String, Value> {
    normalize_shortcuts(Some(overrides), platform)
}

#[test]
fn definitions_match_settings_defaults() {
    let f = fixture();
    let recorded = f["definitions"].as_array().unwrap();
    let defs = definitions();
    assert_eq!(defs.len(), 78);
    assert_eq!(recorded.len(), defs.len());
    for (def, rec) in defs.iter().zip(recorded) {
        assert_eq!(def.id, s(&rec["id"]));
        assert_eq!(def.label_key, s(&rec["labelKey"]), "{}", def.id);
        assert_eq!(def.scope, scope(s(&rec["scope"])), "{}", def.id);
        assert_eq!(def.default_shortcut, s(&rec["defaultShortcut"]), "{}", def.id);
        assert_eq!(def.default_mac, s(&rec["mac"]), "{}", def.id);
        assert_eq!(def.default_other, s(&rec["other"]), "{}", def.id);
        assert_eq!(def.modifier_only, rec["inputKind"].as_str() == Some("modifier-only"), "{}", def.id);
    }
    let snapshot: Value = serde_json::from_str(DEFAULTS).unwrap();
    let exported = snapshot["shortcutDefinitions"].as_array().unwrap();
    let exported_ids: Vec<&str> = exported.iter().map(|d| s(&d["id"])).collect();
    let ids: Vec<&str> = defs.iter().map(|d| d.id).collect();
    assert_eq!(ids, exported_ids);
    for (def, exp) in defs.iter().zip(exported) {
        assert_eq!(def.scope.as_str(), s(&exp["scope"]), "{}", def.id);
        assert_eq!(def.default_mac, s(&exp["mac"]), "{}", def.id);
        assert_eq!(def.default_other, s(&exp["other"]), "{}", def.id);
    }
    for (name, platform) in [("MacIntel", Platform::Mac), ("Win32", Platform::Other)] {
        let expected = object(&f["platformDefaults"][name]);
        assert_eq!(normalize_shortcuts(None, platform), expected, "{name}");
        for def in defs {
            assert_eq!(def.platform_default(platform), s(&expected[def.id]), "{} {name}", def.id);
        }
    }
}

#[test]
fn normalize_matches_vue() {
    let f = fixture();
    for case in f["normalize"].as_array().unwrap() {
        let platform = platform(&case["platform"]);
        let name = s(&case["name"]);
        let mut expected = object(&f["platformDefaults"][s(&case["platform"])]);
        for (k, v) in object(&case["changed"]) {
            expected.insert(k, v);
        }
        let input = if case["input"].is_null() { None } else { Some(&case["input"]) };
        assert_eq!(normalize_shortcuts(input, platform), expected, "normalize {name}");
        assert_eq!(
            needs_tab_navigation_shortcut_migration(input),
            case["needsTabHistoryMigration"].as_bool().unwrap(),
            "migration {name}"
        );
    }
    for case in f["normalizeModifierOnly"].as_array().unwrap() {
        let fallback = case["fallback"].as_str().unwrap_or("");
        assert_eq!(normalize_modifier_only(s(&case["shortcut"]), fallback), s(&case["result"]), "{case}");
    }
}

#[test]
fn conflicts_match_vue() {
    let f = fixture();
    for case in f["conflicts"].as_array().unwrap() {
        let platform = platform(&case["platform"]);
        let all = normalized(&case["overrides"], platform);
        let expected = object(&case["conflicts"]);
        let mut ids: Vec<&str> = conflicting_ids(&all, platform);
        ids.sort_unstable();
        let mut expected_ids: Vec<&str> = expected.keys().map(String::as_str).collect();
        expected_ids.sort_unstable();
        assert_eq!(ids, expected_ids, "{}", s(&case["name"]));
        for (id, other) in &expected {
            let own = s(&all[id.as_str()]).to_string();
            assert_eq!(find_conflict(id, &own, &all, platform), other.as_str(), "{} {id}", s(&case["name"]));
        }
    }
    for case in f["conflictProbes"].as_array().unwrap() {
        let platform = platform(&case["platform"]);
        let all = normalize_shortcuts(None, platform);
        let got = find_conflict(s(&case["id"]), s(&case["shortcut"]), &all, platform);
        assert_eq!(got, case["conflict"].as_str(), "{case}");
    }
}

#[test]
fn display_matches_vue() {
    let f = fixture();
    for case in f["display"].as_array().unwrap() {
        let platform = platform(&case["platform"]);
        let shortcut = s(&case["shortcut"]);
        assert_eq!(format_display(shortcut, platform), s(&case["display"]), "{case}");
        assert_eq!(format_shortcut(shortcut, platform), s(&case["formatShortcut"]), "{case}");
        let keys: Vec<String> = case["keys"].as_array().unwrap().iter().map(|k| s(k).to_string()).collect();
        assert_eq!(shortcut_display_keys(shortcut, platform), keys, "{case}");
    }
    for case in f["canonicalShortcutKey"].as_array().unwrap() {
        assert_eq!(canonical_shortcut_key(s(&case["shortcut"])), s(&case["canonical"]), "{case}");
    }
    for case in f["codeMirrorKey"].as_array().unwrap() {
        assert_eq!(code_mirror_key(s(&case["shortcut"])), s(&case["codeMirrorKey"]), "{case}");
    }
}

#[test]
fn event_to_shortcut_matches_vue() {
    let f = fixture();
    let events = f["eventToShortcut"].as_array().unwrap();
    assert!(events.len() >= 80);
    for case in events {
        let platform = platform(&case["platform"]);
        assert_eq!(event_to_shortcut(&event(&case["event"]), platform).as_deref(), case["shortcut"].as_str(), "{case}");
    }
    for case in f["modifierOnly"].as_array().unwrap() {
        let platform = platform(&case["platform"]);
        let e = event(&case["event"]);
        if let Some(shortcut) = case.get("modifierOnlyShortcut") {
            assert_eq!(matches_modifier_only_shortcut(&e, s(shortcut)), case["matches"].as_bool().unwrap(), "{case}");
        } else {
            assert_eq!(
                event_to_modifier_only_shortcut_for(&e, platform).as_deref(),
                case["shortcut"].as_str(),
                "{case}"
            );
        }
    }
    for case in f["matches"].as_array().unwrap() {
        let platform = platform(&case["platform"]);
        assert_eq!(
            matches_shortcut(&event(&case["event"]), s(&case["shortcut"]), platform),
            case["matches"].as_bool().unwrap(),
            "{case}"
        );
    }
    for case in f["zoom"].as_array().unwrap() {
        let platform = platform(&case["platform"]);
        let e = event(&case["event"]);
        let shortcuts = case.get("shortcuts");
        assert_eq!(is_zoom_in(&e, shortcuts, platform), case["zoomIn"].as_bool().unwrap(), "{case}");
        assert_eq!(is_zoom_out(&e, shortcuts, platform), case["zoomOut"].as_bool().unwrap(), "{case}");
        assert_eq!(is_reset_zoom(&e, shortcuts, platform), case["reset"].as_bool().unwrap(), "{case}");
    }
    for case in f["browserReload"].as_array().unwrap() {
        assert_eq!(is_browser_reload(&event(&case["event"])), case["reload"].as_bool().unwrap(), "{case}");
    }
}

fn sql_list(value: &Value) -> Vec<SqlShortcut> {
    value.as_array().unwrap().iter().filter_map(SqlShortcut::from_value).collect()
}

#[test]
fn sql_shortcut_conflicts_match_vue() {
    let f = fixture();
    assert_eq!(s(&f["sqlShortcutTableToken"]), SQL_SHORTCUT_TABLE_TOKEN);
    for case in f["sqlShortcutConflicts"].as_array().unwrap() {
        let platform = platform(&case["platform"]);
        let fixed = normalized(&case["fixedOverrides"], platform);
        let list = sql_list(&case["actions"]);
        let expected: Vec<String> = case["conflicts"].as_array().unwrap().iter().map(|v| s(v).to_string()).collect();
        assert_eq!(sql_shortcut_conflicts(&list, &fixed, platform), expected, "{}", s(&case["name"]));
        assert_eq!(has_sql_shortcut_conflicts(&list, &fixed, platform), case["hasConflicts"].as_bool().unwrap());
    }
    for case in f["sqlShortcutTemplates"].as_array().unwrap() {
        assert_eq!(resolve_template(s(&case["template"]), s(&case["table"])), s(&case["sql"]), "{case}");
    }
    for case in f["enabledSqlShortcutActions"].as_array().unwrap() {
        let ids: Vec<String> = enabled_sql_shortcuts(&sql_list(&case["actions"])).into_iter().map(|a| a.id).collect();
        let expected: Vec<String> =
            case["enabled"].as_array().unwrap().iter().map(|a| s(&a["id"]).to_string()).collect();
        assert_eq!(ids, expected);
    }
    for case in f["sqlShortcutNormalize"].as_array().unwrap() {
        let input = if case["input"].is_null() { None } else { Some(&case["input"]) };
        let got: Vec<Value> = normalize_sql_shortcuts(input).iter().map(SqlShortcut::to_value).collect();
        assert_eq!(Value::Array(got), case["output"], "{case}");
    }
}
