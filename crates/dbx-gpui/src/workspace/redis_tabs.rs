//! Redis tabs of the workspace (P5.2 Task 3): a `redis-db` row opens its `redis` tab (`RH:930-935`), a
//! Redis connection's Instance Info opens the `redis-dashboard` tab (`RH:1850-1855`), the restore builds
//! both, and Set Database Alias and Flush DB run from the row's menu (`DM:954-1003`).
//!
//! Seam for Task 9: [`Workspace::build_redis_browser`] is the one place a `RedisBrowser` is made (new tab
//! and restore); Task 9 swaps its body (`RedisBrowser::with_slots`). The front tab's `on_activated` and
//! `on_deactivated` run from [`Workspace::sync_redis_front`].

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::{AppContext as _, Context, Entity, Subscription, Task, Window};

use super::editor_group::TabContent;
use super::tab_host::now_ms;
use super::Workspace;
use crate::i18n::t;
use crate::redis::alias::alias_of;
use crate::redis::alias_dialog::{open_alias_dialog, AliasDialogEvent, SaveFn};
use crate::redis::browser::RedisBrowser;
use crate::redis::bus::{redis_bus, RedisBusEvent};
use crate::redis::dashboard::model::DashboardEvent;
use crate::redis::dashboard_shell::RedisDashboardShell;
use crate::redis::flush::{open_flush_confirm, services_flush};
use crate::services::Services;
use crate::sidebar::menus::RedisMenuAction;
use crate::sidebar::node::TreeNode;
use crate::tabs::model::{new_tab_id, RegisterOptions, TabId, TabMode, TabRecord};

/// The tab mode of a database browser (`createTab(.., "redis")`).
pub const REDIS_MODE: &str = "redis";
/// The tab mode of Instance Info (`createTab(.., "redis-dashboard")`).
pub const REDIS_DASHBOARD_MODE: &str = "redis-dashboard";

/// The workspace's Redis-tab state.
#[derive(Default)]
pub(super) struct RedisTabs {
    /// The Redis tabs visible (the active tab of a group) at the last tab change (`onActivated` / `onDeactivated`).
    pub front: HashSet<TabId>,
}

/// `${config?.name || "Redis"}:db${N}` with ` · alias` when the database has one (`RH:933-934`).
pub fn redis_db_title(connection_name: &str, db: u32, alias: Option<&str>) -> String {
    let name = if connection_name.is_empty() { "Redis" } else { connection_name };
    match alias.filter(|alias| !alias.is_empty()) {
        Some(alias) => format!("{name}:db{db} · {alias}"),
        None => format!("{name}:db{db}"),
    }
}

/// The `db` of a `redis-db` row (`node.database`, a decimal string).
fn node_db(node: &TreeNode) -> Option<u32> {
    node.database.as_deref().and_then(|database| database.trim().parse().ok())
}

impl Workspace {
    /// A `redis-db` row was clicked (`RH:930-935`): the connection is ensured (`connectionStore.
    /// ensureConnected`), then the tab opens or comes to the front. Resolves to the tab's id; `None` when the
    /// connection failed (a toast says why) or is not saved.
    pub fn open_redis_db(
        &mut self,
        connection_id: String,
        db: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<TabId>> {
        let executor = self.executor_for(cx);
        cx.spawn_in(window, async move |this, cx| {
            let connected = executor.ensure_connected(&connection_id).await;
            this.update_in(cx, |this, window, cx| match connected {
                Ok(()) => this.open_redis_db_tab(&connection_id, db, window, cx),
                Err(message) => {
                    this.sidebar_tree.update(cx, |tree, cx| tree.toast_connect_failure(&message, cx));
                    None
                }
            })
            .ok()
            .flatten()
        })
    }

    /// `queryStore.createTab(connectionId, db, title, "redis")` without the connect: an open tab of the same
    /// identity comes to the front, else a new active tab opens (`QS:2518-2561`). `None` when the
    /// connection is not saved.
    pub fn open_redis_db_tab(
        &mut self,
        connection_id: &str,
        db: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let config = self.saved_config(connection_id)?;
        let alias = alias_of(&config.redis_database_aliases, &db.to_string());
        let title = redis_db_title(&config.name, db, alias.as_deref());
        let database = db.to_string();
        let mode = TabMode::Other(REDIS_MODE.into());
        if let Some(id) = self.find_redis_tab(connection_id, &database, &title, &mode, cx) {
            self.focus_tab(&id, cx);
            return Some(id);
        }
        let services = cx.try_global::<Services>()?.clone();
        let id = new_tab_id();
        let mut record = TabRecord::blank(id.clone(), now_ms(), connection_id, &database, mode);
        record.title = title;
        let browser = self.build_redis_browser(connection_id, db, services, window, cx);
        self.register_tab(
            record,
            TabContent::RedisBrowser(browser),
            RegisterOptions { activate: true, insert_after: None },
            Vec::new(),
            cx,
        );
        Some(id)
    }

    /// `openRedisInstanceInfo` (`RH:1850-1855`): `createTab(connectionId, "0", "{name} - Instance Info",
    /// "redis-dashboard")`, found again by identity. Nothing connects here (Vue does not either).
    pub fn open_redis_instance_info(
        &mut self,
        connection_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        let config = self.saved_config(connection_id)?;
        let name = if config.name.is_empty() { "Redis" } else { config.name.as_str() };
        let title = format!("{name} - {}", t(cx, "contextMenu.instanceInfo"));
        let mode = TabMode::Other(REDIS_DASHBOARD_MODE.into());
        if let Some(id) = self.find_redis_tab(connection_id, "0", &title, &mode, cx) {
            self.focus_tab(&id, cx);
            return Some(id);
        }
        let services = cx.try_global::<Services>()?.clone();
        let id = new_tab_id();
        let mut record = TabRecord::blank(id.clone(), now_ms(), connection_id, "0", mode);
        record.title = title;
        let (shell, subscriptions) = self.build_redis_dashboard(connection_id, services, None, window, cx);
        self.register_tab(
            record,
            TabContent::RedisDashboard(shell),
            RegisterOptions { activate: true, insert_after: None },
            subscriptions,
            cx,
        );
        Some(id)
    }

    /// The one place an Instance Info shell is made (a new tab and the restore): it takes the connection's
    /// mode, and its `StateChanged` saves the open tabs (`trackUiState`).
    fn build_redis_dashboard(
        &mut self,
        connection_id: &str,
        services: Services,
        page_state: Option<serde_json::Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<RedisDashboardShell>, Vec<Subscription>) {
        let config = self.saved_config(connection_id);
        let id = connection_id.to_string();
        let shell = cx.new(|cx| RedisDashboardShell::new(id, services, page_state, window, cx));
        if let Some(config) = config {
            shell.update(cx, |shell, cx| shell.apply_config(&config, cx));
        }
        let saved = cx.subscribe(&shell, |this, _, _: &DashboardEvent, cx| this.schedule_open_tabs_save(cx));
        (shell, vec![saved])
    }

    /// `findTabByIdentity` for a Redis tab that still has its content.
    fn find_redis_tab(
        &self,
        connection_id: &str,
        database: &str,
        title: &str,
        mode: &TabMode,
        cx: &gpui_kit::App,
    ) -> Option<TabId> {
        let id = self.tab_store.read(cx).find_by_identity(connection_id, database, title, mode, None, None)?.id.clone();
        self.contents.contains_key(&id).then_some(id)
    }

    /// The one place a [`RedisBrowser`] is made (a new tab and the restore). Task 9 builds the pane
    /// and the detail and command slots here.
    pub(super) fn build_redis_browser(
        &mut self,
        connection_id: &str,
        db: u32,
        services: Services,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RedisBrowser> {
        let config = self.saved_config(connection_id);
        let connection_id = connection_id.to_string();
        let browser = cx.new(|cx| RedisBrowser::new(connection_id, db, services, window, cx));
        if let Some(config) = config {
            browser.update(cx, |browser, cx| browser.apply_config(&config, cx));
        }
        browser
    }

    /// The saved connections were reloaded: every open browser takes its connection's key separator, scan
    /// page size and key templates again.
    pub(super) fn sync_redis_configs(&mut self, cx: &mut Context<Self>) {
        let browsers: Vec<Entity<RedisBrowser>> = self
            .contents
            .values()
            .filter_map(|content| match content {
                TabContent::RedisBrowser(browser) => Some(browser.clone()),
                _ => None,
            })
            .collect();
        for browser in browsers {
            let id = browser.read(cx).connection_id().to_string();
            if let Some(config) = self.saved_config(&id) {
                browser.update(cx, |browser, cx| browser.apply_config(&config, cx));
            }
        }
        let shells: Vec<Entity<RedisDashboardShell>> = self
            .contents
            .values()
            .filter_map(|content| match content {
                TabContent::RedisDashboard(shell) => Some(shell.clone()),
                _ => None,
            })
            .collect();
        for shell in shells {
            let id = shell.read(cx).connection_id().to_string();
            if let Some(config) = self.saved_config(&id) {
                shell.update(cx, |shell, cx| shell.apply_config(&config, cx));
            }
        }
    }

    /// The tabs `applyRestoredOpenTabs` brings back: a `redis` tab's browser, a `redis-dashboard` tab's
    /// shell (its saved page state is `uiState.page["redis-dashboard"]["RedisDashboard"]`). `None` when the
    /// connection is gone or the database is not a number.
    pub(super) fn restore_redis_content(
        &mut self,
        record: &TabRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(TabContent, Vec<Subscription>)> {
        self.saved_config(&record.connection_id)?;
        let services = cx.try_global::<Services>()?.clone();
        match record.mode.as_str() {
            REDIS_MODE => {
                let db: u32 = record.database.trim().parse().ok()?;
                let browser = self.build_redis_browser(&record.connection_id, db, services, window, cx);
                Some((TabContent::RedisBrowser(browser), Vec::new()))
            }
            REDIS_DASHBOARD_MODE => {
                let page_state = record
                    .extra
                    .get("uiState")
                    .and_then(|ui| ui.get("page"))
                    .and_then(|page| page.get(REDIS_DASHBOARD_MODE))
                    .and_then(|page| page.get("RedisDashboard"))
                    .cloned();
                let connection_id = record.connection_id.clone();
                let (shell, subscriptions) =
                    self.build_redis_dashboard(&connection_id, services, page_state, window, cx);
                Some((TabContent::RedisDashboard(shell), subscriptions))
            }
            _ => None,
        }
    }

    /// `onActivated` / `onDeactivated` of the Redis tabs. Vue keeps one `KeepAlive` per editor group, so a
    /// Redis tab is visible while it is the active tab of any group (and the settings page is not covering
    /// the editor area): it is paused only when it is hidden in every group.
    pub(super) fn sync_redis_front(&mut self, cx: &mut Context<Self>) {
        let is_redis = |id: &TabId, this: &Self| {
            matches!(this.contents.get(id), Some(TabContent::RedisBrowser(_) | TabContent::RedisDashboard(_)))
        };
        let mut front: HashSet<TabId> = HashSet::new();
        if !self.settings.active {
            for group in self.tab_store.read(cx).groups() {
                if let Some(id) = group.active_tab_id.as_ref().filter(|id| is_redis(id, self)) {
                    front.insert(id.clone());
                }
            }
            if let Some(id) = self.active_tab_id(cx).filter(|id| is_redis(id, self)) {
                front.insert(id);
            }
        }
        // A browser that is not visible is hidden, whatever told it before (a restored tab that never was in
        // front, a tab moved to another group).
        let hidden: Vec<Entity<RedisBrowser>> = self
            .contents
            .iter()
            .filter(|(id, _)| !front.contains(*id))
            .filter_map(|(_, content)| match content {
                TabContent::RedisBrowser(browser) if browser.read(cx).is_active() => Some(browser.clone()),
                _ => None,
            })
            .collect();
        for browser in hidden {
            browser.update(cx, |browser, cx| browser.on_deactivated(cx));
        }
        let previous = std::mem::replace(&mut self.redis_tabs.front, front.clone());
        for id in previous.difference(&front) {
            // The sweep above already paused a browser that was active.
            if let Some(TabContent::RedisDashboard(shell)) = self.contents.get(id).cloned() {
                shell.update(cx, |shell, cx| shell.on_deactivated(cx));
            }
        }
        // Every visible browser that is not active yet starts or resumes: also a restored tab that is the
        // active tab of an unfocused group.
        let mut visible: Vec<TabId> = front.iter().cloned().collect();
        visible.sort();
        for id in visible {
            match self.contents.get(&id).cloned() {
                Some(TabContent::RedisBrowser(browser)) => {
                    if !browser.read(cx).is_active() {
                        browser.update(cx, |browser, cx| browser.on_activated(cx));
                    }
                }
                Some(TabContent::RedisDashboard(shell)) if !previous.contains(&id) => {
                    shell.update(cx, |shell, cx| shell.on_activated(cx));
                }
                _ => {}
            }
        }
    }

    /// The Redis rows' menu (`SidebarEvent::RedisMenu`).
    pub(super) fn on_redis_menu(
        &mut self,
        action: RedisMenuAction,
        node: &TreeNode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone().filter(|id| !id.is_empty()) else { return };
        match action {
            RedisMenuAction::InstanceInfo => {
                self.open_redis_instance_info(&connection_id, window, cx);
            }
            RedisMenuAction::SetAlias => {
                if let Some(db) = node_db(node) {
                    self.open_redis_alias_dialog(&connection_id, db, window, cx);
                }
            }
            RedisMenuAction::FlushDb => {
                if let Some(db) = node_db(node) {
                    self.request_redis_flush(connection_id, db, window, cx);
                }
            }
        }
    }

    /// `prepareRedisDatabaseAliasDialog` (`DM:954-960`): the dialog opens on the current alias. A save goes
    /// through the tree's backend; on success the saved connections reload and the bus relabels the rows.
    pub fn open_redis_alias_dialog(
        &mut self,
        connection_id: &str,
        db: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .saved_config(connection_id)
            .and_then(|config| alias_of(&config.redis_database_aliases, &db.to_string()))
            .unwrap_or_default();
        let tree = self.sidebar_tree.downgrade();
        let id = connection_id.to_string();
        let save: SaveFn = Rc::new(move |alias, cx| {
            let id = id.clone();
            match tree.upgrade() {
                Some(tree) => tree.read(cx).set_redis_database_alias(id, db, alias),
                None => Box::pin(async { Err("The sidebar is closed".to_string()) }),
            }
        });
        let Some(dialog) = open_alias_dialog(db, &current, save, window, cx) else { return };
        let id = connection_id.to_string();
        cx.subscribe(&dialog, move |this, _, event: &AliasDialogEvent, cx| {
            let AliasDialogEvent::Saved { aliases, .. } = event;
            this.reload_connections(cx);
            let (connection_id, aliases) = (id.clone(), aliases.clone());
            redis_bus(cx).update(cx, |_, cx| cx.emit(RedisBusEvent::AliasChanged { connection_id, aliases }));
        })
        .detach();
    }

    /// `showFlushRedisDbConfirm` (`RH:5049-5055`): the danger dialog, then `FLUSHDB`.
    pub fn request_redis_flush(&mut self, connection_id: String, db: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let flush = services_flush(self.executor_for(cx), services);
        open_flush_confirm(connection_id, db, flush, window, cx);
    }
}
