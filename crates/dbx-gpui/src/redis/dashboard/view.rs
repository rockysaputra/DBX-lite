//! The Dashboard's drawing (`RedisDashboard.vue` template, `:358-529`): the header toolbar, the error
//! banner and one gpui `list()` for the cards, the search field, the section headers and the entry rows.

use std::time::Duration;

use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::{
    div, list, percentage, prelude::*, svg, Animation, AnimationExt as _, AnyElement, Context, Focusable as _,
    FontWeight, MouseButton, Rgba, SharedString, Transformation, Window,
};

use super::info::section_title_key;
pub use super::model::{DashboardEvent, Item, RedisDashboard};
use crate::connection_dialog::widgets::{button_frame, icon, ring_shadow, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

fn spinner(id: &'static str, size: f32, color: Rgba) -> impl IntoElement {
    div().flex_shrink_0().child(
        svg().path(IconName::LoaderCircle.path()).size(ds(size)).text_color(color).with_animation(
            id,
            Animation::new(Duration::from_secs(1)).repeat(),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        ),
    )
}

impl Render for RedisDashboard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let body =
            list(self.list_state().clone(), cx.processor(|this, ix, window, cx| this.render_item(ix, window, cx)))
                .flex_1()
                .min_h_0()
                .w_full();
        v_flex()
            .id("redis-dashboard")
            .size_full()
            .bg(theme.background)
            .child(self.render_toolbar(&theme, cx))
            .when_some(self.error().map(str::to_string), |root, message| root.child(error_banner(message, &theme)))
            .child(
                v_flex()
                    .id("redis-dashboard-scroll")
                    .debug_selector(|| "redis-dashboard-scroll".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(body),
            )
    }
}

fn error_banner(message: String, theme: &DbxTheme) -> impl IntoElement {
    h_flex()
        .id("redis-dashboard-error")
        .flex_shrink_0()
        .mx(ds(16.))
        .mt(ds(8.))
        .items_center()
        .gap(ds(8.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(with_opacity(theme.destructive, 0.3))
        .bg(with_opacity(theme.destructive, 0.05))
        .px(ds(12.))
        .py(ds(8.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .text_color(theme.destructive)
        .child(icon(IconName::CircleAlert, 14., theme.destructive))
        .child(div().min_w_0().child(message))
}

impl RedisDashboard {
    /// `border-b bg-muted/20 px-4 py-2`: the node select (clustered, once the nodes are known) at the left,
    /// the interval select and the refresh button at the right.
    fn render_toolbar(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let loading = self.is_loading();
        let refresh = {
            let frame = button_frame("redis-dashboard-refresh", ButtonVariant::Ghost, loading, theme).size(ds(28.));
            let tip = t(cx, "redis.dashboard.refresh");
            if loading {
                frame.child(spinner("redis-dashboard-refresh-spinner", 14., theme.foreground)).into_any_element()
            } else {
                frame
                    .child(icon(IconName::RefreshCw, 14., theme.foreground))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .into_any_element()
            }
        };
        let node_label = format!("{}:", t(cx, "redis.dashboard.node"));
        div()
            .id("redis-dashboard-toolbar")
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .px(ds(16.))
            .py(ds(8.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(ds(8.))
                    .child(h_flex().items_center().gap(ds(8.)).min_w_0().when(self.show_node_selector(), |row| {
                        row.child(
                            div()
                                .whitespace_nowrap()
                                .text_size(ds(12.))
                                .text_color(theme.muted_foreground)
                                .child(node_label),
                        )
                        .child(self.node_select().clone())
                    }))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(ds(4.))
                            .flex_shrink_0()
                            .child(self.interval_select().clone())
                            .child(refresh),
                    ),
            )
    }

    fn render_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        match self.items().get(ix).copied() {
            Some(Item::Cards) => self.render_cards(&theme, cx),
            Some(Item::Search) => self.render_search(&theme, window, cx),
            Some(Item::Loading) => h_flex()
                .id("redis-dashboard-loading")
                .w_full()
                .items_center()
                .justify_center()
                .py(ds(48.))
                .text_size(ds(12.))
                .text_color(theme.muted_foreground)
                .child(div().mr(ds(8.)).child(spinner("redis-dashboard-loading-spinner", 16., theme.muted_foreground)))
                .child(t(cx, "common.loading"))
                .into_any_element(),
            Some(Item::Empty) => {
                let key = empty_text_key(self.search());
                v_flex()
                    .id("redis-dashboard-empty")
                    .w_full()
                    .items_center()
                    .justify_center()
                    .py(ds(48.))
                    .text_size(ds(12.))
                    .text_color(theme.muted_foreground)
                    .child(div().mb(ds(8.)).child(icon(IconName::Info, 20., theme.muted_foreground)))
                    .child(t(cx, key))
                    .into_any_element()
            }
            Some(Item::Header { section }) => self.render_header(section, ix, &theme, cx),
            Some(Item::Row { section, entry }) => self.render_row(section, entry, ix, &theme, cx),
            None => div().into_any_element(),
        }
    }

    /// `grid grid-cols-6 gap-3 px-4 pt-3 pb-2`, each card `rounded-lg border bg-card p-3`.
    fn render_cards(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let cards = self.cards();
        let entries = [
            (IconName::HardDrive, "redis.dashboard.totalMemory", cards.total_memory.clone()),
            (IconName::Activity, "redis.dashboard.usedMemory", cards.used_memory.clone()),
            (IconName::Terminal, "redis.dashboard.operations", cards.operations.clone()),
            (IconName::Target, "redis.dashboard.hitRatio", cards.hit_ratio.clone()),
            (IconName::Database, "redis.dashboard.keyCount", cards.key_count.clone()),
            (IconName::Users, "redis.dashboard.clients", cards.clients.clone()),
        ];
        h_flex()
            .id("redis-dashboard-cards")
            .debug_selector(|| "redis-dashboard-cards".into())
            .w_full()
            .gap(ds(12.))
            .px(ds(16.))
            .pt(ds(12.))
            .pb(ds(8.))
            .children(entries.into_iter().enumerate().map(|(at, (glyph, label, value))| {
                let tip: SharedString = value.clone().into();
                v_flex()
                    .id(("redis-dashboard-card", at))
                    .flex_1()
                    .min_w_0()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.card)
                    .p(ds(12.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(ds(6.))
                            .mb(ds(4.))
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .text_color(theme.muted_foreground)
                            .child(icon(glyph, 14., theme.muted_foreground))
                            .child(t(cx, label)),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .font_family(self.value_font(cx))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(ds(20.))
                            .line_height(ds(28.))
                            .text_color(theme.foreground)
                            .child(value),
                    )
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            }))
            .into_any_element()
    }

    /// `px-4 pb-2` around `relative` + `Search` + `Input h-8 pl-7 text-xs`.
    fn render_search(&self, theme: &DbxTheme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = self.search_input().clone();
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let ring = with_opacity(theme.primary, 0.2);
        div()
            .id("redis-dashboard-search-row")
            .w_full()
            .px(ds(16.))
            .pb(ds(8.))
            .child(
                div()
                    .id("redis-dashboard-search")
                    .relative()
                    .w_full()
                    .h(ds(32.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(if focused {
                        with_opacity(theme.primary, 0.6)
                    } else {
                        with_opacity(theme.border, 0.7)
                    })
                    .bg(theme.background)
                    .overflow_hidden()
                    .map(|field| if focused { field.shadow(ring_shadow(ring, cx)) } else { field.shadow_sm() })
                    .child(div().absolute().left(ds(10.)).top(ds(8.)).child(icon(
                        IconName::Search,
                        14.,
                        theme.muted_foreground,
                    )))
                    .child(
                        Input::new(&input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .h(ds(30.))
                            .pl(ds(28.))
                            .text_size(ds(12.)),
                    ),
            )
            .into_any_element()
    }

    /// `rounded-lg border`, `bg-muted/60` when expanded; the header button: chevron, title, count.
    fn render_header(&self, section: usize, ix: usize, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(info) = self.filtered().get(section) else { return div().into_any_element() };
        let name = info.name.clone();
        let collapsed = self.is_collapsed(&name);
        let title: SharedString = match section_title_key(&name) {
            Some(key) => t(cx, key),
            None => name.clone().into(),
        };
        let chevron = if collapsed { IconName::ChevronRight } else { IconName::ChevronDown };
        let toggled = name.clone();
        div()
            .id(("redis-dashboard-section", ix))
            .w_full()
            .px(ds(16.))
            .when(section > 0, |wrap| wrap.pt(ds(4.)))
            .when(section + 1 == self.filtered().len() && collapsed, |wrap| wrap.pb(ds(16.)))
            .child(
                div()
                    .border_1()
                    .border_color(theme.border)
                    .rounded_tl(theme.radius_lg)
                    .rounded_tr(theme.radius_lg)
                    .when(collapsed, |card| card.rounded_bl(theme.radius_lg).rounded_br(theme.radius_lg))
                    .when(!collapsed, |card| card.bg(with_opacity(theme.muted, 0.6)))
                    .child(
                        h_flex()
                            .id(("redis-dashboard-section-toggle", ix))
                            .debug_selector(move || format!("redis-dashboard-section-toggle-{ix}"))
                            .w_full()
                            .items_center()
                            .gap(ds(8.))
                            .px(ds(12.))
                            .py(ds(8.))
                            .cursor_pointer()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .hover(|style| style.bg(with_opacity(theme.muted, 0.5)))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_section(&toggled, cx)))
                            .child(icon(chevron, 14., theme.muted_foreground))
                            .child(title)
                            .child(
                                div()
                                    .ml_auto()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(theme.muted_foreground)
                                    .child(info.entries.len().to_string()),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// One `<tr>`: two `w-1/2` cells with `border-b`, the key muted, the value in the editor face; a right
    /// click copies the cell (`RD:335-355`, no menu).
    fn render_row(
        &self,
        section: usize,
        entry: usize,
        ix: usize,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(info) = self.filtered().get(section) else { return div().into_any_element() };
        let Some(item) = info.entries.get(entry) else { return div().into_any_element() };
        let last = entry + 1 == info.entries.len();
        let last_section = section + 1 == self.filtered().len();
        let (key, value) = (item.key.clone(), item.value.clone());
        let (copy_key, copy_value) = (key.clone(), value.clone());
        let cell = |id: &'static str| {
            div()
                .id((id, ix))
                .debug_selector(move || format!("{id}-{ix}"))
                .flex_1()
                .min_w_0()
                .px(ds(12.))
                .py(ds(6.))
                .border_b_1()
                .border_color(theme.border)
                .whitespace_normal()
                .text_size(ds(12.))
                .line_height(ds(16.))
        };
        let row = h_flex()
            .id(("redis-dashboard-row", ix))
            .w_full()
            .items_stretch()
            .hover(|style| style.bg(with_opacity(theme.muted, 0.2)))
            .child(
                cell("redis-dashboard-key")
                    .border_r_1()
                    .text_color(theme.muted_foreground)
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| this.copy_text(copy_key.clone(), cx)),
                    )
                    .child(key),
            )
            .child(
                cell("redis-dashboard-value")
                    .font_family(self.value_font(cx))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| this.copy_text(copy_value.clone(), cx)),
                    )
                    .child(value),
            );
        // The section card: the body sits under the header's `border-t`, the sides are the card's border.
        let first = entry == 0;
        div()
            .id(("redis-dashboard-row-wrap", ix))
            .w_full()
            .px(ds(16.))
            .when(last && last_section, |wrap| wrap.pb(ds(16.)))
            .child(
                div()
                    .border_l_1()
                    .border_r_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.6))
                    .when(first, |body| body.border_t_1())
                    .when(last, |body| {
                        body.border_b_1().rounded_bl(theme.radius_lg).rounded_br(theme.radius_lg).overflow_hidden()
                    })
                    .child(row),
            )
            .into_any_element()
    }
}

/// `noMatchingIndicators` with a search, `noDataAvailable` without (`RD:521-526`).
pub fn empty_text_key(search: &str) -> &'static str {
    if search.is_empty() {
        "redis.dashboard.noDataAvailable"
    } else {
        "redis.dashboard.noMatchingIndicators"
    }
}
