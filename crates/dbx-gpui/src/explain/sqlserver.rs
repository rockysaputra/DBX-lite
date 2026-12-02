//! SQL Server ShowPlan XML parser (`parseSqlServerExplain`, `explainPlan.ts:384-580`). Elements are
//! matched on their local name, so the ShowPlan namespace never matters.

use dbx_core::query::ExecuteMultiResult;
use dbx_core::types::QueryResult;
use roxmltree::{Document, Node};
use serde_json::Value;

use crate::explain::js::{js_string, to_fixed};
use crate::explain::model::{ExplainDbType, ExplainPlanNode, ParsedExplainPlan};
use crate::grid::edit::coercion::{js_number, js_number_string, js_trim};

const NO_SHOWPLAN: &str = "SQL Server did not return ShowPlan XML";

/// `sqlServerExplainResult`'s answer (EP:384-390).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SqlServerExplainOutcome {
    /// Index into the `results` slice of the result that carries the ShowPlan XML.
    Plan(usize),
    Error(String),
}

/// EP:384-390. A result flagged `execution_error` with rows is the failed statement and wins over any
/// plan; a successful result that merely has a column named `Error` is not. `ExecuteMultiResult`
/// carries the flag, so Task 5 passes the `execute_multi` results as they come back.
pub fn sql_server_explain_result(results: &[ExecuteMultiResult]) -> SqlServerExplainOutcome {
    if let Some(failed) = results.iter().find(|r| r.execution_error && !r.result.rows.is_empty()) {
        // `String(rows[0]?.[0] ?? "")`: a null or missing cell is "", not "null".
        let message = match failed.result.rows[0].first() {
            None | Some(Value::Null) => String::new(),
            Some(cell) => js_string(cell),
        };
        return SqlServerExplainOutcome::Error(message);
    }
    match results.iter().position(|r| first_showplan_xml(&r.result).is_some()) {
        Some(at) => SqlServerExplainOutcome::Plan(at),
        None => SqlServerExplainOutcome::Error(NO_SHOWPLAN.to_string()),
    }
}

/// `firstSqlServerShowplanXml` (EP:432-439): the first string cell containing `<ShowPlanXML`.
pub fn first_showplan_xml(result: &QueryResult) -> Option<&str> {
    result.rows.iter().flatten().find_map(|cell| cell.as_str().filter(|text| text.contains("<ShowPlanXML")))
}

/// EP:392-430, with Vue's messages.
pub fn parse_sql_server_explain(result: &QueryResult) -> Result<ParsedExplainPlan, String> {
    let raw = first_showplan_xml(result).ok_or_else(|| NO_SHOWPLAN.to_string())?;
    let document = Document::parse(raw).map_err(|_| "Invalid SQL Server ShowPlan XML".to_string())?;
    if document.root_element().tag_name().name() != "ShowPlanXML" {
        return Err("Invalid SQL Server ShowPlan XML root element".into());
    }
    let rel_ops: Vec<Node> = document.descendants().filter(|node| is_named(*node, "RelOp")).collect();
    if rel_ops.is_empty() {
        return Err("SQL Server ShowPlan XML contains no RelOp nodes".into());
    }
    let roots: Vec<Node> =
        rel_ops.into_iter().filter(|node| !node.ancestors().skip(1).any(|a| is_named(a, "RelOp"))).collect();
    if roots.is_empty() {
        return Err("SQL Server ShowPlan XML contains no root RelOp node".into());
    }
    Ok(ParsedExplainPlan {
        db_type: ExplainDbType::Sqlserver,
        raw: Value::String(raw.to_string()),
        nodes: roots.into_iter().map(parse_rel_op).collect(),
    })
}

fn is_named(node: Node, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

/// `getAttribute(name)`: a missing attribute reads as "" (Vue only ever tests it for truthiness).
fn attr<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    node.attribute(name).unwrap_or("")
}

/// `element.getAttribute(name) || undefined`.
fn attr_opt(node: Node, name: &str) -> Option<String> {
    Some(attr(node, name)).filter(|value| !value.is_empty()).map(str::to_string)
}

/// `planRegionElements` (EP:544-558): descendants named `local_name` without crossing into a nested
/// `RelOp`; with `"RelOp"` it returns the direct child operators instead.
fn plan_region<'a, 'i>(root: Node<'a, 'i>, local_name: &str) -> Vec<Node<'a, 'i>> {
    fn visit<'a, 'i>(element: Node<'a, 'i>, local_name: &str, matches: &mut Vec<Node<'a, 'i>>) {
        for child in element.children().filter(|node| node.is_element()) {
            if child.tag_name().name() == "RelOp" {
                if local_name == "RelOp" {
                    matches.push(child);
                }
                continue;
            }
            if child.tag_name().name() == local_name {
                matches.push(child);
            }
            visit(child, local_name, matches);
        }
    }
    let mut matches = Vec::new();
    visit(root, local_name, &mut matches);
    matches
}

/// `sqlServerIdentifier` (EP:577): `[a]]b]` becomes `a]b`; "" and missing are `None`.
fn identifier(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    if value.starts_with('[') && value.ends_with(']') {
        // `slice(1, -1)` of "[" or "[]" is "".
        let inner = value.get(1..value.len().saturating_sub(1)).filter(|_| value.len() >= 2).unwrap_or("");
        return Some(inner.replace("]]", "]"));
    }
    Some(value.to_string())
}

fn parse_rel_op(element: Node) -> ExplainPlanNode {
    let physical = attr(element, "PhysicalOp");
    let logical = attr(element, "LogicalOp");
    let node_type = if !physical.is_empty() {
        physical
    } else if !logical.is_empty() {
        logical
    } else {
        "Plan"
    };
    let object = plan_region(element, "Object").into_iter().next();
    let object_attr = |name: &str| object.and_then(|o| identifier(attr(o, name)));
    let schema = object_attr("Schema");
    let table = object_attr("Table");
    let relation = table.filter(|table| !table.is_empty()).map(|table| {
        [schema.clone().unwrap_or_default(), table]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(".")
    });
    let index = object_attr("Index");

    let mut expressions: Vec<String> = Vec::new();
    for operator in plan_region(element, "ScalarOperator") {
        let value = js_trim(attr(operator, "ScalarString"));
        if !value.is_empty() && !expressions.iter().any(|seen| seen == value) {
            expressions.push(value.to_string());
        }
    }

    let mut details: Vec<String> = Vec::new();
    if !logical.is_empty() && logical != node_type {
        details.push(format!("Logical: {logical}"));
    }
    for (name, label) in [
        ("EstimatedRowsRead", "Estimated Rows Read"),
        ("EstimateIO", "Estimated I/O"),
        ("EstimateCPU", "Estimated CPU"),
    ] {
        if let Some(value) = attr_opt(element, name) {
            details.push(format!("{label}: {value}"));
        }
    }
    details.extend(expressions.iter().take(3).map(|expression| format!("Expression: {expression}")));
    details.extend(runtime_details(runtime_counters(element)));

    ExplainPlanNode {
        id: attr_opt(element, "NodeId").unwrap_or_else(|| "0".into()),
        title: match &relation {
            Some(relation) => format!("{node_type} on {relation}"),
            None => node_type.to_string(),
        },
        node_type: node_type.to_string(),
        relation,
        index,
        cost: attr_opt(element, "EstimatedTotalSubtreeCost"),
        rows: attr_opt(element, "EstimateRows"),
        width: attr_opt(element, "AvgRowSize"),
        details,
        children: plan_region(element, "RelOp").into_iter().map(parse_rel_op).collect(),
    }
}

struct RuntimeCounters {
    rows: f64,
    executions: f64,
    threads: usize,
    /// Set only when the operator was genuinely invoked more than once per thread.
    rows_per_execution: Option<f64>,
    elapsed_ms: Option<f64>,
    cpu_ms: Option<f64>,
}

/// `xmlNumberAttribute` (EP:537): blank or non-finite is `None`.
fn number_attribute(node: Node, name: &str) -> Option<f64> {
    let raw = attr(node, name);
    if js_trim(raw).is_empty() {
        return None;
    }
    Some(js_number(raw)).filter(|value| value.is_finite())
}

/// `sqlServerRuntimeCounters` (EP:495-519): rows and executions are summed over the threads, elapsed is
/// the slowest thread, CPU is summed. An estimated plan has no per-thread counters.
fn runtime_counters(element: Node) -> Option<RuntimeCounters> {
    let per_thread = plan_region(element, "RunTimeCountersPerThread");
    if per_thread.is_empty() {
        return None;
    }
    let mut counters = RuntimeCounters {
        rows: 0.0,
        executions: 0.0,
        threads: per_thread.len(),
        rows_per_execution: None,
        elapsed_ms: None,
        cpu_ms: None,
    };
    let mut active_threads = 0usize;
    for thread in per_thread {
        let executions = number_attribute(thread, "ActualExecutions").unwrap_or(0.0);
        counters.rows += number_attribute(thread, "ActualRows").unwrap_or(0.0);
        counters.executions += executions;
        if executions > 0.0 {
            active_threads += 1;
        }
        if let Some(elapsed) = number_attribute(thread, "ActualElapsedms") {
            counters.elapsed_ms = Some(counters.elapsed_ms.unwrap_or(0.0).max(elapsed));
        }
        if let Some(cpu) = number_attribute(thread, "ActualCPUms") {
            counters.cpu_ms = Some(counters.cpu_ms.unwrap_or(0.0) + cpu);
        }
    }
    // A parallel operator reports one execution per worker thread, still one logical execution.
    let divisor = if active_threads > 0 { active_threads } else { counters.threads };
    if counters.executions / divisor as f64 > 1.0 {
        counters.rows_per_execution = Some(counters.rows / counters.executions);
    }
    Some(counters)
}

/// `formatPlanMetric` (EP:533): `String(Number(value.toFixed(2)))`.
fn format_plan_metric(value: f64) -> String {
    let magnitude = to_fixed(value.abs(), 2);
    let signed = if value < 0.0 { format!("-{magnitude}") } else { magnitude };
    js_number_string(signed.parse::<f64>().unwrap_or(f64::NAN))
}

/// `sqlServerRuntimeDetails` (EP:521-531).
fn runtime_details(counters: Option<RuntimeCounters>) -> Vec<String> {
    let Some(counters) = counters else {
        return Vec::new();
    };
    let mut details = vec![format!("Actual Rows: {}", js_number_string(counters.rows))];
    if counters.threads > 1 {
        details.push(format!("Actual Threads: {}", counters.threads));
    }
    if counters.executions > 1.0 {
        details.push(format!("Actual Executions: {}", js_number_string(counters.executions)));
    }
    if let Some(per_execution) = counters.rows_per_execution {
        details.push(format!("Actual Rows Per Execution: {}", format_plan_metric(per_execution)));
    }
    if let Some(elapsed) = counters.elapsed_ms {
        details.push(format!("Actual Time: {} ms", format_plan_metric(elapsed)));
    }
    if let Some(cpu) = counters.cpu_ms {
        details.push(format!("Actual CPU: {} ms", format_plan_metric(cpu)));
    }
    details
}
