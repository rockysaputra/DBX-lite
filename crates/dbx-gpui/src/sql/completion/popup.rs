//! The completion popup model: what CodeMirror's autocompletion does with the items QueryEditor
//! hands it (`@codemirror/autocomplete` 6.20.2, `dist/index.js`):
//! - `FuzzyMatcher` (:220-353) filters and scores each option against the typed text;
//! - `sortOptions` (:769-839) orders by `score + boost`, then `compareCompletions`
//!   (QE:6171 `compareSqlCompletions` with `sortCompletionColumnsAlphabetically`);
//! - `CompletionDialog.build` (:853-873) picks the first row only with `selectOnOpen`
//!   (QE:6170 `selectFirstCompletionOnOpen`) and keeps a moved selection across refilters;
//! - `moveCompletionSelection` (:1073-1092) and `rangeAroundSelected` (:489-500,
//!   `maxRenderedOptions: 100`, QE:6173).
//!
//! The QE layer on top: `buildCompletionResult` (QE:4344-4358) bypasses the matcher for Han /
//! pinyin prefixes (`shouldBypassCompletionFilter` QE:4382, `completionItemsForBypassedFilter`
//! QE:4388) with `completionMatchRanges` (`lib/common/completionMatch.ts`) as highlights, and
//! `completionOptionForItem` (QE:4475) presents `filterText` labels (`completionLabelPresentation`).
//!
//! CodeMirror's same-label dedupe (`sortOptions` :826-837) never fires for QE's options: each has
//! its own `apply` function, and `prev.apply != cur.apply` keeps both. It is not ported.

use std::cmp::Ordering;
use std::ops::Range;

use super::presentation::{compare_completions, label_presentation};
use super::ranking::{contains_han, pinyin_first_letters};
use super::CompletionItem;

/// `maxRenderedOptions` (QE:6173; the batch-selection expansion is not ported).
pub const MAX_RENDERED_OPTIONS: usize = 100;

// `Penalty` (index.js:217 ff.).
const NOT_FULL: i32 = -100;
const CASE_FOLD: i32 = -200;
const BY_WORD: i32 = -100;
const NOT_START: i32 = -700;
const GAP: i32 = -1100;

fn code_point_at(units: &[u16], index: usize) -> u32 {
    let unit = u32::from(units[index]);
    if (0xD800..0xDC00).contains(&unit) && index + 1 < units.len() {
        let next = u32::from(units[index + 1]);
        if (0xDC00..0xE000).contains(&next) {
            return ((unit - 0xD800) << 10) + (next - 0xDC00) + 0x10000;
        }
    }
    unit
}

fn code_point_size(code: u32) -> usize {
    if code < 0x10000 {
        1
    } else {
        2
    }
}

fn index_of(haystack: &[u16], needle: &[u16]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|&i| haystack[i..i + needle.len()] == *needle)
}

/// CodeMirror's `FuzzyMatcher`. Positions are UTF-16 offsets, as in JS. One matcher is made per
/// pattern and reused for every option, like `sortOptions` does; its `byWord` buffer carries over
/// between options (JS `byWord.length`), which [`FuzzyMatcher::matches`] keeps.
#[derive(Debug, Clone)]
pub struct FuzzyMatcher {
    pattern: Vec<u16>,
    chars: Vec<u32>,
    folded: Vec<u32>,
    astral: bool,
    by_word_len: usize,
}

/// A successful match: the score and the matched `[from, to)` UTF-16 ranges of the word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i32,
    pub matched: Vec<Range<usize>>,
}

impl FuzzyMatcher {
    pub fn new(pattern: &str) -> Self {
        let mut chars = Vec::new();
        let mut folded = Vec::new();
        for ch in pattern.chars() {
            chars.push(ch as u32);
            let part = ch.to_string();
            let upper = part.to_uppercase();
            let fold = if upper == part { part.to_lowercase() } else { upper };
            folded.push(fold.chars().next().map_or(ch as u32, |c| c as u32));
        }
        let pattern: Vec<u16> = pattern.encode_utf16().collect();
        let astral = pattern.len() != chars.len();
        FuzzyMatcher { pattern, chars, folded, astral, by_word_len: 0 }
    }

    fn ret(score: i32, from: usize, to: usize) -> Option<FuzzyMatch> {
        Some(FuzzyMatch { score, matched: vec![from..to] })
    }

    fn result(&self, score: i32, positions: &[usize], word: &[u16]) -> Option<FuzzyMatch> {
        let mut matched: Vec<Range<usize>> = Vec::new();
        for &pos in positions {
            let to = pos + if self.astral { code_point_size(code_point_at(word, pos)) } else { 1 };
            match matched.last_mut() {
                Some(last) if last.end == pos => last.end = to,
                _ => matched.push(pos..to),
            }
        }
        Some(FuzzyMatch { score: score - word.len() as i32, matched })
    }

    /// `match(word)`.
    pub fn matches(&mut self, word: &str) -> Option<FuzzyMatch> {
        if self.pattern.is_empty() {
            return Some(FuzzyMatch { score: NOT_FULL, matched: Vec::new() });
        }
        let word: Vec<u16> = word.encode_utf16().collect();
        if word.len() < self.pattern.len() {
            return None;
        }
        let len = self.chars.len();
        if len == 1 {
            let first = code_point_at(&word, 0);
            let first_size = code_point_size(first);
            let mut score = if first_size == word.len() { 0 } else { NOT_FULL };
            if first == self.chars[0] {
            } else if first == self.folded[0] {
                score += CASE_FOLD;
            } else {
                return None;
            }
            return Self::ret(score, 0, first_size);
        }
        let direct = index_of(&word, &self.pattern);
        if direct == Some(0) {
            let score = if word.len() == self.pattern.len() { 0 } else { NOT_FULL };
            return Self::ret(score, 0, self.pattern.len());
        }
        let end = word.len().min(200);
        let mut any = vec![0usize; len];
        if direct.is_none() {
            let (mut i, mut any_to) = (0, 0);
            while i < end && any_to < len {
                let next = code_point_at(&word, i);
                if next == self.chars[any_to] || next == self.folded[any_to] {
                    any[any_to] = i;
                    any_to += 1;
                }
                i += code_point_size(next);
            }
            if any_to < len {
                return None;
            }
        }
        let mut by_word = vec![0usize; len];
        let (mut by_word_to, mut by_word_folded) = (0usize, false);
        let (mut adjacent_to, mut adjacent_start, mut adjacent_end) = (0usize, None::<usize>, 0usize);
        let has_lower = word.iter().any(|&u| (u16::from(b'a')..=u16::from(b'z')).contains(&u));
        let mut word_adjacent = true;
        let (mut i, mut prev_type) = (0usize, 0u8);
        while i < end && by_word_to < len {
            let next = code_point_at(&word, i);
            if direct.is_none() && adjacent_to < len {
                if next == self.chars[adjacent_to] || next == self.folded[adjacent_to] {
                    if adjacent_to == 0 {
                        adjacent_start = Some(i);
                    }
                    adjacent_end = i + 1;
                    adjacent_to += 1;
                } else {
                    adjacent_to = 0;
                }
            }
            // `Tp.NonWord` 0, `Tp.Upper` 1, `Tp.Lower` 2.
            let kind = if next < 0xff {
                if (48..=57).contains(&next) || (97..=122).contains(&next) {
                    2
                } else if (65..=90).contains(&next) {
                    1
                } else {
                    0
                }
            } else {
                let ch = char::from_u32(next).map(|c| c.to_string()).unwrap_or_default();
                if ch != ch.to_lowercase() {
                    1
                } else if ch != ch.to_uppercase() {
                    2
                } else {
                    0
                }
            };
            if i == 0 || (kind == 1 && has_lower) || (prev_type == 0 && kind != 0) {
                let exact = self.chars[by_word_to] == next;
                let folded = !exact && self.folded[by_word_to] == next;
                if exact || folded {
                    by_word_folded |= folded;
                    by_word[by_word_to] = i;
                    by_word_to += 1;
                    self.by_word_len = self.by_word_len.max(by_word_to);
                } else if self.by_word_len > 0 {
                    word_adjacent = false;
                }
            }
            prev_type = kind;
            i += code_point_size(next);
        }
        let fold_penalty = if by_word_folded { CASE_FOLD } else { 0 };
        if by_word_to == len && by_word[0] == 0 && word_adjacent {
            return self.result(BY_WORD + fold_penalty, &by_word, &word);
        }
        if adjacent_to == len && adjacent_start == Some(0) {
            let full = if adjacent_end == word.len() { 0 } else { NOT_FULL };
            return Self::ret(CASE_FOLD - word.len() as i32 + full, 0, adjacent_end);
        }
        if let Some(direct) = direct {
            return Self::ret(NOT_START - word.len() as i32, direct, direct + self.pattern.len());
        }
        if adjacent_to == len {
            return Self::ret(CASE_FOLD + NOT_START - word.len() as i32, adjacent_start.unwrap_or(0), adjacent_end);
        }
        if by_word_to == len {
            let gap = if word_adjacent { 0 } else { GAP };
            return self.result(BY_WORD + fold_penalty + NOT_START + gap, &by_word, &word);
        }
        if len == 2 {
            return None;
        }
        let start = if any[0] != 0 { NOT_START } else { 0 };
        self.result(start + CASE_FOLD + GAP, &any, &word)
    }
}

/// UTF-16 ranges of `text` as byte ranges (for painting the label).
pub fn utf16_ranges_to_bytes(text: &str, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut map = Vec::with_capacity(text.len() + 1);
    for (byte, ch) in text.char_indices() {
        for _ in 0..ch.len_utf16() {
            map.push(byte);
        }
    }
    map.push(text.len());
    ranges
        .iter()
        .filter_map(|r| {
            let start = *map.get(r.start)?;
            let end = *map.get(r.end.min(map.len() - 1))?;
            (start < end).then_some(start..end)
        })
        .collect()
}

/// `completionMatchRanges(label, query)` as byte ranges of `label`: case-insensitive substring,
/// then pinyin initials, then an in-order fuzzy match; empty when nothing matches.
pub fn completion_match_ranges(label: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    // Per-character lowering keeps byte positions comparable with the label.
    let chars: Vec<(usize, char)> = label.char_indices().collect();
    let lower: Vec<char> = chars.iter().map(|(_, c)| c.to_lowercase().next().unwrap_or(*c)).collect();
    let query: Vec<char> = query.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
    let end_of = |index: usize| chars.get(index).map_or(label.len(), |(byte, _)| *byte);
    if let Some(start) = (0..=lower.len().saturating_sub(query.len()))
        .find(|&i| lower.len() >= query.len() && lower[i..i + query.len()] == query[..])
    {
        return vec![end_of(start)..end_of(start + query.len())];
    }
    let ascii_query = query.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if ascii_query && contains_han(label) {
        let mut ranges = Vec::new();
        let mut at = 0;
        for (index, (byte, ch)) in chars.iter().enumerate() {
            if at >= query.len() {
                break;
            }
            let han = !ch.is_ascii() && contains_han(&ch.to_string());
            if han || ch.is_ascii_alphanumeric() {
                let initial = if han {
                    pinyin_first_letters(&ch.to_string()).chars().next()
                } else {
                    Some(ch.to_ascii_lowercase())
                };
                if initial == Some(query[at]) {
                    ranges.push(*byte..end_of(index + 1));
                    at += 1;
                }
            }
        }
        if at == query.len() {
            return ranges;
        }
    }
    let mut ranges = Vec::new();
    let mut from = 0;
    for ch in &query {
        let Some(position) = (from..lower.len()).find(|&i| lower[i] == *ch) else { return Vec::new() };
        ranges.push(end_of(position)..end_of(position + 1));
        from = position + 1;
    }
    ranges
}

/// `shouldBypassCompletionFilter` (QE:4382).
pub fn should_bypass_filter(prefix: &str, items: &[CompletionItem]) -> bool {
    if prefix.is_empty() {
        return false;
    }
    if contains_han(prefix) {
        return true;
    }
    prefix.chars().all(|c| c.is_ascii_alphanumeric()) && items.iter().any(|item| contains_han(&item.label))
}

/// `completionItemsForBypassedFilter` (QE:4388): the indices of the items kept.
pub fn items_for_bypassed_filter(prefix: &str, items: &[CompletionItem]) -> Vec<usize> {
    let mut chars = prefix.chars();
    let single = match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_lowercase()),
        _ => None,
    };
    let Some(first) = single else { return (0..items.len()).collect() };
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| contains_han(&item.label) || item.label.to_lowercase().starts_with(first))
        .map(|(index, _)| index)
        .collect()
}

/// One row of the popup (CodeMirror's `Option`).
#[derive(Debug, Clone, PartialEq)]
pub struct PopupOption {
    /// The index into [`PopupModel::items`].
    pub item: usize,
    /// What the row shows (`displayLabel || label`).
    pub display: String,
    /// The matched parts of [`Self::display`], as byte ranges (`cm-completionMatchedText`).
    pub matched: Vec<Range<usize>>,
    pub score: f64,
    /// The presented `label` and `sortText` `compareCompletions` reads.
    sort_label: String,
    sort_text: Option<String>,
}

/// `sortOptions` for one QE result: the rows in popup order.
pub fn sort_options(items: &[CompletionItem], pattern: &str, prefix: &str, sort_columns: bool) -> Vec<PopupOption> {
    let present = |index: usize, item: &CompletionItem, score: f64, matched: Option<Vec<Range<usize>>>| {
        let (label, display, sort_text) = label_presentation(&item.label, item.filter_text.as_deref());
        let shown = display.clone().unwrap_or_else(|| label.clone());
        let matched = matched.unwrap_or_else(|| completion_match_ranges(&shown, prefix));
        PopupOption { item: index, display: shown, matched, score, sort_label: label, sort_text }
    };
    let mut options: Vec<PopupOption> = Vec::new();
    if should_bypass_filter(prefix, items) {
        // `filter: false`: kept in order, `getMatch` highlights.
        for index in items_for_bypassed_filter(prefix, items) {
            let score = 1e9 - options.len() as f64;
            options.push(present(index, &items[index], score, None));
        }
    } else {
        let mut matcher = FuzzyMatcher::new(pattern);
        for (index, item) in items.iter().enumerate() {
            let (label, display, _) = label_presentation(&item.label, item.filter_text.as_deref());
            let Some(found) = matcher.matches(&label) else { continue };
            // A `displayLabel` without `getMatch` gets no highlight.
            let matched = if display.is_none() { utf16_ranges_to_bytes(&label, &found.matched) } else { Vec::new() };
            options.push(present(index, item, f64::from(found.score) + item.boost, Some(matched)));
        }
    }
    options.sort_by(|a, b| {
        b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal).then_with(|| {
            let kind = |o: &PopupOption| items[o.item].kind.as_str();
            compare_completions(
                (&a.sort_label, a.sort_text.as_deref(), Some(kind(a))),
                (&b.sort_label, b.sort_text.as_deref(), Some(kind(b))),
                sort_columns,
            )
        })
    });
    options
}

/// `rangeAroundSelected(total, selected, max)`: the rows rendered at once.
pub fn range_around_selected(total: usize, selected: Option<usize>, max: usize) -> Range<usize> {
    if total <= max {
        return 0..total;
    }
    let selected = selected.unwrap_or(0);
    if selected <= total >> 1 {
        let off = selected / max;
        return off * max..(off + 1) * max;
    }
    let off = (total - selected).div_ceil(max);
    total - off * max..total - (off - 1) * max
}

/// The open popup: the items of one QE request at one caret, the rows and the selection.
#[derive(Debug, Clone, PartialEq)]
pub struct PopupModel {
    /// The items with their final insert text and replacement range.
    pub items: Vec<CompletionItem>,
    pub options: Vec<PopupOption>,
    /// `selected`, `-1` as `None`.
    pub selected: Option<usize>,
    /// The replacement start (the tooltip is anchored here).
    pub from: usize,
    /// The caret the rows were built for.
    pub cursor: usize,
    /// Opened by the completion shortcut (kept while the popup refilters).
    pub explicit: bool,
}

impl PopupModel {
    /// `CompletionDialog.build`: `None` when no row survives the filter.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        items: Vec<CompletionItem>,
        from: usize,
        cursor: usize,
        pattern: &str,
        prefix: &str,
        sort_columns: bool,
        select_first: bool,
        explicit: bool,
        previous: Option<&PopupModel>,
    ) -> Option<Self> {
        let options = sort_options(&items, pattern, prefix, sort_columns);
        if options.is_empty() {
            return None;
        }
        let mut selected = select_first.then_some(0);
        // A selection the user moved survives a refilter when its item is still offered.
        if let Some(previous) = previous {
            if let Some(prev) = previous.selected.filter(|_| previous.selected != selected) {
                if let Some(old) = previous.options.get(prev).map(|o| &previous.items[o.item]) {
                    let same = |o: &PopupOption| {
                        let item = &items[o.item];
                        item.label == old.label && item.kind == old.kind && item.insert == old.insert
                    };
                    if let Some(index) = options.iter().position(same) {
                        selected = Some(index);
                    }
                }
            }
        }
        Some(PopupModel { items, options, selected, from, cursor, explicit })
    }

    /// The item of the selected row.
    pub fn selected_item(&self) -> Option<&CompletionItem> {
        self.selected.and_then(|index| self.item_at(index))
    }

    /// The item of row `index`.
    pub fn item_at(&self, index: usize) -> Option<&CompletionItem> {
        self.options.get(index).map(|option| &self.items[option.item])
    }

    /// `moveCompletionSelection(forward, by)`: `page` is the page step (`by: "page"`).
    pub fn move_selection(&mut self, forward: bool, page: Option<usize>) {
        let length = self.options.len();
        if length == 0 {
            return;
        }
        let step = page.unwrap_or(1) as i64;
        let next = match self.selected {
            Some(selected) => selected as i64 + if forward { step } else { -step },
            None if forward => 0,
            None => length as i64 - 1,
        };
        let next = if next < 0 {
            if page.is_some() {
                0
            } else {
                length as i64 - 1
            }
        } else if next >= length as i64 {
            if page.is_some() {
                length as i64 - 1
            } else {
                0
            }
        } else {
            next
        };
        self.selected = Some(next as usize);
    }

    /// The rows rendered now.
    pub fn rendered(&self) -> Range<usize> {
        range_around_selected(self.options.len(), self.selected, MAX_RENDERED_OPTIONS)
    }
}

/// CSS `white-space: nowrap` text (`.cm-completionDetail`, editorThemes.ts:1105): runs of spaces,
/// tabs and line breaks become one space, none at either end. A snippet's detail is its body, so it
/// has line breaks (`SELECT TOP 100 *\nFROM table;` shows as `SELECT TOP 100 * FROM table;`).
pub fn nowrap_text(text: &str) -> std::borrow::Cow<'_, str> {
    let collapsible = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
    let collapsed = text.split(collapsible).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if collapsed == text {
        std::borrow::Cow::Borrowed(text)
    } else {
        std::borrow::Cow::Owned(collapsed)
    }
}

/// The label on one line, byte for byte (the matched ranges stay valid): a line break or tab
/// shows as a space, as `white-space: nowrap` draws it (`.cm-completionLabel`, editorThemes.ts:1087).
pub fn nowrap_label(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains(['\t', '\n', '\r', '\x0c']) {
        std::borrow::Cow::Owned(text.replace(['\t', '\n', '\r', '\x0c'], " "))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

/// Popup geometry in design px (`buildSqlCompletionThemeRules`, `editorThemes.ts:946-1113`).
pub mod metrics {
    /// `li { height: 28px }`.
    pub const ROW_HEIGHT: f32 = super::super::presentation::POPUP_ROW_HEIGHT;
    /// `.cm-tooltip-autocomplete { padding: 4px 0 }`.
    pub const PADDING_Y: f32 = 4.;
    /// `ul { padding: 0 4px }`.
    pub const LIST_PADDING_X: f32 = 4.;
    /// The 1 px border.
    pub const BORDER: f32 = 1.;
    /// `ul { max-height: min(280px, calc(100vh - 32px)) }`.
    pub const LIST_MAX_HEIGHT: f32 = 280.;
    /// `min-width: min(280px, calc(100vw - 24px))`.
    pub const MIN_WIDTH: f32 = 280.;
    /// `max-width: min(760px, calc(100vw - 24px))`.
    pub const MAX_WIDTH: f32 = 760.;
    /// The "···" marker of a list cut by `maxRenderedOptions` (`display: block`, one text line).
    pub const MARKER_HEIGHT: f32 = 16.;
    /// `.cm-completionIcon`: 15 px box, 14 px glyph, `margin-right: 0.65em`.
    pub const ICON_BOX: f32 = 15.;
    pub const ICON_GLYPH: f32 = 14.;
    pub const ICON_GAP_EM: f32 = 0.65;
    /// `.cm-completionDetail { margin-left: 10px }`.
    pub const DETAIL_GAP: f32 = 10.;

    /// `fontSize: clamp(12px, var(--editor-font-size, 13px), 14px)`.
    pub fn label_font_size(editor_font_size: f32) -> f32 {
        editor_font_size.clamp(12., 14.)
    }

    /// `.cm-completionDetail { fontSize: clamp(11px, calc(size - 1px), 13px) }`.
    pub fn detail_font_size(editor_font_size: f32) -> f32 {
        (editor_font_size - 1.).clamp(11., 13.)
    }

    /// The list height for `rows` rows plus `markers` "···" markers, in a viewport `viewport_height` tall.
    pub fn list_height(rows: usize, markers: usize, viewport_height: f32) -> f32 {
        let content = rows as f32 * ROW_HEIGHT + markers as f32 * MARKER_HEIGHT;
        content.min(LIST_MAX_HEIGHT.min(viewport_height - 32.).max(0.))
    }

    /// The whole popup's height.
    pub fn popup_height(rows: usize, markers: usize, viewport_height: f32) -> f32 {
        BORDER * 2. + PADDING_Y * 2. + list_height(rows, markers, viewport_height)
    }

    /// The page step of `moveCompletionSelection(.., "page")`: the rows the popup shows, less one, at least 2.
    pub fn page_step(popup_height: f32) -> usize {
        ((popup_height / ROW_HEIGHT).floor() as usize).saturating_sub(1).max(2)
    }

    /// The popup's top edge: below the caret line (`above: false`); when it does not fit below and
    /// there is more room above, above (`@codemirror/view` tooltip `writeMeasure`:
    /// `bottom + height > space.bottom && above == (space.bottom - pos.bottom > pos.top - space.top)`).
    pub fn popup_top(line_top: f32, line_bottom: f32, height: f32, viewport_height: f32) -> f32 {
        let fits_below = line_bottom + height <= viewport_height;
        let more_room_above = line_top > viewport_height - line_bottom;
        if fits_below || !more_room_above {
            line_bottom
        } else {
            line_top - height
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::completion::ItemKind;

    fn item(label: &str, kind: ItemKind, boost: f64) -> CompletionItem {
        let mut item = CompletionItem::new(label, kind, boost);
        item.insert = label.to_string();
        item
    }

    fn scored(pattern: &str, word: &str) -> Option<(i32, Vec<Range<usize>>)> {
        FuzzyMatcher::new(pattern).matches(word).map(|m| (m.score, m.matched))
    }

    /// `white-space: nowrap`: line breaks and runs of white space draw as one space.
    #[test]
    fn nowrap_text_collapses_like_css() {
        assert_eq!(nowrap_text("SELECT TOP 100 *\nFROM table;"), "SELECT TOP 100 * FROM table;");
        assert_eq!(nowrap_text("  a\t\tb \r\n c  "), "a b c");
        assert!(matches!(nowrap_text("varchar(20)"), std::borrow::Cow::Borrowed(_)));
        // The label keeps its byte offsets (the matched ranges).
        assert_eq!(nowrap_label("a\nb"), "a b");
        assert_eq!(nowrap_label("a\nb").len(), 3);
    }

    /// The penalties of `FuzzyMatcher.match` (index.js:253-339).
    #[test]
    fn fuzzy_matcher_scores_like_codemirror() {
        // One character: only at the start.
        assert_eq!(scored("u", "users"), Some((-100, vec![0..1])));
        assert_eq!(scored("U", "users"), Some((-300, vec![0..1])));
        assert_eq!(scored("s", "users"), None);
        assert_eq!(scored("u", "u"), Some((0, vec![0..1])));
        // A direct prefix.
        assert_eq!(scored("us", "users"), Some((-100, vec![0..2])));
        assert_eq!(scored("users", "users"), Some((0, vec![0..5])));
        // Case-folded adjacent prefix: -200 - len - 100.
        assert_eq!(scored("US", "users"), Some((-200 - 5 - 100, vec![0..2])));
        // A substring not at the start: -700 - len.
        assert_eq!(scored("er", "users"), Some((-700 - 5, vec![2..4])));
        // By word (camel / snake boundaries).
        assert_eq!(scored("ui", "user_id"), Some((-100 - 7, vec![0..1, 5..6])));
        // Two characters that only match scattered (not by word): no match.
        assert_eq!(scored("ue", "users"), None);
        // By word with a skipped word start: the gap penalty.
        assert_eq!(scored("ud", "users_x_d"), Some((-100 - 700 - 1100 - 9, vec![0..1, 8..9])));
        // Too short.
        assert_eq!(scored("abc", "ab"), None);
    }

    /// `sortOptions`: `score + boost` decides, `compareSqlCompletions` breaks ties.
    #[test]
    fn options_sort_by_score_plus_boost_then_label() {
        let items = vec![
            item("user_id", ItemKind::Column, 0.),
            item("users", ItemKind::Table, 50.),
            item("updated_at", ItemKind::Column, 0.),
        ];
        let rows = sort_options(&items, "u", "u", true);
        let labels: Vec<&str> = rows.iter().map(|o| items[o.item].label.as_str()).collect();
        assert_eq!(labels, ["users", "updated_at", "user_id"]);
        // Without the column sort, equal-score columns keep their order.
        let rows = sort_options(&items, "u", "u", false);
        let labels: Vec<&str> = rows.iter().map(|o| items[o.item].label.as_str()).collect();
        assert_eq!(labels, ["users", "user_id", "updated_at"]);
        assert_eq!(rows[0].matched, vec![0..1]);
    }

    /// `selectOnOpen`: the first row or none; a moved selection survives a refilter.
    #[test]
    fn select_first_setting_and_kept_selection() {
        let items = || vec![item("orders", ItemKind::Table, 0.), item("order_items", ItemKind::Table, 0.)];
        let open = PopupModel::build(items(), 0, 1, "o", "o", true, true, false, None).unwrap();
        assert_eq!(open.selected, Some(0));
        let none = PopupModel::build(items(), 0, 1, "o", "o", true, false, false, None).unwrap();
        assert_eq!(none.selected, None);
        let mut moved = open.clone();
        moved.move_selection(true, None);
        let second = moved.selected_item().unwrap().label.clone();
        let refiltered = PopupModel::build(items(), 0, 2, "or", "or", true, true, false, Some(&moved)).unwrap();
        assert_eq!(refiltered.selected_item().unwrap().label, second);
        assert!(PopupModel::build(items(), 0, 2, "zz", "zz", true, true, false, None).is_none());
    }

    /// `moveCompletionSelection`: options wrap, pages clamp.
    #[test]
    fn selection_moves_like_codemirror() {
        let items: Vec<CompletionItem> = (0..5).map(|i| item(&format!("t{i}"), ItemKind::Table, 0.)).collect();
        let mut popup = PopupModel::build(items, 0, 1, "t", "t", true, false, false, None).unwrap();
        popup.move_selection(false, None);
        assert_eq!(popup.selected, Some(4));
        popup.move_selection(true, None);
        assert_eq!(popup.selected, Some(0));
        popup.move_selection(true, Some(3));
        assert_eq!(popup.selected, Some(3));
        popup.move_selection(true, Some(3));
        assert_eq!(popup.selected, Some(4));
        popup.move_selection(false, Some(9));
        assert_eq!(popup.selected, Some(0));
    }

    #[test]
    fn rendered_window_follows_the_selection() {
        assert_eq!(range_around_selected(50, Some(10), 100), 0..50);
        assert_eq!(range_around_selected(250, Some(10), 100), 0..100);
        assert_eq!(range_around_selected(250, Some(120), 100), 100..200);
        assert_eq!(range_around_selected(250, Some(240), 100), 150..250);
    }

    /// `completionMatchRanges` and the Han bypass.
    #[test]
    fn han_prefix_bypasses_the_matcher() {
        assert_eq!(completion_match_ranges("order_items", "ITE"), vec![6..9]);
        assert_eq!(completion_match_ranges("order_items", "oi"), vec![0..1, 6..7]);
        assert!(completion_match_ranges("order_items", "zz").is_empty());
        let items = vec![
            item("总租金", ItemKind::Column, 0.),
            item("zone", ItemKind::Column, 0.),
            item("amount", ItemKind::Column, 0.),
        ];
        assert!(should_bypass_filter("z", &items));
        assert!(!should_bypass_filter("z", &items[1..]));
        assert_eq!(items_for_bypassed_filter("z", &items), vec![0, 1]);
        let rows = sort_options(&items, "z", "z", true);
        assert_eq!(rows.iter().map(|o| o.item).collect::<Vec<_>>(), [0, 1]);
    }

    /// `buildSqlCompletionThemeRules`: 28 px rows, a 280 px list, 4 px padding, 1 px border.
    #[test]
    fn popup_metrics_follow_the_theme() {
        assert_eq!(metrics::popup_height(3, 0, 900.), 2. + 8. + 84.);
        assert_eq!(metrics::popup_height(40, 0, 900.), 2. + 8. + 280.);
        assert_eq!(metrics::page_step(290.), 9);
        assert_eq!(metrics::label_font_size(13.), 13.);
        assert_eq!(metrics::label_font_size(20.), 14.);
        assert_eq!(metrics::detail_font_size(13.), 12.);
        assert_eq!(metrics::popup_top(100., 121., 94., 900.), 121.);
        assert_eq!(metrics::popup_top(800., 821., 290., 900.), 510.);
        // Neither side fits: the side with more room (CodeMirror), not always below.
        assert_eq!(metrics::popup_top(400., 421., 500., 640.), -100.);
        assert_eq!(metrics::popup_top(300., 321., 700., 640.), 321.);
    }
}
