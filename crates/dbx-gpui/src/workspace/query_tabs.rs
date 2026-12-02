//! Query tabs of the workspace (P2.4 Task 4): every way to open one.
//!
//! - toolbar New Query, `Mod+T`, the welcome button: [`Workspace::new_query`] (`App.vue:2313-2384`);
//! - the welcome quick-start rows: [`Workspace::open_connection_query`] (`App.vue:2386-2440`);
//! - the sidebar menus: New Query (`SidebarTreeRuntimeHost.vue:1809-1843`) and Generate SQL
//!   (`:1848-2083`), arriving as [`SidebarEvent`]s.
//!
//! A tab opens at once and connects in the background; its default database is refreshed from the
//! connection's database list once the connection is open. The tree connects (its spinner, its
//! `connection.connectFailed` toast); [`Workspace::when_connected`] waits for the outcome.

use std::sync::Arc;

use dbx_core::models::connection::{ConnectionConfig, DatabaseType};
use futures::future::BoxFuture;
use gpui_kit::{App, AppContext as _, Context, Entity, Window};

use super::editor_group::TabContent;
use super::Workspace;
use crate::connection_dialog::password_prompt::PasswordPromptQueue;
use crate::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use crate::connections::form_rows::ConfigTab;
use crate::connections::rules::effective_database_type;
use crate::query::executor::{Executor, QueryTarget};
use crate::query::rules::MetadataRefresh;
use crate::query::target::{
    join_templates, multi_template_title, quick_connection_open_target, resolve_default_database,
    resolve_new_query_initial_sql, resolve_new_query_target, table_template, ActiveTab, ContextSource, NewQueryContext,
    OpenTarget, TableTemplateOptions, TemplateKind, TemplateSettings,
};
use crate::query::toolbar::ToolbarEvent;
use crate::query::{QuerySurface, QuerySurfaceEvent};
use crate::services::Services;
use crate::sidebar::menus::GenerateSql;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::view::{DefaultEdit, ServicesBackend, SidebarBackend, SidebarEvent};
use crate::tabs::model::{RegisterOptions, TabMode};

/// A step waiting for a connection to open (`await ensureConnected`).
pub(super) struct PendingConnect {
    connection_id: String,
    then: Box<dyn FnOnce(&mut Workspace, Result<(), String>, &mut Window, &mut Context<Workspace>)>,
}

/// `createTab`'s `options` that query paths use (`QS:2526`): `forceNew` and `sourceView`.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpenQueryOptions {
    /// Open a new tab even when a titled one with the same identity exists.
    pub force_new: bool,
    /// `sourceView`: written to `extra["sourceView"]` (round-trip only, `ContentArea.vue:276`).
    pub source_view: bool,
}

/// The password prompt of windows without the prompt queue: every request is cancelled.
struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

/// The dbx-core database type of a connection as `effectiveDatabaseTypeForConnection` sees it.
/// `toast(e.message, 5000)` of a failed DDL load.
fn ddl_failed(message: String, cx: &mut App) {
    crate::workspace::title_bar::Toast::show(message.into(), std::time::Duration::from_millis(5_000), cx);
}

pub(crate) fn effective_type(config: &ConnectionConfig) -> Option<DatabaseType> {
    serde_json::from_value(serde_json::Value::String(effective_database_type(config).to_string())).ok()
}

/// `schemaAfterConnectionSwitch` (`lib/schema/connectionSchemaInitialization.ts`): a configured
/// default schema wins; otherwise only Oracle picks one, the first of the connection's schemas
/// (the session's current schema comes first).
pub fn schema_after_connection_switch(oracle: bool, ordered: &[String], configured: Option<&str>) -> Option<String> {
    if let Some(configured) = configured.map(str::trim).filter(|schema| !schema.is_empty()) {
        return Some(configured.to_string());
    }
    if oracle {
        return ordered.first().cloned();
    }
    None
}

fn template_kind(kind: GenerateSql) -> (TemplateKind, &'static str) {
    match kind {
        // DDL has its own builder (`build_ddl_tab`); the kind is never asked for a template.
        GenerateSql::Ddl => (TemplateKind::Select, "DDL"),
        GenerateSql::Select => (TemplateKind::Select, "SELECT"),
        GenerateSql::Insert => (TemplateKind::Insert, "INSERT"),
        GenerateSql::Update => (TemplateKind::Update, "UPDATE"),
        GenerateSql::Delete => (TemplateKind::Delete, "DELETE"),
    }
}

impl Workspace {
    /// `connectionStore.activeConnectionId`: set by a toggle or connect in the tree and by every query
    /// opened for a connection, never by a plain selection (P2.3 fix B19).
    pub fn active_connection_id(&self, cx: &App) -> Option<String> {
        self.sidebar_tree.read(cx).active_connection().map(str::to_string)
    }

    /// The query tab in front, if one is (the settings page is not a query).
    pub fn active_query_surface(&self, cx: &App) -> Option<Entity<QuerySurface>> {
        self.active_content(cx).and_then(|content| content.query().cloned())
    }

    /// `newQueryContextSource`: `Tab` after a tab switch, `Sidebar` after a tree selection.
    pub fn new_query_context_source(&self) -> ContextSource {
        self.new_query_context_source
    }

    /// `hasConnections`: the toolbar and welcome New Query are enabled.
    pub fn can_new_query(&self) -> bool {
        !self.saved_configs.is_empty()
    }

    /// Every open query tab, in tab order (`queryStore.tabs`).
    pub fn query_surfaces(&self, cx: &App) -> Vec<Entity<QuerySurface>> {
        self.tab_store
            .read(cx)
            .tabs()
            .iter()
            .filter_map(|tab| self.contents.get(&tab.id).and_then(|content| content.query().cloned()))
            .collect()
    }

    pub(super) fn executor_for(&self, cx: &App) -> Executor {
        let services = cx.global::<Services>();
        let prompter: Arc<dyn PasswordPrompter> = match PasswordPromptQueue::global(cx) {
            Some(queue) => Arc::new(queue),
            None => Arc::new(NoPrompt),
        };
        Executor::from_services(services, prompter)
    }

    pub(super) fn saved_config(&self, connection_id: &str) -> Option<ConnectionConfig> {
        self.saved_configs.iter().find(|config| config.id == connection_id).cloned()
    }

    /// `queryStore.createTab(connectionId, database, title, "query", schema, initialSql, catalog)`.
    /// A tab with a `title` is found again by its identity (`findTabByIdentity`) instead of opening
    /// a second one. A new tab is appended to the focused group and becomes active: `createTab` only
    /// inserts after the active tab when asked (`insertAfterActive`, `QS:2559`), which no query path
    /// does (`queryStore.switchTab.spec.ts:73-84`).
    pub fn open_query_tab(
        &mut self,
        target: QueryTarget,
        initial_sql: Option<String>,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<QuerySurface> {
        self.open_query_tab_with(target, initial_sql, title, OpenQueryOptions::default(), window, cx)
    }

    /// [`Self::open_query_tab`] with `createTab`'s options (`QS:2518-2561`): `force_new` skips the
    /// identity lookup; `source_view` marks the tab (`extra["sourceView"] = true`), also a found one
    /// (`QS:2522`).
    pub fn open_query_tab_with(
        &mut self,
        target: QueryTarget,
        initial_sql: Option<String>,
        title: Option<String>,
        options: OpenQueryOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<QuerySurface> {
        if let Some(title) = title.as_deref().filter(|_| !options.force_new) {
            let existing = self
                .tab_store
                .read(cx)
                .find_by_identity(
                    &target.connection_id,
                    &target.database,
                    title,
                    &TabMode::Query,
                    target.schema.as_deref(),
                    target.catalog.as_deref(),
                )
                .map(|tab| tab.id.clone());
            if let Some(existing) = existing.and_then(|id| self.contents.get(&id).and_then(|c| c.query().cloned())) {
                let id = existing.read(cx).tab_id().to_string();
                if options.source_view {
                    self.mark_source_view(&id, cx);
                }
                self.focus_tab(&id, cx);
                return existing;
            }
        }
        let executor = self.executor_for(cx);
        let sql = initial_sql.unwrap_or_default();
        let surface = cx.new(|cx| QuerySurface::new(target, executor, &sql, window, cx));
        self.adopt_query_surface(surface.clone(), title, window, cx);
        if options.source_view {
            let id = surface.read(cx).tab_id().to_string();
            self.mark_source_view(&id, cx);
        }
        surface
    }

    /// `tab.sourceView = true`.
    pub(super) fn mark_source_view(&mut self, id: &str, cx: &mut Context<Self>) {
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(id) {
                tab.extra.insert(crate::object_source::tab::SOURCE_VIEW_KEY.into(), serde_json::Value::Bool(true));
                cx.notify();
            }
        });
    }

    /// Registers `surface` as a new active query tab: its connection, the store record and the
    /// subscriptions that keep the record in step (target, run flags, `sql`).
    pub(super) fn adopt_query_surface(
        &mut self,
        surface: Entity<QuerySurface>,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connection = self.saved_config(&surface.read(cx).target().connection_id);
        let (configs, layout) = (self.saved_configs.clone(), self.sidebar_layout.clone());
        let title_for_surface = title.clone();
        surface.update(cx, |surface, cx| {
            surface.set_connection_list(&configs, layout.as_ref(), cx);
            if connection.is_some() {
                surface.set_connection(connection, cx);
            }
            if title_for_surface.is_some() {
                surface.set_custom_title(title_for_surface, cx);
            }
        });
        let record = self.query_record(&surface, title, cx);
        // The store follows the surface (database changes, run flags).
        let observe = cx.observe(&surface, |this, surface, cx| this.sync_query_tab(&surface, cx));
        // The toolbar's connection picker and default-database button need the workspace.
        let events = cx.subscribe_in(&surface, window, |this, surface, event: &QuerySurfaceEvent, window, cx| {
            this.on_surface_event(surface, event, window, cx)
        });
        self.register_tab(
            record,
            TabContent::Query(surface.clone()),
            RegisterOptions::default(),
            vec![observe, events],
            cx,
        );
        self.sync_query_tab(&surface, cx);
    }

    /// `openSqlTemplateTab`: a query tab holding `sql` that wraps its lines.
    fn open_sql_template_tab(
        &mut self,
        target: QueryTarget,
        sql: String,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<QuerySurface> {
        let surface = self.open_query_tab(target, None, title, window, cx);
        surface.update(cx, |surface, cx| {
            surface.set_sql(&sql, window, cx);
            surface.set_force_word_wrap(true, window, cx);
        });
        surface
    }

    /// Toolbar New Query, `Mod+T`, the welcome button (`newQuery`, `App.vue:2313`).
    pub fn new_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = TemplateSettings::read(cx);
        let selected = self.sidebar_tree.read(cx).selected_node().cloned();
        let active_tab =
            self.active_query_surface(cx).map(|surface| ActiveTab::query(surface.read(cx).target().clone()));
        let active_connection = self.active_connection_id(cx);
        let resolved = {
            let ctx = NewQueryContext {
                active_tab: active_tab.as_ref(),
                selected_node: selected.as_ref(),
                active_connection_id: active_connection.as_deref(),
                connections: &self.saved_configs,
                preferred: self.new_query_context_source,
            };
            let Some(target) = resolve_new_query_target(&ctx) else { return };
            let Some(connection) = self.saved_config(&target.target.connection_id) else { return };
            let sql = resolve_new_query_initial_sql(&ctx, &target, &settings, effective_type(&connection), None);
            (target, connection, sql)
        };
        let (target, connection, initial_sql) = resolved;
        let connection_id = target.target.connection_id.clone();
        self.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
        // An admin surface (MQ, Nacos, etcd, ZooKeeper, Consul) is a later phase: the connection opens, no tab.
        if let OpenTarget::Other(_) = quick_connection_open_target(&connection, &[]) {
            self.when_connected(&connection_id, |_, _, _, _| {}, window, cx);
            return;
        }
        let surface = self.open_query_tab(target.target.clone(), initial_sql.clone(), None, window, cx);
        if initial_sql.is_some() {
            surface.update(cx, |surface, cx| surface.place_caret_at_end(cx));
        }
        self.finish_opening(surface, connection_id, target.refresh_default_database, false, window, cx);
    }

    /// The welcome quick-start row (`openConnectionQuery`, `App.vue:2386`): remembers the connection,
    /// makes it active, opens a tab on its default database and connects in the background.
    pub fn open_connection_query(&mut self, connection_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection) = self.saved_config(connection_id) else { return };
        self.remember_recent_connection(connection_id, cx);
        self.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(connection_id, cx));
        match quick_connection_open_target(&connection, &[]) {
            OpenTarget::Query { database } => {
                let target =
                    QueryTarget { connection_id: connection_id.to_string(), database, schema: None, catalog: None };
                let surface = self.open_query_tab(target, None, None, window, cx);
                self.finish_opening(surface, connection_id.to_string(), true, false, window, cx);
            }
            // Admin surfaces are a later phase (P3 / P4): the connection still opens.
            OpenTarget::Other(_) => self.when_connected(connection_id, |_, _, _, _| {}, window, cx),
        }
    }

    /// After a tab opened: connect, then load the editor schema and, when asked, update the database
    /// from the connection's list (`resolveDefaultDatabase(conn, options)`) and, after a connection
    /// switch, the default schema (`apply_default_schema`). A failed connect keeps the tab; the tree
    /// already toasted `connection.connectFailed`.
    pub(super) fn finish_opening(
        &mut self,
        surface: Entity<QuerySurface>,
        connection_id: String,
        refresh_default_database: bool,
        apply_schema: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = surface.downgrade();
        let id = connection_id.clone();
        self.when_connected(
            &connection_id,
            move |workspace, result, window, cx| {
                if result.is_err() {
                    return;
                }
                let _ = weak.update(cx, |surface, cx| {
                    surface.reload_schema(cx);
                    // The toolbar's background schema load does not connect on its own: it runs
                    // now that the connection is open.
                    surface.toolbar().clone().update(cx, |toolbar, cx| toolbar.connection_opened(cx));
                });
                if refresh_default_database {
                    workspace.refresh_default_database(weak, &id, apply_schema, window, cx);
                }
            },
            window,
            cx,
        );
    }

    /// `updateDatabase(tabId, resolveDefaultDatabase(conn, await getDatabaseOptions(conn)))`, and for a
    /// connection switch (`apply_schema`) the schema of `changeActiveConnection` after it.
    fn refresh_default_database(
        &mut self,
        surface: gpui_kit::WeakEntity<QuerySurface>,
        connection_id: &str,
        apply_schema: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(options) = self.sidebar_tree.read(cx).database_options(connection_id) else { return };
        let Some(connection) = self.saved_config(connection_id) else { return };
        cx.spawn_in(window, async move |this, cx| {
            let result = options.await;
            let _ = this.update_in(cx, |workspace, _, cx| match result {
                Ok(options) => {
                    let database = resolve_default_database(&connection, &options);
                    // A changed database reloads the completion schema (`move_to`); an unchanged one
                    // keeps the load `finish_opening` started, so the server is not swept twice.
                    let _ = surface.update(cx, |surface, cx| surface.update_database(database.clone(), cx));
                    if apply_schema {
                        workspace.apply_default_schema(surface.clone(), connection.clone(), database, cx);
                    }
                }
                Err(message) => workspace.sidebar_tree.update(cx, |tree, cx| tree.toast_connect_failure(&message, cx)),
            });
        })
        .detach();
    }

    /// The schema half of `changeActiveConnection` (`App.vue:2628-2641`): a configured default schema,
    /// or Oracle's current schema (the first of `listSchemas`), becomes the tab's schema. A failure
    /// to list schemas must not turn a successful switch into an error, so it is ignored.
    fn apply_default_schema(
        &mut self,
        surface: gpui_kit::WeakEntity<QuerySurface>,
        connection: ConnectionConfig,
        database: String,
        cx: &mut Context<Self>,
    ) {
        let configured = connection.default_schema.clone().filter(|schema| !schema.trim().is_empty());
        let oracle = connection.db_type.as_str() == "oracle";
        if configured.is_none() && !oracle {
            return;
        }
        let Ok(executor) = surface.read_with(cx, |surface, _| surface.executor().clone()) else { return };
        cx.spawn(async move |_, cx| {
            // A configured default wins without asking; Oracle returns the session's schema first.
            let ordered = match configured {
                Some(_) => Vec::new(),
                None => executor.list_schema_names(&connection, &database).await.unwrap_or_default(),
            };
            let Some(schema) = schema_after_connection_switch(oracle, &ordered, configured.as_deref()) else { return };
            let _ = surface.update(cx, |surface, cx| {
                if surface.target().connection_id == connection.id {
                    surface.update_schema(Some(schema), cx);
                }
            });
        })
        .detach();
    }

    /// `await connectionStore.ensureConnected(id)`: `then` runs at once for an open connection,
    /// else after the (quiet) connect resolves. The tree shows the connect and toasts its failure.
    pub(super) fn when_connected(
        &mut self,
        connection_id: &str,
        then: impl FnOnce(&mut Workspace, Result<(), String>, &mut Window, &mut Context<Workspace>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sidebar_tree.read(cx).connected_ids().contains(connection_id) {
            then(self, Ok(()), window, cx);
            return;
        }
        self.sidebar_tree.update(cx, |tree, cx| tree.connect_quietly(connection_id, cx));
        self.pending_connects.push(PendingConnect { connection_id: connection_id.to_string(), then: Box::new(then) });
        self.settle_pending_connects(window, cx);
    }

    /// Runs the waiting steps whose connection opened (`Ok`) or stopped connecting without opening
    /// (`Err`: failed, cancelled or unknown).
    pub(super) fn settle_pending_connects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_connects.is_empty() {
            return;
        }
        let mut ready = Vec::new();
        let mut waiting = Vec::new();
        {
            let tree = self.sidebar_tree.read(cx);
            for pending in std::mem::take(&mut self.pending_connects) {
                if tree.connected_ids().contains(&pending.connection_id) {
                    ready.push((pending, Ok(())));
                } else if tree.connecting_ids().contains(&pending.connection_id) {
                    waiting.push(pending);
                } else {
                    ready.push((pending, Err("The connection did not open".to_string())));
                }
            }
        }
        self.pending_connects.extend(waiting);
        for (pending, result) in ready {
            (pending.then)(self, result, window, cx);
        }
    }

    /// The sidebar's "New Query" (`newQuery`, `SidebarTreeRuntimeHost.vue:1809`).
    pub(super) fn new_query_from_node(&mut self, node: TreeNode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        self.when_connected(
            &connection_id,
            move |workspace, result, window, cx| {
                if result.is_ok() {
                    workspace.open_query_for_node(node, window, cx);
                }
            },
            window,
            cx,
        );
    }

    fn open_query_for_node(&mut self, node: TreeNode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(connection) = self.saved_config(&connection_id) else { return };
        self.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
        if let Some(database) = node.database.clone() {
            let target = QueryTarget {
                connection_id: connection_id.clone(),
                database,
                schema: node.schema.clone(),
                catalog: node.catalog.clone(),
            };
            if matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView) {
                let settings = TemplateSettings::read(cx);
                let mut options = TableTemplateOptions::new(effective_type(&connection), node.label.clone());
                options.driver_profile = connection.driver_profile.clone();
                options.catalog = node.catalog.clone();
                options.database = node.database.clone();
                options.schema = node.schema.clone();
                options.include_database_name = settings.include_database_name;
                options.quote_identifiers = settings.quote_identifiers;
                let sql = table_template(TemplateKind::Select, &options);
                self.open_sql_template_tab(target, sql, None, window, cx);
            } else {
                self.open_query_tab(target, None, None, window, cx);
            }
            return;
        }
        // A connection row: the default database comes from the connection's list.
        let Some(options) = self.sidebar_tree.read(cx).database_options(&connection_id) else { return };
        cx.spawn_in(window, async move |this, cx| {
            let result = options.await;
            let _ = this.update_in(cx, |workspace, window, cx| match result {
                Ok(options) => {
                    let target = QueryTarget {
                        connection_id: connection_id.clone(),
                        database: resolve_default_database(&connection, &options),
                        schema: connection.default_schema.clone(),
                        catalog: None,
                    };
                    workspace.open_query_tab(target, None, None, window, cx);
                }
                Err(message) => workspace.sidebar_tree.update(cx, |tree, cx| tree.toast_connect_failure(&message, cx)),
            });
        })
        .detach();
    }

    /// The sidebar's Generate SQL > SELECT / INSERT / UPDATE / DELETE: one tab per action, several
    /// tables in one tab titled `"<KIND> - a, b"` (`openMultiTableSqlTemplate`, :1928-1944).
    pub(super) fn generate_sql(
        &mut self,
        kind: GenerateSql,
        active: TreeNode,
        targets: Vec<TreeNode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = active.connection_id.clone() else { return };
        self.when_connected(
            &connection_id,
            move |workspace, result, window, cx| {
                if result.is_ok() {
                    if kind == GenerateSql::Ddl {
                        workspace.build_ddl_tab(active, targets, window, cx);
                    } else {
                        workspace.build_sql_templates(kind, active, targets, window, cx);
                    }
                }
            },
            window,
            cx,
        );
    }

    /// Generate SQL > DDL (`generateDdlTemplate` → `openSidebarMultiTableDdlTab`,
    /// `SidebarTreeRuntimeHost.vue:2090-2128`): each target's display DDL goes through
    /// `formatSqlForDisplay` (the engine, off the UI thread) and the parts open in one tab titled
    /// `"DDL - a, b"`. A failure toasts its message for 5 s. VictoriaMetrics has no DDL.
    fn build_ddl_tab(&mut self, active: TreeNode, targets: Vec<TreeNode>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection_id) = active.connection_id.clone() else { return };
        let Some(connection) = self.saved_config(&connection_id) else { return };
        if effective_database_type(&connection) == "victoriametrics" || targets.is_empty() {
            return;
        }
        self.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
        let services = cx.global::<Services>().clone();
        // `generateSqlQuoteIdentifiers` off: `omitDdlIdentifierQuotes(formatted, formatDialect)`
        // (`SidebarTreeRuntimeHost.vue:2111`).
        let settings = crate::ddl::display::DdlDisplaySettings::read(cx);
        let db_type = effective_type(&connection);
        cx.spawn_in(window, async move |this, cx| {
            let mut parts = Vec::new();
            for target in &targets {
                let load = match crate::services::runtime() {
                    Ok(runtime) => {
                        let (services, connection, target) = (services.clone(), connection.clone(), target.clone());
                        runtime.spawn(async move {
                            crate::sidebar::template_data::node_display_ddl(&services, &connection, &target).await
                        })
                    }
                    Err(error) => {
                        let _ = this.update(cx, |_, cx| ddl_failed(error, cx));
                        return;
                    }
                };
                let ddl = match load.await {
                    Ok(Ok(ddl)) => ddl,
                    Ok(Err(message)) => {
                        let _ = this.update(cx, |_, cx| ddl_failed(message, cx));
                        return;
                    }
                    Err(error) => {
                        let _ = this.update(cx, |_, cx| ddl_failed(error.to_string(), cx));
                        return;
                    }
                };
                // `formatSqlForDisplay` (the DDL itself on a formatter failure), then the quote rule.
                parts.push(crate::ddl::display::ddl_for_display(ddl, db_type, settings.clone()).await);
            }
            let sql = if parts.len() == 1 { parts.remove(0) } else { join_templates(&parts) };
            let anchor = targets.iter().find(|target| target.id == active.id).or(targets.first()).cloned();
            let Some(anchor) = anchor else { return };
            let title = {
                let labels: Vec<String> = targets.iter().map(|target| target.label.clone()).collect();
                format!("DDL - {}", labels.join(", "))
            };
            let target = QueryTarget {
                connection_id: connection_id.clone(),
                database: anchor.database.clone().unwrap_or_default(),
                schema: anchor.schema.clone(),
                catalog: anchor.catalog.clone(),
            };
            let _ = this.update_in(cx, |workspace, window, cx| {
                workspace.open_sql_template_tab(target, sql, Some(title), window, cx);
            });
        })
        .detach();
    }

    fn build_sql_templates(
        &mut self,
        kind: GenerateSql,
        active: TreeNode,
        targets: Vec<TreeNode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = active.connection_id.clone() else { return };
        let Some(connection) = self.saved_config(&connection_id) else { return };
        self.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
        let settings = TemplateSettings::read(cx);
        let column_loads: Vec<_> = {
            let tree = self.sidebar_tree.read(cx);
            targets.iter().map(|target| tree.template_columns(target)).collect()
        };
        let (template, prefix) = template_kind(kind);
        cx.spawn_in(window, async move |this, cx| {
            let mut parts = Vec::new();
            for (target, load) in targets.iter().zip(column_loads) {
                let columns = match load {
                    Some(load) => load.await,
                    None => Vec::new(),
                };
                let mut options = TableTemplateOptions::new(effective_type(&connection), target.label.clone());
                options.driver_profile = connection.driver_profile.clone();
                options.catalog = target.catalog.clone();
                options.database = target.database.clone();
                // `tableSchema = node.schema || node.database`.
                options.schema = target.schema.clone().filter(|schema| !schema.is_empty()).or(target.database.clone());
                options.include_database_name = settings.include_database_name;
                options.quote_identifiers = settings.quote_identifiers;
                options.columns = columns;
                options.table_type = target.table_type.clone();
                parts.push(table_template(template, &options));
            }
            if parts.is_empty() {
                return;
            }
            let anchor = targets.iter().find(|target| target.id == active.id).or(targets.first()).cloned();
            let Some(anchor) = anchor else { return };
            let sql = if parts.len() == 1 { parts.remove(0) } else { join_templates(&parts) };
            let title = (targets.len() > 1).then(|| {
                let labels: Vec<String> = targets.iter().map(|target| target.label.clone()).collect();
                multi_template_title(prefix, &labels)
            });
            let target = QueryTarget {
                connection_id: connection_id.clone(),
                database: anchor.database.clone().unwrap_or_default(),
                schema: anchor.schema.clone(),
                catalog: anchor.catalog.clone(),
            };
            let _ = this.update_in(cx, |workspace, window, cx| {
                workspace.open_sql_template_tab(target, sql, title, window, cx);
            });
        })
        .detach();
    }

    /// A sidebar request for a query tab.
    pub(super) fn on_sidebar_query_event(&mut self, event: &SidebarEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SidebarEvent::NewQuery { node } => self.new_query_from_node(node.clone(), window, cx),
            SidebarEvent::GenerateSql { kind, active, targets } => {
                self.generate_sql(*kind, active.clone(), targets.clone(), window, cx)
            }
            _ => {}
        }
    }

    /// What a query tab asks of the workspace (the toolbar's connection picker and its default-database
    /// button, `App.vue:2612-2680`).
    pub(super) fn on_surface_event(
        &mut self,
        surface: &Entity<QuerySurface>,
        event: &QuerySurfaceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            QuerySurfaceEvent::Toolbar(event) => self.on_toolbar_event(surface, event, window, cx),
            QuerySurfaceEvent::MetadataChanged(refresh, target) => self.refresh_sidebar_metadata(refresh, target, cx),
            // The store mirrors `sql` / `originalSql` (the dirty marker).
            QuerySurfaceEvent::SqlChanged => self.sync_query_sql(surface, false, cx),
            QuerySurfaceEvent::MarkedClean => self.sync_query_sql(surface, true, cx),
            QuerySurfaceEvent::ExecutionStateChanged => {
                // The pill's spinner follows the run (`TabExecutionStatus`).
                self.sync_query_tab(surface, cx);
                // A running tab makes its connection the active one.
                let (executing, connection_id) = {
                    let surface = surface.read(cx);
                    (surface.is_executing(cx), surface.target().connection_id.clone())
                };
                if executing && self.active_connection_id(cx).as_deref() != Some(connection_id.as_str()) {
                    self.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
                }
                // `scheduleResultCacheTrim` after the result is assigned (`QS:6917`, P2.7 Task 7).
                if !executing {
                    self.schedule_result_cache_trim(cx);
                }
            }
            QuerySurfaceEvent::ChangeTimeout { connection_id } => {
                self.edit_connection(connection_id, Some(ConfigTab::Advanced), window, cx)
            }
            // The editor context menu's "View data" (`emit("viewTableData", target)`, P2.8 Task 8):
            // the table's data tab (P2.6). Edit Structure opens the structure tab (P3.4 Task 9) and View
            // DDL runs the P3.5 hook (its row is disabled without one, R3); Edit View and View Source open
            // the object's source (P3.5 Task 7).
            QuerySurfaceEvent::ObjectAction { action, target } => {
                use crate::editor::context_menu::ObjectAction as EditorAction;
                let query_target = surface.read(cx).target().clone();
                match action {
                    EditorAction::ViewData => {}
                    EditorAction::EditTableStructure => {
                        if let Some(request) = super::object_actions::editor_structure_request(
                            &query_target.connection_id,
                            target,
                            &query_target,
                        ) {
                            self.open_table_structure(request, window, cx);
                        }
                        return;
                    }
                    EditorAction::ViewDdl => {
                        if let (Some(handler), Some(request)) = (
                            crate::structure_editor::ddl_hook::view_ddl_handler(cx),
                            super::object_actions::editor_ddl_request(
                                &query_target.connection_id,
                                target,
                                &query_target,
                            ),
                        ) {
                            handler(self, request, window, cx);
                        }
                        return;
                    }
                    // `onOpenObjectSource(table, initialEditing)` (`APP:2541`): the source opens by
                    // `routineSourceOpenMode` (P3.5 Task 7).
                    EditorAction::EditView | EditorAction::ViewSource => {
                        let initial_editing = *action == EditorAction::EditView;
                        self.open_editor_object_source(target, &query_target, initial_editing, window, cx);
                        return;
                    }
                }
                let connection_id = query_target.connection_id.clone();
                let node_type = match target.kind.as_deref() {
                    Some("view") => "view",
                    Some("materialized_view") => "materialized_view",
                    _ => "table",
                };
                let id = format!("{connection_id}:{}:{}", target.database, target.name);
                let node: Option<TreeNode> = serde_json::from_value(serde_json::json!({
                    "id": id,
                    "label": target.name,
                    "type": node_type,
                    "connectionId": connection_id,
                    "database": target.database,
                    "schema": target.schema,
                    "tableName": target.name,
                }))
                .ok();
                if let Some(node) = node {
                    self.open_table_data(node, crate::table_data::open_policy::OpenMode::Reuse, window, cx);
                }
            }
        }
    }

    /// A run changed the schema (`useSqlExecution.ts:447-456`): the sidebar reloads the affected node.
    /// A new database or schema reloads the connection; an object change the schema node when the
    /// tree has it (not for a catalog), else the database node (`refreshObjectListTreeNode`).
    fn refresh_sidebar_metadata(&mut self, refresh: &MetadataRefresh, target: &QueryTarget, cx: &mut Context<Self>) {
        let node = match refresh {
            MetadataRefresh::None => None,
            MetadataRefresh::Connection => Some(target.connection_id.clone()),
            MetadataRefresh::Database { schema } => {
                let (connection, database) = (&target.connection_id, &target.database);
                let schema_id = schema
                    .as_ref()
                    .filter(|_| target.catalog.is_none())
                    .map(|schema| format!("{connection}:{database}:{schema}"));
                let database_id = format!("{connection}:{database}");
                let tree = self.sidebar_tree.read(cx);
                schema_id
                    .filter(|id| tree.node(id).is_some())
                    .or_else(|| tree.node(&database_id).map(|_| database_id.clone()))
            }
        };
        if let Some(id) = node {
            self.sidebar_tree.update(cx, |tree, cx| tree.refresh_node(&id, cx));
        }
    }

    fn on_toolbar_event(
        &mut self,
        surface: &Entity<QuerySurface>,
        event: &ToolbarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ToolbarEvent::ChangeConnection(connection_id) => {
                self.change_query_connection(surface, connection_id.clone(), window, cx)
            }
            ToolbarEvent::SetDefaultDatabase => {
                let target = surface.read(cx).target().clone();
                // `!tab.database || tab.catalog` does nothing.
                if target.database.is_empty() || target.catalog.is_some() {
                    return;
                }
                self.save_connection_default(target.connection_id, DefaultEdit::Database(Some(target.database)), cx);
            }
            ToolbarEvent::ClearDefaultDatabase => {
                let connection_id = surface.read(cx).target().connection_id.clone();
                self.save_connection_default(connection_id, DefaultEdit::Database(None), cx);
            }
            // `@save-sql="openSaveSqlDialog"` (`App.vue`).
            ToolbarEvent::Save => {
                let id = surface.read(cx).tab_id().to_string();
                self.save_tab(&id, window, cx);
            }
            // `@open-sql="toolbar.openSqlFile()"`: the file loads into the tab (Task 10).
            ToolbarEvent::OpenSql => {
                let id = surface.read(cx).tab_id().to_string();
                self.open_sql_file(&id, window, cx);
            }
            _ => {}
        }
    }

    /// `changeActiveConnection`: the tab points at the connection on its default database, which is
    /// refreshed from the connection's database list once it is open.
    fn change_query_connection(
        &mut self,
        surface: &Entity<QuerySurface>,
        connection_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.saved_config(&connection_id) else { return };
        let target = QueryTarget {
            connection_id: connection_id.clone(),
            database: resolve_default_database(&config, &[]),
            schema: None,
            catalog: None,
        };
        surface.update(cx, |surface, cx| surface.change_connection(target, Some(config), cx));
        self.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
        self.finish_opening(surface.clone(), connection_id, true, true, window, cx);
    }

    /// `connectionStore.setDefaultDatabase` / `clearDefaultDatabase`: only the saved connection's
    /// `database` changes (`ConnectionRepository::update_each`; secrets are not touched).
    fn save_connection_default(&mut self, connection_id: String, edit: DefaultEdit, cx: &mut Context<Self>) {
        let backend = ServicesBackend::new(cx.global::<Services>().clone(), None);
        let save = backend.set_connection_default(connection_id, edit);
        cx.spawn(async move |this, cx| match save.await {
            Ok(outcome) if outcome.changed => {
                let _ = this.update(cx, |this, cx| this.reload_connections(cx));
            }
            Ok(_) => {}
            Err(message) => eprintln!("DBX_GPUI toolbar-default-database-error {message}"),
        })
        .detach();
    }

    /// The saved connections changed: every query tab takes its connection again (name, dialect).
    pub(super) fn refresh_query_connections(&mut self, cx: &mut Context<Self>) {
        for surface in self.query_surfaces(cx) {
            // The fixture surface runs on a connection that is not saved.
            if self.query_surface.as_ref() == Some(&surface) {
                continue;
            }
            let connection = self.saved_config(&surface.read(cx).target().connection_id);
            let (configs, layout) = (self.saved_configs.clone(), self.sidebar_layout.clone());
            surface.update(cx, |surface, cx| {
                surface.set_connection_list(&configs, layout.as_ref(), cx);
                surface.set_connection(connection, cx);
            });
        }
    }

    /// Records which context `newQuery` prefers (`watch(activeTabId)` / `watch(selectedTreeNodeId)`).
    pub(super) fn track_new_query_source(&mut self, cx: &mut Context<Self>) {
        let active = self.active_query_surface(cx).map(|surface| surface.entity_id());
        if active != self.last_active_surface {
            self.last_active_surface = active;
            if active.is_some() {
                self.new_query_context_source = ContextSource::Tab;
            }
        }
        let selected = self.sidebar_tree.read(cx).state().selected.clone();
        if selected != self.last_selected_node {
            self.last_selected_node = selected.clone();
            if selected.is_some() {
                self.new_query_context_source = ContextSource::Sidebar;
            }
        }
    }
}
