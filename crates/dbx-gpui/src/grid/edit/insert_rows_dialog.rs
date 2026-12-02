//! `components/grid/DataGridInsertRowsDialog.vue` ("Insert Multiple Rows…"): the row count (1 to
//! 1000) and where the rows go. A prompt-layer dialog like the export dialogs; Enter in the count
//! inserts, Esc, Cancel and a click outside close it.

use crate::workspace::metrics::ds;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render,
    SharedString, Subscription, Window,
};

use super::pending::DATA_GRID_MAX_BATCH_INSERT_ROWS;
use super::row_actions::InsertPosition;
use crate::connection_dialog::modal_queue::{button, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::i18n::{t, t_args};
use crate::theme::DbxTheme;

/// `sm:max-w-[420px]`.
pub const INSERT_ROWS_DIALOG_WIDTH: f32 = 420.;

/// `parseIntegerOrNull`: a whole number written in digits, at least 1.
pub fn parse_row_count(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<usize>().ok().filter(|value| *value >= 1)
}

/// `parsedCount`: the count capped at [`DATA_GRID_MAX_BATCH_INSERT_ROWS`].
pub fn capped_row_count(raw: &str) -> Option<usize> {
    parse_row_count(raw).map(|count| count.min(DATA_GRID_MAX_BATCH_INSERT_ROWS))
}

/// `inputInvalid`: something was typed and it is not a count.
pub fn row_count_invalid(raw: &str) -> bool {
    !raw.trim().is_empty() && parse_row_count(raw).is_none()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertRowsEvent {
    Insert { count: usize, position: InsertPosition },
    Cancel,
}

pub struct InsertRowsDialog {
    can_place: bool,
    position: InsertPosition,
    count: Entity<InputState>,
    done: bool,
    focus: FocusHandle,
    _enter: Subscription,
}

impl EventEmitter<InsertRowsEvent> for InsertRowsDialog {}

impl InsertRowsDialog {
    /// Opens with a count of 1 and the position the Add Row menu holds (`end` when no single row is
    /// selected: above / below mean nothing then).
    pub fn new(can_place: bool, initial: InsertPosition, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let count = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value("1", window, cx);
            state
        });
        let enter = cx.subscribe_in(&count, window, |dialog, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                dialog.confirm(window, cx);
            }
        });
        Self {
            can_place,
            position: if can_place { initial } else { InsertPosition::End },
            count,
            done: false,
            focus: cx.focus_handle(),
            _enter: enter,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn count_input(&self) -> &Entity<InputState> {
        &self.count
    }

    pub fn position(&self) -> InsertPosition {
        self.position
    }

    pub fn can_place(&self) -> bool {
        self.can_place
    }

    /// What the count box holds.
    pub fn raw_count(&self, cx: &gpui_kit::App) -> String {
        self.count.read(cx).value().to_string()
    }

    pub fn set_position(&mut self, position: InsertPosition, cx: &mut Context<Self>) {
        if position == InsertPosition::End || self.can_place {
            self.position = position;
            cx.notify();
        }
    }

    /// `confirmInsert`: nothing happens while the count is not a number.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        let Some(count) = capped_row_count(&self.raw_count(cx)) else { return };
        self.done = true;
        let position = self.position;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(InsertRowsEvent::Insert { count, position });
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(InsertRowsEvent::Cancel);
    }
}

/// `<label class="flex items-center gap-2 text-sm"><input type="radio" class="h-3.5 w-3.5 ...">`.
fn radio_row(
    id: &'static str,
    checked: bool,
    disabled: bool,
    label: SharedString,
    theme: &DbxTheme,
    on_select: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    let ring = div()
        .size(ds(14.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .bg(theme.background)
        .border_color(if checked { theme.primary } else { theme.input })
        .when(checked, |ring| ring.child(div().size(ds(6.)).rounded_full().bg(theme.primary)));
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .gap_2()
        .text_size(ds(14.))
        .line_height(ds(20.))
        .text_color(theme.foreground)
        .child(ring)
        .child(label)
        .map(|row| {
            if disabled {
                row.opacity(0.5)
            } else {
                row.cursor_pointer().on_click(move |_, window, cx| on_select(window, cx))
            }
        })
}

impl Render for InsertRowsDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let this = cx.entity().downgrade();
        let raw = self.raw_count(cx);
        let invalid = row_count_invalid(&raw);
        let max = DATA_GRID_MAX_BATCH_INSERT_ROWS.to_string();
        let pick = |position: InsertPosition| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut gpui_kit::App| {
                let _ = this.update(cx, |dialog, cx| dialog.set_position(position, cx));
            }
        };
        let count_box = div()
            .debug_selector(|| "insert-rows-count".into())
            .w(ds(160.))
            .h(ds(32.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(if invalid { theme.destructive } else { theme.input })
            .bg(theme.background)
            .px_2()
            .child(Input::new(&self.count).appearance(false).bordered(false));
        let body = v_flex()
            .px_4()
            .py_2()
            .gap(ds(12.))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "grid.insertRowCountLabel")),
                    )
                    .child(count_box)
                    .when(invalid, |col| {
                        col.child(
                            div()
                                .debug_selector(|| "insert-rows-invalid".into())
                                .text_size(ds(14.))
                                .line_height(ds(20.))
                                .text_color(theme.destructive)
                                .child(t(cx, "grid.insertRowCountInvalid")),
                        )
                    })
                    .child(
                        div().text_size(ds(12.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(t_args(
                            cx,
                            "grid.insertRowsMaxHint",
                            &[("max", &max)],
                        )),
                    ),
            )
            .child(
                v_flex()
                    .gap(ds(6.))
                    .child(
                        div()
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "grid.insertRowPositionLabel")),
                    )
                    .child(radio_row(
                        "insert-rows-above",
                        self.position == InsertPosition::Above,
                        !self.can_place,
                        t(cx, "grid.insertPositionAbove"),
                        &theme,
                        pick(InsertPosition::Above),
                    ))
                    .child(radio_row(
                        "insert-rows-below",
                        self.position == InsertPosition::Below,
                        !self.can_place,
                        t(cx, "grid.insertPositionBelow"),
                        &theme,
                        pick(InsertPosition::Below),
                    ))
                    .child(radio_row(
                        "insert-rows-end",
                        self.position == InsertPosition::End,
                        false,
                        t(cx, "grid.insertPositionEnd"),
                        &theme,
                        pick(InsertPosition::End),
                    )),
            );

        let cancel = this.clone();
        let confirm = this.clone();
        let escape = this.clone();
        let outside = this.clone();
        v_flex()
            .id("insert-rows-dialog")
            .debug_selector(|| "insert-rows-dialog".into())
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
                    let _ = escape.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                let _ = outside.update(cx, |dialog, cx| dialog.cancel(window, cx));
            })
            .child(
                v_flex()
                    .px_4()
                    .gap_2()
                    .child(
                        div()
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "grid.insertRowsTitle")),
                    )
                    .child(
                        div()
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "grid.insertRowsDescription")),
                    ),
            )
            .child(body)
            .child(
                footer(&theme)
                    .child(button(
                        "insert-rows-cancel",
                        t(cx, "dangerDialog.cancel"),
                        ButtonKind::Outline,
                        false,
                        &theme,
                        move |_, window, cx| {
                            let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        },
                    ))
                    .child(button(
                        "insert-rows-confirm",
                        t(cx, "grid.insertRowsConfirm"),
                        ButtonKind::Primary,
                        capped_row_count(&raw).is_none(),
                        &theme,
                        move |_, window, cx| {
                            let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
                        },
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_multiple_dialog_caps_1000_and_enter_inserts() {
        // `parseIntegerOrNull`: digits only, at least 1.
        assert_eq!(parse_row_count("5"), Some(5));
        assert_eq!(parse_row_count(" 12 "), Some(12));
        assert_eq!(parse_row_count("0"), None);
        assert_eq!(parse_row_count("-3"), None);
        assert_eq!(parse_row_count("2.5"), None);
        assert_eq!(parse_row_count(""), None);
        // The count is capped at 1000 (`MAX_INSERT_ROWS`).
        assert_eq!(capped_row_count("1000"), Some(1000));
        assert_eq!(capped_row_count("5000"), Some(1000));
        // The error shows for something typed that is not a count, not for an empty box.
        assert!(row_count_invalid("abc"));
        assert!(row_count_invalid("0"));
        assert!(!row_count_invalid(""));
        assert!(!row_count_invalid("7"));
    }
}
