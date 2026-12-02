//! The key list model of the Redis browser (P5.2 Task 4): patterns and budgets, key batches, TTL helpers,
//! the byte-exact key store, the scan state machine and the `KeyList` entity.

pub mod batch;
pub mod model;
pub mod pattern;
pub mod scan;
pub mod store;
pub mod ttl;

/// R3: the standard base64 of the key's bytes. It is the identity everywhere (store, selection, delete,
/// rename); the display text is for drawing, copying and splitting into tree segments only.
pub type RawKey = std::sync::Arc<str>;

pub use batch::{chunk_key_raws, KEY_MUTATION_BATCH_SIZE};
pub use model::{KeyList, KeyListEvent, KeyListSettings, ListStatus, SearchMode, SearchSpec};
pub use pattern::{
    escape_glob_text, fuzzy_search_scan_budget, group_subtree_pattern, key_search_pattern, FUZZY_SEARCH_SCAN_COUNT_MAX,
    KEY_SEARCH_SCAN_COUNT_BUDGET, SCAN_PAGE_SIZE_DEFAULT, SCAN_PAGE_SIZE_MAX, SCAN_PAGE_SIZE_MIN,
    SCAN_PAGE_SIZE_OPTIONS,
};
pub use scan::{should_load_more, InfiniteScrollState};
pub use store::{key_raw_to_text, key_text_to_display, key_text_to_raw, KeyRecord, KeyStore};
pub use ttl::{
    display_ttl, format_ttl, ttl_badge_text, ttl_badge_tone, ttl_countdown_value, ttl_for_expiry_edit, TtlTone,
};
