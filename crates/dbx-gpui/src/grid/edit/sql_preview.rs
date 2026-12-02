//! The SQL preview of the pending changes: `openSqlPreview` / `schedulePreviewRefresh` /
//! `closeSqlPreview` (`DataGrid.vue:3702-3748`), `previewChanges` (`useDataGridEditor.ts:2130-2155`)
//! and the `h-52` panel (`DG:13522-13524`, `components/editor/SqlPreviewPanel.vue`).
//!
//! - Preview opens the panel only when there are statements; the statements come from the same
//!   `prepare_data_grid_save_for_driver_profile` the save uses, on the runtime's blocking pool.
//! - While open, every pending change refreshes it 500 ms later (debounced); with nothing pending
//!   it shows the empty text at once and stays open (undo / redo stay visible).
//! - A validation error or a failed preparation goes to the save banner (`saveError`).
//! - Every answer carries the preview generation: a later schedule, a close or another result
//!   drops it.
//!
//! The header has Format SQL (`toggleFormat`: `formatSqlText` through the formatter engine, shown
//! instead of the statements until the text changes), Undo change, Redo change, Copy and Hide.

use crate::workspace::metrics::ds;
use std::sync::{Arc, Weak};
use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, AnyElement, ClipboardItem, Context, ElementId, FontWeight, Rgba, Task};

use super::save::prepare_on_runtime;
use super::save_options::build_save_options;
use crate::grid::compact::CompactResult;
use crate::grid::data_grid::DataGrid;
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::{icon, COPIED_TOAST_MS};
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// The refresh debounce (`setTimeout(.., 500)`, `DG:3721`).
pub const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(500);
/// `h-52`.
pub const PREVIEW_PANEL_HEIGHT: f32 = 208.;
/// `toast(t("toolbar.formatSqlFailed"), 3000)`.
const FORMAT_FAILED_TOAST_MS: u64 = 3_000;

/// `showSqlPreview`, `previewSqlText`, `isPreviewLoading` and the debounce timer.
#[derive(Default)]
pub struct PreviewState {
    pub(crate) open: bool,
    pub(crate) sql: String,
    pub(crate) loading: bool,
    /// Bumped by every schedule, open and close: an older answer is dropped.
    pub(crate) generation: u64,
    pub(crate) task: Option<Task<()>>,
    /// `isFormatted`, `formattedSql` and `formatting` (`SqlPreviewPanel.vue:33-35`).
    pub(crate) formatted: bool,
    pub(crate) formatted_sql: String,
    pub(crate) formatting: bool,
    pub(crate) format_task: Option<Task<()>>,
}

impl PreviewState {
    /// `previewSqlText` changes: a new text drops the formatted one (the `props.sql` watch,
    /// `SqlPreviewPanel.vue:105-114`); the same text keeps it.
    pub(crate) fn set_sql(&mut self, sql: String) {
        if self.sql != sql {
            self.formatted = false;
            self.formatted_sql.clear();
            self.formatting = false;
            self.format_task = None;
        }
        self.sql = sql;
    }

    /// `displaySql`.
    pub fn display_sql(&self) -> &str {
        if self.formatted && !self.formatted_sql.is_empty() {
            &self.formatted_sql
        } else {
            &self.sql
        }
    }
}

/// What a preview answer is: the statements, or the banner text (`saveError`).
type PreviewAnswer = Result<Vec<String>, Option<String>>;

impl DataGrid {
    /// `showSqlPreview`.
    pub fn preview_open(&self) -> bool {
        self.save.preview.open
    }

    /// `previewSqlText`.
    pub fn preview_sql(&self) -> &str {
        &self.save.preview.sql
    }

    /// `isPreviewLoading`.
    pub fn preview_loading(&self) -> bool {
        self.save.preview.loading
    }

    /// `previewSqlText` as shown: the formatted text while Format SQL is on.
    pub fn preview_display_sql(&self) -> &str {
        self.save.preview.display_sql()
    }

    /// Whether the Format SQL toggle is on (`isFormatted`).
    pub fn preview_formatted(&self) -> bool {
        self.save.preview.formatted
    }

    /// `toggleFormat` (`SqlPreviewPanel.vue:74-92`): off when on; otherwise `formatSqlText` with the
    /// editor's formatter settings and the connection's dialect, off the UI thread. A failure toasts
    /// `toolbar.formatSqlFailed` (3 s). A text that changed meanwhile drops the answer (Ruling R4).
    pub fn toggle_preview_format(&mut self, cx: &mut Context<Self>) {
        let preview = &mut self.save.preview;
        if preview.formatting || preview.sql.trim().is_empty() {
            return;
        }
        if preview.formatted {
            preview.formatted = false;
            cx.notify();
            return;
        }
        preview.formatting = true;
        let source = preview.sql.clone();
        let db_type = self.edit.target().and_then(|target| target.db_type);
        let dialect = crate::sql_format::dialect_for(db_type);
        let settings = crate::sql_format::editing::applied_settings(
            cx.try_global::<crate::settings::editor::EditorSettingsView>(),
        );
        let reply = crate::sql_format::format(source.clone(), dialect, settings);
        preview.format_task = Some(cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |grid, cx| {
                let preview = &mut grid.save.preview;
                if !preview.formatting || preview.sql != source {
                    return;
                }
                preview.formatting = false;
                preview.format_task = None;
                match result {
                    Ok(formatted) => {
                        preview.formatted_sql = formatted;
                        preview.formatted = true;
                    }
                    Err(_) => {
                        Toast::show(t(cx, "toolbar.formatSqlFailed"), Duration::from_millis(FORMAT_FAILED_TOAST_MS), cx)
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// `previewChanges` (`UE:2130-2155`) as a task: `None` without a save target (Vue: `[]`).
    fn preview_task(&mut self, cx: &mut Context<Self>) -> Option<(Weak<CompactResult>, Task<PreviewAnswer>)> {
        let target = self.edit.target()?.clone();
        if let Some(custom) = &target.custom {
            // `previewChanges`'s custom branch (`UE:2134-2137`): the handler's own statements.
            let task = self.custom_preview(&custom.handler, target.db_type, cx);
            return Some((Arc::downgrade(self.result()), task));
        }
        let options = build_save_options(
            &target.table_meta,
            target.db_type,
            target.identifier_quote.as_deref(),
            self.result(),
            target.source_columns.as_deref(),
            &self.pending(),
        );
        let db = target.db_type;
        let profile = target.driver_profile.clone();
        let task = cx.background_executor().spawn(async move {
            match prepare_on_runtime(options, profile).await {
                Ok(prepared) => match prepared.validation_error {
                    Some(error) => Err(Some(error)),
                    None => Ok(prepared.statements),
                },
                Err(error) => Err(Some(super::save::normalize_save_error(db, &error))),
            }
        });
        Some((Arc::downgrade(self.result()), task))
    }

    /// Runs a preview and applies it when it is still the newest; `open_when_statements` is
    /// `openSqlPreview` (opens only with statements), otherwise `refreshPreviewSql` (only while open).
    fn run_preview(&mut self, open_when_statements: bool, delay: Option<Duration>, cx: &mut Context<Self>) {
        self.save.preview.generation += 1;
        let generation = self.save.preview.generation;
        self.save.preview.task = Some(cx.spawn(async move |this, cx| {
            if let Some(delay) = delay {
                cx.background_executor().timer(delay).await;
            }
            let started = this
                .update(cx, |grid, cx| {
                    if generation != grid.save.preview.generation || (!open_when_statements && !grid.save.preview.open)
                    {
                        return None;
                    }
                    grid.save.preview.loading = true;
                    cx.notify();
                    grid.preview_task(cx)
                })
                .ok()
                .flatten();
            let answer = match started {
                Some((result, task)) => Some((result, task.await)),
                None => None,
            };
            let _ = this.update(cx, |grid, cx| {
                if generation != grid.save.preview.generation {
                    return;
                }
                grid.save.preview.loading = false;
                grid.save.preview.task = None;
                let Some((result, answer)) = answer else {
                    // No save target: `previewChanges` returns `[]`.
                    if open_when_statements {
                        grid.save.preview.set_sql(String::new());
                    }
                    cx.notify();
                    return;
                };
                if !grid.shows(&result) {
                    cx.notify();
                    return;
                }
                let statements = match answer {
                    Ok(statements) => statements,
                    Err(banner) => {
                        grid.set_save_error_message(banner, cx);
                        Vec::new()
                    }
                };
                if open_when_statements || grid.save.preview.open {
                    grid.save.preview.set_sql(statements.join("\n"));
                }
                if open_when_statements && !statements.is_empty() {
                    grid.save.preview.open = true;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// `openSqlPreview` (`DG:3729-3735`): the Preview button.
    pub fn open_sql_preview(&mut self, cx: &mut Context<Self>) {
        self.run_preview(true, None, cx);
    }

    /// `closeSqlPreview` (`DG:3737-3743`): the Hide button; a pending refresh is cancelled.
    pub fn close_sql_preview(&mut self, cx: &mut Context<Self>) {
        self.save.preview.open = false;
        self.save.preview.loading = false;
        self.save.preview.generation += 1;
        self.save.preview.task = None;
        cx.notify();
    }

    /// `schedulePreviewRefresh` (`DG:3712-3727`), on every pending change while the panel is open.
    pub(crate) fn schedule_preview_refresh(&mut self, cx: &mut Context<Self>) {
        if !self.save.preview.open {
            return;
        }
        if self.pending().is_empty() {
            // Keep the panel visible so undo / redo results show in it.
            self.save.preview.generation += 1;
            self.save.preview.task = None;
            self.save.preview.loading = false;
            self.save.preview.set_sql(String::new());
            cx.notify();
            return;
        }
        self.run_preview(false, Some(PREVIEW_DEBOUNCE), cx);
    }

    /// The panel (`h-52 shrink-0 border-t` around `SqlPreviewPanel`), when open.
    pub(crate) fn render_sql_preview(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.save.preview.open {
            return None;
        }
        let sql = self.save.preview.sql.clone();
        let has_sql = !sql.trim().is_empty();
        let (can_undo, can_redo) = {
            let pending = self.pending();
            (pending.can_undo(), pending.can_redo())
        };
        let muted = theme.muted_foreground;
        let amber = tailwind("amber-600");
        // `:class="isFormatted ? 'text-amber-600 bg-amber-500/10' : 'text-amber-600/60 hover:..'"`,
        // `:disabled="formatting || !hasSql"`.
        let formatted = self.save.preview.formatted;
        let can_format = !self.save.preview.formatting && has_sql;
        let format = header_button("grid-sql-preview-format", can_format, theme)
            .when(formatted, |button| button.bg(with_opacity(amber, 0.1)))
            .when(can_format, |button| button.on_click(cx.listener(|this, _, _, cx| this.toggle_preview_format(cx))))
            .child(icon(IconName::TextAlignStart, 14., if formatted { amber } else { with_opacity(amber, 0.6) }));
        let format = with_tooltip(format, true, t(cx, "toolbar.formatSql"));
        let undo = header_button("grid-sql-preview-undo", can_undo, theme)
            .when(can_undo, |button| {
                button.on_click(cx.listener(|this, _, _, cx| {
                    this.undo(cx);
                }))
            })
            .child(icon(IconName::Undo2, 14., with_opacity(muted, 0.6)));
        let undo = with_tooltip(undo, true, t(cx, "grid.undoChange"));
        let redo = header_button("grid-sql-preview-redo", can_redo, theme)
            .when(can_redo, |button| {
                button.on_click(cx.listener(|this, _, _, cx| {
                    this.redo(cx);
                }))
            })
            .child(icon(IconName::Redo2, 14., with_opacity(muted, 0.6)));
        let redo = with_tooltip(redo, true, t(cx, "grid.redoChange"));
        let shown = self.save.preview.display_sql().to_string();
        let copy_text = shown.clone();
        let copy = header_button("grid-sql-preview-copy", has_sql, theme)
            .when(has_sql, |button| {
                button.on_click(cx.listener(move |_, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                    Toast::show(t(cx, "grid.copied"), Duration::from_millis(COPIED_TOAST_MS), cx);
                }))
            })
            .child(icon(IconName::Copy, 14., with_opacity(muted, 0.6)));
        let copy = with_tooltip(copy, true, t(cx, "grid.copy"));
        let hide = header_button("grid-sql-preview-hide", true, theme)
            .on_click(cx.listener(|this, _, _, cx| this.close_sql_preview(cx)))
            .child(icon(IconName::ChevronDown, 14., with_opacity(muted, 0.6)));
        let hide = with_tooltip(hide, true, t(cx, "toolbar.hidePreviewSql"));

        let centered = |text: gpui_kit::SharedString| {
            div().size_full().flex().items_center().justify_center().text_size(ds(12.)).text_color(muted).child(text)
        };
        let content = if self.save.preview.loading {
            centered(t(cx, "common.loading")).into_any_element()
        } else if !has_sql {
            centered(t(cx, "grid.previewSqlEmpty")).into_any_element()
        } else {
            // Plain-text fallback of the panel (`<pre class="p-3 text-xs font-mono whitespace-pre-wrap">`);
            // the Shiki colours are a gap row (P2.8 highlighter).
            div()
                .id("grid-sql-preview-text")
                .debug_selector(|| "grid-sql-preview-text".into())
                .p_3()
                .text_size(ds(12.))
                .line_height(ds(19.5))
                .font_family("Menlo")
                .text_color(theme.foreground)
                .child(shown)
                .into_any_element()
        };
        Some(
            div()
                .id("grid-sql-preview")
                .debug_selector(|| "grid-sql-preview".into())
                .h(ds(PREVIEW_PANEL_HEIGHT))
                .flex_shrink_0()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    v_flex()
                        .size_full()
                        .bg(theme.background)
                        .border_t_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .h(ds(32.))
                                .flex_shrink_0()
                                .border_b_1()
                                .border_color(theme.border)
                                .bg(with_opacity(theme.muted, 0.3))
                                .px_2()
                                .gap_1()
                                .items_center()
                                .text_size(ds(12.))
                                .text_color(muted)
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(with_opacity(muted, 0.7))
                                        .child("SQL"),
                                )
                                .child(div().flex_1().min_w_0())
                                .child(format)
                                .child(undo)
                                .child(redo)
                                .child(copy)
                                .child(hide),
                        )
                        .child(
                            div().id("grid-sql-preview-scroll").flex_1().min_h_0().overflow_y_scroll().child(content),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// A `Button variant="ghost" size="icon" class="h-6 w-6"`; disabled at 50 % opacity.
fn header_button(id: &'static str, enabled: bool, theme: &DbxTheme) -> gpui_kit::Stateful<gpui_kit::Div> {
    let hover: Rgba = theme.accent;
    div()
        .id(ElementId::from(id))
        .debug_selector(move || id.to_owned())
        .size(ds(24.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(ds(6.))
        .when(enabled, |button| button.cursor_pointer().hover(move |style| style.bg(hover)))
        .when(!enabled, |button| button.opacity(0.5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_debounced_500ms_and_empty_text() {
        assert_eq!(PREVIEW_DEBOUNCE, Duration::from_millis(500));
        assert_eq!(PREVIEW_PANEL_HEIGHT, 208.);
        let state = PreviewState::default();
        assert!(!state.open && state.sql.is_empty() && !state.loading);
    }
}
