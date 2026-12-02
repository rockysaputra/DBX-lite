//! Quick Open (`Mod+P`, `components/quick-open/QuickOpenDialog.vue`, `composables/useQuickOpen.ts`):
//! one box over the connections, the loaded sidebar tree, the SQL Library, the external SQL files of
//! the SQL Files panel and a remote table search.
//!
//! - [`matcher`]: `matchQuickOpenText` (score bands, initials, word prefixes, pinyin) and the label
//!   highlight.
//! - [`items`]: the items and the four sources that build them.
//! - [`model`]: the query, the selection, the ranking and the remote-search constants.
//! - [`backend`]: the folder scan and the table search, off the UI thread.
//! - [`view`]: the dialog entity.
//!
//! The workspace side (building the sources, acting on a pick) is `workspace::quick_open_flow`.

pub mod backend;
pub mod items;
pub mod matcher;
pub mod model;
pub mod view;
