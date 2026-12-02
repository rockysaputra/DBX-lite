//! One prompt modal at a time (password and SSH prompts share the queue), FIFO, shown in the
//! active window: `stores/connectionPasswordPromptStore.ts` (queued requests, each shown and
//! answered once) and `SshHostKeyPromptDialog.vue` (`queue`, `dismissPrompt`).
//!
//! Every prompt answers fail-closed when it cannot be shown or is dropped: a password prompt
//! answers `None` (cancel), an SSH prompt `Reject`. The modal is drawn in the window's prompt
//! layer (`overlay`, above every gpui-component dialog, Vue `z-[200]`) and closed by its own view
//! id, so answering it never closes another dialog.
//!
//! Also the controls the prompts share, drawn from the Vue classes (`components/ui/button`,
//! `components/ui/dialog/DialogFooter.vue`, the native checkbox `h-4 w-4 accent-primary`).

use crate::workspace::metrics::ds;
use std::collections::VecDeque;

use gpui_kit::component::h_flex;
use gpui_kit::{
    div, prelude::*, svg, AnyWeakEntity, AnyWindowHandle, App, ClickEvent, Div, EntityId, FontWeight, Global,
    SharedString, Stateful, Window,
};

use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// A request waiting for its modal.
pub(crate) trait PendingPrompt: 'static {
    /// The requester stopped waiting (its receiver is gone); the prompt is skipped.
    fn is_abandoned(&self) -> bool;
    /// Opens the modal in `window` and returns what the queue tracks while it is shown.
    /// `None` when the window has no prompt layer (the prompt is then dropped: fail closed).
    fn open(self: Box<Self>, window: &mut Window, cx: &mut App) -> Option<ActiveModal>;
}

/// The modal on screen: its view, and whether its requester gave up.
pub(crate) struct ActiveModal {
    /// Weak: the dialog owns the view, so closing the window releases it.
    pub view: AnyWeakEntity,
    pub abandoned: Box<dyn Fn(&App) -> bool>,
}

#[derive(Default)]
struct ModalQueue {
    pending: VecDeque<Box<dyn PendingPrompt>>,
    active: Option<(AnyWindowHandle, ActiveModal)>,
}

impl Global for ModalQueue {}

/// Queues `prompt` and shows it when no prompt modal is open. Deferred, so a caller inside a
/// window update does not make opening the dialog fail.
pub(crate) fn enqueue(prompt: Box<dyn PendingPrompt>, cx: &mut App) {
    cx.default_global::<ModalQueue>().pending.push_back(prompt);
    cx.defer(show_next);
}

/// The view `view` answered or went away: the next prompt may open (after the current update).
pub(crate) fn finished(view: EntityId, cx: &mut App) {
    let queue = cx.default_global::<ModalQueue>();
    if queue.active.as_ref().is_some_and(|(_, active)| active.view.entity_id() == view) {
        queue.active = None;
        cx.defer(show_next);
    }
}

/// The 5 s sweeper of `src-tauri/src/commands/ssh_prompt.rs:131-161`: drops queued prompts whose
/// requester gave up, and closes the open one if its requester gave up (`ssh-prompt-dismiss`).
pub(crate) fn sweep(cx: &mut App) {
    cx.default_global::<ModalQueue>().pending.retain(|prompt| !prompt.is_abandoned());
    let abandoned = cx
        .try_global::<ModalQueue>()
        .and_then(|queue| queue.active.as_ref())
        .filter(|(_, active)| (active.abandoned)(cx))
        .map(|(window, active)| (*window, active.view.entity_id()));
    if let Some((window, view)) = abandoned {
        let _ = window.update(cx, |_, window, cx| super::overlay::close_prompt(view, window, cx));
        finished(view, cx);
    }
}

/// Whether a prompt modal is open.
#[cfg(test)]
pub(crate) fn has_active(cx: &App) -> bool {
    cx.try_global::<ModalQueue>().is_some_and(|queue| queue.active.is_some())
}

/// The open prompt's view, if it is a `T`.
#[cfg(test)]
pub(crate) fn active_view<T: 'static>(cx: &App) -> Option<gpui_kit::Entity<T>> {
    let (_, active) = cx.try_global::<ModalQueue>()?.active.as_ref()?;
    active.view.upgrade()?.downcast::<T>().ok()
}

/// Prompts waiting behind the open one.
#[cfg(test)]
pub(crate) fn pending_count(cx: &App) -> usize {
    cx.try_global::<ModalQueue>().map_or(0, |queue| queue.pending.len())
}

/// The active window, else the first window, among those with a prompt layer.
fn target_window(cx: &App) -> Option<AnyWindowHandle> {
    let has_layer = |window: &AnyWindowHandle| super::overlay::has_host(*window, cx);
    cx.active_window().filter(has_layer).or_else(|| cx.windows().into_iter().find(has_layer))
}

fn show_next(cx: &mut App) {
    loop {
        let queue = cx.default_global::<ModalQueue>();
        if queue.active.is_some() {
            return;
        }
        let Some(prompt) = queue.pending.pop_front() else { return };
        if prompt.is_abandoned() {
            continue;
        }
        // No window: dropping the prompt answers it fail-closed.
        let Some(window) = target_window(cx) else { continue };
        if let Ok(Some(active)) = window.update(cx, |_, window, cx| prompt.open(window, cx)) {
            cx.default_global::<ModalQueue>().active = Some((window, active));
            return;
        }
    }
}

// ---------------------------------------------------------------- shared controls

/// `Button` variants the prompts use (`components/ui/button/index.ts`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    /// `variant="default"`: `bg-primary text-primary-foreground`.
    Primary,
    /// `variant="outline"`: `border-border bg-background` (`dark:bg-input/30 dark:border-input`).
    Outline,
    /// `variant="destructive"`: `bg-destructive/10 text-destructive hover:bg-destructive/20`
    /// (`dark:bg-destructive/20 dark:hover:bg-destructive/30`).
    Destructive,
    /// `variant="ghost"`: transparent, `hover:bg-muted` (`dark:hover:bg-muted/50`).
    Ghost,
}

/// `Button` size default: `h-8 px-2.5 rounded-md border text-sm font-medium`,
/// `disabled:pointer-events-none disabled:opacity-50`.
pub(crate) fn button(
    id: &'static str,
    label: SharedString,
    kind: ButtonKind,
    disabled: bool,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    button_frame(id, kind, disabled, theme, on_click).child(label)
}

/// [`button`] without its label, for buttons that lead with an icon (`Loader2`).
pub(crate) fn button_frame(
    id: &'static str,
    kind: ButtonKind,
    disabled: bool,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, fg, border) = match kind {
        ButtonKind::Primary => (theme.primary, theme.primary_foreground, gpui_kit::rgba(0x00000000)),
        ButtonKind::Outline if theme.dark => (with_opacity(theme.input, 0.3), theme.foreground, theme.input),
        ButtonKind::Outline => (theme.background, theme.foreground, theme.border),
        ButtonKind::Destructive => (
            with_opacity(theme.destructive, if theme.dark { 0.2 } else { 0.1 }),
            theme.destructive,
            gpui_kit::rgba(0x00000000),
        ),
        ButtonKind::Ghost => (gpui_kit::rgba(0x00000000), theme.foreground, gpui_kit::rgba(0x00000000)),
    };
    let hover = match kind {
        ButtonKind::Primary => with_opacity(theme.primary, 0.8),
        ButtonKind::Outline if theme.dark => with_opacity(theme.input, 0.5),
        ButtonKind::Outline => theme.muted,
        ButtonKind::Destructive => with_opacity(theme.destructive, if theme.dark { 0.3 } else { 0.2 }),
        ButtonKind::Ghost if theme.dark => with_opacity(theme.muted, 0.5),
        ButtonKind::Ghost => theme.muted,
    };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .h(ds(32.))
        .px(ds(10.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(ds(14.))
        .line_height(ds(20.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|button| {
            if disabled {
                button.opacity(0.5)
            } else {
                button.cursor_pointer().hover(move |style| style.bg(hover)).on_click(on_click)
            }
        })
}

/// A native `<input type="checkbox" class="h-4 w-4 rounded border-border accent-primary">` with
/// its label text (`flex items-center gap-2 text-sm`).
pub(crate) fn checkbox_row(
    id: &'static str,
    checked: bool,
    disabled: bool,
    label: SharedString,
    theme: &DbxTheme,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let box_ =
        div().size(ds(16.)).flex_shrink_0().flex().items_center().justify_center().rounded(ds(4.)).border_1().map(
            |this| {
                if checked {
                    this.bg(theme.primary)
                        .border_color(theme.primary)
                        .child(svg().path(IconName::Check.path()).size(ds(12.)).text_color(theme.primary_foreground))
                } else {
                    this.bg(theme.background).border_color(theme.border)
                }
            },
        );
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .gap_2()
        .text_size(ds(14.))
        .line_height(ds(20.))
        .text_color(theme.foreground)
        .child(box_)
        .child(label)
        .map(|row| {
            if disabled {
                row.opacity(0.5)
            } else {
                row.cursor_pointer().on_click(move |_, window, cx| on_toggle(window, cx))
            }
        })
}

/// `DialogFooter.vue`: `bg-muted/50 -mx-4 -mb-4 rounded-b-xl border-t p-4 flex justify-end
/// gap-2`, spanning the dialog's full width under its content.
pub(crate) fn footer(theme: &DbxTheme) -> Div {
    h_flex()
        .w_full()
        .justify_end()
        .gap_2()
        .p_4()
        .border_t_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.5))
        .rounded_b(theme.radius_lg)
}

#[cfg(test)]
pub(crate) mod test_support {
    use gpui_kit::{
        div, point, prelude::*, px, size, Bounds, Context, IntoElement, Modifiers, Render, TestAppContext,
        VisualTestContext, Window,
    };

    use crate::i18n::{I18n, Locale};

    struct Blank {
        overlay: gpui_kit::Entity<crate::connection_dialog::overlay::OverlayHost>,
    }

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.overlay.clone())
        }
    }

    /// An empty 1280 x 800 window in gpui-component's `Root` with the overlay layers, English UI.
    pub(crate) fn window(cx: &mut TestAppContext) -> VisualTestContext {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
        });
        let window = cx.add_window(|window, cx| {
            let blank =
                cx.new(|cx| Blank { overlay: crate::connection_dialog::overlay::OverlayHost::install(window, cx) });
            gpui_kit::component::Root::new(blank, window, cx)
        });
        let cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(1280.), px(800.)));
        cx.run_until_parked();
        cx
    }

    pub(crate) fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// The surface of the open prompt.
    pub(crate) fn surface(cx: &mut VisualTestContext) -> Bounds<gpui_kit::Pixels> {
        cx.debug_bounds("prompt-surface").expect("a prompt is open")
    }

    /// Escape, a backdrop click and a click where gpui-component's close button would sit.
    pub(crate) fn try_dismiss(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.simulate_click(point(px(20.), px(780.)), Modifiers::none());
        cx.run_until_parked();
        let surface = surface(cx);
        let close = point(surface.origin.x + surface.size.width - px(20.), surface.origin.y + px(20.));
        cx.simulate_click(close, Modifiers::none());
        cx.run_until_parked();
    }
}
