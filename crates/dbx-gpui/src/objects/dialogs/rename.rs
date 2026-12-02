//! The Rename dialog (`SidebarTreeItemDialogs.vue:275-292`, `RH:3074-3121` preview).
//!
//! `DialogContent sm:max-w-[420px]`: the title, a name input (placeholder
//! `contextMenu.renameObjectNamePlaceholder`, Enter confirms), the highlighted SQL preview
//! (`max-h-32`), an inline destructive error, and the footer: Cancel and `contextMenu.renameObject`,
//! the latter disabled while the trimmed name is empty or unchanged.
//!
//! The dialog knows nothing about what it renames. The owner gives it the title key, the label the
//! name starts from and a preview function (called on every input change, so a newer name always
//! replaces an older preview: P3.1 R8, the stale-request id of `renameObjectPreviewRequestId` is not
//! needed because the preview is synchronous). It reports [`RenameDialogEvent`]s and the owner
//! drives the busy state, the preview and the error. The database rename (P3.2 Task 7) reuses it.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, HighlightStyle, IntoElement,
    KeyDownEvent, Render, SharedString, StyledText, Subscription, WeakFocusHandle, Window,
};

use crate::connection_dialog::modal_queue::{button, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon_button, text_input, ButtonVariant};
use crate::editor::themes::{EditorLook, ResolvedEditorTheme};
use crate::i18n::t;
use crate::icons::IconName;
use crate::objects::rename::RenamePreview;
use crate::settings::editor::EditorSettingsView;
use crate::theme::DbxTheme;
use crate::widgets::danger_confirm::highlight_runs;
use crate::workspace::metrics::ds;

/// `sm:max-w-[420px]`.
pub const RENAME_DIALOG_WIDTH: f32 = 420.;
/// `max-h-32`.
const PREVIEW_MAX_HEIGHT: f32 = 128.;

/// What the dialog reports.
#[derive(Clone, Debug, PartialEq)]
pub enum RenameDialogEvent {
    /// Enter or the Rename button, with the trimmed new name. The dialog stays open and busy: the
    /// owner closes it on success and clears the busy state on a failure.
    Confirm(String),
    /// Cancel, Escape, the X button or an outside press; the dialog is closed.
    Cancel,
}

/// The preview function: the raw input text to the preview shown for it.
pub type PreviewFn = Rc<dyn Fn(&str) -> RenamePreview>;

struct Highlighted {
    text: String,
    dark: bool,
    runs: Vec<(Range<usize>, HighlightStyle)>,
}

pub struct RenameDialog {
    title_key: &'static str,
    /// The label the name started from: a name equal to it is "unchanged" (`node.label`).
    original: String,
    input: Entity<InputState>,
    preview_fn: PreviewFn,
    preview: RenamePreview,
    highlighted: Option<Highlighted>,
    error: Option<String>,
    busy: bool,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RenameDialogEvent> for RenameDialog {}

impl RenameDialog {
    /// A dialog whose input holds `initial_name` (`renameObjectName.value = node.label`), with no
    /// preview, no error and not busy (`openRenameObjectDialog`, `RH:3019-3025`).
    pub fn new(
        title_key: &'static str,
        initial_name: &str,
        preview_fn: PreviewFn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "contextMenu.renameObjectNamePlaceholder");
        let initial = initial_name.to_string();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(initial));
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.refresh_preview(cx),
                // `@keydown.enter.prevent="confirmRenameObject"`.
                InputEvent::PressEnter { .. } => this.confirm(window, cx),
                _ => {}
            }),
            cx.observe(&input, |_, _, cx| cx.notify()),
        ];
        RenameDialog {
            title_key,
            original: initial_name.to_string(),
            input,
            preview_fn,
            preview: RenamePreview::Empty,
            highlighted: None,
            error: None,
            busy: false,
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
        // `set_value` may not report a change to a subscriber in the same turn; the preview is a pure
        // function of the text, so computing it again is harmless.
        self.refresh_preview(cx);
    }

    /// The input, to focus it.
    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    pub fn preview(&self) -> &RenamePreview {
        &self.preview
    }

    /// The preview recomputed from the input (`refreshRenameObjectPreviewSql` on every change).
    fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_string();
        self.preview = (self.preview_fn)(&text);
        cx.notify();
    }

    /// Replaces the preview (the owner knows better, e.g. a database rename).
    pub fn set_preview(&mut self, preview: RenamePreview, cx: &mut Context<Self>) {
        self.preview = preview;
        cx.notify();
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// `renameObjectError`: an inline destructive line; the dialog stays open.
    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.error = error.filter(|error| !error.is_empty());
        cx.notify();
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// The rename runs: Confirm and Enter do nothing until the owner clears it.
    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        cx.notify();
    }

    /// The trimmed name differs from the label and is not blank (`:disabled` of the button and the
    /// early return of `confirmRenameObject`).
    pub fn has_new_name(&self, cx: &App) -> bool {
        let name = self.input.read(cx).value();
        let name = name.trim();
        !name.is_empty() && name != self.original
    }

    /// The Rename button's disabled state.
    pub fn is_confirm_disabled(&self, cx: &App) -> bool {
        self.busy || !self.has_new_name(cx)
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Enter or the Rename button (`confirmRenameObject`, `RH:3185-3187`): nothing for a blank or
    /// unchanged name. Marks the dialog busy and reports the trimmed name.
    pub fn confirm(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.is_confirm_disabled(cx) {
            return;
        }
        let name = self.input.read(cx).value().trim().to_string();
        self.busy = true;
        cx.notify();
        cx.emit(RenameDialogEvent::Confirm(name));
    }

    /// Cancel, Escape, the X button, an outside press (`showRenameObjectDialog = false`).
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.close(window, cx);
        cx.emit(RenameDialogEvent::Cancel);
    }

    /// Takes the dialog out of the dialog layer without reporting. The owner calls it after a
    /// successful rename.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        // The layer's handle may be the last one, and an emit queued in this update is lost if the
        // entity is released first (the same two deferrals as the danger dialog).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }

    /// The highlighted runs of the preview text for the current appearance.
    fn highlight(&mut self, text: &str, dark: bool, cx: &App) -> Vec<(Range<usize>, HighlightStyle)> {
        if self.highlighted.as_ref().is_none_or(|cached| cached.dark != dark || cached.text != text) {
            let look =
                cx.try_global::<EditorSettingsView>().map_or_else(EditorLook::defaults, EditorLook::from_settings);
            let theme = ResolvedEditorTheme::current(&look, None, cx);
            let theme: &HighlightTheme = &theme.highlight;
            self.highlighted = Some(Highlighted { text: text.to_string(), dark, runs: highlight_runs(text, theme) });
        }
        self.highlighted.as_ref().map(|cached| cached.runs.clone()).unwrap_or_default()
    }
}

impl Render for RenameDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let confirm_disabled = self.is_confirm_disabled(cx);
        let title = t(cx, self.title_key);
        let preview_text = self.preview.text().map(str::to_string);
        let runs = preview_text.as_deref().map(|text| self.highlight(text, theme.dark, cx));
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (cancel, cancel_x, confirm) = (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());

        // `DialogTitle`: `text-base leading-none font-medium`.
        let header = v_flex().px_4().child(
            div()
                .debug_selector(|| "rename-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        );

        // `grid gap-3`.
        let mut body = v_flex()
            .px_4()
            .gap_3()
            .min_w_0()
            .child(div().debug_selector(|| "rename-input".into()).child(text_input(&self.input)));
        if let (Some(text), Some(runs)) = (preview_text, runs) {
            // `max-h-32 min-w-0 max-w-full overflow-auto rounded bg-muted p-3 text-xs whitespace-pre-wrap`.
            body = body.child(
                div()
                    .id("rename-preview")
                    .debug_selector(|| "rename-preview".into())
                    .max_h(ds(PREVIEW_MAX_HEIGHT))
                    .min_w_0()
                    .max_w_full()
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(ds(4.))
                    .bg(theme.muted)
                    .font_family(mono)
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.foreground)
                    .whitespace_normal()
                    .child(StyledText::new(text).with_highlights(runs)),
            );
        }
        if let Some(error) = &self.error {
            // `min-w-0 max-w-full overflow-x-auto text-sm text-destructive`.
            body = body.child(
                div()
                    .debug_selector(|| "rename-error".into())
                    .min_w_0()
                    .max_w_full()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(theme.destructive)
                    .child(SharedString::from(error.clone())),
            );
        }

        let footer_row = footer(&theme)
            .child(button(
                "rename-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Outline,
                false,
                &theme,
                move |_, window, cx| {
                    let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(button(
                "rename-confirm",
                t(cx, "contextMenu.renameObject"),
                ButtonKind::Primary,
                confirm_disabled,
                &theme,
                move |_, window, cx| {
                    let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
                },
            ));

        let content = v_flex()
            .id("rename-dialog")
            .debug_selector(|| "rename-dialog".into())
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
                    icon_button("rename-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme).on_click(
                        move |_, window, cx| {
                            let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        },
                    ),
                ),
            );

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("rename-surface")
                .debug_selector(|| "rename-surface".into())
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
                .focus_trap("rename-trap", &self.focus),
        )
    }
}

/// Opens a rename dialog in the overlay dialog layer of `window` and focuses its input. `None` when the
/// window has no layer or a dialog is already open in it (nothing shows).
pub fn open_rename_dialog(
    title_key: &'static str,
    initial_name: &str,
    preview_fn: PreviewFn,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<RenameDialog>> {
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| RenameDialog::new(title_key, initial_name, preview_fn, window, cx));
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

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};

    struct Opened {
        dialog: Entity<RenameDialog>,
        events: Rc<RefCell<Vec<RenameDialogEvent>>>,
    }

    /// The preview is `SELECT <name>` for a changed name, so the tests see it follow the input.
    fn open(cx: &mut VisualTestContext) -> Opened {
        let preview: PreviewFn = Rc::new(|text| {
            let name = text.trim();
            if name.is_empty() || name == "users" {
                RenamePreview::Empty
            } else {
                RenamePreview::Sql(format!("RENAME users TO {name};"))
            }
        });
        let events: Rc<RefCell<Vec<RenameDialogEvent>>> = Rc::default();
        let sink = events.clone();
        let dialog = cx
            .update(|window, cx| open_rename_dialog("contextMenu.renameObjectTitle", "users", preview, window, cx))
            .expect("the dialog opens");
        cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &RenameDialogEvent, _| sink.borrow_mut().push(event.clone()))
                .detach();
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

    /// `:disabled="!name.trim() || name.trim() === node.label"` (`SD:287`).
    #[gpui_kit::test]
    fn confirm_disabled_until_name_changes(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let opened = open(&mut cx);
        assert!(cx.debug_bounds("rename-dialog").is_some());
        assert_eq!(cx.update(|_, cx| opened.dialog.read(cx).name(cx)), "users", "seeded with the label");
        assert!(confirm_disabled(&mut cx, &opened), "unchanged");
        assert_eq!(cx.update(|_, cx| opened.dialog.read(cx).preview().clone()), RenamePreview::Empty);

        type_name(&mut cx, &opened, "   ");
        assert!(confirm_disabled(&mut cx, &opened), "blank");
        type_name(&mut cx, &opened, " users ");
        assert!(confirm_disabled(&mut cx, &opened), "unchanged after trimming");

        type_name(&mut cx, &opened, "people");
        assert!(!confirm_disabled(&mut cx, &opened));
        assert_eq!(
            cx.update(|_, cx| opened.dialog.read(cx).preview().clone()),
            RenamePreview::Sql("RENAME users TO people;".into()),
            "the preview follows the input"
        );
        assert!(cx.debug_bounds("rename-preview").is_some());

        // A disabled button reports nothing.
        type_name(&mut cx, &opened, "users");
        click(&mut cx, "rename-confirm");
        assert!(opened.events.borrow().is_empty());
        assert!(cx.debug_bounds("rename-preview").is_none(), "no preview for an unchanged name");

        // The button confirms with the trimmed name.
        type_name(&mut cx, &opened, "  people ");
        click(&mut cx, "rename-confirm");
        assert_eq!(*opened.events.borrow(), [RenameDialogEvent::Confirm("people".into())]);
        assert!(cx.update(|_, cx| opened.dialog.read(cx).is_busy()), "busy until the owner answers");
        assert!(cx.debug_bounds("rename-dialog").is_some(), "the dialog stays open");
    }

    /// `@keydown.enter.prevent="confirmRenameObject"`.
    #[gpui_kit::test]
    fn enter_confirms(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let opened = open(&mut cx);
        // Enter on an unchanged name does nothing.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(opened.events.borrow().is_empty());

        type_name(&mut cx, &opened, "people");
        let input = cx.update(|_, cx| opened.dialog.read(cx).input().clone());
        cx.update(|window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(*opened.events.borrow(), [RenameDialogEvent::Confirm("people".into())]);
        // A second Enter while the rename runs reports nothing more.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(opened.events.borrow().len(), 1);
    }

    /// `renameObjectError`: the message shows in the dialog, which stays open and can try again.
    #[gpui_kit::test]
    fn error_renders_inline_and_keeps_dialog_open(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let opened = open(&mut cx);
        type_name(&mut cx, &opened, "people");
        click(&mut cx, "rename-confirm");
        assert_eq!(opened.events.borrow().len(), 1);

        let dialog = opened.dialog.clone();
        cx.update(|_, cx| {
            dialog.update(cx, |dialog, cx| {
                dialog.set_error(Some("table \"people\" already exists".into()), cx);
                dialog.set_busy(false, cx);
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("rename-error").is_some(), "the error shows inline");
        assert!(cx.debug_bounds("rename-dialog").is_some(), "the dialog stays open");
        assert!(!confirm_disabled(&mut cx, &opened), "Rename can be pressed again");

        // Clearing the error removes the line.
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.set_error(None, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("rename-error").is_none());

        // Cancel closes and reports it.
        click(&mut cx, "rename-cancel");
        assert_eq!(opened.events.borrow().last(), Some(&RenameDialogEvent::Cancel));
        assert!(cx.debug_bounds("rename-dialog").is_none(), "closed");
    }
}
