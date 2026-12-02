//! The export plan: which command writes the file, the default file name and the save-panel
//! filter. Pure; `useDataGridExport.ts` (`UX`) is the source and `tests/edit_parity.rs` replays the
//! `exportPlan` / `exportFileName` / `exportMenu` fixtures against it.

use crate::grid::data_grid::GridContext;

/// `FORMAT_META` (`UX:46-53`) plus the formats' core names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportFormat {
    Csv,
    Xlsx,
    Json,
    Markdown,
    Sql,
    Txt,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 6] = [
        ExportFormat::Csv,
        ExportFormat::Xlsx,
        ExportFormat::Json,
        ExportFormat::Markdown,
        ExportFormat::Sql,
        ExportFormat::Txt,
    ];

    /// The default extension (`FORMAT_META[format].ext`).
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Xlsx => "xlsx",
            ExportFormat::Json => "json",
            ExportFormat::Markdown => "md",
            ExportFormat::Sql => "sql",
            ExportFormat::Txt => "txt",
        }
    }

    /// The save panel's filter name (`FORMAT_META[format].label`).
    pub fn filter_name(self) -> &'static str {
        match self {
            ExportFormat::Csv => "CSV",
            ExportFormat::Xlsx => "Excel",
            ExportFormat::Json => "JSON",
            ExportFormat::Markdown => "Markdown",
            ExportFormat::Sql => "SQL",
            ExportFormat::Txt => "Text",
        }
    }

    /// The `format` string the core requests take.
    pub fn core_name(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Xlsx => "xlsx",
            ExportFormat::Json => "json",
            ExportFormat::Markdown => "markdown",
            ExportFormat::Sql => "sql",
            ExportFormat::Txt => "txt",
        }
    }
}

/// Which rows an item exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportScope {
    /// `exportCsv` and friends: the whole table / result ("Current Result Set All Data").
    All,
    /// `exportCurrentPageCsv`: the rows on screen.
    CurrentPage,
    /// `exportSelectedRowsCsv`: the selected rows.
    SelectedRows,
    /// `exportAllResultsXlsx`: every result set of the run as one workbook.
    AllResults,
}

/// One entry of the Export menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExportItem {
    pub format: ExportFormat,
    pub scope: ExportScope,
    /// `...WithSql`: an extra `SQL` worksheet (XLSX only).
    pub with_sql: bool,
}

impl ExportItem {
    pub fn new(format: ExportFormat, scope: ExportScope, with_sql: bool) -> Self {
        Self { format, scope, with_sql }
    }

    /// The item of a menu row's i18n key (`grid.exportCsv`, `grid.exportCurrentPageXlsxWithSql`,
    /// `grid.exportCurrentResultSql`, `grid.exportSelectedRowsTxt`, `grid.exportAllResultsXlsx`).
    pub fn from_menu_key(key: &str) -> Option<Self> {
        let rest = key.strip_prefix("grid.export")?;
        let (scope, rest) = if let Some(rest) = rest.strip_prefix("CurrentPage") {
            (ExportScope::CurrentPage, rest)
        } else if let Some(rest) = rest.strip_prefix("CurrentResult") {
            (ExportScope::All, rest)
        } else if let Some(rest) = rest.strip_prefix("SelectedRows") {
            (ExportScope::SelectedRows, rest)
        } else if let Some(rest) = rest.strip_prefix("AllResults") {
            (ExportScope::AllResults, rest)
        } else {
            (ExportScope::All, rest)
        };
        let (name, with_sql) = match rest.strip_suffix("WithSql") {
            Some(name) => (name, true),
            None => (rest, false),
        };
        let format = match name {
            "Csv" => ExportFormat::Csv,
            "Xlsx" => ExportFormat::Xlsx,
            "Json" => ExportFormat::Json,
            "Markdown" => ExportFormat::Markdown,
            "Sql" => ExportFormat::Sql,
            "Txt" => ExportFormat::Txt,
            _ => return None,
        };
        if with_sql && format != ExportFormat::Xlsx {
            return None;
        }
        if scope == ExportScope::AllResults && format != ExportFormat::Xlsx {
            return None;
        }
        Some(Self { format, scope, with_sql })
    }

    /// The item of a `useDataGridExport` function name (`exportCsv`, `exportCurrentPageSql`,
    /// `exportAllResultsXlsxWithSql`); `selected` is `rowIds !== undefined`.
    pub fn from_vue_function(name: &str, selected: bool) -> Option<Self> {
        let rest = name.strip_prefix("export")?;
        let key = if let Some(rest) = rest.strip_prefix("CurrentPage") {
            format!("grid.exportCurrentPage{rest}")
        } else if let Some(rest) = rest.strip_prefix("AllResults") {
            format!("grid.exportAllResults{rest}")
        } else if selected {
            format!("grid.exportSelectedRows{rest}")
        } else {
            format!("grid.export{rest}")
        };
        Self::from_menu_key(&key)
    }

    /// The `useDataGridExport` function this item runs (the fixture's `item`).
    pub fn vue_function(&self) -> String {
        let mut name = String::from("export");
        match self.scope {
            ExportScope::CurrentPage => name.push_str("CurrentPage"),
            ExportScope::AllResults => name.push_str("AllResults"),
            ExportScope::All | ExportScope::SelectedRows => {}
        }
        name.push_str(match self.format {
            ExportFormat::Csv => "Csv",
            ExportFormat::Xlsx => "Xlsx",
            ExportFormat::Json => "Json",
            ExportFormat::Markdown => "Markdown",
            ExportFormat::Sql => "Sql",
            ExportFormat::Txt => "Txt",
        });
        if self.with_sql {
            name.push_str("WithSql");
        }
        name
    }

    /// The `value` of the item in `exportMenuItems` (`DG:7525-7630`): `csv`, `page-xlsx-with-sql`,
    /// `selected-json`, `all-results-xlsx`.
    pub fn menu_value(&self) -> String {
        let format = match self.format {
            ExportFormat::Csv => "csv",
            ExportFormat::Xlsx => "xlsx",
            ExportFormat::Json => "json",
            ExportFormat::Markdown => "markdown",
            ExportFormat::Sql => "sql",
            ExportFormat::Txt => "txt",
        };
        let prefix = match self.scope {
            ExportScope::All => "",
            ExportScope::CurrentPage => "page-",
            ExportScope::SelectedRows => "selected-",
            ExportScope::AllResults => "all-results-",
        };
        format!("{prefix}{format}{}", if self.with_sql { "-with-sql" } else { "" })
    }

    /// `exportXlsxResult` and the page / all-results variants ask for the header mode first
    /// (`showXlsxHeaderDialog`, `UX:995-1119`).
    pub fn asks_xlsx_options(&self) -> bool {
        self.format == ExportFormat::Xlsx
    }

    /// `exportSql` and `exportCurrentPageSql` ask for the insert mode (`UX:1387-1520`).
    pub fn asks_sql_mode(&self) -> bool {
        self.format == ExportFormat::Sql
    }
}

/// How the file gets written (`ExportPath` of the plan fixture).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportPath {
    /// `startTableExport` (`exportFullTableDataViaBackend`, `UX:1167`).
    TableFull,
    /// `startQueryResultExport` (`exportQueryResultViaBackend`, `UX:1268`).
    QueryResultFull,
    /// The grid's own rows through the local commands.
    LocalRows,
    /// `fullExportResult` (`UX:391`): the owner fetches every row first (a Mongo collection),
    /// then the local commands write the fetched result.
    FullResult,
}

/// What the plan reads besides the context and the item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportFacts {
    /// `tableMeta.catalog`: the backend table exporter builds two-part names, so a catalog table
    /// exports its loaded rows (`UX:1171`).
    pub catalog: bool,
    /// `!!queryResultExportRequest`: the tab can rebuild the statement (`UX:1269`).
    pub has_query_request: bool,
    /// `databaseType === "mongodb"` (`UX:1272`).
    pub mongodb: bool,
}

impl Default for ExportFacts {
    fn default() -> Self {
        Self { catalog: false, has_query_request: true, mongodb: false }
    }
}

/// [`export_path_with`] for an ordinary relational tab with a rebuildable statement.
pub fn export_path(
    context: GridContext,
    has_row_selection: bool,
    result_complete: bool,
    item: ExportItem,
) -> ExportPath {
    export_path_with(context, has_row_selection, result_complete, item, ExportFacts::default())
}

/// The command that writes `item`. `result_complete` is `hasCompleteLocalResult`: a result that
/// ran unpaged and untruncated is written from memory instead of re-running the statement.
pub fn export_path_with(
    context: GridContext,
    _has_row_selection: bool,
    result_complete: bool,
    item: ExportItem,
    facts: ExportFacts,
) -> ExportPath {
    // `rowIds !== undefined` (selected rows) and the page / all-results functions never go to the
    // backend.
    if item.scope != ExportScope::All {
        return ExportPath::LocalRows;
    }
    match context {
        GridContext::TableData if !facts.catalog => ExportPath::TableFull,
        GridContext::Results
            if facts.has_query_request
                && !facts.mongodb
                && !result_complete
                && matches!(
                    item.format,
                    ExportFormat::Csv | ExportFormat::Xlsx | ExportFormat::Txt | ExportFormat::Sql
                ) =>
        {
            ExportPath::QueryResultFull
        }
        _ => ExportPath::LocalRows,
    }
}

/// `useFullExport && rowIds === undefined && fullExportResult && !hasCompleteLocalResult`
/// (`UX:391`): checked after the backend paths, so only a plan that would write the grid's own
/// rows for the whole result becomes [`ExportPath::FullResult`].
pub fn with_full_result(
    path: ExportPath,
    item: ExportItem,
    has_full_result: bool,
    result_complete: bool,
) -> ExportPath {
    if path == ExportPath::LocalRows && item.scope == ExportScope::All && has_full_result && !result_complete {
        ExportPath::FullResult
    } else {
        path
    }
}

/// Whether the SQL INSERT dialog offers the ZIP split: only for the whole table
/// (`allowSplit: rowIds === undefined && context === "table-data"`, `UX:1413`; the page variant
/// calls the dialog without options, `UX:1496`).
pub fn allows_sql_split(context: GridContext, item: ExportItem) -> bool {
    item.format == ExportFormat::Sql && item.scope == ExportScope::All && context == GridContext::TableData
}

// ---------------------------------------------------------------- file names

fn is_js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// `sanitizeExportBaseName` (`lib/export/saveTextFile.ts`).
pub fn sanitize_export_base_name(value: &str) -> String {
    let trimmed = value.trim_matches(is_js_space);
    let without_sql = match trimmed.len().checked_sub(4).and_then(|at| trimmed.get(at..)) {
        Some(tail) if tail.eq_ignore_ascii_case(".sql") => &trimmed[..trimmed.len() - 4],
        _ => trimmed,
    };
    let replaced: String =
        without_sql
            .chars()
            .map(|c| {
                if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 32 {
                    '_'
                } else {
                    c
                }
            })
            .collect();
    // `.replace(/\s+/g, " ")`
    let mut collapsed = String::with_capacity(replaced.len());
    let mut in_space = false;
    for c in replaced.chars() {
        if is_js_space(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            in_space = false;
            collapsed.push(c);
        }
    }
    // `.replace(/[._\s-]+$/g, "")`
    let stripped = collapsed.trim_end_matches(|c: char| c == '.' || c == '_' || c == '-' || is_js_space(c));
    // `.slice(0, 120)` counts UTF-16 units.
    let mut units = 0;
    let mut out = String::new();
    for c in stripped.chars() {
        units += c.len_utf16();
        if units > 120 {
            break;
        }
        out.push(c);
    }
    out
}

/// `defaultDataGridExportFileName` (`UX:1588-1592`) with the timestamp given.
pub fn default_file_name_at(
    base_name: Option<&str>,
    fallback_base_name: &str,
    extension: &str,
    page: bool,
    all_results: bool,
    timestamp: &str,
) -> String {
    let base = Some(sanitize_export_base_name(base_name.unwrap_or(""))).filter(|name| !name.is_empty());
    let base = base
        .or_else(|| Some(sanitize_export_base_name(fallback_base_name)).filter(|name| !name.is_empty()))
        .unwrap_or_else(|| "export".to_string());
    let suffix = if all_results {
        "results"
    } else if page {
        "page"
    } else {
        ""
    };
    let parts: Vec<&str> = [base.as_str(), suffix, timestamp].into_iter().filter(|part| !part.is_empty()).collect();
    format!("{}.{extension}", parts.join("_"))
}

/// `defaultFileName(base, format)`: the base, the local timestamp and the extension.
pub fn default_file_name(base: &str, format: ExportFormat) -> String {
    default_file_name_at(
        Some(base),
        "export",
        format.extension(),
        false,
        false,
        &dbx_core::export_runtime::compact_local_timestamp(),
    )
}

/// What a tab tells the plan about names.
#[derive(Clone, Copy, Debug, Default)]
pub struct NameFacts<'a> {
    /// `tableMeta.tableName`.
    pub table_name: Option<&'a str>,
    /// `exportFileBaseName` (the tab title, the result label).
    pub base_name: Option<&'a str>,
}

/// The suggested file name of `item` written by `path` (the `exportFileName(...)` call of each
/// `useDataGridExport` function, `UX:764-1520`).
pub fn plan_file_name(item: ExportItem, path: ExportPath, names: NameFacts<'_>, timestamp: &str) -> String {
    let table = names.table_name.filter(|name| !name.is_empty());
    let extension = item.format.extension();
    // `preferFallback` ignores `exportFileBaseName`.
    let (fallback, prefer_fallback, page, all_results): (&str, bool, bool, bool) = match (path, item.scope) {
        (ExportPath::TableFull, _) => (table.unwrap_or("export"), true, false, false),
        (ExportPath::QueryResultFull, _) => ("query-result", false, false, false),
        (ExportPath::LocalRows, ExportScope::AllResults) => ("query-results", false, false, true),
        (ExportPath::LocalRows, ExportScope::CurrentPage) => ("export-page", false, true, false),
        (ExportPath::LocalRows | ExportPath::FullResult, _) => match item.format {
            // `saveTextFile(..., exportFileName(tableName || "export", ..., { preferFallback }))`.
            ExportFormat::Txt | ExportFormat::Sql => (table.unwrap_or("export"), true, false, false),
            _ => ("export", false, false, false),
        },
    };
    let base = if prefer_fallback { Some(fallback) } else { names.base_name.filter(|name| !name.is_empty()) };
    default_file_name_at(base, fallback, extension, page, all_results, timestamp)
}

/// The save panel's filter: `(name, extension)`.
pub fn file_filter(item: ExportItem, path: ExportPath, split_zip: bool) -> (&'static str, &'static str) {
    if split_zip && path == ExportPath::TableFull && item.format == ExportFormat::Sql {
        ("ZIP", "zip")
    } else {
        (item.format.filter_name(), item.format.extension())
    }
}

/// `splitSqlOutput` is `.zip`: the file name with its extension swapped.
pub fn with_extension(file_name: &str, extension: &str) -> String {
    match file_name.rsplit_once('.') {
        Some((stem, _)) => format!("{stem}.{extension}"),
        None => format!("{file_name}.{extension}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str) -> ExportItem {
        ExportItem::from_menu_key(key).unwrap_or_else(|| panic!("{key}"))
    }

    #[test]
    fn menu_keys_map_to_vue_functions() {
        let cases = [
            ("grid.exportCsv", "exportCsv"),
            ("grid.exportCurrentResultCsv", "exportCsv"),
            ("grid.exportCurrentPageCsv", "exportCurrentPageCsv"),
            ("grid.exportCurrentPageXlsxWithSql", "exportCurrentPageXlsxWithSql"),
            ("grid.exportCurrentResultXlsxWithSql", "exportXlsxWithSql"),
            ("grid.exportSelectedRowsSql", "exportSql"),
            ("grid.exportAllResultsXlsxWithSql", "exportAllResultsXlsxWithSql"),
            ("grid.exportMarkdown", "exportMarkdown"),
        ];
        for (key, function) in cases {
            assert_eq!(item(key).vue_function(), function, "{key}");
        }
        assert!(ExportItem::from_menu_key("grid.exportCsvWithSql").is_none());
        assert!(ExportItem::from_menu_key("grid.copy").is_none());
    }

    #[test]
    fn selected_rows_never_go_to_the_backend() {
        for context in [GridContext::TableData, GridContext::Results] {
            assert_eq!(export_path(context, true, false, item("grid.exportSelectedRowsCsv")), ExportPath::LocalRows);
        }
        assert_eq!(export_path(GridContext::TableData, false, false, item("grid.exportCsv")), ExportPath::TableFull);
        assert_eq!(
            export_path(GridContext::Results, false, false, item("grid.exportCsv")),
            ExportPath::QueryResultFull
        );
        // JSON and Markdown are always local (`UX:875`, `UX:921`).
        assert_eq!(export_path(GridContext::Results, false, false, item("grid.exportJson")), ExportPath::LocalRows);
        // A complete result is written from memory.
        assert_eq!(export_path(GridContext::Results, false, true, item("grid.exportCsv")), ExportPath::LocalRows);
        // A full-result source takes the whole-result items that would write the grid's own rows.
        let local = ExportPath::LocalRows;
        assert_eq!(with_full_result(local, item("grid.exportJson"), true, false), ExportPath::FullResult);
        assert_eq!(with_full_result(local, item("grid.exportJson"), false, false), local);
        assert_eq!(with_full_result(local, item("grid.exportJson"), true, true), local);
        assert_eq!(with_full_result(local, item("grid.exportCurrentPageJson"), true, false), local);
        assert_eq!(with_full_result(local, item("grid.exportSelectedRowsCsv"), true, false), local);
        assert_eq!(with_full_result(ExportPath::TableFull, item("grid.exportCsv"), true, false), ExportPath::TableFull);
    }

    #[test]
    fn zip_split_only_for_table_data() {
        let sql = item("grid.exportSql");
        assert!(allows_sql_split(GridContext::TableData, sql));
        assert!(!allows_sql_split(GridContext::Results, sql));
        assert!(!allows_sql_split(GridContext::TableData, item("grid.exportSelectedRowsSql")));
        assert!(!allows_sql_split(GridContext::TableData, item("grid.exportCurrentPageSql")));
        assert_eq!(file_filter(sql, ExportPath::TableFull, true), ("ZIP", "zip"));
        assert_eq!(file_filter(sql, ExportPath::TableFull, false), ("SQL", "sql"));
        assert_eq!(with_extension("users_261107080910.sql", "zip"), "users_261107080910.zip");
    }

    #[test]
    fn sanitize_follows_the_vue_helper() {
        assert_eq!(sanitize_export_base_name("  my table  "), "my table");
        assert_eq!(sanitize_export_base_name("a/b:c*d?"), "a_b_c_d");
        assert_eq!(sanitize_export_base_name("query.sql"), "query");
        assert_eq!(sanitize_export_base_name("QUERY.SQL"), "QUERY");
        assert_eq!(sanitize_export_base_name("tab\u{1}name"), "tab_name");
        assert_eq!(sanitize_export_base_name("..."), "");
        assert_eq!(sanitize_export_base_name(&"x".repeat(200)).len(), 120);
    }

    #[test]
    fn file_names_use_the_page_and_results_suffix() {
        let ts = "261107080910";
        assert_eq!(default_file_name_at(Some("users"), "export", "csv", false, false, ts), "users_261107080910.csv");
        assert_eq!(
            default_file_name_at(None, "export-page", "json", true, false, ts),
            "export-page_page_261107080910.json"
        );
        assert_eq!(default_file_name_at(Some("..."), "...", "md", true, true, ts), "export_results_261107080910.md");
    }

    #[test]
    fn plan_names_follow_the_export_functions() {
        let ts = "261107080910";
        let names = NameFacts { table_name: Some("users"), base_name: Some("Tab 1") };
        let name = |key: &str, path| plan_file_name(item(key), path, names, ts);
        assert_eq!(name("grid.exportCsv", ExportPath::TableFull), "users_261107080910.csv");
        assert_eq!(name("grid.exportCsv", ExportPath::LocalRows), "Tab 1_261107080910.csv");
        assert_eq!(name("grid.exportTxt", ExportPath::LocalRows), "users_261107080910.txt");
        assert_eq!(name("grid.exportCurrentPageSql", ExportPath::LocalRows), "Tab 1_page_261107080910.sql");
        assert_eq!(name("grid.exportAllResultsXlsx", ExportPath::LocalRows), "Tab 1_results_261107080910.xlsx");
        assert_eq!(name("grid.exportCsv", ExportPath::QueryResultFull), "Tab 1_261107080910.csv");
    }
}
