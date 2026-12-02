//! The line commands: `joinLines` (`queryEditorJoinLines.ts`), `duplicateLine` / `copyLineUp` /
//! `copyLineDown` / `deleteLine` / `moveLineUp` / `moveLineDown` / `indentMore` / `indentLess`
//! (`@codemirror/commands`), `insertLineBelow` (QE:1140) and Delete empty lines
//! (`queryEditorTextEdits.ts` `blankLineDeletionChanges`).

use super::{leading_space_len, line_break_for, trailing_space_len, CommandResult, Edit, Lines, Sel, Selection};
use crate::sql::tokens::is_js_space;

/// CodeMirror's default `tabSize` (QE sets none).
pub const TAB_SIZE: usize = 4;

/// `countColumn(text, tabSize)`.
pub fn count_column(text: &str, tab_size: usize) -> usize {
    text.chars().fold(0, |n, c| if c == '\t' { n + tab_size - n % tab_size } else { n + 1 })
}

/// `findColumn(text, col, tabSize)`: the offset where `col` is reached, or the line end.
fn find_column(text: &str, col: usize, tab_size: usize) -> usize {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        if n >= col {
            return i;
        }
        n += if c == '\t' { tab_size - n % tab_size } else { 1 };
    }
    text.len()
}

/// `indentString(state, cols)` for an `indentUnit`.
fn indent_string(unit: &str, cols: usize, tab_size: usize) -> String {
    let mut cols = cols;
    let mut out = String::new();
    let mut ch = unit.chars().next().unwrap_or(' ');
    if ch == '\t' {
        while cols >= tab_size {
            out.push('\t');
            cols -= tab_size;
        }
        ch = ' ';
    }
    out.extend(std::iter::repeat_n(ch, cols));
    out
}

/// `getIndentUnit(state)`.
fn indent_unit_columns(unit: &str, tab_size: usize) -> usize {
    if unit.starts_with('\t') {
        tab_size * unit.chars().count()
    } else {
        unit.chars().count()
    }
}

fn text_of<'a>(doc: &'a str, ix: &Lines, line: usize) -> &'a str {
    &doc[ix.start(line)..ix.end(line)]
}

// ---------------------------------------------------------------- joinLines

struct Span {
    from: usize,
    to: usize,
}

/// `selectedLineSpans`, as 1-based line numbers.
fn selected_line_spans(ix: &Lines, selection: &Selection) -> Vec<Span> {
    let mut spans: Vec<Span> = Vec::new();
    for range in &selection.ranges {
        let from = ix.line_at(range.from()) + 1;
        let mut to = ix.line_at(range.to()) + 1;
        if from == to {
            if to == ix.count() {
                continue;
            }
            to += 1;
        }
        match spans.last_mut() {
            Some(previous) if from <= previous.to => previous.to = previous.to.max(to),
            _ => spans.push(Span { from, to }),
        }
    }
    spans
}

fn first_content_offset(text: &str) -> Option<usize> {
    text.char_indices().find(|(_, c)| !is_js_space(*c)).map(|(i, _)| i)
}

/// `joinQueryEditorLines`.
pub fn join_lines(doc: &str, selection: &Selection) -> Option<CommandResult> {
    let ix = Lines::new(doc);
    let mut edits = Vec::new();
    for span in selected_line_spans(&ix, selection) {
        let line = |number: usize| number - 1;
        let first = line(span.from);
        let first_text = text_of(doc, &ix, first);
        let mut has_content = first_content_offset(first_text).is_some();
        let content_end = |l: usize| ix.end(l) - trailing_space_len(text_of(doc, &ix, l));
        let mut separator_from = if has_content { content_end(first) } else { ix.start(first) };
        let mut last_content_line = if has_content { span.from } else { 0 };
        for number in span.from + 1..=span.to {
            let l = line(number);
            let Some(offset) = first_content_offset(text_of(doc, &ix, l)) else { continue };
            edits.push(Edit::replace(separator_from..ix.start(l) + offset, if has_content { " " } else { "" }));
            has_content = true;
            separator_from = content_end(l);
            last_content_line = number;
        }
        if last_content_line < span.to {
            let last = line(span.to);
            if separator_from < ix.end(last) {
                edits.push(Edit::delete(separator_from..ix.end(last)));
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    Some(CommandResult::mapped(edits, selection, -1))
}

// ---------------------------------------------------------------- line blocks

struct Block {
    /// First and last line (0-based) of the block.
    first: usize,
    last: usize,
    ranges: Vec<Sel>,
}

/// `selectedLineBlocks`.
fn selected_line_blocks(ix: &Lines, selection: &Selection) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    // 1-based line numbers, as CodeMirror's `upto`.
    let mut upto: isize = -1;
    for range in &selection.ranges {
        let start = ix.line_at(range.from());
        let mut end = ix.line_at(range.to());
        if !range.is_empty() && range.to() == ix.start(end) {
            end = ix.line_at(range.to() - 1);
        }
        if upto >= start as isize + 1 {
            if let Some(prev) = blocks.last_mut() {
                prev.last = end;
                prev.ranges.push(*range);
            }
        } else {
            blocks.push(Block { first: start, last: end, ranges: vec![*range] });
        }
        upto = end as isize + 2;
    }
    blocks
}

/// `moveLineUp` / `moveLineDown`.
pub fn move_line(doc: &str, selection: &Selection, forward: bool) -> Option<CommandResult> {
    let ix = Lines::new(doc);
    let lb = line_break_for(doc);
    let mut edits = Vec::new();
    let mut ranges = Vec::new();
    for block in selected_line_blocks(&ix, selection) {
        let (block_from, block_to) = (ix.start(block.first), ix.end(block.last));
        if if forward { block_to == doc.len() } else { block_from == 0 } {
            continue;
        }
        let next = if forward { block.last + 1 } else { block.first - 1 };
        let next_text = text_of(doc, &ix, next);
        let size = next_text.len() + lb.len();
        if forward {
            edits.push(Edit::delete(block_to..ix.end(next)));
            edits.push(Edit::insert(block_from, format!("{next_text}{lb}")));
            for r in &block.ranges {
                ranges.push(Sel::new((r.anchor + size).min(doc.len()), (r.head + size).min(doc.len())));
            }
        } else {
            edits.push(Edit::delete(ix.start(next)..block_from));
            edits.push(Edit::insert(block_to, format!("{lb}{next_text}")));
            for r in &block.ranges {
                ranges.push(Sel::new(r.anchor - size, r.head - size));
            }
        }
    }
    if edits.is_empty() {
        return None;
    }
    Some(CommandResult { edits: super::sorted(edits), selection: Selection::create(ranges, selection.main) })
}

/// `copyLineUp` / `copyLineDown` (`duplicateLine` is `copyLineDown`).
pub fn copy_line(doc: &str, selection: &Selection, forward: bool) -> CommandResult {
    let ix = Lines::new(doc);
    let lb = line_break_for(doc);
    let mut edits = Vec::new();
    for block in selected_line_blocks(&ix, selection) {
        let (from, to) = (ix.start(block.first), ix.end(block.last));
        if forward {
            edits.push(Edit::insert(from, format!("{}{lb}", &doc[from..to])));
        } else {
            edits.push(Edit::insert(to, format!("{lb}{}", &doc[from..to])));
        }
    }
    CommandResult::mapped(edits, selection, if forward { 1 } else { -1 })
}

/// `deleteLine`. The caret goes where `view.moveVertically(range, true)` puts it; without a view
/// layout that is the same column on the next line (tabs at [`TAB_SIZE`]), or the document end
/// past the last line.
pub fn delete_line(doc: &str, selection: &Selection) -> CommandResult {
    let ix = Lines::new(doc);
    let mut edits = Vec::new();
    for block in selected_line_blocks(&ix, selection) {
        let (mut from, mut to) = (ix.start(block.first), ix.end(block.last));
        if from > 0 {
            from = ix.end(block.first - 1);
        } else if to < doc.len() {
            to = ix.next_start(block.last);
        }
        edits.push(Edit::replace(from..to, ""));
    }
    let edits = super::sorted(edits);
    let moved: Vec<Sel> = selection
        .ranges
        .iter()
        .map(|range| {
            let line = ix.line_at(range.head);
            let column = count_column(&doc[ix.start(line)..range.head], TAB_SIZE);
            if line + 1 >= ix.count() {
                return Sel::cursor(doc.len());
            }
            let next = line + 1;
            Sel::cursor(ix.start(next) + find_column(text_of(doc, &ix, next), column, TAB_SIZE))
        })
        .collect();
    let selection = Selection::create(moved, selection.main).map(&edits, -1);
    CommandResult { edits, selection }
}

// ---------------------------------------------------------------- indent

/// `changeBySelectedLine` with `f(line_from, line_text)` returning the line's edits.
fn change_by_selected_line(
    doc: &str,
    selection: &Selection,
    mut f: impl FnMut(usize, &str) -> Vec<Edit>,
) -> CommandResult {
    let ix = Lines::new(doc);
    let mut all: Vec<Edit> = Vec::new();
    let mut ranges = Vec::new();
    let mut at_line: isize = -1;
    for range in &selection.ranges {
        let mut own: Vec<Edit> = Vec::new();
        let mut pos = range.from();
        while pos <= range.to() {
            let line = ix.line_at(pos);
            if line as isize > at_line && (range.is_empty() || range.to() > ix.start(line)) {
                own.extend(f(ix.start(line), text_of(doc, &ix, line)));
                at_line = line as isize;
            }
            pos = ix.after(line);
        }
        let own = super::sorted(own);
        let delta: isize = all.iter().map(|e| e.text.len() as isize - e.range.len() as isize).sum();
        let shift = |p: usize| (super::map_pos(&own, p, 1) as isize + delta) as usize;
        ranges.push(Sel::new(shift(range.anchor), shift(range.head)));
        all.extend(own);
    }
    CommandResult { edits: super::sorted(all), selection: Selection::create(ranges, selection.main) }
}

/// `indentMore`: one `indentUnit` at the start of every selected line.
pub fn indent_more(doc: &str, selection: &Selection, indent_unit: &str) -> CommandResult {
    change_by_selected_line(doc, selection, |from, _| vec![Edit::insert(from, indent_unit)])
}

/// `indentLess`: one `indentUnit` of indentation off every selected line.
pub fn indent_less(doc: &str, selection: &Selection, indent_unit: &str) -> CommandResult {
    change_by_selected_line(doc, selection, |from, text| {
        let space = &text[..leading_space_len(text)];
        if space.is_empty() {
            return Vec::new();
        }
        let col = count_column(space, TAB_SIZE);
        let insert =
            indent_string(indent_unit, col.saturating_sub(indent_unit_columns(indent_unit, TAB_SIZE)), TAB_SIZE);
        let keep = space.bytes().zip(insert.bytes()).take_while(|(a, b)| a == b).count();
        vec![Edit::replace(from + keep..from + space.len(), &insert[keep..])]
    })
}

// ---------------------------------------------------------------- insertLineBelow

/// `insertLineBelow` (QE:1140): a new line below the main caret's line with its indentation.
pub fn insert_line_below(doc: &str, selection: &Selection) -> CommandResult {
    let ix = Lines::new(doc);
    let line = ix.line_at(selection.main_range().head);
    let text = text_of(doc, &ix, line);
    let insertion = format!("{}{}", line_break_for(doc), &text[..leading_space_len(text)]);
    let cursor = ix.end(line) + insertion.len();
    CommandResult { edits: vec![Edit::insert(ix.end(line), insertion)], selection: Selection::cursor(cursor) }
}

// ---------------------------------------------------------------- deleteEmptyLines

/// `blankLineDeletionChanges(doc, selection.main)`.
pub fn blank_line_deletion_changes(doc: &str, main: Sel) -> Vec<Edit> {
    if doc.is_empty() {
        return Vec::new();
    }
    let ix = Lines::new(doc);
    let has_selection = !main.is_empty();
    let first_line = if has_selection { ix.line_at(main.from()) } else { 0 };
    let last_position = if has_selection { main.from().max(main.to().saturating_sub(1)) } else { doc.len() };
    let last_line = if has_selection { ix.line_at(last_position) } else { ix.count() - 1 };
    let blank = |l: usize| text_of(doc, &ix, l).trim_matches(is_js_space).is_empty();
    let mut edits = Vec::new();
    let mut line = first_line;
    while line <= last_line {
        if !blank(line) {
            line += 1;
            continue;
        }
        let first_blank = line;
        let mut last_blank = line;
        while line < last_line {
            if !blank(line + 1) {
                break;
            }
            line += 1;
            last_blank = line;
        }
        // Prefer the following separator so non-empty lines retain their existing newline.
        if ix.end(last_blank) < doc.len() {
            edits.push(Edit::delete(ix.start(first_blank)..ix.next_start(last_blank)));
        } else if ix.start(first_blank) > 0 {
            edits.push(Edit::delete(ix.end(first_blank - 1)..ix.end(last_blank)));
        } else {
            edits.push(Edit::delete(0..doc.len()));
        }
        line += 1;
    }
    edits
}

/// Delete empty lines: the blank lines of the selection (the whole document without one).
pub fn delete_empty_lines(doc: &str, selection: &Selection) -> Option<CommandResult> {
    let edits = blank_line_deletion_changes(doc, selection.main_range());
    if edits.is_empty() {
        return None;
    }
    Some(CommandResult::mapped(edits, selection, -1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(doc: &str, result: &CommandResult) -> (String, Vec<(usize, usize)>) {
        (result.apply(doc), result.selection.pairs())
    }

    #[test]
    fn join_lines_collapses_the_indent() {
        let doc = "SELECT id,\n  name\nFROM t";
        let result = join_lines(doc, &Selection::cursor(0)).expect("handled");
        assert_eq!(result.apply(doc), "SELECT id, name\nFROM t");
    }

    #[test]
    fn duplicate_keeps_the_selection_in_the_copy() {
        let doc = "a\nb";
        assert_eq!(apply(doc, &copy_line(doc, &Selection::cursor(0), true)), ("a\na\nb".to_string(), vec![(2, 2)]));
        assert_eq!(apply(doc, &copy_line(doc, &Selection::cursor(0), false)), ("a\na\nb".to_string(), vec![(0, 0)]));
    }

    #[test]
    fn move_down_swaps_with_the_next_line() {
        let doc = "a\nb\nc";
        let result = move_line(doc, &Selection::cursor(0), true).expect("handled");
        assert_eq!(apply(doc, &result), ("b\na\nc".to_string(), vec![(2, 2)]));
        assert!(move_line(doc, &Selection::cursor(0), false).is_none());
    }

    #[test]
    fn delete_line_moves_down_one_column() {
        let doc = "abc\ndefg\nh";
        let result = delete_line(doc, &Selection::cursor(2));
        assert_eq!(apply(doc, &result), ("defg\nh".to_string(), vec![(2, 2)]));
    }

    #[test]
    fn indent_round_trip() {
        let doc = "a\nb";
        let more = indent_more(doc, &Selection::single(0, 3), "  ");
        assert_eq!(more.apply(doc), "  a\n  b");
        let less = indent_less("  a\n  b", &Selection::single(0, 7), "  ");
        assert_eq!(less.apply("  a\n  b"), "a\nb");
    }

    #[test]
    fn insert_line_below_keeps_the_indent() {
        let doc = "  a";
        let result = insert_line_below(doc, &Selection::cursor(2));
        assert_eq!(apply(doc, &result), ("  a\n  ".to_string(), vec![(6, 6)]));
    }

    #[test]
    fn blank_lines_go_with_their_separator() {
        let doc = "a\n\n\nb\nc";
        let result = delete_empty_lines(doc, &Selection::cursor(0)).expect("handled");
        assert_eq!(result.apply(doc), "a\nb\nc");
        // The empty last line goes with the separator before it (`blankLineDeletionChanges`).
        let doc = "a\n\n\nb\n";
        let result = delete_empty_lines(doc, &Selection::cursor(0)).expect("handled");
        assert_eq!(result.apply(doc), "a\nb");
    }

    #[test]
    fn crlf_lines_join_and_delete() {
        let doc = "a\r\nb\r\nc";
        let joined = join_lines(doc, &Selection::cursor(0)).expect("handled");
        assert_eq!(joined.apply(doc), "a b\r\nc");
        let deleted = delete_line(doc, &Selection::cursor(0));
        assert_eq!(deleted.apply(doc), "b\r\nc");
    }
}
