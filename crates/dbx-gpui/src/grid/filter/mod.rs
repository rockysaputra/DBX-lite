//! Filters of the result grid (P2.6 Task 8): the structured filter builder under the topbar
//! filter button, the column filter popover (local value filters and the database value filter)
//! and the cell Filter submenu.
//!
//! - `rules`, `persistence`, `local`, `column_where`: the pure parts, replayed against the Vue
//!   fixture (`tests/edit_parity/filters.rs`).
//! - `builder_popover`: `DataGridFilterBuilder.vue` (layout "popover") in `DataGridQueryControls.vue`.
//! - `column_popover`: `DataGridColumnFilterPopover.vue` and `useDataGridColumnFilters.ts`.
//!
//! The server filters go through the WHERE input: [`DataGrid::apply_structured_filters`] and the
//! cell Filter rows combine their condition with the manual WHERE (`combineWhereInputs`) and apply
//! it (`DataGridEvent::ApplyConditions`, page one, the owner rebuilds the SQL; pending edits go
//! with the page, as in Vue). The in-grid value filters are an index list over the loaded rows
//! composed as sort, then local filters, then the search filter, then the status filter
//! (`DG:4311-4372`), never a copy of rows.

pub mod builder_popover;
pub mod column_popover;
pub mod column_where;
pub mod local;
pub mod persistence;
pub mod rules;

use crate::workspace::metrics::ds;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::{AppContext as _, Bounds, Context, Entity, Pixels, Subscription, Task, Window};
use serde_json::Value;

use self::column_popover::ColumnPopover;
use self::local::LocalFilters;
use self::persistence::{FilterMemory, FilterState, ServerColumnFilter, SettingsFilterStorage};
use self::rules::{FilterBuilder, FilterColumn, FilterRule, RuleContext};
use super::data_grid::DataGrid;
use super::edit::pending::RowRef;
use crate::i18n::t;
use crate::table_data::conditions::{combine_where_inputs, ConditionKind};
use crate::workspace::title_bar::Toast;

/// `toast(...)` default duration of the builder's notices.
const NOTICE_TOAST: Duration = Duration::from_millis(3_000);

/// The distinct values of a column (`executeQuery` of `buildDataGridColumnDistinctValuesSql`):
/// `(value, count)` rows, and whether the server hit the limit (`result.truncated`).
#[derive(Clone, Debug, Default)]
pub struct ColumnValues {
    pub rows: Vec<(Value, Option<i64>)>,
    pub limited: bool,
}

/// Runs the distinct-values SQL for the grid's owner (the table-data tab's executor).
pub type ColumnValueProvider = Rc<dyn Fn(String, &mut gpui_kit::App) -> Task<Result<ColumnValues, String>>>;

/// The table behind a data grid, for the distinct-values SQL (`tableMeta` of the props).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterTable {
    pub catalog: Option<String>,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub table_name: String,
}

/// What the owner tells the grid about the table (`tableMeta`, `connectionId`, `cacheKey`,
/// `resolvedDatabaseType`): the columns the rules can name, the dialect, the persistence keys.
#[derive(Clone)]
pub struct FilterSetup {
    pub columns: Vec<FilterColumn>,
    pub db_type: Option<DatabaseType>,
    pub driver_profile: Option<String>,
    pub identifier_quote: Option<String>,
    /// `structuredFilterCacheKey` (`DG:1154`).
    pub cache_key: String,
    /// `structuredFilterScopeKey` (`DG:1155`).
    pub scope_key: String,
    pub table: Option<FilterTable>,
    /// Present when the database value filter can run (`canUseServerColumnFilter`).
    pub values: Option<ColumnValueProvider>,
}

impl FilterSetup {
    fn same(&self, other: &Self) -> bool {
        self.columns == other.columns
            && self.db_type == other.db_type
            && self.driver_profile == other.driver_profile
            && self.identifier_quote == other.identifier_quote
            && self.cache_key == other.cache_key
            && self.scope_key == other.scope_key
            && self.table == other.table
            && self.values.is_some() == other.values.is_some()
    }

    fn column_names(&self) -> Vec<String> {
        self.columns.iter().map(|column| column.name.clone()).collect()
    }
}

/// The inputs of one rule: the value, the range end and the IN list.
pub struct RuleInputs {
    pub id: String,
    pub value: Entity<InputState>,
    pub end: Entity<InputState>,
    pub list: Entity<TextareaState>,
    pub column_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub mode_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub row_bounds: Rc<Cell<Bounds<Pixels>>>,
    _subscriptions: Vec<Subscription>,
}

/// Which select of a rule is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectKind {
    Column,
    Mode,
}

/// A drag of the grip of a rule (`draggingRuleId`).
#[derive(Clone, Debug)]
pub struct RuleDrag {
    pub id: String,
    /// `(ruleId, position, targetIndex)` of the drop line.
    pub drop: Option<(String, bool, usize)>,
}

/// The context filter target captured when the cell menu opens (`ContextFilterTarget`): the menu
/// closes before its action runs, so the cell and the result are kept.
#[derive(Clone)]
pub struct ContextFilterTarget {
    pub column: usize,
    pub column_name: String,
    pub value: Value,
    pub result: Arc<super::CompactResult>,
}

/// Everything the filters keep besides the grid's data.
pub struct FilterRuntime {
    pub(super) setup: Option<FilterSetup>,
    pub(super) builder: FilterBuilder,
    pub(super) open: bool,
    pub(super) column_search: Entity<InputState>,
    pub(super) inputs: Vec<RuleInputs>,
    pub(super) select: Option<(String, SelectKind)>,
    pub(super) active_column: usize,
    pub(super) drag: Option<RuleDrag>,
    pub(super) button_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) memory: FilterMemory,
    pub(super) local: LocalFilters,
    pub(super) server: BTreeMap<usize, ServerColumnFilter>,
    pub(super) popover: Option<ColumnPopover>,
    pub(super) applying_only: bool,
    /// The rule whose value shows the Shift+Enter hint.
    pub(super) hint_rule: Option<String>,
    /// The text filter workbench (`dataGridFilterEditorView = "text"`): its live height and resize drag.
    pub(in crate::grid) workbench: crate::grid::text_filter_workbench::WorkbenchState,
    /// `localFilterPopoverWidth` while the popover is open or was resized.
    pub(super) popover_width: Option<f32>,
    /// The `(cacheKey, scopeKey)` the rules were loaded for.
    hydrated_for: Option<(String, String)>,
    pub(super) context_target: Option<ContextFilterTarget>,
    /// `localFilterSummaries` of the in-grid filters (B5: not rebuilt every frame).
    pub(crate) summary_cache: column_popover::SummaryCache,
    _subscriptions: Vec<Subscription>,
}

impl FilterRuntime {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DataGrid>) -> Self {
        let placeholder = t(cx, "grid.filterBuilderSearchColumns");
        let column_search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&column_search, |this, _, event: &InputEvent, cx| {
            match event {
                InputEvent::Change => {
                    // `updateColumnSearch`: the highlight goes back to the first match.
                    this.filters.active_column = 0;
                    cx.notify();
                }
                // `handleColumnSearchKeydown`: Enter picks the highlighted column, Shift+Enter also
                // adds a rule.
                InputEvent::PressEnter { shift, .. } => this.pick_active_column(*shift, cx),
                _ => {}
            }
        });
        Self {
            setup: None,
            builder: FilterBuilder::default(),
            open: false,
            column_search,
            inputs: Vec::new(),
            select: None,
            active_column: 0,
            drag: None,
            button_bounds: Rc::default(),
            memory: FilterMemory::default(),
            local: LocalFilters::new(),
            server: BTreeMap::new(),
            popover: None,
            applying_only: false,
            hint_rule: None,
            workbench: Default::default(),
            popover_width: None,
            hydrated_for: None,
            context_target: None,
            summary_cache: column_popover::SummaryCache::default(),
            _subscriptions: vec![subscription],
        }
    }

    pub(in crate::grid) fn column_names(&self) -> Vec<String> {
        self.setup.as_ref().map(FilterSetup::column_names).unwrap_or_default()
    }
}

fn new_rule_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl DataGrid {
    // ---- reads ----

    /// `canUseWhereSearch`: the table metadata is there and the controls show.
    pub fn can_use_where_search(&self) -> bool {
        self.query_controls.usable && self.query_controls_visible()
    }

    /// `canUseServerColumnFilter`.
    pub fn can_use_server_column_filter(&self) -> bool {
        self.can_use_where_search() && self.filters.setup.as_ref().is_some_and(|setup| setup.values.is_some())
    }

    /// What the owner told the grid about the table.
    pub fn filter_setup(&self) -> Option<&FilterSetup> {
        self.filters.setup.as_ref()
    }

    pub fn filter_rules(&self) -> &[FilterRule] {
        &self.filters.builder.rules
    }

    /// `appliedStructuredWhereInput`.
    pub fn applied_structured_where(&self) -> &str {
        &self.filters.builder.applied_where
    }

    pub fn local_column_filters(&self) -> &LocalFilters {
        &self.filters.local
    }

    pub fn server_column_filters(&self) -> &BTreeMap<usize, ServerColumnFilter> {
        &self.filters.server
    }

    /// `localFilterCount`.
    pub fn local_filter_count(&self) -> usize {
        self.filters.local.values().filter(|values| !values.is_empty()).count()
    }

    /// `hasLocalColumnFilters`.
    pub fn has_local_column_filters(&self) -> bool {
        self.local_filter_count() > 0
    }

    /// `filterButtonCount` (`useDataGridColumnFilters.ts:106`).
    pub fn filter_button_count(&self) -> usize {
        rules::active_count(&self.filters.builder.rules) + self.local_filter_count() + self.filters.server.len()
    }

    /// `filterButtonActive` (`useDataGridColumnFilters.ts:107`).
    pub fn filter_button_active(&self) -> bool {
        !self.filters.builder.applied_where.trim().is_empty()
            || self.has_local_column_filters()
            || !self.filters.server.is_empty()
    }

    /// `hasActiveFilter` (`DG:4714`) without the search: a filter is on.
    pub fn has_active_filter(&self) -> bool {
        self.filter_button_active()
    }

    /// `dataGridFilterEditorView` (`DG:1231`).
    pub fn filter_editor_view(&self, cx: &gpui_kit::App) -> String {
        cx.try_global::<crate::settings::editor::EditorSettingsView>()
            .map(|settings| settings.enum_or_default("dataGridFilterEditorView", &["quick", "conditions", "text"]))
            .unwrap_or_else(|| "quick".to_owned())
    }

    fn rule_context<'a>(&'a self) -> Option<RuleContext<'a>> {
        let setup = self.filters.setup.as_ref()?;
        Some(RuleContext {
            db: setup.db_type.or(self.meta.db_type),
            identifier_quote: setup.identifier_quote.as_deref(),
            columns: &setup.columns,
        })
    }

    /// `buildStructuredWhereFromRules` over the current rules.
    pub fn structured_where_text(&self) -> String {
        match self.rule_context() {
            Some(ctx) => rules::build_structured_where(&self.filters.builder.rules, &ctx),
            None => String::new(),
        }
    }

    /// The WHERE the table loads with: the typed WHERE combined with the applied structured one
    /// (`currentWhereInput`, `DG:3155`). Without a structured filter the typed text stays as typed.
    pub(super) fn combined_where(&self, typed: &str) -> String {
        let applied = &self.filters.builder.applied_where;
        if applied.trim().is_empty() {
            return typed.to_owned();
        }
        combine_where_inputs(typed, applied).unwrap_or_default()
    }

    // ---- setup, persistence ----

    /// The owner's table facts (`tableMeta`, ...). A new `(cacheKey, scopeKey)` loads the rules
    /// remembered for it (`loadStructuredFilterStateForScope`, `DG:1496-1533`).
    pub fn set_filter_setup(&mut self, setup: Option<FilterSetup>, cx: &mut Context<Self>) {
        let unchanged = match (&self.filters.setup, &setup) {
            (Some(old), Some(new)) => old.same(new),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }
        let keys = setup.as_ref().map(|setup| (setup.cache_key.clone(), setup.scope_key.clone()));
        self.filters.setup = setup;
        if keys != self.filters.hydrated_for {
            self.filters.hydrated_for = keys.clone();
            if keys.is_some() {
                self.hydrate_filters(cx);
            }
        }
        // `watch(columns)` of the builder: a rule on a missing column moves to the first column.
        let columns = self.filters.column_names();
        self.filters.builder.remap_columns(&columns);
        cx.notify();
    }

    /// `loadStructuredFilterStateForScope`.
    fn hydrate_filters(&mut self, cx: &mut Context<Self>) {
        let Some((cache_key, scope_key)) = self.filters.hydrated_for.clone() else { return };
        let loaded = {
            let storage = SettingsFilterStorage(&mut *cx);
            self.filters.memory.load(&storage, &cache_key, &scope_key)
        };
        let columns = self.filters.column_names();
        match loaded {
            Some(state) => {
                self.filters.builder.rules = state.rules;
                self.filters.builder.applied_where = state.applied_where;
                self.filters.server = state.server_column_filters;
                self.filters.inputs.clear();
                let restored = self.combined_where(&state.manual_where);
                self.sync_condition_inputs(Some(&state.manual_where), None, cx);
                if !restored.trim().is_empty() {
                    // The restored filters are what the tab shows (`emit("update:whereInput", ...)`).
                    self.apply_condition(ConditionKind::Where, cx);
                }
            }
            None => {
                self.filters.builder.applied_where.clear();
                self.filters.server.clear();
                self.filters.inputs.clear();
                self.filters.builder.rules =
                    if columns.is_empty() { Vec::new() } else { vec![FilterRule::new(new_rule_id())] };
            }
        }
    }

    /// `persistStructuredFilterState` (`DG:1485-1494`).
    pub(super) fn persist_filters(&mut self, cx: &mut Context<Self>) {
        let Some((cache_key, scope_key)) = self.filters.hydrated_for.clone() else { return };
        let (manual, _) = self.raw_condition_inputs(cx);
        let state = FilterState {
            scope_key,
            manual_where: manual,
            rules: self.filters.builder.rules.clone(),
            applied_where: self.filters.builder.applied_where.clone(),
            server_column_filters: self.filters.server.clone(),
        };
        let mut storage = SettingsFilterStorage(&mut *cx);
        self.filters.memory.save(&mut storage, &cache_key, state);
    }

    /// Forgets the in-memory rules, as if the app restarted (tests).
    pub fn drop_filter_memory(&mut self) {
        self.filters.memory.drop_memory();
    }

    // ---- the builder's rules ----

    /// `ensureRule`.
    pub fn ensure_filter_rule(&mut self) {
        let columns = self.filters.column_names();
        self.filters.builder.ensure_rule(&columns, &mut new_rule_id);
    }

    /// `addRule`.
    pub fn add_filter_rule(&mut self, cx: &mut Context<Self>) {
        let columns = self.filters.column_names();
        self.filters.builder.add_rule(&columns, &mut new_rule_id);
        self.persist_filters(cx);
        cx.notify();
    }

    /// `removeRule`.
    pub fn remove_filter_rule(&mut self, id: &str, cx: &mut Context<Self>) {
        self.filters.builder.remove_rule(id);
        self.filters.inputs.retain(|inputs| inputs.id != id);
        if self.filters.select.as_ref().is_some_and(|(rule, _)| rule == id) {
            self.filters.select = None;
        }
        self.persist_filters(cx);
        cx.notify();
    }

    /// `updateRule`.
    pub fn update_filter_rule(&mut self, id: &str, patch: impl FnOnce(&mut FilterRule), cx: &mut Context<Self>) {
        self.filters.builder.update_rule(id, patch);
        self.persist_filters(cx);
        cx.notify();
    }

    /// `moveRule`.
    pub fn move_filter_rule(&mut self, id: &str, target_index: usize, cx: &mut Context<Self>) {
        self.filters.builder.move_rule(id, target_index as f64);
        self.persist_filters(cx);
        cx.notify();
    }

    /// `resetStructuredFilters`: the rules back to one empty rule; the applied WHERE goes.
    pub fn reset_structured_filters(&mut self, cx: &mut Context<Self>) {
        let columns = self.filters.column_names();
        self.filters.builder.reset(&columns, &mut new_rule_id);
        self.filters.inputs.clear();
        self.persist_filters(cx);
        cx.notify();
    }

    // ---- applying ----

    /// `applyStructuredWhere` (`DG:1605-1609`): the builder closes and the WHERE applies.
    fn apply_structured_where(&mut self, where_text: String, cx: &mut Context<Self>) {
        self.filters.builder.applied_where = where_text;
        self.filters.open = false;
        self.filters.select = None;
        self.apply_condition(ConditionKind::Where, cx);
    }

    /// `applyStructuredFilters` (`DG:1611-1614`): Apply.
    pub fn apply_structured_filters(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_where_search() {
            return;
        }
        let where_text = self.structured_where_text();
        self.apply_structured_where(where_text, cx);
    }

    /// `applyOnlyStructuredFilter` (`DG:1617-1644`): enables the one rule, disables the others and
    /// applies. An incomplete rule only shows a notice.
    pub fn apply_only_structured_filter(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.can_use_where_search() || self.filters.applying_only {
            return;
        }
        let Some(rule) = self.filters.builder.rules.iter().find(|rule| rule.id == id).cloned() else { return };
        let db = self.rule_context().and_then(|ctx| ctx.db);
        if rule.column.is_empty() || !rules::rule_is_complete(&rule, db) {
            Toast::show(t(cx, "grid.filterBuilderCompleteRuleFirst"), NOTICE_TOAST, cx);
            return;
        }
        // Built before the enabled states change, so an invalid condition cannot clear the filter.
        let only = FilterRule { disabled: false, ..rule };
        let where_text = match self.rule_context() {
            Some(ctx) => rules::build_structured_where(std::slice::from_ref(&only), &ctx),
            None => String::new(),
        };
        if where_text.is_empty() {
            Toast::show(t(cx, "grid.filterBuilderCompleteRuleFirst"), NOTICE_TOAST, cx);
            return;
        }
        self.filters.builder.enable_only_rule(id);
        self.apply_structured_where(where_text, cx);
    }

    /// `clearAllFilters` (`DG:1563-1568`): the typed WHERE, the rules and the in-grid filters go,
    /// and the table reloads without them.
    pub fn clear_all_filters(&mut self, cx: &mut Context<Self>) {
        self.sync_condition_inputs(Some(""), None, cx);
        self.reset_structured_filters(cx);
        self.clear_local_filter(None, false, cx);
        if self.can_use_where_search() {
            self.apply_condition(ConditionKind::Where, cx);
        } else {
            self.persist_filters(cx);
        }
    }

    // ---- the cell Filter submenu ----

    /// `onGridContextMenuOpen` (`DG:915-931`): the cell the menu opened on.
    pub fn capture_context_filter_target(&mut self, display_col: usize, display_row: usize) {
        let target = (|| {
            let column = self.actual_col(display_col)?;
            let column_name = self.data.result.columns.get(column)?.clone();
            let row: RowRef = self.row_ref_at(display_row)?;
            Some(ContextFilterTarget {
                column,
                column_name,
                value: self.current_value(row, column),
                result: self.data.result.clone(),
            })
        })();
        self.filters.context_target = target;
    }

    /// `applyContextFilter` (`DG:6037-6052`): the cell's condition joins the typed WHERE.
    pub fn apply_context_filter(&mut self, mode: rules::FilterMode, cx: &mut Context<Self>) {
        if !self.can_use_where_search() {
            return;
        }
        let Some(target) = self.filters.context_target.take() else { return };
        // `props.result !== sourceResult`: the rows moved on while the menu was open.
        if !Arc::ptr_eq(&target.result, &self.data.result) {
            return;
        }
        let Some(setup) = self.filters.setup.as_ref() else { return };
        let info = setup.columns.iter().find(|column| column.name == target.column_name).and_then(|c| c.info.clone());
        let condition = dbx_core::data_grid_sql::build_data_grid_context_filter_condition(
            dbx_core::data_grid_sql::DataGridContextFilterConditionOptions {
                database_type: setup.db_type.or(self.meta.db_type),
                identifier_quote: setup.identifier_quote.clone(),
                column_name: target.column_name,
                mode: mode.core(),
                value: target.value,
                values: Vec::new(),
                end_value: None,
                column_info: info,
            },
        );
        let Some(condition) = condition else { return };
        let (typed, _) = self.raw_condition_inputs(cx);
        let existing = typed.trim();
        let next = if existing.is_empty() { condition } else { format!("({existing}) AND ({condition})") };
        self.sync_condition_inputs(Some(&next), None, cx);
        self.apply_condition(ConditionKind::Where, cx);
    }

    // ---- the in-grid view ----

    /// The local sort permutation filtered by the value filters: the base of the search filter
    /// (`localFilteredRows` over `sortedRows`). `None` is the result's own order.
    pub(super) fn recompute_base(&mut self) {
        let base = if self.filters.local.values().all(|values| values.is_empty()) {
            self.sort_order.clone()
        } else {
            let rows = self.data.result.rows.len();
            let passing = local::filtered_indexes(&self.filters.local, rows, &|row, col| {
                self.current_value(RowRef::Source(row as u32), col)
            });
            passing.map(|passing| match &self.sort_order {
                // The sort keeps its order; only the rows that pass stay.
                Some(order) => {
                    let mut keep = vec![false; rows];
                    for row in &passing {
                        keep[*row as usize] = true;
                    }
                    Arc::from(order.iter().copied().filter(|row| keep[*row as usize]).collect::<Vec<_>>())
                }
                None => Arc::from(passing),
            })
        };
        self.base_order = base;
    }

    /// The value filters changed: the view, the search and the display map follow.
    pub(super) fn local_filters_changed(&mut self, cx: &mut Context<Self>) {
        // `applyLocalFilter` (`CF:298-317`) leaves `selectedRowIds` alone: the selected rows that
        // are still shown stay selected (B6). A search that runs in the background applies its
        // rows later through `set_view`, which keeps them too.
        let kept_rows = self.selected_row_refs();
        self.recompute_base();
        self.reset_selection();
        self.rerun_search(cx);
        if let Some(kept) = kept_rows {
            self.reselect_rows(&kept, cx);
        }
        self.scroll_to_row(0, cx);
        self.persist_filters(cx);
        cx.notify();
    }

    /// A new result keeps the value filters when it has the same columns (the component stays);
    /// other columns drop them.
    pub(super) fn keep_local_filters_for(&mut self, previous: &[String], next: &[String]) {
        if previous != next {
            self.filters.local.clear();
        }
    }

    /// A new row passes the value filters (`rowMatchesLocalColumnFilters(row)`, `DG:4360`).
    pub(super) fn new_row_matches_local_filters(&self, row: RowRef) -> bool {
        let pending = self.edit.pending.borrow();
        local::row_matches(&self.filters.local, &|col| pending.value(row, col).cloned().unwrap_or(Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_ids_are_unique() {
        assert_ne!(new_rule_id(), new_rule_id());
    }
}

impl DataGrid {
    /// The popovers of the filters: the builder under the filter button and the column filter under
    /// the header cell.
    pub(super) fn render_filter_overlays(
        &mut self,
        window: &mut Window,
        theme: &crate::theme::DbxTheme,
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::AnyElement> {
        let mut out = Vec::new();
        out.extend(self.render_filter_builder(window, theme, cx));
        out.extend(self.render_column_filter(window, theme, cx));
        out
    }

    /// The chip of a grid without WHERE controls (`DG:11555-11563`): the number of in-grid value
    /// filters, a click clears them.
    pub(super) fn render_local_filter_chip(
        &mut self,
        theme: &crate::theme::DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        use gpui_kit::component::h_flex;
        use gpui_kit::{
            InteractiveElement as _, IntoElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
        };

        use crate::icons::IconName;
        use crate::query::result_pane::icon;
        use crate::theme::with_opacity;

        if !self.has_local_column_filters() || self.query_controls_visible() {
            return None;
        }
        let primary = theme.primary;
        let count = self.local_filter_count();
        let chip = h_flex()
            .id("grid-local-filter-chip")
            .debug_selector(|| "grid-local-filter-chip".into())
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .rounded(ds(4.))
            .border_1()
            .border_color(with_opacity(primary, 0.3))
            .bg(with_opacity(primary, 0.1))
            .px(ds(6.))
            .py(ds(2.))
            .text_size(ds(11.))
            .line_height(ds(16.))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(primary)
            .cursor_pointer()
            .hover(move |style| style.bg(with_opacity(primary, 0.15)))
            .on_click(cx.listener(|this, _, _, cx| this.clear_local_filter(None, true, cx)))
            .child(icon(IconName::Funnel, 12., primary))
            .child(count.to_string())
            .child(icon(IconName::X, 12., primary));
        let chip = crate::workspace::with_tooltip(chip, true, t(cx, "grid.clearLocalFilters"));
        Some(h_flex().items_center().gap_1().px_2().py(ds(2.)).min_w_0().child(chip).into_any_element())
    }
}
