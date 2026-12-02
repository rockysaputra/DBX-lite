//! P5.4 Task 4: a Redis reply as a grid result (`redisCommandResultToQueryResult`, `lib/redis/redisQueryResult.ts`),
//! replayed against `fixtures/redis-console-parity.json` section `queryResult` plus Rust-only cases.

use dbx_gpui::redis::query_result::command_result_to_query_result;
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/redis-console-parity.json");

fn shaped(value: &Value, elapsed: f64, command: Option<&str>) -> (Vec<String>, Vec<Vec<Value>>, u64, u128) {
    let result = command_result_to_query_result(value, elapsed, command);
    (result.columns, result.rows, result.affected_rows as u64, result.execution_time_ms)
}

#[test]
fn query_result_cases_replay_fixture() {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture");
    let cases = fixture["queryResult"]["cases"].as_array().expect("cases");
    assert!(cases.len() >= 47, "{} cases", cases.len());
    for case in cases {
        let value: Value = serde_json::from_str(case["valueJson"].as_str().unwrap()).unwrap();
        let (elapsed, command) = (case["elapsed"].as_f64().unwrap(), case["command"].as_str());
        let (columns, rows, affected, time) = shaped(&value, elapsed, command);
        let expected = &case["result"];
        let label = format!("{value} / {command:?} / {elapsed}");
        assert_eq!(json!(columns), expected["columns"], "{label}");
        assert_eq!(json!(rows), expected["rows"], "{label}");
        // An odd HGETALL reply gives Vue a fractional count (`length / 2`); the port floors it (the field is a count).
        assert_eq!(affected, expected["affected_rows"].as_f64().unwrap().floor() as u64, "{label}");
        assert_eq!(time as u64, expected["execution_time_ms"].as_u64().unwrap(), "{label}");
    }
}

#[test]
fn hgetall_pairs() {
    let (columns, rows, affected, _) = shaped(&json!(["name", "alice", "age", "30"]), 1., Some("HGETALL myhash"));
    assert_eq!(columns, ["field", "value"]);
    assert_eq!(rows, vec![vec![json!("name"), json!("alice")], vec![json!("age"), json!("30")]]);
    assert_eq!(affected, 2);
    // Odd length: the last field has no value and is dropped; the count is floored.
    let (_, rows, affected, _) = shaped(&json!(["a", "1", "b"]), 1., Some("hgetall h"));
    assert_eq!((rows.len(), affected), (1, 1));
    // `{key, value}` entries (RESP3) are formatted as JSON text.
    let (_, rows, _, _) =
        shaped(&json!([{"key": "f", "value": "v"}, {"key": "g", "value": "w"}]), 1., Some("HGETALL h"));
    assert_eq!(rows.len(), 1);
    assert!(rows[0][0].as_str().unwrap().contains("\"key\""));
}

#[test]
fn withscores_pairs_for_all_eight_commands() {
    for head in ["ZRANGE", "ZREVRANGE", "ZRANGEBYSCORE", "ZREVRANGEBYSCORE", "ZRANDMEMBER", "ZDIFF", "ZINTER", "ZUNION"]
    {
        for command in [format!("{head} k 0 -1 WITHSCORES"), format!("{} k 0 -1 withscores", head.to_lowercase())] {
            let (columns, rows, affected, _) = shaped(&json!(["m", "1", "n", "2"]), 1., Some(&command));
            assert_eq!(columns, ["member", "score"], "{command}");
            assert_eq!((rows.len(), affected), (2, 2), "{command}");
        }
    }
}

#[test]
fn withscores_in_a_key_does_not_pair() {
    for command in
        ["LRANGE my:WITHSCORES:list 0 -1", "SMEMBERS WITHSCORES", "ZRANGE z 0 -1 WITHSCORES2", "ZSCORE z WITHSCORES"]
    {
        let (columns, ..) = shaped(&json!(["a", "b"]), 1., Some(command));
        assert_eq!(columns, ["(index)", "value"], "{command}");
    }
    // A key that merely holds the token after the head still pairs only through a real modifier word.
    let (columns, ..) = shaped(&json!(["a", "b"]), 1., Some("ZRANGE WITHSCORES_key 0 -1"));
    assert_eq!(columns, ["(index)", "value"]);
}

#[test]
fn cluster_info_pairs_keep_raw_text() {
    let value =
        json!([["127.0.0.1:7000", "# Server\nredis_version:7"], ["127.0.0.1:7001", "# Server\nredis_version:7"]]);
    let (columns, rows, affected, _) = shaped(&value, 1., Some("INFO"));
    assert_eq!(columns, ["(index)", "value"]);
    assert_eq!(rows[0], vec![json!("127.0.0.1:7000"), json!("# Server\nredis_version:7")]);
    assert_eq!(affected, 2);
    // A second item that is not a string breaks the pairing: indexed rows of formatted text.
    let (_, rows, ..) = shaped(&json!([["a", 1]]), 1., Some("XYZ"));
    assert_eq!(rows[0][0], json!(1));
}

#[test]
fn scalar_goes_to_the_result_column() {
    for (value, text) in [(json!(null), "null"), (json!(42), "42"), (json!("OK"), "OK"), (json!(true), "true")] {
        let (columns, rows, affected, _) = shaped(&value, 1., Some("GET k"));
        assert_eq!(columns, ["result"]);
        assert_eq!(rows, vec![vec![json!(text)]]);
        assert_eq!(affected, 0);
    }
    // No command at all behaves the same for an array reply: indexed.
    let (columns, ..) = shaped(&json!(["a"]), 1., None);
    assert_eq!(columns, ["(index)", "value"]);
}

#[test]
fn index_column_is_a_number() {
    let (_, rows, affected, _) = shaped(&json!(["a", "b", "c"]), 1., Some("LRANGE l 0 -1"));
    assert_eq!(rows[2][0], json!(3));
    assert!(rows[2][0].is_number());
    assert_eq!(affected, 3);
    let (columns, rows, affected, _) = shaped(&json!([]), 1., Some("LRANGE l 0 -1"));
    assert_eq!((columns, rows.len(), affected), (vec!["(index)".to_string(), "value".to_string()], 0, 0));
}

#[test]
fn elapsed_is_rounded_and_clamped() {
    let time = |elapsed| shaped(&json!("x"), elapsed, Some("GET k")).3;
    assert_eq!([time(0.4), time(0.5), time(2.5), time(1234.5)], [0, 1, 3, 1235]);
    assert_eq!([time(-1.), time(-0.4), time(f64::NAN)], [0, 0, 0]);
}
