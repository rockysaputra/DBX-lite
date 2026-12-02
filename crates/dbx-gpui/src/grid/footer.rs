//! The grid footer (`DataGrid.vue:13311-13394` with `DataGridPagination.vue` and
//! `DataGridExportMenu.vue`): the row count with the total-row suffix, `(truncated)`, the rows
//! affected, the execution time, the SQL one-liner, the selection summary, the spinner, the
//! rows-per-page menu, the pager and the Export menu. It replaces P2.4's interim pager.
//!
//! The grid holds the page state it shows (`currentPage` from `pageOffset` / `pageSize`) and its
//! own count (`manualTotalRowCount`, its loading flag and the generation that drops a stale
//! answer, `DG:2951-2957, 3333-3469`). The owner pushes the rest every frame with
//! [`DataGrid::set_footer_props`]: the tab's total and its automatic-count flag, and the count
//! callback (`countTotalRows`). Paging goes out as [`DataGridEvent::Paginate`].

use crate::workspace::metrics::{ds, ds_px_cx};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, Anchor, AnyElement, App, Bounds, ClipboardItem, Context, Div,
    ElementId, Entity, KeyDownEvent, MouseDownEvent, Pixels, SharedString, Stateful, Subscription, Task, Window,
};
use serde_json::Value;

use super::data_grid::{DataGrid, DataGridEvent, GridContext};
use super::pagination::{
    can_go_next, can_jump_last, export_menu_items, maximum_input_page, maximum_page, normalize_page_size,
    page_input_target, page_size_options, sql_one_liner, total_suffix, ExportMenuContext, PageState, TotalState,
    TotalSuffix,
};
use super::settings::update_grid_setting;
use super::toolbar::{ghost_hover, popover_surface};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::{bounds_probe, icon, spinner};
use crate::query::rules;
use crate::settings::editor::EditorSettingsView;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// `toast(t("grid.calculateTotalRowsFailed", ...), 5000)` (`DG:3465`).
pub const COUNT_FAILED_TOAST: Duration = Duration::from_millis(5_000);
/// `copyText`'s `grid.copied` toast.
pub const SQL_COPIED_TOAST: Duration = Duration::from_millis(2_000);
/// The footer's height: `py-1` around the tallest control (the Export trigger, `h-6`) plus the
/// `border-t`. `DataGridExportMenu.vue:19` sets `h-6`, so the bar is 4 + 24 + 4 + 1 = 33 px.
pub const FOOTER_HEIGHT: f32 = 33.;

/// `countTotalRows`: the count of the grid's result (`queryStore.countTabResultRows`). `Ok(None)`
/// when the answer is not a count.
pub type CountProvider = Rc<dyn Fn(&mut App) -> Task<Result<Option<u64>, String>>>;

/// What the owner tells the footer (the `DataGrid` props it reads besides the result).
#[derive(Clone, Default)]
pub struct FooterProps {
    /// `resultGridRevision`: a new value drops the grid's own count (Vue re-keys the grid).
    pub revision: u64,
    /// `totalRowCount`.
    pub total_rows: Option<u64>,
    /// `totalRowCountLoading`.
    pub total_loading: bool,
    /// `countTotalRows` (set when the result has a `resultCountSql`).
    pub count: Option<CountProvider>,
    /// The set is one page of its statement: the surface can fetch another page.
    pub has_page: bool,
    /// `allExportResults.length > 1`.
    pub all_results: bool,
    /// `totalRowCountIsExact` is false (inverted so `Default` keeps every grid exact, R11).
    pub total_inexact: bool,
    /// `totalRowCountEstimated`.
    pub total_estimated: bool,
    /// `paginationTotalRowCount` (`DG` prop, `DB:2578`): the owner's own page bound. It wins over the grid's
    /// own counts in the pager (`resolveDataGridPaginationTotal`, `dataGridPagination.ts:66`). `None` keeps
    /// every other grid on the server-known total.
    pub pagination_total: Option<u64>,
}

impl FooterProps {
    fn same(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.total_rows == other.total_rows
            && self.total_loading == other.total_loading
            && self.has_page == other.has_page
            && self.all_results == other.all_results
            && self.total_inexact == other.total_inexact
            && self.total_estimated == other.total_estimated
            && self.pagination_total == other.pagination_total
            && match (&self.count, &other.count) {
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

/// Which footer dropdown is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FooterMenu {
    PageSize,
    Export,
}

/// The footer's own state on the grid.
pub struct FooterState {
    props: FooterProps,
    /// `manualTotalRowCount`.
    manual_total: Option<u64>,
    /// `manualTotalRowCountLoading`.
    manual_loading: bool,
    /// `manualTotalRowCountGeneration`.
    generation: u64,
    count_task: Task<()>,
    page_input: Entity<InputState>,
    custom_input: Entity<InputState>,
    /// The page the page box was last set to, and whether the grid was loading then
    /// (`DataGridPagination.vue:54-65` watchers).
    shown_page: Option<usize>,
    was_loading: bool,
    /// The custom box is filled with the size when the menu opens (`customPageSizeInput`).
    custom_dirty: bool,
    open: Option<FooterMenu>,
    size_bounds: Rc<Cell<Bounds<Pixels>>>,
    export_bounds: Rc<Cell<Bounds<Pixels>>>,
    _subscriptions: Vec<Subscription>,
}

impl FooterState {
    pub fn new(window: &mut Window, cx: &mut Context<DataGrid>) -> Self {
        let page_input = cx.new(|cx| InputState::new(window, cx));
        let custom_input = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&page_input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_page_input(window, cx);
                }
            }),
            cx.subscribe_in(&custom_input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.apply_custom_page_size(window, cx);
                }
            }),
        ];
        Self {
            props: FooterProps::default(),
            manual_total: None,
            manual_loading: false,
            generation: 0,
            count_task: Task::ready(()),
            page_input,
            custom_input,
            shown_page: None,
            was_loading: false,
            custom_dirty: true,
            open: None,
            size_bounds: Rc::default(),
            export_bounds: Rc::default(),
            _subscriptions: subscriptions,
        }
    }
}

/// `queryResultMaxRows` (`paginationMaxRows` for a results grid, `DG:752`).
fn query_result_max_rows(cx: &App) -> Option<usize> {
    let view = cx.try_global::<EditorSettingsView>()?;
    let enabled = view.get("queryResultMaxRowsEnabled") != Some(&Value::Bool(false));
    rules::effective_max_rows(enabled, view.get("queryResultMaxRows").unwrap_or(&Value::Null))
}

/// A `variant="ghost" size="icon"` button at `h-5 w-5` with a 12 px icon.
fn pager_button(id: &'static str, glyph: IconName, enabled: bool, theme: &DbxTheme) -> Stateful<Div> {
    let hover = ghost_hover(theme);
    let foreground = theme.foreground;
    let button = h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .size(ds(20.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme.radius_md)
        .child(icon(glyph, 12., theme.foreground));
    if enabled {
        button.cursor_pointer().hover(move |style| style.bg(hover).text_color(foreground))
    } else {
        button.opacity(0.5)
    }
}

impl DataGrid {
    /// The owner's props for the footer, every frame. A new `revision` drops the grid's own count
    /// (a new run re-keys Vue's grid; a page keeps it, `DG:4085-4088`).
    pub fn set_footer_props(&mut self, props: FooterProps, cx: &mut Context<Self>) {
        if props.same(&self.footer.props) {
            return;
        }
        if props.revision != self.footer.props.revision {
            self.invalidate_manual_total();
        }
        self.footer.props = props;
        cx.notify();
    }

    /// `invalidateManualTotalRowCount` (`DG:2954-2957`): a count on its way is dropped.
    pub fn invalidate_manual_total(&mut self) {
        self.footer.generation += 1;
        self.footer.manual_total = None;
    }

    /// `manualTotalRowCount` (tests).
    pub fn manual_total(&self) -> Option<u64> {
        self.footer.manual_total
    }

    /// The open footer dropdown (tests).
    pub fn footer_menu(&self) -> Option<FooterMenu> {
        self.footer.open
    }

    /// The page box and the Custom rows box (tests type into them).
    pub fn footer_inputs(&self) -> (Entity<InputState>, Entity<InputState>) {
        (self.footer.page_input.clone(), self.footer.custom_input.clone())
    }

    /// The row count and its total suffixes as one line, the way the footer reads (the recount
    /// button drops out of `grid.totalRowCountWithAction`). For tests; the paint builds the same
    /// pieces.
    pub fn footer_rows_text(&self, cx: &App) -> String {
        let result = self.result();
        if result.columns.is_empty() {
            return t_args(cx, "grid.rowsAffected", &[("count", &result.affected_rows.to_string())]).to_string();
        }
        let (_, _, all_rows_loaded) = self.page_props();
        let truncated = result.truncated && all_rows_loaded && !result.has_more;
        let key = if truncated { "grid.loadedRows" } else { "grid.totalRows" };
        let mut text = t_args(cx, key, &[("count", &result.rows.len().to_string())]).to_string();
        for suffix in total_suffix(&self.total_state()) {
            text.push(' ');
            text.push_str(&match suffix {
                TotalSuffix::WithAction { count, .. } => {
                    t_args(cx, suffix.key(), &[("count", &count.to_string()), ("button", "")]).to_string()
                }
                TotalSuffix::Exact(count) | TotalSuffix::AtLeast(count) | TotalSuffix::Estimated(count) => {
                    t_args(cx, suffix.key(), &[("count", &count.to_string())]).to_string()
                }
                TotalSuffix::Counting | TotalSuffix::CountAction => t(cx, suffix.key()).to_string(),
            });
        }
        text
    }

    fn total_state(&self) -> TotalState {
        let result = self.result();
        TotalState {
            manual_total: self.footer.manual_total,
            manual_loading: self.footer.manual_loading,
            prop_total: self.footer.props.total_rows,
            prop_is_exact: !self.footer.props.total_inexact,
            estimated: self.footer.props.total_estimated,
            prop_loading: self.footer.props.total_loading,
            affected_rows: result.affected_rows,
            row_count: result.rows.len(),
            can_count: self.footer.props.count.is_some(),
        }
    }

    /// `resolveDataGridPaginationTotal`: the owner's `paginationTotalRowCount` first, else the exact server-known
    /// total, both capped by `queryResultMaxRows`. What the pager bounds its pages with (tests read it).
    pub fn pagination_total(&self, cx: &App) -> Option<u64> {
        match self.footer.props.pagination_total {
            Some(total) => Some(query_result_max_rows(cx).map_or(total, |max| total.min(max as u64))),
            None => self.total_state().pagination_total(query_result_max_rows(cx)),
        }
    }

    fn page_state(&self, cx: &App) -> PageState {
        let (offset, size, all_rows_loaded) = self.page_props();
        let size = size.max(1);
        let result = self.result();
        PageState {
            has_more: result.has_more,
            row_count: result.rows.len(),
            page_size: size,
            page_offset: (!all_rows_loaded).then_some(offset),
            current_page: offset / size + 1,
            total: self.pagination_total(cx),
            all_rows_loaded,
            can_count: self.footer.props.count.is_some(),
        }
    }

    /// `gridPaginationBusy` (`DG:3048-3049`).
    fn pagination_busy(&self) -> bool {
        self.is_loading() || self.footer.manual_loading || self.footer.props.total_loading
    }

    fn paginate(&mut self, offset: usize, limit: usize, cx: &mut Context<Self>) {
        cx.emit(DataGridEvent::Paginate { offset, limit });
    }

    /// `firstPage`.
    fn first_page(&mut self, cx: &mut Context<Self>) {
        let state = self.page_state(cx);
        if state.current_page > 1 {
            self.paginate(0, state.page_size, cx);
        }
    }

    /// `prevPage`.
    fn previous_page(&mut self, cx: &mut Context<Self>) {
        let state = self.page_state(cx);
        if state.current_page > 1 {
            self.paginate((state.current_page - 2) * state.page_size, state.page_size, cx);
        }
    }

    /// `nextPage`.
    fn next_page(&mut self, cx: &mut Context<Self>) {
        let state = self.page_state(cx);
        if can_go_next(&state) {
            self.paginate(state.current_page * state.page_size, state.page_size, cx);
        }
    }

    /// `jumpPage` (`DG:3250-3264`). An unpaged result's local page change is not ported.
    fn jump_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let state = self.page_state(cx);
        if self.pagination_busy() || page < 1 || state.all_rows_loaded {
            return;
        }
        let target = maximum_page(&state).map_or(page, |max| page.min(max));
        if target != state.current_page {
            self.paginate((target - 1) * state.page_size, state.page_size, cx);
        }
    }

    /// `jumpToCountedLastPage` (`DG:3319-3331`).
    fn jump_to_counted_last_page(&mut self, total: u64, cx: &mut Context<Self>) {
        let total = query_result_max_rows(cx).map_or(total, |max| total.min(max as u64));
        if total == 0 {
            return;
        }
        let state = self.page_state(cx);
        let last = total.div_ceil(state.page_size as u64).max(1) as usize;
        if last > state.current_page {
            self.paginate((last - 1) * state.page_size, state.page_size, cx);
        }
    }

    /// `lastPage` (`DG:3342-3403`): with a count callback the rows are counted again first
    /// ("Navicat-style"), then the last page is fetched.
    fn last_page(&mut self, cx: &mut Context<Self>) {
        let state = self.page_state(cx);
        if state.all_rows_loaded {
            return;
        }
        if self.footer.props.count.is_some() {
            self.start_count(true, cx);
            return;
        }
        if let Some(total) = state.total {
            self.jump_to_counted_last_page(total, cx);
        }
    }

    /// `handleGridPaginationShortcut` (`DG:3405-3418`): the configured `goToFirstPage`,
    /// `goToPreviousPage`, `goToNextPage` or `goToLastPage` key pages the result. `true` when one
    /// matched and its page move is possible.
    pub(super) fn pagination_shortcut(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        const IDS: [&str; 4] = ["goToFirstPage", "goToPreviousPage", "goToNextPage", "goToLastPage"];
        let Some(id) = IDS.into_iter().find(|id| super::edit::row_actions::shortcut_matches(event, id, "", cx)) else {
            return false;
        };
        self.run_pagination_shortcut(id, cx)
    }

    /// The page move of a pagination shortcut id, under Vue's gates: paging on, not busy, no
    /// infinite scroll, and the move possible from the current page.
    pub(super) fn run_pagination_shortcut(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if !self.footer.props.has_page || self.pagination_busy() || self.data.settings.infinite_scroll {
            return false;
        }
        let state = self.page_state(cx);
        match id {
            "goToFirstPage" if state.current_page > 1 => self.first_page(cx),
            "goToPreviousPage" if state.current_page > 1 => self.previous_page(cx),
            "goToNextPage" if can_go_next(&state) => self.next_page(cx),
            "goToLastPage" if can_jump_last(&state) => self.last_page(cx),
            _ => return false,
        }
        true
    }

    /// `calculateTotalRowCount` (`DG:3442-3469`).
    pub fn calculate_total_rows(&mut self, cx: &mut Context<Self>) {
        self.start_count(false, cx);
    }

    /// The count of `calculateTotalRowCount` and `lastPage`: a stale answer (the generation
    /// moved: a new run, a refresh) is dropped; a failure toasts `grid.calculateTotalRowsFailed`.
    fn start_count(&mut self, then_last_page: bool, cx: &mut Context<Self>) {
        if self.footer.manual_loading {
            return;
        }
        let Some(provider) = self.footer.props.count.clone() else { return };
        let generation = self.footer.generation;
        self.footer.manual_loading = true;
        cx.notify();
        let task = provider(cx);
        self.footer.count_task = cx.spawn(async move |this, cx| {
            let answer = task.await;
            let _ = this.update(cx, |this, cx| {
                this.footer.manual_loading = false;
                cx.notify();
                if generation != this.footer.generation {
                    return;
                }
                match answer {
                    Ok(Some(total)) => {
                        this.footer.manual_total = Some(total);
                        if then_last_page {
                            this.jump_to_counted_last_page(total, cx);
                        }
                    }
                    Ok(None) => {}
                    Err(message) => {
                        let text = t_args(cx, "grid.calculateTotalRowsFailed", &[("message", &message)]);
                        Toast::show(text, COUNT_FAILED_TOAST, cx);
                    }
                }
            });
        });
    }

    /// `changePageSize` (`DG:3303-3313`): the size becomes the `pageSize` setting (the results
    /// preference, `dataGridPageSizePreference.ts`) and the statement starts again from row 0.
    pub fn change_page_size(&mut self, size: usize, cx: &mut Context<Self>) {
        self.footer.open = None;
        let size = normalize_page_size(&Value::from(size as u64), rules::DEFAULT_RESULT_PAGE_SIZE);
        update_grid_setting("pageSize", Value::from(size as u64), cx);
        self.paginate(0, size, cx);
        cx.notify();
    }

    /// `applyCustomPageSize`.
    fn apply_custom_page_size(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let typed = self.footer.custom_input.read(cx).value().to_string();
        let current = self.page_state(cx).page_size;
        self.change_page_size(normalize_page_size(&Value::String(typed), current), cx);
    }

    /// `applyPageInput` (`DataGridPagination.vue:67-76`).
    fn apply_page_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.page_state(cx);
        let typed = self.footer.page_input.read(cx).value().to_string();
        let max_input = maximum_input_page(state.page_size, maximum_page(&state));
        let shown = match page_input_target(&typed, state.current_page, max_input) {
            Ok(page) => {
                if page != state.current_page {
                    self.jump_page(page, cx);
                }
                page
            }
            Err(current) => current,
        };
        self.footer.page_input.update(cx, |input, cx| input.set_value(shown.to_string(), window, cx));
    }

    fn set_footer_menu(&mut self, menu: Option<FooterMenu>, cx: &mut Context<Self>) {
        if self.footer.open != menu {
            if menu == Some(FooterMenu::PageSize) {
                self.footer.custom_dirty = true;
            }
            self.footer.open = menu;
            cx.notify();
        }
    }

    /// `copyUserFacingSql` (`DG:10016`).
    fn copy_user_facing_sql(&mut self, cx: &mut Context<Self>) {
        let sql = self.sql().trim().to_string();
        if sql.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(sql));
        Toast::show(t(cx, "grid.copied"), SQL_COPIED_TOAST, cx);
    }

    /// The bottom status bar (`DG:13311-13394`).
    pub(super) fn render_footer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let page = self.page_state(cx);
        let busy = self.pagination_busy();
        // `pageInput` follows `currentPage` and is reset when loading ends.
        let loading_ended = self.footer.was_loading && !busy;
        self.footer.was_loading = busy;
        if self.footer.shown_page != Some(page.current_page) || loading_ended {
            self.footer.shown_page = Some(page.current_page);
            let text = page.current_page.to_string();
            self.footer.page_input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        if self.footer.open == Some(FooterMenu::PageSize) && self.footer.custom_dirty {
            self.footer.custom_dirty = false;
            let text = page.page_size.to_string();
            self.footer.custom_input.update(cx, |input, cx| input.set_value(text, window, cx));
        }

        let left = self.render_footer_left(&theme, cx);
        let middle = self.render_footer_sql(&theme, cx);
        let right = self.render_footer_right(&page, busy, &theme, cx);
        h_flex()
            .id("grid-footer")
            .debug_selector(|| "grid-footer".into())
            .w_full()
            .h(ds(FOOTER_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.3))
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(left)
            .child(middle)
            .child(right)
            .into_any_element()
    }

    /// `DG:13313-13354`.
    fn render_footer_left(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let result = self.result().clone();
        let has_data = !result.columns.is_empty();
        let (_, _, all_rows_loaded) = self.page_props();
        // `showTruncationWarning` (`DG:2965`): `pageLimit` is a number exactly when not all rows
        // are loaded.
        let truncated = result.truncated && all_rows_loaded && !result.has_more;
        let faint = with_opacity(theme.muted_foreground, 0.7);
        let mut rows = h_flex().id("grid-footer-rows").debug_selector(|| "grid-footer-rows".into()).flex_shrink_0();
        if has_data {
            let key = if truncated { "grid.loadedRows" } else { "grid.totalRows" };
            rows = rows.child(t_args(cx, key, &[("count", &result.rows.len().to_string())]));
            let suffixes = total_suffix(&self.total_state());
            let mut count =
                h_flex().id("grid-footer-count").debug_selector(|| "grid-footer-count".into()).text_color(faint);
            for suffix in suffixes {
                count = count.child(div().w(ds(4.)));
                count = count.child(match suffix {
                    TotalSuffix::WithAction { count: total, loading } => {
                        let marker = "\u{1}";
                        let text = t_args(cx, suffix.key(), &[("count", &total.to_string()), ("button", marker)]);
                        let (before, after) = text.split_once(marker).unwrap_or(("", text.as_ref()));
                        let title =
                            t(cx, if loading { "grid.totalRowCountLoading" } else { "grid.calculateTotalRows" });
                        let hover_bg = if theme.dark { gpui_kit::rgb(0x1f2937) } else { gpui_kit::rgb(0xe5e7eb) };
                        let foreground = theme.foreground;
                        let glyph = if loading {
                            spinner("grid-footer-count-spinner", 12., faint).into_any_element()
                        } else {
                            icon(IconName::RefreshCcw, 12., faint).into_any_element()
                        };
                        let mut button = h_flex()
                            .id("grid-footer-count-button")
                            .debug_selector(|| "grid-footer-count-button".into())
                            .size(ds(14.))
                            .mr_1()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded(ds(2.))
                            .child(glyph);
                        if loading {
                            button = button.opacity(0.5);
                        } else {
                            button = button
                                .cursor_pointer()
                                .hover(move |style| style.bg(hover_bg).text_color(foreground))
                                .on_click(cx.listener(|this, _, _, cx| this.calculate_total_rows(cx)));
                        }
                        h_flex()
                            .items_center()
                            .child(before.to_string())
                            .child(with_tooltip(button, true, title))
                            .child(after.to_string())
                            .into_any_element()
                    }
                    TotalSuffix::Exact(total) | TotalSuffix::AtLeast(total) | TotalSuffix::Estimated(total) => {
                        div().child(t_args(cx, suffix.key(), &[("count", &total.to_string())])).into_any_element()
                    }
                    TotalSuffix::Counting => div().child(t(cx, suffix.key())).into_any_element(),
                    TotalSuffix::CountAction => {
                        let foreground = theme.foreground;
                        let disabled = self.footer.manual_loading;
                        div()
                            .id("grid-footer-count-action")
                            .debug_selector(|| "grid-footer-count-action".into())
                            .underline()
                            .when(!disabled, |action| {
                                action
                                    .cursor_pointer()
                                    .hover(move |style| style.text_color(foreground))
                                    .on_click(cx.listener(|this, _, _, cx| this.calculate_total_rows(cx)))
                            })
                            .child(t(cx, suffix.key()))
                            .into_any_element()
                    }
                });
            }
            rows = rows.child(count);
        }
        h_flex()
            .min_w_0()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .overflow_hidden()
            .children(has_data.then_some(rows))
            .children(truncated.then(|| {
                div()
                    .id("grid-footer-truncated")
                    .debug_selector(|| "grid-footer-truncated".into())
                    .flex_shrink_0()
                    .text_color(gpui_kit::rgb(0xf59e0b))
                    .child("(truncated)")
            }))
            .children((!has_data).then(|| {
                div()
                    .id("grid-footer-affected")
                    .debug_selector(|| "grid-footer-affected".into())
                    .flex_shrink_0()
                    .child(t_args(cx, "grid.rowsAffected", &[("count", &result.affected_rows.to_string())]))
            }))
            .child(
                div()
                    .id("grid-footer-ms")
                    .debug_selector(|| "grid-footer-ms".into())
                    .flex_shrink_0()
                    .child(format!("{}ms", result.execution_time_ms)),
            )
            .into_any_element()
    }

    /// The SQL one-liner (`DG:13356-13366`): click copies, the tooltip shows the full SQL.
    fn render_footer_sql(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let full = self.sql().trim().to_string();
        let line = sql_one_liner(&full);
        let slot = h_flex().min_w_0().flex_1().justify_center();
        if line.is_empty() {
            return slot.into_any_element();
        }
        let full: SharedString = full.into();
        let (bg, fg) = (theme.foreground, theme.background);
        let sql = div()
            .id("grid-footer-sql")
            .debug_selector(|| "grid-footer-sql".into())
            .min_w_0()
            .max_w_full()
            .truncate()
            .opacity(0.6)
            .hover(|style| style.opacity(1.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.copy_user_facing_sql(cx)))
            .tooltip(move |window, cx| {
                let full = full.clone();
                // `TooltipContent side="top" class="max-w-md"` with `pre.text-xs.font-mono.whitespace-pre-wrap`.
                Tooltip::element(move |_, _| {
                    div()
                        .debug_selector(|| "grid-footer-sql-tooltip".into())
                        .max_w(ds(448.))
                        .font_family("Menlo")
                        .text_size(ds(12.))
                        .child(full.clone())
                })
                .px(ds(12.))
                .py(ds(6.))
                .bg(bg)
                .text_color(fg)
                .border_0()
                .build(window, cx)
            })
            .child(line);
        slot.child(sql).into_any_element()
    }

    /// `DataGridPagination.vue:86-149`.
    fn render_footer_right(
        &mut self,
        page: &PageState,
        busy: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = self.selection_summary(cx).map(|summary| {
            h_flex()
                .id("grid-selection-summary")
                .debug_selector(|| "grid-selection-summary".into())
                .flex_shrink_0()
                .items_center()
                .gap_3()
                .child(div().flex_shrink_0().child(t_args(cx, "grid.selectionSum", &[("value", &summary.sum)])))
                .child(div().flex_shrink_0().child(t_args(cx, "grid.selectionAverage", &[("value", &summary.average)])))
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .child(t_args(cx, "grid.selectionCells", &[("count", &summary.summary.cells.to_string())]))
                        .child(t_args(cx, "grid.rows", &[("count", &summary.summary.rows.to_string())])),
                )
        });
        // `Loader2 ... :class="loading ? 'animate-spin' : 'invisible'"`.
        let loader = div()
            .size(ds(12.))
            .flex_shrink_0()
            .children(busy.then(|| spinner("grid-footer-spinner", 12., theme.muted_foreground)));

        let pageable = self.footer.props.has_page;
        let size_trigger = div()
            .id("grid-page-size")
            .debug_selector(|| "grid-page-size".into())
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .h(ds(20.))
            .px(ds(6.))
            .rounded(theme.radius_md)
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|style| style.bg(theme.accent).text_color(theme.accent_foreground))
            .on_click(cx.listener(|this, _, _, cx| {
                let next = (this.footer.open != Some(FooterMenu::PageSize)).then_some(FooterMenu::PageSize);
                this.set_footer_menu(next, cx);
            }))
            .child(bounds_probe(&self.footer.size_bounds))
            .child(format!("{}{}", page.page_size, t(cx, "grid.rowsPerPageShort")));

        let back_ok = !busy && pageable && page.current_page > 1;
        let next_ok = !busy && pageable && can_go_next(page);
        let last_ok = !busy && pageable && can_jump_last(page);
        let nav = |id: &'static str,
                   glyph: IconName,
                   enabled: bool,
                   cx: &mut Context<Self>,
                   go: fn(&mut Self, &mut Context<Self>)| {
            let button = pager_button(id, glyph, enabled, theme);
            if enabled {
                button.on_click(cx.listener(move |this, _, _, cx| go(this, cx))).into_any_element()
            } else {
                button.into_any_element()
            }
        };
        let first = nav("grid-page-first", IconName::ChevronsLeft, back_ok, cx, Self::first_page);
        let previous = nav("grid-page-prev", IconName::ChevronLeft, back_ok, cx, Self::previous_page);
        let next = nav("grid-page-next", IconName::ChevronRight, next_ok, cx, Self::next_page);
        let last = nav("grid-page-last", IconName::ChevronsRight, last_ok, cx, Self::last_page);
        // `Input` `h-5 w-14 px-1 text-center text-xs tabular-nums`, `aria-label="grid.jumpToPage"`.
        let page_box = div()
            .id("grid-page-input")
            .debug_selector(|| "grid-page-input".into())
            // The grid root's capture-phase mouse-down prevents the default (focus-on-click);
            // occluding keeps the press from reaching it, as the search bar does.
            .occlude()
            .flex()
            .items_center()
            .flex_shrink_0()
            .w(ds(56.))
            .h(ds(20.))
            .px_1()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.input)
            .bg(if theme.dark { with_opacity(theme.input, 0.3) } else { gpui_kit::rgba(0) })
            .text_color(theme.foreground)
            // `handlePageInputKeydown`: every key stays in the box.
            .on_key_down(|event: &KeyDownEvent, _, cx| {
                if !super::query_controls::types_text(event) {
                    cx.stop_propagation();
                }
            })
            .child(Input::new(&self.footer.page_input).appearance(false).bordered(false).disabled(busy || !pageable));

        let export = self.render_export_trigger(theme, cx);
        let size_menu = (self.footer.open == Some(FooterMenu::PageSize))
            .then(|| self.render_page_size_menu(page.page_size, theme, cx));
        let export_menu = (self.footer.open == Some(FooterMenu::Export)).then(|| self.render_export_menu(theme, cx));
        h_flex()
            .id("grid-pagination")
            .debug_selector(|| "grid-pagination".into())
            .flex_shrink_0()
            .items_center()
            .justify_end()
            .gap_1()
            .children(summary)
            .child(loader)
            .child(size_trigger)
            .child(first)
            .child(previous)
            .child(page_box)
            .child(next)
            .child(last)
            .child(export)
            .children(size_menu)
            .children(export_menu)
            .into_any_element()
    }

    /// `DataGridExportMenu.vue`: `h-6 px-2 gap-1 text-foreground/80`, `Upload` 14 px, the label, a chevron.
    fn render_export_trigger(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let label = t(cx, "grid.export");
        h_flex()
            .id("grid-export")
            .debug_selector(|| "grid-export".into())
            .relative()
            .flex_shrink_0()
            .h(ds(24.))
            .px_2()
            .gap_1()
            .items_center()
            .justify_center()
            .whitespace_nowrap()
            .rounded(theme.radius_md)
            .text_color(with_opacity(theme.foreground, 0.8))
            .cursor_pointer()
            .hover(|style| style.bg(theme.accent).text_color(theme.accent_foreground))
            .on_click(cx.listener(|this, _, _, cx| {
                let next = (this.footer.open != Some(FooterMenu::Export)).then_some(FooterMenu::Export);
                this.set_footer_menu(next, cx);
            }))
            .child(bounds_probe(&self.footer.export_bounds))
            .child(icon(IconName::Upload, 14., with_opacity(theme.foreground, 0.8)))
            .child(label)
            .child(icon(IconName::ChevronDown, 12., with_opacity(theme.foreground, 0.4)))
            .into_any_element()
    }

    /// A `LightDropdown` menu panel (`min-w-32 p-1 rounded-md`, `align="end"`) above or below its
    /// trigger.
    fn footer_dropdown(
        &mut self,
        id: &'static str,
        anchor: Rc<Cell<Bounds<Pixels>>>,
        width: Option<f32>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let trigger = anchor;
        popover_surface(theme)
            .id(id)
            .debug_selector(move || id.into())
            .min_w(ds(128.))
            .when_some(width, |panel, width| panel.w(ds(width)))
            .p_1()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.set_footer_menu(None, cx);
                }
                cx.stop_propagation();
            }))
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if !trigger.get().contains(&event.position) {
                    this.set_footer_menu(None, cx);
                }
            }))
    }

    fn anchored_menu(anchor: Bounds<Pixels>, panel: impl IntoElement, cx: &App) -> AnyElement {
        // The status bar is at the bottom: the menu opens upwards, right-aligned (`align="end"`).
        deferred(
            anchored()
                .position(point(anchor.right(), anchor.top() - ds_px_cx(4., cx)))
                .anchor(Anchor::BottomRight)
                .snap_to_window_with_margin(ds_px_cx(8., cx))
                .child(panel),
        )
        .with_priority(1)
        .into_any_element()
    }

    /// The rows-per-page `LightDropdown` (`content-class="w-36"`) with the Custom rows section.
    fn render_page_size_menu(&mut self, current: usize, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let anchor = self.footer.size_bounds.get();
        let unit = t(cx, "grid.rowsPerPageShort");
        let rows: Vec<_> = page_size_options(current)
            .into_iter()
            .map(|size| {
                menu_row(("grid-page-size-option", size).into(), format!("grid-page-size-option-{size}"), true, theme)
                    .on_click(cx.listener(move |this, _, _, cx| this.change_page_size(size, cx)))
                    .child(format!("{size} {unit}"))
            })
            .collect();
        let apply_label = t(cx, "grid.applyPageSize");
        let apply = h_flex()
            .id("grid-page-size-apply")
            .debug_selector(|| "grid-page-size-apply".into())
            .size(ds(24.))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(if theme.dark { with_opacity(theme.input, 0.3) } else { theme.background })
            .cursor_pointer()
            .hover(|style| style.bg(theme.muted))
            .on_click(cx.listener(|this, _, window, cx| this.apply_custom_page_size(window, cx)))
            .child(icon(IconName::Check, 12., theme.foreground));
        let panel = self
            .footer_dropdown("grid-page-size-menu", self.footer.size_bounds.clone(), Some(144.), theme, cx)
            .child(v_flex().children(rows))
            .child(div().h(ds(1.)).mx(ds(-4.)).my_1().bg(theme.border))
            .child(
                div()
                    .px(ds(6.))
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "grid.customRowsPerPage")),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .px(ds(6.))
                    .pb_1()
                    .child(
                        div()
                            .id("grid-page-size-custom")
                            .debug_selector(|| "grid-page-size-custom".into())
                            .occlude()
                            .w(ds(80.))
                            .h(ds(24.))
                            .flex_shrink_0()
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(theme.input)
                            .px(ds(6.))
                            .text_xs()
                            .child(Input::new(&self.footer.custom_input).appearance(false).bordered(false)),
                    )
                    .child(with_tooltip(apply, true, apply_label)),
            );
        Self::anchored_menu(anchor, panel, cx)
    }

    /// The Export `LightDropdown`: `exportMenuItems` (`DG:7525-7630`). Only query results pass
    /// `fullExportResult` (`CA:1930`), so a table data grid shows the plain list. A row runs
    /// `selectExportMenuItem` (`export/mod.rs`).
    fn render_export_menu(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let anchor = self.footer.export_bounds.get();
        let ctx = ExportMenuContext {
            full_result_export: self.context() == GridContext::Results,
            results_with_sql: self.context().export_with_sql(self.sql()),
            all_results: self.footer.props.all_results,
            multi_row: self.selection().multi_row_count() > 1,
        };
        let mut column = v_flex();
        for (index, entry) in export_menu_items(&ctx).into_iter().enumerate() {
            if entry.separator_before {
                column = column.child(div().h(ds(1.)).mx(ds(-4.)).my_1().bg(theme.border));
            }
            let key = entry.key;
            column = column.child(
                menu_row(("grid-export-item", index).into(), format!("grid-export-item-{index}"), true, theme)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_footer_menu(None, cx);
                        this.run_export(key, window, cx);
                    }))
                    .child(t(cx, key)),
            );
        }
        let panel =
            self.footer_dropdown("grid-export-menu", self.footer.export_bounds.clone(), None, theme, cx).child(column);
        Self::anchored_menu(anchor, panel, cx)
    }
}

/// A `LightDropdown` item: `gap-1.5 rounded-md px-1.5 py-1 text-sm`, `disabled:opacity-50`.
fn menu_row(id: ElementId, selector: String, enabled: bool, theme: &DbxTheme) -> Stateful<Div> {
    let row = h_flex()
        .id(id)
        .debug_selector(move || selector.clone())
        .w_full()
        .items_center()
        .gap(ds(6.))
        .px(ds(6.))
        .py_1()
        .rounded(theme.radius_md)
        .text_sm()
        .whitespace_nowrap();
    if enabled {
        row.cursor_pointer().hover(|style| style.bg(theme.accent).text_color(theme.accent_foreground))
    } else {
        row.opacity(0.5)
    }
}

#[cfg(test)]
#[path = "footer_tests.rs"]
mod tests;
