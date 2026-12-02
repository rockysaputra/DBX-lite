//! P5.4 Task 6: the Instance Info tab over a real workspace (temp data dir, one saved Redis connection `c1`,
//! a fake console backend through `DashboardBackendOverride`): the page state is saved under
//! `uiState.page["redis-dashboard"]["RedisDashboard"]`, a restored tab reads it back, the activation hooks reach
//! the Dashboard, and no other tab mode changes.
//!
//! Vue: `lib/tabs/tabUiState.ts:1-62`, `RedisDashboard.vue:39-61`, `queryStore.ts` (`saveTabs`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_app::redis::{RedisCommandResult, RedisNodeEndpoint};
use dbx_core::history::HistoryEntry;
use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::console_backend::RedisConsoleBackend;
use dbx_gpui::redis::dashboard_shell::DashboardBackendOverride;
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::table_data::meta::TableMetaCache;
use dbx_gpui::tabs::model::{new_tab_id, RegisterOptions, TabMode, TabRecord, TabStore};
use dbx_gpui::tabs::persist::RestoredTabs;
use dbx_gpui::tabs::saver::OpenTabsSink;
use dbx_gpui::workspace::editor_group::TabContent;
use dbx_gpui::workspace::Workspace;
use futures::future::BoxFuture;
use gpui_kit::{px, size, AppContext as _, Entity, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn redis_config() -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Cache", "db_type": "redis", "host": "127.0.0.1", "port": 1,
        "username": "", "password": "",
    }))
    .expect("redis config")
}

fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..800 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

const INFO: &str = "# Server\r\nredis_version:7.2.4\r\n\r\n# Stats\r\ntotal_commands_processed:10\r\n";

/// Every INFO answers with [`INFO`]; the number of calls is the observable.
#[derive(Default)]
struct FakeBackend {
    infos: Mutex<usize>,
}

impl RedisConsoleBackend for FakeBackend {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn execute(&self, _: &str, _: u32, _: &str, _: bool) -> BoxFuture<'static, Result<RedisCommandResult, String>> {
        *self.infos.lock().unwrap() += 1;
        let result: RedisCommandResult =
            serde_json::from_value(json!({ "command": "INFO ALL", "safety": "allowed", "value": INFO })).unwrap();
        Box::pin(async move { Ok(result) })
    }

    fn command_docs(
        &self,
        _: &str,
        _: u32,
    ) -> BoxFuture<'static, Result<Vec<dbx_gpui::redis::docs::CommandDoc>, String>> {
        Box::pin(async { Err("unused".into()) })
    }

    fn scan_completion_keys(&self, _: &str, _: u32) -> BoxFuture<'static, Result<Vec<String>, String>> {
        Box::pin(async { Err("unused".into()) })
    }

    fn cluster_master_nodes(&self, _: &str) -> BoxFuture<'static, Result<Vec<RedisNodeEndpoint>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn save_history(&self, _: HistoryEntry) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn refresh_db_key_counts(&self, _: &str) -> BoxFuture<'static, Vec<(u32, u64)>> {
        Box::pin(async { Vec::new() })
    }

    fn scrub(&self, _: &str, text: String) -> BoxFuture<'static, String> {
        Box::pin(async move { text })
    }
}

#[derive(Default)]
struct Recorder {
    payloads: Mutex<Vec<Value>>,
}

struct RecordingSink(Arc<Recorder>);

impl OpenTabsSink for RecordingSink {
    fn write(&self, payload: Value) -> BoxFuture<'static, Result<(), String>> {
        self.0.payloads.lock().unwrap().push(payload);
        Box::pin(async { Ok(()) })
    }
}

struct Harness {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    backend: Rc<FakeBackend>,
    recorder: Arc<Recorder>,
}

fn open_workspace(cx: &mut TestAppContext, dir: &Path) -> Harness {
    cx.executor().allow_parking();
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    block(services.connections().upsert(redis_config())).expect("save connection");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    let backend = Rc::new(FakeBackend::default());
    let shared: Rc<dyn RedisConsoleBackend> = backend.clone();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services.clone());
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(TableMetaCache::new());
        cx.set_global(DashboardBackendOverride(shared));
        dbx_gpui::ddl::install(&services, cx);
        dbx_gpui::workspace::shortcuts::init(cx);
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace = slot.borrow_mut().take().expect("workspace");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    let ready = workspace.clone();
    wait_until(&mut cx, |cx| {
        cx.update(|_, cx| ready.read(cx).connections_loaded() && ready.read(cx).open_tabs_ready())
    });
    let recorder = Arc::new(Recorder::default());
    let sink = recorder.clone();
    cx.update(|_, cx| {
        workspace.update(cx, |workspace, _| workspace.replace_open_tabs_sink(Arc::new(RecordingSink(sink))))
    });
    Harness { workspace, cx, backend, recorder }
}

impl Harness {
    fn open_info(&mut self) -> Option<String> {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_redis_instance_info("c1", window, cx))
        })
    }

    fn open_db(&mut self, db: u32) -> Option<String> {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_redis_db_tab("c1", db, window, cx))
        })
    }

    fn active_content(&mut self) -> Option<TabContent> {
        self.cx.update(|_, cx| self.workspace.read(cx).active_content(cx))
    }

    fn infos(&self) -> usize {
        *self.backend.infos.lock().unwrap()
    }

    fn dashboard(&mut self) -> Entity<dbx_gpui::redis::dashboard::model::RedisDashboard> {
        let Some(TabContent::RedisDashboard(shell)) = self.active_content() else {
            panic!("the dashboard tab is active")
        };
        self.cx.update(|_, cx| shell.read(cx).dashboard().clone())
    }

    /// The payload `flush_open_tabs` writes now, waited for with bounded sleeps.
    fn flushed(&mut self) -> Value {
        let before = self.recorder.payloads.lock().unwrap().len();
        let workspace = self.workspace.clone();
        let task = self.cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.flush_open_tabs(cx)));
        let recorder = self.recorder.clone();
        wait_until(&mut self.cx, |_| recorder.payloads.lock().unwrap().len() > before);
        drop(task);
        self.recorder.payloads.lock().unwrap().last().cloned().unwrap()
    }

    fn restore(&mut self, mode: &str, database: &str, title: &str, ui_state: Option<Value>) {
        let mut store = TabStore::new();
        let mut record = TabRecord::blank(new_tab_id(), 1, "c1", database, TabMode::Other(mode.into()));
        record.title = title.to_string();
        if let Some(ui) = ui_state {
            record.extra.insert("uiState".into(), ui);
        }
        store.register(record, RegisterOptions { activate: true, insert_after: None });
        let restored = RestoredTabs { store, per_tab: HashMap::new() };
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.apply_restored_tabs(restored, window, cx))
        });
        self.cx.run_until_parked();
    }
}

fn tab_with_mode<'a>(payload: &'a Value, mode: &str) -> &'a Value {
    payload["tabs"]
        .as_array()
        .expect("tabs")
        .iter()
        .find(|tab| tab["mode"] == mode)
        .unwrap_or_else(|| panic!("a {mode} tab in {payload}"))
}

#[gpui_kit::test]
fn dashboard_state_persists_under_the_redis_dashboard_namespace(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    h.open_info().expect("tab");
    h.cx.run_until_parked();
    let dashboard = h.dashboard();
    h.cx.update(|_, cx| {
        dashboard.update(cx, |dashboard, cx| {
            dashboard.set_search("mem".into(), cx);
            dashboard.set_interval(5, cx);
        })
    });
    let payload = h.flushed();
    let page = &tab_with_mode(&payload, "redis-dashboard")["uiState"]["page"]["redis-dashboard"]["RedisDashboard"];
    assert_eq!(page["searchQuery"], "mem");
    assert_eq!(page["autoRefreshInterval"], 5);
    assert!(page["collapsedSections"].is_array());
}

#[gpui_kit::test]
fn state_change_saves_the_tab_after_the_debounce(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    h.open_info().expect("tab");
    h.cx.run_until_parked();
    let dashboard = h.dashboard();
    let before = h.recorder.payloads.lock().unwrap().len();
    h.cx.update(|_, cx| dashboard.update(cx, |dashboard, cx| dashboard.set_search("cpu".into(), cx)));
    h.cx.executor().advance_clock(Duration::from_millis(400));
    let recorder = h.recorder.clone();
    wait_until(&mut h.cx, |_| recorder.payloads.lock().unwrap().len() > before);
    let payload = h.recorder.payloads.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        tab_with_mode(&payload, "redis-dashboard")["uiState"]["page"]["redis-dashboard"]["RedisDashboard"]
            ["searchQuery"],
        "cpu"
    );
}

#[gpui_kit::test]
fn restored_dashboard_tab_reads_its_state(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    let saved = json!({ "page": { "redis-dashboard": { "RedisDashboard": {
        "searchQuery": "cpu", "collapsedSections": ["Server"], "autoRefreshInterval": 30, "selectedNodeAddress": "10.0.0.1:7000",
    } } } });
    h.restore("redis-dashboard", "0", "Cache - Instance Info", Some(saved));
    let dashboard = h.dashboard();
    let state = h.cx.update(|_, cx| dashboard.read(cx).ui_state());
    assert_eq!(state.search_query, "cpu");
    assert_eq!(state.collapsed_sections, Some(vec!["Server".to_string()]));
    assert_eq!(state.auto_refresh_interval, 30);
    let input = h.cx.update(|_, cx| dashboard.read(cx).search_input().read(cx).value().to_string());
    assert_eq!(input, "cpu");
    // A restored interval is shown but starts nothing until the select changes (`watch` is lazy).
    assert!(!h.cx.update(|_, cx| dashboard.read(cx).has_timer()));
}

#[gpui_kit::test]
fn restored_hidden_dashboard_saves_its_state_untouched(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    let saved = json!({ "page": { "redis-dashboard": { "RedisDashboard": { "searchQuery": "keep" } } } });
    // The Dashboard is restored behind a database tab that is the active one.
    let mut store = TabStore::new();
    let mut info = TabRecord::blank(new_tab_id(), 1, "c1", "0", TabMode::Other("redis-dashboard".into()));
    info.title = "Cache - Instance Info".into();
    info.extra.insert("uiState".into(), saved);
    store.register(info, RegisterOptions { activate: false, insert_after: None });
    let mut db = TabRecord::blank(new_tab_id(), 2, "c1", "3", TabMode::Other("redis".into()));
    db.title = "Cache:db3".into();
    store.register(db, RegisterOptions { activate: true, insert_after: None });
    let restored = RestoredTabs { store, per_tab: HashMap::new() };
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.apply_restored_tabs(restored, window, cx)));
    h.cx.run_until_parked();
    assert_eq!(h.infos(), 0, "a tab that was never shown does not connect");
    let payload = h.flushed();
    let page = &tab_with_mode(&payload, "redis-dashboard")["uiState"]["page"]["redis-dashboard"]["RedisDashboard"];
    assert_eq!(*page, json!({ "searchQuery": "keep" }));
}

#[gpui_kit::test]
fn other_modes_live_state_is_unchanged(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    h.open_db(2).expect("tab");
    h.open_info().expect("tab");
    h.cx.run_until_parked();
    let payload = h.flushed();
    let redis = tab_with_mode(&payload, "redis");
    assert!(redis.get("uiState").is_none() || redis["uiState"]["page"].is_null(), "{redis}");
    assert_eq!(redis["database"], "2");
    let info = tab_with_mode(&payload, "redis-dashboard");
    assert_eq!(info["database"], "0");
}

#[gpui_kit::test]
fn activation_hooks_reach_the_dashboard(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    h.open_info().expect("tab");
    h.cx.run_until_parked();
    wait_until(&mut h.cx, |_| true);
    assert_eq!(h.infos(), 1, "the first activation mounts: INFO runs once");
    let dashboard = h.dashboard();
    h.cx.update(|_, cx| dashboard.update(cx, |dashboard, cx| dashboard.set_interval(5, cx)));
    // Another tab comes to the front: the Dashboard is hidden and its timer only marks it due.
    h.open_db(0).expect("tab");
    h.cx.run_until_parked();
    h.cx.executor().advance_clock(Duration::from_secs(12));
    h.cx.run_until_parked();
    assert_eq!(h.infos(), 1, "no fetch while hidden");
    // Back to Instance Info: due, so it fetches at once.
    h.open_info().expect("tab");
    h.cx.run_until_parked();
    assert_eq!(h.infos(), 2);
}

#[gpui_kit::test]
fn instance_info_tab_title_and_mode_are_unchanged(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path());
    let id = h.open_info().expect("tab");
    let tabs = h.cx.update(|_, cx| h.workspace.read(cx).tab_store().read(cx).tabs().to_vec());
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].title, "Cache - Instance Info");
    assert_eq!((tabs[0].database.as_str(), &tabs[0].mode), ("0", &TabMode::Other("redis-dashboard".into())));
    // A second open focuses the same tab.
    assert_eq!(h.open_info().as_deref(), Some(id.as_str()));
}
