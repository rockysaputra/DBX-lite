//! The text filter workbench (`components/grid/DataGridTextFilterWorkbench.vue`,
//! `lib/dataGrid/dataGridTextFilterPanel.ts`): the panel model the grid hosts when
//! `dataGridFilterEditorView` is `"text"`. The rule rows are the filter builder's (`filter::builder_popover`).
//!
//! The grid hosts it under the toolbar (`DataGrid.vue:11742-11766`) while the filter button has it
//! open, or always when `dataGridKeepFilterEditorExpanded` pins it (`isFilterEditorPinnedOpen`,
//! `DG:1233`). Its height is `dataGridTextFilterPanelHeight`, saved when a resize drag ends.

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, prelude::*, AnyElement, ClipboardItem, Context, DispatchPhase, FontWeight, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, Window,
};

use super::data_grid::DataGrid;
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::icon;
use crate::settings::editor::EditorSettingsView;
use crate::table_data::conditions::combine_where_inputs;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::{ds, rem_scale};

/// The workbench's view state: the live height while a resize drag runs (`panelHeight`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkbenchState {
    /// `(start_y, start_height)` in design px while the handle is dragged.
    pub drag: Option<(f32, f32)>,
    /// The height shown while dragging (saved on release).
    pub live_height: Option<f32>,
}

/// `isFilterEditorPinnedOpen`: a persistent view with `dataGridKeepFilterEditorExpanded` on.
pub fn pinned_open(view: &str, keep_expanded: bool) -> bool {
    (view == "conditions" || view == TEXT_VIEW) && keep_expanded
}

impl DataGrid {
    /// `isFilterEditorPinnedOpen` for the applied settings.
    pub fn filter_editor_pinned_open(&self, cx: &gpui_kit::App) -> bool {
        let keep = cx
            .try_global::<EditorSettingsView>()
            .is_some_and(|settings| settings.flag_or_default("dataGridKeepFilterEditorExpanded"));
        pinned_open(&self.filter_editor_view(cx), keep)
    }

    /// Whether the workbench shows: `canUseWhereSearch && view === "text" && effectiveFilterBuilderOpen`.
    pub fn text_filter_workbench_open(&self, cx: &gpui_kit::App) -> bool {
        self.can_use_where_search()
            && opens_for_view(&self.filter_editor_view(cx))
            && (self.filters.open || self.filter_editor_pinned_open(cx))
    }

    /// `panelHeight`: the drag's live height, else the saved `dataGridTextFilterPanelHeight`.
    pub fn text_filter_panel_height(&self, cx: &gpui_kit::App) -> f32 {
        if let Some(height) = self.filters.workbench.live_height {
            return height;
        }
        let stored = cx
            .try_global::<EditorSettingsView>()
            .and_then(|settings| settings.get("dataGridTextFilterPanelHeight"))
            .and_then(serde_json::Value::as_f64);
        normalize_height(stored)
    }

    /// `filterSqlPreview` (`DG:1653`): `WHERE` and the typed WHERE combined with the draft rules.
    pub fn filter_sql_preview(&self, cx: &gpui_kit::App) -> String {
        let (typed, _) = self.raw_condition_inputs(cx);
        match combine_where_inputs(&typed, &self.structured_where_text()) {
            Some(condition) if !condition.is_empty() => format!("WHERE {condition}"),
            _ => String::new(),
        }
    }

    /// `copyFilterSqlPreview`.
    fn copy_filter_sql_preview(&mut self, cx: &mut Context<Self>) {
        let preview = self.filter_sql_preview(cx);
        if preview.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(preview));
        crate::workspace::title_bar::Toast::show(
            t(cx, "grid.filterSqlCopied"),
            std::time::Duration::from_millis(2_000),
            cx,
        );
    }

    fn start_workbench_resize(&mut self, y: f32, cx: &mut Context<Self>) {
        let height = self.text_filter_panel_height(cx);
        self.filters.workbench.drag = Some((y / rem_scale(cx), height));
        self.filters.workbench.live_height = Some(height);
        cx.notify();
    }

    fn workbench_resize_to(&mut self, y: f32, cx: &mut Context<Self>) {
        let Some((start_y, start_height)) = self.filters.workbench.drag else { return };
        self.filters.workbench.live_height = Some(resize_by_drag(start_height, start_y, y / rem_scale(cx)));
        cx.notify();
    }

    /// `finishResize`: `update:height` saves the setting.
    fn finish_workbench_resize(&mut self, cx: &mut Context<Self>) {
        if self.filters.workbench.drag.take().is_none() {
            return;
        }
        if let Some(height) = self.filters.workbench.live_height.take() {
            crate::grid::update_grid_setting("dataGridTextFilterPanelHeight", serde_json::json!(height), cx);
        }
        cx.notify();
    }

    /// `DataGridTextFilterWorkbench` (`DataGridTextFilterWorkbench.vue:133-203`) under the toolbar.
    pub(super) fn render_text_filter_workbench(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.text_filter_workbench_open(cx) {
            return None;
        }
        // `onMounted(() => emit("ensureRule"))`.
        self.ensure_filter_rule();
        self.ensure_rule_inputs(window, cx);
        self.sync_rule_inputs(window, cx);
        let height = self.text_filter_panel_height(cx);
        let max_height = f32::from(window.viewport_size().height) / rem_scale(cx) * 0.55;
        let columns = self.filters.column_names();
        let disabled = !self.can_use_where_search();
        let no_columns = columns.is_empty();
        let column_width = super::filter::builder_popover::column_control_width(&columns);
        let rules: Vec<AnyElement> = (0..self.filters.builder.rules.len())
            .map(|index| self.render_rule(index, column_width, theme, cx))
            .collect();
        let preview = self.filter_sql_preview(cx);
        let has_preview = !preview.is_empty();
        let preview_label = preview_text(&preview, &t(cx, "grid.filterSqlPreviewEmpty"));
        let (muted, foreground, border, hover) =
            (theme.muted_foreground, theme.foreground, theme.border, super::toolbar::ghost_hover(theme));

        let small_button = |id: &'static str| {
            h_flex()
                .id(id)
                .debug_selector(move || id.into())
                .flex_shrink_0()
                .items_center()
                .h(ds(24.))
                .px(ds(6.))
                .rounded(theme.radius_md)
                .text_size(ds(12.))
                .cursor_pointer()
        };
        let add_rule = small_button("grid-text-filter-add-rule")
            .hover(move |style| style.bg(hover))
            .when(disabled || no_columns, |button| button.opacity(0.5).cursor_default())
            .when(!disabled && !no_columns, |button| {
                button.on_click(cx.listener(|this, _, _, cx| this.add_filter_rule(cx)))
            })
            .child(div().mr_1().child(icon(IconName::Plus, 14., foreground)))
            .child(t(cx, "grid.filterBuilderAddRule"));
        let preview_block = h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(ds(6.))
            .border_l_1()
            .border_color(border)
            .pl_2()
            .child(div().flex_shrink_0().text_size(ds(11.)).text_color(muted).child(t(cx, "grid.filterSqlPreview")))
            .child(
                div()
                    .debug_selector(|| "grid-text-filter-preview".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .px_1()
                    .font_family("Menlo")
                    .text_size(ds(11.))
                    .text_color(if has_preview { foreground } else { muted })
                    .child(SharedString::from(preview_label)),
            )
            .child(
                small_button("grid-text-filter-copy")
                    .w(ds(24.))
                    .px_0()
                    .justify_center()
                    .when(!has_preview, |button| button.opacity(0.5).cursor_default())
                    .when(has_preview, |button| {
                        button
                            .hover(move |style| style.bg(hover))
                            .on_click(cx.listener(|this, _, _, cx| this.copy_filter_sql_preview(cx)))
                    })
                    .child(icon(IconName::Copy, 12., foreground)),
            );
        let reset = small_button("grid-text-filter-reset")
            .border_1()
            .border_color(border)
            .bg(theme.background)
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, _, cx| this.reset_structured_filters(cx)))
            .child(div().mr_1().child(icon(IconName::RotateCcw, 12., foreground)))
            .child(t(cx, "grid.resetFilterBuilder"));
        let destructive = theme.destructive;
        let clear = small_button("grid-text-filter-clear")
            .text_color(muted)
            .hover(move |style| style.bg(hover).text_color(destructive))
            .on_click(cx.listener(|this, _, _, cx| this.clear_all_filters(cx)))
            .child(div().mr_1().child(icon(IconName::Trash2, 12., muted)))
            .child(t(cx, "grid.clearFilter"));
        let primary = theme.primary;
        let apply = small_button("grid-text-filter-apply")
            .px(ds(10.))
            .bg(primary)
            .text_color(theme.primary_foreground)
            .when(disabled, |button| button.opacity(0.5).cursor_default())
            .when(!disabled, |button| {
                button
                    .hover(move |style| style.bg(with_opacity(primary, 0.9)))
                    .on_click(cx.listener(|this, _, _, cx| this.apply_structured_filters(cx)))
            })
            .child(t(cx, "grid.applyFilter"));
        let footer = h_flex()
            .h(ds(FOOTER_HEIGHT))
            .min_w_0()
            .flex_shrink_0()
            .items_center()
            .gap(ds(6.))
            .border_t_1()
            .border_color(border)
            .bg(with_opacity(theme.background, 0.45))
            .px_2()
            .child(add_rule)
            .child(preview_block)
            .child(reset)
            .child(clear)
            .child(apply);

        // The resize handle: `absolute inset-x-0 -bottom-0.5 h-1.5`, a 40 px line in the middle.
        let handle = div()
            .id("grid-text-filter-resize")
            .debug_selector(|| "grid-text-filter-resize".into())
            .group("grid-text-filter-resize")
            .absolute()
            .left_0()
            .right_0()
            .bottom(ds(-2.))
            .h(ds(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor(gpui_kit::CursorStyle::ResizeUpDown)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.start_workbench_resize(f32::from(event.position.y), cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .h(ds(1.))
                    .w(ds(40.))
                    .bg(border)
                    .group_hover("grid-text-filter-resize", move |style| style.bg(primary)),
            );
        let dragging = self.filters.workbench.drag.is_some();
        let drag_listeners = dragging.then(|| {
            let grid = cx.weak_entity();
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let on_move = grid.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = on_move
                                .update(cx, |this, cx| this.workbench_resize_to(f32::from(event.position.y), cx));
                        }
                    });
                    let on_up = grid.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            let _ = on_up.update(cx, |this, cx| this.finish_workbench_resize(cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0()
        });
        let rule_drag = self.filters.drag.is_some().then(|| {
            let grid = cx.weak_entity();
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let on_move = grid.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = on_move.update(cx, |this, cx| this.rule_drag_move(f32::from(event.position.y), cx));
                        }
                    });
                    let on_up = grid.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            let _ = on_up.update(cx, |this, cx| this.rule_drag_end(cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0()
        });
        let select = self.render_rule_select(window, theme, cx);

        Some(
            v_flex()
                .id("grid-text-filter-workbench")
                .debug_selector(|| "grid-text-filter-workbench".into())
                .relative()
                .flex_shrink_0()
                .h(ds(height.min(max_height)))
                .border_b_1()
                .border_color(border)
                .bg(with_opacity(theme.muted, 0.1))
                .text_color(foreground)
                .child(
                    div()
                        .id("grid-text-filter-rules")
                        .debug_selector(|| "grid-text-filter-rules".into())
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .px_2()
                        .py_1()
                        .child(v_flex().min_w(ds(RULES_MIN_WIDTH)).gap(ds(6.)).children(rules)),
                )
                .child(footer)
                .child(handle)
                .children(drag_listeners)
                .children(rule_drag)
                .children(select)
                .font_weight(FontWeight::NORMAL)
                .into_any_element(),
        )
    }
}

/// `DATA_GRID_TEXT_FILTER_PANEL_HEIGHT_MIN`.
pub const PANEL_HEIGHT_MIN: f32 = 96.;
/// `DATA_GRID_TEXT_FILTER_PANEL_HEIGHT_MAX`.
pub const PANEL_HEIGHT_MAX: f32 = 420.;
/// `DATA_GRID_TEXT_FILTER_PANEL_HEIGHT_DEFAULT`.
pub const PANEL_HEIGHT_DEFAULT: f32 = 168.;
/// The footer row (`h-8`).
pub const FOOTER_HEIGHT: f32 = 32.;
/// The rule list's minimum width (`min-w-[520px]`).
pub const RULES_MIN_WIDTH: f32 = 520.;

/// The filter editor view that opens the workbench.
pub const TEXT_VIEW: &str = "text";

/// Whether the filter button opens the workbench (`dataGridFilterEditorView === "text"`).
pub fn opens_for_view(view: &str) -> bool {
    view == TEXT_VIEW
}

/// `clampHeight`.
pub fn clamp_height(height: f32) -> f32 {
    height.round().clamp(PANEL_HEIGHT_MIN, PANEL_HEIGHT_MAX)
}

/// `normalizeDataGridTextFilterPanelHeight`.
pub fn normalize_height(value: Option<f64>) -> f32 {
    match value {
        Some(value) if value.is_finite() => clamp_height(value as f32),
        _ => PANEL_HEIGHT_DEFAULT,
    }
}

/// A key on the resize handle (`resizePanelByKeyboard`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeKey {
    Up,
    Down,
    Home,
    End,
}

/// The height after a resize-handle key; Shift moves 24 px, otherwise 8.
pub fn resize_by_key(height: f32, key: ResizeKey, shift: bool) -> f32 {
    let step = if shift { 24. } else { 8. };
    clamp_height(match key {
        ResizeKey::Up => height - step,
        ResizeKey::Down => height + step,
        ResizeKey::Home => PANEL_HEIGHT_MIN,
        ResizeKey::End => PANEL_HEIGHT_MAX,
    })
}

/// The height while dragging the handle from `(start_y, start_height)` to `y`.
pub fn resize_by_drag(start_height: f32, start_y: f32, y: f32) -> f32 {
    clamp_height(start_height + y - start_y)
}

/// `addRuleFromBlankArea`: plain Shift+Enter on the rule area adds a rule.
pub fn shift_enter_adds_rule(
    shift: bool,
    alt: bool,
    ctrl: bool,
    meta: bool,
    disabled: bool,
    column_count: usize,
) -> bool {
    shift && !alt && !ctrl && !meta && !disabled && column_count > 0
}

/// The SQL preview text (`previewText`): the WHERE, or `grid.filterSqlPreviewEmpty`.
pub fn preview_text(sql_preview: &str, empty_label: &str) -> String {
    if sql_preview.is_empty() {
        empty_label.to_string()
    } else {
        sql_preview.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_filter_workbench_opens_for_text_view() {
        assert!(opens_for_view("text"));
        assert!(!opens_for_view("conditions"));
        assert_eq!(normalize_height(None), 168.);
        assert_eq!(normalize_height(Some(10.)), 96.);
        assert_eq!(normalize_height(Some(1000.)), 420.);
        assert_eq!(resize_by_key(168., ResizeKey::Up, true), 144.);
        assert_eq!(resize_by_key(168., ResizeKey::End, false), 420.);
        assert_eq!(resize_by_drag(168., 100., 150.4), 218.);
        assert!(shift_enter_adds_rule(true, false, false, false, false, 3));
        assert!(!shift_enter_adds_rule(true, false, false, false, false, 0));
        assert_eq!(preview_text("", "No conditions"), "No conditions");
        // `isFilterEditorPinnedOpen`.
        assert!(pinned_open("text", true) && pinned_open("conditions", true));
        assert!(!pinned_open("text", false) && !pinned_open("quick", true));
    }
}
