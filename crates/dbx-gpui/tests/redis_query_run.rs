//! P5.4 Task 4: the pure half of the query tab's Redis batch (`redis::query_run`): splitting, the start database,
//! the active result, and `run_batch` over a fake `BatchExec`.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dbx_gpui::redis::query_run::{
    first_non_error_index, initial_db, run_batch, split_commands, BatchExec, BatchOutcome,
};
use futures::future::BoxFuture;
use serde_json::{json, Value};

/// Answers from `replies` (default `"OK"`), records every call.
#[derive(Default)]
struct Fake {
    replies: HashMap<String, Result<Value, String>>,
    calls: Mutex<Vec<(String, u32, String, bool)>>,
    delay: Duration,
}

impl BatchExec for Fake {
    fn run(
        &self,
        connection_id: &str,
        db: u32,
        command: &str,
        skip: bool,
    ) -> BoxFuture<'static, Result<Value, String>> {
        self.calls.lock().unwrap().push((connection_id.to_string(), db, command.to_string(), skip));
        let reply = self.replies.get(command).cloned().unwrap_or_else(|| Ok(json!("OK")));
        let delay = self.delay;
        Box::pin(async move {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            reply
        })
    }
}

fn commands(list: &[&str]) -> Vec<String> {
    list.iter().map(|command| command.to_string()).collect()
}

fn run(fake: &Fake, start: u32, list: &[&str], skip: bool) -> BatchOutcome {
    futures::executor::block_on(run_batch(fake, "c1", start, &commands(list), skip, Instant::now()))
}

#[test]
fn split_commands_keeps_comment_lines_like_vue() {
    assert_eq!(split_commands("SET a 1\n  GET a  \n\n\t\n# note\r\nPING\n"), ["SET a 1", "GET a", "# note", "PING"]);
    assert!(split_commands(" \n\t\n").is_empty());
    // JS `trim()` strips a BOM and a no-break space; it keeps U+0085.
    assert_eq!(split_commands("\u{feff}GET a\u{a0}"), ["GET a"]);
}

#[test]
fn initial_db_uses_first_nonzero_number() {
    assert_eq!(initial_db("2", "5"), 2);
    assert_eq!(initial_db("0", "5"), 5);
    assert_eq!(initial_db("", "7"), 7);
    assert_eq!(initial_db("abc", "4"), 4);
    assert_eq!(initial_db(" 3 ", ""), 3);
    assert_eq!(initial_db("", ""), 0);
    assert_eq!(initial_db("0", "0"), 0);
    // Not a database index: negative or fractional counts as no number.
    assert_eq!(initial_db("-1", "6"), 6);
    assert_eq!(initial_db("1.5", "6"), 6);
}

#[test]
fn first_non_error_index_cases() {
    assert_eq!(first_non_error_index(&[true, true, false, false]), 2);
    assert_eq!(first_non_error_index(&[false, true]), 0);
    assert_eq!(first_non_error_index(&[true, true]), 0);
    assert_eq!(first_non_error_index(&[]), 0);
}

#[test]
fn run_batch_errors_are_per_command_and_the_batch_continues() {
    let mut fake = Fake::default();
    fake.replies.insert("BAD".into(), Err("ERR unknown command".into()));
    fake.replies.insert("GET a".into(), Ok(json!("1")));
    let outcome = run(&fake, 0, &["SET a 1", "BAD", "GET a"], false);
    assert_eq!(outcome.steps.len(), 3);
    assert!(outcome.steps[0].outcome.is_ok());
    assert_eq!(outcome.steps[1].outcome.as_ref().unwrap_err(), "ERR unknown command");
    assert_eq!(outcome.steps[2].outcome.as_ref().unwrap().rows[0][0], json!("1"));
    assert_eq!(fake.calls.lock().unwrap().len(), 3);
    assert!(outcome.had_mutating);
}

#[test]
fn select_ok_moves_later_commands_to_the_new_db() {
    let fake = Fake::default();
    let outcome = run(&fake, 0, &["GET a", "SELECT 3", "GET b"], false);
    let dbs: Vec<u32> = fake.calls.lock().unwrap().iter().map(|call| call.1).collect();
    assert_eq!(dbs, [0, 0, 3]);
    assert_eq!(outcome.final_db, 3);
}

#[test]
fn select_failure_keeps_the_db() {
    let mut fake = Fake::default();
    fake.replies.insert("SELECT 99".into(), Err("ERR DB index is out of range".into()));
    let outcome = run(&fake, 1, &["SELECT 99", "GET b"], false);
    let dbs: Vec<u32> = fake.calls.lock().unwrap().iter().map(|call| call.1).collect();
    assert_eq!(dbs, [1, 1]);
    assert_eq!(outcome.final_db, 1);
}

#[test]
fn invalidated_db_is_the_post_select_db() {
    // `QS:5876-5881`: the db moves first, then the mutating check records `currentDb`. A mutating SELECT therefore
    // records the db it moved to, not the one it ran on.
    let fake = Fake::default();
    let outcome = run(&fake, 0, &["SET a 1", "SELECT 2", "SET b 2"], false);
    assert!(outcome.had_mutating);
    assert_eq!(outcome.invalidated_dbs.first(), Some(&0));
    assert_eq!(outcome.invalidated_dbs.last(), Some(&2));
    // Read-only batches record nothing.
    let outcome = run(&fake, 0, &["GET a", "PING"], false);
    assert!(!outcome.had_mutating && outcome.invalidated_dbs.is_empty());
}

#[test]
fn elapsed_is_cumulative_from_the_batch_start() {
    let fake = Fake { delay: Duration::from_millis(30), ..Fake::default() };
    let outcome = run(&fake, 0, &["GET a", "GET b", "GET c"], false);
    let times: Vec<u128> = outcome.steps.iter().map(|step| step.outcome.as_ref().unwrap().execution_time_ms).collect();
    assert!(times[0] >= 30 && times[1] >= 60 && times[2] >= 90, "{times:?}");
    assert!(times[0] <= times[1] && times[1] <= times[2]);
}

#[test]
fn skip_safety_is_forwarded() {
    let fake = Fake::default();
    run(&fake, 0, &["GET a"], true);
    run(&fake, 0, &["GET a"], false);
    let calls = fake.calls.lock().unwrap();
    assert_eq!((calls[0].0.as_str(), calls[0].3, calls[1].3), ("c1", true, false));
}

#[test]
fn batch_debug_carries_counts_only() {
    let mut fake = Fake::default();
    fake.replies.insert("GET secret-key".into(), Ok(json!("secret-value")));
    let outcome = run(&fake, 0, &["GET secret-key"], false);
    let text = format!("{outcome:?} {:?}", outcome.steps[0]);
    assert!(!text.contains("secret"), "{text}");
}
