//! The view row and the bodies of the result pane: Summary, Messages, the loading, empty and error
//! states. Mirrors `QueryResultViewSwitcher.vue`,
//! `QueryResultToolbarActions.vue`, `QueryMessagesView.vue`, `QueryLoadingState.vue`,
//! `QueryErrorActions.vue`, `ErrorBanner.vue` and `CA:1776-2025`.

use crate::workspace::metrics::{ds, rem_scale};
use std::rc::Rc;
use std::sync::LazyLock;

use dbx_core::backend_error::{BackendError, BackendMessageParam};
use dbx_core::types::QueryMessage;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, list, prelude::*, AnyElement, App, ClipboardItem, Context, Div, ElementId, Entity, FontWeight, Rgba,
    SharedString, Stateful, WeakEntity, Window,
};
use regex::Regex;

use super::{
    bounds_probe, centered, format_elapsed_seconds, icon, muted_20, shortcut_modifier, spinner, ActiveSet, ResultPane,
    ResultPaneEvent, Snapshot, Variant, COPIED_TOAST_MS, VIEW_ROW_HEIGHT,
};
use crate::grid::{AnyViewSlot, DataGrid};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::results::{BatchExecution, BatchStatus, OutputView, SummaryItem};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

// ---- buttons ----

/// A `components/ui/button` of the given variant. The caller sets size, padding and content.
pub(crate) fn vue_button(id: impl Into<ElementId>, variant: Variant, enabled: bool, theme: &DbxTheme) -> Stateful<Div> {
    vue_button_inner(id, variant, enabled, true, theme)
}

/// Like [`vue_button`] without the variant's hover style, for callers that set their own
/// (`hover` may be set once per element).
pub(crate) fn vue_button_custom_hover(
    id: impl Into<ElementId>,
    variant: Variant,
    enabled: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    vue_button_inner(id, variant, enabled, false, theme)
}

fn vue_button_inner(
    id: impl Into<ElementId>,
    variant: Variant,
    enabled: bool,
    default_hover: bool,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let hover = match variant {
        Variant::Default => None,
        Variant::Outline | Variant::Ghost => {
            Some(if variant == Variant::Ghost && theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted })
        }
        Variant::Secondary => Some(with_opacity(theme.secondary, 0.8)),
    };
    let mut button = h_flex()
        .id(id)
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .whitespace_nowrap()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(gpui_kit::rgba(0));
    button = match variant {
        Variant::Default => button.bg(theme.primary).text_color(theme.primary_foreground),
        Variant::Outline => button.border_color(theme.border).bg(if theme.dark {
            with_opacity(theme.input, 0.3)
        } else {
            theme.background
        }),
        Variant::Secondary => button.bg(theme.secondary).text_color(theme.secondary_foreground),
        Variant::Ghost => button,
    };
    if !enabled {
        return button.opacity(0.5);
    }
    let foreground = theme.foreground;
    button = button.cursor_pointer();
    match hover.filter(|_| default_hover) {
        Some(color) => button.hover(move |style| style.bg(color).text_color(foreground)),
        None => button,
    }
}

// ---- tones ----

/// The five tones of the summary status pill and the message severity badge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tone {
    Primary,
    Success,
    Error,
    Muted,
    Warning,
}

impl Tone {
    /// `(border, background, text)` of `border-X/35 bg-X/10 text-X`.
    pub(crate) fn colors(self, theme: &DbxTheme) -> (Rgba, Rgba, Rgba) {
        let rgb = |hex: u32| gpui_kit::rgb(hex);
        match self {
            Tone::Primary => (with_opacity(theme.primary, 0.35), with_opacity(theme.primary, 0.10), theme.primary),
            Tone::Success => (
                with_opacity(rgb(0x10b981), 0.30),
                with_opacity(rgb(0x10b981), 0.10),
                if theme.dark { rgb(0x6ee7b7) } else { rgb(0x047857) },
            ),
            Tone::Error => {
                (with_opacity(theme.destructive, 0.40), with_opacity(theme.destructive, 0.10), theme.destructive)
            }
            Tone::Muted => (theme.border, with_opacity(theme.muted, 0.40), theme.muted_foreground),
            Tone::Warning => (
                with_opacity(rgb(0xf59e0b), 0.35),
                with_opacity(rgb(0xf59e0b), 0.10),
                if theme.dark { rgb(0xfcd34d) } else { rgb(0xb45309) },
            ),
        }
    }
}

pub(crate) fn status_tone(status: BatchStatus) -> Tone {
    match status {
        BatchStatus::Running => Tone::Primary,
        BatchStatus::Success => Tone::Success,
        BatchStatus::Error => Tone::Error,
        BatchStatus::Pending | BatchStatus::Skipped => Tone::Muted,
        BatchStatus::Cancelled => Tone::Warning,
    }
}

/// `severityTone` (`QueryMessagesView.vue`).
pub(crate) fn severity_tone(severity: &str) -> Tone {
    let lower = severity.to_lowercase();
    if matches!(lower.as_str(), "error" | "fatal" | "panic") {
        Tone::Error
    } else if lower.contains("warn") {
        Tone::Warning
    } else {
        Tone::Muted
    }
}

/// `Number.prototype.toLocaleString()` for the `en-US` grouping.
pub(crate) fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// The rows cell of a summary row.
pub(crate) fn summary_rows_text(item: &SummaryItem) -> String {
    match item.status {
        BatchStatus::Pending | BatchStatus::Running | BatchStatus::Skipped => "\u{2014}".into(),
        _ => group_digits(item.row_count),
    }
}

/// The time cell of a summary row.
pub(crate) fn summary_time_text(item: &SummaryItem) -> String {
    if item.execution_time_ms > 0 || matches!(item.status, BatchStatus::Success | BatchStatus::Error) {
        format!("{}ms", item.execution_time_ms)
    } else {
        "\u{2014}".into()
    }
}

/// `batchExecutionPercent`.
pub(crate) fn percent_of(completed: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else {
        ((completed as f64 / total as f64) * 100.).round() as usize
    }
}

/// `isDataGridToolbarCompact(toolbarWidth, viewportWidth)` (`dataGridToolbar.ts`).
pub fn toolbar_compact(toolbar_width: f32, viewport_width: f32) -> bool {
    let viewport = if viewport_width.is_finite() { viewport_width.max(0.) } else { 1050. };
    let breakpoint = (viewport * 0.75).clamp(900., 1050.);
    toolbar_width > 0. && toolbar_width < breakpoint
}

/// The Messages button's `(label, messagesTooltip)`. The visible label is `tabs.messages` and the
/// count sits in the badge; "Messages (N)" is only the title, aria-label and compact tooltip
/// (`QueryResultViewSwitcher.vue:30`, `:78-91`).
pub(crate) fn messages_button_texts(count: usize, cx: &App) -> (SharedString, SharedString) {
    let label = t(cx, "tabs.messages");
    let tooltip = if count > 0 { format!("{label} ({count})").into() } else { label.clone() };
    (label, tooltip)
}

// ---- batch recovery ----

/// `BatchSqlRecoveryState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRecovery {
    pub failed_statement_index: usize,
    pub remaining_statement_count: usize,
}

/// `batchSqlRecoveryState` (`batchSqlRecovery.ts:15-25`). A failure is recoverable when its code is
/// `DBX-JDBC-4001` or its `diagnostics.category` is `"sql"` (`isRecoverableStatementError`).
pub fn recovery_state(batch: Option<&BatchExecution>, executing: bool, auto_commit: bool) -> Option<BatchRecovery> {
    let batch = batch?;
    if executing || !auto_commit {
        return None;
    }
    for failed in (0..batch.items.len()).rev() {
        let item = &batch.items[failed];
        let recoverable =
            item.error_code.as_deref() == Some("DBX-JDBC-4001") || item.error_category.as_deref() == Some("sql");
        if item.status != BatchStatus::Error || !recoverable {
            continue;
        }
        let remaining = batch.items[failed + 1..]
            .iter()
            .filter(|item| matches!(item.status, BatchStatus::Skipped | BatchStatus::Pending))
            .count();
        if remaining > 0 {
            return Some(BatchRecovery { failed_statement_index: failed, remaining_statement_count: remaining });
        }
    }
    None
}

// ---- timeout classification (`lib/sql/queryError.ts`) ----

/// Which timeout setting the error points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutKind {
    Connection,
    Query,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("timeout pattern")
}

static CONN_NEW_OBJECT: LazyLock<Regex> = LazyLock::new(|| regex(r"\btimeout occurred while creating a new object\b"));
static CONN_EXCLUDED: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\b(?:pool\s+checkout|checkout|metadata|loading|health check|cancel request)\b"));
static CONN_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(?:connection|connect|handshake)\b[\s\S]{0,80}\b(?:timed out|timeout expired|timeout exceeded|time-out)\b",
    )
});
static CONN_SECOND: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(?:timed out|timeout expired|timeout exceeded|time-out)\b[\s\S]{0,80}\b(?:connection attempt|connect|handshake)\b",
    )
});
static AGENT_TIMEOUT: LazyLock<Regex> = LazyLock::new(|| regex(r"\bagent rpc call timed out(?: at ([a-z_]+))?\b"));
static CANCELLED_STATEMENT: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"\b(?:canceling|cancelling|canceled|cancelled)\b[\s\S]{0,80}\bstatement\b[\s\S]{0,80}\btimeout\b")
});
static QUERY_EXCLUDED: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"\b(?:connection|connect|pool|checkout|metadata|loading|health check|cancel request|ssh|tunnel)\b")
});
static QUERY_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(?:query|statement|sql|execution|execute|executing)\b[\s\S]{0,80}\b(?:timed out|timeout expired|timeout exceeded|time-out)\b",
    )
});
static QUERY_SECOND: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\b(?:timed out|timeout expired|timeout exceeded|time-out)\b[\s\S]{0,80}\b(?:query|statement|sql|execution|execute|executing)\b",
    )
});
static QUERY_EXCEEDED: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\bquery\b[\s\S]{0,80}\bexceeded\b[\s\S]{0,80}\b(?:execution\s+)?time\b"));

const OPERATION_TIMED_OUT: &str = "backendErrors.jdbc.operationTimedOut";

fn timeout_stage(error: &BackendError) -> String {
    match error.message_params().get("stage") {
        Some(BackendMessageParam::String(stage)) => stage.to_lowercase(),
        _ => String::new(),
    }
}

/// `isConnectionTimeoutErrorMessage`.
pub fn is_connection_timeout_message(message: &str, error: Option<&BackendError>) -> bool {
    if let Some(error) = error.filter(|error| error.message_key() == OPERATION_TIMED_OUT) {
        return matches!(timeout_stage(error).as_str(), "connect" | "connection");
    }
    let lower = message.to_lowercase();
    if CONN_NEW_OBJECT.is_match(&lower) {
        return true;
    }
    if CONN_EXCLUDED.is_match(&lower) {
        return false;
    }
    CONN_FIRST.is_match(&lower) || CONN_SECOND.is_match(&lower)
}

/// `isQueryTimeoutErrorMessage`.
pub fn is_query_timeout_message(message: &str, error: Option<&BackendError>) -> bool {
    if let Some(error) = error.filter(|error| error.message_key() == OPERATION_TIMED_OUT) {
        return matches!(timeout_stage(error).as_str(), "execute" | "fetch");
    }
    let lower = message.to_lowercase();
    if ["query timed out", "查询超时", "查詢逾時", "请求执行超时", "請求執行逾時"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return true;
    }
    if let Some(caps) = AGENT_TIMEOUT.captures(&lower) {
        return caps.get(1).is_none_or(|stage| matches!(stage.as_str(), "execute" | "fetch"));
    }
    if CANCELLED_STATEMENT.is_match(&lower) {
        return true;
    }
    if QUERY_EXCLUDED.is_match(&lower) {
        return false;
    }
    QUERY_FIRST.is_match(&lower) || QUERY_SECOND.is_match(&lower) || QUERY_EXCEEDED.is_match(&lower)
}

/// Which timeout buttons `QueryErrorActions` shows: the connection one wins over the query one.
pub(crate) fn timeout_action(message: &str, error: Option<&BackendError>) -> Option<TimeoutKind> {
    if is_connection_timeout_message(message, error) {
        Some(TimeoutKind::Connection)
    } else if is_query_timeout_message(message, error) {
        Some(TimeoutKind::Query)
    } else {
        None
    }
}

// ---- rendering ----

/// What the view switcher reads from the pane (`QueryResultViewSwitcher.vue` props).
#[derive(Clone)]
pub(super) struct SwitcherState {
    view: OutputView,
    can_show_result: bool,
    can_show_summary: bool,
    can_show_messages: bool,
    message_count: usize,
}

impl SwitcherState {
    pub(super) fn of(snap: &Snapshot) -> Self {
        Self {
            view: snap.view,
            can_show_result: snap.can_show_result,
            can_show_summary: snap.can_show_summary,
            can_show_messages: snap.can_show_messages,
            message_count: snap.message_count,
        }
    }
}

/// `QueryResultViewSwitcher` (`:39-94`). The pane is a weak handle because the grid toolbar draws
/// this on its own frames, outside the pane's `Context`.
pub(super) fn view_switcher(
    state: &SwitcherState,
    compact: bool,
    pane: &WeakEntity<ResultPane>,
    theme: &DbxTheme,
    cx: &App,
) -> AnyElement {
    let message_count = state.message_count;
    let (messages_label, messages_tooltip) = messages_button_texts(message_count, cx);

    let view_button = |name: &'static str,
                       view: OutputView,
                       label: SharedString,
                       icon_name: Option<IconName>,
                       enabled: bool,
                       badge: Option<usize>| {
        let active = state.view == view;
        let mut button = vue_button(
            format!("view-{name}"),
            if active { Variant::Secondary } else { Variant::Ghost },
            enabled,
            theme,
        )
        .debug_selector(move || format!("view-{name}"))
        .h(ds(20.))
        .text_xs()
        .line_height(ds(12.))
        .gap(ds(if compact { 0. } else { 4. }));
        button = if compact && icon_name.is_some() { button.w(ds(24.)).px_0() } else { button.px_2() };
        if enabled && !active {
            let pane = pane.clone();
            button = button.on_click(move |_, _, cx| {
                let _ = pane.update(cx, |this, cx| this.select_view(view, cx));
            });
        }
        if let Some(icon_name) = icon_name {
            button =
                button.child(icon(icon_name, 14., if active { theme.secondary_foreground } else { theme.foreground }));
        }
        if !compact || icon_name.is_none() {
            button = button.child(div().h(ds(16.)).flex().items_center().child(label.clone()));
        }
        if let Some(count) = badge.filter(|count| !compact && *count > 0) {
            button = button.child(
                div()
                    .debug_selector(move || format!("view-{name}-badge"))
                    .h(ds(16.))
                    .min_w(ds(16.))
                    .px(ds(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme.muted)
                    .text_color(theme.muted_foreground)
                    .text_size(ds(10.))
                    .child(count.to_string()),
            );
        }
        let tooltip = match view {
            OutputView::Result => SharedString::default(),
            OutputView::Messages => messages_tooltip.clone(),
            _ => label,
        };
        with_tooltip(button, compact && !tooltip.is_empty() && enabled, tooltip)
    };

    h_flex()
        .id("result-view-switcher")
        .flex_shrink_0()
        .gap_1()
        .px_1()
        .child(view_button("result", OutputView::Result, t(cx, "tabs.tableData"), None, state.can_show_result, None))
        .child(view_button(
            "summary",
            OutputView::Summary,
            t(cx, "tabs.executionSummary"),
            Some(IconName::ListChecks),
            state.can_show_summary,
            None,
        ))
        // Chart is P4.
        .child(view_button("chart", OutputView::Chart, t(cx, "chart.title"), Some(IconName::ChartColumn), false, None))
        .child(view_button(
            "messages",
            OutputView::Messages,
            messages_label,
            Some(IconName::MessageSquareText),
            state.can_show_messages,
            Some(message_count),
        ))
        .into_any_element()
}

/// What the Explain Plan button reads (`QueryResultToolbarActions` props `canShowExplain`,
/// `activeView`).
#[derive(Clone, Copy)]
pub(super) struct ExplainAction {
    /// `canShowExplainOutput` (`CA:575`).
    pub can_show: bool,
    /// `activeView === 'explain'`.
    pub active: bool,
}

impl ExplainAction {
    pub(super) fn of(snap: &Snapshot) -> Self {
        Self { can_show: snap.can_show_explain, active: snap.view == OutputView::Explain }
    }
}

/// `QueryResultToolbarActions` (`:31-83`): Explain Plan (`secondary` while active, `:35-42`) and Save
/// Results, shown and disabled until P3. The pane is a weak handle for the same reason as in
/// [`view_switcher`].
pub(super) fn toolbar_actions(
    compact: bool,
    explain: ExplainAction,
    pane: &WeakEntity<ResultPane>,
    theme: &DbxTheme,
    cx: &App,
) -> Stateful<gpui_kit::Div> {
    let action =
        |name: &'static str, label: SharedString, icon_name: IconName, muted: bool, enabled: bool, active: bool| {
            let color = if active {
                theme.secondary_foreground
            } else if muted {
                theme.muted_foreground
            } else {
                theme.foreground
            };
            let variant = if active { Variant::Secondary } else { Variant::Ghost };
            let button = vue_button(format!("view-{name}"), variant, enabled, theme)
                .debug_selector(move || format!("view-{name}"))
                .h(ds(20.))
                .text_xs()
                .line_height(ds(12.))
                .gap(ds(if compact { 0. } else { 4. }))
                .text_color(color);
            let button = if compact { button.w(ds(24.)).px_0() } else { button.px_2() };
            let button = button.child(icon(icon_name, 14., color));
            if compact {
                button
            } else {
                button.child(div().h(ds(16.)).flex().items_center().child(label))
            }
        };
    // Explain Plan is a plain ghost button (foreground); only Save Results is `text-muted-foreground`.
    let explain_button =
        action("explain", t(cx, "explain.title"), IconName::GitBranch, false, explain.can_show, explain.active);
    let explain_button = if explain.can_show && !explain.active {
        let pane = pane.clone();
        explain_button.on_click(move |_, _, cx| {
            let _ = pane.update(cx, |this, cx| this.select_view(OutputView::Explain, cx));
        })
    } else {
        explain_button
    };
    h_flex()
        .id("result-toolbar-actions")
        .flex_shrink_0()
        .gap_1()
        .px_1()
        .border_r_1()
        .border_color(theme.border)
        .child(explain_button)
        .child(action("export-archive", t(cx, "tabs.exportResultArchive"), IconName::Upload, true, false, false))
}

impl ResultPane {
    /// `QueryResultViewSwitcher` + `QueryResultToolbarActions` in the standalone `h-8` row, for the
    /// results that have no grid toolbar (Ruling R6; `CA:1928`). A tabular result in the Result
    /// view has them in the grid's toolbar instead ([`Self::toolbar_slots`]).
    pub(super) fn render_view_row(
        &mut self,
        snap: &Snapshot,
        theme: &DbxTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Design px (R1): measured widths over the UI scale.
        let s = rem_scale(cx);
        let width = f32::from(self.view_row_bounds.get().size.width) / s;
        let viewport_width = f32::from(window.viewport_size().width) / s;

        let compact = toolbar_compact(width, viewport_width);
        let pane = cx.weak_entity();
        let switcher = view_switcher(&SwitcherState::of(snap), compact, &pane, theme, cx);
        let actions = toolbar_actions(compact, ExplainAction::of(snap), &pane, theme, cx).ml_auto();

        h_flex()
            .id("result-view-row")
            .debug_selector(|| "result-view-row".into())
            .relative()
            .h(ds(VIEW_ROW_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .bg(muted_20(theme))
            .child(bounds_probe(&self.view_row_bounds))
            .child(switcher)
            .child(actions)
            .into_any_element()
    }

    /// Vue's `#result-toolbar-leading` (the view switcher) and `#result-toolbar-actions` for the
    /// grid toolbar. The callbacks run on the grid's frames and read the compact flag the grid
    /// passes (`compactDataGridToolbar`).
    pub(super) fn toolbar_slots(&self, snap: &Snapshot, cx: &Context<Self>) -> (AnyViewSlot, AnyViewSlot) {
        let state = SwitcherState::of(snap);
        let explain = ExplainAction::of(snap);
        let pane = cx.weak_entity();
        let leading_pane = pane.clone();
        let leading: AnyViewSlot = Rc::new(move |compact, _, cx| {
            let theme = DbxTheme::get(cx);
            view_switcher(&state, compact, &leading_pane, &theme, cx)
        });
        let actions: AnyViewSlot = Rc::new(move |compact, _, cx| {
            let theme = DbxTheme::get(cx);
            toolbar_actions(compact, explain, &pane, &theme, cx).into_any_element()
        });
        (leading, actions)
    }

    /// The body under the view row (`CA:1760-2025`).
    pub(super) fn render_body(
        &mut self,
        snap: &Snapshot,
        grid: Option<Entity<DataGrid>>,
        theme: &DbxTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body = v_flex().id("result-body").flex_1().min_h_0().min_w_0();
        match snap.view {
            OutputView::Summary => body.child(self.render_summary(snap, theme, cx)).into_any_element(),
            OutputView::Messages => {
                let messages = snap.active.as_ref().map_or(&[][..], |active| active.set.result.messages.as_slice());
                body.child(render_messages(messages, theme, cx)).into_any_element()
            }
            OutputView::Chart => body.into_any_element(),
            // `ExplainPlanViewer` (`CA:1763-1773`); the pane keeps it fed (`feed_explain_viewer`).
            OutputView::Explain => body
                .child(
                    v_flex()
                        .debug_selector(|| "result-explain".into())
                        .flex_1()
                        .min_h_0()
                        .child(self.explain_viewer.clone()),
                )
                .into_any_element(),
            OutputView::Result => match &snap.active {
                Some(active) if active.set.has_columns() && active.set.is_error => {
                    body.child(self.render_error(snap, active, theme, cx)).into_any_element()
                }
                // The grid carries its own status bar (`grid/footer.rs`).
                Some(_) if grid.is_some() => body
                    .child(div().debug_selector(|| "result-grid".into()).flex_1().min_h_0().children(grid))
                    .into_any_element(),
                Some(_) => body.into_any_element(),
                None if snap.loading => body.child(self.render_loading(snap, theme, cx)).into_any_element(),
                None if snap.cache_missing => body.child(self.render_cache_missing(snap, theme, cx)).into_any_element(),
                None => body.child(render_empty(theme, cx)).into_any_element(),
            },
        }
    }

    /// The evicted result could not be read back (`CA:2016-2021`, P2.7 Task 7): `grid.cachedResultUnavailable`
    /// and, when the tab has SQL, a secondary `sm` button `grid.reexecuteQuery`
    /// (`reloadEvictedTab(id, { reexecuteOnMissing: true })`).
    fn render_cache_missing(&mut self, snap: &Snapshot, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let mut column = v_flex()
            .id("result-cache-missing")
            .debug_selector(|| "result-cache-missing".into())
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_3()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(div().child(t(cx, "grid.cachedResultUnavailable")));
        if snap.can_reexecute {
            // `size="sm"`: h-7, px-2.5, text-[0.8rem] (12.8 px), font-medium.
            let button = vue_button("result-cache-reexecute", Variant::Secondary, true, theme)
                .debug_selector(|| "result-cache-reexecute".into())
                .h(ds(28.))
                .px(ds(10.))
                .text_size(ds(12.8))
                .font_weight(FontWeight::MEDIUM)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ResultPaneEvent::ReexecuteEvicted)))
                .child(t(cx, "grid.reexecuteQuery"));
            column = column.child(button);
        }
        column.into_any_element()
    }

    /// The MONITOR banner (`CA:1755-1758`): `flex shrink-0 items-center justify-between border-b px-3 py-1
    /// text-xs text-muted-foreground`, the listening text and a ghost `sm` Stop button (disabled while
    /// cancelling). A fixed-height row, so the body below keeps the rest of the pane.
    pub(super) fn render_monitor_banner(
        &mut self,
        snap: &Snapshot,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let enabled = !snap.cancelling;
        let mut stop = vue_button("redis-monitor-stop", Variant::Ghost, enabled, theme)
            .debug_selector(|| "redis-monitor-stop".into())
            .h(ds(28.))
            .px(ds(10.))
            .text_size(ds(12.8))
            .font_weight(FontWeight::MEDIUM)
            .child(t(cx, "redis.monitorStop"));
        if enabled {
            stop = stop.on_click(cx.listener(|this, _, _, cx| this.cancel(cx)));
        }
        h_flex()
            .id("redis-monitor-banner")
            .debug_selector(|| "redis-monitor-banner".into())
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .px(ds(12.))
            .py(ds(4.))
            .text_size(ds(12.))
            .text_color(theme.muted_foreground)
            .child(div().child(t(cx, "redis.monitorListening")))
            .child(stop)
            .into_any_element()
    }

    /// `QueryLoadingState` with `show-cancel`.
    fn render_loading(&mut self, snap: &Snapshot, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let label = t(cx, if snap.cancelling { "common.stopping" } else { "common.loading" });
        let elapsed = snap.elapsed_ms.map(format_elapsed_seconds);
        let stop = {
            let enabled = snap.can_cancel;
            let (border, fill, text, hover) = if theme.dark {
                (
                    gpui_kit::rgba(0xf87171_47),
                    gpui_kit::rgba(0xf87171_1f),
                    gpui_kit::rgb(0xf87171),
                    gpui_kit::rgba(0xf87171_1f),
                )
            } else {
                (
                    gpui_kit::rgba(0xdc2626_38),
                    gpui_kit::rgba(0xdc2626_14),
                    gpui_kit::rgb(0xb91c1c),
                    gpui_kit::rgba(0xdc2626_24),
                )
            };
            let mut button = h_flex()
                .id("result-stop")
                .debug_selector(|| "result-stop".into())
                .h(ds(28.))
                .px(ds(10.))
                .gap(ds(6.))
                .items_center()
                .justify_center()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(border)
                .bg(fill)
                .text_color(text)
                .text_size(ds(12.8))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap();
            button = if enabled {
                button
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))
            } else {
                button.opacity(0.5)
            };
            let glyph = if snap.cancelling {
                spinner("result-stop-spinner", 14., text).into_any_element()
            } else {
                // `Square` with `fill-current`: a filled 18/24 rounded square in a 14 px box.
                div()
                    .size(ds(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(ds(10.5)).rounded(ds(1.5)).bg(text))
                    .into_any_element()
            };
            button.child(glyph).child(t(cx, "toolbar.stopQuery"))
        };
        v_flex()
            .id("result-loading")
            .debug_selector(|| "result-loading".into())
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(ds(12.))
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(
                h_flex()
                    .items_center()
                    .child(div().mr_2().child(spinner("result-loading-spinner", 20., theme.muted_foreground)))
                    .child(label)
                    .children(elapsed.map(|seconds| {
                        div()
                            .id("result-loading-elapsed")
                            .debug_selector(|| "result-loading-elapsed".into())
                            .ml_1()
                            .text_color(with_opacity(theme.muted_foreground, 0.8))
                            .child(format!("\u{b7} {seconds}s"))
                    })),
            )
            .child(stop)
            .into_any_element()
    }

    /// `ErrorBanner variant="centered"` plus `QueryErrorActions` (`DataGrid.vue:11793`).
    fn render_error(
        &mut self,
        snap: &Snapshot,
        active: &ActiveSet,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let message = active.set.error_text();
        let copy_text = message.clone();
        let copy = vue_button("result-error-copy", Variant::Outline, true, theme)
            .h(ds(28.))
            .px_2()
            .gap(ds(6.))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                Toast::show(t(cx, "grid.copied"), std::time::Duration::from_millis(COPIED_TOAST_MS), cx);
            }))
            .child(icon(IconName::Copy, 14., theme.foreground))
            .child(t(cx, "grid.copy"));

        let timeout = snap.connection_id.clone().and_then(|connection_id| {
            timeout_action(&message, active.set.error.as_ref()).map(|kind| (connection_id, kind))
        });
        let timeout_button = timeout.map(|(connection_id, kind)| {
            let key = match kind {
                TimeoutKind::Connection => "editor.changeConnectionTimeout",
                TimeoutKind::Query => "editor.changeQueryTimeout",
            };
            vue_button("result-error-timeout", Variant::Outline, true, theme)
                .h(ds(28.))
                .px(ds(10.))
                .gap(ds(6.))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(ResultPaneEvent::ChangeTimeout { connection_id: connection_id.clone(), kind })
                }))
                .child(icon(IconName::Wrench, 14., theme.foreground))
                .child(t(cx, key))
        });
        // Fix with AI is P6.
        let fix_with_ai = vue_button("result-error-fix-ai", Variant::Outline, false, theme)
            .h(ds(28.))
            .px(ds(10.))
            .gap(ds(6.))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .child(icon(IconName::Bot, 14., theme.foreground))
            .child(t(cx, "ai.fixWithAi"));

        v_flex()
            .id("result-error")
            .debug_selector(|| "result-error".into())
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_2()
            .px(ds(24.))
            .py(ds(16.))
            .child(icon(IconName::TriangleAlert, 32., with_opacity(theme.destructive, 0.5)))
            .child(
                v_flex()
                    .min_h_0()
                    .min_w_0()
                    .max_w(ds(512.))
                    .gap_1()
                    .text_color(theme.destructive)
                    // The banner root is `text-center`; only the message is `text-left` (`ErrorBanner.vue:79-98`).
                    .child(
                        div().text_sm().text_center().font_weight(FontWeight::MEDIUM).child(t(cx, "grid.queryError")),
                    )
                    .child(
                        div()
                            .id("result-error-message")
                            .debug_selector(|| "result-error-message".into())
                            .text_xs()
                            .text_left()
                            .overflow_y_scroll()
                            .text_color(with_opacity(theme.destructive, 0.8))
                            .child(message),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .flex_wrap()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(copy)
                    .children(timeout_button)
                    .child(fix_with_ai),
            )
            .into_any_element()
    }

    /// The Summary view (`CA:1776-1875`).
    fn render_summary(&mut self, snap: &Snapshot, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let root = v_flex().id("result-summary").flex_1().min_h_0().bg(theme.background);
        if snap.summary.is_empty() {
            let key = if snap.executing { "executionSummary.executing" } else { "executionSummary.empty" };
            return root
                .child(
                    centered()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .children(
                            snap.executing
                                .then(|| div().mr_2().child(spinner("summary-spinner", 16., theme.muted_foreground))),
                        )
                        .child(t(cx, key)),
                )
                .into_any_element();
        }

        let progress = snap.batch.map(|(completed, total)| {
            let percent = percent_of(completed, total);
            let key = if snap.executing { "executionSummary.executing" } else { "executionSummary.finished" };
            v_flex()
                .id("summary-progress")
                .flex_shrink_0()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.background, 0.95))
                .child(
                    h_flex()
                        .mb(ds(6.))
                        .gap_3()
                        .text_xs()
                        .child(div().font_weight(FontWeight::MEDIUM).child(t(cx, key)))
                        .child(div().text_color(theme.muted_foreground).child(format!("{completed} / {total}")))
                        .child(div().ml_auto().text_color(theme.muted_foreground).child(format!("{percent}%"))),
                )
                .child(
                    div().h(ds(6.)).overflow_hidden().rounded_full().bg(theme.muted).child(
                        div()
                            .id("summary-progress-fill")
                            .debug_selector(|| "summary-progress-fill".into())
                            .h_full()
                            .rounded_full()
                            .bg(theme.primary)
                            .w(gpui_kit::relative(percent as f32 / 100.)),
                    ),
                )
        });

        // The recovery bar (`CA:1793-1818`): Stop dismisses it, the others resume the batch.
        let pane = cx.entity().downgrade();
        let recovery = snap.recovery.as_ref().map(|recovery| {
            let button = |id: &'static str, label: SharedString, glyph: IconName, action: super::RecoveryAction| {
                let pane = pane.clone();
                vue_button(id, Variant::Ghost, true, theme)
                    .h(ds(24.))
                    .px_2()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(icon(glyph, 14., theme.foreground))
                    .child(label)
                    .on_click(move |_, _, cx| {
                        let _ = pane.update(cx, |_, cx| cx.emit(ResultPaneEvent::BatchRecovery(action)));
                    })
            };
            h_flex()
                .id("summary-recovery")
                .flex_shrink_0()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(with_opacity(theme.destructive, 0.3))
                .bg(with_opacity(theme.destructive, 0.1))
                .text_xs()
                .text_color(theme.destructive)
                .child(icon(IconName::CircleAlert, 16., theme.destructive))
                .child(div().min_w_0().flex_1().truncate().child(t_args(
                    cx,
                    "executionSummary.recoveryPrompt",
                    &[
                        ("statement", &(recovery.failed_statement_index + 1).to_string()),
                        ("count", &recovery.remaining_statement_count.to_string()),
                    ],
                )))
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .child(button(
                            "summary-recovery-stop",
                            t(cx, "executionSummary.stop"),
                            IconName::CircleStop,
                            super::RecoveryAction::Stop,
                        ))
                        .child(button(
                            "summary-recovery-retry",
                            t(cx, "executionSummary.retry"),
                            IconName::RotateCcw,
                            super::RecoveryAction::Retry,
                        ))
                        .child(button(
                            "summary-recovery-skip",
                            t(cx, "executionSummary.skipAndContinue"),
                            IconName::SkipForward,
                            super::RecoveryAction::Skip,
                        ))
                        .child({
                            let hint = t(cx, "executionSummary.skipAllHint");
                            button(
                                "summary-recovery-skip-all",
                                t(cx, "executionSummary.skipAll"),
                                IconName::ListX,
                                super::RecoveryAction::SkipAll,
                            )
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
                            })
                        }),
                )
        });

        let head = summary_columns(
            t(cx, "executionSummary.statement").into_any_element(),
            t(cx, "executionSummary.sql").into_any_element(),
            t(cx, "executionSummary.status").into_any_element(),
            t(cx, "executionSummary.rows").into_any_element(),
            t(cx, "executionSummary.time").into_any_element(),
        )
        .flex_shrink_0()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.3))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground);

        // `DynamicScroller :min-item-size="37"` (`CA:1821`): only the rows in view are laid out.
        let count = snap.summary.len();
        if self.summary_generation != Some(snap.generation) {
            if self.summary_list.item_count() == count {
                self.summary_list.remeasure_items(0..count);
            } else {
                self.summary_list.reset(count);
            }
            self.summary_generation = Some(snap.generation);
        }
        let items = snap.summary.clone();
        let pane = cx.entity().downgrade();
        let row_theme = theme.clone();
        let rows = list(self.summary_list.clone(), move |row, _, cx| match items.get(row) {
            Some(item) => summary_row(item, row, &row_theme, &pane, cx),
            None => div().into_any_element(),
        })
        .flex_1()
        .min_h_0()
        .w_full();

        root.child(
            v_flex()
                .size_full()
                .min_h_0()
                .min_w(ds(736.))
                .children(progress)
                .children(recovery)
                .child(head)
                .child(
                    v_flex().id("summary-rows").min_h_0().flex_1().border_b_1().border_color(theme.border).child(rows),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px_3()
                        .py_2()
                        .text_size(ds(11.))
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "executionSummary.navigationHint")),
                ),
        )
        .into_any_element()
    }
}

/// The five Summary columns: `w-16`, `min-w-56 flex-1`, `w-28`, `w-28` (right), `w-24` (right).
fn summary_columns(
    statement: AnyElement,
    sql: AnyElement,
    status: AnyElement,
    rows: AnyElement,
    time: AnyElement,
) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .px_3()
        .child(div().w(ds(64.)).flex_shrink_0().child(statement))
        .child(div().min_w(ds(224.)).flex_1().child(sql))
        .child(div().w(ds(112.)).flex_shrink_0().child(status))
        .child(div().w(ds(112.)).flex_shrink_0().flex().justify_end().child(rows))
        .child(div().w(ds(96.)).flex_shrink_0().flex().justify_end().child(time))
}

/// One Summary row (`CA:1821-1870`).
fn summary_row(
    item: &SummaryItem,
    row: usize,
    theme: &DbxTheme,
    pane: &WeakEntity<ResultPane>,
    cx: &mut App,
) -> AnyElement {
    let tone = status_tone(item.status);
    let (border, fill, text) = tone.colors(theme);
    let sql_text =
        item.sql.clone().filter(|sql| !sql.is_empty()).unwrap_or_else(|| t(cx, "executionSummary.noSql").to_string());
    let range = item.source_from.zip(item.source_to);
    let error_line = item.error.clone().filter(|error| !error.is_empty()).map(|error| {
        let copy_text = error.clone();
        h_flex()
            .mt(ds(2.))
            .gap_1()
            .min_w_0()
            .text_size(ds(11.))
            .text_color(theme.destructive)
            .child(div().min_w_0().flex_1().truncate().child(error))
            .child(
                h_flex()
                    .id(("summary-copy", row))
                    .size(ds(20.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(ds(4.))
                    .cursor_pointer()
                    .text_color(with_opacity(theme.destructive, 0.7))
                    .hover(|style| style.bg(with_opacity(theme.destructive, 0.1)).text_color(theme.destructive))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        Toast::show(t(cx, "grid.copied"), std::time::Duration::from_millis(COPIED_TOAST_MS), cx);
                    })
                    .child(icon(IconName::Copy, 12., theme.destructive)),
            )
    });
    let status_glyph = match item.status {
        BatchStatus::Running => spinner(format!("summary-status-spin-{row}"), 12., text).into_any_element(),
        BatchStatus::Success => icon(IconName::Check, 12., text).into_any_element(),
        BatchStatus::Error => icon(IconName::X, 12., text).into_any_element(),
        _ => icon(IconName::SquareDashed, 12., text).into_any_element(),
    };
    let status = h_flex()
        .h(ds(20.))
        .gap_1()
        .px_2()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(fill)
        .text_color(text)
        .text_size(ds(10.))
        .child(status_glyph)
        .child(t(cx, &format!("executionSummary.statuses.{}", item.status.as_str())));
    let sql = v_flex()
        .min_w_0()
        .child(
            div().truncate().font_family(mono_font()).text_size(ds(11.)).text_color(theme.foreground).child(sql_text),
        )
        .children(error_line);
    let pane = pane.clone();
    summary_columns(
        div()
            .font_family(mono_font())
            .text_color(theme.muted_foreground)
            .child(format!("#{}", item.statement_index + 1))
            .into_any_element(),
        sql.into_any_element(),
        status.into_any_element(),
        div().child(summary_rows_text(item)).into_any_element(),
        div().child(summary_time_text(item)).into_any_element(),
    )
    .id(("summary-row", row))
    .debug_selector(move || format!("summary-row-{row}"))
    .min_h(ds(37.))
    .py_2()
    .border_b_1()
    .border_color(theme.border)
    .text_xs()
    .text_color(theme.foreground)
    .cursor_pointer()
    .hover(|style| style.bg(with_opacity(theme.muted, 0.35)))
    .on_click(move |event: &gpui_kit::ClickEvent, _, cx| {
        let Some((from, to)) = range else { return };
        let event = if event.click_count() >= 2 {
            ResultPaneEvent::FocusStatement { from, to }
        } else {
            ResultPaneEvent::PreviewSummaryStatement { from, to }
        };
        let _ = pane.update(cx, |_, cx| cx.emit(event));
    })
    .into_any_element()
}

/// The Messages view (`QueryMessagesView.vue`).
fn render_messages(messages: &[QueryMessage], theme: &DbxTheme, cx: &mut Context<ResultPane>) -> AnyElement {
    let root = v_flex().id("result-messages").flex_1().min_h_0().overflow_y_scroll().bg(theme.background);
    if messages.is_empty() {
        return root
            .child(centered().text_sm().text_color(theme.muted_foreground).child(t(cx, "queryMessages.empty")))
            .into_any_element();
    }
    let mono = mono_font();
    let rows = messages.iter().enumerate().map(|(index, message)| {
        let (border, fill, text) = severity_tone(&message.severity).colors(theme);
        let line = |text_value: String, color: Rgba, size: f32| {
            div().mt(ds(2.)).font_family(mono.clone()).text_size(ds(size)).text_color(color).child(text_value)
        };
        h_flex()
            .id(("messages-row", index))
            .debug_selector(move || format!("messages-row-{index}"))
            .items_start()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            // `Badge` (`h-5 rounded-4xl border px-2 py-0.5 text-xs font-medium`) with `mt-px font-mono text-[10px]`.
            .child(
                h_flex()
                    .mt(ds(1.))
                    .h(ds(20.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .px_2()
                    .py(ds(2.))
                    .font_weight(FontWeight::MEDIUM)
                    .rounded_full()
                    .border_1()
                    .border_color(border)
                    .bg(fill)
                    .text_color(text)
                    .font_family(mono.clone())
                    .text_size(ds(10.))
                    .child(message.severity.to_uppercase()),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(ds(11.))
                            .text_color(theme.foreground)
                            .child(message.message.clone()),
                    )
                    .children(
                        message.detail.clone().filter(|v| !v.is_empty()).map(|v| line(v, theme.muted_foreground, 11.)),
                    )
                    .children(
                        message.hint.clone().filter(|v| !v.is_empty()).map(|v| line(v, theme.muted_foreground, 11.)),
                    )
                    .children(message.code.clone().filter(|v| !v.is_empty()).map(|code| {
                        line(
                            t_args(cx, "queryMessages.code", &[("code", &code)]).to_string(),
                            theme.muted_foreground,
                            10.,
                        )
                    })),
            )
    });
    root.children(rows).into_any_element()
}

/// `editor.pressToExecute` / `editor.pressToSaveSql` (`CA:2022-2025`).
fn render_empty(theme: &DbxTheme, cx: &mut Context<ResultPane>) -> AnyElement {
    let args = [("mod", shortcut_modifier())];
    v_flex()
        .id("result-empty")
        .debug_selector(|| "result-empty".into())
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap_1()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(div().child(t_args(cx, "editor.pressToExecute", &args)))
        .child(div().child(t_args(cx, "editor.pressToSaveSql", &args)))
        .into_any_element()
}

/// Tailwind `font-mono`.
fn mono_font() -> SharedString {
    "Menlo".into()
}
