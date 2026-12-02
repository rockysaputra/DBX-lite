//! The SQL preview bar (`TSE:5164-5231`) and the preview pipeline it shows.
//!
//! [`StructureEditor::schedule_preview`] is `scheduleSqlPreviewRefresh` (`TSE:1632-1662`): the early
//! outs, the deferral while restored columns hydrate or secondary metadata loads, then the 300 ms
//! debounce ([`SQL_PREVIEW_DEBOUNCE_MS`]). [`StructureEditor::refresh_preview`] is
//! `refreshSqlPreview` (`TSE:1685-1772`) with its request-id staleness. The bar (R13) draws the
//! statements as one wrapped, selectable, highlighted `StyledText`; the error bar and the Apply row
//! are Task 2's.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Rope};
use gpui_kit::{
    div, prelude::*, relative, AnyElement, App, ClipboardItem, Context, FocusHandle, FontWeight, HighlightStyle,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, StyledText, Task,
    TextLayout, Window,
};
use serde_json::Value;

use super::state::{EditorState, PreviewState};
use super::surface::StructureEditor;
use super::tab_strip::{icon, icon_button, spinner, tool_button, ToolKind};
use crate::editor::themes::{EditorLook, ResolvedEditorTheme};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::settings::editor::EditorSettingsView;
use crate::settings::SettingsStore;
use crate::structure::capabilities::StructureCaps;
use crate::structure::concurrent::ConcurrentInputs;
use crate::structure::draft::StructureDraftState;
use crate::structure::grid_layout::STRUCTURE_SQL_PREVIEW_COLLAPSED_KEY;
use crate::structure::metadata::StructureTarget;
use crate::structure::mysql::supports_mysql_table_engine;
use crate::structure::persist::needs_column_draft_metadata_hydration;
use crate::structure::preview::{
    preview_sql_text, route, run_preview, DdlEdit, PreviewInput, PreviewRoute, StructureWarning,
};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;
use crate::workspace::title_bar::Toast;

/// `SQL_PREVIEW_DEBOUNCE_MS` (`TSE:133`).
pub const SQL_PREVIEW_DEBOUNCE_MS: u64 = 300;

/// `copy` toast duration (`useToast` default for `grid.copied`, brief: 2000 ms).
const COPY_TOAST: Duration = Duration::from_millis(2_000);
/// The failure toast of `copyPreviewSql` (`TSE:3656`).
const COPY_FAILED_TOAST: Duration = Duration::from_millis(5_000);

/// The bar's own UI state (collapse, debounce, highlight cache, text selection).
#[derive(Default)]
pub struct PreviewBarState {
    /// `sqlPreviewCollapsed`, read from the layout store on first use (`loadSqlPreviewCollapsed`).
    collapsed: Cell<Option<bool>>,
    /// `sqlPreviewDebounceTimer`.
    debounce: Option<Task<()>>,
    /// The highlight runs of the text last drawn, for the appearance they were computed with.
    runs: RefCell<Option<(String, bool, Vec<(Range<usize>, HighlightStyle)>)>>,
    /// The text layout of the last frame, to turn a pointer position into a byte index.
    layout: Rc<RefCell<Option<TextLayout>>>,
    /// The selection (`select-text`): anchor and head as byte offsets into the preview text.
    selection: Option<(usize, usize)>,
    dragging: bool,
    focus: Option<FocusHandle>,
}

/// An owned copy of what the preview reads, so a refresh can run after the editor moved on.
pub(super) struct PreviewParts {
    pub target: StructureTarget,
    pub state: StructureDraftState,
    pub caps: StructureCaps,
    pub show_extended_properties: bool,
    pub ddl: DdlEdit,
    pub concurrent: ConcurrentInputs,
    pub engine_supported: bool,
    pub engine_loading: bool,
    pub engine_load_error: bool,
    pub can_build_mysql_auto_increment: bool,
    pub table_collation: String,
    pub generate_sql_quote_identifiers: bool,
    pub hydrating: bool,
    pub secondary_loading: bool,
}

impl PreviewParts {
    pub(super) fn input(&self) -> PreviewInput<'_> {
        PreviewInput {
            target: &self.target,
            state: &self.state,
            caps: &self.caps,
            show_extended_properties: self.show_extended_properties,
            ddl: &self.ddl,
            concurrent: self.concurrent,
            engine: None,
            engine_supported: self.engine_supported,
            engine_loading: self.engine_loading,
            engine_load_error: self.engine_load_error,
            can_build_mysql_auto_increment: self.can_build_mysql_auto_increment,
            table_collation: Some(self.table_collation.as_str()),
            generate_sql_quote_identifiers: self.generate_sql_quote_identifiers,
            hydrating: self.hydrating,
            secondary_loading: self.secondary_loading,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------------------------

/// The Ready badge's condition (`TSE:5169`): not saving, with statements and no warning. While the
/// preview is pending or loading the badge keeps its place but is invisible.
pub fn show_ready_badge(state: &EditorState) -> bool {
    !state.saving && !state.preview.statements.is_empty() && state.preview.warnings.is_empty()
}

/// Copy SQL's enabled state (`TSE:5186`, `copyPreviewSql`): not pending or loading, and text that is
/// not blank.
pub fn copy_sql_enabled(state: &EditorState, text: &str) -> bool {
    !state.preview.pending && !state.preview.loading && !js_trim(text).is_empty()
}

/// `highlightedSql` (`TSE:140`, R13): the SQL highlight runs of `sql` for `theme`, as byte ranges.
pub fn highlight_sql(sql: &str, theme: &HighlightTheme) -> Vec<(Range<usize>, HighlightStyle)> {
    if sql.is_empty() {
        return Vec::new();
    }
    let mut highlighter = SyntaxHighlighter::new("sql");
    let rope = Rope::from(sql);
    highlighter.update(None, &rope, None);
    highlighter.styles(&(0..rope.len()), theme)
}

/// `runs` with `selection` painted over them: the runs are split at the selection's edges and the
/// selected parts get `background`; selected text without a run gets a run of its own.
pub fn with_selection(
    runs: &[(Range<usize>, HighlightStyle)],
    selection: Range<usize>,
    background: gpui_kit::Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if selection.is_empty() {
        return runs.to_vec();
    }
    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let push = |out: &mut Vec<(Range<usize>, HighlightStyle)>, range: Range<usize>, style: HighlightStyle, on: bool| {
        if range.start < range.end {
            let style = if on { HighlightStyle { background_color: Some(background), ..style } } else { style };
            out.push((range, style));
        }
    };
    let mut cursor = selection.start;
    for (range, style) in runs {
        // Selected text before this run that has no run of its own.
        push(&mut out, cursor.max(selection.start)..range.start.min(selection.end), HighlightStyle::default(), true);
        // The run, cut at the selection's edges.
        push(&mut out, range.start..range.end.min(selection.start), *style, false);
        push(&mut out, range.start.max(selection.start)..range.end.min(selection.end), *style, true);
        push(&mut out, range.start.max(selection.end)..range.end, *style, false);
        cursor = cursor.max(range.end);
    }
    push(&mut out, cursor.max(selection.start)..selection.end, HighlightStyle::default(), true);
    out
}

/// The warning text shown in the bar (`warnings` are keys or already translated text).
fn warning_text(warning: &StructureWarning, cx: &App) -> SharedString {
    match warning {
        StructureWarning::Key(key) => t(cx, key),
        StructureWarning::Text(text) => SharedString::from(text.clone()),
    }
}

// ---------------------------------------------------------------------------------------------
// The pipeline
// ---------------------------------------------------------------------------------------------

impl StructureEditor {
    /// The preview's inputs now (`structureChangeOptions` and the refs `refreshSqlPreview` reads).
    pub(super) fn preview_parts(&self, cx: &App) -> PreviewParts {
        let state = &self.state;
        let create_mode = self.ctx.create_mode();
        PreviewParts {
            target: self.ctx.target.clone(),
            state: state.draft.clone(),
            caps: self.ctx.caps,
            show_extended_properties: self.ctx.show_extended_properties,
            ddl: state.ddl.clone(),
            concurrent: state.concurrent_inputs(),
            engine_supported: supports_mysql_table_engine(&self.ctx.config),
            engine_loading: state.engine_loading,
            engine_load_error: state.engine_load_error,
            can_build_mysql_auto_increment: state.can_build_mysql_auto_increment,
            table_collation: state.table_collation.clone(),
            generate_sql_quote_identifiers: cx
                .try_global::<EditorSettingsView>()
                .is_none_or(|view| view.bool_or_default("generateSqlQuoteIdentifiers")),
            hydrating: state.hydrating || needs_column_draft_metadata_hydration(&state.draft.columns, create_mode),
            secondary_loading: state.secondary.any(),
        }
    }

    /// `scheduleSqlPreviewRefresh` (`TSE:1632-1662`): the pending timer is dropped and the request id
    /// bumped; nothing pending clears the preview; otherwise it is pending, waits while restored
    /// columns hydrate or (edit mode) secondary metadata loads, and refreshes 300 ms after the last
    /// change.
    pub fn schedule_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        self.preview_bar.debounce = None;
        self.preview_seq.bump();
        self.deferred_preview = false;
        let ddl_dirty = self.state.ddl.is_dirty();
        if !self.state.has_pending_changes(&self.ctx) && !ddl_dirty {
            self.set_preview(PreviewState::default());
            cx.notify();
            return;
        }
        self.state.preview.pending = true;
        if !ddl_dirty {
            let create_mode = self.ctx.create_mode();
            if self.state.hydrating || needs_column_draft_metadata_hydration(&self.state.draft.columns, create_mode) {
                cx.notify();
                return;
            }
            if !create_mode && self.state.secondary.any() {
                self.deferred_preview = true;
                cx.notify();
                return;
            }
        }
        self.preview_bar.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(SQL_PREVIEW_DEBOUNCE_MS)).await;
            let _ = this.update(cx, |this, cx| {
                this.preview_bar.debounce = None;
                this.refresh_preview_now(cx);
            });
        }));
        cx.notify();
    }

    /// `refreshSqlPreview` (`TSE:1685-1772`): the statements and warnings of the current draft, applied
    /// only while this request is the latest.
    #[allow(dead_code)]
    pub(super) fn refresh_preview(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_preview_now(cx);
    }

    /// Runs the refresh the debounce would run, now (test seam for the stale-result rule): the pending
    /// timer is dropped, as when it fires.
    #[doc(hidden)]
    pub fn refresh_preview_immediately(&mut self, cx: &mut Context<Self>) {
        self.preview_bar.debounce = None;
        self.refresh_preview_now(cx);
    }

    /// Replaces the preview. New statements drop the text selection, as `v-html` replacing the
    /// `<pre>` content drops the browser's: the offsets belong to the text they were made on.
    pub(super) fn set_preview(&mut self, preview: PreviewState) {
        if preview.statements != self.state.preview.statements {
            self.preview_bar.selection = None;
            self.preview_bar.dragging = false;
        }
        self.state.preview = preview;
    }

    fn refresh_preview_now(&mut self, cx: &mut Context<Self>) {
        let request_id = self.preview_seq.begin();
        let parts = self.preview_parts(cx);
        if route(&parts.input()) == PreviewRoute::Deferred {
            // Hydration or secondary metadata started inside the debounce: `finish_load` reschedules
            // once the load ends, failed or not (Vue's refresh never defers, `TSE:1685-1734`, so its
            // preview cannot stall).
            self.deferred_preview = true;
            cx.notify();
            return;
        }
        self.state.preview.loading = true;
        cx.notify();
        let (backend, seq) = (self.preview_backend.clone(), self.preview_seq.clone());
        cx.spawn(async move |this, cx| {
            let result = run_preview(&parts.input(), &*backend).await;
            let _ = this.update(cx, |this, cx| {
                if !seq.is_current(request_id) {
                    return;
                }
                this.set_preview(PreviewState {
                    statements: result.statements,
                    warnings: result.warnings,
                    sqlite_revision: result.sqlite_schema_revision,
                    pending: false,
                    loading: false,
                });
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ collapse and copy

    /// `sqlPreviewCollapsed` (`loadSqlPreviewCollapsed`, `TSE:689`, `=== "true"`). The store keeps
    /// the registered flag normalized (`true`); a row not yet normalized may still be `"true"`.
    pub fn preview_collapsed(&self, cx: &App) -> bool {
        if let Some(collapsed) = self.preview_bar.collapsed.get() {
            return collapsed;
        }
        let stored = cx
            .try_global::<SettingsStore>()
            .and_then(|store| store.raw(STRUCTURE_SQL_PREVIEW_COLLAPSED_KEY))
            .is_some_and(|value| value.as_bool() == Some(true) || value.as_str() == Some("true"));
        self.preview_bar.collapsed.set(Some(stored));
        stored
    }

    /// `toggleSqlPreviewCollapsed` (`TSE:3666`).
    pub fn toggle_preview_collapsed(&mut self, cx: &mut Context<Self>) {
        let collapsed = !self.preview_collapsed(cx);
        self.preview_bar.collapsed.set(Some(collapsed));
        if cx.has_global::<SettingsStore>() {
            let value = Value::String(collapsed.to_string());
            if let Err(error) = cx
                .update_global::<SettingsStore, _>(|store, _| store.set_raw(STRUCTURE_SQL_PREVIEW_COLLAPSED_KEY, value))
            {
                eprintln!("DBX_GPUI structure-preview: collapsed not stored: {error}");
            }
        }
        cx.notify();
    }

    /// The preview text (`previewSqlText`, `TSE:146`).
    pub fn preview_text(&self) -> String {
        preview_sql_text(&self.state.preview.statements, self.ctx.db())
    }

    /// `copyPreviewSql` (`TSE:3643-3652`): nothing while pending, loading or blank; the toast says
    /// `grid.copied`.
    pub fn copy_preview_sql(&mut self, cx: &mut Context<Self>) {
        let text = self.preview_text();
        if !copy_sql_enabled(&self.state, &text) {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let toast = if cx.read_from_clipboard().is_some() {
            (t(cx, "grid.copied"), COPY_TOAST)
        } else {
            (t_args(cx, "grid.copyFailed", &[("message", "clipboard unavailable")]), COPY_FAILED_TOAST)
        };
        Toast::show(toast.0, toast.1, cx);
    }

    /// The highlight runs of `text`, cached for the appearance they were computed for.
    fn preview_runs(&self, text: &str, cx: &App) -> Vec<(Range<usize>, HighlightStyle)> {
        let dark = DbxTheme::get(cx).dark;
        if let Some((cached, cached_dark, runs)) = &*self.preview_bar.runs.borrow() {
            if cached == text && *cached_dark == dark {
                return runs.clone();
            }
        }
        let look = cx.try_global::<EditorSettingsView>().map_or_else(EditorLook::defaults, EditorLook::from_settings);
        let theme = ResolvedEditorTheme::current(&look, None, cx);
        let runs = highlight_sql(text, theme.highlight.as_ref());
        *self.preview_bar.runs.borrow_mut() = Some((text.to_string(), dark, runs.clone()));
        runs
    }

    // ------------------------------------------------------------------ selection (`select-text`)

    /// The byte offset under `position` in the text drawn last frame.
    fn preview_index_at(&self, position: gpui_kit::Point<gpui_kit::Pixels>) -> Option<usize> {
        let layout = self.preview_bar.layout.borrow();
        let layout = layout.as_ref()?;
        Some(match layout.index_for_position(position) {
            Ok(index) | Err(index) => index,
        })
    }

    /// The selected text, if any.
    pub fn preview_selection(&self) -> Option<String> {
        let (anchor, head) = self.preview_bar.selection?;
        let text = self.preview_text();
        let (start, end) = (anchor.min(head), anchor.max(head).min(text.len()));
        (start < end && text.is_char_boundary(start) && text.is_char_boundary(end))
            .then(|| text[start..end].to_string())
    }

    /// Selects every character of the preview text.
    pub fn select_all_preview(&mut self, cx: &mut Context<Self>) {
        let len = self.preview_text().len();
        self.preview_bar.selection = (len > 0).then_some((0, len));
        cx.notify();
    }

    fn preview_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left {
            return;
        }
        if let Some(focus) = &self.preview_bar.focus {
            window.focus(focus, cx);
        }
        let Some(index) = self.preview_index_at(event.position) else { return };
        if event.click_count >= 2 {
            self.select_all_preview(cx);
            return;
        }
        self.preview_bar.selection = Some((index, index));
        self.preview_bar.dragging = true;
        cx.notify();
    }

    fn preview_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.preview_bar.dragging || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let Some(index) = self.preview_index_at(event.position) else { return };
        if let Some((anchor, _)) = self.preview_bar.selection {
            self.preview_bar.selection = Some((anchor, index));
            cx.notify();
        }
    }

    fn preview_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.preview_bar.dragging {
            self.preview_bar.dragging = false;
            cx.notify();
        }
    }

    /// Mod+C copies the selection, Mod+A selects the whole preview.
    fn preview_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let keystroke = &event.keystroke;
        if !keystroke.modifiers.secondary(cx) || keystroke.modifiers.shift || keystroke.modifiers.alt {
            return false;
        }
        match keystroke.key.as_str() {
            "c" => match self.preview_selection() {
                Some(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    true
                }
                None => false,
            },
            "a" => {
                self.select_all_preview(cx);
                true
            }
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The bar
// ---------------------------------------------------------------------------------------------

/// Tailwind v4 `yellow-300` / `yellow-700` (the sidebar palette table only has `500`).
fn yellow_300() -> gpui_kit::Rgba {
    gpui_kit::rgb(0xffdf20)
}

fn yellow_700() -> gpui_kit::Rgba {
    gpui_kit::rgb(0xa65f00)
}

impl StructureEditor {
    /// The SQL preview bar (`TSE:5164-5218`), in the shell's `preview bar` slot: collapsed it is the
    /// header only; expanded it is `h-[28%] min-h-40 max-h-64` with the notices, the warnings and the
    /// statements.
    pub(super) fn render_preview_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let theme = DbxTheme::get(cx);
        let m = self.density_metrics();
        let collapsed = self.preview_collapsed(cx);
        if self.preview_bar.focus.is_none() {
            self.preview_bar.focus = Some(cx.focus_handle());
        }
        let state = &self.state;
        let busy = state.preview.pending || state.preview.loading;
        let text = self.preview_text();
        let count = state.preview.statements.len();
        let ready = show_ready_badge(state);
        let copy_disabled = !copy_sql_enabled(state, &text);

        // The header (`flex shrink-0 items-center justify-between border-b px-cell-px py-header-py
        // text-[font] font-medium`).
        let ready_badge = div()
            .id("structure-preview-ready")
            .debug_selector(|| "structure-preview-ready".into())
            .h(ds(16.))
            .px(ds(4.))
            .gap(ds(4.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(theme.border)
            .text_size(ds(10.))
            .text_color(theme.foreground)
            .when(busy, |badge| badge.invisible())
            .child(icon(IconName::Check, 12., theme.foreground))
            .child(t(cx, "structureEditor.ready"));
        let title = h_flex()
            .gap(ds(6.))
            .items_center()
            .child(t(cx, "structureEditor.sqlPreview"))
            .when(ready, |row| row.child(ready_badge));
        let collapse_label =
            t(cx, if collapsed { "structureEditor.expandSqlPreview" } else { "structureEditor.collapseSqlPreview" });
        let collapse = icon_button(
            "structure-preview-collapse",
            false,
            m,
            &theme,
            cx.listener(|this, _, _, cx| this.toggle_preview_collapsed(cx)),
        )
        .tooltip({
            let label = collapse_label.clone();
            move |window, cx| Tooltip::new(label.clone()).build(window, cx)
        })
        .child(icon(
            if collapsed { IconName::ChevronUp } else { IconName::ChevronDown },
            m.icon_size,
            theme.foreground,
        ));
        let copy = tool_button(
            "structure-copy-sql",
            ToolKind::Ghost,
            copy_disabled,
            m,
            &theme,
            cx.listener(|this, _, _, cx| this.copy_preview_sql(cx)),
        )
        .child(icon(IconName::Copy, m.icon_size, theme.foreground).mr(ds(4.)))
        .child(t(cx, "structureEditor.copySql"));
        let count_badge = h_flex()
            .id("structure-preview-count")
            .debug_selector(|| "structure-preview-count".into())
            .h(ds(20.))
            .min_w(ds(24.))
            .px(ds(8.))
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(theme.secondary)
            .text_color(theme.secondary_foreground)
            .text_size(ds(12.))
            .font_weight(FontWeight::MEDIUM)
            .child(if busy && count == 0 {
                spinner("structure-preview-count-spinner", 12., theme.secondary_foreground).into_any_element()
            } else {
                SharedString::from(count.to_string()).into_any_element()
            });
        let header = h_flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .px(ds(m.cell_padding_x))
            .py(ds(m.header_padding_y))
            .text_size(ds(m.font_size))
            .font_weight(FontWeight::MEDIUM)
            .child(title)
            .child(h_flex().gap(ds(6.)).items_center().child(collapse).child(copy).child(count_badge));

        let body = (!collapsed).then(|| self.render_preview_body(&theme, text, busy, cx));
        v_flex()
            .id("structure-preview")
            .debug_selector(|| "structure-preview".into())
            .min_w_0()
            .flex_shrink_0()
            .overflow_hidden()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .when(!collapsed, |bar| bar.h(relative(0.28)).min_h(ds(160.)).max_h(ds(256.)))
            .child(header)
            .children(body)
            .into_any_element()
    }

    /// `min-h-0 flex-1 overflow-auto p-2.5`: the notices, the warnings and the statements, or the
    /// spinner, or `noChanges`.
    fn render_preview_body(
        &mut self,
        theme: &DbxTheme,
        text: String,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.density_metrics();
        let notice = |id: &'static str, key: &'static str| {
            h_flex()
                .id(id)
                .debug_selector(move || id.to_string())
                .mb(ds(8.))
                .gap(ds(6.))
                .items_start()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(with_opacity(theme.primary, 0.4))
                .bg(with_opacity(theme.primary, 0.1))
                .px(ds(m.cell_padding_x))
                .py(ds(m.cell_padding_y))
                .text_size(ds(m.font_size))
                .text_color(theme.primary)
                .child(icon(IconName::Info, m.icon_size, theme.primary).mt(ds(2.)))
                .child(t(cx, key))
        };
        let warning_color = if theme.dark { yellow_300() } else { yellow_700() };
        let mut body = v_flex()
            .id("structure-preview-body")
            .debug_selector(|| "structure-preview-body".into())
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .p(ds(10.));
        if self.state.ddl.is_dirty() {
            body = body.child(notice("structure-preview-ddl-notice", "structureEditor.ddlEditNotice"));
        }
        // `v-if="hasSqliteTypeChange"` (`TSE:5200-5203`, Task 8).
        if self.shows_sqlite_rebuild_notice() {
            body = body.child(notice("structure-preview-sqlite-notice", "structureEditor.sqliteRebuildNotice"));
        }
        if !self.state.preview.warnings.is_empty() {
            let mut warnings = v_flex().id("structure-preview-warnings").mb(ds(8.)).gap(ds(4.));
            for (index, warning) in self.state.preview.warnings.iter().enumerate() {
                warnings = warnings.child(
                    h_flex()
                        .id(("structure-preview-warning", index))
                        .debug_selector(move || format!("structure-preview-warning-{index}"))
                        .gap(ds(6.))
                        .items_start()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(with_opacity(yellow_300(), 0.4))
                        .bg(with_opacity(tailwind_yellow_500(), 0.1))
                        .px(ds(m.cell_padding_x))
                        .py(ds(m.cell_padding_y))
                        .text_size(ds(m.font_size))
                        .text_color(warning_color)
                        .child(icon(IconName::TriangleAlert, m.icon_size, warning_color).mt(ds(2.)))
                        .child(warning_text(warning, cx)),
                );
            }
            body = body.child(warnings);
        }
        if !self.state.preview.statements.is_empty() {
            body = body.child(self.render_statements(theme, text, cx));
        } else if busy {
            body = body.child(h_flex().size_full().items_center().justify_center().child(spinner(
                "structure-preview-spinner",
                16.,
                theme.muted_foreground,
            )));
        } else {
            body = body.child(
                h_flex()
                    .id("structure-preview-empty")
                    .debug_selector(|| "structure-preview-empty".into())
                    .size_full()
                    .items_center()
                    .justify_center()
                    .text_size(ds(m.font_size))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "structureEditor.noChanges")),
            );
        }
        body.into_any_element()
    }

    /// `<pre class="select-text whitespace-pre-wrap break-words rounded-md bg-muted/40 p-2.5 font-mono
    /// text-[calc(font+1px)] leading-5">` (R13).
    fn render_statements(&mut self, theme: &DbxTheme, text: String, cx: &mut Context<Self>) -> AnyElement {
        let m = self.density_metrics();
        let runs = self.preview_runs(&text, cx);
        let selection = self.preview_bar.selection.map(|(a, b)| a.min(b)..a.max(b).min(text.len()));
        let runs = match selection {
            Some(range) if !range.is_empty() => {
                let background = with_opacity(theme.primary, 0.3);
                with_selection(&runs, range, background.into())
            }
            _ => runs,
        };
        let styled = StyledText::new(SharedString::from(text)).with_highlights(runs);
        *self.preview_bar.layout.borrow_mut() = Some(styled.layout().clone());
        let focus = self.preview_bar.focus.clone().unwrap_or_else(|| cx.focus_handle());
        let mono = cx.theme().mono_font_family.clone();
        div()
            .id("structure-preview-sql")
            .debug_selector(|| "structure-preview-sql".into())
            .track_focus(&focus)
            .w_full()
            .rounded(theme.radius_md)
            .bg(with_opacity(theme.muted, 0.4))
            .p(ds(10.))
            .font_family(mono)
            .text_size(ds(m.font_size + 1.))
            .line_height(ds(20.))
            .text_color(theme.foreground)
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.preview_mouse_down(event, window, cx)),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| this.preview_mouse_move(event, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.preview_mouse_up(event, window, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.preview_mouse_up(event, window, cx)),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.preview_key_down(event, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(styled)
            .into_any_element()
    }
}

/// Tailwind v4 `yellow-500` for the warning wash.
fn tailwind_yellow_500() -> gpui_kit::Rgba {
    crate::theme::tailwind("yellow-500")
}

// ---------------------------------------------------------------------------------------------
// The error bar and the Apply row (Task 2)
// ---------------------------------------------------------------------------------------------

impl StructureEditor {
    /// The error bar (`TSE:5221-5223`): `shrink-0 rounded-md border border-destructive/30
    /// bg-destructive/10 px-[cell-px] py-[header-py] text-[font] text-destructive`, shown while
    /// `errorMessage` is set.
    pub(super) fn render_error_bar(&mut self, theme: &DbxTheme, _cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.state.error_message.is_empty() {
            return None;
        }
        let m = self.density_metrics();
        Some(
            div()
                .id("structure-error-bar")
                .debug_selector(|| "structure-error-bar".into())
                .flex_shrink_0()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(with_opacity(theme.destructive, 0.3))
                .bg(with_opacity(theme.destructive, 0.1))
                .px(ds(m.cell_padding_x))
                .py(ds(m.header_padding_y))
                .text_size(ds(m.font_size))
                .text_color(theme.destructive)
                .child(SharedString::from(self.state.error_message.clone()))
                .into_any_element(),
        )
    }

    /// The Apply row (`TSE:5225-5231`): right-aligned, the primary button with the `Loader2` while
    /// `saving`, else `Save`, disabled unless `canApply`.
    pub(super) fn render_apply_row(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let m = self.density_metrics();
        let disabled = !self.can_apply();
        let mark = if self.state.saving {
            div()
                .mr(ds(6.))
                .child(spinner("structure-apply-spinner", m.icon_size, theme.primary_foreground))
                .into_any_element()
        } else {
            div().mr(ds(6.)).child(icon(IconName::Save, m.icon_size, theme.primary_foreground)).into_any_element()
        };
        let label = t(cx, "structureEditor.apply");
        h_flex()
            .flex_shrink_0()
            .items_center()
            .justify_end()
            .gap(ds(8.))
            .child(
                tool_button(
                    "structure-apply",
                    ToolKind::Primary,
                    disabled,
                    m,
                    theme,
                    cx.listener(|this, _, window, cx| this.apply_changes(window, cx).detach()),
                )
                .child(mark)
                .child(label),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Hsla;

    use super::*;

    fn style(r: f32) -> HighlightStyle {
        HighlightStyle { color: Some(Hsla { h: r, s: 1., l: 0.5, a: 1. }), ..HighlightStyle::default() }
    }

    fn bg() -> Hsla {
        Hsla { h: 0.6, s: 1., l: 0.5, a: 0.3 }
    }

    fn covered(runs: &[(Range<usize>, HighlightStyle)]) -> Vec<(Range<usize>, bool)> {
        runs.iter().map(|(range, style)| (range.clone(), style.background_color.is_some())).collect()
    }

    /// `highlightedSql` (`TSE:140`): keywords get a colour, and an empty text no runs.
    #[test]
    fn highlight_colours_keywords() {
        let theme = HighlightTheme::default_dark();
        let runs = highlight_sql("ALTER TABLE users ADD COLUMN id int", theme.as_ref());
        assert!(
            runs.iter().any(|(range, style)| range.start == 0 && style.color.is_some()),
            "`ALTER` should be coloured, got {runs:?}"
        );
        assert!(highlight_sql("", theme.as_ref()).is_empty());
    }

    #[test]
    fn selection_splits_runs_and_fills_gaps() {
        let runs = [(0..5, style(0.1)), (8..12, style(0.2))];
        // Inside one run.
        let out = with_selection(&runs, 1..3, bg());
        assert_eq!(covered(&out), [(0..1, false), (1..3, true), (3..5, false), (8..12, false)]);
        // Across the gap: the gap (5..8) gets a run of its own.
        let out = with_selection(&runs, 3..10, bg());
        assert_eq!(covered(&out), [(0..3, false), (3..5, true), (5..8, true), (8..10, true), (10..12, false)]);
        // No selection leaves the runs alone, and a selection past the last run is painted too.
        assert_eq!(with_selection(&runs, 4..4, bg()), runs.to_vec());
        let out = with_selection(&runs, 10..15, bg());
        assert_eq!(covered(&out), [(0..5, false), (8..10, false), (10..12, true), (12..15, true)]);
    }

    /// `TSE:5169` and `:5186`.
    #[test]
    fn ready_badge_and_copy_follow_the_preview_state() {
        let mut state = EditorState::new(false);
        assert!(!show_ready_badge(&state));
        assert!(!copy_sql_enabled(&state, ""));
        state.preview.statements = vec!["ALTER TABLE t ADD c int".into()];
        assert!(show_ready_badge(&state));
        assert!(copy_sql_enabled(&state, "ALTER TABLE t ADD c int"));
        assert!(!copy_sql_enabled(&state, "  \n"), "blank text copies nothing");
        state.preview.pending = true;
        assert!(show_ready_badge(&state), "pending only hides the badge");
        assert!(!copy_sql_enabled(&state, "x"));
        state.preview.pending = false;
        state.preview.loading = true;
        assert!(!copy_sql_enabled(&state, "x"));
        state.preview.loading = false;
        state.saving = true;
        assert!(!show_ready_badge(&state));
        state.saving = false;
        state.preview.warnings = vec![StructureWarning::Text("careful".into())];
        assert!(!show_ready_badge(&state));
    }

    #[test]
    fn debounce_matches_vue() {
        assert_eq!(SQL_PREVIEW_DEBOUNCE_MS, 300);
    }
}
