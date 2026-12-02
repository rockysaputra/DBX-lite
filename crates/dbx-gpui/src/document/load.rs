//! Paging, counts and cancel of the document browser (P5.5 Task 7): the runtime-side seam
//! ([`DocumentBackend`]) and one page load ([`load_page`], `DocumentBrowser.vue:1519-1626`).
//!
//! Every call runs on `services::runtime()`: the browser wraps them in `on_runtime`, and the dbx-app run
//! futures are never dropped (a cancel goes through [`DocumentBackend::cancel`] with the execution id).

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use dbx_app::documents::{count_documents, find_documents, CountMode, DocumentQueryResult, FindRequest};
use dbx_core::connection::AppState;
use futures::future::BoxFuture;
use serde_json::Value;

use super::grid_rows::{commit_loaded_documents, GridRows};

/// The runtime-side seam: the browser tests use a fake.
pub trait DocumentBackend: Send + Sync {
    fn find(&self, req: FindRequest) -> BoxFuture<'static, Result<DocumentQueryResult, String>>;
    /// `CountMode::Accurate`, registered under `execution_id` so it can be cancelled.
    fn count(
        &self,
        connection_id: String,
        database: String,
        collection: String,
        filter: Option<String>,
        execution_id: String,
    ) -> BoxFuture<'static, Result<u64, String>>;
    fn cancel(&self, execution_id: String) -> BoxFuture<'static, bool>;
}

/// The backend over `dbx_app::documents`.
pub struct CoreDocumentBackend {
    state: Arc<AppState>,
}

impl CoreDocumentBackend {
    pub fn new(state: Arc<AppState>) -> Self {
        Self { state }
    }
}

impl DocumentBackend for CoreDocumentBackend {
    fn find(&self, req: FindRequest) -> BoxFuture<'static, Result<DocumentQueryResult, String>> {
        let state = self.state.clone();
        Box::pin(async move { find_documents(&state, &req).await })
    }

    fn count(
        &self,
        connection_id: String,
        database: String,
        collection: String,
        filter: Option<String>,
        execution_id: String,
    ) -> BoxFuture<'static, Result<u64, String>> {
        let state = self.state.clone();
        Box::pin(async move {
            count_documents(
                &state,
                &connection_id,
                &database,
                &collection,
                filter.as_deref(),
                CountMode::Accurate,
                Some(&execution_id),
            )
            .await
        })
    }

    fn cancel(&self, execution_id: String) -> BoxFuture<'static, bool> {
        let state = self.state.clone();
        Box::pin(async move { dbx_app::query::cancel_query(&state, &execution_id).await })
    }
}

/// One loaded page, already mapped to grid rows.
pub struct LoadedPage {
    pub documents: Arc<Vec<Value>>,
    /// The extended-JSON documents copy reads; only when they line up with `documents` (`DB:1573`).
    pub copy_documents: Option<Arc<Vec<Value>>>,
    pub rows: GridRows,
    pub total: u64,
    pub total_is_exact: bool,
    pub elapsed_ms: u128,
}

impl fmt::Debug for LoadedPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedPage")
            .field("documents", &self.documents.len())
            .field("copy_documents", &self.copy_documents.as_ref().map(|docs| docs.len()))
            .field("total", &self.total)
            .field("total_is_exact", &self.total_is_exact)
            .field("elapsed_ms", &self.elapsed_ms)
            .finish()
    }
}

/// One find plus the mapping, both on the runtime (the browser spawns this there). The total is the
/// backend's: estimated without a filter, exact with one, and `skip + rows` flagged inexact when its
/// count failed (`resolve_mongo_find_total`).
pub async fn load_page(
    backend: Arc<dyn DocumentBackend>,
    req: FindRequest,
    previous_columns: Vec<String>,
) -> Result<LoadedPage, String> {
    let started = Instant::now();
    let result = backend.find(req).await?;
    let DocumentQueryResult { documents, extended_documents, total, total_is_exact, .. } = result;
    let copy_documents = extended_documents.filter(|extended| extended.len() == documents.len()).map(Arc::new);
    let rows = commit_loaded_documents(&documents, &previous_columns);
    Ok(LoadedPage {
        documents: Arc::new(documents),
        copy_documents,
        rows,
        total,
        total_is_exact,
        elapsed_ms: started.elapsed().as_millis(),
    })
}
