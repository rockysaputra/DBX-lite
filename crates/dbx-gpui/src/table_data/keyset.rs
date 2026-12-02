//! The page-cursor state of a table-data tab (owner decision, 2026-11-07: keyset paging).
//!
//! The grid footer only knows offsets (`DataGridEvent::Paginate { offset, limit }`, Vue's
//! `emit("paginate")`), so page numbers, the footer, Count and Refresh read exactly as in Vue.
//! [`next_request`] turns the offset the footer asks for into how the page is fetched: Next and
//! Previous seek from the key of the page on screen, everything else (page 1, a page number,
//! the last page, a new page size) uses OFFSET.

use serde_json::Value;

use super::sql::{KeysetKey, PageCursor, PageRequest};
use crate::grid::CompactResult;

/// The page on screen: where it is, how it was fetched, and its first and last keys.
#[derive(Clone, Debug, PartialEq)]
pub struct PageWindow {
    pub request: PageRequest,
    /// The key values of the first and last row (`None` without keyset, for an empty page, or
    /// when the result does not carry every key column).
    pub first: Option<Vec<Value>>,
    pub last: Option<Vec<Value>>,
}

impl PageWindow {
    pub fn offset(&self) -> usize {
        self.request.offset
    }

    pub fn limit(&self) -> usize {
        self.request.limit
    }
}

/// How the page at `offset` / `limit` is fetched, given the page on screen.
///
/// - without keyset (`keyset == false`): always [`PageCursor::Offset`];
/// - offset 0: page 1 by offset (no cursor);
/// - the same page size and `offset == current + limit`: [`PageCursor::After`] the last key;
/// - the same page size and `offset + limit == current`: [`PageCursor::Before`] the first key;
/// - the same offset and size (a refresh): the request the page was fetched with;
/// - anything else (a page number, the last page, a new size): [`PageCursor::Offset`].
pub fn next_request(current: Option<&PageWindow>, offset: usize, limit: usize, keyset: bool) -> PageRequest {
    let by_offset = PageRequest::offset(offset, limit);
    if !keyset || offset == 0 {
        return by_offset;
    }
    let Some(window) = current.filter(|window| window.limit() == limit) else { return by_offset };
    if offset == window.offset() {
        return window.request.clone();
    }
    if offset == window.offset() + limit {
        if let Some(last) = &window.last {
            return PageRequest { offset, limit, cursor: PageCursor::After(last.clone()) };
        }
    }
    if offset + limit == window.offset() {
        if let Some(first) = &window.first {
            return PageRequest { offset, limit, cursor: PageCursor::Before(first.clone()) };
        }
    }
    by_offset
}

/// The result columns that hold the key, matched by name (exact, then case-insensitive).
pub fn key_column_indexes(result: &CompactResult, key: &KeysetKey) -> Option<Vec<usize>> {
    key.columns
        .iter()
        .map(|name| {
            result
                .columns
                .iter()
                .position(|column| column == name)
                .or_else(|| result.columns.iter().position(|column| column.eq_ignore_ascii_case(name)))
        })
        .collect()
}

/// The key values of `row`.
pub fn key_values(result: &CompactResult, indexes: &[usize], row: usize) -> Option<Vec<Value>> {
    indexes.iter().map(|col| result.rows.cell(row, *col).map(|cell| cell.to_value())).collect()
}

/// The window of a page that just arrived: its request plus the first and last keys.
pub fn window_for(result: &CompactResult, key: Option<&KeysetKey>, request: PageRequest) -> PageWindow {
    let rows = result.rows.len();
    let indexes = key.filter(|_| rows > 0).and_then(|key| key_column_indexes(result, key));
    let (first, last) = match indexes {
        Some(indexes) => (key_values(result, &indexes, 0), key_values(result, &indexes, rows - 1)),
        None => (None, None),
    };
    PageWindow { request, first, last }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn window(offset: usize, first: i64, last: i64) -> PageWindow {
        PageWindow {
            request: PageRequest::offset(offset, 100),
            first: Some(vec![json!(first)]),
            last: Some(vec![json!(last)]),
        }
    }

    #[test]
    fn next_and_previous_seek_from_the_page_keys() {
        let page2 = window(100, 101, 200);
        assert_eq!(next_request(Some(&page2), 200, 100, true).cursor, PageCursor::After(vec![json!(200)]));
        assert_eq!(next_request(Some(&page2), 0, 100, true).cursor, PageCursor::Offset);
        let page3 = window(200, 201, 300);
        assert_eq!(next_request(Some(&page3), 100, 100, true).cursor, PageCursor::Before(vec![json!(201)]));
    }

    #[test]
    fn jumps_sizes_and_keyless_tables_use_offset() {
        let page2 = window(100, 101, 200);
        assert_eq!(next_request(Some(&page2), 500, 100, true), PageRequest::offset(500, 100));
        assert_eq!(next_request(Some(&page2), 200, 50, true), PageRequest::offset(200, 50));
        assert_eq!(next_request(Some(&page2), 200, 100, false), PageRequest::offset(200, 100));
        assert_eq!(next_request(None, 200, 100, true), PageRequest::offset(200, 100));
    }

    #[test]
    fn refresh_repeats_the_request_of_the_page() {
        let mut page3 = window(200, 201, 300);
        page3.request.cursor = PageCursor::After(vec![json!(200)]);
        assert_eq!(next_request(Some(&page3), 200, 100, true), page3.request);
    }

    #[test]
    fn window_reads_first_and_last_keys() {
        let result: dbx_core::db::QueryResult = serde_json::from_value(json!({
            "columns": ["ID", "name"],
            "rows": [[3, "a"], [4, "b"], [9, "c"]],
            "affected_rows": 0,
            "execution_time_ms": 0
        }))
        .expect("result");
        let result = CompactResult::from(result);
        let key = KeysetKey { columns: vec!["id".into()], infos: Vec::new() };
        let window = window_for(&result, Some(&key), PageRequest::offset(0, 3));
        assert_eq!(window.first, Some(vec![json!(3)]));
        assert_eq!(window.last, Some(vec![json!(9)]));
        let missing = KeysetKey { columns: vec!["other".into()], infos: Vec::new() };
        assert_eq!(window_for(&result, Some(&missing), PageRequest::offset(0, 3)).last, None);
    }
}
