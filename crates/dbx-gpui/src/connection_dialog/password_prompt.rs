//! The connection password prompt: `stores/connectionPasswordPromptStore.ts:1-65` (FIFO queue,
//! `null` = cancel) and `components/connection/ConnectionPasswordPromptDialog.vue:1-76`,
//! mounted app-wide like `components/layout/AppDialogs.vue:387`.
//!
//! The connect future (on the dbx-core runtime) asks through [`PasswordPromptQueue`]; the UI
//! thread shows one dialog at a time and answers on a oneshot. A dialog that goes away without
//! an answer (its window closed) answers `None`, so the connect fails with
//! `CONNECTION_PASSWORD_REQUIRED_MESSAGE` instead of waiting forever. The typed password is
//! handed to the connect only; nothing here stores or logs it.

use crate::workspace::metrics::ds;
use futures::channel::{mpsc, oneshot};
use futures::future::BoxFuture;
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, svg, App, Context, Entity, FontWeight, Global, IntoElement, Render, Subscription, Window,
};

use super::modal_queue::{self, button, checkbox_row, footer, ActiveModal, ButtonKind, PendingPrompt};
use super::overlay;
use crate::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::DbxTheme;

/// `ConnectionPasswordPromptDialog.vue`: `sm:max-w-[420px]`.
pub const PASSWORD_PROMPT_WIDTH: f32 = 420.;

/// The app's [`PasswordPrompter`] (a `Global`, installed by [`init`]). Cloneable and `Send`, so
/// a connect future on the dbx-core runtime can hold it.
#[derive(Clone)]
pub struct PasswordPromptQueue {
    requests: mpsc::UnboundedSender<PasswordRequest>,
}

impl Global for PasswordPromptQueue {}

struct PasswordRequest {
    connection_id: String,
    connection_name: String,
    responder: oneshot::Sender<Option<PasswordAnswer>>,
}

impl PasswordPromptQueue {
    /// The installed queue, if [`init`] ran.
    pub fn global(cx: &App) -> Option<PasswordPromptQueue> {
        cx.try_global::<PasswordPromptQueue>().cloned()
    }
}

impl PasswordPrompter for PasswordPromptQueue {
    /// `requestPassword`. Resolves to `None` when the user cancels or the UI is gone.
    fn request(&self, connection_id: String, connection_name: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        let (responder, answer) = oneshot::channel();
        let sent = self.requests.unbounded_send(PasswordRequest { connection_id, connection_name, responder }).is_ok();
        async move {
            if sent {
                answer.await.ok().flatten()
            } else {
                None
            }
        }
        .boxed()
    }
}

/// Installs [`PasswordPromptQueue`] and the UI task that feeds the modal queue. Idempotent.
pub fn init(cx: &mut App) {
    if cx.has_global::<PasswordPromptQueue>() {
        return;
    }
    let (requests, mut incoming) = mpsc::unbounded::<PasswordRequest>();
    cx.set_global(PasswordPromptQueue { requests });
    cx.spawn(async move |cx| {
        while let Some(request) = incoming.next().await {
            cx.update(|cx| modal_queue::enqueue(Box::new(request), cx));
        }
    })
    .detach();
}

impl PendingPrompt for PasswordRequest {
    fn is_abandoned(&self) -> bool {
        self.responder.is_canceled()
    }

    fn open(self: Box<Self>, window: &mut Window, cx: &mut App) -> Option<ActiveModal> {
        let request = *self;
        let view = cx.new(|cx| PasswordPromptView::new(request, window, cx));
        // No close button; Esc and outside clicks do nothing (the layer has no such handlers).
        if !overlay::show_prompt(view.clone().into(), ds(PASSWORD_PROMPT_WIDTH), window, cx) {
            return None;
        }
        // `autofocus` (after the layer took focus for itself).
        view.update(cx, |view, cx| view.input.update(cx, |input, cx| input.focus(window, cx)));
        let id = view.entity_id();
        cx.observe_release(&view, move |_, cx| cx.defer(move |cx| modal_queue::finished(id, cx))).detach();
        let weak = view.downgrade();
        Some(ActiveModal {
            view: view.downgrade().into(),
            abandoned: Box::new(move |cx| {
                weak.upgrade().is_none_or(|view| view.read(cx).responder.as_ref().is_none_or(|r| r.is_canceled()))
            }),
        })
    }
}

/// The dialog body for one request. A new view per request resets the input and "Remember
/// password" (Vue `watch(pending)`).
pub struct PasswordPromptView {
    /// Identifies the request (Vue passes it too); the dialog shows the name.
    connection_id: String,
    connection_name: String,
    input: Entity<InputState>,
    remember: bool,
    resolving: bool,
    responder: Option<oneshot::Sender<Option<PasswordAnswer>>>,
    _enter: Subscription,
}

impl PasswordPromptView {
    fn new(request: PasswordRequest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "connection.promptPasswordPlaceholder");
        let input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(placeholder));
        let enter = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                view.submit(window, cx);
            }
        });
        let PasswordRequest { connection_id, connection_name, responder } = request;
        PasswordPromptView {
            connection_id,
            connection_name,
            input,
            remember: false,
            resolving: false,
            responder: Some(responder),
            _enter: enter,
        }
    }

    /// `submit()`: answers with the typed password and the remember choice.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.resolving {
            return;
        }
        self.resolving = true;
        let password = self.input.read(cx).value().to_string();
        self.answer(Some(PasswordAnswer { password, remember: self.remember }), window, cx);
    }

    /// `cancel()`: answers `None`.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.resolving {
            return;
        }
        self.answer(None, window, cx);
    }

    fn answer(&mut self, answer: Option<PasswordAnswer>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(responder) = self.responder.take() {
            let _ = responder.send(answer);
        }
        overlay::close_prompt(cx.entity_id(), window, cx);
        let id = cx.entity_id();
        cx.defer(move |cx| modal_queue::finished(id, cx));
        cx.notify();
    }
}

impl Drop for PasswordPromptView {
    /// Gone without an answer (window closed): cancel, as closing the Vue dialog does.
    fn drop(&mut self) {
        if let Some(responder) = self.responder.take() {
            let _ = responder.send(None);
        }
    }
}

impl Render for PasswordPromptView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let resolving = self.resolving;
        let this = cx.entity().downgrade();
        let on = move |action: fn(&mut PasswordPromptView, &mut Window, &mut Context<PasswordPromptView>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |view, cx| action(view, window, cx));
            }
        };
        let submit = on(PasswordPromptView::submit);
        let cancel = on(PasswordPromptView::cancel);
        let toggle = on(|view, _, cx| {
            view.remember = !view.remember;
            cx.notify();
        });
        let message = t_args(cx, "connection.promptPasswordMessage", &[("connection", &self.connection_name)]);
        let for_id = format!("password-prompt-for-{}", self.connection_id);

        // DialogContent `grid gap-4 p-4 text-sm`; the footer spans the full width below.
        v_flex()
            .debug_selector(|| "password-prompt".into())
            .relative()
            .child(div().absolute().debug_selector(move || for_id.clone()))
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .child(
                // DialogHeader `flex flex-col gap-2`.
                v_flex()
                    .px_4()
                    .gap_2()
                    .child(
                        // DialogTitle `flex items-center gap-2 text-base leading-none font-medium`.
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(svg().path(IconName::KeyRound.path()).size(ds(20.)).text_color(theme.foreground))
                            .child(t(cx, "connection.promptPasswordTitle")),
                    )
                    .child(div().text_color(theme.muted_foreground).child(message)),
            )
            .child(
                // `py-1`: PasswordInput, then the remember checkbox (`mt-3`).
                v_flex()
                    .px_4()
                    .py_1()
                    // `Input.vue` `h-8` (32 px). `Input::h` sizes multi-line inputs only; the
                    // frame height is `Styled::h`.
                    .child(Styled::h(Input::new(&self.input), ds(32.)).mask_toggle().disabled(resolving))
                    .child(div().mt_3().child(checkbox_row(
                        "password-prompt-remember",
                        self.remember,
                        resolving,
                        t(cx, "connection.promptRememberPassword"),
                        &theme,
                        toggle,
                    ))),
            )
            .child(
                footer(&theme)
                    .child(button(
                        "password-prompt-cancel",
                        t(cx, "connection.promptPasswordCancel"),
                        ButtonKind::Outline,
                        resolving,
                        &theme,
                        move |_, window, cx| cancel(window, cx),
                    ))
                    .child(button(
                        "password-prompt-submit",
                        t(cx, "connection.promptPasswordSubmit"),
                        ButtonKind::Primary,
                        resolving,
                        &theme,
                        move |_, window, cx| submit(window, cx),
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{px, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, surface, try_dismiss, window};
    use crate::connection_dialog::modal_queue::{active_view, has_active, pending_count};

    type Answer = BoxFuture<'static, Option<PasswordAnswer>>;

    fn setup(cx: &mut TestAppContext) -> (VisualTestContext, PasswordPromptQueue) {
        let mut cx = window(cx);
        cx.update(|_, cx| init(cx));
        let queue = cx.update(|_, cx| PasswordPromptQueue::global(cx).expect("installed"));
        (cx, queue)
    }

    fn active(cx: &mut VisualTestContext) -> Entity<PasswordPromptView> {
        cx.update(|_, cx| active_view::<PasswordPromptView>(cx)).expect("a password prompt is open")
    }

    fn pending(answer: &mut Answer) -> bool {
        answer.now_or_never().is_none()
    }

    fn typed(cx: &mut VisualTestContext, text: &str) {
        cx.simulate_input(text);
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn password_prompt_requests_are_serialized(cx: &mut TestAppContext) {
        let (mut cx, queue) = setup(cx);
        let mut first: Answer = queue.request("c1".into(), "One".into());
        let mut second: Answer = queue.request("c2".into(), "Two".into());
        cx.run_until_parked();

        // One dialog: the first request; the second waits.
        assert!(cx.debug_bounds("password-prompt-for-c1").is_some());
        assert!(cx.debug_bounds("password-prompt-for-c2").is_none());
        assert_eq!(cx.update(|_, cx| pending_count(cx)), 1);
        assert!(pending(&mut first) && pending(&mut second));

        typed(&mut cx, "pw-one");
        click(&mut cx, "password-prompt-remember");
        assert!(active(&mut cx).read_with(&cx, |view, _| view.remember));
        click(&mut cx, "password-prompt-submit");
        assert_eq!(first.now_or_never(), Some(Some(PasswordAnswer { password: "pw-one".into(), remember: true })));

        // The second opens with the input and "Remember password" reset (`watch(pending)`).
        assert!(cx.debug_bounds("password-prompt-for-c2").is_some());
        let view = active(&mut cx);
        assert_eq!(view.read_with(&cx, |view, _| view.connection_name.clone()), "Two");
        assert!(!view.read_with(&cx, |view, _| view.remember));
        assert!(view.read_with(&cx, |view, cx| view.input.read(cx).value().is_empty()));
        assert!(!view.read_with(&cx, |view, _| view.resolving));
        click(&mut cx, "password-prompt-cancel");
        assert_eq!(second.now_or_never(), Some(None));
        assert!(!cx.update(|_, cx| has_active(cx)));
    }

    #[gpui_kit::test]
    fn password_prompt_matches_vue(cx: &mut TestAppContext) {
        let (mut cx, queue) = setup(cx);
        let mut answer: Answer = queue.request("c1".into(), "One".into());
        cx.run_until_parked();

        assert_eq!(surface(&mut cx).size.width, px(PASSWORD_PROMPT_WIDTH));
        // No close button; Esc and the backdrop do nothing.
        try_dismiss(&mut cx);
        assert!(cx.update(|_, cx| has_active(cx)));
        assert!(pending(&mut answer));

        // Enter submits (the input has focus on open).
        typed(&mut cx, "secret");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(answer.now_or_never(), Some(Some(PasswordAnswer { password: "secret".into(), remember: false })));

        // Both buttons are disabled while resolving.
        let mut answer: Answer = queue.request("c2".into(), "Two".into());
        cx.run_until_parked();
        let view = active(&mut cx);
        view.update(&mut cx, |view, _| view.resolving = true);
        cx.run_until_parked();
        click(&mut cx, "password-prompt-cancel");
        click(&mut cx, "password-prompt-submit");
        click(&mut cx, "password-prompt-remember");
        assert!(pending(&mut answer));
        assert!(!view.read_with(&cx, |view, _| view.remember));

        // Cancel answers None.
        view.update(&mut cx, |view, _| view.resolving = false);
        cx.run_until_parked();
        click(&mut cx, "password-prompt-cancel");
        assert_eq!(answer.now_or_never(), Some(None));
    }

    #[gpui_kit::test]
    fn closed_window_cancels_the_prompt(cx: &mut TestAppContext) {
        let (mut cx, queue) = setup(cx);
        let mut open: Answer = queue.request("c1".into(), "One".into());
        let queued: Answer = queue.request("c2".into(), "Two".into());
        cx.run_until_parked();
        assert!(pending(&mut open));
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert_eq!(open.now_or_never(), Some(None));
        assert_eq!(queued.now_or_never(), Some(None), "no window left: fail closed");
    }

    #[gpui_kit::test]
    fn no_ui_answers_none(cx: &mut TestAppContext) {
        let (requests, incoming) = mpsc::unbounded();
        drop(incoming);
        let queue = PasswordPromptQueue { requests };
        assert_eq!(queue.request("c".into(), "C".into()).now_or_never(), Some(None));
        let _ = cx;
    }
}
