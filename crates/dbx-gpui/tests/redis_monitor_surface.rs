//! P5.4 Task 5: the pure side of the query tab's MONITOR run, replayed against `fixtures/redis-console-parity.json`
//! section `monitor`, plus the snapshot-to-result helpers. The surface tests (banner, Stop, the stream over a fake
//! source) are lib tests in `query/query_surface/redis_monitor_tests.rs`: they need the tab's private seams.

use std::sync::Arc;

use dbx_app::redis_monitor::{truncate_row, MonitorRows, MAX_ROWS, MAX_ROW_UNITS};
use dbx_gpui::redis::monitor::session::{monitor_query_result, SnapshotBuilder};
use dbx_gpui::redis::safety::is_monitor_command;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/redis-console-parity.json");

fn section() -> Value {
    serde_json::from_str::<Value>(FIXTURE).expect("fixture")["monitor"].clone()
}

#[test]
fn monitor_constants_and_commands_replay_fixture() {
    let monitor = section();
    assert_eq!(monitor["maxRows"].as_u64(), Some(MAX_ROWS as u64));
    let commands = monitor["commands"].as_array().expect("commands");
    assert!(commands.len() >= 20);
    for case in commands {
        let command = case["command"].as_str().unwrap();
        assert_eq!(is_monitor_command(command), case["result"].as_bool().unwrap(), "{command:?}");
    }
}

#[test]
fn truncation_replays_fixture_and_drops_a_split_pair() {
    let monitor = section();
    let cases = monitor["truncations"].as_array().expect("truncations");
    assert!(cases.len() >= 10);
    for case in cases {
        let text = case["prefix"].as_str().unwrap().repeat(case["count"].as_u64().unwrap() as usize)
            + case["suffix"].as_str().unwrap();
        let cut = truncate_row(&text, MAX_ROW_UNITS);
        let units = cut.encode_utf16().count() as u64;
        let vue = case["vueUnits"].as_u64().unwrap();
        if case["vueLoneSurrogate"].as_bool().unwrap() {
            // Vue keeps half a pair; the port drops the whole pair (gap row).
            assert_eq!(units, vue - 1, "{}", case["prefix"]);
        } else {
            assert_eq!(units, vue, "{}", case["prefix"]);
        }
    }
}

#[test]
fn monitor_result_has_one_monitor_column_and_a_row_per_message() {
    let rows = MonitorRows {
        rows: vec![Arc::from("1700000000.1 [0 127.0.0.1:1] \"SET\" \"a\" \"b\""), Arc::from("x")],
        total_seen: 5,
    };
    let result = monitor_query_result(&rows, 42);
    assert_eq!(result.columns, ["MONITOR"]);
    assert_eq!(result.rows.len(), 2);
    assert_eq!(result.rows[1][0], "x");
    assert_eq!((result.affected_rows, result.execution_time_ms), (0, 42));
    let empty = monitor_query_result(&MonitorRows { rows: Vec::new(), total_seen: 0 }, 0);
    assert_eq!((empty.columns, empty.rows.len()), (vec!["MONITOR".to_string()], 0));
}

#[test]
fn snapshot_builder_keeps_one_build_in_flight_and_the_newest_waiting() {
    let snap = |text: &str, total| Arc::new(MonitorRows { rows: vec![Arc::from(text)], total_seen: total });
    let mut builder = SnapshotBuilder::default();
    assert!(builder.is_idle() && builder.next_build().is_none());
    builder.offer(snap("a", 1));
    assert_eq!(builder.next_build().unwrap().total_seen, 1);
    builder.offer(snap("b", 2));
    builder.offer(snap("c", 3));
    assert!(builder.next_build().is_none(), "the running build holds the slot");
    assert!(!builder.is_idle());
    builder.finished();
    assert_eq!(builder.next_build().unwrap().total_seen, 3, "only the newest snapshot is built");
    builder.finished();
    assert!(builder.is_idle());
}
