//! Duplicate Structure on a table row (P3.2 Task 4).
//!
//! | step | Vue |
//! |---|---|
//! | open, seed `<label>_copy`, VictoriaMetrics refused | `duplicateStructure` `RH:4284-4290`, `isDuplicateStructureSource` `RH:4292-4294` |
//! | dialog | `SD:464-475` (width 400, Confirm disabled when blank, Enter confirms) |
//! | confirm | `confirmDuplicateStructure` `RH:4296-4326`: the dialog closes first, then connect, plan, guarded run |
//! | plan | `buildDuplicateTableStructurePlan` (`objects::duplicate`) |
//!
//! On success the toast `duplicateStructureSuccess {name}` (3000 ms) shows, then the parent list reloads
//! (`refreshTableList`). Any failure, the reload included, toasts `tableOperationFailed {message}`
//! (5000 ms). A refused guard (R15) shows nothing and reloads nothing.

use std::rc::Rc;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::{AsyncApp, Context, Window};

use super::super::Workspace;
use super::single::{toast, FAILURE_MS, SUCCESS_MS};
use crate::connections::identifier_quote::connection_identifier_quote;
use crate::connections::rules::effective_database_type;
use crate::objects::dialogs::name_prompt::{open_name_prompt, NamePromptEvent, NamePromptSpec};
use crate::objects::duplicate::{
    build_duplicate_table_structure_plan, CoreMetadataSource, DuplicatePlanOptions, TableMetadataSource,
};
use crate::objects::sidebar::{op_target, tree_guarded_sql, tree_node_timeout_secs, ActionOrigin};
use crate::query::executor::Executor;
use crate::query::guarded::{run_guarded_sql, Guarded, SqlRunner};
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::{NodeType, TreeNode};

/// `sm:max-w-[400px]` (`SD:465`).
const DUPLICATE_DIALOG_WIDTH: f32 = 400.;
const FAILED_KEY: &str = "contextMenu.tableOperationFailed";

/// Tests answer the source's metadata themselves; no connection is made.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestMetadataSource(pub(crate) Rc<dyn TableMetadataSource>);

#[cfg(test)]
impl gpui_kit::Global for TestMetadataSource {}

/// How one duplicate ended.
#[derive(Debug, PartialEq)]
enum DuplicateOutcome {
    Applied,
    /// A refused guard (R15): nothing ran and nothing is reported.
    Declined,
    Failed(String),
}

/// `isDuplicateStructureSource` (`RH:4292-4294`): a table with a connection and a database.
fn is_duplicate_structure_source(node: &TreeNode) -> bool {
    node.node_type == NodeType::Table
        && node.connection_id.as_deref().is_some_and(|id| !id.is_empty())
        && node.database.as_deref().is_some_and(|database| !database.is_empty())
}

/// `databaseTypeForNode(node) === "victoriametrics"` (`RH:4286`, `:4300`).
fn is_victoriametrics(config: &ConnectionConfig) -> bool {
    effective_database_type(config) == "victoriametrics"
}

/// What `confirmDuplicateStructure` needs, gathered on the UI thread.
struct DuplicateRun {
    runner: Rc<dyn SqlRunner>,
    /// `None` in tests that answer the metadata themselves (no connect).
    connect: Option<Executor>,
    metadata: Rc<dyn TableMetadataSource>,
    config: ConnectionConfig,
    database: String,
    options: DuplicatePlanOptions,
    timeout_secs: u64,
    origin: ActionOrigin,
}

/// `RH:4303-4320`: connect, build the plan, run it guarded (a script when the plan says so).
async fn duplicate_structure(run: DuplicateRun, cx: &mut AsyncApp) -> DuplicateOutcome {
    let DuplicateRun { runner, connect, metadata, config, database, options, timeout_secs, origin } = run;
    if let Some(executor) = connect {
        if let Err(message) = executor.ensure_connected(&config.id).await {
            return DuplicateOutcome::Failed(message);
        }
    }
    let schema = options.schema.clone();
    let plan = match build_duplicate_table_structure_plan(options, metadata.as_ref()).await {
        Ok(plan) => plan,
        Err(message) => return DuplicateOutcome::Failed(message),
    };
    let guarded = tree_guarded_sql(
        &config,
        &database,
        schema.as_deref(),
        plan.sql,
        plan.execute_as_script,
        timeout_secs,
        &origin,
    );
    match run_guarded_sql(guarded, runner, None, cx).await {
        Guarded::Done(_) => DuplicateOutcome::Applied,
        Guarded::Cancelled => DuplicateOutcome::Declined,
        Guarded::Failed(message) => DuplicateOutcome::Failed(message),
    }
}

impl Workspace {
    /// `duplicateStructure` (`RH:4284-4290`): the name dialog opens seeded with `<label>_copy`.
    pub(super) fn run_duplicate_structure(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !is_duplicate_structure_source(&node) {
            return;
        }
        let Some(config) = node.connection_id.as_deref().and_then(|id| self.saved_config(id)) else { return };
        if is_victoriametrics(&config) {
            return;
        }
        let spec = NamePromptSpec {
            title_key: "contextMenu.duplicateNameTitle",
            placeholder_key: "contextMenu.duplicateNamePlaceholder",
            initial: format!("{}_copy", node.label),
            width_px: DUPLICATE_DIALOG_WIDTH,
        };
        let Some(dialog) = open_name_prompt(spec, window, cx) else { return };
        cx.subscribe_in(&dialog, window, move |this, _, event: &NamePromptEvent, _, cx| {
            if let NamePromptEvent::Confirm(new_name) = event {
                this.confirm_duplicate_structure(&node, &config, new_name.clone(), &origin, cx);
            }
        })
        .detach();
    }

    /// `confirmDuplicateStructure` (`RH:4296-4326`) after the dialog closed with a trimmed, non-blank name.
    fn confirm_duplicate_structure(
        &mut self,
        node: &TreeNode,
        config: &ConnectionConfig,
        new_name: String,
        origin: &ActionOrigin,
        cx: &mut Context<Self>,
    ) {
        let (Some(connection_id), Some(database)) = (node.connection_id.clone(), node.database.clone()) else {
            return;
        };
        if is_victoriametrics(config) {
            return;
        }
        let settings = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
        let identifier_quote = connection_identifier_quote(Some(config));
        let options = DuplicatePlanOptions {
            database_type: Some(op_target(config, identifier_quote.clone()).db_type),
            schema: node.schema.clone(),
            source_name: node.label.clone(),
            target_name: new_name.clone(),
            table_comment: node.comment.clone(),
            identifier_quote,
            source_columns: None,
        };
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
                    connection_id.clone(),
                    database.clone(),
                    node.catalog.clone(),
                ));
                (metadata, Some(executor))
            }
        };
        let run = DuplicateRun {
            runner: self.object_runner(cx),
            connect,
            metadata,
            config: config.clone(),
            database: database.clone(),
            options,
            timeout_secs: tree_node_timeout_secs(config, &settings),
            origin: origin.clone(),
        };
        let schema = node.schema.clone();
        cx.spawn(async move |this, cx| {
            match duplicate_structure(run, cx).await {
                DuplicateOutcome::Declined => {}
                DuplicateOutcome::Failed(message) => {
                    cx.update(|cx| toast(FAILED_KEY, &[("message", message.as_str())], FAILURE_MS, cx));
                }
                DuplicateOutcome::Applied => {
                    cx.update(|cx| {
                        toast("contextMenu.duplicateStructureSuccess", &[("name", new_name.as_str())], SUCCESS_MS, cx)
                    });
                    // `refreshTableList(node)`: a failed reload lands in the same `catch` (`RH:4322-4324`).
                    let refresh = this.update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| {
                            tree.refresh_object_list(&connection_id, &database, schema.as_deref(), None, cx)
                        })
                    });
                    let refreshed = match refresh {
                        Ok(refresh) => refresh.await,
                        Err(_) => Ok(()),
                    };
                    if let Err(message) = refreshed {
                        cx.update(|cx| toast(FAILED_KEY, &[("message", message.as_str())], FAILURE_MS, cx));
                    }
                }
            }
        })
        .detach();
    }
}
