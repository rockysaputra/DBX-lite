//! The query tab's Redis MONITOR run (`executeTabSql`, `QS:5826-5862`; Stop `QS:7299-7305`).
//!
//! A Redis run whose only command is MONITOR does not go through the executor: [`QuerySurface::run_monitor`]
//! starts the dbx-app reader task (`dbx_app::redis_monitor`), and one foreground task awaits its bounded channel.
//! Each snapshot becomes a one-column `MONITOR` result on the background executor (one build at a time, a newer
//! snapshot replaces the waiting one) and is published into the running execution, which stays open until the
//! stream ends. The end finishes the run through `finish_run` like any other answer, so history, views and the
//! toolbar follow the SQL path. Dropping the surface drops the reading task and with it the handle, which closes
//! the server-side client.

use dbx_app::redis_monitor::{MonitorConfig, MonitorRows, MonitorStopper, MonitorUpdate};

use super::*;
use crate::query::executor::{BackendErrorOrString, ExecutedResult, SourceAnnotation, SourceAnnotations};
use crate::redis::monitor::session::{monitor_query_result, SnapshotBuilder};
use crate::redis::monitor::source::{CoreMonitorSource, MonitorSource};
use crate::redis::query_run::split_commands;
use crate::redis::safety::is_monitor_command;
use crate::services::Services;

/// The run in progress. `Debug` is not derived: the results hold commands and values.
pub(super) struct MonitorState {
    ticket: ExecutionTicket,
    request: ExecuteRequest,
    context: Option<RunContext>,
    started: Instant,
    stopper: Option<MonitorStopper>,
    /// Stop was pressed before the connection was up: the stream stops as soon as it exists.
    stop_requested: bool,
    builder: SnapshotBuilder,
    /// The newest result shown (the answer of a stream that ends normally).
    last: Option<Arc<CompactResult>>,
    ended: Option<Result<(), String>>,
}

/// `commands.length === 1 && isRedisMonitorCommand(commands[0])` (`QS:5826`).
pub(super) fn is_monitor_run(sql: &str) -> bool {
    let commands = split_commands(sql);
    commands.len() == 1 && is_monitor_command(&commands[0])
}

/// Test seam: the thread each tab's snapshot build ran on.
#[cfg(test)]
pub(super) fn build_threads() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::thread::ThreadId>> {
    static THREADS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::thread::ThreadId>>> =
        std::sync::OnceLock::new();
    THREADS.get_or_init(Default::default)
}

fn empty_monitor_result() -> Arc<CompactResult> {
    Arc::new(CompactResult::from(monitor_query_result(&MonitorRows { rows: Vec::new(), total_seen: 0 }, 0)))
}

impl QuerySurface {
    /// A MONITOR stream is running (connecting, listening or draining after Stop).
    pub fn monitor_active(&self) -> bool {
        self.monitor.is_some()
    }

    /// Replaces the stream source (tests inject a fake over `start_with`).
    pub fn set_monitor_source(&mut self, source: Rc<dyn MonitorSource>) {
        self.monitor_source = Some(source);
    }

    fn monitor_source(&self, cx: &App) -> Result<Rc<dyn MonitorSource>, String> {
        if let Some(source) = &self.monitor_source {
            return Ok(source.clone());
        }
        let services = cx.try_global::<Services>().cloned().ok_or("Redis MONITOR needs the app services")?;
        Ok(Rc::new(CoreMonitorSource::new(services)))
    }

    /// Starts the stream for the run `begin_run` just opened. Returns at once; the stream lives in the
    /// surface's monitor task.
    pub(super) fn run_monitor(&mut self, context: RunContext, request: ExecuteRequest, cx: &mut Context<Self>) {
        let ticket = context.ticket.clone();
        let connection_id = context.target.connection_id.clone();
        let executor = self.executor.clone();
        let source = self.monitor_source(cx);
        self.monitor = Some(MonitorState {
            ticket: ticket.clone(),
            request,
            started: context.started,
            context: Some(context),
            stopper: None,
            stop_requested: false,
            builder: SnapshotBuilder::default(),
            last: None,
            ended: None,
        });
        self._monitor_task = cx.spawn(async move |this, cx| {
            // `connStore.ensureConnected` (`QS:5819`), then the dedicated connection.
            let started = match executor.ensure_connected(&connection_id).await {
                Ok(()) => source.and_then(|source| source.start(&connection_id, MonitorConfig::default())),
                Err(message) => Err(message),
            };
            let mut handle = match started {
                Ok(handle) => handle,
                Err(message) => {
                    let message = executor.scrub_error(&connection_id, message).await;
                    let _ = this
                        .update(cx, |this, cx| this.monitor_update(&ticket, MonitorUpdate::Ended(Err(message)), cx));
                    return;
                }
            };
            // A stale or closed surface drops the handle here, which closes the connection.
            if !matches!(this.update(cx, |this, _| this.monitor_attach(&ticket, handle.stopper())), Ok(true)) {
                return;
            }
            while let Some(update) = handle.next().await {
                let ended = matches!(update, MonitorUpdate::Ended(_));
                let update = match update {
                    MonitorUpdate::Ended(Err(message)) => {
                        MonitorUpdate::Ended(Err(executor.scrub_error(&connection_id, message).await))
                    }
                    other => other,
                };
                if this.update(cx, |this, cx| this.monitor_update(&ticket, update, cx)).is_err() || ended {
                    return;
                }
            }
            // The reader task died without an end: the connection is gone.
            let closed = MonitorUpdate::Ended(Err("Redis MONITOR connection closed".to_string()));
            let _ = this.update(cx, |this, cx| this.monitor_update(&ticket, closed, cx));
        });
    }

    fn monitor_state(&mut self, ticket: &ExecutionTicket) -> Option<&mut MonitorState> {
        self.monitor.as_mut().filter(|state| &state.ticket == ticket)
    }

    fn monitor_attach(&mut self, ticket: &ExecutionTicket, stopper: MonitorStopper) -> bool {
        let Some(state) = self.monitor_state(ticket) else { return false };
        if state.stop_requested {
            stopper.stop();
        }
        state.stopper = Some(stopper);
        true
    }

    fn monitor_update(&mut self, ticket: &ExecutionTicket, update: MonitorUpdate, cx: &mut Context<Self>) {
        if self.monitor_state(ticket).is_none() {
            return;
        }
        match update {
            // `RMO:55-57`: the UI shows an empty result; the banner (`redisMonitorActive`) comes with it.
            MonitorUpdate::Ready => {
                self.model.update(cx, |model, cx| model.set_monitoring(true, cx));
                self.publish_monitor(ticket, empty_monitor_result(), cx);
            }
            MonitorUpdate::Rows(rows) => {
                if let Some(state) = self.monitor_state(ticket) {
                    state.builder.offer(rows);
                }
                self.pump_monitor(cx);
            }
            MonitorUpdate::Ended(outcome) => {
                if let Some(state) = self.monitor_state(ticket) {
                    state.ended = Some(outcome);
                }
                self.try_finish_monitor(cx);
            }
        }
    }

    /// Starts the next snapshot build when none runs (binding rule 5: one build in flight, the newest waits).
    fn pump_monitor(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.monitor.as_mut() else { return };
        let Some(rows) = state.builder.next_build() else { return };
        let ticket = state.ticket.clone();
        let elapsed = state.started.elapsed().as_millis();
        #[cfg(test)]
        let tab_id = self.tab_id.clone();
        let build = cx.background_spawn(async move {
            #[cfg(test)]
            build_threads().lock().unwrap().insert(tab_id, std::thread::current().id());
            Arc::new(CompactResult::from(monitor_query_result(&rows, elapsed)))
        });
        cx.spawn(async move |this, cx| {
            let result = build.await;
            let _ = this.update(cx, |this, cx| this.monitor_built(&ticket, result, cx));
        })
        .detach();
    }

    fn monitor_built(&mut self, ticket: &ExecutionTicket, result: Arc<CompactResult>, cx: &mut Context<Self>) {
        let Some(state) = self.monitor_state(ticket) else { return };
        state.builder.finished();
        self.publish_monitor(ticket, result, cx);
        self.pump_monitor(cx);
        self.try_finish_monitor(cx);
    }

    fn publish_monitor(&mut self, ticket: &ExecutionTicket, result: Arc<CompactResult>, cx: &mut Context<Self>) {
        let published = {
            let shown = result.clone();
            self.model.update(cx, |model, cx| model.update_results(cx, |results| results.publish_stream(ticket, shown)))
        };
        if let Some(state) = self.monitor_state(ticket).filter(|_| published) {
            state.last = Some(result);
        }
    }

    /// The stream ended and every snapshot is on screen: the run finishes.
    fn try_finish_monitor(&mut self, cx: &mut Context<Self>) {
        let ready = self.monitor.as_ref().is_some_and(|state| state.ended.is_some() && state.builder.is_idle());
        if !ready {
            return;
        }
        let Some(mut state) = self.monitor.take() else { return };
        let (Some(outcome), Some(context)) = (state.ended.take(), state.context.take()) else { return };
        self.model.update(cx, |model, cx| model.set_monitoring(false, cx));
        let mut response = ExecuteResponse::new(&state.request);
        response.dispatched = true;
        response.elapsed_ms = state.started.elapsed().as_millis();
        match outcome {
            Ok(()) => {
                let result = state.last.take().unwrap_or_else(empty_monitor_result);
                response.outcome = Ok(vec![ExecutedResult {
                    result,
                    execution_error: false,
                    statement_index: None,
                    error: None,
                    server_message: false,
                }]);
                response.sources = SourceAnnotations {
                    items: vec![Some(SourceAnnotation {
                        source_statement: "MONITOR".to_string(),
                        source_label: None,
                        source_from: None,
                        source_to: None,
                    })],
                    sql_server_use_database: None,
                };
            }
            Err(message) => response.outcome = Err(BackendErrorOrString::Plain(message)),
        }
        self.finish_run(context, response, cx);
    }

    /// Stop while a stream runs (`QS:7299-7305`): the monitor first, the executor never. Returns whether a
    /// monitor took it. The run is marked cancelling (the banner's button is disabled) and ends when the
    /// stream's flush and end arrive.
    pub(super) fn stop_monitor(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.monitor.as_mut() else { return false };
        state.stop_requested = true;
        if let Some(stopper) = &state.stopper {
            stopper.stop();
        }
        let id = state.ticket.execution_id.clone();
        self.model.update(cx, |model, cx| {
            model.update_results(cx, |results| {
                results.cancel_requested(&id);
            })
        });
        true
    }

    /// The tab closes: the reading task goes, and its handle closes the connection on the server.
    pub(super) fn drop_monitor(&mut self, cx: &mut Context<Self>) {
        if self.monitor.take().is_some() {
            self._monitor_task = Task::ready(());
            self.model.update(cx, |model, cx| model.set_monitoring(false, cx));
        }
    }
}
