//! Progress events reported by `dbx-app` functions.
//!
//! The Tauri app forwards each event as `emit(event.name(), event.payload_json())`,
//! which keeps the frontend wire format. The GPUI app drains a
//! [`ChannelEventSink`]; tests use [`RecordingEventSink`].

use std::sync::Mutex;

use dbx_core::backend_error::BackendError;
use futures::channel::mpsc::UnboundedSender;

pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, event: AppEvent);
}

#[derive(Clone, Debug, PartialEq)]
pub enum AppEvent {
    QueryBatchProgress(QueryBatchProgress),
}

impl AppEvent {
    /// The Tauri event name.
    pub fn name(&self) -> &'static str {
        match self {
            AppEvent::QueryBatchProgress(_) => "query-batch-progress",
        }
    }

    /// The Tauri event payload.
    pub fn payload_json(&self) -> serde_json::Value {
        let payload = match self {
            AppEvent::QueryBatchProgress(progress) => serde_json::to_value(progress),
        };
        payload.unwrap_or_else(|error| {
            log::error!("[events] failed to serialize {} payload: {error}", self.name());
            serde_json::Value::Null
        })
    }
}

/// Payload of `query-batch-progress`, moved from the Tauri
/// `ExecuteMultiProgress` (`src-tauri/src/commands/query.rs`).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryBatchProgress {
    pub execution_id: String,
    pub statement_index: usize,
    pub completed: usize,
    pub total: usize,
    pub success: bool,
    pub execution_time_ms: u128,
    pub affected_rows: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<BackendError>,
}

/// Drops every event.
pub struct NoopEventSink;

impl EventSink for NoopEventSink {
    fn emit(&self, _event: AppEvent) {}
}

/// Keeps every event in emit order.
#[derive(Default)]
pub struct RecordingEventSink {
    pub events: Mutex<Vec<AppEvent>>,
}

impl EventSink for RecordingEventSink {
    fn emit(&self, event: AppEvent) {
        self.events.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(event);
    }
}

/// Sends every event to an unbounded channel. A closed receiver drops the event.
pub struct ChannelEventSink(pub UnboundedSender<AppEvent>);

impl EventSink for ChannelEventSink {
    fn emit(&self, event: AppEvent) {
        let _ = self.0.unbounded_send(event);
    }
}
