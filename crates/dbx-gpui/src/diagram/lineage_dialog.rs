//! The Field Lineage dialog (`components/lineage/FieldLineageDialog.vue`, `FLD:158-401`; plan P4.5
//! Task 8): the target field, a search box and four confidence filters, the related fields as rows
//! (foreign keys, views, query history, same-name columns) with an open-table link, a highlighted SQL
//! snippet and a copy button, and the Cancel / Analyze Again and Close footer.
//!
//! `DialogScrollContent h-[78vh] min-h-[560px] max-h-[780px] sm:max-w-[980px] p-0`. Opening resets the
//! filter and the search and loads (`FLD:94-106`); closing cancels (bumps the sequencer). The load
//! ([`load_lineage`]) runs the backend on `services::runtime()` and applies a result only while its
//! request id is current. The workspace hosts the dialog (Task 5): [`LineageDialogEvent::OpenTable`]
//! carries a [`LineageOpenTarget`] it converts to its own open-table target.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, rgb, App, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight,
    HighlightStyle, IntoElement, KeyDownEvent, Render, Rgba, SharedString, StyledText, Subscription, Task,
    WeakFocusHandle, Window,
};

use super::lineage_loader::{load_lineage, LineageBackend, LineageProgress, LineageRequest};
use super::lineage_logic::{
    description_key, filter_items, primary_label, summarize_lineage_counts, Confidence, LineageItem, LineageKind,
    LineageResult,
};
use crate::connection_dialog::modal_queue::{button, button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{button_frame as frame, icon, text_input, ButtonVariant};
use crate::editor::themes::{EditorLook, ResolvedEditorTheme};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::spinner;
use crate::settings::editor::EditorSettingsView;
use crate::structure::metadata::Sequencer;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::danger_confirm::highlight_runs;
use crate::workspace::metrics::{ds, ds_px};
use crate::workspace::title_bar::Toast;

/// `sm:max-w-[980px]`.
const DIALOG_WIDTH: f32 = 980.;
/// `h-[78vh] min-h-[560px] max-h-[780px]`.
const HEIGHT_SHARE: f32 = 0.78;
const MIN_HEIGHT: f32 = 560.;
const MAX_HEIGHT: f32 = 780.;
/// `toast(t("lineage.copied"))`: the default duration (`useToast`).
const COPIED_TOAST: Duration = Duration::from_millis(2000);
/// The check icon stays this long (`FLD:257-259`).
const COPIED_ICON: Duration = Duration::from_millis(1400);

/// The props the dialog opens with (`prefillConnectionId`, `prefillDatabase`, `prefillSchema`,
/// `prefillTable`, `prefillColumn`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineagePrefill {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub table_name: String,
    pub column_name: String,
}

/// The `open-target` payload (`FLD:265-275`). It has the fields of the workspace's open-table target;
/// the dialog cannot depend on it, so the workspace converts.
#[derive(Clone, Debug, PartialEq)]
pub struct LineageOpenTarget {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
    pub catalog: Option<String>,
    pub table_name: String,
    /// `"VIEW"` for a view reference, else `"TABLE"`.
    pub table_type: String,
    pub column_name: Option<String>,
}

pub enum LineageDialogEvent {
    OpenTable(LineageOpenTarget),
    Closed,
}

/// The translated texts of one item, made when its result lands (`itemKindLabel`, `itemDescription`,
/// `itemPrimaryLabel`).
struct ItemTexts {
    description: String,
    primary: String,
    /// The snippet's highlight runs and the appearance they were made for.
    runs: Option<(bool, Vec<(Range<usize>, HighlightStyle)>)>,
}

const KINDS: [LineageKind; 4] =
    [LineageKind::ForeignKey, LineageKind::ViewReference, LineageKind::HistoryReference, LineageKind::SameName];

fn kind_index(kind: LineageKind) -> usize {
    KINDS.iter().position(|candidate| *candidate == kind).unwrap_or(0)
}

pub struct LineageDialog {
    prefill: LineagePrefill,
    config: Option<ConnectionConfig>,
    backend: Rc<dyn LineageBackend>,
    loading: bool,
    error: String,
    progress: LineageProgress,
    result: Option<LineageResult>,
    filter: Option<Confidence>,
    search: String,
    search_input: Entity<InputState>,
    kind_labels: [String; 4],
    texts: HashMap<String, ItemTexts>,
    copied_id: Option<String>,
    copied_reset: Task<()>,
    seq: Rc<Sequencer>,
    load: Task<()>,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<LineageDialogEvent> for LineageDialog {}

impl LineageDialog {
    /// Opens: the filter and search are reset and the lineage loads (`FLD:94-106`).
    pub fn new(
        prefill: LineagePrefill,
        config: Option<ConnectionConfig>,
        backend: Rc<dyn LineageBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "lineage.searchPlaceholder");
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe_in(&search_input, window, |this, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.set_search(&text, cx);
            }
        });
        let mut dialog = Self {
            prefill,
            config,
            backend,
            loading: false,
            error: String::new(),
            progress: LineageProgress { done: 0, total: 0 },
            result: None,
            filter: None,
            search: String::new(),
            search_input,
            kind_labels: Default::default(),
            texts: HashMap::new(),
            copied_id: None,
            copied_reset: Task::ready(()),
            seq: Rc::new(Sequencer::default()),
            load: Task::ready(()),
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: vec![subscription],
        };
        dialog.refresh(window, cx);
        dialog
    }

    /// The dialog opens again on other props (`dialogOpen` turning true with new `prefill*`).
    pub fn reopen(
        &mut self,
        prefill: LineagePrefill,
        config: Option<ConnectionConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prefill = prefill;
        self.config = config;
        self.closed = false;
        self.filter = None;
        self.search.clear();
        self.search_input.update(cx, |input, cx| input.set_value("", window, cx));
        self.refresh(window, cx);
    }

    pub fn prefill(&self) -> &LineagePrefill {
        &self.prefill
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn result(&self) -> Option<&LineageResult> {
        self.result.as_ref()
    }

    pub fn filter(&self) -> Option<Confidence> {
        self.filter
    }

    pub fn search_text(&self) -> &str {
        &self.search
    }

    /// The row whose copy button shows its check (`copiedId`).
    pub fn copied_id(&self) -> Option<&str> {
        self.copied_id.as_deref()
    }

    /// The error box text (`error`), if any.
    pub fn error(&self) -> Option<&str> {
        Some(self.error.as_str()).filter(|error| !error.is_empty())
    }

    /// The loading line (`lineage.loading {done,total}`, `-` while the total is 0), while loading.
    pub fn loading_text(&self, cx: &App) -> Option<String> {
        if !self.loading {
            return None;
        }
        let done = self.progress.done.to_string();
        let total = if self.progress.total == 0 { "-".to_string() } else { self.progress.total.to_string() };
        Some(t_args(cx, "lineage.loading", &[("done", &done), ("total", &total)]).to_string())
    }

    /// `filteredItems` (`FLD:77-90`): the filter, the search and the rank order.
    pub fn shown_items(&self) -> Vec<LineageItem> {
        let Some(result) = &self.result else { return Vec::new() };
        filter_items(
            &result.items,
            self.filter,
            &self.search,
            &|kind| self.kind_labels[kind_index(kind)].clone(),
            &|item| self.texts.get(&item.id).map(|texts| texts.description.clone()).unwrap_or_default(),
        )
    }

    /// The target label (`FLD:63-66`): `schema.table.column`, or `table.column`.
    pub fn target_label(&self) -> String {
        let scope = match self.prefill.schema.as_deref().filter(|schema| !schema.is_empty()) {
            Some(schema) => format!("{schema}.{}", self.prefill.table_name),
            None => self.prefill.table_name.clone(),
        };
        format!("{scope}.{}", self.prefill.column_name)
    }

    pub fn set_filter(&mut self, filter: Option<Confidence>, cx: &mut Context<Self>) {
        self.filter = filter;
        cx.notify();
    }

    pub fn set_search(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.search != text {
            self.search = text.to_string();
            cx.notify();
        }
    }

    /// `loadLineage` (`FLD:114-189`), also the "Analyze Again" button. Nothing happens without a
    /// connection, database, table and column (`FLD:115`). An older load never lands.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefill = &self.prefill;
        if prefill.connection_id.is_empty()
            || prefill.database.is_empty()
            || prefill.table_name.is_empty()
            || prefill.column_name.is_empty()
        {
            return;
        }
        // Vue always runs `ensureConnected`, which throws into the error box (`FLD:120-121`, `:184-185`); a
        // connection that is gone from the store fails the same way, with the store's text.
        let Some(config) = self.config.clone() else {
            self.seq.bump();
            self.load = Task::ready(());
            self.loading = false;
            self.result = None;
            self.texts.clear();
            self.error = format!("Connection not found: {}", self.prefill.connection_id);
            cx.notify();
            return;
        };
        let id = self.seq.begin();
        self.loading = true;
        self.error.clear();
        self.result = None;
        self.texts.clear();
        self.progress = LineageProgress { done: 0, total: 0 };
        let req = LineageRequest {
            config,
            database: prefill.database.clone(),
            schema: prefill.schema.clone(),
            table: prefill.table_name.clone(),
            column: prefill.column_name.clone(),
        };
        let (backend, seq) = (self.backend.clone(), self.seq.clone());
        self.load = cx.spawn_in(window, async move |this, cx| {
            let outcome = {
                let mut on_progress = |progress: LineageProgress| {
                    let _ = this.update(cx, |this, cx| {
                        if this.seq.is_current(id) {
                            this.progress = progress;
                            cx.notify();
                        }
                    });
                };
                load_lineage(backend.as_ref(), &req, &seq, id, &mut on_progress).await
            };
            let _ = this.update(cx, |this, cx| {
                if this.seq.is_current(id) && !this.closed {
                    this.finish(outcome, cx);
                }
            });
        });
        cx.notify();
    }

    /// `cancelLoad` (`FLD:108-112`): the running load is dropped and nothing more is issued.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.seq.bump();
        self.load = Task::ready(());
        self.loading = false;
        cx.notify();
    }

    fn finish(&mut self, outcome: Result<Option<LineageResult>, String>, cx: &mut Context<Self>) {
        match outcome {
            Ok(Some(result)) => {
                self.build_texts(&result, cx);
                self.result = Some(result);
            }
            Ok(None) => return,
            Err(message) => self.error = message,
        }
        self.loading = false;
        cx.notify();
    }

    /// The translated kind labels, descriptions and primary labels of a landed result.
    fn build_texts(&mut self, result: &LineageResult, cx: &App) {
        for (index, kind) in KINDS.iter().enumerate() {
            self.kind_labels[index] = t(cx, kind.label_key()).to_string();
        }
        let history_label = t(cx, "lineage.queryHistory");
        self.texts = result
            .items
            .iter()
            .map(|item| {
                let (key, target) = description_key(item);
                let description = match target {
                    Some(target) => t_args(cx, key, &[("target", &target)]).to_string(),
                    None => t(cx, key).to_string(),
                };
                let primary = primary_label(item, &self.prefill.column_name, &history_label);
                (item.id.clone(), ItemTexts { description, primary, runs: None })
            })
            .collect();
    }

    /// The snippets' SQL highlight runs for the current appearance (made once per appearance).
    fn ensure_highlights(&mut self, dark: bool, cx: &App) {
        let Some(result) = &self.result else { return };
        if self.texts.values().all(|texts| texts.runs.as_ref().is_none_or(|(made_dark, _)| *made_dark == dark))
            && result.items.iter().all(|item| {
                item.sql_snippet.is_none() || self.texts.get(&item.id).is_some_and(|texts| texts.runs.is_some())
            })
        {
            return;
        }
        let look = cx.try_global::<EditorSettingsView>().map_or_else(EditorLook::defaults, EditorLook::from_settings);
        let theme = ResolvedEditorTheme::current(&look, None, cx);
        for item in &result.items {
            if let (Some(snippet), Some(texts)) = (&item.sql_snippet, self.texts.get_mut(&item.id)) {
                texts.runs = Some((dark, highlight_runs(snippet, &theme.highlight)));
            }
        }
    }

    /// `copyItem` (`FLD:251-263`): the primary label to the clipboard, the toast, and the check icon
    /// for 1400 ms. gpui's clipboard write cannot fail, so `grid.copyFailed` has no path here.
    pub fn copy_item(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(item) = self.result.as_ref().and_then(|result| result.items.iter().find(|item| item.id == id)) else {
            return;
        };
        let text = primary_label(item, &self.prefill.column_name, &t(cx, "lineage.queryHistory"));
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied_id = Some(id.to_string());
        Toast::show(t(cx, "lineage.copied"), COPIED_TOAST, cx);
        let id = id.to_string();
        self.copied_reset = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_ICON).await;
            let _ = this.update(cx, |this, cx| {
                if this.copied_id.as_deref() == Some(id.as_str()) {
                    this.copied_id = None;
                    cx.notify();
                }
            });
        });
        cx.notify();
    }

    /// `openItemTarget` (`FLD:265-275`): ignored when the item has no table.
    pub fn open_item(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(item) = self.result.as_ref().and_then(|result| result.items.iter().find(|item| item.id == id)) else {
            return;
        };
        let Some(table) = item.table.clone().filter(|table| !table.is_empty()) else { return };
        let non_empty = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
        let target = LineageOpenTarget {
            connection_id: self.prefill.connection_id.clone(),
            database: self.prefill.database.clone(),
            schema: non_empty(&item.schema).or_else(|| non_empty(&self.prefill.schema)),
            catalog: None,
            table_name: table,
            table_type: if item.kind == LineageKind::ViewReference { "VIEW" } else { "TABLE" }.to_string(),
            column_name: non_empty(&item.column)
                .or_else(|| Some(self.prefill.column_name.clone()).filter(|c| !c.is_empty())),
        };
        cx.emit(LineageDialogEvent::OpenTable(target));
    }

    /// Close, Escape, the X, an outside press: cancels the load and closes the layer.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.cancel(cx);
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        // The layer's handle may be the last one, and the emit that follows in this update is lost if
        // the entity is released first (as in the other dialogs).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.emit(LineageDialogEvent::Closed);
        cx.notify();
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum BadgeKind {
    Default,
    Secondary,
    Outline,
}

/// `Badge`: `h-5 rounded-4xl border px-2 py-0.5 text-xs font-medium`; `small` is `text-[10px]`.
fn badge(text: impl Into<SharedString>, kind: BadgeKind, small: bool, theme: &DbxTheme) -> Div {
    let (bg, fg, border) = match kind {
        BadgeKind::Default => (theme.primary, theme.primary_foreground, gpui_kit::rgba(0x00000000)),
        BadgeKind::Secondary => (theme.secondary, theme.secondary_foreground, gpui_kit::rgba(0x00000000)),
        BadgeKind::Outline => (gpui_kit::rgba(0x00000000), theme.foreground, theme.border),
    };
    h_flex()
        .h(ds(20.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .px(ds(8.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(ds(if small { 10. } else { 12. }))
        .line_height(ds(if small { 14. } else { 16. }))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .overflow_hidden()
        .child(text.into())
}

/// `confidenceTone` (`FLD:210-214`): the Tailwind emerald, blue and zinc swatches (no dark variant).
fn confidence_tone(confidence: Confidence) -> (Rgba, Rgba, Rgba) {
    match confidence {
        Confidence::Certain => (rgb(0x059669), rgb(0xecfdf5), rgb(0xa7f3d0)),
        Confidence::Likely => (rgb(0x2563eb), rgb(0xeff6ff), rgb(0xbfdbfe)),
        Confidence::Possible => (rgb(0x52525b), rgb(0xfafafa), rgb(0xe4e4e7)),
    }
}

/// `itemIcon` (`FLD:199-204`).
fn kind_icon(kind: LineageKind) -> IconName {
    match kind {
        LineageKind::ForeignKey => IconName::Link,
        LineageKind::ViewReference => IconName::Eye,
        LineageKind::HistoryReference => IconName::History,
        LineageKind::SameName => IconName::Columns3,
    }
}

fn confidence_slug(confidence: Option<Confidence>) -> &'static str {
    match confidence {
        None => "all",
        Some(Confidence::Certain) => "certain",
        Some(Confidence::Likely) => "likely",
        Some(Confidence::Possible) => "possible",
    }
}

/// An empty state: `flex-col items-center gap-2 rounded-md border py-12 text-sm text-muted-foreground`.
fn empty_state(id: &'static str, text: SharedString, theme: &DbxTheme) -> impl IntoElement {
    v_flex()
        .debug_selector(move || id.to_string())
        .items_center()
        .justify_center()
        .gap_2()
        .py(ds(48.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .text_size(ds(14.))
        .line_height(ds(20.))
        .text_color(theme.muted_foreground)
        .child(icon(IconName::SearchX, 32., theme.muted_foreground))
        .child(text)
}

impl LineageDialog {
    fn header(&self, theme: &DbxTheme, cx: &App) -> impl IntoElement {
        // `DialogHeader border-b px-6 py-4 pr-12` with a `text-lg` title and a `h-5 w-5` link icon.
        h_flex().flex_none().px(ds(24.)).pr(ds(48.)).py(ds(16.)).border_b_1().border_color(theme.border).child(
            h_flex()
                .debug_selector(|| "lineage-title".into())
                .items_center()
                .gap_2()
                .text_size(ds(18.))
                .line_height(ds(18.))
                .font_weight(FontWeight::MEDIUM)
                .child(icon(IconName::Link, 20., theme.foreground))
                .child(t(cx, "lineage.title")),
        )
    }

    /// The target block, the counts and, once loaded, the search and the filter buttons (`FLD:289-316`).
    fn target_block(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let counts = self.result.as_ref().map(|result| summarize_lineage_counts(&result.items));
        let mut name_row = h_flex()
            .mt(ds(4.))
            .min_w_0()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                div()
                    .debug_selector(|| "lineage-target".into())
                    .max_w(ds(520.))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.target_label()),
            )
            .child(badge(self.prefill.database.clone(), BadgeKind::Outline, false, theme));
        if let Some(schema) = self.prefill.schema.clone().filter(|schema| !schema.is_empty()) {
            name_row = name_row.child(badge(schema, BadgeKind::Outline, false, theme));
        }
        let mut top = h_flex().flex_wrap().items_center().justify_between().gap_3().child(
            v_flex()
                .min_w_0()
                .child(
                    div()
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "lineage.targetField")),
                )
                .child(name_row),
        );
        if let Some(counts) = counts {
            let text = |key: &str, n: usize| format!("{} {n}", t(cx, key));
            top = top.child(
                h_flex()
                    .debug_selector(|| "lineage-counts".into())
                    .flex_wrap()
                    .gap_2()
                    .child(badge(text("lineage.certain", counts.certain), BadgeKind::Default, false, theme))
                    .child(badge(text("lineage.likely", counts.likely), BadgeKind::Secondary, false, theme))
                    .child(badge(text("lineage.possible", counts.possible), BadgeKind::Outline, false, theme)),
            );
        }
        let mut block = v_flex()
            .flex_none()
            .px(ds(24.))
            .py(ds(12.))
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.1))
            .child(top);
        if let Some(counts) = counts {
            let total = self.result.as_ref().map_or(0, |result| result.items.len());
            let options = [
                (None, t(cx, "lineage.all"), total),
                (Some(Confidence::Certain), t(cx, "lineage.certain"), counts.certain),
                (Some(Confidence::Likely), t(cx, "lineage.likely"), counts.likely),
                (Some(Confidence::Possible), t(cx, "lineage.possible"), counts.possible),
            ];
            let mut buttons = h_flex().flex_shrink_0().items_center().gap_2().child(div().flex_shrink_0().child(icon(
                IconName::Funnel,
                16.,
                theme.muted_foreground,
            )));
            for (value, label, count) in options {
                let slug = confidence_slug(value);
                let id: &'static str = match slug {
                    "all" => "lineage-filter-all",
                    "certain" => "lineage-filter-certain",
                    "likely" => "lineage-filter-likely",
                    _ => "lineage-filter-possible",
                };
                let weak = cx.entity().downgrade();
                let kind = if self.filter == value { ButtonKind::Primary } else { ButtonKind::Outline };
                buttons = buttons.child(
                    button(id, format!("{label} {count}").into(), kind, false, theme, move |_, _, cx| {
                        let _ = weak.update(cx, |dialog, cx| dialog.set_filter(value, cx));
                    })
                    // `size="sm"` at `h-8 px-3`, `text-[0.8rem]`.
                    .px(ds(12.))
                    .text_size(ds(12.8)),
                );
            }
            let search = h_flex()
                .relative()
                .min_w_0()
                .flex_1()
                .child(div().absolute().left(ds(10.)).top_0().bottom_0().flex().items_center().child(icon(
                    IconName::Search,
                    16.,
                    theme.muted_foreground,
                )))
                .child(
                    div()
                        .debug_selector(|| "lineage-search".into())
                        .w_full()
                        .child(text_input(&self.search_input).pl(ds(32.)).text_size(ds(14.))),
                );
            block = block.child(h_flex().mt(ds(12.)).items_center().gap_2().child(search).child(buttons));
        }
        block
    }

    /// One result row (`FLD:350-382`).
    fn item_row(&self, index: usize, item: &LineageItem, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let (fg, bg, border) = confidence_tone(item.confidence);
        let texts = self.texts.get(&item.id);
        let primary = texts.map(|texts| texts.primary.clone()).unwrap_or_default();
        let description = texts.map(|texts| texts.description.clone()).unwrap_or_default();
        let mono = cx.theme().mono_font_family.clone();
        let copied = self.copied_id.as_deref() == Some(item.id.as_str());
        let (open_id, copy_id) = (item.id.clone(), item.id.clone());
        let (open_weak, copy_weak) = (cx.entity().downgrade(), cx.entity().downgrade());

        let tile = div()
            .mt(ds(2.))
            .flex_shrink_0()
            .size(ds(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(border)
            .bg(bg)
            .child(icon(kind_icon(item.kind), 16., fg));

        let has_table = item.table.as_deref().is_some_and(|table| !table.is_empty());
        let label: gpui_kit::AnyElement = if has_table {
            h_flex()
                .id(SharedString::from(format!("lineage-open-{index}")))
                .debug_selector(move || format!("lineage-open-{index}"))
                .group("lineage-open")
                .min_w_0()
                .max_w(ds(560.))
                .items_center()
                .gap(ds(4.))
                .rounded(ds(2.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.primary)
                .cursor_pointer()
                .hover(|style| style.underline())
                .on_click(move |_, _, cx| {
                    let _ = open_weak.update(cx, |dialog, cx| dialog.open_item(&open_id, cx));
                })
                .child(div().truncate().child(primary))
                .child(div().flex_shrink_0().opacity(0.7).child(icon(IconName::ArrowUpRight, 14., theme.primary)))
                .into_any_element()
        } else {
            div().max_w(ds(560.)).truncate().font_weight(FontWeight::MEDIUM).child(primary).into_any_element()
        };

        let mut title_row = h_flex().min_w_0().flex_wrap().items_center().gap_2().child(label);
        if let Some(schema) = item.schema.clone().filter(|schema| !schema.is_empty()) {
            title_row = title_row.child(badge(schema, BadgeKind::Outline, true, theme));
        }
        title_row = title_row.child(badge(t(cx, item.kind.label_key()), BadgeKind::Outline, true, theme)).child(badge(
            t(cx, item.confidence.label_key()),
            if item.confidence == Confidence::Certain { BadgeKind::Default } else { BadgeKind::Secondary },
            true,
            theme,
        ));

        let mut middle = v_flex().min_w_0().flex_1().child(title_row).child(
            div()
                .mt(ds(4.))
                .text_size(ds(12.))
                .line_height(ds(20.))
                .text_color(theme.muted_foreground)
                .child(description),
        );
        if let Some(snippet) = item.sql_snippet.clone() {
            let runs = texts.and_then(|texts| texts.runs.as_ref()).map(|(_, runs)| runs.clone()).unwrap_or_default();
            // `max-h-20 overflow-auto rounded-md bg-muted/40 p-2 text-xs whitespace-pre-wrap`.
            middle = middle.child(
                div()
                    .id(SharedString::from(format!("lineage-snippet-{index}")))
                    .debug_selector(move || format!("lineage-snippet-{index}"))
                    .mt(ds(8.))
                    .max_h(ds(80.))
                    .overflow_y_scroll()
                    .p(ds(8.))
                    .rounded(theme.radius_md)
                    .bg(with_opacity(theme.muted, 0.4))
                    .font_family(mono)
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.foreground)
                    .child(StyledText::new(snippet).with_highlights(runs)),
            );
        }

        // `Button variant="ghost" size="sm" h-8 w-8 p-0`.
        let copy_button = frame(format!("lineage-copy-{index}"), ButtonVariant::Ghost, false, theme)
            .size(ds(32.))
            .on_click(move |_, _, cx| {
                let _ = copy_weak.update(cx, |dialog, cx| dialog.copy_item(&copy_id, cx));
            })
            .child(if copied {
                icon(IconName::Check, 16., rgb(0x059669))
            } else {
                icon(IconName::Copy, 16., theme.popover_foreground)
            });

        // `rounded-md border bg-background transition-colors hover:bg-muted/25`, `flex items-start gap-3 p-3`.
        let hover = with_opacity(theme.muted, 0.25);
        div()
            .id(SharedString::from(format!("lineage-row-{index}")))
            .debug_selector(move || format!("lineage-row-{index}"))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .hover(move |style| style.bg(hover))
            .child(h_flex().items_start().gap_3().p_3().child(tile).child(middle).child(copy_button))
    }

    /// The scrolling body (`FLD:318-385`): loading, error, empty, or the list.
    fn body(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = v_flex()
            .id("lineage-body")
            .debug_selector(|| "lineage-body".into())
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .px(ds(24.))
            .py(ds(16.));
        if self.loading {
            let text = self.loading_text(cx).unwrap_or_default();
            // `rounded-md border bg-muted/20 p-4`, `text-sm text-muted-foreground tabular-nums`.
            return scroll.child(
                div()
                    .debug_selector(|| "lineage-loading".into())
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .p_4()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .text_color(theme.muted_foreground)
                            .child(spinner("lineage-spinner", 16., theme.muted_foreground))
                            .child(text),
                    ),
            );
        }
        if let Some(error) = self.error() {
            // `rounded-md border border-destructive/30 bg-destructive/5 p-4 text-sm text-destructive`.
            return scroll.child(
                div()
                    .debug_selector(|| "lineage-error".into())
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(with_opacity(theme.destructive, 0.3))
                    .bg(with_opacity(theme.destructive, 0.05))
                    .p_4()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .text_color(theme.destructive)
                    .child(SharedString::from(error.to_string())),
            );
        }
        let Some(result) = &self.result else { return scroll };
        if result.items.is_empty() {
            return scroll.child(empty_state("lineage-empty", t(cx, "lineage.empty"), theme));
        }
        let total = result.items.len();
        let shown = self.shown_items();
        self.ensure_highlights(theme.dark, cx);
        let filtered = summarize_lineage_counts(&shown);
        let (shown_len, label_certain, label_likely, label_possible) =
            (shown.len(), t(cx, "lineage.certain"), t(cx, "lineage.likely"), t(cx, "lineage.possible"));
        let (a, b) = (shown_len.to_string(), total.to_string());
        let mut summary = h_flex()
            .mb(ds(12.))
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(theme.muted_foreground)
            .child(div().debug_selector(|| "lineage-showing".into()).child(t_args(
                cx,
                "lineage.showing",
                &[("shown", &a), ("total", &b)],
            )));
        if shown_len > 0 {
            summary = summary.child(format!(
                "{label_certain} {} · {label_likely} {} · {label_possible} {}",
                filtered.certain, filtered.likely, filtered.possible
            ));
        }
        let mut body = scroll.child(summary);
        if shown.is_empty() {
            return body.child(empty_state("lineage-no-filtered", t(cx, "lineage.noFiltered"), theme));
        }
        let mut list = v_flex().gap_2();
        for (index, item) in shown.iter().enumerate() {
            list = list.child(self.item_row(index, item, theme, cx));
        }
        body = body.child(list);
        body
    }
}

impl Render for LineageDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let loading = self.loading;
        let (entity, outside, close, close_x, cancel, refresh) = (
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
        );
        let height = (window.viewport_size().height * HEIGHT_SHARE)
            .min(ds_px(MAX_HEIGHT, window))
            .max(ds_px(MIN_HEIGHT, window));

        let header = self.header(&theme, cx);
        let target = self.target_block(&theme, cx);
        let body = self.body(&theme, cx);

        // `DialogFooter border-t px-6 py-4`; its `-mx-4 -mb-4` runs past the padding-less content (the
        // surface clips it), as in Vue.
        let first = if loading {
            button_frame("lineage-cancel", ButtonKind::Outline, false, &theme, move |_, _, cx| {
                let _ = cancel.update(cx, |dialog, cx| dialog.cancel(cx));
            })
            .gap(ds(6.))
            .child(icon(IconName::X, 16., theme.foreground))
            .child(t(cx, "lineage.cancel"))
        } else {
            button_frame("lineage-refresh", ButtonKind::Outline, false, &theme, move |_, window, cx| {
                let _ = refresh.update(cx, |dialog, cx| dialog.refresh(window, cx));
            })
            .gap(ds(6.))
            .child(icon(IconName::RefreshCw, 16., theme.foreground))
            .child(t(cx, "lineage.refresh"))
        };
        let footer_row = footer(&theme)
            .flex_none()
            // `footer()` is `w-full`; `-mx-4` widens a stretched box (width auto), not a 100% one.
            .w_auto()
            .px(ds(24.))
            .ml(ds(-16.))
            .mr(ds(-16.))
            .mb(ds(-16.))
            .child(first)
            .child(button(
                "lineage-close",
                t(cx, "common.close"),
                ButtonKind::Primary,
                false,
                &theme,
                move |_, window, cx| {
                    let _ = close.update(cx, |dialog, cx| dialog.close(window, cx));
                },
            ));

        let content = v_flex()
            .id("lineage-dialog")
            .debug_selector(|| "lineage-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = entity.update(cx, |dialog, cx| dialog.close(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                // A prompt stacked above the dialog takes the clicks.
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| dialog.close(window, cx));
                }
            })
            .child(header)
            // `flex min-h-0 flex-col overflow-hidden`.
            .child(v_flex().min_h_0().flex_1().overflow_hidden().child(target).child(body))
            .child(footer_row)
            .child(
                // `DialogClose`: `absolute top-4 right-4 rounded-md p-0.5 hover:bg-secondary`, a 16 px X.
                div()
                    .id("lineage-close-x")
                    .debug_selector(|| "lineage-close-x".into())
                    .absolute()
                    .top(ds(16.))
                    .right(ds(16.))
                    .p(ds(2.))
                    .rounded(theme.radius_md)
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.secondary))
                    .on_click(move |_, window, cx| {
                        let _ = close_x.update(cx, |dialog, cx| dialog.close(window, cx));
                    })
                    .child(icon(IconName::X, 16., theme.foreground)),
            );

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("lineage-surface")
                .debug_selector(|| "lineage-surface".into())
                .relative()
                .w(ds(DIALOG_WIDTH))
                .max_w_full()
                .h(height)
                .overflow_hidden()
                .bg(theme.background)
                .text_color(theme.foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .shadow_lg()
                .child(content)
                .focus_trap("lineage-trap", &self.focus),
        )
    }
}

/// Opens the dialog in the overlay dialog layer of `window` (the workspace's entry point, Task 5).
/// `None` when the window has no layer or a dialog is already open in it.
pub fn open_lineage_dialog(
    prefill: LineagePrefill,
    config: Option<ConnectionConfig>,
    backend: Rc<dyn LineageBackend>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<LineageDialog>> {
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| LineageDialog::new(prefill, config, backend, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    window.focus(&dialog.read(cx).focus.clone(), cx);
    Some(dialog)
}
