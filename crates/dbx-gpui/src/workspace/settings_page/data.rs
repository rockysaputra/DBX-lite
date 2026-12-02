//! The Data section, `EditorSettingsDialog.vue:6742-7495` on desktop (the web-only
//! `webSqlFileUploadMaxMb` block, `v-if="isWeb"`, is not rendered). Top to bottom:
//! - the filter-editor card: view cards, the "keep expanded" switch for the two non-quick views and
//!   the collapsible preview (`SD:6743-6870`);
//! - "Data grid display": the type-colour scheme row (its button opens
//!   [`type_color_schemes`](super::type_color_schemes)), the page sizes, the result switches and the
//!   header and grid switches;
//! - DuckDB (`SD:7108-7178`), with the "Restart DBX" button under the restart-required notice;
//! - date and time: the three format comboboxes (`SearchableSelect`, searchable presets plus free
//!   text);
//! - Redis key templates, export, performance (the metadata cache limit);
//! - table structure: the column-template grid ([`column_templates`](super::column_templates)).
//!
//! Every control edits the page's draft (the DuckDB and cache controls the desktop part of it);
//! the stored-but-not-acted-on settings (`infiniteScroll`, `redisKeyTemplates`, `dataGridQuickEntry`,
//! `dataGridShowTransposeFieldMetadata`) are listed in `docs/gpui/parity-gaps.md`.

use crate::workspace::metrics::{ds, ds_px};
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{Entity, Subscription};
use serde_json::Value;

use super::appearance::{hint, separator};
use super::column_templates::TemplatesState;
use super::form::{form_row, NumberOptions, RowHelp};
use super::navigation::{spec, SM_BREAKPOINT};
use super::type_color_schemes::{TypeColorSchemeDialog, TypeColorSchemeEvent};
use super::*;
use crate::settings::draft::ApplyBlocker;
use crate::settings::fields::SettingsStoreKind;
use crate::settings::normalize::{
    global_date_time_pattern, normalize_supported_date_time_pattern, DATE_TIME_PATTERNS, TYPE_COLOR_SCHEME_AUTO_ID,
};
use crate::theme::tailwind;
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent};
use crate::workspace::text_xs;

/// The `initialSection` of the column-template grid (`tableColumnTemplateSectionRef`, `SD:7393`).
pub const COLUMN_TEMPLATES_SECTION: &str = "tableColumnTemplates";

/// `MAX_RESULT_PAGE_SIZE` (`lib/dataGrid/resultPageSize.ts`).
const MAX_RESULT_PAGE_SIZE: f64 = 1_000_000.;
/// `MAX_QUERY_RESULT_MAX_ROWS` (`lib/dataGrid/queryResultRowLimit.ts:2`).
const MAX_QUERY_RESULT_MAX_ROWS: f64 = 2_147_483_647.;

/// The three global date-time format keys with their combobox ids, in Vue order.
const DATE_FORMATS: [(&str, &str); 3] = [
    ("globalDateTimeDisplayFormat", "settings-global-date-time-display-format"),
    ("globalDateTimeExportFormat", "settings-global-date-time-export-format"),
    ("globalDateTimeImportFormat", "settings-global-date-time-import-format"),
];

/// The Data tab's state, created when it first renders.
pub struct DataTab {
    /// The type-colour scheme dialog while it is open.
    pub scheme_dialog: Option<Entity<TypeColorSchemeDialog>>,
    /// `dataGridFilterViewPreviewExpanded`.
    pub filter_preview_expanded: bool,
    /// The three format comboboxes (`key`, select).
    pub date_selects: Vec<(&'static str, Entity<SearchableSelect>)>,
    /// The column-template grid.
    pub templates: TemplatesState,
    pub(super) subscriptions: Vec<Subscription>,
}

impl SettingsPage {
    pub(super) fn ensure_data_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data_tab.is_some() {
            return;
        }
        let mut subscriptions = Vec::new();
        let mut date_selects = Vec::new();
        let raw: SharedString = t(cx, "settings.dateTimeFormatRaw");
        let auto: SharedString = t(cx, "settings.dateTimeFormatAuto");
        for (key, id) in DATE_FORMATS {
            let placeholder = if key == "globalDateTimeImportFormat" { auto.clone() } else { raw.clone() };
            let search = t(cx, "settings.dateTimeFormatSearchPlaceholder");
            let empty = t(cx, "settings.dateTimeFormatEmpty");
            let loading = t(cx, "common.loading");
            let label = placeholder.to_string();
            let select = cx.new(|cx| {
                let mut select = SearchableSelect::new(id, placeholder, search, empty, loading, window, cx);
                let mut options = vec![String::new()];
                options.extend(DATE_TIME_PATTERNS.iter().map(|p| p.to_string()));
                select.set_options(options, cx);
                select.set_outline(true);
                select.set_clear_selected_option(true);
                select.set_display_name(
                    Rc::new(move |option| if option.is_empty() { label.clone() } else { option.to_string() }),
                    cx,
                );
                select.set_allow_custom(
                    Rc::new(|typed| normalize_supported_date_time_pattern(typed)),
                    Rc::new(|value| value.to_string()),
                );
                select
            });
            subscriptions.push(cx.subscribe(&select, move |this, _, event: &SearchableSelectEvent, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    this.draft_mut(cx).set(SettingsStoreKind::Editor, key, Value::from(value.as_str()));
                }
            }));
            date_selects.push((key, select));
        }
        let lines: Vec<String> = self
            .draft
            .value("tableColumnTemplateFields")
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        self.data_tab = Some(DataTab {
            scheme_dialog: None,
            filter_preview_expanded: false,
            date_selects,
            templates: TemplatesState::new(&lines),
            subscriptions,
        });
    }

    /// Opens the type-colour scheme dialog on the draft's schemes (`showDataGridTypeColorScheme`).
    pub fn open_type_color_scheme_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_data_tab(window, cx);
        let schemes = self.draft.value("dataGridTypeColorSchemes");
        let active = self.draft.text("activeDataGridTypeColorSchemeId");
        let dark = DbxTheme::get(cx).dark;
        let dialog = cx.new(|cx| TypeColorSchemeDialog::new(&schemes, &active, dark, window, cx));
        let subscription = cx.subscribe(&dialog, |page, _, event: &TypeColorSchemeEvent, cx| {
            if let TypeColorSchemeEvent::Done(schemes, active) = event {
                // `handleDataGridTypeColorSchemeChange`.
                let (schemes, active) = (schemes.clone(), active.clone());
                let draft = page.draft_mut(cx);
                draft.set_editor("dataGridTypeColorSchemes", schemes);
                draft.set_editor("activeDataGridTypeColorSchemeId", Value::from(active));
            }
            if let Some(tab) = page.data_tab.as_mut() {
                tab.scheme_dialog = None;
            }
            cx.notify();
        });
        if let Some(tab) = self.data_tab.as_mut() {
            tab.scheme_dialog = Some(dialog);
            tab.subscriptions.push(subscription);
        }
        cx.notify();
    }

    /// `activeDataGridTypeColorSchemeName`.
    pub(super) fn active_type_color_scheme_name(&self, cx: &App) -> String {
        let active = self.draft.text("activeDataGridTypeColorSchemeId");
        let auto = t(cx, "settings.dataGridTypeColorSchemeAuto").to_string();
        if active == TYPE_COLOR_SCHEME_AUTO_ID {
            return auto;
        }
        self.draft
            .value("dataGridTypeColorSchemes")
            .as_array()
            .and_then(|schemes| schemes.iter().find(|s| s["id"].as_str() == Some(active.as_str())))
            .and_then(|scheme| scheme["name"].as_str().map(str::to_string))
            .unwrap_or(auto)
    }

    /// A described switch row (`space-y-1` label, description under it).
    fn data_switch(&self, id: &str, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let spec = spec(id);
        let help = RowHelp::Below(t(cx, spec.help_key.unwrap_or_default()));
        self.form_switch_row(&spec, help, theme, cx)
    }

    /// A page-size style row: `h-7 w-24 px-2 text-xs`, every change normalized into the draft.
    fn page_size_row(
        &mut self,
        id: &str,
        description: SharedString,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let spec = spec(id);
        let options = NumberOptions {
            width: 96.,
            height: 28.,
            text_size: 12.,
            normalize_draft: true,
            ..NumberOptions::new(1., MAX_RESULT_PAGE_SIZE, 1.)
        };
        let control = self.form_number(spec.id, spec.store, spec.key, options, window, cx);
        form_row(spec.id, t(cx, spec.label_key), RowHelp::Below(description), control, theme)
    }

    /// `queryResultMaxRows`: the number (`h-7 w-[130px]`, disabled while unlimited) and its switch.
    fn query_result_max_rows_row(&mut self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let spec = spec("settings-query-result-max-rows");
        let enabled = crate::settings::editor::js_truthy(&self.draft.value("queryResultMaxRowsEnabled"));
        let blocked = self.draft.blockers().contains(&ApplyBlocker::QueryResultRowLimit);
        let description = if blocked {
            let page_size = self.draft.value("pageSize");
            let page_size = match &page_size {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            t_args(cx, "settings.queryResultMaxRowsTooSmall", &[("pageSize", &page_size)])
        } else if enabled {
            t(cx, "settings.queryResultMaxRowsDescription")
        } else {
            t(cx, "settings.queryResultMaxRowsUnlimitedDescription")
        };
        let options = NumberOptions {
            width: 130.,
            height: 28.,
            text_size: 12.,
            disabled: !enabled,
            normalize_draft: true,
            reject_above_max: true,
            ..NumberOptions::new(1., MAX_QUERY_RESULT_MAX_ROWS, 1.)
        };
        let input = self.form_number(spec.id, spec.store, spec.key, options, window, cx);
        let toggle = self.form_switch(
            "settings-query-result-max-rows-enabled",
            spec.store,
            "queryResultMaxRowsEnabled",
            true,
            theme,
            cx,
        );
        let head = v_flex().gap_1().child(label(t(cx, spec.label_key))).child(
            text_xs(div())
                .text_color(if blocked { theme.destructive } else { theme.muted_foreground })
                .child(description),
        );
        super::navigation::item_chrome(h_flex().justify_between().gap_4(), theme)
            .child(head)
            .child(h_flex().flex_shrink_0().gap_2().child(input).child(toggle))
    }

    /// The "type colours" row: the active scheme's name and the Configure button.
    fn type_color_row(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let spec = spec("settings-data-grid-type-color-scheme");
        let (border, background, hover) = outline_colors(theme);
        let button = text_sm(h_flex())
            .id("settings-data-grid-type-color-configure")
            .debug_selector(|| "settings-data-grid-type-color-configure".into())
            .flex_shrink_0()
            .h(ds(36.))
            .px_4()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(border)
            .bg(background)
            .hover(move |s| s.bg(hover))
            .font_weight(FontWeight::MEDIUM)
            .child(svg().path(IconName::Palette.path()).mr_2().size(ds(16.)).text_color(theme.foreground))
            .child(t(cx, "settings.dataGridTypeColorSchemeConfigure"))
            .on_click(cx.listener(|this, _, window, cx| this.open_type_color_scheme_dialog(window, cx)));
        let name = self.active_type_color_scheme_name(cx);
        super::navigation::item_chrome(h_flex().justify_between().gap_4(), theme)
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(label(t(cx, spec.label_key)))
                    .child(hint(t(cx, spec.help_key.unwrap_or_default()), theme)),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .child(
                        text_xs(div())
                            .debug_selector(|| "settings-data-grid-type-color-name".into())
                            .text_color(theme.muted_foreground)
                            .child(name),
                    )
                    .child(button),
            )
    }

    /// The filter-editor card (`SD:6743-6870`).
    fn render_filter_view(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let view = self.draft.text("dataGridFilterEditorView");
        let expanded = self.data_tab.as_ref().is_some_and(|tab| tab.filter_preview_expanded);
        let keep = spec("settings-data-grid-keep-filter-editor-expanded");
        let toggle = h_flex()
            .id("settings-data-grid-filter-preview-toggle")
            .debug_selector(|| "settings-data-grid-filter-preview-toggle".into())
            .flex_shrink_0()
            .h(ds(28.))
            .gap(ds(6.))
            .px_2()
            .rounded(theme.radius_md)
            .text_size(ds(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .hover({
                let muted = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
                let foreground = theme.foreground;
                move |s| s.bg(muted).text_color(foreground)
            })
            .child(svg().path(IconName::Eye.path()).size(ds(14.)).text_color(theme.muted_foreground))
            .child(t(cx, "settings.dataGridFilterViewPreview"))
            .child(
                svg()
                    .path(if expanded { IconName::ChevronUp.path() } else { IconName::ChevronDown.path() })
                    .size(ds(14.))
                    .text_color(theme.muted_foreground),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(tab) = this.data_tab.as_mut() {
                    tab.filter_preview_expanded = !tab.filter_preview_expanded;
                }
                cx.notify();
            }));
        let head = h_flex()
            .items_start()
            .justify_between()
            .gap_4()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(label(t(cx, spec("settings-data-grid-filter-editor-view").label_key)))
                    .child(hint(t(cx, "settings.dataGridFilterViewDescription"), theme)),
            )
            .child(toggle);
        // `grid grid-cols-3 gap-2`, `h-10 px-3` cards with a truncated title.
        let cards = h_flex().gap_2().children(
            [
                ("quick", "grid.filterQuickView"),
                ("conditions", "grid.filterConditionView"),
                ("text", "grid.filterTextView"),
            ]
            .map(|(value, title_key)| {
                let selector = SharedString::from(format!("settings-data-grid-filter-editor-view-{value}"));
                let card = h_flex()
                    .id(selector.clone())
                    .debug_selector(move || selector.to_string())
                    .flex_1()
                    .min_w_0()
                    .h(ds(40.))
                    .px_3()
                    .overflow_hidden()
                    .rounded(theme.radius_md)
                    .border_1()
                    .text_size(ds(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft_mut(cx).set_editor("dataGridFilterEditorView", Value::from(value));
                    }))
                    .child(div().truncate().child(t(cx, title_key)));
                choice_chrome(card, view == value, true, theme)
            }),
        );
        let keep_row = (view != "quick").then(|| {
            let control = self.form_switch(keep.id, keep.store, keep.key, true, theme, cx);
            form_row(
                keep.id,
                t(cx, keep.label_key),
                RowHelp::Below(t(cx, keep.help_key.unwrap_or_default())),
                control,
                theme,
            )
            .bg(theme.background)
        });
        let preview = expanded.then(|| self.render_filter_preview(&view, theme, cx));
        div()
            .overflow_hidden()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .child(v_flex().gap_3().p_3().child(head).child(cards).children(keep_row))
            .children(preview)
    }

    /// `data-data-grid-filter-view-preview` (`SD:6808-6868`): a static sketch of the chosen view.
    fn render_filter_preview(&self, view: &str, theme: &DbxTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let mono = crate::theme::grid_font(cx).family;
        let small = |d: Div| d.text_size(ds(11.));
        let cell = |text: &'static str, width: Option<f32>| {
            small(div())
                .truncate()
                .rounded(ds(4.))
                .border_1()
                .border_color(theme.border)
                .px_2()
                .py(ds(4.))
                .when_some(width, |d, w| d.w(ds(w)).flex_shrink_0())
                .when(width.is_none(), |d| d.flex_1().min_w_0())
                .child(text)
        };
        let icon =
            |name: IconName| svg().path(name.path()).size(ds(14.)).flex_shrink_0().text_color(theme.muted_foreground);
        let quick = view == "quick";
        let top = small(h_flex())
            .h(ds(32.))
            .min_w_0()
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .child(
                h_flex().h_full().flex_shrink_0().px_2().border_r_1().border_color(theme.border).child(
                    h_flex()
                        .size(ds(20.))
                        .justify_center()
                        .rounded(ds(4.))
                        .border_1()
                        .border_color(if quick {
                            with_opacity(theme.primary, 0.4)
                        } else {
                            with_opacity(theme.border, 0.7)
                        })
                        .when(quick, |d| d.bg(with_opacity(theme.primary, 0.1)))
                        .child(svg().path(IconName::Funnel.path()).size(ds(12.)).text_color(if quick {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        })),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(ds(6.))
                    .px_2()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(div().flex_shrink_0().text_color(theme.muted_foreground).child("WHERE"))
                    .child(div().truncate().font_family(mono.clone()).child("status = 'ACTIVE'")),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(ds(6.))
                    .px_2()
                    .child(div().flex_shrink_0().text_color(theme.muted_foreground).child("ORDER BY"))
                    .child(div().truncate().font_family(mono.clone()).child("id")),
            );
        let sql_bar = |alpha: f32, boxed: bool, cx: &App| {
            small(h_flex())
                .h(ds(32.))
                .min_w_0()
                .gap_2()
                .px_2()
                .border_t_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.background, alpha))
                .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(t(cx, "grid.filterSqlPreview")))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(mono.clone())
                        .when(boxed, |d| d.rounded(ds(4.)).bg(with_opacity(theme.muted, 0.35)).px(ds(6.)).py(ds(2.)))
                        .child("WHERE status = 'ACTIVE'"),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(with_opacity(theme.muted_foreground, 0.7))
                        .child(t(cx, "grid.applyFilter")),
                )
        };
        let body = match view {
            "quick" => div().h(ds(104.)).bg(with_opacity(theme.muted, 0.05)).p_2().child(
                v_flex()
                    .w(ds(360.))
                    .max_w_full()
                    .gap_2()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .p_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .text_size(ds(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "grid.filter"))
                            .child(icon(IconName::Trash2)),
                    )
                    .child(
                        h_flex()
                            .gap(ds(6.))
                            .child(cell("status", None))
                            .child(cell("=", Some(72.)))
                            .child(cell("ACTIVE", None)),
                    ),
            ),
            "conditions" => v_flex()
                .h(ds(104.))
                .bg(with_opacity(theme.muted, 0.05))
                .child(
                    div().flex_1().p_2().child(
                        h_flex()
                            .items_center()
                            .gap(ds(6.))
                            .child(div().w(ds(18.)).flex_shrink_0().child(icon(IconName::GripVertical)))
                            .child(cell("status", None).bg(theme.background))
                            .child(cell("=", Some(92.)).bg(theme.background))
                            .child(cell("ACTIVE", None).bg(theme.background))
                            .child(h_flex().w(ds(24.)).flex_shrink_0().justify_center().child(icon(IconName::X))),
                    ),
                )
                .child(sql_bar(0.35, true, cx)),
            _ => v_flex()
                .h(ds(104.))
                .bg(with_opacity(theme.muted, 0.05))
                .child(
                    div().flex_1().px_2().py(ds(6.)).child(
                        small(h_flex())
                            .min_h(ds(28.))
                            .items_center()
                            .gap_1()
                            .border_b_1()
                            .border_color(with_opacity(theme.border, 0.45))
                            .child(div().w(ds(18.)).flex_shrink_0().child(icon(IconName::GripVertical)))
                            .child(
                                h_flex()
                                    .size(ds(14.))
                                    .flex_shrink_0()
                                    .justify_center()
                                    .border_1()
                                    .border_color(theme.primary)
                                    .bg(with_opacity(theme.primary, 0.1))
                                    .child(svg().path(IconName::Check.path()).size(ds(12.)).text_color(theme.primary)),
                            )
                            .child(div().flex_1().min_w_0().truncate().px_1().child("status"))
                            .child(div().w(ds(72.)).flex_shrink_0().truncate().px_1().child("="))
                            .child(div().flex_1().min_w_0().truncate().px_1().child("ACTIVE"))
                            .child(h_flex().w(ds(36.)).flex_shrink_0().justify_center().child(icon(IconName::Plus))),
                    ),
                )
                .child(sql_bar(0.45, false, cx)),
        };
        div()
            .id("settings-data-grid-filter-preview")
            .debug_selector(|| "settings-data-grid-filter-preview".into())
            .overflow_hidden()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(top)
            .child(body)
    }

    /// `text-sm font-medium text-muted-foreground` group heading.
    fn group_heading(text: SharedString, theme: &DbxTheme) -> Div {
        text_sm(div()).font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(text)
    }

    /// The DuckDB card (`SD:7108-7178`).
    fn render_duckdb(&mut self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let isolation = spec("settings-duckdb-worker-process-isolation");
        let workers = spec("settings-duckdb-worker-max-processes");
        let toggle = self.form_switch(isolation.id, isolation.store, isolation.key, true, theme, cx);
        let options = NumberOptions { width: 80., clamp_on_blur: true, ..NumberOptions::new(1., 16., 1.) };
        let number = self.form_number(workers.id, workers.store, workers.key, options, window, cx);
        let line = |spec: &crate::settings::fields::FieldSpec, control: AnyElement, cx: &mut Context<Self>| {
            h_flex()
                .items_start()
                .justify_between()
                .gap_4()
                .child(
                    v_flex()
                        .gap_1()
                        .child(label(t(cx, spec.label_key)))
                        .child(hint(t(cx, spec.help_key.unwrap_or_default()), theme)),
                )
                .child(div().flex_shrink_0().child(control))
        };
        let amber = if theme.dark { tailwind("amber-400") } else { tailwind("amber-600") };
        let restart = self.form_restart_dbx_button(theme, cx).map(|button| {
            h_flex()
                .id("settings-duckdb-restart-required")
                .debug_selector(|| "settings-duckdb-restart-required".into())
                .flex_wrap()
                .items_center()
                .gap_2()
                .border_t_1()
                .border_color(theme.border)
                .pt_2()
                .child(
                    text_xs(div())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(amber)
                        .child(t(cx, "settings.duckDbWorkerProcessIsolationRestartRequired")),
                )
                .child(button)
        });
        let first = line(&isolation, toggle.into_any_element(), cx);
        let second = line(&workers, number.into_any_element(), cx);
        v_flex()
            .gap_3()
            .child(Self::group_heading("DuckDB".into(), theme))
            .child(super::navigation::item_chrome(v_flex().gap_3(), theme).child(first).child(second).children(restart))
    }

    /// The date and time card: three `label + combobox` pairs (`sm:grid-cols-[1fr_0.8fr]`).
    fn render_date_time(&mut self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let sm = window.viewport_size().width >= ds_px(SM_BREAKPOINT, window);
        let mut card = super::navigation::item_chrome(v_flex().gap_3(), theme).py_3();
        let selects = self.data_tab.as_ref().map(|tab| tab.date_selects.clone()).unwrap_or_default();
        for (key, select) in selects {
            let value = global_date_time_pattern(Some(&self.draft.value(key)));
            select.update(cx, |select, cx| select.set_value(value, cx));
            let spec = spec(DATE_FORMATS.iter().find(|(k, _)| *k == key).map_or("", |(_, id)| id));
            let heading = v_flex()
                .child(label(t(cx, spec.label_key)))
                .child(hint(t(cx, spec.help_key.unwrap_or_default()), theme).mt_1());
            let control = div().w_full().child(select);
            card = card.child(if sm {
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().min_w_0().child(heading))
                    .child(div().w(ds(260.)).min_w(ds(220.)).flex_shrink_0().child(control))
            } else {
                v_flex().gap_3().child(heading).child(control)
            });
        }
        v_flex().gap_3().child(Self::group_heading(t(cx, "settings.dateTimeSection"), theme)).child(card)
    }

    /// The Data tab.
    pub(super) fn render_data(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let editor = SettingsStoreKind::Editor;
        let filter = self.render_filter_view(theme, cx);

        // "Data grid display".
        let type_colors = self.type_color_row(theme, cx);
        let table_open = self.page_size_row(
            "settings-table-open-page-size",
            t(cx, "settings.tableOpenPageSizeDescription"),
            window,
            theme,
            cx,
        );
        let page_size_description =
            t_args(cx, "settings.queryPageSizeDescription", &[("max", &format_thousands(MAX_RESULT_PAGE_SIZE as u64))]);
        let page_size = self.page_size_row("settings-query-page-size", page_size_description, window, theme, cx);
        let auto_keep = self.data_switch("settings-default-auto-keep-results", theme, cx);
        let multi = spec("settings-multi-statement-default-view");
        let multi_select = self.form_select(
            multi.id,
            editor,
            multi.key,
            vec![
                (Value::from("result"), t(cx, "tabs.tableData")),
                (Value::from("summary"), t(cx, "tabs.executionSummary")),
            ],
            Some(128.),
            theme,
            cx,
        );
        let multi = form_row(
            multi.id,
            t(cx, multi.label_key),
            RowHelp::Below(t(cx, multi.help_key.unwrap_or_default())),
            multi_select,
            theme,
        );
        let max_rows = self.query_result_max_rows_row(window, theme, cx);
        let switches: Vec<Div> = [
            "settings-infinite-scroll",
            "settings-auto-calculate-total-rows",
            "settings-show-column-comments-in-header",
            "settings-show-column-types-in-header",
            "settings-data-grid-show-transpose-field-metadata",
            "settings-colorize-data-grid-cell-types",
            "settings-show-index-indicators-in-header",
            "settings-compact-column-header-actions",
            "settings-data-grid-quick-entry",
            "settings-data-grid-auto-transpose-single-row",
            "settings-data-grid-cell-detail-button-visible",
            "settings-data-grid-crosshair-highlight",
            "settings-data-grid-show-whitespace",
            "settings-flattening-multi-line-text",
        ]
        .into_iter()
        .map(|id| self.data_switch(id, theme, cx))
        .collect();
        let display = v_flex()
            .gap_3()
            .child(Self::group_heading(t(cx, "settings.dataGridDisplay"), theme))
            .child(type_colors)
            .child(table_open)
            .child(page_size)
            .child(auto_keep)
            .child(multi)
            .child(max_rows);
        let display = switches.into_iter().fold(display, |d, row| d.child(row));

        let duckdb = self.render_duckdb(window, theme, cx);
        let date_time = self.render_date_time(window, theme, cx);

        // Redis key templates (`SD:7255-7275`): a monospace `text-xs` textarea, one template per line.
        let redis = spec("settings-redis-key-templates");
        let redis_input = self.form_lines(
            redis.id,
            editor,
            redis.key,
            Some(t(cx, "settings.redisKeyTemplatesPlaceholder")),
            window,
            cx,
        );
        let redis = v_flex()
            .id("redis-key-templates")
            .gap_3()
            .child(Self::group_heading(t(cx, "settings.redisKeyTemplatesSection"), theme))
            .child(
                v_flex()
                    .gap_2()
                    .child(label(t(cx, redis.label_key)))
                    .child(redis_input)
                    .child(hint(t(cx, redis.help_key.unwrap_or_default()), theme)),
            );

        let export = self.render_export(window, theme, cx);

        // Performance: the metadata cache limit, `Input h-8 w-24 text-right` and "MB".
        let cache = spec("settings-metadata-cache-memory-limit");
        let cache_input =
            self.form_number(cache.id, cache.store, cache.key, NumberOptions::new(16., 512., 16.), window, cx);
        let cache_row = super::navigation::item_chrome(h_flex().justify_between().gap_4(), theme)
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(label(t(cx, cache.label_key)))
                    .child(hint(t(cx, cache.help_key.unwrap_or_default()), theme)),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .child(cache_input)
                    .child(text_xs(div()).text_color(theme.muted_foreground).child("MB")),
            );
        let performance =
            v_flex().gap_3().child(Self::group_heading(t(cx, "settings.performanceSection"), theme)).child(cache_row);

        let templates = self.render_column_templates(window, theme, cx);
        let structure = v_flex()
            .gap_3()
            .child(Self::group_heading(t(cx, "settings.tableStructureSection"), theme))
            .child(self.reveal.track(COLUMN_TEMPLATES_SECTION, &self.content_scroll, templates));

        Self::form_section("settings-data")
            .child(filter)
            .child(separator(theme))
            .child(display)
            .child(duckdb)
            .child(separator(theme))
            .child(date_time)
            .child(separator(theme))
            .child(redis)
            .child(separator(theme))
            .child(export)
            .child(separator(theme))
            .child(performance)
            .child(separator(theme))
            .child(structure)
    }

    /// The export group (`SD:7277-7330`): plain rows without the `settings-item` card.
    fn render_export(&mut self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let editor = SettingsStoreKind::Editor;
        let quote = spec("settings-csv-quote-mode");
        let quote_select = self.form_select(
            quote.id,
            editor,
            quote.key,
            vec![
                (Value::from("all"), t(cx, "settings.csvQuoteModeAll")),
                (Value::from("necessary"), t(cx, "settings.csvQuoteModeNecessary")),
            ],
            Some(176.),
            theme,
            cx,
        );
        let plain_row =
            |spec: &crate::settings::fields::FieldSpec, control: AnyElement, gap: f32, cx: &mut Context<Self>| {
                h_flex()
                    .items_start()
                    .justify_between()
                    .gap(ds(gap))
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap(ds(2.))
                            .child(label(t(cx, spec.label_key)))
                            .child(hint(t(cx, spec.help_key.unwrap_or_default()), theme)),
                    )
                    .child(div().flex_shrink_0().child(control))
            };
        let quote_row = plain_row(&quote, quote_select.into_any_element(), 16., cx);

        let batch = spec("settings-export-batch-size");
        let batch_input = self.form_number(
            batch.id,
            batch.store,
            batch.key,
            NumberOptions { width: 112., height: 36., ..NumberOptions::new(100., 100_000., 100.) },
            window,
            cx,
        );
        let batch_row =
            v_flex().gap_2().child(label(t(cx, batch.label_key))).child(h_flex().gap_3().child(batch_input).child(
                text_xs(div()).text_color(theme.muted_foreground).child(t(cx, batch.help_key.unwrap_or_default())),
            ));

        let limit_enabled = spec("settings-export-row-limit-enabled");
        let limit_toggle = self.form_switch(limit_enabled.id, limit_enabled.store, limit_enabled.key, true, theme, cx);
        let limit_enabled_row = plain_row(&limit_enabled, limit_toggle.into_any_element(), 12., cx);
        let limit_on = crate::settings::editor::js_truthy(&self.draft.value("exportRowLimitEnabled"));
        let limit = spec("settings-export-row-limit");
        let limit_input = self.form_number(
            limit.id,
            limit.store,
            limit.key,
            NumberOptions {
                width: 128.,
                height: 36.,
                disabled: !limit_on,
                ..NumberOptions::new(100., 2_147_483_647., 100.)
            },
            window,
            cx,
        );
        let limit_row =
            v_flex().gap_2().child(label(t(cx, limit.label_key))).child(h_flex().gap_3().child(limit_input).child(
                text_xs(div()).text_color(theme.muted_foreground).child(if limit_on {
                    t(cx, "settings.exportRowLimitDescription")
                } else {
                    t(cx, "settings.exportRowLimitUnlimited")
                }),
            ));

        let keyset = spec("settings-query-export-keyset-optimization-enabled");
        let keyset_toggle = self.form_switch(keyset.id, keyset.store, keyset.key, true, theme, cx);
        let keyset_row = plain_row(&keyset, keyset_toggle.into_any_element(), 12., cx);

        v_flex()
            .gap_3()
            .child(Self::group_heading(t(cx, "settings.exportSection"), theme))
            .child(quote_row)
            .child(batch_row)
            .child(limit_enabled_row)
            .child(limit_row)
            .child(keyset_row)
    }

    /// The type-colour scheme dialog, while open.
    pub(super) fn type_color_scheme_dialog(&self) -> Option<Entity<TypeColorSchemeDialog>> {
        self.data_tab.as_ref().and_then(|tab| tab.scheme_dialog.clone())
    }
}

/// `Number#toLocaleString()` for an integer (`en-US`).
fn format_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_follow_to_locale_string() {
        assert_eq!(format_thousands(1_000_000), "1,000,000");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1000), "1,000");
    }
}
