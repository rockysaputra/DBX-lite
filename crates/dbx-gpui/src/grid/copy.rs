//! Copy of the grid selection through dbx-core's extractor, as Tauri does (Ruling R4):
//! `composables/useDataGridExtractor.ts` ("UX") `copyWithPreference` → `copyWithExtractor` →
//! `api.extractDataGridSelection` (`dbx_core::data_grid_extractors::extract_data_grid_selection`).
//!
//! The request cells are what the webview would hold: the transport rule of dbx-core's
//! `QueryResult` serializer (`json_value_for_js`, Ruling R1) followed by `JSON.parse` (every
//! other number becomes a JS number). The Mongo branch (`UX:358-363`) is P5.

use std::cell::RefCell;
use std::time::Duration;

use dbx_core::data_grid_extractors::{
    extract_data_grid_selection, DataGridExtractColumn, DataGridExtractRequest, DataGridExtractResult,
    DataGridExtractWarningCode, DataGridExtractorId, DataGridExtractorOptions, DataGridSelectionKind,
    DATA_GRID_EXTRACTOR_CONTRACT_VERSION,
};
use dbx_core::models::connection::DatabaseType;
use gpui_kit::{App, ClipboardItem, SharedString, Task};
use serde_json::Value;

use crate::i18n::{t, t_args};
use crate::workspace::title_bar::Toast;

use super::columns::ColumnModel;
use super::compact::CompactResult;
use super::data_grid::DataGrid;
use super::edit::clipboard::{display_cell_value, InternalClipboard};
use super::edit::pending::RowRef;
use super::row_view::RowView;
use super::selection::{js_f64_text, GridSelection};

/// The extractor runs on the runtime above this many cells, inline below (Global Constraints).
pub const INLINE_EXTRACT_MAX_CELLS: usize = 10_000;
/// `toast(message, 5000)` of the extractor warnings and failures (`UX:367, 400, 438`).
const EXTRACTOR_TOAST: Duration = Duration::from_millis(5_000);
/// `useToast` default (`toast(t("grid.copied"))`, `useDataGridExport.ts:240`).
const COPIED_TOAST: Duration = Duration::from_millis(2_000);

/// `DATA_GRID_COPY_EXTRACTOR_IDS` (`dataGridCopyExtractor.ts:4`).
pub const EXTRACTOR_IDS: [&str; 19] = [
    "raw",
    "tsv",
    "tsv-with-headers",
    "csv",
    "csv-with-headers",
    "pipe-separated",
    "dsv",
    "json",
    "json-lines",
    "one-row",
    "sql-in-list",
    "sql-inserts",
    "sql-updates",
    "sql-select",
    "where-clause",
    "markdown",
    "html",
    "xml",
    "pretty",
];

/// `DataGridExtractorCategory` (`DATA_GRID_COPY_EXTRACTOR_DESCRIPTORS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Category {
    Raw,
    Delimited,
    Json,
    Sql,
    Document,
}

fn category(extractor: &str) -> Category {
    match extractor {
        "raw" => Category::Raw,
        "tsv" | "tsv-with-headers" | "csv" | "csv-with-headers" | "pipe-separated" | "dsv" | "one-row" => {
            Category::Delimited
        }
        "json" | "json-lines" => Category::Json,
        "sql-in-list" | "sql-inserts" | "sql-updates" | "sql-select" | "where-clause" => Category::Sql,
        _ => Category::Document,
    }
}

/// `resolveDataGridCopyPreference` (`dataGridCopyExtractor.ts:195-198`): `smart` is `raw` for
/// one cell and `tsv` otherwise; any other preference is its own extractor.
pub fn resolve_copy_preference(preference: &str, selected_cells: usize) -> &'static str {
    if preference == "smart" {
        return if selected_cells == 1 { "raw" } else { "tsv" };
    }
    EXTRACTOR_IDS.into_iter().find(|id| *id == preference).unwrap_or("tsv")
}

/// `extractorUnavailableForDatabase` (`dataGridCopyExtractor.ts:73-78`).
fn extractor_unavailable(extractor: &str, db_type: Option<DatabaseType>) -> bool {
    let db = db_type.and_then(|db| serde_json::to_value(db).ok()).and_then(|v| v.as_str().map(str::to_owned));
    let db = db.as_deref().unwrap_or("");
    match extractor {
        "sql-updates" => matches!(db, "neo4j" | "tdengine"),
        "where-clause" | "sql-select" => matches!(db, "neo4j" | "tdengine" | "mongodb"),
        _ => false,
    }
}

/// The selected display rows and columns as a matrix (`selectedCellMatrix`, `US:118-153`):
/// `None` without a cell selection, or for discrete cells whose rows select different columns.
pub(crate) fn cell_matrix(sel: &GridSelection, rows: usize, cols: usize) -> Option<(Vec<usize>, Vec<usize>)> {
    let build = |row_ix: Vec<usize>, col_ix: Vec<usize>| {
        let row_ix: Vec<usize> = row_ix.into_iter().filter(|row| *row < rows).collect();
        let col_ix: Vec<usize> = col_ix.into_iter().filter(|col| *col < cols).collect();
        (!row_ix.is_empty() && !col_ix.is_empty()).then_some((row_ix, col_ix))
    };
    if !sel.selected_columns().is_empty() {
        return build((0..rows).collect(), sel.selected_columns().iter().copied().collect());
    }
    let discrete = sel.discrete_cells();
    if !discrete.is_empty() {
        let mut by_row: Vec<(usize, Vec<usize>)> = Vec::new();
        for p in discrete.iter().filter(|p| p.row < rows && p.col < cols) {
            match by_row.last_mut() {
                Some((row, cols)) if *row == p.row => cols.push(p.col),
                _ => by_row.push((p.row, vec![p.col])),
            }
        }
        let first = by_row.first()?.1.clone();
        if by_row.iter().any(|(_, cols)| *cols != first) {
            return None;
        }
        return build(by_row.into_iter().map(|(row, _)| row).collect(), first);
    }
    let range = sel.range()?;
    build((range.start.row..=range.end.row).collect(), (range.start.col..=range.end.col).collect())
}

/// `hasUnsupportedDiscreteSelection` (`UX:76`).
pub(crate) fn unsupported_discrete(sel: &GridSelection, rows: usize, cols: usize) -> bool {
    sel.has_cell_selection(rows) && cell_matrix(sel, rows, cols).is_none()
}

/// The cell as the webview holds it: `json_value_for_js` (unsafe integers become strings, at
/// any depth), then every remaining number as a JS number.
pub(crate) fn transport_value(value: Value) -> Value {
    js_numbers(dbx_core::db::json_value_for_js(value))
}

/// Every number through `Number()` and back, as `JSON.parse` + `JSON.stringify` leave it.
fn js_numbers(value: Value) -> Value {
    match value {
        Value::Number(number) => {
            let text = number.to_string();
            match text.parse::<f64>() {
                Ok(float) if float.is_finite() => {
                    serde_json::from_str(&js_f64_text(float)).unwrap_or(Value::Number(number))
                }
                _ => Value::Number(number),
            }
        }
        Value::Array(values) => Value::Array(values.into_iter().map(js_numbers).collect()),
        Value::Object(entries) => Value::Object(entries.into_iter().map(|(k, v)| (k, js_numbers(v))).collect()),
        other => other,
    }
}

/// `binaryCellClipboardText` (`binaryCellDownload.ts:229-239`): a MySQL VARBINARY `0x<hex>`
/// value whose bytes are printable UTF-8 copies as that text.
fn binary_clipboard_text(value: &Value, column_type: Option<&str>, db_type: Option<DatabaseType>) -> Option<String> {
    if db_type != Some(DatabaseType::Mysql) {
        return None;
    }
    let ty = column_type.unwrap_or("").trim().to_ascii_lowercase();
    // `VARBINARY_TYPE_RE = /^varbinary(?:\b|\()/i`.
    let rest = ty.strip_prefix("varbinary")?;
    if rest.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let text = value.as_str()?.trim();
    // `HEX_VALUE_RE = /^(?:0[xX]|\\x)([0-9a-fA-F\s]*)$/`.
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).or_else(|| text.strip_prefix("\\x"))?;
    if !digits.chars().all(|c| c.is_ascii_hexdigit() || c.is_whitespace()) {
        return None;
    }
    let hex: String = digits.chars().filter(|c| !c.is_whitespace()).collect();
    if hex.len() % 2 != 0 {
        return None;
    }
    let bytes: Vec<u8> =
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0)).collect();
    // `TextDecoder("utf-8", { fatal: true })` strips a BOM, so the round trip fails.
    if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        return None;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    // `printableUtf8Text`.
    let printable = decoded.chars().all(|c| {
        let code = c as u32;
        matches!(code, 9 | 10 | 13) || !(code <= 31 || (127..=159).contains(&code))
    });
    printable.then_some(decoded)
}

/// `extractorCellValue` (`UX:87-95`) with `normalizeCellValue` (`UX:78-85`).
fn extractor_cell_value(
    value: Value,
    column_type: Option<&str>,
    normalize: bool,
    present_binary: bool,
    db_type: Option<DatabaseType>,
) -> Value {
    if present_binary {
        if let Some(text) = binary_clipboard_text(&value, column_type, db_type) {
            return Value::String(text);
        }
    }
    if normalize && column_type.is_some_and(|ty| ty.trim().eq_ignore_ascii_case("json")) {
        if let Value::String(text) = &value {
            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                return js_numbers(parsed);
            }
        }
    }
    value
}

/// `dedupeColumnIndexes`: first occurrence wins, order kept.
fn dedupe(indexes: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let mut seen = std::collections::BTreeSet::new();
    indexes.into_iter().filter(|index| seen.insert(*index)).collect()
}

/// What the SQL extractors read of the table the grid shows (`tableMeta`, `identifierQuote`,
/// `allSourceColumns` of `useDataGridExtractor`'s options). Empty for a plain result.
#[derive(Clone, Debug, Default)]
pub struct CopyTable {
    pub meta: Option<dbx_core::data_grid_sql::DataGridTableMeta>,
    pub identifier_quote: Option<String>,
    /// The source column per result column (`None`: the result name).
    pub source_columns: Option<Vec<Option<String>>>,
    /// `mongoCollectionGrid`: cells go out through `grid_external_value` (`DG:7419`).
    pub mongo: bool,
}

/// `normalizeName` (`UX:455-461`): quotes stripped, ASCII letters upper-cased.
fn normalize_name(name: &str) -> String {
    let trimmed = name.trim();
    let unquoted = match (trimmed.chars().next(), trimmed.chars().last()) {
        (Some('`'), Some('`')) | (Some('"'), Some('"')) | (Some('['), Some(']')) if trimmed.chars().count() >= 2 => {
            &trimmed[1..trimmed.len() - 1]
        }
        _ => trimmed,
    };
    unquoted.to_ascii_uppercase()
}

/// `compactTableMeta` (`UX:449-453`): only the columns the request needs.
fn compact_table_meta(
    meta: &dbx_core::data_grid_sql::DataGridTableMeta,
    required: &[String],
) -> dbx_core::data_grid_sql::DataGridTableMeta {
    let mut meta = meta.clone();
    if let Some(columns) = meta.columns.as_mut() {
        let names: std::collections::BTreeSet<String> = required.iter().map(|name| normalize_name(name)).collect();
        columns.retain(|column| names.contains(&normalize_name(&column.name)));
    }
    meta
}

/// [`build_request_view`] over a sort permutation alone (no pending rows or edits).
pub fn build_request(
    result: &CompactResult,
    sel: &GridSelection,
    columns: &ColumnModel,
    extractor: &str,
    options: &Value,
    order: Option<&[u32]>,
    db_type: Option<DatabaseType>,
) -> Option<DataGridExtractRequest> {
    build_request_view(result, sel, columns, extractor, options, &RowView::plain(order), &CopyTable::default(), db_type)
}

/// `buildRequest` (`UX:109-246`) for the query-result grid (no context cell, no table
/// metadata until P2.6): rows first, then the cell matrix. `None` when nothing is selected. The
/// cells are the shown ones (`item.data`): a pending edit replaces the loaded cell and a pending
/// new row has its own values (`DG:4430`), read through `view` without copying the result.
pub fn build_request_view(
    result: &CompactResult,
    sel: &GridSelection,
    columns: &ColumnModel,
    extractor: &str,
    options: &Value,
    view: &RowView,
    table: &CopyTable,
    db_type: Option<DatabaseType>,
) -> Option<DataGridExtractRequest> {
    let extractor_id: DataGridExtractorId = serde_json::from_value(Value::String(extractor.to_owned())).ok()?;
    let visible = columns.visible();
    let full_count = result.columns.len();
    // The rows shown: the composed sort + search view when there is one (`displayItems`, `DG:4310-4322`).
    let total = result.rows.len();
    let rows = view.len(total);

    let (display_rows, mut selected, selection_kind) = if sel.has_row_selection() {
        let display_rows: Vec<usize> = sel.selected_rows().iter().copied().filter(|row| *row < rows).collect();
        let selected: Vec<usize> =
            dedupe(visible.iter().copied()).into_iter().filter(|src| *src < full_count).collect();
        (display_rows, selected, DataGridSelectionKind::Rows)
    } else {
        let (matrix_rows, matrix_cols) = cell_matrix(sel, rows, visible.len())?;
        let selected: Vec<usize> = dedupe(matrix_cols.iter().map(|col| visible.get(*col).copied().unwrap_or(*col)))
            .into_iter()
            .filter(|src| *src < full_count)
            .collect();
        let kind = if sel.selected_columns().is_empty() {
            DataGridSelectionKind::Cells
        } else {
            DataGridSelectionKind::Columns
        };
        (matrix_rows, selected, kind)
    };
    if display_rows.is_empty() || selected.is_empty() {
        return None;
    }
    // `sql-select` over rows needs the primary keys (table metadata, P2.6); without them every
    // column is the identity (`UX:189-195`).
    if extractor == "sql-select" && selection_kind == DataGridSelectionKind::Rows {
        selected = (0..full_count).collect();
    }
    let required = selected.clone();
    let cat = category(extractor);
    let normalize = matches!(cat, Category::Json | Category::Sql);
    let present_binary = cat != Category::Sql;
    // `columnTypesBySource`: the types of the visible columns only.
    let column_types: Vec<Option<&str>> = required
        .iter()
        .map(|src| visible.contains(src).then(|| result.column_types.get(*src).map(String::as_str)).flatten())
        .collect();
    let extract_columns: Vec<DataGridExtractColumn> = required
        .iter()
        .enumerate()
        .map(|(compact, src)| DataGridExtractColumn {
            display_name: result.columns[*src].clone(),
            // The source column, else the display name (`UX:205-210`).
            source_name: Some(
                table
                    .source_columns
                    .as_ref()
                    .and_then(|sources| sources.get(*src).cloned().flatten())
                    .unwrap_or_else(|| result.columns[*src].clone()),
            ),
            source_index: compact,
        })
        .collect();
    // `compactTableMeta(tableMeta, columns.map(sourceName ?? displayName))` for the SQL extractors.
    let table_meta = (cat == Category::Sql).then(|| {
        let names: Vec<String> = extract_columns
            .iter()
            .map(|column| column.source_name.clone().unwrap_or_else(|| column.display_name.clone()))
            .collect();
        table.meta.as_ref().map(|meta| compact_table_meta(meta, &names))
    });
    // Each row's cells are decoded once (`CompactRows::cell` rescans from the row start).
    let mut decoded = Vec::new();
    let request_rows = display_rows
        .iter()
        .filter_map(|display| {
            let row = view.row_ref(*display, total)?;
            decoded.clear();
            if let RowRef::Source(index) = row {
                decoded.extend(result.rows.row(index as usize));
            }
            Some(
                required
                    .iter()
                    .zip(&column_types)
                    .map(|(src, ty)| {
                        let value = match view.pending_value(row, *src) {
                            Some(pending) => transport_value(pending.clone()),
                            None => {
                                decoded.get(*src).copied().map_or(Value::Null, |cell: super::compact::CellRef<'_>| {
                                    transport_value(cell.to_value())
                                })
                            }
                        };
                        let value =
                            if table.mongo { crate::document::values::grid_external_value(&value) } else { value };
                        extractor_cell_value(value, *ty, normalize, present_binary, db_type)
                    })
                    .collect(),
            )
        })
        .collect();
    Some(DataGridExtractRequest {
        version: DATA_GRID_EXTRACTOR_CONTRACT_VERSION,
        extractor: extractor_id,
        database_type: if cat == Category::Sql { db_type } else { None },
        identifier_quote: if cat == Category::Sql { table.identifier_quote.clone() } else { None },
        table_meta: table_meta.flatten(),
        columns: extract_columns,
        selected_column_indexes: (0..required.len()).collect(),
        rows: request_rows,
        selection_kind,
        options: serde_json::from_value::<DataGridExtractorOptions>(options.clone()).unwrap_or_default(),
    })
}

/// `canCopyWithExtractor` (`UX:299-350`) without a context cell or table metadata: the SQL
/// UPDATE and SELECT extractors need primary keys / a table name (P2.6).
pub fn can_copy(
    result: &CompactResult,
    sel: &GridSelection,
    columns: &ColumnModel,
    extractor: &str,
    options: &Value,
    db_type: Option<DatabaseType>,
) -> bool {
    can_copy_with(result, sel, columns, extractor, options, None, db_type)
}

/// [`can_copy`] over the grid's composed row view (`order`: display row -> result row).
pub fn can_copy_with(
    result: &CompactResult,
    sel: &GridSelection,
    columns: &ColumnModel,
    extractor: &str,
    options: &Value,
    order: Option<&[u32]>,
    db_type: Option<DatabaseType>,
) -> bool {
    can_copy_view(result, sel, columns, extractor, options, &RowView::plain(order), db_type)
}

/// [`can_copy`] over the rows the grid shows (`view`).
pub fn can_copy_view(
    result: &CompactResult,
    sel: &GridSelection,
    columns: &ColumnModel,
    extractor: &str,
    _options: &Value,
    view: &RowView,
    db_type: Option<DatabaseType>,
) -> bool {
    let (rows, cols) = (view.len(result.rows.len()), columns.visible().len());
    if unsupported_discrete(sel, rows, cols) {
        return false;
    }
    if !sel.has_row_selection() && !sel.has_cell_selection(rows) {
        return false;
    }
    if extractor_unavailable(extractor, db_type) {
        return false;
    }
    // The request is never built here: its shape decides (`canCopyWithExtractor` checks
    // `selectionData() !== null` for the delimited formats, `UX:347`).
    if serde_json::from_value::<DataGridExtractorId>(Value::String(extractor.to_owned())).is_err() {
        return false;
    }
    let shape = selection_shape_view(result, sel, columns, view);
    match extractor {
        // `canCopySqlInsert`: rows and an insertable column (no omitted columns without metadata).
        // A shape always has both.
        "sql-inserts" => shape.is_some(),
        "sql-updates" | "sql-select" => false,
        "raw" => shape.is_some_and(|shape| shape.cells() == 1),
        _ => shape.is_some(),
    }
}

/// How many rows and result columns a request would hold, without building it (the counts of
/// [`build_request`]'s rows and `selected_column_indexes` for every extractor but an `sql-select`
/// over rows, which takes every column).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SelectionShape {
    pub rows: usize,
    pub columns: usize,
}

impl SelectionShape {
    pub(crate) fn cells(self) -> usize {
        self.rows * self.columns
    }
}

/// [`SelectionShape`] of the selection; `None` when [`build_request`] would return `None`.
#[cfg(test)]
pub(crate) fn selection_shape(
    result: &CompactResult,
    sel: &GridSelection,
    columns: &ColumnModel,
    order: Option<&[u32]>,
) -> Option<SelectionShape> {
    selection_shape_view(result, sel, columns, &RowView::plain(order))
}

/// [`selection_shape`] over the rows the grid shows.
pub(crate) fn selection_shape_view(
    result: &CompactResult,
    sel: &GridSelection,
    columns: &ColumnModel,
    view: &RowView,
) -> Option<SelectionShape> {
    let visible = columns.visible();
    let full_count = result.columns.len();
    let rows = view.len(result.rows.len());
    let (row_count, col_count) = if sel.has_row_selection() {
        let row_count = sel.selected_rows().iter().filter(|row| **row < rows).count();
        (row_count, dedupe(visible.iter().copied()).into_iter().filter(|src| *src < full_count).count())
    } else {
        let (matrix_rows, matrix_cols) = cell_matrix(sel, rows, visible.len())?;
        let cols = dedupe(matrix_cols.iter().map(|col| visible.get(*col).copied().unwrap_or(*col)))
            .into_iter()
            .filter(|src| *src < full_count)
            .count();
        (matrix_rows.len(), cols)
    };
    (row_count > 0 && col_count > 0).then_some(SelectionShape { rows: row_count, columns: col_count })
}

/// What a copy did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyOutcome {
    /// The text went to the clipboard.
    Copied { extractor: &'static str, text: String },
    /// Nothing to copy (or the extractor does not apply), as Vue's `false` return.
    NotCopied,
    /// A discrete selection the extractor cannot take (`grid.copyExtractorUnsupportedSelection`).
    Unsupported,
}

fn run_extract(request: DataGridExtractRequest) -> Result<DataGridExtractResult, String> {
    extract_data_grid_selection(request).map_err(|error| error.message)
}

thread_local! {
    /// `internalClipboardCopy` (`dataGridClipboard.ts:13`): the grid matrix of the last copy the grid made, so a
    /// paste of that very text keeps NULLs and embedded tabs. Any other clipboard write drops it.
    static REMEMBERED: RefCell<Option<InternalClipboard>> = const { RefCell::new(None) };
}

/// `rememberDataGridClipboardCopy`.
pub fn remember_copy(copy: InternalClipboard) {
    REMEMBERED.with(|slot| *slot.borrow_mut() = Some(copy));
}

/// `clearDataGridClipboardCopy`: another write replaced the clipboard.
pub fn forget_copy() {
    REMEMBERED.with(|slot| *slot.borrow_mut() = None);
}

/// Runs `f` with the remembered copy (`parseDataGridClipboard` compares its text).
pub fn with_remembered<R>(f: impl FnOnce(Option<&InternalClipboard>) -> R) -> R {
    REMEMBERED.with(|slot| f(slot.borrow().as_ref()))
}

/// Writes the text and shows the Vue toasts (`copyText` + `showWarnings`).
fn finish_copy(extractor: &'static str, result: DataGridExtractResult, cx: &mut App) -> CopyOutcome {
    // `extractorAllowsEmptyOutput`: only the raw and delimited categories.
    if result.text.is_empty() && !matches!(category(extractor), Category::Raw | Category::Delimited) {
        return CopyOutcome::NotCopied;
    }
    forget_copy();
    cx.write_to_clipboard(ClipboardItem::new_string(result.text.clone()));
    Toast::show(t(cx, "grid.copied"), COPIED_TOAST, cx);
    for warning in &result.warnings {
        let message: SharedString = match warning.code {
            DataGridExtractWarningCode::OmittedColumns => {
                let joined = result.omitted_columns.join(", ");
                let columns = if joined.is_empty() { "-".to_owned() } else { joined };
                t_args(cx, "grid.copyExtractorWarningOmittedColumns", &[("columns", &columns)])
            }
            DataGridExtractWarningCode::DuplicateJsonColumnNames => {
                t(cx, "grid.copyExtractorWarningDuplicateJsonColumns")
            }
        };
        Toast::show(message, EXTRACTOR_TOAST, cx);
    }
    CopyOutcome::Copied { extractor, text: result.text }
}

fn copy_failed(message: &str, cx: &mut App) {
    Toast::show(t_args(cx, "grid.copyFailed", &[("message", message)]), EXTRACTOR_TOAST, cx);
}

/// Which format a copy takes: the saved preference (`copyWithPreference`) or one chosen
/// extractor (`copyWithExtractor`, a one-off that is not saved as the default).
#[derive(Clone, Debug)]
enum Pick {
    Preference(String),
    Extractor(&'static str),
}

/// `copyWithPreference(selectedCopyPreference)` (`UX:418-425` → `UX:365-403`): `Mod+C`.
pub fn copy_selection(grid: &DataGrid, cx: &mut App) -> Task<Result<CopyOutcome, String>> {
    let settings = grid.settings();
    let (preference, options) = (settings.copy_preference.clone(), settings.extractor_options.clone());
    start_copy(grid, Pick::Preference(preference), options, cx)
}

/// The Copy submenu's one-off format (`copyWithExtractor(extractor, options)`).
pub fn copy_with_extractor(
    grid: &DataGrid,
    extractor: &'static str,
    exclude_primary_keys: Option<bool>,
    cx: &mut App,
) -> Task<Result<CopyOutcome, String>> {
    let mut options = grid.settings().extractor_options.clone();
    // `sqlInsertExtractorOptions`: the same options with the primary-key switch replaced.
    if let (Some(exclude), Some(sql)) = (exclude_primary_keys, options.get_mut("sql").and_then(Value::as_object_mut)) {
        sql.insert("excludePrimaryKeysFromInsert".to_owned(), Value::Bool(exclude));
    }
    start_copy(grid, Pick::Extractor(extractor), options, cx)
}

/// `canCopyWithExtractor` for every extractor id, in the Copy submenu's order, plus whether
/// the default format can copy (`defaultCopyPreferenceContextItem`'s `disabled`).
pub fn copy_availability(grid: &DataGrid) -> (Vec<&'static str>, bool) {
    let result = grid.result();
    let (columns, sel, view, db_type) = (grid.columns(), grid.selection(), grid.row_view(), grid.db_type());
    let options = &grid.settings().extractor_options;
    let can = |id: &str| can_copy_view(result, &sel, columns, id, options, &view, db_type);
    let enabled: Vec<&'static str> = EXTRACTOR_IDS.into_iter().filter(|id| can(id)).collect();
    let preference = grid.settings().copy_preference.as_str();
    let default_enabled = if preference == "smart" { can("raw") || can("tsv") } else { can(preference) };
    (enabled, default_enabled)
}

fn start_copy(grid: &DataGrid, pick: Pick, options: Value, cx: &mut App) -> Task<Result<CopyOutcome, String>> {
    let result = grid.result().clone();
    let columns = grid.columns().clone();
    let db_type = grid.db_type();
    let view = grid.row_view();
    let table = grid.copy_table();
    let sel = grid.selection().clone();
    let (rows, cols) = (view.len(result.rows.len()), columns.visible().len());

    if unsupported_discrete(&sel, rows, cols) {
        Toast::show(t(cx, "grid.copyExtractorUnsupportedSelection"), EXTRACTOR_TOAST, cx);
        return Task::ready(Ok(CopyOutcome::Unsupported));
    }
    // `resolveCopyPreference` (`UX:352-356`): the raw request's size decides one cell or several.
    // Only its shape is needed; no request is built on this thread for it.
    let Some(shape) = selection_shape_view(&result, &sel, &columns, &view) else {
        return Task::ready(Ok(CopyOutcome::NotCopied));
    };
    let extractor = match &pick {
        Pick::Preference(preference) => resolve_copy_preference(preference, shape.cells()),
        Pick::Extractor(extractor) => *extractor,
    };
    if !can_copy_view(&result, &sel, &columns, extractor, &options, &view, db_type) {
        return Task::ready(Ok(CopyOutcome::NotCopied));
    }
    // `sql-select` over rows takes every column (`build_request`); the count follows the request.
    let cells = if extractor == "sql-select" && sel.has_row_selection() {
        shape.rows * result.columns.len()
    } else {
        shape.cells()
    };
    // Small selections are built and extracted inline, as Vue does (`copyWithExtractor`, `UX:376`).
    if cells <= INLINE_EXTRACT_MAX_CELLS {
        let Some(request) = build_request_view(&result, &sel, &columns, extractor, &options, &view, &table, db_type)
        else {
            return Task::ready(Ok(CopyOutcome::NotCopied));
        };
        return Task::ready(match run_extract(request) {
            Ok(extracted) => Ok(finish_copy(extractor, extracted, cx)),
            Err(message) => {
                copy_failed(&message, cx);
                Err(message)
            }
        });
    }
    // Larger ones build the request and extract on the runtime's blocking pool: both are CPU-bound
    // and must not hold the UI thread or a tokio worker the queries share.
    let work = move || -> Result<Option<DataGridExtractResult>, String> {
        match build_request_view(&result, &sel, &columns, extractor, &options, &view, &table, db_type) {
            Some(request) => run_extract(request).map(Some),
            None => Ok(None),
        }
    };
    let handle = crate::services::runtime().map(|rt| {
        rt.spawn(async move {
            tokio::task::spawn_blocking(work)
                .await
                .unwrap_or_else(|error| Err(format!("extractor task failed: {error}")))
        })
    });
    cx.spawn(async move |cx| {
        let extracted = match handle {
            Ok(handle) => handle.await.unwrap_or_else(|error| Err(format!("extractor task failed: {error}"))),
            Err(error) => Err(error),
        };
        cx.update(|cx| match extracted {
            Ok(Some(extracted)) => Ok(finish_copy(extractor, extracted, cx)),
            Ok(None) => Ok(CopyOutcome::NotCopied),
            Err(message) => {
                copy_failed(&message, cx);
                Err(message)
            }
        })
    })
}

/// Runs `work` inline for a small copy and on the runtime's blocking pool otherwise, then hands
/// its answer to `finish` on the foreground thread.
fn offload<T: Send + 'static>(
    cells: usize,
    work: impl FnOnce() -> T + Send + 'static,
    cx: &mut App,
    finish: impl FnOnce(T, &mut App) + 'static,
) {
    if cells <= INLINE_EXTRACT_MAX_CELLS {
        let answer = work();
        finish(answer, cx);
        return;
    }
    let handle = crate::services::runtime().map(|rt| {
        rt.spawn(async move {
            tokio::task::spawn_blocking(work).await.map_err(|error| format!("copy task failed: {error}"))
        })
    });
    cx.spawn(async move |cx| {
        let answer = match handle {
            Ok(handle) => handle.await.unwrap_or_else(|error| Err(format!("copy task failed: {error}"))),
            Err(error) => Err(error),
        };
        cx.update(|cx| match answer {
            Ok(answer) => finish(answer, cx),
            Err(message) => copy_failed(&message, cx),
        });
    })
    .detach();
}

/// The text a cell copies as: a MySQL VARBINARY's printable text, else the display text, NULL as
/// empty (`clipboardCellValue(binaryClipboardCellValue(value))`, `UX`/`useDataGridExport.ts:597`).
fn clipboard_cell_text(value: &Value, column_type: Option<&str>, db_type: Option<DatabaseType>, mongo: bool) -> String {
    // `cellClipboardText` (`DG:7418`).
    if mongo {
        if let Some(text) = crate::document::values::grid_editor_text(value) {
            return text;
        }
    }
    if let Some(text) = binary_clipboard_text(value, column_type, db_type) {
        return text;
    }
    match value {
        Value::Null => String::new(),
        other => display_cell_value(&transport_value(other.clone())),
    }
}

/// `copyCell` (`useDataGridExport.ts:591-602`): the cell the menu opened on, as it shows (an edited value
/// copies as edited); the grid remembers the one-cell matrix for a paste back.
pub fn copy_cell(grid: &DataGrid, cx: &mut App) {
    let Some(cell) = grid.context_cell() else { return };
    let Some(actual) = grid.columns().visible().get(cell.col).copied() else { return };
    let Some(row) = grid.row_ref_at(cell.row) else { return };
    let value = grid.current_value(row, actual);
    let column_type = grid.result().column_types.get(actual).map(String::as_str);
    let text = clipboard_cell_text(&value, column_type, grid.db_type(), grid.mongo_collection_grid());
    forget_copy();
    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    remember_copy(InternalClipboard::new(text, &[vec![value]], None));
    Toast::show(t(cx, "grid.copied"), COPIED_TOAST, cx);
}

/// `rowToJsonObject` for the shown columns of the rows `rows`, `copyRowsAsJson`'s text (one
/// row an object, several an array, two-space indent).
fn rows_json(
    result: &CompactResult,
    columns: &ColumnModel,
    view: &RowView,
    rows: &[RowRef],
    db_type: Option<DatabaseType>,
    mongo: bool,
) -> String {
    let mut objects = Vec::with_capacity(rows.len());
    let mut decoded: Vec<super::compact::CellRef<'_>> = Vec::new();
    for row in rows {
        decoded.clear();
        if let RowRef::Source(index) = row {
            decoded.extend(result.rows.row(*index as usize));
        }
        let mut object = serde_json::Map::new();
        for actual in columns.visible().iter().copied() {
            let Some(name) = result.columns.get(actual) else { continue };
            let column_type = result.column_types.get(actual).map(String::as_str);
            let raw = match view.pending_value(*row, actual) {
                Some(pending) => pending.clone(),
                None => decoded.get(actual).copied().map_or(Value::Null, super::compact::CellRef::to_value),
            };
            let raw = if mongo { crate::document::values::grid_external_value(&raw) } else { raw };
            let mut value = match binary_clipboard_text(&raw, column_type, db_type) {
                Some(text) => Value::String(text),
                None => transport_value(raw),
            };
            // A JSON column's text is parsed (`JSON.parse`); malformed text stays text.
            if let (Value::String(text), true) =
                (&value, column_type.is_some_and(|ty| ty.trim().eq_ignore_ascii_case("json")))
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                    value = js_numbers(parsed);
                }
            }
            object.insert(name.clone(), value);
        }
        objects.push(Value::Object(object));
    }
    let value = if objects.len() == 1 { objects.remove(0) } else { Value::Array(objects) };
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// `copyRow`: the targeted rows (`targetedRows`) as JSON (`copyRowsAsJson`).
pub fn copy_rows_json(grid: &DataGrid, cx: &mut App) {
    let rows = grid.targeted_rows();
    if rows.is_empty() {
        return;
    }
    let (result, columns, view, db_type) =
        (grid.result().clone(), grid.columns().clone(), grid.row_view(), grid.db_type());
    let mongo = grid.mongo_collection_grid();
    let cells = rows.len() * columns.visible().len();
    offload(
        cells,
        move || rows_json(&result, &columns, &view, &rows, db_type, mongo),
        cx,
        |text, cx| {
            // `copyText(text)` without a grid matrix clears the remembered copy.
            forget_copy();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            Toast::show(t(cx, "grid.copied"), COPIED_TOAST, cx);
        },
    );
}

/// `formatTsv` of the shown columns and rows (the cells quoted when they hold a tab, a line
/// break or a quote), plus the matrix the grid remembers for a paste back (`copyAll`).
fn all_rows_tsv(
    result: &CompactResult,
    columns: &ColumnModel,
    view: &RowView,
    db_type: Option<DatabaseType>,
    mongo: bool,
    remember: bool,
) -> (String, Option<InternalClipboard>) {
    fn escape(text: &str) -> String {
        if text.contains(['\t', '\n', '\r', '"']) {
            format!("\"{}\"", text.replace('"', "\"\""))
        } else {
            text.to_owned()
        }
    }
    let visible = columns.visible();
    let total = result.rows.len();
    let names: Vec<&str> = visible.iter().filter_map(|col| result.columns.get(*col)).map(String::as_str).collect();
    let mut text = names.iter().map(|name| escape(name)).collect::<Vec<_>>().join("\t");
    let mut matrix: Vec<Vec<Option<String>>> =
        remember.then(|| vec![names.iter().map(|name| Some((*name).to_owned())).collect()]).unwrap_or_default();
    let mut decoded: Vec<super::compact::CellRef<'_>> = Vec::new();
    for display in 0..view.len(total) {
        let Some(row) = view.row_ref(display, total) else { continue };
        decoded.clear();
        if let RowRef::Source(index) = row {
            decoded.extend(result.rows.row(index as usize));
        }
        let mut line = Vec::with_capacity(visible.len());
        let mut remembered = Vec::new();
        for actual in visible.iter().copied() {
            let column_type = result.column_types.get(actual).map(String::as_str);
            let raw = match view.pending_value(row, actual) {
                Some(pending) => pending.clone(),
                None => decoded.get(actual).copied().map_or(Value::Null, super::compact::CellRef::to_value),
            };
            line.push(escape(&clipboard_cell_text(&raw, column_type, db_type, mongo)));
            if remember {
                remembered.push((!raw.is_null()).then(|| display_cell_value(&transport_value(raw))));
            }
        }
        text.push('\n');
        text.push_str(&line.join("\t"));
        if remember {
            matrix.push(remembered);
        }
    }
    let internal = remember.then(|| InternalClipboard { text: text.clone(), rows: matrix });
    (text, internal)
}

/// The most cells a Copy All keeps as a grid matrix for the paste back (the text itself always copies).
const REMEMBER_MAX_CELLS: usize = 200_000;

/// `copyAll` (`useDataGridExport.ts:746-751`): every shown row as TSV with the header.
pub fn copy_all(grid: &DataGrid, cx: &mut App) {
    let (result, columns, view, db_type) =
        (grid.result().clone(), grid.columns().clone(), grid.row_view(), grid.db_type());
    let mongo = grid.mongo_collection_grid();
    let cells = view.len(result.rows.len()) * columns.visible().len();
    let remember = cells <= REMEMBER_MAX_CELLS;
    offload(
        cells,
        move || all_rows_tsv(&result, &columns, &view, db_type, mongo, remember),
        cx,
        |(text, internal), cx| {
            forget_copy();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            if let Some(internal) = internal {
                remember_copy(internal);
            }
            Toast::show(t(cx, "grid.copied"), COPIED_TOAST, cx);
        },
    );
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::selection::CellPos;

    use super::*;
    use crate::grid::selection::Mods;

    fn compact(columns: &[&str], types: &[&str], rows: &str) -> CompactResult {
        let rows: Value = serde_json::from_str(rows).expect("rows");
        let value = json!({ "columns": columns, "column_types": types, "rows": rows, "affected_rows": 0, "execution_time_ms": 1 });
        let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
        CompactResult::from(result)
    }

    fn defaults() -> Value {
        serde_json::to_value(DataGridExtractorOptions::default()).expect("options")
    }

    /// R12: a Mongo grid hands out the real null for its sentinel; a SQL grid is untouched.
    #[test]
    fn mongo_copy_table_restores_the_null_sentinel() {
        use crate::document::values::GRID_NULL;
        let rows = serde_json::to_string(&json!([[1, GRID_NULL, ""]])).unwrap();
        let result = compact(&["_id", "a", "b"], &["", "", ""], &rows);
        let columns = ColumnModel::new(3);
        let mut sel = GridSelection::new();
        sel.click_cell(CellPos::new(0, 0), Mods::NONE);
        sel.click_cell(CellPos::new(0, 2), Mods::SHIFT);
        let build = |mongo: bool| {
            let table = CopyTable { mongo, ..CopyTable::default() };
            build_request_view(&result, &sel, &columns, "json", &defaults(), &RowView::default(), &table, None)
                .expect("request")
                .rows
        };
        assert_eq!(build(true), vec![vec![json!(1), Value::Null, json!("")]]);
        assert_eq!(build(false), vec![vec![json!(1), json!(GRID_NULL), json!("")]]);
    }

    #[test]
    fn copy_preference_matches_vue() {
        assert_eq!(resolve_copy_preference("smart", 1), "raw");
        assert_eq!(resolve_copy_preference("smart", 6), "tsv");
        assert_eq!(resolve_copy_preference("smart", 0), "tsv");
        assert_eq!(resolve_copy_preference("csv", 1), "csv");
        assert_eq!(resolve_copy_preference("json-lines", 3), "json-lines");
    }

    #[test]
    fn copy_big_integer_matches_tauri_json() {
        let result = compact(&["id"], &["bigint"], "[[9007199254740993], [1.50]]");
        let columns = ColumnModel::new(1);
        let mut sel = GridSelection::new();
        sel.click_cell(CellPos::new(0, 0), Mods::NONE);
        sel.click_cell(CellPos::new(1, 0), Mods::SHIFT);
        let request = build_request(&result, &sel, &columns, "json", &defaults(), None, None).expect("request");
        assert_eq!(request.rows, vec![vec![json!("9007199254740993")], vec![json!(1.5)]]);
        let text = run_extract(request).expect("extract").text;
        assert!(text.contains("\"9007199254740993\""), "{text}");
        assert!(text.contains("1.5") && !text.contains("1.50"), "{text}");
    }

    #[test]
    fn rows_selection_copies_every_visible_column() {
        let result =
            compact(&["a", "b", "c"], &["integer", "text", "text"], r#"[[1, "x", "y"], [2, "z", "w"], [3, "q", "r"]]"#);
        let mut columns = ColumnModel::new(3);
        columns.set_hidden(1, true);
        let mut sel = GridSelection::new();
        sel.click_row(0, Mods::NONE);
        sel.end_drag();
        sel.click_row(2, Mods::CMD);
        sel.end_drag();
        let request = build_request(&result, &sel, &columns, "tsv", &defaults(), None, None).expect("request");
        assert_eq!(request.selection_kind, DataGridSelectionKind::Rows);
        assert_eq!(request.columns.iter().map(|c| c.display_name.as_str()).collect::<Vec<_>>(), vec!["a", "c"]);
        assert_eq!(request.rows, vec![vec![json!(1), json!("y")], vec![json!(3), json!("r")]]);
        assert_eq!(run_extract(request).expect("extract").text, "1\ty\n3\tr");
    }

    /// A2: the copy decides the extractor, `canCopy` and the inline/runtime switch from the
    /// selection's shape; it must agree with the request [`build_request`] would make.
    #[test]
    fn selection_shape_matches_the_request() {
        let result =
            compact(&["a", "b", "c"], &["integer", "text", "text"], r#"[[1, "x", "y"], [2, "z", "w"], [3, "q", "r"]]"#);
        let mut columns = ColumnModel::new(3);
        columns.set_hidden(1, true);
        let check = |sel: &GridSelection, order: Option<&[u32]>| {
            let shape = selection_shape(&result, sel, &columns, order);
            let request = build_request(&result, sel, &columns, "tsv", &defaults(), order, None);
            assert_eq!(
                shape.map(|shape| (shape.rows, shape.columns)),
                request.map(|request| (request.rows.len(), request.selected_column_indexes.len()))
            );
        };
        let mut sel = GridSelection::new();
        check(&sel, None);
        sel.click_cell(CellPos::new(0, 0), Mods::NONE);
        sel.end_drag();
        check(&sel, None);
        sel.click_cell(CellPos::new(2, 1), Mods::SHIFT);
        check(&sel, None);
        check(&sel, Some(&[2, 0][..]));
        sel.select_all(3, 2);
        check(&sel, None);
        sel.click_row(1, Mods::NONE);
        sel.end_drag();
        check(&sel, None);
        sel.click_column(1, Mods::NONE, 3);
        check(&sel, None);
        assert!(can_copy(&result, &sel, &columns, "tsv", &defaults(), None));
        assert!(!can_copy(&result, &sel, &columns, "raw", &defaults(), None), "raw needs exactly one cell");
        assert!(!can_copy(&result, &sel, &columns, "no-such-extractor", &defaults(), None));
    }

    #[test]
    fn inconsistent_discrete_cells_are_unsupported() {
        let result = compact(&["a", "b"], &[], "[[1, 2], [3, 4]]");
        let columns = ColumnModel::new(2);
        let mut sel = GridSelection::new();
        sel.click_cell(CellPos::new(0, 0), Mods::NONE);
        sel.end_drag();
        sel.click_cell(CellPos::new(1, 1), Mods::CMD);
        assert!(unsupported_discrete(&sel, 2, 2));
        assert!(!can_copy(&result, &sel, &columns, "tsv", &defaults(), None));
        sel.click_cell(CellPos::new(1, 0), Mods::CMD);
        sel.click_cell(CellPos::new(1, 1), Mods::CMD);
        assert!(!unsupported_discrete(&sel, 2, 2), "both rows select column 0");
    }

    #[test]
    fn mysql_varbinary_text_copies_as_text() {
        assert_eq!(
            binary_clipboard_text(&json!("0x616263"), Some("varbinary(16)"), Some(DatabaseType::Mysql)),
            Some("abc".into())
        );
        assert_eq!(binary_clipboard_text(&json!("0x616263"), Some("varbinary"), Some(DatabaseType::Postgres)), None);
        assert_eq!(binary_clipboard_text(&json!("0x00ff"), Some("varbinary"), Some(DatabaseType::Mysql)), None);
        assert_eq!(binary_clipboard_text(&json!("0x616263"), Some("varbinaryx"), Some(DatabaseType::Mysql)), None);
    }

    fn rows_selection(count: usize) -> GridSelection {
        let mut sel = GridSelection::new();
        sel.click_row(0, Mods::NONE);
        if count > 1 {
            sel.click_row(count - 1, Mods::SHIFT);
        }
        sel
    }

    /// Vue copies `item.data`: a pending edit replaces the loaded cell, a pending new row has its own values.
    #[test]
    fn copy_reads_edits_and_pending_rows_through_the_overlay() {
        use super::super::edit::pending::PendingChanges;
        let result = compact(&["id", "name"], &["integer", "text"], r#"[[1,"a"],[2,"b"]]"#);
        let columns = ColumnModel::new(2);
        let mut pending = PendingChanges::new();
        pending.set_cell(RowRef::Source(1), 1, json!("edited"), &json!("b"));
        let new_row = pending.add_rows(1, None, 2).expect("a new row");
        pending.set_cell(new_row, 0, json!(9), &Value::Null);
        let map: Vec<RowRef> = vec![RowRef::Source(0), RowRef::Source(1), new_row];
        let view =
            RowView { order: None, map: Some(map.into()), pending: Some(std::sync::Arc::new(pending.overlay_copy())) };
        let request = build_request_view(
            &result,
            &rows_selection(3),
            &columns,
            "tsv",
            &defaults(),
            &view,
            &CopyTable::default(),
            None,
        )
        .expect("request");
        assert_eq!(
            request.rows,
            vec![vec![json!(1), json!("a")], vec![json!(2), json!("edited")], vec![json!(9), Value::Null]]
        );
        // The same selection without the overlay reads the loaded rows.
        let plain =
            build_request(&result, &rows_selection(2), &columns, "tsv", &defaults(), None, None).expect("request");
        assert_eq!(plain.rows[1], vec![json!(2), json!("b")]);
    }

    /// The SQL INSERT copy takes the table, its keys and the source columns (`compactTableMeta`), and
    /// its text is what core's `build_data_grid_copy_insert_statement` writes for them.
    #[test]
    fn copy_as_sql_insert_matches_core() {
        use dbx_core::data_grid_sql::{
            build_data_grid_copy_insert_statement, DataGridColumnInfo, DataGridCopyInsertMode,
            DataGridCopyInsertStatementOptions, DataGridTableMeta,
        };
        let column = |name: &str, data_type: &str, key: bool| DataGridColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            is_nullable: !key,
            is_primary_key: key,
            column_default: None,
            extra: None,
        };
        let meta = DataGridTableMeta {
            catalog: None,
            database: Some("main".into()),
            schema: None,
            table_name: "items".into(),
            primary_keys: vec!["id".into()],
            columns: Some(vec![column("id", "integer", true), column("name", "text", false)]),
        };
        let result = compact(&["id", "name"], &["integer", "text"], r#"[[1,"a"],[2,"b'c"]]"#);
        let columns = ColumnModel::new(2);
        let table = CopyTable { meta: Some(meta.clone()), ..CopyTable::default() };
        let request = build_request_view(
            &result,
            &rows_selection(2),
            &columns,
            "sql-inserts",
            &defaults(),
            &RowView::default(),
            &table,
            Some(DatabaseType::Sqlite),
        )
        .expect("request");
        assert_eq!(request.table_meta.as_ref().map(|meta| meta.table_name.as_str()), Some("items"));
        let text = extract_data_grid_selection(request).expect("extracted").text;
        let expected = build_data_grid_copy_insert_statement(DataGridCopyInsertStatementOptions {
            database_type: Some(DatabaseType::Sqlite),
            identifier_quote: None,
            table_meta: Some(meta),
            columns: vec!["id".into(), "name".into()],
            column_types: Some(vec![Some("integer".into()), Some("text".into())]),
            source_columns: Some(vec![Some("id".into()), Some("name".into())]),
            rows: vec![vec![json!(1), json!("a")], vec![json!(2), json!("b'c")]],
            exclude_primary_keys: false,
            include_computed_columns: false,
            insert_mode: DataGridCopyInsertMode::Merged,
        })
        .expect("a statement");
        assert_eq!(text, expected);
        assert!(text.contains("items"), "{text}");
        // Without a table the statement names the placeholder.
        let bare = build_request_view(
            &result,
            &rows_selection(2),
            &columns,
            "sql-inserts",
            &defaults(),
            &RowView::default(),
            &CopyTable::default(),
            Some(DatabaseType::Sqlite),
        )
        .expect("request");
        assert!(extract_data_grid_selection(bare).expect("extracted").text.contains("table_name"));
    }
}
