//! The structure editor entity (`components/structure/TableStructureEditor.vue`, "TSE"): its events
//! (`update:draft`, `saved`, `close`, `openSettings`), its lifecycle (mount on first activation, R6),
//! the metadata loads (`loadStructure`, `TSE:2069-2245`), the initial tab and target
//! (`TSE:3966-4057`), the external refresh (`TSE:4135-4149`, R7), the reload from the database
//! (`TSE:1859-1883`) and `applyChanges` (`TSE:3671-3784`).
//!
//! The per-area UI state lives in each area's own file (`header::HeaderState`,
//! `columns_grid::ColumnsGridState`, ...), so the tasks that build those areas do not edit this
//! file's struct. Every dbx-core call goes through the backend and ports (`services::runtime()`),
//! and every async result is applied only while its request id is current.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use futures::FutureExt as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    prelude::*, AnyElement, AnyWindowHandle, App, AsyncApp, Context, EventEmitter, FocusHandle, Global, Task,
    WeakEntity, Window,
};
use serde_json::Value;

use super::column_ops::{ColumnOpsState, ColumnShortcut};
use super::columns_grid::ColumnsGridState;
use super::copy_fields::CopyFieldsState;
use super::ddl_hook::{ddl_tab_factory, StructureDdlTab};
use super::density::DensityState;
use super::header::{render_header, HeaderState};
use super::indexes_grid::IndexesGridState;
use super::preview_bar::PreviewBarState;
use super::relations::RelationsState;
use super::state::{ApplyLoadOptions, EditorContext, EditorState};
use super::tab::{
    initial_target_search, pending_initial_tab, resolve_structure_tab, InitialTabRequest, StructureSavedContext,
};
use super::tab_strip::{spinner, TabStripState};
use crate::connections::timeout_inheritance::{global_timeouts, inheritance_for};
use crate::query::executor::Executor;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::structure::apply::{apply_structure_changes, ApplyOutcome, ApplyRequest, StructureApplyPorts};
use crate::structure::capabilities::TableInfoTab;
use crate::structure::concurrent::concurrent_index_blocking;
use crate::structure::draft::{rehydrate_column_drafts_from_metadata, RefreshScope};
use crate::structure::metadata::{
    has_refresh_work, load_structure, revalidate, revalidation_apply, revalidation_scope, unloaded_refresh_scope,
    visible_refresh_scope, with_required_postgres_primary_key_metadata, FacetCache, MetadataFacet, SecondaryLoad,
    SecondaryMetadata, Sequencer, StructureLoad, StructureLoadError, StructureMetadataBackend,
};
use crate::structure::persist::{
    needs_column_draft_metadata_hydration, restore_draft, write_structure_draft, StructureEditorDraft,
};
use crate::structure::preview::{
    preview_sql_text, structure_change_options, StructurePreviewBackend, StructureWarning,
};
use crate::structure::runtime::{CoreApplyPorts, CoreStructureBackend};
use crate::table_data::meta::TableMetaCache;
use crate::tabs::model::TabId;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;
use crate::workspace::title_bar::Toast;

/// `toast(t("structureEditor.saved"), 2500)` (`TSE:3750`).
const SAVED_TOAST: Duration = Duration::from_millis(2_500);

/// What the editor tells its tab (`CA:2586-2605`).
#[derive(Clone, Debug, PartialEq)]
pub enum StructureEditorEvent {
    /// `update:draft` (`CA:2600`): the `structureDraft` JSON for the tab record; `Value::Null` clears it
    /// (`clearDraft`, `TSE:1791`).
    DraftChanged(Value),
    /// `saved(commentChanged)` (`TSE:3761`, `:3768`).
    Saved { comment_changed: bool },
    /// `close` (`TSE:3762`): create mode after a save.
    Close,
    /// `openSettings('data', section)` (`TSE:4373`): the Data settings, scrolled to `section`
    /// ([`COLUMN_TEMPLATES_SECTION`] for the preset gear).
    OpenSettings { section: &'static str },
}

/// `initialSection = 'tableColumnTemplates'` (`TSE:4373`, `EditorSettingsDialog.vue:3646-3652`).
pub const COLUMN_TEMPLATES_SECTION: &str = "tableColumnTemplates";

/// Builds the apply ports when Apply runs (they need the async app for the production confirm).
pub type PortsFactory = Rc<dyn Fn(&AsyncApp) -> Box<dyn StructureApplyPorts>>;

/// Test seam: when this global is set, every editor the workspace builds uses this backend and these
/// ports instead of the core ones (`StructureEditor::new_for_test`).
#[derive(Clone)]
pub struct StructureTestBackend {
    pub backend: Rc<dyn StructureMetadataBackend>,
    pub ports: Rc<dyn Fn() -> Box<dyn StructureApplyPorts>>,
}

impl Global for StructureTestBackend {}

/// The preview backend of an editor built for tests: the native-SQLite rebuild preview needs a pool.
struct NoSqlitePreview;

impl StructurePreviewBackend for NoSqlitePreview {
    fn preview_sqlite(
        &self,
        _: &crate::structure::metadata::StructureTarget,
        _: dbx_core::table_structure_sql::TableStructureSqlOptions,
    ) -> futures::future::LocalBoxFuture<
        'static,
        Result<dbx_core::table_structure_sql::SqliteTableStructurePreview, String>,
    > {
        Box::pin(async { Err("the SQLite rebuild preview needs a connection pool".to_string()) })
    }
}

/// `loadStructure`'s arguments (`TSE:2069-2074`).
#[derive(Clone, Debug, Default)]
pub(super) struct LoadRequest {
    pub silent: bool,
    pub scope: RefreshScope,
    pub show_errors: bool,
    pub block_secondary: bool,
    pub preserve_draft: bool,
    /// `forceMetadata`: the facet cache is bypassed.
    pub force: bool,
    pub character_length_units: Option<HashMap<String, String>>,
}

/// Runs `f` on the editor inside its window from a spawned task; `None` when either is gone.
pub(super) fn with_window<R>(
    this: &WeakEntity<StructureEditor>,
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut StructureEditor, &mut Window, &mut Context<StructureEditor>) -> R,
) -> Option<R> {
    handle.update(cx, |_, window, cx| this.update(cx, |this, cx| f(this, window, cx)).ok()).ok().flatten()
}

pub struct StructureEditor {
    pub(super) tab_id: TabId,
    pub(super) ctx: EditorContext,
    pub(super) state: EditorState,
    pub(super) initial: InitialTabRequest,
    /// `props.draft` at mount: restored on the first activation.
    pub(super) restored: Option<StructureEditorDraft>,
    pub(super) backend: Rc<dyn StructureMetadataBackend>,
    pub(super) preview_backend: Rc<dyn StructurePreviewBackend>,
    pub(super) ports: PortsFactory,
    pub(super) facets: FacetCache,
    pub(super) table_meta: Option<TableMetaCache>,
    /// `structureLoadRequestId`, `sqlPreviewRequestId`, `structureMetadataRevalidationId`.
    pub(super) load_seq: Rc<Sequencer>,
    pub(super) preview_seq: Rc<Sequencer>,
    pub(super) revalidation_seq: Rc<Sequencer>,
    /// The DDL tab (R2), built when a factory is installed and the editor is in edit mode.
    pub(super) ddl_tab: Option<Box<dyn StructureDdlTab>>,
    /// `structureEditorReady`: the mount ran (R6).
    pub(super) started: bool,
    /// `deferredSqlPreviewRefresh` (`TSE:1655`).
    pub(super) deferred_preview: bool,
    /// The search a Mod+F asked for, taken by the tab's grid when it draws (Tasks 3, 6).
    pub(super) search_focus: Option<TableInfoTab>,
    /// The last `structureDraft` sent, so an unchanged draft is not sent again.
    pub(super) last_synced: Option<Value>,
    pub(super) focus_handle: FocusHandle,
    /// Each area's UI state, in its own file; the tasks that build the areas fill and read them.
    pub(super) header: HeaderState,
    pub(super) density: DensityState,
    /// The strip's scroll handles (`tab_strip.rs`).
    pub(super) tab_strip: TabStripState,
    #[allow(dead_code)]
    pub(super) columns: ColumnsGridState,
    #[allow(dead_code)]
    pub(super) column_ops: ColumnOpsState,
    #[allow(dead_code)]
    pub(super) indexes: IndexesGridState,
    #[allow(dead_code)]
    pub(super) relations: RelationsState,
    #[allow(dead_code)]
    pub(super) preview_bar: PreviewBarState,
    #[allow(dead_code)]
    pub(super) copy_fields: CopyFieldsState,
}

impl EventEmitter<StructureEditorEvent> for StructureEditor {}

impl StructureEditor {
    /// An editor over the core backend and apply ports.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tab_id: TabId,
        ctx: EditorContext,
        initial: InitialTabRequest,
        draft: Option<StructureEditorDraft>,
        services: Services,
        executor: Executor,
        facets: FacetCache,
        table_meta: TableMetaCache,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let core = Rc::new(CoreStructureBackend::new(services, executor.clone()));
        let backend: Rc<dyn StructureMetadataBackend> = core.clone();
        let preview: Rc<dyn StructurePreviewBackend> = core;
        let (config, ports_meta, ports_facets) = (ctx.config.clone(), table_meta.clone(), facets.clone());
        let ports: PortsFactory = Rc::new(move |cx: &AsyncApp| {
            Box::new(CoreApplyPorts::new(
                executor.clone(),
                config.clone(),
                ports_meta.clone(),
                ports_facets.clone(),
                cx.clone(),
            )) as Box<dyn StructureApplyPorts>
        });
        Self::build(tab_id, ctx, initial, draft, (backend, preview), ports, facets, Some(table_meta), window, cx)
    }

    /// An editor over a fake metadata backend and fake apply ports (this plan's and P3.5's tests). The
    /// SQLite rebuild preview answers an error; the caches are the app's globals when installed.
    #[allow(clippy::too_many_arguments)]
    pub fn new_for_test(
        tab_id: TabId,
        ctx: EditorContext,
        initial: InitialTabRequest,
        draft: Option<StructureEditorDraft>,
        backend: Rc<dyn StructureMetadataBackend>,
        ports: Rc<dyn Fn() -> Box<dyn StructureApplyPorts>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let facets = crate::structure::metadata::facet_cache(cx);
        let table_meta = cx.try_global::<TableMetaCache>().cloned();
        let ports: PortsFactory = Rc::new(move |_: &AsyncApp| ports());
        let preview: Rc<dyn StructurePreviewBackend> = Rc::new(NoSqlitePreview);
        Self::build(tab_id, ctx, initial, draft, (backend, preview), ports, facets, table_meta, window, cx)
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        tab_id: TabId,
        ctx: EditorContext,
        initial: InitialTabRequest,
        draft: Option<StructureEditorDraft>,
        (backend, preview_backend): (Rc<dyn StructureMetadataBackend>, Rc<dyn StructurePreviewBackend>),
        ports: PortsFactory,
        facets: FacetCache,
        table_meta: Option<TableMetaCache>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let create_mode = ctx.create_mode();
        let ddl_tab = match ddl_tab_factory(cx) {
            Some(factory) if ctx.ddl_available && !create_mode => Some(factory(&ctx, draft.as_ref(), window, cx)),
            _ => None,
        };
        Self {
            tab_id,
            state: EditorState::new(create_mode),
            ctx,
            initial,
            last_synced: draft.as_ref().map(write_structure_draft),
            restored: draft,
            backend,
            preview_backend,
            ports,
            facets,
            table_meta,
            load_seq: Rc::new(Sequencer::default()),
            preview_seq: Rc::new(Sequencer::default()),
            revalidation_seq: Rc::new(Sequencer::default()),
            ddl_tab,
            started: false,
            deferred_preview: false,
            search_focus: None,
            focus_handle: cx.focus_handle(),
            header: HeaderState::new(window, cx),
            density: DensityState::new(cx.try_global::<EditorSettingsView>().cloned().as_ref(), cx),
            tab_strip: TabStripState::default(),
            columns: ColumnsGridState::default(),
            column_ops: ColumnOpsState::default(),
            indexes: IndexesGridState::default(),
            relations: RelationsState::default(),
            preview_bar: PreviewBarState::default(),
            copy_fields: CopyFieldsState::default(),
        }
    }

    // ------------------------------------------------------------------ accessors

    pub fn tab_id(&self) -> &str {
        &self.tab_id
    }

    pub fn context(&self) -> &EditorContext {
        &self.ctx
    }

    pub fn state(&self) -> &EditorState {
        &self.state
    }

    pub fn initial(&self) -> &InitialTabRequest {
        &self.initial
    }

    /// The mount ran (R6).
    pub fn is_started(&self) -> bool {
        self.started
    }

    pub fn active_tab(&self) -> TableInfoTab {
        self.state.active_tab
    }

    /// `isCreateMode` (`TSE:1119`).
    pub fn is_create_mode(&self) -> bool {
        self.ctx.create_mode()
    }

    /// The tab a Mod+F asked to search in, until its grid takes it.
    pub fn search_focus_request(&self) -> Option<TableInfoTab> {
        self.search_focus
    }

    /// The `onStructureEditorSaved` context of this editor (`APP:3737-3750`).
    pub fn saved_context(&self) -> StructureSavedContext {
        let target = &self.ctx.target;
        StructureSavedContext {
            connection_id: target.connection_id.clone(),
            database: target.database.clone(),
            schema: target.schema.clone(),
            catalog: target.catalog.clone(),
            table_name: target.table_name.clone(),
        }
    }

    /// The tab resolved against the capabilities and the DDL hook (`resolveStructureMetadataTab`).
    fn resolve(&self, tab: Option<TableInfoTab>) -> TableInfoTab {
        resolve_structure_tab(tab, &self.ctx.meta_caps, self.ctx.create_mode(), self.ctx.ddl_available)
    }

    // ------------------------------------------------------------------ lifecycle

    /// `onMounted` (`TSE:3887-3920`) on the first activation (R6); later calls do nothing.
    pub fn ensure_started(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        let draft = self.restored.clone().filter(|draft| draft.initialized);
        // #8419: with an initialized draft the restore owns the tab, plus an unconsumed initial tab.
        if draft.is_none() {
            self.apply_initial_tab(true, window, cx);
        }
        self.apply_initial_target(window, cx);
        if let Some(draft) = &draft {
            self.state.restore(restore_draft(draft, self.ctx.create_mode()));
            // A restored DDL tab without the hook (R2), or a tab the capabilities lack.
            self.state.active_tab = self.resolve(Some(self.state.active_tab));
            // `restoreDraft` runs the availability normalization (`TSE:1444`).
            self.normalize_concurrent_indexes(cx);
            self.apply_pending_initial_tab(window, cx);
            self.apply_initial_target(window, cx);
        }
        self.started = true;
        // The stored local column order, read before the load needs it (Task 4).
        self.prefetch_local_column_order(window, cx);
        // `onMounted` (`TSE:3895`): the server's type list, whatever tab is in front (P3.4 fix B7).
        self.load_dynamic_type_options(window, cx);
        if self.state.active_tab == TableInfoTab::Ddl {
            if let Some(tab) = self.ddl_tab.as_mut() {
                tab.on_activated(window, cx);
            }
        }
        // `onMounted` (`TSE:3904-3906`): the header's loads; a restored draft's owner and engine are kept.
        let restored_owner = self.restored.as_ref().is_some_and(|draft| draft.table_owner.is_some());
        let restored_engine = self.restored.as_ref().is_some_and(|draft| draft.mysql_table_engine.is_some());
        self.load_owner(false, restored_owner, window, cx).detach();
        self.load_owner_roles(window, cx).detach();
        self.load_engine(restored_engine, window, cx).detach();
        let handle = window.window_handle();
        if draft.is_some() {
            let hydrate = self.hydrate_restored_draft(window, cx);
            cx.spawn(async move |this, cx| {
                hydrate.await;
                with_window(&this, handle, cx, |this, window, cx| {
                    this.apply_initial_target(window, cx);
                    // `TSE:3910`.
                    this.load_auto_increment(true, window, cx).detach();
                    this.load_active_if_needed(window, cx);
                });
            })
            .detach();
        } else if self.ctx.create_mode() {
            self.mark_hydrated_and_sync(cx);
        } else if self.state.active_tab == TableInfoTab::Ddl {
            // `Promise.all([fetchDdl(), loadVisibleTableComment()]).then(markDraftHydratedAndSync)`
            // (`TSE:3916`): the draft is synced once the DDL text and the comment are both in.
            let ddl = self.fetch_ddl(false, window, cx);
            let comment = self.load_visible_comment(false, window, cx);
            cx.spawn(async move |this, cx| {
                futures::future::join(ddl, comment).await;
                let _ = this.update(cx, |this, cx| this.mark_hydrated_and_sync(cx));
            })
            .detach();
        } else {
            let scope = visible_refresh_scope(self.state.active_tab);
            let load = self.load(
                LoadRequest { scope, show_errors: true, block_secondary: true, ..LoadRequest::default() },
                window,
                cx,
            );
            cx.spawn(async move |this, cx| {
                load.await;
                with_window(&this, handle, cx, |this, window, cx| this.apply_initial_target(window, cx));
            })
            .detach();
        }
        self.draft_changed(window, cx);
    }

    /// `applyInitialStructureTab(useDefault)` (`TSE:3979-3986`).
    fn apply_initial_tab(&mut self, use_default: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.initial.tab {
            let tab = self.resolve(Some(tab));
            // Set before the switch so the draft it syncs carries the applied id.
            self.state.last_applied_initial_request = self.initial.request_id;
            self.switch_tab(tab, window, cx);
        } else if use_default {
            let tab = self.resolve(None);
            self.switch_tab(tab, window, cx);
        }
    }

    /// `applyPendingInitialStructureTab` (`TSE:3993-3997`).
    fn apply_pending_initial_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if pending_initial_tab(&self.initial, self.state.last_applied_initial_request).is_some() {
            self.apply_initial_tab(false, window, cx);
        }
    }

    /// `applyInitialStructureTarget` (`TSE:4003-4031`): once per key, the target's tab and search text.
    /// Scrolling to the first match is the grids' (Tasks 3, 6).
    pub(super) fn apply_initial_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((tab, search, key)) = initial_target_search(&self.initial) else { return };
        if self.state.applied_target_key == key {
            return;
        }
        let resolved = self.resolve(Some(tab));
        self.switch_tab(resolved, window, cx);
        match tab {
            TableInfoTab::Columns => self.state.column_search = search,
            _ => self.state.index_search = search,
        }
        self.state.applied_target_key = key;
        cx.notify();
    }

    /// A reopen of the same table (`QS:3164`, the watcher of `TSE:4053-4056`): the bumped request
    /// applies now, or at the mount when the editor has not started.
    pub fn apply_initial_request(&mut self, request: InitialTabRequest, window: &mut Window, cx: &mut Context<Self>) {
        self.initial = request;
        if !self.started {
            return;
        }
        if self.initial.tab.is_some() {
            self.apply_initial_tab(true, window, cx);
        }
        self.apply_initial_target(window, cx);
    }

    /// Selects a tab of the strip (resolved against the capabilities and the DDL hook).
    pub fn set_active_tab(&mut self, tab: TableInfoTab, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.resolve(Some(tab));
        self.switch_tab(tab, window, cx);
    }

    /// `watch(activeTab)` (`TSE:4093-4101`): the DDL tab hears it leave or enter, the selection is
    /// cleared, the draft synced, and the tab's metadata loaded when missing (`TSE:3966`).
    fn switch_tab(&mut self, tab: TableInfoTab, window: &mut Window, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.state.active_tab, tab);
        if previous == tab {
            return;
        }
        if self.started {
            if let Some(ddl) = self.ddl_tab.as_mut() {
                if previous == TableInfoTab::Ddl {
                    ddl.on_deactivated(cx);
                }
                if tab == TableInfoTab::Ddl {
                    ddl.on_activated(window, cx);
                }
            }
        }
        // `watch(activeTab)` (`TSE:4093-4101`): the scroll positions are per tab (`TSE:1337-1373`).
        self.capture_tab_scroll(previous, cx);
        self.state.column_selection.clear();
        self.restore_tab_scroll(tab, cx);
        self.sync_draft_to_parent(cx);
        if self.started {
            self.load_active_if_needed(window, cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ the draft

    /// `markDraftHydratedAndSync` (`TSE:1509`).
    pub(super) fn mark_hydrated_and_sync(&mut self, cx: &mut Context<Self>) {
        self.state.draft_hydrated = true;
        self.sync_draft_to_parent(cx);
    }

    /// `syncDraftToParent` (`TSE:1406-1412`): `update:draft` with `createCurrentDraft()`, once hydrated;
    /// a draft equal to the last one sent is not sent again.
    pub(super) fn sync_draft_to_parent(&mut self, cx: &mut Context<Self>) {
        if !self.state.draft_hydrated {
            return;
        }
        self.capture_tab_scroll(self.state.active_tab, cx);
        let value = write_structure_draft(&self.state.current_draft(&self.ctx));
        if self.last_synced.as_ref() == Some(&value) {
            return;
        }
        self.last_synced = Some(value.clone());
        cx.emit(StructureEditorEvent::DraftChanged(value));
    }

    /// The deep watcher of `TSE:4061-4091`: any draft change reruns the preview and syncs the draft.
    pub fn draft_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_can_build_auto_increment();
        self.schedule_preview(window, cx);
        self.sync_draft_to_parent(cx);
        cx.notify();
    }

    /// Changes the drafts, then [`Self::draft_changed`] (the grids' edits and the tests use it).
    pub fn update_draft(
        &mut self,
        f: impl FnOnce(&mut crate::structure::draft::StructureDraftState),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        f(&mut self.state.draft);
        self.draft_changed(window, cx);
    }

    /// The tab's draft was discarded (`discardTabChanges`, `QS:3344`). Vue's kept-alive editor keeps
    /// its in-memory edits and emits `update:draft` again only when the draft changes; it has no sync
    /// before a tab switch. So the current draft becomes the baseline: a flush (`flush_before_switch`)
    /// sends nothing until a real change, and an editor that has not started drops the restored draft
    /// and starts from the database.
    pub fn draft_discarded(&mut self, cx: &mut Context<Self>) {
        self.restored = None;
        self.capture_tab_scroll(self.state.active_tab, cx);
        self.last_synced = Some(write_structure_draft(&self.state.current_draft(&self.ctx)));
    }

    /// `dbx:before-tab-switch`: the current draft (scroll positions included) goes to the tab.
    pub fn flush_draft(&mut self, cx: &mut Context<Self>) {
        self.capture_tab_scroll(self.state.active_tab, cx);
        self.sync_draft_to_parent(cx);
    }

    /// `clearDraft` (`TSE:1791-1794`).
    fn clear_draft(&mut self, cx: &mut Context<Self>) {
        self.state.draft_hydrated = false;
        self.last_synced = None;
        cx.emit(StructureEditorEvent::DraftChanged(Value::Null));
    }

    /// TSE:4081-4090: the DDL tab's editor changed. The tab syncs its text into its draft; a changed
    /// draft reruns the preview and is sent to the tab. P3.5 Task 3 calls it.
    #[allow(dead_code)]
    pub(crate) fn on_ddl_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.ddl_tab.as_mut() else { return };
        if !tab.sync_draft(cx) {
            return;
        }
        self.state.ddl = tab.ddl_edit().clone();
        self.draft_changed(window, cx);
    }

    // ------------------------------------------------------------------ loads

    /// `loadStructure` (`TSE:2069-2245`). Resolves `true` when a current load was applied. The primary
    /// part (columns, comment, partition) is applied first; the secondary facets follow, awaited before
    /// the load counts as finished with `block_secondary` (`blockSecondaryMetadata`).
    pub(super) fn load(&mut self, request: LoadRequest, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let target = self.ctx.target.clone();
        if target.connection_id.is_empty() || target.database.is_empty() || target.is_create_mode() {
            return Task::ready(false);
        }
        let scope = with_required_postgres_primary_key_metadata(
            request.scope,
            &target,
            self.state.active_tab,
            &self.state.loaded,
        );
        if !request.silent {
            self.state.loading = true;
        }
        self.state.set_secondary_loading(&scope, &self.ctx.meta_caps, true);
        self.state.error_message.clear();
        self.state.secondary_errors.clear();
        cx.notify();
        let (backend, facets, seq) = (self.backend.clone(), self.facets.clone(), self.load_seq.clone());
        let (caps, meta_caps, force) = (self.ctx.caps, self.ctx.meta_caps, request.force);
        let fetch =
            async move { load_structure(&*backend, &facets, &seq, &target, &caps, &meta_caps, scope, force).await }
                .boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let primary = with_window(&this, handle, cx, |this, window, cx| {
                this.apply_primary(result, &request, scope, window, cx)
            })
            .flatten();
            let Some((secondary, request_id, counter)) = primary else { return false };
            counter.await;
            if !request.block_secondary {
                with_window(&this, handle, cx, |this, window, cx| this.finish_load(&request, true, window, cx));
            }
            let metadata = secondary.await;
            let current = with_window(&this, handle, cx, |this, window, cx| {
                this.apply_secondary(metadata, request_id, scope, request.show_errors, window, cx)
            })
            .unwrap_or(false);
            if request.block_secondary {
                with_window(&this, handle, cx, |this, window, cx| this.finish_load(&request, current, window, cx));
            }
            current
        })
    }

    /// The primary half of a load: an error is shown (or logged), a stale answer dropped; a current
    /// one is applied and its secondary half handed back.
    fn apply_primary(
        &mut self,
        result: Result<StructureLoad, StructureLoadError>,
        request: &LoadRequest,
        scope: RefreshScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(SecondaryLoad, u64, Task<()>)> {
        let load = match result {
            Ok(load) if self.load_seq.is_current(load.request_id) => load,
            Ok(_) => {
                self.finish_load(request, false, window, cx);
                return None;
            }
            Err(error) => {
                if self.load_seq.is_current(error.request_id) {
                    self.state.set_secondary_loading(&scope, &self.ctx.meta_caps, false);
                }
                if request.show_errors {
                    self.state.error_message = error.message;
                } else {
                    eprintln!("DBX_GPUI structure-editor refresh-failed");
                }
                self.finish_load(request, false, window, cx);
                return None;
            }
        };
        let request_id = load.request_id;
        let secondary = load.secondary.clone();
        let has_columns = load.columns.is_some();
        // Manticore re-derives its columns from the DDL, so only the explicit refresh revalidates them.
        let manticore = self.ctx.db() == Some(dbx_core::models::connection::DatabaseType::ManticoreSearch)
            && self.ctx.meta_caps.ddl;
        let revalidation = revalidation_scope(&load, request.force).filter(|_| !manticore);
        let options = ApplyLoadOptions {
            preserve_draft: request.preserve_draft,
            show_errors: request.show_errors,
            character_length_units_after_save: request.character_length_units.clone(),
            local_column_order: self.stored_local_column_order(cx),
        };
        if self.state.apply_load(load, &self.ctx, options) {
            self.normalize_concurrent_indexes(cx);
        }
        if self.state.finish_partition_probe(&self.ctx) {
            self.schedule_preview(window, cx);
        }
        if let Some((columns, comment)) = revalidation {
            self.revalidate_cached(request_id, columns, comment, window, cx);
        }
        // `TSE:2159`, `:2168`: the table collation (columns loads) and the counter, which the load awaits.
        if has_columns {
            self.load_table_collation(window, cx).detach();
        }
        let counter = self.load_auto_increment(request.preserve_draft, window, cx);
        cx.notify();
        Some((secondary, request_id, counter))
    }

    /// `applySecondaryMetadata` under the load's id; true when it was still current.
    fn apply_secondary(
        &mut self,
        metadata: SecondaryMetadata,
        request_id: u64,
        scope: RefreshScope,
        show_errors: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.load_seq.is_current(request_id) {
            return false;
        }
        self.state.apply_secondary(metadata, show_errors);
        self.state.set_secondary_loading(&scope, &self.ctx.meta_caps, false);
        self.draft_changed(window, cx);
        true
    }

    /// The `finally` of `loadStructure` (`TSE:2236-2244`): `loading` off, the draft marked hydrated
    /// after a current, successful, non-preserving load. A visible load re-checks the active tab
    /// (`watch([activeTab, loading, ...])`); a silent one does not, so a facet that keeps failing is
    /// not fetched in a loop.
    fn finish_load(&mut self, request: &LoadRequest, loaded: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !request.silent {
            self.state.loading = false;
        }
        if loaded && !request.preserve_draft {
            self.mark_hydrated_and_sync(cx);
        }
        if self.deferred_preview && !self.state.secondary.any() {
            self.schedule_preview(window, cx);
        }
        if !request.silent {
            self.load_active_if_needed(window, cx);
        }
        cx.notify();
    }

    /// `revalidateCachedStructureMetadata` (`TSE:2247-2318`): cache-served columns and comment are
    /// fetched again and replace clean drafts.
    fn revalidate_cached(
        &mut self,
        load_request_id: u64,
        columns: bool,
        comment: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.revalidation_seq.begin();
        let (backend, facets, target) = (self.backend.clone(), self.facets.clone(), self.ctx.target.clone());
        let fetch = async move { revalidate(&*backend, &facets, &target, columns, comment).await }.boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let (fresh_columns, fresh_comment) = fetch.await;
            with_window(&this, handle, cx, |this, window, cx| {
                if !this.revalidation_seq.is_current(id) || !this.load_seq.is_current(load_request_id) {
                    return;
                }
                let change = this.state.change_context(&this.ctx);
                let draft = &this.state.draft;
                let apply = revalidation_apply(
                    draft.capture_refresh_scope(&change).columns,
                    this.state.applied_columns_signature.as_deref(),
                    fresh_columns.as_deref(),
                    draft.table_comment == draft.original_table_comment,
                    &draft.original_table_comment,
                    fresh_comment.as_deref(),
                );
                if let (true, Some(columns)) = (apply.columns, fresh_columns.as_deref()) {
                    let order = this.stored_local_column_order(cx);
                    this.state.replace_columns(columns, &this.ctx, &order);
                    this.schedule_preview(window, cx);
                }
                if let (true, Some(comment)) = (apply.comment, fresh_comment) {
                    this.state.draft.original_table_comment = comment.clone();
                    this.state.draft.table_comment = comment;
                }
                if apply.columns || apply.comment {
                    this.sync_draft_to_parent(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `hydrateRestoredDraftFromDatabase` (`TSE:1474-1507`): restored columns without metadata get it.
    fn hydrate_restored_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let target = self.ctx.target.clone();
        if !needs_column_draft_metadata_hydration(&self.state.draft.columns, self.ctx.create_mode())
            || self.state.hydrating
            || target.connection_id.is_empty()
            || target.database.is_empty()
        {
            return Task::ready(());
        }
        self.state.hydrating = true;
        let (backend, facets) = (self.backend.clone(), self.facets.clone());
        let fetch = async move {
            backend.ensure_connected(&target.connection_id).await?;
            let key = target.facet_key(MetadataFacet::Columns);
            let (columns, _) = facets
                .load(key, &target.connection_id, false, || {
                    backend.columns(&target).map(|result| result.map(Some)).boxed_local()
                })
                .await?;
            Ok::<_, String>(columns.unwrap_or_default())
        }
        .boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            with_window(&this, handle, cx, |this, window, cx| {
                this.state.hydrating = false;
                match result {
                    Ok(columns) => {
                        let db = this.ctx.db();
                        this.state.draft.columns =
                            rehydrate_column_drafts_from_metadata(&this.state.draft.columns, &columns, db);
                        this.mark_hydrated_and_sync(cx);
                        this.schedule_preview(window, cx);
                    }
                    Err(_) => eprintln!("DBX_GPUI structure-editor draft-hydration-failed"),
                }
                cx.notify();
            });
        })
    }

    /// `fetchDdl(force)` through the DDL tab (R2); a ready task without one.
    fn fetch_ddl(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        match self.ddl_tab.as_mut() {
            Some(tab) => tab.fetch(force, window, cx),
            None => Task::ready(()),
        }
    }

    /// `ddlLoading` (`TSE:177`): the DDL tab's fetch is in flight.
    pub fn ddl_loading(&self) -> bool {
        self.ddl_tab.as_ref().is_some_and(|tab| tab.is_loading())
    }

    /// `loadVisibleTableComment` for the DDL tab: the comment alone, silently.
    fn load_visible_comment(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        if !self.ctx.caps.caps.comment || (!force && self.state.loaded.contains(&MetadataFacet::Comment)) {
            return Task::ready(false);
        }
        let scope = RefreshScope { table_comment: true, ..RefreshScope::default() };
        let request = LoadRequest {
            silent: true,
            scope,
            block_secondary: true,
            preserve_draft: true,
            force,
            ..LoadRequest::default()
        };
        self.load(request, window, cx)
    }

    /// `loadActiveTableStructureMetadataIfNeeded` (`TSE:3951-3964`): the active tab's facets that have
    /// not loaded yet.
    pub(super) fn load_active_if_needed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.started || self.ctx.create_mode() {
            return;
        }
        if self.state.active_tab == TableInfoTab::Ddl {
            // `TSE:4155`: the DDL text unless it is loading, and the comment.
            if !self.ddl_loading() {
                self.fetch_ddl(false, window, cx).detach();
            }
            self.load_visible_comment(false, window, cx).detach();
            return;
        }
        if self.state.loading || self.state.secondary.any() {
            return;
        }
        let unloaded = unloaded_refresh_scope(self.state.active_tab, &self.state.loaded);
        let scope = with_required_postgres_primary_key_metadata(
            unloaded,
            &self.ctx.target,
            self.state.active_tab,
            &self.state.loaded,
        );
        if !has_refresh_work(&scope) {
            return;
        }
        let request = LoadRequest {
            silent: true,
            scope,
            show_errors: true,
            block_secondary: true,
            preserve_draft: true,
            ..LoadRequest::default()
        };
        let load = self.load(request, window, cx);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            load.await;
            with_window(&this, handle, cx, |this, window, cx| this.apply_initial_target(window, cx));
        })
        .detach();
    }

    /// R7, `watch(refreshVersion)` (`TSE:4135-4149`): another editor saved this table. Triggers and
    /// constraints are dropped unless their tab is active, then the visible facets reload silently.
    pub fn reload_after_external_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ctx.create_mode() || !self.started {
            return;
        }
        self.state.reset_for_reload();
        let scope = visible_refresh_scope(self.state.active_tab);
        let request = LoadRequest { silent: true, scope, show_errors: true, ..LoadRequest::default() };
        self.load(request, window, cx).detach();
    }

    /// `reloadStructureFromDatabase` (`TSE:1859-1883`), the header's Refresh: the caches are dropped and
    /// the visible facets load again; drafts (an edited DDL script included) are discarded. The owner
    /// and engine reloads are the header's (Task 2), the DDL text the DDL tab's (P3.5).
    pub fn reload_from_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ctx.create_mode() {
            return;
        }
        self.state.draft_hydrated = false;
        self.state.reset_for_reload();
        if let Some(cache) = &self.table_meta {
            cache.invalidate_table(&self.ctx.target.table_meta_request());
        }
        self.state.loaded.clear();
        self.state.ddl.draft = None;
        if let Some(tab) = self.ddl_tab.as_mut() {
            tab.reset_draft(cx);
            self.state.ddl = tab.ddl_edit().clone();
        }
        // `TSE:1880`, `:1883`: owner, roles and engine load again beside the structure.
        self.reload_header(window, cx);
        if self.state.active_tab == TableInfoTab::Ddl {
            // `TSE:1880-1881`: `fetchDdl(true)` and the comment, then the draft syncs.
            let ddl = self.fetch_ddl(true, window, cx);
            let comment = self.load_visible_comment(true, window, cx);
            cx.spawn(async move |this, cx| {
                futures::future::join(ddl, comment).await;
                let _ = this.update(cx, |this, cx| this.mark_hydrated_and_sync(cx));
            })
            .detach();
        } else {
            let scope = visible_refresh_scope(self.state.active_tab);
            let request =
                LoadRequest { scope, show_errors: true, block_secondary: true, force: true, ..LoadRequest::default() };
            self.load(request, window, cx).detach();
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ apply

    /// The `ApplyRequest` of the current draft and preview.
    fn apply_request(&self, cx: &App) -> ApplyRequest {
        let settings = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
        let parts = self.preview_parts(cx);
        let state = &self.state;
        let ddl_dirty = state.ddl.is_dirty();
        let sqlite_type_change = state.sqlite_type_change(&self.ctx);
        let sqlite_rebuild = match (sqlite_type_change && !ddl_dirty, state.preview.sqlite_revision.clone()) {
            (true, Some(revision)) => Some((structure_change_options(&parts.input()), revision)),
            _ => None,
        };
        let caps = &self.ctx.caps.caps;
        let concurrent_blocked = concurrent_index_blocking(&state.draft.indexes, caps, &state.concurrent_inputs())
            || state.availability_invalidated;
        ApplyRequest {
            target: self.ctx.target.clone(),
            config: self.ctx.config.clone(),
            create_mode: self.ctx.create_mode(),
            new_table_name: state.draft.new_table_name.clone(),
            statements: state.preview.statements.clone(),
            preview_sql: preview_sql_text(&state.preview.statements, self.ctx.db()),
            sqlite_rebuild,
            sqlite_type_change,
            ddl_dirty,
            refresh_scope: state.draft.capture_refresh_scope(&state.change_context(&self.ctx)),
            columns: state.draft.columns.clone(),
            concurrent_blocked,
            global_query_timeout_secs: global_timeouts(&settings).query_secs,
            query_timeout_inherit: inheritance_for(&self.ctx.target.connection_id, &settings).query,
            table_comment_changed: state.draft.table_comment != state.draft.original_table_comment,
        }
    }

    /// `canApply` (`TSE:1774-1789`).
    pub fn can_apply(&self) -> bool {
        crate::structure::preview::can_apply(&self.state.can_apply_input(&self.ctx, self.state.preview.pending))
    }

    /// `applyChanges` (`TSE:3671-3784`): true when saved. Apply, Mod+S, the close prompt's Save and Save
    /// All use it. A blocked, refused or failed apply resolves false with the editor unchanged (the
    /// error, if any, in `error_message`). In edit mode the task resolves after the post-save refresh.
    pub fn apply_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let target = &self.ctx.target;
        if !self.can_apply() || target.connection_id.is_empty() || target.database.is_empty() {
            return Task::ready(false);
        }
        let request = self.apply_request(cx);
        let create_mode = self.ctx.create_mode();
        self.state.saving = true;
        self.state.error_message.clear();
        cx.notify();
        let factory = self.ports.clone();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let mut ports = factory(cx);
            let outcome = apply_structure_changes(request, &mut *ports).await;
            drop(ports);
            let refresh = with_window(&this, handle, cx, |this, window, cx| {
                this.on_apply_outcome(outcome, create_mode, window, cx)
            });
            match refresh {
                Some(Ok(Some(refresh))) => {
                    refresh.await;
                    true
                }
                Some(Ok(None)) => true,
                Some(Err(())) | None => false,
            }
        })
    }

    /// The UI side of `applyChanges` (`TSE:3745-3780`). `Ok(Some(refresh))` in edit mode after a save
    /// (`refreshStructureAfterSave`), `Ok(None)` in create mode after a save, `Err` otherwise.
    fn on_apply_outcome(
        &mut self,
        outcome: ApplyOutcome,
        create_mode: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<Task<()>>, ()> {
        self.state.saving = false;
        cx.notify();
        let report = match outcome {
            ApplyOutcome::Saved(report) => report,
            ApplyOutcome::Cancelled => return Err(()),
            ApplyOutcome::Blocked(warning) => {
                self.state.error_message = match warning {
                    StructureWarning::Key(key) => crate::i18n::t(cx, key).to_string(),
                    StructureWarning::Text(text) => text,
                };
                return Err(());
            }
            ApplyOutcome::Failed { message, .. } => {
                self.state.error_message = message;
                return Err(());
            }
        };
        Toast::show(crate::i18n::t(cx, "structureEditor.saved"), SAVED_TOAST, cx);
        self.preview_seq.bump();
        // The applied preview goes, and its text selection with it.
        self.set_preview(super::state::PreviewState::default());
        self.state.after_saved(create_mode);
        if let Some(tab) = self.ddl_tab.as_mut() {
            tab.on_saved(cx);
        }
        if create_mode {
            self.clear_draft(cx);
            cx.emit(StructureEditorEvent::Saved { comment_changed: report.comment_changed });
            cx.emit(StructureEditorEvent::Close);
            return Ok(None);
        }
        // Renames and additions refresh the stored local order before the metadata reloads.
        self.persist_local_column_order(false, cx);
        self.state.post_save_refreshing = true;
        cx.emit(StructureEditorEvent::Saved { comment_changed: report.comment_changed });
        let request = LoadRequest {
            silent: true,
            scope: report.refresh_scope,
            show_errors: false,
            block_secondary: true,
            character_length_units: Some(report.character_length_units),
            ..LoadRequest::default()
        };
        let load = self.load(request, window, cx);
        // `refreshStructureAfterSave` (`TSE:2322`): the owner and the engine load beside the structure.
        let owner = self.load_owner(true, false, window, cx);
        let engine = self.load_engine(false, window, cx);
        let handle = window.window_handle();
        Ok(Some(cx.spawn(async move |this, cx| {
            load.await;
            owner.await;
            engine.await;
            // `refreshStructureAfterSave`'s `finally` (`TSE:2320-2331`).
            with_window(&this, handle, cx, |this, window, cx| {
                this.state.post_save_refreshing = false;
                let draft = &this.state.draft;
                if draft.mysql_auto_increment_value != draft.original_mysql_auto_increment_value {
                    this.schedule_preview(window, cx);
                }
                // `if (activeTab.value === "ddl") void fetchDdl(true)` (`TSE:2328`).
                if this.state.active_tab == TableInfoTab::Ddl {
                    this.fetch_ddl(true, window, cx).detach();
                }
                cx.notify();
            });
        })))
    }

    // ------------------------------------------------------------------ keys

    /// `focusSearch` (`TSE:3140-3152`): Columns and Indexes ask their grid to focus its search, DDL asks
    /// the DDL tab; other tabs have no search.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.state.active_tab {
            TableInfoTab::Columns => {
                self.search_focus = Some(TableInfoTab::Columns);
                // `focusColumnSearch` (`TSE:3061`, Task 4).
                self.focus_column_search(window, cx);
                cx.notify();
                true
            }
            TableInfoTab::Indexes => {
                self.search_focus = Some(self.state.active_tab);
                // `focusIndexSearch` (`TSE:3131`, Task 6).
                self.focus_index_search(window, cx);
                cx.notify();
                true
            }
            TableInfoTab::Ddl => self.ddl_tab.as_mut().is_some_and(|tab| tab.focus_search(window, cx)),
            _ => false,
        }
    }

    /// R4: the fixed keys of `onStructureEditorKeydown` (`TSE:3829-3870`). True when handled. Plain
    /// Mod+S and Mod+F are Vue's hard-coded keys (`isPlainModShortcut(event, "s" | "f")`), whatever the
    /// user's `saveSql` / `focusSearch` bindings: Mod+S always applies, Mod+F is taken only when a
    /// search took the focus. Mod+N is always taken (`preventDefault` before `addItemForActiveTab`);
    /// the column keys only on a focused column (`column_ops`, Task 4). The workspace calls it from a
    /// keystroke interceptor, before any key binding (an `Input`'s Shift+Enter or Cmd+Backspace), as
    /// Vue listens on `window`.
    pub fn handle_fixed_shortcut(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(shortcut) = FixedShortcut::of(keystroke) else { return false };
        let taken = match shortcut {
            FixedShortcut::Save => {
                self.apply_changes(window, cx).detach();
                true
            }
            FixedShortcut::FocusSearch => self.focus_search(window, cx),
            FixedShortcut::AddItem => {
                self.add_item_for_active_tab(window, cx);
                true
            }
            FixedShortcut::Column(kind) => self.column_shortcut(kind, window, cx),
        };
        if taken {
            self.close_column_menu(cx);
        }
        taken
    }
}

/// The keys of `onStructureEditorKeydown` this editor handles itself (R4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FixedShortcut {
    /// Plain Mod+S (`TSE:3859-3863`).
    Save,
    /// Plain Mod+F (`TSE:3851-3857`).
    FocusSearch,
    /// Mod+N (`TSE:3865`).
    AddItem,
    /// Shift+Enter, Mod+D, Mod+Delete (and macOS Mod+Backspace) on a focused column (`TSE:3832-3850`).
    Column(ColumnShortcut),
}

impl FixedShortcut {
    /// `isPlainModShortcut` (`TSE:513-517`): Cmd or Ctrl, no Alt or Shift; `isShiftEnterShortcut`
    /// (`TSE:3816`); `isPlainModDeleteShortcut` (`TSE:3820-3827`: Cmd+Backspace only on an empty
    /// input, which `column_ops` checks for [`ColumnShortcut::DropIfEmpty`]).
    pub(super) fn of(keystroke: &gpui_kit::Keystroke) -> Option<Self> {
        // `event.isComposing` (`TSE:514`, `:3817`): a key that left the IME mid-composition is not a
        // shortcut. (GPUI's macOS window sends keys to the IME first while text is marked, so the
        // composing keys themselves never reach the interceptor.)
        if keystroke.is_ime_in_progress() {
            return None;
        }
        let m = &keystroke.modifiers;
        let key = keystroke.key.to_lowercase();
        let plain_mod = (m.platform || m.control) && !m.alt && !m.shift;
        if key == "enter" && m.shift && !m.alt && !m.control && !m.platform {
            return Some(FixedShortcut::Column(ColumnShortcut::AddAfter));
        }
        if !plain_mod {
            return None;
        }
        match key.as_str() {
            "s" => Some(FixedShortcut::Save),
            "f" => Some(FixedShortcut::FocusSearch),
            "n" => Some(FixedShortcut::AddItem),
            "d" => Some(FixedShortcut::Column(ColumnShortcut::Copy)),
            "delete" => Some(FixedShortcut::Column(ColumnShortcut::Drop)),
            "backspace" if m.platform && !m.control => Some(FixedShortcut::Column(ColumnShortcut::DropIfEmpty)),
            _ => None,
        }
    }
}

impl Render for StructureEditor {
    /// The shell (`TSE:4196-5231`), one slot per area (R10): the header, then the bordered tab pane
    /// (strip and `tab_body`) over the preview bar while the structure is not loading, the error bar
    /// and the Apply row, then the dialogs.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        self.sync_density_from_settings(cx);
        let m = self.density_metrics();
        let header = render_header(self, window, cx);
        let body = if self.state.loading {
            self.render_loading(&theme, m.font_size, cx)
        } else {
            self.render_body(&theme, window, cx)
        };
        let error_bar = self.render_error_bar(&theme, cx);
        let apply_row = self.render_apply_row(&theme, cx);
        let dialogs = self.render_copy_fields_dialog(window, cx);
        v_flex()
            .id("structure-editor")
            .debug_selector(|| "structure-editor".into())
            .track_focus(&self.focus_handle)
            .size_full()
            .min_h_0()
            .gap(ds(8.))
            .p(ds(m.shell_padding))
            .overflow_hidden()
            .text_size(ds(m.font_size))
            .text_color(theme.foreground)
            .child(header)
            .child(body)
            .children(error_bar)
            .child(apply_row)
            .children(dialogs)
    }
}

impl StructureEditor {
    /// `v-if="loading"` (`TSE:4281-4284`): the spinner and `common.loading`.
    fn render_loading(&self, theme: &DbxTheme, font_size: f32, cx: &App) -> AnyElement {
        h_flex()
            .id("structure-loading")
            .debug_selector(|| "structure-loading".into())
            .min_h_0()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(ds(8.))
            .text_size(ds(font_size))
            .text_color(theme.muted_foreground)
            .child(spinner("structure-loading-spinner", 16., theme.muted_foreground))
            .child(crate::i18n::t(cx, "common.loading"))
            .into_any_element()
    }

    /// `v-else` (`TSE:4286-5218`): the bordered pane (strip over the active tab) and the preview bar.
    fn render_body(&mut self, theme: &DbxTheme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let strip = self.render_tab_strip(theme, window, cx);
        let tab_body = self.render_tab_body(self.state.active_tab, window, cx);
        let preview = self.render_preview_bar(window, cx);
        v_flex()
            .id("structure-body")
            .debug_selector(|| "structure-body".into())
            .min_h_0()
            .flex_1()
            .gap(ds(8.))
            .overflow_hidden()
            .child(
                v_flex()
                    .id("structure-pane")
                    .debug_selector(|| "structure-pane".into())
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .child(strip)
                    .child(tab_body),
            )
            .child(preview)
            .into_any_element()
    }

    /// The state, for the shell's tests (the grids and bars drive it through events).
    #[doc(hidden)]
    pub fn state_mut(&mut self) -> &mut EditorState {
        &mut self.state
    }

    /// The viewport saved for a tab (`structureScrollPositions`, `TSE:1337`).
    pub fn saved_scroll(&self, tab: TableInfoTab) -> Option<crate::structure::persist::StructureViewport> {
        self.state.scroll.get(&tab).copied()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use dbx_core::models::connection::ConnectionConfig;
    use dbx_core::schema::TablePartitionStatus;
    use dbx_core::types::{ColumnInfo, QueryResult, TableInfo, TriggerInfo};
    use futures::future::LocalBoxFuture;
    use gpui_kit::{AnyElement, Entity, Keystroke, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::query::guarded::Guarded;
    use crate::query::guards::{Clock, SystemClock};
    use crate::structure::apply::ApplyExec;
    use crate::structure::draft::{ConstraintInfo, ForeignKeyInfo, IndexInfo};
    use crate::structure::metadata::StructureTarget;
    use crate::structure::preview::DdlEdit;
    use crate::structure_editor::ddl_hook::DdlTabHook;

    struct Fake;

    fn ok<T: 'static>(value: T) -> LocalBoxFuture<'static, Result<T, String>> {
        Box::pin(async move { Ok(value) })
    }

    impl StructureMetadataBackend for Fake {
        fn ensure_connected(&self, _: &str) -> LocalBoxFuture<'static, Result<(), String>> {
            ok(())
        }
        fn columns(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
            let column = serde_json::from_value(json!({
                "name": "id", "data_type": "int", "is_nullable": false, "column_default": null,
                "is_primary_key": true, "extra": null, "comment": null, "numeric_precision": null,
                "numeric_scale": null, "character_maximum_length": null,
            }))
            .expect("column");
            ok(vec![column])
        }
        fn indexes(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<IndexInfo>, String>> {
            ok(Vec::new())
        }
        fn foreign_keys(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ForeignKeyInfo>, String>> {
            ok(Vec::new())
        }
        fn constraints(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<ConstraintInfo>, String>> {
            ok(Vec::new())
        }
        fn triggers(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TriggerInfo>, String>> {
            ok(Vec::new())
        }
        fn table_comment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
            ok(Some(String::new()))
        }
        fn list_tables(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
            ok(Vec::new())
        }
        fn table_owner(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
            ok(None)
        }
        fn partition_status(
            &self,
            _: &StructureTarget,
        ) -> LocalBoxFuture<'static, Result<TablePartitionStatus, String>> {
            Box::pin(async { Err("no probe".to_string()) })
        }
        fn mysql_auto_increment(&self, _: &StructureTarget) -> LocalBoxFuture<'static, Result<Option<String>, String>> {
            ok(None)
        }
        fn data_types(&self, _: &str, _: &str) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
            ok(Vec::new())
        }
        fn query(
            &self,
            _: &str,
            _: &str,
            _: String,
            _: Option<usize>,
        ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
            Box::pin(async { Err("no query".to_string()) })
        }
    }

    struct NoPorts;

    impl StructureApplyPorts for NoPorts {
        fn run_guarded(
            &mut self,
            _: &StructureTarget,
            _: String,
            _: LocalBoxFuture<'static, Result<ApplyExec, String>>,
        ) -> LocalBoxFuture<'static, Guarded<ApplyExec>> {
            Box::pin(async { Guarded::Cancelled })
        }
        fn list_invalid_indexes(
            &mut self,
            _: &StructureTarget,
        ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
            ok(Vec::new())
        }
        fn execute_batch(
            &mut self,
            _: &StructureTarget,
            _: Vec<String>,
            _: u64,
        ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
            ok(None)
        }
        fn apply_sqlite(
            &mut self,
            _: &StructureTarget,
            _: dbx_core::table_structure_sql::TableStructureSqlOptions,
            _: String,
        ) -> LocalBoxFuture<'static, Result<Option<i64>, String>> {
            ok(None)
        }
        fn record_history(&mut self, _: dbx_core::history::HistoryEntry) -> LocalBoxFuture<'static, ()> {
            Box::pin(async {})
        }
        fn invalidate_caches(&mut self, _: &StructureTarget) {}
        fn clock(&self) -> Rc<dyn Clock> {
            Rc::new(SystemClock)
        }
        fn translate(&self, key: &str, _: &[(&str, &str)]) -> String {
            key.to_string()
        }
    }

    thread_local! {
        /// What the fake DDL tab saw: (activated, deactivated) counts and the next `sync_draft` answer.
        static DDL_CALLS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
        static DDL_SYNC: Cell<bool> = const { Cell::new(false) };
        static DDL_EDIT: RefCell<DdlEdit> =
            RefCell::new(DdlEdit { content: "CREATE TABLE users (id int)".into(), draft: None });
        /// When set, `fetch` waits for this signal (the DDL text is in flight until then).
        static DDL_GATE: RefCell<Option<futures::channel::oneshot::Receiver<()>>> = const { RefCell::new(None) };
        /// `fetch` calls: (force, count).
        static DDL_FETCHES: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
        /// What `is_loading` answers.
        static DDL_LOADING: Cell<bool> = const { Cell::new(false) };
    }

    struct FakeDdlTab(DdlEdit);

    impl StructureDdlTab for FakeDdlTab {
        fn ddl_edit(&self) -> &DdlEdit {
            &self.0
        }
        fn render(&mut self, _: &mut Window, _: &mut Context<StructureEditor>) -> AnyElement {
            gpui_kit::div().into_any_element()
        }
        fn on_activated(&mut self, _: &mut Window, _: &mut Context<StructureEditor>) {
            DDL_CALLS.with(|calls| calls.set((calls.get().0 + 1, calls.get().1)));
        }
        fn on_deactivated(&mut self, _: &mut Context<StructureEditor>) {
            DDL_CALLS.with(|calls| calls.set((calls.get().0, calls.get().1 + 1)));
        }
        fn fetch(&mut self, force: bool, _: &mut Window, cx: &mut Context<StructureEditor>) -> Task<()> {
            DDL_FETCHES.with(|fetches| fetches.borrow_mut().push(force));
            match DDL_GATE.with(|gate| gate.borrow_mut().take()) {
                Some(gate) => cx.spawn(async move |_, _| {
                    let _ = gate.await;
                }),
                None => Task::ready(()),
            }
        }
        fn is_loading(&self) -> bool {
            DDL_LOADING.with(Cell::get)
        }
        fn sync_draft(&mut self, _: &App) -> bool {
            let changed = DDL_SYNC.with(Cell::get);
            if changed {
                self.0 = DDL_EDIT.with(|edit| edit.borrow().clone());
            }
            changed
        }
        fn on_saved(&mut self, _: &mut Context<StructureEditor>) {}
        fn reset_draft(&mut self, _: &mut Context<StructureEditor>) {}
        fn focus_search(&mut self, _: &mut Window, _: &mut Context<StructureEditor>) -> bool {
            true
        }
    }

    fn fake_ddl_tab(
        _: &EditorContext,
        _: Option<&StructureEditorDraft>,
        _: &mut Window,
        _: &mut Context<StructureEditor>,
    ) -> Box<dyn StructureDdlTab> {
        Box::new(FakeDdlTab(DdlEdit { content: "CREATE TABLE users (id int)".into(), draft: None }))
    }

    fn context(cx: &App) -> EditorContext {
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": "c1", "name": "One", "db_type": "mysql", "host": "localhost", "port": 3306,
            "username": "", "password": "",
        }))
        .expect("config");
        let target = StructureTarget::from_config(&config, "app", None, None, "users");
        EditorContext::new(target, config, super::super::ddl_hook::ddl_tab_available(cx))
    }

    fn editor(cx: &mut TestAppContext) -> (Entity<StructureEditor>, VisualTestContext, Rc<RefCell<Vec<Value>>>) {
        editor_with(cx, InitialTabRequest::default())
    }

    fn editor_with(
        cx: &mut TestAppContext,
        initial: InitialTabRequest,
    ) -> (Entity<StructureEditor>, VisualTestContext, Rc<RefCell<Vec<Value>>>) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(DdlTabHook(Some(fake_ddl_tab)));
        });
        let window = cx.add_window(|_, _| gpui_kit::Empty);
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let editor = cx.update(|window, cx| {
            cx.new(|cx| {
                let ctx = context(cx);
                StructureEditor::new_for_test(
                    "s1".into(),
                    ctx,
                    initial,
                    None,
                    Rc::new(Fake),
                    Rc::new(|| Box::new(NoPorts) as Box<dyn StructureApplyPorts>),
                    window,
                    cx,
                )
            })
        });
        let drafts = Rc::new(RefCell::new(Vec::new()));
        let seen = drafts.clone();
        cx.update(|_, cx| {
            cx.subscribe(&editor, move |_, event: &StructureEditorEvent, _| {
                if let StructureEditorEvent::DraftChanged(value) = event {
                    seen.borrow_mut().push(value.clone());
                }
            })
            .detach()
        });
        (editor, cx, drafts)
    }

    /// R2/R3 hooks for P3.5: entering DDL activates the tab, leaving it deactivates it once; an edit
    /// that changed the DDL draft sends one draft, an edit that did not sends none.
    #[gpui_kit::test]
    fn ddl_hook_calls_follow_tab_switches(cx: &mut TestAppContext) {
        let (editor, mut cx, drafts) = editor(cx);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| editor.read(cx).context().ddl_available));
        assert_eq!(DDL_CALLS.with(Cell::get), (0, 0), "the editor opened on Columns");

        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.set_active_tab(TableInfoTab::Ddl, window, cx)));
        assert_eq!(cx.update(|_, cx| editor.read(cx).active_tab()), TableInfoTab::Ddl);
        assert_eq!(DDL_CALLS.with(Cell::get), (1, 0));
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.set_active_tab(TableInfoTab::Ddl, window, cx)));
        assert_eq!(DDL_CALLS.with(Cell::get), (1, 0), "selecting the active tab again does nothing");
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| editor.set_active_tab(TableInfoTab::Columns, window, cx))
        });
        assert_eq!(DDL_CALLS.with(Cell::get), (1, 1), "leaving DDL deactivates it once");
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| editor.set_active_tab(TableInfoTab::Indexes, window, cx))
        });
        assert_eq!(DDL_CALLS.with(Cell::get), (1, 1));
        cx.run_until_parked();

        let before = drafts.borrow().len();
        DDL_SYNC.with(|sync| sync.set(false));
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.on_ddl_edited(window, cx)));
        assert_eq!(drafts.borrow().len(), before, "no change, no draft");
        DDL_EDIT.with(|edit| {
            *edit.borrow_mut() = DdlEdit {
                content: "CREATE TABLE users (id int)".into(),
                draft: Some("ALTER TABLE users ADD name int".into()),
            }
        });
        DDL_SYNC.with(|sync| sync.set(true));
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.on_ddl_edited(window, cx)));
        assert_eq!(drafts.borrow().len(), before + 1, "a changed DDL draft is sent once");
        let sent = drafts.borrow().last().cloned().expect("a draft");
        assert_eq!(sent["ddlDraft"], json!("ALTER TABLE users ADD name int"));
        assert_eq!(sent["dirty"], json!(true));
        let ddl = cx.update(|_, cx| editor.read(cx).state().ddl.clone());
        assert!(ddl.is_dirty());
    }

    /// `Promise.all([fetchDdl(), loadVisibleTableComment()]).then(markDraftHydratedAndSync)`
    /// (`TSE:3916`): an editor mounted on DDL sends no draft until the DDL text is in. Refresh on DDL
    /// fetches again with `force` and waits the same way (`TSE:1880-1881`).
    #[gpui_kit::test]
    fn ddl_mount_waits_for_fetch_before_sync(cx: &mut TestAppContext) {
        let (release, gate) = futures::channel::oneshot::channel();
        DDL_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
        let initial = InitialTabRequest::for_new_tab(Some(TableInfoTab::Ddl), None);
        let (editor, mut cx, drafts) = editor_with(cx, initial);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).active_tab()), TableInfoTab::Ddl);
        assert_eq!(DDL_FETCHES.with(|fetches| fetches.borrow().clone()), [false], "one fetch at the mount");
        assert!(drafts.borrow().is_empty(), "no draft before the DDL text is in");

        let _ = release.send(());
        cx.run_until_parked();
        assert!(!drafts.borrow().is_empty(), "the hydrated draft goes once the fetch resolved");

        let (release, gate) = futures::channel::oneshot::channel();
        DDL_GATE.with(|slot| *slot.borrow_mut() = Some(gate));
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.reload_from_database(window, cx)));
        cx.run_until_parked();
        assert_eq!(DDL_FETCHES.with(|fetches| fetches.borrow().last().copied()), Some(true), "Refresh forces");
        assert!(!cx.update(|_, cx| editor.read(cx).state().draft_hydrated), "not hydrated while the DDL loads");
        let _ = release.send(());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| editor.read(cx).state().draft_hydrated));
    }

    /// `:disabled="loading || saving || ddlLoading"` (`TSE:4202`): the DDL tab's fetch disables Refresh.
    #[gpui_kit::test]
    fn refresh_disabled_while_ddl_tab_loads(cx: &mut TestAppContext) {
        let (editor, mut cx, _) = editor(cx);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.ensure_started(window, cx)));
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| editor.read(cx).refresh_disabled()));
        DDL_LOADING.with(|loading| loading.set(true));
        assert!(cx.update(|_, cx| editor.read(cx).refresh_disabled()));
        assert!(cx.update(|_, cx| editor.read(cx).ddl_loading()));
        DDL_LOADING.with(|loading| loading.set(false));
        assert!(!cx.update(|_, cx| editor.read(cx).refresh_disabled()));
    }

    #[test]
    fn fixed_shortcuts_match_vue() {
        // The platform (and `simulate_keystrokes`) fill `key_char` (Enter is "\n"); a bare parse
        // reads as an IME-in-progress key.
        let key = |text: &'static str| Keystroke::parse(text).expect("keystroke").with_simulated_ime();
        assert_eq!(FixedShortcut::of(&key("cmd-n")), Some(FixedShortcut::AddItem));
        assert_eq!(FixedShortcut::of(&key("ctrl-n")), Some(FixedShortcut::AddItem));
        assert_eq!(FixedShortcut::of(&key("cmd-shift-n")), None, "shift is not plain");
        assert_eq!(FixedShortcut::of(&key("shift-enter")), Some(FixedShortcut::Column(ColumnShortcut::AddAfter)));
        assert_eq!(FixedShortcut::of(&key("cmd-shift-enter")), None);
        assert_eq!(FixedShortcut::of(&key("cmd-d")), Some(FixedShortcut::Column(ColumnShortcut::Copy)));
        assert_eq!(FixedShortcut::of(&key("ctrl-delete")), Some(FixedShortcut::Column(ColumnShortcut::Drop)));
        assert_eq!(FixedShortcut::of(&key("cmd-backspace")), Some(FixedShortcut::Column(ColumnShortcut::DropIfEmpty)));
        assert_eq!(FixedShortcut::of(&key("ctrl-backspace")), None, "Ctrl+Backspace is not a field delete");
        assert_eq!(FixedShortcut::of(&key("n")), None);
        // Plain Mod+S and Mod+F are hard-coded in Vue (`isPlainModShortcut(event, "s" | "f")`).
        assert_eq!(FixedShortcut::of(&key("cmd-s")), Some(FixedShortcut::Save));
        assert_eq!(FixedShortcut::of(&key("ctrl-s")), Some(FixedShortcut::Save));
        assert_eq!(FixedShortcut::of(&key("cmd-alt-s")), None, "alt is not plain");
        assert_eq!(FixedShortcut::of(&key("cmd-f")), Some(FixedShortcut::FocusSearch));
        assert_eq!(FixedShortcut::of(&key("cmd-shift-f")), None);
    }
}
