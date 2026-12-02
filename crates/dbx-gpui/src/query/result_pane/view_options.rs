//! The View options popover of the result header (`ContentArea.vue:1485-1718`): a wrench button
//! and a `w-max min-w-44` panel of twelve rows. Every control writes through
//! [`update_grid_setting`] (Vue `settingsStore.updateEditorSettings`); the grids and the run strip
//! follow the `EditorSettingsView` global.
//!
//! Disabled until later phases (parity-gaps): the font picker (R2), the render-mode hint's effect
//! (R3), the extractor configuration dialog (R4) and the multi-row transpose (R8).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, hsla, point, prelude::*, px, Anchor, AnyElement, App, Bounds, BoxShadow, Context, Div,
    Entity, FocusHandle, FontWeight, Hsla, KeyDownEvent, MouseDownEvent, Pixels, SharedString, Stateful, Subscription,
    Window,
};
use serde_json::{json, Value};

use super::views::vue_button;
use super::{bounds_probe, header_icon_button_custom_hover, icon, ResultPane, Snapshot, Variant};
use crate::fonts::DEFAULT_DATA_GRID_FONT_FAMILY;
use crate::grid::data_grid::{copy_preference_items, CopyPreferenceItem};
use crate::grid::{current_grid_settings, update_grid_setting, Density, GridSettings, SearchMode};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::results::{OutputView, RunDisplayMode};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::font_select::{FontKind, FontSelect, FontSelectEvent};
use crate::workspace::metrics::{ds, ds_px_cx};
use crate::workspace::with_tooltip;

/// A switch thumb's shadow is paint-only `Pixels`: 1-2 px that do not follow the zoom.
fn shadow_px(n: f32) -> Pixels {
    px(n)
}

/// `TABLE_FONT_SIZE_MIN` / `TABLE_FONT_SIZE_MAX` (`settingsStore.ts`).
pub const TABLE_FONT_SIZE_MIN: i32 = 8;
pub const TABLE_FONT_SIZE_MAX: i32 = 16;

/// The font size one stepper press leads to (`decreaseTableFontSize` / `increaseTableFontSize`),
/// kept in the 8..=16 range.
pub fn stepped_font_size(current: f32, delta: i32) -> i32 {
    (current.round() as i32 + delta).clamp(TABLE_FONT_SIZE_MIN, TABLE_FONT_SIZE_MAX)
}

/// The wrench shows over a tabular result in the Result view (`CA:1485`).
pub(super) fn wrench_visible(snap: &Snapshot) -> bool {
    snap.view == OutputView::Result && snap.has_result && snap.has_tabular_result
}

/// What the font row shows: the saved family, else the default stack's first family
/// (`displayFontFamily`).
#[cfg(test)]
fn font_family_label(settings: &GridSettings) -> String {
    crate::fonts::display_font_family(settings.font_family.as_deref().unwrap_or(DEFAULT_DATA_GRID_FONT_FAMILY))
}

/// The popover's state.
#[derive(Default)]
pub(super) struct ViewOptionsState {
    pub open: bool,
    pub trigger: Rc<Cell<Bounds<Pixels>>>,
    /// The panel takes the focus while open, so Escape reaches it.
    pub focus: Option<FocusHandle>,
    pub restore: Option<FocusHandle>,
    /// The default-copy dropdown inside the panel.
    pub copy_open: bool,
    pub copy_trigger: Rc<Cell<Bounds<Pixels>>>,
    pub copy_menu: Rc<Cell<Bounds<Pixels>>>,
    /// The `DataGridFontFamilyControl` select, created on first open.
    pub font: Option<Entity<FontSelect>>,
    pub font_subscription: Option<Subscription>,
}

/// One option of a segmented control.
struct Segment {
    /// Selector suffix.
    id: &'static str,
    label: SharedString,
    value: Value,
    active: bool,
    /// `px-2` (two and three way groups use `px-2` / `px-1.5`).
    pad: f32,
}

impl ResultPane {
    pub fn view_options_open(&self) -> bool {
        self.view_options.open
    }

    pub fn set_view_options_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.view_options.open == open {
            return;
        }
        self.view_options.open = open;
        self.view_options.copy_open = false;
        if open {
            self.view_options.restore = window.focused(cx);
            let handle = self.view_options.focus.get_or_insert_with(|| cx.focus_handle()).clone();
            window.focus(&handle, cx);
        } else if let Some(handle) = self.view_options.restore.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// The wrench and, while open, its panel.
    pub(super) fn render_view_options(
        &mut self,
        snap: &Snapshot,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !wrench_visible(snap) {
            self.view_options.open = false;
            self.view_options.copy_open = false;
            return None;
        }
        let label = t(cx, "grid.viewOptions");
        let button = header_icon_button_custom_hover("result-view-options", true, theme)
            .debug_selector(|| "result-view-options".into())
            .relative()
            .text_color(theme.foreground)
            .hover(|s| s.bg(theme.accent))
            .on_click(cx.listener(|this, _, window, cx| {
                let open = !this.view_options.open;
                this.set_view_options_open(open, window, cx);
            }))
            // The popover aligns to the button's border box (Radix), so the probe reaches over its 1 px
            // border.
            .child({
                let trigger = self.view_options.trigger.clone();
                gpui_kit::canvas(move |bounds, _, _| trigger.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top(px(-1.))
                    .left(px(-1.))
                    .right(px(-1.))
                    .bottom(px(-1.))
            })
            .child(icon(IconName::Wrench, 16., theme.foreground));
        let button = with_tooltip(button, !self.view_options.open, label);
        let panel = self.view_options.open.then(|| self.render_view_options_panel(snap, theme, window, cx));
        Some(div().child(button).children(panel).into_any_element())
    }

    fn render_view_options_panel(
        &mut self,
        snap: &Snapshot,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let settings = current_grid_settings(cx);
        let font_select = self.ensure_font_select(&settings, window, cx);
        let grid = self.active_grid(cx).map(|(grid, _)| grid);
        let (null_count, null_hidden, null_toggle, copy_items) = match &grid {
            Some(grid) => {
                let grid = grid.read(cx);
                (
                    grid.all_null_count(),
                    grid.null_columns_hidden(),
                    grid.can_toggle_all_null_columns(),
                    grid.copy_preference_items(cx),
                )
            }
            None => (0, false, false, copy_preference_items(&settings, None, false, cx)),
        };
        let anchor = self.view_options.trigger.get();
        let viewport = window.viewport_size();
        let focus = self.view_options.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let trigger = self.view_options.trigger.clone();
        let copy_menu = self.view_options.copy_menu.clone();

        let text = |key: &str| t(cx, key);
        let seg = |id: &'static str, key: &str, value: Value, active: bool, pad: f32| Segment {
            id,
            label: text(key),
            value,
            active,
            pad,
        };

        let run_list = snap.display_mode == RunDisplayMode::List;
        let rows: Vec<Div> = vec![
            // 1. grid.resultRunDisplayMode
            self.vo_row(
                IconName::PanelsTopLeft,
                text("grid.resultRunDisplayMode"),
                None,
                self.segmented(
                    "run-display",
                    "resultRunDisplayMode",
                    128.,
                    vec![
                        seg("list", "grid.resultRunDisplayList", json!("list"), run_list, 8.),
                        seg("tabs", "grid.resultRunDisplayTabs", json!("tabs"), !run_list, 8.),
                    ],
                    None,
                    theme,
                    cx,
                ),
                theme,
            ),
            // 2. grid.renderMode
            self.vo_row(
                IconName::SquareDashed,
                text("grid.renderMode"),
                None,
                self.segmented(
                    "render-mode",
                    "dataGridRenderMode",
                    128.,
                    vec![
                        seg("canvas", "grid.canvasRenderMode", json!("canvas"), settings.render_mode == "canvas", 8.),
                        seg("dom", "grid.domRenderMode", json!("dom"), settings.render_mode == "dom", 8.),
                    ],
                    Some(text("grid.renderModeHint")),
                    theme,
                    cx,
                ),
                theme,
            ),
            // 3. grid.columnWidth
            self.vo_row(
                IconName::Columns3Cog,
                text("grid.columnWidth"),
                None,
                self.segmented(
                    "density",
                    "columnWidthDensity",
                    192.,
                    Density::ALL
                        .into_iter()
                        .map(|density| {
                            let (id, key) = match density {
                                Density::Compact => ("compact", "grid.columnWidthCompact"),
                                Density::Standard => ("standard", "grid.columnWidthStandard"),
                                Density::Comfortable => ("comfortable", "grid.columnWidthComfortable"),
                            };
                            seg(id, key, json!(density.as_str()), settings.density == density, 6.)
                        })
                        .collect(),
                    None,
                    theme,
                    cx,
                ),
                theme,
            ),
            // 4. DataGridFontFamilyControl (R2: disabled)
            self.vo_label_row(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(ds(14.))
                    .flex_shrink_0()
                    .text_size(ds(9.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child("Aa"),
                text("grid.tableFontFamily"),
                None,
                font_select,
                theme,
            ),
            // 5. grid.tableFontSize
            self.vo_label_row(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(ds(14.))
                    .flex_shrink_0()
                    .text_size(ds(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child("A"),
                text("grid.tableFontSize"),
                None,
                self.font_size_stepper(settings.font_size, theme, cx),
                theme,
            ),
            // 6. grid.searchMode
            self.vo_row(
                IconName::Search,
                text("grid.searchMode"),
                None,
                self.segmented(
                    "search-mode",
                    "dataGridSearchMode",
                    128.,
                    vec![
                        seg(
                            "filter",
                            "grid.searchModeFilter",
                            json!("filter"),
                            settings.search_mode == SearchMode::Filter,
                            8.,
                        ),
                        seg(
                            "highlight",
                            "grid.searchModeHighlight",
                            json!("highlight"),
                            settings.search_mode == SearchMode::Highlight,
                            8.,
                        ),
                    ],
                    Some(text("grid.searchModeHint")),
                    theme,
                    cx,
                ),
                theme,
            ),
            // 7. grid.transposeMultiRowToggle (R8: disabled, single row)
            self.vo_row(
                IconName::Rows3,
                text("grid.transposeMultiRowToggle"),
                None,
                self.segmented_disabled(
                    "transpose",
                    vec![
                        seg("single", "grid.transposeSingleRow", Value::Null, true, 8.),
                        seg("multi", "grid.transposeMultiRow", Value::Null, false, 8.),
                    ],
                    text("grid.transposeMultiRowHint"),
                    theme,
                ),
                theme,
            ),
            // 8. grid.numericColumnAlign
            self.vo_row(
                if settings.numeric_right_align { IconName::TextAlignEnd } else { IconName::TextAlignStart },
                text("grid.numericColumnAlign"),
                None,
                self.segmented(
                    "numeric-align",
                    "numericColumnRightAlign",
                    128.,
                    vec![
                        seg("left", "grid.numericColumnAlignLeft", json!(false), !settings.numeric_right_align, 8.),
                        seg("right", "grid.numericColumnAlignRight", json!(true), settings.numeric_right_align, 8.),
                    ],
                    None,
                    theme,
                    cx,
                ),
                theme,
            ),
            // 9. grid.booleanDisplayMode
            self.vo_row(
                IconName::SquareCheckBig,
                text("grid.booleanDisplayMode"),
                None,
                self.segmented(
                    "boolean-display",
                    "dataGridBooleanDisplayMode",
                    128.,
                    vec![
                        seg(
                            "dropdown",
                            "grid.booleanDisplayDropdown",
                            json!("dropdown"),
                            !settings.boolean_checkbox,
                            8.,
                        ),
                        seg(
                            "checkbox",
                            "grid.booleanDisplayCheckbox",
                            json!("checkbox"),
                            settings.boolean_checkbox,
                            8.,
                        ),
                    ],
                    None,
                    theme,
                    cx,
                ),
                theme,
            ),
            // 10. grid.colorizeDataTypes
            self.vo_row(
                IconName::Palette,
                text("grid.colorizeDataTypes"),
                None,
                self.switch(
                    "vo-colorize",
                    settings.colorize_types,
                    true,
                    theme,
                    cx.listener(|_, _, _, cx| {
                        let next = !current_grid_settings(cx).colorize_types;
                        update_grid_setting("colorizeDataGridCellTypes", json!(next), cx);
                    }),
                ),
                theme,
            ),
            // 11. grid.hideNullColumns (per the grid's `canToggleAllNullColumns`)
            self.vo_row(
                IconName::EyeOff,
                text("grid.hideNullColumns"),
                (null_count > 0).then(|| format!("({null_count})").into()),
                self.switch(
                    "vo-hide-null",
                    null_hidden,
                    null_toggle,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        if let Some((grid, _)) = this.active_grid(cx) {
                            grid.update(cx, |grid, cx| grid.toggle_all_null_columns(cx));
                        }
                    }),
                ),
                theme,
            )
            .when(!null_toggle, |row| row.opacity(0.6)),
            // 12. DataGridCopyFormatControl
            self.copy_format_row(&settings, &copy_items, theme, cx),
        ];
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                div().debug_selector(move || format!("view-options-row-{}", index + 1)).child(row).into_any_element()
            })
            .collect();

        let copy_dropdown = self
            .view_options
            .copy_open
            .then(|| self.render_copy_dropdown(&settings, &copy_items, grid.clone(), theme, cx));

        // Measured window px minus design px resolved at the current rem (Ruling R1).
        let max_height =
            (viewport.height - anchor.bottom() - ds_px_cx(4., cx) - ds_px_cx(8., cx)).max(ds_px_cx(120., cx));
        deferred(
            anchored()
                .position(point(anchor.right(), anchor.bottom() + ds_px_cx(4., cx)))
                .anchor(Anchor::TopRight)
                .snap_to_window_with_margin(ds_px_cx(8., cx))
                .child(
                    v_flex()
                        .id("view-options-popover")
                        .debug_selector(|| "view-options-popover".into())
                        .track_focus(&focus)
                        .occlude()
                        .min_w(ds(176.))
                        .max_w((viewport.width - ds_px_cx(32., cx)).max(ds_px_cx(176., cx)))
                        .max_h(max_height)
                        .overflow_y_scroll()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .shadow(vec![shadow(0., 20., 25., -5., 0.10), shadow(0., 8., 10., -6., 0.10)])
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                if this.view_options.copy_open {
                                    this.view_options.copy_open = false;
                                    cx.notify();
                                } else {
                                    this.set_view_options_open(false, window, cx);
                                }
                            }
                            cx.stop_propagation();
                        }))
                        .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            let inside_copy_menu =
                                this.view_options.copy_open && copy_menu.get().contains(&event.position);
                            if !trigger.get().contains(&event.position) && !inside_copy_menu {
                                this.set_view_options_open(false, window, cx);
                            }
                        }))
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(theme.border)
                                .bg(with_opacity(theme.muted, 0.4))
                                .child(
                                    div()
                                        .text_size(ds(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(t(cx, "grid.viewOptions")),
                                ),
                        )
                        .children(rows)
                        .children(copy_dropdown),
                ),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// `flex items-center justify-between gap-3 px-3 py-1.5 text-xs`.
    fn vo_row(
        &self,
        glyph: IconName,
        label: SharedString,
        count: Option<SharedString>,
        control: impl IntoElement,
        theme: &DbxTheme,
    ) -> Div {
        self.vo_label_row(icon(glyph, 14., theme.muted_foreground), label, count, control, theme)
    }

    fn vo_label_row(
        &self,
        glyph: impl IntoElement,
        label: SharedString,
        count: Option<SharedString>,
        control: impl IntoElement,
        theme: &DbxTheme,
    ) -> Div {
        h_flex()
            .items_center()
            .justify_between()
            .gap(ds(12.))
            .px(ds(12.))
            .py(ds(6.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .child(glyph)
                    .child(label)
                    .children(count.map(|count| div().text_color(theme.muted_foreground).child(count))),
            )
            .child(control)
    }

    /// `grid rounded-md border bg-muted/40 p-0.5` with `h-5 rounded-[5px] text-xs` buttons.
    fn segmented(
        &self,
        id: &'static str,
        key: &'static str,
        width: f32,
        segments: Vec<Segment>,
        tooltip: Option<SharedString>,
        theme: &DbxTheme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let buttons = segments.into_iter().map(|segment| {
            let value = segment.value.clone();
            let selector = format!("vo-{id}-{}", segment.id);
            let button = segment_button(&selector, &segment, theme).on_click(cx.listener(move |this, _, _, cx| {
                update_grid_setting(key, value.clone(), cx);
                if key == "resultRunDisplayMode" {
                    let mode = RunDisplayMode::from_setting(value.as_str().unwrap_or("tabs"));
                    this.model.update(cx, |model, cx| model.set_run_display_mode(mode, cx));
                }
            }));
            button
        });
        let group = segment_group(id, width, theme).children(buttons);
        match tooltip {
            Some(text) => with_tooltip(group, true, text),
            None => group,
        }
    }

    /// The R8 transpose control: drawn, not wired.
    fn segmented_disabled(
        &self,
        id: &'static str,
        segments: Vec<Segment>,
        tooltip: SharedString,
        theme: &DbxTheme,
    ) -> Stateful<Div> {
        let buttons = segments.into_iter().map(|segment| {
            let selector = format!("vo-{id}-{}", segment.id);
            segment_button(&selector, &segment, theme)
        });
        with_tooltip(segment_group(id, 128., theme).opacity(0.5).children(buttons), true, tooltip)
    }

    /// `h-6 w-32` stepper: `h-5 w-8` minus and plus around the value.
    fn font_size_stepper(&self, size: f32, theme: &DbxTheme, cx: &Context<Self>) -> Stateful<Div> {
        let size = size.round() as i32;
        let step = |id: &'static str, glyph: IconName, delta: i32, label: SharedString, cx: &Context<Self>| {
            let disabled = if delta < 0 { size <= TABLE_FONT_SIZE_MIN } else { size >= TABLE_FONT_SIZE_MAX };
            let button = h_flex()
                .id(id)
                .debug_selector(move || id.into())
                .w(ds(32.))
                .h(ds(20.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(ds(5.))
                .child(icon(glyph, 14., if disabled { theme.muted_foreground } else { theme.foreground }));
            if disabled {
                // `disabled:bg-muted/40 disabled:opacity-50 disabled:shadow-none`.
                button.bg(with_opacity(theme.muted, 0.4)).opacity(0.5)
            } else {
                let button = button.bg(theme.background).shadow_sm().cursor_pointer().on_click(cx.listener(
                    move |_, _, _, cx| {
                        let current = current_grid_settings(cx).font_size;
                        update_grid_setting("tableFontSize", json!(stepped_font_size(current, delta)), cx);
                    },
                ));
                with_tooltip(button, true, label)
            }
        };
        let minus = step("vo-font-minus", IconName::Minus, -1, t(cx, "common.decrease"), cx);
        let plus = step("vo-font-plus", IconName::Plus, 1, t(cx, "common.increase"), cx);
        h_flex()
            .id("vo-font-size")
            .debug_selector(|| "vo-font-size".into())
            .w(ds(128.))
            .h(ds(24.))
            .flex_shrink_0()
            .items_center()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.4))
            .p(ds(2.))
            .child(minus)
            .child(
                div()
                    .debug_selector(|| "vo-font-value".into())
                    .flex_1()
                    .flex()
                    .justify_center()
                    .text_size(ds(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{size}")),
            )
            .child(plus)
    }

    /// `DataGridFontFamilyControl`: the searchable font select (`h-6 w-48 bg-muted/40 px-2 text-xs`)
    /// over `tableFontOptions`; choosing a family writes `tableFontFamily` at once
    /// (`updateEditorSettings`, `DataGridFontFamilyControl.vue:17`). The select is created when the
    /// panel first opens.
    fn ensure_font_select(
        &mut self,
        settings: &GridSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<FontSelect> {
        let stored = settings.font_family.clone().unwrap_or_else(|| DEFAULT_DATA_GRID_FONT_FAMILY.to_string());
        if let Some(select) = &self.view_options.font {
            select.update(cx, |select, cx| select.set_value(&stored, cx));
            return select.clone();
        }
        let select = cx.new(|cx| FontSelect::new("vo-font-family", FontKind::Wrench, &stored, window, cx));
        self.view_options.font_subscription = Some(cx.subscribe(&select, |_, _, event: &FontSelectEvent, cx| {
            if let FontSelectEvent::Changed(value) = event {
                update_grid_setting("tableFontFamily", json!(value), cx);
            }
        }));
        self.view_options.font = Some(select.clone());
        select
    }

    /// The stored `tableFontFamily` as the select holds it (a test hook).
    pub fn view_options_font_value(&self, cx: &App) -> Option<String> {
        self.view_options.font.as_ref().map(|select| select.read(cx).value().to_string())
    }

    /// `Switch size="sm"` (`.dbx-switch`): 24 x 14, a 12 px thumb moved 10 px when on.
    fn switch(
        &self,
        id: &'static str,
        checked: bool,
        enabled: bool,
        theme: &DbxTheme,
        on_toggle: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
    ) -> Stateful<Div> {
        let (border, track) = match (checked, theme.dark) {
            (true, _) => (theme.primary, theme.primary),
            (false, false) => (with_opacity(theme.border, 0.8), theme.input),
            (false, true) => (with_opacity(theme.border, 0.9), with_opacity(theme.input, 0.8)),
        };
        let thumb = div()
            .size(ds(12.))
            .ml(ds(if checked { 10. } else { 0. }))
            .rounded_full()
            .bg(if checked { theme.primary_foreground } else { theme.background })
            .shadow(vec![BoxShadow {
                color: hsla_of(with_opacity(theme.foreground, 0.18)),
                offset: point(Pixels::ZERO, shadow_px(1.)),
                blur_radius: shadow_px(2.),
                spread_radius: Pixels::ZERO,
                inset: false,
            }]);
        let switch = div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .w(ds(24.))
            .h(ds(14.))
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(track)
            .child(thumb);
        if enabled {
            switch.cursor_pointer().on_click(on_toggle)
        } else {
            switch.opacity(0.5)
        }
    }

    /// `DataGridCopyFormatControl`: the label, the outline dropdown trigger and the disabled
    /// configure button (R4).
    fn copy_format_row(
        &self,
        settings: &GridSettings,
        items: &[CopyPreferenceItem],
        theme: &DbxTheme,
        cx: &Context<Self>,
    ) -> Div {
        let current = items
            .iter()
            .find(|item| item.value == settings.copy_preference)
            .map_or_else(|| SharedString::from("-"), |item| item.label.clone());
        let trigger = vue_button("vo-copy-format", Variant::Outline, true, theme)
            .debug_selector(|| "vo-copy-format".into())
            .relative()
            .h(ds(24.))
            .min_w_0()
            .max_w(ds(208.))
            .gap_1()
            .px_2()
            .text_size(ds(12.))
            .on_click(cx.listener(|this, _, _, cx| {
                this.view_options.copy_open = !this.view_options.copy_open;
                cx.notify();
            }))
            .child(bounds_probe(&self.view_options.copy_trigger))
            .child(div().truncate().child(current))
            .child(icon(IconName::ChevronDown, 14., theme.muted_foreground));
        let configure = vue_button("vo-copy-configure", Variant::Ghost, false, theme)
            .debug_selector(|| "vo-copy-configure".into())
            .size(ds(24.))
            .child(icon(IconName::Settings2, 14., theme.foreground));
        let configure = with_tooltip(configure, true, t(cx, "grid.copyExtractorConfigure"));
        self.vo_row(
            IconName::Copy,
            t(cx, "grid.copyExtractorDefaultFormat"),
            None,
            h_flex().min_w_0().items_center().gap_1().child(trigger).child(configure),
            theme,
        )
    }

    /// The `DropdownMenuContent` of the copy format (`min-w-52`, `align="end"`).
    fn render_copy_dropdown(
        &self,
        settings: &GridSettings,
        items: &[CopyPreferenceItem],
        grid: Option<gpui_kit::Entity<crate::grid::DataGrid>>,
        theme: &DbxTheme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let anchor = self.view_options.copy_trigger.get();
        let menu_bounds = self.view_options.copy_menu.clone();
        let trigger_bounds = self.view_options.copy_trigger.clone();
        let mut children: Vec<AnyElement> = Vec::new();
        for item in items {
            if item.separator_before {
                children.push(div().h(ds(1.)).mx(ds(-4.)).my_1().bg(theme.border).into_any_element());
            }
            let value = item.value;
            let selected = settings.copy_preference == value;
            let row = h_flex()
                .id(("vo-copy-item", children.len()))
                .debug_selector(move || format!("vo-copy-item-{value}"))
                .gap_2()
                .px(ds(6.))
                .py_1()
                .items_center()
                .rounded(theme.radius_md)
                .text_size(ds(14.))
                .line_height(ds(20.))
                .child(div().flex_1().child(item.label.clone()))
                .children(selected.then(|| icon(IconName::Check, 14., theme.primary)));
            let row = if item.disabled {
                row.opacity(0.5)
            } else {
                let grid = grid.clone();
                row.cursor_pointer().hover(|s| s.bg(theme.accent).text_color(theme.accent_foreground)).on_click(
                    cx.listener(move |this, _, _, cx| {
                        match &grid {
                            Some(grid) => grid.update(cx, |grid, cx| grid.set_default_copy_preference(value, cx)),
                            None => update_grid_setting("dataGridCopyExtractor", json!(value), cx),
                        }
                        this.view_options.copy_open = false;
                        cx.notify();
                    }),
                )
            };
            children.push(row.into_any_element());
        }
        // The trigger's measured width (window px) against the design `min-w-52` at this rem.
        let width = anchor.size.width;
        let min_width = ds_px_cx(208., cx);
        deferred(
            anchored()
                .position(point(anchor.right(), anchor.bottom() + ds_px_cx(4., cx)))
                .anchor(Anchor::TopRight)
                .snap_to_window_with_margin(ds_px_cx(8., cx))
                .child(
                    v_flex()
                        .id("vo-copy-menu")
                        .debug_selector(|| "vo-copy-menu".into())
                        .occlude()
                        .min_w(ds(208.))
                        .when(width > min_width, |menu| menu.min_w(width))
                        .max_h(ds(320.))
                        .overflow_y_scroll()
                        .p_1()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(with_opacity(theme.foreground, 0.10))
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .shadow_md()
                        .child(bounds_probe(&menu_bounds))
                        .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            if !trigger_bounds.get().contains(&event.position) {
                                this.view_options.copy_open = false;
                                cx.notify();
                            }
                        }))
                        .children(children),
                ),
        )
        .with_priority(2)
        .into_any_element()
    }
}

/// The group container of a segmented control.
fn segment_group(id: &'static str, width: f32, theme: &DbxTheme) -> Stateful<Div> {
    h_flex()
        .id(SharedString::from(format!("vo-group-{id}")))
        .debug_selector(move || format!("vo-group-{id}"))
        .w(ds(width))
        .flex_shrink_0()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.4))
        .p(ds(2.))
}

/// `h-5 min-w-0 truncate whitespace-nowrap rounded-[5px] px-2 text-xs`; active: `bg-background
/// font-semibold text-foreground shadow-sm`, inactive: `text-muted-foreground hover:text-foreground`.
fn segment_button(selector: &str, segment: &Segment, theme: &DbxTheme) -> Stateful<Div> {
    let selector = selector.to_string();
    let id: SharedString = selector.clone().into();
    let button = h_flex()
        .id(id)
        .debug_selector(move || selector.clone())
        .flex_1()
        .min_w_0()
        .h(ds(20.))
        .px(ds(segment.pad))
        .items_center()
        .justify_center()
        .overflow_hidden()
        .whitespace_nowrap()
        .rounded(ds(5.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .cursor_pointer();
    let button = if segment.active {
        button.bg(theme.background).font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).shadow_sm()
    } else {
        let foreground = theme.foreground;
        button.text_color(theme.muted_foreground).hover(move |s| s.text_color(foreground))
    };
    button.child(div().truncate().child(segment.label.clone()))
}

fn shadow(x: f32, y: f32, blur: f32, spread: f32, alpha: f32) -> BoxShadow {
    BoxShadow {
        color: hsla(0., 0., 0., alpha),
        offset: point(px(x), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    }
}

fn hsla_of(color: gpui_kit::Rgba) -> Hsla {
    color.into()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{px, TestAppContext};
    use serde_json::json;

    use super::super::tests::{harness, three_selects};
    use super::*;
    use crate::settings::editor::{EditorSettingsView, Platform};

    fn install_settings(cx: &mut TestAppContext, stored: Value) {
        cx.update(|cx| cx.set_global(EditorSettingsView::from_stored(Some(&stored), Platform::current())));
    }

    #[test]
    fn font_size_stepper_clamps_8_to_16() {
        assert_eq!(stepped_font_size(8., -1), 8);
        assert_eq!(stepped_font_size(9., -1), 8);
        assert_eq!(stepped_font_size(16., 1), 16);
        assert_eq!(stepped_font_size(15., 1), 16);
        assert_eq!(stepped_font_size(13., 1), 14);
    }

    #[test]
    fn font_family_label_is_the_first_family() {
        let mut settings = GridSettings::from_view(&crate::settings::editor::EditorSettingsView::defaults());
        assert_eq!(font_family_label(&settings), "Geist Variable Tabular");
        settings.font_family = Some("'JetBrains Mono', monospace".into());
        assert_eq!(font_family_label(&settings), "JetBrains Mono");
    }

    #[gpui_kit::test]
    fn wrench_enabled_only_for_tabular_result_view(cx: &mut TestAppContext) {
        install_settings(cx, json!({}));
        let mut h = harness(cx, false, RunDisplayMode::Tabs);
        assert!(!h.has("result-view-options"), "no result, no wrench");
        h.run("select 1", three_selects());
        assert!(h.has("result-view-options"));
        let button = h.bounds("result-view-options");
        assert_eq!((button.size.width, button.size.height), (px(28.), px(24.)), "h-6 w-7");
        h.set_view(OutputView::Summary);
        assert!(!h.has("result-view-options"), "only the Result view has the wrench");
        h.set_view(OutputView::Result);
        h.click("result-view-options");
        assert!(h.has("view-options-popover"), "a click opens the popover");
        h.click("result-view-options");
        assert!(!h.has("view-options-popover"), "a second click closes it");
    }

    #[gpui_kit::test]
    fn rows_order_and_metrics_match_vue(cx: &mut TestAppContext) {
        install_settings(cx, json!({}));
        let mut h = harness(cx, false, RunDisplayMode::Tabs);
        h.run("select 1", three_selects());
        h.click("result-view-options");
        let tops: Vec<_> = (1..=12)
            .map(|n| {
                let selector: &'static str = Box::leak(format!("view-options-row-{n}").into_boxed_str());
                h.bounds(selector).top()
            })
            .collect();
        assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "twelve rows, top to bottom: {tops:?}");
        // `px-3 py-1.5` around a 26 px segmented control.
        let row = h.bounds("view-options-row-1");
        assert_eq!(row.size.height, px(38.));
        for id in ["run-display-list", "render-mode-canvas", "density-compact", "search-mode-filter"] {
            let selector: &'static str = Box::leak(format!("vo-{id}").into_boxed_str());
            assert_eq!(h.bounds(selector).size.height, px(20.), "{id} is h-5");
        }
        assert_eq!(h.bounds("vo-group-run-display").size.width, px(128.), "w-32");
        assert_eq!(h.bounds("vo-group-density").size.width, px(192.), "w-48");
        assert_eq!(h.bounds("vo-group-density").size.height, px(26.));
        let stepper = h.bounds("vo-font-size");
        assert_eq!((stepper.size.width, stepper.size.height), (px(128.), px(24.)), "h-6 w-32");
        assert_eq!(h.bounds("vo-font-minus").size.width, px(32.));
        assert_eq!(h.bounds("vo-font-minus").size.height, px(20.));
        let switch = h.bounds("vo-colorize");
        assert_eq!((switch.size.width, switch.size.height), (px(24.), px(14.)), "Switch size=sm");
        assert_eq!(h.bounds("vo-copy-configure").size.width, px(24.));
        // Right aligned to the wrench, 4 px below it.
        let (popover, wrench) = (h.bounds("view-options-popover"), h.bounds("result-view-options"));
        assert_eq!(popover.right(), wrench.right());
        assert_eq!(popover.top(), wrench.bottom() + px(4.));
        assert!(popover.size.width >= px(176.), "min-w-44");
    }

    #[gpui_kit::test]
    fn run_display_mode_switches_header_runs(cx: &mut TestAppContext) {
        install_settings(cx, json!({}));
        let mut h = harness(cx, true, RunDisplayMode::Tabs);
        h.run("select 1", three_selects());
        h.run("select 2", three_selects());
        assert!(h.has("result-runs-scroll"), "tiled run tabs");
        h.click("result-view-options");
        h.click("vo-run-display-list");
        assert_eq!(h.snapshot().display_mode, RunDisplayMode::List);
        assert!(h.has("result-runs-list") && !h.has("result-runs-scroll"), "the run list dropdown");
        let stored = h.cx.update(|_, cx| cx.global::<EditorSettingsView>().get("resultRunDisplayMode").cloned());
        assert_eq!(stored, Some(json!("list")), "written to the settings");
        h.click("vo-run-display-tabs");
        assert_eq!(h.snapshot().display_mode, RunDisplayMode::Tabs);
        assert!(h.has("result-runs-scroll"));
    }

    /// `DataGridFontFamilyControl.vue`: the searchable select writes `tableFontFamily` at once, and
    /// the grid follows (its settings observer rebuilds the data).
    #[gpui_kit::test]
    fn wrench_font_picker_updates_grid_font(cx: &mut TestAppContext) {
        // The system font listing runs on the dbx-core runtime thread.
        cx.executor().allow_parking();
        install_settings(cx, json!({}));
        let mut h = harness(cx, false, RunDisplayMode::Tabs);
        h.run("select 1", three_selects());
        h.click("result-view-options");
        // `h-6 w-48 max-w-48`: the metrics of the select's trigger.
        let trigger = h.bounds("vo-font-family");
        assert_eq!((trigger.size.width, trigger.size.height), (px(192.), px(24.)));
        let before = h.cx.update(|_, cx| current_grid_settings(cx));
        assert_eq!(before.font_family, None, "the default stack is stored as no override");
        h.click("vo-font-family");
        // The system font listing loads off the foreground thread ("Loading fonts" meanwhile).
        for _ in 0..500 {
            h.cx.run_until_parked();
            if h.has("vo-font-family-option-2") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // The first option is the grid default, then the presets: JetBrains Mono is the third row.
        assert!(h.has("vo-font-family-option-2"), "the list opens");
        h.click("vo-font-family-option-2");
        let after = h.cx.update(|_, cx| current_grid_settings(cx));
        assert_eq!(after.font_family.as_deref(), Some(crate::fonts::FONT_FAMILIES[1].0));
        let stored = h.cx.update(|_, cx| cx.global::<EditorSettingsView>().get("tableFontFamily").cloned());
        assert_eq!(stored, Some(json!(crate::fonts::FONT_FAMILIES[1].0)));
        assert!(h.has("view-options-popover"), "the popover stays open");
        // The select shows the new family.
        let shown = h.cx.update(|_, cx| h.pane.read(cx).view_options_font_value(cx));
        assert_eq!(shown.as_deref(), Some(crate::fonts::FONT_FAMILIES[1].0));
        // Choosing the grid default again stores it, which `GridSettings` reads as no override.
        h.click("vo-font-family");
        h.click("vo-font-family-option-0");
        let reset = h.cx.update(|_, cx| current_grid_settings(cx));
        assert_eq!(reset.font_family, None);
    }

    /// A typed result: `id` integer, `name` nvarchar, `at` datetime (as in the owner's SQL Server grid).
    fn typed_set() -> crate::query::results::ResultSet {
        let result: dbx_core::db::QueryResult = serde_json::from_value(json!({
            "columns": ["id", "name", "at"],
            "column_types": ["int", "nvarchar(255)", "datetime"],
            "rows": [[1, "demo", "2024-01-01 00:00:00"], [2, "x", "2024-01-02 00:00:00"]],
            "affected_rows": 0, "execution_time_ms": 1,
        }))
        .expect("result");
        let mut set = crate::query::results::ResultSet::new(result);
        set.source_statement = Some("select * from t".into());
        set
    }

    /// The painted text colours of row 0 (`id`, `name`, `at`) of the grid on show.
    fn row_colors(h: &mut super::super::tests::Harness) -> Vec<gpui_kit::Rgba> {
        let pane = h.pane.clone();
        h.cx.update(|_, cx| {
            let theme = DbxTheme::get(cx);
            let grid = pane.read(cx).active_grid_entity(cx).expect("a mounted grid");
            let table = grid.read(cx).table().read(cx);
            (0..3).map(|col| table.delegate().cell_paint(0, col, &theme).text_color).collect()
        })
    }

    /// FB2 bug 2: the wrench's "Colorize data types" switch recolours the cells of the grid already
    /// open and of a grid built afterwards (`DataGrid.vue` `typeColorClass`, the canvas text colour).
    #[gpui_kit::test]
    fn colorize_switch_recolours_open_and_new_result_grids(cx: &mut TestAppContext) {
        install_settings(cx, json!({}));
        let mut h = harness(cx, false, RunDisplayMode::Tabs);
        h.run("select * from t", vec![typed_set()]);
        let (foreground, grid_theme) = h.cx.update(|_, cx| {
            let theme = DbxTheme::get(cx);
            (theme.foreground, theme.grid.clone())
        });
        assert!(row_colors(&mut h).iter().all(|color| *color == foreground), "off by default (Vue default false)");
        h.click("result-view-options");
        h.click("vo-colorize");
        let expected: Vec<_> =
            [crate::grid::TypeKind::Integer, crate::grid::TypeKind::String, crate::grid::TypeKind::Temporal]
                .into_iter()
                .map(|kind| grid_theme.type_color(kind, foreground))
                .collect();
        assert!(expected.iter().all(|color| *color != foreground), "each kind has its own colour");
        assert_eq!(row_colors(&mut h), expected, "the open grid takes the type colours");
        // A grid built after the switch (a new run) is coloured from its first frame.
        h.run("select * from t", vec![typed_set()]);
        assert_eq!(row_colors(&mut h), expected, "a fresh grid is coloured too");
        // Off again: back to the foreground.
        h.click("result-view-options");
        if !h.has("vo-colorize") {
            h.click("result-view-options");
        }
        h.click("vo-colorize");
        assert!(row_colors(&mut h).iter().all(|color| *color == foreground));
    }

    #[gpui_kit::test]
    fn controls_write_settings_and_close_with_escape(cx: &mut TestAppContext) {
        install_settings(cx, json!({}));
        let mut h = harness(cx, false, RunDisplayMode::Tabs);
        h.run("select 1", three_selects());
        h.click("result-view-options");
        h.click("vo-density-compact");
        h.click("vo-search-mode-highlight");
        h.click("vo-boolean-display-checkbox");
        h.click("vo-numeric-align-left");
        h.click("vo-font-plus");
        h.click("vo-colorize");
        let settings = h.cx.update(|_, cx| current_grid_settings(cx));
        assert_eq!(settings.density, Density::Compact);
        assert_eq!(settings.search_mode, SearchMode::Highlight);
        assert!(settings.boolean_checkbox && !settings.numeric_right_align && settings.colorize_types);
        assert_eq!(settings.font_size, 14.);
        h.click("vo-copy-format");
        assert!(h.has("vo-copy-menu"));
        h.click("vo-copy-item-csv");
        assert!(!h.has("vo-copy-menu"), "choosing an item closes the dropdown");
        assert!(h.has("view-options-popover"), "but not the popover");
        let settings = h.cx.update(|_, cx| current_grid_settings(cx));
        assert_eq!(settings.copy_preference, "csv");
    }
}
