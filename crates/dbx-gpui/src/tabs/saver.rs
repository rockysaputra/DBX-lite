//! The open-tabs saver (P2.7 Task 6): a 300 ms debounce in front of a serialised write queue.
//!
//! Mirrors `queryStore.ts`: the `watch(..., { flush: "post", deep: true })` that restarts a 300 ms timer
//! on every change (`QS:2352-2368`), `saveTabsQueue` (`:710`, `:726-728`: every write waits for the one
//! before it) and `flushPendingPersist` (`:2385-2393`: cancel the timer and write now, handing back the
//! promise).
//!
//! The payload is built when the timer fires, not when it is armed (Vue reads `tabs.value` at the
//! timeout), so a change that lands during the delay is not lost. Writes run on `services::runtime()`
//! (never the foreground thread): one writer task takes jobs from a channel in order. A write whose
//! payload whose fingerprint equals the last one that succeeded is skipped, so a notification that changed nothing never
//! reaches the disk. A failed write is reported to the caller of [`OpenTabsSaver::flush`] (the quit
//! path cancels on it, `finishAppCloseWithRequiredPersist`) and only logged for a debounced one, as
//! Vue's `.catch(() => {})`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_core::storage::Storage;
use futures::future::BoxFuture;
use gpui_kit::{App, Task};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::services;

/// `setTimeout(.., 300)` of the persist watcher.
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(300);

/// Where a payload goes: `Storage::save_open_tabs_state` in the app, a recorder in tests.
pub trait OpenTabsSink: Send + Sync + 'static {
    fn write(&self, payload: Value) -> BoxFuture<'static, Result<(), String>>;
}

/// `api.saveOpenTabsState`: the `app_state.open_tabs` row.
pub struct StorageSink(pub Storage);

impl OpenTabsSink for StorageSink {
    fn write(&self, payload: Value) -> BoxFuture<'static, Result<(), String>> {
        let storage = self.0.clone();
        Box::pin(async move { storage.save_open_tabs_state(&payload).await })
    }
}

/// One entry of the write queue. No payload is a barrier: it only waits for the entries before it.
struct Job {
    payload: Option<Value>,
    reply: Option<oneshot::Sender<Result<(), String>>>,
}

pub struct OpenTabsSaver {
    queue: Option<mpsc::UnboundedSender<Job>>,
    /// The fingerprint of the last payload that reached the sink (set by the writer task).
    written: Arc<Mutex<Option<u64>>>,
    debounce: Duration,
    /// The armed timer; replacing or clearing it cancels it.
    timer: Option<Task<()>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A 64-bit hash of the serialised payload: the saver keeps this, not a second copy of every tab's SQL.
/// It is computed on the writer task, so a large script costs the foreground thread nothing.
fn fingerprint(payload: &Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_vec(payload).unwrap_or_default().hash(&mut hasher);
    hasher.finish()
}

impl OpenTabsSaver {
    pub fn new(sink: Arc<dyn OpenTabsSink>) -> Self {
        Self::with_debounce(sink, SAVE_DEBOUNCE)
    }

    pub fn with_debounce(sink: Arc<dyn OpenTabsSink>, debounce: Duration) -> Self {
        let written = Arc::new(Mutex::new(None));
        let queue = match services::runtime() {
            Ok(runtime) => {
                let (queue, mut jobs) = mpsc::unbounded_channel::<Job>();
                let record = written.clone();
                runtime.spawn(async move {
                    while let Some(job) = jobs.recv().await {
                        let result = match job.payload {
                            Some(payload) => {
                                let print = fingerprint(&payload);
                                if *lock(&record) == Some(print) {
                                    // Equal to the last write that succeeded: nothing reaches the disk.
                                    if let Some(reply) = job.reply {
                                        let _ = reply.send(Ok(()));
                                    }
                                    continue;
                                }
                                let outcome = sink.write(payload).await;
                                if outcome.is_ok() {
                                    *lock(&record) = Some(print);
                                }
                                outcome
                            }
                            None => Ok(()),
                        };
                        match job.reply {
                            Some(reply) => {
                                let _ = reply.send(result);
                            }
                            None => {
                                if let Err(error) = result {
                                    eprintln!("DBX_GPUI open-tabs-save-error {error}");
                                }
                            }
                        }
                    }
                });
                Some(queue)
            }
            Err(error) => {
                eprintln!("DBX_GPUI open-tabs-saver-unavailable {error}");
                None
            }
        };
        OpenTabsSaver { queue, written, debounce, timer: None }
    }

    /// Restarts the timer. When it fires, `collect` builds the payload from the live state (`None`: not
    /// ready, nothing to write) and it is queued; the writer skips it when it equals the last one written.
    pub fn schedule(&mut self, collect: impl Fn(&mut App) -> Option<Value> + 'static, cx: &mut App) {
        let (queue, debounce) = (self.queue.clone(), self.debounce);
        self.timer = Some(cx.spawn(async move |cx| {
            cx.background_executor().timer(debounce).await;
            cx.update(|cx| {
                let Some(payload) = collect(cx) else { return };
                if let Some(queue) = &queue {
                    let _ = queue.send(Job { payload: Some(payload), reply: None });
                }
            });
        }));
    }

    /// `flushPendingPersist`: cancels the timer, queues `payload` (the writer skips it when it equals the last one
    /// written) and resolves once every write queued so far has finished. `Err` is the failed write,
    /// which cancels a quit.
    pub fn flush(&mut self, payload: Option<Value>, cx: &mut App) -> Task<Result<(), String>> {
        self.timer = None;
        let Some(queue) = self.queue.clone() else {
            return Task::ready(Err("the storage runtime is not available".to_string()));
        };
        let (reply, answer) = oneshot::channel();
        if queue.send(Job { payload, reply: Some(reply) }).is_err() {
            return Task::ready(Err("the open-tabs writer stopped".to_string()));
        }
        cx.spawn(async move |_| answer.await.unwrap_or_else(|_| Err("the open-tabs writer stopped".to_string())))
    }

    /// A debounced write is armed and has not fired yet.
    pub fn is_pending(&self) -> bool {
        self.timer.is_some()
    }

    /// The fingerprint of the last payload that reached the sink.
    pub fn last_written(&self) -> Option<u64> {
        *lock(&self.written)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use gpui_kit::TestAppContext;
    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct Recorder {
        writes: AtomicUsize,
        fail: AtomicBool,
        last: Mutex<Option<Value>>,
    }

    impl OpenTabsSink for Arc<Recorder> {
        fn write(&self, payload: Value) -> BoxFuture<'static, Result<(), String>> {
            let recorder = self.clone();
            Box::pin(async move {
                if recorder.fail.load(Ordering::SeqCst) {
                    return Err("disk full".to_string());
                }
                recorder.writes.fetch_add(1, Ordering::SeqCst);
                *lock(&recorder.last) = Some(payload);
                Ok(())
            })
        }
    }

    /// The writer runs on the dbx-core runtime, outside the test scheduler: wait for it.
    fn wait_for(mut done: impl FnMut() -> bool) {
        for _ in 0..400 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the writer did not finish in time");
    }

    fn saver(recorder: &Arc<Recorder>) -> OpenTabsSaver {
        OpenTabsSaver::new(Arc::new(recorder.clone()))
    }

    #[gpui_kit::test]
    fn debounce_writes_once_after_burst(cx: &mut TestAppContext) {
        let recorder = Arc::new(Recorder::default());
        let mut saver = saver(&recorder);
        let latest = std::rc::Rc::new(std::cell::Cell::new(0));
        for step in 1..=3 {
            latest.set(step);
            let seen = latest.clone();
            cx.update(|cx| saver.schedule(move |_| Some(json!({ "n": seen.get() })), cx));
            cx.executor().advance_clock(Duration::from_millis(100));
        }
        assert_eq!(recorder.writes.load(Ordering::SeqCst), 0, "nothing is written inside the 300 ms window");
        cx.executor().advance_clock(Duration::from_millis(250));
        cx.run_until_parked();
        wait_for(|| recorder.writes.load(Ordering::SeqCst) == 1);
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(recorder.writes.load(Ordering::SeqCst), 1, "the burst is one write");
        assert_eq!(*lock(&recorder.last), Some(json!({ "n": 3 })), "the payload is built when the timer fires");
    }

    #[gpui_kit::test]
    fn flush_writes_the_pending_state_now(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let recorder = Arc::new(Recorder::default());
        let mut saver = saver(&recorder);
        cx.update(|cx| saver.schedule(|_| Some(json!({ "n": 1 })), cx));
        let flushed = cx.update(|cx| saver.flush(Some(json!({ "n": 2 })), cx));
        let result = cx.foreground_executor().block_test(flushed);
        assert_eq!(result, Ok(()));
        assert_eq!(*lock(&recorder.last), Some(json!({ "n": 2 })));
        // The cancelled timer never fires.
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(recorder.writes.load(Ordering::SeqCst), 1);
    }

    #[gpui_kit::test]
    fn an_unchanged_payload_is_not_written_again(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let recorder = Arc::new(Recorder::default());
        let mut saver = saver(&recorder);
        for _ in 0..2 {
            let flushed = cx.update(|cx| saver.flush(Some(json!({ "same": true })), cx));
            assert_eq!(cx.foreground_executor().block_test(flushed), Ok(()));
        }
        assert_eq!(recorder.writes.load(Ordering::SeqCst), 1);
        assert_eq!(saver.last_written(), Some(fingerprint(&json!({ "same": true }))));
    }

    #[gpui_kit::test]
    fn a_failed_flush_reports_the_error(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let recorder = Arc::new(Recorder::default());
        recorder.fail.store(true, Ordering::SeqCst);
        let mut saver = saver(&recorder);
        let flushed = cx.update(|cx| saver.flush(Some(json!({ "n": 1 })), cx));
        assert_eq!(cx.foreground_executor().block_test(flushed), Err("disk full".to_string()));
        assert_eq!(saver.last_written(), None, "a failed write is not remembered, so the next attempt retries");
        recorder.fail.store(false, Ordering::SeqCst);
        let flushed = cx.update(|cx| saver.flush(Some(json!({ "n": 1 })), cx));
        assert_eq!(cx.foreground_executor().block_test(flushed), Ok(()));
    }

    #[gpui_kit::test]
    fn writes_keep_their_order(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let recorder = Arc::new(Recorder::default());
        let mut saver = saver(&recorder);
        let mut last = None;
        for n in 0..20 {
            last = Some(cx.update(|cx| saver.flush(Some(json!({ "n": n })), cx)));
        }
        let result = cx.foreground_executor().block_test(last.expect("a flush"));
        assert_eq!(result, Ok(()));
        assert_eq!(*lock(&recorder.last), Some(json!({ "n": 19 })), "the last queued write lands last");
    }
}
