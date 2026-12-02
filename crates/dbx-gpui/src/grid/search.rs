//! The grid search bar (`Mod+F`): `DataGridSearchBar.vue` and `useDataGridSearch.ts` ("SB" and
//! "US" below), with the filter / highlight modes of `DataGrid.vue` ("DG").
//!
//! The matching runs over the display text of a cell (`cell_text_for_ref`, the rule the canvas
//! paints with), lower-cased, against the trimmed lower-cased query (`US:watch(searchText)`), 150 ms
//! after the last key. A match is one `u64` key, `(display_row + 1) * 65536 + column`; row 0 holds the
//! column-name matches (`dataGridSearchMatchKey`). The keys come out sorted, so the paint looks a
//! cell up by binary search and the current match is an index.
//!
//! Filter mode (`DG:4310-4322`) keeps the rows with a match as an index list composed with the sort
//! permutation (`GridData::row_order`); no row is copied. Vue has no cap on the match count, so
//! neither has this (the brief's 1000-match cap is the editor panel's `regexMaxMatchCount`).

use crate::workspace::metrics::ds;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    div, prelude::*, AnyElement, Context, Entity, KeyDownEvent, MouseButton, SharedString, Subscription, Task, Window,
};

use super::cell_text::{cell_text_for_column, cell_text_for_ref, CELL_MAX_CHARS};
use super::compact::{CellRef, CompactResult};
use super::data_grid::DataGrid;
use super::edit::pending::{PendingChanges, RowRef, RowStatusFilter};
use super::settings::SearchMode;
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::icon;
use crate::sidebar::actions::{matches_shortcut, KeyInput};
use crate::theme::DbxTheme;
use crate::widgets::searchable_select::{capture_list_keys, shadow_md};
use crate::workspace::with_tooltip;

/// `debounceMs ?? 150` (`US:watch(searchText)`).
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
/// `SEARCH_MATCH_KEY_BASE` (`US:12`).
pub const MATCH_KEY_BASE: u64 = 65_536;
/// Up to this many cells the matching runs in the same frame; beyond, on the background executor.
const SYNC_CELLS: usize = 200_000;
/// `.slice(0, 8)` of the suggestions (`US:watch(searchText)`).
const MAX_SUGGESTIONS: usize = 8;

/// The search input: `w-48 h-5` (`SB:55`).
pub const INPUT_WIDTH: f32 = 192.;
pub const INPUT_HEIGHT: f32 = 20.;

/// `dataGridSearchMatchKey(displayRow, col)`; `None` is a column-name match (`displayRow = -1`).
pub fn match_key(display_row: Option<usize>, col: usize) -> u64 {
    display_row.map_or(0, |row| row as u64 + 1) * MATCH_KEY_BASE + col as u64
}

/// `dataGridSearchMatchFromKey`: `(display row, column)`, no row for a column-name match.
pub fn match_from_key(key: u64) -> (Option<usize>, usize) {
    let row = key / MATCH_KEY_BASE;
    ((row > 0).then(|| row as usize - 1), (key % MATCH_KEY_BASE) as usize)
}

/// The query as Vue matches with it: `value.trim().toLowerCase()`.
pub fn normalize_query(text: &str) -> String {
    text.trim().to_lowercase()
}

/// `SEARCH_TOKEN_SEPARATOR`: `[\s,()><=!&|]`.
fn is_separator(ch: char) -> bool {
    ch.is_whitespace() || ",()><=!&|".contains(ch)
}

/// The last token of the typed text (`SEARCH_TOKEN_SUFFIX`): the run after the last separator.
pub fn last_token(text: &str) -> &str {
    let start = text.char_indices().rev().find(|(_, ch)| is_separator(*ch)).map_or(0, |(ix, ch)| ix + ch.len_utf8());
    &text[start..]
}

/// The column-name suggestions for `text` (`US:watch(searchText)`): columns starting with the last
/// token, not equal to it, the first eight.
pub fn suggestions_for(text: &str, columns: &[String]) -> Vec<String> {
    let token = last_token(text.trim()).to_lowercase();
    if token.is_empty() {
        return Vec::new();
    }
    columns
        .iter()
        .filter(|column| {
            let lower = column.to_lowercase();
            lower.starts_with(&token) && lower != token
        })
        .take(MAX_SUGGESTIONS)
        .cloned()
        .collect()
}

/// `acceptSuggestion` (`useDataGridSearch.ts:133-141`): the last token of `text` becomes
/// `suggestion`. Text ending in a separator has no token, so it stays as it is (`if (token)`).
pub fn accept_suggestion(text: &str, suggestion: &str) -> String {
    let token = last_token(text);
    if token.is_empty() {
        return text.to_owned();
    }
    format!("{}{}", &text[..text.len() - token.len()], suggestion)
}

/// What the matching found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SearchOutcome {
    /// Sorted match keys.
    pub keys: Vec<u64>,
    /// Filter mode with a query: the result rows that stay, in display order.
    pub filtered: Option<Vec<u32>>,
}

/// `matchState` + the filter of `sortedRows`, in one pass over the rows in display order
/// (`sort` is the local sort permutation). `query` is already normalized; an empty one finds
/// nothing and filters nothing.
pub fn compute(result: &CompactResult, sort: Option<&[u32]>, query: &str, mode: SearchMode) -> SearchOutcome {
    compute_capped(result, sort, query, mode, CELL_MAX_CHARS)
}

/// [`compute`] over the display text capped at `max_chars` (`cell_max_chars`: 8,000 on SQL
/// Server, `DG:6205, 6220`; the search text is the display text, `DG:1019, 6168`).
pub fn compute_capped(
    result: &CompactResult,
    sort: Option<&[u32]>,
    query: &str,
    mode: SearchMode,
    max_chars: usize,
) -> SearchOutcome {
    if query.is_empty() {
        return SearchOutcome::default();
    }
    let columns = result.columns.len();
    let mut keys: Vec<u64> = result
        .columns
        .iter()
        .enumerate()
        .filter(|(_, name)| name.to_lowercase().contains(query))
        .map(|(col, _)| match_key(None, col))
        .collect();
    let mut kept = (mode == SearchMode::Filter).then(Vec::new);
    let mut shown = 0;
    let mut hits: Vec<usize> = Vec::new();
    for display in 0..result.rows.len() {
        let row = sort.map_or(display, |sort| sort[display] as usize);
        hits.clear();
        // One walk over the row's cells (`CompactRows::cell` would rescan from the row start).
        for (col, cell) in result.rows.row(row).take(columns).enumerate() {
            // `cell !== null && lowerText.includes(q)`; a NULL's search text is "" (`DG:1019, 4319`).
            if matches!(cell, CellRef::Null) {
                continue;
            }
            let column_type = result.column_types.get(col).map(String::as_str);
            if cell_text_for_ref(cell, column_type, max_chars).to_lowercase().contains(query) {
                hits.push(col);
            }
        }
        if let Some(kept) = kept.as_mut() {
            if hits.is_empty() {
                continue;
            }
            kept.push(row as u32);
        }
        keys.extend(hits.iter().map(|col| match_key(Some(shown), *col)));
        shown += 1;
    }
    SearchOutcome { keys, filtered: kept }
}

/// [`compute_capped`] over the rows as the grid shows them (P2.6): the pending new rows and the
/// row-status filter merged in (`displayRowRefs`, `DG:4336-4385`), the cells a pending edit changed
/// read as edited (`getCellSearchText` over `row.data`, `DG:1019`). The filter mode still keeps the loaded
/// rows by their loaded cells (`DG:4314-4321` reads `props.result.rows`); pending rows always stay.
/// The match keys are display rows of the merged view.
pub fn compute_overlay(
    result: &CompactResult,
    sort: Option<&[u32]>,
    pending: &PendingChanges,
    status: RowStatusFilter,
    query: &str,
    mode: SearchMode,
    max_chars: usize,
) -> SearchOutcome {
    if query.is_empty() {
        return SearchOutcome::default();
    }
    let columns = result.columns.len();
    let mut keys: Vec<u64> = result
        .columns
        .iter()
        .enumerate()
        .filter(|(_, name)| name.to_lowercase().contains(query))
        .map(|(col, _)| match_key(None, col))
        .collect();
    let kept: Option<Vec<u32>> =
        (mode == SearchMode::Filter).then(|| compute_capped(result, sort, query, mode, max_chars).filtered).flatten();
    let total = result.rows.len();
    let source_order = || -> Box<dyn Iterator<Item = u32> + '_> {
        match (&kept, sort) {
            (Some(kept), _) => Box::new(kept.iter().copied()),
            (None, Some(sort)) => Box::new(sort.iter().copied()),
            (None, None) => Box::new(0..u32::try_from(total).unwrap_or(u32::MAX)),
        }
    };
    let sequence: Vec<RowRef> =
        pending.display_rows(&source_order, status).unwrap_or_else(|| source_order().map(RowRef::Source).collect());
    let mut decoded: Vec<CellRef<'_>> = Vec::new();
    for (shown, row) in sequence.iter().enumerate() {
        decoded.clear();
        if let RowRef::Source(index) = row {
            decoded.extend(result.rows.row(*index as usize).take(columns));
        }
        for col in 0..columns {
            let column_type = result.column_types.get(col).map(String::as_str);
            let hit = match pending.value(*row, col) {
                Some(serde_json::Value::Null) => false,
                Some(value) => cell_text_for_column(value, column_type, max_chars).to_lowercase().contains(query),
                None => match decoded.get(col).copied() {
                    None | Some(CellRef::Null) => false,
                    Some(cell) => cell_text_for_ref(cell, column_type, max_chars).to_lowercase().contains(query),
                },
            };
            if hit {
                keys.push(match_key(Some(shown), col));
            }
        }
    }
    SearchOutcome { keys, filtered: kept }
}

/// The matches the paint reads (shared with the selection overlay).
#[derive(Debug, Default)]
pub struct SearchMarks {
    keys: Vec<u64>,
    /// `currentMatchIndex`.
    current: Option<usize>,
}

impl SearchMarks {
    pub fn count(&self) -> usize {
        self.keys.len()
    }

    pub fn current(&self) -> Option<usize> {
        self.current.filter(|index| *index < self.keys.len())
    }

    pub fn current_key(&self) -> Option<u64> {
        self.current().map(|index| self.keys[index])
    }

    /// `searchMatchSet.has(dataGridSearchMatchKey(displayRow, col))` (`DG:4551-4554`).
    pub fn contains(&self, display_row: usize, col: usize) -> bool {
        self.keys.binary_search(&match_key(Some(display_row), col)).is_ok()
    }

    /// `cellIsCurrentMatch` (`DG:4556-4562`).
    pub fn is_current(&self, display_row: usize, col: usize) -> bool {
        self.current_key() == Some(match_key(Some(display_row), col))
    }
}

/// The next current index for `navigateMatch(delta)` (`US:navigateMatch`): a stale index recovers in
/// the requested direction, and the walk wraps.
pub fn navigate_index(current: Option<usize>, count: usize, delta: i32) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let from = match current.filter(|index| *index < count) {
        Some(index) => index as i64,
        None if delta < 0 => 0,
        None => -1,
    };
    Some((from + delta as i64).rem_euclid(count as i64) as usize)
}

/// The search state of one grid.
pub struct SearchState {
    /// `overlayVisible`.
    pub(super) open: bool,
    pub(super) input: Entity<InputState>,
    /// `deferredSearchText`: the normalized query the matches belong to.
    pub(super) deferred: String,
    pub(super) marks: Rc<RefCell<SearchMarks>>,
    pub(super) suggestions: Vec<String>,
    pub(super) suggestion_index: Option<usize>,
    /// The mode the current matches were computed for.
    mode: Option<SearchMode>,
    debounce: Option<Task<()>>,
    /// The background search; `Some` from `run_search` until it is replaced (the refresh restore
    /// waits for it, `refresh_state.rs`).
    pub(super) job: Option<Task<()>>,
    generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl SearchState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DataGrid>) -> Self {
        let placeholder = t(cx, "grid.search");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscriptions = vec![cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.search_text_changed(cx),
            // `Enter` -> `navigateMatch(e.shiftKey ? -1 : 1)` (`DG:onSearchKeydown`).
            InputEvent::PressEnter { shift, .. } => {
                this.navigate_match(if *shift { -1 } else { 1 }, cx);
            }
            _ => {}
        })];
        Self {
            open: false,
            input,
            deferred: String::new(),
            marks: Rc::default(),
            suggestions: Vec::new(),
            suggestion_index: None,
            mode: None,
            debounce: None,
            job: None,
            generation: 0,
            _subscriptions: subscriptions,
        }
    }
}

impl DataGrid {
    /// `overlayVisible`.
    pub fn search_open(&self) -> bool {
        self.search.open
    }

    /// The text in the search box.
    pub fn search_text(&self, cx: &gpui_kit::App) -> String {
        self.search.input.read(cx).value().to_string()
    }

    /// `deferredSearchText`.
    pub fn search_query(&self) -> &str {
        &self.search.deferred
    }

    /// `searchMatchCount`.
    pub fn search_match_count(&self) -> usize {
        self.search.marks.borrow().count()
    }

    /// `currentMatchIndex`.
    pub fn search_current_index(&self) -> Option<usize> {
        self.search.marks.borrow().current()
    }

    /// The column-name suggestions on show.
    pub fn search_suggestions(&self) -> &[String] {
        &self.search.suggestions
    }

    /// `focusSearch` (`DG:1710-1716`): shows the bar and focuses the input with its text selected.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = true;
        let input = self.search.input.clone();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    /// `closeSearch` -> `close()` (`US:close`): hides the bar and forgets the query.
    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = false;
        self.search.debounce = None;
        self.search.suggestions.clear();
        self.search.suggestion_index = None;
        let input = self.search.input.clone();
        input.update(cx, |input, cx| input.set_value("", window, cx));
        self.run_search(String::new(), cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Puts `text` in the box as typing would.
    pub fn set_search_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = true;
        let input = self.search.input.clone();
        input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        self.search_text_changed(cx);
    }

    /// `isFocusSearchShortcut` (`DG:8810`), not stealing the Go to column chord; `isCancelSearchShortcut`
    /// closes an open bar.
    pub(super) fn search_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let input = KeyInput::from_keystroke(&event.keystroke);
        // `isFocusSearchShortcut(event)` is called without the settings (`DG:8809`): always Mod+F.
        let (focus, goto) = ("Mod+F".to_owned(), shortcut(cx, "goToColumn", ""));
        let mac = is_mac(cx);
        if matches_shortcut(&input, &focus, mac) && !matches_shortcut(&input, &goto, mac) {
            self.open_search(window, cx);
            return true;
        }
        false
    }

    /// The typed text changed (`watch(searchText)`): refreshes the suggestions, then the matches
    /// after the debounce; an empty query clears at once.
    pub(super) fn search_text_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.search_text(cx);
        let query = normalize_query(&text);
        self.search.suggestions = suggestions_for(&text, &self.data.result.columns);
        self.search.suggestion_index = (!self.search.suggestions.is_empty()).then_some(0);
        self.search.debounce = None;
        if query.is_empty() {
            self.run_search(String::new(), cx);
        } else {
            self.search.debounce = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SEARCH_DEBOUNCE).await;
                let _ = this.update(cx, |this, cx| this.run_search(query, cx));
            }));
        }
        cx.notify();
    }

    /// The matches for the current text again (new rows, a new sort).
    pub(super) fn rerun_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search.deferred.clone();
        self.run_search(query, cx);
    }

    /// The `dataGridSearchMode` setting changed.
    pub(super) fn search_settings_changed(&mut self, cx: &mut Context<Self>) {
        if !self.search.deferred.is_empty() && self.search.mode != Some(self.data.settings.search_mode) {
            self.rerun_search(cx);
        }
    }

    /// Makes `query` the deferred query and finds its matches over the current sort.
    pub(super) fn run_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.search.deferred = query.clone();
        self.search.generation += 1;
        let generation = self.search.generation;
        let (result, sort, mode) = (self.data.result.clone(), self.base_order.clone(), self.data.settings.search_mode);
        self.search.mode = Some(mode);
        let max_chars = self.data.max_chars;
        self.search.job = None;
        // The pending edits and rows (a history-free copy of the changed cells), when there are any.
        let status = self.save.status_filter;
        let pending = {
            let pending = self.edit.pending.borrow();
            (pending.dirty_row_count() > 0 || !pending.new_rows().is_empty() || status != RowStatusFilter::All)
                .then(|| Arc::new(pending.overlay_copy()))
        };
        let compute = move |result: &CompactResult, sort: Option<&[u32]>, query: &str| match &pending {
            Some(pending) => compute_overlay(result, sort, pending, status, query, mode, max_chars),
            None => compute_capped(result, sort, query, mode, max_chars),
        };
        if query.is_empty() || result.rows.len() * result.columns.len() <= SYNC_CELLS {
            let outcome = compute(&result, sort.as_deref(), &query);
            self.apply_search_outcome(outcome, cx);
            return;
        }
        let job = cx.background_spawn(async move { compute(&result, sort.as_deref(), &query) });
        self.search.job = Some(cx.spawn(async move |this, cx| {
            let outcome = job.await;
            let _ = this.update(cx, |this, cx| {
                if this.search.generation == generation {
                    this.apply_search_outcome(outcome, cx);
                }
            });
        }));
    }

    /// `watch(matchKeys)` + the filter of `sortedRows`: the first match becomes current and is
    /// scrolled to; in filter mode the view shrinks to the matching rows.
    fn apply_search_outcome(&mut self, outcome: SearchOutcome, cx: &mut Context<Self>) {
        let SearchOutcome { keys, filtered } = outcome;
        let found = !keys.is_empty();
        {
            let mut marks = self.search.marks.borrow_mut();
            marks.keys = keys;
            marks.current = found.then_some(0);
        }
        let order: Option<Arc<[u32]>> = match filtered {
            Some(rows) => Some(Arc::from(rows)),
            None => self.base_order.clone(),
        };
        self.set_view(order, cx);
        if found {
            self.scroll_to_current_match(cx);
        }
        // An in-place refresh restores its state over the filtered rows (`DG:9715-9717`).
        if let Some(snapshot) = self.refresh_restore.after_search.take() {
            self.apply_refresh_snapshot(snapshot, cx);
        }
        cx.notify();
    }

    /// Swaps the composed row view. A different view is a different set of display rows, so the
    /// cell selection (display coordinates) is dropped with it; the row selection follows its rows.
    pub(super) fn set_view(&mut self, order: Option<Arc<[u32]>>, cx: &mut Context<Self>) {
        let same = match (&self.data.row_order, &order) {
            (None, None) => true,
            // A search re-run after an edit produces the same rows in a new allocation: the
            // selection stays.
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a[..] == b[..],
            _ => false,
        };
        if same {
            self.table.update(cx, |_, cx| cx.notify());
            return;
        }
        // The selected rows are ids in Vue (`selectedRowIds`): they stay selected where they are
        // still shown (B6); the cells, the drag and the detail go.
        let kept_rows = self.selected_row_refs();
        self.reset_selection();
        std::rc::Rc::make_mut(&mut self.data).row_order = order;
        self.push_data(cx);
        if let Some(kept) = kept_rows {
            self.reselect_rows(&kept, cx);
        }
        // A new set of rows starts at the top; a match scroll after this one wins.
        self.set_scroll(Some(0.), None, cx);
    }

    /// `navigateMatch(delta)` (`US:navigateMatch`); the grid scrolls to the match.
    pub fn navigate_match(&mut self, delta: i32, cx: &mut Context<Self>) {
        let next = {
            let marks = self.search.marks.borrow();
            navigate_index(marks.current, marks.count(), delta)
        };
        let Some(next) = next else { return };
        self.search.marks.borrow_mut().current = Some(next);
        self.scroll_to_current_match(cx);
        self.table.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// `scrollToCurrentMatch` (`DG:4581-4612`): the column to its nearest edge, then a column match
    /// to the top, a cell match to the middle of the viewport.
    fn scroll_to_current_match(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.search.marks.borrow().current_key() else { return };
        let (row, col) = match_from_key(key);
        let visible = self.data.columns.visible().iter().position(|actual| *actual == col);
        if let Some(visible) = visible.filter(|visible| *visible >= self.data.columns.frozen()) {
            // Table column 0 is the gutter.
            self.table.update(cx, |table, cx| table.scroll_to_col(visible + 1, cx));
        }
        match row {
            None => self.set_scroll(Some(0.), None, cx),
            Some(row) => {
                let height = super::delegate::GRID_ROW_HEIGHT;
                let viewport = self.body_viewport(cx).map_or(0., |(rect, _, _)| f32::from(rect.size.height));
                self.set_scroll(Some((row as f32 * height - (viewport - height) / 2.).max(0.)), None, cx);
            }
        }
    }

    /// `acceptSuggestion` (`DG:1697-1699`): the highlighted suggestion replaces the last token.
    pub fn accept_search_suggestion(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(suggestion) =
            index.or(self.search.suggestion_index).and_then(|ix| self.search.suggestions.get(ix).cloned())
        else {
            return false;
        };
        let text = accept_suggestion(&self.search_text(cx), &suggestion);
        let input = self.search.input.clone();
        input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        self.search.suggestions.clear();
        self.search.suggestion_index = None;
        self.search_text_changed_without_suggestions(cx);
        true
    }

    /// The text changed by a suggestion: the matches follow, the (now accepted) suggestions stay off.
    fn search_text_changed_without_suggestions(&mut self, cx: &mut Context<Self>) {
        self.search_text_changed(cx);
        self.search.suggestions.clear();
        self.search.suggestion_index = None;
    }

    /// `navigateSuggestion` (`US:navigateSuggestion`): clamped, no wrap.
    pub fn navigate_search_suggestion(&mut self, delta: i32, cx: &mut Context<Self>) {
        let count = self.search.suggestions.len();
        if count == 0 {
            return;
        }
        let from = self.search.suggestion_index.unwrap_or(0) as i64;
        self.search.suggestion_index = Some((from + delta as i64).clamp(0, count as i64 - 1) as usize);
        cx.notify();
    }

    /// `onSearchKeydown` (`DG:1724-1790`) for the keys the box does not take itself.
    fn search_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let input = KeyInput::from_keystroke(&event.keystroke);
        let mac = is_mac(cx);
        if matches_shortcut(&input, &shortcut(cx, "focusSearch", "Mod+F"), mac) {
            self.open_search(window, cx);
        } else if matches_shortcut(&input, "Escape", mac) {
            // `isCancelSearchShortcut(e)` is called without the settings (`DG:1765`): always Escape.
            if self.search.suggestions.is_empty() {
                self.close_search(window, cx);
            } else {
                // `dismissSuggestions`.
                self.search.suggestions.clear();
                self.search.suggestion_index = None;
                cx.notify();
            }
        } else if event.keystroke.key == "tab" && !self.search.suggestions.is_empty() {
            self.accept_search_suggestion(None, window, cx);
        }
        // The grid's own keys (arrows, Mod+C...) must not run while the box has the focus.
        cx.stop_propagation();
    }

    /// `DataGridSearchBar.vue` (`SB:46-110`): `absolute top-1 right-2 z-20` over the table.
    pub(super) fn render_search_bar(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.search.open {
            return None;
        }
        let (count, current) = {
            let marks = self.search.marks.borrow();
            (marks.count(), marks.current())
        };
        let muted = theme.muted_foreground;
        let has_text = !self.search.deferred.is_empty();
        let focus_input = |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            // `keepSearchInputFocused`: the pointer buttons leave the focus in the box.
            let handle = gpui_kit::Focusable::focus_handle(this.search.input.read(cx), cx);
            window.focus(&handle, cx);
        };
        let nav = |id: &'static str, name: IconName, delta: i32, title: SharedString, cx: &mut Context<Self>| {
            let enabled = count > 0;
            let button = div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_shrink_0()
                .flex()
                .items_center()
                .text_color(muted)
                .when(!enabled, |button| button.opacity(0.4))
                .when(enabled, |button| {
                    button.cursor_pointer().hover(|style| style.text_color(theme.foreground)).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.navigate_match(delta, cx);
                            focus_input(this, window, cx);
                        },
                    ))
                })
                .child(icon(name, 14., muted));
            with_tooltip(button, enabled, title)
        };
        let counter = if count > 0 {
            Some(format!("{}/{}", current.map_or(0, |index| index + 1), count))
        } else {
            has_text.then(|| "0".to_owned())
        };
        let suggestions = (!self.search.suggestions.is_empty()).then(|| self.render_suggestions(theme, cx));

        Some(
            capture_list_keys(
                h_flex()
                    .id("grid-search-bar")
                    .debug_selector(|| "grid-search-bar".into())
                    .occlude()
                    .absolute()
                    .top(ds(4.))
                    .right(ds(8.))
                    .gap_1()
                    .px_2()
                    .py_1()
                    .items_center()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius_md)
                    .shadow(shadow_md(cx)),
                cx,
                |this: &mut Self, key, _, cx| {
                    // Up and Down move the suggestion while some show; the box keeps them otherwise.
                    if this.search.suggestions.is_empty() {
                        return false;
                    }
                    match key.as_str() {
                        "up" => this.navigate_search_suggestion(-1, cx),
                        "down" => this.navigate_search_suggestion(1, cx),
                        _ => return false,
                    }
                    true
                },
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| this.search_key(event, window, cx)))
            .child(icon(IconName::Search, 14., muted))
            .child(
                div()
                    .debug_selector(|| "grid-search-input".into())
                    .w(ds(INPUT_WIDTH))
                    .h(ds(INPUT_HEIGHT))
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(ds(12.))
                    .child(Input::new(&self.search.input).appearance(false).bordered(false).h(ds(INPUT_HEIGHT))),
            )
            .children(suggestions)
            .children(counter.map(|text| {
                div()
                    .debug_selector(|| "grid-search-count".into())
                    .flex_shrink_0()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .child(text)
            }))
            .child(nav("grid-search-prev", IconName::ChevronUp, -1, t(cx, "search.prevMatch"), cx))
            .child(nav("grid-search-next", IconName::ChevronDown, 1, t(cx, "search.nextMatch"), cx))
            .child(with_tooltip(
                div()
                    .id("grid-search-close")
                    .debug_selector(|| "grid-search-close".into())
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_color(muted)
                    .hover(|style| style.text_color(theme.foreground))
                    .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx)))
                    .child(icon(IconName::X, 14., muted)),
                true,
                t(cx, "search.close"),
            ))
            .into_any_element(),
        )
    }

    /// The suggestion list: `absolute top-full right-0 mt-0.5 z-50 min-w-[180px] rounded-md border
    /// bg-popover shadow-md`, rows `px-3 py-1.5 text-xs` (`SB:60-72`).
    fn render_suggestions(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.search.suggestion_index;
        let rows = self.search.suggestions.iter().enumerate().map(|(index, name)| {
            let hover = theme.accent;
            div()
                .id(("grid-search-suggestion", index))
                .debug_selector(move || format!("grid-search-suggestion-{index}"))
                .flex()
                .items_center()
                .px_3()
                .py(ds(6.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .cursor_pointer()
                .when(selected == Some(index), |row| row.bg(theme.accent).text_color(theme.accent_foreground))
                .when(selected != Some(index), |row| row.hover(move |style| style.bg(hover)))
                // `onSuggestionMouseDown`: accepts on press so the box keeps its focus.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.accept_search_suggestion(Some(index), window, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.search.suggestion_index != Some(index) {
                        this.search.suggestion_index = Some(index);
                        cx.notify();
                    }
                }))
                .child(div().mr_2().flex_shrink_0().child(icon(IconName::Search, 12., theme.muted_foreground)))
                .child(name.clone())
        });
        div()
            .id("grid-search-suggestions")
            .debug_selector(|| "grid-search-suggestions".into())
            .absolute()
            .top_full()
            .right_0()
            .mt(ds(2.))
            .min_w(ds(180.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow(shadow_md(cx))
            .children(rows)
            .into_any_element()
    }
}

fn shortcut(cx: &gpui_kit::App, id: &str, fallback: &str) -> String {
    cx.try_global::<crate::settings::editor::EditorSettingsView>()
        .and_then(|view| view.shortcut(id))
        .unwrap_or_else(|| fallback.to_owned())
}

fn is_mac(cx: &gpui_kit::App) -> bool {
    use crate::settings::editor::{EditorSettingsView, Platform};
    cx.try_global::<EditorSettingsView>().map_or(Platform::current(), |view| view.platform()) == Platform::Mac
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn compact(value: Value) -> CompactResult {
        let mut value = value;
        value["affected_rows"] = json!(0);
        value["execution_time_ms"] = json!(1);
        let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
        CompactResult::from(result)
    }

    fn people() -> CompactResult {
        compact(json!({
            "columns": ["id", "Name", "note"],
            "column_types": ["integer", "text", "text"],
            "rows": [[1, "Alice", null], [2, "bob", "Alice's friend"], [3, "Carol", "none"]],
        }))
    }

    #[test]
    fn match_keys_round_trip_and_sort_columns_first() {
        assert_eq!(match_key(None, 3), 3);
        assert_eq!(match_key(Some(0), 3), 65_536 + 3);
        assert_eq!(match_from_key(match_key(None, 3)), (None, 3));
        assert_eq!(match_from_key(match_key(Some(7), 2)), (Some(7), 2));
    }

    #[test]
    fn query_is_trimmed_and_lowercased() {
        assert_eq!(normalize_query("  AbC \t"), "abc");
        assert_eq!(normalize_query("   "), "");
    }

    #[test]
    fn highlight_mode_counts_cells_and_column_names() {
        let result = people();
        // "name" is a column name; "alice" is two cells; a NULL never matches.
        let found = compute(&result, None, "name", SearchMode::Highlight);
        assert_eq!(found.keys, vec![match_key(None, 1)]);
        let found = compute(&result, None, "alice", SearchMode::Highlight);
        assert_eq!(found.keys, vec![match_key(Some(0), 1), match_key(Some(1), 2)]);
        assert_eq!(found.filtered, None);
    }

    #[test]
    fn filter_mode_keeps_matching_rows_as_an_index_list() {
        let result = people();
        let found = compute(&result, None, "alice", SearchMode::Filter);
        assert_eq!(found.filtered, Some(vec![0, 1]));
        // The keys are in display coordinates: row 1 of the view is result row 1.
        assert_eq!(found.keys, vec![match_key(Some(0), 1), match_key(Some(1), 2)]);
        let found = compute(&result, None, "carol", SearchMode::Filter);
        assert_eq!(found.filtered, Some(vec![2]));
        assert_eq!(found.keys, vec![match_key(Some(0), 1)]);
    }

    #[test]
    fn filter_composes_with_the_sort_permutation() {
        let result = people();
        let sort = [2u32, 1, 0];
        let found = compute(&result, Some(&sort), "alice", SearchMode::Filter);
        // Display order is the sort's: result row 1, then 0.
        assert_eq!(found.filtered, Some(vec![1, 0]));
        assert_eq!(found.keys, vec![match_key(Some(0), 2), match_key(Some(1), 1)]);
        let found = compute(&result, Some(&sort), "alice", SearchMode::Highlight);
        assert_eq!(found.filtered, None);
        assert_eq!(found.keys, vec![match_key(Some(1), 2), match_key(Some(2), 1)]);
    }

    /// A3: the search text is the capped display text, so a match past char 256 is found only on
    /// SQL Server (8,000, `DG:6205, 6220`).
    #[test]
    fn search_follows_the_display_cap() {
        let text = format!("{}needle", "x".repeat(300));
        let result = compact(json!({ "columns": ["note"], "column_types": ["text"], "rows": [[text]] }));
        assert!(compute(&result, None, "needle", SearchMode::Highlight).keys.is_empty());
        let found = compute_capped(
            &result,
            None,
            "needle",
            SearchMode::Highlight,
            super::super::cell_text::SQLSERVER_CELL_MAX_CHARS,
        );
        assert_eq!(found.keys, vec![match_key(Some(0), 0)]);
    }

    #[test]
    fn no_query_finds_nothing() {
        assert_eq!(compute(&people(), None, "", SearchMode::Filter), SearchOutcome::default());
        assert_eq!(compute(&people(), None, "zzz", SearchMode::Filter).filtered, Some(vec![]));
    }

    #[test]
    fn matches_use_the_display_text() {
        // A binary cell matches its display label, not the hex digits (`binaryCellDisplayText`).
        let result = compact(json!({
            "columns": ["b"],
            "column_types": ["bytea"],
            "rows": [["0xdeadbeef"]],
        }));
        assert_eq!(compute(&result, None, "bytea [4 bytes]", SearchMode::Highlight).keys.len(), 1);
        assert!(compute(&result, None, "deadbeef", SearchMode::Highlight).keys.is_empty());
    }

    #[test]
    fn match_count_has_no_cap() {
        // Vue's `matchState` keeps every match (`US:matchState`); the brief's 1000 is the editor's.
        let rows: Vec<Value> = (0..1500).map(|i| json!([format!("hit {i}")])).collect();
        let result = compact(json!({ "columns": ["a"], "column_types": ["text"], "rows": rows }));
        assert_eq!(compute(&result, None, "hit", SearchMode::Highlight).keys.len(), 1500);
    }

    #[test]
    fn navigate_wraps_and_recovers_a_stale_index() {
        assert_eq!(navigate_index(Some(0), 3, 1), Some(1));
        assert_eq!(navigate_index(Some(2), 3, 1), Some(0));
        assert_eq!(navigate_index(Some(0), 3, -1), Some(2));
        assert_eq!(navigate_index(None, 3, 1), Some(0));
        assert_eq!(navigate_index(None, 3, -1), Some(2));
        assert_eq!(navigate_index(Some(9), 3, -1), Some(2));
        assert_eq!(navigate_index(Some(0), 0, 1), None);
    }

    #[test]
    fn suggestions_complete_the_last_token() {
        let columns: Vec<String> = ["id", "name", "Nickname", "note"].iter().map(|c| c.to_string()).collect();
        assert_eq!(suggestions_for("n", &columns), vec!["name", "Nickname", "note"]);
        assert_eq!(suggestions_for("id = n", &columns), vec!["name", "Nickname", "note"]);
        // An exact (case-insensitive) match is not suggested; an empty token has none.
        assert_eq!(suggestions_for("NAME", &columns), Vec::<String>::new());
        assert_eq!(suggestions_for("id, ", &columns), Vec::<String>::new());
        assert_eq!(accept_suggestion("id = n", "name"), "id = name");
        // A7: suggestions come from the trimmed text, but a trailing separator leaves no token
        // to replace, so Vue keeps the text (`if (token)`, `useDataGridSearch.ts:136-137`).
        assert_eq!(suggestions_for("na ", &columns), vec!["name"]);
        assert_eq!(accept_suggestion("na ", "name"), "na ");
        assert_eq!(last_token("a(b>=cd"), "cd");
    }

    #[test]
    fn marks_look_up_by_key() {
        let mut marks = SearchMarks::default();
        marks.keys = vec![match_key(None, 1), match_key(Some(0), 1), match_key(Some(4), 0)];
        marks.current = Some(2);
        assert!(marks.contains(0, 1) && marks.contains(4, 0) && !marks.contains(0, 0));
        assert!(marks.is_current(4, 0) && !marks.is_current(0, 1));
        assert_eq!(marks.count(), 3);
    }
}
