//! The Redis key search: the history of submitted patterns and the key templates
//! (`lib/redis/redisKeySearchHistory.ts`, `lib/redis/redisKeyTemplates.ts`). Both are pure over plain values;
//! the search row of the key pane (`key_pane/search_row.rs`) owns the state and the menus.

pub mod history;
pub mod templates;

pub use history::{forget, load, read_history, remember, scope_key, write_history, HISTORY_KEY, MAX_HISTORY_PER_SCOPE};
pub use templates::{filter_templates, normalize_templates, normalize_templates_value, resolve_templates};
