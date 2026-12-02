//! The workspace side of the SQL Library (P2.7 Task 9): the save flow, the open flow, the unsaved
//! changes dialog's Save and Save All, the welcome list, the sidebar's Queries rows, the panel's
//! context and the save feedback.
//!
//! Save (`App.vue:1854-2046`):
//! - [`Workspace::save_tab`] (toolbar Save, `Mod+S`, `openSaveSqlDialog`): a tab linked to a library
//!   file overwrites it in place with the tab's target; any other query tab opens the dialog
//!   ([`super::save_sql_dialog`]); a tab with an external file saves to disk (Task 10).
//! - The unsaved-changes dialog's Save and Save All (`handleSaveTab`, `handleSaveAllPendingTabClose`)
//!   save, then close the tab(s).
//! - With `formatSqlOnSqlFileSave` on, the SQL is formatted first (`format_on_save.rs`, Ruling R8).
//!
//! Open (`QS:4353-4399`): [`Workspace::open_saved_sql`] reuses a tab with the same `savedSqlId`,
//! else opens one in the focused group with the remembered cursor, then makes the connection active
//! and records the usage.

use std::time::{Duration, Instant};

use dbx_core::saved_sql::{SavedSqlFile, SavedSqlFolder};
use gpui_kit::{AppContext as _, Context, Entity, Task, Window};

use super::editor_group::TabContent;
use super::save_sql_dialog::SaveSqlDialog;
use super::tab_host::now_ms;
use super::title_bar::save_feedback;
use super::title_bar::Toast;
use super::welcome::{redacted_name, SavedSqlHistoryItem};
use super::Workspace;
use crate::i18n::{t, t_args};
use crate::panels::host::RightPanel;
use crate::panels::sql_library::PanelContext;
use crate::query::executor::QueryTarget;
use crate::query::QuerySurface;
use crate::saved_sql::positions::{self, Selection};
use crate::saved_sql::rules::{
    default_saved_sql_name, rank_saved_sql_history, resolve_execution_target, target_from_tab, HistoryScope,
    OpenTargetMode, SavedSqlTarget,
};
use crate::saved_sql::store::{SaveFileRequest, SavedSqlError};
use crate::saved_sql::{hydrate_tab, needs_hydration, SavedSqlStore, SavedSqlStoreEvent, WELCOME_LIMIT};
use crate::services::{self, Services};
use crate::settings::editor::EditorSettingsView;
use crate::tabs::model::{TabId, TabMode};

/// `toast(t("savedSql.saved"), 2000)`.
const SAVED_TOAST_MS: u64 = 2_000;
/// `toast(t("savedSql.saveFailed", ..), 5000)`.
const FAILURE_TOAST_MS: u64 = 5_000;

/// A save that waits on the dialog and then closes its tab (`pendingSaveAndCloseTabId`,
/// `pendingPrevActiveTabId`).
#[derive(Clone, Debug)]
pub(super) struct PendingSave {
    pub tab_id: TabId,
    pub prev_active: Option<TabId>,
}

/// The save state the workspace keeps.
#[derive(Default)]
pub(super) struct SaveFlow {
    pub pending: Option<PendingSave>,
    /// `sqlLibrarySaveFeedbackId`'s start: the toolbar icon animates for [`save_feedback::TOTAL_MS`].
    pub feedback_started: Option<Instant>,
    /// The tabs whose next target change comes from opening a file (`persistSavedSqlTarget: false`).
    pub skip_target_persist: Vec<TabId>,
}

impl Workspace {
    /// The SQL Library store.
    pub fn saved_sql(&self) -> &Entity<SavedSqlStore> {
        &self.saved_sql
    }

    /// The SQL Library panel view.
    pub fn sql_library_panel(&self) -> &Entity<crate::panels::sql_library::SqlLibraryPanel> {
        &self.sql_library_panel
    }

    /// Time since the last save while the toolbar icon still animates.
    pub(super) fn save_feedback_elapsed(&self) -> Option<Duration> {
        self.save_flow
            .feedback_started
            .map(|started| started.elapsed())
            .filter(|elapsed| save_feedback::is_running(*elapsed))
    }

    /// `notifySqlLibrarySaved` / `notifyNewSqlLibrarySaved`: the toast and the icon feedback. The
    /// flying ghost from the dialog's button is not ported (Ruling R7).
    pub(super) fn notify_sql_library_saved(&mut self, cx: &mut Context<Self>) {
        Toast::show(t(cx, "savedSql.saved"), Duration::from_millis(SAVED_TOAST_MS), cx);
        self.save_flow.feedback_started = Some(Instant::now());
        cx.notify();
    }

    fn save_failed_toast(&self, error: &SavedSqlError, cx: &mut gpui_kit::App) {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let message = error.message(&translate);
        Toast::show(
            t_args(cx, "savedSql.saveFailed", &[("message", &message)]),
            Duration::from_millis(FAILURE_TOAST_MS),
            cx,
        );
    }

    // ------------------------------------------------------------------ save

    /// `canSaveSqlTab`: an external file or non-blank SQL.
    pub fn can_save_sql(&self, id: &str, cx: &gpui_kit::App) -> bool {
        self.tab_store.read(cx).tab(id).is_some_and(|tab| {
            tab.mode == TabMode::Query && (tab.external_path().is_some() || !tab.sql.trim().is_empty())
        })
    }

    /// `tab.objectSource` is set: the saves go to the object (`APP:1809`, `:1870`, `:1919`), never to
    /// the SQL Library or a file.
    fn has_object_source(&self, id: &str, cx: &gpui_kit::App) -> bool {
        self.tab_store.read(cx).tab(id).is_some_and(|tab| tab.has_object_source())
    }

    /// The `saveSql` shortcut (`App.vue:3198-3207`): a query tab in front and no save dialog open; other
    /// tabs ignore it. A structure tab applies on the plain Mod+S its editor hard-codes
    /// (`TSE:3859-3863`), which the R4 keystroke interceptor routes before this binding, so a rebound
    /// `saveSql` does not apply a structure change (as in Vue).
    pub fn save_active_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.save_dialog().is_some() {
            return;
        }
        let Some(id) = self.active_tab_id(cx) else { return };
        if self.tab_store.read(cx).tab(&id).is_none_or(|tab| tab.mode != TabMode::Query) {
            return;
        }
        self.save_tab(&id, window, cx);
    }

    /// `openSaveSqlDialog(tabId)` (`App.vue:1915-1950`): linked tabs overwrite, others ask.
    pub fn save_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_save_sql(id, cx) {
            return;
        }
        // `if (tab.objectSource) { await saveActiveObjectSource(tab); return; }` (`APP:1919-1922`).
        if self.has_object_source(id, cx) {
            self.save_object_source_tab(id, window, cx).detach();
            return;
        }
        let (external, saved_id) = {
            let tab = self.tab_store.read(cx).tab(id).cloned();
            match tab {
                Some(tab) => (tab.external_path().is_some(), tab.saved_sql_id.clone()),
                None => return,
            }
        };
        if external {
            // `saveExternalSqlPath`: a tab linked to a disk file saves to it (`external_sql.rs`).
            self.save_external_tab(id, false, window, cx).detach();
            return;
        }
        let existing = saved_id.and_then(|file| self.saved_sql.read(cx).file(&file).cloned());
        match existing {
            Some(existing) => {
                let save = self.save_to_existing(id, existing, cx);
                let tab_id = id.to_string();
                cx.spawn(async move |this, cx| match save.await {
                    Ok(saved) => {
                        let _ = this.update(cx, |this, cx| {
                            this.after_library_save(&tab_id, &saved, cx);
                            this.notify_sql_library_saved(cx);
                        });
                    }
                    Err(error) => {
                        let _ = cx.update(|cx| {
                            let _ = this.update(cx, |this, cx| this.save_failed_toast(&error, cx));
                        });
                    }
                })
                .detach();
            }
            None => self.open_save_dialog(id, window, cx),
        }
    }

    /// The target a save stores (`savedSqlTargetForSave`, `App.vue:1749-1756`).
    fn save_target(&self, id: &str, cx: &gpui_kit::App) -> Option<SavedSqlTarget> {
        let store = self.tab_store.read(cx);
        let tab = store.tab(id)?;
        Some(SavedSqlTarget {
            connection_id: tab.connection_id.clone(),
            database: tab.database.clone(),
            schema: tab.schema.clone(),
            catalog: tab.catalog.clone(),
        })
    }

    pub(super) fn tab_sql(&self, id: &str, cx: &gpui_kit::App) -> String {
        match self.contents.get(id) {
            Some(TabContent::Query(surface)) => surface.read(cx).sql(cx),
            _ => self.tab_store.read(cx).tab(id).map(|tab| tab.sql.clone()).unwrap_or_default(),
        }
    }

    /// Overwrites `existing` with the tab's SQL and target (the folder and name stay).
    fn save_to_existing(
        &mut self,
        id: &str,
        existing: SavedSqlFile,
        cx: &mut Context<Self>,
    ) -> Task<Result<SavedSqlFile, SavedSqlError>> {
        let Some(target) = self.save_target(id, cx) else {
            return Task::ready(Err(SavedSqlError::NotFound));
        };
        // `formattedSqlForSave` (`format_on_save.rs`).
        let formatted = self.formatted_sql_for_save(id, cx);
        cx.spawn(async move |this, cx| {
            let sql = formatted.await;
            let save = this
                .update(cx, |this, cx| {
                    this.saved_sql.update(cx, |store, cx| {
                        store.save_file(
                            SaveFileRequest {
                                id: Some(existing.id),
                                connection_id: target.connection_id,
                                folder_id: existing.folder_id,
                                name: existing.name,
                                database: target.database,
                                catalog: target.catalog,
                                schema: target.schema,
                                sql,
                            },
                            cx,
                        )
                    })
                })
                .map_err(|_| SavedSqlError::NotFound)?;
            save.await
        })
    }

    /// `queryStore.linkSavedSql` then `markTabClean`.
    fn after_library_save(&mut self, id: &str, saved: &SavedSqlFile, cx: &mut Context<Self>) {
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(id) {
                tab.saved_sql_id = Some(saved.id.clone());
                // `linkSavedSql` drops the file link (`externalSqlPath` and its version).
                tab.external = None;
                tab.title = saved.name.clone();
                tab.custom_title = true;
                cx.notify();
            }
        });
        if let Some(TabContent::Query(surface)) = self.contents.get(id).cloned() {
            let name = saved.name.clone();
            surface.update(cx, |surface, cx| {
                surface.set_custom_title(Some(name), cx);
                surface.set_external_file(false, cx);
                surface.mark_clean(cx);
            });
        }
        self.repaint_tabs(cx);
    }

    /// The dialog's Save (`confirmSaveSqlToLibrary`): resolves true when the file was saved.
    pub(super) fn save_tab_to_library(
        &mut self,
        id: &str,
        name: &str,
        folder: Option<String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let blank = self.tab_sql(id, cx).trim().is_empty();
        let name = name.trim().to_string();
        let (Some(target), Some(saved_id)) =
            (self.save_target(id, cx), self.tab_store.read(cx).tab(id).map(|tab| tab.saved_sql_id.clone()))
        else {
            return Task::ready(false);
        };
        if blank || name.is_empty() {
            return Task::ready(false);
        }
        // `formattedSqlForSave` (`format_on_save.rs`).
        let formatted = self.formatted_sql_for_save(id, cx);
        let tab_id = id.to_string();
        cx.spawn(async move |this, cx| {
            let sql = formatted.await;
            let Ok(save) = this.update(cx, |this, cx| {
                this.saved_sql.update(cx, |store, cx| {
                    store.save_file(
                        SaveFileRequest {
                            id: saved_id,
                            connection_id: target.connection_id,
                            folder_id: folder,
                            name: default_saved_sql_name(&name),
                            database: target.database,
                            catalog: target.catalog,
                            schema: target.schema,
                            sql,
                        },
                        cx,
                    )
                })
            }) else {
                return false;
            };
            match save.await {
                Ok(saved) => this
                    .update(cx, |this, cx| {
                        this.after_library_save(&tab_id, &saved, cx);
                        this.notify_sql_library_saved(cx);
                        true
                    })
                    .unwrap_or(false),
                Err(error) => {
                    let _ = this.update(cx, |this, cx| this.save_failed_toast(&error, cx));
                    false
                }
            }
        })
    }

    /// `savedSqlStore.createFolder(tab.connectionId, value)` for the dialog's custom option.
    pub(super) fn create_library_folder(
        &mut self,
        connection_id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<SavedSqlFolder, SavedSqlError>> {
        self.saved_sql.update(cx, |store, cx| store.create_folder(connection_id, None, name, cx))
    }

    /// The dialog ended: after a save the pending close goes on (`closePendingSavedTab`); a cancel
    /// cancels the close (`cancelPendingSaveAndClose`).
    pub(super) fn save_dialog_closed(&mut self, saved: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.save_dialog = None;
        self.save_dialog_release = None;
        let pending = self.save_flow.pending.take();
        if saved {
            if let Some(pending) = pending {
                if let Some(previous) = pending.prev_active.filter(|id| self.contents.contains_key(id)) {
                    self.focus_tab(&previous, cx);
                }
                self.finish_saved_close(&pending.tab_id, window, cx);
            }
        } else if pending.is_some() {
            self.cancel_close(cx);
        }
        cx.notify();
    }

    /// An outside press or Escape closed the dialog.
    pub(super) fn save_dialog_dismissed(&mut self, cx: &mut Context<Self>) {
        self.save_dialog = None;
        self.save_dialog_release = None;
        if self.save_flow.pending.take().is_some() {
            self.cancel_close(cx);
        }
    }

    // ------------------------------------------------------------------ the unsaved-changes dialog

    /// The dialog's Save (`handleSaveTab`): the tab saves, then closes.
    pub(super) fn save_pending_tab(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        // `handleSaveTab` on a structure tab (`APP:1856-1864`): the editor applies; saved closes it,
        // anything else asks again.
        if self.tab_store.read(cx).tab(&id).is_some_and(|tab| tab.mode == TabMode::Structure) {
            let apply = self.save_structure_tab(&id, window, cx);
            cx.spawn_in(window, async move |this, cx| {
                let saved = apply.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if saved {
                        this.finish_saved_close(&id, window, cx);
                    } else {
                        this.resume_close_confirm(window, cx);
                    }
                });
            })
            .detach();
            return;
        }
        if !self.can_save_sql(&id, cx) {
            // Nothing to save here (blank SQL): ask again.
            self.resume_close_confirm(window, cx);
            return;
        }
        // `handleSaveTab` on a source tab (`APP:1870-1874`): saved closes it (or lets the quit go on);
        // a failed or refused save leaves the tab open and dirty, and the close (or the quit) is off.
        if self.has_object_source(&id, cx) {
            let save = self.save_object_source_tab(&id, window, cx);
            cx.spawn_in(window, async move |this, cx| {
                let saved = save.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if saved {
                        this.finish_saved_close(&id, window, cx);
                    } else {
                        this.cancel_close(cx);
                    }
                });
            })
            .detach();
            return;
        }
        // `saveExternalSqlPath(tab, { closeAfterSave })`: the file is checked and written, then the tab closes.
        if self.tab_store.read(cx).tab(&id).is_some_and(|tab| tab.external_path().is_some()) {
            self.save_external_tab(&id, true, window, cx).detach();
            return;
        }
        let saved_id = self.tab_store.read(cx).tab(&id).and_then(|tab| tab.saved_sql_id.clone());
        let existing = saved_id.and_then(|file| self.saved_sql.read(cx).file(&file).cloned());
        match existing {
            Some(existing) => {
                let save = self.save_to_existing(&id, existing, cx);
                cx.spawn_in(window, async move |this, cx| match save.await {
                    Ok(saved) => {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.after_library_save(&id, &saved, cx);
                            this.notify_sql_library_saved(cx);
                            this.finish_saved_close(&id, window, cx);
                        });
                    }
                    Err(error) => {
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.save_failed_toast(&error, cx);
                            this.resume_close_confirm(window, cx);
                        });
                    }
                })
                .detach();
            }
            None => {
                // No file yet: the dialog asks, then the tab closes (`pendingSaveAndCloseTabId`).
                let prev_active = self.tab_store.read(cx).active_tab_id().map(str::to_string);
                self.focus_tab(&id, cx);
                self.save_flow.pending = Some(PendingSave { tab_id: id.clone(), prev_active });
                self.open_save_dialog(&id, window, cx);
            }
        }
    }

    /// `completePendingTabSave` / `closePendingSavedTab`: the saved tab closes and the batch goes on.
    pub(super) fn finish_saved_close(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        // `completePendingTabSave` while a quit waits: the tab stays open and the quit goes on.
        if self.close_flow.confirming_app {
            if self.close_flow.pending.as_deref() == Some(id) {
                self.close_flow.pending = None;
            }
            self.continue_app_close(window, cx);
            return;
        }
        if let Some(batch) = &mut self.close_flow.batch {
            batch.retain(|pending| pending != id);
        }
        if self.close_flow.pending.as_deref() == Some(id) {
            self.close_flow.pending = None;
        }
        self.force_close_tab(id, cx);
        self.continue_batch_close(window, cx);
    }

    /// `resumeCloseConfirm`: asks about the first tab that still has unsaved changes.
    pub(super) fn resume_close_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self.close_confirm_dirty_ids(cx);
        if let Some(first) = dirty.first().cloned() {
            self.show_close_confirm(first, window, cx);
        } else {
            self.cancel_close(cx);
        }
    }

    /// The dialog's Save All (`handleSaveAllPendingTabClose`, `saveTabForCloseAll`): every dirty tab
    /// is saved one after another (a new file goes to the library root under its default name); the
    /// first failure stops and asks again; when all are saved the tabs close.
    pub(super) fn save_all_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.close_confirm_dirty_ids(cx);
        if ids.is_empty() {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            for id in ids {
                let step = this.update_in(cx, |this, window, cx| this.save_one_for_close_all(&id, window, cx));
                let Ok(step) = step else { return };
                if !step.await {
                    break;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.close_confirm_dirty_ids(cx).is_empty() {
                    this.resume_close_confirm(window, cx);
                    return;
                }
                // `completePendingCloseAfterSaveAll` returns "app" while a quit waits: nothing closes.
                if this.close_flow.confirming_app {
                    this.close_flow.pending = None;
                    this.close_flow.dialog = None;
                    this.continue_app_close(window, cx);
                    return;
                }
                // `completePendingCloseAfterSaveAll`: the batch (or the pending tab) closes.
                let pending = this.close_flow.pending.take();
                let batch = this.close_flow.batch.take();
                let ids = batch.unwrap_or_else(|| pending.into_iter().collect());
                for id in ids {
                    this.force_close_tab(&id, cx);
                }
                this.close_flow.dialog = None;
            });
        })
        .detach();
    }

    /// `saveTabForCloseAll`: true when the tab is saved (or has nothing to save).
    fn save_one_for_close_all(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        if self.tab_store.read(cx).tab(id).is_none() {
            return Task::ready(true);
        }
        // `saveTabForCloseAll` on a structure tab (`APP:1802-1805`): saved only when the apply succeeded.
        if self.tab_store.read(cx).tab(id).is_some_and(|tab| tab.mode == TabMode::Structure) {
            return self.save_structure_tab(id, window, cx);
        }
        self.focus_tab(id, cx);
        if !self.can_save_sql(id, cx) {
            return Task::ready(true);
        }
        // `if (tab.objectSource) return saveActiveObjectSource(tab)` (`APP:1809`).
        if self.has_object_source(id, cx) {
            return self.save_object_source_tab(id, window, cx);
        }
        if self.tab_store.read(cx).tab(id).is_some_and(|tab| tab.external_path().is_some()) {
            // `saveTabForCloseAll` on an external file: checked and written; saved when the tab is clean after.
            let save = self.save_external_tab(id, false, window, cx);
            let tab_id = id.to_string();
            return cx.spawn(async move |this, cx| {
                save.await;
                this.update(cx, |this, cx| !this.tab_store.read(cx).is_dirty(&tab_id)).unwrap_or(false)
            });
        }
        let Some(target) = self.save_target(id, cx) else { return Task::ready(true) };
        let (title, saved_id) = {
            let store = self.tab_store.read(cx);
            match store.tab(id) {
                Some(tab) => (tab.title.clone(), tab.saved_sql_id.clone()),
                None => return Task::ready(true),
            }
        };
        let existing = saved_id.and_then(|file| self.saved_sql.read(cx).file(&file).cloned());
        // `formattedSqlForSave` (`format_on_save.rs`).
        let formatted = self.formatted_sql_for_save(id, cx);
        let tab_id = id.to_string();
        cx.spawn(async move |this, cx| {
            let sql = formatted.await;
            let request = SaveFileRequest {
                id: existing.as_ref().map(|file| file.id.clone()),
                connection_id: target.connection_id,
                folder_id: existing.as_ref().and_then(|file| file.folder_id.clone()),
                name: existing.as_ref().map_or_else(|| default_saved_sql_name(&title), |file| file.name.clone()),
                database: target.database,
                catalog: target.catalog,
                schema: target.schema,
                sql,
            };
            let Ok(save) =
                this.update(cx, |this, cx| this.saved_sql.update(cx, |store, cx| store.save_file(request, cx)))
            else {
                return false;
            };
            match save.await {
                Ok(saved) => this.update(cx, |this, cx| this.after_library_save(&tab_id, &saved, cx)).is_ok(),
                Err(error) => {
                    let _ = this.update(cx, |this, cx| this.save_failed_toast(&error, cx));
                    false
                }
            }
        })
    }

    // ------------------------------------------------------------------ open

    /// `openSavedSql` and what its callers do next (`openFile`, `openSavedSqlFile`,
    /// `openSavedSqlFromWelcome`): the file's content loads, the tab opens or comes to the front,
    /// the connection becomes active and the usage is recorded.
    pub fn open_saved_sql(&mut self, id: &str, current_target: bool, window: &mut Window, cx: &mut Context<Self>) {
        let load = self.saved_sql.update(cx, |store, cx| store.ensure_content(id, cx));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(file) = load.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let opened = this.open_saved_file(&file, current_target, window, cx);
                if let Some(connection_id) = opened.filter(|id| !id.is_empty()).or(Some(file.connection_id.clone())) {
                    if !connection_id.is_empty() {
                        this.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
                    }
                }
                let usage = this.saved_sql.update(cx, |store, cx| store.record_usage(&file.id, cx));
                cx.spawn(async move |_, _| {
                    let _ = usage.await;
                })
                .detach();
            });
        })
        .detach();
    }

    /// The welcome row (`openSavedSqlFromWelcome`, `App.vue:2442-2451`): opens the file with the
    /// toast `welcome.fileOpened`.
    pub fn open_saved_sql_from_welcome(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.saved_sql.read(cx).file(id).map(|file| file.name.clone()) else { return };
        self.open_saved_sql(id, false, window, cx);
        Toast::show(t_args(cx, "welcome.fileOpened", &[("name", &name)]), Duration::from_millis(SAVED_TOAST_MS), cx);
    }

    /// `currentSavedSqlExecutionTarget`: the target of the tab in front, when its connection exists.
    pub fn current_execution_target(&self, cx: &gpui_kit::App) -> Option<SavedSqlTarget> {
        let id = self.active_tab_id(cx)?;
        let store = self.tab_store.read(cx);
        let tab = store.tab(&id)?;
        let target = target_from_tab(&tab.connection_id, &tab.database, tab.schema.as_deref(), tab.catalog.as_deref())?;
        self.saved_config(&target.connection_id).map(|_| target)
    }

    /// `queryStore.openSavedSql(file, options)`: the tab's connection id.
    fn open_saved_file(
        &mut self,
        file: &SavedSqlFile,
        current_target: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let mode = if current_target
            || cx.try_global::<EditorSettingsView>().is_some_and(|view| view.saved_sql_open_target_mode() == "current")
        {
            OpenTargetMode::Current
        } else {
            OpenTargetMode::Saved
        };
        let current = if mode == OpenTargetMode::Current { self.current_execution_target(cx) } else { None };
        let target = resolve_execution_target(file, mode, current.as_ref());
        let query_target = QueryTarget {
            connection_id: target.connection_id.clone(),
            database: target.database.clone(),
            schema: target.schema.clone(),
            catalog: target.catalog.clone(),
        };

        let existing = self
            .tab_store
            .read(cx)
            .tabs()
            .iter()
            .find(|tab| tab.saved_sql_id.as_deref() == Some(file.id.as_str()))
            .map(|tab| tab.id.clone());
        if let Some(existing) = existing {
            self.persist_saved_sql_position(&existing, cx);
            if let Some(TabContent::Query(surface)) = self.contents.get(&existing).cloned() {
                let (empty, original_missing) = {
                    let store = self.tab_store.read(cx);
                    let tab = store.tab(&existing);
                    (tab.is_some_and(|tab| tab.sql.is_empty()), tab.is_some_and(|tab| tab.original_sql.is_none()))
                };
                if empty && !file.sql.is_empty() && original_missing {
                    surface.update(cx, |surface, cx| {
                        surface.set_sql(&file.sql, window, cx);
                        surface.mark_clean(cx);
                    });
                }
                // `applySavedSqlExecutionTarget` (persistSavedSqlTarget: false).
                if surface.read(cx).target() != &query_target {
                    self.save_flow.skip_target_persist.push(existing.clone());
                    surface.update(cx, |surface, cx| surface.set_target(query_target, cx));
                }
            }
            self.focus_tab(&existing, cx);
            return Some(target.connection_id);
        }

        let executor = self.executor_for(cx);
        let sql = file.sql.clone();
        let surface = cx.new(|cx| QuerySurface::new(query_target, executor, &sql, window, cx));
        let restored = positions::restore_position(&self.saved_positions, &file.id, &file.sql);
        if let Some(selection) = restored.selection {
            let range = selection.anchor.min(selection.head)..selection.anchor.max(selection.head);
            surface.update(cx, |surface, cx| surface.editor().update(cx, |editor, cx| editor.select(range, cx)));
        }
        self.adopt_query_surface(surface.clone(), Some(file.name.clone()), window, cx);
        let tab_id = surface.read(cx).tab_id().to_string();
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(&tab_id) {
                tab.saved_sql_id = Some(file.id.clone());
                tab.original_sql = Some(file.sql.clone());
                cx.notify();
            }
        });
        self.finish_opening(surface, target.connection_id.clone(), false, false, window, cx);
        self.repaint_tabs(cx);
        Some(target.connection_id)
    }

    // ------------------------------------------------------------------ editor positions

    /// `persistSavedSqlEditorPosition` (`QS:3304`): the cursor of a saved tab is remembered when the
    /// tab closes or the file is opened again. Scroll offsets are not read from the editor yet.
    pub(super) fn persist_saved_sql_position(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(saved_id) = self.tab_store.read(cx).tab(tab_id).and_then(|tab| tab.saved_sql_id.clone()) else {
            return;
        };
        let Some(TabContent::Query(surface)) = self.contents.get(tab_id).cloned() else { return };
        let (sql, selection) = {
            let surface = surface.read(cx);
            let editor = surface.editor().read(cx);
            let range = editor.selection(cx);
            let head = editor.cursor(cx);
            let anchor = if head == range.end { range.start } else { range.end };
            (surface.sql(cx), Selection { anchor, head })
        };
        positions::remember(
            &mut self.saved_positions,
            positions::create_position(&saved_id, &sql, selection, None, now_ms()),
        );
        self.save_positions(cx);
    }

    fn save_positions(&self, cx: &mut Context<Self>) {
        let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else { return };
        let value = positions::to_value(&self.saved_positions);
        if let Ok(runtime) = services::runtime() {
            runtime.spawn(async move {
                if let Err(error) = storage.save_saved_sql_editor_positions(&value).await {
                    eprintln!("DBX_GPUI saved-sql-positions-error {error}");
                }
            });
        }
    }

    /// `initSavedSqlEditorPositions`: the stored list loads once.
    pub(super) fn load_saved_positions(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else { return };
        let Ok(runtime) = services::runtime() else { return };
        let load = runtime.spawn(async move { storage.load_saved_sql_editor_positions().await });
        cx.spawn(async move |this, cx| {
            let loaded = load.await.ok().and_then(Result::ok).flatten();
            let _ = this.update(cx, |this, _| {
                if let Some(value) = loaded {
                    // A position remembered before the list arrived stays first.
                    let mut stored = positions::from_value(&value);
                    for position in this.saved_positions.drain(..).rev() {
                        positions::remember(&mut stored, position);
                    }
                    this.saved_positions = stored;
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ the library's views

    /// The library changed, a connection changed or a tab changed: the welcome list, the sidebar's
    /// Queries rows and the panel's context follow.
    pub(super) fn refresh_library_views(&mut self, cx: &mut Context<Self>) {
        let files = self.saved_sql.read(cx).all_files();
        // The welcome list: `rankSavedSqlHistory(files, { limit: 6 })` (`App.vue:1113-1136`).
        let now = now_ms();
        let items: Vec<SavedSqlHistoryItem> =
            rank_saved_sql_history(&files, &HistoryScope::default(), now, WELCOME_LIMIT)
                .into_iter()
                .map(|file| SavedSqlHistoryItem {
                    id: file.id.clone(),
                    name: file.name.clone(),
                    connection_name: match self.saved_config(&file.connection_id) {
                        Some(config) => redacted_name(&config),
                        None => t(cx, "welcome.unknownConnection").to_string(),
                    },
                    database: file.database.clone(),
                    // `folderPath` joined with "/" (`App.vue:1113-1124`).
                    folder_name: file
                        .folder_id
                        .as_deref()
                        .and_then(|folder| self.saved_sql.read(cx).folder_path(folder, "/")),
                    open_count: file.open_count.max(0),
                })
                .collect();
        self.welcome.update(cx, |screen, cx| {
            if screen.set_saved_sql(items) {
                cx.notify();
            }
        });
        let tree_generation = self.saved_sql.read(cx).tree_generation();
        if tree_generation != self.sidebar_library_generation {
            self.sidebar_library_generation = tree_generation;
            self.sidebar_tree.update(cx, |tree, cx| tree.set_saved_sql_files(files, cx));
        }
        self.refresh_library_panel_context(cx);
    }

    /// What the panel reads from the rest of the app.
    pub(super) fn refresh_library_panel_context(&mut self, cx: &mut Context<Self>) {
        let (dirty_files, active_saved_sql_id) = {
            let store = self.tab_store.read(cx);
            let dirty = store
                .tabs()
                .iter()
                .filter(|tab| tab.saved_sql_id.is_some() && store.is_dirty(&tab.id))
                .filter_map(|tab| tab.saved_sql_id.clone())
                .collect();
            let active = store.active_tab_id().and_then(|id| store.tab(id)).and_then(|tab| tab.saved_sql_id.clone());
            (dirty, active)
        };
        let ctx = PanelContext {
            connections: self.saved_configs.iter().map(|config| (config.id.clone(), config.name.clone())).collect(),
            active_connection: self.active_connection_id(cx),
            dirty_files,
            active_saved_sql_id,
            has_current_target: self.current_execution_target(cx).is_some(),
        };
        self.sql_library_panel.update(cx, |panel, cx| panel.set_context(ctx, cx));
    }

    /// The store's events: renames reach the tabs, deletes close them, a save opens nothing new.
    pub(super) fn on_saved_sql_event(
        &mut self,
        event: &SavedSqlStoreEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SavedSqlStoreEvent::Changed => self.refresh_library_views(cx),
            SavedSqlStoreEvent::Saved { .. } => {}
            // `renameFile`: the tabs linked to the file take the name (`SSS:467-474`).
            SavedSqlStoreEvent::Renamed { id, name } => {
                let linked: Vec<TabId> = self
                    .tab_store
                    .read(cx)
                    .tabs()
                    .iter()
                    .filter(|tab| tab.saved_sql_id.as_deref() == Some(id.as_str()))
                    .map(|tab| tab.id.clone())
                    .collect();
                for tab_id in linked {
                    self.tab_store.update(cx, |store, cx| {
                        if let Some(tab) = store.tab_mut(&tab_id) {
                            tab.title = name.clone();
                            tab.custom_title = true;
                            cx.notify();
                        }
                    });
                    if let Some(TabContent::Query(surface)) = self.contents.get(&tab_id).cloned() {
                        let name = name.clone();
                        surface.update(cx, |surface, cx| surface.set_custom_title(Some(name), cx));
                    }
                }
                self.repaint_tabs(cx);
            }
            // `deleteFile`: the tabs close without asking and the remembered cursor is forgotten.
            SavedSqlStoreEvent::Deleted { ids } => {
                let linked: Vec<TabId> = self
                    .tab_store
                    .read(cx)
                    .tabs()
                    .iter()
                    .filter(|tab| tab.saved_sql_id.as_ref().is_some_and(|saved| ids.contains(saved)))
                    .map(|tab| tab.id.clone())
                    .collect();
                for tab_id in linked {
                    self.force_close_tab(&tab_id, cx);
                }
                for id in ids {
                    positions::forget(&mut self.saved_positions, id);
                }
                self.save_positions(cx);
                let _ = window;
            }
        }
    }

    /// A restored tab linked to a file takes the file's name and SQL (`hydrateSavedSqlTabs`,
    /// `QS:4397-4413`); tab restore (Task 6) calls this once the library is loaded.
    pub fn hydrate_saved_sql_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let linked: Vec<(TabId, String)> = self
            .tab_store
            .read(cx)
            .tabs()
            .iter()
            .filter(|tab| needs_hydration(tab))
            .filter_map(|tab| tab.saved_sql_id.clone().map(|saved| (tab.id.clone(), saved)))
            .collect();
        for (tab_id, saved_id) in linked {
            let load = self.saved_sql.update(cx, |store, cx| store.ensure_content(&saved_id, cx));
            cx.spawn_in(window, async move |this, cx| {
                let Ok(file) = load.await else { return };
                let _ = this.update_in(cx, |this, window, cx| {
                    this.tab_store.update(cx, |store, cx| {
                        if let Some(tab) = store.tab_mut(&tab_id) {
                            hydrate_tab(tab, &file);
                            cx.notify();
                        }
                    });
                    if let Some(TabContent::Query(surface)) = this.contents.get(&tab_id).cloned() {
                        surface.update(cx, |surface, cx| surface.set_sql(&file.sql, window, cx));
                        let restored = positions::restore_position(&this.saved_positions, &file.id, &file.sql);
                        if let Some(selection) = restored.selection {
                            let range = selection.anchor.min(selection.head)..selection.anchor.max(selection.head);
                            surface.update(cx, |surface, cx| {
                                surface.editor().update(cx, |editor, cx| editor.select(range, cx))
                            });
                        }
                        surface.update(cx, |surface, cx| surface.mark_clean(cx));
                    }
                });
            })
            .detach();
        }
    }

    /// A target change of a linked tab follows into the file (`updateFileExecutionTarget`), unless it
    /// came from opening the file (`persistSavedSqlTarget: false`).
    pub(super) fn persist_saved_target(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.save_flow.skip_target_persist.iter().position(|id| id == tab_id) {
            self.save_flow.skip_target_persist.remove(index);
            return;
        }
        let (saved_id, target) = {
            let store = self.tab_store.read(cx);
            let Some(tab) = store.tab(tab_id) else { return };
            let Some(saved_id) = tab.saved_sql_id.clone() else { return };
            let Some(target) =
                target_from_tab(&tab.connection_id, &tab.database, tab.schema.as_deref(), tab.catalog.as_deref())
            else {
                return;
            };
            (saved_id, target)
        };
        let update = self.saved_sql.update(cx, |store, cx| store.update_file_execution_target(&saved_id, &target, cx));
        cx.spawn(async move |_, cx| {
            if let Err(error) = update.await {
                let _ = cx.update(|cx| {
                    Toast::show(
                        t_args(cx, "savedSql.saveFailed", &[("message", &error.to_string())]),
                        Duration::from_millis(FAILURE_TOAST_MS),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    /// `requestPasteTreeClipboard` (`RH:1290-1301`): the copied files land in the target database.
    pub(super) fn paste_saved_sql_files(&mut self, ids: Vec<String>, target: SavedSqlTarget, cx: &mut Context<Self>) {
        let copy = self.saved_sql.update(cx, |store, cx| store.copy_files_to_database(&ids, &target, cx));
        cx.spawn(async move |_, cx| {
            let result = copy.await;
            let _ = cx.update(|cx| match result {
                Ok(files) if !files.is_empty() => Toast::show(
                    t_args(cx, "savedSql.pasted", &[("count", &files.len().to_string())]),
                    Duration::from_millis(SAVED_TOAST_MS),
                    cx,
                ),
                Ok(_) => Toast::show(t(cx, "savedSql.nothingToPaste"), Duration::from_millis(3_000), cx),
                Err(error) => {
                    let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                    let message = error.message(&translate);
                    Toast::show(
                        t_args(cx, "savedSql.pasteFailed", &[("message", &message)]),
                        Duration::from_millis(FAILURE_TOAST_MS),
                        cx,
                    )
                }
            });
        })
        .detach();
    }

    /// `finishRenameSavedSql` (`TreeItem.vue:1101-1114`).
    pub(super) fn rename_saved_sql(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        let rename = self.saved_sql.update(cx, |store, cx| store.rename_file(&id, &name, cx));
        cx.spawn(async move |_, cx| {
            if let Err(error) = rename.await {
                let _ = cx.update(|cx| {
                    let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                    let message = error.message(&translate);
                    Toast::show(
                        t_args(cx, "savedSql.renameFailed", &[("message", &message)]),
                        Duration::from_millis(FAILURE_TOAST_MS),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    /// The sidebar's delete confirm (`confirmDeleteSavedSqlFile`, `RH:4708-4713`).
    pub(super) fn confirm_delete_saved_sql(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.saved_sql.clone();
        crate::panels::sql_library::dialogs::open_delete_confirm(
            t(cx, "savedSql.deleteFile"),
            t_args(cx, "savedSql.deleteFileConfirm", &[("name", &name)]),
            crate::panels::sql_library::dialogs::DELETE_DIALOG_WIDTH,
            move |_, cx| {
                let task = store.update(cx, |store, cx| store.delete_files(std::slice::from_ref(&id), cx));
                cx.spawn(async move |_| {
                    let _ = task.await;
                })
                .detach();
            },
            window,
            cx,
        );
    }

    /// The panel's events (close, open a file).
    pub(super) fn on_library_panel_action(
        &mut self,
        event: &crate::panels::sql_library::SqlLibraryEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::panels::sql_library::SqlLibraryEvent;
        match event {
            SqlLibraryEvent::Close => self.right_panels.update(cx, |host, cx| host.close(RightPanel::SqlLibrary, cx)),
            SqlLibraryEvent::OpenFile { id, current_target } => self.open_saved_sql(id, *current_target, window, cx),
            SqlLibraryEvent::ImportDirectory { folder_id } => self.import_library_directory(folder_id.clone(), cx),
        }
    }

    /// `importDirectoryIntoLibrary` (`SLP:198-252`): each file's target is the remembered one
    /// (`resolveExternalSqlFileTarget`, with `connectionStore.getConfig` as the existence check) and the read limit
    /// is `externalSqlEditorMaxMb`.
    pub fn import_library_directory(&mut self, folder_id: Option<String>, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        let resolve: std::rc::Rc<dyn Fn(&str, &gpui_kit::App) -> crate::panels::sql_files::model::ExternalFileTarget> =
            std::rc::Rc::new(move |path, cx| match workspace.upgrade() {
                Some(workspace) => workspace.read(cx).resolve_external_target(path, cx),
                None => crate::panels::sql_files::model::ExternalFileTarget::unassociated(),
            });
        let max_bytes = super::external_file_change::external_max_bytes(cx);
        crate::saved_sql::library_io::import_directory(self.saved_sql.clone(), folder_id, resolve, max_bytes, cx);
    }
}

/// The open save dialog (tests).
pub type OpenSaveDialog = SaveSqlDialog;
