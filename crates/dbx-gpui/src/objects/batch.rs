//! The pure runners of the batch table actions (P3.2 Task 3), shared by the sidebar and the Object
//! Browser (P3.6). No GPUI types: the caller passes the statement, batch and refresh calls.
//!
//! - [`run_batch_table_drop`]: `lib/table/batchTableDrop.ts:35-64`;
//! - [`run_batch_table_truncate`]: `lib/table/batchTableTruncate.ts:1-11`;
//! - [`run_batch_table_empty`], [`batch_table_empty_feedback`]: `lib/sidebar/batchTableEmpty.ts:22-39`;
//! - [`sort_tables_by_fk_dependency`]: `lib/table/tableDependencySort.ts:17-72`. The Object Browser's
//!   batch drop uses it (`ObjectBrowser.vue:1874-1890`); the sidebar keeps the selection order (R4).
//!
//! A refused guard (ruling R15) is reported by the caller's `execute` as `Ok(false)`: the target is
//! skipped, kept out of the counts, and the loop goes on.

use std::collections::{HashMap, HashSet};

use dbx_core::models::connection::DatabaseType;
use futures::future::LocalBoxFuture;

/// One result of a multi-statement batch (`QueryResult` of `execute_multi`): its statement index, whether
/// it is the statement that failed, and the first cell, which holds the error text of a failed statement
/// (`batchTableDrop.ts:28-30`).
#[derive(Clone, Debug, PartialEq)]
pub struct StatementOutcome {
    pub statement_index: Option<usize>,
    pub execution_error: bool,
    pub message: Option<String>,
}

/// `BatchTableDropProgress`: one statement finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchProgress {
    pub completed: usize,
    pub total: usize,
    pub success: bool,
}

impl BatchProgress {
    /// `Math.round(completed / total * 100)` (`ConnectionTree.vue:2816`); `0` without a total.
    pub fn percent(&self) -> u8 {
        if self.total == 0 {
            return 0;
        }
        let percent = (self.completed as f64 / self.total as f64 * 100.).round();
        percent.clamp(0., 100.) as u8
    }
}

/// `BatchTableDropResult`: the targets whose statement succeeded, in plan order, and the failure.
#[derive(Debug, PartialEq)]
pub struct BatchDropResult<T> {
    pub succeeded: Vec<T>,
    pub failed: Option<String>,
}

/// `isAtomicIndexlessBatch` (`batchTableDrop.ts:31-33`): HTTP SQLite batches run all or nothing and
/// report no statement index.
fn is_atomic_indexless_batch(db_type: Option<DatabaseType>) -> bool {
    matches!(db_type, Some(DatabaseType::Turso | DatabaseType::CloudflareD1))
}

const BATCH_DROP_FAILED: &str = "Batch drop failed";
const BATCH_DROP_UNREPORTED: &str = "Batch drop did not report a result for every statement";

/// `runBatchTableDrop` (`batchTableDrop.ts:35-64`).
///
/// - SQL Server runs one statement at a time through `execute_statement`, reports progress after each,
///   and stops at the first error, so the progress and the failure name the exact table.
/// - Every other type runs the statements joined with `;\n` through `execute_batch`:
///   - a statement marked `execution_error` gives the indexed successes plus that failure;
///   - an atomic type (Turso, Cloudflare D1) with no index and no error succeeded as a whole;
///   - otherwise each target needs an indexed success, or the batch fails closed with
///     `"Batch drop did not report a result for every statement"`.
///
/// `Err` is `execute_batch` failing as a whole (nothing is known to have run).
pub async fn run_batch_table_drop<T: Clone>(
    db_type: Option<DatabaseType>,
    plan: Vec<(T, String)>,
    execute_statement: impl Fn(String) -> LocalBoxFuture<'static, Result<(), String>>,
    execute_batch: impl FnOnce(String) -> LocalBoxFuture<'static, Result<Vec<StatementOutcome>, String>>,
    on_progress: impl Fn(BatchProgress),
) -> Result<BatchDropResult<T>, String> {
    let total = plan.len();
    if db_type == Some(DatabaseType::SqlServer) {
        let mut succeeded = Vec::new();
        for (index, (target, sql)) in plan.into_iter().enumerate() {
            match execute_statement(sql).await {
                Ok(()) => {
                    succeeded.push(target);
                    on_progress(BatchProgress { completed: index + 1, total, success: true });
                }
                Err(error) => {
                    on_progress(BatchProgress { completed: index + 1, total, success: false });
                    return Ok(BatchDropResult { succeeded, failed: Some(error) });
                }
            }
        }
        return Ok(BatchDropResult { succeeded, failed: None });
    }

    let sql = plan.iter().map(|(_, sql)| sql.as_str()).collect::<Vec<_>>().join(";\n");
    let results = execute_batch(sql).await?;
    let failed = results.iter().find(|result| result.execution_error);
    if failed.is_none()
        && is_atomic_indexless_batch(db_type)
        && results.iter().all(|result| result.statement_index.is_none())
    {
        on_progress(BatchProgress { completed: total, total, success: true });
        return Ok(BatchDropResult { succeeded: plan.into_iter().map(|(target, _)| target).collect(), failed: None });
    }
    let succeeded_indexes: HashSet<usize> =
        results.iter().filter(|result| !result.execution_error).filter_map(|result| result.statement_index).collect();
    let succeeded: Vec<T> = plan
        .into_iter()
        .enumerate()
        .filter(|(index, _)| succeeded_indexes.contains(index))
        .map(|(_, (target, _))| target)
        .collect();
    if let Some(failed) = failed {
        let message = failed.message.clone().unwrap_or_else(|| BATCH_DROP_FAILED.to_string());
        return Ok(BatchDropResult { succeeded, failed: Some(message) });
    }
    if succeeded.len() != total {
        return Ok(BatchDropResult { succeeded, failed: Some(BATCH_DROP_UNREPORTED.to_string()) });
    }
    Ok(BatchDropResult { succeeded, failed: None })
}

/// `runBatchTableTruncate` (`batchTableTruncate.ts:1-11`): truncates in order and stops at the first
/// error. The finished targets are refreshed before that error propagates (`finally`), so no tab of an
/// already truncated table keeps showing stale rows. `execute` answers `Ok(false)` for a target that
/// was skipped (no SQL, or a refused guard, R15).
///
/// `Ok` is the number of targets that ran (the success toast's count, R15).
pub async fn run_batch_table_truncate<T: Clone>(
    targets: Vec<T>,
    execute: impl Fn(T) -> LocalBoxFuture<'static, Result<bool, String>>,
    refresh: impl FnOnce(Vec<T>) -> LocalBoxFuture<'static, ()>,
) -> Result<usize, String> {
    let mut succeeded = Vec::new();
    let mut failure = None;
    for target in targets {
        match execute(target.clone()).await {
            Ok(true) => succeeded.push(target),
            Ok(false) => {}
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    let count = succeeded.len();
    if !succeeded.is_empty() {
        refresh(succeeded).await;
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(count),
    }
}

/// `BatchTableEmptyResult` plus the targets a refused guard skipped (R15).
#[derive(Debug, PartialEq)]
pub struct BatchEmptyResult<T> {
    pub succeeded: Vec<T>,
    pub failed: Vec<(T, String)>,
    pub skipped: usize,
}

/// `runBatchTableEmpty` (`batchTableEmpty.ts:22-32`): every target runs, a failure does not stop the
/// others, and each result is collected. `Ok(false)` is a skipped target.
pub async fn run_batch_table_empty<T: Clone>(
    targets: Vec<T>,
    execute: impl Fn(T) -> LocalBoxFuture<'static, Result<bool, String>>,
) -> BatchEmptyResult<T> {
    let mut result = BatchEmptyResult { succeeded: Vec::new(), failed: Vec::new(), skipped: 0 };
    for target in targets {
        match execute(target.clone()).await {
            Ok(true) => result.succeeded.push(target),
            Ok(false) => result.skipped += 1,
            Err(error) => result.failed.push((target, error)),
        }
    }
    result
}

/// `BatchTableEmptyFeedback`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchEmptyFeedback {
    Success,
    Partial,
    Submitted,
    SubmittedPartial,
}

/// `batchTableEmptyFeedback` (`batchTableEmpty.ts:34-37`): an asynchronous mutation (ClickHouse) is
/// "submitted", and any failure makes it partial.
pub fn batch_table_empty_feedback(failed: usize, asynchronous: bool) -> BatchEmptyFeedback {
    match (asynchronous, failed > 0) {
        (true, true) => BatchEmptyFeedback::SubmittedPartial,
        (true, false) => BatchEmptyFeedback::Submitted,
        (false, true) => BatchEmptyFeedback::Partial,
        (false, false) => BatchEmptyFeedback::Success,
    }
}

/// `TableWithFk` (`tableDependencySort.ts:3-7`). Not `PartialEq`: `dbx_core::db::ForeignKeyInfo` is not.
#[derive(Clone, Debug)]
pub struct TableWithFk {
    pub name: String,
    pub schema: Option<String>,
    pub foreign_keys: Vec<dbx_core::db::ForeignKeyInfo>,
}

/// `sortTablesByFkDependency` (`tableDependencySort.ts:17-72`): Kahn's algorithm, so a table that
/// references another selected table comes before it (it is dropped first). Ties keep the input order;
/// references outside the list are ignored; a cycle returns the input unchanged. The Object Browser's
/// batch drop calls it (R4); the sidebar does not.
pub fn sort_tables_by_fk_dependency(tables: Vec<TableWithFk>) -> Vec<TableWithFk> {
    if tables.len() <= 1 {
        return tables;
    }
    let sorted = kahn_order(&tables);
    if sorted.len() != tables.len() {
        return tables;
    }
    // `new Map(tables.map(t => [t.name, t]))`: the last table with the name.
    let by_name: HashMap<&str, &TableWithFk> = tables.iter().map(|table| (table.name.as_str(), table)).collect();
    sorted.iter().filter_map(|name| by_name.get(name.as_str()).map(|table| (*table).clone())).collect()
}

/// The topological order of the table names (fewer than the tables on a cycle).
fn kahn_order(tables: &[TableWithFk]) -> Vec<String> {
    let names: HashSet<&str> = tables.iter().map(|table| table.name.as_str()).collect();
    // `findIndex`: the first table with the name.
    let mut position: HashMap<&str, usize> = HashMap::new();
    for (index, table) in tables.iter().enumerate() {
        position.entry(table.name.as_str()).or_insert(index);
    }
    // The insertion order of `inDegree` (a JS `Map`), which seeds the queue.
    let mut order: Vec<&str> = Vec::new();
    let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut in_degree: HashMap<&str, usize> = HashMap::new();
    for table in tables {
        adjacency.entry(table.name.as_str()).or_default();
        if !in_degree.contains_key(table.name.as_str()) {
            in_degree.insert(table.name.as_str(), 0);
            order.push(table.name.as_str());
        }
    }
    // An edge A -> B: A references B, so A is dropped before B.
    for table in tables {
        for fk in &table.foreign_keys {
            if let Some(referenced) = names.get(fk.ref_table.as_str()).copied() {
                adjacency.entry(table.name.as_str()).or_default().push(referenced);
                *in_degree.entry(referenced).or_insert(0) += 1;
            }
        }
    }

    let mut queue: Vec<&str> = order.iter().copied().filter(|name| in_degree.get(name) == Some(&0)).collect();
    let mut sorted: Vec<String> = Vec::new();
    while !queue.is_empty() {
        queue.sort_by_key(|name| position.get(name).copied().unwrap_or(usize::MAX));
        let current = queue.remove(0);
        sorted.push(current.to_string());
        for neighbor in adjacency.get(current).cloned().unwrap_or_default() {
            let degree = in_degree.get(neighbor).copied().unwrap_or(1).saturating_sub(1);
            in_degree.insert(neighbor, degree);
            if degree == 0 {
                queue.push(neighbor);
            }
        }
    }
    sorted
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use futures::executor::block_on;
    use futures::future::{self, FutureExt as _};

    use super::*;

    // ---- batchTableDrop.spec.ts:16-63

    fn plan() -> Vec<(&'static str, String)> {
        vec![
            ("orders", "DROP TABLE orders".to_string()),
            ("customers", "DROP TABLE customers".to_string()),
            ("events", "DROP TABLE events".to_string()),
        ]
    }

    fn outcome(statement_index: Option<usize>, execution_error: bool, message: Option<&str>) -> StatementOutcome {
        StatementOutcome { statement_index, execution_error, message: message.map(str::to_string) }
    }

    fn no_statement(_: String) -> LocalBoxFuture<'static, Result<(), String>> {
        panic!("execute_statement is not called")
    }

    /// Review Focus 2.
    #[test]
    fn keeps_sql_server_sequential_so_progress_and_partial_failure_stay_attributable() {
        let statements: Rc<RefCell<Vec<String>>> = Rc::default();
        let progress: Rc<RefCell<Vec<BatchProgress>>> = Rc::default();
        let batch_called = Rc::new(RefCell::new(false));
        let (sink, called, seen) = (statements.clone(), batch_called.clone(), progress.clone());
        let result = block_on(run_batch_table_drop(
            Some(DatabaseType::SqlServer),
            plan(),
            move |sql: String| {
                sink.borrow_mut().push(sql.clone());
                let answer = if sql.contains("customers") { Err("permission denied".to_string()) } else { Ok(()) };
                future::ready(answer).boxed_local()
            },
            move |_| {
                *called.borrow_mut() = true;
                future::ready(Ok(Vec::new())).boxed_local()
            },
            move |p| seen.borrow_mut().push(p),
        ))
        .unwrap();

        assert_eq!(*statements.borrow(), ["DROP TABLE orders", "DROP TABLE customers"]);
        assert!(!*batch_called.borrow(), "the batch call is not used");
        assert_eq!(result.succeeded, ["orders"]);
        assert_eq!(result.failed.as_deref(), Some("permission denied"));
        assert_eq!(
            *progress.borrow(),
            [
                BatchProgress { completed: 1, total: 3, success: true },
                BatchProgress { completed: 2, total: 3, success: false },
            ]
        );
    }

    /// Review Focus 2.
    #[test]
    fn maps_indexed_batch_results_back_to_their_exact_targets() {
        let sent: Rc<RefCell<Option<String>>> = Rc::default();
        let sink = sent.clone();
        let result = block_on(run_batch_table_drop(
            Some(DatabaseType::Mysql),
            plan(),
            no_statement,
            move |sql| {
                *sink.borrow_mut() = Some(sql);
                future::ready(Ok(vec![outcome(Some(0), false, None), outcome(Some(1), true, Some("locked"))]))
                    .boxed_local()
            },
            |_| {},
        ))
        .unwrap();
        assert_eq!(result.succeeded, ["orders"]);
        assert_eq!(result.failed.as_deref(), Some("locked"));
        assert_eq!(
            sent.borrow().as_deref(),
            Some("DROP TABLE orders;\nDROP TABLE customers;\nDROP TABLE events"),
            "one batch, joined with `;\\n`"
        );
    }

    /// Review Focus 2.
    #[test]
    fn treats_a_successful_atomic_http_sqlite_batch_as_all_or_nothing() {
        let progress: Rc<RefCell<Vec<BatchProgress>>> = Rc::default();
        let seen = progress.clone();
        let result = block_on(run_batch_table_drop(
            Some(DatabaseType::Turso),
            plan(),
            no_statement,
            |_| future::ready(Ok(vec![outcome(None, false, None)])).boxed_local(),
            move |p| seen.borrow_mut().push(p),
        ))
        .unwrap();
        assert_eq!(result.succeeded, ["orders", "customers", "events"]);
        assert_eq!(result.failed, None);
        assert_eq!(progress.borrow().last(), Some(&BatchProgress { completed: 3, total: 3, success: true }));
    }

    /// Review Focus 2.
    #[test]
    fn fails_closed_when_a_non_atomic_batch_omits_statement_indexes() {
        let result = block_on(run_batch_table_drop(
            Some(DatabaseType::Postgres),
            plan(),
            no_statement,
            |_| future::ready(Ok(vec![outcome(None, false, None)])).boxed_local(),
            |_| {},
        ))
        .unwrap();
        assert!(result.succeeded.is_empty());
        assert_eq!(result.failed.as_deref(), Some("Batch drop did not report a result for every statement"));
    }

    /// A failed statement without a first cell (`rows[0]?.[0] ?? "Batch drop failed"`).
    #[test]
    fn failed_statement_without_a_message_uses_the_fallback() {
        let result = block_on(run_batch_table_drop(
            Some(DatabaseType::Postgres),
            plan(),
            no_statement,
            |_| future::ready(Ok(vec![outcome(Some(0), true, None)])).boxed_local(),
            |_| {},
        ))
        .unwrap();
        assert!(result.succeeded.is_empty());
        assert_eq!(result.failed.as_deref(), Some("Batch drop failed"));
    }

    #[test]
    fn progress_percent_rounds_like_math_round() {
        assert_eq!(BatchProgress { completed: 2, total: 4, success: true }.percent(), 50);
        assert_eq!(BatchProgress { completed: 1, total: 3, success: true }.percent(), 33);
        assert_eq!(BatchProgress { completed: 2, total: 3, success: true }.percent(), 67);
        assert_eq!(BatchProgress { completed: 0, total: 0, success: true }.percent(), 0);
    }

    // ---- batchTableTruncate.spec.ts:5-18

    /// Review Focus 2.
    #[test]
    fn refreshes_completed_targets_before_propagating_a_later_failure() {
        let executed: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let refreshed: Rc<RefCell<Vec<Vec<&'static str>>>> = Rc::default();
        let (sink, refreshes) = (executed.clone(), refreshed.clone());
        let result = block_on(run_batch_table_truncate(
            vec!["orders", "locked", "customers"],
            move |table| {
                sink.borrow_mut().push(table);
                let answer = if table == "locked" { Err("permission denied".to_string()) } else { Ok(true) };
                future::ready(answer).boxed_local()
            },
            move |targets| {
                refreshes.borrow_mut().push(targets);
                future::ready(()).boxed_local()
            },
        ));
        assert_eq!(result, Err("permission denied".to_string()));
        assert_eq!(executed.borrow().len(), 2);
        assert_eq!(*refreshed.borrow(), [vec!["orders"]], "refreshed once, with the finished table");
    }

    #[test]
    fn does_not_refresh_when_the_first_target_fails() {
        let refreshed = Rc::new(RefCell::new(0));
        let refreshes = refreshed.clone();
        let result = block_on(run_batch_table_truncate(
            vec!["locked"],
            |_| future::ready(Err("permission denied".to_string())).boxed_local(),
            move |_| {
                *refreshes.borrow_mut() += 1;
                future::ready(()).boxed_local()
            },
        ));
        assert_eq!(result, Err("permission denied".to_string()));
        assert_eq!(*refreshed.borrow(), 0);
    }

    /// R15: a skipped (declined) target is neither refreshed nor counted, and the loop goes on.
    #[test]
    fn skipped_truncate_targets_are_not_counted() {
        let refreshed: Rc<RefCell<Vec<Vec<&'static str>>>> = Rc::default();
        let refreshes = refreshed.clone();
        let result = block_on(run_batch_table_truncate(
            vec!["orders", "declined", "customers"],
            |table| future::ready(Ok(table != "declined")).boxed_local(),
            move |targets| {
                refreshes.borrow_mut().push(targets);
                future::ready(()).boxed_local()
            },
        ));
        assert_eq!(result, Ok(2));
        assert_eq!(*refreshed.borrow(), [vec!["orders", "customers"]]);
    }

    // ---- batchTableEmpty.spec.ts:24-36

    #[test]
    fn continues_after_a_table_fails_and_collects_each_result() {
        let executed: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let sink = executed.clone();
        let result = block_on(run_batch_table_empty(vec!["orders", "locked", "customers"], move |table| {
            sink.borrow_mut().push(table);
            let answer = if table == "locked" { Err("permission denied".to_string()) } else { Ok(true) };
            future::ready(answer).boxed_local()
        }));
        assert_eq!(*executed.borrow(), ["orders", "locked", "customers"]);
        assert_eq!(result.succeeded, ["orders", "customers"]);
        assert_eq!(result.failed.iter().map(|(target, _)| *target).collect::<Vec<_>>(), ["locked"]);
        assert_eq!(result.skipped, 0);
    }

    #[test]
    fn uses_submitted_feedback_for_asynchronous_mutations() {
        assert_eq!(batch_table_empty_feedback(0, true), BatchEmptyFeedback::Submitted);
        assert_eq!(batch_table_empty_feedback(1, true), BatchEmptyFeedback::SubmittedPartial);
        assert_eq!(batch_table_empty_feedback(0, false), BatchEmptyFeedback::Success);
        assert_eq!(batch_table_empty_feedback(1, false), BatchEmptyFeedback::Partial);
    }

    // ---- tableDependencySort.spec.ts:13-82

    fn fk(ref_table: &str) -> dbx_core::db::ForeignKeyInfo {
        dbx_core::db::ForeignKeyInfo {
            name: format!("fk_to_{ref_table}"),
            column: "id".into(),
            ref_schema: None,
            ref_table: ref_table.into(),
            ref_column: "id".into(),
            on_update: None,
            on_delete: None,
        }
    }

    fn table(name: &str, refs: &[&str]) -> TableWithFk {
        TableWithFk { name: name.into(), schema: None, foreign_keys: refs.iter().map(|r| fk(r)).collect() }
    }

    fn names(tables: &[TableWithFk]) -> Vec<String> {
        tables.iter().map(|table| table.name.clone()).collect()
    }

    fn sorted(input: Vec<TableWithFk>) -> Vec<String> {
        names(&sort_tables_by_fk_dependency(input))
    }

    #[test]
    fn returns_single_table_unchanged() {
        assert_eq!(sorted(vec![table("t1", &[])]), ["t1"]);
    }

    #[test]
    fn returns_empty_array_unchanged() {
        assert!(sort_tables_by_fk_dependency(Vec::new()).is_empty());
    }

    #[test]
    fn preserves_original_order_when_no_fk_dependencies_exist() {
        assert_eq!(sorted(vec![table("t2", &[]), table("t1", &[])]), ["t2", "t1"]);
    }

    #[test]
    fn sorts_referencing_table_before_referenced_table() {
        assert_eq!(sorted(vec![table("t1", &[]), table("t2", &["t1"])]), ["t2", "t1"]);
    }

    #[test]
    fn sorts_referencing_table_before_referenced_table_regardless_of_input_order() {
        assert_eq!(sorted(vec![table("t2", &["t1"]), table("t1", &[])]), ["t2", "t1"]);
    }

    #[test]
    fn handles_chain_dependency() {
        assert_eq!(sorted(vec![table("t1", &[]), table("t2", &["t1"]), table("t3", &["t2"])]), ["t3", "t2", "t1"]);
    }

    #[test]
    fn handles_multiple_tables_referencing_the_same_table() {
        let result = sorted(vec![table("t1", &[]), table("t2", &["t1"]), table("t3", &["t1"])]);
        assert_eq!(result.last().map(String::as_str), Some("t1"));
        assert!(result[..2].contains(&"t2".to_string()) && result[..2].contains(&"t3".to_string()), "{result:?}");
    }

    #[test]
    fn falls_back_to_original_order_on_cyclic_dependency() {
        assert_eq!(sorted(vec![table("t1", &["t2"]), table("t2", &["t1"])]), ["t1", "t2"]);
    }

    #[test]
    fn ignores_fk_references_to_tables_not_in_the_selected_set() {
        assert_eq!(sorted(vec![table("t1", &[]), table("t2", &["t3"])]), ["t1", "t2"]);
    }

    #[test]
    fn handles_table_with_multiple_fks_where_only_some_target_selected_tables() {
        assert_eq!(sorted(vec![table("t1", &[]), table("t3", &["t1", "t4"])]), ["t3", "t1"]);
    }

    #[test]
    fn handles_complex_dag_with_multiple_branches() {
        let result = sorted(vec![table("t1", &[]), table("t2", &["t1"]), table("t3", &["t1"]), table("t4", &["t2"])]);
        let at = |name: &str| result.iter().position(|n| n == name).unwrap();
        assert_eq!(result.last().map(String::as_str), Some("t1"));
        assert!(at("t4") < at("t2"));
        assert!(at("t2") < at("t1"));
        assert!(at("t3") < at("t1"));
    }
}
