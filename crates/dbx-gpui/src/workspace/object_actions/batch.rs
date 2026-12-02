//! Batch drop, truncate and empty, and the MySQL AUTO_INCREMENT (single and batch), on tree nodes
//! (P3.2 Task 3).
//!
//! | action | targets | dialog | run |
//! |---|---|---|---|
//! | batch drop | `selectedBatchDropTargets` `RH:2701-2703` | `RH:4897-4920` | `confirmBatchDrop` `RH:3273-3403` + `batchTableDrop.ts:35-64` |
//! | batch truncate | `RH:2710-2713` | `RH:4922-4944` | `confirmBatchTruncate` `RH:3405-3427` + `batchTableTruncate.ts:1-11` |
//! | batch empty | `RH:2715-2717` | `RH:4744-4754`, opened by `requestBatchEmpty` `RH:2874-2886` | `confirmBatchEmpty` `RH:3429-3456` |
//! | AUTO_INCREMENT | `supportsMysqlAutoIncrement` `TM:74` | `RH:4824-4846` | `confirmMysqlAutoIncrement` `TM:156-174` |
//! | batch AUTO_INCREMENT | `RH:2881-2887` | `RH:4848-4871` | `confirmBatchMysqlAutoIncrement` `RH:2931-2967` |
//!
//! - Every dialog opens after `may_open_danger_dialog` (`openSidebarDangerDialog`, `CT:1913-1917`).
//! - A sidebar dialog closes on Confirm: none of these requests sets `closeOnConfirm: false`
//!   (`CT:1931`). The batch drop's progress block (`CT:2813-2821`) is therefore only seen by a dialog
//!   that stays open, the Object Browser's (`ActionOrigin::ObjectBrowser`, P3.6), where the run follows
//!   `QueryBatchProgress` (`completed.min(total)`, `RH:3364`).
//! - A refused guard (R15) runs no follow-up, shows no success toast, and is kept out of the counts; the
//!   loops go on, as in Vue.
//! - Every partial failure applies the follow-ups of the targets that succeeded before the error toast
//!   (Review Focus 2).

use std::rc::Rc;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use futures::channel::mpsc;
use futures::future::{FutureExt as _, LocalBoxFuture};
use futures::StreamExt as _;
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Context, SharedString, Task, WeakEntity, Window};

use super::super::Workspace;
use super::single::{toast, FAILURE_MS, SUCCESS_MS};
use crate::connections::identifier_quote::connection_identifier_quote;
use crate::connections::rules::effective_database_type;
use crate::i18n::{t, t_args};
use crate::objects::batch::{
    batch_table_empty_feedback, run_batch_table_drop, run_batch_table_empty, run_batch_table_truncate,
    BatchEmptyFeedback, BatchProgress,
};
use crate::objects::confirm::{confirm_spec, ConfirmKind, ObjectConfirm};
use crate::objects::handoff::may_open_danger_dialog;
use crate::objects::ops::{
    build_sql, supports_drop_table_cascade, supports_native_mysql_auto_increment, supports_truncate_table_cascade,
    ObjectOp, OpTarget, TableRef,
};
use crate::objects::sidebar::{
    drop_child_op, drop_object_op, drop_object_target, drop_table_op, dropped_object_target, empty_op, op_target,
    table_refresh_target, tree_guarded_sql, tree_node_timeout_secs, truncate_op, ActionOrigin,
};
use crate::query::executor::QueryTarget;
use crate::query::guarded::{run_guarded, run_guarded_sql, Guarded, SqlRunner, WriteGuard};
use crate::query::guards::GuardRequest;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::menus::{
    batch_auto_increment_targets, batch_drop_targets, batch_table_targets, batch_truncate_targets, can_drop_mongo_index,
};
use crate::sidebar::node::{NodeType, TreeNode};
use crate::widgets::danger_confirm::{
    open_danger_dialog, DangerCheck, DangerConfirm, DangerConfirmEvent, DangerTicket,
};

const FAILED_KEY: &str = "contextMenu.tableOperationFailed";
/// The cascade checkbox of the batch drop and truncate dialogs.
const CASCADE: &str = "cascade";
/// `mysqlAutoIncrementValue.value = "1"` (`TM:151`, `RH:2925`).
const AUTO_INCREMENT_SEED: &str = "1";

/// Everything a guarded tree write needs besides the node and its SQL.
#[derive(Clone)]
struct RunContext {
    config: ConnectionConfig,
    origin: ActionOrigin,
    runner: Rc<dyn SqlRunner>,
    timeout_secs: u64,
}

impl RunContext {
    /// `executeTreeNodeSqlWithProductionGuard(node, sql, { database: node.database, schema: node.schema })`.
    async fn run(&self, node: &TreeNode, database: &str, sql: String, cx: &mut AsyncApp) -> Guarded<i64> {
        let guarded = tree_guarded_sql(
            &self.config,
            database,
            node.schema.as_deref(),
            sql,
            false,
            self.timeout_secs,
            &self.origin,
        );
        run_guarded_sql(guarded, self.runner.clone(), None, cx).await
    }
}

/// `node.connectionId && node.database`: the non-empty database of a node that has a connection.
fn node_database(node: &TreeNode) -> Option<String> {
    node.connection_id.as_ref()?;
    node.database.clone().filter(|database| !database.is_empty())
}

/// `dropSqlForTreeNode` (`RH:2779-2796`): a table, a view / routine / event, or a droppable table child.
/// The Mongo index drop is P5 (R14).
fn drop_sql(node: &TreeNode, config: &ConnectionConfig, cascade: bool) -> Option<String> {
    let quote = connection_identifier_quote(Some(config));
    if node.node_type == NodeType::Table {
        let op = drop_table_op(node, cascade)?;
        return build_sql(&op_target(config, quote), &op).ok();
    }
    if let Some(op) = drop_object_op(node) {
        return build_sql(&drop_object_target(config, quote), &op).ok();
    }
    let op = drop_child_op(node, Some(effective_database_type(config)))?;
    build_sql(&op_target(config, quote), &op).ok()
}

/// `truncateSqlForTreeNode` (`RH:2798-2806`).
fn truncate_sql(node: &TreeNode, config: &ConnectionConfig, cascade: bool) -> Option<String> {
    let op = truncate_op(node, cascade)?;
    build_sql(&op_target(config, connection_identifier_quote(Some(config))), &op).ok()
}

/// `emptySqlForTreeNode` (`RH:2808-2815`).
fn empty_sql(node: &TreeNode, config: &ConnectionConfig) -> Option<String> {
    let op = empty_op(node)?;
    build_sql(&op_target(config, connection_identifier_quote(Some(config))), &op).ok()
}

/// `mysqlAutoIncrementSqlOptionsForNode` (`TM:123-132`, `RH:2900-2909`): the saved type and profile, and
/// `node.database || node.schema` as the qualifier.
fn auto_increment_op(node: &TreeNode, config: &ConnectionConfig, value: &str) -> (OpTarget, ObjectOp) {
    let target =
        OpTarget { db_type: config.db_type, driver_profile: config.driver_profile.clone(), identifier_quote: None };
    let schema = node.database.clone().filter(|database| !database.is_empty()).or_else(|| node.schema.clone());
    let op = ObjectOp::AutoIncrement { table: TableRef { schema, name: node.label.clone() }, value: value.to_string() };
    (target, op)
}

fn auto_increment_sql(node: &TreeNode, config: &ConnectionConfig, value: &str) -> Result<String, String> {
    let (target, op) = auto_increment_op(node, config, value);
    build_sql(&target, &op)
}

/// The batch previews: one statement per target, joined with `\n`; a target without SQL is left out.
fn joined_preview(targets: &[TreeNode], sql: impl Fn(&TreeNode) -> Option<String>) -> String {
    targets.iter().filter_map(sql).collect::<Vec<_>>().join("\n")
}

fn count_args(count: usize) -> [(&'static str, String); 1] {
    [("count", count.to_string())]
}

fn text_with_count(cx: &App, key: &str, count: usize) -> SharedString {
    let [(name, value)] = count_args(count);
    t_args(cx, key, &[(name, value.as_str())])
}

fn cascade_check(cx: &App, label: &str, hint: &str) -> DangerCheck {
    DangerCheck { id: CASCADE, label: t(cx, label), hint: t(cx, hint), checked: false, compact: false, danger: false }
}

/// Opens `spec` in the dialog layer of `window`.
fn open(spec: DangerConfirm, window: AnyWindowHandle, cx: &mut AsyncApp) -> Option<DangerTicket> {
    cx.update(|cx| window.update(cx, |_, window, cx| open_danger_dialog(spec, window, cx))).ok()
}

/// The answers of a batch dialog until Confirm (`true`) or a dismissal (`false`). `on_event` gets the
/// option and text changes.
async fn until_confirmed(
    ticket: &mut DangerTicket,
    cx: &mut AsyncApp,
    mut on_event: impl FnMut(DangerConfirmEvent, &DangerTicket, &mut AsyncApp),
) -> bool {
    loop {
        match ticket.next().await {
            None | Some(DangerConfirmEvent::Cancelled) => return false,
            Some(DangerConfirmEvent::Confirmed { .. }) => return true,
            Some(event) => on_event(event, ticket, cx),
        }
    }
}

fn set_sql(ticket: &DangerTicket, sql: String, cx: &mut AsyncApp) {
    ticket.update(cx, move |dialog, cx| dialog.set_sql(sql, cx));
}

/// `selectedBatchIndexTableName` (`RH:2719-2724`): the table of an all-index batch, when they share one.
fn batch_index_table_name(targets: &[TreeNode]) -> Option<String> {
    let first = targets.first()?;
    let table = first.table_name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| first.label.clone());
    let same = targets
        .iter()
        .all(|node| node.table_name.as_deref().filter(|name| !name.is_empty()).unwrap_or(&node.label) == table);
    (!table.is_empty() && same).then_some(table)
}

fn all_indexes(targets: &[TreeNode]) -> bool {
    targets.len() > 1 && targets.iter().all(|node| node.node_type == NodeType::Index)
}

/// `batchDropConfirmTitle`, `batchDropConfirmMessage` and `batchDropMenuLabel` (`RH:2726-2749`).
fn batch_drop_texts(targets: &[TreeNode], cx: &App) -> (SharedString, SharedString, SharedString) {
    let count = targets.len();
    if all_indexes(targets) {
        let title = t(cx, "contextMenu.confirmDropIndexTitle");
        let message = match batch_index_table_name(targets) {
            Some(table) => t_args(
                cx,
                "contextMenu.confirmDropBatchIndexesMessage",
                &[("count", count.to_string().as_str()), ("table", table.as_str())],
            ),
            None => text_with_count(cx, "contextMenu.confirmBatchDropMessage", count),
        };
        return (title, message, text_with_count(cx, "contextMenu.batchDropIndexes", count));
    }
    (
        text_with_count(cx, "contextMenu.confirmBatchDropTitle", count),
        text_with_count(cx, "contextMenu.confirmBatchDropMessage", count),
        text_with_count(cx, "contextMenu.batchDrop", count),
    )
}

fn failure_toast(message: &str, cx: &mut App) {
    toast(FAILED_KEY, &[("message", message)], FAILURE_MS, cx);
}

impl Workspace {
    /// The FK-sort hook of the batch drop (R4, R17). The sidebar keeps the selection order
    /// (`RH:3344-3351`). The `ObjectBrowser` arm is P3.6's: with only tables selected it FK-sorts them
    /// through `objects::batch::sort_tables_by_fk_dependency` (`OB:1874-1890`); until P3.6 it returns the
    /// order unchanged too.
    pub(super) fn order_batch_drop_targets(
        &self,
        origin: &ActionOrigin,
        targets: Vec<TreeNode>,
        _cx: &mut Context<Self>,
    ) -> Task<Vec<TreeNode>> {
        match origin {
            ActionOrigin::Sidebar => Task::ready(targets),
            ActionOrigin::ObjectBrowser { .. } => Task::ready(targets),
        }
    }

    /// The config, the runner and the timeout every batch run uses.
    fn run_context(&self, node: &TreeNode, origin: &ActionOrigin, cx: &App) -> Option<RunContext> {
        let config = self.saved_config(node.connection_id.as_deref()?)?;
        let settings = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
        let timeout_secs = tree_node_timeout_secs(&config, &settings);
        Some(RunContext { config, origin: origin.clone(), runner: self.object_runner(cx), timeout_secs })
    }

    /// `refreshMutatedTableDataTabsForNodes` (`RH:2695-2699`).
    fn refresh_data_tabs_of(
        this: &WeakEntity<Self>,
        nodes: &[TreeNode],
        config: &ConnectionConfig,
        cx: &mut AsyncApp,
    ) -> Option<Task<()>> {
        let targets: Vec<_> = nodes.iter().filter_map(|node| table_refresh_target(node, config)).collect();
        this.update(cx, |this, cx| this.refresh_table_data_tabs(targets, cx)).ok()
    }

    // ------------------------------------------------------------------------------------------
    // Batch drop

    /// `requestBatchDrop` (`RH:2826-2834`) and `confirmBatchDrop` (`RH:3273-3403`).
    pub(super) fn run_batch_drop(
        &mut self,
        node: TreeNode,
        selection: Vec<TreeNode>,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run_context(&node, &origin, cx) else { return };
        let targets = batch_drop_targets(&node, Some(&run.config), &selection);
        if targets.is_empty() {
            return;
        }
        // The Mongo index batch (`RH:3277-3333`) is P5 (R14).
        if targets.iter().any(|target| can_drop_mongo_index(target, Some(&run.config))) {
            return;
        }
        if !may_open_danger_dialog(cx) {
            return;
        }
        let ordered = self.order_batch_drop_targets(&origin, targets, cx);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let targets = ordered.await;
            let Some(confirmed) = batch_drop_dialog(&targets, &run, handle, cx).await else { return };
            let (mut ticket, cascade) = confirmed;
            confirm_batch_drop(&this, targets, cascade, &run, &mut ticket, cx).await;
            ticket.close(cx);
        })
        .detach();
    }

    // ------------------------------------------------------------------------------------------
    // Batch truncate

    /// `requestBatchTruncate` (`RH:2836-2843`) and `confirmBatchTruncate` (`RH:3405-3427`).
    pub(super) fn run_batch_truncate(
        &mut self,
        node: TreeNode,
        selection: Vec<TreeNode>,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run_context(&node, &origin, cx) else { return };
        let targets = batch_truncate_targets(&node, Some(&run.config), &selection);
        if targets.is_empty() || !may_open_danger_dialog(cx) {
            return;
        }
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let db_type = op_target(&run.config, None).db_type;
            // `canBatchTruncateCascade` (`RH:3559-3562`).
            let can_cascade = targets.len() > 1 && supports_truncate_table_cascade(Some(db_type));
            let preview = |cascade: bool| joined_preview(&targets, |node| truncate_sql(node, &run.config, cascade));
            let spec = cx.update(|cx| {
                let count = targets.len();
                let mut spec = DangerConfirm::new(preview(false));
                spec.title = Some(text_with_count(cx, "contextMenu.confirmBatchTruncateTitle", count));
                spec.message = Some(text_with_count(cx, "contextMenu.confirmBatchTruncateMessage", count));
                spec.confirm_label = Some(text_with_count(cx, "contextMenu.batchTruncate", count));
                spec.close_on_confirm = run.origin == ActionOrigin::Sidebar;
                if can_cascade {
                    spec.checks.push(cascade_check(
                        cx,
                        "contextMenu.truncateTableCascade",
                        "contextMenu.truncateTableCascadeHint",
                    ));
                }
                spec
            });
            let Some(mut ticket) = open(spec, handle, cx) else { return };
            let mut cascade = false;
            let confirmed = until_confirmed(&mut ticket, cx, |event, ticket, cx| {
                if let DangerConfirmEvent::CheckToggled { id: CASCADE, checked } = event {
                    cascade = checked;
                    set_sql(ticket, preview(cascade), cx);
                }
            })
            .await;
            if !confirmed {
                return;
            }
            // `batchTruncateCascade && targets.every(supportsTruncateTableCascade)`.
            let use_cascade = cascade && supports_truncate_table_cascade(Some(db_type));
            let execute = {
                let (run, cx) = (run.clone(), cx.clone());
                move |node: TreeNode| -> LocalBoxFuture<'static, Result<bool, String>> {
                    let (run, mut cx) = (run.clone(), cx.clone());
                    async move {
                        let Some(database) = node_database(&node) else { return Ok(false) };
                        let Some(sql) = truncate_sql(&node, &run.config, use_cascade) else { return Ok(false) };
                        match run.run(&node, &database, sql, &mut cx).await {
                            Guarded::Done(_) => Ok(true),
                            // R15: nothing ran; the loop goes on.
                            Guarded::Cancelled => Ok(false),
                            Guarded::Failed(message) => Err(message),
                        }
                    }
                    .boxed_local()
                }
            };
            let refresh = {
                let (this, config, mut cx) = (this.clone(), run.config.clone(), cx.clone());
                move |nodes: Vec<TreeNode>| -> LocalBoxFuture<'static, ()> {
                    async move {
                        if let Some(refresh) = Workspace::refresh_data_tabs_of(&this, &nodes, &config, &mut cx) {
                            refresh.await;
                        }
                    }
                    .boxed_local()
                }
            };
            let outcome = run_batch_table_truncate(targets, execute, refresh).await;
            cx.update(|cx| match outcome {
                Ok(0) => {}
                Ok(count) => {
                    let count = count.to_string();
                    toast("contextMenu.batchTruncateSuccess", &[("count", &count)], SUCCESS_MS, cx);
                }
                Err(message) => failure_toast(&message, cx),
            });
            ticket.close(cx);
        })
        .detach();
    }

    // ------------------------------------------------------------------------------------------
    // Batch empty

    /// `requestBatchEmpty` (`RH:2874-2886`) and `confirmBatchEmpty` (`RH:3429-3456`).
    pub(super) fn run_batch_empty(
        &mut self,
        node: TreeNode,
        selection: Vec<TreeNode>,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run_context(&node, &origin, cx) else { return };
        let targets = batch_table_targets(&node, Some(&run.config), &selection);
        if targets.is_empty() {
            return;
        }
        // `if (!batchEmptyPreviewSql.value.trim()) throw new Error(...)`: no dialog without SQL.
        let preview = joined_preview(&targets, |node| empty_sql(node, &run.config));
        if preview.trim().is_empty() {
            failure_toast("Empty table SQL preview is unavailable", cx);
            return;
        }
        if !may_open_danger_dialog(cx) {
            return;
        }
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let spec = cx.update(|cx| {
                let count = targets.len();
                let mut spec = DangerConfirm::new(preview);
                spec.title = Some(text_with_count(cx, "contextMenu.confirmBatchEmptyTitle", count));
                spec.message = Some(text_with_count(cx, "contextMenu.confirmBatchEmptyMessage", count));
                spec.confirm_label = Some(text_with_count(cx, "contextMenu.batchEmpty", count));
                spec.close_on_confirm = run.origin == ActionOrigin::Sidebar;
                spec
            });
            let Some(mut ticket) = open(spec, handle, cx) else { return };
            if !until_confirmed(&mut ticket, cx, |_, _, _| {}).await {
                return;
            }
            // `targets.every(target => databaseTypeForNode(target) === "clickhouse")`.
            let asynchronous = op_target(&run.config, None).db_type == DatabaseType::ClickHouse;
            let execute = {
                let (run, cx) = (run.clone(), cx.clone());
                move |node: TreeNode| -> LocalBoxFuture<'static, Result<bool, String>> {
                    let (run, mut cx) = (run.clone(), cx.clone());
                    async move {
                        let Some(database) = node_database(&node) else {
                            return Err("Missing table connection context".to_string());
                        };
                        let Some(sql) = empty_sql(&node, &run.config) else {
                            return Err("Empty table SQL is unavailable".to_string());
                        };
                        match run.run(&node, &database, sql, &mut cx).await {
                            Guarded::Done(_) => Ok(true),
                            Guarded::Cancelled => Ok(false),
                            Guarded::Failed(message) => Err(message),
                        }
                    }
                    .boxed_local()
                }
            };
            let result = run_batch_table_empty(targets, execute).await;
            if std::env::var_os("DBX_GPUI_DEBUG").is_some() {
                // `console.error` per failure (`RH:3440-3442`); ids only, never SQL.
                for (target, _) in &result.failed {
                    eprintln!("DBX_GPUI batch empty failed for {}", target.id);
                }
            }
            let (success, failed) = (result.succeeded.len(), result.failed.len());
            cx.update(|cx| {
                // R15: every target declined: nothing ran, nothing to report.
                if success == 0 && failed == 0 {
                    return;
                }
                let (success_text, failed_text) = (success.to_string(), failed.to_string());
                match batch_table_empty_feedback(failed, asynchronous) {
                    BatchEmptyFeedback::Success => {
                        toast("contextMenu.batchEmptySuccess", &[("count", &success_text)], SUCCESS_MS, cx)
                    }
                    BatchEmptyFeedback::Submitted => {
                        toast("contextMenu.batchEmptySubmitted", &[("count", &success_text)], SUCCESS_MS, cx)
                    }
                    BatchEmptyFeedback::SubmittedPartial => toast(
                        "contextMenu.batchEmptySubmittedPartial",
                        &[("success", &success_text), ("failed", &failed_text)],
                        FAILURE_MS,
                        cx,
                    ),
                    BatchEmptyFeedback::Partial => toast(
                        "contextMenu.batchEmptyPartialFail",
                        &[("success", &success_text), ("failed", &failed_text)],
                        FAILURE_MS,
                        cx,
                    ),
                }
            });
            if let Some(refresh) = Workspace::refresh_data_tabs_of(&this, &result.succeeded, &run.config, cx) {
                refresh.await;
            }
            ticket.close(cx);
        })
        .detach();
    }

    // ------------------------------------------------------------------------------------------
    // MySQL AUTO_INCREMENT

    /// `mysqlAutoIncrement` (`TM:149-155`) and `confirmMysqlAutoIncrement` (`TM:156-174`).
    pub(super) fn run_auto_increment(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run_context(&node, &origin, cx) else { return };
        // `supportsMysqlAutoIncrement` (`TM:74`).
        let native = supports_native_mysql_auto_increment(run.config.db_type, run.config.driver_profile.as_deref());
        if node.node_type != NodeType::Table || !native {
            return;
        }
        let Some(database) = node_database(&node) else { return };
        if !may_open_danger_dialog(cx) {
            return;
        }
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let (target, op) = auto_increment_op(&node, &run.config, AUTO_INCREMENT_SEED);
            let confirm = ObjectConfirm {
                kind: ConfirmKind::AutoIncrement,
                name: node.label.clone(),
                target,
                op,
                sql: tree_guarded_sql(
                    &run.config,
                    &database,
                    node.schema.as_deref(),
                    String::new(),
                    false,
                    run.timeout_secs,
                    &run.origin,
                ),
            };
            let spec = match cx.update(|cx| confirm_spec(&confirm, cx)) {
                Ok(spec) => spec,
                Err(message) => {
                    cx.update(|cx| failure_toast(&message, cx));
                    return;
                }
            };
            let Some(mut ticket) = open(spec, handle, cx) else { return };
            let mut value = AUTO_INCREMENT_SEED.to_string();
            let confirmed = until_confirmed(&mut ticket, cx, |event, ticket, cx| {
                if let DangerConfirmEvent::TextChanged(text) = event {
                    // `refreshMysqlAutoIncrementPreviewSql`: an invalid value shows no SQL.
                    set_sql(ticket, auto_increment_sql(&node, &run.config, &text).unwrap_or_default(), cx);
                    value = text;
                }
            })
            .await;
            if !confirmed {
                return;
            }
            // The SQL is built again from the confirmed value; an invalid one fails (`TM:164`).
            let sql = match auto_increment_sql(&node, &run.config, &value) {
                Ok(sql) => sql,
                Err(message) => {
                    cx.update(|cx| failure_toast(&message, cx));
                    return;
                }
            };
            match run.run(&node, &database, sql, cx).await {
                // R15.
                Guarded::Cancelled => {}
                Guarded::Failed(message) => cx.update(|cx| failure_toast(&message, cx)),
                Guarded::Done(_) => {
                    cx.update(|cx| {
                        toast(
                            "contextMenu.mysqlAutoIncrementSuccess",
                            &[("name", node.label.as_str()), ("value", value.as_str())],
                            SUCCESS_MS,
                            cx,
                        )
                    });
                    let nodes = std::slice::from_ref(&node);
                    if let Some(refresh) = Workspace::refresh_data_tabs_of(&this, nodes, &run.config, cx) {
                        refresh.await;
                    }
                }
            }
        })
        .detach();
    }

    /// `requestBatchMysqlAutoIncrement` (`RH:2921-2929`) and `confirmBatchMysqlAutoIncrement`
    /// (`RH:2931-2967`).
    pub(super) fn run_batch_auto_increment(
        &mut self,
        node: TreeNode,
        selection: Vec<TreeNode>,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run_context(&node, &origin, cx) else { return };
        let targets = batch_auto_increment_targets(&node, Some(&run.config), &selection);
        if targets.is_empty() || !may_open_danger_dialog(cx) {
            return;
        }
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let preview =
                |value: &str| joined_preview(&targets, |node| auto_increment_sql(node, &run.config, value).ok());
            let spec = cx.update(|cx| {
                let count = targets.len();
                let mut spec = DangerConfirm::new(preview(AUTO_INCREMENT_SEED));
                spec.title = Some(text_with_count(cx, "contextMenu.batchMysqlAutoIncrementTitle", count));
                spec.message = Some(text_with_count(cx, "contextMenu.batchMysqlAutoIncrementMessage", count));
                spec.details = Some(t(cx, "contextMenu.mysqlAutoIncrementNonemptyHint").to_string());
                spec.confirm_label = Some(text_with_count(cx, "contextMenu.batchMysqlAutoIncrement", count));
                spec.text_input = Some(crate::objects::confirm::auto_increment_input(AUTO_INCREMENT_SEED, cx));
                spec.close_on_confirm = run.origin == ActionOrigin::Sidebar;
                spec
            });
            let Some(mut ticket) = open(spec, handle, cx) else { return };
            let mut value = AUTO_INCREMENT_SEED.to_string();
            let confirmed = until_confirmed(&mut ticket, cx, |event, ticket, cx| {
                if let DangerConfirmEvent::TextChanged(text) = event {
                    set_sql(ticket, preview(&text), cx);
                    value = text;
                }
            })
            .await;
            if !confirmed {
                return;
            }
            let mut succeeded: Vec<TreeNode> = Vec::new();
            let mut failed = 0usize;
            let mut first_error: Option<String> = None;
            for target in &targets {
                // `!target.connectionId || !target.database`: a failure without an error.
                let Some(database) = node_database(target) else {
                    failed += 1;
                    continue;
                };
                let sql = match auto_increment_sql(target, &run.config, &value) {
                    Ok(sql) => sql,
                    Err(message) => {
                        failed += 1;
                        first_error.get_or_insert(message);
                        continue;
                    }
                };
                match run.run(target, &database, sql, cx).await {
                    Guarded::Done(_) => succeeded.push(target.clone()),
                    // R15: kept out of both counts; the loop goes on.
                    Guarded::Cancelled => {}
                    Guarded::Failed(message) => {
                        failed += 1;
                        first_error.get_or_insert(message);
                    }
                }
            }
            if !succeeded.is_empty() {
                if let Some(refresh) = Workspace::refresh_data_tabs_of(&this, &succeeded, &run.config, cx) {
                    refresh.await;
                }
            }
            let (success, failed_text) = (succeeded.len().to_string(), failed.to_string());
            cx.update(|cx| {
                if failed > 0 && first_error.is_some() {
                    toast(
                        "contextMenu.batchMysqlAutoIncrementPartialFail",
                        &[("success", &success), ("failed", &failed_text)],
                        FAILURE_MS,
                        cx,
                    );
                } else if !succeeded.is_empty() {
                    toast(
                        "contextMenu.batchMysqlAutoIncrementSuccess",
                        &[("count", &success), ("value", &value)],
                        SUCCESS_MS,
                        cx,
                    );
                } else if let Some(message) = &first_error {
                    failure_toast(message, cx);
                }
            });
            ticket.close(cx);
        })
        .detach();
    }
}

/// Opens the batch drop dialog for `targets` and waits for its answer: the ticket and the cascade
/// option on Confirm, `None` when dismissed.
async fn batch_drop_dialog(
    targets: &[TreeNode],
    run: &RunContext,
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Option<(DangerTicket, bool)> {
    let db_type = op_target(&run.config, None).db_type;
    // `canBatchDropCascade` (`RH:3554-3557`).
    let can_cascade = targets.len() > 1
        && targets.iter().all(|node| node.node_type == NodeType::Table)
        && supports_drop_table_cascade(Some(db_type));
    let preview = |cascade: bool| joined_preview(targets, |node| drop_sql(node, &run.config, can_cascade && cascade));
    let spec = cx.update(|cx| {
        let (title, message, label) = batch_drop_texts(targets, cx);
        let mut spec = DangerConfirm::new(preview(false));
        spec.title = Some(title);
        spec.message = Some(message);
        spec.confirm_label = Some(label);
        spec.close_on_confirm = run.origin == ActionOrigin::Sidebar;
        if can_cascade {
            spec.checks.push(cascade_check(cx, "contextMenu.dropTableCascade", "contextMenu.dropTableCascadeHint"));
        }
        spec
    });
    let mut ticket = open(spec, window, cx)?;
    let mut cascade = false;
    let confirmed = until_confirmed(&mut ticket, cx, |event, ticket, cx| {
        if let DangerConfirmEvent::CheckToggled { id: CASCADE, checked } = event {
            cascade = checked;
            set_sql(ticket, preview(cascade), cx);
        }
    })
    .await;
    confirmed.then_some((ticket, cascade))
}

/// `confirmBatchDrop` (`RH:3339-3403`) for the non-Mongo targets.
async fn confirm_batch_drop(
    this: &WeakEntity<Workspace>,
    targets: Vec<TreeNode>,
    cascade: bool,
    run: &RunContext,
    ticket: &mut DangerTicket,
    cx: &mut AsyncApp,
) {
    let db_type = op_target(&run.config, None).db_type;
    // `batchDropCascade && targets.every(node => node.type !== "table" || supportsDropTableCascade(...))`.
    let use_cascade = cascade && supports_drop_table_cascade(Some(db_type));
    let all_tables = targets.iter().all(|node| node.node_type == NodeType::Table && node_database(node).is_some());
    if all_tables {
        confirm_batch_table_drop(this, targets, use_cascade, run, ticket, cx).await;
    } else {
        confirm_mixed_batch_drop(this, targets, use_cascade, run, cx).await;
    }
}

/// The table batch (`RH:3340-3375`): one guard on the whole script, `runBatchTableDrop`, then the tabs
/// and the rows of the tables that were dropped, then the failure.
async fn confirm_batch_table_drop(
    this: &WeakEntity<Workspace>,
    targets: Vec<TreeNode>,
    cascade: bool,
    run: &RunContext,
    ticket: &mut DangerTicket,
    cx: &mut AsyncApp,
) {
    let Some(first) = targets.first().cloned() else { return };
    let Some(database) = node_database(&first) else { return };
    let total = targets.len();
    ticket.update(cx, move |dialog, cx| {
        dialog.set_progress(Some(BatchProgress { completed: 0, total, success: true }), cx)
    });
    let mut plan = Vec::with_capacity(total);
    for target in &targets {
        match drop_sql(target, &run.config, cascade) {
            Some(sql) => plan.push((target.clone(), sql)),
            None => {
                cx.update(|cx| failure_toast("Drop table SQL is unavailable", cx));
                return;
            }
        }
    }
    let batch_sql = plan.iter().map(|(_, sql)| sql.as_str()).collect::<Vec<_>>().join(";\n");
    let guard = WriteGuard::Sql {
        request: GuardRequest { sql: batch_sql, config: Some(run.config.clone()), database: database.clone() },
        source_key: run.origin.production_source_key(),
    };

    // The backend's progress reaches the dialog through a channel (`completed.min(total)`, `RH:3364`).
    let (progress, mut reports) = mpsc::unbounded::<BatchProgress>();
    let dialog = ticket.handle();
    let follow = cx.spawn(async move |cx| {
        while let Some(report) = reports.next().await {
            let shown = BatchProgress { completed: report.completed.min(total), total, success: report.success };
            dialog.update(cx, move |dialog, cx| dialog.set_progress(Some(shown), cx));
        }
    });
    let db = Some(op_target(&run.config, None).db_type);
    let query_target =
        QueryTarget { connection_id: run.config.id.clone(), database: database.clone(), schema: None, catalog: None };
    let runner = run.runner.clone();
    let guarded = run_guarded(guard, None, cx, move || {
        let (statement_runner, statement_target) = (runner.clone(), query_target.clone());
        // `api.executeQuery(connectionId, database, sql)`: no schema, no timeout.
        let execute_statement = move |sql: String| -> LocalBoxFuture<'static, Result<(), String>> {
            statement_runner.execute(&statement_target, sql, None, None).map(|result| result.map(|_| ())).boxed_local()
        };
        let batch_progress = progress.clone();
        let execute_batch = move |sql: String| {
            let on_progress: Rc<dyn Fn(BatchProgress)> = Rc::new(move |report| {
                let _ = batch_progress.unbounded_send(report);
            });
            runner.execute_multi(&query_target, sql, on_progress)
        };
        let on_progress = move |report: BatchProgress| {
            let _ = progress.unbounded_send(report);
        };
        async move { run_batch_table_drop(db, plan, execute_statement, execute_batch, on_progress).await }.boxed_local()
    })
    .await;
    // Every sender went with the run: the last reports reach the dialog first.
    follow.await;

    match guarded {
        // `if (!result) return`.
        Guarded::Cancelled => {}
        Guarded::Failed(message) => cx.update(|cx| failure_toast(&message, cx)),
        Guarded::Done(result) => {
            // Review Focus 1 and 2: only the tables that were dropped lose their tabs and rows, and
            // they do before the failure shows.
            let config = run.config.clone();
            let succeeded = result.succeeded;
            let _ = this.update(cx, |this, cx| {
                for target in &succeeded {
                    if let Some(dropped) = dropped_object_target(target, &config) {
                        this.close_dropped_object_tabs(&dropped, cx);
                    }
                    this.sidebar_tree.update(cx, |tree, cx| tree.remove_tree_node(&target.id, cx));
                }
            });
            cx.update(|cx| match &result.failed {
                Some(message) => failure_toast(message, cx),
                None => {
                    let count = succeeded.len().to_string();
                    toast("contextMenu.batchDropSuccess", &[("count", &count)], SUCCESS_MS, cx);
                }
            });
        }
    }
}

/// The mixed batch (`RH:3376-3398`): one guarded run per target; each dropped object loses its tabs and
/// its row at once, so a later failure cannot leave it in the tree; the parent lists reload at the end.
/// A failure stops the loop and skips the reload, as Vue's `catch` does.
async fn confirm_mixed_batch_drop(
    this: &WeakEntity<Workspace>,
    targets: Vec<TreeNode>,
    cascade: bool,
    run: &RunContext,
    cx: &mut AsyncApp,
) {
    let mut scopes: Vec<(String, String, Option<String>)> = Vec::new();
    let mut declined = 0usize;
    for target in &targets {
        let (Some(connection_id), Some(database)) = (target.connection_id.clone(), node_database(target)) else {
            continue;
        };
        let Some(sql) = drop_sql(target, &run.config, cascade) else { continue };
        match run.run(target, &database, sql, cx).await {
            // R15: nothing ran; no follow-up, not counted; the loop goes on.
            Guarded::Cancelled => declined += 1,
            Guarded::Failed(message) => {
                cx.update(|cx| failure_toast(&message, cx));
                return;
            }
            Guarded::Done(_) => {
                let config = run.config.clone();
                let _ = this.update(cx, |this, cx| {
                    if let Some(dropped) = dropped_object_target(target, &config) {
                        this.close_dropped_object_tabs(&dropped, cx);
                    }
                    this.sidebar_tree.update(cx, |tree, cx| tree.remove_tree_node(&target.id, cx));
                });
                let scope = (connection_id, database, target.schema.clone());
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
        }
    }
    let count = targets.len() - declined;
    if count > 0 {
        let count = count.to_string();
        cx.update(|cx| toast("contextMenu.batchDropSuccess", &[("count", &count)], SUCCESS_MS, cx));
    }
    // `Promise.allSettled(refreshTableList(...))`: every scope reloads; the first failure shows.
    let refreshes: Vec<Task<Result<(), String>>> = this
        .update(cx, |this, cx| {
            scopes
                .iter()
                .map(|(connection_id, database, schema)| {
                    this.sidebar_tree.update(cx, |tree, cx| {
                        tree.refresh_object_list(connection_id, database, schema.as_deref(), None, cx)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let mut first_failure = None;
    for refresh in refreshes {
        if let Err(message) = refresh.await {
            first_failure.get_or_insert(message);
        }
    }
    if let Some(message) = first_failure {
        cx.update(|cx| toast("contextMenu.objectDropRefreshFailed", &[("message", &message)], FAILURE_MS, cx));
    }
}
