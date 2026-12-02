//! Keyboard shortcuts: the registry (`lib/editor/shortcutRegistry.ts`), key matching and
//! capture (`lib/editor/keyboardShortcuts.ts`), display (`lib/editor/shortcutDisplay.ts`),
//! conflicts and the user SQL shortcuts (`lib/sql/sqlShortcutActions.ts`).
//!
//! The live key routing (GPUI keymap) is `workspace::shortcuts`; normalization of the stored
//! map is `settings::editor::normalize_shortcuts`.

pub mod actions;
pub mod conflicts;
pub mod display;
pub mod keys;
pub mod registry;
pub mod sql_shortcuts;

pub use crate::settings::editor::{normalize_modifier_only, normalize_shortcuts, Platform};
pub use conflicts::{conflicting_ids, find_conflict};
pub use display::{canonical_shortcut_key, code_mirror_key, format_display, format_shortcut, shortcut_display_keys};
pub use keys::{
    event_to_modifier_only_shortcut, event_to_shortcut, matches_modifier_only_shortcut, matches_shortcut, KeyEvent,
    KeyEventLike,
};
pub use registry::{action_for, definition, definitions, ShortcutDef, ShortcutScope};
pub use sql_shortcuts::{sql_shortcut_conflicts, SqlShortcut};
