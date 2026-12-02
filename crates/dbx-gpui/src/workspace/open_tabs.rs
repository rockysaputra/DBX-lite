//! The workspace side of open-tab persistence (P2.7 Task 6): saving on every change, restoring at
//! start-up, and the lazy part of a restore.
//!
//! Mirrors `queryStore.ts`: the persist watcher (`:2352-2368`, 300 ms after the last change, over the
//! tabs, the active tab, the groups, the focus, the orientation and the sizes), `flushPendingPersist`
//! (`:2385-2393`), `initOpenTabs` (`:2246-2293`, after the connections loaded, with the legacy
//! localStorage migration of `:2266-2287`) and `applyRestoredOpenTabs` (`:2166-2218`).
//!
//! What a restore does and does not run, as Vue:
//! - a query tab comes back with its text, target, selection, scroll, output view and manual-commit
//!   flag; nothing connects and nothing runs (Vue connects on the first run). Its results come back from
//!   the result cache (Task 7), never from re-running the statement;
//! - a data tab comes back as a surface that has not loaded: it connects and loads page one when it is
//!   first in front (Vue mounts the data view on activation and reloads, `QS:2177-2182` drops the
//!   snapshot). Pending cell edits are not persisted, as in Vue;
//! - a saved-SQL tab takes its text from the library once both are loaded (`hydrateSavedSqlTabs`);
//! - a structure tab (P3.4) comes back with its editor built on `structureDraft`; it loads when it is
//!   first in front (R6), and its record (the draft included) is written back as it is until the editor
//!   changes the draft;
//! - kinds with no surface yet (message queues, Nacos, object browsers) are parked: kept in the
//!   payload exactly as read, not drawn.
//!
//! All disk work runs on `services::runtime()` through [`OpenTabsSaver`]; nothing here blocks the
//! foreground thread, and nothing is written per frame. No connection secret is read: a tab carries a
//! connection id only.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::{AppContext as _, BorrowAppContext as _, Context, Entity, Subscription, Task, Window};
use serde_json::{json, Map, Value};

use super::editor_group::TabContent;
use super::Workspace;
use crate::query::executor::QueryTarget;
use crate::query::{QuerySurface, QuerySurfaceEvent};
use crate::services::{self, Services};
use crate::settings::editor::EditorSettingsView;
use crate::settings::SettingsStore;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::table_data::surface::data_tab_target;
use crate::table_data::{TableDataEvent, TableDataSurface};
use crate::tabs::model::{RegisterOptions, TabId, TabMode, TabRecord};
use crate::tabs::persist::{
    restore_legacy, restore_with, saved_tab, serialize_open_tabs, LiveTabState, OpenTabsRestoreMode, RestoreOptions,
    RestoredTabs, SavedOpenTab, LEGACY_ACTIVE_TAB_KEY, LEGACY_OPEN_TABS_KEY,
};
use crate::tabs::saver::{OpenTabsSaver, StorageSink};

/// The persistence state of the workspace.
#[derive(Default)]
pub(super) struct OpenTabsState {
    /// `None` without `Services` (partial test setups): nothing is persisted.
    pub saver: Option<OpenTabsSaver>,
    pub restore_started: bool,
    /// The restore finished (`isOpenTabsLoaded`): until then nothing is written, so an empty store can
    /// never overwrite the saved payload.
    pub ready: bool,
    /// Restored data tabs that have not loaded yet; each loads when it is first in front.
    pub data_pending: HashSet<TabId>,
    /// The restore finished before the SQL Library: the saved-SQL tabs hydrate when it loads.
    pub hydrate_pending: bool,
    /// Saved tabs of kinds GPUI has no surface for yet, written back unchanged.
    pub parked: Vec<SavedOpenTab>,
}

impl OpenTabsState {
    pub fn new(cx: &gpui_kit::App) -> Self {
        let saver = cx
            .try_global::<Services>()
            .map(|services| OpenTabsSaver::new(Arc::new(StorageSink(services.storage.clone()))));
        OpenTabsState { saver, ..OpenTabsState::default() }
    }
}

/// Runs `future` on the dbx-core runtime; the answer comes back to the foreground.
fn on_runtime<T: Send + 'static>(
    future: impl Future<Output = Result<T, String>> + Send + 'static,
) -> impl Future<Output = Result<T, String>> {
    let spawned = services::runtime().map(|runtime| runtime.spawn(future));
    async move {
        match spawned {
            Ok(task) => task.await.unwrap_or_else(|error| Err(format!("dbx-core task failed: {error}"))),
            Err(error) => Err(error),
        }
    }
}

/// The saved `uiState` with the live output view and pane flag laid over it. Dragged column widths
/// are memory only (Vue's `dataGridColumnWidthState.ts`), so a `gridColumnWidths` key an earlier build
/// wrote is dropped here and never written back.
fn merged_ui_state(stored: Option<Value>, live: Option<Value>, mode: &str) -> Option<Value> {
    let mut ui = match stored {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if let Some(Value::Object(live)) = live {
        for (key, value) in live {
            ui.insert(key, value);
        }
    }
    let mut page = match ui.remove("page") {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let mut snapshot = match page.remove(mode) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    snapshot.remove("gridColumnWidths");
    if !snapshot.is_empty() {
        page.insert(mode.to_string(), Value::Object(snapshot));
    }
    page.retain(|_, other| match other {
        Value::Object(map) => {
            map.remove("gridColumnWidths");
            !map.is_empty()
        }
        _ => true,
    });
    if !page.is_empty() {
        ui.insert("page".into(), Value::Object(page));
    }
    (!ui.is_empty()).then_some(Value::Object(ui))
}

/// The tab modes `applyRestoredOpenTabs` builds content for; every other mode is parked and written back
/// untouched. P5.2 Task 3 added `redis` and `redis-dashboard`.
fn is_restorable_mode(mode: &TabMode) -> bool {
    match mode {
        TabMode::Query | TabMode::Data | TabMode::Structure => true,
        TabMode::Other(mode) => {
            mode == super::redis_tabs::REDIS_MODE
                || mode == super::redis_tabs::REDIS_DASHBOARD_MODE
                || mode == crate::document::tab::MONGO_TAB_MODE
        }
    }
}

impl Workspace {
    // ------------------------------------------------------------------ saving

    /// What the editor, the result pane and the data grid of tab `id` know that its record does not.
    pub(super) fn live_tab_state(&self, id: &str, cx: &gpui_kit::App) -> Option<LiveTabState> {
        let content = self.contents.get(id)?;
        let stored_ui = self.tab_store.read(cx).tab(id).and_then(|tab| tab.extra.get("uiState").cloned());
        match content {
            TabContent::Query(surface) => {
                let surface = surface.read(cx);
                let (selection, viewport) = surface.editor_state(cx);
                Some(LiveTabState {
                    editor_viewport: Some(viewport),
                    editor_selection: Some(selection),
                    ui_state: merged_ui_state(stored_ui, Some(surface.ui_state(cx)), "query"),
                    auto_commit: Some(surface.run_state().auto_commit),
                    last_executed_sql: surface.results(cx).last_executed_sql().map(str::to_string),
                    extra: Map::new(),
                    // The runs and the evicted result as they are now (Task 7).
                    results: Some(surface.results(cx).persisted()),
                })
            }
            TabContent::Data(surface) => {
                let surface = surface.read(cx);
                let text = |value: Option<&str>| value.map_or(Value::Null, |text| Value::String(text.to_string()));
                let mut extra = Map::new();
                extra.insert("whereInput".into(), text(surface.where_input()));
                extra.insert("orderByInput".into(), text(surface.order_by_input()));
                extra.insert("resultPageLimit".into(), json!(surface.page_limit()));
                extra.insert(
                    "resultPageOffset".into(),
                    surface.page_window().map_or(Value::Null, |window| json!(window.offset())),
                );
                Some(LiveTabState {
                    ui_state: merged_ui_state(stored_ui, None, "data"),
                    extra,
                    ..LiveTabState::default()
                })
            }
            // The editor writes its draft into the record (`update:draft`): the record is the state.
            TabContent::Structure(_) => None,
            // Nothing the record does not hold: a Redis tab's state is its connection and database.
            TabContent::RedisBrowser(_) => None,
            // A collection tab's state is its record (connection, database, collection, kind).
            TabContent::Document(_) => None,
            // Instance Info saves its page namespace (`useTabUiState(.., "RedisDashboard")`, `tabUiState.ts`).
            TabContent::RedisDashboard(shell) => {
                let page = shell.read(cx).page_state(cx).map(|state| {
                    json!({ "page": { (super::redis_tabs::REDIS_DASHBOARD_MODE): { "RedisDashboard": state } } })
                });
                Some(LiveTabState {
                    ui_state: merged_ui_state(stored_ui, page, super::redis_tabs::REDIS_DASHBOARD_MODE),
                    ..LiveTabState::default()
                })
            }
        }
    }

    /// The payload as it would be written now (`saveTabs`); `None` until the restore has finished.
    pub(super) fn collect_open_tabs(&self, cx: &gpui_kit::App) -> Option<Value> {
        if !self.open_tabs.ready {
            return None;
        }
        let live = |id: &str| self.live_tab_state(id, cx);
        let mut payload = serialize_open_tabs(self.tab_store.read(cx), &live);
        payload.tabs.extend(self.open_tabs.parked.iter().cloned());
        Some(payload.to_value())
    }

    /// Arms the 300 ms save (`watch([_persistSnapshot, activeTabId, groups, ...])`, `QS:2352-2368`).
    pub(super) fn schedule_open_tabs_save(&mut self, cx: &mut Context<Self>) {
        if !self.open_tabs.ready {
            return;
        }
        let Some(saver) = &mut self.open_tabs.saver else { return };
        let workspace = cx.weak_entity();
        saver.schedule(move |cx| workspace.update(cx, |this, cx| this.collect_open_tabs(cx)).ok().flatten(), cx);
    }

    /// `flushPendingPersist`: the open tabs are written now. Resolves when the write finished; `Err` is
    /// the failed write. Before the restore has finished it only waits for the writes already queued.
    pub fn flush_open_tabs(&mut self, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        let payload = self.collect_open_tabs(cx);
        match &mut self.open_tabs.saver {
            Some(saver) => saver.flush(payload, cx),
            None => Task::ready(Ok(())),
        }
    }

    /// The open-tabs restore finished and saves are allowed.
    pub fn open_tabs_ready(&self) -> bool {
        self.open_tabs.ready
    }

    /// Sends the saves to `sink` instead of the database (tests make a write fail with it).
    pub fn replace_open_tabs_sink(&mut self, sink: Arc<dyn crate::tabs::saver::OpenTabsSink>) {
        self.open_tabs.saver = Some(OpenTabsSaver::new(sink));
    }

    // ------------------------------------------------------------------ restoring

    /// `initOpenTabs`, called once the saved connections are known. The row is read off the foreground
    /// thread; the tabs are built when it arrives.
    pub(super) fn begin_open_tabs_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_tabs.restore_started {
            return;
        }
        self.open_tabs.restore_started = true;
        let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else {
            self.open_tabs.ready = true;
            return;
        };
        let mode = cx
            .try_global::<EditorSettingsView>()
            .map_or(OpenTabsRestoreMode::All, |view| OpenTabsRestoreMode::from_setting(&view.open_tabs_restore_mode()));
        let valid: HashSet<String> = self.saved_configs.iter().map(|config| config.id.clone()).collect();
        let legacy = |key: &str| {
            cx.try_global::<SettingsStore>()
                .and_then(|store| store.raw(key))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let legacy = (legacy(LEGACY_OPEN_TABS_KEY), legacy(LEGACY_ACTIVE_TAB_KEY));
        let load = on_runtime(async move { storage.load_open_tabs_state().await });
        cx.spawn_in(window, async move |this, cx| {
            let saved = load.await.unwrap_or_else(|error| {
                eprintln!("DBX_GPUI open-tabs-load-error {error}");
                None
            });
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_open_tabs_restore(saved, mode, valid, legacy, window, cx)
            });
        })
        .detach();
    }

    fn finish_open_tabs_restore(
        &mut self,
        saved: Option<Value>,
        mode: OpenTabsRestoreMode,
        valid: HashSet<String>,
        legacy: (Option<String>, Option<String>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = RestoreOptions { mode, valid_connection_ids: Some(valid), query_only: false };
        let mut migrated = false;
        let restored = match saved.as_ref().and_then(|saved| restore_with(saved, &options)) {
            Some(restored) => Some(restored),
            // `app_state.open_tabs` is absent: the importer's localStorage rows (`QS:2266-2287`).
            None if legacy.0.is_some() || legacy.1.is_some() => {
                migrated = true;
                Some(restore_legacy(legacy.0.as_deref(), legacy.1.as_deref(), &options))
            }
            None => None,
        };
        if let Some(restored) = restored {
            self.apply_restored_tabs(restored, window, cx);
        }
        self.open_tabs.ready = true;
        // `scheduleResultCacheMaintenance` (`QS:2236-2243`, `:2262`, `:2291`): the live keys come from the
        // restored tabs.
        self.schedule_result_cache_maintenance(cx);
        if migrated || (mode == OpenTabsRestoreMode::None && saved.is_some()) {
            // The migrated (or cleared) state is written first; only then are the old rows removed.
            let flush = self.flush_open_tabs(cx);
            cx.spawn(async move |this, cx| {
                if flush.await.is_ok() {
                    let _ = this.update(cx, |_, cx| {
                        if cx.has_global::<SettingsStore>() {
                            cx.update_global::<SettingsStore, _>(|store, _| {
                                let _ = store.set_raw(LEGACY_OPEN_TABS_KEY, Value::Null);
                                let _ = store.set_raw(LEGACY_ACTIVE_TAB_KEY, Value::Null);
                            });
                        }
                    });
                }
            })
            .detach();
        }
    }

    /// `applyRestoredOpenTabs`: the content of every tab is built, then the store is replaced in one
    /// step, so the groups are in place before the editor area draws them (they do not animate in).
    pub fn apply_restored_tabs(&mut self, restored: RestoredTabs, window: &mut Window, cx: &mut Context<Self>) {
        let RestoredTabs { mut store, per_tab } = restored;
        let unsupported: Vec<TabId> = store
            .tabs()
            .iter()
            .filter(|tab| !is_restorable_mode(&tab.mode) || self.is_parked_document_record(tab))
            .map(|tab| tab.id.clone())
            .collect();
        for id in unsupported {
            if let Some(record) = store.remove(&id) {
                self.open_tabs.parked.push(saved_tab(&record, None));
            }
        }

        let records: Vec<TabRecord> = store.tabs().to_vec();
        let mut data_ids = Vec::new();
        for record in &records {
            let live = per_tab.get(&record.id).cloned().unwrap_or_default();
            let built = match record.mode {
                TabMode::Data => self.restore_data_content(record, window, cx).map(|(content, subs, schema)| {
                    if let Some(tab) = store.tab_mut(&record.id) {
                        tab.schema = schema;
                    }
                    data_ids.push(record.id.clone());
                    (content, subs)
                }),
                // Built now, started on its first activation (R6).
                TabMode::Structure => self.restore_structure_content(record, window, cx),
                // P5.2 Task 3: a Redis browser and Instance Info.
                // P5.5 Task 3: a collection browser, built now and started on its first activation (R6).
                TabMode::Other(_) if record.mode.as_str() == crate::document::tab::MONGO_TAB_MODE => {
                    self.restore_document_content(record, window, cx)
                }
                TabMode::Other(_) => self.restore_redis_content(record, window, cx),
                _ => Some(self.restore_query_content(record, &live, window, cx)),
            };
            match built {
                Some((content, subscriptions)) => {
                    self.contents.insert(record.id.clone(), content);
                    self.tab_subscriptions.insert(record.id.clone(), subscriptions);
                }
                None => {
                    store.remove(&record.id);
                }
            }
        }

        if self.tab_store.read(cx).tabs().is_empty() {
            let groups: Vec<String> = store.groups().iter().map(|group| group.id.clone()).collect();
            self.editor_workspace.update(cx, |workspace, _| workspace.expect_groups(groups));
            self.tab_store.update(cx, |current, cx| {
                *current = store;
                cx.notify();
            });
        } else {
            // Tabs opened before the restore arrived stay where they are; the restored ones follow.
            self.tab_store.update(cx, |current, cx| {
                for tab in store.tabs().to_vec() {
                    current.register(tab, RegisterOptions { activate: false, insert_after: None });
                }
                cx.notify();
            });
        }
        self.open_tabs.data_pending.extend(data_ids);
        self.repaint_tabs(cx);
        self.open_pending_restored_data(window, cx);

        // `hydrateSavedSqlTabs`: needs the library's files.
        if self.saved_sql.read(cx).is_loaded() {
            self.hydrate_saved_sql_tabs(window, cx);
        } else {
            self.open_tabs.hydrate_pending = true;
        }
        self.restore_external_tabs(window, cx);
        if let Some(surface) = self.active_query_surface(cx) {
            let handle = surface.read(cx).editor_focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    /// A restored query tab: its editor and result pane, its saved state applied, subscriptions as
    /// `adopt_query_surface` wires them. Nothing connects and nothing runs.
    fn restore_query_content(
        &mut self,
        record: &TabRecord,
        live: &LiveTabState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (TabContent, Vec<Subscription>) {
        let target = QueryTarget {
            connection_id: record.connection_id.clone(),
            database: record.database.clone(),
            schema: record.schema.clone(),
            catalog: record.catalog.clone(),
        };
        let executor = self.executor_for(cx);
        let sql = record.sql.clone();
        let surface = cx.new(|cx| QuerySurface::new(target, executor, &sql, window, cx));
        let connection = self.saved_config(&record.connection_id);
        let (configs, layout) = (self.saved_configs.clone(), self.sidebar_layout.clone());
        surface.update(cx, |surface, cx| {
            surface.restore_tab_id(record.id.clone(), cx);
            // Its results show in the workspace's shared pane, as `register_tab` sets for a new tab;
            // without this the surface drew the same pane a second time in its own split.
            surface.set_shared_results(true, cx);
            surface.set_connection_list(&configs, layout.as_ref(), cx);
            if connection.is_some() {
                surface.set_connection(connection, cx);
            }
            if record.custom_title {
                surface.set_custom_title(Some(record.title.clone()), cx);
            }
            if record.external.is_some() {
                surface.set_external_file(true, cx);
            }
            if let Some(auto_commit) = live.auto_commit {
                surface.restore_auto_commit(auto_commit, cx);
            }
            if let Some(sql) = &live.last_executed_sql {
                surface.restore_last_executed_sql(sql.clone(), cx);
            }
            // The runs and an evicted result come back as cache keys; each is read when shown (Task 7).
            if let Some(results) = &live.results {
                surface.restore_results(results, cx);
            }
            surface.restore_editor_state(live.editor_selection, live.editor_viewport, cx);
            if let Some(ui) = &live.ui_state {
                surface.restore_ui_state(ui, cx);
            }
        });
        let observe = cx.observe(&surface, |this, surface, cx| this.sync_query_tab(&surface, cx));
        let events = cx.subscribe_in(&surface, window, |this, surface, event: &QuerySurfaceEvent, window, cx| {
            this.on_surface_event(surface, event, window, cx)
        });
        (TabContent::Query(surface), vec![observe, events])
    }

    /// A restored data tab: a surface on the saved table that loads when it is first in front. `None`
    /// when its connection is gone (the restore already drops those). The third value is the schema the
    /// tab keeps (`connectionObjectTreeNodeSchema`, `QS:2172-2174`).
    fn restore_data_content(
        &mut self,
        record: &TabRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(TabContent, Vec<Subscription>, Option<String>)> {
        let config: ConnectionConfig = self.saved_config(&record.connection_id)?;
        let table = record.table_name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| record.title.clone());
        let table_type = record.table_type().unwrap_or("TABLE").to_string();
        let node_type = match table_type.as_str() {
            "VIEW" => NodeType::View,
            "MATERIALIZED_VIEW" => NodeType::MaterializedView,
            _ => NodeType::Table,
        };
        let schema = record.schema.clone().or_else(|| record.table_meta_schema().map(str::to_string));
        let mut node = TreeNode::new(
            format!("{}:{}:{}:{}", record.connection_id, record.database, schema.as_deref().unwrap_or(""), table),
            table.clone(),
            node_type,
        );
        node.connection_id = Some(record.connection_id.clone());
        node.database = Some(record.database.clone());
        node.catalog = record.catalog.clone();
        node.schema = schema;
        node.table_type = Some(table_type);
        let target = data_tab_target(&node, Some(&config))?;
        let schema = target.schema.clone();
        let executor = self.executor_for(cx);
        let surface = cx.new(|cx| TableDataSurface::new(target, node, executor, window, cx));
        let text = |key: &str| record.extra.get(key).and_then(Value::as_str).map(str::to_string);
        surface.update(cx, |surface, cx| {
            surface.restore_tab_id(record.id.clone());
            surface.set_connection(Some(config), cx);
            surface.restore_conditions(text("whereInput"), text("orderByInput"));
        });
        let observe = cx.observe(&surface, |this, surface, cx| this.sync_data_tab(&surface, cx));
        let events = cx.subscribe_in(&surface, window, |this, surface, event: &TableDataEvent, window, cx| {
            this.on_table_data_event(surface, event, window, cx)
        });
        Some((TabContent::Data(surface), vec![observe, events], schema))
    }

    /// A restored data tab loads when it is first in front: the connection opens through the tree (with
    /// its password prompt), then page one runs (`SO:380-405`).
    pub(super) fn open_pending_restored_data(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_tabs.data_pending.is_empty() {
            return;
        }
        let Some(id) = self.active_tab_id(cx) else { return };
        if !self.open_tabs.data_pending.remove(&id) {
            return;
        }
        let Some(TabContent::Data(surface)) = self.contents.get(&id).cloned() else { return };
        let connection_id = surface.read(cx).target().connection_id.clone();
        self.connect_and_open_data(surface, &connection_id, window, cx);
    }

    /// The SQL Library finished loading: restored saved-SQL tabs take their text (Task 9's hook).
    pub(super) fn library_loaded_for_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.open_tabs.hydrate_pending) {
            self.hydrate_saved_sql_tabs(window, cx);
        }
    }

    /// Restored query tabs linked to an external SQL file (Task 10): each keeps its `ExternalLink` (path,
    /// stored version, ignored version, missing flag; the surface's Save state follows it) and the
    /// titles are worked out again for the whole set (`refreshExternalSqlFileTitles`). Nothing reads
    /// the file here: the first time such a tab is in front the change check compares the stored version
    /// with the file and asks, or updates the version silently, as Vue does.
    pub(super) fn restore_external_tabs(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let any = self.tab_store.read(cx).tabs().iter().any(|tab| tab.external_path().is_some());
        if any {
            self.refresh_external_titles(cx);
        }
    }

    /// The tabs restored so far, for tests: the surface of tab `id`.
    pub fn restored_query_surface(&self, id: &str) -> Option<Entity<QuerySurface>> {
        self.contents.get(id).and_then(|content| content.query().cloned())
    }
}
