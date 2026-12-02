//! The query tab's Redis batch (`executeTabSql`'s Redis branch, `queryStore.ts:5817-5931`): split the editor
//! text into commands, run them one after another, follow `SELECT n`, shape each reply as a grid result.
//! Pure over the [`BatchExec`] trait; `query::executor::redis_run` supplies the real backend.
//!
//! Debug output of the batch types carries counts only, never commands or values.

use std::fmt;
use std::time::Instant;

use dbx_core::types::QueryResult;
use futures::future::BoxFuture;
use serde_json::Value;

use super::command_table::is_mutating_command;
use super::console::session::next_command_db;
use super::query_result::command_result_to_query_result;
use super::safety::is_js_space;

/// `sql.split("\n").map(trim).filter(length > 0)` (`QS:5821-5824`). A `#` comment line stays a command
/// (R9: Vue does not drop it either).
pub fn split_commands(sql: &str) -> Vec<String> {
    sql.split('\n')
        .map(|line| line.trim_matches(is_js_space))
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// JS `Number(text)` as far as a database index needs it: `None` for NaN.
fn js_number(text: &str) -> Option<f64> {
    let text = text.trim_matches(is_js_space);
    if text.is_empty() {
        return Some(0.);
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|value| value as f64);
    }
    let decimal = text.chars().all(|ch| ch.is_ascii_digit() || matches!(ch, '+' | '-' | '.' | 'e' | 'E'));
    if !decimal {
        return None;
    }
    text.parse::<f64>().ok()
}

/// `Number(executionDatabase) || Number(tab.database) || 0` (`QS:5820`): the first non-zero number. A value
/// that is not a database index (negative, fractional, past `u32`) counts as no number.
pub fn initial_db(execution_database: &str, tab_database: &str) -> u32 {
    [execution_database, tab_database]
        .into_iter()
        .filter_map(js_number)
        .find(|number| *number != 0. && number.fract() == 0. && (0. ..=f64::from(u32::MAX)).contains(number))
        .map_or(0, |number| number as u32)
}

/// `allResults.findIndex((result) => !isQueryExecutionErrorResult(result))`, else 0 (`QS:5893-5894`).
pub fn first_non_error_index(errors: &[bool]) -> usize {
    errors.iter().position(|is_error| !is_error).unwrap_or(0)
}

/// One command's call. Every future runs on the dbx-core runtime (`Send`, `'static`).
pub trait BatchExec: Send + Sync {
    fn run(
        &self,
        connection_id: &str,
        db: u32,
        command: &str,
        skip_safety_check: bool,
    ) -> BoxFuture<'static, Result<Value, String>>;
}

pub struct BatchStep {
    pub command: String,
    /// A reply as a grid result, or the error text of the failed command.
    pub outcome: Result<QueryResult, String>,
}

impl fmt::Debug for BatchStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BatchStep").field("ok", &self.outcome.is_ok()).finish_non_exhaustive()
    }
}

pub struct BatchOutcome {
    pub steps: Vec<BatchStep>,
    /// The database after the last command (`currentDb`).
    pub final_db: u32,
    pub had_mutating: bool,
    /// The database of each mutating command, read after `next_command_db` moved it (`QS:5876-5881`).
    pub invalidated_dbs: Vec<u32>,
}

impl fmt::Debug for BatchOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BatchOutcome")
            .field("steps", &self.steps.len())
            .field("final_db", &self.final_db)
            .field("had_mutating", &self.had_mutating)
            .finish_non_exhaustive()
    }
}

/// `QS:5863-5886`: sequential. A failed command becomes that step's error and the batch goes on; an accepted
/// `SELECT n` moves the later commands; `elapsed` is measured from `started`, so it accumulates over the batch.
/// A mutating command records the database AFTER the move, a Vue quirk the console does not have.
pub async fn run_batch(
    exec: &dyn BatchExec,
    connection_id: &str,
    start_db: u32,
    commands: &[String],
    skip_safety_check: bool,
    started: Instant,
) -> BatchOutcome {
    let mut current = start_db;
    let mut steps = Vec::with_capacity(commands.len());
    let mut had_mutating = false;
    let mut invalidated_dbs = Vec::new();
    for command in commands {
        match exec.run(connection_id, current, command, skip_safety_check).await {
            Ok(value) => {
                let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
                steps.push(BatchStep {
                    command: command.clone(),
                    outcome: Ok(command_result_to_query_result(&value, elapsed_ms, Some(command))),
                });
                current = next_command_db(current, command, &value);
                if is_mutating_command(command) {
                    had_mutating = true;
                    invalidated_dbs.push(current);
                }
            }
            Err(message) => steps.push(BatchStep { command: command.clone(), outcome: Err(message) }),
        }
    }
    BatchOutcome { steps, final_db: current, had_mutating, invalidated_dbs }
}
