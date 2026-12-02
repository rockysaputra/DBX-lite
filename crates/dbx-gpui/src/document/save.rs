//! The grid save of a Mongo collection (P5.5 Task 8): `gridSave` (`DocumentBrowser.vue:1121-1238`, Mongo branch),
//! `buildMongoGridInsertDocument` (`:1262-1276`) and `previewDocumentChanges` (`:1304-1393`).
//!
//! [`plan_write_ops`] and [`preview_statements`] are pure. [`MongoSaveHandler`] is the grid's
//! `CustomSaveHandler`: the read-only unlock and the production confirm come first (the grid's custom pipeline), then
//! `save` writes the planned operations in order on `services::runtime()` and stops at the first error (the earlier
//! writes stay, as in Vue). The handler never reloads: the grid's `finish_save` reloads the page once (R3).
//!
//! Logs and `Debug` output carry counts only: a [`WriteOp`] holds the document id and JSON.

use std::collections::BTreeSet;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use dbx_core::connection::AppState;
use futures::future::{BoxFuture, LocalBoxFuture};
use futures::FutureExt as _;
use serde_json::Value;

use super::values::{
    build_copy_document_from_original, build_insert_document, build_update_document, format_shell_literal,
    serialize_document_id,
};
use crate::connection_dialog::footer::on_runtime;
use crate::grid::edit::custom_save::{CustomSaveHandler, DocumentGridChanges, NewRowMeta};

/// One write the grid save sends.
#[derive(Clone, PartialEq)]
pub enum WriteOp {
    /// `documentUpdateDocument(.., serializeMongoDocumentId(id), JSON.stringify(updateDoc))`.
    Update { id: String, doc_json: String },
    /// `documentDeleteDocument(.., serializeMongoDocumentId(id))`.
    Delete { id: String },
    /// `documentInsertDocument(.., JSON.stringify(doc), undefined, preserveBsonTypes)`.
    Insert { doc_json: String, preserve_bson_types: bool },
}

/// The variant and the lengths only: the id and the JSON are document content.
impl fmt::Debug for WriteOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteOp::Update { id, doc_json } => {
                f.debug_struct("Update").field("id_len", &id.len()).field("doc_len", &doc_json.len()).finish()
            }
            WriteOp::Delete { id } => f.debug_struct("Delete").field("id_len", &id.len()).finish(),
            WriteOp::Insert { doc_json, preserve_bson_types } => f
                .debug_struct("Insert")
                .field("doc_len", &doc_json.len())
                .field("preserve_bson_types", preserve_bson_types)
                .finish(),
        }
    }
}

/// The `_id` cell of source row `row` (`row?.[idColIdx]`): `None` when it is missing or null (`id == null`).
fn id_cell(changes: &DocumentGridChanges, id_column: Option<usize>, row: u32) -> Option<Value> {
    let value = changes.rows.rows.value(row as usize, id_column?)?;
    (!value.is_null()).then_some(value)
}

/// `documents[row]?._id ?? id`.
fn row_id(documents: &[Value], row: u32, cell: Value) -> Value {
    documents
        .get(row as usize)
        .and_then(|document| document.get("_id"))
        .filter(|id| !id.is_null())
        .cloned()
        .unwrap_or(cell)
}

/// `buildMongoGridInsertDocument` (`DB:1262-1276`): a cloned row takes its untouched fields from the original
/// extended document; a row without one (or a non-object original) is a plain insert. The flag is
/// `preserveBsonTypes` of `DB:1228`.
fn insert_document(
    row: &[Value],
    columns: &[String],
    meta: Option<&NewRowMeta>,
    copy_documents: Option<&[Value]>,
) -> (Value, bool) {
    let source = meta.and_then(|meta| meta.source_index).and_then(|index| copy_documents?.get(index as usize));
    let edited: BTreeSet<u16> = meta.map(|meta| meta.edited_columns.clone()).unwrap_or_default();
    let document = source
        .and_then(|original| {
            let dirty: Vec<bool> = (0..columns.len()).map(|index| edited.contains(&(index as u16))).collect();
            build_copy_document_from_original(original, row, columns, &dirty, true)
        })
        .unwrap_or_else(|| build_insert_document(row, columns));
    (Value::Object(document), source.is_some())
}

/// `gridSave`'s writes (`DB:1169-1230`): updates, then deletes, then inserts. A row whose `_id` cell is missing or
/// null is skipped, and so is an update with no `$set` and no `$unset`.
pub fn plan_write_ops(
    changes: &DocumentGridChanges,
    documents: &[Value],
    copy_documents: Option<&[Value]>,
) -> Result<Vec<WriteOp>, String> {
    #[cfg(test)]
    record_plan_thread(&changes.columns);
    let columns = &changes.columns;
    let id_column = columns.iter().position(|column| column == "_id");
    if id_column.is_none() {
        return Err("No _id column".to_string());
    }
    let mut ops = Vec::new();
    for (row, dirty) in &changes.dirty_rows {
        let Some(cell) = id_cell(changes, id_column, *row) else { continue };
        let update = build_update_document(dirty, columns, documents.get(*row as usize));
        if update.is_empty() {
            continue;
        }
        let doc_json = serde_json::to_string(&Value::Object(update)).map_err(|error| error.to_string())?;
        ops.push(WriteOp::Update { id: serialize_document_id(&row_id(documents, *row, cell)), doc_json });
    }
    for row in &changes.deleted_rows {
        let Some(cell) = id_cell(changes, id_column, *row) else { continue };
        ops.push(WriteOp::Delete { id: serialize_document_id(&row_id(documents, *row, cell)) });
    }
    for (index, row) in changes.new_rows.iter().enumerate() {
        let (document, preserve_bson_types) =
            insert_document(row, columns, changes.new_row_meta.get(index), copy_documents);
        let doc_json = serde_json::to_string(&document).map_err(|error| error.to_string())?;
        ops.push(WriteOp::Insert { doc_json, preserve_bson_types });
    }
    Ok(ops)
}

/// `previewDocumentChanges` (`DB:1304-1393`, Mongo branch): the shell text of each write, in the save's order. The
/// update preview is not skipped for an empty update (Vue pushes it).
pub fn preview_statements(
    collection: &str,
    changes: &DocumentGridChanges,
    documents: &[Value],
    copy_documents: Option<&[Value]>,
) -> Vec<String> {
    #[cfg(test)]
    record_plan_thread(&changes.columns);
    let columns = &changes.columns;
    let id_column = columns.iter().position(|column| column == "_id");
    let mut statements = Vec::new();
    for (row, dirty) in &changes.dirty_rows {
        let Some(cell) = id_cell(changes, id_column, *row) else { continue };
        let update = Value::Object(build_update_document(dirty, columns, documents.get(*row as usize)));
        statements.push(format!(
            "db.{collection}.updateOne({{_id: {}}}, {})",
            format_shell_literal(&row_id(documents, *row, cell)),
            format_shell_literal(&update)
        ));
    }
    for row in &changes.deleted_rows {
        let Some(cell) = id_cell(changes, id_column, *row) else { continue };
        statements.push(format!(
            "db.{collection}.deleteOne({{_id: {}}})",
            format_shell_literal(&row_id(documents, *row, cell))
        ));
    }
    for (index, row) in changes.new_rows.iter().enumerate() {
        let (document, _) = insert_document(row, columns, changes.new_row_meta.get(index), copy_documents);
        statements.push(format!("db.{collection}.insertOne({})", format_shell_literal(&document)));
    }
    statements
}

/// The write seam: [`CoreDocumentWriter`] in the app, a fake in the tests. Called on the runtime.
pub trait DocumentWriter: Send + Sync {
    fn write(&self, op: WriteOp) -> BoxFuture<'static, Result<(), String>>;
}

/// The writer over `dbx_app::documents`. Its gate is the backend's last line: a read-only connection answers the
/// action's error text.
pub struct CoreDocumentWriter {
    state: Arc<AppState>,
    connection_id: String,
    database: String,
    collection: String,
}

impl CoreDocumentWriter {
    pub fn new(state: Arc<AppState>, connection_id: String, database: String, collection: String) -> Self {
        Self { state, connection_id, database, collection }
    }
}

impl DocumentWriter for CoreDocumentWriter {
    fn write(&self, op: WriteOp) -> BoxFuture<'static, Result<(), String>> {
        let state = self.state.clone();
        let (connection_id, database, collection) =
            (self.connection_id.clone(), self.database.clone(), self.collection.clone());
        Box::pin(async move {
            match op {
                WriteOp::Update { id, doc_json } => dbx_app::documents::update_document(
                    &state,
                    &connection_id,
                    &database,
                    &collection,
                    &id,
                    &doc_json,
                    None,
                )
                .await
                .map(|_| ()),
                WriteOp::Delete { id } => {
                    dbx_app::documents::delete_document(&state, &connection_id, &database, &collection, &id, None, None)
                        .await
                        .map(|_| ())
                }
                WriteOp::Insert { doc_json, preserve_bson_types } => dbx_app::documents::insert_document(
                    &state,
                    &connection_id,
                    &database,
                    &collection,
                    &doc_json,
                    None,
                    preserve_bson_types,
                )
                .await
                .map(|_| ()),
            }
        })
    }
}

/// The grid's `CustomSaveHandler` (`customSaveHandler`, `DB:1395-1401`) for one loaded page: `documents` are the rows
/// on screen, so a row index of the grid's changes names the document it came from. A page change builds a new handler.
pub struct MongoSaveHandler {
    collection: String,
    writer: Arc<dyn DocumentWriter>,
    documents: Arc<Vec<Value>>,
    copy_documents: Option<Arc<Vec<Value>>>,
}

impl MongoSaveHandler {
    pub fn new(
        collection: String,
        writer: Arc<dyn DocumentWriter>,
        documents: Arc<Vec<Value>>,
        copy_documents: Option<Arc<Vec<Value>>>,
    ) -> Rc<Self> {
        Rc::new(Self { collection, writer, documents, copy_documents })
    }

    /// The documents this handler resolves row indexes against (the page it was built for).
    pub fn documents(&self) -> &Arc<Vec<Value>> {
        &self.documents
    }
}

impl CustomSaveHandler for MongoSaveHandler {
    fn save(&self, changes: DocumentGridChanges) -> LocalBoxFuture<'static, Result<(), String>> {
        let writer = self.writer.clone();
        let (documents, copy_documents) = (self.documents.clone(), self.copy_documents.clone());
        // Planning serialises every update and cloned document, so it runs on the runtime too (F4).
        let run = on_runtime(async move {
            let ops = plan_write_ops(&changes, &documents, copy_documents.as_ref().map(|docs| docs.as_slice()))?;
            let total = ops.len();
            for (done, op) in ops.into_iter().enumerate() {
                if let Err(error) = writer.write(op).await {
                    log::debug!("[mongo][save:failed] after={done} of={total}");
                    return Err(error);
                }
            }
            log::debug!("[mongo][save:done] writes={total}");
            Ok(())
        });
        async move { run.await.and_then(|answer| answer) }.boxed_local()
    }

    fn preview(&self, changes: DocumentGridChanges) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let (collection, documents, copy_documents) =
            (self.collection.clone(), self.documents.clone(), self.copy_documents.clone());
        let run = on_runtime(async move {
            preview_statements(&collection, &changes, &documents, copy_documents.as_ref().map(|docs| docs.as_slice()))
        });
        async move { run.await }.boxed_local()
    }

    fn supports_insert(&self) -> bool {
        true
    }

    fn can_delete(&self) -> bool {
        true
    }

    fn readonly_columns(&self) -> &[String] {
        &[]
    }

    fn target_label(&self) -> &str {
        &self.collection
    }
}

/// F4: planning and preview serialise documents, so they run on the dbx-core runtime, never on the foreground.
#[cfg(test)]
pub(crate) static PLAN_THREADS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn record_plan_thread(columns: &[String]) {
    let thread = std::thread::current().name().unwrap_or("").to_string();
    PLAN_THREADS.lock().unwrap().push((columns.join(","), thread));
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::json;

    use super::*;

    struct NoWriter;

    impl DocumentWriter for NoWriter {
        fn write(&self, _op: WriteOp) -> BoxFuture<'static, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn changes(column: &str) -> DocumentGridChanges {
        let value = json!({
            "columns": ["_id", column], "column_types": [], "rows": [[1, "a"]],
            "affected_rows": 0, "execution_time_ms": 1
        });
        let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
        DocumentGridChanges {
            dirty_rows: BTreeMap::from([(0, BTreeMap::from([(1u16, json!("b"))]))]),
            new_rows: vec![vec![json!(2), json!("n")]],
            new_row_meta: Vec::new(),
            deleted_rows: BTreeSet::new(),
            columns: vec!["_id".into(), column.into()],
            rows: Arc::new(crate::grid::CompactResult::from(result)),
        }
    }

    fn threads_for(column: &str) -> Vec<String> {
        let key = format!("_id,{column}");
        PLAN_THREADS.lock().unwrap().iter().filter(|(k, _)| *k == key).map(|(_, t)| t.clone()).collect()
    }

    #[test]
    fn plan_and_preview_run_on_the_runtime() {
        let handler = MongoSaveHandler::new(
            "things".into(),
            Arc::new(NoWriter),
            Arc::new(vec![json!({ "_id": 1, "probe_plan_col": "a" })]),
            None,
        );
        let save = handler.save(changes("probe_plan_col"));
        let preview = handler.preview(changes("probe_preview_col"));
        let (saved, previewed) = futures::executor::block_on(async { (save.await, preview.await) });
        assert_eq!(saved, Ok(()));
        assert_eq!(previewed.expect("preview").len(), 2);
        assert_eq!(threads_for("probe_plan_col"), vec!["dbx-core".to_string()]);
        assert_eq!(threads_for("probe_preview_col"), vec!["dbx-core".to_string()]);
    }
}
