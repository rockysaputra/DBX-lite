//! The PostgreSQL and MySQL JSON explain parsers (`explainPlan.ts:39-52`, `:582-589`, `:729-858`)
//! and `flattenExplainPlanNodes` (`:374-382`). JS truthiness is copied: `[startup, total].every(Boolean)`
//! is "both present" (a `"0"` string is truthy), `a || b` skips an empty string.

use dbx_core::types::QueryResult;
use serde_json::{Map, Value};

use crate::explain::js::{js_string, number_like, string_value};
use crate::explain::model::{ExplainDbType, ExplainPlanNode, ParsedExplainPlan};
use crate::grid::edit::coercion::js_number;

/// `parseExplainCell` (EP:582-589): a string cell is parsed as JSON, and stays a string when it is not.
pub fn parse_explain_cell(v: &Value) -> Value {
    match v {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| v.clone()),
        other => other.clone(),
    }
}

/// `parseExplainResult` (EP:39-52) for Postgres and Mysql: the first cell of the first row
/// (`Null` when absent). Oracle and SQL Server have their own parsers (Task 3): no nodes here.
pub fn parse_json_explain(db: ExplainDbType, result: &QueryResult) -> ParsedExplainPlan {
    let raw = result.rows.first().and_then(|row| row.first()).map_or(Value::Null, parse_explain_cell);
    let nodes = match db {
        ExplainDbType::Postgres => parse_postgres_explain(&raw),
        ExplainDbType::Mysql => parse_mysql_explain(&raw),
        ExplainDbType::Oracle | ExplainDbType::Sqlserver => Vec::new(),
    };
    ParsedExplainPlan { db_type: db, raw, nodes }
}

fn object_value(v: &Value) -> Option<&Map<String, Value>> {
    v.as_object()
}

fn field<'a>(map: &'a Map<String, Value>, key: &str) -> &'a Value {
    map.get(key).unwrap_or(&Value::Null)
}

fn text(map: &Map<String, Value>, key: &str) -> Option<String> {
    string_value(field(map, key))
}

fn number(map: &Map<String, Value>, key: &str) -> Option<String> {
    number_like(field(map, key))
}

/// JS `a || b` over optional strings: `a` unless it is missing or empty.
fn or_js(a: Option<String>, b: Option<String>) -> Option<String> {
    if a.as_deref().is_some_and(|s| !s.is_empty()) {
        a
    } else {
        b
    }
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|s| !s.is_empty())
}

// ── PostgreSQL ───────────────────────────────────────────────────────────────

/// `parsePostgresExplain` (EP:729-749): one tree per array item, ids by the item's index.
pub fn parse_postgres_explain(raw: &Value) -> Vec<ExplainPlanNode> {
    let items: Vec<&Value> = match raw {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    items
        .into_iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let root = object_value(item)?;
            let plan = root.get("Plan").and_then(object_value).unwrap_or(root);
            let mut node = parse_postgres_node(plan, &index.to_string());
            // EXPLAIN ANALYZE reports these next to "Plan", not inside it.
            if let Some(time) = number(root, "Planning Time") {
                node.details.push(format!("Planning Time: {time} ms"));
            }
            if let Some(time) = number(root, "Execution Time") {
                node.details.push(format!("Execution Time: {time} ms"));
            }
            Some(node)
        })
        .collect()
}

fn parse_postgres_node(plan: &Map<String, Value>, id: &str) -> ExplainPlanNode {
    let node_type = text(plan, "Node Type").filter(|s| !s.is_empty()).unwrap_or_else(|| "Plan".to_string());
    let relation = text(plan, "Relation Name");
    let index = text(plan, "Index Name");
    let startup_cost = number(plan, "Startup Cost");
    let total_cost = number(plan, "Total Cost");
    let rows = number(plan, "Plan Rows");
    let width = number(plan, "Plan Width");
    let filter = text(plan, "Filter");
    let join_type = text(plan, "Join Type");
    let sort_key = plan
        .get("Sort Key")
        .and_then(Value::as_array)
        .map(|keys| keys.iter().map(js_string).collect::<Vec<_>>().join(", "));
    // EXPLAIN ANALYZE only. Actual Rows is per loop, matching Plan Rows.
    let actual_rows = number(plan, "Actual Rows");
    let actual_loops = number(plan, "Actual Loops");
    let actual_startup_time = number(plan, "Actual Startup Time");
    let actual_total_time = number(plan, "Actual Total Time");

    let children = plan
        .get("Plans")
        .and_then(Value::as_array)
        .map(|plans| {
            plans
                .iter()
                .enumerate()
                .filter_map(|(child_index, child)| {
                    Some(parse_postgres_node(object_value(child)?, &format!("{id}.{child_index}")))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut details = Vec::new();
    if let Some(join_type) = non_empty(&join_type) {
        details.push(format!("Join: {join_type}"));
    }
    if let Some(filter) = non_empty(&filter) {
        details.push(format!("Filter: {filter}"));
    }
    if let Some(sort_key) = non_empty(&sort_key) {
        details.push(format!("Sort: {sort_key}"));
    }
    if let Some(actual_rows) = &actual_rows {
        details.push(format!("Actual Rows: {actual_rows}"));
    }
    if let Some(loops) = &actual_loops {
        if js_number(loops) > 1.0 {
            details.push(format!("Actual Loops: {loops}"));
        }
    }
    if let (Some(start), Some(total)) = (&actual_startup_time, &actual_total_time) {
        details.push(format!("Actual Time: {start}..{total} ms"));
    }

    ExplainPlanNode {
        id: id.to_string(),
        title: match non_empty(&relation) {
            Some(relation) => format!("{node_type} on {relation}"),
            None => node_type.clone(),
        },
        node_type,
        relation,
        index,
        cost: match (&startup_cost, &total_cost) {
            (Some(startup), Some(total)) => Some(format!("{startup}..{total}")),
            _ => total_cost,
        },
        rows,
        width,
        details,
        children,
    }
}

// ── MySQL ────────────────────────────────────────────────────────────────────

/// `parseMysqlExplain` (EP:795-800).
pub fn parse_mysql_explain(raw: &Value) -> Vec<ExplainPlanNode> {
    let Some(root) = object_value(raw) else { return Vec::new() };
    let block = root.get("query_block").and_then(object_value).unwrap_or(root);
    vec![parse_mysql_block(block, "0", "query_block")]
}

fn parse_mysql_block(block: &Map<String, Value>, id: &str, node_type: &str) -> ExplainPlanNode {
    let cost_info = block.get("cost_info").and_then(object_value);
    let mut children: Vec<ExplainPlanNode> = Vec::new();

    if let Some(table) = block.get("table").and_then(object_value) {
        children.push(parse_mysql_table(table, &format!("{id}.0")));
    }

    if let Some(Value::Array(nested_loop)) = block.get("nested_loop") {
        for item in nested_loop {
            let Some(item) = object_value(item) else { continue };
            if let Some(table) = item.get("table").and_then(object_value) {
                children.push(parse_mysql_table(table, &format!("{id}.{}", children.len())));
                continue;
            }
            children.push(parse_mysql_block(item, &format!("{id}.{}", children.len()), "operation"));
        }
    }

    for key in
        ["ordering_operation", "grouping_operation", "duplicates_removal", "union_result", "materialized_from_subquery"]
    {
        if let Some(child) = block.get(key).and_then(object_value) {
            children.push(parse_mysql_block(child, &format!("{id}.{}", children.len()), key));
        }
    }

    ExplainPlanNode {
        id: id.to_string(),
        title: node_type.to_string(),
        node_type: node_type.to_string(),
        cost: cost_info.and_then(|info| text(info, "query_cost")),
        rows: number(block, "select_id"),
        details: text(block, "message").into_iter().filter(|s| !s.is_empty()).collect(),
        children,
        ..ExplainPlanNode::default()
    }
}

fn parse_mysql_table(table: &Map<String, Value>, id: &str) -> ExplainPlanNode {
    let relation = text(table, "table_name");
    let access_type = text(table, "access_type").filter(|s| !s.is_empty()).unwrap_or_else(|| "table".to_string());
    let cost_info = table.get("cost_info").and_then(object_value);
    let rows = or_js(number(table, "rows_examined_per_scan"), number(table, "rows_produced_per_join"));
    let cost_text = |key: &str| cost_info.and_then(|info| text(info, key));
    let cost = or_js(or_js(cost_text("query_cost"), cost_text("read_cost")), cost_text("eval_cost"));

    let mut details = Vec::new();
    if let Some(condition) = text(table, "attached_condition").filter(|s| !s.is_empty()) {
        details.push(format!("Condition: {condition}"));
    }
    if let Some(columns) = table.get("used_columns").and_then(Value::as_array).filter(|c| !c.is_empty()) {
        details.push(format!("Columns: {}", columns.iter().map(js_string).collect::<Vec<_>>().join(", ")));
    }
    if table.get("using_index") == Some(&Value::Bool(true)) {
        details.push("Using index".to_string());
    }

    ExplainPlanNode {
        id: id.to_string(),
        title: match non_empty(&relation) {
            Some(relation) => format!("{access_type} on {relation}"),
            None => access_type.clone(),
        },
        node_type: access_type,
        relation,
        index: text(table, "key"),
        cost,
        rows,
        details,
        ..ExplainPlanNode::default()
    }
}

// ── Flatten ──────────────────────────────────────────────────────────────────

/// `flattenExplainPlanNodes` (EP:374-382): pre-order.
pub fn flatten_explain_plan_nodes(nodes: &[ExplainPlanNode]) -> Vec<&ExplainPlanNode> {
    let mut rows = Vec::new();
    fn visit<'a>(node: &'a ExplainPlanNode, rows: &mut Vec<&'a ExplainPlanNode>) {
        rows.push(node);
        node.children.iter().for_each(|child| visit(child, rows));
    }
    nodes.iter().for_each(|node| visit(node, &mut rows));
    rows
}

/// `flatRows` (EPV:37-45): pre-order with each node's depth.
pub fn flat_rows(nodes: &[ExplainPlanNode]) -> Vec<(&ExplainPlanNode, usize)> {
    let mut rows = Vec::new();
    fn visit<'a>(node: &'a ExplainPlanNode, depth: usize, rows: &mut Vec<(&'a ExplainPlanNode, usize)>) {
        rows.push((node, depth));
        node.children.iter().for_each(|child| visit(child, depth + 1, rows));
    }
    nodes.iter().for_each(|node| visit(node, 0, &mut rows));
    rows
}
