//! The SQL completion popup DBX draws itself, in place of gpui-component's menu: CodeMirror's
//! autocompletion tooltip as QueryEditor configures it (QE:6166-6180) and themes it
//! (`buildSqlCompletionThemeRules`, `lib/editor/editorThemes.ts:946-1113`).
//!
//! - Rows, order, filter and selection come from [`PopupModel`] (`sql::completion::popup`).
//! - Keys while it is open (QE:6462 `completionKeymap` with `defaultKeymap: false` and QE's own
//!   Enter / Tab): Up / Down move (wrapping), PageUp / PageDown move a page (clamped), Escape
//!   closes, Enter accepts the selected row (QE:2360 `handleEnter`; with no row selected it closes
//!   the popup and inserts the newline), Tab accepts the selected or first row
//!   (`acceptSelectedOrFirstCompletion`, QE:2429). They are taken in the capture phase of
//!   `SqlEditor`'s element, before the input's own bindings, and only while the popup shows: no
//!   new key binding is registered.
//! - A press on a row accepts it (`CompletionTooltip` mousedown, index.js:525-533).
//! - It closes when the editor loses focus (`closeOnBlur`), when the caret leaves the word it was
//!   opened for, and when nothing matches any more.
//! - The accept knows its item: history (`recordCompletionSelection`) and the `schema.` chain
//!   (`shouldChainSqlCompletionAfterAccept`) run from it, no guessing from the text.

use std::ops::Range;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::input::{Escape, MoveDown, MovePageDown, MovePageUp, MoveUp};
use gpui_kit::component::RopeExt;
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, AnyElement, BoxShadow, Context, EntityInputHandler, FontWeight,
    HighlightStyle, Hsla, MouseButton, Rgba, SharedString, StyledText, Window,
};

use super::completion::{load_namespace, NamespaceLoad};
use super::sql_completion::{compute_with_requests, record_accept};
use super::SqlEditor;
use crate::icons::IconName;
use crate::sql::completion::popup::{metrics, nowrap_label, nowrap_text, PopupModel};
use crate::sql::completion::{namespace, ItemKind};
use crate::theme::{mix, with_opacity, DbxTheme};
use crate::workspace::metrics::{ds, ds_px};

/// What the editor keeps for an open popup besides the model.
#[derive(Debug, Clone)]
pub(super) struct PopupAnchor {
    /// `from` in UTF-16 units (the input's position API).
    pub from_utf16: usize,
    /// The document length the rows were built for (an edit, not a caret move, changed it).
    pub text_len: usize,
}

/// Namespace loads in flight ([`namespace::Request`]) and the position that waits for them.
#[derive(Default)]
pub(super) struct NamespaceLoads {
    /// Bumped by [`SqlEditor::clear_namespace_loads`]: an older load's answer is dropped (R4).
    epoch: u64,
    pending: std::collections::HashSet<namespace::Request>,
    tasks: Vec<gpui_kit::Task<()>>,
    waiting: Option<NamespaceWait>,
}

/// Where the popup was asked for while a load was missing: the caret and the text length.
#[derive(Debug, Clone)]
struct NamespaceWait {
    cursor: usize,
    text_len: usize,
    explicit: bool,
}

impl SqlEditor {
    /// The open completion popup, if any.
    pub fn completion_popup(&self) -> Option<&PopupModel> {
        self.completion_popup.as_ref()
    }

    /// Asks for a popup update once the current update is over (a trigger the provider saw, or an
    /// edit while the popup is open). Several requests in one turn compute once.
    pub(super) fn schedule_completion_update(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.completion_update_scheduled, true) {
            return;
        }
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |editor, cx| editor.run_completion_update(cx));
        });
    }

    fn run_completion_update(&mut self, cx: &mut Context<Self>) {
        self.completion_update_scheduled = false;
        let request = self.completion.borrow_mut().request.take();
        if request.is_none() && self.completion_popup.is_none() {
            return;
        }
        let explicit = request.unwrap_or(false) || self.completion_popup.as_ref().is_some_and(|popup| popup.explicit);
        self.refresh_completion(explicit, cx);
    }

    /// Opens or refilters the popup at the caret (`startCompletion` when `explicit`).
    pub fn open_completion(&mut self, explicit: bool, cx: &mut Context<Self>) {
        self.completion.borrow_mut().request = None;
        self.refresh_completion(explicit, cx);
    }

    fn refresh_completion(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let (text, cursor, editable, selection_empty) = {
            let input = self.input.read(cx);
            (input.value().to_string(), input.cursor(), input.is_editable(), input.selected_range().is_empty())
        };
        if self.read_only || !editable || !selection_empty {
            self.close_completion(cx);
            return;
        }
        // P5.4: a Redis editor completes from the server's command docs (`provideRedisCompletions`), not the SQL schema.
        if self.database_type == Some(DatabaseType::Redis) {
            self.refresh_redis_completion(explicit, cx);
            return;
        }
        let (model, requests) = {
            let shared = self.completion.borrow();
            let (computed, requests) = compute_with_requests(&shared, &text, cursor, explicit);
            let model = computed.and_then(|computed| {
                let pattern = text.get(computed.from..computed.cursor).unwrap_or_default().to_string();
                PopupModel::build(
                    computed.items,
                    computed.from,
                    computed.cursor,
                    &pattern,
                    &computed.prefix,
                    shared.settings.sort_columns,
                    shared.settings.select_first,
                    explicit,
                    self.completion_popup.as_ref(),
                )
            });
            (model, requests)
        };
        match model {
            Some(model) => {
                let from_utf16 = text[..model.from].encode_utf16().count();
                self.completion_anchor = Some(PopupAnchor { from_utf16, text_len: text.len() });
                self.completion_popup = Some(model);
                self.scroll_completion_to_selection();
                cx.notify();
            }
            None => self.close_completion(cx),
        }
        self.request_namespaces(requests, cursor, text.len(), explicit, cx);
    }

    /// Loads the other databases' schemas and tables the position needs, off the UI thread
    /// (`scheduleCompletionMetadataRefresh`, QE:5225). The popup is recomputed when one lands while
    /// the caret is still where it asked.
    fn request_namespaces(
        &mut self,
        requests: Vec<namespace::Request>,
        cursor: usize,
        text_len: usize,
        explicit: bool,
        cx: &mut Context<Self>,
    ) {
        if requests.is_empty() {
            return;
        }
        self.namespace_loads.waiting = Some(NamespaceWait { cursor, text_len, explicit });
        let Some(source) = self.metadata.clone() else { return };
        let epoch = self.namespace_loads.epoch;
        for request in requests {
            if !self.namespace_loads.pending.insert(request.clone()) {
                continue;
            }
            let source = source.clone();
            self.namespace_loads.tasks.push(cx.spawn(async move |this, cx| {
                // Boxed: the nested dbx-core futures are too deep for GPUI's spawn wrapper inline.
                let loaded = Box::pin(load_namespace(source, request.clone())).await;
                let _ = this.update(cx, |editor, cx| editor.namespace_loaded(epoch, request, loaded, cx));
            }));
        }
    }

    /// A namespace load landed: cache it (a failure as empty, so it is not asked again until the
    /// schema reloads) and recompute the popup if the caret has not moved since it asked.
    pub(super) fn namespace_loaded(
        &mut self,
        epoch: u64,
        request: namespace::Request,
        loaded: Result<NamespaceLoad, String>,
        cx: &mut Context<Self>,
    ) {
        if epoch != self.namespace_loads.epoch {
            return;
        }
        self.namespace_loads.pending.remove(&request);
        {
            let cache = &mut self.completion.borrow_mut().namespaces;
            match (request, loaded) {
                (namespace::Request::Schemas { database }, Ok(NamespaceLoad::Schemas(schemas))) => {
                    cache.insert_schemas(database, schemas)
                }
                (namespace::Request::Tables { database, schema }, Ok(NamespaceLoad::Tables(tables))) => {
                    cache.insert_tables(database, schema, tables)
                }
                (namespace::Request::Schemas { database }, _) => cache.insert_schemas(database, Vec::new()),
                (namespace::Request::Tables { database, schema }, _) => {
                    cache.insert_tables(database, schema, Vec::new())
                }
            }
        }
        let Some(wait) = self.namespace_loads.waiting.clone() else { return };
        let (cursor, text_len) = {
            let input = self.input.read(cx);
            (input.cursor(), input.text().len())
        };
        if cursor == wait.cursor && text_len == wait.text_len {
            let explicit = wait.explicit || self.completion_popup.as_ref().is_some_and(|popup| popup.explicit);
            self.refresh_completion(explicit, cx);
        }
    }

    #[cfg(test)]
    pub(super) fn namespace_epoch(&self) -> u64 {
        self.namespace_loads.epoch
    }

    /// Drops the loaded namespaces and the loads in flight (a new schema or metadata source).
    pub(super) fn clear_namespace_loads(&mut self) {
        let epoch = self.namespace_loads.epoch + 1;
        self.namespace_loads = NamespaceLoads { epoch, ..Default::default() };
        self.completion.borrow_mut().namespaces = Default::default();
    }

    /// `closeCompletion`.
    pub fn close_completion(&mut self, cx: &mut Context<Self>) {
        self.namespace_loads.waiting = None;
        self.completion_anchor = None;
        if self.completion_popup.take().is_some() {
            cx.notify();
        }
    }

    /// The caret moved without an edit: a caret still inside the word refilters, anything else closes.
    pub(super) fn completion_caret_moved(&mut self, cx: &mut Context<Self>) {
        let Some((from, at)) = self.completion_popup.as_ref().map(|popup| (popup.from, popup.cursor)) else { return };
        if self.completion_update_scheduled {
            return;
        }
        let (cursor, empty, len) = {
            let input = self.input.read(cx);
            (input.cursor(), input.selected_range().is_empty(), input.text().len())
        };
        // An edit (its Change or the provider's trigger is on the way): the update refilters.
        let edited = self.completion_anchor.as_ref().is_none_or(|anchor| anchor.text_len != len)
            || self.completion.borrow().request.is_some();
        if edited {
            self.schedule_completion_update(cx);
            return;
        }
        if cursor == at && empty {
            return;
        }
        if empty && cursor >= from && cursor < at {
            self.schedule_completion_update(cx);
        } else {
            self.close_completion(cx);
        }
    }

    /// Accepts row `index`: replaces `from..caret` (and a closing quote) with the item's text,
    /// records it and chains after `schema.`. `false` when there is no such row.
    pub(super) fn accept_completion_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(popup) = self.completion_popup.take() else { return false };
        self.completion_anchor = None;
        cx.notify();
        let Some(item) = popup.item_at(index).cloned() else { return false };
        let (text_len, cursor) = {
            let input = self.input.read(cx);
            (input.text().len(), input.cursor())
        };
        // The rows are built for the caret they show at; a moved caret is not accepted into.
        if cursor != popup.cursor || item.replace.end > text_len || item.replace.start > item.replace.end {
            return false;
        }
        let range = item.replace.clone();
        let mut insert = item.insert.clone();
        // `shouldApplyCompletionAsSnippet` (QE:4429): snippet and function items apply with
        // CodeMirror's `snippet()`, so their `${}` fields become tab stops.
        let snippet = matches!(item.kind, ItemKind::Snippet | ItemKind::Function).then(|| {
            let before = self.input.read(cx).text().to_string();
            let expansion = super::snippet_session::expand(&before, range.start, &insert, &self.snippet_indent_unit());
            insert = expansion.text.clone();
            (before, expansion)
        });
        self.input.update(cx, |input, cx| {
            let rope = input.text().clone();
            let edit = lsp_types::TextEdit {
                range: lsp_types::Range {
                    start: rope.offset_to_position(range.start),
                    end: rope.offset_to_position(range.end),
                },
                new_text: insert.clone(),
            };
            let lsp_item = lsp_types::CompletionItem {
                label: item.label.clone(),
                text_edit: Some(lsp_types::CompletionTextEdit::Edit(edit)),
                ..Default::default()
            };
            // The completion path: no typed trigger, one undo step.
            input.insert_completion(&lsp_item, range.clone(), window, cx);
        });
        if let Some((before, expansion)) = snippet {
            self.start_snippet(expansion, &before, &range, cx);
        }
        record_accept(&item);
        // `markCompletionAccepted`: a `schema.` item opens the popup again (QE:4328-4332).
        if item.chain {
            self.open_completion(true, cx);
        }
        true
    }

    /// Enter with the popup open: accepts the selected row. `None`: no popup. `Some(false)`: the
    /// popup had no selected row and was closed (the newline follows).
    pub(super) fn completion_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<bool> {
        let popup = self.completion_popup.as_ref()?;
        match popup.selected {
            Some(index) => Some(self.accept_completion_row(index, window, cx)),
            None => {
                // `insertNewlineWithoutCompletion`: the newline must not reopen the popup.
                self.close_completion(cx);
                self.suppress_next_typed_completion = true;
                Some(false)
            }
        }
    }

    /// Tab with the popup open: the selected row, or the first (`acceptSelectedOrFirstCompletion`).
    pub(super) fn completion_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(popup) = self.completion_popup.as_ref() else { return false };
        let index = popup.selected.unwrap_or(0);
        self.accept_completion_row(index, window, cx)
    }

    fn completion_move(&mut self, forward: bool, page: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let viewport = f32::from(window.viewport_size().height) / crate::workspace::metrics::rem_scale(cx);
        let Some(popup) = self.completion_popup.as_mut() else { return false };
        let step = page.then(|| {
            let rendered = popup.rendered();
            metrics::page_step(metrics::popup_height(rendered.len(), markers(popup, &rendered), viewport))
        });
        popup.move_selection(forward, step);
        self.scroll_completion_to_selection();
        cx.notify();
        true
    }

    pub(super) fn scroll_completion_to_selection(&mut self) {
        let Some(popup) = self.completion_popup.as_ref() else { return };
        let Some(selected) = popup.selected else { return };
        let rendered = popup.rendered();
        let child = selected.saturating_sub(rendered.start) + usize::from(rendered.start > 0);
        self.completion_scroll.scroll_to_item(child);
    }

    pub(super) fn capture_completion_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.completion_popup.is_some() && self.completion_move(false, false, window, cx) {
            cx.stop_propagation();
        }
    }

    pub(super) fn capture_completion_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        if self.completion_popup.is_some() && self.completion_move(true, false, window, cx) {
            cx.stop_propagation();
        }
    }

    pub(super) fn capture_completion_page_up(&mut self, _: &MovePageUp, window: &mut Window, cx: &mut Context<Self>) {
        if self.completion_popup.is_some() && self.completion_move(false, true, window, cx) {
            cx.stop_propagation();
        }
    }

    pub(super) fn capture_completion_page_down(
        &mut self,
        _: &MovePageDown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.completion_popup.is_some() && self.completion_move(true, true, window, cx) {
            cx.stop_propagation();
        }
    }

    pub(super) fn capture_completion_escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        if self.completion_popup.is_some() {
            self.close_completion(cx);
            cx.stop_propagation();
        } else if self.clear_snippet() {
            // `clearSnippet`: only an Escape the popup did not take ends the session (queryEditorEscape.ts).
            cx.stop_propagation();
        }
    }

    /// The popup under the caret line at `from`, or `None` while closed or not laid out yet.
    pub(super) fn render_completion_popup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let from_utf16 = self.completion_anchor.as_ref()?.from_utf16;
        let line = self.input.update(cx, |input, cx| {
            let bounds = input.text_bounds()?;
            input.bounds_for_range(from_utf16..from_utf16, bounds, window, cx)
        })?;
        let popup = self.completion_popup.as_ref()?;
        let theme = DbxTheme::get(cx);
        let font_size = self.look.font_size;
        let font_family = self.look.resolved_font_family(cx);
        let s = crate::workspace::metrics::rem_scale(cx);
        let viewport = window.viewport_size();
        let rendered = popup.rendered();
        let marker_count = markers(popup, &rendered);
        let height = metrics::popup_height(rendered.len(), marker_count, f32::from(viewport.height) / s);
        let top = metrics::popup_top(
            f32::from(line.top()) / s,
            f32::from(line.bottom()) / s,
            height,
            f32::from(viewport.height) / s,
        );

        let colors = PopupColors::new(&theme);
        let marker = |id: &'static str| {
            div()
                .id(id)
                .h(ds(metrics::MARKER_HEIGHT))
                .flex()
                .justify_center()
                .text_size(ds(metrics::label_font_size(font_size)))
                .line_height(ds(metrics::MARKER_HEIGHT))
                .opacity(0.5)
                .cursor_pointer()
                .child("···")
        };
        let label_size = metrics::label_font_size(font_size);
        let detail_size = metrics::detail_font_size(font_size);
        let mut rows: Vec<AnyElement> = Vec::with_capacity(rendered.len() + 2);
        if rendered.start > 0 {
            let before = rendered.start - 1;
            rows.push(
                marker("sql-completion-more-above")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(popup) = this.completion_popup.as_mut() {
                                popup.selected = Some(before);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
        }
        for index in rendered.clone() {
            let option = &popup.options[index];
            let item = &popup.items[option.item];
            let selected = popup.selected == Some(index);
            let highlights: Vec<(Range<usize>, HighlightStyle)> = option
                .matched
                .iter()
                .map(|range| {
                    (
                        range.clone(),
                        HighlightStyle {
                            color: Some(colors.matched.into()),
                            font_weight: Some(FontWeight::BOLD),
                            ..Default::default()
                        },
                    )
                })
                .collect();
            // `white-space: nowrap`: GPUI breaks a line at every `\n` whatever the white-space
            // style, so the text is collapsed the way CSS draws it (a snippet's detail is its body).
            let label = StyledText::new(SharedString::from(nowrap_label(&option.display).into_owned()))
                .with_highlights(highlights);
            let detail = item.detail.as_deref().map(|detail| SharedString::from(nowrap_text(detail).into_owned()));
            let row = div()
                .id(("sql-completion-row", index))
                .debug_selector(move || format!("sql-completion-row-{index}"))
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(ds(metrics::ROW_HEIGHT))
                .px(ds(10.))
                .rounded(theme.radius_sm)
                .overflow_hidden()
                .whitespace_nowrap()
                .cursor_pointer()
                .text_size(ds(label_size))
                .line_height(ds(metrics::ROW_HEIGHT))
                .font_weight(FontWeight(520.))
                .text_color(theme.popover_foreground)
                .when(selected, |row| row.bg(colors.selected).border_1().border_color(colors.selected_outline))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.accept_completion_row(index, window, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(completion_icon(item.kind, &colors, label_size))
                // `.cm-completionLabel { flex: 0 1 auto; min-width: 8ch }`.
                .child(
                    div()
                        .flex_initial()
                        .min_w(ds(8. * label_size * 0.6))
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(label),
                )
                .when_some(detail, |row, detail| {
                    row.child(
                        div()
                            .debug_selector(move || format!("sql-completion-detail-{index}"))
                            .flex_1()
                            .min_w_0()
                            .ml(ds(metrics::DETAIL_GAP))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(ds(detail_size))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colors.detail)
                            .child(detail),
                    )
                });
            rows.push(row.into_any_element());
        }
        if rendered.end < popup.options.len() {
            let after = rendered.end;
            rows.push(
                marker("sql-completion-more-below")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(popup) = this.completion_popup.as_mut() {
                                popup.selected = Some(after);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
        }

        let max_width = (f32::from(viewport.width) / s - 24.).max(0.);
        let list = div()
            .id("sql-completion-list")
            .track_scroll(&self.completion_scroll)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px(ds(metrics::LIST_PADDING_X))
            .max_h(ds(metrics::LIST_MAX_HEIGHT.min(f32::from(viewport.height) / s - 32.).max(0.)))
            .children(rows);
        let shadow = vec![BoxShadow {
            color: Hsla::from(gpui_kit::rgba(0x00000024)),
            offset: point(px(0.), ds_px(8., window)),
            blur_radius: ds_px(18., window),
            spread_radius: px(0.),
            inset: false,
        }];
        let surface = div()
            .id("sql-completion-popup")
            .debug_selector(|| "sql-completion-popup".into())
            .occlude()
            .flex()
            .flex_col()
            .py(ds(metrics::PADDING_Y))
            .min_w(ds(metrics::MIN_WIDTH.min(max_width)))
            .max_w(ds(metrics::MAX_WIDTH.min(max_width)))
            .overflow_hidden()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(colors.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .font_family(font_family)
            .shadow(shadow)
            // The editor keeps the caret: a press on the popup is not a press in the text.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(list);
        Some(
            deferred(anchored().position(point(line.left(), ds_px(top, window))).snap_to_window().child(surface))
                // Above the editor's other overlays (`z-index: 9999`).
                .with_priority(2)
                .into_any_element(),
        )
    }
}

/// The "···" markers of a list cut by `maxRenderedOptions`.
fn markers(popup: &PopupModel, rendered: &Range<usize>) -> usize {
    usize::from(rendered.start > 0) + usize::from(rendered.end < popup.options.len())
}

/// The theme colours (`buildSqlCompletionThemeRules`), `color-mix` in sRGB.
struct PopupColors {
    border: Rgba,
    selected: Rgba,
    selected_outline: Rgba,
    matched: Rgba,
    detail: Rgba,
    foreground: Rgba,
    table: Rgba,
    column: Rgba,
    keyword: Rgba,
    snippet: Rgba,
    function: Rgba,
    schema: Rgba,
}

impl PopupColors {
    fn new(theme: &DbxTheme) -> Self {
        let fg = theme.popover_foreground;
        let tint = |hex: u32| mix(gpui_kit::rgb(hex), fg, 0.92);
        PopupColors {
            border: mix(theme.border, theme.foreground, 0.82),
            selected: mix(theme.primary, theme.popover, 0.14),
            selected_outline: with_opacity(theme.primary, 0.22),
            // `oklch(0.62 0.19 255)`, sRGB fallback `rgb(29 132 245)`.
            matched: gpui_kit::rgb(0x1d84f5),
            detail: mix(fg, theme.popover, 0.68),
            foreground: fg,
            table: mix(theme.primary, fg, 0.92),
            column: tint(0x3b82f6),
            keyword: tint(0xf97316),
            snippet: tint(0x8b5cf6),
            function: tint(0x10b981),
            schema: tint(0xf59e0b),
        }
    }
}

/// `.cm-completionIcon-<type>`: a 15 px box with a 14 px Lucide glyph, `margin-right: 0.65em`.
/// `variable` has no DBX mask, so Vue paints the whole box in the text colour.
fn completion_icon(kind: ItemKind, colors: &PopupColors, font_size: f32) -> AnyElement {
    let glyph = match kind {
        ItemKind::Table => Some((IconName::Table, colors.table)),
        ItemKind::Column => Some((IconName::Columns2, colors.column)),
        ItemKind::Keyword => Some((IconName::Code, colors.keyword)),
        ItemKind::Snippet => Some((IconName::Brackets, colors.snippet)),
        ItemKind::Function => Some((IconName::CornerDownRight, colors.function)),
        ItemKind::Schema => Some((IconName::Folder, colors.schema)),
        ItemKind::Text => Some((IconName::Table, colors.snippet)),
        ItemKind::Variable => None,
    };
    let base = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(ds(metrics::ICON_BOX))
        .mr(ds(font_size * metrics::ICON_GAP_EM));
    match glyph {
        Some((icon, color)) => base
            .child(gpui_kit::svg().path(icon.path()).size(ds(metrics::ICON_GLYPH)).text_color(color))
            .into_any_element(),
        None => base.bg(colors.foreground).into_any_element(),
    }
}
