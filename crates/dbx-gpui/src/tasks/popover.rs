//! `components/export/ExportProgressPopover.vue` ("EP"): the toolbar button and the panel of
//! background tasks. The pure helpers first (what the Vue functions return, tested without a
//! window), then the entity.
//!
//! The elapsed time ticks through a 1 s timer that runs only while the panel is open and notifies
//! only this entity (EP:29-33); the clock is the tracker's, so a row's live duration and a frozen
//! one read the same time source.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    anchored, canvas, deferred, div, percentage, point, prelude::*, relative, svg, Animation, AnimationExt as _,
    AnyElement, App, Bounds, ClipboardItem, Context, Div, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton,
    Pixels, Render, Rgba, SharedString, Stateful, Subscription, Task, Transformation, Window,
};

use super::model::{
    data_transfer_failure_copy_text, format_elapsed_ms, sql_file_failure_copy_text, BackgroundTask,
    DatabaseExportSource, TaskKind, TaskStatus, TaskTracker,
};
use super::TaskTrackerView;
use crate::grid::export::progress::{group_digits, translated_error};
use crate::i18n::{t, t_args, tn};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::{ds, ds_px, TOOLBAR_BUTTON};
use crate::workspace::title_bar::{ghost_with_hover, Toast};
use crate::workspace::with_tooltip;

/// `MAX_VISIBLE` (EP:24).
pub const MAX_VISIBLE: usize = 5;
/// The copied flash (EP:318-321).
const COPIED_FLASH: Duration = Duration::from_millis(2000);
/// `toast(t("exportProgress.failureDetailCopied"))` (the default toast duration).
const COPIED_TOAST: Duration = Duration::from_millis(2000);
/// `w-[min(92vw,30rem)]` (EP:347): 30 rem is 480 px.
const PANEL_WIDTH: f32 = 480.;
/// `max-h-96` (EP:352).
const LIST_MAX_HEIGHT: f32 = 384.;
/// `max-h-44` (EP:397).
const DETAILS_MAX_HEIGHT: f32 = 176.;

// ---------------------------------------------------------------- pure helpers (EP script)

/// A Vue number is truthy when it is not 0: `task.totalRows` and friends.
fn truthy(value: Option<u64>) -> Option<u64> {
    value.filter(|value| *value > 0)
}

/// `Math.round(a / b * 100)` capped at `cap`.
fn percent(numerator: u64, denominator: u64, cap: u64) -> u8 {
    (((numerator as f64 / denominator as f64) * 100.0).round() as u64).min(cap) as u8
}

/// `progressValue` (EP:62-90).
pub fn progress_value(task: &BackgroundTask) -> u8 {
    let finished = task.status.is_finished();
    match task.kind {
        TaskKind::DatabaseExport => {
            if let Some(overall) = task.overall_percent {
                return overall;
            }
            if task.total_objects == 0 {
                return 0;
            }
            percent(task.object_index as u64, task.total_objects as u64, 100)
        }
        TaskKind::SqlFile => {
            let total = task.total_rows.unwrap_or(task.statement_index as u64);
            if task.status == TaskStatus::Done {
                return 100;
            }
            if total == 0 {
                return 0;
            }
            percent(task.rows_exported, total, 95)
        }
        TaskKind::DataTransfer => {
            if task.total_tables == 0 {
                return 0;
            }
            if task.status == TaskStatus::Done {
                return 100;
            }
            percent(task.table_index as u64, task.total_tables as u64, 95)
        }
        TaskKind::MultiDbExecution => {
            if finished {
                return 100;
            }
            let multi = task.multi_db.as_ref();
            let total = multi.map_or(0, |multi| multi.total) as u64;
            if total == 0 {
                return 0;
            }
            percent(multi.map_or(0, |multi| multi.completed) as u64, total, 95)
        }
        TaskKind::SchemaDiff | TaskKind::DataCompare => {
            if finished {
                return 100;
            }
            let compare = task.compare.as_ref();
            let total = compare.and_then(|compare| compare.total).unwrap_or(0) as u64;
            if total == 0 {
                return 0;
            }
            percent(compare.and_then(|compare| compare.current).unwrap_or(0) as u64, total, 95)
        }
        TaskKind::TableExport => match truthy(task.total_rows) {
            Some(total) => percent(task.rows_exported, total, 100),
            None => 0,
        },
    }
}

/// The `v-if` of the determinate bar (EP:363-369): otherwise the indeterminate one shows.
pub fn has_determinate_bar(task: &BackgroundTask) -> bool {
    truthy(task.total_rows).is_some()
        || (task.kind == TaskKind::DatabaseExport && (task.total_objects > 0 || task.overall_percent.is_some()))
        || (task.kind == TaskKind::DataTransfer && task.total_tables > 0)
        || (task.kind == TaskKind::MultiDbExecution && task.multi_db.as_ref().is_some_and(|multi| multi.total > 0))
        || (matches!(task.kind, TaskKind::SchemaDiff | TaskKind::DataCompare)
            && task.compare.as_ref().is_some_and(|compare| compare.total.unwrap_or(0) > 0))
}

/// `taskFileName` (EP:94-99): the last non-empty path segment.
pub fn file_name(path: &str) -> String {
    path.trim().split(['/', '\\']).filter(|segment| !segment.is_empty()).next_back().unwrap_or_default().to_string()
}

/// `taskTitle` (EP:101-116).
pub fn task_title(task: &BackgroundTask, cx: &App) -> SharedString {
    let named = |key: &str| t_args(cx, key, &[("name", task.label.as_str())]);
    match task.kind {
        TaskKind::DatabaseExport => named(if task.database_export_source == Some(DatabaseExportSource::Scheduled) {
            "exportProgress.databaseBackupTitle"
        } else {
            "exportProgress.databaseExportTitle"
        }),
        TaskKind::SqlFile => named("exportProgress.sqlFileTitle"),
        TaskKind::DataTransfer => named("exportProgress.dataTransferTitle"),
        TaskKind::MultiDbExecution => named("exportProgress.multiDbExecutionTitle"),
        TaskKind::SchemaDiff => named("exportProgress.schemaDiffTitle"),
        TaskKind::DataCompare => named("exportProgress.dataCompareTitle"),
        TaskKind::TableExport => {
            let saved = file_name(&task.file_path);
            if saved.is_empty() {
                format!("{}.{}", task.label, task.format).into()
            } else {
                saved.into()
            }
        }
    }
}

/// `comparePhaseText` (EP:118-130): an unknown phase shows as itself.
fn compare_phase_text(phase: Option<&str>, cx: &App) -> String {
    let Some(phase) = phase.filter(|phase| !phase.is_empty()) else { return String::new() };
    let key = match phase {
        "loading-table-lists" => "exportProgress.comparePhase.loadingTableLists",
        "loading-source-details" => "exportProgress.comparePhase.loadingSourceDetails",
        "loading-target-details" => "exportProgress.comparePhase.loadingTargetDetails",
        "loading-extra-objects" => "exportProgress.comparePhase.loadingExtraObjects",
        "comparing" => "exportProgress.comparePhase.comparing",
        "generating" => "exportProgress.comparePhase.generating",
        "complete" => "exportProgress.comparePhase.complete",
        other => return t(cx, other).to_string(),
    };
    t(cx, key).to_string()
}

fn join_nonempty(parts: [String; 3]) -> String {
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// `rowsText` (EP:132-193) at `now_ms`.
pub fn rows_text(task: &BackgroundTask, now_ms: u64, cx: &App) -> String {
    let active = task.status.is_active();
    let compare = task.compare.clone().unwrap_or_default();
    let count = |value: usize| group_digits(value as u64);
    match task.kind {
        TaskKind::SchemaDiff | TaskKind::DataCompare => {
            if active {
                let total = compare.total.filter(|total| *total > 0);
                let progress = total.map_or(String::new(), |total| format!("{}/{total}", compare.current.unwrap_or(0)));
                let phase = compare_phase_text(compare.phase.as_deref(), cx);
                let object = compare.current_object.clone().unwrap_or_default();
                return join_nonempty(if task.kind == TaskKind::SchemaDiff {
                    [phase, object, progress]
                } else {
                    [phase, progress, object]
                });
            }
            if task.kind == TaskKind::SchemaDiff {
                return t_args(
                    cx,
                    "exportProgress.schemaDiffSummary",
                    &[("count", &compare.result_count.unwrap_or(0).to_string())],
                )
                .to_string();
            }
            t_args(
                cx,
                "exportProgress.dataCompareSummary",
                &[
                    ("tables", &compare.total.unwrap_or(0).to_string()),
                    ("same", &compare.same_count.unwrap_or(0).to_string()),
                    ("different", &compare.different_count.unwrap_or(0).to_string()),
                    ("failed", &compare.failed_count.unwrap_or(0).to_string()),
                    ("added", &compare.added_count.unwrap_or(0).to_string()),
                    ("removed", &compare.removed_count.unwrap_or(0).to_string()),
                    ("modified", &compare.modified_count.unwrap_or(0).to_string()),
                ],
            )
            .to_string()
        }
        TaskKind::DatabaseExport => {
            if let Some(overall) = task.overall_percent {
                return format!("{overall}%");
            }
            if task.total_objects > 0 {
                return t_args(
                    cx,
                    "exportProgress.objectsCount",
                    &[("current", &count(task.object_index)), ("total", &count(task.total_objects))],
                )
                .to_string();
            }
            t_args(cx, "exportProgress.rowsExported", &[("count", &group_digits(task.rows_exported))]).to_string()
        }
        TaskKind::SqlFile => t_args(
            cx,
            "exportProgress.statementsCount",
            &[("done", &count(task.success_count)), ("failed", &count(task.failure_count))],
        )
        .to_string(),
        TaskKind::DataTransfer => {
            let table_text = if task.total_tables > 0 {
                t_args(
                    cx,
                    "exportProgress.tablesCount",
                    &[("current", &count(task.table_index)), ("total", &count(task.total_tables))],
                )
                .to_string()
            } else {
                task.current_table.clone()
            };
            let rows_short = t(cx, "exportProgress.rowsShort");
            let row_text = match truthy(task.total_rows) {
                Some(total) => {
                    format!("{} / {} {rows_short}", group_digits(task.rows_exported), group_digits(total))
                }
                None => format!("{} {rows_short}", group_digits(task.rows_exported)),
            };
            let finished_at = task.finished_at.unwrap_or(now_ms);
            let duration = format_elapsed_ms(finished_at as i64 - task.started_at.unwrap_or(finished_at) as i64);
            let duration_text = t_args(cx, "exportProgress.elapsed", &[("duration", &duration)]);
            if task.current_table.is_empty() {
                format!("{table_text} · {duration_text}")
            } else {
                format!("{table_text} · {} · {row_text} · {duration_text}", task.current_table)
            }
        }
        TaskKind::MultiDbExecution => {
            let multi = task.multi_db.clone().unwrap_or_default();
            t_args(
                cx,
                "exportProgress.multiDbTargets",
                &[
                    ("completed", &count(multi.completed)),
                    ("total", &count(multi.total)),
                    ("success", &count(multi.success_count)),
                    ("failed", &count(multi.failure_count)),
                ],
            )
            .to_string()
        }
        TaskKind::TableExport => match truthy(task.total_rows) {
            Some(total) => format!("{} / {}", group_digits(task.rows_exported), group_digits(total)),
            None => format!("{} {}", group_digits(task.rows_exported), t(cx, "exportProgress.rowsShort")),
        },
    }
}

/// `taskStatusText` (EP:195-202).
pub fn status_text(task: &BackgroundTask, cx: &App) -> String {
    if task.status == TaskStatus::Cancelling {
        return t(cx, "databaseBackup.cancelling").to_string();
    }
    if !matches!(task.kind, TaskKind::SchemaDiff | TaskKind::DataCompare) {
        return String::new();
    }
    t(
        cx,
        match task.status {
            TaskStatus::Running => "exportProgress.compareRunning",
            TaskStatus::Done => "exportProgress.compareDone",
            TaskStatus::Error => "exportProgress.compareError",
            _ => "exportProgress.compareCancelled",
        },
    )
    .to_string()
}

/// `elapsedText` (EP:204-208).
pub fn elapsed_text(task: &BackgroundTask, now_ms: u64, cx: &App) -> String {
    let Some(started) = task.started_at else { return String::new() };
    let finished = task.finished_at.unwrap_or(now_ms);
    t_args(cx, "exportProgress.elapsed", &[("duration", &format_elapsed_ms(finished as i64 - started as i64))])
        .to_string()
}

/// `databaseObjectText` (EP:210-220): the object being exported, only while the task is active.
pub fn database_object_text(task: &BackgroundTask, cx: &App) -> String {
    if task.kind != TaskKind::DatabaseExport || !task.status.is_active() || task.current_object.is_empty() {
        return String::new();
    }
    if task.preparing || task.total_objects == 0 {
        return t_args(cx, "databaseExport.preparingObject", &[("object", &task.current_object)]).to_string();
    }
    t_args(
        cx,
        "databaseExport.currentTable",
        &[
            ("table", &task.current_object),
            ("current", &group_digits(task.object_index as u64)),
            ("total", &group_digits(task.total_objects as u64)),
        ],
    )
    .to_string()
}

/// `canRevealTaskFile` (EP:270): one local output file. A SQL-file `filePath` can be a `"; "`-joined
/// list of inputs, and a data transfer has no file. `isTauriRuntime()` is always true here.
pub fn can_reveal(task: &BackgroundTask) -> bool {
    matches!(task.kind, TaskKind::TableExport | TaskKind::DatabaseExport)
        && task.status == TaskStatus::Done
        && !task.file_path.is_empty()
}

/// `failureDetailCount` (EP:292-295): the listed failures plus the omitted ones.
pub fn failure_detail_count(task: &BackgroundTask) -> usize {
    if task.kind == TaskKind::SqlFile {
        task.sql_file_failures.len() + task.sql_file_failures_omitted
    } else {
        task.transfer_failures.len() + task.transfer_failures_omitted
    }
}

/// `hasUnlistedTaskError` (EP:297-302): the terminal error is not already one of the listed failures.
pub fn has_unlisted_error(task: &BackgroundTask) -> bool {
    let Some(message) = task.error_message.as_deref().filter(|message| !message.is_empty()) else { return false };
    if task.status != TaskStatus::Error {
        return false;
    }
    match task.kind {
        TaskKind::SqlFile => !task.sql_file_failures.iter().any(|failure| failure.error == message),
        TaskKind::DataTransfer => !task.transfer_failures.iter().any(|failure| failure.error == message),
        _ => true,
    }
}

/// `dataTransferFailureDetailKey` (EP:304-306).
pub fn transfer_failure_key(task_id: &str, table: &str) -> String {
    format!("data-transfer:{task_id}:{table}")
}

/// `sqlFileFailureDetailKey` (EP:308-310).
pub fn sql_file_failure_key(task_id: &str, file_index: Option<usize>, statement_index: usize) -> String {
    let file = file_index.map_or(-1, |index| index as i64);
    format!("sql-file:{task_id}:{file}:{statement_index}")
}

/// The badge text (EP:342): `9+` above nine.
pub fn badge_text(active: usize) -> String {
    if active > 9 {
        "9+".to_string()
    } else {
        active.to_string()
    }
}

/// `triggerTitle` (EP:55).
pub fn trigger_tooltip(failed: usize, cx: &App) -> SharedString {
    if failed > 0 {
        tn(cx, "exportProgress.failedTooltip", failed as i64, &[])
    } else {
        t(cx, "exportProgress.tooltip")
    }
}

/// `reversedTasks` / `visibleTasks` (EP:40-46): newest first, five rows until "show more".
pub fn visible_ids(tasks: &[BackgroundTask], show_all: bool) -> Vec<String> {
    tasks.iter().rev().take(if show_all { usize::MAX } else { MAX_VISIBLE }).map(|task| task.id.clone()).collect()
}

/// The counts the trigger and the panel footers need, read without copying any task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerState {
    pub has_tasks: bool,
    pub total: usize,
    pub failed: usize,
    pub active: usize,
    pub finished: usize,
}

pub fn trigger_state(model: &TaskTracker) -> TriggerState {
    TriggerState {
        has_tasks: !model.tasks().is_empty(),
        total: model.tasks().len(),
        failed: model.failed_count(),
        active: model.active_count(),
        finished: model.finished_count(),
    }
}

#[cfg(test)]
thread_local! {
    /// How many row snapshots the popover took (Review B I5).
    static ROW_SNAPSHOTS: Cell<usize> = const { Cell::new(0) };
}

/// The one copy the panel takes of a shown row. The failure lists are `Arc`s, so this never
/// deep-copies them.
fn row_snapshot(task: &BackgroundTask) -> BackgroundTask {
    #[cfg(test)]
    ROW_SNAPSHOTS.with(|count| count.set(count.get() + 1));
    task.clone()
}

/// What a failure's Copy button copies: looked up when clicked, so a render never builds the text.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CopySource {
    Transfer { table: String },
    SqlFile { file_index: Option<usize>, statement_index: usize },
}

/// `statusIcon` (EP:222-244).
fn status_icon(task: &BackgroundTask) -> IconName {
    if task.status.is_active() {
        match task.kind {
            TaskKind::DatabaseExport => return IconName::DatabaseBackup,
            TaskKind::SqlFile => return IconName::FileCodeCorner,
            TaskKind::DataTransfer => return IconName::ArrowRightLeft,
            // `Layers3` is the lucide alias of `layers`.
            TaskKind::MultiDbExecution => return IconName::Layers,
            TaskKind::SchemaDiff | TaskKind::DataCompare => return IconName::GitCompareArrows,
            TaskKind::TableExport => {}
        }
    }
    match task.status {
        TaskStatus::Running | TaskStatus::Writing | TaskStatus::Cancelling => IconName::LoaderCircle,
        TaskStatus::Done => IconName::CircleCheck,
        TaskStatus::Error => IconName::CircleX,
        TaskStatus::Cancelled => IconName::CircleAlert,
    }
}

/// `statusColor` (EP:246-261).
fn status_color(status: TaskStatus, theme: &DbxTheme) -> Rgba {
    match status {
        TaskStatus::Running | TaskStatus::Writing | TaskStatus::Cancelling => theme.primary,
        TaskStatus::Done => theme.success,
        TaskStatus::Error => theme.destructive,
        TaskStatus::Cancelled => gpui_kit::rgb(0xeab308),
    }
}

// ---------------------------------------------------------------- the entity

/// The toolbar button (`ExportProgressPopover`) and its panel.
pub struct TasksPopover {
    tracker: Entity<TaskTrackerView>,
    open: bool,
    show_all: bool,
    /// `expandedFailureTaskIds`.
    expanded: HashSet<String>,
    /// `copiedFailureDetailKey`.
    copied: String,
    copied_timer: Option<Task<()>>,
    /// The 1 s elapsed ticker, alive only while the panel is open.
    ticker: Option<Task<()>>,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
    _observe: Subscription,
}

impl TasksPopover {
    pub fn new(tracker: Entity<TaskTrackerView>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&tracker, |_, _, cx| cx.notify());
        Self {
            tracker,
            open: false,
            show_all: false,
            expanded: HashSet::new(),
            copied: String::new(),
            copied_timer: None,
            ticker: None,
            trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            focus: cx.focus_handle(),
            _observe: observe,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The elapsed ticker is running.
    pub fn is_ticking(&self) -> bool {
        self.ticker.is_some()
    }

    pub fn copied_key(&self) -> &str {
        &self.copied
    }

    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded.contains(id)
    }

    /// The ids of the rows shown, newest first.
    pub fn visible_task_ids(&self, cx: &App) -> Vec<String> {
        visible_ids(self.tracker.read(cx).model.tasks(), self.show_all)
    }

    /// `open` toggled by the trigger.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.close(cx);
        } else {
            self.open = true;
            self.ticker = Some(cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }));
            cx.notify();
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            self.ticker = None;
            cx.notify();
        }
    }

    /// What Vue loses when the tracker empties and the popover unmounts (`showAll`,
    /// `expandedFailureTaskIds`, `copiedFailureDetailKey`).
    fn reset_panel_state(&mut self) {
        self.show_all = false;
        self.expanded.clear();
        self.copied.clear();
        self.copied_timer = None;
    }

    pub fn is_showing_all(&self) -> bool {
        self.show_all
    }

    fn toggle_show_all(&mut self, cx: &mut Context<Self>) {
        self.show_all = !self.show_all;
        cx.notify();
    }

    fn toggle_failures(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_string());
        }
        cx.notify();
    }

    /// `copyFailureDetail` (EP:312-327): the clipboard write cannot fail here, so only the success
    /// branch exists. The flash is dropped when a newer copy replaces its timer.
    pub fn copy_failure_detail(&mut self, text: String, key: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = key.clone();
        self.copied_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FLASH).await;
            let _ = this.update(cx, |this, cx| {
                if this.copied == key {
                    this.copied.clear();
                    cx.notify();
                }
            });
        }));
        let message = t(cx, "exportProgress.failureDetailCopied");
        Toast::show(message, COPIED_TOAST, cx);
        cx.notify();
    }

    /// The copy text of one failure of task `id`, built from the tracker only when Copy is clicked.
    fn failure_copy_text(&self, id: &str, source: &CopySource, cx: &App) -> Option<String> {
        let task = self.tracker.read(cx).model.task(id)?;
        match source {
            CopySource::Transfer { table } => task
                .transfer_failures
                .iter()
                .find(|failure| &failure.table == table)
                .map(data_transfer_failure_copy_text),
            CopySource::SqlFile { file_index, statement_index } => task
                .sql_file_failures
                .iter()
                .find(|failure| failure.file_index == *file_index && failure.statement_index == *statement_index)
                .map(|failure| sql_file_failure_copy_text(failure, &translated_error(cx, &failure.error))),
        }
    }

    /// `openTask` (EP:329-332): the panel closes, then the task's `onOpen` runs.
    fn open_task(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close(cx);
        if let Some(handler) = self.tracker.read(cx).open_handler(id) {
            handler(window, &mut **cx);
        }
    }

    fn cancel_task(&mut self, id: &str, cx: &mut Context<Self>) {
        self.tracker.update(cx, |view, cx| view.cancel(id, cx));
    }

    fn remove_task(&mut self, id: &str, cx: &mut Context<Self>) {
        self.expanded.remove(id);
        self.tracker.update(cx, |view, cx| view.remove(id, cx));
    }

    fn clear_finished(&mut self, cx: &mut Context<Self>) {
        self.tracker.update(cx, |view, cx| view.clear_finished(cx));
    }

    /// `revealTaskFile` (EP:272-282): the platform call has no error to report.
    fn reveal_task_file(&mut self, id: &str, cx: &mut Context<Self>) {
        let path =
            self.tracker.read(cx).model.task(id).filter(|task| can_reveal(task)).map(|task| task.file_path.clone());
        if let Some(path) = path {
            cx.reveal_path(std::path::Path::new(&path));
        }
    }
}

/// `h-6 w-6 rounded hover:bg-muted` icon button of a row (EP:449-467).
fn action_button(
    id: String,
    selector: String,
    icon: IconName,
    tooltip: SharedString,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let muted = theme.muted;
    let button = div()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(ds(24.))
        .rounded(theme.radius_sm)
        .hover(move |style| style.bg(muted))
        .child(svg().path(icon.path()).size(ds(14.)).text_color(theme.muted_foreground));
    with_tooltip(button, true, tooltip)
}

fn spinner(id: String, icon: IconName, color: Rgba) -> impl IntoElement {
    svg().path(icon.path()).size(ds(14.)).flex_shrink_0().text_color(color).with_animation(
        SharedString::from(id),
        Animation::new(Duration::from_secs(1)).repeat(),
        |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
    )
}

impl TasksPopover {
    /// The button (EP:337-345).
    fn render_trigger(&self, failed: usize, active: usize, theme: &DbxTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let hover = if failed > 0 {
            with_opacity(theme.destructive, 0.15)
        } else if theme.dark {
            with_opacity(theme.muted, 0.5)
        } else {
            theme.muted
        };
        let (background, color) = if failed > 0 {
            (Some(with_opacity(theme.destructive, 0.1)), theme.destructive)
        } else if active > 0 {
            (Some(theme.accent), theme.primary)
        } else {
            (None, theme.foreground)
        };
        let bounds = self.trigger_bounds.clone();
        let mut button = ghost_with_hover("background-tasks", theme, true, hover, color)
            .relative()
            .w(ds(TOOLBAR_BUTTON))
            .text_color(color)
            .child(svg().path(IconName::FileDown.path()).size(ds(16.)).text_color(color))
            .child(canvas(move |rect, _, _| bounds.set(rect), |_, _, _, _| {}).absolute().top_0().left_0().size_full());
        if let Some(background) = background {
            button = button.bg(background);
        }
        if failed > 0 {
            // `right-0.5 top-0.5 h-2.5 w-2.5 rounded-full bg-destructive ring-2 ring-background`: the ring is a
            // 2 px halo, drawn as the wrapper.
            button = button.child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .size(ds(14.))
                    .rounded_full()
                    .bg(theme.background)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .debug_selector(|| "tasks-popover-failed-dot".into())
                            .size(ds(10.))
                            .rounded_full()
                            .bg(theme.destructive),
                    ),
            );
        } else if active > 0 {
            // `-right-0.5 -top-0.5 h-4 min-w-4 rounded-full bg-primary px-1 text-[10px] font-medium leading-none`.
            button = button.child(
                div()
                    .debug_selector(|| "tasks-popover-badge".into())
                    .absolute()
                    .right(ds(-2.))
                    .top(ds(-2.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(ds(16.))
                    .min_w(ds(16.))
                    .px(ds(4.))
                    .rounded_full()
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .text_size(ds(10.))
                    .line_height(relative(1.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(badge_text(active)),
            );
        }
        let tooltip = trigger_tooltip(failed, cx);
        with_tooltip(button, true, tooltip).on_click(cx.listener(|this, _, window, cx| {
            this.toggle(cx);
            if this.open {
                this.focus.focus(window, cx);
            }
        }))
    }

    /// One failure's copy button (EP:402-411, 425-434). The text is built on click.
    fn copy_button(
        &self,
        task_id: &str,
        key: String,
        source: CopySource,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let copied = self.copied == key;
        let tooltip = if copied {
            t(cx, "exportProgress.failureDetailCopied")
        } else {
            t(cx, "exportProgress.copyFailureDetail")
        };
        let muted = theme.muted;
        let icon = if copied {
            let selector = format!("tasks-popover-copied-{key}");
            div()
                .debug_selector(move || selector.clone())
                .child(svg().path(IconName::Check.path()).size(ds(14.)).text_color(theme.success))
        } else {
            div().child(svg().path(IconName::Copy.path()).size(ds(14.)).text_color(theme.muted_foreground))
        };
        let task_id = task_id.to_string();
        let selector = format!("tasks-popover-copy-{key}");
        let button = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .size(ds(20.))
            .rounded(theme.radius_sm)
            .hover(move |style| style.bg(muted))
            .child(icon);
        with_tooltip(button, true, tooltip).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if let Some(text) = this.failure_copy_text(&task_id, &source, cx) {
                    this.copy_failure_detail(text, key.clone(), cx);
                }
            }),
        )
    }

    /// The failure list of a data-transfer or SQL-file row (EP:397-442).
    fn render_failures(&self, task: &BackgroundTask, theme: &DbxTheme, cx: &mut Context<Self>) -> Stateful<Div> {
        let entry = |last: bool| {
            let mut entry = v_flex().px(ds(10.)).py(ds(8.));
            if !last {
                entry = entry.border_b_1().border_color(with_opacity(theme.destructive, 0.15));
            }
            entry
        };
        let mut entries: Vec<AnyElement> = Vec::new();
        // `font-mono` follows the theme, as the danger confirm's code does.
        let mono = cx.theme().mono_font_family.clone();
        let transfer = task.kind == TaskKind::DataTransfer;
        let (listed, omitted) = if transfer {
            (task.transfer_failures.len(), task.transfer_failures_omitted)
        } else {
            (task.sql_file_failures.len(), task.sql_file_failures_omitted)
        };
        if transfer {
            for (index, failure) in task.transfer_failures.iter().enumerate() {
                let key = transfer_failure_key(&task.id, &failure.table);
                let header = h_flex()
                    .min_w_0()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .font_family(mono.clone())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(failure.table.clone()),
                    )
                    .child(self.copy_button(
                        &task.id,
                        key,
                        CopySource::Transfer { table: failure.table.clone() },
                        theme,
                        cx,
                    ));
                let mut body = entry(index + 1 == listed && omitted == 0)
                    .debug_selector({
                        let selector = format!("tasks-popover-failure-{}-{}", task.id, failure.table);
                        move || selector.clone()
                    })
                    .child(header)
                    .child(div().mt(ds(2.)).text_color(theme.destructive).child(failure.error.clone()));
                if failure.truncated {
                    body = body.child(
                        div()
                            .mt(ds(2.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "exportProgress.failureDetailTruncated")),
                    );
                }
                entries.push(body.into_any_element());
            }
        } else {
            for (index, failure) in task.sql_file_failures.iter().enumerate() {
                let key = sql_file_failure_key(&task.id, failure.file_index, failure.statement_index);
                let translated = translated_error(cx, &failure.error);
                let source =
                    CopySource::SqlFile { file_index: failure.file_index, statement_index: failure.statement_index };
                let header =
                    h_flex()
                        .min_w_0()
                        .items_start()
                        .justify_between()
                        .gap_2()
                        .child(
                            h_flex()
                                .min_w_0()
                                .items_center()
                                .gap(ds(6.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(div().flex_shrink_0().child(format!("#{}", failure.statement_index)))
                                .children(failure.file_name.clone().filter(|name| !name.is_empty()).map(|name| {
                                    div().min_w_0().truncate().text_color(theme.muted_foreground).child(name)
                                })),
                        )
                        .child(self.copy_button(&task.id, key.clone(), source, theme, cx));
                let mut body = entry(index + 1 == listed && omitted == 0)
                    .debug_selector({
                        let selector = format!("tasks-popover-failure-{key}");
                        move || selector.clone()
                    })
                    .child(header);
                if !failure.statement_summary.is_empty() {
                    body = body.child(
                        div()
                            .mt(ds(2.))
                            .font_family(mono.clone())
                            .text_color(theme.foreground)
                            .child(failure.statement_summary.clone()),
                    );
                }
                body = body.child(div().mt(ds(2.)).text_color(theme.destructive).child(translated));
                if failure.truncated {
                    body = body.child(
                        div()
                            .mt(ds(2.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "exportProgress.failureDetailTruncated")),
                    );
                }
                entries.push(body.into_any_element());
            }
        }
        if omitted > 0 {
            let selector = format!("tasks-popover-failure-omitted-{}", task.id);
            entries.push(
                div()
                    .debug_selector(move || selector.clone())
                    .px(ds(10.))
                    .py(ds(8.))
                    .text_color(theme.muted_foreground)
                    .child(t_args(cx, "exportProgress.failureDetailsOmitted", &[("count", &omitted.to_string())]))
                    .into_any_element(),
            );
        }
        let id = SharedString::from(format!("tasks-popover-failure-list-{}", task.id));
        // `mt-1.5 max-h-44 overflow-y-auto rounded border border-destructive/20 bg-destructive/5`.
        v_flex()
            .id(id)
            .mt(ds(6.))
            .max_h(ds(DETAILS_MAX_HEIGHT))
            .overflow_y_scroll()
            .rounded(theme.radius_sm)
            .border_1()
            .border_color(with_opacity(theme.destructive, 0.2))
            .bg(with_opacity(theme.destructive, 0.05))
            .children(entries)
    }

    /// One task row (EP:353-469).
    fn render_row(
        &self,
        task: &BackgroundTask,
        now_ms: u64,
        has_open: bool,
        last: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = task.id.clone();
        let active = task.status.is_active();
        let color = status_color(task.status, theme);
        let icon = status_icon(task);
        let spin = (task.kind == TaskKind::TableExport || task.status == TaskStatus::Cancelling) && active;
        let title_icon = if spin {
            spinner(format!("tasks-popover-icon-{id}"), icon, color).into_any_element()
        } else {
            svg().path(icon.path()).size(ds(14.)).flex_shrink_0().text_color(color).into_any_element()
        };

        // The bar (EP:361-379).
        let bar = |fill: Div| div().w_full().h(ds(6.)).rounded_full().overflow_hidden().bg(theme.muted).child(fill);
        let bar = if active {
            Some(if has_determinate_bar(task) {
                bar(div()
                    .debug_selector({
                        let selector = format!("tasks-popover-bar-{id}");
                        move || selector.clone()
                    })
                    .h_full()
                    .rounded_full()
                    .bg(theme.primary)
                    .w(relative(progress_value(task) as f32 / 100.)))
            } else {
                // The sliding indeterminate bar: a static 42 % segment stands in for the animation.
                bar(div().h_full().w(relative(0.42)).rounded_full().bg(theme.primary))
            })
        } else if task.status == TaskStatus::Done {
            Some(bar(div().h_full().w_full().rounded_full().bg(theme.success)))
        } else {
            None
        };

        let object_text = database_object_text(task, cx);
        let status = status_text(task, cx);
        let mut info = h_flex().flex_wrap().items_start().text_color(theme.muted_foreground).child(
            div()
                .debug_selector({
                    let selector = format!("tasks-popover-rows-{id}");
                    move || selector.clone()
                })
                .child(rows_text(task, now_ms, cx)),
        );
        if task.kind != TaskKind::DataTransfer && task.started_at.is_some() {
            info = info.child(div().ml(ds(4.)).child(elapsed_text(task, now_ms, cx)));
        }
        if !status.is_empty() {
            info = info.child(div().ml(ds(4.)).font_weight(FontWeight::MEDIUM).text_color(theme.primary).child(status));
        }
        let mut details = v_flex().min_w_0().child(info);
        if has_unlisted_error(task) {
            let message = translated_error(cx, task.error_message.as_deref().unwrap_or_default());
            details = details.child(div().mt(ds(4.)).text_color(theme.destructive).child(message));
        }
        let failure_count = failure_detail_count(task);
        if matches!(task.kind, TaskKind::DataTransfer | TaskKind::SqlFile) && failure_count > 0 {
            let expanded = self.is_expanded(&id);
            let toggle_id = id.clone();
            let label = if expanded {
                t(cx, "exportProgress.hideFailureDetails")
            } else {
                t_args(cx, "exportProgress.showFailureDetails", &[("count", &failure_count.to_string())])
            };
            let foreground = theme.foreground;
            let primary = theme.primary;
            let mut chevron =
                svg().path(IconName::ChevronRight.path()).size(ds(14.)).flex_shrink_0().text_color(theme.foreground);
            if expanded {
                chevron = chevron.with_transformation(Transformation::rotate(percentage(0.25)));
            }
            details = details.child(
                h_flex()
                    .id(SharedString::from(format!("tasks-popover-failures-{id}")))
                    .debug_selector({
                        let selector = format!("tasks-popover-failures-{id}");
                        move || selector.clone()
                    })
                    .mt(ds(6.))
                    .items_center()
                    .gap_1()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(foreground)
                    .hover(move |style| style.text_color(primary))
                    .child(chevron)
                    .child(
                        div()
                            .debug_selector({
                                // The count in the selector lets tests see the label's number.
                                let selector = format!("tasks-popover-failures-{id}-count-{failure_count}");
                                move || selector.clone()
                            })
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_failures(&toggle_id, cx))),
            );
            if expanded {
                details = details.child(self.render_failures(task, theme, cx));
            }
        }

        let mut actions = h_flex().flex_shrink_0().pt(ds(16.));
        if has_open {
            let open_id = id.clone();
            actions = actions.child(
                action_button(
                    format!("tasks-popover-open-{id}"),
                    format!("tasks-popover-open-{id}"),
                    IconName::ChevronRight,
                    t(cx, "exportProgress.openTask"),
                    theme,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_task(&open_id, window, cx);
                })),
            );
        }
        if can_reveal(task) {
            let reveal_id = id.clone();
            actions = actions.child(
                action_button(
                    format!("tasks-popover-reveal-{id}"),
                    format!("tasks-popover-reveal-{id}"),
                    IconName::FolderOpen,
                    t(cx, "exportProgress.openFolder"),
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.reveal_task_file(&reveal_id, cx))),
            );
        }
        if active && task.can_cancel {
            let cancel_id = id.clone();
            let selector = format!("tasks-popover-cancel-{id}");
            let button = div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(ds(24.))
                .rounded(theme.radius_sm);
            actions = actions.child(if task.status == TaskStatus::Cancelling {
                // `disabled` with the spinning `Loader2` (EP:455-463): no click handler.
                with_tooltip(
                    button.child(spinner(format!("tasks-popover-spinner-{id}"), IconName::LoaderCircle, theme.primary)),
                    true,
                    t(cx, "databaseBackup.cancelling"),
                )
            } else {
                let muted = theme.muted;
                with_tooltip(
                    button
                        .hover(move |style| style.bg(muted))
                        .child(svg().path(IconName::X.path()).size(ds(14.)).text_color(theme.muted_foreground))
                        .on_click(cx.listener(move |this, _, _, cx| this.cancel_task(&cancel_id, cx))),
                    true,
                    t(cx, "exportProgress.cancel"),
                )
            });
        } else if !active {
            let remove_id = id.clone();
            actions = actions.child(
                action_button(
                    format!("tasks-popover-remove-{id}"),
                    format!("tasks-popover-remove-{id}"),
                    IconName::X,
                    t(cx, "exportProgress.delete"),
                    theme,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.remove_task(&remove_id, cx))),
            );
        }

        let mut row = h_flex()
            .debug_selector({
                let selector = format!("tasks-popover-row-{id}");
                move || selector.clone()
            })
            .w_full()
            .items_start()
            .gap_3()
            .px_4()
            .py_3()
            .text_size(ds(12.))
            .line_height(ds(16.));
        if !last {
            row = row.border_b_1().border_color(theme.border);
        }
        row.child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(ds(6.))
                .child(
                    h_flex().items_center().gap(ds(6.)).child(title_icon).child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.popover_foreground)
                            .child(task_title(task, cx)),
                    ),
                )
                .children(bar)
                .children(
                    (!object_text.is_empty())
                        .then(|| div().min_w_0().truncate().text_color(theme.muted_foreground).child(object_text)),
                )
                .child(details),
        )
        .child(actions)
    }
}

impl Render for TasksPopover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // What the trigger needs, read in place: nothing is copied while the panel is closed.
        let trigger = trigger_state(&self.tracker.read(cx).model);
        // `v-if="tasks.length > 0"` (EP:336): unmounted in Vue, so the panel state resets, and the
        // empty root is out of the toolbar row's flow (no flex slot, no gap).
        if !trigger.has_tasks {
            self.close(cx);
            self.reset_panel_state();
            return div().absolute().into_any_element();
        }
        let TriggerState { failed, active, finished, total, .. } = trigger;
        let theme = DbxTheme::get(cx);
        let trigger = self.render_trigger(failed, active, &theme, cx);
        let mut root = div().relative().flex_shrink_0().child(trigger);
        if !self.open {
            return root.into_any_element();
        }

        // Only the rows shown are snapshotted; their failure lists are shared (`Arc`), not copied.
        let (visible, now_ms) = {
            let view = self.tracker.read(cx);
            let visible: Vec<(BackgroundTask, bool)> = visible_ids(view.model.tasks(), self.show_all)
                .into_iter()
                .filter_map(|id| Some((row_snapshot(view.model.task(&id)?), view.has_on_open(&id))))
                .collect();
            (visible, view.model.now_ms())
        };
        let rows: Vec<Div> = visible
            .iter()
            .enumerate()
            .map(|(index, (task, has_open))| {
                self.render_row(task, now_ms, *has_open, index + 1 == visible.len(), &theme, cx)
            })
            .collect();

        let muted_hover = theme.foreground;
        let footer_button = |id: &'static str, label: SharedString| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .w_full()
                .text_center()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(theme.muted_foreground)
                .hover(move |style| style.text_color(muted_hover))
                .child(label)
        };
        let footer = |button: Stateful<Div>| {
            div()
                .w_full()
                .border_t_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.3))
                .px_3()
                .py(ds(6.))
                .child(button)
        };

        let viewport = window.viewport_size();
        let width = (viewport.width * 0.92).min(ds_px(PANEL_WIDTH, window));
        let anchor = self.trigger_bounds.get();
        // `align="start"`, `side-offset` 8: left edge on the trigger's, 8 px below it, kept inside
        // the window as Radix's collision handling does.
        let left = anchor.origin.x.min(viewport.width - width).max(Pixels::ZERO);
        let top = anchor.origin.y + anchor.size.height + ds_px(8., window);

        let mut panel = v_flex()
            .id("tasks-popover-panel")
            .debug_selector(|| "tasks-popover-panel".into())
            .track_focus(&self.focus)
            .absolute()
            .left(left)
            .top(top)
            .w(width)
            .overflow_hidden()
            .rounded(theme.radius_md)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .border_1()
            .border_color(with_opacity(theme.foreground, 0.1))
            .shadow_md()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                    cx.stop_propagation();
                }
            }))
            // `border-b bg-muted/40 px-4 py-3` and `text-sm font-semibold`.
            .child(
                div()
                    .w_full()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.4))
                    .px_4()
                    .py_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(t(cx, "exportProgress.popoverTitle"))),
            )
            .child(v_flex().id("tasks-popover-list").max_h(ds(LIST_MAX_HEIGHT)).overflow_y_scroll().children(rows));
        if total > MAX_VISIBLE {
            let label = if self.show_all {
                t(cx, "exportProgress.showLess")
            } else {
                t_args(cx, "exportProgress.showMore", &[("count", &(total - MAX_VISIBLE).to_string())])
            };
            panel = panel.child(footer(
                footer_button("tasks-popover-show-more", label)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_show_all(cx))),
            ));
        }
        if finished > 0 {
            panel = panel.child(footer(
                footer_button("tasks-popover-clear-finished", t(cx, "exportProgress.clearFinished"))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_finished(cx))),
            ));
        }

        // The window-sized backdrop closes the panel on any outside press (Radix's outside click).
        root = root.child(
            deferred(
                anchored().position(point(Pixels::ZERO, Pixels::ZERO)).child(
                    div()
                        .id("tasks-popover-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close(cx)))
                        .child(panel),
                ),
            )
            .with_priority(2),
        );
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use dbx_app::export::{ExportStatus, TableExportProgress};
    use dbx_core::database_export::ExportProgress;
    use dbx_core::sql::{SqlFileProgress, SqlFileStatus};
    use dbx_core::transfer::{TransferProgress, TransferStatus};
    use gpui_kit::{div, size, Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::i18n::{I18n, Locale};
    use crate::query::guards::Clock;
    use crate::tasks::{self, model::SqlFileFailureContext};
    use crate::workspace::metrics::ds_px_cx;

    #[derive(Default)]
    struct ManualClock(AtomicU64);

    impl ManualClock {
        fn set(&self, ms: u64) {
            self.0.store(ms, Ordering::SeqCst);
        }
    }

    impl Clock for ManualClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct Harness {
        popover: Entity<TasksPopover>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // The toolbar's right wrapper: the popover sits in a row at the right of the window.
            div().size_full().child(h_flex().size_full().justify_end().items_start().child(self.popover.clone()))
        }
    }

    struct Rig {
        cx: VisualTestContext,
        tracker: Entity<TaskTrackerView>,
        popover: Entity<TasksPopover>,
        clock: Arc<ManualClock>,
    }

    fn rig(cx: &mut TestAppContext) -> Rig {
        let clock = Arc::new(ManualClock::default());
        let installed = clock.clone();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(I18n::new(Locale::En));
            tasks::install_with_clock(cx, installed);
        });
        let tracker = cx.update(|cx| tasks::tracker(cx).expect("installed"));
        let popover = cx.update(|cx| cx.new(|cx| TasksPopover::new(tracker.clone(), cx)));
        let shown = popover.clone();
        let window = cx.add_window(move |window, cx| {
            let harness = cx.new(|_| Harness { popover: shown });
            gpui_kit::component::Root::new(harness, window, cx)
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(gpui_kit::px(1280.), gpui_kit::px(800.)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        Rig { cx, tracker, popover, clock }
    }

    impl Rig {
        fn model(&mut self, f: impl FnOnce(&mut super::super::model::TaskTracker)) {
            self.tracker.update(&mut self.cx, |view, cx| view.update_model(cx, f));
            self.cx.run_until_parked();
        }

        fn open(&mut self) {
            self.cx.update(|_, cx| self.popover.update(cx, |popover, cx| popover.toggle(cx)));
            self.cx.run_until_parked();
        }

        fn click(&mut self, selector: &'static str) {
            let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
            self.cx.simulate_click(bounds.center(), Modifiers::none());
            self.cx.run_until_parked();
        }

        fn click_dynamic(&mut self, selector: &str) {
            // `debug_bounds` wants a `'static` selector: leaking a short test string is fine.
            let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
            self.click(selector);
        }

        fn has(&mut self, selector: &str) -> bool {
            let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
            self.cx.debug_bounds(selector).is_some()
        }

        fn ids(&mut self) -> Vec<String> {
            self.cx.update(|_, cx| self.popover.read(cx).visible_task_ids(cx))
        }
    }

    fn table_progress(id: &str, status: ExportStatus) -> TableExportProgress {
        TableExportProgress {
            export_id: id.to_string(),
            table_name: String::new(),
            rows_exported: 0,
            total_rows: None,
            status,
            error_message: None,
        }
    }

    fn db_progress(id: &str, object: &str, index: usize, total: usize, preparing: bool) -> ExportProgress {
        ExportProgress {
            export_id: id.to_string(),
            current_object: object.to_string(),
            object_index: index,
            total_objects: total,
            rows_exported: 0,
            total_rows: None,
            status: ExportStatus::Running,
            error: None,
            preparing,
            error_count: 0,
            error_summary: None,
        }
    }

    fn transfer_failure(id: &str, table: &str, error: &str) -> TransferProgress {
        TransferProgress {
            transfer_id: id.to_string(),
            table: table.to_string(),
            table_index: 0,
            total_tables: 1,
            rows_transferred: 0,
            total_rows: None,
            status: TransferStatus::Error,
            error: Some(error.to_string()),
            terminal: false,
        }
    }

    fn sql_failure(id: &str, index: usize, summary: &str, error: &str) -> SqlFileProgress {
        SqlFileProgress {
            execution_id: id.to_string(),
            status: SqlFileStatus::StatementFailed,
            statement_index: index,
            success_count: index - 1,
            failure_count: 1,
            affected_rows: 0,
            elapsed_ms: 10,
            statement_summary: summary.to_string(),
            error: Some(error.to_string()),
            file_index: None,
            file_name: None,
        }
    }

    // ---- EPS ports: the pure texts ----

    #[gpui_kit::test]
    fn distinguishes_manual_exports_from_scheduled_backups_and_uses_a_compact_failure_dot(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_database_export("manual-export", "app", "/tmp/app.sql", DatabaseExportSource::Manual);
            model.add_database_export("scheduled-backup", "Nightly", "/tmp/backups", DatabaseExportSource::Scheduled);
            let mut failed = db_progress("manual-export", "", 0, 0, false);
            failed.status = ExportStatus::Error;
            failed.error = Some("export failed".into());
            model.update_database_export("manual-export", &failed, None);
        });
        let titles: Vec<String> = rig.cx.update(|_, cx| {
            rig.tracker.read(cx).model.tasks().iter().map(|task| task_title(task, cx).to_string()).collect()
        });
        assert_eq!(titles, ["Database export: app", "Database backup: Nightly"]);
        // The compact dot: 10 px at the top-right, no badge.
        let dot = rig.cx.debug_bounds("tasks-popover-failed-dot").expect("failure dot");
        let (ten, two) = rig.cx.update(|_, cx| (ds_px_cx(10., cx), ds_px_cx(2., cx)));
        assert_eq!((dot.size.width, dot.size.height), (ten, ten));
        let button = rig.cx.debug_bounds("toolbar-background-tasks").expect("trigger");
        assert_eq!(button.right() - dot.right(), two);
        assert_eq!(dot.top() - button.top(), two);
        assert!(!rig.has("tasks-popover-badge"));
    }

    #[gpui_kit::test]
    fn shows_the_current_database_export_object_without_replacing_the_task_title(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_database_export(
                "database-export",
                "demo_2000_tables",
                "/tmp/demo.sql",
                DatabaseExportSource::Manual,
            );
            model.update_database_export(
                "database-export",
                &db_progress("database-export", "t_0123_with_a_long_descriptive_name", 123, 2000, false),
                None,
            );
        });
        rig.cx.update(|_, cx| {
            let view = rig.tracker.read(cx);
            let task = view.model.task("database-export").unwrap();
            assert_eq!(task_title(task, cx), "Database export: demo_2000_tables");
            assert_eq!(database_object_text(task, cx), "Current: t_0123_with_a_long_descriptive_name (123/2,000)");
        });
    }

    #[gpui_kit::test]
    fn shows_the_current_object_while_database_export_metadata_is_being_prepared(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_database_export("preparing-export", "demo", "/tmp/demo.sql", DatabaseExportSource::Manual);
            model.update_database_export(
                "preparing-export",
                &db_progress("preparing-export", "t_0001", 0, 0, true),
                None,
            );
        });
        rig.cx.update(|_, cx| {
            let view = rig.tracker.read(cx);
            assert_eq!(database_object_text(view.model.task("preparing-export").unwrap(), cx), "Preparing: t_0001");
        });
    }

    #[gpui_kit::test]
    fn keeps_a_cancelling_backup_visible_as_cancelling_until_its_terminal_event_arrives(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_database_export("cancelling-backup", "Nightly", "/tmp/backups", DatabaseExportSource::Scheduled);
            model.mark_database_export_cancelling("cancelling-backup");
            model.update_database_export(
                "cancelling-backup",
                &db_progress("cancelling-backup", "app.users", 8, 27, false),
                None,
            );
        });
        rig.cx.update(|_, cx| {
            let view = rig.tracker.read(cx);
            let task = view.model.task("cancelling-backup").unwrap();
            assert_eq!(task.status, TaskStatus::Cancelling);
            assert_eq!(status_text(task, cx), "Cancelling…");
        });
    }

    #[gpui_kit::test]
    fn cancel_button_disabled_while_cancelling(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        let (calls, handler) = counter();
        rig.tracker.update(&mut rig.cx, |view, cx| {
            view.update_model(cx, |model| {
                model.add_database_export("backup", "Nightly", "/tmp/backups", DatabaseExportSource::Scheduled);
                model.add_table_export("users", "csv", "/tmp/users.csv", Some("running".into()));
                model.mark_database_export_cancelling("backup");
            });
            view.set_cancel_handler("backup", Some(handler.clone()), cx);
            view.set_cancel_handler("running", Some(handler), cx);
        });
        rig.open();
        // The cancelling row shows its spinner and ignores clicks; the running row cancels.
        rig.click("tasks-popover-cancel-backup");
        assert_eq!(calls.get(), 0);
        rig.click("tasks-popover-cancel-running");
        assert_eq!(calls.get(), 1);
    }

    #[gpui_kit::test]
    fn shows_frozen_transfer_elapsed_time_and_live_duration_for_table_tasks(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        // `addTask` at 0, the transfer from 1 s to 66 s, the panel read at 120 s (ETS spec).
        rig.model(|model| {
            model.add_table_export("audit_log", "csv", "/tmp/audit_log.csv", Some("table".into()));
        });
        rig.clock.set(1_000);
        rig.model(|model| model.add_data_transfer("transfer", "users", 1));
        rig.clock.set(66_000);
        rig.model(|model| {
            let mut done = transfer_failure("transfer", "users", "");
            done.status = TransferStatus::Done;
            done.error = None;
            done.table_index = 1;
            done.rows_transferred = 10;
            done.total_rows = Some(10);
            done.terminal = true;
            model.update_data_transfer("transfer", &done, None);
        });
        rig.clock.set(120_000);
        rig.cx.update(|_, cx| {
            let view = rig.tracker.read(cx);
            let now = view.model.now_ms();
            let transfer = view.model.task("transfer").unwrap();
            let table = view.model.task("table").unwrap();
            assert!(rows_text(transfer, now, cx).contains("Elapsed: 1m 5s"));
            // The transfer shows its duration in the rows text only; the table row has its own span.
            assert_eq!(elapsed_text(table, now, cx), "Elapsed: 2m 0s");
            let all = format!(
                "{} {} {}",
                rows_text(transfer, now, cx),
                rows_text(table, now, cx),
                elapsed_text(table, now, cx)
            );
            assert_eq!(all.matches("Elapsed:").count(), 2);
        });
    }

    // ---- the failure details ----

    fn failed_transfer(model: &mut super::super::model::TaskTracker, id: &str, error: &str) {
        model.add_data_transfer(id, "source to target", 1);
        model.update_data_transfer(id, &transfer_failure(id, "users", error), None);
    }

    #[gpui_kit::test]
    fn expands_complete_per_table_transfer_failure_details(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_data_transfer("failed-transfer", "source to target", 2);
            model.update_data_transfer(
                "failed-transfer",
                &TransferProgress {
                    total_tables: 2,
                    ..transfer_failure("failed-transfer", "users", "permission denied for relation users")
                },
                None,
            );
            let mut terminal = transfer_failure("failed-transfer", "", "1 table(s) failed: users");
            terminal.table_index = 2;
            terminal.total_tables = 2;
            terminal.terminal = true;
            model.update_data_transfer("failed-transfer", &terminal, None);
        });
        rig.open();
        assert!(rig.has("tasks-popover-failures-failed-transfer"), "the expander shows (1 listed failure)");
        assert!(!rig.has("tasks-popover-failure-failed-transfer-users"), "collapsed");
        rig.click("tasks-popover-failures-failed-transfer");
        assert!(rig.has("tasks-popover-failure-failed-transfer-users"));
        rig.click("tasks-popover-copy-data-transfer:failed-transfer:users");
        let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some("users\npermission denied for relation users"));
        assert_eq!(
            rig.cx.update(|_, cx| rig.popover.read(cx).copied_key().to_string()),
            "data-transfer:failed-transfer:users"
        );
    }

    #[gpui_kit::test]
    fn copied_feedback_resets_after_two_seconds(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| failed_transfer(model, "t", "boom"));
        rig.cx.update(|_, cx| {
            rig.popover.update(cx, |popover, cx| popover.copy_failure_detail("text".into(), "key".into(), cx))
        });
        assert_eq!(rig.cx.update(|_, cx| rig.popover.read(cx).copied_key().to_string()), "key");
        rig.cx.executor().advance_clock(Duration::from_millis(1_900));
        rig.cx.run_until_parked();
        assert_eq!(rig.cx.update(|_, cx| rig.popover.read(cx).copied_key().to_string()), "key");
        rig.cx.executor().advance_clock(Duration::from_millis(200));
        rig.cx.run_until_parked();
        assert_eq!(rig.cx.update(|_, cx| rig.popover.read(cx).copied_key().to_string()), "");
    }

    #[gpui_kit::test]
    fn moves_copied_feedback_between_same_named_failures_from_different_tasks(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            failed_transfer(model, "first-transfer", "first error");
            failed_transfer(model, "second-transfer", "second error");
        });
        rig.open();
        // Newest first: the second task's row is on top. Both lists are expanded.
        rig.click("tasks-popover-failures-second-transfer");
        rig.click("tasks-popover-failures-first-transfer");
        let key = |rig: &mut Rig| rig.cx.update(|_, cx| rig.popover.read(cx).copied_key().to_string());
        let (first, second) = ("data-transfer:first-transfer:users", "data-transfer:second-transfer:users");
        rig.click_dynamic(&format!("tasks-popover-copy-{second}"));
        assert_eq!(key(&mut rig), second);
        assert!(rig.has(&format!("tasks-popover-copied-{second}")), "the second task's button shows the check");
        assert!(!rig.has(&format!("tasks-popover-copied-{first}")));
        // The same table name in the other task moves the flash instead of adding a second one.
        rig.click_dynamic(&format!("tasks-popover-copy-{first}"));
        assert_eq!(key(&mut rig), first);
        let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some("users\nfirst error"));
        assert!(rig.has(&format!("tasks-popover-copied-{first}")));
        assert!(!rig.has(&format!("tasks-popover-copied-{second}")), "the second task's button is back to Copy");
    }

    #[gpui_kit::test]
    fn shows_the_total_failure_count_and_omitted_detail_notice_when_the_bounded_list_is_full(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_data_transfer("bounded-failures", "source to target", 101);
            for index in 0..101 {
                let progress = TransferProgress {
                    total_tables: 101,
                    table_index: index,
                    ..transfer_failure("bounded-failures", &format!("table_{index}"), &format!("failure {index}"))
                };
                model.update_data_transfer("bounded-failures", &progress, None);
            }
        });
        rig.cx.update(|_, cx| {
            let view = rig.tracker.read(cx);
            let task = view.model.task("bounded-failures").unwrap();
            assert_eq!(failure_detail_count(task), 101);
            assert_eq!(task.transfer_failures.len(), 100);
            assert!(task.transfer_failures.iter().all(|failure| failure.error != "failure 100"));
            assert_eq!(
                t_args(
                    cx,
                    "exportProgress.failureDetailsOmitted",
                    &[("count", &task.transfer_failures_omitted.to_string())]
                ),
                "1 additional failure detail(s) not shown"
            );
        });
        // In the panel: the expander counts all 101, and the expanded list ends with the notice.
        rig.open();
        assert!(rig.has("tasks-popover-failures-bounded-failures-count-101"));
        assert!(!rig.has("tasks-popover-failure-omitted-bounded-failures"), "collapsed");
        rig.click("tasks-popover-failures-bounded-failures");
        assert!(rig.has("tasks-popover-failure-omitted-bounded-failures"));
        assert!(rig.has("tasks-popover-failure-bounded-failures-table_99"));
        assert!(!rig.has("tasks-popover-failure-bounded-failures-table_100"), "the omitted one is not listed");
    }

    /// Review B I5: a closed panel copies no task on a tracker notify, and the open one shares the
    /// failure lists instead of copying them.
    #[gpui_kit::test]
    fn closed_popover_render_does_not_clone_failure_details(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_sql_file("script", "big.sql", "/tmp/big.sql");
            for index in 1..=500 {
                model.update_sql_file("script", &sql_failure("script", index, "UPDATE t SET a = 1", "boom"), None);
            }
        });
        assert_eq!(
            rig.cx.update(|_, cx| rig.tracker.read(cx).model.task("script").unwrap().sql_file_failures.len()),
            500
        );
        ROW_SNAPSHOTS.with(|count| count.set(0));
        // Per-statement progress while closed: the trigger re-renders, no row is copied.
        for index in 501..=510 {
            rig.model(|model| {
                let running = SqlFileProgress {
                    status: SqlFileStatus::Running,
                    error: None,
                    ..sql_failure("script", index, "", "")
                };
                model.update_sql_file("script", &running, None);
            });
        }
        assert!(rig.has("toolbar-background-tasks"));
        assert_eq!(ROW_SNAPSHOTS.with(Cell::get), 0, "closed: nothing beyond the counts is read");

        rig.open();
        assert!(ROW_SNAPSHOTS.with(Cell::get) > 0, "open: the visible rows are snapshotted");
        rig.cx.update(|_, cx| {
            let task = rig.tracker.read(cx).model.task("script").unwrap();
            let snapshot = row_snapshot(task);
            assert!(Arc::ptr_eq(&snapshot.sql_file_failures, &task.sql_file_failures), "shared, not deep-copied");
            assert!(Arc::ptr_eq(&snapshot.transfer_failures, &task.transfer_failures));
        });
    }

    /// Review B M10: Vue unmounts the popover when the tracker empties, so `showAll`, the expanded
    /// rows and the copied key start fresh for the next batch.
    #[gpui_kit::test]
    fn emptying_the_tracker_resets_show_all(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        let add = |model: &mut super::super::model::TaskTracker| {
            for index in 1..=7 {
                model.add_table_export("users", "csv", "/tmp/users.csv", Some(format!("t{index}")));
            }
        };
        rig.model(add);
        rig.open();
        rig.click("tasks-popover-show-more");
        assert!(rig.cx.update(|_, cx| rig.popover.read(cx).is_showing_all()));
        rig.cx.update(|_, cx| {
            rig.popover.update(cx, |popover, cx| popover.copy_failure_detail("x".into(), "key".into(), cx))
        });

        rig.model(|model| {
            for index in 1..=7 {
                model.remove(&format!("t{index}"));
            }
        });
        rig.cx.update(|_, cx| {
            let popover = rig.popover.read(cx);
            assert!(!popover.is_open() && !popover.is_showing_all());
            assert_eq!(popover.copied_key(), "");
        });

        rig.model(add);
        rig.open();
        assert_eq!(rig.ids().len(), 5, "the next batch opens with five rows");
        assert!(rig.has("tasks-popover-show-more"));
    }

    #[gpui_kit::test]
    fn keeps_sql_file_statement_failures_inspectable_after_a_successful_continue_on_error_run(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_sql_file("sql-failure-details", "migration.sql", "/tmp/migration.sql");
            model.update_sql_file(
                "sql-failure-details",
                &sql_failure(
                    "sql-failure-details",
                    7,
                    "ALTER TABLE users ADD missing_type",
                    "type missing_type does not exist",
                ),
                None,
            );
            let done = SqlFileProgress {
                status: SqlFileStatus::Done,
                statement_index: 8,
                success_count: 7,
                failure_count: 1,
                error: None,
                statement_summary: "INSERT INTO users VALUES (1)".into(),
                ..sql_failure("sql-failure-details", 8, "", "")
            };
            model.update_sql_file("sql-failure-details", &done, None);
        });
        rig.cx.update(|_, cx| {
            let view = rig.tracker.read(cx);
            let task = view.model.task("sql-failure-details").unwrap();
            assert_eq!(rows_text(task, 0, cx), "7 succeeded, 1 failed");
            assert_eq!(failure_detail_count(task), 1);
        });
        rig.open();
        rig.click("tasks-popover-failures-sql-failure-details");
        assert!(rig.has("tasks-popover-failure-sql-file:sql-failure-details:-1:7"));
        rig.click("tasks-popover-copy-sql-file:sql-failure-details:-1:7");
        let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some("#7\nALTER TABLE users ADD missing_type\ntype missing_type does not exist"));
        // The failures are all listed, so a finished run has no extra error line.
        rig.cx.update(|_, cx| {
            assert!(!has_unlisted_error(rig.tracker.read(cx).model.task("sql-failure-details").unwrap()));
        });
    }

    #[gpui_kit::test]
    fn the_sql_file_copy_text_names_the_file_when_the_failure_has_one(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_sql_file("sql-file-name-copy", "batch.sql", "/tmp/batch.sql");
            let progress = SqlFileProgress {
                statement_summary: String::new(),
                ..sql_failure("sql-file-name-copy", 2, "", "syntax error")
            };
            let context = SqlFileFailureContext { file_index: Some(0), file_name: Some("batch.sql".into()) };
            model.update_sql_file("sql-file-name-copy", &progress, Some(&context));
        });
        rig.open();
        rig.click("tasks-popover-failures-sql-file-name-copy");
        rig.click("tasks-popover-copy-sql-file:sql-file-name-copy:0:2");
        let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some("#2 batch.sql\nsyntax error"));
    }

    // ---- the file name and reveal rules ----

    #[gpui_kit::test]
    fn shows_the_saved_file_name_instead_of_the_synthetic_query_result_label(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_table_export("Query Result", "sql", "C:\\exports\\自定义.sql", Some("a".into()));
            model.add_table_export("Query Result", "xlsx", "/home/dbx/downloads/report-final.xlsx", Some("b".into()));
        });
        let titles: Vec<String> = rig.cx.update(|_, cx| {
            rig.tracker.read(cx).model.tasks().iter().map(|task| task_title(task, cx).to_string()).collect()
        });
        assert_eq!(titles, ["自定义.sql", "report-final.xlsx"]);
    }

    #[gpui_kit::test]
    fn falls_back_to_the_table_label_when_the_task_has_no_file_path(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_table_export("users", "csv", "", Some("a".into()));
        });
        let title = rig.cx.update(|_, cx| task_title(rig.tracker.read(cx).model.task("a").unwrap(), cx));
        assert_eq!(title, "users.csv");
    }

    #[gpui_kit::test]
    fn hides_the_reveal_button_for_active_tasks_and_tasks_without_a_file_path(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_table_export("running_export", "csv", "C:\\exports\\running.csv", Some("running".into()));
            model.add_table_export("finished_export", "csv", "", Some("done".into()));
            model.update_table_export("done", &table_progress("done", ExportStatus::Done));
        });
        rig.open();
        assert!(!rig.has("tasks-popover-reveal-running"));
        assert!(!rig.has("tasks-popover-reveal-done"));
        // A finished export with a file does show it.
        rig.model(|model| {
            model.add_table_export("saved", "csv", "/tmp/saved.csv", Some("saved".into()));
            model.update_table_export("saved", &table_progress("saved", ExportStatus::Done));
        });
        assert!(rig.has("tasks-popover-reveal-saved"));
    }

    #[gpui_kit::test]
    fn hides_the_reveal_button_for_sql_file_tasks(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_sql_file("sql-batch", "a.sql (+1)", "C:\\scripts\\a.sql; C:\\scripts\\b.sql");
            let done =
                SqlFileProgress { status: SqlFileStatus::Done, error: None, ..sql_failure("sql-batch", 2, "", "") };
            model.update_sql_file("sql-batch", &done, None);
        });
        rig.open();
        assert!(!rig.has("tasks-popover-reveal-sql-batch"));
        rig.cx.update(|_, cx| assert!(!can_reveal(rig.tracker.read(cx).model.task("sql-batch").unwrap())));
    }

    // ---- the toolbar button and the list ----

    #[gpui_kit::test]
    fn background_tasks_button_hidden_without_tasks(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        assert!(!rig.has("toolbar-background-tasks"));
        rig.model(|model| {
            model.add_table_export("users", "csv", "/tmp/users.csv", Some("a".into()));
        });
        assert!(rig.has("toolbar-background-tasks"));
        rig.model(|model| {
            model.remove("a");
        });
        assert!(!rig.has("toolbar-background-tasks"));
    }

    #[gpui_kit::test]
    fn badge_counts_active_tasks_capped_at_nine_plus(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            for index in 0..11 {
                model.add_table_export("users", "csv", "/tmp/users.csv", Some(format!("t{index}")));
            }
        });
        assert!(rig.has("tasks-popover-badge"));
        assert!(!rig.has("tasks-popover-failed-dot"));
        assert_eq!(rig.cx.update(|_, cx| rig.tracker.read(cx).model.active_count()), 11);
        assert_eq!(
            (badge_text(3), badge_text(9), badge_text(10), badge_text(11)),
            ("3".into(), "9".into(), "9+".into(), "9+".into())
        );
    }

    #[gpui_kit::test]
    fn failed_tasks_show_dot_and_failed_tooltip(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_table_export("a", "csv", "/tmp/a.csv", Some("a".into()));
            model.add_table_export("b", "csv", "/tmp/b.csv", Some("b".into()));
            model.update_table_export(
                "a",
                &TableExportProgress { error_message: Some("boom".into()), ..table_progress("a", ExportStatus::Error) },
            );
        });
        assert!(rig.has("tasks-popover-failed-dot"));
        assert!(!rig.has("tasks-popover-badge"), "the dot replaces the badge");
        rig.cx.update(|_, cx| {
            assert_eq!(trigger_tooltip(1, cx), "1 background task failed");
            assert_eq!(trigger_tooltip(2, cx), "2 background tasks failed");
            assert_eq!(trigger_tooltip(0, cx), "Background Tasks");
        });
    }

    #[gpui_kit::test]
    fn list_is_newest_first_with_show_more_after_five(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            for index in 1..=7 {
                model.add_table_export("users", "csv", "/tmp/users.csv", Some(format!("t{index}")));
            }
        });
        rig.open();
        assert_eq!(rig.ids(), ["t7", "t6", "t5", "t4", "t3"]);
        let newest = rig.cx.debug_bounds("tasks-popover-row-t7").expect("newest row");
        let next = rig.cx.debug_bounds("tasks-popover-row-t6").expect("second row");
        assert!(newest.top() < next.top());
        rig.click("tasks-popover-show-more");
        assert_eq!(rig.ids(), ["t7", "t6", "t5", "t4", "t3", "t2", "t1"]);
        rig.click("tasks-popover-show-more");
        assert_eq!(rig.ids().len(), 5, "show less returns to five rows");
    }

    #[gpui_kit::test]
    fn clear_finished_keeps_active_rows(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_table_export("a", "csv", "/tmp/a.csv", Some("active".into()));
            model.add_table_export("b", "csv", "/tmp/b.csv", Some("done".into()));
            model.add_table_export("c", "csv", "/tmp/c.csv", Some("failed".into()));
            model.update_table_export("done", &table_progress("done", ExportStatus::Done));
            model.update_table_export("failed", &table_progress("failed", ExportStatus::Error));
        });
        rig.open();
        rig.click("tasks-popover-clear-finished");
        assert_eq!(rig.ids(), ["active"]);
        assert!(!rig.has("tasks-popover-clear-finished"), "nothing finished is left to clear");
    }

    #[gpui_kit::test]
    fn remove_button_only_on_finished_rows(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_table_export("a", "csv", "/tmp/a.csv", Some("active".into()));
            model.add_table_export("b", "csv", "/tmp/b.csv", Some("done".into()));
            model.update_table_export("done", &table_progress("done", ExportStatus::Done));
        });
        rig.open();
        assert!(rig.has("tasks-popover-remove-done"));
        assert!(!rig.has("tasks-popover-remove-active"));
        assert!(rig.has("tasks-popover-cancel-active"));
        rig.click_dynamic("tasks-popover-remove-done");
        assert_eq!(rig.ids(), ["active"]);
    }

    #[gpui_kit::test]
    fn the_elapsed_ticker_runs_only_while_the_panel_is_open(cx: &mut TestAppContext) {
        let mut rig = rig(cx);
        rig.model(|model| {
            model.add_table_export("users", "csv", "/tmp/users.csv", Some("a".into()));
        });
        assert!(!rig.cx.update(|_, cx| rig.popover.read(cx).is_ticking()));
        // The click on the button opens the panel and focuses it.
        rig.click("toolbar-background-tasks");
        assert!(rig.cx.update(|_, cx| rig.popover.read(cx).is_ticking()));
        // Esc closes the panel (Radix) and stops the ticker.
        rig.cx.simulate_keystrokes("escape");
        rig.cx.run_until_parked();
        assert!(!rig.cx.update(|_, cx| rig.popover.read(cx).is_open()));
        assert!(!rig.cx.update(|_, cx| rig.popover.read(cx).is_ticking()));
    }

    fn counter() -> (Rc<Cell<usize>>, Rc<dyn Fn(&mut App)>) {
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        (calls, Rc::new(move |_| seen.set(seen.get() + 1)))
    }

    #[test]
    fn progress_values_follow_the_vue_caps() {
        use crate::tasks::model::TaskTracker;
        let mut tracker = TaskTracker::new(Arc::new(ManualClock::default()));
        tracker.add_table_export("t", "csv", "/tmp/t.csv", Some("t".into()));
        let mut task = tracker.task("t").unwrap().clone();
        assert_eq!(progress_value(&task), 0);
        task.rows_exported = 50;
        task.total_rows = Some(100);
        assert_eq!(progress_value(&task), 50);
        task.rows_exported = 500;
        assert_eq!(progress_value(&task), 100);
        // A transfer never shows 100 % before it is Done.
        task.kind = TaskKind::DataTransfer;
        task.total_tables = 2;
        task.table_index = 2;
        assert_eq!(progress_value(&task), 95);
        task.status = TaskStatus::Done;
        assert_eq!(progress_value(&task), 100);
        task.kind = TaskKind::DatabaseExport;
        task.overall_percent = Some(42);
        assert_eq!(progress_value(&task), 42);
        assert!(has_determinate_bar(&task));
    }

    #[test]
    fn file_names_split_on_both_separators() {
        assert_eq!(file_name("C:\\exports\\自定义.sql"), "自定义.sql");
        assert_eq!(file_name("/a/b//c.csv"), "c.csv");
        assert_eq!(file_name("  "), "");
    }
}
