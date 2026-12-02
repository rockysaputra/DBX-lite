use dbx_app::events::{AppEvent, ChannelEventSink, EventSink, QueryBatchProgress, RecordingEventSink};

fn progress(completed: usize) -> QueryBatchProgress {
    QueryBatchProgress {
        execution_id: "e1".to_string(),
        statement_index: completed - 1,
        completed,
        total: 2,
        success: true,
        execution_time_ms: 5,
        affected_rows: 0,
        error: None,
    }
}

#[test]
fn recording_sink_keeps_order() {
    let sink = RecordingEventSink::default();
    sink.emit(AppEvent::QueryBatchProgress(progress(1)));
    sink.emit(AppEvent::QueryBatchProgress(progress(2)));

    let events = sink.events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], AppEvent::QueryBatchProgress(progress(1)));
    assert_eq!(events[1], AppEvent::QueryBatchProgress(progress(2)));
    assert_eq!(events[0].name(), "query-batch-progress");
}

#[test]
fn channel_sink_delivers() {
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let sink = ChannelEventSink(tx);
    sink.emit(AppEvent::QueryBatchProgress(progress(1)));

    assert_eq!(rx.try_recv().unwrap(), AppEvent::QueryBatchProgress(progress(1)));
}
