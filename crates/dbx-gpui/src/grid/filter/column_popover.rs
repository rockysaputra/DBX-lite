//! The column filter popover (`DataGridColumnFilterPopover.vue`, "CP") and its logic
//! (`composables/useDataGridColumnFilters.ts`, "CF"). It opens from the header chevron menu
//! (`CM:231-245`): "Local filter" lists the values of the loaded rows with counts, "Database value
//! filter" lists the table's distinct values (`build_data_grid_column_distinct_values_sql`) and
//! turns the checked ones into a server condition (`build_data_grid_column_values_filter_condition`)
//! in the WHERE input.
//!
//! The local filter is a set of value keys per column ([`super::local::LocalFilters`]); the grid
//! shows the rows that pass as an index list (`DataGrid::recompute_base`), never row copies.
//!
//! The popover is `localFilterPopoverWidth` wide (360 px, 240 px minimum, resizable from both
//! edges, saved with the editor settings).

use crate::workspace::metrics::{ds, ds_px, rem_scale};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use dbx_core::data_grid_sql::{
    build_data_grid_column_distinct_values_sql, DataGridColumnDistinctValuesSqlOptions, DataGridColumnInfo,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, Anchor, AnyElement, Bounds, Context, CursorStyle,
    DispatchPhase, Entity, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    SharedString, Subscription, Task, Window,
};
use serde_json::{json, Value};

use super::column_where::{
    append_condition, remove_condition, replace_condition, value_filter_condition, value_filter_options,
    values_filter_condition, values_filter_options,
};
use super::local::{self, LocalFilterOption};
use super::rules::parse_filter_value;
use crate::grid::data_grid::DataGrid;
use crate::grid::edit::pending::RowRef;
use crate::grid::toolbar::{ghost_hover, popover_surface, shadow_xl};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::{icon, spinner};
use crate::table_data::conditions::ConditionKind;
use crate::theme::{with_opacity, DbxTheme};

/// `LOCAL_FILTER_POPOVER_DEFAULT_WIDTH` (`DG:1092`).
pub const POPOVER_DEFAULT_WIDTH: f32 = 360.;
/// `LOCAL_FILTER_POPOVER_MIN_WIDTH`.
pub const POPOVER_MIN_WIDTH: f32 = 240.;
/// `LOCAL_FILTER_POPOVER_VIEWPORT_PADDING`.
pub const POPOVER_VIEWPORT_PADDING: f32 = 16.;
/// `DATA_GRID_SERVER_COLUMN_FILTER_LIMIT`.
pub const SERVER_VALUE_LIMIT: usize = 1000;
/// `SERVER_COLUMN_FILTER_DEBOUNCE_MS`.
const SERVER_DEBOUNCE: Duration = Duration::from_millis(300);
/// The local options shown at most (`.slice(0, 500)`, `CF:141`).
pub const LOCAL_OPTION_LIMIT: usize = 500;
/// The list's `max-h-72`.
const LIST_MAX_HEIGHT: f32 = 288.;

/// `clampLocalFilterPopoverWidth` (`DG:1101-1106`) for a viewport `viewport` wide and an optional
/// tighter maximum.
pub fn clamp_popover_width(width: f32, viewport: f32, maximum: Option<f32>) -> f32 {
    let width = if width.is_finite() { width } else { POPOVER_DEFAULT_WIDTH };
    let max = (viewport - 32.).max(0.).min(maximum.unwrap_or(f32::INFINITY)).max(0.);
    let min = POPOVER_MIN_WIDTH.min(max);
    width.min(max).max(min).round()
}

/// `DataGridLocalFilterDraft.mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalFilterMode {
    Local,
    Server,
}

/// A resize of the popover in progress (`onLocalFilterResizeStart`).
#[derive(Clone, Copy, Debug)]
struct Resize {
    right: bool,
    start_x: f32,
    start_width: f32,
    start_offset: f32,
    start_left: f32,
    start_right: f32,
}

/// The open popover: the draft of `localFilterDraft` and what the Database value filter loaded.
pub struct ColumnPopover {
    pub column: usize,
    pub mode: LocalFilterMode,
    /// The checked value keys.
    pub values: BTreeSet<String>,
    pub touched: bool,
    pub search: Entity<InputState>,
    pub anchor: Bounds<Pixels>,
    /// The loaded rows' values (local mode), by label, with counts.
    pub all_options: Vec<LocalFilterOption>,
    /// `serverFilterOptions`.
    pub server_options: Vec<LocalFilterOption>,
    pub loading: bool,
    pub error: String,
    pub limited: bool,
    pub value_by_key: BTreeMap<String, Value>,
    generation: u64,
    debounce: Option<Task<()>>,
    load: Option<Task<()>>,
    offset_x: f32,
    resize: Option<Resize>,
    _subscription: Subscription,
}

impl ColumnPopover {
    /// `localFilterAllOptions`.
    pub fn all(&self) -> &[LocalFilterOption] {
        match self.mode {
            LocalFilterMode::Server => &self.server_options,
            LocalFilterMode::Local => &self.all_options,
        }
    }
}

impl DataGrid {
    // ---- reads ----

    pub fn column_filter_open(&self) -> bool {
        self.filters.popover.is_some()
    }

    pub fn column_filter(&self) -> Option<&ColumnPopover> {
        self.filters.popover.as_ref()
    }

    /// `localFilterPopoverWidth`.
    pub fn column_filter_width(&self, cx: &gpui_kit::App) -> f32 {
        self.filters.popover_width.unwrap_or_else(|| {
            let saved = cx
                .try_global::<crate::settings::editor::EditorSettingsView>()
                .and_then(|settings| settings.get("localFilterPopoverWidth").and_then(Value::as_f64))
                .map_or(POPOVER_DEFAULT_WIDTH, |width| width as f32);
            clamp_popover_width(saved, 1920., None)
        })
    }

    /// The search text of the popover (`localFilterSearch`).
    pub fn column_filter_search(&self, cx: &gpui_kit::App) -> String {
        self.filters.popover.as_ref().map(|popover| popover.search.read(cx).value().to_string()).unwrap_or_default()
    }

    /// `localFilterOptions`: the options the search keeps (the server's own are already searched),
    /// at most 500.
    pub fn column_filter_options(&self, cx: &gpui_kit::App) -> Vec<LocalFilterOption> {
        let Some(popover) = self.filters.popover.as_ref() else { return Vec::new() };
        if popover.mode == LocalFilterMode::Server {
            return popover.server_options.clone();
        }
        let query = popover.search.read(cx).value().trim().to_lowercase();
        popover
            .all_options
            .iter()
            .filter(|option| query.is_empty() || option.label.to_lowercase().contains(&query))
            .take(LOCAL_OPTION_LIMIT)
            .cloned()
            .collect()
    }

    /// `localFilterTypedValue`.
    fn typed_value(&self, cx: &gpui_kit::App) -> String {
        self.column_filter_search(cx).trim().to_owned()
    }

    /// `canApplyTypedLocalFilterValue` (`CF:153-158`).
    pub fn can_apply_typed_value(&self, cx: &gpui_kit::App) -> bool {
        let Some(popover) = self.filters.popover.as_ref() else { return false };
        let typed = self.typed_value(cx);
        if typed.is_empty() || !self.can_use_where_search() {
            return false;
        }
        let typed = typed.to_lowercase();
        !popover.all().iter().any(|option| option.label.to_lowercase() == typed)
    }

    /// `localFilterActive(columnIndex)`: the header funnel highlights.
    pub fn column_filter_active(&self, column: usize) -> bool {
        self.filters.local.get(&column).is_some_and(|values| !values.is_empty())
            || self.filters.server.contains_key(&column)
    }

    /// How many times the in-grid filter summaries were built (B5 tests).
    #[cfg(test)]
    pub(crate) fn filter_summary_builds(&self) -> u32 {
        self.filters.summary_cache.builds()
    }

    /// `localFilterSummaries` (`CF:108-124`): one entry per filtered column, three values at most.
    /// Vue's `computed` caches it; here the in-grid part is cached per (result, pending
    /// generation, value filters, `max_chars`), so a frame with the builder open walks no rows.
    pub fn local_filter_summaries(&self, cx: &gpui_kit::App) -> Vec<FilterSummary> {
        let columns = &self.data.result.columns;
        let name = |column: usize| columns.get(column).cloned().unwrap_or_else(|| format!("#{}", column + 1));
        let generation = self.edit.pending.borrow().generation();
        let cached =
            self.filters.summary_cache.get(&self.data.result, generation, self.data.max_chars, &self.filters.local);
        let local = match cached {
            Some(local) => local,
            None => {
                let mut built = Vec::new();
                for (column, selected) in self.filters.local.iter().filter(|(_, selected)| !selected.is_empty()) {
                    let labels: BTreeMap<String, String> =
                        self.local_options(*column, cx).into_iter().map(|option| (option.key, option.label)).collect();
                    let values: Vec<String> =
                        selected.iter().map(|key| labels.get(key).cloned().unwrap_or_else(|| key.clone())).collect();
                    built.push(FilterSummary::new(*column, name(*column), values));
                }
                self.filters.summary_cache.store(
                    &self.data.result,
                    generation,
                    self.data.max_chars,
                    &self.filters.local,
                    built,
                )
            }
        };
        let mut out = local.to_vec();
        for (column, filter) in &self.filters.server {
            out.push(FilterSummary::new(*column, name(*column), filter.labels.clone()));
        }
        out
    }

    /// `buildLocalFilterOptions(columnIndex)`: the loaded rows' values (edited values included) and
    /// the pending new rows', by label.
    pub fn local_options(&self, column: usize, _cx: &gpui_kit::App) -> Vec<LocalFilterOption> {
        let column_type = self.data.result.column_types.get(column).cloned();
        let max_chars = self.data.max_chars;
        let rows = self.data.result.rows.len();
        let pending = self.edit.pending.borrow();
        let source = (0..rows).map(|row| self.current_value(RowRef::Source(row as u32), column));
        let new = pending
            .new_rows()
            .iter()
            .map(|row| pending.value(RowRef::New(row.token), column).cloned().unwrap_or(Value::Null))
            .collect::<Vec<_>>();
        local::build_options(source.chain(new), &|value| {
            crate::grid::cell_text_for_column(value, column_type.as_deref(), max_chars).to_string()
        })
    }

    // ---- open / close ----

    /// `openLocalFilter` (`CF:173-187`).
    pub fn open_local_filter(
        &mut self,
        column: usize,
        server_requested: bool,
        anchor: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = if server_requested && self.can_use_server_column_filter() {
            LocalFilterMode::Server
        } else {
            LocalFilterMode::Local
        };
        self.filters.open = false;
        self.filters.select = None;
        let all_options = if mode == LocalFilterMode::Local { self.local_options(column, cx) } else { Vec::new() };
        let values: BTreeSet<String> = match mode {
            LocalFilterMode::Server => BTreeSet::new(),
            LocalFilterMode::Local => self
                .filters
                .local
                .get(&column)
                .cloned()
                .unwrap_or_else(|| all_options.iter().map(|option| option.key.clone()).collect()),
        };
        let placeholder = t(cx, "grid.searchValues");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            this.column_filter_search_changed(cx);
        });
        let width = self.column_filter_width(cx);
        // The popover's geometry is design px (R1): window coordinates over the UI scale.
        let viewport = f32::from(window.viewport_size().width) / rem_scale(cx);
        self.filters.popover_width = Some(clamp_popover_width(width, viewport, None));
        self.filters.popover = Some(ColumnPopover {
            column,
            mode,
            values,
            touched: false,
            search: search.clone(),
            anchor,
            all_options,
            server_options: Vec::new(),
            loading: false,
            error: String::new(),
            limited: false,
            value_by_key: BTreeMap::new(),
            generation: 0,
            debounce: None,
            load: None,
            offset_x: 0.,
            resize: None,
            _subscription: subscription,
        });
        search.update(cx, |input, cx| input.focus(window, cx));
        if mode == LocalFilterMode::Server {
            self.load_server_filter_values(column, String::new(), cx);
        }
        cx.notify();
    }

    /// `closeLocalFilter` (`CF:189-195`).
    pub fn close_local_filter(&mut self, cx: &mut Context<Self>) {
        if self.filters.popover.take().is_some() {
            self.in_window(cx, |grid, window, cx| window.focus(&grid.focus, cx));
            cx.notify();
        }
    }

    /// `watch(localFilterSearch)`: in server mode the search runs on the database, 300 ms after
    /// the last key.
    fn column_filter_search_changed(&mut self, cx: &mut Context<Self>) {
        let search = self.column_filter_search(cx);
        let Some(popover) = self.filters.popover.as_mut() else { return };
        if popover.mode == LocalFilterMode::Server {
            let column = popover.column;
            popover.debounce = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SERVER_DEBOUNCE).await;
                let _ = this.update(cx, |this, cx| {
                    let open = this.filters.popover.as_ref().is_some_and(|popover| popover.column == column);
                    if open {
                        this.load_server_filter_values(column, search, cx);
                    }
                });
            }));
        }
        cx.notify();
    }

    // ---- draft ----

    /// `toggleLocalFilterValue`.
    pub fn toggle_local_filter_value(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(popover) = self.filters.popover.as_mut() else { return };
        if !popover.values.remove(key) {
            popover.values.insert(key.to_owned());
        }
        popover.touched = true;
        cx.notify();
    }

    /// `localFilterAllVisibleSelected`.
    pub fn all_visible_selected(&self, cx: &gpui_kit::App) -> bool {
        let options = self.column_filter_options(cx);
        self.filters.popover.as_ref().is_some_and(|popover| {
            !options.is_empty() && options.iter().all(|option| popover.values.contains(&option.key))
        })
    }

    /// `toggleAllLocalFilterOptions`: every shown value on, or off when all of them are on.
    pub fn toggle_all_local_filter_options(&mut self, cx: &mut Context<Self>) {
        let options = self.column_filter_options(cx);
        let all_selected = self.all_visible_selected(cx);
        let Some(popover) = self.filters.popover.as_mut() else { return };
        for option in options {
            if all_selected {
                popover.values.remove(&option.key);
            } else {
                popover.values.insert(option.key);
            }
        }
        popover.touched = true;
        cx.notify();
    }

    // ---- apply ----

    /// `applyLocalFilter` (`CF:298-317`).
    pub fn apply_local_filter(&mut self, cx: &mut Context<Self>) {
        let Some(popover) = self.filters.popover.as_ref() else { return };
        if popover.mode == LocalFilterMode::Server {
            self.apply_server_column_filter(cx);
            return;
        }
        let column = popover.column;
        let options = self.column_filter_options(cx);
        let all_keys: BTreeSet<String> = popover.all().iter().map(|option| option.key.clone()).collect();
        let draft_all_selected = !all_keys.is_empty() && all_keys.iter().all(|key| popover.values.contains(key));
        if self.can_apply_typed_value(cx) && draft_all_selected && options.is_empty() {
            self.apply_typed_local_filter_value(cx);
            return;
        }
        let selected: BTreeSet<String> = if self.typed_value(cx).is_empty() {
            popover.values.clone()
        } else {
            popover.values.iter().filter(|key| options.iter().any(|option| &option.key == *key)).cloned().collect()
        };
        self.filters.local = local::filter_after_apply(&self.filters.local, column, &selected, &all_keys);
        self.close_local_filter(cx);
        self.local_filters_changed(cx);
    }

    /// `applyServerColumnFilter` (`CF:319-354`): the checked values become one condition in the
    /// WHERE input.
    fn apply_server_column_filter(&mut self, cx: &mut Context<Self>) {
        let Some(popover) = self.filters.popover.as_ref() else { return };
        let (column, touched) = (popover.column, popover.touched);
        if !touched && self.typed_value(cx).is_empty() {
            self.close_local_filter(cx);
            return;
        }
        if self.can_apply_typed_value(cx) && popover.server_options.is_empty() {
            self.apply_typed_local_filter_value(cx);
            return;
        }
        let Some(column_name) = self.data.result.columns.get(column).cloned() else { return };
        let keys: Vec<String> = popover.values.iter().cloned().collect();
        let values: Vec<Value> = keys.iter().filter_map(|key| popover.value_by_key.get(key).cloned()).collect();
        if values.is_empty() {
            self.close_local_filter(cx);
            return;
        }
        let Some(options) = self.column_filter_options_for(&column_name, values.clone()) else { return };
        let Some(condition) = values_filter_condition(options) else { return };
        let labels: Vec<String> = values.iter().map(|value| self.filter_label(value, column)).collect();
        self.filters.local.remove(&column);
        let previous = self.filters.server.get(&column).map(|filter| filter.condition.clone());
        let (typed, _) = self.raw_condition_inputs(cx);
        let next = replace_condition(Some(&typed), previous.as_deref(), Some(&condition));
        self.filters.server.insert(column, super::persistence::ServerColumnFilter { condition, keys, labels });
        self.close_local_filter(cx);
        self.sync_condition_inputs(Some(&next), None, cx);
        self.apply_condition(ConditionKind::Where, cx);
        self.local_filters_changed(cx);
    }

    /// `applyTypedLocalFilterValue` (`CF:356-387`): "Filter by <typed text>" on the database.
    pub fn apply_typed_local_filter_value(&mut self, cx: &mut Context<Self>) {
        let Some(popover) = self.filters.popover.as_ref() else { return };
        let (column, server) = (popover.column, popover.mode == LocalFilterMode::Server);
        let Some(column_name) = self.data.result.columns.get(column).cloned() else { return };
        let typed = self.typed_value(cx);
        let (db, quote, info) = self.column_filter_facts(&column_name);
        let options = value_filter_options(
            db,
            quote.as_deref(),
            &column_name,
            info.as_ref().map(|info| info.data_type.as_str()),
            &typed,
        );
        let Some(condition) = value_filter_condition(options) else { return };
        self.filters.local.remove(&column);
        let (current, _) = self.raw_condition_inputs(cx);
        let next = if server {
            let previous = self.filters.server.get(&column).map(|filter| filter.condition.clone());
            let value = if typed.eq_ignore_ascii_case("null") {
                Value::Null
            } else {
                parse_filter_value(&typed, info.as_ref().map(|info| info.data_type.as_str()), db)
            };
            let label = self.filter_label(&value, column);
            self.filters.server.insert(
                column,
                super::persistence::ServerColumnFilter {
                    condition: condition.clone(),
                    keys: vec![local::local_filter_key(&value)],
                    labels: vec![label],
                },
            );
            replace_condition(Some(&current), previous.as_deref(), Some(&condition))
        } else {
            append_condition(Some(&current), Some(&condition))
        };
        self.close_local_filter(cx);
        self.sync_condition_inputs(Some(&next), None, cx);
        self.apply_condition(ConditionKind::Where, cx);
        self.local_filters_changed(cx);
    }

    /// `clearLocalFilter(columnIndex?, applyServerWhereFilter)` (`CF:389-414`).
    pub fn clear_local_filter(&mut self, column: Option<usize>, apply_server_where: bool, cx: &mut Context<Self>) {
        let (typed, _) = self.raw_condition_inputs(cx);
        let mut next_where = typed.clone();
        let mut removed_server = false;
        match column {
            None => {
                self.filters.local.clear();
                for filter in self.filters.server.values() {
                    next_where = remove_condition(Some(&next_where), Some(&filter.condition));
                }
                removed_server = !self.filters.server.is_empty();
                self.filters.server.clear();
            }
            Some(column) => {
                self.filters.local.remove(&column);
                if let Some(filter) = self.filters.server.remove(&column) {
                    removed_server = true;
                    next_where = remove_condition(Some(&next_where), Some(&filter.condition));
                }
            }
        }
        if next_where != typed {
            self.sync_condition_inputs(Some(&next_where), None, cx);
        }
        self.close_local_filter(cx);
        self.local_filters_changed(cx);
        if removed_server && apply_server_where && self.can_use_where_search() {
            self.apply_condition(ConditionKind::Where, cx);
        }
    }

    // ---- server values ----

    /// `loadServerFilterValues` (`CF:221-268`): the distinct values with counts, searched on the
    /// database. An older answer is dropped.
    fn load_server_filter_values(&mut self, column: usize, search: String, cx: &mut Context<Self>) {
        let Some(column_name) = self.data.result.columns.get(column).cloned() else { return };
        let Some(setup) = self.filters.setup.as_ref() else { return };
        let (Some(provider), Some(table)) = (setup.values.clone(), setup.table.clone()) else { return };
        let info = setup.columns.iter().find(|candidate| candidate.name == column_name).and_then(|c| c.info.clone());
        let sql = build_data_grid_column_distinct_values_sql(DataGridColumnDistinctValuesSqlOptions {
            database_type: setup.db_type.or(self.meta.db_type),
            driver_profile: setup.driver_profile.clone(),
            identifier_quote: setup.identifier_quote.clone(),
            catalog: table.catalog,
            database: table.database,
            schema: table.schema,
            table_name: table.table_name,
            column_name: column_name.clone(),
            column_info: info,
            where_input: None,
            search_value: Some(search.trim().to_owned()).filter(|text| !text.is_empty()),
            limit: Some(SERVER_VALUE_LIMIT),
            include_counts: true,
        });
        let Some(popover) = self.filters.popover.as_mut() else { return };
        popover.generation += 1;
        let generation = popover.generation;
        popover.loading = true;
        popover.error.clear();
        popover.limited = false;
        let answer = provider(sql, cx);
        popover.load = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| this.server_values_loaded(column, generation, answer, cx));
        }));
        cx.notify();
    }

    fn server_values_loaded(
        &mut self,
        column: usize,
        generation: u64,
        answer: Result<super::ColumnValues, String>,
        cx: &mut Context<Self>,
    ) {
        let column_type = self.data.result.column_types.get(column).cloned();
        let max_chars = self.data.max_chars;
        let Some(popover) = self.filters.popover.as_mut() else { return };
        if popover.generation != generation || popover.column != column {
            return;
        }
        popover.loading = false;
        match answer {
            Err(error) => {
                popover.server_options.clear();
                popover.error = error;
            }
            Ok(values) => {
                // `serverFilterOptionsFromResult`: equal keys add their counts.
                let mut options: Vec<LocalFilterOption> = Vec::new();
                for (value, count) in values.rows {
                    let key = local::local_filter_key(&value);
                    match options.iter_mut().find(|option| option.key == key) {
                        Some(option) => option.count = Some(option.count.unwrap_or(0) + count.unwrap_or(0)),
                        None => {
                            let label = local::local_filter_label(&value, |value| {
                                crate::grid::cell_text_for_column(value, column_type.as_deref(), max_chars).to_string()
                            });
                            options.push(LocalFilterOption { key, label, count, value });
                        }
                    }
                }
                for option in &options {
                    popover.value_by_key.insert(option.key.clone(), option.value.clone());
                }
                popover.limited = values.limited || options.len() >= SERVER_VALUE_LIMIT;
                // `syncServerFilterDraft`: an untouched draft starts from the active filter's keys.
                if !popover.touched {
                    popover.values = match self.filters.server.get(&column) {
                        Some(active) => active.keys.iter().cloned().collect(),
                        None => options.iter().map(|option| option.key.clone()).collect(),
                    };
                }
                if let Some(popover) = self.filters.popover.as_mut() {
                    popover.server_options = options;
                }
            }
        }
        cx.notify();
    }

    // ---- helpers ----

    fn filter_label(&self, value: &Value, column: usize) -> String {
        let column_type = self.data.result.column_types.get(column).cloned();
        let max_chars = self.data.max_chars;
        local::local_filter_label(value, |value| {
            crate::grid::cell_text_for_column(value, column_type.as_deref(), max_chars).to_string()
        })
    }

    /// The dialect, quoting and column info of the table's column (`getTableMeta()?.columns`).
    fn column_filter_facts(
        &self,
        column_name: &str,
    ) -> (Option<dbx_core::models::connection::DatabaseType>, Option<String>, Option<DataGridColumnInfo>) {
        match self.filters.setup.as_ref() {
            Some(setup) => (
                setup.db_type.or(self.meta.db_type),
                setup.identifier_quote.clone(),
                setup.columns.iter().find(|column| column.name == column_name).and_then(|column| column.info.clone()),
            ),
            None => (self.meta.db_type, None, None),
        }
    }

    fn column_filter_options_for(
        &self,
        column_name: &str,
        values: Vec<Value>,
    ) -> Option<dbx_core::data_grid_sql::DataGridColumnValuesFilterConditionOptions> {
        let (db, quote, info) = self.column_filter_facts(column_name);
        Some(values_filter_options(
            db,
            quote.as_deref(),
            column_name,
            info.as_ref().map(|info| info.data_type.as_str()),
            values,
        ))
    }

    // ---- resize ----

    fn start_popover_resize(&mut self, right: bool, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let width = self.column_filter_width(cx);
        let s = rem_scale(cx);
        let Some(popover) = self.filters.popover.as_mut() else { return };
        let _ = window;
        let left = f32::from(popover.anchor.left()) / s + popover.offset_x;
        popover.resize = Some(Resize {
            right,
            start_x: x,
            start_width: width,
            start_offset: popover.offset_x,
            start_left: left,
            start_right: left + width,
        });
        cx.notify();
    }

    fn popover_resize_to(&mut self, x: f32, viewport: f32, cx: &mut Context<Self>) {
        let Some(popover) = self.filters.popover.as_mut() else { return };
        let Some(resize) = popover.resize else { return };
        let delta = x - resize.start_x;
        if resize.right {
            let max = viewport - POPOVER_VIEWPORT_PADDING - resize.start_left;
            self.filters.popover_width = Some(clamp_popover_width(resize.start_width + delta, viewport, Some(max)));
        } else {
            let max = resize.start_right - POPOVER_VIEWPORT_PADDING;
            let width = clamp_popover_width(resize.start_width - delta, viewport, Some(max));
            popover.offset_x = resize.start_offset + resize.start_width - width;
            self.filters.popover_width = Some(width);
        }
        cx.notify();
    }

    /// `onLocalFilterResizeEnd`: the width is saved with the editor settings.
    fn end_popover_resize(&mut self, cx: &mut Context<Self>) {
        let Some(popover) = self.filters.popover.as_mut() else { return };
        if popover.resize.take().is_none() {
            return;
        }
        if let Some(width) = self.filters.popover_width {
            crate::grid::update_grid_setting("localFilterPopoverWidth", json!(width), cx);
        }
        cx.notify();
    }

    // ---- render ----

    /// The popover (`DataGridColumnFilterPopover.vue:50-133`), under the header cell.
    pub(in crate::grid) fn render_column_filter(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let popover = self.filters.popover.as_ref()?;
        let column = popover.column;
        let server = popover.mode == LocalFilterMode::Server;
        let (anchor, offset_x) = (popover.anchor, popover.offset_x);
        let (loading, error, limited) = (popover.loading, popover.error.clone(), popover.limited);
        let resizing = popover.resize.is_some();
        let search_state = popover.search.clone();
        let options = self.column_filter_options(cx);
        let all_count = popover.all().len();
        let draft = popover.values.clone();
        let width = self.column_filter_width(cx);
        let s = rem_scale(cx);
        let viewport = f32::from(window.viewport_size().width) / s;
        let all_selected = self.all_visible_selected(cx);
        let can_typed = self.can_apply_typed_value(cx);
        let typed = self.typed_value(cx);
        let column_name = self.data.result.columns.get(column).cloned().unwrap_or_default();
        let title = if server {
            t_args(cx, "grid.databaseValueFilterFor", &[("column", &column_name)])
        } else {
            t_args(cx, "grid.localFilterFor", &[("column", &column_name)])
        };
        let (muted, border, accent) = (theme.muted_foreground, theme.border, theme.accent);
        let blue = gpui_kit::rgb(0x2563eb);
        let checkbox = |checked: bool| {
            div().flex().items_center().justify_center().size(ds(16.)).flex_shrink_0().rounded(ds(4.)).border_1().map(
                |boxed| {
                    if checked {
                        boxed.border_color(blue).bg(blue).child(icon(IconName::Check, 12., gpui_kit::white()))
                    } else {
                        boxed.border_color(border).bg(theme.background)
                    }
                },
            )
        };

        let header_row = h_flex()
            .items_center()
            .px_2()
            .py(ds(4.))
            .border_b_1()
            .border_color(border)
            .bg(with_opacity(theme.muted, 0.4))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(muted)
            .child(
                div()
                    .id("grid-column-filter-all")
                    .debug_selector(|| "grid-column-filter-all".into())
                    .w(ds(28.))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_all_local_filter_options(cx)))
                    .child(checkbox(all_selected)),
            )
            .child(div().flex_1().min_w_0().child(t(cx, "grid.value")))
            .child(div().w(ds(56.)).flex_shrink_0().text_right().child(t(cx, "grid.count")));

        let status = (server && (loading || !error.is_empty() || limited)).then(|| {
            let text: SharedString = if loading {
                t(cx, "grid.loadingValues")
            } else if !error.is_empty() {
                error.clone().into()
            } else {
                t_args(cx, "grid.serverValuesLimited", &[("count", &SERVER_VALUE_LIMIT.to_string())])
            };
            h_flex()
                .debug_selector(|| "grid-column-filter-status".into())
                .items_center()
                .gap(ds(6.))
                .px_2()
                .py(ds(4.))
                .border_b_1()
                .border_color(border)
                .text_size(ds(11.))
                .line_height(ds(16.))
                .text_color(muted)
                .children(loading.then(|| spinner("grid-column-filter-spinner", 12., muted)))
                .child(div().min_w_0().truncate().child(text))
        });

        let rows: Vec<AnyElement> = options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let key = option.key.clone();
                let checked = draft.contains(&key);
                let null = option.value.is_null();
                h_flex()
                    .id(("grid-column-filter-option", index))
                    .debug_selector(move || format!("grid-column-filter-option-{index}"))
                    .w_full()
                    .items_center()
                    .px_2()
                    .py(ds(4.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_local_filter_value(&key, cx)))
                    .child(div().w(ds(28.)).flex_shrink_0().child(checkbox(checked)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("Menlo")
                            .when(null, |label| label.italic().text_color(muted))
                            .child(option.label.clone()),
                    )
                    .child(
                        div()
                            .w(ds(56.))
                            .flex_shrink_0()
                            .text_right()
                            .text_color(muted)
                            .child(option.count.map(|count| count.to_string()).unwrap_or_default()),
                    )
                    .into_any_element()
            })
            .collect();
        let more = (!server && all_count > options.len()).then(|| {
            div().px_2().py(ds(2.)).text_center().text_size(ds(10.)).text_color(muted).child(t_args(
                cx,
                "grid.moreValues",
                &[("count", &(all_count - options.len()).to_string())],
            ))
        });
        let typed_row = can_typed.then(|| {
            h_flex()
                .id("grid-column-filter-typed")
                .debug_selector(|| "grid-column-filter-typed".into())
                .w_full()
                .items_center()
                .px_2()
                .py(ds(4.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(theme.primary)
                .cursor_pointer()
                .hover(move |style| style.bg(accent))
                .on_click(cx.listener(|this, _, _, cx| this.apply_typed_local_filter_value(cx)))
                .child(div().w(ds(28.)).flex_shrink_0().child(icon(IconName::Search, 14., theme.primary)))
                .child(div().flex_1().min_w_0().truncate().font_family("Menlo").child(t_args(
                    cx,
                    "grid.filterTypedValue",
                    &[("value", &typed)],
                )))
        });
        let empty = (options.is_empty() && !can_typed && !loading).then(|| {
            div()
                .debug_selector(|| "grid-column-filter-empty".into())
                .px_2()
                .py(ds(24.))
                .text_center()
                .text_size(ds(12.))
                .text_color(muted)
                .child(t(cx, "grid.noSearchResults"))
        });

        let button = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .items_center()
                .justify_center()
                .h(ds(28.))
                .px_2()
                .rounded(theme.radius_md)
                .text_size(ds(12.))
                .cursor_pointer()
        };
        let hover = ghost_hover(theme);
        let footer = h_flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py(ds(6.))
            .border_t_1()
            .border_color(border)
            .bg(with_opacity(theme.muted, 0.4))
            .child(
                button("grid-column-filter-clear")
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.clear_local_filter(Some(column), true, cx)))
                    .child(t(cx, "grid.clearFilter")),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        button("grid-column-filter-cancel")
                            .border_1()
                            .border_color(border)
                            .bg(theme.background)
                            .hover(move |style| style.bg(hover))
                            .on_click(cx.listener(|this, _, _, cx| this.close_local_filter(cx)))
                            .child(t(cx, "dangerDialog.cancel")),
                    )
                    .child(
                        button("grid-column-filter-apply")
                            .bg(theme.primary)
                            .text_color(theme.primary_foreground)
                            .on_click(cx.listener(|this, _, _, cx| this.apply_local_filter(cx)))
                            .child(t(cx, "grid.applyFilter")),
                    ),
            );

        let handle = |right: bool| {
            let id: &'static str =
                if right { "grid-column-filter-resize-right" } else { "grid-column-filter-resize-left" };
            let primary = theme.primary;
            div()
                .id(id)
                .debug_selector(move || id.into())
                .absolute()
                .top_0()
                .h_full()
                .w(ds(6.))
                .when(right, |handle| handle.right_0())
                .when(!right, |handle| handle.left_0())
                .cursor(CursorStyle::ResizeLeftRight)
                .hover(move |style| style.bg(with_opacity(primary, 0.3)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.start_popover_resize(right, f32::from(event.position.x) / rem_scale(cx), window, cx);
                        cx.stop_propagation();
                    }),
                )
        };

        let left = f32::from(anchor.left()) / s + offset_x;
        let body = popover_surface(theme)
            .id("grid-column-filter")
            .debug_selector(|| "grid-column-filter".into())
            .relative()
            .w(ds(width))
            .max_w(ds((viewport - 32.).max(0.)))
            .overflow_hidden()
            .shadow(shadow_xl(cx))
            .text_size(ds(12.))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => this.close_local_filter(cx),
                    "enter" => this.apply_local_filter(cx),
                    _ => {}
                }
                cx.stop_propagation();
            }))
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                // A press on the header cell that opened it is the menu's own.
                if !anchor.contains(&event.position) {
                    this.close_local_filter(cx);
                }
            }))
            .child(handle(false))
            .child(handle(true))
            .child(
                div()
                    .debug_selector(|| "grid-column-filter-title".into())
                    .px_2()
                    .py(ds(6.))
                    .border_b_1()
                    .border_color(border)
                    .bg(with_opacity(theme.muted, 0.4))
                    .text_center()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(ds(6.))
                    .px_2()
                    .py(ds(6.))
                    .border_b_1()
                    .border_color(border)
                    .child(icon(IconName::Search, 14., muted))
                    .child(
                        div()
                            .debug_selector(|| "grid-column-filter-search".into())
                            .min_w_0()
                            .flex_1()
                            .h(ds(28.))
                            .text_size(ds(12.))
                            .child(Input::new(&search_state).appearance(false).bordered(false)),
                    ),
            )
            .child(header_row)
            .children(status)
            .child(
                v_flex()
                    .id("grid-column-filter-list")
                    .debug_selector(|| "grid-column-filter-list".into())
                    .max_h(ds(LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .py(ds(2.))
                    .children(rows)
                    .children(more)
                    .children(typed_row)
                    .children(empty),
            )
            .child(footer);

        let resize_listeners = resizing.then(|| {
            let grid = cx.weak_entity();
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let on_move = grid.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble {
                            let viewport = f32::from(window.viewport_size().width);
                            let _ = on_move.update(cx, |this, cx| {
                                let s = rem_scale(cx);
                                this.popover_resize_to(f32::from(event.position.x) / s, viewport / s, cx)
                            });
                        }
                    });
                    let on_up = grid.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            let _ = on_up.update(cx, |this, cx| this.end_popover_resize(cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0()
        });
        Some(
            deferred(
                anchored()
                    .position(point(ds_px(left, window), anchor.bottom() + ds_px(4., window)))
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(ds_px(8., window))
                    .child(div().child(body).children(resize_listeners)),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

/// One entry of `localFilterSummaries`: a column and its first three values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterSummary {
    pub column: usize,
    pub column_name: String,
    pub values: Vec<String>,
    pub hidden_value_count: usize,
}

impl FilterSummary {
    fn new(column: usize, column_name: String, values: Vec<String>) -> Self {
        Self {
            column,
            column_name,
            hidden_value_count: values.len().saturating_sub(3),
            values: values.into_iter().take(3).collect(),
        }
    }
}

/// The in-grid part of `localFilterSummaries`, kept until the result, the pending overlay, the
/// value filters or `max_chars` change. The `Weak` pins the result's allocation, so a new result
/// can never reuse its address.
#[derive(Default)]
pub struct SummaryCache {
    entry: std::cell::RefCell<Option<SummaryEntry>>,
    /// How many times the summaries were built (tests).
    builds: std::cell::Cell<u32>,
}

struct SummaryEntry {
    result: std::sync::Weak<crate::grid::CompactResult>,
    generation: u64,
    max_chars: usize,
    local: super::local::LocalFilters,
    summaries: std::rc::Rc<[FilterSummary]>,
}

impl SummaryCache {
    fn get(
        &self,
        result: &std::sync::Arc<crate::grid::CompactResult>,
        generation: u64,
        max_chars: usize,
        local: &super::local::LocalFilters,
    ) -> Option<std::rc::Rc<[FilterSummary]>> {
        let entry = self.entry.borrow();
        let entry = entry.as_ref()?;
        let same = std::ptr::eq(entry.result.as_ptr(), std::sync::Arc::as_ptr(result))
            && entry.generation == generation
            && entry.max_chars == max_chars
            && &entry.local == local;
        same.then(|| entry.summaries.clone())
    }

    fn store(
        &self,
        result: &std::sync::Arc<crate::grid::CompactResult>,
        generation: u64,
        max_chars: usize,
        local: &super::local::LocalFilters,
        summaries: Vec<FilterSummary>,
    ) -> std::rc::Rc<[FilterSummary]> {
        let summaries: std::rc::Rc<[FilterSummary]> = summaries.into();
        self.builds.set(self.builds.get() + 1);
        *self.entry.borrow_mut() = Some(SummaryEntry {
            result: std::sync::Arc::downgrade(result),
            generation,
            max_chars,
            local: local.clone(),
            summaries: summaries.clone(),
        });
        summaries
    }

    #[cfg(test)]
    pub fn builds(&self) -> u32 {
        self.builds.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popover_width_defaults_to_360_and_clamps() {
        assert_eq!(POPOVER_DEFAULT_WIDTH, 360.);
        assert_eq!(clamp_popover_width(360., 1280., None), 360.);
        assert_eq!(clamp_popover_width(100., 1280., None), 240.);
        assert_eq!(clamp_popover_width(5000., 1280., None), 1248.);
        assert_eq!(clamp_popover_width(500., 1280., Some(300.)), 300.);
        // A viewport narrower than the minimum shrinks the minimum.
        assert_eq!(clamp_popover_width(360., 200., None), 168.);
        assert_eq!(clamp_popover_width(f32::NAN, 1280., None), 360.);
    }

    #[test]
    fn summaries_show_three_values_and_count_the_rest() {
        let summary = FilterSummary::new(1, "a".into(), ["1", "2", "3", "4", "5"].map(str::to_owned).to_vec());
        assert_eq!(summary.values, ["1", "2", "3"]);
        assert_eq!(summary.hidden_value_count, 2);
    }
}
