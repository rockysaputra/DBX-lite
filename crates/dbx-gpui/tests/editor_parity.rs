//! Replays the CodeMirror behavior recorded by `scripts/gpui/editor-parity.mjs` on `SqlEditor`.

use std::{cell::RefCell, rc::Rc};

use dbx_gpui::editor::{self, fold::sql_block_fold_ranges, EditorBehavior, SqlEditor};
use dbx_gpui::settings::editor::EditorSettingsView;
use gpui_kit::{prelude::*, Entity, Focusable, TestAppContext, VisualTestContext};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/editor-parity.json");

/// Recorded cases GPUI cannot match yet, each explained in `docs/gpui/parity-gaps.md`
/// ("Editor"). They must still differ, so a fix has to remove them from this list.
const KNOWN_GAPS: &[&str] = &[];

fn cases() -> Vec<Value> {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture is JSON");
    fixture["cases"].as_array().expect("cases").clone()
}

fn behavior_for(case: &Value) -> EditorBehavior {
    let mut behavior = EditorBehavior::defaults();
    if let Some(auto_close) = case["settings"]["autoCloseBrackets"].as_bool() {
        behavior.auto_close_brackets = auto_close;
    }
    behavior
}

/// Window rooted in `gpui_kit::component::Root`, as the app does (Input requires it).
fn open(cx: &mut TestAppContext, behavior: EditorBehavior) -> (Entity<SqlEditor>, VisualTestContext) {
    // Once per app, as the app does: a second `component::init` re-adds gpui-base's `Input` keys
    // after the registry's (its `shift-enter` would then beat `insertLineBelow`).
    struct Initialized;
    impl gpui_kit::Global for Initialized {}
    cx.update(|cx| {
        if !cx.has_global::<Initialized>() {
            gpui_kit::component::init(cx);
            editor::init(cx);
            cx.set_global(Initialized);
        }
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| SqlEditor::with_behavior(&behavior, window, cx));
        *out.borrow_mut() = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor view");
    (editor, VisualTestContext::from_window(window.into(), cx))
}

fn load(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext, doc: &str, cursor: usize) {
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_text(doc, window, cx);
            editor.select(cursor..cursor, cx);
        });
        window.focus(&editor.focus_handle(cx), cx);
    });
    cx.run_until_parked();
}

fn run_op(cx: &mut VisualTestContext, op: &str) {
    match op {
        "enter" => cx.simulate_keystrokes("enter"),
        "shiftEnter" => cx.simulate_keystrokes("shift-enter"),
        // A keystroke, so QueryEditor's `'` key binding (`handleSqlSingleQuote`) is exercised.
        "type:'" => cx.simulate_keystrokes("'"),
        typed if typed.starts_with("type:") => cx.simulate_input(&typed["type:".len()..]),
        other => panic!("unknown op {other}"),
    }
    cx.run_until_parked();
}

fn state(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> (String, usize) {
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        (editor.text(cx), editor.cursor(cx))
    })
}

#[gpui_kit::test]
fn replays_codemirror_edit_cases(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    let mut replayed = 0;
    for case in cases().iter().filter(|c| c["op"] != "foldRanges") {
        let name = case["name"].as_str().unwrap_or_default();
        let (editor, mut vcx) = open(cx, behavior_for(case));
        let cx = &mut vcx;
        load(&editor, cx, case["doc"].as_str().unwrap(), case["cursor"].as_u64().unwrap() as usize);
        for step in case["before"].as_array().into_iter().flatten() {
            run_op(cx, step.as_str().unwrap());
        }
        if let Some(start) = case.get("start") {
            let got = state(&editor, cx);
            let want = (start["doc"].as_str().unwrap().to_string(), start["cursor"].as_u64().unwrap() as usize);
            if got != want {
                failures.push(format!("{name}: setup gave {got:?}, CodeMirror {want:?}"));
                continue;
            }
        }
        run_op(cx, case["op"].as_str().unwrap());
        let got = state(&editor, cx);
        let want =
            (case["expectedDoc"].as_str().unwrap().to_string(), case["expectedCursor"].as_u64().unwrap() as usize);
        match (got == want, KNOWN_GAPS.contains(&name)) {
            (false, false) => failures.push(format!("{name}: got {got:?}, CodeMirror {want:?}")),
            (true, true) => failures.push(format!("{name}: now matches CodeMirror; remove it from KNOWN_GAPS")),
            _ => {}
        }
        replayed += 1;
    }
    assert!(replayed > 0, "no edit cases in the fixture");
    assert!(failures.is_empty(), "{} of the cases differ:\n{}", failures.len(), failures.join("\n"));
}

#[test]
fn fold_ranges_match_codemirror() {
    let mut checked = 0;
    for case in cases().iter().filter(|c| c["op"] == "foldRanges") {
        let want: Vec<(u32, u32)> = case["foldRanges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r[0].as_u64().unwrap() as u32, r[1].as_u64().unwrap() as u32))
            .collect();
        assert_eq!(sql_block_fold_ranges(case["doc"].as_str().unwrap()), want, "{}", case["name"]);
        checked += 1;
    }
    assert!(checked >= 5, "expected fold cases for every seed document");
}

#[gpui_kit::test]
fn auto_close_follows_setting(cx: &mut TestAppContext) {
    for (auto_close, want) in [(true, "count()"), (false, "count(")] {
        let behavior = EditorBehavior { auto_close_brackets: auto_close, ..EditorBehavior::defaults() };
        let (editor, mut vcx) = open(cx, behavior);
        let cx = &mut vcx;
        load(&editor, cx, "count", 5);
        run_op(cx, "type:(");
        assert_eq!(state(&editor, cx), (want.to_string(), 6), "autoCloseBrackets = {auto_close}");
    }
}

#[test]
fn no_indent_guides() {
    // QueryEditor.vue mounts no indent-guide extension, whatever the settings.
    for stored in [
        serde_json::json!({}),
        serde_json::json!({ "autoCloseBrackets": false, "showLineNumbers": false, "wordWrap": true }),
    ] {
        let view = EditorSettingsView::from_stored(Some(&stored), dbx_gpui::settings::editor::Platform::Other);
        let options = EditorBehavior::from_settings(&view).state_options();
        assert!(!options.indent_guides);
        assert!(options.folding);
    }
}

#[test]
fn behavior_follows_editor_settings() {
    let defaults = EditorBehavior::defaults();
    assert_eq!(defaults, EditorBehavior { auto_close_brackets: true, show_line_numbers: true, word_wrap: false });
    let stored = serde_json::json!({ "autoCloseBrackets": false, "showLineNumbers": false, "wordWrap": true });
    let view = EditorSettingsView::from_stored(Some(&stored), dbx_gpui::settings::editor::Platform::Other);
    let behavior = EditorBehavior::from_settings(&view);
    assert_eq!(behavior, EditorBehavior { auto_close_brackets: false, show_line_numbers: false, word_wrap: true });
    let options = behavior.state_options();
    assert_eq!((options.auto_close, options.line_number, options.soft_wrap), (false, false, true));
}

// ---------------------------------------------------------------- Task 9a: editing commands

mod commands_replay {
    use std::ops::Range;

    use dbx_gpui::editor::behavior::newline_insertion_for;
    use dbx_gpui::editor::commands::case::{
        convert_selection_case, convert_selection_naming_style, convert_to_next_naming_style, CaseMode,
    };
    use dbx_gpui::editor::commands::comments::{
        line_comment_token, supports_block_comments, supports_in_list_paste, toggle_block_comment, toggle_line_comment,
    };
    use dbx_gpui::editor::commands::delimited_list::{build_delimited_list, preview, DelimitedListSettings};
    use dbx_gpui::editor::commands::extend_selection::{extend_selection, ExtendOptions};
    use dbx_gpui::editor::commands::in_list_paste::{
        build_in_condition, insert_text_for_condition, needs_list_only, paste_in_condition, paste_source, KeywordCase,
        PasteOutcome,
    };
    use dbx_gpui::editor::commands::lines::{
        copy_line, delete_empty_lines, delete_line, indent_less, indent_more, insert_line_below, join_lines, move_line,
    };
    use dbx_gpui::editor::commands::occurrences::{add_next_selection_occurrence, select_all_selection_occurrences};
    use dbx_gpui::editor::commands::search_query::{
        append_search_match_selection, compute_replacement_for_match, count_matches, find_matches, find_search_match,
        is_add_selection_modifier, replace_all, replace_all_scoped, Direction, SearchQuery, REGEX_MAX_MATCH_COUNT,
    };
    use dbx_gpui::editor::commands::{normalize_line_breaks, CommandResult, Lines, Selection};
    use gpui_kit::component::Rope;

    use super::*;

    fn fixture() -> &'static Value {
        static FIXTURE_JSON: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        FIXTURE_JSON.get_or_init(|| serde_json::from_str(FIXTURE).expect("fixture is JSON"))
    }

    fn items(key: &str) -> &'static Vec<Value> {
        fixture()[key].as_array().unwrap_or_else(|| panic!("fixture key {key}"))
    }

    fn selection_of(value: &Value) -> Selection {
        let ranges = value["ranges"]
            .as_array()
            .expect("ranges")
            .iter()
            .map(|r| {
                dbx_gpui::editor::commands::Sel::new(r[0].as_u64().unwrap() as usize, r[1].as_u64().unwrap() as usize)
            })
            .collect();
        Selection::create(ranges, value["main"].as_u64().unwrap_or(0) as usize)
    }

    fn show(selection: &Selection) -> String {
        format!("{:?} main {}", selection.pairs(), selection.main)
    }

    fn db_of(value: &Value) -> Option<&str> {
        value.as_str()
    }

    /// The document and selection after a command, or the input when it was not handled.
    fn outcome(doc: &str, start: &Selection, result: Option<CommandResult>) -> (bool, String, Selection) {
        match result {
            Some(r) => (true, r.apply(doc), r.selection),
            None => (false, doc.to_string(), start.clone()),
        }
    }

    fn check(name: &str, case: &Value, doc: &str, start: &Selection, result: Option<CommandResult>) -> Option<String> {
        let (handled, got_doc, got_selection) = outcome(doc, start, result);
        let want_selection = selection_of(&case["expectedSelection"]);
        let want_doc = case["expectedDoc"].as_str().unwrap();
        let want_handled = case["handled"].as_bool().unwrap();
        (handled != want_handled || got_doc != want_doc || got_selection != want_selection).then(|| {
            format!(
                "{name}: got handled={handled} {got_doc:?} {}; CodeMirror handled={want_handled} {want_doc:?} {}",
                show(&got_selection),
                show(&want_selection)
            )
        })
    }

    fn assert_no_failures(replayed: usize, minimum: usize, failures: Vec<String>) {
        assert!(replayed >= minimum, "replayed {replayed} cases, expected at least {minimum}");
        assert!(failures.is_empty(), "{} of {replayed} cases differ:\n{}", failures.len(), failures.join("\n"));
    }

    #[test]
    fn comments_match_codemirror() {
        let mut failures = Vec::new();
        let mut replayed = 0;
        for case in items("comments") {
            let name = case["name"].as_str().unwrap();
            let doc = case["doc"].as_str().unwrap();
            let start = selection_of(&case["selection"]);
            let db = db_of(&case["dbType"]);
            let result = match case["command"].as_str().unwrap() {
                "toggleLineComment" => toggle_line_comment(doc, &start, db),
                "toggleBlockComment" => toggle_block_comment(doc, &start, db),
                other => panic!("command {other}"),
            };
            failures.extend(check(name, case, doc, &start, result));
            replayed += 1;
        }
        for support in items("blockCommentSupport") {
            let db = db_of(&support["dbType"]);
            assert_eq!(supports_block_comments(db), support["supported"].as_bool().unwrap(), "{db:?}");
            assert_eq!(line_comment_token(db), support["lineToken"].as_str().unwrap(), "{db:?}");
        }
        assert_no_failures(replayed, 40, failures);
    }

    #[test]
    fn line_commands_match_codemirror() {
        let mut failures = Vec::new();
        let mut replayed = 0;
        for case in items("lines") {
            if case.get("error").is_some() {
                continue;
            }
            let name = case["name"].as_str().unwrap();
            let doc = case["doc"].as_str().unwrap();
            let start = selection_of(&case["selection"]);
            let unit = case["indentUnit"].as_str().unwrap();
            let result = match case["command"].as_str().unwrap() {
                "joinLines" => join_lines(doc, &start),
                "duplicateLine" | "copyLineDown" => Some(copy_line(doc, &start, true)),
                "copyLineUp" => Some(copy_line(doc, &start, false)),
                "deleteLine" => Some(delete_line(doc, &start)),
                "moveLineUp" => move_line(doc, &start, false),
                "moveLineDown" => move_line(doc, &start, true),
                "indentMore" => Some(indent_more(doc, &start, unit)),
                "indentLess" => Some(indent_less(doc, &start, unit)),
                "insertLineBelow" => Some(insert_line_below(doc, &start)),
                "deleteEmptyLines" => delete_empty_lines(doc, &start),
                other => panic!("command {other}"),
            };
            failures.extend(check(name, case, doc, &start, result));
            replayed += 1;
        }
        assert_no_failures(replayed, 40, failures);
    }

    #[test]
    fn case_conversion_matches_vue() {
        let mut failures = Vec::new();
        let mut replayed = 0;
        for case in items("case") {
            let name = case["name"].as_str().unwrap();
            let doc = case["doc"].as_str().unwrap();
            let start = selection_of(&case["selection"]);
            let result = match case["command"].as_str().unwrap() {
                "uppercaseSelection" => convert_selection_case(doc, &start, CaseMode::Upper, db_of(&case["dialect"])),
                "lowercaseSelection" => convert_selection_case(doc, &start, CaseMode::Lower, db_of(&case["dialect"])),
                "convertNamingStyle" => convert_selection_naming_style(doc, &start),
                other => panic!("command {other}"),
            };
            failures.extend(check(name, case, doc, &start, result));
            replayed += 1;
        }
        for cycle in items("namingCycle") {
            let mut text = cycle["start"].as_str().unwrap().to_string();
            for step in cycle["steps"].as_array().unwrap() {
                let next = convert_to_next_naming_style(&text);
                assert_eq!(next.text, step["text"].as_str().unwrap(), "{text:?}");
                assert_eq!(next.style.as_str(), step["style"].as_str().unwrap(), "{text:?}");
                text = next.text;
            }
        }
        assert_no_failures(replayed, 40, failures);
    }

    #[test]
    fn delimited_list_matches_vue() {
        let list = &fixture()["delimitedList"];
        assert_eq!(DelimitedListSettings::from_value(Some(&list["defaults"])), DelimitedListSettings::default());
        assert_eq!(list["storageKey"].as_str().unwrap(), dbx_gpui::editor::commands::delimited_list::STORAGE_KEY);
        let cases = list["cases"].as_array().unwrap();
        for case in cases {
            let text = case["text"].as_str().unwrap();
            let settings = DelimitedListSettings::from_value(Some(&case["settings"]));
            assert_eq!(
                build_delimited_list(text, &settings),
                case["result"].as_str().unwrap(),
                "{text:?} {settings:?}"
            );
            assert_eq!(preview(text, &settings), case["preview"].as_str().unwrap(), "{text:?} {settings:?}");
        }
        assert!(cases.len() >= 40);
    }

    fn keyword_case(value: &Value) -> KeywordCase {
        KeywordCase::parse(value.as_str().unwrap())
    }

    #[test]
    fn in_list_paste_matches_vue() {
        let paste = &fixture()["inListPaste"];
        for case in paste["build"].as_array().unwrap() {
            let source = match case.get("sourceRepeat") {
                Some(repeat) => repeat["value"].as_str().unwrap().repeat(repeat["count"].as_u64().unwrap() as usize),
                None => case["source"].as_str().unwrap().to_string(),
            };
            let got = build_in_condition(&source, keyword_case(&case["keywordCase"]));
            let want = &case["result"];
            match (got, want["ok"].as_bool().unwrap()) {
                (Ok(c), true) => {
                    assert_eq!(
                        (c.sql.as_str(), c.value_count as u64),
                        (want["sql"].as_str().unwrap(), want["valueCount"].as_u64().unwrap()),
                        "{source:?}"
                    )
                }
                (Err(e), false) => {
                    assert_eq!(e.as_str(), want["reason"].as_str().unwrap(), "{source:?}");
                    if let Some(limit) = want.get("limit").and_then(Value::as_u64) {
                        assert_eq!(e.toast().1 as u64, limit, "{source:?}");
                    }
                }
                (got, _) => panic!("{source:?}: got {got:?}, Vue {want}"),
            }
        }
        for case in paste["needsListOnly"].as_array().unwrap() {
            assert_eq!(needs_list_only(case["prefix"].as_str().unwrap()), case["listOnly"].as_bool().unwrap());
        }
        for case in paste["insertText"].as_array().unwrap() {
            let got = insert_text_for_condition(case["condition"].as_str().unwrap(), case["prefix"].as_str().unwrap());
            assert_eq!(got, case["text"].as_str().unwrap(), "{case}");
        }
        for case in paste["flow"].as_array().unwrap() {
            let doc = case["doc"].as_str().unwrap();
            let (from, to) =
                (case["selection"][0].as_u64().unwrap() as usize, case["selection"][1].as_u64().unwrap() as usize);
            let start = Selection::single(from, to);
            let source = paste_source(doc, &start, case["clipboard"].as_str());
            assert_eq!(source, case["source"].as_str().unwrap(), "{case}");
            let (got_doc, got_cursor, toast) =
                match paste_in_condition(doc, &start, source, keyword_case(&case["keywordCase"])) {
                    PasteOutcome::Pasted(result, _) => {
                        (result.apply(doc), result.selection.main_range().head, "editor.exPastePasted")
                    }
                    PasteOutcome::Failed(reason) => (doc.to_string(), to, reason.toast().0),
                };
            assert_eq!(
                (got_doc.as_str(), got_cursor, toast),
                (
                    case["expectedDoc"].as_str().unwrap(),
                    case["expectedCursor"].as_u64().unwrap() as usize,
                    case["toastKey"].as_str().unwrap()
                ),
                "{case}"
            );
        }
        for case in paste["support"].as_array().unwrap() {
            assert_eq!(supports_in_list_paste(db_of(&case["dbType"])), case["supported"].as_bool().unwrap(), "{case}");
        }
    }

    fn matches_json(matches: &[Range<usize>]) -> Value {
        Value::Array(matches.iter().map(|m| serde_json::json!({"from": m.start, "to": m.end})).collect())
    }

    fn optional_json(range: Option<Range<usize>>) -> Value {
        range.map_or(Value::Null, |m| serde_json::json!({"from": m.start, "to": m.end}))
    }

    #[test]
    fn search_query_matches_vue() {
        let search = &fixture()["searchQuery"];
        assert_eq!(search["panel"]["regexMaxMatchCount"].as_u64().unwrap() as usize, REGEX_MAX_MATCH_COUNT);
        let mut checked = 0;
        for case in search["cases"].as_array().unwrap() {
            let text = case["search"].as_str().unwrap();
            let doc = case["doc"].as_str().unwrap();
            let base =
                SearchQuery::new(text, case["caseSensitive"].as_bool().unwrap(), case["useRegex"].as_bool().unwrap());
            let label = format!("{text:?} cs={} re={}", base.case_sensitive, base.regex);
            assert_eq!(base.is_valid(), case["valid"].as_bool().unwrap(), "{label}");
            if !base.is_valid() {
                assert!(find_matches(doc, &base, 10).is_err(), "{label}");
                continue;
            }
            for range in case["ranges"].as_array().unwrap() {
                let (from, to) = (range["from"].as_u64().unwrap() as usize, range["to"].as_u64().unwrap() as usize);
                let scoped = SearchQuery { in_selection: Some(from..to), ..base.clone() };
                let all = find_matches(doc, &scoped, usize::MAX).unwrap();
                assert_eq!(matches_json(&all), range["matches"], "{label} in {from}..{to}");
                assert_eq!(matches_json(&find_matches(doc, &scoped, 3).unwrap()), range["limited3"], "{label} limited");
                let (count, index) = count_matches(doc, &scoped, all.get(1));
                assert_eq!(
                    (count as u64, index as u64),
                    (range["count"]["count"].as_u64().unwrap(), range["count"]["currentIndex"].as_u64().unwrap()),
                    "{label} count"
                );
                for find in range["find"].as_array().unwrap() {
                    let cursor = find["cursor"].as_u64().unwrap() as usize;
                    assert_eq!(
                        optional_json(find_search_match(&all, cursor, Direction::Next, |_| true)),
                        find["next"],
                        "{label} next {cursor}"
                    );
                    assert_eq!(
                        optional_json(find_search_match(&all, cursor, Direction::Prev, |_| true)),
                        find["prev"],
                        "{label} prev {cursor}"
                    );
                }
            }
            if let Some(replaced) = case.get("replaceAll").filter(|r| !r.is_null()) {
                let replace = replaced["replace"].as_str().unwrap();
                let scope = (replaced["scope"][0].as_u64().unwrap() as usize)
                    ..(replaced["scope"][1].as_u64().unwrap() as usize);
                let scoped = SearchQuery { in_selection: Some(scope), ..base.clone() };
                let start = Selection::cursor(0);
                let done = replace_all_scoped(doc, &scoped, replace, &start);
                assert_eq!(done.is_some(), replaced["scopedHandled"].as_bool().unwrap(), "{label} scoped handled");
                assert_eq!(
                    done.map_or(doc.to_string(), |r| r.apply(doc)),
                    replaced["scopedDoc"].as_str().unwrap(),
                    "{label} scoped"
                );
                let full = replace_all(doc, &base, replace, &start);
                assert_eq!(full.is_some(), replaced["handled"].as_bool().unwrap(), "{label} handled");
                assert_eq!(
                    full.map_or(doc.to_string(), |r| r.apply(doc)),
                    replaced["doc"].as_str().unwrap(),
                    "{label} replace all"
                );
            }
            checked += 1;
        }
        assert!(checked >= 25, "checked {checked} search cases");

        for case in search["appendSelection"].as_array().unwrap() {
            let doc = case["doc"].as_str().unwrap();
            let query = SearchQuery::new(case["search"].as_str().unwrap(), false, false);
            let matches = find_matches(doc, &query, usize::MAX).unwrap();
            let direction = if case["direction"] == "next" { Direction::Next } else { Direction::Prev };
            let mut current = selection_of(&case["start"]);
            for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                current = append_search_match_selection(&current, &matches, direction)
                    .unwrap_or_else(|| panic!("{case} step {i}: nothing to add"));
                assert_eq!(current, selection_of(step), "{} step {i}", case["search"]);
            }
        }
        for case in search["addSelectionModifier"].as_array().unwrap() {
            let mac = case["platform"].as_str().unwrap().starts_with("Mac");
            let event = &case["event"];
            let got = is_add_selection_modifier(
                mac,
                event["metaKey"].as_bool().unwrap(),
                event["ctrlKey"].as_bool().unwrap(),
            );
            assert_eq!(got, case["add"].as_bool().unwrap(), "{case}");
        }
        // The panel's `$&` / `$1` fill-in on one match.
        let regex = SearchQuery::new("(a)", true, true);
        assert_eq!(compute_replacement_for_match(&regex, "<$&|$1>", "a"), "<a|a>");
    }

    #[test]
    fn occurrences_match_codemirror() {
        let mut checked = 0;
        for case in items("occurrences") {
            let name = case["name"].as_str().unwrap();
            let doc = case["doc"].as_str().unwrap();
            let db = db_of(&case["dbType"]);
            let mut current = selection_of(&case["selection"]);
            for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                let (handled, next) = match case["command"].as_str().unwrap() {
                    "addNextSelectionOccurrence" => {
                        let outcome = add_next_selection_occurrence(doc, &current, db);
                        (outcome.handled, outcome.selection)
                    }
                    _ => {
                        let next = select_all_selection_occurrences(doc, &current, db);
                        (next.is_some(), next)
                    }
                };
                if let Some(next) = next {
                    current = next;
                }
                assert_eq!(handled, step["handled"].as_bool().unwrap(), "{name} step {i}");
                assert_eq!(current, selection_of(&step["selection"]), "{name} step {i}");
            }
            checked += 1;
        }
        assert!(checked >= 40);
    }

    #[test]
    fn extend_selection_matches_vue() {
        let mut checked = 0;
        for case in items("extendSelection") {
            let doc = case["doc"].as_str().unwrap();
            let cursor = case["cursor"].as_u64().unwrap() as usize;
            let options = ExtendOptions {
                database_type: db_of(&case["dbType"]),
                dialect: db_of(&case["dialect"]),
                text_language: case["language"] == "text",
            };
            let name = format!("{doc:?} at {cursor} ({:?})", case["dbType"]);
            let mut current = Selection::cursor(cursor);
            for (i, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                let next = extend_selection(doc, &current, options);
                if let Some(next) = &next {
                    current = next.clone();
                }
                assert_eq!(next.is_some(), step["handled"].as_bool().unwrap(), "{name} step {i}");
                assert_eq!(current, selection_of(&step["selection"]), "{name} step {i}");
            }
            checked += 1;
        }
        assert!(checked >= 40);
    }

    /// `norm` offset of `raw_offset` in `raw` (every `\r\n` and `\r` counts as one character).
    fn normalized_offset(raw: &str, raw_offset: usize) -> usize {
        normalize_line_breaks(&raw[..raw_offset]).len()
    }

    /// The raw offset of a normalized offset (never between the `\r` and `\n` of one break).
    fn raw_offset(raw: &str, normalized: usize) -> usize {
        (0..=raw.len())
            .find(|&i| {
                raw.is_char_boundary(i)
                    && !(raw[..i].ends_with('\r') && raw[i..].starts_with('\n'))
                    && normalized_offset(raw, i) == normalized
            })
            .unwrap_or(raw.len())
    }

    fn normalized_selection(raw: &str, selection: &Selection) -> Selection {
        Selection::create(
            selection
                .ranges
                .iter()
                .map(|r| {
                    dbx_gpui::editor::commands::Sel::new(
                        normalized_offset(raw, r.anchor),
                        normalized_offset(raw, r.head),
                    )
                })
                .collect(),
            selection.main,
        )
    }

    fn raw_selection(raw: &str, selection: &Selection) -> Selection {
        Selection::create(
            selection
                .ranges
                .iter()
                .map(|r| dbx_gpui::editor::commands::Sel::new(raw_offset(raw, r.anchor), raw_offset(raw, r.head)))
                .collect(),
            selection.main,
        )
    }

    #[test]
    fn crlf_is_a_line_break() {
        for case in items("crlf") {
            let raw = case["raw"].as_str().unwrap();
            let normalized = case["normalized"].as_str().unwrap();
            assert_eq!(normalize_line_breaks(raw), normalized);

            // Lines: the same numbers and text, offsets shifted by the longer breaks.
            let lines = Lines::new(raw);
            let want = case["lines"].as_array().unwrap();
            assert_eq!(lines.count(), want.len(), "{raw:?}");
            for (i, line) in want.iter().enumerate() {
                assert_eq!(
                    normalized_offset(raw, lines.start(i)),
                    line["from"].as_u64().unwrap() as usize,
                    "{raw:?} line {i}"
                );
                assert_eq!(
                    normalized_offset(raw, lines.end(i)),
                    line["to"].as_u64().unwrap() as usize,
                    "{raw:?} line {i}"
                );
                assert_eq!(&raw[lines.start(i)..lines.end(i)], line["text"].as_str().unwrap(), "{raw:?} line {i}");
            }

            // Enter at every line end.
            for enter in case["enter"].as_array().unwrap() {
                let cursor = raw_offset(raw, enter["cursor"].as_u64().unwrap() as usize);
                let rope = Rope::from(raw);
                let insertion = newline_insertion_for(&rope, cursor..cursor, None);
                let doc = format!("{}{insertion}{}", &raw[..cursor], &raw[cursor..]);
                let after = normalized_offset(&doc, cursor + insertion.len());
                assert_eq!(
                    normalize_line_breaks(&doc),
                    enter["expectedDoc"].as_str().unwrap(),
                    "{raw:?} enter at {cursor}"
                );
                assert_eq!(
                    after,
                    enter["expectedSelection"]["ranges"][0][1].as_u64().unwrap() as usize,
                    "{raw:?} enter at {cursor}"
                );
            }

            // Commands on the raw text give the normalized text of CodeMirror's.
            let whole = Selection::single(0, raw.len());
            let compare = |name: &str, result: Option<CommandResult>, start: &Selection| {
                let want = &case[name];
                let (handled, got_doc, got_selection) = outcome(raw, start, result);
                assert_eq!(handled, want["handled"].as_bool().unwrap(), "{raw:?} {name}");
                assert_eq!(normalize_line_breaks(&got_doc), want["expectedDoc"].as_str().unwrap(), "{raw:?} {name}");
                assert_eq!(
                    normalized_selection(&got_doc, &got_selection),
                    selection_of(&want["expectedSelection"]),
                    "{raw:?} {name}"
                );
            };
            compare("lineComment", toggle_line_comment(raw, &whole, None), &whole);
            compare("joinLines", join_lines(raw, &whole), &whole);
            let caret = raw_selection(raw, &Selection::cursor(0));
            compare("deleteLine", Some(delete_line(raw, &caret)), &caret);
        }
    }
}

// ---------------------------------------------------------------- Task 9b: vim mode

/// `vim` (Ruling R9): every recorded key sequence replayed on the engine with the fixture harness's
/// typing (keys vim leaves in insert mode are typed at the main selection; `<BS>` deletes back).
mod vim_replay {
    use dbx_gpui::editor::commands::Selection;
    use dbx_gpui::editor::vim::{self, doc::Change, Doc, MemoryHost, Vim};
    use serde_json::Value;

    /// Recorded vim cases the engine cannot match, each explained in `docs/gpui/parity-gaps.md`
    /// ("Vim"). They must still differ, so a fix has to remove them from this list.
    const VIM_GAPS: &[&str] = &[];

    fn type_like_harness(vim: &mut Vim, doc: &mut Doc, host: &mut MemoryHost, key: &str) {
        let main = doc.selection().main_range();
        if key == "<BS>" {
            if main.is_empty() && main.head > 0 {
                let prev = doc.text()[..main.head].chars().next_back().map_or(1, char::len_utf8);
                let changes: Vec<Change> = doc.replace_bytes(main.head - prev..main.head, "");
                doc.set_selection_raw(Selection::cursor(main.head - prev));
                vim.external_change(doc, &changes, true, host);
            }
            return;
        }
        let ch = match key {
            "<CR>" => "\n".to_string(),
            "<Space>" => " ".to_string(),
            k if k.chars().count() == 1 => k.to_string(),
            _ => return,
        };
        let changes = doc.replace_bytes(main.from()..main.to(), &ch);
        doc.set_selection_raw(Selection::cursor(main.from() + ch.len()));
        vim.external_change(doc, &changes, true, host);
    }

    /// Runs one case; returns the differences from the recording.
    fn replay(case: &Value) -> Vec<String> {
        vim::reset_global();
        let mut vim = Vim::new();
        let cursor = case["cursor"].as_u64().expect("cursor") as usize;
        let mut doc = Doc::cursor_at(case["doc"].as_str().expect("doc"), cursor);
        let mut host = MemoryHost::default();
        for key in case["keys"].as_array().expect("keys") {
            let key = key.as_str().expect("key");
            let before = doc.text().to_string();
            if key == "<C-[>" && vim.state.insert_mode {
                vim.ctrl_bracket(&mut doc, &mut host);
                host.record(&before, doc.text(), false);
                continue;
            }
            let prompt_open = vim.state.prompt.is_some();
            let key = if key == "<C-[>" { "<Esc>" } else { key };
            let handled = vim.handle_key(key, &mut doc, &mut host);
            if !handled && !prompt_open && vim.state.insert_mode {
                type_like_harness(&mut vim, &mut doc, &mut host, key);
                host.record(&before, doc.text(), true);
            } else {
                host.record(&before, doc.text(), false);
            }
        }
        let expected = &case["expected"];
        let mut diffs = Vec::new();
        if doc.text() != expected["doc"].as_str().unwrap_or_default() {
            diffs.push(format!("doc {:?}", doc.text()));
        }
        let ranges: Vec<(usize, usize)> = expected["selection"]["ranges"]
            .as_array()
            .expect("ranges")
            .iter()
            .map(|r| (r[0].as_u64().unwrap_or(0) as usize, r[1].as_u64().unwrap_or(0) as usize))
            .collect();
        let main = expected["selection"]["main"].as_u64().unwrap_or(0) as usize;
        let sel = doc.selection();
        if sel.pairs() != ranges || (ranges.len() > 1 && sel.main != main) {
            diffs.push(format!("selection {:?} main {}", sel.pairs(), sel.main));
        }
        if vim.mode() != expected["mode"].as_str().unwrap_or_default() {
            diffs.push(format!("mode {}", vim.mode()));
        }
        if vim.status() != expected["status"].as_str().unwrap_or_default() {
            diffs.push(format!("status {:?}", vim.status()));
        }
        if case["source"] != "hand" && vim.pending_keys() != expected["pendingKeys"].as_str().unwrap_or_default() {
            diffs.push(format!("pending {:?}", vim.pending_keys()));
        }
        let register = vim::global().borrow_mut().registers.unnamed().text();
        if register != expected["unnamedRegister"].as_str().unwrap_or_default() {
            diffs.push(format!("register {register:?}"));
        }
        if host.saves as u64 != expected["saveEvents"].as_u64().unwrap_or(0) {
            diffs.push(format!("saves {}", host.saves));
        }
        diffs
    }

    #[test]
    fn vim_matches_codemirror_vim() {
        let fixture: Value = serde_json::from_str(super::FIXTURE).expect("fixture is JSON");
        let vim = &fixture["vim"];
        assert_eq!(vim["library"], "@replit/codemirror-vim@6.3.0");
        let cases = vim["cases"].as_array().expect("vim cases");
        assert!(cases.len() >= 250, "Ruling R9: at least 250 vim cases");
        let mut failures = Vec::new();
        for case in cases {
            let name = case["name"].as_str().expect("name");
            let label = format!("{name} @{}", case["cursor"]);
            let diffs = replay(case);
            let known = VIM_GAPS.contains(&label.as_str());
            if diffs.is_empty() == known {
                failures.push(format!(
                    "{label}: {}",
                    if known { "now matches, drop the gap".into() } else { diffs.join("; ") }
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "{} of {} vim cases differ:\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n")
        );
    }

    /// `Ctrl-d` / `Ctrl-u` scroll by half the viewport: not recorded (no layout in the generator);
    /// hand cases with every line visible and a 4-line half page.
    #[test]
    fn vim_ctrl_d_ctrl_u_hand_cases() {
        struct Half;
        impl vim::VimHost for Half {
            fn undo(&mut self, _: &mut Doc) -> bool {
                false
            }
            fn redo(&mut self, _: &mut Doc) -> bool {
                false
            }
            fn half_page_lines(&self) -> i64 {
                2
            }
        }
        let text = "a0\na1\na2\na3\na4\na5";
        vim::reset_global();
        let mut v = Vim::new();
        let mut doc = Doc::cursor_at(text, 0);
        assert!(v.handle_key("<C-d>", &mut doc, &mut Half));
        assert_eq!(doc.selection().main_range().head, 6);
        assert!(v.handle_key("<C-u>", &mut doc, &mut Half));
        assert_eq!(doc.selection().main_range().head, 0);
        // A count sets the scroll amount.
        assert!(v.handle_key("3", &mut doc, &mut Half));
        assert!(v.handle_key("<C-d>", &mut doc, &mut Half));
        assert_eq!(doc.selection().main_range().head, 9);
    }
}
