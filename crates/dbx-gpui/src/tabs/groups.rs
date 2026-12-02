//! Editor group operations on the [`TabStore`] (P2.7 Task 5, pure).
//!
//! Ports of `stores/queryStore.ts` (`QS`): `splitTab` (`QS:1085-1121`), `setOrientation` (`:1130`),
//! `moveTabToGroup` (`:1134-1190`), `unsplitTab` (`:1192-1216`), `pruneEmptyGroups` (`:973-984`),
//! `repairGroupSizes` (`:950-965`, in `model.rs`), `normalizeGroups` (`:870-947`),
//! `syncActiveTabFromFocusedGroup` (`:849-868`), `focusGroup` (`:986-1003`) and
//! `activateTabInGroup` (`:1005-1017`). The cases are those of `queryStore.splitRight.spec.ts`.
//!
//! `focusGroup` and `activateTabInGroup` also clear `settingsPageActive` in Vue; the settings page is
//! the workspace's (`tab_host.rs`), so the caller does that part.

use super::model::{GroupState, Orientation, TabId, TabStore};

/// The four-group cap (`groups.value.length >= 4`).
pub const MAX_GROUPS: usize = 4;

/// The id of the first group (`{ id: "main" }`).
pub const MAIN_GROUP_ID: &str = "main";

/// Split Right / Split Down: Right puts the groups side by side (`orientation = "vertical"`), Down
/// stacks them (`"horizontal"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDirection {
    Right,
    Down,
}

impl SplitDirection {
    pub fn orientation(self) -> Orientation {
        match self {
            SplitDirection::Right => Orientation::Vertical,
            SplitDirection::Down => Orientation::Horizontal,
        }
    }
}

impl Orientation {
    /// The other direction (Change Split Direction, `TB:1124-1130`).
    pub fn flipped(self) -> Orientation {
        match self {
            Orientation::Vertical => Orientation::Horizontal,
            Orientation::Horizontal => Orientation::Vertical,
        }
    }

    /// The Vue string (`"vertical"` / `"horizontal"`), as persisted.
    pub fn as_str(self) -> &'static str {
        match self {
            Orientation::Vertical => "vertical",
            Orientation::Horizontal => "horizontal",
        }
    }

    pub fn from_vue(value: &str) -> Option<Orientation> {
        match value {
            "vertical" => Some(Orientation::Vertical),
            "horizontal" => Some(Orientation::Horizontal),
            _ => None,
        }
    }
}

fn empty_main() -> GroupState {
    GroupState { id: MAIN_GROUP_ID.into(), tab_ids: Vec::new(), active_tab_id: None }
}

impl TabStore {
    fn group_index(&self, id: &str) -> Option<usize> {
        self.groups.iter().position(|group| group.id == id)
    }

    fn owner_index(&self, tab_id: &str) -> Option<usize> {
        self.groups.iter().position(|group| group.tab_ids.iter().any(|id| id == tab_id))
    }

    fn pinned_count_in(&self, ids: &[TabId]) -> usize {
        ids.iter().filter(|id| self.is_pinned(id)).count()
    }

    fn has_tab(&self, id: &str) -> bool {
        self.tabs.iter().any(|tab| tab.id == id)
    }

    /// `splitTab` (`QS:1085-1121`): the tab leaves its group for a new group right after it, which
    /// gets the focus. Rejected at four groups and with a single open tab (the split would be a
    /// no-op once the emptied source is pruned). Right sets `vertical`, Down `horizontal`.
    pub fn split(&mut self, id: &str, dir: SplitDirection, new_group_id: String) -> bool {
        if self.groups.len() >= MAX_GROUPS || self.tabs.len() <= 1 || !self.has_tab(id) {
            return false;
        }
        let Some(owner) = self.owner_index(id) else { return false };
        self.orientation = dir.orientation();
        let group = &mut self.groups[owner];
        group.tab_ids.retain(|tab| tab != id);
        if group.active_tab_id.as_deref() == Some(id) {
            group.active_tab_id = group.tab_ids.first().cloned();
        }
        self.groups.insert(
            owner + 1,
            GroupState { id: new_group_id.clone(), tab_ids: vec![id.to_string()], active_tab_id: Some(id.to_string()) },
        );
        self.prune_empty_groups();
        self.focused_group_id = new_group_id;
        self.set_active(Some(id.to_string()));
        true
    }

    /// `setOrientation` (`QS:1130`): one orientation for every group.
    pub fn set_orientation(&mut self, o: Orientation) {
        self.orientation = o;
    }

    /// `moveTabToGroup` (`QS:1134-1190`). Within a group it reorders (an `index` is required; the
    /// index counts the list before the move) and changes neither the focus nor the active tab.
    /// Across groups the tab goes to `index` (the end without one), the target group gets the focus
    /// and the tab becomes active there; an emptied source group is pruned. The pinned block is never
    /// crossed: a pinned tab stays within it, an unpinned one after it.
    pub fn move_to_group(&mut self, id: &str, group: &str, index: Option<usize>) -> bool {
        let Some(target) = self.group_index(group) else { return false };
        if !self.has_tab(id) {
            return false;
        }
        let Some(source) = self.owner_index(id) else { return false };
        let pinned = self.is_pinned(id);

        if source == target {
            let Some(index) = index else { return false };
            let Some(from) = self.groups[target].tab_ids.iter().position(|tab| tab == id) else { return false };
            let mut next = self.groups[target].tab_ids.clone();
            next.remove(from);
            let mut at = index;
            if from < at {
                at -= 1;
            }
            let pinned_count = self.pinned_count_in(&next);
            at = if pinned { at.min(pinned_count) } else { at.min(next.len()).max(pinned_count) };
            next.insert(at, id.to_string());
            self.groups[target].tab_ids = next;
            return true;
        }

        let source_group = &mut self.groups[source];
        source_group.tab_ids.retain(|tab| tab != id);
        if source_group.active_tab_id.as_deref() == Some(id) {
            source_group.active_tab_id = source_group.tab_ids.first().cloned();
        }
        let pinned_count = self.pinned_count_in(&self.groups[target].tab_ids);
        let len = self.groups[target].tab_ids.len();
        let raw = index.unwrap_or(len);
        let at = if pinned { raw.min(pinned_count) } else { raw.min(len).max(pinned_count) };
        let target_group = &mut self.groups[target];
        target_group.tab_ids.insert(at, id.to_string());
        target_group.active_tab_id = Some(id.to_string());
        self.focused_group_id = target_group.id.clone();
        self.set_active(Some(id.to_string()));
        self.prune_empty_groups();
        true
    }

    /// `unsplitTab` (`QS:1192-1216`): the tab goes to the end of the first group, which gets the
    /// focus; a tab already there only focuses that group.
    pub fn unsplit(&mut self, id: &str) -> bool {
        let Some(main) = self.groups.first() else { return false };
        if main.tab_ids.iter().any(|tab| tab == id) {
            let main_id = main.id.clone();
            self.focus_group(&main_id);
            return true;
        }
        let Some(source) = self.owner_index(id) else { return false };
        let source_group = &mut self.groups[source];
        source_group.tab_ids.retain(|tab| tab != id);
        if source_group.active_tab_id.as_deref() == Some(id) {
            source_group.active_tab_id = source_group.tab_ids.first().cloned();
        }
        let main = &mut self.groups[0];
        main.tab_ids.push(id.to_string());
        main.active_tab_id = Some(id.to_string());
        self.focused_group_id = main.id.clone();
        self.set_active(Some(id.to_string()));
        self.prune_empty_groups();
        true
    }

    /// `focusGroup` (`QS:986-1003`): an unknown id falls back to the first group. The group's
    /// active tab (or its first open tab) becomes the global active tab; a group without one keeps
    /// the current active tab.
    pub fn focus_group(&mut self, group: &str) {
        let index = self.group_index(group).unwrap_or(0);
        let Some(state) = self.groups.get(index) else { return };
        let candidate = match &state.active_tab_id {
            Some(active) if self.has_tab(active) => Some(active.clone()),
            _ => state.tab_ids.iter().find(|id| self.has_tab(id)).cloned(),
        };
        self.focused_group_id = state.id.clone();
        if let Some(candidate) = candidate {
            self.groups[index].active_tab_id = Some(candidate.clone());
            self.set_active(Some(candidate));
        }
    }

    /// `activateTabInGroup` (`QS:1005-1017`): `false` when the group does not own the tab.
    pub fn activate_in_group(&mut self, group: &str, tab: &str) -> bool {
        let Some(index) = self.group_index(group) else { return false };
        if !self.groups[index].tab_ids.iter().any(|id| id == tab) {
            return false;
        }
        self.groups[index].active_tab_id = Some(tab.to_string());
        self.focused_group_id = self.groups[index].id.clone();
        self.set_active(Some(tab.to_string()));
        true
    }

    /// The divider resize (`queryStore.sizes = event.panes.map(size)`, `SEW:268-272`); sizes that do
    /// not fit the group count are repaired as `repairGroupSizes` does.
    pub fn set_sizes(&mut self, sizes: Vec<f64>) {
        self.sizes = sizes;
        self.repair_group_sizes();
    }

    /// `pruneEmptyGroups` (`QS:973-984`): empty groups go, unless it is the only one; no group at all
    /// gives an empty `main`; the focus moves to the first group when its group went.
    pub fn prune_empty_groups(&mut self) {
        if self.groups.len() > 1 {
            self.groups.retain(|group| !group.tab_ids.is_empty());
        }
        if self.groups.is_empty() {
            self.groups.push(empty_main());
        }
        if self.group_index(&self.focused_group_id).is_none() {
            self.focused_group_id = self.groups[0].id.clone();
        }
        self.repair_group_sizes();
    }

    /// Replaces the layout as a restore reads it (Task 6); call [`TabStore::normalize`] after.
    pub fn set_layout(&mut self, groups: Vec<GroupState>, focused: String, orientation: Orientation, sizes: Vec<f64>) {
        self.groups = groups;
        self.focused_group_id = focused;
        self.orientation = orientation;
        self.sizes = sizes;
    }

    /// `normalizeGroups` (`QS:870-947`), in Vue's order: unique non-empty group ids; empty groups
    /// dropped when there are several; groups past the fourth merged into the first; a tab kept only
    /// in the first group that claims it, unknown ids dropped; tabs no group owns appended to the
    /// focused group; empty groups dropped again; `main` when none is left; the focus repaired; each
    /// group's active tab repaired; the sizes repaired; and only then the global active tab taken
    /// from the focused group.
    pub fn normalize(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.groups.retain(|group| !group.id.is_empty() && seen.insert(group.id.clone()));

        if self.groups.len() > 1 {
            self.groups.retain(|group| !group.tab_ids.is_empty());
        }
        if self.groups.len() > MAX_GROUPS {
            let extra: Vec<TabId> =
                self.groups[MAX_GROUPS..].iter().flat_map(|group| group.tab_ids.iter().cloned()).collect();
            self.groups[0].tab_ids.extend(extra);
            self.groups.truncate(MAX_GROUPS);
        }

        let valid: std::collections::HashSet<TabId> = self.tabs.iter().map(|tab| tab.id.clone()).collect();
        let mut assigned = std::collections::HashSet::new();
        for group in &mut self.groups {
            group.tab_ids.retain(|id| valid.contains(id) && assigned.insert(id.clone()));
            if group.active_tab_id.as_ref().is_some_and(|active| !group.tab_ids.contains(active)) {
                group.active_tab_id = group.tab_ids.first().cloned();
            }
        }

        let missing: Vec<TabId> =
            self.tabs.iter().filter(|tab| !assigned.contains(&tab.id)).map(|tab| tab.id.clone()).collect();
        if !missing.is_empty() && !self.groups.is_empty() {
            let target = self.group_index(&self.focused_group_id).unwrap_or(0);
            self.groups[target].tab_ids.extend(missing);
        }

        if self.groups.len() > 1 {
            self.groups.retain(|group| !group.tab_ids.is_empty());
        }
        if self.groups.is_empty() {
            self.groups.push(empty_main());
        }
        if self.group_index(&self.focused_group_id).is_none() {
            self.focused_group_id = self.groups[0].id.clone();
        }

        for group in &mut self.groups {
            if group.active_tab_id.as_ref().is_none_or(|active| !group.tab_ids.contains(active)) {
                group.active_tab_id = group.tab_ids.first().cloned();
            }
        }

        self.repair_group_sizes();
        self.sync_active_from_focused_group();
    }

    /// `syncActiveTabFromFocusedGroup` (`QS:849-868`).
    fn sync_active_from_focused_group(&mut self) {
        let index = self.group_index(&self.focused_group_id).unwrap_or(0);
        let Some(group) = self.groups.get(index) else { return };
        if let Some(active) = group.active_tab_id.clone().filter(|active| self.has_tab(active)) {
            self.set_active(Some(active));
            return;
        }
        let first = self
            .groups
            .iter()
            .find(|candidate| !candidate.tab_ids.is_empty())
            .and_then(|candidate| candidate.tab_ids.iter().find(|id| self.has_tab(id)).cloned())
            .or_else(|| self.tabs.first().map(|tab| tab.id.clone()));
        match first {
            Some(first) => {
                if self.groups[index].tab_ids.contains(&first) {
                    self.groups[index].active_tab_id = Some(first.clone());
                }
                self.set_active(Some(first));
            }
            None => {
                self.groups[index].active_tab_id = None;
                self.set_active(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::model::{RegisterOptions, TabMode, TabRecord};

    fn store_with(n: usize) -> (TabStore, Vec<TabId>) {
        let mut store = TabStore::new();
        let ids: Vec<TabId> = (1..=n).map(|i| format!("t{i}")).collect();
        for id in &ids {
            store.register(TabRecord::blank(id.clone(), 0, "pg-1", "app", TabMode::Query), RegisterOptions::default());
        }
        (store, ids)
    }

    fn group_ids(store: &TabStore) -> Vec<Vec<TabId>> {
        store.groups().iter().map(|group| group.tab_ids.clone()).collect()
    }

    /// `queryStore.splitRight.spec.ts` "moves a query tab into a new right group and focuses it".
    #[test]
    fn split_right_and_down_limits_and_focus() {
        let (mut store, ids) = store_with(2);
        assert!(store.split(&ids[0], SplitDirection::Right, "g2".into()));
        assert_eq!(group_ids(&store), [vec![ids[1].clone()], vec![ids[0].clone()]]);
        assert_eq!(store.focused_group_id(), "g2");
        assert_eq!(store.active_tab_id(), Some(ids[0].as_str()));
        assert_eq!(store.orientation(), Orientation::Vertical);
        assert_eq!(store.sizes(), [50.0, 50.0]);
        // The owner keeps its own active tab.
        assert_eq!(store.groups()[0].active_tab_id.as_deref(), Some(ids[1].as_str()));

        // Down stacks them, and the new group sits right after its owner.
        let (mut store, ids) = store_with(3);
        assert!(store.split(&ids[1], SplitDirection::Right, "g2".into()));
        assert!(store.split(&ids[0], SplitDirection::Down, "g3".into()));
        assert_eq!(store.orientation(), Orientation::Horizontal);
        let order: Vec<&str> = store.groups().iter().map(|group| group.id.as_str()).collect();
        assert_eq!(order, ["main", "g3", "g2"]);
        assert_eq!(store.sizes(), [33.0, 33.0, 34.0]);
    }

    /// "allows up to four groups and rejects the fifth split" and "rejects splitting the only open tab".
    #[test]
    fn split_rejected_with_one_tab_or_four_groups() {
        let (mut store, ids) = store_with(5);
        assert!(store.split(&ids[1], SplitDirection::Right, "g2".into()));
        assert_eq!(store.groups().len(), 2);
        assert!(store.split(&ids[2], SplitDirection::Right, "g3".into()));
        assert_eq!(store.groups().len(), 3);
        assert!(store.split(&ids[3], SplitDirection::Right, "g4".into()));
        assert_eq!(store.groups().len(), 4);
        assert!(!store.split(&ids[4], SplitDirection::Right, "g5".into()));
        assert_eq!(store.groups().len(), 4);

        let (mut store, ids) = store_with(1);
        assert!(!store.split(&ids[0], SplitDirection::Right, "g2".into()));
        assert_eq!(store.groups().len(), 1);
        assert_eq!(store.groups()[0].id, "main");
        assert_eq!(group_ids(&store), [ids.clone()]);
        assert_eq!(store.focused_group_id(), "main");
    }

    /// "splits non-query tabs into their own group like query tabs".
    #[test]
    fn split_data_tab_like_a_query_tab() {
        let mut store = TabStore::new();
        store.register(TabRecord::blank("q".into(), 0, "pg-1", "app", TabMode::Query), RegisterOptions::default());
        store.register(TabRecord::blank("d".into(), 0, "pg-1", "app", TabMode::Data), RegisterOptions::default());
        assert!(store.split("d", SplitDirection::Right, "g2".into()));
        assert_eq!(store.groups()[1].tab_ids, ["d"]);
        assert_eq!(store.groups()[1].active_tab_id.as_deref(), Some("d"));
        assert_eq!(store.active_tab_id(), Some("d"));
    }

    #[test]
    fn move_within_and_across_groups_respects_pins() {
        let (mut store, ids) = store_with(4);
        let [a, b, c, d] = [&ids[0], &ids[1], &ids[2], &ids[3]];
        store.toggle_pinned(a);
        // Within a group: the index counts the list before the move.
        assert!(store.move_to_group(d, "main", Some(1)));
        assert_eq!(group_ids(&store), [vec![a.clone(), d.clone(), b.clone(), c.clone()]]);
        // An unpinned tab cannot go before the pinned block.
        assert!(store.move_to_group(c, "main", Some(0)));
        assert_eq!(group_ids(&store), [vec![a.clone(), c.clone(), d.clone(), b.clone()]]);
        // A pinned tab cannot leave it.
        assert!(store.move_to_group(a, "main", Some(4)));
        assert_eq!(group_ids(&store)[0][0], *a);
        // Within a group without an index: nothing happens, focus and active are unchanged.
        store.activate(b);
        assert!(!store.move_to_group(c, "main", None));
        assert_eq!(store.active_tab_id(), Some(b.as_str()));

        // Across groups: the target gets the focus and the tab becomes active there.
        assert!(store.split(b, SplitDirection::Right, "g2".into()));
        store.focus_group("main");
        assert!(store.move_to_group(c, "g2", Some(0)));
        assert_eq!(group_ids(&store)[1], [c.clone(), b.clone()]);
        assert_eq!(store.focused_group_id(), "g2");
        assert_eq!(store.active_tab_id(), Some(c.as_str()));
        assert_eq!(store.groups()[1].active_tab_id.as_deref(), Some(c.as_str()));
        // A pinned tab dropped at the end of another group lands after that group's pins only.
        assert!(store.move_to_group(a, "g2", None));
        assert_eq!(group_ids(&store)[1], [a.clone(), c.clone(), b.clone()]);
        // Emptying the source prunes it.
        assert!(store.move_to_group(d, "g2", None));
        assert_eq!(store.groups().len(), 1);
        assert_eq!(store.groups()[0].id, "g2");
        assert_eq!(store.sizes(), [100.0]);
        // Unknown tab or group.
        assert!(!store.move_to_group("nope", "g2", None));
        assert!(!store.move_to_group(d, "nope", None));
    }

    #[test]
    fn unsplit_moves_to_main() {
        let (mut store, ids) = store_with(3);
        assert!(store.split(&ids[2], SplitDirection::Right, "g2".into()));
        assert!(store.unsplit(&ids[2]));
        assert_eq!(group_ids(&store), [ids.clone()]);
        assert_eq!(store.focused_group_id(), "main");
        assert_eq!(store.active_tab_id(), Some(ids[2].as_str()));
        // A tab already in the first group only focuses it.
        assert!(store.split(&ids[1], SplitDirection::Right, "g3".into()));
        assert_eq!(store.focused_group_id(), "g3");
        assert!(store.unsplit(&ids[0]));
        assert_eq!(store.focused_group_id(), "main");
        assert_eq!(store.groups().len(), 2);
    }

    #[test]
    fn prune_keeps_main() {
        let mut store = TabStore::new();
        store.prune_empty_groups();
        assert_eq!(store.groups().len(), 1);
        assert_eq!(store.groups()[0].id, "main");
        store.set_layout(
            vec![
                GroupState { id: "main".into(), tab_ids: vec![], active_tab_id: None },
                GroupState { id: "g2".into(), tab_ids: vec![], active_tab_id: None },
            ],
            "g2".into(),
            Orientation::Vertical,
            vec![50.0, 50.0],
        );
        store.prune_empty_groups();
        assert_eq!(store.groups().len(), 1, "several empty groups leave nothing, then main comes back");
        assert_eq!(store.groups()[0].id, "main");
        assert_eq!(store.focused_group_id(), "main");
        assert_eq!(store.sizes(), [100.0]);
    }

    #[test]
    fn repair_sizes_floor_and_remainder() {
        let (mut store, ids) = store_with(4);
        store.split(&ids[1], SplitDirection::Right, "g2".into());
        store.split(&ids[2], SplitDirection::Right, "g3".into());
        assert_eq!(store.sizes(), [33.0, 33.0, 34.0]);
        // Valid sizes that do not sum to 100 are scaled.
        store.set_sizes(vec![10.0, 10.0, 20.0]);
        assert_eq!(store.sizes(), [25.0, 25.0, 50.0]);
        // A wrong count or a non-positive value resets them.
        store.set_sizes(vec![50.0, 50.0]);
        assert_eq!(store.sizes(), [33.0, 33.0, 34.0]);
        store.set_sizes(vec![50.0, 0.0, 50.0]);
        assert_eq!(store.sizes(), [33.0, 33.0, 34.0]);
        store.set_sizes(vec![20.0, 30.0, 50.0]);
        assert_eq!(store.sizes(), [20.0, 30.0, 50.0]);
    }

    #[test]
    fn normalize_order_matches_vue() {
        let (mut store, ids) = store_with(6);
        let g = |id: &str, tabs: &[&str], active: Option<&str>| GroupState {
            id: id.into(),
            tab_ids: tabs.iter().map(|tab| tab.to_string()).collect(),
            active_tab_id: active.map(str::to_string),
        };
        store.set_layout(
            vec![
                g("main", &["t1", "t2"], Some("ghost")),
                g("main", &["t3"], None),                // duplicate id: dropped
                g("", &["t3"], None),                    // empty id: dropped
                g("a", &[], None),                       // empty: dropped
                g("b", &["t2", "t3", "zz"], Some("t2")), // t2 claimed twice, zz unknown
                g("c", &["t4"], None),
                g("d", &["t5"], Some("t5")),
                g("e", &["t1"], None), // past the fourth: merged into the first
            ],
            "e".into(),
            Orientation::Horizontal,
            vec![1.0, f64::NAN],
        );
        store.normalize();
        let order: Vec<&str> = store.groups().iter().map(|group| group.id.as_str()).collect();
        assert_eq!(order, ["main", "b", "c", "d"]);
        // `e`'s t1 merged into main, then dropped as claimed twice; t6 (unowned) goes to the focused
        // group, which after the merge is main (e is gone).
        assert_eq!(group_ids(&store)[0], ["t1", "t2", "t6"]);
        assert_eq!(group_ids(&store)[1], ["t3"]);
        assert_eq!(store.groups()[0].active_tab_id.as_deref(), Some("t1"), "a bad active is repaired");
        assert_eq!(store.groups()[1].active_tab_id.as_deref(), Some("t3"));
        assert_eq!(store.focused_group_id(), "main");
        assert_eq!(store.sizes(), [25.0, 25.0, 25.0, 25.0]);
        assert_eq!(store.active_tab_id(), Some("t1"), "the global active comes from the focused group");
        assert_eq!(store.orientation(), Orientation::Horizontal);
        let _ = ids;

        // Nothing left: one empty main.
        let mut empty = TabStore::new();
        empty.set_layout(vec![g("x", &["gone"], Some("gone"))], "x".into(), Orientation::Vertical, vec![]);
        empty.normalize();
        assert_eq!(empty.groups(), [g("x", &[], None)]);
        assert_eq!(empty.active_tab_id(), None);
    }

    #[test]
    fn focus_group_takes_its_active_tab_or_keeps_the_current() {
        let (mut store, ids) = store_with(3);
        store.split(&ids[2], SplitDirection::Right, "g2".into());
        store.focus_group("main");
        assert_eq!(store.focused_group_id(), "main");
        assert_eq!(store.active_tab_id(), Some(ids[0].as_str()));
        store.focus_group("unknown");
        assert_eq!(store.focused_group_id(), "main", "an unknown id falls back to the first group");
        assert!(store.activate_in_group("g2", &ids[2]));
        assert!(!store.activate_in_group("g2", &ids[0]));
        assert_eq!(store.active_tab_id(), Some(ids[2].as_str()));
    }

    #[test]
    fn orientation_strings_and_flip() {
        assert_eq!(Orientation::Vertical.flipped(), Orientation::Horizontal);
        assert_eq!(Orientation::from_vue("horizontal"), Some(Orientation::Horizontal));
        assert_eq!(Orientation::Vertical.as_str(), "vertical");
        assert_eq!(Orientation::from_vue("diagonal"), None);
    }
}
