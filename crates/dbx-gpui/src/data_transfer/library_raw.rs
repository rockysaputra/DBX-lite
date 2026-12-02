//! The raw values a persisted task keeps beyond its typed form (end-fix (a)). Saved tasks are shared
//! with Tauri, whose `normalizeTask` keeps an unknown `content` or `targetTableNameCase` string, any
//! non-null `quoteTargetColumnNames`, a fractional `batchSize` and every object kind as it was read.
//! The typed config still normalizes them for the form; this keeps the original beside it so that a
//! rewrite of the library (a rename, a move, a duplicate) does not lose them.
//!
//! A raw value is written back only while the typed field still equals what the raw value normalizes
//! to. A field changed since the load is written as the typed value.

use dbx_core::transfer::{TransferContent, TransferTableNameCase};
use serde_json::{Map, Value};

use super::library::TransferTaskConfig;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConfigRaw {
    pub content: Option<Value>,
    pub target_table_name_case: Option<Value>,
    pub quote_target_column_names: Option<Value>,
    pub batch_size: Option<Value>,
    /// `objects` entries whose key is not a transfer object kind, with their string names.
    pub unknown_objects: Vec<(String, Vec<String>)>,
}

pub fn content_of(value: Option<&str>) -> TransferContent {
    match value {
        Some("structureOnly") => TransferContent::StructureOnly,
        Some("dataOnly") => TransferContent::DataOnly,
        _ => TransferContent::StructureAndData,
    }
}

pub fn name_case_of(value: Option<&str>) -> TransferTableNameCase {
    match value {
        Some("lower") => TransferTableNameCase::Lower,
        Some("upper") => TransferTableNameCase::Upper,
        _ => TransferTableNameCase::Preserve,
    }
}

pub fn quote_of(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(true)
}

pub fn batch_of(value: Option<&Value>) -> usize {
    value.and_then(Value::as_f64).filter(|size| *size > 0.0).map_or(1000, |size| (size as usize).max(1))
}

fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

/// What `config` holds beyond its typed normalization.
pub fn capture(config: &Map<String, Value>) -> ConfigRaw {
    let mut raw = ConfigRaw::default();
    let content = present(config.get("content"));
    if content.is_some_and(|value| !matches!(value.as_str(), Some("structureAndData" | "structureOnly" | "dataOnly"))) {
        raw.content = content.cloned();
    }
    let case = present(config.get("targetTableNameCase"));
    if case.is_some_and(|value| !matches!(value.as_str(), Some("preserve" | "lower" | "upper"))) {
        raw.target_table_name_case = case.cloned();
    }
    let quote = present(config.get("quoteTargetColumnNames"));
    if quote.is_some_and(|value| !value.is_boolean()) {
        raw.quote_target_column_names = quote.cloned();
    }
    let batch = config.get("batchSize");
    if batch.and_then(Value::as_f64).is_some_and(|size| size > 0.0 && size != batch_of(batch) as f64) {
        raw.batch_size = batch.cloned();
    }
    if let Some(Value::Object(objects)) = config.get("objects") {
        for (key, names) in objects {
            if super::library::parse_kind(key).is_none() {
                if let Value::Array(items) = names {
                    let names = items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect();
                    raw.unknown_objects.push((key.clone(), names));
                }
            }
        }
    }
    raw
}

/// `config` as persisted: the typed JSON with the still-valid raw values put back.
pub fn config_to_json(config: &TransferTaskConfig) -> Value {
    let mut value = serde_json::to_value(config).unwrap_or(Value::Null);
    let Value::Object(map) = &mut value else { return value };
    let raw = &config.raw;
    if let Some(original) = raw.content.as_ref().filter(|original| content_of(original.as_str()) == config.content) {
        map.insert("content".into(), original.clone());
    }
    if let Some(original) = raw
        .target_table_name_case
        .as_ref()
        .filter(|original| name_case_of(original.as_str()) == config.target_table_name_case)
    {
        map.insert("targetTableNameCase".into(), original.clone());
    }
    if let Some(original) = raw
        .quote_target_column_names
        .as_ref()
        .filter(|original| quote_of(Some(original)) == config.quote_target_column_names)
    {
        map.insert("quoteTargetColumnNames".into(), original.clone());
    }
    if let Some(original) = raw.batch_size.as_ref().filter(|original| batch_of(Some(original)) == config.batch_size) {
        map.insert("batchSize".into(), original.clone());
    }
    if let Some(Value::Object(objects)) = map.get_mut("objects") {
        for (kind, names) in &raw.unknown_objects {
            objects.insert(kind.clone(), serde_json::json!(names));
        }
    }
    value
}
