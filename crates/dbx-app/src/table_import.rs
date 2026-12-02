//! Table import preview, execution and cancellation, moved from
//! `src-tauri/src/commands/table_import.rs`. The bodies are unchanged except that
//! progress goes to a callback instead of `app.emit("table-import-progress", ..)`;
//! the Tauri commands are thin wrappers that emit `TABLE_IMPORT_PROGRESS_EVENT`.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use dbx_core::connection::AppState;
use dbx_core::transfer::get_db_type;
use tokio::sync::RwLock;

use crate::connections::ensure_connection_writable;

pub use dbx_core::table_import::{
    TableImportPhase, TableImportPreview, TableImportPreviewRequest, TableImportProgress, TableImportRequest,
    TableImportStatus, TableImportSummary,
};

/// Tauri event name for `TableImportProgress` payloads.
pub const TABLE_IMPORT_PROGRESS_EVENT: &str = "table-import-progress";

static CANCELLED_IMPORTS: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn cancelled_imports() -> &'static RwLock<HashSet<String>> {
    CANCELLED_IMPORTS.get_or_init(|| RwLock::new(HashSet::new()))
}

fn split_command_progress(
    mut progress: TableImportProgress,
) -> (Option<TableImportProgress>, Option<TableImportProgress>) {
    // Core import completion precedes session-pool cleanup. Publish a synthetic finalizing
    // state first so the UI cannot show 100% until command-level cleanup has finished.
    match progress.status {
        TableImportStatus::Running => (Some(progress), None),
        TableImportStatus::Done => {
            let terminal = progress.clone();
            progress.status = TableImportStatus::Running;
            progress.phase = TableImportPhase::Finalizing;
            (Some(progress), Some(terminal))
        }
        TableImportStatus::Error | TableImportStatus::Cancelled => (None, Some(progress)),
    }
}

async fn is_cancelled(import_id: &str) -> bool {
    cancelled_imports().read().await.contains(import_id)
}

async fn clear_cancelled(import_id: &str) {
    cancelled_imports().write().await.remove(import_id);
}

pub async fn preview_table_import_file(request: TableImportPreviewRequest) -> Result<TableImportPreview, String> {
    dbx_core::table_import::preview_table_import_file_with_request(request).await
}

/// Runs one table import. `progress` is called inline on the calling task with
/// every event the Tauri command emits, in the same order; the terminal event
/// (`Done`/`Error`/`Cancelled`) comes after the session pool is detached.
pub async fn import_table_file(
    state: &Arc<AppState>,
    request: TableImportRequest,
    mut progress: impl FnMut(TableImportProgress) + Send,
) -> Result<TableImportSummary, String> {
    let command_started_at = Instant::now();
    clear_cancelled(&request.import_id).await;
    // Reject import early if the connection is read-only — importing is inherently a write operation
    ensure_connection_writable(state, &request.connection_id, "Import").await?;
    let db_type = get_db_type(state, &request.connection_id).await?;
    let database = (!request.database.trim().is_empty()).then_some(request.database.as_str());
    let client_session_id = dbx_core::table_import::table_import_client_session_id(&request.import_id);
    let pool_key =
        state.get_or_create_pool_for_session(&request.connection_id, database, Some(&client_session_id)).await?;

    let core_started_at = Instant::now();
    let mut deferred_terminal = None;
    let mut result = dbx_core::table_import::import_table_file_core(
        state,
        &request,
        &db_type,
        &pool_key,
        |import_id| Box::pin(is_cancelled(import_id)),
        |event| {
            let (immediate, terminal) = split_command_progress(event);
            if let Some(event) = immediate {
                progress(event);
            }
            if terminal.is_some() {
                deferred_terminal = terminal;
            }
        },
    )
    .await;
    let core_ms = core_started_at.elapsed().as_millis();

    let cleanup_started_at = Instant::now();
    let detached = state.detach_client_session_pool(&request.connection_id, database, &client_session_id).await;
    let cleanup_detach_ms = cleanup_started_at.elapsed().as_millis();
    log::info!(
        "[table-import:cleanup] import_id={} cleanup_detach_ms={} pool_detached={}",
        request.import_id,
        cleanup_detach_ms,
        detached.unwrap_or(false)
    );

    let command_ms = command_started_at.elapsed().as_millis();
    if let Some(mut terminal) = deferred_terminal {
        terminal.elapsed_ms = terminal.elapsed_ms.max(command_ms);
        progress(terminal);
    }
    if let Ok(summary) = &mut result {
        summary.elapsed_ms = summary.elapsed_ms.max(command_ms);
    }
    clear_cancelled(&request.import_id).await;
    log::info!(
        "[table-import:command] import_id={} core_ms={} command_ms={} cleanup_detach_ms={} cleanup_scheduled=true",
        request.import_id,
        core_ms,
        command_ms,
        cleanup_detach_ms
    );
    result
}

/// Marks the id cancelled; always true (the Tauri command's `Ok(true)`).
pub async fn cancel_table_import(import_id: &str) -> bool {
    cancelled_imports().write().await.insert(import_id.to_string());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(status: TableImportStatus) -> TableImportProgress {
        TableImportProgress {
            import_id: "import-1".to_string(),
            status,
            phase: TableImportPhase::Done,
            rows_imported: 10,
            total_rows: 10,
            total_rows_exact: true,
            bytes_read: 100,
            total_bytes: 100,
            elapsed_ms: 25,
            error: None,
        }
    }

    #[test]
    fn successful_core_terminal_is_finalizing_until_command_cleanup_finishes() {
        let (immediate, terminal) = split_command_progress(progress(TableImportStatus::Done));

        let immediate = immediate.expect("finalizing progress");
        assert_eq!(immediate.status, TableImportStatus::Running);
        assert_eq!(immediate.phase, TableImportPhase::Finalizing);
        assert_eq!(terminal.expect("deferred terminal").status, TableImportStatus::Done);
    }

    #[test]
    fn error_and_cancelled_terminals_are_deferred_without_fake_running_events() {
        for status in [TableImportStatus::Error, TableImportStatus::Cancelled] {
            let (immediate, terminal) = split_command_progress(progress(status));
            assert!(immediate.is_none());
            assert_eq!(terminal.expect("deferred terminal").status, status);
        }
    }
}
