//! The bounds of Vue's per-tab browser cache (`lib/tabs/documentBrowserStateCache.ts`, "DSC:1-110") and the
//! activation decision of `DocumentBrowser.vue` ("DB:131-134, 1519-1530"), kept as pure rules (R4: there
//! is no cache port; a GPUI tab keeps its browser entity, so only the memory bounds of a hidden tab and
//! the "does activation re-query" decision remain).

/// Payloads larger than this are dropped; the tab reloads instead (DSC:50-52).
pub const MAX_RESTORED_DOCUMENT_ROWS: usize = 2_000;
/// Only the most recently used tabs keep rows (DSC:53-56).
pub const MAX_DATA_ENTRIES: usize = 8;

/// The tabs that keep their rows, oldest first (`trimDataPayloads`, DSC:80-90).
#[derive(Clone, Debug, Default)]
pub struct HiddenPayloads {
    recency: Vec<String>,
}

impl HiddenPayloads {
    pub fn new() -> Self {
        Self::default()
    }

    /// A tab keeps `rows` rows (`saveDocumentBrowserState` with a payload). Returns the tab ids whose
    /// payload must now be dropped: the tab itself when it holds too many rows, and the least recent
    /// tabs beyond [`MAX_DATA_ENTRIES`]. The conditions of a dropped tab stay with the tab.
    pub fn keep(&mut self, tab: &str, rows: usize) -> Vec<String> {
        self.forget(tab);
        if rows > MAX_RESTORED_DOCUMENT_ROWS {
            return vec![tab.to_string()];
        }
        self.recency.push(tab.to_string());
        let excess = self.recency.len().saturating_sub(MAX_DATA_ENTRIES);
        self.recency.drain(..excess).collect()
    }

    /// A tab is activated again (`restoreDocumentBrowserState` refreshes recency).
    pub fn touch(&mut self, tab: &str) {
        if let Some(index) = self.recency.iter().position(|id| id == tab) {
            let id = self.recency.remove(index);
            self.recency.push(id);
        }
    }

    /// A tab saved conditions only, or was cleared or closed.
    pub fn forget(&mut self, tab: &str) {
        self.recency.retain(|id| id != tab);
    }

    pub fn holds(&self, tab: &str) -> bool {
        self.recency.iter().any(|id| id == tab)
    }
}

/// What the rows on screen were loaded under (`documentDataSignature`, DB:317-324; the store kind and
/// the infinite-scroll flag are constant here).
#[derive(Clone, PartialEq, Eq)]
pub struct LoadSignature {
    pub connection_id: String,
    pub database: String,
    pub collection: String,
    pub filter: Option<String>,
    pub sort: Option<String>,
    pub page: usize,
    pub page_size: usize,
}

/// Ids and lengths only: never the database or collection name, nor the filter or sort text.
impl std::fmt::Debug for LoadSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadSignature")
            .field("connection_id", &self.connection_id)
            .field("page", &self.page)
            .field("page_size", &self.page_size)
            .field("filter_len", &self.filter.as_ref().map(String::len))
            .field("sort_len", &self.sort.as_ref().map(String::len))
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivationLoad {
    Keep,
    Reload,
}

/// Whether activating a tab re-queries (DB:398 and :2286). The rows are kept only when a load
/// completed under the same signature, its payload was not dropped and the last load did not fail.
/// A load that returned no rows is still a held load (`held` is `Some`), unlike a tab never loaded.
pub fn activation_load(
    held: Option<&LoadSignature>,
    now: &LoadSignature,
    payload_kept: bool,
    last_load_failed: bool,
) -> ActivationLoad {
    match held {
        Some(held) if held == now && payload_kept && !last_load_failed => ActivationLoad::Keep,
        _ => ActivationLoad::Reload,
    }
}

/// The refresh button always runs a real load, whatever was restored (DocumentBrowserTabState.spec :423).
pub fn refresh_load() -> ActivationLoad {
    ActivationLoad::Reload
}
