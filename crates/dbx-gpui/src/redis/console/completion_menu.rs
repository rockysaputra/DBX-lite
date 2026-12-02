//! The console's completion menu (P5.4 Task 3, `RKB:2605-2746` and the markup at `:3516-3548`): the pure state
//! (items, one selected pointer, loading flags), the accept arithmetic (`commandCompletionInsertion`) and the menu
//! drawn above the input (`#20262f`, border `white/15`, rows `px-3 py-1.5 text-xs`, selected `#2b3440`, at most
//! `ds(240)` tall, a spinner row while docs or keys load).

use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, percentage, prelude::*, svg, Animation, AnimationExt as _, AnyElement, Context, MouseButton, ScrollHandle,
    Transformation,
};

use super::palette;
use super::view::RedisConsole;
use crate::icons::IconName;
use crate::redis::completion::{
    byte_to_char, char_to_byte, completion_context, CompletionIndex, ContextMode, RedisCompletionItem,
};
use crate::redis::safety::is_js_space;
use crate::workspace::metrics::ds;

/// `commandCompletionItems`, `commandCompletionSelectedIndex`, `commandCompletionLoading` and
/// `commandDocumentationLoading`.
#[derive(Clone, Default)]
pub struct MenuState {
    pub items: Vec<RedisCompletionItem>,
    pub selected: usize,
    /// Key names are loading (`commandCompletionLoading`).
    pub loading: bool,
    /// The command docs are loading (`commandDocumentationLoading`).
    pub docs_loading: bool,
}

impl std::fmt::Debug for MenuState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuState")
            .field("items", &self.items.len())
            .field("selected", &self.selected)
            .field("loading", &self.loading)
            .field("docs_loading", &self.docs_loading)
            .finish()
    }
}

impl MenuState {
    /// `commandCompletionOpen`.
    pub fn is_open(&self) -> bool {
        self.docs_loading || self.loading || !self.items.is_empty()
    }

    /// `dismissCommandCompletions`' state: no items, selection 0, not loading keys. The docs flag is the docs request's.
    pub fn dismiss(&mut self) {
        self.items.clear();
        self.selected = 0;
        self.loading = false;
    }

    pub fn selected_item(&self) -> Option<&RedisCompletionItem> {
        self.items.get(self.selected)
    }

    /// `moveCommandCompletionSelection`: clamped (no wrap). False when there are no items (the key then falls
    /// through to the history recall).
    pub fn move_selection(&mut self, direction: isize) -> bool {
        let count = self.items.len();
        if count == 0 {
            return false;
        }
        self.selected = (self.selected as isize + direction).clamp(0, count as isize - 1) as usize;
        true
    }
}

/// What an accept does to the input text (`commandCompletionInsertion`); `from` and `to` are byte offsets.
#[derive(Clone, PartialEq, Eq)]
pub struct Insertion {
    pub text: String,
    pub from: usize,
    pub to: usize,
    pub insert: String,
    pub replacement: String,
    pub append_space: bool,
    pub command_head: bool,
}

/// `text` is the whole typed command: lengths and offsets only.
impl std::fmt::Debug for Insertion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Insertion")
            .field("text_len", &self.text.len())
            .field("from", &self.from)
            .field("to", &self.to)
            .field("insert_len", &self.insert.len())
            .field("replacement_len", &self.replacement.len())
            .field("append_space", &self.append_space)
            .field("command_head", &self.command_head)
            .finish()
    }
}

/// `commandCompletionInsertion`: the context of `sel_start` (byte offsets, as the input reports them) decides where
/// the completion starts; the selection end is where it stops. A command head gets a space unless a documented
/// example is inserted (it already ends at its last argument); an argument keyword (`append_space`) gets one too.
pub fn insertion_for(
    text: &str,
    sel_start: usize,
    sel_end: usize,
    item: &RedisCompletionItem,
    index: &CompletionIndex,
) -> Insertion {
    let context = completion_context(text, byte_to_char(text, sel_start), index);
    let from = char_to_byte(text, context.from);
    let to = sel_end.min(text.len());
    let insert = item.apply.clone().unwrap_or_else(|| item.label.clone());
    let command_head = matches!(context.mode, ContextMode::Command | ContextMode::Subcommand);
    let blank_follows = text[to..].chars().next().is_some_and(is_js_space);
    let append_space = (command_head || item.append_space) && !blank_follows;
    let has_example = command_head && item.apply.as_deref().is_some_and(|apply| apply != item.label);
    let append_space = append_space && !has_example;
    let replacement = if append_space { format!("{insert} ") } else { insert.clone() };
    Insertion { text: text.to_string(), from, to, insert, replacement, append_space, command_head }
}

impl Insertion {
    /// The text after the accept.
    pub fn result(&self) -> String {
        format!(
            "{}{}{}",
            &self.text[..self.from.min(self.text.len())],
            self.replacement,
            &self.text[self.to.max(self.from).min(self.text.len())..]
        )
    }

    /// The caret after the accept (`from + replacement.length`).
    pub fn caret(&self) -> usize {
        self.from + self.replacement.len()
    }
}

/// `selectedCompletionMatchesInput`: the selected item is already what the input holds (case-insensitive for a
/// command head), so Enter executes instead of completing a second time.
pub fn selected_matches_input(ins: &Insertion) -> bool {
    let current = ins.text.get(ins.from..ins.to.max(ins.from)).unwrap_or_default();
    if ins.command_head {
        current.to_uppercase() == ins.insert.to_uppercase()
    } else {
        current == ins.insert
    }
}

fn spinner_row() -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_center()
        .px(ds(12.))
        .py(ds(8.))
        .debug_selector(|| "redis-console-menu-loading".into())
        .child(
            svg()
                .path(IconName::LoaderCircle.path())
                .size(ds(14.))
                .flex_none()
                .text_color(palette::muted())
                .with_animation(
                    "redis-console-menu-spinner",
                    Animation::new(Duration::from_secs(1)).repeat(),
                    |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
                ),
        )
        .into_any_element()
}

/// The menu above the input, or `None` while closed. `scroll` follows the selected row.
pub fn render_menu(menu: &MenuState, scroll: &ScrollHandle, cx: &mut Context<RedisConsole>) -> Option<AnyElement> {
    if !menu.is_open() {
        return None;
    }
    let body = if menu.docs_loading || menu.loading {
        spinner_row()
    } else {
        let rows = menu.items.iter().enumerate().map(|(index, item)| {
            let selected = index == menu.selected;
            let show_apply = item.apply.as_deref().filter(|apply| *apply != item.label).map(str::to_string);
            h_flex()
                .id(("redis-console-menu-row", index))
                .debug_selector(move || format!("redis-console-menu-row-{index}"))
                .w_full()
                .items_center()
                .gap(ds(12.))
                .px(ds(12.))
                .py(ds(6.))
                .text_size(ds(12.))
                .text_color(if selected { palette::selected_text() } else { palette::text() })
                .when(selected, |row| row.bg(palette::menu_selected()))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.select_completion(index, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.accept_completion(index, window, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div().truncate().font_family(cx.theme().mono_font_family.clone()).child(item.label.clone()),
                        )
                        .children(item.summary.clone().map(|summary| {
                            div().truncate().text_size(ds(11.)).text_color(palette::muted()).child(summary)
                        }))
                        .children(show_apply.map(|apply| {
                            div().truncate().text_size(ds(11.)).text_color(palette::placeholder()).child(apply)
                        })),
                )
                .children(
                    item.detail
                        .clone()
                        .filter(|detail| !detail.is_empty())
                        .map(|detail| div().flex_none().text_color(palette::muted()).child(detail)),
                )
                .into_any_element()
        });
        div()
            .id("redis-console-menu-list")
            .max_h(ds(240.))
            .overflow_y_scroll()
            .track_scroll(scroll)
            .children(rows)
            .into_any_element()
    };
    Some(
        v_flex()
            .id("redis-console-menu")
            .debug_selector(|| "redis-console-menu".into())
            // Vue's `z-20` layer blocks the transcript under it: no copy menu from a right click on a row, no wheel.
            .occlude()
            .absolute()
            .bottom_full()
            .mb(ds(8.))
            .left_0()
            .w_full()
            .py(ds(4.))
            .overflow_hidden()
            .rounded(ds(6.))
            .border_1()
            .border_color(palette::menu_border())
            .bg(palette::menu_background())
            .shadow_xl()
            .child(body)
            .into_any_element(),
    )
}
