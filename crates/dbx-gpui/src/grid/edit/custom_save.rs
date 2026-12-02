//! The custom-save variant of the grid editor (P5.5 Task 5): a grid whose rows are not SQL rows
//! (a MongoDB collection) hands its pending changes to a [`CustomSaveHandler`] instead of
//! `prepare_data_grid_save`.
//!
//! Mirrors `CustomSaveHandler` (`useDataGridEditor.ts:79-88`, "UE"), the custom branch of
//! `saveChanges` (`UE:1820-1887`) and `previewChanges` (`UE:2130-2155`).
//!
//! # The pipeline (`UE:1822-1884`, in Vue's order)
//!
//! 1. Nothing pending: [`SaveOutcome::Nothing`].
//! 2. A read-only connection asks to unlock writes (`readOnlyUnlock.sourceDataEditor`, the text is
//!    `describeDataGridChanges`).
//! 3. An active production context always asks (`productionContextForDatabase(..).active`, the
//!    review text is the same description; R2).
//! 4. New rows without insert support: the banner says `grid.insertRowsNotSupported`.
//! 5. `handler.save`. An error becomes the banner (`normalizeDataGridSaveError`, scrubbed) and the
//!    changes stay. No history row is recorded (the custom branch records none).
//! 6. `handler.applied` (`applySavedChanges`).
//!
//! The handler never reloads (R3): the grid's `finish_save` clears the pending changes and reloads
//! the page on screen once, the same tail the SQL save has.
//!
//! [`run_custom_pipeline`] talks to the world only through [`CustomSavePorts`], so its order is
//! tested with fakes; [`LiveCustomSavePorts`] is the one real implementation (P5.6's document view
//! reuses it around its own write operations).
//!
//! Logs and `Debug` output never carry document values, field names or the collection name.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;
use gpui_kit::{App, AsyncApp, Context, Task, WeakEntity};
use serde_json::Value;

use super::save::{normalize_save_error, ChangeCounts, SaveOutcome};
use super::state::EditTarget;
use crate::grid::compact::CompactResult;
use crate::grid::data_grid::DataGrid;
use crate::i18n::t;
use crate::query::executor::Executor;
use crate::query::guards::{self, GuardRequest};
use crate::query::safety::{production_context, ProductionAssessment};

/// One pending new row's `GridNewRowMeta`: the row it was cloned from and the columns the user
/// changed since (`UE:80` `newRowMeta`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewRowMeta {
    pub source_index: Option<u32>,
    pub edited_columns: BTreeSet<u16>,
}

/// `UE:79` changes: the committed rows are the ones on screen (`rows`), indexes are
/// display-independent source rows. Holds document values, so it has no `Debug`.
#[derive(Clone)]
pub struct DocumentGridChanges {
    pub dirty_rows: BTreeMap<u32, BTreeMap<u16, Value>>,
    pub new_rows: Vec<Vec<Value>>,
    pub new_row_meta: Vec<NewRowMeta>,
    pub deleted_rows: BTreeSet<u32>,
    pub columns: Vec<String>,
    pub rows: Arc<CompactResult>,
}

/// `CustomSaveHandler` (`UE:79-88`).
pub trait CustomSaveHandler {
    /// `save` (`UE:1860`); never reloads (R3).
    fn save(&self, changes: DocumentGridChanges) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `preview` (`UE:2135`); a handler without one answers the empty list (`UE:2137`).
    fn preview(&self, changes: DocumentGridChanges) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `applySavedChanges`.
    fn applied(&self, _dirty: &BTreeMap<u32, BTreeMap<u16, Value>>, _columns: &[String]) {}
    /// `supportsInsert === true || canInsert === true`.
    fn supports_insert(&self) -> bool;
    /// `canDelete !== false`.
    fn can_delete(&self) -> bool;
    /// `readonlyColumns`.
    fn readonly_columns(&self) -> &[String];
    /// `targetLabel` (the copy-insert target name).
    fn target_label(&self) -> &str;
}

/// What an [`EditTarget`] carries for a custom save.
#[derive(Clone)]
pub struct CustomSaveTarget {
    pub handler: Rc<dyn CustomSaveHandler>,
}

/// The label is a collection name, which no log may carry, so nothing of the handler is printed.
impl std::fmt::Debug for CustomSaveTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomSaveTarget").finish_non_exhaustive()
    }
}

/// One step of the custom pipeline (the tests record them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustomStep {
    ReadOnlyUnlock,
    Production,
    InsertCheck,
    Save,
    Applied,
}

/// Everything the pipeline needs, owned.
pub struct CustomSaveInput {
    pub config: Option<ConnectionConfig>,
    /// The active database (the production dialog names it).
    pub database: String,
    pub db_type: Option<DatabaseType>,
    pub counts: ChangeCounts,
    pub has_new_rows: bool,
    pub supports_insert: bool,
}

/// The world the pipeline talks to; each call is one step.
pub trait CustomSavePorts {
    /// `ensureReadOnlyWriteAccess({ treatAsMutation: true })`: true to go on.
    fn unlock_read_only(&mut self, config: &ConnectionConfig, describe: String) -> LocalBoxFuture<'static, bool>;
    /// The production dialog: true when confirmed.
    fn confirm_production(&mut self, review: String, assessment: ProductionAssessment)
        -> LocalBoxFuture<'static, bool>;
    /// `customHandler.save(..)`.
    fn save(&mut self) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `customHandler.applySavedChanges?.(..)`.
    fn applied(&mut self);
    /// Secrets out of a text the banner will show.
    fn scrub(&mut self, text: String) -> LocalBoxFuture<'static, String>;
    /// `grid.insertRowsNotSupported`, translated.
    fn insert_not_supported_text(&mut self) -> String;
}

/// What [`run_custom_pipeline`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomReport {
    pub outcome: SaveOutcome,
    pub steps: Vec<CustomStep>,
}

/// The custom branch of `saveChanges` from the snapshot on, without the grid: see the module docs.
pub async fn run_custom_pipeline(input: CustomSaveInput, ports: &mut dyn CustomSavePorts) -> CustomReport {
    let mut steps = Vec::new();
    let outcome = pipeline(input, ports, &mut steps).await;
    CustomReport { outcome, steps }
}

async fn pipeline(input: CustomSaveInput, ports: &mut dyn CustomSavePorts, steps: &mut Vec<CustomStep>) -> SaveOutcome {
    if input.counts.is_empty() {
        return SaveOutcome::Nothing;
    }
    let describe = input.counts.describe();
    // `UE:1824-1829`.
    if let Some(config) = input.config.as_ref().filter(|config| config.read_only) {
        steps.push(CustomStep::ReadOnlyUnlock);
        if !ports.unlock_read_only(config, describe.clone()).await {
            return SaveOutcome::Cancelled;
        }
    }
    // `UE:1830-1844`: always asked, for updates too; the handler may not expose SQL.
    let mut assessment = production_context(input.config.as_ref(), Some(&input.database));
    if assessment.active {
        steps.push(CustomStep::Production);
        // A production connection names no database of its own; the dialog shows the active one.
        if assessment.databases.is_empty() && !input.database.is_empty() {
            assessment.databases = vec![input.database.clone()];
        }
        if !ports.confirm_production(describe, assessment).await {
            return SaveOutcome::Cancelled;
        }
    }
    // `UE:1845-1848`: the grid text, not scrubbed (it holds no backend text).
    if input.has_new_rows {
        steps.push(CustomStep::InsertCheck);
        if !input.supports_insert {
            return SaveOutcome::Interrupted(Some(ports.insert_not_supported_text()));
        }
    }
    // `UE:1858-1872`.
    steps.push(CustomStep::Save);
    if let Err(error) = ports.save().await {
        let text = normalize_save_error(input.db_type, &error);
        return SaveOutcome::Interrupted(Some(ports.scrub(text).await));
    }
    steps.push(CustomStep::Applied);
    ports.applied();
    SaveOutcome::Saved { affected: None }
}

// ---------------------------------------------------------------- the real ports

type SaveFn = Box<dyn FnMut() -> LocalBoxFuture<'static, Result<(), String>>>;

/// The one live implementation of [`CustomSavePorts`]: the unlock and the production dialog go
/// through `query::guards`, errors are scrubbed by the executor, and the write itself is the
/// closure it was given. The grid builds one around `CustomSaveHandler::save`; P5.6's document
/// view builds one around its write operations.
pub struct LiveCustomSavePorts {
    executor: Executor,
    config: Option<ConnectionConfig>,
    /// `readOnlyUnlock.sourceDataEditor`, translated.
    source: String,
    save: SaveFn,
    applied: Box<dyn FnMut()>,
    insert_not_supported: String,
    cx: AsyncApp,
}

impl LiveCustomSavePorts {
    pub fn new(
        executor: Executor,
        config: Option<ConnectionConfig>,
        source: String,
        save: impl FnMut() -> LocalBoxFuture<'static, Result<(), String>> + 'static,
        applied: impl FnMut() + 'static,
        insert_not_supported: String,
        cx: &mut AsyncApp,
    ) -> Self {
        Self {
            executor,
            config,
            source,
            save: Box::new(save),
            applied: Box::new(applied),
            insert_not_supported,
            cx: cx.clone(),
        }
    }
}

impl CustomSavePorts for LiveCustomSavePorts {
    fn unlock_read_only(&mut self, config: &ConnectionConfig, describe: String) -> LocalBoxFuture<'static, bool> {
        let (config, source, mut cx) = (config.clone(), self.source.clone(), self.cx.clone());
        async move { guards::ensure_write_access_for_mutation(&config, describe, &source, &mut cx).await }.boxed_local()
    }

    fn confirm_production(
        &mut self,
        review: String,
        assessment: ProductionAssessment,
    ) -> LocalBoxFuture<'static, bool> {
        let database = assessment.databases.join(", ");
        let request = GuardRequest { sql: review, config: self.config.clone(), database };
        let (source, mut cx) = (self.source.clone(), self.cx.clone());
        async move { guards::confirm_production_write(request, &assessment, &source, &mut cx).await }.boxed_local()
    }

    fn save(&mut self) -> LocalBoxFuture<'static, Result<(), String>> {
        (self.save)()
    }

    fn applied(&mut self) {
        (self.applied)();
    }

    fn scrub(&mut self, text: String) -> LocalBoxFuture<'static, String> {
        let executor = self.executor.clone();
        let id = self.config.as_ref().map(|config| config.id.clone()).unwrap_or_default();
        async move { executor.scrub_error(&id, text).await }.boxed_local()
    }

    fn insert_not_supported_text(&mut self) -> String {
        self.insert_not_supported.clone()
    }
}

// ---------------------------------------------------------------- the grid side

/// What a custom save starts from.
pub(crate) struct CustomSnapshot {
    changes: DocumentGridChanges,
    counts: ChangeCounts,
    /// The rows the changes belong to: a different result means the answer is stale.
    result: Weak<CompactResult>,
}

impl DataGrid {
    /// The pending overlay as the handler's `changes` (`UE:1860-1867`, `UE:2136`).
    pub(crate) fn document_changes(&self) -> DocumentGridChanges {
        let pending = self.pending();
        DocumentGridChanges {
            dirty_rows: pending.dirty_rows().map(|(index, cells)| (index, cells.clone())).collect(),
            new_rows: pending.new_rows().iter().map(|row| row.values.clone()).collect(),
            new_row_meta: pending
                .new_rows()
                .iter()
                .map(|row| NewRowMeta { source_index: row.source, edited_columns: row.edited.clone() })
                .collect(),
            deleted_rows: pending.deleted().clone(),
            columns: self.result().columns.clone(),
            rows: self.result().clone(),
        }
    }

    /// `snapshotPendingSaveChanges` for a custom target; `None` when nothing is pending or a save
    /// is running.
    pub(crate) fn begin_custom_save(&mut self) -> Option<CustomSnapshot> {
        if self.save.running || self.pending().is_empty() {
            return None;
        }
        let pending = self.pending();
        let counts = ChangeCounts {
            inserted: pending.new_rows().len(),
            updated: pending.dirty_row_count(),
            deleted: pending.deleted().len(),
        };
        drop(pending);
        let changes = self.document_changes();
        self.save.running = true;
        Some(CustomSnapshot { changes, counts, result: Arc::downgrade(self.result()) })
    }
}

/// The custom `saveChanges` for `grid`: runs [`run_custom_pipeline`] with live ports around
/// `target.handler.save`, then hands the outcome to the grid's `finish_save` (the same tail the SQL
/// save has: clear the changes, reload the page once). The grid is being updated when a save starts,
/// so nothing here touches it before the first await.
pub(crate) fn save_custom(
    grid: WeakEntity<DataGrid>,
    target: EditTarget,
    handler: Rc<dyn CustomSaveHandler>,
    executor: Executor,
    snapshot: CustomSnapshot,
    cx: &mut App,
) -> Task<SaveOutcome> {
    let source = t(cx, "readOnlyUnlock.sourceDataEditor").to_string();
    let insert_text = t(cx, "grid.insertRowsNotSupported").to_string();
    cx.spawn(async move |cx| {
        let config = executor.connection_config(&target.connection_id).await;
        let CustomSnapshot { changes, counts, result } = snapshot;
        let input = CustomSaveInput {
            config: config.clone(),
            database: target.database.clone(),
            db_type: target.db_type,
            counts,
            has_new_rows: !changes.new_rows.is_empty(),
            supports_insert: handler.supports_insert(),
        };
        let (dirty, columns) = (changes.dirty_rows.clone(), changes.columns.clone());
        let save = {
            let (grid, result, handler, mut cx) = (grid.clone(), result.clone(), handler.clone(), cx.clone());
            move || {
                // `isSaving = true` and `saveError = ""` (`UE:1849-1850`), after the dialogs.
                let result = result.clone();
                let _ = grid.update(&mut cx, |grid, cx| {
                    if grid.shows(&result) {
                        grid.save.saving = true;
                        grid.set_save_error_message(None, cx);
                        cx.notify();
                    }
                });
                handler.save(changes.clone())
            }
        };
        let applied = {
            let (grid, result, handler, mut cx) = (grid.clone(), result.clone(), handler.clone(), cx.clone());
            move || {
                // A stale answer only ends the saving state.
                let shown = grid.update(&mut cx, |grid, _| grid.shows(&result)).unwrap_or(false);
                if shown {
                    handler.applied(&dirty, &columns);
                }
            }
        };
        let mut ports = LiveCustomSavePorts::new(executor, config, source, save, applied, insert_text, cx);
        let report = run_custom_pipeline(input, &mut ports).await;
        let outcome = report.outcome;
        let applied = outcome.clone();
        let _ = grid.update(cx, |grid, cx| grid.finish_save(&result, applied, cx));
        outcome
    })
}

impl DataGrid {
    /// `previewChanges` for a custom target (`UE:2134-2137`): the handler's statements.
    pub(crate) fn custom_preview(
        &self,
        handler: &Rc<dyn CustomSaveHandler>,
        db: Option<DatabaseType>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<String>, Option<String>>> {
        let future = handler.preview(self.document_changes());
        cx.spawn(async move |_, _| future.await.map_err(|error| Some(normalize_save_error(db, &error))))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    use gpui_kit::{Task, TestAppContext};

    use super::*;
    use crate::connection_dialog::modal_queue::active_view;
    use crate::connection_dialog::modal_queue::test_support::{click, window};
    use crate::query::guards::tests::{config, ManualClock};
    use crate::query::guards::{Clock, ReadOnlyUnlocks};
    use crate::settings::editor::EditorSettingsView;
    use crate::widgets::danger_confirm::DangerConfirmDialog;

    /// The P5.6 reuse contract: the unlock, then the production review (both through
    /// `query::guards`, both showing the change description), then exactly the closures the caller
    /// gave, in order. Nothing is written before the last dialog is confirmed.
    #[gpui_kit::test]
    fn live_ports_ask_through_the_guards_in_order_and_run_the_given_closures(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let clock: Arc<dyn Clock> = Arc::new(Arc::new(ManualClock::default()));
        cx.update(|window, cx| {
            window.activate_window();
            cx.set_global(ReadOnlyUnlocks::new(clock, None));
            cx.set_global(EditorSettingsView::defaults());
        });
        cx.run_until_parked();

        let dir = tempfile::tempdir().expect("temp dir");
        let secrets: Arc<Mutex<dyn crate::secrets::SecretStore>> =
            Arc::new(Mutex::new(crate::secrets::MemorySecretStore::default()));
        let services =
            crate::services::open_with_secrets(crate::app_paths::AppPaths::at(dir.path().join("data")), secrets)
                .expect("services");
        let executor = Executor::new(services.state.clone(), services.storage.clone());

        let log: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let config = config("mongodb", true, true);
        let input = CustomSaveInput {
            config: Some(config.clone()),
            database: "app".into(),
            db_type: Some(DatabaseType::MongoDb),
            counts: ChangeCounts { inserted: 0, updated: 2, deleted: 1 },
            has_new_rows: false,
            supports_insert: true,
        };
        let (saved, applied) = (log.clone(), log.clone());
        let task: Task<CustomReport> = cx.update(|_, cx| {
            cx.spawn(async move |cx| {
                let mut ports = LiveCustomSavePorts::new(
                    executor,
                    Some(config),
                    "Data editor".into(),
                    move || {
                        saved.borrow_mut().push("save");
                        futures::future::ready(Ok(())).boxed_local()
                    },
                    move || applied.borrow_mut().push("applied"),
                    "no insert".into(),
                    cx,
                );
                run_custom_pipeline(input, &mut ports).await
            })
        });
        cx.run_until_parked();

        let review = |cx: &mut gpui_kit::VisualTestContext| {
            let dialog = cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx)).expect("a dialog is open");
            let title = cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string());
            let head = cx.update(|_, cx| dialog.read(cx).preview().head.clone());
            (title, head)
        };
        assert_eq!(review(&mut cx), ("Unlock writes".to_string(), "UPDATE: 2 row(s)\nDELETE: 1 row(s)".to_string()));
        assert!(log.borrow().is_empty(), "nothing is written before the unlock");
        click(&mut cx, "danger-confirm-confirm");
        let (title, head) = review(&mut cx);
        assert_eq!((title.as_str(), head.as_str()), ("Confirm production write", "UPDATE: 2 row(s)\nDELETE: 1 row(s)"));
        assert!(log.borrow().is_empty(), "nothing is written before the production review");
        click(&mut cx, "danger-confirm-confirm");

        cx.run_until_parked();
        let mut task = task;
        let report = futures::FutureExt::now_or_never(&mut task).expect("the pipeline finished");
        assert_eq!(report.outcome, SaveOutcome::Saved { affected: None });
        assert_eq!(
            report.steps,
            [CustomStep::ReadOnlyUnlock, CustomStep::Production, CustomStep::Save, CustomStep::Applied]
        );
        assert_eq!(*log.borrow(), ["save", "applied"]);
    }
}
