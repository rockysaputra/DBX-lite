//! Rename a table, view, materialized view, procedure or function (P3.2 Task 2).
//!
//! | step | Vue |
//! |---|---|
//! | open, seed, preview | `openRenameObjectDialog` `RH:3019-3025`, `refreshRenameObjectPreviewSql` `RH:3074-3117` |
//! | confirm | `confirmRenameObject` `RH:3185-3224` |
//! | source-backed routine rename | `getObjectSource` -> `buildRoutineRenameObjectSourceStatements` -> one guarded run per statement (`RH:3201-3215`) |
//!
//! The run: the SQL goes through the production guard (`production.sourceSidebar`). On success the toast
//! `renameObjectSuccess` shows, the dialog closes, the parent list reloads and the pin moves to the new
//! name. A failure shows inline and keeps the dialog. A refused guard (R15) shows nothing and keeps the
//! dialog.
//!
//! Vue's source-backed loop ignores a refused guard and runs the next statement (the DROP of the
//! original after a refused CREATE). GPUI stops at the first refused statement: nothing was recreated,
//! so dropping the original would lose the routine.

use std::rc::Rc;
use std::time::Duration;

use dbx_core::db::{ObjectSource, ObjectSourceKind};
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::object_source_sql::{build_routine_rename_object_source_statements, RoutineRenameObjectSourceInput};
use gpui_kit::{App, AsyncApp, Context, Entity, Window};

use super::super::Workspace;
use crate::connections::identifier_quote::connection_identifier_quote;
use crate::i18n::t_args;
use crate::objects::dialogs::rename::{open_rename_dialog, PreviewFn, RenameDialog, RenameDialogEvent};
use crate::objects::ops::{build_sql, OpTarget};
use crate::objects::rename::{
    is_source_backed_rename, object_source_kind_for_rename, rename_object_type, rename_op, rename_preview, renamed_node,
};
use crate::objects::sidebar::{op_target, tree_guarded_sql, tree_node_timeout_secs, ActionOrigin};
use crate::query::executor::Executor;
use crate::query::guarded::{run_guarded_sql, Guarded, SqlRunner};
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::TreeNode;
use crate::workspace::title_bar::Toast;

const SUCCESS_MS: u64 = 3_000;

/// Tests answer `get_object_source` themselves: `(database, schema, name)` to the source.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestObjectSource(pub(crate) Rc<dyn Fn(&str, &str, &str) -> Result<ObjectSource, String>>);

#[cfg(test)]
impl gpui_kit::Global for TestObjectSource {}

/// How one rename ended.
#[derive(Debug, PartialEq)]
enum RenameOutcome {
    /// Every statement ran.
    Applied,
    /// A refused guard (R15): nothing ran past this point and nothing is reported.
    Declined,
    /// The message shown inline.
    Failed(String),
}

/// `api.getObjectSource` (`RH:3203`): the real backend, or a test's answer.
#[allow(clippy::too_many_arguments)]
async fn load_object_source(
    executor: &Executor,
    config: &ConnectionConfig,
    database: &str,
    schema: &str,
    name: &str,
    kind: ObjectSourceKind,
    signature: Option<&str>,
    cx: &mut AsyncApp,
) -> Result<ObjectSource, String> {
    #[cfg(test)]
    if let Some(source) = cx.update(|cx| cx.try_global::<TestObjectSource>().cloned()) {
        return (source.0)(database, schema, name);
    }
    let _ = &cx;
    executor.object_source(config, database, schema, name, kind, signature, None).await
}

/// The statements of one rename (`RH:3196-3223`): a source-backed routine rename recreates the routine
/// from its source and drops the original (the schema is `node.schema || node.database`, the name
/// `node.objectName || node.label` for the source and `node.label` for the rewrite); anything else is
/// the core rename SQL. The second element is the schema the statements run on.
#[allow(clippy::too_many_arguments)]
async fn rename_statements(
    executor: &Executor,
    config: &ConnectionConfig,
    target: &OpTarget,
    node: &TreeNode,
    database: &str,
    new_name: &str,
    cx: &mut AsyncApp,
) -> Result<(Vec<String>, Option<String>), String> {
    let object_type =
        rename_object_type(&node.node_type).ok_or_else(|| "This object cannot be renamed.".to_string())?;
    if is_source_backed_rename(target, object_type) {
        let kind = object_source_kind_for_rename(object_type)
            .ok_or_else(|| "This object cannot be renamed from its source.".to_string())?;
        let schema = node.schema.clone().filter(|schema| !schema.is_empty()).unwrap_or_else(|| database.to_string());
        let source_name =
            node.object_name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| node.label.clone());
        let signature = node.extra.get("signature").and_then(serde_json::Value::as_str).map(str::to_string);
        let source = load_object_source(
            executor,
            config,
            database,
            &schema,
            &source_name,
            kind.clone(),
            signature.as_deref(),
            cx,
        )
        .await?;
        let statements = build_routine_rename_object_source_statements(RoutineRenameObjectSourceInput {
            database_type: target.db_type,
            object_type: kind,
            schema: Some(schema.clone()),
            name: node.label.clone(),
            new_name: new_name.to_string(),
            source: source.source,
        })?;
        return Ok((statements, Some(schema)));
    }
    let op = rename_op(node, new_name).ok_or_else(|| "This object cannot be renamed.".to_string())?;
    Ok((vec![build_sql(target, &op)?], node.schema.clone()))
}

/// Builds the statements and runs each one guarded, in order, stopping at the first failure or refusal.
#[allow(clippy::too_many_arguments)]
async fn rename_object(
    runner: Rc<dyn SqlRunner>,
    executor: Executor,
    config: ConnectionConfig,
    target: OpTarget,
    node: TreeNode,
    database: String,
    new_name: String,
    timeout_secs: u64,
    origin: ActionOrigin,
    cx: &mut AsyncApp,
) -> RenameOutcome {
    let (statements, schema) =
        match rename_statements(&executor, &config, &target, &node, &database, &new_name, cx).await {
            Ok(built) => built,
            Err(message) => return RenameOutcome::Failed(message),
        };
    for sql in statements {
        let guarded = tree_guarded_sql(&config, &database, schema.as_deref(), sql, false, timeout_secs, &origin);
        match run_guarded_sql(guarded, runner.clone(), None, cx).await {
            Guarded::Done(_) => {}
            Guarded::Cancelled => return RenameOutcome::Declined,
            Guarded::Failed(message) => return RenameOutcome::Failed(message),
        }
    }
    RenameOutcome::Applied
}

fn toast(key: &str, args: &[(&str, &str)], cx: &mut App) {
    Toast::show(t_args(cx, key, args), Duration::from_millis(SUCCESS_MS), cx);
}

impl Workspace {
    /// `openRenameObjectDialog` for a table, view, materialized view, procedure or function row: the
    /// dialog opens seeded with the label, and a confirm renames it.
    pub(super) fn run_rename(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(config) = self.saved_config(&connection_id) else { return };
        if node.database.is_none() || rename_object_type(&node.node_type).is_none() {
            return;
        }
        let target = op_target(&config, connection_identifier_quote(Some(&config)));
        let preview: PreviewFn = {
            let (target, node) = (target.clone(), node.clone());
            Rc::new(move |text| rename_preview(&target, &node, text))
        };
        let Some(dialog) = open_rename_dialog("contextMenu.renameObjectTitle", &node.label, preview, window, cx) else {
            return;
        };
        cx.subscribe_in(&dialog, window, move |this, dialog, event: &RenameDialogEvent, window, cx| {
            if let RenameDialogEvent::Confirm(new_name) = event {
                this.confirm_rename(dialog.clone(), &node, &config, &target, new_name.clone(), &origin, window, cx);
            }
        })
        .detach();
    }

    /// `confirmRenameObject` (`RH:3185-3224`) after the dialog reported a trimmed, changed name.
    #[allow(clippy::too_many_arguments)]
    fn confirm_rename(
        &mut self,
        dialog: Entity<RenameDialog>,
        node: &TreeNode,
        config: &ConnectionConfig,
        target: &OpTarget,
        new_name: String,
        origin: &ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(database) = node.database.clone() else { return };
        dialog.update(cx, |dialog, cx| dialog.set_error(None, cx));
        let settings = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
        let timeout_secs = tree_node_timeout_secs(config, &settings);
        let runner = self.object_runner(cx);
        let executor = self.executor_for(cx);
        let handle = window.window_handle();
        let (node, config, target, origin) = (node.clone(), config.clone(), target.clone(), origin.clone());
        cx.spawn(async move |this, cx| {
            let outcome = rename_object(
                runner,
                executor,
                config.clone(),
                target,
                node.clone(),
                database.clone(),
                new_name.clone(),
                timeout_secs,
                origin,
                cx,
            )
            .await;
            match outcome {
                RenameOutcome::Declined => {
                    // R15: nothing is reported; the dialog stays for another try.
                    let _ = dialog.update(cx, |dialog, cx| dialog.set_busy(false, cx));
                }
                RenameOutcome::Failed(message) => {
                    let _ = dialog.update(cx, |dialog, cx| {
                        dialog.set_error(Some(message), cx);
                        dialog.set_busy(false, cx);
                    });
                }
                RenameOutcome::Applied => {
                    // `renameApplied = true`; the toast, the close, then the refresh (`RH:3214-3218`).
                    cx.update(|cx| {
                        toast(
                            "contextMenu.renameObjectSuccess",
                            &[("oldName", node.label.as_str()), ("newName", new_name.as_str())],
                            cx,
                        );
                        let _ = handle.update(cx, |_, window, cx| {
                            dialog.update(cx, |dialog, cx| dialog.close(window, cx));
                        });
                    });
                    let refresh = this.update(cx, |this, cx| {
                        let schema = node.schema.clone();
                        let connection_id = node.connection_id.clone().unwrap_or_default();
                        this.sidebar_tree.update(cx, |tree, cx| {
                            tree.refresh_object_list(&connection_id, &database, schema.as_deref(), None, cx)
                        })
                    });
                    let refreshed = match refresh {
                        Ok(refresh) => refresh.await.is_ok(),
                        Err(_) => false,
                    };
                    let renamed = renamed_node(&node, &new_name);
                    let _ = this.update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| {
                            if refreshed {
                                tree.replace_pin(&node, &renamed, cx);
                            } else {
                                // The rename applied but the reload did not: remove the old pin instead of
                                // letting it revive later (`RH:3219-3223`).
                                tree.remove_pins(std::slice::from_ref(&node), cx);
                            }
                        })
                    });
                }
            }
        })
        .detach();
    }
}
