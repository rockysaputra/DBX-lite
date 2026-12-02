//! Several selections and vim mode on a real editor window (Task 9b). The vim engine is replayed
//! against codemirror-vim in `tests/editor_parity.rs`; these tests check the wiring: pointer
//! gestures, key priority, the status line, `:w` and global shortcuts.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{Entity, Focusable, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext};

use super::*;

#[cfg(target_os = "macos")]
fn add_modifier() -> Modifiers {
    Modifiers { platform: true, ..Default::default() }
}
#[cfg(not(target_os = "macos"))]
fn add_modifier() -> Modifiers {
    Modifiers { control: true, ..Default::default() }
}

fn alt() -> Modifiers {
    Modifiers { alt: true, ..Default::default() }
}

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

fn load(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext, text: &str, at: usize) {
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_text(text, window, cx);
            editor.select(at..at, cx);
        });
        window.focus(&editor.focus_handle(cx), cx);
    });
    cx.run_until_parked();
}

fn with_vim(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) {
    vim::reset_global();
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_vim_enabled(true, cx)));
    cx.run_until_parked();
}

fn text(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| editor.read(cx).text(cx))
}

/// The window position of the character at `offset` (its left edge, mid-row).
fn point_at(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext, offset: usize) -> Point<Pixels> {
    cx.update(|_, cx| {
        let input = editor.read(cx).input.read(cx);
        let bounds = input.range_to_bounds(&(offset..offset)).expect("laid out");
        gpui_kit::point(bounds.origin.x + gpui_kit::px(1.), bounds.origin.y + bounds.size.height / 2.)
    })
}

fn pairs(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> Vec<(usize, usize)> {
    cx.update(|_, cx| editor.read(cx).command_selection(cx).pairs())
}

#[gpui_kit::test]
fn cmd_click_adds_cursor(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select a\nfrom b\nwhere c", 2);
    let at = point_at(&editor, &mut cx, 11);
    cx.simulate_mouse_down(at, MouseButton::Left, add_modifier());
    cx.simulate_mouse_up(at, MouseButton::Left, add_modifier());
    cx.run_until_parked();
    assert_eq!(pairs(&editor, &mut cx), vec![(2, 2), (11, 11)]);
    // Typing goes to both cursors, as one undo step.
    cx.simulate_input("x");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "sexlect a\nfrxom b\nwhere c");
    // Cmd-click on one of several ranges removes it (`removeRangeAround`).
    let at = point_at(&editor, &mut cx, 3);
    cx.simulate_mouse_down(at, MouseButton::Left, add_modifier());
    cx.simulate_mouse_up(at, MouseButton::Left, add_modifier());
    cx.run_until_parked();
    assert_eq!(pairs(&editor, &mut cx).len(), 1);
}

#[gpui_kit::test]
fn alt_click_does_not_add_cursor(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select a\nfrom b", 2);
    let at = point_at(&editor, &mut cx, 11);
    cx.simulate_mouse_down(at, MouseButton::Left, alt());
    cx.simulate_mouse_up(at, MouseButton::Left, alt());
    cx.run_until_parked();
    // gpui-base would add a cursor here; QueryEditor places a plain one.
    assert_eq!(pairs(&editor, &mut cx), vec![(11, 11)]);
    assert_eq!(cx.update(|_, cx| editor.read(cx).cursor(cx)), 11);
}

#[gpui_kit::test]
fn alt_drag_column_selects(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select a\nfrom bb\nwhere c", 0);
    let from = point_at(&editor, &mut cx, 1);
    let to = point_at(&editor, &mut cx, 20);
    cx.simulate_mouse_down(from, MouseButton::Left, alt());
    cx.simulate_mouse_move(to, MouseButton::Left, alt());
    cx.simulate_mouse_up(to, MouseButton::Left, alt());
    cx.run_until_parked();
    // Columns 1..3 on each of the three lines (`rectangleFor`).
    let ranges: Vec<(usize, usize)> = pairs(&editor, &mut cx).into_iter().map(|(a, h)| (a.min(h), a.max(h))).collect();
    assert_eq!(ranges, vec![(1, 3), (10, 12), (18, 20)]);
}

#[gpui_kit::test]
fn selection_match_highlights_other_occurrences(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "id, name, id", 0);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.select(0..2, cx)));
    cx.run_until_parked();
    assert_eq!(cx.update(|_, cx| editor.read(cx).selection_match_highlights(cx)), vec![0..2, 0..2, 10..12, 10..12]);
}

#[gpui_kit::test]
fn vim_off_changes_nothing(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select 1", 0);
    assert!(!cx.update(|_, cx| editor.read(cx).vim_enabled()));
    cx.simulate_input("x");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "xselect 1");
    assert!(cx.update(|_, cx| editor.read(cx).render_vim_status(cx).is_none()));
}

#[gpui_kit::test]
fn vim_normal_mode_takes_keys_first(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select id from t", 0);
    with_vim(&editor, &mut cx);
    // `x` deletes instead of typing; `w` moves instead of typing.
    cx.simulate_keystrokes("x w");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "elect id from t");
    assert_eq!(cx.update(|_, cx| editor.read(cx).cursor(cx)), 6);
    // `dd` then `u` restores the line as one undo step of gpui-base's history.
    cx.simulate_keystrokes("d d");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "");
    cx.simulate_keystrokes("u");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "elect id from t");
}

#[gpui_kit::test]
fn vim_status_line_shows_mode(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select 1", 0);
    with_vim(&editor, &mut cx);
    let status = |cx: &mut VisualTestContext| cx.update(|_, cx| editor.read(cx).vim_engine().expect("vim").status());
    assert_eq!(status(&mut cx), "--NORMAL--");
    cx.simulate_keystrokes("i");
    cx.run_until_parked();
    assert_eq!(status(&mut cx), "--INSERT--");
    cx.simulate_keystrokes("escape v");
    cx.run_until_parked();
    assert_eq!(status(&mut cx), "--VISUAL--");
    cx.simulate_keystrokes("escape d");
    cx.run_until_parked();
    let line = cx.update(|_, cx| editor.read(cx).vim_engine().expect("vim").status_line());
    assert_eq!((line.mode.as_str(), line.pending.as_str()), ("--NORMAL--", "d"));
}

#[gpui_kit::test]
fn vim_ctrl_bracket_exits_insert(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "foo bar", 4);
    with_vim(&editor, &mut cx);
    cx.simulate_keystrokes("i");
    cx.simulate_input("X");
    cx.simulate_keystrokes("ctrl-[");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "foo Xbar");
    // `Vim.exitInsertMode(cm, true)` keeps the cursor after the inserted text.
    assert_eq!(cx.update(|_, cx| editor.read(cx).cursor(cx)), 5);
    assert_eq!(cx.update(|_, cx| editor.read(cx).vim_engine().expect("vim").mode()), "normal");
}

#[gpui_kit::test]
fn vim_colon_w_saves(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select 1", 0);
    with_vim(&editor, &mut cx);
    let saved = Rc::new(RefCell::new(0));
    let count = saved.clone();
    cx.update(|_, cx| {
        cx.on_action(move |_: &crate::workspace::shortcuts::SaveSql, _| *count.borrow_mut() += 1);
    });
    cx.simulate_keystrokes(": w enter");
    cx.run_until_parked();
    assert_eq!(*saved.borrow(), 1);
    assert_eq!(text(&editor, &mut cx), "select 1");
}

#[gpui_kit::test]
fn global_shortcuts_work_in_vim_normal_mode(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "select 1", 0);
    with_vim(&editor, &mut cx);
    // `Mod+/` (toggleLineComment) is not a vim key: it reaches the editor's binding.
    #[cfg(target_os = "macos")]
    cx.simulate_keystrokes("cmd-/");
    #[cfg(not(target_os = "macos"))]
    cx.simulate_keystrokes("ctrl-/");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "-- select 1");
    // Escape in normal mode is left to the editor (`handleEsc` returns nothing).
    let taken = cx.update(|window, cx| editor.update(cx, |editor, cx| editor.vim_key("<Esc>", window, cx)));
    assert!(!taken);
}

#[gpui_kit::test]
fn vim_visual_block_change_types_on_every_line(cx: &mut TestAppContext) {
    let (editor, mut cx) = setup(cx);
    load(&editor, &mut cx, "abc\ndef", 0);
    with_vim(&editor, &mut cx);
    // `<C-v> j I` puts a cursor on both lines; typing reaches both (gpui-base's own cursors).
    cx.simulate_keystrokes("ctrl-v j shift-i");
    cx.run_until_parked();
    assert_eq!(pairs(&editor, &mut cx), vec![(0, 0), (4, 4)]);
    cx.simulate_input("-");
    cx.run_until_parked();
    assert_eq!(text(&editor, &mut cx), "-abc\n-def");
}
