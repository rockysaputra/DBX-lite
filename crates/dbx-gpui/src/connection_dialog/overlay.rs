//! The workspace-owned modal layers, drawn over the app in their own deferred passes:
//!
//! - the **connection dialog layer** ([`DIALOG_PRIORITY`]) sits *below* gpui-component's `Root`
//!   dialog layer (`gpui_base::Dialog` paints at priority `10 + layer`), so a modal the dialog
//!   opens with `open_dialog` (Task 7's "Connection failed") stacks above it, as Vue's later
//!   `<Dialog>` does;
//! - the **prompt layer** ([`PROMPT_PRIORITY`]) sits above every `Root` dialog and popup, as
//!   Vue mounts the password and SSH prompts at `z-[200]` (`AppDialogs.vue:386-387`).
//!
//! Each layer is opened and closed by the view it shows, by entity id. Nothing here calls
//! `window.close_dialog`, which closes whatever `Root` dialog is on top: answering a prompt
//! while another dialog is open would close that dialog instead and leave the prompt up.
//!
//! The backdrop is `DialogOverlay.vue`: `bg-black/25 dark:bg-background/70`, its top 40 px a
//! window-drag strip (`data-tauri-drag-region`), and it swallows every click (the connection
//! dialog's `@interact-outside.prevent`, the prompts' blocked outside click).

use crate::workspace::metrics::{ds, ds_px};
use std::collections::HashMap;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::v_flex;
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, AnyView, AnyWindowHandle, App, Context, Div, Entity, EntityId,
    FocusHandle, Global, IntoElement, MouseButton, Pixels, Rems, Render, Size, Stateful, WeakEntity, WeakFocusHandle,
    Window, WindowControlArea, WindowId,
};

use crate::theme::{with_opacity, DbxTheme};

/// The connection dialog's deferred priority: above the workspace's own menus (1-3), below
/// gpui-component's `Root` dialogs (10 + layer).
pub const DIALOG_PRIORITY: usize = 5;
/// The prompt layer's deferred priority: above `Root` dialogs (10 + layer) and popups
/// (`gpui_base::POPUP_PRIORITY` = 100), below tooltips (200).
pub const PROMPT_PRIORITY: usize = 150;
/// The app toast's deferred priority: `App.vue:3948` draws it at `z-99999`, above every dialog
/// and prompt; still below tooltips (200).
pub const TOAST_PRIORITY: usize = PROMPT_PRIORITY + 10;
const _: () = assert!(TOAST_PRIORITY > PROMPT_PRIORITY && TOAST_PRIORITY < 200);
/// `DialogOverlay.vue`: the `h-10` window-drag strip.
const DRAG_STRIP_HEIGHT: f32 = 40.;
/// `DialogContent.vue` positioner `p-4`: the margin a dialog keeps from the window edges.
pub const VIEWPORT_MARGIN: f32 = 16.;

/// The prompt on screen and the focus it took.
struct PromptSlot {
    view: AnyView,
    width: Rems,
    focus: FocusHandle,
    restore: Option<WeakFocusHandle>,
}

/// One window's modal layers. The window's root view owns it (strongly), so closing the window
/// drops the views it shows.
pub struct OverlayHost {
    dialog: Option<AnyView>,
    prompt: Option<PromptSlot>,
}

#[derive(Default)]
struct Hosts(HashMap<WindowId, WeakEntity<OverlayHost>>);

impl Global for Hosts {}

impl OverlayHost {
    /// Creates the host of `window` and registers it. The caller renders it as a child of the
    /// window's root view.
    pub fn install(window: &mut Window, cx: &mut App) -> Entity<OverlayHost> {
        let host = cx.new(|_| OverlayHost { dialog: None, prompt: None });
        let id = window.window_handle().window_id();
        let hosts = &mut cx.default_global::<Hosts>().0;
        hosts.retain(|_, host| host.upgrade().is_some());
        hosts.insert(id, host.downgrade());
        host
    }

    /// The host of the window `id`, if that window has one.
    fn of(id: WindowId, cx: &App) -> Option<Entity<OverlayHost>> {
        cx.try_global::<Hosts>()?.0.get(&id)?.upgrade()
    }

    /// The view the connection dialog layer shows.
    pub fn dialog(&self) -> Option<&AnyView> {
        self.dialog.as_ref()
    }

    /// The view the prompt layer shows.
    pub fn prompt(&self) -> Option<&AnyView> {
        self.prompt.as_ref().map(|slot| &slot.view)
    }

    /// The focus of the prompt layer's surface (its focus trap container).
    #[cfg(test)]
    pub(crate) fn prompt_focus(&self) -> Option<FocusHandle> {
        self.prompt.as_ref().map(|slot| slot.focus.clone())
    }
}

/// The host of `window`.
pub fn host(window: &Window, cx: &App) -> Option<Entity<OverlayHost>> {
    OverlayHost::of(window.window_handle().window_id(), cx)
}

/// Whether `window` has a host (prompts are only shown in such a window).
pub fn has_host(window: AnyWindowHandle, cx: &App) -> bool {
    OverlayHost::of(window.window_id(), cx).is_some()
}

/// Shows `view` in the prompt layer of `window`, `width` wide, and focuses the layer (the
/// caller may then focus a control inside). False when `window` has no host or a prompt is
/// already shown (the prompt queue shows one at a time).
pub fn show_prompt(view: AnyView, width: Rems, window: &mut Window, cx: &mut App) -> bool {
    let Some(host) = host(window, cx) else { return false };
    if host.read(cx).prompt.is_some() {
        return false;
    }
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    let focus = cx.focus_handle();
    focus.focus(window, cx);
    host.update(cx, |host, cx| {
        host.prompt = Some(PromptSlot { view, width, focus, restore });
        cx.notify();
    });
    true
}

/// Closes the prompt layer of `window` if it shows `view` (and only then), restoring the focus
/// the prompt took.
pub fn close_prompt(view: EntityId, window: &mut Window, cx: &mut App) {
    let Some(host) = host(window, cx) else { return };
    let slot = host.update(cx, |host, cx| {
        if host.prompt.as_ref().is_none_or(|slot| slot.view.entity_id() != view) {
            return None;
        }
        cx.notify();
        host.prompt.take()
    });
    if let Some(slot) = slot {
        restore_focus(&slot.focus, slot.restore, window, cx);
        // A prompt's last strong handle is often this slot, and a confirm closes the prompt and
        // then emits its event. gpui releases dropped entities (and their subscribers) before it
        // delivers a queued event, so the event would be lost. Two deferrals put the drop after the
        // emit that the dialog queues in the same update.
        let view = slot.view;
        cx.defer(move |cx| cx.defer(move |_| drop(view)));
    }
}

/// Shows `view` in the connection dialog layer of `window` (replacing any dialog shown).
/// False when `window` has no host.
pub fn show_dialog(view: AnyView, window: &mut Window, cx: &mut App) -> bool {
    let Some(host) = host(window, cx) else { return false };
    host.update(cx, |host, cx| {
        // One dialog at a time: entry points reuse or close the open one (Task 11).
        debug_assert!(host.dialog.is_none(), "a connection dialog is already open");
        host.dialog = Some(view);
        cx.notify();
    });
    true
}

/// Closes the connection dialog layer of `window` if it shows `view` (and only then).
pub fn close_dialog(view: EntityId, window: &mut Window, cx: &mut App) {
    let Some(host) = host(window, cx) else { return };
    host.update(cx, |host, cx| {
        if host.dialog.as_ref().is_some_and(|dialog| dialog.entity_id() == view) {
            host.dialog = None;
            cx.notify();
        }
    });
}

/// Moves focus back to `restore` when the closing layer (`scope`) held it or nothing does.
pub(crate) fn restore_focus(scope: &FocusHandle, restore: Option<WeakFocusHandle>, window: &mut Window, cx: &mut App) {
    let focus_left_behind = window.focused(cx).is_none_or(|focused| scope.contains(&focused, window));
    if focus_left_behind {
        if let Some(handle) = restore.and_then(|handle| handle.upgrade()) {
            window.focus(&handle, cx);
        }
    }
}

/// `DialogOverlay.vue`: `bg-black/25 dark:bg-background/70`.
pub fn backdrop_color(theme: &DbxTheme) -> gpui_kit::Rgba {
    if theme.dark {
        with_opacity(theme.background, 0.7)
    } else {
        gpui_kit::rgba(0x00000040)
    }
}

/// A full-window layer: the backdrop, its drag strip, and an occluding hitbox so nothing under
/// it is hovered or clicked.
fn layer(id: &'static str, viewport: Size<Pixels>, theme: &DbxTheme) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .occlude()
        .w(viewport.width)
        .h(viewport.height)
        .child(div().absolute().inset_0().bg(backdrop_color(theme)))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(ds(DRAG_STRIP_HEIGHT))
                .window_control_area(WindowControlArea::Drag),
        )
}

impl Render for OverlayHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let viewport = window.viewport_size();
        let dialog = self.dialog.clone().map(|view| {
            deferred(anchored().position(point(px(0.), px(0.))).child(
                layer("connection-dialog-layer", viewport, &theme).child(div().absolute().inset_0().child(view)),
            ))
            .with_priority(DIALOG_PRIORITY)
        });
        let prompt = self.prompt.as_ref().map(|slot| {
            // `DialogContent.vue`: `w-full max-w-*` inside a `p-4` grid that centres it.
            let width = slot
                .width
                .to_pixels(window.rem_size())
                .min(viewport.width - ds_px(VIEWPORT_MARGIN * 2., window))
                .max(px(0.));
            let surface = v_flex()
                .id("prompt-surface")
                .debug_selector(|| "prompt-surface".into())
                .w(width)
                .max_h(viewport.height - ds_px(VIEWPORT_MARGIN * 2., window))
                .overflow_hidden()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .shadow_lg()
                .track_focus(&slot.focus)
                // A click on the surface's blank area keeps the focus where it is (the prompt
                // input), as gpui-component's dialog surface did.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .child(slot.view.clone())
                .focus_trap("prompt-layer", &slot.focus);
            deferred(anchored().position(point(px(0.), px(0.))).child(layer("prompt-layer", viewport, &theme).child(
                div().absolute().inset_0().p(ds(VIEWPORT_MARGIN)).flex().items_center().justify_center().child(surface),
            )))
            .with_priority(PROMPT_PRIORITY)
        });
        div().absolute().top_0().left_0().size_0().children(dialog).children(prompt)
    }
}
