//! gpui-component `TableDelegate` over a shared `Arc<CompactResult>`, and the body paint of the
//! result grid. The paint mirrors `lib/dataGrid/canvasDataGridRenderer.ts` ("CR" below): Vue
//! draws the rows on a canvas; here every visible cell is one element whose fill is the
//! composite of the canvas layers, computed by [`ResultGridDelegate::cell_paint`].
//!
//! Table column 0 is the row-number gutter (`Column::fixed_left`); table column `n + 1` is
//! display column `n`, mapped to its result column through [`ColumnModel::visible`].

use crate::workspace::metrics::{ds, ds_px, ds_px_cx};
use std::rc::Rc;
use std::sync::Arc;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{h_flex, Sizable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    canvas, div, font, point, px, rgb, transparent_black, App, ClickEvent, Context, Div, Entity, Font, FontFallbacks,
    FontFeatures, FontWeight, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _,
    PathBuilder, Rgba, SharedString, Stateful, StatefulInteractiveElement as _, Styled, TextOverflow, WeakEntity,
    Window,
};
use serde_json::Value;

use crate::settings::editor::EditorSettingsView;
use crate::theme::{grid_font, DbxTheme};

use super::cell_text::{cell_max_chars, cell_text_for_column, cell_text_for_ref};
use super::columns::ColumnModel;
use super::compact::{CellRef, CompactResult};
use super::data_grid::{CellBorder, DataGrid, GridMarks, HeaderMeta, IndexKind};
use super::edit::pending::{RowRef, RowStatus};
use super::header::{render_header_cell, ColumnTooltip, HeaderCell};
use super::selection::CellPos;
use super::settings::{Density, GridSettings};
use super::sort::SortState;
use super::type_kind::{
    cell_text_role, is_numeric_column_type, resolve_type_kind, CellTextRole, CellTextState, TypeKind,
};
use super::widths::{column_width, preset, row_number_width, sample_rows};

// Grid metrics copied from the Vue grid.
/// apps/desktop/src/lib/dataGrid/canvasDataGridRenderer.ts `CANVAS_DATA_GRID_ROW_HEIGHT` (`CR:11`).
pub const GRID_ROW_HEIGHT: f32 = 26.;
/// DataGridColumnHeader.vue `py-1.5` (6px top + 6px bottom).
pub const GRID_HEADER_PADDING_Y: f32 = 12.;
/// DataGridColumnHeader.vue name line `leading-4`.
pub const GRID_HEADER_NAME_LINE: f32 = 16.;
/// DataGridColumnHeader.vue type / comment lines `h-3 text-[10px] leading-3`.
pub const GRID_HEADER_META_LINE: f32 = 12.;
/// Header cell height with only the name line (= `CELL_DETAIL_TABLE_HEADER_HEIGHT`, DataGrid.vue).
pub const GRID_HEADER_HEIGHT: f32 = GRID_HEADER_PADDING_Y + GRID_HEADER_NAME_LINE;
/// gpui-component draws a 1px bottom border inside the header row height; Vue puts
/// that border on the header shell, outside the cell.
pub const GRID_HEADER_BORDER: f32 = 1.;
/// DataGridColumnHeader.vue type line `text-[10px]`.
pub const GRID_HEADER_META_FONT_SIZE: f32 = 10.;
/// `CR:212-218` `resolveCanvasCellTextLayout`: text starts 12px in, right-aligned text ends 12px
/// before the cell's right edge, and fits in `colWidth - 24`.
pub const GRID_CELL_PADDING_X: f32 = 12.;
/// apps/desktop/src/components/grid/DataGridColumnHeader.vue `px-2`.
pub const GRID_HEADER_PADDING_X: f32 = 8.;
/// DataGrid.vue `font-size: var(--dbx-table-font-size, 13px)` (the default of `tableFontSize`).
pub const GRID_FONT_SIZE: f32 = 13.;
/// gpui-component size whose `table_row_height()` equals `GRID_ROW_HEIGHT` at scale 1.
pub const GRID_TABLE_SIZE: Size = Size::XSmall;

/// The table size at the current UI scale: `GRID_ROW_HEIGHT` design px (R1). At scale 1 it is
/// [`GRID_TABLE_SIZE`] itself (`Size::Size` would also drop the `text-xs` gpui-component gives
/// XSmall cells; every grid text sets its own size through [`grid_text`], so only the row
/// height differs).
pub fn grid_table_size(cx: &App) -> Size {
    let row = ds_px_cx(GRID_ROW_HEIGHT, cx);
    if row == GRID_TABLE_SIZE.table_row_height() {
        GRID_TABLE_SIZE
    } else {
        Size::Size(row)
    }
}

/// `BOOLEAN_CHECKBOX_SIZE` (`lib/dataGrid/dataGridBooleanColumn.ts:3`).
pub const BOOLEAN_CHECKBOX_SIZE: f32 = 13.;
/// `crispCanvasLine` borders are 1 px (`CR:470-474, 496-500, 549-553, 619-624`).
const GRID_LINE: f32 = 1.;
/// The hover button: `h-5 w-5` (`DG:12742`), 6 px from the cell edge besides the 2 px gap
/// (`canvasDetailButtonStyle`, `DG:7047-7056`).
pub const DETAIL_BUTTON_SIZE: f32 = 20.;
/// `canvasDataGridActionReservedWidth(false, false, true, false)` = 22 + 6 (`CR:202-210`): the room
/// right-aligned text gives up while the button shows.
pub const DETAIL_BUTTON_RESERVED: f32 = 28.;
/// The button's right edge, from the column's right edge: `22 + 6 - 20`.
const DETAIL_BUTTON_EDGE: f32 = 8.;

/// `dataGridHeaderLayout.ts` `reserveDataGridHeaderLine`: the line is reserved
/// for every column when the setting is on and any column has non-blank text.
pub fn reserve_header_line<'a>(enabled: bool, texts: impl IntoIterator<Item = &'a str>) -> bool {
    enabled && texts.into_iter().any(|text| !text.trim().is_empty())
}

/// Header cell height (without the shell border) for the reserved lines.
pub fn header_cell_height(type_line: bool, comment_line: bool) -> f32 {
    GRID_HEADER_HEIGHT + GRID_HEADER_META_LINE * (u8::from(type_line) + u8::from(comment_line)) as f32
}

/// DataGrid.vue `headerColumnType` (`DG:778-790`) after `resolveHeaderColumnType` (`CT:25-31`:
/// the table-metadata type, else the trimmed result type): `compactHeaderColumnType`
/// (`enum(...)` -> `enum`) and `shortTypeName`.
/// The GaussDB-M name mapping is not ported (no driver profile in this phase).
pub fn header_type_text(raw: Option<&str>) -> String {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return String::new();
    };
    let compact = if raw.get(..4).is_some_and(|head| head.eq_ignore_ascii_case("enum"))
        && raw[4..].trim_start().starts_with('(')
    {
        "enum"
    } else {
        raw
    };
    match compact.to_lowercase().as_str() {
        "character varying" => "varchar",
        "character" => "char",
        "double precision" => "double",
        "timestamp without time zone" => "timestamp",
        "timestamp with time zone" => "timestamptz",
        "time without time zone" => "time",
        "time with time zone" => "timetz",
        "boolean" => "bool",
        "integer" => "int",
        "smallint" => "int2",
        "real" => "float4",
        _ => compact,
    }
    .to_owned()
}

/// Grid cell and header-name text: DataGrid.vue `font-family: var(--dbx-data-grid-font-family)`
/// at `font-size: var(--dbx-table-font-size)` (`tableFontFamily` / `tableFontSize`). Set
/// explicitly: the inherited size is the window rem, the browser's 16 px.
pub(crate) fn grid_text<E: Styled>(element: E, font: Font, size: f32) -> E {
    element.font(font).text_size(ds(size))
}

/// The grid font for `tableFontFamily`: the default is `theme::grid_font` (Geist with `tnum`,
/// `CR:164-166`); a custom CSS family list becomes the first family plus its fallbacks, with
/// `tabular-nums` kept on (`CR:584`).
pub(crate) fn grid_cell_font(settings: &GridSettings, cx: &App) -> Font {
    let base = grid_font(cx);
    let Some(list) = settings.font_family.as_deref() else {
        return base;
    };
    let families: Vec<String> = list
        .split(',')
        .map(|family| family.trim().trim_matches(|ch| ch == '"' || ch == '\''))
        .filter(|family| !family.is_empty())
        // The same WKWebView generic faces as the font selects (`fonts::generic_family`): in
        // Vue both are CSS in one webview, so `monospace` is `Courier` in both.
        .map(|family| {
            crate::fonts::generic_family(&family.to_ascii_lowercase())
                .map_or_else(|| family.to_string(), str::to_string)
        })
        .collect();
    let Some((first, rest)) = families.split_first() else {
        return base;
    };
    let mut custom = font(first.clone());
    if !rest.is_empty() {
        custom.fallbacks = Some(FontFallbacks::from_fonts(rest.to_vec()));
    }
    custom.features = base.features;
    custom
}

/// The editor settings the grid reads, or the Vue defaults before any are loaded.
pub(crate) fn current_grid_settings(cx: &App) -> GridSettings {
    match cx.try_global::<EditorSettingsView>() {
        Some(view) => GridSettings::from_view(view),
        None => GridSettings::from_view(&EditorSettingsView::defaults()),
    }
}

/// `isBooleanColumnType` (`dataGridBooleanColumn.ts:8-15`).
pub(crate) fn is_boolean_column_type(data_type: Option<&str>, db_type: Option<DatabaseType>) -> bool {
    let Some(normalized) = data_type.map(|ty| ty.trim().to_lowercase()).filter(|ty| !ty.is_empty()) else {
        return false;
    };
    match normalized.as_str() {
        "boolean" | "bool" => true,
        "bit" => matches!(db_type, Some(DatabaseType::SqlServer) | Some(DatabaseType::Mysql)),
        "bit(1)" => matches!(db_type, Some(DatabaseType::Mysql)),
        _ => false,
    }
}

/// `isBooleanCellValue` + `normalizeBooleanCellValue` (`dataGridBooleanColumn.ts:17-32`):
/// `None` when the cell is not a boolean value, `Some(None)` for NULL.
pub(crate) fn boolean_cell(cell: CellRef<'_>) -> Option<Option<bool>> {
    match cell {
        CellRef::Null => Some(None),
        CellRef::Bool(flag) => Some(Some(flag)),
        CellRef::Number(text) => text.parse::<f64>().ok().map(|n| Some(n != 0.)),
        CellRef::Str(text) => match text.trim().to_lowercase().as_str() {
            "true" | "1" | "t" | "yes" => Some(Some(true)),
            "false" | "0" | "f" | "no" => Some(Some(false)),
            _ => None,
        },
        CellRef::Json(_) => None,
    }
}

/// Source-over compositing of `top` on `bottom` (the canvas paints its fills in order).
pub(crate) fn over(top: Rgba, bottom: Rgba) -> Rgba {
    let alpha = top.a + bottom.a * (1. - top.a);
    if alpha <= 0. {
        return Rgba { r: 0., g: 0., b: 0., a: 0. };
    }
    let mix = |t: f32, b: f32| (t * top.a + b * bottom.a * (1. - top.a)) / alpha;
    Rgba { r: mix(top.r, bottom.r), g: mix(top.g, bottom.g), b: mix(top.b, bottom.b), a: alpha }
}

/// `CR:427` row base + `resolveCanvasDataGridRowFill` (`CR:151-155`) for a clean row:
/// odd display rows that are not active use `rowMuted` (`striped_row`); a row selection wins,
/// then the active row.
#[cfg(test)]
pub(crate) fn row_fill(theme: &DbxTheme, display_index: usize, active: bool, selected: bool) -> Rgba {
    status_row_fill(theme, display_index, active, selected, RowStatus::Clean)
}

/// `CR:427-431` with the row status: a deleted row is `rowDeleted` (and never takes the active
/// fill), a new row not active is `rowNew`, then the stripes.
pub(crate) fn status_row_fill(
    theme: &DbxTheme,
    display_index: usize,
    active: bool,
    selected: bool,
    status: RowStatus,
) -> Rgba {
    let deleted = status == RowStatus::Deleted;
    if selected {
        return theme.grid.cell_selected;
    }
    if active && !deleted {
        return theme.grid.active_row;
    }
    if deleted {
        theme.grid.row_deleted
    } else if matches!(status, RowStatus::New | RowStatus::Draft) || display_index % 2 == 1 {
        if status == RowStatus::New {
            theme.grid.row_new
        } else {
            theme.grid.striped_row
        }
    } else {
        theme.background
    }
}

/// A deleted row is painted at `globalAlpha = 0.7` over the background (`CR:432`).
pub(crate) fn faded(theme: &DbxTheme, deleted: bool, color: Rgba) -> Rgba {
    if deleted {
        over(crate::theme::with_opacity(color, 0.7), theme.background)
    } else {
        color
    }
}

/// The gutter fill (`CR:448-462`): selected row, then active row, then range coverage.
#[cfg(test)]
pub(crate) fn gutter_fill(theme: &DbxTheme, selected: bool, active: bool, in_range: bool) -> Rgba {
    status_gutter_fill(theme, selected, active, in_range, RowStatus::Clean)
}

/// `rowNumberFill` (`CR:448-462`): selected, then the row status, then active, then range coverage.
pub(crate) fn status_gutter_fill(
    theme: &DbxTheme,
    selected: bool,
    active: bool,
    in_range: bool,
    status: RowStatus,
) -> Rgba {
    if selected {
        return theme.grid.row_number_selected;
    }
    match status {
        RowStatus::Draft => theme.grid.row_number,
        RowStatus::New => theme.grid.row_number_new,
        RowStatus::Edited => theme.grid.row_number_edited,
        RowStatus::Deleted => theme.grid.row_number_deleted,
        RowStatus::Clean if active => theme.grid.row_number_active,
        RowStatus::Clean if in_range => theme.grid.cell_selected,
        RowStatus::Clean => theme.grid.row_number,
    }
}

/// `rowNumberText` (`CR:477`).
pub(crate) fn gutter_text(theme: &DbxTheme, selected: bool, status: RowStatus) -> Rgba {
    match status {
        RowStatus::New => theme.grid.row_number_text_new,
        RowStatus::Edited => theme.grid.row_number_text_edited,
        RowStatus::Deleted => theme.destructive,
        _ if selected => theme.foreground,
        _ => theme.muted_foreground,
    }
}

/// `isBooleanCellValue` + `normalizeBooleanCellValue` over a pending value.
fn boolean_value(value: &Value) -> Option<Option<bool>> {
    use super::edit::coercion::{is_boolean_cell_value, normalize_boolean_cell_value};
    is_boolean_cell_value(value).then(|| normalize_boolean_cell_value(value))
}

/// Text placement inside a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellAlign {
    Left,
    Right,
    /// A NULL boolean in checkbox mode (`CR:581, 603`).
    Center,
}

/// What one body cell paints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellPaint {
    /// The composite of the row fill, the crosshair column, the selected-cell and search fills.
    pub fill: Rgba,
    /// The fill while hovered (`CR:529-532`), `None` when the cell does not hover.
    pub hover: Option<Rgba>,
    pub text_color: Rgba,
    /// NULL: `italicFont`, `fontVariantNumeric = "normal"` (`CR:583-584`).
    pub italic: bool,
    pub align: CellAlign,
    /// `Some(checked)` draws `drawBooleanCheckbox` instead of text (`CR:587-588`).
    pub checkbox: Option<bool>,
    pub border: CellBorder,
    /// The 2 px current-match border (`CR:646-651`).
    pub current_match: bool,
    /// A row staged for deletion: the text is struck through (`CR:609-616`).
    pub strike: bool,
    /// The cell's editor is open: no text is drawn (`isEditingThisCell`, `CR:599`).
    pub editing: bool,
    /// `item.isDirtyCol[col]`.
    pub dirty: bool,
    /// `canEditCellItem`: the checkbox of a boolean cell cycles its value (`cycleBooleanGridCell`).
    pub can_edit: bool,
}

/// What the grid paints from: the one shared result, its layout state and the per-column
/// vectors derived from it. Rebuilt by `DataGrid` when the source or the settings change, and
/// shared with the delegate through an `Rc` (the rows are never copied).
#[derive(Clone)]
pub(crate) struct GridData {
    pub result: Arc<CompactResult>,
    pub columns: ColumnModel,
    pub settings: GridSettings,
    /// Rows before this page (`pageOffset`, `CR:491`).
    pub page_offset: usize,
    /// `rowNumberWidth`.
    pub gutter_width: f32,
    pub kinds: Vec<TypeKind>,
    pub right_align: Vec<bool>,
    pub boolean: Vec<bool>,
    /// Whether the header shows the index icon (`showIndexIndicatorsInHeader` + an index kind).
    pub index_icon: Vec<bool>,
    /// The index kind the header shows (`None` while `showIndexIndicatorsInHeader` is off).
    pub index_kinds: Vec<Option<IndexKind>>,
    pub header_types: Vec<String>,
    /// `typeColorClass(headerColumnType)`: the kind of the header type text.
    pub header_kinds: Vec<TypeKind>,
    pub header_comments: Vec<String>,
    /// The tooltip's Type row: `tooltipColumnType ?? columnType` (`DG:12099`).
    pub tooltip_types: Vec<Option<String>>,
    /// The tooltip's Comment row: `resolvedColumnComment` (shown whatever the header setting).
    pub tooltip_comments: Vec<Option<String>>,
    /// `columnNullability`: `Some(true)` = nullable.
    pub nullable: Vec<Option<bool>>,
    pub type_line: bool,
    pub comment_line: bool,
    /// The local-sort permutation, display row → result row (`None`: result order).
    ///
    /// The composed view (sort, then the search filter, `DG:4310-4322`): an index list into the
    /// shared result, never a copy of rows. Its length is the number of rows shown.
    pub row_order: Option<Arc<[u32]>>,
    /// The display and search cap of a cell (`limitDataGridCellDisplay`, `DG:6205, 6220`).
    pub max_chars: usize,
    /// `mongoCollectionGrid`: cells read through the Mongo codec (R12).
    pub mongo: bool,
    /// `displayRowRefs` (`DG:4336-4385`) while there are pending new rows: `row_order` with the new
    /// rows merged in by their placement. `None` is `row_order` itself.
    pub display_map: Option<Arc<[RowRef]>>,
}

impl GridData {
    /// The derived vectors for `result`; widths are left at the column model's minimum.
    pub fn derive(
        result: Arc<CompactResult>,
        db_type: Option<DatabaseType>,
        meta: Option<&HeaderMeta>,
        settings: GridSettings,
    ) -> Self {
        let count = result.columns.len();
        // `resolveResultColumnType` (`CT:83-92`): the result type wins over table metadata.
        let column_types: Vec<Option<String>> = (0..count)
            .map(|col| {
                let result_type = result.column_types.get(col).map(|ty| ty.trim()).filter(|ty| !ty.is_empty());
                let meta_type =
                    meta.and_then(|m| m.full_types.get(col)).map(|ty| ty.trim()).filter(|ty| !ty.is_empty());
                result_type.or(meta_type).map(str::to_owned)
            })
            .collect();
        let kinds = column_types.iter().map(|ty| resolve_type_kind(ty.as_deref(), db_type)).collect();
        // `columnAligns` (`DG:2013-2017`).
        let right_align = column_types
            .iter()
            .map(|ty| settings.numeric_right_align && is_numeric_column_type(ty.as_deref()))
            .collect();
        let boolean = column_types.iter().map(|ty| is_boolean_column_type(ty.as_deref(), db_type)).collect();
        // `:column-index-kind="showIndexIndicatorsInHeader ? columnIndexMap.get(...) : undefined"`.
        let index_kinds: Vec<Option<IndexKind>> = (0..count)
            .map(|col| {
                meta.and_then(|m| m.index_kinds.get(col).copied().flatten()).filter(|_| settings.show_index_icons)
            })
            .collect();
        let index_icon = index_kinds.iter().map(Option::is_some).collect();
        // `columnTypeMap.get(col.name)`: the table-metadata type label.
        let meta_types: Vec<Option<&str>> = (0..count)
            .map(|col| meta.and_then(|m| m.full_types.get(col)).map(|ty| ty.trim()).filter(|ty| !ty.is_empty()))
            .collect();
        let header_types: Vec<String> = (0..count)
            .map(|col| match settings.show_types {
                true => header_type_text(meta_types[col].or_else(|| result.column_types.get(col).map(String::as_str))),
                false => String::new(),
            })
            .collect();
        let header_kinds = header_types
            .iter()
            .map(|ty| resolve_type_kind(Some(ty.as_str()).filter(|ty| !ty.is_empty()), db_type))
            .collect();
        let tooltip_types = (0..count)
            .map(|col| {
                meta_types[col]
                    .map(str::to_owned)
                    .or_else(|| Some(header_types[col].clone()).filter(|ty| !ty.is_empty()))
            })
            .collect();
        let tooltip_comments: Vec<Option<String>> = (0..count)
            .map(|col| meta.and_then(|m| m.comments.get(col)).filter(|comment| !comment.is_empty()).cloned())
            .collect();
        let header_comments: Vec<String> = (0..count)
            .map(|col| match settings.show_comments {
                true => tooltip_comments[col].clone().unwrap_or_default(),
                false => String::new(),
            })
            .collect();
        let nullable = (0..count).map(|col| meta.and_then(|m| m.nullable.get(col).copied().flatten())).collect();
        let type_line = reserve_header_line(settings.show_types, header_types.iter().map(String::as_str));
        let comment_line = reserve_header_line(settings.show_comments, header_comments.iter().map(String::as_str));
        Self {
            columns: ColumnModel::new(count),
            result,
            settings,
            page_offset: 0,
            gutter_width: super::widths::ROW_NUM_WIDTH,
            kinds,
            right_align,
            boolean,
            index_icon,
            index_kinds,
            header_types,
            header_kinds,
            header_comments,
            tooltip_types,
            tooltip_comments,
            nullable,
            type_line,
            comment_line,
            row_order: None,
            max_chars: cell_max_chars(db_type),
            mongo: false,
            display_map: None,
        }
    }

    /// The rows shown: the composed view's length, or every result row.
    pub fn display_rows(&self) -> usize {
        if let Some(map) = &self.display_map {
            return map.len();
        }
        self.row_order.as_ref().map_or(self.result.rows.len(), |order| order.len())
    }

    /// The row shown at display row `display`: a result row or a pending new row.
    pub fn row_ref(&self, display: usize) -> RowRef {
        if let Some(map) = &self.display_map {
            return map.get(display).copied().unwrap_or(RowRef::Source(u32::MAX));
        }
        let row = self.row_order.as_ref().and_then(|order| order.get(display)).map_or(display, |row| *row as usize);
        RowRef::Source(u32::try_from(row).unwrap_or(u32::MAX))
    }

    /// The result row shown at display row `display`. A pending new row has none: it reads past
    /// the end of the result (no cell).
    pub fn data_row(&self, display: usize) -> usize {
        match self.row_ref(display) {
            RowRef::Source(row) if row != u32::MAX => row as usize,
            _ => usize::MAX,
        }
    }

    /// `neededColumnWidth` per result column (`UR:76-91` over `CW:99-137`): the header name
    /// through `measure`, the values sampled (at most `sampleRows`, `CW:140-155`).
    pub fn needed_widths(&self, measure: &dyn Fn(&str) -> Option<f32>) -> Vec<f32> {
        let preset = preset(&self.settings.density, self.settings.compact_header_actions);
        let rows = &self.result.rows;
        (0..self.result.columns.len())
            .map(|col| {
                let values: Vec<Value> =
                    sample_rows(rows.len(), preset.sample_rows).filter_map(|row| rows.value(row, col)).collect();
                column_width(&self.result.columns[col], values.iter(), &preset, self.index_icon[col], measure)
            })
            .collect()
    }

    /// `dataGridRowNumberColumnWidth` for `max_row_number`.
    pub fn set_gutter(&mut self, max_row_number: usize, measure: &dyn Fn(&str) -> Option<f32>) {
        self.gutter_width = row_number_width(max_row_number, self.settings.font_size, measure);
    }
}

/// Table data source over [`GridData`]. Holds the shared data plus the gpui-component
/// columns built from it; never copies rows or cell text.
pub struct ResultGridDelegate {
    data: Rc<GridData>,
    columns: Vec<Column>,
    pub(crate) marks: GridMarks,
    /// The grid font, resolved from the settings on the first paint after a data change.
    font: Option<Font>,
    /// How many body cells were rendered (the virtualisation test reads it).
    pub(crate) rendered_cells: usize,
    /// The grid the cells, the gutter and the header report presses to (selection, Task 4).
    pub(crate) grid: Option<WeakEntity<DataGrid>>,
    /// The grid's sort state (the header's sort buttons, Task 5).
    pub(crate) sort: SortState,
    /// A column drag or resize is running: the header tooltips are off
    /// (`columnHeaderTooltipDisabled`).
    pub(crate) header_busy: bool,
    /// The UI scale (R1): gpui-component's columns take window px, the model keeps design px.
    pub(crate) scale: f32,
}

impl ResultGridDelegate {
    pub fn new(result: Arc<CompactResult>) -> Self {
        Self::with_settings(result, GridSettings::from_view(&EditorSettingsView::defaults()), None)
    }

    /// A delegate over `result` with `settings` and the header metadata `meta`. Widths use Vue's
    /// estimate (no window to measure with); `DataGrid` measures.
    pub fn with_settings(result: Arc<CompactResult>, settings: GridSettings, meta: Option<HeaderMeta>) -> Self {
        let mut data = GridData::derive(result, None, meta.as_ref(), settings);
        let needed = data.needed_widths(&|_| None);
        data.columns.reset_widths(&needed);
        let rows = data.result.rows.len();
        data.set_gutter(rows, &|_| None);
        Self::from_data(Rc::new(data))
    }

    pub(crate) fn from_data(data: Rc<GridData>) -> Self {
        let mut delegate = Self {
            data,
            columns: Vec::new(),
            marks: GridMarks::default(),
            font: None,
            rendered_cells: 0,
            grid: None,
            sort: SortState::default(),
            header_busy: false,
            scale: 1.,
        };
        delegate.build_columns();
        delegate
    }

    /// Swaps in new data (the caller refreshes the table so the column widths apply).
    pub(crate) fn set_data(&mut self, data: Rc<GridData>) {
        self.data = data;
        self.font = None;
        self.build_columns();
    }

    fn build_columns(&mut self) {
        let data = &self.data;
        // The gutter: fixed left, not resizable, movable or selectable (`DG:12072`, `CR:464`).
        let gutter = Column::new("rownum", "#")
            .width(px(data.gutter_width * self.scale))
            .fixed_left()
            .p_0()
            .resizable(false)
            .movable(false)
            .selectable(false);
        let frozen = data.columns.frozen();
        self.columns = std::iter::once(gutter)
            .chain(data.columns.visible().iter().enumerate().map(|(display, &col)| {
                let column = Column::new(
                    SharedString::from(format!("c{col}")),
                    SharedString::from(data.result.columns[col].clone()),
                )
                .width(px(data.columns.width(col) * self.scale))
                .p_0()
                // The resize handle is the header's own (R7); the drag is gpui-component's
                // `col_movable` (`move_column` below).
                .resizable(false)
                .movable(true)
                .selectable(false);
                // `frozenColumnCount`: the first display columns stay left (`DG:12088-12089`).
                if display < frozen {
                    column.fixed_left()
                } else {
                    column
                }
            }))
            .collect();
    }

    pub fn result(&self) -> &Arc<CompactResult> {
        &self.data.result
    }

    /// Header row height for gpui-component: Vue's cell height plus the shell border.
    pub fn header_row_height(&self) -> f32 {
        header_cell_height(self.data.type_line, self.data.comment_line) + GRID_HEADER_BORDER
    }

    pub fn row_count(&self) -> usize {
        self.data.display_rows()
    }

    /// Display columns (the gutter excluded).
    pub fn column_count(&self) -> usize {
        self.data.columns.visible().len()
    }

    /// The name of display column `col_ix`.
    pub fn column_name(&self, col_ix: usize) -> &SharedString {
        &self.columns[col_ix + 1].name
    }

    /// The result column of display column `display`.
    fn actual(&self, display: usize) -> Option<usize> {
        self.data.columns.visible().get(display).copied()
    }

    /// Display text for one cell (display row `row_ix`, display column `col_ix`), computed on
    /// demand from the shared result. Cells missing from a ragged row render empty.
    /// Pending values come from the overlay; a NULL cell of a new row shows the column default
    /// (`newRowCellPlaceholder`, `CR:597`).
    pub fn cell_text_at(&self, row_ix: usize, col_ix: usize) -> SharedString {
        let Some(actual) = self.actual(col_ix) else { return SharedString::default() };
        let column_type = self.data.result.column_types.get(actual).map(String::as_str);
        if let Some(edit) = &self.marks.edit {
            let row = self.data.row_ref(row_ix);
            let value = edit.pending.borrow().value(row, actual).cloned();
            if let Some(value) = value {
                if value.is_null() {
                    if let Some(placeholder) = edit.placeholder(row, actual) {
                        return placeholder.into();
                    }
                }
                if self.data.mongo {
                    if let Some(text) = crate::document::values::grid_display_text(&value) {
                        return text.into();
                    }
                }
                return cell_text_for_column(&value, column_type, self.data.max_chars);
            }
        }
        let Some(cell) = self.data.result.rows.cell(self.data.data_row(row_ix), actual) else {
            return SharedString::default();
        };
        if self.data.mongo {
            if let CellRef::Str(text) = cell {
                if text.starts_with('\0') || text == "NULL" {
                    if let Some(shown) = crate::document::values::grid_display_text(&Value::String(text.to_owned())) {
                        return shown.into();
                    }
                }
            }
        }
        cell_text_for_ref(cell, column_type, self.data.max_chars)
    }

    /// The status of display row `row` (`RowStatus`): clean without pending changes.
    pub(crate) fn row_status(&self, row: usize) -> RowStatus {
        self.marks.edit.as_ref().map_or(RowStatus::Clean, |edit| edit.pending.borrow().status(self.data.row_ref(row)))
    }

    /// Row selection visual (`rowCellsUseSelectionVisual`).
    fn row_selected(&self, row: usize) -> bool {
        self.marks.overlay.as_ref().is_some_and(|overlay| overlay.row_selected(row))
    }

    fn row_active(&self, row: usize) -> bool {
        self.marks.active_row == Some(row) || self.marks.overlay.as_ref().is_some_and(|overlay| overlay.row_active(row))
    }

    /// The row's layer under the cells: the row fill, or the crosshair row fill from the gutter
    /// onwards (`CR:440-443`; the crosshair colours are opaque). A deleted row takes no crosshair
    /// and is faded (`CR:432`).
    pub(crate) fn row_layer(&self, row: usize, theme: &DbxTheme) -> Rgba {
        let status = self.row_status(row);
        let deleted = status == RowStatus::Deleted;
        let selected = self.row_selected(row);
        let crosshair_row = self.data.settings.crosshair
            && self.marks.crosshair.is_some_and(|target| target.row_axis && target.row == row);
        let fill = status_row_fill(theme, row, self.row_active(row), selected, status);
        if crosshair_row && !selected && !deleted {
            return over(theme.grid.crosshair_row, fill);
        }
        faded(theme, deleted, fill)
    }

    /// `(fill, 3 px bar, text colour)` of the gutter (`CR:448-477`).
    pub(crate) fn gutter_paint(&self, row: usize, theme: &DbxTheme) -> (Rgba, bool, Rgba) {
        let status = self.row_status(row);
        let deleted = status == RowStatus::Deleted;
        let selected = self.row_selected(row);
        let in_range = !selected && self.marks.overlay.as_ref().is_some_and(|overlay| overlay.row_in_range(row));
        let fill = status_gutter_fill(theme, selected, self.row_active(row), in_range, status);
        let text = gutter_text(theme, selected, status);
        let text = if deleted { crate::theme::with_opacity(text, 0.7) } else { text };
        (faded(theme, deleted, fill), selected, text)
    }

    /// The row number shown in the gutter (`CR:488-492`).
    pub(crate) fn row_number(&self, row: usize) -> usize {
        if self.data.settings.infinite_scroll {
            row + 1
        } else {
            row + 1 + self.data.page_offset
        }
    }

    /// The paint of body cell `(row, display)` (`CR:501-651`).
    pub(crate) fn cell_paint(&self, row: usize, display: usize, theme: &DbxTheme) -> CellPaint {
        let data = &self.data;
        let actual = self.actual(display).unwrap_or(0);
        let overlay = self.marks.overlay.as_deref();
        let row_selected = self.row_selected(row);
        let cell_selected = overlay.is_some_and(|o| o.cell_selected(row, display));
        let selected_fill_visual = row_selected || cell_selected;
        // `paintSearchMatches = !isScrolling && size > 0` (`CR:415`).
        let search = overlay.is_some_and(|o| o.search_match(row, actual));
        let current = overlay.is_some_and(|o| o.current_search_match(row, actual));

        // The pending overlay: the row status, the dirty flag and the changed value.
        let row_ref = data.row_ref(row);
        let edit = self.marks.edit.as_ref();
        let (status, dirty, pending_value) = match edit {
            Some(edit) => {
                let pending = edit.pending.borrow();
                (pending.status(row_ref), pending.is_dirty(row_ref, actual), pending.value(row_ref, actual).cloned())
            }
            None => (RowStatus::Clean, false, None),
        };
        let deleted = status == RowStatus::Deleted;
        let editing = edit
            .and_then(|edit| edit.editing.as_ref())
            .is_some_and(|(edit_row, edit_col, _)| *edit_row == row_ref && *edit_col == actual);
        let save_error = edit.is_some_and(|edit| edit.save_error);
        // `cellCanHover: canEditCellItem` (`DG:7101`); without editing state the grid-wide flag.
        let can_hover = match edit {
            Some(edit) if edit.flags.editable => edit.flags.can_edit_cell(status, actual),
            _ => self.marks.editable,
        };

        let mut below_hover = self.row_layer(row, theme);
        if deleted {
            // The row layer is already faded; the cell layers composite over the unfaded row.
            below_hover = status_row_fill(theme, row, self.row_active(row), row_selected, status);
        }
        let crosshair_col = data.settings.crosshair
            && self.marks.crosshair.is_some_and(|target| target.col_axis && target.display_col == display);
        if crosshair_col && !selected_fill_visual && !deleted {
            below_hover = over(theme.grid.crosshair_col, below_hover);
        }
        // `CR:525-547`: dirty under the hover; the selected single fill skips deleted and dirty cells;
        // a selected dirty cell takes `cellSelectedDirty`.
        let (dirty_fill, selected_dirty_fill) = if save_error {
            (theme.grid.cell_dirty_save_error, theme.grid.cell_selected_dirty_save_error)
        } else {
            (theme.grid.cell_dirty, theme.grid.cell_selected_dirty)
        };
        if dirty && !selected_fill_visual {
            below_hover = over(dirty_fill, below_hover);
        }
        let mut above: Vec<Rgba> = Vec::new();
        if cell_selected && !deleted && !dirty {
            above.push(theme.grid.cell_selected_single);
        }
        if selected_fill_visual && dirty {
            above.push(selected_dirty_fill);
        }
        if search {
            above.push(theme.grid.search);
        }
        if current {
            above.push(theme.grid.current_search);
        }
        let fill = faded(theme, deleted, above.iter().fold(below_hover, |acc, layer| over(*layer, acc)));
        // Hover only on editable cells (`cellCanHover: canEditCellItem`, `DG:7101`), never on a
        // search match or a dirty cell (`CR:529`).
        let hover = (can_hover && !search && !current && !dirty)
            .then(|| above.iter().fold(over(theme.grid.cell_hover, below_hover), |acc, layer| over(*layer, acc)));

        let cell = data.result.rows.cell(data.data_row(row), actual);
        let is_null = match &pending_value {
            Some(value) => value.is_null(),
            None => matches!(cell, Some(CellRef::Null)) || (cell.is_none() && matches!(row_ref, RowRef::New(_))),
        };
        let boolean = if data.settings.boolean_checkbox && data.boolean[actual] && !editing {
            match &pending_value {
                Some(value) => boolean_value(value),
                None => cell.and_then(boolean_cell),
            }
        } else {
            None
        };
        let checkbox = boolean.flatten();
        let kind = data.kinds[actual];
        let role = cell_text_role(&CellTextState {
            colorize: data.settings.colorize_types,
            kind,
            is_null,
            is_control: checkbox.is_some(),
            is_selected: selected_fill_visual,
            is_search_match: search,
            is_current_search_match: current,
        });
        // `resolveDataGridCellTextRole`: editing, dirty and deleted cells drop the type colour.
        let role =
            if role == CellTextRole::Type && (editing || dirty || deleted) { CellTextRole::Neutral } else { role };
        let text_color = match role {
            CellTextRole::Muted => theme.muted_foreground,
            CellTextRole::Neutral => theme.foreground,
            CellTextRole::Type => data
                .settings
                .type_colors
                .and_then(|scheme| scheme.color(kind))
                .unwrap_or_else(|| theme.grid.type_color(kind, theme.foreground)),
        };
        // `booleanCheckboxRect` centres the box (and the NULL text) in the cell.
        let align = if boolean.is_some() {
            CellAlign::Center
        } else if data.right_align[actual] {
            CellAlign::Right
        } else {
            CellAlign::Left
        };
        let border = overlay.map_or(CellBorder::None, |o| o.cell_border(row, display));
        CellPaint {
            fill,
            hover: hover.filter(|hover| *hover != fill),
            text_color: if deleted { crate::theme::with_opacity(text_color, 0.7) } else { text_color },
            italic: is_null,
            align,
            checkbox,
            border,
            current_match: current,
            strike: deleted,
            editing,
            dirty,
            can_edit: edit.is_some_and(|edit| edit.flags.editable && edit.flags.can_edit_cell(status, actual)),
        }
    }

    /// Whether the gutter number is semibold (`CR:479`: new, edited and draft rows).
    pub(crate) fn gutter_semibold(&self, row: usize) -> bool {
        matches!(self.row_status(row), RowStatus::New | RowStatus::Edited | RowStatus::Draft)
    }

    /// What the header of display column `display` draws (`DG:12082-12245`).
    pub(crate) fn header_cell(&mut self, display: usize, theme: &DbxTheme, cx: &App) -> HeaderCell {
        let data = self.data.clone();
        let actual = self.actual(display).unwrap_or(0);
        // `highlightedColumnIndex === col.actualColIdx || columnIsSelected(...)` (`DG:12089`).
        let selected = self.marks.highlighted_column == Some(actual)
            || self.marks.overlay.as_ref().is_some_and(|overlay| overlay.column_selected(display));
        // `typeColorClass(headerColumnType)`: always coloured (not gated by `colorizeTypes`);
        // `unknown` is `text-muted-foreground`.
        let kind = data.header_kinds[actual];
        let type_color = data
            .settings
            .type_colors
            .and_then(|scheme| scheme.color(kind))
            .unwrap_or_else(|| theme.grid.type_color(kind, theme.muted_foreground));
        // `.dark .dbx-column-info-tooltip` re-derives the hues (`globals.css:104-116`).
        let tooltip_color =
            if theme.dark { theme.grid.tooltip_type_color(kind, theme.muted_foreground) } else { type_color };
        let name = self.columns.get(display + 1).map(|column| column.name.clone()).unwrap_or_default();
        let tooltip = (!self.header_busy).then(|| ColumnTooltip {
            name: name.clone(),
            column_type: data.tooltip_types[actual].clone().map(|ty| (SharedString::from(ty), tooltip_color)),
            comment: data.tooltip_comments[actual].clone().map(SharedString::from),
            nullable: data.nullable[actual],
            index: data.index_kinds[actual],
        });
        let frozen = data.columns.frozen();
        HeaderCell {
            display,
            actual,
            name,
            type_text: data.header_types[actual].clone(),
            type_color,
            comment: data.header_comments[actual].clone(),
            type_line: data.type_line,
            comment_line: data.comment_line,
            index: data.index_kinds[actual],
            // `headerColumnSortable` (`DG:829-832`): `column_sortables[i]`, true when unset.
            sortable: data.result.column_sortables.get(actual).copied().unwrap_or(true),
            sort: self.sort.direction_of(actual),
            compact_actions: data.settings.compact_header_actions,
            compact_density: data.settings.density == Density::Compact,
            selected,
            frozen: display < frozen,
            frozen_separator: frozen > 0 && display + 1 == frozen,
            tooltip,
            font: self.font(cx),
            font_size: data.settings.font_size,
            titles: [
                crate::i18n::t(cx, "grid.sort"),
                crate::i18n::t(cx, "grid.columnActions"),
                crate::i18n::t(cx, "grid.columnFormatter"),
                crate::i18n::t(cx, "grid.localFilter"),
            ],
            // The grid is not leased while its table renders the header.
            filter_active: self
                .grid
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .is_some_and(|grid| grid.read(cx).column_filter_active(actual)),
        }
    }

    fn font(&mut self, cx: &App) -> Font {
        self.font.get_or_insert_with(|| grid_cell_font(&self.data.settings, cx)).clone()
    }

    fn render_gutter(&mut self, row: usize, cx: &App) -> Div {
        let theme = DbxTheme::get(cx);
        let (fill, bar, text) = self.gutter_paint(row, &theme);
        let size = self.data.settings.font_size;
        let font = self.font(cx);
        let number = self.row_number(row).to_string();
        let semibold = self.gutter_semibold(row);
        grid_text(h_flex(), font, size)
            .debug_selector(|| format!("grid-rownum-{row}"))
            .when(semibold, |this| this.font_weight(FontWeight::SEMIBOLD))
            .size_full()
            .relative()
            .bg(fill)
            .border_r_1()
            .border_b_1()
            .border_color(theme.border)
            // Text centred on the 26 px row (`CR:418, 481`): the 1 px top inset balances the row line.
            .pt(ds(GRID_LINE))
            .items_center()
            .justify_center()
            .whitespace_nowrap()
            .overflow_hidden()
            .text_color(text)
            .when(bar, |this| {
                this.child(div().absolute().top_0().bottom_0().left_0().w(ds(3.)).bg(theme.grid.cell_selected_border))
            })
            .when_some(self.grid.clone(), |this, grid| {
                // `onRowNumberMouseDown` → `beginRowSelection` (`DG:8715-8718`, `US:502-528`).
                this.on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
                    let _ = grid.update(cx, |grid, cx| grid.gutter_mouse_down(row, event, cx));
                })
            })
            .child(number)
    }

    fn render_cell(&mut self, row: usize, display: usize, cx: &App) -> Stateful<Div> {
        let theme = DbxTheme::get(cx);
        let paint = self.cell_paint(row, display, &theme);
        let actual = self.actual(display).unwrap_or(0);
        let width = self.data.columns.width(actual);
        let size = self.data.settings.font_size;
        let mut font = self.font(cx);
        // The hover button (`canvasDetailButtonCell`, `DG:7016-7045`) and, for right-aligned text, the width
        // it reserves (`canvasDataGridActionReservedWidth`, `CR:202-205`).
        let detail_button = self.data.settings.cell_detail_button
            && (self.marks.detail_hover == Some((row, actual)) || self.marks.detail_pinned == Some((row, actual)));
        let reserved = if detail_button && paint.align == CellAlign::Right { DETAIL_BUTTON_RESERVED } else { 0. };
        let max_text = (width - 2. * GRID_CELL_PADDING_X - reserved).max(0.);

        let mut cell = div()
            .id(("grid-td", row * 4096 + display))
            .debug_selector(|| format!("grid-td-{row}-{display}"))
            .size_full()
            .relative()
            .flex()
            .items_center()
            .overflow_hidden()
            // Text inset 12 from the left; the 1 px column border sits inside the right 12
            // (`CR:212-218, 619-624`). The row line is the bottom pixel of the 26 px row.
            .pl(ds(GRID_CELL_PADDING_X))
            .pr(ds(GRID_CELL_PADDING_X - GRID_LINE))
            .pt(ds(GRID_LINE))
            // The 1 px row and column lines take their layout space here but are painted by the
            // first child below: gpui paints a div's own border after its children and clips
            // overflow inside an opaque border, which hid the selection box's bottom edge on the
            // row line (FB13). Vue strokes the lines first and the box over them (`CR:618-645`).
            .border_r_1()
            .border_b_1()
            .border_color(transparent_black())
            .bg(paint.fill)
            .when_some(paint.hover, |this, hover| this.hover(move |style| style.bg(hover)))
            .child(
                div()
                    .debug_selector(|| format!("grid-td-lines-{row}-{display}"))
                    .absolute()
                    .top_0()
                    .left_0()
                    .right(ds(-GRID_LINE))
                    .bottom(ds(-GRID_LINE))
                    .border_r_1()
                    .border_b_1()
                    .border_color(theme.border),
            )
            .when_some(self.grid.clone(), |this, grid| {
                // `handleDataCellMousedown` (`US:652-678`) at the canvas hit (`DG:6586-6607`); the
                // second press of a double click starts the edit (`onCanvasDblClick`, `DG:6851`).
                let right = grid.clone();
                this.on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
                    let _ =
                        grid.update(cx, |grid, cx| grid.cell_mouse_down(CellPos::new(row, display), event, window, cx));
                })
                // `@contextmenu="onCellContext"` (`DG:12856`).
                .on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, window, cx| {
                    let _ = right.update(cx, |grid, cx| {
                        grid.open_cell_context_menu(CellPos::new(row, display), event.position, window, cx)
                    });
                })
            });
        cell = match paint.align {
            CellAlign::Left => cell.justify_start(),
            CellAlign::Right => cell.justify_end(),
            CellAlign::Center => cell.justify_center(),
        };

        let editor = paint
            .editing
            .then(|| self.marks.edit.as_ref().and_then(|edit| edit.editing.clone().map(|e| (e.2, edit.bounds.clone()))))
            .flatten();
        if let Some((editor, bounds)) = editor {
            let font = self.font(cx);
            let element = super::edit::editors::render_cell_editor(
                &editor,
                width,
                font,
                size,
                &bounds,
                self.grid.clone(),
                &theme,
                cx,
            );
            // The grid's keeper draws the editor instead while this cell is not drawn (B2).
            return cell.child(element).child(bounds.drawn_probe());
        }

        if let Some(checked) = paint.checkbox {
            let mut checkbox = boolean_checkbox(checked, &theme);
            if let (true, Some(grid)) = (paint.can_edit, self.grid.clone()) {
                // `tryCycleBooleanCheckboxOnCanvasMouseDown` (`DG:6807-6812`): a press on the box of an
                // editable cell cycles it instead of selecting.
                checkbox = checkbox.on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let _ = grid.update(cx, |grid, cx| grid.cycle_boolean_cell(CellPos::new(row, display), cx));
                });
            }
            cell = cell.child(checkbox);
        } else {
            let text = self.cell_text_at(row, display);
            if paint.italic {
                // NULL: the normal (not tabular) italic face.
                font.features = FontFeatures::default();
            }
            let overflow = match paint.align {
                // `fitCanvasText(..., "right")` keeps the end (`CR:192-196`).
                CellAlign::Right => TextOverflow::TruncateStart(SharedString::new_static("...")),
                _ => TextOverflow::Truncate(SharedString::new_static("...")),
            };
            let text_el = grid_text(div(), font, size)
                .debug_selector(|| format!("grid-td-text-{row}-{display}"))
                .min_w_0()
                .mr(ds(reserved))
                .max_w(ds(max_text))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_overflow(overflow)
                .text_color(paint.text_color)
                .when(paint.italic, |this| this.italic())
                // A deleted row's text is struck through (`CR:609-616`).
                .when(paint.strike, |this| this.line_through())
                .child(text);
            cell = cell.child(text_el);
        }

        // The insets are against the cell's padding box, which ends 1 px above the row line and
        // 1 px left of the column line (the cell's own `border_b_1` / `border_r_1`).
        cell = match paint.border {
            CellBorder::None => cell,
            // `CR:626-645`: a 1 px box over pixels `x .. x + w - 2` and `y .. y + 25`: it covers
            // the row line (`rowBorderY = y + 25.5`) and stops left of the column line
            // (`x + w - 1.5`).
            CellBorder::Single => cell.child(
                div()
                    .debug_selector(|| format!("grid-td-border-{row}-{display}"))
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom(ds(-GRID_LINE))
                    .border_1()
                    .border_color(theme.primary),
            ),
            // `CR:716-741`: `strokeRect(left + 1, top + 1, right - left - 2, bottom - top - 2)` at
            // 1.5 px: each edge runs 0.25 .. 1.75 px inside the frame's column / row edges. Drawn
            // per edge cell; a side that is not an edge extends to the cell's edge so the frame's
            // sides join across cells.
            CellBorder::Frame { top, right, bottom, left } => {
                const FRAME: f32 = 1.5;
                const INSET: f32 = 0.25;
                let mut frame = div()
                    .debug_selector(|| format!("grid-td-frame-{row}-{display}"))
                    .absolute()
                    .left(ds(if left { INSET } else { 0. }))
                    .top(ds(if top { INSET } else { 0. }))
                    .right(ds(if right { INSET - GRID_LINE } else { -GRID_LINE }))
                    .bottom(ds(if bottom { INSET - GRID_LINE } else { -GRID_LINE }))
                    .border_color(theme.primary);
                let widths = &mut frame.style().border_widths;
                let edge = |on: bool| Some(ds(if on { FRAME } else { 0. }).into());
                widths.top = edge(top);
                widths.right = edge(right);
                widths.bottom = edge(bottom);
                widths.left = edge(left);
                cell.child(frame)
            }
        };
        if paint.current_match {
            cell = cell.child(div().absolute().inset_0().border_2().border_color(theme.grid.current_search_border));
        }
        if self.data.settings.cell_detail_button {
            cell = cell.on_hover(move_hover(self.grid.clone(), row, actual));
        }
        if detail_button {
            cell = cell.child(cell_detail_button(self.grid.clone(), row, actual, &theme, cx));
        }
        // The frozen-column separator (`CR:700-712`): 2 px over the last 2 px of the last frozen
        // column, when some column scrolls. The insets reach over the cell's own borders.
        let frozen = self.data.columns.frozen();
        if frozen > 0 && display + 1 == frozen && frozen < self.data.columns.visible().len() {
            cell = cell.child(
                div()
                    .debug_selector(|| format!("grid-frozen-separator-{row}"))
                    .absolute()
                    .top_0()
                    .bottom(ds(-GRID_LINE))
                    .right(ds(-GRID_LINE))
                    .w(ds(super::header::FROZEN_SEPARATOR))
                    .bg(theme.grid.frozen_separator),
            );
        }
        cell
    }
}

/// The cell's hover listener: which cell shows the detail button (`onCellMouseenter` /
/// `onCellMouseleave`, `DG:5401-5415`).
fn move_hover(
    grid: Option<WeakEntity<DataGrid>>,
    row: usize,
    actual: usize,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |hovered, _, cx| {
        if let Some(grid) = &grid {
            let _ = grid.update(cx, |grid, cx| grid.set_detail_hover(row, actual, *hovered, cx));
        }
    }
}

/// The cell-detail button (`DG:12741-12749`): `h-5 w-5 rounded bg-background/90 text-muted-foreground
/// shadow-sm ring-1 ring-border hover:text-foreground` with a 12 px `Info` icon. A mouse down on it
/// does not reach the cell (`@mousedown.stop`); the click opens the panel.
fn cell_detail_button(
    grid: Option<WeakEntity<DataGrid>>,
    row: usize,
    actual: usize,
    theme: &DbxTheme,
    cx: &App,
) -> Stateful<Div> {
    let (muted, foreground) = (theme.muted_foreground, theme.foreground);
    let button = div()
        .id("grid-detail-button")
        .debug_selector(|| "grid-detail-button".into())
        .absolute()
        .top(ds((GRID_ROW_HEIGHT - GRID_LINE - DETAIL_BUTTON_SIZE) / 2.))
        .right(ds(DETAIL_BUTTON_EDGE - GRID_LINE))
        .size(ds(DETAIL_BUTTON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(ds(4.))
        .bg(crate::theme::with_opacity(theme.background, 0.9))
        .border_1()
        .border_color(theme.border)
        .shadow_sm()
        .cursor_pointer()
        .text_color(muted)
        .hover(move |style| style.text_color(foreground))
        // `@mousedown.stop` keeps the press from selecting the cell; the panel opens on the press.
        .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            if let Some(grid) = &grid {
                let _ = grid.update(cx, |grid, cx| grid.show_cell_details(row, actual, cx));
            }
        })
        .child(crate::query::result_pane::icon(crate::icons::IconName::Info, 12., muted));
    crate::workspace::with_tooltip(button, true, crate::i18n::t(cx, "grid.cellDetails"))
}

/// `drawBooleanCheckbox` (`CR:251-272`): a 13 px box centred in the cell; checked is a
/// `primary` square with a 2 px tick in `background`, unchecked a 1 px `muted_foreground` frame.
fn boolean_checkbox(checked: bool, theme: &DbxTheme) -> Div {
    let size = BOOLEAN_CHECKBOX_SIZE;
    let tick = theme.background;
    let mut box_el = div().debug_selector(|| "grid-checkbox".into()).size(ds(size)).flex_shrink_0();
    if checked {
        box_el = box_el.bg(theme.primary).child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let origin = bounds.origin;
                    // The tick is drawn in design px, scaled with the box (R1).
                    let at = |x: f32, y: f32| point(origin.x + ds_px(x, window), origin.y + ds_px(y, window));
                    let mut path = PathBuilder::stroke(ds_px(2., window));
                    path.move_to(at(3., size / 2.));
                    path.line_to(at(size / 2. - 0.5, size - 3.5));
                    path.line_to(at(size - 2.5, 3.));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, tick);
                    }
                },
            )
            .size_full(),
        );
    } else {
        box_el = box_el.border_1().border_color(theme.muted_foreground);
    }
    box_el
}

/// The virtualized table element for a result grid state, at the Vue grid's row and header
/// heights, without gpui-component's outer border, fixed-column border or focus ring. Both
/// heights are design px resolved at the current rem (R1), so the body rows, the table's
/// virtualisation and the grid's hit-tests ([`DataGrid::body_viewport`]) agree.
pub fn result_table(state: &Entity<TableState<ResultGridDelegate>>, cx: &App) -> DataTable<ResultGridDelegate> {
    use gpui_kit::component::FocusableExt as _;
    let header_height = state.read(cx).delegate().header_row_height();
    DataTable::new(state)
        .with_size(grid_table_size(cx))
        .header_row_height(ds_px_cx(header_height, cx))
        .bordered(false)
        .fixed_cols_border(false)
        .focus_ring(false)
}

impl TableDelegate for ResultGridDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.row_count()
    }

    /// Called only when the table prepares or refreshes its columns, so the
    /// clone is per column, not per frame.
    fn column(&self, col_ix: usize, _: &App) -> Column {
        self.columns[col_ix].clone()
    }

    fn render_th(&mut self, col_ix: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let size = self.data.settings.font_size;
        let font = self.font(cx);
        // gpui-component insets the header content on the right by 4 px (state.rs:1904-1909);
        // an absolute cell covers its parent's padding box, so it spans the whole column like
        // Vue's `border-r` header cell.
        // `data-grid-header-cell--selected`: `cellSelectedSingle`, `!important` over the hover
        // (`DG:13728-13730`, `DataGridColumnHeader.vue:141-146`).
        let shell = |el: gpui_kit::Div, selected: bool| {
            el.absolute()
                .inset_0()
                .when(selected, |el| el.bg(theme.grid.cell_selected_single))
                .when(!selected, |el| el.bg(theme.grid.header).hover(move |style| style.bg(theme.grid.header_hover)))
                .border_r_1()
                .border_color(theme.border)
        };
        let overlay = self.marks.overlay.clone();
        if col_ix == 0 {
            // `DG:12072-12080`: `#`, centred, muted, semibold header row; a click selects all.
            let selected = overlay.as_ref().is_some_and(|overlay| overlay.all_selected());
            // The dark `--selected` text is `rgb(244, 244, 245)` (`DG:13740-13748`).
            let text = if selected && theme.dark { rgb(0xf4f4f5) } else { theme.muted_foreground };
            let grid = self.grid.clone();
            return shell(grid_text(h_flex(), font, size), selected)
                .debug_selector(|| "grid-th-rownum".into())
                .items_center()
                .justify_center()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text)
                .child("#")
                .id("grid-th-rownum")
                .on_click(move |_: &ClickEvent, _, cx| {
                    if let Some(grid) = &grid {
                        let _ = grid.update(cx, |grid, cx| grid.select_all_cells(cx));
                    }
                })
                .into_any_element();
        }
        let display = col_ix - 1;
        render_header_cell(self.header_cell(display, &theme, cx), self.grid.clone(), &theme, cx)
    }

    /// `TableDelegate::move_column` after a header drag (`stopColumnHeaderDrag` →
    /// `moveVisibleColumnIndex` + `persistColumnOrder`, `useDataGridColumnLayout.ts:721-746`).
    /// Table column 0 is the gutter. The grid applies the move to the column model, saves the
    /// layout and refreshes the table's columns from it (deferred: the table is mid-update).
    fn move_column(&mut self, col_ix: usize, to_ix: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        let (Some(from), to) = (col_ix.checked_sub(1), to_ix.max(1) - 1) else { return };
        let Some(grid) = self.grid.clone() else { return };
        cx.defer(move |cx| {
            let _ = grid.update(cx, |grid, cx| grid.move_display_column(from, to, cx));
        });
    }

    /// The row's own fill (an absolute layer under the cells, so the trailing space right of the
    /// last column gets it too, `CR:435-436`) and its bottom line (`CR:496-500`). The layer also
    /// hides gpui-component's whole-row hover: Vue hovers one cell.
    fn render_tr(&mut self, row_ix: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) -> Stateful<Div> {
        let theme = DbxTheme::get(cx);
        let layer = self.row_layer(row_ix, &theme);
        let mut tr = div().id(("row", row_ix)).relative();
        // The cells draw the bottom line themselves, inside the 26 px row.
        tr.style().border_widths.bottom = Some(px(0.).into());
        tr.child(div().absolute().inset_0().bg(layer).border_b_1().border_color(theme.border))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        // Called only for the rows/columns the virtual list renders.
        self.rendered_cells += 1;
        if col_ix == 0 {
            self.render_gutter(row_ix, cx).into_any_element()
        } else {
            self.render_cell(row_ix, col_ix - 1, cx).into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_session::{CoreSession, WIDE_FIXTURE_SQL};
    use futures::executor::block_on;
    use gpui_kit::component::v_flex;

    fn query(sql: &str) -> Arc<CompactResult> {
        let data_dir = tempfile::tempdir().expect("temp data dir");
        let db_dir = tempfile::tempdir().expect("temp sqlite dir");
        let session =
            CoreSession::open_sqlite(data_dir.path(), &db_dir.path().join("grid.sqlite")).expect("open sqlite");
        let result = block_on(session.execute(sql, 10_000)).expect("query");
        Arc::new(CompactResult::from((*result).clone()))
    }

    #[test]
    fn delegate_counts_match_result() {
        let delegate = ResultGridDelegate::new(query(WIDE_FIXTURE_SQL));

        assert_eq!(delegate.row_count(), 10_000);
        assert_eq!(delegate.column_count(), 20);
        assert_eq!(delegate.column_name(0), "i");
        assert_eq!(delegate.column_name(19), "c19");
        assert_eq!(delegate.cell_text_at(9_999, 0), "10000");
        assert_eq!(delegate.cell_text_at(0, 1), "x".repeat(80).as_str());
    }

    #[test]
    fn delegate_does_not_clone_rows() {
        let result = query(WIDE_FIXTURE_SQL);
        assert_eq!(Arc::strong_count(&result), 1);

        let delegate = ResultGridDelegate::new(result.clone());

        assert_eq!(Arc::strong_count(&result), 2);
        assert!(Arc::ptr_eq(delegate.result(), &result));
    }

    #[test]
    fn delegate_tolerates_ragged_rows_and_missing_types() {
        let delegate = ResultGridDelegate::new(query("SELECT NULL AS n, X'0102' AS b"));

        assert_eq!(delegate.cell_text_at(0, 0), "NULL");
        // SQLite query results carry no column types, so Vue shows the raw hex.
        assert_eq!(delegate.cell_text_at(0, 1), "0x0102");
        assert_eq!(delegate.cell_text_at(5, 9), "");
    }

    #[test]
    fn table_size_matches_vue_row_height() {
        assert_eq!(GRID_TABLE_SIZE.table_row_height(), px(GRID_ROW_HEIGHT));
    }

    #[test]
    fn gutter_is_column_zero_and_widths_come_from_the_content() {
        let delegate = ResultGridDelegate::new(query("SELECT 1 AS a, 'abcdefghijklmnopqrstuvwxyz' AS b"));
        let app_free = &delegate.columns;
        assert_eq!(app_free[0].key.as_ref(), "rownum");
        assert_eq!(app_free[0].width, px(48.));
        // No more fixed 160 px: each column follows `calculateDataGridColumnWidth`.
        assert!(app_free.iter().skip(1).all(|column| column.width >= px(super::super::widths::COL_MIN_WIDTH)));
        assert_ne!(app_free[1].width, app_free[2].width);
    }

    #[test]
    fn compositing_and_fills_follow_the_canvas_order() {
        let light = DbxTheme::light();
        assert_eq!(row_fill(&light, 0, false, false), light.background);
        assert_eq!(row_fill(&light, 1, false, false), light.grid.striped_row);
        assert_eq!(row_fill(&light, 1, true, false), light.grid.active_row);
        assert_eq!(row_fill(&light, 1, true, true), light.grid.cell_selected);
        assert_eq!(gutter_fill(&light, true, true, true), light.grid.row_number_selected);
        assert_eq!(gutter_fill(&light, false, true, true), light.grid.row_number_active);
        assert_eq!(gutter_fill(&light, false, false, true), light.grid.cell_selected);
        assert_eq!(gutter_fill(&light, false, false, false), light.grid.row_number);
        let opaque = Rgba { r: 1., g: 0., b: 0., a: 1. };
        assert_eq!(over(opaque, light.background), opaque);
        let half = Rgba { r: 0., g: 0., b: 0., a: 0.5 };
        let mixed = over(half, Rgba { r: 1., g: 1., b: 1., a: 1. });
        assert!((mixed.r - 0.5).abs() < 1e-6 && mixed.a == 1.);
    }

    #[test]
    fn boolean_columns_and_cells_follow_vue() {
        assert!(is_boolean_column_type(Some(" BOOL "), None));
        assert!(is_boolean_column_type(Some("bit"), Some(DatabaseType::SqlServer)));
        assert!(is_boolean_column_type(Some("bit(1)"), Some(DatabaseType::Mysql)));
        assert!(!is_boolean_column_type(Some("bit"), Some(DatabaseType::Postgres)));
        assert!(!is_boolean_column_type(None, None));
        assert_eq!(boolean_cell(CellRef::Null), Some(None));
        assert_eq!(boolean_cell(CellRef::Number("0")), Some(Some(false)));
        assert_eq!(boolean_cell(CellRef::Str(" Yes ")), Some(Some(true)));
        assert_eq!(boolean_cell(CellRef::Str("maybe")), None);
    }

    struct GridHarness(Entity<TableState<ResultGridDelegate>>);

    impl gpui_kit::Render for GridHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            gpui_kit::div().size_full().child(result_table(&self.0, cx))
        }
    }

    /// Mounts a grid over `delegate` and returns the first header cell's height.
    fn header_cell_px(cx: &mut gpui_kit::TestAppContext, delegate: ResultGridDelegate) -> gpui_kit::Pixels {
        use gpui_kit::AppContext as _;
        cx.update(gpui_kit::component::init);
        let window = cx.add_window(move |window, cx| {
            let state = cx.new(|cx| TableState::new(delegate, window, cx));
            let harness = cx.new(|_| GridHarness(state));
            gpui_kit::component::Root::new(harness, window, cx)
        });
        let mut cx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        cx.debug_bounds("grid-th-0").expect("header cell").size.height
    }

    /// Grid text next to a plain 13 px element and an element at the inherited size.
    struct TextProbe;

    impl gpui_kit::Render for TextProbe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let probe = |id: &'static str| div().debug_selector(move || id.into()).child("0123456789");
            v_flex()
                .child(grid_text(probe("grid"), grid_font(cx), GRID_FONT_SIZE))
                .child(probe("px13").font(grid_font(cx)).text_size(px(13.)))
                .child(probe("inherited").font(grid_font(cx)))
        }
    }

    /// R1: under the DBX theme the window rem is 16 px, and grid cells and header names
    /// (both drawn through `grid_text`) stay at DataGrid.vue's 13 px.
    #[gpui_kit::test]
    fn grid_text_is_13px_under_the_16px_rem(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::AppContext as _;
        cx.update(gpui_kit::component::init);
        let window = cx.add_window(|window, cx| {
            crate::theme::apply(window, cx);
            let probe = cx.new(|_| TextProbe);
            gpui_kit::component::Root::new(probe, window, cx)
        });
        let mut cx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(gpui_kit::size(px(800.), px(600.)));
        assert_eq!(cx.update(|window, _| window.rem_size()), px(16.));
        let bounds = |cx: &mut gpui_kit::VisualTestContext, id: &'static str| cx.debug_bounds(id).expect(id).size;
        let (grid, px13, inherited) = (bounds(&mut cx, "grid"), bounds(&mut cx, "px13"), bounds(&mut cx, "inherited"));
        assert_eq!(grid.height, px13.height);
        assert!(grid.height < inherited.height, "{grid:?} vs {inherited:?}");
    }

    fn defaults() -> GridSettings {
        GridSettings::from_view(&EditorSettingsView::defaults())
    }

    fn typed(types: &[&str]) -> Arc<CompactResult> {
        let mut result = Arc::try_unwrap(query("SELECT 1 AS a, 2 AS b")).unwrap_or_else(|_| panic!("shared result"));
        result.column_types = types.iter().map(|t| t.to_string()).collect();
        Arc::new(result)
    }

    /// DataGridColumnHeader.vue: `py-1.5` (12) + name `leading-4` (16) = 28.
    #[gpui_kit::test]
    fn grid_header_name_only_is_28px(cx: &mut gpui_kit::TestAppContext) {
        // SQLite results carry no column types, so no type line is reserved.
        let delegate = ResultGridDelegate::new(query("SELECT 1 AS a, 2 AS b"));
        assert_eq!(delegate.header_row_height(), 29.);
        assert_eq!(header_cell_px(cx, delegate), px(28.));
    }

    /// Name + type line (`h-3`) = 40.
    #[gpui_kit::test]
    fn grid_header_with_type_line_is_40px(cx: &mut gpui_kit::TestAppContext) {
        // One typed column reserves the line for all columns.
        let delegate = ResultGridDelegate::new(typed(&["character varying", ""]));
        assert_eq!(delegate.header_row_height(), 41.);
        assert_eq!(header_cell_px(cx, delegate), px(40.));
    }

    /// Name + type + comment line = 52 once a comment exists.
    #[gpui_kit::test]
    fn grid_header_with_type_and_comment_lines_is_52px(cx: &mut gpui_kit::TestAppContext) {
        let meta = HeaderMeta { comments: vec![String::new(), "the b column".into()], ..HeaderMeta::default() };
        let delegate = ResultGridDelegate::with_settings(typed(&["int", "int"]), defaults(), Some(meta));
        assert_eq!(delegate.header_row_height(), 53.);
        assert_eq!(header_cell_px(cx, delegate), px(52.));
    }

    #[test]
    fn header_lines_follow_settings_and_content() {
        let mut off = defaults();
        (off.show_types, off.show_comments) = (false, false);
        let meta = HeaderMeta { comments: vec!["c".into()], ..HeaderMeta::default() };
        assert_eq!(ResultGridDelegate::with_settings(typed(&["int", "int"]), off, Some(meta)).header_row_height(), 29.);
        assert!(reserve_header_line(true, ["", " ", "x"]));
        assert!(!reserve_header_line(true, ["", " "]));
        assert!(!reserve_header_line(false, ["x"]));
        assert_eq!((header_cell_height(false, false), header_cell_height(true, false)), (28., 40.));
        assert_eq!(header_cell_height(true, true), 52.);
    }

    #[test]
    fn header_type_text_follows_vue_rules() {
        assert_eq!(header_type_text(Some(" Character Varying ")), "varchar");
        assert_eq!(header_type_text(Some("timestamp without time zone")), "timestamp");
        assert_eq!(header_type_text(Some("INTEGER")), "int");
        assert_eq!(header_type_text(Some("enum('a','b')")), "enum");
        assert_eq!(header_type_text(Some("varchar(20)")), "varchar(20)");
        assert_eq!((header_type_text(Some("  ")), header_type_text(None)), (String::new(), String::new()));
    }

    /// `monospace` is the same face in the grid as in the font selects (`fonts::font_stack_to_family`):
    /// one WKWebView resolves both in Vue.
    #[gpui_kit::test]
    fn grid_generic_families_match_font_selects(cx: &mut gpui_kit::TestAppContext) {
        let stored = serde_json::json!({ "tableFontFamily": "'Nope', monospace" });
        let view = EditorSettingsView::from_stored(Some(&stored), crate::settings::editor::Platform::Mac);
        let settings = GridSettings::from_view(&view);
        cx.update(|cx| {
            let font = grid_cell_font(&settings, cx);
            assert_eq!(font.family.as_ref(), "Nope");
            let fallbacks = font.fallbacks.expect("fallbacks");
            assert_eq!(fallbacks.fallback_list(), ["Courier".to_string()]);
        });
    }
}
