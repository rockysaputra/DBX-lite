//! `components/export/SqlInsertModeDialog.vue` and `XlsxHeaderDialog.vue`: the two questions an
//! export asks before the save panel. Both are prompt-layer dialogs (like the danger confirm) that
//! emit [`SqlInsertEvent`] / [`XlsxHeaderEvent`]; Esc, Cancel and a click outside cancel.

use crate::workspace::metrics::ds;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render,
    SharedString, Window,
};

use crate::connection_dialog::modal_queue::{button, checkbox_row, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::i18n::{t, t_args};
use crate::theme::{with_opacity, DbxTheme};

/// `sm:max-w-md`.
pub const SQL_INSERT_DIALOG_WIDTH: f32 = 448.;
/// `sm:max-w-sm`.
pub const XLSX_DIALOG_WIDTH: f32 = 384.;
pub const MIN_SPLIT_SQL_PART_MB: u32 = 1;
pub const MAX_SPLIT_SQL_PART_MB: u32 = 4096;
const DEFAULT_SPLIT_SQL_PART_MB: u32 = 100;

// ---------------------------------------------------------------- SQL INSERT mode

/// `SqlInsertMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SqlInsertMode {
    /// `"batch"`: several rows per INSERT.
    #[default]
    Batch,
    /// `"single"`: one statement per row.
    Single,
}

impl SqlInsertMode {
    /// The core `SqlInsertMode` (`insertMode`, serialised `batch` / `single`).
    pub fn core(self) -> dbx_core::database_export::SqlInsertMode {
        match self {
            SqlInsertMode::Batch => dbx_core::database_export::SqlInsertMode::Batch,
            SqlInsertMode::Single => dbx_core::database_export::SqlInsertMode::Single,
        }
    }
}

/// `SqlExportOptions`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SqlExportOptions {
    pub insert_mode: SqlInsertMode,
    pub split_max_mb: Option<u32>,
}

/// `normalizedSplitSqlPartMaxMb` (`SqlInsertModeDialog.vue:23-27`, `DatabaseExportDialog.vue:168-172`)
/// over the text of the size field. The field is `type="number"` with `v-model.number`: an emptied or
/// invalid field holds `""`, `Number("")` is 0, and 0 clamps to 1. Otherwise the value is rounded into
/// 1..=4096. (100 is only the field's initial value.)
pub fn normalized_split_mb(text: &str) -> u32 {
    let value = match text.trim().parse::<f64>() {
        Ok(value) if value.is_finite() => value,
        _ => 0.0,
    };
    value.round().clamp(MIN_SPLIT_SQL_PART_MB as f64, MAX_SPLIT_SQL_PART_MB as f64) as u32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlInsertEvent {
    Confirm(SqlExportOptions),
    Cancel,
}

pub struct SqlInsertModeDialog {
    allow_split: bool,
    mode: SqlInsertMode,
    split: bool,
    split_input: Entity<InputState>,
    done: bool,
    focus: FocusHandle,
}

impl EventEmitter<SqlInsertEvent> for SqlInsertModeDialog {}

impl SqlInsertModeDialog {
    pub fn new(allow_split: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let split_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(DEFAULT_SPLIT_SQL_PART_MB.to_string(), window, cx);
            state
        });
        Self {
            allow_split,
            mode: SqlInsertMode::Batch,
            split: false,
            split_input,
            done: false,
            focus: cx.focus_handle(),
        }
    }

    pub fn mode(&self) -> SqlInsertMode {
        self.mode
    }

    pub fn allow_split(&self) -> bool {
        self.allow_split
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn select(&mut self, mode: SqlInsertMode, cx: &mut Context<Self>) {
        self.mode = mode;
        cx.notify();
    }

    pub fn set_split(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.allow_split {
            self.split = on;
            cx.notify();
        }
    }

    /// The options a Confirm now would send (`onConfirm`).
    pub fn options(&self, cx: &gpui_kit::App) -> SqlExportOptions {
        let split_max_mb =
            (self.allow_split && self.split).then(|| normalized_split_mb(self.split_input.read(cx).value().as_ref()));
        SqlExportOptions { insert_mode: self.mode, split_max_mb }
    }

    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        let options = self.options(cx);
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(SqlInsertEvent::Confirm(options));
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(SqlInsertEvent::Cancel);
    }
}

/// One option card: `flex items-start gap-3 rounded-md border p-3 hover:bg-accent/50`, a 16 px
/// radio, a `text-sm font-medium` title and a `text-xs text-muted-foreground` description.
fn option_card(
    id: &'static str,
    checked: bool,
    title: SharedString,
    description: SharedString,
    theme: &DbxTheme,
    on_select: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    let ring = div()
        .mt(ds(2.))
        .size(ds(16.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .bg(theme.background)
        .border_color(if checked { theme.primary } else { with_opacity(theme.muted_foreground, 0.8) })
        .when(checked, |ring| ring.child(div().size(ds(8.)).rounded_full().bg(theme.primary)));
    let accent = with_opacity(theme.accent, 0.5);
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .items_start()
        .gap(ds(12.))
        .p(ds(12.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .cursor_pointer()
        .hover(move |style| style.bg(accent))
        .child(ring)
        .child(
            v_flex()
                .min_w_0()
                .child(
                    div()
                        .text_size(ds(14.))
                        .line_height(ds(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(title),
                )
                .child(
                    div()
                        .mt_1()
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child(description),
                ),
        )
        .on_click(move |_, window, cx| on_select(window, cx))
}

fn dialog_title(text: SharedString) -> impl IntoElement {
    v_flex().px_4().child(div().text_size(ds(16.)).line_height(ds(16.)).font_weight(FontWeight::MEDIUM).child(text))
}

impl Render for SqlInsertModeDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let this = cx.entity().downgrade();
        let pick = |mode: SqlInsertMode| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut gpui_kit::App| {
                let _ = this.update(cx, |dialog, cx| dialog.select(mode, cx));
            }
        };
        let mut body = v_flex()
            .px_4()
            .py_2()
            .gap(ds(12.))
            .child(
                div()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "grid.sqlInsertModePrompt")),
            )
            .child(option_card(
                "sql-insert-mode-batch",
                self.mode == SqlInsertMode::Batch,
                t(cx, "grid.sqlInsertModeBatch"),
                t(cx, "grid.sqlInsertModeBatchDescription"),
                &theme,
                pick(SqlInsertMode::Batch),
            ))
            .child(option_card(
                "sql-insert-mode-single",
                self.mode == SqlInsertMode::Single,
                t(cx, "grid.sqlInsertModeSingle"),
                t(cx, "grid.sqlInsertModeSingleDescription"),
                &theme,
                pick(SqlInsertMode::Single),
            ));
        if self.allow_split {
            let toggle = this.clone();
            let mut split_box =
                v_flex().gap_2().p(ds(12.)).rounded(theme.radius_md).border_1().border_color(theme.border).child(
                    checkbox_row(
                        "sql-split-output",
                        self.split,
                        false,
                        t(cx, "databaseExport.splitSqlOutput"),
                        &theme,
                        move |_, cx| {
                            let _ = toggle.update(cx, |dialog, cx| {
                                let on = !dialog.split;
                                dialog.set_split(on, cx);
                            });
                        },
                    ),
                );
            if self.split {
                split_box = split_box
                    .child(
                        h_flex()
                            .pl_6()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(ds(12.))
                                    .line_height(ds(16.))
                                    .text_color(theme.muted_foreground)
                                    .child(t(cx, "databaseExport.splitSqlPartMaxMb")),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "sql-split-max-mb".into())
                                    .w(ds(96.))
                                    .h(ds(32.))
                                    .rounded(theme.radius_md)
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.background)
                                    .px_2()
                                    .child(Input::new(&self.split_input).appearance(false).bordered(false)),
                            ),
                    )
                    .child(
                        div().pl_6().text_size(ds(12.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(
                            t_args(
                                cx,
                                "databaseExport.splitSqlOutputDescription",
                                &[
                                    ("min", &MIN_SPLIT_SQL_PART_MB.to_string()),
                                    ("max", &MAX_SPLIT_SQL_PART_MB.to_string()),
                                ],
                            ),
                        ),
                    );
            }
            body = body.child(split_box);
        }
        let cancel = this.clone();
        let confirm = this.clone();
        let escape = this.clone();
        let outside = this.clone();
        v_flex()
            .id("sql-insert-mode-dialog")
            .debug_selector(|| "sql-insert-mode-dialog".into())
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
            .child(dialog_title(t(cx, "grid.sqlInsertModeTitle")))
            .child(body)
            .child(
                footer(&theme)
                    .child(button(
                        "sql-insert-mode-cancel",
                        t(cx, "common.cancel"),
                        ButtonKind::Outline,
                        false,
                        &theme,
                        move |_, window, cx| {
                            let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        },
                    ))
                    .child(button(
                        "sql-insert-mode-confirm",
                        t(cx, "common.confirm"),
                        ButtonKind::Primary,
                        false,
                        &theme,
                        move |_, window, cx| {
                            let _ = confirm.update(cx, |dialog, cx| dialog.confirm(window, cx));
                        },
                    )),
            )
    }
}

// ---------------------------------------------------------------- XLSX header

/// `XlsxHeaderMode` (`lib/export/xlsxHeader.ts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XlsxHeaderMode {
    #[default]
    Name,
    Comment,
    NameAndComment,
}

/// `XlsxExportOptions`: the dialog starts with `autoFilter` off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XlsxExportOptions {
    pub header_mode: XlsxHeaderMode,
    pub auto_filter: bool,
}

/// `buildXlsxHeaderOverrides` (`lib/export/xlsxHeader.ts:12-22`): `None` keeps the column names.
pub fn build_xlsx_header_overrides(
    columns: &[String],
    comments: &[Option<String>],
    mode: XlsxHeaderMode,
) -> Option<Vec<Option<String>>> {
    if mode == XlsxHeaderMode::Name {
        return None;
    }
    let overrides: Vec<Option<String>> = columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let comment = comments.get(index).and_then(|c| c.as_deref()).map(str::trim).filter(|c| !c.is_empty())?;
            Some(match mode {
                XlsxHeaderMode::Comment => comment.to_string(),
                _ => format!("{column} ({comment})"),
            })
        })
        .collect();
    overrides.iter().any(Option::is_some).then_some(overrides)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XlsxHeaderEvent {
    Confirm(XlsxExportOptions),
    Cancel,
}

pub struct XlsxHeaderDialog {
    show_header_options: bool,
    options: XlsxExportOptions,
    done: bool,
    focus: FocusHandle,
}

impl EventEmitter<XlsxHeaderEvent> for XlsxHeaderDialog {}

impl XlsxHeaderDialog {
    pub fn new(show_header_options: bool, cx: &mut Context<Self>) -> Self {
        Self { show_header_options, options: XlsxExportOptions::default(), done: false, focus: cx.focus_handle() }
    }

    pub fn options(&self) -> XlsxExportOptions {
        self.options
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn set_header_mode(&mut self, mode: XlsxHeaderMode, cx: &mut Context<Self>) {
        self.options.header_mode = mode;
        cx.notify();
    }

    pub fn set_auto_filter(&mut self, on: bool, cx: &mut Context<Self>) {
        self.options.auto_filter = on;
        cx.notify();
    }

    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(XlsxHeaderEvent::Confirm(self.options));
    }

    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.done {
            return;
        }
        self.done = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(XlsxHeaderEvent::Cancel);
    }
}

impl Render for XlsxHeaderDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let this = cx.entity().downgrade();
        let radio = |id: &'static str, mode: XlsxHeaderMode, label: SharedString| {
            let checked = self.options.header_mode == mode;
            let this = this.clone();
            let ring = div()
                .size(ds(16.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .bg(theme.background)
                .border_color(if checked { theme.primary } else { with_opacity(theme.muted_foreground, 0.8) })
                .when(checked, |ring| ring.child(div().size(ds(8.)).rounded_full().bg(theme.primary)));
            h_flex()
                .id(id)
                .debug_selector(move || id.to_string())
                .gap_2()
                .items_center()
                .cursor_pointer()
                .text_size(ds(14.))
                .line_height(ds(20.))
                .child(ring)
                .child(label)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |dialog, cx| dialog.set_header_mode(mode, cx));
                })
        };
        let mut body = v_flex().px_4().py_2().gap(ds(20.));
        if self.show_header_options {
            body = body.child(
                v_flex()
                    .child(
                        div()
                            .mb_3()
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "grid.xlsxHeaderPrompt")),
                    )
                    .child(
                        v_flex()
                            .gap(ds(12.))
                            .child(radio("xlsx-header-name", XlsxHeaderMode::Name, t(cx, "grid.xlsxHeaderOriginal")))
                            .child(radio(
                                "xlsx-header-comment",
                                XlsxHeaderMode::Comment,
                                t(cx, "grid.xlsxHeaderComment"),
                            ))
                            .child(radio(
                                "xlsx-header-name-comment",
                                XlsxHeaderMode::NameAndComment,
                                t(cx, "grid.xlsxHeaderNameAndComment"),
                            )),
                    ),
            );
        }
        let toggle = this.clone();
        body = body.child(
            v_flex()
                .gap(ds(12.))
                .child(
                    div()
                        .text_size(ds(14.))
                        .line_height(ds(20.))
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "grid.xlsxFilterPrompt")),
                )
                .child(checkbox_row(
                    "xlsx-auto-filter",
                    self.options.auto_filter,
                    false,
                    t(cx, "grid.xlsxIncludeAutoFilter"),
                    &theme,
                    move |_, cx| {
                        let _ = toggle.update(cx, |dialog, cx| {
                            let on = !dialog.options.auto_filter;
                            dialog.set_auto_filter(on, cx);
                        });
                    },
                )),
        );
        let cancel = this.clone();
        let confirm = this.clone();
        let escape = this.clone();
        let outside = this.clone();
        v_flex()
            .id("xlsx-header-dialog")
            .debug_selector(|| "xlsx-header-dialog".into())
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
            .child(dialog_title(t(cx, "grid.xlsxExportTitle")))
            .child(body)
            .child(
                footer(&theme)
                    .child(button(
                        "xlsx-header-cancel",
                        t(cx, "common.cancel"),
                        ButtonKind::Outline,
                        false,
                        &theme,
                        move |_, window, cx| {
                            let _ = cancel.update(cx, |dialog, cx| dialog.cancel(window, cx));
                        },
                    ))
                    .child(button(
                        "xlsx-header-confirm",
                        t(cx, "common.confirm"),
                        ButtonKind::Primary,
                        false,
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
    fn sql_insert_mode_dialog_choices() {
        // `normalizedSplitSqlPartMaxMb`: an empty or invalid field is `Number("")` = 0, clamped to 1.
        assert_eq!(normalized_split_mb(""), 1);
        assert_eq!(normalized_split_mb("abc"), 1);
        assert_eq!(normalized_split_mb("  "), 1);
        assert_eq!(normalized_split_mb("250"), 250);
        assert_eq!(normalized_split_mb("0"), 1);
        assert_eq!(normalized_split_mb("2.6"), 3);
        assert_eq!(normalized_split_mb("999999"), 4096);
        assert_eq!(SqlExportOptions::default().insert_mode, SqlInsertMode::Batch);
        assert_eq!(SqlInsertMode::Single.core(), dbx_core::database_export::SqlInsertMode::Single);
        assert_eq!(SqlInsertMode::Batch.core(), dbx_core::database_export::SqlInsertMode::Batch);
    }

    #[test]
    fn xlsx_header_overrides_follow_vue() {
        let columns = vec!["id".to_string(), "name".to_string()];
        let comments = vec![Some(" Key ".to_string()), None];
        assert_eq!(build_xlsx_header_overrides(&columns, &comments, XlsxHeaderMode::Name), None);
        assert_eq!(
            build_xlsx_header_overrides(&columns, &comments, XlsxHeaderMode::Comment),
            Some(vec![Some("Key".to_string()), None])
        );
        assert_eq!(
            build_xlsx_header_overrides(&columns, &comments, XlsxHeaderMode::NameAndComment),
            Some(vec![Some("id (Key)".to_string()), None])
        );
        assert_eq!(build_xlsx_header_overrides(&columns, &[None, None], XlsxHeaderMode::Comment), None);
        assert!(!XlsxExportOptions::default().auto_filter);
    }
}

#[cfg(test)]
mod view_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};

    fn open_sql(
        cx: &mut VisualTestContext,
        allow_split: bool,
    ) -> (Entity<SqlInsertModeDialog>, Rc<RefCell<Vec<SqlInsertEvent>>>) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let dialog = cx.update(|window, cx| {
            let dialog = cx.new(|cx| SqlInsertModeDialog::new(allow_split, window, cx));
            cx.subscribe(&dialog, move |_, event: &SqlInsertEvent, _| sink.borrow_mut().push(*event)).detach();
            assert!(overlay::show_prompt(
                dialog.clone().into(),
                crate::workspace::metrics::ds(SQL_INSERT_DIALOG_WIDTH),
                window,
                cx
            ));
            dialog
        });
        cx.run_until_parked();
        (dialog, events)
    }

    /// `sql-insert-mode-dialog`: batch is the default, "one row per statement" is the other
    /// choice, Confirm reports it and the ZIP split row exists only when the owner allows it.
    #[gpui_kit::test]
    fn sql_insert_mode_dialog_choices_render_and_confirm(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (_dialog, events) = open_sql(&mut cx, false);
        assert!(cx.debug_bounds("sql-insert-mode-dialog").is_some());
        assert!(cx.debug_bounds("sql-insert-mode-batch").is_some());
        assert!(cx.debug_bounds("sql-split-output").is_none(), "no ZIP split for rows already in memory");
        click(&mut cx, "sql-insert-mode-single");
        click(&mut cx, "sql-insert-mode-confirm");
        assert_eq!(
            events.borrow().as_slice(),
            [SqlInsertEvent::Confirm(SqlExportOptions { insert_mode: SqlInsertMode::Single, split_max_mb: None })]
        );
    }

    #[gpui_kit::test]
    fn zip_split_row_and_cancel(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = open_sql(&mut cx, true);
        click(&mut cx, "sql-split-output");
        assert!(cx.debug_bounds("sql-split-max-mb").is_some());
        assert_eq!(cx.update(|_, cx| dialog.read(cx).options(cx).split_max_mb), Some(100));
        click(&mut cx, "sql-insert-mode-cancel");
        assert_eq!(events.borrow().as_slice(), [SqlInsertEvent::Cancel]);
        assert!(cx.debug_bounds("sql-insert-mode-dialog").is_none(), "the prompt closed");
    }

    /// An emptied size field is `Number("")` = 0, clamped to 1 (`SqlInsertModeDialog.vue:23-27`), not 100.
    #[gpui_kit::test]
    fn emptied_split_field_confirms_one_mb(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _events) = open_sql(&mut cx, true);
        click(&mut cx, "sql-split-output");
        cx.update(|window, cx| {
            let input = dialog.read(cx).split_input.clone();
            input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        });
        assert_eq!(cx.update(|_, cx| dialog.read(cx).options(cx).split_max_mb), Some(1));
    }

    #[gpui_kit::test]
    fn xlsx_header_dialog_returns_the_choices(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        cx.update(|window, cx| {
            let dialog = cx.new(|cx| XlsxHeaderDialog::new(true, cx));
            cx.subscribe(&dialog, move |_, event: &XlsxHeaderEvent, _| sink.borrow_mut().push(*event)).detach();
            assert!(overlay::show_prompt(dialog.into(), crate::workspace::metrics::ds(XLSX_DIALOG_WIDTH), window, cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("xlsx-header-dialog").is_some());
        click(&mut cx, "xlsx-header-name-comment");
        click(&mut cx, "xlsx-auto-filter");
        click(&mut cx, "xlsx-header-confirm");
        assert_eq!(
            events.borrow().as_slice(),
            [XlsxHeaderEvent::Confirm(XlsxExportOptions {
                header_mode: XlsxHeaderMode::NameAndComment,
                auto_filter: true
            })]
        );
    }
}
