//! What Quick Open asks of the backend, behind a trait so tests drive the dialog with a fake: the
//! SQL file folder scan (`api.listSqlFilesInFolder`) and the remote table search
//! (`connectionStore.listCompletionTables`, which asks the completion assistant for tables and
//! views of a database, `connectionStore.ts:7323-7344`). Both run on `services::runtime()`.

use std::rc::Rc;

use dbx_app::sql_files::SqlFileEntry;
use dbx_core::db::{
    CompletionAssistantCandidateKind, CompletionAssistantMatchMode, CompletionAssistantObjectKind,
    CompletionAssistantRequest,
};
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;

use super::items::RemoteTable;
use crate::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use crate::services::{self, Services};

pub trait QuickOpenBackend: 'static {
    /// `listSqlFilesInFolder(path, filter)`.
    fn list_sql_files(
        &self,
        folder: String,
        filter: String,
    ) -> LocalBoxFuture<'static, Result<Vec<SqlFileEntry>, String>>;
    /// `listCompletionTables(connectionId, database, query, limit, undefined, true, ...)`: the tables
    /// and views of one database whose name starts with `query`.
    fn search_tables(
        &self,
        connection_id: String,
        database: String,
        query: String,
        limit: usize,
    ) -> LocalBoxFuture<'static, Result<Vec<RemoteTable>, String>>;
}

/// The app's backend.
pub struct CoreQuickOpenBackend {
    services: Services,
}

impl CoreQuickOpenBackend {
    pub fn new(services: &Services) -> Self {
        Self { services: services.clone() }
    }
}

/// A search cannot ask for a password on a keystroke: a connection that needs one is skipped.
struct DeclinePrompt;

impl PasswordPrompter for DeclinePrompt {
    fn request(&self, _: String, _: String) -> futures::future::BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

/// Stops the runtime task when the future that awaits it is dropped (a newer keystroke, a close).
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn on_runtime<T: Send + 'static>(
    future: impl std::future::Future<Output = Result<T, String>> + Send + 'static,
) -> LocalBoxFuture<'static, Result<T, String>> {
    let handle = services::runtime().map(|runtime| runtime.spawn(future));
    async move {
        match handle {
            Ok(handle) => {
                let _stop = AbortOnDrop(handle.abort_handle());
                handle.await.map_err(|error| format!("dbx-core task failed: {error}"))?
            }
            Err(error) => Err(error),
        }
    }
    .boxed_local()
}

/// `sqlObjectNavigationTypeFromTableType(data_type || kind)` reduced to the three relation kinds.
fn table_type_of(kind: &CompletionAssistantCandidateKind, data_type: Option<&str>) -> String {
    let upper = data_type.filter(|text| !text.is_empty()).map(str::to_uppercase);
    match upper.as_deref() {
        Some(text) if text.contains("MATERIALIZED") => "materialized_view".into(),
        Some(text) if text.contains("VIEW") => "view".into(),
        Some(_) => "table".into(),
        None if *kind == CompletionAssistantCandidateKind::View => "view".into(),
        None => "table".into(),
    }
}

impl QuickOpenBackend for CoreQuickOpenBackend {
    fn list_sql_files(
        &self,
        folder: String,
        filter: String,
    ) -> LocalBoxFuture<'static, Result<Vec<SqlFileEntry>, String>> {
        on_runtime(dbx_app::sql_files::list_sql_files_in_folder(folder.into(), Some(filter)))
    }

    fn search_tables(
        &self,
        connection_id: String,
        database: String,
        query: String,
        limit: usize,
    ) -> LocalBoxFuture<'static, Result<Vec<RemoteTable>, String>> {
        let services = self.services.clone();
        on_runtime(async move {
            let request = CompletionAssistantRequest {
                connection_id,
                database,
                schema: None,
                object_kinds: vec![CompletionAssistantObjectKind::Table, CompletionAssistantObjectKind::View],
                mask: query,
                case_sensitive: false,
                global_search: true,
                max_results: Some(limit),
                search_in_comments: false,
                search_in_definitions: false,
                parent_schema: None,
                parent_name: None,
                match_mode: Some(CompletionAssistantMatchMode::Prefix),
            };
            // `listCompletionTables` connects on demand (`activateConnection: false`): a database that
            // is not open yet is opened first, so the search is not blind after a cold start
            // (`useQuickOpen.ts:636-637`).
            let response = match dbx_core::schema::completion_assistant_search_core(&services.state, request.clone())
                .await
            {
                Ok(response) => response,
                Err(first) => {
                    let Some(config) = services.connections().get(&request.connection_id).await.ok().flatten() else {
                        return Err(first);
                    };
                    crate::sidebar::loader::ensure_connected(&services, config, &DeclinePrompt).await?;
                    dbx_core::schema::completion_assistant_search_core(&services.state, request).await?
                }
            };
            Ok(response
                .candidates
                .into_iter()
                .filter(|candidate| {
                    matches!(
                        candidate.kind,
                        CompletionAssistantCandidateKind::Table | CompletionAssistantCandidateKind::View
                    )
                })
                .map(|candidate| RemoteTable {
                    table_type: table_type_of(&candidate.kind, candidate.data_type.as_deref()),
                    name: candidate.name,
                    schema: candidate.schema,
                })
                .collect())
        })
    }
}

/// A test seam: when set as a global, the dialog uses it instead of [`CoreQuickOpenBackend`].
#[derive(Clone)]
pub struct QuickOpenTestBackend(pub Rc<dyn QuickOpenBackend>);

impl gpui_kit::Global for QuickOpenTestBackend {}
