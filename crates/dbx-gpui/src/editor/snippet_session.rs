//! Snippet tab-stop navigation, as `@codemirror/autocomplete`'s `snippet()` session does it
//! (`dist/index.js:1454-1680`, the editor applies snippet and function completions with it,
//! QE:4494 `shouldApplyCompletionAsSnippet`).
//!
//! gpui-component has no snippet support, so the session is DBX's. The model here is pure; the
//! editor ([`super::SqlEditor`]) owns one while a snippet with two or more fields is active:
//!
//! - Accepting a snippet or function item inserts the parsed text and selects the first field
//!   ([`expand`]); the session starts only when some field has an index above 0.
//! - Tab / Shift+Tab ([`SnippetSession::next`] / [`SnippetSession::prev`]) select the next /
//!   previous field. Moving to the last field ends the session (the selection still moves).
//! - Escape ends it; so does any selection outside the active field's ranges after an edit or a
//!   caret move ([`SnippetSession::selection_inside`]).
//! - Field ranges follow edits: `from` maps backwards and `to` forwards, and an edit that
//!   deletes a boundary ends the session (`FieldRange.map`, `MapMode.TrackDel`).
//!
//! The editor has one selection, so only the first range of a field is selected; CodeMirror
//! selects all of them when the state allows multiple selections (Vue's own test harness does
//! not, and its fixture records the first range).

use std::ops::Range;

use gpui_kit::component::input::{IndentInline, OutdentInline};
use gpui_kit::{Context, Window};

use super::SqlEditor;
use crate::sql::snippets::parse_snippet_with_indent;

/// A snippet inserted into a document: the text to put at `from`, the first field to select
/// and the session when there is more than one field. Ranges are absolute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    pub text: String,
    /// `fieldSelection(ranges, 0)`: `None` for a template without fields (the caret stays after
    /// the inserted text).
    pub selection: Option<Range<usize>>,
    pub session: Option<SnippetSession>,
}

/// The leading whitespace of the line holding `at` (`/^\s*/.exec(lineObj.text)`).
pub fn line_indent(doc: &str, at: usize) -> &str {
    let at = at.min(doc.len());
    let start = doc[..at].rfind('\n').map_or(0, |i| i + 1);
    let rest = &doc[start..];
    let end = rest.find(|c: char| c == '\n' || !c.is_whitespace()).unwrap_or(rest.len());
    &rest[..end]
}

/// `snippet(body)(view, completion, from, to)`: the text and fields of `body` inserted at `from`
/// of `doc`, continuation lines indented like the line at `from` plus `indent_unit` per tab.
pub fn expand(doc: &str, from: usize, body: &str, indent_unit: &str) -> Expansion {
    let parsed = parse_snippet_with_indent(body, line_indent(doc, from), indent_unit);
    let shift = |r: &Range<usize>| from + r.start..from + r.end;
    let fields: Vec<Vec<Range<usize>>> = parsed.stops.iter().map(|group| group.iter().map(shift).collect()).collect();
    let selection = fields.first().and_then(|group| group.first()).cloned();
    // `ranges.some(r => r.field > 0)`.
    let session = (fields.len() > 1).then(|| SnippetSession { fields, active: 0, finished: false });
    Expansion { text: parsed.text, selection, session }
}

/// One replaced span of the document: `start..old_end` became `new_len` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edit {
    pub start: usize,
    pub old_end: usize,
    pub new_len: usize,
}

impl Edit {
    /// The one contiguous edit that turns `old` into `new` (common prefix and suffix).
    pub fn between(old: &str, new: &str) -> Option<Edit> {
        if old == new {
            return None;
        }
        let (a, b) = (old.as_bytes(), new.as_bytes());
        let mut prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
            prefix -= 1;
        }
        let max_suffix = a.len().min(b.len()) - prefix;
        let mut suffix = a.iter().rev().zip(b.iter().rev()).take(max_suffix).take_while(|(x, y)| x == y).count();
        while !old.is_char_boundary(a.len() - suffix) || !new.is_char_boundary(b.len() - suffix) {
            suffix -= 1;
        }
        Some(Edit { start: prefix, old_end: a.len() - suffix, new_len: b.len() - suffix - prefix })
    }

    /// `ChangeSet.mapPos(pos, assoc, MapMode.TrackDel)`: `None` when the edit deleted `pos`.
    fn map(&self, pos: usize, assoc: i8) -> Option<usize> {
        let delta = self.new_len as isize - (self.old_end - self.start) as isize;
        if pos < self.start || (pos == self.start && self.start == self.old_end && assoc < 0) {
            return Some(pos);
        }
        if pos > self.old_end || (pos == self.old_end && self.start == self.old_end && assoc >= 0) {
            return Some((pos as isize + delta) as usize);
        }
        if self.start == self.old_end {
            // An insertion exactly at `pos` is handled above for both sides.
            return Some(pos);
        }
        // A replaced span: its two edges survive on their outer side only.
        if pos == self.start && assoc < 0 {
            Some(pos)
        } else if pos == self.old_end && assoc > 0 {
            Some(self.start + self.new_len)
        } else {
            None
        }
    }
}

/// `ActiveSnippet`: the fields of the inserted snippet and the one being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetSession {
    /// Fields in visit order, each with every occurrence.
    fields: Vec<Vec<Range<usize>>>,
    active: usize,
    finished: bool,
}

impl SnippetSession {
    /// The range to select for the active field (its first occurrence).
    pub fn current(&self) -> Option<Range<usize>> {
        self.fields.get(self.active).and_then(|group| group.first()).cloned()
    }

    /// `hasNextSnippetField`.
    pub fn has_next(&self) -> bool {
        !self.finished && self.active + 1 < self.fields.len()
    }

    /// `hasPrevSnippetField`.
    pub fn has_prev(&self) -> bool {
        !self.finished && self.active > 0
    }

    /// `nextSnippetField`: the range to select, `None` when there is no next field. Reaching the
    /// last field finishes the session.
    pub fn next(&mut self) -> Option<Range<usize>> {
        if !self.has_next() {
            return None;
        }
        self.active += 1;
        // `last = dir > 0 && !ranges.some(r => r.field == next + dir)`.
        self.finished = self.active + 1 >= self.fields.len();
        self.current()
    }

    /// `prevSnippetField`: the range to select, `None` at the first field.
    pub fn prev(&mut self) -> Option<Range<usize>> {
        if !self.has_prev() {
            return None;
        }
        self.active -= 1;
        self.current()
    }

    /// The session ended on its own (the last field was reached).
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// `ActiveSnippet.map(changes)`: `false` when an edit deleted a field boundary (the session
    /// ends).
    pub fn map(&mut self, edit: &Edit) -> bool {
        let mut mapped = Vec::with_capacity(self.fields.len());
        for group in &self.fields {
            let mut next = Vec::with_capacity(group.len());
            for range in group {
                let (Some(from), Some(to)) = (edit.map(range.start, -1), edit.map(range.end, 1)) else {
                    return false;
                };
                next.push(from..to);
            }
            mapped.push(next);
        }
        self.fields = mapped;
        true
    }

    /// `selectionInsideField`: the selection lies in some range of the active field.
    pub fn selection_inside(&self, selection: &Range<usize>) -> bool {
        self.fields
            .get(self.active)
            .is_some_and(|group| group.iter().any(|r| r.start <= selection.start && r.end >= selection.end))
    }
}

/// What the editor keeps while a snippet session runs: the session and the document text its
/// ranges are valid for. Edits are found by comparing that text with the current one, so the
/// session does not depend on when the input's change events arrive.
pub(super) struct ActiveSnippet {
    session: SnippetSession,
    text: String,
}

impl SqlEditor {
    /// The indent unit (`editorIndentUnit()`, QE:895): a tab or `tabWidth` spaces.
    pub(super) fn snippet_indent_unit(&self) -> String {
        self.completion.borrow().indent_unit.clone()
    }

    /// Starts the session of an accepted snippet: `replace` was replaced by `expansion.text` in
    /// `before`. The field is selected; a session follows when there is more than one field.
    /// A document that is not what the insert should have produced starts nothing.
    pub(super) fn start_snippet(
        &mut self,
        expansion: Expansion,
        before: &str,
        replace: &Range<usize>,
        cx: &mut Context<Self>,
    ) {
        self.snippet = None;
        let Some(selection) = expansion.selection.clone() else { return };
        let after = self.input.read(cx).text().to_string();
        let expected = format!("{}{}{}", &before[..replace.start], expansion.text, &before[replace.end..]);
        if after != expected {
            return;
        }
        self.input.update(cx, |input, cx| input.set_selected_range(selection, cx));
        self.snippet = expansion.session.map(|session| ActiveSnippet { session, text: after });
    }

    /// Brings the session's ranges up to the current document (`FieldRange.map`); `false` when
    /// there is no session any more.
    fn sync_snippet(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(active) = self.snippet.as_mut() else { return false };
        let text = self.input.read(cx).text().to_string();
        if text != active.text {
            let edit = Edit::between(&active.text, &text);
            active.text = text;
            if edit.is_some_and(|edit| !active.session.map(&edit)) {
                self.snippet = None;
                return false;
            }
        }
        true
    }

    /// The input changed (text or caret): ranges follow the edit, and a selection outside the
    /// active field ends the session (`snippetState.update`).
    pub(super) fn snippet_follow(&mut self, cx: &mut Context<Self>) {
        if !self.sync_snippet(cx) {
            return;
        }
        let selection = self.input.read(cx).selected_range();
        if self.snippet.as_ref().is_some_and(|active| !active.session.selection_inside(&selection)) {
            self.snippet = None;
        }
    }

    /// `nextSnippetField` / `prevSnippetField`: selects the field. `false` when no session can move.
    pub(super) fn snippet_move(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        if self.read_only || !self.sync_snippet(cx) {
            return false;
        }
        let Some(active) = self.snippet.as_mut() else { return false };
        let range = if forward { active.session.next() } else { active.session.prev() };
        let Some(range) = range else { return false };
        if active.session.is_finished() {
            self.snippet = None;
        }
        self.input.update(cx, |input, cx| input.set_selected_range(range, cx));
        true
    }

    /// `clearSnippet` (Escape). `false` when there is no session.
    pub(super) fn clear_snippet(&mut self) -> bool {
        self.snippet.take().is_some()
    }

    /// Whether a session is running (tests, and the Tab handler).
    pub fn snippet_active(&self) -> bool {
        self.snippet.is_some()
    }

    /// Tab with the Tab key not bound to `acceptCompletion` (QE:900-940 `handleTab`): the next
    /// field first, unless the completion popup is open (`handleTabWithoutAcceptingCompletion`
    /// answers false then), and otherwise `performNormalTab`.
    pub(super) fn snippet_indent(&mut self, _: &IndentInline, window: &mut Window, cx: &mut Context<Self>) {
        if self.completion_popup.is_none() && self.snippet_move(true, cx) {
            cx.stop_propagation();
            return;
        }
        if self.perform_normal_tab(window, cx) {
            cx.stop_propagation();
        }
    }

    /// `performNormalTab` (QE:928-940): with a selection, or only whitespace before the caret, the
    /// lines are indented by the configured unit (`indentMore`); otherwise the unit is inserted.
    /// The unit is `editorIndentUnit()` (`sqlFormatter.useTabs` / `tabWidth`), not gpui-base's.
    fn perform_normal_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.read_only || !self.input.read(cx).is_editable() {
            return false;
        }
        let selection = self.command_selection(cx);
        let doc = self.text(cx);
        let main = selection.main_range().range();
        let from = main.start.min(doc.len());
        let line_start = doc[..from].rfind('\n').map_or(0, |at| at + 1);
        let blank_before = doc[line_start..from].chars().all(char::is_whitespace);
        if selection.ranges.iter().any(|range| !range.is_empty()) || blank_before {
            return self
                .run_edit(window, cx, |doc, sel, _, unit| Some(super::commands::lines::indent_more(doc, sel, unit)));
        }
        let unit = self.snippet_indent_unit();
        self.input.update(cx, |input, cx| input.replace(unit, window, cx));
        true
    }

    /// Shift+Tab: the previous field, else the input's own outdent.
    pub(super) fn snippet_outdent(&mut self, _: &OutdentInline, _: &mut Window, cx: &mut Context<Self>) {
        if self.snippet_move(false, cx) {
            cx.stop_propagation();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_selects_the_first_field_and_starts_a_session_for_two() {
        let one = expand("", 0, "SELECT *\nFROM ${1:table} t", "  ");
        assert_eq!(one.text, "SELECT *\nFROM table t");
        assert_eq!(one.selection, Some(14..19));
        assert!(one.session.is_none());

        let many = expand("SELECT 1;\n", 10, "SELECT ${1:columns}\nFROM ${2:table}\nWHERE ${3:condition};", "  ");
        assert_eq!(many.selection, Some(17..24));
        let mut session = many.session.expect("three fields");
        assert_eq!(session.next(), Some(30..35));
        assert!(!session.is_finished());
        assert_eq!(session.prev(), Some(17..24));
        assert_eq!(session.next(), Some(30..35));
        assert_eq!(session.next(), Some(42..51));
        assert!(session.is_finished(), "the last field ends the session");
        assert_eq!(session.next(), None);
    }

    #[test]
    fn continuation_lines_follow_the_line_indent() {
        let expansion = expand("  sel", 2, "CASE\n  WHEN ${1:cond} THEN ${2:value}", "  ");
        assert_eq!(expansion.text, "CASE\n    WHEN cond THEN value");
        assert_eq!(expansion.selection, Some(16..20));
    }

    #[test]
    fn zero_field_is_visited_first_as_codemirror_sorts_it() {
        let expansion = expand("", 0, "END${0} ${1:a}", "  ");
        assert_eq!(expansion.selection, Some(3..3));
    }

    #[test]
    fn a_template_without_fields_selects_nothing() {
        let expansion = expand("", 0, "plain text", "  ");
        assert_eq!(expansion.selection, None);
        assert!(expansion.session.is_none());
    }

    #[test]
    fn edits_inside_the_field_keep_the_session() {
        let mut session = expand("", 0, "${1:ab} ${2:cd}", "  ").session.unwrap();
        // The first field "ab" (0..2) is replaced by "xyz".
        let edit = Edit::between("ab cd", "xyz cd").unwrap();
        assert!(session.map(&edit));
        assert_eq!(session.current(), Some(0..3));
        assert!(session.selection_inside(&(3..3)));
        assert!(!session.selection_inside(&(5..5)));
        assert_eq!(session.next(), Some(4..6));
    }

    #[test]
    fn typing_at_the_end_of_a_field_extends_it() {
        let mut session = expand("", 0, "${1:ab} ${2:cd}", "  ").session.unwrap();
        let edit = Edit::between("ab cd", "abX cd").unwrap();
        assert_eq!(edit, Edit { start: 2, old_end: 2, new_len: 1 });
        assert!(session.map(&edit));
        assert_eq!(session.current(), Some(0..3));
    }

    #[test]
    fn deleting_across_a_boundary_ends_the_session() {
        let mut session = expand("", 0, "${1:ab} ${2:cd}", "  ").session.unwrap();
        let edit = Edit { start: 1, old_end: 4, new_len: 0 };
        assert!(!session.map(&edit));
    }

    #[test]
    fn diff_finds_one_contiguous_edit() {
        assert_eq!(Edit::between("a", "a"), None);
        assert_eq!(Edit::between("abc", "abXc"), Some(Edit { start: 2, old_end: 2, new_len: 1 }));
        assert_eq!(Edit::between("abc", "ac"), Some(Edit { start: 1, old_end: 2, new_len: 0 }));
        assert_eq!(Edit::between("héllo", "hÉllo"), Some(Edit { start: 1, old_end: 3, new_len: 2 }));
    }
}
