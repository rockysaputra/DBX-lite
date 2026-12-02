//! "Export all" of a Mongo collection (P5.5 Task 8): `exportAllDocumentStoreDocuments` (`DocumentBrowser.vue:609-684`,
//! Mongo branch) as a [`FullResultSource`] and `mongoDocumentsToQueryResult` (`mongoShellCommand.ts:770-798`).
//!
//! The fetch runs on `services::runtime()` (the grid spawns it there and never drops the future; Vue gives this fetch no
//! cancel handler, so the token is never set): it loops `find`
//! with `skip = rows so far`, reports progress through the callback, checks the cancel token between pages and builds
//! one [`CompactResult`] at the end (the pages are never held as grid rows). Logs carry ids and counts only.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbx_app::documents::FindRequest;
use futures::future::BoxFuture;
use serde_json::Value;

use super::load::DocumentBackend;
use super::query_input::{current_document_filter_json, current_document_sort_json};
use super::values::{document_id_for_grid, grid_column_types};
use crate::grid::export::{ExportCancel, ExportSettings, FullResult, FullResultProgress, FullResultSource};
use crate::grid::{CompactResult, CompactRows};
use crate::query::executor::Executor;
use std::sync::atomic::Ordering;

/// What the browser tells an export at the moment the user clicks: the filter and sort text, and the grid's columns
/// (an empty collection exports its header, `DB:670`).
#[derive(Clone, Default)]
pub struct ExportInputs {
    pub filter: String,
    pub sort: String,
    pub columns: Vec<String>,
}

/// Printed as lengths only: the texts are the user's filter and sort.
impl std::fmt::Debug for ExportInputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportInputs")
            .field("filter_len", &self.filter.len())
            .field("sort_len", &self.sort.len())
            .field("columns", &self.columns.len())
            .finish()
    }
}

/// The browser's current inputs, shared with the export (written on the foreground, read when a fetch starts).
pub type SharedExportInputs = Arc<Mutex<ExportInputs>>;

/// `exportAllDocumentStoreDocuments` for MongoDB. The identity is fixed; the filter and sort are read from
/// `inputs` when the fetch starts; the batch size and the row limit come with the export settings.
pub struct MongoFullExport {
    backend: Arc<dyn DocumentBackend>,
    connection_id: String,
    database: String,
    collection: String,
    inputs: SharedExportInputs,
}

impl MongoFullExport {
    pub fn new(
        backend: Arc<dyn DocumentBackend>,
        connection_id: String,
        database: String,
        collection: String,
        inputs: SharedExportInputs,
    ) -> Self {
        Self { backend, connection_id, database, collection, inputs }
    }
}

impl FullResultSource for MongoFullExport {
    fn fetch(
        &self,
        settings: ExportSettings,
        progress: FullResultProgress,
        cancel: ExportCancel,
    ) -> BoxFuture<'static, Result<Option<FullResult>, String>> {
        let backend = self.backend.clone();
        let (connection_id, database, collection) =
            (self.connection_id.clone(), self.database.clone(), self.collection.clone());
        let inputs = self.inputs.lock().map(|inputs| inputs.clone()).unwrap_or_default();
        Box::pin(async move {
            // `currentDocumentFilter()` / `currentDocumentSortJson(sortInput)` (`DB:615-616`): text that does not
            // parse fails the export before any request.
            let filter = current_document_filter_json(&inputs.filter)?;
            let sort = current_document_sort_json(&inputs.sort)?;
            // `Math.max(1, Math.trunc(exportBatchSize))`, the limit only when the setting is on (`DB:620-621`).
            let batch_size = settings.batch_size.max(1);
            let row_limit = settings.row_limit.unwrap_or(usize::MAX);
            let execution_id = Executor::execution_id();
            let started = Instant::now();
            log::debug!("[mongo][export:start] connection={connection_id} execution={execution_id} batch={batch_size}");

            let mut documents: Vec<Value> = Vec::new();
            // `exportedCopyDocuments`: dropped for good when one page's extended copies do not line up.
            let mut copies: Option<Vec<Value>> = Some(Vec::new());
            let mut total: Option<u64> = None;
            while documents.len() < row_limit {
                if cancel.load(Ordering::SeqCst) {
                    return Ok(None);
                }
                let limit = batch_size.min(row_limit - documents.len());
                let request = FindRequest {
                    connection_id: connection_id.clone(),
                    database: database.clone(),
                    collection: collection.clone(),
                    skip: documents.len() as u64,
                    limit: limit as i64,
                    filter: filter.clone(),
                    projection: None,
                    sort: sort.clone(),
                    collation: None,
                    cursor: None,
                    cursor_pagination: false,
                    execution_id: Some(execution_id.clone()),
                };
                let page = backend.find(request).await.inspect_err(|_| {
                    log::debug!("[mongo][export:failed] connection={connection_id} execution={execution_id}");
                })?;
                let mut page_documents = page.documents;
                let returned = page_documents.len();
                page_documents.truncate(limit);
                let kept = page_documents.len();
                if let Some(all) = copies.as_mut() {
                    // `result.extended_documents?.length === result.documents.length` (`DB:644`).
                    match page.extended_documents {
                        Some(mut extended) if extended.len() == returned => {
                            extended.truncate(kept);
                            all.extend(extended);
                        }
                        _ => copies = None,
                    }
                }
                documents.extend(page_documents);
                if page.total_is_exact {
                    total = Some((page.total).min(row_limit as u64));
                }
                progress(documents.len() as u64, total);
                let reached_exact_total = page.total_is_exact && documents.len() as u64 >= page.total;
                if kept == 0 || kept < limit || reached_exact_total {
                    break;
                }
            }
            if cancel.load(Ordering::SeqCst) {
                return Ok(None);
            }
            let elapsed_ms = started.elapsed().as_millis();
            let mut result = documents_to_export_result(&documents, elapsed_ms);
            if result.columns.is_empty() {
                result.column_types = grid_column_types(&[], &inputs.columns);
                result.columns = inputs.columns.clone();
            }
            result.affected_rows = documents.len() as u64;
            result.truncated = total.is_some_and(|total| total > documents.len() as u64);
            log::debug!(
                "[mongo][export:fetched] connection={connection_id} execution={execution_id} rows={} elapsed_ms={elapsed_ms}",
                documents.len()
            );
            let copies = copies.filter(|copies| copies.len() == documents.len()).map(Arc::new);
            Ok(Some(FullResult { result: Arc::new(result), documents: copies }))
        })
    }
}

/// `toCellValue` (`mongoShellCommand.ts:1489`): null for a missing or null field, scalars as they are, anything
/// else through `mongoDocumentIdForGrid` (an extended id as its text, other objects as JSON text). An integer
/// literal beyond 64 bits has no exact cell number and stays as its digits.
fn cell_value(value: Option<&Value>) -> Value {
    let Some(value) = value.filter(|value| !value.is_null()) else { return Value::Null };
    match document_id_for_grid(value) {
        Value::Number(number) if number.as_i64().is_none() && number.as_u64().is_none() => {
            let text = number.to_string();
            if text.bytes().all(|byte| byte.is_ascii_digit() || byte == b'-') {
                Value::String(text)
            } else {
                Value::Number(number)
            }
        }
        other => other,
    }
}

/// `mongoDocumentsToQueryResult` (`mongoShellCommand.ts:770-798`) as a compact result: the columns in first-seen
/// order (a document that is not an object adds a `value` column), the source cells (no grid encoding) and the
/// column types of the grid.
pub fn documents_to_export_result(docs: &[Value], elapsed_ms: u128) -> CompactResult {
    let mut columns: Vec<String> = Vec::new();
    for doc in docs {
        match doc.as_object() {
            Some(map) => {
                for key in map.keys() {
                    if !columns.iter().any(|column| column == key) {
                        columns.push(key.clone());
                    }
                }
            }
            None => {
                if !columns.iter().any(|column| column == "value") {
                    columns.push("value".to_string());
                }
            }
        }
    }
    let rows: Vec<Vec<Value>> = docs
        .iter()
        .map(|doc| match doc.as_object() {
            Some(map) => columns.iter().map(|column| cell_value(map.get(column))).collect(),
            None => columns
                .iter()
                .map(|column| if column == "value" { cell_value(Some(doc)) } else { Value::Null })
                .collect(),
        })
        .collect();
    let column_types = grid_column_types(docs, &columns);
    CompactResult {
        columns,
        column_types,
        column_sortables: Vec::new(),
        spatial_columns: Vec::new(),
        spatial_values: Vec::new(),
        rows: CompactRows::from_values(rows),
        affected_rows: docs.len() as u64,
        execution_time_ms: elapsed_ms,
        truncated: false,
        session_id: None,
        has_more: false,
        elasticsearch_raw_body: None,
        messages: Vec::new(),
    }
}
