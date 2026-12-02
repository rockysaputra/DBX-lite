//! The statement UI of the query editor (P2.8 Task 8):
//!
//! - **Run buttons** in the run-statement gutter (`QE:6114-6153`, `createRunStatementButtonDom`,
//!   `editorThemes.ts:21`): a 28 px strip before the line numbers, a play button on every line an
//!   executable statement starts on (`executableStatementRangeStartingAt`), when
//!   `showStatementRunButtons` is on and the execution controls are shown. A click runs that
//!   statement ([`RunStatementRequest`]), whatever the execute mode.
//! - **Current statement frame** (`QE:6331-6367`, `codemirrorCurrentStatementFrameLayer.ts`): one
//!   green rectangle around the statement at the caret, with `showCurrentStatementFrame` and no
//!   selection.
//! - **Range highlights**: the execution-target picker's preview (`cm-db-execution-preview`) and the
//!   result-source range of `previewStatementRange` / `focusStatementRange` (`QE:1082-1116`,
//!   `cm-db-result-source-highlight`). Both clear on the next edit or selection change.
//!
//! The statement ranges are split on the background executor after each edit and kept by text
//! generation (Ruling R4: a stale split never lands).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::input::{RangeDecoration, RangeDecorationCollection, RangeDecorationStyle};
use gpui_kit::component::RopeExt;
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, svg, AnyElement, App, Bounds, Context, EntityInputHandler, Focusable,
    Hsla, MouseButton, Pixels, Task, Window,
};

use super::SqlEditor;
use crate::icons::IconName;
use crate::query::rules::{self, js_trim, StatementRange};
use crate::settings::editor::EditorSettingsView;
use crate::workspace::metrics::{ds, ds_px};

/// `.cm-run-statement-gutter { min-width: 28px }`.
pub const RUN_GUTTER_WIDTH: f32 = 28.;
/// `FRAME_INSET_PX`.
pub const FRAME_INSET: f32 = 2.;
/// `MAX_FRAME_STATEMENT_LINES`.
pub const MAX_FRAME_STATEMENT_LINES: usize = 500;

/// A gutter play button was clicked: run this statement (`executeSqlStatementFromGutter`). `from`
/// / `to` are byte offsets of the editor text, `sql` the statement text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunStatementRequest {
    pub sql: String,
    pub from: usize,
    pub to: usize,
}

impl gpui_kit::EventEmitter<RunStatementRequest> for SqlEditor {}

/// `ExecutableStatementRangeCache`: the executable ranges, by start and by the line they start on.
#[derive(Debug, Clone, Default)]
pub struct RangeIndex {
    pub ranges: Vec<StatementRange>,
    by_start: HashMap<usize, usize>,
    by_line_start: HashMap<usize, usize>,
}

fn line_start(text: &str, pos: usize) -> usize {
    text[..pos.min(text.len())].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    text[pos..].find('\n').map_or(text.len(), |i| pos + i)
}

/// `executableStartAfterLeadingDirective`: where the executable text of a range that opens with an
/// optimizer / proxy directive starts.
fn executable_start_after_leading_directive(range: &StatementRange, db: Option<&str>) -> Option<usize> {
    let text = range.sql.as_str();
    let directive = text.starts_with("/*+")
        || text.starts_with("/*@")
        || text.starts_with("/*&")
        || (db == Some("mysql") && text.starts_with("/*proxy*/"));
    if !directive {
        return None;
    }
    let mut offset = 0;
    while offset < text.len() {
        let rest = &text[offset..];
        let trimmed = rest.trim_start_matches(|ch: char| (ch as u32) <= 0xFFFF && rules::is_js_ws(ch as u32 as u16));
        offset += rest.len() - trimmed.len();
        let rest = &text[offset..];
        if rest.starts_with("/*") {
            let close = rest[2..].find("*/")?;
            offset += 2 + close + 2;
            continue;
        }
        if rest.starts_with("--") {
            let newline = rest[2..].find('\n')?;
            offset += 2 + newline + 1;
            continue;
        }
        if db != Some("sqlserver") && rest.starts_with('#') && !rest.starts_with("#{") {
            let newline = rest[1..].find('\n')?;
            offset += 1 + newline + 1;
            continue;
        }
        return (offset < text.len()).then_some(range.from + offset);
    }
    None
}

/// `executableStatementRangeCacheForDoc`.
pub fn statement_range_index(text: &str, db: Option<DatabaseType>) -> RangeIndex {
    let ranges = rules::executable_statement_ranges(text, db);
    let name = db.map(DatabaseType::as_str);
    let mut by_start = HashMap::new();
    let mut by_line_start = HashMap::new();
    for (index, range) in ranges.iter().enumerate() {
        by_start.insert(range.from, index);
        let line = line_start(text, range.from);
        if js_trim(&text[line..range.from]).is_empty() {
            by_line_start.insert(line, index);
        }
        if let Some(start) = executable_start_after_leading_directive(range, name) {
            by_line_start.insert(line_start(text, start), index);
        }
    }
    RangeIndex { ranges, by_start, by_line_start }
}

impl RangeIndex {
    /// `executableStatementRangeStartingAt(cache, lineFrom)`.
    pub fn starting_at(&self, line_from: usize) -> Option<&StatementRange> {
        self.by_start.get(&line_from).or_else(|| self.by_line_start.get(&line_from)).map(|&i| &self.ranges[i])
    }

    /// `executableStatementRangeAtCursor(cache, cursorPos)`.
    pub fn at_cursor(&self, text: &str, cursor: usize) -> Option<&StatementRange> {
        let pos = cursor.min(text.len());
        let (from, to) = (line_start(text, pos), line_end(text, pos));
        let line = &text[from..to];
        let trimmed = js_trim(line);
        let content_start = from + (line.len() - line.trim_start().len());
        let hash_comment = trimmed.starts_with('#') && !text[content_start..].starts_with("#{");
        if trimmed.is_empty()
            || trimmed.starts_with("--")
            || hash_comment
            || cursor_on_leading_block_comment(line, pos - from)
        {
            return None;
        }
        for (index, range) in self.ranges.iter().enumerate() {
            if pos >= range.from && pos <= range.to {
                return Some(range);
            }
            if pos < range.from && range.from <= to && js_trim(&text[pos..range.from]).is_empty() {
                return Some(range);
            }
            let next = self.ranges.get(index + 1);
            if pos > range.to && next.is_none_or(|next| pos < next.from) {
                if cursor_belongs_to_trailing_delimiter(text, range.to, pos) {
                    return Some(range);
                }
                if range.to >= from && range.to <= to {
                    return Some(range);
                }
            }
        }
        None
    }
}

fn cursor_on_leading_block_comment(line: &str, offset: usize) -> bool {
    let Some(start) = line.find(|ch: char| !ch.is_whitespace()) else { return false };
    if !line[start..].starts_with("/*") {
        return false;
    }
    let Some(end) = line[start + 2..].find("*/").map(|i| start + 2 + i) else { return true };
    if line[end + 2..].trim().is_empty() {
        return true;
    }
    offset <= end + 2
}

/// `trailingStatementDelimiterPosition`.
pub fn trailing_delimiter_position(text: &str, range_to: usize) -> Option<usize> {
    let mut breaks = 0;
    for (offset, ch) in text[range_to.min(text.len())..].char_indices() {
        if !ch.is_whitespace() {
            return (ch == ';').then_some(range_to + offset);
        }
        if ch == '\n' {
            breaks += 1;
            if breaks > 1 {
                return None;
            }
        }
    }
    None
}

/// `cursorBelongsToTrailingStatementDelimiter`.
fn cursor_belongs_to_trailing_delimiter(text: &str, range_to: usize, cursor: usize) -> bool {
    if cursor < range_to {
        return false;
    }
    let Some(delimiter) = trailing_delimiter_position(text, range_to) else { return false };
    if cursor <= delimiter + 1 {
        return true;
    }
    trailing_gap_is_whitespace_or_comment(&text[delimiter + 1..cursor.min(text.len())])
}

fn trailing_gap_is_whitespace_or_comment(gap: &str) -> bool {
    let bytes = gap.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let (ch, next) = (bytes[i], bytes.get(i + 1).copied().unwrap_or(0));
        match ch {
            b' ' | b'\t' | b'\r' => i += 1,
            b'\n' => return false,
            b'-' if next == b'-' => return true,
            b'/' if next == b'/' => return true,
            b'#' if next != b'{' => return true,
            b'/' if next == b'*' => match gap[i + 2..].find("*/") {
                None => return true,
                Some(close) => i += 2 + close + 2,
            },
            _ => return false,
        }
    }
    true
}

/// `currentStatementFrameRangeTo`: the frame ends after a trailing `;` of the statement.
pub fn frame_range_to(text: &str, range: &StatementRange) -> usize {
    trailing_delimiter_position(text, range.to).map_or(range.to, |delimiter| delimiter + 1)
}

/// The frame's statement for the caret (`currentStatementFrameExtension`'s resolver, without the
/// setting and selection checks): the executable range at the caret, else the ranges overlapping
/// the caret's line merged together.
pub fn frame_range(text: &str, index: &RangeIndex, cursor: usize, db: Option<DatabaseType>) -> Option<Range<usize>> {
    let name = db.map(DatabaseType::as_str);
    let at_cursor = (rules::supports_execution_target_picker(db) || name == Some("mongodb"))
        .then(|| index.at_cursor(text, cursor).cloned())
        .flatten();
    let range = match at_cursor {
        Some(range) => range,
        None => {
            let line = line_start(text, cursor.min(text.len()));
            let (mut from, mut to) = (line, line);
            let mut changed = true;
            while changed {
                changed = false;
                for cached in &index.ranges {
                    if cached.from <= to && cached.to >= from {
                        let (next_from, next_to) = (from.min(cached.from), to.max(cached.to));
                        if (next_from, next_to) != (from, to) {
                            (from, to) = (next_from, next_to);
                            changed = true;
                        }
                    }
                }
            }
            if to <= from {
                return None;
            }
            StatementRange { sql: text[from..to].to_string(), from, to, hit_from: from }
        }
    };
    Some(range.from..frame_range_to(text, &range))
}

/// One highlighted range and the selection it was set with (it clears when the selection moves).
struct Marked {
    range: Range<usize>,
    selection: Range<usize>,
    text_len: usize,
    collection: RangeDecorationCollection,
}

/// What the editor keeps for the statement UI.
#[derive(Default)]
pub(super) struct StatementUi {
    /// Bumped by every edit; a background split for another generation is dropped.
    generation: u64,
    index: Option<(u64, Arc<RangeIndex>)>,
    split_task: Option<Task<()>>,
    /// The run-statement gutter strip (an empty collection keeps it reserved).
    gutter: Option<gpui_kit::component::input::GutterDecorationCollection>,
    result_source: Option<Marked>,
    execution_preview: Option<Marked>,
    /// `props.hideExecutionControls`.
    pub(super) hide_execution_controls: bool,
}

fn setting(cx: &App, key: &str) -> bool {
    cx.try_global::<EditorSettingsView>().is_none_or(|view| view.bool_or_default(key))
}

impl SqlEditor {
    /// Reserves the run-statement gutter (`.cm-run-statement-gutter`, 28 px before the numbers).
    pub(super) fn install_statement_gutter(&mut self, cx: &mut Context<Self>) {
        if self.statement_ui.gutter.is_some() {
            return;
        }
        let collection = self.input.update(cx, |input, cx| {
            input.set_gutter_decorations_width(ds_px_cx(RUN_GUTTER_WIDTH, cx), cx);
            input.create_gutter_decorations_collection(Vec::new(), cx)
        });
        self.statement_ui.gutter = Some(collection);
        self.schedule_statement_split(cx);
    }

    /// `props.hideExecutionControls`: no run buttons (the frame stays).
    pub fn set_hide_execution_controls(&mut self, hide: bool, cx: &mut Context<Self>) {
        self.statement_ui.hide_execution_controls = hide;
        cx.notify();
    }

    /// The text changed: the ranges are split again and the range highlights clear.
    pub(super) fn statement_ui_text_changed(&mut self, cx: &mut Context<Self>) {
        self.clear_marked(true, cx);
        self.schedule_statement_split(cx);
    }

    /// The caret or selection moved: the range highlights clear (`transaction.selection`).
    pub(super) fn statement_ui_input_notified(&mut self, cx: &mut Context<Self>) {
        let (selection, len) = {
            let input = self.input.read(cx);
            (input.selected_range(), input.text().len())
        };
        let stale = |marked: &Option<Marked>| {
            marked.as_ref().is_some_and(|marked| marked.selection != selection || marked.text_len != len)
        };
        if stale(&self.statement_ui.result_source) {
            if let Some(marked) = self.statement_ui.result_source.take() {
                marked.collection.dispose(cx);
            }
        }
        if stale(&self.statement_ui.execution_preview) {
            if let Some(marked) = self.statement_ui.execution_preview.take() {
                marked.collection.dispose(cx);
            }
        }
        if self.statement_ui.index.as_ref().is_some_and(|(generation, _)| *generation != self.statement_ui.generation)
            || self.statement_ui.index.is_none() && self.statement_ui.split_task.is_none()
        {
            self.schedule_statement_split(cx);
        }
        cx.notify();
    }

    fn clear_marked(&mut self, preview_too: bool, cx: &mut Context<Self>) {
        if let Some(marked) = self.statement_ui.result_source.take() {
            marked.collection.dispose(cx);
        }
        if preview_too {
            if let Some(marked) = self.statement_ui.execution_preview.take() {
                marked.collection.dispose(cx);
            }
        }
    }

    pub(super) fn schedule_statement_split(&mut self, cx: &mut Context<Self>) {
        self.statement_ui.generation += 1;
        let generation = self.statement_ui.generation;
        let text = self.text(cx);
        let db = self.database_type;
        self.statement_ui.split_task = Some(cx.spawn(async move |this, cx| {
            let index = cx.background_executor().spawn(async move { statement_range_index(&text, db) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.statement_ui.generation != generation {
                    return;
                }
                this.statement_ui.index = Some((generation, Arc::new(index)));
                this.statement_ui.split_task = None;
                cx.notify();
            });
        }));
    }

    /// The split of the current text, when it has landed.
    pub fn statement_ranges(&self) -> Option<Arc<RangeIndex>> {
        self.statement_ui
            .index
            .as_ref()
            .filter(|(generation, _)| *generation == self.statement_ui.generation)
            .map(|(_, index)| index.clone())
    }

    fn mark(&mut self, range: Range<usize>, color: Hsla, cx: &mut Context<Self>) -> Marked {
        let decoration = RangeDecoration::new(range.clone()).with_style(RangeDecorationStyle::Fill).with_color(color);
        let collection =
            self.input.update(cx, |input, cx| input.create_range_decorations_collection(vec![decoration], cx));
        let input = self.input.read(cx);
        Marked { range, selection: input.selected_range(), text_len: input.text().len(), collection }
    }

    /// `.cm-db-result-source-highlight` (`--dbx-editor-selection-background`, else purple 20 %).
    fn result_source_color(&self) -> Hsla {
        self.theme_cache.as_ref().map_or_else(|| gpui_kit::rgba(0x7e22ce33).into(), |theme| theme.chrome.selection)
    }

    /// `.cm-db-execution-preview` (`--dbx-editor-selection-background`, else blue 35 %).
    fn execution_preview_color(&self) -> Hsla {
        self.theme_cache.as_ref().map_or_else(|| gpui_kit::rgba(0x3b82f659).into(), |theme| theme.chrome.selection)
    }

    /// `previewStatementRange` (`focus` false: caret at the start, the range highlighted) and
    /// `focusStatementRange` (`focus` true: the range selected and the editor focused). `None` or an
    /// empty range clears the highlight.
    pub fn preview_statement_range(
        &mut self,
        range: Option<Range<usize>>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_marked(false, cx);
        let len = self.input.read(cx).text().len();
        let Some(range) = range else { return };
        let from = range.start.min(len);
        let to = range.end.min(len).max(from);
        if from == to {
            return;
        }
        // Move the caret first: the highlight is set with the new selection.
        self.input.update(cx, |input, cx| {
            input.set_selected_range(if focus { from..to } else { from..from }, cx);
        });
        let color = self.result_source_color();
        let marked = self.mark(from..to, color, cx);
        self.statement_ui.result_source = Some(marked);
        if focus {
            let handle = self.input.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// The range of the last `previewStatementRange` still shown.
    pub fn result_source_range(&self) -> Option<Range<usize>> {
        self.statement_ui.result_source.as_ref().map(|marked| marked.range.clone())
    }

    /// `setPreviewRange`: the picker's candidate preview (`None` clears it).
    pub fn set_execution_preview_range(&mut self, range: Option<Range<usize>>, cx: &mut Context<Self>) {
        if let Some(marked) = self.statement_ui.execution_preview.take() {
            marked.collection.dispose(cx);
        }
        let len = self.input.read(cx).text().len();
        if let Some(range) = range.filter(|range| range.start < range.end && range.end <= len) {
            let color = self.execution_preview_color();
            let marked = self.mark(range, color, cx);
            self.statement_ui.execution_preview = Some(marked);
        }
        cx.notify();
    }

    pub fn execution_preview_range(&self) -> Option<Range<usize>> {
        self.statement_ui.execution_preview.as_ref().map(|marked| marked.range.clone())
    }

    /// Whether the gutter shows run buttons (`showStatementRunButtons`, not hidden).
    pub fn shows_run_buttons(&self, cx: &App) -> bool {
        !self.statement_ui.hide_execution_controls && setting(cx, "showStatementRunButtons")
    }

    /// The statements a run button sits on, as `(line start, statement)` for the lines in view.
    pub fn run_button_statements(&self, cx: &App) -> Vec<(usize, StatementRange)> {
        if !self.shows_run_buttons(cx) {
            return Vec::new();
        }
        let Some(index) = self.statement_ranges() else { return Vec::new() };
        let input = self.input.read(cx);
        let text = input.text();
        if text.lines_len() == 0 {
            return Vec::new();
        }
        let last = text.lines_len() - 1;
        let rows = input.visible_row_range().unwrap_or(0..last + 1);
        let span = rows.end.saturating_sub(rows.start);
        let (first, end) = (rows.start.min(last), (rows.end + span).min(last));
        (first..=end)
            .filter_map(|row| {
                let start = text.line_start_offset(row);
                index.starting_at(start).map(|range| (start, range.clone()))
            })
            .collect()
    }

    /// The frame's range for the caret, when the frame shows (`showCurrentStatementFrame`, no
    /// selection, the split landed).
    pub fn current_statement_frame(&self, cx: &App) -> Option<Range<usize>> {
        if !setting(cx, "showCurrentStatementFrame") {
            return None;
        }
        let input = self.input.read(cx);
        if !input.selected_range().is_empty() {
            return None;
        }
        let index = self.statement_ranges()?;
        let text = input.text().to_string();
        frame_range(&text, &index, input.cursor(), self.database_type)
    }

    /// The editor's bounds and the caret's bottom edge, in window coordinates (the picker's anchor,
    /// `executionPickerAnchor`).
    pub fn caret_anchor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(Bounds<Pixels>, Pixels)> {
        let (input_bounds, text_bounds, cursor) = {
            let input = self.input.read(cx);
            (input.input_bounds(), input.text_bounds()?, input.cursor())
        };
        let caret = self.input.update(cx, |input, cx| {
            let utf16 = input.text().offset_to_offset_utf16(cursor);
            input.bounds_for_range(utf16..utf16, text_bounds, window, cx)
        })?;
        Some((input_bounds, caret.bottom()))
    }

    /// A run button was clicked.
    pub fn run_statement_from_gutter(&mut self, line_start: usize, cx: &mut Context<Self>) {
        let Some(index) = self.statement_ranges() else { return };
        let Some(range) = index.starting_at(line_start) else { return };
        cx.emit(RunStatementRequest { sql: range.sql.clone(), from: range.from, to: range.to });
    }

    /// The run buttons and the current statement frame, drawn over the editor.
    pub(super) fn render_statement_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let statements = self.run_button_statements(cx);
        let frame = self.current_statement_frame(cx);
        if statements.is_empty() && frame.is_none() {
            return out;
        }
        let font_size = self.look.font_size;
        let dark = self
            .theme_cache
            .as_ref()
            .map_or_else(|| crate::theme::DbxTheme::get(cx).dark, |theme| theme.appearance.is_dark());
        let (input_bounds, text_bounds) = {
            let input = self.input.read(cx);
            (input.input_bounds(), input.text_bounds())
        };
        let Some(text_bounds) = text_bounds else { return out };

        // Run buttons: `width/height: min(24px, fontSize * 1.6)`, centred in the 28 px strip.
        let side = (font_size * 1.6).min(24.);
        let side_px = ds_px(side, window);
        let anchors: Vec<(usize, Bounds<Pixels>)> = self.input.update(cx, |input, cx| {
            statements
                .iter()
                .filter_map(|(start, _)| {
                    let utf16 = input.text().offset_to_offset_utf16(*start);
                    let at = input.bounds_for_range(utf16..utf16, text_bounds, window, cx)?;
                    (at.top() >= input_bounds.top() - at.size.height && at.top() <= input_bounds.bottom())
                        .then_some((*start, at))
                })
                .collect()
        });
        let strip = ds_px(RUN_GUTTER_WIDTH, window);
        let (fg, bg, hover_fg, hover_bg): (Hsla, Hsla, Hsla, Hsla) = if dark {
            (
                gpui_kit::rgb(0x6ee7b7).into(),
                gpui_kit::rgba(0x10b9811a).into(),
                gpui_kit::rgb(0xa7f3d0).into(),
                gpui_kit::rgba(0x10b98133).into(),
            )
        } else {
            (
                gpui_kit::rgb(0x047857).into(),
                gpui_kit::rgba(0x10b9811a).into(),
                gpui_kit::rgb(0x065f46).into(),
                gpui_kit::rgba(0x10b98133).into(),
            )
        };
        let label = crate::i18n::t(cx, "editor.contextMenu.executeCurrent");
        for (start, at) in anchors {
            let x = input_bounds.left() + (strip - side_px) / 2.;
            let y = at.top() + (at.size.height - side_px) / 2.;
            let editor = cx.entity().downgrade();
            let button = div()
                .id(("run-statement", start))
                .debug_selector(move || format!("run-statement-{start}"))
                .size(side_px)
                .flex()
                .items_center()
                .justify_center()
                .rounded(ds(6.))
                .bg(bg)
                .text_color(fg)
                .cursor_pointer()
                .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                .tooltip({
                    let label = label.clone();
                    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(window, cx)
                })
                .child(
                    svg().path(IconName::Play.path()).size(side_px * 0.7).max_w(ds(14.)).max_h(ds(14.)).text_color(fg),
                )
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    // `preventDefault` + `stopPropagation`: the caret does not move.
                    cx.stop_propagation();
                    let _ = editor.update(cx, |editor, cx| editor.run_statement_from_gutter(start, cx));
                });
            out.push(deferred(anchored().position(point(x, y)).child(button)).with_priority(0).into_any_element());
        }

        if let Some(range) = frame {
            if let Some(rect) = self.frame_rect(range, text_bounds, window, cx) {
                // Clipped to the editor's viewport, as the layer is clipped by the scroller.
                let top = rect.top().max(input_bounds.top());
                let bottom = rect.bottom().min(input_bounds.bottom());
                let left = rect.left().max(text_bounds.left() - ds_px(FRAME_INSET, window));
                let right = rect.right().min(input_bounds.right());
                if bottom > top && right > left {
                    let border: Hsla = gpui_kit::rgba(0x22c55ebf).into();
                    let frame = div()
                        .debug_selector(|| "current-statement-frame".into())
                        .w(right - left)
                        .h(bottom - top)
                        .border_1()
                        .border_color(border)
                        .rounded(ds(2.));
                    out.push(
                        deferred(anchored().position(point(left, top)).child(frame))
                            .with_priority(0)
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }

    /// `currentStatementFrameRect`: the statement's first character to its widest line, every
    /// line included, `FRAME_INSET` around.
    fn frame_rect(
        &mut self,
        range: Range<usize>,
        text_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let inset = ds_px(FRAME_INSET, window);
        self.input.update(cx, |input, cx| {
            let text = input.text().clone();
            let (first_row, last_row) = (text.offset_to_point(range.start).row, text.offset_to_point(range.end).row);
            if last_row.saturating_sub(first_row) > MAX_FRAME_STATEMENT_LINES {
                return None;
            }
            let at = |input: &mut gpui_kit::component::input::EditorState,
                      offset: usize,
                      window: &mut Window,
                      cx: &mut Context<gpui_kit::component::input::EditorState>| {
                let utf16 = input.text().offset_to_offset_utf16(offset);
                input.bounds_for_range(utf16..utf16, text_bounds, window, cx)
            };
            let start = at(input, range.start, window, cx)?;
            let end = at(input, range.end, window, cx)?;
            let (top, bottom) = (start.top(), end.bottom());
            if bottom <= top {
                return None;
            }
            let (mut left, mut right) = (start.left(), start.left());
            for row in first_row..=last_row {
                let line_from = text.line_start_offset(row as usize);
                let line_to = text.line_end_offset(row as usize);
                let anchor_from = if row == first_row { range.start } else { line_from };
                let anchor_to = line_to.min(range.end);
                if let Some(l) = at(input, anchor_from, window, cx) {
                    left = left.min(l.left());
                    let r = at(input, anchor_to, window, cx).map_or(l.left(), |r| r.right());
                    right = right.max(r);
                }
            }
            Some(Bounds::from_corners(point(left - inset, top - inset), point(right + inset, bottom + inset)))
        })
    }
}

fn ds_px_cx(value: f32, cx: &App) -> Pixels {
    crate::workspace::metrics::ds_px_cx(value, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_by_start_and_line() {
        let text = "SELECT 1;\n  SELECT 2;\n/*+ hint */\nSELECT 3;";
        let index = statement_range_index(text, None);
        assert!(index.starting_at(0).is_some());
        assert!(index.starting_at(line_start(text, 12)).is_some(), "an indented statement starts on its line");
    }

    #[test]
    fn cursor_after_semicolon_belongs_to_the_statement() {
        let text = "SELECT 1;  -- note\nSELECT 2;";
        let index = statement_range_index(text, None);
        let at = index.at_cursor(text, 12).expect("statement");
        assert_eq!(at.sql, "SELECT 1");
        assert_eq!(frame_range_to(text, at), 9);
    }

    #[test]
    fn blank_and_comment_lines_have_no_statement() {
        let text = "SELECT 1;\n\n-- c\nSELECT 2;";
        let index = statement_range_index(text, None);
        assert!(index.at_cursor(text, 10).is_none());
        assert!(index.at_cursor(text, 12).is_none());
    }
}
