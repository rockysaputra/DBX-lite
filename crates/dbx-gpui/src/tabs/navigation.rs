//! Tab navigation history and the Ctrl+Tab switcher (pure).
//!
//! Mirrors `lib/tabs/tabNavigationHistory.ts` (`recordTabVisit`, `moveInTabNavigationHistory`),
//! `lib/tabs/tabSwitcher.ts` (`tabSwitcherOrder`, `initialTabSwitcherSelection`,
//! `moveTabSwitcherSelection`) and `lib/tabs/tabSwitcherKeyboard.ts` (the release keys, the keydown
//! action and the controller). The workspace drives them (`App.vue:1245-1262`, `:2997-3069`).
//! Fixture replay: `tests/tabs_parity.rs`.

use std::collections::BTreeSet;

use super::model::{TabId, TabRecord};
use crate::sidebar::actions::{matches_shortcut, KeyInput};

/// `MAX_TAB_NAVIGATION_HISTORY`.
pub const MAX_TAB_NAVIGATION_HISTORY: usize = 100;

/// The visited tabs (`TabNavigationHistory`: `entries`, `index`) and the activation the history
/// itself caused (`pendingTabHistoryNavigationId`, `App.vue:413`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabNavigationHistory {
    entries: Vec<TabId>,
    /// `-1` while empty.
    index: isize,
    pending: Option<TabId>,
}

impl TabNavigationHistory {
    pub fn new() -> Self {
        TabNavigationHistory { entries: Vec::new(), index: -1, pending: None }
    }

    pub fn entries(&self) -> &[TabId] {
        &self.entries
    }

    pub fn index(&self) -> isize {
        self.index
    }

    /// `recordTabVisit`: a blank id or the tab already at the cursor changes nothing; otherwise
    /// the entries after the cursor are dropped, the id is appended and the oldest entries beyond
    /// 100 fall off. The cursor ends on the new last entry.
    pub fn record(&mut self, id: &str) {
        if id.is_empty() || self.entry_at(self.index) == Some(id) {
            return;
        }
        let keep = (self.index + 1).max(0) as usize;
        self.entries.truncate(keep);
        self.entries.push(id.to_string());
        if self.entries.len() > MAX_TAB_NAVIGATION_HISTORY {
            let excess = self.entries.len() - MAX_TAB_NAVIGATION_HISTORY;
            self.entries.drain(..excess);
        }
        self.index = self.entries.len() as isize - 1;
    }

    fn entry_at(&self, index: isize) -> Option<&str> {
        usize::try_from(index).ok().and_then(|index| self.entries.get(index)).map(String::as_str)
    }

    /// `moveInTabNavigationHistory`: walks from the cursor in `direction` to the first entry that
    /// is open (`live`) and is not `current`. The cursor moves there; the entries stay.
    fn step(&mut self, direction: isize, live: &dyn Fn(&str) -> bool, current: Option<&str>) -> Option<TabId> {
        let mut index = self.index + direction;
        while index >= 0 && (index as usize) < self.entries.len() {
            let id = &self.entries[index as usize];
            if Some(id.as_str()) != current && live(id) {
                let id = id.clone();
                self.index = index;
                return Some(id);
            }
            index += direction;
        }
        None
    }

    /// Back (`-1`). `current` is the active tab, which is skipped (Vue passes it as the fourth
    /// argument; the brief's two-argument form lacks it).
    pub fn back(&mut self, live: &dyn Fn(&str) -> bool, current: Option<&str>) -> Option<TabId> {
        self.step(-1, live, current)
    }

    /// Forward (`1`).
    pub fn forward(&mut self, live: &dyn Fn(&str) -> bool, current: Option<&str>) -> Option<TabId> {
        self.step(1, live, current)
    }

    /// `activateTabFromHistory` (`App.vue:2997-3009`): moves the cursor and marks the coming
    /// activation as the history's own, so the `activeTabId` watcher does not record it. The caller
    /// activates the returned tab and calls [`Self::rollback`] with the returned snapshot when that
    /// fails.
    pub fn navigate(
        &mut self,
        direction: isize,
        live: &dyn Fn(&str) -> bool,
        current: Option<&str>,
    ) -> Option<(TabId, TabNavigationHistory)> {
        let before = self.clone();
        let id = self.step(direction, live, current)?;
        self.pending = Some(id.clone());
        Some((id, before))
    }

    /// The history before a failed [`Self::navigate`] activation.
    pub fn rollback(&mut self, before: TabNavigationHistory) {
        *self = TabNavigationHistory { pending: None, ..before };
    }

    /// The `activeTabId` watcher (`App.vue:1245-1262`): the tab the history just navigated to is
    /// not recorded again; any other activation is a visit; no active tab clears the marker.
    pub fn on_active_changed(&mut self, id: Option<&str>) {
        match id {
            Some(id) if self.pending.as_deref() == Some(id) => self.pending = None,
            Some(id) => {
                self.pending = None;
                self.record(id);
            }
            None => self.pending = None,
        }
    }
}

/// `tabSwitcherOrder`: the tabs in `recent` (oldest first, as recorded on activation) newest first,
/// then the tabs never visited in bar order. Ids with no tab are dropped.
pub fn switcher_order(recent: &[TabId], tabs: &[TabRecord]) -> Vec<TabId> {
    let mut ordered: Vec<TabId> = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for id in recent.iter().rev() {
        if !seen.insert(id.as_str()) {
            continue;
        }
        if tabs.iter().any(|tab| &tab.id == id) {
            ordered.push(id.clone());
        }
    }
    for tab in tabs {
        if !seen.contains(tab.id.as_str()) {
            ordered.push(tab.id.clone());
        }
    }
    ordered
}

/// `initialTabSwitcherSelection`: the previous tab, so a quick tap toggles the two most recent.
pub fn initial_selection(count: usize) -> usize {
    usize::from(count > 1)
}

/// `moveTabSwitcherSelection`: wraps; `-1` when there is nothing to select.
pub fn move_selection(current: isize, delta: isize, count: usize) -> isize {
    if count == 0 {
        return -1;
    }
    let count = count as isize;
    if current < 0 {
        return if delta > 0 { 0 } else { count - 1 };
    }
    (current + delta + count) % count
}

// ------------------------------------------------------------------ the switcher keyboard

/// `TabSwitcherKeyboardAction`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitcherKey {
    Move(isize),
    Commit,
    Cancel,
}

/// `parseShortcutParts` (`shortcutDisplay.ts`): `"Mod++"` is Mod and the plus key.
fn shortcut_parts(shortcut: &str) -> Vec<&str> {
    if let Some(prefix) = shortcut.strip_suffix("++") {
        let mut parts: Vec<&str> = prefix.split('+').filter(|part| !part.is_empty()).collect();
        parts.push("Plus");
        return parts;
    }
    shortcut.split('+').filter(|part| !part.is_empty()).collect()
}

/// `normalizeReleaseKey`.
fn normalize_release_key(key: &str) -> String {
    match key {
        "Ctrl" | "Control" => "Control".into(),
        "Cmd" | "Meta" => "Meta".into(),
        "Space" => " ".into(),
        "Plus" => "+".into(),
        key if key.chars().count() == 1 => key.to_lowercase(),
        key => key.to_string(),
    }
}

/// `tabSwitcherReleaseKeys`: the keys whose release commits. `event` is the opening press; `mac` is
/// `isMacShortcutPlatform(platform)`.
pub fn release_keys(shortcut: &str, event: &KeyInput, mac: bool) -> BTreeSet<String> {
    let parts = shortcut_parts(shortcut);
    let key = parts.last().copied();
    let modifiers: BTreeSet<&str> = parts.iter().take(parts.len().saturating_sub(1)).copied().collect();
    let mut keys = BTreeSet::new();
    if modifiers.contains("Mod") {
        if mac {
            keys.insert("Meta".to_string());
        } else {
            if event.ctrl {
                keys.insert("Control".to_string());
            }
            if event.meta {
                keys.insert("Meta".to_string());
            }
        }
    }
    if modifiers.contains("Ctrl") || modifiers.contains("Control") {
        keys.insert("Control".to_string());
    }
    if modifiers.contains("Meta") || modifiers.contains("Cmd") {
        keys.insert("Meta".to_string());
    }
    if modifiers.contains("Alt") {
        keys.insert("Alt".to_string());
    }
    if modifiers.contains("Shift") {
        keys.insert("Shift".to_string());
    }
    if keys.is_empty() {
        if let Some(key) = key {
            keys.insert(normalize_release_key(key));
        }
    }
    keys
}

/// `tabSwitcherDirectionFromShortcut`: an exact match advances; adding Shift to the configured
/// combo moves back.
pub fn direction_from_shortcut(event: &KeyInput, shortcut: &str, mac: bool) -> Option<isize> {
    if matches_shortcut(event, shortcut, mac) {
        return Some(1);
    }
    if event.shift && matches_shortcut(&KeyInput { shift: false, ..event.clone() }, shortcut, mac) {
        return Some(-1);
    }
    None
}

/// `tabSwitcherKeydownAction`.
pub fn keydown_action(event: &KeyInput, shortcut: &str, mac: bool) -> Option<SwitcherKey> {
    if let Some(direction) = direction_from_shortcut(event, shortcut, mac) {
        return Some(SwitcherKey::Move(direction));
    }
    match event.key.as_str() {
        "ArrowDown" => Some(SwitcherKey::Move(1)),
        "ArrowUp" => Some(SwitcherKey::Move(-1)),
        "Enter" => Some(SwitcherKey::Commit),
        "Escape" => Some(SwitcherKey::Cancel),
        _ => None,
    }
}

/// What the controller asks of the switcher (`move` / `commit` / `cancel` options).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitcherCommand {
    Move(isize),
    Commit,
    Cancel,
}

/// `createTabSwitcherKeyboardController`: the keys whose release commits, remembered from the
/// opening press. Every method returns what Vue's reports as handled plus the command it ran.
#[derive(Clone, Debug, Default)]
pub struct SwitcherKeyboard {
    release: BTreeSet<String>,
}

impl SwitcherKeyboard {
    pub fn reset(&mut self) {
        self.release.clear();
    }

    /// `rememberOpeningEvent`.
    pub fn remember_opening(&mut self, shortcut: &str, event: &KeyInput, mac: bool) {
        self.release = release_keys(shortcut, event, mac);
    }

    pub fn release_set(&self) -> &BTreeSet<String> {
        &self.release
    }

    /// `handleKeydownCapture` while the switcher is open.
    pub fn keydown(&mut self, event: &KeyInput, shortcut: &str, mac: bool) -> Option<SwitcherCommand> {
        let command = match keydown_action(event, shortcut, mac)? {
            SwitcherKey::Move(direction) => SwitcherCommand::Move(direction),
            SwitcherKey::Commit => {
                self.reset();
                SwitcherCommand::Commit
            }
            SwitcherKey::Cancel => {
                self.reset();
                SwitcherCommand::Cancel
            }
        };
        Some(command)
    }

    /// `handleKeyup` while open: releasing a remembered key commits.
    pub fn keyup(&mut self, key: &str) -> Option<SwitcherCommand> {
        if !self.release.contains(&normalize_release_key(key)) {
            return None;
        }
        self.reset();
        Some(SwitcherCommand::Commit)
    }

    /// `handleWindowBlur` / a hidden `visibilitychange` (`cancelForDeactivation`).
    pub fn deactivate(&mut self, open: bool) -> Option<SwitcherCommand> {
        self.reset();
        open.then_some(SwitcherCommand::Cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live<'a>(open: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |id| open.contains(&id)
    }

    #[test]
    fn record_ignores_repeat_and_blank_and_truncates_forward() {
        let mut history = TabNavigationHistory::new();
        for id in ["a", "a", "", "b", "c"] {
            history.record(id);
        }
        assert_eq!(history.entries(), ["a", "b", "c"]);
        assert_eq!(history.index(), 2);
        let open = ["a", "b", "c"];
        assert_eq!(history.back(&live(&open), Some("c")).as_deref(), Some("b"));
        history.record("d");
        assert_eq!(history.entries(), ["a", "b", "d"]);
        assert_eq!(history.index(), 2);
    }

    #[test]
    fn history_is_capped_at_100() {
        let mut history = TabNavigationHistory::new();
        for n in 0..105 {
            history.record(&format!("t{n}"));
        }
        assert_eq!(history.entries().len(), 100);
        assert_eq!(history.entries()[0], "t5");
        assert_eq!(history.index(), 99);
    }

    #[test]
    fn back_skips_closed_current_and_stops_at_the_ends() {
        let mut history = TabNavigationHistory::new();
        for id in ["a", "b", "c"] {
            history.record(id);
        }
        // `b` is closed: back from c lands on a.
        assert_eq!(history.back(&live(&["a", "c"]), Some("c")).as_deref(), Some("a"));
        assert_eq!(history.back(&live(&["a", "c"]), Some("a")), None);
        assert_eq!(history.index(), 0, "a miss leaves the cursor");
        assert_eq!(history.forward(&live(&["a", "c"]), Some("a")).as_deref(), Some("c"));
        assert_eq!(history.forward(&live(&["a", "c"]), Some("c")), None);
    }

    #[test]
    fn navigated_activation_is_not_recorded() {
        let mut history = TabNavigationHistory::new();
        for id in ["a", "b", "c"] {
            history.record(id);
        }
        let open = ["a", "b", "c"];
        let (id, before) = history.navigate(-1, &live(&open), Some("c")).unwrap();
        assert_eq!(id, "b");
        history.on_active_changed(Some("b"));
        assert_eq!(history.entries(), ["a", "b", "c"]);
        assert_eq!(history.index(), 1);
        // A user activation records again, dropping the forward entries.
        history.on_active_changed(Some("x"));
        assert_eq!(history.entries(), ["a", "b", "x"]);
        // A failed activation restores the cursor and the marker.
        let mut other = history.clone();
        let (_, snapshot) = other.navigate(-1, &live(&["a", "b", "x"]), Some("x")).unwrap();
        other.rollback(snapshot);
        assert_eq!(other, history);
        let _ = before;
    }

    #[test]
    fn order_is_mru_then_bar_order() {
        let tab = |id: &str| TabRecord::blank(id.into(), 0, "c", "d", super::super::model::TabMode::Query);
        let tabs = [tab("a"), tab("b"), tab("c"), tab("d")];
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(switcher_order(&ids(&["a", "c"]), &tabs), ids(&["c", "a", "b", "d"]));
        assert_eq!(switcher_order(&ids(&["c", "a", "c", "b"]), &tabs), ids(&["b", "c", "a", "d"]));
        assert_eq!(switcher_order(&ids(&["x", "b", "y"]), &tabs[..2]), ids(&["b", "a"]));
        assert!(switcher_order(&ids(&["a"]), &[]).is_empty());
    }

    #[test]
    fn selection_starts_on_the_previous_tab_and_wraps() {
        assert_eq!(initial_selection(0), 0);
        assert_eq!(initial_selection(1), 0);
        assert_eq!(initial_selection(2), 1);
        assert_eq!(move_selection(0, -1, 4), 3);
        assert_eq!(move_selection(3, 1, 4), 0);
        assert_eq!(move_selection(-1, -1, 4), 3);
        assert_eq!(move_selection(-1, 1, 4), 0);
        assert_eq!(move_selection(0, 1, 0), -1);
    }

    fn press(key: &str, ctrl: bool, shift: bool) -> KeyInput {
        KeyInput { key: key.into(), ctrl, shift, ..KeyInput::default() }
    }

    #[test]
    fn controller_commits_on_release_of_the_opening_modifier() {
        let mut keyboard = SwitcherKeyboard::default();
        keyboard.remember_opening("Ctrl+Tab", &press("Tab", true, false), true);
        assert_eq!(keyboard.keydown(&press("Tab", true, false), "Ctrl+Tab", true), Some(SwitcherCommand::Move(1)));
        assert_eq!(keyboard.keydown(&press("Tab", true, true), "Ctrl+Tab", true), Some(SwitcherCommand::Move(-1)));
        assert_eq!(keyboard.keyup("Tab"), None);
        assert_eq!(keyboard.keyup("Control"), Some(SwitcherCommand::Commit));
        assert_eq!(keyboard.keyup("Control"), None, "reset after the commit");
    }
}
