//! One generic choice prompt (P3.9 ruling R10): a title, an optional message, muted note boxes and a row
//! of buttons, drawn in the window's prompt layer through the shared modal queue. The transfer start
//! confirm, the ownership prompt (three buttons), the unsaved-changes discard and the task / folder
//! delete confirm are all this prompt (`DataTransferDialog.vue:1407-1485`, `TransferTaskTree.vue:733-750`).
//!
//! [`ask_choice`] answers the id of the pressed button. Esc and the X button answer `None`. A click on
//! the backdrop answers `None` only when [`ChoicePrompt::backdrop_dismisses`] is set: Vue's start,
//! ownership and unsaved dialogs carry `@interact-outside.prevent`, the delete confirm does not. A
//! prompt that cannot be shown, or is dropped, also answers `None` (fail closed).

use futures::channel::oneshot;
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, App, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render, SharedString,
    Window,
};

use crate::connection_dialog::modal_queue::{self, footer, ActiveModal, PendingPrompt};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{button_frame, icon_button, ButtonVariant};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// How a button is drawn (`Button variant=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceTone {
    Outline,
    Secondary,
    Primary,
    Destructive,
}

/// What the prompt shows.
pub struct ChoicePrompt {
    /// `DialogTitle`.
    pub title: SharedString,
    /// `DialogDescription` / the muted paragraph under the title.
    pub message: Option<SharedString>,
    /// Muted `text-xs` notes under the message: boxes ([`ChoicePrompt::boxed_notes`]) or plain lines.
    pub notes: Vec<SharedString>,
    /// `rounded-md border bg-muted/30 px-3 py-2` boxes (the ownership prompt); false is the plain
    /// `<p class="text-xs text-muted-foreground">` of the start confirm. Added to the brief's fields.
    pub boxed_notes: bool,
    /// The footer buttons, left to right: the id the answer carries, the label and the tone.
    pub buttons: Vec<(&'static str, SharedString, ChoiceTone)>,
    /// `sm:max-w-[N px]` of the dialog, in design px.
    pub width: f32,
    /// A click on the backdrop answers `None` (no `@interact-outside.prevent`). Deviation from the brief's
    /// interface, which lists no such field: Vue's three transfer confirms prevent it.
    pub backdrop_dismisses: bool,
}

/// Opens the prompt behind any prompt already on screen. The receiver gets the pressed button's id, or
/// `None` for Esc, X, a dismissing backdrop click, or a prompt that could not be shown. Dropping the
/// receiver withdraws the prompt.
pub fn ask_choice(prompt: ChoicePrompt, cx: &mut App) -> oneshot::Receiver<Option<&'static str>> {
    let (answer, receiver) = oneshot::channel();
    modal_queue::enqueue(Box::new(QueuedChoice { prompt, answer }), cx);
    receiver
}

struct QueuedChoice {
    prompt: ChoicePrompt,
    answer: oneshot::Sender<Option<&'static str>>,
}

impl PendingPrompt for QueuedChoice {
    fn is_abandoned(&self) -> bool {
        self.answer.is_canceled()
    }

    fn open(self: Box<Self>, window: &mut Window, cx: &mut App) -> Option<ActiveModal> {
        use gpui_kit::AppContext as _;
        let QueuedChoice { prompt, answer } = *self;
        let width = prompt.width;
        let view: Entity<ChoicePromptView> =
            cx.new(|cx| ChoicePromptView { prompt, focus: cx.focus_handle(), answer: Some(answer) });
        if !overlay::show_prompt(view.clone().into(), ds(width), window, cx) {
            return None;
        }
        let focus = view.read(cx).focus.clone();
        focus.focus(window, cx);
        let id = view.entity_id();
        cx.observe_release(&view, move |_, cx| cx.defer(move |cx| modal_queue::finished(id, cx))).detach();
        let weak = view.downgrade();
        Some(ActiveModal {
            view: view.downgrade().into(),
            abandoned: Box::new(move |cx| {
                weak.upgrade().is_none_or(|view| view.read(cx).answer.as_ref().is_none_or(|a| a.is_canceled()))
            }),
        })
    }
}

/// The prompt's view. A new view per request.
pub struct ChoicePromptView {
    prompt: ChoicePrompt,
    focus: FocusHandle,
    answer: Option<oneshot::Sender<Option<&'static str>>>,
}

impl ChoicePromptView {
    /// Answers once and closes the layer.
    fn resolve(&mut self, choice: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(answer) = self.answer.take() else { return };
        let _ = answer.send(choice);
        overlay::close_prompt(cx.entity_id(), window, cx);
        let id = cx.entity_id();
        cx.defer(move |cx| modal_queue::finished(id, cx));
        cx.notify();
    }

    /// The ids of the buttons, in order (tests).
    pub fn button_ids(&self) -> Vec<&'static str> {
        self.prompt.buttons.iter().map(|(id, _, _)| *id).collect()
    }
}

impl Drop for ChoicePromptView {
    /// Gone without an answer (window closed): `None`.
    fn drop(&mut self) {
        if let Some(answer) = self.answer.take() {
            let _ = answer.send(None);
        }
    }
}

impl Render for ChoicePromptView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let this = cx.entity().downgrade();
        let dismiss = {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |view, cx| view.resolve(None, window, cx));
            }
        };

        // `DialogHeader`: `flex flex-col gap-2`; `DialogTitle` `text-base leading-none font-medium`.
        let mut header = v_flex().px_4().gap_2().child(
            div()
                .debug_selector(|| "choice-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(self.prompt.title.clone()),
        );
        let boxed = self.prompt.boxed_notes;
        let message = self.prompt.message.clone().map(|message| {
            div()
                .debug_selector(|| "choice-message".into())
                .min_w_0()
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(theme.muted_foreground)
                .child(message)
        });
        // The ownership prompt's message is a body paragraph beside the boxes (`space-y-3`), not part
        // of the `DialogHeader`; the other prompts keep it in the header (`DialogDescription`).
        let (header_message, body_message) = if boxed { (None, message) } else { (message, None) };
        if let Some(message) = header_message {
            header = header.child(message);
        }
        let notes = (body_message.is_some() || !self.prompt.notes.is_empty()).then(|| {
            v_flex().px_4().gap(ds(12.)).children(body_message).children(self.prompt.notes.iter().enumerate().map(
                |(index, note)| {
                    div()
                        .debug_selector(move || format!("choice-note-{index}"))
                        .when(boxed, |note| {
                            note.px(ds(12.))
                                .py(ds(8.))
                                .rounded(theme.radius_md)
                                .border_1()
                                .border_color(theme.border)
                                .bg(with_opacity(theme.muted, 0.3))
                        })
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child(note.clone())
                },
            ))
        });

        let buttons = self.prompt.buttons.iter().map(|(id, label, tone)| {
            let id: &'static str = *id;
            let this = this.clone();
            let variant = match tone {
                ChoiceTone::Outline => ButtonVariant::Outline,
                // `Default` carries no hover of its own, so the secondary hover below is the only one
                // (gpui asserts a single `.hover()` per element).
                ChoiceTone::Primary | ChoiceTone::Secondary => ButtonVariant::Default,
                ChoiceTone::Destructive => ButtonVariant::Destructive,
            };
            let button = button_frame(format!("choice-{id}"), variant, false, &theme)
                .h(ds(28.))
                .px(ds(10.))
                .gap(ds(4.))
                .text_size(ds(12.8))
                .line_height(ds(16.))
                .child(label.clone());
            // `variant="secondary"`: `bg-secondary text-secondary-foreground hover:bg-secondary/80`.
            let button = if *tone == ChoiceTone::Secondary {
                let secondary = theme.secondary;
                button
                    .bg(secondary)
                    .border_color(gpui_kit::rgba(0x00000000))
                    .text_color(theme.secondary_foreground)
                    .hover(move |style| style.bg(with_opacity(secondary, 0.8)))
            } else {
                button
            };
            button.on_click(move |_, window, cx| {
                let _ = this.update(cx, |view, cx| view.resolve(Some(id), window, cx));
            })
        });

        let on_escape = this.clone();
        let outside = dismiss.clone();
        let backdrop = self.prompt.backdrop_dismisses;
        // `DialogContent`: `relative grid gap-4 p-4 text-sm`; the footer spans the full width below.
        v_flex()
            .id("choice-prompt")
            .debug_selector(|| "choice-prompt".into())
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
                    let _ = on_escape.update(cx, |view, cx| view.resolve(None, window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                if backdrop {
                    outside(window, cx);
                }
            })
            .child(header)
            .children(notes)
            .child(footer(&theme).children(buttons))
            .child(
                // The `DialogClose` ghost `icon-sm` button: `absolute top-2 right-2`.
                div().absolute().top_2().right_2().child(
                    icon_button("choice-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(move |_, window, cx| dismiss(window, cx)),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};
    use crate::connection_dialog::modal_queue::{active_view, has_active};

    fn prompt(backdrop: bool) -> ChoicePrompt {
        ChoicePrompt {
            title: "Confirm".into(),
            message: Some("Are you sure?".into()),
            notes: vec!["A note".into()],
            boxed_notes: true,
            buttons: vec![
                ("cancel", "Cancel".into(), ChoiceTone::Outline),
                ("skip", "Skip".into(), ChoiceTone::Secondary),
                ("go", "Go".into(), ChoiceTone::Primary),
            ],
            width: 420.,
            backdrop_dismisses: backdrop,
        }
    }

    fn open(cx: &mut VisualTestContext, prompt: ChoicePrompt) -> oneshot::Receiver<Option<&'static str>> {
        let receiver = cx.update(|_, cx| ask_choice(prompt, cx));
        cx.run_until_parked();
        receiver
    }

    /// Every tone renders: a second `.hover()` on a button would trip gpui's debug assertion here.
    #[gpui_kit::test]
    fn every_tone_renders(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let mut every = prompt(false);
        every.buttons = vec![
            ("outline", "Outline".into(), ChoiceTone::Outline),
            ("secondary", "Secondary".into(), ChoiceTone::Secondary),
            ("primary", "Primary".into(), ChoiceTone::Primary),
            ("destructive", "Destructive".into(), ChoiceTone::Destructive),
        ];
        let _receiver = open(&mut cx, every);
        for (id, selector) in [
            ("outline", "choice-outline"),
            ("secondary", "choice-secondary"),
            ("primary", "choice-primary"),
            ("destructive", "choice-destructive"),
        ] {
            let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} rendered"));
            let want = cx.update(|window, _| crate::workspace::metrics::ds_px(28., window));
            assert!((f32::from(bounds.size.height) - f32::from(want)).abs() < 0.5, "{id} button is h-7");
        }
    }

    /// The boxed (ownership) prompt: title to message 16 px, message to the first box 12 px.
    #[gpui_kit::test]
    fn boxed_prompt_stacks_message_in_the_body(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let _receiver = open(&mut cx, prompt(false));
        let title = cx.debug_bounds("choice-title").expect("title");
        let message = cx.debug_bounds("choice-message").expect("message");
        let note = cx.debug_bounds("choice-note-0").expect("note");
        let near = |a: gpui_kit::Pixels, b: gpui_kit::Pixels| (f32::from(a) - f32::from(b)).abs() < 1.5;
        let (sixteen, twelve) = cx.update(|window, _| {
            (crate::workspace::metrics::ds_px(16., window), crate::workspace::metrics::ds_px(12., window))
        });
        assert!(near(message.origin.y - title.bottom(), sixteen), "title to message");
        assert!(near(note.origin.y - message.bottom(), twelve), "message to note");
    }

    #[gpui_kit::test]
    fn esc_returns_none(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let mut receiver = open(&mut cx, prompt(false));
        assert!(cx.update(|_, cx| has_active(cx)));
        assert!(cx.debug_bounds("choice-prompt").is_some());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(receiver.try_recv().expect("sender alive"), Some(None));
        assert!(!cx.update(|_, cx| has_active(cx)), "the prompt closed");
    }

    #[gpui_kit::test]
    fn button_returns_its_id(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let mut receiver = open(&mut cx, prompt(false));
        let ids = cx
            .update(|_, cx| active_view::<ChoicePromptView>(cx).map(|view| view.read(cx).button_ids()))
            .expect("a choice prompt is open");
        assert_eq!(ids, vec!["cancel", "skip", "go"]);
        click(&mut cx, "choice-skip");
        assert_eq!(receiver.try_recv().expect("sender alive"), Some(Some("skip")));
    }

    #[gpui_kit::test]
    fn x_returns_none_and_backdrop_follows_the_flag(cx: &mut TestAppContext) {
        use gpui_kit::{point, px, Modifiers};
        let mut cx = window(cx);
        // `@interact-outside.prevent`: the backdrop does nothing.
        let mut receiver = open(&mut cx, prompt(false));
        cx.simulate_click(point(px(20.), px(780.)), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(receiver.try_recv().expect("sender alive"), None, "still waiting");
        click(&mut cx, "choice-close");
        assert_eq!(receiver.try_recv().expect("sender alive"), Some(None));

        // No modifier: the backdrop dismisses.
        let mut receiver = open(&mut cx, prompt(true));
        cx.simulate_click(point(px(20.), px(780.)), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(receiver.try_recv().expect("sender alive"), Some(None));
    }
}
