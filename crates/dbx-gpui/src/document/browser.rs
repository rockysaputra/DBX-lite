//! The collection browser of a `mongo` tab (`DocumentBrowser.vue`, "DB" below), P5.5 Task 6: the shell and the
//! documents-to-grid mapping. The load, count, save and cancel flows are Task 7 and 8; they drive this entity
//! through the setters and [`DocumentBrowser::apply_documents`].
//!
//! Layout (`DB:2348-2398`, `:2540-2583`): a 36 px header (`px-3 gap-1 text-xs`) with the view toggle, the
//! documents label, a spacer, the grid's Columns trigger and the view-options wrench (drawn disabled, R14);
//! below it the loading view while a first page loads, or the `DataGrid` (`context="results"`,
//! `mongoCollectionGrid`). The table view never hides the grid for an error (`DB:2551-2552`: the grid shows
//! whenever the page is not loading its first columns); a load error shows as the `ErrorBanner` banner
//! (`ErrorBanner.vue`, `DB:2936`, the only error surface of this browser) under the grid. Before a first page
//! exists (a failed connect or load, a stopped first load) the centred body offers Retry, the control Vue's
//! remount (`onMounted`, `DB:2269-2290`) and the grid's Refresh give. The document view is P5.6 (R6): the
//! table view always shows.
//!
//! Threading: a page is mapped to grid rows on `cx.background_spawn` and installed only when its generation is
//! still the newest ([`DocumentBrowser::apply_documents`]).

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use dbx_app::documents::FindRequest;
use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, AnyElement, AnyView, App, ClipboardItem, Context, Entity, EventEmitter, FontWeight, IntoElement,
    Render, Task, WeakEntity, Window,
};
use serde_json::{json, Value};

use super::export::{ExportInputs, MongoFullExport, SharedExportInputs};
use super::grid_rows::{commit_loaded_documents, to_compact_result, GridRows};
use super::load::{load_page, CoreDocumentBackend, DocumentBackend, LoadedPage};
use super::provider::{documents_label, query_preview, sort_input_for_column};
use super::query_input::{current_document_filter_json, current_document_sort_json};
use super::save::{CoreDocumentWriter, DocumentWriter, MongoSaveHandler};
use super::state_rules::{activation_load, ActivationLoad, LoadSignature};
use super::tab::DocumentTarget;
use super::totals::{
    can_go_next_document_page, clamp_document_page, resolve_document_query_totals, CountRequestKey, PageOptions,
};
use crate::connection_dialog::footer::on_runtime;
use crate::grid::edit::save::SaveBinding;
use crate::grid::edit::EditTarget;
use crate::grid::export::{ExportSetup, ExportTable};
use crate::grid::{
    CompactResult, CountProvider, DataGrid, DataGridEvent, FooterProps, GridContext, GridSource, SortDir,
};
use crate::i18n::{t, I18n};
use crate::icons::IconName;
use crate::query::executor::Executor;
use crate::query::result_pane::{icon, spinner};
use crate::query::rules::normalize_page_size;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;
use crate::workspace::title_bar::Toast;
use crate::workspace::with_tooltip;

/// `h-9`.
pub const HEADER_HEIGHT: f32 = 36.;

/// The `grid.copied` toast of the error copy button.
const COPIED_TOAST: std::time::Duration = std::time::Duration::from_millis(2_000);

/// The browser told the workspace its tab-visible state changed (activity, pending count).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocumentBrowserEvent {
    StateChanged,
    /// The user asked to try again before any page loaded: the workspace connects and starts a browser
    /// that never started, a started one loads page 0 itself.
    RetryRequested,
}

/// Why a page loads (`load`'s callers, `DB:1519-1752`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadIntent {
    Open,
    Refresh,
    Page,
    Conditions,
    Sort,
}

/// `viewMode` (`mongoViewMode`): always `Table` until a document view slot exists (R6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Table,
    Document,
}

/// What P5.6 gets to build the document view from.
#[derive(Clone)]
pub struct DocumentViewArgs {
    pub browser: WeakEntity<DocumentBrowser>,
    pub target: DocumentTarget,
}

pub type DocumentViewFactory = Rc<dyn Fn(&DocumentViewArgs, &mut Window, &mut Context<DocumentBrowser>) -> AnyView>;

/// The views a later plan plugs into the browser. P5.6 sets `document_view` in [`browser_slots`] and adds its own
/// `query_bar` field.
#[derive(Clone, Default)]
pub struct BrowserSlots {
    pub document_view: Option<DocumentViewFactory>,
}

/// The slots this build ships: none, so the table view is the only one.
pub fn browser_slots(_services: &Services) -> BrowserSlots {
    BrowserSlots::default()
}

pub struct DocumentBrowser {
    target: DocumentTarget,
    services: Services,
    executor: Executor,
    config: Option<ConnectionConfig>,
    slots: BrowserSlots,
    active: bool,
    started: bool,
    closed: bool,
    error: Option<String>,
    view_mode: ViewMode,
    /// The page on screen: the source of every save and copy.
    documents: Arc<Vec<Value>>,
    documents_revision: u64,
    /// `lastGridColumns` / `lastGridColumnTypes`.
    columns: Vec<String>,
    column_types: Vec<String>,
    result: Option<Arc<CompactResult>>,
    /// Bumped per [`Self::apply_documents`]: a mapped page is dropped when it is no longer the newest.
    apply_generation: u64,
    grid: Option<Entity<DataGrid>>,
    pending_source: Option<GridSource>,
    _grid_subscription: Option<gpui_kit::Subscription>,
    filter_input: String,
    sort_input: String,
    total: Option<u64>,
    total_exact: bool,
    pagination_total: Option<u64>,
    total_loading: bool,
    count_provider: Option<CountProvider>,
    page: usize,
    page_size: usize,
    loading: bool,
    cancelling: bool,
    run_id: Option<String>,
    loading_started: Option<Instant>,
    _ticker: Option<Task<()>>,
    backend: Arc<dyn DocumentBackend>,
    /// The write seam of the grid save (P5.5 T8; P5.6 reuses it).
    writer: Arc<dyn DocumentWriter>,
    /// What an "Export all" reads when it starts: the typed filter and sort and the grid columns.
    export_inputs: SharedExportInputs,
    /// Bumped by every load, cancel and close: an answer of an older one is dropped.
    generation: u64,
    /// The extended-JSON page copy reads (`DB:1573`).
    copy_documents: Option<Arc<Vec<Value>>>,
    /// What the page on screen was loaded under; `Some` only after a load completed.
    count_key: Option<CountRequestKey>,
    /// The exact count in flight (R9): its own execution id.
    count_execution: Option<String>,
    held: Option<LoadSignature>,
    payload_kept: bool,
    last_load_failed: bool,
    /// The footer's `revision` (`resultGridRevision`): bumped when the query changes (a new filter or sort), so
    /// the grid drops the exact count it kept for the old one.
    footer_revision: u64,
    /// The first load was stopped before any page showed: the body offers Refresh (Vue's empty grid has its own).
    stopped: bool,
}

impl EventEmitter<DocumentBrowserEvent> for DocumentBrowser {}

impl DocumentBrowser {
    /// `with_slots(.., browser_slots(&services))`.
    pub fn new(
        target: DocumentTarget,
        services: Services,
        executor: Executor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let slots = browser_slots(&services);
        Self::with_slots(target, services, executor, slots, window, cx)
    }

    pub fn with_slots(
        target: DocumentTarget,
        services: Services,
        executor: Executor,
        slots: BrowserSlots,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let page_size = cx
            .try_global::<EditorSettingsView>()
            .cloned()
            .unwrap_or_else(EditorSettingsView::defaults)
            .table_open_page_size();
        let backend: Arc<dyn DocumentBackend> = Arc::new(CoreDocumentBackend::new(services.state.clone()));
        let writer: Arc<dyn DocumentWriter> = Arc::new(CoreDocumentWriter::new(
            services.state.clone(),
            target.connection_id.clone(),
            target.database.clone(),
            target.collection.clone(),
        ));
        let weak = cx.weak_entity();
        // `countTotalRows` of the footer (R9).
        let count_provider: CountProvider = Rc::new(move |cx: &mut App| {
            weak.update(cx, |this, cx| this.count_total_rows(cx)).unwrap_or_else(|_| Task::ready(Ok(None)))
        });
        Self {
            target,
            services,
            executor,
            config: None,
            slots,
            active: false,
            started: false,
            closed: false,
            error: None,
            view_mode: ViewMode::Table,
            documents: Arc::new(Vec::new()),
            documents_revision: 0,
            columns: Vec::new(),
            column_types: Vec::new(),
            result: None,
            apply_generation: 0,
            grid: None,
            pending_source: None,
            _grid_subscription: None,
            filter_input: String::new(),
            sort_input: String::new(),
            total: None,
            total_exact: true,
            pagination_total: None,
            total_loading: false,
            count_provider: Some(count_provider),
            page: 0,
            page_size,
            loading: false,
            cancelling: false,
            run_id: None,
            loading_started: None,
            _ticker: None,
            backend,
            writer,
            export_inputs: SharedExportInputs::default(),
            generation: 0,
            copy_documents: None,
            count_key: None,
            count_execution: None,
            held: None,
            payload_kept: true,
            last_load_failed: false,
            footer_revision: 0,
            stopped: false,
        }
    }

    pub fn set_connection(&mut self, config: Option<ConnectionConfig>, _cx: &mut Context<Self>) {
        self.config = config;
    }

    /// The runtime seam (the tests drive the browser through a fake).
    pub fn set_backend(&mut self, backend: Arc<dyn DocumentBackend>) {
        self.backend = backend;
    }

    /// The write seam: the tests drive the save through a fake.
    pub fn set_writer(&mut self, writer: Arc<dyn DocumentWriter>) {
        self.writer = writer;
    }

    /// The writer of this collection's documents (`CoreDocumentWriter`); P5.6's document view saves through it.
    pub fn writer(&self) -> Arc<dyn DocumentWriter> {
        self.writer.clone()
    }

    /// `onMounted` (`DB:2269-2301`): the caller ensured the connection; page 0 loads.
    pub fn start(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.started = true;
        self.load(0, LoadIntent::Open, cx)
    }

    pub fn target(&self) -> &DocumentTarget {
        &self.target
    }

    pub fn services(&self) -> &Services {
        &self.services
    }

    pub fn slots(&self) -> &BrowserSlots {
        &self.slots
    }

    // ---- accessors ----

    pub fn view_mode(&self) -> ViewMode {
        self.view_mode
    }

    /// The page on screen, the source of every save and copy.
    pub fn documents(&self) -> &Arc<Vec<Value>> {
        &self.documents
    }

    pub fn grid(&self) -> Option<&Entity<DataGrid>> {
        self.grid.as_ref()
    }

    pub fn filter_input(&self) -> &str {
        &self.filter_input
    }

    pub fn sort_input(&self) -> &str {
        &self.sort_input
    }

    pub fn total(&self) -> Option<u64> {
        self.total
    }

    pub fn total_is_exact(&self) -> bool {
        self.total_exact
    }

    pub fn page(&self) -> usize {
        self.page
    }

    pub fn page_size(&self) -> usize {
        self.page_size
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn pagination_total(&self) -> Option<u64> {
        self.pagination_total
    }

    /// `canGoNextDocumentPage` (`DB:262-273`).
    pub fn can_go_next_page(&self) -> bool {
        can_go_next_document_page(self.page, self.page_size, self.documents.len(), self.pagination_total)
    }

    /// `documentPageCount` (`DB:263`).
    pub fn page_count(&self) -> Option<usize> {
        self.pagination_total.map(|total| (total.div_ceil(self.page_size.max(1) as u64)).max(1) as usize)
    }

    pub fn config(&self) -> Option<&ConnectionConfig> {
        self.config.as_ref()
    }

    pub fn executor(&self) -> &Executor {
        &self.executor
    }

    pub fn clear_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    /// Bumped whenever a page is applied (P5.6 compares it and `Arc::ptr_eq` on [`Self::documents`]).
    pub fn documents_revision(&self) -> u64 {
        self.documents_revision
    }

    /// The columns of the grid on screen (`lastGridColumns`).
    pub fn grid_columns(&self) -> &[String] {
        &self.columns
    }

    /// `documentStoreLabels.documentsLabel` (`DB:285`): the total, with `≈` while it is not exact.
    pub fn documents_label_text(&self, cx: &App) -> String {
        let i18n = cx.try_global::<I18n>().cloned();
        documents_label(self.total.unwrap_or(0), self.total_exact, &|key: &str, args: &[(&str, &str)]| match &i18n {
            Some(i18n) => i18n.translate(key, args),
            None => key.to_owned(),
        })
    }

    /// The Document toggle is enabled once a document view slot exists (R6).
    pub fn document_toggle_enabled(&self) -> bool {
        self.slots.document_view.is_some()
    }

    /// `documentLoadCancelling`.
    pub fn is_cancelling(&self) -> bool {
        self.cancelling
    }

    /// A failed connect shows in the browser (`SO:380-405` does the same for a data tab).
    pub fn show_error(&mut self, message: &str, cx: &mut Context<Self>) {
        self.error = Some(message.to_string());
        cx.notify();
    }

    /// Unsaved edits of the grid (`tab.pendingDataChangeCount`).
    pub fn pending_change_count(&self, cx: &App) -> usize {
        self.grid.as_ref().map_or(0, |grid| grid.read(cx).pending().count())
    }

    /// The tab comes to the front. A tab whose rows were dropped while hidden reloads its page, as Vue restores
    /// after an eviction (`restoreDocumentBrowserState` finds no `data`, so `DB:131-134` falls through to a load).
    pub fn on_activated(&mut self, cx: &mut Context<Self>) {
        self.active = true;
        if self.started && !self.closed && !self.payload_kept {
            self.load(self.page, LoadIntent::Open, cx).detach();
        }
    }

    /// The rows this tab holds, for the workspace's hidden-tab bound.
    pub fn holds_payload(&self) -> bool {
        self.payload_kept && !self.documents.is_empty()
    }

    pub fn on_deactivated(&mut self, _cx: &mut Context<Self>) {
        self.active = false;
    }

    /// The tab closes: the load and the count are cancelled, a page being mapped or answering is dropped, and
    /// the documents go.
    pub fn close(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.closed = true;
        self.apply_generation += 1;
        self.generation += 1;
        self.loading = false;
        self._ticker = None;
        self.count_key = None;
        self.documents = Arc::new(Vec::new());
        self.copy_documents = None;
        let cancels: Vec<_> = [self.run_id.take(), self.count_execution.take()]
            .into_iter()
            .flatten()
            .map(|id| self.cancel_run(id))
            .collect();
        cx.spawn(async move |_, _| {
            for cancel in cancels {
                let _ = cancel.await;
            }
        })
    }

    /// `backend.cancel(id)` on the runtime. The request is sent right away; awaiting the result is optional.
    fn cancel_run(&self, execution_id: String) -> impl std::future::Future<Output = Result<bool, String>> {
        on_runtime(self.backend.cancel(execution_id))
    }

    /// A load or save is running (feeds `TabActivity.is_executing`).
    pub fn is_executing(&self) -> bool {
        self.loading
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error.as_deref()
    }

    // ---- state the load flows drive (Task 7) ----

    /// The WHERE-like inputs as typed (`filterInput`, `sortInput`).
    pub fn set_inputs(&mut self, filter: String, sort: String, cx: &mut Context<Self>) {
        // Typing changes no loaded query (`isCurrentDocumentQueryTotalCountRequest`, `DB:1421-1426`, never reads the
        // text): a count in flight keeps running, the next `load` cancels it.
        self.filter_input = filter;
        self.sort_input = sort;
        self.sync_export_inputs();
        self.refresh_source(cx);
        cx.notify();
    }

    pub fn set_paging(&mut self, page: usize, page_size: usize, cx: &mut Context<Self>) {
        self.page = page;
        self.page_size = page_size.max(1);
        self.refresh_source(cx);
        cx.notify();
    }

    /// The totals of the page on screen (`total`, `totalIsExact`, `paginationTotal`).
    pub fn set_total(
        &mut self,
        total: Option<u64>,
        exact: bool,
        pagination_total: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.total = total;
        self.total_exact = exact;
        self.pagination_total = pagination_total;
        self.sync_footer(cx);
        cx.notify();
    }

    /// `totalRowCountLoading` and `countTotalRows` of the footer.
    pub fn set_count(&mut self, loading: bool, provider: Option<CountProvider>, cx: &mut Context<Self>) {
        self.total_loading = loading;
        self.count_provider = provider;
        self.sync_footer(cx);
    }

    /// A load started or ended. `execution_id` is the registered run, cancellable from the loading view.
    pub fn set_loading(&mut self, loading: bool, execution_id: Option<String>, cx: &mut Context<Self>) {
        self.loading = loading;
        self.run_id = if loading { execution_id } else { None };
        if !loading {
            self.cancelling = false;
            self.loading_started = None;
            self._ticker = None;
        } else {
            let started = Instant::now();
            self.loading_started = Some(started);
            // `startDocumentLoadingTimer`: the elapsed seconds repaint every 100 ms, until this load ends (a stop
            // keeps it running through "Stopping") or another load takes over.
            self._ticker = Some(cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                let alive = this.update(cx, |this, cx| {
                    cx.notify();
                    this.loading && this.loading_started == Some(started)
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }));
        }
        self.sync_footer(cx);
        cx.emit(DocumentBrowserEvent::StateChanged);
        cx.notify();
    }

    /// Whether the elapsed tick of the loading view is running.
    pub fn is_ticking(&self) -> bool {
        self._ticker.is_some()
    }

    /// `cancelDocumentLoad` (`DB:1676-1690`): the running find is cancelled by its execution id. Loading and the
    /// `common.stopping` label stay until the cancel returns, then loading ends (only when no newer load took
    /// over). The generation is bumped at once, so the late answer or the canceled error never lands.
    pub fn cancel_load(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.run_id.clone().filter(|_| !self.cancelling) else { return };
        log::debug!("[mongo][load:cancel] connection={} execution={id}", self.target.connection_id);
        self.generation += 1;
        let generation = self.generation;
        self.cancel_count(cx);
        self.cancelling = true;
        let cancel = self.cancel_run(id);
        cx.spawn(async move |this, cx| {
            let _ = cancel.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation && this.cancelling && !this.closed {
                    this.stopped = this.result.is_none();
                    this.set_loading(false, None, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    // ---- loading ----

    fn identity(&self) -> &DocumentTarget {
        &self.target
    }

    /// `isCurrentDocumentQueryTotalCountRequest` (`DB:1421-1426`): a count belongs to the page on screen while the
    /// generation and the collection are the ones it was loaded under. The typed text is never read.
    fn is_current_count_key(&self, key: &CountRequestKey) -> bool {
        key.generation == self.generation
            && key.connection_id == self.target.connection_id
            && key.database == self.target.database
            && key.collection == self.target.collection
    }

    fn signature(&self) -> LoadSignature {
        LoadSignature {
            connection_id: self.target.connection_id.clone(),
            database: self.target.database.clone(),
            collection: self.target.collection.clone(),
            filter: Some(self.filter_input.trim().to_owned()).filter(|text| !text.is_empty()),
            sort: Some(self.sort_input.trim().to_owned()).filter(|text| !text.is_empty()),
            page: self.page,
            page_size: self.page_size,
        }
    }

    /// `DB:131-134, 1519-1530`: activating re-queries unless the rows on screen were loaded under the same
    /// query, were not dropped and did not fail.
    pub fn activation_needs_load(&self) -> bool {
        activation_load(self.held.as_ref(), &self.signature(), self.payload_kept, self.last_load_failed)
            == ActivationLoad::Reload
    }

    /// A hidden tab lets go of its rows (`state_rules`, `DSC:80-90`): the documents, their extended copies, the result
    /// and the grid's rows go together, and the save handler is rebuilt over the same empty page, so a save can never
    /// resolve a row against documents that are gone. The next activation reloads. A tab with unsaved edits keeps its
    /// rows (they would be lost) and answers `false`.
    pub fn drop_payload(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pending_change_count(cx) > 0 {
            return false;
        }
        self.payload_kept = false;
        self.copy_documents = None;
        // `install` keeps the established column types for an empty page.
        let empty = to_compact_result(commit_loaded_documents(&[], &self.columns), 0);
        let (columns, column_types) = (self.columns.clone(), self.column_types.clone());
        self.install(Arc::new(Vec::new()), columns, column_types, Arc::new(empty), cx);
        true
    }

    /// The documents copy reads: the extended-JSON page when it lines up with [`Self::documents`].
    pub fn copy_documents(&self) -> Option<&Arc<Vec<Value>>> {
        self.copy_documents.as_ref()
    }

    /// `load` (`DB:1519-1626`, Mongo branch): skip = `page * page_size`, limit = `page_size`. The previous run and
    /// the count in flight are cancelled first; the answer applies only while its generation, the identity and
    /// the open tab still match.
    pub fn load(&mut self, page: usize, intent: LoadIntent, cx: &mut Context<Self>) -> Task<()> {
        if self.closed {
            return Task::ready(());
        }
        // `load` first cancels the run in flight and bumps the generation (`DB:1520-1521`), then parses the
        // filter inside its `try` (`:1536`): a text that does not parse sends nothing, but it still invalidates the
        // run in flight, so a late answer cannot land under the new text, and its `finally` ends the loading.
        if let Some(previous) = self.run_id.take().filter(|_| !self.cancelling) {
            let cancel = self.cancel_run(previous);
            cx.spawn(async move |_, _| {
                let _ = cancel.await;
            })
            .detach();
        }
        self.cancel_count(cx);
        self.count_key = None;
        self.generation += 1;
        let generation = self.generation;
        if matches!(intent, LoadIntent::Conditions | LoadIntent::Sort) {
            // A new query: the exact count the grid kept belongs to the old one.
            self.footer_revision += 1;
        }
        let (filter, sort) =
            match (current_document_filter_json(&self.filter_input), current_document_sort_json(&self.sort_input)) {
                (Ok(filter), Ok(sort)) => (filter, sort),
                (Err(message), _) | (_, Err(message)) => {
                    self.error = Some(message);
                    self.last_load_failed = true;
                    self.cancelling = false;
                    self.set_loading(false, None, cx);
                    cx.notify();
                    return Task::ready(());
                }
            };
        let identity = self.identity().clone();
        let execution_id = Executor::execution_id();
        self.error = None;
        self.stopped = false;
        self.cancelling = false;
        self.set_loading(true, Some(execution_id.clone()), cx);
        let req = FindRequest {
            connection_id: identity.connection_id.clone(),
            database: identity.database.clone(),
            collection: identity.collection.clone(),
            skip: (page * self.page_size) as u64,
            limit: self.page_size as i64,
            filter: filter.clone(),
            projection: None,
            sort,
            collation: None,
            cursor: None,
            cursor_pagination: false,
            execution_id: Some(execution_id.clone()),
        };
        log::debug!(
            "[mongo][load:start] connection={} execution={execution_id} intent={intent:?} page={page} size={}",
            identity.connection_id,
            self.page_size
        );
        let (backend, previous_columns) = (self.backend.clone(), self.columns.clone());
        // The find reaches the runtime now (`on_runtime` spawns when called), so a dropped task still sends it and
        // the registered execution id can be stopped.
        let running = on_runtime(load_page(backend, req, previous_columns));
        cx.spawn(async move |this, cx| {
            let answer = running.await.and_then(|answer| answer);
            let _ = this.update(cx, |this, cx| {
                if this.closed || this.generation != generation || this.identity() != &identity {
                    return;
                }
                this.finish_load(generation, execution_id, page, filter, answer, cx);
            });
        })
    }

    fn finish_load(
        &mut self,
        generation: u64,
        execution_id: String,
        page: usize,
        filter: Option<String>,
        answer: Result<LoadedPage, String>,
        cx: &mut Context<Self>,
    ) {
        self.set_loading(false, None, cx);
        let loaded = match answer {
            Ok(loaded) => loaded,
            Err(message) => {
                log::debug!("[mongo][load:failed] connection={} execution={execution_id}", self.target.connection_id);
                // The backend's text shows in the error banner; the grid it replaced nothing of stays.
                self.error = Some(message);
                self.last_load_failed = true;
                cx.emit(DocumentBrowserEvent::StateChanged);
                cx.notify();
                return;
            }
        };
        log::debug!(
            "[mongo][load:done] connection={} execution={execution_id} rows={} elapsed_ms={}",
            self.target.connection_id,
            loaded.documents.len(),
            loaded.elapsed_ms
        );
        let totals = resolve_document_query_totals(
            loaded.total,
            loaded.total_is_exact,
            Some(PageOptions { page, page_size: self.page_size, row_count: loaded.documents.len() }),
        );
        self.page = page;
        self.error = None;
        self.last_load_failed = false;
        self.payload_kept = true;
        self.count_key = Some(CountRequestKey {
            connection_id: self.target.connection_id.clone(),
            database: self.target.database.clone(),
            collection: self.target.collection.clone(),
            filter,
            generation,
        });
        self.held = Some(self.signature());
        self.total = Some(totals.total);
        self.total_exact = totals.total_is_exact;
        self.pagination_total = totals.pagination_total;
        self.apply_rows(loaded.documents, loaded.copy_documents, Some(loaded.rows), loaded.elapsed_ms, cx).detach();
        self.sync_footer(cx);
    }

    /// `refreshDocuments` (`DB:1660-1674`): the same page and inputs.
    pub fn refresh(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.load(self.page, LoadIntent::Refresh, cx)
    }

    /// `paginate` (`DB:1692-1730`): a new size resets to page 0 and drops the local column filters; the same
    /// size goes to `offset / limit`, clamped to the exact total.
    pub fn paginate(&mut self, offset: usize, limit: usize, cx: &mut Context<Self>) -> Task<()> {
        if limit == 0 {
            return Task::ready(());
        }
        if limit != self.page_size {
            self.page_size = normalize_page_size(&json!(limit));
            self.clear_local_filters(cx);
            return self.load(0, LoadIntent::Page, cx);
        }
        let page = clamp_document_page((offset / limit) as i64, self.page_size, self.pagination_total);
        self.load(page, LoadIntent::Page, cx)
    }

    /// `applyFilter` (`DB:1692-1700`): the typed filter and sort, from page 0.
    pub fn apply_query_inputs(&mut self, filter: String, sort: String, cx: &mut Context<Self>) -> Task<()> {
        let changed = filter != self.filter_input || sort != self.sort_input;
        self.filter_input = filter;
        self.sort_input = sort;
        self.sync_export_inputs();
        if changed {
            self.clear_local_filters(cx);
        }
        self.load(0, LoadIntent::Conditions, cx)
    }

    /// `onSort` (`DB:1743-1752`): the sort JSON of the column, page 0; `None` clears it.
    pub fn sort_by_column(&mut self, column: &str, direction: Option<SortDir>, cx: &mut Context<Self>) -> Task<()> {
        let sort = sort_input_for_column(column, direction);
        if sort != self.sort_input {
            self.clear_local_filters(cx);
        }
        self.sort_input = sort;
        self.sync_export_inputs();
        self.load(0, LoadIntent::Sort, cx)
    }

    fn clear_local_filters(&mut self, cx: &mut Context<Self>) {
        if let Some(grid) = self.grid.clone() {
            grid.update(cx, |grid, cx| grid.clear_local_filter(None, false, cx));
        }
    }

    // ---- counts ----

    /// A running exact count is cancelled by its own execution id; its answer is dropped.
    fn cancel_count(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.count_execution.take() else { return };
        log::debug!("[mongo][count:cancel] connection={} execution={id}", self.target.connection_id);
        let cancel = self.cancel_run(id);
        cx.spawn(async move |_, _| {
            let _ = cancel.await;
        })
        .detach();
        if self.total_loading {
            self.total_loading = false;
            self.sync_footer(cx);
        }
    }

    /// `countExactDocumentTotal` (`DB:1628-1658`, R9): an exact count of the loaded query under its own
    /// execution id. `Ok(None)` when no page is loaded or the query moved on while it ran.
    pub fn count_total_rows(&mut self, cx: &mut Context<Self>) -> Task<Result<Option<u64>, String>> {
        let Some(key) = self.count_key.clone().filter(|key| self.is_current_count_key(key)) else {
            return Task::ready(Ok(None));
        };
        if self.closed {
            return Task::ready(Ok(None));
        }
        self.cancel_count(cx);
        let execution_id = Executor::execution_id();
        self.count_execution = Some(execution_id.clone());
        self.total_loading = true;
        self.sync_footer(cx);
        log::debug!("[mongo][count:start] connection={} execution={execution_id}", key.connection_id);
        let backend = self.backend.clone();
        let call = (
            key.connection_id.clone(),
            key.database.clone(),
            key.collection.clone(),
            key.filter.clone(),
            execution_id.clone(),
        );
        let (connection_id, database, collection, filter, id) = call;
        let running = on_runtime(backend.count(connection_id, database, collection, filter, id));
        cx.spawn(async move |this, cx| {
            let answer = running.await.and_then(|answer| answer);
            this.update(cx, |this, cx| {
                // Superseded or cancelled: whoever replaced this count owns the footer state.
                if this.count_execution.as_deref() != Some(execution_id.as_str()) {
                    return Ok(None);
                }
                this.count_execution = None;
                this.total_loading = false;
                if this.closed || this.count_key.as_ref() != Some(&key) || !this.is_current_count_key(&key) {
                    this.sync_footer(cx);
                    return Ok(None);
                }
                match answer {
                    Ok(total) => {
                        log::debug!(
                            "[mongo][count:done] connection={} execution={execution_id} count={total}",
                            key.connection_id
                        );
                        this.total = Some(total);
                        this.total_exact = true;
                        this.pagination_total = Some(total);
                        this.sync_footer(cx);
                        cx.notify();
                        Ok(Some(total))
                    }
                    Err(message) => {
                        log::debug!("[mongo][count:failed] connection={} execution={execution_id}", key.connection_id);
                        this.sync_footer(cx);
                        Err(message)
                    }
                }
            })
            .unwrap_or(Ok(None))
        })
    }

    // ---- documents to grid ----

    /// Shows `documents` (`commitLoadedDocuments`): they are mapped to grid rows off the foreground and installed
    /// when this is still the newest page and the tab is open.
    pub fn apply_documents(
        &mut self,
        documents: Arc<Vec<Value>>,
        elapsed_ms: u128,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        self.apply_rows(documents, None, None, elapsed_ms, cx)
    }

    /// [`Self::apply_documents`] for a page whose rows are already mapped (a load maps on the runtime): only the
    /// compact result is built off the foreground.
    fn apply_rows(
        &mut self,
        documents: Arc<Vec<Value>>,
        copy_documents: Option<Arc<Vec<Value>>>,
        mapped_rows: Option<GridRows>,
        elapsed_ms: u128,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        self.apply_generation += 1;
        let generation = self.apply_generation;
        let previous_columns = self.columns.clone();
        let source = documents.clone();
        cx.spawn(async move |this, cx| {
            let mapped = cx
                .background_spawn(async move {
                    let rows = mapped_rows.unwrap_or_else(|| commit_loaded_documents(&source, &previous_columns));
                    (rows.column_types.clone(), rows.columns.clone(), Arc::new(to_compact_result(rows, elapsed_ms)))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.closed || this.apply_generation != generation {
                    return;
                }
                let (types, columns, result) = mapped;
                this.copy_documents = copy_documents;
                this.install(documents, columns, types, result, cx);
            });
        })
    }

    /// Installs a mapped page: the documents, the columns and the grid's rows.
    fn install(
        &mut self,
        documents: Arc<Vec<Value>>,
        columns: Vec<String>,
        column_types: Vec<String>,
        result: Arc<CompactResult>,
        cx: &mut Context<Self>,
    ) {
        // An empty page keeps the established types (`lastGridColumnTypes` is only replaced with documents).
        let kept = documents.is_empty() && !self.columns.is_empty();
        let result = if kept && !self.column_types.is_empty() {
            let mut next = Arc::try_unwrap(result).unwrap_or_else(|_| unreachable!("the result is not shared yet"));
            next.column_types = self.column_types.clone();
            Arc::new(next)
        } else {
            result
        };
        if !kept {
            self.column_types = column_types;
        }
        self.columns = columns;
        self.documents = documents;
        self.documents_revision += 1;
        self.result = Some(result.clone());
        self.sync_export_inputs();
        let source = self.grid_source(result);
        match self.grid.clone() {
            Some(grid) => {
                let setup = self.export_setup();
                grid.update(cx, |grid, cx| {
                    grid.set_source(source, cx);
                    grid.set_export_setup(Some(setup));
                });
            }
            None => self.pending_source = Some(source),
        }
        self.sync_footer(cx);
        cx.notify();
    }

    /// What an "Export all" reads when it starts (`currentDocumentFilter()`, `sortInput`, the grid columns).
    fn sync_export_inputs(&self) {
        if let Ok(mut inputs) = self.export_inputs.lock() {
            *inputs = ExportInputs {
                filter: self.filter_input.clone(),
                sort: self.sort_input.clone(),
                columns: self.columns.clone(),
            };
        }
    }

    /// The export props of the grid: "Export all" fetches every document of the collection (`full-export-result`,
    /// `DB:2580`), the table name names the TXT and SQL files.
    fn export_setup(&self) -> Arc<ExportSetup> {
        let target = &self.target;
        let source = MongoFullExport::new(
            self.backend.clone(),
            target.connection_id.clone(),
            target.database.clone(),
            target.collection.clone(),
            self.export_inputs.clone(),
        );
        Arc::new(ExportSetup {
            connection_id: target.connection_id.clone(),
            database: target.database.clone(),
            db_type: Some(DatabaseType::MongoDb),
            table: Some(ExportTable { schema: None, name: target.collection.clone(), primary_keys: Vec::new() }),
            full_result: Some(Arc::new(source)),
            ..ExportSetup::default()
        })
    }

    /// The `DataGrid` props of `DB:2557-2594`.
    fn grid_source(&self, result: Arc<CompactResult>) -> GridSource {
        let target = &self.target;
        // `documentDataGridColumnLayoutScopeKey`: each collection keeps its own layout.
        let layout_scope =
            ["document", "mongodb", &target.connection_id, &target.database, &target.collection].join("\u{1}");
        let filter = current_document_filter_json(&self.filter_input).ok().flatten();
        let sort = current_document_sort_json(&self.sort_input).ok().flatten();
        let sql = query_preview(
            &target.collection,
            filter.as_deref(),
            sort.as_deref(),
            (self.page * self.page_size) as u64,
            self.page_size,
        );
        GridSource {
            db_type: Some(DatabaseType::MongoDb),
            page_offset: self.page * self.page_size,
            page_size: self.page_size,
            all_rows_loaded: false,
            layout_scope: Some(layout_scope),
            width_cache_key: Some(format!("mongo:{}:{}:{}", target.connection_id, target.database, target.collection)),
            sql,
            context: GridContext::Results,
            // The editable grid (`:editable`, `:custom-save-handler`): the handler writes through [`Self::writer`] and
            // resolves row indexes against the page on screen.
            edit: Some(EditTarget::custom(
                target.connection_id.clone(),
                target.database.clone(),
                Some(DatabaseType::MongoDb),
                &target.collection,
                MongoSaveHandler::new(
                    target.collection.clone(),
                    self.writer.clone(),
                    self.documents.clone(),
                    self.copy_documents.clone(),
                ),
                true,
                true,
            )),
            mongo_collection_grid: true,
            ..GridSource::new(result)
        }
    }

    /// The page offset, the preview and the size follow the paging and the inputs.
    fn refresh_source(&mut self, cx: &mut Context<Self>) {
        // A dropped payload shows no rows until its reload lands; no source is rebuilt over it.
        if !self.payload_kept {
            return;
        }
        let Some(result) = self.result.clone() else { return };
        let source = self.grid_source(result);
        match self.grid.clone() {
            Some(grid) => grid.update(cx, |grid, cx| grid.set_source(source, cx)),
            None => self.pending_source = Some(source),
        }
    }

    fn footer_props(&self) -> FooterProps {
        FooterProps {
            revision: self.footer_revision,
            total_rows: self.total,
            total_loading: self.total_loading,
            count: self.count_provider.clone(),
            has_page: true,
            all_results: false,
            // `inexactTotalRowCountMode="estimated"`, `totalRowCountIsExact`.
            total_inexact: !self.total_exact,
            total_estimated: true,
            // `:pagination-total-row-count="pageTotal"` (`DB:2578`).
            pagination_total: self.pagination_total,
        }
    }

    fn sync_footer(&self, cx: &mut Context<Self>) {
        if let Some(grid) = self.grid.clone() {
            let (props, loading) = (self.footer_props(), self.loading);
            grid.update(cx, |grid, cx| {
                grid.set_loading(loading, cx);
                grid.set_footer_props(props, cx);
            });
        }
    }

    fn ensure_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.pending_source.take() else { return };
        let props = self.footer_props();
        let setup = self.export_setup();
        // The custom save runs the read-only unlock and the production confirm through the browser's executor.
        let binding = SaveBinding::new(self.executor.clone());
        let grid = cx.new(|cx| {
            let mut grid = DataGrid::new(source, window, cx);
            grid.set_save_binding(Some(binding));
            grid.set_export_setup(Some(setup));
            grid.set_footer_props(props, cx);
            grid
        });
        let subscription = cx.subscribe(&grid, |this, _, event: &DataGridEvent, cx| this.on_grid_event(event, cx));
        self.grid = Some(grid);
        self._grid_subscription = Some(subscription);
    }

    /// What the grid asks of its owner. The pending count reaches the tab; paging, sorting and reload are Task 7.
    fn on_grid_event(&mut self, event: &DataGridEvent, cx: &mut Context<Self>) {
        match event {
            DataGridEvent::PendingChanged { .. } => {
                cx.emit(DocumentBrowserEvent::StateChanged);
                cx.notify();
            }
            // The footer pager and the page-size select (`paginate`).
            DataGridEvent::Paginate { offset, limit } => self.paginate(*offset, *limit, cx).detach(),
            // Refresh, and the reload after a save (R3): the page on screen, the inputs kept.
            DataGridEvent::Reload { .. } => self.refresh(cx).detach(),
            DataGridEvent::SortDatabase { column, direction, .. } => {
                self.sort_by_column(column, *direction, cx).detach()
            }
            // The count goes through the count provider.
            _ => {}
        }
    }

    // ---- render ----

    fn elapsed_text(&self) -> String {
        let seconds = self.loading_started.map_or(0., |started| started.elapsed().as_secs_f64());
        format!("{seconds:.1}")
    }

    fn header(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let label = self.documents_label_text(cx);
        let has_columns = self.result.as_ref().is_some_and(|result| !result.columns.is_empty());
        let document_enabled = self.slots.document_view.is_some();
        let (document_title, table_title, options_title) =
            (t(cx, "mongo.documentView"), t(cx, "mongo.tableView"), t(cx, "grid.viewOptions"));
        // `Button variant="ghost" :title`: the ghost hover (`hover:bg-accent`) on the button that can be clicked.
        let toggle = |id: &'static str, glyph: IconName, active: bool, enabled: bool, title: gpui_kit::SharedString| {
            let accent = theme.accent;
            let button = div()
                .id(id)
                .debug_selector(move || id.into())
                .size(ds(20.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .when(active, |button| button.bg(theme.accent))
                .when(enabled && !active, |button| button.hover(move |style| style.bg(accent)))
                .when(!enabled, |button| button.opacity(0.5))
                .child(icon(glyph, 12., theme.foreground));
            with_tooltip(button, true, title)
        };
        let group = h_flex()
            .id("document-browser-view-toggle")
            .debug_selector(|| "document-browser-view-toggle".into())
            .mr(ds(8.))
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_md)
            .overflow_hidden()
            .child(toggle(
                "document-browser-toggle-document",
                IconName::Braces,
                self.view_mode == ViewMode::Document,
                document_enabled,
                document_title.into(),
            ))
            .child(toggle(
                "document-browser-toggle-table",
                IconName::Table2,
                self.view_mode == ViewMode::Table,
                true,
                table_title.into(),
            ));
        let columns_trigger = self
            .grid
            .clone()
            .filter(|_| has_columns)
            .and_then(|grid| grid.update(cx, |grid, cx| grid.columns_trigger(cx)));
        h_flex()
            .id("document-browser-header")
            .debug_selector(|| "document-browser-header".into())
            .h(ds(HEADER_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .px(ds(12.))
            .border_b_1()
            .border_color(theme.border)
            .text_size(ds(12.))
            .text_color(theme.muted_foreground)
            .child(group)
            .child(
                div()
                    .id("document-browser-label")
                    .debug_selector(|| "document-browser-label".into())
                    .flex_shrink_0()
                    .ml(ds(4.))
                    .child(label),
            )
            .child(div().flex_1())
            .children(columns_trigger)
            .when(has_columns, |row| {
                // The view-options wrench (`DB:2400-2405`): the panel is not built for the document browser (R14).
                let wrench = h_flex()
                    .id("document-browser-view-options")
                    .debug_selector(|| "document-browser-view-options".into())
                    .h(ds(24.))
                    .w(ds(28.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius_md)
                    .opacity(0.5)
                    .child(icon(IconName::Wrench, 16., theme.foreground));
                row.child(with_tooltip(wrench, true, options_title.clone()))
            })
            .into_any_element()
    }

    /// `QueryLoadingState` with `show-cancel` (`DB:2540-2549`).
    fn loading_view(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let label = t(cx, if self.cancelling { "common.stopping" } else { "common.loading" });
        let enabled = self.run_id.is_some() && !self.cancelling;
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
        let mut stop = h_flex()
            .id("document-browser-cancel")
            .debug_selector(|| "document-browser-cancel".into())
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
        stop = if enabled {
            stop.cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(|this, _, _, cx| this.cancel_load(cx)))
        } else {
            stop.opacity(0.5)
        };
        let glyph = if self.cancelling {
            spinner("document-browser-cancel-spinner", 14., text).into_any_element()
        } else {
            div()
                .size(ds(14.))
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(ds(10.5)).rounded(ds(1.5)).bg(text))
                .into_any_element()
        };
        let stop = stop.child(glyph).child(t(cx, "toolbar.stopQuery"));
        v_flex()
            .id("document-browser-loading")
            .debug_selector(|| "document-browser-loading".into())
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(ds(12.))
            .text_size(ds(14.))
            .text_color(theme.muted_foreground)
            .child(
                h_flex()
                    .items_center()
                    .child(div().mr_2().child(spinner("document-browser-loading-spinner", 20., theme.muted_foreground)))
                    .child(label)
                    .child(
                        div()
                            .id("document-browser-elapsed")
                            .debug_selector(|| "document-browser-elapsed".into())
                            .ml_1()
                            .text_color(with_opacity(theme.muted_foreground, 0.8))
                            .child(format!("\u{b7} {}s", self.elapsed_text())),
                    ),
            )
            .child(stop)
            .into_any_element()
    }

    /// `ErrorBanner variant="banner"` (`ErrorBanner.vue:62-72`, `DB:2936`): the message, a ghost copy icon, under
    /// the grid, which stays.
    fn error_banner(&self, message: &str, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let copy_text = message.to_owned();
        let hover = with_opacity(theme.destructive, 0.15);
        let copy = div()
            .id("document-browser-error-copy")
            .debug_selector(|| "document-browser-error-copy".into())
            .size(ds(20.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius_md)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                Toast::show(t(cx, "grid.copied"), COPIED_TOAST, cx);
            }))
            .child(icon(IconName::Copy, 12., with_opacity(theme.destructive, 0.7)));
        h_flex()
            .id("document-browser-error")
            .debug_selector(|| "document-browser-error".into())
            .flex_shrink_0()
            .items_center()
            .gap(ds(8.))
            .px(ds(12.))
            .py(ds(6.))
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.destructive, 0.1))
            .text_size(ds(12.))
            .text_color(theme.destructive)
            .child(div().flex_1().min_w_0().child(message.to_owned()))
            .child(with_tooltip(copy, true, t(cx, "grid.copy")))
            .into_any_element()
    }

    /// The body before any page exists, after a failed connect or first load (`ErrorBanner variant="centered"`,
    /// title `grid.queryError`, copy) or a stopped first load, with Retry (`common.retry`) or Refresh
    /// (`common.refresh`): Vue's remount runs `ensureConnected` and `load` again on every tab switch
    /// (`DB:2269-2290`) and its grid's Refresh reloads.
    fn empty_state(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let outline = |id: &'static str, glyph: IconName, label: gpui_kit::SharedString| {
            let hover = theme.muted;
            h_flex()
                .id(id)
                .debug_selector(move || id.into())
                .h(ds(28.))
                .px(ds(10.))
                .gap(ds(6.))
                .items_center()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_color(theme.foreground)
                .text_size(ds(12.))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(icon(glyph, 14., theme.foreground))
                .child(label)
        };
        let error = self.error.clone();
        let retry_label = t(cx, if error.is_some() { "common.retry" } else { "common.refresh" });
        let retry = outline("document-browser-retry", IconName::RefreshCw, retry_label)
            .on_click(cx.listener(|this, _, _, cx| this.retry(cx)));
        let actions = h_flex().flex_shrink_0().items_center().justify_center().gap(ds(8.)).when_some(
            error.clone(),
            |row, message| {
                row.child(outline("document-browser-error-copy", IconName::Copy, t(cx, "grid.copy")).on_click(
                    cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(message.clone()));
                        Toast::show(t(cx, "grid.copied"), COPIED_TOAST, cx);
                    }),
                ))
            },
        );
        let title = t(cx, "grid.queryError");
        v_flex()
            .id("document-browser-empty")
            .debug_selector(|| "document-browser-empty".into())
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(ds(8.))
            .px(ds(24.))
            .py(ds(16.))
            .when_some(error, |column, message| {
                column.child(icon(IconName::TriangleAlert, 32., with_opacity(theme.destructive, 0.5))).child(
                    v_flex()
                        .id("document-browser-error")
                        .debug_selector(|| "document-browser-error".into())
                        .min_h_0()
                        .min_w_0()
                        .max_w(ds(512.))
                        .gap_1()
                        .text_color(theme.destructive)
                        .child(div().text_size(ds(14.)).text_center().font_weight(FontWeight::MEDIUM).child(title))
                        .child(
                            div()
                                .text_size(ds(12.))
                                .text_left()
                                .text_color(with_opacity(theme.destructive, 0.8))
                                .child(message),
                        ),
                )
            })
            .child(actions.child(retry))
            .into_any_element()
    }

    /// The Retry of the body before a page exists: a browser that never started (its connect failed) asks the
    /// workspace to connect again; a started one loads page 0.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        if self.started {
            self.stopped = false;
            self.load(0, LoadIntent::Open, cx).detach();
        } else {
            cx.emit(DocumentBrowserEvent::RetryRequested);
        }
    }
}

impl Render for DocumentBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_grid(window, cx);
        let theme = DbxTheme::get(cx);
        let header = self.header(&theme, cx);
        let first_load = self.loading && self.columns.is_empty();
        let body = if first_load {
            self.loading_view(&theme, cx)
        } else if let Some(grid) = self.grid.clone() {
            // The table view keeps the grid for an error (`DB:2551-2552`); the banner sits under it.
            let banner = self.error.clone().map(|message| self.error_banner(&message, &theme, cx));
            v_flex()
                .flex_1()
                .min_h_0()
                .child(div().id("document-browser-grid").flex_1().min_h_0().child(grid))
                .children(banner)
                .into_any_element()
        } else if self.error.is_some() || self.stopped {
            self.empty_state(&theme, cx)
        } else {
            div().flex_1().min_h_0().into_any_element()
        };
        v_flex()
            .id("document-browser")
            .debug_selector(|| "document-browser".into())
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .child(header)
            .child(body)
    }
}
