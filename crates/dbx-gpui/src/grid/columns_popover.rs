//! The Columns popover (`DataGridColumnLayoutPopover.vue`): a checkbox list with drag reorder over
//! every column of the result, and the invert / reset order / show all actions. Every change goes
//! through [`DataGrid::edit_columns`], which saves the layout for the grid's layout scope.
//!
//! Not ported (parity-gaps.md): the virtual window above 80 columns (the list renders every row),
//! the floating drag preview, the 120 ms row shift animation and the list autoscroll while
//! dragging.

use crate::workspace::metrics::{ds, ds_px_cx, rem_scale};
use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, Anchor, AnyElement, Context, DispatchPhase, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString,
};

use super::data_grid::DataGrid;
use super::toolbar::{ghost_hover, popover_surface, topbar_button, ColumnDrag, ToolbarPopover};
use super::toolbar_rules::{
    filter_column_lookup, layout_drop_target, ColumnLookupItem, LAYOUT_DRAG_THRESHOLD, LAYOUT_ROW_HEIGHT,
    LAYOUT_VIEWPORT_HEIGHT,
};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::{bounds_probe, icon};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

/// The popover's `w-72`.
pub const COLUMNS_WIDTH: f32 = 288.;

impl DataGrid {
    /// `filteredColumnLayoutOptions(query)`.
    pub fn column_layout_matches(&self, cx: &gpui_kit::App) -> Vec<ColumnLookupItem> {
        filter_column_lookup(&self.column_layout_options(), self.toolbar.columns_search.read(cx).value().as_ref())
    }

    /// `hiddenColumnCount`.
    pub fn hidden_column_count(&self) -> usize {
        let columns = self.columns();
        columns.order().iter().filter(|col| columns.is_hidden(**col)).count()
    }

    /// A drag moved (window mouse move): past 5 px it becomes active and tracks the drop target.
    pub(super) fn columns_drag_move(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        pressed: Option<MouseButton>,
        cx: &mut Context<Self>,
    ) {
        let Some(mut drag) = self.toolbar.drag else { return };
        if pressed != Some(MouseButton::Left) {
            self.toolbar.drag = None;
            cx.notify();
            return;
        }
        // Design px (R1): the rows are `LAYOUT_ROW_HEIGHT`; window values go over the UI scale.
        let s = rem_scale(cx);
        let moved = f32::from(position.x - drag.start.x).hypot(f32::from(position.y - drag.start.y)) / s;
        if !drag.active && moved < LAYOUT_DRAG_THRESHOLD {
            return;
        }
        drag.active = true;
        let list_top = f32::from(self.toolbar.columns_list.get().origin.y) / s;
        let scroll_top = -f32::from(self.toolbar.columns_scroll.offset().y) / s;
        let count = self.column_layout_options().len();
        drag.target = Some(layout_drop_target(f32::from(position.y) / s, list_top, scroll_top, count, drag.from));

        self.toolbar.drag = Some(drag);
        cx.notify();
    }

    /// The release: commits when the drag was active and the position changed.
    pub(super) fn columns_drag_end(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.toolbar.drag.take() else { return };
        if let (true, Some((_, to))) = (drag.active, drag.target) {
            if to != drag.from {
                self.move_displayable_column(drag.from, to, cx);
            }
        }
        cx.notify();
    }

    /// The window-wide listeners of a drag in progress (Vue's `window` pointer listeners).
    pub(super) fn column_drag_listeners(&self, cx: &mut Context<Self>) -> AnyElement {
        let grid = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let on_move = grid.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let _ = on_move
                            .update(cx, |this, cx| this.columns_drag_move(event.position, event.pressed_button, cx));
                    }
                });
                let on_up = grid.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        let _ = on_up.update(cx, |this, cx| this.columns_drag_end(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    pub(super) fn render_columns_button(
        &mut self,
        compact: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let open = self.toolbar.open == Some(ToolbarPopover::Columns);
        let label: SharedString = t(cx, "grid.columnVisibility");
        let hidden = self.hidden_column_count();
        let visible = self.columns().visible().len();
        let displayable = self.columns().column_count();
        let accent = theme.accent;
        let button = topbar_button("grid-columns", compact)
            .gap_1()
            .text_color(theme.foreground)
            .when(compact, |button| button.w(ds(24.)).gap_0().px_0())
            .when(hidden > 0 || open, |button| button.bg(accent))
            .hover(move |style| style.bg(accent))
            .on_click(cx.listener(|this, _, window, cx| {
                let next = (this.toolbar.open != Some(ToolbarPopover::Columns)).then_some(ToolbarPopover::Columns);
                this.set_popover(next, window, cx);
            }))
            .child(bounds_probe(&self.toolbar.columns_bounds))
            .child(icon(IconName::ListChecks, 14., theme.foreground))
            .children((!compact).then(|| div().child(label.clone())))
            .children((!compact && hidden > 0).then(|| div().child(format!("{visible}/{displayable}"))));
        let button = with_tooltip(button, !open, label).into_any_element();
        let panel = open.then(|| self.render_columns_panel(theme, cx));
        (button, panel)
    }

    fn render_columns_panel(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let anchor = self.toolbar.columns_bounds.get();
        let trigger = self.toolbar.columns_bounds.clone();
        let options = self.column_layout_matches(cx);
        let reorder = self.toolbar.columns_search.read(cx).value().trim().is_empty();
        let muted = theme.muted_foreground;
        let visible = self.columns().visible().len();
        let displayable = self.columns().column_count();
        let hidden = self.hidden_column_count();
        let has_custom_order = self.columns().has_custom_order();
        let dragged = self.toolbar.drag.filter(|drag| drag.active).map(|drag| drag.from);
        let insertion =
            self.toolbar.drag.and_then(|drag| drag.active.then_some(drag.target).flatten()).map(|(at, _)| at);

        let rows: Vec<_> = options
            .iter()
            .map(|option| {
                let (index, position, checked) = (option.index, option.display_position, option.visible);
                let selector = |kind: &str| format!("grid-columns-{kind}-{position}");
                let (row_selector, grip_selector, toggle_selector) =
                    (selector("row"), selector("grip"), selector("toggle"));
                let grip = div()
                    .id(("grid-columns-grip", position))
                    .debug_selector(move || grip_selector.clone())
                    .flex_shrink_0()
                    .size(ds(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(gpui_kit::rgba(0))
                    .text_color(muted)
                    .child(icon(IconName::GripVertical, 14., muted))
                    .map(|grip| {
                        if reorder {
                            grip.cursor_move()
                                .hover(|style| style.border_color(theme.border).bg(theme.background))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                        this.toolbar.drag = Some(ColumnDrag {
                                            from: position,
                                            start: event.position,
                                            active: false,
                                            target: None,
                                        });
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                )
                        } else {
                            grip.opacity(0.3)
                        }
                    });
                let check_box = div()
                    .size(ds(16.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(ds(4.))
                    .border_1()
                    .map(|boxed| {
                        if checked {
                            boxed.border_color(theme.primary).bg(theme.primary).child(icon(
                                IconName::Check,
                                12.,
                                theme.primary_foreground,
                            ))
                        } else {
                            boxed.border_color(theme.border).bg(theme.background)
                        }
                    });
                let toggle = h_flex()
                    .id(("grid-columns-toggle", position))
                    .debug_selector(move || toggle_selector.clone())
                    .h_full()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .text_left()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_column_visibility(index, cx)))
                    .child(div().w(ds(24.)).flex_shrink_0().child(check_box))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_baseline()
                            .gap(ds(6.))
                            .child(div().truncate().font_family("Menlo").text_size(ds(12.)).child(option.name.clone()))
                            .children(
                                option.comment.clone().map(|comment| {
                                    div().truncate().text_size(ds(10.)).text_color(muted).child(comment)
                                }),
                            ),
                    );
                h_flex()
                    .id(("grid-columns-row", position))
                    .debug_selector(move || row_selector.clone())
                    .w_full()
                    .h(ds(LAYOUT_ROW_HEIGHT))
                    .flex_shrink_0()
                    .items_center()
                    .px_1()
                    .text_size(ds(12.))
                    .hover(|style| style.bg(theme.accent))
                    .when(dragged == Some(position), |row| row.opacity(0.25))
                    .child(div().w(ds(24.)).flex_shrink_0().flex().justify_center().child(grip))
                    .child(toggle)
            })
            .collect();
        let indicator = insertion.map(|at| {
            div()
                .absolute()
                .left(ds(4.))
                .right(ds(4.))
                .top(ds(at as f32 * LAYOUT_ROW_HEIGHT - 1.))
                .h(ds(2.))
                .rounded_full()
                .bg(theme.primary)
        });
        let empty = options.is_empty().then(|| {
            div()
                .px_2()
                .py(ds(24.))
                .text_center()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(muted)
                .child(t(cx, "grid.noSearchResults"))
        });
        let hint: SharedString = format!(
            "{} {}",
            t(cx, "grid.columnVisibilityHint"),
            t(cx, if reorder { "grid.columnReorderHint" } else { "grid.columnReorderSearchHint" })
        )
        .into();
        let action = |id: &'static str, key: &str, enabled: bool, cx: &mut Context<Self>| {
            let label = t(cx, key);
            let hover = ghost_hover(theme);
            let button = h_flex()
                .id(id)
                .debug_selector(move || id.to_owned())
                .h(ds(28.))
                .px_2()
                .items_center()
                .justify_center()
                .rounded(ds(6.))
                .text_size(ds(12.))
                .whitespace_nowrap()
                .child(label);
            if enabled {
                button.cursor_pointer().hover(move |style| style.bg(hover))
            } else {
                button.opacity(0.5)
            }
        };
        let invert = action("grid-columns-invert", "grid.invertColumnVisibility", displayable > 1, cx);
        let reset = action("grid-columns-reset", "grid.resetColumnOrder", has_custom_order, cx);
        let show_all = action("grid-columns-show-all", "grid.showAllColumns", hidden > 0, cx);
        let invert = if displayable > 1 {
            invert.on_click(cx.listener(|this, _, _, cx| this.invert_column_visibility(cx)))
        } else {
            invert
        };
        let reset = if has_custom_order {
            reset.on_click(cx.listener(|this, _, _, cx| this.reset_column_order(cx)))
        } else {
            reset
        };
        let show_all = if hidden > 0 {
            show_all.on_click(cx.listener(|this, _, _, cx| this.show_all_columns(cx)))
        } else {
            show_all
        };

        deferred(
            anchored()
                .position(point(anchor.right(), anchor.bottom() + ds_px_cx(4., cx)))
                .anchor(Anchor::TopRight)
                .snap_to_window_with_margin(ds_px_cx(8., cx))
                .child(
                    popover_surface(theme)
                        .id("grid-columns-popover")
                        .debug_selector(|| "grid-columns-popover".into())
                        .w(ds(COLUMNS_WIDTH))
                        .shadow(super::toolbar::shadow_xl(cx))
                        .overflow_hidden()
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                // `onWindowKeyDown`: Escape cancels a drag first.
                                if this.toolbar.drag.take().is_some() {
                                    cx.notify();
                                } else {
                                    this.set_popover(None, window, cx);
                                }
                            }
                            cx.stop_propagation();
                        }))
                        .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if !trigger.get().contains(&event.position) {
                                this.set_popover(None, window, cx);
                            }
                        }))
                        .child(
                            h_flex()
                                .justify_between()
                                .gap_2()
                                .px_2()
                                .py(ds(6.))
                                .border_b_1()
                                .border_color(theme.border)
                                .bg(with_opacity(theme.muted, 0.4))
                                .child(
                                    div()
                                        .text_size(ds(12.))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .child(t(cx, "grid.columnVisibility")),
                                )
                                .child(
                                    div()
                                        .text_size(ds(10.))
                                        .text_color(muted)
                                        .debug_selector(|| "grid-columns-count".into())
                                        .child(format!("{visible}/{displayable}")),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap(ds(6.))
                                .px_2()
                                .py(ds(6.))
                                .items_center()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(icon(IconName::Search, 14., muted))
                                .child(
                                    div().min_w_0().flex_1().h(ds(24.)).text_size(ds(12.)).child(
                                        Input::new(&self.toolbar.columns_search).appearance(false).bordered(false),
                                    ),
                                ),
                        )
                        .child(
                            div().relative().child(bounds_probe(&self.toolbar.columns_list)).child(
                                div()
                                    .id("grid-columns-list")
                                    .debug_selector(|| "grid-columns-list".into())
                                    .max_h(ds(LAYOUT_VIEWPORT_HEIGHT))
                                    .overflow_y_scroll()
                                    .track_scroll(&self.toolbar.columns_scroll)
                                    .child(v_flex().relative().children(rows).children(indicator))
                                    .children(empty),
                            ),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .px_2()
                                .py(ds(6.))
                                .border_t_1()
                                .border_color(theme.border)
                                .bg(with_opacity(theme.muted, 0.3))
                                .child(div().text_size(ds(11.)).line_height(ds(16.)).text_color(muted).child(hint))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_end()
                                        .gap_1()
                                        .child(invert)
                                        .child(reset)
                                        .child(show_all),
                                ),
                        ),
                ),
        )
        .with_priority(1)
        .into_any_element()
    }
}
