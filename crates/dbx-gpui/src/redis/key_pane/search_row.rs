//! The search row of the key pane (`RedisKeyBrowser.vue:3141-3286`): the Key / Value / All group, the search
//! input with its history chevron and the key-template list, the Fuzzy and No-expiry toggles, and the 400 ms
//! debounce of a value query.
//!
//! The search text, the mode and the fuzzy flag live in the pane's [`KeyList`] (`SearchSpec`), the no-expiry
//! flag on the pane, so a hidden tab keeps them (R5). The pane calls `KeyList::set_search` for every edit and
//! `KeyPane::search_changed` when the row mode (flat list / fuzzy tree) changed with it; a load (`load_keys`)
//! always goes through [`KeyPane::submit_search`], which also remembers the submitted text (`RKB:1018-1026`).

use std::time::Duration;

use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::{h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::{
    deferred, div, prelude::*, AnyElement, App, Context, Entity, Focusable as _, FontWeight, MouseButton, SharedString,
    Stateful, Subscription, Window,
};

use super::{KeyPane, WidthClass};
use crate::connection_dialog::widgets::{button_frame, icon, ring_shadow, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::redis::keylist::{SearchMode, SearchSpec};
use crate::redis::search::{self, history};
use crate::redis::tree::row_mode;
use crate::settings::editor::EditorSettingsView;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `setTimeout(loadKeys, 400)` of a value or All query (`RKB:2564-2566`).
const VALUE_DEBOUNCE: Duration = Duration::from_millis(400);
/// `setTimeout(.., 150)` of the blur that closes both menus (`RKB:2517-2524`).
const BLUR_DISMISS: Duration = Duration::from_millis(150);

/// What the search row keeps on the pane: the input, the two menus and the two timers.
pub struct SearchRowState {
    input: Entity<InputState>,
    /// `ConnectionConfig::redis_key_templates`; the host sets it (`set_connection_templates`).
    connection_templates: Vec<String>,
    /// Bumped by every start and every cancel of the value debounce: a timer fires only for its own number.
    debounce: u64,
    /// The same for the blur timer.
    blur: u64,
    /// The next focus event is the pane's own refocus after a pick or a forget.
    refocus: bool,
    history_open: bool,
    history_items: Vec<String>,
    history_selected: Option<usize>,
    template_open: bool,
    template_selected: usize,
    /// The placeholder the input shows now (it follows the mode and the fuzzy flag).
    placeholder: SharedString,
    _subscription: Subscription,
}

impl SearchRowState {
    pub fn new(window: &mut Window, cx: &mut Context<KeyPane>) -> Self {
        let placeholder = t(cx, "redis.pattern");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let subscription =
            cx.subscribe_in(&input, window, |this: &mut KeyPane, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.on_search_input(window, cx),
                InputEvent::PressEnter { .. } => this.on_search_enter(window, cx),
                InputEvent::Focus => this.on_search_focus(cx),
                InputEvent::Blur => this.on_search_blur(cx),
            });
        SearchRowState {
            input,
            connection_templates: Vec::new(),
            debounce: 0,
            blur: 0,
            refocus: false,
            history_open: false,
            history_items: Vec::new(),
            history_selected: None,
            template_open: false,
            template_selected: 0,
            placeholder,
            _subscription: subscription,
        }
    }
}

impl KeyPane {
    // ------------------------------------------------------------------------------------ read-outs

    /// The text in the search input (`searchPattern`).
    pub fn search_text(&self, cx: &App) -> String {
        self.list.read(cx).search().text.clone()
    }

    /// `searchPlaceholder` (`RKB:314`).
    pub fn search_placeholder(&self, cx: &App) -> SharedString {
        let spec = self.list.read(cx).search();
        let key = match spec.mode {
            SearchMode::Key if spec.fuzzy => "redis.fuzzyPattern",
            SearchMode::Key => "redis.pattern",
            SearchMode::All => "redis.allSearchPlaceholder",
            SearchMode::Value => "redis.valueSearchPlaceholder",
        };
        t(cx, key)
    }

    /// The input entity (focus and typing in tests, the host's focus handling).
    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search_row.input
    }

    /// `redisKeyTemplates`: the connection's list over the global one (`resolveRedisKeyTemplates`).
    pub fn key_templates(&self, cx: &App) -> Vec<String> {
        let global = cx.try_global::<EditorSettingsView>().map(|view| view.redis_key_templates()).unwrap_or_default();
        search::resolve_templates(&self.search_row.connection_templates, &global)
    }

    /// `keyTemplateSuggestions`: the templates matching the text, key mode only.
    pub fn template_suggestions(&self, cx: &App) -> Vec<String> {
        let spec = self.list.read(cx).search();
        if spec.mode != SearchMode::Key {
            return Vec::new();
        }
        search::filter_templates(&self.key_templates(cx), &spec.text)
    }

    /// `keyTemplateMenuVisible`.
    pub fn template_menu_visible(&self, cx: &App) -> bool {
        self.search_row.template_open && !self.search_row.history_open && !self.template_suggestions(cx).is_empty()
    }

    /// `searchHistoryMenuVisible`.
    pub fn history_menu_visible(&self) -> bool {
        self.search_row.history_open
    }

    /// `searchHistoryItems`.
    pub fn history_menu_items(&self) -> Vec<String> {
        self.search_row.history_items.clone()
    }

    /// `searchHistorySelectedIndex` and `keyTemplateSelectedIndex` of the menu that is open.
    pub fn menu_selected_index(&self) -> Option<usize> {
        if self.search_row.history_open {
            self.search_row.history_selected
        } else {
            Some(self.search_row.template_selected)
        }
    }

    // --------------------------------------------------------------------------------- host entry points

    /// The connection's key templates (`ConnectionConfig::redis_key_templates`); an empty list inherits the
    /// Data settings' list.
    pub fn set_connection_templates(&mut self, templates: Vec<String>, cx: &mut Context<Self>) {
        self.search_row.connection_templates = templates;
        cx.notify();
    }

    /// The Mod+F target: focuses the key search input and selects its text.
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) -> bool {
        let input = self.search_row.input.clone();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        true
    }

    /// What typing `text` into the input does (`onSearchInput`): the input shows it, the menus follow it, a key
    /// search waits for Enter and a value search starts its 400 ms debounce.
    pub fn edit_search_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.search_row.input.clone();
        let text = text.to_string();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        self.on_search_input(window, cx);
    }

    /// Sets the search text without loading and without the typing side effects (a restored tab, a test).
    pub fn set_search_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.fill_search(text, window, cx);
    }

    // --------------------------------------------------------------------------------------- the load

    /// Enter, the refresh button and the cancel shortcut: load the first page of the current search and
    /// remember its text.
    pub(super) fn submit_search(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.run_search(cx);
    }

    /// `loadKeys` (`RKB:1018-1026`): the pending debounce is dropped and a non-empty text is remembered before
    /// the first page loads. A hidden tab loads nothing.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        self.search_row.debounce += 1;
        self.list.update(cx, |list, cx| list.set_search_pending(false, cx));
        let text = self.search_text(cx);
        self.remember_search(&text, cx);
        self.list.update(cx, |list, cx| list.load_keys(cx));
    }

    fn history_scope(&self) -> String {
        history::scope_key(&self.connection_id, self.db)
    }

    fn remember_search(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        let scope = self.history_scope();
        let mut store = history::read_history(cx);
        history::remember(&mut store, &scope, text);
        history::write_history(cx, store);
    }

    /// `set_search` plus the row rebuild when the list shape (flat / fuzzy tree) depends on the change
    /// (`search_changed` is the contract after `KeyList::set_search`; a rebuild that would produce the same rows
    /// is skipped, so typing does not rebuild a large list on every keystroke).
    fn apply_search_spec(&mut self, spec: SearchSpec, cx: &mut Context<Self>) {
        let (before, after) = {
            let list = self.list.read(cx);
            let loaded = list.store().len();
            (row_mode(list.search(), loaded), row_mode(&spec, loaded))
        };
        self.list.update(cx, |list, cx| list.set_search(spec, cx));
        if before != after {
            self.search_changed(cx);
        }
    }

    /// Puts `text` into the input and the spec without a typing event.
    fn fill_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut spec = self.list.read(cx).search().clone();
        spec.text = text.to_string();
        self.apply_search_spec(spec, cx);
        // An edit the user did not type starts no debounce (a pick, a restore).
        self.search_row.debounce += 1;
        self.list.update(cx, |list, cx| list.set_search_pending(false, cx));
        let input = self.search_row.input.clone();
        let text = text.to_string();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    // ----------------------------------------------------------------------------------------- typing

    /// `onSearchInput` (`RKB:2526-2570`).
    fn on_search_input(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let text = self.search_row.input.read(cx).value().to_string();
        let mut spec = self.list.read(cx).search().clone();
        if spec.text == text {
            return;
        }
        spec.text = text;
        let key_mode = spec.mode == SearchMode::Key;
        self.dismiss_history_menu();
        if key_mode && !self.key_templates(cx).is_empty() {
            self.search_row.template_open = true;
            self.search_row.template_selected = 0;
        } else {
            self.dismiss_template_menu();
        }
        self.apply_search_spec(spec, cx);
        if key_mode {
            // Key search is Enter-only: nothing loads, the old rows stay, their cursor is dead (`set_search`).
            self.search_row.debounce += 1;
            self.list.update(cx, |list, cx| list.set_search_pending(false, cx));
            self.select_key(None, cx);
            self.clear_selection(cx);
        } else {
            self.list.update(cx, |list, cx| list.set_search_pending(true, cx));
            self.start_debounce(cx);
        }
        cx.notify();
    }

    /// `pause`: a pending value debounce and a pending blur timer are dropped (their numbers move on).
    pub(super) fn cancel_search_timers(&mut self) {
        self.search_row.debounce += 1;
        self.search_row.blur += 1;
    }

    fn start_debounce(&mut self, cx: &mut Context<Self>) {
        self.search_row.debounce += 1;
        let generation = self.search_row.debounce;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(VALUE_DEBOUNCE).await;
            let _ = this.update(cx, |pane, cx| {
                if pane.search_row.debounce == generation {
                    pane.run_search(cx);
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------------------------------ menus

    fn dismiss_template_menu(&mut self) {
        self.search_row.template_open = false;
        self.search_row.template_selected = 0;
    }

    fn dismiss_history_menu(&mut self) {
        self.search_row.history_open = false;
        self.search_row.history_items.clear();
        self.search_row.history_selected = None;
    }

    /// `onSearchFocus` / `openKeyTemplateMenu`.
    fn on_search_focus(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.search_row.refocus) {
            return;
        }
        if self.list.read(cx).search().mode != SearchMode::Key || self.key_templates(cx).is_empty() {
            self.dismiss_template_menu();
        } else {
            self.dismiss_history_menu();
            self.search_row.template_open = true;
            self.search_row.template_selected = 0;
        }
        cx.notify();
    }

    /// `onSearchBlur`: both menus close 150 ms later (a newer blur replaces the timer).
    fn on_search_blur(&mut self, cx: &mut Context<Self>) {
        self.search_row.blur += 1;
        let generation = self.search_row.blur;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BLUR_DISMISS).await;
            let _ = this.update(cx, |pane, cx| {
                if pane.search_row.blur == generation {
                    pane.dismiss_template_menu();
                    pane.dismiss_history_menu();
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The chevron (`toggleSearchHistoryMenu`): the whole scope history, not narrowed by the text.
    fn toggle_history_menu(&mut self, cx: &mut Context<Self>) {
        if self.search_row.history_open {
            self.dismiss_history_menu();
        } else {
            self.dismiss_template_menu();
            let store = history::read_history(cx);
            self.search_row.history_items = history::load(&store, &self.history_scope(), "");
            self.search_row.history_open = true;
            self.search_row.history_selected = None;
        }
        cx.notify();
    }

    /// Puts the caret back in the input after a pick or a forget (`nextTick(() => input.focus())`). Vue's input
    /// is focused already then (`@mousedown.prevent`), so no focus event follows; GPUI's may not be, and its
    /// focus event must not reopen the templates over the menu the user is using.
    fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.search_row.input.clone();
        if !input.read(cx).focus_handle(cx).is_focused(window) {
            self.search_row.refocus = true;
        }
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// `selectSearchHistory`: fills the input (no search runs until Enter) and closes both menus.
    fn pick_history(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.search_row.history_items.get(index).cloned() else { return };
        self.fill_search(&entry, window, cx);
        self.dismiss_history_menu();
        self.dismiss_template_menu();
        self.focus_input(window, cx);
        cx.notify();
    }

    /// `selectKeyTemplate`.
    fn pick_template(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(template) = self.template_suggestions(cx).get(index).cloned() else { return };
        self.fill_search(&template, window, cx);
        self.dismiss_template_menu();
        self.focus_input(window, cx);
        cx.notify();
    }

    /// `forgetSearchHistory`: drops the entry, keeps the menu open.
    fn forget_history(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.search_row.history_items.get(index).cloned() else { return };
        let scope = self.history_scope();
        let mut store = history::read_history(cx);
        history::forget(&mut store, &scope, &entry);
        let items = history::load(&store, &scope, "");
        history::write_history(cx, store);
        self.search_row.history_selected =
            self.search_row.history_selected.filter(|_| !items.is_empty()).map(|ix| ix.min(items.len() - 1));
        self.search_row.history_items = items;
        self.search_row.history_open = true;
        self.focus_input(window, cx);
        cx.notify();
    }

    /// `moveSearchHistorySelection` / `moveKeyTemplateSelection`: true when a menu took the key.
    fn move_menu_selection(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        if self.search_row.history_open {
            let count = self.search_row.history_items.len();
            if count == 0 {
                return false;
            }
            self.search_row.history_selected = Some(match self.search_row.history_selected {
                None if down => 0,
                None => count - 1,
                Some(ix) if down => (ix + 1).min(count - 1),
                Some(ix) => ix.saturating_sub(1),
            });
        } else if self.template_menu_visible(cx) {
            let count = self.template_suggestions(cx).len();
            let ix = self.search_row.template_selected;
            self.search_row.template_selected = if down { (ix + 1).min(count - 1) } else { ix.saturating_sub(1) };
        } else {
            return false;
        }
        cx.notify();
        true
    }

    /// Enter in the input (`onSearchKeydown`, `RKB:2759-2822`).
    fn on_search_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_row.history_open {
            match self.search_row.history_selected {
                Some(ix) => self.pick_history(ix, window, cx),
                None => {
                    self.dismiss_history_menu();
                    self.submit_search(window, cx);
                    cx.notify();
                }
            }
        } else if self.template_menu_visible(cx) {
            let ix = self.search_row.template_selected;
            self.pick_template(ix, window, cx);
        } else {
            self.submit_search(window, cx);
        }
    }

    /// Escape: closes the open menu, otherwise `isCancelSearchShortcut` clears the text and reloads. The
    /// shortcut is never read from the settings (`RKB:2815`: `isCancelSearchShortcut(event)`), so it is Escape.
    fn on_search_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_row.history_open {
            self.dismiss_history_menu();
            cx.notify();
        } else if self.template_menu_visible(cx) {
            self.dismiss_template_menu();
            cx.notify();
        } else {
            self.cancel_search(window, cx);
        }
    }

    /// The cancel shortcut: empty the text, close the menus, reload.
    pub fn cancel_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fill_search("", window, cx);
        self.dismiss_template_menu();
        self.dismiss_history_menu();
        self.submit_search(window, cx);
    }

    // ----------------------------------------------------------------------------------- mode, toggles

    /// A mode button (`setSearchMode`): switches the mode, closes the history (and, off key mode, the
    /// templates), reloads.
    pub(super) fn set_search_mode(&mut self, mode: SearchMode, window: &mut Window, cx: &mut Context<Self>) {
        let mut spec: SearchSpec = self.list.read(cx).search().clone();
        if spec.mode == mode {
            return;
        }
        spec.mode = mode;
        self.apply_search_spec(spec, cx);
        self.dismiss_history_menu();
        if mode != SearchMode::Key {
            self.dismiss_template_menu();
        }
        self.submit_search(window, cx);
        cx.notify();
    }

    /// The Fuzzy toggle (`toggleFuzzyKeySearch`): reloads in key mode only.
    pub fn toggle_fuzzy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut spec = self.list.read(cx).search().clone();
        spec.fuzzy = !spec.fuzzy;
        let key_mode = spec.mode == SearchMode::Key;
        self.apply_search_spec(spec, cx);
        if key_mode {
            self.submit_search(window, cx);
        }
        cx.notify();
    }

    /// The No-expiry toggle (`toggleNoExpiryOnly`): off while Fetch All runs; re-projects, clears the checks.
    pub fn toggle_no_expiry(&mut self, cx: &mut Context<Self>) {
        if self.list.read(cx).status().fetching_all {
            return;
        }
        let on = !self.no_expiry_only;
        self.set_no_expiry_only(on, cx);
    }

    // ------------------------------------------------------------------------------------------ views

    /// `RKB:3146-3156`: the Key / Value / All segmented group (drawn in the toolbar header so it reflows with
    /// the count and the actions).
    pub(super) fn render_mode_group(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let current = self.list.read(cx).search().mode;
        let button = |id: &'static str, mode: SearchMode, key: &str, cx: &mut Context<Self>| {
            let active = current == mode;
            let fg = theme.foreground;
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .flex()
                .items_center()
                .h(ds(20.))
                .px(ds(8.))
                .rounded(ds(4.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .whitespace_nowrap()
                .cursor_pointer()
                .when(active, |this| this.bg(theme.background).text_color(theme.foreground).shadow_sm())
                .when(!active, |this| this.text_color(theme.muted_foreground).hover(move |style| style.text_color(fg)))
                .child(t(cx, key))
                .on_click(cx.listener(move |this, _, window, cx| this.set_search_mode(mode, window, cx)))
        };
        h_flex()
            .id("redis-key-mode-group")
            .debug_selector(|| "redis-key-mode-group".into())
            .flex_shrink_0()
            .rounded(ds(6.))
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.3))
            .p(ds(2.))
            .child(button("redis-mode-key", SearchMode::Key, "redis.searchByKey", cx))
            .child(button("redis-mode-value", SearchMode::Value, "redis.searchByValue", cx))
            .child(button("redis-mode-all", SearchMode::All, "redis.searchByAll", cx))
            .into_any_element()
    }

    /// `RKB:3182-3286`: the input with its menus, then the Fuzzy and No-expiry toggles.
    pub(super) fn render_search_row(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let placeholder = self.search_placeholder(cx);
        if self.search_row.placeholder != placeholder {
            self.search_row.placeholder = placeholder.clone();
            let input = self.search_row.input.clone();
            input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
        }
        let (spec, status) = {
            let list = self.list.read(cx);
            (list.search().clone(), list.status())
        };
        let input = self.search_row.input.clone();
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let muted = theme.muted_foreground;

        let ring = with_opacity(theme.primary, 0.2);
        let field = div()
            .id("redis-search-field")
            .debug_selector(|| "redis-search-field".into())
            .relative()
            .w_full()
            .h(ds(32.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(if focused { with_opacity(theme.primary, 0.6) } else { with_opacity(theme.border, 0.7) })
            .bg(theme.background)
            .overflow_hidden()
            .map(|field| if focused { field.shadow(ring_shadow(ring, cx)) } else { field.shadow_sm() })
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.move_menu_selection(true, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.move_menu_selection(false, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.on_search_escape(window, cx);
                cx.stop_propagation();
            }))
            .child(
                div().debug_selector(|| "redis-search-icon".into()).absolute().left(ds(10.)).top(ds(9.)).child(icon(
                    IconName::Search,
                    14.,
                    with_opacity(muted, 0.8),
                )),
            )
            .child(
                Input::new(&input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .h(ds(30.))
                    .pl(ds(32.))
                    .pr(ds(28.))
                    .text_size(ds(12.)),
            )
            .child(
                h_flex().absolute().top_0().bottom_0().right(ds(6.)).items_center().child(
                    div()
                        .id("redis-search-history-toggle")
                        .debug_selector(|| "redis-search-history-toggle".into())
                        .rounded(theme.radius_sm)
                        .p(ds(2.))
                        .cursor_pointer()
                        .child(icon(IconName::ChevronDown, 12., muted))
                        .tooltip(|window, cx| Tooltip::new(t(cx, "redis.keySearchHistory")).build(window, cx))
                        // `@mousedown.prevent`: the input keeps its focus, so the menu is not dismissed by a blur.
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_history_menu(cx);
                                cx.stop_propagation();
                            }),
                        ),
                ),
            );

        let history_menu = self.search_row.history_open.then(|| self.render_history_menu(&theme, cx));
        let template_menu = self.template_menu_visible(cx).then(|| self.render_template_menu(&theme, cx));
        let search_box = div()
            .id("redis-search-box")
            .debug_selector(|| "redis-search-box".into())
            .relative()
            .flex_1()
            .min_w_0()
            .child(field)
            .children(history_menu)
            .children(template_menu);

        let narrow = self.measured_class(cx) == WidthClass::Narrow;
        let toggles = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .when(spec.mode == SearchMode::Key, |row| {
                row.child(self.render_fuzzy_toggle(spec.fuzzy, narrow, &theme, cx))
            })
            .child(self.render_no_expiry_toggle(status.fetching_all, &theme, cx));

        h_flex()
            .id("redis-key-search-row")
            .debug_selector(|| "redis-key-search-row".into())
            .mt(ds(8.))
            .items_center()
            .gap(ds(6.))
            .child(search_box)
            .child(toggles)
            .into_any_element()
    }

    /// `bg-foreground/10 text-foreground` when on, `border border-border text-muted-foreground` when off.
    fn toggle_frame(&self, id: &'static str, on: bool, disabled: bool, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
        button_frame(id, ButtonVariant::Ghost, disabled, theme)
            .h(ds(32.))
            .px(ds(8.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .map(|button| {
                if on {
                    button
                        .bg(with_opacity(theme.foreground, if theme.dark { 0.2 } else { 0.1 }))
                        .text_color(theme.foreground)
                } else {
                    button.border_color(theme.border).text_color(theme.muted_foreground)
                }
            })
    }

    fn render_fuzzy_toggle(&self, on: bool, narrow: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        // The asterisk is drawn as text: the bundled Lucide set has no `Asterisk` glyph (parity-gaps.md).
        let glyph = div().text_size(ds(14.)).line_height(ds(14.)).font_family("Menlo").child("*");
        self.toggle_frame("redis-fuzzy-toggle", on, false, theme)
            .child(glyph)
            .when(!narrow, |button| {
                button.child(div().id("redis-fuzzy-label").ml(ds(4.)).child(t(cx, "redis.fuzzyMatch")))
            })
            .on_click(cx.listener(|this, _, window, cx| this.toggle_fuzzy(window, cx)))
            .tooltip(|window, cx| Tooltip::new(t(cx, "redis.fuzzyMatchTitle")).build(window, cx))
            .into_any_element()
    }

    fn render_no_expiry_toggle(&self, disabled: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let on = self.no_expiry_only;
        let color = if on { theme.foreground } else { theme.muted_foreground };
        self.toggle_frame("redis-no-expiry-toggle", on, disabled, theme)
            .child(icon(IconName::Clock, 12., color))
            .child(div().ml(ds(4.)).child(t(cx, "redis.noExpiryOnly")))
            .when(!disabled, |button| button.on_click(cx.listener(|this, _, _, cx| this.toggle_no_expiry(cx))))
            .tooltip(|window, cx| Tooltip::new(t(cx, "redis.noExpiryOnlyTitle")).build(window, cx))
            .into_any_element()
    }

    /// `absolute left-0 right-0 top-[calc(100%+0.25rem)] z-30 max-h-60 overflow-y-auto rounded-md border
    /// bg-popover py-1 shadow-md`.
    fn menu_frame(&self, id: &'static str, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
        v_flex()
            .id(id)
            .debug_selector(move || id.to_string())
            .absolute()
            .left_0()
            .right_0()
            .top(ds(36.))
            .max_h(ds(240.))
            .overflow_y_scroll()
            .py(ds(4.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .occlude()
    }

    fn render_history_menu(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let items = self.search_row.history_items.clone();
        let selected = self.search_row.history_selected;
        let (accent, accent_fg, muted) = (theme.accent, theme.accent_foreground, theme.muted_foreground);
        let mut menu = self.menu_frame("redis-search-history-list", theme);
        for (ix, entry) in items.iter().enumerate() {
            let active = selected == Some(ix);
            let forget = div()
                .id(("redis-search-history-forget", ix))
                .debug_selector(move || format!("redis-search-history-forget-{ix}"))
                .ml(ds(8.))
                .flex_shrink_0()
                .cursor_pointer()
                .child(icon(IconName::X, 12., muted))
                .tooltip(|window, cx| Tooltip::new(t(cx, "redis.keySearchHistoryForget")).build(window, cx))
                // `@mousedown.stop.prevent`: forgets without picking the row.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.forget_history(ix, window, cx);
                        cx.stop_propagation();
                    }),
                );
            menu = menu.child(
                h_flex()
                    .id(("redis-search-history-item", ix))
                    .debug_selector(move || format!("redis-search-history-item-{ix}"))
                    .w_full()
                    .items_center()
                    .px(ds(12.))
                    .py(ds(6.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_family("Menlo")
                    .cursor_pointer()
                    .when(active, |row| row.bg(accent).text_color(accent_fg))
                    .when(!active, |row| row.hover(move |style| style.bg(accent).text_color(accent_fg)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.pick_history(ix, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(entry.clone()))
                    .child(forget),
            );
        }
        if items.is_empty() {
            menu = menu.child(
                div()
                    .id("redis-search-history-empty")
                    .debug_selector(|| "redis-search-history-empty".into())
                    .px(ds(12.))
                    .py(ds(8.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .child(t(cx, "redis.keySearchHistoryEmpty")),
            );
        }
        deferred(menu).with_priority(1).into_any_element()
    }

    fn render_template_menu(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let suggestions = self.template_suggestions(cx);
        let selected = self.search_row.template_selected;
        let (accent, accent_fg) = (theme.accent, theme.accent_foreground);
        let mut menu = self.menu_frame("redis-key-template-list", theme);
        for (ix, template) in suggestions.into_iter().enumerate() {
            let active = selected == ix;
            menu = menu.child(
                h_flex()
                    .id(("redis-key-template", ix))
                    .debug_selector(move || format!("redis-key-template-{ix}"))
                    .w_full()
                    .items_center()
                    .px(ds(12.))
                    .py(ds(6.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_family("Menlo")
                    .font_weight(FontWeight::NORMAL)
                    .cursor_pointer()
                    .when(active, |row| row.bg(accent).text_color(accent_fg))
                    .when(!active, |row| row.hover(move |style| style.bg(accent).text_color(accent_fg)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.pick_template(ix, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(div().min_w_0().truncate().child(template)),
            );
        }
        deferred(menu).with_priority(1).into_any_element()
    }
}
