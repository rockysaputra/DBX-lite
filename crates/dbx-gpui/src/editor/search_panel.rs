//! The find and replace panel (`components/editor/EditorSearchPanel.vue`), replacing gpui-base's own
//! (the editor is `searchable(false)`).
//!
//! The panel floats at the editor's top right (`right-4 top-3`, `rounded-lg border bg-popover
//! p-1.5 shadow-xl`): a row with the replace chevron, the search field (`w-64`, with the `Aa` and
//! `.*` toggles), the count, select-all-matches, the "in selection" badge, previous, next and close;
//! with the replace row below it (the replace field, Replace, Replace All).
//!
//! The search model is `commands::search_query` (`lib/editor/editorSearchQuery.ts`,
//! `editorSearchSelection.ts` and the `@codemirror/search` commands the panel runs). Matches are
//! counted 120 ms after typing (200 ms after opening, 500 ms after an edit) and highlighted in the
//! editor like `.cm-searchMatch`.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::input::{
    Input, InputEvent, InputState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    deferred, div, prelude::*, rgba, AnyElement, ClickEvent, Context, Entity, Focusable as _, FontWeight, Hsla,
    KeyDownEvent, SharedString, Subscription, Task, Window,
};

use super::commands::search_query::{
    append_search_match_selection, compute_replacement_for_match, count_matches, find_matches, find_search_match,
    is_add_selection_modifier, next_match, prev_match, replace_all, replace_all_scoped, select_all_matches, Direction,
    SearchQuery, REGEX_MAX_MATCH_COUNT,
};
use super::commands::{CommandResult, Edit, Selection};
use super::SqlEditor;
use crate::connection_dialog::widgets::icon;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::editor::EditorSettingsView;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;
use crate::workspace::with_tooltip;

/// `SEARCH_UPDATE_DELAY_MS`.
const SEARCH_UPDATE_DELAY_MS: u64 = 120;
/// `SEARCH_OPEN_DELAY_MS`: past the enter transition.
const SEARCH_OPEN_DELAY_MS: u64 = 200;
/// `DOCUMENT_SEARCH_UPDATE_DELAY_MS`.
const DOCUMENT_SEARCH_UPDATE_DELAY_MS: u64 = 500;
/// Matches painted at once.
const MAX_HIGHLIGHTS: usize = 2_000;

/// The panel's state (the `ref`s of the SFC).
pub struct SearchPanel {
    pub visible: bool,
    pub show_replace: bool,
    pub search: Entity<InputState>,
    pub replace: Entity<InputState>,
    pub case_sensitive: bool,
    pub use_regex: bool,
    pub match_count: usize,
    pub current_index: usize,
    pub selection_limit_reached: bool,
    /// Scoped search: find and replace stay inside the selection the panel opened with.
    pub scope: Option<Range<usize>>,
    update_task: Option<Task<()>>,
    document_task: Option<Task<()>>,
    highlights: Option<RangeDecorationCollection>,
    _subscriptions: Vec<Subscription>,
}

impl SearchPanel {
    pub fn new(window: &mut Window, cx: &mut Context<SqlEditor>) -> Self {
        let find_placeholder = t(cx, "editor.search.find");
        let replace_placeholder = t(cx, "editor.search.replace");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(find_placeholder));
        let replace = cx.new(|cx| InputState::new(window, cx).placeholder(replace_placeholder));
        let subscriptions = vec![
            // `watch([searchText, caseSensitive, useRegex])`: typing reschedules the count.
            cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.search_panel.visible {
                        this.schedule_search_update(true, SEARCH_UPDATE_DELAY_MS, cx);
                    }
                }
                // `onSearchKeydown`: Enter next, Shift+Enter previous.
                InputEvent::PressEnter { shift, .. } => {
                    if *shift {
                        this.search_previous(false, window, cx);
                    } else {
                        this.search_next(false, window, cx);
                    }
                }
                _ => {}
            }),
            // `watch(replaceText)`: the query follows the replacement; Enter replaces.
            cx.subscribe_in(&replace, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.do_replace(window, cx),
                _ => {}
            }),
        ];
        SearchPanel {
            visible: false,
            show_replace: false,
            search,
            replace,
            case_sensitive: false,
            use_regex: false,
            match_count: 0,
            current_index: 0,
            selection_limit_reached: false,
            scope: None,
            update_task: None,
            document_task: None,
            highlights: None,
            _subscriptions: subscriptions,
        }
    }
}

/// `searchMatchLimit()` (`editorSettings.regexMaxMatchCount`).
fn match_limit(cx: &gpui_kit::App) -> usize {
    cx.try_global::<EditorSettingsView>()
        .and_then(|view| view.get("regexMaxMatchCount").and_then(serde_json::Value::as_u64))
        .map_or(REGEX_MAX_MATCH_COUNT, |n| n as usize)
}

/// `.cm-searchMatch` and `.cm-searchMatch-selected` (`@codemirror/search` base theme).
fn match_colors(dark: bool) -> (Hsla, Hsla) {
    if dark {
        (rgba(0x00ffff8a).into(), rgba(0xff00ff8a).into())
    } else {
        (rgba(0xffff0054).into(), rgba(0xff6a0054).into())
    }
}

impl SqlEditor {
    // ---------------------------------------------------------------- open and close

    /// `openSearch` (`Mod+F`, the context menu's Find/Replace): the panel opens with the selected
    /// text as the query; a selection over several lines scopes the search to it.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.search_panel.visible = true;
        let selection = self.selection(cx);
        let selected = self.selected_text(cx);
        if !selected.is_empty() {
            let search = self.search_panel.search.clone();
            search.update(cx, |input, cx| input.set_value(selected.clone(), window, cx));
        }
        // "Set scope when there's a multi-line selection".
        self.search_panel.scope = (!selection.is_empty() && selected.contains('\n')).then_some(selection);
        let search = self.search_panel.search.clone();
        search.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        if !self.search_text(cx).is_empty() {
            self.schedule_search_update(true, SEARCH_OPEN_DELAY_MS, cx);
        }
        cx.notify();
        true
    }

    /// `openReplace` (`Mod+R`): the panel with the replace row; `false` in a read-only editor.
    pub fn open_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.read_only {
            return false;
        }
        self.open_find(window, cx);
        self.search_panel.show_replace = true;
        let replace = self.search_panel.replace.clone();
        replace.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
        true
    }

    /// `closeSearch`: `false` while the panel is hidden, so Escape goes on to the completion.
    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.search_panel.visible {
            return false;
        }
        let panel = &mut self.search_panel;
        panel.visible = false;
        panel.show_replace = false;
        panel.update_task = None;
        panel.document_task = None;
        panel.scope = None;
        self.clear_search_query(cx);
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
        true
    }

    /// Whether the panel is open (the Escape order asks).
    pub fn search_open(&self) -> bool {
        self.search_panel.visible
    }

    /// `clearSearchQuery`: the selection collapses to its head, the count and highlights go.
    fn clear_search_query(&mut self, cx: &mut Context<Self>) {
        let head = self.command_selection(cx).main_range().head;
        self.select(head..head, cx);
        self.multi_selection = None;
        let panel = &mut self.search_panel;
        panel.match_count = 0;
        panel.current_index = 0;
        panel.selection_limit_reached = false;
        if let Some(collection) = &panel.highlights {
            collection.clear(cx);
        }
    }

    // ---------------------------------------------------------------- query

    fn search_text(&self, cx: &gpui_kit::App) -> String {
        self.search_panel.search.read(cx).value().to_string()
    }

    fn replace_text(&self, cx: &gpui_kit::App) -> String {
        self.search_panel.replace.read(cx).value().to_string()
    }

    /// The panel's query (`createEditorSearchQuery`), inside the scope while there is one.
    pub fn search_query(&self, cx: &gpui_kit::App) -> SearchQuery {
        SearchQuery {
            text: self.search_text(cx),
            case_sensitive: self.search_panel.case_sensitive,
            regex: self.search_panel.use_regex,
            in_selection: self.search_panel.scope.clone(),
        }
    }

    fn unscoped_query(&self, cx: &gpui_kit::App) -> SearchQuery {
        SearchQuery { in_selection: None, ..self.search_query(cx) }
    }

    /// `scheduleSearchUpdate`.
    fn schedule_search_update(&mut self, auto_select: bool, delay_ms: u64, cx: &mut Context<Self>) {
        self.search_panel.document_task = None;
        self.search_panel.update_task = None;
        if self.search_text(cx).is_empty() {
            self.clear_search_query(cx);
            cx.notify();
            return;
        }
        self.search_panel.selection_limit_reached = false;
        self.search_panel.update_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(delay_ms)).await;
            let _ = this.update(cx, |this, cx| {
                this.search_panel.update_task = None;
                this.update_match_info(auto_select, cx);
            });
        }));
        cx.notify();
    }

    /// `scheduleDocumentSearchUpdate`: an edit recounts after 500 ms.
    pub(super) fn schedule_document_search_update(&mut self, cx: &mut Context<Self>) {
        if !self.search_panel.visible || self.search_text(cx).is_empty() {
            return;
        }
        self.search_panel.update_task = None;
        self.search_panel.document_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(DOCUMENT_SEARCH_UPDATE_DELAY_MS)).await;
            let _ = this.update(cx, |this, cx| {
                this.search_panel.document_task = None;
                this.update_match_info(false, cx);
            });
        }));
    }

    /// `updateMatchInfo(autoSelect)`: selects the first match when asked, then counts.
    pub(super) fn update_match_info(&mut self, auto_select: bool, cx: &mut Context<Self>) {
        let query = self.search_query(cx);
        if query.text.is_empty() {
            self.search_panel.match_count = 0;
            self.search_panel.current_index = 0;
            self.refresh_search_highlights(cx);
            cx.notify();
            return;
        }
        let doc = self.text(cx);
        if !query.is_valid() {
            self.search_panel.match_count = 0;
            self.search_panel.current_index = 0;
            self.refresh_search_highlights(cx);
            cx.notify();
            return;
        }
        if auto_select {
            if query.in_selection.is_some() {
                self.find_in_scope(Direction::Next, cx);
            } else {
                self.find_next_unscoped(cx);
            }
        }
        let current = self.selection(cx);
        let (count, index) = count_matches(&doc, &query, Some(&current));
        self.search_panel.match_count = count;
        self.search_panel.current_index = if index > 0 { index } else { usize::from(count > 0) };
        self.refresh_search_highlights(cx);
        cx.notify();
    }

    /// The matches painted like `.cm-searchMatch`; the one that is selected like
    /// `.cm-searchMatch-selected`.
    fn refresh_search_highlights(&mut self, cx: &mut Context<Self>) {
        let query = self.search_query(cx);
        let matches = if self.search_panel.visible && query.is_valid() {
            find_matches(&self.text(cx), &query, MAX_HIGHLIGHTS).unwrap_or_default()
        } else {
            Vec::new()
        };
        let selected = self.selection(cx);
        let (plain, chosen) = match_colors(DbxTheme::get(cx).dark);
        let decorations: Vec<RangeDecoration> = matches
            .into_iter()
            .filter(|m| m.start < m.end)
            .map(|m| {
                let color = if m == selected { chosen } else { plain };
                RangeDecoration::new(m).with_style(RangeDecorationStyle::Fill).with_color(color)
            })
            .collect();
        match &self.search_panel.highlights {
            Some(collection) => collection.set(decorations, cx),
            None => {
                let collection =
                    self.input.update(cx, |input, cx| input.create_range_decorations_collection(decorations, cx));
                self.search_panel.highlights = Some(collection);
            }
        }
    }

    // ---------------------------------------------------------------- navigation

    /// `findNext` (CodeMirror): the first match after the selection, wrapping.
    fn find_next_unscoped(&mut self, cx: &mut Context<Self>) -> bool {
        let query = self.unscoped_query(cx);
        if !query.is_valid() {
            return false;
        }
        let doc = self.text(cx);
        let to = self.selection(cx).end;
        let Some(range) = next_match(&doc, &query, to, to) else { return false };
        self.select(range, cx);
        true
    }

    fn find_previous_unscoped(&mut self, cx: &mut Context<Self>) -> bool {
        let query = self.unscoped_query(cx);
        if !query.is_valid() {
            return false;
        }
        let doc = self.text(cx);
        let from = self.selection(cx).start;
        let Some(range) = prev_match(&doc, &query, from, from) else { return false };
        self.select(range, cx);
        true
    }

    /// `findInScope`.
    fn find_in_scope(&mut self, direction: Direction, cx: &mut Context<Self>) -> bool {
        let query = self.search_query(cx);
        if query.text.is_empty() || query.in_selection.is_none() {
            return false;
        }
        let doc = self.text(cx);
        let Ok(matches) = find_matches(&doc, &query, usize::MAX) else { return false };
        let selection = self.selection(cx);
        let cursor = if direction == Direction::Next { selection.end } else { selection.start };
        let Some(target) = find_search_match(&matches, cursor, direction, |_| true) else { return false };
        self.select(target, cx);
        true
    }

    /// `nextMatch(event)`: with the add-selection modifier the next match joins the selection.
    pub fn search_next(&mut self, add: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.step_match(Direction::Next, add, window, cx);
    }

    pub fn search_previous(&mut self, add: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.step_match(Direction::Prev, add, window, cx);
    }

    fn step_match(&mut self, direction: Direction, add: bool, window: &mut Window, cx: &mut Context<Self>) {
        if add {
            self.append_match(direction, window, cx);
            return;
        }
        if self.search_text(cx).is_empty() {
            return;
        }
        if self.search_panel.scope.is_some() {
            self.find_in_scope(direction, cx);
        } else if direction == Direction::Next {
            self.find_next_unscoped(cx);
        } else {
            self.find_previous_unscoped(cx);
        }
        self.update_match_info(false, cx);
    }

    /// `appendMatch(direction)`.
    fn append_match(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let query = self.search_query(cx);
        let doc = self.text(cx);
        let Ok(matches) = find_matches(&doc, &query, usize::MAX) else { return false };
        let selection = self.command_selection(cx);
        let Some(next) = append_search_match_selection(&selection, &matches, direction) else { return false };
        self.set_command_selection(&next, cx);
        self.update_match_info(false, cx);
        window.focus(&self.input.focus_handle(cx), cx);
        true
    }

    /// `selectAllMatches`: every match (up to the limit) becomes a selection.
    pub fn select_all_search_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let limit = match_limit(cx);
        let query = self.search_query(cx);
        let doc = self.text(cx);
        let Some((selection, reached)) = select_all_matches(&doc, &query, limit) else { return false };
        self.search_panel.selection_limit_reached = reached;
        self.set_command_selection(&selection, cx);
        self.update_match_info(false, cx);
        window.focus(&self.input.focus_handle(cx), cx);
        true
    }

    // ---------------------------------------------------------------- replace

    /// `doReplace`: the current match is replaced and the next one is selected.
    pub fn do_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search_query(cx);
        if query.text.is_empty() || self.read_only {
            return;
        }
        let doc = self.text(cx);
        let replace = self.replace_text(cx);
        let selection = self.command_selection(cx);
        let main = selection.main_range();
        if let Some(scope) = query.in_selection.clone() {
            // The scoped replace: the first in-scope match at or after the selection start.
            let target = find_matches(&doc, &query, usize::MAX).ok().and_then(|all| {
                all.into_iter().find(|m| m.start >= scope.start && m.end <= scope.end && m.start >= main.from())
            });
            match target {
                Some(target) => {
                    let text = compute_replacement_for_match(&query, &replace, &doc[target.clone()]);
                    let cursor_end = target.start + text.len();
                    let edit = Edit::replace(target.clone(), text);
                    let result =
                        CommandResult { selection: Selection::single(target.start, cursor_end), edits: vec![edit] };
                    self.apply_command(result.clone(), window, cx);
                    // "Map scope through changes."
                    let edits = &result.edits;
                    self.search_panel.scope = Some(
                        super::commands::map_pos(edits, scope.start, -1)
                            ..super::commands::map_pos(edits, scope.end, -1),
                    );
                }
                None => {
                    // "Wrap around to start of scope".
                    self.find_in_scope(Direction::Next, cx);
                }
            }
        } else if let Some(result) = super::commands::search_query::replace_next(&doc, &query, &replace, &selection) {
            let selected = result.selection.main_range().range();
            if result.edits.is_empty() {
                self.select(selected, cx);
            } else {
                self.apply_command(result, window, cx);
            }
        }
        self.update_match_info(true, cx);
    }

    /// `doReplaceAll`: one edit set, one undo step.
    pub fn do_replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search_query(cx);
        if query.text.is_empty() || self.read_only {
            return;
        }
        let doc = self.text(cx);
        let replace = self.replace_text(cx);
        let selection = self.command_selection(cx);
        let result = if query.in_selection.is_some() {
            replace_all_scoped(&doc, &query, &replace, &selection)
        } else {
            replace_all(&doc, &query, &replace, &selection)
        };
        if let Some(result) = result {
            self.apply_command(result, window, cx);
        }
        self.update_match_info(false, cx);
    }

    // ---------------------------------------------------------------- render

    /// The panel, or `None` while it is closed.
    pub(super) fn render_search_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.search_panel.visible {
            return None;
        }
        let theme = DbxTheme::get(cx);
        let panel = &self.search_panel;
        let limit = match_limit(cx);
        let search_text = self.search_text(cx);
        let (count, index) = (panel.match_count, panel.current_index);
        let no_matches = !search_text.is_empty() && count == 0;
        let summary: SharedString = if panel.selection_limit_reached {
            t_args(
                cx,
                "editor.search.selectionLimitSummary",
                &[("limit", &limit.to_string()), ("total", &count.to_string())],
            )
        } else if !search_text.is_empty() && count > 0 {
            format!("{index}/{count}").into()
        } else {
            t(cx, "editor.search.noResults")
        };
        let select_all_title: SharedString = if panel.selection_limit_reached {
            t_args(
                cx,
                "editor.search.selectionTruncated",
                &[("limit", &limit.to_string()), ("total", &count.to_string())],
            )
        } else {
            t_args(cx, "editor.search.selectAllLimit", &[("limit", &limit.to_string())])
        };
        let muted = theme.muted_foreground;
        let accent = theme.accent;
        let foreground = theme.foreground;
        let radius = theme.radius_md;
        let (show_replace, case_on, regex_on) = (panel.show_replace, panel.case_sensitive, panel.use_regex);
        let search_focused = panel.search.focus_handle(cx).is_focused(window);
        let replace_focused = panel.replace.focus_handle(cx).is_focused(window);
        let search_input = panel.search.clone();
        let replace_input = panel.replace.clone();
        let in_scope = panel.scope.is_some();
        let can_select_all = !search_text.is_empty() && count > 0;

        // `flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent
        // hover:text-foreground disabled:opacity-40`.
        let ghost = |id: &'static str, glyph: IconName, tooltip: SharedString, disabled: bool| {
            let button = div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .size(ds(28.))
                .rounded(radius)
                .text_color(muted)
                .child(icon(glyph, 16., muted));
            if disabled {
                button.opacity(0.4)
            } else {
                with_tooltip(
                    button.cursor_pointer().hover(move |style| style.bg(accent).text_color(foreground)),
                    true,
                    tooltip,
                )
            }
        };
        // The field group: `h-8 w-64 rounded-md border border-input bg-background`, focus ring.
        let group = |focused: bool| {
            h_flex()
                .h(ds(32.))
                .w(ds(256.))
                .flex_shrink_0()
                .items_center()
                .rounded(radius)
                .border_1()
                .border_color(if focused { theme.ring } else { theme.input })
                .bg(theme.background)
                .when(focused, |group| group.shadow(crate::connection_dialog::widgets::ring_shadow(theme.ring, cx)))
        };
        let field = |input: &Entity<InputState>| {
            Input::new(input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .h_full()
                .flex_1()
                .min_w_0()
                .px(ds(8.))
                .text_size(ds(14.))
        };
        // `Aa` / `.*`: `h-6 min-w-7 rounded px-1.5 text-xs`, `bg-accent text-foreground` when on.
        let toggle = |id: &'static str, label: &'static str, on: bool, tooltip: SharedString, mono: bool| {
            let button = div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .h(ds(24.))
                .min_w(ds(28.))
                .px(ds(6.))
                .rounded(theme.radius_sm)
                .text_size(ds(12.))
                .line_height(ds(16.))
                .when(!mono, |b| b.font_weight(FontWeight::MEDIUM))
                .when(mono, |b| b.font_family("Menlo"))
                .text_color(if on { foreground } else { muted })
                .when(on, |b| b.bg(accent))
                .cursor_pointer()
                .hover(move |style| style.bg(accent).text_color(foreground))
                .child(label);
            with_tooltip(button, true, tooltip)
        };
        let outline_button = |id: &'static str, label: SharedString| {
            let border = theme.border;
            with_tooltip(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .h(ds(28.))
                    .px(ds(8.))
                    .rounded(radius)
                    .border_1()
                    .border_color(border)
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .cursor_pointer()
                    .hover(move |style| style.bg(accent).text_color(foreground))
                    .child(label.clone()),
                true,
                label,
            )
        };
        let modifier_add = |event: &ClickEvent| {
            let m = event.modifiers();
            is_add_selection_modifier(cfg!(target_os = "macos"), m.platform, m.control)
        };

        let chevron = ghost(
            "editor-search-expand",
            if show_replace { IconName::ChevronDown } else { IconName::ChevronRight },
            t(cx, if show_replace { "editor.search.collapseReplace" } else { "editor.search.expandReplace" }),
            false,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.search_panel.show_replace = !this.search_panel.show_replace;
            cx.notify();
        }));
        let first_row = h_flex()
            .items_center()
            .gap(ds(4.))
            .child(chevron)
            .child(
                group(search_focused)
                    .debug_selector(|| "editor-search-field".into())
                    .child(field(&search_input))
                    .child(
                        toggle("editor-search-case", "Aa", case_on, t(cx, "editor.search.caseSensitive"), false)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.search_panel.case_sensitive = !this.search_panel.case_sensitive;
                                this.schedule_search_update(true, SEARCH_UPDATE_DELAY_MS, cx);
                            })),
                    )
                    .child(div().mr(ds(4.)).child(
                        toggle("editor-search-regex", ".*", regex_on, t(cx, "editor.search.regex"), true).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.search_panel.use_regex = !this.search_panel.use_regex;
                                this.schedule_search_update(true, SEARCH_UPDATE_DELAY_MS, cx);
                            }),
                        ),
                    )),
            )
            .child(
                div()
                    .debug_selector(|| "editor-search-count".into())
                    .min_w(ds(54.4))
                    .flex_shrink_0()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_center()
                    .text_color(if no_matches { theme.destructive } else { muted })
                    .child(summary),
            )
            .child({
                let button =
                    ghost("editor-search-select-all", IconName::SquareDashedText, select_all_title, !can_select_all);
                if can_select_all {
                    button.on_click(cx.listener(|this, _, window, cx| {
                        this.select_all_search_matches(window, cx);
                    }))
                } else {
                    button
                }
            })
            .children(in_scope.then(|| {
                with_tooltip(
                    div()
                        .id("editor-search-in-selection")
                        .debug_selector(|| "editor-search-in-selection".into())
                        .flex_shrink_0()
                        .rounded(theme.radius_sm)
                        .bg(accent)
                        .px(ds(4.))
                        .py(ds(2.))
                        .text_size(ds(10.))
                        .line_height(ds(15.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(t(cx, "editor.search.inSelection")),
                    true,
                    t(cx, "editor.search.inSelection"),
                )
            }))
            .child(ghost("editor-search-prev", IconName::ChevronUp, t(cx, "editor.search.prevMatch"), false).on_click(
                cx.listener(move |this, event: &ClickEvent, window, cx| {
                    let add = modifier_add(event);
                    this.search_previous(add, window, cx);
                }),
            ))
            .child(
                ghost("editor-search-next", IconName::ChevronDown, t(cx, "editor.search.nextMatch"), false).on_click(
                    cx.listener(move |this, event: &ClickEvent, window, cx| {
                        let add = modifier_add(event);
                        this.search_next(add, window, cx);
                    }),
                ),
            )
            .child(ghost("editor-search-close", IconName::X, t(cx, "editor.search.close"), false).on_click(
                cx.listener(|this, _, window, cx| {
                    this.close_search(window, cx);
                }),
            ));

        let replace_row = show_replace.then(|| {
            h_flex()
                .items_center()
                .gap(ds(4.))
                .child(div().size(ds(28.)).flex_shrink_0())
                .child(
                    group(replace_focused)
                        .debug_selector(|| "editor-replace-field".into())
                        .child(field(&replace_input)),
                )
                .child(
                    outline_button("editor-search-replace", t(cx, "editor.search.replace"))
                        .on_click(cx.listener(|this, _, window, cx| this.do_replace(window, cx))),
                )
                .child(
                    outline_button("editor-search-replace-all", t(cx, "editor.search.replaceAll"))
                        .on_click(cx.listener(|this, _, window, cx| this.do_replace_all(window, cx))),
                )
        });

        let panel = v_flex()
            .id("editor-search-panel")
            .debug_selector(|| "editor-search-panel".into())
            // Its own key context: the editor's `SqlEditor > Input` bindings do not reach its fields.
            .key_context("EditorSearchPanel")
            .absolute()
            .right(ds(16.))
            .top(ds(12.))
            .max_w(ds(620.))
            .gap(ds(4.))
            .p(ds(6.))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_lg()
            // `onSearchKeydown` / the replace field's `@keydown.escape.prevent`.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_search(window, cx);
                    cx.stop_propagation();
                }
            }))
            // Mod+F / Mod+R inside the fields take the panel's own fields.
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Search, window, cx| {
                this.open_find(window, cx);
            }))
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Replace, window, cx| {
                this.open_replace(window, cx);
            }))
            .child(first_row)
            .children(replace_row);
        Some(deferred(panel).with_priority(2).into_any_element())
    }

    /// The Escape order of `createQueryEditorEscapeHandler`: the open panel closes first.
    pub(super) fn capture_search_escape(
        &mut self,
        _: &gpui_kit::component::input::Escape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.close_search(window, cx) {
            cx.stop_propagation();
        }
    }

    /// The highlight and count of an open panel follow the text.
    pub(super) fn search_text_changed(&mut self, cx: &mut Context<Self>) {
        self.schedule_document_search_update(cx);
    }
}
