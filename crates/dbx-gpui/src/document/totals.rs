//! Document totals and paging (`lib/document/documentQueryTotals.ts`, "DQT"; `clampDocumentPage` of
//! `lib/document/elasticsearchDocumentTotals.ts`, "ETT:36-42"). Pure, no GPUI.

/// `DocumentQueryTotals`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentTotals {
    pub total: u64,
    pub total_is_exact: bool,
    pub pagination_total: Option<u64>,
}

/// `DocumentQueryTotalsPageOptions` (all three fields present).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageOptions {
    pub page: usize,
    pub page_size: usize,
    pub row_count: usize,
}

/// `exactTotalFromIncompleteDocumentPage` (DQT:26-34): a short page makes the total exactly
/// `page * size + rows`; an empty page after the first one proves nothing.
pub fn exact_total_from_incomplete_page(o: PageOptions) -> Option<u64> {
    if o.page_size == 0 || o.row_count >= o.page_size || (o.page > 0 && o.row_count == 0) {
        return None;
    }
    Some(o.page as u64 * o.page_size as u64 + o.row_count as u64)
}

/// `resolveDocumentQueryTotals` (DQT:36-52).
pub fn resolve_document_query_totals(total: u64, total_is_exact: bool, page: Option<PageOptions>) -> DocumentTotals {
    if !total_is_exact {
        if let Some(exact) = page.and_then(exact_total_from_incomplete_page) {
            return DocumentTotals { total: exact, total_is_exact: true, pagination_total: Some(exact) };
        }
    }
    DocumentTotals { total, total_is_exact, pagination_total: total_is_exact.then_some(total) }
}

/// `canGoNextDocumentPage` (DQT:54-59).
pub fn can_go_next_document_page(
    page: usize,
    page_size: usize,
    row_count: usize,
    pagination_total: Option<u64>,
) -> bool {
    match pagination_total {
        Some(total) => ((page as u64 + 1) * (page_size as u64)) < total,
        None => row_count >= page_size,
    }
}

/// `clampDocumentPage` (ETT:36-42).
pub fn clamp_document_page(page: i64, page_size: usize, pagination_total: Option<u64>) -> usize {
    let page = page.max(0) as u64;
    let Some(total) = pagination_total else { return page as usize };
    if total == 0 {
        return 0;
    }
    let size = (page_size as u64).max(1);
    let last_page = total.div_ceil(size).saturating_sub(1);
    page.min(last_page) as usize
}

/// `DocumentQueryTotalCountRequest`; `isSameDocumentQueryTotalCountRequest` (DQT:15-22) is `==`.
#[derive(Clone, PartialEq, Eq)]
pub struct CountRequestKey {
    pub connection_id: String,
    pub database: String,
    pub collection: String,
    pub filter: Option<String>,
    pub generation: u64,
}

/// Ids and lengths only: never the database or collection name, nor the filter JSON.
impl std::fmt::Debug for CountRequestKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CountRequestKey")
            .field("connection_id", &self.connection_id)
            .field("generation", &self.generation)
            .field("filter_len", &self.filter.as_ref().map(String::len))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_zero_with_rows_below_the_size_is_exact() {
        let o = PageOptions { page: 0, page_size: 500, row_count: 0 };
        assert_eq!(exact_total_from_incomplete_page(o), Some(0));
    }

    #[test]
    fn clamp_never_goes_below_zero() {
        assert_eq!(clamp_document_page(-4, 10, Some(100)), 0);
        assert_eq!(clamp_document_page(-4, 10, None), 0);
    }
}
