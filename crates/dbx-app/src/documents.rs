//! MongoDB and generic document-store service layer, moved from
//! `src-tauri/src/commands/{mongo_cmd,document_cmd}.rs`.
//!
//! One function per wrapped Tauri command (name minus the `mongo_` / `document_`
//! prefix). Writes call `ensure_connection_writable` with the action text below,
//! then the core function. Reads that carry an `execution_id` run inside
//! `run_cancellable`. The MCP request gates stay in the Tauri wrappers.

#![allow(clippy::too_many_arguments)]

use std::fmt;
use std::future::Future;

use dbx_core::connection::AppState;
pub use dbx_core::db::document_result::DocumentQueryResult;
pub use dbx_core::db::mongo_driver::{
    MongoCloneCollectionResult, MongoCollectionStatsResult, MongoDocumentResult, MongoDropIndexesResult, MongoIndexSpec,
};
pub use dbx_core::db::IndexInfo;
pub use dbx_core::document_ops::CollectionInfo;

use crate::connections::ensure_connection_writable;

pub const ACTION_CREATE_DATABASE: &str = "Create database";
pub const ACTION_DROP_DATABASE: &str = "Drop database";
pub const ACTION_DROP_COLLECTION: &str = "Drop collection";
pub const ACTION_RENAME_COLLECTION: &str = "Rename collection";
pub const ACTION_CLONE_COLLECTION: &str = "Clone collection";
pub const ACTION_CREATE_INDEX: &str = "Create index";
pub const ACTION_DROP_INDEXES: &str = "Drop indexes";
pub const ACTION_CREATE_USER: &str = "Create user";
pub const ACTION_RUN_COMMAND: &str = "Run MongoDB command";
pub const ACTION_INSERT: &str = "Insert";
pub const ACTION_UPDATE: &str = "Update";
pub const ACTION_DELETE: &str = "Delete";

/// Registers `execution_id` (blank means none) and races `future` against its
/// cancel token. One copy for every Tauri document command and the GPUI app.
pub async fn run_cancellable<T, F>(state: &AppState, execution_id: Option<&str>, future: F) -> Result<T, String>
where
    F: Future<Output = Result<T, String>>,
{
    let registered_query =
        execution_id.filter(|id| !id.trim().is_empty()).map(|id| state.running_queries.register(id.to_string()));
    if let Some(query) = registered_query.as_ref() {
        let token = query.token();
        tokio::select! {
            biased;
            _ = token.cancelled() => Err(dbx_core::query::canceled_error()),
            result = future => result,
        }
    } else {
        future.await
    }
}

/// Parameters of `document_find_documents`. `Debug` prints ids and lengths only.
#[derive(Clone)]
pub struct FindRequest {
    pub connection_id: String,
    pub database: String,
    pub collection: String,
    pub skip: u64,
    pub limit: i64,
    pub filter: Option<String>,
    pub projection: Option<String>,
    pub sort: Option<String>,
    pub collation: Option<String>,
    pub cursor: Option<String>,
    pub cursor_pagination: bool,
    pub execution_id: Option<String>,
}

impl fmt::Debug for FindRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = |value: &Option<String>| value.as_ref().map(String::len);
        f.debug_struct("FindRequest")
            .field("connection_id", &self.connection_id)
            .field("skip", &self.skip)
            .field("limit", &self.limit)
            .field("filter_len", &len(&self.filter))
            .field("projection_len", &len(&self.projection))
            .field("sort_len", &len(&self.sort))
            .field("collation_len", &len(&self.collation))
            .field("cursor_len", &len(&self.cursor))
            .field("cursor_pagination", &self.cursor_pagination)
            .field("execution_id", &self.execution_id)
            .finish()
    }
}

/// `document_find_documents` (and `mongo_find_documents`, which passes no cursor).
pub async fn find_documents(state: &AppState, req: &FindRequest) -> Result<DocumentQueryResult, String> {
    run_cancellable(
        state,
        req.execution_id.as_deref(),
        dbx_core::document_ops::find_documents_core(
            state,
            &req.connection_id,
            &req.database,
            &req.collection,
            req.skip,
            req.limit,
            req.filter.as_deref(),
            req.projection.as_deref(),
            req.sort.as_deref(),
            req.collation.as_deref(),
            req.cursor.as_deref(),
            req.cursor_pagination,
        ),
    )
    .await
}

/// `document_list_databases` and `mongo_list_databases` (same core).
pub async fn list_databases(state: &AppState, connection_id: &str) -> Result<Vec<String>, String> {
    dbx_core::document_ops::list_databases_core(state, connection_id).await
}

/// `document_list_collections` and `mongo_list_collections` (same core).
pub async fn list_collections(
    state: &AppState,
    connection_id: &str,
    database: &str,
) -> Result<Vec<CollectionInfo>, String> {
    dbx_core::document_ops::list_collections_core(state, connection_id, database).await
}

pub async fn create_database(state: &AppState, connection_id: &str, database: &str) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_CREATE_DATABASE).await?;
    dbx_core::mongo_ops::mongo_create_database_core(state, connection_id, database).await
}

pub async fn drop_database(state: &AppState, connection_id: &str, database: &str) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_DROP_DATABASE).await?;
    dbx_core::mongo_ops::mongo_drop_database_core(state, connection_id, database).await
}

pub async fn drop_collection(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_DROP_COLLECTION).await?;
    dbx_core::mongo_ops::mongo_drop_collection_core(state, connection_id, database, collection).await
}

pub async fn rename_collection(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    new_name: &str,
) -> Result<(), String> {
    ensure_connection_writable(state, connection_id, ACTION_RENAME_COLLECTION).await?;
    dbx_core::mongo_ops::mongo_rename_collection_core(state, connection_id, database, collection, new_name).await
}

pub async fn clone_collection(
    state: &AppState,
    connection_id: &str,
    database: &str,
    source_collection: &str,
    target_collection: &str,
) -> Result<MongoCloneCollectionResult, String> {
    ensure_connection_writable(state, connection_id, ACTION_CLONE_COLLECTION).await?;
    dbx_core::mongo_ops::mongo_clone_collection_core(
        state,
        connection_id,
        database,
        source_collection,
        target_collection,
    )
    .await
}

/// Wire text of the count mode: `"accurate"` or `"legacy"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountMode {
    Accurate,
    Legacy,
}

impl CountMode {
    pub fn as_wire(self) -> &'static str {
        match self {
            CountMode::Accurate => "accurate",
            CountMode::Legacy => "legacy",
        }
    }

    /// `mongo_ops` treats anything but `"legacy"` as accurate.
    pub fn from_wire(mode: Option<&str>) -> Self {
        if mode == Some("legacy") {
            CountMode::Legacy
        } else {
            CountMode::Accurate
        }
    }
}

/// `mongo_count_documents`.
pub async fn count_documents(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    filter: Option<&str>,
    mode: CountMode,
    execution_id: Option<&str>,
) -> Result<u64, String> {
    run_cancellable(
        state,
        execution_id,
        dbx_core::mongo_ops::mongo_count_documents_core(
            state,
            connection_id,
            database,
            collection,
            filter,
            Some(mode.as_wire()),
        ),
    )
    .await
}

pub async fn find_one(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    filter: Option<&str>,
    projection: Option<&str>,
    options: Option<&str>,
    execution_id: Option<&str>,
) -> Result<MongoDocumentResult, String> {
    run_cancellable(
        state,
        execution_id,
        dbx_core::mongo_ops::mongo_find_one_core(
            state,
            connection_id,
            database,
            collection,
            filter,
            projection,
            options,
        ),
    )
    .await
}

pub async fn server_version(
    state: &AppState,
    connection_id: &str,
    database: &str,
    execution_id: Option<&str>,
) -> Result<String, String> {
    run_cancellable(state, execution_id, dbx_core::mongo_ops::mongo_server_version_core(state, connection_id, database))
        .await
}

pub async fn collection_stats(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    scale: Option<serde_json::Number>,
    execution_id: Option<&str>,
) -> Result<MongoCollectionStatsResult, String> {
    run_cancellable(
        state,
        execution_id,
        dbx_core::mongo_ops::mongo_collection_stats_core(state, connection_id, database, collection, scale),
    )
    .await
}

pub async fn aggregate_documents(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    pipeline_json: &str,
    max_rows: Option<usize>,
    options_json: Option<&str>,
    execution_id: Option<&str>,
) -> Result<MongoDocumentResult, String> {
    run_cancellable(
        state,
        execution_id,
        dbx_core::mongo_ops::mongo_aggregate_documents_core(
            state,
            connection_id,
            database,
            collection,
            pipeline_json,
            max_rows,
            options_json,
        ),
    )
    .await
}

pub async fn distinct(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    field: &str,
    filter: Option<&str>,
    execution_id: Option<&str>,
) -> Result<MongoDocumentResult, String> {
    run_cancellable(
        state,
        execution_id,
        dbx_core::mongo_ops::mongo_distinct_core(state, connection_id, database, collection, field, filter),
    )
    .await
}

/// `mongo_list_index_specs`: indexes with their full MongoDB options.
pub async fn list_index_specs(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
) -> Result<Vec<MongoIndexSpec>, String> {
    dbx_core::mongo_ops::mongo_list_index_specs_core(state, connection_id, database, collection).await
}

/// Not a Tauri move: the index listing Vue's `api.listIndexes(.., "", coll)`
/// uses. No gate, no execution id.
pub async fn list_indexes(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
) -> Result<Vec<IndexInfo>, String> {
    dbx_core::schema::list_indexes_core(state, connection_id, database, "", collection).await
}

pub async fn create_index(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    keys_json: &str,
    options_json: Option<&str>,
) -> Result<serde_json::Value, String> {
    ensure_connection_writable(state, connection_id, ACTION_CREATE_INDEX).await?;
    let name = dbx_core::mongo_ops::mongo_create_index_core(
        state,
        connection_id,
        database,
        collection,
        keys_json,
        options_json,
    )
    .await?;
    Ok(serde_json::json!({ "name": name }))
}

pub async fn create_user(
    state: &AppState,
    connection_id: &str,
    database: &str,
    user_json: &str,
    write_concern_json: Option<&str>,
) -> Result<serde_json::Value, String> {
    ensure_connection_writable(state, connection_id, ACTION_CREATE_USER).await?;
    let affected_rows =
        dbx_core::mongo_ops::mongo_create_user_core(state, connection_id, database, user_json, write_concern_json)
            .await?;
    Ok(serde_json::json!({ "affected_rows": affected_rows }))
}

pub async fn run_command(
    state: &AppState,
    connection_id: &str,
    database: &str,
    command_json: &str,
    execution_id: Option<&str>,
) -> Result<MongoDocumentResult, String> {
    ensure_connection_writable(state, connection_id, ACTION_RUN_COMMAND).await?;
    run_cancellable(
        state,
        execution_id,
        dbx_core::mongo_ops::mongo_run_command_core(state, connection_id, database, command_json),
    )
    .await
}

pub async fn drop_indexes(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    indexes_json: Option<&str>,
    single: bool,
) -> Result<MongoDropIndexesResult, String> {
    ensure_connection_writable(state, connection_id, ACTION_DROP_INDEXES).await?;
    dbx_core::mongo_ops::mongo_drop_indexes_core(state, connection_id, database, collection, indexes_json, single).await
}

/// `document_insert_document` and `mongo_insert_document` (which passes `false`).
pub async fn insert_document(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    doc_json: &str,
    routing: Option<&str>,
    preserve_bson_types: bool,
) -> Result<String, String> {
    ensure_connection_writable(state, connection_id, ACTION_INSERT).await?;
    if preserve_bson_types {
        dbx_core::document_ops::insert_document_preserving_bson_types_core(
            state,
            connection_id,
            database,
            collection,
            doc_json,
            routing,
        )
        .await
    } else {
        dbx_core::document_ops::insert_document_core(state, connection_id, database, collection, doc_json, routing)
            .await
    }
}

pub async fn insert_documents(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    docs_json: &str,
) -> Result<u64, String> {
    ensure_connection_writable(state, connection_id, ACTION_INSERT).await?;
    dbx_core::mongo_ops::mongo_insert_documents_core(state, connection_id, database, collection, docs_json).await
}

/// `document_update_document` and `mongo_update_document`.
pub async fn update_document(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    id: &str,
    doc_json: &str,
    routing: Option<&str>,
) -> Result<u64, String> {
    ensure_connection_writable(state, connection_id, ACTION_UPDATE).await?;
    dbx_core::document_ops::update_document_core(state, connection_id, database, collection, id, doc_json, routing)
        .await
}

pub async fn update_documents(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    filter_json: &str,
    update_json: &str,
    many: bool,
    options_json: Option<&str>,
) -> Result<u64, String> {
    ensure_connection_writable(state, connection_id, ACTION_UPDATE).await?;
    dbx_core::mongo_ops::mongo_update_documents_core(
        state,
        connection_id,
        database,
        collection,
        filter_json,
        update_json,
        many,
        options_json,
    )
    .await
}

/// `document_delete_document` and `mongo_delete_document` (no document type).
pub async fn delete_document(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    id: &str,
    routing: Option<&str>,
    document_type: Option<&str>,
) -> Result<u64, String> {
    ensure_connection_writable(state, connection_id, ACTION_DELETE).await?;
    dbx_core::document_ops::delete_document_core_with_type(
        state,
        connection_id,
        database,
        collection,
        id,
        routing,
        document_type,
    )
    .await
}

pub async fn delete_documents(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    filter_json: &str,
    many: bool,
) -> Result<u64, String> {
    ensure_connection_writable(state, connection_id, ACTION_DELETE).await?;
    dbx_core::mongo_ops::mongo_delete_documents_core(state, connection_id, database, collection, filter_json, many)
        .await
}

pub async fn find_one_and_update(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    filter_json: &str,
    update_json: &str,
    options_json: Option<&str>,
) -> Result<MongoDocumentResult, String> {
    ensure_connection_writable(state, connection_id, ACTION_UPDATE).await?;
    dbx_core::mongo_ops::mongo_find_one_and_update_core(
        state,
        connection_id,
        database,
        collection,
        filter_json,
        update_json,
        options_json,
    )
    .await
}

pub async fn find_one_and_replace(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    filter_json: &str,
    replacement_json: &str,
    options_json: Option<&str>,
) -> Result<MongoDocumentResult, String> {
    ensure_connection_writable(state, connection_id, ACTION_UPDATE).await?;
    dbx_core::mongo_ops::mongo_find_one_and_replace_core(
        state,
        connection_id,
        database,
        collection,
        filter_json,
        replacement_json,
        options_json,
    )
    .await
}

pub async fn find_one_and_delete(
    state: &AppState,
    connection_id: &str,
    database: &str,
    collection: &str,
    filter_json: &str,
    options_json: Option<&str>,
) -> Result<MongoDocumentResult, String> {
    ensure_connection_writable(state, connection_id, ACTION_DELETE).await?;
    dbx_core::mongo_ops::mongo_find_one_and_delete_core(
        state,
        connection_id,
        database,
        collection,
        filter_json,
        options_json,
    )
    .await
}
