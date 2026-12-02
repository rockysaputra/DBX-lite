//! `components/export/ExportProgressDialog.vue`: the dialog a backend export (table or query
//! result) shows. Pure helpers first (what the Vue computed values return), then the view.
//!
//! The owner feeds [`ExportProgressState`] through [`ExportProgressDialog::update`] (the export
//! callback runs on the runtime; the UI applies it through a channel) and listens for
//! [`ExportProgressEvent`]. Minimize closes the prompt and hands the export to the background
//! tracker (`crate::tasks`), which the owner registered at the start (Ruling R9).

use crate::workspace::metrics::ds;
use std::time::{Duration, Instant};

use dbx_app::export::{ExportStatus, TableExportProgress};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, svg, Context, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render, Rgba,
    SharedString, Task, Window,
};

use crate::connection_dialog::modal_queue::{button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::DbxTheme;

/// `DialogContent` `sm:max-w-md`.
pub const EXPORT_PROGRESS_WIDTH: f32 = 448.;

/// The `status` strings of `exportProgressState` (`TableExportProgress.status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressStatus {
    Running,
    Writing,
    Done,
    Error,
    Cancelled,
}

impl ProgressStatus {
    pub fn from_core(status: &ExportStatus) -> Self {
        match status {
            ExportStatus::Running => ProgressStatus::Running,
            ExportStatus::Writing => ProgressStatus::Writing,
            ExportStatus::Done => ProgressStatus::Done,
            ExportStatus::Error => ProgressStatus::Error,
            ExportStatus::Cancelled => ProgressStatus::Cancelled,
        }
    }

    /// `isActive`.
    pub fn is_active(self) -> bool {
        matches!(self, ProgressStatus::Running | ProgressStatus::Writing)
    }

    /// `isFinished`.
    pub fn is_finished(self) -> bool {
        matches!(self, ProgressStatus::Done | ProgressStatus::Error | ProgressStatus::Cancelled)
    }
}

/// `exportProgressState`.
#[derive(Clone, Debug)]
pub struct ExportProgressState {
    pub title: SharedString,
    pub table_name: String,
    pub format: String,
    pub rows_exported: u64,
    pub total_rows: Option<u64>,
    pub status: ProgressStatus,
    pub error_message: Option<String>,
    pub file_path: Option<String>,
    pub started_at: Instant,
    pub finished_at: Option<Instant>,
    /// `canMinimize` (`ExportProgressDialog.vue:41`, `v-if` at `:160`): only an owner that hands the
    /// export to the background tracker sets it (the grid, `useDataGridExport.ts:1205,1329`).
    pub can_minimize: bool,
    /// `!disableCancel` (`ExportProgressDialog.vue:164`, `DataGrid.vue:13589` `:disable-cancel="!exportCancelHandler"`):
    /// a full-result fetch has no cancel handler in Vue, so its Cancel button is disabled.
    pub can_cancel: bool,
}

impl ExportProgressState {
    /// The state a started export begins with (`status: "Running"`, `rowsExported: 0`).
    pub fn running(title: SharedString, table_name: &str, format: &str, file_path: &str) -> Self {
        Self {
            title,
            table_name: table_name.to_string(),
            format: format.to_string(),
            rows_exported: 0,
            total_rows: None,
            status: ProgressStatus::Running,
            error_message: None,
            file_path: Some(file_path.to_string()),
            started_at: Instant::now(),
            finished_at: None,
            can_minimize: false,
            can_cancel: true,
        }
    }

    /// The `startQueryResultExport` / `startTableExport` progress callback (`UX:1242-1255`,
    /// `1337-1351`): the total never falls below the rows already written, and a terminal status
    /// stamps `finishedAt`.
    pub fn apply(&mut self, progress: &TableExportProgress, fallback_table_name: &str) {
        self.table_name =
            if progress.table_name.is_empty() { fallback_table_name.to_string() } else { progress.table_name.clone() };
        self.rows_exported = progress.rows_exported;
        self.total_rows = adjusted_total(progress.rows_exported, progress.total_rows);
        self.status = ProgressStatus::from_core(&progress.status);
        self.error_message = progress.error_message.clone().filter(|message| !message.is_empty());
        if self.status.is_finished() {
            self.finished_at = Some(Instant::now());
        }
    }

    /// `displayName`: the saved file's name, else `"<table> (.<format>)"`.
    pub fn display_name(&self) -> String {
        if let Some(path) = self.file_path.as_deref().map(str::trim).filter(|path| !path.is_empty()) {
            if let Some(name) = path.split(['/', '\\']).filter(|segment| !segment.is_empty()).next_back() {
                return name.to_string();
            }
        }
        format!("{} (.{})", self.table_name, self.format)
    }

    /// `progressPercent`.
    pub fn percent(&self) -> u32 {
        match self.total_rows {
            Some(total) if total > 0 => ((self.rows_exported as f64 / total as f64) * 100.0).round().min(100.0) as u32,
            _ => 0,
        }
    }

    /// `canRevealFile`.
    pub fn can_reveal(&self) -> bool {
        self.status == ProgressStatus::Done && self.file_path.as_deref().is_some_and(|path| !path.is_empty())
    }

    /// `elapsedText` (`formatDataTransferDuration`) at `now`.
    pub fn elapsed_text(&self, now: Instant) -> String {
        let end = self.finished_at.unwrap_or(now);
        format_data_transfer_duration(end.saturating_duration_since(self.started_at))
    }
}

/// `adjustedTotal`: a COUNT estimate below the rows already fetched is raised to them, so the bar
/// never shows 100 % while data is still arriving (`UX:791`).
pub fn adjusted_total(rows_exported: u64, total_rows: Option<u64>) -> Option<u64> {
    total_rows.map(|total| total.max(rows_exported))
}

/// `formatDataTransferDuration` (`useExportTracker.ts:345-358`).
pub fn format_data_transfer_duration(elapsed: Duration) -> String {
    let ms = elapsed.as_millis() as u64;
    if ms < 1000 {
        return format!("{ms} ms");
    }
    if ms < 60_000 {
        return format!("{:.1} s", (ms / 100) as f64 / 10.0);
    }
    let total_seconds = ms / 1000;
    let seconds = total_seconds % 60;
    let total_minutes = total_seconds / 60;
    if total_minutes < 60 {
        return format!("{total_minutes}m {seconds}s");
    }
    format!("{}h {}m {seconds}s", total_minutes / 60, total_minutes % 60)
}

/// `Number.prototype.toLocaleString()` for a count (en-US grouping).
pub(crate) fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// What the dialog asks of its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportProgressEvent {
    /// The Cancel button (`cancel_table_export` / `cancel_query_result_export`).
    Cancel,
    /// Close, after the export finished.
    Closed,
    /// Minimize (`emit("minimize")`): the dialog is gone, the export goes on in the background
    /// tracker.
    Minimized,
}

pub struct ExportProgressDialog {
    state: ExportProgressState,
    closed: bool,
    focus: FocusHandle,
    _ticker: Option<Task<()>>,
}

impl EventEmitter<ExportProgressEvent> for ExportProgressDialog {}

impl ExportProgressDialog {
    pub fn new(state: ExportProgressState, cx: &mut Context<Self>) -> Self {
        // `currentTime` ticks every second (`setInterval(..., 1000)`).
        let ticker = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        });
        Self { state, closed: false, focus: cx.focus_handle(), _ticker: Some(ticker) }
    }

    pub fn state(&self) -> &ExportProgressState {
        &self.state
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Applies one progress event (`exportProgressState.value = { ... }`).
    pub fn update(&mut self, progress: &TableExportProgress, fallback_table_name: &str, cx: &mut Context<Self>) {
        self.state.apply(progress, fallback_table_name);
        cx.notify();
    }

    /// Marks the export failed before the core reported (the request could not start).
    pub fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.state.status = ProgressStatus::Error;
        self.state.error_message = Some(message);
        self.state.finished_at = Some(Instant::now());
        cx.notify();
    }

    /// The saved file's path (`filePath: outputPath`, `useDataGridExport.ts:830`).
    pub fn set_file_path(&mut self, path: String, cx: &mut Context<Self>) {
        self.state.file_path = Some(path);
        cx.notify();
    }

    /// `exportProgressDialog.value = false` (`useDataGridExport.ts:822`): the save panel was cancelled, so the
    /// dialog goes away whatever its status.
    pub fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(ExportProgressEvent::Closed);
        cx.notify();
    }

    /// `update:open(false)`: only once the export is no longer active.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.state.status.is_active() {
            return;
        }
        self.closed = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(ExportProgressEvent::Closed);
        cx.notify();
    }

    /// Minimize (`ExportProgressDialog.vue:160-163`): closes the prompt while the export is active.
    /// The dialog keeps applying progress, so a late event is harmless.
    pub fn minimize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || !self.state.can_minimize || !self.state.status.is_active() {
            return;
        }
        self.closed = true;
        overlay::close_prompt(cx.entity_id(), window, cx);
        cx.emit(ExportProgressEvent::Minimized);
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.state.status.is_active() && self.state.can_cancel {
            cx.emit(ExportProgressEvent::Cancel);
        }
    }

    /// `revealExportFile`.
    fn reveal(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.state.file_path.clone().filter(|path| !path.is_empty()) {
            cx.reveal_path(std::path::Path::new(&path));
        }
    }
}

/// `translateBackendError(t, message)`.
pub fn translated_error(cx: &gpui_kit::App, message: &str) -> String {
    match cx.try_global::<crate::i18n::I18n>() {
        Some(i18n) => {
            crate::i18n::backend_errors::translate_backend_error(&|key, args| i18n.translate(key, args), message)
        }
        None => message.to_string(),
    }
}

fn icon(name: IconName, color: Rgba) -> impl IntoElement {
    svg().path(name.path()).size(ds(16.)).flex_shrink_0().text_color(color)
}

impl Render for ExportProgressDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let state = self.state.clone();
        let active = state.status.is_active();
        let this = cx.entity().downgrade();

        // `bg-muted rounded-full h-2 overflow-hidden`.
        let mut bar =
            div().id("export-progress-bar").w_full().h(ds(8.)).rounded_full().overflow_hidden().bg(theme.muted);
        bar = match state.status {
            ProgressStatus::Running | ProgressStatus::Writing => match state.total_rows.filter(|total| *total > 0) {
                Some(_) => bar.child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(theme.primary)
                        .w(gpui_kit::relative(state.percent() as f32 / 100.)),
                ),
                // The indeterminate bar slides; a static 42 % segment stands in for the animation.
                None => bar.child(div().h_full().w(gpui_kit::relative(0.42)).rounded_full().bg(theme.primary)),
            },
            ProgressStatus::Done => bar.child(div().h_full().w_full().rounded_full().bg(theme.success)),
            _ => bar,
        };

        let yellow = gpui_kit::rgb(0xeab308);
        let message = match state.status {
            ProgressStatus::Running => h_flex()
                .gap_2()
                .child(icon(IconName::LoaderCircle, theme.primary))
                .child(t(cx, "exportProgress.fetching")),
            ProgressStatus::Writing => h_flex()
                .gap_2()
                .child(icon(IconName::LoaderCircle, theme.primary))
                .child(t(cx, "exportProgress.writing")),
            ProgressStatus::Done => h_flex()
                .gap_2()
                .text_color(theme.success)
                .child(icon(IconName::CircleCheck, theme.success))
                .child(t(cx, "exportProgress.done")),
            ProgressStatus::Error => {
                let translated = state
                    .error_message
                    .as_deref()
                    .map(|message| translated_error(cx, message))
                    .filter(|message| !message.is_empty())
                    .map(SharedString::from);
                h_flex()
                    .gap_2()
                    .text_color(theme.destructive)
                    .child(icon(IconName::CircleX, theme.destructive))
                    .child(translated.unwrap_or_else(|| t(cx, "exportProgress.error")))
            }
            ProgressStatus::Cancelled => h_flex()
                .gap_2()
                .text_color(yellow)
                .child(icon(IconName::CircleAlert, yellow))
                .child(t(cx, "exportProgress.cancelled")),
        }
        .items_center()
        .text_size(ds(14.))
        .line_height(ds(20.));

        let rows_text = match state.total_rows.filter(|total| *total > 0) {
            Some(total) => t_args(
                cx,
                "exportProgress.rowsCount",
                &[("exported", &group_digits(state.rows_exported)), ("total", &group_digits(total))],
            ),
            None => t_args(cx, "exportProgress.rowsExported", &[("count", &group_digits(state.rows_exported))]),
        };
        let elapsed = t_args(cx, "exportProgress.elapsed", &[("duration", &state.elapsed_text(Instant::now()))]);

        let body = v_flex()
            .px_4()
            .py_4()
            .gap_4()
            .child(
                div()
                    .debug_selector(|| "export-progress-name".into())
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(theme.muted_foreground)
                    .child(state.display_name()),
            )
            .child(bar)
            .child(message)
            .child(
                div()
                    .debug_selector(|| "export-progress-rows".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(rows_text)
                    .child(div().ml_2().child(elapsed)),
            );

        let mut footer_row = footer(&theme);
        if active {
            let cancel = this.clone();
            let minimize = this.clone();
            if state.can_minimize {
                // `<Button v-if="canMinimize" variant="ghost" size="sm">` with `Minimize2 h-3.5 w-3.5
                // mr-1` (`ExportProgressDialog.vue:160-163`): hands the export to the background tracker.
                footer_row = footer_row.child(
                    small(button_frame(
                        "export-progress-minimize",
                        ButtonKind::Ghost,
                        false,
                        &theme,
                        move |_, window, cx| {
                            let _ = minimize.update(cx, |dialog, cx| dialog.minimize(window, cx));
                        },
                    ))
                    .child(
                        svg()
                            .path(IconName::Minimize2.path())
                            .size(ds(14.))
                            .mr(ds(4.))
                            .flex_shrink_0()
                            .text_color(theme.foreground),
                    )
                    .child(t(cx, "exportProgress.minimize")),
                );
            }
            // `<Button variant="outline" size="sm"><X class="h-3.5 w-3.5 mr-1" />` (`:164-167`).
            footer_row = footer_row.child(
                small(button_frame(
                    "export-progress-cancel",
                    ButtonKind::Outline,
                    !state.can_cancel,
                    &theme,
                    move |_, _, cx| {
                        let _ = cancel.update(cx, |dialog, cx| dialog.cancel(cx));
                    },
                ))
                .child(
                    svg()
                        .debug_selector(|| "export-progress-cancel-icon".into())
                        .path(IconName::X.path())
                        .size(ds(14.))
                        .mr(ds(4.))
                        .flex_shrink_0()
                        .text_color(theme.foreground),
                )
                .child(t(cx, "exportProgress.cancel")),
            );
        } else {
            let reveal = this.clone();
            let close = this.clone();
            if state.can_reveal() {
                footer_row = footer_row.child(
                    small(button_frame(
                        "export-progress-reveal",
                        ButtonKind::Primary,
                        false,
                        &theme,
                        move |_, _, cx| {
                            let _ = reveal.update(cx, |dialog, cx| dialog.reveal(cx));
                        },
                    ))
                    .child(
                        svg()
                            .debug_selector(|| "export-progress-reveal-icon".into())
                            .path(IconName::FolderOpen.path())
                            .size(ds(14.))
                            .mr(ds(4.))
                            .flex_shrink_0()
                            .text_color(theme.primary_foreground),
                    )
                    .child(t(cx, "exportProgress.openFolder")),
                );
            }
            footer_row = footer_row.child(
                small(button_frame(
                    "export-progress-close",
                    ButtonKind::Outline,
                    false,
                    &theme,
                    move |_, window, cx| {
                        let _ = close.update(cx, |dialog, cx| dialog.close(window, cx));
                    },
                ))
                .child(t(cx, "exportProgress.close")),
            );
        }

        let escape = this.clone();
        v_flex()
            .id("export-progress")
            .debug_selector(|| "export-progress".into())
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
                    let _ = escape.update(cx, |dialog, cx| dialog.close(window, cx));
                    cx.stop_propagation();
                }
            })
            .child(
                v_flex().px_4().child(
                    div()
                        .text_size(ds(16.))
                        .line_height(ds(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(state.title.clone()),
                ),
            )
            .child(body)
            .child(footer_row)
    }
}

/// `size="sm"` of `Button` (`h-7 text-[0.8rem]`), which every footer button of `ExportProgressDialog.vue`
/// (`:160-181`) uses; the prompt buttons default to `h-8` and 14 px.
const SMALL_BUTTON_HEIGHT: f32 = 28.;
const SMALL_BUTTON_TEXT: f32 = 12.8;

fn small<T: Styled>(button: T) -> T {
    // `Button` `size="sm"` has `gap-1`, on top of the icon's `mr-1`.
    button.h(ds(SMALL_BUTTON_HEIGHT)).text_size(ds(SMALL_BUTTON_TEXT)).gap(ds(4.))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(status: ExportStatus, exported: u64, total: Option<u64>) -> TableExportProgress {
        TableExportProgress {
            export_id: "e".into(),
            table_name: String::new(),
            rows_exported: exported,
            total_rows: total,
            status,
            error_message: None,
        }
    }

    fn state() -> ExportProgressState {
        ExportProgressState::running("Exporting Table Data".into(), "users", "csv", "/tmp/out/users.csv")
    }

    #[test]
    fn progress_updates_adjust_the_total_and_stamp_the_end() {
        let mut s = state();
        s.apply(&progress(ExportStatus::Running, 50, Some(100)), "users");
        assert_eq!((s.rows_exported, s.total_rows, s.percent()), (50, Some(100), 50));
        // A COUNT estimate that is too low is raised to the rows already written.
        s.apply(&progress(ExportStatus::Running, 120, Some(100)), "users");
        assert_eq!((s.total_rows, s.percent()), (Some(120), 100));
        assert!(s.status.is_active() && s.finished_at.is_none());
        s.apply(&progress(ExportStatus::Done, 120, Some(120)), "users");
        assert!(s.status.is_finished() && s.finished_at.is_some());
        assert!(s.can_reveal());
    }

    #[test]
    fn display_name_prefers_the_saved_file() {
        let mut s = state();
        assert_eq!(s.display_name(), "users.csv");
        s.file_path = Some("C:\\out\\a b.xlsx".into());
        assert_eq!(s.display_name(), "a b.xlsx");
        s.file_path = None;
        assert_eq!(s.display_name(), "users (.csv)");
    }

    #[test]
    fn durations_match_format_data_transfer_duration() {
        let f = |ms| format_data_transfer_duration(Duration::from_millis(ms));
        assert_eq!(f(0), "0 ms");
        assert_eq!(f(999), "999 ms");
        assert_eq!(f(1000), "1.0 s");
        assert_eq!(f(12_345), "12.3 s");
        assert_eq!(f(61_000), "1m 1s");
        assert_eq!(f(3_661_000), "1h 1m 1s");
    }

    #[test]
    fn no_total_means_zero_percent_and_an_error_cannot_be_revealed() {
        let mut s = state();
        assert_eq!(s.percent(), 0);
        s.apply(&progress(ExportStatus::Error, 3, None), "users");
        assert!(!s.can_reveal());
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }
}

#[cfg(test)]
mod view_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, window};

    fn open(cx: &mut VisualTestContext) -> (Entity<ExportProgressDialog>, Rc<RefCell<Vec<ExportProgressEvent>>>) {
        open_with(cx, true)
    }

    fn open_with(
        cx: &mut VisualTestContext,
        can_minimize: bool,
    ) -> (Entity<ExportProgressDialog>, Rc<RefCell<Vec<ExportProgressEvent>>>) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let dialog = cx.update(|window, cx| {
            let mut state =
                ExportProgressState::running("Exporting Table Data".into(), "users", "csv", "/tmp/users.csv");
            state.can_minimize = can_minimize;
            let dialog = cx.new(|cx| ExportProgressDialog::new(state, cx));
            cx.subscribe(&dialog, move |_, event: &ExportProgressEvent, _| sink.borrow_mut().push(event.clone()))
                .detach();
            assert!(overlay::show_prompt(
                dialog.clone().into(),
                crate::workspace::metrics::ds(EXPORT_PROGRESS_WIDTH),
                window,
                cx
            ));
            dialog
        });
        cx.run_until_parked();
        (dialog, events)
    }

    fn progress(status: ExportStatus, rows: u64, total: Option<u64>) -> TableExportProgress {
        TableExportProgress {
            export_id: "e".into(),
            table_name: String::new(),
            rows_exported: rows,
            total_rows: total,
            status,
            error_message: None,
        }
    }

    /// Minimize (`ExportProgressDialog.vue:160-163`) closes the prompt of a running export and tells
    /// the owner; a finished export has no Minimize.
    #[gpui_kit::test]
    fn minimize_closes_the_prompt_and_tells_the_owner(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = open(&mut cx);
        // The ghost Minimize sits left of Cancel (`ExportProgressDialog.vue:160-167`).
        let minimize = cx.debug_bounds("export-progress-minimize").expect("canMinimize");
        assert!(minimize.right() <= cx.debug_bounds("export-progress-cancel").unwrap().left());
        click(&mut cx, "export-progress-minimize");
        assert_eq!(events.borrow().as_slice(), [ExportProgressEvent::Minimized]);
        assert!(cx.debug_bounds("export-progress").is_none());
        // The dialog still applies the events that follow.
        cx.update(|_, cx| {
            dialog.update(cx, |d, cx| d.update(&progress(ExportStatus::Writing, 5, Some(10)), "users", cx))
        });
        assert_eq!(cx.update(|_, cx| dialog.read(cx).state().percent()), 50);
    }

    /// `size="sm"`: 28 px high buttons, and Cancel leads with the `X` icon (`ExportProgressDialog.vue:160-167`).
    #[gpui_kit::test]
    fn footer_buttons_are_small_and_cancel_has_an_icon(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _events) = open(&mut cx);
        let small = cx.update(|window, _| ds(SMALL_BUTTON_HEIGHT).to_pixels(window.rem_size()));
        for id in ["export-progress-minimize", "export-progress-cancel"] {
            let bounds = cx.debug_bounds(id).expect(id);
            assert_eq!(bounds.size.height, small, "{id} is h-7");
        }
        let cancel = cx.debug_bounds("export-progress-cancel").unwrap();
        let icon = cx.debug_bounds("export-progress-cancel-icon").expect("Cancel leads with the X icon");
        assert!(icon.left() >= cancel.left() && icon.right() <= cancel.right());

        // Finished: Open folder (leading with the FolderOpen icon) and Close are h-7 too (`:174-181`).
        cx.update(|_, cx| dialog.update(cx, |d, cx| d.update(&progress(ExportStatus::Done, 3, Some(3)), "users", cx)));
        cx.run_until_parked();
        for id in ["export-progress-reveal", "export-progress-close"] {
            assert_eq!(cx.debug_bounds(id).expect(id).size.height, small, "{id} is h-7");
        }
        let reveal = cx.debug_bounds("export-progress-reveal").unwrap();
        let icon = cx.debug_bounds("export-progress-reveal-icon").expect("Open folder leads with the FolderOpen icon");
        assert!(icon.left() >= reveal.left() && icon.right() <= reveal.right());
    }

    /// Review B M2: `v-if="canMinimize"`. An owner that does not hand the export to the tracker gets
    /// no Minimize, so its export can never be hidden and stuck.
    #[gpui_kit::test]
    fn minimize_hidden_when_cannot_minimize(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = open_with(&mut cx, false);
        assert!(cx.debug_bounds("export-progress-cancel").is_some());
        assert!(cx.debug_bounds("export-progress-minimize").is_none());
        // Not even from code.
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.minimize(window, cx)));
        cx.run_until_parked();
        assert!(events.borrow().is_empty());
        assert!(cx.debug_bounds("export-progress").is_some());
    }

    /// `progress_updates_and_cancel`: rows and the total show, Cancel goes to the owner, a running
    /// export cannot be closed, and a finished one can be.
    #[gpui_kit::test]
    fn progress_dialog_updates_cancels_and_closes(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = open(&mut cx);
        assert!(cx.debug_bounds("export-progress").is_some());
        assert!(cx.debug_bounds("export-progress-cancel").is_some());
        assert!(cx.debug_bounds("export-progress-close").is_none());
        cx.update(|_, cx| {
            dialog.update(cx, |d, cx| d.update(&progress(ExportStatus::Running, 40, Some(100)), "users", cx))
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| dialog.read(cx).state().percent()), 40);
        click(&mut cx, "export-progress-cancel");
        assert_eq!(events.borrow().as_slice(), [ExportProgressEvent::Cancel]);
        // Esc does not close a running export.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("export-progress").is_some());
        cx.update(|_, cx| {
            dialog.update(cx, |d, cx| d.update(&progress(ExportStatus::Cancelled, 40, Some(100)), "users", cx))
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("export-progress-cancel").is_none());
        click(&mut cx, "export-progress-close");
        assert_eq!(events.borrow().last(), Some(&ExportProgressEvent::Closed));
        assert!(cx.debug_bounds("export-progress").is_none());
    }
}
