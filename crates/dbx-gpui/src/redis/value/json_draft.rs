//! The JSON draft rules of the viewer (P5.3 Task 3), pure: how a JSON editor's text maps to and from the stored
//! source. `decoded` is `redisJsonDecoded` (Vue reads it from a ref; here it is an argument, so the panes and
//! the fixture replay share one implementation).
//!
//! Vue: `RedisValueViewer.vue:1250-1322` (`formatJsonText`, `jsonDraftForEditor`, `jsonDraftBaseline`,
//! `jsonDraftPairForEditor`, `convertJsonDraftAcrossMode`, `jsonDraftForSave`) and
//! `lib/redis/redisValuePresentation.ts:268` (`normalizeRedisJsonDraft`).

use crate::widgets::json_editor::source::{decode_json_unicode_escapes, format_json_source, map_display_to_raw};

/// `formatJsonText`: the source-preserving pretty text (duplicate members and number text stay), then the
/// display-only unicode decode when `decode_unicode`. `None` for text that is not JSON.
pub fn format_json_text(raw: &str, decode_unicode: bool) -> Option<String> {
    let formatted = format_json_source(raw, Some(2)).ok()?;
    Some(if decode_unicode { decode_json_unicode_escapes(&formatted) } else { formatted })
}

/// `jsonDraftForEditor`.
pub fn json_draft_for_editor(raw: &str, decode_unicode: bool) -> String {
    format_json_text(raw, decode_unicode).unwrap_or_else(|| raw.to_owned())
}

/// `jsonDraftBaseline`: the display baseline of an already formatted text.
pub fn json_draft_baseline(formatted: &str, decoded: bool) -> String {
    if decoded {
        decode_json_unicode_escapes(formatted)
    } else {
        formatted.to_owned()
    }
}

/// `jsonDraftPairForEditor`: `(raw_baseline, display_baseline)`. The raw baseline is what saves write back to
/// Redis, kept apart so a decoded-mode save maps the draft onto it and never rewrites an untouched escape.
pub fn json_draft_pair(raw: &str, decoded: bool) -> (String, String) {
    let raw_baseline = format_json_text(raw, false).unwrap_or_else(|| raw.to_owned());
    let display = json_draft_baseline(&raw_baseline, decoded);
    (raw_baseline, display)
}

/// `convertJsonDraftAcrossMode`: a draft from the previous display mode into the new one.
pub fn convert_json_draft_across_mode(draft: &str, raw_baseline: &str, decoded: bool) -> String {
    if decoded {
        decode_json_unicode_escapes(draft)
    } else {
        map_display_to_raw(raw_baseline, draft)
    }
}

/// `jsonDraftForSave`: the raw text a Save writes for a JSON editor draft.
pub fn json_draft_for_save(raw_baseline: &str, display: &str, decoded: bool) -> String {
    if decoded {
        map_display_to_raw(raw_baseline, display)
    } else {
        display.to_owned()
    }
}

/// `normalizeRedisJsonDraft`: the compact text Redis should store, or `None` for invalid JSON. Source-preserving,
/// so high-precision numbers and duplicate members survive.
pub fn normalize_json_draft(text: &str) -> Option<String> {
    format_json_source(text, None).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/redis-value-parity.json");

    fn normalized(record: &Value) -> Option<&str> {
        record["ok"].as_bool().unwrap().then(|| record["compactText"].as_str().unwrap())
    }

    #[test]
    fn json_draft_cases_replay_fixture() {
        let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture is JSON");
        let cases = fixture["jsonDraft"].as_array().expect("jsonDraft cases");
        assert!(cases.len() >= 80);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let decoded = case["decoded"].as_bool().unwrap();
            let raw = case["raw"].as_str().unwrap();
            let label = format!("{name} (decoded={decoded})");
            assert_eq!(format_json_text(raw, decoded).as_deref(), case["formatText"].as_str(), "{label}: formatText");
            assert_eq!(json_draft_for_editor(raw, decoded), case["forEditor"].as_str().unwrap(), "{label}: forEditor");
            let (raw_baseline, display) = json_draft_pair(raw, decoded);
            assert_eq!(raw_baseline, case["pair"]["rawBaseline"].as_str().unwrap(), "{label}: rawBaseline");
            assert_eq!(display, case["pair"]["displayBaseline"].as_str().unwrap(), "{label}: displayBaseline");
            assert_eq!(normalize_json_draft(raw).as_deref(), normalized(&case["normalize"]), "{label}: normalize");
            assert_eq!(
                json_draft_baseline(&raw_baseline, decoded),
                case["baseline"].as_str().unwrap(),
                "{label}: baseline"
            );
            for draft in case["drafts"].as_array().unwrap() {
                let text = draft["draft"].as_str().unwrap();
                let for_save = json_draft_for_save(&raw_baseline, text, decoded);
                assert_eq!(for_save, draft["forSave"].as_str().unwrap(), "{label}: forSave of {text:?}");
                assert_eq!(
                    convert_json_draft_across_mode(text, &raw_baseline, decoded),
                    draft["convert"].as_str().unwrap(),
                    "{label}: convert of {text:?}"
                );
                assert_eq!(
                    normalize_json_draft(&for_save).as_deref(),
                    normalized(&draft["normalizedDraft"]),
                    "{label}: normalized save of {text:?}"
                );
            }
        }
    }

    #[test]
    fn decoded_save_keeps_untouched_escapes() {
        // The stored text spells the accent as a backslash-u escape; the decoded view shows the character.
        let escaped = format!("caf{}u00e9", '\\');
        let raw = format!(r#"{{"a":"{escaped}","b":1}}"#);
        let (raw_baseline, display) = json_draft_pair(&raw, true);
        assert!(raw_baseline.contains(&escaped), "the raw baseline keeps the escape: {raw_baseline}");
        assert!(display.contains("caf\u{e9}") && !display.contains(&escaped), "the display is decoded: {display}");
        let edited = display.replace("\"b\": 1", "\"b\": 2");
        let saved = json_draft_for_save(&raw_baseline, &edited, true);
        assert_eq!(normalize_json_draft(&saved).as_deref(), Some(format!(r#"{{"a":"{escaped}","b":2}}"#).as_str()));
        // A baseline that decoded the text for the save (the broken mapping) would write the character.
        assert_ne!(normalize_json_draft(&edited).as_deref(), Some(format!(r#"{{"a":"{escaped}","b":2}}"#).as_str()));
    }
}
