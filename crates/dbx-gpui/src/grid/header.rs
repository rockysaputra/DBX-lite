//! One result-grid column header (`components/grid/DataGridColumnHeader.vue`, "DGH") with the
//! actions slot `DataGrid.vue` fills (`DG:12121-12245`), its column-info tooltip
//! (`DGH:79-120`), the 6 px resize handle (`DGH:124`) and the header dropdowns
//! (`LightDropdownMenu` with the sort and column-action items).
//!
//! The cell is absolute over gpui-component's header cell (Task 3), so it spans the column. The
//! inner `TableState` does the column drag (`col_movable` + `TableDelegate::move_column`).

use crate::workspace::metrics::{ds, ds_px_cx, rem_px};
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    anchored, canvas, deferred, div, point, px, rgb, svg, AnyElement, AnyView, App, AppContext as _, Bounds, BoxShadow,
    ClickEvent, Context, Entity, Font, FontWeight, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Render, Rgba, SharedString, StatefulInteractiveElement as _, Styled, Subscription,
    WeakEntity, Window,
};

use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{ui_font, with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

use super::data_grid::{DataGrid, IndexKind};
use super::delegate::{grid_text, GRID_HEADER_META_FONT_SIZE, GRID_HEADER_META_LINE, GRID_HEADER_NAME_LINE};
use super::menus::{GridMenuAction, GridMenuEntry};
use super::selection::Mods;
use super::sort::{SortDir, SortState};
use super::widths::measure_text;

/// `px-2` / `py-1.5` (`DGH:65`).
pub const HEADER_PADDING_X: f32 = 8.;
pub const HEADER_PADDING_Y: f32 = 6.;
/// `gap-1` between the index icon, the text column and the actions (`DGH:75`).
pub const HEADER_GAP: f32 = 4.;
/// The index icon `h-3 w-3` (`DGH:77-78`).
pub const INDEX_ICON: f32 = 12.;
/// The sort / chevron / formatter / filter buttons `h-4 w-4` (`DG:12146, 12177`).
pub const ACTION_BUTTON: f32 = 16.;
/// Their icons: `h-3 w-3` (sort, chevron); `h-3.5 w-3.5` (formatter, filter).
pub const ACTION_ICON: f32 = 12.;
pub const ACTION_ICON_LARGE: f32 = 14.;
/// The resize handle `w-1.5` (`DGH:124`).
pub const RESIZE_HANDLE: f32 = 6.;
/// `.data-grid-header-cell--frozen-separator` `border-right: 2px` (`DGH:154-156`).
pub const FROZEN_SEPARATOR: f32 = 2.;
/// `LightDropdownMenu` `sideOffset` (4) and its viewport margin (8).
const DROPDOWN_OFFSET: f32 = 4.;
const DROPDOWN_MARGIN: f32 = 8.;

/// Which header dropdown is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderDropdown {
    /// The sort button (`DG:12128-12160`).
    Sort,
    /// The chevron (`DG:12161-12188`).
    Actions,
}

/// `columnIndexColorClass` (`dataGridColumnIndexIcon.ts:54-64`): Tailwind v4 `orange-500`,
/// `red-500`, `green-500`.
pub fn index_color(kind: IndexKind) -> Rgba {
    match kind {
        IndexKind::Primary => rgb(0xff6900),
        IndexKind::Unique => rgb(0xfb2c36),
        IndexKind::Index => rgb(0x00c950),
    }
}

/// The index icon: `KeyRound` for a primary key, else `Hash`.
pub fn index_icon(kind: IndexKind) -> IconName {
    match kind {
        IndexKind::Primary => IconName::KeyRound,
        IndexKind::Unique | IndexKind::Index => IconName::Hash,
    }
}

/// `grid.columnPrimaryIndex` / `columnUniqueIndex` / `columnRegularIndex`.
pub fn index_label_key(kind: IndexKind) -> &'static str {
    match kind {
        IndexKind::Primary => "grid.columnPrimaryIndex",
        IndexKind::Unique => "grid.columnUniqueIndex",
        IndexKind::Index => "grid.columnRegularIndex",
    }
}

/// Tailwind v4 `gray-200` / `gray-800` (the chevron's hover).
fn gray_hover(theme: &DbxTheme) -> Rgba {
    if theme.dark {
        rgb(0x1e2939)
    } else {
        rgb(0xe5e7eb)
    }
}

/// `shadow-sm`.
fn shadow_sm(cx: &gpui_kit::App) -> Vec<BoxShadow> {
    let rem = rem_px(cx);
    let layer = |y: f32, blur: f32, spread: f32| BoxShadow {
        color: gpui_kit::rgba(0x0000001a).into(),
        offset: point(px(0.), ds(y).to_pixels(rem)),
        blur_radius: ds(blur).to_pixels(rem),
        spread_radius: ds(spread).to_pixels(rem),
        inset: false,
    };
    vec![layer(1., 3., 0.), layer(1., 2., -1.)]
}

/// `copyText(text)` (`useDataGridExport.ts:233-246`): the clipboard, then the `grid.copied` toast.
pub(crate) fn copy_text(text: String, cx: &mut App) {
    // Any other write drops the grid's remembered copy (`clearDataGridClipboardCopy`).
    super::copy::forget_copy();
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
    Toast::show(t(cx, "grid.copied"), std::time::Duration::from_millis(2_000), cx);
}

/// A header resize in progress (`onResizeStart`, `UR:140-185`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResizeDrag {
    pub actual: usize,
    pub start_x: Pixels,
    pub start_width: f32,
}

/// The grid's header state: the sort, the open dropdown, a resize, and the context menu.
pub(crate) struct HeaderState {
    pub sort: SortState,
    /// `(result column, which, trigger bounds)`.
    pub dropdown: Option<(usize, HeaderDropdown, Bounds<Pixels>)>,
    pub resize: Option<ResizeDrag>,
    /// The width a mouse move recorded; the next render applies it (`applyPendingWidth` runs
    /// once per animation frame, `UR:151-160`).
    pub pending_width: Option<f32>,
    /// The column the open menu acts on: `(display column, result column)`.
    pub target: Option<(usize, usize)>,
    pub menu: Entity<ContextMenu<GridMenuAction>>,
    _menu_events: Subscription,
}

impl HeaderState {
    pub fn new(cx: &mut Context<DataGrid>) -> Self {
        let menu = cx.new(|_| ContextMenu::new());
        let menu_events =
            cx.subscribe(&menu, |grid: &mut DataGrid, _, event: &ContextMenuEvent<GridMenuAction>, cx| {
                if let ContextMenuEvent::Activated(action) = event {
                    grid.run_header_action(*action, cx);
                }
            });
        Self {
            sort: SortState::default(),
            dropdown: None,
            resize: None,
            pending_width: None,
            target: None,
            menu,
            _menu_events: menu_events,
        }
    }
}

/// The rows of the column-info tooltip (`DGH:89-119`); a `None` row is not shown (Vue's `v-if`).
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnTooltip {
    pub name: SharedString,
    /// `tooltipColumnType ?? columnType` and its colour (`typeClass`).
    pub column_type: Option<(SharedString, Rgba)>,
    pub comment: Option<SharedString>,
    /// `columnNullability`: `Some(true)` = nullable.
    pub nullable: Option<bool>,
    pub index: Option<IndexKind>,
}

impl ColumnTooltip {
    /// The label keys of the rows shown, in order.
    pub fn row_keys(&self) -> Vec<&'static str> {
        let mut rows = vec!["grid.columnName"];
        if self.column_type.is_some() {
            rows.push("grid.columnType");
        }
        if self.comment.is_some() {
            rows.push("grid.columnComment");
        }
        if self.nullable.is_some() {
            rows.push("structureEditor.nullable");
        }
        if self.index.is_some() {
            rows.push("grid.tableInfoIndexes");
        }
        rows
    }
}

impl Render for ColumnTooltip {
    /// `LightTooltip` foreground surface (`rounded-md text-xs bg-foreground text-background`) with
    /// the `dbx-column-info-tooltip` grid: `min-w-56 grid-cols-[auto_minmax(0,1fr)] gap-x-2
    /// gap-y-1 px-3 py-2`; labels `text-background/70`.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let label_color = with_opacity(theme.background, 0.7);
        let ui = ui_font(cx);
        let keys = self.row_keys();
        let labels: Vec<SharedString> = keys.iter().map(|key| t(cx, key)).collect();
        // `auto` column: the widest label.
        let label_width = labels
            .iter()
            .map(|label| measure_text(window, label, ui.clone(), 12.).unwrap_or(label.len() as f32 * 7.))
            .fold(0., f32::max);
        let label = |text: SharedString, height: f32| {
            div().w(ds(label_width)).flex_shrink_0().h(ds(height)).text_color(label_color).child(text)
        };
        let row = |label_el: gpui_kit::Div, value: AnyElement| {
            h_flex().items_start().gap(ds(8.)).w_full().child(label_el).child(div().flex_1().min_w_0().child(value))
        };
        let name = self.name.clone();
        let copy_name = name.to_string();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut labels = labels.into_iter();
        // Column: the name in `font-mono` plus the 20 px copy button.
        rows.push(
            row(
                label(labels.next().unwrap_or_default(), 20.),
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(ds(8.))
                    .child(div().flex_1().min_w_0().truncate().font_family(SharedString::from("Menlo")).child(name))
                    .child(
                        div()
                            .id("column-header-copy-name")
                            .debug_selector(|| "column-header-copy-name".into())
                            .size(ds(20.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(ds(4.))
                            .hover(move |style| style.bg(with_opacity(theme.background, 0.1)))
                            .on_click(move |_: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                copy_text(copy_name.clone(), cx);
                            })
                            .child(svg().path(IconName::Copy.path()).size(ds(12.)).text_color(theme.background)),
                    )
                    .into_any_element(),
            )
            .into_any_element(),
        );
        if let Some((text, color)) = self.column_type.clone() {
            rows.push(
                row(
                    label(labels.next().unwrap_or_default(), 16.),
                    div().text_color(color).child(text).into_any_element(),
                )
                .into_any_element(),
            );
        }
        if let Some(comment) = self.comment.clone() {
            rows.push(
                row(label(labels.next().unwrap_or_default(), 16.), div().child(comment).into_any_element())
                    .into_any_element(),
            );
        }
        if let Some(nullable) = self.nullable {
            let value = t(cx, if nullable { "structureEditor.yes" } else { "structureEditor.no" });
            rows.push(
                row(label(labels.next().unwrap_or_default(), 16.), div().child(value).into_any_element())
                    .into_any_element(),
            );
        }
        if let Some(kind) = self.index {
            let color = index_color(kind);
            let value = h_flex()
                .items_center()
                .gap(ds(4.))
                .child(svg().path(index_icon(kind).path()).size(ds(12.)).text_color(color))
                .child(div().text_color(color).child(t(cx, index_label_key(kind))))
                .into_any_element();
            rows.push(row(label(labels.next().unwrap_or_default(), 16.), value).into_any_element());
        }
        v_flex()
            .debug_selector(|| "column-info-tooltip".into())
            .min_w(ds(224.))
            .px(ds(12.))
            .py(ds(8.))
            .gap(ds(4.))
            .rounded(theme.radius_md)
            .bg(theme.foreground)
            .text_color(theme.background)
            .font(ui)
            .text_size(ds(12.))
            .line_height(ds(16.))
            .children(rows)
    }
}

/// Everything one data-column header draws.
pub(crate) struct HeaderCell {
    pub display: usize,
    pub actual: usize,
    pub name: SharedString,
    /// `headerColumnType` (empty when none or hidden) and its `typeColorClass` colour.
    pub type_text: String,
    pub type_color: Rgba,
    pub comment: String,
    pub type_line: bool,
    pub comment_line: bool,
    pub index: Option<IndexKind>,
    /// `headerColumnSortable`.
    pub sortable: bool,
    pub sort: Option<SortDir>,
    pub compact_actions: bool,
    /// `columnWidthDensity === "compact"`: the actions stack.
    pub compact_density: bool,
    pub selected: bool,
    pub frozen: bool,
    pub frozen_separator: bool,
    /// `None` while a column drag or resize runs (`columnHeaderTooltipDisabled`).
    pub tooltip: Option<ColumnTooltip>,
    pub font: Font,
    pub font_size: f32,
    /// The button `title`s (`DG:12148`, `12178`, `12197`, `DataGridColumnFilterPopover.vue:56`):
    /// sort, column actions, column formatter, local filter.
    pub titles: [SharedString; 4],
    /// `localFilterActive(col.actualColIdx)`: the chevron (`DG:12181`, `text-primary opacity-90`)
    /// or, with `compactColumnHeaderActions` off, the Filter button (`text-primary`) highlights.
    pub filter_active: bool,
}

/// One 16 px action button whose bounds are recorded for its dropdown's anchor.
fn action_button(id: SharedString, selector: String) -> (gpui_kit::Stateful<gpui_kit::Div>, Rc<Cell<Bounds<Pixels>>>) {
    let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let probe = bounds.clone();
    let button = div()
        .id(id)
        .debug_selector(move || selector.clone())
        .relative()
        .size(ds(ACTION_BUTTON))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(ds(4.))
        .child(canvas(move |area, _, _| probe.set(area), |_, _, _, _| {}).absolute().inset_0());
    (button, bounds)
}

fn glyph(icon: IconName, size: f32, color: Rgba) -> gpui_kit::Svg {
    svg().path(icon.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

/// `@mousedown.stop`: a press on a control never starts the column drag or the header click.
fn stop_press(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}

/// The header cell of a data column.
pub(crate) fn render_header_cell(
    cell: HeaderCell,
    grid: Option<WeakEntity<DataGrid>>,
    theme: &DbxTheme,
    cx: &gpui_kit::App,
) -> AnyElement {
    let theme = *theme;
    let HeaderCell { display, actual, .. } = cell;
    // Fill: frozen wins over selected (both `!important`, frozen declared later, `DGH:141-163`);
    // a selected cell has no hover; the light hover keeps the fill.
    let fill = if cell.frozen {
        theme.grid.header_frozen
    } else if cell.selected {
        theme.grid.cell_selected_single
    } else {
        theme.grid.header
    };
    let hover = (!cell.frozen && !cell.selected).then_some(theme.grid.header_hover);
    let name_color = if cell.selected && theme.dark { rgb(0xf4f4f5) } else { theme.foreground };

    let meta_line = |text: &String, color: Rgba| {
        // `h-3 truncate text-[10px] font-normal leading-3`; `invisible` keeps the height.
        div()
            .h(ds(GRID_HEADER_META_LINE))
            .line_height(ds(GRID_HEADER_META_LINE))
            .min_w_0()
            .truncate()
            .text_size(ds(GRID_HEADER_META_FONT_SIZE))
            .font_weight(FontWeight::NORMAL)
            .text_color(color)
            .child(text.clone())
    };

    // The name / type / comment column: the tooltip trigger (`flex min-w-0 flex-1 flex-col`).
    let mut trigger = v_flex()
        .id(("grid-th-trigger", display))
        .debug_selector(move || format!("grid-th-trigger-{display}"))
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .debug_selector(move || format!("grid-th-name-{display}"))
                .h(ds(GRID_HEADER_NAME_LINE))
                .line_height(ds(GRID_HEADER_NAME_LINE))
                .min_w_0()
                .truncate()
                .text_color(name_color)
                .child(cell.name.clone()),
        )
        .when(cell.type_line, |this| {
            this.child(
                meta_line(&cell.type_text, cell.type_color).debug_selector(move || format!("grid-th-type-{display}")),
            )
        })
        .when(cell.comment_line, |this| {
            this.child(
                meta_line(&cell.comment, theme.muted_foreground)
                    .debug_selector(move || format!("grid-th-comment-{display}")),
            )
        });
    if let Some(tooltip) = cell.tooltip.clone() {
        trigger = trigger.hoverable_tooltip(move |_, cx| AnyView::from(cx.new(|_| tooltip.clone())));
    }

    // The actions slot (`DG:12121-12245`).
    let mut actions = if cell.compact_density { v_flex() } else { h_flex().gap(ds(HEADER_GAP)) }
        .debug_selector(move || format!("grid-th-actions-{display}"))
        .flex_shrink_0()
        .items_center();
    if cell.sortable {
        let (button, bounds) =
            action_button(SharedString::from(format!("grid-th-sort-{display}")), format!("grid-th-sort-{display}"));
        let (icon, button) = match cell.sort {
            Some(direction) => (
                if direction == SortDir::Asc { IconName::ArrowUp } else { IconName::ArrowDown },
                button
                    .bg(theme.primary)
                    .shadow(shadow_sm(cx))
                    .hover(move |style| style.bg(with_opacity(theme.primary, 0.9))),
            ),
            None => (
                IconName::ArrowUpDown,
                button.opacity(0.8).hover(move |style| style.bg(theme.accent).text_color(theme.foreground)),
            ),
        };
        let color = if cell.sort.is_some() { theme.primary_foreground } else { theme.muted_foreground };
        let foreground = theme.foreground;
        let group = SharedString::from(format!("grid-th-sort-group-{display}"));
        let grid = grid.clone();
        actions = actions.child(
            with_tooltip(button.group(group.clone()), true, cell.titles[0].clone())
                .text_color(color)
                .on_mouse_down(MouseButton::Left, stop_press)
                .on_click(move |_: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(grid) = &grid {
                        let anchor = bounds.get();
                        let _ = grid.update(cx, |grid, cx| {
                            grid.toggle_header_dropdown(actual, HeaderDropdown::Sort, anchor, cx)
                        });
                    }
                })
                .child({
                    // `hover:text-foreground` on the unsorted button (`DG:12151`); the svg paints its own colour.
                    let glyph = glyph(icon, ACTION_ICON, color);
                    if cell.sort.is_some() {
                        glyph
                    } else {
                        glyph.group_hover(group, move |style| style.text_color(foreground))
                    }
                }),
        );
    }
    if cell.compact_actions {
        let (button, bounds) = action_button(
            SharedString::from(format!("grid-th-actions-button-{display}")),
            format!("grid-th-chevron-{display}"),
        );
        let grid = grid.clone();
        // `columnHasFormatter || localFilterActive ? 'text-primary opacity-90' : 'opacity-80'`
        // (`DG:12181`); no formatter applies yet, so only the filter highlights.
        let muted = if cell.filter_active { theme.primary } else { theme.muted_foreground };
        let foreground = theme.foreground;
        let group = SharedString::from(format!("grid-th-chevron-group-{display}"));
        actions = actions.child(
            with_tooltip(button.group(group.clone()), true, cell.titles[1].clone())
                .opacity(if cell.filter_active { 0.9 } else { 0.8 })
                .text_color(muted)
                .hover(move |style| style.bg(gray_hover(&theme)).text_color(theme.foreground))
                .on_mouse_down(MouseButton::Left, stop_press)
                .on_click(move |_: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(grid) = &grid {
                        let anchor = bounds.get();
                        let _ = grid.update(cx, |grid, cx| {
                            grid.toggle_header_dropdown(actual, HeaderDropdown::Actions, anchor, cx)
                        });
                    }
                })
                .child(
                    glyph(IconName::ChevronDown, ACTION_ICON, muted)
                        .group_hover(group.clone(), move |style| style.text_color(foreground)),
                ),
        );
    } else {
        // `compactColumnHeaderActions` off: the formatter (`Code2`, disabled without a formatter
        // key, `DG:12192-12202`) and the local filter: the `PopoverTrigger` of
        // `DataGridColumnFilterPopover.vue:55-58` (`text-primary opacity-100` while the column is
        // filtered, else `opacity-80`; a click toggles the popover, `handleLocalFilterOpenChange`,
        // `DG:1371-1377`, which opens it in local mode).
        let muted = theme.muted_foreground;
        let foreground = theme.foreground;
        let (formatter, _) = action_button(
            SharedString::from(format!("grid-th-formatter-{display}")),
            format!("grid-th-formatter-{display}"),
        );
        let (filter, filter_bounds) =
            action_button(SharedString::from(format!("grid-th-filter-{display}")), format!("grid-th-filter-{display}"));
        let filter_color = if cell.filter_active { theme.primary } else { muted };
        let filter_group = SharedString::from(format!("grid-th-filter-group-{display}"));
        let filter_grid = grid.clone();
        let filter_glyph = glyph(IconName::Funnel, ACTION_ICON_LARGE, filter_color)
            .group_hover(filter_group.clone(), move |style| style.text_color(foreground));
        let filter = with_tooltip(filter.group(filter_group), true, cell.titles[3].clone())
            .opacity(if cell.filter_active { 1. } else { 0.8 })
            .text_color(filter_color)
            .hover(move |style| style.bg(gray_hover(&theme)))
            .on_mouse_down(MouseButton::Left, stop_press)
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let Some(grid) = &filter_grid else { return };
                let anchor = filter_bounds.get();
                let _ = grid.update(cx, |grid, cx| {
                    if grid.column_filter().is_some_and(|popover| popover.column == actual) {
                        grid.close_local_filter(cx);
                    } else {
                        grid.open_local_filter(actual, false, anchor, window, cx);
                    }
                });
            })
            .child(filter_glyph);
        actions = actions
            .child(
                with_tooltip(formatter, true, cell.titles[2].clone())
                    .opacity(0.8)
                    .on_mouse_down(MouseButton::Left, stop_press)
                    .child(glyph(IconName::CodeXml, ACTION_ICON_LARGE, muted)),
            )
            .child(filter);
    }

    let content = h_flex()
        .min_w_0()
        .w_full()
        .items_center()
        .gap(ds(HEADER_GAP))
        .overflow_hidden()
        .when_some(cell.index, |this, kind| {
            this.child(
                glyph(index_icon(kind), INDEX_ICON, index_color(kind))
                    .debug_selector(move || format!("grid-th-index-{display}")),
            )
        })
        .child(trigger)
        .child(actions);

    // `data-column-resize-handle` (`DGH:124`): drag resizes, double-click auto-fits.
    let resize_grid = grid.clone();
    let resize = div()
        .id(("grid-th-resize", display))
        .debug_selector(move || format!("grid-th-resize-{display}"))
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .w(ds(RESIZE_HANDLE))
        .cursor_col_resize()
        .hover(move |style| style.bg(with_opacity(theme.primary, 0.3)))
        .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            if let Some(grid) = &resize_grid {
                let _ = grid.update(cx, |grid, cx| {
                    if event.click_count >= 2 {
                        grid.auto_fit_column(display, window, cx);
                    } else {
                        grid.begin_resize(actual, event.position, cx);
                    }
                });
            }
        });

    let click_grid = grid.clone();
    let menu_grid = grid;
    let shell = grid_text(div(), cell.font, cell.font_size)
        .id(("grid-th", display))
        .debug_selector(move || format!("grid-th-{display}"))
        .absolute()
        .inset_0()
        .overflow_hidden()
        .px(ds(HEADER_PADDING_X))
        .py(ds(HEADER_PADDING_Y))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .bg(fill)
        .when_some(hover, |this, hover| this.hover(move |style| style.bg(hover)))
        .map(|this| {
            if cell.frozen_separator {
                this.border_r(ds(FROZEN_SEPARATOR)).border_color(theme.grid.frozen_separator)
            } else {
                this.border_r_1().border_color(theme.border)
            }
        })
        // `onHeaderContext` (`DG:9723-9732`), then the grid's context menu.
        .on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            if let Some(grid) = &menu_grid {
                let _ = grid.update(cx, |grid, cx| grid.open_header_context_menu(display, event.position, window, cx));
            }
        })
        // `onHeaderClick` → `selectColumn(visibleColIdx, event)` (`DG:2394-2396`).
        .on_click(move |event: &ClickEvent, _, cx| {
            if let Some(grid) = &click_grid {
                let mods = Mods::from_modifiers(&event.modifiers());
                let _ = grid.update(cx, |grid, cx| grid.header_click(display, mods, cx));
            }
        })
        .child(content)
        .child(resize);
    shell.into_any_element()
}

/// The open header dropdown (`LightDropdownMenu`, `DG:12128-12188`): `align=end`, 4 px below the
/// trigger, `w-max min-w-28 p-0.5` (`max-w-48` for the column actions); rows `gap-1 px-1.5 py-0.5
/// text-xs`, 12 px muted icons, the checked row on `bg-accent`, no check mark.
pub(crate) fn render_dropdown(
    kind: HeaderDropdown,
    anchor: Bounds<Pixels>,
    entries: &[GridMenuEntry],
    grid: WeakEntity<DataGrid>,
    theme: &DbxTheme,
    cx: &App,
) -> AnyElement {
    let theme = *theme;
    let (background, border, shadow) = if theme.dark {
        (rgb(0x171717), gpui_kit::rgba(0xffffff1f), gpui_kit::rgba(0x00000073))
    } else {
        (rgb(0xffffff), gpui_kit::rgba(0x0000001a), gpui_kit::rgba(0x0000001f))
    };
    let mut rows: Vec<AnyElement> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if entry.separator_before {
            // `bg-border -mx-1 my-1 h-px`.
            rows.push(div().h(ds(1.)).my(ds(4.)).mx(ds(-4.)).bg(theme.border).into_any_element());
        }
        let action = entry.action;
        let enabled = entry.enabled;
        let grid = grid.clone();
        let row = h_flex()
            .id(("grid-header-dropdown-item", index))
            .debug_selector(move || format!("grid-header-dropdown-item-{index}"))
            .w_full()
            .items_center()
            .gap(ds(4.))
            .px(ds(6.))
            .py(ds(2.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .when(kind == HeaderDropdown::Actions, |this| this.rounded(theme.radius_md))
            .when(entry.selected, |this| this.bg(theme.accent))
            .when(!enabled, |this| this.opacity(0.5))
            .when(enabled, |this| {
                this.hover(move |style| style.bg(theme.accent).text_color(theme.accent_foreground)).on_click(
                    move |_: &ClickEvent, _, cx| {
                        if let Some(action) = action {
                            let _ = grid.update(cx, |grid, cx| grid.run_header_action(action, cx));
                        }
                    },
                )
            })
            .when_some(entry.icon, |this, icon| this.child(glyph(icon, 12., theme.muted_foreground)))
            .child(div().flex_1().min_w_0().truncate().child(entry.label(cx)));
        rows.push(row.into_any_element());
    }
    let close_grid = grid;
    let panel = v_flex()
        .id("grid-header-dropdown")
        .debug_selector(|| "grid-header-dropdown".into())
        .occlude()
        .min_w(ds(112.))
        .when(kind == HeaderDropdown::Actions, |this| this.max_w(ds(192.)))
        .p(ds(2.))
        .overflow_hidden()
        .rounded(theme.radius_md)
        .bg(background)
        .border_1()
        .border_color(border)
        .text_color(theme.popover_foreground)
        .font(ui_font(cx))
        .font_weight(FontWeight::NORMAL)
        .shadow(vec![BoxShadow {
            color: shadow.into(),
            offset: point(px(0.), ds_px_cx(12., cx)),
            blur_radius: ds_px_cx(32., cx),
            spread_radius: px(0.),
            inset: false,
        }])
        .on_mouse_down_out(move |event: &MouseDownEvent, _, cx| {
            // The trigger toggles on its own click (`onOutsidePointerDown` skips it).
            if anchor.contains(&event.position) {
                return;
            }
            let _ = close_grid.update(cx, |grid, cx| grid.close_header_dropdown(cx));
        })
        .children(rows);
    deferred(
        anchored()
            .position(point(anchor.right(), anchor.bottom() + ds_px_cx(DROPDOWN_OFFSET, cx)))
            .anchor(gpui_kit::Anchor::TopRight)
            .snap_to_window_with_margin(ds_px_cx(DROPDOWN_MARGIN, cx))
            .child(panel),
    )
    .with_priority(1)
    .into_any_element()
}

#[cfg(test)]
mod tests;
