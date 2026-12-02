//! The Instance Info tab (`mode === "redis-dashboard"`, `RedisDashboard.vue`). P5.2 Task 3 opens the tab with
//! this shell and P5.4 Task 6 fills it: the shell builds the [`RedisDashboard`] from the saved page namespace,
//! forwards the tab's activation and passes the dashboard's `StateChanged` on to the workspace (the tab
//! saves its page state) and its toasts to the window.

use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::{div, prelude::*, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window};
use serde_json::Value;

use super::console::command_pane::core_backend;
use super::console_backend::RedisConsoleBackend;
use super::dashboard::model::{DashboardEvent, RedisDashboard};
use super::dashboard::state::DashboardUiState;
use crate::services::Services;
use crate::workspace::title_bar::Toast;

/// Tests: the backend every new Dashboard uses instead of the core one.
#[derive(Clone)]
pub struct DashboardBackendOverride(pub Rc<dyn RedisConsoleBackend>);

impl gpui_kit::Global for DashboardBackendOverride {}

pub struct RedisDashboardShell {
    connection_id: String,
    dashboard: Entity<RedisDashboard>,
    /// `uiState.page["redis-dashboard"]["RedisDashboard"]` of a restored tab, written back as it is until
    /// the Dashboard has been shown (a Vue tab that was never mounted saves nothing).
    restored_page_state: Option<Value>,
    _subscription: Subscription,
}

impl EventEmitter<DashboardEvent> for RedisDashboardShell {}

impl RedisDashboardShell {
    pub fn new(
        connection_id: String,
        services: Services,
        restored_page_state: Option<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let backend: Rc<dyn RedisConsoleBackend> = match cx.try_global::<DashboardBackendOverride>() {
            Some(over) => over.0.clone(),
            None => core_backend(&services, cx),
        };
        let restored = restored_page_state.as_ref().map(DashboardUiState::from_json).unwrap_or_default();
        let id = connection_id.clone();
        let dashboard = cx.new(|cx| RedisDashboard::new(id, false, restored, backend, window, cx));
        let subscription = cx.subscribe(&dashboard, |_, _, event: &DashboardEvent, cx| match event {
            DashboardEvent::StateChanged => cx.emit(DashboardEvent::StateChanged),
            DashboardEvent::Toast(message, millis) => Toast::show(message.clone(), Duration::from_millis(*millis), cx),
        });
        Self { connection_id, dashboard, restored_page_state, _subscription: subscription }
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn dashboard(&self) -> &Entity<RedisDashboard> {
        &self.dashboard
    }

    /// The saved connection (`isClusterMode` follows `redis_connection_mode`).
    pub fn apply_config(&mut self, config: &ConnectionConfig, cx: &mut Context<Self>) {
        let cluster = config.redis_connection_mode.as_deref() == Some("cluster");
        self.dashboard.update(cx, |dashboard, cx| dashboard.set_cluster_mode(cluster, cx));
    }

    /// The page namespace to save: the Dashboard's own once it has been shown, else the restored one.
    pub fn page_state(&self, cx: &gpui_kit::App) -> Option<Value> {
        let dashboard = self.dashboard.read(cx);
        if dashboard.is_started() {
            Some(dashboard.ui_state().to_json())
        } else {
            self.restored_page_state.clone()
        }
    }

    pub fn on_activated(&mut self, cx: &mut Context<Self>) {
        self.dashboard.update(cx, |dashboard, cx| dashboard.on_activated(cx));
    }

    pub fn on_deactivated(&mut self, cx: &mut Context<Self>) {
        self.dashboard.update(cx, |dashboard, cx| dashboard.on_deactivated(cx));
    }
}

impl Render for RedisDashboardShell {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().id("redis-dashboard-shell").size_full().child(self.dashboard.clone())
    }
}
