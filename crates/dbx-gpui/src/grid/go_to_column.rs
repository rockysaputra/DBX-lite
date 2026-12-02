//! The Go to column popover (`DataGrid.vue:11668-11716`, `1885-2145`): a search box over the
//! result's columns; arrows and Enter pick one, which scrolls the grid to it.

use crate::workspace::metrics::{ds, ds_px_cx};
use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, Anchor, AnyElement, Context, KeyDownEvent, MouseDownEvent,
    SharedString, Window,
};

use super::data_grid::DataGrid;
use super::toolbar::{ghost_hover, popover_surface, topbar_button, ToolbarPopover};
use super::toolbar_rules::{filter_column_lookup, ColumnLookupItem};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::{bounds_probe, icon};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

/// The popover's `w-56`.
pub const GO_TO_WIDTH: f32 = 224.;

impl DataGrid {
    /// The text in the search box.
    pub fn go_to_column_search(&self, cx: &gpui_kit::App) -> String {
        self.toolbar.goto_search.read(cx).value().to_string()
    }

    /// `filteredGoToColumns`.
    pub fn go_to_column_matches(&self, cx: &gpui_kit::App) -> Vec<ColumnLookupItem> {
        filter_column_lookup(&self.column_lookup_items(), &self.go_to_column_search(cx))
    }

    /// The highlighted row (`goToColumnSelectedIndex`).
    pub fn go_to_column_selected(&self) -> usize {
        self.toolbar.goto_selected
    }

    /// `openGoToColumn`: false without displayable columns. Already open: the search resets
    /// and keeps the focus.
    pub fn open_go_to_column(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.result().columns.is_empty() {
            return false;
        }
        if self.toolbar.open == Some(ToolbarPopover::GoTo) {
            self.toolbar.open = None;
        }
        self.set_popover(Some(ToolbarPopover::GoTo), window, cx);
        true
    }

    /// `scrollToColumn`: close, clear the search, scroll, and give the focus back to the grid.
    pub fn pick_go_to_column(&mut self, column: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.set_popover(None, window, cx);
        self.scroll_to_column(column, cx);
    }

    /// `onGoToColumnKeydown` (+ `moveGoToColumnSelection`): ArrowUp/ArrowDown wrap, Enter picks the
    /// highlighted column, Escape closes. `true` when the key was handled.
    pub fn go_to_column_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let matches = self.go_to_column_matches(cx);
        match key {
            "down" | "up" => {
                let count = matches.len();
                if count > 0 {
                    let step = if key == "down" { 1 } else { count - 1 };
                    self.toolbar.goto_selected = (self.toolbar.goto_selected + step) % count;
                    self.toolbar.goto_scroll.scroll_to_item(self.toolbar.goto_selected);
                    cx.notify();
                }
                true
            }
            "enter" => match matches.get(self.toolbar.goto_selected) {
                Some(item) => {
                    let index = item.index;
                    self.pick_go_to_column(index, window, cx);
                    true
                }
                None => false,
            },
            "escape" => {
                self.set_popover(None, window, cx);
                true
            }
            _ => false,
        }
    }

    pub(super) fn render_go_to_column(
        &mut self,
        compact: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let open = self.toolbar.open == Some(ToolbarPopover::GoTo);
        let label: SharedString = t(cx, "grid.goToColumn");
        let (primary, hover) = (theme.primary, ghost_hover(theme));
        let color = if open { primary } else { theme.foreground };
        let size = if compact { 12. * 0.96 } else { 12. };
        let button = topbar_button("grid-goto", compact)
            .text_color(color)
            .when(open, |button| button.bg(with_opacity(primary, 0.1)))
            .when(!open, |button| button.hover(move |style| style.bg(hover)))
            .on_click(cx.listener(|this, _, window, cx| {
                let next = (this.toolbar.open != Some(ToolbarPopover::GoTo)).then_some(ToolbarPopover::GoTo);
                if next.is_some() {
                    this.open_go_to_column(window, cx);
                } else {
                    this.set_popover(None, window, cx);
                }
            }))
            .child(bounds_probe(&self.toolbar.goto_bounds))
            .child(div().flex_shrink_0().flex().items_center().when(!compact, |glyph| glyph.mr(ds(4.))).child(icon(
                IconName::Columns3,
                size,
                color,
            )))
            .children((!compact).then(|| {
                div()
                    .h(ds(16.))
                    .max_w(ds(128.))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .child(label.clone())
            }));
        let button = with_tooltip(button, !open, label).into_any_element();
        let panel = open.then(|| self.render_go_to_panel(theme, cx));
        (button, panel)
    }

    fn render_go_to_panel(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let anchor = self.toolbar.goto_bounds.get();
        let trigger = self.toolbar.goto_bounds.clone();
        let query = self.go_to_column_search(cx);
        let matches = self.go_to_column_matches(cx);
        let selected = self.toolbar.goto_selected.min(matches.len().saturating_sub(1));
        let muted = theme.muted_foreground;

        let rows = matches.iter().enumerate().map(|(position, item)| {
            let column = item.index;
            let selector = format!("grid-goto-row-{position}");
            v_flex()
                .id(("grid-goto-row", position))
                .debug_selector(move || selector.clone())
                .w_full()
                .px_2()
                .py(ds(6.))
                .gap(ds(2.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_left()
                .cursor_pointer()
                .when(position == selected, |row| row.bg(theme.accent).text_color(theme.accent_foreground))
                .hover(|style| style.bg(theme.accent).text_color(theme.accent_foreground))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.toolbar.goto_selected != position {
                        this.toolbar.goto_selected = position;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.pick_go_to_column(column, window, cx)))
                .child(
                    h_flex()
                        .w_full()
                        .gap_x_2()
                        .items_center()
                        .child(div().min_w_0().flex_1().truncate().child(item.name.clone()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family("Menlo")
                                .text_size(ds(10.))
                                .text_color(muted)
                                .child(format!("#{}", item.index + 1)),
                        ),
                )
                .children(item.comment.clone().map(|comment| {
                    div().min_w_0().truncate().text_size(ds(11.)).line_height(ds(16.)).text_color(muted).child(comment)
                }))
        });
        let empty = matches.is_empty().then(|| {
            div()
                .px_2()
                .py(ds(12.))
                .text_center()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(muted)
                .child(t(cx, "grid.noColumnsFound"))
        });
        let clear = (!query.is_empty()).then(|| {
            div()
                .id("grid-goto-clear")
                .debug_selector(|| "grid-goto-clear".into())
                .absolute()
                .right(ds(6.))
                .top(ds(9.))
                .cursor_pointer()
                .child(icon(IconName::X, 14., muted))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toolbar.goto_search.update(cx, |input, cx| input.set_value("", window, cx));
                }))
        });

        deferred(
            anchored()
                .position(point(anchor.right(), anchor.bottom() + ds_px_cx(4., cx)))
                .anchor(Anchor::TopRight)
                .snap_to_window_with_margin(ds_px_cx(8., cx))
                .child(
                    // Up, Down, Home and End would end in the focused search Input.
                    crate::widgets::searchable_select::capture_list_keys(
                        popover_surface(theme).id("grid-goto-popover"),
                        cx,
                        |this: &mut Self, key, window, cx| match key.as_str() {
                            "up" | "down" => this.go_to_column_key(key.as_str(), window, cx),
                            _ => false,
                        },
                    )
                    .debug_selector(|| "grid-goto-popover".into())
                    .w(ds(GO_TO_WIDTH))
                    .p_2()
                    // `PopoverContent` base `flex flex-col gap-2.5` (`ui/popover/PopoverContent.vue:30`).
                    .flex()
                    .flex_col()
                    .gap(ds(10.))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        this.go_to_column_key(event.keystroke.key.as_str(), window, cx);
                        // The popover is teleported in Vue: no key reaches `onGridKeydown`.
                        cx.stop_propagation();
                    }))
                    .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        if !trigger.get().contains(&event.position) {
                            this.set_popover(None, window, cx);
                        }
                    }))
                    .child(
                        div()
                            .relative()
                            .mb_1()
                            .h(ds(32.))
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(ds(12.))
                            .child(div().absolute().left(ds(8.)).top(ds(8.)).child(icon(IconName::Search, 14., muted)))
                            .child(
                                div()
                                    .size_full()
                                    .pl(ds(28.))
                                    .pr(ds(24.))
                                    .child(Input::new(&self.toolbar.goto_search).appearance(false).bordered(false)),
                            )
                            .children(clear),
                    )
                    .child(
                        v_flex()
                            .id("grid-goto-list")
                            .debug_selector(|| "grid-goto-list".into())
                            .max_h(ds(224.))
                            .overflow_y_scroll()
                            .track_scroll(&self.toolbar.goto_scroll)
                            .rounded(ds(4.))
                            .border_1()
                            .border_color(theme.border)
                            .children(rows)
                            .children(empty),
                    ),
                ),
        )
        .with_priority(1)
        .into_any_element()
    }
}
