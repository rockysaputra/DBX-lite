//! The delete confirms of the SQL Library (`SqlLibraryPanel.vue:1448-1480`, and the sidebar's
//! `showDeleteSavedSqlConfirm`): a title, a description and an outline Cancel beside a destructive
//! "Confirm Delete" (`Button size="sm"`, `DialogContent class="sm:max-w-[380px]"`).

use crate::workspace::metrics::{ds, ds_px};
use std::rc::Rc;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{div, prelude::*, App, Context, FontWeight, SharedString, Window};

use crate::connection_dialog::widgets::{button_frame, icon_button, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// `sm:max-w-[380px]`.
pub const DELETE_DIALOG_WIDTH: f32 = 380.;
/// `max-w-sm` (the batch delete dialog has no width class).
pub const BATCH_DIALOG_WIDTH: f32 = 384.;

type OnConfirm = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct DeleteConfirm {
    title: SharedString,
    message: SharedString,
    on_confirm: OnConfirm,
}

impl DeleteConfirm {
    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn message(&self) -> &SharedString {
        &self.message
    }
}

impl gpui_kit::Render for DeleteConfirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let confirm = self.on_confirm.clone();
        // The Destructive variant carries its own hover (`hover:bg-destructive/20`).
        let destructive = with_opacity(theme.destructive, 0.1);
        v_flex()
            .debug_selector(|| "library-delete-confirm".into())
            .relative()
            .w_full()
            .min_w_0()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex().p(ds(16.)).gap(ds(16.)).child(
                    v_flex()
                        .gap(ds(8.))
                        .child(
                            div()
                                .debug_selector(|| "library-delete-title".into())
                                .text_size(ds(16.))
                                .line_height(ds(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .child(self.title.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "library-delete-message".into())
                                .min_w_0()
                                .text_color(theme.muted_foreground)
                                .child(self.message.clone()),
                        ),
                ),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .child(
                        button_frame("library-delete-cancel", ButtonVariant::Outline, false, &theme)
                            .h(ds(28.))
                            .px(ds(10.))
                            .child(t(cx, "dangerDialog.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        button_frame("library-delete-confirm-button", ButtonVariant::Destructive, false, &theme)
                            .h(ds(28.))
                            .px(ds(10.))
                            .bg(destructive)
                            .child(t(cx, "dangerDialog.deleteConfirm"))
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                confirm(window, cx);
                            }),
                    ),
            )
            .child(
                div().absolute().top(ds(8.)).right(ds(8.)).child(
                    icon_button("library-delete-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    }
}

/// Opens the confirm; `on_confirm` runs after the dialog closes.
pub fn open_delete_confirm(
    title: SharedString,
    message: SharedString,
    width: f32,
    on_confirm: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Entity<DeleteConfirm> {
    use gpui_kit::AppContext as _;
    let dialog = cx.new(|_| DeleteConfirm { title, message, on_confirm: Rc::new(on_confirm) });
    let content = dialog.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .w(ds_px(width, window))
            .centered()
            .p_0()
            .close_button(false)
            .entrance(DialogEntrance::None)
            .child(content.clone())
    });
    dialog
}
