//! What the tree view asks of the outside world: connect, disconnect and load a row's children.
//!
//! The view never talks to dbx-core itself. [`ServicesBackend`] is the app's implementation (the
//! P2.2 connect flow and `dbx_app::connect::disconnect`); tests plug in a scripted one. Futures run
//! wherever the backend puts them: [`ServicesBackend`] moves the work onto the dbx-core runtime
//! (`services::runtime()`), the view only awaits the result on the foreground executor.

use std::sync::Arc;

use dbx_core::db::ColumnInfo;
use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use serde_json::Value;

use crate::connection_dialog::footer::on_runtime;
use crate::connections::connect_flow::{connect_with_prompt, PasswordAnswer, PasswordPrompter};
use crate::connections::service;
use crate::services::{boxed_future, Services};
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::loader::{self, Cached, LoadContext};
use crate::sidebar::node::TreeNode;
use crate::sidebar::table_name_filter::{self, TableNameFilter, TableNameFilters};
use crate::sidebar::template_data;

/// How a row's children are loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadMode {
    /// A stored row renders at once and refreshes in the background when it is stale.
    Cached,
    /// `force: true`: skip the stored row, load and store.
    Force,
    /// A refresh action: clear the stored rows under the node, then load with `force`.
    Refresh,
}

/// The outcome of [`SidebarBackend::load_children_swr`]: the rows to show now and, when they came
/// from the persisted cache and are due a refresh, the load that produces the fresh rows.
pub struct SwrLoad {
    pub children: Option<Vec<TreeNode>>,
    pub revalidate: Option<BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>>>,
}

pub trait SidebarBackend: 'static {
    /// `connectionStore.connect` (CS:3897-3971): resolves to the connection id. A cancelled
    /// attempt may resolve to either result; the view drops it by its attempt counter.
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>>;

    /// `connectionStore.disconnect` (CS:3994): ends the session and any attempt in flight.
    fn disconnect(&self, connection_id: String) -> BoxFuture<'static, Result<(), String>>;

    /// A row's children. `Ok(None)` means "nothing to load here" (a leaf, or a connection type
    /// whose children arrive in a later phase).
    fn load_children(
        &self,
        config: ConnectionConfig,
        node: TreeNode,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>>;

    /// [`Self::load_children`] with the persisted tree cache in front (stale-while-revalidate).
    /// A backend without a cache loads fresh and has nothing to revalidate.
    fn load_children_swr(
        &self,
        config: ConnectionConfig,
        node: TreeNode,
        _mode: LoadMode,
    ) -> BoxFuture<'static, Result<SwrLoad, String>> {
        let load = self.load_children(config, node);
        Box::pin(async move { Ok(SwrLoad { children: load.await?, revalidate: None }) })
    }

    /// A sidebar-search load of an object folder: only the objects matching `filter`, fresh (no
    /// cache read, nothing stored). Backends without a filter list everything.
    fn load_filtered(
        &self,
        config: ConnectionConfig,
        node: TreeNode,
        _filter: String,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        self.load_children(config, node)
    }

    /// "Load more": the folder's whole new child list after the page at `offset`.
    fn load_next_page(
        &self,
        _config: ConnectionConfig,
        _folder: TreeNode,
        _offset: usize,
    ) -> BoxFuture<'static, Result<Vec<TreeNode>, String>> {
        Box::pin(async { Err("Paging is unavailable".to_string()) })
    }

    /// "Expand All": every remaining page of the folder.
    fn load_all_pages(
        &self,
        _config: ConnectionConfig,
        _folder: TreeNode,
    ) -> BoxFuture<'static, Result<Vec<TreeNode>, String>> {
        Box::pin(async { Err("Paging is unavailable".to_string()) })
    }

    /// `api.saveSidebarLayout` (`ConnectionRepository::save_layout`): the whole layout JSON.
    fn save_layout(&self, _layout: Value) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// `api.savePinnedTreeNodeIds` (`Storage::save_pinned_tree_node_ids`): the ordered pin keys.
    /// Calls are applied in the order they were made.
    fn save_pinned(&self, _ids: Vec<String>) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// `connectionStore.renameConnection`: the saved connection keeps everything but its name
    /// (`ConnectionRepository::upsert`; secrets are not touched).
    fn rename_connection(&self, _connection_id: String, _name: String) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// `service::delete_connections` for the connections of a deleted group, then a disconnect of
    /// each. `settings` is the live editor-settings copy the timeout-inheritance ids are pruned
    /// in; the pruned copy comes back for the caller to merge.
    fn delete_connections(
        &self,
        _connection_ids: Vec<String>,
        settings: Option<EditorSettingsView>,
    ) -> BoxFuture<'static, Result<Option<EditorSettingsView>, String>> {
        Box::pin(async move { Ok(settings) })
    }

    /// `setDefaultDatabase` / `clearDefaultDatabase` / `setDefaultSchema` / `clearDefaultSchema`
    /// (CS:3565-3610): the saved connection's `database` or `default_schema` changes
    /// (`ConnectionRepository::update_each`; secrets are not touched). When the runtime fingerprint
    /// changed the persisted tree rows of the connection are dropped (`updateConnection`).
    fn set_connection_default(
        &self,
        _connection_id: String,
        _edit: DefaultEdit,
    ) -> BoxFuture<'static, Result<DefaultOutcome, String>> {
        Box::pin(async { Ok(DefaultOutcome::default()) })
    }

    /// `connectionStore.setRedisDatabaseAlias` (`CS:3614-3641`): the Redis connection's alias for `db`
    /// is set (`Some`) or removed (`None`) and the saved map is returned. Only the Redis connection is
    /// edited (`ConnectionRepository::update_each`; secrets are not touched).
    fn set_redis_database_alias(
        &self,
        _connection_id: String,
        _db: u32,
        _alias: Option<String>,
    ) -> BoxFuture<'static, Result<crate::redis::alias::Aliases, String>> {
        Box::pin(async { Err("Redis aliases are not available".to_string()) })
    }

    /// `api.forgetSessionCredential`: the run-time password of a `save_password = false` connection.
    /// Fails when the connection has none.
    fn forget_session_credential(&self, _connection_id: String) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// `api.closeDatabaseConnection`: closes the pool of one database of a connection.
    fn close_database_connection(
        &self,
        _connection_id: String,
        _database: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// `getDatabaseOptions(connectionId)` (`useDatabaseOptions.ts`): the database names a new
    /// query defaults from. The connection is opened first.
    fn database_options(&self, _config: ConnectionConfig) -> BoxFuture<'static, Result<Vec<String>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// The tree's object display (`sidebarObjectDisplay`): loads list the tables of a database or
    /// schema row directly while it is `simple`.
    fn set_simple_display(&self, _simple: bool) {}

    /// `api.connectionFinalProxyPort` (src-tauri `connection_final_proxy_port`): the local port the
    /// connection's transport chain ends on, opening the tunnels when needed.
    fn final_proxy_port(&self, _config: ConnectionConfig) -> BoxFuture<'static, Result<u16, String>> {
        Box::pin(async { Err("Connection has no configured transport layers".to_string()) })
    }

    /// `loadSidebarTableNameFilters`: the stored table-name filters (app-state key
    /// [`crate::sidebar::table_name_filter::STORAGE_KEY`]).
    fn load_table_name_filters(&self) -> BoxFuture<'static, Result<TableNameFilters, String>> {
        Box::pin(async { Ok(TableNameFilters::default()) })
    }

    /// `setSidebarTableNameFilter`: stores (or, when empty, deletes) the filter of one scope.
    fn save_table_name_filter(
        &self,
        _scope_key: String,
        _filter: TableNameFilter,
    ) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// `api.listSchemas` after `ensureConnected` (the Visible Schemas dialog's list).
    fn list_schemas(
        &self,
        _config: ConnectionConfig,
        _database: String,
    ) -> BoxFuture<'static, Result<Vec<String>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// `loadVisibleDatabaseNames` for a saved connection: connects, then lists.
    fn list_object_names(&self, _config: ConnectionConfig) -> BoxFuture<'static, Result<Vec<String>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// `setVisibleDatabaseFilter` / `clearVisibleDatabases` (`filter` `None`).
    fn set_visible_databases(
        &self,
        _connection_id: String,
        _filter: Option<(Vec<String>, Vec<String>)>,
    ) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// `connectionStore.setVisibleSchemas` / `clearVisibleSchemas` (`schemas` `None`): the saved
    /// connection's `visible_schemas[database]` changes (`ConnectionRepository::update_each`;
    /// secrets are not touched) and its persisted tree rows are dropped.
    fn set_visible_schemas(
        &self,
        _connection_id: String,
        _database: String,
        _schemas: Option<Vec<String>>,
    ) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// The columns a Generate SQL template lists (`loadTemplateContext`); none on a failure.
    fn template_columns(&self, _config: ConnectionConfig, _node: TreeNode) -> BoxFuture<'static, Vec<ColumnInfo>> {
        Box::pin(async { Vec::new() })
    }
}

/// What the default-database / default-schema entries change.
#[derive(Clone, Debug, PartialEq)]
pub enum DefaultEdit {
    Database(Option<String>),
    Schema(Option<String>),
}

/// The result of [`SidebarBackend::set_connection_default`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultOutcome {
    /// The saved connection changed (a no-op edit leaves it alone).
    pub changed: bool,
    /// `connectionConfigFingerprint` changed: the runtime must reconnect and reload.
    pub fingerprint_changed: bool,
}

/// A prompter for windows without the prompt queue: every request is cancelled.
struct NoPrompter;

impl PasswordPrompter for NoPrompter {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

/// Per connection, how many times it was disconnected. A load keeps the count it started with and
/// does not open a new connection once the count moved (a disconnect meanwhile wins).
#[derive(Clone, Default)]
struct Epochs(Arc<std::sync::Mutex<std::collections::HashMap<String, u64>>>);

/// "No disconnect since this load was asked for".
type StillCurrent = Arc<dyn Fn() -> bool + Send + Sync>;

impl Epochs {
    fn bump(&self, id: &str) {
        if let Ok(mut map) = self.0.lock() {
            *map.entry(id.to_string()).or_default() += 1;
        }
    }

    fn guard(&self, id: &str) -> StillCurrent {
        let read =
            |epochs: &Epochs, id: &str| epochs.0.lock().map(|map| map.get(id).copied().unwrap_or(0)).unwrap_or(0);
        let (epochs, id) = (self.clone(), id.to_string());
        let at = read(&epochs, &id);
        Arc::new(move || read(&epochs, &id) == at)
    }
}

/// The app's backend over [`Services`].
pub struct ServicesBackend {
    services: Services,
    prompter: Arc<dyn PasswordPrompter>,
    /// Orders the pinned-list saves.
    pin_order: Arc<tokio::sync::Mutex<()>>,
    /// Bumped by every disconnect, so a load asked for earlier does not reconnect.
    epochs: Epochs,
    /// `sidebarObjectDisplay === "simple"` (the tree sets it, [`SidebarBackend::set_simple_display`]).
    simple: Arc<std::sync::atomic::AtomicBool>,
}

impl ServicesBackend {
    /// `prompter` is the password prompt queue (`PasswordPromptQueue::global`), if installed.
    pub fn new(services: Services, prompter: Option<Arc<dyn PasswordPrompter>>) -> Self {
        Self {
            services,
            prompter: prompter.unwrap_or_else(|| Arc::new(NoPrompter)),
            pin_order: Arc::default(),
            epochs: Epochs::default(),
            simple: Arc::default(),
        }
    }
}

impl SidebarBackend for ServicesBackend {
    fn connect(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        let services = self.services.clone();
        let prompter = self.prompter.clone();
        let task =
            on_runtime(async move { boxed_future(|| connect_with_prompt(&services, config, prompter.as_ref())).await });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn disconnect(&self, connection_id: String) -> BoxFuture<'static, Result<(), String>> {
        self.epochs.bump(&connection_id);
        let state = self.services.state.clone();
        let task = on_runtime(async move { dbx_app::connect::disconnect(&state, &connection_id, None).await });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    /// A fresh load (no cache read), for callers that want the rows as the database has them.
    fn load_children(
        &self,
        config: ConnectionConfig,
        node: TreeNode,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        let current = self.epochs.guard(node.connection_id.as_deref().unwrap_or(&config.id));
        let simple = self.simple.load(std::sync::atomic::Ordering::Relaxed);
        let task =
            on_runtime(cached_load(self.services.clone(), self.prompter.clone(), config, node, true, current, simple));
        Box::pin(async move { Ok(task.await.and_then(|result| result)?.children) })
    }

    fn load_children_swr(
        &self,
        config: ConnectionConfig,
        node: TreeNode,
        mode: LoadMode,
    ) -> BoxFuture<'static, Result<SwrLoad, String>> {
        let services = self.services.clone();
        let prompter = self.prompter.clone();
        let current = self.epochs.guard(node.connection_id.as_deref().unwrap_or(&config.id));
        let simple = self.simple.load(std::sync::atomic::Ordering::Relaxed);
        Box::pin(async move {
            if mode == LoadMode::Refresh {
                let (services, node) = (services.clone(), node.clone());
                on_runtime(async move { crate::sidebar::cache::invalidate_node(&services, &node).await }).await?;
            }
            let first = on_runtime(cached_load(
                services.clone(),
                prompter.clone(),
                config.clone(),
                node.clone(),
                mode != LoadMode::Cached,
                current.clone(),
                simple,
            ))
            .await
            .and_then(|result| result)?;
            let revalidate = first.revalidate.then(|| {
                // Starts now, on the runtime; the view applies the result when it arrives.
                let task = on_runtime(cached_load(services, prompter, config, node, true, current, simple));
                Box::pin(async move { Ok(task.await.and_then(|result| result)?.children) })
                    as BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>>
            });
            Ok(SwrLoad { children: first.children, revalidate })
        })
    }

    fn load_filtered(
        &self,
        config: ConnectionConfig,
        node: TreeNode,
        filter: String,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        let (services, prompter) = (self.services.clone(), self.prompter.clone());
        let current = self.epochs.guard(&config.id);
        let simple = self.simple.load(std::sync::atomic::Ordering::Relaxed);
        let task = on_runtime(async move {
            let ctx = load_context(&services, &config, simple).await;
            ensure_connected(&services, &config, prompter.as_ref(), current.as_ref()).await?;
            Ok::<_, String>(boxed_future(|| loader::load_filtered(&services, &ctx, &node, &filter)).await?.nodes())
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn load_next_page(
        &self,
        config: ConnectionConfig,
        folder: TreeNode,
        offset: usize,
    ) -> BoxFuture<'static, Result<Vec<TreeNode>, String>> {
        let (services, prompter) = (self.services.clone(), self.prompter.clone());
        let current = self.epochs.guard(&config.id);
        let simple = self.simple.load(std::sync::atomic::Ordering::Relaxed);
        let task = on_runtime(async move {
            let ctx = load_context(&services, &config, simple).await;
            ensure_connected(&services, &config, prompter.as_ref(), current.as_ref()).await?;
            let rows = boxed_future(|| loader::load_next_page(&services, &ctx, &folder, offset)).await?;
            loader::cache_folder_rows(&services, &config, &folder, &rows, simple).await;
            Ok::<_, String>(rows)
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn load_all_pages(
        &self,
        config: ConnectionConfig,
        folder: TreeNode,
    ) -> BoxFuture<'static, Result<Vec<TreeNode>, String>> {
        let (services, prompter) = (self.services.clone(), self.prompter.clone());
        let current = self.epochs.guard(&config.id);
        let simple = self.simple.load(std::sync::atomic::Ordering::Relaxed);
        let task = on_runtime(async move {
            let ctx = load_context(&services, &config, simple).await;
            ensure_connected(&services, &config, prompter.as_ref(), current.as_ref()).await?;
            let rows = boxed_future(|| loader::load_all_pages(&services, &ctx, &folder)).await?;
            loader::cache_folder_rows(&services, &config, &folder, &rows, simple).await;
            Ok::<_, String>(rows)
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn database_options(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<Vec<String>, String>> {
        let (services, prompter) = (self.services.clone(), self.prompter.clone());
        let current = self.epochs.guard(&config.id);
        let task = on_runtime(async move {
            ensure_connected(&services, &config, prompter.as_ref(), current.as_ref()).await?;
            template_data::database_options(&services, &config).await
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn template_columns(&self, config: ConnectionConfig, node: TreeNode) -> BoxFuture<'static, Vec<ColumnInfo>> {
        let services = self.services.clone();
        let task = on_runtime(async move { template_data::template_columns(&services, &config, &node).await });
        Box::pin(async move { task.await.unwrap_or_default() })
    }

    fn save_layout(&self, layout: Value) -> BoxFuture<'static, Result<(), String>> {
        let repository = self.services.connections().clone();
        let task = on_runtime(async move { repository.save_layout(&layout).await });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn save_pinned(&self, ids: Vec<String>) -> BoxFuture<'static, Result<(), String>> {
        let storage = self.services.storage.clone();
        let order = self.pin_order.clone();
        // The lock is taken in call order (tokio's mutex is fair), so an older request never
        // lands after a newer one (connectionStore.ts:1459-1466).
        let task = on_runtime(async move {
            let _turn = order.lock().await;
            storage.save_pinned_tree_node_ids(&ids).await
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn rename_connection(&self, connection_id: String, name: String) -> BoxFuture<'static, Result<(), String>> {
        let repository = self.services.connections().clone();
        let task = on_runtime(async move {
            let Some(mut config) = repository.get(&connection_id).await? else {
                return Err(format!("Connection not found: {connection_id}"));
            };
            config.name = name;
            repository.upsert(config).await
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn delete_connections(
        &self,
        connection_ids: Vec<String>,
        settings: Option<EditorSettingsView>,
    ) -> BoxFuture<'static, Result<Option<EditorSettingsView>, String>> {
        let services = self.services.clone();
        for id in &connection_ids {
            self.epochs.bump(id);
        }
        let task = on_runtime(async move {
            let mut pruned = settings.clone().unwrap_or_else(EditorSettingsView::defaults);
            service::delete_connections(&services, &connection_ids, &mut pruned).await?;
            // Removal already succeeded; a failed disconnect is only logged, as in Vue.
            for id in connection_ids {
                let state = services.state.clone();
                tokio::spawn(async move {
                    if let Err(error) = dbx_app::connect::disconnect(&state, &id, None).await {
                        eprintln!("DBX_GPUI connection-group-delete-disconnect-failed {id} {error}");
                    }
                });
            }
            Ok::<_, String>(settings.map(|_| pruned))
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn set_connection_default(
        &self,
        connection_id: String,
        edit: DefaultEdit,
    ) -> BoxFuture<'static, Result<DefaultOutcome, String>> {
        let services = self.services.clone();
        let task = on_runtime(async move {
            let (mut changed, mut fingerprint_changed) = (false, false);
            services
                .connections()
                .update_each(|config| {
                    if config.id != connection_id {
                        return false;
                    }
                    let before = crate::connections::rules::connection_config_fingerprint(config, "");
                    match &edit {
                        DefaultEdit::Database(database) => {
                            // `config?.db_type === "cloudflare-d1"` keeps its fixed database.
                            if config.db_type.as_str() == "cloudflare-d1" || config.database == *database {
                                return false;
                            }
                            config.database = database.clone();
                        }
                        DefaultEdit::Schema(schema) => {
                            let schema = schema.as_deref().map(crate::connections::js::trim).map(str::to_string);
                            if schema.as_deref().is_some_and(str::is_empty) || config.default_schema == schema {
                                return false;
                            }
                            config.default_schema = schema;
                        }
                    }
                    changed = true;
                    fingerprint_changed =
                        crate::connections::rules::connection_config_fingerprint(config, "") != before;
                    true
                })
                .await?;
            if fingerprint_changed {
                crate::sidebar::cache::invalidate_connection(&services, &connection_id).await;
            }
            Ok::<_, String>(DefaultOutcome { changed, fingerprint_changed })
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn set_redis_database_alias(
        &self,
        connection_id: String,
        db: u32,
        alias: Option<String>,
    ) -> BoxFuture<'static, Result<crate::redis::alias::Aliases, String>> {
        let services = self.services.clone();
        let task = on_runtime(async move {
            let mut saved = None;
            services
                .connections()
                .update_each(|config| {
                    if config.id != connection_id || config.db_type.as_str() != "redis" {
                        return false;
                    }
                    let next = crate::redis::alias::with_alias(&config.redis_database_aliases, db, alias.as_deref());
                    config.redis_database_aliases = next.clone();
                    saved = Some(next);
                    true
                })
                .await?;
            saved.ok_or_else(|| format!("Connection not found: {connection_id}"))
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn set_simple_display(&self, simple: bool) {
        self.simple.store(simple, std::sync::atomic::Ordering::Relaxed);
    }

    /// A port of src-tauri `connection_final_proxy_port` (`commands/connection.rs:506-537`) over
    /// the same public dbx-core calls; no backend change (Ruling R10).
    fn final_proxy_port(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<u16, String>> {
        let services = self.services.clone();
        let task = on_runtime(async move {
            use dbx_core::models::connection::DatabaseType;
            let runtime_config = config.canonicalized();
            if !runtime_config.has_effective_transport_layers() {
                return Err("Connection has no configured transport layers".to_string());
            }
            if runtime_config.db_type == DatabaseType::Sqlite
                && !dbx_core::db::sqlite_worker::sqlite_ssh_worker_requested(&runtime_config)
            {
                dbx_core::db::sqlite::validate_persistent_attachments(
                    &runtime_config.host,
                    &runtime_config.password,
                    !runtime_config.attached_databases.is_empty(),
                )?;
            }
            let connection_id = runtime_config.id.clone();
            let db_config = dbx_core::connection::metadata_connection_config(&runtime_config);
            // The runtime cache keeps no unsaved password, as `connect_db` does.
            let mut stored_config = runtime_config.clone();
            if !stored_config.save_password {
                stored_config.password.clear();
            }
            services.state.configs.write().await.insert(connection_id.clone(), stored_config);
            let (_, port) = services.state.connection_host_port(&connection_id, &db_config).await?;
            dbx_app::connect::record_session_credential(&services.state, &runtime_config, &connection_id);
            Ok(port)
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn load_table_name_filters(&self) -> BoxFuture<'static, Result<TableNameFilters, String>> {
        let storage = self.services.storage.clone();
        let task = on_runtime(async move { read_table_name_filters(&storage).await });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn save_table_name_filter(
        &self,
        scope_key: String,
        filter: TableNameFilter,
    ) -> BoxFuture<'static, Result<(), String>> {
        let storage = self.services.storage.clone();
        let task = on_runtime(async move {
            let mut filters = read_table_name_filters(&storage).await?;
            filters.set(&scope_key, filter);
            storage.save_open_tabs_state_with_key(table_name_filter::STORAGE_KEY, &filters.to_value()).await
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn list_schemas(
        &self,
        config: ConnectionConfig,
        database: String,
    ) -> BoxFuture<'static, Result<Vec<String>, String>> {
        let (services, prompter) = (self.services.clone(), self.prompter.clone());
        let current = self.epochs.guard(&config.id);
        let task = on_runtime(async move {
            ensure_connected(&services, &config, prompter.as_ref(), current.as_ref()).await?;
            dbx_core::schema::list_schemas_core(&services.state, &config.id, &database).await
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn list_object_names(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<Vec<String>, String>> {
        let (services, prompter) = (self.services.clone(), self.prompter.clone());
        let current = self.epochs.guard(&config.id);
        let task = on_runtime(async move {
            ensure_connected(&services, &config, prompter.as_ref(), current.as_ref()).await?;
            crate::connection_dialog::visible_databases::list_object_names(&services, &config).await
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn set_visible_databases(
        &self,
        connection_id: String,
        filter: Option<(Vec<String>, Vec<String>)>,
    ) -> BoxFuture<'static, Result<(), String>> {
        let services = self.services.clone();
        let task = on_runtime(async move {
            services
                .connections()
                .update_each(|config| {
                    if config.id != connection_id {
                        return false;
                    }
                    match &filter {
                        Some((names, patterns)) => {
                            config.visible_databases = Some(names.clone());
                            config.visible_database_patterns = (!patterns.is_empty()).then(|| patterns.clone());
                        }
                        None => {
                            config.visible_databases = None;
                            config.visible_database_patterns = None;
                        }
                    }
                    true
                })
                .await?;
            crate::sidebar::cache::invalidate_connection(&services, &connection_id).await;
            Ok::<_, String>(())
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn set_visible_schemas(
        &self,
        connection_id: String,
        database: String,
        schemas: Option<Vec<String>>,
    ) -> BoxFuture<'static, Result<(), String>> {
        let services = self.services.clone();
        let task = on_runtime(async move {
            services
                .connections()
                .update_each(|config| {
                    if config.id != connection_id {
                        return false;
                    }
                    let mut map = config.visible_schemas.take().unwrap_or_default();
                    match &schemas {
                        Some(names) => {
                            map.insert(database.clone(), names.clone());
                        }
                        None => {
                            map.remove(&database);
                        }
                    }
                    config.visible_schemas = (!map.is_empty()).then_some(map);
                    true
                })
                .await?;
            crate::sidebar::cache::invalidate_connection(&services, &connection_id).await;
            Ok::<_, String>(())
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn forget_session_credential(&self, connection_id: String) -> BoxFuture<'static, Result<(), String>> {
        let state = self.services.state.clone();
        let task = on_runtime(async move { dbx_app::connect::forget_session_credential(&state, &connection_id).await });
        Box::pin(async move { task.await.and_then(|result| result) })
    }

    fn close_database_connection(
        &self,
        connection_id: String,
        database: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        let state = self.services.state.clone();
        let task = on_runtime(async move {
            dbx_app::connect::close_database_connection(&state, &connection_id, &database).await.map(|_| ())
        });
        Box::pin(async move { task.await.and_then(|result| result) })
    }
}

/// `sidebarObjectGroupPageSize` and the connection's system-schema flag.
async fn load_context(services: &Services, config: &ConnectionConfig, simple_display: bool) -> LoadContext {
    let setting = services.storage.load_desktop_settings().await.ok().map(|settings| settings.sidebar_table_page_size);
    LoadContext {
        config: config.clone(),
        page_size: loader::page_size_from_setting(setting),
        show_system_schemas: config.show_system_schemas,
        search_filter: None,
        table_name_filters: Arc::new(read_table_name_filters(&services.storage).await.unwrap_or_default()),
        simple_display,
    }
}

/// One load of a row: the persisted cache first (unless `force`), else connect (`ensureConnected`)
/// and ask the database, storing what came back.
/// `loader::ensure_connected_while`, built on the heap (`services::boxed_future`) so the runtime
/// task awaiting it does not keep the connect state machine in its poll frame.
fn ensure_connected<'a>(
    services: &'a Services,
    config: &ConnectionConfig,
    prompter: &'a dyn PasswordPrompter,
    current: &'a (dyn Fn() -> bool + Send + Sync),
) -> std::pin::Pin<Box<impl std::future::Future<Output = Result<String, String>> + Send + 'a>> {
    let config = config.clone();
    boxed_future(move || loader::ensure_connected_while(services, config, prompter, current))
}

async fn cached_load(
    services: Services,
    prompter: Arc<dyn PasswordPrompter>,
    config: ConnectionConfig,
    node: TreeNode,
    force: bool,
    current: StillCurrent,
    simple_display: bool,
) -> Result<Cached, String> {
    let ctx = load_context(&services, &config, simple_display).await;
    let fetch = || async {
        ensure_connected(&services, &config, prompter.as_ref(), current.as_ref()).await?;
        boxed_future(|| loader::load_children(&services, &ctx, &node)).await
    };
    boxed_future(|| loader::load_through_cache_for(&services, &config, &node, force, simple_display, fetch)).await
}

/// A backend for windows without [`Services`]: connecting fails, nothing loads.
pub struct NoBackend;

impl SidebarBackend for NoBackend {
    fn connect(&self, _: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async { Err("Connections are unavailable".to_string()) })
    }

    fn disconnect(&self, _: String) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn load_children(
        &self,
        _: ConnectionConfig,
        _: TreeNode,
    ) -> BoxFuture<'static, Result<Option<Vec<TreeNode>>, String>> {
        Box::pin(async { Ok(None) })
    }
}

/// The stored table-name filters (a missing or unreadable value is none).
async fn read_table_name_filters(storage: &dbx_core::storage::Storage) -> Result<TableNameFilters, String> {
    let stored = storage.load_open_tabs_state_with_key(table_name_filter::STORAGE_KEY).await.unwrap_or(None);
    Ok(TableNameFilters::from_value(stored.as_ref()))
}
