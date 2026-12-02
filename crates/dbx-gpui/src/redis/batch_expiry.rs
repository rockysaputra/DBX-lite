//! The batch expiry dialog (`RedisKeyBrowser.vue:3582-3622`, `openBatchExpiryDialog` and `saveBatchExpiry`,
//! `:1865-1914`; P5.2 Task 7).
//!
//! `DialogContent sm:max-w-[420px]`: the number of keys frozen when the dialog opened, the expiry select (No
//! expiry / TTL / Expiration time), the TTL input or a full-width date field, Cancel and Apply. The dialog owns
//! the form, the validation and the `saving` gate; once the input is valid it reports [`BatchExpiryEvent::Apply`]
//! and the key pane runs the batch (it owns the list, the selection and the toasts), then calls
//! [`BatchExpiryDialog::finish`]. Cancel, Escape, the X button and an outside press are ignored while saving.

use std::rc::Rc;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render,
    SharedString, Styled, Subscription, WeakFocusHandle, Window,
};

use crate::connection_dialog::modal_queue::{button, button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{form_label, icon, icon_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::redis::expiry::{invalid_message_key, validate_expiry, ExpiryMode, ExpiryPolicy};
use crate::redis::keylist::RawKey;
use crate::theme::DbxTheme;
use crate::widgets::date_time_field::{DateTimeField, DateTimeFieldEvent, DateTimeFieldOptions};
use crate::widgets::date_time_picker::LocalDateTime;
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::metrics::ds;

/// `sm:max-w-[420px]`.
pub const BATCH_EXPIRY_DIALOG_WIDTH: f32 = 420.;
/// `toast(expiryValidationMessage(..), 3000)`.
const VALIDATION_TOAST_MS: u64 = 3_000;

/// What the dialog is built over.
#[derive(Clone)]
pub struct BatchExpiryArgs {
    /// The checked raws, frozen when the dialog opens (`batchExpiryKeyRaws`).
    pub keys: Vec<RawKey>,
    /// Unix milliseconds (the expiry date is checked against it).
    pub clock: Rc<dyn Fn() -> i64>,
}

/// What the dialog tells the pane. `Debug` carries counts only (the keys are key names).
#[derive(Clone, PartialEq)]
pub enum BatchExpiryEvent {
    /// `toast(message, ms)`.
    Toast(SharedString, u64),
    /// The input is valid: run this policy over these keys, then call [`BatchExpiryDialog::finish`].
    Apply { keys: Vec<RawKey>, policy: ExpiryPolicy },
    /// The dialog left the dialog layer.
    Closed,
}

impl std::fmt::Debug for BatchExpiryEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BatchExpiryEvent::Toast(text, ms) => write!(f, "Toast({} bytes, {ms} ms)", text.len()),
            BatchExpiryEvent::Apply { keys, policy } => {
                let kind = match policy {
                    ExpiryPolicy::None => "none",
                    ExpiryPolicy::Ttl(_) => "ttl",
                    ExpiryPolicy::At(_) => "at",
                };
                write!(f, "Apply({} keys, {kind})", keys.len())
            }
            BatchExpiryEvent::Closed => write!(f, "Closed"),
        }
    }
}

pub struct BatchExpiryDialog {
    keys: Vec<RawKey>,
    clock: Rc<dyn Fn() -> i64>,
    mode: ExpiryMode,
    ttl_text: String,
    expire_at: Option<LocalDateTime>,
    saving: bool,
    closed: bool,
    ttl_input: Entity<InputState>,
    expiry_select: Entity<SearchableSelect>,
    expire_field: Entity<DateTimeField>,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BatchExpiryEvent> for BatchExpiryDialog {}

fn select_style() -> TriggerStyle {
    TriggerStyle { height: 32., width: 0., padding_x: 10., text_size: 12., radius: 6., mono: false }
}

impl BatchExpiryDialog {
    /// `openBatchExpiryDialog`: mode none, no TTL, no date.
    pub fn new(args: BatchExpiryArgs, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let BatchExpiryArgs { keys, clock } = args;
        let mut subscriptions = Vec::new();

        let placeholder = t(cx, "redis.createKeyTtlPlaceholder");
        let ttl_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        subscriptions.push(cx.subscribe_in(
            &ttl_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.ttl_text = input.read(cx).value().to_string();
                    this.submit(window, cx);
                }
                InputEvent::Change => {
                    this.ttl_text = input.read(cx).value().to_string();
                    cx.notify();
                }
                _ => {}
            },
        ));

        let labels =
            [("none", t(cx, "redis.expiryNone")), ("ttl", t(cx, "redis.expiryTtl")), ("at", t(cx, "redis.expiryAt"))];
        let expiry_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "batch-expiry-mode",
                SharedString::default(),
                SharedString::default(),
                SharedString::default(),
                SharedString::default(),
                window,
                cx,
            );
            select.set_searchable(false);
            select.set_outline(true);
            select.set_show_check(true);
            select.set_trigger_style(Some(select_style()));
            select.set_options(labels.iter().map(|(value, _)| value.to_string()).collect(), cx);
            select.set_display_name(
                Rc::new(move |option| {
                    labels
                        .iter()
                        .find(|(value, _)| *value == option)
                        .map_or(option.to_string(), |(_, label)| label.to_string())
                }),
                cx,
            );
            select.set_value("none", cx);
            select
        });
        subscriptions.push(cx.subscribe_in(&expiry_select, window, |this, _, event: &SearchableSelectEvent, _, cx| {
            if let SearchableSelectEvent::Selected(value) = event {
                this.mode = match value.as_str() {
                    "ttl" => ExpiryMode::Ttl,
                    "at" => ExpiryMode::At,
                    _ => ExpiryMode::None,
                };
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe(&expiry_select, |_, _, cx| cx.notify()));

        let expire_field =
            cx.new(|cx| DateTimeField::new(DateTimeFieldOptions { full_width: true, ..Default::default() }, cx));
        subscriptions.push(cx.subscribe(&expire_field, |this, _, event: &DateTimeFieldEvent, cx| {
            if let DateTimeFieldEvent::Applied(value) = event {
                this.expire_at = Some(*value);
                cx.notify();
            }
        }));

        BatchExpiryDialog {
            keys,
            clock,
            mode: ExpiryMode::None,
            ttl_text: String::new(),
            expire_at: None,
            saving: false,
            closed: false,
            ttl_input,
            expiry_select,
            expire_field,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    // -------------------------------------------------------------------------------------- reads

    pub fn keys(&self) -> &[RawKey] {
        &self.keys
    }

    pub fn mode(&self) -> ExpiryMode {
        self.mode
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The Apply button is disabled while saving or without keys (`:disabled="savingBatchExpiry || ..."`).
    pub fn is_apply_disabled(&self) -> bool {
        self.saving || self.keys.is_empty()
    }

    // ------------------------------------------------------------------------------------- inputs

    /// The mode select (also the test seam).
    pub fn set_mode(&mut self, mode: ExpiryMode, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.mode = mode;
        let value = match mode {
            ExpiryMode::None => "none",
            ExpiryMode::Ttl => "ttl",
            ExpiryMode::At => "at",
        };
        self.expiry_select.update(cx, |select, cx| select.set_value(value, cx));
        cx.notify();
    }

    pub fn set_ttl_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.ttl_text = text.clone();
        self.ttl_input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    pub fn set_expire_at(&mut self, value: Option<LocalDateTime>, cx: &mut Context<Self>) {
        self.expire_at = value;
        self.expire_field.update(cx, |field, cx| field.set_value(value, cx));
        cx.notify();
    }

    // -------------------------------------------------------------------------------------- apply

    /// `saveBatchExpiry`: a second Apply while saving is ignored; invalid input toasts (3000 ms) and the dialog
    /// stays; otherwise the pane runs the policy.
    pub fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.closed || self.keys.is_empty() {
            return;
        }
        self.ttl_text = self.ttl_input.read(cx).value().to_string();
        self.expire_at = self.expire_field.read(cx).value().or(self.expire_at);
        match validate_expiry(self.mode, &self.ttl_text, self.expire_at, (self.clock)()) {
            Err(reason) => {
                let message = t(cx, invalid_message_key(reason));
                cx.emit(BatchExpiryEvent::Toast(message, VALIDATION_TOAST_MS));
            }
            Ok(policy) => {
                self.saving = true;
                cx.notify();
                cx.emit(BatchExpiryEvent::Apply { keys: self.keys.clone(), policy });
            }
        }
    }

    /// The run settled (every outcome): `finally { saving = false; showBatchExpiryDialog = false }`.
    pub fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saving = false;
        self.close(window, cx);
    }

    /// Cancel, Escape, the X button and an outside press (`onBatchExpiryDialogOpenChange(false)`): ignored while
    /// saving.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.close(window, cx);
    }

    /// Takes the dialog out of the dialog layer.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.keys.clear();
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        cx.emit(BatchExpiryEvent::Closed);
        // The layer's handle may be the last one, and an emit queued in this update is lost if the entity is
        // released first (the same two deferrals as the create key dialog).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }

    /// Whether the select list or the date picker is open and owns Escape and presses.
    fn popup_open(&self, cx: &App) -> bool {
        self.expiry_select.read(cx).is_open() || self.expire_field.read(cx).is_open()
    }
}

/// `Input h-8 text-xs`.
fn small_input(state: &Entity<InputState>, disabled: bool) -> Input {
    let input = Styled::h(Input::new(state), ds(32.));
    input.rounded(ds(4.)).px(ds(10.)).text_size(ds(12.)).disabled(disabled)
}

impl Render for BatchExpiryDialog {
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
                .debug_selector(|| "batch-expiry-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(t(cx, "redis.batchExpiryTitle")),
        );

        self.expiry_select.update(cx, |select, cx| select.set_disabled(saving, cx));
        let mut body = v_flex().gap(ds(12.)).min_w_0();
        if !self.keys.is_empty() {
            body = body.child(
                div()
                    .debug_selector(|| "batch-expiry-selected".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(t_args(cx, "redis.batchExpirySelected", &[("count", &self.keys.len().to_string())])),
            );
        }
        let mut expiry = v_flex()
            .gap(ds(6.))
            .child(form_label(t(cx, "redis.expiry"), true))
            .child(div().debug_selector(|| "batch-expiry-mode".into()).w_full().child(self.expiry_select.clone()));
        match self.mode {
            ExpiryMode::Ttl => {
                expiry = expiry.child(v_flex().gap(ds(6.)).child(form_label(t(cx, "redis.createKeyTtl"), true)).child(
                    div().debug_selector(|| "batch-expiry-ttl".into()).child(small_input(&self.ttl_input, saving)),
                ));
            }
            ExpiryMode::At => {
                self.expire_field.update(cx, |field, cx| {
                    field.set_options(
                        DateTimeFieldOptions {
                            full_width: true,
                            disabled: saving,
                            value: field.value(),
                            ..Default::default()
                        },
                        cx,
                    )
                });
                expiry = expiry.child(
                    v_flex()
                        .gap(ds(6.))
                        .child(form_label(t(cx, "redis.expiryAt"), true))
                        .child(self.expire_field.clone()),
                );
            }
            ExpiryMode::None => {}
        }
        body = body.child(expiry);

        let apply_disabled = self.is_apply_disabled();
        let spinner = saving.then(|| icon(IconName::LoaderCircle, 16., theme.primary_foreground));
        let footer_row = footer(&theme)
            .child(button(
                "batch-expiry-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Ghost,
                saving,
                &theme,
                move |_, window, cx| {
                    let _ = cancel_entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(
                button_frame(
                    "batch-expiry-apply",
                    ButtonKind::Primary,
                    apply_disabled,
                    &theme,
                    move |_, window, cx| {
                        let _ = submit_entity.update(cx, |dialog, cx| dialog.submit(window, cx));
                    },
                )
                .gap(ds(6.))
                .children(spinner)
                .child(t(cx, "redis.batchExpiryApply")),
            );

        let content = v_flex()
            .id("batch-expiry-dialog")
            .debug_selector(|| "batch-expiry-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = key_entity.update(cx, |dialog, cx| {
                        if !dialog.popup_open(cx) {
                            dialog.cancel(window, cx);
                        }
                    });
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| {
                        if !dialog.popup_open(cx) {
                            dialog.cancel(window, cx);
                        }
                    });
                }
            })
            .child(header)
            .child(
                div()
                    .id("batch-expiry-body")
                    .debug_selector(|| "batch-expiry-body".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px_4()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(footer_row)
            .when(!saving, |content| {
                content.child(
                    div().absolute().top_2().right_2().child(
                        icon_button("batch-expiry-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                            .on_click(move |_, window, cx| {
                                let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                            }),
                    ),
                )
            });

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("batch-expiry-surface")
                .debug_selector(|| "batch-expiry-surface".into())
                .w(ds(BATCH_EXPIRY_DIALOG_WIDTH))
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
                .focus_trap("batch-expiry-trap", &self.focus),
        )
    }
}

/// Opens the dialog in the overlay dialog layer of `window`. `None` when the window has no layer or a dialog is
/// already open in it.
pub fn open_batch_expiry_dialog(
    args: BatchExpiryArgs,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<BatchExpiryDialog>> {
    use gpui_kit::AppContext as _;
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| BatchExpiryDialog::new(args, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let focus = dialog.read(cx).focus.clone();
    focus.focus(window, cx);
    Some(dialog)
}
