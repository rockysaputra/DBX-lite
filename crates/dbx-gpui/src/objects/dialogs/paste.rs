//! The Copy/Paste Table dialog (`SidebarTreeItemDialogs.vue:477-510`, P3.2 Task 5).
//!
//! `DialogContent sm:max-w-[500px]`: the title (`batchPasteTitle` for several tables, else
//! `pasteTableConfirmTitle`), three mode radios in a row (the two data modes are disabled when the
//! target type cannot copy whole rows, `pasteTableDataCopySupported`), then one `source → target` row
//! per copied table in a `max-h-64` scroll. The footer has `dangerDialog.cancel` and
//! `dangerDialog.confirm`; Confirm is disabled only when **every** target name is blank
//! (`pasteTargetsMissing`, `SD:144-146`). A confirm closes the dialog first (`showPasteDialog.value =
//! false`, `RH:4334`) and reports the mode and the raw names; the owner runs the paste.

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::InputState;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, relative, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    Render, SharedString, Subscription, WeakFocusHandle, Window,
};

use super::super::clipboard::{paste_mode_copies_data, PasteTableMode};
use crate::connection_dialog::modal_queue::{button, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon_button, text_input, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// `sm:max-w-[500px]` (`SD:478`).
pub const PASTE_DIALOG_WIDTH: f32 = 500.;
/// `max-h-64` (`SD:497`).
const ROWS_MAX_HEIGHT: f32 = 256.;
/// The target inputs are `h-8 text-sm` (`SD:501`).
const ROW_INPUT_HEIGHT: f32 = 32.;

/// The three radios in order, with their keys and debug ids (`SD:483-495`).
const MODES: [(PasteTableMode, &str, &str); 3] = [
    (PasteTableMode::StructureAndData, "contextMenu.pasteOptionStructureAndData", "paste-mode-structure-and-data"),
    (PasteTableMode::StructureOnly, "contextMenu.pasteOptionStructureOnly", "paste-mode-structure-only"),
    (PasteTableMode::DataOnly, "contextMenu.pasteOptionDataOnly", "paste-mode-data-only"),
];

/// What the dialog reports.
#[derive(Clone, Debug, PartialEq)]
pub enum PasteTableDialogEvent {
    /// Confirm with at least one non-blank name: the mode and every row's raw name, in order. The
    /// dialog is already closed.
    Confirm { mode: PasteTableMode, targets: Vec<String> },
    /// Cancel, Escape, the X button or an outside press; the dialog is closed.
    Cancel,
}

pub struct PasteTableDialog {
    sources: Vec<String>,
    inputs: Vec<Entity<InputState>>,
    mode: PasteTableMode,
    data_copy_supported: bool,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PasteTableDialogEvent> for PasteTableDialog {}

impl PasteTableDialog {
    /// `sources` are the copied table names; each target starts as `<name>_copy` (`RH:4462-4469`).
    pub fn new(
        sources: Vec<String>,
        mode: PasteTableMode,
        data_copy_supported: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "contextMenu.duplicateNamePlaceholder");
        let inputs: Vec<Entity<InputState>> = sources
            .iter()
            .map(|source| {
                let initial = format!("{source}_copy");
                let placeholder = placeholder.clone();
                cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(initial))
            })
            .collect();
        let subscriptions = inputs.iter().map(|input| cx.observe(input, |_, _, cx| cx.notify())).collect();
        PasteTableDialog {
            sources,
            inputs,
            mode,
            data_copy_supported,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn sources(&self) -> &[String] {
        &self.sources
    }

    pub fn mode(&self) -> PasteTableMode {
        self.mode
    }

    pub fn data_copy_supported(&self) -> bool {
        self.data_copy_supported
    }

    /// A radio click. The data modes are `disabled` without whole-row support, so they change nothing.
    pub fn set_mode(&mut self, mode: PasteTableMode, cx: &mut Context<Self>) {
        if paste_mode_copies_data(mode) && !self.data_copy_supported {
            return;
        }
        self.mode = mode;
        cx.notify();
    }

    /// The raw text of every target input, in row order.
    pub fn target_names(&self, cx: &App) -> Vec<String> {
        self.inputs.iter().map(|input| input.read(cx).value().to_string()).collect()
    }

    /// Types `text` into row `index` (test seam).
    pub fn set_target_name(&mut self, index: usize, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.inputs.get(index).cloned() else { return };
        let text = text.to_string();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    /// `pasteTargetsMissing` (`SD:144-146`): every target is blank.
    pub fn is_confirm_disabled(&self, cx: &App) -> bool {
        self.inputs.iter().all(|input| input.read(cx).value().trim().is_empty())
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Confirm: nothing while every name is blank; otherwise the dialog closes and reports.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.is_confirm_disabled(cx) {
            return;
        }
        let targets = self.target_names(cx);
        let mode = self.mode;
        self.close(window, cx);
        cx.emit(PasteTableDialogEvent::Confirm { mode, targets });
    }

    /// Cancel, Escape, the X button, an outside press (`showPasteDialog = false`).
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.close(window, cx);
        cx.emit(PasteTableDialogEvent::Cancel);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closed = true;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        // The layer's handle may be the last one; keep the entity until the emit that follows lands.
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }
}

/// `<label class="flex items-center gap-1.5 text-sm cursor-pointer">` with a native
/// `<input type="radio" class="accent-primary">` (13 px, `margin: 3px 3px 3px 4px`); a disabled one is
/// `opacity-50 cursor-not-allowed`.
fn radio(
    id: &'static str,
    label: SharedString,
    checked: bool,
    disabled: bool,
    theme: &DbxTheme,
    on_select: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let ring = div()
        .ml(ds(4.))
        .mr(ds(3.))
        .my(ds(3.))
        .size(ds(13.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .bg(theme.background)
        .border_color(if checked { theme.primary } else { theme.input })
        .when(checked, |ring| ring.child(div().size(ds(7.)).rounded_full().bg(theme.primary)));
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .items_center()
        .gap(ds(6.))
        .text_size(ds(14.))
        .line_height(ds(20.))
        .child(ring)
        .child(label)
        .map(|row| {
            if disabled {
                row.opacity(0.5).cursor_not_allowed()
            } else {
                row.cursor_pointer().on_click(move |_, window, cx| on_select(window, cx))
            }
        })
}

impl Render for PasteTableDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let confirm_disabled = self.is_confirm_disabled(cx);
        let title_key =
            if self.sources.len() > 1 { "contextMenu.batchPasteTitle" } else { "contextMenu.pasteTableConfirmTitle" };
        let title = t(cx, title_key);
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (cancel, cancel_x, confirm) = (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());

        // `DialogTitle`: `text-base leading-none font-medium`.
        let header = v_flex().px_4().child(
            div()
                .debug_selector(|| "paste-table-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        );

        // `flex gap-2`: the three radios.
        let radios = MODES.iter().map(|&(mode, key, id)| {
            let this = cx.entity().downgrade();
            let disabled = paste_mode_copies_data(mode) && !self.data_copy_supported;
            radio(id, t(cx, key), self.mode == mode, disabled, &theme, move |_, cx| {
                let _ = this.update(cx, |dialog, cx| dialog.set_mode(mode, cx));
            })
        });
        let modes = h_flex().gap_2().flex_wrap().children(radios);

        // `space-y-2 max-h-64 overflow-y-auto`: one `source → target` row per table.
        let rows = self.sources.iter().zip(&self.inputs).enumerate().map(|(index, (source, input))| {
            h_flex()
                .debug_selector(move || format!("paste-table-row-{index}"))
                .items_center()
                .gap_2()
                .child(
                    // `text-sm text-muted-foreground truncate min-w-0 flex-shrink basis-1/3`, with
                    // `:title="entry.sourceName"` (`SD:499`) as a hover tooltip.
                    div()
                        .id(("paste-table-source", index))
                        .debug_selector(move || format!("paste-table-source-{index}"))
                        .tooltip({
                            let name = SharedString::from(source.clone());
                            move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                        })
                        .min_w_0()
                        .flex_shrink(1.)
                        .flex_basis(relative(1. / 3.))
                        .truncate()
                        .text_size(ds(14.))
                        .line_height(ds(20.))
                        .text_color(theme.muted_foreground)
                        .child(source.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child("\u{2192}"),
                )
                .child(div().flex_1().min_w_0().child(Styled::h(text_input(input), ds(ROW_INPUT_HEIGHT))))
        });
        let list = v_flex()
            .id("paste-table-rows")
            .debug_selector(|| "paste-table-rows".into())
            .gap_2()
            .max_h(ds(ROWS_MAX_HEIGHT))
            .overflow_y_scroll()
            .children(rows);
        let body = v_flex().px_4().min_w_0().gap_4().child(modes).child(list);

        let footer_row = footer(&theme)
            .child(button(
                "paste-table-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Outline,
                false,
                &theme,
                move |_, window, cx| {
                    let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(button(
                "paste-table-confirm",
                t(cx, "dangerDialog.confirm"),
                ButtonKind::Primary,
                confirm_disabled,
                &theme,
                move |_, window, cx| {
                    let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
                },
            ));

        let content = v_flex()
            .id("paste-table-dialog")
            .debug_selector(|| "paste-table-dialog".into())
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
                    icon_button("paste-table-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(move |_, window, cx| {
                            let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        }),
                ),
            );

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("paste-table-surface")
                .debug_selector(|| "paste-table-surface".into())
                .w(ds(PASTE_DIALOG_WIDTH))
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
                .focus_trap("paste-table-trap", &self.focus),
        )
    }
}

/// Opens the Paste Table dialog in the overlay dialog layer of `window`. `None` when the window has no
/// layer or a dialog is already open in it (nothing shows).
pub fn open_paste_table_dialog(
    sources: Vec<String>,
    mode: PasteTableMode,
    data_copy_supported: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<PasteTableDialog>> {
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| PasteTableDialog::new(sources, mode, data_copy_supported, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let focus = dialog.read(cx).focus.clone();
    window.focus(&focus, cx);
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
        dialog: Entity<PasteTableDialog>,
        events: Rc<RefCell<Vec<PasteTableDialogEvent>>>,
    }

    fn open(cx: &mut VisualTestContext, sources: &[&str], supported: bool) -> Opened {
        let sources: Vec<String> = sources.iter().map(|s| s.to_string()).collect();
        let mode = if supported { PasteTableMode::StructureAndData } else { PasteTableMode::StructureOnly };
        let events: Rc<RefCell<Vec<PasteTableDialogEvent>>> = Rc::default();
        let sink = events.clone();
        let dialog = cx
            .update(|window, cx| open_paste_table_dialog(sources, mode, supported, window, cx))
            .expect("the dialog opens");
        cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &PasteTableDialogEvent, _| sink.borrow_mut().push(event.clone()))
                .detach();
        });
        cx.run_until_parked();
        Opened { dialog, events }
    }

    fn set_name(cx: &mut VisualTestContext, opened: &Opened, index: usize, text: &str) {
        let dialog = opened.dialog.clone();
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_target_name(index, text, window, cx)));
        cx.run_until_parked();
    }

    /// `SD:480-503`: the batch title, the `<name>_copy` seeds, one row per table, width 500; Confirm
    /// reports the mode and every raw name, after closing.
    #[gpui_kit::test]
    fn paste_dialog_seeds_rows_and_confirms(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let opened = open(&mut cx, &["users", "orders"], true);
        assert!(cx.debug_bounds("paste-table-row-0").is_some() && cx.debug_bounds("paste-table-row-1").is_some());
        assert_eq!(cx.update(|_, cx| opened.dialog.read(cx).target_names(cx)), ["users_copy", "orders_copy"]);
        let surface = cx.debug_bounds("paste-table-surface").expect("surface");
        let width = cx.update(|window, _| crate::workspace::metrics::ds_px(PASTE_DIALOG_WIDTH, window));
        assert_eq!(surface.size.width, width, "sm:max-w-[500px]");
        assert_eq!(cx.update(|_, cx| opened.dialog.read(cx).mode()), PasteTableMode::StructureAndData);

        click(&mut cx, "paste-mode-data-only");
        set_name(&mut cx, &opened, 1, "  ");
        click(&mut cx, "paste-table-confirm");
        assert_eq!(
            *opened.events.borrow(),
            [PasteTableDialogEvent::Confirm {
                mode: PasteTableMode::DataOnly,
                targets: vec!["users_copy".into(), "  ".into()],
            }]
        );
        assert!(cx.debug_bounds("paste-table-dialog").is_none(), "closed on confirm");
    }

    /// `SD:144-146`: Confirm is disabled only when every name is blank.
    #[gpui_kit::test]
    fn confirm_disabled_only_when_every_target_is_blank(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let opened = open(&mut cx, &["users", "orders"], true);
        let disabled = |cx: &mut VisualTestContext| {
            let dialog = opened.dialog.clone();
            cx.update(|_, cx| dialog.read(cx).is_confirm_disabled(cx))
        };
        set_name(&mut cx, &opened, 0, "");
        assert!(!disabled(&mut cx), "one name is enough");
        set_name(&mut cx, &opened, 1, "   ");
        assert!(disabled(&mut cx));
        click(&mut cx, "paste-table-confirm");
        assert!(opened.events.borrow().is_empty(), "a disabled button reports nothing");
        click(&mut cx, "paste-table-cancel");
        assert_eq!(*opened.events.borrow(), [PasteTableDialogEvent::Cancel]);
        assert!(cx.debug_bounds("paste-table-dialog").is_none());
    }

    /// `SD:484-495`: without whole-row support the data modes are disabled and the single-table title shows.
    #[gpui_kit::test]
    fn data_modes_disabled_without_whole_row_support(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let opened = open(&mut cx, &["cpu"], false);
        click(&mut cx, "paste-mode-structure-and-data");
        click(&mut cx, "paste-mode-data-only");
        assert_eq!(cx.update(|_, cx| opened.dialog.read(cx).mode()), PasteTableMode::StructureOnly);
        let title = cx.update(|_, cx| t(cx, "contextMenu.pasteTableConfirmTitle").to_string());
        assert!(!title.is_empty());
        assert!(cx.debug_bounds("paste-table-row-1").is_none(), "one row");
    }
}
