//! P5.4 Task 5: the query tab's MONITOR run over a fake stream (`dbx_app::redis_monitor::start_with` on the
//! dbx-core runtime, no network): the routing, the banner, Stop, the replaced rows, the end of the run and the
//! close. Lives next to the surface for the same reason as `redis_tests` (the tab's private seams).

use std::cell::{Cell, RefCell};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use dbx_app::redis_monitor::{start_with, MonitorConfig, MonitorHandle};
use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use futures::future::BoxFuture;
use futures::stream::Stream;
use gpui_kit::TestAppContext;

use super::redis_tests::{redis, rig, Rig};
use super::*;
use crate::grid::CellRef;
use crate::redis::monitor::session::{monitor_query_result, SnapshotBuilder};
use crate::redis::monitor::source::MonitorSource;
use crate::redis::shield::set_shield;

#[derive(Clone, Default)]
struct DropFlag(Arc<AtomicBool>);

impl DropFlag {
    fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

struct Guard(DropFlag);

impl Drop for Guard {
    fn drop(&mut self) {
        (self.0).0.store(true, Ordering::SeqCst);
    }
}

struct Fake {
    rx: UnboundedReceiver<String>,
    _guard: Guard,
}

impl Stream for Fake {
    type Item = String;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<String>> {
        Pin::new(&mut self.rx).poll_next(cx)
    }
}

type Open = BoxFuture<'static, Result<Fake, String>>;

/// Hands out the one prepared connection to the first `start`.
struct FakeSource {
    open: RefCell<Option<Open>>,
    starts: Cell<usize>,
}

impl MonitorSource for FakeSource {
    fn start(&self, _: &str, _: MonitorConfig) -> Result<MonitorHandle, String> {
        self.starts.set(self.starts.get() + 1);
        let open = self.open.borrow_mut().take().ok_or("the fake source starts once")?;
        let config = MonitorConfig { flush_every: Duration::from_millis(20), ..MonitorConfig::default() };
        Ok(start_with(open, config, crate::services::runtime()?.handle()))
    }
}

struct Monitor {
    rig: Rig,
    messages: UnboundedSender<String>,
    dropped: DropFlag,
    source: Rc<FakeSource>,
}

fn monitor_rig(cx: &mut TestAppContext, open: Option<Open>) -> Monitor {
    let mut rig = rig(cx, redis(false, false));
    let (messages, rx) = unbounded();
    let dropped = DropFlag::default();
    let stream = Fake { rx, _guard: Guard(dropped.clone()) };
    let open = open.unwrap_or_else(|| Box::pin(async move { Ok(stream) }));
    let source = Rc::new(FakeSource { open: RefCell::new(Some(open)), starts: Cell::new(0) });
    let shared = source.clone();
    rig.cx.update(|_, cx| rig.surface.update(cx, |surface, _| surface.set_monitor_source(shared)));
    Monitor { rig, messages, dropped, source }
}

impl Monitor {
    fn start(&mut self, sql: &str) -> Rc<Cell<bool>> {
        self.rig.start(sql, RunOptions::default())
    }

    fn until(&mut self, mut done: impl FnMut(&mut Rig) -> bool) {
        let rig = &mut self.rig;
        for _ in 0..2_000 {
            rig.cx.run_until_parked();
            if done(rig) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out");
    }

    fn banner(&mut self) -> bool {
        self.rig.cx.debug_bounds("redis-monitor-banner").is_some()
    }

    fn send(&self, rows: impl IntoIterator<Item = &'static str>) {
        for row in rows {
            self.messages.unbounded_send(row.to_string()).unwrap();
        }
    }
}

fn is_executing(rig: &mut Rig) -> bool {
    rig.cx.update(|_, cx| rig.surface.read(cx).is_executing(cx))
}

fn is_active(rig: &mut Rig) -> bool {
    rig.cx.update(|_, cx| rig.surface.read(cx).monitor_active())
}

fn column_and_rows(rig: &mut Rig) -> Option<(Vec<String>, Vec<String>)> {
    rig.cx.update(|_, cx| {
        let results = rig.surface.read(cx).results(cx);
        let set = results.displayed()?.active_set()?;
        let rows = (0..set.result.rows.len())
            .map(|row| match set.result.rows.cell(row, 0) {
                Some(CellRef::Str(text)) => text.to_string(),
                other => format!("{other:?}"),
            })
            .collect();
        Some((set.result.columns.to_vec(), rows))
    })
}

fn rows(rig: &mut Rig) -> Vec<String> {
    column_and_rows(rig).map(|(_, rows)| rows).unwrap_or_default()
}

fn source_of_displayed(rig: &mut Rig) -> Option<String> {
    rig.cx.update(|_, cx| rig.surface.read(cx).results(cx).displayed()?.active_set()?.source_statement.clone())
}

#[gpui_kit::test]
fn monitor_command_alone_starts_the_stream(cx: &mut TestAppContext) {
    for sql in ["MONITOR", "monitor;", " MONITOR "] {
        let mut m = monitor_rig(cx, None);
        let done = m.start(sql);
        m.rig.wait(&done);
        assert!(is_active(&mut m.rig), "{sql:?}");
        m.until(|rig| column_and_rows(rig).is_some());
        assert_eq!(m.source.starts.get(), 1, "{sql:?}");
        assert!(m.rig.exec.commands().is_empty(), "the executor never sees MONITOR");
    }
}

#[gpui_kit::test]
fn other_commands_and_batches_do_not(cx: &mut TestAppContext) {
    for sql in ["MONITOR extra", "MONITOR\nGET a"] {
        let mut m = monitor_rig(cx, None);
        m.rig.cx.update(|_, cx| set_shield(false, cx));
        m.rig.run(sql);
        assert_eq!(m.source.starts.get(), 0, "{sql:?}");
        assert!(!m.rig.exec.commands().is_empty(), "{sql:?} goes through the executor");
    }
}

#[gpui_kit::test]
fn monitor_extra_is_blocked_by_the_shield(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR extra");
    m.rig.wait(&done);
    assert_eq!(m.source.starts.get(), 0);
    assert!(m.rig.exec.commands().is_empty(), "the guard refuses it before anything runs");
    assert!(!is_active(&mut m.rig));
}

#[gpui_kit::test]
fn shield_off_still_runs_monitor(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    m.rig.cx.update(|_, cx| set_shield(false, cx));
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    assert_eq!(m.source.starts.get(), 1);
}

#[gpui_kit::test]
fn banner_shows_while_active_with_stop(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    assert!(!m.banner());
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| rig.cx.debug_bounds("redis-monitor-banner").is_some());
    let banner = m.rig.cx.debug_bounds("redis-monitor-banner").unwrap();
    let stop = m.rig.cx.debug_bounds("redis-monitor-stop").expect("the Stop button");
    assert!(banner.size.height > gpui_kit::px(0.), "the banner has a definite height");
    assert!(stop.size.height > gpui_kit::px(0.) && stop.size.width > gpui_kit::px(0.));
    // The result grid below keeps the rest of the pane: a definite, non-zero height.
    m.send(["a", "b"]);
    m.until(|rig| rows(rig).len() == 2);
    let grid = m.rig.cx.debug_bounds("result-grid").expect("the grid is drawn below the banner");
    assert!(grid.size.height > gpui_kit::px(0.), "the result grid has a definite height");
    assert!(grid.origin.y >= banner.origin.y + banner.size.height, "the banner sits above the body");
    let text = m.rig.cx.update(|_, cx| crate::i18n::t(cx, "redis.monitorStop").to_string());
    assert!(!text.is_empty());
}

#[gpui_kit::test]
fn stop_button_disabled_while_cancelling(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| rig.cx.debug_bounds("redis-monitor-stop").is_some());
    // The run is marked cancelling at once (the banner button follows the flag), before the stream's end arrives.
    m.rig.cx.update(|_, cx| m.rig.surface.update(cx, |surface, cx| surface.cancel(cx)));
    assert!(m.rig.cx.update(|_, cx| m.rig.surface.read(cx).results(cx).is_cancelling()));
    assert!(m.rig.cx.update(|_, cx| m.rig.surface.read(cx).model.read(cx).monitoring()));
    // A second Stop while cancelling is harmless.
    m.rig.cx.update(|_, cx| m.rig.surface.update(cx, |surface, cx| surface.cancel(cx)));
    m.until(|rig| !is_executing(rig));
    assert!(m.dropped.is_set());
}

#[gpui_kit::test]
fn stop_routes_to_the_monitor_before_the_executor_cancel(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    m.send(["one", "two"]);
    m.until(|rig| rows(rig).len() == 2);
    m.rig.cx.update(|_, cx| m.rig.surface.update(cx, |surface, cx| surface.cancel(cx)));
    m.until(|rig| !is_executing(rig));
    assert!(!is_active(&mut m.rig));
    assert!(m.dropped.is_set(), "the stream was closed");
    assert_eq!(rows(&mut m.rig), ["one", "two"], "the pending rows were flushed before the end");
    assert!(!m.banner(), "the banner leaves with the stream");
}

#[gpui_kit::test]
fn result_column_is_monitor_and_rows_replace_each_update(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    m.send(["a", "b"]);
    m.until(|rig| rows(rig) == ["a", "b"]);
    let (columns, _) = column_and_rows(&mut m.rig).unwrap();
    assert_eq!(columns, ["MONITOR"]);
    assert_eq!(source_of_displayed(&mut m.rig).as_deref(), Some("MONITOR"));
    m.send(["c"]);
    m.until(|rig| rows(rig) == ["a", "b", "c"]);
    assert!(is_executing(&mut m.rig), "the run stays open");
    let runs = m.rig.cx.update(|_, cx| m.rig.surface.read(cx).results(cx).runs().len());
    assert_eq!(runs, 0, "no extra result is added per update");
}

#[gpui_kit::test]
fn loading_indicator_is_suppressed_while_monitoring(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| rig.cx.debug_bounds("redis-monitor-banner").is_some());
    assert!(m.rig.cx.debug_bounds("result-loading").is_none(), "no loading state while monitoring (CA:519)");
    assert!(is_executing(&mut m.rig));
}

#[gpui_kit::test]
fn snapshot_build_runs_on_background_and_latest_wins(cx: &mut TestAppContext) {
    // The builder: one build in flight, a newer snapshot replaces the waiting one.
    let snapshot = |text: &str, total: u64| {
        Arc::new(dbx_app::redis_monitor::MonitorRows { rows: vec![Arc::from(text)], total_seen: total })
    };
    let mut builder = SnapshotBuilder::default();
    assert!(builder.is_idle());
    builder.offer(snapshot("first", 1));
    let running = builder.next_build().expect("the first build starts");
    assert_eq!(&*running.rows[0], "first");
    builder.offer(snapshot("second", 2));
    builder.offer(snapshot("third", 3));
    assert!(builder.next_build().is_none(), "one build at a time");
    builder.finished();
    let next = builder.next_build().expect("the newest waits");
    assert_eq!(&*next.rows[0], "third", "the second snapshot was replaced");
    builder.finished();
    assert!(builder.next_build().is_none() && builder.is_idle());
    // The conversion itself is the monitor column of `QS:5832`.
    let result =
        monitor_query_result(&dbx_app::redis_monitor::MonitorRows { rows: vec![Arc::from("x")], total_seen: 1 }, 5);
    assert_eq!(result.columns, ["MONITOR"]);
    assert_eq!(result.rows.len(), 1);
    // And through the surface: a flood of snapshots lands as the newest one.
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    for i in 0..300 {
        m.messages.unbounded_send(format!("row {i}")).unwrap();
    }
    m.until(|rig| rows(rig).len() == 300);
    assert_eq!(rows(&mut m.rig).last().map(String::as_str), Some("row 299"));
}

#[gpui_kit::test]
fn ready_publishes_an_empty_result(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    let (columns, shown) = column_and_rows(&mut m.rig).unwrap();
    assert_eq!(columns, ["MONITOR"]);
    assert!(shown.is_empty());
    assert!(is_executing(&mut m.rig));
}

#[gpui_kit::test]
fn close_tab_stops_the_stream(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    assert!(!m.dropped.is_set());
    let task = m.rig.cx.update(|_, cx| m.rig.surface.update(cx, |surface, cx| surface.close_session(cx)));
    let dropped = m.dropped.clone();
    m.until(move |_| dropped.is_set());
    assert!(!m.rig.cx.update(|_, cx| m.rig.surface.read(cx).monitor_active()));
    drop(task);
}

#[gpui_kit::test]
fn open_error_becomes_a_failed_run_with_that_message(cx: &mut TestAppContext) {
    let open: Open = Box::pin(async { Err("NOPERM this user has no permissions to run the 'monitor' command".into()) });
    let mut m = monitor_rig(cx, Some(open));
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| !is_executing(rig) && !is_active(rig));
    let sets = m.rig.sets();
    assert_eq!(sets.len(), 1);
    assert!(sets[0].0, "an error result");
    assert!(sets[0].2.contains("NOPERM"), "{}", sets[0].2);
}

#[gpui_kit::test]
fn unexpected_end_becomes_a_failed_run(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    m.messages.close_channel();
    m.until(|rig| !is_executing(rig));
    let sets = m.rig.sets();
    assert!(sets[0].0);
    assert!(sets[0].2.contains("Redis MONITOR connection closed"), "{}", sets[0].2);
}

#[gpui_kit::test]
fn second_run_is_refused_while_monitoring(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    m.rig.cx.update(|_, cx| set_shield(false, cx));
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    let again = m.rig.start("GET a", RunOptions::default());
    assert!(again.get(), "refused at once");
    assert!(m.rig.exec.commands().is_empty());
    assert!(is_active(&mut m.rig));
}

#[gpui_kit::test]
fn history_row_is_written_when_the_run_ends(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    assert!(m.rig.history().is_empty(), "nothing is written while the stream runs");
    m.rig.cx.update(|_, cx| m.rig.surface.update(cx, |surface, cx| surface.cancel(cx)));
    m.until(|rig| !is_executing(rig));
    let mut history = Vec::new();
    for _ in 0..200 {
        history = m.rig.history();
        if !history.is_empty() {
            break;
        }
        m.rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].sql, "MONITOR");
    assert!(history[0].success);
}

#[gpui_kit::test]
fn banner_stop_button_click_stops_the_stream_and_a_second_click_is_inert(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| rig.cx.debug_bounds("redis-monitor-stop").is_some());
    m.send(["a"]);
    m.until(|rig| rows(rig) == ["a"]);
    assert!(!m.dropped.is_set());
    // The click goes banner -> `ResultPane::cancel` -> `can_cancel()` -> `ResultPaneEvent::Cancel` -> Stop.
    let cancelling = Rc::new(Cell::new(false));
    let seen = cancelling.clone();
    m.rig.cx.update(|_, cx| {
        cx.subscribe(&m.rig.surface, move |surface, event: &QuerySurfaceEvent, cx| {
            if *event == QuerySurfaceEvent::ExecutionStateChanged && surface.read(cx).run_state().cancelling {
                seen.set(true);
            }
        })
        .detach();
    });
    m.rig.click("redis-monitor-stop");
    assert!(cancelling.get(), "the click marked the run cancelling");
    // The button is disabled while cancelling: a second click reaches nothing.
    if m.rig.cx.debug_bounds("redis-monitor-stop").is_some() {
        m.rig.click("redis-monitor-stop");
    }
    m.until(|rig| !is_executing(rig));
    assert!(m.dropped.is_set(), "the stream was closed by the click");
    assert_eq!(rows(&mut m.rig), ["a"]);
    assert_eq!(m.rig.history_rows().len(), 1, "one run, one history row");
}

#[gpui_kit::test]
fn the_mounted_grid_follows_each_snapshot(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    let mounted_rows = |m: &mut Monitor| {
        m.rig.cx.run_until_parked();
        m.rig.cx.update(|_, cx| {
            let pane = m.rig.surface.read(cx).pane.clone();
            let grid = pane.read(cx).active_grid_entity(cx);
            grid.map(|grid| grid.read(cx).result().rows.len())
        })
    };
    m.send(["a", "b"]);
    m.until(|rig| rows(rig).len() == 2);
    assert_eq!(mounted_rows(&mut m), Some(2));
    m.send(["c"]);
    m.until(|rig| rows(rig).len() == 3);
    assert_eq!(mounted_rows(&mut m), Some(3), "the grid on screen holds the second snapshot's rows");
}

#[gpui_kit::test]
fn snapshot_build_does_not_run_inside_the_foreground_update(cx: &mut TestAppContext) {
    let mut m = monitor_rig(cx, None);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    m.send(["a"]);
    m.until(|rig| rows(rig) == ["a"]);
    let tab = m.rig.cx.update(|_, cx| m.rig.surface.read(cx).tab_id.clone());
    let thread = super::redis_monitor::build_threads().lock().unwrap().get(&tab).copied();
    assert!(thread.is_some(), "the build closure ran as a background task");
}

#[gpui_kit::test]
fn monitor_with_keep_results_persists_once_per_run(cx: &mut TestAppContext) {
    // Vue persists a stream when the first rows arrive and once more when the run ends (`QS:5845-5848`, `:6894`),
    // never on every flush.
    let mut m = monitor_rig(cx, None);
    m.rig.cx.update(|_, cx| {
        let storage = m.rig.surface.read(cx).executor().state().storage.clone();
        let pane = m.rig.surface.read(cx).pane.clone();
        pane.update(cx, |pane, cx| pane.toggle_auto_keep(cx));
        m.rig.surface.update(cx, |surface, _| {
            surface.cache.test_service = Some(crate::tabs::result_cache_service::ResultCacheService::new(storage));
        });
    });
    let writes = |m: &mut Monitor| m.rig.cx.update(|_, cx| m.rig.surface.read(cx).cache.run_writes);
    let done = m.start("MONITOR");
    m.rig.wait(&done);
    m.until(|rig| column_and_rows(rig).is_some());
    assert_eq!(writes(&mut m), 1, "the first publish writes");
    for (index, row) in ["a", "b", "c", "d", "e"].into_iter().enumerate() {
        m.send([row]);
        m.until(|rig| rows(rig).len() == index + 1);
    }
    assert_eq!(writes(&mut m), 1, "five more snapshots wrote nothing");
    let runs = m.rig.cx.update(|_, cx| m.rig.surface.read(cx).results(cx).runs().len());
    assert_eq!(runs, 1, "one run for the whole stream");
    m.rig.cx.update(|_, cx| m.rig.surface.update(cx, |surface, cx| surface.cancel(cx)));
    m.until(|rig| !is_executing(rig));
    assert_eq!(writes(&mut m), 2, "the end of the run writes once more");
}
