//! The WHERE / ORDER BY controls of the table-data topbar (`DataGridQueryControls.vue`, "QC",
//! with the field of `DataGridConditionEditor.vue`, "CE"): the filter button, the WHERE input,
//! the resize grip and the ORDER BY input, in the toolbar's flex-1 middle.
//!
//! The inputs are single-line `InputState`s. Enter applies (`ApplyConditions`, page 1, the SQL is
//! rebuilt by the owner), Escape closes the history list, the chevron opens it, the cross clears.
//! The history is `table_data::conditions` (`dbx-data-grid-condition-history`). The filter button
//! is Task 8's popover and stays disabled here; the column-name suggestions and the syntax
//! highlight of the editor are in parity-gaps.md.
//!
//! The owner (`TableDataSurface`) configures the controls through [`DataGrid::set_conditions`]
//! and reads them with [`DataGrid::condition_inputs`] when it rebuilds the SQL (Refresh, a page).

use crate::workspace::metrics::{ds, ds_px, rem_scale};
use std::cell::Cell;
use std::rc::Rc;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, Anchor, AnyElement, App, Bounds, Context, CursorStyle, Entity,
    EntityInputHandler, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Rgba, SharedString, Subscription, TextAlign, TextRun, Window,
};

use super::condition_editor::{
    accept, column_options, complete_quote, highlight_tokens, identifier_quote, suggest, ConditionColumn,
    ConditionTokenType, Suggestion,
};
use super::data_grid::{DataGrid, DataGridEvent, GridContext};
use super::toolbar::{ghost_hover, popover_surface};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::{bounds_probe, icon};
use crate::sql::completion::{database_type_name, ConditionMode};
use crate::table_data::conditions::{
    normalize_condition_input, normalize_where_input, store_history, stored_history, ConditionKind, OwnedConditionScope,
};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::{capture_list_keys, shadow_md, ListKey};
use crate::workspace::with_tooltip;

/// The field: `h-6` (CE `class="relative h-6 ..."`, `style="height: 24px"`).
pub const INPUT_HEIGHT: f32 = 24.;
/// The filter button: `h-5 w-5` (QC:167).
pub const FILTER_BUTTON_SIZE: f32 = 20.;
/// The grip: `w-2` (QC:259).
pub const GRIP_WIDTH: f32 = 8.;
/// `MIN_SEARCH_SPLIT_PANE_WIDTH`.
pub const MIN_PANE_WIDTH: f32 = 180.;
/// The suggestion list: `min-w-[180px]`, `top-offset 2`, `viewport-margin 8`.
const LIST_MIN_WIDTH: f32 = 180.;

/// `canShowWhereSearch` (`DG:704`): a reload handler exists, the context is not `results`, and the
/// database is not VictoriaMetrics.
pub fn can_show_where_search(has_reload_handler: bool, results_context: bool, db: Option<DatabaseType>) -> bool {
    has_reload_handler && !results_context && db != Some(DatabaseType::VictoriaMetrics)
}

/// `clampSearchSplitWidth` (`dataGridSearchSplit.ts`).
pub fn clamp_split_width(container: f32, desired: Option<f32>) -> f32 {
    let fallback = container * 0.5;
    if container <= MIN_PANE_WIDTH * 2. {
        return fallback;
    }
    desired.unwrap_or(fallback).max(MIN_PANE_WIDTH).min(container - MIN_PANE_WIDTH)
}

/// `getDataGridConditionSuggestionPosition`: `(left, top, width)` of the list under an input.
pub fn suggestion_position(
    input_left: f32,
    input_bottom: f32,
    input_width: f32,
    viewport_width: f32,
) -> (f32, f32, f32) {
    let margin = 8.;
    let limit = (viewport_width - margin * 2.).max(0.);
    let width = input_width.max(LIST_MIN_WIDTH).min(limit);
    let max_left = margin.max(viewport_width - margin - width);
    (input_left.max(margin).min(max_left), input_bottom + 2., width)
}

/// An open history list (`historyOpen` with its `suggestions`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryList {
    pub kind: ConditionKind,
    pub entries: Vec<String>,
    /// `highlightedIndex`, `-1` as `None`.
    pub selected: Option<usize>,
    /// Which text the list was filtered with decides the empty message.
    pub query_empty: bool,
}

/// The open column / keyword suggestions of one input (`useDataGridConditionEditor`
/// `suggestions` + `replacementRange` + `highlightedIndex`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuggestionList {
    pub kind: ConditionKind,
    pub items: Vec<Suggestion>,
    /// The token the accepted suggestion replaces (byte offsets).
    pub range: (usize, usize),
    /// `highlightedIndex`, `-1` as `None`.
    pub selected: Option<usize>,
}

/// `suggestionLimit` (`useDataGridConditionEditor.ts:282`).
const SUGGESTION_LIMIT: usize = 8;

/// Whether a key-down types text into the focused input (no Cmd / Ctrl). gpui hands the text to
/// the input only when the key-down propagates, so a handler that keeps keys away from the grid
/// must let these through.
pub(super) fn types_text(event: &gpui_kit::KeyDownEvent) -> bool {
    let mods = event.keystroke.modifiers;
    event.keystroke.key_char.is_some() && !mods.platform && !mods.control
}

fn condition_mode(kind: ConditionKind) -> ConditionMode {
    match kind {
        ConditionKind::Where => ConditionMode::Where,
        ConditionKind::OrderBy => ConditionMode::OrderBy,
    }
}

/// `dataGridConditionToken--<type>` colours (CE:936-958).
pub fn condition_token_color(kind: ConditionTokenType, dark: bool, plain: Rgba) -> Rgba {
    match (kind, dark) {
        (ConditionTokenType::Keyword, false) => gpui_kit::rgb(0x2563eb),
        (ConditionTokenType::Keyword, true) => gpui_kit::rgb(0x60a5fa),
        (ConditionTokenType::Field, false) => gpui_kit::rgb(0xe11d48),
        (ConditionTokenType::Field, true) => gpui_kit::rgb(0xfb7185),
        (ConditionTokenType::Value, false) => gpui_kit::rgb(0x0d9488),
        (ConditionTokenType::Value, true) => gpui_kit::rgb(0x2dd4bf),
        (ConditionTokenType::Plain, _) => plain,
    }
}

/// What the controls keep besides the inputs.
pub struct QueryControls {
    pub(super) where_input: Entity<InputState>,
    pub(super) order_input: Entity<InputState>,
    /// An `onExecuteSql` exists (the owner can rebuild the SQL).
    pub(super) enabled: bool,
    /// `canUseWhereSearch`: `!!props.tableMeta && canShowWhereSearch`.
    pub(super) usable: bool,
    /// `leadingBorder`: the row-status select shows before the controls (Task 6).
    pub(super) leading_border: bool,
    pub(super) scope: OwnedConditionScope,
    /// `whereWidth`: the WHERE pane's width once the grip was dragged.
    pub(super) where_width: Option<f32>,
    drag: Option<(f32, f32)>,
    container: Rc<Cell<Bounds<Pixels>>>,
    where_bounds: Rc<Cell<Bounds<Pixels>>>,
    order_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) history: Option<HistoryList>,
    pub(super) suggestions: Option<SuggestionList>,
    /// `suppressedSuggestionValue`: no suggestions until the input's text differs from this.
    suppressed: Option<(ConditionKind, String)>,
    /// `conditionInputRevision` / `appliedConditionInputRevision` (`DG:1790-1806`).
    revision: u64,
    applied: u64,
    /// Values to put into the inputs on the next frame (they need a window).
    pending_where: Option<String>,
    pending_order: Option<String>,
    /// The compact flag the placeholders were last set for.
    placeholders_compact: Option<bool>,
    _subscriptions: Vec<Subscription>,
}

impl QueryControls {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DataGrid>) -> Self {
        let where_input = cx.new(|cx| InputState::new(window, cx).placeholder("WHERE"));
        let order_input = cx.new(|cx| InputState::new(window, cx).placeholder("ORDER BY"));
        let subscriptions = vec![
            cx.subscribe(&where_input, |this, _, event: &InputEvent, cx| {
                this.condition_event(ConditionKind::Where, event, cx)
            }),
            cx.subscribe(&order_input, |this, _, event: &InputEvent, cx| {
                this.condition_event(ConditionKind::OrderBy, event, cx)
            }),
        ];
        let mut subscriptions = subscriptions;
        // `completeQuote` (`DataGridConditionEditor.vue:451-465`): `'` / `"` in the WHERE input wrap
        // the selection or skip a closing quote, before the input types the key.
        {
            let weak = cx.entity().downgrade();
            subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
                let keystroke = &event.keystroke;
                let m = keystroke.modifiers;
                if m.control || m.alt || m.platform || m.function {
                    return;
                }
                let quote = match keystroke.key_char.as_deref() {
                    Some("'") => '\'',
                    Some("\"") => '"',
                    _ => return,
                };
                let taken =
                    weak.update(cx, |grid, cx| grid.complete_condition_quote(quote, window, cx)).unwrap_or(false);
                if taken {
                    cx.stop_propagation();
                }
            }));
        }
        Self {
            where_input,
            order_input,
            enabled: false,
            usable: false,
            leading_border: false,
            scope: OwnedConditionScope::default(),
            where_width: None,
            drag: None,
            container: Rc::default(),
            where_bounds: Rc::default(),
            order_bounds: Rc::default(),
            history: None,
            suggestions: None,
            suppressed: None,
            revision: 0,
            applied: 0,
            pending_where: None,
            pending_order: None,
            placeholders_compact: None,
            _subscriptions: subscriptions,
        }
    }

    fn input(&self, kind: ConditionKind) -> &Entity<InputState> {
        match kind {
            ConditionKind::Where => &self.where_input,
            ConditionKind::OrderBy => &self.order_input,
        }
    }
}

/// The edit `completeDataGridConditionQuote` makes: the text to put over `selection` (none when the
/// caret only steps over a closing quote) and the selection after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuoteEdit {
    pub replace: Option<(std::ops::Range<usize>, String)>,
    pub selection: std::ops::Range<usize>,
}

pub(crate) fn quote_edit(value: &str, selection: std::ops::Range<usize>, quote: char) -> QuoteEdit {
    let (next, start, end) = complete_quote(value, selection.start, selection.end, quote);
    if next == value {
        return QuoteEdit { replace: None, selection: start..end };
    }
    // `complete_quote` wrapped `value[from..to]` (its floored selection) in the quotes.
    let pair = quote.len_utf8() * 2;
    let from = start - quote.len_utf8();
    // The selection after the edit is the wrapped text (`start..end`, empty for a fresh pair).
    let to = from + (end - start);
    QuoteEdit { replace: Some((from..to, next[from..to + pair].to_string())), selection: start..end }
}

impl DataGrid {
    /// `completeQuote` on the focused WHERE input; `false` lets the key type normally.
    fn complete_condition_quote(&mut self, quote: char, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let input = self.query_controls.where_input.clone();
        if !self.query_controls_visible() || !gpui_kit::Focusable::focus_handle(input.read(cx), cx).is_focused(window) {
            return false;
        }
        let (value, selection) = {
            let state = input.read(cx);
            (state.value().to_string(), state.selected_range())
        };
        let edit = quote_edit(&value, selection, quote);
        input.update(cx, |state, cx| {
            if let Some((range, text)) = edit.replace.clone() {
                state.set_selected_range(range, cx);
                state.replace(text, window, cx);
            }
            state.set_selected_range(edit.selection.clone(), cx);
        });
        // `editor.dismiss()`: the edit does not reopen the list.
        self.dismiss_condition_suggestions_until_change(ConditionKind::Where, cx);
        true
    }

    /// `canShowWhereSearch` for this grid.
    pub fn query_controls_visible(&self) -> bool {
        can_show_where_search(self.query_controls.enabled, self.context() == GridContext::Results, self.db_type())
    }

    /// Turns the controls on for a grid that can rebuild its SQL (`onExecuteSql` exists), with the
    /// history scope of `conditionHistoryScope` (`DG:1063-1068`) and `canUseWhereSearch` (the table
    /// metadata is there). The inputs keep their text.
    pub fn set_conditions(&mut self, usable: bool, scope: OwnedConditionScope, cx: &mut Context<Self>) {
        let controls = &mut self.query_controls;
        if controls.enabled && controls.usable == usable && controls.scope == scope {
            return;
        }
        controls.enabled = true;
        controls.usable = usable;
        controls.scope = scope;
        cx.notify();
    }

    /// `leadingBorder` (QC:161): the row-status select shows before the controls.
    pub fn set_conditions_leading_border(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.query_controls.leading_border != on {
            self.query_controls.leading_border = on;
            cx.notify();
        }
    }

    /// What the table loads with: the WHERE input combined with the applied structured filters
    /// (`currentWhereInput`, `DG:3155`), and the ORDER BY input.
    pub fn condition_inputs(&self, cx: &gpui_kit::App) -> (String, String) {
        let (typed, order_by) = self.raw_condition_inputs(cx);
        (self.combined_where(&typed), order_by)
    }

    /// The text of the WHERE and ORDER BY inputs, as typed.
    pub fn raw_condition_inputs(&self, cx: &gpui_kit::App) -> (String, String) {
        let value = |kind| {
            let controls = &self.query_controls;
            match kind {
                ConditionKind::Where => controls.pending_where.clone(),
                ConditionKind::OrderBy => controls.pending_order.clone(),
            }
            .unwrap_or_else(|| controls.input(kind).read(cx).value().to_string())
        };
        (value(ConditionKind::Where), value(ConditionKind::OrderBy))
    }

    /// Sets the inputs from outside (`whereInput` / `initialOrderByInput` props, the ORDER BY sync
    /// of a database sort, `UA:520-536`). The text lands on the next frame. The change counts as a
    /// pending edit, as Vue's `watch([whereFilterInput, orderByInput])` does.
    pub fn sync_condition_inputs(&mut self, where_input: Option<&str>, order_by: Option<&str>, cx: &mut Context<Self>) {
        let controls = &mut self.query_controls;
        if let Some(text) = where_input {
            controls.pending_where = Some(text.to_owned());
            controls.revision += 1;
        }
        if let Some(text) = order_by {
            controls.pending_order = Some(text.to_owned());
            controls.revision += 1;
        }
        cx.notify();
    }

    /// A reused tab starts with empty inputs, all applied (`resetReusedDataTabState`).
    pub fn reset_condition_inputs(&mut self, cx: &mut Context<Self>) {
        let controls = &mut self.query_controls;
        controls.pending_where = Some(String::new());
        controls.pending_order = Some(String::new());
        controls.history = None;
        controls.revision += 1;
        controls.applied = controls.revision;
        cx.notify();
    }

    /// `hasPendingConditionInputs`.
    pub fn has_pending_conditions(&self) -> bool {
        self.query_controls.revision != self.query_controls.applied
    }

    /// `markConditionInputsApplied`.
    pub fn mark_conditions_applied(&mut self) {
        self.query_controls.applied = self.query_controls.revision;
    }

    /// The input changed (`Change`) or Enter was pressed.
    fn condition_event(&mut self, kind: ConditionKind, event: &InputEvent, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                self.query_controls.revision += 1;
                // The list follows the text it was opened with only until the next key.
                if self.query_controls.history.as_ref().is_some_and(|list| list.kind == kind) {
                    self.query_controls.history = None;
                }
                // `watch(whereFilterInput)` keeps the remembered state current (`DG:1810`).
                if kind == ConditionKind::Where {
                    self.persist_filters(cx);
                }
                self.refresh_condition_suggestions(kind, cx);
                cx.notify();
            }
            // `handleKeydown`: Enter accepts the highlighted suggestion or history entry, else applies.
            InputEvent::PressEnter { shift: false, .. } => {
                let suggestion = self
                    .query_controls
                    .suggestions
                    .as_ref()
                    .filter(|list| list.kind == kind)
                    .and_then(|list| list.selected);
                if let Some(index) = suggestion {
                    self.in_window(cx, move |grid, window, cx| {
                        if !grid.accept_condition_suggestion(index, window, cx) {
                            grid.dismiss_condition_suggestions_until_change(kind, cx);
                            grid.apply_condition(kind, cx);
                        }
                    });
                    return;
                }
                // `dismissUntilValueChanges`.
                self.dismiss_condition_suggestions_until_change(kind, cx);
                let highlighted = self
                    .query_controls
                    .history
                    .as_ref()
                    .filter(|list| list.kind == kind)
                    .and_then(|list| list.selected);
                match highlighted {
                    Some(index) => self.accept_history(index, cx),
                    None => self.apply_condition(kind, cx),
                }
            }
            _ => {}
        }
    }

    /// `applyWhereFilter` / `applyOrderBySearch` (`DG:6079-6155`): remember the input, go to page
    /// one and let the owner rebuild the SQL. An applied ORDER BY drops the header sort (`clearSort()`).
    pub fn apply_condition(&mut self, kind: ConditionKind, cx: &mut Context<Self>) {
        if !self.query_controls.enabled {
            return;
        }
        // A pending text (the cross, a filter that edited the WHERE) is what the input shows on the
        // next frame, so it stays; `condition_inputs` already read it.
        let (where_input, order_by) = self.condition_inputs(cx);
        self.query_controls.history = None;
        let remembered = match kind {
            ConditionKind::Where => normalize_where_input(&where_input),
            ConditionKind::OrderBy => order_by.trim().to_owned(),
        };
        self.remember_condition(kind, &remembered, cx);
        if kind == ConditionKind::OrderBy {
            if let Some(col) = self.sort_state().column {
                let mode = self.sort_state().mode;
                self.apply_sort(col, None, mode, cx);
            }
        }
        self.mark_conditions_applied();
        if kind == ConditionKind::Where {
            self.persist_filters(cx);
        }
        cx.emit(DataGridEvent::ApplyConditions { where_input, order_by });
        cx.notify();
    }

    /// `rememberDataGridConditionHistory`.
    fn remember_condition(&mut self, kind: ConditionKind, value: &str, cx: &mut Context<Self>) {
        if normalize_condition_input(value).is_empty() {
            return;
        }
        let mut history = stored_history(cx);
        let scope = self.query_controls.scope.clone();
        history.remember(kind, &scope.as_scope(), value);
        store_history(&history, cx);
    }

    /// The cross (`clearCondition`): empties the input and applies. WHERE goes through
    /// `clearAllFilters` (the structured and in-grid filters go too).
    pub fn clear_condition(&mut self, kind: ConditionKind, cx: &mut Context<Self>) {
        if kind == ConditionKind::Where {
            self.query_controls.history = None;
            self.clear_all_filters(cx);
            return;
        }
        match kind {
            ConditionKind::Where => self.query_controls.pending_where = Some(String::new()),
            ConditionKind::OrderBy => self.query_controls.pending_order = Some(String::new()),
        }
        self.query_controls.history = None;
        self.query_controls.revision += 1;
        self.apply_condition(kind, cx);
    }

    // ---- history list ----

    /// `openHistory`: toggles the list; it shows the entries that contain the typed text.
    pub fn toggle_condition_history(&mut self, kind: ConditionKind, window: &mut Window, cx: &mut Context<Self>) {
        // One list at a time: the history replaces the suggestions (`historyOpen`).
        self.query_controls.suggestions = None;
        if self.query_controls.history.is_some() {
            self.query_controls.history = None;
        } else if self.query_controls.usable || kind == ConditionKind::OrderBy {
            let (where_input, order_by) = self.condition_inputs(cx);
            let query = if kind == ConditionKind::Where { where_input } else { order_by };
            let scope = self.query_controls.scope.clone();
            let entries = stored_history(cx).load(kind, &scope.as_scope(), &query);
            self.query_controls.history =
                Some(HistoryList { kind, entries, selected: None, query_empty: query.trim().is_empty() });
        }
        // `focus()`: the input keeps the caret.
        let handle: FocusHandle = gpui_kit::Focusable::focus_handle(self.query_controls.input(kind).read(cx), cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// The list on screen, if any.
    pub fn condition_history(&self) -> Option<&HistoryList> {
        self.query_controls.history.as_ref()
    }

    /// `dismiss`.
    pub fn dismiss_condition_history(&mut self, cx: &mut Context<Self>) {
        if self.query_controls.history.take().is_some() {
            cx.notify();
        }
    }

    /// `navigate`: clamped, the first Down lands on the first entry and the first Up on the last.
    pub fn navigate_condition_history(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(list) = self.query_controls.history.as_mut() else { return };
        if list.entries.is_empty() {
            return;
        }
        let last = list.entries.len() - 1;
        list.selected = Some(match list.selected {
            None if delta > 0 => 0,
            None => last,
            Some(index) => (index as i64 + delta as i64).clamp(0, last as i64) as usize,
        });
        cx.notify();
    }

    /// `accept` for a history entry: the entry replaces the text and the list closes.
    pub fn accept_history(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(list) = self.query_controls.history.take() else { return };
        let Some(entry) = list.entries.get(index).cloned() else { return };
        match list.kind {
            ConditionKind::Where => self.query_controls.pending_where = Some(entry),
            ConditionKind::OrderBy => self.query_controls.pending_order = Some(entry),
        }
        self.query_controls.revision += 1;
        cx.notify();
    }

    /// `deleteHistory`: the list keeps showing the entries that match the text.
    pub fn delete_history_entry(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(list) = self.query_controls.history.clone() else { return };
        let Some(entry) = list.entries.get(index) else { return };
        let scope = self.query_controls.scope.clone();
        let mut history = stored_history(cx);
        history.forget(list.kind, &scope.as_scope(), entry);
        store_history(&history, cx);
        let (where_input, order_by) = self.condition_inputs(cx);
        let query = if list.kind == ConditionKind::Where { where_input } else { order_by };
        let entries = history.load(list.kind, &scope.as_scope(), &query);
        let selected = list.selected.filter(|_| !entries.is_empty()).map(|at| at.min(entries.len() - 1));
        self.query_controls.history = Some(HistoryList { entries, selected, ..list });
        cx.notify();
    }

    // ---- column / keyword suggestions (P2.6 Ruling R5) ----

    /// `conditionColumns` (`DG:1061`): the filter columns with table metadata, else the result's,
    /// with the dialect's quoted insert text (`dataGridConditionColumnOptions`).
    pub fn condition_columns(&self) -> Vec<ConditionColumn> {
        let names: Vec<String> = match self.filters.setup.as_ref() {
            Some(setup) => setup.columns.iter().map(|column| column.name.clone()).collect(),
            None => self.data.result.columns.clone(),
        };
        let columns: Vec<ConditionColumn> =
            names.into_iter().map(|name| ConditionColumn { name, ..Default::default() }).collect();
        column_options(&columns, self.db_type().map(database_type_name))
    }

    /// `dataGridConditionIdentifierQuote` with the runtime quote of the filter setup.
    fn condition_identifier_quote(&self) -> Option<String> {
        let runtime = self.filters.setup.as_ref().and_then(|setup| setup.identifier_quote.as_deref());
        identifier_quote(self.db_type().map(database_type_name), runtime)
    }

    /// `scheduleSuggestions` after an edit of `kind`'s input (no provider: the default suggestions).
    fn refresh_condition_suggestions(&mut self, kind: ConditionKind, cx: &mut Context<Self>) {
        let state = self.query_controls.input(kind).clone();
        let (value, selection) = {
            let state = state.read(cx);
            (state.value().to_string(), state.selected_range())
        };
        if let Some((suppressed_kind, suppressed)) = &self.query_controls.suppressed {
            if *suppressed_kind == kind && *suppressed == value {
                return;
            }
            self.query_controls.suppressed = None;
        }
        // Only the list of the input being typed in (Vue: `suggestionsEnabled: editorFocused`).
        if self.query_controls.suggestions.as_ref().is_some_and(|list| list.kind != kind) {
            self.query_controls.suggestions = None;
        }
        let columns = self.condition_columns();
        let quote = self.condition_identifier_quote();
        let (items, range, selected) = suggest(
            condition_mode(kind),
            &value,
            (selection.start, selection.end),
            quote.as_deref(),
            &columns,
            SUGGESTION_LIMIT,
        );
        self.query_controls.suggestions = match range {
            Some(range) if !items.is_empty() => Some(SuggestionList { kind, items, range, selected }),
            _ => None,
        };
        cx.notify();
    }

    /// The suggestions on screen, if any.
    pub fn condition_suggestions(&self) -> Option<&SuggestionList> {
        self.query_controls.suggestions.as_ref()
    }

    /// `dismiss`.
    pub fn dismiss_condition_suggestions(&mut self, cx: &mut Context<Self>) {
        if self.query_controls.suggestions.take().is_some() {
            cx.notify();
        }
    }

    /// `dismissUntilValueChanges`.
    fn dismiss_condition_suggestions_until_change(&mut self, kind: ConditionKind, cx: &mut Context<Self>) {
        let value = self.query_controls.input(kind).read(cx).value().to_string();
        self.query_controls.suppressed = Some((kind, value));
        self.dismiss_condition_suggestions(cx);
    }

    /// `navigate`: the first Down lands on the first row, the first Up on the last, then clamped.
    pub fn navigate_condition_suggestions(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(list) = self.query_controls.suggestions.as_mut() else { return };
        if list.items.is_empty() {
            return;
        }
        let last = list.items.len() - 1;
        list.selected = Some(match list.selected {
            None if delta > 0 => 0,
            None => last,
            Some(index) => (index as i64 + delta as i64).clamp(0, last as i64) as usize,
        });
        cx.notify();
    }

    /// `accept(index)`: the suggestion replaces the token it was offered for and the caret lands
    /// after it. `false` when the token moved since (the list is stale).
    pub fn accept_condition_suggestion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(list) = self.query_controls.suggestions.clone() else { return false };
        let Some(suggestion) = list.items.get(index) else { return false };
        let state = self.query_controls.input(list.kind).clone();
        let (value, selection) = {
            let state = state.read(cx);
            (state.value().to_string(), state.selected_range())
        };
        let quote = self.condition_identifier_quote();
        let accepted = accept(
            condition_mode(list.kind),
            &value,
            (selection.start, selection.end),
            quote.as_deref(),
            list.range,
            suggestion,
        );
        let Some((next, caret)) = accepted else { return false };
        self.query_controls.suggestions = None;
        self.query_controls.suppressed = Some((list.kind, next.clone()));
        state.update(cx, |state, cx| {
            state.set_value(next, window, cx);
            state.set_selected_range(caret..caret, cx);
        });
        self.query_controls.revision += 1;
        if list.kind == ConditionKind::Where {
            self.persist_filters(cx);
        }
        cx.notify();
        true
    }

    // ---- the grip ----

    /// Widths and `x` are design px (R1): window values over the UI scale.
    fn start_resize(&mut self, x: f32, cx: &mut Context<Self>) {
        let s = rem_scale(cx);
        let x = x / s;
        let width = f32::from(self.query_controls.container.get().size.width) / s;
        if width <= 0. {
            return;
        }
        let start = clamp_split_width(width, self.query_controls.where_width);
        self.query_controls.where_width = Some(start);
        self.query_controls.drag = Some((x, start));
        cx.notify();
    }

    fn condition_resize_to(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some((start_x, start_width)) = self.query_controls.drag else { return };
        let s = rem_scale(cx);
        let x = x / s;
        let width = f32::from(self.query_controls.container.get().size.width) / s;
        if width <= 0. {
            return;
        }
        self.query_controls.where_width = Some(clamp_split_width(width, Some(start_width + x - start_x)));
        cx.notify();
    }

    fn end_resize(&mut self, cx: &mut Context<Self>) {
        if self.query_controls.drag.take().is_some() {
            cx.notify();
        }
    }

    /// `resetWidth`: back to half of the container.
    pub fn reset_condition_split(&mut self, cx: &mut Context<Self>) {
        let width = f32::from(self.query_controls.container.get().size.width) / rem_scale(cx);
        self.query_controls.where_width = (width > 0.).then(|| clamp_split_width(width, None));
        cx.notify();
    }

    // ---- render ----

    /// Puts the pending texts into the inputs and keeps the placeholders in step with the compact
    /// flag (the label shows instead of the placeholder unless compact).
    fn apply_pending_inputs(&mut self, compact: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (pending_where, pending_order) =
            (self.query_controls.pending_where.take(), self.query_controls.pending_order.take());
        let controls = &self.query_controls;
        let shown = controls.placeholders_compact;
        for (state, text, placeholder) in
            [(&controls.where_input, pending_where, "WHERE"), (&controls.order_input, pending_order, "ORDER BY")]
        {
            state.update(cx, |state, cx| {
                if let Some(text) = text {
                    state.set_value(text, window, cx);
                }
                if shown != Some(compact) {
                    state.set_placeholder(if compact { placeholder } else { "" }, window, cx);
                }
            });
        }
        self.query_controls.placeholders_compact = Some(compact);
    }

    /// `DataGridQueryControls` (QC:159-282) for the toolbar's middle. Returns the controls and the
    /// history list (a separate element: the middle clips its children).
    pub(super) fn render_query_controls(
        &mut self,
        compact: bool,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, Option<AnyElement>)> {
        if !self.query_controls_visible() {
            return None;
        }
        self.apply_pending_inputs(compact, window, cx);
        let usable = self.query_controls.usable;
        let where_style = self.query_controls.where_width;
        let leading_border = self.query_controls.leading_border;
        let dragging = self.query_controls.drag.is_some();

        let where_field = self.render_field(ConditionKind::Where, compact, !usable, theme, window, cx);
        let order_field = self.render_field(ConditionKind::OrderBy, compact, false, theme, window, cx);
        let filter = self.render_filter_button(!usable, theme, cx);

        let mut where_pane = h_flex()
            .id("grid-where-pane")
            .debug_selector(|| "grid-where-pane".into())
            .relative()
            .min_w_0()
            .items_center()
            .gap_1()
            .px_2()
            .py(ds(2.))
            .when(leading_border, |pane| pane.border_l_1().border_color(theme.border));
        where_pane = match where_style {
            // `flex: 0 0 <width>px`.
            Some(width) => where_pane.flex_none().w(ds(width)),
            None => where_pane.flex_1(),
        };
        let where_pane = where_pane.child(filter).child(where_field);

        let grip_color = theme.border;
        let grip = div()
            .id("grid-condition-grip")
            .debug_selector(|| "grid-condition-grip".into())
            .group("grid-condition-grip")
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .relative()
            .w(ds(GRIP_WIDTH))
            .h_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .border_l_1()
            .border_r_1()
            .border_color(with_opacity(theme.border, 0.8))
            .bg(with_opacity(theme.muted, 0.15))
            .hover(|style| style.bg(with_opacity(theme.primary, 0.1)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        this.reset_condition_split(cx);
                    } else {
                        this.start_resize(f32::from(event.position.x), cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .h(ds(20.))
                    .w(ds(1.))
                    .bg(grip_color)
                    .group_hover("grid-condition-grip", |style| style.bg(with_opacity(theme.primary, 0.6))),
            );

        let order_pane = h_flex()
            .id("grid-order-pane")
            .debug_selector(|| "grid-order-pane".into())
            .flex_1()
            .min_w_0()
            .items_center()
            .px_2()
            .py(ds(2.))
            .border_r_1()
            .border_color(theme.border)
            .child(order_field);

        let container = h_flex()
            .id("grid-query-controls")
            .debug_selector(|| "grid-query-controls".into())
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(bounds_probe(&self.query_controls.container))
            .child(where_pane)
            .child(grip)
            .child(order_pane)
            // The drag continues outside the grip (`window` mousemove / mouseup in QC).
            .when(dragging, |row| {
                row.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    this.condition_resize_to(f32::from(event.position.x), cx);
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_resize(cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_resize(cx)))
            });
        let list = match self.render_suggestion_list(theme, window, cx) {
            Some(list) => Some(list),
            None => self.render_history_list(theme, window, cx),
        };
        Some((container.into_any_element(), list))
    }

    /// The filter button (QC:162-176, 228-240): `h-5 w-5 -translate-x-1`, `Filter` 12 px, the count
    /// badge and the active fill. It opens the structured filter builder (`DataGridFilterBuilder`,
    /// `filter/builder_popover.rs`) and is disabled without table metadata (`canUseWhereSearch`).
    fn render_filter_button(&mut self, disabled: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let active = self.filter_button_active();
        let count = self.filter_button_count();
        let (foreground, accent, primary) = (theme.foreground, theme.accent, theme.primary);
        let icon_color = if active { primary } else { theme.muted_foreground };
        let bounds = self.filters.button_bounds.clone();
        let button = div()
            .id("grid-filter-button")
            .debug_selector(|| "grid-filter-button".into())
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(ds(FILTER_BUTTON_SIZE))
            .ml(ds(-4.))
            .rounded(ds(4.))
            .border_1()
            .map(|button| {
                if active {
                    button
                        .border_color(with_opacity(primary, 0.4))
                        .bg(with_opacity(primary, 0.1))
                        .text_color(primary)
                        .hover(move |style| style.bg(with_opacity(primary, 0.15)))
                } else {
                    button
                        .border_color(with_opacity(theme.border, 0.7))
                        .text_color(theme.muted_foreground)
                        .hover(move |style| style.bg(accent).text_color(foreground))
                }
            })
            .child(bounds_probe(&bounds))
            .child(icon(IconName::Funnel, 12., icon_color))
            .children((count > 0).then(|| {
                div()
                    .debug_selector(|| "grid-filter-badge".into())
                    .absolute()
                    .right(ds(-4.))
                    .top(ds(-4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(ds(14.))
                    .min_w(ds(14.))
                    .rounded_full()
                    .bg(primary)
                    .px(ds(4.))
                    .text_size(ds(9.))
                    .line_height(ds(9.))
                    .text_color(theme.primary_foreground)
                    .child(count.to_string())
            }));
        let button = if disabled {
            // `disabled:opacity-50`, no pointer.
            button.opacity(0.5)
        } else {
            button
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, window, cx| this.toggle_filter_builder(window, cx)))
        };
        with_tooltip(button, true, t(cx, "grid.filter")).into_any_element()
    }

    /// `DataGridConditionEditor` (CE:581-630): the label, the input, the chevron and the cross.
    fn render_field(
        &mut self,
        kind: ConditionKind,
        compact: bool,
        disabled: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (selector, label, light, dark) = match kind {
            ConditionKind::Where => ("grid-where", "WHERE", gpui_kit::rgb(0x2563eb), gpui_kit::rgb(0x60a5fa)),
            ConditionKind::OrderBy => ("grid-order-by", "ORDER BY", gpui_kit::rgb(0xea580c), gpui_kit::rgb(0xfb923c)),
        };
        let label_color: Rgba = if theme.dark { dark } else { light };
        let state = self.query_controls.input(kind).clone();
        let has_value =
            !state.read(cx).value().trim().is_empty() || self.pending_text(kind).is_some_and(|t| !t.trim().is_empty());
        let bounds = match kind {
            ConditionKind::Where => self.query_controls.where_bounds.clone(),
            ConditionKind::OrderBy => self.query_controls.order_bounds.clone(),
        };
        let muted = theme.muted_foreground;
        let foreground = theme.foreground;
        let highlight = condition_highlight_layer(&state, theme, window, cx);
        let chevron = div()
            .id(SharedString::from(format!("{selector}-history")))
            .debug_selector(move || format!("{selector}-history"))
            .flex_shrink_0()
            .flex()
            .items_center()
            .text_color(muted)
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(move |style| style.text_color(foreground))
                    // `@mousedown.prevent`: the input keeps its focus.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle_condition_history(kind, window, cx)))
            })
            .when(disabled, |button| button.opacity(0.5))
            .child(icon(IconName::ChevronDown, 12., muted));
        let clear = has_value.then(|| {
            div()
                .id(SharedString::from(format!("{selector}-clear")))
                .debug_selector(move || format!("{selector}-clear"))
                .flex_shrink_0()
                .flex()
                .items_center()
                .text_color(muted)
                .when(!disabled, |button| {
                    button
                        .cursor_pointer()
                        .hover(move |style| style.text_color(foreground))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| this.clear_condition(kind, cx)))
                })
                .when(disabled, |button| button.opacity(0.5))
                .child(icon(IconName::X, 12., muted))
        });
        let label_el = (!compact).then(|| {
            div()
                .flex()
                .flex_shrink_0()
                .max_w(ds(80.))
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family("Menlo")
                .text_size(ds(14.))
                .line_height(ds(24.))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(label_color)
                .child(label)
        });
        let field = h_flex()
            .id(SharedString::from(format!("{selector}-field")))
            .relative()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.condition_key(kind, event, window, cx);
            }))
            .child(label_el.map(IntoElement::into_any_element).unwrap_or_else(|| div().into_any_element()))
            .child(
                div()
                    .id(SharedString::from(format!("{selector}-input")))
                    .debug_selector(move || selector.into())
                    // The grid root's capture-phase mouse-down prevents the default (focus-on-click);
                    // occluding keeps the press from reaching it, as the search bar does.
                    .occlude()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(ds(INPUT_HEIGHT))
                    .overflow_hidden()
                    .font_family("Menlo")
                    .text_size(ds(14.))
                    .child(bounds_probe(&bounds))
                    .child(
                        Input::new(&state)
                            .appearance(false)
                            .bordered(false)
                            .disabled(disabled)
                            .h(ds(INPUT_HEIGHT))
                            // The text is drawn by the highlight layer (CE:588, `--transparent-text`).
                            .when(highlight.is_some(), |input| input.text_color(gpui_kit::transparent_black())),
                    )
                    .children(highlight),
            )
            .child(chevron)
            .children(clear);
        // Up and Down belong to the list while it shows (the input binds them as caret keys).
        capture_list_keys(field, cx, move |this: &mut DataGrid, key: ListKey, _, cx| {
            if this.query_controls.suggestions.as_ref().is_some_and(|list| list.kind == kind) {
                match key {
                    ListKey::Up => this.navigate_condition_suggestions(-1, cx),
                    ListKey::Down => this.navigate_condition_suggestions(1, cx),
                    _ => return false,
                }
                return true;
            }
            if this.query_controls.history.as_ref().is_none_or(|list| list.kind != kind) {
                return false;
            }
            match key {
                ListKey::Up => this.navigate_condition_history(-1, cx),
                ListKey::Down => this.navigate_condition_history(1, cx),
                _ => return false,
            }
            true
        })
        .into_any_element()
    }

    fn pending_text(&self, kind: ConditionKind) -> Option<&String> {
        match kind {
            ConditionKind::Where => self.query_controls.pending_where.as_ref(),
            ConditionKind::OrderBy => self.query_controls.pending_order.as_ref(),
        }
    }

    /// The keys the input does not take itself (`handleKeydown`): Escape closes the list, Tab
    /// accepts the first (or highlighted) entry.
    fn condition_key(
        &mut self,
        kind: ConditionKind,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let suggesting =
            self.query_controls.suggestions.as_ref().filter(|list| list.kind == kind).map(|list| list.selected);
        if let Some(selected) = suggesting {
            match event.keystroke.key.as_str() {
                "escape" => {
                    self.dismiss_condition_suggestions(cx);
                    cx.stop_propagation();
                    return;
                }
                // `accept()`: the highlighted row, else the first.
                "tab" if self.accept_condition_suggestion(selected.unwrap_or(0), window, cx) => {
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        let open = self.query_controls.history.as_ref().is_some_and(|list| list.kind == kind);
        match event.keystroke.key.as_str() {
            "escape" if open => self.dismiss_condition_history(cx),
            "tab" if open => {
                let index = self.query_controls.history.as_ref().and_then(|list| list.selected).unwrap_or(0);
                if self.query_controls.history.as_ref().is_some_and(|list| index < list.entries.len()) {
                    self.accept_history(index, cx);
                    cx.stop_propagation();
                    return;
                }
            }
            _ => {}
        }
        // The grid's own keys (arrows, Mod+C, Mod+F...) must not run while an input has the focus.
        // Typed text is let through: gpui inserts it into the input only when the key-down
        // propagates.
        if !types_text(event) {
            cx.stop_propagation();
        }
    }

    /// The history list (CE:676-700): `fixed z-[90] min-w-[180px] rounded-md border bg-popover
    /// shadow-md`, rows `px-3 py-1.5 text-xs`.
    fn render_history_list(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.query_controls.history.clone()?;
        let anchor = match list.kind {
            ConditionKind::Where => self.query_controls.where_bounds.get(),
            ConditionKind::OrderBy => self.query_controls.order_bounds.get(),
        };
        // Design px (R1): window values over the UI scale, drawn back through the rem.
        let s = rem_scale(cx);
        let viewport = f32::from(window.viewport_size().width) / s;
        let (left, top, width) = suggestion_position(
            f32::from(anchor.origin.x) / s,
            f32::from(anchor.origin.y + anchor.size.height) / s,
            f32::from(anchor.size.width) / s,
            viewport,
        );
        let selected = list.selected;
        let (hover, accent, accent_foreground) = (ghost_hover(theme), theme.accent, theme.accent_foreground);
        let muted = theme.muted_foreground;
        let rows = list.entries.iter().enumerate().map(|(index, entry)| {
            let entry_text = entry.clone();
            h_flex()
                .id(("grid-condition-history-row", index))
                .debug_selector(move || format!("grid-condition-history-{index}"))
                .w_full()
                .items_center()
                .px_3()
                .py(ds(6.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .cursor_pointer()
                .when(selected == Some(index), |row| row.bg(accent).text_color(accent_foreground))
                .when(selected != Some(index), |row| row.hover(move |style| style.bg(hover)))
                // `@mousedown.prevent="acceptSuggestion"`: accepts on press so the input keeps its focus.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.accept_history(index, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family("Menlo")
                        .text_size(ds(14.))
                        .child(SharedString::from(entry_text)),
                )
                .child(
                    div()
                        .id(("grid-condition-history-delete", index))
                        .debug_selector(move || format!("grid-condition-history-delete-{index}"))
                        .ml_2()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .text_color(muted)
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.delete_history_entry(index, cx);
                                cx.stop_propagation();
                            }),
                        )
                        .child(icon(IconName::X, 12., muted)),
                )
        });
        let empty = list.entries.is_empty().then(|| {
            let key = if list.query_empty { "grid.conditionHistoryEmpty" } else { "grid.conditionHistoryNoMatches" };
            div()
                .debug_selector(|| "grid-condition-history-empty".into())
                .px_3()
                .py_2()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(muted)
                .child(t(cx, key))
        });
        let control_bounds = [self.query_controls.where_bounds.clone(), self.query_controls.order_bounds.clone()];
        Some(
            deferred(
                anchored().position(point(ds_px(left, window), ds_px(top, window))).anchor(Anchor::TopLeft).child(
                    popover_surface(theme)
                        .id("grid-where-history")
                        .debug_selector(|| "grid-where-history".into())
                        .w(ds(width))
                        .overflow_hidden()
                        .shadow(shadow_md(cx))
                        .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            // `onDocumentPointerDown`: a press inside the controls is theirs.
                            if !control_bounds.iter().any(|bounds| bounds.get().contains(&event.position)) {
                                this.dismiss_condition_history(cx);
                            }
                        }))
                        .child(v_flex().children(rows).children(empty)),
                ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    /// The suggestion list (CE:677-699): the same surface as the history list; a row shows the
    /// column (`max-w-[75%]` with a comment, else `flex-1`) and its comment right-aligned.
    fn render_suggestion_list(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let list = self.query_controls.suggestions.clone()?;
        let anchor = match list.kind {
            ConditionKind::Where => self.query_controls.where_bounds.get(),
            ConditionKind::OrderBy => self.query_controls.order_bounds.get(),
        };
        let s = rem_scale(cx);
        let viewport = f32::from(window.viewport_size().width) / s;
        let (left, top, width) = suggestion_position(
            f32::from(anchor.origin.x) / s,
            f32::from(anchor.origin.y + anchor.size.height) / s,
            f32::from(anchor.size.width) / s,
            viewport,
        );
        let (hover, accent, accent_foreground, muted) =
            (ghost_hover(theme), theme.accent, theme.accent_foreground, theme.muted_foreground);
        let rows = list.items.iter().enumerate().map(|(index, suggestion)| {
            let has_comment = suggestion.comment.is_some();
            h_flex()
                .id(("grid-condition-suggestion-row", index))
                .debug_selector(move || format!("grid-condition-suggestion-{index}"))
                .w_full()
                .items_center()
                .px_3()
                .py(ds(6.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .cursor_pointer()
                .when(list.selected == Some(index), |row| row.bg(accent).text_color(accent_foreground))
                .when(list.selected != Some(index), |row| row.hover(move |style| style.bg(hover)))
                // `@mousedown.prevent`: accepts on press, the input keeps its focus.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.accept_condition_suggestion(index, window, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family("Menlo")
                        .text_size(ds(14.))
                        .map(|field| {
                            if has_comment {
                                field.flex_shrink_0().max_w(gpui_kit::relative(0.75))
                            } else {
                                field.flex_1()
                            }
                        })
                        .child(SharedString::from(suggestion.value.clone())),
                )
                .children(suggestion.comment.clone().map(|comment| {
                    div()
                        .ml_3()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_right()
                        .text_color(muted)
                        .child(SharedString::from(comment))
                }))
        });
        let control_bounds = [self.query_controls.where_bounds.clone(), self.query_controls.order_bounds.clone()];
        Some(
            deferred(
                anchored().position(point(ds_px(left, window), ds_px(top, window))).anchor(Anchor::TopLeft).child(
                    popover_surface(theme)
                        .id("grid-condition-suggestions")
                        .debug_selector(|| "grid-condition-suggestions".into())
                        .w(ds(width))
                        .overflow_hidden()
                        .shadow(shadow_md(cx))
                        .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            if !control_bounds.iter().any(|bounds| bounds.get().contains(&event.position)) {
                                this.dismiss_condition_suggestions(cx);
                            }
                        }))
                        .child(v_flex().children(rows)),
                ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

/// The syntax highlight layer of a condition input (CE:588-590, `tokenizeDataGridCondition`): the
/// input's own text is transparent and this paints the coloured runs over it, at the input's
/// first-character position (so it follows the horizontal scroll). `None` for an empty input
/// (the placeholder shows).
fn condition_highlight_layer(
    state: &Entity<InputState>,
    theme: &DbxTheme,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let value = state.read(cx).value().to_string();
    if value.is_empty() || value.contains('\n') {
        return None;
    }
    let tokens = highlight_tokens(&value);
    let font_size = ds_px(14., window);
    let (dark, plain) = (theme.dark, theme.foreground);
    let state = state.clone();
    Some(
        canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                let font = gpui_kit::font("Menlo");
                let runs: Vec<TextRun> = tokens
                    .iter()
                    .map(|(kind, text)| TextRun {
                        len: text.len(),
                        // `.data-grid-condition-token--keyword { font-weight: 600 }`.
                        font: if *kind == ConditionTokenType::Keyword {
                            gpui_kit::Font { weight: FontWeight::SEMIBOLD, ..font.clone() }
                        } else {
                            font.clone()
                        },
                        color: condition_token_color(*kind, dark, plain).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    })
                    .collect();
                let origin = state.update(cx, |input, cx| {
                    let bounds = input.text_bounds()?;
                    input.bounds_for_range(0..0, bounds, window, cx)
                });
                let Some(origin) = origin else { return };
                let line = window.text_system().shape_line(value.clone().into(), font_size, &runs, None);
                let _ = line.paint(origin.origin, origin.size.height, TextAlign::Left, None, window, cx);
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_clamps_like_vue() {
        // Narrow containers split in half; otherwise each pane keeps 180 px.
        assert_eq!(clamp_split_width(300., Some(10.)), 150.);
        assert_eq!(clamp_split_width(800., None), 400.);
        assert_eq!(clamp_split_width(800., Some(100.)), 180.);
        assert_eq!(clamp_split_width(800., Some(790.)), 620.);
        assert_eq!(clamp_split_width(800., Some(500.)), 500.);
    }

    #[test]
    fn list_sits_two_px_under_the_input_and_stays_in_the_window() {
        assert_eq!(suggestion_position(100., 50., 300., 1000.), (100., 52., 300.));
        assert_eq!(suggestion_position(100., 50., 120., 1000.), (100., 52., 180.), "min-w-[180px]");
        assert_eq!(suggestion_position(950., 50., 300., 1000.), (692., 52., 300.), "kept 8 px from the edge");
        assert_eq!(suggestion_position(-20., 50., 300., 1000.).0, 8.);
    }

    #[test]
    fn where_search_needs_a_handler_a_table_context_and_not_victoriametrics() {
        assert!(can_show_where_search(true, false, Some(DatabaseType::Mysql)));
        assert!(!can_show_where_search(false, false, Some(DatabaseType::Mysql)));
        assert!(!can_show_where_search(true, true, Some(DatabaseType::Mysql)), "results");
        assert!(!can_show_where_search(true, false, Some(DatabaseType::VictoriaMetrics)));
        assert!(can_show_where_search(true, false, None));
    }

    /// `completeDataGridConditionQuote`: an empty caret gets a pair, a selection is wrapped, and a
    /// caret before the same quote steps over it.
    #[test]
    fn condition_quote_edit_follows_vue() {
        assert_eq!(
            quote_edit("name = ", 7..7, '\''),
            QuoteEdit { replace: Some((7..7, "''".into())), selection: 8..8 }
        );
        assert_eq!(
            quote_edit("name = bob", 7..10, '\''),
            QuoteEdit { replace: Some((7..10, "'bob'".into())), selection: 8..11 }
        );
        assert_eq!(quote_edit("name = ''", 8..8, '\''), QuoteEdit { replace: None, selection: 9..9 });
        assert_eq!(
            quote_edit("a = é", 4..6, '"'),
            QuoteEdit { replace: Some((4..6, "\"é\"".into())), selection: 5..7 }
        );
    }

    #[test]
    fn metrics_follow_vue() {
        assert_eq!((INPUT_HEIGHT, FILTER_BUTTON_SIZE, GRIP_WIDTH), (24., 20., 8.));
    }
}
