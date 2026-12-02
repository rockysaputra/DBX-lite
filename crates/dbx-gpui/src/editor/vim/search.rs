//! codemirror-vim search: `parseQuery`, the adapter's `getSearchCursor` (CodeMirror's
//! `RegExpCursor`), `findNext`, `findNextFromAndToInclusive` and the `:s` replacement string.
//!
//! Patterns are JavaScript regular expressions (`pcre` is on by default) run on the Rust `regex`
//! engine with the `m` flag, as the adapter does. Look-around and back-references are not supported
//! there and report "Invalid regex", like any other pattern the engine rejects.

use std::fmt;

use regex::{Regex, RegexBuilder};

use super::doc::{Doc, Pos, INF};

/// A search query: the `RegExp` codemirror-vim keeps in `vimGlobalState.query`.
#[derive(Clone)]
pub struct Query {
    /// `regexp.source`.
    pub source: String,
    pub ignore_case: bool,
    re: Regex,
}

impl fmt::Debug for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

impl PartialEq for Query {
    /// `regexEqual`.
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.ignore_case == other.ignore_case
    }
}

impl fmt::Display for Query {
    /// `String(regexp)`: `/source/flags`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}/{}", self.source, if self.ignore_case { "im" } else { "m" })
    }
}

/// `new RegExp(pattern).source`: unescaped `/` outside a class becomes `\/`, empty is `(?:)`.
pub fn regexp_source(pattern: &str) -> String {
    if pattern.is_empty() {
        return "(?:)".into();
    }
    let mut out = String::with_capacity(pattern.len());
    let mut escaped = false;
    let mut in_class = false;
    for c in pattern.chars() {
        if escaped {
            out.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' => {
                escaped = true;
                out.push(c);
            }
            '[' => {
                in_class = true;
                out.push(c);
            }
            ']' => {
                in_class = false;
                out.push(c);
            }
            '/' if !in_class => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// The adapter's brace escaping (`getSearchCursor`): a `{` or `}` that is not a quantifier is
/// literal in JavaScript but not in Rust.
fn escape_lone_braces(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            out.push(c);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '{' {
            // `{n}`, `{n,}`, `{n,m}`, `{,m}`.
            let mut j = i + 1;
            let mut digits_before = 0;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
                digits_before += 1;
            }
            let mut ok = false;
            if j < chars.len() && chars[j] == '}' && digits_before > 0 {
                ok = true;
            } else if j < chars.len() && chars[j] == ',' {
                let mut k = j + 1;
                let mut digits_after = 0;
                while k < chars.len() && chars[k].is_ascii_digit() {
                    k += 1;
                    digits_after += 1;
                }
                if k < chars.len() && chars[k] == '}' && (digits_before > 0 || digits_after > 0) {
                    ok = true;
                    j = k;
                }
            }
            if ok {
                out.extend(&chars[i..=j]);
                i = j + 1;
                continue;
            }
            out.push_str("\\{");
            i += 1;
            continue;
        }
        if c == '}' {
            out.push_str("\\}");
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

impl Query {
    /// `new RegExp(source, ignoreCase ? 'im' : 'm')`.
    pub fn new(pattern: &str, ignore_case: bool) -> Result<Query, String> {
        let source = regexp_source(pattern);
        if pattern.contains("(?<=") || pattern.contains("(?<!") || pattern.contains("(?=") || pattern.contains("(?!") {
            return Err("look-around is not supported".into());
        }
        let rust = escape_lone_braces(if pattern.is_empty() { "(?:)" } else { pattern });
        let re = RegexBuilder::new(&rust)
            .multi_line(true)
            .case_insensitive(ignore_case)
            .size_limit(10 << 20)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Query { source, ignore_case, re })
    }

    pub fn regex(&self) -> &Regex {
        &self.re
    }

    /// `query.test(line)`.
    pub fn test(&self, text: &str) -> bool {
        self.re.is_match(text)
    }
}

/// `findUnescapedSeparators(str, separator)`: character indexes.
pub fn find_unescaped_separators(s: &str, separator: char) -> Vec<usize> {
    let mut escape_next = false;
    let mut out = Vec::new();
    for (i, c) in s.chars().enumerate() {
        if !escape_next && c == separator {
            out.push(i);
        }
        escape_next = !escape_next && c == '\\';
    }
    out
}

/// `splitBySeparator(argString, separator)`: `None` when the string does not start with it.
pub fn split_by_separator(s: &str, separator: char) -> Option<Vec<String>> {
    let slashes = find_unescaped_separators(s, separator);
    if slashes.is_empty() {
        return Some(Vec::new());
    }
    if slashes[0] != 0 {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut tokens = Vec::new();
    for (i, &at) in slashes.iter().enumerate() {
        let end = slashes.get(i + 1).copied().unwrap_or(chars.len());
        tokens.push(chars[at + 1..end].iter().collect());
    }
    Some(tokens)
}

/// `parseQuery(query, ignoreCase, smartCase)` without the `/` register write (callers do it).
/// `Ok(None)` is an empty pattern.
pub fn parse_query(query: &str, ignore_case: bool, smart_case: bool) -> Result<Option<Query>, String> {
    let slashes = find_unescaped_separators(query, '/');
    let chars: Vec<char> = query.chars().collect();
    let (regex_part, force_ignore_case) = match slashes.first() {
        None => (query.to_string(), false),
        Some(&at) => {
            let flags: String = chars[at..].iter().collect();
            (chars[..at].iter().collect::<String>(), flags.contains('i'))
        }
    };
    if regex_part.is_empty() {
        return Ok(None);
    }
    let mut ignore = ignore_case;
    if smart_case {
        ignore = !regex_part.chars().any(|c| c.is_ascii_uppercase());
    }
    Query::new(&regex_part, ignore || force_ignore_case).map(Some)
}

/// `escapeRegex`.
pub fn escape_regex(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if ".?*+$[]/\\(){}|-".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// One match: offsets in the document and the capture groups.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub from: usize,
    pub to: usize,
    pub groups: Vec<Option<String>>,
}

/// The document text a regex runs on, with every line break as `\n`, and the way back to raw
/// offsets.
struct Normalized {
    text: String,
    /// Normalized offsets where a raw `\r\n` was folded to `\n` (each one byte shorter).
    folds: Vec<usize>,
}

impl Normalized {
    fn new(raw: &str) -> Self {
        if !raw.contains('\r') {
            return Normalized { text: raw.to_string(), folds: Vec::new() };
        }
        let mut text = String::with_capacity(raw.len());
        let mut folds = Vec::new();
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < raw.len() {
            if bytes[i] == b'\r' {
                if bytes.get(i + 1) == Some(&b'\n') {
                    folds.push(text.len());
                    i += 2;
                } else {
                    i += 1;
                }
                text.push('\n');
                continue;
            }
            let ch = raw[i..].chars().next().expect("char");
            text.push(ch);
            i += ch.len_utf8();
        }
        Normalized { text, folds }
    }

    fn to_raw(&self, norm: usize) -> usize {
        norm + self.folds.partition_point(|&f| f < norm)
    }

    fn to_norm(&self, raw: usize) -> usize {
        let mut norm = raw;
        for &f in &self.folds {
            if self.to_raw(f) < raw {
                norm -= 1;
            } else {
                break;
            }
        }
        norm.min(self.text.len())
    }
}

fn groups(caps: &regex::Captures<'_>) -> Vec<Option<String>> {
    caps.iter().map(|g| g.map(|m| m.as_str().to_string())).collect()
}

/// The first match at or after `from` (`RegExpCursor(doc, from).next()`).
fn next_match(doc: &Doc, query: &Query, from: usize) -> Option<Match> {
    if from > doc.len() {
        return None;
    }
    let n = Normalized::new(doc.text());
    let mut start = n.to_norm(from);
    while start < n.text.len() && !n.text.is_char_boundary(start) {
        start += 1;
    }
    let caps = query.re.captures_at(&n.text, start)?;
    let m = caps.get(0).expect("group 0");
    Some(Match { from: n.to_raw(m.start()), to: n.to_raw(m.end()), groups: groups(&caps) })
}

/// The last match inside `[0, to]` (`prevMatchInRange(0, to)`).
fn prev_match(doc: &Doc, query: &Query, to: usize) -> Option<Match> {
    let n = Normalized::new(doc.text());
    let end = n.to_norm(to);
    let mut end_char = end;
    while !n.text.is_char_boundary(end_char) {
        end_char -= 1;
    }
    let hay = &n.text[..end_char];
    let mut last = None;
    for caps in query.re.captures_iter(hay) {
        last = Some(caps);
    }
    last.map(|caps| {
        let m = caps.get(0).expect("group 0");
        Match { from: n.to_raw(m.start()), to: n.to_raw(m.end()), groups: groups(&caps) }
    })
}

/// The adapter's `getSearchCursor(query, pos)`.
#[derive(Debug, Clone)]
pub struct SearchCursor {
    query: Query,
    first: usize,
    last: Option<Match>,
    after_empty_match: bool,
}

impl SearchCursor {
    pub fn new(doc: &Doc, query: &Query, pos: Pos) -> Self {
        SearchCursor { query: query.clone(), first: doc.index_from_pos(pos), last: None, after_empty_match: false }
    }

    /// `find(back)`: the match, or `None`.
    pub fn find(&mut self, doc: &Doc, back: bool) -> Option<Match> {
        if back {
            let end_at = match &self.last {
                Some(l) => {
                    if self.after_empty_match {
                        l.to.saturating_sub(1)
                    } else {
                        l.from
                    }
                }
                None => self.first,
            };
            self.last = prev_match(doc, &self.query, end_at);
        } else {
            let start = match &self.last {
                Some(l) => {
                    if self.after_empty_match {
                        l.to + 1
                    } else {
                        l.to
                    }
                }
                None => self.first,
            };
            self.last = next_match(doc, &self.query, start);
        }
        self.after_empty_match = self.last.as_ref().is_some_and(|l| l.from == l.to);
        self.last.clone()
    }

    pub fn find_next(&mut self, doc: &Doc) -> Option<Match> {
        self.find(doc, false)
    }

    pub fn from(&self, doc: &Doc) -> Option<Pos> {
        self.last.as_ref().map(|l| doc.pos_from_index(l.from))
    }

    pub fn to(&self, doc: &Doc) -> Option<Pos> {
        self.last.as_ref().map(|l| doc.pos_from_index(l.to))
    }

    pub fn current(&self) -> Option<&Match> {
        self.last.as_ref()
    }

    /// After `replace(text)` in the document: the match now covers the new text.
    pub fn replaced(&mut self, new_len: usize) {
        if let Some(l) = self.last.as_mut() {
            l.to = l.from + new_len;
        }
    }
}

/// `findNext(cm, prev, query, repeat)` from `pos`.
pub fn find_next(doc: &Doc, pos: Pos, prev: bool, query: &Query, repeat: i64) -> Option<Pos> {
    let mut cursor = SearchCursor::new(doc, query, pos);
    for i in 0..repeat.max(1) {
        let mut found = cursor.find(doc, prev);
        if i == 0 && found.is_some() && cursor.from(doc) == Some(pos) {
            let last_end = if prev { cursor.from(doc) } else { cursor.to(doc) }.expect("match");
            found = cursor.find(doc, prev);
            if let Some(m) = &found {
                if m.from == m.to && cursor.from(doc) == Some(last_end) && doc.line_len(last_end.line) == last_end.ch {
                    found = cursor.find(doc, prev);
                }
            }
        }
        if found.is_none() {
            let start = if prev { Pos::new(doc.last_line(), INF) } else { Pos::new(doc.first_line(), 0) };
            cursor = SearchCursor::new(doc, query, start);
            cursor.find(doc, prev)?;
        }
    }
    cursor.from(doc)
}

/// `findNextFromAndToInclusive`: `[from, to]` of the match.
pub fn find_next_from_and_to_inclusive(
    doc: &Doc,
    pos: Pos,
    prev: bool,
    query: &Query,
    repeat: i64,
    visual_mode: bool,
) -> Option<(Pos, Pos)> {
    let mut cursor = SearchCursor::new(doc, query, pos);
    let found = cursor.find(doc, !prev);
    if !visual_mode && found.is_some() && cursor.from(doc) == Some(pos) {
        cursor.find(doc, !prev);
    }
    for _ in 0..repeat.max(1) {
        if cursor.find(doc, prev).is_none() {
            let start = if prev { Pos::new(doc.last_line(), INF) } else { Pos::new(doc.first_line(), 0) };
            cursor = SearchCursor::new(doc, query, start);
            cursor.find(doc, prev)?;
        }
    }
    Some((cursor.from(doc)?, cursor.to(doc)?))
}

/// The `:s` replacement with `pcre`: `unescapeRegexReplace(replacePart.replace(/([^\\])&/g, "$1$$&"))`.
pub fn pcre_replace_part(part: &str) -> String {
    // `([^\\])&` → `$1$&`: an `&` after a non-backslash means the whole match.
    let chars: Vec<char> = part.chars().collect();
    let mut amp = String::with_capacity(part.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i] != '\\' && chars[i + 1] == '&' {
            amp.push(chars[i]);
            amp.push_str("$&");
            i += 2;
            continue;
        }
        amp.push(chars[i]);
        i += 1;
    }
    unescape_regex_replace(&amp)
}

/// `unescapeRegexReplace`.
pub fn unescape_regex_replace(s: &str) -> String {
    const UNESCAPES: [(&str, &str); 6] =
        [("\\/", "/"), ("\\\\", "\\"), ("\\n", "\n"), ("\\r", "\r"), ("\\t", "\t"), ("\\&", "&")];
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        if let Some(i) = rest.find('\\') {
            out.push_str(&rest[..i]);
            rest = &rest[i..];
        } else {
            out.push_str(rest);
            break;
        }
        if let Some((from, to)) = UNESCAPES.iter().find(|(from, _)| rest.starts_with(from)) {
            out.push_str(to);
            rest = &rest[from.len()..];
        } else {
            let c = rest.chars().next().expect("backslash");
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// `doReplace`'s `replaceWith.replace(/\$(\d{1,3}|[$&])/g, …)` for one match.
pub fn expand_replacement(replace_with: &str, groups: &[Option<String>]) -> String {
    let chars: Vec<char> = replace_with.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '$' {
                out.push('$');
                i += 2;
                continue;
            }
            if next == '&' {
                out.push_str(groups.first().cloned().flatten().as_deref().unwrap_or(""));
                i += 2;
                continue;
            }
            if next.is_ascii_digit() {
                let mut j = i + 1;
                while j < chars.len() && j < i + 4 && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let x: String = chars[i + 1..j].iter().collect();
                let mut x1 = x.clone();
                while !x1.is_empty() && x1.parse::<usize>().unwrap_or(usize::MAX) >= groups.len() {
                    x1.pop();
                }
                if x1.is_empty() {
                    out.push('$');
                    out.push_str(&x);
                } else {
                    let n: usize = x1.parse().expect("digits");
                    out.push_str(groups.get(n).cloned().flatten().as_deref().unwrap_or(""));
                    out.push_str(&x[x1.len()..]);
                }
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_display_matches_regexp_to_string() {
        let q = parse_query("zzz", true, true).unwrap().unwrap();
        assert_eq!(q.to_string(), "/zzz/im");
        let q = parse_query("ID", true, true).unwrap().unwrap();
        assert_eq!(q.to_string(), "/ID/m");
        let q = parse_query("a/g", true, true).unwrap().unwrap();
        assert_eq!(q.to_string(), "/a/im");
    }

    #[test]
    fn find_next_wraps_and_skips_the_match_under_the_cursor() {
        let doc = Doc::cursor_at("foo bar baz\nqux quux", 0);
        let q = parse_query("qu", true, true).unwrap().unwrap();
        assert_eq!(find_next(&doc, Pos::new(0, 0), false, &q, 1), Some(Pos::new(1, 0)));
        assert_eq!(find_next(&doc, Pos::new(1, 0), false, &q, 1), Some(Pos::new(1, 4)));
        assert_eq!(find_next(&doc, Pos::new(1, 4), false, &q, 1), Some(Pos::new(1, 0)));
        assert_eq!(find_next(&doc, Pos::new(1, 0), true, &q, 1), Some(Pos::new(1, 4)));
    }

    #[test]
    fn replacement_groups() {
        let groups = vec![Some("ab".to_string()), Some("a".to_string())];
        assert_eq!(expand_replacement("[$1|$&|$$|$9]", &groups), "[a|ab|$|$9]");
        assert_eq!(pcre_replace_part("x&y\\/"), "x$&y/");
    }

    #[test]
    fn lone_braces_are_literal() {
        let q = Query::new("{k", false).unwrap();
        assert!(q.test("a{k"));
        let q = Query::new("a{2}", false).unwrap();
        assert!(q.test("aa"));
    }
}
