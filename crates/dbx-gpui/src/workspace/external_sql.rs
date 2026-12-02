//! External SQL files behind query tabs (P2.7 Task 10): opening one from the SQL Files panel or the
//! toolbar's Open SQL, saving it back (checked against the file's version), Save As, and the
//! bookkeeping of `queryStore` (`openExternalSqlFile`, `linkExternalSqlPath`,
//! `refreshExternalSqlFileTitles`, `relocateExternalSqlFilePath`, `markExternalSqlFileMissingForPath`,
//! `markExternalSqlFileSaved`).
//!
//! Mirrors `SqlFilePanel.vue:255-271` (open), `stores/queryStore.ts:2617-2662`, `:3241-3302`,
//! `:4320-4334`, `App.vue:1709-1747` (`writeExternalSqlTab`, `saveExternalSqlPath`),
//! `:2048-2087` (`saveExternalSqlTabAs`, `applyExternalSqlFileTarget`) and `:2089-2128` (`openSqlFile`).
//!
//! Disk work (read, write, inspect) runs on `services::runtime()` through `dbx_app::sql_files`. The
//! file's text reaches and leaves the editor unchanged by this code: the backend decodes a BOM or
//! GBK file on read (`decode_sql_file_bytes`) and writes UTF-8 exactly as `write_external_sql_file`
//! does (`external_sql.rs`), so encoding and line endings behave as in Tauri. `formatSqlOnSqlFileSave`
//! formats before each write (`format_on_save.rs`, Ruling R8).

use std::path::PathBuf;
use std::time::Duration;

use dbx_app::sql_files::{ExternalSqlFileReadResult, ExternalSqlFileWriteResult};
use gpui_kit::{AppContext as _, BorrowAppContext as _, Context, Task, Window};
use serde_json::Value;

use super::editor_group::TabContent;
use super::external_file_change::external_max_bytes;
use super::tab_host::now_ms;
use super::title_bar::Toast;
use super::Workspace;
use crate::i18n::{t, t_args};
use crate::panels::host::RightPanel;
use crate::panels::sql_files::model::{
    external_sql_file_display_titles, forget_target, format_sql_file_size, move_target, normalize_external_sql_path,
    remember_target, resolve_target, sql_file_title_from_path, targets_from_value, targets_to_value,
    ExternalFileTarget, StoredTarget,
};
use crate::panels::sql_files::SqlFilesEvent;
use crate::query::executor::QueryTarget;
use crate::query::QuerySurface;
use crate::saved_sql::rules::default_saved_sql_name;
use crate::settings::keys::EXTERNAL_SQL_FILE_TARGETS;
use crate::settings::SettingsStore;
use crate::tabs::model::{ExternalLink, FileVersion, TabId, TabMode};

/// `toast(.., 5000)`, `toast(.., 2000)`.
const FAILURE_TOAST_MS: u64 = 5_000;
const SAVED_TOAST_MS: u64 = 2_000;

/// What `writeExternalSqlTab` returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WriteOutcome {
    Saved,
    /// The file changed meanwhile (a conflict or it vanished): the caller checks again.
    Retry,
    Failed,
}

fn version_of(version: dbx_app::sql_files::ExternalSqlFileVersion) -> FileVersion {
    FileVersion { size_bytes: version.size_bytes, modified_ns: version.modified_ns, content_hash: version.content_hash }
}

/// `toast(.., ms)`.
fn toast(message: gpui_kit::SharedString, ms: u64, cx: &mut gpui_kit::App) {
    Toast::show(message, Duration::from_millis(ms), cx);
}

impl Workspace {
    // ------------------------------------------------------------------ remembered connections

    /// `loadExternalSqlFileTargets`.
    pub fn external_targets(&self, cx: &gpui_kit::App) -> Vec<StoredTarget> {
        cx.try_global::<SettingsStore>()
            .map(|store| targets_from_value(&store.get(EXTERNAL_SQL_FILE_TARGETS)))
            .unwrap_or_default()
    }

    fn save_external_targets(&self, list: &[StoredTarget], cx: &mut Context<Self>) {
        if cx.has_global::<SettingsStore>() {
            let value: Value = targets_to_value(list);
            cx.update_global::<SettingsStore, _>(|store, _| store.set(EXTERNAL_SQL_FILE_TARGETS, value));
        }
    }

    /// `resolveExternalSqlFileTarget(path, connectionExists, unassociated)`.
    pub fn resolve_external_target(&self, path: &str, cx: &gpui_kit::App) -> ExternalFileTarget {
        let list = self.external_targets(cx);
        let exists = |id: &str| self.saved_config(id).is_some();
        resolve_target(&list, path, &exists, ExternalFileTarget::unassociated())
    }

    /// `rememberExternalSqlFileTarget(path, { connectionId, database, catalog, schema })` of a tab.
    fn remember_external_target(&mut self, tab_id: &str, path: &str, cx: &mut Context<Self>) {
        let target = {
            let store = self.tab_store.read(cx);
            let Some(tab) = store.tab(tab_id) else { return };
            ExternalFileTarget {
                connection_id: tab.connection_id.clone(),
                database: tab.database.clone(),
                catalog: tab.catalog.clone(),
                schema: tab.schema.clone(),
            }
        };
        let mut list = self.external_targets(cx);
        remember_target(&mut list, path, &target, now_ms() as f64);
        self.save_external_targets(&list, cx);
    }

    // ------------------------------------------------------------------ titles and links

    /// `refreshExternalSqlFileTitles` (QS:2617): the basename of each external tab, or the shortest
    /// trailing path that tells equal names apart; the title is custom.
    pub(super) fn refresh_external_titles(&mut self, cx: &mut Context<Self>) {
        let (ids, paths): (Vec<TabId>, Vec<String>) = {
            let store = self.tab_store.read(cx);
            store
                .tabs()
                .iter()
                .filter(|tab| tab.mode == TabMode::Query)
                .filter_map(|tab| tab.external_path().map(|path| (tab.id.clone(), path.to_string())))
                .unzip()
        };
        let titles = external_sql_file_display_titles(&paths);
        self.tab_store.update(cx, |store, cx| {
            for (id, title) in ids.iter().zip(&titles) {
                if let Some(tab) = store.tab_mut(id) {
                    tab.title = title.clone();
                    tab.custom_title = true;
                }
            }
            cx.notify();
        });
        for (id, title) in ids.iter().zip(titles) {
            if let Some(TabContent::Query(surface)) = self.contents.get(id).cloned() {
                surface.update(cx, |surface, cx| surface.set_custom_title(Some(title), cx));
            }
        }
        self.repaint_tabs(cx);
    }

    /// `linkExternalSqlPath` (QS:4320): the tab is the file's now (no library link), clean.
    pub fn link_external_sql_path(
        &mut self,
        tab_id: &str,
        path: &str,
        version: Option<FileVersion>,
        cx: &mut Context<Self>,
    ) {
        let Some(sql) = self.tab_store.read(cx).tab(tab_id).map(|_| self.tab_sql(tab_id, cx)) else { return };
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(tab_id) {
                tab.external =
                    Some(ExternalLink { path: path.to_string(), version, ignored_version: None, missing: false });
                tab.saved_sql_id = None;
                tab.title = sql_file_title_from_path(path);
                tab.custom_title = true;
                // `markTabClean`.
                tab.sql = sql.clone();
                tab.original_sql = Some(sql);
                cx.notify();
            }
        });
        if let Some(TabContent::Query(surface)) = self.contents.get(tab_id).cloned() {
            surface.update(cx, |surface, cx| surface.set_external_file(true, cx));
        }
        self.refresh_external_titles(cx);
    }

    /// `relocateExternalSqlFilePath` (QS:3281): tabs on `previous` follow the file to `next`.
    pub fn relocate_external_path(&mut self, previous: &str, next: &str, cx: &mut Context<Self>) {
        let previous = normalize_external_sql_path(previous);
        if previous.is_empty() {
            return;
        }
        self.tab_store.update(cx, |store, cx| {
            let ids: Vec<TabId> = store
                .tabs()
                .iter()
                .filter(|tab| {
                    tab.mode == TabMode::Query
                        && tab.external_path().is_some_and(|path| normalize_external_sql_path(path) == previous)
                })
                .map(|tab| tab.id.clone())
                .collect();
            for id in ids {
                if let Some(link) = store.tab_mut(&id).and_then(|tab| tab.external.as_mut()) {
                    link.path = next.to_string();
                    link.ignored_version = None;
                    link.missing = false;
                }
            }
            cx.notify();
        });
        self.refresh_external_titles(cx);
    }

    /// `markExternalSqlFileMissingForPath` (QS:3294): a file deleted from the panel is known to be gone.
    pub fn mark_external_missing_for_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let normalized = normalize_external_sql_path(path);
        if normalized.is_empty() {
            return;
        }
        self.tab_store.update(cx, |store, cx| {
            let ids: Vec<TabId> = store
                .tabs()
                .iter()
                .filter(|tab| {
                    tab.mode == TabMode::Query
                        && tab.external_path().is_some_and(|path| normalize_external_sql_path(path) == normalized)
                })
                .map(|tab| tab.id.clone())
                .collect();
            for id in ids {
                if let Some(link) = store.tab_mut(&id).and_then(|tab| tab.external.as_mut()) {
                    link.missing = true;
                }
            }
            cx.notify();
        });
    }

    /// The panel's events (`@close`, `openFile`, rename and delete).
    pub(super) fn on_sql_files_event(&mut self, event: &SqlFilesEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SqlFilesEvent::Close => self.right_panels.update(cx, |host, cx| host.close(RightPanel::SqlFile, cx)),
            SqlFilesEvent::OpenFile(path) => self.open_external_sql_file(PathBuf::from(path), window, cx),
            // `executeFile` (SFP:273-280), P3.8.
            SqlFilesEvent::ExecuteFile(path) => self.execute_sql_file(path, window, cx),
            SqlFilesEvent::Renamed { old, new } => {
                // `relocateExternalSqlFilePath` + `moveExternalSqlFileTarget`.
                self.relocate_external_path(old, new, cx);
                let mut list = self.external_targets(cx);
                move_target(&mut list, old, new, now_ms() as f64);
                self.save_external_targets(&list, cx);
            }
            SqlFilesEvent::Deleted(path) => {
                // `markExternalSqlFileMissingForPath` + `forgetExternalSqlFileTarget`.
                self.mark_external_missing_for_path(path, cx);
                let mut list = self.external_targets(cx);
                forget_target(&mut list, path);
                self.save_external_targets(&list, cx);
            }
        }
    }

    // ------------------------------------------------------------------ open

    /// `openFile` of the SQL Files panel (SFP:255-271): the file is read (size-limited), then the tab
    /// opens on the remembered connection, or the existing tab for the path comes to the front.
    pub fn open_external_sql_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let max = external_max_bytes(cx);
        let target_path = path.clone();
        let read = crate::services::runtime()
            .map(|runtime| runtime.spawn(dbx_app::sql_files::read_external_sql_file(path, Some(max))));
        cx.spawn_in(window, async move |this, cx| {
            let result = match read {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|result| result),
                Err(error) => Err(error),
            };
            let path = target_path.to_string_lossy().into_owned();
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(ExternalSqlFileReadResult::Content { content, version }) => {
                    this.open_external_content(&path, content, version_of(version), window, cx)
                }
                // SFP:258-265: a `.sql` file opens in Execute SQL File (P3.8); another one toasts.
                Ok(ExternalSqlFileReadResult::TooLarge { size_bytes, max_size_bytes }) => {
                    this.open_too_large(&path, size_bytes, max_size_bytes, window, cx)
                }
                Err(message) => this.toast_open_failed(message, cx),
            });
        })
        .detach();
    }

    /// A file over `externalSqlEditorMaxMb` (`openInStreamingExecutorOnTooLarge`, `LSF:27-31`, and
    /// `SFP:258-265`): a `.sql` path opens the streaming executor; any other toasts the open failure.
    fn open_too_large(
        &mut self,
        path: &str,
        size_bytes: u64,
        max_size_bytes: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::panels::sql_files::model::is_sql_file_path(path) {
            self.open_in_streaming_executor(path, size_bytes, window, cx);
        } else {
            self.toast_open_failed(Self::too_large_message(size_bytes, max_size_bytes, cx), cx);
        }
    }

    /// `externalSqlFileOpenErrorMessage` for a file over the limit.
    fn too_large_message(size_bytes: u64, max_size_bytes: u64, cx: &gpui_kit::App) -> String {
        t_args(
            cx,
            "sqlFile.tooLargeForEditor",
            &[("size", &format_sql_file_size(size_bytes)), ("limit", &format_sql_file_size(max_size_bytes))],
        )
        .to_string()
    }

    /// `toast(t("toolbar.sqlOpenFailed", { message }), 5000)`.
    fn toast_open_failed(&mut self, message: String, cx: &mut Context<Self>) {
        let text = t_args(cx, "toolbar.sqlOpenFailed", &[("message", &message)]);
        toast(text, FAILURE_TOAST_MS, cx);
    }

    /// `queryStore.openExternalSqlFile` (QS:2626-2662) with the target `resolveExternalSqlFileTarget` gives.
    fn open_external_content(
        &mut self,
        path: &str,
        content: String,
        version: FileVersion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let normalized = normalize_external_sql_path(path);
        let existing = self
            .tab_store
            .read(cx)
            .tabs()
            .iter()
            .find(|tab| {
                tab.mode == TabMode::Query
                    && tab.external_path().is_some_and(|candidate| normalize_external_sql_path(candidate) == normalized)
            })
            .map(|tab| tab.id.clone());
        if let Some(existing) = existing {
            self.focus_tab(&existing, cx);
            return;
        }
        let target = self.resolve_external_target(path, cx);
        let query_target = QueryTarget {
            connection_id: target.connection_id.clone(),
            database: target.database.clone(),
            schema: target.schema.clone(),
            catalog: target.catalog.clone(),
        };
        let executor = self.executor_for(cx);
        let surface = cx.new(|cx| QuerySurface::new(query_target, executor, &content, window, cx));
        // File-backed tabs are identified by their full path, not by their title.
        self.adopt_query_surface(surface.clone(), Some(sql_file_title_from_path(path)), window, cx);
        let tab_id = surface.read(cx).tab_id().to_string();
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(&tab_id) {
                tab.external = Some(ExternalLink {
                    path: path.to_string(),
                    version: Some(version),
                    ignored_version: None,
                    missing: false,
                });
                tab.original_sql = Some(content.clone());
                tab.sql = content;
                cx.notify();
            }
        });
        surface.update(cx, |surface, cx| surface.set_external_file(true, cx));
        self.refresh_external_titles(cx);
        if !target.connection_id.is_empty() {
            self.finish_opening(surface, target.connection_id, false, false, window, cx);
        }
    }

    // ------------------------------------------------------------------ toolbar Open SQL

    /// The toolbar's Open SQL (`openSqlFile`, `App.vue:2089-2128`): the native Open panel, then the
    /// file's text replaces the tab's and the path is linked. GPUI's Open panel has no extension filter
    /// (`parity-gaps.md`).
    pub fn open_sql_file(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab_store.read(cx).tab(tab_id).is_none_or(|tab| tab.mode != TabMode::Query) {
            return;
        }
        let tab_id = tab_id.to_string();
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.load_into_tab(&tab_id, path, window, cx));
        })
        .detach();
    }

    /// The tail of `openSqlFile`: read the snapshot, `updateSql`, `linkExternalSqlPath`,
    /// `applyExternalSqlFileTarget`. An error toasts `toolbar.sqlOpenFailed`.
    pub fn load_into_tab(&mut self, tab_id: &str, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let max = external_max_bytes(cx);
        let read = crate::services::runtime()
            .map(|runtime| runtime.spawn(dbx_app::sql_files::read_external_sql_file(path.clone(), Some(max))));
        let tab_id = tab_id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let result = match read {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|result| result),
                Err(error) => Err(error),
            };
            let path = path.to_string_lossy().into_owned();
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(ExternalSqlFileReadResult::Content { content, version }) => {
                    if this.tab_store.read(cx).tab(&tab_id).is_none() {
                        return;
                    }
                    if let Some(TabContent::Query(surface)) = this.contents.get(&tab_id).cloned() {
                        surface.update(cx, |surface, cx| surface.set_sql(&content, window, cx));
                    }
                    this.link_external_sql_path(&tab_id, &path, Some(version_of(version)), cx);
                    this.apply_external_target(&tab_id, &path, window, cx);
                }
                // `App.vue:2123-2126`: `openInStreamingExecutorOnTooLarge`, else the open failure.
                Ok(ExternalSqlFileReadResult::TooLarge { size_bytes, max_size_bytes }) => {
                    this.open_too_large(&path, size_bytes, max_size_bytes, window, cx)
                }
                Err(message) => this.toast_open_failed(message, cx),
            });
        })
        .detach();
    }

    /// `applyExternalSqlFileTarget` (`App.vue:2075-2087`): the tab takes the file's remembered
    /// connection, or none when nothing is remembered.
    fn apply_external_target(&mut self, tab_id: &str, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.resolve_external_target(path, cx);
        let Some(TabContent::Query(surface)) = self.contents.get(tab_id).cloned() else { return };
        let wanted = QueryTarget {
            connection_id: target.connection_id.clone(),
            database: target.database,
            schema: target.schema,
            catalog: target.catalog,
        };
        if surface.read(cx).target() == &wanted {
            return;
        }
        let config = self.saved_config(&wanted.connection_id);
        surface.update(cx, |surface, cx| surface.change_connection(wanted, config, cx));
        if !target.connection_id.is_empty() {
            self.finish_opening(surface, target.connection_id, false, false, window, cx);
        }
    }

    // ------------------------------------------------------------------ save

    /// `saveExternalSqlPath` (`App.vue:1728-1747`): the file is checked, then written; a change in
    /// between asks again (twice at most). With `close_after_save` the tab then closes (and the
    /// close batch goes on); a save that did not happen asks the unsaved-changes dialog again.
    pub fn save_external_tab(
        &mut self,
        id: &str,
        close_after_save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..2 {
                let Ok(preparation) =
                    this.update_in(cx, |this, window, cx| this.prepare_external_save(&id, window, cx))
                else {
                    return;
                };
                let preparation = preparation.await;
                if !preparation.proceed {
                    let _ = this
                        .update_in(cx, |this, window, cx| this.after_external_save(&id, close_after_save, window, cx));
                    return;
                }
                let Ok(write) = this.update(cx, |this, cx| {
                    this.write_external_tab(&id, preparation.expected_hash.clone(), preparation.expected_missing, cx)
                }) else {
                    return;
                };
                let outcome = write.await;
                if outcome != WriteOutcome::Retry {
                    let _ = this
                        .update_in(cx, |this, window, cx| this.after_external_save(&id, close_after_save, window, cx));
                    return;
                }
            }
            let _ = cx.update(|_, cx| {
                let changed = t(cx, "externalSqlFile.changedAgain");
                toast(t_args(cx, "externalSqlFile.checkFailed", &[("message", &changed)]), FAILURE_TOAST_MS, cx);
            });
        })
    }

    /// After a save step: a tab that is clean closes when asked; one that is still dirty asks again.
    fn after_external_save(&mut self, id: &str, close_after_save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !close_after_save || self.tab_store.read(cx).tab(id).is_none() {
            return;
        }
        if self.tab_store.read(cx).is_dirty(id) {
            self.resume_close_confirm(window, cx);
        } else {
            self.finish_saved_close(id, window, cx);
        }
    }

    /// `writeExternalSqlTab` (`App.vue:1709-1726`): the checked write. Written marks the tab saved;
    /// a conflict or a vanished file asks the caller to check again.
    pub(super) fn write_external_tab(
        &mut self,
        id: &str,
        expected_hash: Option<String>,
        expected_missing: bool,
        cx: &mut Context<Self>,
    ) -> Task<WriteOutcome> {
        let Some(path) = self.tab_store.read(cx).tab(id).and_then(|tab| tab.external_path().map(str::to_string)) else {
            return Task::ready(WriteOutcome::Failed);
        };
        // `formattedSqlForSave` (`format_on_save.rs`).
        let formatted = self.formatted_sql_for_save(id, cx);
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let sql = formatted.await;
            let written = sql.clone();
            let write = crate::services::runtime().map(|runtime| {
                runtime.spawn(dbx_app::sql_files::write_external_sql_file_checked(
                    PathBuf::from(&path),
                    sql,
                    expected_hash,
                    expected_missing,
                ))
            });
            let result = match write {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|result| result),
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| match result {
                Ok(ExternalSqlFileWriteResult::Written { version }) => {
                    this.remember_external_target(&id, &path, cx);
                    this.mark_external_saved(&id, &written, version_of(version), cx);
                    toast(t(cx, "savedSql.saved"), SAVED_TOAST_MS, cx);
                    WriteOutcome::Saved
                }
                Ok(_) => WriteOutcome::Retry,
                Err(message) => {
                    toast(t_args(cx, "toolbar.sqlSaveFailed", &[("message", &message)]), FAILURE_TOAST_MS, cx);
                    WriteOutcome::Failed
                }
            })
            .unwrap_or(WriteOutcome::Failed)
        })
    }

    /// `markExternalSqlFileSaved` (QS:3251): what was written is the baseline, the version is the file's.
    fn mark_external_saved(&mut self, id: &str, written: &str, version: FileVersion, cx: &mut Context<Self>) {
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(id) {
                tab.original_sql = Some(written.to_string());
                if let Some(link) = tab.external.as_mut() {
                    link.version = Some(version);
                    link.ignored_version = None;
                    link.missing = false;
                }
                cx.notify();
            }
        });
        self.repaint_tabs(cx);
    }

    // ------------------------------------------------------------------ save as

    /// `saveExternalSqlTabAs` (`App.vue:2048-2068`): the native save panel, an unchecked write, then
    /// the tab is linked to the new file. Resolves true when a file was written.
    pub fn save_external_tab_as(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        if !self.can_save_sql(id, cx) {
            return Task::ready(false);
        }
        let (current_name, directory) = {
            let store = self.tab_store.read(cx);
            let Some(tab) = store.tab(id) else { return Task::ready(false) };
            let current = tab.external_path().map(PathBuf::from);
            let name = current
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| default_saved_sql_name(&tab.title));
            let directory = current
                .as_ref()
                .and_then(|path| path.parent().map(PathBuf::from))
                .or_else(dirs::document_dir)
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."));
            (name, directory)
        };
        // `formattedSqlForSave` (`format_on_save.rs`): formatted before the save panel opens.
        let formatted = self.formatted_sql_for_save(id, cx);
        let receiver = cx.prompt_for_new_path(&directory, Some(&current_name));
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let sql = formatted.await;
            let Ok(Ok(Some(path))) = receiver.await else { return false };
            let save = crate::services::runtime()
                .map(|runtime| runtime.spawn(dbx_app::sql_files::save_external_sql_file_content(Some(path), sql)));
            let result = match save {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|result| result),
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| match result {
                Ok(Some(saved)) => {
                    this.link_external_sql_path(&id, &saved.path, Some(version_of(saved.version)), cx);
                    this.remember_external_target(&id, &saved.path, cx);
                    toast(t(cx, "savedSql.saved"), SAVED_TOAST_MS, cx);
                    true
                }
                Ok(None) => false,
                Err(message) => {
                    toast(t_args(cx, "toolbar.sqlSaveFailed", &[("message", &message)]), FAILURE_TOAST_MS, cx);
                    false
                }
            })
            .unwrap_or(false)
        })
    }
}
