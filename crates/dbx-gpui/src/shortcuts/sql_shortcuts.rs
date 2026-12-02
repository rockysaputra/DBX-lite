//! User SQL shortcuts: `lib/sql/sqlShortcutActions.ts`, `normalizeSqlShortcuts`
//! (`settingsStore.ts:1348-1364`) and `isCharacterProducingShortcut`
//! (`lib/editor/queryEditorSqlShortcut.ts:10-17`).

use serde_json::{json, Map, Value};

use super::display::{canonical_shortcut_key, parse_shortcut_parts};
use super::registry::{definitions, ShortcutScope};
use crate::settings::editor::{format_shortcut, Platform};

/// `SQL_SHORTCUT_TABLE_TOKEN`.
pub const SQL_SHORTCUT_TABLE_TOKEN: &str = "${table}";

/// `SqlShortcutAction`. `enabled` is `None` when the stored item has no `enabled` key (Vue's
/// `enabled?: boolean`; every reader treats it as `!== false`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlShortcut {
    pub id: String,
    pub label: String,
    pub shortcut: String,
    pub sql: String,
    pub enabled: bool,
}

impl SqlShortcut {
    /// The stored JSON (`{id, label, shortcut, sql, enabled}`).
    pub fn to_value(&self) -> Value {
        json!({ "id": self.id, "label": self.label, "shortcut": self.shortcut, "sql": self.sql, "enabled": self.enabled })
    }

    /// An item as `sqlShortcutActions.ts` reads it (`enabled !== false`), without normalizing.
    pub fn from_value(value: &Value) -> Option<SqlShortcut> {
        let o = value.as_object()?;
        let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
        Some(SqlShortcut {
            id: text("id").unwrap_or_default(),
            label: text("label").unwrap_or_default(),
            shortcut: text("shortcut").unwrap_or_default(),
            sql: text("sql").unwrap_or_default(),
            enabled: o.get("enabled") != Some(&Value::Bool(false)),
        })
    }
}

/// `normalizeSqlShortcuts(value)` at load (no existing list): valid items, shortcut trimmed,
/// `enabled !== false`.
pub fn normalize_sql_shortcuts(value: Option<&Value>) -> Vec<SqlShortcut> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let o = item.as_object()?;
            let id = o.get("id")?.as_str().filter(|s| !s.is_empty())?;
            let label = o.get("label")?.as_str().filter(|s| !s.is_empty())?;
            let shortcut = o.get("shortcut")?.as_str()?;
            let sql = o.get("sql")?.as_str()?;
            Some(SqlShortcut {
                id: id.to_string(),
                label: label.to_string(),
                shortcut: shortcut.trim().to_string(),
                sql: sql.to_string(),
                enabled: o.get("enabled") != Some(&Value::Bool(false)),
            })
        })
        .collect()
}

/// The stored array.
pub fn sql_shortcuts_value(list: &[SqlShortcut]) -> Value {
    Value::Array(list.iter().map(SqlShortcut::to_value).collect())
}

/// `resolveSqlShortcutTemplate`: every `${table}` becomes the trimmed table text.
pub fn resolve_template(template: &str, selected_table: &str) -> String {
    template.replace(SQL_SHORTCUT_TABLE_TOKEN, selected_table.trim())
}

/// `enabledSqlShortcutActions`: enabled and bound.
pub fn enabled_sql_shortcuts(list: &[SqlShortcut]) -> Vec<SqlShortcut> {
    list.iter().filter(|a| a.enabled && !a.shortcut.trim().is_empty()).cloned().collect()
}

/// `shortcutsUseSameKeys` of `sqlShortcutActions.ts` (canonical key, then `formatShortcut`).
fn same_keys(first: &str, second: &str, platform: Platform) -> bool {
    if first.is_empty() || second.is_empty() {
        return false;
    }
    canonical_shortcut_key(first) == canonical_shortcut_key(second)
        || format_shortcut(first, platform).to_lowercase() == format_shortcut(second, platform).to_lowercase()
}

/// `findSqlShortcutConflicts`: the ids of enabled SQL shortcuts that share keys with another
/// enabled SQL shortcut, or with an editor / global action of `editor` (the normalized
/// `shortcuts` map). Insertion order, as Vue's `Set`.
pub fn sql_shortcut_conflicts(list: &[SqlShortcut], editor: &Map<String, Value>, platform: Platform) -> Vec<String> {
    let mut conflicts: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        if !conflicts.iter().any(|c| c == id) {
            conflicts.push(id.to_string());
        }
    };
    let fixed: Vec<&str> = definitions()
        .iter()
        .filter(|d| matches!(d.scope, ShortcutScope::Editor | ShortcutScope::Global))
        .map(|d| d.id)
        .collect();
    for action in list {
        if !action.enabled || action.shortcut.trim().is_empty() {
            continue;
        }
        let duplicate = list.iter().find(|other| {
            other.id != action.id
                && other.enabled
                && !other.shortcut.trim().is_empty()
                && same_keys(&other.shortcut, &action.shortcut, platform)
        });
        if let Some(duplicate) = duplicate {
            add(&action.id);
            add(&duplicate.id);
        }
        let fixed_conflict = fixed.iter().any(|id| {
            let value = editor.get(*id).and_then(Value::as_str).unwrap_or("");
            !value.is_empty() && same_keys(value, &action.shortcut, platform)
        });
        if fixed_conflict {
            add(&action.id);
        }
    }
    conflicts
}

/// `hasSqlShortcutConflicts`.
pub fn has_sql_shortcut_conflicts(list: &[SqlShortcut], editor: &Map<String, Value>, platform: Platform) -> bool {
    !sql_shortcut_conflicts(list, editor, platform).is_empty()
}

/// `isCharacterProducingShortcut`: a letter with no Mod / Meta / Ctrl / Alt (Vue routes these
/// through a DOM handler instead of the keymap; both run the same action).
pub fn is_character_producing_shortcut(shortcut: &str) -> bool {
    let parts = parse_shortcut_parts(shortcut.trim());
    let Some((key, modifiers)) = parts.split_last() else { return false };
    let mut chars = key.chars();
    let letter = matches!((chars.next(), chars.next()), (Some(c), None) if c.is_ascii_alphabetic());
    letter && !modifiers.iter().any(|m| matches!(m.as_str(), "Mod" | "Meta" | "Ctrl" | "Alt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_takes_the_trimmed_table() {
        assert_eq!(resolve_template("SELECT * FROM ${table} -- ${table}", " users "), "SELECT * FROM users -- users");
    }
}
