//! The Quick Open dialog (`components/quick-open/QuickOpenDialog.vue`, 215 lines) and the loading
//! `useQuickOpen` does around it: the external SQL files (`loadExternalSqlFiles`, `:322-380`) and the
//! debounced remote table search (`:575-660`).
//!
//! Layout (`QOD:119-175`): `max-w-2xl p-0 gap-0` card; a `px-4 py-3` header with a 20 px Command icon
//! and the borderless input; the list `max-h-[400px]`, rows `px-4 py-2` on a `divide-y`, the selected
//! row on `--info-bg` with a 3 px `--info` bar; the `px-4 py-2 text-xs` footer with the count and the
//! three key hints. The list is a measured, virtualised `list()` so a long tree stays cheap; its box
//! has the definite height the rows add up to, capped at 400.
//!
//! Threading: the folder scan and the table search go through [`QuickOpenBackend`] on the dbx-core
//! runtime; both are tagged with a generation, and an answer for an older query or an earlier open is
//! dropped (`remoteSearchGeneration`, `sqlFilesLoadGeneration`). The debounce is a GPUI timer.
//!
//! Logs: none; there is nothing to log but names.

use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, list, point, prelude::*, px, svg, App, BoxShadow, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    HighlightStyle, Hsla, ListAlignment, ListState, Render, Rgba, SharedString, StyledText, Subscription, Task, Window,
};

use super::backend::{CoreQuickOpenBackend, QuickOpenBackend, QuickOpenTestBackend};
use super::items::{
    collect_sql_files, folder_name_from_path, remote_item, sql_file_items, ConnectionRef, ItemKind, QuickOpenItem,
    SqlFileHit,
};
use super::matcher::highlight_segments;
use super::model::{
    interleave_contexts, MatchedItem, QuickOpenModel, SearchTarget, REMOTE_SEARCH_CONCURRENCY,
    REMOTE_SEARCH_DEBOUNCE_MS, REMOTE_SEARCH_MAX_RESULTS, REMOTE_SEARCH_MIN_QUERY_LENGTH,
    REMOTE_SEARCH_RESULTS_PER_REQUEST,
};
use crate::i18n::t;
use crate::icons::IconName;
use crate::services::Services;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::capture_list_keys;
use crate::workspace::metrics::{ds, ds_px};

/// `max-w-2xl`.
pub const DIALOG_WIDTH: f32 = 672.;
/// `max-h-[400px]`.
pub const LIST_MAX_HEIGHT: f32 = 400.;
/// A row without a description: `py-2` around the 24 px type badge (`text-xs px-2 py-1`), which is
/// taller than the 20 px `text-sm` label line (`QOD:158,176`).
pub const ROW_HEIGHT: f32 = 40.;
/// A row with a description: plus one `text-xs` line (16 px).
const ROW_HEIGHT_WITH_DESCRIPTION: f32 = 52.;
/// The `divide-y` border between two rows.
const DIVIDER: f32 = 1.;
/// The empty state: `px-4 py-8` around one 24 px line.
const EMPTY_HEIGHT: f32 = 88.;

/// What the workspace gives the dialog when it opens.
#[derive(Clone, Default)]
pub struct OpenSources {
    pub tree: Vec<QuickOpenItem>,
    pub library: Vec<QuickOpenItem>,
    /// `getSqlFileFolderPaths()` and `getSqlFileFilter()`.
    pub folders: Vec<String>,
    pub filter: String,
    pub connections: Vec<ConnectionRef>,
    /// The connections the remote search may ask, in priority order, with the databases to try.
    pub targets: Vec<SearchTarget>,
}

impl std::fmt::Debug for OpenSources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Counts only.
        f.debug_struct("OpenSources")
            .field("tree", &self.tree.len())
            .field("library", &self.library.len())
            .field("folders", &self.folders.len())
            .field("connections", &self.connections.len())
            .field("targets", &self.targets.len())
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub enum QuickOpenEvent {
    /// `emit("select", item)`: the workspace closes the dialog and acts on the item.
    Select(QuickOpenItem),
}

pub struct QuickOpenDialog {
    model: QuickOpenModel,
    rows: Vec<MatchedItem>,
    input: Entity<InputState>,
    list: ListState,
    backend: Rc<dyn QuickOpenBackend>,
    connections: Vec<ConnectionRef>,
    targets: Vec<SearchTarget>,
    open: bool,
    /// `sqlFilesLoadGeneration`: bumps on every open and close.
    files_generation: u64,
    /// `remoteSearchGeneration`: bumps on every keystroke.
    remote_generation: u64,
    files_task: Option<Task<()>>,
    remote_task: Option<Task<()>>,
    _subscription: Subscription,
}

impl std::fmt::Debug for QuickOpenEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Select(item) = self;
        f.debug_tuple("Select").field(item).finish()
    }
}

impl EventEmitter<QuickOpenEvent> for QuickOpenDialog {}

/// The backend: the test seam when set, else the app's (`None` without services).
pub fn backend_for(cx: &App) -> Option<Rc<dyn QuickOpenBackend>> {
    if let Some(test) = cx.try_global::<QuickOpenTestBackend>() {
        return Some(test.0.clone());
    }
    let services = cx.try_global::<Services>()?;
    Some(Rc::new(CoreQuickOpenBackend::new(services)))
}

/// `--info` and `--info-bg` (`tokens.css:149-151`, `:202-204`).
fn info_colors(theme: &DbxTheme) -> (Rgba, Rgba) {
    let (info, alpha) = if theme.dark {
        (Rgba { r: 96. / 255., g: 165. / 255., b: 250. / 255., a: 1. }, 0.16)
    } else {
        (Rgba { r: 37. / 255., g: 99. / 255., b: 235. / 255., a: 1. }, 0.12)
    };
    (info, with_opacity(info, alpha))
}

/// The height the rows add up to (`px-4 py-2` rows on a `divide-y`).
pub fn rows_height(rows: &[MatchedItem]) -> f32 {
    if rows.is_empty() {
        return EMPTY_HEIGHT;
    }
    let sum: f32 = rows
        .iter()
        .map(|row| if row.item.description.is_some() { ROW_HEIGHT_WITH_DESCRIPTION } else { ROW_HEIGHT })
        .sum();
    sum + DIVIDER * (rows.len() - 1) as f32
}

/// Byte ranges of the highlighted runs of `label`.
fn highlight_ranges(label: &str, indices: &[usize]) -> Vec<Range<usize>> {
    let mut at = 0;
    let mut ranges = Vec::new();
    for (text, on) in highlight_segments(label, indices) {
        let end = at + text.len();
        if on {
            ranges.push(at..end);
        }
        at = end;
    }
    ranges
}

impl QuickOpenDialog {
    pub fn new(backend: Rc<dyn QuickOpenBackend>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "quickOpen.placeholder")));
        let subscription =
            cx.subscribe_in(&input, window, |this: &mut Self, input, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    this.query_changed(&text, cx);
                }
                // `handleKeyDown`: Enter takes the selected row, if any.
                InputEvent::PressEnter { .. } => this.choose_selected(cx),
                _ => {}
            });
        Self {
            model: QuickOpenModel::default(),
            rows: Vec::new(),
            input,
            list: ListState::new(0, ListAlignment::Top, ds_px(400., window)),
            backend,
            connections: Vec::new(),
            targets: Vec::new(),
            open: false,
            files_generation: 0,
            remote_generation: 0,
            files_task: None,
            remote_task: None,
            _subscription: subscription,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn query(&self) -> &str {
        self.model.query()
    }

    pub fn selected(&self) -> usize {
        self.model.selected()
    }

    pub fn rows(&self) -> &[MatchedItem] {
        &self.rows
    }

    /// The first row the list shows (a scroll position the tests can compare).
    pub fn scroll_top_item(&self) -> usize {
        self.list.logical_scroll_top().item_ix
    }

    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    /// `watch(props.open)` true: the query clears, the sources are the ones of this moment, the
    /// external SQL files load, and the input takes the focus.
    pub fn open(&mut self, sources: OpenSources, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.connections = sources.connections;
        self.targets = sources.targets;
        self.model = QuickOpenModel::with_sources(sources.tree, sources.library);
        self.remote_generation += 1;
        self.remote_task = None;
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.model.set_query("");
        self.refresh(cx);
        self.load_sql_files(sources.folders, sources.filter, cx);
        let input = self.input.clone();
        cx.defer_in(window, move |_, window, cx| input.update(cx, |input, cx| input.focus(window, cx)));
        cx.notify();
    }

    /// The tree or the library changed while the dialog is open (`allItems` and `sqlLibraryAllItems`
    /// are computeds): the list ranks again over the new sources and keeps its scroll position.
    pub fn set_sources(&mut self, tree: Vec<QuickOpenItem>, library: Vec<QuickOpenItem>, cx: &mut Context<Self>) {
        if !self.open || (self.model.tree == tree && self.model.library == library) {
            return;
        }
        self.model.tree = tree;
        self.model.library = library;
        self.refresh_in_place(cx);
    }

    /// The dialog closed (an item taken, Escape, a press outside): pending loads are dropped.
    pub fn closed(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.files_generation += 1;
        self.remote_generation += 1;
        self.files_task = None;
        self.remote_task = None;
        cx.notify();
    }

    /// Types `text` into the input, as a keystroke would.
    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
        self.query_changed(text, cx);
    }

    /// Ranks the sources again and shows the answer from the top (a new query, a new open).
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.rows = self.model.filtered();
        self.list.reset(self.rows.len());
        cx.notify();
    }

    /// [`Self::refresh`] for a source that changed under the same query (a remote answer, the folder
    /// scan, a tree that loaded): Vue re-renders in place and keeps `scrollTop`.
    fn refresh_in_place(&mut self, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top();
        self.rows = self.model.filtered();
        self.list.reset(self.rows.len());
        self.list.scroll_to(top);
        cx.notify();
    }

    /// The `searchQuery` watcher (`:623-660`).
    fn query_changed(&mut self, text: &str, cx: &mut Context<Self>) {
        if text == self.model.query() {
            return;
        }
        self.model.set_query(text);
        self.remote_generation += 1;
        let generation = self.remote_generation;
        self.remote_task = None;
        self.model.remote.clear();
        self.refresh(cx);

        let query = text.trim().to_string();
        if query.encode_utf16().count() < REMOTE_SEARCH_MIN_QUERY_LENGTH {
            return;
        }
        let contexts = interleave_contexts(&self.targets);
        if contexts.is_empty() {
            return;
        }
        let backend = self.backend.clone();
        let connections = self.connections.clone();
        self.remote_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(REMOTE_SEARCH_DEBOUNCE_MS)).await;
            if this.update(cx, |this, _| this.remote_generation != generation).unwrap_or(true) {
                return;
            }
            let searches = contexts.iter().cloned().enumerate().map(|(index, (connection_id, database))| {
                let future = backend.search_tables(
                    connection_id.clone(),
                    database.clone(),
                    query.clone(),
                    REMOTE_SEARCH_RESULTS_PER_REQUEST,
                );
                async move { (index, connection_id, database, future.await) }
            });
            let mut running = futures::stream::iter(searches).buffer_unordered(REMOTE_SEARCH_CONCURRENCY);
            let mut groups: Vec<Vec<QuickOpenItem>> = vec![Vec::new(); contexts.len()];
            while let Some((index, connection_id, database, result)) = running.next().await {
                // A failed request leaves the others' results alone.
                let Ok(tables) = result else { continue };
                let Some(connection) = connections.iter().find(|connection| connection.id == connection_id) else {
                    continue;
                };
                groups[index] = tables
                    .iter()
                    .take(REMOTE_SEARCH_RESULTS_PER_REQUEST)
                    .map(|table| remote_item(table, connection, &database))
                    .collect();
                let merged: Vec<QuickOpenItem> =
                    groups.iter().flatten().take(REMOTE_SEARCH_MAX_RESULTS).cloned().collect();
                let stale = this
                    .update(cx, |this, cx| {
                        if this.remote_generation != generation {
                            return true;
                        }
                        this.model.remote = merged;
                        this.refresh_in_place(cx);
                        false
                    })
                    .unwrap_or(true);
                if stale {
                    return;
                }
            }
        }));
    }

    /// `loadExternalSqlFiles`: every folder is scanned in turn, a failing folder is skipped, and the
    /// answer lands only if no newer open happened meanwhile.
    fn load_sql_files(&mut self, folders: Vec<String>, filter: String, cx: &mut Context<Self>) {
        self.files_generation += 1;
        let generation = self.files_generation;
        self.files_task = None;
        if folders.is_empty() {
            return;
        }
        let backend = self.backend.clone();
        self.files_task = Some(cx.spawn(async move |this, cx| {
            let mut hits: Vec<SqlFileHit> = Vec::new();
            for folder in folders {
                let Ok(entries) = backend.list_sql_files(folder.clone(), filter.clone()).await else { continue };
                collect_sql_files(&entries, &folder_name_from_path(&folder), &mut hits);
            }
            let items = sql_file_items(&hits);
            let _ = this.update(cx, |this, cx| {
                if this.files_generation != generation {
                    return;
                }
                this.model.sql_files = items;
                this.refresh_in_place(cx);
            });
        }));
    }

    /// Enter: the selected row, if there is one.
    pub fn choose_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(selected) = self.rows.get(self.model.selected()) {
            cx.emit(QuickOpenEvent::Select(selected.item.clone()));
        }
    }

    pub fn select_next(&mut self, cx: &mut Context<Self>) {
        self.model.select_next(self.rows.len());
        cx.notify();
    }

    pub fn select_previous(&mut self, cx: &mut Context<Self>) {
        self.model.select_previous();
        cx.notify();
    }

    fn render_row(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let Some(row) = self.rows.get(ix) else { return div().into_any_element() };
        let theme = DbxTheme::get(cx);
        let (info, info_bg) = info_colors(&theme);
        let selected = ix == self.model.selected();
        let item = row.item.clone();
        let ranges = highlight_ranges(&item.label, &row.indices);
        let highlight = HighlightStyle {
            background_color: Some(Hsla::from(theme.warning_bg)),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let runs: Vec<(Range<usize>, HighlightStyle)> = ranges.into_iter().map(|range| (range, highlight)).collect();
        let icon = match item.kind {
            ItemKind::SqlFile => Some(IconName::FileCode),
            ItemKind::SqlLibraryFile => Some(IconName::FileText),
            _ => None,
        };
        let select = item.clone();
        let rem = window.rem_size();
        div()
            .id(("quick-open-row", ix))
            .debug_selector(move || format!("quick-open-row-{ix}"))
            .w_full()
            .px(ds(16.))
            .py(ds(8.))
            .cursor_pointer()
            .when(ix > 0, |row| row.border_t_1().border_color(theme.border))
            .when(selected, |row| {
                row.bg(info_bg).shadow(vec![BoxShadow {
                    color: Hsla::from(info),
                    offset: point(ds(3.).to_pixels(rem), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(0.),
                    inset: true,
                }])
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered && this.model.selected() != ix {
                    this.model.select(ix);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(QuickOpenEvent::Select(select.clone()))))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(ds(12.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(ds(8.))
                            .children(icon.map(|icon| {
                                svg().path(icon.path()).size(ds(16.)).flex_shrink_0().text_color(theme.muted_foreground)
                            }))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(ds(14.))
                                            .line_height(ds(20.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(
                                                StyledText::new(SharedString::from(item.label.clone()))
                                                    .with_highlights(runs),
                                            ),
                                    )
                                    .children(item.description.clone().map(|description| {
                                        div()
                                            .truncate()
                                            .text_size(ds(12.))
                                            .line_height(ds(16.))
                                            .text_color(theme.muted_foreground)
                                            .child(description)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .rounded(ds(4.))
                            .bg(theme.muted)
                            .px(ds(8.))
                            .py(ds(4.))
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .text_color(theme.muted_foreground)
                            .whitespace_nowrap()
                            .child(t(cx, item.kind.label_key())),
                    ),
            )
            .into_any_element()
    }
}

impl Render for QuickOpenDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let muted = theme.muted_foreground;
        let kbd = |label: &'static str| {
            div()
                .rounded(ds(4.))
                .bg(theme.muted)
                .px(ds(8.))
                .py(ds(4.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .child(label)
        };
        let header = h_flex()
            .items_center()
            .gap(ds(12.))
            .px(ds(16.))
            .py(ds(12.))
            .border_b_1()
            .border_color(theme.border)
            .child(svg().path(IconName::Command.path()).size(ds(20.)).flex_shrink_0().text_color(muted))
            .child(
                div().flex_1().child(
                    Input::new(&self.input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .p_0()
                        .text_size(ds(14.)),
                ),
            );

        let body = if self.rows.is_empty() {
            let key =
                if self.model.query().trim().is_empty() { "quickOpen.emptyPlaceholder" } else { "quickOpen.noResults" };
            div()
                .id("quick-open-empty")
                .debug_selector(|| "quick-open-empty".into())
                .px(ds(16.))
                .py(ds(32.))
                .flex()
                .justify_center()
                .text_size(ds(16.))
                .line_height(ds(24.))
                .text_color(muted)
                .child(t(cx, key))
                .into_any_element()
        } else {
            list(self.list.clone(), cx.processor(|this, ix: usize, window, cx| this.render_row(ix, window, cx)))
                .size_full()
                .into_any_element()
        };
        let height = rows_height(&self.rows).min(LIST_MAX_HEIGHT);

        let footer = h_flex()
            .items_center()
            .justify_between()
            .px(ds(16.))
            .py(ds(8.))
            .border_t_1()
            .border_color(theme.border)
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(muted)
            .child(div().debug_selector(|| "quick-open-count".into()).child(format!(
                "{} {}",
                self.rows.len(),
                t(cx, "quickOpen.results")
            )))
            .child(
                h_flex()
                    .gap(ds(16.))
                    .child(h_flex().gap(ds(4.)).items_center().child(kbd("↑↓")).child(t(cx, "quickOpen.navigate")))
                    .child(h_flex().gap(ds(4.)).items_center().child(kbd("⏎")).child(t(cx, "quickOpen.select")))
                    .child(h_flex().gap(ds(4.)).items_center().child(kbd("ESC")).child(t(cx, "quickOpen.close"))),
            );

        let root = v_flex()
            .id("quick-open")
            .debug_selector(|| "quick-open".into())
            .w_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(
                div().debug_selector(|| "quick-open-list".into()).w_full().h(ds(height)).overflow_hidden().child(body),
            )
            .child(footer);
        // The arrows would move the caret of the single-line input: take them first (`handleKeyDown`).
        capture_list_keys(root, cx, |this, key, _, cx| match key {
            crate::widgets::searchable_select::ListKey::Down => {
                this.select_next(cx);
                true
            }
            crate::widgets::searchable_select::ListKey::Up => {
                this.select_previous(cx);
                true
            }
            _ => false,
        })
    }
}
