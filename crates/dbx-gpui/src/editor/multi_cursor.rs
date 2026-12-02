//! Several selections (Ruling Q3, R8).
//!
//! gpui-base draws and edits several selections itself (typing, Backspace, paste and undo act on
//! every cursor, one undo step), but reports only the active one. DBX keeps the whole list it set
//! (`multi_selection`, read by [`SqlEditor::command_selection`]) and maps it through the edits the
//! input reports, so commands, vim and a second `Ctrl+G` see every range.
//!
//! Mouse gestures follow QueryEditor, not gpui-base:
//! - Cmd-click (Ctrl-click off macOS) adds a cursor, or removes the range under the pointer when
//!   there are several (`clickAddsSelectionRange`, `basicMouseSelection`); dragging extends it;
//! - Alt-click places a plain cursor and Alt-drag (or a middle-button drag) selects a rectangle
//!   (`rectangularSelection` with `startsQueryEditorRectangularSelection`); Cmd held as well adds
//!   the rectangle to the selection;
//! - the pointer is a crosshair while Alt is held (`crosshairCursor`, gpui-base's own).
//!
//! `selectionMatchOccurrences()` marks the other occurrences of a selected word
//! (`codemirrorSelectionMatches.ts`).

use std::ops::Range;

use gpui_kit::component::input::{
    DisplayPoint, InputEditsEvent, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
};
use gpui_kit::{App, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Window};

use super::commands::{map_pos, Edit, Lines, Sel, Selection};
use super::SqlEditor;

/// `MIN_SELECTION_MATCH_LENGTH`.
const MIN_MATCH_LEN: usize = 2;
/// `MAX_SELECTION_MATCH_LENGTH`.
const MAX_MATCH_LEN: usize = 200;
/// `highlightSelectionMatches({ maxMatches: 500 })`.
const MAX_MATCHES: usize = 500;
/// CodeMirror's `rectangularSelection` `MaxOff`: past this column a line counts by offsets.
const MAX_OFF: usize = 2000;

/// A pointer gesture in progress.
#[derive(Debug, Clone)]
enum Gesture {
    /// Cmd-drag: the range added at `start` follows the pointer.
    AddRange { start: usize, base: Selection },
    /// Alt-drag: a rectangle from `start`; `base` is kept when Cmd is held too.
    Rect { start: RectPos, base: Option<Selection> },
}

/// `getPos(view, event)`: line, column (tabs expanded) and offset in the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectPos {
    pub line: usize,
    pub col: usize,
    pub off: usize,
}

/// What the editor keeps for several selections.
#[derive(Default)]
pub struct MultiCursorState {
    gesture: Option<Gesture>,
    /// The text `multi_selection` was made for: input events up to it are already in it.
    mirror_text: Option<String>,
    matches: Option<RangeDecorationCollection>,
    /// The selection and text length the match highlight was drawn for.
    matches_key: Option<(Range<usize>, usize, usize)>,
}

/// `countColumn(text, tabSize)`.
fn count_column(text: &str, tab: usize) -> usize {
    let mut n = 0;
    for c in text.chars() {
        if c == '\t' {
            n += tab - n % tab;
        } else {
            n += 1;
        }
    }
    n
}

/// `findColumn(text, col, tabSize, strict)`: the character offset (bytes) reaching `col`, `None`
/// when `strict` and the line is shorter.
fn find_column(text: &str, col: usize, tab: usize, strict: bool) -> Option<usize> {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        if n >= col {
            return Some(i);
        }
        n += if c == '\t' { tab - n % tab } else { 1 };
    }
    if n >= col {
        return Some(text.len());
    }
    if strict {
        None
    } else {
        Some(text.len())
    }
}

/// `rectangleFor(state, a, b)`: one range per line.
pub fn rectangle_for(doc: &str, a: RectPos, b: RectPos, tab: usize) -> Vec<Sel> {
    let lines = Lines::new(doc);
    let (start_line, end_line) = (a.line.min(b.line), a.line.max(b.line).min(lines.count() - 1));
    let mut ranges = Vec::new();
    if a.off > MAX_OFF || b.off > MAX_OFF {
        let (start_off, end_off) = (a.off.min(b.off), a.off.max(b.off));
        for i in start_line..=end_line {
            let (from, to) = (lines.start(i), lines.end(i));
            if to - from <= end_off {
                // Byte offsets of the anchor line: snap to this line's characters (C-14).
                let snap = |at: usize| super::commands::floor_boundary(doc, at.min(to));
                ranges.push(Sel::new(snap(from + start_off), snap(to + end_off)));
            }
        }
        return ranges;
    }
    let (start_col, end_col) = (a.col.min(b.col), a.col.max(b.col));
    for i in start_line..=end_line {
        let (from, to) = (lines.start(i), lines.end(i));
        let text = &doc[from..to];
        match find_column(text, start_col, tab, true) {
            None => ranges.push(Sel::cursor(to)),
            Some(start) => {
                let end = find_column(text, end_col, tab, false).unwrap_or(text.len());
                ranges.push(Sel::new(from + start, from + end));
            }
        }
    }
    ranges
}

/// `removeRangeAround(sel, pos)`.
pub fn remove_range_around(sel: &Selection, pos: usize) -> Option<Selection> {
    let i = sel.ranges.iter().position(|r| r.from() <= pos && r.to() >= pos)?;
    let mut ranges = sel.ranges.clone();
    ranges.remove(i);
    let main = if sel.main == i { 0 } else { sel.main - usize::from(sel.main > i) };
    Some(Selection::create(ranges, main))
}

/// `startSel.addRange(range)`: the new range becomes the main one.
pub fn add_range(sel: &Selection, range: Sel) -> Selection {
    let mut ranges = sel.ranges.clone();
    ranges.push(range);
    let main = ranges.len() - 1;
    Selection::create(ranges, main)
}

/// The selection after a Cmd-click at `pos` (`basicMouseSelection.get` with `multiple`).
pub fn cmd_click(sel: &Selection, pos: usize, click_count: usize) -> Selection {
    if click_count == 1 && sel.ranges.len() > 1 {
        if let Some(removed) = remove_range_around(sel, pos) {
            return removed;
        }
    }
    add_range(sel, Sel::cursor(pos))
}

/// The selection after an Alt-drag from `a` to `b` (`rectangleSelectionStyle.get`).
pub fn rect_selection(doc: &str, a: RectPos, b: RectPos, base: Option<&Selection>, tab: usize) -> Option<Selection> {
    let ranges = rectangle_for(doc, a, b, tab);
    if ranges.is_empty() {
        return base.cloned();
    }
    // `EditorSelection.create(ranges)`: the first line's range is the main one.
    let primary = 0;
    match base {
        Some(base) => {
            let mut all = ranges;
            all.extend(base.ranges.iter().copied());
            Some(Selection::create(all, primary))
        }
        None => Some(Selection::create(ranges, primary)),
    }
}

/// The ranges `highlightSelectionMatches` marks for `selection`: every other occurrence of a
/// selected text of 2 to 200 characters without a line break, none when more than 500.
pub fn selection_match_ranges(doc: &str, selection: &Selection) -> Vec<Range<usize>> {
    if selection.ranges.len() > 1 {
        return Vec::new();
    }
    let main = selection.main_range();
    if main.is_empty() {
        return Vec::new();
    }
    let query = &doc[main.from()..main.to()];
    let len = query.chars().count();
    if !(MIN_MATCH_LEN..=MAX_MATCH_LEN).contains(&len) || query.trim().is_empty() || query.contains(['\n', '\r']) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = doc[at..].find(query) {
        let from = at + i;
        out.push(from..from + query.len());
        if out.len() > MAX_MATCHES {
            return Vec::new();
        }
        at = from + query.len().max(1);
    }
    out
}

impl SqlEditor {
    /// The capture-phase pointer handlers of Ruling R8 (installed by `render`).
    pub(crate) fn install_pointer_gestures(&self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let down = weak.clone();
        // The pointing hand of the Mod+click navigation.
        self.paint_navigation_cursor(window);
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != gpui_kit::DispatchPhase::Capture {
                return;
            }
            let taken = down.update(cx, |this, cx| this.pointer_down(event, window, cx)).unwrap_or(false);
            if taken {
                cx.stop_propagation();
            }
        });
        let moved = weak.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != gpui_kit::DispatchPhase::Capture {
                return;
            }
            let taken = moved.update(cx, |this, cx| this.pointer_move(event, window, cx)).unwrap_or(false);
            if taken {
                cx.stop_propagation();
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _window, cx| {
            if phase != gpui_kit::DispatchPhase::Capture {
                return;
            }
            let taken = weak.update(cx, |this, _| this.multi_cursor.gesture.take().is_some()).unwrap_or(false);
            if taken {
                cx.stop_propagation();
            }
        });
    }

    /// `addsSelectionRange`: Cmd on macOS, Ctrl elsewhere.
    fn adds_selection_range(m: &gpui_kit::Modifiers) -> bool {
        if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control
        }
    }

    /// The document offset under `point`, with the columns past the end of its line.
    pub(super) fn offset_at_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(usize, usize)> {
        let text = self.text(cx);
        // gpui-base's `character_index_for_point` ignores the line-number gutter and the row of
        // each line (every line is tested against the same local point), so a click on any line
        // but the first lands on the wrong offset. The hit test is done here instead, on the
        // caret bounds gpui-base paints with.
        let state = self.input.read(cx);
        let bounds = state.text_bounds()?;
        let line_height = state.line_height()?;
        let local = point - bounds.origin;
        if local.x < gpui_kit::px(0.) {
            return None;
        }
        let row = (f32::from(local.y) / f32::from(line_height)).floor().max(0.) as usize;
        let rows = state.display_map().display_row_count().max(1);
        let line = state.display_map().display_pos_to_buffer_pos(DisplayPoint::new(row.min(rows - 1), 0)).line;
        let lines = Lines::new(&text);
        let line = line.min(lines.count() - 1);
        let end = lines.end(line);
        if row < rows {
            // The caret stops of the line, then those on the clicked display row (a wrapped
            // line spans several); both searches rely on carets advancing with the offset.
            let mut stops: Vec<usize> =
                text[lines.start(line)..end].char_indices().map(|(i, _)| lines.start(line) + i).collect();
            stops.push(end);
            let caret = |offset: usize| state.range_to_bounds(&(offset..offset));
            let row_of = |offset: usize| {
                caret(offset).map_or(usize::MAX, |b| {
                    let center = f32::from(b.origin.y - bounds.origin.y) + f32::from(b.size.height) / 2.;
                    (center / f32::from(line_height)).floor().max(0.) as usize
                })
            };
            let lo = stops.partition_point(|&offset| row_of(offset) < row);
            let hi = stops.partition_point(|&offset| row_of(offset) <= row);
            if lo < hi {
                let segment = &stops[lo..hi];
                let x_of = |offset: usize| caret(offset).map_or(f32::MAX, |b| f32::from(b.origin.x));
                let k = segment.partition_point(|&offset| x_of(offset) < f32::from(point.x));
                let nearest = match (k.checked_sub(1).map(|i| segment[i]), segment.get(k).copied()) {
                    (Some(before), Some(after)) => {
                        if f32::from(point.x) - x_of(before) <= x_of(after) - f32::from(point.x) {
                            before
                        } else {
                            after
                        }
                    }
                    (Some(only), None) | (None, Some(only)) => only,
                    (None, None) => end,
                };
                if nearest != end || k < segment.len() {
                    return Some((nearest, 0));
                }
                // Past the end of the line: fall through for the columns beyond it.
            }
        }
        // Past the end of a row (or below the text): the end of that line.
        let past = if row >= rows {
            0
        } else {
            let char_width = state
                .range_to_bounds(
                    &(lines.start(line)
                        ..lines.start(line) + text[lines.start(line)..].chars().next().map_or(0, char::len_utf8)),
                )
                .map(|b| f32::from(b.size.width))
                .filter(|w| *w > 0.);
            let end_x = state.range_to_bounds(&(end..end)).map(|b| f32::from(b.origin.x));
            match (char_width, end_x) {
                (Some(w), Some(x)) => (((f32::from(point.x) - x) / w).round().max(0.)) as usize,
                _ => 0,
            }
        };
        Some((end, past))
    }

    /// `getPos(view, event)`.
    fn rect_pos(&self, text: &str, offset: usize, past: usize) -> RectPos {
        let lines = Lines::new(text);
        let line = lines.line_at(offset);
        let start = lines.start(line);
        let off = offset - start;
        let tab = self.tab_size();
        let col = if offset == lines.end(line) {
            count_column(&text[start..offset], tab) + past
        } else {
            count_column(&text[start..offset], tab)
        };
        RectPos { line, col, off }
    }

    /// CodeMirror's default `tabSize`.
    fn tab_size(&self) -> usize {
        4
    }

    fn pointer_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(bounds) = self.input.read(cx).text_bounds() else { return false };
        let inside =
            self.input.read(cx).input_bounds().contains(&event.position) && event.position.x >= bounds.origin.x;
        if !inside {
            return false;
        }
        // Mod+click on an identifier is the object navigation's, ahead of add-cursor (`QE:6648`).
        if self.navigation_click(event, window, cx) {
            return true;
        }
        let m = event.modifiers;
        let rect = (event.button == MouseButton::Left && m.alt) || event.button == MouseButton::Middle;
        let adds = event.button == MouseButton::Left && Self::adds_selection_range(&m) && !m.alt;
        if !rect && !adds {
            if event.button == MouseButton::Left && self.multi_selection.is_some() {
                // gpui-base's own click makes one cursor again; a click an overlay (popup row, hint
                // chip) takes never reaches it, so the mirror is dropped only once the click has
                // moved the caret onto the clicked text (C-1).
                if let Some((offset, _)) = self.offset_at_point(event.position, window, cx) {
                    cx.defer_in(window, move |this, _, cx| this.drop_mirror_after_click(offset, cx));
                }
            }
            return false;
        }
        let Some((offset, past)) = self.offset_at_point(event.position, window, cx) else { return false };
        window.focus(&gpui_kit::Focusable::focus_handle(&self.input, cx), cx);
        let current = self.command_selection(cx);
        if adds {
            let next = cmd_click(&current, offset, event.click_count);
            self.multi_cursor.gesture = Some(Gesture::AddRange { start: offset, base: current });
            self.set_command_selection(&next, cx);
            return true;
        }
        let text = self.text(cx);
        let start = self.rect_pos(&text, offset, past);
        let base = Self::adds_selection_range(&m).then_some(current);
        if let Some(next) = rect_selection(&text, start, start, base.as_ref(), self.tab_size()) {
            self.set_command_selection(&next, cx);
        }
        self.multi_cursor.gesture = Some(Gesture::Rect { start, base });
        true
    }

    fn pointer_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.update_navigation_hover(event.position, &event.modifiers, window, cx);
        let Some(gesture) = self.multi_cursor.gesture.clone() else { return false };
        if event.pressed_button.is_none() {
            self.multi_cursor.gesture = None;
            return false;
        }
        let Some((offset, past)) = self.offset_at_point(event.position, window, cx) else { return true };
        match gesture {
            Gesture::AddRange { start, base } => {
                let range = if offset < start { Sel::new(start, offset) } else { Sel::new(start, offset) };
                let next = add_range(&base, range);
                self.set_command_selection(&next, cx);
            }
            Gesture::Rect { start, base } => {
                let text = self.text(cx);
                let cur = self.rect_pos(&text, offset, past);
                if let Some(next) = rect_selection(&text, start, cur, base.as_ref(), self.tab_size()) {
                    self.set_command_selection(&next, cx);
                }
            }
        }
        true
    }

    /// Escape collapses gpui-base's cursors to the active one.
    pub(crate) fn multi_cursor_escape(
        &mut self,
        _: &gpui_kit::component::input::Escape,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.multi_selection.take().is_some() {
            cx.notify();
        }
        cx.propagate();
    }

    /// After a plain click: gpui-base took it when its single caret / selection now holds `offset`.
    fn drop_mirror_after_click(&mut self, offset: usize, cx: &mut Context<Self>) {
        let range = self.input.read(cx).selected_range();
        let main_kept = self.multi_selection.as_ref().is_some_and(|m| m.main_range().range() == range);
        if range.start <= offset && offset <= range.end && !(main_kept && range.start != offset) {
            if self.multi_selection.take().is_some() {
                cx.notify();
            }
        }
    }

    /// The text the multi-selection mirror was made for (set with it).
    pub(crate) fn note_mirror_text(&mut self, cx: &App) {
        self.multi_cursor.mirror_text = self.multi_selection.as_ref().map(|_| self.text(cx));
    }

    /// The input changed its text: the mirror follows typing at every cursor.
    pub(crate) fn multi_cursor_edits(&mut self, event: &InputEditsEvent, _cx: &mut Context<Self>) {
        let Some(mirror) = self.multi_selection.as_ref() else { return };
        // The edit the mirror was made after (a command's, delivered late) is already in it; any
        // other edit (typing at the cursors) moves it.
        if let Some(expected) = self.multi_cursor.mirror_text.take() {
            if event
                .edits()
                .last()
                .is_some_and(|(_, rope)| rope.len() == expected.len() && rope.to_string() == expected)
            {
                return;
            }
        }
        let mut mapped = mirror.clone();
        for (edit, rope) in event.edits() {
            let text = rope.slice(edit.start_byte..edit.new_end_byte).to_string();
            let edits = [Edit::replace(edit.start_byte..edit.old_end_byte, text)];
            let ranges = mapped
                .ranges
                .iter()
                .map(|r| if r.is_empty() { Sel::cursor(map_pos(&edits, r.head, 1)) } else { r.map(&edits, 1) })
                .collect();
            mapped = Selection::create(ranges, mapped.main);
        }
        self.multi_selection = (mapped.ranges.len() > 1).then_some(mapped);
    }

    /// The input notified: the selection-match highlight follows the selection.
    pub(crate) fn multi_cursor_notified(&mut self, cx: &mut Context<Self>) {
        let selection = self.command_selection(cx);
        let len = self.input.read(cx).text().len();
        let key = (selection.main_range().range(), len, selection.ranges.len());
        if self.multi_cursor.matches_key.as_ref() == Some(&key) {
            return;
        }
        self.multi_cursor.matches_key = Some(key);
        let text = self.text(cx);
        let ranges = selection_match_ranges(&text, &selection);
        let dark = self.theme_cache.as_ref().is_some_and(|t| t.appearance.is_dark());
        // `--dbx-selection-match-*` (`codemirrorSelectionMatches.ts:176-196`).
        let (fill, border, main_fill, main_border) = if dark {
            (rgba(147, 197, 253, 0.12), rgba(147, 197, 253, 0.3), rgba(147, 197, 253, 0.18), rgba(147, 197, 253, 0.42))
        } else {
            (rgba(59, 130, 246, 0.07), rgba(59, 130, 246, 0.24), rgba(59, 130, 246, 0.11), rgba(59, 130, 246, 0.36))
        };
        let main = selection.main_range().range();
        let decorations: Vec<RangeDecoration> = ranges
            .into_iter()
            .flat_map(|r| {
                let is_main = r == main;
                [
                    RangeDecoration::new(r.clone()).with_style(RangeDecorationStyle::Fill).with_color(if is_main {
                        main_fill
                    } else {
                        fill
                    }),
                    RangeDecoration::new(r).with_style(RangeDecorationStyle::Frame).with_color(if is_main {
                        main_border
                    } else {
                        border
                    }),
                ]
            })
            .collect();
        match &self.multi_cursor.matches {
            Some(c) => c.set(decorations, cx),
            None if decorations.is_empty() => {}
            None => {
                let c = self.input.update(cx, |input, cx| input.create_range_decorations_collection(decorations, cx));
                self.multi_cursor.matches = Some(c);
            }
        }
    }

    /// The occurrences the selection-match highlight shows now (tests).
    pub fn selection_match_highlights(&self, cx: &App) -> Vec<Range<usize>> {
        self.multi_cursor.matches.as_ref().map(|c| c.get_ranges(cx)).unwrap_or_default()
    }
}

fn rgba(r: u8, g: u8, b: u8, a: f32) -> gpui_kit::Hsla {
    gpui_kit::Rgba { r: f32::from(r) / 255., g: f32::from(g) / 255., b: f32::from(b) / 255., a }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(doc: &str, offset: usize) -> RectPos {
        let lines = Lines::new(doc);
        let line = lines.line_at(offset);
        RectPos { line, col: count_column(&doc[lines.start(line)..offset], 4), off: offset - lines.start(line) }
    }

    #[test]
    fn rectangle_selects_one_range_per_line() {
        let doc = "foo bar\nqux quux\nab\n";
        let ranges = rectangle_for(doc, pos(doc, 1), pos(doc, 11), 4);
        assert_eq!(ranges, vec![Sel::new(1, 3), Sel::new(9, 11)]);
        // A line shorter than the start column gets a cursor at its end (`findColumn` strict).
        let ranges = rectangle_for(doc, pos(doc, 4), RectPos { line: 2, col: 5, off: 2 }, 4);
        assert_eq!(ranges, vec![Sel::new(4, 5), Sel::new(12, 13), Sel::cursor(19)]);
    }

    #[test]
    fn alt_click_is_one_plain_cursor() {
        let doc = "foo bar\nqux";
        let at = pos(doc, 5);
        let sel = rect_selection(doc, at, at, None, 4).unwrap();
        assert_eq!(sel, Selection::cursor(5));
    }

    #[test]
    fn cmd_click_adds_then_removes() {
        let one = Selection::cursor(2);
        let two = cmd_click(&one, 9, 1);
        assert_eq!(two.ranges, vec![Sel::cursor(2), Sel::cursor(9)]);
        assert_eq!(two.main, 1);
        let back = cmd_click(&two, 9, 1);
        assert_eq!(back.ranges, vec![Sel::cursor(2)]);
        // With one range, clicking it adds nothing new but keeps a cursor there.
        assert_eq!(cmd_click(&one, 2, 1).ranges, vec![Sel::cursor(2)]);
    }

    #[test]
    fn selection_matches_need_two_characters_on_one_line() {
        let doc = "id, name, id\nid";
        assert_eq!(selection_match_ranges(doc, &Selection::single(0, 2)), vec![0..2, 10..12, 13..15]);
        assert!(selection_match_ranges(doc, &Selection::single(0, 1)).is_empty());
        assert!(selection_match_ranges(doc, &Selection::single(10, 14)).is_empty());
    }
}
