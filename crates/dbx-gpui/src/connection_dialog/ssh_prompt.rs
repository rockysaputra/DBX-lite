//! SSH prompts during connect / test: the dbx-core gateways (`dbx_core::db::ssh_prompt`) bridged
//! to modals, as `src-tauri/src/commands/ssh_prompt.rs:100-227` bridges them to
//! `components/ssh/SshHostKeyPromptDialog.vue:1-362` (mounted by `AppDialogs.vue:386`).
//!
//! - The prompt gateway is a bounded channel of 16 (the Tauri bridge size). A UI task drains it
//!   into the shared prompt-modal queue; the connect future waits on its oneshot off the UI
//!   thread.
//! - Fail closed: a prompt that cannot be shown, or whose modal goes away unanswered (window
//!   closed), answers `Reject`. Nothing ever accepts by default.
//! - A 5 s sweeper drops prompts whose backend stopped waiting and closes such a modal
//!   (Tauri's `ssh-prompt-dismiss`).
//! - Host-key notices become 6 s toasts (`handleNotice`).

use crate::workspace::metrics::{ds, ds_px};
use std::time::Duration;

use dbx_core::db::ssh_prompt::{
    install_ssh_notice_gateway, install_ssh_prompt_gateway, SshHostKeyNotice, SshHostKeyNoticeKind, SshPromptAnswer,
    SshPromptEnvelope, SshPromptKind, SshPromptRequest,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, px, svg, AnyElement, App, Context, Entity, FontWeight, Global, IntoElement, Render, SharedString,
    Subscription, Window,
};
use tokio::sync::{mpsc, oneshot};

use super::modal_queue::{self, button, checkbox_row, footer, ActiveModal, ButtonKind, PendingPrompt};
use super::overlay;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;

/// `src-tauri/src/commands/ssh_prompt.rs:105`: `mpsc::channel(16)`.
pub const SSH_PROMPT_CHANNEL_SIZE: usize = 16;
/// The Tauri sweeper interval.
pub const SSH_PROMPT_SWEEP_INTERVAL: Duration = Duration::from_secs(5);
/// `toast(message, 6000)` in `handleNotice`.
pub const SSH_NOTICE_TOAST_DURATION: Duration = Duration::from_millis(6000);
/// `max-w-[32rem]`.
pub const SSH_PROMPT_WIDTH: f32 = 512.;
/// `max-h-[min(36rem,calc(var(--dbx-viewport-height)-2rem))]` (SshHostKeyPromptDialog.vue:280):
/// the 36rem part; the viewport part is applied at render.
pub const SSH_PROMPT_MAX_HEIGHT: f32 = 576.;

struct SshGatewaysInstalled;

impl Global for SshGatewaysInstalled {}

/// Installs both dbx-core gateways once, with the UI tasks that forward prompts to the modal
/// queue and notices to toasts, and the sweeper.
pub fn init(cx: &mut App) {
    if cx.has_global::<SshGatewaysInstalled>() {
        return;
    }
    cx.set_global(SshGatewaysInstalled);

    let (prompts, mut incoming) = mpsc::channel::<SshPromptEnvelope>(SSH_PROMPT_CHANNEL_SIZE);
    install_ssh_prompt_gateway(prompts);
    cx.spawn(async move |cx| {
        while let Some(envelope) = incoming.recv().await {
            cx.update(|cx| enqueue(envelope, cx));
        }
    })
    .detach();

    let (notices, mut incoming_notices) = mpsc::channel::<SshHostKeyNotice>(SSH_PROMPT_CHANNEL_SIZE);
    install_ssh_notice_gateway(notices);
    cx.spawn(async move |cx| {
        while let Some(notice) = incoming_notices.recv().await {
            cx.update(|cx| show_notice(&notice, cx));
        }
    })
    .detach();

    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(SSH_PROMPT_SWEEP_INTERVAL).await;
        cx.update(modal_queue::sweep);
    })
    .detach();
}

/// Queues one gateway envelope for its modal.
pub(crate) fn enqueue(envelope: SshPromptEnvelope, cx: &mut App) {
    let SshPromptEnvelope { request, responder } = envelope;
    modal_queue::enqueue(Box::new(PendingSsh { request, responder: Some(responder) }), cx);
}

/// `handleNotice`: the translated notice as a 6 s toast.
pub(crate) fn show_notice(notice: &SshHostKeyNotice, cx: &mut App) {
    let port = notice.port.to_string();
    let args = [("host", notice.host.as_str()), ("port", port.as_str())];
    let key = match notice.kind {
        SshHostKeyNoticeKind::Changed => "connection.sshHostKeyNoticeChanged",
        SshHostKeyNoticeKind::Rejected => "connection.sshHostKeyNoticeRejected",
        SshHostKeyNoticeKind::LearnFailed => "connection.sshHostKeyNoticeLearnFailed",
    };
    let message = t_args(cx, key, &args);
    Toast::show(message, SSH_NOTICE_TOAST_DURATION, cx);
}

/// A request waiting in the queue. Dropped unshown, it answers `Reject`.
struct PendingSsh {
    request: SshPromptRequest,
    responder: Option<oneshot::Sender<SshPromptAnswer>>,
}

impl Drop for PendingSsh {
    fn drop(&mut self) {
        if let Some(responder) = self.responder.take() {
            let _ = responder.send(SshPromptAnswer::Reject);
        }
    }
}

impl PendingPrompt for PendingSsh {
    fn is_abandoned(&self) -> bool {
        self.responder.as_ref().is_none_or(oneshot::Sender::is_closed)
    }

    fn open(mut self: Box<Self>, window: &mut Window, cx: &mut App) -> Option<ActiveModal> {
        let request = self.request.clone();
        let responder = self.responder.take();
        let view = cx.new(|cx| SshPromptView::new(request, responder, window, cx));
        // Blocking: no close button, Esc and outside clicks do nothing. Not shown: the view
        // drops here and answers `Reject`.
        if !overlay::show_prompt(view.clone().into(), ds(SSH_PROMPT_WIDTH), window, cx) {
            return None;
        }
        view.update(cx, |view, cx| {
            if let Some(input) = &view.secret {
                input.update(cx, |input, cx| input.focus(window, cx));
            }
        });
        let id = view.entity_id();
        cx.observe_release(&view, move |_, cx| cx.defer(move |cx| modal_queue::finished(id, cx))).detach();
        let weak = view.downgrade();
        Some(ActiveModal {
            view: view.downgrade().into(),
            abandoned: Box::new(move |cx| {
                weak.upgrade()
                    .is_none_or(|view| view.read(cx).responder.as_ref().is_none_or(oneshot::Sender::is_closed))
            }),
        })
    }
}

/// The modal for one request. A new view per request resets "remember" to checked and the
/// secret to empty (`resetPromptState`).
pub struct SshPromptView {
    request: SshPromptRequest,
    remember: bool,
    secret: Option<Entity<InputState>>,
    resolving: bool,
    responder: Option<oneshot::Sender<SshPromptAnswer>>,
    _subscriptions: Vec<Subscription>,
}

impl SshPromptView {
    fn new(
        request: SshPromptRequest,
        responder: Option<oneshot::Sender<SshPromptAnswer>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();
        let secret = (request.kind == SshPromptKind::SecretInput).then(|| {
            let placeholder = t(cx, "connection.sshInteractivePlaceholder");
            let input = cx.new(|cx| InputState::new(window, cx).masked(!request.echo).placeholder(placeholder));
            subscriptions.push(cx.subscribe_in(&input, window, |view, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => view.submit_secret(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }));
            input
        });
        SshPromptView { request, remember: true, secret, resolving: false, responder, _subscriptions: subscriptions }
    }

    fn secret_value(&self, cx: &App) -> String {
        self.secret.as_ref().map(|input| input.read(cx).value().to_string()).unwrap_or_default()
    }

    /// `resolve(action)`: answers once, then closes and lets the next prompt open.
    fn resolve(&mut self, answer: SshPromptAnswer, window: &mut Window, cx: &mut Context<Self>) {
        if self.resolving {
            return;
        }
        self.resolving = true;
        if let Some(responder) = self.responder.take() {
            // A backend that already gave up drops the answer; the dialog still closes.
            let _ = responder.send(answer);
        }
        overlay::close_prompt(cx.entity_id(), window, cx);
        let id = cx.entity_id();
        cx.defer(move |cx| modal_queue::finished(id, cx));
        cx.notify();
    }

    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remember = self.remember;
        self.resolve(SshPromptAnswer::Accept { remember }, window, cx);
    }

    fn accept_session_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember = false;
        self.resolve(SshPromptAnswer::Accept { remember: false }, window, cx);
    }

    fn accept_and_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember = true;
        self.resolve(SshPromptAnswer::Accept { remember: true }, window, cx);
    }

    fn reject(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.resolve(SshPromptAnswer::Reject, window, cx);
    }

    /// `submitSecret`: the Submit button is disabled while the code is empty; Enter is not.
    fn submit_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let secret = self.secret_value(cx);
        self.resolve(SshPromptAnswer::Secret(secret), window, cx);
    }
}

impl Drop for SshPromptView {
    /// Gone without an answer (window closed): `Reject`, never a silent accept.
    fn drop(&mut self) {
        if let Some(responder) = self.responder.take() {
            let _ = responder.send(SshPromptAnswer::Reject);
        }
    }
}

/// `fingerprintBody`: drops a leading `SHA256:` (case-insensitive).
fn fingerprint_body(value: Option<&str>) -> String {
    let value = value.unwrap_or_default();
    match value.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("SHA256:") => value[7..].to_string(),
        _ => value.to_string(),
    }
}

fn or_dash(value: Option<&str>) -> String {
    value.filter(|value| !value.is_empty()).unwrap_or("—").to_string()
}

/// The two label / value rows of the host-key (or worker upload) box, SshHostKeyPromptDialog.vue:316-325.
fn detail_rows(request: &SshPromptRequest) -> [(&'static str, String); 2] {
    if request.kind == SshPromptKind::WorkerUploadConsent {
        [
            ("connection.sshWorkerUploadConsentDigest", or_dash(request.fingerprint.as_deref())),
            ("connection.sshWorkerUploadConsentPath", or_dash(request.prompt.as_deref())),
        ]
    } else {
        [
            ("connection.sshHostKeyVerifyKeyType", or_dash(request.key_type.as_deref())),
            ("connection.sshHostKeyVerifyFingerprint", or_dash(request.fingerprint.as_deref())),
        ]
    }
}

/// `break-all font-mono text-xs font-medium leading-5`.
fn mono(text: String) -> gpui_kit::Div {
    div().font_family("Menlo").text_size(ds(12.)).line_height(ds(20.)).font_weight(FontWeight::MEDIUM).child(text)
}

impl Render for SshPromptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let max_height = ds_px(SSH_PROMPT_MAX_HEIGHT, window)
            .min(window.viewport_size().height - ds_px(overlay::VIEWPORT_MARGIN * 2., window))
            .max(px(0.));
        let request = &self.request;
        let kind = request.kind;
        let port = request.port.to_string();
        let host_port = [("host", request.host.as_str()), ("port", port.as_str())];
        let (title_key, message_key) = match kind {
            SshPromptKind::SecretInput => ("connection.sshInteractiveTitle", "connection.sshInteractiveMessage"),
            SshPromptKind::WorkerUploadConsent => {
                ("connection.sshWorkerUploadConsentTitle", "connection.sshWorkerUploadConsentMessage")
            }
            SshPromptKind::HostKeyChanged => {
                ("connection.sshHostKeyChangedTitle", "connection.sshHostKeyChangedMessage")
            }
            SshPromptKind::HostKeyVerify => ("connection.sshHostKeyVerifyTitle", "connection.sshHostKeyVerifyMessage"),
        };
        let resolving = self.resolving;
        let this = cx.entity().downgrade();
        let on = move |action: fn(&mut SshPromptView, &mut Window, &mut Context<SshPromptView>)| {
            let this = this.clone();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |view, cx| action(view, window, cx));
            }
        };

        let mut body: Vec<AnyElement> = Vec::new();
        match kind {
            SshPromptKind::HostKeyChanged => {
                let destructive = theme.destructive;
                let key_type = or_dash(request.key_type.as_deref());
                body.push(
                    v_flex()
                        .gap_3()
                        .child(
                            div()
                                .debug_selector(|| "ssh-prompt-changed-warning".into())
                                .flex()
                                .items_start()
                                .gap_2()
                                .rounded(theme.radius_md)
                                .border_1()
                                .border_color(with_opacity(destructive, 0.3))
                                .bg(with_opacity(destructive, 0.1))
                                .px_3()
                                .py_2()
                                .text_color(destructive)
                                .child(
                                    svg()
                                        .path(IconName::TriangleAlert.path())
                                        .size(ds(16.))
                                        .mt(ds(2.))
                                        .flex_shrink_0()
                                        .text_color(destructive),
                                )
                                .child(
                                    v_flex()
                                        .gap(ds(2.))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(t(cx, "connection.sshHostKeyChangedTitle")),
                                        )
                                        .child(div().text_color(with_opacity(destructive, 0.9)).child(t_args(
                                            cx,
                                            "connection.sshHostKeyChangedMessage",
                                            &host_port,
                                        ))),
                                ),
                        )
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    v_flex()
                                        .gap_1()
                                        .child(div().text_color(theme.muted_foreground).child(t_args(
                                            cx,
                                            "connection.sshHostKeyChangedCurrent",
                                            &[("keyType", key_type.as_str())],
                                        )))
                                        .child(
                                            mono(or_dash(Some(&fingerprint_body(request.fingerprint.as_deref()))))
                                                .rounded(theme.radius_md)
                                                .border_1()
                                                .border_color(theme.border)
                                                .bg(with_opacity(theme.muted, 0.4))
                                                .px_3()
                                                .py_2(),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_color(destructive)
                                                .child(t(cx, "connection.sshHostKeyChangedSaved")),
                                        )
                                        .child(
                                            mono(or_dash(Some(&fingerprint_body(
                                                request.previous_fingerprint.as_deref(),
                                            ))))
                                            .rounded(theme.radius_md)
                                            .border_1()
                                            .border_color(with_opacity(destructive, 0.3))
                                            .bg(with_opacity(destructive, 0.1))
                                            .text_color(destructive)
                                            .px_3()
                                            .py_2(),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(ds(12.))
                                        .line_height(ds(16.))
                                        .text_color(theme.muted_foreground)
                                        .child(t(cx, "connection.sshHostKeyChangedWarning")),
                                ),
                        )
                        .into_any_element(),
                );
            }
            SshPromptKind::HostKeyVerify | SshPromptKind::WorkerUploadConsent => {
                let worker = kind == SshPromptKind::WorkerUploadConsent;
                let rows = detail_rows(request);
                body.push(
                    v_flex()
                        .debug_selector(|| "ssh-prompt-key-details".into())
                        .gap_3()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(theme.border)
                        .bg(with_opacity(theme.muted, 0.4))
                        .p_3()
                        .children(rows.into_iter().map(|(label, value)| {
                            v_flex()
                                .gap_1()
                                .child(div().text_color(theme.muted_foreground).child(t(cx, label)))
                                .child(mono(value))
                        }))
                        .into_any_element(),
                );
                let this = cx.entity().downgrade();
                let label = if worker {
                    "connection.sshWorkerUploadConsentRemember"
                } else {
                    "connection.sshHostKeyVerifyRemember"
                };
                body.push(
                    checkbox_row("ssh-prompt-remember", self.remember, false, t(cx, label), &theme, move |_, cx| {
                        let _ = this.update(cx, |view, cx| {
                            view.remember = !view.remember;
                            cx.notify();
                        });
                    })
                    .into_any_element(),
                );
            }
            SshPromptKind::SecretInput => {
                let prompt = request
                    .prompt
                    .clone()
                    .filter(|prompt| !prompt.is_empty())
                    .map(SharedString::from)
                    .unwrap_or_else(|| t(cx, "connection.sshInteractiveDefaultPrompt"));
                let mut secret = v_flex().gap_2().child(div().text_color(theme.muted_foreground).child(prompt));
                if let Some(input) = &self.secret {
                    // `SshHostKeyPromptDialog.vue:334` native `<input>`: `rounded-md border px-3 py-2
                    // font-mono text-sm`, 8 + 20 (`text-sm` line) + 8 + 2 border = 38 px tall.
                    // gpui-component's default (medium) input is `h-8 px-2.5`.
                    secret = secret.child(
                        Styled::h(Input::new(input), ds(38.)).px(ds(12.)).text_size(ds(14.)).font_family("Menlo"),
                    );
                }
                body.push(secret.into_any_element());
            }
        }

        let reject_key = match kind {
            SshPromptKind::SecretInput => "connection.sshInteractiveCancel",
            SshPromptKind::WorkerUploadConsent => "connection.sshWorkerUploadConsentReject",
            SshPromptKind::HostKeyChanged => "connection.sshHostKeyChangedClose",
            SshPromptKind::HostKeyVerify => "connection.sshHostKeyVerifyReject",
        };
        let mut buttons = vec![button(
            "ssh-prompt-reject",
            t(cx, reject_key),
            ButtonKind::Outline,
            resolving,
            &theme,
            on(SshPromptView::reject),
        )];
        match kind {
            SshPromptKind::HostKeyChanged => {
                buttons.push(button(
                    "ssh-prompt-continue",
                    t(cx, "connection.sshHostKeyChangedContinue"),
                    ButtonKind::Outline,
                    resolving,
                    &theme,
                    on(SshPromptView::accept_session_only),
                ));
                buttons.push(button(
                    "ssh-prompt-update",
                    t(cx, "connection.sshHostKeyChangedUpdate"),
                    ButtonKind::Primary,
                    resolving,
                    &theme,
                    on(SshPromptView::accept_and_update),
                ));
            }
            SshPromptKind::SecretInput => buttons.push(button(
                "ssh-prompt-submit",
                t(cx, "connection.sshInteractiveSubmit"),
                ButtonKind::Primary,
                resolving || self.secret_value(cx).is_empty(),
                &theme,
                on(SshPromptView::submit_secret),
            )),
            SshPromptKind::HostKeyVerify | SshPromptKind::WorkerUploadConsent => buttons.push(button(
                "ssh-prompt-accept",
                t(
                    cx,
                    if kind == SshPromptKind::WorkerUploadConsent {
                        "connection.sshWorkerUploadConsentAccept"
                    } else {
                        "connection.sshHostKeyVerifyAccept"
                    },
                ),
                ButtonKind::Primary,
                resolving,
                &theme,
                on(SshPromptView::accept),
            )),
        }

        // DialogContent `flex flex-col gap-4 p-4 text-sm`, the footer full width below.
        // DialogContent `flex max-h-[min(36rem, viewport-2rem)] flex-col overflow-hidden`: the
        // header and the footer keep their height, the body scrolls.
        v_flex()
            .debug_selector(|| "ssh-prompt".into())
            .w_full()
            .max_h(max_height)
            .min_h_0()
            .overflow_hidden()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .child(
                v_flex()
                    .flex_shrink_0()
                    .px_4()
                    .gap_2()
                    .child(
                        div()
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, title_key)),
                    )
                    .child(div().text_color(theme.muted_foreground).child(t_args(cx, message_key, &host_port))),
            )
            // `min-h-0 flex-1 space-y-3 overflow-y-auto py-1`.
            .child(
                v_flex()
                    .id("ssh-prompt-body")
                    .debug_selector(|| "ssh-prompt-body".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_4()
                    .py_1()
                    .gap_3()
                    .children(body),
            )
            .child(footer(&theme).flex_shrink_0().children(buttons))
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::db::ssh_prompt::{
        clear_ssh_notice_gateway, clear_ssh_prompt_gateway, host_key_changed_request, host_key_verify_request,
        request_ssh_prompt, secret_input_request,
    };
    use gpui_kit::{px, TestAppContext, VisualTestContext};
    use tokio::sync::oneshot::error::TryRecvError;

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, surface, try_dismiss, window};
    use crate::connection_dialog::modal_queue::{active_view, has_active, pending_count, sweep};

    type Answer = oneshot::Receiver<SshPromptAnswer>;

    /// Queues `request` as the gateway task would, without the process-wide gateway (tests run
    /// in parallel; only `ssh_prompt_gateway_installed_by_init` installs it).
    fn prompt(cx: &mut VisualTestContext, request: SshPromptRequest) -> Answer {
        let (responder, answer) = oneshot::channel();
        cx.update(|_, cx| enqueue(SshPromptEnvelope { request, responder }, cx));
        cx.run_until_parked();
        answer
    }

    fn verify() -> SshPromptRequest {
        host_key_verify_request("db.example", 22, Some("ssh-ed25519".into()), Some("SHA256:abcDEF".into()))
    }

    fn view(cx: &mut VisualTestContext) -> Entity<SshPromptView> {
        cx.update(|_, cx| active_view::<SshPromptView>(cx)).expect("an SSH prompt is open")
    }

    fn waiting(answer: &mut Answer) -> bool {
        matches!(answer.try_recv(), Err(TryRecvError::Empty))
    }

    #[gpui_kit::test]
    fn ssh_prompt_gateway_installed_by_init(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        cx.update(|_, cx| init(cx));
        let mut answer = request_ssh_prompt(verify()).expect("init installs the gateway");
        cx.run_until_parked();
        assert!(cx.debug_bounds("ssh-prompt").is_some(), "the modal opens");
        assert!(waiting(&mut answer));
        click(&mut cx, "ssh-prompt-reject");
        assert!(matches!(answer.try_recv(), Ok(SshPromptAnswer::Reject)));
        clear_ssh_prompt_gateway();
        clear_ssh_notice_gateway();
        assert!(request_ssh_prompt(verify()).is_none(), "cleared: fail closed");
    }

    #[gpui_kit::test]
    fn ssh_host_key_modal_accept_remember(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let mut answer = prompt(&mut cx, verify());
        assert_eq!(surface(&mut cx).size.width, px(SSH_PROMPT_WIDTH));
        assert!(cx.debug_bounds("ssh-prompt-key-details").is_some());
        let request = view(&mut cx).read_with(&cx, |view, _| view.request.clone());
        assert_eq!(
            detail_rows(&request),
            [
                ("connection.sshHostKeyVerifyKeyType", "ssh-ed25519".to_string()),
                ("connection.sshHostKeyVerifyFingerprint", "SHA256:abcDEF".to_string()),
            ]
        );
        assert!(view(&mut cx).read_with(&cx, |view, _| view.remember), "remember defaults to checked");
        assert!(cx.debug_bounds("ssh-prompt-continue").is_none());

        // Blocking: no close button, Esc and the backdrop do nothing.
        try_dismiss(&mut cx);
        assert!(waiting(&mut answer));

        click(&mut cx, "ssh-prompt-accept");
        assert!(matches!(answer.try_recv(), Ok(SshPromptAnswer::Accept { remember: true })));
        assert!(!cx.update(|_, cx| has_active(cx)));
    }

    /// `max-h-[min(36rem, viewport-2rem)]` with a scrolling body (SshHostKeyPromptDialog.vue:280,
    /// 288): in a short window the footer stays inside the surface, so the prompt can be answered.
    #[gpui_kit::test]
    fn ssh_prompt_height_is_capped_and_the_body_scrolls(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        cx.simulate_resize(gpui_kit::size(px(1280.), px(300.)));
        cx.run_until_parked();
        let _answer = prompt(
            &mut cx,
            host_key_changed_request(
                "db.example",
                22,
                Some("ssh-ed25519".into()),
                Some("SHA256:new".into()),
                Some("SHA256:old".into()),
            ),
        );
        let surface = surface(&mut cx);
        assert!(surface.size.height <= px(300. - 32.) + px(1.), "{:?}", surface.size.height);
        let reject = cx.debug_bounds("ssh-prompt-reject").expect("the footer is drawn");
        assert!(surface.contains(&reject.center()), "the footer stays visible");
        let body = cx.debug_bounds("ssh-prompt-body").expect("the body");
        assert!(body.bottom() <= reject.top(), "the body shrinks above the footer");

        // A tall window: at most 36rem.
        cx.simulate_resize(gpui_kit::size(px(1280.), px(2000.)));
        cx.run_until_parked();
        assert!(surface_height(&mut cx) <= px(SSH_PROMPT_MAX_HEIGHT) + px(2.));
    }

    fn surface_height(cx: &mut VisualTestContext) -> gpui_kit::Pixels {
        surface(cx).size.height
    }

    #[gpui_kit::test]
    fn ssh_host_key_changed_modal(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let changed = || {
            host_key_changed_request(
                "db.example",
                22,
                Some("ssh-ed25519".into()),
                Some("SHA256:new".into()),
                Some("SHA256:old".into()),
            )
        };
        let mut answer = prompt(&mut cx, changed());
        assert!(cx.debug_bounds("ssh-prompt-changed-warning").is_some());
        // SshHostKeyPromptDialog.vue:342-350: Close, then Continue and Update and Continue.
        for selector in ["ssh-prompt-reject", "ssh-prompt-continue", "ssh-prompt-update"] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector}");
        }
        assert!(cx.debug_bounds("ssh-prompt-accept").is_none());
        assert!(cx.debug_bounds("ssh-prompt-remember").is_none());
        assert_eq!(fingerprint_body(Some("SHA256:new")), "new");
        click(&mut cx, "ssh-prompt-continue");
        assert!(matches!(answer.try_recv(), Ok(SshPromptAnswer::Accept { remember: false })));

        let mut answer = prompt(&mut cx, changed());
        click(&mut cx, "ssh-prompt-update");
        assert!(matches!(answer.try_recv(), Ok(SshPromptAnswer::Accept { remember: true })));
    }

    #[gpui_kit::test]
    fn ssh_secret_input_answers_secret(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let mut answer = prompt(&mut cx, secret_input_request("db.example", 22, "Verification code:".into(), false));
        assert!(cx.debug_bounds("ssh-prompt-remember").is_none());
        // Submit is disabled while the code is empty.
        click(&mut cx, "ssh-prompt-submit");
        assert!(waiting(&mut answer));
        cx.simulate_input("123456");
        cx.run_until_parked();
        click(&mut cx, "ssh-prompt-submit");
        assert!(matches!(answer.try_recv(), Ok(SshPromptAnswer::Secret(code)) if code == "123456"));

        // Enter submits too.
        let mut answer = prompt(&mut cx, secret_input_request("db.example", 22, String::new(), true));
        cx.simulate_input("654321");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(matches!(answer.try_recv(), Ok(SshPromptAnswer::Secret(code)) if code == "654321"));
    }

    #[gpui_kit::test]
    fn worker_upload_consent_modal(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let request = SshPromptRequest {
            kind: SshPromptKind::WorkerUploadConsent,
            fingerprint: Some("sha256-digest".into()),
            prompt: Some("/tmp/dbx-worker".into()),
            key_type: None,
            ..verify()
        };
        assert_eq!(
            detail_rows(&request),
            [
                ("connection.sshWorkerUploadConsentDigest", "sha256-digest".to_string()),
                ("connection.sshWorkerUploadConsentPath", "/tmp/dbx-worker".to_string()),
            ]
        );
        let mut answer = prompt(&mut cx, request);
        assert!(cx.debug_bounds("ssh-prompt-key-details").is_some());
        click(&mut cx, "ssh-prompt-remember");
        assert!(!view(&mut cx).read_with(&cx, |view, _| view.remember));
        assert!(waiting(&mut answer));
        click(&mut cx, "ssh-prompt-accept");
        assert!(matches!(answer.try_recv(), Ok(SshPromptAnswer::Accept { remember: false })));
    }

    #[gpui_kit::test]
    fn dismissed_ssh_prompt_answers_reject(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        // The sweeper: a backend that stopped waiting loses its queued prompt and its open modal.
        let open = prompt(&mut cx, verify());
        let queued = prompt(&mut cx, verify());
        let mut kept = prompt(&mut cx, verify());
        assert_eq!(cx.update(|_, cx| pending_count(cx)), 2);
        drop(queued);
        drop(open);
        // As the sweeper task runs it: outside any window update.
        cx.update(|_, cx| cx.defer(sweep));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| pending_count(cx)), 0);
        assert!(cx.update(|_, cx| has_active(cx)), "the next live prompt opens");
        assert!(waiting(&mut kept));

        // Closing the window drops the modal: Reject, and a queued prompt with no window left
        // is rejected too.
        let mut queued = prompt(&mut cx, verify());
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert!(matches!(kept.try_recv(), Ok(SshPromptAnswer::Reject)));
        assert!(matches!(queued.try_recv(), Ok(SshPromptAnswer::Reject)));
    }

    #[gpui_kit::test]
    fn ssh_notice_shows_toast(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let notice = SshHostKeyNotice {
            kind: SshHostKeyNoticeKind::Changed,
            host: "db.example".into(),
            port: 2222,
            message: String::new(),
        };
        cx.update(|_, cx| show_notice(&notice, cx));
        let expected = cx.update(|_, cx| {
            t_args(cx, "connection.sshHostKeyNoticeChanged", &[("host", "db.example"), ("port", "2222")])
        });
        assert!(expected.contains("db.example:2222"));
        assert_eq!(cx.update(|_, cx| Toast::message(cx)), Some(expected));
    }

    #[test]
    fn fingerprint_body_drops_sha256_prefix() {
        assert_eq!(fingerprint_body(Some("SHA256:abc")), "abc");
        assert_eq!(fingerprint_body(Some("sha256:abc")), "abc");
        assert_eq!(fingerprint_body(Some("MD5:abc")), "MD5:abc");
        assert_eq!(fingerprint_body(None), "");
    }
}
