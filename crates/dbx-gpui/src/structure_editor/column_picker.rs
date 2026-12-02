//! The index column picker (Task 6): the searchable checkbox dropdown of the Indexes tab's Columns and
//! Included cells (`TSE:4890-4906`, `:4926-4940`), one entity shared by every row, as Vue shares its
//! `colSearch` text between the dropdowns.
//!
//! The editor opens it under a trigger with the options (`filterStructureIndexColumnOptions` over the
//! table's columns) and the selected names, hears [`ColumnPickerEvent::Toggled`] and pushes the new
//! selection back with [`ColumnPicker::set_items`]. A click on an item keeps the menu open
//! (`@select.prevent`); a press outside closes it and clears the search (`@interactOutside`), Escape
//! closes it and keeps the search. Both hand the focus back to the trigger (reka's close auto-focus).
//!
//! Keyboard (reka `DropdownMenuContent`, `loop` off): with the list focused, ArrowDown / ArrowUp /
//! Home / End move the highlighted item, a typed character jumps to the next item starting with the
//! search (typeahead), Enter or Space toggles the highlighted item and keeps the menu open. With the
//! search box focused, typing filters and ArrowDown / ArrowUp move into the list.

use std::time::Instant;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, App, Bounds, Context, Empty, Entity, EventEmitter, FocusHandle, Focusable as _, KeyDownEvent,
    MouseButton, Pixels, ScrollHandle, SharedString, Subscription, Window,
};

use super::relations::{menu_step, typeahead_char, Typeahead};
use super::tab_strip::icon;
use crate::i18n::t;
use crate::icons::IconName;
use crate::structure::draft::filter_structure_index_column_options;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::{popover_layer_with, typeahead_match, ListKey};
use crate::workspace::metrics::{ds, rem_scale};

/// Which picker of an index row is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PickerField {
    /// `index.columns` (`TSE:4889`).
    Columns,
    /// `index.includedColumns` (`TSE:4926`).
    Included,
}

impl PickerField {
    pub fn slug(self) -> &'static str {
        match self {
            PickerField::Columns => "columns",
            PickerField::Included => "included",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ColumnPickerEvent {
    /// An item was clicked (`toggleIndexColumn` / `toggleIncludedColumn`).
    Toggled(String),
}

/// The density sizes the menu's search box uses (`structureControlClass`, `px-[cell-px]`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PickerMetrics {
    pub font_size: f32,
    pub control_height: f32,
    pub control_px: f32,
    pub cell_px: f32,
}

/// `DropdownMenuContent class="max-h-56 min-w-44"` (`TSE:4895`).
const MENU_MAX_HEIGHT: f32 = 224.;
const MENU_MIN_WIDTH: f32 = 176.;

pub struct ColumnPicker {
    search: Entity<InputState>,
    focus: FocusHandle,
    /// The trigger's window bounds; `Some` while the menu is open.
    anchor: Option<Bounds<Pixels>>,
    options: Vec<String>,
    selected: Vec<String>,
    metrics: PickerMetrics,
    /// The keyboard's item in [`Self::visible_options`] (reka's focused item).
    highlight: Option<usize>,
    typeahead: Typeahead,
    /// The list's scroll, so the highlighted item stays in view.
    list_scroll: ScrollHandle,
    /// The trigger the focus goes back to when Escape or a press outside closes the menu.
    return_focus: Option<FocusHandle>,
    _search_sub: Subscription,
    _focus_out: Subscription,
}

impl EventEmitter<ColumnPickerEvent> for ColumnPicker {}

impl ColumnPicker {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "grid.search");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let search_sub = cx.subscribe(&search, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                // The items change under the search: no item keeps the keyboard.
                this.highlight = None;
                cx.notify();
            }
        });
        let focus = cx.focus_handle();
        // Tab moves the focus out of the menu (GPUI's root binds it before any listener sees it):
        // the menu then closes instead of staying open behind the new focus.
        let focus_out = cx.on_focus_out(&focus, window, |this: &mut Self, _, window, cx| this.close(false, window, cx));
        ColumnPicker {
            search,
            focus,
            anchor: None,
            options: Vec::new(),
            selected: Vec::new(),
            metrics: PickerMetrics::default(),
            highlight: None,
            typeahead: Typeahead::default(),
            list_scroll: ScrollHandle::new(),
            return_focus: None,
            _search_sub: search_sub,
            _focus_out: focus_out,
        }
    }

    /// The trigger that gets the focus back when the menu is dismissed (Escape, a press outside).
    pub fn set_return_focus(&mut self, trigger: Option<FocusHandle>) {
        self.return_focus = trigger;
    }

    /// The highlighted item, an index into [`Self::visible_options`].
    pub fn highlighted(&self) -> Option<usize> {
        self.highlight
    }

    /// A keyboard open: the first item takes the keyboard (reka focuses it).
    pub fn highlight_first(&mut self, cx: &mut Context<Self>) {
        self.highlight = (!self.visible_options(cx).is_empty()).then_some(0);
        self.scroll_to_highlight();
        cx.notify();
    }

    /// Escape or a press outside: the menu closes and the trigger takes the focus back.
    fn dismiss(&mut self, clear_search: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close(clear_search, window, cx);
        if let Some(trigger) = self.return_focus.clone() {
            window.focus(&trigger, cx);
        }
    }

    /// The search box comes first in the list, so item `n` is child `n + 1`.
    fn scroll_to_highlight(&self) {
        if let Some(at) = self.highlight {
            self.list_scroll.scroll_to_item(at + 1);
        }
    }

    /// The list keys of the module docs; the search box keeps the keys that edit its text.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.dismiss(false, window, cx);
            cx.stop_propagation();
            return;
        }
        if self.search.read(cx).focus_handle(cx).is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let now = Instant::now();
        let typing = self.typeahead.is_active(now);
        let visible = self.visible_options(cx);
        match key {
            "down" | "up" | "home" | "end" => {
                self.highlight = menu_step(self.highlight, visible.len(), key);
                self.scroll_to_highlight();
                cx.notify();
            }
            "enter" => self.toggle_highlighted(&visible, cx),
            "space" if !typing => self.toggle_highlighted(&visible, cx),
            _ => {
                let Some(ch) = typeahead_char(event, typing) else { return };
                let search = self.typeahead.push(&ch, now);
                if let Some(at) = typeahead_match(&visible, &search, self.highlight) {
                    self.highlight = Some(at);
                    self.scroll_to_highlight();
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    /// Enter / Space on the highlighted item: `@select.prevent` keeps the menu open.
    fn toggle_highlighted(&mut self, visible: &[String], cx: &mut Context<Self>) {
        if let Some(column) = self.highlight.and_then(|at| visible.get(at)).cloned() {
            self.toggle(&column, cx);
        }
    }

    /// ArrowDown / ArrowUp in the search box (which would move its caret) move into the list, as
    /// reka's arrow navigation focuses the next item. Home and End stay with the box.
    fn search_list_key(&mut self, key: ListKey, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !matches!(key, ListKey::Up | ListKey::Down) {
            return false;
        }
        let total = self.visible_options(cx).len();
        self.highlight = menu_step(self.highlight, total, key.as_str());
        self.scroll_to_highlight();
        window.focus(&self.focus, cx);
        cx.notify();
        true
    }

    /// Opens the menu under `anchor` (the trigger's window bounds) with the table's columns and the
    /// row's selection. The menu takes the focus, as reka's content does.
    pub fn open(
        &mut self,
        anchor: Bounds<Pixels>,
        options: Vec<String>,
        selected: Vec<String>,
        metrics: PickerMetrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.anchor = Some(anchor);
        self.options = options;
        self.selected = selected;
        self.metrics = metrics;
        self.highlight = None;
        self.typeahead = Typeahead::default();
        self.list_scroll.set_offset(Default::default());
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The row's options and selection after an edit; the menu stays where it is.
    pub fn set_items(&mut self, options: Vec<String>, selected: Vec<String>, cx: &mut Context<Self>) {
        if self.options != options || self.selected != selected {
            self.options = options;
            self.selected = selected;
            let total = self.visible_options(cx).len();
            self.highlight = self.highlight.filter(|at| *at < total);
            cx.notify();
        }
    }

    /// Closes the menu; `clear_search` is `@interactOutside="colSearch = ''"`.
    pub fn close(&mut self, clear_search: bool, window: &mut Window, cx: &mut Context<Self>) {
        if clear_search {
            self.search.update(cx, |search, cx| search.set_value("", window, cx));
        }
        if self.anchor.take().is_some() {
            cx.notify();
        }
    }

    pub fn is_open(&self) -> bool {
        self.anchor.is_some()
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    /// `filteredIndexColumnNames(selected)` (`TSE:3404-3406`): selected names that left the table first,
    /// then the table's columns, filtered by the search text.
    pub fn visible_options(&self, cx: &App) -> Vec<String> {
        filter_structure_index_column_options(&self.options, &self.selected, &self.search.read(cx).value())
    }

    /// An item's click: the owner toggles the column and pushes the new selection back.
    pub fn toggle(&mut self, column: &str, cx: &mut Context<Self>) {
        cx.emit(ColumnPickerEvent::Toggled(column.to_string()));
    }
}

impl Render for ColumnPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(anchor) = self.anchor else { return Empty.into_any_element() };
        let theme = DbxTheme::get(cx).clone();
        let m = self.metrics;
        // `w-(--reka-dropdown-menu-trigger-width)` with `min-w-44`.
        let width = (f32::from(anchor.size.width) / rem_scale(cx)).max(MENU_MIN_WIDTH);
        let search = div().px(ds(m.cell_px)).pb(ds(4.)).pt(ds(2.)).child(
            Input::new(&self.search)
                .h(ds(m.control_height))
                .px(ds(m.control_px))
                .rounded(ds(6.))
                .text_size(ds(m.font_size)),
        );
        let accent = theme.accent;
        let accent_fg = theme.accent_foreground;
        let checked_bg = with_opacity(theme.primary, 0.1);
        let highlight = self.highlight;
        let items = self.visible_options(cx).into_iter().enumerate().map(|(at, column)| {
            let checked = self.selected.contains(&column);
            let chosen = column.clone();
            // `DropdownMenuCheckboxItem`: `gap-1.5 rounded-md py-1 pr-8 pl-1.5 text-sm`, the check at `right-2`.
            h_flex()
                .id(("index-column-picker-item", at))
                .debug_selector(move || format!("index-column-picker-item-{at}"))
                .relative()
                .items_center()
                .gap(ds(6.))
                .rounded(theme.radius_md)
                .py(ds(4.))
                .pr(ds(32.))
                .pl(ds(6.))
                .text_size(ds(14.))
                .when(checked, |item| item.bg(checked_bg))
                // `focus:bg-accent focus:text-accent-foreground`: the keyboard's item.
                .when(highlight == Some(at), |item| item.bg(accent).text_color(accent_fg))
                .hover(move |style| style.bg(accent))
                .child(div().min_w_0().truncate().child(SharedString::from(column)))
                .when(checked, |item| {
                    item.child(div().absolute().right(ds(8.)).top_0().h_full().flex().items_center().child(icon(
                        IconName::Check,
                        16.,
                        theme.foreground,
                    )))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle(&chosen, cx);
                        cx.stop_propagation();
                    }),
                )
        });
        let content = v_flex()
            .id("index-column-picker-list")
            .track_focus(&self.focus)
            .track_scroll(&self.list_scroll)
            .max_h(ds(MENU_MAX_HEIGHT))
            .overflow_y_scroll()
            .child(search)
            .children(items);
        popover_layer_with(
            "index-column-picker",
            anchor,
            window.viewport_size(),
            Some(width),
            MENU_MIN_WIDTH,
            false,
            &theme,
            cx,
            |this: &mut ColumnPicker, window, cx| this.dismiss(true, window, cx),
            |this: &mut ColumnPicker, event: &KeyDownEvent, window, cx| this.key_down(event, window, cx),
            |this: &mut ColumnPicker, key, window, cx| this.search_list_key(key, window, cx),
            content,
        )
        .into_any_element()
    }
}
