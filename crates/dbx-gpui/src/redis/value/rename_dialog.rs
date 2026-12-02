//! The rename-key dialog of the value viewer (P5.3 Task 1): `redis.renameKey` title, the name input, an error line,
//! Cancel and Rename. The dialog owns the text, the error line and the `saving` gate; the viewer decides what a
//! submit means (see [`evaluate_rename`]) and answers with [`RenameDialog::set_error`], [`RenameDialog::set_saving`]
//! or [`RenameDialog::close`].
//!
//! Vue: `RedisValueViewer.vue:1688-1731` (`openRenameKeyDialog`, `renameKey`), `:3523-3542` (markup).

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render,
    Styled, Subscription, WeakFocusHandle, Window,
};

use crate::connection_dialog::modal_queue::{button, button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{form_label, icon, icon_button, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::redis::keylist::store::key_text_to_raw;
use crate::redis::keylist::RawKey;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// `sm:max-w-md` (28 rem).
pub const RENAME_DIALOG_WIDTH: f32 = 448.;

/// What `renameKey` decides for a submitted name.
#[derive(Clone, PartialEq, Eq)]
pub enum RenameDecision {
    /// An empty name: the error line shows `redis.renameKeyNameRequired`.
    Required,
    /// The new raw equals the current one: nothing is sent and the dialog closes.
    Unchanged,
    /// Send `rename_key(current, new_raw)`.
    Rename(RawKey),
}

// Rule 7: the new key is user data, only its length is printed.
impl std::fmt::Debug for RenameDecision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenameDecision::Required => write!(f, "Required"),
            RenameDecision::Unchanged => write!(f, "Unchanged"),
            RenameDecision::Rename(raw) => write!(f, "Rename({} bytes)", raw.len()),
        }
    }
}

/// `renameKey`'s validation (`RVV:1704-1715`): a name equal to the initial text reuses the initial raw, so a key
/// whose display text is not its UTF-8 text (a binary key) is a true no-op; any other name is encoded.
pub fn evaluate_rename(name: &str, initial_name: &str, initial_raw: &RawKey, current_raw: &RawKey) -> RenameDecision {
    if name.is_empty() {
        return RenameDecision::Required;
    }
    let new_raw: RawKey = if name == initial_name { initial_raw.clone() } else { key_text_to_raw(name) };
    if new_raw == *current_raw {
        RenameDecision::Unchanged
    } else {
        RenameDecision::Rename(new_raw)
    }
}

/// What the dialog tells the viewer.
#[derive(Clone, PartialEq, Eq)]
pub enum RenameDialogEvent {
    /// Enter or the Rename button (not while saving); the typed name.
    Submit(String),
    /// The dialog left the layer.
    Closed,
}

impl std::fmt::Debug for RenameDialogEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenameDialogEvent::Submit(name) => write!(f, "Submit({} bytes)", name.len()),
            RenameDialogEvent::Closed => write!(f, "Closed"),
        }
    }
}

pub struct RenameDialog {
    input: Entity<InputState>,
    error: String,
    saving: bool,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RenameDialogEvent> for RenameDialog {}

impl RenameDialog {
    /// `openRenameKeyDialog`: the input starts on the key's text, the error line is empty.
    pub fn new(initial: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let initial = initial.to_string();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(initial));
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                // `@keydown.enter.prevent="renameKey"`.
                if let InputEvent::PressEnter { .. } = event {
                    this.submit(window, cx);
                }
            }),
            cx.observe(&input, |_, _, cx| cx.notify()),
        ];
        RenameDialog {
            input,
            error: String::new(),
            saving: false,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn set_error(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.error = error.into();
        self.saving = false;
        cx.notify();
    }

    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        if saving {
            self.error.clear();
        }
        cx.notify();
    }

    /// The Rename button is disabled while saving or without a name (`renamingKey || !renameKeyName`).
    pub fn is_submit_disabled(&self, cx: &App) -> bool {
        self.saving || self.input.read(cx).value().is_empty()
    }

    /// Enter and the Rename button: ignored while a rename runs (`if (renamingKey.value) return`).
    pub fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.closed {
            return;
        }
        let name = self.input.read(cx).value().to_string();
        cx.emit(RenameDialogEvent::Submit(name));
    }

    /// Cancel, Escape, the X button and an outside press (`handleRenameKeyDialogOpenChange`): ignored while saving.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.close(window, cx);
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.error.clear();
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        cx.emit(RenameDialogEvent::Closed);
        // The layer's handle may be the last one, and an emit queued in this update is lost if the entity is
        // released first (the same two deferrals as the alias dialog).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }
}

impl Render for RenameDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let saving = self.saving;
        let (key_entity, outside, cancel_entity, cancel_x, submit_entity) = (
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
        );
        let header = v_flex().px_4().child(
            div()
                .debug_selector(|| "rename-key-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(t(cx, "redis.renameKey")),
        );
        let input = Styled::h(Input::new(&self.input).disabled(saving), ds(32.));
        let input = input.rounded(ds(6.)).px(ds(10.)).text_size(ds(14.));
        let mut body = v_flex()
            .px_4()
            .gap(ds(6.))
            .min_w_0()
            .child(form_label(t(cx, "redis.renameKeyName"), true))
            .child(div().debug_selector(|| "rename-key-input".into()).child(input));
        if !self.error.is_empty() {
            body = body.child(
                div()
                    .debug_selector(|| "rename-key-error".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.destructive)
                    .child(self.error.clone()),
            );
        }
        let disabled = self.is_submit_disabled(cx);
        let lead = if saving {
            icon(IconName::LoaderCircle, 14., theme.primary_foreground)
        } else {
            icon(IconName::Pencil, 14., theme.primary_foreground)
        };
        let footer_row = footer(&theme)
            .child(button(
                "rename-key-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Ghost,
                saving,
                &theme,
                move |_, window, cx| {
                    let _ = cancel_entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(
                button_frame("rename-key-submit", ButtonKind::Primary, disabled, &theme, move |_, window, cx| {
                    let _ = submit_entity.update(cx, |dialog, cx| dialog.submit(window, cx));
                })
                .gap(ds(6.))
                .child(lead)
                .child(t(cx, "redis.renameKey")),
            );
        let content = v_flex()
            .id("rename-key-dialog")
            .debug_selector(|| "rename-key-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = key_entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| dialog.cancel(window, cx));
                }
            })
            .child(header)
            .child(body)
            .child(footer_row)
            .when(!saving, |content| {
                content.child(
                    div().absolute().top_2().right_2().child(
                        icon_button("rename-key-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                            .on_click(move |_, window, cx| {
                                let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                            }),
                    ),
                )
            });
        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("rename-key-surface")
                .debug_selector(|| "rename-key-surface".into())
                .w(ds(RENAME_DIALOG_WIDTH))
                .max_w_full()
                .max_h_full()
                .overflow_hidden()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .shadow_lg()
                .child(content)
                .focus_trap("rename-key-trap", &self.focus),
        )
    }
}

/// Opens the dialog in the overlay dialog layer of `window` and focuses its input. `None` when the window has no
/// layer or a dialog is already open in it.
pub fn open_rename_dialog(initial: &str, window: &mut Window, cx: &mut App) -> Option<Entity<RenameDialog>> {
    use gpui_kit::AppContext as _;
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| RenameDialog::new(initial, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let input = dialog.read(cx).input.clone();
    input.update(cx, |input, cx| input.focus(window, cx));
    Some(dialog)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn raw(text: &str) -> RawKey {
        key_text_to_raw(text)
    }

    #[test]
    fn rename_decisions() {
        let current = raw("a");
        assert_eq!(evaluate_rename("", "a", &current, &current), RenameDecision::Required);
        assert_eq!(evaluate_rename("a", "a", &current, &current), RenameDecision::Unchanged);
        assert_eq!(evaluate_rename("b", "a", &current, &current), RenameDecision::Rename(raw("b")));
        // A binary key shows escaped text: confirming that text unchanged reuses the original raw.
        let binary: RawKey = Arc::from("/w==");
        assert_eq!(evaluate_rename("\\xff", "\\xff", &binary, &binary), RenameDecision::Unchanged);
        // Typing the same text as the current key through another initial still compares the raws.
        assert_eq!(evaluate_rename("a", "x", &raw("x"), &current), RenameDecision::Unchanged);
    }
}
