//! A one-field name dialog: Duplicate Structure (`SidebarTreeItemDialogs.vue:464-475`) and Create Schema
//! (`SD:769-780`, P3.2 Task 7).
//!
//! `DialogContent sm:max-w-[<width>px]`: the title, a name input (its placeholder, Enter confirms) and
//! the footer: `dangerDialog.cancel` and `dangerDialog.confirm`, the latter disabled while the trimmed
//! name is blank. A confirm closes the dialog first and then reports the trimmed name
//! (`showDuplicateDialog.value = false` before the run, `RH:4301`); the owner runs the action.

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render,
    Subscription, WeakFocusHandle, Window,
};

use crate::connection_dialog::modal_queue::{button, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon_button, text_input, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// What the dialog shows.
#[derive(Clone, Debug, PartialEq)]
pub struct NamePromptSpec {
    pub title_key: &'static str,
    pub placeholder_key: &'static str,
    /// The input's starting text (`duplicateTableName.value = \`${source.label}_copy\``).
    pub initial: String,
    /// `sm:max-w-[<width>px]`.
    pub width_px: f32,
}

/// What the dialog reports.
#[derive(Clone, Debug, PartialEq)]
pub enum NamePromptEvent {
    /// Enter or Confirm with a non-blank name: the trimmed name. The dialog is already closed.
    Confirm(String),
    /// Cancel, Escape, the X button or an outside press; the dialog is closed.
    Cancel,
}

pub struct NamePromptDialog {
    spec: NamePromptSpec,
    input: Entity<InputState>,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NamePromptEvent> for NamePromptDialog {}

impl NamePromptDialog {
    pub fn new(spec: NamePromptSpec, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, spec.placeholder_key);
        let initial = spec.initial.clone();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(initial));
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                // `@keydown.enter.prevent="confirm…"`.
                if let InputEvent::PressEnter { .. } = event {
                    this.confirm(window, cx);
                }
            }),
            cx.observe(&input, |_, _, cx| cx.notify()),
        ];
        NamePromptDialog {
            spec,
            input,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    /// The raw text of the input.
    pub fn name(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Types `text` into the input (test seam and paste target).
    pub fn set_name(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    /// The input, to focus it.
    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    pub fn spec(&self) -> &NamePromptSpec {
        &self.spec
    }

    /// `:disabled="!name.trim()"`.
    pub fn is_confirm_disabled(&self, cx: &App) -> bool {
        self.input.read(cx).value().trim().is_empty()
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Enter or Confirm: nothing for a blank name (`if (!newName) return`); otherwise the dialog closes
    /// and reports the trimmed name.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.is_confirm_disabled(cx) {
            return;
        }
        let name = self.input.read(cx).value().trim().to_string();
        self.close(window, cx);
        cx.emit(NamePromptEvent::Confirm(name));
    }

    /// Cancel, Escape, the X button, an outside press (`show…Dialog = false`).
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.close(window, cx);
        cx.emit(NamePromptEvent::Cancel);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closed = true;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        // The layer's handle may be the last one, and the emit that follows in this update is lost if
        // the entity is released first (as in the rename and danger dialogs).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }
}

impl Render for NamePromptDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let confirm_disabled = self.is_confirm_disabled(cx);
        let title = t(cx, self.spec.title_key);
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (cancel, cancel_x, confirm) = (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());

        // `DialogTitle`: `text-base leading-none font-medium`.
        let header = v_flex().px_4().child(
            div()
                .debug_selector(|| "name-prompt-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        );
        let body = v_flex()
            .px_4()
            .min_w_0()
            .child(div().debug_selector(|| "name-prompt-input".into()).child(text_input(&self.input)));

        let footer_row = footer(&theme)
            .child(button(
                "name-prompt-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Outline,
                false,
                &theme,
                move |_, window, cx| {
                    let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(button(
                "name-prompt-confirm",
                t(cx, "dangerDialog.confirm"),
                ButtonKind::Primary,
                confirm_disabled,
                &theme,
                move |_, window, cx| {
                    let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
                },
            ));

        let content = v_flex()
            .id("name-prompt-dialog")
            .debug_selector(|| "name-prompt-dialog".into())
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
                    let _ = entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                // A guard prompt stacked above the dialog takes the clicks (R6).
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| dialog.cancel(window, cx));
                }
            })
            .child(header)
            .child(body)
            .child(footer_row)
            .child(
                // The `DialogClose` ghost `icon-sm` button: `absolute top-2 right-2`.
                div().absolute().top_2().right_2().child(
                    icon_button("name-prompt-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(move |_, window, cx| {
                            let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        }),
                ),
            );

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("name-prompt-surface")
                .debug_selector(|| "name-prompt-surface".into())
                .w(ds(self.spec.width_px))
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
                .focus_trap("name-prompt-trap", &self.focus),
        )
    }
}

/// Opens a name dialog in the overlay dialog layer of `window` and focuses its input. `None` when the
/// window has no layer or a dialog is already open in it (nothing shows).
pub fn open_name_prompt(spec: NamePromptSpec, window: &mut Window, cx: &mut App) -> Option<Entity<NamePromptDialog>> {
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| NamePromptDialog::new(spec, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let input = dialog.read(cx).input.clone();
    input.update(cx, |input, cx| input.focus(window, cx));
    Some(dialog)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};

    struct Opened {
        dialog: Entity<NamePromptDialog>,
        events: Rc<RefCell<Vec<NamePromptEvent>>>,
    }

    fn open(cx: &mut VisualTestContext) -> Opened {
        let spec = NamePromptSpec {
            title_key: "contextMenu.duplicateNameTitle",
            placeholder_key: "contextMenu.duplicateNamePlaceholder",
            initial: "users_copy".into(),
            width_px: 400.,
        };
        let events: Rc<RefCell<Vec<NamePromptEvent>>> = Rc::default();
        let sink = events.clone();
        let dialog = cx.update(|window, cx| open_name_prompt(spec, window, cx)).expect("the dialog opens");
        cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &NamePromptEvent, _| sink.borrow_mut().push(event.clone())).detach();
        });
        cx.run_until_parked();
        Opened { dialog, events }
    }

    fn type_name(cx: &mut VisualTestContext, opened: &Opened, text: &str) {
        let dialog = opened.dialog.clone();
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_name(text, window, cx)));
        cx.run_until_parked();
    }

    fn confirm_disabled(cx: &mut VisualTestContext, opened: &Opened) -> bool {
        let dialog = opened.dialog.clone();
        cx.update(|_, cx| dialog.read(cx).is_confirm_disabled(cx))
    }

    /// `:disabled="!duplicateTableName.trim()"` (`SD:472`): a blank name confirms nothing.
    #[gpui_kit::test]
    fn name_prompt_confirm_disabled_when_blank(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let opened = open(&mut cx);
        assert!(!confirm_disabled(&mut cx, &opened), "the seeded name confirms");

        type_name(&mut cx, &opened, "   ");
        assert!(confirm_disabled(&mut cx, &opened), "blank after trimming");
        click(&mut cx, "name-prompt-confirm");
        assert!(opened.events.borrow().is_empty(), "a disabled button reports nothing");
        assert!(cx.debug_bounds("name-prompt-dialog").is_some(), "still open");

        // Cancel closes and reports it.
        click(&mut cx, "name-prompt-cancel");
        assert_eq!(*opened.events.borrow(), [NamePromptEvent::Cancel]);
        assert!(cx.debug_bounds("name-prompt-dialog").is_none(), "closed");
    }

    /// The title, the seed and the width (`SD:465-469`); Enter confirms with the trimmed name and the
    /// dialog closes first (`RH:4299-4301`).
    #[gpui_kit::test]
    fn name_prompt_seeds_and_enter_confirms(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let opened = open(&mut cx);
        assert!(cx.debug_bounds("name-prompt-dialog").is_some());
        assert_eq!(cx.update(|_, cx| opened.dialog.read(cx).name(cx)), "users_copy", "seeded");
        let title = cx.update(|_, cx| t(cx, "contextMenu.duplicateNameTitle").to_string());
        assert!(!title.is_empty());
        let surface = cx.debug_bounds("name-prompt-surface").expect("surface");
        let width = cx.update(|window, _| crate::workspace::metrics::ds_px(400., window));
        assert_eq!(surface.size.width, width, "sm:max-w-[400px]");

        type_name(&mut cx, &opened, "  people_copy ");
        let input = cx.update(|_, cx| opened.dialog.read(cx).input().clone());
        cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(*opened.events.borrow(), [NamePromptEvent::Confirm("people_copy".into())]);
        assert!(cx.update(|_, cx| opened.dialog.read(cx).is_closed()));
        assert!(cx.debug_bounds("name-prompt-dialog").is_none(), "closed on confirm");
    }
}
