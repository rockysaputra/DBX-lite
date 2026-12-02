//! The pure rules of the grid footer (Task 8): the total-row suffix, the pager's enable rules,
//! the rows-per-page menu and the Export menu items. Each mirrors a Vue line:
//!
//! - `lib/dataGrid/dataGridPagination.ts:55-99` (`dataGridTotalRowCountLabelKey`,
//!   `showDataGridRerunTotalCountAction`, `resolveDataGridPaginationTotal`, `canGoNextDataGridPage`);
//! - `DataGrid.vue:2973-3060` (the computed refs that feed them) and the footer's `v-if` chain
//!   (`DG:13320-13343`);
//! - `lib/dataGrid/paginationPageSize.ts:1-17`;
//! - `DG:7531-7615` `exportMenuItems`;
//! - `DG:10014` `sqlOneLiner`.

use serde_json::Value;

use super::menus::{GridMenuAction, GridMenuEntry};
use crate::query::rules::{js_number, DEFAULT_RESULT_PAGE_SIZE, MAX_RESULT_PAGE_SIZE, MIN_RESULT_PAGE_SIZE};

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// `RESULT_PAGE_SIZE_OPTIONS`.
pub const RESULT_PAGE_SIZE_OPTIONS: [usize; 4] = [50, 100, 500, 1000];

/// What the footer's total suffix reads (`DG:2951-3067`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TotalState {
    /// `manualTotalRowCount` (the grid's own count).
    pub manual_total: Option<u64>,
    /// `manualTotalRowCountLoading`.
    pub manual_loading: bool,
    /// `props.totalRowCount` (the tab's total: exact from a short page, or the automatic count).
    pub prop_total: Option<u64>,
    /// `props.totalRowCountIsExact !== false`.
    pub prop_is_exact: bool,
    /// `props.inexactTotalRowCountMode === "estimated"` (default `"at-least"`).
    pub estimated: bool,
    /// `props.totalRowCountLoading` (the automatic count).
    pub prop_loading: bool,
    /// `result.affected_rows`.
    pub affected_rows: u64,
    /// `result.rows.length`.
    pub row_count: usize,
    /// `canCalculateTotalRowCount`: `countTotalRows` is set (a query result with `resultCountSql`).
    pub can_count: bool,
}

impl TotalState {
    /// `serverKnownTotalRowCount`.
    pub fn server_known(&self) -> Option<u64> {
        self.manual_total.or(self.prop_total)
    }

    /// `inferredBackendTotalRowCount`: `affected_rows` above the rows in memory.
    pub fn inferred(&self) -> Option<u64> {
        (self.affected_rows > self.row_count as u64).then_some(self.affected_rows)
    }

    /// `displayedTotalRowCount`.
    pub fn displayed(&self) -> Option<u64> {
        self.server_known().or_else(|| self.inferred())
    }

    /// `totalRowCountIsExact`.
    pub fn is_exact(&self) -> bool {
        self.manual_total.is_some() || self.prop_is_exact
    }

    /// `totalRowCountBusy`.
    pub fn busy(&self) -> bool {
        self.prop_loading || self.manual_loading
    }

    /// `showDataGridRerunTotalCountAction`.
    pub fn show_rerun(&self) -> bool {
        self.can_count && self.is_exact() && self.displayed().is_some()
    }

    /// `showExactTotalCountAction`.
    pub fn show_exact_action(&self) -> bool {
        self.can_count && (!self.is_exact() || self.displayed().is_none())
    }

    /// `resolveDataGridPaginationTotal` with `paginationTotalRowCount` unset: the server-known total
    /// when it is exact, capped by `paginationMaxRows` (`queryResultMaxRows`).
    pub fn pagination_total(&self, max_rows: Option<usize>) -> Option<u64> {
        let total = if self.is_exact() { self.server_known() } else { None }?;
        Some(max_rows.map_or(total, |max| total.min(max as u64)))
    }
}

/// One piece of text after the row count (`DG:13320-13343`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TotalSuffix {
    /// `grid.totalRowCountWithAction`: the recount button (a spinner while `loading`) and the count.
    WithAction { count: u64, loading: bool },
    /// `grid.totalRowCount`.
    Exact(u64),
    /// `grid.totalRowCountAtLeast`.
    AtLeast(u64),
    /// `grid.totalRowCountEstimated`.
    Estimated(u64),
    /// `grid.totalRowCountLoading` ("(counting...)").
    Counting,
    /// The underlined `grid.calculateTotalRowsInline` button.
    CountAction,
}

impl TotalSuffix {
    /// The i18n key and the `{count}` argument.
    pub fn key(self) -> &'static str {
        match self {
            TotalSuffix::WithAction { .. } => "grid.totalRowCountWithAction",
            TotalSuffix::Exact(_) => "grid.totalRowCount",
            TotalSuffix::AtLeast(_) => "grid.totalRowCountAtLeast",
            TotalSuffix::Estimated(_) => "grid.totalRowCountEstimated",
            TotalSuffix::Counting => "grid.totalRowCountLoading",
            TotalSuffix::CountAction => "grid.calculateTotalRowsInline",
        }
    }
}

/// The suffixes after the row count, in template order. Vue's chain has two independent `v-if`
/// groups (the total, then "counting" or the count button), so up to two show at once.
pub fn total_suffix(s: &TotalState) -> Vec<TotalSuffix> {
    let mut out = Vec::new();
    let rerun = s.show_rerun();
    if rerun && !(s.busy() && !s.manual_loading) {
        out.push(TotalSuffix::WithAction { count: s.displayed().unwrap_or(0), loading: s.manual_loading });
    } else if let Some(count) = s.displayed() {
        out.push(if s.is_exact() {
            TotalSuffix::Exact(count)
        } else if s.estimated {
            TotalSuffix::Estimated(count)
        } else {
            TotalSuffix::AtLeast(count)
        });
    }
    if s.busy() && !(rerun && s.manual_loading) {
        out.push(TotalSuffix::Counting);
    } else if s.show_exact_action() {
        out.push(TotalSuffix::CountAction);
    }
    out
}

/// What the pager's rules read (`DG:3014-3039`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageState {
    /// `result.has_more`.
    pub has_more: bool,
    /// `result.rows.length`.
    pub row_count: usize,
    /// `pageSize`.
    pub page_size: usize,
    /// `props.pageOffset`.
    pub page_offset: Option<usize>,
    /// `currentPage`.
    pub current_page: usize,
    /// `paginationTotalRowCount` when it is known.
    pub total: Option<u64>,
    /// `allRowsLoaded`.
    pub all_rows_loaded: bool,
    /// `!!props.countSql || !!props.countTotalRows` (no `tableMeta` for query results).
    pub can_count: bool,
}

/// `canGoNextDataGridPage` (`dataGridPagination.ts:83-99`).
pub fn can_go_next(s: &PageState) -> bool {
    if s.has_more {
        return true;
    }
    let page_size = s.page_size.max(1) as u64;
    let offset = match s.page_offset {
        Some(offset) => offset as u64,
        None => (s.current_page.max(1) as u64 - 1) * page_size,
    };
    if let Some(total) = s.total {
        return offset + page_size < total;
    }
    if s.all_rows_loaded {
        return offset + page_size < s.row_count as u64;
    }
    s.row_count as u64 >= page_size
}

/// `canJumpLastPage` (`DG:3039`).
pub fn can_jump_last(s: &PageState) -> bool {
    can_go_next(s) && (s.total.is_some() || s.all_rows_loaded || s.can_count)
}

/// `maximumPage` (`DG:3025-3029`): `None` while more pages may exist.
pub fn maximum_page(s: &PageState) -> Option<usize> {
    let size = s.page_size.max(1) as u64;
    let total = s.total.or_else(|| s.all_rows_loaded.then_some(s.row_count as u64));
    match total {
        Some(total) => Some(total.div_ceil(size).max(1) as usize),
        None if can_go_next(s) => None,
        None => Some(s.current_page),
    }
}

/// `maximumInputPage` (`DataGridPagination.vue:36-41`).
pub fn maximum_input_page(page_size: usize, max_page: Option<usize>) -> u64 {
    let size = page_size.max(1) as u64;
    let safe = MAX_SAFE_INTEGER.min(MAX_SAFE_INTEGER / size + 1);
    match max_page {
        Some(max) if max >= 1 => safe.min(max as u64),
        _ => safe,
    }
}

/// `applyPageInput` (`DataGridPagination.vue:67-76`): `Ok(page)` to jump to (the box shows it),
/// `Err(current)` when the text is not a page (the box goes back to the current page). `Ok` of the
/// current page means nothing to do.
pub fn page_input_target(text: &str, current: usize, max_input: u64) -> Result<usize, usize> {
    match js_number(&Value::String(text.to_string())) {
        Some(page) if page.fract() == 0. && page >= 1. && page <= MAX_SAFE_INTEGER as f64 => {
            Ok((page as u64).min(max_input) as usize)
        }
        _ => Err(current),
    }
}

/// `normalizeResultPageSize(value, fallback)`.
pub fn normalize_page_size(v: &Value, fallback: usize) -> usize {
    let fallback =
        if fallback >= MIN_RESULT_PAGE_SIZE { fallback.min(MAX_RESULT_PAGE_SIZE) } else { DEFAULT_RESULT_PAGE_SIZE };
    match js_number(v) {
        Some(parsed) if parsed.is_finite() => {
            let rounded = parsed.floor();
            if rounded < MIN_RESULT_PAGE_SIZE as f64 {
                fallback
            } else {
                rounded.min(MAX_RESULT_PAGE_SIZE as f64) as usize
            }
        }
        _ => fallback,
    }
}

/// `resultPageSizeMenuOptions(current)`: the presets plus the (normalised) current size, ascending.
pub fn page_size_options(current: usize) -> Vec<usize> {
    let mut sizes = RESULT_PAGE_SIZE_OPTIONS.to_vec();
    sizes.push(normalize_page_size(&Value::from(current as u64), DEFAULT_RESULT_PAGE_SIZE));
    sizes.sort_unstable();
    sizes.dedup();
    sizes
}

/// What `exportMenuItems` reads (`DG:7531-7615`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportMenuContext {
    /// `!!props.fullExportResult` (query results pass it, `CA:1930`).
    pub full_result_export: bool,
    /// `context === "results" && (exportSql || sql).trim()`.
    pub results_with_sql: bool,
    /// `allExportResults.length > 1`.
    pub all_results: bool,
    /// `isMultiRow`.
    pub multi_row: bool,
}

fn export_entry(key: &'static str, separator_before: bool) -> GridMenuEntry {
    GridMenuEntry {
        key,
        icon: None,
        action: Some(GridMenuAction::Export(key)),
        enabled: true,
        selected: false,
        separator_before,
        count: None,
        shortcut: None,
        children: Vec::new(),
        destructive: false,
        extractor: None,
    }
}

/// `exportMenuItems` (`DG:7531-7615`): labels (i18n keys) and order.
pub fn export_menu_items(ctx: &ExportMenuContext) -> Vec<GridMenuEntry> {
    let sql = ctx.results_with_sql;
    let mut items = Vec::new();
    let mut push = |key: &'static str, separator: bool, when: bool| {
        if when {
            items.push(export_entry(key, separator));
        }
    };
    if ctx.full_result_export {
        push("grid.exportCurrentPageCsv", false, true);
        push("grid.exportCurrentPageXlsx", false, true);
        push("grid.exportCurrentPageXlsxWithSql", false, sql);
        push("grid.exportCurrentPageJson", false, true);
        push("grid.exportCurrentPageMarkdown", false, true);
        push("grid.exportCurrentPageSql", false, true);
        push("grid.exportCurrentPageTxt", false, true);
        push("grid.exportCurrentResultCsv", true, true);
        push("grid.exportCurrentResultXlsx", false, true);
        push("grid.exportCurrentResultXlsxWithSql", false, sql);
        push("grid.exportCurrentResultJson", false, true);
        push("grid.exportCurrentResultMarkdown", false, true);
        push("grid.exportCurrentResultSql", false, true);
        push("grid.exportCurrentResultTxt", false, true);
    } else {
        push("grid.exportCsv", false, true);
        push("grid.exportXlsx", false, true);
        push("grid.exportXlsxWithSql", false, sql);
        push("grid.exportJson", false, true);
        push("grid.exportMarkdown", false, true);
        push("grid.exportSql", false, true);
        push("grid.exportTxt", false, true);
    }
    push("grid.exportAllResultsXlsx", true, ctx.all_results);
    push("grid.exportAllResultsXlsxWithSql", false, ctx.all_results && sql);
    let multi = ctx.multi_row;
    push("grid.exportSelectedRowsCsv", true, multi);
    push("grid.exportSelectedRowsXlsx", false, multi);
    push("grid.exportSelectedRowsXlsxWithSql", false, multi && sql);
    push("grid.exportSelectedRowsJson", false, multi);
    push("grid.exportSelectedRowsMarkdown", false, multi);
    push("grid.exportSelectedRowsSql", false, multi);
    push("grid.exportSelectedRowsTxt", false, multi);
    items
}

/// JS `\s` (`String.prototype.replace(/\s+/g, " ")`): Unicode white space plus U+FEFF.
fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// `sqlOneLiner` (`DG:10014`): runs of white space become one space, trimmed.
pub fn sql_one_liner(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut pending = false;
    for c in sql.chars() {
        if js_space(c) {
            pending = true;
        } else {
            if pending && !out.is_empty() {
                out.push(' ');
            }
            pending = false;
            out.push(c);
        }
    }
    out
}

/// `sqlServerCountUsesLocalTempTable` (`lib/query/queryResultCountSession.ts:4-12`): a SQL Server
/// count that names a local temp table (`#t`, not `##t`) must run on the tab's own session.
/// Strings and comments are skipped; `[#t]` and `"#t"` identifiers count.
pub fn sql_server_count_uses_local_temp_table(db_type: &str, sql: &str) -> bool {
    if db_type != "sqlserver" || sql.is_empty() {
        return false;
    }
    let local = |name: &str| name.starts_with('#') && !name.starts_with("##");
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '-' && next == Some('-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        } else if c == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
        } else if c == '[' || c == '"' {
            let close = if c == '[' { ']' } else { '"' };
            let mut name = String::new();
            i += 1;
            while i < chars.len() {
                if chars[i] == close {
                    if chars.get(i + 1) == Some(&close) {
                        name.push(close);
                        i += 2;
                        continue;
                    }
                    break;
                }
                name.push(chars[i]);
                i += 1;
            }
            i += 1;
            if local(&name) {
                return true;
            }
        } else if c.is_alphanumeric() || c == '_' || c == '#' || c == '@' || c == '$' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '#' | '@' | '$')) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if local(&word) {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(manual: Option<u64>, prop: Option<u64>, can_count: bool) -> TotalState {
        TotalState {
            manual_total: manual,
            prop_total: prop,
            prop_is_exact: true,
            row_count: 100,
            can_count,
            ..TotalState::default()
        }
    }

    #[test]
    fn total_label_matches_vue() {
        // No total, a count is possible: the inline count button.
        assert_eq!(total_suffix(&total(None, None, true)), [TotalSuffix::CountAction]);
        // No count possible and no total: nothing.
        assert!(total_suffix(&total(None, None, false)).is_empty());
        // An exact total without a count: "(N total)".
        assert_eq!(total_suffix(&total(None, Some(40), false)), [TotalSuffix::Exact(40)]);
        // The automatic count running: "(counting...)".
        let mut s = total(None, None, true);
        s.prop_loading = true;
        assert_eq!(total_suffix(&s), [TotalSuffix::Counting]);
        // An inexact total.
        let mut s = total(None, Some(500), true);
        s.prop_is_exact = false;
        assert_eq!(total_suffix(&s), [TotalSuffix::AtLeast(500), TotalSuffix::CountAction]);
        s.estimated = true;
        assert_eq!(total_suffix(&s)[0], TotalSuffix::Estimated(500));
        // `affected_rows` above the rows in memory is shown, not used for paging.
        let mut s = total(None, None, false);
        s.affected_rows = 900;
        assert_eq!(total_suffix(&s), [TotalSuffix::Exact(900)]);
        assert_eq!(s.pagination_total(None), None);
    }

    #[test]
    fn rerun_action_matches_vue() {
        assert_eq!(
            total_suffix(&total(Some(250), None, true)),
            [TotalSuffix::WithAction { count: 250, loading: false }]
        );
        let mut s = total(Some(250), None, true);
        s.manual_loading = true;
        assert_eq!(total_suffix(&s), [TotalSuffix::WithAction { count: 250, loading: true }]);
        // An automatic count running over a known total hides the button and says "counting".
        let mut s = total(None, Some(250), true);
        s.prop_loading = true;
        assert_eq!(total_suffix(&s), [TotalSuffix::Exact(250), TotalSuffix::Counting]);
    }

    fn page(offset: usize, rows: usize, total: Option<u64>) -> PageState {
        PageState {
            row_count: rows,
            page_size: 100,
            page_offset: Some(offset),
            current_page: offset / 100 + 1,
            total,
            ..PageState::default()
        }
    }

    #[test]
    fn can_go_next_matches_vue() {
        assert!(can_go_next(&page(0, 100, None)), "a full page may have a next one");
        assert!(!can_go_next(&page(0, 40, None)));
        assert!(can_go_next(&page(100, 100, Some(250))));
        assert!(!can_go_next(&page(200, 50, Some(250))));
        assert!(can_go_next(&PageState { has_more: true, ..page(0, 5, None) }));
        let loaded = PageState { all_rows_loaded: true, page_offset: None, ..page(0, 250, None) };
        assert!(can_go_next(&loaded));
        assert!(!can_go_next(&PageState { current_page: 3, ..loaded }));
    }

    #[test]
    fn can_jump_last_matches_vue() {
        assert!(!can_jump_last(&page(0, 100, None)), "no total, nothing to count");
        assert!(can_jump_last(&PageState { can_count: true, ..page(0, 100, None) }));
        assert!(can_jump_last(&page(0, 100, Some(250))));
        assert!(!can_jump_last(&page(200, 50, Some(250))));
        assert_eq!(maximum_page(&page(0, 100, Some(250))), Some(3));
        assert_eq!(maximum_page(&page(0, 100, None)), None);
        assert_eq!(maximum_page(&page(100, 40, None)), Some(2));
    }

    #[test]
    fn page_input_clamps() {
        assert_eq!(page_input_target("2", 1, 3), Ok(2));
        assert_eq!(page_input_target("99", 1, 3), Ok(3));
        assert_eq!(page_input_target("0", 2, 3), Err(2));
        assert_eq!(page_input_target("1.5", 2, 3), Err(2));
        assert_eq!(page_input_target("abc", 2, 3), Err(2));
        assert_eq!(page_input_target(" 3 ", 1, 9), Ok(3));
        assert_eq!(maximum_input_page(100, Some(3)), 3);
        assert_eq!(maximum_input_page(100, None), MAX_SAFE_INTEGER / 100 + 1);
    }

    #[test]
    fn page_size_options_match_vue() {
        assert_eq!(page_size_options(100), [50, 100, 500, 1000]);
        assert_eq!(page_size_options(200), [50, 100, 200, 500, 1000]);
        assert_eq!(page_size_options(0), [50, 100, 500, 1000], "0 normalises to the default 100");
        assert_eq!(page_size_options(5_000_000), [50, 100, 500, 1000, 1_000_000]);
    }

    #[test]
    fn normalize_page_size_matches_vue() {
        let s = |text: &str, fallback| normalize_page_size(&Value::from(text), fallback);
        assert_eq!(s("200", 100), 200);
        assert_eq!(s(" 250.9 ", 100), 250);
        assert_eq!(s("", 100), 100, "Number('') is 0, below the minimum");
        assert_eq!(s("abc", 50), 50);
        assert_eq!(s("-5", 50), 50);
        assert_eq!(s("5000000", 100), 1_000_000);
        assert_eq!(s("1e3", 100), 1000);
        assert_eq!(s("0x10", 100), 16);
        assert_eq!(s("7", 0), 7);
        assert_eq!(s("x", 0), 100, "a bad fallback is the default");
    }

    #[test]
    fn export_items_follow_the_context() {
        let keys = |ctx: ExportMenuContext| export_menu_items(&ctx).into_iter().map(|e| e.key).collect::<Vec<_>>();
        let results = ExportMenuContext { full_result_export: true, results_with_sql: true, ..Default::default() };
        let items = keys(results);
        assert_eq!(items.len(), 14);
        assert_eq!(items[0], "grid.exportCurrentPageCsv");
        assert_eq!(items[7], "grid.exportCurrentResultCsv");
        assert!(export_menu_items(&results)[7].separator_before);
        let all = keys(ExportMenuContext { all_results: true, multi_row: true, ..results });
        assert_eq!(all.len(), 14 + 2 + 7);
        let bare = keys(ExportMenuContext::default());
        assert_eq!(
            bare,
            [
                "grid.exportCsv",
                "grid.exportXlsx",
                "grid.exportJson",
                "grid.exportMarkdown",
                "grid.exportSql",
                "grid.exportTxt"
            ]
        );
    }

    #[test]
    fn sql_one_liner_collapses() {
        assert_eq!(sql_one_liner("  select *\n\tfrom  t\r\n where a = 1  "), "select * from t where a = 1");
        assert_eq!(sql_one_liner("\u{feff}select\u{a0}1"), "select 1");
        assert_eq!(sql_one_liner("   "), "");
    }

    #[test]
    fn local_temp_tables_keep_the_tab_session() {
        assert!(sql_server_count_uses_local_temp_table("sqlserver", "select count(*) from #t"));
        assert!(sql_server_count_uses_local_temp_table("sqlserver", "select count(*) from [#t]"));
        assert!(!sql_server_count_uses_local_temp_table("sqlserver", "select count(*) from ##t"));
        assert!(!sql_server_count_uses_local_temp_table("sqlserver", "select '#t' from t -- #x"));
        assert!(!sql_server_count_uses_local_temp_table("postgres", "select count(*) from #t"));
    }
}
