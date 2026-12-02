//! Which rows the pane shows for a search (`RKB:298-307`, no custom grouping, R4).

use super::model::can_build_fuzzy_tree;
use crate::redis::keylist::{SearchMode, SearchSpec};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowMode {
    /// `useFlatKeySearchRows`: a flat list of keys, no tree.
    pub flat: bool,
    /// `isFuzzyHierarchyView`: a fuzzy key search shown as the namespace tree.
    pub fuzzy_hierarchy: bool,
    /// `fuzzyTreeLimitReached`: a fuzzy search too large for a tree.
    pub fuzzy_limit_reached: bool,
    /// `isSearchMode`: a rebuild expands every group (`rebuildTree(isSearchMode)`).
    pub expand_all: bool,
}

/// `useFlatKeySearchRows = (key mode && search && !fuzzy) || fuzzyTreeLimitReached`; a key-mode regular search is
/// flat, a fuzzy one is the expanded tree.
pub fn row_mode(spec: &SearchSpec, loaded: usize) -> RowMode {
    let search = spec.is_search();
    let fuzzy = spec.is_fuzzy_key_search();
    let fuzzy_limit_reached = fuzzy && !can_build_fuzzy_tree(loaded);
    RowMode {
        flat: (spec.mode == SearchMode::Key && search && !spec.fuzzy) || fuzzy_limit_reached,
        fuzzy_hierarchy: fuzzy && !fuzzy_limit_reached,
        fuzzy_limit_reached,
        expand_all: search,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(mode: SearchMode, text: &str, fuzzy: bool) -> SearchSpec {
        SearchSpec { mode, text: text.to_string(), fuzzy }
    }

    #[test]
    fn regular_key_search_is_flat_fuzzy_is_a_tree() {
        assert_eq!(row_mode(&spec(SearchMode::Key, "", false), 5), RowMode::default());
        let regular = row_mode(&spec(SearchMode::Key, "a*", false), 5);
        assert!(regular.flat && regular.expand_all && !regular.fuzzy_hierarchy);
        let fuzzy = row_mode(&spec(SearchMode::Key, "a", true), 5);
        assert!(!fuzzy.flat && fuzzy.fuzzy_hierarchy && fuzzy.expand_all);
        let value = row_mode(&spec(SearchMode::Value, "needle", false), 5);
        assert!(!value.flat && value.expand_all);
    }

    #[test]
    fn fuzzy_over_the_limit_falls_back_to_flat() {
        let over = row_mode(&spec(SearchMode::Key, "a", true), 200_001);
        assert!(over.flat && over.fuzzy_limit_reached && !over.fuzzy_hierarchy);
        assert!(!row_mode(&spec(SearchMode::Key, "a", true), 200_000).flat);
    }
}
