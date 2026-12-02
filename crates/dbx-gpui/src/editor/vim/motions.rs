//! codemirror-vim's `motions` and the helpers they share (`findWord`, `moveToWord`,
//! `moveToCharacter`, `findParagraph`, `findSentence`, `findSymbol`, bracket matching).
//!
//! Vertical motions move by document lines: the adapter's `findPosV` without line wrapping (the
//! fixture's `layout: "unwrapped"` stand-in). `H`, `M`, `L`, `<C-d>`, `<C-u>`, `<C-f>` and `<C-b>`
//! ask the host for the visible lines.

use crate::sql::tokens::is_js_space;

use super::dispatch::Cm;
use super::doc::{is_before, is_between, Pos, INF};
use super::state::{is_lower_case, InputState, MotionArgs};
use super::{text_objects, ScrollTo, TokenType};

/// What a motion returns: a head, or `[anchor, head]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionResult {
    Pos(Pos),
    Range(Pos, Pos),
}

/// `line.charAt(i)`.
pub(crate) fn char_at(line: &[char], i: i64) -> Option<char> {
    if i < 0 {
        return None;
    }
    line.get(i as usize).copied()
}

/// `CodeMirror.isWordChar` (`/[\w\p{Alphabetic}\p{Number}_]/u`).
pub(crate) fn is_word_char(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// `/\s/.test(ch)`.
pub(crate) fn is_space(c: Option<char>) -> bool {
    c.is_some_and(is_js_space)
}

/// `isWhiteSpaceString(k)` (`/^\s*$/`, true for `""`).
pub(crate) fn is_white_space_string(c: Option<char>) -> bool {
    c.is_none_or(is_js_space)
}

/// `wordCharTest[1]`: punctuation.
pub(crate) fn is_punct(c: Option<char>) -> bool {
    c.is_some_and(|c| !(c.is_alphanumeric() || c == '_') && !is_js_space(c))
}

/// `bigWordCharTest[0]` (`/\S/`).
pub(crate) fn is_non_space(c: Option<char>) -> bool {
    c.is_some_and(|c| !is_js_space(c))
}

/// `findFirstNonWhiteSpaceCharacter(text)`.
pub(crate) fn first_non_ws(text: &str) -> i64 {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().position(|c| !is_js_space(*c)).unwrap_or(chars.len()) as i64
}

fn is_end_of_sentence(c: Option<char>) -> bool {
    matches!(c, Some('.' | '?' | '!'))
}

pub fn motion(cm: &mut Cm, name: &str, head: Pos, args: &mut MotionArgs, input: &InputState) -> Option<MotionResult> {
    use MotionResult as MR;
    match name {
        "moveToTopLine" => {
            let line = cm.host.visible_lines(cm.doc).0 + args.repeat - 1;
            Some(MR::Pos(Pos::new(line, first_non_ws(&cm.get_line(line)))))
        }
        "moveToMiddleLine" => {
            let (top, bottom) = cm.host.visible_lines(cm.doc);
            let line = ((top + bottom) as f64 * 0.5).floor() as i64;
            Some(MR::Pos(Pos::new(line, first_non_ws(&cm.get_line(line)))))
        }
        "moveToBottomLine" => {
            let line = cm.host.visible_lines(cm.doc).1 - args.repeat + 1;
            Some(MR::Pos(Pos::new(line, first_non_ws(&cm.get_line(line)))))
        }
        "expandToLine" => Some(MR::Pos(Pos::new(head.line + args.repeat - 1, INF))),
        "findNext" => {
            let query = cm.g.query.clone()?;
            let mut prev = !args.forward;
            if cm.g.is_reversed {
                prev = !prev;
            }
            cm.vim.highlight = Some(query.clone());
            let cursor = cm.doc.head();
            let result = super::search::find_next(cm.doc, cursor, prev, &query, args.repeat);
            if result.is_none() {
                let suffix = if cm.g.options.pcre { " (set nopcre to use Vim regexps)" } else { "" };
                cm.show_confirm(format!("No match found {query}{suffix}"), false);
            }
            result.map(MR::Pos)
        }
        "findAndSelectNextInclusive" => {
            let query = cm.g.query.clone()?;
            let mut prev = !args.forward;
            if cm.g.is_reversed {
                prev = !prev;
            }
            let cursor = cm.doc.head();
            let (from, to_excl) = super::search::find_next_from_and_to_inclusive(
                cm.doc,
                cursor,
                prev,
                &query,
                args.repeat,
                cm.vim.visual_mode,
            )?;
            if input.operator.is_some() {
                return Some(MR::Range(from, to_excl));
            }
            let to = Pos::new(to_excl.line, to_excl.ch - 1);
            if cm.vim.visual_mode {
                if cm.vim.visual_line || cm.vim.visual_block {
                    cm.vim.visual_line = false;
                    cm.vim.visual_block = false;
                    cm.signal_mode_change("visual", "");
                }
                let anchor = cm.vim.sel_anchor;
                return Some(if cm.g.is_reversed {
                    if args.forward {
                        MR::Range(anchor, from)
                    } else {
                        MR::Range(anchor, to)
                    }
                } else if args.forward {
                    MR::Range(anchor, to)
                } else {
                    MR::Range(anchor, from)
                });
            }
            cm.vim.visual_mode = true;
            cm.vim.visual_line = false;
            cm.vim.visual_block = false;
            cm.signal_mode_change("visual", "");
            Some(if prev { MR::Range(to, from) } else { MR::Range(from, to) })
        }
        "goToMark" => {
            let name = args.selected_character.clone().unwrap_or_default();
            let pos = cm.get_mark_pos(&name)?;
            Some(MR::Pos(if args.linewise { Pos::new(pos.line, first_non_ws(&cm.get_line(pos.line))) } else { pos }))
        }
        "moveToOtherHighlightedEnd" => {
            let (anchor, sel_head) = (cm.vim.sel_anchor, cm.vim.sel_head);
            if cm.vim.visual_block && args.same_line {
                let a = cm.clip_cursor_to_content(Pos::new(anchor.line, sel_head.ch));
                let h = cm.clip_cursor_to_content(Pos::new(sel_head.line, anchor.ch));
                Some(MR::Range(a, h))
            } else {
                Some(MR::Range(sel_head, anchor))
            }
        }
        "jumpToMark" => {
            let mut best = head;
            let mut names: Vec<String> = cm.vim.marks.keys().cloned().collect();
            names.sort();
            for _ in 0..args.repeat {
                let cursor = best;
                for key in &names {
                    if !is_lower_case(key) {
                        continue;
                    }
                    let Some(mark) = cm.vim.marks.get(key).and_then(|id| cm.find_bookmark(*id)) else { continue };
                    let wrong = if args.forward { is_before(mark, cursor) } else { is_before(cursor, mark) };
                    if wrong || (args.linewise && mark.line == cursor.line) {
                        continue;
                    }
                    let equal = cursor == best;
                    let between =
                        if args.forward { is_between(cursor, mark, best) } else { is_between(best, mark, cursor) };
                    if equal || between {
                        best = mark;
                    }
                }
            }
            if args.linewise {
                best = Pos::new(best.line, first_non_ws(&cm.get_line(best.line)));
            }
            Some(MR::Pos(best))
        }
        "moveByCharacters" => {
            let ch = if args.forward { head.ch + args.repeat } else { head.ch - args.repeat };
            Some(MR::Pos(Pos::new(head.line, ch)))
        }
        "moveByLines" => move_by_lines(cm, head, args),
        "moveByDisplayLines" => Some(MR::Pos(move_by_display_lines(cm, head, args))),
        "moveByPage" => {
            let lines = cm.host.page_lines().max(1);
            let amount = if args.forward { args.repeat * lines } else { -args.repeat * lines };
            Some(MR::Pos(find_pos_v(cm, head, amount)))
        }
        "moveByParagraph" => {
            let dir = if args.forward { 1 } else { -1 };
            Some(MR::Pos(find_paragraph(cm, head, args.repeat, dir, false).0))
        }
        "moveBySentence" => {
            let dir = if args.forward { 1 } else { -1 };
            Some(MR::Pos(find_sentence(cm, head, args.repeat, dir)))
        }
        "moveByScroll" => {
            if args.repeat == 0 {
                args.repeat = cm.host.half_page_lines().max(1);
            }
            let end = move_by_display_lines(cm, head, args);
            cm.host.scroll_lines(end.line - head.line);
            Some(MR::Pos(end))
        }
        "moveByWords" => move_to_word(cm, head, args.repeat, args.forward, args.word_end, args.big_word).map(MR::Pos),
        "moveTillCharacter" => {
            let cur_end =
                move_to_character(cm, args.repeat, args.forward, args.selected_character.as_deref(), Some(head));
            let increment = if args.forward { -1 } else { 1 };
            record_last_character_search(cm, increment, args);
            let mut cur_end = cur_end?;
            cur_end.ch += increment;
            Some(MR::Pos(cur_end))
        }
        "moveToCharacter" => {
            record_last_character_search(cm, 0, args);
            Some(MR::Pos(
                move_to_character(cm, args.repeat, args.forward, args.selected_character.as_deref(), Some(head))
                    .unwrap_or(head),
            ))
        }
        "moveToSymbol" => {
            let symbol = args.selected_character.clone();
            Some(MR::Pos(symbol.and_then(|s| find_symbol(cm, args.repeat, args.forward, &s)).unwrap_or(head)))
        }
        "moveToColumn" => {
            cm.vim.last_h_pos = args.repeat - 1;
            let line = cm.doc.head().line;
            Some(MR::Pos(cm.clip_cursor_to_content(Pos::new(line, args.repeat - 1))))
        }
        "moveToEol" => Some(MR::Pos(move_to_eol(cm, head, args, false))),
        "moveToFirstNonWhiteSpaceCharacter" => {
            Some(MR::Pos(Pos::new(head.line, first_non_ws(&cm.get_line(head.line)))))
        }
        "moveToMatchedSymbol" => {
            let line = cm.line_chars(head.line);
            let mut ch = head.ch.max(0);
            while (ch as usize) < line.len() {
                let symbol = line[ch as usize];
                if "()[]{}".contains(symbol) {
                    let at = cm.doc.index_from_pos(Pos::new(head.line, ch + 1));
                    let style = cm.host.token_type_at(cm.doc, at);
                    if style != TokenType::String && style != TokenType::Comment {
                        break;
                    }
                }
                ch += 1;
            }
            if (ch as usize) < line.len() {
                let at = cm.doc.index_from_pos(Pos::new(head.line, ch));
                find_matching_bracket(cm.doc.text(), at).map(|to| MR::Pos(cm.doc.pos_from_index(to)))
            } else {
                Some(MR::Pos(head))
            }
        }
        "moveToStartOfLine" => Some(MR::Pos(Pos::new(head.line, 0))),
        "moveToLineOrEdgeOfDocument" => {
            let mut line = if args.forward { cm.last_line() } else { cm.first_line() };
            if args.repeat_is_explicit {
                line = args.repeat - 1;
            }
            Some(MR::Pos(Pos::new(line, first_non_ws(&cm.get_line(line)))))
        }
        "moveToStartOfDisplayLine" => {
            // `cursorLineBoundaryBackward`: the line start, or its indentation when the cursor is
            // not already there.
            let cur = cm.doc.head();
            let text = cm.line_chars(cur.line);
            let space = text.iter().take_while(|c| is_js_space(**c)).count() as i64;
            let target = if !text.is_empty() && space > 0 && cur.ch != space { space } else { 0 };
            let pos = Pos::new(cur.line, target);
            cm.set_cursor(pos);
            Some(MR::Pos(pos))
        }
        "moveToEndOfDisplayLine" => {
            let cur = cm.doc.head();
            let pos = Pos::new(cur.line, cm.line_len(cur.line));
            cm.set_cursor(pos);
            Some(MR::Pos(pos))
        }
        "textObjectManipulation" => text_objects::text_object_manipulation(cm, head, args),
        "repeatLastCharacterSearch" => {
            let last = cm.g.last_character_search.clone();
            let forward = args.forward == last.forward;
            let increment = (if last.increment != 0 { 1 } else { 0 }) * (if forward { -1 } else { 1 });
            move_h(cm, -increment);
            args.inclusive = forward;
            let Some(mut cur_end) =
                move_to_character(cm, args.repeat, forward, last.selected_character.as_deref(), None)
            else {
                move_h(cm, increment);
                return Some(MR::Pos(head));
            };
            cur_end.ch += increment;
            Some(MR::Pos(cur_end))
        }
        _ => None,
    }
}

/// `cm.moveH(increment, 'char')`.
fn move_h(cm: &mut Cm, increment: i64) {
    let cur = cm.doc.head();
    cm.set_cursor(Pos::new(cur.line, cur.ch + increment));
}

/// `recordLastCharacterSearch`.
fn record_last_character_search(cm: &mut Cm, increment: i64, args: &MotionArgs) {
    cm.g.last_character_search.increment = increment;
    cm.g.last_character_search.forward = args.forward;
    cm.g.last_character_search.selected_character = args.selected_character.clone();
}

/// The adapter's `findPosV(start, amount, 'line')` without wrapping: the line moves, the column is
/// kept where the line is long enough.
pub(crate) fn find_pos_v(cm: &Cm, start: Pos, amount: i64) -> Pos {
    let line = (start.line + amount).clamp(cm.first_line(), cm.last_line());
    Pos::new(line, start.ch.min(cm.line_len(line)))
}

fn move_by_lines(cm: &mut Cm, head: Pos, args: &MotionArgs) -> Option<MotionResult> {
    let cur = head;
    let mut end_ch = cur.ch;
    match cm.vim.last_motion {
        Some("moveByLines" | "moveByDisplayLines" | "moveByScroll" | "moveToColumn" | "moveToEol") => {
            end_ch = cm.vim.last_h_pos;
        }
        _ => cm.vim.last_h_pos = end_ch,
    }
    let repeat = args.repeat + args.repeat_offset;
    let mut line = if args.forward { cur.line + repeat } else { cur.line - repeat };
    let first = cm.first_line();
    let last = cm.last_line();
    let pos_v = find_pos_v(cm, cur, if args.forward { repeat } else { -repeat });
    let has_marked_text = if args.forward { pos_v.line > line } else { pos_v.line < line };
    if has_marked_text {
        line = pos_v.line;
        end_ch = pos_v.ch;
    }
    if line < first && cur.line == first {
        return Some(MotionResult::Pos(Pos::new(head.line, 0)));
    } else if line > last && cur.line == last {
        return Some(MotionResult::Pos(move_to_eol(cm, head, args, true)));
    }
    if args.to_first_char {
        end_ch = first_non_ws(&cm.get_line(line));
        cm.vim.last_h_pos = end_ch;
    }
    Some(MotionResult::Pos(Pos::new(line, end_ch)))
}

fn move_by_display_lines(cm: &mut Cm, head: Pos, args: &MotionArgs) -> Pos {
    let amount = if args.forward { args.repeat } else { -args.repeat };
    let res = find_pos_v(cm, head, amount);
    cm.vim.last_h_pos = res.ch;
    res
}

/// `moveToEol(cm, head, motionArgs, vim, keepHPos)`.
pub(crate) fn move_to_eol(cm: &mut Cm, head: Pos, args: &MotionArgs, keep_h_pos: bool) -> Pos {
    let retval = Pos::new(head.line + args.repeat - 1, INF);
    if !keep_h_pos {
        cm.vim.last_h_pos = INF;
    }
    retval
}

/// `moveToCharacter(cm, repeat, forward, character, head)`.
pub(crate) fn move_to_character(
    cm: &Cm,
    repeat: i64,
    forward: bool,
    character: Option<&str>,
    head: Option<Pos>,
) -> Option<Pos> {
    let character = character.filter(|c| !c.is_empty())?;
    let target: Vec<char> = character.chars().collect();
    let cur = head.unwrap_or_else(|| cm.doc.head());
    let mut start = cur.ch;
    let mut idx = None;
    for _ in 0..repeat.max(1) {
        let line = cm.line_chars(cur.line);
        let found = char_idx_in_line(start, &line, &target, forward)?;
        idx = Some(found);
        start = found;
    }
    idx.map(|i| Pos::new(cm.doc.head().line, i))
}

/// `charIdxInLine`: `indexOf(c, start + 1)` / `lastIndexOf(c, start - 1)`.
fn char_idx_in_line(start: i64, line: &[char], target: &[char], forward: bool) -> Option<i64> {
    let matches_at = |i: usize| line.len() >= i + target.len() && &line[i..i + target.len()] == target;
    if forward {
        let from = (start + 1).max(0) as usize;
        (from..line.len()).find(|&i| matches_at(i)).map(|i| i as i64)
    } else {
        let from = (start - 1).max(0).min(line.len() as i64) as usize;
        (0..=from).rev().find(|&i| matches_at(i)).map(|i| i as i64)
    }
}

/// A word found by `findWord`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Word {
    pub from: i64,
    pub to: i64,
    pub line: i64,
}

/// `findWord(cm, cur, forward, bigWord, emptyLineIsWord)`.
pub(crate) fn find_word(cm: &Cm, cur: Pos, forward: bool, big_word: bool, empty_line_is_word: bool) -> Option<Word> {
    let mut line_num = cur.line;
    let mut pos = cur.ch;
    let mut line = cm.line_chars(line_num);
    let dir: i64 = if forward { 1 } else { -1 };
    let tests: &[fn(Option<char>) -> bool] = if big_word { &[is_non_space] } else { &[is_word_char, is_punct] };
    if empty_line_is_word && line.is_empty() {
        line_num += dir;
        line = cm.line_chars(line_num);
        if !cm.doc.is_line(line_num) {
            return None;
        }
        pos = if forward { 0 } else { line.len() as i64 };
    }
    loop {
        if empty_line_is_word && line.is_empty() {
            return Some(Word { from: 0, to: 0, line: line_num });
        }
        let stop = if dir > 0 { line.len() as i64 } else { -1 };
        let mut word_start;
        let mut word_end;
        while pos != stop {
            let mut found_word = false;
            let mut i = 0;
            while i < tests.len() && !found_word {
                if tests[i](char_at(&line, pos)) {
                    word_start = pos;
                    while pos != stop && tests[i](char_at(&line, pos)) {
                        pos += dir;
                    }
                    word_end = pos;
                    found_word = word_start != word_end;
                    if word_start == cur.ch && line_num == cur.line && word_end == word_start + dir {
                        i += 1;
                        continue;
                    }
                    return Some(Word {
                        from: word_start.min(word_end + 1),
                        to: word_start.max(word_end),
                        line: line_num,
                    });
                }
                i += 1;
            }
            if !found_word {
                pos += dir;
            }
        }
        line_num += dir;
        if !cm.doc.is_line(line_num) {
            return None;
        }
        line = cm.line_chars(line_num);
        pos = if dir > 0 { 0 } else { line.len() as i64 };
    }
}

/// `moveToWord(cm, cur, repeat, forward, wordEnd, bigWord)`.
pub(crate) fn move_to_word(
    cm: &Cm,
    cur: Pos,
    repeat: i64,
    forward: bool,
    word_end: bool,
    big_word: bool,
) -> Option<Pos> {
    let cur_start = cur;
    let mut cur = cur;
    let mut words: Vec<Word> = Vec::new();
    let mut repeat = repeat;
    if (forward && !word_end) || (!forward && word_end) {
        repeat += 1;
    }
    let empty_line_is_word = !(forward && word_end);
    for _ in 0..repeat {
        match find_word(cm, cur, forward, big_word, empty_line_is_word) {
            None => {
                let eod = cm.line_len(cm.last_line());
                words.push(if forward {
                    Word { line: cm.last_line(), from: eod, to: eod }
                } else {
                    Word { line: 0, from: 0, to: 0 }
                });
                break;
            }
            Some(word) => {
                words.push(word);
                cur = Pos::new(word.line, if forward { word.to - 1 } else { word.from });
            }
        }
    }
    let short_circuit = words.len() as i64 != repeat;
    let first = *words.first()?;
    let mut last = words.pop();
    if forward && !word_end {
        if !short_circuit && (first.from != cur_start.ch || first.line != cur_start.line) {
            last = words.pop();
        }
        last.map(|w| Pos::new(w.line, w.from))
    } else if forward && word_end {
        last.map(|w| Pos::new(w.line, w.to - 1))
    } else if !forward && word_end {
        if !short_circuit && (first.to != cur_start.ch || first.line != cur_start.line) {
            last = words.pop();
        }
        last.map(|w| Pos::new(w.line, w.to))
    } else {
        last.map(|w| Pos::new(w.line, w.from))
    }
}

/// `findParagraph(cm, head, repeat, dir, inclusive)`: `(start, end)`.
pub(crate) fn find_paragraph(cm: &mut Cm, head: Pos, repeat: i64, dir: i64, inclusive: bool) -> (Pos, Pos) {
    let mut line = head.line;
    let min = cm.first_line();
    let max = cm.last_line();
    let mut repeat = repeat;
    let is_empty = |cm: &Cm, i: i64| cm.get_line(i).is_empty();
    let is_boundary = |cm: &Cm, i: i64, dir: i64, any: bool| {
        if any {
            is_empty(cm, i) != is_empty(cm, i + dir)
        } else {
            !is_empty(cm, i) && is_empty(cm, i + dir)
        }
    };
    let mut i = line;
    if dir != 0 {
        while min <= i && i <= max && repeat > 0 {
            if is_boundary(cm, i, dir, false) {
                repeat -= 1;
            }
            i += dir;
        }
        return (Pos::new(i, 0), head);
    }
    let mut inclusive = inclusive;
    if cm.vim.visual_line && is_boundary(cm, line, 1, true) {
        let anchor = cm.vim.sel_anchor;
        if is_boundary(cm, anchor.line, -1, true) && (!inclusive || anchor.line != line) {
            line += 1;
        }
    }
    let mut start_state = is_empty(cm, line);
    i = line;
    while i <= max && repeat > 0 {
        if is_boundary(cm, i, 1, true) && (!inclusive || is_empty(cm, i) != start_state) {
            repeat -= 1;
        }
        i += 1;
    }
    let end = Pos::new(i, 0);
    if i > max && !start_state {
        start_state = true;
    } else {
        inclusive = false;
    }
    i = line;
    while i > min {
        if (!inclusive || is_empty(cm, i) == start_state || i == line) && is_boundary(cm, i, -1, true) {
            break;
        }
        i -= 1;
    }
    (Pos::new(i, 0), end)
}

/// `findSentence(cm, cur, repeat, dir)`.
pub(crate) fn find_sentence(cm: &Cm, cur: Pos, repeat: i64, dir: i64) -> Pos {
    struct Idx {
        line: Option<Vec<char>>,
        ln: i64,
        pos: i64,
        dir: i64,
    }
    fn next_char(cm: &Cm, idx: &mut Idx) {
        let Some(line) = idx.line.as_ref() else { return };
        if idx.pos + idx.dir < 0 || idx.pos + idx.dir >= line.len() as i64 {
            idx.ln += idx.dir;
            if !cm.doc.is_line(idx.ln) {
                idx.line = None;
                return;
            }
            let next = cm.line_chars(idx.ln);
            idx.pos = if idx.dir > 0 { 0 } else { next.len() as i64 - 1 };
            idx.line = Some(next);
        } else {
            idx.pos += idx.dir;
        }
    }
    fn forward(cm: &Cm, ln: i64, pos: i64, dir: i64) -> (i64, i64) {
        let line = cm.line_chars(ln);
        let mut stop = line.is_empty();
        let skip_empty_lines = line.is_empty();
        let mut curr = Idx { line: Some(line), ln, pos, dir };
        let mut last_valid = (curr.ln, curr.pos);
        next_char(cm, &mut curr);
        while let Some(line) = curr.line.clone() {
            last_valid = (curr.ln, curr.pos);
            let c = char_at(&line, curr.pos);
            if line.is_empty() && !skip_empty_lines {
                return (curr.ln, curr.pos);
            } else if stop && !line.is_empty() && !is_white_space_string(c) {
                return (curr.ln, curr.pos);
            } else if is_end_of_sentence(c)
                && !stop
                && (curr.pos == line.len() as i64 - 1 || is_white_space_string(char_at(&line, curr.pos + 1)))
            {
                stop = true;
            }
            next_char(cm, &mut curr);
        }
        let line = cm.line_chars(last_valid.0);
        let mut pos = 0;
        for i in (0..line.len()).rev() {
            if !is_white_space_string(Some(line[i])) {
                pos = i as i64;
                break;
            }
        }
        (last_valid.0, pos)
    }
    fn reverse(cm: &Cm, ln: i64, pos: i64, dir: i64) -> (i64, i64) {
        let line = cm.line_chars(ln);
        let skip0 = line.is_empty();
        let mut curr = Idx { line: Some(line), ln, pos, dir };
        let mut last_valid_ln = curr.ln;
        let mut last_valid_pos: Option<i64> = None;
        let mut skip_empty_lines = skip0;
        next_char(cm, &mut curr);
        while let Some(line) = curr.line.clone() {
            let c = char_at(&line, curr.pos);
            if line.is_empty() && !skip_empty_lines {
                return match last_valid_pos {
                    Some(p) => (last_valid_ln, p),
                    None => (curr.ln, curr.pos),
                };
            } else if is_end_of_sentence(c)
                && last_valid_pos.is_some()
                && !(curr.ln == last_valid_ln && Some(curr.pos + 1) == last_valid_pos)
            {
                return (last_valid_ln, last_valid_pos.expect("set"));
            } else if !line.is_empty() && !is_white_space_string(c) {
                skip_empty_lines = false;
                last_valid_ln = curr.ln;
                last_valid_pos = Some(curr.pos);
            }
            next_char(cm, &mut curr);
        }
        let line = cm.line_chars(last_valid_ln);
        let mut pos = 0;
        for (i, c) in line.iter().enumerate() {
            if !is_white_space_string(Some(*c)) {
                pos = i as i64;
                break;
            }
        }
        (last_valid_ln, pos)
    }
    let mut cur_index = (cur.line, cur.ch);
    for _ in 0..repeat {
        cur_index = if dir < 0 {
            reverse(cm, cur_index.0, cur_index.1, dir)
        } else {
            forward(cm, cur_index.0, cur_index.1, dir)
        };
    }
    Pos::new(cur_index.0, cur_index.1)
}

/// `findSymbol(cm, repeat, forward, symb)` (`[(`, `])`, `[{`, `]}`, `[[`, `]]`, `[m`, `[*`, `[#`, …).
fn find_symbol(cm: &Cm, repeat: i64, forward: bool, symb: &str) -> Option<Pos> {
    let mut cur = cm.doc.head();
    let increment: i64 = if forward { 1 } else { -1 };
    let end_line = if forward { cm.doc.line_count() } else { -1 };
    let mut line = cur.line;
    let mut line_text = cm.line_chars(line);
    let symb_c = symb.chars().next()?;
    let mode = match symb_c {
        '(' | ')' | '{' | '}' => "bracket",
        '[' | ']' => "section",
        '*' | '/' => "comment",
        'm' | 'M' => "method",
        '#' => "preprocess",
        _ => return Some(cur),
    };
    let mut state_symb = symb_c;
    let mut reverse_symb = match (forward, symb_c) {
        (true, ')') => Some('('),
        (true, '}') => Some('{'),
        (false, '(') => Some(')'),
        (false, '{') => Some('}'),
        _ => None,
    };
    let mut index = cur.ch;
    let mut next_ch = char_at(&line_text, index);
    let mut last_ch: Option<char> = None;
    let mut depth = 0i64;
    let mut cur_move_through = false;
    let mut repeat = repeat;
    match mode {
        "section" => {
            cur_move_through = true;
            state_symb = if (if forward { ']' } else { '[' }) == symb_c { '{' } else { '}' };
        }
        "method" => {
            state_symb = if symb_c == 'm' { '{' } else { '}' };
            reverse_symb = Some(if state_symb == '{' { '}' } else { '{' });
        }
        "preprocess" => index = 0,
        _ => {}
    }
    while line != end_line && repeat > 0 {
        index += increment;
        next_ch = char_at(&line_text, index);
        if next_ch.is_none() {
            line += increment;
            line_text = cm.line_chars(line);
            index = if increment > 0 { 0 } else { (line_text.len() as i64 - 1).max(0) };
            next_ch = char_at(&line_text, index);
        }
        let complete = match mode {
            "bracket" => {
                if next_ch == Some(state_symb) {
                    depth += 1;
                    depth >= 1
                } else {
                    if next_ch.is_some() && next_ch == reverse_symb {
                        depth -= 1;
                    }
                    false
                }
            }
            "section" => index == 0 && next_ch == Some(state_symb),
            "comment" => {
                let found = last_ch == Some('*') && next_ch == Some('/');
                last_ch = next_ch;
                found
            }
            "method" => next_ch == Some(state_symb),
            "preprocess" => {
                let mut done = false;
                if next_ch == Some('#') {
                    let text: String = line_text.iter().collect();
                    let token: String = text
                        .strip_prefix('#')
                        .map(|t| t.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect())
                        .unwrap_or_default();
                    if token == "endif" {
                        if forward && depth == 0 {
                            done = true;
                        } else {
                            depth += 1;
                        }
                    } else if token == "if" {
                        if !forward && depth == 0 {
                            done = true;
                        } else {
                            depth -= 1;
                        }
                    }
                    if !done && token == "else" && depth == 0 {
                        done = true;
                    }
                }
                done
            }
            _ => false,
        };
        if complete {
            cur.line = line;
            cur.ch = index;
            repeat -= 1;
        }
    }
    if next_ch.is_some() || cur_move_through {
        return Some(Pos::new(line, index));
    }
    Some(cur)
}

/// The adapter's `findMatchingBracket(pos)` on plain text (`matchBrackets` without a syntax
/// tree): the offset of the bracket matching the one at `at`.
pub(crate) fn find_matching_bracket(text: &str, at: usize) -> Option<usize> {
    const MAX_SCAN: usize = 10_000;
    let ch = text[at..].chars().next()?;
    let (open, close, forward) = match ch {
        '(' => ('(', ')', true),
        '[' => ('[', ']', true),
        '{' => ('{', '}', true),
        ')' => ('(', ')', false),
        ']' => ('[', ']', false),
        '}' => ('{', '}', false),
        _ => return None,
    };
    let mut depth = 0i64;
    let mut scanned = 0;
    if forward {
        for (i, c) in text[at..].char_indices() {
            scanned += 1;
            if scanned > MAX_SCAN {
                return None;
            }
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
                if depth == 0 {
                    return Some(at + i);
                }
            }
        }
    } else {
        let end = at + ch.len_utf8();
        for (i, c) in text[..end].char_indices().rev() {
            scanned += 1;
            if scanned > MAX_SCAN {
                return None;
            }
            if c == close {
                depth += 1;
            } else if c == open {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
    }
    None
}

/// `scrollToCursor`'s positions.
pub(crate) fn scroll_position(name: &str) -> ScrollTo {
    match name {
        "center" => ScrollTo::Center,
        "bottom" => ScrollTo::Bottom,
        _ => ScrollTo::Top,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_brackets_nest() {
        let text = "f(a, (b + c)) [x]";
        assert_eq!(find_matching_bracket(text, 1), Some(12));
        assert_eq!(find_matching_bracket(text, 12), Some(1));
        assert_eq!(find_matching_bracket(text, 14), Some(16));
        assert_eq!(find_matching_bracket(text, 0), None);
    }

    #[test]
    fn char_index_in_line_searches_past_the_cursor() {
        let line: Vec<char> = "foo bar baz".chars().collect();
        assert_eq!(char_idx_in_line(4, &line, &['a'], true), Some(5));
        assert_eq!(char_idx_in_line(4, &line, &['o'], false), Some(2));
        assert_eq!(char_idx_in_line(0, &line, &['f'], false), Some(0));
        assert_eq!(char_idx_in_line(4, &line, &['q'], true), None);
    }
}
