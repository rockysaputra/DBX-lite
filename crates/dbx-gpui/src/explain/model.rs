//! The explain plan data model (`explainPlan.ts:6-25`) and the detail-entry split the Tree, Summary
//! and diagram popovers share (`ExplainPlanDiagram.vue:107-121` = `ExplainPlanNodeTree.vue:17-35`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::grid::edit::coercion::js_trim;

/// `ExplainPlanNode` (EP:6-17). Optional fields are `undefined` in JS; an empty string stays
/// `Some("")` (the parsers keep what `stringValue` returned).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplainPlanNode {
    pub id: String,
    pub title: String,
    pub node_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<String>,
    pub details: Vec<String>,
    pub children: Vec<ExplainPlanNode>,
}

/// The Lite subset of `ExplainPlanDatabaseType` (EP:19; owner Q2 skips dameng, questdb and doris).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExplainDbType {
    Mysql,
    Postgres,
    Oracle,
    Sqlserver,
}

impl ExplainDbType {
    /// `plan.databaseType.toUpperCase()` (EPV:81).
    pub fn upper_label(self) -> &'static str {
        match self {
            Self::Mysql => "MYSQL",
            Self::Postgres => "POSTGRES",
            Self::Oracle => "ORACLE",
            Self::Sqlserver => "SQLSERVER",
        }
    }

    /// The explain type of an effective database type; `None` for every other type (including the
    /// skipped dameng, questdb and doris, which the run refuses as `unsupported`).
    pub fn from_effective(db_type: &str) -> Option<Self> {
        match db_type {
            "mysql" => Some(Self::Mysql),
            "postgres" => Some(Self::Postgres),
            "oracle" => Some(Self::Oracle),
            "sqlserver" => Some(Self::Sqlserver),
            _ => None,
        }
    }
}

/// `ParsedExplainPlan` (EP:21-25). `raw`: JSON for PG/MySQL (`Value::String` when the cell was not
/// JSON, `Value::Null` when there was no cell); the text (Oracle); the XML (SQL Server).
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedExplainPlan {
    pub db_type: ExplainDbType,
    pub raw: Value,
    pub nodes: Vec<ExplainPlanNode>,
}

impl ParsedExplainPlan {
    /// The Raw tab's text (EPV:47-53): "" for a falsy `raw`, a string as is, other JSON through
    /// `JSON.stringify(raw, null, 2)`.
    pub fn raw_content(&self) -> String {
        let falsy = match &self.raw {
            Value::Null | Value::Bool(false) => true,
            Value::Number(number) => number.as_f64().is_none_or(|n| n == 0.0 || n.is_nan()),
            Value::String(text) => text.is_empty(),
            _ => false,
        };
        match &self.raw {
            _ if falsy => String::new(),
            Value::String(text) => text.clone(),
            other => crate::explain::js::json_stringify_pretty(other),
        }
    }
}

/// R3: effective types the explain run refuses as `unsupported` before any backend call.
pub const SKIPPED_EXPLAIN_TYPES: [&str; 3] = ["dameng", "questdb", "doris"];

/// One "Label: value" detail line (EPD:112-121 = EPT:22-35).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailEntry {
    pub label: Option<String>,
    pub value: String,
}

/// Splits each detail at its first ':' (label and value trimmed), drops entries with neither.
pub fn detail_entries(details: &[String]) -> Vec<DetailEntry> {
    details
        .iter()
        .map(|detail| match detail.find(':') {
            None => DetailEntry { label: None, value: js_trim(detail).to_string() },
            Some(at) => {
                let label = js_trim(&detail[..at]);
                DetailEntry {
                    label: (!label.is_empty()).then(|| label.to_string()),
                    value: js_trim(&detail[at + 1..]).to_string(),
                }
            }
        })
        .filter(|entry| entry.label.is_some() || !entry.value.is_empty())
        .collect()
}
