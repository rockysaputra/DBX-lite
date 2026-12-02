//! The submission chain (`TransferSubmission` over [`DialogPorts`]), the run hand-off and the saved-task
//! save and load, over a scripted backend. The prompts are the real ones, answered by clicking them; the
//! futures complete through `run_until_parked` because the scripted backend answers on the foreground.

use std::cell::RefCell;
use std::rc::Rc;

use dbx_app::transfer::TransferStatus;
use dbx_core::transfer::{TransferMode, TransferObjectKind, TransferRebuildPreview, TransferRebuildPreviewTable};
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::connection_dialog::modal_queue::test_support::{click, window};
use crate::connection_dialog::modal_queue::{active_view, has_active};
use crate::data_transfer::dialog::{DataTransferEvent, TransferPrefill};
use crate::data_transfer::library_store::TransferTaskStore;
use crate::data_transfer::model::TransferStrategy;
use crate::data_transfer::task_tree::{ItemKind, TreeAction};
use crate::data_transfer::test_support::*;
use crate::i18n::I18n;
use crate::sidebar::layout::SidebarLayout;
use crate::tasks::TaskTrackerView;
use crate::widgets::danger_confirm::DangerConfirmDialog;

struct Rig {
    cx: VisualTestContext,
    backend: Rc<ScriptedBackend>,
    dialog: Entity<DataTransferDialog>,
    events: Rc<RefCell<Vec<DataTransferEvent>>>,
    store: Entity<TransferTaskStore>,
    tracker: Entity<TaskTrackerView>,
}

fn rig_with(cx: &mut TestAppContext, configs: Vec<ConnectionConfig>) -> Rig {
    let mut cx = window(cx);
    cx.update(|window, cx| {
        window.activate_window();
        crate::tasks::install(cx);
    });
    let store = cx.update(|_, cx| install_store(cx));
    let tracker = cx.update(|_, cx| crate::tasks::tracker(cx).expect("installed"));
    let backend = Rc::new(ScriptedBackend::default());
    let shared: Rc<dyn TransferBackend> = backend.clone();
    let dialog = cx.update(|window, cx| {
        cx.new(|cx| {
            DataTransferDialog::new(configs, SidebarLayout::default(), TransferPrefill::default(), shared, window, cx)
        })
    });
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &DataTransferEvent, _| sink.borrow_mut().push(event.clone())).detach()
    });
    cx.run_until_parked();
    Rig { cx, backend, dialog, events, store, tracker }
}

/// Two postgres connections, `src` and `dst`.
fn rig(cx: &mut TestAppContext) -> Rig {
    rig_with(cx, vec![conn("src", "postgres"), conn("dst", "postgres")])
}

impl Rig {
    fn act<R>(
        &mut self,
        f: impl FnOnce(&mut DataTransferDialog, &mut Window, &mut Context<DataTransferDialog>) -> R,
    ) -> R {
        let dialog = self.dialog.clone();
        let result = self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| f(dialog, window, cx)));
        self.cx.run_until_parked();
        result
    }

    fn read<R>(&mut self, f: impl FnOnce(&DataTransferDialog, &gpui_kit::App) -> R) -> R {
        let dialog = self.dialog.clone();
        self.cx.update(|_, cx| f(dialog.read(cx), cx))
    }

    /// The form of a transfer `src.shop.public` to `dst.warehouse.public` selecting `orders`.
    fn ready(&mut self) {
        self.act(|dialog, _, cx| {
            let form = dialog.form_mut();
            form.source = side("src", "postgres", "shop", "public");
            form.target = side("dst", "postgres", "warehouse", "public");
            form.object_groups = vec![(TransferObjectKind::Table, vec!["orders".into(), "items".into()])];
            form.selected = vec![(TransferObjectKind::Table, vec!["orders".into()])];
            dialog.sync_widgets(cx);
        });
    }

    fn start(&mut self) {
        self.act(|dialog, window, cx| dialog.request_start(window, cx));
    }

    fn prompt_open(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx)).map(|message| message.to_string())
    }

    fn text(&mut self, key: &str) -> String {
        self.cx.update(|_, cx| t(cx, key).to_string())
    }

    fn active_task_id(&mut self) -> Option<String> {
        self.read(|dialog, _| dialog.form().active_task_id.clone())
    }

    fn task_count(&mut self) -> usize {
        let tracker = self.tracker.clone();
        self.cx.update(|_, cx| tracker.read(cx).model.tasks().len())
    }

    fn library_tasks(&mut self) -> Vec<TransferTask> {
        let store = self.store.clone();
        self.cx.update(|_, cx| store.read(cx).library().tasks.clone())
    }
}

fn rebuild_plan() -> TransferOwnershipPreview {
    TransferOwnershipPreview {
        missing_owners: Vec::new(),
        target_owner: String::new(),
        rebuild: Some(TransferRebuildPreview {
            sql: "ALTER TABLE orders RENAME TO orders_bak;".into(),
            tables: vec![TransferRebuildPreviewTable {
                source_table: "orders".into(),
                target_table: "orders".into(),
                backup_table: None,
            }],
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// Submission (Review Focus 4)
// ---------------------------------------------------------------------------------------------

/// A read-only target that is not unlocked asks first; refusing it previews and starts nothing.
#[gpui_kit::test]
fn refused_target_unlock_previews_nothing(cx: &mut TestAppContext) {
    let mut r = rig_with(cx, vec![conn("src", "postgres"), conn_with("dst", "postgres", json!({ "read_only": true }))]);
    r.ready();
    r.start();
    assert!(r.prompt_open("danger-confirm-cancel"), "the unlock prompt is asked");
    assert!(r.read(|dialog, _| dialog.is_submitting()));
    click(&mut r.cx, "danger-confirm-cancel");
    assert_eq!(r.backend.preview_count(), 0, "a refused unlock previews nothing");
    assert_eq!(r.backend.start_count(), 0);
    assert!(!r.read(|dialog, _| dialog.is_submitting()), "the finally clears isSubmitting");
}

/// Data-only needs no ownership preview: the start confirm runs, and the request is the reviewed one.
#[gpui_kit::test]
fn data_only_start_confirm_executes_without_preview(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    r.act(|dialog, _, cx| dialog.set_content(TransferContent::DataOnly, cx));
    r.start();
    assert_eq!(r.backend.preview_count(), 0, "data-only skips the preview");
    assert!(r.prompt_open("choice-start"));
    assert!(!r.prompt_open("danger-confirm"), "the ordinary confirm is not the production prompt");
    assert_eq!(r.backend.start_count(), 0, "nothing starts before the confirm");
    click(&mut r.cx, "choice-start");
    assert_eq!(r.backend.start_count(), 1);
    let started = r.backend.starts.borrow()[0].clone();
    assert!(!started.create_table && started.content == TransferContent::DataOnly);
    assert!(!started.drop_target_confirmed, "only a rebuild carries the confirmation");
    assert_eq!(started.tables, vec!["orders".to_string()]);
}

/// Skip re-previews with the skip policy, and the executed request carries it.
#[gpui_kit::test]
fn ownership_prompt_skip_re_previews_with_skip_policy(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    r.backend.answer_preview(Ok(TransferOwnershipPreview {
        missing_owners: vec!["bob".into(), "eve".into()],
        target_owner: "alice".into(),
        rebuild: None,
    }));
    r.backend.answer_preview(Ok(no_owners()));
    r.start();
    assert!(r.prompt_open("choice-skip"), "the ownership prompt has Cancel, Skip and Confirm");
    assert!(r.prompt_open("choice-reassignMissing"));
    let message = r.text("transfer.ownershipTitle");
    assert!(message.len() > 2);
    click(&mut r.cx, "choice-skip");
    assert_eq!(r.backend.preview_count(), 2, "the policy changed, so the preview is asked again");
    assert!(matches!(r.backend.previews.borrow()[0].ownership_policy, TransferOwnershipPolicy::Preserve));
    assert!(matches!(r.backend.previews.borrow()[1].ownership_policy, TransferOwnershipPolicy::Skip));
    assert!(r.prompt_open("choice-start"), "then the start confirm");
    click(&mut r.cx, "choice-start");
    assert_eq!(r.backend.start_count(), 1);
    assert!(matches!(r.backend.starts.borrow()[0].ownership_policy, TransferOwnershipPolicy::Skip));
}

#[gpui_kit::test]
fn ownership_cancel_starts_nothing(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    r.backend.answer_preview(Ok(TransferOwnershipPreview {
        missing_owners: vec!["bob".into()],
        target_owner: "alice".into(),
        rebuild: None,
    }));
    r.start();
    click(&mut r.cx, "choice-cancel");
    assert_eq!(r.backend.preview_count(), 1, "no second preview");
    assert_eq!(r.backend.start_count(), 0);
    assert!(!r.prompt_open("choice-start"), "no start confirm after a cancelled ownership prompt");
    assert!(!r.read(|dialog, _| dialog.is_submitting()));
}

/// The rebuild confirm is the `DangerConfirm` with the plan's SQL and the details, not the start prompt.
#[gpui_kit::test]
fn rebuild_shows_danger_confirm_with_plan_sql_and_details(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    r.act(|dialog, _, cx| dialog.set_strategy(TransferStrategy::Rebuild, cx));
    r.backend.answer_preview(Ok(rebuild_plan()));
    r.start();
    assert!(!r.prompt_open("choice-start"), "a rebuild is not the plain start confirm");
    assert!(r.prompt_open("danger-confirm"));
    let dialog = r.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx)).expect("a danger confirm is open");
    let (title, message, details, confirm, preview) = r.cx.update(|_, cx| {
        let dialog = dialog.read(cx);
        (
            dialog.title_text(cx).to_string(),
            dialog.message_text(cx).to_string(),
            dialog.details_text().map(str::to_string),
            dialog.confirm_text(cx).to_string(),
            dialog.preview().head.clone(),
        )
    });
    let i18n = r.cx.update(|_, cx| cx.global::<I18n>().clone());
    let translate = |key: &str, args: &[(&str, &str)]| i18n.translate(key, args);
    let request = r.backend.previews.borrow()[0].clone();
    let expected = review(&request, &rebuild_plan(), &|id| id.to_string(), &translate);
    assert_eq!(title, i18n.translate("transfer.modeRebuild", &[]), "the strategy is the title");
    assert_eq!(message, i18n.translate("transfer.rebuildDanger", &[]));
    assert_eq!(confirm, i18n.translate("transfer.start", &[]));
    let details = details.expect("details");
    assert_eq!(details, expected.details);
    assert!(details.contains(&i18n.translate("transfer.rebuildSummary", &[("count", "1")])));
    assert!(details.contains(&i18n.translate("transfer.rebuildMissingTargets", &[])), "a table without a backup");
    assert_eq!(preview, "ALTER TABLE orders RENAME TO orders_bak;");
    assert_eq!(r.backend.start_count(), 0);

    click(&mut r.cx, "danger-confirm-confirm");
    assert_eq!(r.backend.start_count(), 1);
    let started = r.backend.starts.borrow()[0].clone();
    assert!(started.drop_target_before_create && started.drop_target_confirmed, "the rebuild is confirmed");
    assert!(matches!(started.mode, TransferMode::Append));
}

/// `TS:86-97`: a production target database shows only the production prompt, with the review text.
#[gpui_kit::test]
fn production_target_shows_only_production_prompt(cx: &mut TestAppContext) {
    let mut r = rig_with(
        cx,
        vec![conn("src", "postgres"), conn_with("dst", "postgres", json!({ "production_databases": ["warehouse"] }))],
    );
    r.ready();
    r.start();
    assert_eq!(r.backend.preview_count(), 1);
    assert!(r.prompt_open("danger-confirm"), "the production prompt");
    assert!(!r.prompt_open("choice-prompt"), "and no start confirm");
    let dialog = r.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx)).expect("a danger confirm is open");
    let (title, details, sql) = r.cx.update(|_, cx| {
        let dialog = dialog.read(cx);
        (dialog.title_text(cx).to_string(), dialog.details_text().map(str::to_string), dialog.preview().head.clone())
    });
    assert_eq!(title, r.text("production.confirmTitle"));
    let details = details.expect("details");
    assert!(details.contains("warehouse") && details.contains(&r.text("transfer.title")), "{details}");
    // The review text: the summary, the handling line and the object names.
    assert!(sql.contains(": ") && sql.contains("dst.warehouse.public"), "{sql}");
    // The modal queue frees the slot when the dialog entity is released, so hold no handle past Esc.
    drop(dialog);

    // Esc starts nothing.
    r.cx.simulate_keystrokes("escape");
    r.cx.run_until_parked();
    assert_eq!(r.backend.start_count(), 0);
    assert!(!r.prompt_open("danger-confirm") && !r.prompt_open("choice-prompt"));
    assert!(!r.read(|dialog, _| dialog.is_submitting()));

    // Confirming it starts the transfer, still without the start confirm.
    r.start();
    assert!(r.prompt_open("danger-confirm") && !r.prompt_open("choice-prompt"));
    click(&mut r.cx, "danger-confirm-confirm");
    assert_eq!(r.backend.start_count(), 1);
    assert!(!has_active_prompt(&mut r));
}

fn has_active_prompt(r: &mut Rig) -> bool {
    r.cx.update(|_, cx| has_active(cx))
}

/// `TRANSFER_REBUILD_PREVIEW_UNAVAILABLE`: a rebuild whose preview has no plan never runs.
#[gpui_kit::test]
fn missing_rebuild_plan_toasts_rebuild_unavailable(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    r.act(|dialog, _, cx| dialog.set_strategy(TransferStrategy::Rebuild, cx));
    r.backend.answer_preview(Ok(no_owners()));
    r.start();
    assert_eq!(r.toast(), Some(r.text("transfer.rebuildPreviewUnavailable")));
    assert_eq!(r.backend.start_count(), 0);
    assert!(!has_active_prompt(&mut r), "no prompt");
    assert!(!r.read(|dialog, _| dialog.is_submitting()));
}

#[gpui_kit::test]
fn preview_error_toasts_preview_failed(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    r.backend.answer_preview(Err("connection refused".into()));
    r.start();
    assert_eq!(r.toast().as_deref(), Some("Could not prepare the transfer: connection refused"));
    assert_eq!(r.backend.start_count(), 0);
    assert!(!r.read(|dialog, _| dialog.is_submitting()));
}

/// Closing the dialog (its Cancel cancels the submission) while the preview is in flight starts nothing.
#[gpui_kit::test]
fn closing_dialog_during_preview_starts_nothing(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    let gate = r.backend.hold_preview();
    r.start();
    assert_eq!(r.backend.preview_count(), 1);
    assert!(r.read(|dialog, _| dialog.is_submitting()));
    r.act(|dialog, _, cx| dialog.cancel_pending_transfer(cx));
    assert!(!r.read(|dialog, _| dialog.is_submitting()), "cancel clears isSubmitting");
    let _ = gate.send(Ok(no_owners()));
    r.cx.run_until_parked();
    assert!(!has_active_prompt(&mut r), "the late preview opens no prompt");
    assert_eq!(r.backend.start_count(), 0);
    assert_eq!(r.task_count(), 0, "no tracker task");
}

/// The Esc and layer close never call `cancel_pending_transfer`: releasing the last handle (`Drop`)
/// must cancel the submission, and the Cancel button's pair must too.
#[gpui_kit::test]
fn released_dialog_during_preview_starts_nothing(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    let gate = r.backend.hold_preview();
    r.start();
    assert_eq!(r.backend.preview_count(), 1);
    drop(r.dialog);
    r.cx.run_until_parked();
    let _ = gate.send(Ok(no_owners()));
    r.cx.run_until_parked();
    assert!(!r.cx.update(|_, cx| has_active(cx)), "no prompt over a closed dialog");
    assert_eq!(r.backend.start_count(), 0);
    let tracker = r.tracker.clone();
    assert_eq!(r.cx.update(|_, cx| tracker.read(cx).model.tasks().len()), 0, "no tracker task");
}

/// (f): a cancel in the same update as `request_start`, before the spawned task's first poll.
#[gpui_kit::test]
fn cancel_before_first_poll_previews_nothing(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    r.act(|dialog, window, cx| {
        dialog.request_start(window, cx);
        dialog.cancel_pending_transfer(cx);
    });
    assert_eq!(r.backend.preview_count(), 0);
    assert_eq!(r.backend.start_count(), 0);
    assert!(!has_active_prompt(&mut r));
}

/// DTD:893: `currentConfig()` holds the batch size, so changing it cancels a pending submission.
#[gpui_kit::test]
fn changing_batch_size_cancels_a_pending_submission(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    let gate = r.backend.hold_preview();
    r.start();
    r.act(|dialog, _, cx| dialog.set_batch_text("100", cx));
    assert!(!r.read(|dialog, _| dialog.is_submitting()));
    let _ = gate.send(Ok(no_owners()));
    r.cx.run_until_parked();
    assert!(!has_active_prompt(&mut r));
    assert_eq!(r.backend.start_count(), 0);
}

/// DTD:893: so does `quoteTargetColumnNames`.
#[gpui_kit::test]
fn toggling_quote_option_cancels_a_pending_submission(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    let gate = r.backend.hold_preview();
    r.start();
    r.act(|dialog, _, cx| dialog.set_quote_target_column_names(false, cx));
    assert!(!r.read(|dialog, _| dialog.is_submitting()));
    let _ = gate.send(Ok(no_owners()));
    r.cx.run_until_parked();
    assert!(!has_active_prompt(&mut r));
    assert_eq!(r.backend.start_count(), 0);
}

/// DTD:893: a form change while the preview runs invalidates it too.
#[gpui_kit::test]
fn changing_the_form_cancels_a_pending_submission(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    let gate = r.backend.hold_preview();
    r.start();
    r.act(|dialog, _, cx| dialog.set_name_case(dbx_core::transfer::TransferTableNameCase::Lower, cx));
    assert!(!r.read(|dialog, _| dialog.is_submitting()));
    let _ = gate.send(Ok(no_owners()));
    r.cx.run_until_parked();
    assert!(!has_active_prompt(&mut r));
    assert_eq!(r.backend.start_count(), 0);
}

/// `runTransfer`: the tracker task starts, the dialog closes and the form resets.
#[gpui_kit::test]
fn start_closes_dialog_and_resets_form(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    r.start();
    click(&mut r.cx, "choice-start");
    assert_eq!(r.backend.start_count(), 1);
    assert_eq!(r.events.borrow().last(), Some(&DataTransferEvent::Close));
    assert!(r.read(|dialog, _| dialog.form().source.connection_id.is_empty() && dialog.form().selected.is_empty()));
    assert!(!r.read(|dialog, _| dialog.is_submitting()));
    let tracker = r.tracker.clone();
    let task = r.cx.update(|_, cx| tracker.read(cx).model.tasks().first().cloned()).expect("the tracker task");
    assert_eq!(task.label, "shop \u{2192} warehouse");
    assert_eq!(task.kind, crate::tasks::model::TaskKind::DataTransfer);
}

/// `done_refreshes_target_tree_once` from the dialog's side: the hook runs for a transfer with structure.
#[gpui_kit::test]
fn done_refreshes_the_target_tree_through_the_dialog_hook(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let refreshed = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = refreshed.clone();
    r.act(|dialog, _, _| {
        dialog.set_on_target_refresh(Rc::new(move |request, _| sink.borrow_mut().push(request.target_database.clone())))
    });
    r.ready();
    r.start();
    click(&mut r.cx, "choice-start");
    let id = r.backend.starts.borrow()[0].transfer_id.clone();
    r.backend.push(progress(&id, TransferStatus::Done, true));
    r.cx.run_until_parked();
    assert_eq!(refreshed.borrow().as_slice(), ["warehouse".to_string()]);
}

/// `shouldRefreshTargetTree = request.content !== "dataOnly"` (DTD:188): a data-only Done refreshes nothing.
#[gpui_kit::test]
fn data_only_done_does_not_refresh(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let refreshed = Rc::new(RefCell::new(0usize));
    let sink = refreshed.clone();
    r.act(|dialog, _, _| dialog.set_on_target_refresh(Rc::new(move |_, _| *sink.borrow_mut() += 1)));
    r.ready();
    r.act(|dialog, _, cx| dialog.set_content(TransferContent::DataOnly, cx));
    r.start();
    click(&mut r.cx, "choice-start");
    let id = r.backend.starts.borrow()[0].transfer_id.clone();
    r.backend.push(progress(&id, TransferStatus::Done, true));
    r.cx.run_until_parked();
    assert_eq!(*refreshed.borrow(), 0);
    let tracker = r.tracker.clone();
    let status = r.cx.update(|_, cx| tracker.read(cx).model.task(&id).map(|task| task.status));
    assert_eq!(status, Some(crate::tasks::model::TaskStatus::Done));
}

#[test]
fn review_texts_follow_the_vue_templates() {
    let translate = |key: &str, args: &[(&str, &str)]| {
        let rest: Vec<String> = args.iter().map(|(name, value)| format!("{name}={value}")).collect();
        format!("{key}({})", rest.join(","))
    };
    let request = request("t", &["orders", "items"]);
    let shown = review(&request, &no_owners(), &|id| format!("[{id}]"), &translate);
    assert_eq!(
        shown.summary,
        "transfer.startConfirmMessage(source=[src].shop.public,target=[dst].warehouse.public,count=2)"
    );
    assert_eq!(shown.strategy, "transfer.modeAppend()");
    assert!(shown.details.is_empty(), "no details without a rebuild plan");
    assert_eq!(
        shown.text,
        format!("{}\ntransfer.targetTableHandling(): transfer.modeAppend()", shown.summary),
        "the summary, the handling line, then each selection's names"
    );
    assert_eq!(submission_error_text(REBUILD_PREVIEW_UNAVAILABLE, &translate), "transfer.rebuildPreviewUnavailable()");
    assert_eq!(submission_error_text("boom", &translate), "transfer.previewFailed(message=boom)");
}

// ---------------------------------------------------------------------------------------------
// Saved tasks: save, discard, load
// ---------------------------------------------------------------------------------------------

fn script_loads(r: &Rig) {
    r.backend.set_databases("src", &["shop", "other"]);
    r.backend.set_schemas("src", "shop", &["public"]);
    r.backend.set_schemas("src", "other", &["public"]);
    r.backend.set_tables("src", "shop", "public", &["orders", "items"]);
    r.backend.set_tables("src", "other", "public", &["ledger"]);
    r.backend.set_databases("dst", &["warehouse"]);
    r.backend.set_schemas("dst", "warehouse", &["public"]);
}

#[gpui_kit::test]
fn save_as_new_task_names_default_then_starts_rename(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    r.ready();
    assert!(r.read(|dialog, _| dialog.save_enabled()));
    r.act(|dialog, window, cx| dialog.save_config(window, cx));
    let tasks = r.library_tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].name, "New transfer task");
    assert_eq!(tasks[0].config.source_database, "shop");
    assert_eq!(r.active_task_id(), Some(tasks[0].id.clone()), "the dialog follows the new task");
    let tree = r.read(|dialog, _| dialog.tree.clone()).expect("the tree");
    let renaming = r.cx.update(|_, cx| tree.read(cx).renaming().cloned());
    assert_eq!(renaming, Some((ItemKind::Task, tasks[0].id.clone())), "its name is edited in place");
    assert!(!r.read(|dialog, _| dialog.form().is_dirty()), "the snapshot is the saved config");
    assert_eq!(r.toast(), Some(r.text("transfer.taskSaved")));

    // A second new task takes the next free copy name.
    r.act(|dialog, window, cx| dialog.reset_state(window, cx));
    r.ready();
    r.act(|dialog, window, cx| dialog.save_config(window, cx));
    let mut names: Vec<String> = r.library_tasks().into_iter().map(|task| task.name).collect();
    names.sort();
    assert_eq!(names, ["New transfer task", "New transfer task_copy1"]);
}

#[gpui_kit::test]
fn save_existing_task_keeps_folder_and_updates_snapshot(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    let folder = match mutate(&mut r.cx, &r.store, LibraryOp::CreateFolder { name: "Nightly".into(), parent: None }) {
        LibraryOutcome::Folder(folder) => folder,
        other => panic!("{other:?}"),
    };
    let store = r.store.clone();
    let task = seed_task(&mut r.cx, &store, "Orders sync", Some(&folder.id), task_config(&["orders"]));
    r.ready();
    r.act(|dialog, _, cx| {
        dialog.form_mut().active_task_id = Some(task.id.clone());
        dialog.form_mut().saved_snapshot = config_snapshot(&dialog.form().current_config());
        dialog.sync_widgets(cx);
    });
    assert!(!r.read(|dialog, _| dialog.form().is_dirty()));
    r.act(|dialog, _, cx| {
        dialog.form_mut().batch_size = 500;
        dialog.sync_widgets(cx);
    });
    assert!(r.read(|dialog, _| dialog.form().is_dirty()), "a changed option is unsaved");
    r.act(|dialog, window, cx| dialog.save_config(window, cx));
    let tasks = r.library_tasks();
    assert_eq!(tasks.len(), 1, "saved in place, not duplicated");
    assert_eq!(tasks[0].folder_id.as_deref(), Some(folder.id.as_str()), "the folder is kept");
    assert_eq!(tasks[0].name, "Orders sync");
    assert_eq!(tasks[0].config.batch_size, 500);
    assert!(!r.read(|dialog, _| dialog.form().is_dirty()), "the snapshot moved with the save");
}

#[gpui_kit::test]
fn opening_dirty_form_asks_to_discard(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    script_loads(&r);
    let store = r.store.clone();
    let task = seed_task(&mut r.cx, &store, "Orders sync", None, task_config(&["orders"]));
    // An unsaved form with content needs the confirm.
    r.ready();
    let tree = r.read(|dialog, _| dialog.tree.clone()).expect("the tree");
    let open = |r: &mut Rig| {
        let (tree, id) = (tree.clone(), task.id.clone());
        r.cx.update(|window, cx| tree.update(cx, |tree, cx| tree.run_action(TreeAction::OpenTask(id), window, cx)));
        r.cx.run_until_parked();
    };
    open(&mut r);
    assert!(r.prompt_open("choice-discard"), "Discard / Cancel");
    assert_eq!(r.active_task_id(), None, "nothing loaded before the answer");
    click(&mut r.cx, "choice-cancel");
    assert_eq!(r.active_task_id(), None);
    assert_eq!(r.read(|dialog, _| dialog.form().source.connection_id.clone()), "src", "the form is kept");

    open(&mut r);
    click(&mut r.cx, "choice-discard");
    assert_eq!(r.active_task_id(), Some(task.id.clone()));
    assert_eq!(r.read(|dialog, _| dialog.form().source.database_name()), "shop");
    assert!(!r.read(|dialog, _| dialog.form().is_dirty()), "a freshly loaded task is clean");
}

/// `TaskLoadTracker`: the load of task A answers after task B opened, and changes nothing.
#[gpui_kit::test]
fn stale_task_load_is_abandoned_when_another_task_opens(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    script_loads(&r);
    let store = r.store.clone();
    let mut other = task_config(&["ledger"]);
    other.source_database = "other".into();
    let a = seed_task(&mut r.cx, &store, "A", None, other);
    let b = seed_task(&mut r.cx, &store, "B", None, task_config(&["orders"]));
    let gate = r.backend.hold_databases("src");
    r.act(|dialog, window, cx| dialog.load_task(a.clone(), window, cx));
    assert_eq!(r.active_task_id(), Some(a.id.clone()));
    r.act(|dialog, window, cx| dialog.load_task(b.clone(), window, cx));
    assert_eq!(r.active_task_id(), Some(b.id.clone()));
    assert_eq!(r.read(|dialog, _| dialog.form().source.database_name()), "shop", "task B is loaded");
    let _ = gate.send(Ok(vec!["other".into()]));
    r.cx.run_until_parked();
    assert_eq!(r.read(|dialog, _| dialog.form().source.database_name()), "shop", "task A's answer is dropped");
    assert_eq!(
        r.read(|dialog, _| dialog.form().source.databases.clone()),
        vec!["shop".to_string(), "other".to_string()]
    );
    assert_eq!(r.active_task_id(), Some(b.id.clone()));
    assert!(!r.read(|dialog, _| dialog.form().is_dirty()));
}

/// `applyPendingObjectSelection`: a saved object the source lost is dropped, and the load is not dirty.
#[gpui_kit::test]
fn loaded_task_drops_objects_missing_from_source(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    script_loads(&r);
    let store = r.store.clone();
    let task = seed_task(&mut r.cx, &store, "Orders sync", None, task_config(&["orders", "ghost"]));
    r.act(|dialog, window, cx| dialog.load_task(task.clone(), window, cx));
    let selected = r.read(|dialog, _| dialog.form().selected_tables());
    assert_eq!(selected, vec!["orders".to_string()], "ghost is gone from the source");
    assert_eq!(r.read(|dialog, _| dialog.form().target.database_name()), "warehouse");
    assert_eq!(r.read(|dialog, _| dialog.form().target.schema.clone()), "public");
    assert!(!r.read(|dialog, _| dialog.form().is_dirty()), "the snapshot is taken after the objects load");
    assert_eq!(r.read(|dialog, _| dialog.form().content), TransferContent::StructureAndData);
}

/// The tree clears the selection when the active task is deleted, and the dialog resets.
#[gpui_kit::test]
fn deleting_active_task_resets_form(cx: &mut TestAppContext) {
    let mut r = rig(cx);
    script_loads(&r);
    let store = r.store.clone();
    let task = seed_task(&mut r.cx, &store, "Orders sync", None, task_config(&["orders"]));
    r.act(|dialog, window, cx| dialog.load_task(task.clone(), window, cx));
    assert_eq!(r.active_task_id(), Some(task.id.clone()));
    let tree = r.read(|dialog, _| dialog.tree.clone()).expect("the tree");
    let id = task.id.clone();
    r.cx.update(|window, cx| tree.update(cx, |tree, cx| tree.run_action(TreeAction::DeleteTask(id), window, cx)));
    r.cx.run_until_parked();
    assert!(r.prompt_open("choice-confirm"), "the delete confirm");
    click(&mut r.cx, "choice-confirm");
    assert!(r.library_tasks().is_empty());
    assert_eq!(r.active_task_id(), None);
    assert!(r.read(|dialog, _| dialog.form().source.connection_id.is_empty()), "no stale config lingers");
}
