//! Changes to an external SQL file behind an open tab: the detection of
//! `composables/useExternalSqlFileChanges.ts` ("UEC") and the dialog of
//! `components/editor/ExternalSqlFileChangeDialog.vue` ("ESD") (P2.7 Task 10).
//!
//! There is no filesystem watcher (UEC:231-251): the active external tab is inspected when the
//! active tab changes, when the window regains focus (`onFocusChanged`) and before a save. Nothing
//! polls per frame. The inspection runs on `services::runtime()`; a missing file is inspected again
//! after 180 ms (`MISSING_FILE_RECHECK_DELAY_MS`) before it counts as deleted.
//!
//! A modified file asks (clean or dirty tab: `dirty` only adds the unsaved warning, UEC:102-136 and
//! 177-194): Keep editor content or Load latest. A deleted file asks: Close tab, Keep editing,
//! Save as, Recreate. While a save is checked the dialog offers Cancel save, Load external version
//! or Overwrite file. The dialog cannot be dismissed (`@interact-outside.prevent
//! @escape-key-down.prevent`), and one prompt is open at a time.

use crate::workspace::metrics::{ds, ds_px};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use dbx_app::sql_files::{ExternalSqlFileReadResult, ExternalSqlFileStatus};
use futures::channel::oneshot;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{div, prelude::*, svg, Context, Entity, EventEmitter, FontWeight, WeakEntity, Window};

use super::editor_group::TabContent;
use super::title_bar::Toast;
use super::Workspace;
use crate::connection_dialog::widgets::{text_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::panels::sql_files::model::{
    content_matches_baseline, metadata_matches, version_was_ignored, MISSING_FILE_RECHECK_DELAY_MS,
};
use crate::settings::editor::EditorSettingsView;
use crate::tabs::model::{FileVersion, TabId, TabMode};
use crate::theme::{tailwind, with_opacity, DbxTheme};

/// `sm:max-w-[560px]`.
pub const DIALOG_WIDTH: f32 = 560.;
/// `toast(message, 5000)` of `reportError`.
const ERROR_TOAST_MS: u64 = 5_000;

/// `ExternalSqlFilePromptDecision`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalChangeDecision {
    Keep,
    Load,
    Cancel,
    Overwrite,
    Close,
    SaveAs,
    Recreate,
}

/// Why a check runs: the two triggers of `useExternalSqlFileChanges` (the save check is
/// [`Workspace::prepare_external_save`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckReason {
    /// `watch(activeTab.id)`.
    TabActivated,
    /// `onFocusChanged` to focused.
    WindowActivated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptKind {
    Modified,
    Deleted,
}

/// `context: "reload" | "save"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptContext {
    Reload,
    Save,
}

/// `ExternalSqlFilePrompt` (without the snapshot).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub kind: PromptKind,
    pub context: PromptContext,
    pub tab_id: TabId,
    pub path: String,
    pub dirty: bool,
}

/// `DetectedExternalSqlFileChange`; a modified file carries its snapshot.
pub(super) enum Change {
    Modified { tab_id: TabId, path: String, dirty: bool, version: FileVersion },
    Deleted { tab_id: TabId, path: String, dirty: bool },
}

impl Change {
    fn prompt(&self, context: PromptContext) -> Prompt {
        match self {
            Change::Modified { tab_id, path, dirty, .. } => Prompt {
                kind: PromptKind::Modified,
                context,
                tab_id: tab_id.clone(),
                path: path.clone(),
                dirty: *dirty,
            },
            Change::Deleted { tab_id, path, dirty } => {
                Prompt { kind: PromptKind::Deleted, context, tab_id: tab_id.clone(), path: path.clone(), dirty: *dirty }
            }
        }
    }
}

/// What the file looks like now, compared with the tab (`detectChange`, UEC:102-136).
pub(super) enum Detection {
    Unchanged,
    /// The file equals the tab's baseline: only the stored version moves (`updateExternalSqlFileVersion`).
    Version(FileVersion),
    Missing,
    Modified {
        version: FileVersion,
    },
    /// A tab without a stored version: whether the file equals the tab's text is decided on the
    /// foreground after the read, against the text as it is then (`tab.sql` is read after the await,
    /// UEC:120).
    CompareSql {
        version: FileVersion,
        content: String,
        ignored: bool,
    },
}

/// What `detectChange` reads of the tab.
pub(super) struct DetectInput {
    pub path: String,
    pub version: Option<FileVersion>,
    pub ignored: Option<FileVersion>,
    pub missing: bool,
    pub original_sql: Option<String>,
    pub max_bytes: u64,
    pub force: bool,
}

/// What `prepareSave` decided.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SavePreparation {
    pub proceed: bool,
    pub expected_hash: Option<String>,
    pub expected_missing: bool,
}

/// The change-detection state of the workspace.
#[derive(Default)]
pub(super) struct ExternalFlow {
    pub prompt: Option<Prompt>,
    dialog: Option<WeakEntity<ExternalFileChangeDialog>>,
    resolver: Option<oneshot::Sender<ExternalChangeDecision>>,
    /// `checkingTabIds`.
    checking: HashSet<TabId>,
    /// `checksSuspended`.
    suspended: u32,
    /// The tab last seen in front (`watch(activeTab.id)`).
    pub last_active: Option<TabId>,
    /// How many checks were started (tests: detection runs on events only).
    pub checks_started: u64,
}

fn to_version(version: dbx_app::sql_files::ExternalSqlFileVersion) -> FileVersion {
    FileVersion { size_bytes: version.size_bytes, modified_ns: version.modified_ns, content_hash: version.content_hash }
}

/// `readExternalSqlFileSnapshot`: a file over the limit is an error (`ExternalSqlFileTooLargeError`).
async fn read_snapshot(path: &str, max_bytes: u64) -> Result<(String, FileVersion), String> {
    match dbx_app::sql_files::read_external_sql_file(PathBuf::from(path), Some(max_bytes)).await? {
        ExternalSqlFileReadResult::Content { content, version } => Ok((content, to_version(version))),
        ExternalSqlFileReadResult::TooLarge { .. } => Err("SQL file is too large to open in the editor".to_string()),
    }
}

async fn delay() {
    tokio::time::sleep(Duration::from_millis(MISSING_FILE_RECHECK_DELAY_MS)).await;
}

/// `readStableSnapshot` (UEC:88-100): a failed read is tried once more after 180 ms; the first error is reported.
async fn read_stable_snapshot(path: &str, max_bytes: u64) -> Result<(String, FileVersion), String> {
    match read_snapshot(path, max_bytes).await {
        Ok(snapshot) => Ok(snapshot),
        Err(first) => {
            delay().await;
            read_snapshot(path, max_bytes).await.map_err(|_| first)
        }
    }
}

/// `inspectStableFile` (UEC:79-86).
async fn inspect_stable(path: &str) -> Result<ExternalSqlFileStatus, String> {
    let status = dbx_app::sql_files::inspect_external_sql_file(PathBuf::from(path)).await?;
    if status == ExternalSqlFileStatus::Missing {
        delay().await;
        return dbx_app::sql_files::inspect_external_sql_file(PathBuf::from(path)).await;
    }
    Ok(status)
}

/// The IO half of `detectChange` (UEC:102-136); runs on the runtime.
pub(super) async fn detect(input: DetectInput) -> Result<Detection, String> {
    let status = inspect_stable(&input.path).await?;
    if status == ExternalSqlFileStatus::Missing {
        if !input.force && input.missing {
            return Ok(Detection::Unchanged);
        }
        return Ok(Detection::Missing);
    }
    if !input.force && !input.missing && metadata_matches(input.version.as_ref(), &status) {
        return Ok(Detection::Unchanged);
    }
    let (content, version) = read_stable_snapshot(&input.path, input.max_bytes).await?;
    if content_matches_baseline(input.version.as_ref(), input.original_sql.as_deref(), &version.content_hash, &content)
    {
        return Ok(Detection::Version(version));
    }
    let ignored = !input.force && version_was_ignored(input.ignored.as_ref(), &version.content_hash);
    if input.version.is_none() {
        return Ok(Detection::CompareSql { version, content, ignored });
    }
    if ignored {
        return Ok(Detection::Unchanged);
    }
    Ok(Detection::Modified { version })
}

/// `externalSqlEditorMaxBytes(settings.externalSqlEditorMaxMb)`.
pub(super) fn external_max_bytes(cx: &gpui_kit::App) -> u64 {
    let mb = cx.try_global::<EditorSettingsView>().map(EditorSettingsView::external_sql_editor_max_mb).unwrap_or(64.);
    (mb * 1024. * 1024.).round() as u64
}

fn report(message: gpui_kit::SharedString, cx: &mut gpui_kit::App) {
    Toast::show(message, Duration::from_millis(ERROR_TOAST_MS), cx);
}

impl Workspace {
    /// The prompt on screen, if any.
    pub fn external_prompt(&self) -> Option<&Prompt> {
        self.external_flow.prompt.as_ref()
    }

    /// The open dialog, if any.
    pub fn external_dialog(&self) -> Option<Entity<ExternalFileChangeDialog>> {
        self.external_flow.dialog.as_ref().and_then(WeakEntity::upgrade)
    }

    /// How many change checks started (tests).
    pub fn external_checks_started(&self) -> u64 {
        self.external_flow.checks_started
    }

    /// The tab in front is an external file: its id.
    fn active_external_tab(&self, cx: &gpui_kit::App) -> Option<TabId> {
        let store = self.tab_store.read(cx);
        let id = store.active_tab_id()?;
        store
            .tab(id)
            .filter(|tab| tab.external_path().is_some() && tab.mode == TabMode::Query)
            .map(|tab| tab.id.clone())
    }

    /// The active tab changed (`watch(activeTab.id, checkActiveFile, { flush: "post" })`).
    pub(super) fn on_active_tab_for_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.tab_store.read(cx).active_tab_id().map(str::to_string);
        if active == self.external_flow.last_active {
            return;
        }
        self.external_flow.last_active = active;
        self.check_external_change(CheckReason::TabActivated, window, cx);
    }

    /// `checkActiveFile` (UEC:177-194).
    pub fn check_external_change(&mut self, _reason: CheckReason, window: &mut Window, cx: &mut Context<Self>) {
        if self.external_flow.suspended > 0 || self.external_flow.prompt.is_some() {
            return;
        }
        let Some(tab_id) = self.active_external_tab(cx) else { return };
        let Some(detection) = self.detect_for(&tab_id, false, cx) else { return };
        self.external_flow.checks_started += 1;
        cx.spawn_in(window, async move |this, cx| {
            match detection.await {
                Err(message) => {
                    let _ = cx.update(|_, cx| {
                        report(t_args(cx, "externalSqlFile.checkFailed", &[("message", &message)]), cx)
                    });
                }
                Ok(None) => {}
                Ok(Some(change)) => {
                    let receiver = this
                        .update_in(cx, |this, window, cx| {
                            // `queryStore.tabs.some(candidate => candidate.id === tab.id)`.
                            if this.tab_store.read(cx).tab(&tab_id).is_none() {
                                return None;
                            }
                            this.request_decision(&change, PromptContext::Reload, window, cx)
                        })
                        .ok()
                        .flatten();
                    let Some(receiver) = receiver else { return };
                    let decision = receiver.await.unwrap_or(ExternalChangeDecision::Cancel);
                    let _ =
                        this.update_in(cx, |this, window, cx| this.apply_reload_decision(change, decision, window, cx));
                }
            }
        })
        .detach();
    }

    /// `detectChange`: inspects the tab's file on the runtime and maps the answer back. `None` when
    /// the tab has no file or a check of it is running already.
    pub(super) fn detect_for(
        &mut self,
        tab_id: &str,
        force: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::Task<Result<Option<Change>, String>>> {
        if self.external_flow.checking.contains(tab_id) {
            return None;
        }
        let (path, version, ignored, missing, original_sql) = {
            let store = self.tab_store.read(cx);
            let tab = store.tab(tab_id)?;
            let link = tab.external.as_ref().filter(|link| !link.path.is_empty())?;
            (
                link.path.clone(),
                link.version.clone(),
                link.ignored_version.clone(),
                link.missing,
                tab.original_sql.clone(),
            )
        };
        let input = DetectInput {
            path: path.clone(),
            version,
            ignored,
            missing,
            original_sql,
            max_bytes: external_max_bytes(cx),
            force,
        };
        let spawned = crate::services::runtime().map(|runtime| runtime.spawn(detect(input)));
        self.external_flow.checking.insert(tab_id.to_string());
        let tab_id = tab_id.to_string();
        Some(cx.spawn(async move |this, cx| {
            let result = match spawned {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|result| result),
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                this.external_flow.checking.remove(&tab_id);
                let dirty = this.tab_store.read(cx).is_dirty(&tab_id);
                let result = match result? {
                    Detection::CompareSql { version, content, ignored } => {
                        // The tab's text now, after the read (UEC:120).
                        if this.tab_sql(&tab_id, cx) == content {
                            Detection::Version(version)
                        } else if ignored {
                            Detection::Unchanged
                        } else {
                            Detection::Modified { version }
                        }
                    }
                    other => other,
                };
                match result {
                    Detection::CompareSql { .. } => Ok(None),
                    Detection::Unchanged => Ok(None),
                    Detection::Version(version) => {
                        this.update_external_version(&tab_id, version, cx);
                        Ok(None)
                    }
                    Detection::Missing => Ok(Some(Change::Deleted { tab_id: tab_id.clone(), path, dirty })),
                    Detection::Modified { version } => {
                        Ok(Some(Change::Modified { tab_id: tab_id.clone(), path, dirty, version }))
                    }
                }
            })
            .unwrap_or(Ok(None))
        }))
    }

    /// `requestDecision` (UEC:138-144): one prompt at a time; a second request is cancelled at once.
    fn request_decision(
        &mut self,
        change: &Change,
        context: PromptContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<ExternalChangeDecision>> {
        if self.external_flow.resolver.is_some() {
            return None;
        }
        let prompt = change.prompt(context);
        let (sender, receiver) = oneshot::channel();
        self.external_flow.resolver = Some(sender);
        self.external_flow.prompt = Some(prompt.clone());
        let workspace = cx.weak_entity();
        let dialog = cx.new(|_| ExternalFileChangeDialog { prompt, workspace });
        self.external_flow.dialog = Some(dialog.downgrade());
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                // `@interact-outside.prevent @escape-key-down.prevent`.
                .overlay_closable(false)
                .keyboard(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        cx.notify();
        Some(receiver)
    }

    /// `resolvePrompt` (UEC:146-151): a button of the dialog.
    pub fn resolve_external_prompt(
        &mut self,
        decision: ExternalChangeDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let resolver = self.external_flow.resolver.take();
        self.external_flow.prompt = None;
        if self.external_flow.dialog.take().is_some() {
            window.close_dialog(cx);
        }
        if let Some(resolver) = resolver {
            let _ = resolver.send(decision);
        }
        cx.notify();
    }

    /// The decision of a reload prompt (UEC:185-190).
    fn apply_reload_decision(
        &mut self,
        change: Change,
        decision: ExternalChangeDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            Change::Modified { tab_id, version, .. } => match decision {
                ExternalChangeDecision::Load => self.load_latest(&tab_id, window, cx).detach(),
                ExternalChangeDecision::Keep => self.ignore_external_version(&tab_id, version, cx),
                _ => {}
            },
            Change::Deleted { tab_id, .. } => self.handle_deleted_decision(&tab_id, decision, window, cx).detach(),
        }
    }

    /// `loadLatest` (UEC:153-163): the file's text replaces the editor's and becomes the baseline.
    pub(super) fn load_latest(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Task<bool> {
        let Some(path) = self.tab_store.read(cx).tab(tab_id).and_then(|tab| tab.external_path().map(str::to_string))
        else {
            return gpui_kit::Task::ready(false);
        };
        let max = external_max_bytes(cx);
        let read = crate::services::runtime()
            .map(|runtime| runtime.spawn(async move { read_stable_snapshot(&path, max).await }));
        let tab_id = tab_id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let result = match read {
                Ok(handle) => handle.await.map_err(|error| error.to_string()).and_then(|result| result),
                Err(error) => Err(error),
            };
            match result {
                Ok((content, version)) => this
                    .update_in(cx, |this, window, cx| {
                        this.apply_external_snapshot(&tab_id, &content, version, window, cx)
                    })
                    .is_ok(),
                Err(message) => {
                    let _ = cx
                        .update(|_, cx| report(t_args(cx, "externalSqlFile.loadFailed", &[("message", &message)]), cx));
                    false
                }
            }
        })
    }

    /// `handleDeletedDecision` (UEC:165-175): checks are suspended while the choice runs.
    pub(super) fn handle_deleted_decision(
        &mut self,
        tab_id: &str,
        decision: ExternalChangeDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Task<()> {
        self.external_flow.suspended += 1;
        let tab_id = tab_id.to_string();
        let step: gpui_kit::Task<()> = match decision {
            ExternalChangeDecision::Recreate => {
                let write = self.write_external_tab(&tab_id, None, true, cx);
                let id = tab_id.clone();
                cx.spawn(async move |this, cx| {
                    if write.await == super::external_sql::WriteOutcome::Retry {
                        let _ = this.update(cx, |_, cx| report(t(cx, "externalSqlFile.changedAgain"), cx));
                    }
                    let _ = id;
                })
            }
            ExternalChangeDecision::SaveAs => {
                let save = self.save_external_tab_as(&tab_id, window, cx);
                cx.spawn(async move |_, _| {
                    let _ = save.await;
                })
            }
            ExternalChangeDecision::Close => {
                self.request_close_tabs(vec![tab_id.clone()], window, cx);
                gpui_kit::Task::ready(())
            }
            ExternalChangeDecision::Keep => {
                self.acknowledge_external_missing(&tab_id, cx);
                gpui_kit::Task::ready(())
            }
            _ => gpui_kit::Task::ready(()),
        };
        cx.spawn(async move |this, cx| {
            step.await;
            let _ = this.update(cx, |this, _| {
                this.external_flow.suspended = this.external_flow.suspended.saturating_sub(1);
            });
        })
    }

    /// `prepareSave` (UEC:196-229): the file is checked (forced) before a save writes it.
    pub(super) fn prepare_external_save(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Task<SavePreparation> {
        if self.tab_store.read(cx).tab(tab_id).is_none_or(|tab| tab.external_path().is_none()) {
            return gpui_kit::Task::ready(SavePreparation { proceed: true, ..Default::default() });
        }
        self.external_flow.suspended += 1;
        let detection = self.detect_for(tab_id, true, cx);
        let tab_id = tab_id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = Self::prepare_save_steps(&this, &tab_id, detection, cx).await;
            let _ = this.update(cx, |this, _| {
                this.external_flow.suspended = this.external_flow.suspended.saturating_sub(1);
            });
            outcome
        })
    }

    async fn prepare_save_steps(
        this: &WeakEntity<Workspace>,
        tab_id: &str,
        detection: Option<gpui_kit::Task<Result<Option<Change>, String>>>,
        cx: &mut gpui_kit::AsyncWindowContext,
    ) -> SavePreparation {
        let version_hash = |this: &mut Workspace, cx: &mut Context<Workspace>| {
            this.tab_store
                .read(cx)
                .tab(tab_id)
                .and_then(|tab| tab.external.as_ref())
                .and_then(|link| link.version.as_ref())
                .map(|version| version.content_hash.clone())
        };
        let change = match detection {
            Some(detection) => match detection.await {
                Ok(change) => change,
                Err(message) => {
                    let _ = cx.update(|_, cx| {
                        report(t_args(cx, "externalSqlFile.checkFailed", &[("message", &message)]), cx)
                    });
                    return SavePreparation::default();
                }
            },
            // A check of the tab is running already: nothing is known, so nothing is written.
            None => return SavePreparation::default(),
        };
        let Some(change) = change else {
            let hash = this.update(cx, |this, cx| version_hash(this, cx)).ok().flatten();
            return SavePreparation { proceed: true, expected_hash: hash, expected_missing: false };
        };
        let receiver = this
            .update_in(cx, |this, window, cx| this.request_decision(&change, PromptContext::Save, window, cx))
            .ok()
            .flatten();
        let decision = match receiver {
            Some(receiver) => receiver.await.unwrap_or(ExternalChangeDecision::Cancel),
            None => ExternalChangeDecision::Cancel,
        };
        match change {
            Change::Modified { tab_id, version, .. } => match decision {
                ExternalChangeDecision::Overwrite => SavePreparation {
                    proceed: true,
                    expected_hash: Some(version.content_hash),
                    expected_missing: false,
                },
                ExternalChangeDecision::Load => {
                    let load = this.update_in(cx, |this, window, cx| this.load_latest(&tab_id, window, cx));
                    if let Ok(load) = load {
                        load.await;
                    }
                    SavePreparation::default()
                }
                _ => SavePreparation::default(),
            },
            Change::Deleted { tab_id, .. } => {
                if decision == ExternalChangeDecision::Recreate {
                    return SavePreparation { proceed: true, expected_hash: None, expected_missing: true };
                }
                let handled =
                    this.update_in(cx, |this, window, cx| this.handle_deleted_decision(&tab_id, decision, window, cx));
                if let Ok(handled) = handled {
                    handled.await;
                }
                SavePreparation::default()
            }
        }
    }

    /// Applies a snapshot to the tab (`applyExternalSqlFileSnapshot`, QS:3241): text and baseline become
    /// the file's, the version is stored, an ignored version and the missing flag clear.
    pub(super) fn apply_external_snapshot(
        &mut self,
        tab_id: &str,
        content: &str,
        version: FileVersion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(TabContent::Query(surface)) = self.contents.get(tab_id).cloned() {
            surface.update(cx, |surface, cx| {
                surface.set_sql(content, window, cx);
                surface.mark_clean(cx);
            });
        }
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(tab_id) {
                tab.sql = content.to_string();
                tab.original_sql = Some(content.to_string());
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

    /// `updateExternalSqlFileVersion` (QS:3260).
    pub(super) fn update_external_version(&mut self, tab_id: &str, version: FileVersion, cx: &mut Context<Self>) {
        self.tab_store.update(cx, |store, cx| {
            if let Some(link) = store.tab_mut(tab_id).and_then(|tab| tab.external.as_mut()) {
                link.version = Some(version);
                link.ignored_version = None;
                link.missing = false;
                cx.notify();
            }
        });
    }

    /// `ignoreExternalSqlFileVersion` (QS:3268): "Keep editor content" remembers the file's version.
    fn ignore_external_version(&mut self, tab_id: &str, version: FileVersion, cx: &mut Context<Self>) {
        self.tab_store.update(cx, |store, cx| {
            if let Some(link) = store.tab_mut(tab_id).and_then(|tab| tab.external.as_mut()) {
                link.ignored_version = Some(version);
                link.missing = false;
                cx.notify();
            }
        });
    }

    /// `acknowledgeExternalSqlFileMissing` (QS:3275).
    fn acknowledge_external_missing(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.tab_store.update(cx, |store, cx| {
            if let Some(link) = store.tab_mut(tab_id).and_then(|tab| tab.external.as_mut()) {
                link.missing = true;
                cx.notify();
            }
        });
    }
}

/// The dialog (`ExternalSqlFileChangeDialog.vue`).
pub struct ExternalFileChangeDialog {
    prompt: Prompt,
    workspace: WeakEntity<Workspace>,
}

impl EventEmitter<ExternalChangeDecision> for ExternalFileChangeDialog {}

impl ExternalFileChangeDialog {
    pub fn prompt(&self) -> &Prompt {
        &self.prompt
    }

    fn decide(&mut self, decision: ExternalChangeDecision, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(decision);
        let _ = self.workspace.update(cx, |workspace, cx| workspace.resolve_external_prompt(decision, window, cx));
    }
}

impl gpui_kit::Render for ExternalFileChangeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let prompt = self.prompt.clone();
        let deleted = prompt.kind == PromptKind::Deleted;
        let (title_key, description_key) = if deleted {
            ("externalSqlFile.deletedTitle", "externalSqlFile.deletedDescription")
        } else {
            ("externalSqlFile.modifiedTitle", "externalSqlFile.modifiedDescription")
        };
        let warning_key =
            if deleted { "externalSqlFile.deletedUnsavedWarning" } else { "externalSqlFile.unsavedWarning" };
        // `bg-amber-500/12 text-amber-600 dark:text-amber-400`.
        let amber_text = if theme.dark { tailwind("amber-400") } else { tailwind("amber-600") };
        let warning_text = if theme.dark { tailwind("amber-200") } else { tailwind("amber-800") };
        let amber = tailwind("amber-500");
        let button = |id: &'static str,
                      key: &str,
                      variant: ButtonVariant,
                      decision: ExternalChangeDecision,
                      cx: &mut Context<Self>| {
            text_button(id, t(cx, key), variant, false, &theme)
                .on_click(cx.listener(move |this, _, window, cx| this.decide(decision, window, cx)))
        };
        let footer: Vec<gpui_kit::AnyElement> = match (prompt.kind, prompt.context) {
            (PromptKind::Modified, PromptContext::Reload) => vec![
                button(
                    "external-file-keep",
                    "externalSqlFile.keepEditor",
                    ButtonVariant::Outline,
                    ExternalChangeDecision::Keep,
                    cx,
                )
                .into_any_element(),
                button(
                    "external-file-load",
                    "externalSqlFile.loadLatest",
                    ButtonVariant::Default,
                    ExternalChangeDecision::Load,
                    cx,
                )
                .into_any_element(),
            ],
            (PromptKind::Modified, PromptContext::Save) => vec![
                button(
                    "external-file-cancel",
                    "externalSqlFile.cancelSave",
                    ButtonVariant::Outline,
                    ExternalChangeDecision::Cancel,
                    cx,
                )
                .into_any_element(),
                button(
                    "external-file-load",
                    "externalSqlFile.loadExternal",
                    ButtonVariant::Outline,
                    ExternalChangeDecision::Load,
                    cx,
                )
                .into_any_element(),
                button(
                    "external-file-overwrite",
                    "externalSqlFile.overwriteSave",
                    ButtonVariant::Destructive,
                    ExternalChangeDecision::Overwrite,
                    cx,
                )
                .into_any_element(),
            ],
            (PromptKind::Deleted, _) => vec![
                button(
                    "external-file-close",
                    "externalSqlFile.closeTab",
                    ButtonVariant::Ghost,
                    ExternalChangeDecision::Close,
                    cx,
                )
                .into_any_element(),
                button(
                    "external-file-keep",
                    "externalSqlFile.keepEditing",
                    ButtonVariant::Outline,
                    ExternalChangeDecision::Keep,
                    cx,
                )
                .into_any_element(),
                button(
                    "external-file-save-as",
                    "externalSqlFile.saveAs",
                    ButtonVariant::Outline,
                    ExternalChangeDecision::SaveAs,
                    cx,
                )
                .into_any_element(),
                button(
                    "external-file-recreate",
                    "externalSqlFile.recreate",
                    ButtonVariant::Default,
                    ExternalChangeDecision::Recreate,
                    cx,
                )
                .into_any_element(),
            ],
        };
        v_flex()
            .debug_selector(|| "external-file-dialog".into())
            .relative()
            .w_full()
            .min_w_0()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex()
                    .p(ds(16.))
                    .gap(ds(16.))
                    .child(
                        h_flex()
                            .items_start()
                            .gap(ds(12.))
                            .pr(ds(8.))
                            .child(
                                div()
                                    .mt(ds(2.))
                                    .rounded(ds(6.))
                                    .p(ds(8.))
                                    .bg(with_opacity(amber, 0.12))
                                    .text_color(amber_text)
                                    .child(
                                        svg()
                                            .path(
                                                if deleted {
                                                    IconName::FileExclamationPoint
                                                } else {
                                                    IconName::TriangleAlert
                                                }
                                                .path(),
                                            )
                                            .size(ds(20.)),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .gap(ds(4.))
                                    .child(
                                        div()
                                            .debug_selector(|| "external-file-title".into())
                                            .text_size(ds(16.))
                                            .line_height(ds(16.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(t(cx, title_key)),
                                    )
                                    .child(
                                        div()
                                            .debug_selector(|| "external-file-description".into())
                                            .text_color(theme.muted_foreground)
                                            .child(t_args(cx, description_key, &[("path", &prompt.path)])),
                                    ),
                            ),
                    )
                    .children(prompt.dirty.then(|| {
                        div()
                            .debug_selector(|| "external-file-warning".into())
                            .rounded(ds(6.))
                            .border_1()
                            .border_color(with_opacity(amber, 0.3))
                            .bg(with_opacity(amber, 0.08))
                            .px(ds(12.))
                            .py(ds(8.))
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .text_color(warning_text)
                            .child(t(cx, warning_key))
                    })),
            )
            .child(
                h_flex()
                    .debug_selector(|| "external-file-footer".into())
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .children(footer),
            )
    }
}
