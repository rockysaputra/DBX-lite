//! `ResultSetNavigator.vue`: one chip per tabular result and the "All results" popover.

use crate::workspace::metrics::{ds, ds_px_cx};
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::Focusable as _;
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, Anchor, AnyElement, Bounds, Context, Entity, FontWeight, KeyDownEvent,
    MouseDownEvent, Pixels, SharedString, Subscription, Window,
};

use super::views::vue_button;
use super::{bounds_probe, icon, ResultPane, Snapshot, Variant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::results::{OutputView, TabularItem};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::capture_list_keys;
use crate::workspace::with_tooltip;

/// `filteredItems` (`ResultSetNavigator.vue:21-26`): positions in `items` that match `query`.
///
/// A blank query keeps everything. A number is an exact result ordinal, not a substring of every
/// statement. Otherwise the label, title, source statement or "Result n" must contain the text.
/// `statements[i]` is the source statement of `items[i]`.
pub fn filter_items(
    items: &[TabularItem],
    statements: &[Option<String>],
    query: &str,
    result_n: impl Fn(usize) -> String,
) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..items.len()).collect();
    }
    if query.chars().all(|c| c.is_ascii_digit()) {
        let wanted = query.parse::<usize>().ok();
        return items.iter().enumerate().filter(|(_, item)| Some(item.n) == wanted).map(|(i, _)| i).collect();
    }
    items
        .iter()
        .enumerate()
        .filter(|(i, item)| {
            [item.label.clone(), item.title.clone(), statements.get(*i).cloned().flatten(), Some(result_n(item.n))]
                .into_iter()
                .flatten()
                .any(|value| value.to_lowercase().contains(&query))
        })
        .map(|(i, _)| i)
        .collect()
}

/// Where a key moves the highlight in the popover list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMove {
    /// Back to the search box.
    Search,
    Row(usize),
}

/// `onSearchKeydown` / `onListKeydown`: `focused` is the highlighted row (`None` while the search
/// box has the focus). ArrowDown/ArrowUp from the search box go to the first/last row; in the list
/// ArrowUp on the first row returns to the search box, and ArrowDown/ArrowUp/Home/End move within it.
pub fn next_list_index(key: &str, focused: Option<usize>, len: usize) -> Option<ListMove> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    match (focused, key) {
        (None, "down") => Some(ListMove::Row(0)),
        (None, "up") => Some(ListMove::Row(last)),
        (Some(0), "up") => Some(ListMove::Search),
        (Some(i), "down") => Some(ListMove::Row((i + 1).min(last))),
        (Some(i), "up") => Some(ListMove::Row(i.saturating_sub(1))),
        (Some(_), "home") => Some(ListMove::Row(0)),
        (Some(_), "end") => Some(ListMove::Row(last)),
        _ => None,
    }
}

pub(super) struct NavigatorState {
    pub open: bool,
    pub search: Entity<InputState>,
    /// The row highlighted by the keyboard; `None` while the search box has the focus.
    pub focused: Option<usize>,
    pub button: Rc<Cell<Bounds<Pixels>>>,
    _subscription: Subscription,
}

impl NavigatorState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<ResultPane>) -> Self {
        let placeholder = t(cx, "tabs.searchResults");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.nav.focused = None;
                cx.notify();
            }
        });
        Self { open: false, search, focused: None, button: Rc::default(), _subscription: subscription }
    }
}

impl ResultPane {
    /// The text in the "All results" search box.
    pub fn search_text(&self, cx: &gpui_kit::App) -> String {
        self.nav.search.read(cx).value().to_string()
    }

    /// Whether the "All results" popover is open.
    pub fn all_results_open(&self) -> bool {
        self.nav.open
    }

    /// Opens or closes the popover (`v-model:open`); the search resets on every change (`watch(open)`).
    pub fn set_all_results_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.nav.open = open;
        self.nav.focused = None;
        self.nav.search.update(cx, |input, cx| input.set_value("", window, cx));
        if open {
            let handle = self.nav.search.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Positions (in the tabular items) that the current search keeps.
    fn filtered_positions(&self, snap: &Snapshot, cx: &mut Context<Self>) -> Vec<usize> {
        let statements: Vec<Option<String>> = {
            let model = self.model.read(cx);
            let sets = model.results().displayed().map(|displayed| displayed.sets.as_slice()).unwrap_or(&[]);
            snap.items.iter().map(|item| sets.get(item.index).and_then(|set| set.source_statement.clone())).collect()
        };
        let query = self.search_text(cx);
        filter_items(&snap.items, &statements, &query, |n| {
            t_args(cx, "tabs.resultN", &[("n", &n.to_string())]).to_string()
        })
    }

    /// A row of the popover (or a chip) was chosen: select it and close.
    fn pick_item(&mut self, item_index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.select_result_item(item_index, cx);
        self.set_all_results_open(false, window, cx);
    }

    /// A key in the popover (the search box keeps the focus; `focused` is the highlighted row).
    pub(super) fn popover_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let snap = Snapshot::take(self.model.read(cx));
        let snap = &snap;
        let rows = self.filtered_positions(snap, cx);
        if key == "escape" {
            self.set_all_results_open(false, window, cx);
            return true;
        }
        if key == "enter" {
            let row = self.nav.focused.unwrap_or(0);
            if let Some(position) = rows.get(row) {
                let index = snap.items[*position].index;
                self.pick_item(index, window, cx);
            }
            return true;
        }
        match next_list_index(key, self.nav.focused, rows.len()) {
            Some(ListMove::Search) => {
                self.nav.focused = None;
                let handle = self.nav.search.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            Some(ListMove::Row(row)) => self.nav.focused = Some(row),
            None => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn render_navigator(
        &mut self,
        snap: &Snapshot,
        theme: &DbxTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chips_active = snap.view == OutputView::Result;
        let chips: Vec<_> = snap
            .items
            .iter()
            .map(|item| {
                let n = item.n;
                let index = item.index;
                let active = chips_active && snap.active_index == index;
                let fallback = t_args(cx, "tabs.resultN", &[("n", &n.to_string())]);
                let text: SharedString = item
                    .display_label
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| item.label.clone().filter(|s| !s.is_empty()))
                    .map(SharedString::from)
                    .unwrap_or_else(|| fallback.clone());
                let tooltip: SharedString = item
                    .label
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| item.title.clone().filter(|s| !s.is_empty()))
                    .map(SharedString::from)
                    .unwrap_or(fallback);
                let button = vue_button(
                    format!("result-set-chip-{n}"),
                    if active { Variant::Default } else { Variant::Ghost },
                    true,
                    theme,
                )
                .debug_selector(move || format!("result-set-chip-{n}"))
                .h(ds(24.))
                .max_w(ds(192.))
                .px_2()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .on_click(cx.listener(move |this, _, _, cx| this.select_result_item(index, cx)))
                .child(div().truncate().child(text));
                with_tooltip(button, true, tooltip)
            })
            .collect();

        let all = (snap.items.len() > 1).then(|| self.render_all_results(snap, theme, cx));

        h_flex()
            .id("result-sets")
            .min_w_0()
            .flex_1()
            .h_full()
            .items_center()
            .gap_1()
            .overflow_hidden()
            .child(
                h_flex()
                    .id("result-set-scroll")
                    .debug_selector(|| "result-set-scroll".into())
                    .min_w_0()
                    .flex_1()
                    .h_full()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .overflow_x_scroll()
                    .children(chips),
            )
            .children(all)
            .into_any_element()
    }

    fn render_all_results(&mut self, snap: &Snapshot, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let label = t_args(cx, "tabs.allResults", &[("count", &snap.items.len().to_string())]);
        let trigger = vue_button("result-all-results", Variant::Ghost, true, theme)
            .debug_selector(|| "result-all-results".into())
            .relative()
            .h(ds(24.))
            .px_2()
            .gap_1()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .on_click(cx.listener(|this, _, window, cx| {
                let open = !this.nav.open;
                this.set_all_results_open(open, window, cx);
            }))
            .child(bounds_probe(&self.nav.button))
            .child(label.clone())
            .child(icon(IconName::ChevronDown, 14., theme.foreground));
        let trigger = with_tooltip(trigger, true, label);

        let panel = self.nav.open.then(|| {
            let anchor = self.nav.button.get();
            let positions = self.filtered_positions(snap, cx);
            let focused = self.nav.focused;
            let snap_items = snap.items.clone();
            let rows = positions.iter().enumerate().map(|(row, position)| {
                let item = &snap_items[*position];
                let index = item.index;
                let active = chips_active_for(snap) && snap.active_index == index;
                let title = item.title.clone().filter(|s| !s.is_empty());
                let heading = {
                    let base = t_args(cx, "tabs.resultN", &[("n", &item.n.to_string())]).to_string();
                    match item.label.clone().filter(|s| !s.is_empty()) {
                        Some(label) => format!("{base} \u{b7} {label}"),
                        None => base,
                    }
                };
                let n = item.n;
                h_flex()
                    .id(("result-all-row", row))
                    .debug_selector(move || format!("result-all-row-{n}"))
                    .w_full()
                    .gap_2()
                    .px_2()
                    .py(ds(6.))
                    .items_center()
                    .rounded(ds(4.))
                    .text_xs()
                    .text_left()
                    .cursor_pointer()
                    .when(focused == Some(row), |row| row.bg(theme.accent))
                    .hover(|s| s.bg(theme.accent))
                    .on_click(cx.listener(move |this, _, window, cx| this.pick_item(index, window, cx)))
                    .child(
                        div()
                            .size(ds(14.))
                            .flex_shrink_0()
                            .children(active.then(|| icon(IconName::Check, 14., theme.foreground))),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(heading))
                            .children(
                                title.map(|title| div().truncate().text_color(theme.muted_foreground).child(title)),
                            ),
                    )
            });
            let empty = positions.is_empty().then(|| {
                div()
                    .p_4()
                    .text_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "tabs.noMatchingResults"))
            });
            let button_bounds = self.nav.button.clone();
            deferred(
                anchored()
                    .position(point(anchor.right(), anchor.bottom() + ds_px_cx(4., cx)))
                    .anchor(Anchor::TopRight)
                    .snap_to_window_with_margin(ds_px_cx(8., cx))
                    .child(
                        // Up, Down, Home and End would end in the focused search Input
                        // (`capture_list_keys`); Enter and Escape propagate to `on_key_down`.
                        capture_list_keys(v_flex().id("result-all-popover"), cx, |this: &mut Self, key, window, cx| {
                            this.popover_key(key.as_str(), window, cx)
                        })
                        .debug_selector(|| "result-all-popover".into())
                        .occlude()
                        .w(ds(384.))
                        .max_w_full()
                        .gap_1()
                        .p_1()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(with_opacity(theme.foreground, 0.10))
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .shadow_md()
                        .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if !button_bounds.get().contains(&event.position) {
                                this.set_all_results_open(false, window, cx);
                            }
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if this.popover_key(event.keystroke.key.as_str(), window, cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .child(
                            div()
                                .m_1()
                                .flex_shrink_0()
                                .rounded(theme.radius_md)
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .px_2()
                                .child(Input::new(&self.nav.search).appearance(false).bordered(false)),
                        )
                        .child(
                            v_flex()
                                .id("result-all-list")
                                .min_h_0()
                                .max_h(ds(288.))
                                .overflow_y_scroll()
                                .children(rows)
                                .children(empty),
                        ),
                    ),
            )
            .with_priority(1)
        });

        div().relative().flex_shrink_0().child(trigger).children(panel).into_any_element()
    }
}

fn chips_active_for(snap: &Snapshot) -> bool {
    snap.view == OutputView::Result
}
