//! "Convert to Delimited List" (`components/editor/DelimitedListDialog.vue`).
//!
//! `DialogContent sm:max-w-[620px]`: the title with a `List` icon, a two-column grid of six fields
//! (column delimiter, result delimiter, quote character, wrap column, prefix, suffix; `h-8
//! font-mono text-xs` inputs), the preview (`max-h-48 rounded-md bg-muted px-3 py-2 font-mono
//! text-xs whitespace-pre`) and the footer: Cancel, Copy (disabled without a preview) and Confirm.
//! Every field persists on change (`dbx:delimited-list-settings`).

use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, ClipboardItem, Context, Entity, EventEmitter, FontWeight, SharedString, Subscription, Window,
};
use serde_json::Value;

use super::commands::delimited_list::{build_delimited_list, preview, DelimitedListSettings, STORAGE_KEY};
use crate::connection_dialog::widgets::{icon, text_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::SettingsStore;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;
use crate::workspace::title_bar::Toast;

/// `sm:max-w-[620px]`.
pub const DIALOG_WIDTH: f32 = 620.;
/// `toast(t("grid.copied"))` keeps the default duration of `useToast`.
const COPIED_TOAST_MS: u64 = 2_000;
/// `toast(.., 5000)`.
const FAILURE_TOAST_MS: u64 = 5_000;

/// What the dialog decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelimitedListEvent {
    /// Confirm: the built list replaces the selection.
    Confirm(String),
    /// Cancel, Escape or an outside press.
    Cancel,
}

impl EventEmitter<DelimitedListEvent> for DelimitedListDialog {}

pub struct DelimitedListDialog {
    selected_text: String,
    column_delimiter: Entity<InputState>,
    result_delimiter: Entity<InputState>,
    quote_char: Entity<InputState>,
    wrap_column: Entity<InputState>,
    prefix_text: Entity<InputState>,
    suffix_text: Entity<InputState>,
    /// A button closed the dialog: the release is not a dismissal.
    pub decided: bool,
    _subscriptions: Vec<Subscription>,
}

impl DelimitedListDialog {
    /// The settings stored last time (`loadSettings`), or the defaults.
    pub fn stored_settings(cx: &gpui_kit::App) -> DelimitedListSettings {
        let stored = cx.try_global::<SettingsStore>().and_then(|store| store.raw(STORAGE_KEY).cloned());
        DelimitedListSettings::from_value(stored.as_ref())
    }

    pub fn new(selected_text: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = Self::stored_settings(cx);
        let field = |value: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let column_delimiter = field(saved.column_delimiter.clone(), window, cx);
        let result_delimiter = field(saved.result_delimiter.clone(), window, cx);
        let quote_char = field(saved.quote_char.clone(), window, cx);
        let wrap_column = field(format_number(saved.wrap_column), window, cx);
        let prefix_text = field(saved.prefix_text.clone(), window, cx);
        let suffix_text = field(saved.suffix_text.clone(), window, cx);
        let mut subscriptions = Vec::new();
        for input in [&column_delimiter, &result_delimiter, &quote_char, &wrap_column, &prefix_text, &suffix_text] {
            // `watch([...], saveSettings)`: every change persists.
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.save_settings(cx);
                    cx.notify();
                }
            }));
        }
        DelimitedListDialog {
            selected_text,
            column_delimiter,
            result_delimiter,
            quote_char,
            wrap_column,
            prefix_text,
            suffix_text,
            decided: false,
            _subscriptions: subscriptions,
        }
    }

    /// The six fields as typed (`ref`s of the SFC).
    pub fn settings(&self, cx: &gpui_kit::App) -> DelimitedListSettings {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        // `v-model.number`: an empty box is 0, text that is not a number never compares true.
        let wrap = {
            let raw = text(&self.wrap_column);
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        };
        DelimitedListSettings {
            column_delimiter: text(&self.column_delimiter),
            result_delimiter: text(&self.result_delimiter),
            quote_char: text(&self.quote_char),
            wrap_column: wrap,
            prefix_text: text(&self.prefix_text),
            suffix_text: text(&self.suffix_text),
        }
    }

    /// `saveSettings`: written through the settings store off the foreground thread.
    fn save_settings(&self, cx: &mut Context<Self>) {
        if !cx.has_global::<SettingsStore>() {
            return;
        }
        let mut value: Value = self.settings(cx).to_value();
        // A NaN wrap column has no JSON form (`JSON.stringify` writes `null`).
        if value["wrapColumn"].is_null() {
            value["wrapColumn"] = Value::Null;
        }
        cx.update_global::<SettingsStore, _>(|store, _| {
            let _ = store.set_raw(STORAGE_KEY, value);
        });
    }

    /// The preview text now (`preview`).
    pub fn preview(&self, cx: &gpui_kit::App) -> String {
        preview(&self.selected_text, &self.settings(cx))
    }

    /// `confirm`: builds the list from the selection and closes.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = build_delimited_list(&self.selected_text, &self.settings(cx));
        self.decided = true;
        gpui_kit::component::WindowExt::close_dialog(window, cx);
        cx.emit(DelimitedListEvent::Confirm(result));
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.decided = true;
        gpui_kit::component::WindowExt::close_dialog(window, cx);
        cx.emit(DelimitedListEvent::Cancel);
    }

    /// `copyPreview`: the preview goes to the clipboard and `grid.copied` shows.
    pub fn copy_preview(&mut self, cx: &mut Context<Self>) {
        let text = self.preview(cx);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        Toast::show(t(cx, "grid.copied"), Duration::from_millis(COPIED_TOAST_MS), cx);
    }

    /// The failure toast of `copyPreview` (`grid.copyFailed`).
    #[allow(dead_code)]
    fn copy_failed(message: &str, cx: &mut Context<Self>) {
        Toast::show(
            t_args(cx, "grid.copyFailed", &[("message", message)]),
            Duration::from_millis(FAILURE_TOAST_MS),
            cx,
        );
    }

    /// Focus the first field when the dialog opens.
    pub fn focus_first(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.column_delimiter.update(cx, |input, cx| input.focus(window, cx));
    }
}

/// `${wrapColumn}` as JavaScript prints a number.
fn format_number(n: f64) -> String {
    if n.fract() == 0.0 && n.is_finite() {
        format!("{}", n as i64)
    } else {
        n.to_string()
    }
}

impl gpui_kit::Render for DelimitedListDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let preview_text = self.preview(cx);
        let empty = preview_text.is_empty();
        // `Label class="text-xs"`: 12 px, `leading-none`, medium.
        let label = |key: &str| {
            div()
                .text_size(ds(12.))
                .line_height(ds(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(t(cx, key))
        };
        // `Input class="h-8 font-mono text-xs"`.
        let field = |key: &str, input: &Entity<InputState>| {
            v_flex().gap(ds(6.)).min_w_0().flex_1().child(label(key)).child(
                Input::new(input).h(ds(32.)).rounded(ds(4.)).px(ds(10.)).font_family(mono.clone()).text_size(ds(12.)),
            )
        };
        let shown: SharedString =
            if empty { t(cx, "editor.delimitedList.emptyPreview") } else { SharedString::from(preview_text) };
        v_flex()
            .debug_selector(|| "delimited-list-dialog".into())
            .relative()
            .w_full()
            .min_w_0()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex()
                    .p(ds(16.))
                    .gap(ds(16.))
                    .child(
                        h_flex()
                            .gap(ds(8.))
                            .items_center()
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(icon(IconName::List, 20., theme.primary))
                            .child(t(cx, "editor.delimitedList.title")),
                    )
                    .child(
                        v_flex()
                            .gap(ds(16.))
                            .child(
                                h_flex()
                                    .gap(ds(16.))
                                    .items_start()
                                    .child(field("editor.delimitedList.columnDelimiter", &self.column_delimiter))
                                    .child(field("editor.delimitedList.resultDelimiter", &self.result_delimiter)),
                            )
                            .child(
                                h_flex()
                                    .gap(ds(16.))
                                    .items_start()
                                    .child(field("editor.delimitedList.quoteChar", &self.quote_char))
                                    .child(field("editor.delimitedList.wrapColumn", &self.wrap_column)),
                            )
                            .child(
                                h_flex()
                                    .gap(ds(16.))
                                    .items_start()
                                    .child(field("editor.delimitedList.prefixText", &self.prefix_text))
                                    .child(field("editor.delimitedList.suffixText", &self.suffix_text)),
                            )
                            .child(
                                v_flex().gap(ds(6.)).child(label("editor.delimitedList.preview")).child(
                                    div()
                                        .id("delimited-list-preview")
                                        .debug_selector(|| "delimited-list-preview".into())
                                        .max_h(ds(192.))
                                        .min_w_0()
                                        .overflow_scroll()
                                        .rounded(theme.radius_md)
                                        .bg(theme.muted)
                                        .px(ds(12.))
                                        .py(ds(8.))
                                        .font_family(mono.clone())
                                        .text_size(ds(12.))
                                        .line_height(ds(16.))
                                        .whitespace_nowrap()
                                        .child(shown),
                                ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .debug_selector(|| "delimited-list-footer".into())
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .child(
                        text_button(
                            "delimited-list-cancel",
                            t(cx, "dangerDialog.cancel"),
                            ButtonVariant::Outline,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        text_button("delimited-list-copy", t(cx, "grid.copy"), ButtonVariant::Outline, empty, &theme)
                            .when(!empty, |button| {
                                button.on_click(cx.listener(|this, _, _, cx| this.copy_preview(cx)))
                            }),
                    )
                    .child(
                        text_button(
                            "delimited-list-confirm",
                            t(cx, "editor.delimitedList.confirm"),
                            ButtonVariant::Default,
                            empty,
                            &theme,
                        )
                        .when(!empty, |button| {
                            button.on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx)))
                        }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_numbers_print_like_javascript() {
        assert_eq!(format_number(80.0), "80");
        assert_eq!(format_number(12.5), "12.5");
    }
}
