//! The dialog's submission chain and its saved tasks (`DataTransferDialog.vue`, `transferStrategy.ts`).
//!
//! - **Submission** (DTD:183-189, 766-840, 1046-1089, 1426-1485; `TS:46-97`): [`DialogPorts`] gives the
//!   pure [`TransferSubmission`](super::model::TransferSubmission) its prompts. The target unlock runs
//!   first, then the ownership preview and prompt, then one review: the production prompt when the target
//!   database is production (it replaces the confirm, `confirmTransferWithProductionSafety`), else the
//!   rebuild `DangerConfirm` or the start choice prompt. A dismissed prompt, a closed dialog or a changed
//!   form starts nothing. The executed request is the reviewed one.
//! - **Run** (DTD:810-822): the transfer becomes a tracker task (`runner`), the dialog closes and resets.
//! - **Saved tasks** (DTD:913-1035, 1126-1149): Save config, the discard prompt and the load of a task
//!   into the form, awaiting every list in order before the saved snapshot is taken (`TaskLoadTracker`).

use std::rc::Rc;
use std::time::Duration;

use dbx_app::transfer::{TransferOwnershipPreview, TransferRequest};
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::transfer::{TransferContent, TransferOwnershipPolicy};
use futures::future::LocalBoxFuture;
use gpui_kit::{AnyWindowHandle, AsyncApp, Context, WeakEntity, Window};

use super::backend::TransferBackend;
use super::dialog::{DataTransferDialog, DiscardableAction, Side};
use super::library::{next_transfer_task_copy_name, LibraryError, SaveTaskInput, TransferTask, TransferTaskConfig};
use super::library_store::{LibraryOp, LibraryOutcome};
use super::model::{
    config_snapshot, rebuild_confirmation_details, resolve_transfer_strategy, transfer_object_count,
    transfer_review_text, transfer_strategy_label_key, ReviewLabels, SubmissionPorts, TaskLoadToken,
    REBUILD_PREVIEW_UNAVAILABLE,
};
use super::runner::{start_data_transfer_task, OnTransferDone};
use super::side_loader::{LoadEnd, LoadStage, SideLoad};
use crate::i18n::{t, t_args};
use crate::query::guards::{
    check_production_context_guard, ensure_write_access_for_mutation, ContextGuardRequest, GuardDecision,
};
use crate::query::safety::production_context;
use crate::widgets::choice_prompt::{ask_choice, ChoicePrompt, ChoiceTone};
use crate::widgets::danger_confirm::{enqueue_danger_confirm, DangerConfirm, DangerConfirmEvent};
use crate::workspace::title_bar::Toast;

/// `sm:max-w-[420px]` of the start confirm.
pub const START_PROMPT_WIDTH: f32 = 420.;
/// `sm:max-w-[520px]` of the ownership prompt.
pub const OWNERSHIP_PROMPT_WIDTH: f32 = 520.;
/// `sm:max-w-[400px]` of the unsaved-changes prompt.
pub const UNSAVED_PROMPT_WIDTH: f32 = 400.;
/// `toast(message, 5000)` of a failed preview.
const PREVIEW_FAILED_TOAST_MS: u64 = 5_000;
/// `toast(t("transfer.taskSaved"), 2000)`.
const TASK_SAVED_TOAST_MS: u64 = 2_000;

// ---------------------------------------------------------------------------------------------
// The review texts (DTD:1039-1068)
// ---------------------------------------------------------------------------------------------

/// What the confirmations show of one request and its preview.
#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    /// `confirmationSummary`.
    pub summary: String,
    /// `confirmationStrategy`: the translated strategy label.
    pub strategy: String,
    /// `rebuildConfirmationDetails`: empty without a rebuild plan.
    pub details: String,
    /// The text of the production prompt (`reviewText`).
    pub text: String,
}

/// `confirmationSummary`, `confirmationStrategy`, `rebuildConfirmationDetails` and the review text
/// (DTD:1046-1068). `name_of` is `getConnectionName`.
pub fn review(
    request: &TransferRequest,
    preview: &TransferOwnershipPreview,
    name_of: &dyn Fn(&str) -> String,
    translate: &dyn Fn(&str, &[(&str, &str)]) -> String,
) -> Review {
    let source =
        format!("{}.{}.{}", name_of(&request.source_connection_id), request.source_database, request.source_schema);
    let target =
        format!("{}.{}.{}", name_of(&request.target_connection_id), request.target_database, request.target_schema);
    let count = transfer_object_count(request).to_string();
    let summary =
        translate("transfer.startConfirmMessage", &[("source", &source), ("target", &target), ("count", &count)]);
    let strategy = translate(transfer_strategy_label_key(request), &[]);
    let rebuild_summary = preview
        .rebuild
        .as_ref()
        .map(|rebuild| translate("transfer.rebuildSummary", &[("count", &rebuild.tables.len().to_string())]))
        .unwrap_or_default();
    let labels = ReviewLabels {
        summary: summary.clone(),
        strategy: strategy.clone(),
        rebuild_summary,
        missing_targets: translate("transfer.rebuildMissingTargets", &[]),
        target_table_handling: translate("transfer.targetTableHandling", &[]),
    };
    Review {
        details: rebuild_confirmation_details(preview, &labels),
        text: transfer_review_text(request, preview, &labels),
        summary,
        strategy,
    }
}

/// The toast of a failed submission (DTD:800-801): the rebuild without a plan, else the preview error.
pub fn submission_error_text(message: &str, translate: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
    if message == REBUILD_PREVIEW_UNAVAILABLE {
        translate("transfer.rebuildPreviewUnavailable", &[])
    } else {
        translate("transfer.previewFailed", &[("message", message)])
    }
}

// ---------------------------------------------------------------------------------------------
// The ports
// ---------------------------------------------------------------------------------------------

/// What [`TransferSubmission`](super::model::TransferSubmission) asks of the dialog: the unlock, the
/// preview, the prompts and the start. Cheap to clone; every port reads the dialog when it runs, never a
/// value captured at click time, and a dialog that is gone refuses.
#[derive(Clone)]
pub struct DialogPorts {
    dialog: WeakEntity<DataTransferDialog>,
    backend: Rc<dyn TransferBackend>,
    window: AnyWindowHandle,
    cx: AsyncApp,
}

impl DialogPorts {
    pub fn new(
        dialog: WeakEntity<DataTransferDialog>,
        backend: Rc<dyn TransferBackend>,
        window: AnyWindowHandle,
        cx: AsyncApp,
    ) -> Self {
        Self { dialog, backend, window, cx }
    }

    /// `store.getConfig(targetConnectionId)` now. `None` when the dialog is gone; `Some(None)` when the
    /// connection is not in the store.
    fn target_config(&self, request: &TransferRequest) -> Option<Option<ConnectionConfig>> {
        let id = request.target_connection_id.clone();
        self.cx.update(|cx| self.dialog.upgrade().map(|dialog| dialog.read(cx).config(&id).cloned()))
    }
}

impl SubmissionPorts for DialogPorts {
    /// `ensureReadOnlyWriteAccess({ connection, source: t("readOnlyUnlock.sourceTransfer"), treatAsMutation })`
    /// (DTD:184): a read-only target asks to unlock, with no SQL to show.
    fn ensure_writable(&self, request: &TransferRequest) -> LocalBoxFuture<'static, bool> {
        let ports = self.clone();
        let request = request.clone();
        Box::pin(async move {
            let mut cx = ports.cx.clone();
            let Some(config) = ports.target_config(&request) else { return false };
            let Some(config) = config else { return true };
            let source = cx.update(|cx| t(cx, "readOnlyUnlock.sourceTransfer"));
            ensure_write_access_for_mutation(&config, String::new(), &source, &mut cx).await
        })
    }

    fn preview(&self, request: &TransferRequest) -> LocalBoxFuture<'static, Result<TransferOwnershipPreview, String>> {
        self.backend.preview_ownership(request.clone())
    }

    /// The ownership prompt (DTD:824-840, 1457-1485): Cancel, Skip, Confirm.
    fn confirm_ownership(
        &self,
        preview: &TransferOwnershipPreview,
    ) -> LocalBoxFuture<'static, Option<TransferOwnershipPolicy>> {
        let owners = preview.missing_owners.join(", ");
        let target_owner = preview.target_owner.clone();
        let cx = self.cx.clone();
        Box::pin(async move {
            let answer = cx.update(|cx| {
                ask_choice(
                    ChoicePrompt {
                        title: t(cx, "transfer.ownershipTitle"),
                        message: Some(t_args(cx, "transfer.ownershipMessage", &[("owners", &owners)])),
                        notes: vec![
                            t(cx, "transfer.ownershipSkipDetails"),
                            t_args(cx, "transfer.ownershipTargetOwner", &[("owner", &target_owner)]),
                        ],
                        boxed_notes: true,
                        buttons: vec![
                            ("cancel", t(cx, "transfer.cancel"), ChoiceTone::Outline),
                            ("skip", t(cx, "transfer.ownershipSkip"), ChoiceTone::Secondary),
                            ("reassignMissing", t(cx, "transfer.ownershipConfirm"), ChoiceTone::Primary),
                        ],
                        width: OWNERSHIP_PROMPT_WIDTH,
                        backdrop_dismisses: false,
                    },
                    cx,
                )
            });
            match answer.await {
                Ok(Some("skip")) => Some(TransferOwnershipPolicy::Skip),
                Ok(Some("reassignMissing")) => Some(TransferOwnershipPolicy::ReassignMissing),
                _ => None,
            }
        })
    }

    /// `requestTransferConfirmation` (DTD:1063-1081) through `confirmTransferWithProductionSafety`
    /// (`TS:86-97`): a production target database shows only the shared production prompt, with the
    /// review text; otherwise the rebuild `DangerConfirm` or the start prompt.
    fn confirm(&self, request: &TransferRequest, preview: &TransferOwnershipPreview) -> LocalBoxFuture<'static, bool> {
        let ports = self.clone();
        let request = request.clone();
        let preview = preview.clone();
        Box::pin(async move {
            let mut cx = ports.cx.clone();
            let Some(config) = ports.target_config(&request) else { return false };
            let shown = cx.update(|cx| {
                let names: Vec<(String, String)> =
                    ports.dialog.upgrade().map(|dialog| dialog.read(cx).connection_names()).unwrap_or_default();
                let name_of = |id: &str| {
                    names.iter().find(|(known, _)| known == id).map_or_else(|| id.to_string(), |(_, name)| name.clone())
                };
                let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                review(&request, &preview, &name_of, &translate)
            });

            if production_context(config.as_ref(), Some(&request.target_database)).active {
                // `source: t("transfer.title")`; the unlock was asked before (`read_only_source_key: None`), and
                // that step shows no review either way.
                let guard = ContextGuardRequest {
                    config,
                    database: request.target_database.clone(),
                    review_text: shown.text,
                    read_only_source_key: None,
                    production_source_key: "transfer.title",
                    unlock_shows_review: false,
                };
                return check_production_context_guard(guard, &mut cx).await == GuardDecision::Proceed;
            }

            if request.drop_target_before_create {
                // `DangerConfirmDialog` (DTD:1446-1455): the strategy as title, the rebuild plan's SQL.
                let sql = preview.rebuild.as_ref().map(|rebuild| rebuild.sql.clone()).unwrap_or_default();
                let spec = cx.update(|cx| {
                    let mut spec = DangerConfirm::new(sql);
                    spec.title = Some(shown.strategy.clone().into());
                    spec.message = Some(t(cx, "transfer.rebuildDanger"));
                    spec.details = Some(shown.details.clone());
                    spec.confirm_label = Some(t(cx, "transfer.start"));
                    spec.close_on_confirm = false;
                    spec
                });
                let mut ticket = cx.update(|cx| enqueue_danger_confirm(spec, cx));
                let confirmed = matches!(ticket.next().await, Some(DangerConfirmEvent::Confirmed { .. }));
                if confirmed {
                    ticket.close(&mut cx);
                }
                return confirmed;
            }

            // The start confirm (DTD:1426-1444).
            let answer = cx.update(|cx| {
                let handling = format!("{}: {}", t(cx, "transfer.targetTableHandling"), shown.strategy);
                ask_choice(
                    ChoicePrompt {
                        title: t(cx, "transfer.startConfirmTitle"),
                        message: Some(shown.summary.clone().into()),
                        notes: vec![handling.into()],
                        boxed_notes: false,
                        buttons: vec![
                            ("cancel", t(cx, "transfer.cancel"), ChoiceTone::Outline),
                            ("start", t(cx, "transfer.start"), ChoiceTone::Primary),
                        ],
                        width: START_PROMPT_WIDTH,
                        backdrop_dismisses: false,
                    },
                    cx,
                )
            });
            matches!(answer.await, Ok(Some("start")))
        })
    }

    /// `runTransfer(request, request.content !== "dataOnly")` (DTD:188).
    fn execute(&self, request: TransferRequest) {
        let (dialog, window) = (self.dialog.clone(), self.window);
        self.cx.update(|cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = dialog.update(cx, |dialog, cx| dialog.run_transfer(request, window, cx));
            });
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Start, run, save, load
// ---------------------------------------------------------------------------------------------

impl DataTransferDialog {
    /// `requestStartTransfer` (DTD:766-808).
    pub fn request_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.form.can_start() || self.submitting {
            return;
        }
        self.submitting = true;
        let id = uuid::Uuid::new_v4().to_string();
        let request = self.form.build_request(id.clone());
        self.pending_transfer_id = Some(id.clone());
        let submission = self.submission.clone();
        // The token is taken now, not at the spawned task's first poll (a cancel in between counts).
        let token = submission.begin();
        let ports_backend = self.backend.clone();
        let window_handle = window.window_handle();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ports = DialogPorts::new(this.clone(), ports_backend, window_handle, cx.clone());
            let outcome = submission.start_with(token, request, &ports).await;
            let _ = this.update(cx, |dialog, cx| {
                if let Err(message) = &outcome {
                    let text = submission_error_text(message, &|key, args| t_args(cx, key, args).to_string());
                    Toast::show(text.into(), Duration::from_millis(PREVIEW_FAILED_TOAST_MS), cx);
                }
                // `finally`: only the submission still pending clears the flags.
                if dialog.pending_transfer_id.as_deref() == Some(id.as_str()) {
                    dialog.pending_transfer_id = None;
                    dialog.set_submitting(false, cx);
                }
            });
        })
        .detach();
    }

    /// `runTransfer` (DTD:810-822): the tracker task starts, the dialog closes and resets. A transfer
    /// that is not data-only refreshes the target's tree when it ends Done.
    pub(super) fn run_transfer(&mut self, request: TransferRequest, window: &mut Window, cx: &mut Context<Self>) {
        let label = format!("{} \u{2192} {}", request.source_database, request.target_database);
        let refresh = (request.content != TransferContent::DataOnly).then(|| self.on_target_refresh.clone()).flatten();
        let on_done: Option<OnTransferDone> = refresh.map(|refresh| {
            Box::new(move |request: &TransferRequest, cx: &mut gpui_kit::App| refresh(request, cx)) as OnTransferDone
        });
        start_data_transfer_task(request, label, self.backend.clone(), on_done, cx);
        cx.emit(super::dialog::DataTransferEvent::Close);
        self.reset_state(window, cx);
    }

    /// `getConnectionName` data: the id and name of every connection the dialog knows.
    pub(super) fn connection_names(&self) -> Vec<(String, String)> {
        self.configs.iter().map(|config| (config.id.clone(), config.name.clone())).collect()
    }

    // ------------------------------------------------------------------ saved tasks

    /// `saveConfigTask` (DTD:1126-1149): the form into the active task, or a new task named
    /// `newTaskDefault` (counted when taken) whose name is then edited in place.
    pub fn save_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.form.can_save_config() {
            return;
        }
        let Some(store) = self.store.clone() else { return };
        let config = self.form.current_config();
        let (input, is_new) = {
            let library = store.read(cx).library();
            match self.form.active_task_id.as_deref().and_then(|id| library.task(id)) {
                Some(existing) => (
                    SaveTaskInput {
                        id: Some(existing.id.clone()),
                        folder_id: None,
                        name: existing.name.clone(),
                        config,
                    },
                    false,
                ),
                None => {
                    let default_name = t(cx, "transfer.tasks.newTaskDefault").to_string();
                    let root = library.tasks_in(None);
                    let taken_names: std::collections::HashSet<String> =
                        root.iter().map(|task| task.name.clone()).collect();
                    let taken = taken_names.iter().any(|name| name.to_lowercase() == default_name.to_lowercase());
                    let name =
                        if taken { next_transfer_task_copy_name(&default_name, &taken_names) } else { default_name };
                    (SaveTaskInput { id: None, folder_id: None, name, config }, true)
                }
            }
        };
        let saving = store.update(cx, |store, cx| store.mutate(LibraryOp::SaveTask(input), cx));
        cx.spawn_in(window, async move |this, cx| {
            let outcome = saving.await;
            let _ = this.update_in(cx, |dialog, window, cx| match outcome {
                Ok(LibraryOutcome::Task(task)) => {
                    if is_new {
                        dialog.form.active_task_id = Some(task.id.clone());
                        dialog.sync(cx);
                        if let Some(tree) = dialog.tree.clone() {
                            tree.update(cx, |tree, cx| tree.start_rename_task(&task.id, window, cx));
                        }
                    }
                    dialog.form.saved_snapshot = config_snapshot(&dialog.form.current_config());
                    dialog.sync(cx);
                    Toast::show(t(cx, "transfer.taskSaved"), Duration::from_millis(TASK_SAVED_TOAST_MS), cx);
                }
                Ok(_) => {}
                Err(error) => {
                    let message = match &error {
                        LibraryError::NameConflict(name) => {
                            t_args(cx, "transfer.tasks.nameConflict", &[("name", name)]).to_string()
                        }
                        other => other.to_string(),
                    };
                    Toast::show(
                        t_args(cx, "transfer.tasks.saveFailed", &[("message", &message)]),
                        Duration::from_millis(PREVIEW_FAILED_TOAST_MS),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    /// `requestDiscardableAction` (DTD:1001-1015): runs at once, or after the unsaved-changes prompt.
    pub(super) fn request_discardable_action(
        &mut self,
        action: DiscardableAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.form.needs_discard_confirm() {
            self.run_discardable(action, window, cx);
            return;
        }
        let answer = ask_choice(
            ChoicePrompt {
                title: t(cx, "transfer.unsavedTitle"),
                message: Some(t(cx, "transfer.unsavedMessage")),
                notes: Vec::new(),
                boxed_notes: false,
                buttons: vec![
                    ("cancel", t(cx, "transfer.cancel"), ChoiceTone::Outline),
                    ("discard", t(cx, "transfer.unsavedDiscard"), ChoiceTone::Destructive),
                ],
                width: UNSAVED_PROMPT_WIDTH,
                backdrop_dismisses: false,
            },
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if matches!(answer.await, Ok(Some("discard"))) {
                let _ = this.update_in(cx, |dialog, window, cx| dialog.run_discardable(action, window, cx));
            }
        })
        .detach();
    }

    fn run_discardable(&mut self, action: DiscardableAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            DiscardableAction::Open(task) => self.load_task(*task, window, cx),
            DiscardableAction::Blank => self.reset_state(window, cx),
        }
    }

    /// `loadTaskIntoForm` (DTD:913-998): the saved config into the form, then the catalogs, databases,
    /// schemas and objects of the source and the target, each awaited in turn. Another task opened, a swap
    /// or a reset meanwhile abandons it (`TaskLoadTracker`); the saved snapshot is taken last, so a task
    /// whose objects vanished from the source is not dirty.
    pub fn load_task(&mut self, task: TransferTask, window: &mut Window, cx: &mut Context<Self>) {
        // `resetState(false)` after `begin`: here the reset cancels first and the new load begins after.
        self.reset_state(window, cx);
        let token = self.task_load.begin(&task.id);
        let config = task.config.clone();
        self.form.active_task_id = Some(task.id.clone());
        self.form.content = config.content;
        self.form.selected_strategy =
            resolve_transfer_strategy(Some(config.mode.clone()), config.drop_target_before_create);
        self.form.name_case = config.target_table_name_case.clone();
        self.form.quote_target_column_names = config.quote_target_column_names;
        self.form.batch_size = config.batch_size;
        self.form.pending_objects = if config.objects.0.is_empty() { None } else { Some(config.objects.0.clone()) };
        self.sync_batch_input(window, cx);
        self.sync_widgets(cx);
        cx.spawn(async move |this, cx| Self::run_task_load(this, cx, token, config).await).detach();
    }

    async fn run_task_load(
        this: WeakEntity<Self>,
        cx: &mut AsyncApp,
        token: TaskLoadToken,
        config: TransferTaskConfig,
    ) {
        let source = SideSpec {
            connection_id: config.source_connection_id.clone(),
            catalog: config.source_catalog.clone(),
            database: config.source_database.clone(),
            schema: config.source_schema.clone(),
        };
        if !Self::load_side(&this, cx, &token, Side::Source, &source).await {
            return;
        }
        // The objects: the pending selection is applied against the list (DTD:960).
        let loading =
            this.update(cx, |dialog, cx| dialog.task_is_current(&token).then(|| dialog.load_objects_task(cx)));
        let Ok(Some(loading)) = loading else { return };
        loading.await;
        if !this.update(cx, |dialog, _| dialog.task_is_current(&token)).unwrap_or(false) {
            return;
        }
        let target = SideSpec {
            connection_id: config.target_connection_id.clone(),
            catalog: config.target_catalog.clone(),
            database: config.target_database.clone(),
            schema: config.target_schema.clone(),
        };
        if !Self::load_side(&this, cx, &token, Side::Target, &target).await {
            return;
        }
        // `savedConfigSnapshot.value = configSnapshot(currentConfig())` (DTD:997).
        let _ = this.update(cx, |dialog, cx| {
            if dialog.task_is_current(&token) {
                dialog.form.saved_snapshot = config_snapshot(&dialog.form.current_config());
                dialog.sync(cx);
                cx.notify();
            }
        });
    }

    pub(super) fn task_is_current(&self, token: &TaskLoadToken) -> bool {
        self.task_load.is_current(token, self.form.active_task_id.as_deref())
    }

    /// One side of `loadTaskIntoForm` (DTD:926-957, 963-994): the side is claimed, then the shared loader
    /// (`side_loader`) runs the catalogs, databases and schema. `false`: the load is stale or the
    /// dialog is gone.
    async fn load_side(
        this: &WeakEntity<Self>,
        cx: &mut AsyncApp,
        token: &TaskLoadToken,
        side: Side,
        spec: &SideSpec,
    ) -> bool {
        let id = spec.connection_id.clone();
        // The side is claimed: every earlier loader of it is stale from here.
        let claimed = this.update(cx, |dialog, cx| {
            if !dialog.task_is_current(token) {
                return None;
            }
            let generation = dialog.bump(side);
            dialog.assign_connection(side, &id);
            if side == Side::Source {
                dialog.push_groups(cx);
            }
            dialog.sync(cx);
            Some(generation)
        });
        let Ok(Some(generation)) = claimed else { return false };
        let load = SideLoad {
            catalog: spec.catalog.clone(),
            database: Some(spec.database.clone()),
            schema: spec.schema.clone(),
            saved: true,
        };
        Self::load_side_chain(this, cx, side, generation, LoadStage::Catalogs, load, Some(token)).await
            != LoadEnd::Stale
    }
}

/// What a saved side asks of the load (`TransferTaskConfig`'s `source*` or `target*` fields).
struct SideSpec {
    connection_id: String,
    catalog: Option<String>,
    database: String,
    schema: Option<String>,
}

#[cfg(test)]
#[path = "submit_tests.rs"]
mod tests;
