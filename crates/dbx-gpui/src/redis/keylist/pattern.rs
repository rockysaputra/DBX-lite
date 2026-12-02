//! SCAN MATCH patterns and the scan budgets (`lib/redis/redisKeyPattern.ts`).

/// `escapeRedisGlobText`: a backslash before each of `\ * ? [ ]`.
pub fn escape_glob_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | '*' | '?' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `redisKeySearchPattern`: the trimmed text; empty is `*`; a fuzzy search is `*<escaped>*`.
/// `trim` is JS `String.prototype.trim` (Unicode White_Space plus the BOM), not Rust's.
pub fn key_search_pattern(value: &str, fuzzy: bool) -> String {
    let pattern = js_trim(value);
    if pattern.is_empty() {
        return "*".to_string();
    }
    if fuzzy {
        format!("*{}*", escape_glob_text(pattern))
    } else {
        pattern.to_string()
    }
}

/// JS `trim`: White_Space characters and U+FEFF, but not U+0085 (Rust's `trim` strips NEL and lacks the BOM).
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}')
}

/// `redisGroupSubtreePattern`: every segment glob-escaped, joined by the separator, then `<sep>*`.
pub fn group_subtree_pattern(segments: &[String], sep: &str) -> String {
    let prefix = segments.iter().map(|segment| escape_glob_text(segment)).collect::<Vec<_>>().join(sep);
    format!("{prefix}{sep}*")
}

pub const KEY_SEARCH_SCAN_COUNT_BUDGET: u64 = 50_000;
pub const FUZZY_SEARCH_SCAN_COUNT_MAX: u64 = 1_000_000;

/// `redisFuzzySearchScanBudget` (a non-finite total is 0 in JS; callers pass 0 for it).
pub fn fuzzy_search_scan_budget(total_keys: u64) -> u64 {
    total_keys.max(KEY_SEARCH_SCAN_COUNT_BUDGET).min(FUZZY_SEARCH_SCAN_COUNT_MAX)
}

pub const SCAN_PAGE_SIZE_DEFAULT: usize = 1000;
pub const SCAN_PAGE_SIZE_MIN: usize = 200;
pub const SCAN_PAGE_SIZE_MAX: usize = 10_000;
pub const SCAN_PAGE_SIZE_OPTIONS: [usize; 5] = [200, 1000, 2000, 5000, 10_000];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_the_five_glob_characters() {
        assert_eq!(escape_glob_text(r"a*b?c[d]e\f"), r"a\*b\?c\[d\]e\\f");
        assert_eq!(escape_glob_text("plain:key"), "plain:key");
    }

    #[test]
    fn search_pattern_trims_and_wraps_fuzzy() {
        assert_eq!(key_search_pattern("  ", false), "*");
        assert_eq!(key_search_pattern(" user:* ", false), "user:*");
        assert_eq!(key_search_pattern(" a*b ", true), r"*a\*b*");
        assert_eq!(key_search_pattern("\u{FEFF}x\u{FEFF}", false), "x");
    }

    #[test]
    fn subtree_pattern_escapes_each_segment() {
        let segs = vec!["a*".to_string(), "b".to_string()];
        assert_eq!(group_subtree_pattern(&segs, ":"), r"a\*:b:*");
        assert_eq!(group_subtree_pattern(&[], ":"), ":*");
    }

    #[test]
    fn budget_is_clamped() {
        assert_eq!(fuzzy_search_scan_budget(0), 50_000);
        assert_eq!(fuzzy_search_scan_budget(378_543), 378_543);
        assert_eq!(fuzzy_search_scan_budget(2_000_000), 1_000_000);
    }
}
