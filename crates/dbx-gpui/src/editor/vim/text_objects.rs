//! Text objects (`a<char>` / `i<char>`: `textObjectManipulation`) and the helpers they use:
//! `expandWordUnderCursor`, `selectCompanionObject` (`scanForBracket`), `findBeginningAndEnd`,
//! `getSentence` and `expandSelection`.

use super::dispatch::Cm;
use super::doc::{is_before, offset, pos_max, pos_min, Pos};
use super::motions::{
    char_at, find_paragraph, find_word, is_non_space, is_punct, is_space, is_white_space_string, is_word_char,
    MotionResult,
};
use super::state::MotionArgs;
use super::TokenType;

/// `getHead(cm)`: a one-character selection counts from its start.
fn get_head(cm: &Cm) -> Pos {
    let mut cur = cm.doc.head();
    if cm.doc.get_selection().chars().count() == 1 {
        cur = pos_min(cur, cm.doc.anchor());
    }
    cur
}

/// `expandWordUnderCursor(cm, {inclusive, innerWord, bigWord, noSymbol, multiline}, cursor)`.
pub fn expand_word_under_cursor(
    cm: &Cm,
    inclusive: bool,
    inner_word: bool,
    big_word: bool,
    no_symbol: bool,
    multiline: bool,
    cursor: Option<Pos>,
) -> Option<(Pos, Pos)> {
    let cur = cursor.unwrap_or_else(|| get_head(cm));
    let line = cm.line_chars(cur.line);
    let mut end_line = line.clone();
    let start_line_number = cur.line;
    let mut end_line_number = start_line_number;
    let mut idx = cur.ch;
    let mut word_on_next_line = None;
    let mut test: fn(Option<char>) -> bool = if no_symbol { is_word_char } else { is_non_space };
    if inner_word && is_space(char_at(&line, idx)) {
        test = is_space;
    } else {
        while !test(char_at(&line, idx)) {
            idx += 1;
            if idx >= line.len() as i64 {
                if !multiline {
                    return None;
                }
                idx -= 1;
                word_on_next_line = find_word(cm, cur, true, big_word, true);
                break;
            }
        }
        if big_word {
            test = is_non_space;
        } else {
            test = is_word_char;
            if !test(char_at(&line, idx)) {
                test = is_punct;
            }
        }
    }
    let mut end = idx;
    let mut start = idx;
    while test(char_at(&line, start)) && start >= 0 {
        start -= 1;
    }
    start += 1;
    if let Some(word) = word_on_next_line {
        end = word.to;
        end_line_number = word.line;
        end_line = cm.line_chars(end_line_number);
        if end_line.is_empty() && end == 0 {
            end += 1;
        }
    } else {
        while test(char_at(&line, end)) && end < line.len() as i64 {
            end += 1;
        }
    }
    if inclusive {
        let word_end = end;
        let starts_with_space = cur.ch <= start && is_space(char_at(&line, cur.ch));
        if !starts_with_space {
            while is_space(char_at(&end_line, end)) && end < end_line.len() as i64 {
                end += 1;
            }
        }
        if word_end == end || starts_with_space {
            let word_start = start;
            while is_space(char_at(&line, start - 1)) && start > 0 {
                start -= 1;
            }
            if start == 0 && !starts_with_space {
                start = word_start;
            }
        }
    }
    Some((Pos::new(start_line_number, start), Pos::new(end_line_number, end)))
}

/// `textObjectManipulation`.
pub fn text_object_manipulation(cm: &mut Cm, head: Pos, args: &mut MotionArgs) -> Option<MotionResult> {
    let mut character = args.selected_character.clone().unwrap_or_default();
    if character == "b" {
        character = "(".into();
    } else if character == "B" {
        character = "{".into();
    }
    let inclusive = !args.text_object_inner;
    let mut head = head;
    let mut moved = false;
    let tmp: Option<(Pos, Pos)> = match character.as_str() {
        "(" | ")" | "{" | "}" | "[" | "]" | "<" | ">" => {
            moved = true;
            let symb = character.chars().next().expect("bracket");
            let mut tmp = select_companion_object(cm, head, symb, inclusive);
            if tmp.is_none() {
                // `getSearchCursor(/\<char>/g, head).find()`: the next such bracket.
                let at = cm.doc.index_from_pos(head);
                if let Some(i) = cm.doc.text()[at..].find(symb) {
                    let pos = cm.doc.pos_from_index(at + i);
                    tmp = select_companion_object(cm, pos, symb, inclusive);
                }
            }
            tmp
        }
        "'" | "\"" | "`" => {
            moved = true;
            Some(find_beginning_and_end(cm, head, character.chars().next().expect("quote"), inclusive))
        }
        "W" | "w" => {
            let mut repeat = if args.repeat == 0 { 1 } else { args.repeat };
            let mut tmp: Option<(Pos, Pos)> = None;
            while repeat > 0 {
                repeat -= 1;
                let big = character == "W";
                let repeated = expand_word_under_cursor(cm, inclusive, !inclusive, big, big, true, tmp.map(|t| t.1));
                if let Some(r) = repeated {
                    let start = tmp.map_or(r.0, |t| t.0);
                    tmp = Some((start, r.1));
                }
            }
            tmp
        }
        "p" => {
            let (start, mut end) = find_paragraph(cm, head, args.repeat, 0, inclusive);
            args.linewise = true;
            if cm.vim.visual_mode {
                if !cm.vim.visual_line {
                    cm.vim.visual_line = true;
                }
            } else {
                end.line -= 1;
            }
            Some((start, end))
        }
        "t" => Some((head, head)),
        "s" => {
            let content = cm.line_chars(head.line);
            if head.ch > 0 && matches!(char_at(&content, head.ch), Some('.' | '?' | '!')) {
                head.ch -= 1;
            }
            let end = get_sentence(cm, head, args.repeat, 1, inclusive);
            let mut start = get_sentence(cm, head, args.repeat, -1, inclusive);
            if is_white_space_string(char_at(&cm.line_chars(start.line), start.ch))
                && is_white_space_string(char_at(&cm.line_chars(end.line), end.ch - 1))
            {
                start = Pos::new(start.line, start.ch + 1);
            }
            Some((start, end))
        }
        _ => None,
    };
    let (start, end) = tmp?;
    if !cm.vim.visual_mode {
        return Some(MotionResult::Range(start, end));
    }
    let (a, h) = expand_selection(cm, start, end, moved);
    Some(MotionResult::Range(a, h))
}

/// `expandSelection(cm, start, end, move)`.
fn expand_selection(cm: &Cm, start: Pos, end: Pos, moved: bool) -> (Pos, Pos) {
    let mut head = if moved { start } else { cm.vim.sel_head };
    let mut anchor = if moved { start } else { cm.vim.sel_anchor };
    let (start, end) = if is_before(end, start) { (end, start) } else { (start, end) };
    if is_before(head, anchor) {
        head = pos_min(start, head);
        anchor = pos_max(anchor, end);
    } else {
        anchor = pos_min(start, anchor);
        head = pos_max(head, end);
        head = offset(head, 0, -1);
        if head.ch == -1 && head.line != cm.first_line() {
            head = Pos::new(head.line - 1, cm.line_len(head.line - 1));
        }
    }
    (anchor, head)
}

/// `scanForBracket(cm, where, dir, style, {bracketRegex})`: `None` is `null` / `false`.
fn scan_for_bracket(cm: &Cm, at: Pos, dir: i64, brackets: [char; 2]) -> Option<Pos> {
    const MAX_SCAN_LEN: usize = 10_000;
    const MAX_SCAN_LINES: i64 = 1000;
    let mut stack: Vec<char> = Vec::new();
    let line_end = if dir > 0 {
        (at.line + MAX_SCAN_LINES).min(cm.last_line() + 1)
    } else {
        (cm.first_line() - 1).max(at.line - MAX_SCAN_LINES)
    };
    let mut line_no = at.line;
    while line_no != line_end {
        let line = cm.line_chars(line_no);
        if !line.is_empty() && line.len() <= MAX_SCAN_LEN {
            let len = line.len() as i64;
            let mut pos = if dir > 0 { 0 } else { len - 1 };
            let end = if dir > 0 { len } else { -1 };
            if line_no == at.line {
                pos = at.ch - if dir < 0 { 1 } else { 0 };
            }
            while pos != end && pos >= -1 && pos <= len {
                if let Some(ch) = char_at(&line, pos) {
                    if brackets.contains(&ch) {
                        let opening = ch == brackets[0];
                        if opening == (dir > 0) {
                            stack.push(ch);
                        } else if stack.is_empty() {
                            return Some(Pos::new(line_no, pos));
                        } else {
                            stack.pop();
                        }
                    }
                }
                pos += dir;
            }
        }
        line_no += dir;
    }
    None
}

/// `selectCompanionObject(cm, head, symb, inclusive)`.
fn select_companion_object(cm: &Cm, head: Pos, symb: char, inclusive: bool) -> Option<(Pos, Pos)> {
    let brackets = match symb {
        '(' | ')' => ['(', ')'],
        '[' | ']' => ['[', ']'],
        '{' | '}' => ['{', '}'],
        _ => ['<', '>'],
    };
    let open = brackets[0];
    let cur_char = char_at(&cm.line_chars(head.line), head.ch);
    let off = if cur_char == Some(open) { 1 } else { 0 };
    let from = Pos::new(head.line, head.ch + off);
    let start_bracket = scan_for_bracket(cm, from, -1, brackets)?;
    let end_bracket = scan_for_bracket(cm, from, 1, brackets)?;
    let (mut start, mut end) = (start_bracket, end_bracket);
    if (start.line == end.line && start.ch > end.ch) || start.line > end.line {
        std::mem::swap(&mut start, &mut end);
    }
    if inclusive {
        end.ch += 1;
    } else {
        start.ch += 1;
    }
    Some((start, end))
}

/// `findBeginningAndEnd(cm, head, symb, inclusive)`.
fn find_beginning_and_end(cm: &Cm, head: Pos, symb: char, inclusive: bool) -> (Pos, Pos) {
    let mut cur = head;
    let chars = cm.line_chars(cur.line);
    let at = |i: i64| char_at(&chars, i);
    let first_index = chars.iter().position(|c| *c == symb).map_or(-1, |i| i as i64);
    let mut start: i64 = 0;
    let mut end: i64 = 0;
    if cur.ch < first_index {
        cur.ch = first_index;
    } else if first_index < cur.ch && at(cur.ch) == Some(symb) {
        let after = cm.doc.index_from_pos(offset(head, 0, 1));
        let before = cm.doc.index_from_pos(head);
        let string_after = cm.host.token_type_at(cm.doc, after) == TokenType::String;
        let string_before = cm.host.token_type_at(cm.doc, before) == TokenType::String;
        let is_string_start = string_after && !string_before;
        if !is_string_start {
            end = cur.ch;
            cur.ch -= 1;
        }
    }
    if at(cur.ch) == Some(symb) && end == 0 {
        start = cur.ch + 1;
    } else {
        let mut i = cur.ch;
        while i > -1 && start == 0 {
            if at(i) == Some(symb) {
                start = i + 1;
            }
            i -= 1;
        }
    }
    if start != 0 && end == 0 {
        let mut i = start;
        while i < chars.len() as i64 && end == 0 {
            if at(i) == Some(symb) {
                end = i;
            }
            i += 1;
        }
    }
    if start == 0 || end == 0 {
        return (cur, cur);
    }
    if inclusive {
        start -= 1;
        end += 1;
    }
    (Pos::new(cur.line, start), Pos::new(cur.line, end))
}

/// `getSentence(cm, cur, repeat, dir, inclusive)`.
fn get_sentence(cm: &Cm, cur: Pos, repeat: i64, dir: i64, inclusive: bool) -> Pos {
    struct Curr {
        line: Option<Vec<char>>,
        pos: i64,
        dir: i64,
    }
    fn next_char(curr: &mut Curr) {
        let Some(line) = curr.line.as_ref() else { return };
        if curr.pos + curr.dir < 0 || curr.pos + curr.dir >= line.len() as i64 {
            curr.line = None;
        } else {
            curr.pos += curr.dir;
        }
    }
    let is_end = |c: Option<char>| matches!(c, Some('.' | '?' | '!'));
    let forward = |ln: i64, pos: i64, dir: i64| -> (i64, i64) {
        let line = cm.line_chars(ln);
        if line.is_empty() {
            return (ln, pos);
        }
        let mut curr = Curr { line: Some(line), pos, dir };
        let mut last = curr.pos;
        next_char(&mut curr);
        while let Some(line) = curr.line.clone() {
            last = curr.pos;
            if is_end(char_at(&line, curr.pos)) {
                if !inclusive {
                    return (ln, curr.pos + 1);
                }
                next_char(&mut curr);
                while let Some(line) = curr.line.clone() {
                    if is_white_space_string(char_at(&line, curr.pos)) {
                        last = curr.pos;
                        next_char(&mut curr);
                    } else {
                        break;
                    }
                }
                return (ln, last + 1);
            }
            next_char(&mut curr);
        }
        (ln, last + 1)
    };
    let reverse = |ln: i64, pos: i64, dir: i64| -> (i64, i64) {
        let line = cm.line_chars(ln);
        if line.is_empty() {
            return (ln, pos);
        }
        let mut curr = Curr { line: Some(line.clone()), pos, dir };
        let mut last = curr.pos;
        next_char(&mut curr);
        while let Some(l) = curr.line.clone() {
            let c = char_at(&l, curr.pos);
            if !is_white_space_string(c) && !is_end(c) {
                last = curr.pos;
            } else if is_end(c) {
                if !inclusive {
                    return (ln, last);
                }
                return if is_white_space_string(char_at(&l, curr.pos + 1)) { (ln, curr.pos + 1) } else { (ln, last) };
            }
            next_char(&mut curr);
        }
        if inclusive && is_white_space_string(char_at(&line, curr.pos)) {
            (ln, curr.pos)
        } else {
            (ln, last)
        }
    };
    let mut index = (cur.line, cur.ch);
    for _ in 0..repeat.max(1) {
        index = if dir < 0 { reverse(index.0, index.1, dir) } else { forward(index.0, index.1, dir) };
    }
    Pos::new(index.0, index.1)
}
