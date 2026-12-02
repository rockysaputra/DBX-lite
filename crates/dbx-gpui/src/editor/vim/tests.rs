//! Engine tests on an in-memory document (the fixture replay is `tests/editor_parity.rs`).

use super::*;

/// Runs `keys` on `doc` with the cursor at `cursor`, typing what vim leaves in insert mode the way
/// the fixture harness does.
fn run(doc: &str, cursor: usize, keys: &[&str]) -> (Vim, Doc, MemoryHost) {
    reset_global();
    let mut vim = Vim::new();
    let mut d = Doc::cursor_at(doc, cursor);
    let mut host = MemoryHost::default();
    for key in keys {
        let before = d.text().to_string();
        let handled = vim.handle_key(key, &mut d, &mut host);
        if !handled && vim.state.insert_mode {
            type_like_harness(&mut vim, &mut d, &mut host, key);
            host.record(&before, d.text(), true);
        } else {
            host.record(&before, d.text(), false);
        }
    }
    (vim, d, host)
}

fn type_like_harness(vim: &mut Vim, d: &mut Doc, host: &mut MemoryHost, key: &str) {
    let main = d.selection().main_range();
    if key == "<BS>" {
        if main.is_empty() && main.head > 0 {
            let prev = d.text()[..main.head].chars().next_back().map_or(1, char::len_utf8);
            let changes = d.replace_bytes(main.head - prev..main.head, "");
            d.set_selection_raw(crate::editor::commands::Selection::cursor(main.head - prev));
            vim.external_change(d, &changes, true, host);
        }
        return;
    }
    let ch = match key {
        "<CR>" => "\n".to_string(),
        "<Space>" => " ".to_string(),
        k if k.chars().count() == 1 => k.to_string(),
        _ => return,
    };
    let changes = d.replace_bytes(main.from()..main.to(), &ch);
    d.set_selection_raw(crate::editor::commands::Selection::cursor(main.from() + ch.len()));
    vim.external_change(d, &changes, true, host);
}

const WORDS: &str = "foo bar baz\nqux quux corge\n\n  indented line here\nlast";

#[test]
fn motions_move_the_cursor() {
    let (_, d, _) = run(WORDS, 4, &["w"]);
    assert_eq!(d.selection().main_range().head, 8);
    let (_, d, _) = run(WORDS, 4, &["3", "w"]);
    assert_eq!(d.selection().main_range().head, 16);
    let (_, d, _) = run(WORDS, 4, &["G"]);
    assert_eq!(d.selection().main_range().head, 49);
}

#[test]
fn dw_deletes_into_the_unnamed_register() {
    let (_, d, _) = run(WORDS, 4, &["d", "w"]);
    assert_eq!(d.text(), "foo baz\nqux quux corge\n\n  indented line here\nlast");
    assert_eq!(global().borrow_mut().registers.unnamed().text(), "bar ");
}

#[test]
fn change_word_then_repeat() {
    let (_, d, _) = run(WORDS, 4, &["c", "w", "A", "<Esc>", "w", "."]);
    assert_eq!(d.text(), "foo A A\nqux quux corge\n\n  indented line here\nlast");
}

#[test]
fn insert_and_undo() {
    let (vim, d, _) = run(WORDS, 4, &["i", "X", "<Esc>", "u"]);
    assert_eq!(d.text(), WORDS);
    assert_eq!(vim.mode(), "normal");
    assert_eq!(vim.status(), "--NORMAL--");
}

#[test]
fn visual_block_status_reads_block() {
    let (vim, _, _) = run(WORDS, 4, &["V"]);
    assert_eq!(vim.mode(), "visual-line");
    assert_eq!(vim.status(), "--VISUAL BLOCK--");
    let (vim, _, _) = run(WORDS, 4, &["i"]);
    assert_eq!(vim.status(), "--INSERT--");
}

#[test]
fn colon_w_saves() {
    let (_, _, host) = run(WORDS, 0, &[":", "w", "<CR>"]);
    assert_eq!(host.saves, 1);
}

#[test]
fn substitute_reports_matches() {
    let (vim, d, _) = run(WORDS, 0, &[":", "s", "/", "a", "/", "A", "/", "<CR>"]);
    assert_eq!(d.text(), "foo bAr baz\nqux quux corge\n\n  indented line here\nlast");
    assert_eq!(vim.status(), "Found 3 matches for pattern: /a/im (set nopcre to use Vim regexps)");
}

#[test]
fn unknown_ctrl_and_cmd_keys_pass_through() {
    reset_global();
    let mut vim = Vim::new();
    let mut d = Doc::cursor_at(WORDS, 0);
    let mut host = MemoryHost::default();
    assert!(!vim.handle_key("<C-s>", &mut d, &mut host));
    assert!(!vim.handle_key("<Esc>", &mut d, &mut host));
    // A lone character with no command is swallowed in normal mode.
    assert!(vim.handle_key("Q", &mut d, &mut host));
}

#[test]
fn brief_interface_reports_edits() {
    reset_global();
    let mut vim = Vim::new();
    match vim.key("x", "abc", 1..1) {
        VimOutcome::Handled(edits, sel) => {
            assert_eq!(edits, vec![Edit::replace(1..2, "")]);
            assert_eq!(sel, Some(1..1));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(vim.key(":", "abc", 0..0), VimOutcome::Ex(String::new()));
}
