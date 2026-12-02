//! The grid toolbar row (`DataGrid.vue:11534-11675`, `DataGridToolbar.vue`): the leading slot
//! (the result view switcher), then, right-aligned, the Columns popover, the actions slot
//! (Explain Plan, Save Results), Refresh, Auto-refresh and Go to column.
//!
//! The result pane fills the two slots (Vue's `#result-toolbar-leading` and
//! `#result-toolbar-actions`) with [`AnyViewSlot`] callbacks. A callback gets the grid's compact
//! flag (`compactDataGridToolbar`) and returns the element, so the grid can re-render itself
//! without the pane.
//!
//! The toolbar width comes from the previous frame's bounds, as the P2.4 compact switcher does.
//! `DataGrid.vue:2512-2549` also compacts further when the controls overflow (`scrollWidth`);
//! that overflow loop is not ported (parity-gaps.md).

use crate::workspace::metrics::{ds, ds_px_cx, rem_scale};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, Anchor, AnyElement, App, Bounds, Context, Div, ElementId, Entity,
    FocusHandle, KeyDownEvent, MouseDownEvent, Pixels, ScrollHandle, SharedString, Stateful, Subscription, Task,
    Window,
};

use super::data_grid::DataGrid;
use super::toolbar_rules::{
    action_compact, collapse_count_with, interval_options, toolbar_compact_with, ToolbarAction,
    AUTO_REFRESH_DEFAULT_SECONDS, AUTO_REFRESH_INTERVALS, COMPACT_MAX_WIDTH,
};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::{bounds_probe, icon, shortcut_modifier, spinner};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

gpui_kit::actions!(data_grid, [RefreshGrid]);

/// A render callback owned by the result pane (`AnyViewSlot`): the argument is the grid's compact
/// flag. It is called on every frame of the grid.
pub type AnyViewSlot = Rc<dyn Fn(bool, &mut Window, &mut App) -> AnyElement>;

/// The key context of the grid root (`data_grid.rs` `key_context("DataGrid")`).
const GRID_CONTEXT: &str = "DataGrid";

/// Which toolbar popover is open (only one at a time, as Vue's popovers close on outside click).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarPopover {
    Auto,
    GoTo,
    Columns,
}

/// A column drag in the Columns popover (`ColumnDragState`).
#[derive(Clone, Copy, Debug)]
pub struct ColumnDrag {
    /// `fromDisplayPosition`.
    pub from: usize,
    pub start: gpui_kit::Point<Pixels>,
    /// Past `DATA_GRID_COLUMN_LAYOUT_DRAG_THRESHOLD`.
    pub active: bool,
    /// `(insertionIndex, toDisplayPosition)`.
    pub target: Option<(usize, usize)>,
}

/// Everything the toolbar keeps besides the grid's data.
pub struct ToolbarState {
    pub leading: Option<AnyViewSlot>,
    pub actions: Option<AnyViewSlot>,
    /// The row's bounds from the previous frame (`dataGridTopbarWidth`).
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    /// `props.loading`: set by the owner while a reload or page is in flight.
    pub loading: bool,
    pub open: Option<ToolbarPopover>,
    pub auto_enabled: bool,
    pub auto_interval: u32,
    pub auto_task: Option<Task<()>>,
    pub refresh_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub auto_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub goto_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub columns_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub auto_focus: FocusHandle,
    pub goto_search: Entity<InputState>,
    pub goto_selected: usize,
    pub goto_scroll: ScrollHandle,
    pub columns_search: Entity<InputState>,
    pub columns_list: Rc<Cell<Bounds<Pixels>>>,
    pub columns_scroll: ScrollHandle,
    pub drag: Option<ColumnDrag>,
    _subscriptions: Vec<Subscription>,
}

impl ToolbarState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DataGrid>) -> Self {
        // One binding set for every grid (`Mod+R`, `DG:11458-11466`).
        struct Bound;
        impl gpui_kit::Global for Bound {}
        if !cx.has_global::<Bound>() {
            // `KeyBinding::new` parses without an OS, so `secondary-` is rejected; spell out Mod.
            let refresh = if cfg!(target_os = "macos") { "cmd-r" } else { "ctrl-r" };
            cx.bind_keys([gpui_kit::KeyBinding::new(refresh, RefreshGrid, Some(GRID_CONTEXT))]);
            cx.set_global(Bound);
        }
        let goto_placeholder = t(cx, "grid.searchColumn");
        let columns_placeholder = t(cx, "grid.searchColumns");
        let goto_search = cx.new(|cx| InputState::new(window, cx).placeholder(goto_placeholder));
        let columns_search = cx.new(|cx| InputState::new(window, cx).placeholder(columns_placeholder));
        let subscriptions = vec![
            // `watch(goToColumnSearch)`: the highlight goes back to the first match.
            cx.subscribe(&goto_search, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.toolbar.goto_selected = 0;
                    this.toolbar.goto_scroll.scroll_to_item(0);
                    cx.notify();
                }
            }),
            // `watch(columnSearch)`: `resetColumnDragState()` + `resetListScroll()`.
            cx.subscribe(&columns_search, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.toolbar.drag = None;
                    this.toolbar.columns_scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            }),
        ];
        Self {
            leading: None,
            actions: None,
            bounds: Rc::default(),
            loading: false,
            open: None,
            auto_enabled: false,
            auto_interval: AUTO_REFRESH_DEFAULT_SECONDS,
            auto_task: None,
            refresh_bounds: Rc::default(),
            auto_bounds: Rc::default(),
            goto_bounds: Rc::default(),
            columns_bounds: Rc::default(),
            auto_focus: cx.focus_handle(),
            goto_search,
            goto_selected: 0,
            goto_scroll: ScrollHandle::new(),
            columns_search,
            columns_list: Rc::default(),
            columns_scroll: ScrollHandle::new(),
            drag: None,
            _subscriptions: subscriptions,
        }
    }
}

/// Records the row's bounds and asks the grid to render again when its width changed, so the
/// compact rules follow a resize without another event.
fn size_probe(cell: &Rc<Cell<Bounds<Pixels>>>, grid: gpui_kit::WeakEntity<DataGrid>) -> impl IntoElement {
    let cell = cell.clone();
    gpui_kit::canvas(
        move |bounds, _, cx| {
            let previous = cell.replace(bounds);
            if previous.size.width != bounds.size.width {
                let grid = grid.clone();
                cx.defer(move |cx| {
                    let _ = grid.update(cx, |_, cx| cx.notify());
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// `data-grid-topbar-action-button h-5 shrink-0 px-1.5 text-xs`: `min-width 1.25rem`,
/// `max-width 9rem`, and in compact mode exactly 20 x 20 with no padding.
pub(super) fn topbar_button(id: &'static str, compact: bool) -> Stateful<Div> {
    let button = h_flex()
        .id(id)
        .debug_selector(move || id.to_owned())
        .relative()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(ds(20.))
        .min_w(ds(20.))
        .max_w(ds(144.))
        .overflow_hidden()
        .rounded(ds(6.))
        .text_size(ds(12.))
        .line_height(ds(12.))
        .whitespace_nowrap()
        .cursor_pointer();
    if compact {
        button.w(ds(20.)).px_0()
    } else {
        button.px(ds(6.))
    }
}

/// The 12 px icon: 4 px of end margin when the label shows, scaled 0.96 when compact.
fn button_icon(content: impl IntoElement, compact: bool) -> Div {
    div().flex_shrink_0().flex().items_center().when(!compact, |icon| icon.mr(ds(4.))).child(content)
}

/// `data-grid-topbar-action-label`: `h-4`, at most 8 rem, hidden when compact.
fn button_label(text: SharedString) -> Div {
    div().h(ds(16.)).max_w(ds(128.)).overflow_hidden().flex().items_center().whitespace_nowrap().child(text)
}

fn icon_size(compact: bool) -> f32 {
    if compact {
        12. * 0.96
    } else {
        12.
    }
}

/// The sizes of a shadcn `PopoverContent`/`DropdownMenuContent` surface.
/// Tailwind `shadow-xl` (the Columns popover, `DataGridColumnLayoutPopover.vue:314`).
pub(super) fn shadow_xl(cx: &gpui_kit::App) -> Vec<gpui_kit::BoxShadow> {
    let color: gpui_kit::Hsla = gpui_kit::rgba(0x0000001a).into();
    vec![
        gpui_kit::BoxShadow {
            color,
            offset: point(px(0.), ds_px_cx(20., cx)),
            blur_radius: ds_px_cx(25., cx),
            spread_radius: ds_px_cx(-5., cx),
            inset: false,
        },
        gpui_kit::BoxShadow {
            color,
            offset: point(px(0.), ds_px_cx(8., cx)),
            blur_radius: ds_px_cx(10., cx),
            spread_radius: ds_px_cx(-6., cx),
            inset: false,
        },
    ]
}

pub(super) fn popover_surface(theme: &DbxTheme) -> Div {
    div()
        .occlude()
        .rounded(theme.radius_md)
        .border_1()
        // `ring-1 ring-foreground/10` (`ui/popover/PopoverContent.vue:30`).
        .border_color(with_opacity(theme.foreground, 0.1))
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow_md()
}

impl DataGrid {
    /// Whether the topbar shows (`showDataGridTopbar`, for the slots a results grid gets).
    pub fn has_toolbar(&self) -> bool {
        // `props.context !== "results"` (`DG:3797`): a data tab always has it.
        self.toolbar.leading.is_some()
            || self.toolbar.actions.is_some()
            || self.context() == super::data_grid::GridContext::TableData
            // `(editable && hasDataGridSaveTarget) || saveToolbarState.showActions` (P2.6 Task 6).
            || self.save_toolbar_state().0
    }

    /// Fills the toolbar slots (`#result-toolbar-leading`, `#result-toolbar-actions`). The pane
    /// calls this on every frame, so nothing is notified unless a slot appears or goes away.
    pub fn set_toolbar_slots(
        &mut self,
        leading: Option<AnyViewSlot>,
        actions: Option<AnyViewSlot>,
        cx: &mut Context<Self>,
    ) {
        let changed =
            leading.is_some() != self.toolbar.leading.is_some() || actions.is_some() != self.toolbar.actions.is_some();
        self.toolbar.leading = leading;
        self.toolbar.actions = actions;
        if changed {
            cx.notify();
        }
    }

    /// `props.loading`: the Refresh button spins, and the auto-refresh tick is skipped
    /// (`useDataGridAutoRefresh` `canRefresh`).
    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.toolbar.loading != loading {
            self.toolbar.loading = loading;
            cx.notify();
        }
    }

    pub fn is_loading(&self) -> bool {
        self.toolbar.loading
    }

    pub fn open_popover(&self) -> Option<ToolbarPopover> {
        self.toolbar.open
    }

    /// Opens, switches or closes a toolbar popover. Opening a search popover focuses its input
    /// (`watch(goToColumnOpen)`), closing returns the focus to the grid.
    pub fn set_popover(&mut self, popover: Option<ToolbarPopover>, window: &mut Window, cx: &mut Context<Self>) {
        if self.toolbar.open == popover {
            return;
        }
        self.toolbar.open = popover;
        self.toolbar.drag = None;
        self.toolbar.goto_selected = 0;
        for search in [&self.toolbar.goto_search, &self.toolbar.columns_search] {
            search.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.toolbar.columns_scroll.set_offset(point(px(0.), px(0.)));
        match popover {
            Some(ToolbarPopover::GoTo) => {
                let handle = gpui_kit::Focusable::focus_handle(self.toolbar.goto_search.read(cx), cx);
                window.focus(&handle, cx);
            }
            Some(ToolbarPopover::Columns) => {
                let handle = gpui_kit::Focusable::focus_handle(self.toolbar.columns_search.read(cx), cx);
                window.focus(&handle, cx);
            }
            Some(ToolbarPopover::Auto) => window.focus(&self.toolbar.auto_focus.clone(), cx),
            None => {
                let handle = gpui_kit::Focusable::focus_handle(self, cx);
                window.focus(&handle, cx);
            }
        }
        cx.notify();
    }

    // ---- auto refresh (`useDataGridAutoRefresh.ts`) ----

    pub fn auto_refresh_enabled(&self) -> bool {
        self.toolbar.auto_enabled
    }

    pub fn auto_refresh_interval(&self) -> u32 {
        self.toolbar.auto_interval
    }

    /// The button label: `{N}s` while running, else `tabs.autoRefreshShort`.
    pub fn auto_refresh_label(&self, cx: &App) -> SharedString {
        if self.toolbar.auto_enabled {
            format!("{}s", self.toolbar.auto_interval).into()
        } else {
            t(cx, "tabs.autoRefreshShort")
        }
    }

    /// `toggle`.
    pub fn toggle_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self.toolbar.auto_enabled = !self.toolbar.auto_enabled;
        self.restart_auto_refresh(cx);
        cx.notify();
    }

    /// `setIntervalSeconds`: restarts the running timer.
    pub fn set_auto_refresh_interval(&mut self, seconds: u32, cx: &mut Context<Self>) {
        let allowed = interval_options(&AUTO_REFRESH_INTERVALS, self.toolbar.auto_interval);
        if !allowed.contains(&seconds) {
            return;
        }
        self.toolbar.auto_interval = seconds;
        if self.toolbar.auto_enabled {
            self.restart_auto_refresh(cx);
        }
        cx.notify();
    }

    /// `start` / `stop`: a `setInterval` that lives and dies with this entity (the task is
    /// dropped with the grid, `onBeforeUnmount(stop)`).
    fn restart_auto_refresh(&mut self, cx: &mut Context<Self>) {
        self.toolbar.auto_task = None;
        if !self.toolbar.auto_enabled {
            return;
        }
        let every = Duration::from_secs(u64::from(self.toolbar.auto_interval));
        self.toolbar.auto_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(every).await;
            if this.update(cx, |this, cx| this.auto_refresh_tick(cx)).is_err() {
                break;
            }
        }));
    }

    /// `tick`: skipped while the grid is loading or saving (`canRefresh`, `DG:586`), or when
    /// auto-refresh is off.
    pub(super) fn auto_refresh_tick(&mut self, cx: &mut Context<Self>) {
        if self.toolbar.auto_enabled && !self.toolbar.loading && !self.is_saving() {
            self.refresh(cx);
        }
    }

    // ---- render ----

    /// The topbar, or `None` without slots.
    pub(super) fn render_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        // `v-if="hasData || canShowWhereSearch"` wraps the topbar and the table (`DG:11531`): a set
        // without columns shows only `grid.querySuccess` and the footer.
        if !self.has_toolbar() || self.result().columns.is_empty() {
            return None;
        }
        let theme = DbxTheme::get(cx);
        // Design px (R1): measured widths over the UI scale.
        let s = rem_scale(cx);
        let width = f32::from(self.toolbar.bounds.get().size.width) / s;
        let viewport = f32::from(window.viewport_size().width) / s;

        let compact = toolbar_compact_with(width, viewport, COMPACT_MAX_WIDTH);
        let count = collapse_count_with(width, viewport, COMPACT_MAX_WIDTH);
        let has_columns = !self.result().columns.is_empty();
        let mut visible = vec![ToolbarAction::Refresh, ToolbarAction::AutoRefresh];
        if has_columns {
            visible.push(ToolbarAction::Navigation);
        }
        // Add Row and Delete Row (`DGT:155-192`, P2.6 Task 7) come before Preview.
        let show_add = self.can_insert_rows();
        let (show_delete, delete_disabled, delete_count) = self.delete_toolbar();
        if show_add {
            visible.push(ToolbarAction::AddRow);
        }
        if show_delete {
            visible.push(ToolbarAction::DeleteRow);
        }
        // Preview, Save and Rollback (`DGT:262-305`, P2.6 Task 6): Preview only with changes.
        let (show_save, save_disabled) = self.save_toolbar_state();
        let show_preview = show_save && !self.pending().is_empty();
        if show_preview {
            visible.push(ToolbarAction::Preview);
        }
        if show_save {
            visible.extend([ToolbarAction::Save, ToolbarAction::Rollback]);
        }
        let is_compact = |action| action_compact(action, &visible, count, false);

        let leading = self.toolbar.leading.clone().map(|slot| slot(compact, window, cx));
        let actions = self.toolbar.actions.clone().map(|slot| slot(compact, window, cx));
        // The `#leading` slot of `DataGridToolbar` after the result actions (`DG:11622-11645`).
        let badges = self.render_edit_badges(&theme, cx);
        let columns = has_columns.then(|| self.render_columns_button(compact, &theme, cx));
        let refresh = self.render_refresh(is_compact(ToolbarAction::Refresh), &theme, cx);
        let auto = self.render_auto_refresh(is_compact(ToolbarAction::AutoRefresh), &theme, cx);
        let goto = has_columns.then(|| self.render_go_to_column(is_compact(ToolbarAction::Navigation), &theme, cx));
        let drag = self.toolbar.drag.is_some().then(|| self.column_drag_listeners(cx));
        let add_row = show_add.then(|| self.render_add_row(is_compact(ToolbarAction::AddRow), &theme, cx));
        let delete_row = show_delete.then(|| {
            self.render_delete_row(is_compact(ToolbarAction::DeleteRow), delete_disabled, delete_count, &theme, cx)
        });
        let preview = show_preview.then(|| self.render_preview_button(is_compact(ToolbarAction::Preview), &theme, cx));
        let save =
            show_save.then(|| self.render_save_button(is_compact(ToolbarAction::Save), save_disabled, &theme, cx));
        let rollback = show_save
            .then(|| self.render_rollback_button(is_compact(ToolbarAction::Rollback), save_disabled, &theme, cx));
        // The row-status `Select` opens the topbar's middle (`DG:11541-11553`).
        let status_filter = self.render_status_filter(&theme, cx);
        let status_menu = self.render_status_menu(&theme, cx);
        let local_chip = self.render_local_filter_chip(&theme, cx);
        let (controls, history) = match self.render_query_controls(compact, window, &theme, cx) {
            Some((controls, history)) => (Some(controls), history),
            None => (None, None),
        };

        let (columns_button, columns_panel) = columns.unzip();
        // A data tab draws the Columns trigger in its data header (`CA:2052`,
        // [`DataGrid::columns_trigger`]); the panel stays anchored here.
        let columns_button = columns_button.filter(|_| self.context() != super::data_grid::GridContext::TableData);
        let (goto_button, goto_panel) = goto.unzip();
        let (auto_button, auto_panel) = auto;
        Some(
            h_flex()
                .id("grid-toolbar")
                .debug_selector(|| "grid-toolbar".into())
                .relative()
                .w_full()
                .h(ds(32.))
                .min_w_0()
                .flex_shrink_0()
                .items_center()
                .border_b_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.2))
                .child(size_probe(&self.toolbar.bounds, cx.weak_entity()))
                .children(leading.map(|leading| {
                    h_flex()
                        .id("grid-toolbar-leading")
                        .debug_selector(|| "grid-toolbar-leading".into())
                        .flex_shrink_0()
                        .items_center()
                        .border_r_1()
                        .border_color(theme.border)
                        .child(leading)
                }))
                // `data-grid-topbar-scroll`: the clipped middle; the WHERE / ORDER BY controls for
                // table data, empty for results.
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .h_full()
                        .flex()
                        .items_stretch()
                        .overflow_hidden()
                        .children(status_filter)
                        .children(local_chip)
                        .children(controls),
                )
                .children(history)
                .child(
                    h_flex()
                        .id("grid-toolbar-actions")
                        .debug_selector(|| "grid-toolbar-actions".into())
                        .ml_auto()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .px_1()
                        .children(columns_button)
                        .children(actions)
                        .children(badges)
                        .child(refresh)
                        .child(auto_button)
                        .children(goto_button)
                        // Add Row and Delete Row (`DGT:155-192`); Transpose, Table Info and Layer
                        // Preview (`DGT:216-260`) are not shown by the grid; then Preview, Save,
                        // Rollback (`DGT:262-305`).
                        .children(add_row)
                        .children(delete_row)
                        .children(preview)
                        .children(save)
                        .children(rollback),
                )
                .children(status_menu)
                .children(columns_panel.flatten())
                .children(auto_panel)
                .children(goto_panel.flatten())
                .children(drag)
                .into_any_element(),
        )
    }

    fn render_refresh(&mut self, compact: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let label = t(cx, "grid.refresh");
        let tooltip: SharedString = format!("{label} ({}+R)", shortcut_modifier()).into();
        let glyph = if self.toolbar.loading {
            spinner("grid-refresh-spinner", icon_size(compact), theme.foreground).into_any_element()
        } else {
            icon(IconName::RefreshCcw, icon_size(compact), theme.foreground).into_any_element()
        };
        let hover = ghost_hover(theme);
        // `disabled: isSaving` (`DG:4142`, P2.6 Task 6).
        let saving = self.is_saving();
        let button = topbar_button("grid-refresh", compact)
            .text_color(theme.foreground)
            .when(saving, |button| button.opacity(0.5).cursor_default())
            .when(!saving, |button| {
                button.hover(move |style| style.bg(hover)).on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))
            })
            .child(bounds_probe(&self.toolbar.refresh_bounds))
            .child(button_icon(glyph, compact))
            .children((!compact).then(|| button_label(label)));
        with_tooltip(button, true, tooltip).into_any_element()
    }

    /// Add Row (`DGT:155-182`): the split button `h-5 rounded-md border border-border` — the ghost
    /// button with `Plus` and `grid.addRow`, then a `h-5 w-5 border-l` chevron that opens the menu.
    fn render_add_row(&mut self, compact: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let label = t(cx, "grid.addRow");
        let tooltip: SharedString = format!("{label} ({}+N)", shortcut_modifier()).into();
        let hover = ghost_hover(theme);
        let main = topbar_button("grid-add-row", compact)
            .rounded_none()
            .text_color(theme.foreground)
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, window, cx| {
                this.add_row(window, cx);
            }))
            .child(button_icon(icon(IconName::Plus, icon_size(compact), theme.foreground), compact))
            .children((!compact).then(|| button_label(label.clone())));
        let chevron = h_flex()
            .id("grid-add-row-menu")
            .debug_selector(|| "grid-add-row-menu".into())
            .relative()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .w(ds(20.))
            .h(ds(20.))
            .border_l_1()
            .border_color(theme.border)
            .text_color(theme.foreground)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, window, cx| this.open_add_row_menu(window, cx)))
            .child(bounds_probe(&self.rows.add_row_bounds))
            .child(icon(IconName::ChevronDown, 12., theme.foreground));
        h_flex()
            .id("grid-add-row-group")
            .debug_selector(|| "grid-add-row-group".into())
            .flex_shrink_0()
            .items_stretch()
            .h(ds(20.))
            .overflow_hidden()
            .rounded(ds(6.))
            .border_1()
            .border_color(theme.border)
            .child(with_tooltip(main, true, tooltip))
            .child(chevron)
            .into_any_element()
    }

    /// Delete Row (`DGT:184-192`): ghost, `Trash2`, `grid.deleteRow` / `grid.deleteRows`; the tooltip
    /// names the `deleteCurrentRow` shortcut.
    fn render_delete_row(
        &mut self,
        compact: bool,
        disabled: bool,
        count: usize,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if count > 1 {
            t_args(cx, "grid.deleteRows", &[("count", &count.to_string())])
        } else {
            t(cx, "grid.deleteRow")
        };
        let shortcut = cx
            .try_global::<crate::settings::editor::EditorSettingsView>()
            .map(|view| view.shortcut_label("deleteCurrentRow"))
            .unwrap_or_else(|| "Delete".to_owned());
        let tooltip: SharedString = format!("{} ({shortcut})", t(cx, "grid.deleteRow")).into();
        let hover = ghost_hover(theme);
        let button = topbar_button("grid-delete-row", compact)
            .text_color(theme.foreground)
            .when(disabled, |button| button.opacity(0.5).cursor_default())
            .when(!disabled, |button| {
                button.hover(move |style| style.bg(hover)).on_click(cx.listener(|this, _, _, cx| {
                    this.delete_current_row(cx);
                }))
            })
            .child(button_icon(icon(IconName::Trash2, icon_size(compact), theme.foreground), compact))
            .children((!compact).then(|| button_label(label)));
        with_tooltip(button, true, tooltip).into_any_element()
    }

    /// Preview (`DGT:262-272`): ghost, `text-sky-600 hover:bg-sky-500/10 hover:text-sky-700`, `Eye`
    /// or the spinner while the statements load; `toolbar.previewSql` (`previewQuery` for
    /// MongoDB / Elasticsearch / Meilisearch).
    fn render_preview_button(&mut self, compact: bool, _theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let loading = self.preview_loading();
        let label = t(cx, super::edit::save_options::preview_label_key(self.db_type()));
        let (sky, sky_hover) = (crate::theme::tailwind("sky-600"), crate::theme::tailwind("sky-700"));
        let hover_bg = with_opacity(crate::theme::tailwind("sky-500"), 0.1);
        let glyph = if loading {
            spinner("grid-preview-spinner", icon_size(compact), sky).into_any_element()
        } else {
            icon(IconName::Eye, icon_size(compact), sky).into_any_element()
        };
        let button = topbar_button("grid-preview", compact)
            .text_color(sky)
            .when(loading, |button| button.opacity(0.5).cursor_default())
            .when(!loading, |button| {
                button
                    .hover(move |style| style.bg(hover_bg).text_color(sky_hover))
                    .on_click(cx.listener(|this, _, _, cx| this.open_sql_preview(cx)))
            })
            .child(button_icon(glyph, compact))
            .children((!compact).then(|| button_label(label.clone())));
        with_tooltip(button, true, label).into_any_element()
    }

    /// Save / Commit (`DGT:274-293`): the default (primary) button, `ml-2`; the pending count badge
    /// (`bg-amber-300 text-amber-950`, 9 px) replaces the icon unless compact, where it sits on the
    /// corner. The tooltip is `grid.transactionSaveHint` / `grid.nonTransactionalSaveHint` plus the
    /// `saveSql` shortcut (`DG:4294-4303`).
    fn render_save_button(
        &mut self,
        compact: bool,
        disabled: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = self.pending().count();
        let count_text = count.to_string();
        let mode = self.save_action_mode();
        let label = t_args(cx, mode.label_key(), &[("count", &count_text)]);
        let hint = t_args(cx, mode.tooltip_key(), &[("count", &count_text)]);
        let shortcut = super::edit::save::save_shortcut_label(cx);
        let tooltip: SharedString = if shortcut.is_empty() { hint } else { format!("{hint} ({shortcut})").into() };
        let (primary, on_primary) = (theme.primary, theme.primary_foreground);
        let hover = with_opacity(primary, 0.8);
        let amber = crate::theme::tailwind(if theme.dark { "amber-400" } else { "amber-300" });
        let badge = (count > 0).then(|| {
            let badge = h_flex()
                .id("grid-save-count")
                .debug_selector(|| "grid-save-count".into())
                .h(ds(14.))
                .min_w(ds(14.))
                .px_1()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(amber)
                .text_size(ds(9.))
                .line_height(ds(9.))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(gpui_kit::rgb(0x461901))
                .child(count_text.clone());
            if compact {
                badge.absolute().top(ds(-4.)).right(ds(-4.))
            } else {
                badge.mr_1()
            }
        });
        let glyph = if self.is_saving() {
            Some(spinner("grid-save-spinner", icon_size(compact), on_primary).into_any_element())
        } else if compact || count == 0 {
            Some(icon(IconName::Save, icon_size(compact), on_primary).into_any_element())
        } else {
            None
        };
        let mut button = topbar_button("grid-save", compact);
        // The compact badge sits over the corner (`absolute -right-1 -top-1`).
        button.style().overflow.x = Some(gpui_kit::Overflow::Visible);
        button.style().overflow.y = Some(gpui_kit::Overflow::Visible);
        let button = button
            .ml_2()
            .bg(primary)
            .text_color(on_primary)
            .when(disabled, |button| button.opacity(0.5).cursor_default())
            .when(!disabled, |button| {
                button.hover(move |style| style.bg(hover)).on_click(cx.listener(|this, _, _, cx| {
                    this.commit_changes(cx).detach();
                }))
            })
            .children(glyph.map(|glyph| button_icon(glyph, compact)))
            .children(badge)
            .children((!compact).then(|| button_label(label)));
        with_tooltip(button, true, tooltip).into_any_element()
    }

    /// Rollback / Discard (`DGT:295-304`): the outline button with `RotateCcw`; Rollback reloads
    /// the page, Discard only clears (`DG:4304-4309`).
    fn render_rollback_button(
        &mut self,
        compact: bool,
        disabled: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = t(cx, self.save_action_mode().secondary_action_key());
        let (accent, accent_foreground) = (theme.accent, theme.accent_foreground);
        let background = if theme.dark { with_opacity(theme.input, 0.3) } else { theme.background };
        let border = if theme.dark { theme.input } else { theme.border };
        let button = topbar_button("grid-rollback", compact)
            .border_1()
            .border_color(border)
            .bg(background)
            .shadow_xs()
            .text_color(theme.foreground)
            .when(disabled, |button| button.opacity(0.5).cursor_default())
            .when(!disabled, |button| {
                button
                    .hover(move |style| style.bg(accent).text_color(accent_foreground))
                    .on_click(cx.listener(|this, _, _, cx| this.secondary_save_action(cx)))
            })
            .child(button_icon(icon(IconName::RotateCcw, icon_size(compact), theme.foreground), compact))
            .children((!compact).then(|| button_label(label.clone())));
        with_tooltip(button, true, label).into_any_element()
    }

    fn render_auto_refresh(
        &mut self,
        compact: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let enabled = self.toolbar.auto_enabled;
        let seconds = self.toolbar.auto_interval;
        let label_text = self.auto_refresh_label(cx);
        let title: SharedString = if enabled {
            t_args(cx, "tabs.autoRefreshEvery", &[("seconds", &seconds.to_string())])
        } else {
            t(cx, "tabs.autoRefresh")
        };
        let (primary, foreground, muted_foreground) = (theme.primary, theme.foreground, theme.muted_foreground);
        let hover_bg = if enabled { with_opacity(primary, 0.15) } else { ghost_hover(theme) };
        let color = if enabled { primary } else { muted_foreground };
        let button = topbar_button("grid-auto", compact)
            .group("grid-auto-group")
            .text_color(color)
            .when(enabled, |button| button.bg(with_opacity(primary, 0.1)))
            .hover(move |style| {
                let style = style.bg(hover_bg);
                if enabled {
                    style
                } else {
                    style.text_color(foreground)
                }
            })
            .on_click(cx.listener(|this, _, window, cx| {
                let next = (this.toolbar.open != Some(ToolbarPopover::Auto)).then_some(ToolbarPopover::Auto);
                this.set_popover(next, window, cx);
            }))
            .child(bounds_probe(&self.toolbar.auto_bounds))
            .child(button_icon(
                {
                    // `hover:text-foreground` while off (`DataGridToolbar.vue:101`); the svg paints its own colour.
                    let timer = icon(IconName::Timer, icon_size(compact), color);
                    if enabled {
                        timer
                    } else {
                        timer.group_hover("grid-auto-group", move |style| style.text_color(foreground))
                    }
                },
                compact,
            ))
            .children((!compact).then(|| button_label(label_text)));
        let button = with_tooltip(button, self.toolbar.open != Some(ToolbarPopover::Auto), title).into_any_element();
        let panel = (self.toolbar.open == Some(ToolbarPopover::Auto)).then(|| self.render_auto_menu(theme, cx));
        (button, panel)
    }

    /// `DropdownMenuContent align="end" class="w-40"`: the toggle row, then the intervals.
    fn render_auto_menu(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let anchor = self.toolbar.auto_bounds.get();
        let trigger = self.toolbar.auto_bounds.clone();
        let enabled = self.toolbar.auto_enabled;
        let current = self.toolbar.auto_interval;
        let focus = self.toolbar.auto_focus.clone();
        let check = |on: bool| {
            div()
                .size(ds(14.))
                .flex_shrink_0()
                .children(on.then(|| icon(IconName::Check, 14., theme.popover_foreground)))
        };
        let item = |id: ElementId, selector: String, on: bool, label: SharedString| {
            h_flex()
                .id(id)
                .debug_selector(move || selector.clone())
                .w_full()
                .gap_2()
                .px_2()
                .py(ds(6.))
                .items_center()
                .rounded(ds(4.))
                .text_size(ds(14.))
                .line_height(ds(20.))
                .cursor_pointer()
                .hover(|style| style.bg(theme.accent).text_color(theme.accent_foreground))
                .child(check(on))
                .child(label)
        };
        let toggle = item(
            "grid-auto-toggle".into(),
            "grid-auto-toggle".into(),
            enabled,
            t(cx, if enabled { "tabs.stopAutoRefresh" } else { "tabs.startAutoRefresh" }),
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.toggle_auto_refresh(cx);
            this.set_popover(None, window, cx);
        }));
        let rows = interval_options(&AUTO_REFRESH_INTERVALS, current).into_iter().map(|seconds| {
            item(
                ("grid-auto-interval", seconds as usize).into(),
                format!("grid-auto-interval-{seconds}"),
                current == seconds,
                t_args(cx, "tabs.autoRefreshEvery", &[("seconds", &seconds.to_string())]),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_auto_refresh_interval(seconds, cx);
                this.set_popover(None, window, cx);
            }))
        });
        deferred(
            anchored()
                .position(point(anchor.right(), anchor.bottom() + ds_px_cx(4., cx)))
                .anchor(Anchor::TopRight)
                .snap_to_window_with_margin(ds_px_cx(8., cx))
                .child(
                    popover_surface(theme)
                        .id("grid-auto-menu")
                        .debug_selector(|| "grid-auto-menu".into())
                        .track_focus(&focus)
                        .w(ds(160.))
                        .p_1()
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                this.set_popover(None, window, cx);
                            }
                            cx.stop_propagation();
                        }))
                        .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if !trigger.get().contains(&event.position) {
                                this.set_popover(None, window, cx);
                            }
                        }))
                        .child(v_flex().child(toggle).children(rows)),
                ),
        )
        .with_priority(1)
        .into_any_element()
    }
}

/// The ghost variant's hover fill (`hover:bg-muted`, `dark:hover:bg-muted/50`).
pub(super) fn ghost_hover(theme: &DbxTheme) -> gpui_kit::Rgba {
    if theme.dark {
        with_opacity(theme.muted, 0.5)
    } else {
        theme.muted
    }
}
