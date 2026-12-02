//! Ranking: `computeMatchScore` (SC:5307), `identifierMatchScore` (`lib/sql/identifierSearch.ts`),
//! the pinyin helpers (`lib/common/pinyin.ts`), the accept history (SC:5398-5420) and
//! `dedupeAndSort` / `compareCompletionItems` (SC:5422-5459).
//!
//! Lengths and positions are counted in UTF-16 units, as JS strings are.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use regex::Regex;

use super::data::data;
use super::{CompletionItem, ItemKind};

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn lower_units(text: &str) -> Vec<u16> {
    if text.is_ascii() {
        text.bytes().map(|b| u16::from(b.to_ascii_lowercase())).collect()
    } else {
        text.to_lowercase().encode_utf16().collect()
    }
}

fn index_of(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    if from >= haystack.len() || needle.len() > haystack.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&i| haystack[i..i + needle.len()] == *needle)
}

fn is_ascii_alnum(u: u16) -> bool {
    u < 128 && (u as u8).is_ascii_alphanumeric()
}

/// `isIdentifierBoundary`.
fn is_identifier_boundary(candidate: &[u16], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let previous = candidate.get(index - 1).copied().unwrap_or(0);
    let current = candidate.get(index).copied().unwrap_or(0);
    let prev_is_lower_or_digit =
        previous < 128 && ((previous as u8).is_ascii_lowercase() || (previous as u8).is_ascii_digit());
    let current_upper = current < 128 && (current as u8).is_ascii_uppercase();
    candidate.get(index - 1).is_some() && !is_ascii_alnum(previous) || (prev_is_lower_or_digit && current_upper)
}

/// `identifierWords` → `identifierInitials`.
fn identifier_initials(candidate: &str) -> String {
    let mut initials = String::new();
    let mut in_word = false;
    let mut previous: Option<char> = None;
    for c in candidate.chars() {
        let split_camel =
            c.is_ascii_uppercase() && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit());
        let lower = c.to_ascii_lowercase();
        let word_char = lower.is_ascii_lowercase() || lower.is_ascii_digit();
        if split_camel {
            in_word = false;
        }
        if word_char {
            if !in_word {
                initials.push(lower);
                in_word = true;
            }
        } else {
            in_word = false;
        }
        previous = Some(c);
    }
    initials
}

/// The words of `identifierWords` (for alias candidates).
pub(crate) fn identifier_words(candidate: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut previous: Option<char> = None;
    for c in candidate.chars() {
        if c.is_ascii_uppercase()
            && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
            && !current.is_empty()
        {
            words.push(std::mem::take(&mut current));
        }
        let lower = c.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            current.push(lower);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        previous = Some(c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn is_ascii_alnum_query(query: &[u16]) -> bool {
    !query.is_empty()
        && query.iter().all(|&u| u < 128 && ((u as u8).is_ascii_lowercase() || (u as u8).is_ascii_digit()))
}

/// The shared body of `computeMatchScore` and `identifierMatchScore`; `query_lower` is lowercased.
fn match_score(candidate: &str, query: &str) -> f64 {
    if query.is_empty() {
        return 1.0;
    }
    let raw = units(candidate);
    let c = lower_units(candidate);
    let p = lower_units(query);
    let len = c.len() as f64;
    if c == p {
        return 3000.0 - len;
    }
    if c.starts_with(&p) {
        return 2000.0 - len;
    }
    let initials = units(&identifier_initials(candidate));
    if !initials.is_empty() && initials.starts_with(&p) {
        let bonus = if initials == p { 400.0 } else { 0.0 };
        return 2400.0 + bonus - len;
    }
    if is_ascii_alnum_query(&p) && contains_han_units(&c) {
        let pinyin = units(&pinyin_first_letters(&String::from_utf16_lossy(&c)));
        if pinyin.starts_with(&p) {
            let bonus = if pinyin == p { 300.0 } else { 0.0 };
            return 2300.0 + bonus - len;
        }
        if let Some((first, span)) = ordered_subsequence_units(&pinyin, &p) {
            return 1600.0 - first as f64 * 30.0 - (span as f64 - p.len() as f64) * 10.0 - len;
        }
    }
    if let Some(index) = index_of(&c, &p, 0) {
        let boundary = if is_identifier_boundary(&raw, index) { 400.0 } else { (180.0 - index as f64 * 12.0).max(0.0) };
        return 900.0 + boundary - len;
    }
    let mut ci = 0usize;
    let mut total_gap = 0usize;
    let mut first_match: Option<usize> = None;
    let mut boundary_bonus = 0.0;
    for &ch in &p {
        let Some(next) = index_of(&c, &[ch], ci) else { return -1.0 };
        if first_match.is_none() {
            first_match = Some(next);
        }
        if is_identifier_boundary(&raw, next) {
            boundary_bonus += 40.0;
        }
        total_gap += next - ci;
        ci = next + 1;
    }
    let early = (700.0 - first_match.unwrap_or(0) as f64 * 35.0).max(0.0) + boundary_bonus;
    if total_gap >= p.len() {
        return 400.0 + early * 0.3 - total_gap as f64 * 20.0 - len;
    }
    1200.0 + early - total_gap as f64 * 10.0 - len
}

/// `computeMatchScore` / `computeBoost`: -1 when `prefix` does not match.
pub fn compute_boost(candidate: &str, prefix: &str) -> f64 {
    match_score(candidate, prefix)
}

/// `matchesPrefix`.
pub fn matches_prefix(candidate: &str, prefix: &str) -> bool {
    prefix.is_empty() || match_score(candidate, prefix) >= 0.0
}

/// `identifierMatchScore`.
pub fn identifier_match_score(candidate: &str, query: &str) -> f64 {
    match_score(candidate, query)
}

/// `matchesIdentifierSearch`: the query is trimmed first.
pub fn matches_identifier_search(candidate: &str, query: &str) -> bool {
    identifier_match_score(candidate, query.trim()) >= 0.0
}

// ---------------------------------------------------------------------------------------------
// Pinyin (`lib/common/pinyin.ts`)
// ---------------------------------------------------------------------------------------------

fn han_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\p{Han}").expect("valid regex"))
}

/// `containsHan`.
pub fn contains_han(text: &str) -> bool {
    !text.is_ascii() && han_regex().is_match(text)
}

fn contains_han_units(text: &[u16]) -> bool {
    text.iter().any(|&u| u >= 128) && contains_han(&String::from_utf16_lossy(text))
}

/// `pinyinFirstLetters`: the first pinyin letter of each Han character, ASCII letters and digits
/// lowercased, everything else dropped. A Han character without a table entry stays as itself, as
/// pinyin-pro returns it (`lib/common/pinyin.ts:34`; the Quick Open matcher relies on it,
/// `useQuickOpen.ts:216-219`).
pub fn pinyin_first_letters(text: &str) -> String {
    let mut result = String::new();
    let mut buffer = [0u8; 4];
    for c in text.chars() {
        if !c.is_ascii() && han_regex().is_match(c.encode_utf8(&mut buffer)) {
            match data().pinyin_first(c) {
                Some(letters) => result.push_str(letters),
                None => result.push(c),
            }
        } else if c.is_ascii_alphanumeric() {
            result.push(c.to_ascii_lowercase());
        }
    }
    result
}

/// `matchesPinyinInitials`.
pub fn matches_pinyin_initials(candidate: &str, query: &str) -> bool {
    is_ascii_alnum_query(&units(query)) && contains_han(candidate) && pinyin_first_letters(candidate).starts_with(query)
}

fn ordered_subsequence_units(text: &[u16], query: &[u16]) -> Option<(usize, usize)> {
    if query.is_empty() {
        return None;
    }
    let mut from = 0;
    let mut first = None;
    let mut last = 0;
    for &ch in query {
        let position = index_of(text, &[ch], from)?;
        first.get_or_insert(position);
        last = position;
        from = position + 1;
    }
    let first = first?;
    Some((first, last - first + 1))
}

/// `orderedSubsequenceSpan`: `(first, span)`.
pub fn ordered_subsequence_span(text: &str, query: &str) -> Option<(usize, usize)> {
    // `for (const char of query)` walks code points; `indexOf(char)` matches the whole code point.
    let text_units = units(text);
    let mut from = 0;
    let mut first = None;
    let mut last = 0;
    if query.is_empty() {
        return None;
    }
    for ch in query.chars() {
        let needle = units(ch.encode_utf8(&mut [0; 4]));
        let position = index_of(&text_units, &needle, from)?;
        first.get_or_insert(position);
        last = position;
        from = position + 1;
    }
    let first = first?;
    Some((first, last - first + 1))
}

/// `pinyinAwareMatchScore`.
pub fn pinyin_aware_match_score(candidate: &str, query: &str) -> i32 {
    let text = candidate.to_lowercase();
    let normalized = query.trim().to_lowercase();
    if normalized.is_empty() {
        return 0;
    }
    if text.starts_with(&normalized) {
        return 400;
    }
    let ascii_query = is_ascii_alnum_query(&units(&normalized));
    let han = contains_han(&text);
    if ascii_query && han && pinyin_first_letters(&text).starts_with(&normalized) {
        return 300;
    }
    if text.contains(&normalized) {
        return 200;
    }
    if ascii_query && han && ordered_subsequence_span(&pinyin_first_letters(&text), &normalized).is_some() {
        return 100;
    }
    -1
}

// ---------------------------------------------------------------------------------------------
// History (SC:5398-5420)
// ---------------------------------------------------------------------------------------------

const COMPLETION_STATS_MAX_ENTRIES: usize = 512;

/// `completionStats`: accepted `type:label` counts, oldest-first, at most 512 entries, in memory
/// only. Each accept adds 80 to the item's rank, up to 500.
#[derive(Debug, Clone, Default)]
pub struct CompletionHistory {
    counts: HashMap<String, (u32, u64)>,
    sequence: u64,
}

impl CompletionHistory {
    /// `recordCompletionSelection(item.label, item.type)`.
    pub fn record(&mut self, item: &CompletionItem) {
        self.record_selection(&item.label, item.kind.as_str());
    }

    /// `recordCompletionSelection(label, type)`.
    pub fn record_selection(&mut self, label: &str, kind: &str) {
        let key = format!("{kind}:{label}");
        let count = self.counts.get(&key).map_or(0, |(count, _)| *count);
        self.sequence += 1;
        self.counts.insert(key, (count + 1, self.sequence));
        while self.counts.len() > COMPLETION_STATS_MAX_ENTRIES {
            let Some(oldest) = self.counts.iter().min_by_key(|(_, (_, seq))| *seq).map(|(key, _)| key.clone()) else {
                break;
            };
            self.counts.remove(&oldest);
        }
    }

    /// `getHistoryBoost`.
    pub fn boost(&self, label: &str, kind: &str) -> f64 {
        match self.counts.get(&format!("{kind}:{label}")) {
            Some((count, _)) if *count > 0 => f64::from((count * 80).min(500)),
            _ => 0.0,
        }
    }

    /// The number of remembered entries (`completionStats.size`).
    pub fn len(&self) -> usize {
        self.counts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
}

/// The app-wide history (Vue keeps one module-level map for every editor).
pub fn global_history() -> &'static Mutex<CompletionHistory> {
    static HISTORY: OnceLock<Mutex<CompletionHistory>> = OnceLock::new();
    HISTORY.get_or_init(|| Mutex::new(CompletionHistory::default()))
}

/// `getTypePriorityBoost`.
fn type_priority(kind: ItemKind) -> f64 {
    match kind {
        ItemKind::Column => 180.0,
        ItemKind::Table => 160.0,
        ItemKind::Schema => 120.0,
        ItemKind::Variable | ItemKind::Text => 220.0,
        ItemKind::Function => 90.0,
        ItemKind::Snippet => 40.0,
        ItemKind::Keyword => 0.0,
    }
}

/// `items.sort(compareCompletionItems)` (a stable sort, as `Array.prototype.sort`).
pub fn sort_items(items: &mut Vec<CompletionItem>, history: &CompletionHistory) {
    let mut keyed: Vec<(bool, bool, f64, CompletionItem)> = items
        .drain(..)
        .map(|item| {
            let score = item.boost + history.boost(&item.label, item.kind.as_str()) + type_priority(item.kind);
            (item.kind == ItemKind::Variable, item.exact_match == Some(true), score, item)
        })
        .collect();
    keyed.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then(right.1.cmp(&left.1))
            .then(right.2.partial_cmp(&left.2).unwrap_or(std::cmp::Ordering::Equal))
    });
    items.extend(keyed.into_iter().map(|(_, _, _, item)| item));
}

/// `dedupeAndSort`.
pub fn dedupe_and_sort(mut items: Vec<CompletionItem>, history: &CompletionHistory) -> Vec<CompletionItem> {
    sort_items(&mut items, history);
    let mut seen = HashSet::new();
    items
        .into_iter()
        .filter(|item| {
            seen.insert(format!("{}:{}", item.kind.as_str(), item.dedupe_key.as_deref().unwrap_or(&item.label)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_follow_the_tiers() {
        assert_eq!(compute_boost("orders", "orders"), 2994.0);
        assert_eq!(compute_boost("orders", "ord"), 1994.0);
        assert_eq!(compute_boost("order_items", "oi"), 2789.0);
        assert_eq!(compute_boost("zzz", "q"), -1.0);
        assert_eq!(identifier_initials("UserProfileId"), "upi");
    }

    /// pinyin-pro returns a Han character it has no reading for, so it stays in the initials.
    #[test]
    fn a_han_character_without_a_table_entry_stays_in_the_initials() {
        assert_eq!(pinyin_first_letters("𠮷表"), "𠮷b");
        assert_eq!(pinyin_first_letters("总租金a-1"), "zzja1");
        assert!(!matches_pinyin_initials("𠮷表", "b"), "the unmapped character leads the initials");
    }

    #[test]
    fn history_caps_and_evicts() {
        let mut history = CompletionHistory::default();
        for _ in 0..8 {
            history.record_selection("status", "column");
        }
        assert_eq!(history.boost("status", "column"), 500.0);
        history.record_selection("first", "table");
        for i in 0..512 {
            history.record_selection(&format!("t{i}"), "table");
        }
        assert_eq!(history.len(), 512);
        assert_eq!(history.boost("first", "table"), 0.0);
    }
}
