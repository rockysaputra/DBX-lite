//! The MongoDB document-store provider text (`lib/app/documentStoreProvider.ts` `mongoDocumentProvider`,
//! "DSP:100-123"): the input labels, the documents label, the operation preview and the sort input a
//! column header writes. The other stores are cut.

use serde_json::{Map, Value};

use super::values::{format_shell_literal, js_trim};
use crate::grid::sort::SortDir;
use crate::widgets::json_editor::source::parse_json_lossless;

pub const FILTER_INPUT_LABEL: &str = "find";
pub const SORT_INPUT_LABEL: &str = "sort";

/// `documentsLabel`: `"≈"` before the count when the total is an estimate, then `t("mongo.documents", {count})`.
pub fn documents_label(total: u64, total_is_exact: bool, t: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
    let count = total.to_string();
    format!("{}{}", if total_is_exact { "" } else { "≈" }, t("mongo.documents", &[("count", &count)]))
}

/// `mongoShellPreviewLiteral`: the JSON as a shell literal, or the trimmed text when it is not JSON.
pub fn mongo_shell_preview_literal(json: &str) -> String {
    let trimmed = js_trim(json);
    if trimmed.is_empty() {
        return "{}".into();
    }
    match parse_json_lossless(trimmed) {
        Ok(value) => format_shell_literal(&value),
        Err(_) => trimmed.to_string(),
    }
}

/// `queryPreview`: `db.getCollection("c").find(..).sort(..).skip(n).limit(n)`.
pub fn query_preview(
    collection: &str,
    filter_json: Option<&str>,
    sort_json: Option<&str>,
    skip: u64,
    limit: usize,
) -> String {
    let collection_ref = format!("db.getCollection({})", serde_json::to_string(collection).unwrap_or_default());
    let filter = filter_json.filter(|json| !json.is_empty()).unwrap_or("{}");
    let mut preview = format!("{collection_ref}.find({})", mongo_shell_preview_literal(filter));
    if let Some(sort) = sort_json.filter(|json| !json.trim().is_empty()) {
        preview.push_str(&format!(".sort({})", mongo_shell_preview_literal(sort)));
    }
    preview.push_str(&format!(".skip({skip}).limit({limit})"));
    preview
}

/// `sortInputForColumn`: `{"col":1}` or `{"col":-1}`, empty without a direction.
pub fn sort_input_for_column(column: &str, direction: Option<SortDir>) -> String {
    let Some(direction) = direction else { return String::new() };
    let mut map = Map::new();
    map.insert(column.to_string(), Value::from(if direction == SortDir::Asc { 1 } else { -1 }));
    serde_json::to_string(&map).unwrap_or_default()
}
