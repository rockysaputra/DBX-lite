//! Paste Table from the tree clipboard (P3.2 Task 5).
//!
//! | step | Vue |
//! |---|---|
//! | open: a transfer opens the Data Transfer dialog; no table copy or nothing to paste here → `noTableToPaste` | `openPasteTableDialog` `RH:4447-4460` |
//! | dialog: `<name>_copy` seeds, the target's default mode | `RH:4461-4470`, `SD:477-510` |
//! | confirm: the dialog closes first, then the loop | `confirmPasteTable` `RH:4328-4412` (`objects::clipboard::run_table_paste`) |
//! | reloads, toasts, the clipboard cleared only if unchanged | `RH:4413-4444` |
//!
//! A refused guard stops the loop and keeps the clipboard (Vue's own handling, kept by R15). A
//! cross-context clipboard never runs anything here: it opens the transfer instead (P3.9 Task 8).

use std::rc::Rc;

use dbx_core::db;
use dbx_core::models::connection::ConnectionConfig;
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;
use gpui_kit::{App, AsyncApp, Context, Window};

use super::super::Workspace;
#[cfg(test)]
use super::duplicate::TestMetadataSource;
use super::single::{toast, FAILURE_MS, SUCCESS_MS};
use crate::connections::identifier_quote::connection_identifier_quote;
use crate::connections::rules::effective_database_type;
use crate::i18n::backend_errors::translate_backend_error;
use crate::i18n::t_args;
use crate::objects::clipboard::{
    default_paste_table_mode, run_table_paste, supports_whole_row_table_data_copy, PasteEntry, PasteOps, PasteReport,
    PasteTableMode, TableClipboardEntry,
};
use crate::objects::dialogs::paste::{open_paste_table_dialog, PasteTableDialogEvent};
use crate::objects::duplicate::{
    build_duplicate_table_structure_plan, CoreMetadataSource, DuplicatePlan, DuplicatePlanOptions, TableMetadataSource,
};
use crate::objects::sidebar::{op_target, tree_guarded_sql, tree_node_timeout_secs, ActionOrigin};
use crate::query::executor::Executor;
use crate::query::guarded::{run_guarded_sql, Guarded, SqlRunner};
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::TreeNode;
use crate::workspace::title_bar::Toast;

const NO_TABLE_KEY: &str = "contextMenu.noTableToPaste";
/// `toast(t("contextMenu.noTableToPaste"), 2000)` (`RH:4450`).
const NO_TABLE_MS: u64 = 2_000;

/// The paste's calls over the guarded executor and dbx-core, for one source connection and database
/// (a paste here only runs when every copied table comes from the target's own context).
struct WorkspacePasteOps {
    runner: Rc<dyn SqlRunner>,
    /// `None` in tests that answer the metadata themselves (no connect).
    connect: Option<Executor>,
    metadata: Rc<dyn TableMetadataSource>,
    config: ConnectionConfig,
    options: DuplicatePlanOptions,
    timeout_secs: u64,
    origin: ActionOrigin,
    cx: AsyncApp,
}

impl WorkspacePasteOps {
    /// `connectionStore.ensureConnected(entry.connectionId)` (`RH:4354`).
    fn connected(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        let Some(executor) = self.connect.clone() else { return futures::future::ready(Ok(())).boxed_local() };
        let connection_id = self.config.id.clone();
        async move { executor.ensure_connected(&connection_id).await }.boxed_local()
    }
}

impl PasteOps for WorkspacePasteOps {
    fn structure_plan(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<DuplicatePlan, String>> {
        let connected = self.connected();
        let metadata = self.metadata.clone();
        let options = DuplicatePlanOptions {
            schema: entry.source.context.schema.clone(),
            source_name: entry.source.table_name.clone(),
            target_name: entry.target_name.clone(),
            table_comment: entry.source.table_comment.clone(),
            source_columns: None,
            ..self.options.clone()
        };
        async move {
            connected.await?;
            build_duplicate_table_structure_plan(options, metadata.as_ref()).await
        }
        .boxed_local()
    }

    fn columns(&self, entry: &PasteEntry) -> LocalBoxFuture<'static, Result<Vec<db::ColumnInfo>, String>> {
        let connected = self.connected();
        let metadata = self.metadata.clone();
        let (schema, table) =
            (entry.source.context.schema.clone().unwrap_or_default(), entry.source.table_name.clone());
        async move {
            connected.await?;
            metadata.columns(&schema, &table).await
        }
        .boxed_local()
    }

    fn run(&self, entry: &PasteEntry, sql: String, script: bool) -> LocalBoxFuture<'static, Guarded<i64>> {
        let context = &entry.source.context;
        let guarded = tree_guarded_sql(
            &self.config,
            &context.database,
            context.schema.as_deref(),
            sql,
            script,
            self.timeout_secs,
            &self.origin,
        );
        let runner = self.runner.clone();
        let mut cx = self.cx.clone();
        async move { run_guarded_sql(guarded, runner, None, &mut cx).await }.boxed_local()
    }
}

fn translated(message: &str, cx: &App) -> String {
    let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
    translate_backend_error(&translate, message)
}

impl Workspace {
    /// `openPasteTableDialog` (`RH:4447-4471`) on `node`: the dialog opens when the clipboard's tables come
    /// from this row's context; a cross-context copy opens the Data Transfer dialog instead (P3.9 Task 8);
    /// otherwise `noTableToPaste` shows and nothing runs.
    pub(super) fn run_paste_table(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tree = self.sidebar_tree.read(cx);
        let clipboard = tree.table_clipboard();
        let paste = tree.table_paste_menu(&node, cx);
        let Some((_, entries)) = clipboard else {
            return toast(NO_TABLE_KEY, &[], NO_TABLE_MS, cx);
        };
        // `if (canTransferTreeClipboardToCurrentNode()) { openTransferFromTreeClipboard(); return; }`
        // (`RH:4453-4456`): the copied tables go to the transfer dialog and no SQL runs here.
        if paste.can_transfer {
            let prefill = self.sidebar_tree.read(cx).transfer_prefill_from_clipboard(&node, cx);
            if let Some(prefill) = prefill {
                self.open_data_transfer(prefill, window, cx);
            }
            return;
        }
        if !paste.can_paste {
            return toast(NO_TABLE_KEY, &[], NO_TABLE_MS, cx);
        }
        let Some(config) = node.connection_id.as_deref().and_then(|id| self.saved_config(id)) else { return };
        let effective = effective_database_type(&config).to_string();
        let mode = default_paste_table_mode(Some(&effective));
        let data_copy_supported = supports_whole_row_table_data_copy(Some(&effective));
        let sources: Vec<String> = entries.iter().map(|entry| entry.table_name.clone()).collect();
        let Some(dialog) = open_paste_table_dialog(sources, mode, data_copy_supported, window, cx) else { return };
        cx.subscribe_in(&dialog, window, move |this, _, event: &PasteTableDialogEvent, _, cx| {
            if let PasteTableDialogEvent::Confirm { mode, targets } = event {
                let paste: Vec<PasteEntry> = entries
                    .iter()
                    .zip(targets)
                    .map(|(source, target_name)| PasteEntry {
                        source: source.clone(),
                        target_name: target_name.clone(),
                    })
                    .collect();
                this.confirm_paste_table(paste, *mode, data_copy_supported, &config, &origin, cx);
            }
        })
        .detach();
    }

    /// `confirmPasteTable` (`RH:4328-4444`) after the dialog closed.
    fn confirm_paste_table(
        &mut self,
        entries: Vec<PasteEntry>,
        mode: PasteTableMode,
        data_copy_supported: bool,
        config: &ConnectionConfig,
        origin: &ActionOrigin,
        cx: &mut Context<Self>,
    ) {
        if entries.iter().all(|entry| entry.target_name.trim().is_empty()) {
            return;
        }
        // `clipboardAtPasteStart` (RH:4331).
        let generation = self.sidebar_tree.read(cx).table_clipboard().map(|(generation, _)| generation);
        let Some(first) = entries.first().map(|entry| entry.source.clone()) else { return };
        let TableClipboardEntry { context, .. } = first;
        let settings = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
        let identifier_quote = connection_identifier_quote(Some(config));
        let effective = effective_database_type(config).to_string();
        let executor = self.executor_for(cx);
        #[cfg(test)]
        let test_metadata = cx.try_global::<TestMetadataSource>().map(|source| source.0.clone());
        #[cfg(not(test))]
        let test_metadata: Option<Rc<dyn TableMetadataSource>> = None;
        let (metadata, connect) = match test_metadata {
            Some(metadata) => (metadata, None),
            None => {
                let services = cx.global::<Services>().clone();
                let metadata: Rc<dyn TableMetadataSource> = Rc::new(CoreMetadataSource::new(
                    services,
                    executor.clone(),
                    context.connection_id.clone(),
                    context.database.clone(),
                    None,
                ));
                (metadata, Some(executor))
            }
        };
        let options = DuplicatePlanOptions {
            database_type: Some(op_target(config, identifier_quote.clone()).db_type),
            schema: None,
            source_name: String::new(),
            target_name: String::new(),
            table_comment: None,
            identifier_quote: identifier_quote.clone(),
            source_columns: None,
        };
        let runner = self.object_runner(cx);
        let timeout_secs = tree_node_timeout_secs(config, &settings);
        let (config, origin) = (config.clone(), origin.clone());
        cx.spawn(async move |this, cx| {
            let ops =
                WorkspacePasteOps { runner, connect, metadata, config, options, timeout_secs, origin, cx: cx.clone() };
            let report =
                run_table_paste(entries, mode, data_copy_supported, Some(&effective), identifier_quote, &ops).await;
            // `refreshObjectListTreeNode` per queued target (RH:4413-4421).
            let mut refresh_error: Option<String> = None;
            for target in &report.refresh_targets {
                let refresh = this.update(cx, |this, cx| {
                    this.sidebar_tree.update(cx, |tree, cx| {
                        tree.refresh_object_list(
                            &target.connection_id,
                            &target.database,
                            target.schema.as_deref(),
                            None,
                            cx,
                        )
                    })
                });
                let refreshed = match refresh {
                    Ok(refresh) => refresh.await,
                    Err(_) => Ok(()),
                };
                if let Err(message) = refreshed {
                    refresh_error.get_or_insert(message);
                }
            }
            let _ = this.update(cx, |this, cx| this.finish_paste_table(&report, refresh_error, generation, cx));
        })
        .detach();
    }

    /// The feedback of `confirmPasteTable` (`RH:4422-4444`).
    fn finish_paste_table(
        &mut self,
        report: &PasteReport,
        refresh_error: Option<String>,
        generation: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let refresh_failed = |message: &str, cx: &mut App| {
            let message = translated(message, cx);
            toast("contextMenu.pasteTableRefreshFailed", &[("message", &message)], FAILURE_MS, cx);
        };
        if report.cancelled {
            // A refused guard: the clipboard stays (Review Focus 4).
            if report.mutated && refresh_error.is_none() {
                toast("contextMenu.pasteTableCancelledAfterPartial", &[], FAILURE_MS, cx);
            }
            if let Some(message) = &refresh_error {
                refresh_failed(message, cx);
            }
            return;
        }
        if report.failed == 0 {
            if let Some(generation) = generation.filter(|_| report.clears_clipboard()) {
                self.sidebar_tree.update(cx, |tree, cx| tree.clear_table_clipboard_if(generation, cx));
            }
            toast("contextMenu.batchPasteSuccess", &[("count", &report.succeeded.to_string())], SUCCESS_MS, cx);
        } else {
            let (success, failed) = (report.succeeded.to_string(), report.failed.to_string());
            let first = translated(report.first_error.as_deref().unwrap_or_default(), cx);
            let text = format!(
                "{}\n{}",
                t_args(cx, "contextMenu.batchPastePartialFail", &[("success", &success), ("failed", &failed)]),
                t_args(cx, "contextMenu.tableOperationFailed", &[("message", &first)]),
            );
            Toast::show(text.into(), std::time::Duration::from_millis(FAILURE_MS), cx);
        }
        if let Some(message) = &refresh_error {
            refresh_failed(message, cx);
        }
    }
}
