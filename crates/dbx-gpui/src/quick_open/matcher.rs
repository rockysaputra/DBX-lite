//! `matchQuickOpenText` (`composables/useQuickOpen.ts:60-232`): the Quick Open matcher.
//!
//! Its score bands (exact 1, initials 100 / 150, prefix 200 / 250, word-prefix 300, substring 400,
//! fuzzy 500) are not the ones of `sql::completion::ranking::identifier_match_score` (a CodeMirror
//! style score, higher is better, 1200 and up), and the highlight indices differ, so the existing
//! scorers do not apply. Only the pinyin data of that module is reused ([`contains_han`] and the
//! per-character initials), as Vue reuses `lib/common/pinyin.ts`.
//!
//! Indices are UTF-16 code unit offsets into the text, as in JavaScript, so a test vector of the
//! Vue spec carries over unchanged; [`highlight_segments`] turns them into runs of characters.

use crate::sql::completion::ranking::{contains_han, pinyin_first_letters};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchKind {
    Exact,
    Initials,
    Prefix,
    WordPrefix,
    Substring,
    Fuzzy,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuickOpenMatch {
    pub kind: MatchKind,
    /// Lower is better; `INFINITY` for an empty query.
    pub score: f64,
    /// UTF-16 offsets of the matched characters in the text.
    pub indices: Vec<usize>,
}

/// One character of the text with its UTF-16 offset.
struct Chars {
    chars: Vec<char>,
    /// UTF-16 offset of each character.
    units: Vec<usize>,
    /// The text's length in UTF-16 units (`text.length`).
    len: usize,
}

impl Chars {
    fn new(text: &str) -> Chars {
        let mut units = Vec::new();
        let mut at = 0;
        let chars: Vec<char> = text.chars().collect();
        for c in &chars {
            units.push(at);
            at += c.len_utf16();
        }
        Chars { chars, units, len: at }
    }

    /// The UTF-16 offsets of `count` characters from character `start`.
    fn range(&self, start: usize, count: usize) -> Vec<usize> {
        (start..start + count).map(|index| self.units[index]).collect()
    }
}

/// `toLowerCase`, character by character (a character that lowercases to several keeps itself, so
/// the offsets stay aligned).
fn lower(c: char) -> char {
    let mut it = c.to_lowercase();
    match (it.next(), it.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

fn lower_chars(text: &[char]) -> Vec<char> {
    text.iter().map(|c| lower(*c)).collect()
}

/// `IDENTIFIER_SEPARATOR_RE`.
fn is_separator(c: char) -> bool {
    matches!(c, '_' | '-' | '.' | ' ' | '/' | '\\')
}

struct Word {
    /// Character range in the text.
    start: usize,
    end: usize,
}

/// `identifierWords`: split at separators, and where a lowercase ASCII letter is followed by an
/// uppercase one.
fn identifier_words(text: &[char]) -> Vec<Word> {
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    let mut push = |start: Option<usize>, end: usize| {
        if let Some(start) = start.filter(|start| end > *start) {
            words.push(Word { start, end });
        }
    };
    for (index, c) in text.iter().enumerate() {
        if is_separator(*c) {
            push(start, index);
            start = None;
            continue;
        }
        match start {
            None => start = Some(index),
            Some(_) => {
                let previous = text[index - 1];
                if previous.is_ascii_lowercase() && c.is_ascii_uppercase() {
                    push(start, index);
                    start = Some(index);
                }
            }
        }
    }
    push(start, text.len());
    words
}

#[derive(Clone)]
struct PrefixState {
    query_index: usize,
    first_word: isize,
    last_word: isize,
    used_words: usize,
    /// Character indices.
    indices: Vec<usize>,
}

fn state_score(state: &PrefixState) -> isize {
    if state.used_words == 0 {
        return 0;
    }
    (state.last_word - state.first_word - state.used_words as isize + 1) * 10 + state.used_words as isize
}

/// `matchWordPrefixes`: the query as the concatenation of prefixes of at least two words, in order.
/// The states keep the insertion order of the JavaScript `Map`, which decides ties.
fn match_word_prefixes(lower_text: &[char], words: &[Word], query: &[char]) -> Option<Vec<usize>> {
    let key = |state: &PrefixState| (state.query_index, state.used_words);
    let mut states: Vec<PrefixState> =
        vec![PrefixState { query_index: 0, first_word: -1, last_word: -1, used_words: 0, indices: Vec::new() }];
    for (word_index, word) in words.iter().enumerate() {
        let word_chars = &lower_text[word.start..word.end];
        let mut next = states.clone();
        for state in &states {
            let max = word_chars.len().min(query.len() - state.query_index);
            for length in 1..=max {
                if word_chars[..length] != query[state.query_index..state.query_index + length] {
                    break;
                }
                let mut indices = state.indices.clone();
                indices.extend(word.start..word.start + length);
                let candidate = PrefixState {
                    query_index: state.query_index + length,
                    first_word: if state.used_words == 0 { word_index as isize } else { state.first_word },
                    last_word: word_index as isize,
                    used_words: state.used_words + 1,
                    indices,
                };
                match next.iter().position(|current| key(current) == key(&candidate)) {
                    Some(at) => {
                        if state_score(&candidate) < state_score(&next[at]) {
                            next[at] = candidate;
                        }
                    }
                    None => next.push(candidate),
                }
            }
        }
        states = next;
    }
    let mut best: Option<&PrefixState> = None;
    for state in states.iter().filter(|state| state.query_index == query.len() && state.used_words >= 2) {
        if best.is_none_or(|current| state_score(state) < state_score(current)) {
            best = Some(state);
        }
    }
    best.map(|state| state.indices.clone())
}

/// `pinyinLetterPositions`: the character indices that feed [`pinyin_first_letters`] (`\p{Script=Han}`,
/// ASCII letters and digits).
fn pinyin_letter_positions(text: &[char]) -> Vec<usize> {
    text.iter()
        .enumerate()
        .filter(|(_, c)| c.is_ascii_alphanumeric() || contains_han(&c.to_string()))
        .map(|(index, _)| index)
        .collect()
}

/// `matchQuickOpenText(query, text)`: `None` when the text does not match.
pub fn match_quick_open_text(query: &str, text: &str) -> Option<QuickOpenMatch> {
    let query_chars: Vec<char> = lower_chars(&query.trim().chars().collect::<Vec<_>>());
    if query_chars.is_empty() {
        return Some(QuickOpenMatch { kind: MatchKind::Exact, score: f64::INFINITY, indices: Vec::new() });
    }
    let source = Chars::new(text);
    let lower_text = lower_chars(&source.chars);
    let query_len: usize = query_chars.iter().map(|c| c.len_utf16()).sum();

    if lower_text == query_chars {
        return Some(QuickOpenMatch {
            kind: MatchKind::Exact,
            score: 1.,
            indices: source.range(0, source.chars.len()),
        });
    }

    let words = identifier_words(&source.chars);
    let initials: Vec<char> = words.iter().map(|word| lower_text[word.start]).collect();
    if words.len() >= 2 && initials == query_chars {
        return Some(QuickOpenMatch {
            kind: MatchKind::Initials,
            score: 100. + words.len().min(99) as f64,
            indices: words.iter().map(|word| source.units[word.start]).collect(),
        });
    }

    if lower_text.starts_with(&query_chars) {
        return Some(QuickOpenMatch {
            kind: MatchKind::Prefix,
            score: 200. + (source.len.saturating_sub(query_len)).min(99) as f64,
            indices: source.range(0, query_chars.len()),
        });
    }

    // DataGrip-style pinyin initials, tried only after the literal matches fail.
    let pinyin_query = query_chars.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let is_pinyin = pinyin_query && contains_han(text);
    if is_pinyin {
        let letters = pinyin_first_letters(text);
        let query_text: String = query_chars.iter().collect();
        let positions = pinyin_letter_positions(&source.chars);
        if letters == query_text {
            return Some(QuickOpenMatch {
                kind: MatchKind::Initials,
                score: 150. + source.len.min(99) as f64,
                indices: positions.iter().map(|index| source.units[*index]).collect(),
            });
        }
        if letters.starts_with(&query_text) {
            return Some(QuickOpenMatch {
                kind: MatchKind::Prefix,
                score: 250. + source.len.saturating_sub(query_len).min(99) as f64,
                indices: positions.iter().take(query_chars.len()).map(|index| source.units[*index]).collect(),
            });
        }
    }

    if let Some(indices) = match_word_prefixes(&lower_text, &words, &query_chars) {
        return Some(QuickOpenMatch {
            kind: MatchKind::WordPrefix,
            score: 300. + source.len.saturating_sub(query_len).min(99) as f64,
            indices: indices.into_iter().map(|index| source.units[index]).collect(),
        });
    }

    if let Some(index) = find_sub(&lower_text, &query_chars) {
        return Some(QuickOpenMatch {
            kind: MatchKind::Substring,
            score: 400. + source.units[index].min(99) as f64,
            indices: source.range(index, query_chars.len()),
        });
    }

    if query_len < 2 {
        return None;
    }
    let mut indices = Vec::new();
    let mut qi = 0;
    for (index, c) in lower_text.iter().enumerate() {
        if qi >= query_chars.len() {
            break;
        }
        if *c != query_chars[qi] {
            continue;
        }
        indices.push(index);
        qi += 1;
    }
    if qi == query_chars.len() {
        let span = source.units[*indices.last().expect("matched")] + 1 - source.units[indices[0]];
        return Some(QuickOpenMatch {
            kind: MatchKind::Fuzzy,
            score: 500. + span.saturating_sub(query_len).min(99) as f64,
            indices: indices.into_iter().map(|index| source.units[index]).collect(),
        });
    }

    // The non-contiguous pinyin fallback ("zj" against the initials "zzj").
    if is_pinyin {
        let letters = pinyin_first_letters(text);
        let positions = pinyin_letter_positions(&source.chars);
        let mut letter_indices = Vec::new();
        let mut qi = 0;
        let mut count = 0;
        for letter in letters.chars() {
            if qi >= query_chars.len() {
                break;
            }
            if letter == query_chars[qi] {
                let index = positions.get(count).copied().unwrap_or(count);
                letter_indices.push(source.units.get(index).copied().unwrap_or(index));
                qi += 1;
            }
            count += 1;
        }
        if qi == query_chars.len() {
            let span = letter_indices[letter_indices.len() - 1] + 1 - letter_indices[0];
            return Some(QuickOpenMatch {
                kind: MatchKind::Fuzzy,
                score: 500. + span.saturating_sub(query_len).min(99) as f64,
                indices: letter_indices,
            });
        }
    }
    None
}

fn find_sub(haystack: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|start| haystack[*start..*start + needle.len()] == *needle)
}

/// `getHighlightedLabel`: the label as runs, each marked highlighted or not. A blank query or no
/// indices gives the whole label.
pub fn highlight_segments(label: &str, indices: &[usize]) -> Vec<(String, bool)> {
    if indices.is_empty() {
        return vec![(label.to_string(), false)];
    }
    let mut parts: Vec<(String, bool)> = Vec::new();
    let mut unit = 0;
    for c in label.chars() {
        let on = indices.contains(&unit);
        unit += c.len_utf16();
        match parts.last_mut() {
            Some((text, highlighted)) if *highlighted == on => text.push(c),
            _ => parts.push((c.to_string(), on)),
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(query: &str, text: &str) -> Option<MatchKind> {
        match_quick_open_text(query, text).map(|m| m.kind)
    }

    /// `useQuickOpen.spec.ts:88-101`.
    #[test]
    fn ranks_exact_initials_prefix_substring_and_fuzzy_in_order() {
        let exact = match_quick_open_text("shop", "shop").unwrap();
        let initials = match_quick_open_text("gafi", "groupon_apply_finance_invoice").unwrap();
        let prefix = match_quick_open_text("shop", "shop_attribute").unwrap();
        let substring = match_quick_open_text("shop", "sale_payway_shop").unwrap();
        let fuzzy = match_quick_open_text("gafi", "giftcard_define_item").unwrap();
        assert_eq!(
            [exact.kind, initials.kind, prefix.kind, substring.kind, fuzzy.kind],
            [MatchKind::Exact, MatchKind::Initials, MatchKind::Prefix, MatchKind::Substring, MatchKind::Fuzzy]
        );
        assert!(exact.score < initials.score);
        assert!(initials.score < prefix.score);
        assert!(prefix.score < substring.score);
        assert!(substring.score < fuzzy.score);
        assert_eq!(initials.indices, [0, 8, 14, 22]);
    }

    /// `useQuickOpen.spec.ts:103-116`.
    #[test]
    fn word_prefix_combinations_highlight_their_source_characters() {
        let label = "giftcard_define_shop_log";
        assert_eq!(kind("gdsl", label), Some(MatchKind::Initials));
        for query in ["giftdsl", "gdshopl", "gdesl"] {
            let found = match_quick_open_text(query, label).unwrap();
            assert_eq!(found.kind, MatchKind::WordPrefix, "{query}");
            let letters: String = found.indices.iter().map(|index| label.chars().nth(*index).unwrap()).collect();
            assert_eq!(letters, query);
        }
        assert_eq!(kind("giftcard", label), Some(MatchKind::Prefix));
        assert_eq!(kind("define", label), Some(MatchKind::Substring));
        assert_eq!(kind("shop", label), Some(MatchKind::Substring));
        assert_eq!(kind("cardshoplog", label), Some(MatchKind::Fuzzy));
    }

    /// `useQuickOpen.spec.ts:118-141` (issue #7912).
    #[test]
    fn pinyin_initials_match_han_names() {
        assert_eq!(kind("zzj", "总租金"), Some(MatchKind::Initials));
        assert_eq!(kind("yhmx", "用户明细"), Some(MatchKind::Initials));
        let subsequence = match_quick_open_text("zj", "总租金").unwrap();
        assert_eq!(subsequence.kind, MatchKind::Fuzzy);
        let picked: String = subsequence.indices.iter().map(|index| "总租金".chars().nth(*index).unwrap()).collect();
        assert_eq!(picked, "总金");
        // A supplementary-plane character that has no initial keeps the offsets aligned.
        let aligned = match_quick_open_text("bx", "𠮷表x").unwrap();
        assert_eq!(aligned.kind, MatchKind::Fuzzy);
        assert_eq!(aligned.indices, [2, 3]);
        // A literal prefix of a mixed name beats the pinyin prefix band.
        let literal = match_quick_open_text("abc", "abc表").unwrap();
        assert_eq!(literal.kind, MatchKind::Prefix);
        assert!(literal.score < 250.);
    }

    #[test]
    fn empty_query_matches_everything_and_one_character_is_never_fuzzy() {
        let empty = match_quick_open_text("  ", "anything").unwrap();
        assert_eq!(empty.score, f64::INFINITY);
        assert!(empty.indices.is_empty());
        // "b" is a substring of "abc" but "ac" would be fuzzy; a lone letter that is absent is no match.
        assert_eq!(kind("z", "abc"), None);
        assert_eq!(kind("ac", "abc"), Some(MatchKind::Fuzzy));
        assert_eq!(kind("XYZ", "MyConnection"), None);
    }

    #[test]
    fn case_is_ignored_and_camel_case_splits_words() {
        assert_eq!(kind("MYCONNECTION", "MyConnection"), Some(MatchKind::Exact));
        // "mc" are the initials of My + Connection.
        assert_eq!(kind("mc", "MyConnection"), Some(MatchKind::Initials));
        assert_eq!(match_quick_open_text("MyCo", "MyConnection").unwrap().kind, MatchKind::Prefix);
    }

    #[test]
    fn highlight_runs_follow_the_indices() {
        assert_eq!(highlight_segments("abcd", &[]), [("abcd".to_string(), false)]);
        assert_eq!(
            highlight_segments("abcd", &[1, 2]),
            [("a".to_string(), false), ("bc".to_string(), true), ("d".to_string(), false)]
        );
        // Offsets are UTF-16 units: the supplementary character takes two.
        assert_eq!(highlight_segments("𠮷表x", &[2, 3]), [("𠮷".to_string(), false), ("表x".to_string(), true)]);
    }
}
