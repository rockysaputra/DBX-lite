//! The read-only cell detail panel: `DataGridCellDetailPanel.vue` ("CP"), its header
//! `DataGridCellDetailHeader.vue` ("CH"), the hex tab `DataGridCellDetailHexViewer.vue` and the
//! model `dataGridDetail.ts` ("DD"), docked as `DataGrid.vue` lays it out ("DG").
//!
//! Read-only subset: Edit, Value editor, the temporal editor, diff, import, download, the image and
//! geometry previews, the three detail dialogs and Copy SQL condition belong to P2.6 or later
//! (`docs/gpui/parity-gaps.md`).

use crate::workspace::metrics::{ds, rem_scale};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, AnyElement, ClickEvent, Context, SharedString, Window};
use serde_json::Value;

use super::cell_text::{decode_hex, is_binary_column_type, is_hex_body, js_number_text, strip_hex_prefix};
use super::compact::{CellRef, CompactResult};
use super::data_grid::DataGrid;
use super::delegate::{grid_cell_font, grid_text};
use super::header::copy_text;
use super::selection::{CellPos, Mods};
use super::settings::update_grid_setting;
use super::type_kind::resolve_type_kind;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::icon;
use crate::settings::editor::EditorSettingsView;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

/// `CELL_DETAIL_VALUE_PREVIEW_MAX_LENGTH` (`DD:7`).
pub const PREVIEW_MAX: usize = 12_000;
/// `CELL_DETAIL_JSON_FORMAT_MAX_LENGTH` (`cellDetailPresentation.ts:6`).
pub const JSON_FORMAT_MAX: usize = 50_000;
/// `CELL_DETAIL_PANEL_MIN_HEIGHT` / `_MIN_WIDTH` / `_MAX_HEIGHT` / `DRAWER_MAX_WIDTH` (`DG:10028-10035`).
pub const PANEL_MIN_HEIGHT: f32 = 180.;
pub const PANEL_MIN_WIDTH: f32 = 260.;
pub const PANEL_MAX_HEIGHT: f32 = 520.;
pub const PANEL_MAX_WIDTH: f32 = 900.;
/// `CELL_DETAIL_TABLE_MIN_VISIBLE_HEIGHT` = `ceil(28 + 26 * 1.5 + 10)` (`DG:10034`): what the table keeps
/// when the bottom panel is tall.
pub const TABLE_MIN_VISIBLE_HEIGHT: f32 = 77.;
/// The default `cellDetailDrawerWidth` (`settingsStore.ts:1075`).
pub const DEFAULT_PANEL_SIZE: f32 = 380.;
/// The panel header, `h-9` (`CH:36`).
pub const HEADER_HEIGHT: f32 = 36.;

/// `cellDetailPanelLayout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelLayout {
    Bottom,
    Right,
}

impl PanelLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            PanelLayout::Bottom => "bottom",
            PanelLayout::Right => "right",
        }
    }
}

/// `clampCellDetailPanelSize` (`DG:10037-10041`).
pub fn clamp_panel_size(value: f32, layout: PanelLayout) -> f32 {
    let (min, max) = match layout {
        PanelLayout::Bottom => (PANEL_MIN_HEIGHT, PANEL_MAX_HEIGHT),
        PanelLayout::Right => (PANEL_MIN_WIDTH, PANEL_MAX_WIDTH),
    };
    value.clamp(min, max)
}

/// The panel's tab (`activeCellDetailTab`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailTab {
    #[default]
    Details,
    HexViewer,
}

/// Which cell the panel shows and its tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetailState {
    /// `detailCell` as (display row, result column); `showCellDetail` is its presence.
    pub target: Option<(usize, usize)>,
    pub tab: DetailTab,
}

pub use crate::widgets::hex_viewer::HexRow;

/// `buildBinaryHexViewRows`: 16 bytes a row, upper-case hex, `.` for non-printable ASCII (R6: the
/// row builder is `widgets::hex_viewer::hex_row`).
pub fn hex_rows(bytes: &[u8]) -> Vec<HexRow> {
    (0..crate::widgets::hex_viewer::hex_row_count(bytes.len()))
        .filter_map(|ix| crate::widgets::hex_viewer::hex_row(bytes, ix))
        .collect()
}

/// `parseBinaryCellBytes` for a string value: `0x…` / `\x…` hex (also the repeated `\x01\x02`
/// escapes), or bare hex in a binary-typed column. `None` for anything else, and for a value the
/// backend cut (`…` suffix).
pub fn parse_binary_bytes(text: &str, column_type: &str) -> Option<Vec<u8>> {
    let trimmed = text.trim();
    let even = |digits: &str| {
        let count = digits.chars().filter(|ch| !ch.is_whitespace()).count();
        (is_hex_body(digits) && count % 2 == 0).then(|| decode_hex(digits))
    };
    if let Some(digits) = strip_hex_prefix(trimmed) {
        if digits.contains("\\x") {
            return even(&digits.replace("\\x", ""));
        }
        return even(digits);
    }
    if is_binary_column_type(column_type.trim()) && !trimmed.is_empty() {
        return even(trimmed);
    }
    None
}

/// `formatJsonText` for a string cell (`DD:93`, `cellDetailPresentation.ts:91-100`): only a value
/// that starts with `{` or `[`, at most 50 000 characters, that parses.
pub fn format_json(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    if trimmed.chars().count() > JSON_FORMAT_MAX {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    serde_json::to_string_pretty(&value).ok()
}

/// `displayCellValue` for the detail's raw text: the value as typed, not capped or cut to a line.
fn raw_text(cell: CellRef<'_>) -> String {
    match cell {
        CellRef::Null => String::new(),
        CellRef::Bool(value) => value.to_string(),
        CellRef::Number(_) => match cell.to_value() {
            Value::Number(number) => js_number_text(&number),
            other => other.to_string(),
        },
        CellRef::Str(text) | CellRef::Json(text) => text.to_owned(),
    }
}

/// `DataGridCellDetail` (`DD:9-29`), read-only fields only.
#[derive(Clone, Debug, PartialEq)]
pub struct CellDetail {
    /// `rowIndex + 1` (the display row, not the page offset).
    pub row_number: usize,
    pub col: usize,
    pub column: String,
    /// `detailColumnType`: the table-metadata type, else the result type; empty when none.
    pub column_type: String,
    pub comment: String,
    pub is_null: bool,
    /// `rawValue.length` (UTF-16 units); 0 for NULL.
    pub length: usize,
    pub raw: String,
    /// `previewText(rawValue)`: the first 12 000 characters.
    pub preview: String,
    pub preview_truncated: bool,
    /// `formattedJson`: the pretty text of a string cell holding a JSON container.
    pub formatted_json: Option<String>,
    /// `parseBinaryCellBytes` of a binary-typed column (the Hex Viewer tab).
    pub bytes: Option<Vec<u8>>,
}

/// `buildDataGridCellDetail` (`DD:84-135`) over result row `result_row`, shown at `display_row`.
pub fn build_detail(
    result: &CompactResult,
    result_row: usize,
    display_row: usize,
    col: usize,
    column_type: Option<&str>,
    comment: Option<&str>,
) -> Option<CellDetail> {
    let column = result.columns.get(col)?.clone();
    let cell = result.rows.cell(result_row, col).unwrap_or(CellRef::Null);
    let is_null = matches!(cell, CellRef::Null);
    let raw = raw_text(cell);
    let formatted_json = match cell {
        CellRef::Str(text) => format_json(text),
        _ => None,
    };
    let column_type = column_type.map(str::trim).unwrap_or_default();
    let bytes = match cell {
        CellRef::Str(text) if is_binary_column_type(column_type) => parse_binary_bytes(text, column_type),
        _ => None,
    };
    let preview: String = raw.chars().take(PREVIEW_MAX).collect();
    Some(CellDetail {
        row_number: display_row + 1,
        col,
        column,
        column_type: column_type.to_owned(),
        comment: comment.unwrap_or_default().to_owned(),
        is_null,
        length: if is_null { 0 } else { raw.encode_utf16().count() },
        preview_truncated: preview.len() < raw.len(),
        preview,
        raw,
        formatted_json,
        bytes,
    })
}

/// A flat 20 x 20 icon button of the panel (`Button variant="ghost" size="icon" class="h-5 w-5"`).
fn icon_button(
    id: &'static str,
    name: IconName,
    title: Option<SharedString>,
    enabled: bool,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let hover = with_opacity(theme.accent, 1.);
    let button = div()
        .id(id)
        .debug_selector(move || id.into())
        .size(ds(20.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(ds(6.))
        .text_color(theme.foreground)
        .when(!enabled, |button| button.opacity(0.4))
        .when(enabled, |button| button.cursor_pointer().hover(move |style| style.bg(hover)).on_click(on_click))
        .child(icon(name, 12., theme.foreground));
    match title {
        Some(title) => with_tooltip(button, enabled, title).into_any_element(),
        None => button.into_any_element(),
    }
}

/// `text-xs` text button of the panel footer / value row (`Button variant="ghost" size="sm"`).
fn text_button(
    id: &'static str,
    name: IconName,
    label: SharedString,
    height: f32,
    enabled: bool,
    active: bool,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let hover = theme.accent;
    div()
        .id(id)
        .debug_selector(move || id.into())
        .h(ds(height))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(ds(if height < 24. { 4. } else { 8. }))
        .px(ds(if height < 24. { 6. } else { 8. }))
        .rounded(ds(6.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .text_color(theme.foreground)
        .when(active, |button| button.bg(theme.secondary))
        .when(!enabled, |button| button.opacity(0.5))
        .when(enabled, |button| button.cursor_pointer().hover(move |style| style.bg(hover)).on_click(on_click))
        .child(icon(name, 12., theme.foreground))
        .child(label)
        .into_any_element()
}

impl DataGrid {
    /// `cellDetailPanelLayout`.
    pub fn detail_layout(&self, cx: &gpui_kit::App) -> PanelLayout {
        let layout = cx
            .try_global::<EditorSettingsView>()
            .and_then(|view| view.get("cellDetailPanelLayout").and_then(Value::as_str).map(str::to_owned));
        if layout.as_deref() == Some("right") {
            PanelLayout::Right
        } else {
            PanelLayout::Bottom
        }
    }

    /// `cellDetailDrawerWidth` (the panel's height too, `detailPanelHeight`), clamped for the layout.
    pub fn detail_size(&self, cx: &gpui_kit::App) -> f32 {
        let stored = cx
            .try_global::<EditorSettingsView>()
            .and_then(|view| view.get("cellDetailDrawerWidth").and_then(Value::as_f64))
            .map_or(DEFAULT_PANEL_SIZE, |value| value as f32);
        clamp_panel_size(stored, self.detail_layout(cx))
    }

    fn detail_flag(&self, key: &str, cx: &gpui_kit::App) -> bool {
        cx.try_global::<EditorSettingsView>().and_then(|view| view.get(key).and_then(Value::as_bool)).unwrap_or(false)
    }

    /// `showCellDetail && activeCellDetail`: the panel is on screen.
    pub fn detail_open(&self) -> bool {
        self.detail.target.is_some_and(|(row, col)| row < self.display_rows() && col < self.data.result.columns.len())
    }

    /// The cell the panel shows, as (display row, result column).
    pub fn detail_target(&self) -> Option<(usize, usize)> {
        self.detail.target.filter(|_| self.detail_open())
    }

    pub fn detail_tab(&self) -> DetailTab {
        self.detail.tab
    }

    /// `activeCellDetail`.
    pub fn cell_detail(&self) -> Option<CellDetail> {
        let (row, col) = self.detail_target()?;
        let data = &self.data;
        let column_type = self.detail_column_type(col);
        let comment = data.tooltip_comments.get(col).and_then(|comment| comment.as_deref());
        let mut detail = build_detail(&data.result, data.data_row(row), row, col, column_type.as_deref(), comment)?;
        if let Some(value) = self.mongo_marker(row, col) {
            // `gridDetailRawValue` / `gridDetailIsNullValue` (`DG:5535-5539`): the panel shows the display text, never
            // the sentinel.
            let null = value.as_str() == Some(crate::document::values::GRID_NULL);
            let shown = crate::document::values::grid_display_text(&value).unwrap_or_default();
            detail.is_null = null;
            detail.raw = if null { String::new() } else { shown };
            detail.length = if null { 0 } else { detail.raw.encode_utf16().count() };
            detail.preview = detail.raw.chars().take(PREVIEW_MAX).collect();
            detail.preview_truncated = detail.preview.len() < detail.raw.len();
            detail.formatted_json = None;
        }
        Some(detail)
    }

    /// The cell value when it is one of the Mongo grid's markers (the NULL sentinel or an escaped string).
    fn mongo_marker(&self, display_row: usize, col: usize) -> Option<Value> {
        if !self.data.mongo {
            return None;
        }
        match self.data.result.rows.cell(self.data.data_row(display_row), col)? {
            CellRef::Str(text) if text.starts_with('\0') => Some(Value::String(text.to_owned())),
            _ => None,
        }
    }

    /// `showCellDetailsForVisibleCell` (`DG:7678-7683`): selects the cell and opens the panel on it.
    pub fn show_cell_details(&mut self, display_row: usize, actual_col: usize, cx: &mut Context<Self>) {
        if let Some(visible) = self.data.columns.visible().iter().position(|col| *col == actual_col) {
            self.update_selection(cx, |sel| {
                sel.clear();
                sel.click_cell(CellPos::new(display_row, visible), Mods::default());
            });
        }
        self.detail = DetailState { target: Some((display_row, actual_col)), tab: DetailTab::Details };
        self.sync_detail_marks(cx);
    }

    /// Column Details from the header menu: the panel on that column, at the selected row (the
    /// first one without a selection). Vue opens a dialog with every row's value (parity gap).
    pub fn open_column_details(&mut self, actual_col: usize, cx: &mut Context<Self>) {
        if self.display_rows() == 0 || actual_col >= self.data.result.columns.len() {
            return;
        }
        let row = self.selection.borrow().active().map_or(0, |cell| cell.row).min(self.display_rows() - 1);
        self.detail = DetailState { target: Some((row, actual_col)), tab: DetailTab::Details };
        self.sync_detail_marks(cx);
    }

    /// `closeCellDetails` (`DG:5932-5936`).
    pub fn close_cell_details(&mut self, cx: &mut Context<Self>) {
        if self.detail.target.take().is_some() {
            self.detail.tab = DetailTab::Details;
            self.sync_detail_marks(cx);
        }
    }

    /// `activeCellDetailTab`.
    pub fn set_detail_tab(&mut self, tab: DetailTab, cx: &mut Context<Self>) {
        self.detail.tab = tab;
        cx.notify();
    }

    /// `toggleCellDetailPanelLayout` (`DG:10249-10257`).
    pub fn toggle_detail_layout(&mut self, cx: &mut Context<Self>) {
        let next = match self.detail_layout(cx) {
            PanelLayout::Bottom => PanelLayout::Right,
            PanelLayout::Right => PanelLayout::Bottom,
        };
        let size = clamp_panel_size(self.detail_size(cx), next);
        if next == PanelLayout::Right {
            update_grid_setting("cellDetailDrawerWidth", Value::from(size as f64), cx);
        }
        update_grid_setting("cellDetailPanelLayout", Value::from(next.as_str()), cx);
        cx.notify();
    }

    /// `toggleCellDetailMetadataCollapsed` (`DG:5971-5975`).
    pub fn toggle_detail_metadata(&mut self, cx: &mut Context<Self>) {
        let collapsed = self.detail_flag("cellDetailMetadataCollapsed", cx);
        update_grid_setting("cellDetailMetadataCollapsed", Value::from(!collapsed), cx);
        cx.notify();
    }

    /// `toggleCellDetailJsonFormatted` (`DG:5965-5969`).
    pub fn toggle_detail_json_formatted(&mut self, cx: &mut Context<Self>) {
        let on = self.detail_flag("cellDetailJsonFormatted", cx);
        update_grid_setting("cellDetailJsonFormatted", Value::from(!on), cx);
        cx.notify();
    }

    /// `copyDetailCurrentValue`: the full raw value.
    pub fn copy_detail_value(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = self.cell_detail() {
            // `detailClipboardText` (`DG:8955-8959`).
            let editor = self
                .detail_target()
                .and_then(|(row, col)| self.mongo_marker(row, col))
                .and_then(|value| crate::document::values::grid_editor_text(&value));
            copy_text(editor.unwrap_or(detail.raw), cx);
        }
    }

    /// `copyDetailColumnName`.
    pub fn copy_detail_column_name(&mut self, cx: &mut Context<Self>) {
        if let Some(detail) = self.cell_detail() {
            copy_text(detail.column, cx);
        }
    }

    /// `onCellMouseenter` / `onCellMouseleave` (`DG:5401-5415`): where the detail button shows.
    pub fn set_detail_hover(&mut self, display_row: usize, actual_col: usize, hovered: bool, cx: &mut Context<Self>) {
        let cell = (display_row, actual_col);
        let current = self.table.read(cx).delegate().marks.detail_hover;
        let next = if hovered {
            Some(cell)
        } else if current == Some(cell) {
            None
        } else {
            return;
        };
        if next != current {
            self.update_marks(cx, |marks| marks.detail_hover = next);
        }
    }

    /// The painted marks follow the panel's cell (`cellDetailButtonVisible`, `DG:5432-5435`).
    pub(super) fn sync_detail_marks(&mut self, cx: &mut Context<Self>) {
        let pinned = self.detail_target();
        self.update_marks(cx, |marks| marks.detail_pinned = pinned);
        cx.notify();
    }

    // ------------------------------------------------------------------ layout

    /// The content area (`DG:11773-13167`): the table column (with the search bar over it) and the
    /// cell detail panel, below it or at its right (`contentGridStyle`, `DG:10228-10247`).
    pub(super) fn render_content_area(
        &mut self,
        window: &Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let detail = self.cell_detail();
        let layout = self.detail_layout(cx);
        let search_bar = self.render_search_bar(theme, cx);
        let table = div()
            .id("grid-table-column")
            .debug_selector(|| "grid-table-column".into())
            .relative()
            .flex_1()
            .min_w_0()
            .min_h(ds(if detail.is_some() && layout == PanelLayout::Bottom { TABLE_MIN_VISIBLE_HEIGHT } else { 0. }))
            .overflow_hidden()
            .child(self.render_body_or_success(cx))
            .children(search_bar);
        let area = div()
            .id("grid-content")
            .debug_selector(|| "grid-content".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .flex()
            .overflow_hidden();
        let Some(detail) = detail else {
            return area.child(table).into_any_element();
        };
        let size = self.detail_size(cx);
        let panel = self.render_detail_panel(detail, layout, theme, cx);
        match layout {
            PanelLayout::Bottom => {
                // `minmax(0, min(height, 70vh, 520px, 100% - table minimum))`.
                // Design px (R1): `70vh` of the zoomed viewport.
                let viewport = f32::from(window.viewport_size().height) / rem_scale(cx);
                let height = size.min(viewport * 0.7).min(PANEL_MAX_HEIGHT);
                area.flex_col().child(table).child(panel.h(ds(height)).w_full().border_t_1()).into_any_element()
            }
            PanelLayout::Right => {
                area.child(table).child(panel.w(ds(size)).max_w_full().h_full().border_l_1()).into_any_element()
            }
        }
    }

    /// `DataGridCellDetailHeader.vue` + `DataGridCellDetailPanel.vue`.
    fn render_detail_panel(
        &mut self,
        detail: CellDetail,
        layout: PanelLayout,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let bottom = layout == PanelLayout::Bottom;
        let collapsed = self.detail_flag("cellDetailMetadataCollapsed", cx);
        let tab = if self.detail.tab == DetailTab::HexViewer && detail.bytes.is_some() {
            DetailTab::HexViewer
        } else {
            DetailTab::Details
        };
        let header = self.render_detail_header(&detail, bottom, collapsed, tab, theme, cx);
        let content = match tab {
            DetailTab::Details => self.render_detail_details(&detail, bottom, collapsed, theme, cx),
            DetailTab::HexViewer => self.render_detail_hex(&detail, theme, cx),
        };
        v_flex()
            .id("grid-cell-detail")
            .debug_selector(|| "grid-cell-detail".into())
            .relative()
            .flex_shrink(1.)
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            .border_color(theme.border)
            .child(header)
            .child(content)
    }

    /// `DataGridCellDetailHeader.vue`: `h-9 gap-2 border-b bg-muted/20 px-3`.
    fn render_detail_header(
        &mut self,
        detail: &CellDetail,
        bottom: bool,
        collapsed: bool,
        tab: DetailTab,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab_button = |id: &'static str, label: SharedString, this_tab: DetailTab, cx: &mut Context<Self>| {
            let active = tab == this_tab;
            div()
                .id(id)
                .debug_selector(move || id.into())
                .h(ds(24.))
                .flex_1()
                .flex_shrink_0()
                .px_2()
                .flex()
                .items_center()
                .justify_center()
                .rounded(ds(6.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .whitespace_nowrap()
                .cursor_pointer()
                .when(active, |button| button.bg(theme.background).text_color(theme.foreground).shadow_sm())
                .when(!active, |button| button.text_color(theme.muted_foreground))
                .on_click(cx.listener(move |this, _, _, cx| this.set_detail_tab(this_tab, cx)))
                .child(label)
        };
        let tabs = h_flex()
            .h(ds(28.))
            .p(ds(2.))
            .min_w_0()
            .flex_1()
            .rounded(ds(8.))
            .bg(theme.muted)
            .child(tab_button("grid-detail-tab-details", t(cx, "grid.cellDetails"), DetailTab::Details, cx))
            .children(
                detail
                    .bytes
                    .is_some()
                    .then(|| tab_button("grid-detail-tab-hex", t(cx, "grid.hexViewer"), DetailTab::HexViewer, cx)),
            );
        let collapse_title =
            t(cx, if collapsed { "grid.expandCellDetailMetadata" } else { "grid.collapseCellDetailMetadata" });
        let layout_title = t(cx, if bottom { "grid.cellDetailLayoutRight" } else { "grid.cellDetailLayoutBottom" });
        h_flex()
            .id("grid-detail-header")
            .debug_selector(|| "grid-detail-header".into())
            .h(ds(HEADER_HEIGHT))
            .flex_shrink_0()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_3()
            .overflow_hidden()
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .child(icon_button(
                "grid-detail-collapse",
                if collapsed { IconName::ChevronRight } else { IconName::ChevronDown },
                Some(collapse_title),
                true,
                theme,
                cx.listener(|this, _, _, cx| this.toggle_detail_metadata(cx)),
            ))
            .child(tabs)
            .child(
                h_flex()
                    .ml_auto()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .child(icon_button(
                        "grid-detail-layout",
                        if bottom { IconName::PanelRight } else { IconName::PanelBottom },
                        Some(layout_title),
                        true,
                        theme,
                        cx.listener(|this, _, _, cx| this.toggle_detail_layout(cx)),
                    ))
                    // The three dialogs are later (parity-gaps "Cell, row and column detail dialogs").
                    .child(icon_button("grid-detail-open-cell", IconName::Maximize2, None, false, theme, |_, _, _| {}))
                    .child(icon_button("grid-detail-open-row", IconName::ListTree, None, false, theme, |_, _, _| {}))
                    .child(icon_button(
                        "grid-detail-open-column",
                        IconName::TableProperties,
                        None,
                        false,
                        theme,
                        |_, _, _| {},
                    ))
                    .child(icon_button(
                        "grid-detail-close",
                        IconName::X,
                        None,
                        true,
                        theme,
                        cx.listener(|this, _, _, cx| this.close_cell_details(cx)),
                    )),
            )
            .into_any_element()
    }

    /// The Details tab (`CP:127-263`).
    fn render_detail_details(
        &mut self,
        detail: &CellDetail,
        bottom: bool,
        collapsed: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let settings = self.data.settings.clone();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let kind = resolve_type_kind(Some(detail.column_type.as_str()).filter(|ty| !ty.is_empty()), self.db_type());
        // `typeColorClass(detail.type)`, `text-muted-foreground` without a type.
        let type_color = if detail.column_type.is_empty() {
            muted
        } else {
            settings
                .type_colors
                .and_then(|scheme| scheme.color(kind))
                .unwrap_or_else(|| theme.grid.type_color(kind, muted))
        };
        let label = |text: SharedString| div().text_color(muted).child(text);
        let field =
            |title: SharedString, value: AnyElement| v_flex().gap_1().min_w_0().child(label(title)).child(value);
        let type_text = if detail.column_type.is_empty() { "-".to_owned() } else { detail.column_type.clone() };
        let null_text = if detail.is_null { "true" } else { "false" };
        let comment_text =
            if detail.comment.is_empty() { t(cx, "grid.noComment").to_string() } else { detail.comment.clone() };

        let metadata = (!collapsed).then(|| {
            if bottom {
                // `grid-cols-[minmax(180px,1.6fr)_repeat(4,minmax(74px,0.55fr))_minmax(160px,1fr)] gap-3
                // rounded border bg-muted/20 p-2`.
                h_flex()
                    .id("grid-detail-metadata")
                    .gap_3()
                    .p_2()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .child(
                        field(
                            t(cx, "grid.columnName"),
                            div()
                                .truncate()
                                .font_weight(gpui_kit::FontWeight::MEDIUM)
                                .child(detail.column.clone())
                                .into_any_element(),
                        )
                        .flex_1()
                        .min_w(ds(180.)),
                    )
                    .child(
                        field(t(cx, "grid.rowNumber"), div().child(detail.row_number.to_string()).into_any_element())
                            .min_w(ds(74.)),
                    )
                    .child(
                        field(
                            t(cx, "grid.columnType"),
                            div().truncate().text_color(type_color).child(type_text.clone()).into_any_element(),
                        )
                        .min_w(ds(74.)),
                    )
                    .child(field(t(cx, "grid.nullValue"), div().child(null_text).into_any_element()).min_w(ds(74.)))
                    .child(
                        field(t(cx, "grid.valueLength"), div().child(detail.length.to_string()).into_any_element())
                            .min_w(ds(74.)),
                    )
                    .child(
                        field(
                            t(cx, "grid.columnComment"),
                            div().truncate().child(comment_text.clone()).into_any_element(),
                        )
                        .flex_1()
                        .min_w(ds(160.)),
                    )
                    .into_any_element()
            } else {
                v_flex()
                    .id("grid-detail-metadata")
                    .gap_3()
                    .child(field(
                        t(cx, "grid.columnName"),
                        div().font_weight(gpui_kit::FontWeight::MEDIUM).child(detail.column.clone()).into_any_element(),
                    ))
                    .child(
                        h_flex()
                            .gap_3()
                            .child(
                                field(
                                    t(cx, "grid.rowNumber"),
                                    div().child(detail.row_number.to_string()).into_any_element(),
                                )
                                .flex_1(),
                            )
                            .child(
                                field(
                                    t(cx, "grid.columnType"),
                                    div().text_color(type_color).child(type_text.clone()).into_any_element(),
                                )
                                .flex_1(),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .child(field(t(cx, "grid.nullValue"), div().child(null_text).into_any_element()).flex_1())
                            .child(
                                field(
                                    t(cx, "grid.valueLength"),
                                    div().child(detail.length.to_string()).into_any_element(),
                                )
                                .flex_1(),
                            ),
                    )
                    .child(field(t(cx, "grid.columnComment"), div().child(comment_text.clone()).into_any_element()))
                    .into_any_element()
            }
        });

        // The value: the pretty JSON when the cell holds a JSON container (`CP:196-205`), else the raw
        // text (`presentedValuePreview`, `CP:75`).
        let json_on = self.detail_flag("cellDetailJsonFormatted", cx);
        let shown = detail.formatted_json.clone().unwrap_or_else(|| detail.preview.clone());
        let font = grid_cell_font(&settings, cx);
        let value_box = grid_text(div(), font, 12.)
            .id("grid-detail-value")
            .debug_selector(|| "grid-detail-value".into())
            .w_full()
            .p_2()
            .rounded(ds(4.))
            .border_1()
            .border_color(border)
            .bg(with_opacity(theme.muted, 0.2))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .child(shown);
        let value_buttons = h_flex()
            .min_w_0()
            .flex_1()
            .items_center()
            .justify_end()
            .gap_1()
            .children(detail.formatted_json.is_some().then(|| {
                text_button(
                    "grid-detail-json",
                    IconName::FileCode,
                    t(cx, "grid.formattedJson"),
                    20.,
                    true,
                    json_on,
                    theme,
                    cx.listener(|this, _, _, cx| this.toggle_detail_json_formatted(cx)),
                )
            }))
            .child(icon_button(
                "grid-detail-copy",
                IconName::Copy,
                Some(t(cx, "grid.copyValue")),
                true,
                theme,
                cx.listener(|this, _, _, cx| this.copy_detail_value(cx)),
            ));
        let hint = (detail.preview_truncated && detail.formatted_json.is_none()).then(|| {
            div().text_size(ds(11.)).text_color(muted).child(t_args(
                cx,
                "grid.largeValuePreviewHint",
                &[("count", &detail.preview.chars().count().to_string())],
            ))
        });
        let value = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .min_h(ds(20.))
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().flex_shrink_0().text_color(muted).child(t(cx, "grid.cellValue")))
                    .child(value_buttons),
            )
            .child(value_box)
            .children(hint);

        let footer = h_flex()
            .id("grid-detail-footer")
            .flex_shrink_0()
            .min_w_0()
            .gap_1()
            .p(ds(6.))
            .border_t_1()
            .border_color(border)
            .bg(theme.background)
            .when(bottom, |footer| footer.items_center().justify_end().flex_wrap())
            .when(!bottom, |footer| footer.flex_col())
            .child(text_button(
                "grid-detail-copy-column",
                IconName::Copy,
                t(cx, "grid.copyColumnName"),
                24.,
                true,
                false,
                theme,
                cx.listener(|this, _, _, cx| this.copy_detail_column_name(cx)),
            ))
            // `canCopySqlCondition`: needs table metadata (P2.6).
            .child(text_button(
                "grid-detail-copy-sql",
                IconName::FileCode,
                t(cx, "grid.copySqlCondition"),
                24.,
                false,
                false,
                theme,
                |_, _, _| {},
            ));

        v_flex()
            .id("grid-detail-details")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                v_flex()
                    .id("grid-detail-body")
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_y_scroll()
                    .gap_3()
                    .px_3()
                    .pt_3()
                    .pb_3()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.foreground)
                    .children(metadata)
                    .child(value),
            )
            .child(footer)
            .into_any_element()
    }

    /// `DataGridCellDetailHexViewer.vue`: offset, hex and ASCII, 16 bytes a row.
    fn render_detail_hex(&mut self, detail: &CellDetail, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let bytes = detail.bytes.clone().unwrap_or_default();
        let rows = hex_rows(&bytes);
        let (muted, border) = (theme.muted_foreground, theme.border);
        let columns = |offset: AnyElement, hex: AnyElement, ascii: AnyElement| {
            h_flex()
                .gap_3()
                .px_2()
                .py_1()
                .child(div().w(ds(88.)).flex_shrink_0().child(offset))
                .child(div().min_w(ds(384.)).flex_1().child(hex))
                .child(div().w(ds(128.)).flex_shrink_0().child(ascii))
        };
        let text = |value: String| div().whitespace_nowrap().child(value).into_any_element();
        let header = columns(
            text(t(cx, "grid.hexViewerOffset").to_string()),
            text(t(cx, "grid.hexViewerHex").to_string()),
            text(t(cx, "grid.hexViewerAscii").to_string()),
        )
        .border_b_1()
        .border_color(border)
        .bg(theme.muted)
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(muted);
        let body = rows.iter().map(|row| {
            columns(
                div().text_color(muted).child(row.offset.clone()).into_any_element(),
                text(row.hex.clone()),
                text(row.ascii.clone()),
            )
            .border_b_1()
            .border_color(with_opacity(border, 0.5))
        });
        let empty = rows
            .is_empty()
            .then(|| div().px_2().py(ds(24.)).text_center().text_color(muted).child(t(cx, "grid.hexViewerEmpty")));
        v_flex()
            .id("grid-detail-hex")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .p_3()
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .mb_2()
                    .flex_shrink_0()
                    .child(div().font_weight(gpui_kit::FontWeight::MEDIUM).child(t(cx, "grid.hexViewer")))
                    .child(div().text_size(ds(11.)).text_color(muted).child(t_args(
                        cx,
                        "grid.hexViewerByteCount",
                        &[("count", &bytes.len().to_string())],
                    ))),
            )
            .child(
                v_flex()
                    .id("grid-detail-hex-rows")
                    .debug_selector(|| "grid-detail-hex-rows".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .font_family("Menlo")
                    .text_size(ds(11.))
                    .child(header)
                    .children(body)
                    .children(empty),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::grid::type_kind::TypeKind;

    fn compact(value: Value) -> CompactResult {
        let mut value = value;
        value["affected_rows"] = json!(0);
        value["execution_time_ms"] = json!(1);
        let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
        CompactResult::from(result)
    }

    #[test]
    fn panel_sizes_clamp_per_layout() {
        assert_eq!(clamp_panel_size(100., PanelLayout::Bottom), 180.);
        assert_eq!(clamp_panel_size(900., PanelLayout::Bottom), 520.);
        assert_eq!(clamp_panel_size(100., PanelLayout::Right), 260.);
        assert_eq!(clamp_panel_size(2000., PanelLayout::Right), 900.);
        assert_eq!(clamp_panel_size(380., PanelLayout::Right), 380.);
    }

    #[test]
    fn json_strings_pretty_print_and_others_do_not() {
        assert_eq!(format_json(r#"{"a":[1,2]}"#).as_deref(), Some("{\n  \"a\": [\n    1,\n    2\n  ]\n}"));
        assert_eq!(format_json("  [1]  ").as_deref(), Some("[\n  1\n]"));
        assert_eq!(format_json("plain"), None);
        assert_eq!(format_json("{broken"), None);
        assert_eq!(format_json(""), None);
        assert_eq!(format_json(&format!("[{}]", "1,".repeat(30_000))), None);
    }

    #[test]
    fn hex_rows_are_16_bytes_with_ascii() {
        let rows = hex_rows(b"Hello, world!\x00\x01ABC");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].offset, "00000000");
        assert_eq!(rows[0].hex, "48 65 6C 6C 6F 2C 20 77 6F 72 6C 64 21 00 01 41");
        assert_eq!(rows[0].ascii, "Hello, world!..A");
        assert_eq!(rows[1].offset, "00000010");
        assert_eq!(rows[1].hex, "42 43");
        assert_eq!(rows[1].ascii, "BC");
        assert!(hex_rows(&[]).is_empty());
    }

    #[test]
    fn binary_bytes_parse_prefixed_and_bare_hex() {
        assert_eq!(parse_binary_bytes("0xdeadBEEF", "bytea"), Some(vec![0xde, 0xad, 0xbe, 0xef]));
        assert_eq!(parse_binary_bytes("\\x0102", "bytea"), Some(vec![1, 2]));
        assert_eq!(parse_binary_bytes("\\x01\\x02", "blob"), Some(vec![1, 2]));
        // Bare hex only in a binary column.
        assert_eq!(parse_binary_bytes("0102", "varbinary(4)"), Some(vec![1, 2]));
        assert_eq!(parse_binary_bytes("0102", "text"), None);
        // Odd digit counts and non-hex are not bytes.
        assert_eq!(parse_binary_bytes("0x123", "bytea"), None);
        assert_eq!(parse_binary_bytes("0xzz", "bytea"), None);
    }

    #[test]
    fn detail_describes_one_cell() {
        let result = compact(json!({
            "columns": ["id", "doc", "blob", "gone"],
            "column_types": ["integer", "text", "bytea", "text"],
            "rows": [[7, "{\"a\":1}", "0x4142", null]],
        }));
        let doc = build_detail(&result, 0, 4, 1, Some("text"), Some("the doc")).expect("detail");
        assert_eq!((doc.row_number, doc.column.as_str(), doc.comment.as_str()), (5, "doc", "the doc"));
        assert_eq!((doc.is_null, doc.length), (false, 7));
        assert_eq!(doc.formatted_json.as_deref(), Some("{\n  \"a\": 1\n}"));
        assert_eq!(doc.bytes, None);

        let blob = build_detail(&result, 0, 0, 2, Some("bytea"), None).expect("detail");
        assert_eq!(blob.bytes, Some(vec![0x41, 0x42]));
        assert_eq!(blob.raw, "0x4142");

        let id = build_detail(&result, 0, 0, 0, Some("integer"), None).expect("detail");
        assert_eq!((id.raw.as_str(), id.length, id.formatted_json), ("7", 1, None));

        let null = build_detail(&result, 0, 0, 3, Some("text"), None).expect("detail");
        assert_eq!((null.is_null, null.length, null.raw.as_str()), (true, 0, ""));
        assert!(build_detail(&result, 0, 0, 9, None, None).is_none());
    }

    #[test]
    fn long_values_preview_the_first_12000_characters() {
        let long = "x".repeat(PREVIEW_MAX + 50);
        let result = compact(json!({ "columns": ["a"], "column_types": ["text"], "rows": [[long]] }));
        let detail = build_detail(&result, 0, 0, 0, Some("text"), None).expect("detail");
        assert_eq!(
            (detail.preview.len(), detail.preview_truncated, detail.length),
            (PREVIEW_MAX, true, PREVIEW_MAX + 50)
        );
        assert_eq!(detail.raw.len(), PREVIEW_MAX + 50);
    }

    #[test]
    fn kind_of_an_untyped_detail_is_unknown() {
        assert_eq!(resolve_type_kind(None, None), TypeKind::Unknown);
    }
}
