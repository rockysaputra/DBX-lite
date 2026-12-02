//! The CodeMirror 5 document API codemirror-vim runs on (`cm_adapter.ts`): `{line, ch}`
//! positions, `getLine`, `getRange`, `replaceRange`, the selection list and `setCursor`.
//!
//! `ch` counts characters inside a line (CodeMirror counts UTF-16 units; the same outside the
//! astral planes). Offsets are bytes into the raw text, where `\r\n`, `\r` and `\n` all end a line
//! ([`Lines`]): text read back is `\n`-separated as CodeMirror's is, and a `\n` written becomes the
//! document's own line break.

use std::ops::Range;

use crate::editor::commands::{line_break_for, Lines, Sel, Selection};

/// `Infinity` / `Number.MAX_VALUE` as a column or line.
pub const INF: i64 = i64::MAX / 4;

/// `new Pos(line, ch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pos {
    pub line: i64,
    pub ch: i64,
}

impl Pos {
    pub const fn new(line: i64, ch: i64) -> Self {
        Pos { line, ch }
    }
}

/// `cursorIsBefore`.
pub fn is_before(a: Pos, b: Pos) -> bool {
    a.line < b.line || (a.line == b.line && a.ch < b.ch)
}

/// `cursorMin`.
pub fn pos_min(a: Pos, b: Pos) -> Pos {
    if is_before(a, b) {
        a
    } else {
        b
    }
}

/// `cursorMax`.
pub fn pos_max(a: Pos, b: Pos) -> Pos {
    if is_before(a, b) {
        b
    } else {
        a
    }
}

/// `cursorIsBetween(a, b, c)`: `a < b < c`.
pub fn is_between(a: Pos, b: Pos, c: Pos) -> bool {
    is_before(a, b) && is_before(b, c)
}

/// `offsetCursor`.
pub fn offset(p: Pos, line: i64, ch: i64) -> Pos {
    Pos::new(p.line + line, p.ch + ch)
}

/// One change of a change set, in the coordinates of the document before the set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub from: usize,
    pub to: usize,
    pub text: String,
}

/// `ChangeDesc.mapPos(pos, assoc, mode)` for one sorted, non-overlapping change set. `track_del`
/// is `MapMode.TrackDel`: a position strictly inside a deleted range maps to `None`.
pub fn map_pos(changes: &[Change], pos: usize, assoc: i8, track_del: bool) -> Option<usize> {
    let mut delta: isize = 0;
    for c in changes {
        let len = c.to - c.from;
        let ins = c.text.len() as isize;
        if pos < c.from {
            break;
        }
        if len == 0 {
            if pos == c.from {
                return Some(if assoc < 0 {
                    (c.from as isize + delta) as usize
                } else {
                    (c.from as isize + delta + ins) as usize
                });
            }
        } else if pos < c.to || pos == c.from {
            if track_del && c.from < pos && pos < c.to {
                return None;
            }
            let base = c.from as isize + delta;
            return Some(if pos == c.from || assoc < 0 { base as usize } else { (base + ins) as usize });
        }
        delta += ins - len as isize;
    }
    Some((pos as isize + delta) as usize)
}

/// The document and its selection.
#[derive(Debug, Clone)]
pub struct Doc {
    text: String,
    lines: Lines,
    brk: &'static str,
    selection: Selection,
    /// `$lastChangeEndOffset`: where the last change ended (`getLastEditEnd`, the `.` mark).
    last_change_end: usize,
    /// Every change set applied since the document was made, in order.
    log: Vec<Vec<Change>>,
}

impl Doc {
    pub fn new(text: impl Into<String>, selection: Selection) -> Self {
        let text = text.into();
        let lines = Lines::new(&text);
        let brk = line_break_for(&text);
        let mut doc = Doc { text, lines, brk, selection, last_change_end: 0, log: Vec::new() };
        doc.selection = doc.clip_selection(doc.selection.clone());
        doc
    }

    pub fn cursor_at(text: impl Into<String>, at: usize) -> Self {
        Self::new(text, Selection::cursor(at))
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Replaces the whole text (an undo or redo from the host); the selection is clipped.
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_string();
        self.lines = Lines::new(&self.text);
        self.brk = line_break_for(&self.text);
        let sel = self.selection.clone();
        self.selection = self.clip_selection(sel);
    }

    /// The change sets applied since the document was made (or since [`Self::take_log`]).
    pub fn take_log(&mut self) -> Vec<Vec<Change>> {
        std::mem::take(&mut self.log)
    }

    pub fn last_change_end(&self) -> usize {
        self.last_change_end
    }

    pub fn set_last_change_end(&mut self, at: usize) {
        self.last_change_end = at.min(self.text.len());
    }

    // ---------------------------------------------------------------- lines

    pub fn first_line(&self) -> i64 {
        0
    }

    pub fn last_line(&self) -> i64 {
        self.lines.count() as i64 - 1
    }

    pub fn line_count(&self) -> i64 {
        self.lines.count() as i64
    }

    /// `getLine(row)`: `""` outside the document.
    pub fn get_line(&self, row: i64) -> &str {
        if row < 0 || row > self.last_line() {
            return "";
        }
        let row = row as usize;
        &self.text[self.lines.start(row)..self.lines.end(row)]
    }

    /// The characters of a line (`line.charAt(i)` is `chars[i]`).
    pub fn line_chars(&self, row: i64) -> Vec<char> {
        self.get_line(row).chars().collect()
    }

    /// `lineLength(cm, row)`.
    pub fn line_len(&self, row: i64) -> i64 {
        self.get_line(row).chars().count() as i64
    }

    /// `isLine(cm, line)`.
    pub fn is_line(&self, row: i64) -> bool {
        row >= 0 && row <= self.last_line()
    }

    /// The byte offset where `row` starts.
    pub fn line_start(&self, row: i64) -> usize {
        self.lines.start(row.clamp(0, self.last_line()) as usize)
    }

    // ---------------------------------------------------------------- positions

    /// `indexFromPos`: the line and column are clamped into the document.
    pub fn index_from_pos(&self, pos: Pos) -> usize {
        let (row, ch) = if pos.line < 0 {
            (0, 0)
        } else if pos.line > self.last_line() {
            (self.last_line(), INF)
        } else {
            (pos.line, pos.ch)
        };
        let row = row as usize;
        let start = self.lines.start(row);
        let line = &self.text[start..self.lines.end(row)];
        let ch = ch.max(0) as usize;
        start + line.char_indices().nth(ch).map_or(line.len(), |(i, _)| i)
    }

    /// `posFromIndex`.
    pub fn pos_from_index(&self, offset: usize) -> Pos {
        let offset = offset.min(self.text.len());
        let row = self.lines.line_at(offset);
        let start = self.lines.start(row);
        let end = self.lines.end(row);
        let at = offset.min(end);
        Pos::new(row as i64, self.text[start..at].chars().count() as i64)
    }

    /// `clipPos`.
    pub fn clip_pos(&self, pos: Pos) -> Pos {
        self.pos_from_index(self.index_from_pos(pos))
    }

    /// `getRange(s, e)`, with every line break as `\n`.
    pub fn get_range(&self, s: Pos, e: Pos) -> String {
        let (from, to) = (self.index_from_pos(s), self.index_from_pos(e));
        if from >= to {
            return String::new();
        }
        self.slice(from, to)
    }

    /// The text between two offsets, with every line break as `\n`.
    pub fn slice(&self, from: usize, to: usize) -> String {
        let s = &self.text[from.min(self.text.len())..to.min(self.text.len())];
        if s.contains('\r') {
            s.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            s.to_string()
        }
    }

    // ---------------------------------------------------------------- changes

    /// Applies one change set (sorted, non-overlapping) and maps the selection through it
    /// (`EditorSelection.map(changes)`, assoc -1). `\n` in the inserted text becomes the document's
    /// line break. Returns the change set in raw offsets.
    pub fn apply(&mut self, mut changes: Vec<Change>) -> Vec<Change> {
        changes.retain(|c| !(c.from == c.to && c.text.is_empty()));
        if changes.is_empty() {
            return changes;
        }
        changes.sort_by_key(|c| c.from);
        if self.brk != "\n" {
            for c in &mut changes {
                if c.text.contains('\n') {
                    c.text = c.text.replace('\n', self.brk);
                }
            }
        }
        let mut out = String::with_capacity(self.text.len());
        let mut at = 0;
        for c in &changes {
            out.push_str(&self.text[at..c.from]);
            out.push_str(&c.text);
            at = c.to;
        }
        out.push_str(&self.text[at..]);
        let ranges: Vec<Sel> = self
            .selection
            .ranges
            .iter()
            .map(|r| {
                if r.is_empty() {
                    Sel::cursor(map_pos(&changes, r.head, -1, false).unwrap_or(0))
                } else {
                    let from = map_pos(&changes, r.from(), 1, false).unwrap_or(0);
                    let to = map_pos(&changes, r.to(), -1, false).unwrap_or(0);
                    let (from, to) = (from.min(to), from.max(to));
                    if r.is_inverted() {
                        Sel::new(to, from)
                    } else {
                        Sel::new(from, to)
                    }
                }
            })
            .collect();
        let last = changes.last().expect("non-empty");
        let end = map_pos(&changes, last.from, -1, false).unwrap_or(0) + last.text.len();
        self.text = out;
        self.lines = Lines::new(&self.text);
        self.last_change_end = end.min(self.text.len());
        self.selection = Selection::create(ranges, self.selection.main);
        self.log.push(changes.clone());
        changes
    }

    /// `replaceRange(text, s, e)`.
    pub fn replace_range(&mut self, text: &str, s: Pos, e: Pos) -> Vec<Change> {
        let (a, b) = (self.index_from_pos(s), self.index_from_pos(e));
        self.apply(vec![Change { from: a.min(b), to: a.max(b), text: text.to_string() }])
    }

    /// Replaces a byte range.
    pub fn replace_bytes(&mut self, range: Range<usize>, text: &str) -> Vec<Change> {
        self.apply(vec![Change { from: range.start, to: range.end, text: text.to_string() }])
    }

    // ---------------------------------------------------------------- selection

    fn clip_selection(&self, selection: Selection) -> Selection {
        let len = self.text.len();
        let clip = |o: usize| {
            let o = o.min(len);
            let mut o = o;
            while !self.text.is_char_boundary(o) {
                o -= 1;
            }
            o
        };
        let ranges = selection.ranges.iter().map(|r| Sel::new(clip(r.anchor), clip(r.head))).collect();
        Selection::create(ranges, selection.main)
    }

    /// Replaces the selection (offsets are clipped into the document).
    pub fn set_selection_raw(&mut self, selection: Selection) {
        self.selection = self.clip_selection(selection);
    }

    /// `listSelections()`.
    pub fn list_selections(&self) -> Vec<(Pos, Pos)> {
        self.selection.ranges.iter().map(|r| (self.pos_from_index(r.anchor), self.pos_from_index(r.head))).collect()
    }

    pub fn primary_index(&self) -> usize {
        self.selection.main
    }

    /// `setSelections(ranges, primIndex)`.
    pub fn set_selections(&mut self, ranges: &[(Pos, Pos)], primary: usize) {
        if ranges.is_empty() {
            return;
        }
        let sels = ranges.iter().map(|(a, h)| Sel::new(self.index_from_pos(*a), self.index_from_pos(*h))).collect();
        self.selection = Selection::create(sels, primary);
    }

    /// `setSelection(anchor, head)`.
    pub fn set_selection(&mut self, anchor: Pos, head: Pos) {
        self.set_selections(&[(anchor, head)], 0);
    }

    /// `setCursor(pos)`.
    pub fn set_cursor(&mut self, pos: Pos) {
        let at = self.index_from_pos(pos);
        self.selection = Selection::cursor(at);
    }

    /// `getCursor('head')`.
    pub fn head(&self) -> Pos {
        self.pos_from_index(self.selection.main_range().head)
    }

    /// `getCursor('anchor')`.
    pub fn anchor(&self) -> Pos {
        self.pos_from_index(self.selection.main_range().anchor)
    }

    /// `getCursor('start')`.
    pub fn start(&self) -> Pos {
        self.pos_from_index(self.selection.main_range().from())
    }

    /// `getCursor('end')`.
    pub fn end(&self) -> Pos {
        self.pos_from_index(self.selection.main_range().to())
    }

    /// `somethingSelected()`.
    pub fn something_selected(&self) -> bool {
        self.selection.ranges.iter().any(|r| !r.is_empty())
    }

    /// `getSelections()`.
    pub fn get_selections(&self) -> Vec<String> {
        self.selection.ranges.iter().map(|r| self.slice(r.from(), r.to())).collect()
    }

    /// `getSelection()`: the ranges joined with `\n`.
    pub fn get_selection(&self) -> String {
        self.get_selections().join("\n")
    }

    /// `replaceSelections(texts)`: every range gets its text; the selection is mapped.
    pub fn replace_selections(&mut self, texts: &[String]) -> Vec<Change> {
        let changes = self
            .selection
            .ranges
            .iter()
            .enumerate()
            .map(|(i, r)| Change { from: r.from(), to: r.to(), text: texts.get(i).cloned().unwrap_or_default() })
            .collect();
        self.apply(changes)
    }

    /// `replaceSelection(text)` (`state.replaceSelection`): every range becomes `text` with the
    /// cursor after it.
    pub fn replace_selection(&mut self, text: &str) -> Vec<Change> {
        let ranges: Vec<(usize, usize)> = self.selection.ranges.iter().map(|r| (r.from(), r.to())).collect();
        let main = self.selection.main;
        let changes: Vec<Change> =
            ranges.iter().map(|&(from, to)| Change { from, to, text: text.to_string() }).collect();
        let applied = self.apply(changes);
        let mut delta: isize = 0;
        let mut cursors = Vec::with_capacity(applied.len());
        for c in &applied {
            let at = (c.from as isize + delta) as usize + c.text.len();
            cursors.push(Sel::cursor(at));
            delta += c.text.len() as isize - (c.to - c.from) as isize;
        }
        if !cursors.is_empty() {
            self.selection = Selection::create(cursors, main);
        }
        applied
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_round_trip_over_crlf() {
        let doc = Doc::cursor_at("ab\r\ncd\ne", 0);
        assert_eq!(doc.line_count(), 3);
        assert_eq!(doc.get_line(1), "cd");
        assert_eq!(doc.index_from_pos(Pos::new(1, 1)), 5);
        assert_eq!(doc.pos_from_index(5), Pos::new(1, 1));
        assert_eq!(doc.get_range(Pos::new(0, 1), Pos::new(1, 1)), "b\nc");
        assert_eq!(doc.index_from_pos(Pos::new(9, 0)), doc.len());
    }

    #[test]
    fn inserted_line_breaks_follow_the_document() {
        let mut doc = Doc::cursor_at("ab\r\ncd", 0);
        doc.replace_range("x\ny", Pos::new(0, 1), Pos::new(0, 1));
        assert_eq!(doc.text(), "ax\r\nyb\r\ncd");
    }

    #[test]
    fn map_pos_follows_codemirror() {
        let ins = [Change { from: 4, to: 4, text: "xy".into() }];
        assert_eq!(map_pos(&ins, 4, -1, false), Some(4));
        assert_eq!(map_pos(&ins, 4, 1, false), Some(6));
        let del = [Change { from: 2, to: 6, text: String::new() }];
        assert_eq!(map_pos(&del, 4, 1, true), None);
        assert_eq!(map_pos(&del, 2, 1, true), Some(2));
        assert_eq!(map_pos(&del, 6, -1, true), Some(2));
        assert_eq!(map_pos(&del, 9, -1, true), Some(5));
    }
}
