//! `addNextSelectionOccurrence` and `selectAllSelectionOccurrences`
//! (`queryEditorOccurrenceSelection.ts`, wrapping `@codemirror/search`'s `selectNextOccurrence`).
//!
//! Both return the new [`Selection`]; with a single cursor the first press selects the word
//! under it, and later presses add ranges, which needs the multi-cursor editor (Task 9b).

use std::ops::Range;

use super::{slice_doc, Lines, Sel, Selection};

/// `MAX_OCCURRENCE_SELECTIONS`.
const MAX_OCCURRENCE_SELECTIONS: usize = 1000;

/// `makeCategorizer(wordChars)`: a character that belongs to a word. `wordChars` is `@` for SQL
/// Server (`queryEditorWordLanguageData`, QE:6190).
fn is_word_char(c: char, db: Option<&str>) -> bool {
    c.is_alphabetic() || c.is_numeric() || c == '_' || (db == Some("sqlserver") && c == '@')
}

/// `state.wordAt(pos)`: the word touching `pos` on its line.
pub fn word_at(doc: &str, pos: usize, db: Option<&str>) -> Option<Range<usize>> {
    let ix = Lines::new(doc);
    let line = ix.line_at(pos.min(doc.len()));
    let (from, to) = (ix.start(line), ix.end(line));
    let text = &doc[from..to];
    let at = (pos - from).min(text.len());
    let start = text[..at].char_indices().rev().take_while(|(_, c)| is_word_char(*c, db)).last().map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .take_while(|(_, c)| is_word_char(*c, db))
        .last()
        .map_or(at, |(i, c)| at + i + c.len_utf8());
    (start != end).then_some(from + start..from + end)
}

/// `SearchCursor(doc, query, from, to)`: non-overlapping, case-sensitive matches inside `from..to`.
fn search_cursor(doc: &str, query: &str, from: usize, to: usize) -> Vec<Range<usize>> {
    let to = to.min(doc.len());
    let mut out = Vec::new();
    let mut at = from;
    if query.is_empty() || at > to {
        return out;
    }
    while let Some(i) = doc.get(at..to).and_then(|rest| rest.find(query)) {
        out.push(at + i..at + i + query.len());
        at += i + query.len();
    }
    out
}

/// `selectWord`: every range becomes the word at its head (a cursor where there is none).
fn select_word(doc: &str, selection: &Selection, db: Option<&str>) -> Option<Selection> {
    let ranges = selection
        .ranges
        .iter()
        .map(|r| word_at(doc, r.head, db).map_or(Sel::cursor(r.head), |w| Sel::new(w.start, w.end)))
        .collect();
    let next = Selection::create(ranges, selection.main);
    (next != *selection).then_some(next)
}

/// `findNextOccurrence(state, query)`.
fn find_next_occurrence(doc: &str, selection: &Selection, query: &str, db: Option<&str>) -> Option<Range<usize>> {
    let main = selection.main_range();
    let last = *selection.ranges.last()?;
    let full_word = word_at(doc, main.head, db).is_some_and(|w| w == (main.from()..main.to()));
    let accepts = |m: &Range<usize>, cycled: bool| -> bool {
        if cycled && selection.ranges.iter().any(|r| r.from() == m.start) {
            return false;
        }
        if full_word && !word_at(doc, m.start, db).is_some_and(|w| w == *m) {
            return false;
        }
        true
    };
    if let Some(found) = search_cursor(doc, query, last.to(), doc.len()).into_iter().find(|m| accepts(m, false)) {
        return Some(found);
    }
    search_cursor(doc, query, 0, last.from().saturating_sub(1)).into_iter().find(|m| accepts(m, true))
}

/// `selectNextOccurrence`.
fn select_next_occurrence(doc: &str, selection: &Selection, db: Option<&str>) -> Option<Selection> {
    if selection.ranges.iter().any(|r| r.is_empty()) {
        return select_word(doc, selection, db);
    }
    let first = selection.ranges[0];
    let searched = slice_doc(doc, first.from(), first.to());
    if selection.ranges.iter().any(|r| slice_doc(doc, r.from(), r.to()) != searched) {
        return None;
    }
    let found = find_next_occurrence(doc, selection, searched, db)?;
    // `addRange(range, false)`: the new range joins, the main range stays.
    let mut ranges = vec![Sel::new(found.start, found.end)];
    ranges.extend(selection.ranges.iter().copied());
    Some(Selection::create(ranges, selection.main + 1))
}

/// `selectCurrentWord`: a single cursor selects its word.
fn select_current_word(doc: &str, selection: &Selection, db: Option<&str>) -> Option<Selection> {
    if selection.ranges.len() != 1 || !selection.main_range().is_empty() {
        return None;
    }
    let word = word_at(doc, selection.main_range().head, db).filter(|w| w.start != w.end)?;
    Some(Selection::single(word.start, word.end))
}

/// What a command that changes the selection did: `handled` is CodeMirror's return value, and
/// `selection` is the new selection when it changed (a command can change it and still
/// return `false`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub handled: bool,
    pub selection: Option<Selection>,
}

/// `addNextQueryEditorSelectionOccurrence` (`Ctrl+G` on macOS).
pub fn add_next_selection_occurrence(doc: &str, selection: &Selection, db: Option<&str>) -> Outcome {
    let has_empty = selection.ranges.iter().any(|r| r.is_empty());
    let result = |next: Option<Selection>| Outcome { handled: next.is_some(), selection: next };
    if has_empty && selection.ranges.len() > 1 {
        // CodeMirror's own command word-expands every empty range.
        return result(select_next_occurrence(doc, selection, db));
    }
    if !has_empty {
        return result(select_next_occurrence(doc, selection, db));
    }
    // The word-selecting step is its own transaction: the next command sees its result, and a
    // word without a next occurrence stays selected although the command returns `false`.
    let Some(word) = select_current_word(doc, selection, db) else {
        return Outcome { handled: false, selection: None };
    };
    match select_next_occurrence(doc, &word, db) {
        Some(next) => Outcome { handled: true, selection: Some(next) },
        None => Outcome { handled: false, selection: Some(word) },
    }
}

/// `selectionOccurrenceQuery`.
fn selection_occurrence_query<'a>(doc: &'a str, selection: &Selection, db: Option<&str>) -> Option<&'a str> {
    let ranges = &selection.ranges;
    if ranges.len() == 1 && ranges[0].is_empty() {
        let word = word_at(doc, ranges[0].head, db)?;
        return Some(&doc[word]);
    }
    let query = slice_doc(doc, ranges[0].from(), ranges[0].to());
    if query.trim_matches(crate::sql::tokens::is_js_space).is_empty() {
        return None;
    }
    ranges.iter().all(|r| !r.is_empty() && slice_doc(doc, r.from(), r.to()) == query).then_some(query)
}

/// `selectAllQueryEditorSelectionOccurrences` (`Ctrl+Mod+G` on macOS): every occurrence of the
/// selected text (or the word at the caret), at most [`MAX_OCCURRENCE_SELECTIONS`].
pub fn select_all_selection_occurrences(doc: &str, selection: &Selection, db: Option<&str>) -> Option<Selection> {
    let query = selection_occurrence_query(doc, selection, db)?;
    let main = selection.main_range();
    let mut ranges = Vec::new();
    let mut main_index = 0;
    for m in search_cursor(doc, query, 0, doc.len()) {
        if ranges.len() >= MAX_OCCURRENCE_SELECTIONS {
            return None;
        }
        if m.start == main.from() {
            main_index = ranges.len();
        }
        ranges.push(Sel::new(m.start, m.end));
    }
    (!ranges.is_empty()).then(|| Selection::create(ranges, main_index))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "select name, name_x, name FROM t";

    #[test]
    fn first_press_selects_the_word_and_adds_the_next_whole_word() {
        let first = add_next_selection_occurrence(DOC, &Selection::cursor(8), None);
        assert!(first.handled);
        let first = first.selection.expect("selection");
        // `name_x` is another word, so the whole-word `name` after it is the next occurrence.
        assert_eq!(first.pairs(), vec![(7, 11), (21, 25)]);
        // `addRange(range, false)`: the word that was selected first stays the main range.
        assert_eq!(first.main_range().range(), 7..11);
    }

    #[test]
    fn a_word_without_a_second_occurrence_stays_selected_but_is_not_handled() {
        let outcome = add_next_selection_occurrence("select one", &Selection::cursor(8), None);
        assert!(!outcome.handled);
        assert_eq!(outcome.selection.expect("selection").pairs(), vec![(7, 10)]);
    }

    #[test]
    fn select_all_selects_every_occurrence() {
        let all = select_all_selection_occurrences("a b a b a", &Selection::single(0, 1), None).expect("handled");
        assert_eq!(all.pairs(), vec![(0, 1), (4, 5), (8, 9)]);
    }

    #[test]
    fn sql_server_variables_are_words() {
        assert_eq!(word_at("select @var", 9, Some("sqlserver")), Some(7..11));
        assert_eq!(word_at("select @var", 9, None), Some(8..11));
    }

    #[test]
    fn mismatched_selections_are_not_handled() {
        let selection = Selection::create(vec![Sel::new(0, 1), Sel::new(2, 3)], 0);
        assert!(!add_next_selection_occurrence("a b", &selection, None).handled);
    }
}
