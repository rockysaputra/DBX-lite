use std::sync::Arc;
use tauri::State;

use crate::commands::connection::AppState;
use dbx_core::db::mongo_driver::MongoDocumentResult;

#[tauri::command]
pub fn mongo_parse_shell_command(source: String) -> Result<dbx_core::mongo_shell::MongoCommand, String> {
    dbx_core::mongo_shell::parse(&source)
}

#[tauri::command]
pub async fn mongo_list_databases(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
) -> Result<Vec<String>, String> {
    dbx_app::documents::list_databases(&state, &connection_id).await
}

#[tauri::command]
pub async fn mongo_list_collections(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
) -> Result<Vec<dbx_core::document_ops::CollectionInfo>, String> {
    dbx_app::documents::list_collections(&state, &connection_id, &database).await
}

#[tauri::command]
pub async fn mongo_create_database(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
) -> Result<(), String> {
    dbx_app::documents::create_database(&state, &connection_id, &database).await
}

#[tauri::command]
pub async fn mongo_drop_database(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
) -> Result<(), String> {
    dbx_app::documents::drop_database(&state, &connection_id, &database).await
}

#[tauri::command]
pub async fn mongo_drop_collection(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
) -> Result<(), String> {
    dbx_app::documents::drop_collection(&state, &connection_id, &database, &collection).await
}

#[tauri::command]
pub async fn mongo_rename_collection(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    new_name: String,
) -> Result<(), String> {
    dbx_app::documents::rename_collection(&state, &connection_id, &database, &collection, &new_name).await
}

#[tauri::command]
pub async fn mongo_clone_collection(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    source_collection: String,
    target_collection: String,
) -> Result<dbx_core::db::mongo_driver::MongoCloneCollectionResult, String> {
    dbx_app::documents::clone_collection(&state, &connection_id, &database, &source_collection, &target_collection)
        .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn mongo_find_documents(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    skip: u64,
    limit: i64,
    filter: Option<String>,
    projection: Option<String>,
    sort: Option<String>,
    collation: Option<String>,
    execution_id: Option<String>,
    mcp_request: Option<bool>,
) -> Result<MongoDocumentResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_read_allowed_by_id(state.inner(), &connection_id, &database).await?;
    }
    dbx_app::documents::find_documents(
        &state,
        &dbx_app::documents::FindRequest {
            connection_id,
            database,
            collection,
            skip,
            limit,
            filter,
            projection,
            sort,
            collation,
            cursor: None,
            cursor_pagination: false,
            execution_id,
        },
    )
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn mongo_find_one(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    filter: Option<String>,
    projection: Option<String>,
    options: Option<String>,
    execution_id: Option<String>,
    mcp_request: Option<bool>,
) -> Result<MongoDocumentResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_read_allowed_by_id(state.inner(), &connection_id, &database).await?;
    }
    dbx_app::documents::find_one(
        &state,
        &connection_id,
        &database,
        &collection,
        filter.as_deref(),
        projection.as_deref(),
        options.as_deref(),
        execution_id.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_count_documents(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    filter: Option<String>,
    mode: Option<String>,
    execution_id: Option<String>,
    mcp_request: Option<bool>,
) -> Result<u64, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_read_allowed_by_id(state.inner(), &connection_id, &database).await?;
    }
    dbx_app::documents::count_documents(
        &state,
        &connection_id,
        &database,
        &collection,
        filter.as_deref(),
        dbx_app::documents::CountMode::from_wire(mode.as_deref()),
        execution_id.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_server_version(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    execution_id: Option<String>,
    mcp_request: Option<bool>,
) -> Result<String, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_read_allowed_by_id(state.inner(), &connection_id, &database).await?;
    }
    dbx_app::documents::server_version(&state, &connection_id, &database, execution_id.as_deref()).await
}

#[tauri::command]
pub async fn mongo_collection_stats(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    scale: Option<serde_json::Number>,
    execution_id: Option<String>,
    mcp_request: Option<bool>,
) -> Result<dbx_core::db::mongo_driver::MongoCollectionStatsResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_read_allowed_by_id(state.inner(), &connection_id, &database).await?;
    }
    dbx_app::documents::collection_stats(
        &state,
        &connection_id,
        &database,
        &collection,
        scale,
        execution_id.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_aggregate_documents(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    pipeline_json: String,
    max_rows: Option<usize>,
    options_json: Option<String>,
    execution_id: Option<String>,
    mcp_request: Option<bool>,
) -> Result<MongoDocumentResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_mongo_aggregate_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            &pipeline_json,
        )
        .await?;
    }
    dbx_app::documents::aggregate_documents(
        &state,
        &connection_id,
        &database,
        &collection,
        &pipeline_json,
        max_rows,
        options_json.as_deref(),
        execution_id.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_distinct(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    field: String,
    filter: Option<String>,
    execution_id: Option<String>,
    mcp_request: Option<bool>,
) -> Result<MongoDocumentResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_read_allowed_by_id(state.inner(), &connection_id, &database).await?;
    }
    dbx_app::documents::distinct(
        &state,
        &connection_id,
        &database,
        &collection,
        &field,
        filter.as_deref(),
        execution_id.as_deref(),
    )
    .await
}

/// Read-only listing of a collection's indexes with their full MongoDB options.
#[tauri::command]
pub async fn mongo_list_index_specs(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
) -> Result<Vec<dbx_core::db::mongo_driver::MongoIndexSpec>, String> {
    dbx_app::documents::list_index_specs(&state, &connection_id, &database, &collection).await
}

#[tauri::command]
pub async fn mongo_create_index(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    keys_json: String,
    options_json: Option<String>,
    mcp_request: Option<bool>,
) -> Result<serde_json::Value, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_dangerous_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Create index",
        )
        .await?;
    }
    dbx_app::documents::create_index(
        &state,
        &connection_id,
        &database,
        &collection,
        &keys_json,
        options_json.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_create_user(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    user_json: String,
    write_concern_json: Option<String>,
    mcp_request: Option<bool>,
) -> Result<serde_json::Value, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_dangerous_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Create user",
        )
        .await?;
    }
    dbx_app::documents::create_user(&state, &connection_id, &database, &user_json, write_concern_json.as_deref())
        .await
}

#[tauri::command]
pub async fn mongo_run_command(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    command_json: String,
    execution_id: Option<String>,
    mcp_request: Option<bool>,
) -> Result<MongoDocumentResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_dangerous_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Run MongoDB command",
        )
        .await?;
    }
    dbx_app::documents::run_command(&state, &connection_id, &database, &command_json, execution_id.as_deref()).await
}

#[tauri::command]
pub async fn mongo_drop_indexes(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    indexes_json: Option<String>,
    single: bool,
    mcp_request: Option<bool>,
) -> Result<dbx_core::db::mongo_driver::MongoDropIndexesResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_dangerous_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Drop indexes",
        )
        .await?;
    }
    dbx_app::documents::drop_indexes(
        &state,
        &connection_id,
        &database,
        &collection,
        indexes_json.as_deref(),
        single,
    )
    .await
}

#[tauri::command]
pub async fn mongo_insert_document(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    doc_json: String,
    routing: Option<String>,
) -> Result<String, String> {
    dbx_app::documents::insert_document(
        &state,
        &connection_id,
        &database,
        &collection,
        &doc_json,
        routing.as_deref(),
        false,
    )
    .await
}

#[tauri::command]
pub async fn mongo_insert_documents(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    docs_json: String,
    mcp_request: Option<bool>,
) -> Result<u64, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_write_allowed_by_id(state.inner(), &connection_id, &database, "Insert")
            .await?;
    }
    dbx_app::documents::insert_documents(&state, &connection_id, &database, &collection, &docs_json).await
}

#[tauri::command]
pub async fn mongo_update_document(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    id: String,
    doc_json: String,
    routing: Option<String>,
) -> Result<u64, String> {
    dbx_app::documents::update_document(
        &state,
        &connection_id,
        &database,
        &collection,
        &id,
        &doc_json,
        routing.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_update_documents(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    filter_json: String,
    update_json: String,
    many: bool,
    options_json: Option<String>,
    mcp_request: Option<bool>,
) -> Result<u64, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_mongo_filtered_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Update",
            &filter_json,
        )
        .await?;
    }
    dbx_app::documents::update_documents(
        &state,
        &connection_id,
        &database,
        &collection,
        &filter_json,
        &update_json,
        many,
        options_json.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_delete_document(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    id: String,
    routing: Option<String>,
) -> Result<u64, String> {
    dbx_app::documents::delete_document(&state, &connection_id, &database, &collection, &id, routing.as_deref(), None)
        .await
}

#[tauri::command]
pub async fn mongo_delete_documents(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    filter_json: String,
    many: bool,
    mcp_request: Option<bool>,
) -> Result<u64, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_mongo_filtered_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Delete",
            &filter_json,
        )
        .await?;
    }
    dbx_app::documents::delete_documents(&state, &connection_id, &database, &collection, &filter_json, many).await
}

#[tauri::command]
pub async fn mongo_find_one_and_update(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    filter_json: String,
    update_json: String,
    options_json: Option<String>,
    mcp_request: Option<bool>,
) -> Result<MongoDocumentResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_mongo_filtered_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Update",
            &filter_json,
        )
        .await?;
    }
    dbx_app::documents::find_one_and_update(
        &state,
        &connection_id,
        &database,
        &collection,
        &filter_json,
        &update_json,
        options_json.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_find_one_and_replace(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    filter_json: String,
    replacement_json: String,
    options_json: Option<String>,
    mcp_request: Option<bool>,
) -> Result<MongoDocumentResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_mongo_filtered_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Update",
            &filter_json,
        )
        .await?;
    }
    dbx_app::documents::find_one_and_replace(
        &state,
        &connection_id,
        &database,
        &collection,
        &filter_json,
        &replacement_json,
        options_json.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn mongo_find_one_and_delete(
    state: State<'_, Arc<AppState>>,
    connection_id: String,
    database: String,
    collection: String,
    filter_json: String,
    options_json: Option<String>,
    mcp_request: Option<bool>,
) -> Result<MongoDocumentResult, String> {
    if mcp_request == Some(true) {
        crate::commands::mcp_bridge::ensure_mcp_mongo_filtered_write_allowed_by_id(
            state.inner(),
            &connection_id,
            &database,
            "Delete",
            &filter_json,
        )
        .await?;
    }
    dbx_app::documents::find_one_and_delete(
        &state,
        &connection_id,
        &database,
        &collection,
        &filter_json,
        options_json.as_deref(),
    )
    .await
}
