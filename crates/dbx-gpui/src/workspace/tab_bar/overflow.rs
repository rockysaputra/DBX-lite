//! The strip's overflow handling: the scroll behaviour of `composables/useTabScroll.ts`, the thin
//! scrollbar (`appTabBar.css:363-430`) and the open-tabs popover
//! (`EditorGroupTabBar.vue:305-309`, `:1676-1745`).
//!
//! - The control shows only in the horizontal scroll layout, when the strip overflows
//!   (`showOverflowControl`: tabs exist, the strip scrolls, not wrap or vertical layout). The strip
//!   then keeps `2.125rem` free on its right (`.has-tab-overflow-control .app-tab-strip`) and the
//!   trailing drag region shrinks to 1 px (`tab-tail-overflow-spacer`).
//! - The button is `h-8 w-8 rounded-md border border-border/60 bg-background text-foreground/70`
//!   with a 16 px ChevronDown, in a `w-[34px]` slot at the strip's right edge.
//! - `PopoverContent align="end" w-auto min-w-56 max-w-80 gap-0 rounded-[6px] p-1`: a search input
//!   ("Search open tabs...", matching the display title or the raw title), the rows (status icon,
//!   `*`, title, read-only lock, pin, a `w-5` slot with the close X) in a `max-h-[min(70vh,28rem)]`
//!   list, and "No matching tabs" when nothing matches. A row activates its tab and closes the
//!   popover; a right click opens the tab menu.
//! - The wheel scrolls the strip horizontally (the larger of the two deltas, `onTabsWheel`); the
//!   scrollbar is a 6 px hit area with a 2 px track (foreground 8%) and thumb (foreground 30%,
//!   at least 20 px), shown while the strip is hovered or the thumb is dragged.

use crate::workspace::metrics::{ds, ds_px, ds_px_cx};
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, svg, AnyElement, Bounds, Context, Entity, FontWeight,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, ScrollEvent, ScrollHandle, Subscription, Window,
};

use super::super::editor_group::{EditorGroup, EditorGroupEvent};
use super::pill::{status_or_icon, PillModel, PILL_BUTTON_ICON};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::tabs::model::TabId;
use crate::tabs::presentation::dirty_title_style;
use crate::theme::{with_opacity, DbxTheme};

/// `.tab-overflow-control` width and the strip's reserved space (`2.125rem`).
pub const CONTROL_WIDTH: f32 = 34.;
/// `h-8 w-8`.
pub const BUTTON_SIZE: f32 = 32.;
/// `.app-tab-scrollbar` height.
pub const SCROLLBAR_HEIGHT: f32 = 6.;
/// The thumb's minimum width.
pub const THUMB_MIN: f32 = 20.;
/// `min-w-56` and `max-w-80`.
pub const POPOVER_MIN_WIDTH: f32 = 224.;
pub const POPOVER_MAX_WIDTH: f32 = 320.;

/// `maxScrollLeft > 1` (`useTabScroll.updateScrollButtons`).
pub fn has_overflow(max_scroll: f32) -> bool {
    max_scroll > 1.
}

/// `showOverflowControl` for the horizontal scroll layout.
pub fn show_control(has_overflow: bool, tab_count: usize) -> bool {
    tab_count > 0 && has_overflow
}

/// The thumb as percentages of the track: `(left, width)` (`scrollThumbLeftPercent`,
/// `scrollThumbWidthPercent`).
pub fn thumb_percent(client: f32, scroll_width: f32, scroll_left: f32) -> (f32, f32) {
    let max_scroll = (scroll_width - client).max(0.);
    let raw = if scroll_width > 0. { client / scroll_width * 100. } else { 100. };
    let width = raw.clamp(8., 100.);
    let travel = (100. - width).max(0.);
    let left = if max_scroll > 0. { scroll_left / max_scroll * travel } else { 0. };
    (left, width)
}

/// `filteredGroupTabs`: the tabs whose display title or raw title contains the trimmed query,
/// case-insensitively; every tab for an empty query. `tabs` is `(id, display title, raw title)`.
pub fn filter_tabs(query: &str, tabs: &[(TabId, String, String)]) -> Vec<TabId> {
    let query = js_trim(query).to_lowercase();
    tabs.iter()
        .filter(|(_, display, raw)| {
            query.is_empty() || display.to_lowercase().contains(&query) || raw.to_lowercase().contains(&query)
        })
        .map(|(id, _, _)| id.clone())
        .collect()
}

/// The overflow state of one group's strip.
#[derive(Default)]
pub struct Overflow {
    scroll: ScrollHandle,
    overflowing: bool,
    open: bool,
    search: Option<(Entity<InputState>, Subscription)>,
    button: Rc<Cell<Bounds<Pixels>>>,
    track: Rc<Cell<Bounds<Pixels>>>,
    strip: Rc<Cell<Bounds<Pixels>>>,
    /// The pointer's offset inside the thumb while it is dragged.
    grab: Option<f32>,
    hovered: bool,
}

impl Overflow {
    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// The control shows (the strip scrolls).
    pub fn overflowing(&self) -> bool {
        self.overflowing
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `tabOverflowSearchQuery`.
    pub fn query(&self, cx: &gpui_kit::App) -> String {
        self.search.as_ref().map(|(input, _)| input.read(cx).value().to_string()).unwrap_or_default()
    }

    pub fn search_input(&self) -> Option<&Entity<InputState>> {
        self.search.as_ref().map(|(input, _)| input)
    }
}

impl EditorGroup {
    /// Keeps the control's visibility in step with the strip (`updateScrollButtons` runs on resize
    /// and scroll): the scroll extent is known after layout, so a change repaints once more.
    pub(in crate::workspace) fn track_overflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let max = f32::from(self.overflow().scroll.max_offset().x);
        let now = has_overflow(max);
        if now != self.overflow().overflowing {
            self.overflow_mut().overflowing = now;
            if !now {
                self.overflow_mut().open = false;
            }
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    }

    /// `tabOverflowOpen` toggled by the trigger.
    fn toggle_overflow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = !self.overflow().open;
        self.set_overflow_open(open, window, cx);
    }

    fn set_overflow_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.overflow().open == open {
            return;
        }
        self.overflow_mut().open = open;
        // `watch(tabOverflowOpen)`: the query clears; opening focuses the search.
        if self.overflow().search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "tabs.searchOpenTabs")));
            let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.overflow_mut().search = Some((input, subscription));
        }
        if let Some(input) = self.overflow().search_input().cloned() {
            input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                if open {
                    input.focus(window, cx);
                }
            });
        }
        cx.notify();
    }

    /// `onTabsWheel`: the wheel moves the strip sideways by the larger delta, and the gesture is
    /// consumed at either end.
    fn wheel_strip(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let handle = self.overflow().scroll.clone();
        let max = f32::from(handle.max_offset().x);
        if !has_overflow(max) {
            return;
        }
        let delta = event.delta.pixel_delta(ds_px_cx(16., cx));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        if dy.abs() <= dx.abs() {
            // Horizontal deltas scroll natively.
            return;
        }
        let offset = handle.offset();
        // Scrolling down moves the content left (offsets run negative).
        let next = (f32::from(offset.x) + dy).clamp(-max, 0.);
        handle.set_offset(point(px(next), offset.y));
        cx.stop_propagation();
        cx.notify();
    }

    /// Drags the thumb so its left edge follows the pointer (`applyScrollbarDrag`).
    fn drag_thumb(&mut self, pointer_x: f32, cx: &mut Context<Self>) {
        let Some(grab) = self.overflow().grab else { return };
        let track = self.overflow().track.get();
        let handle = self.overflow().scroll.clone();
        let max = f32::from(handle.max_offset().x);
        let track_width = f32::from(track.size.width);
        if max <= 1. || track_width <= 0. {
            return;
        }
        let client = track_width;
        let (_, width_pct) = thumb_percent(client, client + max, 0.);
        let thumb_width = track_width * width_pct / 100.;
        let max_left = (track_width - thumb_width).max(1.);
        let left = (pointer_x - f32::from(track.origin.x) - grab).clamp(0., max_left);
        let scroll_left = left / max_left * max;
        handle.set_offset(point(px(-scroll_left), handle.offset().y));
        cx.notify();
    }

    /// `startScrollbarDrag`: a press inside the thumb keeps its offset, one outside centres the
    /// thumb on the pointer.
    fn start_thumb_drag(&mut self, pointer_x: f32, cx: &mut Context<Self>) {
        let track = self.overflow().track.get();
        let handle = self.overflow().scroll.clone();
        let max = f32::from(handle.max_offset().x);
        let track_width = f32::from(track.size.width);
        if max <= 1. || track_width <= 0. {
            return;
        }
        let (left_pct, width_pct) = thumb_percent(track_width, track_width + max, -f32::from(handle.offset().x));
        let thumb_left = track_width * left_pct / 100.;
        let thumb_width = track_width * width_pct / 100.;
        let pointer = pointer_x - f32::from(track.origin.x);
        let inside = pointer >= thumb_left && pointer <= thumb_left + thumb_width;
        self.overflow_mut().grab = Some(if inside { pointer - thumb_left } else { thumb_width / 2. });
        self.drag_thumb(pointer_x, cx);
    }

    /// The thin scrollbar over the strip's top edge; absent unless the strip scrolls.
    pub(super) fn render_scrollbar(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let overflow = self.overflow();
        // `opacity: 0; pointer-events: none` until the strip is hovered or the thumb is dragged.
        if !overflow.overflowing || !(overflow.hovered || overflow.grab.is_some()) {
            return None;
        }
        let track = overflow.track.clone();
        let handle = &overflow.scroll;
        let max = f32::from(handle.max_offset().x);
        let track_width = f32::from(overflow.track.get().size.width);
        let (left_pct, width_pct) = if track_width > 0. {
            thumb_percent(track_width, track_width + max, -f32::from(handle.offset().x))
        } else {
            (0., 100.)
        };
        let thumb_width = (track_width * width_pct / 100.).max(THUMB_MIN);
        let thumb_left = track_width * left_pct / 100.;
        Some(
            div()
                .id("tab-scrollbar")
                .debug_selector(|| "tab-scrollbar".into())
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(ds(SCROLLBAR_HEIGHT))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|group, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        group.start_thumb_drag(f32::from(event.position.x), cx);
                    }),
                )
                .child(
                    canvas(move |bounds, _, _| track.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
                // `::before`: the 2 px track.
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(ds(2.))
                        .rounded_full()
                        .bg(with_opacity(theme.foreground, 0.08)),
                )
                // `.app-tab-scrollbar__thumb`.
                .child(
                    div()
                        .debug_selector(|| "tab-scrollbar-thumb".into())
                        .absolute()
                        .top_0()
                        .left(px(thumb_left))
                        .w(px(thumb_width))
                        .h(ds(2.))
                        .rounded_full()
                        .bg(with_opacity(theme.foreground, 0.3)),
                )
                .into_any_element(),
        )
    }

    /// Registers the strip's pointer state: hover (shows the scrollbar), the thumb drag and the
    /// wheel. Returns the wrapper to put around the scroller.
    pub(super) fn strip_frame(&mut self, cx: &mut Context<Self>) -> gpui_kit::Stateful<gpui_kit::Div> {
        let strip = self.overflow().strip.clone();
        div()
            .id("tab-strip-frame")
            .relative()
            .h_full()
            .min_w_0()
            .flex_1()
            .overflow_hidden()
            .on_hover(cx.listener(|group, hovered: &bool, _, cx| {
                if group.overflow().hovered != *hovered {
                    group.overflow_mut().hovered = *hovered;
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|group, event: &MouseMoveEvent, _, cx| {
                if group.overflow().grab.is_some() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        group.drag_thumb(f32::from(event.position.x), cx);
                    } else {
                        group.overflow_mut().grab = None;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|group, _, _, cx| {
                    if group.overflow_mut().grab.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_scroll(cx.listener(|group, event: &ScrollEvent, _, cx| group.wheel_strip(event, cx)))
            .child(
                canvas(move |bounds, _, _| strip.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full(),
            )
    }

    /// The trigger and its popover (`tab-overflow-control`), when the strip overflows.
    pub(super) fn render_overflow_control(
        &mut self,
        models: &[PillModel],
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !show_control(self.overflow().overflowing, models.len()) {
            return None;
        }
        let border = with_opacity(theme.border, 0.6);
        let (foreground, hover_border) = (with_opacity(theme.foreground, 0.7), theme.border);
        let hover_foreground = theme.foreground;
        let button_bounds = self.overflow().button.clone();
        let label = t(cx, "tabs.openTabs");
        let button = div()
            .id("tab-overflow-button")
            .debug_selector(|| "tab-overflow-button".into())
            .size(ds(BUTTON_SIZE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(border)
            .bg(theme.background)
            .text_color(foreground)
            .hover(move |style| style.border_color(hover_border).text_color(hover_foreground))
            .on_click(cx.listener(|group, _, window, cx| group.toggle_overflow(window, cx)))
            .child(svg().path(IconName::ChevronDown.path()).size(ds(16.)))
            .child(
                canvas(move |bounds, _, _| button_bounds.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            );
        let button = crate::workspace::with_tooltip(button, true, label);
        let popover = self.overflow().open.then(|| self.render_popover(models, theme, window, cx));
        Some(
            h_flex()
                .debug_selector(|| "tab-overflow-control".into())
                .absolute()
                .right_0()
                .top_0()
                .h_full()
                .w(ds(CONTROL_WIDTH))
                .items_center()
                .justify_end()
                .child(button)
                .children(popover)
                .into_any_element(),
        )
    }

    fn render_popover(
        &mut self,
        models: &[PillModel],
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let anchor = self.overflow().button.get();
        let query = self.overflow().query(cx);
        let entries: Vec<(TabId, String, String)> = {
            let store = self.store().read(cx);
            models
                .iter()
                .map(|model| {
                    let raw = store.tab(&model.id).map(|tab| tab.title.clone()).unwrap_or_default();
                    (model.id.clone(), model.title.clone(), raw)
                })
                .collect()
        };
        let shown = filter_tabs(&query, &entries);
        let empty = shown.is_empty();
        let muted = theme.muted_foreground;
        let rows: Vec<AnyElement> = models
            .iter()
            .filter(|model| shown.contains(&model.id))
            .map(|model| self.render_popover_row(model, theme, cx))
            .collect();

        let search = self.overflow().search_input().cloned().map(|input| {
            // `relative border-b px-1 pb-1`, the icon at `left-3`, `Input h-8 pl-7 text-sm`.
            div()
                .relative()
                .px_1()
                .pb_1()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    svg()
                        .path(IconName::Search.path())
                        .size(ds(14.))
                        .absolute()
                        .left(ds(12.))
                        .top(ds(9.))
                        .text_color(muted),
                )
                .child(
                    div()
                        .debug_selector(|| "tab-overflow-search".into())
                        .capture_key_down(cx.listener(|group, event: &gpui_kit::KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                group.set_overflow_open(false, window, cx);
                            }
                        }))
                        .child(Input::new(&input).h(ds(32.)).pl(ds(28.)).text_size(ds(14.))),
                )
        });
        let list = div()
            .id("tab-overflow-list")
            .debug_selector(|| "tab-overflow-list".into())
            .max_h((viewport.height * 0.7).min(ds_px(448., window)))
            .overflow_y_scroll()
            .pt_1()
            .children(rows)
            .when(empty, |list| {
                list.child(
                    div()
                        .debug_selector(|| "tab-overflow-empty".into())
                        .px_2()
                        .py_4()
                        .flex()
                        .justify_center()
                        .text_size(ds(14.))
                        .line_height(ds(20.))
                        .text_color(muted)
                        .child(t(cx, "tabs.noMatchingTabs")),
                )
            });
        // Aligned to the trigger's right edge, 4 px below it (`align="end"`, `sideOffset` 4).
        let panel = div()
            .id("tab-overflow-popover")
            .debug_selector(|| "tab-overflow-popover".into())
            .absolute()
            .right(viewport.width - (anchor.origin.x + anchor.size.width))
            .top(anchor.origin.y + anchor.size.height + ds_px(4., window))
            .min_w(ds(POPOVER_MIN_WIDTH))
            .max_w(ds(POPOVER_MAX_WIDTH))
            .p_1()
            .rounded(ds(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .children(search)
            .child(list);
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id("tab-overflow-backdrop")
                    .w(viewport.width)
                    .h(viewport.height)
                    // An outside press closes the popover (reka's dismissable layer).
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|group, _, window, cx| group.set_overflow_open(false, window, cx)),
                    )
                    .child(panel),
            ),
        )
        .with_priority(2)
        .into_any_element()
    }

    /// One row of the popover.
    fn render_popover_row(&self, model: &PillModel, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let id = model.id.clone();
        let hover_bg = theme.accent;
        let hover_fg = theme.accent_foreground;
        let muted = theme.muted_foreground;
        let close_hover = with_opacity(muted, 0.2);
        let foreground = theme.foreground;
        let activate_id = id.clone();
        let menu_id = id.clone();
        let close_id = id.clone();
        let style = dirty_title_style(model.dirty);
        let marker = model.dirty.then(|| {
            div()
                .w(ds(8.))
                .h(ds(12.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(ds(13.))
                .line_height(ds(12.))
                .font_weight(FontWeight::BOLD)
                .opacity(0.9)
                .mt(ds(2.))
                .child("*")
        });
        let selector = format!("tab-overflow-row-{id}");
        h_flex()
            .id(gpui_kit::SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .group("tab-overflow-row")
            .w_full()
            .items_center()
            .gap_2()
            .px(ds(6.))
            .py(ds(6.))
            .rounded(theme.radius_md)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .cursor_pointer()
            .when(model.active, |row| row.bg(with_opacity(hover_bg, 0.7)).text_color(hover_fg))
            .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
            .on_click(cx.listener(move |group, _, window, cx| {
                cx.emit(EditorGroupEvent::Activate(activate_id.clone()));
                group.set_overflow_open(false, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |group, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    group.open_tab_menu(&menu_id, event.position, window, cx);
                }),
            )
            .child(status_or_icon(model, theme, cx))
            .child(
                h_flex().min_w_0().flex_1().items_center().gap(ds(2.)).overflow_hidden().children(marker).child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .when_some(style, |title, style| {
                            title
                                .when(style.italic, |title| title.italic())
                                .font_weight(FontWeight(style.font_weight as f32))
                        })
                        .child(model.title.clone()),
                ),
            )
            .when(model.read_only, |row| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .child(svg().path(IconName::Lock.path()).size(ds(PILL_BUTTON_ICON)).text_color(muted)),
                )
            })
            .when(model.pinned, |row| {
                row.child(
                    svg()
                        .path(IconName::Pin.path())
                        .size(ds(PILL_BUTTON_ICON))
                        .flex_shrink_0()
                        .text_color(theme.primary),
                )
            })
            .child(
                div().w(ds(20.)).flex_shrink_0().child(
                    div()
                        .id(gpui_kit::SharedString::from(format!("tab-overflow-close-{close_id}")))
                        .debug_selector({
                            let selector = format!("tab-overflow-close-{close_id}");
                            move || selector.clone()
                        })
                        .p(ds(4.))
                        .rounded(ds(4.))
                        .opacity(0.7)
                        .group_hover("tab-overflow-row", |style| style.opacity(1.))
                        .hover(move |style| style.bg(close_hover).text_color(foreground))
                        .text_color(muted)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(EditorGroupEvent::Close(vec![close_id.clone()]));
                        }))
                        .child(svg().path(IconName::X.path()).size(ds(PILL_BUTTON_ICON))),
                ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs() -> Vec<(TabId, String, String)> {
        vec![
            ("a".into(), "orders@db".into(), "orders".into()),
            ("b".into(), "Users".into(), "users_1".into()),
            ("c".into(), "query_3".into(), "query_3".into()),
        ]
    }

    #[test]
    fn overflow_threshold_and_control_visibility() {
        assert!(!has_overflow(0.));
        assert!(!has_overflow(1.));
        assert!(has_overflow(1.5));
        assert!(show_control(true, 3));
        assert!(!show_control(true, 0), "no tabs, no control");
        assert!(!show_control(false, 3));
    }

    #[test]
    fn thumb_follows_the_scroll_position() {
        // 400 visible of 1000: 40 % wide, 60 % of travel at the far end.
        assert_eq!(thumb_percent(400., 1000., 0.), (0., 40.));
        let (left, width) = thumb_percent(400., 1000., 600.);
        assert!((left - 60.).abs() < 1e-4 && (width - 40.).abs() < 1e-4);
        // A tiny ratio keeps 8 %.
        assert_eq!(thumb_percent(10., 10_000., 0.).1, 8.);
        // No overflow: full width, no travel.
        assert_eq!(thumb_percent(400., 400., 0.), (0., 100.));
    }

    #[test]
    fn filter_matches_display_title_or_raw_title_case_insensitively() {
        let tabs = tabs();
        assert_eq!(filter_tabs("", &tabs), ["a", "b", "c"]);
        assert_eq!(filter_tabs("  ORDERS ", &tabs), ["a"]);
        // The raw title matches although the display title does not.
        assert_eq!(filter_tabs("users_1", &tabs), ["b"]);
        assert_eq!(filter_tabs("@db", &tabs), ["a"]);
        assert!(filter_tabs("zzz", &tabs).is_empty());
    }
}
