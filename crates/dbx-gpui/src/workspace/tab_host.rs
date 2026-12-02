//! The workspace on the tab store (P2.7 Task 2).
//!
//! The [`TabStore`] entity holds every open tab (`queryStore.tabs`), the groups and the active
//! tab; the content entities live in [`Workspace::content`] keyed by the same [`TabId`] (the
//! surface's own id, which is also its client session id). The store mirrors what the strip draws
//! from each surface: the target, the run flags, `sql` / `originalSql` of a query tab, the table
//! identity and pending edit count of a data tab.
//!
//! The settings page is not a tab: as in Vue (`settingsPageTabOpen`, `settingsPageActive`,
//! `settingsReturnSurface`, `App.vue:1003-1054`) it is a special page appended to the focused
//! group's strip; closing it returns to the surface that was in front when it opened.

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::{App, Context, Entity, Subscription, Window};
use serde_json::{json, Value};

use super::editor_group::{EditorGroupEvent, TabContent};
use super::title_bar::Toast;
use super::Workspace;
use crate::query::QuerySurface;
use crate::table_data::TableDataSurface;
use crate::tabs::model::{RegisterOptions, TabActivity, TabId, TabMode, TabRecord, TabStore};

/// `settingsReturnSurface` (`App.vue:326`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReturnSurface {
    Query,
    DriverStore,
    #[default]
    Welcome,
}

/// The settings special page: open (`settingsPageTabOpen`), in front (`settingsPageActive`), and
/// where closing it returns to.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SettingsSurface {
    pub open: bool,
    pub active: bool,
    pub return_surface: ReturnSurface,
}

/// Milliseconds since the epoch (`Date.now()`), for `createdAt`.
pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// `tab.tableMeta` as Vue stores it on a data tab (`tableName`, `schema`, `tableType`).
fn table_meta_value(surface: &TableDataSurface) -> Value {
    let meta = surface.data_tab_meta();
    let mut value = json!({ "tableName": meta.table_name, "schema": meta.schema });
    if !meta.table_type.is_empty() {
        value["tableType"] = Value::String(meta.table_type.clone());
    }
    value
}

impl Workspace {
    /// The tab store (`queryStore`'s tabs, groups and activation).
    pub fn tab_store(&self) -> &Entity<TabStore> {
        &self.tab_store
    }

    /// The content of tab `id`.
    pub fn content(&self, id: &str) -> Option<&TabContent> {
        self.contents.get(id)
    }

    /// `settingsPageTabOpen`.
    pub fn settings_open(&self) -> bool {
        self.settings.open
    }

    /// `showSettingsPage`: the settings page is the surface in front.
    pub fn settings_tab_active(&self, _cx: &App) -> bool {
        self.settings.open && self.settings.active
    }

    /// `settingsReturnSurface`.
    pub fn settings_return_surface(&self) -> ReturnSurface {
        self.settings.return_surface
    }

    pub(super) fn settings_flags(&self) -> (bool, bool) {
        (self.settings.open, self.settings.open && self.settings.active)
    }

    pub(super) fn sidebar_layout_value(&self) -> Option<&Value> {
        self.sidebar_layout.as_ref()
    }

    pub(super) fn saved_connection(&self, connection_id: &str) -> Option<&ConnectionConfig> {
        self.saved_configs.iter().find(|config| config.id == connection_id)
    }

    /// The tab in front (`activeTabId`); none while the settings page is.
    pub fn active_tab_id(&self, cx: &App) -> Option<TabId> {
        if self.settings_tab_active(cx) {
            return None;
        }
        self.tab_store.read(cx).active_tab_id().map(str::to_string)
    }

    /// The content in front, if a tab is.
    pub fn active_content(&self, cx: &App) -> Option<TabContent> {
        self.active_tab_id(cx).and_then(|id| self.contents.get(&id).cloned())
    }

    /// A press on a pill (`switchTab` / `activateTab`): pending grid edits are flushed first
    /// (`dbx:before-tab-switch`, `TB:943-948`), the settings page steps back (`switchTab` clears
    /// `settingsPageActive`), then the tab and its group become active.
    pub fn activate_tab(&mut self, id: &str, _window: &mut Window, cx: &mut Context<Self>) {
        self.focus_tab(id, cx);
    }

    /// [`Self::activate_tab`] without a window (shortcuts, the open paths).
    pub(super) fn focus_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.contents.contains_key(id) {
            return;
        }
        if self.active_tab_id(cx).as_deref() != Some(id) {
            self.flush_before_switch(cx);
        }
        self.settings.active = false;
        self.tab_store.update(cx, |store, cx| {
            store.activate(id);
            cx.notify();
        });
        self.repaint_tabs(cx);
    }

    /// `dbx:before-tab-switch`: the grid in front commits its open cell editor; a structure editor in
    /// front stores its draft (scroll positions included).
    pub(super) fn flush_before_switch(&mut self, cx: &mut Context<Self>) {
        let grid = match self.active_content(cx) {
            Some(TabContent::Data(surface)) => surface.read(cx).grid().cloned(),
            Some(TabContent::Query(surface)) => surface.read(cx).result_pane().read(cx).active_grid_entity(cx),
            Some(TabContent::Structure(editor)) => {
                editor.update(cx, |editor, cx| editor.flush_draft(cx));
                None
            }
            // The collection browser's grid listens to `dbx:before-tab-switch` like any grid
            // (`useDataGridEditor.ts:2084-2098`).
            Some(TabContent::Document(browser)) => browser.read(cx).grid().cloned(),
            Some(TabContent::RedisBrowser(_) | TabContent::RedisDashboard(_)) | None => None,
        };
        if let Some(grid) = grid {
            grid.update(cx, |grid, cx| grid.commit_edit(cx));
        }
    }

    /// Adds a tab to the store and its content to the workspace. `subscriptions` live as long as
    /// the tab.
    pub(super) fn register_tab(
        &mut self,
        record: TabRecord,
        content: TabContent,
        options: RegisterOptions,
        subscriptions: Vec<Subscription>,
        cx: &mut Context<Self>,
    ) {
        let id = record.id.clone();
        if options.activate && self.active_tab_id(cx).is_some() {
            self.flush_before_switch(cx);
        }
        // A query tab's results show in the workspace's shared pane, below every group (P2.7 Task 5).
        if let TabContent::Query(surface) = &content {
            surface.update(cx, |surface, cx| surface.set_shared_results(true, cx));
        }
        self.contents.insert(id.clone(), content);
        self.tab_subscriptions.insert(id, subscriptions);
        if options.activate {
            self.settings.active = false;
        }
        self.tab_store.update(cx, |store, cx| {
            store.register(record, options);
            cx.notify();
        });
        self.repaint_tabs(cx);
    }

    /// The strip and the content follow a change the store does not see (settings, contents).
    pub(super) fn repaint_tabs(&self, cx: &mut Context<Self>) {
        self.repaint_groups(cx);
        cx.notify();
    }

    /// Toolbar Settings, `Mod+,` (`openSettings`, `App.vue:1003-1011`): remembers the surface in
    /// front unless the page already is, then shows it.
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if !self.settings_tab_active(cx) {
            self.settings.return_surface = if self.tab_store.read(cx).active_tab_id().is_some() {
                ReturnSurface::Query
            } else {
                ReturnSurface::Welcome
            };
        }
        self.settings.open = true;
        self.settings.active = true;
        self.repaint_tabs(cx);
    }

    /// `openSettings(initialTab)` (`App.vue:1003`): [`Self::open_settings`] on `category`. The
    /// connection dialog's Manage button opens `tunnels`.
    pub fn open_settings_at(&mut self, category: super::settings_page::SettingsCategory, cx: &mut Context<Self>) {
        self.open_settings_at_section(category, None, cx);
    }

    /// `openSettings(initialTab, initialSection)` (`App.vue:1003`): [`Self::open_settings_at`], then the
    /// page scrolls `section` into view (`EditorSettingsDialog.vue:3646-3652`).
    pub fn open_settings_at_section(
        &mut self,
        category: super::settings_page::SettingsCategory,
        section: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(cx);
        if let Some(group) = self.editor_workspace.read(cx).focused_group(cx) {
            group.update(cx, |group, cx| group.select_settings_section(category, section, cx));
        }
    }

    /// `closeSettingsPage` (`App.vue:1048-1055`): the page unmounts and the remembered surface comes
    /// back. The driver store is not built, so that is always the query surface (the store's
    /// active tab, or the welcome screen without one).
    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        if !self.settings.open {
            return;
        }
        self.settings.open = false;
        self.settings.active = false;
        self.update_groups(cx, |group, cx| group.drop_settings_page(cx));
        self.repaint_tabs(cx);
    }

    /// What a pill asks for.
    pub(super) fn on_group_event(&mut self, event: &EditorGroupEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            EditorGroupEvent::Activate(id) => self.activate_tab(id, window, cx),
            EditorGroupEvent::Close(ids) => self.request_close_tabs(ids.clone(), window, cx),
            EditorGroupEvent::TogglePinned(id) => self.tab_store.update(cx, |store, cx| {
                store.toggle_pinned(id);
                cx.notify();
            }),
            EditorGroupEvent::Rename { id, title } => self.rename_tab(id, title, cx),
            EditorGroupEvent::ActivateSettings => {
                if self.settings.open {
                    self.settings.active = true;
                    self.repaint_tabs(cx);
                }
            }
            EditorGroupEvent::CloseSettings => self.close_settings(cx),
            // The tab menu (P2.7 Task 3, `tab_actions.rs`).
            EditorGroupEvent::CloseKeeping { ids, active } => {
                self.close_tabs_keeping(ids.clone(), active.clone(), window, cx)
            }
            EditorGroupEvent::Duplicate(id) => self.duplicate_tab(id, window, cx),
            EditorGroupEvent::Locate(id) => self.locate_tab(id, cx),
            EditorGroupEvent::ToggleZenMode(id) => {
                if self.tab_store.read(cx).active_tab_id() != Some(id.as_str()) {
                    self.activate_tab(id, window, cx);
                }
                self.toggle_zen_mode(cx);
            }
            EditorGroupEvent::Focus(group) => self.focus_group(group, cx),
        }
    }

    /// `queryStore.focusGroup` on a press in a group (`EditorGroup.vue` `@pointerdown.capture`): its
    /// active tab comes to the front and the settings page steps back. A press in the group that
    /// already has the focus changes nothing, so a press inside the settings page (drawn in the
    /// focused group here; Vue draws it outside the groups) keeps it.
    pub(super) fn focus_group(&mut self, group: &str, cx: &mut Context<Self>) {
        if self.tab_store.read(cx).focused_group_id() == group {
            return;
        }
        // The shared result grid changes hands: an open cell editor commits first.
        self.flush_before_switch(cx);
        self.settings.active = false;
        self.tab_store.update(cx, |store, cx| {
            store.focus_group(group);
            cx.notify();
        });
        self.repaint_tabs(cx);
    }

    /// `queryStore.renameTab` (`QS:4284-4304`); the surface keeps the title it is found by
    /// (`findTabByIdentity`). A saved-SQL tab's library rename is Task 9.
    fn rename_tab(&mut self, id: &str, title: &str, cx: &mut Context<Self>) {
        let previous = self.tab_store.read(cx).tab(id).map(|tab| (tab.title.clone(), tab.custom_title));
        let (effect, renamed) = self.tab_store.update(cx, |store, cx| {
            let effect = store.rename(id, title);
            cx.notify();
            let renamed = effect.as_ref().and_then(|_| store.tab(id).map(|tab| tab.title.clone()));
            (effect, renamed)
        });
        let (Some(title), Some(TabContent::Query(surface))) = (renamed, self.contents.get(id).cloned()) else {
            return;
        };
        surface.update(cx, |surface, cx| surface.set_custom_title(Some(title), cx));
        // A saved SQL tab renames its library file (`renameFile`, `QS:4296-4303`): skipped when the stored
        // name is already this one; a failure puts the old title back and toasts.
        if let Some(crate::tabs::model::RenameEffect::SavedSql { id: file_id, name }) = effect {
            if self.saved_sql.read(cx).file(&file_id).is_some_and(|file| file.name == name) {
                return;
            }
            let rename = self.saved_sql.update(cx, |store, cx| store.rename_file(&file_id, &name, cx));
            let tab_id = id.to_string();
            cx.spawn(async move |this, cx| {
                if let Err(error) = rename.await {
                    let _ = this.update(cx, |this, cx| {
                        if let Some((old, custom)) = previous {
                            this.tab_store.update(cx, |store, cx| {
                                if let Some(tab) = store.tab_mut(&tab_id) {
                                    tab.title = old.clone();
                                    tab.custom_title = custom;
                                    cx.notify();
                                }
                            });
                            if let Some(TabContent::Query(surface)) = this.contents.get(&tab_id).cloned() {
                                surface.update(cx, |surface, cx| surface.set_custom_title(Some(old), cx));
                            }
                        }
                        let translate =
                            |key: &str, args: &[(&str, &str)]| crate::i18n::t_args(cx, key, args).to_string();
                        let message = error.message(&translate);
                        Toast::show(
                            crate::i18n::t_args(cx, "savedSql.renameFailed", &[("message", &message)]),
                            std::time::Duration::from_millis(5_000),
                            cx,
                        );
                    });
                }
            })
            .detach();
        }
    }

    /// A new query tab's record (`createTab`, `QS:2518-2561`): `query_<n>` unless titled, `sql` and
    /// `originalSql` from the editor.
    pub(super) fn query_record(&self, surface: &Entity<QuerySurface>, title: Option<String>, cx: &App) -> TabRecord {
        let surface = surface.read(cx);
        let target = surface.target();
        let mut record = TabRecord::blank(
            surface.tab_id().to_string(),
            now_ms(),
            &target.connection_id,
            &target.database,
            TabMode::Query,
        );
        record.schema = target.schema.clone();
        record.catalog = target.catalog.clone();
        record.custom_title = title.is_some();
        record.title = title.unwrap_or_else(|| format!("query_{}", self.tab_store.read(cx).next_query_index()));
        let sql = surface.sql(cx);
        record.original_sql = Some(sql.clone());
        record.sql = sql;
        record
    }

    /// The store follows a query surface's target and run flags.
    pub(super) fn sync_query_tab(&mut self, surface: &Entity<QuerySurface>, cx: &mut Context<Self>) {
        let (id, target, activity) = {
            let surface = surface.read(cx);
            let state = surface.run_state();
            let activity = (state.executing, state.cancelling, state.txn_session.is_some(), state.explaining);
            (surface.tab_id().to_string(), surface.target().clone(), activity)
        };
        let target_changed = self.tab_store.update(cx, |store, cx| {
            let Some(tab) = store.tab_mut(&id) else { return false };
            let (executing, cancelling, txn, explaining) = activity;
            let target_changed = tab.connection_id != target.connection_id
                || tab.database != target.database
                || tab.schema != target.schema
                || tab.catalog != target.catalog;
            let changed = target_changed
                || tab.activity.is_executing != executing
                || tab.activity.is_cancelling != cancelling
                || tab.activity.is_explaining != explaining
                || tab.activity.has_txn_session != txn;
            if changed {
                tab.connection_id = target.connection_id;
                tab.database = target.database;
                tab.schema = target.schema;
                tab.catalog = target.catalog;
                tab.activity.is_executing = executing;
                tab.activity.is_cancelling = cancelling;
                tab.activity.is_explaining = explaining;
                tab.activity.has_txn_session = txn;
                cx.notify();
            }
            target_changed
        });
        // `updateConnection` and its siblings persist the target of a linked saved SQL file.
        if target_changed {
            self.persist_saved_target(&id, cx);
        }
        // The output view and the result pane open flag are saved with the tab (the store's own
        // observer sees only what the record holds); the saver drops a write that changed nothing.
        self.schedule_open_tabs_save(cx);
    }

    /// `updateSql`: the store mirrors the editor text; the strip repaints when the dirty marker
    /// flips.
    pub(super) fn sync_query_sql(&mut self, surface: &Entity<QuerySurface>, clean: bool, cx: &mut Context<Self>) {
        let (id, sql) = {
            let surface = surface.read(cx);
            (surface.tab_id().to_string(), surface.sql(cx))
        };
        self.tab_store.update(cx, |store, cx| {
            let was_dirty = store.is_dirty(&id);
            let Some(tab) = store.tab_mut(&id) else { return };
            if clean {
                tab.original_sql = Some(sql.clone());
            }
            tab.sql = sql;
            if clean || store.is_dirty(&id) != was_dirty {
                cx.notify();
            }
        });
    }

    /// A new data tab's record (`createTab(.., "data", ..)`): titled by the table, with `tableMeta`.
    pub(super) fn data_record(&self, surface: &Entity<TableDataSurface>, cx: &App) -> TabRecord {
        let surface = surface.read(cx);
        let target = surface.target();
        let mut record = TabRecord::blank(
            surface.tab_id().to_string(),
            now_ms(),
            &target.connection_id,
            &target.database,
            TabMode::Data,
        );
        record.title = target.table_name.clone();
        record.schema = target.schema.clone();
        record.catalog = target.catalog.clone();
        record.table_name = Some(surface.data_tab_meta().table_name.clone());
        record.extra.insert("tableMeta".into(), table_meta_value(surface));
        record
    }

    /// The store follows a data surface: its table (a reused tab is retargeted), its load and
    /// result state, and the grid's pending edit count (`DataGridEvent::PendingChanged` re-renders
    /// the surface, `pending_data_change_count`).
    pub(super) fn sync_data_tab(&mut self, surface: &Entity<TableDataSurface>, cx: &mut Context<Self>) {
        let (record, pending) = {
            let pending = surface.read(cx).pending_data_change_count(cx);
            (self.data_record(surface, cx), pending)
        };
        let info = surface.read(cx).tab_info();
        self.tab_store.update(cx, |store, cx| {
            let Some(tab) = store.tab_mut(&record.id) else { return };
            let activity = TabActivity {
                is_executing: info.is_executing,
                pending_changes: pending,
                has_result: info.has_result,
                result_is_error: info.result_is_error,
                ..tab.activity.clone()
            };
            let changed = tab.connection_id != record.connection_id
                || tab.database != record.database
                || tab.schema != record.schema
                || tab.catalog != record.catalog
                || tab.title != record.title
                || tab.table_name != record.table_name
                || tab.extra.get("tableMeta") != record.extra.get("tableMeta")
                || tab.activity != activity;
            if changed {
                tab.connection_id = record.connection_id;
                tab.database = record.database;
                tab.schema = record.schema;
                tab.catalog = record.catalog;
                tab.title = record.title;
                tab.table_name = record.table_name;
                if let Some(meta) = record.extra.get("tableMeta").cloned() {
                    tab.extra.insert("tableMeta".into(), meta);
                }
                tab.activity = activity;
                cx.notify();
            }
        });
    }
}
