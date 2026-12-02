//! The hash field TTL dialog (P5.3 Task 5; `RedisValueViewer.vue:2382-2455` `startEditHashFieldTtl`,
//! `saveHashFieldTtl`; `:3562-3572` markup): a `redis.expiry: {field}` title, the mode select (No expiry / TTL /
//! Expiration time), the TTL input or a full-width date field, Cancel (`dangerDialog.cancel`) and Save
//! (`grid.save`, a spinner while saving).
//!
//! The dialog owns the form and the validation; once the input is valid it reports [`HashTtlEvent::Save`] and
//! [`start_edit_hash_field_ttl`] (the driver, which owns the pane) applies it, then calls [`HashTtlDialog::finish`]
//! and reloads with the search kept. While it is open the pane counts a draft (rule 5) and pauses polls (rule 6).

use std::rc::Rc;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render,
    SharedString, Styled, Subscription, WeakFocusHandle, Window,
};

use super::frame::CollectionPane;
use crate::connection_dialog::modal_queue::{button, button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon, icon_button, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::redis::expiry::{
    invalid_message_key, mode_for_ttl, policy_call, validate_expiry, ExpiryCall, ExpiryMode, ExpiryPolicy,
};
use crate::redis::value::backend::{Clock, Fut, KeyRef, RedisValueBackend};
use crate::redis::value::ttl_editor::expire_at_for;
use crate::redis::value::viewer::{LoadOptions, LoadOutcome};
use crate::theme::DbxTheme;
use crate::widgets::date_time_field::{DateTimeField, DateTimeFieldEvent, DateTimeFieldOptions};
use crate::widgets::date_time_picker::LocalDateTime;
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::widgets::value_view::text::sanitize_display_text;
use crate::workspace::metrics::ds;

/// `sm:max-w-[460px]`.
pub const HASH_TTL_DIALOG_WIDTH: f32 = 460.;
/// `toast(.., 3000)`.
const TOAST_MS: u64 = 3_000;

/// `applyRedisExpiryPolicy` for one hash field (`RVV:2430-2455`), through P5.2's [`policy_call`]: None is
/// `hash_field_set_ttl(-1)`, `Ttl(n)` is `hash_field_set_ttl(n)`, `At(t)` is `hash_field_set_expire_at(t)`.
pub fn apply_hash_field_ttl(
    backend: &dyn RedisValueBackend,
    key: &KeyRef,
    field: String,
    policy: &ExpiryPolicy,
) -> Fut<()> {
    match policy_call(policy) {
        ExpiryCall::SetTtl(ttl) => backend.hash_field_set_ttl(key.clone(), field, ttl),
        ExpiryCall::SetExpireAt(at) => backend.hash_field_set_expire_at(key.clone(), field, at),
    }
}

/// What the dialog is built over: the field, its current TTL (`-1` persistent) and the viewer's clock.
#[derive(Clone)]
pub struct HashTtlArgs {
    pub field: String,
    pub field_ttl: i64,
    pub clock: Rc<dyn Clock>,
}

/// What the dialog tells the pane. `Debug` carries no field text.
#[derive(Clone, PartialEq)]
pub enum HashTtlEvent {
    /// `toast(message, 3000)`.
    Toast(SharedString, u64),
    /// The input is valid: apply this policy to the field, then call [`HashTtlDialog::finish`].
    Save(ExpiryPolicy),
    /// The dialog left the dialog layer.
    Closed,
}

impl std::fmt::Debug for HashTtlEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HashTtlEvent::Toast(text, ms) => write!(f, "Toast({} bytes, {ms} ms)", text.len()),
            HashTtlEvent::Save(policy) => {
                let kind = match policy {
                    ExpiryPolicy::None => "none",
                    ExpiryPolicy::Ttl(_) => "ttl",
                    ExpiryPolicy::At(_) => "at",
                };
                write!(f, "Save({kind})")
            }
            HashTtlEvent::Closed => write!(f, "Closed"),
        }
    }
}

pub struct HashTtlDialog {
    field: String,
    field_ttl: i64,
    clock: Rc<dyn Clock>,
    mode: ExpiryMode,
    ttl_text: String,
    expire_at: Option<LocalDateTime>,
    saving: bool,
    closed: bool,
    ttl_input: Entity<InputState>,
    select: Entity<SearchableSelect>,
    expire_field: Entity<DateTimeField>,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HashTtlEvent> for HashTtlDialog {}

fn mode_id(mode: ExpiryMode) -> &'static str {
    match mode {
        ExpiryMode::None => "none",
        ExpiryMode::Ttl => "ttl",
        ExpiryMode::At => "at",
    }
}

fn select_style() -> TriggerStyle {
    TriggerStyle { height: 32., width: 0., padding_x: 10., text_size: 12., radius: 6., mono: false }
}

impl HashTtlDialog {
    /// `startEditHashFieldTtl` (`RVV:2397-2405`): the mode follows the field's TTL, the input holds it when it is
    /// positive, the date is empty.
    pub fn new(args: HashTtlArgs, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let HashTtlArgs { field, field_ttl, clock } = args;
        let mode = mode_for_ttl(field_ttl);
        let ttl_text = if field_ttl > 0 { field_ttl.to_string() } else { String::new() };
        let mut subscriptions = Vec::new();

        let placeholder = t(cx, "redis.createKeyTtlPlaceholder");
        let initial = ttl_text.clone();
        let ttl_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(initial));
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
        let select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "hash-ttl-mode",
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
            select.set_value(mode_id(mode), cx);
            select
        });
        subscriptions.push(cx.subscribe_in(&select, window, |this, _, event: &SearchableSelectEvent, _, cx| {
            if let SearchableSelectEvent::Selected(value) = event {
                let to = match value.as_str() {
                    "ttl" => ExpiryMode::Ttl,
                    "at" => ExpiryMode::At,
                    _ => ExpiryMode::None,
                };
                this.change_mode(to, cx);
            }
        }));
        subscriptions.push(cx.observe(&select, |_, _, cx| cx.notify()));

        let expire_field =
            cx.new(|cx| DateTimeField::new(DateTimeFieldOptions { full_width: true, ..Default::default() }, cx));
        subscriptions.push(cx.subscribe(&expire_field, |this, _, event: &DateTimeFieldEvent, cx| {
            if let DateTimeFieldEvent::Applied(value) = event {
                this.expire_at = Some(*value);
                cx.notify();
            }
        }));

        HashTtlDialog {
            field,
            field_ttl,
            clock,
            mode,
            ttl_text,
            expire_at: None,
            saving: false,
            closed: false,
            ttl_input,
            select,
            expire_field,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    // ------------------------------------------------------------------------------------------- reads

    pub fn field(&self) -> &str {
        &self.field
    }

    pub fn mode(&self) -> ExpiryMode {
        self.mode
    }

    pub fn ttl_text(&self) -> &str {
        &self.ttl_text
    }

    pub fn expire_at(&self) -> Option<LocalDateTime> {
        self.expire_at
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// `redis.expiry: {field}` (`RVV:3565`).
    pub fn title(&self, cx: &App) -> String {
        format!("{}: {}", t(cx, "redis.expiry"), sanitize_display_text(&self.field))
    }

    // ----------------------------------------------------------------------------------------- inputs

    /// The mode select (also the test seam). The switch to `At` pre-fills `now + ttl` while the field has a
    /// positive TTL (`watch(hashFieldTtlMode)`, `RVV:2407-2412`).
    pub fn set_mode(&mut self, mode: ExpiryMode, cx: &mut Context<Self>) {
        self.change_mode(mode, cx);
    }

    fn change_mode(&mut self, to: ExpiryMode, cx: &mut Context<Self>) {
        if self.saving || to == self.mode {
            return;
        }
        let from = self.mode;
        self.mode = to;
        self.select.update(cx, |select, cx| select.set_value(mode_id(to), cx));
        if to == ExpiryMode::At && from != ExpiryMode::At && self.field_ttl > 0 {
            let prefill = expire_at_for(self.clock.now_ms(), self.field_ttl);
            self.expire_at = prefill;
            self.expire_field.update(cx, |field, cx| field.set_value(prefill, cx));
        }
        cx.notify();
    }

    pub fn set_ttl_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ttl_text = text.to_string();
        let text = text.to_string();
        self.ttl_input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    pub fn set_expire_at(&mut self, value: Option<LocalDateTime>, cx: &mut Context<Self>) {
        self.expire_at = value;
        self.expire_field.update(cx, |field, cx| field.set_value(value, cx));
        cx.notify();
    }

    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        cx.notify();
    }

    // ------------------------------------------------------------------------------------------- save

    /// `saveHashFieldTtl` (`RVV:2414-2440`): a second Save while saving is ignored; invalid input toasts
    /// (3000 ms) and the dialog stays; otherwise the driver applies the policy.
    pub fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.closed {
            return;
        }
        self.ttl_text = self.ttl_input.read(cx).value().to_string();
        self.expire_at = self.expire_field.read(cx).value().or(self.expire_at);
        match validate_expiry(self.mode, &self.ttl_text, self.expire_at, self.clock.now_ms()) {
            Err(reason) => {
                let message = t(cx, invalid_message_key(reason));
                cx.emit(HashTtlEvent::Toast(message, TOAST_MS));
            }
            Ok(policy) => {
                self.saving = true;
                cx.notify();
                cx.emit(HashTtlEvent::Save(policy));
            }
        }
    }

    /// The write succeeded: `cancelEditHashFieldTtl(true)`.
    pub fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saving = false;
        self.close(window, cx);
    }

    /// Cancel, Escape, the X button and an outside press (`cancelEditHashFieldTtl`): ignored while saving.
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
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        cx.emit(HashTtlEvent::Closed);
        // The layer's handle may be the last one, and an emit queued in this update is lost if the entity is
        // released first (the same two deferrals as the batch expiry dialog).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }

    /// Whether the select list or the date picker is open and owns Escape and presses.
    fn popup_open(&self, cx: &App) -> bool {
        self.select.read(cx).is_open() || self.expire_field.read(cx).is_open()
    }
}

/// `Input` of the dialog body (`h-8 text-xs`).
fn small_input(state: &Entity<InputState>, disabled: bool) -> Input {
    let input = Styled::h(Input::new(state), ds(32.));
    input.rounded(ds(4.)).px(ds(10.)).text_size(ds(12.)).disabled(disabled)
}

impl Render for HashTtlDialog {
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

        let header = v_flex().px_4().pr(ds(40.)).child(
            div()
                .debug_selector(|| "hash-ttl-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(self.title(cx)),
        );

        self.select.update(cx, |select, cx| select.set_disabled(saving, cx));
        let mut body = v_flex()
            .gap(ds(12.))
            .py(ds(8.))
            .min_w_0()
            .child(div().debug_selector(|| "hash-ttl-mode".into()).w_full().child(self.select.clone()));
        match self.mode {
            ExpiryMode::Ttl => {
                body = body.child(
                    div().debug_selector(|| "hash-ttl-input".into()).child(small_input(&self.ttl_input, saving)),
                );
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
                body = body
                    .child(div().debug_selector(|| "hash-ttl-date".into()).w_full().child(self.expire_field.clone()));
            }
            ExpiryMode::None => {}
        }

        let lead = if saving {
            icon(IconName::LoaderCircle, 16., theme.primary_foreground)
        } else {
            icon(IconName::Save, 16., theme.primary_foreground)
        };
        let footer_row = footer(&theme)
            .child(button(
                "hash-ttl-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Ghost,
                saving,
                &theme,
                move |_, window, cx| {
                    let _ = cancel_entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(
                button_frame("hash-ttl-save", ButtonKind::Primary, saving, &theme, move |_, window, cx| {
                    let _ = submit_entity.update(cx, |dialog, cx| dialog.submit(window, cx));
                })
                .gap(ds(6.))
                .child(lead)
                .child(t(cx, "grid.save")),
            );

        let content = v_flex()
            .id("hash-ttl-dialog")
            .debug_selector(|| "hash-ttl-dialog".into())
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
            .child(div().id("hash-ttl-body").flex_none().w_full().px_4().child(body))
            .child(footer_row)
            .when(!saving, |content| {
                content.child(div().absolute().top_2().right_2().child(
                    icon_button("hash-ttl-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme).on_click(
                        move |_, window, cx| {
                            let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        },
                    ),
                ))
            });

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("hash-ttl-surface")
                .debug_selector(|| "hash-ttl-surface".into())
                .w(ds(HASH_TTL_DIALOG_WIDTH))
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
                .focus_trap("hash-ttl-trap", &self.focus),
        )
    }
}

/// Opens the dialog in the overlay dialog layer of `window`. `None` when the window has no layer or a dialog is
/// already open in it.
pub fn open_hash_ttl_dialog(args: HashTtlArgs, window: &mut Window, cx: &mut App) -> Option<Entity<HashTtlDialog>> {
    use gpui_kit::AppContext as _;
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| HashTtlDialog::new(args, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let focus = dialog.read(cx).focus.clone();
    focus.focus(window, cx);
    Some(dialog)
}

/// `startEditHashFieldTtl(field)` and the save flow (`RVV:2397-2440`): opens the dialog for `field`, whose
/// current TTL is `field_ttl`; the pane counts a draft while it is open; a valid Save applies the policy, closes the
/// dialog and reloads with the search kept (`reloadPreservingCollectionSearch`); an error toasts for 3000 ms and the
/// dialog stays open.
pub fn start_edit_hash_field_ttl(
    pane: &mut CollectionPane,
    field: String,
    field_ttl: i64,
    window: &mut Window,
    cx: &mut Context<CollectionPane>,
) -> Option<Entity<HashTtlDialog>> {
    let clock = pane.viewer().upgrade().map(|viewer| viewer.read(cx).clock().clone())?;
    let dialog = open_hash_ttl_dialog(HashTtlArgs { field: field.clone(), field_ttl, clock }, window, cx)?;
    pane.set_hash_ttl_dialog(true, cx);
    cx.subscribe_in(&dialog, window, move |pane, dialog, event: &HashTtlEvent, window, cx| match event {
        HashTtlEvent::Toast(text, ms) => pane.toast(text.clone(), *ms, cx),
        HashTtlEvent::Closed => pane.set_hash_ttl_dialog(false, cx),
        HashTtlEvent::Save(policy) => {
            let write = apply_hash_field_ttl(&**pane.backend(), pane.key(), field.clone(), policy);
            let dialog = dialog.clone();
            cx.spawn_in(window, async move |this, cx| {
                let result = write.await;
                let _ = this.update_in(cx, |pane, window, cx| match result {
                    Ok(()) => {
                        dialog.update(cx, |dialog, cx| dialog.finish(window, cx));
                        pane.set_hash_ttl_dialog(false, cx);
                        // Vue's `try` covers the reload too: a failed one toasts its error (`RVV:2446-2453`).
                        pane.reload_preserving_search_with(
                            LoadOptions::default(),
                            window,
                            cx,
                            |pane, _, cx, outcome| {
                                if let LoadOutcome::Failed(message) = outcome {
                                    pane.toast(message.clone(), TOAST_MS, cx);
                                }
                            },
                        );
                    }
                    Err(message) => {
                        dialog.update(cx, |dialog, cx| dialog.set_saving(false, cx));
                        pane.toast(message, TOAST_MS, cx);
                    }
                });
            })
            .detach();
        }
    })
    .detach();
    Some(dialog)
}
