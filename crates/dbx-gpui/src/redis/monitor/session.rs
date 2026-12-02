//! MONITOR snapshots as results: the `MONITOR` column of `QS:5832`, and the "one build in flight, a newer
//! snapshot replaces the waiting one" rule (binding rule 5) that keeps the UI thread off the row conversion.

use std::sync::Arc;

use dbx_app::redis_monitor::MonitorRows;
use dbx_core::types::QueryResult;
use serde_json::Value;

/// `{ columns: ["MONITOR"], rows: rows.map((message) => [message]), affected_rows: 0, execution_time_ms }`.
pub fn monitor_query_result(rows: &MonitorRows, elapsed_ms: u128) -> QueryResult {
    QueryResult {
        columns: vec!["MONITOR".to_string()],
        column_types: Vec::new(),
        column_sortables: Vec::new(),
        spatial_columns: Vec::new(),
        spatial_values: Vec::new(),
        rows: rows.rows.iter().map(|row| vec![Value::String(row.to_string())]).collect(),
        affected_rows: 0,
        execution_time_ms: elapsed_ms,
        truncated: false,
        session_id: None,
        has_more: false,
        elasticsearch_raw_body: None,
        messages: Vec::new(),
    }
}

/// One build in flight; a snapshot offered meanwhile waits, and a newer one replaces it.
#[derive(Default)]
pub struct SnapshotBuilder {
    in_flight: bool,
    waiting: Option<Arc<MonitorRows>>,
}

impl SnapshotBuilder {
    pub fn offer(&mut self, rows: Arc<MonitorRows>) {
        self.waiting = Some(rows);
    }

    /// The snapshot to build now, if no build is running; marks one as running.
    pub fn next_build(&mut self) -> Option<Arc<MonitorRows>> {
        if self.in_flight {
            return None;
        }
        let rows = self.waiting.take()?;
        self.in_flight = true;
        Some(rows)
    }

    /// The running build was applied (or dropped).
    pub fn finished(&mut self) {
        self.in_flight = false;
    }

    /// Nothing is building and nothing waits.
    pub fn is_idle(&self) -> bool {
        !self.in_flight && self.waiting.is_none()
    }
}
