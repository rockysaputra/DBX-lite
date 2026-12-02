//! `findShortcutConflict` (`shortcutRegistry.ts:708-715`) and the Shortcuts page's
//! `shortcutConflicts` (`EditorSettingsDialog.vue:1509-1514`).

use serde_json::{Map, Value};

use super::registry::{definition, definitions};
use crate::settings::editor::{shortcuts_use_same_keys, Platform};

fn get<'a>(all: &'a Map<String, Value>, id: &str) -> &'a str {
    all.get(id).and_then(Value::as_str).unwrap_or("")
}

/// The first other action of the same scope bound to the same keys as `shortcut`.
pub fn find_conflict(id: &str, shortcut: &str, all: &Map<String, Value>, platform: Platform) -> Option<&'static str> {
    if shortcut.is_empty() {
        return None;
    }
    let def = definition(id)?;
    definitions()
        .iter()
        .find(|item| {
            item.id != id && item.scope == def.scope && shortcuts_use_same_keys(get(all, item.id), shortcut, platform)
        })
        .map(|item| item.id)
}

/// Every action whose own shortcut conflicts, in registry order (`shortcutConflicts`).
pub fn conflicting_ids(all: &Map<String, Value>, platform: Platform) -> Vec<&'static str> {
    definitions()
        .iter()
        .filter(|def| find_conflict(def.id, get(all, def.id), all, platform).is_some())
        .map(|def| def.id)
        .collect()
}
