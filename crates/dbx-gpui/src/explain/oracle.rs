//! Oracle `DBMS_XPLAN` text parser (`parseOracleExplainText`, `explainPlan.ts:153-269`).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::explain::model::{ExplainDbType, ExplainPlanNode, ParsedExplainPlan};
use crate::grid::edit::coercion::js_trim;

static HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\|\s*id\s*\|").unwrap());
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]+").unwrap());
static INDEX_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bINDEX\b").unwrap());
static TABLE_ACCESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bTABLE ACCESS\b").unwrap());
static NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^note\b").unwrap());
static PREDICATE_ENTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]+)\s*-\s*(.+)$").unwrap());
static PREDICATE_KIND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:access|filter|storage)\s*\(").unwrap());
static WHITESPACE_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// `splitOraclePlanColumns` (EP:233): the cells between the outer pipes, or none.
fn split_columns(line: &str) -> Vec<&str> {
    let columns: Vec<&str> = line.split('|').collect();
    if columns.len() >= 3 {
        columns[1..columns.len() - 1].to_vec()
    } else {
        Vec::new()
    }
}

/// `cellValue` (EP:238): the trimmed cell, `None` for a missing column or an empty cell.
fn cell_value(cells: &[&str], index: Option<usize>) -> Option<String> {
    let value = js_trim(cells.get(index?)?);
    (!value.is_empty()).then(|| value.to_string())
}

/// `oraclePredicateDetails` (EP:244): predicate lines per plan id; continuation lines are appended
/// to the last entry, `access(`/`filter(`/`storage(` lines start a new one.
fn predicate_details(lines: &[&str]) -> HashMap<String, Vec<String>> {
    let mut predicates: HashMap<String, Vec<String>> = HashMap::new();
    let Some(start) = lines.iter().position(|line| js_trim(line).to_lowercase().starts_with("predicate information"))
    else {
        return predicates;
    };
    let mut current_id = String::new();
    for raw_line in &lines[start + 1..] {
        let line = js_trim(raw_line);
        if line.is_empty() || line.bytes().all(|b| b == b'-') {
            continue;
        }
        if NOTE.is_match(line) {
            break;
        }
        if let Some(entry) = PREDICATE_ENTRY.captures(line) {
            current_id = entry[1].to_string();
            predicates.insert(current_id.clone(), vec![entry[2].to_string()]);
        } else if !current_id.is_empty() {
            let Some(details) = predicates.get_mut(&current_id).filter(|details| !details.is_empty()) else {
                continue;
            };
            if PREDICATE_KIND.is_match(line) {
                details.push(line.to_string());
            } else if let Some(last) = details.last_mut() {
                *last = format!("{last} {line}");
            }
        }
    }
    predicates
}

struct Row {
    id: String,
    depth: usize,
    operation: String,
    name: Option<String>,
    rows: Option<String>,
    cost: Option<String>,
    bytes: Option<String>,
    time: Option<String>,
}

/// EP:153-231; `raw` is the plan text. Without an `Id ... Operation` header the plan has no nodes.
pub fn parse_oracle_explain_text(plan_text: &str) -> ParsedExplainPlan {
    let raw = Value::String(plan_text.to_string());
    let plan = |nodes| ParsedExplainPlan { db_type: ExplainDbType::Oracle, raw: raw.clone(), nodes };
    let lines: Vec<&str> = plan_text.split('\n').collect();
    let Some(header_index) = lines.iter().position(|line| HEADER.is_match(line) && line.contains("Operation")) else {
        return plan(Vec::new());
    };

    let headers: Vec<String> = split_columns(lines[header_index])
        .iter()
        .map(|header| WHITESPACE_RUN.replace_all(&js_trim(header).to_lowercase(), " ").into_owned())
        .collect();
    let column_index =
        |name: &str| headers.iter().position(|header| header == name || header.starts_with(&format!("{name} ")));
    let (id_index, operation_index) = (column_index("id"), column_index("operation"));
    let (name_index, rows_index) = (column_index("name"), column_index("rows"));
    let (bytes_index, cost_index, time_index) = (column_index("bytes"), column_index("cost"), column_index("time"));
    let predicates = predicate_details(&lines);

    let mut parsed: Vec<Row> = Vec::new();
    let mut base_indent: Option<usize> = None;
    for line in &lines[header_index + 1..] {
        if !line.starts_with('|') {
            continue;
        }
        let cells = split_columns(line);
        let id = id_index.and_then(|i| cells.get(i)).and_then(|cell| DIGITS.find(cell));
        let operation_cell = operation_index.and_then(|i| cells.get(i)).copied();
        let (Some(id), Some(operation_cell)) = (id, operation_cell) else {
            continue;
        };
        let operation = js_trim(operation_cell);
        if operation.is_empty() {
            continue;
        }
        // `search(/\S/)`: the number of leading whitespace characters.
        let offset = operation.as_ptr() as usize - operation_cell.as_ptr() as usize;
        let indent = operation_cell[..offset].chars().count();
        let base = *base_indent.get_or_insert(indent);
        parsed.push(Row {
            id: id.as_str().to_string(),
            depth: indent.saturating_sub(base),
            operation: operation.to_string(),
            name: cell_value(&cells, name_index),
            rows: cell_value(&cells, rows_index),
            cost: cell_value(&cells, cost_index),
            bytes: cell_value(&cells, bytes_index),
            time: cell_value(&cells, time_index),
        });
    }

    // Arena of nodes, linked by index; the stack mirrors Vue's `parents` array, holes included.
    let mut arena: Vec<(ExplainPlanNode, Vec<usize>)> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut parents: Vec<Option<usize>> = Vec::new();
    for row in parsed {
        let is_index = INDEX_WORD.is_match(&row.operation) && !TABLE_ACCESS.is_match(&row.operation);
        let relation = row.name.clone().filter(|_| !is_index);
        let index = row.name.clone().filter(|_| is_index);
        let mut details: Vec<String> = Vec::new();
        details.extend(row.bytes.as_ref().map(|bytes| format!("Bytes: {bytes}")));
        details.extend(row.time.as_ref().map(|time| format!("Time: {time}")));
        details
            .extend(predicates.get(&row.id).into_iter().flatten().map(|predicate| format!("Predicate: {predicate}")));
        let node = ExplainPlanNode {
            id: row.id,
            title: match &row.name {
                Some(name) => format!("{} on {name}", row.operation),
                None => row.operation.clone(),
            },
            node_type: row.operation,
            relation,
            index,
            cost: row.cost,
            rows: row.rows,
            width: None,
            details,
            children: Vec::new(),
        };

        let at = arena.len();
        arena.push((node, Vec::new()));
        parents.truncate(row.depth);
        let parent = if row.depth > 0 { parents.get(row.depth - 1).copied().flatten() } else { None };
        match parent {
            Some(parent) => arena[parent].1.push(at),
            None => roots.push(at),
        }
        parents.resize(row.depth, None);
        parents.push(Some(at));
    }

    fn build(arena: &mut [(ExplainPlanNode, Vec<usize>)], at: usize) -> ExplainPlanNode {
        let children = std::mem::take(&mut arena[at].1);
        let mut node = std::mem::take(&mut arena[at].0);
        node.children = children.into_iter().map(|child| build(arena, child)).collect();
        node
    }
    plan(roots.into_iter().map(|root| build(&mut arena, root)).collect())
}
