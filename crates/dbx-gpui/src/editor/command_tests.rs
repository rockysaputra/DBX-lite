//! The editing commands and the find panel on a real editor window (Task 9a). The pure behavior is
//! replayed against CodeMirror in `tests/editor_parity.rs`; these tests check the wiring: keys,
//! focus, undo steps and the panel's state.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{ClipboardItem, Entity, Focusable, TestAppContext, VisualTestContext};

use super::*;

#[cfg(target_os = "macos")]
const MOD: &str = "cmd";
#[cfg(not(target_os = "macos"))]
const MOD: &str = "ctrl";

fn setup(cx: &mut TestAppContext) -> (Entity<SqlEditor>, VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        init(cx);
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| SqlEditor::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor view");
    (editor, VisualTestContext::from_window(window.into(), cx))
}

fn load(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext, text: &str, selection: std::ops::Range<usize>) {
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_text(text, window, cx);
            editor.select(selection, cx);
        });
        window.focus(&editor.focus_handle(cx), cx);
    });
    cx.run_until_parked();
}

fn text(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| editor.read(cx).text(cx))
}

fn focus_editor(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.focus(&editor.focus_handle(cx), cx));
}

#[gpui_kit::test]
fn mod_f_opens_panel_with_selection(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select id from t", 7..9);
    cx.simulate_keystrokes(&format!("{MOD}-f"));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let editor = editor.read(cx);
        assert!(editor.search_open());
        assert_eq!(editor.search_panel.search.read(cx).value().as_ref(), "id");
        // A single-line selection is a query, not a scope.
        assert!(editor.search_panel.scope.is_none());
        assert!(editor.search_panel.search.focus_handle(cx).is_focused(window), "the query field takes focus");
        // gpui-base's own panel stays closed.
        assert!(!editor.input.read(cx).search_session().open);
    });
}

#[gpui_kit::test]
fn replace_shortcut_opens_the_replace_row(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select 1", 0..0);
    cx.simulate_keystrokes(&format!("{MOD}-r"));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let editor = editor.read(cx);
        assert!(editor.search_open() && editor.search_panel.show_replace);
        assert!(editor.search_panel.replace.focus_handle(cx).is_focused(window));
    });
}

#[gpui_kit::test]
fn regex_and_in_selection_and_limit(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    // Lines 2 and 3 are selected: the search is scoped to them.
    load(&editor, &mut cx, "a1\nb22\nc333\nd4444", 3..11);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.open_find(window, cx);
            assert_eq!(editor.search_panel.scope, Some(3..11));
            editor.search_panel.use_regex = true;
            let search = editor.search_panel.search.clone();
            search.update(cx, |input, cx| input.set_value("\\d+", window, cx));
            editor.update_match_info(false, cx);
            assert_eq!((editor.search_panel.match_count, editor.search_panel.current_index), (2, 1));
            // Outside the scope there are four.
            editor.search_panel.scope = None;
            editor.update_match_info(false, cx);
            assert_eq!(editor.search_panel.match_count, 4);
            // An invalid pattern counts nothing.
            let search = editor.search_panel.search.clone();
            search.update(cx, |input, cx| input.set_value("(", window, cx));
            editor.update_match_info(false, cx);
            assert_eq!(editor.search_panel.match_count, 0);
        });
    });
    // The limit: 1500 matches count in full, select-all takes `regexMaxMatchCount` (1000).
    load(&editor, &mut cx, &"x ".repeat(1500), 0..0);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.search_panel.use_regex = false;
            let search = editor.search_panel.search.clone();
            search.update(cx, |input, cx| input.set_value("x", window, cx));
            editor.update_match_info(false, cx);
            assert_eq!(editor.search_panel.match_count, 1500);
            assert!(editor.select_all_search_matches(window, cx));
            assert!(editor.search_panel.selection_limit_reached);
            assert_eq!(editor.multi_selection.as_ref().map(|s| s.ranges.len()), Some(1000));
        });
    });
}

#[gpui_kit::test]
fn replace_all_is_one_undo_step(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "a a a", 0..0);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.open_replace(window, cx);
            let (search, replace) = (editor.search_panel.search.clone(), editor.search_panel.replace.clone());
            search.update(cx, |input, cx| input.set_value("a", window, cx));
            replace.update(cx, |input, cx| input.set_value("bb", window, cx));
            editor.do_replace_all(window, cx);
        });
    });
    assert_eq!(text(&editor, &mut cx), "bb bb bb");
    focus_editor(&editor, &mut cx);
    cx.simulate_keystrokes(&format!("{MOD}-z"));
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "a a a", "one undo restores every replacement");
}

#[gpui_kit::test]
fn replace_next_replaces_the_selected_match_then_selects_the_next(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "a-a-a", 0..1);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.open_replace(window, cx);
            let (search, replace) = (editor.search_panel.search.clone(), editor.search_panel.replace.clone());
            search.update(cx, |input, cx| input.set_value("a", window, cx));
            replace.update(cx, |input, cx| input.set_value("b", window, cx));
            editor.select(0..1, cx);
            editor.do_replace(window, cx);
            // `replaceNext` keeps the replaced text selected, then `updateMatchInfo(true)` runs
            // `findNext` (EditorSearchPanel.vue:439-442): the next match is selected.
            assert_eq!(editor.selection(cx), 2..3);
            editor.do_replace(window, cx);
            assert_eq!(editor.text(cx), "b-b-a");
            assert_eq!(editor.selection(cx), 4..5);
            editor.do_replace(window, cx);
            assert_eq!(editor.text(cx), "b-b-b");
        });
    });
}

#[gpui_kit::test]
fn escape_order_matches_vue(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select id from t", 7..9);
    cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_find(window, cx)));
    // Escape in the panel's field closes it and returns to the editor.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let editor_ref = editor.read(cx);
        assert!(!editor_ref.search_open());
        assert!(editor_ref.input.focus_handle(cx).is_focused(window), "focus goes back to the editor");
    });
    // Escape in the editor closes an open panel first (before any completion).
    cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_find(window, cx)));
    focus_editor(&editor, &mut cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|_, cx| assert!(!editor.read(cx).search_open()));
    // A hidden panel takes no Escape: `closeSearch` answers false so the completion can close.
    let closed = cx.update(|window, cx| editor.update(cx, |editor, cx| editor.close_search(window, cx)));
    assert!(!closed);

    // C-7: search, then completion, then snippet (`queryEditorEscape.ts`), one per Escape.
    let expansion = snippet_session::expand("", 0, "select ${1} from ${2:t}", "  ");
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_text(&expansion.text, window, cx);
            editor.start_snippet(expansion.clone(), "", &(0..0), cx);
            editor.open_completion(true, cx);
        })
    });
    cx.run_until_parked();
    let state = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let editor = editor.read(cx);
            (editor.search_open(), editor.completion_popup.is_some(), editor.snippet_active())
        })
    };
    assert_eq!(state(&mut cx), (false, true, true), "the popup and the session are open");
    cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_find(window, cx)));
    focus_editor(&editor, &mut cx);
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(state(&mut cx), (false, true, true), "Escape 1 closes the find panel only");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(state(&mut cx), (false, false, true), "Escape 2 closes the popup only");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(state(&mut cx), (false, false, false), "Escape 3 ends the session");
}

/// C-1: an Escape the completion popup takes leaves the cursors (and DBX's copy of them); the next
/// Escape collapses them.
#[gpui_kit::test]
fn popup_escape_keeps_multi_cursors(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select a, sel", 13..13);
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            let selection = commands::Selection::create(vec![commands::Sel::cursor(10), commands::Sel::cursor(13)], 1);
            editor.set_command_selection(&selection, cx);
            editor.open_completion(true, cx);
        })
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| editor.read(cx).completion_popup.is_some()), "the popup is open");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|_, cx| {
        let editor = editor.read(cx);
        assert!(editor.completion_popup.is_none());
        assert_eq!(editor.command_selection(cx).ranges.len(), 2, "the popup's Escape keeps the cursors");
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| editor.read(cx).command_selection(cx).ranges.len()), 1);
}

/// C-3: a table drop is not typing: no completion opens and one Undo removes only the drop.
#[gpui_kit::test]
fn table_drop_is_one_silent_undo_step(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "", 0..0);
    cx.simulate_input("select * from ");
    cx.run_until_parked();
    let payload = crate::sidebar::table_reference_drag::parse_table_reference_payload(Some(
        r#"{"kind":"dbx-table-reference","connectionId":"c1","database":"appdb","tableName":"orders","databaseType":"mysql"}"#,
    ))
    .unwrap();
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.close_completion(cx);
            editor.drop_table_reference(&payload, None, window, cx);
        })
    });
    cx.run_until_parked();
    let dropped = text(&editor, &mut cx);
    assert!(dropped.starts_with("select * from ") && dropped.len() > "select * from ".len(), "{dropped}");
    assert!(cx.update(|_, cx| editor.read(cx).completion_popup.is_none()), "no completion after a drop");
    focus_editor(&editor, &mut cx);
    cx.simulate_keystrokes(&format!("{MOD}-z"));
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "select * from ", "Undo removes the drop only");
}

/// C-5: plain Tab inserts `editorIndentUnit()` after text and indents the line after whitespace
/// only (`performNormalTab`, QE:928-940), with the configured width or a tab.
#[gpui_kit::test]
fn tab_uses_the_configured_indent_unit(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    cx.update(|_, cx| editor.update(cx, |editor, _| editor.completion.borrow_mut().indent_unit = "    ".into()));
    load(&editor, &mut cx, "select 1", 8..8);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "select 1    ");
    load(&editor, &mut cx, "select 1", 0..0);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "    select 1", "only whitespace before the caret: indentMore");
    cx.update(|_, cx| editor.update(cx, |editor, _| editor.completion.borrow_mut().indent_unit = "\t".into()));
    load(&editor, &mut cx, "select 1", 8..8);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "select 1\t", "useTabs inserts a tab");
}

#[gpui_kit::test]
fn comment_shortcut_toggles_the_line(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select 1\nselect 2", 0..0);
    cx.simulate_keystrokes(&format!("{MOD}-/"));
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "-- select 1\nselect 2");
    cx.simulate_keystrokes(&format!("{MOD}-/"));
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "select 1\nselect 2");
}

#[gpui_kit::test]
fn line_commands_follow_the_registry(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "a\nb", 0..0);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            assert!(editor.duplicate_line(window, cx));
            assert_eq!(editor.text(cx), "a\na\nb");
            // `copyLineDown` keeps the caret in the copy; moving it down swaps it with `b`.
            assert!(editor.move_line_down(window, cx));
            assert_eq!(editor.text(cx), "a\nb\na");
            assert!(editor.delete_line(window, cx));
            assert_eq!(editor.text(cx), "a\nb");
            // On the last line there is nothing to join (`selectedLineSpans`).
            assert!(!editor.join_lines(window, cx));
            editor.select(0..0, cx);
            assert!(editor.join_lines(window, cx));
            assert_eq!(editor.text(cx), "a b");
        });
    });
}

#[gpui_kit::test]
fn read_only_editors_take_no_edit_commands(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select 1", 0..0);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.read_only = true;
            assert!(!editor.toggle_line_comment(window, cx));
            assert!(!editor.open_replace(window, cx));
            assert_eq!(editor.text(cx), "select 1");
        });
    });
}

#[gpui_kit::test]
fn select_all_occurrences_then_type(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "name x name y name", 2..2);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            assert!(editor.select_all_selection_occurrences(window, cx));
            assert_eq!(editor.multi_selection.as_ref().map(|s| s.pairs()), Some(vec![(0, 4), (7, 11), (14, 18)]));
        });
    });
    cx.simulate_input("id");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "id x id y id");
}

#[gpui_kit::test]
fn expaste_pastes_the_clipboard_as_an_in_list(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "WHERE id ", 9..9);
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("1\n2\n3".to_string())));
    let pasted = cx.update(|window, cx| editor.update(cx, |editor, cx| editor.paste_in_condition(window, cx)));
    assert!(pasted);
    assert_eq!(text(&editor, &mut cx), "WHERE id IN ('1', '2', '3')");
    assert_eq!(cx.update(|_, cx| editor.read(cx).cursor(cx)), "WHERE id IN ('1', '2', '3')".len());

    // A single value is not a list: nothing changes and the toast says so.
    load(&editor, &mut cx, "WHERE id ", 9..9);
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("single".to_string())));
    let pasted = cx.update(|window, cx| editor.update(cx, |editor, cx| editor.paste_in_condition(window, cx)));
    assert!(!pasted);
    assert_eq!(text(&editor, &mut cx), "WHERE id ");
}

#[gpui_kit::test]
fn expaste_prefers_the_selection_over_the_clipboard(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "WHERE id a,b", 9..12);
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("x\ny".to_string())));
    cx.update(|window, cx| editor.update(cx, |editor, cx| editor.paste_in_condition(window, cx)));
    assert_eq!(text(&editor, &mut cx), "WHERE id IN ('a', 'b')");
}

#[gpui_kit::test]
fn expaste_is_off_for_databases_without_sql(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_database_type(Some(DatabaseType::Redis), cx)));
    load(&editor, &mut cx, "x ", 2..2);
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("1\n2".to_string())));
    let pasted = cx.update(|window, cx| editor.update(cx, |editor, cx| editor.paste_in_condition(window, cx)));
    assert!(!pasted);
}

#[gpui_kit::test]
fn delimited_list_needs_a_selection(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "a\nb\nc", 0..0);
    cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_delimited_list_dialog(window, cx)));
    assert_eq!(
        cx.update(|_, cx| crate::workspace::title_bar::Toast::message(cx)).as_deref(),
        Some("editor.delimitedList.selectFirst")
    );
    // The confirmed list replaces the selection and the caret goes after it.
    load(&editor, &mut cx, "a\nb\nc", 0..5);
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| editor.apply_delimited_list_result("'a','b','c'", window, cx))
    });
    assert_eq!(text(&editor, &mut cx), "'a','b','c'");
    assert_eq!(cx.update(|_, cx| editor.read(cx).cursor(cx)), 11);
}

#[gpui_kit::test]
fn pasted_crlf_becomes_the_document_line_break(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "x", 1..1);
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("a\r\nb\rc".to_string())));
    cx.simulate_keystrokes(&format!("{MOD}-v"));
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "xa\nb\nc");
}

#[gpui_kit::test]
fn enter_in_a_crlf_document_keeps_its_line_break(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "  a\r\nb", 3..3);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "  a\r\n  \r\nb");
}
