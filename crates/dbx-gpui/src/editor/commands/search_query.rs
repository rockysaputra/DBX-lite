//! The search model of `EditorSearchPanel.vue`: `lib/editor/editorSearchQuery.ts` (matches and
//! counts), `editorSearchSelection.ts` (next, previous and added selections) and the parts of
//! `@codemirror/search` the panel runs (`SearchQuery`, `findNext`, `findPrevious`, `replaceNext`,
//! `replaceAll`).
//!
//! The panel always builds its query with `literal: !useRegex`, so a plain query is searched
//! as typed and a regex query is a JavaScript-style pattern run with `gmu` flags. Rust's
//! `regex` crate has no look-around or back-references: a pattern using them is invalid here
//! (`parity-gaps.md`, "Editor"). Offsets are byte offsets.

use std::ops::Range;
use std::sync::OnceLock;

use regex::{Regex, RegexBuilder};

use super::{CommandResult, Edit, Lines, Sel, Selection};

/// `regexMaxMatchCount` (the Editor settings default).
pub const REGEX_MAX_MATCH_COUNT: usize = 1000;

/// `EditorSearchQueryOptions` plus the panel's selection scope.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    pub text: String,
    pub case_sensitive: bool,
    pub regex: bool,
    /// The in-selection scope: only matches inside it count.
    pub in_selection: Option<Range<usize>>,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>, case_sensitive: bool, regex: bool) -> Self {
        SearchQuery { text: text.into(), case_sensitive, regex, in_selection: None }
    }

    /// `SearchQuery.valid`: a non-empty search that is a valid pattern in regex mode.
    pub fn is_valid(&self) -> bool {
        !self.text.is_empty() && (!self.regex || compile_regex(&self.text, self.case_sensitive).is_ok())
    }
}

/// One match with its capture groups (regex mode).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub range: Range<usize>,
    pub groups: Vec<Option<String>>,
}

enum Compiled {
    Literal { needle: Vec<char>, fold: bool },
    Regex { re: Regex, multiline: bool },
}

/// `/\\[sWDnr]|\n|\r|\[\^/`: patterns that can span lines use `MultilineRegExpCursor`.
fn spans_lines(pattern: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\\[sWDnr]|\n|\r|\[\^").expect("multiline probe")).is_match(pattern)
}

/// Group syntax JavaScript rejects but the `regex` crate takes (inline flags and `(?P<name>`).
fn has_rust_only_groups(pattern: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\(\?(?:[imsxuU-]|P)").expect("group probe")).is_match(pattern)
}

fn compile_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, String> {
    if has_rust_only_groups(pattern) {
        return Err("invalid group".into());
    }
    RegexBuilder::new(pattern)
        .multi_line(true)
        .case_insensitive(!case_sensitive)
        .size_limit(10 << 20)
        .build()
        .map_err(|e| e.to_string())
}

fn compile(q: &SearchQuery) -> Result<Compiled, String> {
    if q.text.is_empty() {
        return Err("empty search".into());
    }
    if q.regex {
        let re = compile_regex(&q.text, q.case_sensitive)?;
        return Ok(Compiled::Regex { multiline: spans_lines(&q.text), re });
    }
    let fold = !q.case_sensitive;
    let needle = q.text.chars().map(|c| if fold { fold_char(c) } else { c }).collect();
    Ok(Compiled::Literal { needle, fold })
}

/// `x.toLowerCase()` per character, when it stays one character.
fn fold_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn next_boundary(text: &str, at: usize) -> usize {
    let mut i = (at + 1).min(text.len());
    while i < text.len() && !text.is_char_boundary(i) {
        i += 1;
    }
    i
}

impl Compiled {
    /// Every match fully inside `from..to`, in order. `overlapping` is `nextOverlapping`
    /// (plain queries only); `limit` stops after that many.
    fn hits(&self, doc: &str, from: usize, to: usize, overlapping: bool, limit: usize) -> Vec<Hit> {
        let to = to.min(doc.len());
        match self {
            Compiled::Literal { needle, fold } => literal_hits(doc, needle, *fold, from, to, overlapping, limit),
            Compiled::Regex { re, multiline: false } => single_line_hits(doc, re, from, to, limit),
            Compiled::Regex { re, multiline: true } => multi_line_hits(doc, re, from, to, limit),
        }
    }
}

fn literal_hits(
    doc: &str,
    needle: &[char],
    fold: bool,
    from: usize,
    to: usize,
    overlapping: bool,
    limit: usize,
) -> Vec<Hit> {
    let mut out = Vec::new();
    let mut at = from.min(doc.len());
    while !doc.is_char_boundary(at) {
        at += 1;
    }
    let window = &doc[..to.max(at)];
    while at < window.len() && out.len() < limit {
        let mut end = at;
        let mut matched = true;
        let mut chars = window[at..].chars();
        for expected in needle {
            match chars.next() {
                Some(c) if (if fold { fold_char(c) } else { c }) == *expected => end += c.len_utf8(),
                _ => {
                    matched = false;
                    break;
                }
            }
        }
        if matched {
            out.push(Hit { range: at..end, groups: Vec::new() });
            at = if overlapping { next_boundary(window, at) } else { end };
        } else {
            at = next_boundary(window, at);
        }
    }
    out
}

fn groups_of(caps: &regex::Captures<'_>) -> Vec<Option<String>> {
    caps.iter().map(|g| g.map(|m| m.as_str().to_string())).collect()
}

/// `RegExpCursor`: line by line, empty matches only after the previous match's end.
fn single_line_hits(doc: &str, re: &Regex, from: usize, to: usize, limit: usize) -> Vec<Hit> {
    let ix = Lines::new(doc);
    let line_text = |idx: usize, start: usize| -> &str {
        let text = &doc[ix.start(idx)..ix.end(idx)];
        if start + text.len() > to {
            &text[..to.saturating_sub(start).min(text.len())]
        } else {
            text
        }
    };
    let mut out = Vec::new();
    let mut idx = ix.line_at(from.min(doc.len()));
    let mut cur_start = ix.start(idx);
    let mut cur_line = line_text(idx, cur_start);
    let mut match_pos = from;
    let mut value_to: isize = -1;
    let mut off = match_pos.saturating_sub(cur_start);
    loop {
        if out.len() >= limit {
            return out;
        }
        let found = if match_pos <= to && off <= cur_line.len() && cur_line.is_char_boundary(off) {
            re.captures_at(cur_line, off)
        } else {
            None
        };
        if let Some(caps) = found {
            let whole = caps.get(0).expect("group 0");
            let (start, end) = (cur_start + whole.start(), cur_start + whole.end());
            // `toCharEnd(text, to + 1)`: unclamped, so an empty match at the end of the text
            // leaves `matchPos > to` and the cursor is done (clamping it looped forever).
            match_pos = match (start == end, end >= doc.len()) {
                (false, _) => end,
                (true, true) => end + 1,
                (true, false) => next_boundary(doc, end),
            };
            let at_line_end = start == cur_start + cur_line.len();
            let mut moved = false;
            if at_line_end {
                moved = true;
            }
            if start < end || start as isize > value_to {
                out.push(Hit { range: start..end, groups: groups_of(&caps) });
                value_to = end as isize;
            }
            if moved {
                idx += 1;
                if idx >= ix.count() {
                    cur_start = doc.len() + 1;
                    cur_line = "";
                } else {
                    cur_start = ix.start(idx);
                    cur_line = if cur_start > to { "" } else { line_text(idx, cur_start) };
                }
            }
            off = match_pos.saturating_sub(cur_start);
        } else if cur_start + cur_line.len() < to {
            idx += 1;
            if idx >= ix.count() {
                return out;
            }
            cur_start = ix.start(idx);
            cur_line = line_text(idx, cur_start);
            off = 0;
        } else {
            return out;
        }
    }
}

/// `MultilineRegExpCursor`: the whole text; an empty match right at the search position is skipped.
fn multi_line_hits(doc: &str, re: &Regex, from: usize, to: usize, limit: usize) -> Vec<Hit> {
    let hay = &doc[..to];
    let mut out = Vec::new();
    let mut match_pos = from.min(hay.len());
    while out.len() < limit && match_pos <= hay.len() {
        let off = match_pos;
        let mut caps = re.captures_at(hay, off);
        if let Some(c) = &caps {
            let whole = c.get(0).expect("group 0");
            if whole.as_str().is_empty() && whole.start() == off {
                caps = if off < hay.len() { re.captures_at(hay, next_boundary(hay, off)) } else { None };
            }
        }
        let Some(caps) = caps else { break };
        let whole = caps.get(0).expect("group 0");
        let (start, end) = (whole.start(), whole.end());
        out.push(Hit { range: start..end, groups: groups_of(&caps) });
        match_pos = if start == end { next_boundary(hay, end) } else { end };
        if start == end && end >= hay.len() {
            break;
        }
    }
    out
}

/// All matches of the query in the document, inside the in-selection scope when there is one
/// (`collectEditorSearchMatches`); at most `limit`. `Err` for an empty or invalid query.
pub fn find_matches(doc: &str, q: &SearchQuery, limit: usize) -> Result<Vec<Range<usize>>, String> {
    Ok(find_hits(doc, q, limit)?.into_iter().map(|h| h.range).collect())
}

fn in_scope(q: &SearchQuery, range: &Range<usize>) -> bool {
    q.in_selection.as_ref().is_none_or(|s| range.start >= s.start && range.end <= s.end)
}

/// [`find_matches`] with the capture groups.
pub fn find_hits(doc: &str, q: &SearchQuery, limit: usize) -> Result<Vec<Hit>, String> {
    let compiled = compile(q)?;
    // The cursor walks the whole document and the scope filters its results; stop once enough
    // in-scope matches are collected.
    let mut hits: Vec<Hit> = Vec::new();
    let all = compiled.hits(doc, 0, doc.len(), false, usize::MAX);
    for hit in all {
        if in_scope(q, &hit.range) {
            hits.push(hit);
            if hits.len() >= limit {
                break;
            }
        }
    }
    Ok(hits)
}

/// `countEditorSearchMatches`: the count and the 1-based index of `current` among them (0 if absent).
pub fn count_matches(doc: &str, q: &SearchQuery, current: Option<&Range<usize>>) -> (usize, usize) {
    let Ok(matches) = find_matches(doc, q, usize::MAX) else { return (0, 0) };
    let index = current.and_then(|c| matches.iter().position(|m| m == c)).map_or(0, |i| i + 1);
    (matches.len(), index)
}

// ---------------------------------------------------------------- find next / previous

/// `query.nextMatch(state, curFrom, curTo)`: the first match after `cur_to`, wrapping to the start.
/// `None` when there is none or the only one is the current match.
pub fn next_match(doc: &str, q: &SearchQuery, cur_from: usize, cur_to: usize) -> Option<Range<usize>> {
    let compiled = compile(q).ok()?;
    match &compiled {
        Compiled::Literal { needle, .. } => {
            let len = needle.iter().map(|c| c.len_utf8()).sum::<usize>().max(1);
            let found = compiled.hits(doc, cur_to, doc.len(), true, 1).into_iter().next().or_else(|| {
                let end = doc.len().min(cur_from + len);
                compiled.hits(doc, 0, end, true, 1).into_iter().next()
            })?;
            (found.range != (cur_from..cur_to)).then_some(found.range)
        }
        Compiled::Regex { .. } => compiled
            .hits(doc, cur_to, doc.len(), false, 1)
            .into_iter()
            .next()
            .or_else(|| compiled.hits(doc, 0, cur_from, false, 1).into_iter().next())
            .map(|h| h.range),
    }
}

/// `query.prevMatch(state, curFrom, curTo)`.
pub fn prev_match(doc: &str, q: &SearchQuery, cur_from: usize, cur_to: usize) -> Option<Range<usize>> {
    let compiled = compile(q).ok()?;
    let last_in = |from: usize, to: usize, overlapping: bool| {
        compiled.hits(doc, from, to, overlapping, usize::MAX).into_iter().last().map(|h| h.range)
    };
    match &compiled {
        Compiled::Literal { needle, .. } => {
            let len = needle.iter().map(|c| c.len_utf8()).sum::<usize>();
            let found = last_in(0, cur_from, true).or_else(|| last_in(cur_to.saturating_sub(len), doc.len(), true))?;
            (found != (cur_from..cur_to)).then_some(found)
        }
        Compiled::Regex { .. } => last_in(0, cur_from, false).or_else(|| last_in(cur_to, doc.len(), false)),
    }
}

// ---------------------------------------------------------------- replacement

/// CodeMirror's `unquote`: `\n`, `\r`, `\t` and `\\` in a replacement (regex mode).
fn unquote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some('n') => {
                    out.push('\n');
                    chars.next();
                    continue;
                }
                Some('r') => {
                    out.push('\r');
                    chars.next();
                    continue;
                }
                Some('t') => {
                    out.push('\t');
                    chars.next();
                    continue;
                }
                Some('\\') => {
                    out.push('\\');
                    chars.next();
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

/// `RegExpQuery.getReplacement` / `StringQuery.getReplacement`.
pub fn get_replacement(q: &SearchQuery, replace: &str, hit: &Hit) -> String {
    if !q.regex {
        return replace.to_string();
    }
    static REF: OnceLock<Regex> = OnceLock::new();
    let re = REF.get_or_init(|| Regex::new(r"\$([$&]|[0-9]+)").expect("replacement refs"));
    let unquoted = unquote(replace);
    re.replace_all(&unquoted, |m: &regex::Captures<'_>| {
        let i = &m[1];
        if i == "&" {
            return hit.groups.first().cloned().flatten().unwrap_or_default();
        }
        if i == "$" {
            return "$".to_string();
        }
        for l in (1..=i.len()).rev() {
            let n: usize = i[..l].parse().unwrap_or(0);
            if n > 0 && n < hit.groups.len() {
                // `result.match[n] + rest`: an unmatched group prints as `undefined`.
                return format!("{}{}", hit.groups[n].clone().unwrap_or_else(|| "undefined".into()), &i[l..]);
            }
        }
        m[0].to_string()
    })
    .into_owned()
}

/// CodeMirror `replaceAll`: every match of the whole document replaced; `None` without matches.
pub fn replace_all(doc: &str, q: &SearchQuery, replace: &str, selection: &Selection) -> Option<CommandResult> {
    let hits = find_hits_unscoped(doc, q).ok()?;
    if hits.is_empty() {
        return None;
    }
    let edits = hits.iter().map(|h| Edit::replace(h.range.clone(), get_replacement(q, replace, h))).collect();
    Some(CommandResult::mapped(edits, selection, -1))
}

fn find_hits_unscoped(doc: &str, q: &SearchQuery) -> Result<Vec<Hit>, String> {
    let unscoped = SearchQuery { in_selection: None, ..q.clone() };
    find_hits(doc, &unscoped, usize::MAX)
}

/// `computeReplacementForMatch` (the panel's in-selection path): in regex mode the pattern is
/// run again on the matched text alone (flag `i` unless case-sensitive), `$&` and `$n` are
/// filled from it. An unmatched or invalid pattern gives the replacement as typed.
pub fn compute_replacement_for_match(q: &SearchQuery, replace: &str, matched_text: &str) -> String {
    if !q.regex {
        return replace.to_string();
    }
    let Ok(re) = RegexBuilder::new(&q.text).case_insensitive(!q.case_sensitive).build() else {
        return replace.to_string();
    };
    let Some(m) = re.captures(matched_text) else { return replace.to_string() };
    static REF: OnceLock<Regex> = OnceLock::new();
    let refs = REF.get_or_init(|| Regex::new(r"\$([0-9]+|&)").expect("replacement refs"));
    refs.replace_all(replace, |r: &regex::Captures<'_>| {
        let reference = &r[1];
        if reference == "&" {
            return m.get(0).map_or("", |g| g.as_str()).to_string();
        }
        match reference.parse::<usize>() {
            Ok(idx) if idx < m.len() => m.get(idx).map_or("", |g| g.as_str()).to_string(),
            _ => format!("${reference}"),
        }
    })
    .into_owned()
}

/// The in-selection "Replace all": every in-scope match replaced through
/// [`compute_replacement_for_match`]; `None` without matches.
pub fn replace_all_scoped(doc: &str, q: &SearchQuery, replace: &str, selection: &Selection) -> Option<CommandResult> {
    let matches = find_matches(doc, q, usize::MAX).ok()?;
    if matches.is_empty() {
        return None;
    }
    let edits = matches
        .into_iter()
        .map(|m| {
            let text = compute_replacement_for_match(q, replace, super::slice_doc(doc, m.start, m.end));
            Edit::replace(m, text)
        })
        .collect();
    Some(CommandResult::mapped(edits, selection, -1))
}

/// CodeMirror `replaceNext`: the match at the selection is replaced when the selection is exactly
/// a match; either way the selection goes to the next match (after the change). `None` without
/// a match or in an invalid query. The edits are empty when only the selection moved.
pub fn replace_next(doc: &str, q: &SearchQuery, replace: &str, selection: &Selection) -> Option<CommandResult> {
    let main = selection.main_range();
    let (from, to) = (main.from(), main.to());
    let next = next_match(doc, q, from, from)?;
    let mut edits = Vec::new();
    if next.start == from && next.end == to {
        let hit = find_hits_unscoped(doc, q).ok()?.into_iter().find(|h| h.range == next)?;
        edits.push(Edit::replace(next.clone(), get_replacement(q, replace, &hit)));
    }
    let moved = Selection::single(next.start, next.end).map(&edits, -1);
    Some(CommandResult { edits, selection: moved })
}

// ---------------------------------------------------------------- selection helpers

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Next,
    Prev,
}

/// `findSearchMatch(matches, cursor, direction, accept)`.
pub fn find_search_match(
    matches: &[Range<usize>],
    cursor: usize,
    direction: Direction,
    accept: impl Fn(&Range<usize>) -> bool,
) -> Option<Range<usize>> {
    let mut wrapped: Option<&Range<usize>> = None;
    let mut target: Option<&Range<usize>> = None;
    for m in matches {
        if !accept(m) {
            continue;
        }
        match direction {
            Direction::Next => {
                wrapped.get_or_insert(m);
                if m.start >= cursor {
                    return Some(m.clone());
                }
            }
            Direction::Prev => {
                wrapped = Some(m);
                if m.end <= cursor {
                    target = Some(m);
                }
            }
        }
    }
    target.or(wrapped).cloned()
}

/// `isMatchCovered`: a selection range holds the whole match.
fn is_match_covered(selection: &Selection, m: &Range<usize>) -> bool {
    let low = selection.ranges.partition_point(|r| r.from() <= m.start);
    low > 0 && selection.ranges[low - 1].to() >= m.end
}

/// `appendSearchMatchSelection`: the selection plus the next / previous match not yet selected,
/// as the main range. `None` when every match is selected.
pub fn append_search_match_selection(
    selection: &Selection,
    matches: &[Range<usize>],
    direction: Direction,
) -> Option<Selection> {
    let head = selection.main_range().head;
    let target = find_search_match(matches, head, direction, |m| !is_match_covered(selection, m))?;
    let mut ranges = vec![Sel::new(target.start, target.end)];
    ranges.extend(selection.ranges.iter().copied());
    Some(Selection::create(ranges, 0))
}

/// `selectionRangesForSearchMatches` for `selectAllMatches`: the first `limit` matches as one
/// selection, and whether more were found (`selectionLimitReached`).
pub fn select_all_matches(doc: &str, q: &SearchQuery, limit: usize) -> Option<(Selection, bool)> {
    let matches = find_matches(doc, q, limit + 1).ok()?;
    let reached = matches.len() > limit;
    let ranges: Vec<Sel> = matches.into_iter().take(limit).map(|m| Sel::new(m.start, m.end)).collect();
    (!ranges.is_empty()).then(|| (Selection::create(ranges, 0), reached))
}

/// `isSearchAddSelectionModifier`: Cmd on macOS, Ctrl elsewhere (clicking next / previous adds
/// a selection instead of moving it).
pub fn is_add_selection_modifier(mac: bool, meta: bool, ctrl: bool) -> bool {
    if mac {
        meta
    } else {
        ctrl
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "SELECT id, name FROM users\nWHERE name = 'Name'";

    fn ranges(doc: &str, text: &str, cs: bool, re: bool) -> Vec<Range<usize>> {
        find_matches(doc, &SearchQuery::new(text, cs, re), usize::MAX).expect("valid")
    }

    #[test]
    fn plain_search_ignores_case_unless_asked() {
        assert_eq!(ranges(DOC, "name", false, false).len(), 3);
        assert_eq!(ranges(DOC, "name", true, false), vec![11..15, 33..37]);
    }

    #[test]
    fn invalid_patterns_are_reported() {
        assert!(find_matches(DOC, &SearchQuery::new("(", false, true), 10).is_err());
        assert!(find_matches(DOC, &SearchQuery::new("(?i)id", false, true), 10).is_err());
        assert!(find_matches(DOC, &SearchQuery::new("", false, false), 10).is_err());
        assert!(!SearchQuery::new("[", false, true).is_valid());
    }

    #[test]
    fn regex_search_and_line_anchors() {
        assert_eq!(ranges(DOC, "^WHERE", true, true), vec![27..32]);
        assert_eq!(ranges(DOC, "users$", true, true), vec![21..26]);
    }

    #[test]
    fn empty_regex_matches_follow_the_cursor() {
        assert_eq!(ranges("ab\ncd", "^", false, true), vec![0..0, 3..3]);
    }

    #[test]
    fn next_and_previous_wrap() {
        let q = SearchQuery::new("name", true, false);
        assert_eq!(next_match(DOC, &q, 11, 15), Some(33..37));
        assert_eq!(next_match(DOC, &q, 33, 37), Some(11..15));
        assert_eq!(prev_match(DOC, &q, 11, 11), Some(33..37));
    }

    #[test]
    fn replacement_references() {
        let q = SearchQuery::new("(a)(b)?", false, true);
        let doc = "ab";
        let hit = &find_hits(doc, &q, 10).expect("valid")[0];
        assert_eq!(get_replacement(&q, "<$&|$1|$2|$$>", hit), "<ab|a|b|$>");
        assert_eq!(compute_replacement_for_match(&q, "$1-$9", "ab"), "a-$9");
    }

    #[test]
    fn replace_all_is_one_edit_set() {
        let q = SearchQuery::new("a", true, false);
        let result = replace_all("a-a", &q, "bb", &Selection::cursor(0)).expect("handled");
        assert_eq!(result.apply("a-a"), "bb-bb");
    }

    #[test]
    fn add_selection_skips_selected_matches() {
        let matches = vec![0..2, 5..7, 9..11];
        let selection = Selection::single(0, 2);
        let next = append_search_match_selection(&selection, &matches, Direction::Next).expect("next");
        assert_eq!(next.pairs(), vec![(0, 2), (5, 7)]);
        assert_eq!(next.main_range().range(), 5..7);
    }

    #[test]
    fn select_all_stops_at_the_limit() {
        let (selection, reached) = select_all_matches("aaaa", &SearchQuery::new("a", true, false), 3).expect("matches");
        assert_eq!((selection.ranges.len(), reached), (3, true));
    }
}
