//! The editing commands QueryEditor binds from CodeMirror and DBX's own `lib/editor/*` (shortcut
//! table `QE:2287-2336`), as pure functions over the document text.
//!
//! A command reads the document and a [`Selection`] and returns `None` (CodeMirror's `false`: the
//! key goes on) or a [`CommandResult`]: edits in the coordinates of the document it read, and the
//! selection afterwards. Offsets are byte offsets (Vue uses UTF-16; the two agree on ASCII text).
//! Every command takes the whole selection, so multi-cursor documents (Task 9b) need no second
//! implementation. `\r\n`, `\r` and `\n` are all line breaks ([`Lines`]).

pub mod case;
pub mod comments;
pub mod delimited_list;
pub mod extend_selection;
pub mod in_list_paste;
pub mod lines;
pub mod occurrences;
pub mod search_query;

use std::ops::Range;

use crate::sql::tokens::is_js_space;

/// One selection range (`SelectionRange`): `anchor` stays, `head` moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    pub const fn new(anchor: usize, head: usize) -> Self {
        Sel { anchor, head }
    }

    pub const fn cursor(at: usize) -> Self {
        Sel { anchor: at, head: at }
    }

    pub fn from(self) -> usize {
        self.anchor.min(self.head)
    }

    pub fn to(self) -> usize {
        self.anchor.max(self.head)
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    pub fn range(self) -> Range<usize> {
        self.from()..self.to()
    }

    /// `anchor > head`.
    pub fn is_inverted(self) -> bool {
        self.anchor > self.head
    }

    /// `EditorSelection.range(from, to)` keeping `like`'s direction.
    fn with_direction(from: usize, to: usize, inverted: bool) -> Self {
        if inverted {
            Sel::new(to, from)
        } else {
            Sel::new(from, to)
        }
    }

    /// `SelectionRange.map(change, assoc)`.
    pub fn map(self, edits: &[Edit], assoc: i8) -> Sel {
        if self.is_empty() {
            return Sel::cursor(map_pos(edits, self.from(), assoc));
        }
        let from = map_pos(edits, self.from(), 1);
        let to = map_pos(edits, self.to(), -1);
        Sel::with_direction(from.min(to), from.max(to), self.is_inverted())
    }
}

/// An `EditorSelection`: ranges sorted by position without overlap, one of them the main range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub ranges: Vec<Sel>,
    pub main: usize,
}

impl Selection {
    pub fn single(anchor: usize, head: usize) -> Self {
        Selection { ranges: vec![Sel::new(anchor, head)], main: 0 }
    }

    pub fn cursor(at: usize) -> Self {
        Self::single(at, at)
    }

    /// `EditorSelection.create(ranges, main)`: sorted by position, overlapping ranges merged.
    pub fn create(ranges: Vec<Sel>, main: usize) -> Self {
        assert!(!ranges.is_empty(), "a selection needs at least one range");
        let main = main.min(ranges.len() - 1);
        let mut keyed: Vec<(Sel, bool)> = ranges.into_iter().enumerate().map(|(i, r)| (r, i == main)).collect();
        keyed.sort_by_key(|(r, _)| r.from());
        let mut out: Vec<(Sel, bool)> = Vec::with_capacity(keyed.len());
        for (range, is_main) in keyed {
            if let Some((prev, prev_main)) = out.last_mut() {
                let overlaps = if range.is_empty() { range.from() <= prev.to() } else { range.from() < prev.to() };
                if overlaps {
                    let (from, to) = (prev.from(), range.to().max(prev.to()));
                    *prev = Sel::with_direction(from, to, range.anchor > range.head);
                    *prev_main |= is_main;
                    continue;
                }
            }
            out.push((range, is_main));
        }
        let main = out.iter().position(|(_, m)| *m).unwrap_or(0);
        Selection { ranges: out.into_iter().map(|(r, _)| r).collect(), main }
    }

    pub fn main_range(&self) -> Sel {
        self.ranges[self.main]
    }

    /// `selection.map(changes, assoc)`.
    pub fn map(&self, edits: &[Edit], assoc: i8) -> Selection {
        if edits.is_empty() {
            return self.clone();
        }
        Selection::create(self.ranges.iter().map(|r| r.map(edits, assoc)).collect(), self.main)
    }

    /// `[[anchor, head], …]` for the fixtures.
    pub fn pairs(&self) -> Vec<(usize, usize)> {
        self.ranges.iter().map(|r| (r.anchor, r.head)).collect()
    }
}

/// One change in the coordinates of the document the command read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

impl Edit {
    pub fn replace(range: Range<usize>, text: impl Into<String>) -> Self {
        Edit { range, text: text.into() }
    }

    pub fn insert(at: usize, text: impl Into<String>) -> Self {
        Edit { range: at..at, text: text.into() }
    }

    pub fn delete(range: Range<usize>) -> Self {
        Edit { range, text: String::new() }
    }
}

/// What a command did. `None` from a command is "not handled".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub edits: Vec<Edit>,
    pub selection: Selection,
}

impl CommandResult {
    /// The edits with the selection mapped through them (`assoc` as the CodeMirror command uses).
    pub fn mapped(edits: Vec<Edit>, selection: &Selection, assoc: i8) -> Self {
        let edits = sorted(edits);
        let selection = selection.map(&edits, assoc);
        CommandResult { edits, selection }
    }

    /// The document after the edits.
    pub fn apply(&self, doc: &str) -> String {
        apply_edits(doc, &self.edits)
    }
}

/// The edits in document order. Edits are concurrent (all in the coordinates of the original
/// document), like a CodeMirror `ChangeSet.of` array; equal starts keep their given order.
pub fn sorted(mut edits: Vec<Edit>) -> Vec<Edit> {
    edits.retain(|e| !(e.range.is_empty() && e.text.is_empty()));
    edits.sort_by_key(|e| e.range.start);
    edits
}

/// `changes.apply(doc)` for sorted, non-overlapping edits.
pub fn apply_edits(doc: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(doc.len());
    let mut at = 0;
    for edit in edits {
        let start = edit.range.start.max(at);
        out.push_str(&doc[at..start]);
        out.push_str(&edit.text);
        at = edit.range.end.max(start);
    }
    out.push_str(&doc[at..]);
    out
}

/// `ChangeSet.mapPos(pos, assoc)`.
pub fn map_pos(edits: &[Edit], pos: usize, assoc: i8) -> usize {
    let (mut pos_a, mut pos_b) = (0usize, 0usize);
    for edit in edits {
        if edit.range.start > pos_a {
            if edit.range.start > pos {
                return pos_b + (pos - pos_a);
            }
            pos_b += edit.range.start - pos_a;
            pos_a = edit.range.start;
        }
        let len = edit.range.end - edit.range.start;
        let end_a = edit.range.end;
        if end_a > pos || (end_a == pos && assoc < 0 && len == 0) {
            return if pos == pos_a || assoc < 0 { pos_b } else { pos_b + edit.text.len() };
        }
        pos_b += edit.text.len();
        pos_a = end_a;
    }
    pos_b + pos.saturating_sub(pos_a)
}

// ---------------------------------------------------------------- lines

/// The line structure of a document (`Text.lineAt` / `line(n)`): `\r\n`, `\r` and `\n` end a
/// line. Offsets are into the raw text; `end(i)` is before the line break (`line.to`).
#[derive(Debug, Clone)]
pub struct Lines {
    starts: Vec<usize>,
    ends: Vec<usize>,
    len: usize,
}

impl Lines {
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let mut starts = vec![0];
        let mut ends = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => {
                    ends.push(i);
                    starts.push(i + 1);
                    i += 1;
                }
                b'\r' => {
                    ends.push(i);
                    i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                    starts.push(i);
                }
                _ => i += 1,
            }
        }
        ends.push(bytes.len());
        Lines { starts, ends, len: bytes.len() }
    }

    pub fn count(&self) -> usize {
        self.starts.len()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 0-based line holding `pos` (`doc.lineAt`).
    pub fn line_at(&self, pos: usize) -> usize {
        self.starts.partition_point(|&start| start <= pos).saturating_sub(1)
    }

    /// `line.from`.
    pub fn start(&self, line: usize) -> usize {
        self.starts[line]
    }

    /// `line.to`, before the line break.
    pub fn end(&self, line: usize) -> usize {
        self.ends[line]
    }

    /// The offset where the next line starts (past the break); the document length for the last.
    pub fn next_start(&self, line: usize) -> usize {
        self.starts.get(line + 1).copied().unwrap_or(self.len)
    }

    /// `line.to + 1` as CodeMirror walks lines (`pos = line.to + 1`), moved past a two-byte break:
    /// the first offset that belongs to the next line, or past the end after the last line.
    pub fn after(&self, line: usize) -> usize {
        self.starts.get(line + 1).copied().unwrap_or(self.len + 1)
    }
}

/// The line break used when a command adds one (`state.lineBreak`): `"\n"`, or the document's
/// own first break when it uses `\r\n` or `\r` throughout.
pub fn line_break_for(text: &str) -> &'static str {
    match text.find(['\r', '\n']) {
        Some(i) if text[i..].starts_with("\r\n") => "\r\n",
        Some(i) if text.as_bytes()[i] == b'\r' => "\r",
        _ => "\n",
    }
}

/// CodeMirror's document text: every line break becomes `"\n"`.
pub fn normalize_line_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `state.changeByRange(f)` for edits that stay inside their own range (the case commands):
/// `f` returns a range's edits and its new range, in the coordinates of the document after those
/// edits alone. A range is moved by the edits of the ranges before it.
pub fn change_by_range(selection: &Selection, mut f: impl FnMut(Sel) -> (Vec<Edit>, Sel)) -> CommandResult {
    let mut all: Vec<Edit> = Vec::new();
    let mut ranges = Vec::with_capacity(selection.ranges.len());
    let mut delta: isize = 0;
    for range in &selection.ranges {
        let (edits, new_range) = f(*range);
        let shift = |p: usize| (p as isize + delta) as usize;
        ranges.push(Sel::new(shift(new_range.anchor), shift(new_range.head)));
        delta += edits.iter().map(|e| e.text.len() as isize - e.range.len() as isize).sum::<isize>();
        all.extend(edits);
    }
    CommandResult { edits: sorted(all), selection: Selection::create(ranges, selection.main) }
}

/// JS `/^\s*/` length on `text`.
pub fn leading_space_len(text: &str) -> usize {
    text.char_indices().find(|(_, c)| !is_js_space(*c)).map_or(text.len(), |(i, _)| i)
}

/// JS `/\s*$/` length on `text`.
pub fn trailing_space_len(text: &str) -> usize {
    text.len() - text.trim_end_matches(is_js_space).len()
}

/// Clamps `i` down onto a char boundary of `text`.
pub fn floor_boundary(text: &str, i: usize) -> usize {
    let mut i = i.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// `state.sliceDoc(from, to)` with both ends clamped to the document.
pub fn slice_doc(text: &str, from: usize, to: usize) -> &str {
    let from = floor_boundary(text, from);
    let to = floor_boundary(text, to).max(from);
    &text[from..to]
}

/// The name the registry and Vue use for a database type (`dbType`).
pub fn db_name(db: Option<dbx_core::models::connection::DatabaseType>) -> Option<&'static str> {
    db.map(dbx_core::models::connection::DatabaseType::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_on_every_break() {
        let lines = Lines::new("a\r\nbc\rd\n");
        assert_eq!(lines.count(), 4);
        assert_eq!((lines.start(1), lines.end(1)), (3, 5));
        assert_eq!((lines.start(2), lines.end(2)), (6, 7));
        assert_eq!(lines.line_at(4), 1);
        assert_eq!(lines.line_at(8), 3);
        assert_eq!(lines.next_start(0), 3);
    }

    #[test]
    fn map_pos_follows_codemirror() {
        let edits = vec![Edit::insert(1, "/* "), Edit::insert(1, " */")];
        assert_eq!(map_pos(&edits, 1, -1), 1);
        assert_eq!(map_pos(&edits, 1, 1), 7);
        assert_eq!(map_pos(&edits, 11, -1), 17);
    }

    #[test]
    fn create_merges_touching_cursors_and_overlaps() {
        let sel = Selection::create(vec![Sel::new(5, 8), Sel::new(2, 6), Sel::cursor(8)], 0);
        assert_eq!(sel.pairs(), vec![(2, 8)]);
    }

    #[test]
    fn line_break_follows_the_document() {
        assert_eq!(line_break_for("a\r\nb"), "\r\n");
        assert_eq!(line_break_for("a\rb"), "\r");
        assert_eq!(line_break_for("ab"), "\n");
    }
}
