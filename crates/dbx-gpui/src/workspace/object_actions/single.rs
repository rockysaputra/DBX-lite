//! Drop table, drop object, truncate, empty and vacuum on one tree node (P3.2 Task 1).
//!
//! | step | Vue |
//! |---|---|
//! | options | drop table `RH:2779-2787`, `TM:76-98`; drop object `RH:2376-2387`; truncate / empty `RH:2798-2815`; vacuum `TM:176-235` |
//! | confirm | `RH:4672-4695`, `:4730-4742`, `:4756-4779`, `:4781-4822`, `:4873-4883` |
//! | run | `runDangerOperation` `TM:454-533` (with the R10 hand-off), `confirmDropObject` `RH:3227-3254`, `confirmVacuumTable` `TM:214-233` |
//! | follow-ups | drop table `TM:463-470`; drop object `RH:3236-3250`; truncate / empty `TM:489-520` |
//! | failure toasts | `toastDangerOperationError` `TM:436-446`; drop object and vacuum `tableOperationFailed` (`RH:3252`, `TM:227`) |
//!
//! A refused guard (`Declined`) shows nothing and runs no follow-up (ruling R15).

use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::{App, AsyncApp, Context, Task, Window};

use super::super::Workspace;
use crate::connections::identifier_quote::connection_identifier_quote;
use crate::connections::rules::effective_database_type;
use crate::i18n::t_args;
use crate::objects::confirm::{
    confirm_and_run, confirm_and_run_with_handoff, ConfirmKind, HandOffEvent, ObjectConfirm, ObjectConfirmOutcome,
};
use crate::objects::handoff::may_open_danger_dialog;
use crate::objects::ops::{follow_ups, FollowUp, ObjectOp};
use crate::objects::sidebar::{
    drop_child_op, drop_object_op, drop_object_target, drop_table_op, dropped_object_target, empty_op, op_target,
    table_refresh_target, tree_guarded_sql, tree_node_timeout_secs, truncate_op, vacuum_op, ActionOrigin, ObjectAction,
};
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::TreeNode;
use crate::workspace::title_bar::Toast;

pub(super) const SUCCESS_MS: u64 = 3_000;
pub(super) const FAILURE_MS: u64 = 5_000;
const TIMED_OUT_MS: u64 = 8_000;
const CANCEL_PENDING_MS: u64 = 6_000;

const CANCELLED_KEY: &str = "contextMenu.tableOperationCancelled";

pub(super) fn toast(key: &str, args: &[(&str, &str)], ms: u64, cx: &mut App) {
    Toast::show(t_args(cx, key, args), Duration::from_millis(ms), cx);
}

/// `toastDangerOperationError` (`TM:436-446`) for a key `danger_failure_toast_key` (or the confirm)
/// picked: cancelled 3000 ms, cancel-unconfirmed and timed-out 8000 ms, anything else
/// `tableOperationFailed { message }` 5000 ms.
fn failure_toast(name: &str, key: &'static str, message: &str, cx: &mut App) {
    match key {
        CANCELLED_KEY => toast(key, &[("name", name)], SUCCESS_MS, cx),
        "contextMenu.tableOperationCancelUnconfirmed" | "contextMenu.tableOperationTimedOut" => {
            toast(key, &[("name", name), ("message", message)], TIMED_OUT_MS, cx)
        }
        _ => toast("contextMenu.tableOperationFailed", &[("message", message)], FAILURE_MS, cx),
    }
}

/// The hand-off reports (`TM:388-399`, `TM:513-519`).
fn hand_off_toast(name: &str, event: HandOffEvent, cx: &mut App) {
    match event {
        HandOffEvent::TimedOut { toast_key, message } => failure_toast(name, toast_key, &message, cx),
        HandOffEvent::CancelPending => {
            toast("contextMenu.tableOperationCancelPending", &[("name", name)], CANCEL_PENDING_MS, cx)
        }
    }
}

/// The `{name}` of the action's toasts: the dropped child's own name (`options.name`, `RH:3265`),
/// else the row's label.
fn toast_name(node: &TreeNode, op: &ObjectOp) -> String {
    match op {
        ObjectOp::DropChild { name, .. } => name.clone(),
        _ => node.label.clone(),
    }
}

impl Workspace {
    /// Opens the action's confirm for `node`, runs it and applies its follow-ups.
    pub(super) fn run_single_action(
        &mut self,
        action: ObjectAction,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(config) = self.saved_config(&connection_id) else { return };
        let Some(database) = node.database.clone() else { return };
        let quote = connection_identifier_quote(Some(&config));
        let (kind, op, target) = match action {
            // Every dialog opens without its options checked (`dropTable`, `truncateTable`, `vacuumTable`).
            ObjectAction::DropTable => (ConfirmKind::DropTable, drop_table_op(&node, false), op_target(&config, quote)),
            ObjectAction::Truncate => (ConfirmKind::Truncate, truncate_op(&node, false), op_target(&config, quote)),
            ObjectAction::Empty => (ConfirmKind::Empty, empty_op(&node), op_target(&config, quote)),
            ObjectAction::Vacuum => (ConfirmKind::Vacuum, vacuum_op(&node, false, false), op_target(&config, quote)),
            ObjectAction::DropObject => {
                (ConfirmKind::DropObject, drop_object_op(&node), drop_object_target(&config, quote))
            }
            // `dropTableChildObjectSqlOptionsForNode` (`RH:2409-2421`), gated as the menu gates it.
            ObjectAction::DropTableChild => (
                ConfirmKind::DropChild,
                drop_child_op(&node, Some(effective_database_type(&config))),
                op_target(&config, quote),
            ),
            _ => return,
        };
        let Some(op) = op else { return };
        // `openSidebarDangerDialog` (`CT:1913-1917`).
        if !may_open_danger_dialog(cx) {
            return;
        }
        let settings = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
        let timeout_secs = tree_node_timeout_secs(&config, &settings);
        let sql =
            tree_guarded_sql(&config, &database, node.schema.as_deref(), String::new(), false, timeout_secs, &origin);
        let confirm = ObjectConfirm { kind, name: node.label.clone(), target, op: op.clone(), sql };
        let runner = self.object_runner(cx);
        let handle = window.window_handle();
        let name = toast_name(&node, &op);
        cx.spawn(async move |this, cx| {
            let finish_name = name.clone();
            if kind.hands_off() {
                let on_event: Rc<dyn Fn(HandOffEvent, &mut AsyncApp)> =
                    Rc::new(move |event, cx: &mut AsyncApp| cx.update(|cx| hand_off_toast(&name, event, cx)));
                // Ledger (b): the hand-off awaits these follow-ups before it frees the slot (`TM:503-504`).
                let finish = move |outcome: ObjectConfirmOutcome, cx: &mut AsyncApp| {
                    this.update(cx, |this, cx| {
                        this.finish_single_action(outcome, &finish_name, &node, &op, &config, cx)
                    })
                    .unwrap_or_else(|_| Task::ready(()))
                };
                confirm_and_run_with_handoff(confirm, runner, handle, on_event, finish, cx).await;
            } else {
                // A kept-open vacuum reports each failed attempt at once (`TM:226-229`); a declined
                // guard shows nothing.
                let on_kept_open = move |outcome: &ObjectConfirmOutcome, cx: &mut App| {
                    if let ObjectConfirmOutcome::Failed { toast_key, message } = outcome {
                        failure_toast(&name, toast_key, message, cx);
                    }
                };
                let outcome = confirm_and_run(confirm, runner, handle, on_kept_open, cx).await;
                let _ = this.update(cx, |this, cx| {
                    this.finish_single_action(outcome, &finish_name, &node, &op, &config, cx).detach()
                });
            }
        })
        .detach();
    }

    /// The outcome's toasts and follow-ups; the task ends when the follow-ups the run waits for (the
    /// data-tab refresh, `TM:489-520`) have finished.
    fn finish_single_action(
        &mut self,
        outcome: ObjectConfirmOutcome,
        name: &str,
        node: &TreeNode,
        op: &ObjectOp,
        config: &ConnectionConfig,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        match outcome {
            // R15: nothing ran.
            ObjectConfirmOutcome::Dismissed | ObjectConfirmOutcome::Declined => {}
            ObjectConfirmOutcome::Failed { toast_key, message } => failure_toast(name, toast_key, &message, cx),
            // `finalizeConfirmedCancel` (`TM:358-364`).
            ObjectConfirmOutcome::CancelledAfterHandOff => toast(CANCELLED_KEY, &[("name", name)], SUCCESS_MS, cx),
            ObjectConfirmOutcome::Done { toast_key, .. } => {
                if let Some(key) = toast_key {
                    toast(key, &[("name", name)], SUCCESS_MS, cx);
                }
                return self.apply_follow_ups(node, op, config, cx);
            }
        }
        Task::ready(())
    }

    /// `follow_ups(op)` in Vue's order, on the node the action was asked on. The task is the open
    /// data tabs' refresh (`await options.refreshMutatedTableDataTabsForNode(node)`, `TM:497,517`).
    fn apply_follow_ups(
        &mut self,
        node: &TreeNode,
        op: &ObjectOp,
        config: &ConnectionConfig,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let mut refresh = Task::ready(());
        for follow_up in follow_ups(op) {
            match follow_up {
                FollowUp::CloseObjectTabs => {
                    if let Some(target) = dropped_object_target(node, config) {
                        self.close_dropped_object_tabs(&target, cx);
                    }
                }
                FollowUp::RemovePins => {
                    self.sidebar_tree.update(cx, |tree, cx| tree.remove_pins(std::slice::from_ref(node), cx))
                }
                FollowUp::RemoveTreeNode => {
                    self.sidebar_tree.update(cx, |tree, cx| tree.remove_tree_node(&node.id, cx))
                }
                FollowUp::RefreshParentList => self.refresh_parent_list(node, cx),
                FollowUp::RefreshOpenDataTabs => {
                    if let Some(target) = table_refresh_target(node, config) {
                        refresh = self.refresh_table_data_tabs(vec![target], cx);
                    }
                }
            }
        }
        refresh
    }

    /// `refreshTableList` (`TM:245-248`) with `confirmDropObject`'s fallback (`RH:3243-3249`): when the
    /// refresh fails the row is removed and `objectDropRefreshFailed` shows.
    fn refresh_parent_list(&mut self, node: &TreeNode, cx: &mut Context<Self>) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(database) = node.database.clone().filter(|database| !database.is_empty()) else { return };
        let schema = node.schema.clone();
        let refresh = self
            .sidebar_tree
            .update(cx, |tree, cx| tree.refresh_object_list(&connection_id, &database, schema.as_deref(), None, cx));
        let id = node.id.clone();
        cx.spawn(async move |this, cx| {
            if let Err(message) = refresh.await {
                let _ = this.update(cx, |this, cx| {
                    this.sidebar_tree.update(cx, |tree, cx| tree.remove_tree_node(&id, cx));
                    toast("contextMenu.objectDropRefreshFailed", &[("message", &message)], FAILURE_MS, cx);
                });
            }
        })
        .detach();
    }
}
