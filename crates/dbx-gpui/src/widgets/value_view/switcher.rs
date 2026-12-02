//! The View row of `RedisValueViewer.vue` (RVV:2842-2862): `h-9 border-b px-4 text-xs`, a `View` label,
//! one ghost button per value view (active: `bg-background shadow-sm`, disabled when it cannot render),
//! a spacer, then the Raw / Decoded chip for the JSON view.
//!
//! The switcher is controlled: it draws what the host last gave [`ValueSwitcher::set_state`] and emits
//! the click; the host stores the choice and calls `set_state` again.

use std::collections::HashSet;

use gpui_kit::component::h_flex;
use gpui_kit::{
    div, prelude::*, App, ClickEvent, Context, EventEmitter, FontWeight, IntoElement, Render, SharedString, Window,
};

use super::model::{ValueDetail, ValueView, VALUE_VIEW_DISPLAY_ORDER};
use crate::i18n::t;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// The Raw / Decoded chip (`redisJsonDecoded`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonTextMode {
    Raw,
    Decoded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueSwitcherEvent {
    ViewChanged(ValueView),
    JsonModeChanged(JsonTextMode),
}

impl EventEmitter<ValueSwitcherEvent> for ValueSwitcher {}

pub struct ValueSwitcher {
    /// `REDIS_VALUE_FORMAT_DISPLAY_ORDER`, always the whole row.
    views: Vec<ValueView>,
    active: ValueView,
    enabled: HashSet<ValueView>,
    raw_label: &'static str,
    show_json_mode: bool,
    json_mode: JsonTextMode,
}

impl ValueSwitcher {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        ValueSwitcher {
            views: VALUE_VIEW_DISPLAY_ORDER.to_vec(),
            active: ValueView::Utf8,
            enabled: HashSet::new(),
            raw_label: "",
            show_json_mode: false,
            json_mode: JsonTextMode::Raw,
        }
    }

    /// One call from the host whenever the detail or the choice changes. A view is enabled when the
    /// detail can render it (`canRenderStringValueView`, RVV:2851): every text view of a binary blob
    /// stays live, only the JSON-derived views need JSON.
    pub fn set_state(
        &mut self,
        detail: &ValueDetail,
        active: ValueView,
        show_json_mode: bool,
        json_mode: JsonTextMode,
        cx: &mut Context<Self>,
    ) {
        self.enabled = self.views.iter().copied().filter(|view| detail.can_render(*view)).collect();
        self.raw_label = detail.raw_label;
        self.active = active;
        self.show_json_mode = show_json_mode;
        self.json_mode = json_mode;
        cx.notify();
    }

    /// Overrides which buttons are enabled (P5.3: a codec-decoded text offers other views than the raw
    /// detail, `RVV:1429-1443`). Kept until the next `set_state`.
    pub fn set_enabled(&mut self, enabled: impl IntoIterator<Item = ValueView>, cx: &mut Context<Self>) {
        self.enabled = enabled.into_iter().collect();
        cx.notify();
    }

    /// `redisFormatLabel` (RVV:1374-1396). Every view of the closed enum has a label of its own; Vue's
    /// `rawLabel || t("redis.rawContent")` default is for a format outside the nine.
    pub fn label(view: ValueView, _raw_label: &str, cx: &App) -> String {
        match view {
            ValueView::Utf8 => "UTF-8".to_owned(),
            ValueView::Ascii => "ASCII".to_owned(),
            ValueView::Binary => "Binary".to_owned(),
            ValueView::Json => t(cx, "redis.jsonView").to_string(),
            ValueView::UnicodeJson => t(cx, "redis.unicodeJsonView").to_string(),
            ValueView::Yaml => "YAML".to_owned(),
            ValueView::Xml => "XML".to_owned(),
            ValueView::Hex => t(cx, "grid.hexViewerHex").to_string(),
            ValueView::Base64 => "Base64".to_owned(),
        }
    }

    /// `(view, enabled, active)` for the nine buttons, in display order: what `render` draws.
    pub fn buttons(&self) -> Vec<(ValueView, bool, bool)> {
        self.views.iter().map(|view| (*view, self.enabled.contains(view), *view == self.active)).collect()
    }

    pub fn active(&self) -> ValueView {
        self.active
    }

    /// Whether the Raw / Decoded chip is drawn.
    pub fn json_mode_shown(&self) -> bool {
        self.show_json_mode
    }

    pub fn json_mode(&self) -> JsonTextMode {
        self.json_mode
    }

    fn pick_view(&mut self, view: ValueView, cx: &mut Context<Self>) {
        if self.enabled.contains(&view) {
            cx.emit(ValueSwitcherEvent::ViewChanged(view));
        }
    }
}

/// `ghost sm h-6 rounded-[5px] px-2 text-xs`, plus `bg-background shadow-sm` when active. Ghost hover is
/// the one `.hover()` on the element; a disabled button is `opacity-50` and takes no click.
fn pill(
    id: SharedString,
    label: SharedString,
    active: bool,
    enabled: bool,
    theme: &DbxTheme,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let hover = theme.muted;
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(ds(24.))
        .px(ds(8.))
        .rounded(ds(5.))
        .whitespace_nowrap()
        .text_size(ds(12.))
        .line_height(ds(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.foreground)
        .when(active, |this| this.bg(theme.background).shadow_sm())
        .when(enabled, |this| this.cursor_pointer().hover(move |style| style.bg(hover)))
        .when(!enabled, |this| this.opacity(0.5))
        .child(label)
}

impl Render for ValueSwitcher {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let radius = theme.radius_md;
        let pills: Vec<_> = self
            .buttons()
            .into_iter()
            .map(|(view, enabled, active)| {
                let label = Self::label(view, self.raw_label, cx);
                let this = pill(format!("value-view-{}", view.id()).into(), label.into(), active, enabled, &theme);
                if enabled {
                    this.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.pick_view(view, cx)))
                        .into_any_element()
                } else {
                    this.into_any_element()
                }
            })
            .collect();
        let chip = self.show_json_mode.then(|| {
            let mode = |id: &'static str, key: &str, value: JsonTextMode, cx: &mut Context<Self>| {
                pill(id.into(), t(cx, key), self.json_mode == value, true, &theme).on_click(
                    cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(ValueSwitcherEvent::JsonModeChanged(value))),
                )
            };
            h_flex()
                .debug_selector(|| "value-json-mode".into())
                .flex_shrink_0()
                .overflow_hidden()
                .rounded(radius)
                .border_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.2))
                .p(ds(2.))
                .child(mode("value-json-mode-raw", "redis.jsonViewRaw", JsonTextMode::Raw, cx))
                .child(mode("value-json-mode-decoded", "redis.jsonViewDecoded", JsonTextMode::Decoded, cx))
        });
        h_flex()
            .id("value-switcher")
            .debug_selector(|| "value-switcher".into())
            .w_full()
            .h(ds(36.))
            .flex_shrink_0()
            .items_center()
            .gap(ds(8.))
            .px(ds(16.))
            .border_b_1()
            .border_color(theme.border)
            .text_size(ds(12.))
            .line_height(ds(16.))
            .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(t(cx, "redis.viewRowLabel")))
            // `RedisHorizontalScrollbar`: `flex: 1 1 auto; min-width: 0` around a bordered, scrolling
            // pill strip (`flex max-w-full overflow-x-auto rounded-md border bg-muted/20 p-0.5`).
            .child(
                h_flex()
                    .id("value-switcher-strip")
                    .debug_selector(|| "value-switcher-strip".into())
                    .flex_auto()
                    .min_w_0()
                    .max_w_full()
                    .overflow_x_scroll()
                    .rounded(radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .p(ds(2.))
                    .children(pills),
            )
            .child(div().flex_1())
            .children(chip)
    }
}
