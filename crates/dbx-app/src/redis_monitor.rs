//! Redis MONITOR for the query tab (`lib/redis/redisMonitor.ts`, `redis_pubsub_server.rs:107-148`).
//!
//! One task on the dbx-core runtime owns the server connection and drains it, so the server-side output
//! buffer never grows. The task keeps at most [`MAX_ROWS`] rows (each cut to [`MAX_ROW_UNITS`] UTF-16 units)
//! and hands the UI a bounded channel of snapshots: every flush interval it `try_send`s the newest rows when
//! something changed and the channel has room. A slow consumer loses intermediate snapshots, never the newest,
//! and never makes the reader wait.
//!
//! Stop, drop and every error end drop the connection, which closes the socket and ends the MONITOR client
//! on the server. Nothing here names `redis::aio::Monitor` beyond the call that creates the stream.
//! Memory bound: the reader holds one deque (about 16 MiB at 1,000 rows of 16 KiB). `mpsc::channel(1)` queues up
//! to two snapshots (buffer plus the sender's slot), each pinning its own rows, and the UI side adds the waiting
//! snapshot, the build in flight and the displayed result. The worst case is therefore several times 16 MiB
//! (on the order of 100 MiB transient). It is bounded and does not grow with time.
//! `Debug` and logs carry counts only: rows hold commands and values.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::connection::AppState;
use futures::channel::mpsc::{self, Receiver, Sender};
use futures::stream::{Stream, StreamExt};
use futures::SinkExt;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub const MAX_ROWS: usize = 1000;
pub const MAX_ROW_UNITS: usize = 16_384;

/// The reader yields to the runtime after this many consecutive ready messages.
const YIELD_EVERY: u32 = 256;

#[derive(Clone, Debug)]
pub struct MonitorConfig {
    pub max_rows: usize,
    pub max_row_units: usize,
    pub flush_every: Duration,
    pub setup_timeout: Duration,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            max_rows: MAX_ROWS,
            max_row_units: MAX_ROW_UNITS,
            flush_every: Duration::from_millis(100),
            setup_timeout: Duration::from_secs(30),
        }
    }
}

/// The retained rows, oldest first, at most `max_rows`. `total_seen` counts every message received.
pub struct MonitorRows {
    pub rows: Vec<Arc<str>>,
    pub total_seen: u64,
}

impl fmt::Debug for MonitorRows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitorRows").field("rows", &self.rows.len()).field("total_seen", &self.total_seen).finish()
    }
}

pub enum MonitorUpdate {
    Ready,
    Rows(Arc<MonitorRows>),
    Ended(Result<(), String>),
}

/// Counts and kinds only: the error text is the driver's, unscrubbed until the GPUI side scrubs it.
impl fmt::Debug for MonitorUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ready => f.write_str("Ready"),
            Self::Rows(rows) => f.debug_tuple("Rows").field(rows).finish(),
            Self::Ended(Ok(())) => f.write_str("Ended(Ok)"),
            Self::Ended(Err(message)) => write!(f, "Ended(Err(<{} chars>))", message.chars().count()),
        }
    }
}

/// Stops the stream from anywhere (the handle itself is owned by the task that reads it).
#[derive(Clone)]
pub struct MonitorStopper(CancellationToken);

impl MonitorStopper {
    pub fn stop(&self) {
        self.0.cancel();
    }
}

impl fmt::Debug for MonitorStopper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitorStopper").field("stopped", &self.0.is_cancelled()).finish()
    }
}

pub struct MonitorHandle {
    updates: Receiver<MonitorUpdate>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
    finished: bool,
}

impl fmt::Debug for MonitorHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitorHandle").field("finished", &self.finished).finish()
    }
}

impl MonitorHandle {
    /// The next update; `None` after `Ended` was delivered (or when the task died without one).
    pub async fn next(&mut self) -> Option<MonitorUpdate> {
        if self.finished {
            return None;
        }
        let update = self.updates.next().await;
        if matches!(update, None | Some(MonitorUpdate::Ended(_))) {
            self.finished = true;
        }
        update
    }

    /// Ends the stream: pending rows are flushed, then `Ended(Ok)`. Idempotent.
    pub fn stop(&self) {
        self.cancel.cancel();
    }

    pub fn stopper(&self) -> MonitorStopper {
        MonitorStopper(self.cancel.clone())
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
    }
}

/// Cuts at a character boundary at most `max_units` UTF-16 units; a surrogate pair straddling the limit is
/// dropped whole (Vue would keep half a pair: gap row).
pub fn truncate_row(message: &str, max_units: usize) -> Arc<str> {
    let mut units = 0usize;
    for (index, ch) in message.char_indices() {
        units += ch.len_utf16();
        if units > max_units {
            return Arc::from(&message[..index]);
        }
    }
    Arc::from(message)
}

/// The testable core. `open` resolves to the message stream or to the server's error text.
pub fn start_with<S, F>(open: F, config: MonitorConfig, runtime: &tokio::runtime::Handle) -> MonitorHandle
where
    F: Future<Output = Result<S, String>> + Send + 'static,
    S: Stream<Item = String> + Unpin + Send + 'static,
{
    let (tx, updates) = mpsc::channel(1);
    let cancel = CancellationToken::new();
    let task = runtime.spawn(run(open, config, tx, cancel.clone()));
    MonitorHandle { updates, cancel, task, finished: false }
}

/// `redis_create_monitor_core(state, id)` then `.into_on_message::<String>()`, boxed.
pub fn start_monitor(
    state: Arc<AppState>,
    connection_id: String,
    config: MonitorConfig,
    runtime: &tokio::runtime::Handle,
) -> MonitorHandle {
    let open = async move {
        let monitor = dbx_core::redis_ops::redis_create_monitor_core(&state, &connection_id).await?;
        Ok(monitor.into_on_message::<String>().boxed())
    };
    start_with(open, config, runtime)
}

async fn run<S, F>(open: F, config: MonitorConfig, mut tx: Sender<MonitorUpdate>, cancel: CancellationToken)
where
    F: Future<Output = Result<S, String>> + Send + 'static,
    S: Stream<Item = String> + Unpin + Send + 'static,
{
    // A connection that arrives after Stop is dropped at once: cancel is polled first.
    let opened = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = tokio::time::timeout(config.setup_timeout, open) => Some(result),
    };
    let mut stream = match opened {
        None => return end(&mut tx, Ok(())).await,
        Some(Err(_elapsed)) => return end(&mut tx, Err("Redis MONITOR connection timed out".to_string())).await,
        Some(Ok(Err(message))) => return end(&mut tx, Err(message)).await,
        Some(Ok(Ok(stream))) => stream,
    };
    if tx.try_send(MonitorUpdate::Ready).is_err() {
        return;
    }

    let max_rows = config.max_rows.max(1);
    let mut rows: VecDeque<Arc<str>> = VecDeque::new();
    let mut total_seen = 0u64;
    let mut dirty = false;
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + config.flush_every, config.flush_every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut since_yield = 0u32;

    let snapshot = |rows: &VecDeque<Arc<str>>, total_seen: u64| {
        MonitorUpdate::Rows(Arc::new(MonitorRows { rows: rows.iter().cloned().collect(), total_seen }))
    };

    let outcome = loop {
        // The tick is polled before the stream so a flood of ready messages cannot starve the flush.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break Ok(()),
            _ = tick.tick() => {
                if dirty {
                    match tx.try_send(snapshot(&rows, total_seen)) {
                        Ok(()) => dirty = false,
                        Err(error) if error.is_full() => {}
                        Err(_) => return,
                    }
                }
            }
            item = stream.next() => match item {
                Some(message) => {
                    if rows.len() == max_rows {
                        rows.pop_front();
                    }
                    rows.push_back(truncate_row(&message, config.max_row_units));
                    total_seen += 1;
                    dirty = true;
                    since_yield += 1;
                    if since_yield >= YIELD_EVERY {
                        since_yield = 0;
                        tokio::task::yield_now().await;
                    }
                }
                None => break Err("Redis MONITOR connection closed".to_string()),
            },
        }
    };
    // Close the socket first: the server ends the MONITOR client even if the consumer is slow.
    drop(stream);
    if dirty && tx.send(snapshot(&rows, total_seen)).await.is_err() {
        return;
    }
    end(&mut tx, outcome).await;
}

async fn end(tx: &mut Sender<MonitorUpdate>, outcome: Result<(), String>) {
    let _ = tx.send(MonitorUpdate::Ended(outcome)).await;
}
