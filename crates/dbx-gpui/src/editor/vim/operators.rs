//! codemirror-vim's `operators` (`d c y > < = g~ gu gU gq gw g?`) and `actions` (insert, visual,
//! paste, join, replace, undo, marks, macros, scrolling, `<C-a>`, `.`).

use regex::Regex;
use std::sync::OnceLock;

use super::dispatch::{split_keys, Cm};
use super::doc::{is_before, offset, pos_min, Pos, INF};
use super::motions::{first_non_ws, scroll_position};
use super::state::*;

// ---------------------------------------------------------------- operators

pub fn operator(
    cm: &mut Cm,
    name: &str,
    args: &mut OperatorArgs,
    ranges: &[(Pos, Pos)],
    old_anchor: Pos,
    new_head: Option<Pos>,
) -> Option<Pos> {
    match name {
        "change" => {
            change(cm, args, ranges);
            None
        }
        "delete" => Some(delete(cm, args, ranges)),
        "indent" => indent(cm, args, ranges),
        "indentAuto" => {
            // `indentSelection`: DBX has no SQL indentation service, so lines keep their indentation.
            let anchor = ranges[0].0;
            Some(Pos::new(anchor.line, first_non_ws(&cm.get_line(anchor.line))))
        }
        "hardWrap" => {
            let from = ranges[0].0.line;
            let mut to = ranges[0].1.line;
            if args.linewise {
                to -= 1;
            }
            let mut end_row = hard_wrap(cm, from, to);
            if end_row > from && args.linewise {
                end_row -= 1;
            }
            Some(if args.keep_cursor { old_anchor } else { Pos::new(end_row, 0) })
        }
        "changeCase" | "rot13" => {
            let selections = cm.doc.get_selections();
            let swapped: Vec<String> = selections
                .iter()
                .map(|s| {
                    if name == "rot13" {
                        return s
                            .chars()
                            .map(|c| match c {
                                'A'..='Z' => (((c as u8 - b'A' + 13) % 26) + b'A') as char,
                                'a'..='z' => (((c as u8 - b'a' + 13) % 26) + b'a') as char,
                                _ => c,
                            })
                            .collect();
                    }
                    match args.to_lower {
                        Some(true) => s.to_lowercase(),
                        Some(false) => s.to_uppercase(),
                        None => s
                            .chars()
                            .map(|c| {
                                if c.is_uppercase() {
                                    c.to_lowercase().collect::<String>()
                                } else {
                                    c.to_uppercase().collect()
                                }
                            })
                            .collect(),
                    }
                })
                .collect();
            cm.replace_selections(&swapped);
            if args.should_move_cursor {
                new_head
            } else if !cm.vim.visual_mode && args.linewise && ranges[0].0.line + 1 == ranges[0].1.line {
                Some(Pos::new(old_anchor.line, first_non_ws(&cm.get_line(old_anchor.line))))
            } else if args.linewise {
                Some(old_anchor)
            } else {
                Some(pos_min(ranges[0].0, ranges[0].1))
            }
        }
        "yank" => {
            let text = cm.doc.get_selection();
            let end_pos = if cm.vim.visual_mode {
                pos_min(pos_min(cm.vim.sel_anchor, cm.vim.sel_head), pos_min(ranges[0].1, ranges[0].0))
            } else {
                old_anchor
            };
            let visual_block = cm.vim.visual_block;
            cm.g.registers.push_text(args.register_name.as_deref(), "yank", &text, args.linewise, visual_block);
            flush_clipboard(cm);
            Some(end_pos)
        }
        _ => None,
    }
}

/// `"+` writes go to the system clipboard.
fn flush_clipboard(cm: &mut Cm) {
    if let Some(text) = cm.g.registers.clipboard_out.take() {
        cm.host.write_clipboard(&text);
    }
}

fn change(cm: &mut Cm, args: &mut OperatorArgs, ranges: &[(Pos, Pos)]) {
    let (mut anchor, mut head) = ranges[0];
    let text;
    let final_head;
    if !cm.vim.visual_mode {
        let mut t = cm.doc.get_range(anchor, head);
        let by_words = cm.vim.last_edit_input_state.as_ref().is_some_and(|s| s.motion == Some("moveByWords"));
        let forward =
            cm.vim.last_edit_input_state.as_ref().and_then(|s| s.motion_args.as_ref()).is_some_and(|a| a.forward);
        if by_words && !t.chars().all(crate::sql::tokens::is_js_space) {
            let trailing = t.chars().rev().take_while(|c| crate::sql::tokens::is_js_space(*c)).count();
            if trailing > 0 && forward {
                head = offset(head, 0, -(trailing as i64));
                let keep = t.chars().count() - trailing;
                t = t.chars().take(keep).collect();
            }
        }
        if args.linewise {
            anchor = Pos::new(anchor.line, first_non_ws(&cm.get_line(anchor.line)));
            if head.line > anchor.line {
                head = Pos::new(head.line - 1, INF);
            }
        }
        cm.replace_range("", anchor, head);
        text = t;
        final_head = anchor;
    } else if args.full_line {
        head.ch = INF;
        head.line -= 1;
        cm.set_selection(anchor, head);
        text = cm.doc.get_selection();
        cm.replace_selection("");
        final_head = anchor;
    } else {
        text = cm.doc.get_selection();
        let n = cm.doc.selection().ranges.len();
        cm.replace_selections(&vec![String::new(); n]);
        final_head = pos_min(ranges[0].1, ranges[0].0);
    }
    cm.g.registers.push_text(args.register_name.as_deref(), "change", &text, args.linewise, ranges.len() > 1);
    flush_clipboard(cm);
    let mut a = ActionArgs { head: Some(final_head), ..Default::default() };
    enter_insert_mode(cm, &mut a);
}

fn delete(cm: &mut Cm, args: &mut OperatorArgs, ranges: &[(Pos, Pos)]) -> Pos {
    let text;
    let mut final_head;
    let visual_block = cm.vim.visual_block;
    if !visual_block {
        let (mut anchor, head) = ranges[0];
        if args.linewise
            && head.line != cm.first_line()
            && anchor.line == cm.last_line()
            && anchor.line == head.line - 1
        {
            if anchor.line == cm.first_line() {
                anchor.ch = 0;
            } else {
                anchor = Pos::new(anchor.line - 1, cm.line_len(anchor.line - 1));
            }
        }
        text = cm.doc.get_range(anchor, head);
        cm.replace_range("", anchor, head);
        final_head = anchor;
        if args.linewise {
            final_head = Pos::new(anchor.line, first_non_ws(&cm.get_line(anchor.line)));
        }
    } else {
        text = cm.doc.get_selection();
        let n = cm.doc.selection().ranges.len();
        cm.replace_selections(&vec![String::new(); n]);
        final_head = pos_min(ranges[0].1, ranges[0].0);
    }
    cm.g.registers.push_text(args.register_name.as_deref(), "delete", &text, args.linewise, visual_block);
    flush_clipboard(cm);
    cm.clip_cursor_to_content(final_head)
}

fn indent(cm: &mut Cm, args: &mut OperatorArgs, ranges: &[(Pos, Pos)]) -> Option<Pos> {
    let repeat = if cm.vim.visual_mode { args.repeat.max(1) } else { 1 };
    if cm.vim.visual_block {
        let tab_size = cm.host.tab_size();
        let unit = if cm.host.indent_unit() == "\t" { "\t".to_string() } else { " ".repeat(tab_size as usize) };
        let mut cursor = None;
        for (a, h) in ranges.iter().rev() {
            let c = pos_min(*a, *h);
            cursor = Some(c);
            if args.indent_right {
                cm.replace_range(&unit.repeat(repeat as usize), c, c);
            } else {
                let text = cm.line_chars(c.line);
                let mut end = 0i64;
                for _ in 0..repeat {
                    let ch = text.get((c.ch + end) as usize).copied();
                    if ch == Some('\t') {
                        end += 1;
                    } else if ch == Some(' ') {
                        end += 1;
                        for _ in 1..unit.chars().count() {
                            if text.get((c.ch + end) as usize) != Some(&' ') {
                                break;
                            }
                            end += 1;
                        }
                    } else {
                        break;
                    }
                }
                cm.replace_range("", c, offset(c, 0, end));
            }
        }
        return cursor;
    }
    for _ in 0..repeat {
        indent_selected_lines(cm, args.indent_right);
    }
    let anchor = ranges[0].0;
    Some(Pos::new(anchor.line, first_non_ws(&cm.get_line(anchor.line))))
}

/// The lines CodeMirror's `changeBySelectedLine` visits: every line a range touches, except a line
/// a non-empty range only reaches the start of.
fn selected_lines(cm: &Cm) -> Vec<i64> {
    let mut lines = Vec::new();
    let mut at_line = -1;
    for r in &cm.doc.selection().ranges {
        let from = cm.doc.pos_from_index(r.from());
        let to = cm.doc.pos_from_index(r.to());
        for line in from.line..=to.line {
            let line_from = cm.doc.line_start(line);
            if line > at_line && (r.is_empty() || r.to() > line_from) {
                lines.push(line);
                at_line = line;
            }
        }
    }
    lines
}

/// `indentMore` / `indentLess` (`@codemirror/commands`) on the selected lines.
pub(crate) fn indent_selected_lines(cm: &mut Cm, more: bool) {
    let unit = cm.host.indent_unit();
    let tab = cm.host.tab_size().max(1);
    let unit_cols = if unit == "\t" { tab } else { unit.chars().count() as i64 };
    let lines = selected_lines(cm);
    let mut changes = Vec::new();
    for line in lines {
        let start = cm.doc.line_start(line);
        let text = cm.get_line(line);
        if more {
            changes.push(super::doc::Change { from: start, to: start, text: unit.clone() });
            continue;
        }
        let space: String = text.chars().take_while(|c| crate::sql::tokens::is_js_space(*c)).collect();
        if space.is_empty() {
            continue;
        }
        let col = count_column(&space, tab);
        let insert = indent_string((col - unit_cols).max(0), tab, &unit);
        let keep = space.bytes().zip(insert.bytes()).take_while(|(a, b)| a == b).count();
        changes.push(super::doc::Change {
            from: start + keep,
            to: start + space.len(),
            text: insert[keep..].to_string(),
        });
    }
    if changes.is_empty() {
        return;
    }
    let applied = cm.doc.apply(changes);
    cm.vim.bookmarks.map(&applied);
}

/// `countColumn(string, tabSize)`.
fn count_column(s: &str, tab: i64) -> i64 {
    let mut n = 0;
    for c in s.chars() {
        if c == '\t' {
            n += tab - (n % tab);
        } else {
            n += 1;
        }
    }
    n
}

/// `indentString(state, cols)`.
fn indent_string(cols: i64, tab: i64, unit: &str) -> String {
    if unit.starts_with('\t') {
        let mut s = "\t".repeat((cols / tab) as usize);
        s.push_str(&" ".repeat((cols % tab) as usize));
        s
    } else {
        " ".repeat(cols as usize)
    }
}

/// The adapter's `hardWrap(cm, {from, to})`: the row after the last wrapped one.
fn hard_wrap(cm: &mut Cm, from: i64, to: i64) -> i64 {
    let max = cm.vim.textwidth.unwrap_or(80);
    let mut row = from.min(to);
    let mut end_row = from.max(to);
    while row <= end_row {
        let line = cm.line_chars(row);
        if line.len() as i64 > max {
            if let Some((start, end)) = find_space(&line, max, 5) {
                let indentation: String = line.iter().take_while(|c| crate::sql::tokens::is_js_space(**c)).collect();
                cm.replace_range(&format!("\n{indentation}"), Pos::new(row, start), Pos::new(row, end));
            }
            end_row += 1;
        } else if line.iter().any(|c| !crate::sql::tokens::is_js_space(*c)) && row != end_row {
            let next = cm.line_chars(row + 1);
            if !next.is_empty() && next.iter().any(|c| !crate::sql::tokens::is_js_space(*c)) {
                let trimmed_len =
                    line.len() - line.iter().rev().take_while(|c| crate::sql::tokens::is_js_space(**c)).count();
                let next_lead = next.iter().take_while(|c| crate::sql::tokens::is_js_space(**c)).count();
                let mut merged: Vec<char> = line[..trimmed_len].to_vec();
                merged.push(' ');
                merged.extend_from_slice(&next[next_lead..]);
                let space = find_space(&merged, max, 5);
                if space.is_some_and(|(s, _)| s > trimmed_len as i64) || (merged.len() as i64) < max {
                    cm.replace_range(" ", Pos::new(row, trimmed_len as i64), Pos::new(row + 1, next_lead as i64));
                    row -= 1;
                    end_row -= 1;
                } else if trimmed_len < line.len() {
                    cm.replace_range("", Pos::new(row, trimmed_len as i64), Pos::new(row, line.len() as i64));
                }
            }
        }
        row += 1;
    }
    row
}

/// `findSpace(line, max, min)`.
fn find_space(line: &[char], max: i64, min: i64) -> Option<(i64, i64)> {
    if (line.len() as i64) < max {
        return None;
    }
    let max_u = max as usize;
    let before = &line[..max_u.min(line.len())];
    let after = &line[max_u.min(line.len())..];
    let sp = |c: &char| crate::sql::tokens::is_js_space(*c);
    // `/^(?:(\s+)|(\S+)(\s+))/` on `after`.
    let after_space = after.iter().take_while(|c| sp(c)).count();
    let after_word = if after_space == 0 { after.iter().take_while(|c| !sp(c)).count() } else { 0 };
    let after_word_space = if after_word > 0 { after[after_word..].iter().take_while(|c| sp(c)).count() } else { 0 };
    // `/(?:(\s+)|(\s+)(\S+))$/` on `before`.
    let before_space = before.iter().rev().take_while(|c| sp(c)).count();
    let before_word = if before_space == 0 { before.iter().rev().take_while(|c| !sp(c)).count() } else { 0 };
    let before_word_space = if before_word > 0 {
        before[..before.len() - before_word].iter().rev().take_while(|c| sp(c)).count()
    } else {
        0
    };
    let mut start = 0i64;
    let mut end = 0i64;
    if before_space > 0 {
        start = max - before_space as i64;
        end = max;
    }
    if after_space > 0 {
        if start == 0 {
            start = max;
        }
        end = max + after_space as i64;
    }
    if start != 0 {
        return Some((start, end));
    }
    if before_word_space > 0 {
        let index = (before.len() - before_word - before_word_space) as i64;
        if index > min {
            return Some((index, index + before_word_space as i64));
        }
    }
    if after_word > 0 && after_word_space > 0 {
        let start = max + after_word as i64;
        return Some((start, start + after_word_space as i64));
    }
    None
}

// ---------------------------------------------------------------- actions

pub fn action(cm: &mut Cm, name: &str, args: &mut ActionArgs) {
    match name {
        "jumpListWalk" => {
            if cm.vim.visual_mode {
                return;
            }
            let repeat = args.repeat.max(1);
            let mark = cm.jump_move(if args.forward { repeat } else { -repeat });
            let pos = mark.and_then(|m| cm.find_bookmark(m)).unwrap_or_else(|| cm.doc.head());
            cm.set_cursor(pos);
        }
        "scroll" => {
            if cm.vim.visual_mode {
                return;
            }
            let repeat = args.repeat.max(1);
            let (top, bottom) = cm.host.visible_lines(cm.doc);
            let mut cursor = cm.doc.head();
            if args.forward {
                let new_top = top + repeat;
                if new_top > cursor.line {
                    cursor.line = new_top.min(cm.last_line());
                    cm.set_cursor(cursor);
                }
                cm.host.scroll_lines(repeat);
            } else {
                let new_bottom = bottom - repeat;
                if cursor.line > new_bottom {
                    cursor.line = new_bottom.max(0);
                    cm.set_cursor(cursor);
                }
                cm.host.scroll_lines(-repeat);
            }
        }
        "scrollToCursor" => {
            let line = cm.doc.head().line;
            cm.host.scroll_to_line(line, scroll_position(args.position.unwrap_or("top")));
        }
        "replayMacro" => {
            let mut name = args.selected_character.clone().unwrap_or_default();
            let repeat = args.repeat.max(1);
            if name == "@" {
                name = cm.g.macro_state.latest_register.clone().unwrap_or_default();
            } else {
                cm.g.macro_state.latest_register = Some(name.clone());
            }
            for _ in 0..repeat {
                execute_macro_register(cm, &name);
            }
        }
        "enterMacroRecordMode" => {
            let name = args.selected_character.clone();
            if cm.g.registers.is_valid_register(name.as_deref()) {
                let name = name.expect("valid");
                cm.g.registers.get_register(Some(&name)).clear();
                cm.g.macro_state.latest_register = Some(name);
                cm.vim.notification = None;
                cm.g.macro_state.is_recording = true;
            }
        }
        "toggleOverwrite" => {
            if !cm.vim.overwrite {
                cm.vim.overwrite = true;
                cm.signal_mode_change("replace", "");
            } else {
                cm.vim.overwrite = false;
                cm.signal_mode_change("insert", "");
            }
        }
        "enterInsertMode" => enter_insert_mode(cm, args),
        "toggleVisualMode" => toggle_visual_mode(cm, args),
        "reselectLastSelection" => {
            let last = cm.vim.last_selection;
            if cm.vim.visual_mode {
                cm.update_last_selection();
            }
            if let Some(last) = last {
                let (Some(anchor), Some(head)) = (cm.find_bookmark(last.anchor_mark), cm.find_bookmark(last.head_mark))
                else {
                    return;
                };
                cm.vim.sel_anchor = anchor;
                cm.vim.sel_head = head;
                cm.vim.visual_mode = true;
                cm.vim.visual_line = last.visual_line;
                cm.vim.visual_block = last.visual_block;
                cm.update_cm_selection();
                cm.update_mark("<", pos_min(anchor, head));
                cm.update_mark(">", if is_before(anchor, head) { head } else { anchor });
                let sub = if cm.vim.visual_line {
                    "linewise"
                } else if cm.vim.visual_block {
                    "blockwise"
                } else {
                    ""
                };
                cm.signal_mode_change("visual", sub);
            }
        }
        "joinLines" => join_lines(cm, args),
        "newLineAndEnterInsertMode" => {
            cm.vim.insert_mode = true;
            let mut insert_at = cm.doc.head();
            if insert_at.line == cm.first_line() && !args.after {
                cm.replace_range("\n", Pos::new(0, 0), Pos::new(0, 0));
                cm.set_cursor(Pos::new(0, 0));
            } else {
                insert_at.line = if args.after { insert_at.line } else { insert_at.line - 1 };
                insert_at.ch = cm.line_len(insert_at.line);
                cm.set_cursor(insert_at);
                newline_and_indent(cm);
            }
            let mut a = ActionArgs { repeat: args.repeat, ..Default::default() };
            enter_insert_mode(cm, &mut a);
        }
        "paste" => {
            let text = if args.register_name.as_deref() == Some("+") {
                cm.host.read_clipboard().unwrap_or_default()
            } else {
                cm.g.registers.get_register(args.register_name.as_deref()).text()
            };
            let register = cm.g.registers.get_register(args.register_name.as_deref()).clone();
            continue_paste(cm, args, text, &register);
        }
        "undo" => {
            for _ in 0..args.repeat.max(1) {
                cm.history(false);
            }
            let start = cm.doc.start();
            let pos = cm.clip_cursor_to_content(start);
            cm.set_cursor(pos);
        }
        "redo" => {
            for _ in 0..args.repeat.max(1) {
                cm.history(true);
            }
        }
        "setRegister" => {
            cm.vim.input_state.register_name = args.selected_character.clone();
        }
        "insertRegister" => {
            let name = args.selected_character.clone();
            let text = cm.g.registers.get_register(name.as_deref()).text();
            if !text.is_empty() {
                cm.replace_selection(&text);
            }
        }
        "oneNormalCommand" => {
            cm.exit_insert_mode(true);
            cm.vim.insert_mode_return = true;
            cm.vim.one_normal_pending = true;
        }
        "setMark" => {
            if let Some(name) = args.selected_character.clone() {
                let head = cm.doc.head();
                cm.update_mark(&name, head);
            }
        }
        "replace" => replace(cm, args),
        "incrementNumberToken" => increment_number_token(cm, args),
        "repeatLastEdit" => {
            if cm.vim.last_edit_input_state.is_none() {
                return;
            }
            let mut repeat = args.repeat;
            if repeat != 0 && args.repeat_is_explicit {
                if let Some(s) = cm.vim.last_edit_input_state.as_mut() {
                    s.repeat_override = Some(repeat);
                }
            } else {
                repeat = cm.vim.last_edit_input_state.as_ref().and_then(|s| s.repeat_override).unwrap_or(repeat);
            }
            cm.repeat_last_edit(repeat, false);
        }
        "indent" => {
            indent_selected_lines(cm, args.indent_right);
        }
        "exitInsertMode" => cm.exit_insert_mode(false),
        _ => {}
    }
}

/// `actions.enterInsertMode`.
pub(crate) fn enter_insert_mode(cm: &mut Cm, args: &mut ActionArgs) {
    if cm.host.read_only() {
        return;
    }
    cm.vim.insert_mode = true;
    cm.vim.insert_mode_repeat = Some(if args.repeat > 0 { args.repeat } else { 1 });
    let sel_anchor = cm.vim.sel_anchor;
    let sel_head = cm.vim.sel_head;
    let mut head = args.head.unwrap_or_else(|| cm.doc.head());
    let mut height = cm.doc.selection().ranges.len() as i64;
    match args.insert_at {
        Some("eol") => head = Pos::new(head.line, cm.line_len(head.line)),
        Some("bol") => head = Pos::new(head.line, 0),
        Some("charAfter") => head = cm.doc.clip_pos(offset(head, 0, 1)),
        Some("firstNonBlank") => head = Pos::new(head.line, first_non_ws(&cm.get_line(head.line))),
        Some("startOfSelectedArea") => {
            if !cm.vim.visual_mode {
                return;
            }
            if !cm.vim.visual_block {
                head = if sel_head.line < sel_anchor.line { sel_head } else { Pos::new(sel_anchor.line, 0) };
            } else {
                head = Pos::new(sel_head.line.min(sel_anchor.line), sel_head.ch.min(sel_anchor.ch));
                height = (sel_head.line - sel_anchor.line).abs() + 1;
            }
        }
        Some("endOfSelectedArea") => {
            if !cm.vim.visual_mode {
                return;
            }
            if !cm.vim.visual_block {
                head = if sel_head.line >= sel_anchor.line {
                    offset(sel_head, 0, 1)
                } else {
                    Pos::new(sel_anchor.line, 0)
                };
            } else {
                head = Pos::new(sel_head.line.min(sel_anchor.line), sel_head.ch.max(sel_anchor.ch) + 1);
                height = (sel_head.line - sel_anchor.line).abs() + 1;
            }
        }
        Some("inplace") => {
            if cm.vim.visual_mode {
                return;
            }
        }
        Some("lastEdit") => {
            if let Some(p) = cm.get_mark_pos(".") {
                head = p;
            }
        }
        _ => {}
    }
    if args.replace {
        cm.vim.overwrite = true;
        cm.signal_mode_change("replace", "");
    } else {
        cm.vim.overwrite = false;
        cm.signal_mode_change("insert", "");
    }
    if !cm.g.macro_state.is_playing {
        cm.vim.change_handler = true;
        if let Some(id) = cm.vim.insert_end.take() {
            cm.vim.bookmarks.clear(id);
        }
        cm.vim.insert_end = Some(cm.set_bookmark(head, true));
    }
    if cm.vim.visual_mode {
        cm.exit_visual_mode(None);
    }
    select_for_insert(cm, head, height);
}

/// `selectForInsert(cm, head, height)`.
pub(crate) fn select_for_insert(cm: &mut Cm, head: Pos, height: i64) {
    let sel: Vec<(Pos, Pos)> = (0..height.max(1))
        .map(|i| {
            let p = offset(head, i, 0);
            (p, p)
        })
        .collect();
    cm.set_selections(&sel, 0);
}

fn toggle_visual_mode(cm: &mut Cm, args: &mut ActionArgs) {
    let repeat = args.repeat.max(1);
    let anchor = cm.doc.head();
    if !cm.vim.visual_mode {
        cm.vim.visual_mode = true;
        cm.vim.visual_line = args.linewise;
        cm.vim.visual_block = args.blockwise;
        let head = cm.clip_cursor_to_content(Pos::new(anchor.line, anchor.ch + repeat - 1));
        cm.vim.sel_anchor = anchor;
        cm.vim.sel_head = head;
        let sub = if cm.vim.visual_line {
            "linewise"
        } else if cm.vim.visual_block {
            "blockwise"
        } else {
            ""
        };
        cm.signal_mode_change("visual", sub);
        cm.update_cm_selection();
        cm.update_mark("<", pos_min(anchor, head));
        cm.update_mark(">", if is_before(anchor, head) { head } else { anchor });
    } else if cm.vim.visual_line != args.linewise || cm.vim.visual_block != args.blockwise {
        cm.vim.visual_line = args.linewise;
        cm.vim.visual_block = args.blockwise;
        let sub = if cm.vim.visual_line {
            "linewise"
        } else if cm.vim.visual_block {
            "blockwise"
        } else {
            ""
        };
        cm.signal_mode_change("visual", sub);
        cm.update_cm_selection();
    } else {
        cm.exit_visual_mode(None);
    }
}

fn join_lines(cm: &mut Cm, args: &mut ActionArgs) {
    let (cur_start, mut cur_end);
    if cm.vim.visual_mode {
        let mut a = cm.doc.anchor();
        let mut h = cm.doc.head();
        if is_before(h, a) {
            std::mem::swap(&mut a, &mut h);
        }
        cur_start = a;
        cur_end = h;
        cur_end.ch = cm.line_len(cur_end.line) - 1;
    } else {
        let repeat = args.repeat.max(2);
        cur_start = cm.doc.head();
        cur_end = cm.clip_cursor_to_content(Pos::new(cur_start.line + repeat - 1, INF));
    }
    let mut final_ch = 0;
    for _ in cur_start.line..cur_end.line {
        final_ch = cm.line_len(cur_start.line);
        let mut text = "";
        let mut next_start = 0;
        if !args.keep_spaces {
            let next_line = cm.line_chars(cur_start.line + 1);
            match next_line.iter().position(|c| !crate::sql::tokens::is_js_space(*c)) {
                None => next_start = next_line.len() as i64,
                Some(i) => {
                    next_start = i as i64;
                    text = " ";
                }
            }
        }
        cm.replace_range(text, Pos::new(cur_start.line, final_ch), Pos::new(cur_start.line + 1, next_start));
    }
    let final_pos = cm.clip_cursor_to_content(Pos::new(cur_start.line, final_ch));
    if cm.vim.visual_mode {
        cm.exit_visual_mode(Some(false));
    }
    cm.set_cursor(final_pos);
}

/// `CodeMirror.commands.newlineAndIndent` (`insertNewlineAndIndent` without a language indentation
/// service: the line's own indentation).
fn newline_and_indent(cm: &mut Cm) {
    let head = cm.doc.head();
    let line = cm.line_chars(head.line);
    let mut from = head.ch.min(line.len() as i64);
    let mut to = from;
    while (to as usize) < line.len() && crate::sql::tokens::is_js_space(line[to as usize]) {
        to += 1;
    }
    let before_blank = line[..from as usize].iter().all(|c| crate::sql::tokens::is_js_space(*c));
    if from > 0 && from < 100 && before_blank {
        from = 0;
    }
    let indent: String = line.iter().take_while(|c| crate::sql::tokens::is_js_space(**c)).collect();
    let tab = cm.host.tab_size().max(1);
    let cols = count_column(&indent, tab);
    let indent = indent_string(cols, tab, &cm.host.indent_unit());
    let insert = format!("\n{indent}");
    cm.replace_range(&insert, Pos::new(head.line, from), Pos::new(head.line, to));
    cm.set_cursor(Pos::new(head.line + 1, indent.chars().count() as i64));
}

/// `continuePaste`.
fn continue_paste(cm: &mut Cm, args: &mut ActionArgs, text: String, register: &Register) {
    let mut cur = cm.doc.head();
    if text.is_empty() {
        return;
    }
    let mut text = text;
    if args.match_indent {
        let tab = cm.host.tab_size().max(1);
        let ws_len = |s: &str| {
            s.chars()
                .map(|c| {
                    if c == '\t' {
                        tab
                    } else if c == ' ' {
                        1
                    } else {
                        0
                    }
                })
                .sum::<i64>()
        };
        let current = cm.get_line(cm.doc.head().line);
        let lead: String = current.chars().take_while(|c| crate::sql::tokens::is_js_space(*c)).collect();
        let indent = ws_len(&lead);
        let chomped = text.strip_suffix('\n').unwrap_or(&text).to_string();
        let was_chomped = chomped.len() != text.len();
        let first_lead: String = text.chars().take_while(|c| crate::sql::tokens::is_js_space(*c)).collect();
        let first_indent = ws_len(&first_lead);
        let tabs = cm.host.indent_unit() == "\t";
        let mut out = String::new();
        for (i, line) in chomped.split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let lead: String = line.chars().take_while(|c| crate::sql::tokens::is_js_space(*c) && *c != '\n').collect();
            let new_indent = indent + (ws_len(&lead) - first_indent);
            if new_indent > 0 {
                if tabs {
                    out.push_str(&"\t".repeat((new_indent / tab) as usize));
                } else {
                    out.push_str(&" ".repeat(new_indent as usize));
                }
            }
            out.push_str(&line[lead.len()..]);
        }
        if was_chomped {
            out.push('\n');
        }
        text = out;
    }
    if args.repeat > 1 {
        text = text.repeat(args.repeat as usize);
    }
    let linewise = register.linewise;
    let blockwise = register.blockwise;
    let mut text_lines: Option<Vec<String>> = None;
    if blockwise {
        let mut lines: Vec<String> = text.split('\n').map(String::from).collect();
        if linewise {
            lines.pop();
        }
        for l in lines.iter_mut() {
            if l.is_empty() {
                *l = " ".into();
            }
        }
        cur.ch += if args.after { 1 } else { 0 };
        cur.ch = cur.ch.min(cm.line_len(cur.line));
        text_lines = Some(lines);
    } else if linewise {
        if cm.vim.visual_mode {
            text = if cm.vim.visual_line {
                text[..text.len() - 1].to_string()
            } else {
                format!("\n{}\n", &text[..text.len() - 1])
            };
        } else if args.after {
            text = format!("\n{}", &text[..text.len() - 1]);
            cur.ch = cm.line_len(cur.line);
        } else {
            cur.ch = 0;
        }
    } else {
        cur.ch += if args.after { 1 } else { 0 };
    }
    let mut final_pos;
    if cm.vim.visual_mode {
        cm.vim.last_pasted_text = Some(text.clone());
        let selections = cm.doc.list_selections();
        let first = selections[0];
        let last = selections[selections.len() - 1];
        let selection_start = if is_before(first.0, first.1) { first.0 } else { first.1 };
        let selection_end = if is_before(last.0, last.1) { last.1 } else { last.0 };
        let selected_text = cm.doc.get_selection();
        let last_selection_end = cm.vim.last_selection.and_then(|l| cm.find_bookmark(l.head_mark));
        cm.g.registers.unnamed().set_text(&selected_text, false, false);
        let empty: Vec<String> = vec![String::new(); selections.len()];
        if blockwise {
            let lines = text_lines.clone().unwrap_or_default();
            cm.replace_selections(&empty);
            let selection_end = Pos::new(selection_start.line + lines.len() as i64 - 1, selection_start.ch);
            cm.set_cursor(selection_start);
            select_block(cm, selection_end);
            cm.replace_selections(&lines);
            final_pos = selection_start;
        } else if cm.vim.visual_block {
            cm.replace_selections(&empty);
            cm.set_cursor(selection_start);
            cm.replace_range(&text, selection_start, selection_start);
            final_pos = selection_start;
        } else {
            cm.replace_range(&text, selection_start, selection_end);
            let at = cm.doc.index_from_pos(selection_start) + text.len();
            let at = at.saturating_sub(1);
            final_pos = cm.doc.pos_from_index(at);
        }
        if let (Some(end), Some(last)) = (last_selection_end, cm.vim.last_selection.as_mut()) {
            let _ = last;
            let id = cm.set_bookmark(end, false);
            if let Some(l) = cm.vim.last_selection.as_mut() {
                l.head_mark = id;
            }
        }
        if linewise {
            final_pos.ch = 0;
        }
    } else if let (true, Some(lines)) = (blockwise, text_lines) {
        cm.set_cursor(cur);
        for i in 0..lines.len() as i64 {
            let line = cur.line + i;
            if line > cm.last_line() {
                cm.replace_range("\n", Pos::new(line, 0), Pos::new(line, 0));
            }
            let last_ch = cm.line_len(line);
            if last_ch < cur.ch {
                let spaces = " ".repeat((cur.ch - last_ch) as usize);
                cm.set_cursor(Pos::new(line, last_ch));
                cm.replace_range(&spaces, Pos::new(line, last_ch), Pos::new(line, last_ch));
            }
        }
        cm.set_cursor(cur);
        select_block(cm, Pos::new(cur.line + lines.len() as i64 - 1, cur.ch));
        cm.replace_selections(&lines);
        final_pos = cur;
    } else {
        cm.replace_range(&text, cur, cur);
        if linewise {
            let line = if args.after { cur.line + 1 } else { cur.line };
            final_pos = Pos::new(line, first_non_ws(&cm.get_line(line)));
        } else {
            final_pos = cur;
            if !text.contains('\n') {
                final_pos.ch += text.chars().count() as i64 - if args.after { 1 } else { 0 };
            }
        }
    }
    if cm.vim.visual_mode {
        cm.exit_visual_mode(Some(false));
    }
    cm.set_cursor(final_pos);
}

/// `selectBlock(cm, selectionEnd)`.
fn select_block(cm: &mut Cm, selection_end: Pos) {
    let ranges = cm.doc.list_selections();
    let head = cm.doc.clip_pos(selection_end);
    let is_clipped = selection_end != head;
    let cur_head = cm.doc.head();
    let prim = ranges.iter().position(|(a, h)| *a == cur_head || *h == cur_head).unwrap_or(0);
    let was_clipped = ranges[prim].1 == ranges[prim].0;
    let max = ranges.len() - 1;
    let index = if max - prim > prim { max } else { 0 };
    let base = ranges[index].0;
    let first_line = base.line.min(head.line);
    let last_line = base.line.max(head.line);
    let mut base_ch = base.ch;
    let mut head_ch = head.ch;
    let dir = ranges[index].1.ch - base_ch;
    let new_dir = head_ch - base_ch;
    if dir > 0 && new_dir <= 0 {
        base_ch += 1;
        if !is_clipped {
            head_ch -= 1;
        }
    } else if dir < 0 && new_dir >= 0 {
        base_ch -= 1;
        if !was_clipped {
            head_ch += 1;
        }
    } else if dir < 0 && new_dir == -1 {
        base_ch -= 1;
        head_ch += 1;
    }
    let selections: Vec<(Pos, Pos)> =
        (first_line..=last_line).map(|line| (Pos::new(line, base_ch), Pos::new(line, head_ch))).collect();
    cm.set_selections(&selections, 0);
}

/// `actions.replace` (`r<char>`).
fn replace(cm: &mut Cm, args: &mut ActionArgs) {
    let replace_with = args.selected_character.clone().unwrap_or_default();
    let mut cur_start = cm.doc.head();
    let cur_end;
    let selections = cm.doc.list_selections();
    if cm.vim.visual_mode {
        cur_start = cm.doc.start();
        cur_end = cm.doc.end();
    } else {
        let line_len = cm.line_len(cur_start.line);
        let replace_to = (cur_start.ch + args.repeat).min(line_len);
        cur_end = Pos::new(cur_start.line, replace_to);
    }
    if replace_with == "\n" {
        if !cm.vim.visual_mode {
            cm.replace_range("", cur_start, cur_end);
        }
        newline_and_indent(cm);
        return;
    }
    let range_text = cm.doc.get_range(cur_start, cur_end);
    let replaced: String =
        range_text.chars().map(|c| if c == '\n' { "\n".to_string() } else { replace_with.clone() }).collect();
    if cm.vim.visual_block {
        let spaces = " ".repeat(cm.host.tab_size() as usize);
        let sel = cm.doc.get_selection().replace('\t', &spaces);
        let parts: Vec<String> = sel
            .chars()
            .map(|c| if c == '\n' { "\n".to_string() } else { replace_with.clone() })
            .collect::<String>()
            .split('\n')
            .map(String::from)
            .collect();
        cm.replace_selections(&parts);
    } else {
        cm.replace_range(&replaced, cur_start, cur_end);
    }
    if cm.vim.visual_mode {
        let first = selections[0];
        let start = if is_before(first.0, first.1) { first.0 } else { first.1 };
        cm.set_cursor(start);
        cm.exit_visual_mode(Some(false));
    } else {
        cm.set_cursor(offset(cur_end, 0, -1));
    }
}

/// `actions.incrementNumberToken` (`<C-a>`, `<C-x>`).
fn increment_number_token(cm: &mut Cm, args: &mut ActionArgs) {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)(-?)(?:(0x)([\da-f]+)|(0b|0|)(\d+))").expect("number regex"));
    let cur = cm.doc.head();
    let line = cm.get_line(cur.line);
    let char_index = |byte: usize| line[..byte].chars().count() as i64;
    let mut found = None;
    let mut end = None;
    for caps in re.captures_iter(&line) {
        let m = caps.get(0).expect("match");
        let (s, e) = (char_index(m.start()), char_index(m.end()));
        end = Some(e);
        if cur.ch < e {
            found = Some((caps, s, e));
            break;
        }
    }
    if !args.backtrack && end.is_some_and(|e| e <= cur.ch) {
        return;
    }
    let Some((caps, start, end)) = found else { return };
    let sign = caps.get(1).map_or("", |m| m.as_str());
    let base_str = caps.get(2).or_else(|| caps.get(4)).map_or("", |m| m.as_str());
    let digits = caps.get(3).or_else(|| caps.get(5)).map_or("", |m| m.as_str());
    let base: u32 = match base_str.to_lowercase().as_str() {
        "0b" => 2,
        "0" => 8,
        "0x" => 16,
        _ => 10,
    };
    let increment: i128 = if args.increase { 1 } else { -1 };
    let Ok(parsed) = i128::from_str_radix(&format!("{sign}{digits}"), base) else { return };
    let number = parsed + increment * args.repeat as i128;
    let mut number_str = to_radix(number, base);
    let zero_padding = if base_str.is_empty() {
        String::new()
    } else {
        let n = digits.len() as i64 - number_str.len() as i64 + 1 + sign.len() as i64;
        "0".repeat((n - 1).max(0) as usize)
    };
    if let Some(rest) = number_str.strip_prefix('-') {
        number_str = format!("-{base_str}{zero_padding}{rest}");
    } else {
        number_str = format!("{base_str}{zero_padding}{number_str}");
    }
    cm.replace_range(&number_str, Pos::new(cur.line, start), Pos::new(cur.line, end));
    cm.set_cursor(Pos::new(cur.line, start + number_str.chars().count() as i64 - 1));
}

/// `Number.prototype.toString(base)`.
fn to_radix(n: i128, base: u32) -> String {
    if n == 0 {
        return "0".into();
    }
    let negative = n < 0;
    let mut v = n.unsigned_abs();
    let mut digits = Vec::new();
    while v > 0 {
        digits.push(std::char::from_digit((v % base as u128) as u32, base).expect("digit"));
        v /= base as u128;
    }
    if negative {
        digits.push('-');
    }
    digits.iter().rev().collect()
}

/// `executeMacroRegister(cm, vim, macroModeState, registerName)`.
fn execute_macro_register(cm: &mut Cm, name: &str) {
    let register = cm.g.registers.get_register(Some(name)).clone();
    if name == ":" {
        if let Some(input) = register.key_buffer.first().filter(|s| !s.is_empty()).cloned() {
            super::ex::process_command(cm, &input);
        }
        cm.g.macro_state.is_playing = false;
        return;
    }
    let mut imc = 0;
    cm.g.macro_state.is_playing = true;
    cm.g.macro_state.replay_search_queries = register.search_queries.clone();
    for text in &register.key_buffer {
        for key in split_keys(text) {
            cm.handle_key(&key, "macro");
            if cm.vim.insert_mode {
                let changes = register.insert_mode_changes.get(imc).cloned().unwrap_or_default();
                imc += 1;
                cm.g.macro_state.last_insert_mode_changes.changes = changes.clone();
                cm.repeat_insert_mode_changes(&changes, 1);
                cm.exit_insert_mode(false);
            }
        }
    }
    cm.g.macro_state.is_playing = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radix_strings_match_javascript() {
        assert_eq!(to_radix(16, 16), "10");
        assert_eq!(to_radix(-7, 10), "-7");
        assert_eq!(to_radix(5, 2), "101");
    }

    #[test]
    fn find_space_prefers_the_space_at_the_limit() {
        let line: Vec<char> = "aaaa bbbb cccc".chars().collect();
        assert_eq!(find_space(&line, 5, 1), Some((4, 5)));
    }
}
