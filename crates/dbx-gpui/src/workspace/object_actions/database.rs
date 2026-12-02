//! Database and schema actions of the sidebar (P3.2 Task 7).
//!
//! | action | Vue |
//! |---|---|
//! | create (connection row) | `openConnectionNamespaceCreation` `RH:3876-3881`: schema target, SQLite attach, else the database dialog |
//! | create database | `openCreateDatabaseDialog` `RH:3800-3816`, charsets `RH:3903-3935`, `confirmCreateDatabase` `RH:4029-4075`, `applyCreateDatabaseAuthorizationPlan` `RH:4077-4133`, dialogs `SD:144-166,512-622` |
//! | SQLite attach | `attachSqliteDatabaseFile` `RH:3984-4027` |
//! | drop database | `dropDatabase` / `confirmDropDatabase` `RH:4163-4208`, dialog `RH:4946-4960` |
//! | rename database | `openRenameDatabaseDialog` `RH:3022-3029`, preview `RH:3083-3095`, confirm `RH:3134-3182` |
//! | database properties | `RH:3590-3718`, dialog `SD:624-695` |
//! | schema comment | `RH:3720-3786`, dialog `SD:782-806` |
//! | create schema | `confirmCreateSchema` `RH:4210-4241`, dialog `SD:769-780` |
//! | drop schema | `dropSchema` / `confirmDropSchema` `RH:4243-4282`, dialog `RH:5059-5069` |
//!
//! Every write goes through the P3.1 guard (`production.sourceSidebar`). On which database:
//! - drop database, the SQLite attach, the create-database plan and a connection-level schema run on
//!   `""` (Review Focus 5);
//! - a database rename runs as a script on the maintenance database, after the guard and after the
//!   target's pool closed (`beforeExecute`), and stops on "not owner" or prepared transactions;
//! - properties run on the database (`node.database || node.label`), schema writes on `node.database`.
//!
//! A refused guard (R15) shows nothing and runs no follow-up, except where Vue handles it itself: drop
//! database (the dialog closes), create database (the preview stays) and the attach (nothing).
//! Create Database has no user-authorization section (R6). DuckDB "Create file" (R8) and MongoDB (P5)
//! are not run here.

use std::rc::Rc;

use dbx_core::db_admin_sql::{
    build_create_database_sql, build_create_schema_sql, build_drop_database_sql, build_drop_schema_sql,
    build_rename_database_preflight_sql, build_rename_database_sql, build_sqlite_attach_database_sql,
    build_update_database_properties_sql, CreateDatabaseSqlOptions, DatabaseCreationTarget, DatabaseNameSqlOptions,
    DatabasePropertyEditSqlOptions, DatabasePropertyTarget, SchemaNameSqlOptions, SqliteAttachDatabaseSqlOptions,
};
use dbx_core::models::connection::{AttachedDatabaseConfig, ConnectionConfig, DatabaseType};
use dbx_core::types::QueryResult;
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Context, Entity, PathPromptOptions, Window};

use super::super::Workspace;
use super::single::{toast, FAILURE_MS, SUCCESS_MS};
use crate::connection_dialog::footer::on_runtime;
use crate::connections::rules::connection_config_fingerprint;
use crate::i18n::{t, t_args};
use crate::objects::batch::StatementOutcome;
use crate::objects::charset::parse_create_database_charset_metadata;
use crate::objects::db_admin::{
    append_create_database_error_hint, attached_database_name_from_path, build_get_database_comment_sql,
    build_get_schema_comment_sql, connection_namespace_creation, create_database_plan_sql,
    database_charset_properties_sql, database_rename_maintenance_database, editable_database_property_groups,
    parse_rename_preflight, result_column_value, shows_create_database_charset, step_status, supports_schema_comment,
    unique_attached_database_name, DatabasePropertyGroup, NamespaceCreation, StepStatus,
};
use crate::objects::dialogs::create_database::{
    open_create_database_dialog, open_create_database_preview, CreateDatabaseDialog, CreateDatabaseEvent,
    CreateDatabasePreviewDialog, CreateDatabasePreviewEvent, CreateDatabaseStepView,
};
use crate::objects::dialogs::name_prompt::{open_name_prompt, NamePromptEvent, NamePromptSpec};
use crate::objects::dialogs::properties::{
    open_properties_dialog, PropertiesDialog, PropertiesEvent, PropertiesKind, PropertiesPreviewFn, PropertyValues,
};
use crate::objects::dialogs::rename::{open_rename_dialog, PreviewFn, RenameDialog, RenameDialogEvent};
use crate::objects::handoff::may_open_danger_dialog;
use crate::objects::rename::RenamePreview;
use crate::objects::sidebar::{op_target, tree_guarded_sql, tree_node_timeout_secs, ActionOrigin};
use crate::query::executor::{statement_outcomes, Executor, MultiOptions, QueryTarget};
use crate::query::guarded::{run_guarded, run_guarded_sql, Guarded, SqlRunner, WriteGuard};
use crate::query::guards::GuardRequest;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::tables::is_single_database;
use crate::sidebar::view::SelectModifiers;
use crate::tabs::model::{TabId, TabMode};
use crate::widgets::danger_confirm::{open_danger_dialog, DangerConfirm, DangerConfirmEvent};

const FAILED_KEY: &str = "contextMenu.tableOperationFailed";
/// The create-database plan's outer failure toast (`RH:4129`).
const APPLY_FAILURE_MS: u64 = 8_000;
/// `SHOW CHARACTER SET` / `SHOW COLLATION` row caps (`RH:3909`).
const CHARSET_MAX_ROWS: usize = 1_000;
const COLLATION_MAX_ROWS: usize = 10_000;
/// `executeMulti(..., { maxRows: 1000, continueOnError: true })` of the plan step (`RH:4092`).
const PLAN_MAX_ROWS: usize = 1_000;
/// The reserved SQLite aliases (`RH:4007`).
const SQLITE_RESERVED: [&str; 2] = ["main", "temp"];

// ---------------------------------------------------------------------------------------------
// the backend seam

/// An edit of one saved connection.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ConnectionEdit {
    /// `ensureVisibleDatabase` (`CS:3721-3727`).
    VisibleDatabase(String),
    /// The attach: `attached_databases` gains the file (`updateConnection`), then `ensureVisibleDatabase`.
    AttachDatabase { name: String, path: String },
}

/// `appendVisibleDatabaseSelection` (`connectionVisibleDatabases.ts:32-37`): only an explicit list grows.
fn append_visible_database(config: &mut ConnectionConfig, name: &str) -> bool {
    let name = name.trim();
    match config.visible_databases.as_mut() {
        Some(list) if !name.is_empty() && !list.iter().any(|visible| visible == name) => {
            list.push(name.to_string());
            true
        }
        _ => false,
    }
}

/// Applies `edit` to `config`; whether anything changed.
pub(crate) fn apply_connection_edit(config: &mut ConnectionConfig, edit: &ConnectionEdit) -> bool {
    match edit {
        ConnectionEdit::VisibleDatabase(name) => append_visible_database(config, name),
        ConnectionEdit::AttachDatabase { name, path } => {
            config.attached_databases.push(AttachedDatabaseConfig { name: name.clone(), path: path.clone() });
            append_visible_database(config, name);
            true
        }
    }
}

/// The reads, the pool close and the saved-connection edits of the database actions. The writes go
/// through the [`SqlRunner`] (the guard's), except the plan step, whose `executeMulti` options
/// (`continueOnError`, `maxRows`) the runner does not carry.
pub(crate) trait DbAdminBackend {
    /// `connectionStore.ensureConnected`.
    fn ensure_connected(&self, connection_id: &str) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `api.executeQuery(connectionId, database, sql, schema, undefined, { maxRows })`.
    fn query_rows(
        &self,
        target: &QueryTarget,
        sql: String,
        max_rows: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>>;
    /// `api.listDatabases(connectionId)`: the names.
    fn list_databases(&self, config: &ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>>;
    /// `api.closeDatabaseConnection(connectionId, database)`: the pool of one database.
    fn close_database(&self, connection_id: &str, database: &str) -> LocalBoxFuture<'static, Result<(), String>>;
    /// `api.executeMulti(connectionId, database, sql, undefined, undefined, options)`.
    fn execute_multi(
        &self,
        target: &QueryTarget,
        sql: String,
        options: MultiOptions,
    ) -> LocalBoxFuture<'static, Result<Vec<StatementOutcome>, String>>;
    /// Saves `edit` on the connection; the saved config when it changed.
    fn update_connection(
        &self,
        connection_id: &str,
        edit: ConnectionEdit,
    ) -> LocalBoxFuture<'static, Result<Option<ConnectionConfig>, String>>;
}

/// The app's backend: the executor and the connection repository, on the dbx-core runtime.
struct CoreDbAdmin {
    executor: Executor,
    services: Services,
}

impl DbAdminBackend for CoreDbAdmin {
    fn ensure_connected(&self, connection_id: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        let (executor, id) = (self.executor.clone(), connection_id.to_string());
        async move { executor.ensure_connected(&id).await }.boxed_local()
    }

    fn query_rows(
        &self,
        target: &QueryTarget,
        sql: String,
        max_rows: Option<usize>,
    ) -> LocalBoxFuture<'static, Result<QueryResult, String>> {
        let (executor, target) = (self.executor.clone(), target.clone());
        async move { executor.query_rows(&target, sql, max_rows).await }.boxed_local()
    }

    fn list_databases(&self, config: &ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let (executor, config) = (self.executor.clone(), config.clone());
        async move { executor.list_database_names(&config).await }.boxed_local()
    }

    fn close_database(&self, connection_id: &str, database: &str) -> LocalBoxFuture<'static, Result<(), String>> {
        let state = self.services.state.clone();
        let (id, database) = (connection_id.to_string(), database.to_string());
        let task = on_runtime(async move { dbx_app::connect::close_database_connection(&state, &id, &database).await });
        async move { task.await?.map(|_| ()) }.boxed_local()
    }

    fn execute_multi(
        &self,
        target: &QueryTarget,
        sql: String,
        options: MultiOptions,
    ) -> LocalBoxFuture<'static, Result<Vec<StatementOutcome>, String>> {
        let (executor, target) = (self.executor.clone(), target.clone());
        async move {
            let results = executor.execute_multi_statements(&target, sql, options, |_| {}).await?;
            Ok(statement_outcomes(&results))
        }
        .boxed_local()
    }

    fn update_connection(
        &self,
        connection_id: &str,
        edit: ConnectionEdit,
    ) -> LocalBoxFuture<'static, Result<Option<ConnectionConfig>, String>> {
        let (services, id) = (self.services.clone(), connection_id.to_string());
        let task = on_runtime(async move {
            let (mut updated, mut fingerprint_changed) = (None, false);
            services
                .connections()
                .update_each(|config| {
                    if config.id != id {
                        return false;
                    }
                    let before = connection_config_fingerprint(config, "");
                    if !apply_connection_edit(config, &edit) {
                        return false;
                    }
                    fingerprint_changed = connection_config_fingerprint(config, "") != before;
                    updated = Some(config.clone());
                    true
                })
                .await?;
            // `updateConnection` (`CS:3436-3446`): a changed runtime config drops the stored tree rows.
            if fingerprint_changed {
                crate::sidebar::cache::invalidate_connection(&services, &id).await;
            }
            Ok::<_, String>(updated)
        });
        async move { task.await? }.boxed_local()
    }
}

/// Tests answer the reads and edits themselves.
#[cfg(test)]
pub(crate) struct TestDbAdmin(pub(crate) Rc<dyn DbAdminBackend>);

#[cfg(test)]
impl gpui_kit::Global for TestDbAdmin {}

// ---------------------------------------------------------------------------------------------
// helpers

/// `databaseTypeForNode` / `currentDatabaseType`: the effective type.
fn effective_type(config: &ConnectionConfig) -> DatabaseType {
    op_target(config, None).db_type
}

fn timeout_secs(config: &ConnectionConfig, cx: &App) -> u64 {
    let settings = cx.try_global::<EditorSettingsView>().cloned().unwrap_or_else(EditorSettingsView::defaults);
    tree_node_timeout_secs(config, &settings)
}

fn target(connection_id: &str, database: &str, schema: Option<&str>) -> QueryTarget {
    QueryTarget {
        connection_id: connection_id.to_string(),
        database: database.to_string(),
        schema: schema.map(str::to_string),
        catalog: None,
    }
}

/// `node.database` when it is set and not empty.
fn node_database(node: &TreeNode) -> Option<String> {
    node.database.clone().filter(|database| !database.is_empty())
}

/// `node.database || node.label`.
fn database_property_name(node: &TreeNode) -> String {
    node_database(node).unwrap_or_else(|| node.label.clone())
}

/// `node.schema || node.label`.
fn schema_name(node: &TreeNode) -> String {
    node.schema.clone().filter(|schema| !schema.is_empty()).unwrap_or_else(|| node.label.clone())
}

fn failed(message: &str, cx: &mut App) {
    toast(FAILED_KEY, &[("message", message)], FAILURE_MS, cx);
}

/// `databasePropertyEditOptions` (`RH:3610-3632`): the charset group's values, else the comment.
fn database_property_options(
    db_type: DatabaseType,
    driver_profile: Option<String>,
    name: &str,
    groups: &[DatabasePropertyGroup],
    values: &PropertyValues,
) -> Option<DatabasePropertyEditSqlOptions> {
    let base = DatabasePropertyEditSqlOptions {
        database_type: Some(db_type),
        driver_profile,
        target: DatabasePropertyTarget::Database,
        name: name.to_string(),
        charset: None,
        collation: None,
        comment: None,
    };
    if groups.contains(&DatabasePropertyGroup::CharsetCollation) {
        Some(DatabasePropertyEditSqlOptions {
            charset: Some(values.charset.clone()),
            collation: Some(values.collation.clone()),
            ..base
        })
    } else if groups.contains(&DatabasePropertyGroup::DatabaseComment) {
        Some(DatabasePropertyEditSqlOptions { comment: Some(values.comment.clone()), ..base })
    } else {
        None
    }
}

/// The schema comment's update (`RH:3726-3731`, `RH:3771-3776`).
fn schema_comment_options(db_type: DatabaseType, name: &str, comment: &str) -> DatabasePropertyEditSqlOptions {
    DatabasePropertyEditSqlOptions {
        database_type: Some(db_type),
        driver_profile: None,
        target: DatabasePropertyTarget::Schema,
        name: name.to_string(),
        charset: None,
        collation: None,
        comment: Some(comment.to_string()),
    }
}

/// `SHOW CHARACTER SET` and `SHOW COLLATION` on `""`, concurrently (`RH:3909`).
async fn load_charset_metadata(
    admin: &Rc<dyn DbAdminBackend>,
    connection_id: &str,
) -> Result<crate::objects::charset::CharsetMetadata, String> {
    admin.ensure_connected(connection_id).await?;
    let on_server = target(connection_id, "", None);
    let (charsets, collations) = futures::try_join!(
        admin.query_rows(&on_server, "SHOW CHARACTER SET".into(), Some(CHARSET_MAX_ROWS)),
        admin.query_rows(&on_server, "SHOW COLLATION".into(), Some(COLLATION_MAX_ROWS)),
    )?;
    Ok(parse_create_database_charset_metadata(&charsets, &collations))
}

/// How a database rename ended.
#[derive(Debug, PartialEq)]
enum RenameOutcome {
    Applied,
    /// A refused guard (R15).
    Declined,
    /// The inline error.
    Failed(String),
}

impl Workspace {
    /// The database actions' backend: the app's, or a test's.
    fn db_admin(&self, cx: &App) -> Rc<dyn DbAdminBackend> {
        #[cfg(test)]
        if let Some(admin) = cx.try_global::<TestDbAdmin>() {
            return admin.0.clone();
        }
        Rc::new(CoreDbAdmin { executor: self.executor_for(cx), services: cx.global::<Services>().clone() })
    }

    /// The saved connection of `node`.
    fn node_config(&self, node: &TreeNode) -> Option<(String, ConnectionConfig)> {
        let connection_id = node.connection_id.clone()?;
        let config = self.saved_config(&connection_id)?;
        Some((connection_id, config))
    }

    /// A saved edit of one connection: the workspace's and the tree's copies follow.
    fn apply_saved_config(&mut self, config: ConnectionConfig, cx: &mut Context<Self>) {
        if let Some(slot) = self.saved_configs.iter_mut().find(|slot| slot.id == config.id) {
            *slot = config.clone();
        }
        self.sidebar_tree.update(cx, |tree, cx| tree.replace_config(config, cx));
    }

    /// `closeDatabaseConnection` (`CS:4068-4104`) after the pool of `database` closed: its metadata
    /// cache goes (`clearMetadataRuntimeCacheForDatabase`), the tabs on it follow
    /// `disconnectTabHandlingMode`, and its tree row collapses and forgets its rows.
    ///
    /// - `close-tabs` (`closeDatabaseTabs`): the tabs close, asking first for unsaved ones
    ///   (`closeScopedTabsWhere` → `beginBatchClose`);
    /// - `keep-tabs-clear-results` (`releaseDatabaseTabs`): the data and structure tabs close without
    ///   asking (`closeTabsWhere`), the query tabs stay: their transaction rolls back, a running
    ///   execution is cancelled, their client sessions close and their results go;
    /// - `keep-tabs-keep-results` (`rollbackDatabaseTransactions`): the tabs stay with their results;
    ///   the query tabs' transactions roll back and `autoCommit` resets.
    pub(super) fn database_connection_closed(
        &mut self,
        connection_id: &str,
        database: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cache) = cx.try_global::<crate::table_data::TableMetaCache>() {
            cache.invalidate_database(connection_id, database);
        }
        let mode = cx
            .try_global::<EditorSettingsView>()
            .map_or("close-tabs", |settings| settings.disconnect_tab_handling_mode());
        let tabs: Vec<(TabId, bool)> = self
            .tab_store
            .read(cx)
            .tabs()
            .iter()
            .filter(|tab| tab.connection_id == connection_id && tab.database == database)
            .map(|tab| (tab.id.clone(), tab.mode == TabMode::Query))
            .collect();
        match mode {
            "close-tabs" => self.request_close_tabs(tabs.into_iter().map(|(id, _)| id).collect(), window, cx),
            "keep-tabs-clear-results" => {
                for (id, query) in tabs {
                    if !query {
                        self.force_close_tab(&id, cx);
                    } else if let Some(surface) = self.contents.get(&id).and_then(|content| content.query()).cloned() {
                        surface.update(cx, |surface, cx| surface.release_for_disconnect(cx));
                    }
                }
            }
            // GPUI data tabs hold no manual transaction, so only the query tabs have one to roll back.
            "keep-tabs-keep-results" => {
                for (id, _) in tabs {
                    if let Some(surface) = self.contents.get(&id).and_then(|content| content.query()).cloned() {
                        surface.update(cx, |surface, cx| surface.rollback_for_disconnect(cx));
                    }
                }
            }
            _ => {}
        }
        self.sidebar_tree.update(cx, |tree, cx| tree.database_connection_closed(connection_id, database, cx));
    }

    // ---------------------------------------------------------------------------------- create

    /// `openConnectionNamespaceCreation` (`RH:3876-3881`) on a connection row.
    pub(super) fn run_create_namespace(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, config)) = self.node_config(&node) else { return };
        match connection_namespace_creation(&config) {
            Some(NamespaceCreation::Schema) => self.run_create_schema(node, origin, window, cx),
            Some(NamespaceCreation::AttachSqlite) => self.run_attach_sqlite(node, origin, cx),
            Some(NamespaceCreation::Database) => self.run_create_database(node, origin, window, cx),
            // R8 (Lite has no DuckDB sidecar) and P5 (MongoDB): their rows stay disabled.
            Some(NamespaceCreation::AttachDuckDb | NamespaceCreation::MongoDatabase) | None => {}
        }
    }

    /// `openCreateDatabaseDialog` (`RH:3800-3816`): the empty form; its charsets load when it has them.
    fn run_create_database(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((connection_id, config)) = self.node_config(&node) else { return };
        let show_charset = shows_create_database_charset(config.db_type.as_str(), config.driver_profile.as_deref());
        let Some(form) = open_create_database_dialog(show_charset, window, cx) else { return };
        if show_charset {
            // `loadCreateDatabaseCharsetMetadata()` (not awaited).
            let admin = self.db_admin(cx);
            form.update(cx, |form, cx| form.set_charset_loading(true, cx));
            let loading = form.clone();
            cx.spawn(async move |_, cx| {
                let metadata = load_charset_metadata(&admin, &connection_id).await;
                let _ = loading.update(cx, |form, cx| {
                    match metadata {
                        // A form no longer shown keeps what it has (`RH:3910`).
                        Ok(meta) if form.is_shown() => form.apply_charset_metadata(meta, cx),
                        Ok(_) => {}
                        Err(_) => form.use_fallback_charsets(cx),
                    }
                    form.set_charset_loading(false, cx);
                });
            })
            .detach();
        }
        cx.subscribe_in(&form, window, move |this, form, event: &CreateDatabaseEvent, window, cx| {
            if let CreateDatabaseEvent::Preview { name, charset, collation } = event {
                let request = (name.clone(), charset.clone(), collation.clone());
                this.preview_create_database(form.clone(), &node, &config, request, &origin, window, cx);
            }
        })
        .detach();
    }

    /// `confirmCreateDatabase` (`RH:4029-4075`): the one-step plan (R6), then the preview instead of the form.
    #[allow(clippy::too_many_arguments)]
    fn preview_create_database(
        &mut self,
        form: Entity<CreateDatabaseDialog>,
        node: &TreeNode,
        config: &ConnectionConfig,
        (name, charset, collation): (String, String, String),
        origin: &ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let admin = self.db_admin(cx);
        let handle = window.window_handle();
        let (node, config, origin) = (node.clone(), config.clone(), origin.clone());
        cx.spawn(async move |this, cx| {
            let built = async {
                admin.ensure_connected(&config.id).await?;
                build_create_database_sql(CreateDatabaseSqlOptions {
                    database_type: Some(config.db_type),
                    driver_profile: config.driver_profile.clone(),
                    target: Some(DatabaseCreationTarget::Database),
                    parent: None,
                    name: name.clone(),
                    charset: Some(charset),
                    collation: Some(collation),
                })
            }
            .await;
            let sql = match built {
                Ok(sql) => sql,
                Err(message) => return cx.update(|cx| failed(&message, cx)),
            };
            let plan_sql = create_database_plan_sql(&name, &sql);
            let _ = handle.update(cx, |_, window, cx| {
                form.update(cx, |form, cx| form.hide(window, cx));
                let Some(preview) = open_create_database_preview(plan_sql.clone(), window, cx) else { return };
                let _ = this.update(cx, |_, cx| {
                    let form = form.clone();
                    cx.subscribe_in(
                        &preview,
                        window,
                        move |this, preview, event: &CreateDatabasePreviewEvent, window, cx| {
                            match event {
                                CreateDatabasePreviewEvent::Apply => this.apply_create_database(
                                    preview.clone(),
                                    &node,
                                    &config,
                                    &name,
                                    &sql,
                                    &plan_sql,
                                    &origin,
                                    cx,
                                ),
                                // `returnToCreateDatabaseDialog`.
                                CreateDatabasePreviewEvent::Back => {
                                    form.update(cx, |form, cx| form.reshow(window, cx));
                                }
                                CreateDatabasePreviewEvent::Close => {}
                            }
                        },
                    )
                    .detach();
                });
            });
        })
        .detach();
    }

    /// `applyCreateDatabaseAuthorizationPlan` (`RH:4077-4133`): the guard reviews the plan SQL on `""`, the
    /// step runs through `executeMulti` (continue on error, 1000 rows), the result shows under the SQL,
    /// a created database becomes visible and the list reloads, then the status toast.
    #[allow(clippy::too_many_arguments)]
    fn apply_create_database(
        &mut self,
        preview: Entity<CreateDatabasePreviewDialog>,
        node: &TreeNode,
        config: &ConnectionConfig,
        name: &str,
        step_sql: &str,
        plan_sql: &str,
        origin: &ActionOrigin,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        if preview.read(cx).is_applying() {
            return;
        }
        preview.update(cx, |preview, cx| preview.set_applying(true, cx));
        let admin = self.db_admin(cx);
        let guard = WriteGuard::Sql {
            request: GuardRequest { sql: plan_sql.to_string(), config: Some(config.clone()), database: String::new() },
            source_key: origin.production_source_key(),
        };
        let (name, step_sql, db_type) = (name.to_string(), step_sql.to_string(), config.db_type);
        cx.spawn(async move |this, cx| {
            let on_server = target(&connection_id, "", None);
            let multi = admin.clone();
            let options = MultiOptions { max_rows: Some(PLAN_MAX_ROWS), continue_on_error: true, timeout_secs: None };
            let guarded =
                run_guarded(guard, None, cx, move || multi.execute_multi(&on_server, step_sql, options)).await;
            let status = match guarded {
                // `if (!results) return;`: the preview stays for another try.
                Guarded::Cancelled => {
                    let _ = preview.update(cx, |preview, cx| preview.set_applying(false, cx));
                    return;
                }
                Guarded::Done(outcomes) => step_status(&outcomes),
                Guarded::Failed(message) => StepStatus::Failed(message),
            };
            let (hint, label) = cx.update(|cx| {
                (
                    t(cx, "contextMenu.mysqlCreateDatabasePermissionHint").to_string(),
                    t_args(cx, "contextMenu.createDatabaseStep", &[("database", &name)]).to_string(),
                )
            });
            let status = match status {
                StepStatus::Failed(message) => {
                    StepStatus::Failed(append_create_database_error_hint(Some(db_type.as_str()), &message, &hint))
                }
                success => success,
            };
            let created = status == StepStatus::Success;
            let _ = preview.update(cx, |preview, cx| {
                preview.set_results(vec![CreateDatabaseStepView { label, status: status.clone() }], cx)
            });
            if created {
                let followed = async {
                    let saved =
                        admin.update_connection(&connection_id, ConnectionEdit::VisibleDatabase(name.clone())).await?;
                    let refresh = this
                        .update(cx, |this, cx| {
                            if let Some(config) = saved {
                                this.apply_saved_config(config, cx);
                            }
                            this.sidebar_tree.update(cx, |tree, cx| tree.refresh_databases(&connection_id, cx))
                        })
                        .map_err(|error| error.to_string())?;
                    refresh.await
                }
                .await;
                if let Err(message) = followed {
                    let message = append_create_database_error_hint(Some(db_type.as_str()), &message, &hint);
                    cx.update(|cx| toast(FAILED_KEY, &[("message", &message)], APPLY_FAILURE_MS, cx));
                    let _ = preview.update(cx, |preview, cx| preview.set_applying(false, cx));
                    return;
                }
            }
            cx.update(|cx| match status {
                StepStatus::Success => toast("contextMenu.createDatabaseSuccess", &[("name", &name)], SUCCESS_MS, cx),
                // One step: a failure is never partial (`authorizationPlanStatus`).
                StepStatus::Failed(_) => toast("contextMenu.createDatabaseFailed", &[("name", &name)], FAILURE_MS, cx),
            });
            let _ = preview.update(cx, |preview, cx| preview.set_applying(false, cx));
        })
        .detach();
    }

    /// `attachSqliteDatabaseFile` (`RH:3984-4027`): the Open panel, a unique alias, `ATTACH` on `""`, the
    /// file saved on the connection, the list reloaded and the new row selected.
    fn run_attach_sqlite(&mut self, node: TreeNode, origin: ActionOrigin, cx: &mut Context<Self>) {
        let Some((connection_id, config)) = self.node_config(&node) else { return };
        let admin = self.db_admin(cx);
        let runner = self.object_runner(cx);
        let timeout = timeout_secs(&config, cx);
        let receiver =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let path = path.to_string_lossy().into_owned();
            let attached = async {
                admin.ensure_connected(&connection_id).await?;
                let existing = admin.list_databases(&config).await?;
                let base = attached_database_name_from_path(&path, "sqlite_database");
                let name = unique_attached_database_name(&base, &existing, &SQLITE_RESERVED);
                let sql = build_sqlite_attach_database_sql(SqliteAttachDatabaseSqlOptions {
                    path: path.clone(),
                    name: name.clone(),
                });
                let guarded = tree_guarded_sql(&config, "", node.schema.as_deref(), sql, false, timeout, &origin);
                match run_guarded_sql(guarded, runner, None, cx).await {
                    Guarded::Cancelled => return Ok(None),
                    Guarded::Failed(message) => return Err(message),
                    Guarded::Done(_) => {}
                }
                let edit = ConnectionEdit::AttachDatabase { name: name.clone(), path: path.clone() };
                let saved = admin.update_connection(&connection_id, edit).await?;
                // `updateConnection` (`CS:3428-3450`): the attached file is part of the runtime
                // fingerprint, so the session ends and the reload below connects again on the saved
                // config (`loadDatabases` → `ensureConnected`), whose pools attach the file.
                let reconnect = this
                    .update(cx, |this, cx| {
                        let saved = saved?;
                        let changed =
                            connection_config_fingerprint(&config, "") != connection_config_fingerprint(&saved, "");
                        this.apply_saved_config(saved, cx);
                        changed.then(|| this.sidebar_tree.update(cx, |tree, cx| tree.reconnect(&connection_id, cx)))
                    })
                    .map_err(|error| error.to_string())?;
                if let Some(reconnect) = reconnect {
                    reconnect.await?;
                }
                let refresh = this
                    .update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| tree.refresh_databases(&connection_id, cx))
                    })
                    .map_err(|error| error.to_string())?;
                refresh.await?;
                // `selectedTreeNodeId = "${connectionId}:${name}"`.
                let row = format!("{connection_id}:{name}");
                let _ = this.update(cx, |this, cx| {
                    this.sidebar_tree.update(cx, |tree, cx| tree.select(&row, SelectModifiers::default(), cx))
                });
                Ok(Some(name))
            }
            .await;
            cx.update(|cx| match attached {
                Ok(Some(name)) => toast("contextMenu.attachSqliteDatabaseSuccess", &[("name", &name)], SUCCESS_MS, cx),
                Ok(None) => {}
                Err(message) => failed(&message, cx),
            });
        })
        .detach();
    }

    /// The Create Schema dialog (`SD:769-780`) of a database row, or of a connection row whose namespace
    /// is a schema (`isConnectionSchemaCreation`).
    pub(super) fn run_create_schema(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, config)) = self.node_config(&node) else { return };
        let spec = NamePromptSpec {
            title_key: "contextMenu.createSchema",
            placeholder_key: "contextMenu.createSchemaNamePlaceholder",
            initial: String::new(),
            width_px: 400.,
        };
        let Some(dialog) = open_name_prompt(spec, window, cx) else { return };
        cx.subscribe_in(&dialog, window, move |this, _, event: &NamePromptEvent, _, cx| {
            if let NamePromptEvent::Confirm(name) = event {
                this.confirm_create_schema(&node, &config, name.clone(), &origin, cx);
            }
        })
        .detach();
    }

    /// `confirmCreateSchema` (`RH:4210-4241`): a connection-level schema runs on `""` and reloads the
    /// connection's rows; a database's schema runs on the database and reloads its rows.
    fn confirm_create_schema(
        &mut self,
        node: &TreeNode,
        config: &ConnectionConfig,
        name: String,
        origin: &ActionOrigin,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let connection_level = node.node_type == NodeType::Connection
            && connection_namespace_creation(config) == Some(NamespaceCreation::Schema);
        let database = if connection_level { Some(String::new()) } else { node_database(node) };
        let Some(database) = database else { return };
        let (admin, runner, timeout) = (self.db_admin(cx), self.object_runner(cx), timeout_secs(config, cx));
        let (node, config, origin) = (node.clone(), config.clone(), origin.clone());
        cx.spawn(async move |this, cx| {
            let ran = async {
                admin.ensure_connected(&connection_id).await?;
                let sql = build_create_schema_sql(SchemaNameSqlOptions {
                    database_type: Some(effective_type(&config)),
                    name: name.clone(),
                })?;
                let guarded =
                    tree_guarded_sql(&config, &database, node.schema.as_deref(), sql, false, timeout, &origin);
                Ok::<_, String>(run_guarded_sql(guarded, runner, None, cx).await)
            }
            .await;
            match ran {
                Err(message) | Ok(Guarded::Failed(message)) => cx.update(|cx| failed(&message, cx)),
                // R15: nothing ran.
                Ok(Guarded::Cancelled) => {}
                Ok(Guarded::Done(_)) => {
                    cx.update(|cx| toast("contextMenu.createSchemaSuccess", &[("name", &name)], SUCCESS_MS, cx));
                    // `loadDatabases` / `loadSqlServerDatabaseObjects` / `loadSchemas`: the connection's or the
                    // database's rows.
                    let refresh = this.update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| {
                            if connection_level {
                                tree.refresh_databases(&connection_id, cx)
                            } else {
                                tree.refresh_schemas(&connection_id, &database, cx)
                            }
                        })
                    });
                    if let Ok(refresh) = refresh {
                        if let Err(message) = refresh.await {
                            cx.update(|cx| failed(&message, cx));
                        }
                    }
                }
            }
        })
        .detach();
    }

    // ---------------------------------------------------------------------------------- drop

    /// `dropDatabase` / `confirmDropDatabase` (`RH:4163-4208`, dialog `RH:4946-4960`): the DROP runs on
    /// `""` while the dialog shows loading; on success the list reloads (a failed reload removes the
    /// row). The dialog closes when the run settles, whatever the outcome.
    pub(super) fn run_drop_database(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((connection_id, config)) = self.node_config(&node) else { return };
        if node.node_type != NodeType::Database || !may_open_danger_dialog(cx) {
            return;
        }
        let sql = build_drop_database_sql(DatabaseNameSqlOptions {
            database_type: Some(effective_type(&config)),
            name: node.label.clone(),
        });
        let mut spec = DangerConfirm::new(sql.clone());
        spec.title = Some(t(cx, "contextMenu.confirmDropDatabaseTitle"));
        spec.message = Some(t_args(cx, "contextMenu.confirmDropDatabaseMessage", &[("name", &node.label)]));
        spec.confirm_label = Some(t(cx, "contextMenu.dropDatabase"));
        spec.close_on_confirm = false;
        let mut ticket = open_danger_dialog(spec, window, cx);
        let (admin, runner, timeout) = (self.db_admin(cx), self.object_runner(cx), timeout_secs(&config, cx));
        cx.spawn(async move |this, cx| {
            loop {
                match ticket.next().await {
                    None | Some(DangerConfirmEvent::Cancelled) => return,
                    Some(DangerConfirmEvent::Confirmed { .. }) => break,
                    Some(_) => {}
                }
            }
            ticket.update(cx, |dialog, cx| dialog.set_loading(true, cx));
            let ran = async {
                admin.ensure_connected(&connection_id).await?;
                // `{ database: "" }` (`RH:4191`).
                let guarded = tree_guarded_sql(&config, "", node.schema.as_deref(), sql, false, timeout, &origin);
                Ok::<_, String>(run_guarded_sql(guarded, runner, None, cx).await)
            }
            .await;
            match ran {
                Err(message) | Ok(Guarded::Failed(message)) => cx.update(|cx| failed(&message, cx)),
                // `if (!executed) return;`
                Ok(Guarded::Cancelled) => {}
                Ok(Guarded::Done(_)) => {
                    cx.update(|cx| toast("contextMenu.dropDatabaseSuccess", &[("name", &node.label)], SUCCESS_MS, cx));
                    let refresh = this.update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| tree.refresh_databases(&connection_id, cx))
                    });
                    let refreshed = match refresh {
                        Ok(refresh) => refresh.await.is_ok(),
                        Err(_) => false,
                    };
                    if !refreshed {
                        // The DROP succeeded; the stale row goes (`RH:4198-4202`).
                        let _ = this.update(cx, |this, cx| {
                            this.sidebar_tree.update(cx, |tree, cx| tree.remove_tree_node(&node.id, cx))
                        });
                    }
                }
            }
            ticket.close(cx);
        })
        .detach();
    }

    /// `dropSchema` / `confirmDropSchema` (`RH:4243-4282`, dialog `RH:5059-5069`): the dialog closes on
    /// Confirm; the DROP runs on the database; the rows of its parent reload by type. Dameng's
    /// different-DBA rule is not ported (not in Lite).
    pub(super) fn run_drop_schema(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((connection_id, config)) = self.node_config(&node) else { return };
        let Some(database) = node_database(&node) else { return };
        if node.node_type != NodeType::Schema || !may_open_danger_dialog(cx) {
            return;
        }
        let db_type = effective_type(&config);
        let sql =
            build_drop_schema_sql(SchemaNameSqlOptions { database_type: Some(db_type), name: node.label.clone() });
        let mut spec = DangerConfirm::new(sql.clone());
        spec.title = Some(t(cx, "contextMenu.confirmDropSchemaTitle"));
        spec.message = Some(t_args(cx, "contextMenu.confirmDropSchemaMessage", &[("name", &node.label)]));
        spec.confirm_label = Some(t(cx, "contextMenu.dropSchema"));
        let mut ticket = open_danger_dialog(spec, window, cx);
        let (admin, runner, timeout) = (self.db_admin(cx), self.object_runner(cx), timeout_secs(&config, cx));
        cx.spawn(async move |this, cx| {
            loop {
                match ticket.next().await {
                    None | Some(DangerConfirmEvent::Cancelled) => return,
                    Some(DangerConfirmEvent::Confirmed { .. }) => break,
                    Some(_) => {}
                }
            }
            let ran = async {
                admin.ensure_connected(&connection_id).await?;
                let guarded =
                    tree_guarded_sql(&config, &database, node.schema.as_deref(), sql, false, timeout, &origin);
                Ok::<_, String>(run_guarded_sql(guarded, runner, None, cx).await)
            }
            .await;
            match ran {
                Err(message) | Ok(Guarded::Failed(message)) => cx.update(|cx| failed(&message, cx)),
                Ok(Guarded::Cancelled) => {}
                Ok(Guarded::Done(_)) => {
                    cx.update(|cx| toast("contextMenu.dropSchemaSuccess", &[("name", &node.label)], SUCCESS_MS, cx));
                    // SQL Server: the database's objects; a single-database type: the connection's rows;
                    // else the database's schemas.
                    let whole_connection =
                        config.db_type.as_str() != "sqlserver" && is_single_database(db_type.as_str());
                    let refresh = this.update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| {
                            if whole_connection {
                                tree.refresh_databases(&connection_id, cx)
                            } else {
                                tree.refresh_schemas(&connection_id, &database, cx)
                            }
                        })
                    });
                    if let Ok(refresh) = refresh {
                        if let Err(message) = refresh.await {
                            cx.update(|cx| failed(&message, cx));
                        }
                    }
                }
            }
        })
        .detach();
    }

    // ---------------------------------------------------------------------------------- rename

    /// `openRenameDatabaseDialog` (`RH:3022-3029`): the rename dialog seeded with the label, its preview
    /// the rename without the terminate step (`RH:3083-3095`).
    pub(super) fn run_rename_database(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, config)) = self.node_config(&node) else { return };
        if node.node_type != NodeType::Database || node_database(&node).is_none() {
            return;
        }
        let db_type = effective_type(&config);
        let preview: PreviewFn = {
            let label = node.label.clone();
            Rc::new(move |text| {
                let new_name = text.trim();
                if new_name.is_empty() || new_name == label {
                    return RenamePreview::Empty;
                }
                build_rename_database_sql(Some(db_type), &label, new_name, false)
                    .map(RenamePreview::Sql)
                    .unwrap_or(RenamePreview::Empty)
            })
        };
        let Some(dialog) = open_rename_dialog("contextMenu.renameDatabaseTitle", &node.label, preview, window, cx)
        else {
            return;
        };
        cx.subscribe_in(&dialog, window, move |this, dialog, event: &RenameDialogEvent, window, cx| {
            if let RenameDialogEvent::Confirm(new_name) = event {
                this.confirm_rename_database(dialog.clone(), &node, &config, new_name.clone(), &origin, window, cx);
            }
        })
        .detach();
    }

    /// The database path of `confirmRenameObject` (`RH:3134-3182`).
    #[allow(clippy::too_many_arguments)]
    fn confirm_rename_database(
        &mut self,
        dialog: Entity<RenameDialog>,
        node: &TreeNode,
        config: &ConnectionConfig,
        new_name: String,
        origin: &ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        dialog.update(cx, |dialog, cx| dialog.set_error(None, cx));
        let (admin, runner) = (self.db_admin(cx), self.object_runner(cx));
        let handle = window.window_handle();
        let (node, config, origin) = (node.clone(), config.clone(), origin.clone());
        let after_close: Box<dyn FnOnce(&mut AsyncApp)> = {
            let (workspace, connection_id, database) = (cx.entity().downgrade(), config.id.clone(), node.label.clone());
            Box::new(move |cx: &mut AsyncApp| {
                let _ = handle.update(cx, |_, window, cx| {
                    workspace
                        .update(cx, |this, cx| this.database_connection_closed(&connection_id, &database, window, cx))
                });
            })
        };
        cx.spawn(async move |this, cx| {
            let outcome = rename_database(admin, runner, &config, &node, &new_name, &origin, after_close, cx).await;
            match outcome {
                RenameOutcome::Declined => {
                    let _ = dialog.update(cx, |dialog, cx| dialog.set_busy(false, cx));
                }
                RenameOutcome::Failed(message) => {
                    let _ = dialog.update(cx, |dialog, cx| {
                        dialog.set_error(Some(message), cx);
                        dialog.set_busy(false, cx);
                    });
                }
                RenameOutcome::Applied => {
                    cx.update(|cx| {
                        toast(
                            "contextMenu.renameObjectSuccess",
                            &[("oldName", node.label.as_str()), ("newName", new_name.as_str())],
                            SUCCESS_MS,
                            cx,
                        );
                        let _ =
                            handle.update(cx, |_, window, cx| dialog.update(cx, |dialog, cx| dialog.close(window, cx)));
                    });
                    // `RH:3176-3181`: the live row (`findSidebarActionTarget ?? node`) takes the new name in
                    // place, the pin follows it (`replacePinnedTreeNode`) and the row refreshes (`void`).
                    // Vue relabels before it replaces, so the old pin key never matches and the pin is
                    // lost; the row as it was before the relabel is the old node here, so the pin stays.
                    let connection_id = node.connection_id.clone().unwrap_or_default();
                    let _ = this.update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| {
                            let live = tree.live_node(&node.id);
                            let old = live.clone().unwrap_or_else(|| node.clone());
                            let mut renamed = old.clone();
                            renamed.label = new_name.clone();
                            renamed.database = Some(new_name.clone());
                            if live.is_some() {
                                tree.relabel_database(&old.id, &new_name, cx);
                            }
                            tree.replace_pin(&old, &renamed, cx);
                            if live.is_some() {
                                tree.refresh_schemas(&connection_id, &new_name, cx).detach();
                            }
                        })
                    });
                }
            }
        })
        .detach();
    }

    // ---------------------------------------------------------------------------------- properties

    /// `openEditDatabasePropertiesDialog` (`RH:3663-3686`): the dialog loading; the charsets and the
    /// current values (or the comment) load, then the preview.
    pub(super) fn run_edit_database_properties(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((connection_id, config)) = self.node_config(&node) else { return };
        let groups = editable_database_property_groups(&config, &node);
        if groups.is_empty() {
            return;
        }
        let charset = groups.contains(&DatabasePropertyGroup::CharsetCollation);
        let comment = groups.contains(&DatabasePropertyGroup::DatabaseComment);
        let db_type = effective_type(&config);
        let name = database_property_name(&node);
        let preview: PropertiesPreviewFn = {
            let (groups, name, profile) = (groups.clone(), name.clone(), config.driver_profile.clone());
            Rc::new(move |values| {
                database_property_options(db_type, profile.clone(), &name, &groups, values)
                    .and_then(|options| build_update_database_properties_sql(options).ok())
                    .unwrap_or_default()
            })
        };
        let kind = PropertiesKind::Database { charset, comment };
        let Some(dialog) = open_properties_dialog(kind, &node.label, preview, window, cx) else { return };
        let admin = self.db_admin(cx);
        let loading = dialog.clone();
        let load_name = name.clone();
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            if admin.ensure_connected(&connection_id).await.is_ok() {
                if charset {
                    // `loadCreateDatabaseCharsetMetadata("edit")`, then `loadDatabaseCharsetProperties`.
                    let _ = loading.update(cx, |dialog, cx| dialog.set_charset_loading(true, cx));
                    let metadata = load_charset_metadata(&admin, &connection_id).await;
                    let _ = loading.update(cx, |dialog, cx| {
                        match metadata {
                            Ok(meta) if !dialog.is_closed() => dialog.apply_charset_metadata(meta, cx),
                            Ok(_) => {}
                            Err(_) => dialog.use_fallback_charsets(cx),
                        }
                        dialog.set_charset_loading(false, cx);
                    });
                    let sql = database_charset_properties_sql(&load_name);
                    if let Ok(result) = admin.query_rows(&target(&connection_id, &load_name, None), sql, Some(1)).await
                    {
                        let charset = result_column_value(&result, &["charset", "DEFAULT_CHARACTER_SET_NAME"]);
                        let collation = result_column_value(&result, &["collation", "DEFAULT_COLLATION_NAME"]);
                        let _ = loading.update(cx, |dialog, cx| dialog.set_loaded_charset(&charset, &collation, cx));
                    }
                } else if comment {
                    if let Ok(sql) = build_get_database_comment_sql(Some(db_type), &load_name) {
                        let read = admin.query_rows(&target(&connection_id, &load_name, None), sql, Some(1)).await;
                        if let Ok(result) = read {
                            let text = result_column_value(&result, &["comment"]);
                            set_comment(&loading, handle, &text, cx);
                        }
                    }
                }
            }
            // `finally { loading = false }`; the preview follows every change already.
            let _ = loading.update(cx, |dialog, cx| {
                dialog.refresh_preview(cx);
                dialog.set_loading(false, cx);
            });
        })
        .detach();
        cx.subscribe_in(&dialog, window, move |this, dialog, event: &PropertiesEvent, window, cx| {
            if let PropertiesEvent::Confirm(values) = event {
                this.confirm_database_properties(
                    dialog.clone(),
                    &node,
                    &config,
                    &groups,
                    values.clone(),
                    &origin,
                    window,
                    cx,
                );
            }
        })
        .detach();
    }

    /// `confirmEditDatabaseProperties` (`RH:3688-3714`).
    #[allow(clippy::too_many_arguments)]
    fn confirm_database_properties(
        &mut self,
        dialog: Entity<PropertiesDialog>,
        node: &TreeNode,
        config: &ConnectionConfig,
        groups: &[DatabasePropertyGroup],
        values: PropertyValues,
        origin: &ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        if dialog.read(cx).is_loading() {
            return;
        }
        dialog.update(cx, |dialog, cx| dialog.set_loading(true, cx));
        let (admin, runner, timeout) = (self.db_admin(cx), self.object_runner(cx), timeout_secs(config, cx));
        let handle = window.window_handle();
        let name = database_property_name(node);
        let options =
            database_property_options(effective_type(config), config.driver_profile.clone(), &name, groups, &values);
        let (node, config, origin) = (node.clone(), config.clone(), origin.clone());
        cx.spawn(async move |this, cx| {
            let ran = async {
                admin.ensure_connected(&connection_id).await?;
                let Some(options) = options else { return Ok(None) };
                let sql = build_update_database_properties_sql(options)?;
                let guarded = tree_guarded_sql(&config, &name, node.schema.as_deref(), sql, false, timeout, &origin);
                Ok::<_, String>(Some(run_guarded_sql(guarded, runner, None, cx).await))
            }
            .await;
            match ran {
                Err(message) | Ok(Some(Guarded::Failed(message))) => cx.update(|cx| failed(&message, cx)),
                // R15, and no options (`if (!options) return;`).
                Ok(Some(Guarded::Cancelled)) | Ok(None) => {}
                Ok(Some(Guarded::Done(_))) => {
                    cx.update(|cx| {
                        toast("contextMenu.editDatabasePropertiesSuccess", &[("name", &node.label)], SUCCESS_MS, cx);
                        let _ =
                            handle.update(cx, |_, window, cx| dialog.update(cx, |dialog, cx| dialog.close(window, cx)));
                    });
                    let refresh = this.update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| tree.refresh_databases(&connection_id, cx))
                    });
                    if let Ok(refresh) = refresh {
                        if let Err(message) = refresh.await {
                            cx.update(|cx| failed(&message, cx));
                        }
                    }
                }
            }
            let _ = dialog.update(cx, |dialog, cx| dialog.set_loading(false, cx));
        })
        .detach();
    }

    /// `openEditSchemaCommentDialog` (`RH:3742-3763`): the dialog loading; the comment loads (a failure
    /// starts it empty), then the preview.
    pub(super) fn run_edit_schema_comment(
        &mut self,
        node: TreeNode,
        origin: ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((connection_id, config)) = self.node_config(&node) else { return };
        let Some(database) = node_database(&node) else { return };
        let db_type = effective_type(&config);
        if node.node_type != NodeType::Schema || config.read_only || !supports_schema_comment(Some(db_type)) {
            return;
        }
        let name = schema_name(&node);
        let preview: PropertiesPreviewFn = {
            let name = name.clone();
            Rc::new(move |values| {
                build_update_database_properties_sql(schema_comment_options(db_type, &name, &values.comment))
                    .unwrap_or_default()
            })
        };
        let Some(dialog) = open_properties_dialog(PropertiesKind::SchemaComment, &node.label, preview, window, cx)
        else {
            return;
        };
        let admin = self.db_admin(cx);
        let loading = dialog.clone();
        let (load_name, load_database, load_schema) = (name.clone(), database.clone(), node.schema.clone());
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let read = async {
                admin.ensure_connected(&connection_id).await?;
                let sql = build_get_schema_comment_sql(Some(db_type), &load_name)?;
                admin.query_rows(&target(&connection_id, &load_database, load_schema.as_deref()), sql, Some(1)).await
            }
            .await;
            // `catch { schemaCommentText = "" }`.
            let text = read.map(|result| result_column_value(&result, &["comment"])).unwrap_or_default();
            set_comment(&loading, handle, &text, cx);
            let _ = loading.update(cx, |dialog, cx| dialog.set_loading(false, cx));
        })
        .detach();
        cx.subscribe_in(&dialog, window, move |this, dialog, event: &PropertiesEvent, window, cx| {
            if let PropertiesEvent::Confirm(values) = event {
                this.confirm_schema_comment(
                    dialog.clone(),
                    &node,
                    &config,
                    values.comment.clone(),
                    &origin,
                    window,
                    cx,
                );
            }
        })
        .detach();
    }

    /// `confirmEditSchemaComment` (`RH:3765-3786`).
    #[allow(clippy::too_many_arguments)]
    fn confirm_schema_comment(
        &mut self,
        dialog: Entity<PropertiesDialog>,
        node: &TreeNode,
        config: &ConnectionConfig,
        comment: String,
        origin: &ActionOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(database) = node_database(node) else { return };
        if dialog.read(cx).is_loading() {
            return;
        }
        dialog.update(cx, |dialog, cx| dialog.set_loading(true, cx));
        let (admin, runner, timeout) = (self.db_admin(cx), self.object_runner(cx), timeout_secs(config, cx));
        let handle = window.window_handle();
        let options = schema_comment_options(effective_type(config), &schema_name(node), &comment);
        let (node, config, origin) = (node.clone(), config.clone(), origin.clone());
        cx.spawn(async move |this, cx| {
            let ran = async {
                admin.ensure_connected(&connection_id).await?;
                let sql = build_update_database_properties_sql(options)?;
                let guarded =
                    tree_guarded_sql(&config, &database, node.schema.as_deref(), sql, false, timeout, &origin);
                Ok::<_, String>(run_guarded_sql(guarded, runner, None, cx).await)
            }
            .await;
            match ran {
                Err(message) | Ok(Guarded::Failed(message)) => cx.update(|cx| failed(&message, cx)),
                Ok(Guarded::Cancelled) => {}
                Ok(Guarded::Done(_)) => {
                    cx.update(|cx| {
                        toast("contextMenu.editSchemaCommentSuccess", &[("name", &node.label)], SUCCESS_MS, cx);
                        let _ =
                            handle.update(cx, |_, window, cx| dialog.update(cx, |dialog, cx| dialog.close(window, cx)));
                    });
                    let refresh = this.update(cx, |this, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| tree.refresh_schemas(&connection_id, &database, cx))
                    });
                    if let Ok(refresh) = refresh {
                        if let Err(message) = refresh.await {
                            cx.update(|cx| failed(&message, cx));
                        }
                    }
                }
            }
            let _ = dialog.update(cx, |dialog, cx| dialog.set_loading(false, cx));
        })
        .detach();
    }
}

/// Puts `text` in the dialog's comment (the textarea needs the dialog's window).
fn set_comment(dialog: &Entity<PropertiesDialog>, window: AnyWindowHandle, text: &str, cx: &mut AsyncApp) {
    let text = text.to_string();
    cx.update(|cx| {
        let _ =
            window.update(cx, |_, window, cx| dialog.update(cx, |dialog, cx| dialog.set_comment(&text, window, cx)));
    });
}

/// The database path of `confirmRenameObject` (`RH:3134-3176`): connect; the preflight on the maintenance
/// database; "not owner" and prepared transactions stop with an inline error; the rename script (with the
/// terminate step when other sessions are connected) runs guarded on the maintenance database, the
/// target's pool closed first (`beforeExecute`); `after_close` then applies the rest of
/// `closeDatabaseConnection` (the tab policy, the caches, the row).
#[allow(clippy::too_many_arguments)]
async fn rename_database(
    admin: Rc<dyn DbAdminBackend>,
    runner: Rc<dyn SqlRunner>,
    config: &ConnectionConfig,
    node: &TreeNode,
    new_name: &str,
    origin: &ActionOrigin,
    after_close: Box<dyn FnOnce(&mut AsyncApp)>,
    cx: &mut AsyncApp,
) -> RenameOutcome {
    let db_type = effective_type(config);
    let label = node.label.clone();
    let built = async {
        admin.ensure_connected(&config.id).await?;
        let maintenance = database_rename_maintenance_database(config.database.as_deref(), &label);
        let preflight_sql = build_rename_database_preflight_sql(Some(db_type), &label)?;
        let result = admin.query_rows(&target(&config.id, &maintenance, None), preflight_sql, None).await?;
        let preflight = parse_rename_preflight(&result);
        if !preflight.is_owner {
            let message = cx.update(|cx| t_args(cx, "contextMenu.renameDatabaseNotOwner", &[("name", &label)]));
            return Err(message.to_string());
        }
        if preflight.prepared_transactions > 0 {
            let count = preflight.prepared_transactions.to_string();
            let message = cx.update(|cx| {
                t_args(cx, "contextMenu.renameDatabasePreparedTransactions", &[("name", &label), ("count", &count)])
            });
            return Err(message.to_string());
        }
        let sql = build_rename_database_sql(Some(db_type), &label, new_name, preflight.active_connections > 0)?;
        Ok((maintenance, sql))
    }
    .await;
    let (maintenance, sql) = match built {
        Ok(built) => built,
        Err(message) => return RenameOutcome::Failed(message),
    };
    let guard = WriteGuard::Sql {
        request: GuardRequest { sql: sql.clone(), config: Some(config.clone()), database: maintenance.clone() },
        source_key: origin.production_source_key(),
    };
    let script_target = target(&config.id, &maintenance, node.schema.as_deref());
    let connection_id = config.id.clone();
    let mut close_cx = cx.clone();
    let execute = move || -> LocalBoxFuture<'static, Result<i64, String>> {
        async move {
            // `beforeExecute: () => connectionStore.closeDatabaseConnection(connectionId, node.label)`.
            admin.close_database(&connection_id, &label).await?;
            after_close(&mut close_cx);
            runner.execute_script(&script_target, sql).await
        }
        .boxed_local()
    };
    match run_guarded(guard, None, cx, execute).await {
        Guarded::Done(_) => RenameOutcome::Applied,
        Guarded::Cancelled => RenameOutcome::Declined,
        Guarded::Failed(message) => RenameOutcome::Failed(message),
    }
}
