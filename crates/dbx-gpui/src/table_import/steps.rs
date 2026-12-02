//! The bodies of the wizard's Source and Options steps (`TableImportDialog.vue:1174-1368`) and the
//! preview table (`:1440-1460`), drawn by [`TableImportDialog`](super::dialog::TableImportDialog).
//!
//! Every size goes through `ds()`; text comes from `i18n::t` with the Vue keys.

use dbx_app::table_import::{TableImportPreview, TableImportStatus};
use dbx_core::table_import::{TableImportJsonShape, TableImportSourceFormat};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, svg, AnyElement, App, Context, FontWeight, IntoElement, ScrollHandle, SharedString, Stateful,
};
use serde_json::Value;

use super::dialog::{encoding_label, TableImportDialog};
use super::model::{format_cell, format_import_elapsed, TargetMode, FORMAT_OPTIONS};
use crate::connection_dialog::widgets::{button_frame, native_checkbox, text_input, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::progress_bar::{progress_bar, BarTone};
use crate::workspace::metrics::ds;

// ---------------------------------------------------------------------- shared drawing helpers

/// `text-xs` (12 px / 16 px).
pub(super) fn xs<E: Styled>(element: E) -> E {
    element.text_size(ds(12.)).line_height(ds(16.))
}

/// `Button` default size: `h-8 gap-1.5 px-2.5 text-sm`.
pub(super) fn md_button(
    id: &'static str,
    variant: ButtonVariant,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    button_frame(id, variant, disabled, theme).h(ds(32.)).px(ds(10.)).gap(ds(6.))
}

/// `Button size="sm"`: `h-7 gap-1 px-2.5 text-[0.8rem]`.
pub(super) fn sm_button(
    id: &'static str,
    variant: ButtonVariant,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    button_frame(id, variant, disabled, theme)
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(4.))
        .text_size(ds(12.8))
        .line_height(ds(16.))
}

pub(super) fn lucide(name: IconName, size: f32, color: impl Into<gpui_kit::Hsla>) -> gpui_kit::Svg {
    svg().path(name.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

/// `Label class="text-xs"` over its control: `space-y-1.5`.
fn field(label: SharedString, control: impl IntoElement) -> gpui_kit::Div {
    v_flex()
        .min_w_0()
        .gap(ds(6.))
        .child(xs(div()).line_height(ds(12.)).font_weight(FontWeight::MEDIUM).child(label))
        .child(control)
}

/// `h-8 rounded-md border px-2 text-xs` with a truncating value.
fn value_box(text: SharedString, theme: &DbxTheme) -> gpui_kit::Div {
    xs(div())
        .h(ds(32.))
        .px(ds(8.))
        .flex()
        .items_center()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.input)
        .child(div().truncate().child(text))
}

/// `rounded-md border p-3` group of `columns` equal columns, `gap-3`.
fn group(columns: u16, theme: &DbxTheme) -> gpui_kit::Div {
    div()
        .grid()
        .grid_cols(columns)
        .gap(ds(12.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .p(ds(12.))
}

/// `<label class="flex items-center gap-2 text-xs"><input type="checkbox"> ...`.
fn checkbox_row(
    id: &'static str,
    checked: bool,
    text: SharedString,
    theme: &DbxTheme,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut App) + 'static,
) -> Stateful<gpui_kit::Div> {
    xs(div())
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .gap(ds(8.))
        .cursor_pointer()
        .child(native_checkbox(checked, false, theme))
        .child(text)
        .on_click(on_click)
}

// ---------------------------------------------------------------------- the preview table

/// `py-1.5` + `text-xs`: one row.
const ROW_HEIGHT: f32 = 28.;
/// `max-w-[140px]` of a header's text, plus `px-2`.
const HEADER_MAX: f32 = 140. + 16.;
/// `max-w-[180px]` of a cell (border-box).
const CELL_MAX: f32 = 180.;
/// `max-h-[320px]`.
const TABLE_MAX_HEIGHT: f32 = 320.;

/// What one cell shows: `formatCell` and whether it is muted (`cell === null`).
pub fn cell_view(value: &Value) -> (String, bool) {
    (format_cell(value), value.is_null())
}

/// The scrolling table of a preview (`max-h-[320px] overflow-auto`, sticky header, `max-w-[140px]`
/// headers, `max-w-[180px]` mono cells, NULL muted). `scroll` is the scroller's handle: the header
/// follows its offset so it stays at the top while the rows scroll under it.
pub fn preview_table(
    preview: &TableImportPreview,
    scroll: &ScrollHandle,
    mono: SharedString,
    theme: &DbxTheme,
) -> AnyElement {
    let offset_y = scroll.offset().y;
    let line = |color: gpui_kit::Rgba| move |cell: gpui_kit::Div| cell.border_b_1().border_r_1().border_color(color);
    let bordered = line(theme.border);
    let columns = preview.columns.iter().enumerate().map(|(index, name)| {
        let header = |text: SharedString| {
            bordered(xs(div()).h(ds(ROW_HEIGHT)).px(ds(8.)).flex().items_center().max_w(ds(HEADER_MAX)))
                .font_weight(FontWeight::MEDIUM)
                .child(div().truncate().child(text))
        };
        let mut column = v_flex()
            .id(SharedString::from(format!("table-import-preview-col-{index}")))
            .relative()
            .flex_shrink_0()
            // The in-flow copy of the header gives the column its width; the visible one is below.
            .child(header(name.clone().into()).opacity(0.));
        for (row_index, row) in preview.rows.iter().enumerate() {
            let (text, null) = row.get(index).map(cell_view).unwrap_or_else(|| (String::new(), false));
            column = column.child(
                bordered(xs(div()).h(ds(ROW_HEIGHT)).px(ds(8.)).flex().items_center().max_w(ds(CELL_MAX)))
                    .debug_selector(move || format!("table-import-preview-cell-{row_index}-{index}"))
                    .font_family(mono.clone())
                    .when(null, |cell| cell.text_color(theme.muted_foreground))
                    .child(div().truncate().child(SharedString::from(text))),
            );
        }
        column.child(header(name.clone().into()).absolute().top(-offset_y).left_0().w_full().bg(theme.background))
    });
    div()
        .id("table-import-preview-scroll")
        .debug_selector(|| "table-import-preview-scroll".into())
        .max_h(ds(TABLE_MAX_HEIGHT))
        .overflow_scroll()
        .track_scroll(scroll)
        .child(h_flex().items_start().min_w_full().children(columns))
        .into_any_element()
}

/// The bordered preview of the mapping step (`min-w-0 rounded-md border`, a `border-b px-3 py-2
/// text-xs font-medium` title, then [`preview_table`]).
pub fn preview_card(
    title: SharedString,
    preview: &TableImportPreview,
    scroll: &ScrollHandle,
    mono: SharedString,
    theme: &DbxTheme,
) -> AnyElement {
    v_flex()
        .min_w_0()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .child(
            xs(div())
                .px(ds(12.))
                .py(ds(8.))
                .border_b_1()
                .border_color(theme.border)
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .child(preview_table(preview, scroll, mono, theme))
        .into_any_element()
}

/// `previewRowsLabel` (TID:230-234): `-` without a preview, the grouped total when it is exact,
/// else `previewPartial`.
pub fn preview_rows_label(cx: &App, preview: Option<&TableImportPreview>) -> String {
    let Some(preview) = preview else { return "-".to_string() };
    if preview.total_rows_exact {
        return group_digits(preview.total_rows as u64);
    }
    t_args(cx, "tableImport.previewPartial", &[("rows", &preview.rows.len().to_string())]).to_string()
}

/// `Number#toLocaleString()` (en-US grouping).
fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

// ---------------------------------------------------------------------- the steps

fn format_icon(format: TableImportSourceFormat) -> IconName {
    match format {
        TableImportSourceFormat::Csv | TableImportSourceFormat::Tsv | TableImportSourceFormat::Delimited => {
            IconName::FileText
        }
        TableImportSourceFormat::Json => IconName::FileBraces,
        TableImportSourceFormat::Excel => IconName::FileSpreadsheet,
        TableImportSourceFormat::Sql => IconName::FileCode,
    }
}

impl TableImportDialog {
    /// `wizardStep === 'source'` (TID:1174-1190).
    pub(super) fn render_source_step(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let name = self.selected_source_name();
        let drop = v_flex()
            .items_center()
            .p(ds(24.))
            .rounded(theme.radius_md)
            .border_1()
            .border_dashed()
            .border_color(theme.border)
            .child(lucide(IconName::FileUp, 32., theme.muted_foreground).mb(ds(12.)))
            .child(
                div()
                    .debug_selector(|| "table-import-source-name".into())
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(if name.is_empty() { t(cx, "tableImport.noFileSelected") } else { name.into() }),
            )
            .child(
                sm_button("table-import-source-select", ButtonVariant::Default, false, &theme)
                    .mt(ds(16.))
                    .child(lucide(IconName::Upload, 14., theme.primary_foreground).mr(ds(6.)))
                    .child(t(cx, "tableImport.selectFile"))
                    .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
            );
        let current = self.wizard.source_format;
        let cards = FORMAT_OPTIONS.iter().map(|(format, label, description)| {
            let format = *format;
            let selected = current == format;
            let id = format!("table-import-format-{}", super::dialog::format_key(format));
            let hover = with_opacity(theme.muted, 0.3);
            v_flex()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .min_h(ds(80.))
                .px(ds(12.))
                .py(ds(8.))
                .rounded(theme.radius_md)
                .border_1()
                .cursor_pointer()
                .map(|card| {
                    if selected {
                        card.border_color(theme.primary).bg(with_opacity(theme.primary, 0.05))
                    } else {
                        card.border_color(theme.border).hover(move |style| style.bg(hover))
                    }
                })
                .child(lucide(format_icon(format), 16., theme.muted_foreground).mb(ds(8.)))
                .child(xs(div()).font_weight(FontWeight::MEDIUM).child(t(cx, label)))
                .child(
                    div()
                        .mt(ds(4.))
                        .text_size(ds(11.))
                        .line_height(ds(15.))
                        .text_color(theme.muted_foreground)
                        .child(t(cx, description)),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.set_source_format(format, cx)))
        });
        v_flex()
            .gap(ds(16.))
            .child(drop)
            .child(div().grid().grid_cols(6).gap(ds(8.)).children(cards))
            .into_any_element()
    }

    /// `wizardStep === 'options'` (TID:1192-1368).
    pub(super) fn render_options_step(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let name = self.selected_source_name();
        let top = div()
            .grid()
            .grid_cols(3)
            .gap(ds(12.))
            .child(field(t(cx, "tableImport.sourceFormat"), self.format_select.clone()))
            .child(field(t(cx, "tableImport.previewRows"), text_input(&self.preview_limit_input).text_size(ds(12.))))
            .child(field(
                t(cx, "tableImport.sourceFile"),
                value_box(if name.is_empty() { t(cx, "tableImport.noFileSelected") } else { name.into() }, &theme),
            ));
        let target = self.render_target_group(cx);
        let format_group = match self.wizard.source_format {
            f if f.is_delimited() => Some(self.render_delimited_group(cx)),
            TableImportSourceFormat::Sql => Some(self.render_sql_group(cx)),
            TableImportSourceFormat::Json => Some(self.render_json_group(cx)),
            TableImportSourceFormat::Excel => Some(self.render_excel_group(cx)),
            _ => None,
        };
        let loading = self.wizard.loading_preview;
        let load_disabled = self.wizard.selected_source.is_none() || loading;
        let has_preview = self.wizard.preview.is_some();
        let ready = self.wizard.preview.as_ref().map(|preview| {
            let columns = preview.columns.len().to_string();
            if preview.total_rows_exact {
                t_args(
                    cx,
                    "tableImport.previewReady",
                    &[("rows", &preview.total_rows.to_string()), ("columns", &columns)],
                )
            } else {
                t_args(
                    cx,
                    "tableImport.previewReadyPartial",
                    &[("rows", &preview.rows.len().to_string()), ("columns", &columns)],
                )
            }
        });
        let load = h_flex()
            .items_center()
            .gap(ds(8.))
            .child(
                sm_button("table-import-load-preview", ButtonVariant::Default, load_disabled, &theme)
                    .child(if loading {
                        crate::query::result_pane::spinner("table-import-load-spinner", 14., theme.primary_foreground)
                            .into_any_element()
                    } else {
                        lucide(IconName::RefreshCw, 14., theme.primary_foreground).into_any_element()
                    })
                    .child(div().ml(ds(6.)).child(if has_preview {
                        t(cx, "tableImport.reloadPreview")
                    } else {
                        t(cx, "tableImport.loadPreview")
                    }))
                    .when(!load_disabled, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.load_preview(cx)))
                    }),
            )
            .children(ready.map(|text| xs(div()).text_color(theme.muted_foreground).child(text)));
        v_flex().gap(ds(16.)).child(top).child(target).children(format_group).child(load).into_any_element()
    }

    /// The target mode cards and the table name (TID:1219-1253).
    fn render_target_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let mode = self.wizard.target_mode;
        let has_existing = self.wizard.has_existing_target();
        let card = |id: &'static str, selected: bool, disabled: bool| {
            let hover = with_opacity(theme.muted, 0.3);
            xs(v_flex())
                .id(id)
                .debug_selector(move || id.to_string())
                .min_w_0()
                .px(ds(12.))
                .py(ds(8.))
                .rounded(theme.radius_md)
                .border_1()
                .map(|card| {
                    if selected {
                        card.border_color(theme.primary).bg(with_opacity(theme.primary, 0.05))
                    } else {
                        card.border_color(theme.border)
                    }
                })
                .map(|card| {
                    if disabled {
                        card.opacity(0.5)
                    } else if selected {
                        card.cursor_pointer()
                    } else {
                        card.cursor_pointer().hover(move |style| style.bg(hover))
                    }
                })
        };
        let hint = |text: SharedString| {
            div()
                .mt(ds(4.))
                .truncate()
                .text_size(ds(11.))
                .line_height(ds(15.))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let existing_sub: SharedString = if self.wizard.selected_existing_table.is_empty() {
            t(cx, "tableImport.noExistingTarget")
        } else {
            self.wizard.selected_existing_table.clone().into()
        };
        let existing = card("table-import-mode-existing", mode == TargetMode::Existing, !has_existing)
            .child(div().font_weight(FontWeight::MEDIUM).child(t(cx, "tableImport.existingTable")))
            .child(hint(existing_sub))
            .when(has_existing, |card| {
                card.on_click(cx.listener(|this, _, _, cx| this.set_target_mode(TargetMode::Existing, cx)))
            });
        let create = card("table-import-mode-create", mode == TargetMode::Create, false)
            .child(div().font_weight(FontWeight::MEDIUM).child(t(cx, "tableImport.createTable")))
            .child(hint(t(cx, "tableImport.createTableHint")))
            .on_click(cx.listener(|this, _, _, cx| this.set_target_mode(TargetMode::Create, cx)));
        let control: AnyElement = if mode == TargetMode::Create {
            text_input(&self.table_name_input)
                .text_size(ds(12.))
                .font_family(cx.theme().mono_font_family.clone())
                .into_any_element()
        } else if let Some(table) = self.wizard.prefill.table.clone().filter(|table| !table.is_empty()) {
            value_box(table.into(), &theme).into_any_element()
        } else {
            self.table_select.clone().into_any_element()
        };
        div()
            .flex()
            .gap(ds(12.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .p(ds(12.))
            .child(div().flex_1().min_w_0().child(field(
                t(cx, "tableImport.targetMode"),
                div().grid().grid_cols(2).gap(ds(8.)).child(existing).child(create),
            )))
            .child(div().w(ds(320.)).flex_shrink_0().child(field(t(cx, "tableImport.targetTableName"), control)))
            .into_any_element()
    }

    /// The encoding select with its `encodingDetected` hint (TID:1258-1271).
    fn encoding_field(&mut self, cx: &mut Context<Self>) -> gpui_kit::Div {
        let theme = DbxTheme::get(cx);
        let detected = self
            .wizard
            .preview
            .as_ref()
            .and_then(|preview| preview.effective_encoding)
            .filter(|_| self.wizard.text_encoding == dbx_core::table_import::TableImportTextEncoding::Auto)
            .map(|encoding| t_args(cx, "tableImport.encodingDetected", &[("encoding", &encoding_label(cx, encoding))]));
        field(t(cx, "tableImport.encoding"), self.encoding_select.clone()).children(detected.map(|text| {
            div()
                .debug_selector(|| "table-import-encoding-detected".into())
                .truncate()
                .text_size(ds(11.))
                .line_height(ds(15.))
                .text_color(theme.muted_foreground)
                .child(text)
        }))
    }

    /// CSV, TSV and delimited text (TID:1255-1296).
    fn render_delimited_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let delimited = self.wizard.source_format == TableImportSourceFormat::Delimited;
        let encoding = self.encoding_field(cx);
        let (trim, empty) = (self.wizard.trim_values, self.wizard.empty_string_as_null);
        group(5, &theme)
            .debug_selector(|| "table-import-delimited-group".into())
            .child(encoding)
            .child(field(
                t(cx, "tableImport.delimiter"),
                text_input(&self.delimiter_input)
                    .text_size(ds(12.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .disabled(!delimited),
            ))
            .child(field(t(cx, "tableImport.titleRow"), text_input(&self.title_row_input).text_size(ds(12.))))
            .child(field(t(cx, "tableImport.dataStartRow"), text_input(&self.data_start_row_input).text_size(ds(12.))))
            .child(field(t(cx, "tableImport.lastDataRow"), text_input(&self.last_data_row_input).text_size(ds(12.))))
            .child(checkbox_row(
                "table-import-trim",
                trim,
                t(cx, "tableImport.trimValues"),
                &theme,
                cx.listener(|this, _, _, cx| this.set_trim_values(!this.wizard.trim_values, cx)),
            ))
            .child(checkbox_row(
                "table-import-empty-null",
                empty,
                t(cx, "tableImport.emptyStringAsNull"),
                &theme,
                cx.listener(|this, _, _, cx| this.set_empty_string_as_null(!this.wizard.empty_string_as_null, cx)),
            ))
            .into_any_element()
    }

    /// SQL scripts: the encoding only (TID:1298-1315).
    fn render_sql_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let encoding = self.encoding_field(cx);
        group(5, &theme).debug_selector(|| "table-import-sql-group".into()).child(encoding).into_any_element()
    }

    /// JSON: the row shape (TID:1317-1331).
    fn render_json_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        group(2, &theme)
            .debug_selector(|| "table-import-json-group".into())
            .child(field(t(cx, "tableImport.jsonShape"), self.json_shape_select.clone()))
            .into_any_element()
    }

    /// Excel: the sheet and the rows (TID:1333-1357).
    fn render_excel_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        group(4, &theme)
            .debug_selector(|| "table-import-excel-group".into())
            .child(field(t(cx, "tableImport.sheet"), self.sheet_select.clone()))
            .child(field(t(cx, "tableImport.titleRow"), text_input(&self.title_row_input).text_size(ds(12.))))
            .child(field(t(cx, "tableImport.dataStartRow"), text_input(&self.data_start_row_input).text_size(ds(12.))))
            .child(field(t(cx, "tableImport.lastDataRow"), text_input(&self.last_data_row_input).text_size(ds(12.))))
            .into_any_element()
    }
}

impl TableImportDialog {
    /// A bordered stat box (`rounded-md border px-3 py-2`, label then value).
    fn stat_box(label: SharedString, value: SharedString, truncate: bool, theme: &DbxTheme) -> gpui_kit::Div {
        let value = div().font_weight(FontWeight::MEDIUM).when(truncate, |value| value.truncate()).child(value);
        xs(v_flex())
            .min_w_0()
            .px(ds(12.))
            .py(ds(8.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .child(div().text_color(theme.muted_foreground).child(label))
            .child(value)
    }

    /// `wizardStep === 'review'` (`TID:1472-1540`).
    pub(super) fn render_review_step(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let wizard = &self.wizard;
        let preview = wizard.preview.clone();
        let target = wizard.target_label(&self.connection_name);
        let file = preview.as_ref().map(|preview| preview.file_name.clone()).unwrap_or_default();
        let mapped = format!("{} / {}", wizard.mapped_columns().len(), preview.as_ref().map_or(0, |p| p.columns.len()));
        let stats = div()
            .grid()
            .grid_cols(2)
            .gap(ds(12.))
            .child(Self::stat_box(t(cx, "tableImport.target"), target.into(), true, &theme))
            .child(Self::stat_box(t(cx, "tableImport.sourceFile"), file.into(), true, &theme))
            .child(Self::stat_box(
                t(cx, "tableImport.rows"),
                preview_rows_label(cx, preview.as_ref()).into(),
                false,
                &theme,
            ))
            .child(Self::stat_box(t(cx, "tableImport.mapped"), mapped.into(), false, &theme));

        let existing = wizard.target_mode == TargetMode::Existing;
        let create = wizard.target_mode == TargetMode::Create;
        let truncate = wizard.is_truncate();
        let options = div()
            .grid()
            .grid_cols(3)
            .gap(ds(12.))
            .when(existing, |grid| grid.child(field(t(cx, "tableImport.mode"), self.import_mode_select.clone())))
            .child(field(t(cx, "transfer.batchSize"), text_input(&self.batch_size_input).text_size(ds(12.))));

        let summaries = wizard.mapped_columns();
        let mono = cx.theme().mono_font_family.clone();
        let create_columns = (create && !summaries.is_empty()).then(|| {
            let cell = |text: String, width: f32, last: bool| {
                let cell = xs(div())
                    .h(ds(ROW_HEIGHT))
                    .px(ds(8.))
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .max_w(ds(width))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().truncate().child(SharedString::from(text)));
                if last {
                    cell
                } else {
                    cell.border_r_1()
                }
            };
            let header = |text: SharedString, last: bool| {
                let head = xs(div())
                    .h(ds(ROW_HEIGHT))
                    .px(ds(8.))
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .border_b_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::MEDIUM)
                    .child(div().truncate().child(text));
                if last {
                    head
                } else {
                    head.border_r_1()
                }
            };
            let rows = summaries.iter().enumerate().map(|(index, column)| {
                h_flex()
                    .debug_selector(move || format!("table-import-create-column-{index}"))
                    .font_family(mono.clone())
                    .child(cell(column.source_column.clone(), 180., false))
                    .child(cell(column.target_column.clone(), 180., false))
                    .child(cell(column.target_data_type.clone().unwrap_or_default(), 140., true))
            });
            v_flex()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .child(
                    xs(div())
                        .px(ds(12.))
                        .py(ds(8.))
                        .border_b_1()
                        .border_color(theme.border)
                        .font_weight(FontWeight::MEDIUM)
                        .child(t(cx, "tableImport.createColumns")),
                )
                .child(
                    v_flex()
                        .id("table-import-create-columns")
                        .max_h(ds(160.))
                        .overflow_y_scroll()
                        .child(
                            h_flex()
                                .child(header(t(cx, "tableImport.sourceColumn"), false))
                                .child(header(t(cx, "tableImport.targetColumn"), false))
                                .child(header(t(cx, "tableImport.targetDataType"), true)),
                        )
                        .children(rows),
                )
        });

        let (warn_bg, warn_text) = if theme.dark {
            (with_opacity(tailwind("amber-950"), 0.2), tailwind("amber-300"))
        } else {
            (tailwind("amber-50"), tailwind("amber-800"))
        };
        let warning = truncate.then(|| {
            xs(h_flex())
                .debug_selector(|| "table-import-truncate-warning".into())
                .items_start()
                .gap(ds(8.))
                .px(ds(12.))
                .py(ds(8.))
                .rounded(theme.radius_md)
                .border_1()
                .border_color(tailwind("amber-300"))
                .bg(warn_bg)
                .text_color(warn_text)
                .child(lucide(IconName::TriangleAlert, 14., warn_text).mt(ds(2.)))
                .child(div().child(t(cx, "tableImport.truncateWarning")))
        });
        v_flex().gap(ds(12.)).child(stats).child(options).children(create_columns).children(warning).into_any_element()
    }

    /// The execution step (`TID:1542-1567`): the state icon, the label, the counts and the bar.
    pub(super) fn render_execution_step(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let run = &self.run;
        let status = run.progress.as_ref().and_then(|progress| progress.status);
        let icon: AnyElement = if run.cancelling || status == Some(TableImportStatus::Cancelled) {
            lucide(IconName::Square, 20., theme.destructive).into_any_element()
        } else if status == Some(TableImportStatus::Done) {
            lucide(IconName::CircleCheck, 20., tailwind("emerald-600")).into_any_element()
        } else if status == Some(TableImportStatus::Error) {
            lucide(IconName::TriangleAlert, 20., theme.destructive).into_any_element()
        } else if run.running {
            crate::query::result_pane::spinner("table-import-run-spinner", 20., theme.primary).into_any_element()
        } else {
            lucide(IconName::FileUp, 20., theme.muted_foreground).into_any_element()
        };
        let (rows, total) =
            run.progress.as_ref().map_or((0, 0), |progress| (progress.rows_imported, progress.total_rows));
        let counts = if run.rows_text_exact() {
            format!("{rows} / {total}")
        } else {
            format!("{rows} {}", t(cx, "tableImport.rowsImported"))
        };
        let elapsed =
            t_args(cx, "tableImport.elapsed", &[("duration", &format_import_elapsed(run.displayed_elapsed_ms()))]);
        let detail = format!("{counts} · {}% · {elapsed}", run.percent());
        let error = if !run.error.is_empty() {
            Some(run.error.clone())
        } else {
            run.progress.as_ref().and_then(|progress| progress.error.clone()).filter(|error| !error.is_empty())
        };
        let card = v_flex()
            .debug_selector(|| "table-import-run".into())
            .px(ds(16.))
            .py(ds(20.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex().items_center().gap(ds(12.)).child(icon).child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .debug_selector(|| "table-import-run-label".into())
                                .text_size(ds(14.))
                                .line_height(ds(20.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(t(cx, &run.progress_label_key())),
                        )
                        .child(
                            xs(div())
                                .debug_selector(|| "table-import-run-detail".into())
                                .mt(ds(4.))
                                .text_color(theme.muted_foreground)
                                .child(SharedString::from(detail)),
                        ),
                ),
            )
            .child(div().mt(ds(16.)).child(progress_bar(
                "table-import-progress",
                Some(run.percent()),
                BarTone::Primary,
                &theme,
            )));
        let banner = error.map(|message| {
            xs(div())
                .debug_selector(|| "table-import-run-error".into())
                .px(ds(12.))
                .py(ds(8.))
                .rounded(theme.radius_md)
                .border_1()
                .border_color(with_opacity(theme.destructive, 0.3))
                .bg(with_opacity(theme.destructive, 0.1))
                .text_color(theme.destructive)
                .child(SharedString::from(message))
        });
        v_flex().gap(ds(16.)).child(card).children(banner).into_any_element()
    }
}

/// The JSON shape select's options in Vue's order with their label keys (TID:1325-1327).
pub const JSON_SHAPES: [(TableImportJsonShape, &str); 3] = [
    (TableImportJsonShape::Auto, "tableImport.jsonShapeAuto"),
    (TableImportJsonShape::Objects, "tableImport.jsonShapeObjects"),
    (TableImportJsonShape::Arrays, "tableImport.jsonShapeArrays"),
];

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn preview_table_shows_null_muted_and_json_cells() {
        // TID:1455: `cell === null` is muted; `formatCell` shows NULL, JSON for objects and arrays.
        assert_eq!(cell_view(&Value::Null), ("NULL".to_string(), true));
        assert_eq!(cell_view(&json!("")), (String::new(), false), "an empty string is not NULL");
        assert_eq!(cell_view(&json!({"a": 1})), ("{\"a\":1}".to_string(), false));
        assert_eq!(cell_view(&json!([1, "x"])), ("[1,\"x\"]".to_string(), false));
        assert_eq!(cell_view(&json!(true)), ("true".to_string(), false));
        assert_eq!(cell_view(&json!(42)), ("42".to_string(), false));
    }

    #[test]
    fn digits_group_like_to_locale_string() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1_000), "1,000");
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }
}
