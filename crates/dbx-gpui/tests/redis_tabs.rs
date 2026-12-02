//! P5.2 Task 3: the `redis` and `redis-dashboard` tabs, the restore, Set Database Alias, Flush DB and the
//! alias fix on Edit, over a real workspace (temp data dir, one saved Redis connection `c1` that is never
//! connected: the tab paths under test skip the connect). Written, not run (tests run at Build 5).
//!
//! The menu entries and the row click live next to the code: `sidebar/menus.rs`
//! (`menu_entries_are_enabled_for_redis_db_and_connection`) and `sidebar/view/tests_redis.rs`
//! (`redis_db_click_emits_open_not_expand`).
//!
//! Vue: `SidebarTreeRuntimeHost.vue:930-935`, `:1850-1855`, `:5049-5055`,
//! `useSidebarDatabaseSpecificMutationRuntime.ts:954-1003`, `SidebarTreeItemDialogs.vue:398-415`,
//! `ConnectionDialog.vue:2515-2570`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connection_dialog::overlay;
use dbx_gpui::connections::form::{ConnectionForm, GlobalTimeouts, TimeoutInheritance};
use dbx_gpui::connections::submit::connection_config_for_submit;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::alias::{with_alias, Aliases};
use dbx_gpui::redis::alias_dialog::{open_alias_dialog, AliasDialog, AliasDialogEvent, SaveFn};
use dbx_gpui::redis::backend::{KeyWrite, RedisKeyBackend, ScanKeys, ScanValues};
use dbx_gpui::redis::browser::RedisBackendOverride;
use dbx_gpui::redis::bus::{redis_bus, KeyStats, RedisBusEvent};
use dbx_gpui::redis::flush::{finish_flush, open_flush_confirm, FlushFn};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::shortcuts::actions::FocusSearch;
use dbx_gpui::table_data::meta::TableMetaCache;
use dbx_gpui::tabs::groups::SplitDirection;
use dbx_gpui::tabs::model::{new_tab_id, RegisterOptions, TabMode, TabRecord, TabStore};
use dbx_gpui::tabs::persist::RestoredTabs;
use dbx_gpui::widgets::danger_confirm::DangerConfirmDialog;
use dbx_gpui::workspace::editor_group::TabContent;
use dbx_gpui::workspace::redis_tabs::redis_db_title;
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use futures::FutureExt as _;
use gpui_kit::{
    px, size, AppContext as _, BorrowAppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext,
};
use serde_json::json;

// ---------------------------------------------------------------------------------------- harness

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn redis_config(aliases: serde_json::Value) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Cache", "db_type": "redis", "host": "127.0.0.1", "port": 1,
        "username": "", "password": "", "redis_database_aliases": aliases,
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

struct Harness {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
}

fn open_workspace(cx: &mut TestAppContext, dir: &Path, aliases: serde_json::Value) -> Harness {
    cx.executor().allow_parking();
    let services = services::open(AppPaths::at(dir.join("data"))).expect("services");
    block(services.connections().upsert(redis_config(aliases))).expect("save connection");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services.clone());
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(TableMetaCache::new());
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
    Harness { workspace, cx }
}

impl Harness {
    fn open_db(&mut self, db: u32) -> Option<String> {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_redis_db_tab("c1", db, window, cx))
        })
    }

    fn open_info(&mut self) -> Option<String> {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_redis_instance_info("c1", window, cx))
        })
    }

    fn tabs(&mut self) -> Vec<TabRecord> {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).tabs().to_vec())
    }

    fn active_id(&mut self) -> Option<String> {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).active_tab_id().map(str::to_string))
    }

    fn active_content(&mut self) -> Option<TabContent> {
        self.cx.update(|_, cx| self.workspace.read(cx).active_content(cx))
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
    }

    fn dialog_open(&mut self) -> bool {
        self.cx.update(|window, cx| overlay::host(window, cx).is_some_and(|host| host.read(cx).dialog().is_some()))
    }
}

// ------------------------------------------------------------------------------------------ tabs

#[test]
fn title_has_alias_suffix_only_when_set() {
    assert_eq!(redis_db_title("Cache", 3, None), "Cache:db3");
    assert_eq!(redis_db_title("Cache", 3, Some("")), "Cache:db3");
    assert_eq!(redis_db_title("Cache", 3, Some("orders")), "Cache:db3 · orders");
    assert_eq!(redis_db_title("", 0, None), "Redis:db0");
}

#[gpui_kit::test]
fn open_redis_db_registers_one_tab_and_second_click_focuses_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let first = h.open_db(0).expect("tab");
    let tabs = h.tabs();
    assert_eq!(tabs.len(), 1);
    assert_eq!((tabs[0].title.as_str(), tabs[0].database.as_str()), ("Cache:db0", "0"));
    assert_eq!(tabs[0].mode, TabMode::Other("redis".into()));
    assert!(matches!(h.active_content(), Some(TabContent::RedisBrowser(_))));

    // Another database opens a second tab; a click on the first focuses it, no third tab.
    let second = h.open_db(1).expect("tab");
    assert_ne!(first, second);
    assert_eq!(h.active_id().as_deref(), Some(second.as_str()));
    assert_eq!(h.open_db(0).as_deref(), Some(first.as_str()));
    assert_eq!(h.tabs().len(), 2);
    assert_eq!(h.active_id().as_deref(), Some(first.as_str()));
}

#[gpui_kit::test]
fn tab_title_has_alias_suffix(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({ "1": "sessions" }));
    h.open_db(1).expect("tab");
    h.open_db(0).expect("tab");
    let titles: Vec<String> = h.tabs().into_iter().map(|tab| tab.title).collect();
    assert_eq!(titles, ["Cache:db1 · sessions", "Cache:db0"]);
}

#[gpui_kit::test]
fn instance_info_tab_title_and_mode(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let id = h.open_info().expect("tab");
    let tabs = h.tabs();
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].title, "Cache - Instance Info");
    assert_eq!((tabs[0].database.as_str(), &tabs[0].mode), ("0", &TabMode::Other("redis-dashboard".into())));
    assert!(matches!(h.active_content(), Some(TabContent::RedisDashboard(_))));
    // The same identity focuses the open tab.
    h.open_db(0).expect("tab");
    assert_eq!(h.open_info().as_deref(), Some(id.as_str()));
    assert_eq!(h.tabs().len(), 2);
}

fn restore(h: &mut Harness, mode: &str, database: &str, title: &str) {
    let mut store = TabStore::new();
    let mut record = TabRecord::blank(new_tab_id(), 1, "c1", database, TabMode::Other(mode.into()));
    record.title = title.to_string();
    store.register(record, RegisterOptions { activate: true, insert_after: None });
    let restored = RestoredTabs { store, per_tab: HashMap::new() };
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.apply_restored_tabs(restored, window, cx)));
    h.cx.run_until_parked();
}

#[gpui_kit::test]
fn restored_redis_tab_builds_a_browser(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    restore(&mut h, "redis", "4", "Cache:db4");
    let Some(TabContent::RedisBrowser(browser)) = h.active_content() else { panic!("a restored redis tab") };
    let (connection, db) = h.cx.update(|_, cx| (browser.read(cx).connection_id().to_string(), browser.read(cx).db()));
    assert_eq!((connection.as_str(), db), ("c1", 4));
    assert_eq!(h.tabs().len(), 1);
}

#[gpui_kit::test]
fn restored_dashboard_tab_builds_a_shell(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    restore(&mut h, "redis-dashboard", "0", "Cache - Instance Info");
    let Some(TabContent::RedisDashboard(shell)) = h.active_content() else { panic!("a restored dashboard tab") };
    assert_eq!(h.cx.update(|_, cx| shell.read(cx).connection_id().to_string()), "c1");
}

// ------------------------------------------------------------------------------------ alias dialog

type Saved = Arc<Mutex<Aliases>>;

/// A save over an in-memory map: the real `with_alias` edit, the way `ServicesBackend` applies it.
fn memory_save(db: u32, state: Saved, fail: Option<&'static str>) -> SaveFn {
    Rc::new(move |alias, _cx| {
        let state = state.clone();
        async move {
            if let Some(message) = fail {
                return Err(message.to_string());
            }
            let next = with_alias(&state.lock().unwrap(), db, alias.as_deref());
            *state.lock().unwrap() = next.clone();
            Ok(next)
        }
        .boxed()
    })
}

fn aliases(pairs: &[(&str, &str)]) -> Aliases {
    pairs.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect()
}

fn open_dialog(h: &mut Harness, db: u32, current: &str, save: SaveFn) -> Entity<AliasDialog> {
    h.cx.update(|window, cx| open_alias_dialog(db, current, save, window, cx)).expect("the dialog opens")
}

fn type_text(h: &mut Harness, dialog: &Entity<AliasDialog>, text: &str) {
    let dialog = dialog.clone();
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_text(text, window, cx)));
}

fn confirm(h: &mut Harness, dialog: &Entity<AliasDialog>) {
    let dialog = dialog.clone();
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.confirm(window, cx)));
}

#[gpui_kit::test]
fn alias_save_trims_and_clears(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let state: Saved = Arc::new(Mutex::new(Aliases::new()));
    let dialog = open_dialog(&mut h, 3, "", memory_save(3, state.clone(), None));
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    h.cx.update(|_, cx| {
        cx.subscribe(&dialog, move |_, event: &AliasDialogEvent, _| sink.borrow_mut().push(event.clone())).detach()
    });
    type_text(&mut h, &dialog, "  orders  ");
    confirm(&mut h, &dialog);
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| dialog.read(cx).is_closed()));
    assert_eq!(*state.lock().unwrap(), aliases(&[("3", "orders")]));
    assert_eq!(h.toast().as_deref(), Some("Alias for db3 set to orders"));
    assert_eq!(*events.borrow(), [AliasDialogEvent::Saved { db: 3, aliases: aliases(&[("3", "orders")]) }]);
    assert!(!h.dialog_open());

    // A second dialog on the saved alias: Clear Alias removes it and toasts the cleared text.
    let dialog = open_dialog(&mut h, 3, "orders", memory_save(3, state.clone(), None));
    let clear = dialog.clone();
    h.cx.update(|window, cx| clear.update(cx, |dialog, cx| dialog.clear(window, cx)));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| dialog.read(cx).is_closed()));
    assert!(state.lock().unwrap().is_empty());
    assert_eq!(h.toast().as_deref(), Some("Alias for db3 cleared"));
}

#[gpui_kit::test]
fn alias_save_disabled_when_empty(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let state: Saved = Arc::new(Mutex::new(Aliases::new()));
    let dialog = open_dialog(&mut h, 2, "", memory_save(2, state, None));
    assert!(h.cx.update(|_, cx| dialog.read(cx).is_save_disabled(cx)));
    type_text(&mut h, &dialog, "   ");
    assert!(h.cx.update(|_, cx| dialog.read(cx).is_save_disabled(cx)));
    type_text(&mut h, &dialog, "x");
    assert!(!h.cx.update(|_, cx| dialog.read(cx).is_save_disabled(cx)));
    // The input starts on the current alias.
    let dialog = {
        let old = dialog.clone();
        h.cx.update(|window, cx| old.update(cx, |dialog, cx| dialog.cancel(window, cx)));
        open_dialog(&mut h, 2, "cache", memory_save(2, Arc::new(Mutex::new(Aliases::new())), None))
    };
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).text(cx)), "cache");
}

#[gpui_kit::test]
fn alias_clear_removes_only_that_db(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let state: Saved = Arc::new(Mutex::new(aliases(&[("3", "a"), ("5", "b")])));
    let dialog = open_dialog(&mut h, 3, "a", memory_save(3, state.clone(), None));
    let clear = dialog.clone();
    h.cx.update(|window, cx| clear.update(cx, |dialog, cx| dialog.clear(window, cx)));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| dialog.read(cx).is_closed()));
    assert_eq!(*state.lock().unwrap(), aliases(&[("5", "b")]));
}

#[gpui_kit::test]
fn alias_failure_toasts_save_failed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let state: Saved = Arc::new(Mutex::new(Aliases::new()));
    let dialog = open_dialog(&mut h, 1, "", memory_save(1, state.clone(), Some("disk full")));
    type_text(&mut h, &dialog, "orders");
    confirm(&mut h, &dialog);
    wait_until(&mut h.cx, |cx| cx.update(|_, _| true) && cx.update(|_, cx| !dialog.read(cx).is_saving()));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| Toast::message(cx).is_some()));
    assert_eq!(h.toast().as_deref(), Some("Failed to save connection: disk full"));
    assert!(!h.cx.update(|_, cx| dialog.read(cx).is_closed()), "the dialog stays open after a failed save");
    assert!(state.lock().unwrap().is_empty());
}

// ----------------------------------------------------------------------------------------- flush

fn record_bus(h: &mut Harness) -> Rc<RefCell<Vec<RedisBusEvent>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    h.cx.update(|_, cx| {
        let bus = redis_bus(cx);
        cx.subscribe(&bus, move |_, event: &RedisBusEvent, _| sink.borrow_mut().push(event.clone())).detach();
    });
    events
}

#[gpui_kit::test]
fn flush_resets_stats_and_notifies_browsers(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let events = record_bus(&mut h);
    h.cx.update(|_, cx| finish_flush("c1", 2, Ok(()), cx));
    h.cx.run_until_parked();
    assert_eq!(
        *events.borrow(),
        [
            RedisBusEvent::KeyStats {
                connection_id: "c1".into(),
                db: 2,
                stats: KeyStats { loaded: Some(0), total: Some(0), total_delta: None },
            },
            RedisBusEvent::DbFlushed { connection_id: "c1".into(), db: 2 },
        ]
    );
    assert_eq!(h.toast().as_deref(), Some("Redis db2 cleared"));
}

#[gpui_kit::test]
fn flush_on_read_only_shows_backend_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let events = record_bus(&mut h);
    let message = "Connection \"Cache\" is read-only. FLUSHDB is not allowed.";
    h.cx.update(|_, cx| finish_flush("c1", 0, Err(message.into()), cx));
    h.cx.run_until_parked();
    assert!(events.borrow().is_empty(), "a failed flush tells nobody");
    assert_eq!(h.toast(), Some(format!("Operation failed: {message}")));
}

#[gpui_kit::test]
fn flush_confirm_closes_on_error(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let calls = Rc::new(RefCell::new(Vec::new()));
    let log = calls.clone();
    let flush: FlushFn = Rc::new(move |connection_id, db| {
        log.borrow_mut().push((connection_id, db));
        async { Err::<(), String>("boom".into()) }.boxed_local()
    });
    h.cx.update(|window, cx| open_flush_confirm("c1".into(), 4, flush, window, cx));
    h.cx.run_until_parked();
    let dialog =
        h.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<DangerConfirmDialog>().ok())
        })
        .expect("the flush confirm");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string()), "Clear current DB");
    h.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.confirm(window, cx)));
    wait_until(&mut h.cx, |cx| {
        cx.update(|window, cx| overlay::host(window, cx).is_some_and(|host| host.read(cx).dialog().is_none()))
    });
    assert_eq!(*calls.borrow(), [("c1".to_string(), 4)]);
    assert_eq!(h.toast().as_deref(), Some("Operation failed: boom"));
}

// ------------------------------------------------------------------------------------ Edit (R12)

#[test]
fn edit_connection_keeps_redis_aliases() {
    const GLOBAL: GlobalTimeouts = GlobalTimeouts { connect_secs: 10, query_secs: 60 };
    const OWN: TimeoutInheritance = TimeoutInheritance { connect: false, query: false };
    let config = redis_config(json!({ "0": "main", "3": "orders" }));
    let form = ConnectionForm::from_config(&config, OWN, GLOBAL, true);
    assert_eq!(form.config.redis_database_aliases, config.redis_database_aliases, "hydration keeps the map");
    let submitted = connection_config_for_submit(&form, "c1", &mut || 0).expect("submit").config;
    assert_eq!(submitted.redis_database_aliases, config.redis_database_aliases, "Save writes it back");
    // The other three dropped fields are still dropped (owner decision, parity-gaps).
    assert_eq!(submitted.default_schema, None);
    assert_eq!(submitted.visible_database_patterns, None);
}

// ------------------------------------------------------------------- the production start path (fix round)

use std::sync::atomic::{AtomicUsize, Ordering};

use dbx_app::redis::{RedisKeyInfo, RedisKeysExpiryResult, RedisScanResult, RedisValue};
use futures::future::BoxFuture;

/// A backend that answers one page of keys and counts connects and scans.
#[derive(Clone, Default)]
struct CountingBackend {
    connects: Arc<AtomicUsize>,
    scans: Arc<AtomicUsize>,
    ttl_error: Arc<Mutex<Option<String>>>,
}

fn nope<T: Send + 'static>() -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async { Err("not used".to_string()) })
}

impl RedisKeyBackend for CountingBackend {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
    fn scan_keys_batch(&self, _: ScanKeys) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        self.scans.fetch_add(1, Ordering::SeqCst);
        let keys = ["a", "b"]
            .iter()
            .map(|k| RedisKeyInfo {
                key_display: k.to_string(),
                key_raw: k.to_string(),
                key_type: "string".into(),
                ttl: -1,
                size: 0,
                value_preview: String::new(),
            })
            .collect();
        Box::pin(async move { Ok(RedisScanResult { cursor: 0, keys, total_keys: 2 }) })
    }
    fn scan_values(&self, _: ScanValues) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        nope()
    }
    fn get_value(&self, _: &str, _: u32, key_raw: &str) -> BoxFuture<'static, Result<RedisValue, String>> {
        let key_raw = key_raw.to_string();
        Box::pin(async move {
            Ok(RedisValue {
                key_display: "shown".into(),
                key_raw,
                ttl: -1,
                redis_type: "string".into(),
                data: dbx_app::redis::RedisValueData::String {
                    content: dbx_app::redis::RedisBlob {
                        raw_base64: "dg==".into(),
                        encoding: dbx_core::db::redis_driver::RedisBlobEncoding::Utf8,
                    },
                    total_bytes: None,
                    truncated: false,
                },
            })
        })
    }
    fn delete_keys(&self, _: &str, _: u32, _: Vec<String>) -> BoxFuture<'static, Result<u64, String>> {
        nope()
    }
    fn set_keys_ttl(
        &self,
        _: &str,
        _: u32,
        _: Vec<String>,
        _: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>> {
        nope()
    }
    fn set_keys_expire_at(
        &self,
        _: &str,
        _: u32,
        _: Vec<String>,
        _: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>> {
        nope()
    }
    fn set_ttl(&self, _: &str, _: u32, _: &str, _: i64) -> BoxFuture<'static, Result<(), String>> {
        let error = self.ttl_error.lock().unwrap().take();
        Box::pin(async move { error.map_or(Ok(()), Err) })
    }
    fn set_expire_at(&self, _: &str, _: u32, _: &str, _: i64) -> BoxFuture<'static, Result<(), String>> {
        nope()
    }
    fn check_json_module(&self, _: &str, _: u32) -> BoxFuture<'static, Result<bool, String>> {
        nope()
    }
    fn write(&self, _: &str, _: u32, _: KeyWrite) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

impl CountingBackend {
    fn install(&self, h: &mut Harness) {
        let backend: Rc<dyn RedisKeyBackend> = Rc::new(self.clone());
        h.cx.update(|_, cx| cx.set_global(RedisBackendOverride(backend)));
    }

    fn counts(&self) -> (usize, usize) {
        (self.connects.load(Ordering::SeqCst), self.scans.load(Ordering::SeqCst))
    }
}

impl Harness {
    fn browser_of(&mut self, id: &str) -> Entity<dbx_gpui::redis::browser::RedisBrowser> {
        let id = id.to_string();
        let workspace = self.workspace.clone();
        self.cx.update(|_, cx| match workspace.read(cx).content(&id).cloned() {
            Some(TabContent::RedisBrowser(browser)) => browser,
            _ => panic!("no redis browser for {id}"),
        })
    }

    fn browser_active(&mut self, id: &str) -> bool {
        let browser = self.browser_of(id);
        self.cx.update(|_, cx| browser.read(cx).is_active())
    }
}

/// M6: the first activation starts a tab, a hidden one connects and scans nothing.
#[gpui_kit::test]
fn opened_redis_tab_loads_on_first_activation_only(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let backend = CountingBackend::default();
    backend.install(&mut h);
    let first = h.open_db(0).expect("tab");
    h.cx.run_until_parked();
    let second = h.open_db(1).expect("tab");
    h.cx.run_until_parked();
    assert_eq!(backend.counts(), (2, 2), "each tab started once, when it came to the front");
    assert!(!h.browser_active(&first) && h.browser_active(&second));
    // Back to the first: it ensures the connection again and reloads its discarded keys (one connect, one scan).
    assert_eq!(h.open_db(0).as_deref(), Some(first.as_str()));
    h.cx.run_until_parked();
    assert_eq!(backend.counts().0, 3);
}

fn two_groups(h: &mut Harness) -> (String, String) {
    let first = h.open_db(0).expect("tab");
    let second = h.open_db(1).expect("tab");
    let workspace = h.workspace.clone();
    let moved = second.clone();
    h.cx.update(|_, cx| {
        let store = workspace.read(cx).tab_store().clone();
        store.update(cx, |store, cx| {
            assert!(store.split(&moved, SplitDirection::Right, "g2".into()));
            cx.notify();
        })
    });
    h.cx.run_until_parked();
    (first, second)
}

/// I1: a Redis tab that is the active tab of an unfocused group stays active.
#[gpui_kit::test]
fn split_group_keeps_its_redis_browser_active(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let backend = CountingBackend::default();
    backend.install(&mut h);
    let (first, second) = two_groups(&mut h);
    assert!(h.browser_active(&first), "visible in the left group");
    assert!(h.browser_active(&second), "visible and focused in the right group");
    let scans = backend.counts().1;
    // Focus the left group, then the right one: neither is ever paused.
    let workspace = h.workspace.clone();
    for group in ["main", "g2"] {
        h.cx.update(|_, cx| {
            let store = workspace.read(cx).tab_store().clone();
            store.update(cx, |store, cx| {
                store.focus_group(group);
                cx.notify();
            })
        });
        h.cx.run_until_parked();
        assert!(h.browser_active(&first) && h.browser_active(&second), "after focusing {group}");
    }
    assert_eq!(backend.counts().1, scans, "no reload: nothing was discarded");
}

/// I1: a restored Redis tab in an unfocused group starts.
#[gpui_kit::test]
fn restored_redis_tab_in_unfocused_group_starts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let backend = CountingBackend::default();
    backend.install(&mut h);
    let mut store = TabStore::new();
    let mut ids = Vec::new();
    for db in ["0", "1"] {
        let mut record = TabRecord::blank(new_tab_id(), 1, "c1", db, TabMode::Other("redis".into()));
        record.title = format!("Cache:db{db}");
        ids.push(record.id.clone());
        store.register(record, RegisterOptions { activate: true, insert_after: None });
    }
    assert!(store.split(&ids[1], SplitDirection::Right, "g2".into()));
    let restored = RestoredTabs { store, per_tab: HashMap::new() };
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.apply_restored_tabs(restored, window, cx)));
    h.cx.run_until_parked();
    assert!(h.browser_active(&ids[0]) && h.browser_active(&ids[1]));
    assert_eq!(backend.counts(), (2, 2), "both visible tabs connected and scanned");
}

/// I6: Mod+F in a Redis tab focuses the key search, not the sidebar's.
#[gpui_kit::test]
fn mod_f_in_redis_tab_focuses_key_search(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    CountingBackend::default().install(&mut h);
    let id = h.open_db(0).expect("tab");
    h.cx.run_until_parked();
    let browser = h.browser_of(&id);
    h.cx.update(|window, _| window.activate_window());
    h.cx.dispatch_action(FocusSearch);
    h.cx.run_until_parked();
    let input = h.cx.update(|_, cx| browser.read(cx).key_pane().read(cx).search_input().clone());
    assert!(h.cx.update(|window, cx| input.read(cx).focus_handle(cx).is_focused(window)));
}

/// M3: the key search takes the focus when the browser first shows.
#[gpui_kit::test]
fn first_activation_focuses_key_search(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    CountingBackend::default().install(&mut h);
    let id = h.open_db(0).expect("tab");
    h.cx.update(|window, _| window.activate_window());
    h.cx.run_until_parked();
    let browser = h.browser_of(&id);
    let input = h.cx.update(|_, cx| browser.read(cx).key_pane().read(cx).search_input().clone());
    assert!(h.cx.update(|window, cx| input.read(cx).focus_handle(cx).is_focused(window)));
}

/// M5: Apply in Settings reaches an open browser.
#[gpui_kit::test]
fn settings_apply_updates_open_browsers(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    CountingBackend::default().install(&mut h);
    let id = h.open_db(0).expect("tab");
    h.cx.run_until_parked();
    let browser = h.browser_of(&id);
    let infinite = |h: &mut Harness| {
        h.cx.update(|_, cx| browser.read(cx).key_pane().read(cx).key_list().read(cx).settings().infinite_scroll)
    };
    assert!(!infinite(&mut h));
    h.cx.update(|_, cx| {
        cx.update_global::<EditorSettingsView, _>(|view, _| view.set_raw("infiniteScroll", json!(true)))
    });
    h.cx.run_until_parked();
    assert!(infinite(&mut h));
}

/// I2: the failure toast the create-key dialog emits after its write reaches the pane although the dialog
/// closes in the same update.
#[gpui_kit::test]
fn create_key_failure_toast_reaches_the_pane(cx: &mut TestAppContext) {
    use dbx_gpui::redis::expiry::ExpiryMode;
    use dbx_gpui::redis::key_pane::KeyPaneEvent;

    let dir = tempfile::tempdir().unwrap();
    let mut h = open_workspace(cx, dir.path(), json!({}));
    let backend = CountingBackend::default();
    *backend.ttl_error.lock().unwrap() = Some("TTL command failed".into());
    backend.install(&mut h);
    let id = h.open_db(0).expect("tab");
    h.cx.run_until_parked();
    let browser = h.browser_of(&id);
    let pane = h.cx.update(|_, cx| browser.read(cx).key_pane().clone());
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let _keep = h.cx.update(|_, cx| {
        cx.subscribe(&pane, move |_, event: &KeyPaneEvent, _| {
            if let KeyPaneEvent::Toast(text, ms) = event {
                sink.borrow_mut().push((text.to_string(), *ms));
            }
        })
    });
    h.cx.update(|window, cx| pane.update(cx, |pane, cx| pane.open_create_key(None, window, cx)));
    let dialog = h.cx.update(|_, cx| pane.read(cx).create_dialog()).expect("the dialog opens");
    h.cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| {
            dialog.set_name("user:1", window, cx);
            dialog.set_value_text("v", window, cx);
            dialog.set_expiry(ExpiryMode::Ttl, cx);
            dialog.set_ttl_text("90", window, cx);
            dialog.submit(window, cx);
        })
    });
    for _ in 0..6 {
        h.cx.run_until_parked();
    }
    assert!(events.borrow().contains(&("TTL command failed".to_string(), 5_000)), "{:?}", events.borrow());
    assert!(h.cx.update(|_, cx| pane.read(cx).create_dialog()).is_none(), "the dialog is gone");
}
