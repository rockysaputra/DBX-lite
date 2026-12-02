//! `dbx_app::redis_monitor` over fake streams (`lib/__tests__/redis/redisMonitor.spec.ts:20-105`): the cap,
//! the truncation, the throttled flush, stop and drop, and the memory bounds under a flood.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use dbx_app::redis_monitor::{
    start_with, truncate_row, MonitorConfig, MonitorHandle, MonitorRows, MonitorUpdate, MAX_ROWS, MAX_ROW_UNITS,
};
use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use futures::channel::oneshot;
use futures::stream::{self, Stream};

#[derive(Clone, Default)]
struct DropFlag(Arc<AtomicBool>);

impl DropFlag {
    fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    async fn wait_set(&self) -> bool {
        for _ in 0..200 {
            if self.is_set() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }
}

struct Guard(DropFlag);

impl Drop for Guard {
    fn drop(&mut self) {
        (self.0).0.store(true, Ordering::SeqCst);
    }
}

/// A channel-backed stream whose drop sets the flag (the "socket" closing).
struct Fake {
    rx: UnboundedReceiver<String>,
    _guard: Guard,
}

impl Stream for Fake {
    type Item = String;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<String>> {
        Pin::new(&mut self.rx).poll_next(cx)
    }
}

fn fake() -> (UnboundedSender<String>, Fake, DropFlag) {
    let (tx, rx) = unbounded();
    let flag = DropFlag::default();
    (tx, Fake { rx, _guard: Guard(flag.clone()) }, flag)
}

fn config() -> MonitorConfig {
    MonitorConfig {
        flush_every: Duration::from_millis(20),
        setup_timeout: Duration::from_secs(5),
        ..MonitorConfig::default()
    }
}

fn start(stream: Fake, config: MonitorConfig) -> MonitorHandle {
    start_with(async move { Ok::<_, String>(stream) }, config, &tokio::runtime::Handle::current())
}

async fn next(handle: &mut MonitorHandle) -> Option<MonitorUpdate> {
    tokio::time::timeout(Duration::from_secs(10), handle.next()).await.expect("an update within 10 s")
}

/// The first `Rows` snapshot that satisfies `pred`; `Ready` is skipped.
async fn rows_where(handle: &mut MonitorHandle, pred: impl Fn(&MonitorRows) -> bool) -> Arc<MonitorRows> {
    loop {
        match next(handle).await {
            Some(MonitorUpdate::Rows(rows)) if pred(&rows) => return rows,
            Some(MonitorUpdate::Rows(_) | MonitorUpdate::Ready) => {}
            other => panic!("expected rows, got {other:?}"),
        }
    }
}

async fn no_update_within(handle: &mut MonitorHandle, wait: Duration) -> bool {
    tokio::time::timeout(wait, handle.next()).await.is_err()
}

#[tokio::test(flavor = "multi_thread")]
async fn rows_are_capped_at_1000_keeping_the_latest() {
    let (tx, stream, _flag) = fake();
    let mut handle = start(stream, config());
    for i in 0..1010 {
        tx.unbounded_send(i.to_string()).unwrap();
    }
    let rows = rows_where(&mut handle, |rows| rows.total_seen == 1010).await;
    assert_eq!(rows.rows.len(), MAX_ROWS);
    assert_eq!(&*rows.rows[0], "10");
    assert_eq!(&*rows.rows[999], "1009");
}

#[tokio::test(flavor = "multi_thread")]
async fn row_is_truncated_to_16384_units() {
    let (tx, stream, _flag) = fake();
    let mut handle = start(stream, config());
    tx.unbounded_send("a".repeat(MAX_ROW_UNITS + 1)).unwrap();
    tx.unbounded_send("b".repeat(MAX_ROW_UNITS)).unwrap();
    tx.unbounded_send("c".repeat(20_000)).unwrap();
    let rows = rows_where(&mut handle, |rows| rows.total_seen == 3).await;
    assert!(rows.rows.iter().all(|row| row.encode_utf16().count() == MAX_ROW_UNITS));
}

#[test]
fn truncation_never_splits_a_char() {
    assert_eq!(&*truncate_row("abc", 10), "abc");
    assert_eq!(&*truncate_row("abcdef", 3), "abc");
    // 2-unit pair at the limit: kept whole when it fits, dropped whole when only half would.
    let fits = format!("{}\u{1F600}", "a".repeat(MAX_ROW_UNITS - 2));
    assert_eq!(truncate_row(&fits, MAX_ROW_UNITS).encode_utf16().count(), MAX_ROW_UNITS);
    let straddles = format!("{}\u{1F600}", "a".repeat(MAX_ROW_UNITS - 1));
    let cut = truncate_row(&straddles, MAX_ROW_UNITS);
    assert_eq!(cut.len(), MAX_ROW_UNITS - 1);
    assert!(!cut.contains('\u{1F600}'));
    // Multi-byte BMP characters count one unit each and are never cut in the middle.
    assert_eq!(&*truncate_row("\u{e9}\u{e9}\u{e9}", 2), "\u{e9}\u{e9}");
    assert_eq!(&*truncate_row("", 5), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn flush_is_throttled_to_the_interval() {
    let (tx, stream, _flag) = fake();
    let config = MonitorConfig { flush_every: Duration::from_millis(100), ..config() };
    let mut handle = start(stream, config);
    for i in 0..2000 {
        tx.unbounded_send(i.to_string()).unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(350);
    let mut snapshots = 0;
    while let Ok(Some(update)) = tokio::time::timeout_at(deadline, handle.next()).await {
        if matches!(update, MonitorUpdate::Rows(_)) {
            snapshots += 1;
        }
    }
    assert!((1..=4).contains(&snapshots), "{snapshots} snapshots in 350 ms at a 100 ms interval");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_update_when_nothing_changed() {
    let (tx, stream, _flag) = fake();
    let mut handle = start(stream, config());
    tx.unbounded_send("one".into()).unwrap();
    rows_where(&mut handle, |rows| rows.total_seen == 1).await;
    assert!(no_update_within(&mut handle, Duration::from_millis(200)).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn ready_is_sent_first_with_no_rows() {
    let (_tx, stream, _flag) = fake();
    let mut handle = start(stream, config());
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ready)));
    assert!(no_update_within(&mut handle, Duration::from_millis(150)).await, "an idle stream sends no rows");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_flushes_pending_rows_then_ends_ok() {
    let (tx, stream, _flag) = fake();
    // The tick never fires: only the stop flush can deliver the rows.
    let config = MonitorConfig { flush_every: Duration::from_secs(3600), ..config() };
    let mut handle = start(stream, config);
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ready)));
    for row in ["a", "b", "c"] {
        tx.unbounded_send(row.into()).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    handle.stop();
    match next(&mut handle).await {
        Some(MonitorUpdate::Rows(rows)) => {
            assert_eq!(rows.rows.iter().map(|row| &**row).collect::<Vec<_>>(), ["a", "b", "c"]);
        }
        other => panic!("expected the flush, got {other:?}"),
    }
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ended(Ok(())))));
    assert!(handle.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_closes_the_source() {
    let (_tx, stream, flag) = fake();
    let mut handle = start(stream, config());
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ready)));
    assert!(!flag.is_set());
    handle.stop();
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ended(Ok(())))));
    assert!(flag.wait_set().await, "the stream is dropped when the stream ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn monitor_arriving_after_stop_is_dropped() {
    let (open_tx, open_rx) = oneshot::channel::<Fake>();
    let open = async move { open_rx.await.map_err(|_| "dropped".to_string()) };
    let mut handle = start_with(open, config(), &tokio::runtime::Handle::current());
    handle.stop();
    // No `Ready`: the stream ends without a connection.
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ended(Ok(())))));
    let (_tx, late, flag) = fake();
    assert!(open_tx.send(late).is_err(), "nobody is waiting for the connection any more");
    assert!(flag.is_set(), "the late stream was dropped");
}

#[tokio::test(flavor = "multi_thread")]
async fn open_error_ends_with_the_server_text() {
    let open = async { Err::<Fake, String>("NOPERM this user has no permissions to run the 'monitor' command".into()) };
    let mut handle = start_with(open, config(), &tokio::runtime::Handle::current());
    match next(&mut handle).await {
        Some(MonitorUpdate::Ended(Err(text))) => assert!(text.starts_with("NOPERM"), "{text}"),
        other => panic!("expected the server error, got {other:?}"),
    }
    assert!(handle.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn unexpected_close_ends_with_connection_closed_and_late_messages_are_ignored() {
    let (tx, stream, flag) = fake();
    let mut handle = start(stream, config());
    tx.unbounded_send("x".into()).unwrap();
    tx.unbounded_send("y".into()).unwrap();
    drop(tx.clone());
    tokio::time::sleep(Duration::from_millis(100)).await;
    tx.close_channel();
    let rows = rows_where(&mut handle, |rows| rows.total_seen == 2).await;
    assert_eq!(rows.rows.len(), 2);
    match next(&mut handle).await {
        Some(MonitorUpdate::Ended(Err(text))) => assert_eq!(text, "Redis MONITOR connection closed"),
        other => panic!("expected the closed error, got {other:?}"),
    }
    assert!(tx.unbounded_send("late".into()).is_err());
    assert!(handle.next().await.is_none());
    assert!(flag.is_set());
}

#[tokio::test(flavor = "multi_thread")]
async fn setup_times_out_but_an_idle_ready_stream_does_not() {
    let timeout = MonitorConfig { setup_timeout: Duration::from_millis(50), ..config() };
    let never = std::future::pending::<Result<Fake, String>>();
    let mut handle = start_with(never, timeout.clone(), &tokio::runtime::Handle::current());
    match next(&mut handle).await {
        Some(MonitorUpdate::Ended(Err(text))) => assert_eq!(text, "Redis MONITOR connection timed out"),
        other => panic!("expected the timeout, got {other:?}"),
    }
    // Ready, then idle for four times the setup timeout: still open.
    let (_tx, stream, _flag) = fake();
    let mut handle = start(stream, timeout);
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ready)));
    assert!(no_update_within(&mut handle, Duration::from_millis(200)).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn reader_does_not_block_on_a_full_channel() {
    let flag = DropFlag::default();
    let guard = Guard(flag.clone());
    let consumed = Arc::new(AtomicUsize::new(0));
    let counter = consumed.clone();
    let messages = stream::iter((0..100_000).map(move |i| {
        counter.fetch_add(1, Ordering::SeqCst);
        i.to_string()
    }));
    let source = Guarded { inner: messages, _guard: guard };
    // The consumer never polls: the producer must still drain everything.
    let handle = start_with(async move { Ok::<_, String>(source) }, config(), &tokio::runtime::Handle::current());
    assert!(flag.wait_set().await, "the reader finished the stream with nobody listening");
    assert_eq!(consumed.load(Ordering::SeqCst), 100_000);
    drop(handle);
}

struct Guarded<S> {
    inner: S,
    _guard: Guard,
}

impl<S: Stream + Unpin> Stream for Guarded<S> {
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_is_bounded_under_a_flood() {
    const TOTAL: usize = 200_000;
    let messages = stream::iter((0..TOTAL).map(|i| {
        let mut text = format!("{i} ");
        text.push_str(&"x".repeat(16 * 1024));
        text
    }));
    let mut handle = start_with(async move { Ok::<_, String>(messages) }, config(), &tokio::runtime::Handle::current());
    let mut weak_first: Option<Weak<str>> = None;
    let mut largest = 0usize;
    let mut last: Option<Arc<MonitorRows>> = None;
    loop {
        match next(&mut handle).await {
            Some(MonitorUpdate::Rows(rows)) => {
                largest = largest.max(rows.rows.len());
                if weak_first.is_none() {
                    weak_first = rows.rows.first().map(Arc::downgrade);
                }
                last = Some(rows);
            }
            Some(MonitorUpdate::Ready) => {}
            Some(MonitorUpdate::Ended(_)) => break,
            None => panic!("ended without Ended"),
        }
    }
    let last = last.expect("at least one snapshot");
    assert_eq!(last.total_seen, TOTAL as u64);
    assert!(largest <= MAX_ROWS);
    assert_eq!(last.rows.len(), MAX_ROWS);
    assert!(last.rows.iter().all(|row| row.encode_utf16().count() <= MAX_ROW_UNITS));
    drop(last);
    let weak_first = weak_first.expect("a first snapshot");
    assert_eq!(weak_first.strong_count(), 0, "a dropped row is freed once no snapshot holds it");
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_consumer_gets_the_newest_snapshot() {
    let (tx, stream, _flag) = fake();
    let mut handle = start(stream, config());
    // The consumer idles while the channel fills and stays full.
    for i in 0..5000 {
        tx.unbounded_send(i.to_string()).unwrap();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    tx.unbounded_send("newest".into()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let rows = rows_where(&mut handle, |rows| rows.rows.last().is_some_and(|row| &**row == "newest")).await;
    assert_eq!(rows.total_seen, 5001);
}

#[tokio::test(flavor = "multi_thread")]
async fn drop_handle_aborts_the_task_and_closes_the_source() {
    let (_tx, stream, flag) = fake();
    let mut handle = start(stream, config());
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ready)));
    assert!(!flag.is_set());
    drop(handle);
    assert!(flag.wait_set().await, "dropping the handle closes the source");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_is_idempotent() {
    let (_tx, stream, _flag) = fake();
    let mut handle = start(stream, config());
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ready)));
    handle.stop();
    handle.stop();
    handle.stop();
    assert!(matches!(next(&mut handle).await, Some(MonitorUpdate::Ended(Ok(())))));
    handle.stop();
    assert!(handle.next().await.is_none());
}

#[test]
fn monitor_rows_debug_is_redacted() {
    let rows = MonitorRows {
        rows: vec![Arc::from("\"AUTH\" \"hunter2-secret\""), Arc::from("\"SET\" \"user:1\" \"value\"")],
        total_seen: 7,
    };
    let shared = Arc::new(rows);
    let text = format!("{shared:?} {:?}", MonitorUpdate::Rows(shared.clone()));
    assert!(!text.contains("hunter2") && !text.contains("user:1") && !text.contains("AUTH"));
    assert!(text.contains("rows: 2") && text.contains("total_seen: 7"));
    let ended = format!(
        "{:?} {:?} {:?}",
        MonitorUpdate::Ended(Err("NOPERM secret".into())),
        MonitorUpdate::Ended(Ok(())),
        MonitorUpdate::Ready
    );
    assert!(!ended.contains("secret") && !ended.contains("NOPERM"), "{ended}");
    assert!(ended.contains("13 chars"), "{ended}");
}
