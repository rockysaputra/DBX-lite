//! The checked rows of a list that can hold 200,000 of them: a set that costs O(toggled), never
//! O(rows). `select_all_inverted` is "everything except the ids in the set" (`RKB:3171`'s select
//! all over rows that are not loaded yet).

use std::collections::HashSet;

use super::model::RowId;

/// `inverted == false`: exactly the ids in `set`. `inverted == true`: every id except those in `set`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckSet {
    inverted: bool,
    set: HashSet<RowId>,
}

impl CheckSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, id: &RowId) -> bool {
        self.set.contains(id) != self.inverted
    }

    /// Returns the new state.
    pub fn toggle(&mut self, id: &RowId) -> bool {
        let on = !self.contains(id);
        self.set(id, on);
        on
    }

    pub fn set(&mut self, id: &RowId, on: bool) {
        // Stored when its state differs from the default (unchecked, or checked when inverted).
        if on != self.inverted {
            self.set.insert(id.clone());
        } else {
            self.set.remove(id);
        }
    }

    pub fn set_many<'a>(&mut self, ids: impl IntoIterator<Item = &'a RowId>, on: bool) {
        for id in ids {
            self.set(id, on);
        }
    }

    /// Inverted, empty set: O(1) memory. Rows that arrive later are ALSO checked. A host that
    /// checks only the rows it has loaded (Redis, P5.2 R7) must not use this: it uses `set_many`
    /// over the loaded ids on a non-inverted set.
    pub fn select_all_inverted(&mut self) {
        self.inverted = true;
        self.set = HashSet::new();
    }

    pub fn is_inverted(&self) -> bool {
        self.inverted
    }

    /// The stored ids: the checked ids when not inverted, the unchecked ids when inverted.
    pub fn stored_ids(&self) -> impl Iterator<Item = &RowId> {
        self.set.iter()
    }

    /// Drops stored ids the host no longer knows.
    pub fn retain_stored(&mut self, mut keep: impl FnMut(&RowId) -> bool) {
        self.set.retain(|id| keep(id));
    }

    pub fn clear(&mut self) {
        self.inverted = false;
        self.set = HashSet::new();
    }

    pub fn count(&self, total: usize) -> usize {
        if self.inverted {
            total.saturating_sub(self.set.len())
        } else {
            self.set.len()
        }
    }

    pub fn is_empty(&self, total: usize) -> bool {
        self.count(total) == 0
    }

    /// `set.len()`, for the memory tests.
    pub fn stored(&self) -> usize {
        self.set.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> RowId {
        RowId::from(text)
    }

    #[test]
    fn toggle_and_contains() {
        let mut set = CheckSet::new();
        assert!(!set.contains(&id("a")));
        assert!(set.toggle(&id("a")));
        assert!(set.contains(&id("a")));
        assert!(!set.toggle(&id("a")));
        assert!(!set.contains(&id("a")));
        assert_eq!(set.stored(), 0);
    }

    #[test]
    fn select_all_inverted_is_constant_memory() {
        let mut set = CheckSet::new();
        set.set(&id("x"), true);
        set.select_all_inverted();
        assert_eq!(set.stored(), 0);
        assert_eq!(set.count(200_000), 200_000);
        assert!(set.contains(&id("anything")));
        assert!(!set.toggle(&id("k7")));
        assert_eq!(set.stored(), 1);
        assert_eq!(set.count(200_000), 199_999);
        assert!(!set.contains(&id("k7")));
    }

    #[test]
    fn clear_after_select_all_inverted() {
        let mut set = CheckSet::new();
        set.select_all_inverted();
        set.toggle(&id("a"));
        set.clear();
        assert!(!set.is_inverted());
        assert_eq!(set.stored(), 0);
        assert!(!set.contains(&id("b")));
        assert!(set.is_empty(10));
    }

    #[test]
    fn set_many_on_off_when_inverted() {
        let mut set = CheckSet::new();
        set.select_all_inverted();
        let ids = [id("a"), id("b"), id("c")];
        set.set_many(ids.iter(), false);
        assert_eq!(set.stored(), 3);
        assert_eq!(set.count(10), 7);
        set.set_many(ids.iter().take(2), true);
        assert_eq!(set.stored(), 1);
        assert!(set.contains(&id("a")));
        assert!(!set.contains(&id("c")));
    }

    #[test]
    fn non_inverted_set_many_checks_only_the_given_ids() {
        let mut set = CheckSet::new();
        let loaded = [id("a"), id("b")];
        set.set_many(loaded.iter(), true);
        assert!(set.contains(&id("a")));
        assert!(!set.contains(&id("later")));
        assert_eq!(set.count(1_000), 2);
        set.set_many(loaded.iter(), false);
        assert_eq!(set.stored(), 0);
    }

    #[test]
    fn stored_ids_and_retain_stored_list_and_prune() {
        let mut set = CheckSet::new();
        set.set_many([id("a"), id("b"), id("c")].iter(), true);
        let mut listed: Vec<_> = set.stored_ids().map(|id| id.to_string()).collect();
        listed.sort();
        assert_eq!(listed, ["a", "b", "c"]);
        set.retain_stored(|id| &**id != "b");
        assert_eq!(set.stored(), 2);
        assert!(!set.contains(&id("b")));
        set.select_all_inverted();
        set.set(&id("a"), false);
        set.set(&id("z"), false);
        set.retain_stored(|id| &**id == "a");
        assert_eq!(set.stored_ids().map(|id| id.to_string()).collect::<Vec<_>>(), ["a"]);
        assert!(set.contains(&id("z")));
    }

    #[test]
    fn count_and_is_empty() {
        let mut set = CheckSet::new();
        assert!(set.is_empty(5));
        set.set(&id("a"), true);
        assert_eq!(set.count(5), 1);
        assert!(!set.is_empty(5));
        set.select_all_inverted();
        assert!(!set.is_empty(5));
        assert!(set.is_empty(0));
        set.set_many(["a", "b", "c", "d", "e"].iter().map(|s| id(s)).collect::<Vec<_>>().iter(), false);
        assert!(set.is_empty(5));
        assert_eq!(set.count(3), 0);
    }
}
