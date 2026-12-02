//! P5.4 Task 4: the query tab's Redis run path over a fake `BatchExec` (no network): result shaping on the grid,
//! the database follow-up, the guards through the real dialogs, the shield button, Stop, history, the sidebar side
//! effects. Lives next to the surface because it needs the tab's private executor seam.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use gpui_kit::{TestAppContext, VisualTestContext};
use serde_json::{json, Value};

use super::*;
use crate::connection_dialog::modal_queue::{active_view, has_active};
use crate::i18n::Locale;
use crate::query::executor::ConnectionAccess;
use crate::query::fixture;
use crate::query::guards::tests::{config as test_config, ManualClock};
use crate::query::guards::{Clock, ReadOnlyUnlocks};
use crate::query::redis_effects::CountsSource;
use crate::query::toolbar::{control_enabled, control_look, Control, LookFlags, RunLook, ToolbarState};
use crate::redis::bus::{redis_bus, RedisBusEvent};
use crate::redis::completion_cache::completion_cache;
use crate::redis::query_run::BatchExec;
use crate::redis::shield::{set_shield, shield_on};
use crate::widgets::danger_confirm::DangerConfirmDialog;

const CONNECTION: &str = "c1";

/// Answers from `replies` (default `"OK"`), records every call, can hold the first command until released.
#[derive(Default)]
pub(super) struct FakeExec {
    replies: Mutex<HashMap<String, Result<Value, String>>>,
    calls: Mutex<Vec<(u32, String, bool)>>,
    thread: Mutex<Option<ThreadId>>,
    gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    started: AtomicUsize,
}

impl FakeExec {
    pub(super) fn reply(&self, command: &str, reply: Result<Value, String>) {
        self.replies.lock().unwrap().insert(command.to_string(), reply);
    }

    pub(super) fn commands(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|call| call.1.clone()).collect()
    }

    pub(super) fn dbs(&self) -> Vec<u32> {
        self.calls.lock().unwrap().iter().map(|call| call.0).collect()
    }
}

impl BatchExec for FakeExec {
    fn run(&self, _: &str, db: u32, command: &str, skip: bool) -> BoxFuture<'static, Result<Value, String>> {
        *self.thread.lock().unwrap() = Some(std::thread::current().id());
        self.calls.lock().unwrap().push((db, command.to_string(), skip));
        self.started.fetch_add(1, Ordering::SeqCst);
        let gate = self.gate.lock().unwrap().take();
        let reply = self.replies.lock().unwrap().get(command).cloned().unwrap_or_else(|| Ok(json!("OK")));
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            reply
        })
    }
}

/// The connection is always found and always open.
struct FakeAccess(ConnectionConfig);

impl ConnectionAccess for FakeAccess {
    fn config(&self, _: &str) -> BoxFuture<'static, Option<ConnectionConfig>> {
        let config = self.0.clone();
        Box::pin(async move { Some(config) })
    }

    fn secret_configs(&self, _: &str) -> BoxFuture<'static, Vec<ConnectionConfig>> {
        let config = self.0.clone();
        Box::pin(async move { vec![config] })
    }

    fn ensure_connected(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<String, String>> {
        Box::pin(async move { Ok(config.id) })
    }
}

struct WithDialogs {
    surface: Entity<QuerySurface>,
    overlay: Entity<crate::connection_dialog::overlay::OverlayHost>,
}

impl Render for WithDialogs {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.surface.clone()).child(self.overlay.clone())
    }
}

pub(super) struct Rig {
    pub(super) surface: Entity<QuerySurface>,
    pub(super) cx: VisualTestContext,
    pub(super) exec: Arc<FakeExec>,
    pub(super) clock: Arc<ManualClock>,
    pub(super) _dir: tempfile::TempDir,
}

pub(super) fn redis(read_only: bool, production: bool) -> ConnectionConfig {
    let mut config = test_config("redis", read_only, production);
    config.id = CONNECTION.into();
    config
}

pub(super) fn rig(cx: &mut TestAppContext, config: ConnectionConfig) -> Rig {
    cx.executor().allow_parking();
    let clock = Arc::new(ManualClock::default());
    let store_clock: Arc<dyn Clock> = Arc::new(clock.clone());
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        crate::editor::init(cx);
        cx.set_global(I18n::new(Locale::En));
        cx.set_global(crate::settings::editor::EditorSettingsView::defaults());
        cx.set_global(ReadOnlyUnlocks::new(store_clock, None));
    });
    let dir = tempfile::tempdir().expect("temp dir");
    let root = fixture::FixtureRoot::create_in(dir.path()).expect("fixture root");
    let session = fixture::open_fixture_session(&root).expect("fixture session");
    std::mem::forget(root);
    let exec = Arc::new(FakeExec::default());
    let executor = Executor::with_access(
        session.state.clone(),
        session.state.storage.clone(),
        Arc::new(FakeAccess(config.clone())),
    )
    .with_batch_exec(exec.clone());
    let target = QueryTarget { connection_id: CONNECTION.into(), database: "0".into(), schema: None, catalog: None };
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let surface = cx.new(|cx| {
            let mut surface = QuerySurface::new(target, executor, "", window, cx);
            surface.set_connection(Some(config), cx);
            surface
        });
        *out.borrow_mut() = Some(surface.clone());
        let overlay = crate::connection_dialog::overlay::OverlayHost::install(window, cx);
        let host = cx.new(|_| WithDialogs { surface, overlay });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let surface = slot.borrow_mut().take().expect("query surface");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(1400.), gpui_kit::px(800.)));
    cx.run_until_parked();
    Rig { surface, cx, exec, clock, _dir: dir }
}

impl Rig {
    /// Starts a run and returns the flag that turns true once it is applied or refused.
    pub(super) fn start(&mut self, sql: &str, options: RunOptions) -> Rc<Cell<bool>> {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let (surface, sql) = (self.surface.clone(), sql.to_string());
        self.cx.update(|_, cx| {
            let task = surface.update(cx, |surface, cx| surface.run_sql(sql, options, cx));
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        self.cx.run_until_parked();
        done
    }

    pub(super) fn wait(&mut self, done: &Rc<Cell<bool>>) {
        super::tests::wait_until(&mut self.cx, |_| done.get());
    }

    pub(super) fn run(&mut self, sql: &str) {
        let done = self.start(sql, RunOptions::default());
        self.wait(&done);
    }

    pub(super) fn sets(&mut self) -> Vec<(bool, Vec<String>, String)> {
        self.cx.update(|_, cx| {
            let results = self.surface.read(cx).results(cx);
            let Some(displayed) = results.displayed() else { return Vec::new() };
            displayed
                .sets
                .iter()
                .map(|set| {
                    let columns = set.result.columns.to_vec();
                    (set.is_error, columns, set.error_text())
                })
                .collect()
        })
    }

    pub(super) fn active(&mut self) -> Option<usize> {
        self.cx.update(|_, cx| self.surface.read(cx).results(cx).displayed().and_then(|d| d.active_result_index()))
    }

    pub(super) fn database(&mut self) -> String {
        self.cx.update(|_, cx| self.surface.read(cx).target().database.clone())
    }

    pub(super) fn dialog_title(&mut self) -> String {
        let dialog = self.cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx)).expect("a dialog is open");
        self.cx.update(|_, cx| dialog.read(cx).title_text(cx).to_string())
    }

    pub(super) fn dialog_open(&mut self) -> bool {
        self.cx.update(|_, cx| has_active(cx))
    }

    pub(super) fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
        self.cx.run_until_parked();
    }

    pub(super) fn history(&mut self) -> Vec<dbx_core::history::HistoryEntry> {
        let storage = self.cx.update(|_, cx| self.surface.read(cx).executor().state().storage.clone());
        crate::services::runtime()
            .expect("runtime")
            .block_on(async move { storage.load_history_entries(100, 0, None).await.unwrap_or_default() })
    }
}

#[test]
fn run_family_maps_sql_redis_other_and_no_connection() {
    let config = |db_type: &str| test_config(db_type, false, false);
    assert_eq!(rules::run_family(None), RunFamily::Sql);
    for sql in ["sqlite", "postgres", "mysql", "sqlserver", "clickhouse"] {
        assert_eq!(rules::run_family(Some(&config(sql))), RunFamily::Sql, "{sql}");
    }
    assert_eq!(rules::run_family(Some(&config("redis"))), RunFamily::Redis);
    for other in ["mongodb", "elasticsearch", "dynamodb", "cassandra"] {
        assert_eq!(rules::run_family(Some(&config(other))), RunFamily::Other, "{other}");
    }
}

#[gpui_kit::test]
fn run_enabled_for_redis_not_for_mongo(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    assert!(r.cx.update(|_, cx| r.surface.read(cx).run_enabled()));
    let mongo = test_config("mongodb", false, false);
    r.cx.update(|_, cx| r.surface.update(cx, |surface, cx| surface.set_connection(Some(mongo), cx)));
    assert!(!r.cx.update(|_, cx| r.surface.read(cx).run_enabled()));
    // Run is refused: nothing reaches the backend.
    let done = r.start("GET a", RunOptions::default());
    assert!(done.get());
    assert!(r.exec.commands().is_empty());
}

#[gpui_kit::test]
fn batch_publishes_multi_results_and_the_first_non_error_is_active(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    // SELECT and unknown commands are blocked while the shield is on; this test is about the run path.
    r.cx.update(|_, cx| set_shield(false, cx));
    r.exec.reply("BAD", Err("ERR unknown command".into()));
    r.exec.reply("GET a", Ok(json!("1")));
    r.exec.reply("GET b", Ok(json!(["x", "y"])));
    r.run("BAD\nGET a\nGET b");
    let sets = r.sets();
    assert_eq!(sets.len(), 3);
    assert!(sets[0].0 && sets[0].1 == ["Error"] && sets[0].2 == "ERR unknown command");
    assert_eq!(sets[1].1, ["result"]);
    assert_eq!(sets[2].1, ["(index)", "value"]);
    assert_eq!(r.active(), Some(1), "the first result that is not an error");
    // One command: one result, no active index.
    r.run("GET a");
    assert_eq!(r.sets().len(), 1);
    assert_eq!(r.active(), None);
}

#[gpui_kit::test]
fn select_changes_the_tab_database(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    // SELECT and unknown commands are blocked while the shield is on; this test is about the run path.
    r.cx.update(|_, cx| set_shield(false, cx));
    r.run("GET a\nSELECT 2\nGET b");
    assert_eq!(r.exec.dbs(), [0, 0, 2]);
    assert_eq!(r.database(), "2");
    assert_eq!(r.sets().len(), 3, "the shown result stays after the tab moved");
    // The next run starts on the tab's new database.
    r.run("GET c");
    assert_eq!(r.exec.dbs().last(), Some(&2));
}

#[gpui_kit::test]
fn final_database_moves_the_target_only_when_it_differs(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    // SELECT and unknown commands are blocked while the shield is on; this test is about the run path.
    r.cx.update(|_, cx| set_shield(false, cx));
    r.run("GET a");
    assert_eq!(r.database(), "0");
    r.run("SELECT 0");
    assert_eq!(r.database(), "0");
    r.run("SELECT 3");
    assert_eq!(r.database(), "3");
    r.run("SELECT 3");
    assert_eq!(r.database(), "3");
    // A failed SELECT keeps the database.
    r.exec.reply("SELECT 99", Err("ERR DB index is out of range".into()));
    r.run("SELECT 99");
    assert_eq!(r.database(), "3");
}

#[gpui_kit::test]
fn redis_text_never_opens_the_parameter_dialog(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    let source = RunSource::Text("SET a :id\nGET {{name}}".to_string());
    let done = Rc::new(Cell::new(false));
    let flag = done.clone();
    r.cx.update(|_, cx| {
        let task = r.surface.update(cx, |surface, cx| surface.run_source(source, false, cx));
        cx.spawn(async move |_| {
            task.await;
            flag.set(true);
        })
        .detach();
    });
    r.wait(&done);
    assert!(!r.dialog_open());
    assert_eq!(r.exec.commands(), ["SET a :id", "GET {{name}}"]);
}

#[gpui_kit::test]
fn mutating_run_refreshes_counts_and_invalidates_the_cache(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    let counts_calls = Rc::new(Cell::new(0usize));
    let calls = counts_calls.clone();
    let events: Rc<RefCell<Vec<RedisBusEvent>>> = Rc::default();
    let sink = events.clone();
    r.cx.update(|_, cx| {
        cx.set_global(CountsSource(Rc::new(move |_, _| {
            calls.set(calls.get() + 1);
            Some(Box::pin(async { vec![(0u32, 5u64), (2, 7)] }) as BoxFuture<'static, Vec<(u32, u64)>>)
        })));
        let cache = completion_cache(cx);
        cache.borrow_mut().put_keys(CONNECTION, "0", vec!["k1".into()]);
        cache.borrow_mut().put_keys(CONNECTION, "1", vec!["other".into()]);
        let bus = redis_bus(cx);
        cx.subscribe(&bus, move |_, event: &RedisBusEvent, _| sink.borrow_mut().push(event.clone())).detach();
    });
    // A read-only batch touches neither.
    r.run("GET a");
    assert_eq!(counts_calls.get(), 0);
    assert!(r.cx.update(|_, cx| completion_cache(cx).borrow().keys(CONNECTION, "0")).is_some());
    // A write drops the cached keys of its database only and refreshes the counts.
    r.run("SET a 1");
    super::tests::wait_until(&mut r.cx, |_| counts_calls.get() == 1);
    assert!(r.cx.update(|_, cx| completion_cache(cx).borrow().keys(CONNECTION, "0")).is_none());
    assert!(r.cx.update(|_, cx| completion_cache(cx).borrow().keys(CONNECTION, "1")).is_some());
    super::tests::wait_until(&mut r.cx, |_| events.borrow().len() == 2);
    let events = events.borrow();
    assert!(matches!(&events[0], RedisBusEvent::KeyStats { db: 0, stats, .. } if stats.total == Some(5)));
    assert!(matches!(&events[1], RedisBusEvent::KeyStats { db: 2, stats, .. } if stats.total == Some(7)));
}

#[gpui_kit::test]
fn shield_button_is_enabled_toggles_and_draws_on_off(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    // A new window starts with the shield on; the value lives in memory only.
    assert!(r.cx.update(|_, cx| shield_on(cx)));
    assert_eq!(Control::RedisShield.phase(), None);
    let bounds = r.cx.debug_bounds("toolbar-redis-shield").expect("the shield button is drawn for a Redis tab");
    assert!(f32::from(bounds.size.width) > 0. && f32::from(bounds.size.height) > 0., "{bounds:?}");
    assert!(control_enabled(Control::RedisShield, &ToolbarState::default()));
    r.click("toolbar-redis-shield");
    assert!(!r.cx.update(|_, cx| shield_on(cx)));
    r.click("toolbar-redis-shield");
    assert!(r.cx.update(|_, cx| shield_on(cx)));
    // The look: orange when on, muted when off.
    let theme = r.cx.update(|_, cx| DbxTheme::get(cx));
    let flags = |redis_block| LookFlags {
        run: RunLook::Idle,
        autotrace_on: false,
        explaining: false,
        keyword_lower: false,
        diagnostics_on: false,
        hints_on: false,
        redis_block,
        manual: false,
    };
    let on = control_look(Control::RedisShield, &theme, &flags(true));
    let off = control_look(Control::RedisShield, &theme, &flags(false));
    assert!(on.bg.is_some() && off.bg.is_none());
    assert_ne!(on.fg, off.fg);
}

#[gpui_kit::test]
fn console_and_query_tab_share_the_shield(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    // The shield on: the guard stops a blocked batch and a run sends `skip_safety_check = false`.
    r.run("GET a");
    assert_eq!(r.exec.calls.lock().unwrap().last().map(|call| call.2), Some(false));
    // Turn it off the way the console does, through the one window-wide value.
    r.cx.update(|_, cx| set_shield(false, cx));
    r.run("FLUSHALL");
    assert!(!r.dialog_open());
    assert_eq!(
        r.exec.calls.lock().unwrap().last().map(|call| (call.1.clone(), call.2)),
        Some(("FLUSHALL".to_string(), true))
    );
    // Back on through the toolbar: blocked again, nothing is sent.
    r.click("toolbar-redis-shield");
    let sent = r.exec.commands().len();
    let done = r.start("FLUSHALL", RunOptions::default());
    assert!(
        done.get() || {
            r.wait(&done);
            true
        }
    );
    assert_eq!(r.exec.commands().len(), sent);
}

#[gpui_kit::test]
fn history_row_uses_the_generic_path(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    r.run("SET a 1");
    super::tests::wait_until(&mut r.cx, |_| true);
    let mut rows = Vec::new();
    for _ in 0..200 {
        rows = r.history();
        if !rows.is_empty() {
            break;
        }
        r.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sql, "SET a 1");
    assert!(rows[0].success);
    assert_ne!(rows[0].activity_kind, "redis_command", "R7: the console writes redis_command rows, the tab does not");
}

#[gpui_kit::test]
fn read_only_connection_asks_to_unlock_before_the_redis_dialog(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(true, false));
    let done = r.start("DEL a", RunOptions::default());
    assert_eq!(r.dialog_title(), "Unlock writes");
    r.click("danger-confirm-confirm");
    assert_eq!(r.dialog_title(), "Dangerous Operation");
    assert!(r.cx.debug_bounds("danger-suppress-row").is_none());
    assert!(r.exec.commands().is_empty(), "nothing runs before both answers");
    r.click("danger-confirm-confirm");
    r.wait(&done);
    assert_eq!(r.exec.commands(), ["DEL a"]);
}

#[gpui_kit::test]
fn backend_read_only_rejection_after_unlock_expiry_becomes_an_error_result(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(true, false));
    // Unlocked when the guard looks, rejected by the backend's own gate a moment later.
    r.cx.update(|_, cx| cx.update_global::<ReadOnlyUnlocks, _>(|unlocks, _| unlocks.remember(CONNECTION, 30_000)));
    r.exec.reply("SET a 1", Err("Connection \"Prod DB\" is read-only".into()));
    r.run("SET a 1");
    let sets = r.sets();
    assert_eq!(sets.len(), 1);
    assert!(sets[0].0, "an error result");
    assert!(sets[0].2.contains("read-only"), "{}", sets[0].2);
    r.clock.advance(1);
}

#[gpui_kit::test]
fn executor_runs_off_the_foreground(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    r.run("GET a");
    let ran_on = r.exec.thread.lock().unwrap().expect("the backend ran");
    assert_ne!(ran_on, std::thread::current().id(), "the batch runs on the dbx-core runtime");
}

#[gpui_kit::test]
fn stop_is_accepted_and_the_batch_completes(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    let counts_calls = Rc::new(Cell::new(0usize));
    let calls = counts_calls.clone();
    r.cx.update(|_, cx| {
        cx.set_global(CountsSource(Rc::new(move |_, _| {
            calls.set(calls.get() + 1);
            Some(Box::pin(async { vec![(0u32, 1u64)] }) as BoxFuture<'static, Vec<(u32, u64)>>)
        })));
        let cache = completion_cache(cx);
        cache.borrow_mut().put_keys(CONNECTION, "0", vec!["k1".into()]);
    });
    let gate = Arc::new(tokio::sync::Notify::new());
    *r.exec.gate.lock().unwrap() = Some(gate.clone());
    let done = r.start("SET a 1\nGET b\nGET c", RunOptions::default());
    super::tests::wait_until(&mut r.cx, |_| r.exec.started.load(Ordering::SeqCst) >= 1);
    assert!(r.cx.update(|_, cx| r.surface.read(cx).is_executing(cx)));
    // Stop is accepted, but there is no execution id to interrupt: the batch is not aborted (R9). The answer
    // is `false` (declined), so the tab leaves the executing state before the batch ends.
    r.cx.update(|_, cx| r.surface.update(cx, |surface, cx| surface.cancel(cx)));
    super::tests::wait_until(&mut r.cx, |cx| !cx.update(|_, cx| r.surface.read(cx).is_executing(cx)));
    assert!(r.exec.started.load(Ordering::SeqCst) < 3, "Stop ended the execution while the batch was still held");
    gate.notify_one();
    super::tests::wait_until(&mut r.cx, |_| r.exec.started.load(Ordering::SeqCst) == 3);
    assert_eq!(r.exec.commands(), ["SET a 1", "GET b", "GET c"]);
    r.wait(&done);
    super::tests::wait_until(&mut r.cx, |_| counts_calls.get() == 1);
    // The late answer is dropped: nothing is shown and the tab did not move; the writes still happened, so the
    // cached keys went and the counts were refreshed (`QS:5879-5881`, `:5927-5929`).
    assert!(r.sets().is_empty(), "the stale answer shows nothing");
    assert_eq!(r.database(), "0");
    assert!(r.cx.update(|_, cx| completion_cache(cx).borrow().keys(CONNECTION, "0")).is_none());
    assert_eq!(counts_calls.get(), 1);
    assert!(!r.cx.update(|_, cx| r.surface.read(cx).is_executing(cx)));
}

#[gpui_kit::test]
fn confirm_keeps_the_new_result_tab_intent(cx: &mut TestAppContext) {
    // `useSqlExecution.spec:1470-1496`: the dialog does not forget that the run was asked for a new result tab.
    let mut r = rig(cx, redis(false, false));
    r.run("GET a");
    assert_eq!(r.cx.update(|_, cx| r.surface.read(cx).results(cx).runs().len()), 0);
    let done = r.start("DEL a", RunOptions { open_in_new_result: true, ..RunOptions::default() });
    assert_eq!(r.dialog_title(), "Dangerous Operation");
    r.click("danger-confirm-confirm");
    r.wait(&done);
    assert_eq!(r.exec.commands(), ["GET a", "DEL a"]);
    assert_eq!(r.cx.update(|_, cx| r.surface.read(cx).results(cx).runs().len()), 2, "the first result became a run");
}

impl Rig {
    /// Runs a surface call that returns a task (Refresh, Clear Sort) to its end.
    fn drive(&mut self, call: impl FnOnce(&mut QuerySurface, &mut Context<QuerySurface>) -> Task<()>) {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        let surface = self.surface.clone();
        self.cx.update(|_, cx| {
            let task = surface.update(cx, call);
            cx.spawn(async move |_| {
                task.await;
                flag.set(true);
            })
            .detach();
        });
        self.cx.run_until_parked();
        self.wait(&done);
    }

    fn skips(&self) -> Vec<(String, bool)> {
        self.exec.calls.lock().unwrap().iter().map(|call| (call.1.clone(), call.2)).collect()
    }

    pub(super) fn history_rows(&mut self) -> Vec<dbx_core::history::HistoryEntry> {
        for _ in 0..200 {
            let rows = self.history();
            if !rows.is_empty() {
                return rows;
            }
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        Vec::new()
    }
}

#[gpui_kit::test]
fn refresh_of_a_redis_result_never_skips_the_backend_check(cx: &mut TestAppContext) {
    // Vue sets `skipRedisSafetyCheck` only in `doExecute` (`useSqlExecution.ts:407`); the grid's Refresh and
    // Sort call `executeTabSql` without it (`useDataGridActions.ts:303-363`), so the backend still classifies.
    let mut r = rig(cx, redis(false, false));
    r.cx.update(|_, cx| set_shield(false, cx));
    r.run("FLUSHALL");
    assert_eq!(r.skips(), [("FLUSHALL".to_string(), true)], "the user's own run skips with the shield off");
    r.drive(|surface, cx| surface.reload(cx));
    assert_eq!(r.skips().last(), Some(&("FLUSHALL".to_string(), false)), "Refresh keeps the backend check");
    r.drive(|surface, cx| surface.sort_database(String::new(), 0, None, cx));
    assert_eq!(r.skips().last(), Some(&("FLUSHALL".to_string(), false)), "Clear Sort keeps the backend check");
    assert_eq!(r.skips().len(), 3);
    // A new Run is the user's again.
    r.run("FLUSHALL");
    assert_eq!(r.skips().last(), Some(&("FLUSHALL".to_string(), true)));
}

#[gpui_kit::test]
fn refresh_keeps_the_active_redis_result(cx: &mut TestAppContext) {
    // `preservedResultIndex(.., preserveActiveResultIndex) ?? firstNonError` (`QS:5893-5895`, `:312-315`).
    let mut r = rig(cx, redis(false, false));
    r.run("GET a\nGET b\nGET c");
    assert_eq!(r.active(), Some(0));
    r.cx.update(|_, cx| {
        r.surface.update(cx, |surface, cx| {
            surface.model.update(cx, |model, cx| model.update_results(cx, |results| results.select_result(2)))
        })
    });
    assert_eq!(r.active(), Some(2));
    r.drive(|surface, cx| surface.reload(cx));
    assert_eq!(r.sets().len(), 3);
    assert_eq!(r.active(), Some(2), "Refresh keeps the result the user was on");
}

#[gpui_kit::test]
fn history_row_uses_the_database_the_batch_ended_on(cx: &mut TestAppContext) {
    let mut r = rig(cx, redis(false, false));
    r.cx.update(|_, cx| set_shield(false, cx));
    r.run("SELECT 2\nGET a");
    assert_eq!(r.database(), "2");
    let rows = r.history_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].database, "2", "`database: tab.database` is read after the run (`useSqlExecution.ts:435`)");
}

#[gpui_kit::test]
fn a_tab_database_that_is_not_a_number_becomes_zero_after_a_run(cx: &mut TestAppContext) {
    // `current.database !== String(currentDb)` writes "0" for a tab database that is no number (`QS:5920-5922`).
    // (An empty one is refused earlier by `requiresDatabaseSelection`.)
    let mut r = rig(cx, redis(false, false));
    r.cx.update(|_, cx| {
        r.surface.update(cx, |surface, cx| {
            let mut target = surface.target.clone();
            target.database = "main".into();
            surface.move_to(target, false, cx);
        })
    });
    assert_eq!(r.database(), "main");
    r.run("GET a");
    assert_eq!(r.exec.dbs(), [0]);
    assert_eq!(r.database(), "0");
}

#[gpui_kit::test]
fn a_failed_command_shows_the_translated_backend_error(cx: &mut TestAppContext) {
    // `toErrorResult` runs `translateBackendError` (`QS:4625-4637`).
    let mut r = rig(cx, redis(false, false));
    r.exec.reply("GET a", Err("SOCKS proxy connect rejected (code 5)".into()));
    r.exec.reply("GET b", Err("ERR plain driver text".into()));
    r.run("GET a\nGET b");
    let sets = r.sets();
    assert_eq!(sets[0].2, "SOCKS proxy connect rejected (code 5)", "the en text of the key is the same sentence");
    assert_eq!(sets[1].2, "ERR plain driver text", "an unknown message is shown as it is");
    // In another locale the known message is localized.
    r.cx.update(|_, cx| cx.set_global(I18n::new(Locale::ZhCn)));
    r.run("GET a");
    let sets = r.sets();
    assert!(sets[0].0 && sets[0].2 != "SOCKS proxy connect rejected (code 5)", "{}", sets[0].2);
    assert!(sets[0].2.contains('5'));
}

#[gpui_kit::test]
fn a_batch_without_a_command_shows_nothing(cx: &mut TestAppContext) {
    // Rust's `trim` keeps U+FEFF, JS's drops it: Vue's `return false` (`QS:5825`) runs nothing and shows nothing.
    let mut r = rig(cx, redis(false, false));
    let done = r.start("\u{feff}", RunOptions::default());
    assert!(done.get(), "refused at once");
    assert!(r.exec.commands().is_empty());
    assert!(r.sets().is_empty(), "no error result");
    assert!(!r.cx.update(|_, cx| r.surface.read(cx).is_executing(cx)));
}
