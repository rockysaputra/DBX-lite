//! The "Global" timeout cards: which connections inherit the global connect / query timeouts.
//! GPUI keeps them where Vue's settings store keeps them, in the editor settings
//! (`connectTimeoutInheritConnectionIds` / `queryTimeoutInheritConnectionIds`, next to
//! `globalConnectTimeoutSecs` / `globalQueryTimeoutSecs`), not in `ConnectionConfig`.
//!
//! Mirrors `stores/connectionStore.ts`: `normalizeConnection` :1308-1309 (inherit = id in the
//! list), `persistTimeoutInheritance` :8262-8270 (Set add / delete, then save when changed),
//! `persistConnectionDeletion` :8291-8294 (drop ids of removed connections), and
//! `ConnectionDialog.vue` `persistGlobalTimeoutDrafts` CD:5385-5402 (normalized global drafts).

use serde_json::Value;

use super::form::{GlobalTimeouts, TimeoutInheritance};
use super::rules::{normalize_connect_timeout_secs, normalize_query_timeout_secs};
use crate::settings::editor::EditorSettingsView;

pub const CONNECT_IDS_KEY: &str = "connectTimeoutInheritConnectionIds";
pub const QUERY_IDS_KEY: &str = "queryTimeoutInheritConnectionIds";
pub const GLOBAL_CONNECT_KEY: &str = "globalConnectTimeoutSecs";
pub const GLOBAL_QUERY_KEY: &str = "globalQueryTimeoutSecs";

/// The stored id list, normalized like `normalizeEditorSettings` (settingsStore.ts:1451):
/// strings only, trimmed, non-empty, first occurrence kept.
pub fn inherit_ids(settings: &EditorSettingsView, key: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in settings.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        let id = id.trim();
        if !id.is_empty() && !ids.iter().any(|seen| seen == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

/// `normalizeConnection` :1308-1309 for a config without explicit flags.
pub fn inheritance_for(id: &str, settings: &EditorSettingsView) -> TimeoutInheritance {
    TimeoutInheritance {
        connect: inherit_ids(settings, CONNECT_IDS_KEY).iter().any(|seen| seen == id),
        query: inherit_ids(settings, QUERY_IDS_KEY).iter().any(|seen| seen == id),
    }
}

/// `settingsStore.editorSettings.globalConnectTimeoutSecs` / `globalQueryTimeoutSecs`,
/// normalized (`normalizeGlobalConnectTimeoutSecs` / `normalizeGlobalQueryTimeoutSecs`).
pub fn global_timeouts(settings: &EditorSettingsView) -> GlobalTimeouts {
    let number = |key: &str| settings.get(key).and_then(Value::as_f64);
    GlobalTimeouts {
        connect_secs: normalize_connect_timeout_secs(number(GLOBAL_CONNECT_KEY)),
        query_secs: normalize_query_timeout_secs(number(GLOBAL_QUERY_KEY)),
    }
}

/// `persistGlobalTimeoutDrafts` (the normalized drafts) plus `persistTimeoutInheritance` for
/// `id`. Returns `true` when the settings changed; the caller saves them.
pub fn persist(
    id: &str,
    inherit: TimeoutInheritance,
    global: GlobalTimeouts,
    settings: &mut EditorSettingsView,
) -> bool {
    let global_changed = persist_global(global, settings);
    persist_inheritance(id, inherit, settings) || global_changed
}

/// `persistGlobalTimeoutDrafts` CD:5385-5402: the normalized drafts, written when either differs
/// from the stored globals. Returns `true` when the settings changed.
pub fn persist_global(global: GlobalTimeouts, settings: &mut EditorSettingsView) -> bool {
    let global = GlobalTimeouts {
        connect_secs: normalize_connect_timeout_secs(Some(global.connect_secs as f64)),
        query_secs: normalize_query_timeout_secs(Some(global.query_secs as f64)),
    };
    if global == global_timeouts(settings) {
        return false;
    }
    settings.set_raw(GLOBAL_CONNECT_KEY, Value::from(global.connect_secs));
    settings.set_raw(GLOBAL_QUERY_KEY, Value::from(global.query_secs));
    true
}

/// `persistTimeoutInheritance` :8262-8270: `id` joins (end of the list) or leaves each list.
/// Returns `true` when the settings changed.
pub fn persist_inheritance(id: &str, inherit: TimeoutInheritance, settings: &mut EditorSettingsView) -> bool {
    let mut changed = false;
    for (key, on) in [(CONNECT_IDS_KEY, inherit.connect), (QUERY_IDS_KEY, inherit.query)] {
        let mut ids = inherit_ids(settings, key);
        let before = ids.clone();
        if on {
            if !ids.iter().any(|seen| seen == id) {
                ids.push(id.to_string());
            }
        } else {
            ids.retain(|seen| seen != id);
        }
        if ids != before {
            settings.set_raw(key, ids_value(&ids));
            changed = true;
        }
    }
    changed
}

/// Drops the ids of connections that no longer exist from both lists
/// (`persistConnectionDeletion` :8291-8294). Returns `true` when the settings changed.
pub fn prune(ids_kept: &[String], settings: &mut EditorSettingsView) -> bool {
    let mut changed = false;
    for key in [CONNECT_IDS_KEY, QUERY_IDS_KEY] {
        let before = inherit_ids(settings, key);
        let ids: Vec<String> = before.iter().filter(|id| ids_kept.contains(id)).cloned().collect();
        if ids != before {
            settings.set_raw(key, ids_value(&ids));
            changed = true;
        }
    }
    changed
}

fn ids_value(ids: &[String]) -> Value {
    Value::Array(ids.iter().cloned().map(Value::String).collect())
}

/// `sidebarShowConnectionNotes`, written by the dialog's Save only (`connectionNoteVisibilityDraft.ts`).
pub const SHOW_NOTES_KEY: &str = "sidebarShowConnectionNotes";

/// The editor-settings keys the connection save / delete paths write. Vue updates only these
/// on the live store (`updateEditorSettingsAndPersist({ connectTimeoutInheritConnectionIds, … })`,
/// connectionStore.ts:8254-8260; `updateEditorSettings({ globalConnectTimeoutSecs, … })`,
/// CD:5393), never a whole snapshot.
pub const CONNECTION_SETTINGS_KEYS: [&str; 5] =
    [CONNECT_IDS_KEY, QUERY_IDS_KEY, GLOBAL_CONNECT_KEY, GLOBAL_QUERY_KEY, SHOW_NOTES_KEY];

/// Copies onto `into` the [`CONNECTION_SETTINGS_KEYS`] that this operation changed: those where
/// `ours` (the operation's copy) differs from `base` (the copy it started from). Every other key
/// of `into`, including a connection key the operation left alone, keeps its current value.
/// Returns `true` when `into` changed.
pub fn merge_connection_keys(
    base: &EditorSettingsView,
    ours: &EditorSettingsView,
    into: &mut EditorSettingsView,
) -> bool {
    let mut changed = false;
    for key in CONNECTION_SETTINGS_KEYS {
        let Some(value) = ours.raw().get(key) else { continue };
        if base.raw().get(key) != Some(value) && into.raw().get(key) != Some(value) {
            into.set_raw(key, value.clone());
            changed = true;
        }
    }
    changed
}

/// Saves what [`merge_connection_keys`] would copy on top of the settings stored now, so a
/// settings change committed since `base` was copied (the settings page, another save) is kept
/// on disk. Fails without writing when the stored settings cannot be read.
pub async fn save_connection_keys(
    base: &EditorSettingsView,
    ours: &EditorSettingsView,
    storage: &dbx_core::storage::Storage,
) -> Result<(), String> {
    let stored = storage.load_editor_settings().await?;
    let mut latest = EditorSettingsView::from_stored(stored.as_ref(), ours.platform());
    if merge_connection_keys(base, ours, &mut latest) {
        latest.save_async(storage).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::settings::editor::Platform;

    const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };

    #[test]
    fn global_draft_is_normalized_and_written_once() {
        let mut view = EditorSettingsView::from_stored(None, Platform::Other);
        let own = TimeoutInheritance { connect: false, query: false };
        assert!(!persist("c", own, GLOBAL, &mut view), "defaults unchanged");
        assert!(persist("c", own, GlobalTimeouts { connect_secs: 20, query_secs: 60 }, &mut view));
        assert_eq!(view.raw()[GLOBAL_CONNECT_KEY], json!(20));
        assert_eq!(global_timeouts(&view), GlobalTimeouts { connect_secs: 20, query_secs: 60 });
        assert!(!persist("c", own, GlobalTimeouts { connect_secs: 20, query_secs: 60 }, &mut view));
    }

    #[test]
    fn stored_ids_are_normalized() {
        let view = EditorSettingsView::from_stored(
            Some(&json!({ CONNECT_IDS_KEY: [" a ", "a", "", 3, "b"] })),
            Platform::Other,
        );
        assert_eq!(inherit_ids(&view, CONNECT_IDS_KEY), ["a", "b"]);
        assert_eq!(inheritance_for("a", &view), TimeoutInheritance { connect: true, query: false });
    }
}
